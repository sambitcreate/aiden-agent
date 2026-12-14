//! 1:1 Rust port of `renderer/lib/hosts/remote-host-adapter.ts`.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, Weak};

use aiden_json::Value as AidenValue;
use aiden_slash::catalog::{SkillCatalogEntry, parse_skill_catalog};
use async_trait::async_trait;
use serde_json::{Map, Value, json};

use crate::hosts::host_chat_adapter::{
    ChatRunInputAdmissionResult, HostAvailability, HostChatAdapter, HostChatApprovalInput, HostChatApprovalResult,
    HostChatAttachmentUpload, HostChatCancelInput, HostChatCapability, HostChatControlError, HostChatError,
    HostChatForkInput, HostChatInput, HostChatLineage, HostChatObserver, HostChatQuestionInput, HostChatQuestionResult,
    HostChatRenameInput, HostChatResult, HostChatSendInput, HostChatStatus, HostChatTurnReceipt, HostChatWindowRequest,
    HostForkedChat, HostForkedChatPrefill, HostStagedAttachment, HostTurnModel, PeerAttachmentContent,
    RemoteContextPressure, Unsubscribe, fenced_error,
};
use crate::hosts::host_resources::{
    HostBrowserPage, HostBrowserRoot, HostCreatedChat, HostCreatedWorkspace, HostFolderSelection, HostModelCatalog,
    HostNewChatInput, HostWorkspaceCreate, map_host_browser_page, map_host_browser_roots, map_host_created_chat,
    map_host_created_workspace, map_host_folder_selection, map_host_model_catalog,
};
use crate::hosts::remote_chat_mapper::{RemoteMessagesWindow, map_remote_messages_window};
use crate::hosts::remote_images::peer_attachment_content;
use crate::hosts::sidebar_remote_groups::{ChatTriageEntry, host_availability};
use crate::types::{
    PeerBlockedReason, PeerHostStatus, PeerHostView, PeerOperationError, PeerOperationOutcome, PeerRunFrameMessage,
    PeerRunSubscription, PeerRunTarget, mint_peer_idempotency_key,
};

pub const DEFAULT_WINDOW_LIMIT: usize = 50;

const OUTCOME_UNKNOWN_MESSAGE: &str =
    "The connection to that computer changed before it answered. It may or may not have applied this change.";

/// Converts a JS-semantics value for the serde-typed host readers. A lone UTF-16 surrogate
/// (which `JSON.parse` accepts and the TS readers drop as a hidden character) is left out, rather
/// than turning the whole answer `null` as a serde re-parse of its `\ud800` escape would.
pub fn aiden_to_serde(v: &AidenValue) -> Value {
    match v {
        AidenValue::Null => Value::Null,
        AidenValue::Bool(b) => Value::Bool(*b),
        AidenValue::Number(n) => {
            // JS prints an integral double without a fraction, which serde reads as an integer.
            if n.fract() == 0.0 && n.abs() < 9_007_199_254_740_992.0 {
                #[allow(clippy::cast_possible_truncation)]
                Value::from(*n as i64)
            } else {
                serde_json::Number::from_f64(*n).map_or(Value::Null, Value::Number)
            }
        }
        AidenValue::String(text) => Value::String(if text.has_lone_surrogates() {
            char::decode_utf16(text.to_utf16()).filter_map(Result::ok).collect()
        } else {
            text.as_str().to_owned()
        }),
        AidenValue::Array(items) => Value::Array(items.iter().map(aiden_to_serde).collect()),
        AidenValue::Object(object) => {
            Value::Object(object.iter().map(|(key, value)| (key.clone(), aiden_to_serde(value))).collect())
        }
    }
}

fn serde_to_aiden(v: &Value) -> AidenValue {
    let s = serde_json::to_string(v).unwrap_or_else(|_| "null".to_owned());
    aiden_json::parse(&s).unwrap_or(AidenValue::Null)
}

/// `ChatTriagePatch`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChatTriagePatch {
    pub pinned: Option<bool>,
    pub done: Option<bool>,
    pub restore_done_at: Option<i64>,
    pub snooze_until: Option<Option<i64>>,
}

/// `ChatTriageResult`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChatTriageResult {
    Ok(ChatTriageEntry),
    RevisionConflict { current_revision: Option<u64> },
}

/// `PeerHostTransport`: IPC / in-process bridge used by `RemoteHostAdapter`.
/// `operation` is the exact `aiden_json::Value` object passed to `PeerHostLiveHandlers::call`
/// (e.g. `{ "operation": "messagesWindow", "resourceId": chatId, ... }`).
#[async_trait]
pub trait PeerHostTransport: Send + Sync {
    async fn call(&self, host_id: &str, operation: AidenValue, saved_intent: bool) -> PeerOperationOutcome;
    async fn run_subscribe(&self, host_id: &str, target: PeerRunTarget) -> Result<PeerRunSubscription, String>;
    async fn run_unsubscribe(&self, subscription_id: &str) -> Result<bool, String>;
    fn on_run_frame(&self, listener: Arc<dyn Fn(PeerRunFrameMessage) + Send + Sync>) -> Unsubscribe;
    async fn statuses(&self) -> Result<Vec<PeerHostStatus>, String>;
    fn on_host_state(&self, listener: Arc<dyn Fn(PeerHostStatus) + Send + Sync>) -> Unsubscribe;
}

/// `remoteHostCapabilities`.
pub fn remote_host_capabilities(host: &PeerHostView) -> BTreeSet<HostChatCapability> {
    let features: BTreeSet<&str> = host.features.iter().map(String::as_str).collect();
    let grants: BTreeSet<&str> = host.capabilities.iter().map(String::as_str).collect();
    let mut caps = BTreeSet::new();
    if features.contains("chat-messages-window-v1") && grants.contains("chat:read") {
        caps.insert(HostChatCapability::MessagesWindow);
    }
    if features.contains("run-streams-v1") && grants.contains("runs:observe") {
        caps.insert(HostChatCapability::Observe);
    }
    if features.contains("chat-read-state-v1") && grants.contains("chat:read") {
        caps.insert(HostChatCapability::MarkRead);
    }
    if features.contains("chat-context-pressure-v1") && grants.contains("chat:read") {
        caps.insert(HostChatCapability::ContextPressure);
    }
    if features.contains("inbox-signals-v1") && grants.contains("chat:read") {
        caps.insert(HostChatCapability::InboxSignals);
    }
    if grants.contains("workspace:browse") {
        caps.insert(HostChatCapability::BrowseFolders);
    }
    if grants.contains("workspace:manage") {
        caps.insert(HostChatCapability::CreateWorkspace);
    }
    if grants.contains("chat:write") {
        caps.insert(HostChatCapability::Send);
        caps.insert(HostChatCapability::Rename);
        caps.insert(HostChatCapability::Remove);
        caps.insert(HostChatCapability::Attach);
        caps.insert(HostChatCapability::CreateChat);
        if features.contains("chat-triage-v1") {
            caps.insert(HostChatCapability::Triage);
        }
        if features.contains("chat-skills-v1") && grants.contains("skills:invoke") {
            caps.insert(HostChatCapability::Skills);
        }
        if grants.contains("bot:write") && grants.contains("bot:read") {
            caps.insert(HostChatCapability::BotChats);
        }
        if features.contains("chat-fork-v1") {
            caps.insert(HostChatCapability::Fork);
            if features.contains("chat-fork-summary-v1") {
                caps.insert(HostChatCapability::ForkSummary);
            }
        }
        if features.contains("run-control-v1") && grants.contains("runs:control") {
            caps.insert(HostChatCapability::Cancel);
            caps.insert(HostChatCapability::RespondApproval);
            if features.contains("chat-question-prompts-v1") {
                caps.insert(HostChatCapability::AnswerQuestion);
            }
            if features.contains("chat-run-input-v1") {
                caps.insert(HostChatCapability::Steer);
            }
        }
    }
    caps
}

/// `hostControlRefusal`.
pub fn host_control_refusal(
    availability: HostAvailability,
    blocked_reason: Option<PeerBlockedReason>,
    host_name: Option<&str>,
) -> Option<HostChatError> {
    let name = host_name.map(str::trim).filter(|s| !s.is_empty());
    let subject = name.unwrap_or("That computer");
    let object = name.unwrap_or("that computer");
    match availability {
        HostAvailability::Online => None,
        HostAvailability::Connecting => Some(HostChatError {
            code: "host_unavailable".to_owned(),
            message: format!("Still connecting to {object}. Try again once it is online."),
            status: None,
            remote_code: None,
            retryable: None,
        }),
        HostAvailability::Offline => Some(HostChatError {
            code: "host_unavailable".to_owned(),
            message: format!("{subject} is offline. Nothing is sent until it is back online."),
            status: None,
            remote_code: None,
            retryable: None,
        }),
        HostAvailability::Blocked => Some(HostChatError {
            code: "host_blocked".to_owned(),
            message: if blocked_reason == Some(PeerBlockedReason::Protocol) {
                format!(
                    "{subject} runs an incompatible version of Aiden. Update Aiden on both computers to control it."
                )
            } else {
                format!("{subject} needs to be paired again before it can be controlled.")
            },
            status: None,
            remote_code: None,
            retryable: None,
        }),
    }
}

fn non_empty_str(value: Option<&Value>) -> Option<String> {
    value.and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned)
}

fn parse_rfc3339_millis(s: &str) -> Option<i64> {
    let dt = time::OffsetDateTime::parse(s, &time::format_description::well_known::Rfc3339).ok()?;
    let ms = (dt.unix_timestamp_nanos() / 1_000_000) as i64;
    (ms >= 0).then_some(ms)
}

fn format_rfc3339_millis(ms: i64) -> String {
    time::OffsetDateTime::from_unix_timestamp_nanos((ms as i128) * 1_000_000)
        .ok()
        .and_then(|dt| dt.format(&time::format_description::well_known::Rfc3339).ok())
        .unwrap_or_else(|| "1970-01-01T00:00:00Z".to_owned())
}

/// `mapHostForkLineage`.
pub fn map_host_fork_lineage(value: &Value) -> Result<Value, String> {
    let obj = value.as_object().ok_or_else(|| "That computer's fork lineage was malformed.".to_owned())?;
    let at_str = obj
        .get("at")
        .and_then(Value::as_str)
        .ok_or_else(|| "That computer's fork lineage was malformed.".to_owned())?;
    let at_ms = parse_rfc3339_millis(at_str).ok_or_else(|| "That computer's fork lineage was malformed.".to_owned())?;
    let mut mapped = obj.clone();
    mapped.insert("at".into(), json!(at_ms));
    if let Some(summary_val) = obj.get("summary") {
        let summary_obj =
            summary_val.as_object().ok_or_else(|| "That computer's fork lineage was malformed.".to_owned())?;
        if summary_obj.contains_key("instructions") {
            return Err("That computer's fork lineage was malformed.".to_owned());
        }
        let mut next_summary = summary_obj.clone();
        if let Some(focus) = next_summary.remove("focus") {
            next_summary.insert("instructions".into(), focus);
        }
        mapped.insert("summary".into(), Value::Object(next_summary));
    }
    if mapped.get("chatId").and_then(Value::as_str).is_none_or(str::is_empty)
        || mapped.get("messageId").and_then(Value::as_str).is_none_or(str::is_empty)
    {
        return Err("That computer's fork lineage was malformed.".to_owned());
    }
    Ok(Value::Object(mapped))
}

/// `mapHostChatLineage`.
pub fn map_host_chat_lineage(value: &Value) -> Result<HostChatLineage, String> {
    let chat = value.as_object().ok_or_else(|| "That computer's chat had no revision.".to_owned())?;
    let revision =
        non_empty_str(chat.get("revision")).ok_or_else(|| "That computer's chat had no revision.".to_owned())?;
    let forked_from = match chat.get("forkedFrom") {
        Some(v) => Some(map_host_fork_lineage(v)?),
        None => None,
    };
    Ok(HostChatLineage { revision, forked_from })
}

/// `mapHostForkedChat`.
pub fn map_host_forked_chat(value: &Value) -> Result<HostForkedChat, String> {
    let body = value.as_object().ok_or_else(|| "That computer's fork was incomplete.".to_owned())?;
    let chat =
        body.get("chat").and_then(Value::as_object).ok_or_else(|| "That computer's fork was incomplete.".to_owned())?;
    let id = non_empty_str(chat.get("id")).ok_or_else(|| "That computer's fork was incomplete.".to_owned())?;
    let title = chat
        .get("title")
        .and_then(Value::as_str)
        .ok_or_else(|| "That computer's fork was incomplete.".to_owned())?
        .to_owned();
    let forked_from = map_host_fork_lineage(chat.get("forkedFrom").unwrap_or(&Value::Null))?;
    let prefill = if let Some(pf) = body.get("prefill") {
        let pf_obj = pf.as_object().ok_or_else(|| "That computer's fork prefill was incomplete.".to_owned())?;
        let text = pf_obj
            .get("text")
            .and_then(Value::as_str)
            .ok_or_else(|| "That computer's fork prefill was incomplete.".to_owned())?
            .to_owned();
        let mut attachment_ids = Vec::new();
        if let Some(arr) = pf_obj.get("attachments").and_then(Value::as_array) {
            for item in arr {
                let att_id = non_empty_str(item.as_object().and_then(|o| o.get("id")))
                    .ok_or_else(|| "That computer's fork prefill was incomplete.".to_owned())?;
                attachment_ids.push(att_id);
            }
        }
        Some(HostForkedChatPrefill { text, attachment_ids })
    } else {
        None
    };
    Ok(HostForkedChat { id, title, forked_from, prefill })
}

fn pressure_number(value: Option<&Value>) -> Result<f64, String> {
    value
        .and_then(Value::as_f64)
        .filter(|n| n.is_finite() && *n >= 0.0)
        .ok_or_else(|| "That computer's context pressure was malformed.".to_owned())
}

/// `mapHostContextPressure`.
pub fn map_host_context_pressure(value: &Value, chat_id: &str) -> Result<Option<RemoteContextPressure>, String> {
    let body = value.as_object().ok_or_else(|| "That computer's context pressure was malformed.".to_owned())?;
    if body.get("chatId").and_then(Value::as_str) != Some(chat_id) {
        return Err("That computer answered for another chat.".to_owned());
    }
    match body.get("pressure") {
        Some(Value::Null) => Ok(None),
        Some(Value::Object(pressure)) => {
            let should_compact = pressure
                .get("shouldCompact")
                .and_then(Value::as_bool)
                .ok_or_else(|| "That computer's context pressure was malformed.".to_owned())?;
            let source = pressure
                .get("source")
                .and_then(Value::as_str)
                .filter(|s| matches!(*s, "provider-anchored" | "estimated"))
                .ok_or_else(|| "That computer's context pressure was malformed.".to_owned())?;
            let context_window = pressure_number(pressure.get("contextWindow"))?;
            if context_window < 1.0 {
                return Err("That computer's context pressure was malformed.".to_owned());
            }
            Ok(Some(RemoteContextPressure {
                context_tokens: pressure_number(pressure.get("contextTokens"))?,
                context_window,
                input_budget_tokens: pressure_number(pressure.get("inputBudgetTokens"))?,
                reserved_tokens: pressure_number(pressure.get("reservedTokens"))?,
                percent_of_window: pressure_number(pressure.get("percentOfWindow"))?,
                percent_of_usable_input: pressure_number(pressure.get("percentOfUsableInput"))?,
                should_compact,
                message_tokens: pressure_number(pressure.get("messageTokens"))?,
                static_tokens: pressure_number(pressure.get("staticTokens"))?,
                source: source.to_owned(),
                computed_at: pressure_number(pressure.get("computedAt"))?,
            }))
        }
        _ => Err("That computer's context pressure was malformed.".to_owned()),
    }
}

/// `remoteTriageEntry`.
pub fn remote_triage_entry(value: &Map<String, Value>) -> Option<ChatTriageEntry> {
    let revision = value.get("revision")?.as_u64()?;
    if revision < 1 {
        return None;
    }
    let updated_at = parse_rfc3339_millis(value.get("updatedAt")?.as_str()?)?;
    Some(ChatTriageEntry {
        revision,
        updated_at,
        pinned_at: value.get("pinnedAt").and_then(Value::as_str).and_then(parse_rfc3339_millis),
        done_at: value.get("doneAt").and_then(Value::as_str).and_then(parse_rfc3339_millis),
        snoozed_until: value.get("snoozedUntil").and_then(Value::as_str).and_then(parse_rfc3339_millis),
    })
}

/// `turnSelectionBody`.
pub fn turn_selection_body(model: Option<&HostTurnModel>, thinking_level: Option<&str>) -> Map<String, Value> {
    let mut map = Map::new();
    if let Some(m) = model {
        map.insert("providerId".into(), Value::String(m.provider_id.clone()));
        map.insert("modelId".into(), Value::String(m.model_id.clone()));
    }
    if let Some(level) = thinking_level {
        map.insert("thinkingLevel".into(), Value::String(level.to_owned()));
    }
    map
}

/// Shared registry of live `RemoteHostAdapter` instances for cross-adapter `onChatChanged` fanout.
#[derive(Default)]
pub struct LiveRemoteAdapterRegistry {
    adapters: Mutex<Vec<Weak<RemoteHostAdapter>>>,
}

impl LiveRemoteAdapterRegistry {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn register(&self, adapter: &Arc<RemoteHostAdapter>) {
        let mut list = self.adapters.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        list.retain(|w| w.strong_count() > 0);
        list.push(Arc::downgrade(adapter));
    }

    fn notify_chat_changed(&self, host_id: &str, chat_id: &str) {
        let live: Vec<Arc<RemoteHostAdapter>> = {
            let mut list = self.adapters.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            list.retain(|w| w.strong_count() > 0);
            list.iter().filter_map(Weak::upgrade).collect()
        };
        for adapter in live {
            if adapter.host_id == host_id {
                adapter.notify_chat_changed(chat_id);
            }
        }
    }
}

type StatusListener = (u64, Arc<dyn Fn(HostChatStatus) + Send + Sync>);
type ChatListener = (u64, Arc<dyn Fn(String) + Send + Sync>);

struct AdapterInner {
    current: HostChatStatus,
    disposed: bool,
    status_listeners: Vec<StatusListener>,
    chat_listeners: Vec<ChatListener>,
    next_id: u64,
    off_host_state: Option<Unsubscribe>,
}

/// `RemoteHostAdapter`: `HostChatAdapter` backed by `PeerHostTransport`.
pub struct RemoteHostAdapter {
    host_id: String,
    transport: Arc<dyn PeerHostTransport>,
    granted: BTreeSet<HostChatCapability>,
    registry: Arc<LiveRemoteAdapterRegistry>,
    /// This adapter, so a listener's unsubscribe can remove itself (`listeners.delete`).
    me: Weak<RemoteHostAdapter>,
    inner: Mutex<AdapterInner>,
    ready_notify: Arc<tokio::sync::Notify>,
    ready_done: Mutex<bool>,
}

impl RemoteHostAdapter {
    pub fn new(
        host: &PeerHostView,
        transport: Arc<dyn PeerHostTransport>,
        registry: Option<Arc<LiveRemoteAdapterRegistry>>,
    ) -> Arc<Self> {
        let registry = registry.unwrap_or_default();
        let adapter = Arc::new_cyclic(|me| Self {
            host_id: host.id.clone(),
            transport: Arc::clone(&transport),
            granted: remote_host_capabilities(host),
            registry: Arc::clone(&registry),
            me: me.clone(),
            inner: Mutex::new(AdapterInner {
                current: HostChatStatus {
                    availability: HostAvailability::Connecting,
                    blocked_reason: None,
                    generation: -1,
                },
                disposed: false,
                status_listeners: Vec::new(),
                chat_listeners: Vec::new(),
                next_id: 1,
                off_host_state: None,
            }),
            ready_notify: Arc::new(tokio::sync::Notify::new()),
            ready_done: Mutex::new(false),
        });
        registry.register(&adapter);
        let weak = Arc::downgrade(&adapter);
        let off = transport.on_host_state(Arc::new(move |status| {
            if let Some(a) = weak.upgrade() {
                a.accept_status(status);
            }
        }));
        adapter.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner).off_host_state = Some(off);
        if tokio::runtime::Handle::try_current().is_ok() {
            let a = Arc::clone(&adapter);
            tokio::spawn(async move {
                if let Ok(statuses) = a.transport.statuses().await
                    && let Some(status) = statuses.into_iter().find(|s| s.host_id == a.host_id)
                {
                    a.accept_status(status);
                }
                *a.ready_done.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = true;
                a.ready_notify.notify_waiters();
            });
        } else {
            *adapter.ready_done.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = true;
        }
        adapter
    }

    pub fn accept_status(&self, status: PeerHostStatus) {
        let listeners = {
            let mut inner = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if inner.disposed
                || status.host_id != self.host_id
                || (status.generation as i64) <= inner.current.generation
            {
                return;
            }
            let (availability, blocked_reason) = host_availability(Some(&status));
            inner.current = HostChatStatus { availability, blocked_reason, generation: status.generation as i64 };
            let snap = inner.current.clone();
            (snap, inner.status_listeners.iter().map(|(_, f)| Arc::clone(f)).collect::<Vec<_>>())
        };
        for l in listeners.1 {
            l(listeners.0.clone());
        }
    }

    fn chat_changed(&self, chat_id: &str) {
        if self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner).disposed {
            return;
        }
        self.registry.notify_chat_changed(&self.host_id, chat_id);
    }

    fn notify_chat_changed(&self, chat_id: &str) {
        let listeners: Vec<_> = {
            let inner = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if inner.disposed {
                return;
            }
            inner.chat_listeners.iter().map(|(_, f)| Arc::clone(f)).collect()
        };
        for l in listeners {
            l(chat_id.to_owned());
        }
    }

    async fn fenced<T, F, Fut>(&self, read: F) -> HostChatResult<T>
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = HostChatResult<T>>,
    {
        let generation = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner).current.generation;
        let result = read().await;
        let inner = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if inner.disposed || inner.current.generation != generation {
            return Err(fenced_error());
        }
        result
    }

    async fn read_op<T>(
        &self,
        capability: HostChatCapability,
        operation: Value,
        map: impl FnOnce(&Value) -> Result<T, String>,
    ) -> HostChatResult<T> {
        if !self.granted.contains(&capability) {
            return Err(HostChatError {
                code: "unsupported".to_owned(),
                message: "That computer does not allow that from here.".to_owned(),
                status: None,
                remote_code: None,
                retryable: None,
            });
        }
        self.fenced(|| async {
            match self.transport.call(&self.host_id, serde_to_aiden(&operation), false).await {
                PeerOperationOutcome::Ok { value, .. } => map(&aiden_to_serde(&value)).map_err(|msg| HostChatError {
                    code: "failed".to_owned(),
                    message: msg,
                    status: None,
                    remote_code: None,
                    retryable: None,
                }),
                PeerOperationOutcome::Err { error, .. } => Err(HostChatError::from(error)),
            }
        })
        .await
    }

    async fn mutate(
        &self,
        capability: HostChatCapability,
        operation: Value,
        recover: Option<fn(&PeerOperationError) -> Option<Value>>,
        saved_intent: bool,
    ) -> Result<Value, HostChatControlError> {
        let (disposed, status, generation) = {
            let inner = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            (inner.disposed, inner.current.clone(), inner.current.generation)
        };
        if disposed {
            return Err(HostChatControlError::from_error(fenced_error()));
        }
        if !self.granted.contains(&capability) {
            return Err(HostChatControlError::new("unsupported", "That computer does not allow that from here."));
        }
        if let Some(refusal) = host_control_refusal(status.availability, status.blocked_reason, None) {
            return Err(HostChatControlError::from_error(refusal));
        }
        let outcome = self.transport.call(&self.host_id, serde_to_aiden(&operation), saved_intent).await;
        {
            let inner = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if inner.disposed || inner.current.generation != generation {
                return Err(HostChatControlError::new("outcome_unknown", OUTCOME_UNKNOWN_MESSAGE));
            }
        }
        match outcome {
            PeerOperationOutcome::Ok { value, .. } => Ok(aiden_to_serde(&value)),
            PeerOperationOutcome::Err { error, .. } => {
                if error.code == "invalid_response" {
                    let mut out = HostChatControlError::from_peer_error(error);
                    out.code = "outcome_unknown".to_owned();
                    out.message = OUTCOME_UNKNOWN_MESSAGE.to_owned();
                    return Err(out);
                }
                if let Some(rec) = recover
                    && let Some(val) = rec(&error)
                {
                    return Ok(val);
                }
                Err(HostChatControlError::from_peer_error(error))
            }
        }
    }

    async fn guarded<T, F, Fut>(&self, chat_id: &str, change: F) -> Result<T, HostChatControlError>
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = Result<T, HostChatControlError>>,
    {
        match change().await {
            Ok(v) => Ok(v),
            Err(err) => {
                if err.code == "outcome_unknown"
                    || err.remote_code.as_deref() == Some("revision_conflict")
                    || err.status == Some(409)
                {
                    self.chat_changed(chat_id);
                }
                Err(err)
            }
        }
    }

    fn shaped<T, E>(&self, res: Result<T, E>) -> Result<T, HostChatControlError> {
        res.map_err(|_| HostChatControlError::new("invalid_response", "That computer's answer was incomplete."))
    }

    pub async fn mark_summary_read(
        &self,
        chat_id: &str,
        message_id: Option<&str>,
        revision: Option<&str>,
    ) -> HostChatResult<()> {
        if let Some(mid) = message_id {
            return self.mark_read(chat_id, Some(mid)).await;
        }
        let changed = || HostChatError {
            code: "failed".to_owned(),
            message: "Open the chat to mark its latest reply read.".to_owned(),
            status: None,
            remote_code: None,
            retryable: None,
        };
        let Some(revision) = revision else {
            return Err(changed());
        };
        self.fenced(|| async {
            let tail_id = if self.granted.contains(&HostChatCapability::MessagesWindow) {
                let win =
                    self.get_messages_window(chat_id, HostChatWindowRequest { before: None, limit: Some(1) }).await?;
                win.messages.last().map(|m| m.id.clone())
            } else {
                match self
                    .transport
                    .call(&self.host_id, serde_to_aiden(&json!({ "operation": "chat", "resourceId": chat_id })), false)
                    .await
                {
                    PeerOperationOutcome::Ok { value, .. } => {
                        let v = aiden_to_serde(&value);
                        let obj = v.as_object();
                        if obj.and_then(|o| o.get("id")).and_then(Value::as_str) != Some(chat_id) {
                            return Err(changed());
                        }
                        obj.and_then(|o| o.get("messages"))
                            .and_then(Value::as_array)
                            .and_then(|arr| arr.last())
                            .and_then(|m| m.get("id"))
                            .and_then(Value::as_str)
                            .map(str::to_owned)
                    }
                    PeerOperationOutcome::Err { error, .. } => return Err(HostChatError::from(error)),
                }
            };
            let Some(tail_id) = tail_id else {
                return Err(changed());
            };
            let mut cursor: Option<String> = None;
            let mut seen = BTreeSet::new();
            loop {
                let mut op = Map::new();
                op.insert("operation".into(), json!("summaries"));
                if let Some(c) = &cursor {
                    op.insert("cursor".into(), json!(c));
                }
                match self.transport.call(&self.host_id, serde_to_aiden(&Value::Object(op)), false).await {
                    PeerOperationOutcome::Err { error, .. } => return Err(HostChatError::from(error)),
                    PeerOperationOutcome::Ok { value, .. } => {
                        let v = aiden_to_serde(&value);
                        if let Some(arr) = v.get("summaries").and_then(Value::as_array)
                            && let Some(row) = arr.iter().find(|r| r.get("id").and_then(Value::as_str) == Some(chat_id))
                        {
                            return if row.get("revision").and_then(Value::as_str) == Some(revision) {
                                self.mark_read(chat_id, Some(&tail_id)).await
                            } else {
                                Err(changed())
                            };
                        }
                        cursor = v.get("nextCursor").and_then(Value::as_str).map(str::to_owned);
                        let Some(next) = &cursor else { break };
                        if !seen.insert(next.clone()) || seen.len() >= 100 {
                            break;
                        }
                    }
                }
            }
            Err(changed())
        })
        .await
    }

    pub async fn set_triage(
        &self,
        chat_id: &str,
        patch: ChatTriagePatch,
        if_revision: Option<u64>,
    ) -> Result<ChatTriageResult, HostChatControlError> {
        let mut body = Map::new();
        if let Some(pinned) = patch.pinned {
            body.insert("pinned".into(), json!(pinned));
        }
        if let Some(done) = patch.done {
            body.insert("done".into(), json!(done));
        }
        if let Some(restore_done_at) = patch.restore_done_at {
            body.insert("restoreDoneAt".into(), json!(format_rfc3339_millis(restore_done_at)));
        }
        if let Some(snooze) = patch.snooze_until {
            body.insert(
                "snoozeUntil".into(),
                match snooze {
                    Some(ms) => json!(format_rfc3339_millis(ms)),
                    None => Value::Null,
                },
            );
        }
        if let Some(rev) = if_revision {
            body.insert("ifRevision".into(), json!(rev));
        }
        let op = json!({
            "operation": "setTriage",
            "resourceId": chat_id,
            "body": Value::Object(body),
            "idempotencyKey": mint_peer_idempotency_key()
        });
        let conflict: fn(&PeerOperationError) -> Option<Value> = |err| {
            if err.remote_code.as_deref() == Some("revision_conflict") {
                let rev = err
                    .details
                    .as_ref()
                    .and_then(|d| d.current_revision.as_deref())
                    .and_then(|s| s.parse::<u64>().ok());
                Some(json!({ "conflict": rev }))
            } else {
                None
            }
        };
        let value = match self.mutate(HostChatCapability::Triage, op.clone(), Some(conflict), false).await {
            Ok(v) => v,
            Err(err) if err.code == "outcome_unknown" => {
                self.mutate(HostChatCapability::Triage, op, Some(conflict), false).await?
            }
            Err(err) => return Err(err),
        };
        let obj = value
            .as_object()
            .ok_or_else(|| HostChatControlError::new("invalid_response", "That computer's answer was incomplete."))?;
        if let Some(c) = obj.get("conflict") {
            return Ok(ChatTriageResult::RevisionConflict { current_revision: c.as_u64() });
        }
        let entry = remote_triage_entry(obj)
            .filter(|_| obj.get("chatId").and_then(Value::as_str) == Some(chat_id))
            .ok_or_else(|| HostChatControlError::new("invalid_response", "That computer's answer was incomplete."))?;
        Ok(ChatTriageResult::Ok(entry))
    }

    pub async fn skills(&self, chat_id: &str) -> HostChatResult<Vec<SkillCatalogEntry>> {
        self.read_op(HostChatCapability::Skills, json!({ "operation": "skills", "resourceId": chat_id }), |val| {
            let raw = val.get("skills").cloned().unwrap_or(Value::Array(Vec::new()));
            let av = serde_to_aiden(&raw);
            Ok(parse_skill_catalog(&av).unwrap_or_default())
        })
        .await
    }

    pub async fn models(&self) -> HostChatResult<HostModelCatalog> {
        self.read_op(HostChatCapability::CreateChat, json!({ "operation": "models" }), |v| {
            Ok(map_host_model_catalog(v))
        })
        .await
    }

    pub async fn roots(&self) -> HostChatResult<Vec<HostBrowserRoot>> {
        self.read_op(HostChatCapability::BrowseFolders, json!({ "operation": "roots" }), |v| {
            map_host_browser_roots(v).map_err(|e| e.to_string())
        })
        .await
    }

    pub async fn children(&self, location: &str, cursor: Option<&str>) -> HostChatResult<HostBrowserPage> {
        let mut op = Map::new();
        op.insert("operation".into(), json!("children"));
        op.insert("resourceId".into(), json!(location));
        if let Some(c) = cursor {
            op.insert("cursor".into(), json!(c));
        }
        self.read_op(HostChatCapability::BrowseFolders, Value::Object(op), |v| {
            map_host_browser_page(v).map_err(|e| e.to_string())
        })
        .await
    }

    pub async fn select_folder(&self, location: &str) -> Result<HostFolderSelection, HostChatControlError> {
        let v = self
            .mutate(
                HostChatCapability::BrowseFolders,
                json!({ "operation": "selectFolder", "body": { "location": location } }),
                None,
                false,
            )
            .await?;
        self.shaped(map_host_folder_selection(&v))
    }

    pub async fn create_workspace(
        &self,
        body: HostWorkspaceCreate,
        idempotency_key: String,
    ) -> Result<HostCreatedWorkspace, HostChatControlError> {
        let body_val = serde_json::to_value(&body).unwrap_or(Value::Null);
        let v = self
            .mutate(
                HostChatCapability::CreateWorkspace,
                json!({ "operation": "createWorkspace", "body": body_val, "idempotencyKey": idempotency_key }),
                None,
                false,
            )
            .await?;
        self.shaped(map_host_created_workspace(&v))
    }

    pub async fn create_chat(
        &self,
        input: HostNewChatInput,
        idempotency_key: String,
    ) -> Result<HostCreatedChat, HostChatControlError> {
        let mut body = Map::new();
        body.insert("workspaceId".into(), json!(input.workspace_id));
        if let Some(m) = input.model {
            body.insert("providerId".into(), json!(m.provider_id));
            body.insert("modelId".into(), json!(m.model_id));
        }
        let v = self
            .mutate(
                HostChatCapability::CreateChat,
                json!({ "operation": "createChat", "body": Value::Object(body), "idempotencyKey": idempotency_key }),
                None,
                false,
            )
            .await?;
        self.shaped(map_host_created_chat(&v))
    }

    pub async fn create_bot_chat(
        &self,
        bot_id: &str,
        idempotency_key: String,
    ) -> Result<HostCreatedChat, HostChatControlError> {
        let v = self
            .mutate(
                HostChatCapability::BotChats,
                json!({ "operation": "createBotChat", "resourceId": bot_id, "body": {}, "idempotencyKey": idempotency_key }),
                None,
                false,
            )
            .await?;
        self.shaped(map_host_created_chat(&v))
    }
}

#[async_trait]
impl HostChatAdapter for RemoteHostAdapter {
    fn host_id(&self) -> &str {
        &self.host_id
    }

    fn capabilities(&self) -> BTreeSet<HostChatCapability> {
        self.granted.clone()
    }

    async fn ready(&self) {
        // Listen before checking: `notify_waiters` wakes only listeners that exist when it fires,
        // so a first status read finishing between the check and the listen would otherwise be
        // missed and this would wait forever (a `Notified` counts every `notify_waiters` after its
        // creation, polled or not).
        let notified = self.ready_notify.notified();
        if *self.ready_done.lock().unwrap_or_else(std::sync::PoisonError::into_inner) {
            return;
        }
        notified.await;
    }

    fn status(&self) -> HostChatStatus {
        self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner).current.clone()
    }

    fn on_status(&self, listener: Arc<dyn Fn(HostChatStatus) + Send + Sync>) -> Unsubscribe {
        let mut inner = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let id = inner.next_id;
        inner.next_id += 1;
        inner.status_listeners.push((id, listener));
        let me = self.me.clone();
        Box::new(move || {
            if let Some(adapter) = me.upgrade() {
                adapter
                    .inner
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .status_listeners
                    .retain(|(listener_id, _)| *listener_id != id);
            }
        })
    }

    fn on_chat_changed(&self, listener: Arc<dyn Fn(String) + Send + Sync>) -> Unsubscribe {
        let mut inner = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let id = inner.next_id;
        inner.next_id += 1;
        inner.chat_listeners.push((id, listener));
        let me = self.me.clone();
        Box::new(move || {
            if let Some(adapter) = me.upgrade() {
                adapter
                    .inner
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .chat_listeners
                    .retain(|(listener_id, _)| *listener_id != id);
            }
        })
    }

    async fn get_messages_window(
        &self,
        chat_id: &str,
        request: HostChatWindowRequest,
    ) -> HostChatResult<RemoteMessagesWindow> {
        self.fenced(|| async {
            let mut op = Map::new();
            op.insert("operation".into(), json!("messagesWindow"));
            op.insert("resourceId".into(), json!(chat_id));
            if let Some(before) = request.before {
                op.insert("before".into(), json!(before));
            }
            op.insert("limit".into(), json!(request.limit.unwrap_or(DEFAULT_WINDOW_LIMIT)));
            match self.transport.call(&self.host_id, serde_to_aiden(&Value::Object(op)), false).await {
                PeerOperationOutcome::Err { error, .. } => Err(HostChatError::from(error)),
                PeerOperationOutcome::Ok { value, .. } => {
                    let window = map_remote_messages_window(&aiden_to_serde(&value)).map_err(|msg| HostChatError {
                        code: "failed".to_owned(),
                        message: msg,
                        status: None,
                        remote_code: None,
                        retryable: None,
                    })?;
                    if window.chat_id != chat_id {
                        return Err(HostChatError {
                            code: "failed".to_owned(),
                            message: "That computer answered for another chat.".to_owned(),
                            status: None,
                            remote_code: None,
                            retryable: None,
                        });
                    }
                    Ok(window)
                }
            }
        })
        .await
    }

    async fn attachment_content(
        &self,
        chat_id: &str,
        attachment_id: &str,
    ) -> Option<HostChatResult<PeerAttachmentContent>> {
        Some(
            self.read_op(
                HostChatCapability::MessagesWindow,
                json!({ "operation": "attachmentContent", "resourceId": chat_id, "itemId": attachment_id }),
                |val| {
                    let obj = val
                        .as_object()
                        .ok_or_else(|| "The other computer sent an image Aiden cannot read.".to_owned())?;
                    let mime = obj
                        .get("mimeType")
                        .and_then(Value::as_str)
                        .ok_or_else(|| "The other computer sent an image Aiden cannot read.".to_owned())?;
                    let bytes: Vec<u8> = if let Some(b64) = obj.get("bytesBase64").and_then(Value::as_str) {
                        base64::Engine::decode(&base64::engine::general_purpose::STANDARD, b64)
                            .map_err(|_| "The other computer sent an image Aiden cannot read.".to_owned())?
                    } else if let Some(arr) = obj.get("bytes").and_then(Value::as_array) {
                        arr.iter()
                            .map(|v| v.as_u64().and_then(|n| u8::try_from(n).ok()))
                            .collect::<Option<Vec<u8>>>()
                            .ok_or_else(|| "The other computer sent an image Aiden cannot read.".to_owned())?
                    } else {
                        return Err("The other computer sent an image Aiden cannot read.".to_owned());
                    };
                    peer_attachment_content(mime, bytes)
                },
            )
            .await,
        )
    }

    fn observe(&self, chat_id: &str, observer: Arc<dyn HostChatObserver>) -> Unsubscribe {
        let closed = Arc::new(Mutex::new(false));
        let key: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let sub_id: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let pending: Arc<Mutex<Option<Vec<PeerRunFrameMessage>>>> = Arc::new(Mutex::new(Some(Vec::new())));
        let host_id = self.host_id.clone();

        let deliver =
            |frame: PeerRunFrameMessage, expected_key: &Option<String>, obs: &Arc<dyn HostChatObserver>| match frame {
                PeerRunFrameMessage::Event { key: fk, event, .. } => {
                    if expected_key.as_deref() == Some(fk.as_str()) {
                        obs.on_event(event);
                    }
                }
                PeerRunFrameMessage::State { key: fk, state, .. } => {
                    if expected_key.as_deref() == Some(fk.as_str()) {
                        obs.on_state(state);
                    }
                }
            };

        let off_frames = self.transport.on_run_frame({
            let closed = Arc::clone(&closed);
            let key = Arc::clone(&key);
            let pending = Arc::clone(&pending);
            let observer = Arc::clone(&observer);
            let host_id = host_id.clone();
            Arc::new(move |frame| {
                let frame_host = match &frame {
                    PeerRunFrameMessage::Event { host_id, .. } | PeerRunFrameMessage::State { host_id, .. } => {
                        host_id.as_str()
                    }
                };
                if *closed.lock().unwrap_or_else(std::sync::PoisonError::into_inner) || frame_host != host_id {
                    return;
                }
                let mut pend = pending.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some(buf) = pend.as_mut() {
                    buf.push(frame);
                } else {
                    drop(pend);
                    let k = key.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
                    deliver(frame, &k, &observer);
                }
            })
        });

        let transport = Arc::clone(&self.transport);
        let transport_for_unsub = Arc::clone(&self.transport);
        let chat_id_owned = chat_id.to_owned();
        if tokio::runtime::Handle::try_current().is_ok() {
            let closed = Arc::clone(&closed);
            let key = Arc::clone(&key);
            let sub_id = Arc::clone(&sub_id);
            let pending = Arc::clone(&pending);
            let observer = Arc::clone(&observer);
            tokio::spawn(async move {
                match transport.run_subscribe(&host_id, PeerRunTarget::Chat { chat_id: chat_id_owned }).await {
                    Ok(subscription) => {
                        if *closed.lock().unwrap_or_else(std::sync::PoisonError::into_inner) {
                            let _ignored = transport.run_unsubscribe(&subscription.subscription_id).await;
                            return;
                        }
                        *sub_id.lock().unwrap_or_else(std::sync::PoisonError::into_inner) =
                            Some(subscription.subscription_id.clone());
                        *key.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(subscription.key.clone());
                        let sub_key = Some(subscription.key.clone());
                        observer.on_subscription(subscription);
                        let held = pending
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .take()
                            .unwrap_or_default();
                        for frame in held {
                            if *closed.lock().unwrap_or_else(std::sync::PoisonError::into_inner) {
                                break;
                            }
                            deliver(frame, &sub_key, &observer);
                        }
                    }
                    Err(err) => {
                        *pending.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = None;
                        if !*closed.lock().unwrap_or_else(std::sync::PoisonError::into_inner) {
                            observer.on_error(HostChatError {
                                code: "failed".to_owned(),
                                message: err,
                                status: None,
                                remote_code: None,
                                retryable: None,
                            });
                        }
                    }
                }
            });
        }

        Box::new(move || {
            let mut c = closed.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if *c {
                return;
            }
            *c = true;
            drop(c);
            off_frames();
            if let Some(id) = sub_id.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take()
                && tokio::runtime::Handle::try_current().is_ok()
            {
                tokio::spawn(async move {
                    let _ignored = transport_for_unsub.run_unsubscribe(&id).await;
                });
            }
        })
    }

    async fn mark_read(&self, chat_id: &str, through_message_id: Option<&str>) -> HostChatResult<()> {
        self.fenced(|| async {
            let body = match through_message_id {
                Some(mid) => json!({ "throughMessageId": mid }),
                None => json!({}),
            };
            let op = json!({
                "operation": "markRead",
                "resourceId": chat_id,
                "body": body,
                "idempotencyKey": mint_peer_idempotency_key()
            });
            match self.transport.call(&self.host_id, serde_to_aiden(&op), false).await {
                PeerOperationOutcome::Ok { .. } => Ok(()),
                PeerOperationOutcome::Err { error, .. } => Err(HostChatError::from(error)),
            }
        })
        .await
    }

    async fn send(&self, chat_id: &str, input: HostChatSendInput) -> Result<HostChatTurnReceipt, HostChatControlError> {
        let mut body = Map::new();
        body.insert("text".into(), json!(input.text));
        if let Some(ids) = input.attachment_ids.filter(|v| !v.is_empty()) {
            body.insert("attachmentIds".into(), json!(ids));
        }
        if let Some(skill) = input.skill {
            body.insert(
                "skill".into(),
                json!({
                    "invocationId": skill.invocation_id,
                    "displayName": skill.display_name,
                    "source": skill.source,
                }),
            );
        }
        for (k, v) in turn_selection_body(input.model.as_ref(), input.thinking_level.as_deref()) {
            body.insert(k, v);
        }
        let val = self
            .mutate(
                HostChatCapability::Send,
                json!({
                    "operation": "send",
                    "resourceId": chat_id,
                    "body": Value::Object(body),
                    "idempotencyKey": input.idempotency_key
                }),
                None,
                input.saved_intent == Some(true),
            )
            .await?;
        let obj = val.as_object();
        let turn_id = non_empty_str(obj.and_then(|o| o.get("turnId")));
        let stream_id = non_empty_str(obj.and_then(|o| o.get("streamId")));
        match (turn_id, stream_id) {
            (Some(turn_id), Some(stream_id)) => Ok(HostChatTurnReceipt { turn_id, stream_id }),
            _ => Err(HostChatControlError::new("invalid_response", "That computer's answer was incomplete.")),
        }
    }

    async fn cancel(&self, _chat_id: &str, input: HostChatCancelInput) -> Result<bool, HostChatControlError> {
        let recover: fn(&PeerOperationError) -> Option<Value> =
            |err| (err.remote_code.as_deref() == Some("run_gone")).then(|| json!({ "cancelRequested": false }));
        let val = self
            .mutate(
                HostChatCapability::Cancel,
                json!({
                    "operation": "runCancel",
                    "resourceId": input.run_id,
                    "body": {},
                    "idempotencyKey": input.idempotency_key.unwrap_or_else(mint_peer_idempotency_key)
                }),
                Some(recover),
                input.saved_intent == Some(true),
            )
            .await?;
        Ok(val.get("cancelRequested").and_then(Value::as_bool) == Some(true))
    }

    async fn respond_approval(
        &self,
        _chat_id: &str,
        input: HostChatApprovalInput,
    ) -> Result<HostChatApprovalResult, HostChatControlError> {
        let run_id = input
            .run_id
            .filter(|s| !s.is_empty())
            .ok_or_else(|| HostChatControlError::new("invalid", "This approval is no longer attached to a run."))?;
        let mut body = Map::new();
        body.insert("decision".into(), json!(input.decision));
        if input.decision == "allow"
            && let Some(scope) = input.scope
        {
            body.insert("scope".into(), json!(scope.as_str()));
        }
        let recover: fn(&PeerOperationError) -> Option<Value> = |err| {
            if err.remote_code.as_deref() == Some("approval_resolved") {
                Some(json!({
                    "elsewhere": true,
                    "decision": err.details.as_ref().and_then(|d| d.decision.clone())
                }))
            } else {
                None
            }
        };
        let val = self
            .mutate(
                HostChatCapability::RespondApproval,
                json!({
                    "operation": "runRespondApproval",
                    "resourceId": run_id,
                    "itemId": input.approval_id,
                    "body": Value::Object(body),
                    "idempotencyKey": input.idempotency_key.unwrap_or_else(mint_peer_idempotency_key)
                }),
                Some(recover),
                input.saved_intent == Some(true),
            )
            .await?;
        if val.get("elsewhere").and_then(Value::as_bool) == Some(true) {
            let decision = val
                .get("decision")
                .and_then(Value::as_str)
                .filter(|s| matches!(*s, "allow" | "deny"))
                .map(str::to_owned);
            return Ok(HostChatApprovalResult::Elsewhere { decision });
        }
        Ok(HostChatApprovalResult::Applied)
    }

    async fn answer_question(
        &self,
        _chat_id: &str,
        input: HostChatQuestionInput,
    ) -> Result<HostChatQuestionResult, HostChatControlError> {
        let run_id = input
            .run_id
            .filter(|s| !s.is_empty())
            .ok_or_else(|| HostChatControlError::new("invalid", "This question is no longer attached to a run."))?;
        let answers: Vec<Value> = if input.response.cancelled {
            Vec::new()
        } else {
            input
                .response
                .answers
                .iter()
                .map(|a| match a {
                    aiden_composer_core::ask_user_question::AskUserQuestionAnswer::Option {
                        question_index,
                        answer,
                    } => json!({ "questionIndex": question_index, "kind": "option", "answer": answer }),
                    aiden_composer_core::ask_user_question::AskUserQuestionAnswer::Custom {
                        question_index,
                        answer,
                    } => json!({ "questionIndex": question_index, "kind": "custom", "answer": answer }),
                    aiden_composer_core::ask_user_question::AskUserQuestionAnswer::Multi {
                        question_index,
                        selected,
                    } => json!({ "questionIndex": question_index, "kind": "multi", "selected": selected }),
                })
                .collect()
        };
        let recover: fn(&PeerOperationError) -> Option<Value> = |err| {
            if err.remote_code.as_deref() == Some("question_already_resolved") {
                let outcome = if err.details.as_ref().and_then(|d| d.outcome.as_deref()) == Some("expired") {
                    "expired"
                } else {
                    "elsewhere"
                };
                Some(json!({ "outcome": outcome }))
            } else {
                None
            }
        };
        let val = self
            .mutate(
                HostChatCapability::AnswerQuestion,
                json!({
                    "operation": "runRespondQuestion",
                    "resourceId": run_id,
                    "itemId": input.prompt_id,
                    "body": { "cancelled": input.response.cancelled, "answers": answers },
                    "idempotencyKey": input.idempotency_key.unwrap_or_else(mint_peer_idempotency_key)
                }),
                Some(recover),
                input.saved_intent == Some(true),
            )
            .await?;
        let status = val
            .get("outcome")
            .and_then(Value::as_str)
            .filter(|s| matches!(*s, "answered" | "expired" | "elsewhere"))
            .map(str::to_owned);
        Ok(HostChatQuestionResult { status })
    }

    async fn submit_input(
        &self,
        _chat_id: &str,
        input: HostChatInput,
    ) -> Result<ChatRunInputAdmissionResult, HostChatControlError> {
        let val = self
            .mutate(
                HostChatCapability::Steer,
                json!({
                    "operation": "runInputs",
                    "resourceId": input.run_id,
                    "body": { "mode": input.mode.as_str(), "text": input.text },
                    "idempotencyKey": input.idempotency_key.unwrap_or_else(mint_peer_idempotency_key)
                }),
                None,
                input.saved_intent == Some(true),
            )
            .await?;
        let queue =
            val.get("queue").and_then(Value::as_str).filter(|s| matches!(*s, "steer" | "follow-up")).map(str::to_owned);
        let reason = val
            .get("reason")
            .and_then(Value::as_str)
            .filter(|s| matches!(*s, "run_not_active" | "cancelled" | "capacity" | "invalid"))
            .map(str::to_owned);
        let message_id = non_empty_str(val.get("messageId"));
        Ok(ChatRunInputAdmissionResult {
            admitted: val.get("status").and_then(Value::as_str) == Some("admitted"),
            committed: val.get("committed").and_then(Value::as_bool) == Some(true),
            queue,
            reason,
            message_id,
        })
    }

    async fn rename(&self, chat_id: &str, input: HostChatRenameInput) -> Result<(), HostChatControlError> {
        let revision = input
            .revision
            .filter(|s| !s.is_empty())
            .ok_or_else(|| HostChatControlError::new("invalid", "Load the chat before renaming it."))?;
        self.guarded(chat_id, || {
            self.mutate(
                HostChatCapability::Rename,
                json!({
                    "operation": "renameChat",
                    "resourceId": chat_id,
                    "body": { "title": input.title },
                    "revision": revision
                }),
                None,
                false,
            )
        })
        .await?;
        self.chat_changed(chat_id);
        Ok(())
    }

    async fn remove(&self, chat_id: &str, revision: Option<&str>) -> Result<(), HostChatControlError> {
        let revision = revision
            .filter(|s| !s.is_empty())
            .ok_or_else(|| HostChatControlError::new("invalid", "Load the chat before deleting it."))?
            .to_owned();
        self.guarded(chat_id, || {
            self.mutate(
                HostChatCapability::Remove,
                json!({ "operation": "deleteChat", "resourceId": chat_id, "revision": revision }),
                None,
                false,
            )
        })
        .await?;
        Ok(())
    }

    fn supports_upload_attachment(&self) -> bool {
        true
    }

    async fn upload_attachment(
        &self,
        chat_id: &str,
        upload: HostChatAttachmentUpload,
    ) -> Option<Result<HostStagedAttachment, HostChatControlError>> {
        let fallback_name = upload.name().to_owned();
        let body = serde_json::to_value(&upload).unwrap_or(Value::Null);
        let res = self
            .mutate(
                HostChatCapability::Attach,
                json!({ "operation": "uploadAttachment", "resourceId": chat_id, "body": body }),
                None,
                false,
            )
            .await
            .and_then(|val| {
                let id = non_empty_str(val.get("id"));
                let size = val.get("size").and_then(Value::as_u64);
                match (id, size) {
                    (Some(id), Some(size)) => Ok(HostStagedAttachment {
                        id,
                        name: non_empty_str(val.get("name")).unwrap_or(fallback_name),
                        size,
                    }),
                    _ => Err(HostChatControlError::new("invalid_response", "That computer's answer was incomplete.")),
                }
            });
        Some(res)
    }

    async fn remove_attachment(&self, chat_id: &str, attachment_id: &str) -> Result<(), HostChatControlError> {
        self.mutate(
            HostChatCapability::Attach,
            json!({ "operation": "removeAttachment", "resourceId": chat_id, "itemId": attachment_id }),
            None,
            false,
        )
        .await
        .map(|_| ())
    }

    async fn fork(
        &self,
        chat_id: &str,
        input: HostChatForkInput,
    ) -> Option<Result<HostForkedChat, HostChatControlError>> {
        let mut body = Map::new();
        body.insert("messageId".into(), json!(input.message_id));
        body.insert("position".into(), json!(input.position));
        let cap = if let Some(summary) = &input.summary {
            let mut s = Map::new();
            if let Some(instructions) = &summary.instructions {
                s.insert("focus".into(), json!(instructions));
            }
            body.insert("summary".into(), Value::Object(s));
            HostChatCapability::ForkSummary
        } else {
            HostChatCapability::Fork
        };
        let res = self
            .guarded(chat_id, || {
                self.mutate(
                    cap,
                    json!({
                        "operation": "forkChat",
                        "resourceId": chat_id,
                        "body": Value::Object(body),
                        "revision": input.revision,
                        "idempotencyKey": input.idempotency_key
                    }),
                    None,
                    input.saved_intent == Some(true),
                )
            })
            .await
            .and_then(|val| self.shaped(map_host_forked_chat(&val)));
        Some(res)
    }

    async fn fork_summary(&self, chat_id: &str, action: &str) -> Option<Result<HostChatLineage, HostChatControlError>> {
        let op_name = if action == "retry" { "forkSummaryRetry" } else { "forkSummarySkip" };
        let res = self
            .guarded(chat_id, || {
                self.mutate(
                    HostChatCapability::ForkSummary,
                    json!({ "operation": op_name, "resourceId": chat_id, "body": {} }),
                    None,
                    false,
                )
            })
            .await
            .and_then(|val| {
                self.chat_changed(chat_id);
                self.shaped(map_host_chat_lineage(&val))
            });
        Some(res)
    }

    async fn cancel_fork_summary(&self, chat_id: &str) -> Option<Result<bool, HostChatControlError>> {
        let res = self
            .guarded(chat_id, || {
                self.mutate(
                    HostChatCapability::ForkSummary,
                    json!({ "operation": "forkSummaryCancel", "resourceId": chat_id, "body": {} }),
                    None,
                    false,
                )
            })
            .await
            .map(|val| {
                self.chat_changed(chat_id);
                val.get("cancelled").and_then(Value::as_bool) == Some(true)
            });
        Some(res)
    }

    async fn fork_lineage(&self, chat_id: &str) -> Option<HostChatResult<HostChatLineage>> {
        Some(
            self.read_op(
                HostChatCapability::MessagesWindow,
                json!({ "operation": "chat", "resourceId": chat_id }),
                map_host_chat_lineage,
            )
            .await,
        )
    }

    async fn context_pressure(
        &self,
        chat_id: &str,
        model: Option<HostTurnModel>,
    ) -> Option<HostChatResult<Option<RemoteContextPressure>>> {
        let mut op = Map::new();
        op.insert("operation".into(), json!("contextPressure"));
        op.insert("resourceId".into(), json!(chat_id));
        if let Some(m) = model {
            op.insert("providerId".into(), json!(m.provider_id));
            op.insert("modelId".into(), json!(m.model_id));
        }
        Some(
            self.read_op(HostChatCapability::ContextPressure, Value::Object(op), |val| {
                map_host_context_pressure(val, chat_id)
            })
            .await,
        )
    }

    fn dispose(&self) {
        let off = {
            let mut inner = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            inner.disposed = true;
            inner.status_listeners.clear();
            inner.chat_listeners.clear();
            inner.off_host_state.take()
        };
        if let Some(f) = off {
            f();
        }
    }
}

#[async_trait]
impl crate::hosts::remote_new_chat::RemoteNewChatHost for RemoteHostAdapter {
    async fn create_chat(
        &self,
        input: HostNewChatInput,
        idempotency_key: String,
    ) -> Result<HostCreatedChat, HostChatControlError> {
        RemoteHostAdapter::create_chat(self, input, idempotency_key).await
    }

    async fn create_workspace(
        &self,
        body: HostWorkspaceCreate,
        idempotency_key: String,
    ) -> Result<HostCreatedWorkspace, HostChatControlError> {
        RemoteHostAdapter::create_workspace(self, body, idempotency_key).await
    }

    async fn create_bot_chat(
        &self,
        bot_id: &str,
        idempotency_key: String,
    ) -> Result<HostCreatedChat, HostChatControlError> {
        RemoteHostAdapter::create_bot_chat(self, bot_id, idempotency_key).await
    }

    async fn select_folder(&self, location: &str) -> Result<HostFolderSelection, HostChatControlError> {
        RemoteHostAdapter::select_folder(self, location).await
    }
}
