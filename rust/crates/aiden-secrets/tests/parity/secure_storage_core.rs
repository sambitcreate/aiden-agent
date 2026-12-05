//! port-of: main/services/secure-storage-core.test.ts

use aiden_core::Platform;
use aiden_secrets::secure_storage_core::{secure_storage_is_safe, secure_storage_unavailable_message};

/// ts: Linux secure storage fails closed for Electron basic_text and unknown backends
#[test]
fn linux_secure_storage_fails_closed_for_electron_basic_text_and_unknown_backends() {
    assert!(!secure_storage_is_safe(Platform::Linux, true, Some("basic_text")));
    assert!(!secure_storage_is_safe(Platform::Linux, true, Some("unknown")));
    assert!(!secure_storage_is_safe(Platform::Linux, true, Some("future_backend")));
    assert!(!secure_storage_is_safe(Platform::Linux, true, None));
    assert!(!secure_storage_is_safe(Platform::Linux, false, Some("gnome_libsecret")));
}

/// ts: Linux accepts desktop keyring-backed encryption
#[test]
fn linux_accepts_desktop_keyring_backed_encryption() {
    for backend in ["gnome_libsecret", "kwallet", "kwallet5", "kwallet6"] {
        assert!(secure_storage_is_safe(Platform::Linux, true, Some(backend)));
    }
}

/// ts: non-Linux platforms retain the operating-system encryption decision
#[test]
fn non_linux_platforms_retain_the_operating_system_encryption_decision() {
    assert!(secure_storage_is_safe(Platform::MacOs, true, None));
    assert!(!secure_storage_is_safe(Platform::MacOs, false, None));
    let message = secure_storage_unavailable_message(Platform::Linux);
    let gnome = message.find("GNOME Keyring");
    assert!(gnome.is_some_and(|at| message[at..].contains("KWallet")), "{message}");
}
