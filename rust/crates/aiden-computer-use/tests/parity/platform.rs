//! port-of: main/services/computer-use/platform.test.ts

use aiden_computer_use::platform::{
    ComputerUsePermissions, ComputerUseState, ComputerUseStatus, computer_use_supported,
    unsupported_computer_use_status,
};

/// ts: Computer Use is exposed only on macOS
#[test]
fn computer_use_is_exposed_only_on_macos() {
    assert!(computer_use_supported("darwin"));
    assert!(!computer_use_supported("linux"));
    assert!(!computer_use_supported("win32"));
}

/// ts: the Linux fallback fails closed without suggesting macOS permissions
#[test]
fn linux_fallback_fails_closed_without_suggesting_macos_permissions() {
    assert_eq!(
        unsupported_computer_use_status(),
        ComputerUseStatus {
            enabled: false,
            beta: true,
            state: ComputerUseState::Unsupported,
            detail: "Computer Use is not included on this platform.".to_owned(),
            ready: false,
            available: false,
            retryable: false,
            can_request_permissions: false,
            driver_version: None,
            permissions: ComputerUsePermissions { accessibility: None, screen_recording: None },
        }
    );
}
