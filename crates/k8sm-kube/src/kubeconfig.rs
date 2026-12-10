//! Reading kubeconfig: contexts, servers and the terminal's current target.

use k8sm_core::app_state::ContextInfo;
use k8sm_core::locality::is_local;
use kube::config::Kubeconfig;
use std::path::PathBuf;

/// The kubeconfig file kubectl would read: first entry of `KUBECONFIG`, else
/// `~/.kube/config`.
pub fn resolve_kubeconfig_path() -> Option<PathBuf> {
    if let Ok(v) = std::env::var("KUBECONFIG") {
        if let Some(first) = std::env::split_paths(&v).find(|p| !p.as_os_str().is_empty()) {
            return Some(first);
        }
    }
    dirs::home_dir().map(|h| h.join(".kube").join("config"))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KubeconfigInfo {
    pub contexts: Vec<ContextInfo>,
    /// (current-context, its namespace or "default").
    pub terminal: Option<(String, String)>,
}

pub fn info_from(kc: &Kubeconfig) -> KubeconfigInfo {
    let contexts = kc
        .contexts
        .iter()
        .map(|nc| {
            let ctx = nc.context.as_ref();
            let server = ctx
                .and_then(|c| kc.clusters.iter().find(|cl| cl.name == c.cluster))
                .and_then(|cl| cl.cluster.as_ref())
                .and_then(|c| c.server.clone())
                .unwrap_or_default();
            ContextInfo {
                local: is_local(&nc.name, &server),
                name: nc.name.clone(),
                server,
                default_namespace: ctx.and_then(|c| c.namespace.clone()),
            }
        })
        .collect::<Vec<_>>();
    let terminal = kc.current_context.as_ref().map(|cur| {
        let ns = contexts
            .iter()
            .find(|c| &c.name == cur)
            .and_then(|c| c.default_namespace.clone())
            .unwrap_or_else(|| "default".into());
        (cur.clone(), ns)
    });
    KubeconfigInfo { contexts, terminal }
}

pub fn load_kubeconfig(path: &std::path::Path) -> Result<(Kubeconfig, KubeconfigInfo), String> {
    let kc = Kubeconfig::read_from(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let info = info_from(&kc);
    Ok((kc, info))
}

#[cfg(test)]
mod tests {
    use super::*;

    const KC: &str = r#"
apiVersion: v1
kind: Config
current-context: kind-dev
clusters:
- name: kind-dev
  cluster: {server: "https://127.0.0.1:43211"}
- name: nks
  cluster: {server: "https://abc.kr.vnks.ntruss.com"}
contexts:
- name: kind-dev
  context: {cluster: kind-dev, user: kind-dev}
- name: nks-prod
  context: {cluster: nks, user: nks, namespace: app}
users:
- name: kind-dev
  user: {}
- name: nks
  user: {}
"#;

    #[test]
    fn reads_contexts_and_terminal() {
        let dir = std::env::temp_dir().join(format!("k8sm-kc-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("config");
        std::fs::write(&p, KC).unwrap();
        let (_, info) = load_kubeconfig(&p).unwrap();
        assert_eq!(info.terminal, Some(("kind-dev".into(), "default".into())));
        assert_eq!(info.contexts.len(), 2);
        assert!(info.contexts[0].local);
        assert!(!info.contexts[1].local);
        assert_eq!(info.contexts[1].default_namespace.as_deref(), Some("app"));
        std::fs::remove_dir_all(dir).ok();
    }
}
