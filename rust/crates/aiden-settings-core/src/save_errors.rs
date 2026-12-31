//! Post-persistence settings effect failure markers and inline banner titles, ported from
//! `renderer/shared/settings-save-errors.ts` and `renderer/components/settings/settings-save-banner.tsx`.
//!
//! `SettingsService::apply` persists to disk before running side effects. When a side effect fails
//! the value is already on disk, so the UI must not roll it back or claim the change was not saved.

/// Prefix carried in `SettingsServiceError::PartialApply` messages so UI layers distinguish
/// "saved to disk, side effect failed" from an ordinary save failure.
pub const SETTINGS_EFFECTS_FAILURE_MARKER: &str = "AIDEN_SETTINGS_EFFECTS_FAILED:";

/// Banner title when persistence succeeded but a post-persist side effect failed.
pub const PARTIAL_APPLY_TITLE: &str = "Saved, but not fully applied";

/// Default banner title when a settings save itself failed.
pub const DEFAULT_SAVE_ERROR_TITLE: &str = "Changes could not be saved";

/// `errorMessage`: the authored failure line, then the error's own words when it has any.
#[must_use]
pub fn save_failure_message(error: &str, failure: &str) -> String {
    let detail = error.trim();
    if detail.is_empty() || detail == failure { failure.to_owned() } else { format!("{failure} {detail}") }
}

/// Wraps a post-persistence effect failure detail with [`SETTINGS_EFFECTS_FAILURE_MARKER`].
#[must_use]
pub fn settings_effects_failure_error(detail: &str) -> String {
    let trimmed = detail.trim();
    let detail = if trimmed.is_empty() { "Unknown error" } else { trimmed };
    format!("{SETTINGS_EFFECTS_FAILURE_MARKER} {detail}")
}

/// Returns the post-persistence effect failure detail, or `None` for an ordinary save failure.
#[must_use]
pub fn settings_effects_failure_detail(message: &str) -> Option<&str> {
    let marker_index = message.find(SETTINGS_EFFECTS_FAILURE_MARKER)?;
    let rest = message[marker_index + SETTINGS_EFFECTS_FAILURE_MARKER.len()..].trim();
    Some(if rest.is_empty() { "Unknown error" } else { rest })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_effect_failure_marker() {
        let wrapped = settings_effects_failure_error("  shortcut registration failed  ");
        assert_eq!(wrapped, "AIDEN_SETTINGS_EFFECTS_FAILED: shortcut registration failed");
        assert_eq!(settings_effects_failure_detail(&wrapped), Some("shortcut registration failed"));
        assert_eq!(
            settings_effects_failure_detail(&format!("Error invoking settings:set: {wrapped}")),
            Some("shortcut registration failed")
        );
    }

    #[test]
    fn blank_detail_falls_back_to_unknown_error() {
        assert_eq!(settings_effects_failure_error("   "), "AIDEN_SETTINGS_EFFECTS_FAILED: Unknown error");
        assert_eq!(settings_effects_failure_detail("AIDEN_SETTINGS_EFFECTS_FAILED:   "), Some("Unknown error"));
        assert_eq!(settings_effects_failure_detail("Disk full"), None);
    }
}
