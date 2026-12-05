//! Rust-only: what the Rust `SettingsService` writes is what Electron loads.
//!
//! 1. A fixed sequence of service calls over an Electron-shaped profile (with keys this build
//!    does not know) must produce exactly `rust/parity/fixtures/settings/rust-written-settings.json`.
//! 2. `rust/tools/ts-fixtures/settings/settings-roundtrip.mjs` loads that document through the TS
//!    `createPortableConfigStores` settings store; what TS loaded must equal what Rust wrote, so no
//!    key is dropped or rewritten on the way back to Electron.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests fail loudly on unexpected values")]

mod support;

use std::sync::Arc;

use aiden_json::{Value, json};
use aiden_settings_core::onboarding::OnboardingReadiness;
use aiden_settings_service::{NoEffects, OnboardingService, ProfileService};
use aiden_theme::{AppearanceConfig, AppearanceMode, BusySend, PresetId, Scheme, WorkDetails, preset_variant};

const RUST_WRITTEN: &str = "rust/parity/fixtures/settings/rust-written-settings.json";
const ROUNDTRIP: &str = "rust/parity/fixtures/settings/settings-roundtrip.json";

fn rust_written() -> Value {
    let profile = support::Profile::new();
    profile.write_settings(json!({
        "settings": {
            "telegramEnabled": true,
            "futureRustKey": { "nested": [1, "two", null] },
            "lastModel": "old-model",
            "lastThinkingLevel": "high"
        }
    }));
    let stores = profile.stores();
    let service =
        aiden_settings_service::SettingsService::new(stores.clone(), aiden_core::Platform::MacOs, Arc::new(NoEffects));
    service
        .set(&json!({
            "lastProviderId": "openai",
            "lastModel": "gpt-5",
            "approvalMode": "ask",
            "approvalChangesSeen": true,
            "exaEnabled": false,
            "chatTitleProviderId": "automatic"
        }))
        .unwrap();
    let appearance = AppearanceConfig {
        mode: AppearanceMode::Dark,
        dark: preset_variant(PresetId::Moss, Scheme::Dark),
        busy_send_behavior: BusySend::Steer,
        work_details: WorkDetails::Detailed,
        show_composer_context_usage: false,
        ..AppearanceConfig::default()
    };
    service.set_appearance(&appearance).unwrap();
    ProfileService::new(stores.clone()).set_name("Ada Lovelace").unwrap();
    OnboardingService::new(stores)
        .complete(&OnboardingReadiness {
            profile_ready: true,
            provider_ready: true,
            selected_provider_id: Some("openai".into()),
        })
        .unwrap();
    profile.read_settings()
}

fn fixture(rel: &str) -> Option<Value> {
    let path = aiden_testkit::repo_path(rel);
    let text = std::fs::read_to_string(path).ok()?;
    Some(aiden_json::parse(&text).unwrap())
}

#[test]
fn rust_writes_the_committed_document() {
    let actual = rust_written();
    let expected = fixture(RUST_WRITTEN).expect("committed fixture").get("document").cloned().unwrap();
    assert_eq!(actual, expected, "Rust now writes:\n{}", aiden_json::to_string_pretty(&actual));
    // Unknown keys and the dropped level survive as Electron expects.
    let settings = actual.get("settings").unwrap();
    assert_eq!(settings.get("futureRustKey"), Some(&json!({ "nested": [1, "two", null] })));
    assert_eq!(settings.get("telegramEnabled"), Some(&json!(true)));
    assert_eq!(settings.get("lastThinkingLevel"), None, "a new model without a level clears it");
}

#[test]
fn the_ts_loader_accepts_the_rust_written_document() {
    let roundtrip = fixture(ROUNDTRIP).expect("generated fixture");
    let written = fixture(RUST_WRITTEN).unwrap().get("document").cloned().unwrap();
    assert_eq!(roundtrip.get("input"), Some(&written), "the TS fixture is stale; regenerate it");
    assert_eq!(roundtrip.get("tsLoaded"), Some(&written), "Electron's loader changed what Rust wrote");
}
