//! Headless UI tests: real GPUI windows, clicks and typing, with a backend
//! that records effects instead of touching a cluster.

use super::AppView;
use crate::backend::Backend;
use gpui_kit::base::Root;
use gpui_kit::test::TestWindowExt;
use gpui_kit::{px, size, AppContext, Entity, TestAppContext, WindowHandle};
use k8sm_core::app_state::Event;
use k8sm_core::command::ResourceKind;
use k8sm_core::app_state::{ContextInfo, Effect};

fn ctx(name: &str, local: bool) -> ContextInfo {
    ContextInfo {
        name: name.into(),
        server: if local { "https://127.0.0.1:6443".into() } else { "https://10.0.0.1".into() },
        local,
        default_namespace: None,
    }
}

fn open(cx: &mut TestAppContext, contexts: Vec<ContextInfo>) -> (WindowHandle<Root>, Entity<AppView>, tempfile::TempDir) {
    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().to_path_buf();
    let mut content = None;
    let handle = cx.open_window(size(px(1400.), px(900.)), |window, cx| {
        let (tx, rx) = async_channel::unbounded();
        let backend = Backend::recording(tx, data);
        let view = cx.new(|cx| AppView::new(backend, rx, false, window, cx));
        content = Some(view.clone());
        Root::new(view, window, cx)
    });
    let view = content.unwrap();
    let first = contexts.first().map(|c| c.name.clone());
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |v, cx| {
            v.dispatch(Event::ContextsLoaded { contexts, terminal: first.map(|c| (c, "default".into())) }, window, cx)
        });
    })
    .unwrap();
    (handle, view, dir)
}

fn take_effects(view: &Entity<AppView>, cx: &mut TestAppContext) -> Vec<Effect> {
    cx.update(|cx| view.update(cx, |v, _| std::mem::take(v.backend.recorded.as_mut().unwrap())))
}

fn run_argv(fx: &[Effect]) -> Option<String> {
    fx.iter().find_map(|e| match e {
        Effect::Run { argv, .. } => Some(argv.join(" ")),
        _ => None,
    })
}

#[gpui_kit::test]
fn create_namespace_form_proposes_then_runs(cx: &mut TestAppContext) {
    let (handle, view, _d) = open(cx, vec![ctx("kind-dev", true)]);
    let fx = take_effects(&view, cx);
    assert!(fx.iter().any(|e| matches!(e, Effect::StartWatch { kind: ResourceKind::Pods, .. })));

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |v, cx| v.dispatch(Event::SelectResource(ResourceKind::Namespaces), window, cx));
        window.render_frame(cx);
        window.click("new-ns", cx);
        window.click("ns-propose", cx);
        assert_eq!(window.find("pending").value(), Some("kubectl --context kind-dev create namespace demo"));
        window.click("execute", cx);
    })
    .unwrap();
    let fx = take_effects(&view, cx);
    assert_eq!(run_argv(&fx).as_deref(), Some("kubectl --context kind-dev create namespace demo"));
    cx.update(|cx| assert!(view.read(cx).state.running.is_some()));
}

#[gpui_kit::test]
fn typed_command_gets_target_inserted_before_it_runs(cx: &mut TestAppContext) {
    let (handle, view, _d) = open(cx, vec![ctx("kind-dev", true)]);
    take_effects(&view, cx);
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("pending", cx);
        window.input("kubectl get pods", cx);
        window.click("execute", cx);
        // Not run yet: the app shows the final command first.
        assert_eq!(window.find("pending").value(), Some("kubectl --context kind-dev -n default get pods"));
    })
    .unwrap();
    assert!(run_argv(&take_effects(&view, cx)).is_none());
    cx.update(|cx| {
        let p = view.read(cx).state.pending.clone().unwrap();
        assert!(p.message.as_ref().unwrap().contains("--context kind-dev"));
        assert!(p.edited());
    });
    cx.update_window(handle.into(), |_, window, cx| window.click("execute", cx)).unwrap();
    assert_eq!(run_argv(&take_effects(&view, cx)).as_deref(), Some("kubectl --context kind-dev -n default get pods"));
}

#[gpui_kit::test]
fn shell_syntax_is_rejected_in_the_panel(cx: &mut TestAppContext) {
    let (handle, view, _d) = open(cx, vec![ctx("kind-dev", true)]);
    take_effects(&view, cx);
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("pending", cx);
        window.input("kubectl get pods | grep web", cx);
        window.click("execute", cx);
    })
    .unwrap();
    assert!(run_argv(&take_effects(&view, cx)).is_none());
    cx.update(|cx| assert!(view.read(cx).state.pending.as_ref().unwrap().message.is_some()));
}

#[gpui_kit::test]
fn remote_delete_needs_the_name_typed(cx: &mut TestAppContext) {
    let (handle, view, _d) = open(cx, vec![ctx("nks-prod", false)]);
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |v, cx| {
            v.dispatch(Event::ListSnapshot { generation: v.state.generation, rows: vec![k8sm_core::app_state::ListRow { name: "web-1".into(), cells: vec!["web-1".into()] }] }, window, cx);
            v.dispatch(Event::SelectRow(Some("web-1".into())), window, cx);
        });
        window.render_frame(cx);
        window.click("act-delete", cx);
        assert_eq!(window.find("pending").value(), Some("kubectl --context nks-prod -n default delete pod web-1"));
        window.click("execute", cx);
    })
    .unwrap();
    take_effects(&view, cx);
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("confirm", cx);
        window.input("web-1", cx);
        window.click("execute", cx);
    })
    .unwrap();
    assert_eq!(run_argv(&take_effects(&view, cx)).as_deref(), Some("kubectl --context nks-prod -n default delete pod web-1"));
}

#[gpui_kit::test]
fn kind_create_from_start_screen_without_contexts(cx: &mut TestAppContext) {
    let (handle, view, _d) = open(cx, vec![]);
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("go-start", cx);
        window.click("kind-create", cx);
        assert_eq!(window.find("pending").value(), Some("kind create cluster --name k8sm"));
        window.click("execute", cx);
    })
    .unwrap();
    let fx = take_effects(&view, cx);
    assert_eq!(run_argv(&fx).as_deref(), Some("kind create cluster --name k8sm"));
    assert!(fx.iter().any(|e| matches!(e, Effect::Run { streaming: true, .. })));
}

#[gpui_kit::test]
fn yaml_detail_opens_editor_then_diff_and_apply(cx: &mut TestAppContext) {
    let (handle, view, dir) = open(cx, vec![ctx("kind-dev", true)]);
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |v, cx| {
            v.dispatch(Event::SelectResource(ResourceKind::Deployments), window, cx);
            v.dispatch(Event::ListSnapshot { generation: v.state.generation, rows: vec![k8sm_core::app_state::ListRow { name: "web".into(), cells: vec!["web".into()] }] }, window, cx);
            v.dispatch(Event::SelectRow(Some("web".into())), window, cx);
        });
        window.render_frame(cx);
        window.click("act-yaml", cx);
    })
    .unwrap();
    let run_id = take_effects(&view, cx)
        .iter()
        .find_map(|e| match e {
            Effect::Run { run_id, argv, .. } => {
                assert_eq!(argv.join(" "), "kubectl --context kind-dev -n default get deployment web -o yaml");
                Some(*run_id)
            }
            _ => None,
        })
        .unwrap();
    let yaml = "apiVersion: apps/v1\nkind: Deployment\nmetadata:\n  name: web\n  uid: abc\n  resourceVersion: \"7\"\nspec:\n  replicas: 2\nstatus:\n  replicas: 2\n";
    let outcome = k8sm_core::runner::RunOutcome {
        exit_code: Some(0),
        stdout: yaml.into(),
        stderr: String::new(),
        truncated: false,
        timed_out: false,
        cancelled: false,
        duration: std::time::Duration::from_millis(5),
    };
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |v, cx| v.dispatch(Event::RunFinished { run_id, outcome }, window, cx));
        window.render_frame(cx);
        window.click("act-edit", cx);
        window.render_frame(cx);
        window.click("ed-diff", cx);
    })
    .unwrap();
    let path = dir.path().join("manifests/kind-dev/default/deployment-web.yaml");
    let saved = std::fs::read_to_string(&path).expect("manifest saved");
    assert!(!saved.contains("uid") && !saved.contains("status") && saved.contains("namespace: default"), "{saved}");
    let diff = run_argv(&take_effects(&view, cx)).unwrap();
    assert_eq!(diff, format!("kubectl --context kind-dev diff -f {}", path.display()));
}

#[gpui_kit::test]
fn structure_screen_reads_cluster_and_describes_on_click(cx: &mut TestAppContext) {
    use k8sm_core::topology::{NodeInfo, PodInfo, Snapshot};
    let (handle, view, _d) = open(cx, vec![ctx("kind-dev", true)]);
    take_effects(&view, cx);
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("nav-topology", cx);
    })
    .unwrap();
    let generation = take_effects(&view, cx)
        .iter()
        .find_map(|e| match e {
            Effect::LoadTopology { generation, context, namespace } => {
                assert_eq!(context, "kind-dev");
                assert_eq!(namespace, &None);
                Some(*generation)
            }
            _ => None,
        })
        .expect("opening the screen reads the cluster");
    let snap = Snapshot {
        nodes: vec![NodeInfo { name: "kind-control-plane".into(), roles: vec!["control-plane".into()], ready: true, ..Default::default() }],
        pods: vec![PodInfo {
            namespace: "demo".into(),
            name: "web-1".into(),
            node: Some("kind-control-plane".into()),
            status: "Running".into(),
            ready: "1/1".into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |v, cx| v.dispatch(Event::TopologyLoaded { generation, result: Ok(snap) }, window, cx));
        window.render_frame(cx);
        window.click(gpui_kit::ElementId::Name("topo-node-kind-control-plane".into()), cx);
    })
    .unwrap();
    assert_eq!(run_argv(&take_effects(&view, cx)).as_deref(), Some("kubectl --context kind-dev describe node kind-control-plane"));
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        // The side panel lists the node's related command (pods on this node).
        window.click("topo-rel-copy-0", cx);
    })
    .unwrap();
    cx.update(|cx| {
        let clip = cx.read_from_clipboard().and_then(|c| c.text()).unwrap_or_default();
        assert_eq!(clip, "kubectl --context kind-dev get pods -A -o wide --field-selector spec.nodeName=kind-control-plane");
    });

    // Logical tab, then scope to the selected namespace: a new read for that namespace.
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("topo-tab-logical", cx);
        window.render_frame(cx);
        assert!(window.try_find(gpui_kit::ElementId::Name("topo-pod-demo/web-1".into())).is_some());
        window.click("topo-scope-ns", cx);
    })
    .unwrap();
    let fx = take_effects(&view, cx);
    assert!(fx.iter().any(|e| matches!(e, Effect::LoadTopology { namespace: Some(n), .. } if n == "default")), "{fx:?}");
}
