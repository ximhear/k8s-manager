//! Reads one [`Snapshot`] for the cluster structure screen. Read-only: plain
//! `list` calls, the same requests `kubectl get` makes.

use crate::printers;
use chrono::Utc;
use k8s_openapi::api::apps::v1::{Deployment, ReplicaSet};
use k8s_openapi::api::core::v1::{Node, Pod, Service};
use k8s_openapi::apimachinery::pkg::api::resource::Quantity;
use k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta;
use k8sm_core::topology::{DeploymentInfo, NodeInfo, OwnerRef, PodInfo, ReplicaSetInfo, ServiceInfo, Snapshot};
use kube::api::{Api, ListParams};
use kube::{Client, Resource};
use serde::de::DeserializeOwned;
use std::fmt::Debug;

fn api<K>(client: &Client, namespace: Option<&str>) -> Api<K>
where
    K: Resource<Scope = k8s_openapi::NamespaceResourceScope> + Clone + DeserializeOwned + Debug,
    K::DynamicType: Default,
{
    match namespace {
        Some(ns) => Api::namespaced(client.clone(), ns),
        None => Api::all(client.clone()),
    }
}

async fn list<K>(api: Api<K>) -> Result<Vec<K>, String>
where
    K: Resource + Clone + DeserializeOwned + Debug,
{
    api.list(&ListParams::default()).await.map(|l| l.items).map_err(|e| e.to_string())
}

/// Read everything at once. Nodes may be forbidden (namespace-scoped RBAC on
/// shared clusters); that becomes a warning instead of a failure. Pods are
/// required: without them neither view means anything.
pub async fn load(client: Client, namespace: Option<&str>) -> Result<Snapshot, String> {
    let (nodes, pods, rss, deps, svcs) = tokio::join!(
        list(Api::<Node>::all(client.clone())),
        list(api::<Pod>(&client, namespace)),
        list(api::<ReplicaSet>(&client, namespace)),
        list(api::<Deployment>(&client, namespace)),
        list(api::<Service>(&client, namespace)),
    );
    let mut warnings = vec![];
    let nodes = soft(&mut warnings, "nodes", nodes);
    let rss = soft(&mut warnings, "replicasets", rss);
    let deps = soft(&mut warnings, "deployments", deps);
    let svcs = soft(&mut warnings, "services", svcs);
    let pods = pods.map_err(|e| format!("pods 를 읽지 못했습니다: {e}"))?;
    let now = Utc::now();
    Ok(Snapshot {
        namespace: namespace.map(String::from),
        nodes: nodes.iter().map(node_info).collect(),
        pods: pods.iter().map(|p| pod_info(p, now)).collect(),
        replica_sets: rss.iter().map(rs_info).collect(),
        deployments: deps.iter().map(deployment_info).collect(),
        services: svcs.iter().map(|s| service_info(s, now)).collect(),
        warnings,
    })
}

fn soft<T>(warnings: &mut Vec<String>, what: &str, r: Result<Vec<T>, String>) -> Vec<T> {
    r.unwrap_or_else(|e| {
        warnings.push(format!("{what} 을(를) 읽지 못했습니다: {e}"));
        vec![]
    })
}

fn controller(meta: &ObjectMeta) -> Option<OwnerRef> {
    let refs = meta.owner_references.as_ref()?;
    refs.iter()
        .find(|r| r.controller == Some(true))
        .or_else(|| refs.first())
        .map(|r| OwnerRef { kind: r.kind.clone(), name: r.name.clone() })
}

/// `8023104Ki` -> `7.7Gi`; other values as they are.
pub fn human_memory(q: &Quantity) -> String {
    let s = q.0.as_str();
    let (num, mult) = if let Some(n) = s.strip_suffix("Ki") {
        (n, 1024f64)
    } else if let Some(n) = s.strip_suffix("Mi") {
        (n, 1024f64 * 1024.)
    } else if let Some(n) = s.strip_suffix("Gi") {
        (n, 1024f64 * 1024. * 1024.)
    } else {
        return s.to_string();
    };
    match num.parse::<f64>() {
        Ok(v) => format!("{:.1}Gi", v * mult / (1024. * 1024. * 1024.)),
        Err(_) => s.to_string(),
    }
}

pub fn node_info(n: &Node) -> NodeInfo {
    let labels = n.metadata.labels.clone().unwrap_or_default();
    let mut roles: Vec<String> = labels
        .keys()
        .filter_map(|k| k.strip_prefix("node-role.kubernetes.io/"))
        .filter(|r| !r.is_empty())
        .map(String::from)
        .collect();
    if let Some(r) = labels.get("kubernetes.io/role") {
        roles.push(r.clone());
    }
    roles.sort();
    roles.dedup();
    let status = n.status.clone().unwrap_or_default();
    let spec = n.spec.clone().unwrap_or_default();
    let ready = status
        .conditions
        .as_ref()
        .and_then(|c| c.iter().find(|c| c.type_ == "Ready"))
        .is_some_and(|c| c.status == "True");
    let cap = status.capacity.clone().unwrap_or_default();
    NodeInfo {
        name: n.metadata.name.clone().unwrap_or_default(),
        roles,
        ready,
        unschedulable: spec.unschedulable.unwrap_or(false),
        kubelet_version: status.node_info.as_ref().map(|i| i.kubelet_version.clone()).unwrap_or_default(),
        internal_ip: status
            .addresses
            .as_ref()
            .and_then(|a| a.iter().find(|a| a.type_ == "InternalIP"))
            .map(|a| a.address.clone()),
        zone: labels
            .get("topology.kubernetes.io/zone")
            .or_else(|| labels.get("failure-domain.beta.kubernetes.io/zone"))
            .cloned(),
        instance_type: labels
            .get("node.kubernetes.io/instance-type")
            .or_else(|| labels.get("beta.kubernetes.io/instance-type"))
            .cloned(),
        os_image: status.node_info.as_ref().map(|i| i.os_image.clone()),
        cpu: cap.get("cpu").map(|q| q.0.clone()),
        memory: cap.get("memory").map(human_memory),
        pod_cidr: spec.pod_cidr.clone(),
    }
}

pub fn pod_info(p: &Pod, now: chrono::DateTime<Utc>) -> PodInfo {
    let row = printers::print_pod(p, now);
    let cell = |i: usize| row.cells.get(i).cloned().unwrap_or_default();
    PodInfo {
        namespace: p.metadata.namespace.clone().unwrap_or_default(),
        name: row.name.clone(),
        node: p.spec.as_ref().and_then(|s| s.node_name.clone()).filter(|n| !n.is_empty()),
        status: cell(2),
        ready: cell(1),
        ip: p.status.as_ref().and_then(|s| s.pod_ip.clone()),
        labels: p.metadata.labels.clone().unwrap_or_default(),
        owner: controller(&p.metadata),
    }
}

pub fn rs_info(r: &ReplicaSet) -> ReplicaSetInfo {
    ReplicaSetInfo {
        namespace: r.metadata.namespace.clone().unwrap_or_default(),
        name: r.metadata.name.clone().unwrap_or_default(),
        owner: controller(&r.metadata),
        desired: r.spec.as_ref().and_then(|s| s.replicas).unwrap_or(1),
        ready: r.status.as_ref().and_then(|s| s.ready_replicas).unwrap_or(0),
        revision: r
            .metadata
            .annotations
            .as_ref()
            .and_then(|a| a.get("deployment.kubernetes.io/revision"))
            .cloned(),
    }
}

pub fn deployment_info(d: &Deployment) -> DeploymentInfo {
    let spec = d.spec.clone().unwrap_or_default();
    DeploymentInfo {
        namespace: d.metadata.namespace.clone().unwrap_or_default(),
        name: d.metadata.name.clone().unwrap_or_default(),
        desired: spec.replicas.unwrap_or(1),
        ready: d.status.as_ref().and_then(|s| s.ready_replicas).unwrap_or(0),
        selector: spec.selector.match_labels.unwrap_or_default(),
    }
}

pub fn service_info(s: &Service, now: chrono::DateTime<Utc>) -> ServiceInfo {
    let row = printers::print_service(s, now);
    let cell = |i: usize| row.cells.get(i).cloned().unwrap_or_default();
    ServiceInfo {
        namespace: s.metadata.namespace.clone().unwrap_or_default(),
        name: row.name.clone(),
        type_: cell(1),
        cluster_ip: cell(2),
        ports: cell(4),
        selector: s.spec.as_ref().and_then(|sp| sp.selector.clone()).unwrap_or_default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn from_json<T: DeserializeOwned>(v: serde_json::Value) -> T {
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn node_roles_zone_and_capacity() {
        let n: Node = from_json(serde_json::json!({
            "metadata": {"name": "kind-control-plane", "labels": {
                "node-role.kubernetes.io/control-plane": "",
                "topology.kubernetes.io/zone": "KR-1",
                "node.kubernetes.io/instance-type": "s2-g3"
            }},
            "spec": {"podCIDR": "10.244.0.0/24", "unschedulable": true},
            "status": {
                "conditions": [{"type": "Ready", "status": "True"}],
                "addresses": [{"type": "Hostname", "address": "h"}, {"type": "InternalIP", "address": "172.18.0.2"}],
                "capacity": {"cpu": "8", "memory": "8023104Ki"},
                "nodeInfo": {"kubeletVersion": "v1.33.1", "osImage": "Debian", "architecture": "arm64",
                    "bootID": "", "containerRuntimeVersion": "", "kernelVersion": "", "kubeProxyVersion": "",
                    "machineID": "", "operatingSystem": "linux", "systemUUID": ""}
            }
        }));
        let i = node_info(&n);
        assert_eq!(i.roles, ["control-plane"]);
        assert!(i.ready && i.unschedulable);
        assert_eq!(i.internal_ip.as_deref(), Some("172.18.0.2"));
        assert_eq!(i.zone.as_deref(), Some("KR-1"));
        assert_eq!(i.instance_type.as_deref(), Some("s2-g3"));
        assert_eq!(i.memory.as_deref(), Some("7.7Gi"));
        assert_eq!(i.cpu.as_deref(), Some("8"));
        assert_eq!(i.kubelet_version, "v1.33.1");
    }

    #[test]
    fn pod_owner_and_node() {
        let p: Pod = from_json(serde_json::json!({
            "metadata": {"name": "web-7d9-abc", "namespace": "demo", "labels": {"app": "web"},
                "ownerReferences": [{"apiVersion": "apps/v1", "kind": "ReplicaSet", "name": "web-7d9", "uid": "u", "controller": true}]},
            "spec": {"nodeName": "kind-worker", "containers": [{"name": "web"}]},
            "status": {"phase": "Pending", "podIP": "10.244.1.5"}
        }));
        let i = pod_info(&p, Utc::now());
        assert_eq!(i.node.as_deref(), Some("kind-worker"));
        assert_eq!(i.owner, Some(OwnerRef { kind: "ReplicaSet".into(), name: "web-7d9".into() }));
        assert_eq!(i.status, "Pending");
        assert_eq!(i.ready, "0/1");
        assert_eq!(i.labels.get("app").map(String::as_str), Some("web"));
    }
}
