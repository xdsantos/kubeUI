import {
  parseEvents,
  parseMetrics,
  parseNamespaces,
  parseOverview,
  parsePodDetail,
  parsePods,
  parseSession,
  parseWorkloads,
} from "./parse.ts";
import type { EventInfo, Metrics, Namespace, Overview, Pod, PodDetail, Session, SourceMode, Workload } from "./types.ts";

let token = "";
let mode: SourceMode = "down";

export function apiMode(): SourceMode {
  return mode;
}

function headers(): HeadersInit {
  const out: Record<string, string> = { accept: "application/json" };
  if (token) {
    out.authorization = `Bearer ${token}`;
    out["x-kubeui-token"] = token;
  }
  return out;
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
  if (!res.ok) throw new Error(`${path} ${res.status}`);
  const mock = res.headers.get("x-kubeui-mock") === "1";
  mode = mock ? "mock" : "live";
  return res.json();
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

function nsQuery(namespace: string): string {
  return namespace ? `?namespace=${encodeURIComponent(namespace)}` : "";
}

export async function fetchOverview(): Promise<Overview> {
  return parseOverview(await readJson("/api/overview"));
}

export async function fetchNamespaces(): Promise<Namespace[]> {
  return parseNamespaces(await readJson("/api/namespaces"));
}

export async function fetchWorkloads(namespace: string): Promise<Workload[]> {
  return parseWorkloads(await readJson(`/api/workloads${nsQuery(namespace)}`));
}

export async function fetchPods(namespace: string): Promise<Pod[]> {
  return parsePods(await readJson(`/api/pods${nsQuery(namespace)}`));
}

export async function fetchPod(namespace: string, name: string): Promise<PodDetail> {
  return parsePodDetail(await readJson(`/api/pods/${encodeURIComponent(namespace)}/${encodeURIComponent(name)}`));
}

export async function fetchEvents(namespace: string): Promise<EventInfo[]> {
  return parseEvents(await readJson(`/api/events${nsQuery(namespace)}`));
}

export async function fetchMetrics(): Promise<Metrics> {
  return parseMetrics(await readJson("/api/metrics"));
}

export async function fetchLogs(
  namespace: string,
  name: string,
  container: string,
  previous: boolean,
): Promise<string> {
  if (!token) await loadSession();
  const params = new URLSearchParams({ tail: "200" });
  if (container) params.set("container", container);
  if (previous) params.set("previous", "1");
  const res = await request(`/api/pods/${encodeURIComponent(namespace)}/${encodeURIComponent(name)}/logs?${params}`);
  if (!res.ok) throw new Error(`logs ${res.status}`);
  return res.text();
}

export function followLogs(
  namespace: string,
  name: string,
  container: string,
  onLine: (line: string) => void,
): () => void {
  const params = new URLSearchParams({ follow: "1", tail: "0" });
  if (container) params.set("container", container);
  const ctrl = new AbortController();
  void (async () => {
    try {
      if (!token) await loadSession();
      const res = await fetch(
        `/api/pods/${encodeURIComponent(namespace)}/${encodeURIComponent(name)}/logs?${params}`,
        { headers: headers(), cache: "no-store", signal: ctrl.signal },
      );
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
      const res = await fetch("/api/stream", { headers: headers(), cache: "no-store", signal: ctrl.signal });
      if (!res.ok || !res.body) return;
      const reader = res.body.getReader();
      const decoder = new TextDecoder();
      let buf = "";
      while (true) {
        const { done, value } = await reader.read();
        if (done) break;
        buf += decoder.decode(value, { stream: true });
        if (buf.includes("\n\n") || buf.includes("\n")) {
          buf = "";
          onTick();
        }
      }
    } catch {
      // stream is optional
    }
  })();
  return () => ctrl.abort();
}
