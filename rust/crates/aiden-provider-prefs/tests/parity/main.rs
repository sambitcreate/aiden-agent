//! Ported TS tests: one module per TS file (`mod <ts_stem_snake>;`), each starting with
//! `//! port-of: <ts path>` and `/// ts: <exact title>` above each test.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test helpers fail loudly on malformed fixtures")]

mod agent_slider_view;
mod anthropic_thinking;
mod codex_thinking;
mod google_provider_migration;
mod google_thinking;
mod model_display;
mod model_picker_data;
mod model_preferences;
mod model_preferences_lib;
mod pi_provider_display;
mod provider_catalog_revalidation;
mod provider_thinking;
mod use_model_selection;
