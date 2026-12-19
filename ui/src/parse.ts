import type {
  ConditionInfo,
  ContainerInfo,
  EventInfo,
  MetricRow,
  Metrics,
  Namespace,
  NodeInfo,
  Overview,
  Pod,
  PodDetail,
  Session,
  ClusterRow,
  ClustersReport,
  Workload,
} from "./types.ts";

type Rec = Record<string, unknown>;

export function asRecord(value: unknown): Rec {
  return value !== null && typeof value === "object" && !Array.isArray(value) ? (value as Rec) : {};
}

export function asArray(value: unknown): unknown[] {
  if (Array.isArray(value)) return value;
  const rec = asRecord(value);
  for (const key of ["items", "pods", "nodes", "namespaces", "events", "workloads", "data"]) {
    if (Array.isArray(rec[key])) return rec[key] as unknown[];
  }
  return [];
}

export function text(value: unknown, fallback = ""): string {
  if (value === null || value === undefined) return fallback;
  if (typeof value === "string") return value;
  if (typeof value === "number" || typeof value === "boolean") return String(value);
  return fallback;
}

export function num(value: unknown, fallback = 0): number {
  if (typeof value === "number" && Number.isFinite(value)) return value;
  if (typeof value === "string" && value.trim() !== "" && Number.isFinite(Number(value))) return Number(value);
  return fallback;
}

function pick(rec: Rec, keys: string[]): unknown {
  for (const key of keys) {
    if (rec[key] !== undefined && rec[key] !== null) return rec[key];
  }
  return undefined;
}

function cpuText(rec: Rec): string {
  const direct = text(pick(rec, ["cpu", "cpuUsage", "cpu_usage"]));
  if (direct) return direct;
  const millis = pick(rec, ["cpu_millis", "cpuMillis"]);
  return millis === undefined ? "" : `${num(millis)}m`;
}

function memText(rec: Rec): string {
  const direct = text(pick(rec, ["memory", "mem", "memoryUsage", "memory_usage"]));
  if (direct) return direct;
  const bytes = pick(rec, ["memory_bytes", "memoryBytes"]);
  if (typeof bytes !== "number") return "";
  if (bytes >= 1024 ** 3) return `${(bytes / 1024 ** 3).toFixed(1)}Gi`;
  if (bytes >= 1024 ** 2) return `${(bytes / 1024 ** 2).toFixed(0)}Mi`;
  if (bytes >= 1024) return `${(bytes / 1024).toFixed(0)}Ki`;
  return `${bytes}B`;
}

function fsText(rec: Rec): string {
  const direct = text(pick(rec, ["fs", "disk", "filesystem", "fsUsed"]));
  if (direct) return direct;
  const used = pick(rec, ["fs_used_bytes", "fsUsedBytes"]);
  const cap = pick(rec, ["fs_capacity_bytes", "fsCapacityBytes"]);
  if (typeof used !== "number") return "";
  const usedText = memText({ memory_bytes: used });
  if (typeof cap !== "number") return usedText;
  return `${usedText}/${memText({ memory_bytes: cap })}`;
}

export function parseSession(value: unknown): Session {
  const rec = asRecord(value);
  return {
    token: text(pick(rec, ["token", "session", "apiToken"])),
    context: text(pick(rec, ["context", "current"])),
    namespace: text(pick(rec, ["namespace", "defaultNamespace"])),
    mock: rec.mock === true,
  };
}

export function parseNamespaces(value: unknown): Namespace[] {
  return asArray(value)
    .map((item) => {
      if (typeof item === "string") return { name: item };
      return { name: text(pick(asRecord(item), ["name", "namespace"])) };
    })
    .filter((item) => item.name);
}

function parseNode(value: unknown): NodeInfo {
  const rec = asRecord(value);
  const readyRaw = pick(rec, ["ready", "status", "Ready"]);
  const ready =
    readyRaw === true ||
    text(readyRaw).toLowerCase() === "true" ||
    text(readyRaw).toLowerCase() === "ready";
  return {
    name: text(pick(rec, ["name", "node"])),
    ready,
    cpu: cpuText(rec),
    memory: memText(rec),
  };
}

export function parseEvent(value: unknown): EventInfo {
  const rec = asRecord(value);
  return {
    type: text(pick(rec, ["type", "severity"]), "Normal"),
    reason: text(pick(rec, ["reason"])),
    message: text(pick(rec, ["message", "note"])),
    namespace: text(pick(rec, ["namespace"])),
    age: text(pick(rec, ["age", "lastSeen", "lastTimestamp"])),
    object: text(pick(rec, ["object", "object_name", "objectName", "involvedObject", "regarding", "name"])),
  };
}

function countFrom(value: unknown, keys: string[]): number {
  if (typeof value === "number") return value;
  const rec = asRecord(value);
  for (const key of keys) {
    if (rec[key] !== undefined) return num(rec[key]);
  }
  if (Array.isArray(value)) return value.length;
  return 0;
}

export function parseOverview(value: unknown): Overview {
  const rec = asRecord(value);
  const pods = rec.pods ?? rec.podCounts ?? rec.pod_counts;
  const workloads = asRecord(rec.workloads ?? rec.workloadCounts ?? rec.workload_counts);
  const nodesRaw = rec.nodes;
  const nodes = Array.isArray(nodesRaw) ? nodesRaw.map(parseNode) : [];
  const warnings = asArray(rec.warning_events ?? rec.warnings ?? rec.warningEvents ?? rec.events).map(parseEvent);
  return {
    context: text(pick(rec, ["context", "current"])),
    nodes,
    namespaceCount: countFrom(rec.namespace_count ?? rec.namespaceCount ?? rec.namespaces, ["count", "total"]),
    podsTotal: countFrom(pods, ["total", "count", "all"]),
    podsRunning: countFrom(pods, ["running", "Running"]),
    podsPending: countFrom(pods, ["pending", "Pending"]),
    podsFailed: countFrom(pods, ["failed", "Failed"]),
    deployments: countFrom(workloads.deployments ?? rec.deployments, ["count", "total"]),
    statefulsets: countFrom(workloads.statefulsets ?? rec.statefulsets, ["count", "total"]),
    daemonsets: countFrom(workloads.daemonsets ?? rec.daemonsets, ["count", "total"]),
    jobs: countFrom(workloads.jobs ?? rec.jobs, ["count", "total"]),
    cronjobs: countFrom(workloads.cronjobs ?? rec.cronjobs, ["count", "total"]),
    warnings,
  };
}

function readyText(value: unknown): string {
  if (typeof value === "string") return value;
  if (typeof value === "boolean") return value ? "yes" : "no";
  const rec = asRecord(value);
  if (rec.ready !== undefined || rec.desired !== undefined) {
    return `${text(rec.ready, "0")}/${text(rec.desired ?? rec.replicas, "?")}`;
  }
  return text(value);
}

function parseWorkload(value: unknown, kind: string): Workload {
  const rec = asRecord(value);
  return {
    kind: text(pick(rec, ["kind", "type"]), kind),
    name: text(pick(rec, ["name"])),
    namespace: text(pick(rec, ["namespace"])),
    ready: readyText(pick(rec, ["ready", "ready_text", "readyReplicas", "status"])),
    upToDate: text(pick(rec, ["up_to_date", "upToDate", "updated"])),
    available: text(pick(rec, ["available", "availableReplicas"])),
    age: text(pick(rec, ["age", "created"])),
  };
}

export function parseWorkloads(value: unknown): Workload[] {
  if (Array.isArray(value)) return value.map((item) => parseWorkload(item, text(asRecord(item).kind, "Workload")));
  const rec = asRecord(value);
  const groups: Array<[string, string]> = [
    ["deployments", "Deployment"],
    ["statefulsets", "StatefulSet"],
    ["daemonsets", "DaemonSet"],
    ["jobs", "Job"],
    ["cronjobs", "CronJob"],
  ];
  const rows: Workload[] = [];
  for (const [key, kind] of groups) {
    for (const item of asArray(rec[key])) rows.push(parseWorkload(item, kind));
  }
  if (rows.length === 0) {
    for (const item of asArray(rec.items ?? rec.workloads)) {
      rows.push(parseWorkload(item, text(asRecord(item).kind, "Workload")));
    }
  }
  return rows.filter((row) => row.name);
}

export function parsePod(value: unknown): Pod {
  const rec = asRecord(value);
  return {
    name: text(pick(rec, ["name"])),
    namespace: text(pick(rec, ["namespace"])),
    phase: text(pick(rec, ["status", "phase"]), "Unknown"),
    ready: readyText(pick(rec, ["ready_text", "readyText", "ready", "readyContainers"])),
    restarts: num(pick(rec, ["restarts", "restartCount", "restart_count"])),
    age: text(pick(rec, ["age", "created"])),
    node: text(pick(rec, ["node", "nodeName", "node_name"])),
    cpu: cpuText(rec),
    memory: memText(rec),
  };
}

export function parsePods(value: unknown): Pod[] {
  return asArray(value).map(parsePod).filter((pod) => pod.name);
}

function parseContainer(value: unknown): ContainerInfo {
  const rec = asRecord(value);
  return {
    name: text(pick(rec, ["name"])),
    image: text(pick(rec, ["image"])),
    ready: readyText(pick(rec, ["ready"])),
    restarts: num(pick(rec, ["restarts", "restartCount"])),
    state: text(pick(rec, ["state", "status", "phase"])),
  };
}

function parseCondition(value: unknown): ConditionInfo {
  const rec = asRecord(value);
  return {
    type: text(pick(rec, ["type"])),
    status: text(pick(rec, ["status"])),
    reason: text(pick(rec, ["reason"])),
  };
}

export function parsePodDetail(value: unknown): PodDetail {
  const rec = asRecord(value);
  const pod = parsePod(value);
  return {
    ...pod,
    containers: asArray(rec.containers).map(parseContainer),
    conditions: asArray(rec.conditions).map(parseCondition),
    restarts: pod.restarts || asArray(rec.containers).reduce<number>((sum, item) => sum + num(asRecord(item).restarts ?? asRecord(item).restartCount), 0),
  };
}

function parseMetric(value: unknown): MetricRow {
  const rec = asRecord(value);
  return {
    name: text(pick(rec, ["name", "pod", "node"])),
    namespace: text(pick(rec, ["namespace"])),
    cpu: cpuText(rec),
    memory: memText(rec),
    fs: fsText(rec),
  };
}

export function parseMetrics(value: unknown): Metrics {
  const rec = asRecord(value);
  const available = rec.available === true;
  return {
    available,
    source: text(pick(rec, ["source"]), available ? "unknown" : "none"),
    pods: asArray(rec.pods).map(parseMetric),
    nodes: asArray(rec.nodes).map(parseMetric),
    message: text(pick(rec, ["reason", "message", "error"])),
  };
}

export function parseEvents(value: unknown): EventInfo[] {
  return asArray(value).map(parseEvent);
}

function flag(value: unknown): boolean {
  if (value === true) return true;
  const raw = text(value).toLowerCase();
  return raw === "true" || raw === "ready" || raw === "healthy" || raw === "ok";
}

function parseClusterRow(value: unknown): ClusterRow {
  const rec = asRecord(value);
  const error = text(pick(rec, ["error", "message", "reason"]));
  const reachableRaw = pick(rec, ["reachable", "ok"]);
  const healthyRaw = pick(rec, ["healthy", "ready"]);
  const reachable = reachableRaw === undefined ? !error : flag(reachableRaw);
  return {
    name: text(pick(rec, ["name", "context", "cluster"])),
    reachable,
    healthy: healthyRaw === undefined ? reachable && !error : flag(healthyRaw),
    nodes: num(pick(rec, ["nodes", "nodeCount", "node_count"])),
    nodesReady: num(pick(rec, ["nodesReady", "nodes_ready", "readyNodes", "ready_nodes"])),
    pods: num(pick(rec, ["pods", "podCount", "pod_count"])),
    podsRunning: num(pick(rec, ["podsRunning", "pods_running", "runningPods", "running_pods"])),
    error,
  };
}

export function parseClusters(value: unknown, source: ClustersReport["source"]): ClustersReport | null {
  if (value === null || typeof value !== "object") return null;
  const rec = asRecord(value);
  const rows = Array.isArray(value) ? value : Array.isArray(rec.clusters) ? rec.clusters : null;
  if (!rows) return null;
  return {
    current: text(pick(rec, ["current", "context"])),
    clusters: rows.map(parseClusterRow).filter((row) => row.name),
    source,
  };
}

export function parseContexts(value: unknown): { current: string; contexts: string[] } {
  const rec = asRecord(value);
  const raw = Array.isArray(value) ? value : asArray(rec.contexts ?? rec.items);
  const contexts = raw
    .map((item) => (typeof item === "string" ? item : text(pick(asRecord(item), ["name", "context", "cluster"]))))
    .filter(Boolean);
  return {
    current: text(pick(rec, ["current", "context"])),
    contexts,
  };
}
