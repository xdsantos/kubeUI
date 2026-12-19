//! Live usage numbers.
//!
//! Order of preference, per `CONTRACT.md`:
//! 1. `metrics.k8s.io` (Metrics Server) when it exists.
//! 2. `nodes/proxy/stats/summary` on each kubelet (this cluster).
//! 3. Nothing: report `available: false` and say why.
//!
//! Milestone 1 keeps no history; every call returns the current moment.

use std::collections::BTreeMap;

use chrono::Utc;
use serde::Deserialize;

use crate::client::Cluster;
use crate::error::{Error, Result};
use crate::model::{MetricsReport, MetricsSource, MetricsStatus, NodeUsage, PodUsage};
use crate::util::{parse_bytes, parse_cpu_millis, percent};

// ---------------------------------------------------------------------------
// Wire types: kubelet summary
// ---------------------------------------------------------------------------

/// Subset of `stats/summary` that we actually use.
#[derive(Debug, Deserialize)]
pub struct KubeletSummary {
    #[serde(default)]
    pub node: Option<SummaryNode>,
    #[serde(default)]
    pub pods: Vec<SummaryPod>,
}

#[derive(Debug, Deserialize)]
pub struct SummaryNode {
    #[serde(default, rename = "nodeName")]
    pub node_name: String,
    #[serde(default)]
    pub cpu: Option<SummaryCpu>,
    #[serde(default)]
    pub memory: Option<SummaryMemory>,
    #[serde(default)]
    pub fs: Option<SummaryFs>,
}

#[derive(Debug, Default, Deserialize)]
pub struct SummaryCpu {
    #[serde(default, rename = "usageNanoCores")]
    pub usage_nano_cores: Option<u64>,
}

#[derive(Debug, Default, Deserialize)]
pub struct SummaryMemory {
    #[serde(default, rename = "workingSetBytes")]
    pub working_set_bytes: Option<u64>,
    #[serde(default, rename = "usageBytes")]
    pub usage_bytes: Option<u64>,
}

#[derive(Debug, Default, Deserialize)]
pub struct SummaryFs {
    #[serde(default, rename = "usedBytes")]
    pub used_bytes: Option<u64>,
    #[serde(default, rename = "capacityBytes")]
    pub capacity_bytes: Option<u64>,
}

#[derive(Debug, Deserialize)]
pub struct SummaryPod {
    #[serde(rename = "podRef")]
    pub pod_ref: PodRef,
    #[serde(default)]
    pub cpu: Option<SummaryCpu>,
    #[serde(default)]
    pub memory: Option<SummaryMemory>,
}

#[derive(Debug, Deserialize)]
pub struct PodRef {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub namespace: String,
}

// ---------------------------------------------------------------------------
// Wire types: metrics.k8s.io
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct MetricsList {
    #[serde(default)]
    items: Vec<MetricsItem>,
}

#[derive(Debug, Deserialize)]
struct MetricsItem {
    metadata: MetricsMeta,
    #[serde(default)]
    usage: BTreeMap<String, String>,
}

#[derive(Debug, Deserialize)]
struct MetricsMeta {
    #[serde(default)]
    name: String,
    #[serde(default)]
    namespace: Option<String>,
}

// ---------------------------------------------------------------------------
// Parsing
// ---------------------------------------------------------------------------

/// `usageNanoCores` -> millicores. Kubelet reports zero for idle pods.
pub fn nano_to_millis(nano: u64) -> u64 {
    (nano as f64 / 1_000_000.0).round() as u64
}

/// Turn one kubelet summary into node and pod usage rows.
pub fn usage_from_summary(summary: &KubeletSummary) -> (Option<NodeUsage>, Vec<PodUsage>) {
    let node = summary.node.as_ref().map(|n| {
        let cpu_millis = n
            .cpu
            .as_ref()
            .and_then(|c| c.usage_nano_cores)
            .map(nano_to_millis)
            .unwrap_or(0);
        let memory_bytes = n
            .memory
            .as_ref()
            .and_then(|m| m.working_set_bytes.or(m.usage_bytes))
            .unwrap_or(0);
        let fs_used = n.fs.as_ref().and_then(|f| f.used_bytes);
        let fs_capacity = n.fs.as_ref().and_then(|f| f.capacity_bytes);
        NodeUsage {
            name: n.node_name.clone(),
            cpu_millis,
            memory_bytes,
            // Filled in later against allocatable, which the caller has.
            cpu_percent: None,
            memory_percent: None,
            fs_used_bytes: fs_used,
            fs_capacity_bytes: fs_capacity,
            fs_percent: match (fs_used, fs_capacity) {
                (Some(u), Some(c)) => percent(u, c),
                _ => None,
            },
        }
    });

    let pods = summary
        .pods
        .iter()
        .map(|p| PodUsage {
            namespace: p.pod_ref.namespace.clone(),
            name: p.pod_ref.name.clone(),
            node: summary.node.as_ref().map(|n| n.node_name.clone()),
            cpu_millis: p
                .cpu
                .as_ref()
                .and_then(|c| c.usage_nano_cores)
                .map(nano_to_millis)
                .unwrap_or(0),
            memory_bytes: p
                .memory
                .as_ref()
                .and_then(|m| m.working_set_bytes.or(m.usage_bytes))
                .unwrap_or(0),
            cpu_request_millis: None,
            memory_request_bytes: None,
            cpu_percent_of_request: None,
            memory_percent_of_request: None,
        })
        .collect();

    (node, pods)
}

/// Parse a `metrics.k8s.io` pod list.
pub fn usage_from_metrics_api(pods: &str) -> Result<Vec<PodUsage>> {
    let list: MetricsList =
        serde_json::from_str(pods).map_err(|e| Error::Decode(format!("metrics.k8s.io pods: {e}")))?;
    Ok(list
        .items
        .into_iter()
        .map(|item| PodUsage {
            namespace: item.metadata.namespace.unwrap_or_default(),
            name: item.metadata.name,
            node: None,
            cpu_millis: item
                .usage
                .get("cpu")
                .and_then(|q| parse_cpu_millis(q))
                .map(|m| m.max(0) as u64)
                .unwrap_or(0),
            memory_bytes: item
                .usage
                .get("memory")
                .and_then(|q| parse_bytes(q))
                .unwrap_or(0),
            cpu_request_millis: None,
            memory_request_bytes: None,
            cpu_percent_of_request: None,
            memory_percent_of_request: None,
        })
        .collect())
}

/// Parse a `metrics.k8s.io` node list.
pub fn nodes_from_metrics_api(nodes: &str) -> Result<Vec<NodeUsage>> {
    let list: MetricsList = serde_json::from_str(nodes)
        .map_err(|e| Error::Decode(format!("metrics.k8s.io nodes: {e}")))?;
    Ok(list
        .items
        .into_iter()
        .map(|item| NodeUsage {
            name: item.metadata.name,
            cpu_millis: item
                .usage
                .get("cpu")
                .and_then(|q| parse_cpu_millis(q))
                .map(|m| m.max(0) as u64)
                .unwrap_or(0),
            memory_bytes: item
                .usage
                .get("memory")
                .and_then(|q| parse_bytes(q))
                .unwrap_or(0),
            cpu_percent: None,
            memory_percent: None,
            fs_used_bytes: None,
            fs_capacity_bytes: None,
            fs_percent: None,
        })
        .collect())
}

/// Fill in percentages against each node's total capacity.
///
/// Capacity, not allocatable, so the numbers line up with `kubectl top node`
/// (which also divides by capacity). Allocatable is still exposed separately
/// for schedulability questions.
pub fn apply_node_capacity(
    nodes: &mut [NodeUsage],
    capacity: &BTreeMap<String, (Option<i64>, Option<u64>)>,
) {
    for node in nodes.iter_mut() {
        if let Some((cpu, mem)) = capacity.get(&node.name) {
            if let Some(cpu) = cpu {
                if *cpu > 0 {
                    node.cpu_percent = percent(node.cpu_millis, *cpu as u64);
                }
            }
            if let Some(mem) = mem {
                node.memory_percent = percent(node.memory_bytes, *mem);
            }
        }
    }
}

/// Fill in pod request percentages from pod specs.
pub fn apply_pod_requests(
    pods: &mut [PodUsage],
    requests: &BTreeMap<(String, String), (Option<i64>, Option<u64>)>,
) {
    for pod in pods.iter_mut() {
        if let Some((cpu, mem)) = requests.get(&(pod.namespace.clone(), pod.name.clone())) {
            pod.cpu_request_millis = *cpu;
            pod.memory_request_bytes = *mem;
            if let Some(cpu) = cpu {
                if *cpu > 0 {
                    pod.cpu_percent_of_request = percent(pod.cpu_millis, *cpu as u64);
                }
            }
            if let Some(mem) = mem {
                if *mem > 0 {
                    pod.memory_percent_of_request = percent(pod.memory_bytes, *mem);
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Collection
// ---------------------------------------------------------------------------

/// Probe once whether `metrics.k8s.io` answers, and cache the answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceProbe {
    MetricsApi,
    KubeletSummary,
}

/// Read live usage for every pod and node.
///
/// Never returns `Err` for "metrics are missing": that is a normal state here and
/// must come back as `available: false` with a reason.
///
/// `probe_api` is false when the caller already knows `metrics.k8s.io` is absent.
/// Probing costs an API round trip and logs an error per attempt, so the caller
/// caches the answer and retries rarely.
pub async fn collect(cluster: &Cluster, node_names: &[String], probe_api: bool) -> MetricsReport {
    let sampled_at = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);

    // 1. Metrics Server, when installed and when we are due to check.
    let api_attempt = if probe_api {
        Some(try_metrics_api(cluster).await)
    } else {
        None
    };

    match api_attempt {
        Some(Ok((pods, nodes))) => MetricsReport {
            available: true,
            source: MetricsSource::MetricsApi.as_str().to_string(),
            reason: None,
            pods,
            nodes,
            sampled_at,
        },
        api_failure => {
            let api_reason = match api_failure {
                Some(Err(e)) => e.to_string(),
                // Skipped on purpose: we already know it is missing.
                _ => "metrics.k8s.io is not installed (cached)".to_string(),
            };
            // 2. Kubelet summary through the API server proxy.
            match try_kubelet_summary(cluster, node_names).await {
                Ok((pods, nodes, failures)) => {
                    let available = !pods.is_empty() || !nodes.is_empty();
                    let reason = if available {
                        None
                    } else {
                        Some(api_reason.clone())
                    };
                    let mut report = MetricsReport {
                        available,
                        source: MetricsSource::KubeletSummary.as_str().to_string(),
                        reason: reason.or_else(|| {
                            if failures.is_empty() {
                                None
                            } else {
                                Some(format!(
                                    "kubelet summary failed on {}: {}",
                                    failures.join(", "),
                                    api_reason
                                ))
                            }
                        }),
                        pods,
                        nodes,
                        sampled_at,
                    };
                    if !available {
                        report.source = MetricsSource::None.as_str().to_string();
                        report.reason = Some(api_reason);
                    }
                    report
                }
                Err(kubelet_reason) => MetricsReport {
                    available: false,
                    source: MetricsSource::None.as_str().to_string(),
                    reason: Some(format!(
                        "metrics.k8s.io: {api_reason}; kubelet summary: {kubelet_reason}"
                    )),
                    pods: vec![],
                    nodes: vec![],
                    sampled_at,
                },
            }
        }
    }
}

async fn try_metrics_api(cluster: &Cluster) -> Result<(Vec<PodUsage>, Vec<NodeUsage>)> {
    let pods_raw = cluster.metrics_api_pods().await.map_err(|e| {
        Error::MetricsUnavailable(match e {
            Error::NotFound(_) => "metrics.k8s.io is not installed".to_string(),
            Error::Forbidden(m) => format!("not allowed to read metrics.k8s.io: {m}"),
            other => other.to_string(),
        })
    })?;
    let nodes_raw = cluster
        .metrics_api_nodes()
        .await
        .unwrap_or_else(|_| r#"{"items":[]}"#.to_string());
    Ok((
        usage_from_metrics_api(&pods_raw)?,
        nodes_from_metrics_api(&nodes_raw)?,
    ))
}

async fn try_kubelet_summary(
    cluster: &Cluster,
    node_names: &[String],
) -> Result<(Vec<PodUsage>, Vec<NodeUsage>, Vec<String>)> {
    if node_names.is_empty() {
        return Err(Error::MetricsUnavailable("cluster has no nodes".into()));
    }

    let mut pods = Vec::new();
    let mut nodes = Vec::new();
    let mut failures = Vec::new();

    for name in node_names {
        match cluster.node_stats_summary(name).await {
            Ok(raw) => match serde_json::from_str::<KubeletSummary>(&raw) {
                Ok(summary) => {
                    let (node, mut node_pods) = usage_from_summary(&summary);
                    if let Some(node) = node {
                        nodes.push(node);
                    }
                    pods.append(&mut node_pods);
                }
                Err(e) => failures.push(format!("{name}: {e}")),
            },
            Err(e) => failures.push(format!("{name}: {e}")),
        }
    }

    if pods.is_empty() && nodes.is_empty() {
        return Err(Error::MetricsUnavailable(failures.join("; ")));
    }
    Ok((pods, nodes, failures))}

/// Status-only view for `/api/overview`, so the overview does not carry every
/// usage row twice.
pub fn status_of(report: &MetricsReport) -> MetricsStatus {
    let source = match report.source.as_str() {
        "metrics.k8s.io" => MetricsSource::MetricsApi,
        "kubelet-summary" => MetricsSource::KubeletSummary,
        _ => MetricsSource::None,
    };
    MetricsStatus {
        available: report.available,
        source,
        reason: report.reason.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SUMMARY: &str = r#"{
      "node": {
        "nodeName": "10.0.10.103",
        "cpu": { "time": "2026-12-19T12:16:47Z", "usageNanoCores": 680500053 },
        "memory": { "workingSetBytes": 7242563584, "usageBytes": 8000000000 },
        "fs": { "usedBytes": 27086553088, "capacityBytes": 38012977152 }
      },
      "pods": [
        {
          "podRef": { "name": "cert-manager-8455fdbf67-vpxb4", "namespace": "cert-manager", "uid": "x" },
          "cpu": { "usageNanoCores": 15512036 },
          "memory": { "workingSetBytes": 55001088 }
        },
        {
          "podRef": { "name": "playnext-backend-66b8c9cbf7-q6jlm", "namespace": "default", "uid": "y" },
          "cpu": { "usageNanoCores": 0 },
          "memory": { "usageBytes": 12345678 }
        }
      ]
    }"#;

    #[test]
    fn summary_parses_and_maps() {
        let summary: KubeletSummary = serde_json::from_str(SUMMARY).unwrap();
        let (node, pods) = usage_from_summary(&summary);
        let node = node.unwrap();
        assert_eq!(node.name, "10.0.10.103");
        assert_eq!(node.cpu_millis, 681);
        assert_eq!(node.memory_bytes, 7242563584);
        assert_eq!(node.fs_percent, Some(71.3));
        assert_eq!(pods.len(), 2);
        assert_eq!(pods[0].namespace, "cert-manager");
        assert_eq!(pods[0].cpu_millis, 16);
        assert_eq!(pods[0].memory_bytes, 55001088);
        // Falls back to usageBytes when workingSetBytes is missing.
        assert_eq!(pods[1].memory_bytes, 12345678);
        assert_eq!(pods[1].cpu_millis, 0);
    }

    #[test]
    fn summary_tolerates_missing_fields() {
        let summary: KubeletSummary = serde_json::from_str(r#"{"pods":[]}"#).unwrap();
        let (node, pods) = usage_from_summary(&summary);
        assert!(node.is_none());
        assert!(pods.is_empty());
    }

    #[test]
    fn metrics_api_parses() {
        let raw = r#"{"kind":"PodMetricsList","items":[
          {"metadata":{"name":"a","namespace":"default"},"usage":{"cpu":"12m","memory":"1048576Ki"}},
          {"metadata":{"name":"b","namespace":"kube-system"},"usage":{"cpu":"1500000n","memory":"64Mi"}}
        ]}"#;
        let pods = usage_from_metrics_api(raw).unwrap();
        assert_eq!(pods.len(), 2);
        assert_eq!(pods[0].cpu_millis, 12);
        assert_eq!(pods[0].memory_bytes, 1048576 * 1024);
        assert_eq!(pods[1].cpu_millis, 2);
        assert_eq!(pods[1].memory_bytes, 64 * 1024 * 1024);
    }

    #[test]
    fn capacity_percentages() {
        let mut nodes = vec![NodeUsage {
            name: "n1".into(),
            cpu_millis: 681,
            memory_bytes: 7242563584,
            cpu_percent: None,
            memory_percent: None,
            fs_used_bytes: None,
            fs_capacity_bytes: None,
            fs_percent: None,
        }];
        let mut cap = BTreeMap::new();
        cap.insert("n1".to_string(), (Some(1830), Some(9650140u64 * 1024)));
        apply_node_capacity(&mut nodes, &cap);
        assert_eq!(nodes[0].cpu_percent, Some(37.2));
        assert_eq!(nodes[0].memory_percent, Some(73.3));
    }

    #[test]
    fn unavailable_status_serializes() {
        let report = MetricsReport {
            available: false,
            source: MetricsSource::None.as_str().to_string(),
            reason: Some("metrics.k8s.io is not installed".into()),
            pods: vec![],
            nodes: vec![],
            sampled_at: "2026-12-19T00:00:00Z".into(),
        };
        let status = status_of(&report);
        assert!(!status.available);
        assert_eq!(status.source, MetricsSource::None);
    }
}
