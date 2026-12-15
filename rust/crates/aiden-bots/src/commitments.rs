//! Bot commitments store, proposer, and `note_follow_up` tool
//! (`main/services/bot-commitments/{store,proposer,tool}.ts`).
//!
//! Kept per Bot in `<profile>/bots/<dir>/commitments.json`.

use std::path::PathBuf;
use std::sync::Arc;

use aiden_core::{IdSource, RandomIds};
use aiden_schedule::bot_routine::parse_bot_routine_date;
use aiden_schedule::types::BotRoutineSchedule;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use time::Date;

use crate::issues::store::bot_session_directory;
use crate::json_file::{KeyedLocks, read_text, slice_utf16, within_chars, write_private_json};
use crate::timezone::local_parts;

/// Stored filename (`BOT_COMMITMENTS_FILE`).
pub const BOT_COMMITMENTS_FILE: &str = "commitments.json";
/// Most follow-ups waiting for a card.
pub const BOT_COMMITMENTS_WAITING: usize = 32;
/// Longest promise, in characters.
pub const BOT_COMMITMENT_TEXT_CHARS: usize = 200;
/// Furthest due date, in days.
pub const BOT_COMMITMENT_MAX_DAYS_AHEAD: i64 = 60;
/// Settled follow-ups kept.
pub const BOT_COMMITMENTS_KEPT: usize = 100;
/// When a follow-up runs if the promise named no time.
pub const BOT_COMMITMENT_DEFAULT_TIME: &str = "09:00";
/// The card's reason line.
pub const BOT_COMMITMENT_REASON: &str = "You asked me to follow up on this.";

/// Status of a stored Bot commitment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotCommitmentStatus {
    /// Waiting for a proposal slot.
    Waiting,
    /// Currently proposed as a routine card.
    Proposed,
    /// Person accepted the routine card.
    Accepted,
    /// Person dismissed the routine card.
    Dismissed,
    /// Due date passed before acceptance.
    Expired,
}

/// Stored commitment record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BotCommitment {
    /// Commitment id.
    pub id: String,
    /// Bot id.
    pub bot_id: String,
    /// Promise text.
    pub text: String,
    /// Due date (`YYYY-MM-DD`) in the computer's time zone.
    pub due_date: String,
    /// `HH:MM`, when the promise named a time.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub due_time: Option<String>,
    /// Creation timestamp (ms).
    pub created_at: i64,
    /// Status.
    pub status: BotCommitmentStatus,
    /// Linked proposal id once proposed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proposal_id: Option<String>,
    /// Its card was revised into a repeating schedule or a trigger: no date expires it.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub open_ended: bool,
}

/// Outcome of `BotCommitmentStore::add`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotCommitmentAddOutcome {
    /// Added successfully.
    Ok(BotCommitment),
    /// Refused (`"invalid" | "full" | "duplicate"`).
    Err {
        /// Error code.
        code: String,
        /// Human-readable message.
        error: String,
    },
}

impl BotCommitmentAddOutcome {
    /// True if added.
    pub fn is_ok(&self) -> bool {
        matches!(self, Self::Ok(_))
    }

    fn refuse(code: &str, error: String) -> Self {
        Self::Err { code: code.to_owned(), error }
    }
}

/// Fields `BotCommitmentStore::update` changes; `None` leaves one alone.
#[derive(Debug, Clone, Default)]
pub struct BotCommitmentPatch {
    /// New status.
    pub status: Option<BotCommitmentStatus>,
    /// New card.
    pub proposal_id: Option<String>,
    /// New due date.
    pub due_date: Option<String>,
    /// New due time.
    pub due_time: Option<String>,
    /// Whether no date expires it.
    pub open_ended: Option<bool>,
}

impl BotCommitmentPatch {
    fn status(status: BotCommitmentStatus) -> Self {
        Self { status: Some(status), ..Self::default() }
    }
}

/// Parse an ISO `YYYY-MM-DD` date.
pub fn parse_iso_date(value: &str) -> Option<Date> {
    let (year, month, day) = parse_bot_routine_date(value).ok()?;
    Date::from_calendar_date(year, time::Month::try_from(month).ok()?, day).ok()
}

/// `HH:MM`, 24-hour.
fn is_clock(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 5
        && bytes[2] == b':'
        && [0, 1, 3, 4].iter().all(|index| bytes[*index].is_ascii_digit())
        && &value[..2] < "24"
        && &value[3..] < "60"
}

fn local_date_of(ms: i64, tz: &str) -> Result<Date, String> {
    let (year, month, day, _, _) =
        local_parts(tz, ms.div_euclid(1_000)).ok_or_else(|| format!("Unknown timezone \"{tz}\"."))?;
    let month = time::Month::try_from(month).map_err(|error| error.to_string())?;
    Date::from_calendar_date(year, month, day).map_err(|error| error.to_string())
}

/// Calendar days from `today` to a stored due date, which every loaded record has already parsed.
fn days_until(today: Date, due_date: &str) -> i64 {
    parse_iso_date(due_date).map_or(0, |due| (due - today).whole_days())
}

fn normalize_text(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

fn parse_record(value: &Value, bot_id: &str) -> Option<BotCommitment> {
    let record = value.as_object()?;
    if record.get("botId")?.as_str()? != bot_id {
        return None;
    }
    let due_date = record.get("dueDate")?.as_str()?;
    parse_iso_date(due_date)?;
    let due_time = match record.get("dueTime") {
        None => None,
        Some(value) => Some(value.as_str().filter(|time| is_clock(time))?.to_owned()),
    };
    Some(BotCommitment {
        id: record.get("id")?.as_str()?.to_owned(),
        bot_id: bot_id.to_owned(),
        text: slice_utf16(record.get("text")?.as_str()?, BOT_COMMITMENT_TEXT_CHARS),
        due_date: due_date.to_owned(),
        due_time,
        created_at: record.get("createdAt")?.as_f64()? as i64,
        status: serde_json::from_value(record.get("status")?.clone()).ok()?,
        proposal_id: record.get("proposalId").and_then(Value::as_str).map(str::to_owned),
        open_ended: record.get("openEnded") == Some(&Value::Bool(true)),
    })
}

fn is_open(record: &BotCommitment) -> bool {
    matches!(record.status, BotCommitmentStatus::Waiting | BotCommitmentStatus::Proposed)
}

/// Durable Bot commitments store (`createBotCommitmentStore`).
pub struct BotCommitmentStore {
    profile_dir: PathBuf,
    now: Box<dyn Fn() -> i64 + Send + Sync>,
    time_zone: Box<dyn Fn() -> String + Send + Sync>,
    ids: Arc<dyn IdSource>,
    locks: KeyedLocks,
}

impl BotCommitmentStore {
    /// Construct a new store.
    pub fn new(
        profile_dir: PathBuf,
        now: Box<dyn Fn() -> i64 + Send + Sync>,
        time_zone: Box<dyn Fn() -> String + Send + Sync>,
    ) -> Self {
        Self { profile_dir, now, time_zone, ids: Arc::new(RandomIds), locks: KeyedLocks::default() }
    }

    fn file_of(&self, bot_id: &str) -> Result<PathBuf, String> {
        Ok(bot_session_directory(&self.profile_dir, bot_id)?.join(BOT_COMMITMENTS_FILE))
    }

    fn save(&self, bot_id: &str, records: &[BotCommitment]) -> Result<(), String> {
        let closed = records.iter().filter(|record| !is_open(record)).count();
        let mut drop = closed.saturating_sub(BOT_COMMITMENTS_KEPT);
        let kept: Vec<&BotCommitment> = records
            .iter()
            .filter(|record| {
                let dropped = !is_open(record) && drop > 0;
                drop -= usize::from(dropped);
                !dropped
            })
            .collect();
        write_private_json(&self.file_of(bot_id)?, &kept)
    }

    /// Add a commitment due tomorrow to 60 days ahead, once per text and day.
    pub fn add(
        &self,
        bot_id: &str,
        text: &str,
        due_date: &str,
        due_time: Option<&str>,
    ) -> Result<BotCommitmentAddOutcome, String> {
        self.locks.with(bot_id, || {
            let refuse = BotCommitmentAddOutcome::refuse;
            let text = text.trim();
            if text.is_empty() || !within_chars(text, BOT_COMMITMENT_TEXT_CHARS) {
                let error = format!("Say the promise in at most {BOT_COMMITMENT_TEXT_CHARS} characters.");
                return Ok(refuse("invalid", error));
            }
            let today = local_date_of((self.now)(), &(self.time_zone)())?;
            let Some(due) = parse_iso_date(due_date) else {
                return Ok(refuse("invalid", "due_date must be YYYY-MM-DD.".into()));
            };
            if !(1..=BOT_COMMITMENT_MAX_DAYS_AHEAD).contains(&(due - today).whole_days()) {
                let error = format!(
                    "The follow-up must be between tomorrow and {BOT_COMMITMENT_MAX_DAYS_AHEAD} days from now."
                );
                return Ok(refuse("invalid", error));
            }
            if due_time.is_some_and(|time| !is_clock(time)) {
                return Ok(refuse("invalid", "due_time must be HH:MM.".into()));
            }
            let mut records = self.list(bot_id);
            let normalized = normalize_text(text);
            if records.iter().any(|record| {
                is_open(record) && record.due_date == due_date && normalize_text(&record.text) == normalized
            }) {
                return Ok(refuse("duplicate", "That follow-up is already noted.".into()));
            }
            if records.iter().filter(|record| record.status == BotCommitmentStatus::Waiting).count()
                >= BOT_COMMITMENTS_WAITING
            {
                return Ok(refuse("full", "Too many follow-ups are waiting.".into()));
            }
            let record = BotCommitment {
                id: self.ids.uuid(),
                bot_id: bot_id.to_owned(),
                text: text.to_owned(),
                due_date: due_date.to_owned(),
                due_time: due_time.map(str::to_owned),
                created_at: (self.now)(),
                status: BotCommitmentStatus::Waiting,
                proposal_id: None,
                open_ended: false,
            };
            records.push(record.clone());
            self.save(bot_id, &records)?;
            Ok(BotCommitmentAddOutcome::Ok(record))
        })
    }

    /// Every readable follow-up of `bot_id`; an unreadable file reads as none.
    pub fn list(&self, bot_id: &str) -> Vec<BotCommitment> {
        let parsed = self
            .file_of(bot_id)
            .ok()
            .and_then(|file| read_text(&file).ok().flatten())
            .and_then(|text| serde_json::from_str::<Value>(&text).ok());
        match parsed {
            Some(Value::Array(items)) => items.iter().filter_map(|item| parse_record(item, bot_id)).collect(),
            _ => Vec::new(),
        }
    }

    /// Change one follow-up; an unknown id changes nothing.
    pub fn update(&self, bot_id: &str, id: &str, patch: BotCommitmentPatch) -> Result<(), String> {
        self.locks.with(bot_id, || {
            let mut records = self.list(bot_id);
            let Some(record) = records.iter_mut().find(|record| record.id == id) else { return Ok(()) };
            if let Some(status) = patch.status {
                record.status = status;
            }
            if let Some(proposal_id) = patch.proposal_id {
                record.proposal_id = Some(proposal_id);
            }
            if let Some(due_date) = patch.due_date {
                record.due_date = due_date;
            }
            if let Some(due_time) = patch.due_time {
                record.due_time = Some(due_time);
            }
            if let Some(open_ended) = patch.open_ended {
                record.open_ended = open_ended;
            }
            self.save(bot_id, &records)
        })
    }

    /// Forget a deleted Bot's follow-ups.
    pub fn forget_bot(&self, bot_id: &str) -> Result<(), String> {
        self.locks.with(bot_id, || match std::fs::remove_file(self.file_of(bot_id)?) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.to_string()),
            _ => Ok(()),
        })
    }
}

/// Proposal payload submitted by [`BotCommitmentProposer`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitmentProposalInput {
    /// Routine name (`Follow up: <text>`).
    pub name: String,
    /// Proposed one-time schedule.
    pub schedule: BotRoutineSchedule,
    /// Prompt text.
    pub prompt: String,
    /// Reason shown on the card.
    pub reason: String,
    /// The host queued it for a promise: it passes the Bot's cooling-off and suggestion budget.
    pub host_follow_up: bool,
}

/// The card one follow-up becomes (`commitmentProposal`).
pub fn commitment_proposal(commitment: &BotCommitment) -> CommitmentProposalInput {
    let text = &commitment.text;
    let short = if within_chars(text, 40) {
        text.clone()
    } else {
        format!("{}…", text.chars().take(39).collect::<String>().trim_end())
    };
    CommitmentProposalInput {
        name: format!("Follow up: {short}"),
        schedule: BotRoutineSchedule::Once {
            date: commitment.due_date.clone(),
            time: commitment.due_time.clone().unwrap_or_else(|| BOT_COMMITMENT_DEFAULT_TIME.to_owned()),
        },
        prompt: format!(
            "Follow up on: {text}. Check whether it is done and tell the person briefly. If there is nothing to say, reply [SILENT]."
        ),
        reason: BOT_COMMITMENT_REASON.to_owned(),
        host_follow_up: true,
    }
}

/// Why a card was not shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommitmentProposalError {
    /// The proposal service refused it with this code.
    Refused(String),
    /// The service itself failed; the follow-up keeps waiting.
    Failed(String),
}

/// Port for proposing and dismissing routine cards.
pub trait CommitmentProposalPort: Send + Sync {
    /// Propose a routine card and return its id.
    fn propose(&self, bot_id: &str, input: CommitmentProposalInput) -> Result<String, CommitmentProposalError>;
    /// Current count of pending routine proposals for `bot_id`.
    fn pending_count(&self, bot_id: &str) -> Result<usize, String>;
    /// Settle a still-open follow-up card whose day has passed.
    fn dismiss(&self, _bot_id: &str, _proposal_id: &str) -> Result<(), String> {
        Ok(())
    }
}

/// Proposer that converts waiting commitments into routine proposals up to `pending_limit`.
pub struct BotCommitmentProposer<'a> {
    store: &'a BotCommitmentStore,
    proposals: &'a dyn CommitmentProposalPort,
    pending_limit: usize,
    time_zone: Box<dyn Fn() -> String + Send + Sync>,
    now: Box<dyn Fn() -> i64 + Send + Sync>,
    pumping: KeyedLocks,
}

impl<'a> BotCommitmentProposer<'a> {
    /// Construct a new proposer.
    pub fn new(
        store: &'a BotCommitmentStore,
        proposals: &'a dyn CommitmentProposalPort,
        pending_limit: usize,
        time_zone: Box<dyn Fn() -> String + Send + Sync>,
        now: Box<dyn Fn() -> i64 + Send + Sync>,
    ) -> Self {
        Self { store, proposals, pending_limit, time_zone, now, pumping: KeyedLocks::default() }
    }

    /// Expire what passed its day, then propose what fits now; one pump per Bot at a time.
    pub fn pump(&self, bot_id: &str) -> Result<(), String> {
        self.pumping.with(bot_id, || self.pump_once(bot_id))
    }

    fn pump_once(&self, bot_id: &str) -> Result<(), String> {
        let today = local_date_of((self.now)(), &(self.time_zone)())?;
        let records = self.store.list(bot_id);
        for record in &records {
            let days = days_until(today, &record.due_date);
            match record.status {
                BotCommitmentStatus::Waiting if days <= 0 => {}
                BotCommitmentStatus::Proposed if days < 0 && !record.open_ended => {
                    // A card nobody answered by its day neither fires late nor holds a slot.
                    let Some(proposal_id) = &record.proposal_id else { continue };
                    drop(self.proposals.dismiss(bot_id, proposal_id));
                }
                _ => continue,
            }
            self.store.update(bot_id, &record.id, BotCommitmentPatch::status(BotCommitmentStatus::Expired))?;
        }
        let mut free = self.pending_limit.saturating_sub(self.proposals.pending_count(bot_id)?);
        let mut waiting: Vec<&BotCommitment> = records
            .iter()
            .filter(|record| record.status == BotCommitmentStatus::Waiting && days_until(today, &record.due_date) >= 1)
            .collect();
        waiting.sort_by_key(|record| record.created_at);
        for record in waiting {
            if free == 0 {
                break;
            }
            let patch = match self.proposals.propose(bot_id, commitment_proposal(record)) {
                Ok(proposal_id) => {
                    free -= 1;
                    BotCommitmentPatch {
                        proposal_id: Some(proposal_id),
                        ..BotCommitmentPatch::status(BotCommitmentStatus::Proposed)
                    }
                }
                Err(CommitmentProposalError::Failed(error)) => return Err(error),
                Err(CommitmentProposalError::Refused(code)) if code == "too_many_pending" => break,
                // Declined before, cooling off, or an invalid date: the person won't see it.
                Err(CommitmentProposalError::Refused(_)) => BotCommitmentPatch::status(BotCommitmentStatus::Expired),
            };
            self.store.update(bot_id, &record.id, patch)?;
        }
        Ok(())
    }

    fn of_proposal(&self, bot_id: &str, proposal_id: &str) -> Option<BotCommitment> {
        self.store.list(bot_id).into_iter().find(|record| record.proposal_id.as_deref() == Some(proposal_id))
    }

    /// Settle a proposed commitment when the person accepts or dismisses its card, then pump.
    pub fn on_proposal_settled(&self, bot_id: &str, proposal_id: &str, accepted: bool) -> Result<(), String> {
        let status = if accepted { BotCommitmentStatus::Accepted } else { BotCommitmentStatus::Dismissed };
        if let Some(record) = self.of_proposal(bot_id, proposal_id) {
            self.store.update(bot_id, &record.id, BotCommitmentPatch::status(status))?;
        }
        self.pump(bot_id)
    }

    /// The follow-up now waits on the card that replaced its own, and expires on that card's day.
    /// `new_schedule` is `None` for a trigger; a card that repeats or waits for an event no longer
    /// expires.
    pub fn on_proposal_revised(
        &self,
        bot_id: &str,
        replaced_id: &str,
        new_proposal_id: &str,
        new_schedule: Option<&BotRoutineSchedule>,
    ) -> Result<(), String> {
        let Some(record) = self.of_proposal(bot_id, replaced_id) else { return Ok(()) };
        let mut patch = BotCommitmentPatch {
            proposal_id: Some(new_proposal_id.to_owned()),
            open_ended: Some(true),
            ..BotCommitmentPatch::default()
        };
        if let Some(BotRoutineSchedule::Once { date, time }) = new_schedule {
            patch.due_date = Some(date.clone());
            patch.due_time = Some(time.clone());
            patch.open_ended = Some(false);
        }
        self.store.update(bot_id, &record.id, patch)
    }
}

/// Tool name (`NOTE_FOLLOW_UP_TOOL_NAME`).
pub const NOTE_FOLLOW_UP_TOOL_NAME: &str = "note_follow_up";

/// The review prompt's lines for this tool (`NOTE_FOLLOW_UP_INSTRUCTIONS`).
pub const NOTE_FOLLOW_UP_INSTRUCTIONS: [&str; 2] = [
    "When the Bot promised to follow up on something by a date (\"I'll check on the invoice Friday\"), call note_follow_up with what to follow up on and the date, YYYY-MM-DD, between tomorrow and 60 days ahead. Add due_time (HH:MM) only when a time was promised.",
    "Never note a follow-up the person did not ask for or the Bot did not promise.",
];

/// The tool's name, label, description and parameters.
pub fn note_follow_up_tool_declaration() -> Value {
    json!({
        "name": NOTE_FOLLOW_UP_TOOL_NAME,
        "label": "Note follow-up",
        "description": "Record a dated follow-up the Bot promised. The person is asked before anything is scheduled.",
        "parameters": {
            "type": "object",
            "required": ["text", "due_date"],
            "properties": {
                "text": { "type": "string", "description": "What to follow up on, in a few words." },
                "due_date": { "type": "string", "description": "YYYY-MM-DD." },
                "due_time": { "type": "string", "description": "HH:MM, only when promised." }
            },
            "additionalProperties": false
        }
    })
}

/// `note_follow_up` (`createNoteFollowUpTool`): the result body; `ok: false` is a tool error.
pub fn execute_note_follow_up_tool(
    bot_id: &str,
    store: &BotCommitmentStore,
    args: &Value,
    on_added: impl FnOnce(),
) -> Result<Value, String> {
    let field = |name: &str| args.get(name).and_then(Value::as_str);
    let outcome = store.add(
        bot_id,
        field("text").unwrap_or_default(),
        field("due_date").unwrap_or_default(),
        field("due_time"),
    )?;
    Ok(match outcome {
        BotCommitmentAddOutcome::Ok(_) => {
            on_added();
            json!({ "ok": true })
        }
        BotCommitmentAddOutcome::Err { code, error } => json!({ "ok": false, "code": code, "error": error }),
    })
}
