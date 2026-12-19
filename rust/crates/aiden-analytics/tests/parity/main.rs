//! Parity tests ported 1:1 from the TypeScript suites (`/// ts:` titles; see rust/parity).

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test helpers fail loudly on malformed fixtures")]

/// The analytics report seam is process-global; tests that install a reporter take it one at a
/// time so two files running in parallel cannot report into each other's sender.
pub(crate) static SEAM: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Serialize use of [`SEAM`].
pub(crate) fn lock_seam() -> std::sync::MutexGuard<'static, ()> {
    match SEAM.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

mod analytics_build_config;
mod analytics_client;
mod analytics_consent;
mod analytics_core;
mod analytics_crash;
mod analytics_crash_reporting;
mod analytics_docs;
mod analytics_feature_reports;
mod analytics_handlers;
mod analytics_sanitize;
mod analytics_service;
mod dev_log;
mod diagnostic_health;
mod diagnostic_journal;
mod diagnostic_support;
mod diagnostics_contract;
mod renderer_diagnostic_rate;
mod renderer_diagnostic_report;
mod subagent_runtime_diagnostics;
