//! What this build can do. Unported surfaces are hidden through these flags, never shown disabled
//! (master plan D10; integrations.md section 5 item 5).

use serde::{Deserialize, Serialize};

use crate::Platform;

/// The Rust twin of TS `HostPlatformCapabilities` (`main/services/host-platform-capabilities.ts`).
///
/// The platform policy itself (what Electron offers per OS) is ported by `aiden-profile`; this
/// struct is the value every crate reads. Field names serialize as the TS keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostCapabilities {
    /// The host OS.
    pub platform: Platform,
    /// Bots.
    pub bots: bool,
    /// Computer Use.
    pub computer_use: bool,
    /// A macOS VM per Bot.
    pub bot_computers: bool,
    /// Apple Foundation Models provider.
    pub apple_foundation_models: bool,
    /// Accessibility paste for dictation.
    pub accessibility_paste: bool,
    /// Hold-to-talk dictation.
    pub dictation_hold_to_talk: bool,
    /// Linux keystroke-tool paste for dictation.
    pub linux_paste: bool,
    /// Dock icon control.
    pub dock_icon: bool,
    /// Count on the app icon.
    pub badge_count: bool,
    /// Native share sheet.
    pub native_share: bool,
    /// Connectors served by a separate Mac app.
    pub mac_app_connectors: bool,
    /// Agent background jobs.
    pub background_jobs: bool,
    /// Aiden hooks.
    pub hooks: bool,
    /// Loopback MCP server for other apps.
    pub mcp_server: bool,
    /// Aiden Live screen share.
    pub live_screen_share: bool,
    /// `check_back` follow-through.
    pub chat_check_backs: bool,
    /// Keep the computer awake while Aiden works.
    pub keep_awake: bool,
    /// `child_chats`.
    pub child_chats: bool,
}

impl HostCapabilities {
    /// Everything off: the base every build narrows from.
    pub const fn none(platform: Platform) -> Self {
        Self {
            platform,
            bots: false,
            computer_use: false,
            bot_computers: false,
            apple_foundation_models: false,
            accessibility_paste: false,
            dictation_hold_to_talk: false,
            linux_paste: false,
            dock_icon: false,
            badge_count: false,
            native_share: false,
            mac_app_connectors: false,
            background_jobs: false,
            hooks: false,
            mcp_server: false,
            live_screen_share: false,
            chat_check_backs: false,
            keep_awake: false,
            child_chats: false,
        }
    }

    /// What the v0.1 Rust app offers: no capability beyond the platform, because every one of
    /// them belongs to a later milestone (master plan 8.2).
    pub const fn v0_1(platform: Platform) -> Self {
        Self::none(platform)
    }
}

/// Integration surfaces owned by later milestones. `false` hides the surface, its commands and its
/// settings rows (integrations.md section 5 item 5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostIntegrations {
    /// Terminal drawer.
    pub terminal: bool,
    /// Aiden Browser.
    pub browser: bool,
    /// Design mode and Studios.
    pub design_mode: bool,
    /// Dictation.
    pub dictation: bool,
    /// Aiden Live.
    pub live: bool,
    /// Computer Use.
    pub computer_use: bool,
    /// Bots.
    pub bots: bool,
    /// Bot computers.
    pub bot_computers: bool,
    /// Scheduled tasks.
    pub scheduled: bool,
    /// Artifacts and inline visuals.
    pub artifacts: bool,
    /// MCP servers.
    pub mcp: bool,
    /// `web_search` (default Exa route in v0.1, master plan D7).
    pub web_search: bool,
    /// Agent Client Protocol agents.
    pub acp: bool,
    /// Inbox.
    pub inbox: bool,
    /// Command palette surface (the Command list primitive ships; the palette does not).
    pub command_palette: bool,
    /// Quick Chat.
    pub quick_chat: bool,
    /// Remote Access, paired computers and "Apps using Aiden" in the desktop app (D16).
    pub remote_access: bool,
    /// Profile page and the sidebar Profile button.
    pub profile_page: bool,
    /// Subagents.
    pub subagents: bool,
    /// Skills.
    pub skills: bool,
}

impl HostIntegrations {
    /// Everything off.
    pub const fn none() -> Self {
        Self {
            terminal: false,
            browser: false,
            design_mode: false,
            dictation: false,
            live: false,
            computer_use: false,
            bots: false,
            bot_computers: false,
            scheduled: false,
            artifacts: false,
            mcp: false,
            web_search: false,
            acp: false,
            inbox: false,
            command_palette: false,
            quick_chat: false,
            remote_access: false,
            profile_page: false,
            subagents: false,
            skills: false,
        }
    }

    /// v0.1: only `web_search` (D7); every other integration is a later milestone.
    pub const fn v0_1() -> Self {
        Self { web_search: true, ..Self::none() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn v0_1_offers_web_search_and_nothing_else() {
        let i = HostIntegrations::v0_1();
        assert!(i.web_search);
        assert_eq!(HostIntegrations { web_search: false, ..i }, HostIntegrations::none());
        assert_eq!(HostCapabilities::v0_1(Platform::Linux), HostCapabilities::none(Platform::Linux));
    }

    #[test]
    fn capabilities_serialize_with_ts_keys() {
        let json = serde_json::to_value(HostCapabilities::v0_1(Platform::MacOs)).unwrap();
        assert_eq!(json["platform"], "darwin");
        assert_eq!(json["computerUse"], false);
        assert_eq!(json["chatCheckBacks"], false);
    }
}
