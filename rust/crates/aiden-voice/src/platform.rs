//! Platform capabilities for dictation (`main/services/dictation-platform.ts`).

use aiden_core::Platform;

/// Platform-specific dictation paste and hold-to-talk capabilities.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DictationPlatformBehavior {
    /// macOS Accessibility paste.
    pub accessibility_paste: bool,
    /// Native hold-to-talk key watch (macOS).
    pub hold_to_talk: bool,
    /// Keystroke-tool paste with clipboard fallback (Linux).
    pub linux_paste: bool,
}

/// Resolve dictation platform capabilities for `platform`.
#[must_use]
pub const fn dictation_platform_behavior(platform: Platform) -> DictationPlatformBehavior {
    match platform {
        Platform::MacOs => {
            DictationPlatformBehavior { accessibility_paste: true, hold_to_talk: true, linux_paste: false }
        }
        Platform::Linux => {
            DictationPlatformBehavior { accessibility_paste: false, hold_to_talk: false, linux_paste: true }
        }
        Platform::Other => {
            DictationPlatformBehavior { accessibility_paste: false, hold_to_talk: false, linux_paste: false }
        }
    }
}
