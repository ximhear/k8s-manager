//! YAML editor support: file locations, cleanup of fetched objects,
//! namespace filling and `kubectl diff` exit codes.

use serde::Deserialize;
use serde_yaml::{Mapping, Value};
use std::path::{Path, PathBuf};

/// Replace anything outside `[A-Za-z0-9._-]` with `_`.
pub fn sanitize(name: &str) -> String {
    let s: String = name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || "._-".contains(c) { c } else { '_' })
        .collect();
    if s.is_empty() || s == "." || s == ".." { "_".into() } else { s }
}

/// `<root>/manifests/<context>/<namespace>/<kind>-<name>.yaml`, absolute.
pub fn manifest_path(root: &Path, context: &str, namespace: &str, kind: &str, name: &str) -> PathBuf {
    root.join("manifests")
        .join(sanitize(context))
        .join(sanitize(namespace))
        .join(format!("{}-{}.yaml", sanitize(&kind.to_lowercase()), sanitize(name)))
}

const STRIP_METADATA: &[&str] = &[
    "managedFields",
    "resourceVersion",
    "uid",
    "creationTimestamp",
    "generation",
    "selfLink",
];
const LAST_APPLIED: &str = "kubectl.kubernetes.io/last-applied-configuration";

fn docs(yaml: &str) -> Result<Vec<Value>, serde_yaml::Error> {
    serde_yaml::Deserializer::from_str(yaml)
        .map(Value::deserialize)
        .filter(|d| !matches!(d, Ok(Value::Null)))
        .collect()
}

fn to_yaml(docs: &[Value]) -> Result<String, serde_yaml::Error> {
    let parts: Result<Vec<String>, _> = docs.iter().map(serde_yaml::to_string).collect();
    Ok(parts?.join("---\n"))
}

fn meta_mut(doc: &mut Value) -> Option<&mut Mapping> {
    doc.as_mapping_mut()?
        .get_mut("metadata")
        .and_then(Value::as_mapping_mut)
}

/// Remove server-managed fields from `kubectl get -o yaml` output so it can be
/// edited and applied cleanly.
pub fn strip_for_edit(yaml: &str) -> Result<String, serde_yaml::Error> {
    let mut ds = docs(yaml)?;
    for d in &mut ds {
        if let Some(m) = d.as_mapping_mut() {
            m.remove("status");
        }
        if let Some(meta) = meta_mut(d) {
            for k in STRIP_METADATA {
                meta.remove(*k);
            }
            let empty = if let Some(ann) = meta.get_mut("annotations").and_then(Value::as_mapping_mut) {
                ann.remove(LAST_APPLIED);
                ann.is_empty()
            } else {
                false
            };
            if empty {
                meta.remove("annotations");
            }
        }
    }
    to_yaml(&ds)
}

const CLUSTER_KINDS: &[&str] = &[
    "Namespace", "Node", "PersistentVolume", "StorageClass", "ClusterRole",
    "ClusterRoleBinding", "CustomResourceDefinition", "PriorityClass", "IngressClass",
    "APIService", "CertificateSigningRequest", "RuntimeClass", "CSIDriver", "CSINode",
    "MutatingWebhookConfiguration", "ValidatingWebhookConfiguration", "VolumeAttachment",
];

/// Fill `metadata.namespace` for namespaced objects that have none, so
/// `kubectl apply -f` without `-n` lands in the selected namespace.
pub fn ensure_namespace(yaml: &str, namespace: &str) -> Result<String, serde_yaml::Error> {
    let mut ds = docs(yaml)?;
    let mut changed = false;
    for d in &mut ds {
        let kind = d.get("kind").and_then(Value::as_str).unwrap_or("").to_string();
        if kind.is_empty() || CLUSTER_KINDS.contains(&kind.as_str()) {
            continue;
        }
        let Some(m) = d.as_mapping_mut() else { continue };
        let meta = m
            .entry(Value::from("metadata"))
            .or_insert_with(|| Value::Mapping(Mapping::new()));
        if let Some(meta) = meta.as_mapping_mut() {
            let has = meta.get("namespace").and_then(Value::as_str).is_some_and(|s| !s.is_empty());
            if !has {
                meta.insert(Value::from("namespace"), Value::from(namespace));
                changed = true;
            }
        }
    }
    if changed { to_yaml(&ds) } else { Ok(yaml.to_string()) }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffResult {
    NoChanges,
    Changes,
    Error,
}

/// `kubectl diff`: 0 = no differences, 1 = differences, >1 = error.
pub fn interpret_diff(exit_code: Option<i32>) -> DiffResult {
    match exit_code {
        Some(0) => DiffResult::NoChanges,
        Some(1) => DiffResult::Changes,
        _ => DiffResult::Error,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_are_sanitized_and_absolute() {
        let p = manifest_path(Path::new("/home/u/.k8s-manager"), "arn:aws:eks/x", "demo", "Deployment", "web");
        assert_eq!(p, PathBuf::from("/home/u/.k8s-manager/manifests/arn_aws_eks_x/demo/deployment-web.yaml"));
        assert_eq!(sanitize(".."), "_");
    }

    #[test]
    fn strips_server_fields() {
        let y = r#"
apiVersion: apps/v1
kind: Deployment
metadata:
  name: web
  namespace: demo
  uid: abc
  resourceVersion: "12"
  generation: 3
  creationTimestamp: "2026-01-01T00:00:00Z"
  managedFields: [{manager: kubectl}]
  annotations:
    kubectl.kubernetes.io/last-applied-configuration: "{}"
spec:
  replicas: 2
status:
  readyReplicas: 2
"#;
        let out = strip_for_edit(y).unwrap();
        let v: Value = serde_yaml::from_str(&out).unwrap();
        assert!(v.get("status").is_none());
        let meta = v.get("metadata").unwrap();
        for k in ["uid", "resourceVersion", "generation", "creationTimestamp", "managedFields", "annotations"] {
            assert!(meta.get(k).is_none(), "{k}");
        }
        assert_eq!(meta.get("name").unwrap().as_str(), Some("web"));
        assert_eq!(v["spec"]["replicas"].as_i64(), Some(2));
    }

    #[test]
    fn fills_missing_namespace_only() {
        let y = "apiVersion: apps/v1\nkind: Deployment\nmetadata:\n  name: web\n---\napiVersion: v1\nkind: Namespace\nmetadata:\n  name: x\n---\nkind: Service\nmetadata:\n  name: s\n  namespace: other\n";
        let out = ensure_namespace(y, "demo").unwrap();
        let ds = docs(&out).unwrap();
        assert_eq!(ds[0]["metadata"]["namespace"].as_str(), Some("demo"));
        assert!(ds[1]["metadata"].get("namespace").is_none());
        assert_eq!(ds[2]["metadata"]["namespace"].as_str(), Some("other"));
        let same = "kind: Service\nmetadata:\n  name: s\n  namespace: other\n";
        assert_eq!(ensure_namespace(same, "demo").unwrap(), same);
    }

    #[test]
    fn diff_codes() {
        assert_eq!(interpret_diff(Some(0)), DiffResult::NoChanges);
        assert_eq!(interpret_diff(Some(1)), DiffResult::Changes);
        assert_eq!(interpret_diff(Some(2)), DiffResult::Error);
        assert_eq!(interpret_diff(None), DiffResult::Error);
    }
}
