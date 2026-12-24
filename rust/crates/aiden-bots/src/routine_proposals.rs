//! Bot-proposed routines (`main/services/bot-routine-proposals.ts`).
//!
//! Stores pending/settled routine proposals in `<profile>/bots/<dir>/routine-proposals.json`,
//! appends conversation proposal/status entries, enforces pending limit (2), cooling-off
//! (3 of last 5 declines for 7d), 30-day same-name decline backoff, shared suggestion budget,
//! two-phase card revision recovery, and conversation-authoritative acceptance.

#![allow(clippy::type_complexity)]

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use aiden_schedule::bot_routine::parse_bot_routine_schedule;
pub use aiden_schedule::trigger::is_private_watch_address;

use crate::issues::store::bot_session_directory;
use crate::json_file::{read_text, within_chars, write_private_json};
use crate::routine_label::bot_routine_timezone_name;
use crate::routine_trigger::{
    BotRoutineTrigger, BotWatchSource, format_bot_routine_trigger_label, parse_bot_routine_trigger,
};
use crate::scheduled_routines::bot_routine_label;
use crate::scheduled_routines::parse_text;
pub use crate::scheduled_routines::{BOT_ROUTINE_NAME_LIMIT, BOT_ROUTINE_PROMPT_LIMIT};
use crate::suggestion_budget::BOT_SUGGESTION_LIMIT_MESSAGE;

mod change;

pub use change::{BotRoutineProposalChange, RoutineChangeOutcome, RoutineDefinition, RoutineRepair, read_stored_card};

/// On-disk proposals filename (`BOT_ROUTINE_PROPOSALS_FILE`).
pub const BOT_ROUTINE_PROPOSALS_FILE: &str = "routine-proposals.json";
/// Conversation entry kind for a proposal card (`BOT_ROUTINE_PROPOSAL_ENTRY_KIND`).
pub const BOT_ROUTINE_PROPOSAL_ENTRY_KIND: &str = "aiden.routine-proposal";
/// Conversation entry kind for a proposal status update (`BOT_ROUTINE_PROPOSAL_STATUS_ENTRY_KIND`).
pub const BOT_ROUTINE_PROPOSAL_STATUS_ENTRY_KIND: &str = "aiden.routine-proposal-status";
/// Max simultaneous pending proposals per Bot (`BOT_ROUTINE_PROPOSAL_PENDING_LIMIT`).
pub const BOT_ROUTINE_PROPOSAL_PENDING_LIMIT: usize = 2;
/// Max characters in proposal reason (`BOT_ROUTINE_PROPOSAL_REASON_LIMIT`).
pub const BOT_ROUTINE_PROPOSAL_REASON_LIMIT: usize = 280;
/// Max event routines per Bot (`BOT_EVENT_ROUTINES_MAX`).
pub const BOT_EVENT_ROUTINES_MAX: usize = 16;
/// Cooling window size (`BOT_ROUTINE_PROPOSAL_COOLING.window`).
pub const COOLING_WINDOW: usize = 5;
/// Dismissals in window to trigger cooling off (`BOT_ROUTINE_PROPOSAL_COOLING.dismissals`).
pub const COOLING_DISMISSALS: usize = 3;
/// Cooling-off duration: 7 days in ms (`BOT_ROUTINE_PROPOSAL_COOLING.coolMs`).
pub const COOLING_MS: i64 = 7 * 86_400_000;
/// Same-name decline duration: 30 days in ms (`BOT_ROUTINE_PROPOSAL_COOLING.sameNameMs`).
pub const SAME_NAME_MS: i64 = 30 * 86_400_000;
/// Max recent decisions returned (`BOT_ROUTINE_PROPOSAL_COOLING.recent`).
pub const RECENT_DECISIONS_LIMIT: usize = 10;
const SETTLED_PROPOSALS_KEPT: usize = 50;

/// Valid decline reasons (`BOT_ROUTINE_PROPOSAL_DECLINE_REASONS`).
pub const BOT_ROUTINE_PROPOSAL_DECLINE_REASONS: [&str; 4] = ["not_useful", "wrong_time", "already_have", "other"];

const DECLINED_BEFORE_MSG: &str = "The person declined a routine like this recently. Don't suggest it again on your own; if they asked for it, propose it again with requested set to true.";

/// Proposal card entry data (`BotRoutineProposalEntryData`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotRoutineProposalEntryData {
    /// Proposal UUID.
    pub proposal_id: String,
    /// Routine name.
    pub name: String,
    /// Routine prompt.
    pub prompt: String,
    /// Display label.
    pub label: String,
    /// Optional reason.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Schedule JSON (mutually exclusive with `trigger`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedule: Option<Value>,
    /// Timezone (present with `schedule`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timezone: Option<String>,
    /// Trigger JSON (mutually exclusive with `schedule`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger: Option<Value>,
    /// The routine this card changes; without it, accepting adds a routine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub change: Option<BotRoutineProposalChange>,
}

/// The card is gone, replaced or not this device's to answer.
const NOT_AVAILABLE: &str = "This routine suggestion is no longer available.";

/// Stored proposal record (`BotRoutineProposalRecord`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotRoutineProposalRecord {
    /// Proposal UUID.
    pub proposal_id: String,
    /// Routine name.
    pub name: String,
    /// Routine prompt.
    pub prompt: String,
    /// Optional reason.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// `"pending" | "accepted" | "dismissed"`.
    pub status: String,
    /// Created timestamp (ms).
    pub created_at: i64,
    /// Trigger JSON.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger: Option<Value>,
    /// Schedule JSON.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedule: Option<Value>,
    /// Timezone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timezone: Option<String>,
    /// Display label.
    pub label: String,
    /// Proposal ID that this record revises.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revises: Option<String>,
    /// Whether the replacement card was appended to the conversation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision_shown: Option<bool>,
    /// Created routine ID when accepted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routine_id: Option<String>,
    /// Optional decline reason.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decline_reason: Option<String>,
    /// `"host"` when settled by host (never counts as a decline). A change the person turned down
    /// has it too, with `turned_down`: the Electron app, which knows nothing of changes, would
    /// count it against the Bot's own suggestions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settled_by: Option<String>,
    /// The person turned this change down. Rust only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turned_down: Option<bool>,
    /// Replacement proposal ID when revised.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub superseded_by: Option<String>,
    /// Decided timestamp (ms).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decided_at: Option<i64>,
    /// The routine this card changes; without it, accepting adds a routine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub change: Option<BotRoutineProposalChange>,
    /// `Some(false)` when the Bot wrote it in a conversation that had read no outside content. Rust
    /// only: main keeps the field and never sets it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_outside: Option<bool>,
}

impl BotRoutineProposalRecord {
    /// One stored record (`isRecord`): a broken one is dropped, and a broken optional field drops
    /// only itself.
    fn parse(value: &Value) -> Option<Self> {
        let mut fields = value.as_object()?.clone();
        let is_text = |key: &str| fields.get(key).is_some_and(Value::is_string);
        let is_object = |key: &str| fields.get(key).is_some_and(Value::is_object);
        let what_runs = if is_object("trigger") {
            !fields.contains_key("schedule") && !fields.contains_key("timezone")
        } else {
            is_object("schedule") && is_text("timezone")
        };
        let known_status =
            matches!(fields.get("status").and_then(Value::as_str), Some("pending" | "accepted" | "dismissed"));
        let revision = fields.get("revises").is_none_or(Value::is_string)
            && fields.get("revisionShown").is_none_or(|shown| *shown == Value::Bool(true));
        if !what_runs || !known_status || !revision {
            return None;
        }
        if !is_object("trigger") {
            fields.shift_remove("trigger");
        }
        for key in ["reason", "routineId", "declineReason", "settledBy", "supersededBy"] {
            if fields.get(key).is_some_and(|value| !value.is_string()) {
                fields.shift_remove(key);
            }
        }
        if fields.get("turnedDown").is_some_and(|value| !value.is_boolean()) {
            fields.shift_remove("turnedDown");
        }
        if fields.get("readOutside").is_some_and(|value| !value.is_boolean()) {
            fields.shift_remove("readOutside");
        }
        for key in ["createdAt", "decidedAt"] {
            match fields.get(key).map(Value::as_f64) {
                Some(Some(at)) => fields.insert(key.to_owned(), json!(at as i64)),
                Some(None) => fields.shift_remove(key),
                None => None,
            };
        }
        serde_json::from_value(Value::Object(fields)).ok()
    }

    /// When the person answered this card; nothing while it waits or when the host settled it.
    fn answered_at(&self) -> Option<i64> {
        let by_person = self.settled_by.as_deref() != Some("host") || self.turned_down == Some(true);
        self.decided_at.filter(|_| by_person && self.status != "pending")
    }

    /// Whether this card is for the routine named `wanted` ([`normalized_proposal_name`]): by the
    /// name it gives, or for a change by the one the routine had.
    fn names(&self, wanted: &str) -> bool {
        normalized_proposal_name(&self.name) == wanted
            || self.change.as_ref().is_some_and(|change| normalized_proposal_name(&change.from.name) == wanted)
    }

    /// When the routine would run, as its card says it (`botRoutineProposalWhen`).
    fn when(&self) -> String {
        match (&self.trigger, &self.timezone) {
            (None, Some(timezone)) => format!("{} · {}", self.label, bot_routine_timezone_name(timezone)),
            _ => self.label.clone(),
        }
    }

    /// A waiting proposal for `content` (`recordOf`).
    fn waiting(
        proposal_id: String,
        content: ParsedContent,
        change: Option<BotRoutineProposalChange>,
        reason: Option<String>,
        created_at: i64,
    ) -> Self {
        let (name, prompt, trigger, schedule, timezone, label) = match content {
            ParsedContent::Scheduled { name, prompt, schedule, timezone, label } => {
                (name, prompt, None, Some(schedule), Some(timezone), label)
            }
            ParsedContent::Triggered { name, prompt, trigger, label } => {
                (name, prompt, Some(trigger), None, None, label)
            }
        };
        Self {
            proposal_id,
            name,
            prompt,
            reason,
            status: "pending".into(),
            created_at,
            trigger,
            schedule,
            timezone,
            label,
            revises: None,
            revision_shown: None,
            routine_id: None,
            decline_reason: None,
            settled_by: None,
            turned_down: None,
            superseded_by: None,
            decided_at: None,
            change,
            read_outside: None,
        }
    }

    /// Extract entry data payload for conversation cards.
    pub fn entry_data(&self) -> BotRoutineProposalEntryData {
        BotRoutineProposalEntryData {
            proposal_id: self.proposal_id.clone(),
            name: self.name.clone(),
            prompt: self.prompt.clone(),
            label: self.label.clone(),
            reason: self.reason.clone(),
            schedule: self.schedule.clone(),
            timezone: self.timezone.clone(),
            trigger: self.trigger.clone(),
            change: self.change.clone(),
        }
    }
}

/// Recent decision summary (`BotRoutineProposalDecisionSummary`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotRoutineProposalDecisionSummary {
    /// Routine name.
    pub name: String,
    /// Label.
    pub label: String,
    /// `"accepted" | "dismissed"`.
    pub status: String,
    /// Optional decline reason.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Decided timestamp (ms).
    pub decided_at: i64,
    /// [`BotRoutineProposalRecord::read_outside`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_outside: Option<bool>,
}

/// Pending proposal summary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingProposalSummary {
    /// Proposal ID.
    pub proposal_id: String,
    /// Routine name.
    pub name: String,
    /// Display label.
    pub label: String,
    /// [`BotRoutineProposalRecord::read_outside`].
    pub read_outside: Option<bool>,
}

/// Backoff decision (`proposalBackoff`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProposalBackoff {
    /// Cooling off until timestamp (ms).
    CoolingOff {
        /// Expiry timestamp (ms).
        until: i64,
    },
    /// Same name declined within 30 days.
    DeclinedBefore,
}

/// Input to `propose` / `revise` (`BotRoutineProposalInput`).
#[derive(Debug, Clone, Default)]
pub struct BotRoutineProposalInput {
    /// Routine name.
    pub name: String,
    /// Routine prompt.
    pub prompt: String,
    /// Schedule JSON (mutually exclusive with `trigger`).
    pub schedule: Option<Value>,
    /// Trigger JSON (mutually exclusive with `schedule`).
    pub trigger: Option<Value>,
    /// Optional reason.
    pub reason: Option<String>,
    /// Whether the Bot claims the person asked for it.
    pub requested: bool,
    /// Whether this is a host-queued follow-up.
    pub host_follow_up: bool,
    /// The newest **Fix with Aiden** request in this conversation, as the app saved it.
    pub repair: Option<RoutineRepair>,
    /// Whether the conversation it was written in had read outside content, when that is known.
    pub read_outside: Option<bool>,
}

/// Result of `propose`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::large_enum_variant)]
pub enum BotRoutineProposeResult {
    /// Proposal created and card shown.
    Ok {
        /// Card data.
        proposal: BotRoutineProposalEntryData,
    },
    /// Refused.
    Err {
        /// `"too_many_pending" | "invalid" | "cooling_off" | "declined_before" | "suggestion_limit"`.
        code: String,
        /// Safe message.
        error: String,
        /// Optional cooling-off expiry.
        until: Option<i64>,
    },
}

/// Result of `revise`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::large_enum_variant)]
pub enum BotRoutineReviseResult {
    /// Revised successfully.
    Ok {
        /// New card data.
        proposal: BotRoutineProposalEntryData,
        /// Replaced proposal ID.
        replaced: String,
    },
    /// Refused.
    Err {
        /// `"invalid" | "not_found" | "not_pending" | "declined_before"`.
        code: String,
        /// Safe message.
        error: String,
    },
}

/// Result of `withdraw`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotRoutineWithdrawResult {
    /// The card no longer waits for an answer.
    Ok {
        /// The withdrawn proposal ID.
        proposal_id: String,
    },
    /// Refused.
    Err {
        /// `"not_found" | "not_pending"`.
        code: String,
        /// Safe message.
        error: String,
    },
}

/// How a waiting card ends.
enum CardAnswer {
    /// The person added the routine.
    Accepted { routine_id: String },
    /// Turned down by the person, or by the host on their behalf.
    Dismissed { reason: Option<String>, by_host: bool },
    /// A newer card took its place.
    Replaced { by: String },
}

impl CardAnswer {
    fn status(&self) -> &'static str {
        match self {
            Self::Accepted { .. } => "accepted",
            Self::Dismissed { .. } | Self::Replaced { .. } => "dismissed",
        }
    }
}

/// Parsed respond input (`BotRoutineProposalRespondInput`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotRoutineProposalRespondInput {
    /// Bot ID.
    pub bot_id: String,
    /// Lowercased proposal UUID.
    pub proposal_id: String,
    /// `"accept" | "dismiss"`.
    pub decision: String,
    /// Optional decline reason (only with `"dismiss"`).
    pub reason: Option<String>,
    /// Optional `"host"` marker.
    pub settled_by: Option<String>,
}

/// Result of `respond` (`BotRoutineProposalServiceRespondResult`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotRoutineProposalRespondResult {
    /// `"accepted" | "dismissed"`.
    pub status: String,
    /// Created routine ID when accepted.
    pub routine_id: Option<String>,
    /// One-time link token when accepting a new link event routine.
    pub token: Option<String>,
}

/// Conversation entry passed to `conversation_entries`.
#[derive(Debug, Clone)]
pub struct ProposalConversationEntry {
    /// Entry kind.
    pub kind: String,
    /// Entry JSON data.
    pub data: Value,
}

/// Normalize proposal names for loose comparison (`normalizedProposalName`).
pub fn normalized_proposal_name(name: &str) -> String {
    name.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

/// Evaluate cooling-off and same-name decline backoff (`proposalBackoff`).
pub fn proposal_backoff(records: &[BotRoutineProposalRecord], name: &str, now: i64) -> Option<ProposalBackoff> {
    let mut settled: Vec<(i64, &BotRoutineProposalRecord)> =
        records.iter().filter_map(|record| Some((record.answered_at()?, record))).collect();
    settled.sort_by_key(|(at, _)| std::cmp::Reverse(*at));

    // Turning down a fix the person asked for says nothing about suggestions in general.
    let window = settled.iter().filter(|(_, record)| record.change.is_none()).take(COOLING_WINDOW);
    let dismissed: Vec<i64> = window.filter(|(_, record)| record.status == "dismissed").map(|(at, _)| *at).collect();
    if dismissed.len() >= COOLING_DISMISSALS {
        let until = dismissed[0] + COOLING_MS;
        if until > now {
            return Some(ProposalBackoff::CoolingOff { until });
        }
    }
    let wanted = normalized_proposal_name(name);
    let declined_same = settled
        .iter()
        .any(|(at, record)| record.status == "dismissed" && record.names(&wanted) && now - at < SAME_NAME_MS);
    if declined_same { Some(ProposalBackoff::DeclinedBefore) } else { None }
}

/// Validate proposal UUID (`parseBotRoutineProposalId`).
#[allow(clippy::expect_used, reason = "compile-time constant regex")]
pub fn parse_bot_routine_proposal_id(value: &str) -> Result<String, String> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(r"(?i)^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$").expect("regex")
    });
    if re.is_match(value) { Ok(value.to_lowercase()) } else { Err("Invalid routine suggestion response.".into()) }
}

/// Strict parser for `bots:routineProposals:respond` (`parseBotRoutineProposalRespond`).
pub fn parse_bot_routine_proposal_respond(value: &Value) -> Result<BotRoutineProposalRespondInput, String> {
    let invalid = || "Invalid routine suggestion response.".to_owned();
    let obj = value.as_object().ok_or_else(invalid)?;
    for req in ["botId", "proposalId", "decision"] {
        if !obj.contains_key(req) {
            return Err(invalid());
        }
    }
    for k in obj.keys() {
        if !matches!(k.as_str(), "botId" | "proposalId" | "decision" | "reason") {
            return Err(invalid());
        }
    }
    let bot_id = obj.get("botId").and_then(Value::as_str).ok_or_else(invalid)?;
    if bot_id.is_empty()
        || bot_id.len() > 160
        || !bot_id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
    {
        return Err(invalid());
    }
    let proposal_id =
        parse_bot_routine_proposal_id(obj.get("proposalId").and_then(Value::as_str).ok_or_else(invalid)?)?;
    let decision = obj.get("decision").and_then(Value::as_str).ok_or_else(invalid)?;
    if decision != "accept" && decision != "dismiss" {
        return Err(invalid());
    }
    let reason = match obj.get("reason") {
        None => None,
        Some(v) => {
            if decision != "dismiss" {
                return Err(invalid());
            }
            let s = v.as_str().ok_or_else(invalid)?;
            if !BOT_ROUTINE_PROPOSAL_DECLINE_REASONS.contains(&s) {
                return Err(invalid());
            }
            Some(s.to_owned())
        }
    };
    Ok(BotRoutineProposalRespondInput {
        bot_id: bot_id.to_owned(),
        proposal_id,
        decision: decision.to_owned(),
        reason,
        settled_by: None,
    })
}

/// Created scheduled routine handle.
#[derive(Debug, Clone)]
pub struct CreatedRoutineRef {
    /// Routine ID.
    pub id: String,
}

/// Created event routine handle (with one-time link token when applicable).
#[derive(Debug, Clone)]
pub struct CreatedEventRoutineRef {
    /// Routine ID.
    pub id: String,
    /// Optional one-time link token.
    pub token: Option<String>,
}

/// Scheduled routines port for `BotRoutineProposalService`.
pub trait ProposalScheduledRoutinesPort: Send + Sync {
    /// Create a scheduled routine from an accepted proposal.
    fn create(
        &self,
        bot_id: &str,
        name: &str,
        prompt: &str,
        schedule: &Value,
        timezone: &str,
        source_proposal_id: &str,
    ) -> Result<CreatedRoutineRef, String>;
    /// Find an existing routine created from `proposal_id`.
    fn find_by_source_proposal(&self, bot_id: &str, proposal_id: &str) -> Result<Option<CreatedRoutineRef>, String>;
    /// What this Bot's routine does now; nothing when it is gone or another Bot's.
    fn definition(&self, bot_id: &str, routine_id: &str) -> Result<Option<RoutineDefinition>, String>;
    /// Turn the routine from what a card showed into what the person accepted.
    fn change(
        &self,
        bot_id: &str,
        routine_id: &str,
        from: &RoutineDefinition,
        to: &RoutineDefinition,
    ) -> Result<RoutineChangeOutcome, String>;
}

/// Event routines port for `BotRoutineProposalService`.
pub trait ProposalEventRoutinesPort: Send + Sync {
    /// Create an event routine from an accepted proposal.
    fn create(
        &self,
        bot_id: &str,
        name: &str,
        prompt: &str,
        trigger: &Value,
        source_proposal_id: &str,
    ) -> Result<CreatedEventRoutineRef, String>;
    /// Find an existing event routine created from `proposal_id`.
    fn find_by_source_proposal(&self, bot_id: &str, proposal_id: &str) -> Result<Option<CreatedRoutineRef>, String>;
    /// Count existing event routines for `bot_id`.
    fn count(&self, bot_id: &str) -> Result<usize, String>;
}

/// Shared suggestion budget port (`BotSuggestionBudget`).
pub trait ProposalSuggestionBudgetPort: Send + Sync {
    /// Offer a suggestion; if allowed (or `always`), invoke `show` and return `Ok(true)`.
    fn offer(
        &self,
        bot_id: &str,
        kind: &str,
        always: bool,
        show: &mut dyn FnMut() -> Result<bool, String>,
    ) -> Result<bool, String>;
}

/// Dependencies for `BotRoutineProposalService`.
pub struct BotRoutineProposalServiceDeps {
    /// Profile directory resolver.
    pub profile_dir: Arc<dyn Fn() -> PathBuf + Send + Sync>,
    /// Scheduled routines port.
    pub routines: Arc<dyn ProposalScheduledRoutinesPort>,
    /// Optional event routines port.
    pub event_routines: Option<Arc<dyn ProposalEventRoutinesPort>>,
    /// Default timezone resolver.
    pub default_timezone: Arc<dyn Fn() -> String + Send + Sync>,
    /// Append conversation entry `(bot_id, kind, data)`.
    pub append_entry: Arc<dyn Fn(&str, &str, Value) -> Result<(), String> + Send + Sync>,
    /// Read conversation entries for `bot_id`.
    pub conversation_entries: Arc<dyn Fn(&str) -> Result<Vec<ProposalConversationEntry>, String> + Send + Sync>,
    /// Optional settlement listener.
    pub on_settled: Option<Arc<dyn Fn(&str, &str, &str) + Send + Sync>>,
    /// Optional revision listener.
    pub on_revised: Option<Arc<dyn Fn(&str, &str, &BotRoutineProposalEntryData) + Send + Sync>>,
    /// Optional shared suggestion budget.
    pub suggestion_budget: Option<Arc<dyn ProposalSuggestionBudgetPort>>,
    /// Whether the calling turn was started by the owner's own message.
    pub owner_asked: Option<Arc<dyn Fn(&str) -> bool + Send + Sync>>,
    /// Clock (ms).
    pub now: Arc<dyn Fn() -> i64 + Send + Sync>,
    /// UUID generator.
    pub new_id: Arc<dyn Fn() -> String + Send + Sync>,
}

fn waiting_records(records: &[BotRoutineProposalRecord]) -> Vec<&BotRoutineProposalRecord> {
    let replaced: HashSet<&str> =
        records
            .iter()
            .filter_map(|r| {
                if r.status == "pending" && r.revision_shown == Some(true) { r.revises.as_deref() } else { None }
            })
            .collect();
    records
        .iter()
        .filter(|r| {
            r.status == "pending"
                && !replaced.contains(r.proposal_id.as_str())
                && !(r.revises.is_some() && r.revision_shown != Some(true))
        })
        .collect()
}

fn validate_text(value: &str, what: &str) -> Result<String, String> {
    let t = value.trim();
    let limit = if what == "name" { BOT_ROUTINE_NAME_LIMIT } else { BOT_ROUTINE_PROMPT_LIMIT };
    if t.is_empty() || !within_chars(t, limit) || (what == "prompt" && t.encode_utf16().count() > limit) {
        return Err(if what == "name" {
            format!("Give the routine a name of at most {limit} characters.")
        } else {
            "Say what the routine should do, in at most 32 KB.".into()
        });
    }
    Ok(t.to_owned())
}

/// The trigger a Bot may propose, and its label. An address it proposes is marked, so every later
/// check refuses a private one.
fn proposed_trigger(value: &Value, refuse_private: bool) -> Result<(Value, String), String> {
    let mut trigger = parse_bot_routine_trigger(value)?;
    if let BotRoutineTrigger::Watch { source: BotWatchSource::Url { url, .. }, agent_proposed, .. } = &mut trigger {
        if refuse_private && is_private_watch_address(url) {
            return Err("A routine a Bot proposes can't watch this computer or a private network address. The person can set that up in the Bot's profile.".into());
        }
        *agent_proposed = Some(true);
    }
    let label = format_bot_routine_trigger_label(&trigger);
    Ok((serde_json::to_value(&trigger).map_err(|error| error.to_string())?, label))
}

/// The trimmed reason a proposal gives (`cleanReason`).
fn clean_reason(value: Option<&str>) -> Result<Option<String>, String> {
    let reason = value.map(str::trim);
    if reason.is_some_and(|reason| !within_chars(reason, BOT_ROUTINE_PROPOSAL_REASON_LIMIT)) {
        return Err(format!("The reason is at most {BOT_ROUTINE_PROPOSAL_REASON_LIMIT} characters."));
    }
    Ok(reason.map(str::to_owned))
}

enum ParsedContent {
    Scheduled { name: String, prompt: String, schedule: Value, timezone: String, label: String },
    Triggered { name: String, prompt: String, trigger: Value, label: String },
}

impl ParsedContent {
    fn name(&self) -> &str {
        match self {
            Self::Scheduled { name, .. } | Self::Triggered { name, .. } => name,
        }
    }

    fn key(&self) -> String {
        match self {
            Self::Scheduled { name, prompt, schedule, timezone, .. } => {
                json!([name, prompt, schedule, timezone]).to_string()
            }
            Self::Triggered { name, prompt, trigger, .. } => json!([name, prompt, trigger]).to_string(),
        }
    }

    fn definition(&self) -> Option<RoutineDefinition> {
        let Self::Scheduled { name, prompt, schedule, timezone, .. } = self else { return None };
        Some(RoutineDefinition {
            name: name.clone(),
            prompt: prompt.clone(),
            schedule: schedule.clone(),
            timezone: timezone.clone(),
        })
    }
}

/// Routine proposal service (`createBotRoutineProposalService`).
#[derive(Clone)]
pub struct BotRoutineProposalService {
    deps: Arc<BotRoutineProposalServiceDeps>,
    serial: Arc<Mutex<HashMap<String, Arc<Mutex<()>>>>>,
}

impl BotRoutineProposalService {
    /// Construct a new routine proposal service.
    pub fn new(deps: BotRoutineProposalServiceDeps) -> Self {
        Self { deps: Arc::new(deps), serial: Arc::new(Mutex::new(HashMap::new())) }
    }

    fn bot_lock(&self, bot_id: &str) -> Arc<Mutex<()>> {
        let mut map = self.serial.lock().unwrap_or_else(|e| e.into_inner());
        map.entry(bot_id.to_owned()).or_insert_with(|| Arc::new(Mutex::new(()))).clone()
    }

    fn file_of(&self, bot_id: &str) -> Result<PathBuf, String> {
        Ok(bot_session_directory(&(self.deps.profile_dir)(), bot_id)?.join(BOT_ROUTINE_PROPOSALS_FILE))
    }

    fn load(&self, bot_id: &str) -> Result<Vec<BotRoutineProposalRecord>, String> {
        let Some(text) = read_text(&self.file_of(bot_id)?).map_err(|error| error.to_string())? else {
            return Ok(Vec::new());
        };
        let parsed: Value = serde_json::from_str(&text).unwrap_or_default();
        let records = parsed.get("proposals").and_then(Value::as_array);
        Ok(records
            .map(|records| records.iter().filter_map(BotRoutineProposalRecord::parse).collect())
            .unwrap_or_default())
    }

    fn save(&self, bot_id: &str, records: &[BotRoutineProposalRecord]) -> Result<(), String> {
        let pending_ids: HashSet<&str> =
            records.iter().filter(|r| r.status == "pending").map(|r| r.proposal_id.as_str()).collect();
        let decided: Vec<&str> =
            records.iter().filter(|r| r.status != "pending").map(|r| r.proposal_id.as_str()).collect();
        let kept_decided: HashSet<&str> =
            decided.iter().skip(decided.len().saturating_sub(SETTLED_PROPOSALS_KEPT)).copied().collect();
        let kept: Vec<&BotRoutineProposalRecord> = records
            .iter()
            .filter(|r| pending_ids.contains(r.proposal_id.as_str()) || kept_decided.contains(r.proposal_id.as_str()))
            .collect();

        write_private_json(&self.file_of(bot_id)?, &json!({ "version": 1, "proposals": kept }))
    }

    fn created_from(
        &self,
        bot_id: &str,
        record: &BotRoutineProposalRecord,
    ) -> Result<Option<CreatedRoutineRef>, String> {
        if record.change.is_some() {
            return self.already_changed(bot_id, record);
        }
        let proposal_id = record.proposal_id.as_str();
        if let Some(r) = self.deps.routines.find_by_source_proposal(bot_id, proposal_id)? {
            return Ok(Some(r));
        }
        if let Some(ref ev) = self.deps.event_routines {
            return ev.find_by_source_proposal(bot_id, proposal_id);
        }
        Ok(None)
    }

    fn settle_quietly(
        &self,
        bot_id: &str,
        records: &mut [BotRoutineProposalRecord],
        index: usize,
        answer: CardAnswer,
        append: &dyn Fn(&str, Value) -> Result<(), String>,
    ) -> Result<BotRoutineProposalRecord, String> {
        let status = answer.status();
        let mut status_data = json!({ "proposalId": records[index].proposal_id, "status": status });
        match &answer {
            CardAnswer::Accepted { routine_id } => status_data["routineId"] = json!(routine_id),
            CardAnswer::Replaced { by } => status_data["supersededBy"] = json!(by),
            CardAnswer::Dismissed { .. } => {}
        }
        append(BOT_ROUTINE_PROPOSAL_STATUS_ENTRY_KIND, status_data)?;

        let (routine_id, decline_reason, by_host, superseded_by) = match answer {
            CardAnswer::Accepted { routine_id } => (Some(routine_id), None, false, None),
            CardAnswer::Dismissed { reason, by_host } => (None, reason, by_host, None),
            CardAnswer::Replaced { by } => (None, None, true, Some(by)),
        };
        let rec = &mut records[index];
        rec.status = status.to_owned();
        rec.routine_id = routine_id;
        rec.decline_reason = decline_reason;
        let turned_down = !by_host && status == "dismissed" && rec.change.is_some();
        rec.turned_down = turned_down.then_some(true);
        rec.settled_by = (by_host || turned_down).then(|| "host".into());
        rec.superseded_by = superseded_by;
        rec.decided_at = Some((self.deps.now)());
        let next = rec.clone();
        self.save(bot_id, records)?;
        Ok(next)
    }

    /// Settles a card and tells the app, unless another card replaced it.
    fn settle(
        &self,
        bot_id: &str,
        records: &mut [BotRoutineProposalRecord],
        index: usize,
        answer: CardAnswer,
        append: &dyn Fn(&str, Value) -> Result<(), String>,
    ) -> Result<BotRoutineProposalRecord, String> {
        let settled = self.settle_quietly(bot_id, records, index, answer, append)?;
        if settled.superseded_by.is_none()
            && let Some(ref cb) = self.deps.on_settled
        {
            cb(bot_id, &settled.proposal_id, &settled.status);
        }
        Ok(settled)
    }

    fn finish_revisions(
        &self,
        bot_id: &str,
        records: &mut Vec<BotRoutineProposalRecord>,
        append: &dyn Fn(&str, Value) -> Result<(), String>,
        entries: &dyn Fn() -> Result<Vec<ProposalConversationEntry>, String>,
    ) -> Result<(), String> {
        let unmarked_ids: HashSet<String> = records
            .iter()
            .filter(|r| r.revises.is_some() && r.revision_shown != Some(true) && r.status == "pending")
            .map(|r| r.proposal_id.clone())
            .collect();
        if !unmarked_ids.is_empty() {
            let shown_ids: HashSet<String> = entries()?
                .into_iter()
                .filter(|e| e.kind == BOT_ROUTINE_PROPOSAL_ENTRY_KIND)
                .filter_map(|e| e.data.get("proposalId").and_then(Value::as_str).map(str::to_owned))
                .collect();
            for r in records.iter_mut() {
                if unmarked_ids.contains(&r.proposal_id) && shown_ids.contains(&r.proposal_id) {
                    r.revision_shown = Some(true);
                }
            }
            records.retain(|r| !unmarked_ids.contains(&r.proposal_id) || r.revision_shown == Some(true));
            self.save(bot_id, records)?;
        }
        let replacements: Vec<BotRoutineProposalRecord> =
            records.iter().filter(|r| r.revises.is_some() && r.revision_shown == Some(true)).cloned().collect();
        for rep in replacements {
            let Some(ref target_id) = rep.revises else { continue };
            if let Some(idx) = records.iter().position(|r| r.proposal_id == *target_id && r.status == "pending") {
                self.settle(bot_id, records, idx, CardAnswer::Replaced { by: rep.proposal_id.clone() }, append)?;
                if let Some(ref cb) = self.deps.on_revised {
                    cb(bot_id, target_id, &rep.entry_data());
                }
            }
        }
        Ok(())
    }

    fn reconcile(
        &self,
        bot_id: &str,
        records: &mut Vec<BotRoutineProposalRecord>,
        append: &dyn Fn(&str, Value) -> Result<(), String>,
        entries: &dyn Fn() -> Result<Vec<ProposalConversationEntry>, String>,
    ) -> Result<(), String> {
        for idx in 0..records.len() {
            if records[idx].status == "accepted" {
                continue;
            }
            if let Some(created) = self.created_from(bot_id, &records[idx])? {
                self.settle(bot_id, records, idx, CardAnswer::Accepted { routine_id: created.id }, append)?;
            }
        }
        self.finish_revisions(bot_id, records, append, entries)?;
        Ok(())
    }

    fn parse_content(&self, bot_id: &str, input: &BotRoutineProposalInput) -> Result<ParsedContent, String> {
        let has_sched = input.schedule.is_some();
        let has_trig = input.trigger.is_some();
        if has_sched == has_trig {
            return Err("Give a schedule or a trigger, not both.".into());
        }
        if let Some(schedule) = &input.schedule {
            let timezone = (self.deps.default_timezone)();
            self.scheduled_content(json!(input.name), json!(input.prompt), schedule, timezone)
        } else {
            let Some(ref ev) = self.deps.event_routines else {
                return Err("Event routines aren't available here.".into());
            };
            let Some(ref trig) = input.trigger else {
                return Err("Give a schedule or a trigger, not both.".into());
            };
            let name = validate_text(&input.name, "name")?;
            let prompt = validate_text(&input.prompt, "prompt")?;
            let (trigger, label) = proposed_trigger(trig, true)?;
            if ev.count(bot_id)? >= BOT_EVENT_ROUTINES_MAX {
                return Err(
                    "This Bot has as many event routines as it can keep. The person can remove one in the Bot's profile."
                        .into(),
                );
            }
            Ok(ParsedContent::Triggered { name, prompt, trigger, label })
        }
    }

    fn scheduled_content(
        &self,
        name: Value,
        prompt: Value,
        schedule: &Value,
        timezone: String,
    ) -> Result<ParsedContent, String> {
        let name = parse_text(&name, "routine name", BOT_ROUTINE_NAME_LIMIT)?;
        let (schedule, label) = self.proposed_schedule(schedule)?;
        let prompt = parse_text(&prompt, "routine message", BOT_ROUTINE_PROMPT_LIMIT)?;
        Ok(ParsedContent::Scheduled { name, prompt, schedule, timezone, label })
    }

    /// The canonical schedule and its label in this computer's timezone.
    fn proposed_schedule(&self, value: &Value) -> Result<(Value, String), String> {
        let schedule = parse_bot_routine_schedule(value)?;
        let label = bot_routine_label(&schedule, &(self.deps.default_timezone)(), (self.deps.now)());
        Ok((serde_json::to_value(&schedule).map_err(|error| error.to_string())?, label))
    }

    fn shown_proposal(
        &self,
        bot_id: &str,
        proposal_id: &str,
    ) -> Result<(ParsedContent, Option<BotRoutineProposalChange>), String> {
        let not_found = || NOT_AVAILABLE.to_owned();
        let mut shown = HashMap::new();
        for entry in (self.deps.conversation_entries)(bot_id)? {
            if entry.kind != BOT_ROUTINE_PROPOSAL_ENTRY_KIND {
                continue;
            }
            let Some(obj) = entry.data.as_object() else { continue };
            if obj.get("proposalId").and_then(Value::as_str) != Some(proposal_id) {
                continue;
            }
            // An unreadable change never falls back to adding a routine.
            let card = read_stored_card(&entry.data).ok_or_else(not_found)?;
            let Some(obj) = card.as_object() else { continue };
            let field = |key: &str| obj.get(key).unwrap_or(&Value::Null);
            let parse = || -> Result<ParsedContent, String> {
                if let Some(trigger) = obj.get("trigger") {
                    if obj.contains_key("schedule") || obj.contains_key("timezone") {
                        return Err(not_found());
                    }
                    let name = validate_text(field("name").as_str().unwrap_or_default(), "name")?;
                    let prompt = validate_text(field("prompt").as_str().unwrap_or_default(), "prompt")?;
                    let (trigger, label) = proposed_trigger(trigger, false)?;
                    return Ok(ParsedContent::Triggered { name, prompt, trigger, label });
                }
                let timezone = parse_text(field("timezone"), "routine timezone", 120)?;
                let name = parse_text(field("name"), "routine name", BOT_ROUTINE_NAME_LIMIT)?;
                let (schedule, label) = self.proposed_schedule(field("schedule"))?;
                let prompt = parse_text(field("prompt"), "routine message", BOT_ROUTINE_PROMPT_LIMIT)?;
                Ok(ParsedContent::Scheduled { name, prompt, schedule, timezone, label })
            };
            let content = parse().map_err(|_| not_found())?;
            let change: Option<BotRoutineProposalChange> = obj
                .get("change")
                .map(|change| serde_json::from_value(change.clone()))
                .transpose()
                .map_err(|_| not_found())?;
            let changes = change.as_ref().map(|change| change.routine_id.clone());
            shown.insert((content.key(), changes), (content, change));
        }
        if shown.len() != 1 {
            return Err(not_found());
        }
        shown.into_values().next().ok_or_else(not_found)
    }

    fn asked_by_owner(&self, bot_id: &str, requested: bool) -> bool {
        requested && self.deps.owner_asked.as_ref().is_some_and(|f| f(bot_id))
    }

    /// Return up to 10 newest person-decided proposals (`recentDecisions`).
    pub fn recent_decisions(&self, bot_id: &str) -> Result<Vec<BotRoutineProposalDecisionSummary>, String> {
        let mut records: Vec<BotRoutineProposalRecord> =
            self.load(bot_id)?.into_iter().filter(|record| record.answered_at().is_some()).collect();
        records.sort_by_key(|a| std::cmp::Reverse(a.decided_at.unwrap_or(0)));
        records.truncate(RECENT_DECISIONS_LIMIT);
        Ok(records
            .into_iter()
            .map(|r| BotRoutineProposalDecisionSummary {
                name: r.name,
                label: r.label,
                status: if r.status == "accepted" { "accepted".into() } else { "dismissed".into() },
                reason: r.decline_reason,
                decided_at: r.decided_at.unwrap_or(0),
                read_outside: r.read_outside,
            })
            .collect())
    }

    /// Pending proposals waiting for an answer (`pending`).
    pub fn pending(&self, bot_id: &str) -> Result<Vec<PendingProposalSummary>, String> {
        let recs = self.load(bot_id)?;
        Ok(waiting_records(&recs)
            .into_iter()
            .map(|r| PendingProposalSummary {
                proposal_id: r.proposal_id.clone(),
                name: r.name.clone(),
                label: r.when(),
                read_outside: r.read_outside,
            })
            .collect())
    }

    /// Count of waiting proposals (`pendingCount`).
    pub fn pending_count(&self, bot_id: &str) -> Result<usize, String> {
        Ok(waiting_records(&self.load(bot_id)?).len())
    }

    /// List stored proposals after reconciling committed routines & revisions (`list`).
    pub fn list(&self, bot_id: &str) -> Result<Vec<BotRoutineProposalRecord>, String> {
        let lock = self.bot_lock(bot_id);
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut recs = self.load(bot_id)?;
        self.reconcile(bot_id, &mut recs, &|k, d| (self.deps.append_entry)(bot_id, k, d), &|| {
            (self.deps.conversation_entries)(bot_id)
        })?;
        Ok(recs)
    }

    /// Propose a routine using custom tool-scoped `append` / `entries` (`propose`).
    pub fn propose_with_ports(
        &self,
        bot_id: &str,
        input: BotRoutineProposalInput,
        append: &dyn Fn(&str, Value) -> Result<(), String>,
        entries: &dyn Fn() -> Result<Vec<ProposalConversationEntry>, String>,
    ) -> Result<BotRoutineProposeResult, String> {
        let lock = self.bot_lock(bot_id);
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        let change = self.repaired(bot_id, &input)?;
        let parsed = match &change {
            Some(change) => self.parse_change(&input, change, &change.from),
            None => self.parse_content(bot_id, &input),
        };
        let parsed = parsed.and_then(|content| Ok((content, clean_reason(input.reason.as_deref())?)));
        let (content, reason) = match parsed {
            Ok(parsed) => parsed,
            Err(error) => return Ok(BotRoutineProposeResult::Err { code: "invalid".into(), error, until: None }),
        };
        let mut recs = self.load(bot_id)?;
        self.reconcile(bot_id, &mut recs, append, entries)?;
        // The person pressed the button that asks for a fix. It asks for this turn's card only: in a
        // later turn a change is the Bot's own idea again.
        let fix_asked = change.is_some() && input.repair.as_ref().is_some_and(|repair| repair.this_turn);
        let requested = fix_asked || self.asked_by_owner(bot_id, input.requested);
        let found = if input.host_follow_up || fix_asked {
            None
        } else {
            proposal_backoff(&recs, content.name(), (self.deps.now)())
        };
        let backoff = match found {
            Some(ProposalBackoff::DeclinedBefore) if requested => None,
            other => other,
        };
        if let Some(ProposalBackoff::CoolingOff { until }) = backoff {
            return Ok(BotRoutineProposeResult::Err {
                code: "cooling_off".into(),
                error: "The person declined most recent suggestions. Don't suggest routines for a while; the person can add one themselves in the Bot's profile.".into(),
                until: Some(until),
            });
        }
        if let Some(ProposalBackoff::DeclinedBefore) = backoff {
            return Ok(BotRoutineProposeResult::Err {
                code: "declined_before".into(),
                error: DECLINED_BEFORE_MSG.into(),
                until: None,
            });
        }
        if change.as_ref().is_some_and(|change| Self::change_waits(&recs, change)) {
            return Ok(BotRoutineProposeResult::Err {
                code: "too_many_pending".into(),
                error: "A card that changes this routine is already waiting for an answer. Use revise to replace it."
                    .into(),
                until: None,
            });
        }
        if waiting_records(&recs).len() >= BOT_ROUTINE_PROPOSAL_PENDING_LIMIT {
            return Ok(BotRoutineProposeResult::Err {
                code: "too_many_pending".into(),
                error: "The person already has routine suggestions to answer. Wait for them, or revise one of them, before suggesting another.".into(),
                until: None,
            });
        }
        let mut record = BotRoutineProposalRecord::waiting(
            (self.deps.new_id)(),
            content,
            change,
            reason.filter(|reason| !reason.is_empty()),
            (self.deps.now)(),
        );
        record.read_outside = input.read_outside;
        let proposal = record.entry_data();
        let mut show = || -> Result<bool, String> {
            let mut next = recs.clone();
            next.push(record.clone());
            self.save(bot_id, &next)?;
            let proposal_val = change::stored_card(&proposal)?;
            append(BOT_ROUTINE_PROPOSAL_ENTRY_KIND, proposal_val)?;
            Ok(true)
        };
        let allowed = match (&self.deps.suggestion_budget, input.host_follow_up) {
            (Some(budget), false) => budget.offer(bot_id, "routine", requested, &mut show)?,
            _ => show()?,
        };
        if !allowed {
            return Ok(BotRoutineProposeResult::Err {
                code: "suggestion_limit".into(),
                error: BOT_SUGGESTION_LIMIT_MESSAGE.into(),
                until: None,
            });
        }
        Ok(BotRoutineProposeResult::Ok { proposal })
    }

    /// Propose a routine using the service's default session conversation ports.
    pub fn propose(&self, bot_id: &str, input: BotRoutineProposalInput) -> Result<BotRoutineProposeResult, String> {
        self.propose_with_ports(bot_id, input, &|k, d| (self.deps.append_entry)(bot_id, k, d), &|| {
            (self.deps.conversation_entries)(bot_id)
        })
    }

    /// Revise a waiting proposal card using custom tool-scoped `append` / `entries` (`revise`).
    pub fn revise_with_ports(
        &self,
        bot_id: &str,
        proposal_id: &str,
        input: BotRoutineProposalInput,
        append: &dyn Fn(&str, Value) -> Result<(), String>,
        entries: &dyn Fn() -> Result<Vec<ProposalConversationEntry>, String>,
    ) -> Result<BotRoutineReviseResult, String> {
        let lock = self.bot_lock(bot_id);
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        let wanted = proposal_id.to_lowercase();
        let mut recs = self.load(bot_id)?;
        let parsed = self
            .parse_revision(bot_id, &input, recs.iter().find(|record| record.proposal_id == wanted))
            .and_then(|content| Ok((content, clean_reason(input.reason.as_deref())?)));
        let ((content, change), reason) = match parsed {
            Ok(parsed) => parsed,
            Err(error) => return Ok(BotRoutineReviseResult::Err { code: "invalid".into(), error }),
        };
        self.reconcile(bot_id, &mut recs, append, entries)?;
        let Some(idx) = recs.iter().position(|r| r.proposal_id == wanted) else {
            return Ok(BotRoutineReviseResult::Err {
                code: "not_found".into(),
                error: "There is no suggestion with that id. Use list to see the ones still waiting.".into(),
            });
        };
        if recs[idx].status != "pending" {
            return Ok(BotRoutineReviseResult::Err {
                code: "not_pending".into(),
                error: "The person already answered that suggestion, so it can't be revised. Propose a new one only if it still clearly helps.".into(),
            });
        }
        let renamed = normalized_proposal_name(content.name()) != normalized_proposal_name(&recs[idx].name);
        if renamed
            && change.is_none()
            && !self.asked_by_owner(bot_id, input.requested)
            && !input.host_follow_up
            && proposal_backoff(&recs, content.name(), (self.deps.now)()) == Some(ProposalBackoff::DeclinedBefore)
        {
            return Ok(BotRoutineReviseResult::Err {
                code: "declined_before".into(),
                error: DECLINED_BEFORE_MSG.into(),
            });
        }

        let old_id = recs[idx].proposal_id.clone();
        // Only leaving the reason out keeps the old card's; an empty one clears it.
        let reason = reason.or_else(|| recs[idx].reason.clone()).filter(|reason| !reason.is_empty());
        let mut new_rec =
            BotRoutineProposalRecord::waiting((self.deps.new_id)(), content, change, reason, (self.deps.now)());
        new_rec.revises = Some(old_id.clone());
        // Known clean only when both texts are: the Bot may have copied the old card.
        new_rec.read_outside =
            if recs[idx].read_outside == Some(false) { input.read_outside } else { recs[idx].read_outside };
        let new_pid = new_rec.proposal_id.clone();
        let proposal = new_rec.entry_data();
        recs.push(new_rec);
        self.save(bot_id, &recs)?;
        let proposal_val = change::stored_card(&proposal)?;
        if let Err(err) = append(BOT_ROUTINE_PROPOSAL_ENTRY_KIND, proposal_val) {
            recs.retain(|r| r.proposal_id != new_pid);
            self.save(bot_id, &recs)?;
            return Err(err);
        }
        if let Some(r) = recs.iter_mut().find(|r| r.proposal_id == new_pid) {
            r.revision_shown = Some(true);
        }
        self.save(bot_id, &recs)?;
        self.settle(bot_id, &mut recs, idx, CardAnswer::Replaced { by: new_pid.clone() }, append)?;
        if let Some(ref cb) = self.deps.on_revised {
            cb(bot_id, &old_id, &proposal);
        }
        Ok(BotRoutineReviseResult::Ok { proposal, replaced: old_id })
    }

    /// Revise using default session ports.
    pub fn revise(
        &self,
        bot_id: &str,
        proposal_id: &str,
        input: BotRoutineProposalInput,
    ) -> Result<BotRoutineReviseResult, String> {
        self.revise_with_ports(bot_id, proposal_id, input, &|k, d| (self.deps.append_entry)(bot_id, k, d), &|| {
            (self.deps.conversation_entries)(bot_id)
        })
    }

    /// Takes back a card that still waits for an answer. The host settles it, not the person, so the
    /// waiting slot frees up and the same idea can be suggested again (`withdraw`).
    pub fn withdraw_with_ports(
        &self,
        bot_id: &str,
        proposal_id: &str,
        append: &dyn Fn(&str, Value) -> Result<(), String>,
        entries: &dyn Fn() -> Result<Vec<ProposalConversationEntry>, String>,
    ) -> Result<BotRoutineWithdrawResult, String> {
        let refused = |code: &str, error: &str| {
            Ok(BotRoutineWithdrawResult::Err { code: code.to_owned(), error: error.to_owned() })
        };
        let lock = self.bot_lock(bot_id);
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut recs = self.load(bot_id)?;
        self.finish_revisions(bot_id, &mut recs, append, entries)?;
        let wanted = proposal_id.to_lowercase();
        let Some(idx) = recs.iter().position(|r| r.proposal_id == wanted) else {
            return refused(
                "not_found",
                "There is no suggestion with that id. Use list to see the ones still waiting.",
            );
        };
        if recs[idx].status != "pending" {
            return refused("not_pending", "That suggestion was already answered and cannot be withdrawn.");
        }
        // An Add routine cut short after it saved the routine is an answer, not a card to take back.
        if let Some(created) = self.created_from(bot_id, &recs[idx])? {
            self.settle_quietly(bot_id, &mut recs, idx, CardAnswer::Accepted { routine_id: created.id }, append)?;
            return refused("not_pending", "That suggestion was already accepted and cannot be withdrawn.");
        }
        self.settle_quietly(bot_id, &mut recs, idx, CardAnswer::Dismissed { reason: None, by_host: true }, append)?;
        Ok(BotRoutineWithdrawResult::Ok { proposal_id: wanted })
    }

    /// Answer a proposal card (`respond`).
    pub fn respond(&self, input: BotRoutineProposalRespondInput) -> Result<BotRoutineProposalRespondResult, String> {
        let lock = self.bot_lock(&input.bot_id);
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut recs = self.load(&input.bot_id)?;
        let append = |k: &str, d: Value| (self.deps.append_entry)(&input.bot_id, k, d);
        let entries = || (self.deps.conversation_entries)(&input.bot_id);
        self.finish_revisions(&input.bot_id, &mut recs, &append, &entries)?;

        let pid = input.proposal_id.to_lowercase();
        let Some(idx) = recs.iter().position(|r| r.proposal_id == pid) else {
            return Err(NOT_AVAILABLE.into());
        };
        if recs[idx].status == "accepted" {
            return Ok(BotRoutineProposalRespondResult {
                status: "accepted".into(),
                routine_id: recs[idx].routine_id.clone(),
                token: None,
            });
        }
        if let Some(created) = self.created_from(&input.bot_id, &recs[idx])? {
            let settled =
                self.settle(&input.bot_id, &mut recs, idx, CardAnswer::Accepted { routine_id: created.id }, &append)?;
            return Ok(BotRoutineProposalRespondResult {
                status: "accepted".into(),
                routine_id: settled.routine_id,
                token: None,
            });
        }
        if recs[idx].superseded_by.is_some() {
            return Err(NOT_AVAILABLE.into());
        }
        if recs[idx].status == "dismissed"
            && input.decision == "dismiss"
            && input.reason.is_some()
            && recs[idx].decline_reason.is_none()
            && recs[idx].settled_by.as_deref() != Some("host")
        {
            recs[idx].decline_reason = input.reason;
            self.save(&input.bot_id, &recs)?;
            return Ok(BotRoutineProposalRespondResult {
                status: "dismissed".into(),
                routine_id: recs[idx].routine_id.clone(),
                token: None,
            });
        }
        if recs[idx].status != "pending" {
            return Ok(BotRoutineProposalRespondResult {
                status: if recs[idx].status == "accepted" { "accepted".into() } else { "dismissed".into() },
                routine_id: recs[idx].routine_id.clone(),
                token: None,
            });
        }
        if input.decision == "dismiss" {
            let settled = self.settle(
                &input.bot_id,
                &mut recs,
                idx,
                CardAnswer::Dismissed { reason: input.reason, by_host: input.settled_by.is_some() },
                &append,
            )?;
            return Ok(BotRoutineProposalRespondResult {
                status: "dismissed".into(),
                routine_id: settled.routine_id,
                token: None,
            });
        }

        let (shown, change) = self.shown_proposal(&input.bot_id, &pid)?;
        if let Some(change) = change {
            let (answer, refused) = match self.apply_change(&input.bot_id, &change, &shown)? {
                Ok(()) => (CardAnswer::Accepted { routine_id: change.routine_id }, None),
                // It can never be accepted again, so it stops waiting for an answer.
                Err(refused) => (CardAnswer::Dismissed { reason: None, by_host: true }, Some(refused)),
            };
            let settled = self.settle(&input.bot_id, &mut recs, idx, answer, &append)?;
            return match refused {
                Some(refused) => Err(refused),
                None => Ok(BotRoutineProposalRespondResult {
                    status: settled.status,
                    routine_id: settled.routine_id,
                    token: None,
                }),
            };
        }
        match shown {
            ParsedContent::Triggered { name, prompt, trigger, .. } => {
                let ev = self.deps.event_routines.as_ref().ok_or("Event routines aren't available here.")?;
                let created = ev.create(&input.bot_id, &name, &prompt, &trigger, &pid)?;
                let settled = self.settle(
                    &input.bot_id,
                    &mut recs,
                    idx,
                    CardAnswer::Accepted { routine_id: created.id },
                    &append,
                )?;
                Ok(BotRoutineProposalRespondResult {
                    status: "accepted".into(),
                    routine_id: settled.routine_id,
                    token: created.token,
                })
            }
            ParsedContent::Scheduled { name, prompt, schedule, timezone, .. } => {
                let created = self.deps.routines.create(&input.bot_id, &name, &prompt, &schedule, &timezone, &pid)?;
                let settled = self.settle(
                    &input.bot_id,
                    &mut recs,
                    idx,
                    CardAnswer::Accepted { routine_id: created.id },
                    &append,
                )?;
                Ok(BotRoutineProposalRespondResult {
                    status: "accepted".into(),
                    routine_id: settled.routine_id,
                    token: None,
                })
            }
        }
    }
}
