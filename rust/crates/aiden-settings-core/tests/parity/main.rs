//! Ported TS tests: one module per TS file (`mod <ts_stem_snake>;`), each starting with
//! `//! port-of: <ts path>` and `/// ts: <exact title>` above each test.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests fail loudly on unexpected values")]

mod onboarding;
mod onboarding_state;
mod onboarding_state_core;
mod settings_application_effects_core;
mod settings_patch;
mod settings_section;
mod skills_settings;
