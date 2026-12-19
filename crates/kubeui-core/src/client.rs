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
        let path = kubeconfig_path()?;
        let kubeconfig = Kubeconfig::read_from(&path).map_err(|e| {
            Error::Kubeconfig(format!("could not read {}: {e}", path.display()))
        })?;

        let current = override_context
            .map(str::to_string)
            .or_else(|| kubeconfig.current_context.clone())
            .ok_or_else(|| Error::Kubeconfig("kubeconfig has no current-context".into()))?;

        let options = KubeConfigOptions {
            context: Some(current.clone()),
            ..Default::default()
        };
        let config = Config::from_custom_kubeconfig(kubeconfig, &options)
            .await
            .map_err(|e| Error::Kubeconfig(format!("context {current}: {e}")))?;

        let default_namespace = config.default_namespace.clone();
        let client = Client::try_from(config)
            .map_err(|e| Error::Kubeconfig(format!("client for {current}: {e}")))?;

        Ok(Self {
            client,
            context: current,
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

    /// Every context in the kubeconfig, plus the one we are using.
    pub fn contexts(&self) -> Result<(String, Vec<String>)> {
        let path = kubeconfig_path()?;
        let kubeconfig = Kubeconfig::read_from(&path)
            .map_err(|e| Error::Kubeconfig(format!("could not read {}: {e}", path.display())))?;
        let mut names: Vec<String> = kubeconfig
            .contexts
            .iter()
            .map(|c| c.name.clone())
            .collect();
        names.sort();
        names.dedup();
        Ok((self.context.clone(), names))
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

/// `KUBECONFIG` (first path only) or `%USERPROFILE%\.kube\config`.
pub fn kubeconfig_path() -> Result<PathBuf> {
    if let Ok(raw) = std::env::var("KUBECONFIG") {
        if let Some(first) = raw.split(';').chain(raw.split(':')).find(|p| !p.is_empty()) {
            let p = PathBuf::from(first);
            if p.is_file() {
                return Ok(p);
            }
        }
    }
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .ok_or_else(|| Error::Kubeconfig("no USERPROFILE or HOME set".into()))?;
    let path = home.join(".kube").join("config");
    if !path.is_file() {
        return Err(Error::Kubeconfig(format!(
            "no kubeconfig at {}",
            path.display()
        )));
    }
    Ok(path)
}

/// Test helper: does this path look like a kubeconfig file?
pub fn is_kubeconfig(path: &Path) -> bool {
    path.is_file()
}
