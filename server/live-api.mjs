#!/usr/bin/env node
// Read-only local kubeUI API. Used while the Rust binary cannot compile.
// Talks to the cluster through kubectl. Never lists Secrets. Never mutates.

import { createServer } from "node:http";
import { randomBytes } from "node:crypto";
import { spawn } from "node:child_process";
import { URL } from "node:url";

const HOST = "127.0.0.1";
const PORT = Number(process.env.KUBEUI_PORT || 8787);
const TOKEN = randomBytes(16).toString("hex");
const CACHE_MS = 2000;

let cache = { at: 0, data: null };

function kubectl(args, { raw = false } = {}) {
  return new Promise((resolve, reject) => {
    const child = spawn("kubectl", args, { windowsHide: true });
    let stdout = "";
    let stderr = "";
    child.stdout.on("data", (chunk) => {
      stdout += chunk;
    });
    child.stderr.on("data", (chunk) => {
      stderr += chunk;
    });
    child.on("error", reject);
    child.on("close", (code) => {
      if (code !== 0) {
        reject(new Error(stderr.trim() || `kubectl ${args.join(" ")} failed`));
        return;
      }
      if (raw) {
        resolve(stdout);
        return;
      }
      try {
        resolve(JSON.parse(stdout || "null"));
      } catch (err) {
        reject(err);
      }
    });
  });
}

function ageFrom(iso) {
  if (!iso) return "";
  const ms = Date.now() - new Date(iso).getTime();
  if (!Number.isFinite(ms) || ms < 0) return "0s";
  const sec = Math.floor(ms / 1000);
  if (sec < 60) return `${sec}s`;
  const min = Math.floor(sec / 60);
  if (min < 60) return `${min}m`;
  const hr = Math.floor(min / 60);
  if (hr < 48) return `${hr}h`;
  return `${Math.floor(hr / 24)}d`;
}

function cpuText(nano) {
  if (nano == null || !Number.isFinite(nano)) return "";
  return `${Math.max(0, Math.round(nano / 1e6))}m`;
}

function memText(bytes) {
  if (bytes == null || !Number.isFinite(bytes)) return "";
  if (bytes >= 1024 ** 3) return `${(bytes / 1024 ** 3).toFixed(1)}Gi`;
  if (bytes >= 1024 ** 2) return `${Math.round(bytes / 1024 ** 2)}Mi`;
  if (bytes >= 1024) return `${Math.round(bytes / 1024)}Ki`;
  return `${bytes}B`;
}

function fsText(used, cap) {
  if (used == null) return "";
  if (cap == null) return memText(used);
  return `${memText(used)}/${memText(cap)}`;
}

function nodeReady(node) {
  const cond = (node.status?.conditions || []).find((c) => c.type === "Ready");
  return cond?.status === "True";
}

function podReadyCounts(pod) {
  const statuses = pod.status?.containerStatuses || [];
  const total = (pod.spec?.containers || []).length || statuses.length;
  const ready = statuses.filter((c) => c.ready).length;
  return { ready, total, text: `${ready}/${total || 0}` };
}

function podRestarts(pod) {
  return (pod.status?.containerStatuses || []).reduce((sum, c) => sum + (c.restartCount || 0), 0);
}

function podStatus(pod) {
  const waiting = (pod.status?.containerStatuses || [])
    .map((c) => c.state?.waiting?.reason)
    .find(Boolean);
  if (waiting) return waiting;
  const terminated = (pod.status?.containerStatuses || [])
    .map((c) => c.state?.terminated?.reason)
    .find(Boolean);
  if (terminated) return terminated;
  return pod.status?.phase || "Unknown";
}

function containerState(status) {
  if (!status?.state) return "Unknown";
  if (status.state.running) return "Running";
  if (status.state.waiting) return status.state.waiting.reason || "Waiting";
  if (status.state.terminated) return status.state.terminated.reason || "Terminated";
  return "Unknown";
}

function nsMatch(namespace, filter) {
  return !filter || namespace === filter;
}

async function loadStats(nodes) {
  const byNode = new Map();
  const pods = new Map();
  let ok = 0;
  await Promise.all(
    nodes.map(async (node) => {
      const name = node.metadata?.name;
      if (!name) return;
      try {
        const summary = await kubectl(["get", "--raw", `/api/v1/nodes/${name}/proxy/stats/summary`], { raw: true }).then(
          (text) => JSON.parse(text),
        );
        ok += 1;
        byNode.set(name, {
          cpuNano: summary.node?.cpu?.usageNanoCores ?? null,
          memBytes: summary.node?.memory?.workingSetBytes ?? null,
          fsUsed: summary.node?.fs?.usedBytes ?? null,
          fsCap: summary.node?.fs?.capacityBytes ?? null,
        });
        for (const pod of summary.pods || []) {
          const key = `${pod.podRef?.namespace}/${pod.podRef?.name}`;
          pods.set(key, {
            cpuNano: pod.cpu?.usageNanoCores ?? null,
            memBytes: pod.memory?.workingSetBytes ?? null,
            fsUsed: pod["ephemeral-storage"]?.usedBytes ?? pod.ephemeralStorage?.usedBytes ?? null,
            fsCap: pod["ephemeral-storage"]?.capacityBytes ?? pod.ephemeralStorage?.capacityBytes ?? null,
          });
        }
      } catch {
        // node stats are optional
      }
    }),
  );
  return { byNode, pods, available: ok > 0 };
}

async function snapshot() {
  if (cache.data && Date.now() - cache.at < CACHE_MS) return cache.data;
  const [contextRaw, ns, nodes, pods, deps, sts, ds, jobs, cron, events] = await Promise.all([
    kubectl(["config", "current-context"], { raw: true }),
    kubectl(["get", "namespaces", "-o", "json"]),
    kubectl(["get", "nodes", "-o", "json"]),
    kubectl(["get", "pods", "-A", "-o", "json"]),
    kubectl(["get", "deployments", "-A", "-o", "json"]),
    kubectl(["get", "statefulsets", "-A", "-o", "json"]),
    kubectl(["get", "daemonsets", "-A", "-o", "json"]),
    kubectl(["get", "jobs", "-A", "-o", "json"]),
    kubectl(["get", "cronjobs", "-A", "-o", "json"]),
    kubectl(["get", "events", "-A", "-o", "json"]),
  ]);
  const stats = await loadStats(nodes.items || []);
  const data = {
    context: contextRaw.trim(),
    namespaces: ns.items || [],
    nodes: nodes.items || [],
    pods: pods.items || [],
    deployments: deps.items || [],
    statefulsets: sts.items || [],
    daemonsets: ds.items || [],
    jobs: jobs.items || [],
    cronjobs: cron.items || [],
    events: events.items || [],
    stats,
  };
  cache = { at: Date.now(), data };
  return data;
}

function podRow(pod, stats) {
  const ready = podReadyCounts(pod);
  const key = `${pod.metadata.namespace}/${pod.metadata.name}`;
  const usage = stats.pods.get(key) || {};
  return {
    name: pod.metadata.name,
    namespace: pod.metadata.namespace,
    phase: pod.status?.phase || "Unknown",
    status: podStatus(pod),
    ready: ready.text,
    ready_text: ready.text,
    restarts: podRestarts(pod),
    age: ageFrom(pod.metadata.creationTimestamp),
    node: pod.spec?.nodeName || "",
    cpu: cpuText(usage.cpuNano),
    memory: memText(usage.memBytes),
    cpu_millis: usage.cpuNano == null ? null : Math.round(usage.cpuNano / 1e6),
    memory_bytes: usage.memBytes ?? null,
  };
}

function eventRow(event) {
  const involved = event.involvedObject || event.regarding || {};
  return {
    type: event.type || "Normal",
    reason: event.reason || "",
    message: event.message || event.note || "",
    namespace: event.metadata?.namespace || involved.namespace || "",
    age: ageFrom(event.lastTimestamp || event.eventTime || event.metadata?.creationTimestamp),
    object: involved.name ? `${involved.kind || "Object"}/${involved.name}` : "",
  };
}

function workloadRow(kind, item, ready, desired, upToDate, available) {
  return {
    kind,
    name: item.metadata.name,
    namespace: item.metadata.namespace,
    ready: `${ready}/${desired}`,
    up_to_date: String(upToDate ?? ""),
    available: String(available ?? ""),
    age: ageFrom(item.metadata.creationTimestamp),
  };
}

function json(res, status, body) {
  const payload = JSON.stringify(body);
  res.writeHead(status, {
    "content-type": "application/json; charset=utf-8",
    "cache-control": "no-store",
  });
  res.end(payload);
}

function text(res, status, body) {
  res.writeHead(status, {
    "content-type": "text/plain; charset=utf-8",
    "cache-control": "no-store",
  });
  res.end(body);
}

function hostOk(req) {
  const host = String(req.headers.host || "").split(":")[0];
  return host === "127.0.0.1" || host === "localhost";
}

function originOk(req) {
  const origin = req.headers.origin;
  if (!origin) return true;
  try {
    const url = new URL(origin);
    return url.hostname === "127.0.0.1" || url.hostname === "localhost";
  } catch {
    return false;
  }
}

function tokenOk(req, url) {
  if (url.pathname === "/api/health" || url.pathname === "/api/session") return true;
  const header = String(req.headers.authorization || "");
  const bearer = header.startsWith("Bearer ") ? header.slice(7) : "";
  const alt = String(req.headers["x-kubeui-token"] || "");
  return bearer === TOKEN || alt === TOKEN;
}

async function handle(req, res) {
  if (!hostOk(req) || !originOk(req)) {
    json(res, 403, { error: "loopback only" });
    return;
  }
  if (req.method !== "GET") {
    json(res, 405, { error: "read-only" });
    return;
  }
  const url = new URL(req.url || "/", `http://${HOST}:${PORT}`);
  if (!tokenOk(req, url)) {
    json(res, 401, { error: "token required" });
    return;
  }

  const ns = url.searchParams.get("namespace") || "";

  try {
    if (url.pathname === "/api/health") {
      json(res, 200, { ok: true, mock: false });
      return;
    }
    if (url.pathname === "/api/session") {
      const context = (await kubectl(["config", "current-context"], { raw: true })).trim();
      json(res, 200, { token: TOKEN, context, namespace: "", mock: false });
      return;
    }
    if (url.pathname === "/api/contexts") {
      const context = (await kubectl(["config", "current-context"], { raw: true })).trim();
      json(res, 200, { current: context, contexts: [context] });
      return;
    }

    const data = await snapshot();

    if (url.pathname === "/api/namespaces") {
      json(
        res,
        200,
        data.namespaces.map((item) => ({ name: item.metadata.name })),
      );
      return;
    }

    if (url.pathname === "/api/overview") {
      const pods = data.pods.filter((pod) => nsMatch(pod.metadata.namespace, ns));
      const warnings = data.events
        .filter((event) => event.type === "Warning" && nsMatch(event.metadata?.namespace, ns))
        .map(eventRow)
        .slice(0, 20);
      json(res, 200, {
        context: data.context,
        nodes: data.nodes.map((node) => {
          const usage = data.stats.byNode.get(node.metadata.name) || {};
          return {
            name: node.metadata.name,
            ready: nodeReady(node),
            cpu: cpuText(usage.cpuNano),
            memory: memText(usage.memBytes),
          };
        }),
        namespaceCount: data.namespaces.length,
        pods: {
          total: pods.length,
          running: pods.filter((pod) => pod.status?.phase === "Running").length,
          pending: pods.filter((pod) => pod.status?.phase === "Pending").length,
          failed: pods.filter((pod) => pod.status?.phase === "Failed").length,
        },
        workloads: {
          deployments: data.deployments.filter((item) => nsMatch(item.metadata.namespace, ns)).length,
          statefulsets: data.statefulsets.filter((item) => nsMatch(item.metadata.namespace, ns)).length,
          daemonsets: data.daemonsets.filter((item) => nsMatch(item.metadata.namespace, ns)).length,
          jobs: data.jobs.filter((item) => nsMatch(item.metadata.namespace, ns)).length,
          cronjobs: data.cronjobs.filter((item) => nsMatch(item.metadata.namespace, ns)).length,
        },
        warnings,
        warning_events: warnings,
      });
      return;
    }

    if (url.pathname === "/api/workloads") {
      json(res, 200, {
        deployments: data.deployments
          .filter((item) => nsMatch(item.metadata.namespace, ns))
          .map((item) =>
            workloadRow(
              "Deployment",
              item,
              item.status?.readyReplicas || 0,
              item.spec?.replicas || 0,
              item.status?.updatedReplicas || 0,
              item.status?.availableReplicas || 0,
            ),
          ),
        statefulsets: data.statefulsets
          .filter((item) => nsMatch(item.metadata.namespace, ns))
          .map((item) =>
            workloadRow(
              "StatefulSet",
              item,
              item.status?.readyReplicas || 0,
              item.spec?.replicas || 0,
              item.status?.updatedReplicas || 0,
              item.status?.availableReplicas || 0,
            ),
          ),
        daemonsets: data.daemonsets
          .filter((item) => nsMatch(item.metadata.namespace, ns))
          .map((item) =>
            workloadRow(
              "DaemonSet",
              item,
              item.status?.numberReady || 0,
              item.status?.desiredNumberScheduled || 0,
              item.status?.updatedNumberScheduled || 0,
              item.status?.numberAvailable || 0,
            ),
          ),
        jobs: data.jobs
          .filter((item) => nsMatch(item.metadata.namespace, ns))
          .map((item) =>
            workloadRow("Job", item, item.status?.succeeded || 0, item.spec?.completions || 1, 0, item.status?.succeeded || 0),
          ),
        cronjobs: data.cronjobs
          .filter((item) => nsMatch(item.metadata.namespace, ns))
          .map((item) => workloadRow("CronJob", item, item.status?.active?.length || 0, 1, 0, 0)),
      });
      return;
    }

    if (url.pathname === "/api/pods") {
      json(
        res,
        200,
        data.pods.filter((pod) => nsMatch(pod.metadata.namespace, ns)).map((pod) => podRow(pod, data.stats)),
      );
      return;
    }

    if (url.pathname === "/api/events") {
      const rows = data.events
        .filter((event) => nsMatch(event.metadata?.namespace, ns))
        .map(eventRow)
        .sort((a, b) => Number(b.type === "Warning") - Number(a.type === "Warning"));
      json(res, 200, rows);
      return;
    }

    if (url.pathname === "/api/metrics") {
      if (!data.stats.available) {
        json(res, 200, {
          available: false,
          source: "none",
          pods: [],
          nodes: [],
          message: "No metrics API and kubelet stats did not answer.",
        });
        return;
      }
      json(res, 200, {
        available: true,
        source: "kubelet-summary",
        nodes: data.nodes.map((node) => {
          const usage = data.stats.byNode.get(node.metadata.name) || {};
          return {
            name: node.metadata.name,
            namespace: "",
            cpu: cpuText(usage.cpuNano),
            memory: memText(usage.memBytes),
            fs: fsText(usage.fsUsed, usage.fsCap),
          };
        }),
        pods: data.pods
          .filter((pod) => nsMatch(pod.metadata.namespace, ns))
          .map((pod) => {
            const usage = data.stats.pods.get(`${pod.metadata.namespace}/${pod.metadata.name}`) || {};
            return {
              name: pod.metadata.name,
              namespace: pod.metadata.namespace,
              cpu: cpuText(usage.cpuNano),
              memory: memText(usage.memBytes),
              fs: fsText(usage.fsUsed, usage.fsCap),
            };
          }),
        message: "Live kubelet stats. No history on this cluster.",
      });
      return;
    }

    if (url.pathname === "/api/stream") {
      res.writeHead(200, {
        "content-type": "text/event-stream",
        "cache-control": "no-store",
        connection: "keep-alive",
      });
      const tick = () => res.write(`data: ${JSON.stringify({ type: "tick", at: Date.now() })}\n\n`);
      tick();
      const timer = setInterval(tick, 4000);
      req.on("close", () => clearInterval(timer));
      return;
    }

    const detail = url.pathname.match(/^\/api\/pods\/([^/]+)\/([^/]+)$/);
    if (detail) {
      const namespace = decodeURIComponent(detail[1]);
      const name = decodeURIComponent(detail[2]);
      const pod = data.pods.find((item) => item.metadata.namespace === namespace && item.metadata.name === name);
      if (!pod) {
        json(res, 404, { error: "pod not found" });
        return;
      }
      const row = podRow(pod, data.stats);
      const statuses = pod.status?.containerStatuses || [];
      json(res, 200, {
        ...row,
        containers: (pod.spec?.containers || []).map((container) => {
          const status = statuses.find((item) => item.name === container.name);
          return {
            name: container.name,
            image: container.image,
            ready: Boolean(status?.ready),
            restarts: status?.restartCount || 0,
            state: containerState(status),
          };
        }),
        conditions: (pod.status?.conditions || []).map((condition) => ({
          type: condition.type,
          status: condition.status,
          reason: condition.reason || "",
        })),
      });
      return;
    }

    const logs = url.pathname.match(/^\/api\/pods\/([^/]+)\/([^/]+)\/logs$/);
    if (logs) {
      const namespace = decodeURIComponent(logs[1]);
      const name = decodeURIComponent(logs[2]);
      const args = ["logs", "-n", namespace, name, `--tail=${url.searchParams.get("tail") || "200"}`];
      const container = url.searchParams.get("container");
      if (container) args.push("-c", container);
      if (url.searchParams.get("previous") === "1" || url.searchParams.get("previous") === "true") args.push("--previous");
      const follow = url.searchParams.get("follow") === "1" || url.searchParams.get("follow") === "true";
      if (!follow) {
        try {
          const body = await kubectl(args, { raw: true });
          text(res, 200, body);
        } catch (err) {
          text(res, 400, err instanceof Error ? err.message : "logs failed");
        }
        return;
      }
      args.push("-f");
      res.writeHead(200, {
        "content-type": "text/event-stream",
        "cache-control": "no-store",
        connection: "keep-alive",
      });
      if (typeof res.flushHeaders === "function") res.flushHeaders();
      const child = spawn("kubectl", args, { windowsHide: true });
      let buf = "";
      child.stdout.on("data", (chunk) => {
        buf += chunk.toString("utf8");
        const parts = buf.split(/\r?\n/);
        buf = parts.pop() ?? "";
        for (const line of parts) res.write(`data: ${line}\n\n`);
      });
      child.stderr.on("data", (chunk) => {
        const line = chunk.toString("utf8").trim();
        if (line) res.write(`data: ${line}\n\n`);
      });
      const stop = () => {
        if (!child.killed) child.kill();
      };
      req.on("aborted", stop);
      res.on("close", stop);
      req.socket?.once("close", stop);
      child.on("close", () => {
        if (!res.writableEnded) res.end();
      });
      return;
    }

    json(res, 404, { error: `no route for ${url.pathname}` });
  } catch (err) {
    json(res, 500, { error: err instanceof Error ? err.message : "cluster request failed" });
  }
}

const server = createServer((req, res) => {
  void handle(req, res);
});

server.listen(PORT, HOST, () => {
  process.stdout.write(`kubeUI live API http://${HOST}:${PORT}/\n`);
});
