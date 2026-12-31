//! Chat tasks that run when a connected app has news (`main/services/scheduled-task-connector-trigger.ts`):
//! a local Mail mailbox through iMCP on a Mac, or a Composio calendar.
//!
//! Authority comes from two places only. **Find sources** is a foreground step the person takes in
//! the task editor: it lists sources through connections that are already open and hands back opaque
//! choices. Saving the task swaps the chosen one for its exact binding (the connector's connection,
//! tools and account, plus a fingerprint of the connector's configuration), which stays in main. A
//! background check then reads through an open connection only, and refuses when the connector or
//! its access no longer matches that binding. It never connects, signs in or reconnects anything.

use std::collections::HashMap;
use std::sync::Mutex;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::tool::{ToolMcpServerDetails, scheduled_mcp_server_binding_for};
use crate::trigger::{
    ConnectorWatchCondition, ScheduledTaskConnectorSourceLabels, ScheduledTaskTrigger, ScheduledTaskWatchSource,
};

/// How long a Find sources choice can be saved (`CHOICE_LIFETIME_MS`).
pub const CHOICE_LIFETIME_MS: u64 = 15 * 60_000;
/// The most sources Find sources offers (`BOT_CONNECTOR_WATCH_LIMITS.sources`).
pub const CONNECTOR_SOURCES_LIMIT: usize = 500;
/// The most unavailable reasons Find sources shows (`slice(0, 16)`).
pub const CONNECTOR_UNAVAILABLE_LIMIT: usize = 16;
/// The bound on one connector error (`BOT_CONNECTOR_WATCH_LIMITS.errorChars`).
pub const CONNECTOR_ERROR_CHARS: usize = 200;
/// The label bound (`BOT_CONNECTOR_WATCH_LIMITS.labelChars`).
pub const CONNECTOR_LABEL_CHARS: usize = 500;
/// What one connector check hands the run (`boundedConnectorText(..., 3_900)`).
pub const CONNECTOR_PAYLOAD_CHARS: usize = 3_900;
/// The most changed items one check names (`changes.slice(0, 8)`).
pub const CONNECTOR_PREVIEW_ITEMS: usize = 8;
/// One background read's bound (`READ_TIMEOUT_MS`).
pub const READ_TIMEOUT_MS: u64 = 15_000;
/// What a read that failed outside the connector layer shows (it may carry raw provider text).
pub const CONNECTOR_READ_FAILED: &str =
    "The connected app couldn't be read. Check it in Settings → Skills & Connectors → Connectors.";

/// A task's saved source is invalid (`TaskConnectorChoiceError`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskConnectorChoiceError(pub String);

impl std::fmt::Display for TaskConnectorChoiceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for TaskConnectorChoiceError {}

/// One tool of a connector's exact authority (`BotRuntimeMcpToolAuthority`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectorWatchToolAuthority {
    pub name: String,
    pub tool_id: String,
    pub effect: String,
    pub input_schema_fingerprint: String,
    pub output_schema_fingerprint: String,
    pub effect_fingerprint: String,
    pub exact_fingerprint: String,
}

/// The connector connection a binding was found through (`BotRuntimeConnectionAuthority`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectorWatchConnection {
    pub source_id: String,
    pub connection_fingerprint: String,
    pub toolset_fingerprint: String,
    pub exact_fingerprint: String,
    /// The connection's tools, each with its exact authority (`BotRuntimeMcpToolAuthority[]`).
    pub tools: Vec<ConnectorWatchToolAuthority>,
}

/// A connected-app source's exact binding (`BotConnectorWatchBinding`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectorWatchBinding {
    /// `imcp-mail-v1` or `composio-calendar-v1`.
    pub adapter: String,
    pub server_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mailbox: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub calendar_id: Option<String>,
    pub connection: ConnectorWatchConnection,
    pub tools: Vec<ConnectorWatchToolAuthority>,
    pub labels: ScheduledTaskConnectorSourceLabels,
    /// A Composio calendar binding's schema contract (`ComposioCalendarContract`), kept as written
    /// so a book TS saved round-trips unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contract: Option<serde_json::Value>,
}

/// Whether a binding is the kind a condition watches (`connectorBindingMatchesCondition`).
pub fn connector_binding_matches_condition(
    binding: &ConnectorWatchBinding,
    condition: &ConnectorWatchCondition,
) -> bool {
    match binding.adapter.as_str() {
        "imcp-mail-v1" => matches!(condition, ConnectorWatchCondition::Email { .. }),
        "composio-calendar-v1" => matches!(condition, ConnectorWatchCondition::Calendar { .. }),
        _ => false,
    }
}

/// A task's exact source: the binding Find sources made, and the connector's configuration then.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskConnectorSource {
    pub binding: ConnectorWatchBinding,
    /// `scheduledMcpServerBinding(server).fingerprint` when the source was found.
    pub server_fingerprint: String,
}

/// One item a connector read compares (`ConnectorWatchItem`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectorWatchItem {
    pub id: String,
    pub title: String,
    pub signature: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub starts_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cancelled: Option<bool>,
}

/// What a Mail watch compares with (`ConnectorWatchBaseline`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectorWatchBaseline {
    pub kind: String,
    pub items: Vec<ConnectorWatchItem>,
}

/// What a calendar watch compares with (`ComposioCalendarBaseline`). Its reader in
/// `aiden-bot-routine-events` checks the items; here they stay as they were written.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CalendarWatchBaseline {
    pub version: u32,
    pub account_id: String,
    pub calendar_id: String,
    pub items: Vec<serde_json::Value>,
}

/// A task's saved comparison state (`BotConnectorWatchBaseline`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum TaskConnectorBaseline {
    Calendar(CalendarWatchBaseline),
    Mail(ConnectorWatchBaseline),
}

impl TaskConnectorBaseline {
    /// The part of `parseConnectorBaseline` that needs no calendar reader.
    pub fn parse(value: &serde_json::Value) -> Option<Self> {
        serde_json::from_value(value.clone()).ok().filter(|baseline| match baseline {
            Self::Calendar(calendar) => calendar.version == 1,
            Self::Mail(_) => true,
        })
    }
}

/// One change a connector read found (`ConnectorWatchChange`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectorWatchChange {
    /// `entered`, `updated` or `cancelled`.
    pub kind: String,
    pub item: ConnectorWatchItem,
}

/// What one background read returned (`TaskConnectorRead`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectorRead {
    pub items: Vec<ConnectorWatchItem>,
    pub baseline: TaskConnectorBaseline,
    pub changes: Vec<ConnectorWatchChange>,
}

/// The bounded semantic part of a connector check (`BotWatchCheck.connector`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectorCheckResult {
    pub baseline: TaskConnectorBaseline,
    pub item_count: usize,
    pub change_count: usize,
    pub payload: String,
}

/// One connector check's outcome, the shape the watch runtime consumes (`BotWatchCheck`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConnectorCheckOutcome {
    pub ok: bool,
    pub error: Option<String>,
    /// One check turned the trigger off at once (the connector was removed).
    pub pause: bool,
    /// The check stopped without a result (`skipped`).
    pub skipped: bool,
    pub bytes: Option<Vec<u8>>,
    pub connector: Option<ConnectorCheckResult>,
}

impl ConnectorCheckOutcome {
    /// A failed check.
    pub fn failed(error: impl Into<String>) -> Self {
        Self { error: Some(error.into()), ..Self::default() }
    }
}

/// Where a read goes wrong in the connector layer (`BotConnectorWatchError`): its message is safe
/// to show; anything else may carry raw provider text and is replaced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotConnectorWatchError(pub String);

impl std::fmt::Display for BotConnectorWatchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for BotConnectorWatchError {}

/// What Find sources listed through the open connections.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConnectorDiscovery {
    pub bindings: Vec<ConnectorWatchBinding>,
    pub unavailable_reasons: Vec<String>,
}

/// A source Find sources offers (`BotConnectorWatchSourceChoice`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectorSourceChoice {
    pub id: String,
    /// `mail_messages` or `calendar_upcoming`.
    pub template_id: String,
    pub provider_label: String,
    pub account_label: String,
    pub resource_label: String,
    pub available: bool,
}

/// Find sources' answer (`BotConnectorWatchSourceList`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConnectorSourceList {
    pub choices: Vec<ConnectorSourceChoice>,
    pub unavailable_reasons: Vec<String>,
}

/// The production ports behind Find sources and a background check (`TaskConnectorPorts`).
#[async_trait]
pub trait TaskConnectorPorts: Send + Sync {
    /// Foreground Find sources: every source the open connections offer, and why others aren't.
    async fn discover(&self) -> ConnectorDiscovery;
    /// A background read through a connection that is already open; never connects or signs in.
    async fn read(
        &self,
        task_id: &str,
        binding: &ConnectorWatchBinding,
        condition: &ConnectorWatchCondition,
        baseline: Option<&TaskConnectorBaseline>,
    ) -> Result<ConnectorRead, BotConnectorWatchError>;
    /// The connector as configured now.
    async fn server(&self, server_id: &str) -> Option<ToolMcpServerDetails>;
    fn now_ms(&self) -> u64;
}

/// `connectorTextIsWellFormed` for a Rust `String` is always true; this replaces the JS
/// unpaired-surrogate repair with the equivalent copy-then-cut, so a cut never splits a scalar.
pub fn bounded_connector_text(value: &str, maximum: usize) -> String {
    value.chars().take(maximum).collect()
}

/// `connectorSourceLabels`: trimmed labels within the label bound, with the Mail defaults.
pub fn connector_source_labels(labels: &ScheduledTaskConnectorSourceLabels) -> ScheduledTaskConnectorSourceLabels {
    let value = |raw: &str, fallback: &str| {
        let trimmed = bounded_connector_text(raw.trim(), CONNECTOR_LABEL_CHARS);
        if trimmed.is_empty() { fallback.to_owned() } else { trimmed }
    };
    ScheduledTaskConnectorSourceLabels {
        provider_label: value(&labels.provider_label, "Mail"),
        account_label: value(&labels.account_label, "Selected Mail account"),
        resource_label: value(&labels.resource_label, "Mail mailbox"),
    }
}

/// The template a binding appears under (`mail_messages` / `calendar_upcoming`).
fn template_of(binding: &ConnectorWatchBinding) -> &'static str {
    if binding.adapter == "imcp-mail-v1" { "mail_messages" } else { "calendar_upcoming" }
}

/// The largest item list a comparison accepts (`MAX_ITEMS`; the calendar ledger is larger).
const COMPARE_MAX_ITEMS: usize = 250;
/// The calendar occurrence ledger (`MAX_CALENDAR_HISTORY`).
const MAX_CALENDAR_HISTORY: usize = 2_000;
/// A calendar occurrence is kept this long after its start (`DAY`).
const DAY_MS: i64 = 86_400_000;

fn sorted(items: &[ConnectorWatchItem], maximum: usize) -> Result<Vec<ConnectorWatchItem>, BotConnectorWatchError> {
    if items.len() > maximum {
        return Err(BotConnectorWatchError("The connector result is too large or has duplicate identities.".into()));
    }
    let mut sorted = items.to_vec();
    sorted.sort_by(|a, b| a.id.cmp(&b.id));
    if sorted.windows(2).any(|pair| pair[0].id == pair[1].id) {
        return Err(BotConnectorWatchError("The connector result is too large or has duplicate identities.".into()));
    }
    Ok(sorted)
}

/// `compareImcpWatch`: Mail first establishes a baseline; Calendar remembers occurrences across
/// restarts and reports explicit cancellation only for seen items.
pub fn compare_imcp_watch(
    kind: &str,
    before: Option<&ConnectorWatchBaseline>,
    after: &[ConnectorWatchItem],
    now: i64,
) -> Result<(ConnectorWatchBaseline, Vec<ConnectorWatchChange>), BotConnectorWatchError> {
    if let Some(before) = before
        && before.kind != kind
    {
        return Err(BotConnectorWatchError("The watch baseline belongs to a different template.".into()));
    }
    // TS `sorted([...after])` only validates; changes and the Mail baseline keep the read order.
    sorted(after, COMPARE_MAX_ITEMS)?;
    let mut previous: Vec<ConnectorWatchItem> = sorted(
        before.map(|b| b.items.clone()).unwrap_or_default().as_slice(),
        if kind == "calendar" { MAX_CALENDAR_HISTORY } else { COMPARE_MAX_ITEMS },
    )?;
    let mut changes = Vec::new();
    for item in after {
        if kind == "calendar" && item.starts_at.is_none() {
            return Err(BotConnectorWatchError("The calendar occurrence has no start time.".into()));
        }
        let old = previous.iter().find(|entry| entry.id == item.id).cloned();
        if kind == "email" && before.is_none() {
            continue;
        }
        match old {
            _ if item.cancelled == Some(true) => {
                if let Some(old) = old
                    && old.cancelled != Some(true)
                {
                    changes.push(ConnectorWatchChange { kind: "cancelled".into(), item: item.clone() });
                }
            }
            None => changes.push(ConnectorWatchChange { kind: "entered".into(), item: item.clone() }),
            Some(old) if old.signature != item.signature => {
                changes.push(ConnectorWatchChange { kind: "updated".into(), item: item.clone() });
            }
            Some(_) => {}
        }
    }
    let items = if kind == "calendar" {
        for item in after {
            if let Some(existing) = previous.iter_mut().find(|entry| entry.id == item.id) {
                *existing = item.clone();
            } else {
                previous.push(item.clone());
            }
        }
        previous.retain(|item| item.starts_at.unwrap_or(i64::MIN) >= now - DAY_MS);
        sorted(&previous, MAX_CALENDAR_HISTORY)?
    } else {
        after.to_vec()
    };
    Ok((ConnectorWatchBaseline { kind: kind.to_owned(), items }, changes))
}

/// The exact source behind a choice, replaced labels included.
fn take_choice_from(
    choices: &Mutex<HashMap<String, StoredChoice>>,
    now: u64,
    trigger: &ScheduledTaskTrigger,
) -> Result<(ScheduledTaskTrigger, TaskConnectorSource), TaskConnectorChoiceError> {
    let ScheduledTaskTrigger::Connector { every_minutes, condition, source: _, source_choice_id } = trigger else {
        return Err(TaskConnectorChoiceError("The source choice expired. Choose Find sources again.".into()));
    };
    let mut choices = choices.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    choices.retain(|_, choice| now.saturating_sub(choice.at) <= CHOICE_LIFETIME_MS);
    let choice = source_choice_id
        .as_ref()
        .and_then(|id| choices.get(id))
        .cloned()
        .ok_or_else(|| TaskConnectorChoiceError("The source choice expired. Choose Find sources again.".into()))?;
    if !connector_binding_matches_condition(&choice.source.binding, condition) {
        return Err(TaskConnectorChoiceError(match condition {
            ConnectorWatchCondition::Email { .. } => "Choose a Mail mailbox for this task.".into(),
            ConnectorWatchCondition::Calendar { .. } => "Choose a calendar for this task.".into(),
        }));
    }
    let next = ScheduledTaskTrigger::Connector {
        every_minutes: *every_minutes,
        condition: condition.clone(),
        source: choice.labels.clone(),
        source_choice_id: None,
    };
    Ok((next, choice.source))
}

#[derive(Clone)]
struct StoredChoice {
    at: u64,
    source: TaskConnectorSource,
    labels: ScheduledTaskConnectorSourceLabels,
}

/// The foreground Find sources step and the background connector check.
pub struct TaskConnectorTriggers {
    ports: std::sync::Arc<dyn TaskConnectorPorts>,
    choices: Mutex<HashMap<String, StoredChoice>>,
}

impl TaskConnectorTriggers {
    /// Build over the production ports.
    pub fn new(ports: std::sync::Arc<dyn TaskConnectorPorts>) -> Self {
        Self { ports, choices: Mutex::new(HashMap::new()) }
    }

    /// The foreground Find sources step. Choices stay valid for 15 minutes.
    pub async fn find_sources(&self) -> ConnectorSourceList {
        let found = self.ports.discover().await;
        let now = self.ports.now_ms();
        self.choices
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|_, choice| now.saturating_sub(choice.at) <= CHOICE_LIFETIME_MS);
        let mut result = Vec::new();
        for binding in found.bindings.into_iter().take(CONNECTOR_SOURCES_LIMIT) {
            let Some(server) = self.ports.server(&binding.server_id).await else { continue };
            let labels = connector_source_labels(&binding.labels);
            let id = uuid::Uuid::new_v4().to_string();
            let source = TaskConnectorSource {
                binding: ConnectorWatchBinding { labels: labels.clone(), ..binding.clone() },
                server_fingerprint: scheduled_mcp_server_binding_for(&server).fingerprint,
            };
            self.choices
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(id.clone(), StoredChoice { at: now, source, labels: labels.clone() });
            result.push(ConnectorSourceChoice {
                id,
                template_id: template_of(&binding).to_owned(),
                provider_label: labels.provider_label,
                account_label: labels.account_label,
                resource_label: labels.resource_label,
                available: true,
            });
        }
        ConnectorSourceList {
            choices: result,
            unavailable_reasons: found
                .unavailable_reasons
                .into_iter()
                .map(|reason| bounded_connector_text(&reason, CONNECTOR_ERROR_CHARS))
                .take(CONNECTOR_UNAVAILABLE_LIMIT)
                .collect(),
        }
    }

    /// The exact source behind a choice, for a save. The trigger's labels are replaced by the
    /// source's own; a choice of the wrong kind is refused.
    pub fn take_choice(
        &self,
        trigger: &ScheduledTaskTrigger,
    ) -> Result<(ScheduledTaskTrigger, TaskConnectorSource), TaskConnectorChoiceError> {
        take_choice_from(&self.choices, self.ports.now_ms(), trigger)
    }

    /// A choice a save used: it can't be saved again, for this task or another.
    pub fn forget_choice(&self, id: &str) {
        self.choices.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(&id.to_lowercase());
    }

    /// One background check. The first check of a source only records a baseline.
    pub async fn check(
        &self,
        task: &crate::types::ScheduledTask,
        source: Option<&TaskConnectorSource>,
        baseline: Option<&TaskConnectorBaseline>,
    ) -> ConnectorCheckOutcome {
        let Some(ScheduledTaskTrigger::Connector { condition, .. }) = &task.trigger else {
            return ConnectorCheckOutcome::failed("This task has no connected app.");
        };
        let Some(source) = source else {
            return ConnectorCheckOutcome {
                error: Some("This task has no source. Find its source again in the task.".into()),
                pause: true,
                ..ConnectorCheckOutcome::default()
            };
        };
        if !connector_binding_matches_condition(&source.binding, condition) {
            return ConnectorCheckOutcome {
                error: Some(
                    "This task's source doesn't match what it watches. Find its source again in the task.".into(),
                ),
                pause: true,
                ..ConnectorCheckOutcome::default()
            };
        }
        let server = self.ports.server(&source.binding.server_id).await;
        match task_connector_authority(source, server.as_ref()) {
            ConnectorAuthority::Ok => {}
            ConnectorAuthority::Paused(error) => {
                return ConnectorCheckOutcome { error: Some(error), pause: true, ..ConnectorCheckOutcome::default() };
            }
            ConnectorAuthority::Drifted(error) => {
                return ConnectorCheckOutcome::failed(error);
            }
        }
        let read = tokio::time::timeout(
            std::time::Duration::from_millis(READ_TIMEOUT_MS),
            self.ports.read(&task.id, &source.binding, condition, baseline),
        )
        .await
        // TS `AbortSignal.timeout(READ_TIMEOUT_MS)`: a timed-out read is not the connector layer's
        // own error, so it shows the generic message.
        .unwrap_or_else(|_| Err(BotConnectorWatchError(CONNECTOR_READ_FAILED.to_owned())));
        match read {
            Ok(read) => {
                let payload = bounded_connector_text(
                    &read
                        .changes
                        .iter()
                        .take(CONNECTOR_PREVIEW_ITEMS)
                        .map(|change| format!("{}: {}", change.kind, change.item.title))
                        .collect::<Vec<_>>()
                        .join("\n"),
                    CONNECTOR_PAYLOAD_CHARS,
                );
                let bytes = serde_json::to_vec(&read.baseline).unwrap_or_default();
                ConnectorCheckOutcome {
                    ok: true,
                    bytes: Some(bytes),
                    connector: Some(ConnectorCheckResult {
                        baseline: read.baseline,
                        item_count: read.items.len(),
                        change_count: read.changes.len(),
                        payload,
                    }),
                    ..ConnectorCheckOutcome::default()
                }
            }
            Err(error) => ConnectorCheckOutcome::failed(bounded_connector_text(&error.0, CONNECTOR_ERROR_CHARS)),
        }
    }
}

/// A save of a connected-app task's steps (`saveConnectorTask`'s `steps`).
#[async_trait]
pub trait ConnectorSaveHost: Send + Sync {
    fn take_choice(
        &self,
        trigger: &ScheduledTaskTrigger,
    ) -> Result<(ScheduledTaskTrigger, TaskConnectorSource), TaskConnectorChoiceError>;
    fn forget_choice(&self, choice_id: &str);
    async fn save(&self, trigger: ScheduledTaskTrigger) -> Result<crate::types::ScheduledTask, String>;
    async fn bind(&self, task_id: &str, source: TaskConnectorSource) -> Result<(), String>;
    async fn needs_source(&self, task_id: &str) -> Result<(), String>;
}

/// What a save of a connected-app task keeps: a fresh Find sources choice is swapped for its exact
/// source (bound after the save); an edit without one keeps the task's current source, as long as it
/// still watches the same kind.
pub fn connector_trigger_for_save(
    trigger: &ScheduledTaskTrigger,
    existing: Option<&ScheduledTaskTrigger>,
    take_choice: impl FnOnce(
        &ScheduledTaskTrigger,
    ) -> Result<(ScheduledTaskTrigger, TaskConnectorSource), TaskConnectorChoiceError>,
) -> Result<(ScheduledTaskTrigger, Option<TaskConnectorSource>), TaskConnectorChoiceError> {
    let (every_minutes, condition, _, source_choice_id) = match trigger {
        ScheduledTaskTrigger::Connector { every_minutes, condition, source, source_choice_id } => {
            (*every_minutes, condition, source, source_choice_id)
        }
        _ => return Err(TaskConnectorChoiceError("Choose this task's source with Find sources.".into())),
    };
    if source_choice_id.is_some() {
        let (next, source) = take_choice(trigger)?;
        return Ok((next, Some(source)));
    }
    match existing {
        Some(ScheduledTaskTrigger::Connector { condition: existing_condition, source: existing_source, .. })
            if std::mem::discriminant(existing_condition) == std::mem::discriminant(condition) =>
        {
            let next = ScheduledTaskTrigger::Connector {
                every_minutes,
                condition: condition.clone(),
                source: existing_source.clone(),
                source_choice_id: None,
            };
            Ok((next, None))
        }
        _ => Err(TaskConnectorChoiceError("Choose this task's source with Find sources.".into())),
    }
}

/// Saves a connected-app task. A Find sources choice becomes the task's exact source and is used up
/// once the save lands; the source is bound after it.
pub async fn save_connector_task(
    trigger: &ScheduledTaskTrigger,
    existing: Option<&ScheduledTaskTrigger>,
    host: &dyn ConnectorSaveHost,
) -> Result<crate::types::ScheduledTask, String> {
    if !matches!(trigger, ScheduledTaskTrigger::Connector { .. }) {
        return Err("Choose this task's source with Find sources.".to_owned());
    }
    let choice_id = match trigger {
        ScheduledTaskTrigger::Connector { source_choice_id, .. } => source_choice_id.clone(),
        _ => None,
    };
    let (next, source) =
        connector_trigger_for_save(trigger, existing, |trigger| host.take_choice(trigger)).map_err(|e| e.0)?;
    let saved = host.save(next).await?;
    if let Some(id) = choice_id {
        host.forget_choice(&id);
    }
    let Some(source) = source else { return Ok(saved) };
    match host.bind(&saved.id, source).await {
        Ok(()) => Ok(saved),
        Err(_cause) => {
            drop(host.needs_source(&saved.id).await);
            Err("The task was saved, but its source couldn't be connected. Open it, choose Find sources and save it again."
                .to_owned())
        }
    }
}

/// Whether the task may still read its source: a connector that was removed, turned off or hidden
/// from the model is revoked (the task pauses); one whose configuration changed since Find sources
/// has drifted (the check refuses).
pub enum ConnectorAuthority {
    Ok,
    Paused(String),
    Drifted(String),
}

/// `taskConnectorAuthority`.
pub fn task_connector_authority(
    source: &TaskConnectorSource,
    server: Option<&ToolMcpServerDetails>,
) -> ConnectorAuthority {
    let Some(server) = server else {
        return ConnectorAuthority::Paused(
            "This task's connected app was removed or turned off. Turn it back on in Settings → Skills & Connectors → Connectors, then find its source again."
                .into(),
        );
    };
    if !server.server.enabled || !server.offers_tools() {
        return ConnectorAuthority::Paused(
            "This task's connected app was removed or turned off. Turn it back on in Settings → Skills & Connectors → Connectors, then find its source again."
                .into(),
        );
    }
    if scheduled_mcp_server_binding_for(server).fingerprint != source.server_fingerprint {
        return ConnectorAuthority::Drifted(
            "This connected app's setup changed since its source was chosen. Find its source again in the task.".into(),
        );
    }
    ConnectorAuthority::Ok
}

/// The script a task checks with, if it is a script watch (used by the editor's source chooser).
pub fn connector_condition_template(condition: &ConnectorWatchCondition) -> &'static str {
    match condition {
        ConnectorWatchCondition::Email { .. } => "mail_messages",
        ConnectorWatchCondition::Calendar { .. } => "calendar_upcoming",
    }
}

/// Whether a trigger is a watch on `source` (the editor's own labels never decide this).
pub fn connector_trigger_source(trigger: &ScheduledTaskTrigger) -> Option<&ScheduledTaskConnectorSourceLabels> {
    match trigger {
        ScheduledTaskTrigger::Connector { source, .. } => Some(source),
        _ => None,
    }
}

/// Whether a scheduled task's trigger is a connector (`trigger.kind === "connector"`).
pub fn is_connector_trigger(trigger: Option<&ScheduledTaskTrigger>) -> bool {
    matches!(trigger, Some(ScheduledTaskTrigger::Connector { .. }))
}

/// A watch source that is not a connector (used to keep the editor honest about which kind it is).
pub fn is_watch_source(trigger: Option<&ScheduledTaskTrigger>) -> bool {
    matches!(
        trigger,
        Some(ScheduledTaskTrigger::Watch {
            source: ScheduledTaskWatchSource::Url { .. } | ScheduledTaskWatchSource::Script { .. },
            ..
        })
    )
}
