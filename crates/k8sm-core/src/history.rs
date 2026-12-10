//! Command history stored as JSONL (`~/.k8s-manager/history.jsonl`).

use crate::shell;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::fs::OpenOptions;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

/// Bytes of stdout/stderr kept per record.
pub const HEAD_LIMIT: usize = 4 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    pub ts: DateTime<Utc>,
    pub context: String,
    pub namespace: String,
    /// Argv as run, with secret values masked.
    pub argv: Vec<String>,
    pub display: String,
    pub edited: bool,
    /// True when secret values were masked; such records can't be re-run.
    #[serde(default)]
    pub masked: bool,
    pub exit_code: Option<i32>,
    pub duration_ms: u64,
    pub stdout_head: String,
    pub stderr_head: String,
}

impl Record {
    pub fn can_rerun(&self) -> bool {
        !self.masked
    }
}

/// Mask `--from-literal=k=v` (and `--from-literal k=v`) values.
pub fn mask_argv(argv: &[String]) -> (Vec<String>, bool) {
    let mut out = Vec::with_capacity(argv.len());
    let mut masked = false;
    let mut next_is_literal = false;
    for a in argv {
        if next_is_literal {
            out.push(mask_kv(a));
            masked = true;
            next_is_literal = false;
        } else if let Some(kv) = a.strip_prefix("--from-literal=") {
            out.push(format!("--from-literal={}", mask_kv(kv)));
            masked = true;
        } else if a == "--from-literal" {
            out.push(a.clone());
            next_is_literal = true;
        } else {
            out.push(a.clone());
        }
    }
    (out, masked)
}

fn mask_kv(kv: &str) -> String {
    match kv.split_once('=') {
        Some((k, _)) => format!("{k}=****"),
        None => "****".into(),
    }
}

/// Whether stdout of this command may be written to history.
pub fn may_store_stdout(argv: &[String]) -> bool {
    let words: Vec<&str> = argv.iter().map(String::as_str).filter(|a| !a.starts_with('-')).collect();
    let has = |w: &str| words.contains(&w);
    let secret = has("secret") || has("secrets") || argv.iter().any(|a| a.starts_with("secret/") || a.starts_with("secrets/"));
    let config_view = has("config") && has("view");
    !(secret || config_view)
}

fn head(s: &str) -> String {
    if s.len() <= HEAD_LIMIT {
        return s.to_string();
    }
    let mut end = HEAD_LIMIT;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_string()
}

/// Build a record from a finished run.
#[allow(clippy::too_many_arguments)]
pub fn make_record(
    context: &str,
    namespace: &str,
    argv: &[String],
    edited: bool,
    exit_code: Option<i32>,
    duration_ms: u64,
    stdout: &str,
    stderr: &str,
) -> Record {
    let (masked_argv, masked) = mask_argv(argv);
    Record {
        ts: Utc::now(),
        context: context.into(),
        namespace: namespace.into(),
        display: shell::join(&masked_argv),
        argv: masked_argv,
        edited,
        masked,
        exit_code,
        duration_ms,
        stdout_head: if may_store_stdout(argv) { head(stdout) } else { String::new() },
        stderr_head: head(stderr),
    }
}

pub struct HistoryStore {
    path: PathBuf,
}

impl HistoryStore {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn append(&self, r: &Record) -> std::io::Result<()> {
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let mut f = OpenOptions::new().create(true).append(true).open(&self.path)?;
        let line = serde_json::to_string(r).map_err(std::io::Error::other)?;
        writeln!(f, "{line}")
    }

    /// All readable records, oldest first. Corrupt lines are skipped.
    pub fn load(&self) -> Vec<Record> {
        let Ok(f) = std::fs::File::open(&self.path) else { return vec![] };
        BufReader::new(f)
            .lines()
            .map_while(Result::ok)
            .filter_map(|l| serde_json::from_str(&l).ok())
            .collect()
    }

    /// Newest first, filtered by a case-insensitive substring and optional context.
    pub fn search(&self, query: &str, context: Option<&str>) -> Vec<Record> {
        let q = query.to_lowercase();
        let mut v: Vec<Record> = self
            .load()
            .into_iter()
            .filter(|r| context.is_none_or(|c| r.context == c))
            .filter(|r| q.is_empty() || r.display.to_lowercase().contains(&q))
            .collect();
        v.reverse();
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(s: &str) -> Vec<String> {
        shell::split(s).unwrap()
    }

    #[test]
    fn masks_literals_both_forms() {
        let (m, masked) = mask_argv(&a("kubectl create secret generic db --from-literal=user=admin --from-literal pw=s3cret"));
        assert!(masked);
        assert_eq!(shell::join(&m), "kubectl create secret generic db '--from-literal=user=****' --from-literal 'pw=****'");
        let (_, masked) = mask_argv(&a("kubectl get pods"));
        assert!(!masked);
    }

    #[test]
    fn secret_stdout_not_stored() {
        assert!(!may_store_stdout(&a("kubectl get secret db -o yaml")));
        assert!(!may_store_stdout(&a("kubectl get secrets")));
        assert!(!may_store_stdout(&a("kubectl describe secret/db")));
        assert!(!may_store_stdout(&a("kubectl config view --raw")));
        assert!(may_store_stdout(&a("kubectl get pods")));
        let r = make_record("c", "n", &a("kubectl get secret db -o yaml"), false, Some(0), 1, "data: c2VjcmV0", "");
        assert_eq!(r.stdout_head, "");
    }

    #[test]
    fn masked_records_cannot_rerun_and_heads_are_capped() {
        let r = make_record("c", "n", &a("kubectl create secret generic x --from-literal=a=b"), false, Some(0), 1, &"x".repeat(10_000), "");
        assert!(!r.can_rerun());
        assert_eq!(r.stdout_head, "");
        let r = make_record("c", "n", &a("kubectl get pods"), false, Some(0), 1, &"가".repeat(3000), "");
        assert!(r.stdout_head.len() <= HEAD_LIMIT);
        assert!(r.can_rerun());
    }

    #[test]
    fn store_roundtrip_and_search() {
        let dir = tempfile::tempdir().unwrap();
        let store = HistoryStore::new(dir.path().join("sub/history.jsonl"));
        store.append(&make_record("kind-dev", "demo", &a("kubectl get pods"), false, Some(0), 5, "ok", "")).unwrap();
        store.append(&make_record("nks", "app", &a("kubectl scale deployment/web --replicas=2"), true, Some(0), 5, "", "")).unwrap();
        std::fs::OpenOptions::new().append(true).open(store.path()).unwrap().write_all(b"not json\n").unwrap();
        assert_eq!(store.load().len(), 2);
        let s = store.search("SCALE", None);
        assert_eq!(s.len(), 1);
        assert!(s[0].edited);
        assert_eq!(store.search("", Some("kind-dev")).len(), 1);
        assert_eq!(store.search("", None)[0].context, "nks");
    }
}
