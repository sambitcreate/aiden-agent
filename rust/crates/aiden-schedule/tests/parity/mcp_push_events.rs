//! port-of: main/services/mcp-push-events.test.ts
//!
//! Listing and subscribing; the watches run in `codemode/triggers.rs`.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_schedule::mcp_push::{
    ListenerDispose, MCP_PUSH_EVENT_MAX_DATA_BYTES, MCP_PUSH_EVENTS_MAX_RESOURCES, McpLiveClientLike,
    McpPushEventEnvelope, McpPushEventKind, McpPushEventSubscription, McpRpcFailure, ScheduledTaskMcpEvent,
    SubscribeMcpPushEventOptions, list_mcp_push_events, subscribe_mcp_push_event,
};
use async_trait::async_trait;
use serde_json::{Value, json};

type Handler = Arc<dyn Fn(Option<&Value>) -> Result<Value, McpRpcFailure> + Send + Sync>;
type NotificationListener = Arc<dyn Fn(Value) + Send + Sync>;
type CloseListener = Arc<dyn Fn() + Send + Sync>;

/// TS `FakeMcpClient`: a request without a handler is JSON-RPC "method not found".
pub struct FakeMcpClient {
    pub connected: AtomicBool,
    capabilities: Value,
    pub requests: Mutex<Vec<(String, Option<Value>)>>,
    handlers: Mutex<HashMap<String, Handler>>,
    /// How long the server takes for each answer.
    pub takes: Mutex<Duration>,
    next_id: AtomicU64,
    notifications: Arc<Mutex<Vec<(u64, String, NotificationListener)>>>,
    closes: Arc<Mutex<Vec<(u64, CloseListener)>>>,
}

impl FakeMcpClient {
    pub fn new(capabilities: Value) -> Arc<Self> {
        Arc::new(Self {
            connected: AtomicBool::new(true),
            capabilities,
            requests: Mutex::default(),
            handlers: Mutex::default(),
            takes: Mutex::default(),
            next_id: AtomicU64::new(1),
            notifications: Arc::default(),
            closes: Arc::default(),
        })
    }

    pub fn answers(
        &self,
        method: &str,
        handler: impl Fn(Option<&Value>) -> Result<Value, McpRpcFailure> + Send + Sync + 'static,
    ) {
        self.handlers.lock().unwrap().insert(method.to_owned(), Arc::new(handler));
    }

    pub fn notify(&self, method: &str, params: Value) {
        let listeners: Vec<NotificationListener> = self
            .notifications
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, wanted, _)| wanted == method)
            .map(|(_, _, listener)| Arc::clone(listener))
            .collect();
        for listener in listeners {
            listener(params.clone());
        }
    }

    pub fn close(&self) {
        self.connected.store(false, Ordering::SeqCst);
        let listeners: Vec<CloseListener> =
            self.closes.lock().unwrap().iter().map(|(_, listener)| Arc::clone(listener)).collect();
        for listener in listeners {
            listener();
        }
    }

    /// Notification and close listeners still attached.
    pub fn listeners(&self) -> (usize, usize) {
        (self.notifications.lock().unwrap().len(), self.closes.lock().unwrap().len())
    }

    fn requests(&self) -> Vec<(String, Option<Value>)> {
        self.requests.lock().unwrap().clone()
    }
}

#[async_trait]
impl McpLiveClientLike for FakeMcpClient {
    fn is_connected(&self) -> bool {
        self.connected.load(Ordering::SeqCst)
    }

    fn server_capabilities(&self) -> Option<Value> {
        Some(self.capabilities.clone())
    }

    async fn request(&self, method: &str, params: Option<Value>, _timeout: Duration) -> Result<Value, McpRpcFailure> {
        self.requests.lock().unwrap().push((method.to_owned(), params.clone()));
        let takes = *self.takes.lock().unwrap();
        if !takes.is_zero() {
            tokio::time::sleep(takes).await;
        }
        let handler = self.handlers.lock().unwrap().get(method).cloned();
        match handler {
            Some(handler) => handler(params.as_ref()),
            None => Err(McpRpcFailure { code: Some(-32601), message: format!("No handler for {method}") }),
        }
    }

    fn on_notification(&self, method: &str, listener: NotificationListener) -> ListenerDispose {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        self.notifications.lock().unwrap().push((id, method.to_owned(), listener));
        let list = Arc::clone(&self.notifications);
        Box::new(move || list.lock().unwrap().retain(|(entry, _, _)| *entry != id))
    }

    fn on_close(&self, listener: CloseListener) -> ListenerDispose {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        self.closes.lock().unwrap().push((id, listener));
        let list = Arc::clone(&self.closes);
        Box::new(move || list.lock().unwrap().retain(|(entry, _)| *entry != id))
    }
}

struct Subscribed {
    subscription: Result<McpPushEventSubscription, String>,
    received: Arc<Mutex<Vec<McpPushEventEnvelope>>>,
    closed: Arc<Mutex<Vec<String>>>,
    now: Arc<AtomicI64>,
}

async fn subscribe(client: &Arc<FakeMcpClient>, trigger: ScheduledTaskMcpEvent, cursor: Option<&str>) -> Subscribed {
    let received: Arc<Mutex<Vec<McpPushEventEnvelope>>> = Arc::default();
    let closed: Arc<Mutex<Vec<String>>> = Arc::default();
    let now = Arc::new(AtomicI64::new(1_700_000_000_000));
    let (sink, closes, clock) = (Arc::clone(&received), Arc::clone(&closed), Arc::clone(&now));
    let client: Arc<dyn McpLiveClientLike> = client.clone();
    let subscription = subscribe_mcp_push_event(SubscribeMcpPushEventOptions {
        task_id: "task-1".into(),
        trigger,
        client,
        cursor: cursor.map(str::to_owned),
        on_event: Arc::new(move |envelope| sink.lock().unwrap().push(envelope)),
        on_closed: Arc::new(move |reason| closes.lock().unwrap().push(reason.to_owned())),
        now: Arc::new(move || clock.load(Ordering::SeqCst)),
    })
    .await;
    Subscribed { subscription, received, closed, now }
}

fn event(server_id: &str, event: &str, resource_uri: Option<&str>, args: Option<Value>) -> ScheduledTaskMcpEvent {
    ScheduledTaskMcpEvent {
        server_id: server_id.into(),
        event: event.into(),
        resource_uri: resource_uri.map(str::to_owned),
        args: args.and_then(|args| args.as_object().cloned()),
    }
}

/// ts: listMcpPushEvents lists subscribable resources (capped at 50), listChanged notifications, and custom events/list
#[tokio::test]
async fn listing_caps_resources_at_50_and_names_list_changed_and_custom_events() {
    let client = FakeMcpClient::new(json!({
        "resources": { "subscribe": true, "listChanged": true },
        "tools": { "listChanged": true },
        "prompts": { "listChanged": true }
    }));
    client.answers("resources/list", |params| {
        let second = params.and_then(|params| params.get("cursor")) == Some(&json!("p2"));
        let from = if second { 30 } else { 0 };
        let resources: Vec<Value> = (from..from + 30)
            .map(|i| json!({ "uri": format!("file:///item-{i}"), "name": format!("Item {i}") }))
            .collect();
        Ok(if second {
            json!({ "resources": resources })
        } else {
            json!({ "resources": resources, "nextCursor": "p2" })
        })
    });
    client.answers("events/list", |_| {
        Ok(json!({ "events": [
            { "name": "github.pr.opened", "description": "Pull request opened",
              "argsSchema": { "type": "object", "properties": { "repo": { "type": "string" } } } },
            { "event": "github.check.failed", "description": "CI check failed" }
        ] }))
    });

    let events = list_mcp_push_events("github", client.as_ref()).await.unwrap();
    let of = |kind| events.iter().filter(|event| event.kind == kind).collect::<Vec<_>>();
    let resources = of(McpPushEventKind::ResourceUpdated);
    assert_eq!(resources.len(), MCP_PUSH_EVENTS_MAX_RESOURCES);
    assert_eq!(resources[0].event, "notifications/resources/updated");
    assert_eq!(resources[0].resource_uri.as_deref(), Some("file:///item-0"));
    assert_eq!(resources[0].description.as_deref(), Some("Resource update notification for Item 0."));
    assert_eq!(resources[49].resource_uri.as_deref(), Some("file:///item-49"));
    assert_eq!(
        of(McpPushEventKind::ListChanged).iter().map(|event| event.event.as_str()).collect::<Vec<_>>(),
        [
            "notifications/tools/list_changed",
            "notifications/resources/list_changed",
            "notifications/prompts/list_changed"
        ]
    );
    let custom = of(McpPushEventKind::Custom);
    assert_eq!(custom.len(), 2);
    assert_eq!(custom[0].event, "github.pr.opened");
    assert_eq!(
        custom[0].args_schema.clone().map(Value::Object),
        Some(json!({ "type": "object", "properties": { "repo": { "type": "string" } } }))
    );
    assert_eq!(custom[1].event, "github.check.failed");
}

/// ts: listMcpPushEvents silently ignores events/list method-not-found and skips disconnected clients
#[tokio::test]
async fn listing_ignores_a_missing_events_list_and_never_asks_a_disconnected_server() {
    let client = FakeMcpClient::new(json!({ "resources": { "subscribe": true }, "tools": { "listChanged": true } }));
    client.answers("resources/list", |_| Ok(json!({ "resources": [] })));
    let events = list_mcp_push_events("docs", client.as_ref()).await.unwrap();
    assert_eq!(
        events.iter().map(|event| (event.event.as_str(), event.requires_resource_uri)).collect::<Vec<_>>(),
        [("notifications/resources/updated", Some(true)), ("notifications/tools/list_changed", None)]
    );

    let closed = FakeMcpClient::new(json!({ "tools": { "listChanged": true } }));
    closed.connected.store(false, Ordering::SeqCst);
    assert!(list_mcp_push_events("closed-srv", closed.as_ref()).await.unwrap().is_empty());
    assert!(closed.requests().is_empty());
}

/// ts: subscribeMcpPushEvent handles resource subscription, URI filtering, and unsubscribe cleanup
#[tokio::test]
async fn a_resource_subscription_filters_by_uri_and_cleans_up_once() {
    let client = FakeMcpClient::new(json!({ "resources": { "subscribe": true } }));
    client.answers("resources/subscribe", |_| Ok(json!({})));
    client.answers("resources/unsubscribe", |_| Ok(json!({})));
    let trigger = event("notes", "notifications/resources/updated", Some("notes:///daily"), None);
    let on = subscribe(&client, trigger, None).await;
    let subscription = on.subscription.unwrap();
    assert_eq!(client.requests(), [("resources/subscribe".into(), Some(json!({ "uri": "notes:///daily" })))]);

    client.notify("notifications/resources/updated", json!({ "uri": "notes:///other" }));
    // A notice that doesn't say which resource it is about is not ours.
    client.notify("notifications/resources/updated", json!({}));
    assert!(on.received.lock().unwrap().is_empty());

    on.now.fetch_add(500, Ordering::SeqCst);
    client.notify("notifications/resources/updated", json!({ "uri": "notes:///daily", "version": 3 }));
    {
        let received = on.received.lock().unwrap();
        assert_eq!(received.len(), 1);
        assert_eq!(received[0].server_id, "notes");
        assert_eq!(received[0].method, "notifications/resources/updated");
        assert_eq!(received[0].resource_uri.as_deref(), Some("notes:///daily"));
        assert_eq!(received[0].timestamp, 1_700_000_000_500);
        assert_eq!(received[0].data, json!({ "uri": "notes:///daily", "version": 3 }));
    }

    subscription.unsubscribe().await;
    subscription.unsubscribe().await;
    assert_eq!(client.listeners(), (0, 0));
    assert_eq!(client.requests()[1..], [("resources/unsubscribe".into(), Some(json!({ "uri": "notes:///daily" })))]);
    client.notify("notifications/resources/updated", json!({ "uri": "notes:///daily" }));
    assert_eq!(on.received.lock().unwrap().len(), 1);
}

/// ts: subscribeMcpPushEvent handles custom events with cursor, data 32 KiB cap, and onClose
#[tokio::test]
async fn a_custom_event_resumes_from_its_cursor_bounds_its_data_and_reports_a_close() {
    let client = FakeMcpClient::new(json!({}));
    client.answers("events/subscribe", |_| Ok(json!({ "subscriptionId": "sub-42" })));
    client.answers("events/unsubscribe", |_| Ok(json!({})));
    let trigger = event("linear", "issue.updated", None, Some(json!({ "team": "ENG" })));
    let on = subscribe(&client, trigger, Some("cur-10")).await;
    let subscription = on.subscription.unwrap();
    assert_eq!(
        client.requests(),
        [(
            "events/subscribe".into(),
            Some(json!({ "event": "issue.updated", "args": { "team": "ENG" }, "cursor": "cur-10" }))
        )]
    );

    client.notify(
        "issue.updated",
        json!({ "id": "evt-11", "cursor": "cur-11", "timestamp": 1_700_000_100_000_i64, "issue": { "key": "ENG-9" } }),
    );
    client.notify(
        "notifications/events/deliver",
        json!({
            "subscriptionId": "sub-42", "event": "issue.updated", "cursor": "cur-12",
            "data": { "body": "x".repeat(48 * 1024) }
        }),
    );
    client.notify(
        "notifications/events/deliver",
        json!({ "subscriptionId": "sub-other", "event": "issue.updated", "data": { "ignored": true } }),
    );
    // Someone else's event, without a subscription of ours.
    client.notify("notifications/events/deliver", json!({ "event": "issue.closed", "data": {} }));
    {
        let received = on.received.lock().unwrap();
        assert_eq!(received.len(), 2);
        assert_eq!((received[0].id.as_str(), received[0].cursor.as_deref()), ("evt-11", Some("cur-11")));
        assert_eq!(received[0].timestamp, 1_700_000_100_000);
        assert_eq!((received[1].id.as_str(), received[1].cursor.as_deref()), ("cursor:cur-12", Some("cur-12")));
        assert_eq!(received[1].truncated, Some(true));
        assert_eq!(received[1].data["_truncated"], json!(true));
        assert!(received[1].data["originalBytes"].as_u64().unwrap() > 48 * 1024);
        assert!(received[1].data.to_string().len() <= MCP_PUSH_EVENT_MAX_DATA_BYTES);
    }

    client.close();
    assert_eq!(*on.closed.lock().unwrap(), ["MCP server connection closed."]);
    assert_eq!(client.listeners(), (0, 0));
    subscription.unsubscribe().await;
    assert_eq!(client.requests().len(), 1);
}

/// `events/unsubscribe` names the event and the subscription (`subscribeMcpPushEvent` unsubscribe).
#[tokio::test]
async fn ending_a_custom_subscription_names_the_event() {
    let client = FakeMcpClient::new(json!({}));
    client.answers("events/subscribe", |_| Ok(json!({ "subscriptionId": "sub-1" })));
    let on = subscribe(&client, event("srv", "alert.fired", None, None), None).await;
    on.subscription.unwrap().unsubscribe().await;
    assert_eq!(
        client.requests()[1],
        ("events/unsubscribe".into(), Some(json!({ "event": "alert.fired", "subscriptionId": "sub-1" })))
    );
}

/// ts: subscribeMcpPushEvent cleans up listeners if subscribe RPC rejects
#[tokio::test]
async fn a_refused_subscription_leaves_no_listener() {
    let refused = |_: Option<&Value>| Err(McpRpcFailure { code: None, message: "Unauthorized subscription".into() });
    let client = FakeMcpClient::new(json!({}));
    client.answers("events/subscribe", refused);
    let on = subscribe(&client, event("srv", "secret.event", None, None), None).await;
    assert!(on.subscription.err().unwrap().contains("Unauthorized subscription"));
    assert_eq!(client.listeners(), (0, 0));

    // A custom event needs `events/subscribe`; only a plain notification can arrive without it.
    let silent = FakeMcpClient::new(json!({}));
    assert!(subscribe(&silent, event("srv", "secret.event", None, None), None).await.subscription.is_err());
    let passive = subscribe(&silent, event("srv", "notifications/custom", None, None), None).await;
    assert!(passive.subscription.is_ok());
    silent.notify("notifications/custom", json!({ "n": 1 }));
    assert_eq!(passive.received.lock().unwrap().len(), 1);
}

/// ts: createListMcpEventsTool returns list_mcp_events AgentTool inspecting only connected servers
#[tokio::test]
async fn the_agent_lists_the_events_of_connected_servers_only() {
    use aiden_schedule::mcp_push::events_tool::{ConnectedMcpServer, list_connected_mcp_events};
    let alpha = FakeMcpClient::new(json!({ "tools": { "listChanged": true } }));
    let beta = FakeMcpClient::new(json!({ "resources": { "subscribe": true } }));
    beta.answers("resources/list", |_| Ok(json!({ "resources": [{ "uri": "db://orders", "name": "Orders" }] })));
    let connected = || {
        let server = |id: &str, name: &str, client: &Arc<FakeMcpClient>| ConnectedMcpServer {
            id: id.to_owned(),
            name: name.to_owned(),
            client: Arc::clone(client) as _,
        };
        vec![server("alpha", "Alpha", &alpha), server("beta", "Beta", &beta)]
    };
    let all = list_connected_mcp_events(&json!({}), connected()).await;
    assert_eq!(
        all["servers"],
        json!([{ "serverId": "alpha", "name": "Alpha" }, { "serverId": "beta", "name": "Beta" }])
    );
    assert_eq!(all["events"].as_array().unwrap().len(), 2);
    assert_eq!(all["events"][0]["event"], "notifications/tools/list_changed");
    assert_eq!(all["events"][1]["resourceUri"], "db://orders");
    let one = list_connected_mcp_events(&json!({ "serverId": " beta " }), connected()).await;
    assert_eq!(one["events"].as_array().unwrap().len(), 1);
    assert_eq!(one["events"][0]["serverId"], "beta");
    let missing = list_connected_mcp_events(&json!({ "serverId": "gamma" }), connected()).await;
    assert_eq!((&missing["connected"], &missing["events"]), (&json!(false), &json!([])));
}

/// ts: createListMcpEventsTool queries 6 connected servers with bounded concurrency 4, preserves target order, isolates errors, and stops on abort
///
/// The stop: `a_stopped_listing_ends_at_once_and_asks_no_further_server` in the desktop.
#[tokio::test(start_paused = true)]
async fn slow_servers_are_listed_together_and_answer_in_their_order() {
    use aiden_schedule::mcp_push::events_tool::{ConnectedMcpServer, list_connected_mcp_events};
    // The first server is the slowest, the third fails and the fifth waits for a free place.
    let servers: Vec<ConnectedMcpServer> = [400, 100, 200, 300, 100]
        .into_iter()
        .enumerate()
        .map(|(index, millis)| {
            let client = FakeMcpClient::new(json!({ "resources": { "subscribe": true } }));
            *client.takes.lock().unwrap() = Duration::from_millis(millis);
            client.answers("resources/list", move |_| match index {
                2 => Err(McpRpcFailure { code: Some(-32000), message: "Down for now".to_owned() }),
                _ => Ok(json!({ "resources": [{ "uri": format!("db://{index}"), "name": "Rows" }] })),
            });
            ConnectedMcpServer { id: format!("srv-{index}"), name: String::new(), client: client as _ }
        })
        .collect();
    let began = tokio::time::Instant::now();
    let all = list_connected_mcp_events(&json!({}), servers).await;
    assert_eq!(began.elapsed().as_millis(), 800, "the slowest server's two answers, not everyone's");
    let column = |list: &str, key: &str| -> Vec<Value> {
        all[list].as_array().unwrap().iter().map(|row| row[key].clone()).collect()
    };
    let ids = json!(["srv-0", "srv-1", "srv-2", "srv-3", "srv-4"]);
    assert_eq!((json!(column("servers", "serverId")), json!(column("events", "serverId"))), (ids.clone(), ids));
    // The failing server still offers its one general event, and hides no other.
    assert_eq!(json!(column("events", "resourceUri")), json!(["db://0", "db://1", null, "db://3", "db://4"]), "{all}");
}
