//! When page, script and connected-app watches are checked, and the open MCP connections that
//! tasks take push events from (`main/services/scheduled-task-triggers-main.ts`). The trigger
//! runtime times JavaScript watches and keeps the event streams itself.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aiden_chat_orchestration::mcp::McpManager;
use aiden_core::Clock;
use aiden_json::Value as AidenValue;
use aiden_mcp::rpc::{CallOptions, McpClient, McpErrorKind, McpRequester as _};
use aiden_schedule::mcp_events::{McpEventSubscribe, McpEventSubscription};
use aiden_schedule::mcp_push::{
    ListenerDispose, McpLiveClientLike, McpPushEventSubscription, McpRpcFailure, SubscribeMcpPushEventOptions,
    subscribe_mcp_push_event,
};
use aiden_schedule::service::ScheduleServiceCore;
use aiden_schedule::store::ScheduleStore;
use aiden_schedule::trigger::{ScheduledTaskTrigger, ScheduledTaskWatchSource};
use aiden_schedule::triggers_runtime::ScheduledTaskTriggers;
use async_trait::async_trait;
use serde_json::Value;
use tokio::sync::Notify;

const WATCH_IDLE_TICK: Duration = Duration::from_secs(15);

fn to_serde(value: &AidenValue) -> Value {
    serde_json::from_str(&aiden_json::to_string(value)).unwrap_or(Value::Null)
}

/// An already-connected [`McpClient`] as [`McpLiveClientLike`].
pub(crate) struct McpClientPushAdapter(pub(crate) Arc<McpClient>);

#[async_trait]
impl McpLiveClientLike for McpClientPushAdapter {
    fn is_connected(&self) -> bool {
        !self.0.is_closed()
    }

    fn server_capabilities(&self) -> Option<Value> {
        self.0.server_capabilities().as_ref().map(to_serde)
    }

    async fn request(&self, method: &str, params: Option<Value>, timeout: Duration) -> Result<Value, McpRpcFailure> {
        let params = params.and_then(|params| aiden_json::parse(&params.to_string()).ok());
        let options = CallOptions { timeout_ms: u64::try_from(timeout.as_millis()).ok(), ..CallOptions::default() };
        self.0.request(method, params, options).await.map(|value| to_serde(&value)).map_err(|error| {
            let code = match error.kind() {
                McpErrorKind::Protocol { code } => Some(*code),
                _ => None,
            };
            McpRpcFailure { code, message: error.message().to_owned() }
        })
    }

    fn on_notification(&self, method: &str, listener: Arc<dyn Fn(Value) + Send + Sync>) -> ListenerDispose {
        self.0.on_notification_removable(method, Arc::new(move |params: AidenValue| listener(to_serde(&params))))
    }

    fn on_close(&self, listener: Arc<dyn Fn() + Send + Sync>) -> ListenerDispose {
        self.0.on_close_removable(listener)
    }
}

/// Keeps a connection from being closed as idle until it is let go, once.
struct Hold {
    release: Box<dyn Fn() + Send + Sync>,
    released: AtomicBool,
}

impl Hold {
    fn let_go(&self) {
        if !self.released.swap(true, Ordering::SeqCst) {
            (self.release)();
        }
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        self.let_go();
    }
}

struct HeldSubscription {
    subscription: McpPushEventSubscription,
    hold: Arc<Hold>,
}

#[async_trait]
impl McpEventSubscription for HeldSubscription {
    async fn unsubscribe(&self) {
        self.subscription.unsubscribe().await;
        self.hold.let_go();
    }
}

/// `subscribeMcpEvent`: only a connection that is already open, which stays open while the task
/// listens to it. A server kept for some workspaces is never a task's.
pub(crate) async fn subscribe_open_connection(
    mcp: &Arc<McpManager>,
    subscribe: McpEventSubscribe,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
) -> Result<Option<Arc<dyn McpEventSubscription>>, String> {
    let McpEventSubscribe { task, event, cursor, on_event, on_closed } = subscribe;
    let server_id = event.server_id.clone();
    let usable =
        |server: &aiden_mcp::server::McpServer| server.id == server_id && server.enabled && !server.is_workspace_only();
    if !mcp.configured_servers().iter().any(usable) {
        return Ok(None);
    }
    let Some(client) = mcp.live_client_if_connected(&server_id) else { return Ok(None) };
    let Some(release) = mcp.retain_existing_connector(&server_id) else { return Ok(None) };
    let hold = Arc::new(Hold { release: Box::new(release), released: AtomicBool::new(false) });
    let held = Arc::clone(&hold);
    let subscription = subscribe_mcp_push_event(SubscribeMcpPushEventOptions {
        task_id: task.id,
        trigger: event,
        client: Arc::new(McpClientPushAdapter(client)),
        cursor,
        on_event,
        on_closed: Arc::new(move |reason| {
            held.let_go();
            on_closed(reason);
        }),
        now,
    })
    .await?;
    Ok(Some(Arc::new(HeldSubscription { subscription, hold })))
}

/// What [`drive_watches`] times.
pub(crate) struct WatchContext {
    pub(crate) triggers: Arc<ScheduledTaskTriggers>,
    pub(crate) core: Arc<ScheduleServiceCore>,
    pub(crate) store: Arc<ScheduleStore>,
    pub(crate) clock: Arc<dyn Clock>,
    /// A task was saved, removed or switched, or an MCP connection opened.
    pub(crate) rearm: Arc<Notify>,
}

/// How often a watch the desktop times is checked; `None` for a JavaScript watch and for any
/// other trigger.
fn watch_interval_ms(trigger: Option<&ScheduledTaskTrigger>) -> Option<u64> {
    let minutes = match trigger? {
        ScheduledTaskTrigger::Watch { source: ScheduledTaskWatchSource::Codemode { .. }, .. } => return None,
        ScheduledTaskTrigger::Watch { every_minutes, .. } | ScheduledTaskTrigger::Connector { every_minutes, .. } => {
            u64::from(*every_minutes)
        }
        _ => return None,
    };
    Some(minutes.max(1) * 60_000)
}

/// Starts the trigger runtime, re-arms it after every change, and checks page, script and
/// connected-app watches when they are due.
pub(crate) async fn drive_watches(ctx: WatchContext) {
    let in_flight: Arc<Mutex<HashSet<String>>> = Arc::default();
    let mut armed: HashMap<String, (String, u64)> = HashMap::new();
    ctx.triggers.start().await;
    loop {
        let mut next_due_at: Option<u64> = None;
        if ctx.core.is_globally_enabled().await && ctx.core.is_active().await {
            let now = u64::try_from(ctx.clock.now_ms()).unwrap_or(0);
            let mut seen = HashSet::new();
            for task in ctx.store.list().await {
                let Some(interval_ms) = watch_interval_ms(task.trigger.as_ref()) else { continue };
                if !task.enabled || task.bot_id.is_some() {
                    continue;
                }
                seen.insert(task.id.clone());
                let key = serde_json::to_string(&task.trigger).unwrap_or_default();
                if armed.get(&task.id).is_none_or(|(armed_key, _)| *armed_key != key) {
                    let routine = ctx.triggers.routine(&task.id).await;
                    let due = routine.and_then(|routine| routine.watch).and_then(|watch| watch.next_check_at);
                    armed.insert(task.id.clone(), (key, due.unwrap_or(now)));
                }
                let Some((_, due)) = armed.get_mut(&task.id) else { continue };
                if *due <= now && in_flight.lock().unwrap_or_else(PoisonError::into_inner).insert(task.id.clone()) {
                    *due = now.saturating_add(interval_ms);
                    let (triggers, in_flight, id) = (Arc::clone(&ctx.triggers), Arc::clone(&in_flight), task.id);
                    drop(tokio::spawn(async move {
                        let _outcome = triggers.check_now(&id).await;
                        in_flight.lock().unwrap_or_else(PoisonError::into_inner).remove(&id);
                    }));
                }
                if *due > now {
                    next_due_at = Some(next_due_at.map_or(*due, |next| next.min(*due)));
                }
            }
            armed.retain(|id, _| seen.contains(id));
        } else {
            armed.clear();
        }
        let now = u64::try_from(ctx.clock.now_ms()).unwrap_or(0);
        let wait = next_due_at
            .map_or(WATCH_IDLE_TICK, |due| Duration::from_millis(due.saturating_sub(now)).min(WATCH_IDLE_TICK));
        tokio::select! {
            () = super::wait_on_clock(ctx.clock.as_ref(), wait) => {}
            () = ctx.rearm.notified() => {
                ctx.triggers.rearm().await;
                armed.clear();
            }
        }
    }
}
