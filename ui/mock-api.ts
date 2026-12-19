import { request as httpRequest, type IncomingMessage, type ServerResponse } from "node:http";
import { existsSync, readFileSync } from "node:fs";
import { resolve } from "node:path";

type Json = Record<string, unknown> | unknown[] | string | number | boolean | null;

const MOCK_TOKEN = "mock-ui-token";

const namespaces = [
  { name: "mock-apps" },
  { name: "mock-system" },
  ...Array.from({ length: 40 }, (_, i) => ({ name: `mock-ns-${String(i + 1).padStart(2, "0")}` })),
];

const pods = [
  pod("mock-web-0", "mock-apps", "Running", "1/1", 0, "12m", "mock-node-a", "12m", "48Mi"),
  pod("mock-web-1", "mock-apps", "Running", "1/1", 2, "12m", "mock-node-b", "9m", "44Mi"),
  pod("mock-api-0", "mock-apps", "Pending", "0/1", 0, "3m", "", "0m", "0Mi"),
  pod("mock-agent-a", "mock-system", "Running", "1/1", 0, "2h", "mock-node-a", "4m", "22Mi"),
  pod("mock-agent-b", "mock-system", "Running", "1/1", 1, "2h", "mock-node-b", "5m", "21Mi"),
];

function pod(
  name: string,
  namespace: string,
  phase: string,
  ready: string,
  restarts: number,
  age: string,
  node: string,
  cpu: string,
  memory: string,
) {
  return { name, namespace, phase, ready, restarts, age, node, cpu, memory };
}

function filterNs<T extends { namespace?: string }>(rows: T[], ns: string | null): T[] {
  if (!ns || ns === "all") return rows;
  return rows.filter((row) => row.namespace === ns);
}

function query(url: URL, key: string): string | null {
  const value = url.searchParams.get(key);
  return value && value.length > 0 ? value : null;
}

function mockClusterCount(): number {
  return process.env.KUBEUI_MOCK_CLUSTERS === "1" ? 1 : 2;
}

function mockContext(url: URL): string {
  return query(url, "context") || "mock-context";
}

function unreachableMock(context: string): boolean {
  return mockClusterCount() > 1 && context === "mock-lab";
}

function mockNodesForbidden(): boolean {
  return process.env.KUBEUI_MOCK_NODES_FORBIDDEN === "1";
}

export function mockPayload(method: string, rawUrl: string): { status: number; body: Json; sse?: boolean; text?: string } | null {
  if (method !== "GET") return { status: 405, body: { error: "read-only mock" } };
  const url = new URL(rawUrl, "http://127.0.0.1");
  const path = url.pathname;
  const ns = query(url, "namespace");
  const context = mockContext(url);
  const oneCluster = mockClusterCount() === 1;

  if (path === "/api/health") return { status: 200, body: { ok: true, mock: true } };
  if (path === "/api/session") {
    return { status: 200, body: { token: MOCK_TOKEN, context: "mock-context", namespace: "mock-apps", mock: true } };
  }
  if (path === "/api/contexts") {
    return {
      status: 200,
      body: { current: "mock-context", contexts: oneCluster ? ["mock-context"] : ["mock-context", "mock-lab"] },
    };
  }
  if (path === "/api/clusters") {
    const clusters = [
      {
        name: "mock-context",
        reachable: !mockNodesForbidden(),
        healthy: !mockNodesForbidden(),
        nodes: mockNodesForbidden() ? 0 : 2,
        nodesReady: mockNodesForbidden() ? 0 : 2,
        pods: 5,
        podsRunning: 4,
        error: mockNodesForbidden() ? "forbidden: cannot list nodes" : "",
      },
    ];
    if (!oneCluster) {
      clusters.push({
        name: "mock-lab",
        reachable: false,
        healthy: false,
        nodes: 0,
        nodesReady: 0,
        pods: 0,
        podsRunning: 0,
        error: "Vite mock: unreachable. Not a live cluster.",
      });
    }
    return {
      status: 200,
      body: {
        mock: true,
        current: "mock-context",
        clusters,
      },
    };
  }
  if (unreachableMock(context) && path !== "/api/stream") {
    return { status: 502, body: { error: "unreachable", detail: "Vite mock: unreachable. Not a live cluster." } };
  }
  if (path === "/api/namespaces") return { status: 200, body: namespaces };
  if (path === "/api/overview") {
    const visible = filterNs(pods, ns);
    return {
      status: 200,
      body: {
        mock: true,
        context,
        nodes: mockNodesForbidden()
          ? []
          : [
              { name: "mock-node-a", ready: true, cpu: "210m", memory: "1.1Gi" },
              { name: "mock-node-b", ready: true, cpu: "180m", memory: "0.9Gi" },
            ],
        namespaceCount: namespaces.length,
        pods: {
          total: visible.length,
          running: visible.filter((p) => p.phase === "Running").length,
          pending: visible.filter((p) => p.phase === "Pending").length,
          failed: 0,
        },
        workloads: { deployments: 2, statefulsets: 0, daemonsets: 1, jobs: 0, cronjobs: 0 },
        warnings: [
          { type: "Warning", reason: "MockOnly", message: "Vite mock data. Not a live cluster.", namespace: "mock-apps", age: "0s" },
        ],
      },
    };
  }
  if (path === "/api/workloads") {
    const rows = [
      { kind: "Deployment", name: "mock-web", namespace: "mock-apps", ready: "2/2", upToDate: 2, available: 2, age: "12m" },
      { kind: "Deployment", name: "mock-api", namespace: "mock-apps", ready: "0/1", upToDate: 1, available: 0, age: "3m" },
      { kind: "DaemonSet", name: "mock-agent", namespace: "mock-system", ready: "2/2", upToDate: 2, available: 2, age: "2h" },
    ].filter((row) => !ns || ns === "all" || row.namespace === ns);
    return {
      status: 200,
      body: {
        deployments: rows.filter((r) => r.kind === "Deployment"),
        statefulsets: [],
        daemonsets: rows.filter((r) => r.kind === "DaemonSet"),
        jobs: [],
        cronjobs: [],
      },
    };
  }
  if (path === "/api/pods") return { status: 200, body: filterNs(pods, ns) };
  if (path === "/api/events") {
    return {
      status: 200,
      body: [
        { type: "Warning", reason: "MockOnly", message: "Vite mock data. Not a live cluster.", namespace: ns ?? "mock-apps", age: "0s" },
      ],
    };
  }
  if (path === "/api/metrics") {
    return {
      status: 200,
      body: {
        available: false,
        source: "none",
        pods: [],
        nodes: [],
        mock: true,
        message: "Mock metrics are unavailable on purpose so the empty state can be checked.",
      },
    };
  }
  if (path === "/api/stream") return { status: 200, body: null, sse: true };

  const detail = path.match(/^\/api\/pods\/([^/]+)\/([^/]+)$/);
  if (detail) {
    const found = pods.find((p) => p.namespace === decodeURIComponent(detail[1]) && p.name === decodeURIComponent(detail[2]));
    if (!found) return { status: 404, body: { error: "pod not found" } };
    return {
      status: 200,
      body: {
        ...found,
        containers: [{ name: "app", image: "mock.local/app:ui", ready: found.phase === "Running", restarts: found.restarts, state: found.phase }],
        conditions: [
          { type: "Ready", status: found.phase === "Running" ? "True" : "False" },
          { type: "PodScheduled", status: found.node ? "True" : "False" },
        ],
      },
    };
  }

  const logs = path.match(/^\/api\/pods\/([^/]+)\/([^/]+)\/logs$/);
  if (logs) {
    const name = decodeURIComponent(logs[2]);
    const follow = url.searchParams.get("follow") === "1" || url.searchParams.get("follow") === "true";
    const lines = [
      `mock ${name} boot`,
      `mock ${name} ready`,
      "this log is Vite mock data, not a cluster",
    ];
    if (follow) return { status: 200, body: null, sse: true, text: lines.join("\n") };
    return { status: 200, body: lines.join("\n") + "\n", text: lines.join("\n") + "\n" };
  }

  return { status: 404, body: { error: `no mock for ${path}` } };
}

export function candidateApis(root: string): string[] {
  const out: string[] = [];
  const envUrl = process.env.KUBEUI_API?.trim();
  const envPort = process.env.KUBEUI_PORT?.trim();
  if (envUrl) out.push(envUrl.replace(/\/$/, ""));
  if (envPort) out.push(`http://127.0.0.1:${envPort}`);
  for (const name of [".kubeui-url", "kubeui.url"]) {
    const file = resolve(root, name);
    if (existsSync(file)) {
      const value = readFileSync(file, "utf8").trim();
      if (value) out.push(value.replace(/\/$/, ""));
    }
  }
  for (const name of [".kubeui-port", "kubeui.port"]) {
    const file = resolve(root, name);
    if (existsSync(file)) {
      const value = readFileSync(file, "utf8").trim();
      if (value) out.push(`http://127.0.0.1:${value}`);
    }
  }
  out.push("http://127.0.0.1:7788");
  out.push("http://127.0.0.1:8787");
  return [...new Set(out)];
}

export async function probeLiveApi(root: string): Promise<string | null> {
  for (const base of candidateApis(root)) {
    try {
      const res = await fetch(`${base}/api/health`, { signal: AbortSignal.timeout(400) });
      if (!res.ok) continue;
      const body = (await res.json()) as { ok?: boolean; mock?: boolean };
      if (body?.ok && !body.mock) return base;
    } catch {
      // try next candidate
    }
  }
  return null;
}

function sendJson(res: ServerResponse, status: number, body: Json) {
  const payload = typeof body === "string" ? body : JSON.stringify(body);
  res.statusCode = status;
  res.setHeader("content-type", typeof body === "string" ? "text/plain; charset=utf-8" : "application/json; charset=utf-8");
  res.setHeader("cache-control", "no-store");
  res.end(payload);
}

function sendSse(req: IncomingMessage, res: ServerResponse, seed?: string) {
  res.statusCode = 200;
  res.setHeader("content-type", "text/event-stream");
  res.setHeader("cache-control", "no-store");
  res.setHeader("connection", "keep-alive");
  res.write(`data: ${JSON.stringify({ type: "mock", message: "vite mock stream" })}\n\n`);
  if (seed) {
    for (const line of seed.split("\n")) {
      if (line) res.write(`data: ${line}\n\n`);
    }
  }
  const timer = setInterval(() => {
    res.write(`data: ${JSON.stringify({ type: "tick", at: Date.now() })}\n\n`);
  }, 4000);
  req.on("close", () => clearInterval(timer));
}

function proxy(req: IncomingMessage, res: ServerResponse, base: string) {
  return new Promise<void>((resolve, reject) => {
    const target = new URL(`${base}${req.url ?? "/"}`);
    const headers: Record<string, string> = {};
    for (const [key, value] of Object.entries(req.headers)) {
      if (!value || key === "host" || key === "connection" || key === "origin") continue;
      headers[key] = Array.isArray(value) ? value.join(",") : value;
    }
    const upstream = httpRequest(
      {
        hostname: target.hostname,
        port: target.port,
        path: `${target.pathname}${target.search}`,
        method: req.method,
        headers,
      },
      (up) => {
        const headers: Record<string, string | string[] | undefined> = {};
        for (const [key, value] of Object.entries(up.headers)) {
          if (!value || key === "connection" || key === "transfer-encoding" || key === "keep-alive") continue;
          headers[key] = value;
        }
        res.writeHead(up.statusCode ?? 502, headers);
        up.pipe(res);
        up.on("end", resolve);
        up.on("error", reject);
      },
    );
    const stop = () => upstream.destroy();
    req.on("aborted", stop);
    res.on("close", stop);
    req.socket?.once("close", stop);
    upstream.on("error", reject);
    upstream.end();
  });
}

export function attachMockOrProxy(root: string) {
  let live: string | null = null;
  let checkedAt = 0;

  async function currentLive(): Promise<string | null> {
    if (Date.now() - checkedAt < 1500) return live;
    live = await probeLiveApi(root);
    checkedAt = Date.now();
    return live;
  }

  return async (req: IncomingMessage, res: ServerResponse, next: () => void) => {
    if (!req.url?.startsWith("/api")) {
      next();
      return;
    }
    const base = await currentLive();
    if (base) {
      try {
        await proxy(req, res, base);
        return;
      } catch {
        live = null;
        checkedAt = 0;
        if (res.headersSent) {
          if (!res.writableEnded) res.end();
          return;
        }
      }
    }
    const mocked = mockPayload(req.method ?? "GET", req.url);
    if (!mocked) {
      next();
      return;
    }
    res.setHeader("x-kubeui-mock", "1");
    if (mocked.sse) {
      sendSse(req, res, mocked.text);
      return;
    }
    if (mocked.text !== undefined && typeof mocked.body === "string") {
      sendJson(res, mocked.status, mocked.body);
      return;
    }
    sendJson(res, mocked.status, mocked.body);
  };
}
