# kubeUI UI

SolidJS + Vite screens for the local Kubernetes UI. Same files run in the browser and in the Tauri window.

## Browser (dev)

```powershell
cd ui
npm install
npm run dev
```

Open `http://127.0.0.1:5173/`.

Windows Application Control on this machine blocks unsigned native Rollup/Rolldown `.node` files, so the UI uses Vite 7 with the Rollup WASM build.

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

`1` overview, `2` workloads, `3` pods, `5` metrics, `j`/`k` move, Enter opens a pod, `n` namespace, `/` filter, `r` refresh, `?` help.
