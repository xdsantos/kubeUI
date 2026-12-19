//! Mapping from Kubernetes objects to the API model.
//!
//! Every function here is pure (no network), so the shape of what the UI sees can
//! be tested without a cluster.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use k8s_openapi::api::apps::v1::{DaemonSet, Deployment, StatefulSet};
use k8s_openapi::api::batch::v1::{CronJob, Job};
use k8s_openapi::api::core::v1::{
    Container, ContainerState, ContainerStatus, Event, Namespace, Node, Pod, PodStatus,
};

use crate::model::*;
use crate::util::{format_age, k8s_time, parse_bytes, parse_cpu_millis};

/// Everything needed to build `/api/overview` in one pass.
pub struct SnapshotInputs<'a> {
    pub context: &'a str,
    pub cluster_version: Option<String>,
    pub namespaces: &'a [Namespace],
    pub nodes: &'a [Node],
    pub pods: &'a [Pod],
    pub deployments: &'a [Deployment],
    pub statefulsets: &'a [StatefulSet],
    pub daemonsets: &'a [DaemonSet],
    pub jobs: &'a [Job],
    pub cronjobs: &'a [CronJob],
    pub events: &'a [Event],
    pub metrics: MetricsStatus,
    /// One-line warning about a partial read, for example nodes being forbidden.
    pub warning: Option<String>,
    pub now: DateTime<Utc>,
}

/// Build the overview payload.
pub fn overview(input: SnapshotInputs<'_>) -> Overview {
    let mut nodes: Vec<NodeSummary> = input
        .nodes
        .iter()
        .map(|n| node_summary(n, input.now))
        .collect();
    nodes.sort_by(|a, b| a.name.cmp(&b.name));

    let pod_counts = pod_counts(input.pods, input.now);
    let workload_counts = WorkloadCounts {
        deployments: input.deployments.len(),
        statefulsets: input.statefulsets.len(),
        daemonsets: input.daemonsets.len(),
        jobs: input.jobs.len(),
        cronjobs: input.cronjobs.len(),
    };

    let nodes_ready = nodes.iter().filter(|n| n.ready).count();
    let node_count = nodes.len();
    // With nodes unreadable (a common AWS permission limit) there is nothing to
    // judge readiness on, so health falls back to pod state alone. Claiming
    // unhealthy would make a working cluster look broken.
    let healthy = (node_count == 0 || nodes_ready == node_count)
        && pod_counts.failed == 0
        && pod_counts.not_ready == 0;

    let mut warning_events: Vec<EventEntry> = input
        .events
        .iter()
        .filter(|e| e.type_.as_deref() == Some("Warning"))
        .map(|e| event_entry(e, input.now))
        .collect();
    warning_events.sort_by_key(|e| std::cmp::Reverse(e.age_seconds));
    warning_events.truncate(20);

    Overview {
        context: input.context.to_string(),
        cluster_version: input.cluster_version,
        healthy,
        node_count,
        nodes_ready,
        nodes,
        namespace_count: input.namespaces.len(),
        pods: pod_counts,
        workloads: workload_counts,
        warning_events,
        metrics: input.metrics,
        warning: input.warning,
        sampled_at: input.now.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
    }
}

// ---------------------------------------------------------------------------
// Nodes
// ---------------------------------------------------------------------------

pub fn node_summary(node: &Node, now: DateTime<Utc>) -> NodeSummary {
    let name = node.metadata.name.clone().unwrap_or_default();
    let status = node.status.as_ref();

    let conditions: Vec<Condition> = status
        .and_then(|s| s.conditions.as_ref())
        .map(|cs| cs.iter().map(condition_from_node).collect())
        .unwrap_or_default();

    let ready = conditions
        .iter()
        .any(|c| c.type_ == "Ready" && c.status == "True");

    let mut roles: Vec<String> = node
        .metadata
        .labels
        .as_ref()
        .map(|labels| {
            labels
                .keys()
                .filter_map(|k| {
                    k.strip_prefix("node-role.kubernetes.io/")
                        .map(|r| if r.is_empty() { "node".to_string() } else { r.to_string() })
                })
                .collect()
        })
        .unwrap_or_default();
    roles.sort();
    roles.dedup();

    let info = status.and_then(|s| s.node_info.as_ref());
    let capacity = status.and_then(|s| s.capacity.as_ref());
    let allocatable = status.and_then(|s| s.allocatable.as_ref());

    let quantity = |map: Option<&BTreeMap<String, k8s_openapi::apimachinery::pkg::api::resource::Quantity>>, key: &str| {
        map.and_then(|m| m.get(key)).map(|q| q.0.clone())
    };

    let (age, age_seconds) = format_age(k8s_time(node.metadata.creation_timestamp.as_ref()), now);

    let cpu_capacity_millis = quantity(capacity, "cpu").and_then(|q| parse_cpu_millis(&q));
    let cpu_allocatable_millis = quantity(allocatable, "cpu").and_then(|q| parse_cpu_millis(&q));
    let memory_capacity_bytes = quantity(capacity, "memory").and_then(|q| parse_bytes(&q));
    let memory_allocatable_bytes = quantity(allocatable, "memory").and_then(|q| parse_bytes(&q));
    let pod_capacity = quantity(capacity, "pods").and_then(|q| q.parse::<u64>().ok());

    NodeSummary {
        name,
        ready,
        conditions,
        roles,
        version: info.map(|i| i.kubelet_version.clone()),
        os_image: info.map(|i| i.os_image.clone()),
        arch: info.map(|i| i.architecture.clone()),
        zone: node
            .metadata
            .labels
            .as_ref()
            .and_then(|l| l.get("topology.kubernetes.io/zone").cloned()),
        age,
        age_seconds,
        cpu_capacity_millis,
        cpu_allocatable_millis,
        memory_capacity_bytes,
        memory_allocatable_bytes,
        pod_capacity,
        pod_count: 0,
        cpu_millis: None,
        memory_bytes: None,
        cpu_percent: None,
        memory_percent: None,
    }
}

fn condition_from_node(c: &k8s_openapi::api::core::v1::NodeCondition) -> Condition {
    Condition {
        type_: c.type_.clone(),
        status: c.status.clone(),
        reason: c.reason.clone(),
        message: c.message.clone(),
        last_transition: k8s_time(c.last_transition_time.as_ref()).map(|t| t.to_rfc3339()),
    }
}

fn condition_from_pod(c: &k8s_openapi::api::core::v1::PodCondition) -> Condition {
    Condition {
        type_: c.type_.clone(),
        status: c.status.clone(),
        reason: c.reason.clone(),
        message: c.message.clone(),
        last_transition: k8s_time(c.last_transition_time.as_ref()).map(|t| t.to_rfc3339()),
    }
}

// ---------------------------------------------------------------------------
// Pods
// ---------------------------------------------------------------------------

pub fn pod_summary(pod: &Pod, now: DateTime<Utc>) -> PodSummary {
    let status = pod.status.as_ref();
    let (ready_containers, total_containers, restarts) = container_rollup(status);
    let phase = status
        .and_then(|s| s.phase.clone())
        .unwrap_or_else(|| "Unknown".to_string());
    let status_text = pod_status_text(pod);
    let ready = phase == "Running" && total_containers > 0 && ready_containers == total_containers;
    let (age, age_seconds) = format_age(k8s_time(pod.metadata.creation_timestamp.as_ref()), now);

    PodSummary {
        name: pod.metadata.name.clone().unwrap_or_default(),
        namespace: pod.metadata.namespace.clone().unwrap_or_default(),
        phase,
        status: status_text.clone(),
        ready,
        ready_containers,
        total_containers,
        ready_text: format!("{ready_containers}/{total_containers}"),
        restarts,
        age,
        age_seconds,
        node: pod.spec.as_ref().and_then(|s| s.node_name.clone()),
        pod_ip: status.and_then(|s| s.pod_ip.clone()),
        cpu_millis: None,
        memory_bytes: None,
        healthy: ready && !matches!(status_text.as_str(), "CrashLoopBackOff" | "Error"),
        created_at: k8s_time(pod.metadata.creation_timestamp.as_ref()).map(|t| t.to_rfc3339()),
    }
}

/// `(ready, total, restarts)` across regular containers.
pub fn container_rollup(status: Option<&PodStatus>) -> (usize, usize, i32) {
    let Some(status) = status else {
        return (0, 0, 0);
    };
    let statuses = status.container_statuses.as_deref().unwrap_or(&[]);
    let total = statuses.len();
    let ready = statuses.iter().filter(|c| c.ready).count();
    let restarts = statuses.iter().map(|c| c.restart_count).sum();
    (ready, total, restarts)
}

/// kubectl's STATUS column: the first waiting reason, else terminated reason, else phase.
pub fn pod_status_text(pod: &Pod) -> String {
    let Some(status) = pod.status.as_ref() else {
        return "Unknown".to_string();
    };

    let statuses = status.container_statuses.as_deref().unwrap_or(&[]);

    // Init containers that are still running explain a stuck pod better.
    if let Some(init) = status.init_container_statuses.as_deref() {
        for c in init {
            if let Some(waiting) = c.state.as_ref().and_then(|s| s.waiting.as_ref()) {
                if let Some(reason) = &waiting.reason {
                    if reason != "PodInitializing" {
                        return reason.clone();
                    }
                }
            }
            if let Some(term) = c.state.as_ref().and_then(|s| s.terminated.as_ref()) {
                if term.exit_code != 0 {
                    return term.reason.clone().unwrap_or_else(|| "Init:Error".to_string());
                }
            }
        }
    }

    // A waiting reason (CrashLoopBackOff, ImagePullBackOff) wins.
    for c in statuses {
        if let Some(waiting) = c.state.as_ref().and_then(|s| s.waiting.as_ref()) {
            if let Some(reason) = &waiting.reason {
                return reason.clone();
            }
        }
    }

    // Terminated containers with a failure.
    for c in statuses {
        if let Some(term) = c.state.as_ref().and_then(|s| s.terminated.as_ref()) {
            if term.exit_code != 0 {
                return term.reason.clone().unwrap_or_else(|| "Error".to_string());
            }
        }
    }

    if let Some(reason) = &status.reason {
        if !reason.is_empty() && reason != "Completed" {
            return reason.clone();
        }
    }

    match status.phase.as_deref() {
        Some("Running") => {
            let (ready, total, _) = container_rollup(Some(status));
            if total > 0 && ready < total {
                "Running".to_string()
            } else {
                "Running".to_string()
            }
        }
        Some(phase) => phase.to_string(),
        None => "Unknown".to_string(),
    }
}

pub fn pod_counts(pods: &[Pod], now: DateTime<Utc>) -> PodCounts {
    let mut counts = PodCounts {
        total: pods.len(),
        ..Default::default()
    };
    for pod in pods {
        let summary = pod_summary(pod, now);
        match summary.phase.as_str() {
            "Running" => counts.running += 1,
            "Pending" => counts.pending += 1,
            "Succeeded" => counts.succeeded += 1,
            "Failed" => counts.failed += 1,
            _ => {}
        }
        if !summary.ready && summary.phase != "Succeeded" {
            counts.not_ready += 1;
        }
        if summary.restarts > 0 {
            counts.restarting += 1;
        }
    }
    counts
}

pub fn pod_detail(
    pod: &Pod,
    now: DateTime<Utc>,
    events: &[Event],
    usage: Option<(u64, u64)>,
) -> PodDetail {
    let summary = pod_summary(pod, now);
    let status = pod.status.as_ref();
    let spec = pod.spec.as_ref();

    let mut containers = Vec::new();
    if let Some(spec) = spec {
        for (idx, container) in spec.containers.iter().enumerate() {
            let status = status
                .and_then(|s| s.container_statuses.as_ref())
                .and_then(|cs| {
                    cs.iter()
                        .find(|c| c.name == container.name)
                        .or_else(|| cs.get(idx))
                });
            containers.push(container_detail(container, status));
        }
    }

    let labels = pod
        .metadata
        .labels
        .as_ref()
        .map(|m| {
            m.iter()
                .map(|(k, v)| KeyValue {
                    key: k.clone(),
                    value: v.clone(),
                })
                .collect()
        })
        .unwrap_or_default();

    let annotations = pod
        .metadata
        .annotations
        .as_ref()
        .map(|m| {
            m.iter()
                .filter(|(k, _)| !k.contains("last-applied-configuration"))
                .map(|(k, v)| KeyValue {
                    key: k.clone(),
                    value: v.clone(),
                })
                .collect()
        })
        .unwrap_or_default();

    let conditions = status
        .and_then(|s| s.conditions.as_ref())
        .map(|cs| cs.iter().map(condition_from_pod).collect())
        .unwrap_or_default();

    let volumes = spec
        .map(|s| s.volumes.as_deref().unwrap_or(&[]))
        .unwrap_or(&[])
        .iter()
        .map(volume_entry)
        .collect();

    let node_selector = spec
        .and_then(|s| s.node_selector.as_ref())
        .map(|m| {
            m.iter()
                .map(|(k, v)| KeyValue {
                    key: k.clone(),
                    value: v.clone(),
                })
                .collect()
        })
        .unwrap_or_default();

    let owner = pod.metadata.owner_references.as_ref().and_then(|refs| {
        refs.first().map(|r| Owner {
            kind: r.kind.clone(),
            name: r.name.clone(),
        })
    });

    let mut recent_events: Vec<EventEntry> = events.iter().map(|e| event_entry(e, now)).collect();
    recent_events.sort_by_key(|e| std::cmp::Reverse(e.age_seconds));
    recent_events.truncate(25);

    PodDetail {
        name: summary.name.clone(),
        namespace: summary.namespace.clone(),
        phase: summary.phase.clone(),
        status: summary.status.clone(),
        ready_text: summary.ready_text.clone(),
        restarts: summary.restarts,
        age: summary.age.clone(),
        age_seconds: summary.age_seconds,
        created_at: summary.created_at.clone(),
        node: summary.node.clone(),
        pod_ip: summary.pod_ip.clone(),
        host_ip: status.and_then(|s| s.host_ip.clone()),
        qos_class: status.and_then(|s| s.qos_class.clone()),
        service_account: spec.and_then(|s| s.service_account_name.clone()),
        owner,
        labels,
        annotations,
        conditions,
        containers,
        volumes,
        tolerations: spec
            .and_then(|s| s.tolerations.as_ref())
            .map(|t| t.len())
            .unwrap_or(0),
        node_selector,
        cpu_millis: usage.map(|(cpu, _)| cpu),
        memory_bytes: usage.map(|(_, mem)| mem),
        recent_events,
    }
}

fn container_detail(container: &Container, status: Option<&ContainerStatus>) -> ContainerDetail {
    let state = status.and_then(|s| s.state.as_ref());
    let (state_kind, reason, message, started, finished, exit_code) = match state {
        Some(ContainerState {
            running: Some(run), ..
        }) => (
            "running".to_string(),
            None,
            None,
            k8s_time(run.started_at.as_ref()).map(|t| t.to_rfc3339()),
            None,
            None,
        ),
        Some(ContainerState {
            waiting: Some(wait), ..
        }) => (
            "waiting".to_string(),
            wait.reason.clone(),
            wait.message.clone(),
            None,
            None,
            None,
        ),
        Some(ContainerState {
            terminated: Some(term),
            ..
        }) => (
            "terminated".to_string(),
            term.reason.clone(),
            term.message.clone(),
            k8s_time(term.started_at.as_ref()).map(|t| t.to_rfc3339()),
            k8s_time(term.finished_at.as_ref()).map(|t| t.to_rfc3339()),
            Some(term.exit_code),
        ),
        _ => ("unknown".to_string(), None, None, None, None, None),
    };

    let last = status
        .and_then(|s| s.last_state.as_ref())
        .and_then(|s| s.terminated.as_ref());

    let requests = container.resources.as_ref().and_then(|r| r.requests.as_ref());
    let limits = container.resources.as_ref().and_then(|r| r.limits.as_ref());

    ContainerDetail {
        name: container.name.clone(),
        image: container.image.clone().unwrap_or_default(),
        ready: status.map(|s| s.ready).unwrap_or(false),
        restarts: status.map(|s| s.restart_count).unwrap_or(0),
        state: state_kind,
        state_reason: reason,
        state_message: message,
        started_at: started,
        finished_at: finished,
        exit_code,
        last_terminated_reason: last.and_then(|t| t.reason.clone()),
        last_terminated_exit_code: last.map(|t| t.exit_code),
        last_terminated_at: last
            .and_then(|t| k8s_time(t.finished_at.as_ref()))
            .map(|t| t.to_rfc3339()),
        cpu_request_millis: requests
            .and_then(|m| m.get("cpu"))
            .and_then(|q| parse_cpu_millis(&q.0)),
        cpu_limit_millis: limits
            .and_then(|m| m.get("cpu"))
            .and_then(|q| parse_cpu_millis(&q.0)),
        memory_request_bytes: requests
            .and_then(|m| m.get("memory"))
            .and_then(|q| parse_bytes(&q.0)),
        memory_limit_bytes: limits
            .and_then(|m| m.get("memory"))
            .and_then(|q| parse_bytes(&q.0)),
        ports: container
            .ports
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .map(|p| ContainerPort {
                name: p.name.clone(),
                container_port: p.container_port,
                protocol: p.protocol.clone(),
            })
            .collect(),
        command: container.command.clone().unwrap_or_default(),
        args: container.args.clone().unwrap_or_default(),
    }
}

fn volume_entry(volume: &k8s_openapi::api::core::v1::Volume) -> VolumeEntry {
    let (kind, detail) = if let Some(v) = &volume.config_map {
        (
            "configMap",
            Some(format!("{} (optional={})", v.name, v.optional.unwrap_or(false))),
        )
    } else if let Some(v) = &volume.secret {
        // Only the name: never surface secret contents.
        ("secret", Some(format!("{}", v.secret_name.clone().unwrap_or_default())))
    } else if let Some(v) = &volume.persistent_volume_claim {
        ("pvc", Some(v.claim_name.clone()))
    } else if volume.empty_dir.is_some() {
        ("emptyDir", None)
    } else if let Some(v) = &volume.host_path {
        ("hostPath", Some(v.path.clone()))
    } else if volume.projected.is_some() {
        ("projected", None)
    } else if volume.downward_api.is_some() {
        ("downwardAPI", None)
    } else {
        ("other", None)
    };
    VolumeEntry {
        name: volume.name.clone(),
        kind: kind.to_string(),
        detail,
    }
}

// ---------------------------------------------------------------------------
// Workloads
// ---------------------------------------------------------------------------

pub fn deployment_entry(d: &Deployment, now: DateTime<Utc>) -> WorkloadEntry {
    let desired = d.spec.as_ref().map(|s| s.replicas.unwrap_or(1)).unwrap_or(1);
    let status = d.status.as_ref();
    let ready = status.map(|s| s.ready_replicas.unwrap_or(0)).unwrap_or(0);
    let updated = status.map(|s| s.updated_replicas.unwrap_or(0)).unwrap_or(0);
    let available = status.map(|s| s.available_replicas.unwrap_or(0)).unwrap_or(0);
    let (age, age_seconds) = format_age(k8s_time(d.metadata.creation_timestamp.as_ref()), now);

    WorkloadEntry {
        name: d.metadata.name.clone().unwrap_or_default(),
        namespace: d.metadata.namespace.clone().unwrap_or_default(),
        kind: "Deployment".into(),
        ready: format!("{ready}/{desired}"),
        ready_replicas: ready as i64,
        desired_replicas: desired as i64,
        up_to_date: updated as i64,
        available: available as i64,
        age,
        age_seconds,
        images: pod_template_images(
            d.spec
                .as_ref()
                .and_then(|s| s.template.spec.as_ref())
                .map(|s| s.containers.as_slice()),
        ),
        healthy: ready as i32 >= desired,
        schedule: None,
        last_schedule: None,
    }
}

pub fn statefulset_entry(s: &StatefulSet, now: DateTime<Utc>) -> WorkloadEntry {
    let desired = s.spec.as_ref().map(|s| s.replicas.unwrap_or(1)).unwrap_or(1);
    let status = s.status.as_ref();
    let ready = status.map(|s| s.ready_replicas.unwrap_or(0)).unwrap_or(0);
    let updated = status.map(|s| s.updated_replicas.unwrap_or(0)).unwrap_or(0);
    let available = status.map(|s| s.available_replicas.unwrap_or(0)).unwrap_or(0);
    let (age, age_seconds) = format_age(k8s_time(s.metadata.creation_timestamp.as_ref()), now);

    WorkloadEntry {
        name: s.metadata.name.clone().unwrap_or_default(),
        namespace: s.metadata.namespace.clone().unwrap_or_default(),
        kind: "StatefulSet".into(),
        ready: format!("{ready}/{desired}"),
        ready_replicas: ready as i64,
        desired_replicas: desired as i64,
        up_to_date: updated as i64,
        available: available as i64,
        age,
        age_seconds,
        images: pod_template_images(
            s.spec
                .as_ref()
                .and_then(|s| s.template.spec.as_ref())
                .map(|s| s.containers.as_slice()),
        ),
        healthy: ready as i32 >= desired,
        schedule: None,
        last_schedule: None,
    }
}

pub fn daemonset_entry(d: &DaemonSet, now: DateTime<Utc>) -> WorkloadEntry {
    let status = d.status.as_ref();
    let desired = status.map(|s| s.desired_number_scheduled).unwrap_or(0);
    let ready = status.map(|s| s.number_ready).unwrap_or(0);
    let updated = status.map(|s| s.updated_number_scheduled.unwrap_or(0)).unwrap_or(0);
    let available = status.map(|s| s.number_available.unwrap_or(0)).unwrap_or(0);
    let (age, age_seconds) = format_age(k8s_time(d.metadata.creation_timestamp.as_ref()), now);

    WorkloadEntry {
        name: d.metadata.name.clone().unwrap_or_default(),
        namespace: d.metadata.namespace.clone().unwrap_or_default(),
        kind: "DaemonSet".into(),
        ready: format!("{ready}/{desired}"),
        ready_replicas: ready as i64,
        desired_replicas: desired as i64,
        up_to_date: updated as i64,
        available: available as i64,
        age,
        age_seconds,
        images: pod_template_images(
            d.spec
                .as_ref()
                .and_then(|s| s.template.spec.as_ref())
                .map(|s| s.containers.as_slice()),
        ),
        healthy: ready >= desired,
        schedule: None,
        last_schedule: None,
    }
}

pub fn job_entry(j: &Job, now: DateTime<Utc>) -> WorkloadEntry {
    let status = j.status.as_ref();
    let desired = j
        .spec
        .as_ref()
        .and_then(|s| s.completions)
        .unwrap_or(1);
    let ready = status.map(|s| s.succeeded.unwrap_or(0)).unwrap_or(0);
    let (age, age_seconds) = format_age(k8s_time(j.metadata.creation_timestamp.as_ref()), now);
    let active = status.map(|s| s.active.unwrap_or(0)).unwrap_or(0);
    let failed = status.map(|s| s.failed.unwrap_or(0)).unwrap_or(0);

    WorkloadEntry {
        name: j.metadata.name.clone().unwrap_or_default(),
        namespace: j.metadata.namespace.clone().unwrap_or_default(),
        kind: "Job".into(),
        ready: format!("{ready}/{desired}"),
        ready_replicas: ready as i64,
        desired_replicas: desired as i64,
        up_to_date: active as i64,
        available: ready as i64,
        age,
        age_seconds,
        images: pod_template_images(
            j.spec
                .as_ref()
                .and_then(|s| s.template.spec.as_ref())
                .map(|s| s.containers.as_slice()),
        ),
        healthy: ready >= desired && failed == 0,
        schedule: None,
        last_schedule: None,
    }
}

pub fn cronjob_entry(c: &CronJob, now: DateTime<Utc>) -> WorkloadEntry {
    let spec = c.spec.as_ref();
    let schedule = spec.map(|s| s.schedule.clone()).unwrap_or_default();
    let suspended = spec.and_then(|s| s.suspend).unwrap_or(false);
    let active = c
        .status
        .as_ref()
        .and_then(|s| s.active.as_ref())
        .map(|a| a.len())
        .unwrap_or(0);
    let (age, age_seconds) = format_age(k8s_time(c.metadata.creation_timestamp.as_ref()), now);
    let last = c
        .status
        .as_ref()
        .and_then(|s| k8s_time(s.last_schedule_time.as_ref()))
        .map(|t| t.to_rfc3339());

    WorkloadEntry {
        name: c.metadata.name.clone().unwrap_or_default(),
        namespace: c.metadata.namespace.clone().unwrap_or_default(),
        kind: "CronJob".into(),
        ready: format!("{active} active"),
        ready_replicas: active as i64,
        desired_replicas: 0,
        up_to_date: 0,
        available: active as i64,
        age,
        age_seconds,
        images: pod_template_images(
            spec.and_then(|s| s.job_template.spec.as_ref())
                .and_then(|s| s.template.spec.as_ref())
                .map(|s| s.containers.as_slice()),
        ),
        healthy: !suspended,
        schedule: Some(schedule),
        last_schedule: last,
    }
}

fn pod_template_images(containers: Option<&[Container]>) -> Vec<String> {
    containers
        .unwrap_or(&[])
        .iter()
        .map(|c| c.image.clone().unwrap_or_default())
        .filter(|i| !i.is_empty())
        .collect()
}

// ---------------------------------------------------------------------------
// Events
// ---------------------------------------------------------------------------

pub fn event_entry(event: &Event, now: DateTime<Utc>) -> EventEntry {
    let last = k8s_time(event.last_timestamp.as_ref())
        .or_else(|| k8s_time(event.first_timestamp.as_ref()))
        .or_else(|| k8s_time(event.metadata.creation_timestamp.as_ref()));
    let first = k8s_time(event.first_timestamp.as_ref())
        .or_else(|| k8s_time(event.metadata.creation_timestamp.as_ref()));
    let (age, age_seconds) = format_age(last, now);

    EventEntry {
        namespace: event.metadata.namespace.clone().unwrap_or_default(),
        type_: event.type_.clone().unwrap_or_else(|| "Normal".to_string()),
        reason: event.reason.clone().unwrap_or_default(),
        message: event.message.clone().unwrap_or_default(),
        object_kind: event.involved_object.kind.clone().unwrap_or_default(),
        object_name: event.involved_object.name.clone().unwrap_or_default(),
        count: event
            .count
            .or_else(|| event.series.as_ref().and_then(|s| s.count))
            .unwrap_or(1),
        first_seen: first.map(|t| t.to_rfc3339()),
        last_seen: last.map(|t| t.to_rfc3339()),
        age,
        age_seconds,
        source: event
            .source
            .as_ref()
            .and_then(|s| s.component.clone())
            .or_else(|| event.reporting_component.clone()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn now() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-12-19T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc)
    }

    fn pod_from(value: serde_json::Value) -> Pod {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn healthy_pod_maps() {
        let pod = pod_from(json!({
            "metadata": {
                "name": "playnext-frontend-694bf85878-m7ql7",
                "namespace": "default",
                "creationTimestamp": "2026-12-19T11:00:00Z"
            },
            "spec": { "nodeName": "10.0.10.162" },
            "status": {
                "phase": "Running",
                "podIP": "10.244.1.5",
                "containerStatuses": [
                    { "name": "frontend", "image": "x", "imageID": "", "ready": true,
                      "restartCount": 0, "state": { "running": { "startedAt": "2026-12-19T11:00:05Z" } } }
                ]
            }
        }));
        let s = pod_summary(&pod, now());
        assert_eq!(s.name, "playnext-frontend-694bf85878-m7ql7");
        assert_eq!(s.phase, "Running");
        assert_eq!(s.status, "Running");
        assert_eq!(s.ready_text, "1/1");
        assert!(s.ready);
        assert!(s.healthy);
        assert_eq!(s.restarts, 0);
        assert_eq!(s.age, "1h");
        assert_eq!(s.node.as_deref(), Some("10.0.10.162"));
    }

    #[test]
    fn crashloop_status_wins() {
        let pod = pod_from(json!({
            "metadata": { "name": "bad", "namespace": "default" },
            "spec": { "containers": [] },
            "status": {
                "phase": "Running",
                "containerStatuses": [
                    { "name": "app", "image": "x", "imageID": "", "ready": false,
                      "restartCount": 7,
                      "state": { "waiting": { "reason": "CrashLoopBackOff", "message": "back-off" } },
                      "lastState": { "terminated": { "exitCode": 1, "reason": "Error",
                        "finishedAt": "2026-12-19T11:55:00Z" } } }
                ]
            }
        }));
        let s = pod_summary(&pod, now());
        assert_eq!(s.status, "CrashLoopBackOff");
        assert!(!s.healthy);
        assert_eq!(s.restarts, 7);
        assert!(!s.ready);
    }

    #[test]
    fn pod_detail_exposes_requests_and_last_termination() {
        let pod = pod_from(json!({
            "metadata": {
                "name": "api-1",
                "namespace": "default",
                "labels": { "app": "api" },
                "ownerReferences": [ { "apiVersion": "apps/v1", "kind": "ReplicaSet", "name": "api-abc", "uid": "u" } ]
            },
            "spec": {
                "nodeName": "n1",
                "serviceAccountName": "default",
                "containers": [{
                    "name": "api",
                    "image": "registry/api:1.2.3",
                    "resources": {
                        "requests": { "cpu": "250m", "memory": "256Mi" },
                        "limits": { "cpu": "1", "memory": "512Mi" }
                    },
                    "ports": [ { "containerPort": 8080, "protocol": "TCP" } ],
                    "command": ["/app"],
                    "args": ["--serve"]
                }],
                "volumes": [
                    { "name": "cfg", "configMap": { "name": "api-config" } },
                    { "name": "creds", "secret": { "secretName": "api-creds" } },
                    { "name": "data", "persistentVolumeClaim": { "claimName": "api-data" } }
                ]
            },
            "status": {
                "phase": "Running",
                "podIP": "10.244.0.9",
                "hostIP": "10.0.10.103",
                "qosClass": "Burstable",
                "conditions": [ { "type": "Ready", "status": "True" } ],
                "containerStatuses": [{
                    "name": "api", "image": "registry/api:1.2.3", "imageID": "",
                    "ready": true, "restartCount": 3,
                    "state": { "running": { "startedAt": "2026-12-19T11:30:00Z" } },
                    "lastState": { "terminated": { "exitCode": 137, "reason": "OOMKilled",
                        "finishedAt": "2026-12-19T11:29:00Z" } }
                }]
            }
        }));
        let detail = pod_detail(&pod, now(), &[], Some((42, 1024 * 1024)));
        assert_eq!(detail.name, "api-1");
        assert_eq!(detail.qos_class.as_deref(), Some("Burstable"));
        assert_eq!(detail.owner.as_ref().unwrap().kind, "ReplicaSet");
        assert_eq!(detail.containers.len(), 1);
        let c = &detail.containers[0];
        assert_eq!(c.cpu_request_millis, Some(250));
        assert_eq!(c.cpu_limit_millis, Some(1000));
        assert_eq!(c.memory_request_bytes, Some(256 * 1024 * 1024));
        assert_eq!(c.memory_limit_bytes, Some(512 * 1024 * 1024));
        assert_eq!(c.last_terminated_reason.as_deref(), Some("OOMKilled"));
        assert_eq!(c.last_terminated_exit_code, Some(137));
        assert_eq!(c.ports[0].container_port, 8080);
        assert_eq!(detail.volumes.len(), 3);
        assert_eq!(detail.volumes[1].kind, "secret");
        // A secret volume exposes its name only, never its data.
        assert_eq!(detail.volumes[1].detail.as_deref(), Some("api-creds"));
        assert_eq!(detail.cpu_millis, Some(42));
    }

    #[test]
    fn deployment_maps_ready_and_images() {
        let d: Deployment = serde_json::from_value(json!({
            "metadata": { "name": "playnext-backend", "namespace": "default",
                "creationTimestamp": "2026-02-01T00:00:00Z" },
            "spec": { "replicas": 1, "template": { "spec": { "containers": [
                { "name": "backend", "image": "registry/backend:2.0" } ] } } },
            "status": { "readyReplicas": 1, "updatedReplicas": 1, "availableReplicas": 1 }
        }))
        .unwrap();
        let e = deployment_entry(&d, now());
        assert_eq!(e.ready, "1/1");
        assert!(e.healthy);
        assert_eq!(e.images, vec!["registry/backend:2.0".to_string()]);
        assert_eq!(e.kind, "Deployment");
    }

    #[test]
    fn daemonset_zero_desired_is_not_unhealthy() {
        let d: DaemonSet = serde_json::from_value(json!({
            "metadata": { "name": "nvidia-gpu-device-plugin", "namespace": "kube-system" },
            "spec": { "template": { "spec": { "containers": [] } } },
            "status": { "desiredNumberScheduled": 0, "numberReady": 0 }
        }))
        .unwrap();
        let e = daemonset_entry(&d, now());
        assert_eq!(e.ready, "0/0");
        assert!(e.healthy);
    }

    #[test]
    fn event_maps_warning() {
        let e: Event = serde_json::from_value(json!({
            "metadata": { "name": "e1", "namespace": "cert-manager" },
            "involvedObject": { "kind": "Pod", "name": "cert-manager-webhook-78dff5f574-slb8j" },
            "type": "Warning",
            "reason": "Unhealthy",
            "message": "Readiness probe failed",
            "count": 3,
            "lastTimestamp": "2026-12-19T11:29:00Z",
            "firstTimestamp": "2026-12-19T11:20:00Z",
            "source": { "component": "kubelet" }
        }))
        .unwrap();
        let entry = event_entry(&e, now());
        assert_eq!(entry.type_, "Warning");
        assert_eq!(entry.reason, "Unhealthy");
        assert_eq!(entry.count, 3);
        assert_eq!(entry.object_kind, "Pod");
        assert_eq!(entry.age, "31m");
        assert_eq!(entry.source.as_deref(), Some("kubelet"));
    }

    #[test]
    fn node_summary_reads_capacity() {
        let n: Node = serde_json::from_value(json!({
            "metadata": { "name": "10.0.10.103",
                "labels": {
                    "node-role.kubernetes.io/node": "",
                    "topology.kubernetes.io/zone": "UK-LONDON-1-AD-1"
                },
                "creationTimestamp": "2026-02-12T00:00:00Z" },
            "status": {
                "capacity": { "cpu": "2", "memory": "11952092Ki", "pods": "110" },
                "allocatable": { "cpu": "1830m", "memory": "9650140Ki", "pods": "110" },
                "conditions": [
                    { "type": "Ready", "status": "True" },
                    { "type": "MemoryPressure", "status": "False" }
                ],
                "nodeInfo": {
                    "kubeletVersion": "v1.34.2",
                    "osImage": "Oracle Linux Server 8.10",
                    "architecture": "arm64"
                }
            }
        }))
        .unwrap();
        let s = node_summary(&n, now());
        assert!(s.ready);
        assert_eq!(s.roles, vec!["node".to_string()]);
        assert_eq!(s.cpu_capacity_millis, Some(2000));
        assert_eq!(s.cpu_allocatable_millis, Some(1830));
        assert_eq!(s.memory_allocatable_bytes, Some(9650140 * 1024));
        assert_eq!(s.zone.as_deref(), Some("UK-LONDON-1-AD-1"));
        assert_eq!(s.arch.as_deref(), Some("arm64"));
        assert_eq!(s.conditions.len(), 2);
    }

    #[test]
    fn overview_counts_and_health() {
        let pod_ok = pod_from(json!({
            "metadata": { "name": "ok", "namespace": "default" },
            "status": { "phase": "Running", "containerStatuses": [
                { "name": "c", "image": "", "imageID": "", "ready": true, "restartCount": 0 } ] }
        }));
        let pod_bad = pod_from(json!({
            "metadata": { "name": "bad", "namespace": "default" },
            "status": { "phase": "Pending", "containerStatuses": [
                { "name": "c", "image": "", "imageID": "", "ready": false, "restartCount": 2,
                  "state": { "waiting": { "reason": "ImagePullBackOff" } } } ] }
        }));
        let node: Node = serde_json::from_value(json!({
            "metadata": { "name": "n1" },
            "status": { "conditions": [ { "type": "Ready", "status": "True" } ] }
        }))
        .unwrap();
        let ns: Namespace = serde_json::from_value(json!({ "metadata": { "name": "default" } })).unwrap();
        let pods = vec![pod_ok, pod_bad];

        let ov = overview(SnapshotInputs {
            context: "ctx",
            cluster_version: Some("v1.34.2".into()),
            namespaces: &[ns],
            nodes: &[node],
            pods: &pods,
            deployments: &[],
            statefulsets: &[],
            daemonsets: &[],
            jobs: &[],
            cronjobs: &[],
            events: &[],
            metrics: MetricsStatus {
                available: false,
                source: MetricsSource::None,
                reason: Some("metrics.k8s.io is not installed".into()),
            },
            warning: None,
            now: now(),
        });
        assert_eq!(ov.node_count, 1);
        assert_eq!(ov.nodes_ready, 1);
        assert_eq!(ov.namespace_count, 1);
        assert_eq!(ov.pods.total, 2);
        assert_eq!(ov.pods.running, 1);
        assert_eq!(ov.pods.pending, 1);
        assert_eq!(ov.pods.not_ready, 1);
        assert_eq!(ov.pods.restarting, 1);
        assert!(!ov.healthy, "a pending pod means the cluster is not healthy");
        assert!(!ov.metrics.available);
    }

    #[test]
    fn overview_without_nodes_is_healthy_and_carries_the_warning() {
        // What a forbidden node list produces: no nodes, but namespaces, pods and
        // workloads all read fine. The cluster must not look broken.
        let pod = pod_from(json!({
            "metadata": { "name": "api-1", "namespace": "default" },
            "status": { "phase": "Running", "containerStatuses": [
                { "name": "c", "image": "", "imageID": "", "ready": true, "restartCount": 0 } ] }
        }));
        let ns: Namespace =
            serde_json::from_value(json!({ "metadata": { "name": "default" } })).unwrap();
        let pods = vec![pod];
        let warning = "forbidden: nodes is forbidden: User \"dev\" cannot list resource \"nodes\"";

        let ov = overview(SnapshotInputs {
            context: "ctx",
            cluster_version: Some("v1.34.2".into()),
            namespaces: &[ns],
            nodes: &[],
            pods: &pods,
            deployments: &[],
            statefulsets: &[],
            daemonsets: &[],
            jobs: &[],
            cronjobs: &[],
            events: &[],
            metrics: MetricsStatus {
                available: false,
                source: MetricsSource::None,
                reason: None,
            },
            warning: Some(warning.into()),
            now: now(),
        });

        assert_eq!(ov.node_count, 0);
        assert_eq!(ov.nodes_ready, 0);
        assert!(ov.nodes.is_empty());
        assert_eq!(ov.pods.total, 1, "pods still counted");
        assert_eq!(ov.namespace_count, 1, "namespaces still counted");
        assert!(
            ov.healthy,
            "no nodes to judge plus healthy pods is not an unhealthy cluster"
        );
        assert_eq!(ov.warning.as_deref(), Some(warning));
    }

    #[test]
    fn overview_without_nodes_still_flags_bad_pods() {
        let pod = pod_from(json!({
            "metadata": { "name": "bad", "namespace": "default" },
            "status": { "phase": "Pending", "containerStatuses": [
                { "name": "c", "image": "", "imageID": "", "ready": false, "restartCount": 0,
                  "state": { "waiting": { "reason": "ImagePullBackOff" } } } ] }
        }));
        let pods = vec![pod];
        let ov = overview(SnapshotInputs {
            context: "ctx",
            cluster_version: None,
            namespaces: &[],
            nodes: &[],
            pods: &pods,
            deployments: &[],
            statefulsets: &[],
            daemonsets: &[],
            jobs: &[],
            cronjobs: &[],
            events: &[],
            metrics: MetricsStatus {
                available: false,
                source: MetricsSource::None,
                reason: None,
            },
            warning: Some("forbidden: nodes".into()),
            now: now(),
        });
        assert!(!ov.healthy, "a broken pod is still reported as unhealthy");
        assert_eq!(ov.pods.not_ready, 1);
    }
}
