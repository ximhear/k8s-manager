//! Process environment for child commands.

use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// `PATH` as the user's login shell sets it. Apps started from Finder get a
/// minimal PATH without Homebrew, so kubectl and kind would not be found.
pub fn login_shell_path() -> Option<String> {
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".into());
    let mut child = Command::new(shell)
        .args(["-l", "-c", "printf %s \"$PATH\""])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    let out = child.wait_with_output().ok()?;
    let p = String::from_utf8(out.stdout).ok()?;
    let p = p.trim().to_string();
    (!p.is_empty()).then_some(p)
}

/// Directory for history and saved manifests (`~/.k8s-manager`).
pub fn data_dir() -> std::path::PathBuf {
    dirs::home_dir().unwrap_or_else(std::env::temp_dir).join(".k8s-manager")
}
