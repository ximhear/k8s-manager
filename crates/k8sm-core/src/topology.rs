//! The cluster structure screen: a snapshot of nodes and workloads, grouped
//! two ways.
//!
//! * Physical: which machine (Node) each Pod runs on. This is what
//!   `kubectl get pods -o wide` shows in its NODE column.
//! * Logical: how objects own and select each other inside a namespace.
//!   Deployment -> ReplicaSet -> Pod follows `metadata.ownerReferences`;
//!   Service -> Pod follows the Service's label selector.
//!
//! The snapshot is plain data filled in by k8sm-kube, so the grouping here is
//! unit-tested without a cluster.

use crate::command::Command;
use std::collections::BTreeMap;

pub mod graph;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NodeInfo {
    pub name: String,
    /// From `node-role.kubernetes.io/<role>` labels, e.g. `control-plane`.
    pub roles: Vec<String>,
    pub ready: bool,
    /// `kubectl cordon` was run: no new Pods are scheduled here.
    pub unschedulable: bool,
    pub kubelet_version: String,
    pub internal_ip: Option<String>,
    /// `topology.kubernetes.io/zone` (set on cloud clusters such as NKS).
    pub zone: Option<String>,
    /// `node.kubernetes.io/instance-type` (the server spec on cloud clusters).
    pub instance_type: Option<String>,
    pub os_image: Option<String>,
    pub cpu: Option<String>,
    pub memory: Option<String>,
    pub pod_cidr: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct OwnerRef {
    pub kind: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PodInfo {
    pub namespace: String,
    pub name: String,
    /// `spec.nodeName`; None until the scheduler picks a node.
    pub node: Option<String>,
    /// STATUS as `kubectl get pods` prints it (Running, Pending, CrashLoopBackOff, ...).
    pub status: String,
    /// READY as `kubectl get pods` prints it, e.g. `1/1`.
    pub ready: String,
    pub ip: Option<String>,
    pub labels: BTreeMap<String, String>,
    /// The controller ownerReference (ReplicaSet, DaemonSet, StatefulSet, Job, Node, ...).
    pub owner: Option<OwnerRef>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ReplicaSetInfo {
    pub namespace: String,
    pub name: String,
    pub owner: Option<OwnerRef>,
    pub desired: i32,
    pub ready: i32,
    /// `deployment.kubernetes.io/revision`.
    pub revision: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DeploymentInfo {
    pub namespace: String,
    pub name: String,
    pub desired: i32,
    pub ready: i32,
    /// `spec.selector.matchLabels`.
    pub selector: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ServiceInfo {
    pub namespace: String,
    pub name: String,
    pub type_: String,
    pub cluster_ip: String,
    /// PORT(S) as `kubectl get svc` prints it.
    pub ports: String,
    /// `spec.selector`; empty means the Service has no selector (manual Endpoints).
    pub selector: BTreeMap<String, String>,
}

/// Everything the structure screen shows, read in one go.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Snapshot {
    /// None: all namespaces. Some(ns): only that namespace (nodes are always all).
    pub namespace: Option<String>,
    pub nodes: Vec<NodeInfo>,
    pub pods: Vec<PodInfo>,
    pub replica_sets: Vec<ReplicaSetInfo>,
    pub deployments: Vec<DeploymentInfo>,
    pub services: Vec<ServiceInfo>,
    /// Parts that could not be read (e.g. nodes forbidden by RBAC).
    pub warnings: Vec<String>,
}

// ---- physical ----------------------------------------------------------

/// One box in the physical view: a node and the Pods on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeGroup<'a> {
    /// None for Pods that are not scheduled yet (or whose node is unknown).
    pub node: Option<&'a NodeInfo>,
    /// The node name; for the unscheduled group, a label.
    pub name: String,
    pub pods: Vec<&'a PodInfo>,
}

fn role_rank(n: &NodeInfo) -> u8 {
    if n.roles.iter().any(|r| r == "control-plane" || r == "master") {
        0
    } else {
        1
    }
}

/// Group Pods by node: control-plane nodes first, then workers by name, then
/// Pods with no node. Pods inside a group are sorted by namespace and name.
pub fn physical(s: &Snapshot) -> Vec<NodeGroup<'_>> {
    let mut nodes: Vec<&NodeInfo> = s.nodes.iter().collect();
    nodes.sort_by(|a, b| role_rank(a).cmp(&role_rank(b)).then(a.name.cmp(&b.name)));
    let mut groups: Vec<NodeGroup> = nodes
        .iter()
        .map(|n| NodeGroup { node: Some(*n), name: n.name.clone(), pods: vec![] })
        .collect();
    let mut unknown: BTreeMap<String, Vec<&PodInfo>> = BTreeMap::new();
    let mut pending: Vec<&PodInfo> = vec![];
    for p in &s.pods {
        match &p.node {
            Some(n) => match groups.iter_mut().find(|g| &g.name == n) {
                Some(g) => g.pods.push(p),
                // Node not readable (RBAC) or already gone: still show where the Pod says it runs.
                None => unknown.entry(n.clone()).or_default().push(p),
            },
            None => pending.push(p),
        }
    }
    groups.extend(unknown.into_iter().map(|(name, pods)| NodeGroup { node: None, name, pods }));
    if !pending.is_empty() {
        groups.push(NodeGroup { node: None, name: UNSCHEDULED.into(), pods: pending });
    }
    for g in &mut groups {
        g.pods.sort_by(|a, b| (&a.namespace, &a.name).cmp(&(&b.namespace, &b.name)));
    }
    groups
}

/// Label of the group of Pods that have no node yet.
pub const UNSCHEDULED: &str = "(아직 노드에 배치되지 않음)";

// ---- logical -----------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RsTree<'a> {
    pub rs: &'a ReplicaSetInfo,
    pub pods: Vec<&'a PodInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeploymentTree<'a> {
    pub deployment: &'a DeploymentInfo,
    /// ReplicaSets that still want or have Pods, newest revision first.
    pub replica_sets: Vec<RsTree<'a>>,
    /// Older ReplicaSets scaled to 0 and kept for `kubectl rollout undo`.
    pub old_replica_sets: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceTree<'a> {
    pub service: &'a ServiceInfo,
    /// Pods the selector matches (what becomes the Service's Endpoints).
    pub pods: Vec<&'a PodInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamespaceTree<'a> {
    pub namespace: String,
    pub deployments: Vec<DeploymentTree<'a>>,
    pub services: Vec<ServiceTree<'a>>,
    /// Pods not owned through a Deployment (DaemonSet, StatefulSet, Job,
    /// static Pods, bare Pods, or a ReplicaSet without a Deployment).
    pub other_pods: Vec<&'a PodInfo>,
}

impl NamespaceTree<'_> {
    pub fn is_empty(&self) -> bool {
        self.deployments.is_empty() && self.services.is_empty() && self.other_pods.is_empty()
    }
}

/// True when every selector label is on the Pod. An empty selector matches nothing.
pub fn selects(selector: &BTreeMap<String, String>, labels: &BTreeMap<String, String>) -> bool {
    !selector.is_empty() && selector.iter().all(|(k, v)| labels.get(k) == Some(v))
}

/// `k=v,k2=v2` as used by `kubectl get pods -l`.
pub fn selector_text(selector: &BTreeMap<String, String>) -> String {
    selector.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join(",")
}

fn owned_by(owner: &Option<OwnerRef>, kind: &str, name: &str) -> bool {
    owner.as_ref().is_some_and(|o| o.kind == kind && o.name == name)
}

fn revision_num(rs: &ReplicaSetInfo) -> i64 {
    rs.revision.as_deref().and_then(|r| r.parse().ok()).unwrap_or(0)
}

/// Build the ownership tree per namespace, sorted by name. Namespaces with
/// nothing to show are left out.
pub fn logical(s: &Snapshot) -> Vec<NamespaceTree<'_>> {
    let mut namespaces: Vec<String> = s
        .pods
        .iter()
        .map(|p| &p.namespace)
        .chain(s.deployments.iter().map(|d| &d.namespace))
        .chain(s.services.iter().map(|x| &x.namespace))
        .chain(s.replica_sets.iter().map(|r| &r.namespace))
        .cloned()
        .collect();
    namespaces.sort();
    namespaces.dedup();

    let mut out = vec![];
    for ns in namespaces {
        let pods: Vec<&PodInfo> = {
            let mut v: Vec<&PodInfo> = s.pods.iter().filter(|p| p.namespace == ns).collect();
            v.sort_by(|a, b| a.name.cmp(&b.name));
            v
        };
        let rss: Vec<&ReplicaSetInfo> = s.replica_sets.iter().filter(|r| r.namespace == ns).collect();
        let mut claimed: Vec<&str> = vec![];

        let mut deps: Vec<&DeploymentInfo> = s.deployments.iter().filter(|d| d.namespace == ns).collect();
        deps.sort_by(|a, b| a.name.cmp(&b.name));
        let mut deployments = vec![];
        for d in deps {
            let mut mine: Vec<&ReplicaSetInfo> = rss.iter().copied().filter(|r| owned_by(&r.owner, "Deployment", &d.name)).collect();
            mine.sort_by(|a, b| revision_num(b).cmp(&revision_num(a)).then(a.name.cmp(&b.name)));
            let mut trees = vec![];
            let mut old = 0;
            for rs in mine {
                let rs_pods: Vec<&PodInfo> = pods.iter().copied().filter(|p| owned_by(&p.owner, "ReplicaSet", &rs.name)).collect();
                claimed.extend(rs_pods.iter().map(|p| p.name.as_str()));
                if rs.desired == 0 && rs_pods.is_empty() {
                    old += 1;
                } else {
                    trees.push(RsTree { rs, pods: rs_pods });
                }
            }
            deployments.push(DeploymentTree { deployment: d, replica_sets: trees, old_replica_sets: old });
        }

        let mut svcs: Vec<&ServiceInfo> = s.services.iter().filter(|x| x.namespace == ns).collect();
        svcs.sort_by(|a, b| a.name.cmp(&b.name));
        let services = svcs
            .into_iter()
            .map(|svc| ServiceTree {
                service: svc,
                pods: pods.iter().copied().filter(|p| selects(&svc.selector, &p.labels)).collect(),
            })
            .collect();

        let other_pods = pods.iter().copied().filter(|p| !claimed.contains(&p.name.as_str())).collect();
        let tree = NamespaceTree { namespace: ns, deployments, services, other_pods };
        if !tree.is_empty() {
            out.push(tree);
        }
    }
    out
}

// ---- equivalent commands -----------------------------------------------

/// The kubectl commands that print what each view shows.
pub mod commands {
    use super::*;

    fn base(context: &str) -> Vec<String> {
        vec!["kubectl".into(), "--context".into(), context.into()]
    }

    /// `kubectl --context C [-n NS] VERB RESOURCE [-A] REST...`
    fn scoped(context: &str, namespace: Option<&str>, rest: &[&str]) -> Command {
        let mut v = base(context);
        if let Some(ns) = namespace {
            v.extend(["-n".into(), ns.into()]);
        }
        let (head, tail) = rest.split_at(rest.len().min(2));
        v.extend(head.iter().map(|s| s.to_string()));
        if namespace.is_none() {
            v.push("-A".into());
        }
        v.extend(tail.iter().map(|s| s.to_string()));
        Command { argv: v }
    }

    fn cmd(v: Vec<String>, rest: &[&str]) -> Command {
        let mut v = v;
        v.extend(rest.iter().map(|s| s.to_string()));
        Command { argv: v }
    }

    /// Machines in the cluster.
    pub fn nodes(context: &str) -> Command {
        cmd(base(context), &["get", "nodes", "-o", "wide"])
    }

    /// Pods with their NODE column.
    pub fn pods_wide(context: &str, namespace: Option<&str>) -> Command {
        scoped(context, namespace, &["get", "pods", "-o", "wide"])
    }

    /// Pods on one node.
    pub fn pods_on_node(context: &str, namespace: Option<&str>, node: &str) -> Command {
        let mut c = scoped(context, namespace, &["get", "pods", "-o", "wide", "--field-selector"]);
        c.argv.push(format!("spec.nodeName={node}"));
        c
    }

    /// The objects of the logical view in one list.
    pub fn workloads(context: &str, namespace: Option<&str>) -> Command {
        scoped(context, namespace, &["get", "deployments,replicasets,pods,services", "-o", "wide"])
    }

    /// Pods a Deployment or Service selector picks.
    pub fn pods_by_selector(context: &str, namespace: &str, selector: &BTreeMap<String, String>) -> Command {
        scoped(context, Some(namespace), &["get", "pods", "-l", &selector_text(selector), "--show-labels"])
    }

    /// The Pod IPs a Service actually sends traffic to.
    pub fn endpoints(context: &str, namespace: &str, service: &str) -> Command {
        scoped(context, Some(namespace), &["get", "endpointslices", "-l", &format!("kubernetes.io/service-name={service}")])
    }

    /// Who owns a Pod (or ReplicaSet).
    pub fn owner_of(context: &str, namespace: &str, kind: &str, name: &str) -> Command {
        scoped(
            context,
            Some(namespace),
            &["get", kind, name, "-o", "jsonpath={.metadata.ownerReferences[0].kind}/{.metadata.ownerReferences[0].name}"],
        )
    }

    /// `kubectl describe` for any object in the views. `namespace` is None for nodes.
    pub fn describe(context: &str, namespace: Option<&str>, kind: &str, name: &str) -> Command {
        let mut v = base(context);
        if let Some(ns) = namespace {
            v.extend(["-n".into(), ns.into()]);
        }
        cmd(v, &["describe", kind, name])
    }

}

#[cfg(test)]
mod tests {
    use super::tests_support::*;
    use super::*;

    #[test]
    fn physical_groups_by_node_control_plane_first() {
        let s = sample();
        let g = physical(&s);
        let names: Vec<&str> = g.iter().map(|g| g.name.as_str()).collect();
        assert_eq!(names, ["cp", "w1", "w2", "w9", UNSCHEDULED]);
        assert_eq!(g[0].pods[0].name, "kube-proxy-x");
        let w2: Vec<&str> = g[2].pods.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(w2, ["web-new-b", "web-old-a"]);
        assert!(g[3].node.is_none(), "unknown node keeps its name but has no info");
        assert_eq!(g[4].pods[0].name, "pending-1");
    }

    #[test]
    fn logical_follows_owner_references_and_selectors() {
        let s = sample();
        let t = logical(&s);
        assert_eq!(t.iter().map(|n| n.namespace.as_str()).collect::<Vec<_>>(), ["demo", "kube-system"]);
        let demo = &t[0];
        let d = &demo.deployments[0];
        assert_eq!(d.deployment.name, "web");
        // Newest revision first; the empty old one is only counted.
        let rs: Vec<&str> = d.replica_sets.iter().map(|r| r.rs.name.as_str()).collect();
        assert_eq!(rs, ["web-new", "web-old"]);
        assert_eq!(d.old_replica_sets, 1);
        assert_eq!(d.replica_sets[0].pods.len(), 2);
        // Service selector picks every app=web Pod, old revision included.
        let web = demo.services.iter().find(|x| x.service.name == "web").unwrap();
        assert_eq!(web.pods.len(), 3);
        let manual = demo.services.iter().find(|x| x.service.name == "manual").unwrap();
        assert!(manual.pods.is_empty(), "no selector selects nothing");
        let other: Vec<&str> = demo.other_pods.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(other, ["on-gone-node", "pending-1"]);
        assert_eq!(t[1].other_pods[0].owner.as_ref().unwrap().kind, "DaemonSet");
    }

    #[test]
    fn selector_needs_every_label() {
        let sel = labels(&[("app", "web"), ("tier", "fe")]);
        assert!(selects(&sel, &labels(&[("app", "web"), ("tier", "fe"), ("x", "y")])));
        assert!(!selects(&sel, &labels(&[("app", "web")])));
        assert_eq!(selector_text(&sel), "app=web,tier=fe");
    }

    #[test]
    fn equivalent_commands() {
        assert_eq!(commands::nodes("kind-dev").display(), "kubectl --context kind-dev get nodes -o wide");
        assert_eq!(commands::pods_wide("kind-dev", None).display(), "kubectl --context kind-dev get pods -A -o wide");
        assert_eq!(
            commands::pods_on_node("kind-dev", Some("demo"), "w1").display(),
            "kubectl --context kind-dev -n demo get pods -o wide --field-selector spec.nodeName=w1"
        );
        assert_eq!(
            commands::workloads("kind-dev", Some("demo")).short_display(),
            "kubectl get deployments,replicasets,pods,services -o wide"
        );
        assert_eq!(
            commands::pods_by_selector("kind-dev", "demo", &labels(&[("app", "web")])).display(),
            "kubectl --context kind-dev -n demo get pods -l app=web --show-labels"
        );
        assert_eq!(commands::describe("kind-dev", None, "node", "w1").display(), "kubectl --context kind-dev describe node w1");
        assert_eq!(
            commands::owner_of("kind-dev", "demo", "pod", "web-1").display(),
            "kubectl --context kind-dev -n demo get pod web-1 -o 'jsonpath={.metadata.ownerReferences[0].kind}/{.metadata.ownerReferences[0].name}'"
        );
    }

    #[test]
    fn read_commands_pass_policy_unchanged() {
        use crate::policy::{check, Class, Origin, Selection};
        let sel = Selection { context: "kind-dev".into(), namespace: "default".into(), remote: false };
        for c in [
            commands::nodes("kind-dev"),
            commands::pods_wide("kind-dev", None),
            commands::workloads("kind-dev", Some("demo")),
            commands::describe("kind-dev", None, "node", "w1"),
            commands::describe("kind-dev", Some("demo"), "replicaset", "web-new"),
            commands::endpoints("kind-dev", "demo", "web"),
        ] {
            let a = check(&c.argv, &sel, Origin::CommandPanel).unwrap();
            assert_eq!(a.class, Class::ReadOnly, "{}", c.display());
            assert!(!a.changed(), "{}", c.display());
        }
    }
}

#[cfg(test)]
pub(crate) mod tests_support {
    use super::*;

    pub fn labels(kv: &[(&str, &str)]) -> BTreeMap<String, String> {
        kv.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    pub fn pod(ns: &str, name: &str, node: Option<&str>, owner: Option<(&str, &str)>, l: &[(&str, &str)]) -> PodInfo {
        PodInfo {
            namespace: ns.into(),
            name: name.into(),
            node: node.map(String::from),
            status: "Running".into(),
            ready: "1/1".into(),
            ip: None,
            labels: labels(l),
            owner: owner.map(|(k, n)| OwnerRef { kind: k.into(), name: n.into() }),
        }
    }

    pub fn sample() -> Snapshot {
        Snapshot {
            namespace: None,
            nodes: vec![
                NodeInfo { name: "w2".into(), ready: true, ..Default::default() },
                NodeInfo { name: "cp".into(), roles: vec!["control-plane".into()], ready: true, ..Default::default() },
                NodeInfo { name: "w1".into(), ready: true, ..Default::default() },
            ],
            pods: vec![
                pod("demo", "web-new-a", Some("w1"), Some(("ReplicaSet", "web-new")), &[("app", "web")]),
                pod("demo", "web-new-b", Some("w2"), Some(("ReplicaSet", "web-new")), &[("app", "web")]),
                pod("demo", "web-old-a", Some("w2"), Some(("ReplicaSet", "web-old")), &[("app", "web")]),
                pod("demo", "pending-1", None, None, &[]),
                pod("demo", "on-gone-node", Some("w9"), None, &[]),
                pod("kube-system", "kube-proxy-x", Some("cp"), Some(("DaemonSet", "kube-proxy")), &[("k8s-app", "kube-proxy")]),
            ],
            replica_sets: vec![
                ReplicaSetInfo { namespace: "demo".into(), name: "web-old".into(), owner: Some(OwnerRef { kind: "Deployment".into(), name: "web".into() }), desired: 0, ready: 1, revision: Some("1".into()) },
                ReplicaSetInfo { namespace: "demo".into(), name: "web-new".into(), owner: Some(OwnerRef { kind: "Deployment".into(), name: "web".into() }), desired: 2, ready: 2, revision: Some("2".into()) },
                ReplicaSetInfo { namespace: "demo".into(), name: "web-older".into(), owner: Some(OwnerRef { kind: "Deployment".into(), name: "web".into() }), desired: 0, ready: 0, revision: Some("0".into()) },
            ],
            deployments: vec![DeploymentInfo { namespace: "demo".into(), name: "web".into(), desired: 2, ready: 2, selector: labels(&[("app", "web")]) }],
            services: vec![
                ServiceInfo { namespace: "demo".into(), name: "web".into(), type_: "ClusterIP".into(), cluster_ip: "10.96.0.10".into(), ports: "80/TCP".into(), selector: labels(&[("app", "web")]) },
                ServiceInfo { namespace: "demo".into(), name: "manual".into(), type_: "ClusterIP".into(), cluster_ip: "10.96.0.11".into(), ports: "80/TCP".into(), selector: BTreeMap::new() },
            ],
            warnings: vec![],
        }
    }

}
