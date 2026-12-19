use std::env;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant};

use tauri::{WebviewUrl, WebviewWindowBuilder};

fn candidate_urls() -> Vec<String> {
    let mut urls = Vec::new();
    if let Ok(url) = env::var("KUBEUI_URL") {
        if !url.trim().is_empty() {
            urls.push(url.trim().trim_end_matches('/').to_string());
        }
    }
    if let Ok(port) = env::var("KUBEUI_PORT") {
        if !port.trim().is_empty() {
            urls.push(format!("http://127.0.0.1:{}", port.trim()));
        }
    }
    for name in ["kubeui.port", ".kubeui-port"] {
        if let Some(port) = read_near(name) {
            urls.push(format!("http://127.0.0.1:{port}"));
        }
    }
    urls.push("http://127.0.0.1:7788".into());
    urls.push("http://127.0.0.1:8787".into());
    urls.push("http://127.0.0.1:5173".into());
    urls
}

fn read_near(name: &str) -> Option<String> {
    let mut dirs = Vec::new();
    if let Ok(cwd) = env::current_dir() {
        dirs.push(cwd.clone());
        if let Some(parent) = cwd.parent() {
            dirs.push(parent.to_path_buf());
        }
    }
    dirs.push(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(".."));
    for dir in dirs {
        let path = dir.join(name);
        if let Ok(text) = fs::read_to_string(path) {
            let value = text.trim().to_string();
            if !value.is_empty() {
                return Some(value);
            }
        }
    }
    None
}

fn health_ok(base: &str) -> bool {
    let without = base.trim_start_matches("http://");
    let mut parts = without.split('/');
    let hostport = parts.next().unwrap_or("127.0.0.1:8787");
    let mut stream = match TcpStream::connect(hostport) {
        Ok(stream) => stream,
        Err(_) => return false,
    };
    let _ = stream.set_read_timeout(Some(Duration::from_millis(400)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(400)));
    let req = format!("GET /api/health HTTP/1.1\r\nHost: {hostport}\r\nConnection: close\r\n\r\n");
    if stream.write_all(req.as_bytes()).is_err() {
        return false;
    }
    let mut buf = String::new();
    let _ = stream.read_to_string(&mut buf);
    buf.contains("200") && buf.contains("\"ok\"")
}

fn resolve_url() -> String {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        for base in candidate_urls() {
            if health_ok(&base) {
                return format!("{}/", base.trim_end_matches('/'));
            }
        }
        if Instant::now() >= deadline {
            break;
        }
        thread::sleep(Duration::from_millis(250));
    }
    let fallback = candidate_urls()
        .into_iter()
        .next()
        .unwrap_or_else(|| "http://127.0.0.1:8787".into());
    format!("{}/", fallback.trim_end_matches('/'))
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .setup(|app| {
            let url = resolve_url();
            WebviewWindowBuilder::new(app, "main", WebviewUrl::External(url.parse()?))
                .title("kubeUI")
                .inner_size(1280.0, 800.0)
                .min_inner_size(900.0, 560.0)
                .build()?;
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running kubeUI");
}
