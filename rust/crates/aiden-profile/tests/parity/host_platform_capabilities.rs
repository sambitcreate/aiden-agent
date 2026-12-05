//! port-of: main/services/host-platform-capabilities.test.ts

use aiden_json::{Value, json};
use aiden_profile::host_platform_capabilities;

fn as_json(platform: &str, arch: &str) -> Value {
    aiden_json::to_value(&host_platform_capabilities(platform, arch)).unwrap_or(Value::Null)
}

/// ts: Darwin exposes Apple-owned host integrations
#[test]
fn darwin_exposes_apple_owned_host_integrations() {
    assert_eq!(
        as_json("darwin", "arm64"),
        json!({
            "platform": "darwin", "bots": true, "computerUse": true, "botComputers": true,
            "appleFoundationModels": true, "accessibilityPaste": true, "dictationHoldToTalk": true,
            "linuxPaste": false, "dockIcon": true, "badgeCount": true, "nativeShare": true,
            "macAppConnectors": true, "backgroundJobs": true, "hooks": true, "mcpServer": true,
            "liveScreenShare": true, "chatCheckBacks": true, "keepAwake": true, "childChats": true
        })
    );
}

/// ts: Linux exposes Bots while keeping Apple-owned host integrations disabled
#[test]
fn linux_exposes_bots_while_keeping_apple_owned_host_integrations_disabled() {
    assert_eq!(
        as_json("linux", "x64"),
        json!({
            "platform": "linux", "bots": true, "computerUse": false, "botComputers": false,
            "appleFoundationModels": false, "accessibilityPaste": false, "dictationHoldToTalk": false,
            "linuxPaste": true, "dockIcon": false, "badgeCount": true, "nativeShare": false,
            "macAppConnectors": false, "backgroundJobs": true, "hooks": true, "mcpServer": true,
            "liveScreenShare": true, "chatCheckBacks": true, "keepAwake": true, "childChats": true
        })
    );
}

/// ts: unsupported hosts cannot widen native capabilities
#[test]
fn unsupported_hosts_cannot_widen_native_capabilities() {
    let c = host_platform_capabilities("win32", "arm64");
    assert_eq!(c.platform, aiden_core::Platform::Other);
    for (name, value) in [
        ("bots", c.bots),
        ("computerUse", c.computer_use),
        ("botComputers", c.bot_computers),
        ("dictationHoldToTalk", c.dictation_hold_to_talk),
        ("linuxPaste", c.linux_paste),
        ("macAppConnectors", c.mac_app_connectors),
        ("backgroundJobs", c.background_jobs),
        ("hooks", c.hooks),
        ("badgeCount", c.badge_count),
        ("mcpServer", c.mcp_server),
        ("liveScreenShare", c.live_screen_share),
        ("chatCheckBacks", c.chat_check_backs),
        ("keepAwake", c.keep_awake),
        ("childChats", c.child_chats),
    ] {
        assert!(!value, "{name}");
    }
}

/// ts: Bot computers need Apple silicon: Intel Macs and Linux on Arm get none
#[test]
fn bot_computers_need_apple_silicon_intel_macs_and_linux_on_arm_get_none() {
    assert!(!host_platform_capabilities("darwin", "x64").bot_computers);
    assert!(host_platform_capabilities("darwin", "x64").computer_use);
    assert!(!host_platform_capabilities("linux", "arm64").bot_computers);
}
