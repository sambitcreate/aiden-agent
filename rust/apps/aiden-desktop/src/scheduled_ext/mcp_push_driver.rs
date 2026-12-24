//! Desktop watch-interval driver (honoring `every_seconds`) and live MCP push event
//! subscription reconciler (`B2` + `B3`).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aiden_chat_orchestration::mcp::McpManager;
use aiden_config::stores::PortableConfigStores;
use aiden_core::Clock;
use aiden_json::Value as AidenValue;
use aiden_mcp::rpc::{CallOptions, McpClient, McpErrorKind, McpRequester as _};
use aiden_schedule::codemode::{
    ScheduledCodemodeEventInput, ScheduledCodemodeOutcome, ScheduledCodemodeRunOptions, run_scheduled_codemode_check,
};
use aiden_schedule::codemode_triggers::{
    TransactionalTriggerState, TriggerWakeAdmission, codemode_watch_interval_ms, format_codemode_wake_payload,
    format_mcp_event_payload, wake_delivered,
};
use aiden_schedule::mcp_push::{
    ListenerDispose, McpLiveClientLike, McpPushEventEnvelope, McpPushEventSubscription, McpRpcFailure,
    SubscribeMcpPushEventOptions, subscribe_mcp_push_event,
};
use aiden_schedule::notification_gate::{local_day_key, local_utc_offset_minutes};
use aiden_schedule::service::{ScheduleServiceCore, ScheduledRunTrigger};
use aiden_schedule::store::ScheduleStore;
use aiden_schedule::trigger::ScheduledTaskTrigger;
use aiden_schedule::triggers_runtime::ScheduledTaskTriggers;
use aiden_schedule::types::ScheduledTask;
use async_trait::async_trait;
use serde_json::Value;
use tokio::sync::Notify;

use crate::scheduled_ext::QuickJsScheduledCodemodeSandbox;
use crate::scheduled_ext::codemode_tools::{build_desktop_codemode_tools, complete_desktop_codemode_task};

const WATCH_IDLE_TICK: Duration = Duration::from_secs(15);

/// Adapter exposing an already-connected [`McpClient`] through [`McpLiveClientLike`].
pub struct McpClientPushAdapter {
    client: Arc<McpClient>,
}

impl McpClientPushAdapter {
    pub fn new(client: Arc<McpClient>) -> Self {
        Self { client }
    }
}

#[async_trait]
impl McpLiveClientLike for McpClientPushAdapter {
    fn is_connected(&self) -> bool {
        !self.client.is_closed()
    }

    fn server_capabilities(&self) -> Option<Value> {
        let caps = self.client.server_capabilities()?;
        serde_json::from_str(&aiden_json::to_string(&caps)).ok()
    }

    async fn request(&self, method: &str, params: Value) -> Result<Value, McpRpcFailure> {
        let params_text = serde_json::to_string(&params).unwrap_or_else(|_| "{}".to_owned());
        let aiden_params = aiden_json::parse(&params_text).ok();
        match self.client.request(method, aiden_params, CallOptions::default()).await {
            Ok(val) => {
                let text = aiden_json::to_string(&val);
                Ok(serde_json::from_str(&text).unwrap_or(Value::Null))
            }
            Err(err) => {
                let code = match err.kind() {
                    McpErrorKind::Protocol { code } => Some(*code),
                    _ => None,
                };
                Err(McpRpcFailure { code, message: err.message().to_owned() })
            }
        }
    }

    fn on_notification(&self, method: &str, listener: Arc<dyn Fn(Value) + Send + Sync>) -> ListenerDispose {
        let bridge: aiden_mcp::rpc::NotificationListener = Arc::new(move |val: AidenValue| {
            listener(serde_json::from_str::<Value>(&aiden_json::to_string(&val)).unwrap_or(Value::Null));
        });
        self.client.on_notification_removable(method, bridge)
    }

    fn on_close(&self, listener: Arc<dyn Fn() + Send + Sync>) -> ListenerDispose {
        self.client.on_close_removable(listener)
    }
}

struct ActivePushSub {
    key: String,
    server_id: String,
    generation: u64,
    subscription: Arc<McpPushEventSubscription>,
}

/// Runtime context passed into [`drive_watches_and_mcp_push`].
pub struct WatchAndPushContext {
    pub triggers: Arc<ScheduledTaskTriggers>,
    pub core: Arc<ScheduleServiceCore>,
    pub store: Arc<ScheduleStore>,
    pub stores: Arc<PortableConfigStores>,
    pub mcp: Arc<McpManager>,
    pub clock: Arc<dyn Clock>,
    pub state_dir: PathBuf,
    pub rearm: Arc<Notify>,
}

fn push_state_path(state_dir: &Path, task_id: &str) -> PathBuf {
    let hex = aiden_fs::sha256::sha256_hex(task_id.as_bytes());
    state_dir.join(format!("mcp-push-{}.json", &hex[..32.min(hex.len())]))
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct PersistedPushState {
    state: Option<Value>,
    runs: u64,
    last_run_at: Option<i64>,
    day_key: Option<String>,
    day_count: usize,
    seen_event_ids: Vec<String>,
    mcp_cursor: Option<String>,
}

fn load_push_state(state_dir: &Path, task_id: &str) -> TransactionalTriggerState {
    let raw: PersistedPushState = std::fs::read_to_string(push_state_path(state_dir, task_id))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    TransactionalTriggerState {
        state: raw.state,
        runs: raw.runs,
        last_run_at: raw.last_run_at,
        day: raw.day_key.map(|key| aiden_schedule::trigger_book::DayCount { key, count: raw.day_count }),
        seen_event_ids: raw.seen_event_ids,
        mcp_cursor: raw.mcp_cursor,
    }
}

fn save_push_state(state_dir: &Path, task_id: &str, st: &TransactionalTriggerState) {
    drop(std::fs::create_dir_all(state_dir));
    let raw = PersistedPushState {
        state: st.state.clone(),
        runs: st.runs,
        last_run_at: st.last_run_at,
        day_key: st.day.as_ref().map(|d| d.key.clone()),
        day_count: st.day.as_ref().map_or(0, |d| d.count),
        seen_event_ids: st.seen_event_ids.clone(),
        mcp_cursor: st.mcp_cursor.clone(),
    };
    if let Ok(text) = serde_json::to_string(&raw) {
        let path = push_state_path(state_dir, task_id);
        drop(std::fs::write(&path, text));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            drop(std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)));
        }
    }
}

/// Runtime handles needed to process a single live MCP push notification (`B3`).
#[derive(Clone)]
pub struct McpPushRuntime {
    pub core: Arc<ScheduleServiceCore>,
    pub store: Arc<ScheduleStore>,
    pub stores: Arc<PortableConfigStores>,
    pub mcp: Arc<McpManager>,
    pub clock: Arc<dyn Clock>,
    pub state_dir: PathBuf,
}

/// Handle a single live MCP push notification for `task_id`: enforces `expires_at`, optional
/// QuickJS `code` filter, transactional admission (`minGapMs`, 48/day, dedupe), and dispatches
/// `core.run_event(...)`.
pub async fn handle_mcp_push_notification(rt: McpPushRuntime, task_id: String, envelope: McpPushEventEnvelope) {
    let Some(task) = rt.store.get(&task_id).await else { return };
    if !task.enabled || task.bot_id.is_some() {
        return;
    }
    let now_ms = rt.clock.now_ms();
    if let Some(exp) = task.expires_at
        && now_ms >= exp
    {
        drop(rt.core.process_due(false).await);
        return;
    }
    let Some(ScheduledTaskTrigger::McpEvent { server_id, args, code, .. }) = task.trigger.as_ref() else {
        return;
    };
    let mut tx_state = load_push_state(&rt.state_dir, &task_id);
    let today = local_day_key(now_ms, local_utc_offset_minutes(now_ms));
    let mut payload = format_mcp_event_payload(&envelope);
    let mut next_state: Option<Value> = None;
    let mut has_state = false;
    let mut done = false;

    if let Some(filter_code) = code.as_deref() {
        let mcp_ids = task.mcp_server_ids.as_deref().unwrap_or(&[]);
        let (tools, executor) =
            build_desktop_codemode_tools(&rt.stores, &rt.mcp, task.workspace_id.as_deref(), task.permission, mcp_ids)
                .await;
        let outcome = run_scheduled_codemode_check(ScheduledCodemodeRunOptions {
            code: filter_code.to_owned(),
            binding: task.codemode_binding.clone(),
            skip_binding_check: false,
            args: args.clone().map(Value::Object),
            state: tx_state.state.clone(),
            now_ms,
            runs: tx_state.runs,
            event: Some(ScheduledCodemodeEventInput {
                id: envelope.id.clone(),
                method: envelope.method.clone(),
                timestamp: envelope.timestamp,
                data: envelope.data.clone(),
            }),
            tools,
            executor,
            sandbox: Arc::new(QuickJsScheduledCodemodeSandbox),
            timeout_ms: None,
            memory_limit_bytes: None,
            max_tool_calls: None,
        })
        .await;
        match outcome {
            ScheduledCodemodeOutcome::Err { .. } => return,
            ScheduledCodemodeOutcome::Ok { woke: false, state, has_state: hs, done: d, .. } => {
                tx_state.commit_silent_check(state, hs, envelope.cursor.clone());
                save_push_state(&rt.state_dir, &task_id, &tx_state);
                if d {
                    complete_desktop_codemode_task(&rt.store, &task_id, now_ms).await;
                }
                return;
            }
            ScheduledCodemodeOutcome::Ok { woke: true, ref state, has_state: hs, done: d, .. } => {
                if let Some(formatted) = format_codemode_wake_payload(&outcome) {
                    payload = formatted;
                }
                next_state = state.clone();
                has_state = hs;
                done = d;
            }
        }
    }

    if tx_state.check_admission(&envelope.id, now_ms, &today) != TriggerWakeAdmission::Admitted {
        return;
    }
    let trigger = ScheduledRunTrigger::Event {
        event_id: envelope.id.clone(),
        source: format!("mcp:{server_id}:{}", envelope.method),
        payload,
    };
    let run_id = format!("mcp-{}-{}", &envelope.id.chars().take(16).collect::<String>(), now_ms);
    let outcome = rt.core.run_event(&task_id, trigger, &run_id).await;
    if let Ok(run) = outcome
        && wake_delivered(Some(&run))
    {
        tx_state.commit_delivered_wake(&envelope.id, now_ms, &today, next_state, has_state, envelope.cursor.clone());
        save_push_state(&rt.state_dir, &task_id, &tx_state);
        if done {
            complete_desktop_codemode_task(&rt.store, &task_id, now_ms).await;
        }
    }
}

async fn reconcile_mcp_push_subscriptions(
    ctx: &WatchAndPushContext,
    subs: &mut HashMap<String, ActivePushSub>,
    tasks: &[ScheduledTask],
) {
    let mut wanted: HashSet<String> = HashSet::new();
    let configured = ctx.mcp.configured_servers();
    let handle = tokio::runtime::Handle::current();

    for task in tasks {
        if !task.enabled || task.bot_id.is_some() {
            continue;
        }
        let Some(ScheduledTaskTrigger::McpEvent { server_id, event, resource_uri, args, .. }) = task.trigger.as_ref()
        else {
            continue;
        };
        if let Some(exp) = task.expires_at
            && ctx.clock.now_ms() >= exp
        {
            continue;
        }
        // Preserve B-18 M1 workspace-only MCP isolation: global servers only.
        let is_global = configured
            .iter()
            .find(|s| &s.id == server_id)
            .is_some_and(|s| s.enabled && s.allowed_workspace_ids.is_empty());
        if !is_global {
            continue;
        }
        let Some(live_client) = ctx.mcp.live_client_if_connected(server_id) else {
            continue;
        };
        let generation = ctx.mcp.connection_generation(server_id);
        let key = format!(
            "{server_id}|{event}|{}|{}",
            resource_uri.as_deref().unwrap_or(""),
            serde_json::to_string(args).unwrap_or_default()
        );
        wanted.insert(task.id.clone());
        if let Some(existing) = subs.get(&task.id)
            && existing.key == key
            && existing.server_id == *server_id
            && existing.generation == generation
            && existing.subscription.is_active()
        {
            continue;
        }
        if let Some(old) = subs.remove(&task.id) {
            old.subscription.unsubscribe().await;
        }
        let saved = load_push_state(&ctx.state_dir, &task.id);
        let rt = McpPushRuntime {
            core: Arc::clone(&ctx.core),
            store: Arc::clone(&ctx.store),
            stores: Arc::clone(&ctx.stores),
            mcp: Arc::clone(&ctx.mcp),
            clock: Arc::clone(&ctx.clock),
            state_dir: ctx.state_dir.clone(),
        };
        let task_id_c = task.id.clone();
        let handle_c = handle.clone();
        let rearm_c = Arc::clone(&ctx.rearm);
        let clock_now = Arc::clone(&ctx.clock);
        let sub_res = subscribe_mcp_push_event(SubscribeMcpPushEventOptions {
            task_id: task.id.clone(),
            server_id: server_id.clone(),
            event: event.clone(),
            resource_uri: resource_uri.clone(),
            args: args.clone(),
            cursor: saved.mcp_cursor,
            client: Arc::new(McpClientPushAdapter::new(live_client)),
            on_event: Arc::new(move |envelope| {
                let rt = rt.clone();
                let task_id = task_id_c.clone();
                drop(handle_c.spawn(async move {
                    handle_mcp_push_notification(rt, task_id, envelope).await;
                }));
            }),
            on_closed: Some(Arc::new(move |_reason| {
                rearm_c.notify_one();
            })),
            now: Arc::new(move || clock_now.now_ms()),
        })
        .await;
        if let Ok(subscription) = sub_res {
            subs.insert(
                task.id.clone(),
                ActivePushSub { key, server_id: server_id.clone(), generation, subscription: Arc::new(subscription) },
            );
        }
    }

    let stale_ids: Vec<String> = subs.keys().filter(|id| !wanted.contains(*id)).cloned().collect();
    for id in stale_ids {
        if let Some(old) = subs.remove(&id) {
            old.subscription.unsubscribe().await;
        }
    }
}

/// Unified desktop watch driver (URL, script, connector, AND sub-minute JS codemode watches)
/// plus live MCP push event subscription reconciler (`B2` + `B3`).
pub async fn drive_watches_and_mcp_push(ctx: WatchAndPushContext) {
    let in_flight: Arc<Mutex<HashSet<String>>> = Arc::default();
    let mut armed: HashMap<String, (String, u64)> = HashMap::new();
    let mut push_subs: HashMap<String, ActivePushSub> = HashMap::new();
    ctx.triggers.start().await;

    loop {
        let active = ctx.core.is_globally_enabled().await && ctx.core.is_active().await;
        if !active {
            armed.clear();
            for (_, old) in push_subs.drain() {
                old.subscription.unsubscribe().await;
            }
            tokio::select! {
                () = tokio::time::sleep(WATCH_IDLE_TICK) => {}
                () = ctx.rearm.notified() => {}
            }
            continue;
        }

        let now = u64::try_from(ctx.clock.now_ms()).unwrap_or(0);
        let tasks = ctx.store.list().await;
        reconcile_mcp_push_subscriptions(&ctx, &mut push_subs, &tasks).await;

        let mut seen = HashSet::new();
        let mut next_due_at: Option<u64> = None;

        for task in &tasks {
            let (interval_ms, key) = match &task.trigger {
                Some(t @ ScheduledTaskTrigger::Watch { every_minutes, .. }) => {
                    let ms = codemode_watch_interval_ms(t).unwrap_or_else(|| u64::from(*every_minutes).max(1) * 60_000);
                    (ms, serde_json::to_string(&task.trigger).unwrap_or_default())
                }
                Some(ScheduledTaskTrigger::Connector { every_minutes, .. }) => (
                    u64::from(*every_minutes).max(1) * 60_000,
                    serde_json::to_string(&task.trigger).unwrap_or_default(),
                ),
                _ => continue,
            };
            if !task.enabled || task.bot_id.is_some() {
                continue;
            }
            if let Some(exp) = task.expires_at
                && ctx.clock.now_ms() >= exp
            {
                drop(ctx.core.process_due(false).await);
                continue;
            }
            seen.insert(task.id.clone());
            let entry = armed.entry(task.id.clone()).or_insert_with(|| (key.clone(), u64::MAX));
            if entry.0 != key {
                *entry = (key, u64::MAX);
            }
            if entry.1 == u64::MAX {
                entry.1 = ctx
                    .triggers
                    .routine(&task.id)
                    .await
                    .and_then(|routine| routine.watch.and_then(|watch| watch.next_check_at))
                    .unwrap_or(now);
            }
            if entry.1 > now {
                next_due_at = Some(next_due_at.map_or(entry.1, |prev| prev.min(entry.1)));
                continue;
            }
            if !in_flight.lock().unwrap_or_else(PoisonError::into_inner).insert(task.id.clone()) {
                continue;
            }
            entry.1 = now.saturating_add(interval_ms);
            next_due_at = Some(next_due_at.map_or(entry.1, |prev| prev.min(entry.1)));
            let (triggers, in_flight_c, id) = (Arc::clone(&ctx.triggers), Arc::clone(&in_flight), task.id.clone());
            tokio::spawn(async move {
                let _outcome = triggers.check_now(&id).await;
                in_flight_c.lock().unwrap_or_else(PoisonError::into_inner).remove(&id);
            });
        }
        armed.retain(|id, _| seen.contains(id));

        let now_after = u64::try_from(ctx.clock.now_ms()).unwrap_or(0);
        let sleep_dur = match next_due_at {
            Some(due) => Duration::from_millis(due.saturating_sub(now_after)).min(WATCH_IDLE_TICK),
            None => WATCH_IDLE_TICK,
        };
        tokio::select! {
            () = tokio::time::sleep(sleep_dur) => {}
            () = ctx.rearm.notified() => { armed.clear(); }
        }
    }
}
