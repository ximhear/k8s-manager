//! The main window. It renders [`AppState`], turns clicks into [`Event`]s and
//! hands the resulting [`Effect`]s to the [`Backend`].
//!
//! Every action that changes the cluster only *proposes* a kubectl command in
//! the command panel; it runs when the user presses 실행. Reads show the
//! equivalent command above the list and in the detail panel.

use crate::backend::{has_logs, Backend, EnvCheck, Msg};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{EditorState, Input, InputEvent, InputState};
use gpui_kit::component::{h_flex, v_flex, ActiveTheme, Disableable, Sizable};
use gpui_kit::prelude::*;
use gpui_kit::*;
use k8sm_core::app_state::{columns, AppState, Event, ListStatus, RunPurpose};
use k8sm_core::command::build::{self, ServiceType};
use k8sm_core::command::{Command, ResourceKind};
use k8sm_core::history::Record;
use k8sm_core::manifest::{self, DiffResult};
use k8sm_core::policy::Origin;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::time::Duration;

pub(crate) const MONO: &str = if cfg!(target_os = "macos") { "Menlo" } else { "DejaVu Sans Mono" };
const LOG_LINES: usize = 2000;
const LOG_TAIL: i64 = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    List,
    History,
    Sessions,
    Start,
    Editor,
    Topology,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CreateForm {
    Deployment,
    Namespace,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetailTab {
    Info,
    Logs,
}

struct LogView {
    token: u64,
    pod: String,
    container: Option<String>,
    containers: Vec<String>,
    previous: bool,
    lines: VecDeque<String>,
    ended: Option<Option<String>>,
}

struct EditorView {
    path: PathBuf,
    state: Entity<EditorState>,
    saved: Option<String>,
    error: Option<String>,
}

struct Inputs {
    pending: Entity<InputState>,
    confirm: Entity<InputState>,
    namespace: Entity<InputState>,
    history_search: Entity<InputState>,
    dep_name: Entity<InputState>,
    dep_image: Entity<InputState>,
    dep_replicas: Entity<InputState>,
    dep_port: Entity<InputState>,
    ns_name: Entity<InputState>,
    scale: Entity<InputState>,
    expose_port: Entity<InputState>,
    expose_target: Entity<InputState>,
    pf_local: Entity<InputState>,
    pf_remote: Entity<InputState>,
    kind_name: Entity<InputState>,
}

fn input(window: &mut Window, cx: &mut App, default: &str, placeholder: &str) -> Entity<InputState> {
    let (d, p) = (default.to_string(), placeholder.to_string());
    cx.new(|cx| InputState::new(window, cx).default_value(d).placeholder(p))
}

pub struct AppView {
    pub state: AppState,
    pub backend: Backend,
    pub screen: Screen,
    kube_error: Option<String>,
    create: Option<CreateForm>,
    detail_tab: DetailTab,
    expose_type: ServiceType,
    logs: Option<LogView>,
    next_log_token: u64,
    editor: Option<EditorView>,
    env_checks: Option<Vec<EnvCheck>>,
    history: Vec<Record>,
    toast: Option<String>,
    topo_tab: topology::TopoTab,
    /// When the structure screen last asked for a read (for the periodic refresh).
    topo_requested: Option<std::time::Instant>,
    /// Box selected on the structure screen (its element id).
    topo_selected: Option<String>,
    inputs: Inputs,
    _subs: Vec<Subscription>,
    _tasks: Vec<Task<()>>,
}

impl AppView {
    /// Build the view. `rx` delivers backend messages; with `live` the view
    /// loads kubeconfig and polls it, sessions and the environment.
    pub fn new(
        backend: Backend,
        rx: async_channel::Receiver<Msg>,
        live: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let inputs = Inputs {
            pending: input(window, cx, "", "kubectl 명령을 입력하거나 화면에서 동작을 고르세요"),
            confirm: input(window, cx, "", "확인용 이름 입력"),
            namespace: input(window, cx, "", "namespace 직접 입력"),
            history_search: input(window, cx, "", "히스토리 검색"),
            dep_name: input(window, cx, "web", "이름"),
            dep_image: input(window, cx, "nginx:1.27", "이미지"),
            dep_replicas: input(window, cx, "2", "replicas"),
            dep_port: input(window, cx, "80", "컨테이너 포트(선택)"),
            ns_name: input(window, cx, "demo", "namespace 이름"),
            scale: input(window, cx, "3", "replicas"),
            expose_port: input(window, cx, "80", "서비스 포트"),
            expose_target: input(window, cx, "", "target-port(선택)"),
            pf_local: input(window, cx, "8080", "로컬 포트"),
            pf_remote: input(window, cx, "80", "원격 포트"),
            kind_name: input(window, cx, "k8sm", "클러스터 이름"),
        };
        let mut subs = vec![];
        subs.push(cx.subscribe_in(&inputs.pending, window, |this: &mut Self, st, ev: &InputEvent, window, cx| {
            match ev {
                InputEvent::Change => {
                    let text = st.read(cx).value().to_string();
                    if this.state.pending.as_ref().map(|p| p.text.as_str()) != Some(text.as_str()) {
                        this.dispatch(Event::EditPending(text), window, cx);
                    }
                }
                InputEvent::PressEnter { .. } => this.execute(window, cx),
                _ => {}
            }
        }));
        subs.push(cx.subscribe_in(&inputs.confirm, window, |this: &mut Self, st, ev: &InputEvent, window, cx| {
            match ev {
                InputEvent::Change => {
                    let text = st.read(cx).value().to_string();
                    this.dispatch(Event::TypeConfirm(text), window, cx);
                }
                InputEvent::PressEnter { .. } => this.execute(window, cx),
                _ => {}
            }
        }));
        subs.push(cx.subscribe_in(&inputs.history_search, window, |this: &mut Self, _, ev: &InputEvent, _, cx| {
            if matches!(ev, InputEvent::Change) {
                this.refresh_history(cx);
            }
        }));
        subs.push(cx.subscribe_in(&inputs.namespace, window, |this: &mut Self, st, ev: &InputEvent, window, cx| {
            if matches!(ev, InputEvent::PressEnter { .. }) {
                let ns = st.read(cx).value().trim().to_string();
                if !ns.is_empty() {
                    this.dispatch(Event::SelectNamespace(ns), window, cx);
                }
            }
        }));
        if live {
            subs.push(cx.on_app_quit(|this: &mut Self, _| {
                this.backend.stop_all_sessions();
                async {}
            }));
        }

        let mut tasks = vec![];
        tasks.push(cx.spawn_in(window, async move |this, cx| {
            while let Ok(msg) = rx.recv().await {
                if this.update_in(cx, |v, window, cx| v.on_msg(msg, window, cx)).is_err() {
                    break;
                }
            }
        }));
        if live {
            tasks.push(cx.spawn_in(window, async move |this, cx| loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                if this.update_in(cx, |v, window, cx| v.tick(window, cx)).is_err() {
                    break;
                }
            }));
        }

        let mut view = Self {
            state: AppState::new(),
            backend,
            screen: Screen::List,
            kube_error: None,
            create: None,
            detail_tab: DetailTab::Info,
            expose_type: ServiceType::ClusterIP,
            logs: None,
            next_log_token: 0,
            editor: None,
            env_checks: None,
            history: vec![],
            toast: None,
            topo_tab: topology::TopoTab::Physical,
            topo_requested: None,
            topo_selected: None,
            inputs,
            _subs: subs,
            _tasks: tasks,
        };
        if live {
            view.reload_kubeconfig(window, cx);
            if view.state.contexts.is_empty() {
                view.open_start(cx);
            }
        }
        view
    }

    // ---- event plumbing -------------------------------------------------

    pub fn dispatch(&mut self, ev: Event, window: &mut Window, cx: &mut Context<Self>) {
        let row_before = self.state.selected_row.clone();
        let ctx_before = self.state.target();
        for fx in self.state.handle(ev) {
            self.backend.perform(fx);
        }
        if self.state.selected_row != row_before || self.state.target() != ctx_before {
            self.close_logs();
        }
        // Context or scope changed while the structure screen is open: read again now.
        if self.screen == Screen::Topology && self.state.topology.status == k8sm_core::app_state::TopologyStatus::Loading {
            for fx in self.state.handle(Event::RefreshTopology) {
                self.backend.perform(fx);
            }
        }
        self.sync_inputs(window, cx);
        cx.notify();
    }

    fn on_msg(&mut self, msg: Msg, window: &mut Window, cx: &mut Context<Self>) {
        match msg {
            Msg::Core(ev) => {
                let history_changed = matches!(ev, Event::RunFinished { .. });
                self.dispatch(ev, window, cx);
                if history_changed && self.screen == Screen::History {
                    self.refresh_history(cx);
                }
            }
            Msg::Log { token, line } => {
                if let Some(l) = self.logs.as_mut().filter(|l| l.token == token) {
                    if l.lines.len() == LOG_LINES {
                        l.lines.pop_front();
                    }
                    l.lines.push_back(line);
                    cx.notify();
                }
            }
            Msg::LogEnd { token, error } => {
                if let Some(l) = self.logs.as_mut().filter(|l| l.token == token) {
                    l.ended = Some(error);
                    cx.notify();
                }
            }
            Msg::Containers { pod, containers } => {
                if let Some(l) = self.logs.as_mut().filter(|l| l.pod == pod) {
                    l.containers = containers;
                    cx.notify();
                }
            }
            Msg::Env(checks) => {
                self.env_checks = Some(checks);
                cx.notify();
            }
        }
    }

    fn tick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.backend.kubeconfig_changed() {
            self.reload_kubeconfig(window, cx);
        }
        for id in self.backend.reap_sessions() {
            self.dispatch(Event::SessionEnded { id }, window, cx);
        }
        if self.screen == Screen::Sessions {
            cx.notify();
        }
        self.tick_topology(window, cx);
    }

    fn reload_kubeconfig(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.backend.load_kubeconfig() {
            Ok(info) => {
                self.kube_error = None;
                self.dispatch(Event::ContextsLoaded { contexts: info.contexts, terminal: info.terminal }, window, cx);
            }
            Err(e) => {
                self.kube_error = Some(e);
                self.dispatch(Event::ContextsLoaded { contexts: vec![], terminal: None }, window, cx);
            }
        }
    }

    /// Keep the text inputs in step with the state (proposals, rewrites).
    fn sync_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let want = self.state.pending.as_ref().map(|p| p.text.clone()).unwrap_or_default();
        if self.inputs.pending.read(cx).value().as_ref() != want {
            self.inputs.pending.update(cx, |s, cx| s.set_value(want, window, cx));
        }
        let want = self.state.pending.as_ref().map(|p| p.confirm_input.clone()).unwrap_or_default();
        if self.inputs.confirm.read(cx).value().as_ref() != want {
            self.inputs.confirm.update(cx, |s, cx| s.set_value(want, window, cx));
        }
    }

    /// 실행: take the inputs' current text first (their change events may not
    /// have been delivered yet), then execute.
    fn execute(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.inputs.pending.read(cx).value().to_string();
        if self.state.pending.as_ref().map(|p| p.text.as_str()) != Some(text.as_str()) && !text.trim().is_empty() {
            self.dispatch(Event::EditPending(text), window, cx);
        }
        let confirm = self.inputs.confirm.read(cx).value().to_string();
        if self.state.pending.as_ref().is_some_and(|p| p.confirm_input != confirm) {
            self.dispatch(Event::TypeConfirm(confirm), window, cx);
        }
        self.dispatch(Event::Execute, window, cx);
    }

    fn propose(&mut self, command: Command, window: &mut Window, cx: &mut Context<Self>) {
        self.dispatch(Event::Propose { command, origin: Origin::CommandPanel }, window, cx);
    }

    fn copy(&mut self, text: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.toast = Some("클립보드에 복사했습니다".into());
        cx.notify();
    }

    fn value(&self, st: &Entity<InputState>, cx: &App) -> String {
        st.read(cx).value().trim().to_string()
    }

    fn refresh_history(&mut self, cx: &mut Context<Self>) {
        let q = self.value(&self.inputs.history_search, cx);
        let ctx = self.state.selection.as_ref().map(|s| s.context.clone());
        let mut v = self.backend.history.search(&q, None);
        // Put the current context's records first, keep newest-first order.
        if let Some(c) = ctx {
            v.sort_by_key(|r| r.context != c);
        }
        v.truncate(300);
        self.history = v;
        cx.notify();
    }

    fn open_start(&mut self, cx: &mut Context<Self>) {
        self.screen = Screen::Start;
        if self.env_checks.is_none() {
            self.backend.check_environment();
        }
        cx.notify();
    }

    fn close_logs(&mut self) {
        if self.logs.take().is_some() {
            self.backend.stop_logs();
        }
        self.detail_tab = DetailTab::Info;
    }

    fn open_logs(&mut self, container: Option<String>, previous: bool, cx: &mut Context<Self>) {
        let (Some(sel), Some(pod)) = (self.state.selection.clone(), self.state.selected_row.clone()) else { return };
        self.next_log_token += 1;
        let token = self.next_log_token;
        let containers = self.logs.as_ref().filter(|l| l.pod == pod).map(|l| l.containers.clone()).unwrap_or_default();
        if containers.is_empty() {
            self.backend.container_names(sel.context.clone(), sel.namespace.clone(), pod.clone());
        }
        self.backend.start_logs(token, sel.context, sel.namespace, pod.clone(), container.clone(), previous, LOG_TAIL);
        self.logs = Some(LogView { token, pod, container, containers, previous, lines: VecDeque::new(), ended: None });
        self.detail_tab = DetailTab::Logs;
        cx.notify();
    }

    fn open_editor(&mut self, yaml: &str, kind: ResourceKind, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(sel) = self.state.selection.clone() else { return };
        let text = manifest::strip_for_edit(yaml).and_then(|t| {
            if kind.namespaced() {
                manifest::ensure_namespace(&t, &sel.namespace)
            } else {
                Ok(t)
            }
        });
        let text = match text {
            Ok(t) => t,
            Err(e) => {
                self.toast = Some(format!("YAML을 읽지 못했습니다: {e}"));
                cx.notify();
                return;
            }
        };
        let path = manifest::manifest_path(&self.backend.manifests_root, &sel.context, &sel.namespace, kind.singular(), name);
        self.open_editor_text(path, text, window, cx);
    }

    fn open_editor_text(&mut self, path: PathBuf, text: String, window: &mut Window, cx: &mut Context<Self>) {
        let state = cx.new(|cx| EditorState::new(window, cx).language("yaml").default_value(text));
        self.editor = Some(EditorView { path, state, saved: None, error: None });
        self.screen = Screen::Editor;
        cx.notify();
    }

    fn new_manifest(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(sel) = self.state.selection.clone() else { return };
        let text = format!(
            "apiVersion: apps/v1\nkind: Deployment\nmetadata:\n  name: web\n  namespace: {ns}\nspec:\n  replicas: 2\n  selector:\n    matchLabels:\n      app: web\n  template:\n    metadata:\n      labels:\n        app: web\n    spec:\n      containers:\n      - name: web\n        image: nginx:1.27\n        ports:\n        - containerPort: 80\n",
            ns = sel.namespace
        );
        let path = manifest::manifest_path(&self.backend.manifests_root, &sel.context, &sel.namespace, "deployment", "web");
        self.open_editor_text(path, text, window, cx);
    }

    /// Write the editor's text to its file. Returns the path on success.
    fn save_editor(&mut self, cx: &mut Context<Self>) -> Option<String> {
        let ed = self.editor.as_mut()?;
        let text = ed.state.read(cx).value().to_string();
        let res = ed
            .path
            .parent()
            .map(std::fs::create_dir_all)
            .transpose()
            .and_then(|_| std::fs::write(&ed.path, &text));
        cx.notify();
        match res {
            Ok(()) => {
                ed.error = None;
                ed.saved = Some(chrono::Local::now().format("%H:%M:%S").to_string());
                ed.path.to_str().map(String::from)
            }
            Err(e) => {
                ed.error = Some(format!("저장하지 못했습니다: {e}"));
                None
            }
        }
    }

    // ---- rendering ------------------------------------------------------

    fn render_top(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let sel = self.state.selection.clone();
        let contexts = self.state.contexts.clone();
        let mut ctx_row = h_flex().gap_1().flex_wrap().child(div().text_sm().text_color(theme.muted_foreground).child("Context"));
        for (i, c) in contexts.iter().enumerate() {
            let name = c.name.clone();
            let active = sel.as_ref().is_some_and(|s| s.context == c.name);
            let label = if c.local { c.name.clone() } else { format!("{} (원격)", c.name) };
            ctx_row = ctx_row.child(
                Button::new(("ctx", i))
                    .label(label)
                    .compact()
                    .small()
                    .when(active, |b| b.primary())
                    .when(!c.local && !active, |b| b.warning())
                    .on_click(cx.listener(move |this, _, w, cx| this.dispatch(Event::SelectContext(name.clone()), w, cx))),
            );
        }
        if contexts.is_empty() {
            ctx_row = ctx_row.child(div().text_sm().child(self.kube_error.clone().unwrap_or_else(|| "context 없음".into())));
        }

        let mut ns_row = h_flex().gap_1().flex_wrap().child(div().text_sm().text_color(theme.muted_foreground).child("Namespace"));
        if let Some(s) = &sel {
            let mut names = self.state.namespaces.clone();
            if !names.contains(&s.namespace) {
                names.insert(0, s.namespace.clone());
            }
            for (i, n) in names.into_iter().enumerate() {
                let active = s.namespace == n;
                let nn = n.clone();
                ns_row = ns_row.child(
                    Button::new(("ns", i))
                        .label(n)
                        .compact()
                        .small()
                        .when(active, |b| b.primary())
                        .on_click(cx.listener(move |this, _, w, cx| this.dispatch(Event::SelectNamespace(nn.clone()), w, cx))),
                );
            }
            ns_row = ns_row.child(div().w(px(160.)).child(Input::new(&self.inputs.namespace).id("ns-input").small()));
        }

        let terminal = self.state.terminal.clone();
        let mismatch = self.state.terminal_mismatch();
        let align: Vec<String> = self.state.align_terminal_commands().iter().map(Command::display).collect();
        let term_text = match &terminal {
            Some((c, n)) => format!("터미널 기준: {c} / {n}"),
            None => "터미널 기준: (current-context 없음)".into(),
        };
        let term_row = h_flex()
            .gap_2()
            .text_sm()
            .child(div().text_color(if mismatch { theme.warning } else { theme.muted_foreground }).child(term_text))
            .when(mismatch && sel.is_some(), |d| {
                let text = align.join("\n");
                d.child(div().text_color(theme.warning).child("앱 선택과 다릅니다. 짧은 명령은 터미널 대상에서 실행됩니다."))
                    .child(
                        Button::new("align-copy")
                            .label("맞추는 명령 복사")
                            .compact()
                            .small()
                            .on_click(cx.listener(move |this, _, _, cx| this.copy(text.clone(), cx))),
                    )
            })
            .when(self.state.is_remote(), |d| {
                d.child(
                    div()
                        .px_2()
                        .rounded_md()
                        .bg(theme.danger)
                        .text_color(theme.background)
                        .child("원격 클러스터: 변경 명령은 이름을 다시 입력해야 실행됩니다"),
                )
            });

        v_flex()
            .gap_1()
            .p_2()
            .border_b_1()
            .border_color(theme.border)
            .child(ctx_row)
            .child(ns_row)
            .child(term_row)
    }

    fn render_sidebar(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let mut col = v_flex().w(px(170.)).gap_1().p_2().border_r_1().border_color(theme.border);
        col = col.child(div().text_xs().text_color(theme.muted_foreground).child("리소스"));
        for (i, k) in ResourceKind::ALL.iter().copied().enumerate() {
            let active = self.screen == Screen::List && self.state.resource == k;
            col = col.child(
                Button::new(("res", i))
                    .label(k.label())
                    .compact()
                    .when(active, |b| b.primary())
                    .when(!active, |b| b.ghost())
                    .on_click(cx.listener(move |this, _, w, cx| {
                        this.screen = Screen::List;
                        this.create = None;
                        this.dispatch(Event::SelectResource(k), w, cx);
                    })),
            );
        }
        let sessions = self.state.sessions.len();
        col.child(div().h(px(8.)))
            .child(div().text_xs().text_color(theme.muted_foreground).child("도구"))
            .child(
                Button::new("nav-topology")
                    .label("클러스터 구조")
                    .compact()
                    .when(self.screen == Screen::Topology, |b| b.primary())
                    .when(self.screen != Screen::Topology, |b| b.ghost())
                    .on_click(cx.listener(|this, _, w, cx| this.open_topology(w, cx))),
            )
            .child(
                Button::new("nav-history")
                    .label("히스토리")
                    .compact()
                    .when(self.screen == Screen::History, |b| b.primary())
                    .when(self.screen != Screen::History, |b| b.ghost())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.screen = Screen::History;
                        this.refresh_history(cx);
                    })),
            )
            .child(
                Button::new("nav-sessions")
                    .label(format!("세션 ({sessions})"))
                    .compact()
                    .when(self.screen == Screen::Sessions, |b| b.primary())
                    .when(self.screen != Screen::Sessions, |b| b.ghost())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.screen = Screen::Sessions;
                        cx.notify();
                    })),
            )
            .child(
                Button::new("nav-editor")
                    .label("YAML 편집기")
                    .compact()
                    .disabled(self.editor.is_none())
                    .when(self.screen == Screen::Editor, |b| b.primary())
                    .when(self.screen != Screen::Editor, |b| b.ghost())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.screen = Screen::Editor;
                        cx.notify();
                    })),
            )
            .child(
                Button::new("nav-start")
                    .label("시작 / 환경")
                    .compact()
                    .when(self.screen == Screen::Start, |b| b.primary())
                    .when(self.screen != Screen::Start, |b| b.ghost())
                    .on_click(cx.listener(|this, _, _, cx| this.open_start(cx))),
            )
    }

    /// A command line with full and short copy buttons.
    fn command_line(&mut self, id: &'static str, cmd: &Command, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let full = cmd.display();
        let short = self.state.short_copy(cmd);
        let full2 = full.clone();
        let short_text = short.text.clone();
        v_flex()
            .gap_1()
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .bg(theme.muted)
                            .font_family(MONO)
                            .text_sm()
                            .child(full),
                    )
                    .child(
                        Button::new((id, 0usize))
                            .label("복사")
                            .compact()
                            .small()
                            .on_click(cx.listener(move |this, _, _, cx| this.copy(full2.clone(), cx))),
                    )
                    .child(
                        Button::new((id, 1usize))
                            .label("짧은 형태 복사")
                            .compact()
                            .small()
                            .disabled(!short.allowed)
                            .on_click(cx.listener(move |this, _, _, cx| this.copy(short_text.clone(), cx))),
                    ),
            )
            .when_some(short.warning, |d, w| {
                d.child(div().text_xs().text_color(if short.allowed { theme.warning } else { theme.danger }).child(w))
            })
    }

    fn render_list_screen(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let kind = self.state.resource;
        let Some(query) = self.state.query_command() else {
            return v_flex()
                .p_4()
                .gap_2()
                .child("선택된 context가 없습니다.")
                .child(
                    Button::new("go-start")
                        .label("시작 화면에서 로컬 클러스터 만들기")
                        .primary()
                        .on_click(cx.listener(|this, _, _, cx| this.open_start(cx))),
                )
                .into_any_element();
        };
        let mut header = h_flex().gap_2().child(div().text_lg().child(kind.label()));
        header = match kind {
            ResourceKind::Deployments => header
                .child(Button::new("new-deploy").label("새 Deployment").compact().small().on_click(cx.listener(|this, _, _, cx| {
                    this.create = Some(CreateForm::Deployment);
                    cx.notify();
                })))
                .child(Button::new("new-yaml").label("YAML로 작성").compact().small().on_click(cx.listener(|this, _, w, cx| this.new_manifest(w, cx)))),
            ResourceKind::Namespaces => header.child(Button::new("new-ns").label("새 Namespace").compact().small().on_click(cx.listener(|this, _, _, cx| {
                this.create = Some(CreateForm::Namespace);
                cx.notify();
            }))),
            _ => header,
        };

        let status: Option<(Hsla, String)> = match &self.state.list.status {
            ListStatus::Loading => Some((theme.muted_foreground, "불러오는 중…".into())),
            ListStatus::Empty => Some((theme.muted_foreground, format!("No resources found in {} namespace.", self.state.selection.as_ref().map(|s| s.namespace.as_str()).unwrap_or("")))),
            ListStatus::Ready => None,
            ListStatus::Failed { error } => Some((
                theme.danger,
                format!(
                    "연결 실패: {error}{}",
                    self.state.list.last_ok.map(|t| format!(" (마지막 성공 {})", t.with_timezone(&chrono::Local).format("%H:%M:%S"))).unwrap_or_default()
                ),
            )),
            ListStatus::Forbidden { error } => Some((theme.danger, format!("권한이 없습니다 (RBAC): {error}"))),
        };
        let dim = matches!(self.state.list.status, ListStatus::Failed { .. });

        let cols = columns(kind);
        let mut widths: Vec<usize> = cols.iter().map(|c| c.len()).collect();
        for r in &self.state.list.rows {
            for (i, c) in r.cells.iter().enumerate() {
                if let Some(w) = widths.get_mut(i) {
                    *w = (*w).max(c.chars().count()).min(60);
                }
            }
        }
        let cell = |text: String, w: usize| div().w(px(w as f32 * 7.8 + 18.)).flex_none().overflow_hidden().child(text);
        let mut table = v_flex().font_family(MONO).text_sm().child(
            h_flex()
                .text_color(theme.muted_foreground)
                .children(cols.iter().zip(&widths).map(|(c, w)| cell(c.to_string(), *w))),
        );
        let selected = self.state.selected_row.clone();
        for (i, r) in self.state.list.rows.iter().enumerate() {
            let name = r.name.clone();
            let is_sel = selected.as_deref() == Some(r.name.as_str());
            let clickable = kind != ResourceKind::Events;
            table = table.child(
                h_flex()
                    .id(("row", i))
                    .when(is_sel, |d| d.bg(theme.accent))
                    .when(dim, |d| d.opacity(0.5))
                    .when(clickable, |d| {
                        d.cursor_pointer().on_click(cx.listener(move |this, _, w, cx| {
                            let next = if this.state.selected_row.as_deref() == Some(name.as_str()) { None } else { Some(name.clone()) };
                            this.dispatch(Event::SelectRow(next), w, cx);
                        }))
                    })
                    .children(r.cells.iter().zip(&widths).map(|(c, w)| cell(c.clone(), *w))),
            );
        }

        let left = v_flex()
            .flex_1()
            .min_w_0()
            .gap_2()
            .p_2()
            .child(header)
            .child(div().text_xs().text_color(theme.muted_foreground).child("이 목록과 같은 결과를 터미널에서 보려면:"))
            .child(self.command_line("query", &query, cx))
            .when_some(self.create, |d, f| d.child(self.render_create_form(f, cx)))
            .when_some(status, |d, (color, text)| d.child(div().text_sm().text_color(color).child(text)))
            .child(div().id("list-scroll").flex_1().overflow_scroll().child(table));

        h_flex()
            .size_full()
            .items_start()
            .child(left)
            .when(self.state.selected_row.is_some() && kind != ResourceKind::Events, |d| d.child(self.render_detail(window, cx)))
            .into_any_element()
    }

    fn render_create_form(&mut self, form: CreateForm, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let field = |label: &str, st: &Entity<InputState>, id: &'static str| {
            v_flex().gap_1().child(div().text_xs().child(label.to_string())).child(div().w(px(150.)).child(Input::new(st).id(id).small()))
        };
        let body = match form {
            CreateForm::Deployment => h_flex()
                .gap_2()
                .items_end()
                .child(field("이름", &self.inputs.dep_name, "dep-name"))
                .child(field("이미지", &self.inputs.dep_image, "dep-image"))
                .child(field("replicas", &self.inputs.dep_replicas, "dep-replicas"))
                .child(field("포트(선택)", &self.inputs.dep_port, "dep-port"))
                .child(Button::new("dep-propose").label("명령 만들기").primary().compact().on_click(cx.listener(|this, _, w, cx| {
                    let Some(t) = this.state.target() else { return };
                    let name = this.value(&this.inputs.dep_name, cx);
                    let image = this.value(&this.inputs.dep_image, cx);
                    let replicas = this.value(&this.inputs.dep_replicas, cx).parse().unwrap_or(1);
                    let port = this.value(&this.inputs.dep_port, cx).parse().ok();
                    if name.is_empty() || image.is_empty() {
                        this.toast = Some("이름과 이미지를 입력하세요".into());
                        cx.notify();
                        return;
                    }
                    this.propose(build::create_deployment(&t, &name, &image, replicas, port), w, cx);
                }))),
            CreateForm::Namespace => h_flex()
                .gap_2()
                .items_end()
                .child(field("이름", &self.inputs.ns_name, "ns-name"))
                .child(Button::new("ns-propose").label("명령 만들기").primary().compact().on_click(cx.listener(|this, _, w, cx| {
                    let Some(t) = this.state.target() else { return };
                    let name = this.value(&this.inputs.ns_name, cx);
                    if !name.is_empty() {
                        this.propose(build::create_namespace(&t, &name), w, cx);
                    }
                }))),
        };
        v_flex()
            .gap_1()
            .p_2()
            .border_1()
            .border_color(theme.border)
            .rounded_md()
            .child(
                h_flex()
                    .justify_between()
                    .child(div().text_xs().text_color(theme.muted_foreground).child("입력하면 아래 명령 패널에 kubectl 명령이 만들어집니다. 실행은 패널에서 합니다."))
                    .child(Button::new("form-close").label("닫기").ghost().compact().small().on_click(cx.listener(|this, _, _, cx| {
                        this.create = None;
                        cx.notify();
                    }))),
            )
            .child(body)
    }

    fn render_detail(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let kind = self.state.resource;
        let name = self.state.selected_row.clone().unwrap_or_default();
        let t = self.state.target();
        let busy = self.state.running.is_some();

        let mut actions = h_flex().gap_1().flex_wrap();
        {
            let n = name.clone();
            actions = actions.child(Button::new("act-describe").label("describe").compact().small().disabled(busy).on_click(cx.listener(move |this, _, w, cx| {
                if let Some(t) = this.state.target() {
                    this.detail_tab = DetailTab::Info;
                    this.dispatch(Event::RunReadOnly { command: build::describe(&t, kind, &n), purpose: RunPurpose::Describe }, w, cx);
                }
            })));
            let n = name.clone();
            actions = actions.child(Button::new("act-yaml").label("YAML").compact().small().disabled(busy).on_click(cx.listener(move |this, _, w, cx| {
                if let Some(t) = this.state.target() {
                    this.detail_tab = DetailTab::Info;
                    this.dispatch(Event::RunReadOnly { command: build::get_yaml(&t, kind, &n), purpose: RunPurpose::Yaml }, w, cx);
                }
            })));
            if has_logs(kind) {
                actions = actions.child(Button::new("act-logs").label("로그").compact().small().on_click(cx.listener(|this, _, _, cx| this.open_logs(None, false, cx))));
            }
            let n = name.clone();
            actions = actions.child(Button::new("act-delete").label("삭제").danger().compact().small().on_click(cx.listener(move |this, _, w, cx| {
                if let Some(t) = this.state.target() {
                    this.propose(build::delete(&t, kind, &n), w, cx);
                }
            })));
        }

        let mut extra = v_flex().gap_1();
        let small_input = |st: &Entity<InputState>, id: &'static str| div().w(px(80.)).child(Input::new(st).id(id).small());
        if kind == ResourceKind::Deployments {
            let (n1, n2, n3) = (name.clone(), name.clone(), name.clone());
            extra = extra
                .child(
                    h_flex()
                        .gap_1()
                        .child(small_input(&self.inputs.scale, "scale-n"))
                        .child(Button::new("act-scale").label("scale").compact().small().on_click(cx.listener(move |this, _, w, cx| {
                            let Some(t) = this.state.target() else { return };
                            match this.value(&this.inputs.scale, cx).parse() {
                                Ok(r) => this.propose(build::scale(&t, &n1, r), w, cx),
                                Err(_) => this.toast = Some("replicas는 숫자여야 합니다".into()),
                            }
                        })))
                        .child(Button::new("act-restart").label("rollout restart").compact().small().on_click(cx.listener(move |this, _, w, cx| {
                            if let Some(t) = this.state.target() {
                                this.propose(build::rollout_restart(&t, &n2), w, cx);
                            }
                        })))
                        .child(Button::new("act-status").label("rollout status").compact().small().on_click(cx.listener(move |this, _, w, cx| {
                            if let Some(t) = this.state.target() {
                                this.propose(build::rollout_status(&t, &n3), w, cx);
                            }
                        }))),
                )
                .child({
                    let n = name.clone();
                    let mut row = h_flex()
                        .gap_1()
                        .child(small_input(&self.inputs.expose_port, "expose-port"))
                        .child(small_input(&self.inputs.expose_target, "expose-target"));
                    for (i, ty) in [ServiceType::ClusterIP, ServiceType::NodePort, ServiceType::LoadBalancer].into_iter().enumerate() {
                        row = row.child(
                            Button::new(("svc-type", i))
                                .label(ty.as_str())
                                .compact()
                                .small()
                                .when(self.expose_type == ty, |b| b.primary())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.expose_type = ty;
                                    cx.notify();
                                })),
                        );
                    }
                    row.child(Button::new("act-expose").label("expose").compact().small().on_click(cx.listener(move |this, _, w, cx| {
                        let Some(t) = this.state.target() else { return };
                        let Ok(port) = this.value(&this.inputs.expose_port, cx).parse() else {
                            this.toast = Some("포트는 숫자여야 합니다".into());
                            cx.notify();
                            return;
                        };
                        let target = this.value(&this.inputs.expose_target, cx).parse().ok();
                        this.propose(build::expose(&t, &n, port, target, this.expose_type), w, cx);
                    })))
                });
        }
        if matches!(kind, ResourceKind::Pods | ResourceKind::Services) {
            let n = name.clone();
            extra = extra.child(
                h_flex()
                    .gap_1()
                    .child(small_input(&self.inputs.pf_local, "pf-local"))
                    .child(div().child(":"))
                    .child(small_input(&self.inputs.pf_remote, "pf-remote"))
                    .child(Button::new("act-pf").label("port-forward").compact().small().on_click(cx.listener(move |this, _, w, cx| {
                        let Some(t) = this.state.target() else { return };
                        let (Ok(l), Ok(r)) = (this.value(&this.inputs.pf_local, cx).parse(), this.value(&this.inputs.pf_remote, cx).parse()) else {
                            this.toast = Some("포트는 숫자여야 합니다".into());
                            cx.notify();
                            return;
                        };
                        this.propose(build::port_forward(&t, kind, &n, l, r), w, cx);
                    }))),
            );
        }

        let body: AnyElement = match (self.detail_tab, &self.logs) {
            (DetailTab::Logs, Some(l)) => {
                let cmd = t
                    .as_ref()
                    .map(|t| {
                        let mut c = build::logs(t, &l.pod, l.container.as_deref(), !l.previous, l.previous);
                        c.argv.push(format!("--tail={LOG_TAIL}"));
                        c
                    })
                    .map(|c| c.display())
                    .unwrap_or_default();
                let mut bar = h_flex().gap_1().flex_wrap();
                if l.containers.len() > 1 {
                    for (i, c) in l.containers.iter().enumerate() {
                        let cc = c.clone();
                        let prev = l.previous;
                        bar = bar.child(
                            Button::new(("ctr", i))
                                .label(c.clone())
                                .compact()
                                .small()
                                .when(l.container.as_deref() == Some(c.as_str()), |b| b.primary())
                                .on_click(cx.listener(move |this, _, _, cx| this.open_logs(Some(cc.clone()), prev, cx))),
                        );
                    }
                }
                let (cont, prev) = (l.container.clone(), l.previous);
                bar = bar.child(
                    Button::new("logs-prev")
                        .label("이전 컨테이너(--previous)")
                        .compact()
                        .small()
                        .when(prev, |b| b.primary())
                        .on_click(cx.listener(move |this, _, _, cx| this.open_logs(cont.clone(), !prev, cx))),
                );
                let status = match &l.ended {
                    None => "스트리밍 중…".to_string(),
                    Some(None) => "스트림 종료".to_string(),
                    Some(Some(e)) => format!("오류: {e}"),
                };
                v_flex()
                    .gap_1()
                    .flex_1()
                    .min_h_0()
                    .child(div().text_xs().text_color(theme.muted_foreground).child("같은 로그를 터미널에서 보려면 (앱은 kube-rs로 직접 읽습니다):"))
                    .child(div().font_family(MONO).text_xs().bg(theme.muted).px_1().child(cmd))
                    .child(bar)
                    .child(div().text_xs().text_color(theme.muted_foreground).child(status))
                    .child(
                        div()
                            .id("logs-scroll")
                            .flex_1()
                            .overflow_scroll()
                            .font_family(MONO)
                            .text_xs()
                            .children(l.lines.iter().map(|s| div().child(s.clone()))),
                    )
                    .into_any_element()
            }
            _ => match self.state.detail.clone() {
                Some(d) => {
                    let can_edit = d.purpose == RunPurpose::Yaml && d.exit_code == Some(0);
                    let text = d.text.clone();
                    let n = name.clone();
                    v_flex()
                        .gap_1()
                        .flex_1()
                        .min_h_0()
                        .child(div().font_family(MONO).text_xs().bg(theme.muted).px_1().child(d.command.clone()))
                        .child(
                            h_flex()
                                .gap_1()
                                .child(div().text_xs().text_color(theme.muted_foreground).child(format!("exit {}", d.exit_code.map(|c| c.to_string()).unwrap_or("-".into()))))
                                .when(can_edit, |h| {
                                    h.child(Button::new("act-edit").label("편집기로 열기").compact().small().on_click(cx.listener(move |this, _, w, cx| {
                                        this.open_editor(&text, kind, &n, w, cx);
                                    })))
                                }),
                        )
                        .child(
                            div()
                                .id("detail-scroll")
                                .flex_1()
                                .overflow_scroll()
                                .font_family(MONO)
                                .text_xs()
                                .children(d.text.lines().map(|s| div().child(s.to_string())).collect::<Vec<_>>()),
                        )
                        .into_any_element()
                }
                None => div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child("describe / YAML / 로그를 눌러 보세요. 변경 동작은 명령 패널에 명령을 만들어 둡니다.")
                    .into_any_element(),
            },
        };

        v_flex()
            .w(px(560.))
            .h_full()
            .gap_2()
            .p_2()
            .border_l_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .justify_between()
                    .child(div().text_base().child(format!("{}/{}", kind.singular(), name)))
                    .child(Button::new("detail-close").label("닫기").ghost().compact().small().on_click(cx.listener(|this, _, w, cx| this.dispatch(Event::SelectRow(None), w, cx)))),
            )
            .child(actions)
            .child(extra)
            .child(body)
    }

    fn render_history(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let mut list = v_flex().gap_1();
        for (i, r) in self.history.iter().enumerate() {
            let rr = r.clone();
            let ts = r.ts.with_timezone(&chrono::Local).format("%m-%d %H:%M:%S").to_string();
            let code = r.exit_code.map(|c| c.to_string()).unwrap_or("-".into());
            list = list.child(
                h_flex()
                    .gap_2()
                    .text_sm()
                    .child(div().w(px(110.)).text_color(theme.muted_foreground).child(ts))
                    .child(div().w(px(40.)).text_color(if r.exit_code == Some(0) { theme.success } else { theme.danger }).child(code))
                    .child(div().flex_1().font_family(MONO).child(r.display.clone()))
                    .when(r.edited, |d| d.child(div().text_xs().text_color(theme.muted_foreground).child("직접 수정")))
                    .child(
                        Button::new(("hist", i))
                            .label(if r.can_rerun() { "다시 제안" } else { "마스킹됨" })
                            .compact()
                            .small()
                            .disabled(!r.can_rerun())
                            .on_click(cx.listener(move |this, _, w, cx| {
                                this.propose(Command::from_argv(rr.argv.clone()), w, cx);
                            })),
                    ),
            );
        }
        v_flex()
            .size_full()
            .p_2()
            .gap_2()
            .child(div().text_lg().child("히스토리"))
            .child(div().text_xs().text_color(theme.muted_foreground).child(format!("명령 패널에서 실행한 명령이 저장됩니다: {}", self.backend.history.path().display())))
            .child(div().w(px(320.)).child(Input::new(&self.inputs.history_search).id("history-search")))
            .when(self.history.is_empty(), |d| d.child(div().text_sm().child("아직 기록이 없습니다.")))
            .child(div().id("history-scroll").flex_1().overflow_y_scroll().child(list))
            .into_any_element()
    }

    fn render_sessions(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let mut list = v_flex().gap_2();
        for s in self.state.sessions.clone() {
            let lines = self.backend.session_lines(s.id);
            let id = s.id;
            list = list.child(
                v_flex()
                    .gap_1()
                    .p_2()
                    .border_1()
                    .border_color(theme.border)
                    .rounded_md()
                    .child(
                        h_flex()
                            .gap_2()
                            .child(div().flex_1().font_family(MONO).text_sm().child(s.display.clone()))
                            .child(Button::new(("stop", id as usize)).label("중지").danger().compact().small().on_click(cx.listener(move |this, _, w, cx| this.dispatch(Event::StopSession(id), w, cx)))),
                    )
                    .child(div().font_family(MONO).text_xs().children(lines.iter().rev().take(20).rev().map(|l| div().child(l.clone())))),
            );
        }
        v_flex()
            .size_full()
            .p_2()
            .gap_2()
            .child(div().text_lg().child("세션"))
            .child(div().text_xs().text_color(theme.muted_foreground).child("port-forward 처럼 계속 실행되는 명령입니다. context를 바꾸거나 앱을 끄면 모두 중지됩니다. 터미널에서는 Ctrl+C로 멈춥니다."))
            .when(self.state.sessions.is_empty(), |d| d.child(div().text_sm().child("실행 중인 세션이 없습니다.")))
            .child(div().id("sessions-scroll").flex_1().overflow_y_scroll().child(list))
            .into_any_element()
    }

    fn render_start(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let mut checks = v_flex().gap_1();
        match &self.env_checks {
            None => checks = checks.child(div().text_sm().child("도구를 확인하는 중…")),
            Some(list) => {
                for c in list {
                    checks = checks.child(
                        h_flex()
                            .gap_2()
                            .text_sm()
                            .child(div().w(px(24.)).text_color(if c.ok { theme.success } else { theme.danger }).child(if c.ok { "OK" } else { "X" }))
                            .child(div().w(px(330.)).font_family(MONO).child(c.command.clone()))
                            .child(div().flex_1().text_color(theme.muted_foreground).child(c.output.lines().next().unwrap_or("").to_string())),
                    );
                }
            }
        }
        let kc = self
            .backend
            .kubeconfig_path
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "(없음)".into());
        v_flex()
            .size_full()
            .p_4()
            .gap_3()
            .child(div().text_lg().child("시작 / 환경"))
            .child(div().text_sm().child(format!("kubeconfig: {kc}")))
            .when_some(self.kube_error.clone(), |d, e| d.child(div().text_sm().text_color(theme.warning).child(e)))
            .child(div().text_sm().child(format!("context {}개", self.state.contexts.len())))
            .child(div().text_base().child("필요한 도구"))
            .child(div().text_xs().text_color(theme.muted_foreground).child("macOS: Docker Desktop을 켜고 `brew install kubectl kind` 로 설치합니다."))
            .child(checks)
            .child(Button::new("env-recheck").label("다시 확인").compact().small().on_click(cx.listener(|this, _, _, cx| {
                this.env_checks = None;
                this.backend.check_environment();
                cx.notify();
            })))
            .child(div().text_base().child("로컬 연습 클러스터 (kind)"))
            .child(div().text_xs().text_color(theme.muted_foreground).child("Docker 안에 Kubernetes 클러스터를 만듭니다. 처음에는 이미지를 받느라 몇 분 걸립니다. 만들면 kubeconfig에 kind-<이름> context가 추가되고 앱이 자동으로 읽습니다."))
            .child(
                h_flex()
                    .gap_2()
                    .child(div().w(px(160.)).child(Input::new(&self.inputs.kind_name).id("kind-name").small()))
                    .child(Button::new("kind-create").label("클러스터 만들기 명령").primary().compact().on_click(cx.listener(|this, _, w, cx| {
                        let n = this.value(&this.inputs.kind_name, cx);
                        if !n.is_empty() {
                            this.dispatch(Event::Propose { command: build::kind_create(&n), origin: Origin::StartScreen }, w, cx);
                        }
                    })))
                    .child(Button::new("kind-delete").label("클러스터 삭제 명령").danger().compact().on_click(cx.listener(|this, _, w, cx| {
                        let n = this.value(&this.inputs.kind_name, cx);
                        if !n.is_empty() {
                            this.dispatch(Event::Propose { command: build::kind_delete(&n), origin: Origin::StartScreen }, w, cx);
                        }
                    }))),
            )
            .into_any_element()
    }

    fn render_editor(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let Some(ed) = &self.editor else {
            return div().p_4().child("열린 YAML이 없습니다.").into_any_element();
        };
        let path = ed.path.display().to_string();
        let diff = self.state.detail.as_ref().filter(|d| d.purpose == RunPurpose::Diff).cloned();
        let busy = self.state.running.is_some();
        let diff_view = diff.map(|d| {
            let (color, head) = match d.diff {
                Some(DiffResult::NoChanges) => (theme.success, "변경 없음 (kubectl diff 종료 코드 0)".to_string()),
                Some(DiffResult::Changes) => (theme.warning, "클러스터와 다릅니다 (종료 코드 1). apply하면 아래가 바뀝니다.".to_string()),
                _ => (theme.danger, format!("diff 실패 (종료 코드 {:?})", d.exit_code)),
            };
            v_flex()
                .gap_1()
                .max_h(px(260.))
                .child(div().font_family(MONO).text_xs().bg(theme.muted).px_1().child(d.command.clone()))
                .child(div().text_sm().text_color(color).child(head))
                .child(
                    div().id("diff-scroll").overflow_y_scroll().font_family(MONO).text_xs().children(d.text.lines().map(|l| {
                        let c = if l.starts_with('+') {
                            theme.success
                        } else if l.starts_with('-') {
                            theme.danger
                        } else {
                            theme.foreground
                        };
                        div().text_color(c).child(l.to_string())
                    }).collect::<Vec<_>>()),
                )
        });
        v_flex()
            .size_full()
            .p_2()
            .gap_2()
            .child(
                h_flex()
                    .gap_2()
                    .child(div().text_lg().child("YAML 편집기"))
                    .child(div().flex_1().font_family(MONO).text_xs().text_color(theme.muted_foreground).child(path))
                    .when_some(ed.saved.clone(), |d, t| d.child(div().text_xs().child(format!("저장됨 {t}"))))
                    .when_some(ed.error.clone(), |d, e| d.child(div().text_xs().text_color(theme.danger).child(e))),
            )
            .child(
                h_flex()
                    .gap_1()
                    .child(Button::new("ed-save").label("저장").compact().small().on_click(cx.listener(|this, _, _, cx| {
                        this.save_editor(cx);
                    })))
                    .child(Button::new("ed-diff").label("저장 후 diff").compact().small().disabled(busy).on_click(cx.listener(|this, _, w, cx| {
                        if let (Some(p), Some(t)) = (this.save_editor(cx), this.state.target()) {
                            this.dispatch(Event::RunReadOnly { command: build::diff_file(&t, &p), purpose: RunPurpose::Diff }, w, cx);
                        }
                    })))
                    .child(Button::new("ed-apply").label("저장 후 apply 명령").primary().compact().small().on_click(cx.listener(|this, _, w, cx| {
                        if let (Some(p), Some(t)) = (this.save_editor(cx), this.state.target()) {
                            this.propose(build::apply_file(&t, &p), w, cx);
                        }
                    })))
                    .child(div().text_xs().text_color(theme.muted_foreground).child("파일은 그대로 남으니 터미널에서 같은 명령으로 다시 쓸 수 있습니다.")),
            )
            .child(div().flex_1().min_h_0().child(gpui_kit::component::input::Editor::new(&ed.state).h_full()))
            .children(diff_view)
            .into_any_element()
    }

    fn render_panel(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let pending = self.state.pending.clone();
        let running = self.state.running.clone();
        let mut panel = v_flex().gap_1().p_2().border_t_1().border_color(theme.border).max_h(px(320.));

        let pending_cmd = pending.as_ref().map(|p| Command::from_argv(p.text.split_whitespace().map(String::from)));
        panel = panel.child(
            h_flex()
                .gap_2()
                .child(div().text_sm().w(px(70.)).child("실행 예정"))
                .child(div().flex_1().font_family(MONO).child(Input::new(&self.inputs.pending).id("pending")))
                .child(Button::new("execute").label("실행").primary().compact().on_click(cx.listener(|this, _, w, cx| this.execute(w, cx))))
                .child(Button::new("discard").label("지우기").ghost().compact().disabled(pending.is_none()).on_click(cx.listener(|this, _, w, cx| this.dispatch(Event::DiscardPending, w, cx)))),
        );
        if let Some(p) = &pending {
            let full = p.text.clone();
            let short = pending_cmd.as_ref().map(|c| self.state.short_copy(c));
            panel = panel.child(
                h_flex()
                    .gap_2()
                    .child(div().w(px(70.)))
                    .child(Button::new("pending-copy").label("복사").compact().small().on_click(cx.listener(move |this, _, _, cx| this.copy(full.clone(), cx))))
                    .when_some(short.clone(), |d, s| {
                        let text = s.text.clone();
                        d.child(Button::new("pending-short").label("짧은 형태 복사").compact().small().disabled(!s.allowed).on_click(cx.listener(move |this, _, _, cx| this.copy(text.clone(), cx))))
                    })
                    .when(p.edited(), |d| d.child(div().text_xs().text_color(theme.muted_foreground).child("직접 수정함 · 실행 전 정책 검사를 다시 거칩니다"))),
            );
            if let Some(w) = short.and_then(|s| s.warning) {
                panel = panel.child(div().pl(px(78.)).text_xs().text_color(theme.warning).child(w));
            }
            if let Some(c) = &p.confirm {
                panel = panel.child(
                    h_flex()
                        .gap_2()
                        .child(div().w(px(70.)).text_sm().text_color(theme.danger).child("확인"))
                        .child(div().text_sm().child(format!("`{c}` 을(를) 입력:")))
                        .child(div().w(px(220.)).child(Input::new(&self.inputs.confirm).id("confirm").small())),
                );
            }
            if let Some(m) = &p.message {
                panel = panel.child(div().pl(px(78.)).text_sm().text_color(theme.warning).child(m.clone()));
            }
        }
        if let Some(r) = &running {
            panel = panel.child(
                h_flex()
                    .gap_2()
                    .child(div().text_sm().text_color(theme.primary).child(format!("실행 중: {}", r.display)))
                    .child(Button::new("cancel-run").label("취소").danger().compact().small().on_click(cx.listener(|this, _, w, cx| this.dispatch(Event::CancelRun, w, cx)))),
            );
            if !r.streamed.is_empty() {
                panel = panel.child(
                    div()
                        .id("stream-scroll")
                        .max_h(px(120.))
                        .overflow_y_scroll()
                        .font_family(MONO)
                        .text_xs()
                        .children(r.streamed.iter().rev().take(40).rev().map(|l| div().child(l.clone())).collect::<Vec<_>>()),
                );
            }
        }
        if let Some(lr) = &self.state.last_result {
            let o = &lr.outcome;
            let head = if o.cancelled {
                "취소됨".to_string()
            } else if o.timed_out {
                "시간 초과로 중단됨".to_string()
            } else {
                format!("exit {} · {:.1}s", o.exit_code.map(|c| c.to_string()).unwrap_or("-".into()), o.duration.as_secs_f32())
            };
            let color = if o.success() { theme.success } else { theme.danger };
            let text = [o.stdout.trim_end(), o.stderr.trim_end()].iter().filter(|s| !s.is_empty()).cloned().collect::<Vec<_>>().join("\n");
            panel = panel.child(
                v_flex()
                    .gap_1()
                    .child(
                        h_flex()
                            .gap_2()
                            .child(div().text_sm().text_color(color).child(head))
                            .child(div().flex_1().font_family(MONO).text_xs().text_color(theme.muted_foreground).child(lr.display.clone()))
                            .when(o.truncated, |d| d.child(div().text_xs().child("출력이 1 MiB에서 잘렸습니다"))),
                    )
                    .child(
                        div()
                            .id("result-scroll")
                            .max_h(px(150.))
                            .overflow_y_scroll()
                            .font_family(MONO)
                            .text_xs()
                            .children(text.lines().map(|l| div().child(l.to_string())).collect::<Vec<_>>()),
                    ),
            );
        }
        if let Some(n) = self.state.notice.clone().or(self.toast.clone()) {
            panel = panel.child(
                h_flex()
                    .gap_2()
                    .child(div().text_sm().text_color(theme.warning).child(n))
                    .child(Button::new("notice-close").label("확인").ghost().compact().small().on_click(cx.listener(|this, _, _, cx| {
                        this.state.notice = None;
                        this.toast = None;
                        cx.notify();
                    }))),
            );
        }
        panel
    }
}

impl Render for AppView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let main = match self.screen {
            Screen::List => self.render_list_screen(window, cx),
            Screen::History => self.render_history(cx),
            Screen::Sessions => self.render_sessions(cx),
            Screen::Start => self.render_start(cx),
            Screen::Editor => self.render_editor(cx),
            Screen::Topology => self.render_topology(cx),
        };
        v_flex()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(self.render_top(cx))
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .items_start()
                    .child(self.render_sidebar(cx))
                    .child(div().flex_1().h_full().min_w_0().child(main)),
            )
            .child(self.render_panel(cx))
    }
}

mod topology;

#[cfg(test)]
mod tests;
