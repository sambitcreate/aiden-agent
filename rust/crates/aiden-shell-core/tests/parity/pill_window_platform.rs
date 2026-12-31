//! port-of: main/windows/pill-window-platform.test.ts

use aiden_shell_core::quick_chat::can_position_floating_window;

/// ts: dictation pill positioning respects Wayland compositor ownership and Ozone overrides
/// rust-only: a case main had until v0.75.0, "dictation pill positioning respects Wayland compositor ownership"
#[test]
fn dictation_pill_positioning_respects_wayland_compositor_ownership() {
    assert!(can_position_floating_window("darwin", None));
    assert!(can_position_floating_window("linux", Some("x11")));
    assert!(!can_position_floating_window("linux", Some("wayland")));
    assert!(!can_position_floating_window("linux", Some("WAYLAND")));
}
