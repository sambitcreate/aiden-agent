//! Simulator feature flag & kill switch.
//! Port of `main/services/devices/feature-flag.ts`.

use std::collections::HashMap;

pub const DEVICES_FEATURE_FLAG: &str = "AIDEN_EXPERIMENTAL_DEVICES";

/// The Simulator tab and device agent tools ship enabled on macOS.
/// Any explicit value other than `1` or `true` turns the feature off.
/// Non-macOS hosts are always off.
pub fn devices_enabled(environment: &HashMap<String, String>, platform: &str) -> bool {
    is_devices_enabled(platform, environment.get(DEVICES_FEATURE_FLAG).map(String::as_str))
}

/// Evaluates the simulator feature flag for `platform` and an optional explicit override.
pub fn is_devices_enabled(platform: &str, flag_override: Option<&str>) -> bool {
    if platform != "darwin" {
        return false;
    }
    let Some(raw) = flag_override else {
        return true;
    };
    let value = raw.trim().to_ascii_lowercase();
    value == "1" || value == "true"
}
