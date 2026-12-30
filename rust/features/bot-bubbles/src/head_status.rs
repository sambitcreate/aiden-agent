//! What a closed head shows about its Bot: name, working state, Needs you,
//! unread reply count, accessible label, and hover peek line.
//! Mirrors `renderer/bot-bubbles/bot-head-status.ts` and the reply-counting
//! helpers in `renderer/shared/bot-live.ts`.

use std::collections::{HashMap, HashSet};

/// How many reply times a summary carries: enough for a "99+" badge.
pub const BOT_RECENT_REPLY_LIMIT: usize = 100;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BotSessionKind {
    #[default]
    Idle,
    Running,
    Paused,
    Unavailable,
    NeedsModel,
    ModelError,
    Interrupted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PeerDirection {
    Sent,
    Received,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PeerMessageKind {
    Request,
    Question,
    Result,
    Notice,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BotTranscriptEntry {
    User {
        id: String,
        text: String,
        image_count: usize,
        at: Option<i64>,
    },
    Assistant {
        id: String,
        text: String,
        at: Option<i64>,
    },
    Peer {
        id: String,
        exchange_id: String,
        direction: PeerDirection,
        peer_bot_id: String,
        peer_name: String,
        message_kind: PeerMessageKind,
        is_final: bool,
        at: Option<i64>,
    },
    Routine {
        id: String,
        label: String,
        at: Option<i64>,
    },
    Issue {
        id: String,
        open: bool,
        at: Option<i64>,
    },
    /// What a routine did in its own conversation, with its name before it.
    RoutineReport {
        id: String,
        text: String,
        at: Option<i64>,
    },
    /// The person's answer to a question card.
    QuestionAnswer {
        id: String,
        text: String,
        at: Option<i64>,
    },
    /// What the person did with a hand-off card, already as its one line (`botHandoffResultLine`).
    HandoffResult {
        id: String,
        line: String,
        at: Option<i64>,
    },
}

/// The person paused the Bot: nothing runs until they resume it.
pub const BOT_PAUSED_ROW_LABEL: &str = "Paused";
/// A turn that stopped before it finished.
pub const BOT_INTERRUPTED_ROW_LABEL: &str = "Interrupted — tap to resume";
pub const BOT_NEEDS_MODEL_LABEL: &str = "Needs an AI model";
pub const BOT_UNAVAILABLE_LABEL: &str = "Bots are open in another Aiden window.";
pub const BOT_WORKING_LINE: &str = "Thinking…";
pub const BOT_WAITING_LINE: &str = "Waiting for you";

/// The one plain-language status a Bot shows instead of its preview (`botRowStatusLabel`).
pub fn bot_row_status_label(state: BotSessionKind) -> Option<&'static str> {
    match state {
        BotSessionKind::Paused => Some(BOT_PAUSED_ROW_LABEL),
        BotSessionKind::Interrupted => Some(BOT_INTERRUPTED_ROW_LABEL),
        BotSessionKind::NeedsModel => Some(BOT_NEEDS_MODEL_LABEL),
        BotSessionKind::Unavailable => Some(BOT_UNAVAILABLE_LABEL),
        BotSessionKind::Idle | BotSessionKind::Running | BotSessionKind::ModelError => None,
    }
}

impl BotTranscriptEntry {
    pub fn id(&self) -> &str {
        match self {
            Self::User { id, .. }
            | Self::Assistant { id, .. }
            | Self::Peer { id, .. }
            | Self::Routine { id, .. }
            | Self::Issue { id, .. }
            | Self::RoutineReport { id, .. }
            | Self::QuestionAnswer { id, .. }
            | Self::HandoffResult { id, .. } => id,
        }
    }

    /// The words a mini chat shows for it, and whether the person said them.
    pub(crate) fn spoken(&self) -> Option<(&str, bool)> {
        match self {
            Self::Assistant { text, .. } | Self::RoutineReport { text, .. } => Some((text, false)),
            Self::User { text, .. } | Self::QuestionAnswer { text, .. } | Self::HandoffResult { line: text, .. } => {
                Some((text, true))
            }
            Self::Peer { .. } | Self::Routine { .. } | Self::Issue { .. } => None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BotLiveSnapshotData {
    pub state: BotSessionKind,
    pub entries: Vec<BotTranscriptEntry>,
    pub has_question: bool,
    pub has_handoff: bool,
    pub has_access_request: bool,
    pub pending_plan: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BotLiveSummaryData {
    pub bot_id: String,
    pub preview: Option<String>,
    pub state: BotSessionKind,
    pub needs_you: bool,
    pub last_reply_at: Option<i64>,
    pub recent_reply_at: Option<Vec<i64>>,
}

struct PeerAttention {
    quiet: HashSet<String>,
    finals: HashMap<String, (String, Option<i64>)>,
}

/// Peer input and a turn that delegates are quiet until the host seals the root's final marker.
fn peer_attention(entries: &[BotTranscriptEntry]) -> PeerAttention {
    let mut quiet = HashSet::new();
    let mut finals = HashMap::new();
    let mut returns: HashMap<String, (usize, usize)> = HashMap::new();
    let mut start = 0usize;
    let mut unattended = false;
    let mut active_return: Option<String> = None;

    for (index, entry) in entries.iter().enumerate() {
        let is_input = match entry {
            BotTranscriptEntry::User { .. } | BotTranscriptEntry::Routine { .. } => true,
            BotTranscriptEntry::Peer { is_final, direction, message_kind, .. } => {
                !*is_final
                    && *direction == PeerDirection::Received
                    && matches!(
                        message_kind,
                        PeerMessageKind::Request | PeerMessageKind::Question | PeerMessageKind::Result
                    )
            }
            _ => false,
        };
        if is_input {
            if let Some(ex) = active_return.take()
                && let Some(range) = returns.get_mut(&ex)
            {
                range.1 = index;
            }
            start = index;
            unattended = matches!(entry, BotTranscriptEntry::Peer { .. });
            if let BotTranscriptEntry::Peer { exchange_id, message_kind: PeerMessageKind::Result, .. } = entry {
                returns.insert(exchange_id.clone(), (index, entries.len()));
                active_return = Some(exchange_id.clone());
            }
        }

        if let BotTranscriptEntry::Peer {
            direction: PeerDirection::Sent,
            message_kind: PeerMessageKind::Request | PeerMessageKind::Question,
            ..
        } = entry
        {
            unattended = true;
            for candidate in &entries[start..index] {
                if let BotTranscriptEntry::Assistant { id, .. } = candidate {
                    quiet.insert(id.clone());
                }
            }
        }

        if let BotTranscriptEntry::Assistant { id, .. } = entry
            && unattended
        {
            quiet.insert(id.clone());
        }

        if let BotTranscriptEntry::Peer { id, exchange_id, is_final: true, at, .. } = entry {
            let mut answer: Option<(&str, Option<i64>)> = None;
            if let Some(&(range_start, range_end)) = returns.get(exchange_id) {
                let end = range_end.min(index);
                if range_start + 1 < end {
                    for candidate in &entries[range_start + 1..end] {
                        if let BotTranscriptEntry::Assistant { text, at: ans_at, .. } = candidate
                            && !text.trim().is_empty()
                        {
                            answer = Some((text.as_str(), *ans_at));
                        }
                    }
                }
            }
            let text = answer.map(|(t, _)| t.to_owned()).unwrap_or_else(|| "Delegated task update".to_owned());
            let final_at = at.or_else(|| answer.and_then(|(_, a)| a));
            finals.insert(id.clone(), (text, final_at));
        }
    }

    PeerAttention { quiet, finals }
}

/// The newest person-facing reply timestamp; peer intermediates do not create unread attention.
pub fn bot_last_reply_at(entries: &[BotTranscriptEntry]) -> Option<i64> {
    let attention = peer_attention(entries);
    for entry in entries.iter().rev() {
        if let Some((_, Some(at))) = attention.finals.get(entry.id()) {
            return Some(*at);
        }
        if let BotTranscriptEntry::RoutineReport { at: Some(at), .. } = entry {
            return Some(*at);
        }
        if let BotTranscriptEntry::Assistant { id, text, at: Some(at) } = entry
            && !attention.quiet.contains(id)
            && !text.trim().is_empty()
        {
            return Some(*at);
        }
    }
    None
}

/// When the newest person-facing replies arrived, newest first.
pub fn bot_recent_reply_times(entries: &[BotTranscriptEntry], limit: usize) -> Vec<i64> {
    let attention = peer_attention(entries);
    let mut times = Vec::new();
    for entry in entries.iter().rev() {
        if times.len() >= limit {
            break;
        }
        if let Some((_, Some(at))) = attention.finals.get(entry.id()) {
            times.push(*at);
        } else if let BotTranscriptEntry::RoutineReport { at: Some(at), .. } = entry {
            times.push(*at);
        } else if let BotTranscriptEntry::Assistant { id, text, at: Some(at) } = entry
            && !attention.quiet.contains(id)
            && !text.trim().is_empty()
        {
            times.push(*at);
        }
    }
    times
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The latest preview line from transcript entries.
pub fn bot_transcript_preview(entries: &[BotTranscriptEntry]) -> Option<String> {
    let attention = peer_attention(entries);
    for entry in entries.iter().rev() {
        if let Some((text, _)) = attention.finals.get(entry.id()) {
            return Some(one_line(text));
        }
        match entry {
            BotTranscriptEntry::Assistant { id, text, .. }
                if !attention.quiet.contains(id) && !text.trim().is_empty() =>
            {
                return Some(one_line(text));
            }
            BotTranscriptEntry::User { text, image_count, .. } if !text.trim().is_empty() || *image_count > 0 => {
                if !text.trim().is_empty() {
                    return Some(one_line(text));
                }
                return Some(if *image_count == 1 { "Photo".to_owned() } else { format!("{image_count} photos") });
            }
            BotTranscriptEntry::QuestionAnswer { text, .. } => return Some(one_line(text)),
            BotTranscriptEntry::HandoffResult { line, .. } => return Some(one_line(line)),
            BotTranscriptEntry::RoutineReport { text, .. } => return Some(one_line(text)),
            BotTranscriptEntry::Routine { label, .. } => return Some(label.clone()),
            _ => {}
        }
    }
    None
}

/// How many replies the person hasn't seen, from person-facing reply times (newest first).
pub fn bot_unread_reply_count(reply_times: &[i64], seen_at: i64) -> usize {
    let Some(&newest) = reply_times.first() else {
        return 0;
    };
    if newest <= seen_at {
        return 0;
    }
    reply_times.iter().filter(|&&at| at > seen_at).count().max(1)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotHeadStatus {
    pub loading: bool,
    pub name: String,
    pub working: bool,
    pub needs_you: bool,
    /// `Some(n)` for exact count (0 = read), `None` when unread is known but exact count is unknown.
    pub unread_count: Option<usize>,
    pub unread: bool,
    pub line: Option<String>,
}

/// Compute a head's status from its Bot name, optional live snapshot, summary,
/// seen watermark, and whether its mini chat is currently open (`viewing`).
pub fn compute_bot_head_status(
    bot_name: Option<&str>,
    loading: bool,
    snapshot: Option<&BotLiveSnapshotData>,
    summary: Option<&BotLiveSummaryData>,
    seen_at: i64,
    viewing: bool,
) -> BotHeadStatus {
    let open_issue =
        snapshot.is_some_and(|s| s.entries.iter().any(|e| matches!(e, BotTranscriptEntry::Issue { open: true, .. })));
    let snapshot_needs = snapshot
        .is_some_and(|s| s.has_question || s.has_handoff || s.has_access_request || s.pending_plan || open_issue);
    let needs_you = summary.is_some_and(|s| s.needs_you) || snapshot_needs;
    let state = snapshot.map(|s| s.state).or_else(|| summary.map(|s| s.state)).unwrap_or(BotSessionKind::Idle);
    let working = state == BotSessionKind::Running;

    let unread_count = if viewing {
        Some(0)
    } else if let Some(snap) = snapshot {
        let times = bot_recent_reply_times(&snap.entries, BOT_RECENT_REPLY_LIMIT);
        Some(bot_unread_reply_count(&times, seen_at))
    } else {
        let last_reply_at = summary.and_then(|s| s.last_reply_at);
        let recent = summary.and_then(|s| s.recent_reply_at.as_deref());
        match last_reply_at {
            None => Some(0),
            Some(at) if at <= seen_at => Some(0),
            Some(_) => recent.map(|r| bot_unread_reply_count(r, seen_at)),
        }
    };

    let unread = unread_count.is_none_or(|c| c > 0);
    // With a live chat, its transcript is the whole truth; the summary's preview may be older.
    let preview = match snapshot {
        Some(snapshot) => bot_transcript_preview(&snapshot.entries),
        None => summary.and_then(|s| s.preview.clone()),
    };
    let line = bot_name.and_then(|_| {
        if needs_you {
            Some(BOT_WAITING_LINE.to_owned())
        } else if working {
            Some(BOT_WORKING_LINE.to_owned())
        } else {
            bot_row_status_label(state).map(str::to_owned).or(preview)
        }
    });

    BotHeadStatus {
        loading,
        name: bot_name.unwrap_or("Bot").to_owned(),
        working,
        needs_you,
        unread_count,
        unread,
        line,
    }
}

/// The count as the badge and the head's name say it: "99+" past 99.
pub fn bot_unread_badge(count: usize) -> String {
    if count > 99 { "99+".to_owned() } else { count.to_string() }
}

/// The head's accessible name, e.g. `"Penny, 2 unread, needs you. Enter opens, Delete closes."`
pub fn bot_head_label(status: &BotHeadStatus) -> String {
    let mut parts = vec![status.name.clone()];
    if status.unread {
        match status.unread_count {
            None => parts.push("unread".to_owned()),
            Some(count) => parts.push(format!("{} unread", bot_unread_badge(count))),
        }
    }
    if status.needs_you {
        parts.push("needs you".to_owned());
    }
    if status.working {
        parts.push("working".to_owned());
    }
    format!("{}. Enter opens, Delete closes.", parts.join(", "))
}
