//! Ported from main/services/gemini-live/feature-flag.test.ts (implementation: `main/services/gemini-live/feature-flag.ts`)

use std::collections::HashMap;

/// Incident kill switch for Live.
pub const GEMINI_LIVE_FEATURE_FLAG: &str = "AIDEN_EXPERIMENTAL_GEMINI_LIVE";
/// Approved Live model.
pub const GEMINI_LIVE_MODEL: &str = "gemini-4-live";
/// Screen-sharing kill switch.
pub const GEMINI_LIVE_SCREEN_FLAG: &str = "AIDEN_EXPERIMENTAL_GEMINI_LIVE_SCREEN";

fn flag_value(environment: &HashMap<String, String>, key: &str) -> Option<bool> {
    let raw = environment.get(key)?;
    let value = raw.trim().to_lowercase();
    Some(value == "1" || value == "true")
}

/// Voice-only Aiden Live ships enabled with an explicit kill switch.
pub fn gemini_live_enabled(environment: &HashMap<String, String>) -> bool {
    flag_value(environment, GEMINI_LIVE_FEATURE_FLAG).unwrap_or(true)
}

/// Screen sharing ships enabled with its own kill switch and follows the Live gate.
pub fn gemini_live_screen_enabled(environment: &HashMap<String, String>) -> bool {
    if !gemini_live_enabled(environment) {
        return false;
    }
    flag_value(environment, GEMINI_LIVE_SCREEN_FLAG).unwrap_or(true)
}

/// The approved model when Live is enabled.
pub fn experimental_gemini_live_model(environment: &HashMap<String, String>) -> Option<&'static str> {
    if !gemini_live_enabled(environment) {
        return None;
    }
    Some(GEMINI_LIVE_MODEL)
}
