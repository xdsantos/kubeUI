//! kubeui-server: one read-only process serving the API and the built UI.
//!
//! Startup order matters: read the merged kubeconfig first so a broken config
//! fails fast with a readable message, then bind, then poll every context.

mod routes;
mod security;

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use kubeui_core::Registry;
use tokio_util::sync::CancellationToken;
use tracing_subscriber::EnvFilter;

use crate::routes::AppState;
use crate::security::Token;

/// Default port. Override with `KUBEUI_PORT`.
const DEFAULT_PORT: u16 = 7788;

/// How often every context is re-polled.
const POLL_INTERVAL: Duration = Duration::from_secs(3);

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            // kube-client logs every failed connection at error level, which
            // would fill the console once per backoff window for a dead cluster.
            // We report the same failures with our own context, so quiet that
            // crate unless the user asks for it with RUST_LOG.
            EnvFilter::try_from_default_env().unwrap_or_else(|_| {
                EnvFilter::new("kubeui_server=info,kubeui_core=info,kube_client=off,warn")
            }),
        )
        .with_target(false)
        .init();

    let port = std::env::var("KUBEUI_PORT")
        .ok()
        .and_then(|p| p.parse::<u16>().ok())
        .unwrap_or(DEFAULT_PORT);

    println!("kubeUI: reading kubeconfig");
    let registry = Arc::new(Registry::load()?);
    println!(
        "kubeUI: {} context(s), starting on {}",
        registry.names().len(),
        registry.current()
    );

    // Connect the current context first. A failure here is not fatal: other
    // contexts may still work, and the UI shows the broken one with a reason.
    let mut current_ok = false;
    match registry.state_for(registry.current()).await {
        Ok(state) => {
            state.prime_version().await;
            match state.refresh().await {
                Ok(snapshot) => {
                    current_ok = true;
                    println!(
                        "kubeUI: {} reachable, {} nodes, {} pods, metrics {}",
                        state.context(),
                        snapshot.overview.node_count,
                        snapshot.overview.pods.total,
                        if snapshot.metrics.available {
                            snapshot.metrics.source.as_str()
                        } else {
                            "unavailable"
                        }
                    );
                }
                Err(e) => println!(
                    "kubeUI: {} connected but the first snapshot failed ({e}), retrying",
                    state.context()
                ),
            }
        }
        Err(e) => println!(
            "kubeUI: {} is not reachable ({e}); the UI will show it as down",
            registry.current()
        ),
    }
    if !current_ok && registry.names().len() == 1 {
        println!("kubeUI: only one context exists and it is down; API will report it unreachable");
    }

    let token = match std::env::var("KUBEUI_TOKEN") {
        Ok(value) if !value.is_empty() => Token::from_value(value),
        _ => Token::generate(),
    };

    let ui_dir = find_ui_dir();
    if let Some(dir) = &ui_dir {
        println!("kubeUI: serving UI from {}", dir.display());
    } else {
        println!("kubeUI: no ui/dist found, API only");
    }

    let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);
    let listener = match tokio::net::TcpListener::bind(addr).await {
        Ok(listener) => listener,
        Err(e) => {
            return Err(format!(
                "could not bind {addr}: {e}. Is another kubeUI already running? Set KUBEUI_PORT to change the port."
            )
            .into());
        }
    };

    let poller = spawn_registry_poller(Arc::clone(&registry));
    let shutdown = CancellationToken::new();

    let app_state = AppState {
        registry,
        token: token.clone(),
        port,
        ui_dir,
        shutdown: shutdown.clone(),
    };
    let app = routes::router(app_state);

    let url = format!("http://127.0.0.1:{port}/");

    println!();
    println!("  kubeUI  {url}");
    println!("  The page logs in by itself. No token to copy.");
    println!("  Add ?context=<name> to any endpoint to read another cluster.");
    println!("  Press Ctrl+C to stop.");
    println!();

    if should_open_browser() {
        let open_url = url.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(250));
            if let Err(e) = open_browser(&open_url) {
                eprintln!("kubeUI: could not open the browser ({e}). Open {open_url}");
            }
        });
    }

    let serve = axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal(shutdown.clone(), poller.abort_handle()));

    tokio::select! {
        result = serve => {
            poller.abort();
            if let Err(e) = result {
                return Err(format!("server error: {e}").into());
            }
        }
        _ = async {
            shutdown.cancelled().await;
            // Live browser streams used to keep graceful shutdown waiting forever.
            // If a client stays connected, stop anyway after a short grace period.
            tokio::time::sleep(Duration::from_secs(2)).await;
        } => {
            poller.abort();
            println!("kubeUI: stopped");
        }
    }

    Ok(())
}

/// Poll every connected context on one ticker.
///
/// Only contexts the UI has touched are polled, so a large kubeconfig does not
/// cost a request per cluster per tick.
fn spawn_registry_poller(registry: Arc<Registry>) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(POLL_INTERVAL);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            ticker.tick().await;
            registry.refresh_all().await;
        }
    })
}

/// Ctrl+C, and on Unix a SIGTERM, both stop the server cleanly.
async fn shutdown_signal(shutdown: CancellationToken, poller: tokio::task::AbortHandle) {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };

    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut signal) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            signal.recv().await;
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }

    println!("\nkubeUI: shutting down");
    shutdown.cancel();
    poller.abort();
}

fn should_open_browser() -> bool {
    match std::env::var("KUBEUI_NO_OPEN") {
        Ok(value) => {
            let value = value.trim();
            !(value == "1" || value.eq_ignore_ascii_case("true") || value.eq_ignore_ascii_case("yes"))
        }
        Err(_) => true,
    }
}

fn open_browser(url: &str) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        std::process::Command::new("cmd")
            .args(["/C", "start", "", url])
            .spawn()?;
        return Ok(());
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open").arg(url).spawn()?;
        return Ok(());
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        std::process::Command::new("xdg-open").arg(url).spawn()?;
        return Ok(());
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = url;
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "no browser opener on this system",
        ))
    }
}

/// `ui/dist` next to the binary, or in the workspace when run by cargo.
fn find_ui_dir() -> Option<PathBuf> {
    if let Ok(explicit) = std::env::var("KUBEUI_UI_DIR") {
        let path = PathBuf::from(explicit);
        if path.join("index.html").is_file() {
            return Some(path);
        }
    }

    let mut candidates: Vec<PathBuf> = Vec::new();

    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("ui").join("dist"));
            candidates.push(dir.join("dist"));
            // target/debug -> workspace root
            if let Some(workspace) = dir.parent().and_then(|p| p.parent()) {
                candidates.push(workspace.join("ui").join("dist"));
            }
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("ui").join("dist"));
        candidates.push(cwd.join("dist"));
    }

    candidates
        .into_iter()
        .find(|dir| dir.join("index.html").is_file())
}
