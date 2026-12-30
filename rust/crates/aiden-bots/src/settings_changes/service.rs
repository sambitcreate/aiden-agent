//! Settings from chat: the Bot's `update_bot` tool and the person's answers to it
//! (`main/services/bot-settings-changes/service.ts`).
//!
//! In a run the owner started, a change applies at once and the chat shows a receipt with Undo. It is
//! held on a card when any other run asks, when the conversation already read content from outside the
//! chat, or when the change has the Bot reach out more on its own, use another computer or run on a
//! schedule.
//!
//! Records live in `<profile>/bots/<dir>/settings-changes.json`, which Bot file tools cannot write.
//! Undo is compare-and-swap: it restores the earlier values only while the settings still hold what
//! the change set, and writes against the revision it read.

use std::path::PathBuf;
use std::sync::Arc;

use aiden_core::{Clock, IdSource, RandomIds, SystemClock};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::computer::BotSettingsComputers;
use super::model::{
    BOT_SETTINGS_CHANGE_ENTRY_KIND, BOT_SETTINGS_CHANGE_STATUS_ENTRY_KIND, BOT_SETTINGS_UNDO_REFUSED_MESSAGE,
    BotSettingsChangeDecision, BotSettingsChangeEntryData, BotSettingsChangeMode, BotSettingsChangeStatus,
    BotSettingsChangeStatusEntryData, BotSettingsField, BotSettingsHeldReason, BotSettingsModelRef, BotSettingsPatch,
    BotSettingsValues, bot_settings_held_title, bot_settings_line, bot_settings_patch_widens,
    bot_settings_receipt_label, changed_bot_settings_fields, parse_bot_settings_args, same_bot_settings_value,
};
use super::ports::BotSettingsSchedules;
use crate::issues::store::bot_session_directory;
use crate::json_file::{KeyedLocks, read_text, write_private_json};

/// `BOT_SETTINGS_CHANGES_FILE`.
pub const BOT_SETTINGS_CHANGES_FILE: &str = "settings-changes.json";
const SETTLED_KEPT: usize = 50;
const PENDING_LIMIT: usize = 5;

/// A model the Bot may switch to: one already connected and available.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotSettingsModelOption {
    /// Provider id.
    pub provider_id: String,
    /// Model id.
    pub model_id: String,
    /// The label the person reads.
    pub label: String,
}

impl BotSettingsModelOption {
    fn is(&self, model: &BotSettingsModelRef) -> bool {
        self.provider_id == model.provider_id && self.model_id == model.model_id
    }
}

/// Errors from settings changes.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BotSettingsChangeError {
    /// `BotSettingsConflictError`: the Bot changed since its settings were read; nothing was written.
    #[error("This Bot's settings changed while saving. Nothing was changed.")]
    Conflict,
    /// Anything else, as a sentence the Bot or the person can read.
    #[error("{0}")]
    Invalid(String),
}

impl From<String> for BotSettingsChangeError {
    fn from(message: String) -> Self {
        Self::Invalid(message)
    }
}

/// Adds one entry to a conversation.
pub type AppendSettingsEntry<'a> = &'a dyn Fn(&str, Value) -> Result<(), String>;

/// How `update_bot` was called.
pub struct BotSettingsChangeContext<'a> {
    /// Whether the person alone started this run.
    pub owner: bool,
    /// Whether the conversation already read content from outside the chat.
    pub read_outside: bool,
    /// Writes into the calling conversation; the service's own port otherwise.
    pub append: Option<AppendSettingsEntry<'a>>,
}

/// `BotSettingsRespondResult`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BotSettingsRespondResult {
    /// Whether the answer was taken.
    pub ok: bool,
    /// What the change became, when it was.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<BotSettingsChangeStatus>,
    /// The sentence to show.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

impl BotSettingsRespondResult {
    fn refused(message: &str) -> Self {
        Self { ok: false, status: None, message: Some(message.to_owned()) }
    }
}

/// `pending` until answered: a held change waits for Apply; an applied one can be undone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum StoredStatus {
    Pending,
    Restored,
    UndoRefused,
    Applied,
    Edited,
    Dismissed,
}

impl From<BotSettingsChangeStatus> for StoredStatus {
    fn from(status: BotSettingsChangeStatus) -> Self {
        match status {
            BotSettingsChangeStatus::Restored => Self::Restored,
            BotSettingsChangeStatus::UndoRefused => Self::UndoRefused,
            BotSettingsChangeStatus::Applied => Self::Applied,
            BotSettingsChangeStatus::Edited => Self::Edited,
            BotSettingsChangeStatus::Dismissed => Self::Dismissed,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredChange {
    change_id: String,
    mode: BotSettingsChangeMode,
    fields: Vec<BotSettingsField>,
    /// The values before (applied) or when proposed (held), for the changed fields only.
    before: BotSettingsPatch,
    after: BotSettingsPatch,
    /// A held change's own arguments, as the Bot sent them: Apply merges them onto the settings as
    /// they are then, so an edit made since is kept. Older records without it apply `after`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    requested: Option<Map<String, Value>>,
    /// Written only when false: the Bot had no model of its own before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    undoable: Option<bool>,
    status: StoredStatus,
    created_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    decided_at: Option<i64>,
}

impl StoredChange {
    fn waits(&self) -> bool {
        self.mode == BotSettingsChangeMode::Held && self.status == StoredStatus::Pending
    }
}

/// Reads a Bot's settings and the opaque revision they were read at.
pub type ReadSettings = Box<dyn Fn(&str) -> Result<(BotSettingsValues, String), String> + Send + Sync>;
/// Models from providers already connected on this device.
pub type ListModels = Box<dyn Fn(&str) -> Result<Vec<BotSettingsModelOption>, String> + Send + Sync>;
/// Writes a patch, only while the Bot is still at the given revision.
pub type WriteSettings = Box<dyn Fn(&str, &BotSettingsPatch, &str) -> Result<(), BotSettingsChangeError> + Send + Sync>;
/// Adds an entry to a Bot's conversation.
pub type AppendEntry = Box<dyn Fn(&str, &str, Value) -> Result<(), String> + Send + Sync>;

/// `BotSettingsPorts`, as the service takes them.
pub struct BotSettingsChangeServiceOptions {
    /// The profile directory.
    pub profile_dir: Box<dyn Fn() -> PathBuf + Send + Sync>,
    /// Reads the settings.
    pub read: ReadSettings,
    /// Lists the models.
    pub models: ListModels,
    /// Writes the settings.
    pub write: WriteSettings,
    /// The Bot computers; none where Bots can't have one.
    pub computers: Option<Arc<dyn BotSettingsComputers>>,
    /// Whether routines may run at all; none where that isn't known.
    pub schedules: Option<Arc<dyn BotSettingsSchedules>>,
    /// Writes chat entries when a call brings no conversation of its own.
    pub append_entry: AppendEntry,
    /// The clock (epoch ms); the system clock when absent.
    pub now: Option<Box<dyn Fn() -> i64 + Send + Sync>>,
    /// Makes change ids; random UUIDs when absent.
    pub new_id: Option<Box<dyn Fn() -> String + Send + Sync>>,
}

/// `BotSettingsChangeService`.
pub struct BotSettingsChangeService {
    ports: BotSettingsChangeServiceOptions,
    serial: KeyedLocks,
}

/// `createBotSettingsChangeService`.
pub fn create_bot_settings_change_service(options: BotSettingsChangeServiceOptions) -> BotSettingsChangeService {
    BotSettingsChangeService { ports: options, serial: KeyedLocks::default() }
}

impl BotSettingsChangeService {
    fn now(&self) -> i64 {
        self.ports.now.as_ref().map_or_else(|| SystemClock::new().now_ms(), |now| now())
    }

    fn file_of(&self, bot_id: &str) -> Result<PathBuf, String> {
        Ok(bot_session_directory(&(self.ports.profile_dir)(), bot_id)?.join(BOT_SETTINGS_CHANGES_FILE))
    }

    /// A missing or damaged file reads as no records, as in TS.
    fn load(&self, bot_id: &str) -> Result<Vec<StoredChange>, String> {
        let text = read_text(&self.file_of(bot_id)?).ok().flatten().unwrap_or_default();
        let rows: Vec<Value> = serde_json::from_str(&text).unwrap_or_default();
        Ok(rows.into_iter().filter_map(|row| serde_json::from_value(row).ok()).collect())
    }

    /// Keeps every held change still waiting, and the latest settled ones (Undo reads them).
    fn save(&self, bot_id: &str, records: &[StoredChange]) -> Result<(), String> {
        let settled = records.iter().filter(|record| !record.waits()).count();
        let mut skip = settled.saturating_sub(SETTLED_KEPT);
        let kept: Vec<&StoredChange> = records
            .iter()
            .filter(|record| {
                let dropped = !record.waits() && skip > 0;
                if dropped {
                    skip -= 1;
                }
                !dropped
            })
            .collect();
        write_private_json(&self.file_of(bot_id)?, &kept)
    }

    /// Why a patch's model can't be used, when it can't.
    fn model_refusal(
        &self,
        bot_id: &str,
        model: Option<&Option<BotSettingsModelRef>>,
    ) -> Result<Option<String>, String> {
        let Some(model) = model else { return Ok(None) };
        let Some(model) = model else { return Ok(Some("update_bot can't take a Bot's model away.".to_owned())) };
        let models = (self.ports.models)(bot_id)?;
        if models.iter().any(|option| option.is(model)) {
            return Ok(None);
        }
        Ok(Some(if models.is_empty() {
            "No other models are connected on this device. The person adds providers in Settings → Models & Providers → Providers."
                .to_owned()
        } else {
            let choices: Vec<String> = models
                .iter()
                .map(|option| format!("{} ({} / {})", option.label, option.provider_id, option.model_id))
                .collect();
            format!("That model isn't one of the connected ones. Choose from: {}.", choices.join("; "))
        }))
    }

    /// Why a patch's computer can't be used, when it can't.
    fn computer_refusal(&self, bot_id: &str, patch: &BotSettingsPatch) -> Result<Option<String>, String> {
        match (&self.ports.computers, &patch.computer) {
            (Some(computers), Some(Some(target))) => computers.refusal(bot_id, target),
            _ => Ok(None),
        }
    }

    fn append(
        &self,
        bot_id: &str,
        append: Option<AppendSettingsEntry<'_>>,
        kind: &str,
        data: Value,
    ) -> Result<(), String> {
        match append {
            Some(append) => append(kind, data),
            None => (self.ports.append_entry)(bot_id, kind, data),
        }
    }

    /// `update_bot`. With no fields it reads the Bot's settings. An error is a sentence the Bot can read.
    pub fn call(
        &self,
        bot_id: &str,
        raw: &Value,
        context: &BotSettingsChangeContext<'_>,
    ) -> Result<String, BotSettingsChangeError> {
        self.serial.with(bot_id, || self.change(bot_id, raw, context))
    }

    fn change(
        &self,
        bot_id: &str,
        raw: &Value,
        context: &BotSettingsChangeContext<'_>,
    ) -> Result<String, BotSettingsChangeError> {
        let (current, revision) = (self.ports.read)(bot_id)?;
        if raw.is_null() || raw.as_object().is_some_and(Map::is_empty) {
            let mut read = json!({
                "settings": current,
                "models": (self.ports.models)(bot_id)?,
                "changes": BotSettingsField::ALL,
                "note": "Change only what the person asked for. Access, tools, connections, other Bots, Bot messaging, Mac Computer Use (computerMode), approvals and spending are the person's to change in this Bot's settings.",
            });
            if let Some(Ok(computers)) = self.ports.computers.as_ref().map(|computers| computers.list(bot_id)) {
                read["computers"] = json!(computers);
            }
            return Ok(read.to_string());
        }
        let patch = parse_bot_settings_args(raw, &current)?;
        if let Some(refusal) = self.model_refusal(bot_id, patch.model.as_ref())? {
            return Err(refusal.into());
        }
        if let Some(refusal) = self.computer_refusal(bot_id, &patch)? {
            return Err(refusal.into());
        }
        let fields = changed_bot_settings_fields(&current, &patch);
        if fields.is_empty() {
            return Ok("Nothing changed: those are already this Bot's settings.".to_owned());
        }
        let next = patch.onto(&current);
        let models = if patch.model.is_some() { (self.ports.models)(bot_id)? } else { Vec::new() };
        let model_label = |model: Option<&BotSettingsModelRef>| match model {
            None => "None".to_owned(),
            Some(model) => models
                .iter()
                .find(|option| option.is(model))
                .map_or_else(|| model.model_id.clone(), |option| option.label.clone()),
        };
        let global_schedules_off = patch.schedules.is_some()
            && self.ports.schedules.as_ref().is_some_and(|schedules| schedules.on_for_all() == Ok(false));
        let lines: Vec<String> = fields
            .iter()
            .map(|field| bot_settings_line(*field, &current, &next, &model_label, global_schedules_off))
            .collect();
        let mut records = self.load(bot_id)?;
        // Words from outside the chat may be steering the Bot, and reaching out more on its own is the
        // person's call: both wait, like any run not theirs.
        let reason = if !context.owner {
            Some(BotSettingsHeldReason::NotOwner)
        } else if context.read_outside {
            Some(BotSettingsHeldReason::OutsideContent)
        } else if bot_settings_patch_widens(&current, &patch) {
            Some(BotSettingsHeldReason::Widens)
        } else {
            None
        };
        // A Bot with no model of its own can't be put back to none.
        let undoable = !(reason.is_none() && fields.contains(&BotSettingsField::Model) && current.model.is_none());
        let record = StoredChange {
            change_id: self.ports.new_id.as_ref().map_or_else(|| RandomIds.uuid(), |new_id| new_id()),
            mode: if reason.is_some() { BotSettingsChangeMode::Held } else { BotSettingsChangeMode::Applied },
            before: BotSettingsPatch::pick(&current, &fields),
            after: BotSettingsPatch::pick(&next, &fields),
            requested: reason.and_then(|_| raw.as_object().cloned()),
            undoable: (!undoable).then_some(false),
            status: StoredStatus::Pending,
            created_at: self.now(),
            decided_at: None,
            fields,
        };
        if reason.is_none() {
            (self.ports.write)(bot_id, &record.after, &revision)?;
        } else if records.iter().filter(|stored| stored.waits()).count() >= PENDING_LIMIT {
            return Err("The person already has settings changes to look at. Wait for their answer.".to_owned().into());
        }
        let proposed = reason.and(record.after.instructions.clone());
        let entry = BotSettingsChangeEntryData {
            change_id: record.change_id.clone(),
            mode: record.mode,
            fields: record.fields.clone(),
            lines: lines.clone(),
            previous_instructions: proposed.is_some().then(|| current.instructions.clone()),
            instructions: proposed,
            computer: record.after.computer.clone().flatten(),
            held_reason: reason,
            undoable,
        };
        let fields = record.fields.clone();
        records.push(record);
        self.save(bot_id, &records)?;
        let data = serde_json::to_value(&entry).map_err(|error| error.to_string())?;
        self.append(bot_id, context.append, BOT_SETTINGS_CHANGE_ENTRY_KIND, data)?;
        let lines = lines.join("; ");
        let Some(reason) = reason else {
            let label = bot_settings_receipt_label(&fields);
            return Ok(if undoable {
                format!("{label}: {lines}. The person can undo it from the chat.")
            } else {
                format!(
                    "{label}: {lines}. This change can't be undone from the chat; the person changes the model in this Bot's settings."
                )
            });
        };
        let why = match reason {
            BotSettingsHeldReason::NotOwner => "This run wasn't started by the person",
            BotSettingsHeldReason::OutsideContent => "This conversation has read content from outside the chat",
            BotSettingsHeldReason::Widens if fields.contains(&BotSettingsField::Computer) => {
                "Changing this Bot's computer is the person's call"
            }
            BotSettingsHeldReason::Widens => "Reaching out more on your own is the person's call",
        };
        Ok(format!("{} {why}, so the change waits for them to apply it: {lines}.", bot_settings_held_title(&fields)))
    }

    /// The person's answer: Undo an applied change, or Apply, Edit or Dismiss a held one.
    pub fn respond(
        &self,
        bot_id: &str,
        change_id: &str,
        decision: BotSettingsChangeDecision,
        append: Option<AppendSettingsEntry<'_>>,
    ) -> Result<BotSettingsRespondResult, BotSettingsChangeError> {
        self.serial.with(bot_id, || self.answer(bot_id, change_id, decision, append))
    }

    fn answer(
        &self,
        bot_id: &str,
        change_id: &str,
        decision: BotSettingsChangeDecision,
        append: Option<AppendSettingsEntry<'_>>,
    ) -> Result<BotSettingsRespondResult, BotSettingsChangeError> {
        let refuse = |message: &str| Ok(BotSettingsRespondResult::refused(message));
        let mut records = self.load(bot_id)?;
        let Some(index) = records.iter().position(|stored| stored.change_id == change_id) else {
            return refuse("This change was already answered.");
        };
        let record = records[index].clone();
        if record.status != StoredStatus::Pending {
            return refuse("This change was already answered.");
        }
        let mut settle = |status: BotSettingsChangeStatus| -> Result<BotSettingsRespondResult, BotSettingsChangeError> {
            records[index].status = status.into();
            records[index].decided_at = Some(self.now());
            self.save(bot_id, &records)?;
            let data = BotSettingsChangeStatusEntryData { change_id: change_id.to_owned(), status };
            let data = serde_json::to_value(data).map_err(|error| error.to_string())?;
            self.append(bot_id, append, BOT_SETTINGS_CHANGE_STATUS_ENTRY_KIND, data)?;
            let message =
                (status == BotSettingsChangeStatus::UndoRefused).then(|| BOT_SETTINGS_UNDO_REFUSED_MESSAGE.to_owned());
            Ok(BotSettingsRespondResult { ok: true, status: Some(status), message })
        };
        let held = record.mode == BotSettingsChangeMode::Held;
        match decision {
            BotSettingsChangeDecision::Undo => {
                if held {
                    return refuse("This change hasn't been applied.");
                }
                // No model to go back to: Undo would leave the new one and still say Restored.
                let no_model =
                    record.fields.contains(&BotSettingsField::Model) && !matches!(record.before.model, Some(Some(_)));
                // Nor does chat ever turn routines off.
                let schedules = record.fields.contains(&BotSettingsField::Schedules);
                if record.undoable == Some(false) || no_model || schedules {
                    return refuse("This change can't be undone here. Update it in this Bot's settings.");
                }
                let (current, revision) = (self.ports.read)(bot_id)?;
                let after = record.after.onto(&current);
                if !record.fields.iter().all(|field| same_bot_settings_value(*field, &current, &after)) {
                    return settle(BotSettingsChangeStatus::UndoRefused);
                }
                match (self.ports.write)(bot_id, &record.before, &revision) {
                    Ok(()) => settle(BotSettingsChangeStatus::Restored),
                    // Changed between the read and the write: the newer edit stays.
                    Err(BotSettingsChangeError::Conflict) => settle(BotSettingsChangeStatus::UndoRefused),
                    Err(error) => Err(error),
                }
            }
            _ if !held => refuse("This change was already applied."),
            BotSettingsChangeDecision::Dismiss => settle(BotSettingsChangeStatus::Dismissed),
            // The person saved their own version of the instructions in the editor.
            BotSettingsChangeDecision::Edited => settle(BotSettingsChangeStatus::Edited),
            BotSettingsChangeDecision::Apply => {
                let (current, revision) = (self.ports.read)(bot_id)?;
                let patch = match record.requested {
                    None => record.after,
                    // Only what the Bot asked for, merged onto the settings as they are now, and only the
                    // fields the card listed: an argument that changed nothing when proposed never
                    // overwrites what the person set since.
                    Some(requested) => match parse_bot_settings_args(&Value::Object(requested), &current) {
                        Ok(patch) => patch.only(&record.fields),
                        Err(_) => return refuse("This change can't be applied any more."),
                    },
                };
                if self.model_refusal(bot_id, patch.model.as_ref())?.is_some() {
                    return refuse("That model isn't connected any more.");
                }
                if let Some(refusal) = self.computer_refusal(bot_id, &patch)? {
                    return refuse(&refusal);
                }
                match (self.ports.write)(bot_id, &patch, &revision) {
                    Ok(()) => settle(BotSettingsChangeStatus::Applied),
                    Err(BotSettingsChangeError::Conflict) => {
                        refuse("This Bot's settings changed just now. Try Apply again.")
                    }
                    Err(error) => Err(error),
                }
            }
        }
    }
}
