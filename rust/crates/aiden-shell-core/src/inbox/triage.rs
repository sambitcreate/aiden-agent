//! Inbox triage pure rules (TS `renderer/lib/inbox-triage.ts`).

use std::collections::HashMap;

use aiden_shared::chat_row_state::ChatRowState;
use indexmap::IndexMap;

use crate::inbox::state::{
    ChatTriageEntry, ChatTriagePatch, InboxSignals, inbox_triage_hold, inverse_triage_patch, local_datetime,
    triage_revision,
};
use crate::sidebar::organize::{LOCAL_SIDEBAR_HOST_ID, parse_project_order_key};

/// `InboxTriageKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum InboxTriageKind {
    Pin,
    Unpin,
    Done,
    Undone,
    Snooze,
    Unsnooze,
}

/// `InboxTriageTarget`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InboxTriageTarget {
    pub key: String,
    pub host_id: String,
    pub chat_id: String,
}

/// `INBOX_TRIAGE_UNDO_MS`.
pub const INBOX_TRIAGE_UNDO_MS: f64 = 5_000.0;
/// `INBOX_TRIAGE_TOAST_ID`.
pub const INBOX_TRIAGE_TOAST_ID: &str = "inbox-triage";

/// `inboxTriagePatch(kind, until)`.
#[must_use]
pub fn inbox_triage_patch(kind: InboxTriageKind, until: Option<f64>) -> ChatTriagePatch {
    match kind {
        InboxTriageKind::Pin => ChatTriagePatch { pinned: Some(true), ..Default::default() },
        InboxTriageKind::Unpin => ChatTriagePatch { pinned: Some(false), ..Default::default() },
        InboxTriageKind::Done => ChatTriagePatch { done: Some(true), ..Default::default() },
        InboxTriageKind::Undone => ChatTriagePatch { done: Some(false), ..Default::default() },
        InboxTriageKind::Snooze => ChatTriagePatch { snooze_until: Some(until), ..Default::default() },
        InboxTriageKind::Unsnooze => ChatTriagePatch { snooze_until: Some(None), ..Default::default() },
    }
}

/// `InboxTriageOffer`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct InboxTriageOffer {
    pub done_and_snooze: bool,
    pub also_mark_read: bool,
    pub done: bool,
    pub snoozed: bool,
}

/// `inboxTriageOffer(signals, now)`.
#[must_use]
pub fn inbox_triage_offer(signals: &InboxSignals, now: f64) -> InboxTriageOffer {
    let holds_row =
        matches!(signals.row_state, ChatRowState::NeedsApproval | ChatRowState::NeedsInput | ChatRowState::Working)
            || signals.attention.is_some();
    let hold = inbox_triage_hold(signals.done_at, signals.snoozed_until, signals.last_assistant_at, now);
    InboxTriageOffer {
        done_and_snooze: !holds_row,
        also_mark_read: !holds_row && signals.failed && signals.unread && !signals.is_open,
        done: hold.done,
        snoozed: hold.snoozed,
    }
}

/// `predictTriage(before, patch, now)`.
#[must_use]
pub fn predict_triage(before: Option<&ChatTriageEntry>, patch: &ChatTriagePatch, now: f64) -> ChatTriageEntry {
    let mut next = before.cloned().unwrap_or_default();
    next.revision = triage_revision(before) + 1.0;
    next.updated_at = now;
    if let Some(pinned) = patch.pinned {
        if pinned {
            next.pinned_at = Some(before.and_then(|b| b.pinned_at).unwrap_or(now));
        } else {
            next.pinned_at = None;
        }
    }
    if let Some(done) = patch.done {
        if done {
            next.done_at = Some(patch.restore_done_at.unwrap_or(now));
        } else {
            next.done_at = None;
        }
    }
    if let Some(snooze) = patch.snooze_until {
        match snooze {
            Some(until) if until > now => next.snoozed_until = Some(until),
            _ => next.snoozed_until = None,
        }
    }
    next
}

/// `newerTriage(reported, written)`.
#[must_use]
pub fn newer_triage<'a>(
    reported: Option<&'a ChatTriageEntry>,
    written: Option<&'a ChatTriageEntry>,
) -> Option<&'a ChatTriageEntry> {
    match (reported, written) {
        (r, None) => r,
        (None, Some(w)) => Some(w),
        (Some(r), Some(w)) => {
            if w.revision > r.revision {
                Some(w)
            } else {
                Some(r)
            }
        }
    }
}

/// `settledTriageOverlayKeys(overlay, local, reported)`.
#[must_use]
pub fn settled_triage_overlay_keys(
    overlay: &HashMap<String, ChatTriageEntry>,
    local: Option<&HashMap<String, ChatTriageEntry>>,
    reported: Option<&HashMap<String, ChatTriageEntry>>,
) -> Vec<String> {
    overlay
        .iter()
        .filter_map(|(key, entry)| {
            let (host_id, chat_id) = parse_project_order_key(key)?;
            let known = if host_id == LOCAL_SIDEBAR_HOST_ID {
                local.and_then(|m| m.get(&chat_id))
            } else {
                reported.and_then(|m| m.get(key))
            };
            (known.is_some_and(|k| k.revision >= entry.revision)).then(|| key.clone())
        })
        .collect()
}

/// `InboxReadBoundary`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct InboxReadBoundary {
    pub last_assistant_at: Option<f64>,
    pub last_assistant_message_id: Option<String>,
}

fn read_covers(through: Option<&InboxReadBoundary>, signals: &InboxSignals) -> bool {
    let Some(through) = through else {
        return false;
    };
    if through.last_assistant_at == signals.last_assistant_at
        && let (Some(a), Some(b)) = (&through.last_assistant_message_id, &signals.last_assistant_message_id)
        && !a.is_empty()
        && !b.is_empty()
    {
        return a == b;
    }
    signals.last_assistant_at.unwrap_or(f64::NEG_INFINITY) <= through.last_assistant_at.unwrap_or(f64::NEG_INFINITY)
}

/// `withInboxReadsPending(rows, pending)`.
#[must_use]
pub fn with_inbox_reads_pending(
    rows: &[(String, InboxSignals)],
    pending: &HashMap<String, InboxReadBoundary>,
) -> Vec<(String, InboxSignals)> {
    if pending.is_empty() {
        return rows.to_vec();
    }
    rows.iter()
        .map(|(key, signals)| {
            if signals.unread && read_covers(pending.get(key), signals) {
                let mut copy = signals.clone();
                copy.unread = false;
                (key.clone(), copy)
            } else {
                (key.clone(), signals.clone())
            }
        })
        .collect()
}

/// `settledInboxReads(pending, rows)`.
#[must_use]
pub fn settled_inbox_reads(
    pending: &HashMap<String, InboxReadBoundary>,
    rows: &[(String, InboxSignals)],
) -> Vec<String> {
    if pending.is_empty() {
        return Vec::new();
    }
    let by_key: HashMap<&str, &InboxSignals> = rows.iter().map(|(k, s)| (k.as_str(), s)).collect();
    pending
        .iter()
        .filter_map(|(key, through)| {
            let Some(signals) = by_key.get(key.as_str()) else {
                return Some(key.clone());
            };
            if !signals.unread || signals.is_open || !read_covers(Some(through), signals) {
                Some(key.clone())
            } else {
                None
            }
        })
        .collect()
}

/// `InboxTriageUndoItem`.
#[derive(Debug, Clone, PartialEq)]
pub struct InboxTriageUndoItem {
    pub target: InboxTriageTarget,
    pub before: Option<ChatTriageEntry>,
    pub last_assistant_at: Option<f64>,
    pub patch: ChatTriagePatch,
    pub revision: f64,
}

/// `InboxTriageUndoBatch`.
#[derive(Debug, Clone, PartialEq)]
pub struct InboxTriageUndoBatch {
    pub kind: InboxTriageKind,
    pub items: Vec<InboxTriageUndoItem>,
    pub at: f64,
    pub until: Option<f64>,
}

fn merge_patches(base: &ChatTriagePatch, next: &ChatTriagePatch) -> ChatTriagePatch {
    ChatTriagePatch {
        pinned: next.pinned.or(base.pinned),
        done: next.done.or(base.done),
        restore_done_at: next.restore_done_at.or(base.restore_done_at),
        snooze_until: next.snooze_until.or(base.snooze_until),
    }
}

/// `mergeInboxTriageUndo(current, next)`.
#[must_use]
pub fn merge_inbox_triage_undo(
    current: Option<&InboxTriageUndoBatch>,
    next: InboxTriageUndoBatch,
) -> InboxTriageUndoBatch {
    let Some(current) = current else {
        return next;
    };
    if current.kind != next.kind || next.at - current.at >= INBOX_TRIAGE_UNDO_MS {
        return next;
    }
    let mut items = current.items.clone();
    for item in next.items {
        if let Some(existing) = items.iter_mut().find(|c| c.target.key == item.target.key) {
            existing.patch = merge_patches(&existing.patch, &item.patch);
            existing.revision = item.revision;
        } else {
            items.push(item);
        }
    }
    let wakes: Vec<Option<Option<f64>>> = items.iter().map(|i| i.patch.snooze_until).collect();
    let all_same = next.until.is_some() && wakes.iter().all(|w| *w == Some(next.until));
    InboxTriageUndoBatch { kind: next.kind, items, at: next.at, until: all_same.then_some(next.until).flatten() }
}

/// One write produced by `inbox_triage_undo_writes`.
#[derive(Debug, Clone, PartialEq)]
pub struct InboxTriageUndoWrite {
    pub target: InboxTriageTarget,
    pub patch: ChatTriagePatch,
    pub if_revision: f64,
    pub before: Option<ChatTriageEntry>,
}

/// `inboxTriageUndoWrites(batch)`.
#[must_use]
pub fn inbox_triage_undo_writes(batch: &InboxTriageUndoBatch) -> Vec<InboxTriageUndoWrite> {
    batch
        .items
        .iter()
        .map(|item| InboxTriageUndoWrite {
            target: item.target.clone(),
            patch: inverse_triage_patch(item.before.as_ref(), &item.patch, item.last_assistant_at),
            if_revision: item.revision,
            before: item.before.clone(),
        })
        .collect()
}

/// `groupByHost(writes)`: preserves first-seen host order.
#[must_use]
pub fn group_by_host<T, F>(writes: Vec<T>, host_of: F) -> IndexMap<String, Vec<T>>
where
    F: Fn(&T) -> &str,
{
    let mut groups: IndexMap<String, Vec<T>> = IndexMap::new();
    for write in writes {
        let host = host_of(&write).to_owned();
        groups.entry(host).or_default().push(write);
    }
    groups
}

const WEEKDAYS_LONG: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
const WEEKDAYS_SHORT: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MONTHS_SHORT: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

/// Clock format for snooze time formatting (`en-US` = 12-hour, `en-GB` = 24-hour).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ClockFormat {
    #[default]
    Hour12,
    Hour24,
}

impl ClockFormat {
    #[must_use]
    pub fn from_locale(locale: &str) -> Self {
        let stripped = locale.split(['.', '@']).next().unwrap_or("").trim();
        let lower = stripped.replace('_', "-").to_ascii_lowercase();
        let mut parts = lower.split('-');
        let lang = parts.next().unwrap_or("");
        let region = parts.next().unwrap_or("");
        // 12-hour locales (US, Canada, Australia, New Zealand, Philippines, India, etc.).
        if lang == "en" {
            return match region {
                "" | "us" | "ca" | "au" | "nz" | "ph" | "in" | "sg" | "my" | "hk" | "ie" => Self::Hour12,
                _ => Self::Hour24,
            };
        }
        // Most non-English locales (Europe, East Asia, Latin America) use 24-hour clocks.
        match lang {
            "de" | "fr" | "es" | "it" | "nl" | "pt" | "sv" | "no" | "nb" | "nn" | "da" | "fi" | "pl" | "cs" | "sk"
            | "hu" | "ro" | "bg" | "hr" | "sr" | "uk" | "ru" | "tr" | "ja" | "zh" | "vi" | "id" | "th" | "he"
            | "uk-ua" => Self::Hour24,
            _ => Self::Hour12,
        }
    }
}

/// `toLocaleTimeString([], { hour: "numeric", minute: "2-digit" })`.
#[must_use]
pub fn format_clock_time(hour: u32, minute: u32, clock: ClockFormat) -> String {
    format_time(hour, minute, clock, false)
}

fn format_time(hour: u32, minute: u32, clock: ClockFormat, compact_on_hour: bool) -> String {
    match clock {
        ClockFormat::Hour24 => format!("{hour:02}:{minute:02}"),
        ClockFormat::Hour12 => {
            let period = if hour < 12 { "AM" } else { "PM" };
            let h12 = match hour % 12 {
                0 => 12,
                h => h,
            };
            if compact_on_hour && minute == 0 {
                format!("{h12} {period}")
            } else {
                format!("{h12}:{minute:02} {period}")
            }
        }
    }
}

/// `formatSnoozeUntil(until, now, locale)`.
#[must_use]
pub fn format_snooze_until(until: f64, now: f64, utc_offset_ms: i64, clock: ClockFormat) -> String {
    let at = local_datetime(until, utc_offset_ms);
    let today = local_datetime(now, utc_offset_ms);
    let time = format_time(at.hour, at.minute, clock, false);
    let days = at.epoch_days - today.epoch_days;
    if days <= 0 {
        return time;
    }
    if days == 1 {
        return format!("tomorrow, {time}");
    }
    if days < 7 {
        return format!("{}, {time}", WEEKDAYS_LONG[at.weekday as usize]);
    }
    format!("{}, {} {}, {time}", WEEKDAYS_SHORT[at.weekday as usize], MONTHS_SHORT[(at.month - 1) as usize], at.day)
}

/// `formatSnoozeMenuTime(until, now, locale)`.
#[must_use]
pub fn format_snooze_menu_time(until: f64, now: f64, utc_offset_ms: i64, clock: ClockFormat) -> String {
    let at = local_datetime(until, utc_offset_ms);
    let today = local_datetime(now, utc_offset_ms);
    let time = format_time(at.hour, at.minute, clock, false);
    let days = at.epoch_days - today.epoch_days;
    if days <= 0 {
        return time;
    }
    if days < 7 {
        return format!("{} {time}", WEEKDAYS_SHORT[at.weekday as usize]);
    }
    format!("{} {}, {time}", MONTHS_SHORT[(at.month - 1) as usize], at.day)
}

/// `formatSnoozeStatus(until, now, locale)`.
#[must_use]
pub fn format_snooze_status(until: f64, now: f64, utc_offset_ms: i64, clock: ClockFormat) -> String {
    let at = local_datetime(until, utc_offset_ms);
    let today = local_datetime(now, utc_offset_ms);
    let days = at.epoch_days - today.epoch_days;
    if days >= 7 {
        return format!("{} {}", MONTHS_SHORT[(at.month - 1) as usize], at.day);
    }
    let time = format_time(at.hour, at.minute, clock, true);
    if days <= 0 {
        return time;
    }
    format!("{} {time}", WEEKDAYS_SHORT[at.weekday as usize])
}

/// `inboxTriageToastTitle(batch, formatUntil)`.
#[must_use]
pub fn inbox_triage_toast_title(
    kind: InboxTriageKind,
    item_count: usize,
    until: Option<f64>,
    format_until: impl Fn(f64) -> String,
) -> String {
    if item_count == 1 {
        return match kind {
            InboxTriageKind::Pin => "Pinned".to_owned(),
            InboxTriageKind::Unpin => "Unpinned".to_owned(),
            InboxTriageKind::Done => "Marked done".to_owned(),
            InboxTriageKind::Undone => "Marked not done".to_owned(),
            InboxTriageKind::Snooze => match until {
                None => "Snoozed".to_owned(),
                Some(at) => format!("Snoozed until {}", format_until(at)),
            },
            InboxTriageKind::Unsnooze => "Unsnoozed".to_owned(),
        };
    }
    let verb = match kind {
        InboxTriageKind::Pin => "pinned",
        InboxTriageKind::Unpin => "unpinned",
        InboxTriageKind::Done => "marked done",
        InboxTriageKind::Undone => "marked not done",
        InboxTriageKind::Snooze => "snoozed",
        InboxTriageKind::Unsnooze => "unsnoozed",
    };
    format!("{item_count} chats {verb}")
}

/// `inboxTriageUndoConflictText(conflicts, total)`.
#[must_use]
pub fn inbox_triage_undo_conflict_text(conflicts: usize, total: usize) -> String {
    if total == 1 {
        return "That chat changed since, so Undo left it as it is.".to_owned();
    }
    if conflicts >= total {
        return "Those chats changed since, so Undo left them as they are.".to_owned();
    }
    if conflicts == 1 {
        "1 chat changed since, so Undo left it as it is.".to_owned()
    } else {
        format!("{conflicts} chats changed since, so Undo left them as they are.")
    }
}
