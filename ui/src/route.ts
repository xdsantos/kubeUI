import type { Route } from "./types.ts";

export function parseRoute(hash: string): Route {
  const clean = hash.replace(/^#/, "") || "/overview";
  const pod = clean.match(/^\/pods\/([^/]+)\/([^/]+)$/);
  if (pod) return { screen: "pod", namespace: decodeURIComponent(pod[1]), name: decodeURIComponent(pod[2]) };
  if (clean.startsWith("/workloads")) return { screen: "workloads" };
  if (clean.startsWith("/pods")) return { screen: "pods" };
  if (clean.startsWith("/metrics")) return { screen: "metrics" };
  return { screen: "overview" };
}

export function routeHash(route: Route): string {
  if (route.screen === "pod") return `#/pods/${encodeURIComponent(route.namespace)}/${encodeURIComponent(route.name)}`;
  return `#/${route.screen}`;
}
