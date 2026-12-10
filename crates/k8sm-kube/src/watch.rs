//! Watchers for the list screens, plus small read helpers (namespaces,
//! containers, logs). Everything here is read-only.

use crate::printers;
use async_channel::Sender;
use chrono::{DateTime, Utc};
use futures::{AsyncBufReadExt, StreamExt, TryStreamExt};
use k8s_openapi::api::apps::v1::Deployment;
use k8s_openapi::api::core::v1::{Event as KEvent, Namespace, Pod, Service};
use k8sm_core::app_state::{Event, ListRow};
use k8sm_core::command::ResourceKind;
use kube::api::{Api, ListParams, LogParams};
use kube::config::{KubeConfigOptions, Kubeconfig};
use kube::runtime::{watcher, WatchStreamExt};
use kube::{Client, Config, Resource};
use serde::de::DeserializeOwned;
use std::collections::BTreeMap;
use std::fmt::Debug;
use std::time::Duration;

pub async fn client_for(kc: &Kubeconfig, context: &str) -> Result<Client, String> {
    let opts = KubeConfigOptions { context: Some(context.to_string()), ..Default::default() };
    let cfg = Config::from_custom_kubeconfig(kc.clone(), &opts)
        .await
        .map_err(|e| format!("kubeconfig: {e}"))?;
    Client::try_from(cfg).map_err(|e| format!("client: {e}"))
}

fn is_forbidden(msg: &str) -> bool {
    msg.contains("403") || msg.to_lowercase().contains("forbidden")
}

type Formatter<K> = fn(&K, DateTime<Utc>) -> (ListRow, Option<DateTime<Utc>>);

async fn run<K>(api: Api<K>, generation: u64, tx: Sender<Event>, fmt: Formatter<K>, by_time: bool)
where
    K: Resource + Clone + DeserializeOwned + Debug + Send + Sync + 'static,
{
    let mut items: BTreeMap<String, K> = BTreeMap::new();
    let mut staging: BTreeMap<String, K> = BTreeMap::new();
    let mut ready = false;
    let stream = watcher(api, watcher::Config::default()).default_backoff();
    futures::pin_mut!(stream);
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    let key = |k: &K| k.meta().name.clone().unwrap_or_default();

    let snapshot = |items: &BTreeMap<String, K>| {
        let now = Utc::now();
        let mut rows: Vec<(ListRow, Option<DateTime<Utc>>)> = items.values().map(|k| fmt(k, now)).collect();
        if by_time {
            rows.sort_by_key(|(_, t)| *t);
        }
        rows.into_iter().map(|(r, _)| r).collect::<Vec<_>>()
    };

    loop {
        tokio::select! {
            ev = stream.next() => {
                let Some(ev) = ev else { break };
                let changed = match ev {
                    Ok(watcher::Event::Init) => { staging.clear(); false }
                    Ok(watcher::Event::InitApply(k)) => { staging.insert(key(&k), k); false }
                    Ok(watcher::Event::InitDone) => { items = std::mem::take(&mut staging); ready = true; true }
                    Ok(watcher::Event::Apply(k)) => { items.insert(key(&k), k); true }
                    Ok(watcher::Event::Delete(k)) => { items.remove(&key(&k)); true }
                    Err(e) => {
                        let msg = e.to_string();
                        if tx.send(Event::ListError { generation, forbidden: is_forbidden(&msg), error: msg }).await.is_err() {
                            break;
                        }
                        false
                    }
                };
                if changed && ready && tx.send(Event::ListSnapshot { generation, rows: snapshot(&items) }).await.is_err() {
                    break;
                }
            }
            _ = tick.tick() => {
                // Refresh AGE and "(45s ago)" even when nothing changes.
                if ready && tx.send(Event::ListSnapshot { generation, rows: snapshot(&items) }).await.is_err() {
                    break;
                }
            }
        }
    }
}

fn pod_row(p: &Pod, now: DateTime<Utc>) -> (ListRow, Option<DateTime<Utc>>) {
    (printers::print_pod(p, now), None)
}
fn deploy_row(d: &Deployment, now: DateTime<Utc>) -> (ListRow, Option<DateTime<Utc>>) {
    (printers::print_deployment(d, now), None)
}
fn svc_row(s: &Service, now: DateTime<Utc>) -> (ListRow, Option<DateTime<Utc>>) {
    (printers::print_service(s, now), None)
}
fn ns_row(n: &Namespace, now: DateTime<Utc>) -> (ListRow, Option<DateTime<Utc>>) {
    (printers::print_namespace(n, now), None)
}

/// Watch `kind` in `namespace` until the receiver goes away. Run it inside a
/// task and abort the task to stop watching.
pub async fn watch(client: Client, kind: ResourceKind, namespace: String, generation: u64, tx: Sender<Event>) {
    match kind {
        ResourceKind::Pods => run(Api::<Pod>::namespaced(client, &namespace), generation, tx, pod_row, false).await,
        ResourceKind::Deployments => {
            run(Api::<Deployment>::namespaced(client, &namespace), generation, tx, deploy_row, false).await
        }
        ResourceKind::Services => run(Api::<Service>::namespaced(client, &namespace), generation, tx, svc_row, false).await,
        ResourceKind::Namespaces => run(Api::<Namespace>::all(client), generation, tx, ns_row, false).await,
        ResourceKind::Events => {
            run(Api::<KEvent>::namespaced(client, &namespace), generation, tx, printers::print_event, true).await
        }
    }
}

/// Start watching on the current tokio runtime. Abort the handle to stop it.
pub fn spawn_watch(
    client: Client,
    kind: ResourceKind,
    namespace: String,
    generation: u64,
    tx: Sender<Event>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(watch(client, kind, namespace, generation, tx))
}

pub async fn list_namespaces(client: Client) -> Result<Vec<String>, String> {
    let list = Api::<Namespace>::all(client)
        .list(&ListParams::default())
        .await
        .map_err(|e| e.to_string())?;
    let mut v: Vec<String> = list.items.into_iter().filter_map(|n| n.metadata.name).collect();
    v.sort();
    Ok(v)
}

pub async fn pod_containers(client: Client, namespace: &str, pod: &str) -> Result<Vec<String>, String> {
    let p = Api::<Pod>::namespaced(client, namespace).get(pod).await.map_err(|e| e.to_string())?;
    Ok(p.spec.map(|s| s.containers.into_iter().map(|c| c.name).collect()).unwrap_or_default())
}

/// Stream log lines (what `kubectl logs [-f] [-c] [--previous] --tail=N` shows).
#[allow(clippy::too_many_arguments)]
pub async fn stream_logs(
    client: Client,
    namespace: &str,
    pod: &str,
    container: Option<String>,
    follow: bool,
    previous: bool,
    tail: Option<i64>,
    tx: Sender<String>,
) -> Result<(), String> {
    let api = Api::<Pod>::namespaced(client, namespace);
    let lp = LogParams { container, follow, previous, tail_lines: tail, ..Default::default() };
    let reader = api.log_stream(pod, &lp).await.map_err(|e| e.to_string())?;
    let mut lines = reader.lines();
    while let Some(line) = lines.try_next().await.map_err(|e| e.to_string())? {
        if tx.send(line).await.is_err() {
            break;
        }
    }
    Ok(())
}
