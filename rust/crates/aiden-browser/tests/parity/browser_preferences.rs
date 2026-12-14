//! port-of: main/services/browser/preferences.test.ts

use aiden_browser::preferences::parse_browser_preferences;
use aiden_browser::types::{BrowserAgentAccess, BrowserAppearance, BrowserDefaults, BrowserLinkOpening};
use serde_json::json;

/// ts: one unreadable profile skips only itself
#[test]
fn one_unreadable_profile_skips_only_itself() {
    let parsed = parse_browser_preferences(&json!({
        "profiles": [
            { "id": "profile-work", "name": "Work" },
            { "id": "profile-long", "name": "x".repeat(49) },
            null,
            { "id": "profile-blank", "name": "   " },
            { "id": "profile-home", "name": " Home " },
        ],
        "defaults": { "profileId": "profile-home", "appearance": "dark" },
        "workspaceAccess": { "ws-1": "off" },
    }));

    let pairs: Vec<(&str, &str)> = parsed.profiles.iter().map(|p| (p.id.as_str(), p.name.as_str())).collect();
    assert_eq!(pairs, vec![("profile-work", "Work"), ("profile-home", "Home")]);
    assert_eq!(parsed.defaults.profile_id, "profile-home");
    assert_eq!(parsed.defaults.appearance, BrowserAppearance::Dark);
    assert_eq!(parsed.workspace_access.get("ws-1"), Some(&BrowserAgentAccess::Off));
}

/// ts: an invalid default field keeps its default and the valid fields survive
#[test]
fn an_invalid_default_field_keeps_its_default_and_the_valid_fields_survive() {
    let parsed = parse_browser_preferences(&json!({
        "profiles": [],
        "defaults": {
            "profileId": "profile-deleted",
            "zoom": 99,
            "viewport": { "mode": "responsive", "width": 100_000, "height": 720 },
            "appearance": "light",
            "recordingFps": 24,
            "autoShow": false,
            "linkOpening": "browser",
        },
        "workspaceAccess": { "ws-1": "allow", "ws-2": "off", "ws-3": "sometimes" },
    }));

    assert_eq!(
        parsed.defaults,
        BrowserDefaults {
            appearance: BrowserAppearance::Light,
            recording_fps: 24,
            auto_show: false,
            link_opening: BrowserLinkOpening::Browser,
            ..BrowserDefaults::default()
        }
    );
    let access: Vec<(&str, BrowserAgentAccess)> =
        parsed.workspace_access.iter().map(|(k, v)| (k.as_str(), *v)).collect();
    assert_eq!(access, vec![("ws-1", BrowserAgentAccess::Allow), ("ws-2", BrowserAgentAccess::Off)]);
}

/// ts: a legacy link target still migrates beside other saved defaults
#[test]
fn a_legacy_link_target_still_migrates_beside_other_saved_defaults() {
    let parsed = parse_browser_preferences(&json!({
        "defaults": { "linkTarget": "external", "zoom": 1.5, "agentAccess": "off" },
    }));

    assert_eq!(parsed.defaults.link_opening, BrowserLinkOpening::External);
    assert_eq!(parsed.defaults.zoom, 1.5);
    assert_eq!(parsed.defaults.agent_access, BrowserAgentAccess::Off);
    let serialized = serde_json::to_value(&parsed.defaults).unwrap();
    assert!(serialized.get("linkTarget").is_none());
}

/// ts: a non-object preference document yields the built-in defaults
#[test]
fn a_non_object_preference_document_yields_the_built_in_defaults() {
    for saved in [json!(null), json!([]), json!("state"), json!(7)] {
        let parsed = parse_browser_preferences(&saved);
        assert!(parsed.profiles.is_empty());
        assert_eq!(parsed.defaults, BrowserDefaults::default());
        assert!(parsed.workspace_access.is_empty());
    }
}
