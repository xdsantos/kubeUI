export type SourceMode = "live" | "mock" | "down";

export type Session = {
  token: string;
  context: string;
  namespace: string;
  mock: boolean;
};

export type Namespace = { name: string };

export type NodeInfo = {
  name: string;
  ready: boolean;
  cpu: string;
  memory: string;
};

export type EventInfo = {
  type: string;
  reason: string;
  message: string;
  namespace: string;
  age: string;
  object: string;
};

export type Overview = {
  context: string;
  nodes: NodeInfo[];
  namespaceCount: number;
  podsTotal: number;
  podsRunning: number;
  podsPending: number;
  podsFailed: number;
  deployments: number;
  statefulsets: number;
  daemonsets: number;
  jobs: number;
  cronjobs: number;
  warnings: EventInfo[];
};

export type Workload = {
  kind: string;
  name: string;
  namespace: string;
  ready: string;
  upToDate: string;
  available: string;
  age: string;
};

export type Pod = {
  name: string;
  namespace: string;
  phase: string;
  ready: string;
  restarts: number;
  age: string;
  node: string;
  cpu: string;
  memory: string;
};

export type ContainerInfo = {
  name: string;
  image: string;
  ready: string;
  restarts: number;
  state: string;
};

export type ConditionInfo = {
  type: string;
  status: string;
  reason: string;
};

export type PodDetail = Pod & {
  containers: ContainerInfo[];
  conditions: ConditionInfo[];
};

export type MetricRow = {
  name: string;
  namespace: string;
  cpu: string;
  memory: string;
  fs: string;
};

export type Metrics = {
  available: boolean;
  source: string;
  pods: MetricRow[];
  nodes: MetricRow[];
  message: string;
};

export type ClusterRow = {
  name: string;
  reachable: boolean;
  healthy: boolean;
  nodes: number;
  nodesReady: number;
  pods: number;
  podsRunning: number;
  error: string;
};

export type ClustersReport = {
  current: string;
  clusters: ClusterRow[];
  source: "live" | "fallback" | "mock";
};

export type Route =
  | { cluster: string; screen: "overview" }
  | { cluster: string; screen: "workloads" }
  | { cluster: string; screen: "pods" }
  | { cluster: string; screen: "pod"; namespace: string; name: string }
  | { cluster: string; screen: "metrics" };
