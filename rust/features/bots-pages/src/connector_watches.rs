//! Bot connected-app watches (Mail & Calendar) with offline-first discovery, preview checks,
//! and durable pending replay (`renderer/main/bots/bot-connector-watches.tsx`).

use std::collections::BTreeMap;

use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::switch;
use aiden_ui::pal::Tone;
use aiden_ui::{Pal, Type};
use rune::{El, TextEdit, col, el, row, text, text_input};
use serde::{Deserialize, Serialize};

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

fn watch_error_callout<S: 'static>(
    err: &str,
    on_action: &crate::ActionCallback<S, ConnectorWatchAction>,
    p: &Pal,
    t: &Type,
) -> El {
    let cb = on_action.clone();
    col()
        .key("cw-error")
        .role("alert")
        .gap(4.0)
        .child(text("Watch needs attention").font(t.small_strong).color(p.text))
        .child(
            row()
                .items_center()
                .gap(8.0)
                .child(text(err.to_owned()).font(t.small).color(p.status(Tone::Red).ink))
                .child(
                    Button::new("cw-refresh", "Refresh watches")
                        .size(Size::Small)
                        .variant(Variant::Filled)
                        .on_press(move |s: &mut S, _tx| cb(s, ConnectorWatchAction::Refresh))
                        .build(p, t),
                ),
        )
}

fn saved_watch_row<S: 'static>(
    w: &BotConnectorWatchView,
    now_ms: Option<i64>,
    frozen: bool,
    on_action: &crate::ActionCallback<S, ConnectorWatchAction>,
    p: &Pal,
    t: &Type,
) -> El {
    let id_tog = w.id.clone();
    let next_en = !w.enabled;
    let cb_tog = on_action.clone();
    let id_test = w.id.clone();
    let cb_test = on_action.clone();
    let id_run = w.id.clone();
    let cb_run = on_action.clone();
    let id_model = w.id.clone();
    let cb_model = on_action.clone();
    let id_ed = w.id.clone();
    let cb_ed = on_action.clone();
    let id_rm = w.id.clone();
    let cb_rm = on_action.clone();
    let title_row = row()
        .w_full()
        .items_center()
        .justify_between()
        .gap(8.0)
        .child(text(w.name.clone()).font(t.strong).color(p.text))
        .child(switch(
            &format!("cw-switch-{}", w.id),
            &format!("{} on", w.name),
            w.enabled,
            move |s: &mut S| cb_tog(s, ConnectorWatchAction::ToggleEnabled { id: id_tog.clone(), enabled: next_en }),
            p,
        ));
    let mut header = col().w_full().gap(2.0).child(title_row);
    if let Some(source_line) = w.source.display_line() {
        header =
            header.child(el().key(format!("cw-source-{}", w.id)).child(text(source_line).font(t.small).color(p.text2)));
    }
    header = header.child(
        el().key(format!("cw-status-{}", w.id))
            .child(text(w.schedule_status_line_at(now_ms)).font(t.small).color(p.text3)),
    );
    let actions = row()
        .items_center()
        .gap(4.0)
        .child(
            Button::new(format!("cw-test-{}", w.id), "Test")
                .aria_label(format!("Test {}", w.name))
                .size(Size::Small)
                .variant(Variant::Transparent)
                .disabled(frozen)
                .on_press(move |s: &mut S, _tx| cb_test(s, ConnectorWatchAction::TestWatch(id_test.clone())))
                .build(p, t),
        )
        .child(
            Button::new(format!("cw-run-{}", w.id), "Run")
                .aria_label(format!("Run {} now", w.name))
                .size(Size::Small)
                .variant(Variant::Transparent)
                .disabled(frozen)
                .on_press(move |s: &mut S, _tx| cb_run(s, ConnectorWatchAction::RunNow(id_run.clone())))
                .build(p, t),
        )
        .child(
            Button::new(format!("cw-model-{}", w.id), "Model")
                .aria_label(format!("Model for {}", w.name))
                .size(Size::Small)
                .variant(Variant::Transparent)
                .disabled(frozen)
                .on_press(move |s: &mut S, _tx| cb_model(s, ConnectorWatchAction::OpenModel(id_model.clone())))
                .build(p, t),
        )
        .child(
            Button::new(format!("cw-edit-{}", w.id), "Edit")
                .aria_label(format!("Edit watch {}", w.name))
                .size(Size::Small)
                .variant(Variant::Transparent)
                .disabled(frozen)
                .on_press(move |s: &mut S, _tx| cb_ed(s, ConnectorWatchAction::OpenEdit(id_ed.clone())))
                .build(p, t),
        )
        .child(
            Button::new(format!("cw-remove-{}", w.id), "Remove")
                .aria_label(format!("Remove watch {}", w.name))
                .size(Size::Small)
                .variant(Variant::Transparent)
                .disabled(frozen)
                .on_press(move |s: &mut S, _tx| cb_rm(s, ConnectorWatchAction::RequestRemove(id_rm.clone())))
                .build(p, t),
        );
    col().key(format!("cw-row-{}", w.id)).w_full().gap(4.0).child(header).child(actions)
}

fn watch_conflict_panel<S: 'static>(
    conflict: &BotConnectorWatchView,
    frozen: bool,
    on_action: &crate::ActionCallback<S, ConnectorWatchAction>,
    p: &Pal,
    t: &Type,
) -> El {
    let cb_keep = on_action.clone();
    let cb_load = on_action.clone();
    let mut parts = vec![conflict.name.as_str()];
    if !conflict.source.account_label.trim().is_empty() {
        parts.push(conflict.source.account_label.trim());
    }
    if !conflict.source.resource_label.trim().is_empty() {
        parts.push(conflict.source.resource_label.trim());
    }
    let summary = format!("Latest saved version: {}", parts.join(" · "));
    let mut card = col()
        .key("cw-conflict")
        .gap(4.0)
        .child(text("Watch changed elsewhere").font(t.small_strong).color(p.status(Tone::Red).ink))
        .child(text(summary).font(t.small).color(p.text2));
    if !conflict.prompt.trim().is_empty() {
        card = card.child(text(conflict.prompt.clone()).font(t.small).color(p.text));
    }
    card.child(
        row()
            .gap(8.0)
            .child(
                Button::new("cw-keep-edits", "Keep my edits against this version")
                    .size(Size::Small)
                    .disabled(frozen)
                    .on_press(move |s: &mut S, _tx| cb_keep(s, ConnectorWatchAction::KeepEditsAgainstNewer))
                    .build(p, t),
            )
            .child(
                Button::new("cw-load-saved", "Load saved version")
                    .size(Size::Small)
                    .variant(Variant::Transparent)
                    .disabled(frozen)
                    .on_press(move |s: &mut S, _tx| cb_load(s, ConnectorWatchAction::LoadSavedVersion))
                    .build(p, t),
            ),
    )
}

/// Renders `BotConnectorWatches` (`bot-connector-watches.tsx`).
pub fn bot_connector_watches_view<S: 'static>(
    state: &BotConnectorWatchesState,
    pending: Option<&PendingConnectorWatchOp>,
    on_action: crate::ActionCallback<S, ConnectorWatchAction>,
    p: &Pal,
    t: &Type,
) -> El {
    let mut root = col().key("bot-connector-watches").gap(10.0);

    if !state.supported {
        let msg =
            state.unavailable_reason.as_deref().unwrap_or("Connected-app watches are not available on this host.");
        return root.child(text(msg.to_owned()).font(t.small).color(p.text2));
    }

    if let Some(err) = &state.error {
        root = root.child(watch_error_callout(err, &on_action, p, t));
    }
    if let Some(msg) = &state.notice {
        root = root.child(el().key("cw-notice").role("status").child(text(msg.clone()).font(t.small).color(p.text2)));
    }

    if pending.is_some() {
        let cb = on_action.clone();
        root = root.child(
            row()
                .key("cw-pending")
                .gap(8.0)
                .child(text("Change waiting for confirmation").font(t.small).color(p.text2))
                .child(
                    Button::new("cw-retry-pending", "Retry same request")
                        .size(Size::Small)
                        .on_press(move |s: &mut S, _tx| cb(s, ConnectorWatchAction::RetryPending))
                        .build(p, t),
                ),
        );
    }

    let frozen = pending.is_some();

    if state.draft.is_none() {
        let cb_add = on_action.clone();
        root = root.child(
            Button::new("cw-open-add", "Add watch")
                .size(Size::Small)
                .disabled(frozen)
                .on_press(move |s: &mut S, _tx| cb_add(s, ConnectorWatchAction::OpenAdd))
                .build(p, t),
        );
    }

    if state.watches.is_empty() {
        root = root.child(text("No connected-app watches").font(t.small).color(p.text2));
    } else {
        for w in &state.watches {
            root = root.child(saved_watch_row(w, state.now_ms, frozen, &on_action, p, t));
        }
    }

    if let Some(draft) = &state.draft {
        let is_cal = draft.template_id == "calendar_upcoming";
        let mut form = col()
            .key("cw-form")
            .gap(6.0)
            .child(
                el().key("cw-name")
                    .role("textbox")
                    .label("Watch name")
                    .disabled(frozen)
                    .child(text(draft.name.clone()).font(t.regular).color(p.text)),
            )
            .child(
                el().key("cw-prompt")
                    .role("textbox")
                    .label("What the Bot should do")
                    .disabled(frozen)
                    .h(88.0)
                    .child(text(draft.prompt.clone()).font(t.regular).color(p.text)),
            );

        if is_cal {
            form = form
                .child(
                    text("The first Calendar check can report events already in the upcoming window.")
                        .font(t.small)
                        .color(p.text2),
                )
                .child(
                    el().key("cw-lookahead")
                        .role("spinbutton")
                        .label("Look ahead (minutes)")
                        .child(text(draft.look_ahead_minutes.to_string()).font(t.regular).color(p.text)),
                )
                .child(
                    el().key("cw-timezone")
                        .role("textbox")
                        .label("Time zone")
                        .child(text(draft.timezone.clone()).font(t.regular).color(p.text)),
                );
        } else {
            form = form
                .child(
                    text("The first successful Mail check records a baseline without waking the Bot.")
                        .font(t.small)
                        .color(p.text2),
                )
                .child(
                    el().key("cw-sender")
                        .role("textbox")
                        .label("Sender filter")
                        .child(text(draft.sender.clone()).font(t.regular).color(p.text)),
                );
        }

        if let Some(cal_tpl) = state.templates.iter().find(|tpl| tpl.kind == "calendar" && !tpl.available) {
            form = form.child(
                text(
                    cal_tpl
                        .unavailable_reason
                        .as_deref()
                        .unwrap_or("Calendar watches are not available yet.")
                        .to_owned(),
                )
                .font(t.small)
                .color(p.text3),
            );
        }

        if let Some(conflict) = &draft.conflict_watch {
            form = form.child(watch_conflict_panel(conflict, frozen, &on_action, p, t));
        }

        let cb_disc = on_action.clone();
        let cb_test = on_action.clone();
        let cb_sub = on_action.clone();
        let test_label = if draft.editing_id.is_some() { "Test saved watch" } else { "Test check" };
        let submit_label = if draft.editing_id.is_some() { "Save watch" } else { "Add watch" };
        form = form.child(
            row()
                .gap(8.0)
                .child(
                    Button::new("cw-discover", "Find sources")
                        .size(Size::Small)
                        .variant(Variant::Transparent)
                        .on_press(move |s: &mut S, _tx| cb_disc(s, ConnectorWatchAction::DiscoverSources))
                        .build(p, t),
                )
                .child(
                    Button::new("cw-test", test_label)
                        .size(Size::Small)
                        .variant(Variant::Transparent)
                        .on_press(move |s: &mut S, _tx| cb_test(s, ConnectorWatchAction::TestCheck))
                        .build(p, t),
                )
                .child(
                    Button::new("cw-submit", submit_label)
                        .size(Size::Small)
                        .variant(Variant::Accent)
                        .disabled(!draft.can_submit(frozen))
                        .on_press(move |s: &mut S, _tx| cb_sub(s, ConnectorWatchAction::Submit))
                        .build(p, t),
                ),
        );
        if let Some(meta) = &state.preview_meta {
            form = form
                .child(el().key("cw-preview-meta").child(text(meta.description()).font(t.small).color(p.text2).wrap()));
        }
        for line in &state.preview {
            form = form.child(text(line.clone()).font(t.small).color(p.text2));
        }
        root = root.child(form);
    } else if state.preview_meta.is_some() || !state.preview.is_empty() {
        let mut preview =
            col().key("cw-preview").gap(4.0).child(text("Test check result").font(t.small_strong).color(p.text));
        if let Some(meta) = &state.preview_meta {
            preview = preview
                .child(el().key("cw-preview-meta").child(text(meta.description()).font(t.small).color(p.text2).wrap()));
        }
        for line in &state.preview {
            preview = preview.child(text(line.clone()).font(t.small).color(p.text2));
        }
        root = root.child(preview);
    }

    if state.confirm_remove_id.is_some() {
        let cb_ok = on_action.clone();
        let cb_cancel = on_action;
        root = root.child(
            row()
                .key("cw-confirm-remove")
                .role("alertdialog")
                .gap(8.0)
                .child(
                    Button::new("cw-rm-cancel", "Cancel")
                        .size(Size::Small)
                        .variant(Variant::Transparent)
                        .on_press(move |s: &mut S, _tx| cb_cancel(s, ConnectorWatchAction::CancelRemove))
                        .build(p, t),
                )
                .child(
                    Button::new("cw-rm-confirm", "Remove watch")
                        .size(Size::Small)
                        .variant(Variant::Destructive)
                        .on_press(move |s: &mut S, _tx| cb_ok(s, ConnectorWatchAction::ConfirmRemove))
                        .build(p, t),
                ),
        );
    }

    root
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

/// Renders `BotConnectorWatches` with real Rune text inputs and form controls.
#[allow(clippy::too_many_arguments, reason = "view function mirrors component props")]
pub fn bot_connector_watches_view_with_edits<S: 'static>(
    state: &BotConnectorWatchesState,
    pending: Option<&PendingConnectorWatchOp>,
    edits: &ConnectorWatchEdits,
    access: fn(&mut S) -> &mut ConnectorWatchEdits,
    on_action: crate::ActionCallback<S, ConnectorWatchAction>,
    on_edit: crate::ActionCallback<S, ConnectorWatchEdit>,
    p: &Pal,
    t: &Type,
) -> El {
    let mut root = col().key("bot-connector-watches").gap(10.0);

    if !state.supported {
        let msg =
            state.unavailable_reason.as_deref().unwrap_or("Connected-app watches are not available on this host.");
        return root.child(text(msg.to_owned()).font(t.small).color(p.text2));
    }

    if let Some(err) = &state.error {
        root = root.child(watch_error_callout(err, &on_action, p, t));
    }
    if let Some(msg) = &state.notice {
        root = root.child(el().key("cw-notice").role("status").child(text(msg.clone()).font(t.small).color(p.text2)));
    }

    if pending.is_some() {
        let cb = on_action.clone();
        root = root.child(
            row()
                .key("cw-pending")
                .gap(8.0)
                .child(text("Change waiting for confirmation").font(t.small).color(p.text2))
                .child(
                    Button::new("cw-retry-pending", "Retry same request")
                        .size(Size::Small)
                        .on_press(move |s: &mut S, _tx| cb(s, ConnectorWatchAction::RetryPending))
                        .build(p, t),
                ),
        );
    }

    let frozen = pending.is_some();

    if state.draft.is_none() {
        let cb_add = on_action.clone();
        root = root.child(
            Button::new("cw-open-add", "Add watch")
                .size(Size::Small)
                .disabled(frozen)
                .on_press(move |s: &mut S, _tx| cb_add(s, ConnectorWatchAction::OpenAdd))
                .build(p, t),
        );
    }

    if state.watches.is_empty() {
        root = root.child(text("No connected-app watches").font(t.small).color(p.text2));
    } else {
        for w in &state.watches {
            root = root.child(saved_watch_row(w, state.now_ms, frozen, &on_action, p, t));
        }
    }

    if let Some(draft) = &state.draft {
        let is_cal = draft.template_id == "calendar_upcoming";
        let cb_name = on_edit.clone();
        let name_input = text_input(&edits.name, t.regular)
            .key("cw-name")
            .role("textbox")
            .label("Watch name")
            .placeholder("Watch name".to_owned(), p.text2)
            .color(p.text)
            .disabled(frozen)
            .on_edit(move |s: &mut S| &mut access(s).name)
            .on_input_change(move |s: &mut S, _tx| {
                let value = access(s).name.text.clone();
                cb_name(s, ConnectorWatchEdit::Name(value));
            });
        let cb_prompt = on_edit.clone();
        let prompt_input = text_input(&edits.prompt, t.regular)
            .key("cw-prompt")
            .role("textbox")
            .label("What the Bot should do")
            .placeholder("What the Bot should do".to_owned(), p.text2)
            .color(p.text)
            .disabled(frozen)
            .on_edit(move |s: &mut S| &mut access(s).prompt)
            .on_input_change(move |s: &mut S, _tx| {
                let value = access(s).prompt.text.clone();
                cb_prompt(s, ConnectorWatchEdit::Prompt(value));
            });
        let field_box = |input: El| {
            row()
                .w_full()
                .min_w(0.0)
                .px(8.0)
                .py(6.0)
                .radius(aiden_theme::generated::RADII.control)
                .fill(p.input)
                .border(1.0, p.border_field)
                .child(input.w_full().min_w(0.0))
        };
        let mut form = col()
            .key("cw-form")
            .w_full()
            .min_w(0.0)
            .gap(8.0)
            .padding(12.0)
            .radius(aiden_theme::generated::RADII.card)
            .fill(p.popover)
            .border(1.0, p.border_field)
            .child(field_box(name_input))
            .child(field_box(prompt_input));

        if draft.editing_id.is_none() {
            let mut templates = row()
                .w_full()
                .min_w(0.0)
                .flex_wrap()
                .gap(6.0)
                .items_center()
                .child(text("What to watch".to_owned()).font(t.small).color(p.text2));
            for tpl in &state.templates {
                let selected = tpl.id == draft.template_id;
                let unavailable = !tpl.available;
                let id = tpl.id.clone();
                let label = tpl.label.clone();
                let cb = on_edit.clone();
                templates = templates.child(
                    row()
                        .key(format!("cw-template-{}", tpl.id))
                        .role("option")
                        .label(label.clone())
                        .disabled(unavailable || frozen)
                        .focus_selected(selected)
                        .focusable(!unavailable && !frozen)
                        .items_center()
                        .gap(6.0)
                        .px(8.0)
                        .py(5.0)
                        .radius(aiden_theme::generated::RADII.control)
                        .fill(if selected { p.list_selection } else { p.control })
                        .hover_fill(if selected { p.list_selection } else { p.control_hover })
                        .on_press(move |s: &mut S| {
                            if !unavailable {
                                cb(s, ConnectorWatchEdit::Template(id.clone()))
                            }
                        })
                        .child(text(label).font(t.small).color(if unavailable { p.text3 } else { p.text })),
                );
            }
            form = form.child(templates);
        }

        let cb_disc = on_action.clone();
        let cb_test = on_action.clone();
        let cb_sub = on_action.clone();
        let test_label = if draft.editing_id.is_some() { "Test saved watch" } else { "Test check" };
        let submit_label = if draft.editing_id.is_some() { "Save watch" } else { "Add watch" };
        form = form.child(
            row()
                .w_full()
                .min_w(0.0)
                .flex_wrap()
                .gap(8.0)
                .child(
                    Button::new("cw-discover", "Find sources")
                        .size(Size::Small)
                        .variant(Variant::Transparent)
                        .disabled(frozen)
                        .on_press(move |s: &mut S, _tx| cb_disc(s, ConnectorWatchAction::DiscoverSources))
                        .build(p, t),
                )
                .child(
                    Button::new("cw-test", test_label)
                        .size(Size::Small)
                        .variant(Variant::Transparent)
                        .disabled(frozen)
                        .on_press(move |s: &mut S, _tx| cb_test(s, ConnectorWatchAction::TestCheck))
                        .build(p, t),
                )
                .child(
                    Button::new("cw-submit", submit_label)
                        .size(Size::Small)
                        .variant(Variant::Accent)
                        .disabled(!draft.can_submit(frozen))
                        .on_press(move |s: &mut S, _tx| cb_sub(s, ConnectorWatchAction::Submit))
                        .build(p, t),
                )
                .child(
                    Button::new("cw-cancel", "Cancel")
                        .size(Size::Small)
                        .variant(Variant::Transparent)
                        .disabled(frozen)
                        .on_press({
                            let cb_cancel = on_edit.clone();
                            move |s: &mut S, _tx| cb_cancel(s, ConnectorWatchEdit::CancelDraft)
                        })
                        .build(p, t),
                ),
        );

        if draft.editing_id.is_none() {
            let matching: Vec<&ConnectorSourceChoice> =
                state.discovered.iter().filter(|choice| choice.template_id == draft.template_id).collect();
            if !matching.is_empty() {
                let mut sources = col()
                    .key("cw-sources")
                    .gap(2.0)
                    .child(text("Connected source".to_owned()).font(t.small).color(p.text2));
                for choice in matching {
                    let selected = draft.source_choice_id.as_deref() == Some(choice.id.as_str());
                    let available = choice.available && !frozen;
                    let id = choice.id.clone();
                    let label = choice.display_label();
                    let cb = on_edit.clone();
                    sources = sources.child(
                        row()
                            .key(format!("cw-source-{}", choice.id))
                            .role("option")
                            .label(label.clone())
                            .w_full()
                            .min_w(0.0)
                            .items_center()
                            .gap(6.0)
                            .disabled(!available)
                            .focusable(available)
                            .focus_selected(selected)
                            .px(8.0)
                            .py(5.0)
                            .radius(aiden_theme::generated::RADII.control)
                            .fill(if selected { p.list_selection } else { p.control })
                            .hover_fill(if selected { p.list_selection } else { p.control_hover })
                            .on_press(move |s: &mut S| cb(s, ConnectorWatchEdit::SourceChoice(id.clone())))
                            .child(text(label).font(t.small).color(if available { p.text } else { p.text3 })),
                    );
                }
                form = form.child(sources);
            }
        }

        if is_cal {
            form = form.child(
                text("The first Calendar check can report events already in the upcoming window.")
                    .font(t.small)
                    .color(p.text2),
            );
            let cb_look = on_edit.clone();
            form = form.child(field_box(
                text_input(&edits.look_ahead_minutes, t.regular)
                    .key("cw-lookahead")
                    .role("spinbutton")
                    .label("Look ahead (minutes)")
                    .placeholder("60".to_owned(), p.text2)
                    .color(p.text)
                    .disabled(frozen)
                    .on_edit(move |s: &mut S| &mut access(s).look_ahead_minutes)
                    .on_input_change(move |s: &mut S, _tx| {
                        let value = access(s).look_ahead_minutes.text.clone();
                        cb_look(s, ConnectorWatchEdit::LookAheadMinutes(value));
                    }),
            ));
            let cb_tz = on_edit.clone();
            form = form.child(field_box(
                text_input(&edits.timezone, t.regular)
                    .key("cw-timezone")
                    .role("textbox")
                    .label("Time zone")
                    .placeholder("UTC".to_owned(), p.text2)
                    .color(p.text)
                    .disabled(frozen)
                    .on_edit(move |s: &mut S| &mut access(s).timezone)
                    .on_input_change(move |s: &mut S, _tx| {
                        let value = access(s).timezone.text.clone();
                        cb_tz(s, ConnectorWatchEdit::Timezone(value));
                    }),
            ));
        } else {
            form = form.child(
                text("The first successful Mail check records a baseline without waking the Bot.")
                    .font(t.small)
                    .color(p.text2),
            );
            let cb_sender = on_edit.clone();
            form = form.child(field_box(
                text_input(&edits.sender, t.regular)
                    .key("cw-sender")
                    .role("textbox")
                    .label("Sender filter")
                    .placeholder("Sender contains (optional)".to_owned(), p.text2)
                    .color(p.text)
                    .disabled(frozen)
                    .on_edit(move |s: &mut S| &mut access(s).sender)
                    .on_input_change(move |s: &mut S, _tx| {
                        let value = access(s).sender.text.clone();
                        cb_sender(s, ConnectorWatchEdit::Sender(value));
                    }),
            ));
            let cb_subject = on_edit.clone();
            form = form.child(field_box(
                text_input(&edits.subject, t.regular)
                    .key("cw-subject")
                    .role("textbox")
                    .label("Subject filter")
                    .placeholder("Subject contains (optional)".to_owned(), p.text2)
                    .color(p.text)
                    .disabled(frozen)
                    .on_edit(move |s: &mut S| &mut access(s).subject)
                    .on_input_change(move |s: &mut S, _tx| {
                        let value = access(s).subject.text.clone();
                        cb_subject(s, ConnectorWatchEdit::Subject(value));
                    }),
            ));
            let next_unread = !draft.unread_only;
            let cb_unread = on_edit.clone();
            form = form.child(el().key("cw-unread-row").child(switch(
                "cw-unread",
                "Unread messages only",
                draft.unread_only,
                move |s: &mut S| cb_unread(s, ConnectorWatchEdit::SetUnreadOnly(next_unread)),
                p,
            )));
        }

        form = form.child(text("Check every".to_owned()).font(t.small).color(p.text2));
        let mut intervals = row().key("cw-intervals").w_full().min_w(0.0).flex_wrap().gap(4.0);
        for minutes in [15u32, 30, 60] {
            let selected = draft.every_minutes == minutes;
            let cb = on_edit.clone();
            intervals = intervals.child(
                Button::<S>::new(format!("cw-interval-{minutes}"), format!("{minutes} minutes"))
                    .size(Size::Small)
                    .variant(if selected { Variant::Accent } else { Variant::Transparent })
                    .disabled(frozen)
                    .on_press(move |s: &mut S, _tx| cb(s, ConnectorWatchEdit::SetInterval(minutes)))
                    .build(p, t),
            );
        }
        form = form.child(intervals);

        if let Some(cal_tpl) = state.templates.iter().find(|tpl| tpl.kind == "calendar" && !tpl.available) {
            form = form.child(
                text(
                    cal_tpl
                        .unavailable_reason
                        .as_deref()
                        .unwrap_or("Calendar watches are not available yet.")
                        .to_owned(),
                )
                .font(t.small)
                .color(p.text3),
            );
        }

        if let Some(conflict) = &draft.conflict_watch {
            form = form.child(watch_conflict_panel(conflict, frozen, &on_action, p, t));
        }

        if let Some(meta) = &state.preview_meta {
            form = form
                .child(el().key("cw-preview-meta").child(text(meta.description()).font(t.small).color(p.text2).wrap()));
        }
        for line in &state.preview {
            form = form.child(text(line.clone()).font(t.small).color(p.text2));
        }
        root = root.child(form);
    } else if state.preview_meta.is_some() || !state.preview.is_empty() {
        let mut preview =
            col().key("cw-preview").gap(4.0).child(text("Test check result").font(t.small_strong).color(p.text));
        if let Some(meta) = &state.preview_meta {
            preview = preview
                .child(el().key("cw-preview-meta").child(text(meta.description()).font(t.small).color(p.text2).wrap()));
        }
        for line in &state.preview {
            preview = preview.child(text(line.clone()).font(t.small).color(p.text2));
        }
        root = root.child(preview);
    }

    if state.confirm_remove_id.is_some() {
        let cb_ok = on_action.clone();
        let cb_cancel = on_action;
        root = root.child(
            row()
                .key("cw-confirm-remove")
                .role("alertdialog")
                .gap(8.0)
                .child(
                    Button::new("cw-rm-cancel", "Cancel")
                        .size(Size::Small)
                        .variant(Variant::Transparent)
                        .on_press(move |s: &mut S, _tx| cb_cancel(s, ConnectorWatchAction::CancelRemove))
                        .build(p, t),
                )
                .child(
                    Button::new("cw-rm-confirm", "Remove watch")
                        .size(Size::Small)
                        .variant(Variant::Destructive)
                        .on_press(move |s: &mut S, _tx| cb_ok(s, ConnectorWatchAction::ConfirmRemove))
                        .build(p, t),
                ),
        );
    }

    root
}
