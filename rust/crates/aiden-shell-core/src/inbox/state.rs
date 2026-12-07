//! Shared Inbox placement and triage primitives (TS `renderer/shared/inbox-state.ts`,
//! `renderer/shared/chat-triage.ts`).
//!
//! Pure placement rules shared by the sidebar (`inbox::organize`) and the Dock badge
//! (`dock_badge`), so both place a chat by one implementation.

use aiden_shared::chat_row_state::ChatRowState;

/// Default recent window: 7 days in milliseconds.
pub const INBOX_RECENT_WINDOW_MS: f64 = 7.0 * 24.0 * 60.0 * 60.0 * 1_000.0;

/// Well-known Assistant workspace id (`renderer/shared/assistant.ts`).
pub const ASSISTANT_WORKSPACE_ID: &str = "assistant";

/// Default chat workspace id (`renderer/shared/chat-workspace.ts`).
pub const DEFAULT_CHAT_WORKSPACE_ID: &str = "default";

/// The 5 Inbox sections, top to bottom.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum InboxSection {
    NeedsYou,
    Pinned,
    Updates,
    Earlier,
    Working,
}

/// `INBOX_SECTIONS`.
pub const INBOX_SECTIONS: [InboxSection; 5] =
    [InboxSection::NeedsYou, InboxSection::Pinned, InboxSection::Updates, InboxSection::Earlier, InboxSection::Working];

impl InboxSection {
    /// Wire / TS string name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NeedsYou => "needs_you",
            Self::Pinned => "pinned",
            Self::Updates => "updates",
            Self::Earlier => "earlier",
            Self::Working => "working",
        }
    }

    /// Display label in the sidebar.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::NeedsYou => "Needs you",
            Self::Pinned => "Pinned",
            Self::Updates => "Updates",
            Self::Earlier => "Earlier",
            Self::Working => "Working",
        }
    }
}

/// `InboxShelf`: one of the 5 sections, or `Hidden`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum InboxShelf {
    Section(InboxSection),
    Hidden,
}

impl InboxShelf {
    /// TS spelling (`"needs_you"`, `"pinned"`, `"updates"`, `"earlier"`, `"working"`, `"hidden"`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Section(s) => s.as_str(),
            Self::Hidden => "hidden",
        }
    }
}

/// `INBOX_TIERS`: Needs you tiers, most urgent first.
pub mod tiers {
    pub const APPROVAL: u8 = 0;
    pub const INPUT: u8 = 1;
    pub const FAILED: u8 = 2;
    /// A detached or interrupted local prompt, or a keep-going goal at Needs you.
    pub const UNAVAILABLE: u8 = 3;
}

/// Local-only pending attention kinds (`InboxSignals.attention`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum InboxAttention {
    Detached,
    Interrupted,
    Goal,
}

impl InboxAttention {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Detached => "detached",
            Self::Interrupted => "interrupted",
            Self::Goal => "goal",
        }
    }
}

/// `InboxSignals`: all placement signals for one row.
#[derive(Debug, Clone, PartialEq)]
pub struct InboxSignals {
    pub row_state: ChatRowState,
    pub unread: bool,
    pub failed: bool,
    pub attention: Option<InboxAttention>,
    pub is_open: bool,
    pub host_online: bool,
    pub updated_at: f64,
    pub last_assistant_at: Option<f64>,
    pub last_assistant_message_id: Option<String>,
    pub attention_since: Option<f64>,
    pub run_started_at: Option<f64>,
    pub pinned_at: Option<f64>,
    pub done_at: Option<f64>,
    pub snoozed_until: Option<f64>,
}

impl Default for InboxSignals {
    fn default() -> Self {
        Self {
            row_state: ChatRowState::Idle,
            unread: false,
            failed: false,
            attention: None,
            is_open: false,
            host_online: true,
            updated_at: 0.0,
            last_assistant_at: None,
            last_assistant_message_id: None,
            attention_since: None,
            run_started_at: None,
            pinned_at: None,
            done_at: None,
            snoozed_until: None,
        }
    }
}

/// `InboxPlacement`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct InboxPlacement {
    pub shelf: InboxShelf,
    pub tier: u8,
    pub sort_at: f64,
}

/// `inboxTriageHold`: whether Done and/or Snooze currently hide the row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct InboxTriageHold {
    pub done: bool,
    pub snoozed: bool,
}

/// `inboxTriageHold(signals, now)`.
#[must_use]
pub fn inbox_triage_hold(
    done_at: Option<f64>,
    snoozed_until: Option<f64>,
    last_assistant_at: Option<f64>,
    now: f64,
) -> InboxTriageHold {
    InboxTriageHold {
        done: done_at.is_some_and(|done| last_assistant_at.unwrap_or(f64::NEG_INFINITY) <= done),
        snoozed: snoozed_until.is_some_and(|until| until > now),
    }
}

/// `inboxState(signals, now, recentWindowMs, includeTriaged)`.
#[must_use]
pub fn inbox_state(signals: &InboxSignals, now: f64, recent_window_ms: f64, include_triaged: bool) -> InboxPlacement {
    let unread = signals.unread && !signals.is_open;
    let needs_you = |tier: u8| InboxPlacement {
        shelf: InboxShelf::Section(InboxSection::NeedsYou),
        tier,
        sort_at: signals.attention_since.unwrap_or(signals.updated_at),
    };
    // 1. A live prompt overrides Done and Snooze.
    if signals.row_state == ChatRowState::NeedsApproval {
        return needs_you(tiers::APPROVAL);
    }
    if signals.row_state == ChatRowState::NeedsInput {
        return needs_you(tiers::INPUT);
    }
    // 2. Unseen output from a failed run.
    if signals.row_state == ChatRowState::Idle && signals.failed && unread {
        return needs_you(tiers::FAILED);
    }
    // 3. A local prompt that can no longer be answered where it was raised, or a goal at Needs you.
    if signals.attention.is_some() {
        return needs_you(tiers::UNAVAILABLE);
    }
    // 4. Running.
    if signals.row_state == ChatRowState::Working {
        return InboxPlacement {
            shelf: InboxShelf::Section(InboxSection::Working),
            tier: 0,
            sort_at: signals.run_started_at.unwrap_or(signals.updated_at),
        };
    }
    // 5. Done with no newer output, or snoozed.
    let hidden = InboxPlacement { shelf: InboxShelf::Hidden, tier: 0, sort_at: signals.updated_at };
    if !include_triaged {
        let hold = inbox_triage_hold(signals.done_at, signals.snoozed_until, signals.last_assistant_at, now);
        if hold.done || hold.snoozed {
            return hidden;
        }
    }
    // 6-8.
    if let Some(pinned_at) = signals.pinned_at {
        return InboxPlacement { shelf: InboxShelf::Section(InboxSection::Pinned), tier: 0, sort_at: pinned_at };
    }
    if unread {
        return InboxPlacement {
            shelf: InboxShelf::Section(InboxSection::Updates),
            tier: 0,
            sort_at: signals.last_assistant_at.unwrap_or(signals.updated_at),
        };
    }
    if signals.is_open || now - signals.updated_at <= recent_window_ms {
        return InboxPlacement {
            shelf: InboxShelf::Section(InboxSection::Earlier),
            tier: 0,
            sort_at: signals.updated_at,
        };
    }
    hidden
}

/// `ChatTriageEntry` (matching `aiden_chats::triage::TriageEntry` & TS `ChatTriageEntry`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ChatTriageEntry {
    pub revision: f64,
    pub updated_at: f64,
    pub pinned_at: Option<f64>,
    pub done_at: Option<f64>,
    pub snoozed_until: Option<f64>,
}

/// `ChatTriagePatch`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ChatTriagePatch {
    pub pinned: Option<bool>,
    pub done: Option<bool>,
    pub restore_done_at: Option<f64>,
    /// `None` = unchanged, `Some(None)` = clear snooze, `Some(Some(ms))` = snooze until `ms`.
    pub snooze_until: Option<Option<f64>>,
}

/// `ChatTriageResult`.
#[derive(Debug, Clone, PartialEq)]
pub enum ChatTriageResult {
    Ok(ChatTriageEntry),
    RevisionConflict { entry: Option<ChatTriageEntry>, current_revision: Option<f64> },
    Invalid,
}

/// `triageRevision(entry)`.
#[must_use]
pub fn triage_revision(entry: Option<&ChatTriageEntry>) -> f64 {
    entry.map_or(0.0, |e| e.revision)
}

/// Apply `triageSignals(entry)` onto `InboxSignals`.
pub fn apply_triage_signals(signals: &mut InboxSignals, entry: Option<&ChatTriageEntry>) {
    if let Some(entry) = entry {
        signals.pinned_at = entry.pinned_at;
        signals.done_at = entry.done_at;
        signals.snoozed_until = entry.snoozed_until;
    } else {
        signals.pinned_at = None;
        signals.done_at = None;
        signals.snoozed_until = None;
    }
}

/// `inverseTriagePatch(before, patch, lastAssistantAt)`.
#[must_use]
pub fn inverse_triage_patch(
    before: Option<&ChatTriageEntry>,
    patch: &ChatTriagePatch,
    last_assistant_at: Option<f64>,
) -> ChatTriagePatch {
    let mut inverse = ChatTriagePatch::default();
    if patch.pinned.is_some() {
        inverse.pinned = Some(before.and_then(|b| b.pinned_at).is_some());
    }
    if patch.done.is_some() {
        let held = before
            .and_then(|b| b.done_at)
            .is_some_and(|done_at| last_assistant_at.unwrap_or(f64::NEG_INFINITY) <= done_at);
        inverse.done = Some(held);
        if held {
            inverse.restore_done_at = before.and_then(|b| b.done_at);
        }
    }
    if patch.snooze_until.is_some() {
        inverse.snooze_until = Some(before.and_then(|b| b.snoozed_until));
    }
    inverse
}

/// `SnoozePreset`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SnoozePreset {
    Hour,
    Evening,
    Tomorrow,
    NextWeek,
}

impl SnoozePreset {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Hour => "hour",
            Self::Evening => "evening",
            Self::Tomorrow => "tomorrow",
            Self::NextWeek => "next_week",
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Hour => "1 hour",
            Self::Evening => "This evening",
            Self::Tomorrow => "Tomorrow",
            Self::NextWeek => "Next week",
        }
    }
}

/// `SnoozeOption`.
#[derive(Debug, Clone, PartialEq)]
pub struct SnoozeOption {
    pub preset: SnoozePreset,
    pub label: &'static str,
    /// Epoch ms, in the acting device's clock.
    pub until: f64,
}

/// Convert epoch days (days since 1970-01-01) to `(year, month 1..=12, day 1..=31)`.
/// Howard Hinnant's civil-from-days algorithm.
pub(crate) fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y, m as u32, d as u32)
}

/// Convert `(year, month 1..=12, day 1..=31)` to epoch days (days since 1970-01-01).
pub(crate) fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = m as u64;
    let d = d as u64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

/// Day of week for epoch days: 0 = Sunday, 1 = Monday, ..., 6 = Saturday.
pub(crate) fn weekday_from_days(days: i64) -> u32 {
    (days + 4).rem_euclid(7) as u32
}

/// Local calendar breakdown from `(epoch_ms, utc_offset_ms)`.
pub(crate) struct LocalDateTime {
    pub epoch_days: i64,
    pub month: u32,
    pub day: u32,
    pub weekday: u32,
    pub hour: u32,
    pub minute: u32,
}

const DAY_MS: i64 = 86_400_000;
const HOUR_MS: i64 = 3_600_000;
const MINUTE_MS: i64 = 60_000;

pub(crate) fn local_datetime(epoch_ms: f64, utc_offset_ms: i64) -> LocalDateTime {
    let local_ms = (epoch_ms.floor() as i64) + utc_offset_ms;
    let epoch_days = local_ms.div_euclid(DAY_MS);
    let ms_in_day = local_ms.rem_euclid(DAY_MS);
    let (_, month, day) = civil_from_days(epoch_days);
    let weekday = weekday_from_days(epoch_days);
    let hour = (ms_in_day / HOUR_MS) as u32;
    let minute = ((ms_in_day % HOUR_MS) / MINUTE_MS) as u32;
    LocalDateTime { epoch_days, month, day, weekday, hour, minute }
}

fn at_local_hour(base_epoch_days: i64, day_offset: i64, hour: i64, utc_offset_ms: i64) -> f64 {
    let target_local_ms = (base_epoch_days + day_offset) * DAY_MS + hour * HOUR_MS;
    (target_local_ms - utc_offset_ms) as f64
}

/// `snoozeOptions(now)` (TS `renderer/shared/chat-triage.ts`).
///
/// `utc_offset_ms` is the local timezone offset from UTC in milliseconds (e.g. `0` for UTC).
#[must_use]
pub fn snooze_options(now_ms: f64, utc_offset_ms: i64) -> Vec<SnoozeOption> {
    let dt = local_datetime(now_ms, utc_offset_ms);
    let hour = now_ms + HOUR_MS as f64;
    let mut options = vec![SnoozeOption { preset: SnoozePreset::Hour, label: SnoozePreset::Hour.label(), until: hour }];
    let evening = at_local_hour(dt.epoch_days, 0, 18, utc_offset_ms);
    if evening > hour {
        options.push(SnoozeOption {
            preset: SnoozePreset::Evening,
            label: SnoozePreset::Evening.label(),
            until: evening,
        });
    }
    options.push(SnoozeOption {
        preset: SnoozePreset::Tomorrow,
        label: SnoozePreset::Tomorrow.label(),
        until: at_local_hour(dt.epoch_days, 1, 9, utc_offset_ms),
    });
    // Monday is day 1. The next Monday strictly after tomorrow.
    let next_monday = match (8 - dt.weekday) % 7 {
        0 => 7,
        n => n,
    };
    let days_to_monday = if next_monday < 2 { next_monday + 7 } else { next_monday };
    options.push(SnoozeOption {
        preset: SnoozePreset::NextWeek,
        label: SnoozePreset::NextWeek.label(),
        until: at_local_hour(dt.epoch_days, i64::from(days_to_monday), 9, utc_offset_ms),
    });
    options
}

/// `isFailedBotSession(state)`.
#[must_use]
pub fn is_failed_bot_session(kind: Option<&str>) -> bool {
    matches!(kind, Some("interrupted" | "model_error"))
}

/// Minimal chat surface fields for `isLocalInboxChat` (`renderer/shared/chat-visibility.ts`).
#[derive(Debug, Clone, Copy, Default)]
pub struct ChatSurfaceInput<'a> {
    pub workspace_id: Option<&'a str>,
    pub bot_id: Option<&'a str>,
    pub has_feature_owner: bool,
}

/// `isLocalInboxChat(chat, hasWorkspace)`.
#[must_use]
pub fn is_local_inbox_chat(chat: ChatSurfaceInput<'_>, has_workspace: impl Fn(&str) -> bool) -> bool {
    if chat.bot_id.is_some() || chat.has_feature_owner {
        return false;
    }
    match chat.workspace_id {
        None | Some(ASSISTANT_WORKSPACE_ID) | Some(DEFAULT_CHAT_WORKSPACE_ID) => true,
        Some(ws) => has_workspace(ws),
    }
}

/// Construct an epoch timestamp from local `(year, month 1..=12, day 1..=31, hour, minute)` and `utc_offset_ms`.
#[must_use]
pub fn local_epoch_ms(year: i64, month: u32, day: u32, hour: u32, minute: u32, utc_offset_ms: i64) -> f64 {
    let days = days_from_civil(year, month, day);
    let local_ms = days * DAY_MS + i64::from(hour) * HOUR_MS + i64::from(minute) * MINUTE_MS;
    (local_ms - utc_offset_ms) as f64
}
