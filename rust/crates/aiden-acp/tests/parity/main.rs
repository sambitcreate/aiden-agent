#![allow(clippy::unwrap_used, clippy::expect_used, clippy::let_underscore_must_use, clippy::type_complexity)]

mod acp_harness;
mod activity;
mod antigravity_auth;
mod antigravity_definition;
mod antigravity_service;
mod bridge_disconnect;
mod client_files;
mod crash_cause;
mod decision_table_acp;
mod generation_host;
mod heap_meter;
mod infrastructure;
mod installer;
mod launcher;
mod permissions;
mod prompt;
mod provider;
mod runtime;
mod scratch_directory;
pub mod support;

#[global_allocator]
static ALLOC: heap_meter::CountingAlloc = heap_meter::CountingAlloc;
