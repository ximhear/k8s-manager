//! k8sm-core: GPUI-free logic for k8s-manager.
//!
//! Everything that decides *what command runs* lives here so it can be unit
//! tested without a window or a cluster: shell quoting, the kubectl command
//! builder, the execution policy, the process runner, history, manifest
//! handling and the application state machine.

pub mod app_state;
pub mod command;
pub mod history;
pub mod locality;
pub mod manifest;
pub mod policy;
pub mod runner;
pub mod shell;
pub mod topology;
