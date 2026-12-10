//! Decide whether a kubeconfig context points at a local practice cluster.

/// A context is local only when it looks like kind *and* its API server is on
/// the loopback interface. Anything else is treated as remote.
pub fn is_local(context_name: &str, server_url: &str) -> bool {
    context_name.starts_with("kind-") && matches!(host_of(server_url), Some("127.0.0.1" | "localhost"))
}

fn host_of(url: &str) -> Option<&str> {
    let rest = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    let authority = rest.split(['/', '?', '#']).next()?;
    let authority = authority.rsplit_once('@').map(|(_, a)| a).unwrap_or(authority);
    if authority.starts_with('[') {
        return authority.split(']').next().map(|h| &h[1..]);
    }
    Some(authority.split(':').next().unwrap_or(authority))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kind_on_loopback_is_local() {
        assert!(is_local("kind-dev", "https://127.0.0.1:52345"));
        assert!(is_local("kind-dev", "https://localhost:6443"));
    }

    #[test]
    fn everything_else_is_remote() {
        assert!(!is_local("kind-dev", "https://10.0.0.5:6443"));
        assert!(!is_local("nks-prod", "https://127.0.0.1:6443"));
        assert!(!is_local("kind-dev", "https://127.0.0.1.evil.example:6443"));
        assert!(!is_local("docker-desktop", "https://kubernetes.docker.internal:6443"));
    }
}
