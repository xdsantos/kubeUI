import {
  parseClusters,
  parseContexts,
  parseEvents,
  parseMetrics,
  parseNamespaces,
  parseOverview,
  parsePodDetail,
  parsePods,
  parseSession,
  parseWorkloads,
} from "./parse.ts";
import type {
  ClusterRow,
  ClustersReport,
  EventInfo,
  Metrics,
  Namespace,
  Overview,
  Pod,
  PodDetail,
  Session,
  SourceMode,
  Workload,
} from "./types.ts";

let token = "";
let mode: SourceMode = "down";
let selectedContext = sessionStorage.getItem("kubeui.context") ?? "";

export function apiMode(): SourceMode {
  return mode;
}

export function getSelectedContext(): string {
  return selectedContext;
}

export function setSelectedContext(name: string) {
  selectedContext = name;
  if (name) sessionStorage.setItem("kubeui.context", name);
  else sessionStorage.removeItem("kubeui.context");
}

function headers(): HeadersInit {
  const out: Record<string, string> = { accept: "application/json" };
  if (token) {
    out.authorization = `Bearer ${token}`;
    out["x-kubeui-token"] = token;
  }
  return out;
}

function withContext(path: string, extra: Record<string, string | undefined> = {}, useSelected = true): string {
  const url = new URL(path, "http://127.0.0.1");
  for (const [key, value] of Object.entries(extra)) {
    if (value) url.searchParams.set(key, value);
  }
  const skip = path === "/api/clusters" || path === "/api/contexts" || path === "/api/session" || path === "/api/health";
  if (useSelected && selectedContext && !skip && !url.searchParams.has("context")) {
    url.searchParams.set("context", selectedContext);
  }
  return `${url.pathname}${url.search}`;
}

async function request(path: string): Promise<Response> {
  const res = await fetch(path, { headers: headers(), cache: "no-store" });
  if (res.status === 401) {
    await loadSession();
    return fetch(path, { headers: headers(), cache: "no-store" });
  }
  return res;
}

async function readJson(path: string): Promise<unknown> {
  const res = await request(path);
  const mock = res.headers.get("x-kubeui-mock") === "1";
  mode = mock ? "mock" : "live";
  const ctype = res.headers.get("content-type") ?? "";
  const text = await res.text();
  if (!res.ok) {
    let detail = "";
    try {
      const body = JSON.parse(text) as { detail?: string; error?: string; message?: string };
      detail = body.detail || body.message || body.error || "";
    } catch {
      detail = text.trim().slice(0, 180);
    }
    throw new Error(detail || `${path} ${res.status}`);
  }
  if (!ctype.includes("json") && !text.trim().startsWith("{") && !text.trim().startsWith("[")) {
    throw new Error(`${path} did not return JSON`);
  }
  return JSON.parse(text) as unknown;
}

export async function loadSession(): Promise<Session> {
  const res = await fetch("/api/session", { cache: "no-store" });
  if (!res.ok) {
    mode = "down";
    throw new Error(`session ${res.status}`);
  }
  mode = res.headers.get("x-kubeui-mock") === "1" ? "mock" : "live";
  const session = parseSession(await res.json());
  token = session.token;
  if (session.mock) mode = "mock";
  return session;
}

export async function ping(): Promise<SourceMode> {
  try {
    const res = await fetch("/api/health", { cache: "no-store" });
    if (!res.ok) {
      mode = "down";
      return mode;
    }
    const body = (await res.json()) as { mock?: boolean };
    mode = res.headers.get("x-kubeui-mock") === "1" || body.mock ? "mock" : "live";
    return mode;
  } catch {
    mode = "down";
    return mode;
  }
}

function nsQuery(namespace: string): Record<string, string | undefined> {
  return { namespace: namespace || undefined };
}

export async function fetchOverview(context = selectedContext): Promise<Overview> {
  return parseOverview(await readJson(withContext("/api/overview", { context: context || undefined }, false)));
}

export async function fetchNamespaces(): Promise<Namespace[]> {
  return parseNamespaces(await readJson(withContext("/api/namespaces")));
}

export async function fetchWorkloads(namespace: string): Promise<Workload[]> {
  return parseWorkloads(await readJson(withContext("/api/workloads", nsQuery(namespace))));
}

export async function fetchPods(namespace: string): Promise<Pod[]> {
  return parsePods(await readJson(withContext("/api/pods", nsQuery(namespace))));
}

export async function fetchPod(namespace: string, name: string): Promise<PodDetail> {
  return parsePodDetail(
    await readJson(withContext(`/api/pods/${encodeURIComponent(namespace)}/${encodeURIComponent(name)}`)),
  );
}

export async function fetchEvents(namespace: string): Promise<EventInfo[]> {
  return parseEvents(await readJson(withContext("/api/events", nsQuery(namespace))));
}

export async function fetchMetrics(): Promise<Metrics> {
  return parseMetrics(await readJson(withContext("/api/metrics")));
}

function rowFromOverview(name: string, overview: Overview): ClusterRow {
  const nodesReady = overview.nodes.filter((node) => node.ready).length;
  return {
    name,
    reachable: true,
    healthy: overview.nodes.length > 0 && nodesReady === overview.nodes.length && overview.podsFailed === 0,
    nodes: overview.nodes.length,
    nodesReady,
    pods: overview.podsTotal,
    podsRunning: overview.podsRunning,
    error: "",
  };
}

async function fallbackClusters(): Promise<ClustersReport> {
  const listed = parseContexts(await readJson("/api/contexts"));
  const names = listed.contexts.length > 0 ? listed.contexts : listed.current ? [listed.current] : [];
  const clusters: ClusterRow[] = [];
  for (const name of names) {
    try {
      clusters.push(rowFromOverview(name, await fetchOverview(name)));
    } catch (err) {
      clusters.push({
        name,
        reachable: false,
        healthy: false,
        nodes: 0,
        nodesReady: 0,
        pods: 0,
        podsRunning: 0,
        error: err instanceof Error ? err.message : "unreachable",
      });
    }
  }
  return {
    current: listed.current,
    clusters,
    source: mode === "mock" ? "mock" : "fallback",
  };
}

export async function fetchClusters(): Promise<ClustersReport> {
  try {
    const res = await request("/api/clusters");
    const mock = res.headers.get("x-kubeui-mock") === "1";
    mode = mock ? "mock" : res.ok ? mode === "down" ? "live" : mode : mode;
    if (res.ok) {
      const ctype = res.headers.get("content-type") ?? "";
      const text = await res.text();
      if (ctype.includes("json") || text.trim().startsWith("{") || text.trim().startsWith("[")) {
        const parsed = parseClusters(JSON.parse(text) as unknown, mock ? "mock" : "live");
        if (parsed) {
          mode = mock ? "mock" : "live";
          return parsed;
        }
      }
    }
  } catch {
    // Live /api/clusters is optional until Cluster lands the route.
  }
  return fallbackClusters();
}

export async function fetchLogs(
  namespace: string,
  name: string,
  container: string,
  previous: boolean,
): Promise<string> {
  if (!token) await loadSession();
  const params: Record<string, string | undefined> = { tail: "200" };
  if (container) params.container = container;
  if (previous) params.previous = "1";
  const res = await request(withContext(`/api/pods/${encodeURIComponent(namespace)}/${encodeURIComponent(name)}/logs`, params));
  if (!res.ok) throw new Error(`logs ${res.status}`);
  return res.text();
}

export function followLogs(
  namespace: string,
  name: string,
  container: string,
  onLine: (line: string) => void,
): () => void {
  const params: Record<string, string | undefined> = { follow: "1", tail: "0" };
  if (container) params.container = container;
  const path = withContext(`/api/pods/${encodeURIComponent(namespace)}/${encodeURIComponent(name)}/logs`, params);
  const ctrl = new AbortController();
  void (async () => {
    try {
      if (!token) await loadSession();
      const res = await fetch(path, { headers: headers(), cache: "no-store", signal: ctrl.signal });
      if (!res.ok || !res.body) {
        onLine(`logs unavailable (${res.status})`);
        return;
      }
      const reader = res.body.getReader();
      const decoder = new TextDecoder();
      let buf = "";
      while (true) {
        const { done, value } = await reader.read();
        if (done) break;
        buf += decoder.decode(value, { stream: true });
        const parts = buf.split(/\r?\n/);
        buf = parts.pop() ?? "";
        for (const part of parts) {
          if (!part || part.startsWith("event:") || part.startsWith("id:") || part.startsWith(":")) continue;
          const line = part.startsWith("data:") ? part.slice(5).trimStart() : part;
          if (line) onLine(line);
        }
      }
    } catch (err) {
      if (!ctrl.signal.aborted) onLine(err instanceof Error ? err.message : "log stream stopped");
    }
  })();
  return () => ctrl.abort();
}

export function watchStream(onTick: () => void): () => void {
  const ctrl = new AbortController();
  void (async () => {
    try {
      if (!token) await loadSession();
      const res = await fetch(withContext("/api/stream"), { headers: headers(), cache: "no-store", signal: ctrl.signal });
      if (!res.ok || !res.body) return;
      const reader = res.body.getReader();
      const decoder = new TextDecoder();
      let buf = "";
      while (true) {
        const { done, value } = await reader.read();
        if (done) break;
        buf += decoder.decode(value, { stream: true });
        const parts = buf.split(/\r?\n/);
        buf = parts.pop() ?? "";
        if (parts.some((line) => line.startsWith("data:"))) onTick();
      }
    } catch {
      // stream is optional
    }
  })();
  return () => ctrl.abort();
}
