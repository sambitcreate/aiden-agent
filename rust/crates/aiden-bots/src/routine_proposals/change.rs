//! A card that changes a routine instead of adding one (DECISIONS.md item 31a).
//!
//! **Fix with Aiden** asks a Bot to repair one named routine, but a proposal in main has no routine
//! id, so all the Bot can offer there is a second routine beside the failing one. Here the card
//! names the routine. Its id comes from what the app saved with the request, never from the Bot,
//! and accepting changes the routine only while it still reads as the card shows it.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::{
    BotRoutineProposalEntryData, BotRoutineProposalInput, BotRoutineProposalRecord, BotRoutineProposalRespondInput,
    BotRoutineProposalRespondResult, BotRoutineProposalService, CreatedRoutineRef, NOT_AVAILABLE, ParsedContent,
    normalized_proposal_name, waiting_records,
};
use crate::routine_label::bot_routine_timezone_name;
use crate::scheduled_routines::{
    BotRoutineSchedule, BotRoutineService, ScheduledTask, ScheduledTaskSaveInput, bot_routine_label,
};

/// A **Fix with Aiden** request in the conversation that is calling the tool.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoutineRepair {
    /// The routine the app saved with the request (`routineRepair.routineId`).
    pub routine_id: String,
    /// The request started this turn. A later turn is about the routine only when the Bot's
    /// suggestion has its name.
    pub this_turn: bool,
}

/// What a scheduled routine does, and when.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutineDefinition {
    /// Display name.
    pub name: String,
    /// What the Bot is told to do.
    pub prompt: String,
    /// `BotRoutineSchedule`.
    pub schedule: Value,
    /// IANA timezone.
    pub timezone: String,
}

/// The routine a change card is about, as it was when the card was made. Rust only: see
/// [`stored_card`] for what the Electron app does with the card.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotRoutineProposalChange {
    /// The routine that changes.
    pub routine_id: String,
    /// What it does before the change.
    #[serde(flatten)]
    pub from: RoutineDefinition,
    /// When it runs before the change, in words.
    pub label: String,
}

/// Where a card in the conversation has the new time of a routine that changes.
const CHANGE_TO: &str = "changeTo";
const TIME_FIELDS: [&str; 2] = ["schedule", "timezone"];

/// `card` as the conversation keeps it (DECISIONS.md item 43). The time of a change goes under
/// `changeTo`, because the Electron app reads every card with a schedule as a routine to add, and
/// accepting it there would leave the failing routine beside a second one. It leaves a card without
/// a time out of the chat (`proposalOf`, main/services/bot-runtime/live-projection.ts:340-356).
pub(super) fn stored_card(card: &BotRoutineProposalEntryData) -> Result<Value, String> {
    let mut stored = serde_json::to_value(card).map_err(|error| error.to_string())?;
    if card.change.is_some()
        && let Some(fields) = stored.as_object_mut()
    {
        let time: Map<String, Value> =
            TIME_FIELDS.iter().filter_map(|key| Some(((*key).to_owned(), fields.remove(*key)?))).collect();
        fields.insert(CHANGE_TO.to_owned(), Value::Object(time));
    }
    Ok(stored)
}

/// A card from the conversation with its time where [`BotRoutineProposalEntryData`] has it. A change
/// whose time is anywhere but under `changeTo` was not written by [`stored_card`].
pub fn read_stored_card(stored: &Value) -> Option<Value> {
    let mut card = stored.as_object()?.clone();
    let time = card.remove(CHANGE_TO);
    if card.contains_key("change") != time.is_some() {
        return None;
    }
    if let Some(time) = time {
        if TIME_FIELDS.iter().any(|key| card.contains_key(*key)) {
            return None;
        }
        for key in TIME_FIELDS {
            card.insert(key.to_owned(), time.get(key)?.clone());
        }
    }
    Some(Value::Object(card))
}

/// How an accepted change ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoutineChangeOutcome {
    /// The routine is as the card shows it.
    Changed,
    /// The routine reads differently from the card's old version, so it was left alone.
    Stale,
    /// This Bot has no such routine any more.
    Gone,
}

/// Why a repair card cannot be made (`{ code: "invalid" }`).
const NEEDS_SCHEDULE: &str = "This card changes a routine that runs on a schedule, so it can't take a trigger.";
const CHANGES_NOTHING: &str =
    "This is what the routine already does. Give a new prompt, schedule or name that fixes it.";

fn definition_of(task: &ScheduledTask) -> Option<RoutineDefinition> {
    Some(RoutineDefinition {
        name: task.name.clone(),
        prompt: task.prompt.clone().unwrap_or_default(),
        schedule: serde_json::to_value(task.routine_schedule.as_ref()?).ok()?,
        timezone: task.timezone.clone(),
    })
}

impl BotRoutineService {
    /// This Bot's scheduled routine `id`: nothing for another Bot's, or for the Bot's own wake-up,
    /// which nobody edits.
    pub fn definition(&self, bot_id: &str, id: &str) -> Option<RoutineDefinition> {
        let task = self.owned(bot_id, id).ok().filter(|task| task.wake_up.is_none())?;
        definition_of(&task)
    }

    /// Turns the routine from what the card showed into what the person accepted. It stays on or
    /// off, and new words lose the connector reads that were allowed for the old ones.
    pub fn change_definition(
        &self,
        bot_id: &str,
        id: &str,
        from: &RoutineDefinition,
        to: &RoutineDefinition,
    ) -> Result<RoutineChangeOutcome, String> {
        self.require_bot(bot_id)?;
        let existing = self.owned(bot_id, id).ok().filter(|task| task.wake_up.is_none());
        let Some((task, now)) = existing.and_then(|task| definition_of(&task).map(|now| (task, now))) else {
            return Ok(RoutineChangeOutcome::Gone);
        };
        if now == *to {
            return Ok(RoutineChangeOutcome::Changed);
        }
        if now != *from {
            return Ok(RoutineChangeOutcome::Stale);
        }
        let schedule: BotRoutineSchedule =
            serde_json::from_value(to.schedule.clone()).map_err(|error| error.to_string())?;
        let reworded = to.prompt != from.prompt;
        // Checked against the row that was just compared, so an edit in between is refused.
        let saved = self.deps.scheduler.save(
            ScheduledTaskSaveInput {
                id: Some(task.id.clone()),
                name: to.name.clone(),
                mode: "llm".into(),
                cron: task.cron.clone(),
                timezone: Some(to.timezone.clone()),
                prompt: Some(to.prompt.clone()),
                permission: Some("read-only".into()),
                bot_id: task.bot_id.clone(),
                routine_schedule: Some(schedule),
                source_proposal_id: task.source_proposal_id.clone(),
                approved_read_actions: reworded.then(Vec::new),
                model_authored_prompt: reworded.then_some(false),
                enabled: Some(task.enabled),
                ..Default::default()
            },
            Some(task.updated_at),
        )?;
        if let Some(changed) = &self.deps.notify_changed {
            changed(bot_id, &saved.id, false);
        }
        Ok(RoutineChangeOutcome::Changed)
    }
}

impl BotRoutineProposalRecord {
    /// What the routine becomes when this change is accepted.
    fn proposed_definition(&self) -> Option<RoutineDefinition> {
        Some(RoutineDefinition {
            name: self.name.clone(),
            prompt: self.prompt.clone(),
            schedule: self.schedule.clone()?,
            timezone: self.timezone.clone()?,
        })
    }
}

impl BotRoutineProposalService {
    /// The routine a suggestion is about after a repair request, if this Bot still has it.
    pub(super) fn repaired(
        &self,
        bot_id: &str,
        input: &BotRoutineProposalInput,
    ) -> Result<Option<BotRoutineProposalChange>, String> {
        let Some(repair) = &input.repair else { return Ok(None) };
        let change = self.change_of(bot_id, &repair.routine_id)?;
        let named = |change: &BotRoutineProposalChange| {
            normalized_proposal_name(&input.name) == normalized_proposal_name(&change.from.name)
        };
        Ok(change.filter(|change| repair.this_turn || named(change)))
    }

    /// Routine `routine_id` as a card made now would show it.
    pub(super) fn change_of(&self, bot_id: &str, routine_id: &str) -> Result<Option<BotRoutineProposalChange>, String> {
        let Some(from) = self.deps.routines.definition(bot_id, routine_id)? else { return Ok(None) };
        let schedule = serde_json::from_value(from.schedule.clone()).map_err(|error| error.to_string())?;
        let label = format!(
            "{} · {}",
            bot_routine_label(&schedule, &from.timezone, (self.deps.now)()),
            bot_routine_timezone_name(&from.timezone)
        );
        Ok(Some(BotRoutineProposalChange { routine_id: routine_id.to_owned(), from, label }))
    }

    /// The Bot's change to `change`'s routine. What it leaves out stays as `kept` has it.
    pub(super) fn parse_change(
        &self,
        input: &BotRoutineProposalInput,
        change: &BotRoutineProposalChange,
        kept: &RoutineDefinition,
    ) -> Result<ParsedContent, String> {
        if input.trigger.is_some() {
            return Err(NEEDS_SCHEDULE.to_owned());
        }
        let or_kept = |given: &str, kept: &str| if given.trim().is_empty() { kept } else { given }.to_owned();
        let given = input.schedule.as_ref().map(|schedule| self.proposed_schedule(schedule)).transpose()?;
        let (schedule, timezone) = match given {
            // The same time as before is not a move to this computer's timezone.
            Some((schedule, _)) if schedule != kept.schedule => (schedule, (self.deps.default_timezone)()),
            _ => (kept.schedule.clone(), kept.timezone.clone()),
        };
        let to = RoutineDefinition {
            name: or_kept(&input.name, &kept.name),
            prompt: or_kept(&input.prompt, &kept.prompt),
            schedule,
            timezone,
        };
        let content = self.scheduled_content(json!(to.name), json!(to.prompt), &to.schedule, to.timezone)?;
        if content.definition().as_ref() == Some(&change.from) {
            return Err(CHANGES_NOTHING.to_owned());
        }
        Ok(content)
    }

    /// A revised card's content: a change stays one, of the routine as it is now.
    pub(super) fn parse_revision(
        &self,
        bot_id: &str,
        input: &BotRoutineProposalInput,
        card: Option<&BotRoutineProposalRecord>,
    ) -> Result<(ParsedContent, Option<BotRoutineProposalChange>), String> {
        let changed = card.and_then(|card| card.change.as_ref().zip(card.proposed_definition()));
        let Some((change, proposed)) = changed else { return Ok((self.parse_content(bot_id, input)?, None)) };
        let change = self
            .change_of(bot_id, &change.routine_id)?
            .ok_or("The person removed that routine, so there is nothing left to change.")?;
        Ok((self.parse_change(input, &change, &proposed)?, Some(change)))
    }

    /// Applies a change the person accepted. An error means that nothing changed and that the card
    /// can't be accepted any more.
    pub(super) fn apply_change(
        &self,
        bot_id: &str,
        change: &BotRoutineProposalChange,
        content: &ParsedContent,
    ) -> Result<Result<(), String>, String> {
        let to = content.definition().ok_or(NEEDS_SCHEDULE)?;
        let name = &change.from.name;
        Ok(match self.deps.routines.change(bot_id, &change.routine_id, &change.from, &to)? {
            RoutineChangeOutcome::Changed => Ok(()),
            RoutineChangeOutcome::Stale => Err(format!(
                "“{name}” changed after this suggestion was made, so it was left as it is. Ask for the fix again."
            )),
            RoutineChangeOutcome::Gone => Err(format!("“{name}” no longer exists, so there is nothing to change.")),
        })
    }

    /// The routine a waiting change already reached: accepting was cut short after it.
    pub(super) fn already_changed(
        &self,
        bot_id: &str,
        record: &BotRoutineProposalRecord,
    ) -> Result<Option<CreatedRoutineRef>, String> {
        let Some(change) = record.change.as_ref().filter(|_| record.status == "pending") else { return Ok(None) };
        let now = self.deps.routines.definition(bot_id, &change.routine_id)?;
        let reached = now.is_some() && now == record.proposed_definition();
        Ok(reached.then(|| CreatedRoutineRef { id: change.routine_id.clone() }))
    }

    /// An answer from a phone or a paired computer (`respond`). Neither is sent a card that changes
    /// a routine, because it could not show what the routine does now, so neither can answer one.
    pub fn respond_remotely(
        &self,
        input: BotRoutineProposalRespondInput,
    ) -> Result<BotRoutineProposalRespondResult, String> {
        let wanted = input.proposal_id.to_lowercase();
        if self.load(&input.bot_id)?.iter().any(|record| record.proposal_id == wanted && record.change.is_some()) {
            return Err(NOT_AVAILABLE.to_owned());
        }
        self.respond(input)
    }

    /// Whether a waiting card already changes this routine.
    pub(super) fn change_waits(records: &[BotRoutineProposalRecord], change: &BotRoutineProposalChange) -> bool {
        waiting_records(records)
            .iter()
            .any(|card| card.change.as_ref().is_some_and(|waiting| waiting.routine_id == change.routine_id))
    }
}
