# kubeUI

Local Kubernetes UI. One Rust process talks to the cluster. The same UI runs in a desktop window and in the browser at `http://127.0.0.1:<port>/`.

Read-only in milestone 1. No apply, delete, scale, or exec.

## Start

One command builds the page if needed, starts the server, and opens the browser. The page logs in by itself. You do not copy a token.

Windows:

```powershell
.\start.ps1
```

Linux and Mac:

```sh
chmod +x start.sh
./start.sh
```

Optional: `KUBEUI_PORT` to change the port, `KUBEUI_NO_OPEN=1` to skip opening the browser.

Desktop window, after the server is up:

```sh
cargo run --manifest-path src-tauri/Cargo.toml
```

## Layout

- `crates/kubeui-core` — kubeconfig, watches, logs, live stats
- `crates/kubeui-server` — local HTTP + SSE API, serves the UI
- `ui` — SolidJS + Vite, Omarchy shell style
- `src-tauri` — thin desktop window

The local API is read-only and listens on loopback only.
