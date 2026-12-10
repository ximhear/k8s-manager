//! Execution policy: decides whether a final argv may run, how, and with what
//! confirmation. It always looks at the argv that will actually run, so
//! editing a command cannot bypass it.

use crate::shell;
use std::time::Duration;
use thiserror::Error;

/// What the app currently has selected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Selection {
    pub context: String,
    pub namespace: String,
    /// True unless the context is a kind cluster on loopback.
    pub remote: bool,
}

/// Where the command came from. `kind` commands are only allowed from the
/// start screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    CommandPanel,
    StartScreen,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    ReadOnly,
    Mutating,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecMode {
    /// Runs to completion with a time limit.
    OneShot { timeout: Duration },
    /// Runs until stopped (port-forward).
    Session,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Approved {
    /// The argv that will run.
    pub argv: Vec<String>,
    /// Human-readable notes about flags the app inserted.
    pub inserted: Vec<String>,
    pub class: Class,
    pub mode: ExecMode,
    /// Text the user must type before a remote mutation runs.
    pub confirm: Option<String>,
}

impl Approved {
    pub fn changed(&self) -> bool {
        !self.inserted.is_empty()
    }
    pub fn display(&self) -> String {
        shell::join(&self.argv)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum Rejection {
    #[error("명령이 비어 있습니다")]
    Empty,
    #[error("kubectl 명령만 실행할 수 있습니다 (받은 명령: {0})")]
    NotKubectl(String),
    #[error("--context {given} 은(는) 앱에서 선택한 {selected} 와 다릅니다. 상단에서 context를 바꾼 뒤 실행하세요")]
    ContextMismatch { given: String, selected: String },
    #[error("{0} 플래그는 대상 클러스터나 인증을 바꿀 수 있어 앱에서 실행하지 않습니다")]
    ForbiddenFlag(String),
    #[error("`{0}` 은(는) 대화형이거나 끝나지 않는 명령이라 터미널에서 실행하세요")]
    Interactive(String),
    #[error("`{0}` 은(는) kubectl 기본 명령이 아닙니다(플러그인일 수 있음). 터미널에서 실행하세요")]
    UnknownSubcommand(String),
    #[error("namespace `{0}` 은(는) 시스템 namespace라 삭제할 수 없습니다")]
    ProtectedNamespace(String),
    #[error("kubectl 하위 명령이 없습니다")]
    MissingSubcommand,
}

const KNOWN_SUBCOMMANDS: &[&str] = &[
    "annotate", "api-resources", "api-versions", "apply", "attach", "auth", "autoscale",
    "certificate", "cluster-info", "completion", "config", "cordon", "cp", "create", "debug",
    "delete", "describe", "diff", "drain", "edit", "events", "exec", "explain", "expose", "get",
    "kustomize", "label", "logs", "patch", "plugin", "port-forward", "proxy", "replace",
    "rollout", "run", "scale", "set", "taint", "top", "uncordon", "version", "wait",
];

const INTERACTIVE: &[&str] = &["edit", "exec", "attach", "proxy", "debug"];

/// Flags that can redirect a command to another cluster or identity.
const FORBIDDEN_FLAGS: &[&str] = &[
    "--kubeconfig", "--server", "-s", "--cluster", "--user", "--token", "--as", "--as-group",
    "--as-uid", "--username", "--password", "--insecure-skip-tls-verify",
    "--certificate-authority", "--client-key", "--client-certificate", "--kuberc",
    "--tls-server-name",
];

/// Flags (global or common) that take a separate value argument.
const VALUE_FLAGS: &[&str] = &[
    "--context", "-n", "--namespace", "-o", "--output", "-l", "--selector", "-c", "--container",
    "-f", "--filename", "--replicas", "--image", "--port", "--target-port", "--type", "--name",
    "--timeout", "--field-selector", "--from-literal", "--from-file", "--from-env-file", "-p",
    "--patch", "--sort-by", "--tail", "--since", "--since-time", "--grace-period", "--cascade",
    "--template", "-k", "--kustomize", "--for", "--revision", "--to-revision", "--current-replicas",
    "--protocol", "--external-ip", "--load-balancer-ip", "--session-affinity", "--cluster-ip",
    "--overrides", "--env", "-e", "--labels", "--restart", "--max-unavailable", "--min-available",
    "--chunk-size", "--request-timeout", "--cache-dir", "-v", "--v", "--vmodule", "--log-file",
    "--address", "--pod-running-timeout", "--resource-version", "--field-manager",
    "--subresource", "--show-kind", "--label-columns", "-L", "--raw", "--filter",
];

const CLUSTER_SCOPED: &[&str] = &[
    "namespace", "namespaces", "ns", "node", "nodes", "no", "persistentvolume",
    "persistentvolumes", "pv", "storageclass", "storageclasses", "sc", "clusterrole",
    "clusterroles", "clusterrolebinding", "clusterrolebindings", "customresourcedefinition",
    "customresourcedefinitions", "crd", "crds", "priorityclass", "priorityclasses", "pc",
    "ingressclass", "ingressclasses", "apiservice", "apiservices", "certificatesigningrequest",
    "certificatesigningrequests", "csr", "csidriver", "csidrivers", "csinode", "csinodes",
    "runtimeclass", "runtimeclasses", "mutatingwebhookconfiguration",
    "mutatingwebhookconfigurations", "validatingwebhookconfiguration",
    "validatingwebhookconfigurations", "volumeattachment", "volumeattachments",
];

/// Verbs that never take a namespace.
const NO_NAMESPACE_VERBS: &[&str] = &[
    "config", "version", "api-resources", "api-versions", "cluster-info", "explain",
    "completion", "plugin", "certificate", "cordon", "uncordon", "drain", "taint",
];

/// A parsed kubectl argv.
#[derive(Debug, Default)]
struct Parsed {
    /// Non-flag arguments after `kubectl`, in order.
    positionals: Vec<String>,
    /// Flag name -> values (flags without value get an empty string).
    flags: Vec<(String, String)>,
}

impl Parsed {
    fn has(&self, names: &[&str]) -> bool {
        self.flags.iter().any(|(n, _)| names.contains(&n.as_str()))
    }
    fn value(&self, name: &str) -> Option<&str> {
        self.flags.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
    }
}

fn parse(args: &[String]) -> Parsed {
    let mut p = Parsed::default();
    let mut i = 0;
    let mut after_dashdash = false;
    while i < args.len() {
        let a = &args[i];
        if after_dashdash {
            p.positionals.push(a.clone());
        } else if a == "--" {
            after_dashdash = true;
        } else if let Some(stripped) = a.strip_prefix("--") {
            if let Some((name, value)) = stripped.split_once('=') {
                p.flags.push((format!("--{name}"), value.to_string()));
            } else if VALUE_FLAGS.contains(&a.as_str()) && i + 1 < args.len() {
                p.flags.push((a.clone(), args[i + 1].clone()));
                i += 1;
            } else {
                p.flags.push((a.clone(), String::new()));
            }
        } else if a.starts_with('-') && a.len() > 1 {
            // Short flags: `-n demo`, `-ndemo`, `-n=demo`, or boolean clusters like `-it`.
            let name = &a[..2];
            let rest = &a[2..];
            if VALUE_FLAGS.contains(&name) {
                if !rest.is_empty() {
                    p.flags.push((name.to_string(), rest.trim_start_matches('=').to_string()));
                } else if i + 1 < args.len() {
                    p.flags.push((name.to_string(), args[i + 1].clone()));
                    i += 1;
                } else {
                    p.flags.push((name.to_string(), String::new()));
                }
            } else {
                for ch in a[1..].chars() {
                    p.flags.push((format!("-{ch}"), String::new()));
                }
            }
        } else {
            p.positionals.push(a.clone());
        }
        i += 1;
    }
    p
}

fn is_read_only(p: &Parsed) -> bool {
    let verb = p.positionals.first().map(String::as_str).unwrap_or("");
    let sub = p.positionals.get(1).map(String::as_str).unwrap_or("");
    match verb {
        "get" | "describe" | "diff" | "logs" | "top" | "version" | "explain" | "api-resources"
        | "api-versions" | "cluster-info" | "events" => true,
        "rollout" => matches!(sub, "status" | "history"),
        "config" => matches!(sub, "get-contexts" | "current-context" | "view"),
        "auth" => sub == "can-i",
        _ => false,
    }
}

/// The resource type and object names a command targets.
/// Handles `kind/name` references and comma-separated types.
fn targets_of(p: &Parsed) -> (Option<String>, Vec<String>) {
    let pos = &p.positionals;
    let verb = pos.first().map(String::as_str).unwrap_or("");
    match verb {
        // `create <type> <name>`: the subcommand is the resource type.
        "create" => (pos.get(1).cloned(), pos.iter().skip(2).cloned().collect()),
        "auth" | "config" | "version" | "api-resources" | "api-versions" | "cluster-info" => (None, vec![]),
        _ => {
            let skip = if matches!(verb, "rollout" | "set") { 2 } else { 1 };
            let mut resource = None;
            let mut names = Vec::new();
            for (idx, r) in pos.iter().skip(skip).enumerate() {
                if let Some((kind, name)) = r.split_once('/') {
                    resource.get_or_insert_with(|| kind.to_string());
                    names.push(name.to_string());
                } else if idx == 0 && !matches!(verb, "logs" | "port-forward") {
                    resource = Some(r.clone());
                } else {
                    names.push(r.clone());
                }
            }
            (resource, names)
        }
    }
}

fn is_namespace_resource(r: &str) -> bool {
    r.split(',').any(|x| matches!(x, "ns" | "namespace" | "namespaces"))
}

fn timeout_for(p: &Parsed, kind_cmd: bool) -> Duration {
    if kind_cmd {
        return Duration::from_secs(600);
    }
    let verb = p.positionals.first().map(String::as_str).unwrap_or("");
    let sub = p.positionals.get(1).map(String::as_str).unwrap_or("");
    let (resource, _) = targets_of(p);
    if verb == "delete" && resource.as_deref().is_some_and(is_namespace_resource) {
        Duration::from_secs(120)
    } else if verb == "rollout" && sub == "status" {
        Duration::from_secs(70)
    } else {
        Duration::from_secs(60)
    }
}

/// Check a final argv against the policy.
pub fn check(argv: &[String], sel: &Selection, origin: Origin) -> Result<Approved, Rejection> {
    let program = argv.first().ok_or(Rejection::Empty)?;

    // kind create/delete cluster, start screen only.
    if program == "kind" {
        let ok = origin == Origin::StartScreen
            && argv.len() == 5
            && matches!(argv[1].as_str(), "create" | "delete")
            && argv[2] == "cluster"
            && argv[3] == "--name";
        if ok {
            let p = Parsed::default();
            return Ok(Approved {
                argv: argv.to_vec(),
                inserted: vec![],
                class: Class::Mutating,
                mode: ExecMode::OneShot { timeout: timeout_for(&p, true) },
                confirm: None,
            });
        }
        return Err(Rejection::NotKubectl(shell::join(argv)));
    }
    if program != "kubectl" {
        return Err(Rejection::NotKubectl(program.clone()));
    }

    let p = parse(&argv[1..]);

    for (name, _) in &p.flags {
        if FORBIDDEN_FLAGS.contains(&name.as_str()) {
            return Err(Rejection::ForbiddenFlag(name.clone()));
        }
    }

    let verb = p.positionals.first().cloned().ok_or(Rejection::MissingSubcommand)?;
    if !KNOWN_SUBCOMMANDS.contains(&verb.as_str()) {
        return Err(Rejection::UnknownSubcommand(verb));
    }
    if INTERACTIVE.contains(&verb.as_str()) {
        return Err(Rejection::Interactive(format!("kubectl {verb}")));
    }
    if p.has(&["-w", "--watch", "--watch-only"]) {
        return Err(Rejection::Interactive(format!("kubectl {verb} -w")));
    }
    if verb == "logs" && p.has(&["-f", "--follow"]) {
        return Err(Rejection::Interactive("kubectl logs -f".into()));
    }

    // Protected namespaces.
    if verb == "delete" {
        let (resource, names) = targets_of(&p);
        let ns_targets: Vec<String> = if resource.as_deref().is_some_and(is_namespace_resource) {
            names
        } else {
            vec![]
        };
        for n in ns_targets {
            if n == "default" || n.starts_with("kube-") {
                return Err(Rejection::ProtectedNamespace(n));
            }
        }
        if resource.as_deref().is_some_and(is_namespace_resource) && p.has(&["--all", "-A", "--all-namespaces"]) {
            return Err(Rejection::ProtectedNamespace("--all".into()));
        }
    }

    let mut out: Vec<String> = argv.to_vec();
    let mut inserted = Vec::new();

    // --context: must match, or is inserted right after `kubectl`.
    match p.value("--context") {
        Some(given) if given != sel.context => {
            return Err(Rejection::ContextMismatch { given: given.to_string(), selected: sel.context.clone() })
        }
        Some(_) => {}
        None => {
            out.splice(1..1, ["--context".to_string(), sel.context.clone()]);
            inserted.push(format!("--context {}", sel.context));
        }
    }

    // -n: only when no namespace-ish flag and the target is namespaced.
    let has_ns = p.has(&["-n", "--namespace", "-A", "--all-namespaces", "-f", "--filename", "-k", "--kustomize"]);
    let (resource, _) = targets_of(&p);
    let cluster_scoped = resource
        .as_deref()
        .is_some_and(|r| r.split(',').all(|x| CLUSTER_SCOPED.contains(&x)));
    if !has_ns && !cluster_scoped && !NO_NAMESPACE_VERBS.contains(&verb.as_str()) {
        let at = out.iter().position(|a| a == "--context").map(|i| i + 2).unwrap_or(1);
        out.splice(at..at, ["-n".to_string(), sel.namespace.clone()]);
        inserted.push(format!("-n {}", sel.namespace));
    }

    // rollout status always carries a timeout.
    let sub = p.positionals.get(1).map(String::as_str).unwrap_or("");
    if verb == "rollout" && sub == "status" && !p.has(&["--timeout"]) {
        out.push("--timeout=60s".into());
        inserted.push("--timeout=60s".into());
    }

    let class = if is_read_only(&p) { Class::ReadOnly } else { Class::Mutating };
    let mode = if verb == "port-forward" {
        ExecMode::Session
    } else {
        ExecMode::OneShot { timeout: timeout_for(&p, false) }
    };

    let confirm = if class == Class::Mutating && sel.remote {
        let broad = p.has(&["-l", "--selector", "--all", "-A", "--all-namespaces", "-f", "--filename", "-k", "--kustomize"]);
        let (_, names) = targets_of(&p);
        if broad || names.is_empty() {
            Some(sel.context.clone())
        } else {
            Some(names[0].clone())
        }
    } else {
        None
    };

    Ok(Approved { argv: out, inserted, class, mode, confirm })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn local() -> Selection {
        Selection { context: "kind-dev".into(), namespace: "demo".into(), remote: false }
    }
    fn remote() -> Selection {
        Selection { context: "nks-prod".into(), namespace: "app".into(), remote: true }
    }
    fn argv(s: &str) -> Vec<String> {
        shell::split(s).unwrap()
    }
    fn ok(s: &str, sel: &Selection) -> Approved {
        check(&argv(s), sel, Origin::CommandPanel).unwrap()
    }
    fn err(s: &str, sel: &Selection) -> Rejection {
        check(&argv(s), sel, Origin::CommandPanel).unwrap_err()
    }

    #[test]
    fn full_command_passes_unchanged() {
        let a = ok("kubectl --context kind-dev -n demo scale deployment/web --replicas=3", &local());
        assert!(!a.changed());
        assert_eq!(a.class, Class::Mutating);
        assert_eq!(a.confirm, None);
    }

    #[test]
    fn inserts_context_and_namespace() {
        let a = ok("kubectl get pods", &local());
        assert_eq!(a.display(), "kubectl --context kind-dev -n demo get pods");
        assert_eq!(a.inserted, vec!["--context kind-dev", "-n demo"]);
        assert_eq!(a.class, Class::ReadOnly);
    }

    #[test]
    fn no_namespace_for_cluster_scoped_or_files() {
        assert_eq!(ok("kubectl get nodes", &local()).display(), "kubectl --context kind-dev get nodes");
        assert_eq!(ok("kubectl create namespace x", &local()).display(), "kubectl --context kind-dev create namespace x");
        assert_eq!(ok("kubectl apply -f /tmp/a.yaml", &local()).display(), "kubectl --context kind-dev apply -f /tmp/a.yaml");
        assert_eq!(ok("kubectl get pods -A", &local()).display(), "kubectl --context kind-dev get pods -A");
        assert_eq!(ok("kubectl config get-contexts", &local()).display(), "kubectl --context kind-dev config get-contexts");
    }

    #[test]
    fn context_mismatch_blocked_in_any_form() {
        assert!(matches!(err("kubectl --context nks-prod delete pod a", &local()), Rejection::ContextMismatch { .. }));
        assert!(matches!(err("kubectl --context=nks-prod delete pod a", &local()), Rejection::ContextMismatch { .. }));
    }

    #[test]
    fn forbidden_flags() {
        for s in [
            "kubectl --kubeconfig /x get pods",
            "kubectl -s https://x get pods",
            "kubectl --server=https://x get pods",
            "kubectl --context kind-dev --cluster nks --user nks delete pod a",
            "kubectl --as admin get pods",
            "kubectl --kuberc /x get pods",
            "kubectl --token abc get pods",
        ] {
            assert!(matches!(err(s, &local()), Rejection::ForbiddenFlag(_)), "{s}");
        }
    }

    #[test]
    fn interactive_and_plugins() {
        for s in ["kubectl edit deploy web", "kubectl exec -it web -- sh", "kubectl proxy", "kubectl get pods -w", "kubectl logs web -f", "kubectl logs -f web"] {
            assert!(matches!(err(s, &local()), Rejection::Interactive(_)), "{s}");
        }
        assert!(matches!(err("kubectl foo bar", &local()), Rejection::UnknownSubcommand(_)));
        assert!(matches!(err("ls -la", &local()), Rejection::NotKubectl(_)));
    }

    #[test]
    fn protected_namespaces_all_spellings() {
        for s in [
            "kubectl delete ns default",
            "kubectl delete namespace kube-system",
            "kubectl delete namespaces a default",
            "kubectl delete ns/kube-public",
            "kubectl delete ns --all",
        ] {
            assert!(matches!(err(s, &local()), Rejection::ProtectedNamespace(_)), "{s}");
        }
        assert!(check(&argv("kubectl delete ns demo"), &local(), Origin::CommandPanel).is_ok());
    }

    #[test]
    fn remote_mutation_requires_typing_target() {
        assert_eq!(ok("kubectl delete deployment web", &remote()).confirm.as_deref(), Some("web"));
        assert_eq!(ok("kubectl scale deployment/web --replicas=0", &remote()).confirm.as_deref(), Some("web"));
        assert_eq!(ok("kubectl delete pods -l app=web", &remote()).confirm.as_deref(), Some("nks-prod"));
        assert_eq!(ok("kubectl apply -f /tmp/x.yaml", &remote()).confirm.as_deref(), Some("nks-prod"));
        assert_eq!(ok("kubectl label pod a x=y", &remote()).confirm.as_deref(), Some("a"));
        assert_eq!(ok("kubectl get pods", &remote()).confirm, None);
        assert_eq!(ok("kubectl delete deployment web", &local()).confirm, None);
    }

    #[test]
    fn modes_and_timeouts() {
        assert_eq!(ok("kubectl port-forward service/web 8080:80", &local()).mode, ExecMode::Session);
        assert_eq!(
            ok("kubectl delete ns demo", &local()).mode,
            ExecMode::OneShot { timeout: Duration::from_secs(120) }
        );
        let a = ok("kubectl rollout status deployment/web", &local());
        assert_eq!(a.mode, ExecMode::OneShot { timeout: Duration::from_secs(70) });
        assert!(a.argv.contains(&"--timeout=60s".to_string()));
        assert_eq!(ok("kubectl rollout history deployment/web", &local()).class, Class::ReadOnly);
    }

    #[test]
    fn kind_only_from_start_screen() {
        let a = argv("kind create cluster --name dev");
        assert!(check(&a, &local(), Origin::CommandPanel).is_err());
        let ok = check(&a, &local(), Origin::StartScreen).unwrap();
        assert_eq!(ok.mode, ExecMode::OneShot { timeout: Duration::from_secs(600) });
        assert!(check(&argv("kind delete cluster --name dev"), &local(), Origin::StartScreen).is_ok());
        assert!(check(&argv("kind load docker-image x"), &local(), Origin::StartScreen).is_err());
    }

    #[test]
    fn read_only_list() {
        for s in ["kubectl describe pod a", "kubectl logs a", "kubectl top pods", "kubectl auth can-i get pods", "kubectl config view", "kubectl diff -f /tmp/a.yaml"] {
            assert_eq!(ok(s, &remote()).class, Class::ReadOnly, "{s}");
        }
        for s in ["kubectl config use-context x", "kubectl annotate pod a x=y", "kubectl taint nodes n k=v:NoSchedule"] {
            assert_eq!(ok(s, &local()).class, Class::Mutating, "{s}");
        }
    }
}
