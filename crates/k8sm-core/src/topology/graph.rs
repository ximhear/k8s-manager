//! Box-and-line layout for the structure screen.
//!
//! Boxes sit in columns, left to right in the direction of ownership:
//!
//! * Physical: `Node | Pod`. An edge means "this Pod runs on this Node".
//! * Logical:  `Deployment | ReplicaSet (or other controller) | Pod | Service`.
//!   Solid edges are ownership (`metadata.ownerReferences`), dashed edges
//!   point from a Service to the Pods its label selector picks.
//!
//! Owners are centred on the things they own, so lines fan out without
//! crossing inside one tree. The layout is plain numbers (pixels) so it is
//! tested here and the view only draws it.

use super::{commands, logical, physical, selector_text, NodeInfo, PodInfo, Snapshot, UNSCHEDULED};
use crate::command::Command;
use std::collections::HashMap;

pub const BOX_W: f32 = 250.;
pub const BOX_H: f32 = 46.;
/// Vertical distance between rows in a column.
pub const ROW: f32 = BOX_H + 10.;
/// Horizontal gap between columns (where the lines run).
pub const COL_GAP: f32 = 90.;
/// Space above each namespace for its title.
pub const NS_HEADER: f32 = 30.;
/// Space between namespaces.
pub const NS_GAP: f32 = 24.;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoxKind {
    Node,
    Pod,
    Deployment,
    ReplicaSet,
    /// DaemonSet, StatefulSet, Job, a Node for static Pods, ...
    Controller,
    Service,
    /// A group with no object behind it (unscheduled Pods, an unreadable node).
    Placeholder,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Health {
    Good,
    Warn,
    Bad,
    Neutral,
}

#[derive(Debug, Clone, PartialEq)]
pub struct GBox {
    /// Stable id, also the GPUI element id (`topo-<kind>-<ns>/<name>`).
    pub id: String,
    pub kind: BoxKind,
    /// Small label above the name: `Pod`, `Deployment`, `DaemonSet`, ...
    pub kind_label: String,
    pub name: String,
    pub detail: String,
    pub health: Health,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    /// Run on click (read-only).
    pub describe: Option<Command>,
    /// More commands that show this box's relations, for the side panel.
    pub related: Vec<(String, Command)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EdgeKind {
    /// Owner -> owned, or Node -> Pod placed on it.
    Owns,
    /// Service -> Pod chosen by its selector.
    Selects,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GEdge {
    pub from: usize,
    pub to: usize,
    pub kind: EdgeKind,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Label {
    pub text: String,
    pub x: f32,
    pub y: f32,
    /// Command for this section (e.g. the namespace's workloads).
    pub command: Option<Command>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Graph {
    pub boxes: Vec<GBox>,
    pub edges: Vec<GEdge>,
    pub labels: Vec<Label>,
    pub width: f32,
    pub height: f32,
}

impl Graph {
    /// Line endpoints: from the side of `from` facing `to`, to the facing side of `to`.
    pub fn endpoints(&self, e: &GEdge) -> ((f32, f32), (f32, f32)) {
        let (a, b) = (&self.boxes[e.from], &self.boxes[e.to]);
        let (ay, by) = (a.y + a.h / 2., b.y + b.h / 2.);
        if a.x <= b.x {
            ((a.x + a.w, ay), (b.x, by))
        } else {
            ((a.x, ay), (b.x + b.w, by))
        }
    }

    pub fn find(&self, id: &str) -> Option<&GBox> {
        self.boxes.iter().find(|b| b.id == id)
    }

    fn push(&mut self, b: GBox) -> usize {
        self.width = self.width.max(b.x + b.w);
        self.height = self.height.max(b.y + b.h);
        self.boxes.push(b);
        self.boxes.len() - 1
    }

    fn edge(&mut self, from: usize, to: usize, kind: EdgeKind) {
        self.edges.push(GEdge { from, to, kind });
    }
}

fn col_x(col: usize) -> f32 {
    col as f32 * (BOX_W + COL_GAP)
}

fn pod_health(status: &str) -> Health {
    match status {
        "Running" => Health::Good,
        "Completed" | "Succeeded" => Health::Neutral,
        "Pending" | "ContainerCreating" | "PodInitializing" | "Terminating" => Health::Warn,
        s if s.starts_with("Init:") => Health::Warn,
        _ => Health::Bad,
    }
}

fn ratio_health(ready: i32, desired: i32) -> Health {
    if desired == 0 {
        Health::Neutral
    } else if ready >= desired {
        Health::Good
    } else if ready == 0 {
        Health::Bad
    } else {
        Health::Warn
    }
}

struct Ctx<'a> {
    context: &'a str,
}

impl Ctx<'_> {
    #[allow(clippy::too_many_arguments)]
    fn gbox(
        &self,
        id: String,
        kind: BoxKind,
        kind_label: &str,
        name: &str,
        detail: String,
        health: Health,
        col: usize,
        y: f32,
    ) -> GBox {
        GBox {
            id,
            kind,
            kind_label: kind_label.into(),
            name: name.into(),
            detail,
            health,
            x: col_x(col),
            y,
            w: BOX_W,
            h: BOX_H,
            describe: None,
            related: vec![],
        }
    }

    fn pod(&self, p: &PodInfo, col: usize, y: f32, show_ns: bool, show_node: bool) -> GBox {
        let mut detail = vec![p.status.clone(), p.ready.clone()];
        if show_node {
            detail.push(p.node.clone().map(|n| format!("node {n}")).unwrap_or_else(|| "node 없음".into()));
        } else if let Some(ip) = &p.ip {
            detail.push(ip.clone());
        }
        let name = if show_ns { format!("{}/{}", p.namespace, p.name) } else { p.name.clone() };
        let mut b = self.gbox(
            format!("topo-pod-{}/{}", p.namespace, p.name),
            BoxKind::Pod,
            "Pod",
            &name,
            detail.join(" · "),
            pod_health(&p.status),
            col,
            y,
        );
        b.describe = Some(commands::describe(self.context, Some(&p.namespace), "pod", &p.name));
        b.related = vec![
            ("이 Pod의 소유자".into(), commands::owner_of(self.context, &p.namespace, "pod", &p.name)),
            ("Pod가 있는 노드".into(), {
                let mut c = commands::pods_wide(self.context, Some(&p.namespace));
                c.argv.push(format!("--field-selector=metadata.name={}", p.name));
                c
            }),
        ];
        b
    }

    fn node(&self, n: &NodeInfo, scope: Option<&str>, y: f32, pods: usize) -> GBox {
        let roles = if n.roles.is_empty() { "worker".to_string() } else { n.roles.join(",") };
        let mut detail = vec![if n.ready { "Ready".to_string() } else { "NotReady".to_string() }];
        if n.unschedulable {
            detail.push("cordon".into());
        }
        if let Some(ip) = &n.internal_ip {
            detail.push(ip.clone());
        }
        if let Some(z) = &n.zone {
            detail.push(z.clone());
        }
        if let (Some(c), Some(m)) = (&n.cpu, &n.memory) {
            detail.push(format!("{c}CPU/{m}"));
        }
        detail.push(format!("Pod {pods}"));
        let health = if !n.ready {
            Health::Bad
        } else if n.unschedulable {
            Health::Warn
        } else {
            Health::Good
        };
        let mut b = self.gbox(format!("topo-node-{}", n.name), BoxKind::Node, &format!("Node · {roles}"), &n.name, detail.join(" · "), health, 0, y);
        b.describe = Some(commands::describe(self.context, None, "node", &n.name));
        b.related = vec![("이 노드의 Pod".into(), commands::pods_on_node(self.context, scope, &n.name))];
        b
    }
}

/// Pods grouped by their controller (kind, name); None for bare Pods.
type OwnerGroup<'a> = (Option<(String, String)>, Vec<&'a PodInfo>);

/// Place `count` rows starting at `top`; returns (row ys, centre).
fn rows(top: f32, count: usize) -> (Vec<f32>, f32) {
    let ys: Vec<f32> = (0..count.max(1)).map(|i| top + i as f32 * ROW).collect();
    let centre = (ys[0] + ys[ys.len() - 1]) / 2.;
    (ys, centre)
}

/// Node | Pod.
pub fn physical_graph(s: &Snapshot, context: &str) -> Graph {
    let cx = Ctx { context };
    let scope = s.namespace.as_deref();
    let mut g = Graph::default();
    let mut top = 0.;
    for group in physical(s) {
        let (ys, centre) = rows(top, group.pods.len());
        let owner = match group.node {
            Some(n) => cx.node(n, scope, centre, group.pods.len()),
            None if group.name == UNSCHEDULED => {
                let mut b = cx.gbox("topo-node-(unscheduled)".into(), BoxKind::Placeholder, "스케줄 대기", "노드 미배치 Pod", "describe의 Events에서 이유 확인".into(), Health::Warn, 0, centre);
                b.related = vec![("배치 안 된 Pod".into(), {
                    let mut c = commands::pods_wide(context, scope);
                    c.argv.push("--field-selector=status.phase=Pending".into());
                    c
                })];
                b
            }
            None => {
                let mut b = cx.gbox(format!("topo-node-{}", group.name), BoxKind::Placeholder, "Node (정보 없음)", &group.name, "권한이 없거나 삭제된 노드".into(), Health::Neutral, 0, centre);
                b.related = vec![("이 노드의 Pod".into(), commands::pods_on_node(context, scope, &group.name))];
                b
            }
        };
        let from = g.push(owner);
        for (p, y) in group.pods.iter().zip(&ys) {
            let to = g.push(cx.pod(p, 1, *y, scope.is_none(), false));
            g.edge(from, to, EdgeKind::Owns);
        }
        top = ys[ys.len() - 1] + ROW + NS_GAP / 2.;
    }
    g
}

/// Deployment | ReplicaSet/controller | Pod | Service, one band per namespace.
pub fn logical_graph(s: &Snapshot, context: &str) -> Graph {
    let cx = Ctx { context };
    let mut g = Graph::default();
    let mut top = 0.;
    for t in logical(s) {
        let ns = t.namespace.clone();
        g.labels.push(Label { text: format!("Namespace {ns}"), x: 0., y: top, command: Some(commands::workloads(context, Some(&ns))) });
        let band_top = top + NS_HEADER;
        let mut y = band_top;
        let mut pod_box: HashMap<&str, usize> = HashMap::new();

        for d in &t.deployments {
            let dep = d.deployment;
            let mut rs_boxes = vec![];
            for r in &d.replica_sets {
                let (ys, centre) = rows(y, r.pods.len());
                let rev = r.rs.revision.as_deref().map(|v| format!("rev {v} · ")).unwrap_or_default();
                let mut rb = cx.gbox(
                    format!("topo-rs-{ns}/{}", r.rs.name),
                    BoxKind::ReplicaSet,
                    "ReplicaSet",
                    &r.rs.name,
                    format!("{rev}{}/{} ready", r.rs.ready, r.rs.desired),
                    ratio_health(r.rs.ready, r.rs.desired),
                    1,
                    centre,
                );
                rb.describe = Some(commands::describe(context, Some(&ns), "replicaset", &r.rs.name));
                rb.related = vec![("이 ReplicaSet의 소유자".into(), commands::owner_of(context, &ns, "replicaset", &r.rs.name))];
                let ri = g.push(rb);
                for (p, py) in r.pods.iter().zip(&ys) {
                    let pi = g.push(cx.pod(p, 2, *py, false, true));
                    pod_box.insert(&p.name, pi);
                    g.edge(ri, pi, EdgeKind::Owns);
                }
                rs_boxes.push((ri, centre));
                y = ys[ys.len() - 1] + ROW;
            }
            let centre = if rs_boxes.is_empty() {
                let c = y;
                y += ROW;
                c
            } else {
                (rs_boxes[0].1 + rs_boxes[rs_boxes.len() - 1].1) / 2.
            };
            let mut detail = format!("{}/{} ready", dep.ready, dep.desired);
            if d.old_replica_sets > 0 {
                detail.push_str(&format!(" · 이전 RS {}", d.old_replica_sets));
            }
            let mut db = cx.gbox(format!("topo-dep-{ns}/{}", dep.name), BoxKind::Deployment, "Deployment", &dep.name, detail, ratio_health(dep.ready, dep.desired), 0, centre);
            db.describe = Some(commands::describe(context, Some(&ns), "deployment", &dep.name));
            db.related = vec![
                ("selector로 Pod 찾기".into(), commands::pods_by_selector(context, &ns, &dep.selector)),
                ("ReplicaSet 목록".into(), {
                    let mut c = commands::pods_by_selector(context, &ns, &dep.selector);
                    c.argv.retain(|a| a != "--show-labels");
                    if let Some(i) = c.argv.iter().position(|a| a == "pods") {
                        c.argv[i] = "replicasets".into();
                    }
                    c
                }),
                ("rollout 기록".into(), {
                    let mut c = commands::describe(context, Some(&ns), "deployment", &dep.name);
                    let i = c.argv.iter().position(|a| a == "describe").unwrap();
                    c.argv.splice(i..i + 2, ["rollout".to_string(), "history".into(), format!("deployment/{}", dep.name)]);
                    c.argv.pop();
                    c
                }),
            ];
            let di = g.push(db);
            for (ri, _) in rs_boxes {
                g.edge(di, ri, EdgeKind::Owns);
            }
            y += NS_GAP / 3.;
        }

        // Pods outside Deployments, grouped by their controller.
        let mut by_owner: Vec<OwnerGroup> = vec![];
        for p in &t.other_pods {
            let key = p.owner.as_ref().map(|o| (o.kind.clone(), o.name.clone()));
            match by_owner.iter_mut().find(|(k, _)| *k == key) {
                Some((_, v)) => v.push(p),
                None => by_owner.push((key, vec![p])),
            }
        }
        by_owner.sort_by_key(|(k, _)| k.is_none());
        for (owner, pods) in by_owner {
            let (ys, centre) = rows(y, pods.len());
            let oi = owner.map(|(kind, name)| {
                let mut b = cx.gbox(format!("topo-ctl-{ns}/{kind}/{name}"), BoxKind::Controller, &kind, &name, format!("Pod {}", pods.len()), Health::Neutral, 1, centre);
                let res = kind.to_lowercase();
                // Static Pods are "owned" by their Node, which is not namespaced.
                b.describe = Some(if kind == "Node" {
                    commands::describe(context, None, "node", &name)
                } else {
                    commands::describe(context, Some(&ns), &res, &name)
                });
                g.push(b)
            });
            for (p, py) in pods.iter().zip(&ys) {
                let pi = g.push(cx.pod(p, 2, *py, false, true));
                pod_box.insert(&p.name, pi);
                if let Some(oi) = oi {
                    g.edge(oi, pi, EdgeKind::Owns);
                }
            }
            y = ys[ys.len() - 1] + ROW + NS_GAP / 3.;
        }

        // Services to the right, as close as possible to the Pods they select.
        let mut svcs: Vec<(f32, &super::ServiceTree)> = t
            .services
            .iter()
            .map(|s| {
                let ys: Vec<f32> = s.pods.iter().filter_map(|p| pod_box.get(p.name.as_str())).map(|i| g.boxes[*i].y).collect();
                let want = if ys.is_empty() { f32::MAX } else { ys.iter().sum::<f32>() / ys.len() as f32 };
                (want, s)
            })
            .collect();
        svcs.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.service.name.cmp(&b.1.service.name)));
        let mut next = band_top;
        for (want, s) in svcs {
            let sy = if want == f32::MAX { next } else { want.max(next) };
            next = sy + ROW;
            let svc = s.service;
            let (detail, health) = if svc.selector.is_empty() {
                (format!("{} · selector 없음", svc.type_), Health::Neutral)
            } else if s.pods.is_empty() {
                (format!("{} · 맞는 Pod 없음", svc.type_), Health::Warn)
            } else {
                (format!("{} {} · {}", svc.type_, svc.ports, selector_text(&svc.selector)), Health::Good)
            };
            let mut b = cx.gbox(format!("topo-svc-{ns}/{}", svc.name), BoxKind::Service, "Service", &svc.name, detail, health, 3, sy);
            b.describe = Some(commands::describe(context, Some(&ns), "service", &svc.name));
            b.related = vec![("트래픽이 가는 Pod IP (EndpointSlice)".into(), commands::endpoints(context, &ns, &svc.name))];
            if !svc.selector.is_empty() {
                b.related.push(("selector로 Pod 찾기".into(), commands::pods_by_selector(context, &ns, &svc.selector)));
            }
            let si = g.push(b);
            for p in &s.pods {
                if let Some(pi) = pod_box.get(p.name.as_str()) {
                    g.edge(si, *pi, EdgeKind::Selects);
                }
            }
        }
        top = y.max(next) + NS_GAP;
    }
    g
}

#[cfg(test)]
mod tests {
    use super::super::tests_support::sample;
    use super::*;

    fn overlap(a: &GBox, b: &GBox) -> bool {
        a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h
    }

    fn no_overlaps(g: &Graph) {
        for (i, a) in g.boxes.iter().enumerate() {
            for b in &g.boxes[i + 1..] {
                assert!(!overlap(a, b), "{} overlaps {}", a.id, b.id);
            }
        }
    }

    #[test]
    fn physical_links_each_pod_to_its_node() {
        let s = sample();
        let g = physical_graph(&s, "kind-dev");
        no_overlaps(&g);
        let node = g.boxes.iter().position(|b| b.id == "topo-node-w2").unwrap();
        let mut on_w2: Vec<&str> = g.edges.iter().filter(|e| e.from == node).map(|e| g.boxes[e.to].name.as_str()).collect();
        on_w2.sort();
        assert_eq!(on_w2, ["demo/web-new-b", "demo/web-old-a"]);
        // Node centred on its Pods; lines go right.
        let ys: Vec<f32> = g.edges.iter().filter(|e| e.from == node).map(|e| g.boxes[e.to].y).collect();
        assert_eq!(g.boxes[node].y, (ys[0] + ys[1]) / 2.);
        let ((x1, _), (x2, _)) = g.endpoints(&g.edges[0]);
        assert!(x1 < x2);
        assert!(g.find("topo-node-(unscheduled)").is_some());
        assert_eq!(
            g.find("topo-node-w1").unwrap().describe.as_ref().unwrap().display(),
            "kubectl --context kind-dev describe node w1"
        );
    }

    #[test]
    fn logical_has_ownership_and_selector_edges() {
        let s = sample();
        let g = logical_graph(&s, "kind-dev");
        no_overlaps(&g);
        let idx = |id: &str| g.boxes.iter().position(|b| b.id == id).unwrap_or_else(|| panic!("{id}"));
        let has = |a: &str, b: &str, k: EdgeKind| g.edges.contains(&GEdge { from: idx(a), to: idx(b), kind: k });
        assert!(has("topo-dep-demo/web", "topo-rs-demo/web-new", EdgeKind::Owns));
        assert!(has("topo-rs-demo/web-new", "topo-pod-demo/web-new-a", EdgeKind::Owns));
        assert!(has("topo-svc-demo/web", "topo-pod-demo/web-old-a", EdgeKind::Selects));
        assert!(has("topo-ctl-kube-system/DaemonSet/kube-proxy", "topo-pod-kube-system/kube-proxy-x", EdgeKind::Owns));
        // Column order: Deployment < ReplicaSet < Pod < Service.
        let x = |id: &str| g.boxes[idx(id)].x;
        assert!(x("topo-dep-demo/web") < x("topo-rs-demo/web-new"));
        assert!(x("topo-rs-demo/web-new") < x("topo-pod-demo/web-new-a"));
        assert!(x("topo-pod-demo/web-new-a") < x("topo-svc-demo/web"));
        // Service -> Pod lines leave from the Service's left side.
        let e = g.edges.iter().find(|e| e.kind == EdgeKind::Selects).unwrap();
        let ((x1, _), (x2, _)) = g.endpoints(e);
        assert!(x1 > x2);
        assert_eq!(g.labels.iter().map(|l| l.text.as_str()).collect::<Vec<_>>(), ["Namespace demo", "Namespace kube-system"]);
        assert_eq!(g.find("topo-svc-demo/manual").unwrap().health, Health::Neutral);
    }

    #[test]
    fn related_commands_pass_policy_as_read_only() {
        use crate::policy::{check, Class, Origin, Selection};
        let sel = Selection { context: "kind-dev".into(), namespace: "default".into(), remote: false };
        let s = sample();
        for g in [physical_graph(&s, "kind-dev"), logical_graph(&s, "kind-dev")] {
            for b in &g.boxes {
                for c in b.describe.iter().chain(b.related.iter().map(|(_, c)| c)) {
                    let a = check(&c.argv, &sel, Origin::CommandPanel).unwrap_or_else(|e| panic!("{}: {e}", c.display()));
                    assert_eq!(a.class, Class::ReadOnly, "{}", c.display());
                    assert!(!a.changed(), "{}", c.display());
                }
            }
        }
        let dep = logical_graph(&s, "kind-dev");
        let rel: Vec<String> = dep.find("topo-dep-demo/web").unwrap().related.iter().map(|(_, c)| c.display()).collect();
        assert_eq!(rel[1], "kubectl --context kind-dev -n demo get replicasets -l app=web");
        assert_eq!(rel[2], "kubectl --context kind-dev -n demo rollout history deployment/web");
    }
}
