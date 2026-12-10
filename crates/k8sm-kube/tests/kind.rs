//! Integration tests against a real kind cluster. Opt-in:
//!
//! ```sh
//! kind create cluster --name k8sm-test
//! K8SM_KIND_TESTS=1 cargo test -p k8sm-kube --test kind
//! ```
//!
//! They compare what the app shows (kube-rs + ported printers) with what
//! kubectl prints, and drive real kubectl writes through the runner.

use k8sm_core::app_state::Event;
use k8sm_core::command::{build, ResourceKind, Target};
use k8sm_core::policy::{self, Origin, Selection};
use k8sm_core::runner::{run_oneshot, RunEnv};
use k8sm_kube::watch;
use std::time::Duration;

const CTX: &str = "kind-k8sm-test";

fn enabled() -> bool {
    std::env::var("K8SM_KIND_TESTS").is_ok_and(|v| v == "1")
}

fn env() -> RunEnv {
    RunEnv { kubeconfig: k8sm_kube::resolve_kubeconfig_path(), path: std::env::var("PATH").ok() }
}

async fn kubectl(cmd: &k8sm_core::command::Command) -> k8sm_core::runner::RunOutcome {
    let sel = Selection { context: CTX.into(), namespace: "k8sm-it".into(), remote: false };
    let ok = policy::check(&cmd.argv, &sel, Origin::CommandPanel).expect("policy accepts app commands");
    run_oneshot(&ok.argv, &env(), Duration::from_secs(120), None).await
}

#[tokio::test(flavor = "multi_thread")]
async fn watch_matches_kubectl_and_writes_work() {
    if !enabled() {
        eprintln!("skipped: set K8SM_KIND_TESTS=1 with a kind cluster named k8sm-test");
        return;
    }
    let path = k8sm_kube::resolve_kubeconfig_path().unwrap();
    let (kc, info) = k8sm_kube::load_kubeconfig(&path).unwrap();
    let c = info.contexts.iter().find(|c| c.name == CTX).expect("kind-k8sm-test context");
    assert!(c.local, "kind context must be classified local");

    let t = Target::new(CTX, "k8sm-it");
    let _ = kubectl(&build::delete(&t, ResourceKind::Namespaces, "k8sm-it")).await;
    let r = kubectl(&build::create_namespace(&t, "k8sm-it")).await;
    assert!(r.success(), "{}", r.stderr);
    let r = kubectl(&build::create_deployment(&t, "web", "nginx:1.27", 2, Some(80))).await;
    assert!(r.success(), "{}", r.stderr);

    // The watcher sees both pods, with kubectl's column layout.
    let client = watch::client_for(&kc, CTX).await.unwrap();
    let (tx, rx) = async_channel::unbounded();
    let h = watch::spawn_watch(client, ResourceKind::Pods, "k8sm-it".into(), 1, tx);
    let rows = tokio::time::timeout(Duration::from_secs(180), async {
        loop {
            if let Ok(Event::ListSnapshot { rows, .. }) = rx.recv().await {
                if rows.len() == 2 && rows.iter().all(|r| r.cells[2] == "Running") {
                    return rows;
                }
            }
        }
    })
    .await
    .expect("two running pods");
    h.abort();

    let r = kubectl(&build::list(&t, ResourceKind::Pods)).await;
    assert!(r.success());
    for row in &rows {
        let line = r.stdout.lines().find(|l| l.starts_with(&row.name)).expect("kubectl lists the pod");
        let fields: Vec<&str> = line.split_whitespace().collect();
        assert_eq!(fields[1], row.cells[1], "READY");
        assert_eq!(fields[2], row.cells[2], "STATUS");
        assert_eq!(fields[3], row.cells[3], "RESTARTS");
    }

    let r = kubectl(&build::scale(&t, "web", 1)).await;
    assert!(r.success(), "{}", r.stderr);
    let r = kubectl(&build::delete(&t, ResourceKind::Namespaces, "k8sm-it")).await;
    assert!(r.success(), "{}", r.stderr);
}
