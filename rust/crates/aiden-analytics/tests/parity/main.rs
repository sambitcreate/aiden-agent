//! Parity tests ported 1:1 from the TypeScript suites (`/// ts:` titles; see rust/parity).

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test helpers fail loudly on malformed fixtures")]

mod analytics_build_config;
mod analytics_consent;
mod analytics_core;
mod analytics_docs;
mod analytics_handlers;
mod analytics_service;
mod diagnostic_health;
mod diagnostic_journal;
mod diagnostic_support;
mod diagnostics_contract;
mod renderer_diagnostic_rate;
mod renderer_diagnostic_report;
