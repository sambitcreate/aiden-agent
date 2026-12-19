//! Headless Create Images.
//!
//! Port of `renderer/shared/images/`, `main/services/create-images/` and
//! `main/handlers/create-images/`. A run sends paid requests only after the user approved exactly
//! those requests; a restart never resubmits anything.

#![forbid(unsafe_code)]

pub mod assets;
pub mod consent_core;
pub mod gallery_core;
pub mod handlers;
pub mod image_export;
pub mod image_port;
pub mod ipc_types;
pub mod parse;
pub mod port;
pub mod port_wiring;
pub mod ports;
pub mod quit_confirm;
pub mod run_coordinator;
pub mod run_executor;
pub mod run_ledger;
pub mod run_types;
pub mod runtime;
pub mod scheduler_core;
pub mod schema;
pub mod templates;
pub mod workflow_schema;
pub mod workflow_store;
