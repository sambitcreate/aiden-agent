//! port-of: renderer/lib/accessibility-permission-core.test.ts

use aiden_computer_use::accessibility::{
    AccessibilityPermissionState, check_accessibility_permission, request_accessibility_permission,
};

/// ts: Accessibility checks expose granted and permission-needed states
#[tokio::test]
async fn accessibility_checks_expose_granted_and_permission_needed_states() {
    assert_eq!(
        check_accessibility_permission(|| async { Ok::<bool, ()>(true) }).await,
        AccessibilityPermissionState::Granted
    );
    assert_eq!(
        check_accessibility_permission(|| async { Ok::<bool, ()>(false) }).await,
        AccessibilityPermissionState::Needed
    );
}

/// ts: native Accessibility failures never expose raw IPC wrapper text
#[tokio::test]
async fn native_accessibility_failures_never_expose_raw_ipc_wrapper_text() {
    let check = check_accessibility_permission(|| async {
        Err::<bool, _>("Error invoking remote method 'aiden:accessibility:status'")
    })
    .await;
    let request = request_accessibility_permission(|| async {
        Err::<bool, _>("Error invoking remote method 'aiden:accessibility:request'")
    })
    .await;
    match check {
        AccessibilityPermissionState::Error { message } => assert!(!message.contains("remote method")),
        other => panic!("expected Error, got {other:?}"),
    }
    match request {
        AccessibilityPermissionState::Error { message } => assert!(!message.contains("remote method")),
        other => panic!("expected Error, got {other:?}"),
    }
}

/// ts: an asynchronous native prompt remains permission-needed until macOS reports trust
#[tokio::test]
async fn async_native_prompt_remains_permission_needed_until_macos_reports_trust() {
    assert_eq!(
        request_accessibility_permission(|| async { Ok::<bool, ()>(false) }).await,
        AccessibilityPermissionState::Needed
    );
}
