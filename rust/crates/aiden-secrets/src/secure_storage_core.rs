//! Port of `main/services/secure-storage-core.ts`.

use aiden_core::Platform;

/// `secureStorageIsSafe`: Linux fails closed unless Electron's selected backend is a desktop
/// keyring (`gnome_libsecret`, `kwallet`, `kwallet5`, `kwallet6`); `basic_text`, `unknown`,
/// future values and an absent backend are unsafe. Other platforms keep the OS decision.
pub fn secure_storage_is_safe(platform: Platform, encryption_available: bool, backend: Option<&str>) -> bool {
    if !encryption_available {
        return false;
    }
    if platform != Platform::Linux {
        return true;
    }
    matches!(backend, Some("gnome_libsecret" | "kwallet" | "kwallet5" | "kwallet6"))
}

/// `secureStorageUnavailableMessage`.
pub fn secure_storage_unavailable_message(platform: Platform) -> &'static str {
    if platform == Platform::Linux {
        "Secure storage is unavailable. Start or unlock GNOME Keyring (libsecret), KWallet, or another Secret Service provider, then restart Aiden. On Hyprland or other tiling Wayland compositors, ensure gnome-keyring-daemon is running on your session D-Bus (or launch with --password-store=gnome-libsecret)."
    } else {
        "Secure storage is unavailable on this system."
    }
}
