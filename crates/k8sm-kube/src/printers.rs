//! Row formatting ported from kubernetes pkg/printers/internalversion/printers.go
//! (printPod, printDeployment, printService, printNamespace, printEvent), so the
//! app shows the same text as `kubectl get`.

use crate::duration::{human_duration_ms, since};
use chrono::{DateTime, Utc};
use k8s_openapi::api::apps::v1::Deployment;
use k8s_openapi::api::core::v1::{Container, ContainerStatus, Event, Namespace, Pod, PodCondition, Service};
use k8s_openapi::apimachinery::pkg::apis::meta::v1::{MicroTime, Time};
use k8sm_core::app_state::ListRow;

pub fn ts(t: &Time) -> Option<DateTime<Utc>> {
    DateTime::from_timestamp_millis(t.0.as_millisecond())
}

fn mts(t: &MicroTime) -> Option<DateTime<Utc>> {
    DateTime::from_timestamp_millis(t.0.as_millisecond())
}

fn is_restartable_init(c: Option<&Container>) -> bool {
    c.and_then(|c| c.restart_policy.as_deref()) == Some("Always")
}

fn has_condition(conds: &[PodCondition], ty: &str) -> bool {
    conds.iter().any(|c| c.type_ == ty && c.status == "True")
}

fn last_terminated(cs: &ContainerStatus) -> Option<Option<DateTime<Utc>>> {
    cs.last_state
        .as_ref()
        .and_then(|s| s.terminated.as_ref())
        .map(|t| t.finished_at.as_ref().and_then(ts))
}

/// Keep the later of two "last restart" times; a terminated state with no
/// finishedAt counts as the zero time, like Go's metav1.Time{}.
fn later(a: Option<DateTime<Utc>>, b: Option<DateTime<Utc>>) -> Option<DateTime<Utc>> {
    match (a, b) {
        (Some(x), Some(y)) => Some(x.max(y)),
        (x, None) => x,
        (None, y) => y,
    }
}

/// Cells: NAME READY STATUS RESTARTS AGE IP NODE NOMINATED NODE READINESS GATES (`-o wide`).
pub fn print_pod(pod: &Pod, now: DateTime<Utc>) -> ListRow {
    let name = pod.metadata.name.clone().unwrap_or_default();
    let spec = pod.spec.clone().unwrap_or_default();
    let status = pod.status.clone().unwrap_or_default();
    let conditions = status.conditions.clone().unwrap_or_default();
    let init_specs = spec.init_containers.clone().unwrap_or_default();

    let mut restarts: i64 = 0;
    let mut restartable_init_restarts: i64 = 0;
    let mut total = spec.containers.len();
    let mut ready = 0usize;
    let mut last_restart: Option<DateTime<Utc>> = None;
    let mut last_restartable_init_restart: Option<DateTime<Utc>> = None;

    let phase = status.phase.clone().unwrap_or_default();
    let mut reason = phase.clone();
    if let Some(r) = status.reason.as_ref().filter(|r| !r.is_empty()) {
        reason = r.clone();
    }
    if conditions
        .iter()
        .any(|c| c.type_ == "PodScheduled" && c.reason.as_deref() == Some("SchedulingGated"))
    {
        reason = "SchedulingGated".into();
    }

    let init_by_name = |n: &str| init_specs.iter().find(|c| c.name == n);
    for c in &init_specs {
        if is_restartable_init(Some(c)) {
            total += 1;
        }
    }

    let mut initializing = false;
    let init_statuses = status.init_container_statuses.clone().unwrap_or_default();
    for (i, c) in init_statuses.iter().enumerate() {
        restarts += c.restart_count as i64;
        if let Some(t) = last_terminated(c) {
            last_restart = later(last_restart, t);
        }
        let restartable = is_restartable_init(init_by_name(&c.name));
        if restartable {
            restartable_init_restarts += c.restart_count as i64;
            if let Some(t) = last_terminated(c) {
                last_restartable_init_restart = later(last_restartable_init_restart, t);
            }
        }
        let state = c.state.clone().unwrap_or_default();
        if state.terminated.as_ref().is_some_and(|t| t.exit_code == 0) {
            continue;
        }
        if restartable && c.started == Some(true) {
            if c.ready {
                ready += 1;
            }
            continue;
        }
        if let Some(t) = &state.terminated {
            reason = match t.reason.as_deref().filter(|r| !r.is_empty()) {
                Some(r) => format!("Init:{r}"),
                None => match t.signal.filter(|s| *s != 0) {
                    Some(s) => format!("Init:Signal:{s}"),
                    None => format!("Init:ExitCode:{}", t.exit_code),
                },
            };
        } else if let Some(r) = state
            .waiting
            .as_ref()
            .and_then(|w| w.reason.as_deref())
            .filter(|r| !r.is_empty() && *r != "PodInitializing")
        {
            reason = format!("Init:{r}");
        } else {
            reason = format!("Init:{}/{}", i, init_specs.len());
        }
        initializing = true;
        break;
    }

    if !initializing || has_condition(&conditions, "Initialized") {
        restarts = restartable_init_restarts;
        last_restart = last_restartable_init_restart;
        let mut has_running = false;
        let mut error_reason = String::new();
        let statuses = status.container_statuses.clone().unwrap_or_default();
        for c in statuses.iter().rev() {
            restarts += c.restart_count as i64;
            if let Some(t) = last_terminated(c) {
                last_restart = later(last_restart, t);
            }
            let state = c.state.clone().unwrap_or_default();
            if let Some(r) = state.waiting.as_ref().and_then(|w| w.reason.clone()).filter(|r| !r.is_empty()) {
                reason = r;
            } else if let Some(t) = &state.terminated {
                reason = match t.reason.as_deref().filter(|r| !r.is_empty()) {
                    Some(r) => r.to_string(),
                    None => match t.signal.filter(|s| *s != 0) {
                        Some(s) => format!("Signal:{s}"),
                        None => format!("ExitCode:{}", t.exit_code),
                    },
                };
                if t.exit_code != 0 {
                    error_reason = reason.clone();
                }
            } else if c.ready && state.running.is_some() {
                has_running = true;
                ready += 1;
            }
        }
        if reason == "Completed" {
            if has_running && has_condition(&conditions, "Ready") {
                reason = "Running".into();
            } else if !error_reason.is_empty() {
                reason = error_reason;
            } else if has_running {
                reason = "NotReady".into();
            }
        }
    }

    let deleting = pod.metadata.deletion_timestamp.is_some();
    if deleting && status.reason.as_deref() == Some("NodeLost") {
        reason = "Unknown".into();
    } else if deleting && !matches!(phase.as_str(), "Succeeded" | "Failed") {
        reason = "Terminating".into();
    }

    let restarts_str = match last_restart {
        Some(t) if restarts != 0 => format!("{restarts} ({} ago)", human_duration_ms((now - t).num_milliseconds())),
        _ => restarts.to_string(),
    };

    let ip = status
        .pod_ips
        .as_ref()
        .and_then(|v| v.first())
        .map(|p| p.ip.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "<none>".into());
    let node = spec.node_name.clone().filter(|s| !s.is_empty()).unwrap_or_else(|| "<none>".into());
    let nominated = status
        .nominated_node_name
        .clone()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "<none>".into());
    let gates = spec.readiness_gates.clone().unwrap_or_default();
    let readiness = if gates.is_empty() {
        "<none>".to_string()
    } else {
        let t = gates
            .iter()
            .filter(|g| {
                conditions
                    .iter()
                    .find(|c| c.type_ == g.condition_type)
                    .is_some_and(|c| c.status == "True")
            })
            .count();
        format!("{t}/{}", gates.len())
    };

    ListRow {
        cells: vec![
            name.clone(),
            format!("{ready}/{total}"),
            reason,
            restarts_str,
            since(pod.metadata.creation_timestamp.as_ref().and_then(ts), now),
            ip,
            node,
            nominated,
            readiness,
        ],
        name,
    }
}

/// Cells: NAME READY UP-TO-DATE AVAILABLE AGE.
pub fn print_deployment(d: &Deployment, now: DateTime<Utc>) -> ListRow {
    let name = d.metadata.name.clone().unwrap_or_default();
    let desired = d.spec.as_ref().and_then(|s| s.replicas).unwrap_or(1);
    let st = d.status.clone().unwrap_or_default();
    ListRow {
        cells: vec![
            name.clone(),
            format!("{}/{}", st.ready_replicas.unwrap_or(0), desired),
            st.updated_replicas.unwrap_or(0).to_string(),
            st.available_replicas.unwrap_or(0).to_string(),
            since(d.metadata.creation_timestamp.as_ref().and_then(ts), now),
        ],
        name,
    }
}

/// Cells: NAME TYPE CLUSTER-IP EXTERNAL-IP PORT(S) AGE.
pub fn print_service(s: &Service, now: DateTime<Utc>) -> ListRow {
    let name = s.metadata.name.clone().unwrap_or_default();
    let spec = s.spec.clone().unwrap_or_default();
    let ty = spec.type_.clone().unwrap_or_else(|| "ClusterIP".into());
    let internal = spec
        .cluster_ips
        .as_ref()
        .and_then(|v| v.first().cloned())
        .unwrap_or_else(|| "<none>".into());
    let ext_ips = spec.external_ips.clone().unwrap_or_default();
    let external = match ty.as_str() {
        "ClusterIP" | "NodePort" => {
            if ext_ips.is_empty() { "<none>".into() } else { ext_ips.join(",") }
        }
        "LoadBalancer" => {
            let mut lb: Vec<String> = s
                .status
                .as_ref()
                .and_then(|st| st.load_balancer.as_ref())
                .and_then(|lb| lb.ingress.as_ref())
                .map(|ing| {
                    ing.iter()
                        .filter_map(|i| i.ip.clone().filter(|x| !x.is_empty()).or_else(|| i.hostname.clone().filter(|x| !x.is_empty())))
                        .collect()
                })
                .unwrap_or_default();
            lb.sort();
            lb.dedup();
            let mut lb_str = lb.join(",");
            if lb_str.len() > 16 {
                lb_str = format!("{}...", &lb_str[..13]);
            }
            if !ext_ips.is_empty() {
                let mut all: Vec<String> = if lb_str.is_empty() { vec![] } else { lb_str.split(',').map(String::from).collect() };
                all.extend(ext_ips);
                all.join(",")
            } else if !lb_str.is_empty() {
                lb_str
            } else {
                "<pending>".into()
            }
        }
        "ExternalName" => spec.external_name.clone().unwrap_or_default(),
        _ => "<unknown>".into(),
    };
    let ports: Vec<String> = spec
        .ports
        .clone()
        .unwrap_or_default()
        .iter()
        .map(|p| {
            let proto = p.protocol.clone().unwrap_or_else(|| "TCP".into());
            match p.node_port.filter(|n| *n > 0) {
                Some(np) => format!("{}:{}/{}", p.port, np, proto),
                None => format!("{}/{}", p.port, proto),
            }
        })
        .collect();
    let ports = if ports.is_empty() { "<none>".to_string() } else { ports.join(",") };
    ListRow {
        cells: vec![
            name.clone(),
            ty,
            internal,
            external,
            ports,
            since(s.metadata.creation_timestamp.as_ref().and_then(ts), now),
        ],
        name,
    }
}

/// Cells: NAME STATUS AGE.
pub fn print_namespace(n: &Namespace, now: DateTime<Utc>) -> ListRow {
    let name = n.metadata.name.clone().unwrap_or_default();
    ListRow {
        cells: vec![
            name.clone(),
            n.status.as_ref().and_then(|s| s.phase.clone()).unwrap_or_default(),
            since(n.metadata.creation_timestamp.as_ref().and_then(ts), now),
        ],
        name,
    }
}

/// Cells: LAST SEEN TYPE REASON OBJECT MESSAGE. Also returns the sort key
/// (last seen time) so lists can be ordered like `--sort-by=.lastTimestamp`.
pub fn print_event(e: &Event, now: DateTime<Utc>) -> (ListRow, Option<DateTime<Utc>>) {
    let first_t = e.first_timestamp.as_ref().and_then(ts).or_else(|| e.event_time.as_ref().and_then(mts));
    let mut last_t = e.last_timestamp.as_ref().and_then(ts).or(first_t);
    if let Some(series) = &e.series {
        last_t = series.last_observed_time.as_ref().and_then(mts);
    }
    let obj = &e.involved_object;
    let kind = obj.kind.clone().unwrap_or_default().to_lowercase();
    let target = match obj.name.as_deref().filter(|n| !n.is_empty()) {
        Some(n) => format!("{kind}/{n}"),
        None => kind,
    };
    let name = e.metadata.name.clone().unwrap_or_default();
    (
        ListRow {
            cells: vec![
                since(last_t, now),
                e.type_.clone().unwrap_or_default(),
                e.reason.clone().unwrap_or_default(),
                target,
                e.message.clone().unwrap_or_default().trim().to_string(),
            ],
            name,
        },
        last_t,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn pod(v: serde_json::Value) -> Pod {
        serde_json::from_value(v).unwrap()
    }

    fn ago(now: DateTime<Utc>, secs: i64) -> String {
        (now - chrono::Duration::seconds(secs)).to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
    }

    fn cells(p: &Pod, now: DateTime<Utc>) -> Vec<String> {
        print_pod(p, now).cells[..5].to_vec()
    }

    // Fixtures transcribed from kubernetes printers_test.go TestPrintPod.
    #[test]
    fn printers_test_cases() {
        let now = Utc::now();
        let two = json!([{"name": "a", "image": "x"}, {"name": "b", "image": "x"}]);
        let one = json!([{"name": "a", "image": "x"}]);

        let p = pod(json!({"metadata": {"name": "test1"}, "spec": {"containers": two},
            "status": {"phase": "podPhase", "containerStatuses": [
                {"name":"a","image":"x","imageID":"","ready": true, "restartCount": 3, "state": {"running": {}}},
                {"name":"b","image":"x","imageID":"","ready": false, "restartCount": 3}]}}));
        assert_eq!(cells(&p, now), ["test1", "1/2", "podPhase", "6", "<unknown>"]);

        let p = pod(json!({"metadata": {"name": "test2"}, "spec": {"containers": two},
            "status": {"phase": "podPhase", "containerStatuses": [
                {"name":"a","image":"x","imageID":"","ready": true, "restartCount": 3, "state": {"running": {}}},
                {"name":"b","image":"x","imageID":"","ready": false, "restartCount": 3, "state": {"waiting": {"reason": "ContainerWaitingReason"}}}]}}));
        assert_eq!(cells(&p, now), ["test2", "1/2", "ContainerWaitingReason", "6", "<unknown>"]);

        let p = pod(json!({"metadata": {"name": "test3"}, "spec": {"containers": two},
            "status": {"phase": "podPhase", "containerStatuses": [
                {"name":"a","image":"x","imageID":"","ready": false, "restartCount": 3, "state": {"waiting": {"reason": "ContainerWaitingReason"}}},
                {"name":"b","image":"x","imageID":"","ready": false, "restartCount": 3, "state": {"terminated": {"reason": "ContainerTerminatedReason", "exitCode": 0}}}]}}));
        assert_eq!(cells(&p, now), ["test3", "0/2", "ContainerWaitingReason", "6", "<unknown>"]);

        let p = pod(json!({"metadata": {"name": "test5"}, "spec": {"containers": two},
            "status": {"phase": "podPhase", "reason": "podReason", "containerStatuses": [
                {"name":"a","image":"x","imageID":"","ready": true, "restartCount": 3, "state": {"running": {}}},
                {"name":"b","image":"x","imageID":"","ready": true, "restartCount": 3}]}}));
        assert_eq!(cells(&p, now), ["test5", "1/2", "podReason", "6", "<unknown>"]);

        // Completed + running, without and with the Ready condition.
        let base = json!({"metadata": {"name": "test6"}, "spec": {"containers": two},
            "status": {"phase": "Running", "containerStatuses": [
                {"name":"a","image":"x","imageID":"","ready": true, "restartCount": 3, "state": {"terminated": {"reason": "Completed", "exitCode": 0}}},
                {"name":"b","image":"x","imageID":"","ready": true, "restartCount": 3, "state": {"running": {}}}]}});
        assert_eq!(cells(&pod(base.clone()), now), ["test6", "1/2", "NotReady", "6", "<unknown>"]);
        let mut with_ready = base;
        with_ready["status"]["conditions"] = json!([{"type": "Ready", "status": "True"}]);
        assert_eq!(cells(&pod(with_ready), now), ["test6", "1/2", "Running", "6", "<unknown>"]);

        // Init container restarting.
        let p = pod(json!({"metadata": {"name": "test7"}, "spec": {"initContainers": one, "containers": one},
            "status": {"phase": "podPhase",
                "initContainerStatuses": [{"name":"a","image":"x","imageID":"","ready": false, "restartCount": 3, "state": {"running": {}},
                    "lastState": {"terminated": {"exitCode": 0, "finishedAt": ago(now, 10)}}}],
                "containerStatuses": [{"name":"a","image":"x","imageID":"","ready": false, "restartCount": 0, "state": {"waiting": {}}}]}}));
        assert_eq!(cells(&p, now), ["test7", "0/1", "Init:0/1", "3 (10s ago)", "<unknown>"]);

        // Two init containers, one completed (exit 0) with restarts, one restarting.
        let p = pod(json!({"metadata": {"name": "test10"}, "spec": {"initContainers": two, "containers": one},
            "status": {"phase": "podPhase",
                "initContainerStatuses": [
                    {"name":"a","image":"x","imageID":"","ready": false, "restartCount": 2, "state": {"terminated": {"exitCode": 0}},
                        "lastState": {"terminated": {"exitCode": 0, "finishedAt": ago(now, 120)}}},
                    {"name":"b","image":"x","imageID":"","ready": false, "restartCount": 3, "state": {"running": {}},
                        "lastState": {"terminated": {"exitCode": 0, "finishedAt": ago(now, 10)}}}],
                "containerStatuses": [{"name":"a","image":"x","imageID":"","ready": false, "state": {"waiting": {}}, "restartCount": 0}]}}));
        assert_eq!(cells(&p, now), ["test10", "0/1", "Init:1/2", "5 (10s ago)", "<unknown>"]);

        // Init done; container restarted 20s ago.
        let p = pod(json!({"metadata": {"name": "test11"}, "spec": {"initContainers": one, "containers": one},
            "status": {"phase": "Running",
                "initContainerStatuses": [{"name":"a","image":"x","imageID":"","ready": false, "restartCount": 2, "state": {"terminated": {"exitCode": 0}},
                    "lastState": {"terminated": {"exitCode": 0, "finishedAt": ago(now, 120)}}}],
                "containerStatuses": [{"name":"a","image":"x","imageID":"","ready": false, "restartCount": 4, "state": {"running": {}},
                    "lastState": {"terminated": {"exitCode": 0, "finishedAt": ago(now, 20)}}}]}}));
        assert_eq!(cells(&p, now), ["test11", "0/1", "Running", "4 (20s ago)", "<unknown>"]);

        // Two containers restarted 5d and 20d ago.
        let p = pod(json!({"metadata": {"name": "test14"}, "spec": {"containers": two},
            "status": {"phase": "Running", "containerStatuses": [
                {"name":"a","image":"x","imageID":"","ready": true, "restartCount": 6, "state": {"running": {}},
                    "lastState": {"terminated": {"exitCode": 0, "finishedAt": ago(now, 5 * 86400)}}},
                {"name":"b","image":"x","imageID":"","ready": true, "restartCount": 3, "state": {"running": {}},
                    "lastState": {"terminated": {"exitCode": 0, "finishedAt": ago(now, 20 * 86400)}}}]}}));
        assert_eq!(cells(&p, now), ["test14", "2/2", "Running", "9 (5d ago)", "<unknown>"]);
    }

    #[test]
    fn crashloop_terminating_and_wide_columns() {
        let now = Utc::now();
        let p = pod(json!({"metadata": {"name": "web", "creationTimestamp": ago(now, 95)},
            "spec": {"containers": [{"name": "a", "image": "x"}], "nodeName": "kind-control-plane"},
            "status": {"phase": "Running", "podIPs": [{"ip": "10.244.0.5"}], "containerStatuses": [
                {"name":"a","image":"x","imageID":"","ready": false, "restartCount": 3,
                 "state": {"waiting": {"reason": "CrashLoopBackOff"}},
                 "lastState": {"terminated": {"exitCode": 1, "finishedAt": ago(now, 45)}}}]}}));
        assert_eq!(
            print_pod(&p, now).cells,
            ["web", "0/1", "CrashLoopBackOff", "3 (45s ago)", "95s", "10.244.0.5", "kind-control-plane", "<none>", "<none>"]
        );
        let p = pod(json!({"metadata": {"name": "old", "deletionTimestamp": ago(now, 1)},
            "spec": {"containers": [{"name": "a", "image": "x"}]},
            "status": {"phase": "Running"}}));
        assert_eq!(print_pod(&p, now).cells[2], "Terminating");
        let p = pod(json!({"metadata": {"name": "job"}, "spec": {"containers": [{"name": "a", "image": "x"}]},
            "status": {"phase": "Succeeded", "containerStatuses": [
                {"name":"a","image":"x","imageID":"","ready": false, "restartCount": 0, "state": {"terminated": {"reason": "Completed", "exitCode": 0}}}]}}));
        assert_eq!(print_pod(&p, now).cells[2], "Completed");
    }

    #[test]
    fn other_kinds() {
        let now = Utc::now();
        let d: Deployment = serde_json::from_value(json!({"metadata": {"name": "web", "creationTimestamp": ago(now, 190)},
            "spec": {"replicas": 3, "selector": {}, "template": {}},
            "status": {"readyReplicas": 2, "updatedReplicas": 3, "availableReplicas": 2}})).unwrap();
        assert_eq!(print_deployment(&d, now).cells, ["web", "2/3", "3", "2", "3m10s"]);
        let s: Service = serde_json::from_value(json!({"metadata": {"name": "web"},
            "spec": {"type": "NodePort", "clusterIPs": ["10.96.0.10"], "ports": [{"port": 80, "nodePort": 30080, "protocol": "TCP"}]}})).unwrap();
        assert_eq!(print_service(&s, now).cells, ["web", "NodePort", "10.96.0.10", "<none>", "80:30080/TCP", "<unknown>"]);
        let s: Service = serde_json::from_value(json!({"metadata": {"name": "lb"}, "spec": {"type": "LoadBalancer", "ports": [{"port": 443}]}})).unwrap();
        assert_eq!(print_service(&s, now).cells[3..5], ["<pending>", "443/TCP"]);
        let n: Namespace = serde_json::from_value(json!({"metadata": {"name": "demo"}, "status": {"phase": "Active"}})).unwrap();
        assert_eq!(print_namespace(&n, now).cells, ["demo", "Active", "<unknown>"]);
        let e: Event = serde_json::from_value(json!({"metadata": {"name": "e1"}, "involvedObject": {"kind": "Pod", "name": "web"},
            "type": "Normal", "reason": "Pulled", "message": " pulled \n", "lastTimestamp": ago(now, 5)})).unwrap();
        assert_eq!(print_event(&e, now).0.cells, ["5s", "Normal", "Pulled", "pod/web", "pulled"]);
    }
}
