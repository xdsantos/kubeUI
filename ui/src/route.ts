import type { Route } from "./types.ts";

const SCREENS = new Set(["overview", "workloads", "pods", "metrics"]);

export function parseRoute(hash: string): Route {
  const clean = hash.replace(/^#/, "") || "/";
  const clusteredPod = clean.match(/^\/c\/([^/]+)\/pods\/([^/]+)\/([^/]+)$/);
  if (clusteredPod) {
    return {
      cluster: decodeURIComponent(clusteredPod[1]),
      screen: "pod",
      namespace: decodeURIComponent(clusteredPod[2]),
      name: decodeURIComponent(clusteredPod[3]),
    };
  }
  const clustered = clean.match(/^\/c\/([^/]+)\/([^/]+)$/);
  if (clustered && SCREENS.has(clustered[2])) {
    const cluster = decodeURIComponent(clustered[1]);
    if (clustered[2] === "workloads") return { cluster, screen: "workloads" };
    if (clustered[2] === "pods") return { cluster, screen: "pods" };
    if (clustered[2] === "metrics") return { cluster, screen: "metrics" };
    return { cluster, screen: "overview" };
  }
  const legacyPod = clean.match(/^\/pods\/([^/]+)\/([^/]+)$/);
  if (legacyPod) {
    return {
      cluster: "",
      screen: "pod",
      namespace: decodeURIComponent(legacyPod[1]),
      name: decodeURIComponent(legacyPod[2]),
    };
  }
  if (clean.startsWith("/workloads")) return { cluster: "", screen: "workloads" };
  if (clean.startsWith("/pods")) return { cluster: "", screen: "pods" };
  if (clean.startsWith("/metrics")) return { cluster: "", screen: "metrics" };
  return { cluster: "", screen: "overview" };
}

export function routeHash(route: Route): string {
  const cluster = encodeURIComponent(route.cluster);
  if (route.screen === "pod") {
    return `#/c/${cluster}/pods/${encodeURIComponent(route.namespace)}/${encodeURIComponent(route.name)}`;
  }
  return `#/c/${cluster}/${route.screen}`;
}

export function withCluster(route: Route, cluster: string): Route {
  if (route.screen === "pod") return { ...route, cluster };
  return { cluster, screen: route.screen };
}
