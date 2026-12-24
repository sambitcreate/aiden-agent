//! MCP Push Events (`main/services/mcp-push-events.ts`, PR #1084):
//! inspect already-connected MCP servers for subscribable resources, `list_changed` notifications,
//! and experimental `events/list` streams, and maintain live subscriptions normalized into bounded
//! `McpPushEventEnvelope` records (`<= 32 KiB`). Never opens new MCP connections.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use crate::trigger::ScheduledTaskTrigger;

/// Maximum UTF-8 JSON bytes allowed for `McpPushEventEnvelope.data`.
pub const MCP_PUSH_EVENT_MAX_DATA_BYTES: usize = 32 * 1024;
/// Maximum concrete resources enumerated when a server supports `resources/subscribe`.
pub const MCP_PUSH_EVENTS_MAX_RESOURCES: usize = 50;
/// Maximum custom events enumerated from experimental `events/list`.
pub const MCP_PUSH_EVENTS_MAX_CUSTOM: usize = 50;
pub const MCP_PUSH_MAX_RESOURCE_PAGES: usize = 4;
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
        self.code == Some(JSON_RPC_METHOD_NOT_FOUND) || self.message.to_ascii_lowercase().contains("method not found")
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
    async fn request(&self, method: &str, params: Value) -> Result<Value, McpRpcFailure>;
    fn on_notification(&self, method: &str, listener: Arc<dyn Fn(Value) + Send + Sync>) -> ListenerDispose;
    fn on_close(&self, listener: Arc<dyn Fn() + Send + Sync>) -> ListenerDispose;
}

/// Bound a JSON event payload to [`MCP_PUSH_EVENT_MAX_DATA_BYTES`] (32 KiB UTF-8).
pub fn bound_event_data(raw: &Value) -> (Value, bool) {
    let serialized = serde_json::to_string(raw).unwrap_or_else(|_| "null".to_owned());
    if serialized.len() <= MCP_PUSH_EVENT_MAX_DATA_BYTES {
        return (raw.clone(), false);
    }
    let mut preview_len = (MCP_PUSH_EVENT_MAX_DATA_BYTES.saturating_sub(256)).min(serialized.len());
    while preview_len > 0 && !serialized.is_char_boundary(preview_len) {
        preview_len -= 1;
    }
    let summary = json!({
        "truncated": true,
        "originalBytes": serialized.len(),
        "preview": &serialized[..preview_len],
    });
    (summary, true)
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
        let mut cursor: Option<String> = None;
        let mut total_resources = 0usize;
        for _ in 0..MCP_PUSH_MAX_RESOURCE_PAGES {
            if total_resources >= MCP_PUSH_EVENTS_MAX_RESOURCES {
                break;
            }
            let params = match &cursor {
                Some(c) => json!({ "cursor": c }),
                None => json!({}),
            };
            let Ok(page) = client.request("resources/list", params).await else {
                break;
            };
            if let Some(items) = page.get("resources").and_then(Value::as_array) {
                for item in items {
                    if total_resources >= MCP_PUSH_EVENTS_MAX_RESOURCES {
                        break;
                    }
                    let Some(uri) = item.get("uri").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
                    else {
                        continue;
                    };
                    let name = item.get("name").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
                    let desc = item.get("description").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
                    add(McpPushEventDescriptor {
                        server_id: server_id.to_owned(),
                        event: RESOURCE_UPDATED_NOTIFICATION.to_owned(),
                        kind: McpPushEventKind::ResourceUpdated,
                        description: desc.map(str::to_owned),
                        resource_uri: Some(uri.to_owned()),
                        resource_name: name.map(str::to_owned),
                        args_schema: None,
                        requires_resource_uri: Some(true),
                    });
                    total_resources += 1;
                }
            }
            cursor = page
                .get("nextCursor")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            if cursor.is_none() {
                break;
            }
        }
        if total_resources == 0 {
            add(McpPushEventDescriptor {
                server_id: server_id.to_owned(),
                event: RESOURCE_UPDATED_NOTIFICATION.to_owned(),
                kind: McpPushEventKind::ResourceUpdated,
                description: Some("Notifies when a subscribed MCP resource changes.".to_owned()),
                resource_uri: None,
                resource_name: None,
                args_schema: None,
                requires_resource_uri: Some(true),
            });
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
    match client.request("events/list", json!({})).await {
        Ok(result) => {
            let list = result.get("events").and_then(Value::as_array).cloned().unwrap_or_default();
            let mut count = 0usize;
            for item in list {
                if count >= MCP_PUSH_EVENTS_MAX_CUSTOM {
                    break;
                }
                let Some(obj) = item.as_object() else { continue };
                let event_name = obj
                    .get("event")
                    .or_else(|| obj.get("name"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let Some(event_name) = event_name else { continue };
                let description = obj
                    .get("description")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                let args_schema =
                    obj.get("argsSchema").or_else(|| obj.get("inputSchema")).and_then(Value::as_object).cloned();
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
        Err(err) if err.is_method_not_found() => {}
        Err(_) => {}
    }

    Ok(descriptors)
}

/// Options for [`subscribe_mcp_push_event`].
pub struct SubscribeMcpPushEventOptions {
    pub task_id: String,
    pub server_id: String,
    pub event: String,
    pub resource_uri: Option<String>,
    pub args: Option<Map<String, Value>>,
    pub client: Arc<dyn McpLiveClientLike>,
    pub cursor: Option<String>,
    pub on_event: Arc<dyn Fn(McpPushEventEnvelope) + Send + Sync>,
    pub on_closed: Option<Arc<dyn Fn(Option<String>) + Send + Sync>>,
    pub now: Arc<dyn Fn() -> i64 + Send + Sync>,
}

impl SubscribeMcpPushEventOptions {
    /// Build options from a validated `ScheduledTaskTrigger::McpEvent`.
    pub fn from_trigger(
        task_id: String,
        trigger: &ScheduledTaskTrigger,
        client: Arc<dyn McpLiveClientLike>,
        cursor: Option<String>,
        on_event: Arc<dyn Fn(McpPushEventEnvelope) + Send + Sync>,
        on_closed: Option<Arc<dyn Fn(Option<String>) + Send + Sync>>,
        now: Arc<dyn Fn() -> i64 + Send + Sync>,
    ) -> Result<Self, String> {
        let ScheduledTaskTrigger::McpEvent { server_id, event, resource_uri, args, .. } = trigger else {
            return Err("Expected an mcp_event trigger.".to_owned());
        };
        Ok(Self {
            task_id,
            server_id: server_id.clone(),
            event: event.clone(),
            resource_uri: resource_uri.clone(),
            args: args.clone(),
            client,
            cursor,
            on_event,
            on_closed,
            now,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SubscribedMode {
    Resource,
    Custom,
    Passive,
}

/// Active push-event subscription handle with idempotent `unsubscribe()`.
pub struct McpPushEventSubscription {
    active: Arc<AtomicBool>,
    disposers: Mutex<Vec<ListenerDispose>>,
    client: Arc<dyn McpLiveClientLike>,
    mode: SubscribedMode,
    resource_uri: Option<String>,
    subscription_id: Option<String>,
}

impl McpPushEventSubscription {
    pub fn is_active(&self) -> bool {
        self.active.load(Ordering::SeqCst)
    }

    /// Idempotently detach all listeners and issue the matching MCP unsubscribe RPC if needed.
    pub async fn unsubscribe(&self) {
        if !self.active.swap(false, Ordering::SeqCst) {
            return;
        }
        let disposers: Vec<ListenerDispose> =
            std::mem::take(&mut *self.disposers.lock().unwrap_or_else(PoisonError::into_inner));
        for dispose in disposers {
            dispose();
        }
        if !self.client.is_connected() {
            return;
        }
        match self.mode {
            SubscribedMode::Resource => {
                if let Some(uri) = &self.resource_uri {
                    drop(self.client.request("resources/unsubscribe", json!({ "uri": uri })).await);
                }
            }
            SubscribedMode::Custom => {
                if let Some(id) = &self.subscription_id {
                    drop(self.client.request("events/unsubscribe", json!({ "subscriptionId": id })).await);
                }
            }
            SubscribedMode::Passive => {}
        }
    }
}

/// Subscribe to a push event stream on an ALREADY-CONNECTED MCP client.
/// Attaches notification & close listeners BEFORE issuing subscribe RPCs so early events are never lost.
pub async fn subscribe_mcp_push_event(
    options: SubscribeMcpPushEventOptions,
) -> Result<McpPushEventSubscription, String> {
    if !options.client.is_connected() {
        return Err(format!("MCP server \"{}\" is not connected.", options.server_id));
    }

    let active = Arc::new(AtomicBool::new(true));
    let seq = Arc::new(AtomicU64::new(0));
    let mut disposers: Vec<ListenerDispose> = Vec::new();

    let emit = {
        let active = Arc::clone(&active);
        let seq = Arc::clone(&seq);
        let task_id = options.task_id.clone();
        let server_id = options.server_id.clone();
        let default_uri = options.resource_uri.clone();
        let on_event = Arc::clone(&options.on_event);
        let now = Arc::clone(&options.now);
        Arc::new(move |method: &str, params: Value, payload_override: Option<Value>| {
            if !active.load(Ordering::SeqCst) {
                return;
            }
            let obj = params.as_object();
            let next_cursor = obj
                .and_then(|o| o.get("cursor"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty() && s.len() <= MAX_CURSOR_CHARS)
                .map(str::to_owned);
            let resource_uri = obj
                .and_then(|o| o.get("uri"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .or_else(|| default_uri.clone());
            let ts =
                obj.and_then(|o| o.get("timestamp")).and_then(Value::as_i64).filter(|&t| t > 0).unwrap_or_else(&*now);
            let n = seq.fetch_add(1, Ordering::SeqCst) + 1;
            let explicit_id = obj
                .and_then(|o| o.get("id").or_else(|| o.get("eventId")))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let raw_id = explicit_id.unwrap_or_else(|| match &next_cursor {
                Some(c) => format!("cursor:{c}"),
                None => format!("{task_id}:{n}:{:x}:{}", ts, &Uuid::new_v4().to_string()[..8]),
            });
            let id: String = raw_id.chars().take(MAX_EVENT_ID_CHARS).collect();
            let raw_data = payload_override.unwrap_or(params);
            let (data, truncated) = bound_event_data(&raw_data);
            let envelope = McpPushEventEnvelope {
                id,
                server_id: server_id.clone(),
                method: method.to_owned(),
                timestamp: ts,
                cursor: next_cursor,
                resource_uri,
                data,
                truncated: truncated.then_some(true),
            };
            on_event(envelope);
        })
    };

    // Attach close watcher before subscribe RPC.
    {
        let active = Arc::clone(&active);
        let on_closed = options.on_closed.clone();
        disposers.push(options.client.on_close(Arc::new(move || {
            if active.swap(false, Ordering::SeqCst)
                && let Some(cb) = &on_closed
            {
                cb(Some("MCP server disconnected.".to_owned()));
            }
        })));
    }

    let mode: SubscribedMode;
    let mut subscription_id: Option<String> = None;

    if options.event == RESOURCE_UPDATED_NOTIFICATION {
        let Some(uri) = options.resource_uri.clone() else {
            for d in disposers {
                d();
            }
            return Err("Subscribing to resource updates requires a resourceUri.".to_owned());
        };
        let target_uri = uri.clone();
        let emit_cb = Arc::clone(&emit);
        disposers.push(options.client.on_notification(
            RESOURCE_UPDATED_NOTIFICATION,
            Arc::new(move |params| {
                let incoming_uri = params.get("uri").and_then(Value::as_str);
                if incoming_uri.is_some_and(|u| u != target_uri) {
                    return;
                }
                emit_cb(RESOURCE_UPDATED_NOTIFICATION, params, None);
            }),
        ));
        if let Err(err) = options.client.request("resources/subscribe", json!({ "uri": uri })).await {
            active.store(false, Ordering::SeqCst);
            for d in disposers {
                d();
            }
            return Err(format!("Could not subscribe to resource \"{uri}\": {}", err.message));
        }
        mode = SubscribedMode::Resource;
    } else if LIST_CHANGED_NOTIFICATIONS.contains(&options.event.as_str()) {
        let method_name = options.event.clone();
        let emit_cb = Arc::clone(&emit);
        disposers.push(options.client.on_notification(
            &options.event,
            Arc::new(move |params| {
                emit_cb(&method_name, params, None);
            }),
        ));
        mode = SubscribedMode::Passive;
    } else {
        // Custom push event stream (listen on both direct notification method and `notifications/events/deliver`).
        let expected_event = options.event.clone();
        let emit_direct = Arc::clone(&emit);
        let event_direct = expected_event.clone();
        disposers.push(options.client.on_notification(
            &expected_event,
            Arc::new(move |params| {
                emit_direct(&event_direct, params, None);
            }),
        ));
        let emit_deliver = Arc::clone(&emit);
        let event_deliver = expected_event.clone();
        disposers.push(options.client.on_notification(
            CUSTOM_EVENT_DELIVER_NOTIFICATION,
            Arc::new(move |params| {
                let matches_event = params.get("event").and_then(Value::as_str).is_none_or(|ev| ev == event_deliver);
                if !matches_event {
                    return;
                }
                let payload = params.get("data").cloned();
                emit_deliver(&event_deliver, params, payload);
            }),
        ));

        let mut sub_params = Map::new();
        sub_params.insert("event".to_owned(), Value::String(expected_event.clone()));
        if let Some(args) = &options.args {
            sub_params.insert("args".to_owned(), Value::Object(args.clone()));
        }
        if let Some(cursor) = &options.cursor {
            sub_params.insert("cursor".to_owned(), Value::String(cursor.clone()));
        }
        match options.client.request("events/subscribe", Value::Object(sub_params)).await {
            Ok(res) => {
                subscription_id =
                    res.get("subscriptionId").or_else(|| res.get("id")).and_then(Value::as_str).map(str::to_owned);
                mode = SubscribedMode::Custom;
            }
            Err(err) if err.is_method_not_found() => {
                // Server emits the custom notification passively without `events/subscribe`.
                mode = SubscribedMode::Passive;
            }
            Err(err) => {
                active.store(false, Ordering::SeqCst);
                for d in disposers {
                    d();
                }
                return Err(format!("Could not subscribe to MCP event \"{}\": {}", expected_event, err.message));
            }
        }
    }

    Ok(McpPushEventSubscription {
        active,
        disposers: Mutex::new(disposers),
        client: options.client,
        mode,
        resource_uri: options.resource_uri,
        subscription_id,
    })
}
