# kubeUI milestone 1 contract

Work only in `C:\Users\dougl\OpenBot\Shared\kubeUI` on branch `feat/kubeui-m1`.
Do not commit to `main`. Do not push. Do not open a pull request. Lead will merge and open the PR.

## Stack

- Rust, Tauri 2, kube-rs, axum on `127.0.0.1`
- UI: Vite + TypeScript + SolidJS
- Browser mode: same binary serving the same UI. Not WASM. Not Electron.
- UI never sees kube credentials.

## Ownership

- Cluster: `crates/kubeui-core`, `crates/kubeui-server`, root `Cargo.toml`
- Desktop UI: `ui/`, `src-tauri/`, visual tokens, window shell
- Do not edit the other owner's folders except to fix a compile break you caused.

## Security

- Bind loopback only
- Check Host/Origin
- Per-launch token for API calls
- Read-only. Never list or return Secrets
- Do not mutate the cluster

## Live cluster facts

- Context: `context-playnext-oke-c6niy5d5pia`
- 2 Ready nodes, 6 namespaces, 19 pods, 10 deployments, 9 daemonsets
- Logs work, including follow
- `metrics.k8s.io` is missing. Use `GET /api/v1/nodes/{node}/proxy/stats/summary` for live CPU/memory/fs
- cadvisor is available if counters are needed later
- No history unless we sample ourselves. Milestone 1 is live numbers only

## HTTP API

All JSON unless noted. Prefix `/api`.

- `GET /api/health` → `{ "ok": true }`
- `GET /api/session` → `{ "token": "...", "context": "...", "namespace": "..." }`
- `GET /api/contexts` → `{ "current": "...", "contexts": ["..."] }`
- `GET /api/overview` → nodes, namespace count, pod counts, workload counts, warning events
- `GET /api/namespaces` → `[{ "name": "default" }]`
- `GET /api/workloads?namespace=` → deployments, statefulsets, daemonsets, jobs, cronjobs
- `GET /api/pods?namespace=` → name, namespace, phase, ready, restarts, age, node, cpu, memory
- `GET /api/pods/{namespace}/{name}` → describe-like detail, containers, conditions, restarts
- `GET /api/pods/{namespace}/{name}/logs?container=&tail=&follow=&previous=` → text, or SSE when `follow=1`
- `GET /api/events?namespace=` → recent events, warnings first
- `GET /api/metrics` → `{ "available": true|false, "source": "kubelet-summary"|"metrics.k8s.io"|"none", "pods": [...], "nodes": [...] }`
- `GET /api/stream` → SSE of overview/pod/workload changes

If metrics cannot be read, `/api/metrics` still returns 200 with `"available": false`.

## UI screens

1. Overview: cluster health, nodes, warning events, live CPU/memory if present
2. Workloads: dense table
3. Pods: dense table with status, restarts, age, node
4. Pod detail: facts + live logs
5. Metrics: numbers, or a clear unavailable state

Omarchy shell style: square corners, 1px hairlines, JetBrains Mono, Tokyo Night tokens, keyboard-first. Bundle the font. No marketing cards, no drop shadows.
