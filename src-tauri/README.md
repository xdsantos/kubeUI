# kubeUI desktop shell

Thin Tauri 2 window. It does not talk to Kubernetes. It opens the local server URL.

## Start

1. Build the UI: `cd ui && npm run build`
2. Start the Cluster server so it serves that UI on loopback
3. From `src-tauri`: `cargo run`

The window looks for `KUBEUI_URL`, `KUBEUI_PORT`, `kubeui.port`, then `http://127.0.0.1:8787`. During UI work it also accepts the Vite server on `5173`.

C++ Build Tools must be installed to compile this crate on Windows.
