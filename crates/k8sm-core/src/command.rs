//! kubectl command model and builder.
//!
//! A command is an argv, never a string. The text a user sees is derived from
//! the argv with [`crate::shell::join`], and execution passes the argv to the
//! process directly, so what is shown is exactly what runs.

use crate::shell;
use serde::{Deserialize, Serialize};

/// The cluster and namespace a command is aimed at.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Target {
    pub context: String,
    pub namespace: String,
}

impl Target {
    pub fn new(context: impl Into<String>, namespace: impl Into<String>) -> Self {
        Self { context: context.into(), namespace: namespace.into() }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Command {
    pub argv: Vec<String>,
}

impl Command {
    pub fn from_argv<S: Into<String>>(argv: impl IntoIterator<Item = S>) -> Self {
        Self { argv: argv.into_iter().map(Into::into).collect() }
    }

    /// Full form: exactly what the app runs, with `--context` and `-n`.
    pub fn display(&self) -> String {
        shell::join(&self.argv)
    }

    /// Short form for learning: drops `--context X` and `-n X`/`--namespace X`.
    /// It runs against the terminal's current context and namespace.
    pub fn short_argv(&self) -> Vec<String> {
        let mut out = Vec::with_capacity(self.argv.len());
        let mut it = self.argv.iter().peekable();
        while let Some(a) = it.next() {
            match a.as_str() {
                "--context" | "-n" | "--namespace" => {
                    it.next();
                }
                s if s.starts_with("--context=") || s.starts_with("--namespace=") => {}
                _ => out.push(a.clone()),
            }
        }
        out
    }

    pub fn short_display(&self) -> String {
        shell::join(&self.short_argv())
    }
}

/// Resource kinds the MVP screens deal with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ResourceKind {
    Namespaces,
    Pods,
    Deployments,
    Services,
    Events,
}

impl ResourceKind {
    pub const ALL: [ResourceKind; 5] = [
        ResourceKind::Namespaces,
        ResourceKind::Pods,
        ResourceKind::Deployments,
        ResourceKind::Services,
        ResourceKind::Events,
    ];

    /// The resource name kubectl uses on the command line.
    pub fn kubectl_name(self) -> &'static str {
        match self {
            ResourceKind::Namespaces => "namespaces",
            ResourceKind::Pods => "pods",
            ResourceKind::Deployments => "deployments",
            ResourceKind::Services => "services",
            ResourceKind::Events => "events",
        }
    }

    /// Singular form used in `kind/name` references.
    pub fn singular(self) -> &'static str {
        match self {
            ResourceKind::Namespaces => "namespace",
            ResourceKind::Pods => "pod",
            ResourceKind::Deployments => "deployment",
            ResourceKind::Services => "service",
            ResourceKind::Events => "event",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ResourceKind::Namespaces => "Namespaces",
            ResourceKind::Pods => "Pods",
            ResourceKind::Deployments => "Deployments",
            ResourceKind::Services => "Services",
            ResourceKind::Events => "Events",
        }
    }

    pub fn namespaced(self) -> bool {
        !matches!(self, ResourceKind::Namespaces)
    }
}

fn base(t: &Target, namespaced: bool) -> Vec<String> {
    let mut v = vec!["kubectl".to_string(), "--context".into(), t.context.clone()];
    if namespaced {
        v.push("-n".into());
        v.push(t.namespace.clone());
    }
    v
}

fn cmd(mut v: Vec<String>, rest: &[&str]) -> Command {
    v.extend(rest.iter().map(|s| s.to_string()));
    Command { argv: v }
}

/// Builders for every command the GUI issues.
pub mod build {
    use super::*;

    /// Equivalent command for a list screen.
    pub fn list(t: &Target, kind: ResourceKind) -> Command {
        let mut c = cmd(base(t, kind.namespaced()), &["get", kind.kubectl_name()]);
        if kind == ResourceKind::Pods {
            c.argv.extend(["-o".into(), "wide".into()]);
        }
        c
    }

    pub fn describe(t: &Target, kind: ResourceKind, name: &str) -> Command {
        cmd(base(t, kind.namespaced()), &["describe", kind.singular(), name])
    }

    pub fn get_yaml(t: &Target, kind: ResourceKind, name: &str) -> Command {
        cmd(base(t, kind.namespaced()), &["get", kind.singular(), name, "-o", "yaml"])
    }

    /// Equivalent of what the log viewer streams.
    pub fn logs(t: &Target, pod: &str, container: Option<&str>, follow: bool, previous: bool) -> Command {
        let mut c = cmd(base(t, true), &["logs", pod]);
        if let Some(cn) = container {
            c.argv.extend(["-c".into(), cn.into()]);
        }
        if follow {
            c.argv.push("-f".into());
        }
        if previous {
            c.argv.push("--previous".into());
        }
        c
    }

    pub fn create_namespace(t: &Target, name: &str) -> Command {
        cmd(base(t, false), &["create", "namespace", name])
    }

    pub fn delete(t: &Target, kind: ResourceKind, name: &str) -> Command {
        cmd(base(t, kind.namespaced()), &["delete", kind.singular(), name])
    }

    pub fn create_deployment(t: &Target, name: &str, image: &str, replicas: u32, port: Option<u16>) -> Command {
        let mut c = cmd(base(t, true), &["create", "deployment", name]);
        c.argv.push(format!("--image={image}"));
        c.argv.push(format!("--replicas={replicas}"));
        if let Some(p) = port {
            c.argv.push(format!("--port={p}"));
        }
        c
    }

    pub fn scale(t: &Target, deployment: &str, replicas: u32) -> Command {
        let mut c = cmd(base(t, true), &["scale", &format!("deployment/{deployment}")]);
        c.argv.push(format!("--replicas={replicas}"));
        c
    }

    pub fn rollout_restart(t: &Target, deployment: &str) -> Command {
        cmd(base(t, true), &["rollout", "restart", &format!("deployment/{deployment}")])
    }

    pub fn rollout_status(t: &Target, deployment: &str) -> Command {
        cmd(base(t, true), &["rollout", "status", &format!("deployment/{deployment}"), "--timeout=60s"])
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum ServiceType {
        ClusterIP,
        NodePort,
        LoadBalancer,
    }

    impl ServiceType {
        pub fn as_str(self) -> &'static str {
            match self {
                ServiceType::ClusterIP => "ClusterIP",
                ServiceType::NodePort => "NodePort",
                ServiceType::LoadBalancer => "LoadBalancer",
            }
        }
    }

    pub fn expose(t: &Target, deployment: &str, port: u16, target_port: Option<u16>, ty: ServiceType) -> Command {
        let mut c = cmd(base(t, true), &["expose", &format!("deployment/{deployment}")]);
        c.argv.push(format!("--port={port}"));
        if let Some(tp) = target_port {
            c.argv.push(format!("--target-port={tp}"));
        }
        c.argv.push(format!("--type={}", ty.as_str()));
        c
    }

    pub fn port_forward(t: &Target, kind: ResourceKind, name: &str, local: u16, remote: u16) -> Command {
        cmd(
            base(t, true),
            &["port-forward", &format!("{}/{name}", kind.singular()), &format!("{local}:{remote}")],
        )
    }

    pub fn apply_file(t: &Target, path: &str) -> Command {
        cmd(base(t, false), &["apply", "-f", path])
    }

    pub fn diff_file(t: &Target, path: &str) -> Command {
        cmd(base(t, false), &["diff", "-f", path])
    }

    pub fn get_contexts() -> Command {
        Command::from_argv(["kubectl", "config", "get-contexts"])
    }

    pub fn use_context(name: &str) -> Command {
        Command::from_argv(["kubectl", "config", "use-context", name])
    }

    pub fn set_current_namespace(ns: &str) -> Command {
        Command::from_argv(["kubectl".to_string(), "config".into(), "set-context".into(), "--current".into(), format!("--namespace={ns}")])
    }

    pub fn kind_create(name: &str) -> Command {
        Command::from_argv(["kind", "create", "cluster", "--name", name])
    }

    pub fn kind_delete(name: &str) -> Command {
        Command::from_argv(["kind", "delete", "cluster", "--name", name])
    }
}

#[cfg(test)]
mod tests {
    use super::build::*;
    use super::*;

    fn t() -> Target {
        Target::new("kind-dev", "demo")
    }

    #[test]
    fn list_pods_full_and_short() {
        let c = list(&t(), ResourceKind::Pods);
        assert_eq!(c.display(), "kubectl --context kind-dev -n demo get pods -o wide");
        assert_eq!(c.short_display(), "kubectl get pods -o wide");
    }

    #[test]
    fn namespaces_are_not_namespaced() {
        assert_eq!(list(&t(), ResourceKind::Namespaces).display(), "kubectl --context kind-dev get namespaces");
        assert_eq!(create_namespace(&t(), "demo").display(), "kubectl --context kind-dev create namespace demo");
    }

    #[test]
    fn mutations() {
        assert_eq!(
            scale(&t(), "web", 3).display(),
            "kubectl --context kind-dev -n demo scale deployment/web --replicas=3"
        );
        assert_eq!(
            create_deployment(&t(), "web", "nginx:1.27", 2, Some(80)).display(),
            "kubectl --context kind-dev -n demo create deployment web --image=nginx:1.27 --replicas=2 --port=80"
        );
        assert_eq!(
            expose(&t(), "web", 80, None, ServiceType::ClusterIP).display(),
            "kubectl --context kind-dev -n demo expose deployment/web --port=80 --type=ClusterIP"
        );
        assert_eq!(
            port_forward(&t(), ResourceKind::Services, "web", 8080, 80).display(),
            "kubectl --context kind-dev -n demo port-forward service/web 8080:80"
        );
        assert_eq!(
            rollout_restart(&t(), "web").short_display(),
            "kubectl rollout restart deployment/web"
        );
    }

    #[test]
    fn paths_with_spaces_are_quoted() {
        let c = apply_file(&t(), "/Users/me/My Files/web.yaml");
        assert_eq!(c.display(), "kubectl --context kind-dev apply -f '/Users/me/My Files/web.yaml'");
        assert_eq!(crate::shell::split(&c.display()).unwrap(), c.argv);
    }
}
