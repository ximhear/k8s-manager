//! The cluster structure screen ("클러스터 구조").
//!
//! Physical tab: Nodes (machines) and the Pods placed on each.
//! Logical tab: per namespace, Deployment -> ReplicaSet -> Pod ownership and
//! Service -> Pod selection. Clicking anything runs `kubectl describe` for it
//! (read-only) and shows the exact command, so the picture can be rebuilt
//! from a terminal.

use super::{AppView, Screen, MONO};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{h_flex, v_flex, ActiveTheme, Disableable, Sizable};
use gpui_kit::prelude::*;
use gpui_kit::*;
use gpui_kit::base::TestSupportExt;
use k8sm_core::app_state::{Event, RunPurpose, TopologyStatus};
use k8sm_core::command::Command;
use k8sm_core::topology::{self, commands, NodeGroup, NodeInfo, PodInfo, Snapshot};
use std::time::{Duration, Instant};

/// How often the open screen re-reads the cluster.
pub const REFRESH_EVERY: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TopoTab {
    Physical,
    Logical,
}

fn eid(s: String) -> ElementId {
    ElementId::Name(s.into())
}

fn status_color(status: &str, theme: &gpui_kit::component::Theme) -> Hsla {
    match status {
        "Running" => theme.success,
        "Completed" | "Succeeded" => theme.muted_foreground,
        "Pending" | "ContainerCreating" | "PodInitializing" | "Terminating" => theme.warning,
        s if s.starts_with("Init:") => theme.warning,
        _ => theme.danger,
    }
}

impl AppView {
    pub(super) fn open_topology(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.screen = Screen::Topology;
        self.create = None;
        self.refresh_topology(window, cx);
    }

    pub(super) fn refresh_topology(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.topo_requested = Some(Instant::now());
        self.dispatch(Event::RefreshTopology, window, cx);
    }

    /// Called every second: keep the open screen fresh.
    pub(super) fn tick_topology(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.screen == Screen::Topology && self.topo_requested.is_none_or(|t| t.elapsed() >= REFRESH_EVERY) {
            self.refresh_topology(window, cx);
        }
    }

    fn describe_topo(&mut self, command: Command, window: &mut Window, cx: &mut Context<Self>) {
        self.dispatch(Event::RunReadOnly { command, purpose: RunPurpose::Describe }, window, cx);
    }

    /// A clickable line that runs `describe` for one object.
    fn topo_item(&mut self, id: String, depth: usize, cmd: Command, cx: &mut Context<Self>) -> Stateful<Div> {
        let theme = cx.theme().clone();
        h_flex()
            .id(eid(id))
            .gap_2()
            .pl(px(depth as f32 * 20.))
            .rounded_sm()
            .cursor_pointer()
            .hover(move |s| s.bg(theme.accent))
            .on_click(cx.listener(move |this, _, w, cx| this.describe_topo(cmd.clone(), w, cx)))
    }

    fn small_copy(&mut self, id: String, label: &str, cmd: Command, cx: &mut Context<Self>) -> Button {
        let text = cmd.display();
        Button::new(eid(id))
            .label(label.to_string())
            .ghost()
            .compact()
            .xsmall()
            .on_click(cx.listener(move |this, _, _, cx| this.copy(text.clone(), cx)))
    }

    fn pod_line(&mut self, ctx: &str, p: &PodInfo, depth: usize, show_ns: bool, show_node: bool, cx: &mut Context<Self>) -> Stateful<Div> {
        let theme = cx.theme().clone();
        let cmd = commands::describe(ctx, Some(&p.namespace), "pod", &p.name);
        let name = if show_ns { format!("{}/{}", p.namespace, p.name) } else { p.name.clone() };
        let mut extra = vec![p.ready.clone()];
        if show_node {
            extra.push(match &p.node {
                Some(n) => format!("node {n}"),
                None => "node 없음".into(),
            });
        }
        if let Some(ip) = &p.ip {
            extra.push(ip.clone());
        }
        self.topo_item(format!("topo-pod-{}/{}", p.namespace, p.name), depth, cmd, cx)
            .child(div().size(px(8.)).rounded_full().bg(status_color(&p.status, &theme)))
            .child(div().text_color(theme.muted_foreground).child("Pod"))
            .child(div().child(name))
            .child(div().text_color(status_color(&p.status, &theme)).child(p.status.clone()))
            .child(div().text_color(theme.muted_foreground).child(extra.join(" · ")))
    }

    // ---- physical ---------------------------------------------------------

    fn node_card(&mut self, ctx: &str, scope: Option<&str>, g: &NodeGroup<'_>, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme().clone();
        let unscheduled = g.name == topology::UNSCHEDULED;
        let mut card = v_flex()
            .w(px(380.))
            .gap_1()
            .p_2()
            .border_1()
            .rounded_md()
            .border_color(if unscheduled { theme.warning } else { theme.border })
            .text_sm();

        let head = match g.node {
            Some(n) => self.node_head(ctx, n, cx).into_any_element(),
            None if unscheduled => v_flex()
                .child(div().text_color(theme.warning).child(g.name.clone()))
                .child(div().text_xs().text_color(theme.muted_foreground).child(
                    "스케줄러가 아직 노드를 고르지 못한 Pod입니다. 클릭해 describe의 Events에서 이유(자원 부족, taint 등)를 보세요.",
                ))
                .into_any_element(),
            None => v_flex()
                .child(div().child(format!("Node {}", g.name)))
                .child(div().text_xs().text_color(theme.muted_foreground).child("노드 정보를 읽지 못했습니다(권한 없음 또는 삭제됨)."))
                .into_any_element(),
        };
        card = card.child(head);
        if !unscheduled {
            let cmd = commands::pods_on_node(ctx, scope, &g.name);
            card = card.child(
                h_flex()
                    .gap_1()
                    .child(div().text_xs().text_color(theme.muted_foreground).child(format!("Pod {}개", g.pods.len())))
                    .child(self.small_copy(format!("topo-nodecmd-{}", g.name), "이 노드의 Pod 명령 복사", cmd, cx)),
            );
        }
        let mut pods = v_flex().font_family(MONO).text_xs();
        for p in &g.pods {
            pods = pods.child(self.pod_line(ctx, p, 0, scope.is_none(), false, cx).test_support());
        }
        card.child(pods)
    }

    fn node_head(&mut self, ctx: &str, n: &NodeInfo, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let cmd = commands::describe(ctx, None, "node", &n.name);
        let roles = if n.roles.is_empty() { "worker".to_string() } else { n.roles.join(",") };
        let mut line2 = vec![];
        if let Some(ip) = &n.internal_ip {
            line2.push(format!("IP {ip}"));
        }
        if !n.kubelet_version.is_empty() {
            line2.push(n.kubelet_version.clone());
        }
        if let Some(z) = &n.zone {
            line2.push(format!("zone {z}"));
        }
        if let Some(t) = &n.instance_type {
            line2.push(t.clone());
        }
        let mut line3 = vec![];
        if let Some(c) = &n.cpu {
            line3.push(format!("CPU {c}"));
        }
        if let Some(m) = &n.memory {
            line3.push(format!("메모리 {m}"));
        }
        if let Some(c) = &n.pod_cidr {
            line3.push(format!("podCIDR {c}"));
        }
        v_flex()
            .child(
                self.topo_item(format!("topo-node-{}", n.name), 0, cmd, cx)
                    .child(div().text_color(theme.muted_foreground).child("Node"))
                    .child(div().child(n.name.clone()))
                    .child(div().px_1().rounded_sm().bg(theme.muted).text_xs().child(roles))
                    .child(
                        div()
                            .text_xs()
                            .text_color(if n.ready { theme.success } else { theme.danger })
                            .child(if n.ready { "Ready" } else { "NotReady" }),
                    )
                    .when(n.unschedulable, |d| d.child(div().text_xs().text_color(theme.warning).child("SchedulingDisabled (cordon)")))
                    .test_support(),
            )
            .when(!line2.is_empty(), |d| d.child(div().text_xs().text_color(theme.muted_foreground).child(line2.join(" · "))))
            .when(!line3.is_empty(), |d| d.child(div().text_xs().text_color(theme.muted_foreground).child(line3.join(" · "))))
    }

    fn render_physical(&mut self, ctx: &str, scope: Option<&str>, snap: &Snapshot, cx: &mut Context<Self>) -> Div {
        let groups = topology::physical(snap);
        let mut wrap = h_flex().flex_wrap().items_start().gap_2();
        for g in &groups {
            wrap = wrap.child(self.node_card(ctx, scope, g, cx));
        }
        let theme = cx.theme().clone();
        v_flex()
            .gap_2()
            .when(groups.is_empty(), |d| d.child(div().text_sm().text_color(theme.muted_foreground).child("노드도 Pod도 없습니다.")))
            .child(wrap)
    }

    // ---- logical ----------------------------------------------------------

    fn render_logical(&mut self, ctx: &str, snap: &Snapshot, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme().clone();
        let trees = topology::logical(snap);
        let mut col = v_flex().gap_3();
        if trees.is_empty() {
            col = col.child(div().text_sm().text_color(theme.muted_foreground).child("워크로드가 없습니다."));
        }
        for t in &trees {
            let ns = t.namespace.clone();
            let mut sec = v_flex().gap_1().p_2().border_1().rounded_md().border_color(theme.border).font_family(MONO).text_xs();
            sec = sec.child(
                h_flex()
                    .gap_2()
                    .text_sm()
                    .child(div().text_color(theme.muted_foreground).child("Namespace"))
                    .child(div().child(ns.clone()))
                    .child(self.small_copy(format!("topo-nscmd-{ns}"), "이 namespace 명령 복사", commands::workloads(ctx, Some(&ns)), cx)),
            );

            for d in &t.deployments {
                let dep = d.deployment;
                let ready_color = if dep.ready >= dep.desired { theme.success } else { theme.warning };
                let sel_cmd = commands::pods_by_selector(ctx, &ns, &dep.selector);
                sec = sec.child(
                    self.topo_item(format!("topo-dep-{ns}/{}", dep.name), 0, commands::describe(ctx, Some(&ns), "deployment", &dep.name), cx)
                        .child(div().text_color(theme.muted_foreground).child("Deployment"))
                        .child(div().child(dep.name.clone()))
                        .child(div().text_color(ready_color).child(format!("{}/{} ready", dep.ready, dep.desired)))
                        .child(div().text_color(theme.muted_foreground).child(format!("selector {}", topology::selector_text(&dep.selector))))
                        .child(self.small_copy(format!("topo-depcmd-{ns}/{}", dep.name), "selector로 Pod 찾기 복사", sel_cmd, cx))
                        .test_support(),
                );
                for r in &d.replica_sets {
                    let rs = r.rs;
                    let rev = rs.revision.as_deref().map(|v| format!("rev {v} · ")).unwrap_or_default();
                    sec = sec.child(
                        self.topo_item(format!("topo-rs-{ns}/{}", rs.name), 1, commands::describe(ctx, Some(&ns), "replicaset", &rs.name), cx)
                            .child(div().text_color(theme.muted_foreground).child("└ ReplicaSet"))
                            .child(div().child(rs.name.clone()))
                            .child(div().text_color(theme.muted_foreground).child(format!("{rev}{}/{} ready", rs.ready, rs.desired)))
                            .test_support(),
                    );
                    for p in &r.pods {
                        sec = sec.child(self.pod_line(ctx, p, 2, false, true, cx).test_support());
                    }
                }
                if d.old_replica_sets > 0 {
                    sec = sec.child(div().pl(px(20.)).text_color(theme.muted_foreground).child(format!(
                        "└ 이전 ReplicaSet {}개 (replicas 0, `kubectl rollout undo` 용으로 보관)",
                        d.old_replica_sets
                    )));
                }
            }

            for s in &t.services {
                let svc = s.service;
                let ep_cmd = commands::endpoints(ctx, &ns, &svc.name);
                let note = if svc.selector.is_empty() {
                    ("selector 없음: Endpoints를 직접 관리하는 Service".to_string(), theme.muted_foreground)
                } else if s.pods.is_empty() {
                    (format!("selector {} 와 맞는 Pod 없음: 트래픽이 갈 곳이 없습니다", topology::selector_text(&svc.selector)), theme.warning)
                } else {
                    (format!("selector {} → Pod {}개", topology::selector_text(&svc.selector), s.pods.len()), theme.muted_foreground)
                };
                sec = sec.child(
                    self.topo_item(format!("topo-svc-{ns}/{}", svc.name), 0, commands::describe(ctx, Some(&ns), "service", &svc.name), cx)
                        .child(div().text_color(theme.muted_foreground).child("Service"))
                        .child(div().child(svc.name.clone()))
                        .child(div().text_color(theme.muted_foreground).child(format!("{} {} {}", svc.type_, svc.cluster_ip, svc.ports)))
                        .child(div().text_color(note.1).child(note.0))
                        .child(self.small_copy(format!("topo-svccmd-{ns}/{}", svc.name), "endpoint 명령 복사", ep_cmd, cx))
                        .test_support(),
                );
                for p in &s.pods {
                    let p_cmd = commands::describe(ctx, Some(&ns), "pod", &p.name);
                    sec = sec.child(
                        self.topo_item(format!("topo-svcpod-{ns}/{}/{}", svc.name, p.name), 1, p_cmd, cx)
                            .child(div().text_color(theme.muted_foreground).child("→ Pod"))
                            .child(div().child(p.name.clone()))
                            .child(div().text_color(theme.muted_foreground).child(p.ip.clone().unwrap_or_else(|| "IP 없음".into())))
                            .test_support(),
                    );
                }
            }

            if !t.other_pods.is_empty() {
                sec = sec.child(
                    div()
                        .pt_1()
                        .text_color(theme.muted_foreground)
                        .child("Deployment에 속하지 않은 Pod (DaemonSet, StatefulSet, Job, static Pod, 단독 Pod 등)"),
                );
                for p in &t.other_pods {
                    let owner = p.owner.as_ref().map(|o| format!("소유자 {}/{}", o.kind, o.name)).unwrap_or_else(|| "소유자 없음".into());
                    let line = self.pod_line(ctx, p, 0, false, true, cx);
                    sec = sec.child(line.child(div().text_color(theme.muted_foreground).child(owner)).test_support());
                }
            }
            col = col.child(sec);
        }
        col
    }

    // ---- screen -----------------------------------------------------------

    fn render_topo_detail(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let theme = cx.theme().clone();
        let running = self.state.running.as_ref().filter(|r| r.purpose == RunPurpose::Describe).map(|r| r.display.clone());
        let detail = self.state.detail.clone().filter(|d| d.purpose == RunPurpose::Describe);
        if running.is_none() && detail.is_none() {
            return None;
        }
        let mut col = v_flex()
            .w(px(560.))
            .h_full()
            .flex_none()
            .gap_1()
            .p_2()
            .border_l_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .justify_between()
                    .child(div().text_sm().child("describe 결과"))
                    .child(Button::new("topo-detail-close").label("닫기").ghost().compact().small().on_click(cx.listener(|this, _, _, cx| {
                        this.state.detail = None;
                        cx.notify();
                    }))),
            )
            .child(div().text_xs().text_color(theme.muted_foreground).child("앱이 실제로 실행한 명령 (터미널에서 그대로 실행 가능):"));
        if let Some(r) = running {
            col = col.child(div().font_family(MONO).text_xs().bg(theme.muted).px_1().child(r)).child(div().text_xs().child("실행 중…"));
        } else if let Some(d) = detail {
            let cmd = d.command.clone();
            col = col
                .child(
                    h_flex()
                        .gap_1()
                        .child(div().flex_1().font_family(MONO).text_xs().bg(theme.muted).px_1().child(d.command.clone()))
                        .child(Button::new("topo-detail-copy").label("복사").compact().xsmall().on_click(cx.listener(move |this, _, _, cx| this.copy(cmd.clone(), cx)))),
                )
                .child(div().text_xs().text_color(theme.muted_foreground).child(format!("exit {}", d.exit_code.map(|c| c.to_string()).unwrap_or("-".into()))))
                .child(
                    div()
                        .id("topo-detail-scroll")
                        .flex_1()
                        .overflow_scroll()
                        .font_family(MONO)
                        .text_xs()
                        .children(d.text.lines().map(|l| div().child(l.to_string())).collect::<Vec<_>>()),
                );
        }
        Some(col.into_any_element())
    }

    pub(super) fn render_topology(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let Some(sel) = self.state.selection.clone() else {
            return v_flex().p_4().child("선택된 context가 없습니다.").into_any_element();
        };
        let topo = self.state.topology.clone();
        let ctx = sel.context.clone();
        let scope = topo.scope(&sel.namespace).map(String::from);
        let tab = self.topo_tab;

        let tab_btn = |id: &'static str, label: &'static str, t: TopoTab, cx: &mut Context<Self>| {
            Button::new(id)
                .label(label)
                .compact()
                .small()
                .when(tab == t, |b| b.primary())
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.topo_tab = t;
                    cx.notify();
                }))
        };
        let scope_btn = |id: &'static str, label: String, all: bool, cx: &mut Context<Self>| {
            Button::new(id)
                .label(label)
                .compact()
                .small()
                .when(topo.all_namespaces == all, |b| b.primary())
                .on_click(cx.listener(move |this, _, w, cx| {
                    this.topo_requested = Some(Instant::now());
                    this.dispatch(Event::SetTopologyScope { all_namespaces: all }, w, cx);
                }))
        };
        let status = match &topo.status {
            TopologyStatus::Loading => ("불러오는 중…".to_string(), theme.muted_foreground),
            TopologyStatus::Ready => (
                format!(
                    "{}초마다 갱신 · 마지막 {}",
                    REFRESH_EVERY.as_secs(),
                    topo.last_ok.map(|t| t.with_timezone(&chrono::Local).format("%H:%M:%S").to_string()).unwrap_or_default()
                ),
                theme.muted_foreground,
            ),
            TopologyStatus::Failed(e) => (format!("읽기 실패: {e}"), theme.danger),
        };
        let header = h_flex()
            .gap_2()
            .flex_wrap()
            .child(div().text_lg().child("클러스터 구조"))
            .child(tab_btn("topo-tab-physical", "물리: 노드와 Pod 배치", TopoTab::Physical, cx))
            .child(tab_btn("topo-tab-logical", "논리: 워크로드 관계", TopoTab::Logical, cx))
            .child(div().w(px(12.)))
            .child(scope_btn("topo-scope-all", "전체 namespace".into(), true, cx))
            .child(scope_btn("topo-scope-ns", format!("namespace: {}", sel.namespace), false, cx))
            .child(
                Button::new("topo-refresh")
                    .label("새로고침")
                    .compact()
                    .small()
                    .disabled(topo.status == TopologyStatus::Loading)
                    .on_click(cx.listener(|this, _, w, cx| this.refresh_topology(w, cx))),
            )
            .child(div().text_xs().text_color(status.1).child(status.0));

        let explain = match tab {
            TopoTab::Physical => "물리 구조: 클러스터를 이루는 머신(Node)과, 스케줄러가 각 Pod를 어느 Node에 배치했는지 보여줍니다. kind에서는 Node가 Docker 컨테이너이고, NKS에서는 서버(VM)입니다. 항목을 누르면 kubectl describe 결과가 오른쪽에 나옵니다.",
            TopoTab::Logical => "논리 구조: Deployment가 ReplicaSet을 만들고 ReplicaSet이 Pod를 만듭니다(ownerReferences). Service는 Pod를 소유하지 않고 label selector로 골라 트래픽을 보냅니다. 항목을 누르면 kubectl describe 결과가 오른쪽에 나옵니다.",
        };
        let mut left = v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .gap_2()
            .p_2()
            .child(header)
            .child(div().text_xs().text_color(theme.muted_foreground).child(explain))
            .child(div().text_xs().text_color(theme.muted_foreground).child("이 화면과 같은 정보를 터미널에서 보려면:"));
        match tab {
            TopoTab::Physical => {
                left = left
                    .child(self.command_line("topo-q-nodes", &commands::nodes(&ctx), cx))
                    .child(self.command_line("topo-q-pods", &commands::pods_wide(&ctx, scope.as_deref()), cx));
            }
            TopoTab::Logical => {
                left = left.child(self.command_line("topo-q-workloads", &commands::workloads(&ctx, scope.as_deref()), cx));
            }
        }
        if let Some(snap) = &topo.snapshot {
            for w in &snap.warnings {
                left = left.child(div().text_xs().text_color(theme.warning).child(w.clone()));
            }
        }
        let body: AnyElement = match &topo.snapshot {
            None => div().into_any_element(),
            Some(snap) => match tab {
                TopoTab::Physical => self.render_physical(&ctx, scope.as_deref(), snap, cx).into_any_element(),
                TopoTab::Logical => self.render_logical(&ctx, snap, cx).into_any_element(),
            },
        };
        left = left.child(
            div()
                .id("topo-scroll")
                .flex_1()
                .overflow_scroll()
                .when(matches!(topo.status, TopologyStatus::Failed(_)), |d| d.opacity(0.5))
                .child(body),
        );
        let detail = self.render_topo_detail(cx);
        h_flex()
            .size_full()
            .items_start()
            .child(left)
            .when_some(detail, |d, e| d.child(e))
            .into_any_element()
    }
}
