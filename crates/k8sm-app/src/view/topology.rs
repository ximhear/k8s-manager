//! The cluster structure screen ("클러스터 구조").
//!
//! Physical tab: Nodes (machines) and the Pods placed on each.
//! Logical tab: per namespace, Deployment -> ReplicaSet -> Pod ownership and
//! Service -> Pod selection, drawn as boxes joined by lines (layout in
//! `k8sm_core::topology::graph`). Clicking a box runs `kubectl describe` for it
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
use k8sm_core::topology::commands;
use k8sm_core::topology::graph::{self, BoxKind, EdgeKind, Graph, Health};
use std::time::{Duration, Instant};

/// How often the open screen re-reads the cluster.
pub const REFRESH_EVERY: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TopoTab {
    Physical,
    Logical,
}

/// A line to draw: start, end, kind, highlighted.
type Line = ((f32, f32), (f32, f32), EdgeKind, bool);

fn eid(s: String) -> ElementId {
    ElementId::Name(s.into())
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

    fn select_box(&mut self, id: String, command: Option<Command>, window: &mut Window, cx: &mut Context<Self>) {
        self.topo_selected = Some(id);
        match command {
            Some(command) => self.dispatch(Event::RunReadOnly { command, purpose: RunPurpose::Describe }, window, cx),
            None => {
                self.state.detail = None;
                cx.notify();
            }
        }
    }

    fn copy_button(&mut self, id: String, cmd: &Command, cx: &mut Context<Self>) -> Button {
        let text = cmd.display();
        Button::new(eid(id))
            .label("복사")
            .ghost()
            .compact()
            .xsmall()
            .on_click(cx.listener(move |this, _, _, cx| this.copy(text.clone(), cx)))
    }

    /// Boxes positioned absolutely over a canvas that draws the lines.
    fn render_graph(&mut self, g: &Graph, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme().clone();
        let selected = self.topo_selected.clone();
        let sel_idx = selected.as_ref().and_then(|id| g.boxes.iter().position(|b| &b.id == id));
        let edges: Vec<Line> = g
            .edges
            .iter()
            .map(|e| {
                let (a, b) = g.endpoints(e);
                (a, b, e.kind, sel_idx.is_some_and(|i| e.from == i || e.to == i))
            })
            .collect();
        let (owns, selects, hl) = (theme.muted_foreground, theme.info, theme.primary);
        let lines = canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                let o = bounds.origin;
                // Highlighted lines last so they stay on top.
                let mut order: Vec<&_> = edges.iter().collect();
                order.sort_by_key(|e| e.3);
                for (a, b, kind, on) in order {
                    let p1 = point(o.x + px(a.0), o.y + px(a.1));
                    let p2 = point(o.x + px(b.0), o.y + px(b.1));
                    let mid = o.x + px((a.0 + b.0) / 2.);
                    let mut pb = PathBuilder::stroke(px(if *on { 2.2 } else { 1.2 }));
                    if *kind == EdgeKind::Selects {
                        pb = pb.dash_array(&[px(6.), px(4.)]);
                    }
                    pb.move_to(p1);
                    pb.cubic_bezier_to(p2, point(mid, p1.y), point(mid, p2.y));
                    let color = if *on {
                        hl
                    } else if *kind == EdgeKind::Selects {
                        selects
                    } else {
                        owns
                    };
                    if let Ok(path) = pb.build() {
                        window.paint_path(path, color);
                    }
                }
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();

        let mut root = div().relative().w(px(g.width + 24.)).h(px(g.height + 24.)).child(lines);
        for (i, l) in g.labels.iter().enumerate() {
            let mut row = h_flex().absolute().left(px(l.x)).top(px(l.y)).gap_2().text_sm().child(div().child(l.text.clone()));
            if let Some(c) = &l.command {
                row = row
                    .child(div().font_family(MONO).text_xs().text_color(theme.muted_foreground).child(c.display()))
                    .child(self.copy_button(format!("topo-label-copy-{i}"), c, cx));
            }
            root = root.child(row);
        }
        for b in &g.boxes {
            let color = match b.health {
                Health::Good => theme.success,
                Health::Warn => theme.warning,
                Health::Bad => theme.danger,
                Health::Neutral => theme.muted_foreground,
            };
            let is_sel = selected.as_deref() == Some(b.id.as_str());
            let (id, describe) = (b.id.clone(), b.describe.clone());
            root = root.child(
                v_flex()
                    .id(eid(b.id.clone()))
                    .absolute()
                    .left(px(b.x))
                    .top(px(b.y))
                    .w(px(b.w))
                    .h(px(b.h))
                    .px_2()
                    .justify_center()
                    .overflow_hidden()
                    .rounded_md()
                    .bg(if is_sel { theme.accent } else { theme.background })
                    .border_1()
                    .border_color(if is_sel { theme.primary } else { theme.border })
                    .when(b.kind == BoxKind::Placeholder, |d| d.border_dashed())
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.accent))
                    .child(
                        h_flex()
                            .gap_1()
                            .text_xs()
                            .child(div().size(px(8.)).flex_none().rounded_full().bg(color))
                            .child(div().text_color(theme.muted_foreground).child(b.kind_label.clone()))
                            .child(div().flex_1().min_w_0().truncate().text_color(color).child(b.detail.clone())),
                    )
                    .child(div().font_family(MONO).text_sm().truncate().child(b.name.clone()))
                    .on_click(cx.listener(move |this, _, w, cx| this.select_box(id.clone(), describe.clone(), w, cx)))
                    .test_support(),
            );
        }
        root
    }

    // ---- screen -----------------------------------------------------------

    fn render_topo_detail(&mut self, graph: Option<&Graph>, cx: &mut Context<Self>) -> Option<AnyElement> {
        let theme = cx.theme().clone();
        let running = self.state.running.as_ref().filter(|r| r.purpose == RunPurpose::Describe).map(|r| r.display.clone());
        let detail = self.state.detail.clone().filter(|d| d.purpose == RunPurpose::Describe);
        let selected = self.topo_selected.as_ref().and_then(|id| graph.and_then(|g| g.find(id))).cloned();
        if running.is_none() && detail.is_none() && selected.is_none() {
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
                    .child(div().text_sm().child(selected.as_ref().map(|b| format!("{} {}", b.kind_label, b.name)).unwrap_or_else(|| "describe 결과".into())))
                    .child(Button::new("topo-detail-close").label("닫기").ghost().compact().small().on_click(cx.listener(|this, _, _, cx| {
                        this.state.detail = None;
                        this.topo_selected = None;
                        cx.notify();
                    }))),
            );
        if let Some(b) = &selected {
            if !b.related.is_empty() {
                col = col.child(div().text_xs().text_color(theme.muted_foreground).child("관계를 터미널에서 확인하는 명령:"));
                for (i, (label, c)) in b.related.iter().enumerate() {
                    col = col.child(
                        h_flex()
                            .gap_1()
                            .child(div().w(px(150.)).flex_none().text_xs().child(label.clone()))
                            .child(div().flex_1().min_w_0().font_family(MONO).text_xs().bg(theme.muted).px_1().child(c.display()))
                            .child(self.copy_button(format!("topo-rel-copy-{i}"), c, cx)),
                    );
                }
            }
        }
        col = col.child(div().text_xs().text_color(theme.muted_foreground).child("describe: 앱이 실제로 실행한 명령 (터미널에서 그대로 실행 가능):"));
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
                    this.topo_selected = None;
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
            TopoTab::Physical => "물리 구조: 왼쪽은 클러스터를 이루는 머신(Node), 오른쪽은 스케줄러가 그 Node에 배치한 Pod입니다. kind에서는 Node가 Docker 컨테이너이고, NKS에서는 서버(VM)입니다. 박스를 누르면 kubectl describe 결과와 관련 명령이 오른쪽에 나옵니다.",
            TopoTab::Logical => "논리 구조: 왼쪽부터 Deployment → ReplicaSet(또는 DaemonSet 같은 다른 컨트롤러) → Pod → Service 순서입니다. Deployment가 ReplicaSet을, ReplicaSet이 Pod를 만들고, Service는 Pod를 소유하지 않고 label selector로 골라 트래픽을 보냅니다. 박스를 누르면 kubectl describe 결과와 관련 명령이 오른쪽에 나옵니다.",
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
        let graph = topo.snapshot.as_ref().map(|snap| match tab {
            TopoTab::Physical => graph::physical_graph(snap, &ctx),
            TopoTab::Logical => graph::logical_graph(snap, &ctx),
        });
        let legend = h_flex()
            .gap_3()
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(div().child(match tab {
                TopoTab::Physical => "실선: Pod가 그 Node에서 실행 중 (spec.nodeName)",
                TopoTab::Logical => "실선: 소유 (ownerReferences)",
            }))
            .when(tab == TopoTab::Logical, |d| d.child(div().text_color(theme.info).child("점선: Service가 label selector로 고른 Pod")))
            .child(div().child("점 색: 초록 정상 · 노랑 대기/일부 · 빨강 문제"));
        left = left.child(legend);
        let body: AnyElement = match &graph {
            None => div().into_any_element(),
            Some(g) if g.boxes.is_empty() => div().text_sm().text_color(theme.muted_foreground).child("보여줄 리소스가 없습니다.").into_any_element(),
            Some(g) => self.render_graph(g, cx).into_any_element(),
        };
        left = left.child(
            div()
                .id("topo-scroll")
                .flex_1()
                .overflow_scroll()
                .when(matches!(topo.status, TopologyStatus::Failed(_)), |d| d.opacity(0.5))
                .child(body),
        );
        let detail = self.render_topo_detail(graph.as_ref(), cx);
        h_flex()
            .size_full()
            .items_start()
            .child(left)
            .when_some(detail, |d, e| d.child(e))
            .into_any_element()
    }
}
