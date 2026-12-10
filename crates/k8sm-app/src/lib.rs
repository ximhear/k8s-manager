//! k8sm-app: the GPUI window. `view` renders [`k8sm_core::app_state::AppState`]
//! and turns clicks into events; `backend` performs the effects (watchers,
//! kubectl processes, sessions, history) on a tokio runtime.

pub mod backend;
pub mod env;
pub mod view;
