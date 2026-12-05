//! The renderer's view of host capabilities (TS `renderer/lib/app-capabilities.tsx`).
//!
//! Every flag fails closed: only a literal `true` from the host turns it on.

use aiden_core::{HostCapabilities, HostIntegrations, Platform};
use aiden_json::Value;
use aiden_keymap::{CommandCapability, StudioFeature};

/// TS `AppCapabilities`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools, reason = "mirrors the TS capability record")]
pub struct AppCapabilities {
    /// `darwin`, `linux` or `other`.
    pub platform: Platform,
    /// Subagents.
    pub subagents: bool,
    /// Bots.
    pub bots: bool,
    /// App updates.
    pub app_updates: bool,
    /// Installing an update asks for a password.
    pub app_update_needs_password: bool,
    /// Computer Use.
    pub computer_use: bool,
    /// A VM per Bot.
    pub bot_computers: bool,
    /// Settings → Hooks.
    pub hooks: bool,
    /// Aiden's MCP server.
    pub mcp_server: bool,
    /// Chats can start chats.
    pub child_chats: bool,
    /// Dock icon control.
    pub dock_icon: bool,
    /// Needs-you count on the app icon.
    pub badge_count: bool,
    /// Accessibility paste.
    pub accessibility_paste: bool,
    /// Hold-to-talk dictation.
    pub dictation_hold_to_talk: bool,
    /// Hold-to-talk needs setup.
    pub dictation_hold_setup: bool,
    /// Hold-to-talk trigger key (at most 128 UTF-16 units).
    pub dictation_hold_trigger: Option<String>,
    /// Linux keystroke-tool paste.
    pub linux_paste: bool,
    /// Native share.
    pub native_share: bool,
    /// Connectors served by a separate Mac app.
    pub mac_app_connectors: bool,
    /// Apple Foundation Models.
    pub apple_foundation_models: bool,
    /// Gemini Live.
    pub gemini_live: bool,
    /// Devices.
    pub devices: bool,
    /// The Images studio.
    pub create_images: bool,
    /// Design mode.
    pub design_mode: bool,
    /// Design mode live apps.
    pub design_live: bool,
}

/// TS `DISABLED_APP_CAPABILITIES`.
pub const DISABLED_APP_CAPABILITIES: AppCapabilities = AppCapabilities {
    platform: Platform::Other,
    subagents: false,
    bots: false,
    app_updates: false,
    app_update_needs_password: false,
    computer_use: false,
    bot_computers: false,
    hooks: false,
    mcp_server: false,
    child_chats: false,
    dock_icon: false,
    badge_count: false,
    accessibility_paste: false,
    dictation_hold_to_talk: false,
    dictation_hold_setup: false,
    dictation_hold_trigger: None,
    linux_paste: false,
    native_share: false,
    mac_app_connectors: false,
    apple_foundation_models: false,
    gemini_live: false,
    devices: false,
    create_images: false,
    design_mode: false,
    design_live: false,
};

fn utf16_prefix(text: &str, units: usize) -> String {
    let mut out = String::new();
    let mut used = 0;
    for c in text.chars() {
        let width = c.len_utf16();
        if used + width > units {
            break;
        }
        used += width;
        out.push(c);
    }
    out
}

/// TS `parseAppCapabilities`.
#[must_use]
pub fn parse_app_capabilities(value: Option<&Value>) -> AppCapabilities {
    let Some(record) = value.and_then(Value::as_object) else { return DISABLED_APP_CAPABILITIES };
    let on = |key: &str| matches!(record.get(key), Some(Value::Bool(true)));
    AppCapabilities {
        platform: match record.get("platform").and_then(Value::as_str) {
            Some("darwin") => Platform::MacOs,
            Some("linux") => Platform::Linux,
            _ => Platform::Other,
        },
        subagents: on("subagents"),
        bots: on("bots"),
        app_updates: on("appUpdates"),
        app_update_needs_password: on("appUpdateNeedsPassword"),
        computer_use: on("computerUse"),
        bot_computers: on("botComputers"),
        hooks: on("hooks"),
        mcp_server: on("mcpServer"),
        child_chats: on("childChats"),
        dock_icon: on("dockIcon"),
        badge_count: on("badgeCount"),
        accessibility_paste: on("accessibilityPaste"),
        dictation_hold_to_talk: on("dictationHoldToTalk"),
        dictation_hold_setup: on("dictationHoldSetup"),
        dictation_hold_trigger: record
            .get("dictationHoldTrigger")
            .and_then(Value::as_str)
            .map(|t| utf16_prefix(t, 128)),
        linux_paste: on("linuxPaste"),
        native_share: on("nativeShare"),
        mac_app_connectors: on("macAppConnectors"),
        apple_foundation_models: on("appleFoundationModels"),
        gemini_live: on("geminiLive"),
        devices: on("devices"),
        create_images: on("createImages"),
        design_mode: on("designMode"),
        design_live: on("designLive"),
    }
}

impl AppCapabilities {
    /// The renderer capabilities the Rust host reports (studios and design mode are not part of
    /// v0.1: `HostIntegrations::design_mode` gates them).
    #[must_use]
    pub fn from_host(host: &HostCapabilities, integrations: &HostIntegrations) -> Self {
        Self {
            platform: host.platform,
            subagents: integrations.subagents,
            bots: host.bots && integrations.bots,
            computer_use: host.computer_use && integrations.computer_use,
            bot_computers: host.bot_computers && integrations.bot_computers,
            hooks: host.hooks,
            mcp_server: host.mcp_server && integrations.mcp,
            child_chats: host.child_chats,
            dock_icon: host.dock_icon,
            badge_count: host.badge_count,
            accessibility_paste: host.accessibility_paste && integrations.dictation,
            dictation_hold_to_talk: host.dictation_hold_to_talk && integrations.dictation,
            linux_paste: host.linux_paste && integrations.dictation,
            native_share: host.native_share,
            mac_app_connectors: host.mac_app_connectors,
            apple_foundation_models: host.apple_foundation_models,
            design_mode: integrations.design_mode,
            design_live: integrations.design_mode,
            create_images: integrations.design_mode,
            ..DISABLED_APP_CAPABILITIES
        }
    }

    /// Whether a studio's capability is on.
    #[must_use]
    pub const fn studio(&self, feature: StudioFeature) -> bool {
        match feature {
            StudioFeature::CreateImages => self.create_images,
        }
    }

    /// Command capabilities that are off, for `aiden_keymap::BindingRules::with_unavailable`.
    #[must_use]
    pub fn unavailable_command_capabilities(&self) -> Vec<CommandCapability> {
        let mut out = Vec::new();
        if !self.create_images {
            out.push(CommandCapability::CreateImages);
        }
        if !self.design_mode {
            out.push(CommandCapability::DesignMode);
        }
        if !self.design_live {
            out.push(CommandCapability::DesignLive);
        }
        out
    }
}
