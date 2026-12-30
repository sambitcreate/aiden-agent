//! Bot connected-app watches (Mail & Calendar) with offline-first discovery, preview checks,
//! and durable pending replay (`renderer/main/bots/bot-connector-watches.tsx`).

use std::collections::BTreeMap;

use rune::TextEdit;
use serde::{Deserialize, Serialize};

mod view;
pub use view::{
    ConnectorWatchesHandlers, ConnectorWatchesProps, bot_connector_watch_remove_dialog, bot_connector_watches_view,
};

/// Watch condition (`email` or `calendar`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BotConnectorWatchCondition {
    Email {
        #[serde(rename = "unreadOnly", default)]
        unread_only: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sender: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        subject: Option<String>,
    },
    Calendar {
        #[serde(rename = "lookAheadMinutes")]
        look_ahead_minutes: u32,
        timezone: String,
    },
}

/// Template availability descriptor (`BotConnectorWatchTemplate`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotConnectorWatchTemplate {
    pub id: String,
    /// `"email" | "calendar"`
    pub kind: String,
    #[serde(alias = "title")]
    pub label: String,
    pub available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable_reason: Option<String>,
}

/// Source choice returned by explicit `discoverSources`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectorSourceChoice {
    pub id: String,
    pub template_id: String,
    pub provider_label: String,
    pub account_label: String,
    pub resource_label: String,
    pub available: bool,
}

impl ConnectorSourceChoice {
    pub fn display_label(&self) -> String {
        format!("{} · {} · {}", self.provider_label, self.account_label, self.resource_label)
    }
}

/// Source labels on a saved watch (`watch.source`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotConnectorWatchSourceLabels {
    #[serde(default)]
    pub provider_label: String,
    #[serde(default)]
    pub account_label: String,
    #[serde(default)]
    pub resource_label: String,
}

impl BotConnectorWatchSourceLabels {
    /// `"providerLabel · accountLabel · resourceLabel"`, skipping empty parts.
    pub fn display_line(&self) -> Option<String> {
        let parts: Vec<&str> = [self.provider_label.trim(), self.account_label.trim(), self.resource_label.trim()]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect();
        if parts.is_empty() { None } else { Some(parts.join(" · ")) }
    }
}

/// Saved watch view (`BotConnectorWatchView`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotConnectorWatchView {
    pub id: String,
    pub bot_id: String,
    pub name: String,
    pub prompt: String,
    pub condition: BotConnectorWatchCondition,
    pub every_minutes: u32,
    pub revision: String,
    pub template_id: String,
    pub enabled: bool,
    pub state: String,
    #[serde(default)]
    pub source: BotConnectorWatchSourceLabels,
    #[serde(default)]
    pub last_check_at: Option<i64>,
    #[serde(default)]
    pub last_error: Option<String>,
}

impl BotConnectorWatchView {
    /// Human-readable status text (`watchStatus` in `bot-connector-watches.tsx`).
    pub fn status_text(&self) -> String {
        self.status_text_at(None)
    }

    /// Human-readable status text with optional `now_ms` for relative-time formatting
    /// (`formatRelativeTime(watch.lastCheckAt)` in `bot-connector-watches.tsx`).
    pub fn status_text_at(&self, now_ms: Option<i64>) -> String {
        if let Some(err) = self.last_error.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            return err.to_owned();
        }
        let checked = match self.last_check_at {
            Some(at) => match now_ms {
                Some(now) => format!("Checked {}", format_watch_relative_time(at, now)),
                None => "Checked recently".to_owned(),
            },
            None => "First check pending".to_owned(),
        };
        if !self.enabled {
            return format!("Paused · {checked}");
        }
        let result = match self.state.as_str() {
            "waiting" => "Watching for changes",
            "empty" => "No matching items",
            "unchanged" => "No change",
            "changed" => "Change delivered",
            "error" => "Check failed",
            "paused" => "Paused",
            other if !other.is_empty() => other,
            _ => "Watching for changes",
        };
        format!("{checked} · {result}")
    }

    /// `"Every {every_minutes} minutes · {status_text}"`.
    pub fn schedule_status_line(&self) -> String {
        self.schedule_status_line_at(None)
    }

    /// `"Every {every_minutes} minutes · {status_text_at(now_ms)}"`.
    pub fn schedule_status_line_at(&self, now_ms: Option<i64>) -> String {
        format!("Every {} minutes · {}", self.every_minutes, self.status_text_at(now_ms))
    }
}

/// Relative time matching `formatRelativeTime` in `renderer/lib/relative-time.ts`.
pub fn format_watch_relative_time(timestamp_ms: i64, now_ms: i64) -> String {
    let delta = (timestamp_ms as f64) - (now_ms as f64);
    let abs = delta.abs();
    let format_unit = |value: i64, singular: &str, plural: &str| -> String {
        if value == 0 {
            return "now".to_owned();
        }
        if value < 0 {
            let n = value.unsigned_abs();
            format!("{n} {} ago", if n == 1 { singular } else { plural })
        } else {
            let n = value as u64;
            format!("in {n} {}", if n == 1 { singular } else { plural })
        }
    };
    if abs < 90_000.0 {
        let secs = (delta / 1_000.0).round() as i64;
        return format_unit(secs, "second", "seconds");
    }
    if abs < 90.0 * 60_000.0 {
        let mins = (delta / 60_000.0).round() as i64;
        return format_unit(mins, "minute", "minutes");
    }
    if abs < 36.0 * 3_600_000.0 {
        let hours = (delta / 3_600_000.0).round() as i64;
        return format_unit(hours, "hour", "hours");
    }
    let days = (delta / 86_400_000.0).round() as i64;
    match days {
        -1 => "yesterday".to_owned(),
        1 => "tomorrow".to_owned(),
        other => format_unit(other, "day", "days"),
    }
}

/// Create payload (`BotConnectorWatchCreateInput`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotConnectorWatchCreateInput {
    pub bot_id: String,
    pub mutation_id: String,
    pub name: String,
    pub prompt: String,
    pub source_choice_id: String,
    pub condition: BotConnectorWatchCondition,
    pub every_minutes: u32,
}

/// Update payload (`BotConnectorWatchUpdateInput`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotConnectorWatchUpdateInput {
    pub bot_id: String,
    pub id: String,
    pub expected_revision: String,
    pub mutation_id: String,
    pub name: String,
    pub prompt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_choice_id: Option<String>,
    pub condition: BotConnectorWatchCondition,
    pub every_minutes: u32,
}

/// Pause or resume payload (`BotConnectorWatchEnableInput`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotConnectorWatchEnableInput {
    pub bot_id: String,
    pub id: String,
    pub mutation_id: String,
    pub expected_revision: String,
    pub enabled: bool,
}

/// Remove or run-now identity payload (`BotConnectorWatchIdentityInput`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotConnectorWatchIdentityInput {
    pub bot_id: String,
    pub id: String,
    pub mutation_id: String,
    pub expected_revision: String,
}

/// A connector-watch change, saved before it is sent (`Pending`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", content = "input", rename_all = "camelCase")]
pub enum PendingConnectorWatchOp {
    Create(BotConnectorWatchCreateInput),
    Update(BotConnectorWatchUpdateInput),
    SetEnabled(BotConnectorWatchEnableInput),
    Remove(BotConnectorWatchIdentityInput),
    RunNow(BotConnectorWatchIdentityInput),
}

impl PendingConnectorWatchOp {
    pub fn mutation_id(&self) -> &str {
        match self {
            Self::Create(input) => &input.mutation_id,
            Self::Update(input) => &input.mutation_id,
            Self::SetEnabled(input) => &input.mutation_id,
            Self::Remove(input) | Self::RunNow(input) => &input.mutation_id,
        }
    }

    /// The handler this change goes to.
    pub fn channel(&self) -> &'static str {
        match self {
            Self::Create(_) => "bots:connectorWatches:create",
            Self::Update(_) => "bots:connectorWatches:update",
            Self::SetEnabled(_) => "bots:connectorWatches:setEnabled",
            Self::Remove(_) => "bots:connectorWatches:remove",
            Self::RunNow(_) => "bots:connectorWatches:runNow",
        }
    }

    /// What the handler reads.
    pub fn input(&self) -> serde_json::Value {
        match self {
            Self::Create(input) => serde_json::json!(input),
            Self::Update(input) => serde_json::json!(input),
            Self::SetEnabled(input) => serde_json::json!(input),
            Self::Remove(input) | Self::RunNow(input) => serde_json::json!(input),
        }
    }
}

/// Durable journal for connector-watch mutations (survives remount & large escaped prompts).
#[derive(Debug, Clone, Default)]
pub struct ConnectorWatchJournal {
    /// Keyed by `aiden:pending-connector-watch:{bot_id}` -> serialized JSON.
    storage: BTreeMap<String, String>,
}

impl ConnectorWatchJournal {
    fn key(bot_id: &str) -> String {
        format!("aiden:pending-connector-watch:{bot_id}")
    }

    pub fn save(&mut self, bot_id: &str, op: &PendingConnectorWatchOp) {
        if let Ok(json) = serde_json::to_string(op) {
            self.storage.insert(Self::key(bot_id), json);
        }
    }

    pub fn load(&self, bot_id: &str) -> Option<PendingConnectorWatchOp> {
        self.storage.get(&Self::key(bot_id)).and_then(|s| serde_json::from_str(s).ok())
    }

    pub fn raw_len(&self, bot_id: &str) -> usize {
        self.storage.get(&Self::key(bot_id)).map_or(0, String::len)
    }

    pub fn clear(&mut self, bot_id: &str) {
        self.storage.remove(&Self::key(bot_id));
    }

    pub fn is_empty(&self) -> bool {
        self.storage.is_empty()
    }
}

/// Editor draft for creating or editing a connector watch.
#[derive(Debug, Clone)]
pub struct ConnectorWatchDraft {
    pub editing_id: Option<String>,
    pub expected_revision: Option<String>,
    pub template_id: String,
    pub name: String,
    pub prompt: String,
    pub source_choice_id: Option<String>,
    pub sender: String,
    pub subject: String,
    pub unread_only: bool,
    pub look_ahead_minutes: u32,
    pub timezone: String,
    pub every_minutes: u32,
    pub conflict_watch: Option<BotConnectorWatchView>,
}

impl Default for ConnectorWatchDraft {
    fn default() -> Self {
        Self {
            editing_id: None,
            expected_revision: None,
            template_id: "mail_messages".to_owned(),
            name: String::new(),
            prompt: String::new(),
            source_choice_id: None,
            sender: String::new(),
            subject: String::new(),
            unread_only: false,
            look_ahead_minutes: 60,
            timezone: "UTC".to_owned(),
            every_minutes: 30,
            conflict_watch: None,
        }
    }
}

impl ConnectorWatchDraft {
    /// The form as a saved change left it (`draftFromPending`). Only adding and editing have one.
    pub fn from_pending(op: &PendingConnectorWatchOp) -> Option<Self> {
        match op {
            PendingConnectorWatchOp::Create(input) => Some(Self::from_pending_create(input)),
            PendingConnectorWatchOp::Update(input) => {
                let mut draft = Self {
                    editing_id: Some(input.id.clone()),
                    expected_revision: Some(input.expected_revision.clone()),
                    name: input.name.clone(),
                    prompt: input.prompt.clone(),
                    source_choice_id: input.source_choice_id.clone(),
                    every_minutes: input.every_minutes,
                    ..Default::default()
                };
                draft.show_condition(&input.condition);
                Some(draft)
            }
            _ => None,
        }
    }

    pub fn from_pending_create(input: &BotConnectorWatchCreateInput) -> Self {
        let mut d = Self {
            name: input.name.clone(),
            prompt: input.prompt.clone(),
            source_choice_id: Some(input.source_choice_id.clone()),
            every_minutes: input.every_minutes,
            ..Default::default()
        };
        d.show_condition(&input.condition);
        d
    }

    fn show_condition(&mut self, condition: &BotConnectorWatchCondition) {
        match condition {
            BotConnectorWatchCondition::Email { unread_only, sender, subject } => {
                self.template_id = "mail_messages".to_owned();
                self.unread_only = *unread_only;
                self.sender = sender.clone().unwrap_or_default();
                self.subject = subject.clone().unwrap_or_default();
            }
            BotConnectorWatchCondition::Calendar { look_ahead_minutes, timezone } => {
                self.template_id = "calendar_upcoming".to_owned();
                self.look_ahead_minutes = *look_ahead_minutes;
                self.timezone = timezone.clone();
            }
        }
    }

    pub fn from_existing(w: &BotConnectorWatchView) -> Self {
        let mut d = Self {
            editing_id: Some(w.id.clone()),
            expected_revision: Some(w.revision.clone()),
            name: w.name.clone(),
            prompt: w.prompt.clone(),
            every_minutes: w.every_minutes,
            ..Default::default()
        };
        d.show_condition(&w.condition);
        d
    }

    pub fn build_condition(&self) -> BotConnectorWatchCondition {
        if self.template_id == "calendar_upcoming" {
            BotConnectorWatchCondition::Calendar {
                look_ahead_minutes: self.look_ahead_minutes,
                timezone: self.timezone.clone(),
            }
        } else {
            let filter = |text: &str| (!text.trim().is_empty()).then(|| text.trim().to_owned());
            BotConnectorWatchCondition::Email {
                unread_only: self.unread_only,
                sender: filter(&self.sender),
                subject: filter(&self.subject),
            }
        }
    }

    pub fn can_submit(&self, frozen: bool) -> bool {
        if frozen || self.conflict_watch.is_some() || self.name.trim().is_empty() || self.prompt.trim().is_empty() {
            return false;
        }
        if self.editing_id.is_none() && self.source_choice_id.is_none() {
            return false;
        }
        true
    }
}

/// Actions emitted by `BotConnectorWatches`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectorWatchAction {
    OpenAdd,
    OpenEdit(String),
    DiscoverSources,
    TestCheck,
    TestWatch(String),
    OpenModel(String),
    Submit,
    KeepEditsAgainstNewer,
    LoadSavedVersion,
    Refresh,
    ToggleEnabled { id: String, enabled: bool },
    RunNow(String),
    RequestRemove(String),
    ConfirmRemove,
    CancelRemove,
    RetryPending,
}

/// Metadata from a watch test check (`BotConnectorWatchTestResult` counts & result).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotConnectorWatchPreviewMeta {
    pub item_count: usize,
    pub change_count: usize,
    pub result: String,
}

impl BotConnectorWatchPreviewMeta {
    /// TS preview summary (`bot-connector-watches.tsx`):
    /// `"{itemCount} matching item(s) · {changeCount} change(s) · {result}. No baseline saved and no Bot run started."`
    pub fn description(&self) -> String {
        let items = if self.item_count == 1 { "item" } else { "items" };
        let changes = if self.change_count == 1 { "change" } else { "changes" };
        format!(
            "{} matching {items} · {} {changes} · {}. No baseline saved and no Bot run started.",
            self.item_count, self.change_count, self.result
        )
    }
}

/// UI state for `BotConnectorWatches`.
#[derive(Debug, Clone)]
pub struct BotConnectorWatchesState {
    pub supported: bool,
    pub unavailable_reason: Option<String>,
    pub templates: Vec<BotConnectorWatchTemplate>,
    pub watches: Vec<BotConnectorWatchView>,
    pub discovered: Vec<ConnectorSourceChoice>,
    pub draft: Option<ConnectorWatchDraft>,
    pub preview: Vec<String>,
    pub preview_meta: Option<BotConnectorWatchPreviewMeta>,
    pub confirm_remove_id: Option<String>,
    pub error: Option<String>,
    pub notice: Option<String>,
    pub now_ms: Option<i64>,
}

/// Rune edit buffers for the connector-watch form.
pub struct ConnectorWatchEdits {
    pub name: TextEdit,
    pub prompt: TextEdit,
    pub sender: TextEdit,
    pub subject: TextEdit,
    pub timezone: TextEdit,
    pub look_ahead_minutes: TextEdit,
}

impl Default for ConnectorWatchEdits {
    fn default() -> Self {
        Self {
            name: TextEdit::default(),
            prompt: TextEdit::default(),
            sender: TextEdit::default(),
            subject: TextEdit::default(),
            timezone: TextEdit::new("UTC"),
            look_ahead_minutes: TextEdit::new("60"),
        }
    }
}

impl ConnectorWatchEdits {
    /// Loads a draft into the text buffers.
    pub fn sync(&mut self, draft: Option<&ConnectorWatchDraft>) {
        match draft {
            Some(d) => {
                self.name = TextEdit::new(&d.name);
                self.prompt = TextEdit::new(&d.prompt);
                self.sender = TextEdit::new(&d.sender);
                self.subject = TextEdit::new(&d.subject);
                self.timezone = TextEdit::new(&d.timezone);
                self.look_ahead_minutes = TextEdit::new(d.look_ahead_minutes.to_string());
            }
            None => *self = Self::default(),
        }
    }
}

/// One form edit in the connector-watch draft.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectorWatchEdit {
    Name(String),
    Prompt(String),
    Sender(String),
    Subject(String),
    Timezone(String),
    LookAheadMinutes(String),
    Template(String),
    SourceChoice(String),
    SetInterval(u32),
    SetUnreadOnly(bool),
    CancelDraft,
}
