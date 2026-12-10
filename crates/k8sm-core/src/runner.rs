//! Runs kubectl (and the start screen's kind) as child processes without a shell.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::oneshot;

/// Largest stdout/stderr kept for a one-shot command.
pub const MAX_OUTPUT: usize = 1024 * 1024;
/// Lines kept for a session.
pub const SESSION_LINES: usize = 500;

/// Environment every child gets.
#[derive(Debug, Clone, Default)]
pub struct RunEnv {
    /// Value for `KUBECONFIG`, so kubectl reads the same file the app does.
    pub kubeconfig: Option<PathBuf>,
    /// `PATH` resolved from the login shell (macOS apps don't inherit it).
    pub path: Option<String>,
}

/// Kill the child and everything it started (it leads its own process group).
fn kill_tree(child: &mut Child) {
    if let Some(pid) = child.id() {
        // SAFETY: plain syscall; a stale pid only yields ESRCH.
        unsafe {
            libc::killpg(pid as libc::pid_t, libc::SIGKILL);
        }
    }
    let _ = child.start_kill();
}

/// Wait for an output reader, but never hang on a pipe kept open by an
/// orphaned grandchild.
async fn join_reader<T: Default>(h: tokio::task::JoinHandle<T>) -> T {
    match tokio::time::timeout(Duration::from_secs(2), h).await {
        Ok(Ok(v)) => v,
        _ => T::default(),
    }
}

impl RunEnv {
    fn apply(&self, cmd: &mut Command) {
        cmd.process_group(0);
        cmd.env("KUBERC", "off");
        if let Some(k) = &self.kubeconfig {
            cmd.env("KUBECONFIG", k);
        }
        if let Some(p) = &self.path {
            cmd.env("PATH", p);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunOutcome {
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub truncated: bool,
    pub timed_out: bool,
    pub cancelled: bool,
    pub duration: Duration,
}

impl RunOutcome {
    pub fn success(&self) -> bool {
        self.exit_code == Some(0)
    }

    fn spawn_error(err: std::io::Error, started: Instant) -> Self {
        RunOutcome {
            exit_code: None,
            stdout: String::new(),
            stderr: format!("실행하지 못했습니다: {err}"),
            truncated: false,
            timed_out: false,
            cancelled: false,
            duration: started.elapsed(),
        }
    }
}

async fn read_limited<R: AsyncRead + Unpin>(mut r: R, limit: usize) -> (Vec<u8>, bool) {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    let mut truncated = false;
    loop {
        match r.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let room = limit.saturating_sub(buf.len());
                if room < n {
                    truncated = true;
                }
                buf.extend_from_slice(&chunk[..n.min(room)]);
            }
        }
    }
    (buf, truncated)
}

/// Run a command to completion, killing it on timeout or cancel.
pub async fn run_oneshot(
    argv: &[String],
    env: &RunEnv,
    timeout: Duration,
    cancel: Option<oneshot::Receiver<()>>,
) -> RunOutcome {
    let started = Instant::now();
    let Some((program, args)) = argv.split_first() else {
        return RunOutcome::spawn_error(std::io::Error::other("빈 명령"), started);
    };
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    env.apply(&mut cmd);
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return RunOutcome::spawn_error(e, started),
    };
    let out = tokio::spawn(read_limited(child.stdout.take().unwrap(), MAX_OUTPUT));
    let err = tokio::spawn(read_limited(child.stderr.take().unwrap(), MAX_OUTPUT));

    let cancel = async {
        match cancel {
            Some(rx) => {
                // A dropped sender means "no cancel", not "cancel now".
                if rx.await.is_err() {
                    std::future::pending::<()>().await
                }
            }
            None => std::future::pending::<()>().await,
        }
    };

    let mut timed_out = false;
    let mut cancelled = false;
    let status = tokio::select! {
        s = child.wait() => s.ok(),
        _ = tokio::time::sleep(timeout) => { timed_out = true; kill_tree(&mut child); let _ = child.wait().await; None }
        _ = cancel => { cancelled = true; kill_tree(&mut child); let _ = child.wait().await; None }
    };
    let (stdout, t1) = join_reader(out).await;
    let (stderr, t2) = join_reader(err).await;
    RunOutcome {
        exit_code: status.and_then(|s| s.code()),
        stdout: String::from_utf8_lossy(&stdout).into_owned(),
        stderr: String::from_utf8_lossy(&stderr).into_owned(),
        truncated: t1 || t2,
        timed_out,
        cancelled,
        duration: started.elapsed(),
    }
}

/// Run a command and deliver each output line as it arrives (used for
/// `kind create cluster`, which prints progress for minutes).
pub async fn run_streaming(
    argv: &[String],
    env: &RunEnv,
    timeout: Duration,
    cancel: Option<oneshot::Receiver<()>>,
    mut on_line: impl FnMut(String) + Send,
) -> RunOutcome {
    let started = Instant::now();
    let Some((program, args)) = argv.split_first() else {
        return RunOutcome::spawn_error(std::io::Error::other("빈 명령"), started);
    };
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    env.apply(&mut cmd);
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return RunOutcome::spawn_error(e, started),
    };
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<(bool, String)>();
    for (is_err, stream) in [
        (false, Box::new(child.stdout.take().unwrap()) as Box<dyn AsyncRead + Unpin + Send>),
        (true, Box::new(child.stderr.take().unwrap()) as Box<dyn AsyncRead + Unpin + Send>),
    ] {
        let tx = tx.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stream).lines();
            while let Ok(Some(l)) = lines.next_line().await {
                let _ = tx.send((is_err, l));
            }
        });
    }
    drop(tx);
    let cancel = async {
        match cancel {
            Some(rx) => {
                if rx.await.is_err() {
                    std::future::pending::<()>().await
                }
            }
            None => std::future::pending::<()>().await,
        }
    };
    tokio::pin!(cancel);
    let deadline = tokio::time::sleep(timeout);
    tokio::pin!(deadline);
    let mut stdout = String::new();
    let mut stderr = String::new();
    let mut timed_out = false;
    let mut cancelled = false;
    let mut status = None;
    let mut exited = false;
    let mut streams_done = false;
    while !(exited && streams_done) {
        tokio::select! {
            line = rx.recv(), if !streams_done => match line {
                Some((is_err, l)) => {
                    let buf = if is_err { &mut stderr } else { &mut stdout };
                    if buf.len() < MAX_OUTPUT { buf.push_str(&l); buf.push('\n'); }
                    on_line(l);
                }
                None => streams_done = true,
            },
            s = child.wait(), if !exited => { status = s.ok(); exited = true; }
            _ = &mut deadline, if !exited => { timed_out = true; kill_tree(&mut child); let _ = child.wait().await; exited = true; }
            _ = &mut cancel, if !exited => { cancelled = true; kill_tree(&mut child); let _ = child.wait().await; exited = true; }
            _ = tokio::time::sleep(Duration::from_secs(2)), if exited && !streams_done => { streams_done = true; }
        }
    }
    RunOutcome {
        exit_code: status.and_then(|s| s.code()),
        stdout,
        stderr,
        truncated: false,
        timed_out,
        cancelled,
        duration: started.elapsed(),
    }
}

/// True when nothing listens on 127.0.0.1:`port`.
pub fn local_port_free(port: u16) -> bool {
    std::net::TcpListener::bind(("127.0.0.1", port)).is_ok()
}

pub type SessionId = u64;

#[derive(Debug, Clone)]
pub struct SessionInfo {
    pub id: SessionId,
    pub argv: Vec<String>,
    pub started: Instant,
}

struct SessionEntry {
    info: SessionInfo,
    child: Child,
    lines: Arc<Mutex<VecDeque<String>>>,
}

/// Long-running commands (port-forward). Every session is killed on
/// `stop_all`, which the app calls on context switch and on exit.
#[derive(Default)]
pub struct SessionManager {
    next: SessionId,
    sessions: HashMap<SessionId, SessionEntry>,
}

impl SessionManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn start(&mut self, argv: &[String], env: &RunEnv) -> std::io::Result<SessionId> {
        let (program, args) = argv
            .split_first()
            .ok_or_else(|| std::io::Error::other("빈 명령"))?;
        let mut cmd = Command::new(program);
        cmd.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        env.apply(&mut cmd);
        let mut child = cmd.spawn()?;
        let lines = Arc::new(Mutex::new(VecDeque::new()));
        for stream in [
            Box::new(child.stdout.take().unwrap()) as Box<dyn AsyncRead + Unpin + Send>,
            Box::new(child.stderr.take().unwrap()) as Box<dyn AsyncRead + Unpin + Send>,
        ] {
            let lines = lines.clone();
            tokio::spawn(async move {
                let mut r = BufReader::new(stream).lines();
                while let Ok(Some(l)) = r.next_line().await {
                    let mut q = lines.lock().unwrap();
                    if q.len() == SESSION_LINES {
                        q.pop_front();
                    }
                    q.push_back(l);
                }
            });
        }
        self.next += 1;
        let id = self.next;
        let info = SessionInfo { id, argv: argv.to_vec(), started: Instant::now() };
        self.sessions.insert(id, SessionEntry { info, child, lines });
        Ok(id)
    }

    pub fn lines(&self, id: SessionId) -> Vec<String> {
        self.sessions
            .get(&id)
            .map(|s| s.lines.lock().unwrap().iter().cloned().collect())
            .unwrap_or_default()
    }

    pub fn list(&self) -> Vec<SessionInfo> {
        let mut v: Vec<_> = self.sessions.values().map(|s| s.info.clone()).collect();
        v.sort_by_key(|s| s.id);
        v
    }

    /// Drop sessions whose process already exited; returns their ids.
    pub fn reap(&mut self) -> Vec<SessionId> {
        let dead: Vec<SessionId> = self
            .sessions
            .iter_mut()
            .filter_map(|(id, s)| matches!(s.child.try_wait(), Ok(Some(_))).then_some(*id))
            .collect();
        for id in &dead {
            self.sessions.remove(id);
        }
        dead
    }

    pub async fn stop(&mut self, id: SessionId) {
        if let Some(mut s) = self.sessions.remove(&id) {
            kill_tree(&mut s.child);
            let _ = s.child.wait().await;
        }
    }

    pub async fn stop_all(&mut self) {
        let ids: Vec<_> = self.sessions.keys().copied().collect();
        for id in ids {
            self.stop(id).await;
        }
    }

    /// Kill one session without waiting (UI thread).
    pub fn stop_now(&mut self, id: SessionId) {
        if let Some(mut s) = self.sessions.remove(&id) {
            kill_tree(&mut s.child);
        }
    }

    /// Synchronous variant for shutdown paths without an async context.
    pub fn stop_all_now(&mut self) {
        for (_, mut s) in self.sessions.drain() {
            kill_tree(&mut s.child);
        }
    }
}

impl Drop for SessionManager {
    fn drop(&mut self) {
        self.stop_all_now();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;

    /// Writes a fake `kubectl` script and returns an env whose PATH finds it.
    fn fake_kubectl(body: &str) -> (tempfile::TempDir, RunEnv) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("kubectl");
        let mut f = std::fs::File::create(&path).unwrap();
        writeln!(f, "#!/bin/sh\n{body}").unwrap();
        drop(f);
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        let p = format!("{}:/usr/bin:/bin", dir.path().display());
        (dir, RunEnv { kubeconfig: Some("/tmp/kc".into()), path: Some(p) })
    }

    fn argv(s: &[&str]) -> Vec<String> {
        s.iter().map(|x| x.to_string()).collect()
    }

    #[tokio::test]
    async fn captures_output_exit_code_and_env() {
        let (_d, env) = fake_kubectl(r#"echo "args:$*"; echo "kc:$KUBECONFIG rc:$KUBERC"; echo oops >&2; exit 3"#);
        let o = run_oneshot(&argv(&["kubectl", "get", "pods", "a b"]), &env, Duration::from_secs(5), None).await;
        assert_eq!(o.exit_code, Some(3));
        assert_eq!(o.stdout, "args:get pods a b\nkc:/tmp/kc rc:off\n");
        assert_eq!(o.stderr, "oops\n");
        assert!(!o.timed_out && !o.truncated);
    }

    #[tokio::test]
    async fn stdin_is_null() {
        let (_d, env) = fake_kubectl("cat; echo done");
        let o = run_oneshot(&argv(&["kubectl"]), &env, Duration::from_secs(5), None).await;
        assert_eq!(o.stdout, "done\n");
    }

    #[tokio::test]
    async fn timeout_kills() {
        let (_d, env) = fake_kubectl("sleep 30");
        let o = run_oneshot(&argv(&["kubectl"]), &env, Duration::from_millis(300), None).await;
        assert!(o.timed_out);
        assert_eq!(o.exit_code, None);
        assert!(o.duration < Duration::from_secs(5));
    }

    #[tokio::test]
    async fn cancel_kills() {
        let (_d, env) = fake_kubectl("sleep 30");
        let (tx, rx) = oneshot::channel();
        let h = tokio::spawn(async move { run_oneshot(&argv(&["kubectl"]), &env, Duration::from_secs(30), Some(rx)).await });
        tokio::time::sleep(Duration::from_millis(200)).await;
        tx.send(()).unwrap();
        let o = h.await.unwrap();
        assert!(o.cancelled);
    }

    #[tokio::test]
    async fn output_is_capped() {
        let (_d, env) = fake_kubectl("head -c 2000000 /dev/zero | tr '\\0' a");
        let o = run_oneshot(&argv(&["kubectl"]), &env, Duration::from_secs(10), None).await;
        assert!(o.truncated);
        assert_eq!(o.stdout.len(), MAX_OUTPUT);
    }

    #[tokio::test]
    async fn missing_program_reports_error() {
        let env = RunEnv { kubeconfig: None, path: Some("/nonexistent".into()) };
        let o = run_oneshot(&argv(&["kubectl"]), &env, Duration::from_secs(1), None).await;
        assert_eq!(o.exit_code, None);
        assert!(o.stderr.contains("실행하지 못했습니다"));
    }

    #[tokio::test]
    async fn streaming_delivers_lines() {
        let (_d, env) = fake_kubectl("echo one; echo two >&2; echo three");
        let mut got = Vec::new();
        let o = run_streaming(&argv(&["kubectl"]), &env, Duration::from_secs(5), None, |l| got.push(l)).await;
        assert_eq!(o.exit_code, Some(0));
        got.sort();
        assert_eq!(got, vec!["one", "three", "two"]);
    }

    #[tokio::test]
    async fn sessions_start_stop_and_stop_all() {
        let (_d, env) = fake_kubectl("echo Forwarding from 127.0.0.1:8080; sleep 30");
        let mut m = SessionManager::new();
        let a = m.start(&argv(&["kubectl", "port-forward", "svc/web", "8080:80"]), &env).unwrap();
        let _b = m.start(&argv(&["kubectl", "port-forward", "svc/db", "5432:5432"]), &env).unwrap();
        assert_eq!(m.list().len(), 2);
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(m.lines(a), vec!["Forwarding from 127.0.0.1:8080"]);
        m.stop(a).await;
        assert_eq!(m.list().len(), 1);
        m.stop_all().await;
        assert!(m.list().is_empty());
    }

    #[tokio::test]
    async fn reap_removes_exited_sessions() {
        let (_d, env) = fake_kubectl("exit 1");
        let mut m = SessionManager::new();
        let id = m.start(&argv(&["kubectl"]), &env).unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(m.reap(), vec![id]);
    }

    #[test]
    fn port_check() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        assert!(!local_port_free(port));
        drop(l);
        assert!(local_port_free(port));
    }
}
