# kubeUI

Local Kubernetes UI. One Rust process talks to the cluster. The same UI runs in a desktop window and in the browser at `http://127.0.0.1:<port>/`.

Read-only in milestone 1. No apply, delete, scale, or exec.

## Run

```powershell
cargo run -p kubeui-server
```

Then open the printed local address. For the desktop window, after the server is up:

```powershell
cargo run --manifest-path src-tauri/Cargo.toml
```

Browser mode is the same UI. Build the web files first if `ui/dist` is missing:

```powershell
cd ui
npm install
npm run build
```

## Layout

- `crates/kubeui-core` — kubeconfig, watches, logs, live stats
- `crates/kubeui-server` — local HTTP + SSE API, serves the UI
- `ui` — SolidJS + Vite, Omarchy shell style
- `src-tauri` — thin desktop window

The local API is read-only and listens on loopback only.
