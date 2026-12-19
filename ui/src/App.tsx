import { For, Show, createEffect, createMemo, createSignal, onCleanup, onMount } from "solid-js";
import {
  apiMode,
  fetchClusters,
  fetchEvents,
  fetchLogs,
  fetchMetrics,
  fetchNamespaces,
  fetchOverview,
  fetchPod,
  fetchPods,
  fetchWorkloads,
  followLogs,
  getSelectedContext,
  loadSession,
  ping,
  setSelectedContext,
  watchStream,
} from "./api.ts";
import { parseRoute, routeHash, withCluster } from "./route.ts";
import type {
  ClusterRow,
  ClustersReport,
  EventInfo,
  Metrics,
  Namespace,
  Overview,
  Pod,
  PodDetail,
  Route,
  SourceMode,
  Workload,
} from "./types.ts";

const SCREENS: Array<{ id: Exclude<Route["screen"], "pod">; label: string; key: string }> = [
  { id: "overview", label: "overview", key: "1" },
  { id: "workloads", label: "workloads", key: "2" },
  { id: "pods", label: "pods", key: "3" },
  { id: "metrics", label: "metrics", key: "5" },
];

function phaseClass(phase: string): string {
  const value = phase.toLowerCase();
  if (value === "running" || value === "succeeded" || value === "ready" || value === "true") return "ok";
  if (value === "pending" || value === "containercreating") return "warn";
  if (value === "failed" || value === "crashloopbackoff" || value === "error") return "bad";
  return "";
}

function clusterOf(route: Route, fallback: string): string {
  return route.cluster || fallback;
}

function isNodesPermissionError(message: string): boolean {
  const text = message.toLowerCase();
  if (!text) return false;
  const nodes = text.includes("node");
  const denied = text.includes("forbidden") || text.includes("cannot list") || text.includes("permission");
  return nodes && denied;
}

function clusterReadable(row: ClusterRow | undefined): boolean {
  if (!row) return true;
  if (row.reachable) return true;
  return isNodesPermissionError(row.error);
}

function warningId(cluster: string, message: string): string {
  return `${cluster}::${message}`;
}

function readDismissedWarnings(): string[] {
  try {
    const raw = sessionStorage.getItem("kubeui.dismissedWarnings");
    const parsed = raw ? (JSON.parse(raw) as unknown) : [];
    return Array.isArray(parsed) ? parsed.filter((item) => typeof item === "string") : [];
  } catch {
    return [];
  }
}

function emptyOverview(context: string): Overview {
  return {
    context,
    nodes: [],
    namespaceCount: 0,
    podsTotal: 0,
    podsRunning: 0,
    podsPending: 0,
    podsFailed: 0,
    deployments: 0,
    statefulsets: 0,
    daemonsets: 0,
    jobs: 0,
    cronjobs: 0,
    warnings: [],
  };
}

export default function App() {
  const [route, setRoute] = createSignal<Route>(parseRoute(location.hash));
  const storedNs = sessionStorage.getItem("kubeui.ns");
  const [namespace, setNamespace] = createSignal(storedNs ?? "");
  const [nsLocked, setNsLocked] = createSignal(storedNs !== null);
  const [namespaces, setNamespaces] = createSignal<Namespace[]>([]);
  const [mode, setMode] = createSignal<SourceMode>("down");
  const [context, setContext] = createSignal(getSelectedContext());
  const [clusters, setClusters] = createSignal<ClustersReport | null>(null);
  const [expanded, setExpanded] = createSignal<Record<string, boolean>>({});
  const [error, setError] = createSignal("");
  const [nodesWarning, setNodesWarning] = createSignal("");
  const [dismissedWarnings, setDismissedWarnings] = createSignal<string[]>(readDismissedWarnings());
  const [filter, setFilter] = createSignal("");
  const [cursor, setCursor] = createSignal(0);
  const [help, setHelp] = createSignal(false);
  const [picker, setPicker] = createSignal(false);
  const [nsFilter, setNsFilter] = createSignal("");
  const [overview, setOverview] = createSignal<Overview | null>(null);
  const [workloads, setWorkloads] = createSignal<Workload[]>([]);
  const [pods, setPods] = createSignal<Pod[]>([]);
  const [events, setEvents] = createSignal<EventInfo[]>([]);
  const [detail, setDetail] = createSignal<PodDetail | null>(null);
  const [metrics, setMetrics] = createSignal<Metrics | null>(null);
  const [logs, setLogs] = createSignal("");
  const [container, setContainer] = createSignal("");
  const [previous, setPrevious] = createSignal(false);
  const [follow, setFollow] = createSignal(true);

  const go = (next: Route) => {
    const cluster = clusterOf(next, context() || clusters()?.current || "");
    const resolved = cluster ? withCluster(next, cluster) : next;
    if (resolved.cluster) {
      setSelectedContext(resolved.cluster);
      setContext(resolved.cluster);
    }
    setRoute(resolved);
    setCursor(0);
    location.hash = routeHash(resolved);
  };

  const visiblePods = createMemo(() => {
    const q = filter().trim().toLowerCase();
    return pods().filter((pod) => !q || `${pod.name} ${pod.namespace} ${pod.node} ${pod.phase} ${pod.ready} ${pod.restarts}`.toLowerCase().includes(q));
  });

  const visibleWorkloads = createMemo(() => {
    const q = filter().trim().toLowerCase();
    return workloads().filter((row) => !q || `${row.kind} ${row.name} ${row.namespace} ${row.ready}`.toLowerCase().includes(q));
  });

  const clusterRows = createMemo(() => clusters()?.clusters ?? []);

  const isExpanded = (name: string) => {
    const map = expanded();
    if (name in map) return map[name];
    return name === (route().cluster || clusters()?.current);
  };

  const toggleCluster = (name: string) => {
    setExpanded((map) => ({ ...map, [name]: !isExpanded(name) }));
  };

  const openScreen = (cluster: string, screen: Exclude<Route["screen"], "pod">) => {
    setExpanded((map) => ({ ...map, [cluster]: true }));
    go({ cluster, screen });
  };

  const showNodesWarning = (cluster: string, message: string) => {
    if (!message || dismissedWarnings().includes(warningId(cluster, message))) {
      setNodesWarning("");
      return;
    }
    setNodesWarning(message);
  };

  const dismissNodesWarning = () => {
    const message = nodesWarning();
    const cluster = context();
    if (message && cluster) {
      const next = [...new Set([...dismissedWarnings(), warningId(cluster, message)])];
      setDismissedWarnings(next);
      sessionStorage.setItem("kubeui.dismissedWarnings", JSON.stringify(next));
    }
    setNodesWarning("");
  };

  let refreshSeq = 0;

  async function refresh() {
    const seq = ++refreshSeq;
    setError("");
    try {
      const session = await loadSession();
      if (seq !== refreshSeq) return;
      setMode(apiMode());
      const report = await fetchClusters();
      if (seq !== refreshSeq) return;
      setClusters(report);
      const current = route();
      const selected = current.cluster || report.current || session.context;
      if (!current.cluster && selected) {
        go(withCluster(current, selected));
        return;
      }
      if (selected) {
        setSelectedContext(selected);
        setContext(selected);
      }
      const row = report.clusters.find((item) => item.name === selected);
      if (row && !clusterReadable(row)) {
        setOverview(null);
        setWorkloads([]);
        setPods([]);
        setEvents([]);
        setDetail(null);
        setMetrics(null);
        setNodesWarning("");
        setError(row.error || `${selected} is unreachable`);
        setMode(apiMode());
        return;
      }
      if (row?.error && (isNodesPermissionError(row.error) || row.reachable)) {
        showNodesWarning(selected, row.error);
      } else {
        setNodesWarning("");
      }
      if (!nsLocked() && session.namespace) {
        setNamespace(session.namespace);
        setNsLocked(true);
      }
      const nextNamespaces = await fetchNamespaces();
      if (seq !== refreshSeq) return;
      setNamespaces(nextNamespaces);
      const ns = namespace();
      if (ns && !nextNamespaces.some((item) => item.name === ns)) {
        setNamespace("");
        setNsLocked(false);
        sessionStorage.removeItem("kubeui.ns");
      }
      if (current.screen === "overview") {
        try {
          const nextOverview = await fetchOverview();
          if (seq !== refreshSeq) return;
          setOverview(nextOverview);
        } catch (err) {
          if (seq !== refreshSeq) return;
          const message = err instanceof Error ? err.message : "overview failed";
          if (!isNodesPermissionError(message)) throw err;
          const currentOverview = overview();
          setOverview({
            ...(currentOverview ?? emptyOverview(selected)),
            context: selected,
            nodes: [],
            namespaceCount: namespaces().length || currentOverview?.namespaceCount || 0,
          });
          showNodesWarning(selected, message);
        }
        const nextEvents = await fetchEvents(ns);
        if (seq !== refreshSeq) return;
        setEvents(nextEvents);
      } else if (current.screen === "workloads") {
        const rows = await fetchWorkloads(ns);
        if (seq !== refreshSeq) return;
        setWorkloads(rows);
      } else if (current.screen === "pods") {
        const rows = await fetchPods(ns);
        if (seq !== refreshSeq) return;
        setPods(rows);
      } else if (current.screen === "pod") {
        const pod = await fetchPod(current.namespace, current.name);
        if (seq !== refreshSeq) return;
        setDetail(pod);
        if (!container() && pod.containers[0]) setContainer(pod.containers[0].name);
        if (!follow() || previous()) setLogs(await fetchLogs(current.namespace, current.name, container(), previous()));
        else if (!logs()) setLogs(await fetchLogs(current.namespace, current.name, container() || pod.containers[0]?.name || "", false));
      } else if (current.screen === "metrics") {
        const nextMetrics = await fetchMetrics();
        if (seq !== refreshSeq) return;
        setMetrics(nextMetrics);
      }
      if (seq !== refreshSeq) return;
      setMode(apiMode());
    } catch (err) {
      if (seq !== refreshSeq) return;
      setMode(await ping());
      if (seq !== refreshSeq) return;
      setError(err instanceof Error ? err.message : "request failed");
    }
  }

  onMount(() => {
    const onHash = () => setRoute(parseRoute(location.hash));
    window.addEventListener("hashchange", onHash);
    void refresh();
    const poll = window.setInterval(() => {
      void refresh();
    }, 8000);
    onCleanup(() => {
      window.removeEventListener("hashchange", onHash);
      window.clearInterval(poll);
    });
  });

  createEffect(() => {
    route();
    namespace();
    void refresh();
  });

  createEffect(() => {
    context();
    const stopStream = watchStream(() => {
      void refresh();
    });
    onCleanup(() => stopStream());
  });

  createEffect(() => {
    const current = route();
    const live = follow();
    const prev = previous();
    const ctr = container();
    if (current.screen !== "pod") return;
    if (!ctr) return;
    let stopped = false;
    void fetchLogs(current.namespace, current.name, ctr, prev)
      .then((text) => {
        if (!stopped) setLogs(text);
      })
      .catch((err: unknown) => {
        if (!stopped) setLogs(err instanceof Error ? err.message : "logs failed");
      });
    if (!live || prev) {
      onCleanup(() => {
        stopped = true;
      });
      return;
    }
    const stop = followLogs(current.namespace, current.name, ctr, (line) => {
      if (!stopped) setLogs((text) => (text ? `${text}\n${line}` : line));
    });
    onCleanup(() => {
      stopped = true;
      stop();
    });
  });

  onMount(() => {
    const onKey = (event: KeyboardEvent) => {
      const target = event.target as HTMLElement | null;
      const typing = target && (target.tagName === "INPUT" || target.tagName === "SELECT" || target.tagName === "TEXTAREA");
      if (event.key === "Escape") {
        if (help()) setHelp(false);
        else if (picker()) setPicker(false);
        else if (route().screen === "pod") go({ cluster: route().cluster, screen: "pods" });
        return;
      }
      if (typing) return;
      if (event.key === "?" || (event.shiftKey && event.key === "/")) {
        setHelp((v) => !v);
        return;
      }
      if (event.key === "n") {
        event.preventDefault();
        setNsFilter("");
        setPicker(true);
        return;
      }
      if (event.key === "/") {
        event.preventDefault();
        document.getElementById("filter")?.focus();
        return;
      }
      if (event.key === "r") {
        void refresh();
        return;
      }
      const cluster = clusterOf(route(), context());
      if (event.key === "1") go({ cluster, screen: "overview" });
      if (event.key === "2") go({ cluster, screen: "workloads" });
      if (event.key === "3") go({ cluster, screen: "pods" });
      if (event.key === "5") go({ cluster, screen: "metrics" });
      const rows = route().screen === "workloads" ? visibleWorkloads() : visiblePods();
      if (event.key === "j" || event.key === "ArrowDown") {
        event.preventDefault();
        setCursor((i) => Math.min(rows.length - 1, i + 1));
      }
      if (event.key === "k" || event.key === "ArrowUp") {
        event.preventDefault();
        setCursor((i) => Math.max(0, i - 1));
      }
      if (event.key === "Enter" && route().screen === "pods") {
        const pod = visiblePods()[cursor()];
        if (pod) go({ cluster: route().cluster, screen: "pod", namespace: pod.namespace, name: pod.name });
      }
    };
    window.addEventListener("keydown", onKey);
    onCleanup(() => window.removeEventListener("keydown", onKey));
  });

  const visibleNamespaces = createMemo(() => {
    const q = nsFilter().trim().toLowerCase();
    return namespaces().filter((item) => !q || item.name.toLowerCase().includes(q));
  });

  const openPicker = () => {
    setNsFilter("");
    setPicker(true);
  };

  const chooseNs = (name: string) => {
    setNamespace(name);
    setNsLocked(true);
    sessionStorage.setItem("kubeui.ns", name);
    setPicker(false);
    setNsFilter("");
    setCursor(0);
  };

  createEffect(() => {
    if (!picker()) return;
    queueMicrotask(() => document.getElementById("ns-filter")?.focus());
  });

  return (
    <div class="app">
      <header class="top">
        <span class="brand">kubeUI</span>
        <span class="muted">{context() || "no context"}</span>
        <span class="grow" />
        <button type="button" onClick={() => openPicker()}>
          ns:{namespace() || "all"}
        </button>
        <span class={mode() === "live" ? "ok" : mode() === "mock" ? "warn" : "bad"}>{mode()}</span>
      </header>

      <div class="shell">
        <nav class="side">
          <For each={clusterRows()} fallback={<div class="empty">waiting for clusters</div>}>
            {(cluster) => (
              <ClusterGroup
                cluster={cluster}
                expanded={isExpanded(cluster.name)}
                route={route()}
                onToggle={() => toggleCluster(cluster.name)}
                onOpen={(screen) => openScreen(cluster.name, screen)}
              />
            )}
          </For>
        </nav>

        <main class="main">
          <Show when={mode() === "mock"}>
            <div class="banner mock">Vite mock is on because the live API did not answer. These numbers are not the cluster.</div>
          </Show>
          <Show when={mode() === "down"}>
            <div class="banner down">API is down. Start the local server, then press r.</div>
          </Show>
          <Show when={error()}>
            <div class="banner down">{error()}</div>
          </Show>
          <Show when={nodesWarning()}>
            <div class="banner warn">
              <span>{nodesWarning()}</span>
              <button type="button" class="banner-close" onClick={() => dismissNodesWarning()} aria-label="close warning">
                close
              </button>
            </div>
          </Show>
          <Show when={clusters()?.source === "fallback"}>
            <div class="banner fallback">Live /api/clusters is not ready. The sidebar uses the live context list.</div>
          </Show>

          <Show when={route().screen === "overview"}>
            <OverviewView overview={overview()} events={events()} />
          </Show>
          <Show when={route().screen === "workloads"}>
            <div class="toolbar">
              <input id="filter" value={filter()} placeholder="filter /" onInput={(e) => setFilter(e.currentTarget.value)} />
              <span class="muted">{visibleWorkloads().length}{filter().trim() ? ` of ${workloads().length}` : ""}</span>
            </div>
            <WorkloadTable
              rows={visibleWorkloads()}
              cursor={cursor()}
              empty={filter().trim() ? "no matching workloads" : workloads().length === 0 ? "no workloads" : "waiting for workloads"}
            />
          </Show>
          <Show when={route().screen === "pods"}>
            <div class="toolbar">
              <input id="filter" value={filter()} placeholder="filter /" onInput={(e) => setFilter(e.currentTarget.value)} />
              <span class="muted">{visiblePods().length}{filter().trim() ? ` of ${pods().length}` : ""}</span>
            </div>
            <PodTable
              rows={visiblePods()}
              cursor={cursor()}
              empty={filter().trim() ? "no matching pods" : "no pods"}
              onOpen={(pod) => go({ cluster: route().cluster, screen: "pod", namespace: pod.namespace, name: pod.name })}
            />
          </Show>
          <Show when={route().screen === "pod"}>
            <PodView
              detail={detail()}
              logs={logs()}
              container={container()}
              previous={previous()}
              follow={follow()}
              onContainer={setContainer}
              onPrevious={setPrevious}
              onFollow={setFollow}
            />
          </Show>
          <Show when={route().screen === "metrics"}>
            <MetricsView metrics={metrics()} />
          </Show>
        </main>
      </div>

      <footer class="status">
        <span>j/k move</span>
        <span>enter open</span>
        <span>n namespace</span>
        <span>/ filter</span>
        <span>r refresh</span>
        <span>? help</span>
        <span class="grow" />
        <span>read-only</span>
      </footer>

      <Show when={picker()}>
        <div class="overlay" onClick={() => setPicker(false)}>
          <div class="picker" onClick={(e) => e.stopPropagation()}>
            <h2>namespace</h2>
            <input
              id="ns-filter"
              value={nsFilter()}
              placeholder="filter namespaces"
              onInput={(e) => setNsFilter(e.currentTarget.value)}
            />
            <button type="button" class={!namespace() ? "active" : ""} onClick={() => chooseNs("")}>
              all
            </button>
            <div class="picker-list">
              <For each={visibleNamespaces()} fallback={<div class="empty">no matching namespaces</div>}>
                {(item) => (
                  <button type="button" class={namespace() === item.name ? "active" : ""} onClick={() => chooseNs(item.name)}>
                    {item.name}
                  </button>
                )}
              </For>
            </div>
          </div>
        </div>
      </Show>

      <Show when={help()}>
        <div class="overlay" onClick={() => setHelp(false)}>
          <div class="help" onClick={(e) => e.stopPropagation()}>
            <h2>keys</h2>
            <p>1 overview · 2 workloads · 3 pods · 5 metrics</p>
            <p>j/k or arrows move · enter opens a pod · esc back</p>
            <p>n namespace · / filter · r refresh · ? close</p>
          </div>
        </div>
      </Show>
    </div>
  );
}

function ClusterGroup(props: {
  cluster: ClusterRow;
  expanded: boolean;
  route: Route;
  onToggle: () => void;
  onOpen: (screen: Exclude<Route["screen"], "pod">) => void;
}) {
  const active = (screen: Exclude<Route["screen"], "pod">) =>
    props.route.cluster === props.cluster.name && (props.route.screen === screen || (screen === "pods" && props.route.screen === "pod"));
  return (
    <div class="cluster-group">
      <button
        type="button"
        class={`cluster-name ${clusterReadable(props.cluster) ? "" : "dead"}`}
        title={props.cluster.error || props.cluster.name}
        onClick={() => props.onToggle()}
      >
        <span>{props.cluster.name}</span>
        <span>{props.expanded ? "▾" : "▸"}</span>
      </button>
      <Show when={props.expanded}>
        <For each={SCREENS}>
          {(item) => (
            <button
              type="button"
              class={`nav-item child ${active(item.id) ? "active" : ""}`}
              onClick={() => props.onOpen(item.id)}
            >
              <span>{item.label}</span>
              <kbd>{item.key}</kbd>
            </button>
          )}
        </For>
      </Show>
    </div>
  );
}

function OverviewView(props: { overview: Overview | null; events: EventInfo[] }) {
  return (
    <Show when={props.overview} fallback={<div class="empty">waiting for overview</div>}>
      {(data) => (
        <>
          <section class="panel">
            <h2>cluster</h2>
            <div class="stats">
              <div class="stat"><span class="muted">nodes</span><b>{data().nodes.length}</b></div>
              <div class="stat"><span class="muted">namespaces</span><b>{data().namespaceCount}</b></div>
              <div class="stat"><span class="muted">pods</span><b>{data().podsTotal}</b></div>
              <div class="stat"><span class="muted">running</span><b>{data().podsRunning}</b></div>
              <div class="stat"><span class="muted">deploy</span><b>{data().deployments}</b></div>
              <div class="stat"><span class="muted">daemon</span><b>{data().daemonsets}</b></div>
            </div>
          </section>
          <div class="split">
            <section class="panel">
              <h3>nodes</h3>
              <table>
                <thead><tr><th>name</th><th>ready</th><th>cpu</th><th>memory</th></tr></thead>
                <tbody>
                  <For each={data().nodes} fallback={<tr><td colspan="4" class="empty">no nodes</td></tr>}>
                    {(node) => (
                      <tr>
                        <td>{node.name}</td>
                        <td class={node.ready ? "ok" : "bad"}>{node.ready ? "Ready" : "NotReady"}</td>
                        <td>{node.cpu || "—"}</td>
                        <td>{node.memory || "—"}</td>
                      </tr>
                    )}
                  </For>
                </tbody>
              </table>
            </section>
            <section class="panel">
              <h3>warnings</h3>
              <table>
                <thead><tr><th>reason</th><th>object</th><th>message</th></tr></thead>
                <tbody>
                  <For each={[...data().warnings, ...props.events.filter((e) => e.type === "Warning")]} fallback={<tr><td colspan="3" class="empty">no warnings</td></tr>}>
                    {(event) => (
                      <tr>
                        <td class="warn">{event.reason}</td>
                        <td>{event.object || event.namespace}</td>
                        <td>{event.message}</td>
                      </tr>
                    )}
                  </For>
                </tbody>
              </table>
            </section>
          </div>
        </>
      )}
    </Show>
  );
}

function WorkloadTable(props: { rows: Workload[]; cursor: number; empty: string }) {
  return (
    <section class="panel">
      <h2>workloads</h2>
      <table>
        <thead>
          <tr><th>kind</th><th>name</th><th>ns</th><th>ready</th><th>up-to-date</th><th>available</th><th>age</th></tr>
        </thead>
        <tbody>
          <For each={props.rows} fallback={<tr><td colspan="7" class="empty">{props.empty}</td></tr>}>
            {(row, index) => (
              <tr class={index() === props.cursor ? "cursor selected" : ""}>
                <td>{row.kind}</td>
                <td>{row.name}</td>
                <td>{row.namespace}</td>
                <td>{row.ready}</td>
                <td>{row.upToDate || "—"}</td>
                <td>{row.available || "—"}</td>
                <td>{row.age || "—"}</td>
              </tr>
            )}
          </For>
        </tbody>
      </table>
    </section>
  );
}

function PodTable(props: { rows: Pod[]; cursor: number; empty: string; onOpen: (pod: Pod) => void }) {
  return (
    <section class="panel">
      <h2>pods</h2>
      <table>
        <thead>
          <tr><th>name</th><th>ns</th><th>status</th><th>ready</th><th>restarts</th><th>age</th><th>node</th><th>cpu</th><th>mem</th></tr>
        </thead>
        <tbody>
          <For each={props.rows} fallback={<tr><td colspan="9" class="empty">{props.empty}</td></tr>}>
            {(pod, index) => (
              <tr class={index() === props.cursor ? "cursor selected" : ""} onClick={() => props.onOpen(pod)}>
                <td>{pod.name}</td>
                <td>{pod.namespace}</td>
                <td class={phaseClass(pod.phase)}>{pod.phase}</td>
                <td>{pod.ready}</td>
                <td class={pod.restarts > 0 ? "warn" : ""}>{pod.restarts}</td>
                <td>{pod.age || "—"}</td>
                <td>{pod.node || "—"}</td>
                <td>{pod.cpu || "—"}</td>
                <td>{pod.memory || "—"}</td>
              </tr>
            )}
          </For>
        </tbody>
      </table>
    </section>
  );
}

function PodView(props: {
  detail: PodDetail | null;
  logs: string;
  container: string;
  previous: boolean;
  follow: boolean;
  onContainer: (value: string) => void;
  onPrevious: (value: boolean) => void;
  onFollow: (value: boolean) => void;
}) {
  return (
    <Show when={props.detail} fallback={<div class="empty">waiting for pod</div>}>
      {(pod) => (
        <div class="split">
          <section class="panel">
            <h2>{pod().namespace}/{pod().name}</h2>
            <div class="kv">
              <div class="muted">status</div><div class={phaseClass(pod().phase)}>{pod().phase}</div>
              <div class="muted">ready</div><div>{pod().ready}</div>
              <div class="muted">restarts</div><div>{pod().restarts}</div>
              <div class="muted">age</div><div>{pod().age || "—"}</div>
              <div class="muted">node</div><div>{pod().node || "—"}</div>
              <div class="muted">cpu</div><div>{pod().cpu || "—"}</div>
              <div class="muted">memory</div><div>{pod().memory || "—"}</div>
            </div>
            <h3>containers</h3>
            <table>
              <thead><tr><th>name</th><th>ready</th><th>restarts</th><th>state</th></tr></thead>
              <tbody>
                <For each={pod().containers} fallback={<tr><td colspan="4" class="empty">no containers</td></tr>}>
                  {(ctr) => (
                    <tr>
                      <td>{ctr.name}</td>
                      <td>{ctr.ready}</td>
                      <td>{ctr.restarts}</td>
                      <td>{ctr.state}</td>
                    </tr>
                  )}
                </For>
              </tbody>
            </table>
            <h3>conditions</h3>
            <table>
              <thead><tr><th>type</th><th>status</th><th>reason</th></tr></thead>
              <tbody>
                <For each={pod().conditions} fallback={<tr><td colspan="3" class="empty">no conditions</td></tr>}>
                  {(cond) => (
                    <tr>
                      <td>{cond.type}</td>
                      <td>{cond.status}</td>
                      <td>{cond.reason || "—"}</td>
                    </tr>
                  )}
                </For>
              </tbody>
            </table>
          </section>
          <section class="panel">
            <h2>logs</h2>
            <div class="toolbar" style={{ padding: "6px 8px", margin: "0" }}>
              <select value={props.container} onChange={(e) => props.onContainer(e.currentTarget.value)}>
                <For each={pod().containers}>{(ctr) => <option value={ctr.name}>{ctr.name}</option>}</For>
              </select>
              <button type="button" class={props.follow ? "active" : ""} onClick={() => props.onFollow(!props.follow)}>follow</button>
              <button type="button" class={props.previous ? "active" : ""} onClick={() => props.onPrevious(!props.previous)}>previous</button>
            </div>
            <pre class="logs">{props.logs || "waiting for logs"}</pre>
          </section>
        </div>
      )}
    </Show>
  );
}

function MetricsView(props: { metrics: Metrics | null }) {
  return (
    <Show when={props.metrics} fallback={<div class="empty">waiting for metrics</div>}>
      {(data) => (
        <Show
          when={data().available}
          fallback={
            <section class="panel">
              <h2>metrics unavailable</h2>
              <div class="empty">
                Live CPU and memory are not available from this cluster.
                Source: {data().source || "none"}.
                {data().message ? ` ${data().message}` : ""}
              </div>
            </section>
          }
        >
          <section class="panel">
            <h2>nodes · {data().source}</h2>
            <MetricTable rows={data().nodes} />
          </section>
          <section class="panel">
            <h2>pods</h2>
            <MetricTable rows={data().pods} />
          </section>
        </Show>
      )}
    </Show>
  );
}

function MetricTable(props: { rows: Metrics["nodes"] }) {
  return (
    <table>
      <thead><tr><th>name</th><th>ns</th><th>cpu</th><th>memory</th><th>fs</th></tr></thead>
      <tbody>
        <For each={props.rows} fallback={<tr><td colspan="5" class="empty">no rows</td></tr>}>
          {(row) => (
            <tr>
              <td>{row.name}</td>
              <td>{row.namespace || "—"}</td>
              <td>{row.cpu || "—"}</td>
              <td>{row.memory || "—"}</td>
              <td>{row.fs || "—"}</td>
            </tr>
          )}
        </For>
      </tbody>
    </table>
  );
}
