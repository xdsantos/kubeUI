//! Multi-cluster registry.
//!
//! One merged kubeconfig, one `ClusterState` per context. Every context is
//! independent: a cluster that is down, slow, or misconfigured only affects its
//! own entry, never the list and never the other contexts.

use std::collections::BTreeMap;
use std::sync::Arc;

use kube::config::Kubeconfig;
use tokio::sync::RwLock;

use crate::client::{context_names, read_merged_kubeconfig, Cluster};
use crate::error::{Error, Result};
use crate::state::ClusterState;

/// Per-context status for `GET /api/clusters`.
#[derive(Debug, Clone)]
pub struct ClusterStatus {
    pub name: String,
    pub reachable: bool,
    pub healthy: bool,
    pub nodes: usize,
    pub nodes_ready: usize,
    pub pods: usize,
    pub pods_running: usize,
    pub error: Option<String>,
}

/// All contexts we know about, plus a lazily built state for each.
pub struct Registry {
    /// Merged context names, sorted.
    names: Vec<String>,
    /// The context the UI starts on: `KUBEUI_CONTEXT`, else current-context.
    current: String,
    /// One entry per context that has been requested at least once.
    states: RwLock<BTreeMap<String, Arc<ClusterState>>>,
    /// The merged config, kept so a new context can be connected without re-reading.
    kubeconfig: Kubeconfig,
}

impl Registry {
    /// Merge every kubeconfig file and pick the starting context.
    ///
    /// Fails only when no kubeconfig can be read at all. A cluster being down is
    /// not an error here: that is discovered per context.
    pub fn load() -> Result<Self> {
        let kubeconfig = read_merged_kubeconfig()?;
        let names = context_names(&kubeconfig);

        if names.is_empty() {
            return Err(Error::Kubeconfig("kubeconfig lists no contexts".into()));
        }

        let current = std::env::var("KUBEUI_CONTEXT")
            .ok()
            .map(|c| c.trim().to_string())
            .filter(|c| !c.is_empty())
            .or_else(|| kubeconfig.current_context.clone())
            .filter(|c| names.iter().any(|n| n == c))
            .unwrap_or_else(|| names[0].clone());

        Ok(Self {
            names,
            current,
            states: RwLock::new(BTreeMap::new()),
            kubeconfig,
        })
    }

    /// Build a registry from an explicit config, for tests.
    pub fn from_config(kubeconfig: Kubeconfig, current: Option<String>) -> Result<Self> {
        let names = context_names(&kubeconfig);
        if names.is_empty() {
            return Err(Error::Kubeconfig("kubeconfig lists no contexts".into()));
        }
        // An explicit request wins, then the file's current-context, then the
        // first context alphabetically.
        let current = current
            .filter(|c| names.iter().any(|n| n == c))
            .or_else(|| {
                kubeconfig
                    .current_context
                    .clone()
                    .filter(|c| names.iter().any(|n| n == c))
            })
            .unwrap_or_else(|| names[0].clone());
        Ok(Self {
            names,
            current,
            states: RwLock::new(BTreeMap::new()),
            kubeconfig,
        })
    }

    pub fn names(&self) -> &[String] {
        &self.names
    }

    pub fn current(&self) -> &str {
        &self.current
    }

    /// Is this a context we know about?
    pub fn knows(&self, context: &str) -> bool {
        self.names.iter().any(|n| n == context)
    }

    /// The state for one context, connecting on first use.
    ///
    /// Connecting is cached: the second caller reuses the same client and
    /// snapshot. A connection failure is returned, not cached as success.
    pub async fn state_for(&self, context: &str) -> Result<Arc<ClusterState>> {
        if !self.knows(context) {
            return Err(Error::BadRequest(format!("unknown context {context}")));
        }
        if let Some(existing) = self.states.read().await.get(context) {
            return Ok(Arc::clone(existing));
        }

        let cluster = Cluster::connect_context(&self.kubeconfig, context).await?;
        let state = Arc::new(ClusterState::new(cluster));

        // Another task may have won the race; keep whichever landed first so all
        // callers share one poller.
        let mut guard = self.states.write().await;
        if let Some(existing) = guard.get(context) {
            return Ok(Arc::clone(existing));
        }
        guard.insert(context.to_string(), Arc::clone(&state));
        Ok(state)
    }

    /// A state that is already connected, without connecting.
    pub async fn connected(&self, context: &str) -> Option<Arc<ClusterState>> {
        self.states.read().await.get(context).map(Arc::clone)
    }

    /// Snapshot of every context for `/api/clusters`.
    ///
    /// Contexts that have not been touched yet are probed once here, in parallel,
    /// so the first call fills the whole table. Each probe is isolated: a failure
    /// becomes `reachable: false` with a short reason.
    pub async fn statuses(&self) -> Vec<ClusterStatus> {
        let mut out = Vec::with_capacity(self.names.len());

        // Ensure every context has a state or a recorded failure, in parallel.
        let probes = self.names.iter().map(|name| async move {
            let state = self.state_for(name).await;
            (name.clone(), state)
        });
        let results = futures::future::join_all(probes).await;

        for (name, state) in results {
            match state {
                Ok(state) => out.push(status_of(&name, &state).await),
                Err(e) => out.push(ClusterStatus {
                    name,
                    reachable: false,
                    healthy: false,
                    nodes: 0,
                    nodes_ready: 0,
                    pods: 0,
                    pods_running: 0,
                    error: Some(short_error(&e)),
                }),
            }
        }

        // Stable order: the current context first, then alphabetical.
        out.sort_by(|a, b| {
            let a_current = a.name == self.current;
            let b_current = b.name == self.current;
            b_current.cmp(&a_current).then_with(|| a.name.cmp(&b.name))
        });
        out
    }

    /// Refresh every known context in parallel. Used by the background poller.
    ///
    /// Contexts in a backoff window are skipped, so a cluster that is switched off
    /// costs one connection attempt per window, not one per tick.
    pub async fn refresh_all(&self) {
        let states: Vec<Arc<ClusterState>> = {
            let guard = self.states.read().await;
            guard.values().map(Arc::clone).collect()
        };
        let passes = states.iter().map(|state| async move {
            if state.is_backing_off().await {
                return;
            }
            if let Err(e) = state.refresh().await {
                // One line per backoff window, not per tick.
                tracing::warn!(context = state.context(), error = %e, "snapshot pass failed");
            }
        });
        futures::future::join_all(passes).await;
    }
}

/// Build a status row from a state's latest snapshot.
async fn status_of(name: &str, state: &Arc<ClusterState>) -> ClusterStatus {
    match state.snapshot().await {
        Some(snapshot) => {
            let ov = &snapshot.overview;
            ClusterStatus {
                name: name.to_string(),
                reachable: true,
                healthy: ov.healthy,
                nodes: ov.node_count,
                nodes_ready: ov.nodes_ready,
                pods: ov.pods.total,
                pods_running: ov.pods.running,
                error: None,
            }
        }
        None => {
            // No snapshot yet: try one pass so a first call is not empty.
            match state.refresh().await {
                Ok(snapshot) => {
                    let ov = &snapshot.overview;
                    ClusterStatus {
                        name: name.to_string(),
                        reachable: true,
                        healthy: ov.healthy,
                        nodes: ov.node_count,
                        nodes_ready: ov.nodes_ready,
                        pods: ov.pods.total,
                        pods_running: ov.pods.running,
                        error: None,
                    }
                }
                Err(e) => ClusterStatus {
                    name: name.to_string(),
                    reachable: false,
                    healthy: false,
                    nodes: 0,
                    nodes_ready: 0,
                    pods: 0,
                    pods_running: 0,
                    error: Some(short_error(&e)),
                },
            }
        }
    }
}

/// One readable line for the UI, without a full error dump.
///
/// Auth plugins can print whole blocks of text (and might print anything at all),
/// so the message is cut at the first line break and at any `Output {` dump. The
/// UI only needs the cause, not the plugin's transcript.
pub fn short_error(e: &Error) -> String {
    let text = e.to_string();
    // Strip the internal prefixes so the UI shows the cause, not our layering.
    let text = text
        .strip_prefix("cluster: ")
        .or_else(|| text.strip_prefix("kubeconfig: "))
        .unwrap_or(&text);

    let text = text
        .split(['\n', '\r'])
        .next()
        .unwrap_or(text)
        .split("Output {")
        .next()
        .unwrap_or(text)
        .trim()
        .trim_end_matches(':')
        .trim();

    if text.len() > 240 {
        format!("{}...", &text[..240])
    } else {
        text.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(json: &str) -> Kubeconfig {
        serde_json::from_str(json).expect("fixture is JSON")
    }

    #[test]
    fn registry_lists_every_context() {
        let cfg = config(
            r#"{
              "current-context": "beta",
              "contexts": [
                { "name": "alpha", "context": { "cluster": "c1", "user": "u" } },
                { "name": "beta", "context": { "cluster": "c2", "user": "u" } }
              ]
            }"#,
        );
        let registry = Registry::from_config(cfg, None).unwrap();
        assert_eq!(registry.names(), ["alpha", "beta"]);
        assert_eq!(registry.current(), "beta");
        assert!(registry.knows("alpha"));
        assert!(!registry.knows("gamma"));
    }

    #[test]
    fn explicit_current_wins_when_known() {
        let cfg = config(
            r#"{
              "current-context": "beta",
              "contexts": [
                { "name": "alpha", "context": { "cluster": "c1", "user": "u" } },
                { "name": "beta", "context": { "cluster": "c2", "user": "u" } }
              ]
            }"#,
        );
        let registry = Registry::from_config(cfg, Some("alpha".into())).unwrap();
        assert_eq!(registry.current(), "alpha");
    }

    #[test]
    fn unknown_current_falls_back_to_first() {
        let cfg = config(
            r#"{
              "current-context": "gone",
              "contexts": [
                { "name": "alpha", "context": { "cluster": "c1", "user": "u" } }
              ]
            }"#,
        );
        let registry = Registry::from_config(cfg, Some("missing".into())).unwrap();
        assert_eq!(registry.current(), "alpha");
    }

    #[test]
    fn empty_config_is_an_error() {
        let cfg = Kubeconfig::default();
        assert!(Registry::from_config(cfg, None).is_err());
    }

    #[tokio::test]
    async fn unknown_context_is_a_bad_request() {
        let cfg = config(
            r#"{
              "contexts": [ { "name": "alpha", "context": { "cluster": "c1", "user": "u" } } ]
            }"#,
        );
        let registry = Registry::from_config(cfg, None).unwrap();
        let err = match registry.state_for("nope").await {
            Ok(_) => panic!("expected an error for an unknown context"),
            Err(e) => e,
        };
        assert!(matches!(err, Error::BadRequest(_)), "got {err}");
    }

    #[test]
    fn short_error_strips_internal_prefixes() {
        let e = Error::Kubeconfig("context x: connection refused".into());
        assert_eq!(short_error(&e), "context x: connection refused");
        let e = Error::Kube(Box::new(kube::Error::Service("boom".into())));
        assert!(!short_error(&e).contains("cluster: "));
    }

    #[test]
    fn short_error_truncates_long_text() {
        let long = "x".repeat(500);
        let e = Error::Kubeconfig(long);
        let text = short_error(&e);
        assert!(text.len() <= 243, "len {}", text.len());
        assert!(text.ends_with("..."));
    }

    #[test]
    fn short_error_drops_auth_plugin_dump() {
        // An auth plugin's raw output must not reach the UI, and must never carry
        // anything it printed beyond the first line.
        let e = Error::Kubeconfig(
            "client for ctx: auth error: auth exec command 'oci' failed with status exit code: 1: \
             Output { status: ExitStatus(1), stdout: \"ERROR: no config\\nsecond line\" }"
                .into(),
        );
        let text = short_error(&e);
        assert!(!text.contains("Output {"), "{text}");
        assert!(!text.contains("second line"), "{text}");
        assert!(text.contains("auth exec command"), "{text}");
    }

    #[test]
    fn short_error_is_one_line() {
        let e = Error::Kubeconfig("first line\nsecond line".into());
        assert_eq!(short_error(&e), "first line");
    }
}
