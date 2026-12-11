//! Performs [`Effect`]s on a tokio runtime and reports back as [`Msg`]s.
//!
//! Reads go through kube-rs (watchers, namespace list, logs). Writes run the
//! real kubectl argv the policy approved, without a shell.

use async_channel::Sender;
use k8sm_core::app_state::{Effect, Event};
use k8sm_core::command::ResourceKind;
use k8sm_core::history::HistoryStore;
use k8sm_core::runner::{self, RunEnv, SessionManager};
use k8sm_core::shell;
use k8sm_kube::watch;
use k8sm_kube::KubeconfigInfo;
use kube::config::Kubeconfig;
use kube::Client;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

/// What the backend sends to the window.
#[derive(Debug, Clone)]
pub enum Msg {
    Core(Event),
    Log { token: u64, line: String },
    LogEnd { token: u64, error: Option<String> },
    Containers { pod: String, containers: Vec<String> },
    Env(Vec<EnvCheck>),
}

/// One line of the start screen's environment check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvCheck {
    pub command: String,
    pub ok: bool,
    pub output: String,
}

/// How long building a client and the first namespace list may take.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);

/// Aborts a task when dropped (when the outer watch task is aborted).
struct AbortOnDrop(tokio::task::AbortHandle);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

fn panic_text(e: tokio::task::JoinError) -> String {
    if !e.is_panic() {
        return e.to_string();
    }
    let p = e.into_panic();
    p.downcast_ref::<String>()
        .cloned()
        .or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string()))
        .unwrap_or_else(|| "panic".into())
}

type Clients = Arc<Mutex<HashMap<String, Client>>>;

pub struct Backend {
    rt: Arc<tokio::runtime::Runtime>,
    tx: Sender<Msg>,
    pub env: RunEnv,
    pub kubeconfig_path: Option<PathBuf>,
    kubeconfig: Arc<Mutex<Option<Kubeconfig>>>,
    kubeconfig_mtime: Option<SystemTime>,
    clients: Clients,
    watch: Option<JoinHandle<()>>,
    logs: Option<JoinHandle<()>>,
    cancels: Arc<Mutex<HashMap<u64, oneshot::Sender<()>>>>,
    sessions: SessionManager,
    pub history: HistoryStore,
    /// Root for `manifests/...` (the data dir; see `manifest::manifest_path`).
    pub manifests_root: PathBuf,
    /// Test mode: effects are recorded here instead of performed.
    pub recorded: Option<Vec<Effect>>,
}

impl Backend {
    pub fn new(tx: Sender<Msg>, env: RunEnv, kubeconfig_path: Option<PathBuf>, data_dir: PathBuf) -> Self {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("tokio runtime");
        Self {
            rt: Arc::new(rt),
            tx,
            env,
            kubeconfig_path,
            kubeconfig: Arc::new(Mutex::new(None)),
            kubeconfig_mtime: None,
            clients: Arc::default(),
            watch: None,
            logs: None,
            cancels: Arc::default(),
            sessions: SessionManager::new(),
            history: HistoryStore::new(data_dir.join("history.jsonl")),
            manifests_root: data_dir,
            recorded: None,
        }
    }

    /// A backend that only records effects (for UI tests).
    pub fn recording(tx: Sender<Msg>, data_dir: PathBuf) -> Self {
        let mut b = Self::new(tx, RunEnv::default(), None, data_dir);
        b.recorded = Some(vec![]);
        b
    }

    fn send(tx: &Sender<Msg>, m: Msg) {
        let _ = tx.try_send(m);
    }

    /// Read kubeconfig (again). Clients are rebuilt on next use.
    pub fn load_kubeconfig(&mut self) -> Result<KubeconfigInfo, String> {
        let path = self
            .kubeconfig_path
            .clone()
            .ok_or_else(|| "kubeconfig 경로를 찾지 못했습니다".to_string())?;
        self.kubeconfig_mtime = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
        let (kc, info) = k8sm_kube::load_kubeconfig(&path)?;
        *self.kubeconfig.lock().unwrap() = Some(kc);
        self.clients.lock().unwrap().clear();
        Ok(info)
    }

    /// True when the kubeconfig file changed since the last load.
    pub fn kubeconfig_changed(&self) -> bool {
        let Some(path) = &self.kubeconfig_path else { return false };
        let now = std::fs::metadata(path).and_then(|m| m.modified()).ok();
        now != self.kubeconfig_mtime
    }

    async fn client(kc: Arc<Mutex<Option<Kubeconfig>>>, clients: Clients, context: String) -> Result<Client, String> {
        if let Some(c) = clients.lock().unwrap().get(&context) {
            return Ok(c.clone());
        }
        let cfg = kc.lock().unwrap().clone().ok_or("kubeconfig가 없습니다")?;
        let c = watch::client_for(&cfg, &context).await?;
        clients.lock().unwrap().insert(context, c.clone());
        Ok(c)
    }

    pub fn perform(&mut self, effect: Effect) {
        if let Some(rec) = &mut self.recorded {
            rec.push(effect);
            return;
        }
        match effect {
            Effect::StartWatch { generation, context, namespace, kind } => {
                if let Some(h) = self.watch.take() {
                    h.abort();
                }
                let (kc, clients, tx) = (self.kubeconfig.clone(), self.clients.clone(), self.tx.clone());
                let (etx, erx) = async_channel::unbounded::<Event>();
                self.watch = Some(self.rt.spawn(async move {
                    let forward = {
                        let tx = tx.clone();
                        async move {
                            while let Ok(ev) = erx.recv().await {
                                if tx.send(Msg::Core(ev)).await.is_err() {
                                    break;
                                }
                            }
                        }
                    };
                    let work = async move {
                        let fail = |error: String| {
                            let etx = etx.clone();
                            async move {
                                // Count it as failed right away: retrying won't help.
                                for _ in 0..k8sm_core::app_state::ERRORS_BEFORE_FAILED {
                                    let _ = etx.send(Event::ListError { generation, error: error.clone(), forbidden: false }).await;
                                }
                            }
                        };
                        // Build the client and watch in their own task so a panic
                        // becomes an error on screen instead of an endless "불러오는 중".
                        let wtx = etx.clone();
                        let inner = tokio::spawn(async move {
                            let client = match tokio::time::timeout(CONNECT_TIMEOUT, Self::client(kc, clients, context)).await {
                                Ok(r) => r?,
                                Err(_) => return Err("클러스터 연결 준비가 20초 안에 끝나지 않았습니다".to_string()),
                            };
                            watch::watch(client, kind, namespace, generation, wtx).await;
                            Ok(())
                        });
                        let _guard = AbortOnDrop(inner.abort_handle());
                        match inner.await {
                            Ok(Ok(())) => {}
                            Ok(Err(e)) => fail(e).await,
                            Err(e) if e.is_panic() => fail(format!("watch 작업이 비정상 종료했습니다: {}", panic_text(e))).await,
                            Err(_) => {}
                        }
                    };
                    tokio::join!(forward, work);
                }));
            }
            Effect::LoadNamespaces { context } => {
                let (kc, clients, tx) = (self.kubeconfig.clone(), self.clients.clone(), self.tx.clone());
                self.rt.spawn(async move {
                    let job = tokio::spawn(async move {
                        let c = Self::client(kc, clients, context).await?;
                        watch::list_namespaces(c).await
                    });
                    match tokio::time::timeout(CONNECT_TIMEOUT, job).await {
                        Ok(Ok(Ok(ns))) => Self::send(&tx, Msg::Core(Event::NamespacesLoaded(ns))),
                        Ok(Ok(Err(e))) => eprintln!("namespaces: {e}"),
                        Ok(Err(e)) => eprintln!("namespaces: {}", panic_text(e)),
                        Err(_) => eprintln!("namespaces: timeout"),
                    }
                });
            }
            Effect::Run { run_id, argv, timeout, streaming } => {
                let (ctx, crx) = oneshot::channel();
                self.cancels.lock().unwrap().insert(run_id, ctx);
                let (env, tx, cancels) = (self.env.clone(), self.tx.clone(), self.cancels.clone());
                self.rt.spawn(async move {
                    let outcome = if streaming {
                        let tx2 = tx.clone();
                        runner::run_streaming(&argv, &env, timeout, Some(crx), move |line| {
                            Self::send(&tx2, Msg::Core(Event::RunOutput { run_id, line }));
                        })
                        .await
                    } else {
                        runner::run_oneshot(&argv, &env, timeout, Some(crx)).await
                    };
                    cancels.lock().unwrap().remove(&run_id);
                    Self::send(&tx, Msg::Core(Event::RunFinished { run_id, outcome }));
                });
            }
            Effect::CancelRun { run_id } => {
                if let Some(c) = self.cancels.lock().unwrap().remove(&run_id) {
                    let _ = c.send(());
                }
            }
            Effect::StartSession { argv } => {
                let msg = match forward_port(&argv) {
                    Some(p) if !runner::local_port_free(p) => Event::SessionFailed {
                        message: format!("로컬 포트 {p} 이(가) 이미 사용 중입니다. 다른 포트를 고르세요."),
                    },
                    _ => {
                        let _g = self.rt.enter();
                        match self.sessions.start(&argv, &self.env) {
                            Ok(id) => Event::SessionStarted { id, display: shell::join(&argv) },
                            Err(e) => Event::SessionFailed { message: format!("세션을 시작하지 못했습니다: {e}") },
                        }
                    }
                };
                Self::send(&self.tx, Msg::Core(msg));
            }
            Effect::StopSession { id } => self.sessions.stop_now(id),
            Effect::StopAllSessions => self.sessions.stop_all_now(),
            Effect::LoadTopology { generation, context, namespace } => {
                let (kc, clients, tx) = (self.kubeconfig.clone(), self.clients.clone(), self.tx.clone());
                self.rt.spawn(async move {
                    let job = tokio::spawn(async move {
                        let c = Self::client(kc, clients, context).await?;
                        k8sm_kube::topology::load(c, namespace.as_deref()).await
                    });
                    let result = match tokio::time::timeout(CONNECT_TIMEOUT, job).await {
                        Ok(Ok(r)) => r,
                        Ok(Err(e)) => Err(format!("구조 읽기 작업이 비정상 종료했습니다: {}", panic_text(e))),
                        Err(_) => Err("클러스터 구조를 20초 안에 읽지 못했습니다".to_string()),
                    };
                    Self::send(&tx, Msg::Core(Event::TopologyLoaded { generation, result }));
                });
            }
            Effect::AppendHistory(record) => {
                if let Err(e) = self.history.append(&record) {
                    eprintln!("history: {e}");
                }
            }
        }
    }

    /// Sessions whose process exited since the last call.
    pub fn reap_sessions(&mut self) -> Vec<u64> {
        let _g = self.rt.enter();
        self.sessions.reap()
    }

    pub fn session_lines(&self, id: u64) -> Vec<String> {
        self.sessions.lines(id)
    }

    pub fn stop_all_sessions(&mut self) {
        self.sessions.stop_all_now();
    }

    pub fn container_names(&self, context: String, namespace: String, pod: String) {
        if self.recorded.is_some() {
            return;
        }
        let (kc, clients, tx) = (self.kubeconfig.clone(), self.clients.clone(), self.tx.clone());
        self.rt.spawn(async move {
            if let Ok(c) = Self::client(kc, clients, context).await {
                if let Ok(containers) = watch::pod_containers(c, &namespace, &pod).await {
                    Self::send(&tx, Msg::Containers { pod, containers });
                }
            }
        });
    }

    /// Stream logs for the log viewer. A new call replaces the old stream.
    #[allow(clippy::too_many_arguments)]
    pub fn start_logs(
        &mut self,
        token: u64,
        context: String,
        namespace: String,
        pod: String,
        container: Option<String>,
        previous: bool,
        tail: i64,
    ) {
        self.stop_logs();
        if self.recorded.is_some() {
            return;
        }
        let (kc, clients, tx) = (self.kubeconfig.clone(), self.clients.clone(), self.tx.clone());
        self.logs = Some(self.rt.spawn(async move {
            let client = match Self::client(kc, clients, context).await {
                Ok(c) => c,
                Err(e) => {
                    Self::send(&tx, Msg::LogEnd { token, error: Some(e) });
                    return;
                }
            };
            let (ltx, lrx) = async_channel::unbounded::<String>();
            let forward = {
                let tx = tx.clone();
                async move {
                    while let Ok(line) = lrx.recv().await {
                        Self::send(&tx, Msg::Log { token, line });
                    }
                }
            };
            let follow = !previous;
            let stream = watch::stream_logs(client, &namespace, &pod, container, follow, previous, Some(tail), ltx);
            let (res, _) = tokio::join!(stream, forward);
            Self::send(&tx, Msg::LogEnd { token, error: res.err() });
        }));
    }

    pub fn stop_logs(&mut self) {
        if let Some(h) = self.logs.take() {
            h.abort();
        }
    }

    /// Versions of kubectl, kind and docker for the start screen.
    pub fn check_environment(&self) {
        if self.recorded.is_some() {
            return;
        }
        let (env, tx) = (self.env.clone(), self.tx.clone());
        self.rt.spawn(async move {
            let checks: [&[&str]; 3] = [
                &["kubectl", "version", "--client"],
                &["kind", "version"],
                &["docker", "version", "--format", "{{.Server.Version}}"],
            ];
            let mut out = vec![];
            for argv in checks {
                let argv: Vec<String> = argv.iter().map(|s| s.to_string()).collect();
                let r = runner::run_oneshot(&argv, &env, Duration::from_secs(10), None).await;
                let text = if r.success() { r.stdout.trim().to_string() } else { format!("{}{}", r.stdout, r.stderr).trim().to_string() };
                out.push(EnvCheck { command: shell::join(&argv), ok: r.success(), output: text });
            }
            Self::send(&tx, Msg::Env(out));
        });
    }
}

impl Drop for Backend {
    fn drop(&mut self) {
        if let Some(h) = self.watch.take() {
            h.abort();
        }
        self.stop_logs();
        self.sessions.stop_all_now();
    }
}

/// The local port of a `kubectl port-forward x/y LOCAL:REMOTE` argv.
pub fn forward_port(argv: &[String]) -> Option<u16> {
    let i = argv.iter().position(|a| a == "port-forward")?;
    argv[i + 1..]
        .iter()
        .filter(|a| !a.starts_with('-'))
        .find_map(|a| a.split_once(':').and_then(|(l, _)| l.parse().ok()))
}

/// Kinds that have a log viewer.
pub fn has_logs(kind: ResourceKind) -> bool {
    kind == ResourceKind::Pods
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_forwarded_port() {
        let argv: Vec<String> = "kubectl --context kind-dev -n demo port-forward service/web 8080:80"
            .split(' ')
            .map(String::from)
            .collect();
        assert_eq!(forward_port(&argv), Some(8080));
        assert_eq!(forward_port(&["kubectl".into(), "get".into()]), None);
    }

    /// An unreachable cluster must end in a visible error, never stay loading.
    #[test]
    fn unreachable_cluster_reports_list_errors() {
        for v in ["HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy"] {
            std::env::remove_var(v);
        }
        let dir = tempfile::tempdir().unwrap();
        let kc = dir.path().join("config");
        std::fs::write(
            &kc,
            "apiVersion: v1\nkind: Config\ncurrent-context: kind-dev\nclusters:\n- name: kind-dev\n  cluster: {server: \"https://127.0.0.1:1\"}\ncontexts:\n- name: kind-dev\n  context: {cluster: kind-dev, user: kind-dev}\nusers:\n- name: kind-dev\n  user: {token: abc}\n",
        )
        .unwrap();
        let (tx, rx) = async_channel::unbounded();
        let mut b = Backend::new(tx, RunEnv::default(), Some(kc), dir.path().to_path_buf());
        b.load_kubeconfig().unwrap();
        b.perform(Effect::StartWatch {
            generation: 1,
            context: "kind-dev".into(),
            namespace: "default".into(),
            kind: ResourceKind::Pods,
        });
        let mut errors = 0;
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        while errors < k8sm_core::app_state::ERRORS_BEFORE_FAILED && std::time::Instant::now() < deadline {
            match rx.try_recv() {
                Ok(Msg::Core(Event::ListError { generation: 1, .. })) => errors += 1,
                Ok(_) => {}
                Err(_) => std::thread::sleep(Duration::from_millis(50)),
            }
        }
        assert!(errors >= k8sm_core::app_state::ERRORS_BEFORE_FAILED, "only {errors} errors");
    }
}
