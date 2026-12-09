//! port-of: main/services/dictation-platform.test.ts

use aiden_core::Platform;
use aiden_voice::platform::{DictationPlatformBehavior, dictation_platform_behavior};

/// ts: Linux dictation pastes through keystroke tools, without Accessibility or a native hold watch
#[test]
fn linux_dictation_pastes_through_keystroke_tools() {
    assert_eq!(
        dictation_platform_behavior(Platform::Linux),
        DictationPlatformBehavior { accessibility_paste: false, hold_to_talk: false, linux_paste: true }
    );
}

/// ts: macOS dictation can use attended paste and hold-to-talk
#[test]
fn macos_dictation_uses_attended_paste_and_hold_to_talk() {
    assert_eq!(
        dictation_platform_behavior(Platform::MacOs),
        DictationPlatformBehavior { accessibility_paste: true, hold_to_talk: true, linux_paste: false }
    );
}

/// ts: other hosts get neither paste path
#[test]
fn other_hosts_get_neither_paste_path() {
    assert_eq!(
        dictation_platform_behavior(Platform::Other),
        DictationPlatformBehavior { accessibility_paste: false, hold_to_talk: false, linux_paste: false }
    );
}
