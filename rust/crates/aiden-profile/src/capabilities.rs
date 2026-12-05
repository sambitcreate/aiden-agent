//! `main/services/host-platform-capabilities.ts`: main-owned host capability policy. Settings
//! and UI state may narrow these values but never widen them.

use aiden_core::{HostCapabilities, Platform};

/// `hostPlatformCapabilities(platform, arch)` with Node's `process.platform` / `process.arch`.
pub fn host_platform_capabilities(platform: &str, arch: &str) -> HostCapabilities {
    let darwin = platform == "darwin";
    let unix = darwin || platform == "linux";
    HostCapabilities {
        platform: Platform::from_node_name(platform),
        bots: unix,
        computer_use: darwin,
        bot_computers: darwin && arch == "arm64",
        apple_foundation_models: darwin,
        accessibility_paste: darwin,
        dictation_hold_to_talk: darwin,
        linux_paste: platform == "linux",
        dock_icon: darwin,
        badge_count: unix,
        native_share: darwin,
        mac_app_connectors: darwin,
        background_jobs: unix,
        hooks: unix,
        mcp_server: unix,
        live_screen_share: unix,
        chat_check_backs: unix,
        keep_awake: unix,
        child_chats: unix,
    }
}

/// Node's `process.arch` for this binary.
pub const fn current_arch() -> &'static str {
    if cfg!(target_arch = "aarch64") {
        "arm64"
    } else if cfg!(target_arch = "x86_64") {
        "x64"
    } else {
        "other"
    }
}

/// The capabilities of the host this binary runs on.
pub fn current_host_capabilities() -> HostCapabilities {
    host_platform_capabilities(Platform::current().node_name(), current_arch())
}
