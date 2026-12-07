//! Inbox view pure helpers (TS `renderer/lib/sidebar-inbox-view.ts`).

use std::collections::{HashMap, HashSet};

use aiden_shared::chat_row_state::ChatRowState;
use aiden_shared::js::locale_compare;

use crate::inbox::organize::{HeldInboxOrder, InboxDisplayOrder, InboxRow};
use crate::inbox::state::{
    ASSISTANT_WORKSPACE_ID, ChatSurfaceInput, ChatTriageEntry, INBOX_RECENT_WINDOW_MS, INBOX_SECTIONS, InboxAttention,
    InboxSection, InboxShelf, InboxSignals, apply_triage_signals, inbox_state, inbox_triage_hold,
    is_failed_bot_session, is_local_inbox_chat, tiers,
};
use crate::inbox::triage::{ClockFormat, format_snooze_menu_time, format_snooze_status};
use crate::sidebar::organize::{LOCAL_SIDEBAR_HOST_ID, project_order_key};

/// `INBOX_UNNAMED_HOST_LABEL`.
pub const INBOX_UNNAMED_HOST_LABEL: &str = "Paired computer";
/// `INBOX_ASSISTANT_PROJECT_LABEL`.
pub const INBOX_ASSISTANT_PROJECT_LABEL: &str = "Assistant";
/// `INBOX_SCHEDULED_PROJECT_LABEL`.
pub const INBOX_SCHEDULED_PROJECT_LABEL: &str = "Scheduled";
/// `INBOX_BOT_PROJECT_LABEL`.
pub const INBOX_BOT_PROJECT_LABEL: &str = "Bot";
/// `NO_WORKSPACE_GROUP_LABEL`.
pub const NO_WORKSPACE_GROUP_LABEL: &str = "Chats";
/// `INBOX_BOT_NEEDS_YOU_DESCRIPTION`.
pub const INBOX_BOT_NEEDS_YOU_DESCRIPTION: &str = "Waiting for you";
/// `INBOX_UNAVAILABLE_DESCRIPTION`.
pub const INBOX_UNAVAILABLE_DESCRIPTION: &str = "Approval unavailable — return to retry";
/// `NEEDS_YOU_LEAVE_DEBOUNCE_MS`.
pub const NEEDS_YOU_LEAVE_DEBOUNCE_MS: f64 = 400.0;
/// `MAX_PENDING_ATTENTION_IDS`.
pub const MAX_PENDING_ATTENTION_IDS: usize = 2_000;
/// `INBOX_SHORTCUT_LIMIT`.
pub const INBOX_SHORTCUT_LIMIT: usize = 9;

/// `localMachineLabel(platform)`.
#[must_use]
pub fn local_machine_label(platform: Option<&str>) -> &'static str {
    match platform {
        Some("darwin") => "This Mac",
        _ => "This computer",
    }
}

/// `ChatPendingAttention` (`renderer/shared/chat-pending-attention.ts`).
#[derive(Debug, Clone, PartialEq)]
pub struct ChatPendingAttention {
    pub chat_id: String,
    /// `"approval"`, `"question"`, `"detached"`, `"interrupted"`, `"goal"`, `"working"`.
    pub kind: String,
    pub summary: String,
    pub since: Option<f64>,
    pub run_started_at: Option<f64>,
    pub count: usize,
}

impl ChatPendingAttention {
    #[must_use]
    pub fn as_inbox_attention(&self) -> Option<InboxAttention> {
        match self.kind.as_str() {
            "detached" => Some(InboxAttention::Detached),
            "interrupted" => Some(InboxAttention::Interrupted),
            "goal" => Some(InboxAttention::Goal),
            _ => None,
        }
    }
}

/// Minimal local chat metadata for Inbox entries.
#[derive(Debug, Clone, PartialEq)]
pub struct InboxLocalChat {
    pub id: String,
    pub title: String,
    pub workspace_id: Option<String>,
    pub bot_id: Option<String>,
    pub has_feature_owner: bool,
    pub created_at: f64,
    pub updated_at: f64,
    pub last_assistant_at: Option<f64>,
    pub last_assistant_message_id: Option<String>,
    pub last_assistant_failed: bool,
}

/// Minimal workspace record for Inbox project labeling.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InboxWorkspace {
    pub id: String,
    pub name: String,
    pub no_workspace: bool,
}

/// Minimal remote chat row for Inbox entries.
#[derive(Debug, Clone, PartialEq)]
pub struct InboxRemoteChat {
    pub key: String,
    pub chat_id: String,
    pub host_id: String,
    pub host_label: String,
    pub project_key: String,
    pub title: String,
    pub row_state: ChatRowState,
    pub unread: bool,
    pub last_run_failed: bool,
    pub stale: bool,
    pub created_at: Option<f64>,
    pub last_activity_at: Option<f64>,
    pub attention_since: Option<f64>,
    pub attention_summary: Option<String>,
    pub run_started_at: Option<f64>,
    pub last_assistant_at: Option<f64>,
    pub last_assistant_message_id: Option<String>,
    pub triage: Option<ChatTriageEntry>,
}

/// Remote project label entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InboxRemoteProject {
    pub key: String,
    pub name: String,
}

/// Remote sidebar rows for one host.
#[derive(Debug, Clone, PartialEq)]
pub struct InboxRemoteRows {
    pub projects: Vec<InboxRemoteProject>,
    pub chats: Vec<InboxRemoteChat>,
}

/// Paired host availability for Inbox filtering.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostAvailability {
    Online,
    Offline,
    Blocked,
}

/// Minimal paired host summary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InboxHost {
    pub id: String,
    pub label: String,
    pub availability: HostAvailability,
}

/// Source kind for an `InboxEntry`.
#[derive(Debug, Clone, PartialEq)]
pub enum InboxEntrySource {
    Local { chat_id: String },
    Remote { chat_id: String, attention_summary: Option<String> },
    Bot { bot_id: String, last_reply_at: Option<f64>, working: bool },
    RemoteBot { bot_id: String, name: String, has_avatar: bool, working: bool },
}

/// `InboxEntry`.
#[derive(Debug, Clone, PartialEq)]
pub struct InboxEntry {
    pub key: String,
    pub title: String,
    pub project: String,
    pub host_id: String,
    pub host_label: String,
    pub pending: Option<ChatPendingAttention>,
    pub source: InboxEntrySource,
    pub signals: InboxSignals,
}

impl InboxEntry {
    /// Convert to an `InboxRow<InboxEntry>` for `organize_inbox`.
    #[must_use]
    pub fn into_row(self) -> InboxRow<Self> {
        InboxRow { key: self.key.clone(), signals: self.signals.clone(), data: self }
    }
}

/// Index workspaces by id keeping first-match semantics (`indexWorkspacesById`).
#[must_use]
pub fn index_workspaces_by_id(workspaces: &[InboxWorkspace]) -> HashMap<&str, &InboxWorkspace> {
    let mut map = HashMap::new();
    for ws in workspaces {
        map.entry(ws.id.as_str()).or_insert(ws);
    }
    map
}

/// `localInboxProject(chat, workspaces)` with first-match semantics.
#[must_use]
pub fn local_inbox_project(chat: &InboxLocalChat, workspaces: &HashMap<&str, &InboxWorkspace>) -> Option<String> {
    let workspace = chat.workspace_id.as_deref().and_then(|id| workspaces.get(id).copied());
    let surface = ChatSurfaceInput {
        workspace_id: chat.workspace_id.as_deref(),
        bot_id: chat.bot_id.as_deref(),
        has_feature_owner: chat.has_feature_owner,
    };
    if !is_local_inbox_chat(surface, |_| workspace.is_some()) {
        return None;
    }
    if let Some(ws) = workspace {
        return Some(if ws.no_workspace { NO_WORKSPACE_GROUP_LABEL.to_owned() } else { ws.name.clone() });
    }
    Some(if chat.workspace_id.as_deref() == Some(ASSISTANT_WORKSPACE_ID) {
        INBOX_ASSISTANT_PROJECT_LABEL.to_owned()
    } else {
        INBOX_SCHEDULED_PROJECT_LABEL.to_owned()
    })
}

/// `localInboxEntries(input)`.
#[must_use]
#[allow(clippy::too_many_arguments)]
pub fn local_inbox_entries(
    platform: Option<&str>,
    chats: &[InboxLocalChat],
    workspaces: &[InboxWorkspace],
    active_chat_id: Option<&str>,
    row_state: impl Fn(&str) -> ChatRowState,
    unread: impl Fn(&InboxLocalChat) -> bool,
    pending: &HashMap<String, ChatPendingAttention>,
    triage: impl Fn(&str) -> Option<ChatTriageEntry>,
) -> Vec<InboxEntry> {
    if chats.is_empty() {
        return Vec::new();
    }
    let by_id = index_workspaces_by_id(workspaces);
    let host_label = local_machine_label(platform).to_owned();
    let mut entries = Vec::new();
    for chat in chats {
        let Some(project) = local_inbox_project(chat, &by_id) else {
            continue;
        };
        let pend = pending.get(&chat.id).cloned();
        let attention = pend.as_ref().and_then(ChatPendingAttention::as_inbox_attention);
        let mut signals = InboxSignals {
            row_state: row_state(&chat.id),
            unread: unread(chat),
            failed: chat.last_assistant_failed,
            attention,
            is_open: active_chat_id == Some(chat.id.as_str()),
            host_online: true,
            updated_at: chat.updated_at,
            last_assistant_at: chat.last_assistant_at,
            last_assistant_message_id: chat.last_assistant_message_id.clone(),
            attention_since: pend.as_ref().and_then(|p| p.since),
            run_started_at: pend.as_ref().and_then(|p| p.run_started_at),
            pinned_at: None,
            done_at: None,
            snoozed_until: None,
        };
        let entry_triage = triage(&chat.id);
        apply_triage_signals(&mut signals, entry_triage.as_ref());
        entries.push(InboxEntry {
            key: project_order_key(LOCAL_SIDEBAR_HOST_ID, &chat.id),
            title: chat.title.clone(),
            project,
            host_id: LOCAL_SIDEBAR_HOST_ID.to_owned(),
            host_label: host_label.clone(),
            pending: pend,
            source: InboxEntrySource::Local { chat_id: chat.id.clone() },
            signals,
        });
    }
    entries
}

/// `botInboxKey(botId)`.
#[must_use]
pub fn bot_inbox_key(bot_id: &str) -> String {
    project_order_key(LOCAL_SIDEBAR_HOST_ID, &format!("bot:{bot_id}"))
}

/// `remoteBotInboxKey(hostId, botId)`.
#[must_use]
pub fn remote_bot_inbox_key(host_id: &str, bot_id: &str) -> String {
    project_order_key(host_id, &format!("bot:{bot_id}"))
}

/// One local Bot input for `bot_inbox_rows`.
#[derive(Debug, Clone, PartialEq)]
pub struct InboxBotInput {
    pub bot_id: String,
    pub name: String,
    pub state_kind: Option<String>,
    pub activity_at: f64,
    pub needs_you: bool,
    pub last_reply_at: Option<f64>,
}

/// `BotInboxRows`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct BotInboxRows {
    pub listed: Vec<InboxEntry>,
    pub unlisted: Vec<InboxEntry>,
}

/// `botInboxRows(input)`.
#[must_use]
pub fn bot_inbox_rows(
    platform: Option<&str>,
    bots: &[InboxBotInput],
    open_bot_id: Option<&str>,
    unread_fn: impl Fn(&str, Option<f64>) -> bool,
) -> BotInboxRows {
    let mut rows = BotInboxRows::default();
    let host_label = local_machine_label(platform).to_owned();
    for bot in bots {
        let is_open = open_bot_id == Some(bot.bot_id.as_str());
        let failed = is_failed_bot_session(bot.state_kind.as_deref());
        let unread = !is_open && (failed || unread_fn(&bot.bot_id, bot.last_reply_at));
        let entry = InboxEntry {
            key: bot_inbox_key(&bot.bot_id),
            title: bot.name.clone(),
            project: INBOX_BOT_PROJECT_LABEL.to_owned(),
            host_id: LOCAL_SIDEBAR_HOST_ID.to_owned(),
            host_label: host_label.clone(),
            pending: None,
            source: InboxEntrySource::Bot {
                bot_id: bot.bot_id.clone(),
                last_reply_at: bot.last_reply_at,
                working: bot.state_kind.as_deref() == Some("running"),
            },
            signals: InboxSignals {
                row_state: if bot.needs_you { ChatRowState::NeedsInput } else { ChatRowState::Idle },
                unread,
                failed,
                attention: None,
                is_open,
                host_online: true,
                updated_at: bot.activity_at,
                last_assistant_at: bot.last_reply_at,
                last_assistant_message_id: None,
                attention_since: bot.needs_you.then_some(bot.activity_at),
                run_started_at: None,
                pinned_at: None,
                done_at: None,
                snoozed_until: None,
            },
        };
        if bot.needs_you || failed || unread || is_open {
            rows.listed.push(entry);
        } else {
            rows.unlisted.push(entry);
        }
    }
    rows
}

/// `botInboxEntries(input)`.
#[must_use]
pub fn bot_inbox_entries(
    platform: Option<&str>,
    bots: &[InboxBotInput],
    open_bot_id: Option<&str>,
    unread_fn: impl Fn(&str, Option<f64>) -> bool,
) -> Vec<InboxEntry> {
    bot_inbox_rows(platform, bots, open_bot_id, unread_fn).listed
}

/// One remote Bot row from a peer feed.
#[derive(Debug, Clone, PartialEq)]
pub struct RemoteBotFeedRow {
    pub id: String,
    pub name: Option<String>,
    pub needs_you: bool,
    pub failed: bool,
    pub session_state: Option<String>,
    pub last_reply_at: Option<f64>,
    pub updated_at: Option<f64>,
    pub valid_avatar: bool,
}

/// One host's bot feed snapshot.
#[derive(Debug, Clone, PartialEq)]
pub struct RemoteBotFeed {
    pub host_id: String,
    pub stale: bool,
    pub bots: Vec<RemoteBotFeedRow>,
}

/// `remoteBotInboxRows(input)`.
#[must_use]
pub fn remote_bot_inbox_rows(
    hosts: &[InboxHost],
    feeds: &HashMap<String, RemoteBotFeed>,
    open_key: Option<&str>,
) -> BotInboxRows {
    let mut rows = BotInboxRows::default();
    for host in hosts {
        if host.availability == HostAvailability::Blocked {
            continue;
        }
        let Some(feed) = feeds.get(&host.id) else {
            continue;
        };
        if feed.host_id != host.id {
            continue;
        }
        let host_online = !feed.stale && host.availability == HostAvailability::Online;
        let host_label = if host.label.trim().is_empty() {
            INBOX_UNNAMED_HOST_LABEL.to_owned()
        } else {
            host.label.trim().to_owned()
        };
        for bot in &feed.bots {
            let is_open = open_key == Some(&format!("{}/{}", host.id, bot.id));
            let updated_at = bot.last_reply_at.or(bot.updated_at).unwrap_or(0.0);
            let name = bot.name.as_deref().filter(|n| !n.trim().is_empty()).unwrap_or("Untitled Bot").to_owned();
            let entry = InboxEntry {
                key: remote_bot_inbox_key(&host.id, &bot.id),
                title: name.clone(),
                project: INBOX_BOT_PROJECT_LABEL.to_owned(),
                host_id: host.id.clone(),
                host_label: host_label.clone(),
                pending: None,
                source: InboxEntrySource::RemoteBot {
                    bot_id: bot.id.clone(),
                    name,
                    has_avatar: bot.valid_avatar,
                    working: host_online && bot.session_state.as_deref() == Some("running"),
                },
                signals: InboxSignals {
                    row_state: if bot.needs_you { ChatRowState::NeedsInput } else { ChatRowState::Idle },
                    unread: bot.failed,
                    failed: bot.failed,
                    attention: None,
                    is_open,
                    host_online,
                    updated_at,
                    last_assistant_at: bot.last_reply_at,
                    last_assistant_message_id: None,
                    attention_since: None,
                    run_started_at: None,
                    pinned_at: None,
                    done_at: None,
                    snoozed_until: None,
                },
            };
            if bot.needs_you || bot.failed || is_open {
                rows.listed.push(entry);
            } else {
                rows.unlisted.push(entry);
            }
        }
    }
    rows
}

/// `remoteInboxEntries(rows, hosts, isOpen, triage)`.
#[must_use]
pub fn remote_inbox_entries(
    rows: &[InboxRemoteRows],
    hosts: &[InboxHost],
    is_open: impl Fn(&str, &str) -> bool,
    triage: impl Fn(&InboxRemoteChat) -> Option<ChatTriageEntry>,
) -> Vec<InboxEntry> {
    let hosts_by_id: HashMap<&str, &InboxHost> = hosts.iter().map(|h| (h.id.as_str(), h)).collect();
    let mut entries = Vec::new();
    for group in rows {
        let project_names: HashMap<&str, &str> =
            group.projects.iter().map(|p| (p.key.as_str(), p.name.as_str())).collect();
        for chat in &group.chats {
            let Some(host) = hosts_by_id.get(chat.host_id.as_str()) else {
                continue;
            };
            if host.availability == HostAvailability::Blocked {
                continue;
            }
            let host_label = if chat.host_label.trim().is_empty() {
                INBOX_UNNAMED_HOST_LABEL.to_owned()
            } else {
                chat.host_label.trim().to_owned()
            };
            let mut signals = InboxSignals {
                row_state: chat.row_state,
                unread: chat.unread,
                failed: chat.last_run_failed,
                attention: None,
                is_open: is_open(&chat.host_id, &chat.chat_id),
                host_online: !chat.stale,
                updated_at: chat.last_activity_at.or(chat.created_at).unwrap_or(0.0),
                last_assistant_at: chat.last_assistant_at,
                last_assistant_message_id: chat.last_assistant_message_id.clone(),
                attention_since: chat.attention_since,
                run_started_at: chat.run_started_at,
                pinned_at: None,
                done_at: None,
                snoozed_until: None,
            };
            let entry_triage = triage(chat).or_else(|| chat.triage.clone());
            apply_triage_signals(&mut signals, entry_triage.as_ref());
            entries.push(InboxEntry {
                key: chat.key.clone(),
                title: chat.title.clone(),
                project: project_names.get(chat.project_key.as_str()).copied().unwrap_or("Untitled project").to_owned(),
                host_id: chat.host_id.clone(),
                host_label,
                pending: None,
                source: InboxEntrySource::Remote {
                    chat_id: chat.chat_id.clone(),
                    attention_summary: chat.attention_summary.clone(),
                },
                signals,
            });
        }
    }
    entries
}

/// `filterInboxEntries(entries, { search, machineFilter })`.
#[must_use]
pub fn filter_inbox_entries(entries: &[InboxEntry], search: &str, machine_filter: &str) -> Vec<InboxEntry> {
    let terms: Vec<String> = search.split_whitespace().map(str::to_lowercase).collect();
    entries
        .iter()
        .filter(|entry| {
            if machine_filter == "local" && entry.host_id != LOCAL_SIDEBAR_HOST_ID {
                return false;
            }
            if let Some(host) = machine_filter.strip_prefix("host:")
                && entry.host_id != host
            {
                return false;
            }
            if terms.is_empty() {
                return true;
            }
            let text = format!("{} {} {}", entry.title, entry.project, entry.host_label).to_lowercase();
            terms.iter().all(|term| text.contains(term.as_str()))
        })
        .cloned()
        .collect()
}

/// `formatInboxDuration(now, since)`: `"<1m"`, `"4m"`, `"3h"`, `"2d"`. Never negative.
#[must_use]
pub fn format_inbox_duration(now: f64, since: f64) -> String {
    let minutes = ((now - since).max(0.0) / 60_000.0).floor() as u64;
    if minutes < 1 {
        return "<1m".to_owned();
    }
    if minutes < 60 {
        return format!("{minutes}m");
    }
    let hours = minutes / 60;
    if hours < 24 {
        return format!("{hours}h");
    }
    format!("{}d", hours / 24)
}

/// `InboxStatusTone`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InboxStatusTone {
    Warning,
    Danger,
    Working,
    Quiet,
}

impl InboxStatusTone {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Warning => "warning",
            Self::Danger => "danger",
            Self::Working => "working",
            Self::Quiet => "quiet",
        }
    }
}

/// `InboxNeedsYouKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InboxNeedsYouKind {
    Approval,
    Question,
    Failed,
    Interrupted,
    Unavailable,
    NeedsYou,
}

impl InboxNeedsYouKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Approval => "approval",
            Self::Question => "question",
            Self::Failed => "failed",
            Self::Interrupted => "interrupted",
            Self::Unavailable => "unavailable",
            Self::NeedsYou => "needs_you",
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Approval => "Approval",
            Self::Question => "Question",
            Self::Failed => "Failed",
            Self::Interrupted => "Interrupted",
            Self::Unavailable => "Unavailable",
            Self::NeedsYou => "Needs you",
        }
    }
}

/// `InboxRowStatus`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InboxRowStatus {
    pub label: String,
    pub spoken: Option<String>,
    pub tone: InboxStatusTone,
    pub wait: Option<String>,
    pub needs_you: Option<InboxNeedsYouKind>,
}

/// `inboxNeedsYouKind(entry, now)`.
#[must_use]
pub fn inbox_needs_you_kind(entry: &InboxEntry, now: f64) -> Option<InboxNeedsYouKind> {
    let placement = inbox_state(&entry.signals, now, INBOX_RECENT_WINDOW_MS, false);
    if placement.shelf != InboxShelf::Section(InboxSection::NeedsYou) {
        return None;
    }
    if matches!(entry.source, InboxEntrySource::Bot { .. } | InboxEntrySource::RemoteBot { .. }) {
        return Some(if placement.tier == tiers::FAILED {
            InboxNeedsYouKind::Failed
        } else {
            InboxNeedsYouKind::NeedsYou
        });
    }
    match placement.tier {
        tiers::APPROVAL => Some(InboxNeedsYouKind::Approval),
        tiers::INPUT => Some(InboxNeedsYouKind::Question),
        tiers::FAILED => Some(InboxNeedsYouKind::Failed),
        _ => match entry.signals.attention {
            Some(InboxAttention::Goal) => Some(InboxNeedsYouKind::NeedsYou),
            Some(InboxAttention::Interrupted) => Some(InboxNeedsYouKind::Interrupted),
            _ => Some(InboxNeedsYouKind::Unavailable),
        },
    }
}

/// `liveStatusSection(entry, now)` from `inbox-view.tsx`.
#[must_use]
pub fn live_status_section(entry: &InboxEntry, now: f64) -> InboxSection {
    match inbox_state(&entry.signals, now, f64::INFINITY, false).shelf {
        InboxShelf::Section(InboxSection::Pinned) => {
            if entry.signals.unread && !entry.signals.is_open {
                InboxSection::Updates
            } else {
                InboxSection::Earlier
            }
        }
        InboxShelf::Section(s) => s,
        InboxShelf::Hidden => InboxSection::Earlier,
    }
}

/// `inboxRowStatus(entry, section, now)`.
#[must_use]
pub fn inbox_row_status(
    entry: &InboxEntry,
    section: InboxSection,
    now: f64,
    utc_offset_ms: i64,
    clock: ClockFormat,
) -> InboxRowStatus {
    let signals = &entry.signals;
    if section == InboxSection::NeedsYou {
        let kind = inbox_needs_you_kind(entry, now).unwrap_or(InboxNeedsYouKind::Unavailable);
        let since = signals.attention_since.or(signals.last_assistant_at).unwrap_or(signals.updated_at);
        return InboxRowStatus {
            label: kind.label().to_owned(),
            spoken: None,
            tone: if kind == InboxNeedsYouKind::Failed { InboxStatusTone::Danger } else { InboxStatusTone::Warning },
            wait: Some(format_inbox_duration(now, since)),
            needs_you: Some(kind),
        };
    }
    if section == InboxSection::Working {
        return InboxRowStatus {
            label: match signals.run_started_at {
                None => "Working".to_owned(),
                Some(started) => format!("Working {}", format_inbox_duration(now, started)),
            },
            spoken: None,
            tone: InboxStatusTone::Working,
            wait: None,
            needs_you: None,
        };
    }
    let hold = inbox_triage_hold(signals.done_at, signals.snoozed_until, signals.last_assistant_at, now);
    if hold.done {
        return InboxRowStatus {
            label: "Done".to_owned(),
            spoken: None,
            tone: InboxStatusTone::Quiet,
            wait: None,
            needs_you: None,
        };
    }
    if hold.snoozed
        && let Some(until) = signals.snoozed_until
    {
        return InboxRowStatus {
            label: format!("Until {}", format_snooze_status(until, now, utc_offset_ms, clock)),
            spoken: Some(format!("Snoozed until {}", format_snooze_menu_time(until, now, utc_offset_ms, clock))),
            tone: InboxStatusTone::Quiet,
            wait: None,
            needs_you: None,
        };
    }
    let since = if section == InboxSection::Updates {
        signals.last_assistant_at.unwrap_or(signals.updated_at)
    } else {
        signals.updated_at
    };
    InboxRowStatus {
        label: format_inbox_duration(now, since),
        spoken: None,
        tone: InboxStatusTone::Quiet,
        wait: None,
        needs_you: None,
    }
}

/// `inboxRowDescription(entry, status)`.
#[must_use]
pub fn inbox_row_description(entry: &InboxEntry, status: &InboxRowStatus) -> Option<String> {
    let offline = if entry.signals.host_online { String::new() } else { format!(". {} is offline", entry.host_label) };
    let Some(kind) = status.needs_you else {
        return (!entry.signals.host_online).then(|| format!("{} is offline", entry.host_label));
    };
    match &entry.source {
        InboxEntrySource::Remote { attention_summary, .. } => {
            let asked = attention_summary.as_deref().map(str::trim).filter(|s| !s.is_empty());
            let prefix = match kind {
                InboxNeedsYouKind::Approval => Some("Approve"),
                InboxNeedsYouKind::Question => Some("Question"),
                _ => None,
            };
            let wait = status.wait.as_deref().unwrap_or("");
            if let (Some(asked), Some(prefix)) = (asked, prefix) {
                Some(format!("{prefix}: {asked}. On {}, waiting {wait}{offline}", entry.host_label))
            } else {
                Some(format!("{} on {}, waiting {wait}{offline}", status.label, entry.host_label))
            }
        }
        InboxEntrySource::Bot { .. } => Some(if kind == InboxNeedsYouKind::Failed {
            "The last run failed".to_owned()
        } else {
            INBOX_BOT_NEEDS_YOU_DESCRIPTION.to_owned()
        }),
        InboxEntrySource::RemoteBot { .. } => {
            let what =
                if kind == InboxNeedsYouKind::Failed { "The last run failed" } else { INBOX_BOT_NEEDS_YOU_DESCRIPTION };
            Some(format!("{what} on {}{offline}", entry.host_label))
        }
        InboxEntrySource::Local { .. } => {
            let summary = entry.pending.as_ref().map(|p| p.summary.trim()).unwrap_or("");
            let more = match &entry.pending {
                Some(p) if p.count > 1 => format!(" (+{} more)", p.count - 1),
                _ => String::new(),
            };
            Some(match kind {
                InboxNeedsYouKind::Approval => {
                    if summary.is_empty() {
                        "Waiting for your approval".to_owned()
                    } else {
                        format!("Approve: {summary}{more}")
                    }
                }
                InboxNeedsYouKind::Question => {
                    if summary.is_empty() {
                        "Waiting for your answer".to_owned()
                    } else {
                        format!("Question: {summary}{more}")
                    }
                }
                InboxNeedsYouKind::Failed => "The last run failed".to_owned(),
                InboxNeedsYouKind::Interrupted => {
                    if summary.is_empty() {
                        "Interrupted — open to resume".to_owned()
                    } else {
                        format!("Interrupted — open to resume: {summary}")
                    }
                }
                InboxNeedsYouKind::Unavailable => {
                    if summary.is_empty() {
                        INBOX_UNAVAILABLE_DESCRIPTION.to_owned()
                    } else {
                        format!("{INBOX_UNAVAILABLE_DESCRIPTION}: {summary}")
                    }
                }
                InboxNeedsYouKind::NeedsYou => {
                    if summary.is_empty() {
                        "The keep-going goal needs you".to_owned()
                    } else {
                        format!("Keep-going goal: {summary}")
                    }
                }
            })
        }
    }
}

/// `InboxRowActionKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InboxRowActionKind {
    MarkRead,
    Acknowledge,
}

impl InboxRowActionKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::MarkRead => "mark_read",
            Self::Acknowledge => "acknowledge",
        }
    }

    #[must_use]
    pub fn accessible_label(self, title: &str) -> String {
        match self {
            Self::MarkRead => format!("Mark read: {title}"),
            Self::Acknowledge => format!("Acknowledge: {title}"),
        }
    }
}

/// `inboxRowAction(entry, section, status, remoteCanMarkRead)`.
#[must_use]
pub fn inbox_row_action(
    entry: &InboxEntry,
    section: InboxSection,
    status: &InboxRowStatus,
    remote_can_mark_read: bool,
) -> Option<InboxRowActionKind> {
    if matches!(entry.source, InboxEntrySource::Remote { .. }) && (!remote_can_mark_read || !entry.signals.host_online)
    {
        return None;
    }
    if matches!(entry.source, InboxEntrySource::RemoteBot { .. })
        || (matches!(entry.source, InboxEntrySource::Bot { .. }) && entry.signals.failed)
    {
        return None;
    }
    if section == InboxSection::NeedsYou {
        return (status.needs_you == Some(InboxNeedsYouKind::Failed)).then_some(InboxRowActionKind::Acknowledge);
    }
    if section != InboxSection::Updates && section != InboxSection::Earlier {
        return None;
    }
    (entry.signals.unread && !entry.signals.is_open).then_some(InboxRowActionKind::MarkRead)
}

/// `PendingAttentionRequest`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingAttentionRequest {
    pub ids: Vec<String>,
    pub key: String,
}

fn fnv1a32_base36(text: &str) -> String {
    let mut hash: u32 = 0x811c_9dc5;
    for unit in text.encode_utf16() {
        hash ^= u32::from(unit);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    to_base36(hash)
}

fn to_base36(mut n: u32) -> String {
    const DIGITS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    if n == 0 {
        return "0".to_owned();
    }
    let mut buf = Vec::new();
    while n > 0 {
        buf.push(DIGITS[(n % 36) as usize]);
        n /= 36;
    }
    buf.reverse();
    String::from_utf8(buf).unwrap_or_default()
}

/// `pendingAttentionRequest(chats, live, max)`.
#[must_use]
pub fn pending_attention_request(
    chats: &[InboxLocalChat],
    live: &[HashSet<String>],
    max: usize,
) -> PendingAttentionRequest {
    let listed: Vec<&InboxLocalChat> = chats.iter().filter(|c| c.bot_id.is_none()).collect();
    let known: HashSet<&str> = listed.iter().map(|c| c.id.as_str()).collect();
    let mut ids: Vec<String> = Vec::new();
    let mut taken: HashSet<String> = HashSet::new();
    let mut take = |id: &str| {
        if ids.len() >= max || taken.contains(id) || !known.contains(id) {
            return;
        }
        taken.insert(id.to_owned());
        ids.push(id.to_owned());
    };
    for set in live {
        let mut sorted: Vec<&str> = set.iter().map(String::as_str).collect();
        sorted.sort_unstable();
        for id in sorted {
            take(id);
        }
    }
    let mut newest = listed;
    newest.sort_by(|a, b| b.updated_at.total_cmp(&a.updated_at).then_with(|| locale_compare(&a.id, &b.id)));
    for chat in newest {
        take(&chat.id);
    }
    let joined = ids.join("\n");
    let key = format!("{}:{}", ids.len(), fnv1a32_base36(&joined));
    PendingAttentionRequest { ids, key }
}

/// Minimal message record for `mark_read_through_message_id`.
#[derive(Debug, Clone, PartialEq)]
pub struct InboxMessageStub {
    pub id: String,
    pub role: String,
    pub created_at: f64,
}

/// `markReadThroughMessageId(messages, renderedLastAssistantAt, renderedSequence)`.
#[must_use]
pub fn mark_read_through_message_id(
    messages: &[InboxMessageStub],
    rendered_last_assistant_at: Option<f64>,
    rendered_sequence: Option<usize>,
) -> Option<String> {
    if let Some(seq) = rendered_sequence {
        let reply = messages.get(seq)?;
        return (reply.role == "assistant" && Some(reply.created_at) == rendered_last_assistant_at)
            .then(|| reply.id.clone());
    }
    let target_at = rendered_last_assistant_at?;
    messages.iter().find(|m| m.role == "assistant" && m.created_at == target_at).map(|m| m.id.clone())
}

/// `NeedsYouLeaveInput`.
pub struct NeedsYouLeaveInput<'a> {
    pub previous: &'a [String],
    pub next: &'a InboxDisplayOrder,
    pub left_at: &'a HashMap<String, f64>,
    pub present: &'a HashSet<String>,
    pub touched: &'a HashSet<String>,
    pub now: f64,
    pub delay_ms: f64,
}

/// `NeedsYouLeaveResult`.
#[derive(Debug, Clone, PartialEq)]
pub struct NeedsYouLeaveResult {
    pub order: InboxDisplayOrder,
    pub left_at: HashMap<String, f64>,
    pub next_check_at: Option<f64>,
}

/// `debounceNeedsYouLeave(input)`.
#[must_use]
pub fn debounce_needs_you_leave(input: &NeedsYouLeaveInput<'_>) -> NeedsYouLeaveResult {
    let live: HashSet<&str> = input.next.needs_you.iter().map(String::as_str).collect();
    let mut left_at: HashMap<String, f64> = HashMap::new();
    let mut lingering: Vec<(String, usize)> = Vec::new();
    let mut next_check_at: Option<f64> = None;

    for (index, key) in input.previous.iter().enumerate() {
        if live.contains(key.as_str()) || !input.present.contains(key) || input.touched.contains(key) {
            continue;
        }
        let since = input.left_at.get(key).copied().unwrap_or(input.now);
        let due = since + input.delay_ms;
        if input.now >= due {
            continue;
        }
        left_at.insert(key.clone(), since);
        lingering.push((key.clone(), index));
        next_check_at = Some(match next_check_at {
            None => due,
            Some(prev) => prev.min(due),
        });
    }

    if lingering.is_empty() {
        return NeedsYouLeaveResult { order: input.next.clone(), left_at, next_check_at };
    }

    let held: HashSet<&str> = lingering.iter().map(|(k, _)| k.as_str()).collect();
    let mut needs_you = input.next.needs_you.clone();
    for (key, index) in &lingering {
        let pos = (*index).min(needs_you.len());
        needs_you.insert(pos, key.clone());
    }

    let mut order = InboxDisplayOrder::default();
    for section in INBOX_SECTIONS {
        if section == InboxSection::NeedsYou {
            order.needs_you = needs_you.clone();
        } else {
            *order.section_mut(section) =
                input.next.section(section).iter().filter(|k| !held.contains(k.as_str())).cloned().collect();
        }
    }

    NeedsYouLeaveResult { order, left_at, next_check_at }
}

/// `inboxShortcutOrder(held, { workingExpanded })`.
#[must_use]
pub fn inbox_shortcut_order(held: &HeldInboxOrder, working_expanded: bool) -> Vec<String> {
    let mut keys = Vec::new();
    for section in INBOX_SECTIONS {
        if section == InboxSection::Working && !working_expanded {
            continue;
        }
        for row in held.section(section) {
            if !row.leaving {
                keys.push(row.key.clone());
            }
        }
    }
    keys
}

/// `inboxShortcutTargets(keys, resolve, activeKey, lastOrder)`.
pub struct InboxShortcutTargets<E> {
    pub jump: Vec<Option<E>>,
    pub previous: Option<E>,
    pub next: Option<E>,
}

/// `inboxShortcutTargets`.
#[must_use]
pub fn inbox_shortcut_targets<E>(
    keys: &[String],
    resolve: impl Fn(&str) -> Option<E>,
    active_key: Option<&str>,
    last_order: Option<&[String]>,
) -> InboxShortcutTargets<E> {
    let jump: Vec<Option<E>> = keys.iter().take(INBOX_SHORTCUT_LIMIT).map(|k| resolve(k)).collect();
    let navigable: Vec<&str> = keys.iter().filter(|k| resolve(k).is_some()).map(String::as_str).collect();
    let current = active_key.and_then(|ak| navigable.iter().position(|&k| k == ak));

    let mut previous_key: Option<&str> = current.and_then(|i| (i > 0).then(|| navigable[i - 1]));
    let mut next_key: Option<&str> = match current {
        Some(i) => navigable.get(i + 1).copied(),
        None => navigable.first().copied(),
    };

    if current.is_none()
        && let (Some(ak), Some(last)) = (active_key, last_order)
        && let Some(was) = last.iter().position(|k| k == ak)
    {
        let listed: HashSet<&str> = navigable.iter().copied().collect();
        previous_key = last[..was].iter().rev().map(String::as_str).find(|k| listed.contains(k));
        next_key = last[was + 1..].iter().map(String::as_str).find(|k| listed.contains(k));
    }

    InboxShortcutTargets { jump, previous: previous_key.and_then(&resolve), next: next_key.and_then(&resolve) }
}
