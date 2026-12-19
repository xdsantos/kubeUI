# kubeUI UI

SolidJS + Vite screens for the local Kubernetes UI. Same files run in the browser and in the Tauri window.

## Browser (dev)

```powershell
cd ui
npm install
npm run dev
```

Open `http://127.0.0.1:5173/`.

The UI uses Vite 7 with the Rollup WASM build.

The dev server talks to the live API when `GET /api/health` answers. It looks for:

- `KUBEUI_API` (full URL)
- `KUBEUI_PORT`
- `../kubeui.port` or `../.kubeui-port`
- `http://127.0.0.1:8787`

If none of those answer, Vite serves a labeled mock. Mock numbers are not cluster facts. As soon as the real API answers, the UI switches to it.

## Browser (from the server)

Build once:

```powershell
cd ui
npm run build
```

Then start the Cluster server. It should serve `ui/dist` at `http://127.0.0.1:<port>/`.

## Keys

`1` overview, `2` workloads, `3` pods, `5` metrics, `j`/`k` move, Enter opens a pod, `n` namespace, `/` filter, `r` refresh, `?` help. The namespace picker focuses a filter box, keeps **all** visible, and scrolls when the list is long. The sidebar lists each kubeconfig cluster as a group with those four screens. Routes look like `#/c/<context>/overview`. Screens pass `?context=` on API calls. Mock mode shows two clusters by default. Set `KUBEUI_MOCK_CLUSTERS=1` to show one mock cluster.
