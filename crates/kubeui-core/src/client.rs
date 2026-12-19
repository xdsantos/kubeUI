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
use serde::de::DeserializeOwned;

use crate::error::{Error, Result};

/// Page size for list calls. A busy namespace can hold more objects than one
/// Kubernetes response should carry, so every list follows the continue token.
const LIST_PAGE: u32 = 500;

async fn list_pages<K>(api: &Api<K>, base: ListParams) -> Result<Vec<K>>
where
    K: Clone + DeserializeOwned + std::fmt::Debug,
{
    let mut items = Vec::new();
    let mut continue_token: Option<String> = None;
    loop {
        let mut lp = base.clone().limit(LIST_PAGE);
        if let Some(token) = continue_token.as_deref() {
            lp = lp.continue_token(token);
        }
        let page = api.list(&lp).await?;
        items.extend(page.items);
        continue_token = page.metadata.continue_.filter(|token| !token.is_empty());
        if continue_token.is_none() {
            break;
        }
    }
    Ok(items)
}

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
        list_pages(&api, ListParams::default()).await
    }

    pub async fn nodes(&self) -> Result<Vec<Node>> {
        let api: Api<Node> = Api::all(self.client.clone());
        list_pages(&api, ListParams::default()).await
    }

    /// Pods in one namespace, or all namespaces when `namespace` is `None`.
    pub async fn pods(&self, namespace: Option<&str>) -> Result<Vec<Pod>> {
        let api: Api<Pod> = match namespace {
            Some(ns) => Api::namespaced(self.client.clone(), ns),
            None => Api::all(self.client.clone()),
        };
        list_pages(&api, ListParams::default()).await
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
        list_pages(&api, ListParams::default()).await
    }

    pub async fn statefulsets(&self, namespace: Option<&str>) -> Result<Vec<StatefulSet>> {
        let api: Api<StatefulSet> = match namespace {
            Some(ns) => Api::namespaced(self.client.clone(), ns),
            None => Api::all(self.client.clone()),
        };
        list_pages(&api, ListParams::default()).await
    }

    pub async fn daemonsets(&self, namespace: Option<&str>) -> Result<Vec<DaemonSet>> {
        let api: Api<DaemonSet> = match namespace {
            Some(ns) => Api::namespaced(self.client.clone(), ns),
            None => Api::all(self.client.clone()),
        };
        list_pages(&api, ListParams::default()).await
    }

    pub async fn jobs(&self, namespace: Option<&str>) -> Result<Vec<Job>> {
        let api: Api<Job> = match namespace {
            Some(ns) => Api::namespaced(self.client.clone(), ns),
            None => Api::all(self.client.clone()),
        };
        list_pages(&api, ListParams::default()).await
    }

    pub async fn cronjobs(&self, namespace: Option<&str>) -> Result<Vec<CronJob>> {
        let api: Api<CronJob> = match namespace {
            Some(ns) => Api::namespaced(self.client.clone(), ns),
            None => Api::all(self.client.clone()),
        };
        list_pages(&api, ListParams::default()).await
    }

    /// Events, newest first. `namespace` `None` means all namespaces.
    pub async fn events(&self, namespace: Option<&str>) -> Result<Vec<Event>> {
        let api: Api<Event> = match namespace {
            Some(ns) => Api::namespaced(self.client.clone(), ns),
            None => Api::all(self.client.clone()),
        };
        // The server sorts nothing reliably; sort locally by last seen.
        let mut items = list_pages(&api, ListParams::default()).await?;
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
        let mut items: Vec<Event> = list_pages(&api, lp)
            .await?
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

/// A kubeconfig is a few KiB; anything this big is not one.
const MAX_KUBECONFIG_BYTES: u64 = 4 * 1024 * 1024;

/// How deep to look under `~/.kube`. One level covers `config-nitro-eks-prod`;
/// two covers a user who nests one folder further.
const MAX_SCAN_DEPTH: usize = 2;

/// The user's home directory, from `USERPROFILE` (Windows) or `HOME`.
pub fn home_dir() -> Result<PathBuf> {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| Error::Kubeconfig("no USERPROFILE or HOME set".into()))
}

/// Paths to load, in merge order.
///
/// * `KUBECONFIG` set: exactly those files, in order, the way kubectl does it.
/// * `KUBECONFIG` unset: `~/.kube/config` first, then every other kubeconfig file
///   in `~/.kube`. This is how Lens finds `config-prod`, `config-dev`, and one
///   file per region, which plain kubectl would ignore.
pub fn kubeconfig_paths() -> Vec<PathBuf> {
    if let Some(value) = std::env::var_os("KUBECONFIG") {
        let listed: Vec<PathBuf> = std::env::split_paths(&value)
            .filter(|p| !p.as_os_str().is_empty())
            .filter(|p| p.is_file())
            .collect();
        // A `KUBECONFIG` that points nowhere useful should not hide the directory
        // scan; that is the case where a user wonders why nothing shows up.
        if !listed.is_empty() {
            return listed;
        }
    }

    match home_dir() {
        Ok(home) => discover_kubeconfig_paths(&home),
        Err(_) => Vec::new(),
    }
}

/// Every kubeconfig file in `<home>/.kube`, `config` first, then the rest sorted.
///
/// Searches the directory and one level of subdirectories, because tools like
/// Lens and users with several EKS clusters keep files in folders such as
/// `~/.kube/config-nitro-eks-prod`. Directories (including `cache` and the HTTP
/// cache), dotfiles (`.DS_Store`, editor temp files), lock files, and anything
/// implausibly large are skipped. Whether a candidate is a real kubeconfig is
/// decided later by parsing it, so one odd file can never hide the good ones.
pub fn discover_kubeconfig_paths(home: &Path) -> Vec<PathBuf> {
    let dir = home.join(".kube");
    let primary = dir.join("config");

    let mut paths = Vec::new();
    if primary.is_file() {
        paths.push(primary.clone());
    }

    // Depth-first, sorted at every level, so the order is stable between runs.
    let mut extras = Vec::new();
    collect_kubeconfigs(&dir, &primary, 0, &mut extras);
    extras.sort();
    paths.extend(extras);
    paths
}

/// Directories under `~/.kube` that never hold kubeconfigs.
fn is_ignored_dir_name(name: &str) -> bool {
    if name.starts_with('.') {
        return true;
    }
    let lower = name.to_ascii_lowercase();
    const IGNORED: [&str; 6] = [
        "cache",
        "http-cache",
        "httpcache",
        "tmp",
        "temp",
        "node_modules",
    ];
    IGNORED.iter().any(|skip| lower == *skip)
}

/// Walk `dir`, collecting kubeconfig-looking files, up to [`MAX_SCAN_DEPTH`].
///
/// Depth 0 is `~/.kube` itself. Subfolders are entered so nested files are found,
/// but the walk is bounded so a deep or looping tree cannot stall startup.
fn collect_kubeconfigs(dir: &Path, primary: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if depth > MAX_SCAN_DEPTH {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };

    // Sorted so a directory listing is deterministic on every platform.
    let mut children: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    children.sort();

    for path in children {
        let Ok(meta) = std::fs::metadata(&path) else {
            continue;
        };

        if meta.is_dir() {
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default();
            if !is_ignored_dir_name(name) {
                collect_kubeconfigs(&path, primary, depth + 1, out);
            }
            continue;
        }

        if path == primary {
            continue;
        }
        if looks_like_kubeconfig_file(&path) {
            out.push(path);
        }
    }
}

/// Cheap pre-filter before parsing: a regular, reasonably sized file whose name
/// does not look like a lock, backup, or editor artifact.
fn looks_like_kubeconfig_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() || meta.len() > MAX_KUBECONFIG_BYTES {
        return false;
    }

    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    // `.DS_Store`, `.config.lock`, `.config.swp`, and friends.
    if name.starts_with('.') {
        return false;
    }

    let lower = name.to_ascii_lowercase();
    const SKIP_SUFFIXES: [&str; 6] = [".lock", ".tmp", ".swp", ".swo", ".pid", ".log"];
    !SKIP_SUFFIXES.iter().any(|suffix| lower.ends_with(suffix))
}

/// The default kubeconfig path, `%USERPROFILE%\.kube\config` on Windows.
pub fn default_kubeconfig_path() -> Result<PathBuf> {
    Ok(home_dir()?.join(".kube").join("config"))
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

/// Read and merge every kubeconfig file we can find.
///
/// Merge rules come from `Kubeconfig::merge`: the first file to set a value wins,
/// so `current-context` comes from the first file that sets it.
///
/// A file that fails to parse, or that cannot be merged, is skipped and remembered
/// as a warning. One bad file must never hide the good ones: only when nothing at
/// all loads do we return an error.
pub fn read_merged_kubeconfig() -> Result<Kubeconfig> {
    let paths = kubeconfig_paths();
    if paths.is_empty() {
        return Err(Error::Kubeconfig(format!(
            "no kubeconfig found; expected KUBECONFIG or {}",
            default_kubeconfig_path()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|_| "~/.kube/config".into())
        )));
    }
    merge_kubeconfig_files(&paths)
}

/// Merge an explicit list of files, skipping the ones that do not load.
pub fn merge_kubeconfig_files(paths: &[PathBuf]) -> Result<Kubeconfig> {
    let mut merged: Option<Kubeconfig> = None;
    let mut skipped: Vec<String> = Vec::new();

    for path in paths {
        match Kubeconfig::read_from(path) {
            Ok(config) => {
                let config = normalize(config);
                match merged.take() {
                    None => merged = Some(config),
                    Some(current) => match current.clone().merge(config) {
                        Ok(next) => merged = Some(next),
                        // A single unmergeable file is skipped, not fatal.
                        Err(e) => {
                            skipped.push(format!("{}: {e}", path.display()));
                            merged = Some(current);
                        }
                    },
                }
            }
            Err(e) => skipped.push(format!("{}: {e}", path.display())),
        }
    }

    if !skipped.is_empty() {
        // One line per skipped file at debug level: useful when someone asks why a
        // cluster is missing, quiet the rest of the time.
        tracing::debug!(
            skipped = %skipped.join("; "),
            loaded = paths.len().saturating_sub(skipped.len()),
            "some kubeconfig files were skipped"
        );
    }

    match merged {
        Some(config) => Ok(config),
        None => Err(Error::Kubeconfig(format!(
            "could not read any kubeconfig ({})",
            if skipped.is_empty() {
                "no files".to_string()
            } else {
                skipped.join("; ")
            }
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

    // -- directory discovery (Lens-style) ----------------------------------

    /// A temp directory that cleans itself up, standing in for `~/.kube`.
    struct TempHome(PathBuf);

    impl TempHome {
        fn new(tag: &str) -> Self {
            let unique = format!(
                "kubeui-test-{tag}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_nanos())
                    .unwrap_or(0)
            );
            let path = std::env::temp_dir().join(unique);
            std::fs::create_dir_all(path.join(".kube")).expect("temp home");
            Self(path)
        }

        fn kube(&self) -> PathBuf {
            self.0.join(".kube")
        }

        /// Write a kubeconfig naming one context.
        fn write_config(&self, file: &str, context: &str) -> PathBuf {
            let path = self.kube().join(file);
            let body = format!(
                r#"{{
                  "apiVersion": "v1",
                  "kind": "Config",
                  "clusters": [ {{ "name": "c-{context}", "cluster": {{ "server": "https://{context}.example" }} }} ],
                  "contexts": [ {{ "name": "{context}", "context": {{ "cluster": "c-{context}", "user": "u" }} }} ],
                  "users": [ {{ "name": "u", "user": {{ "token": "placeholder" }} }} ]
                }}"#
            );
            std::fs::write(&path, body).expect("write config");
            path
        }

        fn write_raw(&self, file: &str, body: &str) -> PathBuf {
            let path = self.kube().join(file);
            std::fs::write(&path, body).expect("write raw");
            path
        }
    }

    impl Drop for TempHome {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn discovery_puts_config_first_then_extras_sorted() {
        let home = TempHome::new("order");
        home.write_config("config", "primary");
        home.write_config("config-prod", "prod");
        home.write_config("config-dev", "dev");
        home.write_config("config-eu-west", "eu");

        let paths = discover_kubeconfig_paths(&home.0);
        let names: Vec<String> = paths
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            names,
            vec!["config", "config-dev", "config-eu-west", "config-prod"],
            "config first, then alphabetical"
        );
    }

    #[test]
    fn discovery_skips_cache_dirs_lockfiles_and_dotfiles() {
        let home = TempHome::new("skip");
        home.write_config("config", "primary");
        home.write_config("config-prod", "prod");
        // Things Lens and kubectl must not treat as kubeconfigs.
        std::fs::create_dir_all(home.kube().join("cache")).unwrap();
        std::fs::create_dir_all(home.kube().join("http-cache")).unwrap();
        std::fs::create_dir_all(home.kube().join("config.d")).unwrap();
        home.write_raw(".DS_Store", "junk");
        home.write_raw(".config.swp", "junk");
        home.write_raw("config.lock", "junk");
        home.write_raw("config.tmp", "junk");
        // Junk inside a cache folder must stay ignored too.
        home.write_raw("cache/config", "junk");
        home.write_raw("http-cache/config", "junk");

        let paths = discover_kubeconfig_paths(&home.0);
        let names: Vec<String> = paths
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["config", "config-prod"]);
    }

    #[test]
    fn discovery_finds_kubeconfigs_inside_subfolders() {
        // The Mac case: ~/.kube/config plus ~/.kube/config-nitro-eks-prod/config.
        let home = TempHome::new("nested");
        home.write_config("config", "primary");
        let folder = home.kube().join("config-nitro-eks-prod");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            folder.join("config"),
            r#"{
              "apiVersion": "v1",
              "kind": "Config",
              "clusters": [ { "name": "nitro", "cluster": { "server": "https://nitro.example" } } ],
              "contexts": [ { "name": "nitro-prod", "context": { "cluster": "nitro", "user": "u" } } ],
              "users": [ { "name": "u", "user": { "token": "placeholder" } } ]
            }"#,
        )
        .unwrap();

        let paths = discover_kubeconfig_paths(&home.0);
        assert_eq!(paths.len(), 2, "nested file must be found: {paths:?}");
        assert_eq!(paths[0].file_name().unwrap(), "config");
        assert!(paths[1].starts_with(&folder), "nested path: {:?}", paths[1]);

        let merged = merge_kubeconfig_files(&paths).expect("merge");
        assert_eq!(
            context_names(&merged),
            vec!["nitro-prod".to_string(), "primary".to_string()],
            "both the top-level and nested context are present"
        );
    }

    #[test]
    fn discovery_skips_junk_inside_subfolders() {
        let home = TempHome::new("nested-junk");
        home.write_config("config", "primary");
        let folder = home.kube().join("config-nitro-eks-prod");
        std::fs::create_dir_all(&folder).unwrap();
        // A lock file and a dotfile next to the real kubeconfig in a subfolder.
        std::fs::write(folder.join("config.lock"), "junk").unwrap();
        std::fs::write(folder.join(".DS_Store"), "junk").unwrap();
        std::fs::write(
            folder.join("config"),
            r#"{
              "apiVersion": "v1",
              "kind": "Config",
              "contexts": [ { "name": "nitro-prod", "context": { "cluster": "c", "user": "u" } } ]
            }"#,
        )
        .unwrap();

        let paths = discover_kubeconfig_paths(&home.0);
        let names: Vec<String> = paths
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["config", "config"], "only the real files, not junk");
    }

    #[test]
    fn discovery_stops_at_the_depth_limit() {
        let home = TempHome::new("depth");
        home.write_config("config", "primary");
        // depth 1: found
        let one = home.kube().join("a");
        std::fs::create_dir_all(&one).unwrap();
        std::fs::write(
            one.join("config-one"),
            r#"{ "apiVersion": "v1", "kind": "Config",
                 "contexts": [ { "name": "one", "context": { "cluster": "c", "user": "u" } } ] }"#,
        )
        .unwrap();
        // depth 3: beyond the limit, so not scanned
        let deep = home.kube().join("a").join("b").join("c");
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::write(
            deep.join("config-deep"),
            r#"{ "apiVersion": "v1", "kind": "Config",
                 "contexts": [ { "name": "deep", "context": { "cluster": "c", "user": "u" } } ] }"#,
        )
        .unwrap();

        let paths = discover_kubeconfig_paths(&home.0);
        let names: Vec<String> = paths
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["config", "config-one"], "depth capped at {MAX_SCAN_DEPTH}");
    }

    #[test]
    fn discovery_works_when_only_extras_exist() {
        // A Mac user who never made ~/.kube/config but has config-prod.
        let home = TempHome::new("extras-only");
        home.write_config("config-prod", "prod");
        home.write_config("config-dev", "dev");

        let paths = discover_kubeconfig_paths(&home.0);
        let names: Vec<String> = paths
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["config-dev", "config-prod"]);
    }

    #[test]
    fn discovery_of_missing_directory_is_empty() {
        let home = TempHome::new("missing");
        std::fs::remove_dir_all(home.kube()).unwrap();
        assert!(discover_kubeconfig_paths(&home.0).is_empty());
    }

    #[test]
    fn merging_directory_files_keeps_first_current_context() {
        let home = TempHome::new("merge");
        home.write_config("config", "primary");
        home.write_config("config-prod", "prod");

        let paths = discover_kubeconfig_paths(&home.0);
        let merged = merge_kubeconfig_files(&paths).expect("merge");
        assert_eq!(
            context_names(&merged),
            vec!["primary".to_string(), "prod".to_string()],
            "both files contribute contexts"
        );
    }

    #[test]
    fn a_bad_extra_file_does_not_hide_the_good_ones() {
        let home = TempHome::new("bad-extra");
        home.write_config("config", "primary");
        home.write_config("config-prod", "prod");
        // Looks like a file, is not a kubeconfig.
        home.write_raw("config-broken", "this: [is not: valid kubeconfig");

        let paths = discover_kubeconfig_paths(&home.0);
        assert_eq!(paths.len(), 3, "the broken file is still a candidate");
        let merged = merge_kubeconfig_files(&paths).expect("good files still load");
        assert_eq!(
            context_names(&merged),
            vec!["primary".to_string(), "prod".to_string()],
            "the broken file is skipped, not fatal"
        );
    }

    #[test]
    fn all_bad_files_produce_a_useful_error() {
        let home = TempHome::new("all-bad");
        home.write_raw("config", "not a kubeconfig at all");
        let paths = discover_kubeconfig_paths(&home.0);
        let err = merge_kubeconfig_files(&paths).expect_err("nothing loads");
        let text = err.to_string();
        assert!(text.contains("could not read any kubeconfig"), "{text}");
        assert!(text.contains("config"), "names the file: {text}");
    }

    #[test]
    fn explicit_path_list_is_used_verbatim() {
        // merge_kubeconfig_files takes paths as given, which is what KUBECONFIG
        // handling relies on: no directory scanning on top.
        let home = TempHome::new("explicit");
        let prod = home.write_config("config-prod", "prod");
        let dev = home.write_config("config-dev", "dev");
        let merged = merge_kubeconfig_files(&[prod, dev]).expect("merge");
        assert_eq!(
            context_names(&merged),
            vec!["dev".to_string(), "prod".to_string()]
        );
    }

    #[test]
    fn oversized_files_are_not_candidates() {
        let home = TempHome::new("huge");
        home.write_config("config", "primary");
        let big = home.kube().join("config-huge");
        // Sparse-ish write above the size cap.
        let file = std::fs::File::create(&big).unwrap();
        file.set_len(MAX_KUBECONFIG_BYTES + 1).unwrap();
        drop(file);

        let paths = discover_kubeconfig_paths(&home.0);
        let names: Vec<String> = paths
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["config"]);
    }
}
