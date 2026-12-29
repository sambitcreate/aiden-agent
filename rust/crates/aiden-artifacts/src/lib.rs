#![forbid(unsafe_code)]
//! Workspace artifacts: persistent Aiden UI pages a workspace owns (`renderer/shared/workspace-artifacts.ts`,
//! `main/services/workspace-artifacts/*`, `main/handlers/workspace-artifacts.ts`,
//! `renderer/lib/workspace-artifacts-view.ts`, `main/services/markup-edits.ts`,
//! `main/services/check-report.ts`).

pub mod argv_runner;
pub mod check;
pub mod check_report;
pub mod data_shape;
mod declaration;
pub mod file_policy;
pub mod handlers;
pub mod markup_edits;
pub mod runner;
pub mod skill;
pub mod slots;
pub mod store;
pub mod template;
pub mod tool;
pub mod transfer;
pub mod types;
pub mod view;
