//! Browser preferences validation and persistence parsing (`main/services/browser/preferences.ts`
//! + `main/services/browser/core.ts` helpers).

use std::collections::BTreeMap;

use serde_json::Value;

use crate::types::{
    BrowserAgentAccess, BrowserAppearance, BrowserDefaults, BrowserLinkOpening, BrowserProfile, BrowserProfileKind,
    BrowserViewport, BrowserViewportMode, built_in_browser_profiles,
};

/// `BROWSER_MAX_TABS`.
pub const BROWSER_MAX_TABS: usize = 24;

/// `BROWSER_MAX_RESULT_BYTES`.
pub const BROWSER_MAX_RESULT_BYTES: usize = 256_000;

/// Parsed browser preferences (`browser/state.json`).
#[derive(Debug, Clone, PartialEq)]
pub struct BrowserPreferences {
    /// Saved persistent profiles, in addition to the built-in ones.
    pub profiles: Vec<BrowserProfile>,
    /// Merged default settings.
    pub defaults: BrowserDefaults,
    /// Per-workspace browser agent access overrides.
    pub workspace_access: BTreeMap<String, BrowserAgentAccess>,
}

/// Validates and trims a browser profile name (`browserProfileName`).
pub fn browser_profile_name(value: &Value) -> Result<String, String> {
    let Some(s) = value.as_str() else {
        return Err("Invalid profile name.".to_owned());
    };
    if s.chars().count() > 48 {
        return Err("Invalid profile name.".to_owned());
    }
    let name = s.trim();
    if name.is_empty() {
        return Err("Enter a profile name.".to_owned());
    }
    Ok(name.to_owned())
}

fn browser_bounded_number(value: &Value, min: f64, max: f64, label: &str) -> Result<f64, String> {
    let Some(n) = value.as_f64() else {
        return Err(format!("{label} must be between {min} and {max}."));
    };
    if !n.is_finite() || n < min || n > max {
        return Err(format!("{label} must be between {min} and {max}."));
    }
    Ok(n)
}

/// Validates a serialized viewport object (`validBrowserViewport` in `preferences.ts`).
pub fn valid_browser_viewport_value(value: &Value) -> Result<BrowserViewport, String> {
    let Some(obj) = value.as_object() else {
        return Err("Invalid browser viewport mode.".to_owned());
    };
    let mode = match obj.get("mode").and_then(Value::as_str) {
        Some("fill") => BrowserViewportMode::Fill,
        Some("responsive") => BrowserViewportMode::Responsive,
        _ => return Err("Invalid browser viewport mode.".to_owned()),
    };
    let width_val = obj.get("width").unwrap_or(&Value::Null);
    let height_val = obj.get("height").unwrap_or(&Value::Null);
    let width = browser_bounded_number(width_val, 240.0, 3_840.0, "Viewport width")?.round() as u32;
    let height = browser_bounded_number(height_val, 240.0, 3_840.0, "Viewport height")?.round() as u32;
    if u64::from(width) * u64::from(height) > 8_294_400 {
        return Err("Browser viewport is too large.".to_owned());
    }
    let device_name = obj.get("deviceName").and_then(Value::as_str).map(|s| s.chars().take(100).collect::<String>());
    let ratio_locked = obj.get("ratioLocked").and_then(Value::as_bool);
    Ok(BrowserViewport { mode, width, height, device_name, ratio_locked })
}

fn parse_link_opening(value: &Value) -> Option<BrowserLinkOpening> {
    match value.as_str()? {
        "ask" => Some(BrowserLinkOpening::Ask),
        "browser" => Some(BrowserLinkOpening::Browser),
        "external" => Some(BrowserLinkOpening::External),
        _ => None,
    }
}

/// Reads the saved link preference, migrating legacy `linkTarget` (`savedLinkOpening`).
pub fn saved_link_opening(saved: &serde_json::Map<String, Value>) -> BrowserLinkOpening {
    if let Some(opening) = saved.get("linkOpening").and_then(parse_link_opening) {
        return opening;
    }
    if saved.get("linkTarget").and_then(Value::as_str) == Some("external") {
        BrowserLinkOpening::External
    } else {
        BrowserLinkOpening::Ask
    }
}

fn is_valid_profile_id(id: &str) -> bool {
    let Some(rest) = id.strip_prefix("profile-") else {
        return false;
    };
    !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// Merges a single field over `base`, returning an error when invalid (`validBrowserDefaults`).
pub fn merge_browser_default_field<F>(
    base: &BrowserDefaults,
    field: &str,
    value: &Value,
    assert_profile: F,
) -> Result<BrowserDefaults, String>
where
    F: Fn(&str) -> Result<(), String>,
{
    let mut result = base.clone();
    match field {
        "profileId" => {
            let Some(id) = value.as_str() else {
                return Err("This browser profile no longer exists.".to_owned());
            };
            result.profile_id = id.to_owned();
        }
        "appearance" => {
            result.appearance = match value.as_str() {
                Some("system") => BrowserAppearance::System,
                Some("light") => BrowserAppearance::Light,
                Some("dark") => BrowserAppearance::Dark,
                _ => return Err("Invalid browser appearance.".to_owned()),
            };
        }
        "linkOpening" => {
            result.link_opening =
                parse_link_opening(value).ok_or_else(|| "Invalid link opening preference.".to_owned())?;
        }
        "agentAccess" => {
            result.agent_access = match value.as_str() {
                Some("off") => BrowserAgentAccess::Off,
                Some("allow") => BrowserAgentAccess::Allow,
                _ => return Err("Invalid browser agent access.".to_owned()),
            };
        }
        "autoShow" => {
            result.auto_show = value.as_bool().ok_or_else(|| "Invalid browser automatic visibility.".to_owned())?;
        }
        "zoom" => {
            result.zoom = browser_bounded_number(value, 0.25, 5.0, "Zoom")?;
        }
        "recordingFps" => {
            result.recording_fps = browser_bounded_number(value, 1.0, 60.0, "Recording frame rate")?.round() as u32;
        }
        "viewport" => {
            result.viewport = valid_browser_viewport_value(value)?;
        }
        _ => {}
    }
    assert_profile(&result.profile_id)?;
    Ok(result)
}

/// Parse `browser/state.json` fault-tolerantly (`parseBrowserPreferences`).
pub fn parse_browser_preferences(saved: &Value) -> BrowserPreferences {
    let mut preferences = BrowserPreferences {
        profiles: Vec::new(),
        defaults: BrowserDefaults::default(),
        workspace_access: BTreeMap::new(),
    };
    let Some(record) = saved.as_object() else {
        return preferences;
    };
    if let Some(profiles) = record.get("profiles").and_then(Value::as_array) {
        for profile in profiles.iter().take(24) {
            let Some(obj) = profile.as_object() else {
                continue;
            };
            let Some(id) = obj.get("id").and_then(Value::as_str) else {
                continue;
            };
            if !is_valid_profile_id(id) {
                continue;
            }
            let Some(raw_name) = obj.get("name") else {
                continue;
            };
            if let Ok(name) = browser_profile_name(raw_name) {
                preferences.profiles.push(BrowserProfile {
                    id: id.to_owned(),
                    name,
                    kind: BrowserProfileKind::Persistent,
                });
            }
        }
    }
    if let Some(defaults) = record.get("defaults").and_then(Value::as_object) {
        let mut known_ids: Vec<String> = built_in_browser_profiles().into_iter().map(|p| p.id).collect();
        known_ids.extend(preferences.profiles.iter().map(|p| p.id.clone()));
        let assert_profile = |profile_id: &str| {
            if known_ids.iter().any(|id| id == profile_id) {
                Ok(())
            } else {
                Err("This browser profile no longer exists.".to_owned())
            }
        };
        for (field, value) in defaults {
            if field == "linkTarget" || field == "linkOpening" {
                continue;
            }
            if let Ok(next) = merge_browser_default_field(&preferences.defaults, field, value, assert_profile) {
                preferences.defaults = next;
            }
        }
        let migrated_link = saved_link_opening(defaults);
        let link_val = Value::String(
            match migrated_link {
                BrowserLinkOpening::Ask => "ask",
                BrowserLinkOpening::Browser => "browser",
                BrowserLinkOpening::External => "external",
            }
            .to_owned(),
        );
        if let Ok(next) = merge_browser_default_field(&preferences.defaults, "linkOpening", &link_val, assert_profile) {
            preferences.defaults = next;
        }
    }
    if let Some(access_map) = record.get("workspaceAccess").and_then(Value::as_object) {
        for (id, access) in access_map.iter().take(1_000) {
            if !id.is_empty() && id.chars().count() <= 200 {
                match access.as_str() {
                    Some("allow") => {
                        preferences.workspace_access.insert(id.clone(), BrowserAgentAccess::Allow);
                    }
                    Some("off") => {
                        preferences.workspace_access.insert(id.clone(), BrowserAgentAccess::Off);
                    }
                    _ => {}
                }
            }
        }
    }
    preferences
}

/// URL equality using canonical WHATWG parsing (`sameBrowserPage`).
pub fn same_browser_page(a: &str, b: &str) -> bool {
    let Ok(ua) = url::Url::parse(a) else {
        return false;
    };
    let Ok(ub) = url::Url::parse(b) else {
        return false;
    };
    ua.as_str() == ub.as_str()
}
