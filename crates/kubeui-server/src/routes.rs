//! HTTP + SSE API, loopback only.
//!
//! Every route is a GET. Every data route accepts an optional `?context=<name>`;
//! without it, the current context is used. Only our own snapshot cache changes.

use std::convert::Infallible;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use futures::stream::Stream;
use serde::Deserialize;
use tokio_stream::wrappers::BroadcastStream;
use tokio_util::sync::CancellationToken;
use tower_http::services::ServeFile;
use tower_http::set_header::SetResponseHeaderLayer;
use tower_http::trace::TraceLayer;

use kubeui_core::logs::{self, LogOptions};
use kubeui_core::model::{
    ApiError, ClusterEntry, ClusterList, Contexts, NamespaceEntry, PodDetail, Session, Workloads,
};
use kubeui_core::overview;
use kubeui_core::registry::{self, Registry};
use kubeui_core::util::{validate_name, validate_namespace};
use kubeui_core::{metrics, state, ClusterState, Error};

use crate::security::{self, Token};

/// Everything a handler needs.
#[derive(Clone)]
pub struct AppState {
    pub registry: Arc<Registry>,
    pub token: Token,
    pub port: u16,
    pub ui_dir: Option<PathBuf>,
    /// Cancelled on Ctrl+C so live streams end and shutdown can finish.
    pub shutdown: CancellationToken,
}

/// Build the router. `ui_dir` is served at `/` when it exists.
pub fn router(state: AppState) -> Router {
    let api = Router::new()
        .route("/health", get(health))
        .route("/session", get(session))
        .route("/contexts", get(contexts))
        .route("/clusters", get(clusters))
        .route("/overview", get(overview_handler))
        .route("/namespaces", get(namespaces))
        .route("/workloads", get(workloads))
        .route("/pods", get(pods))
        .route("/pods/{namespace}/{name}", get(pod_detail))
        .route("/pods/{namespace}/{name}/logs", get(pod_logs))
        .route("/events", get(events))
        .route("/metrics", get(metrics_handler))
        .route("/stream", get(stream))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            guard,
        ))
        .with_state(state.clone());

    let mut app = Router::new().nest("/api", api);

    if let Some(dir) = state.ui_dir.clone() {
        app = app.fallback(move |req: axum::extract::Request| {
            let dir = dir.clone();
            async move { serve_ui(dir, req).await }
        });
    } else {
        app = app.route("/", get(root_without_ui));
    }

    app.layer(TraceLayer::new_for_http())
        .layer(SetResponseHeaderLayer::overriding(
            header::CACHE_CONTROL,
            HeaderValue::from_static("no-store"),
        ))
        .layer(SetResponseHeaderLayer::overriding(
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        ))
        .layer(SetResponseHeaderLayer::overriding(
            header::REFERRER_POLICY,
            HeaderValue::from_static("no-referrer"),
        ))
}

// ---------------------------------------------------------------------------
// Context resolution
// ---------------------------------------------------------------------------

/// Resolve `?context=` to a state, connecting on first use.
///
/// An unknown name is a 400, not a silent fallback: the UI should learn that its
/// saved selection is stale.
async fn state_for(
    app: &AppState,
    requested: Option<&str>,
) -> Result<Arc<ClusterState>, ApiFailure> {
    let name = match requested {
        Some(name) if !name.trim().is_empty() => name.trim(),
        _ => app.registry.current(),
    };

    if !app.registry.knows(name) {
        return Err(ApiFailure::from(Error::BadRequest(format!(
            "unknown context {name}"
        ))));
    }

    app.registry.state_for(name).await.map_err(ApiFailure::from)
}

/// Query shared by every data route.
#[derive(Debug, Default, Deserialize)]
struct ScopeQuery {
    #[serde(default)]
    context: Option<String>,
    #[serde(default)]
    namespace: Option<String>,
}

// ---------------------------------------------------------------------------
// Guard
// ---------------------------------------------------------------------------

/// Reject non-loopback peers, foreign Host/Origin, and a missing token.
async fn guard(
    State(state): State<AppState>,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    // 1. Peer must be loopback. Defence in depth: we also bind loopback only.
    if let Some(addr) = req.extensions().get::<axum::extract::ConnectInfo<SocketAddr>>() {
        if !security::peer_is_loopback(&addr.0) {
            return fail(StatusCode::FORBIDDEN, "remote", "requests must come from this machine");
        }
    }

    // 2. Host and Origin must be loopback on our port (DNS-rebinding defence).
    if !security::host_allowed(req.headers(), state.port) {
        return fail(StatusCode::FORBIDDEN, "host", "unexpected Host header");
    }
    if !security::origin_allowed(req.headers(), state.port) {
        return fail(StatusCode::FORBIDDEN, "origin", "unexpected Origin header");
    }

    // 3. Token. Health is open so the UI can detect a live server. Session is
    //    open so the page can log in by itself. Neither path returns cluster
    //    lists. The path here is already stripped of the `/api` prefix by `nest`.
    if req.uri().path() != "/health" && req.uri().path() != "/session" {
        let query_token = query_param(req.uri().query(), "token");
        match security::presented_token(req.headers(), query_token.as_deref()) {
            Some(token) if state.token.matches(&token) => {}
            Some(_) => return fail(StatusCode::UNAUTHORIZED, "token", "invalid token"),
            None => return fail(StatusCode::UNAUTHORIZED, "token", "missing token"),
        }
    }

    next.run(req).await
}

fn query_param(query: Option<&str>, key: &str) -> Option<String> {
    let query = query?;
    for pair in query.split('&') {
        let (k, v) = pair.split_once('=')?;
        if k == key {
            return Some(percent_decode(v));
        }
    }
    None
}

/// Minimal percent-decoding for tokens; `+` is not special in a token.
fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = &input[i + 1..i + 3];
            if let Ok(byte) = u8::from_str_radix(hex, 16) {
                out.push(byte);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

// ---------------------------------------------------------------------------
// Error mapping
// ---------------------------------------------------------------------------

struct ApiFailure(StatusCode, ApiError);

impl IntoResponse for ApiFailure {
    fn into_response(self) -> Response {
        (self.0, Json(self.1)).into_response()
    }
}

impl From<Error> for ApiFailure {
    fn from(e: Error) -> Self {
        let status = match &e {
            Error::BadRequest(_) => StatusCode::BAD_REQUEST,
            Error::NotFound(_) => StatusCode::NOT_FOUND,
            Error::Forbidden(_) => StatusCode::FORBIDDEN,
            Error::MetricsUnavailable(_) => StatusCode::OK,
            Error::NotReady => StatusCode::SERVICE_UNAVAILABLE,
            Error::Kubeconfig(_) | Error::Io(_) => StatusCode::INTERNAL_SERVER_ERROR,
            Error::Kube(k) => match k.as_ref() {
                kube::Error::Api(resp) if resp.code == 404 => StatusCode::NOT_FOUND,
                kube::Error::Api(resp) if resp.code == 403 => StatusCode::FORBIDDEN,
                _ => StatusCode::BAD_GATEWAY,
            },
            Error::Decode(_) => StatusCode::BAD_GATEWAY,
        };
        let code = match status {
            StatusCode::BAD_REQUEST => "bad_request",
            StatusCode::NOT_FOUND => "not_found",
            StatusCode::FORBIDDEN => "forbidden",
            StatusCode::SERVICE_UNAVAILABLE => "not_ready",
            StatusCode::BAD_GATEWAY => "upstream",
            _ => "internal",
        };
        Self(status, ApiError::new(code, e.to_string()))
    }
}

fn fail(status: StatusCode, code: &str, detail: &str) -> Response {
    (status, Json(ApiError::new(code, detail))).into_response()
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

async fn health() -> impl IntoResponse {
    Json(serde_json::json!({ "ok": true }))
}

async fn session(State(state): State<AppState>) -> Response {
    let current = state.registry.current();
    let namespace = match state.registry.connected(current).await {
        Some(cluster_state) => {
            let ns = cluster_state.cluster().default_namespace();
            if ns.is_empty() {
                "default".to_string()
            } else {
                ns.to_string()
            }
        }
        None => "default".to_string(),
    };
    Json(Session {
        token: state.token.as_str().to_string(),
        context: current.to_string(),
        namespace,
    })
    .into_response()
}

async fn contexts(State(state): State<AppState>) -> Response {
    Json(Contexts {
        current: state.registry.current().to_string(),
        contexts: state.registry.names().to_vec(),
    })
    .into_response()
}

async fn clusters(State(state): State<AppState>) -> Response {
    let statuses = state.registry.statuses().await;
    let clusters: Vec<ClusterEntry> = statuses
        .into_iter()
        .map(|s| ClusterEntry {
            name: s.name,
            reachable: s.reachable,
            healthy: s.healthy,
            nodes: s.nodes,
            nodes_ready: s.nodes_ready,
            pods: s.pods,
            pods_running: s.pods_running,
            error: s.error,
        })
        .collect();
    Json(ClusterList {
        current: state.registry.current().to_string(),
        clusters,
    })
    .into_response()
}

async fn overview_handler(State(state): State<AppState>, Query(q): Query<ScopeQuery>) -> Response {
    let cluster_state = match state_for(&state, q.context.as_deref()).await {
        Ok(s) => s,
        Err(e) => return e.into_response(),
    };
    match cluster_state.snapshot().await {
        Some(snapshot) => Json(snapshot.overview).into_response(),
        None => ApiFailure::from(Error::NotReady).into_response(),
    }
}

async fn namespaces(State(state): State<AppState>, Query(q): Query<ScopeQuery>) -> Response {
    let cluster_state = match state_for(&state, q.context.as_deref()).await {
        Ok(s) => s,
        Err(e) => return e.into_response(),
    };
    match cluster_state.cluster().namespaces().await {
        Ok(items) => {
            let mut names: Vec<NamespaceEntry> = items
                .into_iter()
                .filter_map(|n| n.metadata.name.map(|name| NamespaceEntry { name }))
                .collect();
            names.sort_by(|a, b| a.name.cmp(&b.name));
            Json(names).into_response()
        }
        Err(e) => ApiFailure::from(e).into_response(),
    }
}

async fn workloads(State(state): State<AppState>, Query(q): Query<ScopeQuery>) -> Response {
    let cluster_state = match state_for(&state, q.context.as_deref()).await {
        Ok(s) => s,
        Err(e) => return e.into_response(),
    };
    let cluster = cluster_state.cluster();
    let namespace = match optional_namespace(q.namespace) {
        Ok(ns) => ns,
        Err(e) => return ApiFailure::from(e).into_response(),
    };
    let ns = namespace.as_deref();

    let (deployments, statefulsets, daemonsets, jobs, cronjobs) = tokio::join!(
        cluster.deployments(ns),
        cluster.statefulsets(ns),
        cluster.daemonsets(ns),
        cluster.jobs(ns),
        cluster.cronjobs(ns),
    );

    let now = chrono::Utc::now();
    let (deployments, statefulsets, daemonsets, jobs, cronjobs) =
        match (deployments, statefulsets, daemonsets, jobs, cronjobs) {
            (Ok(d), Ok(s), Ok(ds), Ok(j), Ok(c)) => (d, s, ds, j, c),
            (Err(e), _, _, _, _) | (_, Err(e), _, _, _) | (_, _, Err(e), _, _)
            | (_, _, _, Err(e), _) | (_, _, _, _, Err(e)) => {
                return ApiFailure::from(e).into_response()
            }
        };

    let mut payload = Workloads {
        namespace: namespace.unwrap_or_else(|| "all".to_string()),
        deployments: deployments.iter().map(|d| overview::deployment_entry(d, now)).collect(),
        statefulsets: statefulsets
            .iter()
            .map(|s| overview::statefulset_entry(s, now))
            .collect(),
        daemonsets: daemonsets.iter().map(|d| overview::daemonset_entry(d, now)).collect(),
        jobs: jobs.iter().map(|j| overview::job_entry(j, now)).collect(),
        cronjobs: cronjobs.iter().map(|c| overview::cronjob_entry(c, now)).collect(),
    };
    payload.deployments.sort_by(|a, b| a.name.cmp(&b.name));
    payload.statefulsets.sort_by(|a, b| a.name.cmp(&b.name));
    payload.daemonsets.sort_by(|a, b| a.name.cmp(&b.name));
    payload.jobs.sort_by(|a, b| a.name.cmp(&b.name));
    payload.cronjobs.sort_by(|a, b| a.name.cmp(&b.name));
    Json(payload).into_response()
}

async fn pods(State(state): State<AppState>, Query(q): Query<ScopeQuery>) -> Response {
    let cluster_state = match state_for(&state, q.context.as_deref()).await {
        Ok(s) => s,
        Err(e) => return e.into_response(),
    };
    let cluster = cluster_state.cluster();

    let namespace = match optional_namespace(q.namespace) {
        Ok(ns) => ns,
        Err(e) => return ApiFailure::from(e).into_response(),
    };

    let pods = match cluster.pods(namespace.as_deref()).await {
        Ok(p) => p,
        Err(e) => return ApiFailure::from(e).into_response(),
    };

    let snapshot = cluster_state.snapshot().await;
    let usage = snapshot.as_ref().map(|s| &s.metrics);
    let now = chrono::Utc::now();

    let mut rows: Vec<_> = pods
        .iter()
        .map(|pod| {
            let mut summary = overview::pod_summary(pod, now);
            if let Some(report) = usage {
                if let Some((cpu, mem)) = state::usage_for(report, &summary.namespace, &summary.name)
                {
                    summary.cpu_millis = Some(cpu);
                    summary.memory_bytes = Some(mem);
                }
            }
            summary
        })
        .collect();
    rows.sort_by(|a, b| {
        a.namespace
            .cmp(&b.namespace)
            .then_with(|| a.name.cmp(&b.name))
    });
    Json(rows).into_response()
}

async fn pod_detail(
    State(state): State<AppState>,
    Path((namespace, name)): Path<(String, String)>,
    Query(q): Query<ScopeQuery>,
) -> Response {
    if let Err(e) = validate_namespace(&namespace).and_then(|_| validate_name(&name)) {
        return ApiFailure::from(e).into_response();
    }

    let cluster_state = match state_for(&state, q.context.as_deref()).await {
        Ok(s) => s,
        Err(e) => return e.into_response(),
    };
    let cluster = cluster_state.cluster();

    let pod = match cluster.pod(&namespace, &name).await {
        Ok(p) => p,
        Err(e) => return ApiFailure::from(e).into_response(),
    };
    let events = cluster
        .events_for(&namespace, "Pod", &name)
        .await
        .unwrap_or_default();

    let snapshot = cluster_state.snapshot().await;
    let usage = snapshot
        .as_ref()
        .and_then(|s| state::usage_for(&s.metrics, &namespace, &name));

    let detail: PodDetail = overview::pod_detail(&pod, chrono::Utc::now(), &events, usage);
    Json(detail).into_response()
}

#[derive(Debug, Deserialize)]
struct LogQuery {
    #[serde(default)]
    context: Option<String>,
    #[serde(default)]
    container: Option<String>,
    #[serde(default)]
    tail: Option<i64>,
    /// `1`/`true` for SSE.
    #[serde(default)]
    follow: Option<String>,
    #[serde(default)]
    previous: Option<String>,
    #[serde(default)]
    timestamps: Option<String>,
}

fn truthy(value: &Option<String>) -> bool {
    matches!(value.as_deref(), Some("1") | Some("true") | Some("yes"))
}

async fn pod_logs(
    State(state): State<AppState>,
    Path((namespace, name)): Path<(String, String)>,
    Query(q): Query<LogQuery>,
) -> Response {
    if let Err(e) = validate_namespace(&namespace).and_then(|_| validate_name(&name)) {
        return ApiFailure::from(e).into_response();
    }

    let cluster_state = match state_for(&state, q.context.as_deref()).await {
        Ok(s) => s,
        Err(e) => return e.into_response(),
    };

    let container = match q.container.as_deref() {
        Some(c) if !c.is_empty() => match validate_name(c) {
            Ok(()) => Some(c.to_string()),
            Err(e) => return ApiFailure::from(e).into_response(),
        },
        _ => None,
    };

    let opts = LogOptions {
        container,
        tail: q.tail.unwrap_or(logs::DEFAULT_TAIL),
        previous: truthy(&q.previous),
        timestamps: truthy(&q.timestamps),
    }
    .clamped();

    if !truthy(&q.follow) {
        return match logs::fetch(cluster_state.cluster(), &namespace, &name, &opts).await {
            Ok(text) => (
                [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
                text,
            )
                .into_response(),
            Err(e) => ApiFailure::from(e).into_response(),
        };
    }

    let cancel = CancellationToken::new();
    let shutdown = state.shutdown.clone();
    let cancel_on_shutdown = cancel.clone();
    tokio::spawn(async move {
        shutdown.cancelled().await;
        cancel_on_shutdown.cancel();
    });
    let rx = logs::stream(
        cluster_state.cluster(),
        &namespace,
        &name,
        opts,
        cancel.clone(),
    );

    let stream = async_stream_lines(rx, cancel);
    Sse::new(stream)
        .keep_alive(
            KeepAlive::new()
                .interval(Duration::from_secs(15))
                .text("ping"),
        )
        .into_response()
}

/// Turn the log receiver into an SSE stream of `line` events.
fn async_stream_lines(
    mut rx: tokio::sync::mpsc::Receiver<kubeui_core::Result<String>>,
    cancel: CancellationToken,
) -> impl Stream<Item = Result<Event, Infallible>> {
    async_stream::stream! {
        loop {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => break,
                item = rx.recv() => match item {
                    Some(Ok(line)) => {
                        yield Ok(Event::default().event("line").data(line));
                    }
                    Some(Err(e)) => {
                        let payload = serde_json::json!({ "error": e.to_string() }).to_string();
                        yield Ok(Event::default().event("error").data(payload));
                        break;
                    }
                    None => break,
                },
            }
        }
        yield Ok(Event::default().event("end").data("closed"));
    }
}

async fn events(State(state): State<AppState>, Query(q): Query<ScopeQuery>) -> Response {
    let cluster_state = match state_for(&state, q.context.as_deref()).await {
        Ok(s) => s,
        Err(e) => return e.into_response(),
    };

    let namespace = match optional_namespace(q.namespace) {
        Ok(ns) => ns,
        Err(e) => return ApiFailure::from(e).into_response(),
    };

    match cluster_state.cluster().events(namespace.as_deref()).await {
        Ok(items) => {
            let now = chrono::Utc::now();
            let mut entries: Vec<_> = items
                .iter()
                .map(|e| overview::event_entry(e, now))
                .collect();
            // Warnings first, then newest.
            entries.sort_by(|a, b| {
                let a_warn = a.type_ == "Warning";
                let b_warn = b.type_ == "Warning";
                b_warn
                    .cmp(&a_warn)
                    .then_with(|| a.age_seconds.cmp(&b.age_seconds))
            });
            entries.truncate(500);
            Json(entries).into_response()
        }
        Err(e) => ApiFailure::from(e).into_response(),
    }
}

async fn metrics_handler(State(state): State<AppState>, Query(q): Query<ScopeQuery>) -> Response {
    let cluster_state = match state_for(&state, q.context.as_deref()).await {
        Ok(s) => s,
        Err(e) => return e.into_response(),
    };

    // The poller already collects metrics; fall back to a direct read before the
    // first pass completes so `/api/metrics` is useful immediately.
    if let Some(snapshot) = cluster_state.snapshot().await {
        return Json(snapshot.metrics).into_response();
    }

    let cluster = cluster_state.cluster();
    // A forbidden node list must not blank the metrics page: pod metrics may still
    // be allowed. Missing node names only means node-level rows are absent.
    let (nodes, node_warning) = match cluster.nodes().await {
        Ok(nodes) => (nodes, None),
        Err(e) => {
            let warning = kubeui_core::state::node_read_warning(&e);
            (Vec::new(), Some(warning))
        }
    };
    let node_names: Vec<String> = nodes
        .iter()
        .filter_map(|n| n.metadata.name.clone())
        .collect();
    let mut report = metrics::collect(cluster, &node_names, true).await;
    if let Some(warning) = node_warning {
        // Keep any existing metrics reason, but say why node rows are missing.
        report.reason = Some(match report.reason.take() {
            Some(existing) => format!("{existing}; {warning}"),
            None => warning,
        });
    }

    let mut capacity = std::collections::BTreeMap::new();
    for node in &nodes {
        let cpu = node
            .status
            .as_ref()
            .and_then(|s| s.capacity.as_ref())
            .and_then(|m| m.get("cpu"))
            .and_then(|q| kubeui_core::util::parse_cpu_millis(&q.0));
        let mem = node
            .status
            .as_ref()
            .and_then(|s| s.capacity.as_ref())
            .and_then(|m| m.get("memory"))
            .and_then(|q| kubeui_core::util::parse_bytes(&q.0));
        if let Some(name) = node.metadata.name.clone() {
            capacity.insert(name, (cpu, mem));
        }
    }
    metrics::apply_node_capacity(&mut report.nodes, &capacity);
    Json(report).into_response()
}

async fn stream(State(state): State<AppState>, Query(q): Query<ScopeQuery>) -> Response {
    let cluster_state = match state_for(&state, q.context.as_deref()).await {
        Ok(s) => s,
        Err(e) => return e.into_response(),
    };
    let rx = cluster_state.subscribe();
    let shutdown = state.shutdown.clone();

    // Send the current snapshot immediately so the UI has data before the next tick.
    let initial = cluster_state.snapshot().await;
    let context = cluster_state.context().to_string();
    let live = BroadcastStream::new(rx);

    let stream = async_stream::stream! {
        if let Some(snapshot) = initial {
            let payload = serde_json::json!({
                "event": "snapshot",
                "context": context,
                "seq": snapshot.seq,
                "sampled_at": snapshot.sampled_at,
                "overview": snapshot.overview,
            });
            yield Ok::<Event, Infallible>(Event::default().event("snapshot").data(payload.to_string()));
        }

        let mut live = std::pin::pin!(live);
        use futures::StreamExt;
        loop {
            tokio::select! {
                biased;
                _ = shutdown.cancelled() => break,
                item = live.next() => match item {
                    Some(Ok(update)) => {
                        let payload = serde_json::json!({
                            "event": update.event,
                            "context": context,
                            "seq": update.seq,
                            "sampled_at": update.sampled_at,
                            "overview": update.overview,
                        });
                        yield Ok(Event::default().event("change").data(payload.to_string()));
                    }
                    // A lagged receiver just missed frames; the next one carries the
                    // full overview, so skipping is safe.
                    Some(Err(_)) => continue,
                    None => break,
                }
            }
        }
    };

    Sse::new(stream)
        .keep_alive(KeepAlive::new().interval(Duration::from_secs(15)).text("ping"))
        .into_response()
}

async fn root_without_ui() -> Response {
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
        "kubeUI API is running. The UI is not built yet: run the ui build to serve it here.\nTry /api/health with your launch token.\n",
    )
        .into_response()
}

/// Static files from `ui/dist`, with a single-page fallback.
///
/// Real files and real 404s for `/assets/*` are served as-is; any other path
/// returns `index.html` so client-side routes survive a reload.
async fn serve_ui(dir: PathBuf, req: axum::extract::Request) -> Response {
    let path = req.uri().path().to_string();

    if path.contains("..") {
        return (StatusCode::BAD_REQUEST, "bad path").into_response();
    }

    let relative = path.trim_start_matches('/');
    if !relative.is_empty() {
        let candidate = dir.join(relative);
        // Refuse anything that escapes the UI directory after joining.
        if candidate.starts_with(&dir) && candidate.is_file() {
            return call_serve_file(ServeFile::new(candidate), req).await;
        }
        // A missing hashed asset is a real 404: never answer it with HTML.
        if relative.starts_with("assets/") {
            return (StatusCode::NOT_FOUND, "not found").into_response();
        }
    }

    call_serve_file(ServeFile::new(dir.join("index.html")), req).await
}

async fn call_serve_file(
    file: ServeFile,
    req: axum::extract::Request,
) -> Response {
    use tower::ServiceExt;
    match file.oneshot(req).await {
        Ok(res) => res.into_response(),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "ui read failed").into_response(),
    }
}

/// Missing, empty, or `all` means every namespace. A name is checked, then used.
fn optional_namespace(requested: Option<String>) -> Result<Option<String>, Error> {
    match requested {
        Some(ns) if !ns.is_empty() && ns != "all" => {
            validate_namespace(&ns)?;
            Ok(Some(ns))
        }
        _ => Ok(None),
    }
}

/// Kept for the registry's error shaping, exercised in tests.
#[allow(dead_code)]
fn describe_error(e: &Error) -> String {
    registry::short_error(e)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_namespace_means_all() {
        assert_eq!(optional_namespace(None).unwrap(), None);
        assert_eq!(optional_namespace(Some(String::new())).unwrap(), None);
        assert_eq!(optional_namespace(Some("all".into())).unwrap(), None);
        assert_eq!(
            optional_namespace(Some("kube-system".into())).unwrap().as_deref(),
            Some("kube-system")
        );
        assert!(optional_namespace(Some("Not Valid".into())).is_err());
    }

    #[test]
    fn percent_decoding() {
        assert_eq!(percent_decode("abc123"), "abc123");
        assert_eq!(percent_decode("a%2Fb"), "a/b");
        assert_eq!(percent_decode("%ZZ"), "%ZZ");
    }

    #[test]
    fn query_tokens() {
        assert_eq!(query_param(Some("token=abc&x=1"), "token").as_deref(), Some("abc"));
        assert_eq!(query_param(Some("x=1"), "token"), None);
        assert_eq!(query_param(None, "token"), None);
    }

    #[test]
    fn truthy_values() {
        assert!(truthy(&Some("1".into())));
        assert!(truthy(&Some("true".into())));
        assert!(!truthy(&Some("0".into())));
        assert!(!truthy(&None));
    }

    #[test]
    fn error_status_mapping() {
        let f = ApiFailure::from(Error::BadRequest("x".into()));
        assert_eq!(f.0, StatusCode::BAD_REQUEST);
        let f = ApiFailure::from(Error::NotFound("x".into()));
        assert_eq!(f.0, StatusCode::NOT_FOUND);
        let f = ApiFailure::from(Error::NotReady);
        assert_eq!(f.0, StatusCode::SERVICE_UNAVAILABLE);
        let f = ApiFailure::from(Error::MetricsUnavailable("x".into()));
        // Metrics absence is a normal 200 state, not an error page.
        assert_eq!(f.0, StatusCode::OK);
    }

    #[test]
    fn cluster_list_shape_matches_contract() {
        let payload = ClusterList {
            current: "alpha".into(),
            clusters: vec![ClusterEntry {
                name: "alpha".into(),
                reachable: true,
                healthy: true,
                nodes: 2,
                nodes_ready: 2,
                pods: 19,
                pods_running: 19,
                error: None,
            }],
        };
        let v: serde_json::Value = serde_json::to_value(&payload).unwrap();
        assert_eq!(v["current"], "alpha");
        let row = &v["clusters"][0];
        // camelCase names are part of the contract.
        for key in [
            "name",
            "reachable",
            "healthy",
            "nodes",
            "nodesReady",
            "pods",
            "podsRunning",
            "error",
        ] {
            assert!(row.get(key).is_some(), "missing {key}");
        }
        assert!(row["error"].is_null());
    }
}
