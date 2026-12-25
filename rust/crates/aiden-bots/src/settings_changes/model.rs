//! The shared contract of settings from chat (`renderer/shared/bot-settings-changes.ts`): what
//! `update_bot` may change, how its arguments are read, and the chat entries a change writes.

use aiden_approvals::text::{js_trim, utf16_len};
use aiden_shared::bot_computer_target::BotComputerAssignTarget;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};

use super::computer::{bot_settings_computer_line, parse_bot_settings_computer};
use crate::types::{
    BOT_DESCRIPTION_CHARS, BOT_INSTRUCTIONS_CHARS, BOT_INTERRUPTIONS_MAX_DAILY_LIMIT, BOT_NAME_CHARS, BotAvatarColor,
    BotAvatarShape, BotInterruptions, BotQuietHours,
};

/// Transcript entry kind for a settings change receipt or card.
pub const BOT_SETTINGS_CHANGE_ENTRY_KIND: &str = "aiden.bot-settings-change";
/// Transcript entry kind for the answer to one.
pub const BOT_SETTINGS_CHANGE_STATUS_ENTRY_KIND: &str = "aiden.bot-settings-change-status";
/// `BOT_SETTINGS_UNDO_REFUSED_MESSAGE`.
pub const BOT_SETTINGS_UNDO_REFUSED_MESSAGE: &str =
    "These settings changed again since, so Undo left them as they are.";

/// `BOT_SETTINGS_FIELDS`: what `update_bot` may change, and nothing else.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BotSettingsField {
    /// Name.
    Name,
    /// Description.
    Description,
    /// Avatar colour and shape.
    Look,
    /// Instructions.
    Instructions,
    /// Daily check-ins.
    DailyCheckIns,
    /// Notifications a day and quiet hours.
    Notifications,
    /// Model.
    Model,
    /// The Bot's Linux computer. Always waits for the person.
    Computer,
    /// Whether the Bot may run routines. Always waits for the person.
    Schedules,
}

impl BotSettingsField {
    /// Every field, in the fixed order a change lists them.
    pub const ALL: [Self; 9] = [
        Self::Name,
        Self::Description,
        Self::Look,
        Self::Instructions,
        Self::DailyCheckIns,
        Self::Notifications,
        Self::Model,
        Self::Computer,
        Self::Schedules,
    ];

    /// The wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Name => "name",
            Self::Description => "description",
            Self::Look => "look",
            Self::Instructions => "instructions",
            Self::DailyCheckIns => "dailyCheckIns",
            Self::Notifications => "notifications",
            Self::Model => "model",
            Self::Computer => "computer",
            Self::Schedules => "schedules",
        }
    }

    /// The field with this wire name.
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|field| field.as_str() == value)
    }
}

/// `BOT_SETTINGS_PERSON_ONLY`: settings only the person changes, named so the tool can say why it
/// refuses them.
const PERSON_ONLY: [&str; 26] = [
    "access",
    "accessMode",
    "tools",
    "disabledTools",
    "connections",
    "credentials",
    "apiKey",
    "skills",
    "files",
    "folders",
    "shell",
    "computerMode",
    "botMessaging",
    "acceptsBotMessages",
    "messagesOtherBots",
    "peers",
    "approvalMode",
    "approvals",
    "rules",
    "hooks",
    "spending",
    "spendingLimit",
    "routines",
    "delete",
    "pause",
    "visionModel",
];

/// `BotSettingsModel`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotSettingsModelRef {
    /// Provider id.
    pub provider_id: String,
    /// Model id.
    pub model_id: String,
}

/// The avatar's colour and shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotSettingsLook {
    /// Colour.
    pub color: BotAvatarColor,
    /// Shape.
    pub shape: BotAvatarShape,
}

/// `BotSettingsValues`: a Bot's settings as `update_bot` reads and writes them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotSettingsValues {
    /// Name.
    pub name: String,
    /// Description; empty when there is none.
    pub description: String,
    /// Avatar look.
    pub look: BotSettingsLook,
    /// Instructions.
    pub instructions: String,
    /// Whether daily check-ins are on.
    pub daily_check_ins: bool,
    /// Notifications a day and quiet hours.
    pub notifications: BotInterruptions,
    /// `None` when the Bot has no model of its own yet.
    pub model: Option<BotSettingsModelRef>,
    /// The Bot's computer (`Some(None)` for none); absent where Bots can't have one.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "present_or_null")]
    pub computer: Option<Option<BotComputerAssignTarget>>,
    /// Whether the Bot may run routines; absent where that isn't known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedules: Option<bool>,
}

/// `BotSettingsPatch`: the fields present are set.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct BotSettingsPatch {
    /// Name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Description.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Look.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub look: Option<BotSettingsLook>,
    /// Instructions.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,
    /// Daily check-ins.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub daily_check_ins: Option<bool>,
    /// Notifications.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notifications: Option<BotInterruptions>,
    /// Model; `Some(None)` records that the Bot had none (JSON `null`).
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "present_or_null")]
    pub model: Option<Option<BotSettingsModelRef>>,
    /// Computer; `Some(None)` records that the Bot had none (JSON `null`).
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "present_or_null")]
    pub computer: Option<Option<BotComputerAssignTarget>>,
    /// Schedules.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub schedules: Option<bool>,
}

fn present_or_null<'de, T: Deserialize<'de>, D: Deserializer<'de>>(de: D) -> Result<Option<Option<T>>, D::Error> {
    Option::deserialize(de).map(Some)
}

impl BotSettingsPatch {
    /// The fields of `values` named by `fields` (`pick`).
    pub fn pick(values: &BotSettingsValues, fields: &[BotSettingsField]) -> Self {
        let has = |field| fields.contains(&field);
        Self {
            name: has(BotSettingsField::Name).then(|| values.name.clone()),
            description: has(BotSettingsField::Description).then(|| values.description.clone()),
            look: has(BotSettingsField::Look).then_some(values.look),
            instructions: has(BotSettingsField::Instructions).then(|| values.instructions.clone()),
            daily_check_ins: has(BotSettingsField::DailyCheckIns).then_some(values.daily_check_ins),
            notifications: has(BotSettingsField::Notifications).then(|| values.notifications.clone()),
            model: has(BotSettingsField::Model).then(|| values.model.clone()),
            computer: has(BotSettingsField::Computer).then(|| values.computer.clone()).flatten(),
            schedules: values.schedules.filter(|_| has(BotSettingsField::Schedules)),
        }
    }

    /// Only the fields named by `fields`.
    pub fn only(mut self, fields: &[BotSettingsField]) -> Self {
        for field in BotSettingsField::ALL {
            if !fields.contains(&field) {
                match field {
                    BotSettingsField::Name => self.name = None,
                    BotSettingsField::Description => self.description = None,
                    BotSettingsField::Look => self.look = None,
                    BotSettingsField::Instructions => self.instructions = None,
                    BotSettingsField::DailyCheckIns => self.daily_check_ins = None,
                    BotSettingsField::Notifications => self.notifications = None,
                    BotSettingsField::Model => self.model = None,
                    BotSettingsField::Computer => self.computer = None,
                    BotSettingsField::Schedules => self.schedules = None,
                }
            }
        }
        self
    }

    /// `{ ...current, ...patch }`.
    pub fn onto(&self, current: &BotSettingsValues) -> BotSettingsValues {
        BotSettingsValues {
            name: self.name.clone().unwrap_or_else(|| current.name.clone()),
            description: self.description.clone().unwrap_or_else(|| current.description.clone()),
            look: self.look.unwrap_or(current.look),
            instructions: self.instructions.clone().unwrap_or_else(|| current.instructions.clone()),
            daily_check_ins: self.daily_check_ins.unwrap_or(current.daily_check_ins),
            notifications: self.notifications.clone().unwrap_or_else(|| current.notifications.clone()),
            model: self.model.clone().unwrap_or_else(|| current.model.clone()),
            computer: self.computer.clone().or_else(|| current.computer.clone()),
            schedules: self.schedules.or(current.schedules),
        }
    }
}

/// `sameBotSettingsValue`.
pub fn same_bot_settings_value(field: BotSettingsField, left: &BotSettingsValues, right: &BotSettingsValues) -> bool {
    match field {
        BotSettingsField::Name => left.name == right.name,
        BotSettingsField::Description => left.description == right.description,
        BotSettingsField::Look => left.look == right.look,
        BotSettingsField::Instructions => left.instructions == right.instructions,
        BotSettingsField::DailyCheckIns => left.daily_check_ins == right.daily_check_ins,
        BotSettingsField::Notifications => left.notifications == right.notifications,
        BotSettingsField::Model => left.model == right.model,
        BotSettingsField::Computer => left.computer == right.computer,
        BotSettingsField::Schedules => left.schedules == right.schedules,
    }
}

/// `changedBotSettingsFields`: the fields a patch changes, in the fixed order.
pub fn changed_bot_settings_fields(current: &BotSettingsValues, patch: &BotSettingsPatch) -> Vec<BotSettingsField> {
    let next = patch.onto(current);
    BotSettingsField::ALL.into_iter().filter(|field| !same_bot_settings_value(*field, current, &next)).collect()
}

/// `BotSettingsChangeMode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BotSettingsChangeMode {
    /// Already written; the chat offers Undo.
    Applied,
    /// Waiting for the person on a card.
    Held,
}

/// `BotSettingsHeldReason`: why a change waits for the person.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotSettingsHeldReason {
    /// The run wasn't the person's.
    NotOwner,
    /// The conversation already read content from outside the chat.
    OutsideContent,
    /// The Bot would reach out more on its own, change computer, or run on a schedule.
    Widens,
}

/// `BotSettingsChangeStatus`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotSettingsChangeStatus {
    /// Undo put the earlier values back.
    Restored,
    /// Something changed them again since, so Undo left them.
    UndoRefused,
    /// A held change was applied.
    Applied,
    /// The person saved their own version instead.
    Edited,
    /// A held change was dismissed.
    Dismissed,
}

/// `BotSettingsChangeDecision`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BotSettingsChangeDecision {
    /// Undo an applied change.
    Undo,
    /// Apply a held change.
    Apply,
    /// The person saved their own version.
    Edited,
    /// Dismiss a held change.
    Dismiss,
}

#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_true(value: &bool) -> bool {
    *value
}

fn yes() -> bool {
    true
}

/// `BotSettingsChangeEntryData`: the chat entry a change writes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotSettingsChangeEntryData {
    /// The change.
    pub change_id: String,
    /// Applied or held.
    pub mode: BotSettingsChangeMode,
    /// The changed fields.
    pub fields: Vec<BotSettingsField>,
    /// One line per changed field.
    pub lines: Vec<String>,
    /// The proposed instructions, for a held change that has them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,
    /// The instructions when the held change was proposed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_instructions: Option<String>,
    /// The proposed computer, when the change has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub computer: Option<BotComputerAssignTarget>,
    /// Why a held change waits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held_reason: Option<BotSettingsHeldReason>,
    /// False when Undo can't put this change back. Written only when false.
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub undoable: bool,
}

/// `BotSettingsChangeStatusEntryData`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotSettingsChangeStatusEntryData {
    /// The change.
    pub change_id: String,
    /// The answer.
    pub status: BotSettingsChangeStatus,
}

/// `botSettingsChangeOf`: exact parse of a change entry; `None` when it isn't one.
pub fn bot_settings_change_of(data: &Value) -> Option<BotSettingsChangeEntryData> {
    let record = data.as_object()?;
    // The TS reads a present null, or `undoable: true`, as damage, not as absent.
    let damaged = ["instructions", "previousInstructions", "heldReason"]
        .iter()
        .any(|key| record.get(*key).is_some_and(Value::is_null))
        || record.get("undoable").is_some_and(|value| *value != Value::Bool(false));
    if damaged {
        return None;
    }
    let mut change: BotSettingsChangeEntryData = serde_json::from_value(data.clone()).ok()?;
    // The derived read is looser about ids, names and extra keys than a target may be.
    change.computer = match record.get("computer") {
        None => None,
        Some(Value::Object(_)) => Some(parse_bot_settings_computer(&record["computer"]).ok()?),
        Some(_) => return None,
    };
    Some(change)
}

/// `botSettingsChangeStatusOf`.
pub fn bot_settings_change_status_of(data: &Value) -> Option<BotSettingsChangeStatusEntryData> {
    data.as_object()?;
    serde_json::from_value(data.clone()).ok()
}

/// The minutes of the day quiet hours cover (a window past midnight wraps).
fn quiet_minute(quiet: &BotQuietHours, minute: u32) -> bool {
    let at = |clock: &str| {
        let (hour, minute) = clock.split_once(':')?;
        Some(hour.parse::<u32>().ok()? * 60 + minute.parse::<u32>().ok()?)
    };
    let (true, Some(start), Some(end)) = (quiet.enabled, at(&quiet.start), at(&quiet.end)) else { return false };
    if start <= end { (start..end).contains(&minute) } else { minute >= start || minute < end }
}

/// `botSettingsPatchWidens`: whether a patch has the Bot reach out more on its own, moves it to another
/// computer, or lets it run on a schedule. Those always wait for the person, whoever started the run.
pub fn bot_settings_patch_widens(current: &BotSettingsValues, patch: &BotSettingsPatch) -> bool {
    if patch.computer.is_some() && patch.computer != current.computer {
        return true;
    }
    if patch.schedules == Some(true) && current.schedules != Some(true) {
        return true;
    }
    if patch.daily_check_ins == Some(true) && !current.daily_check_ins {
        return true;
    }
    patch.notifications.as_ref().is_some_and(|next| {
        next.daily_limit > current.notifications.daily_limit
            || (0..1440).any(|minute| {
                quiet_minute(&current.notifications.quiet_hours, minute) && !quiet_minute(&next.quiet_hours, minute)
            })
    })
}

/// `botSettingsReceiptLabel`.
pub fn bot_settings_receipt_label(fields: &[BotSettingsField]) -> &'static str {
    if fields == [BotSettingsField::Instructions] { "Instructions updated" } else { "Settings updated" }
}

/// `botSettingsHeldTitle`.
pub fn bot_settings_held_title(fields: &[BotSettingsField]) -> &'static str {
    match fields {
        fields if fields.contains(&BotSettingsField::Instructions) => "Update instructions?",
        [BotSettingsField::Computer] => "Change computer?",
        [BotSettingsField::Schedules] => "Enable schedules?",
        _ => "Update settings?",
    }
}

/// `BOT_AVATAR_COLOR_LABELS` and `BOT_AVATAR_SHAPE_LABELS`: the name with its first letter raised.
fn label(name: &str) -> String {
    let mut chars = name.chars();
    chars.next().map(|first| first.to_ascii_uppercase().to_string() + chars.as_str()).unwrap_or_default()
}

/// `botSettingsLine`: one readable line for a changed field. `model_label` names a model;
/// `global_schedules_off` says that turning on the Bot's schedules turns on everyone's.
pub fn bot_settings_line(
    field: BotSettingsField,
    before: &BotSettingsValues,
    after: &BotSettingsValues,
    model_label: &dyn Fn(Option<&BotSettingsModelRef>) -> String,
    global_schedules_off: bool,
) -> String {
    match field {
        BotSettingsField::Name => format!("Name: {} → {}", before.name, after.name),
        BotSettingsField::Description if after.description.is_empty() => "Description cleared".to_owned(),
        BotSettingsField::Description => format!("Description: {}", after.description),
        BotSettingsField::Look => {
            format!("Look: {} {}", label(after.look.color.as_str()), label(after.look.shape.as_str()))
        }
        BotSettingsField::Instructions => "Instructions".to_owned(),
        BotSettingsField::DailyCheckIns => {
            format!("Daily check-ins: {}", if after.daily_check_ins { "On" } else { "Off" })
        }
        BotSettingsField::Notifications => {
            let quiet = &after.notifications.quiet_hours;
            let hours = if quiet.enabled {
                format!("quiet {}–{}", quiet.start, quiet.end)
            } else {
                "no quiet hours".to_owned()
            };
            format!("Notifications: {} a day, {hours}", after.notifications.daily_limit)
        }
        BotSettingsField::Model => format!("Model: {}", model_label(after.model.as_ref())),
        BotSettingsField::Computer => {
            bot_settings_computer_line(after.computer.as_ref().and_then(Option::as_ref), &|_| None)
        }
        BotSettingsField::Schedules => match after.schedules {
            Some(true) if global_schedules_off => {
                "Schedules: On (also enables Scheduled tasks in Aiden Settings)".to_owned()
            }
            Some(true) => "Schedules: On".to_owned(),
            _ => "Schedules: Off".to_owned(),
        },
    }
}

/// `BotInstructionsDiffLine.kind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotInstructionsDiffKind {
    /// Unchanged.
    Same,
    /// Added.
    Added,
    /// Removed.
    Removed,
}

/// Lines compared at most; longer instructions show as all removed then all added.
const DIFF_LINES_COMPARED: usize = 400;

/// `botInstructionsDiff`: a line-by-line comparison in reading order, removed lines before the added
/// ones that replace them.
pub fn bot_instructions_diff(before: &str, after: &str) -> Vec<(BotInstructionsDiffKind, String)> {
    use BotInstructionsDiffKind::{Added, Removed, Same};
    let lines = |text: &str| -> Vec<String> { text.replace("\r\n", "\n").split('\n').map(str::to_owned).collect() };
    let (a, b) = (lines(before), lines(after));
    if a.len() > DIFF_LINES_COMPARED || b.len() > DIFF_LINES_COMPARED {
        return a.into_iter().map(|text| (Removed, text)).chain(b.into_iter().map(|text| (Added, text))).collect();
    }
    // lengths[i][j]: the longest common run of a[i..] and b[j..].
    let mut lengths = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for i in (0..a.len()).rev() {
        for j in (0..b.len()).rev() {
            lengths[i][j] =
                if a[i] == b[j] { lengths[i + 1][j + 1] + 1 } else { lengths[i + 1][j].max(lengths[i][j + 1]) };
        }
    }
    let (mut out, mut i, mut j) = (Vec::new(), 0, 0);
    while i < a.len() || j < b.len() {
        if i < a.len() && j < b.len() && a[i] == b[j] {
            out.push((Same, a[i].clone()));
            i += 1;
            j += 1;
        } else if j >= b.len() || (i < a.len() && lengths[i + 1][j] >= lengths[i][j + 1]) {
            out.push((Removed, a[i].clone()));
            i += 1;
        } else {
            out.push((Added, b[j].clone()));
            j += 1;
        }
    }
    out
}

/// Trimmed text within `maximum` code points, with no control characters but line breaks and tabs.
fn bounded_text(value: &Value, maximum: usize, allow_empty: bool) -> Option<String> {
    let text = js_trim(value.as_str()?);
    let controlled = |ch: char| ((ch as u32) < 0x20 && !matches!(ch, '\n' | '\r' | '\t')) || ch == '\u{7f}';
    if (!allow_empty && text.is_empty()) || text.chars().count() > maximum || text.chars().any(controlled) {
        return None;
    }
    Some(text.to_owned())
}

/// `/^(?:[01]\d|2[0-3]):[0-5]\d$/u`.
fn is_clock(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 5
        && bytes[2] == b':'
        && matches!((bytes[0], bytes[1]), (b'0' | b'1', b'0'..=b'9') | (b'2', b'0'..=b'3'))
        && matches!((bytes[3], bytes[4]), (b'0'..=b'5', b'0'..=b'9'))
}

/// The object, when it has no key outside `keys`.
fn exact_record<'a>(value: &'a Value, keys: &[&str]) -> Option<&'a Map<String, Value>> {
    value.as_object().filter(|record| record.keys().all(|key| keys.contains(&key.as_str())))
}

/// `parseBotSettingsArgs`: reads `update_bot`'s arguments against `current`, each field checked.
/// Anything else is refused, whatever the schema let through.
pub fn parse_bot_settings_args(raw: &Value, current: &BotSettingsValues) -> Result<BotSettingsPatch, String> {
    if raw.is_null() {
        return Ok(BotSettingsPatch::default());
    }
    let Some(raw) = raw.as_object() else { return Err("update_bot takes an object of settings.".to_owned()) };
    let unknown: Vec<&str> =
        raw.keys().map(String::as_str).filter(|key| BotSettingsField::parse(key).is_none()).collect();
    if !unknown.is_empty() {
        let person: Vec<&str> = unknown.iter().copied().filter(|key| PERSON_ONLY.contains(key)).collect();
        return Err(if person.is_empty() {
            format!(
                "update_bot can't change {}. It changes only: {}.",
                unknown.join(", "),
                BotSettingsField::ALL.map(BotSettingsField::as_str).join(", ")
            )
        } else {
            format!(
                "You can't change {} from chat. Only the person changes that, in this Bot's settings.",
                person.join(", ")
            )
        });
    }
    let mut patch = BotSettingsPatch::default();
    if let Some(value) = raw.get("name") {
        let name = bounded_text(value, BOT_NAME_CHARS, false);
        patch.name = Some(name.ok_or_else(|| format!("name must be 1–{BOT_NAME_CHARS} characters."))?);
    }
    if let Some(value) = raw.get("description") {
        let description = bounded_text(value, BOT_DESCRIPTION_CHARS, true);
        patch.description = Some(
            description.ok_or_else(|| format!("description must be at most {BOT_DESCRIPTION_CHARS} characters."))?,
        );
    }
    if let Some(value) = raw.get("instructions") {
        let instructions = bounded_text(value, BOT_INSTRUCTIONS_CHARS, false);
        patch.instructions = Some(instructions.ok_or("instructions must not be empty.")?);
    }
    if let Some(value) = raw.get("look") {
        patch.look = Some(parse_look(value, current.look)?);
    }
    if let Some(value) = raw.get("dailyCheckIns") {
        patch.daily_check_ins = Some(value.as_bool().ok_or("dailyCheckIns is true or false.")?);
    }
    if let Some(value) = raw.get("notifications") {
        patch.notifications = Some(parse_notifications(value, &current.notifications)?);
    }
    if let Some(value) = raw.get("model") {
        let model = exact_record(value, &["providerId", "modelId"]).and_then(|record| {
            let id = |key: &str| {
                record.get(key)?.as_str().filter(|id| !id.is_empty() && utf16_len(id) <= 200).map(str::to_owned)
            };
            Some(BotSettingsModelRef { provider_id: id("providerId")?, model_id: id("modelId")? })
        });
        patch.model = Some(Some(model.ok_or("model takes providerId and modelId, from the models update_bot lists.")?));
    }
    if let Some(value) = raw.get("computer") {
        patch.computer = Some(Some(parse_bot_settings_computer(value)?));
    }
    if let Some(value) = raw.get("schedules") {
        if *value != Value::Bool(true) {
            return Err("schedules only supports true to request enabling Schedules for this Bot.".to_owned());
        }
        patch.schedules = Some(true);
    }
    Ok(patch)
}

const COLORS: &str = "lilac, sky, mint, sun, periwinkle, coral, peach, aqua, rose, lime, plum, graphite";
const SHAPES: &str = "wisp, orb, drop, hex, cloud, peak, squircle, capsule";

fn parse_look(value: &Value, current: BotSettingsLook) -> Result<BotSettingsLook, String> {
    let look = exact_record(value, &["color", "shape"]).ok_or("look takes color and shape.")?;
    let given = |key: &str| look.get(key).filter(|value| !value.is_null());
    Ok(BotSettingsLook {
        color: match given("color") {
            None => current.color,
            Some(value) => value
                .as_str()
                .and_then(BotAvatarColor::parse)
                .ok_or_else(|| format!("color must be one of {COLORS}."))?,
        },
        shape: match given("shape") {
            None => current.shape,
            Some(value) => value
                .as_str()
                .and_then(BotAvatarShape::parse)
                .ok_or_else(|| format!("shape must be one of {SHAPES}."))?,
        },
    })
}

fn parse_notifications(value: &Value, current: &BotInterruptions) -> Result<BotInterruptions, String> {
    let record = exact_record(value, &["perDay", "quietHours"]).ok_or("notifications takes perDay and quietHours.")?;
    let mut next = current.clone();
    if let Some(value) = record.get("perDay") {
        let limit = value.as_f64().filter(|limit| {
            limit.fract() == 0.0 && (0.0..=f64::from(BOT_INTERRUPTIONS_MAX_DAILY_LIMIT)).contains(limit)
        });
        next.daily_limit = limit.ok_or_else(|| {
            format!("notifications.perDay is a whole number from 0 to {BOT_INTERRUPTIONS_MAX_DAILY_LIMIT}.")
        })? as u32;
    }
    if let Some(value) = record.get("quietHours") {
        let quiet =
            exact_record(value, &["enabled", "start", "end"]).ok_or("quietHours takes enabled, start and end.")?;
        if let Some(value) = quiet.get("enabled") {
            next.quiet_hours.enabled = value.as_bool().ok_or("quietHours.enabled is true or false.")?;
        }
        for (key, slot) in [("start", &mut next.quiet_hours.start), ("end", &mut next.quiet_hours.end)] {
            if let Some(value) = quiet.get(key) {
                let clock = value.as_str().filter(|clock| is_clock(clock));
                *slot = clock.ok_or_else(|| format!("quietHours.{key} is a 24-hour time like 22:00."))?.to_owned();
            }
        }
    }
    Ok(next)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::default_bot_interruptions;
    use serde_json::json;

    const COMPUTER_SHAPE: &str = r#"computer takes "shared", "new", or { kind: "shared" | "existing" | "new", ... }."#;

    fn current() -> BotSettingsValues {
        BotSettingsValues {
            name: "Chief".into(),
            description: "Plans".into(),
            look: BotSettingsLook { color: BotAvatarColor::Lilac, shape: BotAvatarShape::Wisp },
            instructions: "Help me plan.".into(),
            daily_check_ins: true,
            notifications: default_bot_interruptions(),
            model: None,
            computer: None,
            schedules: None,
        }
    }

    /// Rust-only: every refusal sentence and bound of `parseBotSettingsArgs`.
    #[test]
    fn arguments_outside_the_contract_are_refused_with_the_reason() {
        let cases = [
            (json!([]), "update_bot takes an object of settings."),
            (
                json!({ "apiKey": "k", "extra": 1, "pause": true }),
                "You can't change apiKey, pause from chat. Only the person changes that, in this Bot's settings.",
            ),
            (
                json!({ "extra": 1 }),
                "update_bot can't change extra. It changes only: name, description, look, instructions, dailyCheckIns, notifications, model, computer, schedules.",
            ),
            (json!({ "name": "x".repeat(81) }), "name must be 1–80 characters."),
            (json!({ "name": "a\u{7}b" }), "name must be 1–80 characters."),
            (json!({ "name": null }), "name must be 1–80 characters."),
            (json!({ "description": "x".repeat(281) }), "description must be at most 280 characters."),
            (json!({ "instructions": "x".repeat(32_001) }), "instructions must not be empty."),
            (json!({ "look": { "size": 1 } }), "look takes color and shape."),
            (json!({ "notifications": { "perDay": 1.5 } }), "notifications.perDay is a whole number from 0 to 20."),
            (json!({ "notifications": { "weekly": 1 } }), "notifications takes perDay and quietHours."),
            (
                json!({ "notifications": { "quietHours": { "start": "24:00" } } }),
                "quietHours.start is a 24-hour time like 22:00.",
            ),
            (
                json!({ "model": { "providerId": "p", "modelId": "m".repeat(201) } }),
                "model takes providerId and modelId, from the models update_bot lists.",
            ),
            (
                json!({ "model": { "providerId": "p", "modelId": "m", "key": "k" } }),
                "model takes providerId and modelId, from the models update_bot lists.",
            ),
            (
                json!({ "computerMode": "full" }),
                "You can't change computerMode from chat. Only the person changes that, in this Bot's settings.",
            ),
            (json!({ "computer": "vm-1" }), COMPUTER_SHAPE),
            (json!({ "computer": { "kind": "existing" } }), COMPUTER_SHAPE),
            (json!({ "computer": { "kind": "new", "name": "" } }), COMPUTER_SHAPE),
            (json!({ "computer": { "kind": "shared", "name": "x" } }), COMPUTER_SHAPE),
            (json!({ "computer": null }), COMPUTER_SHAPE),
            (json!({ "schedules": false }), "schedules only supports true to request enabling Schedules for this Bot."),
        ];
        for (raw, message) in cases {
            assert_eq!(parse_bot_settings_args(&raw, &current()).unwrap_err(), message);
        }
        // Code points, not UTF-16 units or bytes.
        assert!(parse_bot_settings_args(&json!({ "name": "🦉".repeat(80) }), &current()).is_ok());
        let tabs = parse_bot_settings_args(&json!({ "instructions": " a\n\tb " }), &current()).unwrap();
        assert_eq!(tabs.instructions.as_deref(), Some("a\n\tb"));
    }

    /// Rust-only: a Bot with no model of its own is recorded as JSON `null`, and read back as that.
    #[test]
    fn no_model_round_trips_as_null_and_absence_as_absence() {
        let none = BotSettingsPatch { model: Some(None), ..Default::default() };
        assert_eq!(serde_json::to_string(&none).unwrap(), r#"{"model":null}"#);
        assert_eq!(serde_json::from_str::<BotSettingsPatch>(r#"{"model":null}"#).unwrap(), none);
        assert_eq!(serde_json::from_str::<BotSettingsPatch>("{}").unwrap(), BotSettingsPatch::default());
    }

    /// Rust-only: the lines the card lists, and the instructions comparison it marks.
    #[test]
    fn the_card_text_reads_as_in_ts() {
        let before = current();
        let mut after = before.clone();
        after.description = String::new();
        after.notifications.quiet_hours.enabled = false;
        let line =
            |field, after: &BotSettingsValues| bot_settings_line(field, &before, after, &|_| "Fast".into(), false);
        assert_eq!(line(BotSettingsField::Description, &after), "Description cleared");
        assert_eq!(line(BotSettingsField::Notifications, &after), "Notifications: 5 a day, no quiet hours");
        assert_eq!(line(BotSettingsField::Notifications, &before), "Notifications: 5 a day, quiet 22:00–07:00");
        use BotInstructionsDiffKind::{Added, Removed, Same};
        assert_eq!(
            bot_instructions_diff("a\r\nb\nc", "a\nx\nc"),
            [(Same, "a"), (Removed, "b"), (Added, "x"), (Same, "c")].map(|(kind, text)| (kind, text.to_owned()))
        );
        assert_eq!(bot_instructions_diff(&"l\n".repeat(400), "l").len(), 402);
    }

    /// Rust-only: an entry is read exactly, so a damaged one shows nothing.
    #[test]
    fn entries_parse_exactly() {
        let entry = json!({ "changeId": "c", "mode": "applied", "fields": ["name"], "lines": ["Name"] });
        assert_eq!(serde_json::to_value(bot_settings_change_of(&entry).unwrap()).unwrap(), entry);
        for (key, value) in [
            ("undoable", json!(true)),
            ("heldReason", json!(null)),
            ("heldReason", json!("bored")),
            ("fields", json!(["access"])),
            ("mode", json!("done")),
            ("computer", json!(null)),
            ("computer", json!("shared")),
            ("computer", json!({ "kind": "existing", "computerId": "../x" })),
            ("computer", json!({ "kind": "new", "size": "big" })),
        ] {
            let mut damaged = entry.clone();
            damaged[key] = value;
            assert!(bot_settings_change_of(&damaged).is_none(), "{damaged}");
        }
        assert!(bot_settings_change_status_of(&json!({ "changeId": "c", "status": "undo_refused" })).is_some());
        assert!(bot_settings_change_status_of(&json!({ "changeId": "c", "status": "pending" })).is_none());
    }
}
