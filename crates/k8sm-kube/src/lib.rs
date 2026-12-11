//! k8sm-kube: the read path. Loads kubeconfig contexts, watches resources with
//! kube-rs and formats rows the way `kubectl get` prints them.

pub mod duration;
pub mod kubeconfig;
pub mod printers;
pub mod topology;
pub mod watch;

pub use kubeconfig::{KubeconfigInfo, load_kubeconfig, resolve_kubeconfig_path};
