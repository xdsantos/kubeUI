//! Read-only cluster access. Every method here is a GET.
//!
//! The client wraps one kubeconfig context. It never reads Secrets, never execs,
//! and never sends anything but GET requests to the API server.

use std::path::{Path, PathBuf};

use k8s_openapi::api::apps::v1::{DaemonSet, Deployment, StatefulSet};
use k8s_openapi::api::batch::v1::{CronJob, Job};
use k8s_openapi::api::core::v1::{Event, Namespace, Node, Pod};
use kube::api::{Api, ListParams};
use kube::config::{KubeConfigOptions, Kubeconfig};
use kube::{Client, Config};

use crate::error::{Error, Result};

/// A live connection plus the identity of the context behind it.
#[derive(Clone)]
pub struct Cluster {
    client: Client,
    context: String,
    default_namespace: String,
}

impl Cluster {
    /// Load the kubeconfig from `KUBECONFIG` or `~/.kube/config` and use the
    /// current context. `override_context` wins when set.
    pub async fn connect(override_context: Option<&str>) -> Result<Self> {
        let kubeconfig = read_merged_kubeconfig()?;
        let current = override_context
            .map(str::to_string)
            .or_else(|| kubeconfig.current_context.clone())
            .ok_or_else(|| Error::Kubeconfig("kubeconfig has no current-context".into()))?;
        Self::connect_context(&kubeconfig, &current).await
    }

    /// Build a client for one named context of an already merged kubeconfig.
    ///
    /// This is what the multi-cluster registry uses: one merge, then a client per
    /// context, so a broken context cannot spoil the others.
    pub async fn connect_context(kubeconfig: &Kubeconfig, context: &str) -> Result<Self> {
        let known = kubeconfig.contexts.iter().any(|c| c.name == context);
        if !known {
            return Err(Error::Kubeconfig(format!("no context named {context}")));
        }

        let options = KubeConfigOptions {
            context: Some(context.to_string()),
            ..Default::default()
        };
        let config = Config::from_custom_kubeconfig(kubeconfig.clone(), &options)
            .await
            .map_err(|e| Error::Kubeconfig(format!("context {context}: {e}")))?;

        let default_namespace = config.default_namespace.clone();
        let client = Client::try_from(config)
            .map_err(|e| Error::Kubeconfig(format!("client for {context}: {e}")))?;

        Ok(Self {
            client,
            context: context.to_string(),
            default_namespace,
        })
    }

    pub fn context(&self) -> &str {
        &self.context
    }

    pub fn default_namespace(&self) -> &str {
        &self.default_namespace
    }

    pub fn client(&self) -> &Client {
        &self.client
    }

    // -- discovery ----------------------------------------------------------

    /// Every context in the merged kubeconfig, plus the one we are using.
    pub fn contexts(&self) -> Result<(String, Vec<String>)> {
        let kubeconfig = read_merged_kubeconfig()?;
        Ok((self.context.clone(), context_names(&kubeconfig)))
    }

    pub async fn server_version(&self) -> Option<String> {
        self.client
            .apiserver_version()
            .await
            .ok()
            .map(|v| v.git_version)
    }

    // -- lists --------------------------------------------------------------

    pub async fn namespaces(&self) -> Result<Vec<Namespace>> {
        let api: Api<Namespace> = Api::all(self.client.clone());
        Ok(api.list(&ListParams::default()).await?.items)
    }

    pub async fn nodes(&self) -> Result<Vec<Node>> {
        let api: Api<Node> = Api::all(self.client.clone());
        Ok(api.list(&ListParams::default()).await?.items)
    }

    /// Pods in one namespace, or all namespaces when `namespace` is `None`.
    pub async fn pods(&self, namespace: Option<&str>) -> Result<Vec<Pod>> {
        let api: Api<Pod> = match namespace {
            Some(ns) => Api::namespaced(self.client.clone(), ns),
            None => Api::all(self.client.clone()),
        };
        Ok(api.list(&ListParams::default()).await?.items)
    }

    pub async fn pod(&self, namespace: &str, name: &str) -> Result<Pod> {
        let api: Api<Pod> = Api::namespaced(self.client.clone(), namespace);
        Ok(api.get(name).await?)
    }

    pub async fn deployments(&self, namespace: Option<&str>) -> Result<Vec<Deployment>> {
        let api: Api<Deployment> = match namespace {
            Some(ns) => Api::namespaced(self.client.clone(), ns),
            None => Api::all(self.client.clone()),
        };
        Ok(api.list(&ListParams::default()).await?.items)
    }

    pub async fn statefulsets(&self, namespace: Option<&str>) -> Result<Vec<StatefulSet>> {
        let api: Api<StatefulSet> = match namespace {
            Some(ns) => Api::namespaced(self.client.clone(), ns),
            None => Api::all(self.client.clone()),
        };
        Ok(api.list(&ListParams::default()).await?.items)
    }

    pub async fn daemonsets(&self, namespace: Option<&str>) -> Result<Vec<DaemonSet>> {
        let api: Api<DaemonSet> = match namespace {
            Some(ns) => Api::namespaced(self.client.clone(), ns),
            None => Api::all(self.client.clone()),
        };
        Ok(api.list(&ListParams::default()).await?.items)
    }

    pub async fn jobs(&self, namespace: Option<&str>) -> Result<Vec<Job>> {
        let api: Api<Job> = match namespace {
            Some(ns) => Api::namespaced(self.client.clone(), ns),
            None => Api::all(self.client.clone()),
        };
        Ok(api.list(&ListParams::default()).await?.items)
    }

    pub async fn cronjobs(&self, namespace: Option<&str>) -> Result<Vec<CronJob>> {
        let api: Api<CronJob> = match namespace {
            Some(ns) => Api::namespaced(self.client.clone(), ns),
            None => Api::all(self.client.clone()),
        };
        Ok(api.list(&ListParams::default()).await?.items)
    }

    /// Events, newest first. `namespace` `None` means all namespaces.
    pub async fn events(&self, namespace: Option<&str>) -> Result<Vec<Event>> {
        let api: Api<Event> = match namespace {
            Some(ns) => Api::namespaced(self.client.clone(), ns),
            None => Api::all(self.client.clone()),
        };
        // The server sorts nothing reliably; sort locally by last seen.
        let mut items = api.list(&ListParams::default()).await?.items;
        items.sort_by_key(|e| {
            let last = event_timestamp(e);
            std::cmp::Reverse(last)
        });
        Ok(items)
    }

    /// Events that involve one object, for pod detail.
    pub async fn events_for(&self, namespace: &str, kind: &str, name: &str) -> Result<Vec<Event>> {
        let api: Api<Event> = Api::namespaced(self.client.clone(), namespace);
        let lp = ListParams::default().fields(&format!("involvedObject.name={name}"));
        let mut items: Vec<Event> = api
            .list(&lp)
            .await?
            .items
            .into_iter()
            .filter(|e| {
                e.involved_object
                    .kind
                    .as_deref()
                    .is_none_or(|k| k.eq_ignore_ascii_case(kind))
            })
            .collect();
        items.sort_by_key(|e| std::cmp::Reverse(event_timestamp(e)));
        Ok(items)
    }

    // -- raw reads ----------------------------------------------------------

    /// `GET /api/v1/nodes/{node}/proxy/stats/summary` through the API server.
    /// This is the fallback when `metrics.k8s.io` is missing.
    pub async fn node_stats_summary(&self, node: &str) -> Result<String> {
        let path = format!("/api/v1/nodes/{node}/proxy/stats/summary");
        let req = http::Request::get(path)
            .body(Vec::new())
            .map_err(|e| Error::BadRequest(format!("bad kubelet stats path: {e}")))?;
        self.client.request_text(req).await.map_err(Error::from)
    }

    /// `GET /apis/metrics.k8s.io/v1beta1/pods`, used when Metrics Server exists.
    pub async fn metrics_api_pods(&self) -> Result<String> {
        let req = http::Request::get("/apis/metrics.k8s.io/v1beta1/pods")
            .body(Vec::new())
            .map_err(|e| Error::BadRequest(format!("bad metrics path: {e}")))?;
        self.client.request_text(req).await.map_err(Error::from)
    }

    /// `GET /apis/metrics.k8s.io/v1beta1/nodes`.
    pub async fn metrics_api_nodes(&self) -> Result<String> {
        let req = http::Request::get("/apis/metrics.k8s.io/v1beta1/nodes")
            .body(Vec::new())
            .map_err(|e| Error::BadRequest(format!("bad metrics path: {e}")))?;
        self.client.request_text(req).await.map_err(Error::from)
    }
}

/// Timestamp used to order events: last seen, then first seen, then creation.
pub fn event_timestamp(e: &Event) -> chrono::DateTime<chrono::Utc> {
    crate::util::k8s_time(e.last_timestamp.as_ref())
        .or_else(|| crate::util::k8s_time(e.first_timestamp.as_ref()))
        .or_else(|| crate::util::k8s_time(e.metadata.creation_timestamp.as_ref()))
        .unwrap_or_else(|| chrono::DateTime::from_timestamp(0, 0).unwrap_or_default())
}

/// Paths listed in `KUBECONFIG`, in order. Empty when the variable is unset.
///
/// Uses the platform separator (`;` on Windows, `:` elsewhere) and drops entries
/// that are empty or not files, exactly like kubectl does.
pub fn kubeconfig_paths() -> Vec<PathBuf> {
    match std::env::var_os("KUBECONFIG") {
        Some(value) => std::env::split_paths(&value)
            .filter(|p| !p.as_os_str().is_empty())
            .filter(|p| p.is_file())
            .collect(),
        None => Vec::new(),
    }
}

/// The default kubeconfig path, `%USERPROFILE%\.kube\config` on Windows.
pub fn default_kubeconfig_path() -> Result<PathBuf> {
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .ok_or_else(|| Error::Kubeconfig("no USERPROFILE or HOME set".into()))?;
    Ok(home.join(".kube").join("config"))
}

/// The single kubeconfig path kubectl would use: the first `KUBECONFIG` entry,
/// else the default path.
pub fn kubeconfig_path() -> Result<PathBuf> {
    if let Some(first) = kubeconfig_paths().into_iter().next() {
        return Ok(first);
    }
    let path = default_kubeconfig_path()?;
    if !path.is_file() {
        return Err(Error::Kubeconfig(format!(
            "no kubeconfig at {}",
            path.display()
        )));
    }
    Ok(path)
}

/// Read and merge every kubeconfig file, the way kubectl does.
///
/// Merge rules come from `Kubeconfig::merge`: the first file to set a value wins.
/// A single unreadable file is skipped rather than failing the whole set, but if
/// nothing loads we return the error so the message stays useful.
pub fn read_merged_kubeconfig() -> Result<Kubeconfig> {
    let mut paths = kubeconfig_paths();
    if paths.is_empty() {
        paths.push(default_kubeconfig_path()?);
    }

    let mut merged: Option<Kubeconfig> = None;
    let mut first_error: Option<String> = None;

    for path in &paths {
        match Kubeconfig::read_from(path) {
            Ok(config) => {
                let config = normalize(config);
                merged = Some(match merged {
                    None => config,
                    Some(current) => current.merge(config).map_err(|e| {
                        Error::Kubeconfig(format!("merging {}: {e}", path.display()))
                    })?,
                });
            }
            Err(e) => {
                if first_error.is_none() {
                    first_error = Some(format!("{}: {e}", path.display()));
                }
            }
        }
    }

    match merged {
        Some(config) => Ok(config),
        None => Err(Error::Kubeconfig(format!(
            "could not read any kubeconfig ({})",
            first_error.unwrap_or_else(|| "no files".into())
        ))),
    }
}

/// Sorted, de-duplicated context names from a merged kubeconfig.
pub fn context_names(kubeconfig: &Kubeconfig) -> Vec<String> {
    let mut names: Vec<String> = kubeconfig.contexts.iter().map(|c| c.name.clone()).collect();
    names.sort();
    names.dedup();
    names
}

/// Blank `kind` / `apiVersion` fields are treated as absent.
///
/// kubectl accepts `kind: ''`, and OCI's own kubeconfig writer emits it. kube-rs
/// compares those fields literally during a merge and refuses a mismatch, which
/// would make a perfectly good pair of files unmergeable. Clearing the blank
/// strings restores kubectl's behaviour without changing any real value.
fn normalize(mut config: Kubeconfig) -> Kubeconfig {
    if config.kind.as_deref().is_some_and(|k| k.trim().is_empty()) {
        config.kind = None;
    }
    if config
        .api_version
        .as_deref()
        .is_some_and(|v| v.trim().is_empty())
    {
        config.api_version = None;
    }
    config
}

/// Test helper: does this path look like a kubeconfig file?
pub fn is_kubeconfig(path: &Path) -> bool {
    path.is_file()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kubeconfig(yaml: &str) -> Kubeconfig {
        serde_yaml_free(yaml)
    }

    /// kube's `Kubeconfig` is serde-deserializable; tests build fixtures from YAML
    /// without pulling a yaml crate in by hand.
    fn serde_yaml_free(yaml: &str) -> Kubeconfig {
        // serde_json cannot read YAML, so fixtures are written as JSON below.
        serde_json::from_str(yaml).expect("fixture is JSON")
    }

    #[test]
    fn merge_keeps_first_file_wins() {
        let first = kubeconfig(
            r#"{
              "current-context": "alpha",
              "clusters": [ { "name": "c1", "cluster": { "server": "https://alpha" } } ],
              "contexts": [ { "name": "alpha", "context": { "cluster": "c1", "user": "u1" } } ],
              "users": [ { "name": "u1", "user": { "token": "t1" } } ]
            }"#,
        );
        let second = kubeconfig(
            r#"{
              "current-context": "beta",
              "clusters": [ { "name": "c2", "cluster": { "server": "https://beta" } } ],
              "contexts": [ { "name": "beta", "context": { "cluster": "c2", "user": "u2" } } ],
              "users": [ { "name": "u2", "user": { "token": "t2" } } ]
            }"#,
        );

        let merged = first.merge(second).expect("merge");
        // First file wins for current-context, like kubectl.
        assert_eq!(merged.current_context.as_deref(), Some("alpha"));
        assert_eq!(context_names(&merged), vec!["alpha".to_string(), "beta".to_string()]);
    }

    #[test]
    fn context_names_are_sorted_and_unique() {
        let config = kubeconfig(
            r#"{
              "contexts": [
                { "name": "zeta", "context": { "cluster": "c", "user": "u" } },
                { "name": "alpha", "context": { "cluster": "c", "user": "u" } },
                { "name": "alpha", "context": { "cluster": "c", "user": "u" } }
              ]
            }"#,
        );
        assert_eq!(context_names(&config), vec!["alpha".to_string(), "zeta".to_string()]);
    }

    #[test]
    fn empty_kubeconfig_has_no_contexts() {
        let config = Kubeconfig::default();
        assert!(context_names(&config).is_empty());
    }

    #[test]
    fn blank_kind_does_not_block_merge() {
        // OCI's kubeconfig writer emits `kind: ''`, which kube-rs would otherwise
        // treat as a conflicting kind.
        let blank = normalize(kubeconfig(
            r#"{
              "kind": "",
              "apiVersion": "",
              "contexts": [ { "name": "alpha", "context": { "cluster": "c1", "user": "u" } } ]
            }"#,
        ));
        let other = normalize(kubeconfig(
            r#"{
              "kind": "Config",
              "apiVersion": "v1",
              "contexts": [ { "name": "beta", "context": { "cluster": "c2", "user": "u" } } ]
            }"#,
        ));
        let merged = blank.merge(other).expect("blank kind should merge");
        assert_eq!(
            context_names(&merged),
            vec!["alpha".to_string(), "beta".to_string()]
        );
    }

    #[test]
    fn normalize_leaves_real_values_alone() {
        let config = normalize(kubeconfig(
            r#"{
              "kind": "Config",
              "apiVersion": "v1",
              "contexts": [ { "name": "alpha", "context": { "cluster": "c1", "user": "u" } } ]
            }"#,
        ));
        assert_eq!(config.kind.as_deref(), Some("Config"));
        assert_eq!(config.api_version.as_deref(), Some("v1"));
    }
}
