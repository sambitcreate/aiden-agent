//! port-of: renderer/components/settings/skills-settings.test.tsx
//!
//! The Settings → Skills page's cases run in `aiden-feature-settings`; this is the file's case about
//! what saving the switch sets off.

use aiden_core::Platform;
use aiden_json::{Value, json};
use aiden_settings_core::effects::{SettingsEffect, settings_application_effects};
use aiden_settings_core::patch::parse_settings_patch;

fn effects(patch: &Value) -> Vec<&'static str> {
    let parsed = parse_settings_patch(Some(patch), Platform::MacOs).expect("a valid patch");
    settings_application_effects(&parsed).into_iter().map(SettingsEffect::name).collect()
}

/// ts: the settings boundary revokes cached skill authority before publishing the saved state, leaving running replies alone
#[test]
fn the_settings_boundary_revokes_cached_skill_authority_before_publishing_the_saved_state() {
    for enabled in [false, true] {
        assert_eq!(
            effects(&json!({ "skillsEnabled": enabled })),
            ["invalidateSkills", "revokeBotSkills", "refreshCommands", "publishControls"],
        );
    }
    assert_eq!(effects(&json!({ "memoryEnabled": false })), ["publishControls"]);
    // Turning a feature off stops the work it owns; turning it on starts nothing.
    let owned = |on: bool| json!({ "cacheWarmingEnabled": on, "computerUseAlwaysAllow": on, "aidenLiveEnabled": on });
    assert_eq!(
        effects(&owned(false)),
        ["stopCacheWarmers", "revokeComputerUseGrants", "stopLiveSessions", "publishControls"]
    );
    assert_eq!(effects(&owned(true)), ["publishControls"]);
}
