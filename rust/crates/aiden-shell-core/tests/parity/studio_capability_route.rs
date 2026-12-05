//! port-of: renderer/main/studio-capability-route.test.tsx
//!
//! The TSX test renders the router; here the same decisions come from `resolve_route`, which
//! the Rune shell renders from.

use aiden_shell_core::capabilities::{AppCapabilities, DISABLED_APP_CAPABILITIES};
use aiden_shell_core::route::{Route, resolve_route};

fn every_capability() -> AppCapabilities {
    AppCapabilities {
        subagents: true,
        bots: true,
        app_updates: true,
        app_update_needs_password: true,
        computer_use: true,
        bot_computers: true,
        hooks: true,
        mcp_server: true,
        child_chats: true,
        dock_icon: true,
        badge_count: true,
        accessibility_paste: true,
        dictation_hold_to_talk: true,
        dictation_hold_setup: true,
        linux_paste: true,
        native_share: true,
        mac_app_connectors: true,
        apple_foundation_models: true,
        gemini_live: true,
        devices: true,
        create_images: true,
        design_mode: true,
        design_live: true,
        ..DISABLED_APP_CAPABILITIES
    }
}

fn renders_images(capabilities: &AppCapabilities) -> bool {
    matches!(resolve_route("/images", capabilities).route, Route::Studio { .. })
}

/// ts: Images renders only while its capability is on
#[test]
fn images_renders_only_with_capability() {
    assert!(!renders_images(&DISABLED_APP_CAPABILITIES));
    assert!(renders_images(&AppCapabilities { create_images: true, ..DISABLED_APP_CAPABILITIES }));
}

/// ts: a stale Design Studio link lands on the chat home even with every capability on
#[test]
fn stale_design_studio_link_lands_home() {
    for path in ["/design", "/design/project-1"] {
        let resolved = resolve_route(path, &every_capability());
        assert_eq!(resolved.route.path(), "/", "{path}");
        assert_eq!(resolved.route, Route::Home, "{path}");
        assert_eq!(resolved.redirected_from.as_deref(), Some(path));
    }
    assert!(renders_images(&every_capability()));
}
