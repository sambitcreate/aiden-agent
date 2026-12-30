//! The Settings map, ported verbatim from `renderer/shared/settings-section.ts` and
//! `renderer/lib/settings-section.ts`: sections, destinations (title, tab label, keywords),
//! sidebar groups, pages with tabs and anchors, the capability filter, deep-link resolution and
//! search.
//!
//! The Rust port adds one capability, [`SettingsCapabilities::ported`]: a section the port has
//! not built yet is hidden exactly like one the host can't show (decision D10), so a deep link
//! to it falls through to its page's next tab, then Providers.

/// Every Settings section, in `SETTINGS_SECTIONS` order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum SettingsSection {
    Providers,
    AgentSlider,
    Limits,
    SubagentModels,
    Subagents,
    SubagentWatchdog,
    Skills,
    Mcp,
    Hooks,
    Websearch,
    ImageGeneration,
    RemoteAccess,
    PeerHosts,
    OtherApps,
    Approvals,
    AppControls,
    ComputerUse,
    Bots,
    BotComputers,
    BotBubbles,
    Simulator,
    Memory,
    ScheduledTasks,
    GeminiLive,
    Voice,
    Tts,
    Links,
    Shortcut,
    Appearance,
    Notifications,
    Storage,
    Experiments,
    About,
}

use SettingsSection as S;

/// `SETTINGS_SECTIONS`.
pub const SETTINGS_SECTIONS: [SettingsSection; 33] = [
    S::Providers,
    S::AgentSlider,
    S::Limits,
    S::SubagentModels,
    S::Subagents,
    S::SubagentWatchdog,
    S::Skills,
    S::Mcp,
    S::Hooks,
    S::Websearch,
    S::ImageGeneration,
    S::RemoteAccess,
    S::PeerHosts,
    S::OtherApps,
    S::Approvals,
    S::AppControls,
    S::ComputerUse,
    S::Bots,
    S::BotComputers,
    S::BotBubbles,
    S::Simulator,
    S::Memory,
    S::ScheduledTasks,
    S::GeminiLive,
    S::Voice,
    S::Tts,
    S::Links,
    S::Shortcut,
    S::Appearance,
    S::Notifications,
    S::Storage,
    S::Experiments,
    S::About,
];

impl SettingsSection {
    /// The URL id (`?section=`).
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            S::Providers => "providers",
            S::AgentSlider => "agentSlider",
            S::Limits => "limits",
            S::SubagentModels => "subagentModels",
            S::Subagents => "subagents",
            S::SubagentWatchdog => "subagentWatchdog",
            S::Skills => "skills",
            S::Mcp => "mcp",
            S::Hooks => "hooks",
            S::Websearch => "websearch",
            S::ImageGeneration => "imageGeneration",
            S::RemoteAccess => "remoteAccess",
            S::PeerHosts => "peerHosts",
            S::OtherApps => "otherApps",
            S::Approvals => "approvals",
            S::AppControls => "appControls",
            S::ComputerUse => "computerUse",
            S::Bots => "bots",
            S::BotComputers => "botComputers",
            S::BotBubbles => "botBubbles",
            S::Simulator => "simulator",
            S::Memory => "memory",
            S::ScheduledTasks => "scheduledTasks",
            S::GeminiLive => "geminiLive",
            S::Voice => "voice",
            S::Tts => "tts",
            S::Links => "links",
            S::Shortcut => "shortcut",
            S::Appearance => "appearance",
            S::Notifications => "notifications",
            S::Storage => "storage",
            S::Experiments => "experiments",
            S::About => "about",
        }
    }

    const fn bit(self) -> u64 {
        1 << (self as u32)
    }

    /// The section's destination entry.
    #[must_use]
    pub fn destination(self) -> &'static Destination {
        // Every section has exactly one destination (`section_map_parity` checks it).
        SETTINGS_DESTINATIONS.iter().find(|d| d.id == self).unwrap_or(&SETTINGS_DESTINATIONS[0])
    }
}

/// `parseSettingsSection`: a known section id, else `None`.
#[must_use]
pub fn parse_settings_section(value: &str) -> Option<SettingsSection> {
    SETTINGS_SECTIONS.iter().copied().find(|s| s.id() == value)
}

/// `parseSettingsSection` over a JSON value (non-strings are rejected).
#[must_use]
pub fn parse_settings_section_value(value: &aiden_json::Value) -> Option<SettingsSection> {
    value.as_str().and_then(parse_settings_section)
}

/// `parseSettingsSearch`: the `section` search param when it names a known section.
#[must_use]
pub fn parse_settings_search(search: &aiden_json::Value) -> Option<SettingsSection> {
    search.get("section").and_then(parse_settings_section_value)
}

/// One `SETTINGS_DESTINATIONS` entry.
#[derive(Debug, PartialEq, Eq)]
pub struct Destination {
    pub id: SettingsSection,
    pub title: &'static str,
    /// The tab's label when it differs from the title; search reads it and the palette shows it by default.
    pub tab_label: Option<&'static str>,
    /// The palette's row title when the tab label would hide the setting's own name.
    pub palette_title: Option<&'static str>,
    pub keywords: &'static [&'static str],
}

const fn d(id: SettingsSection, title: &'static str, keywords: &'static [&'static str]) -> Destination {
    Destination { id, title, tab_label: None, palette_title: None, keywords }
}

const fn dt(
    id: SettingsSection,
    title: &'static str,
    tab_label: &'static str,
    keywords: &'static [&'static str],
) -> Destination {
    Destination { id, title, tab_label: Some(tab_label), palette_title: None, keywords }
}

const fn dtp(
    id: SettingsSection,
    title: &'static str,
    tab_label: &'static str,
    palette_title: &'static str,
    keywords: &'static [&'static str],
) -> Destination {
    Destination { id, title, tab_label: Some(tab_label), palette_title: Some(palette_title), keywords }
}

/// `SETTINGS_DESTINATIONS`, aligned with `origin/main:renderer/shared/settings-section.ts`.
pub static SETTINGS_DESTINATIONS: &[Destination] = &[
    d(
        S::Providers,
        "Providers",
        &["models", "api", "keys", "connect my ai", "chatgpt", "lm studio", "ollama", "custom provider", "manage"],
    ),
    d(
        S::AgentSlider,
        "Agent Slider",
        &[
            "models",
            "model and effort",
            "effort",
            "reasoning",
            "thinking",
            "stops",
            "home stop",
            "local to cloud",
            "effort ladder",
        ],
    ),
    d(
        S::Limits,
        "Context & Limits",
        &[
            "rate limit",
            "usage limit",
            "wait",
            "retry",
            "subscription",
            "weekly limit",
            "429",
            "spending",
            "cost",
            "budget",
            "cap",
            "money",
            "compaction",
            "compact",
            "context",
            "cache",
            "warm",
        ],
    ),
    dt(
        S::SubagentModels,
        "Subagent models",
        "Models & Scope",
        &[
            "subagents",
            "helpers",
            "models",
            "model scope",
            "scope",
            "strict",
            "glob",
            "inherit",
            "slider",
            "verify response model",
            "aliases",
            "cost",
            "effort",
            "roles",
            "scout",
            "planner",
            "reviewer",
            "implementer",
        ],
    ),
    dt(
        S::Subagents,
        "Subagents",
        "Agents",
        &[
            "subagents",
            "helpers",
            "custom agents",
            "agents",
            "markdown agents",
            "roles",
            "scout",
            "planner",
            "reviewer",
            "implementer",
            "approval",
        ],
    ),
    dt(
        S::SubagentWatchdog,
        "Watchdog & Verification",
        "Watchdog & Verification",
        &[
            "subagents",
            "helpers",
            "watchdog",
            "verification",
            "lsp",
            "pre-pass",
            "diagnostics",
            "watchdog.md",
            "cadence",
            "mid-run",
            "boundary",
            "fail closed",
            "digest",
        ],
    ),
    d(S::Skills, "Skills", &["instructions", "tools", "load", "chats"]),
    d(
        S::Mcp,
        "Connectors",
        &["mcp", "plugins", "apps", "integrations", "tools", "servers", "composio", "services", "extend"],
    ),
    d(
        S::Hooks,
        "Hooks",
        &[
            "hooks",
            "hooks.json",
            "pretooluse",
            "posttooluse",
            "shell command",
            "scripts",
            "lint",
            "format",
            "block a tool",
            "claude code hooks",
            "automation",
        ],
    ),
    d(
        S::Websearch,
        "Web Search",
        &[
            "web access",
            "search",
            "internet",
            "providers",
            "route",
            "automatic",
            "fixed",
            "privacy",
            "exa",
            "searches",
            "reads",
        ],
    ),
    d(
        S::ImageGeneration,
        "Image Generation",
        &[
            "images",
            "image generation",
            "replicate",
            "fal",
            "openrouter",
            "flux",
            "nano banana",
            "seedream",
            "api keys",
        ],
    ),
    dt(
        S::RemoteAccess,
        "Connections",
        "Control this device",
        &[
            "aiden on the go",
            "remote access",
            "iphone",
            "ipad",
            "android",
            "connect my phone",
            "connect my tablet",
            "away from home",
            "tailscale",
            "local network",
            "pairing",
        ],
    ),
    d(
        S::PeerHosts,
        "Control other devices",
        &[
            "control other computers",
            "other devices",
            "multiple computers",
            "paired computers",
            "add device",
            "tailscale",
            "pairing",
        ],
    ),
    d(
        S::OtherApps,
        "Apps using Aiden",
        &[
            "mcp server",
            "model context protocol",
            "claude code",
            "codex",
            "other apps",
            "outside apps",
            "connect an app",
            "access token",
            "localhost",
        ],
    ),
    d(
        S::ScheduledTasks,
        "Scheduled tasks",
        &[
            "automation",
            "cron",
            "recurring",
            "background",
            "scripts",
            "notifications",
            "do this every day",
            "run later",
            "awake",
            "sleep",
            "caffeinate",
            "keep awake",
            "check back",
            "check-backs",
            "come back later",
            "while you're away",
        ],
    ),
    d(
        S::GeminiLive,
        "Aiden Live",
        &[
            "live",
            "voice assistant",
            "send button",
            "orb",
            "hotkey",
            "shortcut",
            "model",
            "access",
            "proactive",
            "beta",
        ],
    ),
    d(
        S::Approvals,
        "Approvals",
        &[
            "auto",
            "ask",
            "never ask",
            "approval mode",
            "approval model",
            "always allow",
            "allow for this chat",
            "remembered",
            "permissions",
            "revoke",
            "commands",
            "stop asking me",
            "chats can start other chats",
            "started chats",
            "child chats",
        ],
    ),
    d(
        S::AppControls,
        "Controls in chat",
        &["chat controls", "app controls", "agent app actions", "paired-device", "change settings from chat"],
    ),
    d(
        S::ComputerUse,
        "Computer Use",
        &[
            "desktop",
            "native apps",
            "accessibility",
            "screen recording",
            "beta",
            "control my computer",
            "see my screen",
            "permissions",
        ],
    ),
    dtp(
        S::Bots,
        "Bot messaging",
        "Bots",
        "Bot messaging",
        &["bot", "bots", "general", "message each other", "other bots", "bot to bot", "peers", "ask another bot"],
    ),
    d(
        S::BotComputers,
        "Bot computers",
        &["virtual machine", "vm", "lume", "linux", "debian", "xfce", "bot computer", "disk space", "apple silicon"],
    ),
    d(
        S::BotBubbles,
        "Bot bubbles",
        &["bubble", "bubbles", "chat heads", "heads", "floating", "float over apps", "on top", "mini chat", "edge"],
    ),
    d(
        S::Simulator,
        "Simulator",
        &[
            "ios",
            "iphone",
            "ipad",
            "simulator",
            "xcode",
            "devices",
            "agent-device",
            "npm",
            "paired macs",
            "floating",
            "auto-show",
        ],
    ),
    d(S::Memory, "Memory", &["remember", "facts", "recall", "workspace", "privacy"]),
    d(
        S::Voice,
        "Voice",
        &[
            "microphone",
            "audio",
            "transcription",
            "dictation",
            "use my voice",
            "microphone not working",
            "talk to aiden",
        ],
    ),
    d(
        S::Tts,
        "Text to Speech",
        &[
            "read aloud",
            "speaker",
            "speech output",
            "gemini",
            "voice design",
            "voice replication",
            "text to speech",
            "listen",
        ],
    ),
    d(
        S::Links,
        "Links",
        &["browser", "open links", "chat links", "external", "system browser", "aiden browser", "url"],
    ),
    d(S::Shortcut, "Keyboard shortcuts", &["hotkey", "command"]),
    d(
        S::Appearance,
        "Appearance",
        &[
            "theme",
            "light",
            "dark",
            "mode",
            "system",
            "chat width",
            "layout",
            "wide",
            "narrow",
            "quick chat",
            "floating",
        ],
    ),
    d(
        S::Notifications,
        "Notifications",
        &[
            "notifications",
            "previews",
            "privacy",
            "banners",
            "alerts",
            "screen share",
            "lock screen",
            "message previews",
        ],
    ),
    d(
        S::Storage,
        "Storage",
        &[
            "disk",
            "disk space",
            "disk usage",
            "storage",
            "gigabytes",
            "clean up",
            "cleanup",
            "worktrees",
            "unused worktrees",
            "chats",
            "delete a chat",
            "browser cache",
            "clear cache",
            "bot computers",
            "voice models",
            "logs",
            "free space",
            "hard drive",
        ],
    ),
    d(
        S::Experiments,
        "Experiments",
        &[
            "experimental",
            "beta",
            "preview",
            "labs",
            "chat bubbles",
            "turn cards",
            "bubbles",
            "cards",
            "magnetic",
            "outcome shelf",
        ],
    ),
    d(
        S::About,
        "About",
        &[
            "version",
            "build",
            "github",
            "repository",
            "app information",
            "update",
            "diagnostics",
            "logs",
            "reset",
            "onboarding",
            "restart",
        ],
    ),
];

/// A sidebar group (`origin/main` 4-group Settings map, #1140).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SettingsGroup {
    ModelsAi,
    ToolsExtensions,
    AutomationDevices,
    App,
}

impl SettingsGroup {
    /// The group heading.
    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Self::ModelsAi => "Models & AI",
            Self::ToolsExtensions => "Tools & Extensions",
            Self::AutomationDevices => "Automation & Devices",
            Self::App => "App",
        }
    }
}

/// `SETTINGS_GROUPS`.
pub const SETTINGS_GROUPS: [SettingsGroup; 4] =
    [SettingsGroup::ModelsAi, SettingsGroup::ToolsExtensions, SettingsGroup::AutomationDevices, SettingsGroup::App];

/// A sidebar page (main's 13-page Settings map, #1140 and #1197).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SettingsPageId {
    Models,
    Subagents,
    Memory,
    SkillsConnectors,
    WebMedia,
    VoiceSpeech,
    Approvals,
    DevicesBots,
    Connections,
    Preferences,
    Notifications,
    Experiments,
    StorageAbout,
}

impl SettingsPageId {
    /// The TS page id.
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::Models => "models",
            Self::Subagents => "subagents",
            Self::Memory => "memory",
            Self::SkillsConnectors => "skillsConnectors",
            Self::WebMedia => "webMedia",
            Self::VoiceSpeech => "voiceSpeech",
            Self::Approvals => "approvals",
            Self::DevicesBots => "devicesBots",
            Self::Connections => "connections",
            Self::Preferences => "preferences",
            Self::Notifications => "notifications",
            Self::Experiments => "experiments",
            Self::StorageAbout => "storageAbout",
        }
    }
}

/// One `SETTINGS_PAGES` entry (static table form).
#[derive(Debug, PartialEq, Eq)]
pub struct PageDef {
    pub id: SettingsPageId,
    pub title: &'static str,
    pub group: SettingsGroup,
    /// One section per tab; the first available tab is the page's default.
    pub tabs: &'static [SettingsSection],
    /// Sections that open a spot on the page instead of a tab.
    pub anchors: &'static [SettingsSection],
    /// Which tab holds an anchor when it does not live on the page's first tab.
    pub anchor_tabs: &'static [(SettingsSection, SettingsSection)],
}

use SettingsGroup as G;
use SettingsPageId as P;

const fn page(
    id: SettingsPageId,
    title: &'static str,
    group: SettingsGroup,
    tabs: &'static [SettingsSection],
    anchors: &'static [SettingsSection],
    anchor_tabs: &'static [(SettingsSection, SettingsSection)],
) -> PageDef {
    PageDef { id, title, group, tabs, anchors, anchor_tabs }
}

/// `SETTINGS_PAGES`, aligned with `origin/main` (#1140, #1124).
pub static SETTINGS_PAGES: &[PageDef] = &[
    page(P::Models, "Models & Providers", G::ModelsAi, &[S::Providers, S::AgentSlider, S::Limits], &[], &[]),
    page(P::Subagents, "Subagents", G::ModelsAi, &[S::SubagentModels, S::Subagents, S::SubagentWatchdog], &[], &[]),
    page(P::Memory, "Memory", G::ModelsAi, &[S::Memory], &[], &[]),
    page(P::SkillsConnectors, "Skills & Connectors", G::ToolsExtensions, &[S::Skills, S::Mcp, S::Hooks], &[], &[]),
    page(P::WebMedia, "Web & Media", G::ToolsExtensions, &[S::Websearch, S::ImageGeneration], &[], &[]),
    page(P::VoiceSpeech, "Voice & Speech", G::ToolsExtensions, &[S::Voice, S::Tts, S::GeminiLive], &[], &[]),
    page(
        P::Approvals,
        "Approvals & Automation",
        G::AutomationDevices,
        &[S::Approvals, S::AppControls, S::ScheduledTasks],
        &[],
        &[],
    ),
    page(
        P::DevicesBots,
        "Devices & Bots",
        G::AutomationDevices,
        &[S::ComputerUse, S::Bots, S::BotComputers, S::Simulator],
        &[S::BotBubbles],
        &[(S::BotBubbles, S::Bots)],
    ),
    page(P::Connections, "Connections", G::AutomationDevices, &[S::RemoteAccess, S::PeerHosts, S::OtherApps], &[], &[]),
    page(P::Preferences, "Preferences", G::App, &[S::Appearance, S::Shortcut], &[S::Links], &[]),
    page(P::Notifications, "Notifications", G::App, &[S::Notifications], &[], &[]),
    page(P::Experiments, "Experiments", G::App, &[S::Experiments], &[], &[]),
    page(P::StorageAbout, "Storage & About", G::App, &[S::Storage, S::About], &[], &[]),
];

/// A page as this host shows it: unavailable tabs removed, a merged page left with one tab
/// titled by that tab.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingsPage {
    pub id: SettingsPageId,
    pub title: &'static str,
    pub group: SettingsGroup,
    pub tabs: Vec<SettingsSection>,
    pub anchors: Vec<SettingsSection>,
    pub anchor_tabs: &'static [(SettingsSection, SettingsSection)],
}

impl From<&PageDef> for SettingsPage {
    fn from(def: &PageDef) -> Self {
        Self {
            id: def.id,
            title: def.title,
            group: def.group,
            tabs: def.tabs.to_vec(),
            anchors: def.anchors.to_vec(),
            anchor_tabs: def.anchor_tabs,
        }
    }
}

/// A set of sections.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct SectionSet(u64);

impl SectionSet {
    /// No sections.
    pub const EMPTY: Self = Self(0);
    /// Every section.
    pub const ALL: Self = Self((1u64 << SETTINGS_SECTIONS.len()) - 1);

    /// The set of `sections`.
    #[must_use]
    pub const fn of(sections: &[SettingsSection]) -> Self {
        let mut bits = 0;
        let mut i = 0;
        while i < sections.len() {
            bits |= sections[i].bit();
            i += 1;
        }
        Self(bits)
    }

    /// Whether `section` is in the set.
    #[must_use]
    pub const fn contains(self, section: SettingsSection) -> bool {
        self.0 & section.bit() != 0
    }
}

/// The sections the v0.1 Rust app has built (master plan, settings.md 1.2). Everything else is
/// hidden by the capability filter rather than shown stubbed (D10).
pub const V0_1_PORTED: SectionSet = SectionSet::of(&[S::Providers, S::Approvals, S::Appearance, S::Shortcut, S::About]);

/// `SettingsCapabilities`: the host features that hide sections.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SettingsCapabilities {
    pub computer_use: bool,
    pub devices: bool,
    pub bot_computers: bool,
    pub hooks: bool,
    /// Aiden's own MCP server for outside apps.
    pub mcp_server: bool,
    /// Aiden Live; `None` when the caller doesn't know, and the tab stays.
    pub gemini_live: Option<bool>,
    /// Bots on this host; `None` when the caller doesn't know, and the page stays.
    pub bots: Option<bool>,
    /// The sections the Rust port has built. [`SectionSet::ALL`] reproduces Electron exactly.
    pub ported: SectionSet,
}

impl SettingsCapabilities {
    /// Electron's capability set with every section ported (the TS tests' shape).
    #[must_use]
    pub const fn electron(
        computer_use: bool,
        devices: bool,
        bot_computers: bool,
        hooks: bool,
        mcp_server: bool,
    ) -> Self {
        Self {
            computer_use,
            devices,
            bot_computers,
            hooks,
            mcp_server,
            gemini_live: None,
            bots: None,
            ported: SectionSet::ALL,
        }
    }

    /// The v0.1 Rust app on `platform`: Computer Use, devices, Bot computers, Live and Bots are
    /// later milestones, and only [`V0_1_PORTED`] sections show.
    #[must_use]
    pub const fn v0_1() -> Self {
        Self {
            computer_use: false,
            devices: false,
            bot_computers: false,
            hooks: false,
            mcp_server: false,
            gemini_live: Some(false),
            bots: Some(false),
            ported: V0_1_PORTED,
        }
    }
}

/// `isSettingsSectionAvailable`, plus the port's `ported` gate.
#[must_use]
pub fn is_settings_section_available(section: SettingsSection, caps: &SettingsCapabilities) -> bool {
    caps.ported.contains(section)
        && (section != S::ComputerUse || caps.computer_use)
        && (section != S::Simulator || caps.devices)
        && (section != S::BotComputers || (caps.bots != Some(false) && caps.bot_computers))
        && (section != S::Hooks || caps.hooks)
        && (section != S::OtherApps || caps.mcp_server)
        && (section != S::GeminiLive || caps.gemini_live != Some(false))
        && (section != S::Bots || caps.bots != Some(false))
        && (section != S::BotBubbles || caps.bots != Some(false))
}

/// `availableSettingsDestinations`.
#[must_use]
pub fn available_settings_destinations(caps: &SettingsCapabilities) -> Vec<&'static Destination> {
    SETTINGS_DESTINATIONS.iter().filter(|d| is_settings_section_available(d.id, caps)).collect()
}

/// `pageFor`: the page that holds a section, as a tab or an anchor.
#[must_use]
pub fn page_for(section: SettingsSection) -> &'static PageDef {
    SETTINGS_PAGES
        .iter()
        .find(|p| p.tabs.contains(&section) || p.anchors.contains(&section))
        .unwrap_or(&SETTINGS_PAGES[0])
}

/// `isSettingsAnchor`.
#[must_use]
pub fn is_settings_anchor(section: SettingsSection) -> bool {
    page_for(section).anchors.contains(&section)
}

/// `settingsTabFor`: the tab a section shows (itself, its `anchorTab` when present, or the page's
/// first tab).
#[must_use]
pub fn settings_tab_for(tabs: &[SettingsSection], section: SettingsSection) -> SettingsSection {
    if tabs.contains(&section) {
        return section;
    }
    if let Some((_, anchor_tab)) = page_for(section).anchor_tabs.iter().find(|(anchor, _)| *anchor == section)
        && tabs.contains(anchor_tab)
    {
        return *anchor_tab;
    }
    tabs.first().copied().unwrap_or(section)
}

/// `settingsTabLabel`.
#[must_use]
pub fn settings_tab_label(section: SettingsSection) -> &'static str {
    let destination = section.destination();
    destination.tab_label.unwrap_or(destination.title)
}

/// `settingsPathLabel`: how a text names a settings place, such as
/// `Settings → Models & Providers → Providers`. The tab is left out where the page has no other
/// one or shares its name; `subpages` name what lies below it, blank ones skipped.
///
/// A fixed text may spell the result out: `tests/path_labels.rs` refuses any path in our sources
/// this function does not give.
#[must_use]
pub fn settings_path_label(section: SettingsSection, subpages: &[&str]) -> String {
    let page = page_for(section);
    let tab_label = settings_tab_label(section);
    let mut parts = vec!["Settings", page.title];
    if (page.tabs.len() > 1 || is_settings_anchor(section)) && tab_label != page.title {
        parts.push(tab_label);
    }
    parts.extend(subpages.iter().map(|subpage| subpage.trim()).filter(|subpage| !subpage.is_empty()));
    parts.join(" → ")
}

/// The command palette title for `section`: `palette_title` when set, else `settings_tab_label`.
#[must_use]
pub fn settings_palette_title(section: SettingsSection) -> &'static str {
    let destination = section.destination();
    destination.palette_title.unwrap_or_else(|| settings_tab_label(section))
}

/// The tabs `SETTINGS_PAGES` declares for a page, before capability and `ported` filtering
/// (`page.tabs.length` in TS `SettingsPageTabs`, which decides whether a `tabpanel` wraps the
/// page even when only one tab is available).
#[must_use]
pub fn declared_page_tabs(id: SettingsPageId) -> &'static [SettingsSection] {
    SETTINGS_PAGES.iter().find(|page| page.id == id).map_or(&[], |page| page.tabs)
}

/// `availableSettingsPages`: the sidebar for this host. Anchors this host can't show are
/// dropped as well.
#[must_use]
pub fn available_settings_pages(caps: &SettingsCapabilities) -> Vec<SettingsPage> {
    SETTINGS_PAGES
        .iter()
        .filter_map(|def| {
            let tabs: Vec<_> = def.tabs.iter().copied().filter(|t| is_settings_section_available(*t, caps)).collect();
            let first = *tabs.first()?;
            let merged = def.tabs.len() > 1 && tabs.len() == 1;
            Some(SettingsPage {
                id: def.id,
                title: if merged { settings_tab_label(first) } else { def.title },
                group: def.group,
                tabs,
                anchors: def.anchors.iter().copied().filter(|a| is_settings_section_available(*a, caps)).collect(),
                anchor_tabs: def.anchor_tabs,
            })
        })
        .collect()
}

/// `assistantSettingsPages`: page names the assistant may use, tabs and spots in brackets.
#[must_use]
pub fn assistant_settings_pages(caps: &SettingsCapabilities) -> Vec<String> {
    available_settings_pages(caps)
        .into_iter()
        .map(|page| {
            let tabs: &[SettingsSection] = if page.tabs.len() > 1 { &page.tabs } else { &[] };
            let parts: Vec<&str> = tabs.iter().chain(page.anchors.iter()).map(|s| settings_tab_label(*s)).collect();
            if parts.is_empty() { page.title.to_owned() } else { format!("{} ({})", page.title, parts.join(", ")) }
        })
        .collect()
}

/// `resolveSettingsSection`: the section a deep link really opens.
#[must_use]
pub fn resolve_settings_section(requested: Option<SettingsSection>, caps: &SettingsCapabilities) -> SettingsSection {
    let Some(requested) = requested else { return S::Providers };
    if is_settings_section_available(requested, caps) {
        return requested;
    }
    page_for(requested).tabs.iter().copied().find(|t| is_settings_section_available(*t, caps)).unwrap_or(S::Providers)
}

/// `matchesSettingsSearch`: every whitespace-separated term appears in the title, keywords or
/// description, in any order.
#[must_use]
pub fn matches_settings_search(title: &str, keywords: &[&str], search: &str, description: &str) -> bool {
    let lowered = search.to_lowercase();
    let terms: Vec<&str> = lowered.split_whitespace().collect();
    if terms.is_empty() {
        return true;
    }
    let mut haystack = String::from(title);
    for keyword in keywords {
        haystack.push(' ');
        haystack.push_str(keyword);
    }
    haystack.push(' ');
    haystack.push_str(description);
    let haystack = haystack.to_lowercase();
    terms.iter().all(|term| haystack.contains(term))
}

/// [`matches_settings_search`] over a destination.
#[must_use]
pub fn destination_matches(destination: &Destination, search: &str, description: &str) -> bool {
    matches_settings_search(destination.title, destination.keywords, search, description)
}

/// `matchingSettingsSections`: all sections on a page that match a search, in priority order:
/// sections whose own tab or anchor label matches come first, then sections matching via their
/// own keywords or description, then sections matching only via the parent page title.
/// For an empty search, returns the page's first tab (if any).
#[must_use]
pub fn matching_settings_sections(
    page: &SettingsPage,
    search: &str,
    describe: &dyn Fn(SettingsSection) -> String,
) -> Vec<SettingsSection> {
    if search.trim().is_empty() {
        return page.tabs.first().copied().into_iter().collect();
    }
    let sections: Vec<SettingsSection> = page.tabs.iter().chain(page.anchors.iter()).copied().collect();
    let matches = |section: SettingsSection, context: &str| {
        let description = format!("{} {} {}", settings_tab_label(section), describe(section), context);
        destination_matches(section.destination(), search, &description)
    };
    let named: Vec<SettingsSection> =
        sections.iter().copied().filter(|s| matches_settings_search(settings_tab_label(*s), &[], search, "")).collect();
    let direct: Vec<SettingsSection> =
        sections.iter().copied().filter(|s| !named.contains(s) && matches(*s, "")).collect();
    let via_page: Vec<SettingsSection> = sections
        .iter()
        .copied()
        .filter(|s| !named.contains(s) && !direct.contains(s) && matches(*s, page.title))
        .collect();
    named.into_iter().chain(direct).chain(via_page).collect()
}

/// `firstMatchingSettingsSection`: the section a sidebar row opens for a search, or `None`
/// when the page doesn't match. A tab named by the search wins, then a tab that matches on its
/// own, then the page title.
#[must_use]
pub fn first_matching_settings_section(
    page: &SettingsPage,
    search: &str,
    describe: &dyn Fn(SettingsSection) -> String,
) -> Option<SettingsSection> {
    matching_settings_sections(page, search, describe).into_iter().next()
}

/// `settingsLocation`: how moving to a section changes history.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SettingsLocation {
    pub section: SettingsSection,
    /// Replace the current entry (already in Settings), so Back to app leaves Settings.
    pub replace: bool,
    /// For an anchor, a fresh scroll request (`aidenSettingsAnchor: Date.now()`).
    pub anchor: Option<i64>,
}

/// `settingsLocation(section, from)` with `from_settings` = the current path is `/settings`.
#[must_use]
pub fn settings_location(section: SettingsSection, from_settings: bool, now_ms: i64) -> SettingsLocation {
    SettingsLocation { section, replace: from_settings, anchor: is_settings_anchor(section).then_some(now_ms) }
}
