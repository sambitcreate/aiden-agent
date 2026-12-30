//! Settings copy, verbatim from the React sources it names. `copy_parity` checks these strings
//! against the TS files so a wording change on either side fails a test.

use aiden_core::Platform;

use crate::section::{SettingsPageId, SettingsSection};

/// `localComputerNoun`: "Mac" on macOS, "computer" elsewhere.
#[must_use]
pub const fn local_computer_noun(platform: Platform) -> &'static str {
    match platform {
        Platform::MacOs => "Mac",
        _ => "computer",
    }
}

/// `settings-view.tsx`: the shell.
pub mod shell {
    pub const BACK_TO_APP: &str = "Back to app";
    pub const ALL_SETTINGS: &str = "All settings";
    pub const SEARCH_PLACEHOLDER: &str = "Search settings…";
    pub const SEARCH_NOUN: &str = "settings";
    pub const NAV_LABEL: &str = "Settings";
    pub const SCROLL_TITLE: &str = "Settings";

    /// `No settings match “{query}”.`
    #[must_use]
    pub fn no_match(query: &str) -> String {
        format!("No settings match \u{201c}{query}\u{201d}.")
    }
}

/// `OWN_HEADING`: `SettingsPage` owns the single `<h1>` for every page (#1137).
#[must_use]
pub const fn draws_own_heading(_page: SettingsPageId) -> bool {
    false
}

/// `settingsDescriptions(computer)[section]` (`renderer/shared/settings-descriptions.ts` on `main`).
#[must_use]
pub fn settings_description(section: SettingsSection, platform: Platform) -> String {
    use SettingsSection as S;
    let computer = local_computer_noun(platform);
    match section {
        S::Providers => "Choose which AI services Aiden can use for chat.".into(),
        S::AgentSlider => "Choose the model and effort behind each stop of the composer\u{2019}s slider. Changes save as you make them.".into(),
        S::Limits => "Choose how long chats stay manageable, how replies wait out usage limits, and how much chats and Bots may spend.".into(),
        S::SubagentModels => "Choose default models for subagent roles, constrain allowed models, and verify response model IDs.".into(),
        S::Subagents => "Review built-in subagent roles and approve custom Markdown agents by digest.".into(),
        S::SubagentWatchdog => "Configure local LSP verification, the opt-in second-model subagent watchdog, and digest-approved WATCHDOG.md rules.".into(),
        S::Skills => "Reusable instruction sets the assistant can invoke as tools when a task matches.".into(),
        S::Mcp => "Connect apps and tool servers the assistant can use.".into(),
        S::Hooks => "Run your own shell commands at points in a chat, such as before a tool runs. Each one runs only after you approve it.".into(),
        S::RemoteAccess => format!("Use Aiden on this {computer} from your phone or another computer."),
        S::PeerHosts => "Pair the other computers you control from here, and manage them.".into(),
        S::OtherApps => "Let apps on this computer, such as Claude Code and Codex, read your chats and work in them.".into(),
        S::Websearch => "Search current information in attended conversations. No startup or background search occurs.".into(),
        S::ImageGeneration => "Connect image providers and choose the models Aiden uses to make images.".into(),
        S::Approvals => "Choose when Aiden asks before acting, and review what it may repeat without asking.".into(),
        S::AppControls => "Ask Aiden how a feature works or to show its settings. Chat controls use the same settings and permissions as the app.".into(),
        S::ComputerUse => "Manage Aiden\u{2019}s access to native apps and your screen.".into(),
        S::Bots => "Manage floating Bot bubbles, Bot-to-Bot messaging, and global Bot defaults.".into(),
        S::BotComputers => "Give Bots a shared or dedicated Linux computer to work in, apart from yours.".into(),
        S::BotBubbles => "Choose whether Bot chats can shrink into floating bubbles, and where they float.".into(),
        S::Simulator => "Control iOS Simulator streaming, agent access, and the helper tools on this Mac.".into(),
        S::Memory => "Control what Aiden remembers across chats and Workspaces.".into(),
        S::ScheduledTasks => "Manage when Aiden works in the background.".into(),
        S::GeminiLive => "Set up Aiden\u{2019}s real-time voice, screen context, and approved actions.".into(),
        S::Voice => "Set up voice input, transcription, and dictation.".into(),
        S::Tts => "Read Aiden\u{2019}s latest response aloud with Google Gemini.".into(),
        S::Links => "Choose where links you click open.".into(),
        S::Shortcut => "One command map powers the app, command palette, menus, and these controls. Global shortcuts work while Aiden is in the background.".into(),
        S::Appearance => "Pick a theme, choose when Aiden uses its light or dark look, and set how wide conversations read.".into(),
        S::Notifications => "Control what desktop notification banners show when Aiden runs in the background.".into(),
        S::Storage => format!("See how much disk Aiden uses on this {computer}, and clear out what you no longer need."),
        S::Experiments => "Opt-in early features you can turn on and test.".into(),
        S::About => "App information, updates, and diagnostics.".into(),
    }
}
