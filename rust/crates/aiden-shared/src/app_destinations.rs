//! The Settings pages Aiden can open from chat and from Live (`AIDEN_APP_DESTINATIONS` in
//! `main/services/aiden-app-navigation.ts`). `aiden_open`, Live's `open_in_aiden` and the window's
//! navigation all read this one list.

macro_rules! destinations {
    ($($variant:ident => $name:literal, $section:literal;)*) => {
        /// A Settings page the agent may open.
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum AidenDestination {
            $(#[doc = concat!("`", $name, "`.")] $variant,)*
        }

        impl AidenDestination {
            /// Every destination, in the order the tools declare them.
            pub const ALL: &'static [Self] = &[$(Self::$variant,)*];

            /// The name a tool call uses.
            #[must_use]
            pub const fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $name,)*
                }
            }

            /// The Settings section it opens (`DESTINATION_SECTION_MAP`).
            #[must_use]
            pub const fn section(self) -> &'static str {
                match self {
                    $(Self::$variant => $section,)*
                }
            }
        }

        /// `AIDEN_APP_DESTINATIONS`: every destination's name.
        pub const AIDEN_APP_DESTINATIONS: &[&str] = &[$($name,)*];
    };
}

destinations! {
    Appearance => "appearance", "appearance";
    Memory => "memory", "memory";
    Limits => "limits", "limits";
    Skills => "skills", "skills";
    Providers => "providers", "providers";
    WebSearch => "web-search", "websearch";
    Mcp => "mcp", "mcp";
    Bots => "bots", "bots";
    BotComputers => "bot-computers", "botComputers";
    BotBubbles => "bot-bubbles", "botBubbles";
    Approvals => "approvals", "approvals";
    AppControls => "app-controls", "appControls";
    Hooks => "hooks", "hooks";
    Voice => "voice", "voice";
    Tts => "tts", "tts";
    AidenLive => "aiden-live", "geminiLive";
    ScheduledTasks => "scheduled-tasks", "scheduledTasks";
    ComputerUse => "computer-use", "computerUse";
    RemoteAccess => "remote-access", "remoteAccess";
    PeerHosts => "peer-hosts", "peerHosts";
    OtherApps => "other-apps", "otherApps";
    AgentSlider => "agent-slider", "agentSlider";
    ImageGeneration => "image-generation", "imageGeneration";
    Subagents => "subagents", "subagents";
    SubagentModels => "subagent-models", "subagentModels";
    SubagentWatchdog => "subagent-watchdog", "subagentWatchdog";
    Simulator => "simulator", "simulator";
    Links => "links", "links";
    Shortcut => "shortcut", "shortcut";
    Storage => "storage", "storage";
    About => "about", "about";
}

impl AidenDestination {
    /// Parse a destination name.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|destination| destination.as_str() == value)
    }

    /// The Settings path it opens.
    #[must_use]
    pub fn path(self) -> String {
        format!("/settings?section={}", self.section())
    }
}
