//! Building a client and making a request must report errors, not panic.
//! (Regression: without a rustls crypto provider the request panicked inside
//! the task and the list stayed on "불러오는 중" forever.)

use kube::config::Kubeconfig;

const KC: &str = r#"
apiVersion: v1
kind: Config
current-context: kind-dev
clusters:
- name: kind-dev
  cluster: {server: "https://127.0.0.1:1"}
contexts:
- name: kind-dev
  context: {cluster: kind-dev, user: kind-dev}
users:
- name: kind-dev
  user: {token: abc}
"#;

#[tokio::test]
async fn unreachable_server_is_an_error_not_a_panic() {
    for v in ["HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy"] {
        // SAFETY: set before any other thread in this test binary reads env.
        std::env::remove_var(v);
    }
    let kc = Kubeconfig::from_yaml(KC).unwrap();
    let client = k8sm_kube::watch::client_for(&kc, "kind-dev").await.expect("client builds");
    let handle = tokio::spawn(k8sm_kube::watch::list_namespaces(client));
    let res = handle.await.expect("request must not panic");
    assert!(res.is_err());
}
