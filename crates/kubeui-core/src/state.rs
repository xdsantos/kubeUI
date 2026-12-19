//! The background snapshot loop and the fan-out used by `/api/stream`.
//!
//! Polling, not watch, for milestone 1: one list per resource per interval keeps
//! the code small and the cluster load predictable. The poll interval is short
//! enough that a change appears within a couple of seconds.

use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use tokio::sync::{broadcast, RwLock};

use crate::client::Cluster;
use crate::metrics;
use crate::model::{MetricsReport, Overview, StreamEvent};
use crate::overview::{self, SnapshotInputs};

/// How often the snapshot is rebuilt. One pass is ~9 list calls.
pub const POLL_INTERVAL: Duration = Duration::from_secs(3);

/// How long to wait before re-checking a cluster that has no Metrics Server.
pub const METRICS_API_RETRY: Duration = Duration::from_secs(300);

/// First backoff for a cluster that cannot be reached, then doubling.
pub const DOWN_BACKOFF_MIN: Duration = Duration::from_secs(5);

/// Cap on the down-cluster backoff.
pub const DOWN_BACKOFF_MAX: Duration = Duration::from_secs(60);

/// Snapshot plus the data the other endpoints reuse, so `/api/pods` and
/// `/api/metrics` do not re-list on every request.
#[derive(Debug, Clone)]
pub struct Snapshot {
    pub overview: Overview,
    pub metrics: MetricsReport,
    pub seq: u64,
    pub sampled_at: String,
}

/// Shared state for the whole process.
pub struct ClusterState {
    cluster: Cluster,
    snapshot: Arc<RwLock<Option<Snapshot>>>,
    events: broadcast::Sender<StreamEvent>,
    /// Read once at startup: the API server version does not change per poll.
    cluster_version: Arc<RwLock<Option<String>>>,
    /// When to probe `metrics.k8s.io` again. Absent means "not installed, do not
    /// retry until this instant"; `None` inside means "check on the next pass".
    metrics_api_retry_at: Arc<RwLock<Option<Option<tokio::time::Instant>>>>,
    /// Backoff for a cluster that is down, so one dead context does not log a
    /// connection error every few seconds. `None` means "healthy, poll normally".
    down_until: Arc<RwLock<Option<tokio::time::Instant>>>,
    /// Consecutive failed passes, used to grow the backoff.
    failures: Arc<RwLock<u32>>,
}

impl ClusterState {
    pub fn new(cluster: Cluster) -> Self {
        let (events, _) = broadcast::channel(32);
        Self {
            cluster,
            snapshot: Arc::new(RwLock::new(None)),
            events,
            cluster_version: Arc::new(RwLock::new(None)),
            metrics_api_retry_at: Arc::new(RwLock::new(None)),
            down_until: Arc::new(RwLock::new(None)),
            failures: Arc::new(RwLock::new(0)),
        }
    }

    /// Is this cluster in a backoff window after a failed pass?
    pub async fn is_backing_off(&self) -> bool {
        let guard = self.down_until.read().await;
        guard.is_some_and(|at| tokio::time::Instant::now() < at)
    }

    /// Record a failed pass and back off. Repeated failures wait longer, up to a
    /// cap, so a cluster that is switched off costs almost nothing.
    async fn note_failure(&self) {
        let mut failures = self.failures.write().await;
        *failures = failures.saturating_add(1);
        let delay = DOWN_BACKOFF_MIN
            .checked_mul(1u32 << (*failures).min(5).saturating_sub(1))
            .unwrap_or(DOWN_BACKOFF_MAX)
            .min(DOWN_BACKOFF_MAX);
        let mut guard = self.down_until.write().await;
        *guard = Some(tokio::time::Instant::now() + delay);
    }

    async fn note_success(&self) {
        *self.failures.write().await = 0;
        *self.down_until.write().await = None;
    }

    /// Should this pass ask `metrics.k8s.io`? True until it answers once, then
    /// at most every five minutes, so a cluster without Metrics Server is not
    /// hit with a failing request every few seconds.
    async fn should_probe_metrics_api(&self) -> bool {
        let guard = self.metrics_api_retry_at.read().await;
        match *guard {
            None => true,
            Some(None) => true,
            Some(Some(at)) => tokio::time::Instant::now() >= at,
        }
    }

    async fn note_metrics_api_result(&self, found: bool) {
        let mut guard = self.metrics_api_retry_at.write().await;
        *guard = if found {
            Some(None)
        } else {
            Some(Some(tokio::time::Instant::now() + METRICS_API_RETRY))
        };
    }

    /// Cache the API server version once, at startup.
    pub async fn prime_version(&self) {
        if let Some(version) = self.cluster.server_version().await {
            let mut guard = self.cluster_version.write().await;
            *guard = Some(version);
        }
    }

    pub fn cluster(&self) -> &Cluster {
        &self.cluster
    }

    /// The kubeconfig context this state polls.
    pub fn context(&self) -> &str {
        self.cluster.context()
    }

    /// Latest snapshot, or `None` before the first pass finishes.
    pub async fn snapshot(&self) -> Option<Snapshot> {
        self.snapshot.read().await.clone()
    }

    pub fn subscribe(&self) -> broadcast::Receiver<StreamEvent> {
        self.events.subscribe()
    }

    /// Run one collection pass and publish the result.
    ///
    /// A failed pass backs off instead of retrying immediately, so a dead cluster
    /// costs one connection attempt per window rather than one per tick.
    pub async fn refresh(&self) -> crate::Result<Snapshot> {
        let snapshot = match self.collect().await {
            Ok(snapshot) => {
                self.note_success().await;
                snapshot
            }
            Err(e) => {
                self.note_failure().await;
                return Err(e);
            }
        };
        {
            let mut guard = self.snapshot.write().await;
            *guard = Some(snapshot.clone());
        }
        // A closed receiver just means nobody is watching; ignore that.
        let _ = self.events.send(StreamEvent {
            event: if snapshot.seq == 1 { "snapshot" } else { "change" }.to_string(),
            seq: snapshot.seq,
            sampled_at: snapshot.sampled_at.clone(),
            overview: snapshot.overview.clone(),
        });
        Ok(snapshot)
    }

    /// Start the polling loop. Returns a handle the caller can abort on shutdown.
    pub fn spawn_poller(self: &Arc<Self>) -> tokio::task::JoinHandle<()> {
        let state = Arc::clone(self);
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(POLL_INTERVAL);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                ticker.tick().await;
                if let Err(e) = state.refresh().await {
                    tracing::warn!(error = %e, "snapshot pass failed");
                }
            }
        })
    }

    async fn collect(&self) -> crate::Result<Snapshot> {
        let now = Utc::now();
        let cluster = &self.cluster;

        // Independent reads run together; a failure in any is fatal for the pass
        // except events, which should not blank the overview.
        let (namespaces, nodes, pods, deployments, statefulsets, daemonsets, jobs, cronjobs, events) = tokio::join!(
            cluster.namespaces(),
            cluster.nodes(),
            cluster.pods(None),
            cluster.deployments(None),
            cluster.statefulsets(None),
            cluster.daemonsets(None),
            cluster.jobs(None),
            cluster.cronjobs(None),
            cluster.events(None),
        );

        let namespaces = namespaces?;
        // Nodes are the one read a normal AWS user often cannot do. A 403 there is
        // not "the cluster is down": namespaces, pods, and workloads still answer.
        // Anything else about nodes is also tolerated the same way, so the UI keeps
        // working and shows a one-line warning instead of an empty page.
        let (nodes, node_warning) = match nodes {
            Ok(nodes) => (nodes, None),
            Err(e) => {
                let warning = node_read_warning(&e);
                tracing::debug!(context = cluster.context(), %warning, "nodes not readable, continuing without them");
                (Vec::new(), Some(warning))
            }
        };
        let pods = pods?;
        let deployments = deployments?;
        let statefulsets = statefulsets?;
        let daemonsets = daemonsets?;
        let jobs = jobs?;
        let cronjobs = cronjobs?;
        let events = events.unwrap_or_default();

        let node_names: Vec<String> = nodes
            .iter()
            .filter_map(|n| n.metadata.name.clone())
            .collect();

        let probe_api = self.should_probe_metrics_api().await;
        let mut report = metrics::collect(cluster, &node_names, probe_api).await;
        if probe_api {
            self.note_metrics_api_result(report.source == "metrics.k8s.io")
                .await;
        }

        // Enrich usage rows with capacity and requests we already have.
        let mut capacity = std::collections::BTreeMap::new();
        for node in &nodes {
            let status = node.status.as_ref();
            let cpu = status
                .and_then(|s| s.capacity.as_ref())
                .and_then(|m| m.get("cpu"))
                .and_then(|q| crate::util::parse_cpu_millis(&q.0));
            let mem = status
                .and_then(|s| s.capacity.as_ref())
                .and_then(|m| m.get("memory"))
                .and_then(|q| crate::util::parse_bytes(&q.0));
            if let Some(name) = node.metadata.name.clone() {
                capacity.insert(name, (cpu, mem));
            }
        }
        metrics::apply_node_capacity(&mut report.nodes, &capacity);

        let mut requests = std::collections::BTreeMap::new();
        for pod in &pods {
            let (name, namespace) = match (pod.metadata.name.clone(), pod.metadata.namespace.clone())
            {
                (Some(n), Some(ns)) => (n, ns),
                _ => continue,
            };
            let mut cpu = 0i64;
            let mut mem = 0u64;
            let mut has = false;
            for container in pod
                .spec
                .as_ref()
                .map(|s| s.containers.as_slice())
                .unwrap_or(&[])
            {
                if let Some(req) = container.resources.as_ref().and_then(|r| r.requests.as_ref()) {
                    if let Some(q) = req.get("cpu") {
                        if let Some(v) = crate::util::parse_cpu_millis(&q.0) {
                            cpu += v;
                            has = true;
                        }
                    }
                    if let Some(q) = req.get("memory") {
                        if let Some(v) = crate::util::parse_bytes(&q.0) {
                            mem += v;
                            has = true;
                        }
                    }
                }
            }
            if has {
                requests.insert((namespace, name), (Some(cpu), Some(mem)));
            }
        }
        metrics::apply_pod_requests(&mut report.pods, &requests);

        let metrics_status = metrics::status_of(&report);

        let cluster_version = self.cluster_version.read().await.clone();

        let mut ov = overview::overview(SnapshotInputs {
            context: cluster.context(),
            cluster_version,
            namespaces: &namespaces,
            nodes: &nodes,
            pods: &pods,
            deployments: &deployments,
            statefulsets: &statefulsets,
            daemonsets: &daemonsets,
            jobs: &jobs,
            cronjobs: &cronjobs,
            events: &events,
            metrics: metrics_status,
            warning: node_warning.clone(),
            now,
        });

        // Fold live usage into the node rows so the overview shows it.
        for node in ov.nodes.iter_mut() {
            if let Some(usage) = report.nodes.iter().find(|u| u.name == node.name) {
                node.cpu_millis = Some(usage.cpu_millis);
                node.memory_bytes = Some(usage.memory_bytes);
                node.cpu_percent = usage.cpu_percent;
                node.memory_percent = usage.memory_percent;
            }
        }

        // Pod counts per node, useful on the overview node list.
        let mut per_node: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
        for pod in &pods {
            if let Some(node) = pod.spec.as_ref().and_then(|s| s.node_name.clone()) {
                *per_node.entry(node).or_default() += 1;
            }
        }
        for node in ov.nodes.iter_mut() {
            node.pod_count = per_node.get(&node.name).copied().unwrap_or(0);
        }

        let seq = {
            let guard = self.snapshot.read().await;
            guard.as_ref().map(|s| s.seq + 1).unwrap_or(1)
        };

        Ok(Snapshot {
            sampled_at: ov.sampled_at.clone(),
            overview: ov,
            metrics: report,
            seq,
        })
    }
}

/// One line explaining why nodes are missing, keeping the Kubernetes message.
///
/// The server's own text is the useful part (`nodes is forbidden: User "..." cannot
/// list resource "nodes"...`), so it is kept and only trimmed to a single line.
pub fn node_read_warning(e: &crate::Error) -> String {
    let (text, prefix) = match e {
        crate::Error::Forbidden(m) => (m.clone(), Some("forbidden")),
        crate::Error::NotFound(m) => (m.clone(), Some("not found")),
        other => (other.to_string(), None),
    };
    let one_line = text
        .split(['\n', '\r'])
        .next()
        .unwrap_or(&text)
        .trim()
        .to_string();
    // The server message usually starts with the reason already ("nodes is
    // forbidden: ..."), so only add the kind when it is missing.
    let one_line = match prefix {
        Some(kind) if !one_line.to_ascii_lowercase().starts_with(kind) => {
            format!("{kind}: {one_line}")
        }
        _ => one_line,
    };
    if one_line.len() > 300 {
        format!("{}...", &one_line[..300])
    } else {
        one_line
    }
}

/// Convenience for the server: pod usage lookup for a single pod.
pub fn usage_for(report: &MetricsReport, namespace: &str, name: &str) -> Option<(u64, u64)> {    report
        .pods
        .iter()
        .find(|p| p.namespace == namespace && p.name == name)
        .map(|p| (p.cpu_millis, p.memory_bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{MetricsReport, MetricsSource};

    #[test]
    fn usage_lookup_matches_namespace_and_name() {
        let report = MetricsReport {
            available: true,
            source: MetricsSource::KubeletSummary.as_str().into(),
            reason: None,
            pods: vec![crate::model::PodUsage {
                namespace: "default".into(),
                name: "api-1".into(),
                node: Some("n1".into()),
                cpu_millis: 12,
                memory_bytes: 2048,
                cpu_request_millis: None,
                memory_request_bytes: None,
                cpu_percent_of_request: None,
                memory_percent_of_request: None,
            }],
            nodes: vec![],
            sampled_at: "2026-12-19T00:00:00Z".into(),
        };
        assert_eq!(usage_for(&report, "default", "api-1"), Some((12, 2048)));
        assert_eq!(usage_for(&report, "other", "api-1"), None);
    }

    #[test]
    fn node_warning_keeps_the_kubernetes_message() {
        // This is the text an AWS user sees when their role cannot list nodes.
        let e = crate::Error::Forbidden(
            "nodes is forbidden: User \"arn:aws:iam::123:user/dev\" cannot list resource \"nodes\" in API group \"\" at the cluster scope".into(),
        );
        let warning = node_read_warning(&e);
        assert!(warning.starts_with("forbidden: nodes is forbidden"), "{warning}");
        assert!(warning.contains("cannot list resource \"nodes\""), "{warning}");
        assert!(!warning.contains('\n'), "must be one line: {warning}");
    }

    #[test]
    fn node_warning_is_one_line_and_bounded() {
        let long = format!("{}\nsecond line", "x".repeat(500));
        let warning = node_read_warning(&crate::Error::Kubeconfig(long));
        assert!(!warning.contains("second line"), "{warning}");
        assert!(warning.len() <= 303, "len {}", warning.len());
        assert!(warning.ends_with("..."));
    }

    #[test]
    fn node_warning_accepts_other_errors() {
        let warning = node_read_warning(&crate::Error::MetricsUnavailable("boom".into()));
        assert!(!warning.is_empty());
    }
}
