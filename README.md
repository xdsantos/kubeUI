# kubeUI

Local Kubernetes UI. One Rust process talks to the cluster. The same UI runs in a Tauri window and in the browser at `http://127.0.0.1:<port>/`.

Read-only in milestone 1. No apply, delete, scale, or exec.

## Run

```powershell
# Live API (Node fallback while Rust cannot compile)
node server/live-api.mjs

# UI
cd ui
npm run dev
```

Then open `http://127.0.0.1:5173/`. When Smart App Control allows the Rust build:

```powershell
cargo run -p kubeui-server
```

Desktop shell comes later via Tauri. Browser mode is the same UI.

## Layout

- `crates/kubeui-core` — kubeconfig, watches, logs, live stats
- `crates/kubeui-server` — local HTTP + SSE API, serves the UI
- `ui` — SolidJS + Vite, Omarchy shell style
- `src-tauri` — thin desktop window

See `CONTRACT.md` for the API and ownership split.
