//! Connector watch binding, private storage and baseline types
//! (`main/services/bot-routine-events/connector-types.ts`).

use std::sync::{Arc, Mutex, PoisonError};

use aiden_bots::runtime_authority::{BotRuntimeConnectionAuthority, BotRuntimeMcpToolAuthority};
use aiden_json::{Object, Value};
use aiden_schedule::connector_trigger::{
    ConnectorWatchBaseline as EmailWatchBaseline, ConnectorWatchItem as ScheduleWatchItem,
};
use aiden_schedule::trigger::{ConnectorWatchCondition, ScheduledTaskConnectorSourceLabels};
use serde::{Deserialize, Serialize};

use crate::connector_text::connector_text_is_well_formed;
use crate::connector_watch_composio::{ComposioCalendarBaseline, parse_composio_calendar_baseline};
use crate::util::{BoundedBounds, copy_bounded, utf16_len};

/// `BotConnectorWatchBinding` in the flattened stored shape shared with `aiden-schedule`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotConnectorWatchBinding {
    pub adapter: String,
    pub server_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mailbox: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub calendar_id: Option<String>,
    pub connection: BotRuntimeConnectionAuthority,
    pub tools: Vec<BotRuntimeMcpToolAuthority>,
    pub labels: ScheduledTaskConnectorSourceLabels,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contract: Option<ComposioCalendarContract>,
}

/// `ImcpMailWatchBinding`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImcpMailWatchBinding {
    pub adapter: String,
    pub server_id: String,
    pub connection: BotRuntimeConnectionAuthority,
    pub tools: Vec<BotRuntimeMcpToolAuthority>,
    pub labels: ScheduledTaskConnectorSourceLabels,
    pub mailbox: String,
    pub account: String,
}

/// `ComposioCalendarWatchBinding`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComposioCalendarWatchBinding {
    pub adapter: String,
    pub server_id: String,
    pub connection: BotRuntimeConnectionAuthority,
    pub tools: Vec<BotRuntimeMcpToolAuthority>,
    pub labels: ScheduledTaskConnectorSourceLabels,
    pub account_id: String,
    pub calendar_id: String,
    pub contract: ComposioCalendarContract,
}

/// `ComposioCalendarContract`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComposioCalendarContract {
    pub revision: String,
    pub executor_schema_hash: String,
    pub read_schema_hashes: CalendarReadSchemaHashes,
}

/// `readSchemaHashes`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CalendarReadSchemaHashes {
    pub list_calendars: String,
    pub list_events: String,
    pub get_event: String,
}

impl BotConnectorWatchBinding {
    /// Whether this binding is the Mail adapter.
    pub fn is_mail(&self) -> bool {
        self.adapter == "imcp-mail-v1"
    }

    /// Whether this binding is the Calendar adapter.
    pub fn is_calendar(&self) -> bool {
        self.adapter == "composio-calendar-v1"
    }
}

impl From<ImcpMailWatchBinding> for BotConnectorWatchBinding {
    fn from(binding: ImcpMailWatchBinding) -> Self {
        Self {
            adapter: binding.adapter,
            server_id: binding.server_id,
            mailbox: Some(binding.mailbox),
            account: Some(binding.account),
            account_id: None,
            calendar_id: None,
            connection: binding.connection,
            tools: binding.tools,
            labels: binding.labels,
            contract: None,
        }
    }
}

impl From<ComposioCalendarWatchBinding> for BotConnectorWatchBinding {
    fn from(binding: ComposioCalendarWatchBinding) -> Self {
        Self {
            adapter: binding.adapter,
            server_id: binding.server_id,
            mailbox: None,
            account: None,
            account_id: Some(binding.account_id),
            calendar_id: Some(binding.calendar_id),
            connection: binding.connection,
            tools: binding.tools,
            labels: binding.labels,
            contract: Some(binding.contract),
        }
    }
}

/// Parse a stored flattened binding into the exact union variant.
pub fn parse_binding(value: &Value) -> Option<BotConnectorWatchBinding> {
    let binding: BotConnectorWatchBinding = aiden_json::from_value(value.clone()).ok()?;
    match binding.adapter.as_str() {
        "imcp-mail-v1" => {
            binding.mailbox.as_deref()?;
            binding.account.as_deref()?;
            binding.account_id.is_none().then_some(())?;
            binding.calendar_id.is_none().then_some(())?;
            binding.contract.is_none().then_some(())?;
        }
        "composio-calendar-v1" => {
            binding.account_id.as_deref()?;
            binding.calendar_id.as_deref()?;
            binding.mailbox.is_none().then_some(())?;
            binding.account.is_none().then_some(())?;
            binding.contract.as_ref()?;
        }
        _ => return None,
    }
    Some(binding)
}

/// `BotConnectorWatchBaseline`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum BotConnectorWatchBaseline {
    Email(EmailWatchBaseline),
    Calendar(ComposioCalendarBaseline),
}

impl BotConnectorWatchBaseline {
    pub fn kind(&self) -> &str {
        match self {
            Self::Email(baseline) => &baseline.kind,
            Self::Calendar(_) => "calendar",
        }
    }

    pub fn items(&self) -> Vec<ScheduleWatchItem> {
        match self {
            Self::Email(baseline) => baseline.items.clone(),
            Self::Calendar(baseline) => baseline
                .items
                .iter()
                .map(|item| ScheduleWatchItem {
                    id: item.id.clone(),
                    title: item.title.clone(),
                    signature: item.signature.clone(),
                    starts_at: item.starts_at,
                    cancelled: item.cancelled,
                })
                .collect(),
        }
    }
}

/// `BotConnectorWatchMutation`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotConnectorWatchMutation {
    pub id: String,
    pub digest: String,
    pub at: i64,
    pub result: Value,
}

/// `BotConnectorWatchPrivate`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotConnectorWatchPrivate {
    pub binding: BotConnectorWatchBinding,
    pub condition: ConnectorWatchCondition,
    pub create_digest: String,
    pub mutations: Vec<BotConnectorWatchMutation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deleted_at: Option<i64>,
}

/// `ConnectorWatchStorageError`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectorWatchStorageError;

impl std::fmt::Display for ConnectorWatchStorageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Saved connector watch history is invalid. Restore its valid backup before checking again.")
    }
}

impl std::error::Error for ConnectorWatchStorageError {}

fn bounded_text(value: Option<&Value>, limit: usize) -> bool {
    let Some(Value::String(text)) = value else { return false };
    let length = text.utf16_len();
    length > 0 && length <= limit && connector_text_is_well_formed(text) && !text.as_str().contains('\0')
}

fn is_hex64(value: &Value) -> bool {
    let Some(text) = value.as_str() else { return false };
    text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// `validComposioCalendarContract` over a JSON value.
pub fn valid_composio_calendar_contract_value(value: &Value) -> bool {
    let Some(row) = value.as_object() else { return false };
    let keys: Vec<&str> = row.keys().map(String::as_str).collect();
    let mut sorted = keys.clone();
    sorted.sort_unstable();
    if sorted != ["executorSchemaHash", "readSchemaHashes", "revision"] {
        return false;
    }
    if row.get("revision").and_then(Value::as_str) != Some("composio-calendar-v1") {
        return false;
    }
    if !row.get("executorSchemaHash").is_some_and(is_hex64) {
        return false;
    }
    let Some(hashes) = row.get("readSchemaHashes").and_then(Value::as_object) else { return false };
    let keys: Vec<&str> = hashes.keys().map(String::as_str).collect();
    let mut sorted = keys;
    sorted.sort_unstable();
    if sorted != ["getEvent", "listCalendars", "listEvents"] {
        return false;
    }
    hashes.values().all(is_hex64)
}

/// `validComposioCalendarContract`.
pub fn valid_composio_calendar_contract(contract: &ComposioCalendarContract) -> bool {
    let is_hex = |hash: &str| hash.len() == 64 && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    contract.revision == "composio-calendar-v1"
        && is_hex(&contract.executor_schema_hash)
        && is_hex(&contract.read_schema_hashes.list_calendars)
        && is_hex(&contract.read_schema_hashes.list_events)
        && is_hex(&contract.read_schema_hashes.get_event)
}

/// `connectorBindingMatchesCondition`.
pub fn connector_binding_matches_condition(
    binding: &BotConnectorWatchBinding,
    condition: &ConnectorWatchCondition,
) -> bool {
    match binding.adapter.as_str() {
        "imcp-mail-v1" => matches!(condition, ConnectorWatchCondition::Email { .. }),
        "composio-calendar-v1" => matches!(condition, ConnectorWatchCondition::Calendar { .. }),
        _ => false,
    }
}

fn sorted_keys_match(object: &Object, expected: &[&str]) -> bool {
    let mut keys: Vec<&str> = object.keys().map(String::as_str).collect();
    keys.sort_unstable();
    let mut expected = expected.to_vec();
    expected.sort_unstable();
    keys == expected
}

fn validate_condition(value: &Value, binding: &BotConnectorWatchBinding) -> Option<ConnectorWatchCondition> {
    let condition = value.as_object()?;
    if binding.adapter == "imcp-mail-v1" {
        if condition.get("kind").and_then(Value::as_str) != Some("email") {
            return None;
        }
        if condition.keys().any(|key| !["kind", "unreadOnly", "sender", "subject"].contains(&key.as_str())) {
            return None;
        }
        let unread_only = condition.get("unreadOnly")?.as_bool()?;
        let sender = match condition.get("sender") {
            None => None,
            Some(Value::String(text)) if bounded_text(Some(&Value::String(text.clone())), 200) => {
                Some(text.as_str().to_owned())
            }
            Some(_) => return None,
        };
        let subject = match condition.get("subject") {
            None => None,
            Some(Value::String(text)) if bounded_text(Some(&Value::String(text.clone())), 200) => {
                Some(text.as_str().to_owned())
            }
            Some(_) => return None,
        };
        return Some(ConnectorWatchCondition::Email { unread_only, sender, subject });
    }
    if binding.adapter == "composio-calendar-v1" {
        if !sorted_keys_match(condition, &["kind", "lookAheadMinutes", "timezone"]) {
            return None;
        }
        if condition.get("kind").and_then(Value::as_str) != Some("calendar") {
            return None;
        }
        let minutes = condition.get("lookAheadMinutes")?.as_i64()?;
        if !(15..=1440).contains(&minutes) {
            return None;
        }
        let timezone = condition.get("timezone")?.as_str()?;
        if !bounded_text(Some(&Value::from(timezone.to_owned())), 100) {
            return None;
        }
        if timezone.trim().is_empty() || aiden_schedule::validate_timezone(timezone).is_err() {
            return None;
        }
        return Some(ConnectorWatchCondition::Calendar {
            look_ahead_minutes: minutes as u32,
            timezone: timezone.to_owned(),
        });
    }
    None
}

/// The adapter-specific half of the stored binding check: no unknown field, the adapter's exact
/// tool count and its bounded source ids.
fn binding_fields_are_valid(binding: &Object) -> bool {
    const COMMON: [&str; 5] = ["adapter", "serverId", "connection", "tools", "labels"];
    let only =
        |extra: &[&str]| binding.keys().all(|key| COMMON.contains(&key.as_str()) || extra.contains(&key.as_str()));
    let tools = binding.get("tools").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    match binding.get("adapter").and_then(Value::as_str) {
        Some("imcp-mail-v1") => {
            only(&["account", "mailbox"])
                && tools.len() == 2
                && bounded_text(binding.get("account"), 500)
                && bounded_text(binding.get("mailbox"), 200)
        }
        Some("composio-calendar-v1") => {
            only(&["accountId", "calendarId", "contract"])
                && tools.len() == 1
                && tools[0].as_object().and_then(|tool| tool.get("name")).and_then(Value::as_str) == Some("composio")
                && bounded_text(binding.get("accountId"), 256)
                && bounded_text(binding.get("calendarId"), 500)
                && binding.get("calendarId").and_then(Value::as_str).is_some_and(|id| id.to_lowercase() != "primary")
                && binding.get("contract").is_some_and(valid_composio_calendar_contract_value)
        }
        _ => false,
    }
}

const VIEW_KEYS: &[&str] = &[
    "id",
    "botId",
    "revision",
    "name",
    "prompt",
    "templateId",
    "condition",
    "everyMinutes",
    "source",
    "enabled",
    "state",
    "lastCheckAt",
    "nextCheckAt",
    "lastRunAt",
    "lastError",
];

/// `parseConnectorPrivate`.
pub fn parse_connector_private(value: &Value) -> Option<BotConnectorWatchPrivate> {
    let clean = copy_bounded(value, BoundedBounds::new(20_000, 16, 2 * 1024 * 1024))?;
    let record = clean.as_object()?;
    let binding_value = record.get("binding")?;
    let binding_object = binding_value.as_object()?;
    let server_id = binding_object.get("serverId")?;
    if !bounded_text(Some(server_id), 200) {
        return None;
    }
    let connection_value = binding_object.get("connection")?;
    let connection_object = connection_value.as_object()?;
    if connection_object.get("sourceId")?.as_str()? != server_id.as_str()? {
        return None;
    }
    if !connection_object.get("tools")?.is_array() || !binding_object.get("tools")?.is_array() {
        return None;
    }
    let labels = binding_object.get("labels")?.as_object()?;
    if !sorted_keys_match(labels, &["accountLabel", "providerLabel", "resourceLabel"])
        || labels.values().any(|label| !bounded_text(Some(label), 500))
    {
        return None;
    }
    if !bounded_text(record.get("createDigest"), 200) {
        return None;
    }
    let mutations = record.get("mutations")?.as_array()?;
    if mutations.len() > 128 {
        return None;
    }
    if !binding_fields_are_valid(binding_object) {
        return None;
    }
    let binding = parse_binding(binding_value)?;
    let condition_value = record.get("condition")?;
    validate_condition(condition_value, &binding)?;
    let view_keys = VIEW_KEYS;
    for mutation in mutations {
        let mutation = mutation.as_object()?;
        if mutation.get("id")?.as_str().is_none()
            || mutation.get("digest")?.as_str().is_none()
            || mutation.get("at")?.as_i64().is_none()
        {
            return None;
        }
        let result = mutation.get("result")?.as_object()?;
        if result.contains_key("admitted") {
            if result.keys().any(|key| !["id", "revision", "admitted"].contains(&key.as_str()))
                || result.get("admitted")?.as_bool().is_none()
            {
                return None;
            }
        } else {
            if result.keys().any(|key| !view_keys.contains(&key.as_str())) {
                return None;
            }
            let prompt = result.get("prompt")?.as_str()?;
            if utf16_len(prompt) > 32_768 {
                return None;
            }
            let source = result.get("source")?.as_object()?;
            if !sorted_keys_match(source, &["accountLabel", "providerLabel", "resourceLabel"]) {
                return None;
            }
        }
        if result.get("id")?.as_str().is_none() || result.get("revision")?.as_str().is_none() {
            return None;
        }
    }
    aiden_json::from_value::<BotConnectorWatchPrivate>(clean).ok()
}

/// `parseConnectorBaseline`.
pub fn parse_connector_baseline(
    value: Option<&Value>,
    binding: Option<&BotConnectorWatchBinding>,
) -> Result<Option<BotConnectorWatchBaseline>, ConnectorWatchStorageError> {
    let Some(value) = value else { return Ok(None) };
    if binding.is_some_and(|binding| binding.is_calendar())
        || value.as_object().is_some_and(|object| object.contains_key("version"))
    {
        let Some(baseline) = parse_composio_calendar_baseline(value) else {
            return Err(ConnectorWatchStorageError);
        };
        if binding.is_some_and(|binding| binding.is_mail()) {
            return Err(ConnectorWatchStorageError);
        }
        if let Some(binding) = binding.filter(|binding| binding.is_calendar())
            && (baseline.account_id != binding.account_id.as_deref().unwrap_or_default()
                || baseline.calendar_id != binding.calendar_id.as_deref().unwrap_or_default())
        {
            return Err(ConnectorWatchStorageError);
        }
        return Ok(Some(BotConnectorWatchBaseline::Calendar(baseline)));
    }
    let clean = copy_bounded(value, BoundedBounds::new(4_000, 6, 4 * 1024 * 1024)).ok_or(ConnectorWatchStorageError)?;
    let row = clean.as_object().ok_or(ConnectorWatchStorageError)?;
    if !sorted_keys_match(row, &["items", "kind"]) || row.get("kind").and_then(Value::as_str) != Some("email") {
        return Err(ConnectorWatchStorageError);
    }
    let items = row.get("items").and_then(Value::as_array).ok_or(ConnectorWatchStorageError)?;
    if items.len() > 250 {
        return Err(ConnectorWatchStorageError);
    }
    let mut seen = std::collections::HashSet::new();
    for item in items {
        let item = item.as_object().ok_or(ConnectorWatchStorageError)?;
        if item.keys().any(|key| !["id", "title", "signature"].contains(&key.as_str())) {
            return Err(ConnectorWatchStorageError);
        }
        if !bounded_text(item.get("id"), 500)
            || !bounded_text(item.get("title"), 500)
            || !bounded_text(item.get("signature"), 10_000)
        {
            return Err(ConnectorWatchStorageError);
        }
        let id = item.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
        if !seen.insert(id) {
            return Err(ConnectorWatchStorageError);
        }
    }
    let baseline: EmailWatchBaseline = aiden_json::from_value(clean).map_err(|_| ConnectorWatchStorageError)?;
    Ok(Some(BotConnectorWatchBaseline::Email(baseline)))
}

// ---------------------------------------------------------------------------------------------
// Public renderer-facing DTOs (renderer/shared/bot-connector-watches.ts)
// ---------------------------------------------------------------------------------------------

/// `BotConnectorWatchTemplate`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotConnectorWatchTemplate {
    pub id: String,
    pub title: String,
    pub description: String,
    pub kind: String,
    pub available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable_reason: Option<String>,
    pub intervals: Vec<u32>,
}

/// `BotConnectorWatchSourceChoice`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotConnectorWatchSourceChoice {
    pub id: String,
    pub template_id: String,
    pub provider_label: String,
    pub account_label: String,
    pub resource_label: String,
    pub available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable_reason: Option<String>,
}

/// `BotConnectorWatchView`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotConnectorWatchView {
    pub id: String,
    pub bot_id: String,
    pub revision: String,
    pub name: String,
    pub prompt: String,
    pub template_id: String,
    pub condition: ConnectorWatchCondition,
    pub every_minutes: u32,
    pub source: ScheduledTaskConnectorSourceLabels,
    pub enabled: bool,
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_check_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_check_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

/// `BotConnectorWatchList`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotConnectorWatchList {
    pub supported: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable_reason: Option<String>,
    pub templates: Vec<BotConnectorWatchTemplate>,
    pub watches: Vec<BotConnectorWatchView>,
}

/// `BotConnectorWatchSourceList`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotConnectorWatchSourceList {
    pub choices: Vec<BotConnectorWatchSourceChoice>,
    pub unavailable_reasons: Vec<String>,
}

/// `BotConnectorWatchConfig`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotConnectorWatchConfig {
    pub name: String,
    pub prompt: String,
    pub condition: ConnectorWatchCondition,
    pub every_minutes: u32,
}

/// `BotConnectorWatchCreateInput`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotConnectorWatchCreateInput {
    pub bot_id: String,
    pub source_choice_id: String,
    pub mutation_id: String,
    pub name: String,
    pub prompt: String,
    pub condition: ConnectorWatchCondition,
    pub every_minutes: u32,
}

/// `BotConnectorWatchIdentityInput`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotConnectorWatchIdentityInput {
    pub bot_id: String,
    pub id: String,
    pub expected_revision: String,
    pub mutation_id: String,
}

/// `BotConnectorWatchUpdateInput`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotConnectorWatchUpdateInput {
    pub bot_id: String,
    pub id: String,
    pub expected_revision: String,
    pub mutation_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_choice_id: Option<String>,
    pub name: String,
    pub prompt: String,
    pub condition: ConnectorWatchCondition,
    pub every_minutes: u32,
}

/// `BotConnectorWatchEnableInput`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotConnectorWatchEnableInput {
    pub bot_id: String,
    pub id: String,
    pub expected_revision: String,
    pub mutation_id: String,
    pub enabled: bool,
}

/// `BotConnectorWatchTestInput`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged, rename_all_fields = "camelCase")]
pub enum BotConnectorWatchTestInput {
    Saved { bot_id: String, id: String, expected_revision: String },
    Draft { bot_id: String, source_choice_id: String, condition: ConnectorWatchCondition },
}

/// `BotConnectorWatchTestResult`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotConnectorWatchTestResult {
    pub checked_at: i64,
    pub result: String,
    pub item_count: usize,
    pub change_count: usize,
    pub preview: Vec<String>,
}

/// `BotConnectorWatchRemoval`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotConnectorWatchRemoval {
    pub id: String,
    pub revision: String,
    pub removed: bool,
}

/// `BotConnectorWatchRunResult`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotConnectorWatchRunResult {
    pub id: String,
    pub revision: String,
    pub admitted: bool,
}

/// `BOT_CONNECTOR_WATCH_CHANNELS`.
pub const BOT_CONNECTOR_WATCH_CHANNELS: [(&str, &str); 9] = [
    ("list", "bots:connectorWatches:list"),
    ("discoverSources", "bots:connectorWatches:discoverSources"),
    ("create", "bots:connectorWatches:create"),
    ("update", "bots:connectorWatches:update"),
    ("setEnabled", "bots:connectorWatches:setEnabled"),
    ("remove", "bots:connectorWatches:remove"),
    ("testCheck", "bots:connectorWatches:testCheck"),
    ("runNow", "bots:connectorWatches:runNow"),
    ("changed", "bots:connectorWatches:changed"),
];

/// `BOT_CONNECTOR_WATCH_TEMPLATES`.
pub fn bot_connector_watch_templates() -> Vec<BotConnectorWatchTemplate> {
    vec![
        BotConnectorWatchTemplate {
            id: "mail_messages".into(),
            kind: "email".into(),
            title: "Mail messages".into(),
            description: "Watch a selected local Mail mailbox for new messages and meaningful changes.".into(),
            available: true,
            unavailable_reason: None,
            intervals: vec![15, 30, 60],
        },
        BotConnectorWatchTemplate {
            id: "calendar_upcoming".into(),
            kind: "calendar".into(),
            title: "Upcoming calendar events".into(),
            description: "Watch timed events entering an upcoming window.".into(),
            available: false,
            unavailable_reason: Some("This connector cannot safely bind an exact calendar account or report every recurrence and cancellation. Calendar watches are not available yet.".into()),
            intervals: vec![15, 30, 60],
        },
    ]
}

/// `BOT_CONNECTOR_WATCH_LIMITS`.
pub mod limits {
    pub const WATCHES: usize = 16;
    pub const SOURCES: usize = 500;
    pub const TEMPLATES: usize = 2;
    pub const NAME_CHARS: usize = 120;
    pub const PROMPT_CHARS: usize = 32_768;
    pub const LABEL_CHARS: usize = 500;
    pub const ERROR_CHARS: usize = 200;
    pub const FILTER_CHARS: usize = 200;
    pub const TIMEZONE_CHARS: usize = 100;
    pub const PREVIEW_ITEMS: usize = 8;
    pub const PREVIEW_CHARS: usize = 500;
    pub const LOOK_AHEAD_MIN_MINUTES: i64 = 15;
    pub const LOOK_AHEAD_MAX_MINUTES: i64 = 1_440;
}

/// `BotConnectorWatchError` / rejection code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectorWatchErrorCode {
    InvalidRequest,
    NotFound,
    RevisionConflict,
    IdempotencyConflict,
    IdempotencyCapacity,
    CapabilityDenied,
    Unavailable,
}

impl ConnectorWatchErrorCode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::InvalidRequest => "invalid_request",
            Self::NotFound => "not_found",
            Self::RevisionConflict => "revision_conflict",
            Self::IdempotencyConflict => "idempotency_conflict",
            Self::IdempotencyCapacity => "idempotency_capacity",
            Self::CapabilityDenied => "capability_denied",
            Self::Unavailable => "unavailable",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "invalid_request" => Self::InvalidRequest,
            "not_found" => Self::NotFound,
            "revision_conflict" => Self::RevisionConflict,
            "idempotency_conflict" => Self::IdempotencyConflict,
            "idempotency_capacity" => Self::IdempotencyCapacity,
            "capability_denied" => Self::CapabilityDenied,
            "unavailable" => Self::Unavailable,
            _ => return None,
        })
    }
}

/// Which TypeScript error a [`BotConnectorWatchError`] stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectorWatchErrorKind {
    /// A `BotConnectorWatchError`: safe to show, and it pauses the watch that met it.
    Refused,
    /// `ConnectorReadInterrupted`: the check stopped because something paused or changed.
    Interrupted,
    /// Any other error. It may carry provider text, and the next check may succeed.
    Other,
}

/// `BotConnectorWatchError`, or a plain failure on its way through the connector layer.
#[derive(Debug, Clone, PartialEq)]
pub struct BotConnectorWatchError {
    pub code: ConnectorWatchErrorCode,
    pub kind: ConnectorWatchErrorKind,
    pub message: String,
    pub details: Option<Value>,
}

impl BotConnectorWatchError {
    pub fn new(code: ConnectorWatchErrorCode, message: impl Into<String>) -> Self {
        Self { code, kind: ConnectorWatchErrorKind::Refused, message: message.into(), details: None }
    }

    pub fn with_details(mut self, details: Value) -> Self {
        self.details = Some(details);
        self
    }

    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new(ConnectorWatchErrorCode::InvalidRequest, message)
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(ConnectorWatchErrorCode::NotFound, message)
    }

    pub fn unavailable(message: impl Into<String>) -> Self {
        Self::new(ConnectorWatchErrorCode::Unavailable, message)
    }

    pub fn capability_denied(message: impl Into<String>) -> Self {
        Self::new(ConnectorWatchErrorCode::CapabilityDenied, message)
    }

    /// `ConnectorReadInterrupted`.
    pub fn interrupted() -> Self {
        Self {
            kind: ConnectorWatchErrorKind::Interrupted,
            ..Self::unavailable(
                "This check stopped because the Bot, watch or computer paused or changed. Check again when it is ready.",
            )
        }
    }
}

impl std::fmt::Display for BotConnectorWatchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for BotConnectorWatchError {}

/// A plain failure.
impl From<String> for BotConnectorWatchError {
    fn from(message: String) -> Self {
        Self { kind: ConnectorWatchErrorKind::Other, ..Self::unavailable(message) }
    }
}

/// Carries a refusal's kind and code across a port that reports text only.
#[derive(Debug, Clone, Default)]
pub(crate) struct Refusals(Arc<Mutex<Option<BotConnectorWatchError>>>);

impl Refusals {
    /// Keeps the error and answers its text for the port.
    pub(crate) fn text(&self, error: BotConnectorWatchError) -> String {
        let message = error.message.clone();
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(error);
        message
    }

    /// The kept error, when `error` is the same one after it crossed the port.
    pub(crate) fn restore(&self, error: BotConnectorWatchError) -> BotConnectorWatchError {
        if error.kind != ConnectorWatchErrorKind::Other {
            return error;
        }
        let kept = self.0.lock().unwrap_or_else(PoisonError::into_inner).clone();
        kept.filter(|kept| kept.message == error.message).unwrap_or(error)
    }
}
