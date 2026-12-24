//! MCP Push Events (`main/services/mcp-push-events.ts`, PR #1084):
//! inspect already-connected MCP servers for subscribable resources, `list_changed` notifications,
//! and experimental `events/list` streams, and maintain live subscriptions normalized into bounded
//! `McpPushEventEnvelope` records (`<= 32 KiB`). Never opens new MCP connections.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aiden_core::{utf16_len, utf16_prefix};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use crate::codemode_triggers::base36;
use crate::trigger::ScheduledTaskTrigger;

/// Maximum UTF-8 JSON bytes allowed for `McpPushEventEnvelope.data`.
pub const MCP_PUSH_EVENT_MAX_DATA_BYTES: usize = 32 * 1024;
/// Maximum concrete resources enumerated when a server supports `resources/subscribe`.
pub const MCP_PUSH_EVENTS_MAX_RESOURCES: usize = 50;
/// Maximum custom events enumerated from experimental `events/list`.
pub const MCP_PUSH_EVENTS_MAX_CUSTOM: usize = 50;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const UNSUBSCRIBE_TIMEOUT: Duration = Duration::from_secs(5);
const MCP_PUSH_MAX_RESOURCE_PAGES: usize = 4;
const MAX_CURSOR_CHARS: usize = 512;
const MAX_EVENT_ID_CHARS: usize = 180;
const JSON_RPC_METHOD_NOT_FOUND: i64 = -32601;

pub const LIST_MCP_EVENTS_TOOL_NAME: &str = "list_mcp_events";
pub const RESOURCE_UPDATED_NOTIFICATION: &str = "notifications/resources/updated";
pub const CUSTOM_EVENT_DELIVER_NOTIFICATION: &str = "notifications/events/deliver";
pub const LIST_CHANGED_NOTIFICATIONS: &[&str] =
    &["notifications/tools/list_changed", "notifications/resources/list_changed", "notifications/prompts/list_changed"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpPushEventKind {
    ResourceUpdated,
    ListChanged,
    Custom,
}

/// One push event or subscribable resource advertised by an already-connected MCP server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpPushEventDescriptor {
    pub server_id: String,
    pub event: String,
    pub kind: McpPushEventKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource_uri: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub args_schema: Option<Map<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requires_resource_uri: Option<bool>,
}

/// Normalized, bounded push event delivered to triggers and codemode filters.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpPushEventEnvelope {
    pub id: String,
    pub server_id: String,
    pub method: String,
    pub timestamp: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource_uri: Option<String>,
    pub data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub truncated: Option<bool>,
}

/// Error returned by [`McpLiveClientLike::request`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpRpcFailure {
    pub code: Option<i64>,
    pub message: String,
}

impl McpRpcFailure {
    pub fn is_method_not_found(&self) -> bool {
        let message = self.message.to_lowercase();
        self.code == Some(JSON_RPC_METHOD_NOT_FOUND)
            || ["method not found", "not implemented", "unknown method", "unsupported method"]
                .iter()
                .any(|phrase| message.contains(phrase))
    }
}

/// Disposable listener registration handle.
pub type ListenerDispose = Box<dyn FnOnce() + Send>;

/// Narrow trait matching an already-connected MCP client (`McpLiveClientLike`).
/// Never opens new connections or spawns transports.
#[async_trait]
pub trait McpLiveClientLike: Send + Sync {
    fn is_connected(&self) -> bool;
    fn server_capabilities(&self) -> Option<Value>;
    async fn request(&self, method: &str, params: Option<Value>, timeout: Duration) -> Result<Value, McpRpcFailure>;
    fn on_notification(&self, method: &str, listener: Arc<dyn Fn(Value) + Send + Sync>) -> ListenerDispose;
    fn on_close(&self, listener: Arc<dyn Fn() + Send + Sync>) -> ListenerDispose;
}

/// Bounds a JSON event payload to [`MCP_PUSH_EVENT_MAX_DATA_BYTES`]: a longer one becomes a small
/// object with its start (`boundEventData`).
fn bound_event_data(raw: Value) -> (Value, bool) {
    let serialized = raw.to_string();
    if serialized.len() <= MCP_PUSH_EVENT_MAX_DATA_BYTES {
        return (raw, false);
    }
    let original_bytes = serialized.len();
    let mut budget = MCP_PUSH_EVENT_MAX_DATA_BYTES - 256;
    loop {
        let mut end = budget;
        while !serialized.is_char_boundary(end) {
            end -= 1;
        }
        let wrapped = json!({ "_truncated": true, "originalBytes": original_bytes, "preview": &serialized[..end] });
        if wrapped.to_string().len() <= MCP_PUSH_EVENT_MAX_DATA_BYTES {
            return (wrapped, true);
        }
        match (budget * 4 / 5).checked_sub(64) {
            Some(smaller) => budget = smaller,
            None => return (json!({ "_truncated": true, "originalBytes": original_bytes }), true),
        }
    }
}

struct ListedResource {
    uri: String,
    name: String,
    description: Option<String>,
}

fn non_blank<'a>(record: &'a Value, key: &str) -> Option<&'a str> {
    record.get(key).and_then(Value::as_str).filter(|text| !text.trim().is_empty())
}

/// `fetchBoundedResources`: at most 50 resources over at most 4 pages.
async fn fetch_bounded_resources(client: &dyn McpLiveClientLike) -> Result<Vec<ListedResource>, McpRpcFailure> {
    let mut resources = Vec::new();
    let mut seen_cursors = HashSet::new();
    let mut cursor: Option<String> = None;
    for _ in 0..MCP_PUSH_MAX_RESOURCE_PAGES {
        let params = cursor.as_ref().map(|cursor| json!({ "cursor": cursor }));
        let page = client.request("resources/list", params, REQUEST_TIMEOUT).await?;
        for entry in page.get("resources").and_then(Value::as_array).into_iter().flatten() {
            let Some(uri) = non_blank(entry, "uri") else { continue };
            resources.push(ListedResource {
                uri: uri.to_owned(),
                name: non_blank(entry, "name").unwrap_or(uri).to_owned(),
                description: non_blank(entry, "description").map(|text| text.trim().to_owned()),
            });
            if resources.len() >= MCP_PUSH_EVENTS_MAX_RESOURCES {
                return Ok(resources);
            }
        }
        let next = page.get("nextCursor").and_then(Value::as_str).filter(|next| !next.is_empty()).map(str::to_owned);
        match next {
            Some(next) if seen_cursors.insert(next.clone()) => cursor = Some(next),
            _ => break,
        }
    }
    Ok(resources)
}

/// Discover push events advertised by an ALREADY-CONNECTED MCP server.
pub async fn list_mcp_push_events(
    server_id: &str,
    client: &dyn McpLiveClientLike,
) -> Result<Vec<McpPushEventDescriptor>, String> {
    if !client.is_connected() {
        return Ok(Vec::new());
    }
    let mut descriptors = Vec::new();
    let mut seen = HashSet::new();
    let mut add = |desc: McpPushEventDescriptor| {
        let key = format!("{}|{}|{}", desc.event, desc.resource_uri.as_deref().unwrap_or(""), desc.kind as u8);
        if seen.insert(key) {
            descriptors.push(desc);
        }
    };

    let caps = client.server_capabilities();
    let cap_bool = |section: &str, field: &str| -> bool {
        caps.as_ref().and_then(|c| c.get(section)).and_then(|s| s.get(field)).and_then(Value::as_bool) == Some(true)
    };

    // 1. Subscribable resources via `resources/subscribe` + `resources/list` (up to 50 across <= 4 pages).
    if cap_bool("resources", "subscribe") {
        // A page that fails hides the partial list, never the event itself.
        let resources = fetch_bounded_resources(client).await.unwrap_or_default();
        let mut resource_event = |uri: Option<String>, name: Option<String>, description: String| {
            add(McpPushEventDescriptor {
                server_id: server_id.to_owned(),
                event: RESOURCE_UPDATED_NOTIFICATION.to_owned(),
                kind: McpPushEventKind::ResourceUpdated,
                description: Some(description),
                resource_uri: uri,
                resource_name: name,
                args_schema: None,
                requires_resource_uri: Some(true),
            });
        };
        if resources.is_empty() {
            resource_event(None, None, "Notifies when a subscribed MCP resource changes.".to_owned());
        }
        for resource in resources {
            let description =
                resource.description.unwrap_or_else(|| format!("Resource update notification for {}.", resource.name));
            resource_event(Some(resource.uri), Some(resource.name), description);
        }
    }

    // 2. Standard listChanged notifications.
    if cap_bool("tools", "listChanged") {
        add(McpPushEventDescriptor {
            server_id: server_id.to_owned(),
            event: "notifications/tools/list_changed".to_owned(),
            kind: McpPushEventKind::ListChanged,
            description: Some("Notifies when this server's available tools change.".to_owned()),
            resource_uri: None,
            resource_name: None,
            args_schema: None,
            requires_resource_uri: None,
        });
    }
    if cap_bool("resources", "listChanged") {
        add(McpPushEventDescriptor {
            server_id: server_id.to_owned(),
            event: "notifications/resources/list_changed".to_owned(),
            kind: McpPushEventKind::ListChanged,
            description: Some("Notifies when this server's available resources change.".to_owned()),
            resource_uri: None,
            resource_name: None,
            args_schema: None,
            requires_resource_uri: None,
        });
    }
    if cap_bool("prompts", "listChanged") {
        add(McpPushEventDescriptor {
            server_id: server_id.to_owned(),
            event: "notifications/prompts/list_changed".to_owned(),
            kind: McpPushEventKind::ListChanged,
            description: Some("Notifies when this server's available prompts change.".to_owned()),
            resource_uri: None,
            resource_name: None,
            args_schema: None,
            requires_resource_uri: None,
        });
    }

    // 3. Experimental `events/list` (silently ignore method-not-found).
    match client.request("events/list", Some(json!({})), REQUEST_TIMEOUT).await {
        Ok(result) => {
            let list = result.get("events").and_then(Value::as_array).cloned().unwrap_or_default();
            let mut count = 0usize;
            for item in list {
                if count >= MCP_PUSH_EVENTS_MAX_CUSTOM {
                    break;
                }
                let Some(obj) = item.as_object() else { continue };
                let event_name = non_blank(&item, "event").or_else(|| non_blank(&item, "name"));
                let Some(event_name) = event_name.map(str::trim) else { continue };
                let description = obj
                    .get("description")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                let args_schema =
                    ["argsSchema", "inputSchema"].iter().find_map(|key| obj.get(*key)?.as_object()).cloned();
                add(McpPushEventDescriptor {
                    server_id: server_id.to_owned(),
                    event: event_name.to_owned(),
                    kind: McpPushEventKind::Custom,
                    description,
                    resource_uri: None,
                    resource_name: None,
                    args_schema,
                    requires_resource_uri: None,
                });
                count += 1;
            }
        }
        // An experimental method a server doesn't have hides nothing found above.
        Err(_) => {}
    }

    Ok(descriptors)
}

/// Options for [`subscribe_mcp_push_event`].
pub struct SubscribeMcpPushEventOptions {
    pub task_id: String,
    pub trigger: ScheduledTaskMcpEvent,
    pub client: Arc<dyn McpLiveClientLike>,
    pub cursor: Option<String>,
    pub on_event: Arc<dyn Fn(McpPushEventEnvelope) + Send + Sync>,
    pub on_closed: Arc<dyn Fn(&str) + Send + Sync>,
    pub now: Arc<dyn Fn() -> i64 + Send + Sync>,
}

/// The `mcp_event` trigger's own fields (`ScheduledTaskMcpEventTrigger`).
#[derive(Debug, Clone, PartialEq)]
pub struct ScheduledTaskMcpEvent {
    pub server_id: String,
    pub event: String,
    pub resource_uri: Option<String>,
    pub args: Option<Map<String, Value>>,
}

impl ScheduledTaskMcpEvent {
    pub fn of(trigger: &ScheduledTaskTrigger) -> Option<Self> {
        let ScheduledTaskTrigger::McpEvent { server_id, event, resource_uri, args, .. } = trigger else { return None };
        Some(Self {
            server_id: server_id.clone(),
            event: event.clone(),
            resource_uri: resource_uri.clone(),
            args: args.clone(),
        })
    }
}

/// What ending the subscription has to tell the server.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum SubscribedMode {
    Resource,
    Custom,
    #[default]
    Passive,
}

/// The part of a subscription its listeners share.
struct Shared {
    options: SubscribeMcpPushEventOptions,
    active: AtomicBool,
    seq: AtomicU64,
    disposers: Mutex<Vec<ListenerDispose>>,
    subscription_id: Mutex<Option<String>>,
}

impl Shared {
    fn is_active(&self) -> bool {
        self.active.load(Ordering::SeqCst)
    }

    fn keep(&self, dispose: ListenerDispose) {
        self.disposers.lock().unwrap_or_else(PoisonError::into_inner).push(dispose);
    }

    fn detach(&self) {
        let disposers = std::mem::take(&mut *self.disposers.lock().unwrap_or_else(PoisonError::into_inner));
        for dispose in disposers.into_iter().rev() {
            dispose();
        }
    }

    fn subscription_id(&self) -> Option<String> {
        self.subscription_id.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// `emitEnvelope`: the notification as one bounded event.
    fn emit(&self, method: &str, params: &Value, payload: Option<&Value>) {
        if !self.is_active() {
            return;
        }
        let trigger = &self.options.trigger;
        let text = |key: &str| params.get(key).and_then(Value::as_str);
        let cursor = text("cursor").filter(|cursor| !cursor.is_empty() && utf16_len(cursor) <= MAX_CURSOR_CHARS);
        let resource_uri =
            text("uri").filter(|uri| !uri.is_empty()).map(str::to_owned).or_else(|| trigger.resource_uri.clone());
        let now = (self.options.now)();
        let timestamp =
            params.get("timestamp").and_then(Value::as_f64).filter(|at| *at > 0.0).map_or(now, |at| at.floor() as i64);
        let seq = self.seq.fetch_add(1, Ordering::SeqCst) + 1;
        let explicit = ["id", "eventId"].iter().find_map(|key| non_blank(params, key)).map(str::trim);
        let id = match (explicit, cursor) {
            (Some(id), _) => id.to_owned(),
            (None, Some(cursor)) => format!("cursor:{cursor}"),
            (None, None) => format!(
                "{}:{seq}:{}:{}",
                self.options.task_id,
                base36(u64::try_from(now).unwrap_or(0)),
                &Uuid::new_v4().to_string()[..8]
            ),
        };
        let (data, truncated) = match payload.unwrap_or(params) {
            // A notification without params.
            Value::Null if payload.is_none() => (json!({}), false),
            raw => bound_event_data(raw.clone()),
        };
        (self.options.on_event)(McpPushEventEnvelope {
            id: utf16_prefix(&id, MAX_EVENT_ID_CHARS).to_owned(),
            server_id: trigger.server_id.clone(),
            method: method.to_owned(),
            timestamp,
            cursor: cursor.map(str::to_owned),
            resource_uri,
            data,
            truncated: truncated.then_some(true),
        });
    }

    /// Whether a notification that names a subscription names another one.
    fn names_other_subscription(&self, params: &Value) -> bool {
        match (self.subscription_id(), params.get("subscriptionId").and_then(Value::as_str)) {
            (Some(ours), Some(theirs)) => ours != theirs,
            _ => false,
        }
    }
}

/// A live subscription; [`Self::unsubscribe`] ends it once.
pub struct McpPushEventSubscription {
    shared: Arc<Shared>,
    mode: SubscribedMode,
}

impl McpPushEventSubscription {
    pub fn is_active(&self) -> bool {
        self.shared.is_active()
    }

    /// Detaches the listeners, then tells a server that is still connected (best effort).
    pub async fn unsubscribe(&self) {
        if self.shared.active.swap(false, Ordering::SeqCst) {
            self.shared.detach();
            self.unsubscribe_remote().await;
        }
    }

    async fn unsubscribe_remote(&self) {
        let options = &self.shared.options;
        if !options.client.is_connected() {
            return;
        }
        let trigger = &options.trigger;
        let (method, params) = match (self.mode, &trigger.resource_uri) {
            (SubscribedMode::Resource, Some(uri)) => ("resources/unsubscribe", json!({ "uri": uri })),
            (SubscribedMode::Custom, _) => {
                let mut params = json!({ "event": trigger.event });
                if let Some(id) = self.shared.subscription_id() {
                    params["subscriptionId"] = Value::String(id);
                }
                ("events/unsubscribe", params)
            }
            _ => return,
        };
        drop(options.client.request(method, Some(params), UNSUBSCRIBE_TIMEOUT).await);
    }
}

/// Subscribes to a push event stream on an ALREADY-CONNECTED MCP client.
///
/// Every listener is attached before the subscribe request, so an early event is never lost.
pub async fn subscribe_mcp_push_event(
    options: SubscribeMcpPushEventOptions,
) -> Result<McpPushEventSubscription, String> {
    let (client, trigger) = (Arc::clone(&options.client), options.trigger.clone());
    if !client.is_connected() {
        return Err(format!("MCP server \"{}\" is not connected.", trigger.server_id));
    }
    let cursor = options.cursor.clone();
    let shared = Arc::new(Shared {
        options,
        active: AtomicBool::new(true),
        seq: AtomicU64::new(0),
        disposers: Mutex::default(),
        subscription_id: Mutex::default(),
    });
    // The transport can go away while the request is under way.
    let closing = Arc::clone(&shared);
    shared.keep(client.on_close(Arc::new(move || {
        if closing.active.swap(false, Ordering::SeqCst) {
            closing.detach();
            (closing.options.on_closed)("MCP server connection closed.");
        }
    })));

    match attach(&shared, client.as_ref(), &trigger, cursor).await {
        Ok(mode) => {
            let subscription = McpPushEventSubscription { shared, mode };
            if !subscription.is_active() {
                // Closed meanwhile: a server that is still there must not keep an orphan.
                subscription.shared.detach();
                subscription.unsubscribe_remote().await;
            }
            Ok(subscription)
        }
        Err(failure) => {
            shared.active.store(false, Ordering::SeqCst);
            shared.detach();
            Err(failure.message)
        }
    }
}

async fn attach(
    shared: &Arc<Shared>,
    client: &dyn McpLiveClientLike,
    trigger: &ScheduledTaskMcpEvent,
    cursor: Option<String>,
) -> Result<SubscribedMode, McpRpcFailure> {
    let listen = |method: &str, on: Box<dyn Fn(&Shared, &Value) + Send + Sync>| {
        let listener = Arc::clone(shared);
        shared.keep(client.on_notification(method, Arc::new(move |params: Value| on(&listener, &params))));
    };

    if trigger.resource_uri.is_some() || trigger.event == RESOURCE_UPDATED_NOTIFICATION {
        let wanted = trigger.resource_uri.clone();
        listen(
            RESOURCE_UPDATED_NOTIFICATION,
            Box::new(move |shared, params| {
                if wanted.is_none() || params.get("uri").and_then(Value::as_str) == wanted.as_deref() {
                    shared.emit(RESOURCE_UPDATED_NOTIFICATION, params, None);
                }
            }),
        );
        let Some(uri) = &trigger.resource_uri else { return Ok(SubscribedMode::Passive) };
        client.request("resources/subscribe", Some(json!({ "uri": uri })), REQUEST_TIMEOUT).await?;
        return Ok(SubscribedMode::Resource);
    }

    let event = trigger.event.clone();
    listen(
        &trigger.event,
        Box::new(move |shared, params| {
            if !shared.names_other_subscription(params) {
                shared.emit(&event, params, None);
            }
        }),
    );
    if LIST_CHANGED_NOTIFICATIONS.contains(&trigger.event.as_str()) {
        return Ok(SubscribedMode::Passive);
    }
    if trigger.event != CUSTOM_EVENT_DELIVER_NOTIFICATION {
        let event = trigger.event.clone();
        listen(
            CUSTOM_EVENT_DELIVER_NOTIFICATION,
            Box::new(move |shared, params| {
                let named = params.get("event").and_then(Value::as_str);
                let ours = shared.subscription_id();
                let matches_subscription =
                    ours.is_some() && params.get("subscriptionId").and_then(Value::as_str) == ours.as_deref();
                if !params.is_object()
                    || (!matches_subscription && named != Some(event.as_str()))
                    || shared.names_other_subscription(params)
                {
                    return;
                }
                shared.emit(named.unwrap_or(&event), params, params.get("data"));
            }),
        );
    }
    let mut params = Map::new();
    params.insert("event".to_owned(), Value::String(trigger.event.clone()));
    if let Some(args) = &trigger.args {
        params.insert("args".to_owned(), Value::Object(args.clone()));
    }
    if let Some(cursor) = cursor {
        params.insert("cursor".to_owned(), Value::String(cursor));
    }
    match client.request("events/subscribe", Some(Value::Object(params)), REQUEST_TIMEOUT).await {
        Ok(result) => {
            let id = result.get("subscriptionId").and_then(Value::as_str).filter(|id| !id.is_empty());
            *shared.subscription_id.lock().unwrap_or_else(PoisonError::into_inner) = id.map(str::to_owned);
            Ok(SubscribedMode::Custom)
        }
        // A server may send the notification without a subscription.
        Err(error) if error.is_method_not_found() && trigger.event.starts_with("notifications/") => {
            Ok(SubscribedMode::Passive)
        }
        Err(error) => Err(error),
    }
}
