//! JSON shapes returned by the HTTP API. The UI binds to these field names,
//! so do not rename them without updating the UI.

use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------------------
// Session and discovery
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
pub struct Session {
    pub token: String,
    pub context: String,
    pub namespace: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Contexts {
    pub current: String,
    pub contexts: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct NamespaceEntry {
    pub name: String,
}

/// One row of `GET /api/clusters`: every context in the merged kubeconfig.
#[derive(Debug, Clone, Serialize)]
pub struct ClusterEntry {
    pub name: String,
    pub reachable: bool,
    pub healthy: bool,
    pub nodes: usize,
    /// `nodesReady` in the contract.
    #[serde(rename = "nodesReady")]
    pub nodes_ready: usize,
    pub pods: usize,
    /// `podsRunning` in the contract.
    #[serde(rename = "podsRunning")]
    pub pods_running: usize,
    pub error: Option<String>,
}

/// `GET /api/clusters`.
#[derive(Debug, Clone, Serialize)]
pub struct ClusterList {
    pub current: String,
    pub clusters: Vec<ClusterEntry>,
}

// ---------------------------------------------------------------------------
// Overview
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
pub struct Overview {
    pub context: String,
    pub cluster_version: Option<String>,
    /// True when every node is Ready and no critical node condition is set.
    pub healthy: bool,
    pub nodes: Vec<NodeSummary>,
    pub node_count: usize,
    pub nodes_ready: usize,
    pub namespace_count: usize,
    pub pods: PodCounts,
    pub workloads: WorkloadCounts,
    pub warning_events: Vec<EventEntry>,
    pub metrics: MetricsStatus,
    /// One-line warning about a partial read, for example nodes being forbidden.
    /// The snapshot is still usable; the UI shows this next to the cluster.
    pub warning: Option<String>,
    /// RFC3339 time this snapshot was assembled.
    pub sampled_at: String,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct PodCounts {
    pub total: usize,
    pub running: usize,
    pub pending: usize,
    pub succeeded: usize,
    pub failed: usize,
    pub not_ready: usize,
    pub restarting: usize,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct WorkloadCounts {
    pub deployments: usize,
    pub statefulsets: usize,
    pub daemonsets: usize,
    pub jobs: usize,
    pub cronjobs: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct NodeSummary {
    pub name: String,
    pub ready: bool,
    pub conditions: Vec<Condition>,
    pub roles: Vec<String>,
    pub version: Option<String>,
    pub os_image: Option<String>,
    pub arch: Option<String>,
    pub zone: Option<String>,
    pub age: String,
    pub age_seconds: i64,
    pub cpu_capacity_millis: Option<i64>,
    pub cpu_allocatable_millis: Option<i64>,
    pub memory_capacity_bytes: Option<u64>,
    pub memory_allocatable_bytes: Option<u64>,
    pub pod_capacity: Option<u64>,
    pub pod_count: usize,
    /// Live usage when a metrics source answers.
    pub cpu_millis: Option<u64>,
    pub memory_bytes: Option<u64>,
    pub cpu_percent: Option<f64>,
    pub memory_percent: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Condition {
    #[serde(rename = "type")]
    pub type_: String,
    pub status: String,
    pub reason: Option<String>,
    pub message: Option<String>,
    pub last_transition: Option<String>,
}

// ---------------------------------------------------------------------------
// Workloads
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
pub struct Workloads {
    pub namespace: String,
    pub deployments: Vec<WorkloadEntry>,
    pub statefulsets: Vec<WorkloadEntry>,
    pub daemonsets: Vec<WorkloadEntry>,
    pub jobs: Vec<WorkloadEntry>,
    pub cronjobs: Vec<WorkloadEntry>,
}

impl Workloads {
    pub fn total(&self) -> usize {
        self.deployments.len()
            + self.statefulsets.len()
            + self.daemonsets.len()
            + self.jobs.len()
            + self.cronjobs.len()
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct WorkloadEntry {
    pub name: String,
    pub namespace: String,
    /// `Deployment`, `StatefulSet`, `DaemonSet`, `Job`, `CronJob`.
    pub kind: String,
    pub ready: String,
    pub ready_replicas: i64,
    pub desired_replicas: i64,
    pub up_to_date: i64,
    pub available: i64,
    pub age: String,
    pub age_seconds: i64,
    pub images: Vec<String>,
    pub healthy: bool,
    pub schedule: Option<String>,
    pub last_schedule: Option<String>,
}

// ---------------------------------------------------------------------------
// Pods
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
pub struct PodSummary {
    pub name: String,
    pub namespace: String,
    /// Pending, Running, Succeeded, Failed, Unknown.
    pub phase: String,
    /// kubectl-style status: Running, CrashLoopBackOff, ImagePullBackOff, ...
    pub status: String,
    pub ready: bool,
    pub ready_containers: usize,
    pub total_containers: usize,
    pub ready_text: String,
    pub restarts: i32,
    pub age: String,
    pub age_seconds: i64,
    pub node: Option<String>,
    pub pod_ip: Option<String>,
    pub cpu_millis: Option<u64>,
    pub memory_bytes: Option<u64>,
    /// True when the pod is Running with every container ready.
    pub healthy: bool,
    pub created_at: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PodDetail {
    pub name: String,
    pub namespace: String,
    pub phase: String,
    pub status: String,
    pub ready_text: String,
    pub restarts: i32,
    pub age: String,
    pub age_seconds: i64,
    pub created_at: Option<String>,
    pub node: Option<String>,
    pub pod_ip: Option<String>,
    pub host_ip: Option<String>,
    pub qos_class: Option<String>,
    pub service_account: Option<String>,
    pub owner: Option<Owner>,
    pub labels: Vec<KeyValue>,
    pub annotations: Vec<KeyValue>,
    pub conditions: Vec<Condition>,
    pub containers: Vec<ContainerDetail>,
    pub volumes: Vec<VolumeEntry>,
    pub tolerations: usize,
    pub node_selector: Vec<KeyValue>,
    pub cpu_millis: Option<u64>,
    pub memory_bytes: Option<u64>,
    pub recent_events: Vec<EventEntry>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Owner {
    pub kind: String,
    pub name: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct KeyValue {
    pub key: String,
    pub value: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ContainerDetail {
    pub name: String,
    pub image: String,
    pub ready: bool,
    pub restarts: i32,
    /// waiting / running / terminated.
    pub state: String,
    pub state_reason: Option<String>,
    pub state_message: Option<String>,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub exit_code: Option<i32>,
    pub last_terminated_reason: Option<String>,
    pub last_terminated_exit_code: Option<i32>,
    pub last_terminated_at: Option<String>,
    pub cpu_request_millis: Option<i64>,
    pub cpu_limit_millis: Option<i64>,
    pub memory_request_bytes: Option<u64>,
    pub memory_limit_bytes: Option<u64>,
    pub ports: Vec<ContainerPort>,
    pub command: Vec<String>,
    pub args: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ContainerPort {
    pub name: Option<String>,
    pub container_port: i32,
    pub protocol: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct VolumeEntry {
    pub name: String,
    /// `configMap`, `secret`, `pvc`, `emptyDir`, `hostPath`, `projected`, ...
    pub kind: String,
    pub detail: Option<String>,
}

// ---------------------------------------------------------------------------
// Events
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
pub struct EventEntry {
    pub namespace: String,
    #[serde(rename = "type")]
    pub type_: String,
    pub reason: String,
    pub message: String,
    pub object_kind: String,
    pub object_name: String,
    pub count: i32,
    pub first_seen: Option<String>,
    pub last_seen: Option<String>,
    pub age: String,
    pub age_seconds: i64,
    pub source: Option<String>,
}

// ---------------------------------------------------------------------------
// Metrics
// ---------------------------------------------------------------------------

/// Where live numbers came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum MetricsSource {
    /// `metrics.k8s.io` (Metrics Server) was reachable.
    #[serde(rename = "metrics.k8s.io")]
    MetricsApi,
    /// Fell back to `nodes/proxy/stats/summary` on each kubelet.
    KubeletSummary,
    /// Nothing answered.
    None,
}

impl MetricsSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::MetricsApi => "metrics.k8s.io",
            Self::KubeletSummary => "kubelet-summary",
            Self::None => "none",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct MetricsStatus {
    pub available: bool,
    pub source: MetricsSource,
    /// Why metrics are unavailable, when they are.
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct MetricsReport {
    pub available: bool,
    pub source: String,
    pub reason: Option<String>,
    pub pods: Vec<PodUsage>,
    pub nodes: Vec<NodeUsage>,
    pub sampled_at: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct PodUsage {
    pub namespace: String,
    pub name: String,
    pub node: Option<String>,
    pub cpu_millis: u64,
    pub memory_bytes: u64,
    pub cpu_request_millis: Option<i64>,
    pub memory_request_bytes: Option<u64>,
    pub cpu_percent_of_request: Option<f64>,
    pub memory_percent_of_request: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct NodeUsage {
    pub name: String,
    pub cpu_millis: u64,
    pub memory_bytes: u64,
    pub cpu_percent: Option<f64>,
    pub memory_percent: Option<f64>,
    pub fs_used_bytes: Option<u64>,
    pub fs_capacity_bytes: Option<u64>,
    pub fs_percent: Option<f64>,
}

// ---------------------------------------------------------------------------
// Stream
// ---------------------------------------------------------------------------

/// Payload pushed on `/api/stream`.
#[derive(Debug, Clone, Serialize)]
pub struct StreamEvent {
    /// `snapshot` on first connect, then `change`.
    pub event: String,
    /// Monotonic counter so the UI can drop out-of-order frames.
    pub seq: u64,
    pub sampled_at: String,
    pub overview: Overview,
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApiError {
    pub error: String,
    pub detail: String,
}

impl ApiError {
    pub fn new(error: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            error: error.into(),
            detail: detail.into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metrics_source_names_match_contract() {
        assert_eq!(MetricsSource::MetricsApi.as_str(), "metrics.k8s.io");
        assert_eq!(MetricsSource::KubeletSummary.as_str(), "kubelet-summary");
        assert_eq!(MetricsSource::None.as_str(), "none");

        let json = serde_json::to_string(&MetricsStatus {
            available: false,
            source: MetricsSource::None,
            reason: Some("no source".into()),
        })
        .unwrap();
        assert!(json.contains("\"source\":\"none\""), "{json}");

        let json = serde_json::to_string(&MetricsStatus {
            available: true,
            source: MetricsSource::MetricsApi,
            reason: None,
        })
        .unwrap();
        assert!(json.contains("\"source\":\"metrics.k8s.io\""), "{json}");
    }

    #[test]
    fn overview_serializes_expected_keys() {
        let ov = Overview {
            context: "ctx".into(),
            cluster_version: Some("v1.34.2".into()),
            healthy: true,
            nodes: vec![],
            node_count: 0,
            nodes_ready: 0,
            namespace_count: 0,
            pods: PodCounts::default(),
            workloads: WorkloadCounts::default(),
            warning_events: vec![],
            metrics: MetricsStatus {
                available: false,
                source: MetricsSource::None,
                reason: None,
            },
            warning: None,
            sampled_at: "2026-01-01T00:00:00Z".into(),
        };
        let v: serde_json::Value = serde_json::to_value(&ov).unwrap();
        for key in [
            "context",
            "nodes",
            "namespace_count",
            "pods",
            "workloads",
            "warning_events",
            "metrics",
        ] {
            assert!(v.get(key).is_some(), "missing {key}");
        }
        assert!(v["pods"].get("not_ready").is_some());
        assert!(v["workloads"].get("deployments").is_some());
    }
}
