//! `AppControlsService` (`main/services/app-controls-core.ts`): what an in-chat settings card shows,
//! and one change at a time from a card, from the agent or from a paired device. A change is written
//! down before it runs, so an interrupted one is never run again by itself.

use std::collections::{BTreeSet, HashSet};
use std::sync::{Mutex, PoisonError};

use aiden_composer_core::text::bounded_unicode_prefix;
use aiden_json::{Object, Value, json};

use crate::app_controls::{
    AppControlOperation, ControlKind, app_control_policy, app_control_revision, app_control_value, control_kind,
    parse_app_control_operation, turns_a_capability_on,
};

/// The rows phones know (Remote `chat-ui-panels-v1`).
const REMOTE_APP_CONTROL_IDS: [&str; 7] = [
    "appearance.mode",
    "appearance.chatWidth",
    "appearance.reduceMotion",
    "memory.enabled",
    "memory.workspace",
    "webSearch.enabled",
    "skills.enabled",
];

const TARGET_GONE: &str = "Control target is no longer available.";
const OPERATION_LIFETIME_MS: i64 = 30 * 24 * 60 * 60 * 1_000;
const MAX_OPERATIONS: usize = 500;

/// A control's id, label and description.
type Control = (&'static str, &'static str, &'static str);

/// A topic's title and controls, in card order.
fn group(topic: &str) -> Option<(&'static str, &'static [Control])> {
    Some(match topic {
        "appearance" => (
            "Appearance",
            &[
                ("appearance.mode", "Color mode", "Light, dark, or match the system."),
                ("appearance.theme", "Color theme", "Theme preset for light and dark, or customize colors below."),
                ("appearance.chatWidth", "Chat width", "Width of conversations in Aiden Agent on your computer."),
                ("appearance.reduceMotion", "Reduce motion", "Prefer less motion in Aiden Agent on your computer."),
                ("appearance.uiFontSize", "UI font size", "Base interface font size in pixels (12–18)."),
                ("appearance.codeFontSize", "Code font size", "Monospace code font size in pixels (10–18)."),
                ("appearance.light.accent", "Light accent", "Custom accent hex color for Light mode."),
                ("appearance.light.background", "Light background", "Custom background hex color for Light mode."),
                ("appearance.light.foreground", "Light foreground", "Custom text hex color for Light mode."),
                ("appearance.dark.accent", "Dark accent", "Custom accent hex color for Dark mode."),
                ("appearance.dark.background", "Dark background", "Custom background hex color for Dark mode."),
                ("appearance.dark.foreground", "Dark foreground", "Custom text hex color for Dark mode."),
            ],
        ),
        "appearance-details" => (
            "Appearance Details",
            &[
                ("appearance.light.uiFont", "Light UI font", "Interface font family in Light mode."),
                ("appearance.dark.uiFont", "Dark UI font", "Interface font family in Dark mode."),
                ("appearance.light.codeFont", "Light code font", "Code font family in Light mode."),
                ("appearance.dark.codeFont", "Dark code font", "Code font family in Dark mode."),
                ("appearance.light.contrast", "Light contrast", "Surface contrast in Light mode (0–100)."),
                ("appearance.dark.contrast", "Dark contrast", "Surface contrast in Dark mode (0–100)."),
                (
                    "appearance.light.translucentSidebar",
                    "Light translucent sidebar",
                    "Use macOS sidebar vibrancy in Light mode.",
                ),
                (
                    "appearance.dark.translucentSidebar",
                    "Dark translucent sidebar",
                    "Use macOS sidebar vibrancy in Dark mode.",
                ),
                ("appearance.dockIcon", "Dock icon", "App icon style in the macOS Dock."),
                ("appearance.diffMarkers", "Diff markers", "Show code diff changes with color or symbols."),
                ("appearance.inlineVisuals", "Inline visuals", "When Aiden draws inline visuals in chat."),
                ("appearance.workDetails", "Work details", "How much tool and thinking detail to display."),
                (
                    "appearance.workDetailsCollapseTiming",
                    "Collapse work details",
                    "When completed work details collapse.",
                ),
                (
                    "appearance.workspacePathFormat",
                    "Workspace path format",
                    "Which part of long workspace paths to keep visible.",
                ),
                (
                    "appearance.busySendBehavior",
                    "Send while busy",
                    "Queue or steer when sending while Aiden is replying.",
                ),
                ("appearance.pointerCursors", "Pointer cursors", "Use hand pointer on interactive controls."),
                ("appearance.fontSmoothing", "Font smoothing", "Use antialiased font smoothing."),
                ("appearance.showWorkspacePaths", "Show workspace paths", "Show folder paths in sidebar."),
                (
                    "appearance.autoHideComposerContext",
                    "Auto-hide composer context",
                    "Hide composer context chips when not active.",
                ),
                (
                    "appearance.showComposerContextUsage",
                    "Show context usage",
                    "Show token context usage in the composer.",
                ),
            ],
        ),
        "memory" => (
            "Memory",
            &[
                ("memory.enabled", "Memory", "Use saved memory. Turning this off does not delete facts."),
                ("memory.workspace", "Workspace memory", "Memory for this workspace; the global gate also applies."),
            ],
        ),
        "web-search" => (
            "Web Search",
            &[(
                "webSearch.enabled",
                "Web Search",
                "Allow configured web searches. This switch makes no network request.",
            )],
        ),
        "skills" => {
            ("Skills", &[("skills.enabled", "Skills", "Allow skill discovery and use, including built-in skills.")])
        }
        "models" => (
            "Models",
            &[(
                "models.newChat",
                "Model for new chats",
                "Used when you start a chat. Chats with messages keep their own model.",
            )],
        ),
        _ => return None,
    })
}

/// One choice of a select.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControlOption {
    pub value: String,
    pub label: String,
}

impl ControlOption {
    fn new(value: impl Into<String>, label: impl Into<String>) -> Self {
        Self { value: value.into(), label: label.into() }
    }
}

/// The models a new chat may use, as `provider::model`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NewChatModels {
    /// What a card offers: pinned and recent models first, at most 20.
    pub options: Vec<ControlOption>,
    /// Every value the agent may choose.
    pub selectable: BTreeSet<String>,
}

/// A provider as [`new_chat_model_choices`] reads it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ModelProvider {
    pub id: String,
    pub label: String,
    /// Each model with its metadata type (`image`, `embedding`, …).
    pub models: Vec<(String, Option<String>)>,
    pub has_key: bool,
    pub needs_key: bool,
}

/// `newChatModelChoices`: the visible chat models of every provider that is ready to answer.
#[must_use]
pub fn new_chat_model_choices(providers: &[ModelProvider], settings: &Object) -> NewChatModels {
    let hidden = settings.get("hiddenModelsByProvider");
    let mut ready: Vec<ControlOption> = Vec::new();
    for provider in providers.iter().filter(|provider| provider.has_key || !provider.needs_key) {
        for (model, metadata_type) in &provider.models {
            if aiden_shared::model_visibility::is_model_hidden(hidden, &provider.id, model)
                || aiden_provider_prefs::helpers::is_non_chat_model(model, metadata_type.as_deref(), None)
            {
                continue;
            }
            ready
                .push(ControlOption::new(format!("{}::{model}", provider.id), format!("{} · {model}", provider.label)));
        }
    }
    let listed =
        |key: &str| settings.get(key).and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str);
    let mut offered = HashSet::new();
    let options = listed("pinnedModels")
        .chain(listed("recentModels"))
        .filter_map(|value| ready.iter().find(|option| option.value == value))
        .chain(&ready)
        .filter(|option| offered.insert(option.value.as_str()))
        .take(20)
        .cloned()
        .collect();
    NewChatModels { options, selectable: ready.into_iter().map(|option| option.value).collect() }
}

/// `AppControlState`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AppControlState {
    pub settings: Object,
    /// The chat's workspace: `id`, `name` and `memoryEnabled`.
    pub workspace: Option<Object>,
    /// Set by a host that owns a model for new chats; the row is hidden otherwise.
    pub new_chat_models: Option<NewChatModels>,
    /// The computer has a Dock whose icon the app can change; the row is hidden otherwise.
    pub dock_icon: bool,
}

impl AppControlState {
    /// `appControlValue`.
    #[must_use]
    pub fn value(&self, control: &str) -> Value {
        app_control_value(&self.settings, self.workspace.as_ref(), control)
    }

    /// `appControlRevision`.
    #[must_use]
    pub fn revision(&self, control: &str) -> String {
        app_control_revision(&self.settings, self.workspace.as_ref(), control)
    }

    fn scope(&self, control: &str, target: &str) -> String {
        let name = self.workspace.as_ref().and_then(|workspace| workspace.get("name")).and_then(Value::as_str);
        match name {
            Some(name) if control == "memory.workspace" => {
                format!("Workspace — {}", bounded_unicode_prefix(name, 220))
            }
            _ => target.to_owned(),
        }
    }

    fn options(&self, control: &str) -> Option<Vec<ControlOption>> {
        let named = |options: &[(&str, &str)]| {
            Some(options.iter().map(|(value, label)| ControlOption::new(*value, *label)).collect())
        };
        let pixels = |sizes: std::ops::RangeInclusive<u32>| {
            Some(sizes.map(|size| ControlOption::new(size.to_string(), format!("{size}px"))).collect())
        };
        match control {
            "appearance.mode" => named(&[("system", "System"), ("light", "Light"), ("dark", "Dark")]),
            "appearance.chatWidth" => {
                named(&[("narrow", "Narrow"), ("default", "Default"), ("wide", "Wide"), ("full", "Full")])
            }
            "appearance.reduceMotion" => named(&[("system", "System"), ("on", "On"), ("off", "Off")]),
            "appearance.uiFontSize" => pixels(12..=18),
            "appearance.codeFontSize" => pixels(10..=18),
            "appearance.light.uiFont" | "appearance.dark.uiFont" => {
                named(&[("system", "System"), ("rounded", "Rounded"), ("humanist", "Humanist")])
            }
            "appearance.light.codeFont" | "appearance.dark.codeFont" => {
                named(&[("sf-mono", "SF Mono"), ("menlo", "Menlo"), ("monaco", "Monaco")])
            }
            "appearance.light.contrast" | "appearance.dark.contrast" => {
                let percent = |value: &str| ControlOption::new(value, format!("{value}%"));
                let mut options: Vec<ControlOption> = ["0", "25", "45", "60", "75", "100"].map(percent).into();
                if let Some(current) = self.value(control).as_str()
                    && !options.iter().any(|option| option.value == current)
                {
                    options.insert(0, percent(current));
                }
                Some(options)
            }
            "appearance.dockIcon" => named(&[("aiden", "Aiden"), ("monochrome", "Monochrome")]),
            "appearance.diffMarkers" => named(&[("color", "Color"), ("symbols", "Symbols")]),
            "appearance.inlineVisuals" => {
                named(&[("automatic", "Automatic"), ("on_request", "On request"), ("off", "Off")])
            }
            "appearance.workDetails" => named(&[
                ("compact", "Compact"),
                ("standard", "Standard"),
                ("detailed", "Detailed"),
                ("verbose", "Verbose"),
            ]),
            "appearance.workDetailsCollapseTiming" => {
                named(&[("completion", "On completion"), ("next-input", "On next message")])
            }
            "appearance.workspacePathFormat" => named(&[("middle", "Middle"), ("end", "End"), ("start", "Start")]),
            "appearance.busySendBehavior" => named(&[("queue", "Queue"), ("steer", "Steer")]),
            "appearance.theme" => {
                let mut options: Vec<ControlOption> = aiden_theme::PRESETS
                    .iter()
                    .map(|preset| ControlOption::new(preset.id.as_str(), preset.label))
                    .collect();
                // Shown as the current value, but a card cannot choose it.
                if self.value(control).as_str() == Some("custom") {
                    options.push(ControlOption::new("custom", "Custom"));
                }
                Some(options)
            }
            "models.newChat" => {
                let mut options =
                    self.new_chat_models.as_ref().map(|models| models.options.clone()).unwrap_or_default();
                let current = self.value(control);
                if let Some(current) = current.as_str().filter(|current| !current.is_empty())
                    && !options.iter().any(|option| option.value == current)
                {
                    options.insert(0, ControlOption::new(current, current.replacen("::", " · ", 1)));
                }
                Some(options)
            }
            _ => None,
        }
    }
}

/// `AppControlContext`: who asks, and from where.
#[derive(Clone, Copy)]
pub struct AppControlContext<'a> {
    pub actor: &'a str,
    pub workspace_id: Option<&'a str>,
    /// `This Mac`.
    pub target: &'a str,
    /// The person clicked. Never taken from a model's arguments.
    pub human_gesture: bool,
    pub allowed_controls: Option<&'a [&'a str]>,
    pub remote: bool,
    /// Whether the asking chat or device may still act.
    pub is_current: &'a dyn Fn() -> bool,
    /// Checked again right before the change runs.
    pub authorize: Option<&'a dyn Fn() -> Result<(), String>>,
}

impl AppControlContext<'_> {
    fn check(&self) -> Result<(), String> {
        self.authorize.map_or(Ok(()), |authorize| authorize())?;
        self.require_current()
    }

    fn require_current(&self) -> Result<(), String> {
        if (self.is_current)() { Ok(()) } else { Err(TARGET_GONE.to_owned()) }
    }

    fn allows(&self, control: &str) -> bool {
        self.allowed_controls.is_none_or(|allowed| allowed.contains(&control))
    }
}

/// `AppControlRow`.
#[derive(Debug, Clone, PartialEq)]
pub struct AppControlRow {
    pub id: &'static str,
    pub label: &'static str,
    pub description: &'static str,
    pub scope: String,
    pub value: Value,
    pub revision: String,
    /// The value is a `#rrggbb` color to pick.
    pub color: bool,
    pub options: Option<Vec<ControlOption>>,
    pub disabled_reason: Option<&'static str>,
}

/// `AppControlSnapshot`.
#[derive(Debug, Clone, PartialEq)]
pub struct AppControlSnapshot {
    pub title: &'static str,
    pub target: String,
    pub policy: &'static str,
    pub rows: Vec<AppControlRow>,
}

impl AppControlSnapshot {
    /// The tool result, in TS key order.
    #[must_use]
    pub fn to_object(&self) -> Object {
        let rows = self.rows.iter().map(|row| {
            let mut out = Object::new();
            out.insert("id", row.id.into());
            out.insert("label", row.label.into());
            out.insert("description", row.description.into());
            out.insert("scope", row.scope.as_str().into());
            out.insert("value", row.value.clone());
            out.insert("revision", row.revision.as_str().into());
            if let Some(options) = &row.options {
                let options =
                    options.iter().map(|o| json!({ "value": o.value.as_str(), "label": o.label.as_str() })).collect();
                out.insert("options", Value::Array(options));
            }
            if row.color {
                out.insert("kind", "color".into());
            }
            if let Some(reason) = row.disabled_reason {
                out.insert("disabledReason", reason.into());
            }
            Value::Object(out)
        });
        let mut out = Object::new();
        out.insert("version", 1.into());
        out.insert("title", self.title.into());
        out.insert("target", self.target.as_str().into());
        out.insert("policy", self.policy.into());
        out.insert("rows", Value::Array(rows.collect()));
        out
    }
}

/// How a change ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReceiptStatus {
    Applied,
    AlreadySet,
    /// It may or may not have run; it is not run again.
    OutcomeUnknown,
}

impl ReceiptStatus {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Applied => "applied",
            Self::AlreadySet => "already_set",
            Self::OutcomeUnknown => "outcome_unknown",
        }
    }
}

/// `AppControlReceipt`.
#[derive(Debug, Clone, PartialEq)]
pub struct AppControlReceipt {
    pub status: ReceiptStatus,
    pub operation_id: String,
    pub control: String,
    pub value: Value,
    pub scope: String,
    /// `now`, `next_turn` or `after_preview`.
    pub effective: String,
    pub warning: Option<String>,
}

impl AppControlReceipt {
    #[must_use]
    pub fn to_value(&self) -> Value {
        let mut out = Object::new();
        out.insert("status", self.status.as_str().into());
        out.insert("operationId", self.operation_id.as_str().into());
        out.insert("control", self.control.as_str().into());
        out.insert("value", self.value.clone());
        out.insert("scope", self.scope.as_str().into());
        out.insert("effective", self.effective.as_str().into());
        if let Some(warning) = &self.warning {
            out.insert("warning", warning.as_str().into());
        }
        Value::Object(out)
    }

    fn parse(value: &Value) -> Option<Self> {
        let text = |key: &str| value.get(key).and_then(Value::as_str).map(str::to_owned);
        Some(Self {
            status: match value.get("status")?.as_str()? {
                "applied" => ReceiptStatus::Applied,
                "already_set" => ReceiptStatus::AlreadySet,
                "outcome_unknown" => ReceiptStatus::OutcomeUnknown,
                _ => return None,
            },
            operation_id: text("operationId")?,
            control: text("control")?,
            value: value.get("value")?.clone(),
            scope: text("scope").unwrap_or_default(),
            effective: text("effective").unwrap_or_default(),
            warning: text("warning"),
        })
    }
}

/// `StoredAppOperation`.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredAppOperation {
    pub key: String,
    pub operation: AppControlOperation,
    pub receipt: AppControlReceipt,
    pub created_at: i64,
}

/// The ledger's JSON (`app-control-operations.json`).
#[must_use]
pub fn operations_to_value(operations: &[StoredAppOperation]) -> Value {
    let stored = |item: &StoredAppOperation| {
        json!({
            "key": item.key.as_str(),
            "operation": {
                "control": item.operation.control.as_str(),
                "value": item.operation.value.clone(),
                "expectedRevision": item.operation.expected_revision.as_str(),
                "operationId": item.operation.operation_id.as_str(),
            },
            "receipt": item.receipt.to_value(),
            "createdAt": item.created_at,
        })
    };
    Value::Array(operations.iter().map(stored).collect())
}

/// `validLedger`: the stored operations, or `None` when any entry is not one.
#[must_use]
pub fn parse_operations(value: &Value) -> Option<Vec<StoredAppOperation>> {
    let items = value.as_array().filter(|items| items.len() <= MAX_OPERATIONS)?;
    let mut keys = HashSet::new();
    items
        .iter()
        .map(|item| {
            let key = item.get("key")?.as_str().filter(|key| key.len() <= 400 && keys.insert((*key).to_owned()))?;
            let operation = parse_app_control_operation(item.get("operation")?).ok()?;
            let receipt = AppControlReceipt::parse(item.get("receipt")?)?;
            let created_at = item.get("createdAt")?.as_f64().filter(|at| at.fract() == 0.0 && at.abs() < 9e15)?;
            let same = receipt.operation_id == operation.operation_id
                && receipt.control == operation.control
                && receipt.value == operation.value;
            same.then(|| StoredAppOperation { key: key.to_owned(), operation, receipt, created_at: created_at as i64 })
        })
        .collect()
}

/// When a change shows, if not as usual (`commit`'s answer).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitNote {
    pub effective: String,
    pub warning: Option<String>,
}

/// `AppControlDependencies`.
pub trait AppControlHost {
    /// The state a change is checked against.
    ///
    /// # Errors
    /// The store's error.
    fn read(&self, workspace_id: Option<&str>) -> Result<AppControlState, String>;
    /// Saves one change, checking its revision and owner again inside the transaction.
    ///
    /// # Errors
    /// The change was refused, or may not have been saved.
    fn commit(
        &self,
        operation: &AppControlOperation,
        context: &AppControlContext<'_>,
    ) -> Result<Option<CommitNote>, String>;
    /// # Errors
    /// The store's error.
    fn load_operations(&self) -> Result<Vec<StoredAppOperation>, String>;
    /// # Errors
    /// The store's error.
    fn save_operations(&self, operations: &[StoredAppOperation]) -> Result<(), String>;
    /// Cards that are open should read again.
    fn changed(&self);
    /// Refuses a change that cannot take effect cleanly right now, before it is written down, so the
    /// same one can be tried again.
    ///
    /// # Errors
    /// Why not now.
    fn admit(&self, _operation: &AppControlOperation) -> Result<(), String> {
        Ok(())
    }
    /// Milliseconds since 1970.
    fn now(&self) -> i64;
}

/// The service. Changes run one after another.
#[derive(Debug)]
pub struct AppControlsService<H> {
    host: H,
    changing: Mutex<()>,
}

impl<H: AppControlHost> AppControlsService<H> {
    #[must_use]
    pub fn new(host: H) -> Self {
        Self { host, changing: Mutex::new(()) }
    }

    /// What the service reads and writes through.
    pub const fn host(&self) -> &H {
        &self.host
    }

    /// `snapshot`: what a card for `topic` shows.
    ///
    /// # Errors
    /// The topic is unknown, the asker may no longer act, or the state could not be read.
    pub fn snapshot(&self, topic: &str, context: &AppControlContext<'_>) -> Result<AppControlSnapshot, String> {
        let (title, controls) = group(topic).ok_or("Unknown settings topic.")?;
        context.check()?;
        let state = self.host.read(context.workspace_id)?;
        context.require_current()?;
        let policy = app_control_policy(&state.settings);
        let shown = |id: &str| match id {
            _ if context.remote && !REMOTE_APP_CONTROL_IDS.contains(&id) => false,
            "memory.workspace" => state.workspace.is_some(),
            "models.newChat" => state.new_chat_models.is_some(),
            "appearance.dockIcon" => state.dock_icon,
            _ => true,
        };
        let rows = controls
            .iter()
            .filter(|(id, ..)| shown(id))
            .map(|(id, label, description)| AppControlRow {
                id,
                label,
                description,
                scope: state.scope(id, context.target),
                value: state.value(id),
                revision: state.revision(id),
                color: control_kind(id) == Some(ControlKind::Color),
                options: state.options(id),
                disabled_reason: if policy == "disabled" {
                    Some("App controls are disabled in Settings.")
                } else if context.allows(id) {
                    None
                } else {
                    Some("This device is not allowed to change this control.")
                },
            })
            .collect();
        Ok(AppControlSnapshot { title, target: context.target.to_owned(), policy, rows })
    }

    /// `apply`: runs one change, or returns what the same operation did before.
    ///
    /// # Errors
    /// Why the change was refused, or that it may not have been saved.
    pub fn apply(&self, input: &Value, context: &AppControlContext<'_>) -> Result<AppControlReceipt, String> {
        let operation = parse_app_control_operation(input)?;
        let _one_at_a_time = self.changing.lock().unwrap_or_else(PoisonError::into_inner);
        context.check()?;
        let state = self.host.read(context.workspace_id)?;
        authorize_operation(&state, &operation, context)?;

        let key = format!("{}:{}:{}", context.actor, context.workspace_id.unwrap_or("host"), operation.operation_id);
        let now = self.host.now();
        let mut operations = self.host.load_operations()?;
        operations.retain(|item| {
            item.receipt.status == ReceiptStatus::OutcomeUnknown || item.created_at > now - OPERATION_LIFETIME_MS
        });
        if let Some(existing) = operations.iter().find(|item| item.key == key) {
            if existing.operation != operation {
                return Err("Operation ID was already used for another change.".to_owned());
            }
            return Ok(existing.receipt.clone());
        }
        if operation.expected_revision != state.revision(&operation.control) {
            return Err("Settings changed. Refresh this control before trying again.".to_owned());
        }
        self.host.admit(&operation)?;
        // A look the theme refuses (text nobody could read) is refused here, not in `commit`: once it
        // is written down, a refused change counts as an unknown outcome for good.
        if operation.control.starts_with("appearance.") {
            crate::appearance::check_appearance_control(&state.settings, &operation.control, &operation.value)?;
        }
        context.require_current()?;
        if operations.len() >= MAX_OPERATIONS {
            return Err("Control operation history is full. Completed operations expire after 30 days.".to_owned());
        }

        let immediate = operation.control.starts_with("appearance.") || operation.control == "models.newChat";
        let mut receipt = AppControlReceipt {
            status: ReceiptStatus::OutcomeUnknown,
            operation_id: operation.operation_id.clone(),
            control: operation.control.clone(),
            value: operation.value.clone(),
            scope: state.scope(&operation.control, context.target),
            effective: if immediate { "now" } else { "next_turn" }.to_owned(),
            warning: None,
        };
        // Written down before anything happens: a crash leaves "unknown", never a second run.
        operations.push(StoredAppOperation {
            key,
            operation: operation.clone(),
            receipt: receipt.clone(),
            created_at: now,
        });
        self.host.save_operations(&operations)?;
        if !(context.is_current)() {
            return Ok(receipt);
        }
        if state.value(&operation.control) == operation.value {
            receipt.status = ReceiptStatus::AlreadySet;
        } else {
            context.authorize.map_or(Ok(()), |authorize| authorize())?;
            if !(context.is_current)() {
                return Ok(receipt);
            }
            if let Some(note) = self.host.commit(&operation, context)? {
                receipt.effective = note.effective;
                receipt.warning = note.warning;
            }
            if self.host.read(context.workspace_id)?.value(&operation.control) != operation.value {
                return Err("Preference could not be verified. Refresh its current value.".to_owned());
            }
            receipt.status = ReceiptStatus::Applied;
        }
        if let Some(stored) = operations.last_mut() {
            stored.receipt = receipt.clone();
        }
        self.host.save_operations(&operations)?;
        self.host.changed();
        Ok(receipt)
    }
}

/// Who may change what: the policy, the paired device's consent, and what only a click can do.
///
/// # Errors
/// What the asker hears.
pub fn authorize_operation(
    state: &AppControlState,
    operation: &AppControlOperation,
    context: &AppControlContext<'_>,
) -> Result<(), String> {
    let control = operation.control.as_str();
    let policy = app_control_policy(&state.settings);
    let refusal = if control == "appearance.dockIcon" && !state.dock_icon {
        "Dock icon preference is only available on macOS."
    } else if context.remote && state.settings.get("remoteAppControlsEnabled") != Some(&Value::Bool(true)) {
        "Chat controls from paired devices are disabled in Settings."
    } else if policy == "disabled" || !context.allows(control) {
        "This control is not authorized."
    } else if !context.human_gesture
        && (policy == "ask" || turns_a_capability_on(control, &operation.value) || control == "memory.workspace")
    {
        "Show this control for an explicit foreground confirmation."
    } else if control == "memory.workspace" && state.workspace.is_none() {
        "Select an existing workspace first."
    } else if control == "models.newChat"
        && !operation
            .value
            .as_str()
            .is_some_and(|value| state.new_chat_models.as_ref().is_some_and(|models| models.selectable.contains(value)))
    {
        "That model is not available for new chats. Check Settings → Providers."
    } else {
        return Ok(());
    };
    Err(refusal.to_owned())
}
