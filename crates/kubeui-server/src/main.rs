//! kubeui-server: one read-only process serving the API and the built UI.
//!
//! Startup order matters: read the kubeconfig first so a broken cluster config
//! fails fast with a readable message, then bind, then poll.

mod routes;
mod security;

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::ConnectInfo;
use kubeui_core::{Cluster, ClusterState};
use tracing_subscriber::EnvFilter;

use crate::routes::AppState;
use crate::security::Token;

/// Default port. Override with `KUBEUI_PORT`.
const DEFAULT_PORT: u16 = 7788;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| EnvFilter::new("kubeui_server=info,kubeui_core=info,warn")),
        )
        .with_target(false)
        .init();

    let port = std::env::var("KUBEUI_PORT")
        .ok()
        .and_then(|p| p.parse::<u16>().ok())
        .unwrap_or(DEFAULT_PORT);

    let context = std::env::var("KUBEUI_CONTEXT").ok().filter(|c| !c.is_empty());

    println!("kubeUI: reading kubeconfig");
    let cluster = Cluster::connect(context.as_deref()).await?;
    println!(
        "kubeUI: context {} (default namespace {})",
        cluster.context(),
        cluster.default_namespace()
    );

    let version = cluster.server_version().await;
    if let Some(v) = &version {
        println!("kubeUI: cluster reachable, server {v}");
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

    let cluster_state = Arc::new(ClusterState::new(cluster));
    cluster_state.prime_version().await;

    // First snapshot before we accept traffic, so /api/overview is never empty
    // on the first paint. Failure here is not fatal: the poller keeps retrying.
    match cluster_state.refresh().await {
        Ok(snapshot) => println!(
            "kubeUI: snapshot ready, {} nodes, {} pods, metrics {}",
            snapshot.overview.node_count,
            snapshot.overview.pods.total,
            if snapshot.metrics.available {
                snapshot.metrics.source.as_str()
            } else {
                "unavailable"
            }
        ),
        Err(e) => println!("kubeUI: first snapshot failed ({e}), retrying in background"),
    }

    let poller = cluster_state.spawn_poller();

    let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);
    let listener = match tokio::net::TcpListener::bind(addr).await {
        Ok(listener) => listener,
        Err(e) => {
            poller.abort();
            return Err(format!(
                "could not bind {addr}: {e}. Is another kubeUI already running? Set KUBEUI_PORT to change the port."
            )
            .into());
        }
    };

    let app_state = AppState {
        cluster_state: Arc::clone(&cluster_state),
        token: token.clone(),
        port,
        ui_dir,
    };
    let app = routes::router(app_state);

    let url = format!("http://127.0.0.1:{port}/");
    let _ = std::fs::write("kubeui.port", format!("{port}\n"));

    println!();
    println!("  kubeUI  {url}");
    println!("  The page logs in by itself. No token to copy.");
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
    .with_graceful_shutdown(shutdown_signal());

    if let Err(e) = serve.await {
        poller.abort();
        return Err(format!("server error: {e}").into());
    }

    poller.abort();
    Ok(())
}

/// Ctrl+C, and on Unix a SIGTERM, both stop the server cleanly.
async fn shutdown_signal() {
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
    // Give in-flight SSE clients a moment to see the socket close.
    tokio::time::sleep(Duration::from_millis(50)).await;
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

#[allow(dead_code)]
fn _assert_connect_info_is_used(_: ConnectInfo<SocketAddr>) {}
