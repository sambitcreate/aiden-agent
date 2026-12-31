//! The Bots-only sidebar (`renderer/main/bots/bot-sidebar.tsx`, `bot-sidebar-rows.ts`,
//! `bot-session-state.ts`, `bot-menu.tsx`, `bot-sidebar-preferences.ts`, `remote-bots.tsx`,
//! `remote-bots-section.tsx`, `remote-bot-seen.ts`, `bot-bubbles.ts`, `bot-routes.ts`,
//! `search-fold.ts`, `sidebar-chat-shortcuts.ts`).
//!
//! A real state machine plus its Rune view: back to Aiden, Search and Create on top; the pinned
//! Bot large above the rows; one row per Bot, newest activity first, whose face shows its live
//! turn, Needs you, unread dot and row menu (Pin/Unpin, Pause/Resume, bubble items, Delete); the
//! Bots on paired Macs; and Profile / Connect apps in the footer. Everything the desktop app needs
//! arrives through [`BotSidebarHost`] and [`BotSidebarEvent`]; no app crate dependency.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use aiden_icons::lucide;
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::overlay::{MenuEntry, MenuHandlers, MenuItem, MenuTone, menu};
use aiden_ui::components::shell::{SCROLLBAR_GUTTER, sidebar_list_item};
use aiden_ui::components::skeleton::pulsing;
use aiden_ui::components::text::{BadgeColor, Step, badge, empty_state};
use aiden_ui::pal::Tone;
use aiden_ui::shape::ShapeExt;
use aiden_ui::{Pal, Type};
use rune::{
    Align, Color, Current, Cx, El, HasPopup, Key, KeyEvent, Mods, ScrollSpec, Side, TextEdit, Tx, col, el, icon, row,
    text, text_input,
};

pub use aiden_shared::bots::remote_bot_seen::{
    RemoteBotListedRow, RemoteBotSeen, is_remote_bot_unread, with_remote_bot_host_listed, with_remote_bot_seen,
};
pub use aiden_shared::bots::routes::{bot_chat_route_bot_id, bot_route_bot_id, host_bot_chat_route_key, is_bots_path};
pub use aiden_shared::search_fold::{fold_for_search, matches_search};

use crate::Look;
use crate::bot_avatar::{BotAvatarProps, BotAvatarSize, bot_avatar};
use crate::sidebar_hint::shortcut_hint;
use crate::sidebar_preferences::{
    BotSidebarPreferences, BotSidebarPreferencesStore, SidebarPreferencesStorage, is_bot_unread,
};
use crate::sprite::{BotAvatar, BotAvatarActivityInput, BotAvatarActivityState, BotAvatarState};

/// `COMMAND_CHAT_SHORTCUT_LIMIT`.
pub const COMMAND_CHAT_SHORTCUT_LIMIT: usize = 9;
/// `COMMAND_CHAT_SHORTCUT_REVEAL_MS`.
pub const COMMAND_CHAT_SHORTCUT_REVEAL_MS: f64 = 500.0;
/// `BOT_WORKING_LINE`.
pub const BOT_WORKING_LINE: &str = "Thinking…";
/// `BOT_WAITING_LINE`.
pub const BOT_WAITING_LINE: &str = "Waiting for you";
/// `BOT_INTERRUPTED_ROW_LABEL`.
pub const BOT_INTERRUPTED_ROW_LABEL: &str = "Interrupted — tap to resume";
/// `BOT_PAUSED_ROW_LABEL`.
pub const BOT_PAUSED_ROW_LABEL: &str = "Paused";
/// `BOT_NEEDS_MODEL_LABEL`.
pub const BOT_NEEDS_MODEL_LABEL: &str = "Needs an AI model";
/// `BOT_UNAVAILABLE_LABEL`.
pub const BOT_UNAVAILABLE_LABEL: &str = "Bots are open in another Aiden window.";
/// `ROW_LINE_LIMIT`.
pub const ROW_LINE_LIMIT: usize = 80;
/// `REMOTE_BOT_PREVIEW_MAX`.
pub const REMOTE_BOT_PREVIEW_MAX: usize = 140;

// ---------------------------------------------------------------------------------------------
// Data model: Bots, live summaries, rows, lines and search.
// ---------------------------------------------------------------------------------------------

/// `BotSessionState` (main/services/bot-runtime/bot-session-service): what a Bot is doing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum BotSessionState {
    #[default]
    Idle,
    Running {
        submission_id: String,
    },
    Paused {
        since: i64,
        by: String,
        interrupted: Option<String>,
    },
    Interrupted {
        submission_id: String,
    },
    NeedsModel,
    Unavailable,
}

impl BotSessionState {
    /// The state kind (`BotSessionState["kind"]`).
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Running { .. } => "running",
            Self::Paused { .. } => "paused",
            Self::Interrupted { .. } => "interrupted",
            Self::NeedsModel => "needs_model",
            Self::Unavailable => "unavailable",
        }
    }

    pub fn running(submission_id: impl Into<String>) -> Self {
        Self::Running { submission_id: submission_id.into() }
    }

    pub fn paused(since: i64, by: impl Into<String>) -> Self {
        Self::Paused { since, by: by.into(), interrupted: None }
    }
}

/// How the newest turn ended when it failed or the person stopped it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BotTurnEnd {
    Failed,
    Stopped,
}

/// A Bot definition as the sidebar reads it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotDefinition {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub avatar: BotAvatar,
    pub updated_at: i64,
}

impl BotDefinition {
    pub fn new(id: impl Into<String>, name: impl Into<String>, description: Option<&str>, updated_at: i64) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            description: description.map(str::to_owned),
            avatar: BotAvatar::default(),
            updated_at,
        }
    }
}

/// `BotLiveSummary`: what main projects for one Bot's row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotLiveSummary {
    pub bot_id: String,
    pub preview: Option<String>,
    pub updated_at: Option<i64>,
    pub state: BotSessionState,
    pub needs_you: bool,
    pub last_reply_at: Option<i64>,
    pub last_turn_end: Option<BotTurnEnd>,
}

impl BotLiveSummary {
    pub fn idle(bot_id: impl Into<String>) -> Self {
        Self {
            bot_id: bot_id.into(),
            preview: None,
            updated_at: None,
            state: BotSessionState::Idle,
            needs_you: false,
            last_reply_at: None,
            last_turn_end: None,
        }
    }
}

/// `BotSidebarRow`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotSidebarRow {
    pub bot: BotDefinition,
    pub state: Option<BotSessionState>,
    pub preview: Option<String>,
    pub activity_at: i64,
    pub needs_you: bool,
    pub last_reply_at: Option<i64>,
    pub last_turn_end: Option<BotTurnEnd>,
}

/// `botSidebarRows`: one row per Bot, newest activity first (name breaks ties).
pub fn bot_sidebar_rows(bots: &[BotDefinition], summaries: &HashMap<String, BotLiveSummary>) -> Vec<BotSidebarRow> {
    let mut rows: Vec<BotSidebarRow> = bots
        .iter()
        .map(|bot| {
            let summary = summaries.get(&bot.id);
            BotSidebarRow {
                bot: bot.clone(),
                state: summary.map(|s| s.state.clone()),
                preview: summary.and_then(|s| s.preview.clone()).filter(|p| !p.is_empty()),
                activity_at: summary.and_then(|s| s.updated_at).unwrap_or(bot.updated_at),
                needs_you: summary.is_some_and(|s| s.needs_you),
                last_reply_at: summary.and_then(|s| s.last_reply_at),
                last_turn_end: summary.and_then(|s| s.last_turn_end),
            }
        })
        .collect();
    rows.sort_by(|a, b| {
        b.activity_at.cmp(&a.activity_at).then_with(|| {
            a.bot.name.to_lowercase().cmp(&b.bot.name.to_lowercase()).then_with(|| a.bot.name.cmp(&b.bot.name))
        })
    });
    rows
}

/// `botRowStatusLabel`.
pub fn bot_row_status_label(state: Option<&BotSessionState>) -> Option<&'static str> {
    match state?.kind() {
        "paused" => Some(BOT_PAUSED_ROW_LABEL),
        "interrupted" => Some(BOT_INTERRUPTED_ROW_LABEL),
        "needs_model" => Some(BOT_NEEDS_MODEL_LABEL),
        "unavailable" => Some(BOT_UNAVAILABLE_LABEL),
        _ => None,
    }
}

/// The kind of a Bot row's second line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BotRowLineKind {
    Working,
    Waiting,
    Status,
    Preview,
}

/// `BotRowLine`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotRowLine {
    pub kind: BotRowLineKind,
    pub text: String,
}

/// `botRowLine`: what the row's second line shows instead of the preview.
pub fn bot_row_line(row: &BotSidebarRow) -> Option<BotRowLine> {
    if row.needs_you {
        return Some(BotRowLine { kind: BotRowLineKind::Waiting, text: BOT_WAITING_LINE.to_owned() });
    }
    if row.state.as_ref().is_some_and(|s| matches!(s, BotSessionState::Running { .. })) {
        return Some(BotRowLine { kind: BotRowLineKind::Working, text: BOT_WORKING_LINE.to_owned() });
    }
    if let Some(status) = bot_row_status_label(row.state.as_ref()) {
        return Some(BotRowLine { kind: BotRowLineKind::Status, text: status.to_owned() });
    }
    row.preview.as_ref().map(|preview| BotRowLine { kind: BotRowLineKind::Preview, text: preview.clone() })
}

/// `boundedLine`: a row's message cut to a sentence's length.
pub fn bounded_line(text: &str) -> String {
    if text.chars().count() > ROW_LINE_LIMIT {
        let cut: String = text.chars().take(ROW_LINE_LIMIT - 1).collect();
        format!("{}…", cut.trim_end())
    } else {
        text.to_owned()
    }
}

/// `matchesBotSearch`: name, description or last-message preview.
pub fn matches_bot_search(row: &BotSidebarRow, query: &str) -> bool {
    matches_search(
        &[row.bot.name.as_str(), row.bot.description.as_deref().unwrap_or(""), row.preview.as_deref().unwrap_or("")],
        query,
    )
}

/// One plain line of another Mac's preview text (newlines and runs of spaces collapse).
pub fn plain_line(text: &str) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() > REMOTE_BOT_PREVIEW_MAX {
        let cut: String = collapsed.chars().take(REMOTE_BOT_PREVIEW_MAX.saturating_sub(1)).collect();
        format!("{}…", cut.trim_end())
    } else {
        collapsed
    }
}

// ---------------------------------------------------------------------------------------------
// Routes (`renderer/lib/bot-routes.ts`).
// ---------------------------------------------------------------------------------------------

/// `botChatPath`.
pub fn bot_chat_path(bot_id: &str) -> String {
    format!("/bots/{bot_id}/chat")
}

/// `sidebarChatNavigationTargets`: the chat above and below `active_chat_id`.
pub fn sidebar_chat_navigation_targets(
    bots: &[BotDefinition],
    active_bot_id: Option<&str>,
) -> (Option<BotDefinition>, Option<BotDefinition>) {
    let Some(index) = active_bot_id.and_then(|id| bots.iter().position(|bot| bot.id == id)) else {
        return (None, None);
    };
    let previous = index.checked_sub(1).and_then(|i| bots.get(i).cloned());
    let next = bots.get(index + 1).cloned();
    (previous, next)
}

/// `commandChatShortcutNumber`: the digit of an exact non-repeating Command+digit.
pub fn command_chat_shortcut_number(key: &str, mods: &Mods) -> Option<usize> {
    if !mods.cmd || mods.alt || mods.ctrl || mods.shift {
        return None;
    }
    let d = key.parse::<usize>().ok()?;
    (1..=9).contains(&d).then_some(d)
}

/// The chat command a key chord runs while the Bot list is focused (⌘1–9, ⇧⌘[ and ⇧⌘]).
pub fn bot_sidebar_chat_command(ev: &KeyEvent) -> Option<String> {
    match &ev.key {
        Key::Command(c) if ev.mods.cmd && !ev.mods.alt && !ev.mods.ctrl && !ev.mods.shift && c.is_ascii_digit() => {
            let n = c.to_digit(10)? as usize;
            (1..=9).contains(&n).then(|| format!("chat.jump.{n}"))
        }
        Key::Command('[') if ev.mods.cmd && ev.mods.shift => Some("chat.previous".to_owned()),
        Key::Text(t) if t == "[" && ev.mods.cmd && ev.mods.shift => Some("chat.previous".to_owned()),
        Key::Command(']') if ev.mods.cmd && ev.mods.shift => Some("chat.next".to_owned()),
        Key::Text(t) if t == "]" && ev.mods.cmd && ev.mods.shift => Some("chat.next".to_owned()),
        _ => None,
    }
}

// ---------------------------------------------------------------------------------------------
// Bubbles (`renderer/shared/bot-bubbles.ts`).
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BotBubbleHost {
    Overlay,
    Window,
    #[default]
    Off,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BotBubblePlacement {
    pub side: &'static str,
    pub y: f32,
    pub display_id: Option<i64>,
}

impl Default for BotBubblePlacement {
    fn default() -> Self {
        Self { side: "right", y: 0.2, display_id: None }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct BotBubble {
    pub bot_id: String,
    pub placement: BotBubblePlacement,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BotBubbleSettings {
    pub enabled: bool,
    pub float_over_apps: bool,
}

impl Default for BotBubbleSettings {
    fn default() -> Self {
        Self { enabled: true, float_over_apps: true }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct BotBubbleState {
    pub bubbles: Vec<BotBubble>,
    pub open_bot_id: Option<String>,
    pub recents: Vec<String>,
    pub settings: BotBubbleSettings,
    pub host: BotBubbleHost,
    pub float_over_apps_available: bool,
}

impl Default for BotBubbleState {
    fn default() -> Self {
        Self {
            bubbles: Vec::new(),
            open_bot_id: None,
            recents: Vec::new(),
            settings: BotBubbleSettings::default(),
            host: BotBubbleHost::Off,
            float_over_apps_available: false,
        }
    }
}

impl BotBubbleState {
    /// The state at `host` with no heads.
    pub fn at_host(host: BotBubbleHost) -> Self {
        Self { host, ..Self::default() }
    }
}

/// `isBotBubbled`.
pub fn is_bot_bubbled(state: &BotBubbleState, bot_id: &str) -> bool {
    state.bubbles.iter().any(|b| b.bot_id == bot_id)
}

// ---------------------------------------------------------------------------------------------
// Row menus.
// ---------------------------------------------------------------------------------------------

/// `BotMenuAction`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BotMenuAction {
    Pin,
    Pause,
    Unpause,
    Bubble,
    OpenBubble,
    BringBack,
    Delete,
}

impl BotMenuAction {
    /// `data`/command id used by the menu item.
    pub const fn id(self) -> &'static str {
        match self {
            Self::Pin => "pin",
            Self::Pause => "pause",
            Self::Unpause => "unpause",
            Self::Bubble => "bubble",
            Self::OpenBubble => "openBubble",
            Self::BringBack => "bringBack",
            Self::Delete => "delete",
        }
    }

    const fn icon(self, pinned: bool) -> &'static rune::Icon {
        match self {
            Self::Pin if pinned => &lucide::PIN_OFF,
            Self::Pin => &lucide::PIN,
            Self::Pause => &lucide::PAUSE,
            Self::Unpause => &lucide::PLAY,
            Self::Bubble => &lucide::MESSAGE_CIRCLE,
            Self::OpenBubble => &lucide::MESSAGE_CIRCLE_MORE,
            Self::BringBack => &lucide::APP_WINDOW,
            Self::Delete => &lucide::TRASH_2,
        }
    }
}

/// `botBubbleMenuItems`: which bubble items a Bot's menu shows.
pub fn bot_bubble_menu_items(state: &BotBubbleState, bot_id: &str) -> Vec<BotMenuAction> {
    if state.host == BotBubbleHost::Off {
        return Vec::new();
    }
    if is_bot_bubbled(state, bot_id) {
        vec![BotMenuAction::OpenBubble, BotMenuAction::BringBack]
    } else {
        vec![BotMenuAction::Bubble]
    }
}

/// One row-menu item: its action and visible label.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotMenuItem {
    pub action: BotMenuAction,
    pub label: String,
}

/// `BotMenuItems`: Pin/Unpin, Pause/Resume, the bubble items, then Delete Bot.
pub fn bot_menu_items(bot_id: &str, pinned: bool, paused: bool, bubbles: &BotBubbleState) -> Vec<BotMenuItem> {
    let mut items = vec![
        BotMenuItem { action: BotMenuAction::Pin, label: if pinned { "Unpin" } else { "Pin to top" }.to_owned() },
        BotMenuItem {
            action: if paused { BotMenuAction::Unpause } else { BotMenuAction::Pause },
            label: if paused { "Resume Bot" } else { "Pause Bot" }.to_owned(),
        },
    ];
    let recent = bubbles.recents.iter().any(|id| id == bot_id);
    for action in bot_bubble_menu_items(bubbles, bot_id) {
        let label = match action {
            BotMenuAction::Bubble => if recent { "Bubble again" } else { "Bubble" }.to_owned(),
            BotMenuAction::OpenBubble => "Open bubble".to_owned(),
            BotMenuAction::BringBack => "Bring back to window".to_owned(),
            _ => continue,
        };
        items.push(BotMenuItem { action, label });
    }
    items.push(BotMenuItem { action: BotMenuAction::Delete, label: "Delete Bot".to_owned() });
    items
}

// ---------------------------------------------------------------------------------------------
// Paired Macs' Bots (`renderer/lib/hosts/new-chat-targets.ts`, `remote-bots.tsx`,
// `remote-bots-section.tsx`, `remote-bot-seen.ts`).
// ---------------------------------------------------------------------------------------------

/// `PeerHostView`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeerHostView {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub features: Vec<String>,
    pub capabilities: Vec<String>,
}

/// `PeerSupervisorState`'s kind, as availability reads it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PeerStatusKind {
    Connected,
    Backoff,
    Blocked,
    Connecting,
}

/// `PeerHostStatus`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeerHostStatus {
    pub host_id: String,
    pub generation: i64,
    pub kind: PeerStatusKind,
    pub feed: String,
    pub stale: bool,
}

/// `RemoteBotPhotoAsset`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteBotPhotoAsset {
    pub asset_revision: String,
    pub byte_size: u64,
}

/// A Bot avatar appearance on a feed row: its semantic recipe and optional photo.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PeerFeedBotAvatar {
    pub semantic: Option<BotAvatar>,
    pub asset: Option<RemoteBotPhotoAsset>,
}

/// One Bot row in a paired Mac's feed (`PeerFeedRow`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeerFeedBotRow {
    pub id: String,
    pub name: String,
    pub purpose: Option<String>,
    pub avatar: Option<PeerFeedBotAvatar>,
    pub session_state: Option<String>,
    pub needs_you: bool,
    pub summarized: bool,
    pub last_reply_at: Option<String>,
    pub preview: Option<String>,
}

impl PeerFeedBotRow {
    pub fn new(id: impl Into<String>, name: impl Into<String>, session_state: Option<&str>) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            purpose: None,
            avatar: None,
            session_state: session_state.map(str::to_owned),
            needs_you: false,
            summarized: false,
            last_reply_at: None,
            preview: None,
        }
    }
}

/// `PeerHostFeedSnapshot` (the Bot subset the sidebar reads).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeerHostFeed {
    pub host_id: String,
    pub epoch: Option<String>,
    pub sequence: i64,
    pub stale: bool,
    pub bots: Vec<PeerFeedBotRow>,
}

impl PeerHostFeed {
    pub fn new(host_id: impl Into<String>, bots: Vec<PeerFeedBotRow>) -> Self {
        Self { host_id: host_id.into(), epoch: Some("e1".to_owned()), sequence: 1, stale: false, bots }
    }
}

/// `PeerHostFeedChange`'s Bot-relevant cases.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PeerHostFeedChange {
    Reset { bots: Vec<PeerFeedBotRow> },
    BotUpsert(PeerFeedBotRow),
    BotRemove(String),
    Stale(bool),
}

/// `PeerHostFeedMessage` on `remote:host-feed`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteHostFeedMessage {
    pub host_id: String,
    pub epoch: Option<String>,
    pub sequence: i64,
    pub change: PeerHostFeedChange,
}

/// What the host supplies for paired Macs on mount (`useRemoteBots`'s queries).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RemoteBotsData {
    pub hosts: Vec<PeerHostView>,
    pub statuses: Vec<PeerHostStatus>,
    pub feeds: HashMap<String, PeerHostFeed>,
}

/// `SidebarHostAvailability`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SidebarHostAvailability {
    Online,
    Connecting,
    Offline,
    Blocked,
}

/// `SidebarHost`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SidebarHost {
    pub id: String,
    pub label: String,
    pub availability: SidebarHostAvailability,
    pub blocked_reason: Option<String>,
}

/// `NewChatMachine`: a paired host's sidebar row plus why it can't open Bot chats now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewChatMachine {
    pub host: SidebarHost,
    pub disabled_reason: Option<String>,
}

/// `RemoteBotChoice`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteBotChoice {
    pub id: String,
    pub name: String,
    pub purpose: Option<String>,
    pub avatar: Option<BotAvatar>,
    pub working: bool,
    pub needs_you: bool,
    /// `"paused"`, `"interrupted"` or `"needs_model"`.
    pub status: Option<String>,
    pub preview: Option<String>,
    pub last_reply_at: Option<i64>,
    pub photo: Option<RemoteBotPhotoAsset>,
    pub summarized: bool,
}

/// `RemoteBotGroup`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteBotGroup {
    pub host: NewChatMachine,
    pub bots: Vec<RemoteBotChoice>,
}

fn host_availability(status: Option<&PeerHostStatus>) -> (SidebarHostAvailability, Option<String>) {
    match status.map(|s| s.kind) {
        Some(PeerStatusKind::Connected) => (SidebarHostAvailability::Online, None),
        Some(PeerStatusKind::Backoff) => (SidebarHostAvailability::Offline, None),
        Some(PeerStatusKind::Blocked) => (SidebarHostAvailability::Blocked, Some("blocked".to_owned())),
        _ => (SidebarHostAvailability::Connecting, None),
    }
}

/// `sidebarHosts`: enabled paired hosts in registry order, with unique-name suffixes.
pub fn sidebar_hosts(views: &[PeerHostView], statuses: &[PeerHostStatus]) -> Vec<SidebarHost> {
    let enabled: Vec<&PeerHostView> = views.iter().filter(|view| view.enabled).collect();
    let name_of = |view: &PeerHostView| {
        let trimmed = view.name.trim();
        if trimmed.is_empty() { "Paired computer".to_owned() } else { trimmed.to_owned() }
    };
    let mut counts: HashMap<String, usize> = HashMap::new();
    counts.insert("this mac".to_owned(), 1);
    counts.insert("this computer".to_owned(), 1);
    for view in &enabled {
        *counts.entry(name_of(view).to_lowercase()).or_default() += 1;
    }
    enabled
        .into_iter()
        .map(|view| {
            let name = name_of(view);
            let shared = counts.get(&name.to_lowercase()).copied().unwrap_or(0) > 1;
            let label = if shared {
                let tail: String = view.id.chars().rev().take(4).collect::<Vec<_>>().into_iter().rev().collect();
                format!("{name} ({tail})")
            } else {
                name
            };
            let status = statuses.iter().find(|status| status.host_id == view.id);
            let (availability, blocked_reason) = host_availability(status);
            SidebarHost { id: view.id.clone(), label, availability, blocked_reason }
        })
        .collect()
}

/// `hostSharesBotSessions`: the host serves durable Bot sessions and granted all four Bot/chat grants.
pub fn host_shares_bot_sessions(view: &PeerHostView) -> bool {
    view.features.iter().any(|f| f == "bot-durable-session-v1")
        && ["bot:read", "bot:write", "chat:read", "chat:write"]
            .iter()
            .all(|grant| view.capabilities.iter().any(|cap| cap == grant))
}

fn remote_host_capabilities(view: &PeerHostView) -> HashSet<&'static str> {
    let features: HashSet<&str> = view.features.iter().map(String::as_str).collect();
    let grants: HashSet<&str> = view.capabilities.iter().map(String::as_str).collect();
    let mut caps = HashSet::new();
    if grants.contains("chat:write") {
        caps.insert("send");
        caps.insert("createChat");
    }
    if grants.contains("chat:write") && grants.contains("bot:write") && grants.contains("bot:read") {
        caps.insert("botChats");
    }
    let _ignored = features;
    caps
}

fn unavailable_reason(
    host: &SidebarHost,
    view: Option<&PeerHostView>,
    capability: &str,
    action: &str,
) -> Option<String> {
    let view = view?;
    if !remote_host_capabilities(view).contains(capability) {
        return Some(format!("{} hasn't allowed this Mac to {action}.", host.label));
    }
    if host.availability == SidebarHostAvailability::Online {
        return None;
    }
    Some(match host.availability {
        SidebarHostAvailability::Connecting => {
            format!("Still connecting to {}. Try again once it is online.", host.label)
        }
        SidebarHostAvailability::Offline => {
            format!("{} is offline. Nothing is sent until it is back online.", host.label)
        }
        SidebarHostAvailability::Blocked => {
            format!("{} needs to be paired again before it can be controlled.", host.label)
        }
        SidebarHostAvailability::Online => unreachable!(),
    })
}

/// Parse an RFC 3339 timestamp to epoch milliseconds.
pub fn parse_rfc3339_ms(value: &str) -> Option<i64> {
    let value = value.trim();
    let (date, rest) = value.split_once('T').or_else(|| value.split_once(' '))?;
    let mut d = date.split('-');
    let year: i64 = d.next()?.parse().ok()?;
    let month: i64 = d.next()?.parse().ok()?;
    let day: i64 = d.next()?.parse().ok()?;
    let time_part = rest.trim_end_matches('Z');
    let (time_part, frac) = match time_part.split_once('.') {
        Some((t, f)) => (t, Some(f)),
        None => (time_part, None),
    };
    let mut t = time_part.split(':');
    let hour: i64 = t.next()?.parse().ok()?;
    let minute: i64 = t.next()?.parse().ok()?;
    let second: i64 = t.next()?.parse().ok()?;
    // Days from civil date (Howard Hinnant's algorithm).
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    let millis = frac
        .map(|f| {
            let digits: String = f.chars().take(3).collect();
            let mut n: i64 = digits.parse().unwrap_or(0);
            for _ in digits.len()..3 {
                n *= 10;
            }
            n
        })
        .unwrap_or(0);
    Some(((days * 24 + hour) * 60 + minute) * 60 * 1000 + second * 1000 + millis)
}

fn remote_photo_asset(row: &PeerFeedBotRow) -> Option<RemoteBotPhotoAsset> {
    let asset = row.avatar.as_ref()?.asset.as_ref()?;
    let valid_rev = (1..=128).contains(&asset.asset_revision.len())
        && asset.asset_revision.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'));
    (valid_rev && asset.byte_size > 0).then(|| asset.clone())
}

/// `remoteBotGroups`: each paired host's Bots, grouped by host.
pub fn remote_bot_groups(data: &RemoteBotsData) -> Vec<RemoteBotGroup> {
    let by_id: HashMap<&str, &PeerHostView> = data.hosts.iter().map(|v| (v.id.as_str(), v)).collect();
    let mut groups = Vec::new();
    for host in sidebar_hosts(&data.hosts, &data.statuses) {
        let feed = data.feeds.get(&host.id);
        let host_online = host.availability == SidebarHostAvailability::Online && feed.is_some_and(|f| !f.stale);
        let bots: Vec<RemoteBotChoice> = feed
            .map(|f| {
                f.bots
                    .iter()
                    .map(|row| {
                        let purpose =
                            row.purpose.as_deref().map(str::trim).filter(|p| !p.is_empty()).map(str::to_owned);
                        let semantic = row.avatar.as_ref().and_then(|a| a.semantic.clone());
                        let preview = row.preview.as_deref().map(plain_line).filter(|p| !p.is_empty());
                        let last_reply_at =
                            row.last_reply_at.as_deref().and_then(parse_rfc3339_ms).filter(|at| *at > 0);
                        let photo = remote_photo_asset(row);
                        RemoteBotChoice {
                            id: row.id.clone(),
                            name: {
                                let n = row.name.trim();
                                if n.is_empty() { "Untitled Bot".to_owned() } else { n.to_owned() }
                            },
                            purpose,
                            avatar: semantic,
                            working: host_online && row.session_state.as_deref() == Some("running"),
                            needs_you: row.needs_you,
                            status: match row.session_state.as_deref() {
                                Some(s @ ("paused" | "interrupted" | "needs_model")) => Some(s.to_owned()),
                                _ => None,
                            },
                            preview,
                            last_reply_at,
                            photo,
                            summarized: row.summarized,
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();
        let view = by_id.get(host.id.as_str()).copied();
        if bots.is_empty() {
            if let Some(view) = view
                && view.features.iter().any(|f| f == "bot-durable-session-v1")
                && !view.capabilities.iter().any(|c| c == "bot:read")
            {
                let computer = if cfg!(target_os = "macos") { "Mac" } else { "computer" };
                groups.push(RemoteBotGroup {
                    host: NewChatMachine {
                        disabled_reason: Some(format!(
                            "To use {}'s Bots here, pair this {computer} with it again.",
                            host.label
                        )),
                        host,
                    },
                    bots,
                });
            }
            continue;
        }
        let disabled_reason = unavailable_reason(&host, view, "botChats", "start Bot chats");
        groups.push(RemoteBotGroup { host: NewChatMachine { host, disabled_reason }, bots });
    }
    groups
}

/// `remoteBotGroupsMatching`: the Bots that match the sidebar's search; a Mac with none is left out.
pub fn remote_bot_groups_matching(groups: &[RemoteBotGroup], query: &str) -> Vec<RemoteBotGroup> {
    let searching = !query.trim().is_empty();
    groups
        .iter()
        .filter_map(|group| {
            let bots: Vec<RemoteBotChoice> = group
                .bots
                .iter()
                .filter(|bot| matches_search(&[bot.name.as_str(), bot.purpose.as_deref().unwrap_or("")], query))
                .cloned()
                .collect();
            if !bots.is_empty() || (!searching && group.host.disabled_reason.is_some()) {
                Some(RemoteBotGroup { host: group.host.clone(), bots })
            } else {
                None
            }
        })
        .collect()
}

/// A paired Mac's Bot's line, in the order local rows use.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteBotLine {
    pub kind: BotRowLineKind,
    pub text: String,
    pub spoken: String,
}

/// `remoteBotLine`.
pub fn remote_bot_line(bot: &RemoteBotChoice) -> Option<RemoteBotLine> {
    if bot.needs_you {
        return Some(RemoteBotLine {
            kind: BotRowLineKind::Waiting,
            text: BOT_WAITING_LINE.to_owned(),
            spoken: "needs you".to_owned(),
        });
    }
    if bot.working {
        return Some(RemoteBotLine {
            kind: BotRowLineKind::Working,
            text: BOT_WORKING_LINE.to_owned(),
            spoken: "working".to_owned(),
        });
    }
    if let Some(status) = bot.status.as_deref() {
        let (text, spoken) = match status {
            "paused" => (BOT_PAUSED_ROW_LABEL, "paused"),
            "interrupted" => (BOT_INTERRUPTED_ROW_LABEL, "interrupted"),
            "needs_model" => (BOT_NEEDS_MODEL_LABEL, "needs an AI model"),
            _ => return None,
        };
        return Some(RemoteBotLine { kind: BotRowLineKind::Status, text: text.to_owned(), spoken: spoken.to_owned() });
    }
    bot.preview.as_deref().filter(|p| !p.is_empty()).map(|preview| RemoteBotLine {
        kind: BotRowLineKind::Preview,
        text: preview.to_owned(),
        spoken: preview.to_owned(),
    })
}

// ---------------------------------------------------------------------------------------------
// Host boundary and store state.
// ---------------------------------------------------------------------------------------------

/// Answer to a `bots:list` read: immediate, or pending until the host calls back.
pub enum ListReply {
    Ready(Result<Vec<BotDefinition>, String>),
    Pending(u64),
}

/// Answer to a `bots:live:summary` read.
pub enum SummaryReply {
    Ready(BotLiveSummary),
    Pending(u64),
}

/// Answer to opening a legacy paired host's Bot chat (`createBotChat`).
pub enum RemoteOpenReply {
    Ready(Result<String, String>),
    Pending(u64),
}

/// Everything the Bot sidebar asks of the app/main process. A host in the desktop app wires
/// these to IPC; tests feed the same fixtures through it.
pub trait BotSidebarHost {
    fn profile_name(&mut self) -> Option<String> {
        None
    }

    /// `bots:list`.
    fn list_bots(&mut self, request_id: u64) -> ListReply {
        let _ignored = request_id;
        ListReply::Ready(Ok(Vec::new()))
    }

    /// Try again: starts the Bots once more if they could not start.
    fn retry_startup(&mut self) {}

    /// `bots:live:summary`.
    fn live_summary(&mut self, bot_id: &str, read_id: u64) -> SummaryReply {
        let _ignored = read_id;
        SummaryReply::Ready(BotLiveSummary::idle(bot_id))
    }

    /// `bots:pause` / `bots:unpause`.
    fn pause_bot(&mut self, _bot_id: &str) -> Result<BotSessionState, String> {
        Ok(BotSessionState::paused(0, "mac"))
    }

    fn unpause_bot(&mut self, _bot_id: &str) -> Result<BotSessionState, String> {
        Ok(BotSessionState::Idle)
    }

    /// `bots:delete`.
    fn delete_bot(&mut self, bot_id: &str) -> Result<(), String> {
        let _ignored = bot_id;
        Ok(())
    }

    /// Paired Macs' registry, status and feed rows.
    fn remote_bots_data(&mut self) -> RemoteBotsData {
        RemoteBotsData::default()
    }

    /// `remote:peerCall` `botAvatar` (bytes for one paired Mac Bot's photo).
    fn remote_bot_photo(&mut self, host_id: &str, bot_id: &str, asset_revision: &str) -> Option<Vec<u8>> {
        let _ignored = (host_id, bot_id, asset_revision);
        None
    }

    /// `remote:peerCall` `createBotChat` for a legacy paired host.
    fn open_remote_bot_chat(&mut self, host_id: &str, bot_id: &str, request_id: u64) -> RemoteOpenReply {
        let _ignored = (host_id, bot_id, request_id);
        RemoteOpenReply::Ready(Err("That Bot's chat could not be opened.".to_owned()))
    }

    /// `bots:bubbles:state`.
    fn bubbles_state(&mut self) -> BotBubbleState {
        BotBubbleState::default()
    }

    fn bubbles_bring_back(&mut self, bot_id: &str) -> BotBubbleState {
        let _ignored = bot_id;
        BotBubbleState::default()
    }

    fn bubbles_bubble(&mut self, bot_id: &str, source_rect: Option<[f32; 4]>) -> BotBubbleState {
        let _ignored = (bot_id, source_rect);
        BotBubbleState::default()
    }

    fn bubbles_open(&mut self, bot_id: &str) -> BotBubbleState {
        let _ignored = bot_id;
        BotBubbleState::default()
    }
}

/// Notifications the desktop forwards to the sidebar.
#[derive(Clone, Debug, PartialEq)]
pub enum BotSidebarEvent {
    BotsAttention { bot_id: String },
    BotsChanged { bot_id: Option<String>, session: Option<BotSessionState>, deleted: bool },
    RemoteHostFeed(RemoteHostFeedMessage),
    BubblesChanged(BotBubbleState),
}

/// A row's menu, open for one Bot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenRowMenu {
    pub bot_id: String,
    /// The item the keys or the pointer are on.
    pub highlighted: Option<usize>,
    /// The trigger key focus returns to when the menu closes.
    pub trigger: String,
    /// The point in the window that was right-clicked; none under the trigger.
    pub at: Option<(i32, i32)>,
}

/// The Bot being deleted, with the rows around it in screen order for focus return.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeleteState {
    pub bot_id: String,
    pub bot_name: String,
    pub neighbours: Vec<String>,
}

/// The row props `sameRowProps` memoizes on (`renderer/main/bots/bot-sidebar.tsx`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotRowProps {
    pub bot: BotDefinition,
    pub state: Option<BotSessionState>,
    pub preview: Option<String>,
    pub needs_you: bool,
    pub last_turn_end: Option<BotTurnEnd>,
    pub selected: bool,
    pub unread: bool,
    pub pinned: bool,
    pub shortcut: Option<String>,
    pub shortcut_shown: bool,
}

/// `sameRowProps`: a row re-renders only when what it shows changes.
pub fn same_row_props(previous: &BotRowProps, next: &BotRowProps) -> bool {
    previous.bot == next.bot
        && previous.state == next.state
        && previous.preview == next.preview
        && previous.needs_you == next.needs_you
        && previous.last_turn_end == next.last_turn_end
        && previous.selected == next.selected
        && previous.unread == next.unread
        && previous.pinned == next.pinned
        && previous.shortcut == next.shortcut
        && previous.shortcut_shown == next.shortcut_shown
}

/// An unresolved pending read the sidebar is waiting on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingRead {
    pub bot_id: String,
    pub read_id: u64,
}

/// A local Bot's decoded profile photo.
#[derive(Clone)]
pub struct LocalBotPhoto {
    pub url: String,
    pub pixels: rune::Pixels,
}

/// A remote photo read for one Bot at one avatar revision.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemotePhotoState {
    pub revision: String,
    pub src: Option<String>,
}

/// The Bot sidebar's state machine and view model.
pub struct BotSidebarState {
    host: Box<dyn BotSidebarHost>,
    pub prefs: BotSidebarPreferencesStore,
    pub prefs_snapshot: BotSidebarPreferences,
    pub dark: bool,
    pub route: String,
    pub last_non_bot_route: String,
    pub location_search_section: Option<String>,
    // Bots list & summaries (React Query caches).
    pub bots_data: Option<Vec<BotDefinition>>,
    pub list_fetching: bool,
    pub list_error: Option<String>,
    latest_list_request: u64,
    pub summaries: HashMap<String, BotLiveSummary>,
    latest_summary_read: HashMap<String, u64>,
    next_read: u64,
    pub pending_summaries: Vec<PendingRead>,
    // View state.
    pub search_edit: TextEdit,
    pub search_open: bool,
    pub search_focused: bool,
    pub menu: Option<OpenRowMenu>,
    pub delete: Option<DeleteState>,
    pub create_open: bool,
    /// The Create menu's item the keys or the pointer are on.
    pub create_highlighted: Option<usize>,
    pub create_dialog: Option<String>,
    pub shortcuts_shown: bool,
    pub preferred_row: Option<String>,
    pub focus_request: Option<String>,
    pub profile_name: Option<String>,
    pub profile_loaded: bool,
    // Avatar activity per local Bot.
    pub avatars: HashMap<String, BotAvatarActivityState>,
    pub clock_ms: i64,
    /// The profile photo of each local Bot that has one.
    pub local_photos: HashMap<String, LocalBotPhoto>,
    // Bubbles.
    pub bubbles: BotBubbleState,
    // Paired Macs.
    pub remote_hosts: Vec<PeerHostView>,
    pub remote_statuses: Vec<PeerHostStatus>,
    pub remote_feeds: HashMap<String, PeerHostFeed>,
    pub remote_seen: RemoteBotSeen,
    pub opening_remote: Option<String>,
    latest_remote_open: u64,
    pub pending_remote_opens: Vec<(u64, String, String)>,
    pub remote_photos: HashMap<String, RemotePhotoState>,
    pub remote_photo_requests: Vec<(String, String, String)>,
    // Diagnostics for the last failed action.
    pub last_error: Option<String>,
}

/// Fresh in-memory preferences storage (useful for tests and a session-only fallback).
#[derive(Clone, Debug, Default)]
pub struct MemoryPreferencesStorage {
    pub value: Rc<std::cell::RefCell<Option<String>>>,
}

impl MemoryPreferencesStorage {
    pub fn new(raw: Option<&str>) -> Self {
        Self { value: Rc::new(std::cell::RefCell::new(raw.map(str::to_owned))) }
    }

    pub fn raw(&self) -> Option<String> {
        self.value.borrow().clone()
    }
}

impl SidebarPreferencesStorage for MemoryPreferencesStorage {
    fn get_item(&self, key: &str) -> Option<String> {
        if key == crate::sidebar_preferences::BOT_SIDEBAR_PREFERENCES_KEY { self.value.borrow().clone() } else { None }
    }

    fn set_item(&self, key: &str, value: &str) -> Result<(), String> {
        if key == crate::sidebar_preferences::BOT_SIDEBAR_PREFERENCES_KEY {
            *self.value.borrow_mut() = Some(value.to_owned());
            Ok(())
        } else {
            Err("unknown key".to_owned())
        }
    }
}

impl BotSidebarState {
    /// A sidebar over `host`, reading preferences from `storage` with `now` as the clock.
    pub fn new(
        host: Box<dyn BotSidebarHost>,
        storage: Rc<dyn SidebarPreferencesStorage>,
        now: Rc<dyn Fn() -> i64>,
    ) -> Self {
        let prefs = BotSidebarPreferencesStore::new(storage, now);
        Self {
            host,
            prefs,
            prefs_snapshot: BotSidebarPreferences::default(),
            dark: false,
            route: "/bots".to_owned(),
            last_non_bot_route: "/".to_owned(),
            location_search_section: None,
            bots_data: None,
            list_fetching: false,
            list_error: None,
            latest_list_request: 0,
            summaries: HashMap::new(),
            latest_summary_read: HashMap::new(),
            next_read: 0,
            pending_summaries: Vec::new(),
            search_edit: TextEdit::new(""),
            search_open: false,
            search_focused: false,
            menu: None,
            delete: None,
            create_open: false,
            create_highlighted: None,
            create_dialog: None,
            shortcuts_shown: false,
            preferred_row: None,
            focus_request: None,
            profile_name: None,
            profile_loaded: false,
            avatars: HashMap::new(),
            clock_ms: 0,
            local_photos: HashMap::new(),
            bubbles: BotBubbleState::default(),
            remote_hosts: Vec::new(),
            remote_statuses: Vec::new(),
            remote_feeds: HashMap::new(),
            remote_seen: RemoteBotSeen::default(),
            opening_remote: None,
            latest_remote_open: 0,
            pending_remote_opens: Vec::new(),
            remote_photos: HashMap::new(),
            remote_photo_requests: Vec::new(),
            last_error: None,
        }
    }

    /// A sidebar with in-memory preferences preloaded with `raw`.
    pub fn with_host(host: Box<dyn BotSidebarHost>, raw_prefs: Option<&str>, now: Rc<dyn Fn() -> i64>) -> Self {
        Self::new(host, Rc::new(MemoryPreferencesStorage::new(raw_prefs)), now)
    }

    /// The current route's pathname.
    pub fn set_route(&mut self, pathname: &str) {
        self.route = pathname.to_owned();
        self.remember_route(pathname);
        self.mark_current_chat_viewed();
    }

    /// `rememberRoute`: remembers the last page outside Bots.
    pub fn remember_route(&mut self, href: &str) {
        let path = href.split(['?', '#']).next().unwrap_or(href);
        if !is_bots_path(path) {
            self.last_non_bot_route = href.to_owned();
        }
    }

    /// `lastNonBotRoute`.
    pub fn last_non_bot_route(&self) -> &str {
        &self.last_non_bot_route
    }

    /// Mounts the sidebar: subscribes to preferences, writes the start record once, loads the
    /// Bots, paired Macs' Bots, bubbles and the profile name.
    pub fn mount(&mut self) {
        let _ignored = self.prefs.mount(|| {});
        self.refresh_prefs();
        if !self.profile_loaded {
            self.profile_name = self.host.profile_name();
            self.profile_loaded = true;
        }
        let remote = self.host.remote_bots_data();
        self.remote_hosts = remote.hosts;
        self.remote_statuses = remote.statuses;
        self.remote_feeds = remote.feeds;
        self.bubbles = self.host.bubbles_state();
        self.mark_remote_hosts_listed();
        self.sync_remote_photos();
        self.load_bots();
    }

    fn refresh_prefs(&mut self) {
        self.prefs_snapshot = self.prefs.snapshot();
    }

    /// The current search text.
    pub fn query(&self) -> &str {
        self.search_edit.text.as_str()
    }

    /// Sets the search query.
    pub fn set_query(&mut self, query: &str) {
        self.search_edit.replace_text(query);
    }

    // ---- Bots list and summaries -------------------------------------------------------------

    /// Starts a `bots:list` read (`bots.refetch` / invalidation).
    pub fn load_bots(&mut self) {
        self.latest_list_request += 1;
        let request_id = self.latest_list_request;
        self.list_fetching = true;
        match self.host.list_bots(request_id) {
            ListReply::Ready(result) => self.complete_bots_list(request_id, result),
            ListReply::Pending(_) => {}
        }
    }

    /// Retries a failed or refreshing list (`Try again`).
    pub fn retry_bots(&mut self) {
        self.host.retry_startup();
        self.load_bots();
    }

    /// Applies the answer to a `bots:list` read; an older answer is ignored.
    pub fn complete_bots_list(&mut self, request_id: u64, result: Result<Vec<BotDefinition>, String>) {
        if request_id != self.latest_list_request {
            return;
        }
        self.list_fetching = false;
        match result {
            Ok(bots) => {
                self.list_error = None;
                let live_ids: HashSet<String> = bots.iter().map(|b| b.id.clone()).collect();
                // Prune only on a settled, successful read.
                if self.prefs.prune(&live_ids) {
                    self.refresh_prefs();
                }
                let existing_summaries: HashSet<String> = self.summaries.keys().cloned().collect();
                self.bots_data = Some(bots.clone());
                for bot in &bots {
                    if !existing_summaries.contains(&bot.id) {
                        self.start_summary_read(&bot.id);
                    }
                }
                self.sync_avatars();
            }
            Err(message) => {
                self.list_error = Some(message);
                // Keep bots_data when a refresh fails.
            }
        }
    }

    /// `refreshBots` for an invalidation (keeps the current rows while loading).
    pub fn refresh_bots(&mut self) {
        self.load_bots();
    }

    /// Starts one Bot's live-summary read (`bots:live:summary`).
    pub fn start_summary_read(&mut self, bot_id: &str) -> u64 {
        self.next_read += 1;
        let read_id = self.next_read;
        self.latest_summary_read.insert(bot_id.to_owned(), read_id);
        match self.host.live_summary(bot_id, read_id) {
            SummaryReply::Ready(summary) => self.complete_summary_read(bot_id, read_id, summary),
            SummaryReply::Pending(_) => {
                self.pending_summaries.push(PendingRead { bot_id: bot_id.to_owned(), read_id });
            }
        }
        read_id
    }

    /// Applies the answer to one summary read. An older answer never replaces a newer one, and
    /// is dropped entirely.
    pub fn complete_summary_read(&mut self, bot_id: &str, read_id: u64, summary: BotLiveSummary) {
        self.pending_summaries.retain(|p| !(p.bot_id == bot_id && p.read_id == read_id));
        if self.latest_summary_read.get(bot_id).copied() != Some(read_id) {
            return;
        }
        self.summaries.insert(bot_id.to_owned(), summary);
        self.sync_avatar(bot_id);
        if bot_chat_route_bot_id(&self.route).as_deref() == Some(bot_id) {
            let reply = self.summaries.get(bot_id).and_then(|s| s.last_reply_at);
            if self.prefs.mark_viewed(bot_id, reply) {
                self.refresh_prefs();
            }
        }
    }

    /// A Bot deleted: drops its pin, view and summary cache.
    fn forget_bot_local_state(&mut self, bot_id: &str) {
        if self.prefs.forget(bot_id) {
            self.refresh_prefs();
        }
        self.summaries.remove(bot_id);
        self.latest_summary_read.remove(bot_id);
        self.avatars.remove(bot_id);
        if self.preferred_row.as_deref() == Some(bot_id) {
            self.preferred_row = None;
        }
        if self.menu.as_ref().is_some_and(|m| m.bot_id == bot_id) {
            self.menu = None;
        }
    }

    /// Handles main's notification (`bots:changed`, `bots:attention`, `remote:host-feed`, bubbles).
    pub fn handle_event(&mut self, event: BotSidebarEvent) {
        match event {
            BotSidebarEvent::BotsAttention { bot_id } => {
                self.start_summary_read(&bot_id);
            }
            BotSidebarEvent::BotsChanged { bot_id, session, deleted } => {
                if let Some(id) = bot_id {
                    if deleted {
                        self.forget_bot_local_state(&id);
                    }
                    if session.is_some() {
                        // A session state change re-reads only that Bot's row.
                        self.start_summary_read(&id);
                    } else {
                        // Any other change naming a Bot re-reads that Bot and the list.
                        self.refresh_bots();
                        self.start_summary_read(&id);
                    }
                } else {
                    // An unnamed change re-reads everything.
                    self.refresh_bots();
                    if let Some(bots) = self.bots_data.clone() {
                        for bot in &bots {
                            self.start_summary_read(&bot.id);
                        }
                    }
                }
            }
            BotSidebarEvent::RemoteHostFeed(message) => {
                self.apply_remote_feed_message(message);
            }
            BotSidebarEvent::BubblesChanged(state) => {
                self.bubbles = state;
            }
        }
    }

    // ---- Preferences & row view model --------------------------------------------------------

    fn bot_route_id(&self) -> Option<String> {
        bot_route_bot_id(&self.route).or_else(|| bot_chat_route_bot_id(&self.route))
    }

    fn mark_current_chat_viewed(&mut self) {
        let Some(bot_id) = bot_chat_route_bot_id(&self.route) else { return };
        let reply = self.summaries.get(&bot_id).and_then(|s| s.last_reply_at);
        if self.prefs.mark_viewed(&bot_id, reply) {
            self.refresh_prefs();
        }
    }

    /// All local rows in activity order.
    pub fn rows(&self) -> Vec<BotSidebarRow> {
        let bots = self.bots_data.as_deref().unwrap_or(&[]);
        bot_sidebar_rows(bots, &self.summaries)
    }

    /// Whether the Bots load is still pending with no data yet.
    pub fn is_loading(&self) -> bool {
        self.bots_data.is_none() && self.list_error.is_none()
    }

    /// Whether a refresh failed while rows were already shown.
    pub fn is_refresh_failed(&self) -> bool {
        self.list_error.is_some() && self.bots_data.is_some()
    }

    /// Whether the search has text.
    pub fn is_searching(&self) -> bool {
        !self.query().trim().is_empty()
    }

    /// The pinned Bot's row, unless the person is searching.
    pub fn pinned_row(&self) -> Option<BotSidebarRow> {
        if self.is_searching() {
            return None;
        }
        let pinned = self.prefs_snapshot.pinned_bot_id.as_deref()?;
        self.rows().into_iter().find(|row| row.bot.id == pinned)
    }

    /// Rows in the list (the pinned Bot is shown large above, not listed twice; search matches).
    pub fn visible_rows(&self) -> Vec<BotSidebarRow> {
        let pinned = self.pinned_row().map(|row| row.bot.id.clone());
        self.rows()
            .into_iter()
            .filter(|row| pinned.as_deref() != Some(row.bot.id.as_str()) && matches_bot_search(row, self.query()))
            .collect()
    }

    /// The rows in screen order: the pinned Bot first, then the list.
    pub fn visible_ids(&self) -> Vec<String> {
        let mut ids = Vec::new();
        if let Some(pinned) = self.pinned_row() {
            ids.push(pinned.bot.id);
        }
        ids.extend(self.visible_rows().into_iter().map(|row| row.bot.id));
        ids
    }

    /// Whether a local Bot row is selected (`aria-current="page"`).
    pub fn is_selected(&self, bot_id: &str) -> bool {
        self.bot_route_id().as_deref() == Some(bot_id)
    }

    /// Whether a local row is unread: not the open Bot, and a reply newer than seen/since.
    pub fn is_unread(&self, row: &BotSidebarRow) -> bool {
        !self.is_selected(&row.bot.id) && is_bot_unread(&self.prefs_snapshot, &row.bot.id, row.last_reply_at)
    }

    /// Whether a local Bot row is pinned.
    pub fn is_pinned(&self, bot_id: &str) -> bool {
        self.prefs_snapshot.pinned_bot_id.as_deref() == Some(bot_id)
    }

    /// The ⌘-number shortcut hint for a row (if it has one).
    pub fn shortcut_for(&self, bot_id: &str) -> Option<String> {
        let ordered: Vec<String> = self.visible_ids();
        let index = ordered.iter().position(|id| id == bot_id)?;
        (index < COMMAND_CHAT_SHORTCUT_LIMIT).then(|| format!("⌘{}", index + 1))
    }

    /// The props the row at `bot_id` renders with.
    pub fn row_props(&self, bot_id: &str) -> Option<BotRowProps> {
        let rows = self.rows();
        let row = rows.into_iter().find(|r| r.bot.id == bot_id)?;
        Some(BotRowProps {
            bot: row.bot.clone(),
            state: row.state.clone(),
            preview: row.preview.clone(),
            needs_you: row.needs_you,
            last_turn_end: row.last_turn_end,
            selected: self.is_selected(bot_id),
            unread: self.is_unread(&row),
            pinned: self.is_pinned(bot_id),
            shortcut: self.shortcut_for(bot_id),
            shortcut_shown: self.shortcuts_shown,
        })
    }

    /// The accessible name of a local row.
    pub fn row_label(&self, row: &BotSidebarRow, unread: bool, bubbled: bool) -> String {
        let mut parts = vec![row.bot.name.clone()];
        if bubbled {
            parts.push("Bubble".to_owned());
        }
        if row.needs_you {
            parts.push("Needs you".to_owned());
            if unread {
                parts.push("Unread".to_owned());
            }
        } else if unread {
            parts.push("Unread".to_owned());
        }
        parts.join(" ")
    }

    /// The row's one-line description (`aria-describedby` / `aria-description`).
    pub fn row_description(row: &BotSidebarRow) -> Option<String> {
        bot_row_line(row).map(|line| bounded_line(&line.text))
    }

    // ---- Avatar activity ---------------------------------------------------------------------

    fn avatar_input(row: &BotSidebarRow) -> BotAvatarActivityInput<'_> {
        BotAvatarActivityInput {
            session: row.state.as_ref().map(BotSessionState::kind),
            phase: None,
            awaiting_person: row.needs_you,
            failed: row.last_turn_end == Some(BotTurnEnd::Failed),
            stopped: row.last_turn_end == Some(BotTurnEnd::Stopped),
        }
    }

    fn sync_avatar(&mut self, bot_id: &str) {
        let Some(row) = self.rows().into_iter().find(|r| r.bot.id == bot_id) else { return };
        let input = Self::avatar_input(&row);
        let now = self.clock_ms;
        if let Some(activity) = self.avatars.get_mut(bot_id) {
            activity.update(input, now);
            activity.advance_to(now);
        } else {
            let mut activity = BotAvatarActivityState::new(input, now);
            activity.advance_to(now);
            self.avatars.insert(bot_id.to_owned(), activity);
        }
    }

    fn sync_avatars(&mut self) {
        let ids: Vec<String> = self.bots_data.as_deref().unwrap_or(&[]).iter().map(|b| b.id.clone()).collect();
        for id in ids {
            self.sync_avatar(&id);
        }
    }

    /// Advances the avatar clock to `now_ms` (the app calls this on its frame/poll clock).
    pub fn tick(&mut self, now_ms: i64) {
        self.clock_ms = now_ms;
        let ids: Vec<String> = self.bots_data.as_deref().unwrap_or(&[]).iter().map(|b| b.id.clone()).collect();
        for id in &ids {
            self.sync_avatar(id);
        }
        for id in ids {
            if let Some(activity) = self.avatars.get_mut(&id) {
                activity.advance_to(now_ms);
            }
        }
    }

    /// When a face next changes by itself.
    pub fn next_face_change(&self) -> Option<i64> {
        self.avatars.values().filter_map(BotAvatarActivityState::deadline).min()
    }

    /// Advances the avatar clock by `delta_ms`.
    pub fn advance_clock(&mut self, delta_ms: i64) {
        self.tick(self.clock_ms + delta_ms);
    }

    /// What a local row's face currently shows.
    pub fn face_state(&self, bot_id: &str) -> BotAvatarState {
        self.avatars.get(bot_id).map_or(BotAvatarState::Idle, BotAvatarActivityState::current)
    }

    // ---- Navigation --------------------------------------------------------------------------

    /// `navigate` to a path within the app.
    pub fn navigate_to(&mut self, path: &str) {
        self.set_route(path);
        self.menu = None;
        self.focus_request = None;
    }

    /// Opens a local Bot's chat; opening the already-open Bot is a no-op.
    pub fn open_bot(&mut self, bot_id: &str) {
        if bot_chat_route_bot_id(&self.route).as_deref() == Some(bot_id) {
            return;
        }
        self.navigate_to(&bot_chat_path(bot_id));
    }

    /// ‹ returns to the last page outside Bots.
    pub fn go_back(&mut self) {
        let target = self.last_non_bot_route.clone();
        self.navigate_to(&target);
    }

    /// Footer Profile.
    pub fn open_profile(&mut self) {
        self.navigate_to("/profile");
    }

    /// Footer Connect apps.
    pub fn open_connect_apps(&mut self) {
        self.navigate_to("/settings");
        self.location_search_section = Some("mcp".to_owned());
    }

    // ---- Search ------------------------------------------------------------------------------

    /// Opens the search field (focus lands on it).
    pub fn open_search(&mut self) {
        self.search_open = true;
    }

    /// Closes the search field and clears the query.
    pub fn close_search(&mut self) {
        self.set_query("");
        self.search_open = false;
        self.search_focused = false;
        self.focus_request = Some(SEARCH_BUTTON_KEY.to_owned());
    }

    /// Clears the search text and keeps the field open.
    pub fn clear_query(&mut self) {
        self.set_query("");
        self.focus_request = Some(SEARCH_INPUT_KEY.to_owned());
    }

    /// Escape in the search field: clears text first, then closes and returns focus to Search.
    pub fn search_escape(&mut self) -> Option<String> {
        if !self.query().is_empty() {
            self.set_query("");
            return None;
        }
        self.close_search();
        Some(SEARCH_BUTTON_KEY.to_owned())
    }

    // ---- Row menus, delete dialog ------------------------------------------------------------

    /// Opens one row's menu. `trigger` is where focus returns when it closes.
    pub fn open_row_menu(&mut self, bot_id: &str) {
        self.open_menu_at(bot_id, row_key(bot_id));
    }

    /// Opens a row's menu under its ••• button.
    fn open_more_menu(&mut self, bot_id: &str) {
        self.open_menu_at(bot_id, more_key(bot_id));
    }

    fn open_menu_at(&mut self, bot_id: &str, trigger: String) {
        self.menu = Some(OpenRowMenu { bot_id: bot_id.to_owned(), highlighted: None, trigger, at: None });
        self.delete = None;
        self.create_open = false;
    }

    /// Whether a menu or the delete question of the sidebar is open.
    #[must_use]
    pub const fn layer_open(&self) -> bool {
        self.menu.is_some() || self.create_open || self.delete.is_some()
    }

    /// Closes the open row menu.
    pub fn close_menu(&mut self) {
        if let Some(menu) = self.menu.take() {
            self.focus_request = Some(menu.trigger);
        }
    }

    /// The row-menu items for one Bot.
    pub fn menu_items_for(&self, bot_id: &str) -> Vec<BotMenuItem> {
        let row = self.rows().into_iter().find(|r| r.bot.id == bot_id);
        let paused =
            row.as_ref().and_then(|r| r.state.as_ref()).is_some_and(|s| matches!(s, BotSessionState::Paused { .. }));
        bot_menu_items(bot_id, self.is_pinned(bot_id), paused, &self.bubbles)
    }

    /// Runs one row-menu action for `bot_id`.
    pub fn perform_row_action(&mut self, bot_id: &str, action: BotMenuAction) {
        self.menu = None;
        match action {
            BotMenuAction::Pin => {
                self.prefs.toggle_pin(bot_id);
                self.refresh_prefs();
            }
            BotMenuAction::Pause => match self.host.pause_bot(bot_id) {
                Ok(state) => self.apply_session_state(bot_id, state),
                Err(err) => self.last_error = Some(err),
            },
            BotMenuAction::Unpause => match self.host.unpause_bot(bot_id) {
                Ok(state) => self.apply_session_state(bot_id, state),
                Err(err) => self.last_error = Some(err),
            },
            BotMenuAction::Bubble => {
                let open = bot_chat_route_bot_id(&self.route).as_deref() == Some(bot_id);
                let source_rect = open.then_some([0.0, 0.0, 0.0, 0.0]);
                self.bubbles = self.host.bubbles_bubble(bot_id, source_rect);
            }
            BotMenuAction::OpenBubble => {
                self.bubbles = self.host.bubbles_open(bot_id);
            }
            BotMenuAction::BringBack => {
                self.bubbles = self.host.bubbles_bring_back(bot_id);
            }
            BotMenuAction::Delete => {
                self.start_delete(bot_id);
            }
        }
    }

    fn apply_session_state(&mut self, bot_id: &str, state: BotSessionState) {
        let bath = format!("{bot_id}-local");
        let _ignored = bath;
        let entry = self.summaries.entry(bot_id.to_owned()).or_insert_with(|| BotLiveSummary::idle(bot_id));
        entry.state = state;
        self.sync_avatar(bot_id);
    }

    /// Opens the delete confirmation for `bot_id`, remembering its on-screen neighbours.
    pub fn start_delete(&mut self, bot_id: &str) {
        let Some(row) = self.rows().into_iter().find(|r| r.bot.id == bot_id) else { return };
        let ids = self.visible_ids();
        let at = ids.iter().position(|id| id == bot_id);
        let neighbours = match at {
            Some(at) => {
                let mut after: Vec<String> = ids[at + 1..].to_vec();
                let mut before: Vec<String> = ids[..at].iter().rev().cloned().collect();
                after.append(&mut before);
                after
            }
            None => Vec::new(),
        };
        self.menu = None;
        self.delete = Some(DeleteState { bot_id: bot_id.to_owned(), bot_name: row.bot.name, neighbours });
    }

    /// The key focus should land on after the delete dialog closes (cancel or confirm).
    pub fn delete_return_focus_key(&self) -> Option<String> {
        let deleting = self.delete.as_ref()?;
        let ids = self.visible_ids();
        for id in std::iter::once(&deleting.bot_id).chain(deleting.neighbours.iter()) {
            if ids.iter().any(|visible| visible == id) {
                return Some(row_key(id));
            }
        }
        Some(CREATE_BUTTON_KEY.to_owned())
    }

    /// Cancel in the delete dialog: closes it and returns focus to the row.
    pub fn cancel_delete(&mut self) -> Option<String> {
        let key = self.delete_return_focus_key();
        self.delete = None;
        self.focus_request = key.clone();
        key
    }

    /// Confirms the delete: calls `bots:delete`, drops the Bot's local state and preferences, and
    /// leaves its own chat page for `/bots`. Returns the element key focus should land on.
    pub fn confirm_delete(&mut self) -> Option<String> {
        let deleting = self.delete.take()?;
        if let Err(err) = self.host.delete_bot(&deleting.bot_id) {
            self.last_error = Some(err);
            self.delete = Some(deleting);
            return None;
        }
        if let Some(bots) = self.bots_data.as_mut() {
            bots.retain(|bot| bot.id != deleting.bot_id);
        }
        self.forget_bot_local_state(&deleting.bot_id);
        self.delete = None;
        if bot_route_bot_id(&self.route).as_deref() == Some(deleting.bot_id.as_str()) {
            self.set_route("/bots");
        }
        // Focus goes to the nearest remaining row on screen (below, then above), else Create.
        let key = {
            let ids = self.visible_ids();
            std::iter::once(&deleting.bot_id)
                .chain(deleting.neighbours.iter())
                .find(|id| ids.iter().any(|visible| visible == &**id))
                .map(|id| row_key(id))
                .unwrap_or_else(|| CREATE_BUTTON_KEY.to_owned())
        };
        self.focus_request = Some(key.clone());
        Some(key)
    }

    // ---- Roving rows and chat keys -----------------------------------------------------------

    /// The row holding the list's single Tab stop: the preferred row while listed, else the
    /// open Bot, else the first row.
    pub fn row_tab_stop(&self) -> Option<String> {
        let ids = self.visible_ids();
        if let Some(preferred) = &self.preferred_row
            && ids.iter().any(|id| id == preferred)
        {
            return Some(preferred.clone());
        }
        if let Some(open) = self.bot_route_id()
            && ids.iter().any(|id| id == &open)
        {
            return Some(open);
        }
        ids.into_iter().next()
    }

    /// Whether a row is the list's Tab stop (`tabindex="0"`).
    pub fn row_tab_stop_flag(&self, bot_id: &str) -> bool {
        self.row_tab_stop().as_deref() == Some(bot_id)
    }

    /// The names of rows that are Tab stops (one at most), for roving checks.
    pub fn row_tab_stops(&self) -> Vec<String> {
        let stop = self.row_tab_stop();
        self.rows()
            .into_iter()
            .filter(|row| stop.as_deref() == Some(row.bot.id.as_str()))
            .map(|row| row.bot.name)
            .collect()
    }

    /// Remembers the row the person focused (the roving preferred stop).
    pub fn focus_row(&mut self, bot_id: &str) {
        if self.visible_ids().iter().any(|id| id == bot_id) {
            self.preferred_row = Some(bot_id.to_owned());
        }
    }

    /// Arrow/Home/End roving within the local rows; returns the row key to focus.
    pub fn roving_target(&self, bot_id: &str, key: &Key) -> Option<String> {
        let ids = self.visible_ids();
        let index = ids.iter().position(|id| id == bot_id)?;
        let target = match key {
            Key::Down => ids.get(index + 1).or_else(|| ids.get(index))?,
            Key::Up => ids.get(index.saturating_sub(1))?,
            Key::Home => ids.first()?,
            Key::End => ids.last()?,
            _ => return None,
        };
        Some(row_key(target))
    }

    /// The handle for a row's key events (roving, Shift+F10, Menu key).
    pub fn handle_row_key(&mut self, bot_id: &str, ev: &KeyEvent, tx: &mut Tx) -> bool {
        let context_key = ev.key == Key::ContextMenu
            || (matches!(ev.key, Key::Function(10)) && ev.mods.shift && !ev.mods.cmd && !ev.mods.alt && !ev.mods.ctrl);
        if context_key {
            self.open_row_menu(bot_id);
            tx.focus(MENU_KEY, false);
            return true;
        }
        if ev.mods.shift || ev.mods.cmd || ev.mods.alt || ev.mods.ctrl {
            return false;
        }
        if let Some(target) = self.roving_target(bot_id, &ev.key) {
            if let Some(id) = target.strip_prefix("bot-row-") {
                self.focus_row(id);
            }
            tx.focus(target, true);
            return true;
        }
        false
    }

    /// The Bot a chat command (`chat.jump.N`, `chat.previous`, `chat.next`) goes to now, if any.
    pub fn chat_command_target(&self, command_id: &str) -> Option<String> {
        let ordered: Vec<BotDefinition> = self
            .visible_ids()
            .into_iter()
            .filter_map(|id| self.bots_data.as_ref()?.iter().find(|b| b.id == id).cloned())
            .collect();
        if let Some(n) = command_id.strip_prefix("chat.jump.").and_then(|n| n.parse::<usize>().ok()) {
            let within = (1..=COMMAND_CHAT_SHORTCUT_LIMIT).contains(&n);
            return within.then(|| ordered.get(n - 1).map(|bot| bot.id.clone())).flatten();
        }
        let current = bot_route_bot_id(&self.route).or_else(|| bot_chat_route_bot_id(&self.route));
        let (previous, next) = sidebar_chat_navigation_targets(&ordered, current.as_deref());
        match command_id {
            "chat.previous" => previous.map(|bot| bot.id),
            "chat.next" => next.map(|bot| bot.id),
            _ => None,
        }
    }

    /// Runs a chat command (`chat.jump.N`, `chat.previous`, `chat.next`). Returns whether it ran.
    pub fn run_command(&mut self, command_id: &str) -> bool {
        let Some(bot_id) = self.chat_command_target(command_id) else { return false };
        self.open_bot(&bot_id);
        true
    }

    // ---- Paired Macs -------------------------------------------------------------------------

    fn mark_remote_hosts_listed(&mut self) {
        let groups = remote_bot_groups(&RemoteBotsData {
            hosts: self.remote_hosts.clone(),
            statuses: self.remote_statuses.clone(),
            feeds: self.remote_feeds.clone(),
        });
        let mut next = self.remote_seen.clone();
        for group in &groups {
            let rows: Vec<RemoteBotListedRow> = group
                .bots
                .iter()
                .map(|bot| RemoteBotListedRow {
                    last_reply_at: bot.last_reply_at,
                    preview: None,
                    summarized: bot.summarized,
                })
                .collect();
            next = with_remote_bot_host_listed(&next, &group.host.host.id, &rows);
        }
        self.remote_seen = next;
    }

    /// Replaces paired Macs' data (a query refetch) and syncs baseline/photo reads.
    pub fn set_remote_data(&mut self, data: RemoteBotsData) {
        self.remote_hosts = data.hosts;
        self.remote_statuses = data.statuses;
        self.remote_feeds = data.feeds;
        self.mark_remote_hosts_listed();
        self.sync_remote_photos();
    }

    /// Replaces one host's feed snapshot (query cache update).
    pub fn set_remote_feed(&mut self, feed: PeerHostFeed) {
        self.remote_feeds.insert(feed.host_id.clone(), feed);
        self.mark_remote_hosts_listed();
        self.sync_remote_photos();
    }

    fn apply_remote_feed_message(&mut self, message: RemoteHostFeedMessage) {
        let feed = self.remote_feeds.entry(message.host_id.clone()).or_insert_with(|| PeerHostFeed {
            host_id: message.host_id.clone(),
            epoch: None,
            sequence: 0,
            stale: false,
            bots: Vec::new(),
        });
        if message.epoch.is_some() && feed.epoch != message.epoch {
            feed.epoch = message.epoch.clone();
        }
        feed.sequence = feed.sequence.max(message.sequence);
        match message.change {
            PeerHostFeedChange::Reset { bots } => feed.bots = bots,
            PeerHostFeedChange::BotUpsert(row) => {
                if let Some(existing) = feed.bots.iter_mut().find(|b| b.id == row.id) {
                    *existing = row;
                } else {
                    feed.bots.push(row);
                }
            }
            PeerHostFeedChange::BotRemove(id) => feed.bots.retain(|b| b.id != id),
            PeerHostFeedChange::Stale(stale) => feed.stale = stale,
        }
        self.mark_remote_hosts_listed();
        self.sync_remote_photos();
    }

    /// All paired Macs' Bot groups before search narrows them.
    pub fn remote_groups(&self) -> Vec<RemoteBotGroup> {
        remote_bot_groups(&RemoteBotsData {
            hosts: self.remote_hosts.clone(),
            statuses: self.remote_statuses.clone(),
            feeds: self.remote_feeds.clone(),
        })
    }

    /// The paired Macs' groups matching the current search.
    pub fn remote_groups_shown(&self) -> Vec<RemoteBotGroup> {
        remote_bot_groups_matching(&self.remote_groups(), self.query())
    }

    fn sync_remote_photos(&mut self) {
        let groups = self.remote_groups();
        for group in &groups {
            let host_id = &group.host.host.id;
            for bot in &group.bots {
                let Some(asset) = &bot.photo else { continue };
                let key = format!("{host_id}/{}", bot.id);
                if let Some(photo) = self.remote_photos.get(&key)
                    && photo.revision == asset.asset_revision
                {
                    continue;
                }
                let read = self.host.remote_bot_photo(host_id, &bot.id, &asset.asset_revision);
                self.remote_photo_requests.push((host_id.clone(), bot.id.clone(), asset.asset_revision.clone()));
                let src = read.map(|bytes| format!("data:image/png;base64,{}", base64_encode(&bytes)));
                self.remote_photos.insert(key, RemotePhotoState { revision: asset.asset_revision.clone(), src });
            }
        }
    }

    /// The loaded photo data URL for a remote Bot, when its current revision has one.
    pub fn remote_photo(&self, host_id: &str, bot_id: &str, asset_revision: &str) -> Option<&str> {
        let key = format!("{host_id}/{bot_id}");
        self.remote_photos
            .get(&key)
            .filter(|photo| photo.revision == asset_revision)
            .and_then(|photo| photo.src.as_deref())
    }

    /// Opens a paired Mac's Bot. Old hosts create a workspace chat through `createBotChat`; the
    /// person's latest pick wins, and picking the Bot already opening leaves that open in charge.
    pub fn open_remote_bot(&mut self, host_id: &str, bot_id: &str) {
        let Some(view) = self.remote_hosts.iter().find(|h| h.id == host_id && h.enabled).cloned() else { return };
        let key = format!("{host_id}/{bot_id}");
        if host_shares_bot_sessions(&view) {
            self.latest_remote_open += 1;
            self.opening_remote = None;
            self.navigate_to(&format!("/host/{host_id}/bots/{bot_id}/chat"));
            return;
        }
        if self.opening_remote.as_deref() == Some(key.as_str()) {
            return;
        }
        self.latest_remote_open += 1;
        let request = self.latest_remote_open;
        self.opening_remote = Some(key.clone());
        self.pending_remote_opens.push((request, host_id.to_owned(), bot_id.to_owned()));
        match self.host.open_remote_bot_chat(host_id, bot_id, request) {
            RemoteOpenReply::Ready(Ok(chat_id)) => self.complete_remote_open(request, Ok(chat_id)),
            RemoteOpenReply::Ready(Err(err)) => self.complete_remote_open(request, Err(err)),
            RemoteOpenReply::Pending(_) => {}
        }
    }

    /// Applies the answer to `createBotChat`; only the latest pick navigates.
    pub fn complete_remote_open(&mut self, request_id: u64, result: Result<String, String>) {
        let host_id =
            self.pending_remote_opens.iter().find(|(id, _, _)| *id == request_id).map(|(_, host, _)| host.clone());
        self.pending_remote_opens.retain(|(id, _, _)| *id != request_id);
        if request_id != self.latest_remote_open {
            return;
        }
        self.opening_remote = None;
        match result {
            Ok(chat_id) => {
                if let Some(host_id) = host_id {
                    self.navigate_to(&format!("/host/{host_id}/chat/{chat_id}"));
                }
            }
            Err(message) => self.last_error = Some(message),
        }
    }

    /// Whether a remote Bot row is busy opening.
    pub fn remote_row_busy(&self, host_id: &str, bot_id: &str) -> bool {
        self.opening_remote.as_deref() == Some(format!("{host_id}/{bot_id}").as_str())
    }

    /// Whether a remote Bot row is the open chat.
    pub fn remote_row_selected(&self, host_id: &str, bot_id: &str) -> bool {
        host_bot_chat_route_key(&self.route).as_deref() == Some(format!("{host_id}/{bot_id}").as_str())
    }

    /// Whether a remote Bot row shows an unread dot.
    pub fn remote_row_unread(&self, host_id: &str, bot: &RemoteBotChoice) -> bool {
        !self.remote_row_selected(host_id, &bot.id)
            && is_remote_bot_unread(&self.remote_seen, host_id, &bot.id, bot.last_reply_at)
    }

    /// The Bots row's search query filtering description? Visible for tests.
    pub fn profile_label(&self) -> String {
        match self.profile_name.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
            Some(name) => format!("{name}, Profile"),
            None => "Profile".to_owned(),
        }
    }

    /// The profile initial (`ProfileFace`).
    pub fn profile_initial(&self) -> Option<String> {
        let name = self.profile_name.as_deref()?.trim();
        name.chars().next().map(|c| c.to_uppercase().collect())
    }
}

fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        out.push(TABLE[(b[0] >> 2) as usize] as char);
        out.push(TABLE[(((b[0] & 0x03) << 4) | (b[1] >> 4)) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[(((b[1] & 0x0f) << 2) | (b[2] >> 6)) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(b[2] & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------
// Element keys, markers.
// ---------------------------------------------------------------------------------------------

pub const NAV_KEY: &str = "bots-nav";
pub const LIST_KEY: &str = "bots-list";
pub const SEARCH_BUTTON_KEY: &str = "bots-search-button";
pub const SEARCH_INPUT_KEY: &str = "bots-search";
pub const BACK_KEY: &str = "bots-back";
pub const CREATE_BUTTON_KEY: &str = "bots-create";
pub const RETRY_KEY: &str = "bots-retry";
pub const PROFILE_KEY: &str = "bots-profile";
pub const CONNECT_APPS_KEY: &str = "bots-connect-apps";
pub const MENU_KEY: &str = "bot-menu";
pub const DELETE_DIALOG_KEY: &str = "bot-delete-dialog";
pub const PINNED_KEY: &str = "pinned-bot";

/// A local row button's key.
pub fn row_key(bot_id: &str) -> String {
    format!("bot-row-{bot_id}")
}
/// A local row's ••• trigger key.
pub fn more_key(bot_id: &str) -> String {
    format!("bot-more-{bot_id}")
}
/// A face wrapper's key.
pub fn face_key(bot_id: &str) -> String {
    format!("bot-face-{bot_id}")
}
/// A remote Bot row's key.
pub fn remote_row_key(host_id: &str, bot_id: &str) -> String {
    format!("remote-row-{host_id}-{bot_id}")
}

/// Production data marker on a local Bot row button.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotRowMarker {
    pub bot_id: String,
    pub name: String,
    pub pinned: bool,
    pub selected: bool,
    pub unread: bool,
    pub needs_you: bool,
    pub bubble: bool,
    pub line: Option<String>,
    pub line_kind: Option<BotRowLineKind>,
    pub shortcut: Option<String>,
    pub tab_stop: bool,
    pub face: BotAvatarState,
}

/// Production data marker on the Bot face wrapper (`data-state`, `data-live`, `data-working`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotFaceMarker {
    pub bot_id: String,
    pub name: String,
    pub state: BotAvatarState,
    pub live: bool,
    pub working: bool,
}

/// Production data marker on an unread dot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BotUnreadMarker;

/// Production data marker on a remote Bot row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteBotRowMarker {
    pub host_id: String,
    pub bot_id: String,
    pub name: String,
    pub label: String,
    pub description: Option<String>,
    pub unread: bool,
    pub busy: bool,
    pub current: bool,
    pub has_avatar: bool,
    pub photo_src: Option<String>,
    pub line_kind: Option<BotRowLineKind>,
    pub line: Option<String>,
}

/// Production data marker on a remote Bot's photo element (`img[src]`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemotePhotoMarker {
    pub src: String,
}

/// Production data marker identifying the sidebar view.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotSidebarMarker {
    pub route: String,
    pub profile_label: String,
    pub search_open: bool,
    pub query: String,
}

// ---------------------------------------------------------------------------------------------
// Rune view.
// ---------------------------------------------------------------------------------------------

/// Where a [`BotSidebarState`] lives inside the mounted app's state `S`, and what the app does after
/// each action (follow the route, open a dialog, show a failure).
pub struct BotSidebarMount<S> {
    pub state: fn(&mut S) -> &mut BotSidebarState,
    pub settle: fn(&mut S, &mut Tx),
}

impl<S> Clone for BotSidebarMount<S> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<S> Copy for BotSidebarMount<S> {}

impl BotSidebarMount<BotSidebarState> {
    /// The sidebar on its own.
    pub fn own() -> Self {
        Self { state: |s| s, settle: |_, _| {} }
    }
}

impl<S: 'static> BotSidebarMount<S> {
    fn act(self, f: impl Fn(&mut BotSidebarState, &mut Tx) + 'static) -> impl Fn(&mut S, &mut Tx) + 'static {
        move |s, tx| {
            f((self.state)(s), tx);
            (self.settle)(s, tx);
        }
    }

    fn at<P: 'static>(
        self,
        f: impl Fn(&mut BotSidebarState, P, &mut Tx) + 'static,
    ) -> impl Fn(&mut S, P, &mut Tx) + 'static {
        move |s, at, tx| {
            f((self.state)(s), at, tx);
            (self.settle)(s, tx);
        }
    }

    fn focus(
        self,
        f: impl Fn(&mut BotSidebarState, bool, &mut Tx) + 'static,
    ) -> impl Fn(&mut S, bool, &mut Tx) + 'static {
        move |s, on, tx| f((self.state)(s), on, tx)
    }

    fn key(
        self,
        f: impl Fn(&mut BotSidebarState, &KeyEvent, &mut Tx) -> bool + 'static,
    ) -> impl Fn(&mut S, &KeyEvent, &mut Tx) -> bool + 'static {
        move |s, ev, tx| {
            let handled = f((self.state)(s), ev, tx);
            if handled {
                (self.settle)(s, tx);
            }
            handled
        }
    }

    /// A menu's handlers. `highlighted` is where the menu keeps the row the keys are on.
    fn menu(
        self,
        select: impl Fn(&mut BotSidebarState, &str) + 'static,
        highlighted: fn(&mut BotSidebarState) -> Option<&mut Option<usize>>,
        close: fn(&mut BotSidebarState),
    ) -> MenuHandlers<S> {
        MenuHandlers {
            select: Rc::new(move |s: &mut S, id: &str, tx: &mut Tx| {
                select((self.state)(s), id);
                (self.settle)(s, tx);
            }),
            highlight: Rc::new(move |s: &mut S, row| {
                if let Some(highlighted) = highlighted((self.state)(s)) {
                    *highlighted = row;
                }
            }),
            dismiss: Box::new(move |s: &mut S, _tx| close((self.state)(s))),
        }
    }
}

fn local_face(
    photo: Option<&LocalBotPhoto>,
    row: &BotSidebarRow,
    face: BotAvatarState,
    size: BotAvatarSize,
    p: &Pal,
) -> El {
    let shown = (face != BotAvatarState::Idle).then_some(face);
    let props = BotAvatarProps::new(row.bot.avatar.clone(), row.bot.name.clone())
        .bot_id(row.bot.id.clone())
        .size(size)
        .photo_loading(crate::bot_avatar::PhotoLoading::Visible);
    let props = match photo {
        Some(photo) => props.photo(photo.url.clone(), Some(photo.pixels.clone())),
        None => props,
    };
    let props = if let Some(state) = shown { props.state(state) } else { props };
    el().key(face_key(&row.bot.id))
        .data(BotFaceMarker {
            bot_id: row.bot.id.clone(),
            name: row.bot.name.clone(),
            state: face,
            live: shown.is_some(),
            working: face.is_working(),
        })
        .a11y_hidden()
        .child(bot_avatar(&props, p))
}

fn unread_dot(p: &Pal) -> El {
    el().key("unread-dot")
        .data(BotUnreadMarker)
        .role("img")
        .label("Unread")
        .help("New reply")
        .w(8.0)
        .h(8.0)
        .shrink()
        .circle()
        .fill(p.accent)
}

fn needs_you_badge(p: &Pal, t: &Type) -> El {
    badge("Needs you", BadgeColor::Warning, true, p, t)
}

fn bubble_chip(p: &Pal, t: &Type) -> El {
    badge("Bubble", BadgeColor::Blue, true, p, t)
}

fn row_button_style(p: &Pal, selected: bool) -> Color {
    if selected { p.list_selection } else { aiden_ui::pal::CLEAR }
}

fn local_row<S: 'static>(
    m: BotSidebarMount<S>,
    s: &BotSidebarState,
    row: &BotSidebarRow,
    pinned: bool,
    p: &Pal,
    t: &Type,
) -> El {
    let bot_id = row.bot.id.clone();
    let face = s.face_state(&bot_id);
    let unread = s.is_unread(row);
    let selected = s.is_selected(&bot_id);
    let bubbled = s.bubbles.host != BotBubbleHost::Off && is_bot_bubbled(&s.bubbles, &bot_id);
    let line = bot_row_line(row);
    let label = s.row_label(row, unread, bubbled);
    let description = if pinned {
        line.as_ref()
            .filter(|l| matches!(l.kind, BotRowLineKind::Working | BotRowLineKind::Status))
            .map(|l| bounded_line(&l.text))
    } else {
        BotSidebarState::row_description(row)
    };
    let shortcut = s.shortcut_for(&bot_id);
    let tab_stop = s.row_tab_stop_flag(&bot_id);
    let menu_open = s.menu.as_ref().is_some_and(|m| m.bot_id == bot_id);
    let marker = BotRowMarker {
        bot_id: bot_id.clone(),
        name: row.bot.name.clone(),
        pinned,
        selected,
        unread,
        needs_you: row.needs_you,
        bubble: bubbled,
        line: line.as_ref().map(|l| l.text.clone()),
        line_kind: line.as_ref().map(|l| l.kind),
        shortcut: shortcut.clone(),
        tab_stop,
        face,
    };
    let name_style = rune::TextStyle { weight: aiden_ui::typo::weight::MEDIUM, ..t.regular };
    let name_style = if pinned { t.strong } else { name_style };
    let mut button = if pinned { col() } else { rune::row() }
        .key(row_key(&bot_id))
        .data(marker)
        .role("button")
        .label(label)
        .w_full()
        .min_w(0.0)
        .items_center()
        .gap(10.0)
        .pl(8.0)
        .pr(36.0)
        .py(6.0)
        .radius(RADII.control)
        .fill(aiden_ui::pal::CLEAR)
        .no_focus_ring()
        .focusable(true)
        .press_on_return()
        .tab_index(if tab_stop { 0 } else { -1 });
    if pinned {
        button = button.gap(8.0).px(12.0).py(12.0).radius(RADII.card);
    }
    if let Some(description) = &description {
        button = button.description(description.clone());
    }
    if selected {
        button = button.current(Current::Page);
    }
    let bid = bot_id.clone();
    button = button.on_press(m.act(move |s: &mut BotSidebarState, _tx| s.open_bot(&bid)));
    let bid = bot_id.clone();
    button = button.on_secondary_press(m.at(move |s: &mut BotSidebarState, at: rune::PointerPress, tx| {
        s.open_row_menu(&bid);
        if let Some(menu) = &mut s.menu {
            menu.at = Some((at.x as i32, at.y as i32));
        }
        tx.focus(MENU_KEY, false);
    }));
    let bid = bot_id.clone();
    button = button.on_key(m.key(move |s: &mut BotSidebarState, ev, tx| s.handle_row_key(&bid, ev, tx)));
    let bid = bot_id.clone();
    button = button.on_focus_change(m.focus(move |s: &mut BotSidebarState, on, _tx| {
        if on {
            s.focus_row(&bid);
        }
    }));

    let avatar = local_face(
        s.local_photos.get(&bot_id),
        row,
        face,
        if pinned { BotAvatarSize::Large } else { BotAvatarSize::Medium },
        p,
    );
    let mut avatar_wrap = el().key(format!("face-wrap-{bot_id}")).child(avatar);
    if pinned {
        avatar_wrap = avatar_wrap.child(
            p.apply_shadows(el().key("pin-mark").a11y_hidden().size(18.0, 18.0).circle(), p.elevation.control)
                .fill(p.popover)
                .items_center()
                .justify_center()
                .child(icon(&lucide::STAR, 10.0).color(p.status(Tone::Warning).ink))
                .pin(None, None, Some(-4.0), Some(-4.0)),
        );
    }
    button = button.child(avatar_wrap);

    let mut content = col().min_w(0.0).gap(2.0);
    content = if pinned { content.max_w_full() } else { content.grow(1.0) };
    let mut name_row = rune::row().key(format!("row-name-row-{bot_id}")).items_center().gap(6.0).min_w(0.0);
    name_row = name_row.child(
        text(row.bot.name.clone())
            .key(format!("row-name-{bot_id}"))
            .font(name_style)
            .color(p.text)
            .truncate()
            .min_w(0.0),
    );
    if bubbled {
        name_row = name_row.child(bubble_chip(p, t));
    }
    if unread && !row.needs_you {
        name_row = name_row.child(unread_dot(p));
    }
    if pinned && row.needs_you {
        name_row = name_row.child(needs_you_badge(p, t));
        if unread {
            name_row = name_row.child(text("Unread").key(format!("row-sr-unread-{bot_id}")).a11y_hidden());
        }
    }
    content = content.child(name_row);

    if !pinned && (line.is_some() || row.needs_you) {
        let mut line_row = rune::row().key(format!("row-line-row-{bot_id}")).items_center().gap(6.0).min_w(0.0);
        if row.needs_you {
            line_row = line_row.child(needs_you_badge(p, t));
            if unread {
                line_row = line_row.child(text("Unread").key(format!("row-sr-unread-{bot_id}")).a11y_hidden());
            }
        }
        if let Some(line) = &line {
            let working = line.kind == BotRowLineKind::Working;
            line_row = line_row.child(
                text(bounded_line(&line.text))
                    .key(format!("row-line-{bot_id}"))
                    .a11y_hidden()
                    .font(t.small)
                    .color(if working { p.accent_text } else { p.text2 })
                    .truncate()
                    .min_w(0.0),
            );
        }
        content = content.child(line_row);
    }
    button = button.child(content);
    let hint = shortcut.as_ref().filter(|_| s.shortcuts_shown);
    let hint = hint.map(|keys| shortcut_hint(p, t, &bot_id, keys, pinned));

    let menu_bot_id = bot_id.clone();
    let mut more = Button::<S>::new(more_key(&bot_id), format!("More for {}", row.bot.name))
        .aria_label(format!("More for {}", row.bot.name))
        .variant(Variant::Transparent)
        .size(Size::Small)
        .icon(&lucide::ELLIPSIS)
        .icon_only()
        .expanded(menu_open)
        .on_press(m.act(move |s: &mut BotSidebarState, tx| {
            s.open_more_menu(&menu_bot_id);
            tx.focus(MENU_KEY, false);
        }))
        .build(p, t)
        .has_popup(HasPopup::Menu)
        .press_on_return();
    more = more.tab_index(if tab_stop { 0 } else { -1 });
    let place = if pinned { PINNED_KEY.to_owned() } else { format!("row-item-{bot_id}") };
    // Shown while the pointer or the keys are on the row, and out of the way of the held-⌘ number.
    more = match (menu_open, hint.is_some()) {
        (true, _) => more.opacity(1.0),
        (false, true) => more.opacity(0.0),
        (false, false) => more.group_opacity(0.0, 1.0).group_focus_within(place.clone()),
    };
    let more = rune::row().pin(None, Some(if pinned { 6.0 } else { 0.0 }), Some(6.0), None).child(more);
    let more = if pinned { more } else { more.items_center().pin(None, Some(0.0), Some(6.0), Some(0.0)) };

    let row_hover = if selected { p.list_selection } else { p.list_hover };
    let row = col()
        .w_full()
        .min_w(0.0)
        .radius(if pinned { RADII.card } else { RADII.control })
        .fill(row_button_style(p, selected))
        .hover_fill(row_hover)
        .hover_group()
        .child(button)
        .child(more)
        .children(hint);
    let row = row.key(place);
    if pinned { row.role("region").label("Pinned Bot").mb(8.0) } else { row.role("listitem") }
}

fn menu_view<S: 'static>(m: BotSidebarMount<S>, s: &BotSidebarState, look: &Look) -> Option<El> {
    let open = s.menu.as_ref()?;
    let bot_id = open.bot_id.clone();
    let mut entries = Vec::new();
    let mut actions = Vec::new();
    for item in s.menu_items_for(&open.bot_id) {
        let mut row = MenuItem::new(&format!("item-{}", item.action.id()), &item.label);
        row = row.icon(item.action.icon(s.is_pinned(&open.bot_id)));
        if item.action == BotMenuAction::Delete {
            entries.push(MenuEntry::Separator);
            row = row.tone(MenuTone::StatusRed);
        }
        actions.push((row.id.clone(), item.action));
        entries.push(MenuEntry::Item(row));
    }
    let handlers = m.menu(
        move |s, id| {
            if let Some((_, action)) = actions.iter().find(|(entry, _)| entry == id) {
                s.perform_row_action(&bot_id, *action);
            }
        },
        |s| s.menu.as_mut().map(|menu| &mut menu.highlighted),
        BotSidebarState::close_menu,
    );
    let shown = menu(MENU_KEY, &open.trigger, &entries, open.highlighted, handlers, &look.m, &look.p, &look.t);
    if let Some((x, y)) = open.at {
        let point = [x as f32, y as f32, 0.0, 0.0];
        return Some(shown.focusable(true).anchored_rect(point, Side::Bottom, Align::Start, 0.0));
    }
    let align = if open.trigger == more_key(&open.bot_id) { Align::End } else { Align::Start };
    Some(shown.focusable(true).anchored(open.trigger.clone(), Side::Bottom, align, 6.0))
}

fn create_menu_view<S: 'static>(m: BotSidebarMount<S>, s: &BotSidebarState, look: &Look) -> El {
    let entries = [
        MenuEntry::Item(MenuItem::new("New bot", "New bot").icon(&lucide::BOT)),
        MenuEntry::Item(MenuItem::new("Templates", "Templates").icon(&lucide::LAYOUT_TEMPLATE)),
    ];
    let handlers = m.menu(
        |s, id| {
            s.create_dialog = Some(id.to_owned());
            s.create_open = false;
        },
        |s| Some(&mut s.create_highlighted),
        |s| s.create_open = false,
    );
    let key = "bots-create-menu";
    menu(key, CREATE_BUTTON_KEY, &entries, s.create_highlighted, handlers, &look.m, &look.p, &look.t)
        .focusable(true)
        .anchored(CREATE_BUTTON_KEY.to_owned(), Side::Bottom, Align::End, 6.0)
}

fn delete_dialog_view<S: 'static>(m: BotSidebarMount<S>, s: &BotSidebarState, p: &Pal, t: &Type) -> Option<El> {
    let deleting = s.delete.as_ref()?;
    let title = format!("Delete {}?", deleting.bot_name);
    let description = format!(
        "This permanently erases {}'s chat, memory, instructions, routines, files, and photo. This can't be undone.",
        deleting.bot_name
    );
    let cancel = Button::<S>::new("bot-delete-cancel", "Cancel")
        .variant(Variant::Muted)
        .size(Size::Small)
        .on_press(m.act(|s: &mut BotSidebarState, tx| {
            if let Some(key) = s.cancel_delete() {
                tx.focus(key, false);
            }
        }))
        .build(p, t);
    let confirm = Button::<S>::new("bot-delete-confirm", "Delete Bot")
        .variant(Variant::Destructive)
        .size(Size::Small)
        .on_press(m.act(|s: &mut BotSidebarState, tx| {
            if let Some(key) = s.confirm_delete() {
                tx.focus(key, false);
            }
        }))
        .build(p, t);
    Some(
        col()
            .key(DELETE_DIALOG_KEY)
            .role("alertdialog")
            .label(title.clone())
            .w_full()
            .padding(12.0)
            .gap(6.0)
            .radius(RADII.card)
            .fill(p.popover)
            .child(aiden_ui::components::text::heading(title, 2, Step::Strong, p, t))
            .child(text(description).font(t.small).color(p.text2).wrap())
            .child(row().gap(8.0).justify_end().child(cancel).child(confirm)),
    )
}

fn retry_item<S: 'static>(m: BotSidebarMount<S>, p: &Pal, t: &Type) -> El {
    sidebar_list_item(RETRY_KEY, "Try again", Some(&lucide::ROTATE_CCW), None, false, false, |_: &mut S| {}, p, t)
        .on_press(m.act(|s: &mut BotSidebarState, _tx| s.retry_bots()))
}

/// `RowsSkeleton`: three rows as tall as the ones to come.
fn loading_skeleton(p: &Pal) -> El {
    let bar = |w: f32, h: f32| pulsing(el().w(w).max_w_full().h(h).radius(RADII.pill).fill(p.control));
    let rows = (0..3).map(|index| {
        row()
            .key(format!("bots-loading-row-{index}"))
            .items_center()
            .gap(10.0)
            .px(8.0)
            .py(6.0)
            .child(pulsing(el().size(36.0, 36.0).radius(RADII.card).fill(p.control)))
            .child(col().min_w(0.0).grow(1.0).gap(6.0).child(bar(96.0, 12.0)).child(bar(144.0, 10.0)))
    });
    col().key("bots-loading").role("status").label("Loading Bots").w_full().gap(2.0).children(rows)
}

fn load_error_view<S: 'static>(raw: Option<&str>, m: BotSidebarMount<S>, p: &Pal, t: &Type) -> El {
    let err = aiden_shared::bots::secret_service_errors::bots_load_error(raw);
    let words = empty_state("Your Bots couldn’t be loaded", Some(err.detail.to_string()), None, true, p, t);
    let root = col().key("bots-load-alert").role("alert").w_full().gap(4.0).child(words.role("none"));
    if err.retry { root.child(retry_item(m, p, t)) } else { root }
}

fn refresh_error_view<S: 'static>(m: BotSidebarMount<S>, p: &Pal, t: &Type) -> El {
    col()
        .key("bots-refresh-alert")
        .role("alert")
        .w_full()
        .gap(2.0)
        .mb(8.0)
        .child(el().px(10.0).child(text("Your Bots couldn’t be updated.").font(t.small).color(p.text2).wrap()))
        .child(retry_item(m, p, t))
}

fn empty_bots_view(p: &Pal, t: &Type) -> El {
    let about = "A Bot is a helper with its own name, look, and instructions.";
    empty_state("No Bots yet", Some(about.to_owned()), None, true, p, t).key("bots-empty").w_full()
}

fn no_matches_view(s: &BotSidebarState, p: &Pal, t: &Type) -> El {
    let about = format!("Nothing matches “{}”.", s.query().trim());
    empty_state("No matching Bots", Some(about), None, true, p, t).key("bots-no-matches").w_full()
}

fn remote_row<S: 'static>(
    m: BotSidebarMount<S>,
    s: &BotSidebarState,
    host: &NewChatMachine,
    bot: &RemoteBotChoice,
    p: &Pal,
    t: &Type,
) -> El {
    let host_id = host.host.id.clone();
    let bot_id = bot.id.clone();
    let line = remote_bot_line(bot);
    let busy = s.remote_row_busy(&host_id, &bot_id);
    let current = s.remote_row_selected(&host_id, &bot_id);
    let unread = s.remote_row_unread(&host_id, bot);
    let unavailable = host.disabled_reason.is_some();

    let mut label = format!("{}, on {}", bot.name, host.host.label);
    if let Some(line) = &line
        && line.kind != BotRowLineKind::Preview
    {
        label.push_str(&format!(", {}", line.spoken));
    }
    if unread {
        label.push_str(", unread");
    }
    let description = match &line {
        Some(line) if line.kind == BotRowLineKind::Preview => Some(line.text.clone()),
        _ => bot.purpose.clone(),
    };
    let photo_src = bot
        .photo
        .as_ref()
        .and_then(|asset| s.remote_photo(&host_id, &bot_id, &asset.asset_revision).map(str::to_owned));
    let marker = RemoteBotRowMarker {
        host_id: host_id.clone(),
        bot_id: bot_id.clone(),
        name: bot.name.clone(),
        label: label.clone(),
        description: description.clone(),
        unread,
        busy,
        current,
        has_avatar: bot.avatar.is_some(),
        photo_src: photo_src.clone(),
        line_kind: line.as_ref().map(|l| l.kind),
        line: line.as_ref().map(|l| l.text.clone()),
    };
    let mut button = row()
        .key(remote_row_key(&host_id, &bot_id))
        .data(marker)
        .role("button")
        .label(label)
        .w_full()
        .items_center()
        .gap(10.0)
        .px(8.0)
        .py(6.0)
        .button_shape()
        .fill(row_button_style(p, current))
        .hover_fill(if current { p.list_selection } else { p.list_hover })
        .no_focus_ring()
        .focusable(!unavailable)
        .busy(busy)
        .press_on_return();
    if let Some(src) = &photo_src {
        button = button.data(RemotePhotoMarker { src: src.clone() });
    }
    if let Some(description) = &description {
        button = button.description(description.clone());
    }
    if current {
        button = button.current(Current::Page);
    }
    if unavailable {
        button = button.disabled(true).opacity(aiden_ui::components::DISABLED_OPACITY);
    } else {
        let hid = host_id.clone();
        let bid = bot_id.clone();
        button = button.on_press(m.act(move |s: &mut BotSidebarState, _tx| s.open_remote_bot(&hid, &bid)));
    }

    let avatar_el = if let Some(avatar) = &bot.avatar {
        let working = bot.working && !bot.needs_you;
        let props = BotAvatarProps::new(avatar.clone(), bot.name.clone()).size(BotAvatarSize::Medium).working(working);
        el().key(format!("remote-face-{host_id}-{bot_id}")).a11y_hidden().child(bot_avatar(&props, p))
    } else if busy {
        el().key(format!("remote-loader-{host_id}-{bot_id}"))
            .size(36.0, 36.0)
            .radius(RADII.card)
            .fill(p.control)
            .items_center()
            .justify_center()
            .a11y_hidden()
            .child(icon(&lucide::LOADER_CIRCLE, 16.0).color(p.text2))
    } else {
        el().key(format!("remote-stock-{host_id}-{bot_id}"))
            .size(36.0, 36.0)
            .radius(RADII.card)
            .fill(p.control)
            .items_center()
            .justify_center()
            .a11y_hidden()
            .child(icon(&lucide::BOT, 16.0).color(p.text2))
    };
    button = button.child(avatar_el);
    let name_style = rune::TextStyle { weight: aiden_ui::typo::weight::MEDIUM, ..t.regular };
    let mut content = col().min_w(0.0).grow(1.0).gap(2.0);
    let mut name_row =
        row().key(format!("remote-name-row-{host_id}-{bot_id}")).items_center().gap(6.0).min_w(0.0).a11y_hidden();
    name_row = name_row.child(
        text(bot.name.clone())
            .key(format!("remote-name-{host_id}-{bot_id}"))
            .font(name_style)
            .color(p.text)
            .truncate()
            .min_w(0.0),
    );
    if unread && line.as_ref().is_none_or(|l| l.kind != BotRowLineKind::Waiting) {
        name_row = name_row.child(unread_dot(p));
    }
    content = content.child(name_row);
    if let Some(line) = &line {
        let mut line_row =
            row().key(format!("remote-line-row-{host_id}-{bot_id}")).items_center().gap(6.0).min_w(0.0).a11y_hidden();
        if line.kind == BotRowLineKind::Waiting {
            line_row = line_row.child(needs_you_badge(p, t));
        }
        line_row = line_row.child(
            text(line.text.clone())
                .key(format!("remote-line-{host_id}-{bot_id}"))
                .font(t.small)
                .color(if line.kind == BotRowLineKind::Working { p.accent_text } else { p.text2 })
                .truncate()
                .min_w(0.0),
        );
        content = content.child(line_row);
    }
    button = button.child(content);
    if let Some(src) = photo_src {
        let revision = bot.photo.as_ref().map(|p| p.asset_revision.clone()).unwrap_or_default();
        button = button.child(
            el().key(format!("remote-photo-{host_id}-{bot_id}"))
                .data(RemotePhotoMarker { src })
                .data(RemotePhotoRevisionMarker(revision))
                .a11y_hidden()
                .size(1.0, 1.0),
        );
    }
    el().key(format!("remote-item-{host_id}-{bot_id}")).role("listitem").w_full().child(button)
}

/// The revision a remote photo element was read at (`img[src]` companion).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemotePhotoRevisionMarker(pub String);

fn remote_section<S: 'static>(m: BotSidebarMount<S>, s: &BotSidebarState, p: &Pal, t: &Type) -> Option<El> {
    let groups = s.remote_groups_shown();
    if groups.is_empty() {
        return None;
    }
    let mut root = col().key("remote-bots").w_full().gap(20.0).mt(20.0);
    for group in &groups {
        let host = &group.host;
        let title = format!("On {}", host.host.label);
        let stale = host.host.availability != SidebarHostAvailability::Online;
        let mut section = col()
            .key(format!("remote-bots-section-{}", host.host.id))
            .role("region")
            .label(title.clone())
            .w_full()
            .gap(2.0);
        section = section.child(
            row()
                .key(format!("remote-host-heading-{}", host.host.id))
                .items_center()
                .gap(6.0)
                .px(8.0)
                .child(
                    icon(&lucide::GLOBE, 14.0)
                        .key(format!("remote-host-marker-{}", host.host.id))
                        .color(p.text3)
                        .role("img")
                        .label(if stale {
                            format!("On {}, offline", host.host.label)
                        } else {
                            format!("On {}", host.host.label)
                        }),
                )
                .child(
                    text(title.clone())
                        .key(format!("remote-bots-heading-{}", host.host.id))
                        .role("heading")
                        .level(2)
                        .label(title.clone())
                        .font(t.small_strong)
                        .color(p.text3),
                ),
        );
        if let Some(reason) = &host.disabled_reason {
            section = section.child(text(reason.clone()).font(t.small).color(p.text3).px(8.0).wrap());
        }
        if !group.bots.is_empty() {
            let mut list =
                col().key(format!("remote-bots-list-{}", host.host.id)).role("list").label(title).w_full().gap(2.0);
            for bot in &group.bots {
                list = list.child(remote_row(m, s, host, bot, p, t));
            }
            section = section.child(list);
        }
        root = root.child(section);
    }
    Some(root)
}

fn toolbar_view<S: 'static>(m: BotSidebarMount<S>, s: &BotSidebarState, p: &Pal, t: &Type) -> El {
    let back = Button::<S>::new(BACK_KEY, "Back to Aiden")
        .aria_label("Back to Aiden")
        .variant(Variant::Bar)
        .size(Size::Small)
        .icon(&lucide::CHEVRON_LEFT)
        .icon_only()
        .on_press(m.act(|s: &mut BotSidebarState, _tx| s.go_back()))
        .build(p, t);
    let search = Button::<S>::new(SEARCH_BUTTON_KEY, "Search Bots")
        .aria_label("Search Bots")
        .variant(Variant::Bar)
        .size(Size::Small)
        .icon(&lucide::SEARCH)
        .icon_only()
        .pressed(s.search_open)
        .on_press(m.act(|s: &mut BotSidebarState, tx| {
            if s.search_open {
                s.close_search();
                tx.focus(SEARCH_BUTTON_KEY, false);
            } else {
                s.open_search();
                tx.focus_when_shown(SEARCH_INPUT_KEY, false);
            }
        }))
        .build(p, t);
    let create = Button::<S>::new(CREATE_BUTTON_KEY, "Create")
        .aria_label("Create")
        .variant(Variant::Bar)
        .size(Size::Small)
        .icon(&lucide::PLUS)
        .icon_only()
        .expanded(s.create_open)
        .on_press(m.act(|s: &mut BotSidebarState, _tx| {
            s.create_open = !s.create_open;
            s.create_highlighted = None;
        }))
        .build(p, t);
    row()
        .key("bots-toolbar")
        .w_full()
        .items_center()
        .gap(4.0)
        .pl(10.0)
        .pr(10.0 + SCROLLBAR_GUTTER)
        .child(back)
        .child(el().grow(1.0))
        .child(search)
        .child(create)
}

fn search_view<S: 'static>(m: BotSidebarMount<S>, s: &BotSidebarState, p: &Pal, t: &Type) -> Option<El> {
    if !s.search_open {
        return None;
    }
    let fill = if s.search_focused { p.control } else { p.input };
    let state = m.state;
    let input = text_input(&s.search_edit, t.regular)
        .key(SEARCH_INPUT_KEY)
        .role("searchbox")
        .label("Search Bots")
        .single_line()
        .placeholder("Search Bots".to_owned(), p.text2)
        .caret(p.text, p.list_selection)
        .color(p.text)
        .grow(1.0)
        .no_focus_ring()
        .on_edit(move |s: &mut S| &mut state(s).search_edit)
        .on_focus_change(m.focus(|s: &mut BotSidebarState, on: bool, _tx: &mut Tx| s.search_focused = on))
        .on_key_preview(m.key(|s: &mut BotSidebarState, ev: &KeyEvent, tx: &mut Tx| {
            if ev.key == Key::Escape {
                if let Some(key) = s.search_escape() {
                    tx.focus(key, false);
                }
                return true;
            }
            false
        }));
    let mut field = row()
        .key("bots-search-field")
        .mx(10.0)
        .items_center()
        .border(1.0, p.border_field)
        .h(32.0)
        .px(10.0)
        .radius(RADII.control)
        .fill(fill)
        .child(input);
    if !s.query().is_empty() {
        let clear = Button::<S>::new("bots-clear-search", "Clear search")
            .aria_label("Clear search")
            .variant(Variant::Transparent)
            .size(Size::Small)
            .icon(&lucide::X)
            .icon_only()
            .on_press(m.act(|s: &mut BotSidebarState, tx| {
                s.clear_query();
                tx.focus(SEARCH_INPUT_KEY, false);
            }))
            .build(p, t);
        field = field.child(clear);
    }
    Some(field)
}

fn list_view<S: 'static>(m: BotSidebarMount<S>, s: &BotSidebarState, p: &Pal, t: &Type) -> El {
    let remote_all = s.remote_groups();
    if s.is_loading() {
        return loading_skeleton(p);
    }
    if s.bots_data.is_none() && s.list_error.is_some() {
        return load_error_view(s.list_error.as_deref(), m, p, t);
    }
    let rows = s.rows();
    if rows.is_empty() {
        if !remote_all.is_empty() {
            return col().key("bots-list-none");
        }
        return empty_bots_view(p, t);
    }
    let visible = s.visible_rows();
    if s.is_searching() && visible.is_empty() {
        if !s.remote_groups_shown().is_empty() {
            return col().key("bots-list-none");
        }
        return no_matches_view(s, p, t);
    }
    let mut root = col().key("bots-local").w_full().gap(2.0);
    if let Some(pinned) = s.pinned_row() {
        root = root.child(local_row(m, s, &pinned, true, p, t));
    }
    if !visible.is_empty() {
        let mut list = col().key(LIST_KEY).role("list").label("Your Bots").w_full().gap(2.0);
        for row in &visible {
            list = list.child(local_row(m, s, row, false, p, t));
        }
        root = root.child(list);
    }
    root
}

fn footer_view<S: 'static>(m: BotSidebarMount<S>, s: &BotSidebarState, p: &Pal, t: &Type) -> El {
    let label = s.profile_label();
    let initial = s.profile_initial();
    let display = s.profile_name.as_deref().map(str::trim).filter(|n| !n.is_empty()).unwrap_or("Profile");
    let face = match initial {
        Some(initial) => text(initial).key("profile-initial").font(t.small_strong).color(p.text2),
        None => icon(&lucide::USER_ROUND, 14.0).color(p.text2),
    };
    let profile = row()
        .key(PROFILE_KEY)
        .role("button")
        .label(label)
        .w_full()
        .min_h(36.0)
        .items_center()
        .gap(10.0)
        .px(10.0)
        .py(6.0)
        .button_shape()
        .fill(aiden_ui::pal::CLEAR)
        .hover_fill(p.list_hover)
        .focusable(true)
        .press_on_return()
        .on_press(m.act(|s: &mut BotSidebarState, _tx| s.open_profile()))
        .child(
            el().key("profile-face")
                .a11y_hidden()
                .size(24.0, 24.0)
                .circle()
                .fill(p.control)
                .items_center()
                .justify_center()
                .child(face),
        )
        .child(text(display).font(t.regular).color(p.text).truncate().min_w(0.0).shrink());
    let connect = Button::<S>::new(CONNECT_APPS_KEY, "Connect apps")
        .variant(Variant::Transparent)
        .size(Size::Small)
        .icon(&lucide::PLUG)
        .on_press(m.act(|s: &mut BotSidebarState, _tx| s.open_connect_apps()))
        .build(p, t);
    row()
        .key("bots-footer")
        .w_full()
        .items_center()
        .gap(2.0)
        .px(8.0)
        .pb(8.0)
        .child(el().grow(1.0).min_w(0.0).child(profile))
        .child(connect)
}

/// The Bots sidebar's Rune view. Mount it over a [`BotSidebarState`] with
/// `bot_sidebar_view(&state, &Look::fallback(false))`.
pub fn bot_sidebar_view(s: &BotSidebarState, look: &Look) -> El {
    el().w(340.0).h_full().fill(look.p.sidebar).child(bot_sidebar_view_in(BotSidebarMount::own(), s, look))
}

/// The same view inside a host app whose state holds the [`BotSidebarState`]: every handler
/// reaches it through `m`, then lets the host carry out what was asked.
pub fn bot_sidebar_view_in<S: 'static>(m: BotSidebarMount<S>, s: &BotSidebarState, look: &Look) -> El {
    let p = &look.p;
    let t = &look.t;
    let mut nav = col()
        .key(NAV_KEY)
        .role("navigation")
        .label("Bots")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec { stick_bottom: false })
        .pl(10.0)
        .pr(10.0 + SCROLLBAR_GUTTER)
        .pb(12.0);
    if s.is_refresh_failed() {
        nav = nav.child(refresh_error_view(m, p, t));
    }
    nav = nav.child(list_view(m, s, p, t));
    if let Some(remote) = remote_section(m, s, p, t) {
        nav = nav.child(remote);
    }
    // The sidebar's viewport has main's `.scroll-edge-mask` (`ui-split-view.tsx:497`).
    let nav = aiden_ui::components::shell::edge_faded(p, nav);
    let mut root = col()
        .key("bot-sidebar")
        .data(BotSidebarMarker {
            route: s.route.clone(),
            profile_label: s.profile_label(),
            search_open: s.search_open,
            query: s.query().to_owned(),
        })
        .w_full()
        .h_full()
        .min_w(0.0)
        .min_h(0.0)
        .gap(8.0)
        .on_key_preview(m.key(|s: &mut BotSidebarState, ev: &KeyEvent, tx: &mut Tx| {
            if ev.key == Key::Escape
                && let Some(trigger) = s.menu.as_ref().map(|menu| menu.trigger.clone())
            {
                s.close_menu();
                tx.focus(trigger, false);
                return true;
            }
            if tx.focused().is_some_and(|key| key.ends_with(SEARCH_INPUT_KEY)) {
                return false;
            }
            if let Some(command) = bot_sidebar_chat_command(ev)
                && s.run_command(&command)
            {
                let _ignored = tx;
                return true;
            }
            false
        }))
        .child(toolbar_view(m, s, p, t));
    if let Some(search) = search_view(m, s, p, t) {
        root = root.child(search);
    }
    root = root.child(nav).child(footer_view(m, s, p, t));
    if s.create_open {
        root = root.child(create_menu_view(m, s, look));
    }
    if let Some(menu) = menu_view(m, s, look) {
        root = root.child(menu);
    }
    if let Some(dialog) = delete_dialog_view(m, s, p, t) {
        root = root.child(dialog);
    }
    root
}

/// A harness-friendly view function for `Harness::mount`.
pub fn bot_sidebar_harness_view(s: &BotSidebarState, _cx: &mut Cx<BotSidebarState>) -> El {
    bot_sidebar_view(s, &Look::fallback(s.dark))
}
