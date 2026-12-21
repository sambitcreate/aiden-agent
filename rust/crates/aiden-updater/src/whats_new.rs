//! Bundled local release highlights and post-upgrade *What's New* eligibility rules (`W3-3`).
//!
//! Zero network traffic: every highlight is compiled into the binary and read locally. Showing the
//! modal is gated by `lastSeenWhatsNewVersion` in `<userData>/rust-ui-state.json`, skipped during
//! first-run onboarding and on dev/prerelease versions.

/// Local UI state key persisted in `<userData>/rust-ui-state.json`.
pub const LAST_SEEN_WHATS_NEW_VERSION_KEY: &str = "lastSeenWhatsNewVersion";

/// Local bundled release highlights for one release version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WhatsNewNotes {
    pub version: &'static str,
    pub title: &'static str,
    pub summary: &'static str,
    pub highlights: &'static [&'static str],
}

/// Compile-time local release highlights (zero HTTP requests).
pub const BUNDLED_WHATS_NEW: &[WhatsNewNotes] = &[
    WhatsNewNotes {
        version: "0.72.0",
        title: "What’s new in Aiden 0.72.0",
        summary: "Faster streaming, smoother native chrome, and clearer in-app update progress.",
        highlights: &[
            "Persistent update progress toast that collapses into a live titlebar pill while downloading.",
            "Isolated sidebar and header rendering regions keep typing and streaming steady at 60 fps.",
            "Virtualised long transcripts and cached markdown parsing reduce per-frame work.",
            "Bundled post-upgrade highlights with zero extra background network requests.",
        ],
    },
    WhatsNewNotes {
        version: "0.1.0",
        title: "What’s new in Aiden 0.1.0",
        summary: "Native Rune desktop preview with local release highlights and live update progress.",
        highlights: &[
            "Persistent update progress toast that collapses into a live titlebar pill while downloading.",
            "Isolated sidebar and header rendering regions keep typing and streaming steady.",
            "Bundled local release notes shown once after a non-prerelease upgrade.",
        ],
    },
];

/// Parses a strict stable `major.minor.patch` version (no prerelease `-...`, no build metadata
/// `+...`, and not the `0.0.0` dev sentinel).
pub fn parse_stable_semver(version: &str) -> Option<(u64, u64, u64)> {
    let trimmed = version.trim().strip_prefix('v').unwrap_or(version.trim());
    if trimmed.is_empty() || trimmed.contains('-') || trimmed.contains('+') {
        return None;
    }
    let mut parts = trimmed.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch = parts.next()?.parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    if major == 0 && minor == 0 && patch == 0 {
        return None;
    }
    Some((major, minor, patch))
}

/// Parses the leading `major.minor.patch` numeric core of a stored previous version (so upgrades
/// from a previous prerelease like `0.71.0-rc.1` to stable `0.72.0` still count as a version bump).
fn parse_semver_core(version: &str) -> Option<(u64, u64, u64)> {
    let trimmed = version.trim().strip_prefix('v').unwrap_or(version.trim());
    let core = trimmed.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch = parts.next()?.parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

/// Returns `true` when `version` is a dev sentinel (`0.0.0`), prerelease (`-alpha`, `-beta`,
/// `-rc`, `-dev`), build-tagged, or not a valid `major.minor.patch` version.
pub fn is_dev_or_prerelease_version(version: &str) -> bool {
    parse_stable_semver(version).is_none()
}

/// Returns `true` when `current` is a strict non-prerelease version strictly newer than `last_seen`.
pub fn is_version_bump(current: &str, last_seen: &str) -> bool {
    let Some(curr) = parse_stable_semver(current) else {
        return false;
    };
    let Some(prev) = parse_semver_core(last_seen) else {
        return false;
    };
    curr > prev
}

/// Looks up local bundled release highlights for `version` (exact match after trimming).
pub fn bundled_notes_for_version(version: &str) -> Option<&'static WhatsNewNotes> {
    let normalized = version.trim().strip_prefix('v').unwrap_or(version.trim());
    BUNDLED_WHATS_NEW.iter().find(|entry| entry.version == normalized)
}

/// Returns the bundled *What's New* notes to present at launch, or `None` when skipped:
/// - skipped while first-run onboarding is open (`onboarding_open == true`);
/// - skipped on dev/prerelease versions;
/// - skipped on fresh installs (`last_seen == None`) or when already seen (`current <= last_seen`);
/// - skipped if no local bundled highlights exist for `current_version`.
pub fn should_show_whats_new(
    current_version: &str,
    last_seen: Option<&str>,
    onboarding_open: bool,
) -> Option<&'static WhatsNewNotes> {
    if onboarding_open || is_dev_or_prerelease_version(current_version) {
        return None;
    }
    let prev = last_seen?;
    if !is_version_bump(current_version, prev) {
        return None;
    }
    bundled_notes_for_version(current_version)
}

#[cfg(test)]
mod tests {
    use super::{
        bundled_notes_for_version, is_dev_or_prerelease_version, is_version_bump, parse_stable_semver,
        should_show_whats_new,
    };

    #[test]
    fn stable_semver_rejects_dev_and_prerelease_versions() {
        assert_eq!(parse_stable_semver("0.72.0"), Some((0, 72, 0)));
        assert_eq!(parse_stable_semver("v1.2.3"), Some((1, 2, 3)));
        assert!(is_dev_or_prerelease_version("0.0.0"));
        assert!(is_dev_or_prerelease_version("0.72.0-dev"));
        assert!(is_dev_or_prerelease_version("0.72.0-beta.1"));
        assert!(is_dev_or_prerelease_version("0.72.0-rc.2"));
        assert!(is_dev_or_prerelease_version("0.72.0+local"));
        assert!(is_dev_or_prerelease_version("dev"));
        assert!(!is_dev_or_prerelease_version("0.72.0"));
    }

    #[test]
    fn version_bump_detects_strict_upgrades_only() {
        assert!(is_version_bump("0.72.0", "0.71.9"));
        assert!(is_version_bump("0.72.0", "0.71.0-rc.1"));
        assert!(!is_version_bump("0.72.0", "0.72.0"));
        assert!(!is_version_bump("0.71.0", "0.72.0"));
        assert!(!is_version_bump("0.72.0-beta.1", "0.71.0"));
    }

    #[test]
    fn should_show_whats_new_enforces_bump_onboarding_and_prerelease_rules() {
        // Non-prerelease version bump shows bundled notes.
        let notes = should_show_whats_new("0.72.0", Some("0.71.0"), false).expect("notes for 0.72.0");
        assert_eq!(notes.version, "0.72.0");
        assert!(!notes.highlights.is_empty());

        // Already seen: skipped.
        assert_eq!(should_show_whats_new("0.72.0", Some("0.72.0"), false), None);

        // First-run onboarding open: skipped.
        assert_eq!(should_show_whats_new("0.72.0", Some("0.71.0"), true), None);

        // Fresh profile with no prior version: skipped (seed baseline instead of showing).
        assert_eq!(should_show_whats_new("0.72.0", None, false), None);

        // Dev / prerelease versions: skipped.
        assert_eq!(should_show_whats_new("0.0.0", Some("0.0.0"), false), None);
        assert_eq!(should_show_whats_new("0.72.0-beta.1", Some("0.71.0"), false), None);

        // Unknown version with no bundled notes: skipped (no network fallback).
        assert_eq!(bundled_notes_for_version("9.9.9"), None);
        assert_eq!(should_show_whats_new("9.9.9", Some("9.9.8"), false), None);
    }
}
