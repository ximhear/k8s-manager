//! The application state machine.
//!
//! GPUI views render [`AppState`] and turn user input into [`Event`]s. The
//! state answers with [`Effect`]s (start a watcher, run a process, ...) that
//! the app performs and reports back as further events. Nothing here touches
//! a window, a process or a cluster, so the whole flow is unit-testable.

use crate::command::{build, Command, ResourceKind, Target};
use crate::history::{self, Record};
use crate::manifest::{interpret_diff, DiffResult};
use crate::policy::{self, Class, ExecMode, Origin, Selection};
use crate::runner::RunOutcome;
use crate::shell;
use crate::topology::Snapshot;
use std::time::Duration;

/// Watch errors in a row before the list is marked as failed.
pub const ERRORS_BEFORE_FAILED: u32 = 3;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextInfo {
    pub name: String,
    pub server: String,
    pub local: bool,
    pub default_namespace: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListRow {
    pub name: String,
    pub cells: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListStatus {
    Loading,
    Ready,
    Empty,
    /// Connection problem; rows are the last good list, shown dimmed.
    Failed { error: String },
    Forbidden { error: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListView {
    pub status: ListStatus,
    pub rows: Vec<ListRow>,
    pub last_ok: Option<chrono::DateTime<chrono::Utc>>,
    errors: u32,
}

impl ListView {
    fn loading() -> Self {
        Self { status: ListStatus::Loading, rows: vec![], last_ok: None, errors: 0 }
    }
}

/// Column headers per resource, matching `kubectl get` (pods with `-o wide`).
pub fn columns(kind: ResourceKind) -> &'static [&'static str] {
    match kind {
        ResourceKind::Namespaces => &["NAME", "STATUS", "AGE"],
        ResourceKind::Pods => &["NAME", "READY", "STATUS", "RESTARTS", "AGE", "IP", "NODE", "NOMINATED NODE", "READINESS GATES"],
        ResourceKind::Deployments => &["NAME", "READY", "UP-TO-DATE", "AVAILABLE", "AGE"],
        ResourceKind::Services => &["NAME", "TYPE", "CLUSTER-IP", "EXTERNAL-IP", "PORT(S)", "AGE"],
        ResourceKind::Events => &["LAST SEEN", "TYPE", "REASON", "OBJECT", "MESSAGE"],
    }
}

/// A command waiting in the panel's "실행 예정" line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pending {
    pub text: String,
    pub origin: Origin,
    /// The text as the app first proposed it; differs once the user edits.
    pub proposed: String,
    /// Text the user must type before a remote mutation runs.
    pub confirm: Option<String>,
    pub confirm_input: String,
    pub message: Option<String>,
}

impl Pending {
    pub fn edited(&self) -> bool {
        self.text.trim() != self.proposed.trim()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunPurpose {
    Panel,
    Describe,
    Yaml,
    Diff,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Running {
    pub run_id: u64,
    pub display: String,
    pub purpose: RunPurpose,
    pub streamed: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LastResult {
    pub display: String,
    pub outcome: RunOutcome,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Detail {
    pub purpose: RunPurpose,
    pub command: String,
    pub text: String,
    pub exit_code: Option<i32>,
    pub diff: Option<DiffResult>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionView {
    pub id: u64,
    pub display: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShortCopy {
    pub text: String,
    pub allowed: bool,
    pub warning: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TopologyStatus {
    /// Nothing read yet for the current context and scope.
    Loading,
    Ready,
    /// The last read failed; `snapshot` (if any) is the last good one.
    Failed(String),
}

/// State of the cluster structure screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TopologyView {
    /// Read every namespace (true) or only the selected one.
    pub all_namespaces: bool,
    pub status: TopologyStatus,
    pub snapshot: Option<Snapshot>,
    pub last_ok: Option<chrono::DateTime<chrono::Utc>>,
    /// Bumped when the context or scope changes; older results are dropped.
    pub generation: u64,
    in_flight: Option<u64>,
}

impl TopologyView {
    fn new() -> Self {
        Self { all_namespaces: true, status: TopologyStatus::Loading, snapshot: None, last_ok: None, generation: 0, in_flight: None }
    }

    /// The namespace to read, None for all.
    pub fn scope<'a>(&self, selected: &'a str) -> Option<&'a str> {
        (!self.all_namespaces).then_some(selected)
    }

    fn reset(&mut self) {
        self.generation += 1;
        self.status = TopologyStatus::Loading;
        self.snapshot = None;
        self.last_ok = None;
        self.in_flight = None;
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// Kubeconfig was read. `terminal` is (current-context, its namespace).
    ContextsLoaded { contexts: Vec<ContextInfo>, terminal: Option<(String, String)> },
    /// Kubeconfig changed on disk (e.g. `kind create cluster`).
    TerminalTargetChanged(Option<(String, String)>),
    SelectContext(String),
    SelectNamespace(String),
    SelectResource(ResourceKind),
    SelectRow(Option<String>),
    NamespacesLoaded(Vec<String>),
    ListSnapshot { generation: u64, rows: Vec<ListRow> },
    ListError { generation: u64, error: String, forbidden: bool },
    /// A GUI action proposes a command; nothing runs yet.
    Propose { command: Command, origin: Origin },
    EditPending(String),
    TypeConfirm(String),
    DiscardPending,
    /// The user pressed 실행.
    Execute,
    /// Run a read-only command right away (detail tabs, diff).
    RunReadOnly { command: Command, purpose: RunPurpose },
    RunOutput { run_id: u64, line: String },
    RunFinished { run_id: u64, outcome: RunOutcome },
    CancelRun,
    SessionStarted { id: u64, display: String },
    SessionFailed { message: String },
    SessionEnded { id: u64 },
    StopSession(u64),
    /// Read the cluster structure (screen opened, 새로고침, or the periodic refresh).
    RefreshTopology,
    SetTopologyScope { all_namespaces: bool },
    TopologyLoaded { generation: u64, result: Result<Snapshot, String> },
}

#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    StartWatch { generation: u64, context: String, namespace: String, kind: ResourceKind },
    LoadNamespaces { context: String },
    Run { run_id: u64, argv: Vec<String>, timeout: Duration, streaming: bool },
    CancelRun { run_id: u64 },
    StartSession { argv: Vec<String> },
    StopSession { id: u64 },
    StopAllSessions,
    AppendHistory(Record),
    /// Read nodes, pods, replicasets, deployments and services once.
    /// `namespace` None means all namespaces.
    LoadTopology { generation: u64, context: String, namespace: Option<String> },
}

#[derive(Debug, Clone, PartialEq)]
pub struct AppState {
    pub contexts: Vec<ContextInfo>,
    pub terminal: Option<(String, String)>,
    pub selection: Option<Selection>,
    pub namespaces: Vec<String>,
    pub resource: ResourceKind,
    pub generation: u64,
    pub list: ListView,
    pub selected_row: Option<String>,
    pub pending: Option<Pending>,
    pub running: Option<Running>,
    pub last_result: Option<LastResult>,
    pub detail: Option<Detail>,
    pub sessions: Vec<SessionView>,
    pub notice: Option<String>,
    pub topology: TopologyView,
    next_run_id: u64,
    /// argv, edited flag and context of the panel run in flight (for history).
    in_flight: Option<(Vec<String>, bool, String, String)>,
}

impl Default for AppState {
    fn default() -> Self {
        Self::new()
    }
}

impl AppState {
    pub fn new() -> Self {
        Self {
            contexts: vec![],
            terminal: None,
            selection: None,
            namespaces: vec![],
            resource: ResourceKind::Pods,
            generation: 0,
            list: ListView::loading(),
            selected_row: None,
            pending: None,
            running: None,
            last_result: None,
            detail: None,
            sessions: vec![],
            notice: None,
            topology: TopologyView::new(),
            next_run_id: 0,
            in_flight: None,
        }
    }

    pub fn target(&self) -> Option<Target> {
        self.selection.as_ref().map(|s| Target::new(&s.context, &s.namespace))
    }

    /// The command that produces the current list in a terminal.
    pub fn query_command(&self) -> Option<Command> {
        self.target().map(|t| build::list(&t, self.resource))
    }

    pub fn is_remote(&self) -> bool {
        self.selection.as_ref().is_some_and(|s| s.remote)
    }

    /// True when a short command pasted in a terminal would hit another target.
    pub fn terminal_mismatch(&self) -> bool {
        match (&self.selection, &self.terminal) {
            (Some(s), Some((c, n))) => s.context != *c || s.namespace != *n,
            (Some(_), None) => true,
            _ => false,
        }
    }

    /// Commands that make the terminal match the app's selection.
    pub fn align_terminal_commands(&self) -> Vec<Command> {
        let Some(s) = &self.selection else { return vec![] };
        let mut v = vec![];
        if self.terminal.as_ref().map(|t| &t.0) != Some(&s.context) {
            v.push(build::use_context(&s.context));
        }
        if self.terminal.as_ref().map(|t| &t.1) != Some(&s.namespace) {
            v.push(build::set_current_namespace(&s.namespace));
        }
        v
    }

    /// What the "짧은 형태 복사" button copies, with warnings.
    pub fn short_copy(&self, cmd: &Command) -> ShortCopy {
        let text = cmd.short_display();
        if !self.terminal_mismatch() {
            return ShortCopy { text, allowed: true, warning: None };
        }
        let (tc, tn) = self
            .terminal
            .clone()
            .unwrap_or_else(|| ("(없음)".into(), "default".into()));
        let mutating = self
            .selection
            .as_ref()
            .and_then(|s| policy::check(&cmd.argv, s, Origin::CommandPanel).ok())
            .is_some_and(|a| a.class == Class::Mutating);
        let allowed = !(self.is_remote() && mutating);
        let fix = self
            .align_terminal_commands()
            .iter()
            .map(Command::display)
            .collect::<Vec<_>>()
            .join("\n");
        let warning = if allowed {
            format!("터미널에서는 {tc}/{tn} 에서 실행됩니다. 맞추려면:\n{fix}")
        } else {
            format!("원격 클러스터의 변경 명령은 터미널 대상({tc}/{tn})이 달라 짧은 형태로 복사할 수 없습니다. 완전한 형태를 쓰거나 먼저 맞추세요:\n{fix}")
        };
        ShortCopy { text, allowed, warning: Some(warning) }
    }

    fn restart_watch(&mut self, effects: &mut Vec<Effect>) {
        let Some(s) = &self.selection else { return };
        self.generation += 1;
        self.list = ListView::loading();
        self.selected_row = None;
        self.detail = None;
        effects.push(Effect::StartWatch {
            generation: self.generation,
            context: s.context.clone(),
            namespace: s.namespace.clone(),
            kind: self.resource,
        });
    }

    fn select_context(&mut self, name: &str, effects: &mut Vec<Effect>) {
        let Some(info) = self.contexts.iter().find(|c| c.name == name).cloned() else {
            self.notice = Some(format!("context `{name}` 이(가) kubeconfig에 없습니다"));
            return;
        };
        if !self.sessions.is_empty() {
            effects.push(Effect::StopAllSessions);
            self.sessions.clear();
        }
        self.pending = None;
        self.namespaces.clear();
        self.topology.reset();
        self.selection = Some(Selection {
            context: info.name.clone(),
            namespace: info.default_namespace.clone().unwrap_or_else(|| "default".into()),
            remote: !info.local,
        });
        effects.push(Effect::LoadNamespaces { context: info.name.clone() });
        self.restart_watch(effects);
    }

    fn propose(&mut self, text: String, origin: Origin) {
        self.pending = Some(Pending {
            proposed: text.clone(),
            text,
            origin,
            confirm: None,
            confirm_input: String::new(),
            message: None,
        });
    }

    fn start_run(&mut self, argv: Vec<String>, timeout: Duration, purpose: RunPurpose, streaming: bool, effects: &mut Vec<Effect>) {
        self.next_run_id += 1;
        let run_id = self.next_run_id;
        self.running = Some(Running { run_id, display: shell::join(&argv), purpose, streamed: vec![] });
        effects.push(Effect::Run { run_id, argv, timeout, streaming });
    }

    fn execute(&mut self, effects: &mut Vec<Effect>) {
        let start_screen = self.pending.as_ref().is_some_and(|p| p.origin == Origin::StartScreen);
        let sel = match (self.selection.clone(), start_screen) {
            (Some(s), _) => s,
            // `kind create cluster` runs before any context exists.
            (None, true) => Selection { context: String::new(), namespace: "default".into(), remote: false },
            (None, false) => {
                if let Some(p) = &mut self.pending {
                    p.message = Some("먼저 context를 선택하세요".into());
                }
                return;
            }
        };
        let busy = self.running.is_some();
        let Some(p) = self.pending.as_mut() else { return };
        let argv = match shell::split(&p.text) {
            Ok(a) => a,
            Err(e) => {
                p.message = Some(e.to_string());
                return;
            }
        };
        let approved = match policy::check(&argv, &sel, p.origin) {
            Ok(a) => a,
            Err(e) => {
                p.message = Some(e.to_string());
                return;
            }
        };
        if approved.changed() {
            // Show the final command before it runs; the user presses 실행 again.
            p.text = approved.display();
            p.message = Some(format!(
                "앱이 {} 을(를) 넣었습니다. 실제로 실행될 명령을 확인하고 다시 실행을 누르세요.",
                approved.inserted.join(", ")
            ));
            return;
        }
        if let Some(c) = &approved.confirm {
            if p.confirm_input.trim() != c {
                p.confirm = Some(c.clone());
                p.message = Some(format!("원격 클러스터({})에 대한 변경입니다. `{c}` 을(를) 입력해야 실행됩니다.", sel.context));
                return;
            }
        }
        match approved.mode {
            ExecMode::Session => {
                let p = self.pending.take().unwrap();
                self.in_flight = None;
                effects.push(Effect::StartSession { argv: approved.argv });
                let _ = p;
            }
            ExecMode::OneShot { timeout } => {
                if busy {
                    p.message = Some("다른 명령이 실행 중입니다. 끝나거나 취소한 뒤 실행하세요.".into());
                    return;
                }
                let p = self.pending.take().unwrap();
                let streaming = approved.argv.first().is_some_and(|a| a == "kind");
                self.in_flight = Some((approved.argv.clone(), p.edited(), sel.context.clone(), sel.namespace.clone()));
                self.start_run(approved.argv, timeout, RunPurpose::Panel, streaming, effects);
            }
        }
    }

    pub fn handle(&mut self, event: Event) -> Vec<Effect> {
        let mut effects = Vec::new();
        match event {
            Event::ContextsLoaded { contexts, terminal } => {
                self.contexts = contexts;
                self.terminal = terminal.clone();
                let keep = self
                    .selection
                    .as_ref()
                    .filter(|s| self.contexts.iter().any(|c| c.name == s.context))
                    .map(|s| s.context.clone());
                let initial = keep.is_none().then(|| {
                    terminal
                        .as_ref()
                        .map(|t| t.0.clone())
                        .filter(|t| self.contexts.iter().any(|c| &c.name == t))
                        .or_else(|| self.contexts.iter().find(|c| c.local).map(|c| c.name.clone()))
                        .or_else(|| self.contexts.first().map(|c| c.name.clone()))
                });
                if let Some(Some(name)) = initial {
                    self.select_context(&name, &mut effects);
                } else if keep.is_none() {
                    self.selection = None;
                }
            }
            Event::TerminalTargetChanged(t) => self.terminal = t,
            Event::SelectContext(name) => {
                if self.selection.as_ref().is_none_or(|s| s.context != name) {
                    self.select_context(&name, &mut effects);
                }
            }
            Event::SelectNamespace(ns) => {
                if let Some(s) = &mut self.selection {
                    if s.namespace != ns {
                        s.namespace = ns;
                        self.pending = None;
                        if !self.topology.all_namespaces {
                            self.topology.reset();
                        }
                        self.restart_watch(&mut effects);
                    }
                }
            }
            Event::SelectResource(kind) => {
                if self.resource != kind {
                    self.resource = kind;
                    self.restart_watch(&mut effects);
                }
            }
            Event::SelectRow(name) => {
                self.selected_row = name;
                self.detail = None;
            }
            Event::NamespacesLoaded(ns) => self.namespaces = ns,
            Event::ListSnapshot { generation, rows } => {
                if generation == self.generation {
                    self.list.status = if rows.is_empty() { ListStatus::Empty } else { ListStatus::Ready };
                    self.list.rows = rows;
                    self.list.errors = 0;
                    self.list.last_ok = Some(chrono::Utc::now());
                    if let Some(sel) = &self.selected_row {
                        if !self.list.rows.iter().any(|r| &r.name == sel) {
                            self.selected_row = None;
                        }
                    }
                }
            }
            Event::ListError { generation, error, forbidden } => {
                if generation == self.generation {
                    if forbidden {
                        self.list.status = ListStatus::Forbidden { error };
                    } else {
                        self.list.errors += 1;
                        if self.list.errors >= ERRORS_BEFORE_FAILED {
                            self.list.status = ListStatus::Failed { error };
                        }
                    }
                }
            }
            Event::Propose { command, origin } => self.propose(command.display(), origin),
            Event::EditPending(text) => {
                if let Some(p) = &mut self.pending {
                    p.text = text;
                    p.message = None;
                } else {
                    self.propose(String::new(), Origin::CommandPanel);
                    let p = self.pending.as_mut().unwrap();
                    p.text = text;
                }
            }
            Event::TypeConfirm(t) => {
                if let Some(p) = &mut self.pending {
                    p.confirm_input = t;
                }
            }
            Event::DiscardPending => self.pending = None,
            Event::Execute => self.execute(&mut effects),
            Event::RunReadOnly { command, purpose } => {
                let Some(sel) = self.selection.clone() else { return effects };
                if self.running.is_some() {
                    self.notice = Some("다른 명령이 실행 중입니다".into());
                    return effects;
                }
                match policy::check(&command.argv, &sel, Origin::CommandPanel) {
                    Ok(a) if a.class == Class::ReadOnly => {
                        let timeout = match a.mode {
                            ExecMode::OneShot { timeout } => timeout,
                            ExecMode::Session => Duration::from_secs(60),
                        };
                        self.start_run(a.argv, timeout, purpose, false, &mut effects);
                    }
                    Ok(_) => self.notice = Some("읽기 전용 명령이 아닙니다".into()),
                    Err(e) => self.notice = Some(e.to_string()),
                }
            }
            Event::RunOutput { run_id, line } => {
                if let Some(r) = &mut self.running {
                    if r.run_id == run_id {
                        r.streamed.push(line);
                        if r.streamed.len() > 500 {
                            r.streamed.remove(0);
                        }
                    }
                }
            }
            Event::RunFinished { run_id, outcome } => {
                let Some(r) = self.running.take_if(|r| r.run_id == run_id) else { return effects };
                match r.purpose {
                    RunPurpose::Panel => {
                        if let Some((argv, edited, ctx, ns)) = self.in_flight.take() {
                            effects.push(Effect::AppendHistory(history::make_record(
                                &ctx,
                                &ns,
                                &argv,
                                edited,
                                outcome.exit_code,
                                outcome.duration.as_millis() as u64,
                                &outcome.stdout,
                                &outcome.stderr,
                            )));
                        }
                        self.last_result = Some(LastResult { display: r.display, outcome });
                    }
                    purpose => {
                        let text = if outcome.stderr.is_empty() {
                            outcome.stdout.clone()
                        } else if outcome.stdout.is_empty() {
                            outcome.stderr.clone()
                        } else {
                            format!("{}\n{}", outcome.stdout, outcome.stderr)
                        };
                        self.detail = Some(Detail {
                            purpose,
                            command: r.display,
                            text,
                            exit_code: outcome.exit_code,
                            diff: (purpose == RunPurpose::Diff).then(|| interpret_diff(outcome.exit_code)),
                        });
                    }
                }
            }
            Event::CancelRun => {
                if let Some(r) = &self.running {
                    effects.push(Effect::CancelRun { run_id: r.run_id });
                }
            }
            Event::SessionStarted { id, display } => self.sessions.push(SessionView { id, display }),
            Event::SessionFailed { message } => self.notice = Some(message),
            Event::SessionEnded { id } => self.sessions.retain(|s| s.id != id),
            Event::StopSession(id) => {
                self.sessions.retain(|s| s.id != id);
                effects.push(Effect::StopSession { id });
            }
            Event::RefreshTopology => {
                let Some(sel) = &self.selection else { return effects };
                let t = &mut self.topology;
                if t.in_flight == Some(t.generation) {
                    return effects;
                }
                t.in_flight = Some(t.generation);
                effects.push(Effect::LoadTopology {
                    generation: t.generation,
                    context: sel.context.clone(),
                    namespace: t.scope(&sel.namespace).map(String::from),
                });
            }
            Event::SetTopologyScope { all_namespaces } => {
                if self.topology.all_namespaces != all_namespaces {
                    self.topology.all_namespaces = all_namespaces;
                    self.topology.reset();
                    return self.handle(Event::RefreshTopology);
                }
            }
            Event::TopologyLoaded { generation, result } => {
                let t = &mut self.topology;
                if generation == t.generation {
                    t.in_flight = None;
                    match result {
                        Ok(snap) => {
                            t.snapshot = Some(snap);
                            t.status = TopologyStatus::Ready;
                            t.last_ok = Some(chrono::Utc::now());
                        }
                        Err(e) => t.status = TopologyStatus::Failed(e),
                    }
                }
            }
        }
        effects
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::build;

    fn ctx(name: &str, local: bool) -> ContextInfo {
        ContextInfo {
            name: name.into(),
            server: if local { "https://127.0.0.1:6443".into() } else { "https://10.0.0.1".into() },
            local,
            default_namespace: None,
        }
    }

    fn ready() -> AppState {
        let mut s = AppState::new();
        s.handle(Event::ContextsLoaded {
            contexts: vec![ctx("kind-dev", true), ctx("nks-prod", false)],
            terminal: Some(("kind-dev".into(), "default".into())),
        });
        s.handle(Event::SelectNamespace("demo".into()));
        s
    }

    fn outcome(code: i32, out: &str) -> RunOutcome {
        RunOutcome {
            exit_code: Some(code),
            stdout: out.into(),
            stderr: String::new(),
            truncated: false,
            timed_out: false,
            cancelled: false,
            duration: Duration::from_millis(10),
        }
    }

    fn run_argv(effects: &[Effect]) -> Option<(u64, Vec<String>)> {
        effects.iter().find_map(|e| match e {
            Effect::Run { run_id, argv, .. } => Some((*run_id, argv.clone())),
            _ => None,
        })
    }

    fn load_topology(fx: &[Effect]) -> Option<(u64, Option<String>)> {
        fx.iter().find_map(|e| match e {
            Effect::LoadTopology { generation, namespace, .. } => Some((*generation, namespace.clone())),
            _ => None,
        })
    }

    #[test]
    fn topology_loads_once_at_a_time_and_drops_stale_results() {
        let mut s = ready();
        let (g, ns) = load_topology(&s.handle(Event::RefreshTopology)).unwrap();
        assert_eq!(ns, None, "all namespaces by default");
        assert!(s.handle(Event::RefreshTopology).is_empty(), "one read in flight");
        s.handle(Event::TopologyLoaded { generation: g, result: Ok(Snapshot::default()) });
        assert_eq!(s.topology.status, TopologyStatus::Ready);
        assert!(s.topology.snapshot.is_some());

        // Scope change restarts with the selected namespace and drops the old read.
        let (g2, ns) = load_topology(&s.handle(Event::SetTopologyScope { all_namespaces: false })).unwrap();
        assert_eq!(ns.as_deref(), Some("demo"));
        assert!(s.topology.snapshot.is_none());
        s.handle(Event::TopologyLoaded { generation: g, result: Ok(Snapshot::default()) });
        assert!(s.topology.snapshot.is_none(), "stale result ignored");

        // A failure keeps nothing new but reports the error; context switch resets.
        s.handle(Event::TopologyLoaded { generation: g2, result: Err("boom".into()) });
        assert_eq!(s.topology.status, TopologyStatus::Failed("boom".into()));
        s.handle(Event::SelectContext("nks-prod".into()));
        assert_eq!(s.topology.status, TopologyStatus::Loading);
        let (g3, _) = load_topology(&s.handle(Event::RefreshTopology)).unwrap();
        assert!(g3 > g2);
    }

    #[test]
    fn initial_context_follows_terminal_and_starts_watch() {
        let mut s = AppState::new();
        let fx = s.handle(Event::ContextsLoaded {
            contexts: vec![ctx("kind-dev", true), ctx("nks-prod", false)],
            terminal: Some(("nks-prod".into(), "app".into())),
        });
        assert_eq!(s.selection.as_ref().unwrap().context, "nks-prod");
        assert!(s.is_remote());
        assert!(fx.iter().any(|e| matches!(e, Effect::StartWatch { generation: 1, .. })));
        assert!(fx.iter().any(|e| matches!(e, Effect::LoadNamespaces { .. })));
    }

    #[test]
    fn button_only_proposes_never_runs() {
        let mut s = ready();
        let t = s.target().unwrap();
        let fx = s.handle(Event::Propose { command: build::scale(&t, "web", 3), origin: Origin::CommandPanel });
        assert!(fx.is_empty());
        assert_eq!(
            s.pending.as_ref().unwrap().text,
            "kubectl --context kind-dev -n demo scale deployment/web --replicas=3"
        );
        assert!(s.running.is_none());
    }

    #[test]
    fn edited_text_runs_exactly_and_is_recorded_as_edited() {
        let mut s = ready();
        let t = s.target().unwrap();
        s.handle(Event::Propose { command: build::scale(&t, "web", 3), origin: Origin::CommandPanel });
        s.handle(Event::EditPending("kubectl --context kind-dev -n demo scale deployment/web --replicas=5".into()));
        let fx = s.handle(Event::Execute);
        let (id, argv) = run_argv(&fx).unwrap();
        assert_eq!(shell::join(&argv), "kubectl --context kind-dev -n demo scale deployment/web --replicas=5");
        assert!(s.pending.is_none());
        let fx = s.handle(Event::RunFinished { run_id: id, outcome: outcome(0, "deployment.apps/web scaled\n") });
        let rec = fx.iter().find_map(|e| if let Effect::AppendHistory(r) = e { Some(r.clone()) } else { None }).unwrap();
        assert!(rec.edited);
        assert_eq!(rec.exit_code, Some(0));
        assert_eq!(s.last_result.as_ref().unwrap().outcome.stdout, "deployment.apps/web scaled\n");
        assert!(s.running.is_none());
    }

    #[test]
    fn missing_context_is_inserted_then_reconfirmed() {
        let mut s = ready();
        s.handle(Event::EditPending("kubectl delete pod web-1".into()));
        let fx = s.handle(Event::Execute);
        assert!(fx.is_empty());
        let p = s.pending.as_ref().unwrap();
        assert_eq!(p.text, "kubectl --context kind-dev -n demo delete pod web-1");
        assert!(p.message.as_ref().unwrap().contains("--context kind-dev"));
        let fx = s.handle(Event::Execute);
        assert_eq!(shell::join(&run_argv(&fx).unwrap().1), "kubectl --context kind-dev -n demo delete pod web-1");
    }

    #[test]
    fn policy_rejection_is_shown_not_run() {
        let mut s = ready();
        s.handle(Event::EditPending("kubectl --context nks-prod delete pod a".into()));
        assert!(s.handle(Event::Execute).is_empty());
        assert!(s.pending.as_ref().unwrap().message.as_ref().unwrap().contains("nks-prod"));
        s.handle(Event::EditPending("kubectl get pods | grep x".into()));
        assert!(s.handle(Event::Execute).is_empty());
        assert!(s.pending.as_ref().unwrap().message.as_ref().unwrap().contains("터미널"));
    }

    #[test]
    fn remote_mutation_waits_for_typed_name() {
        let mut s = ready();
        s.handle(Event::SelectContext("nks-prod".into()));
        let t = s.target().unwrap();
        s.handle(Event::Propose { command: build::delete(&t, ResourceKind::Deployments, "web"), origin: Origin::CommandPanel });
        assert!(s.handle(Event::Execute).is_empty());
        assert_eq!(s.pending.as_ref().unwrap().confirm.as_deref(), Some("web"));
        s.handle(Event::TypeConfirm("wbe".into()));
        assert!(s.handle(Event::Execute).is_empty());
        s.handle(Event::TypeConfirm("web".into()));
        assert!(run_argv(&s.handle(Event::Execute)).is_some());
    }

    #[test]
    fn stale_generation_is_dropped() {
        let mut s = ready();
        let old = s.generation;
        s.handle(Event::SelectResource(ResourceKind::Deployments));
        assert_eq!(s.generation, old + 1);
        s.handle(Event::ListSnapshot { generation: old, rows: vec![ListRow { name: "stale".into(), cells: vec![] }] });
        assert_eq!(s.list.status, ListStatus::Loading);
        assert!(s.list.rows.is_empty());
        s.handle(Event::ListSnapshot { generation: s.generation, rows: vec![] });
        assert_eq!(s.list.status, ListStatus::Empty);
    }

    #[test]
    fn three_errors_mark_failed_and_keep_rows() {
        let mut s = ready();
        let g = s.generation;
        let row = ListRow { name: "web-1".into(), cells: vec!["web-1".into()] };
        s.handle(Event::ListSnapshot { generation: g, rows: vec![row.clone()] });
        for i in 1..=3 {
            s.handle(Event::ListError { generation: g, error: "connection refused".into(), forbidden: false });
            if i < 3 {
                assert_eq!(s.list.status, ListStatus::Ready);
            }
        }
        assert_eq!(s.list.status, ListStatus::Failed { error: "connection refused".into() });
        assert_eq!(s.list.rows, vec![row]);
        s.handle(Event::ListError { generation: g, error: "pods is forbidden".into(), forbidden: true });
        assert!(matches!(s.list.status, ListStatus::Forbidden { .. }));
    }

    #[test]
    fn context_switch_stops_all_sessions() {
        let mut s = ready();
        let t = s.target().unwrap();
        s.handle(Event::Propose { command: build::port_forward(&t, ResourceKind::Services, "web", 8080, 80), origin: Origin::CommandPanel });
        let fx = s.handle(Event::Execute);
        assert!(fx.iter().any(|e| matches!(e, Effect::StartSession { .. })));
        s.handle(Event::SessionStarted { id: 7, display: "pf".into() });
        let fx = s.handle(Event::SelectContext("nks-prod".into()));
        assert!(fx.contains(&Effect::StopAllSessions));
        assert!(s.sessions.is_empty());
    }

    #[test]
    fn busy_runner_blocks_second_oneshot() {
        let mut s = ready();
        s.handle(Event::EditPending("kubectl --context kind-dev -n demo get pods".into()));
        assert!(run_argv(&s.handle(Event::Execute)).is_some());
        s.handle(Event::EditPending("kubectl --context kind-dev -n demo get svc".into()));
        assert!(s.handle(Event::Execute).is_empty());
        assert!(s.pending.as_ref().unwrap().message.as_ref().unwrap().contains("실행 중"));
    }

    #[test]
    fn read_only_detail_runs_immediately_and_mutations_do_not() {
        let mut s = ready();
        let t = s.target().unwrap();
        let fx = s.handle(Event::RunReadOnly { command: build::describe(&t, ResourceKind::Pods, "web-1"), purpose: RunPurpose::Describe });
        let (id, _) = run_argv(&fx).unwrap();
        s.handle(Event::RunFinished { run_id: id, outcome: outcome(0, "Name: web-1") });
        assert_eq!(s.detail.as_ref().unwrap().text, "Name: web-1");
        let fx = s.handle(Event::RunReadOnly { command: build::delete(&t, ResourceKind::Pods, "web-1"), purpose: RunPurpose::Describe });
        assert!(fx.is_empty());
        let fx = s.handle(Event::RunReadOnly { command: build::diff_file(&t, "/tmp/x.yaml"), purpose: RunPurpose::Diff });
        let (id, _) = run_argv(&fx).unwrap();
        s.handle(Event::RunFinished { run_id: id, outcome: outcome(1, "-a\n+b") });
        assert_eq!(s.detail.as_ref().unwrap().diff, Some(DiffResult::Changes));
    }

    #[test]
    fn terminal_mismatch_and_short_copy() {
        let mut s = ready(); // app: kind-dev/demo, terminal: kind-dev/default
        assert!(s.terminal_mismatch());
        let t = s.target().unwrap();
        let sc = s.short_copy(&build::list(&t, ResourceKind::Pods));
        assert!(sc.allowed);
        assert!(sc.warning.as_ref().unwrap().contains("kubectl config set-context --current --namespace=demo"));
        s.handle(Event::TerminalTargetChanged(Some(("kind-dev".into(), "demo".into()))));
        assert!(s.short_copy(&build::list(&t, ResourceKind::Pods)).warning.is_none());
        s.handle(Event::SelectContext("nks-prod".into()));
        let t = s.target().unwrap();
        let sc = s.short_copy(&build::delete(&t, ResourceKind::Deployments, "web"));
        assert!(!sc.allowed);
        let sc = s.short_copy(&build::list(&t, ResourceKind::Pods));
        assert!(sc.allowed && sc.warning.is_some());
    }

    #[test]
    fn kind_create_streams_from_start_screen_only() {
        let mut s = ready();
        s.handle(Event::Propose { command: build::kind_create("dev"), origin: Origin::StartScreen });
        let fx = s.handle(Event::Execute);
        assert!(fx.iter().any(|e| matches!(e, Effect::Run { streaming: true, timeout, .. } if *timeout == Duration::from_secs(600))));
        let mut s = ready();
        s.handle(Event::EditPending("kind create cluster --name dev".into()));
        assert!(s.handle(Event::Execute).is_empty());
    }

    #[test]
    fn kind_create_runs_without_any_context() {
        let mut s = AppState::new();
        s.handle(Event::Propose { command: build::kind_create("k8sm"), origin: Origin::StartScreen });
        let fx = s.handle(Event::Execute);
        let (_, argv) = run_argv(&fx).expect("kind create runs");
        assert_eq!(argv[0], "kind");
        assert!(fx.iter().any(|e| matches!(e, Effect::Run { streaming: true, .. })));
        // A panel command still needs a context.
        let mut s = AppState::new();
        s.handle(Event::EditPending("kubectl get pods".into()));
        assert!(s.handle(Event::Execute).is_empty());
        assert!(s.pending.unwrap().message.unwrap().contains("context"));
    }
}
