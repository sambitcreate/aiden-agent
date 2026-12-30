//! Tasks that run when a connected MCP server pushes an event (`main/services/
//! scheduled-task-triggers.ts`, "MCP push event subscription reconciliation").
//!
//! One live subscription per enabled task on a server that is already connected. Its events wait in
//! a queue of 8 (a newer notice about the same resource replaces the older one), an optional filter
//! script judges each one without a model, and the resume cursor moves only once an event was
//! judged quiet or its run was delivered.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, Weak};

use aiden_core::utf16_prefix;
use async_trait::async_trait;
use tokio::sync::watch;

use crate::codemode::{ScheduledCodemodeEventInput, ScheduledCodemodeOutcome};
use crate::codemode_triggers::{
    CodemodeCheckRequest, SettledCheck, TaskCompletion, aborted, format_codemode_wake_payload,
    format_mcp_event_payload, watch_definition,
};
use crate::failure_text::mask_failure_text;
use crate::mcp_push::{McpPushEventEnvelope, McpPushEventSubscription, ScheduledTaskMcpEvent};
use crate::server_requests::ask_servers;
use crate::trigger::ScheduledTaskTrigger;
use crate::trigger_book::{CodemodeStateCommit, TaskTriggerRoutine};
use crate::triggers_runtime::{Inner, guard, schedule_later, spawn_tracked};
use crate::types::ScheduledTask;

const MAX_PENDING_EVENTS: usize = 8;
const EXPIRY_SLICE_MS: u64 = 30_000;
/// The longest event id kept for de-duplication.
const EVENT_ID_CHARS: usize = 160;

/// A live stream the runtime can end.
#[async_trait]
pub trait McpEventSubscription: Send + Sync {
    async fn unsubscribe(&self);
}

#[async_trait]
impl McpEventSubscription for McpPushEventSubscription {
    async fn unsubscribe(&self) {
        McpPushEventSubscription::unsubscribe(self).await;
    }
}

/// What a host needs to open one task's stream (`ScheduledTaskMcpEventSubscribeParams`).
pub struct McpEventSubscribe {
    pub task: ScheduledTask,
    pub event: ScheduledTaskMcpEvent,
    /// Where the last event that was dealt with left off.
    pub cursor: Option<String>,
    pub on_event: Arc<dyn Fn(McpPushEventEnvelope) + Send + Sync>,
    pub on_closed: Arc<dyn Fn(&str) + Send + Sync>,
}

#[derive(Default)]
struct Queue {
    pending: VecDeque<McpPushEventEnvelope>,
    draining: bool,
}

struct ActiveSubscription {
    /// The task's revision and trigger it was opened for.
    key: String,
    abort: watch::Sender<bool>,
    queue: Mutex<Queue>,
    subscription: Mutex<Option<Arc<dyn McpEventSubscription>>>,
}

impl ActiveSubscription {
    fn is_aborted(&self) -> bool {
        *self.abort.borrow()
    }
}

/// Every task's subscription.
#[derive(Default)]
pub(crate) struct McpEvents {
    subscriptions: Mutex<HashMap<String, Arc<ActiveSubscription>>>,
}

impl McpEvents {
    fn get(&self, task_id: &str) -> Option<Arc<ActiveSubscription>> {
        guard(&self.subscriptions).get(task_id).cloned()
    }

    fn is_current(&self, task_id: &str, entry: &Arc<ActiveSubscription>) -> bool {
        self.get(task_id).is_some_and(|current| Arc::ptr_eq(&current, entry))
    }

    fn remove(&self, task_id: &str, entry: &Arc<ActiveSubscription>) {
        let mut subscriptions = guard(&self.subscriptions);
        if subscriptions.get(task_id).is_some_and(|current| Arc::ptr_eq(current, entry)) {
            subscriptions.remove(task_id);
        }
    }

    /// Stops every stream's work at once; the servers are told in the background.
    pub(crate) fn stop(&self) {
        let entries: Vec<Arc<ActiveSubscription>> =
            guard(&self.subscriptions).drain().map(|(_, entry)| entry).collect();
        let runtime = tokio::runtime::Handle::try_current().ok();
        for entry in entries {
            entry.abort.send_replace(true);
            if let (Some(subscription), Some(runtime)) = (guard(&entry.subscription).take(), &runtime) {
                drop(runtime.spawn(async move { subscription.unsubscribe().await }));
            }
        }
    }
}

fn subscription_key(routine: &TaskTriggerRoutine) -> String {
    format!("{}:{}", routine.revision, serde_json::to_string(&routine.task.trigger).unwrap_or_default())
}

fn is_expired(routine: &TaskTriggerRoutine, now: u64) -> bool {
    routine.task.expires_at.is_some_and(|at| i64::try_from(now).unwrap_or(i64::MAX) >= at)
}

impl Inner {
    /// `unsubscribeMcpTask`.
    async fn unsubscribe_mcp_task(&self, task_id: &str) {
        let Some(entry) = guard(&self.mcp_events.subscriptions).remove(task_id) else { return };
        entry.abort.send_replace(true);
        guard(&entry.queue).pending.clear();
        let subscription = guard(&entry.subscription).take();
        if let Some(subscription) = subscription {
            subscription.unsubscribe().await;
        }
    }

    /// The stream of a task that was edited just now stays: the edit may have moved its end.
    async fn expire_mcp_task(&self, routine: &TaskTriggerRoutine) {
        if self.complete(&routine.id, TaskCompletion::Expired, routine.task.updated_at).await {
            self.unsubscribe_mcp_task(&routine.id).await;
        }
        self.deps.changed(&routine.id);
    }

    /// `armMcpExpiryTimer`: waits in short slices, so a sleeping computer or a moved clock can't
    /// carry a task past its deadline.
    fn arm_mcp_expiry(self: &Arc<Self>, task_id: String, entry: Arc<ActiveSubscription>, expires_at: u64) {
        let wait = expires_at.saturating_sub(self.deps.now_ms()).min(EXPIRY_SLICE_MS);
        schedule_later(self, wait, move |inner| async move {
            if entry.is_aborted() || !inner.mcp_events.is_current(&task_id, &entry) {
                return;
            }
            let now = inner.deps.now_ms();
            if now < expires_at {
                inner.arm_mcp_expiry(task_id, entry, expires_at);
                return;
            }
            // A new end doesn't open the stream again, so this may be the task's old one.
            let Some(routine) = inner.store.list(&task_id).await else { return };
            if is_expired(&routine, now) {
                inner.expire_mcp_task(&routine).await;
            } else if let Some(expires_at) = routine.task.expires_at.and_then(|at| u64::try_from(at).ok()) {
                inner.arm_mcp_expiry(task_id, entry, expires_at);
            }
        });
    }

    /// `reconcileMcpEventSubscriptions`: one stream per enabled task, none for the rest. Each step asks
    /// several servers at once and ends before the next one begins.
    pub(crate) async fn reconcile_mcp_events(self: &Arc<Self>, epoch: u64) -> Result<(), String> {
        let subscribed = |inner: &Self| guard(&inner.mcp_events.subscriptions).keys().cloned().collect::<Vec<_>>();
        if !self.is_live(epoch) || !self.deps.is_active() {
            let all = subscribed(self);
            ask_servers(&all, |task_id| self.unsubscribe_mcp_task(task_id)).await;
            return Ok(());
        }
        let active = self.store.active_mcp_events().await?;
        let now = self.deps.now_ms();
        let (expired, wanted): (Vec<_>, Vec<_>) = active.into_iter().partition(|routine| is_expired(routine, now));
        ask_servers(&expired, |routine| async move {
            if self.is_live(epoch) {
                self.expire_mcp_task(routine).await;
            }
        })
        .await;
        let keep: HashSet<(String, String)> =
            wanted.iter().map(|routine| (routine.id.clone(), subscription_key(routine))).collect();
        let mut stale = subscribed(self);
        stale.retain(|task_id| {
            self.mcp_events.get(task_id).is_some_and(|entry| !keep.contains(&(task_id.clone(), entry.key.clone())))
        });
        ask_servers(&stale, |task_id| async move {
            if self.is_live(epoch) {
                self.unsubscribe_mcp_task(task_id).await;
            }
        })
        .await;
        ask_servers(wanted, |routine| async move {
            if self.is_live(epoch) && self.mcp_events.get(&routine.id).is_none() {
                self.subscribe_mcp_task(routine, epoch).await;
            }
        })
        .await;
        Ok(())
    }

    async fn subscribe_mcp_task(self: &Arc<Self>, routine: TaskTriggerRoutine, epoch: u64) {
        let Some(event) = routine.task.trigger.as_ref().and_then(ScheduledTaskMcpEvent::of) else { return };
        let task_id = routine.id.clone();
        let entry = Arc::new(ActiveSubscription {
            key: subscription_key(&routine),
            abort: watch::channel(false).0,
            queue: Mutex::default(),
            subscription: Mutex::default(),
        });
        guard(&self.mcp_events.subscriptions).insert(task_id.clone(), Arc::clone(&entry));
        let expires_at = routine.task.expires_at.and_then(|at| u64::try_from(at).ok());
        let runtime = tokio::runtime::Handle::current();
        let on_event: Arc<dyn Fn(McpPushEventEnvelope) + Send + Sync> = {
            let (inner, entry, task_id): (Weak<Self>, _, _) =
                (Arc::downgrade(self), Arc::downgrade(&entry), task_id.clone());
            Arc::new(move |envelope| {
                if let (Some(inner), Some(entry)) = (inner.upgrade(), entry.upgrade()) {
                    // The client's own thread may call this outside the runtime.
                    let _runtime = runtime.enter();
                    inner.enqueue_mcp_event(&task_id, &entry, envelope);
                }
            })
        };
        let on_closed: Arc<dyn Fn(&str) + Send + Sync> = {
            let (events, entry, task_id) = (Arc::clone(&self.mcp_events), Arc::downgrade(&entry), task_id.clone());
            Arc::new(move |_reason| {
                // The next connection arms it again from the saved cursor.
                if let Some(entry) = entry.upgrade() {
                    events.remove(&task_id, &entry);
                }
            })
        };
        let cursor = routine.event_cursor.clone().flatten();
        let opened = self
            .deps
            .subscribe_mcp_event(McpEventSubscribe { task: routine.task, event, cursor, on_event, on_closed })
            .await;
        let live = self.is_live(epoch) && !entry.is_aborted() && self.mcp_events.is_current(&task_id, &entry);
        match opened {
            Ok(Some(subscription)) if live => {
                *guard(&entry.subscription) = Some(subscription);
                if let Some(expires_at) = expires_at {
                    self.arm_mcp_expiry(task_id, entry, expires_at);
                }
            }
            Ok(subscription) => {
                self.mcp_events.remove(&task_id, &entry);
                if let Some(subscription) = subscription {
                    subscription.unsubscribe().await;
                }
            }
            Err(error) => {
                self.mcp_events.remove(&task_id, &entry);
                if live {
                    self.deps.on_error(&error);
                }
            }
        }
    }

    /// `enqueueMcpEvent`: keep the newest events and work through them one at a time.
    fn enqueue_mcp_event(
        self: &Arc<Self>,
        task_id: &str,
        entry: &Arc<ActiveSubscription>,
        envelope: McpPushEventEnvelope,
    ) {
        if self.is_stopped() || entry.is_aborted() || !self.mcp_events.is_current(task_id, entry) {
            return;
        }
        {
            let mut queue = guard(&entry.queue);
            let same = envelope.resource_uri.is_some().then(|| {
                queue
                    .pending
                    .iter()
                    .position(|item| item.resource_uri == envelope.resource_uri && item.method == envelope.method)
            });
            if let Some(index) = same.flatten() {
                queue.pending[index] = envelope;
            } else {
                if queue.pending.len() >= MAX_PENDING_EVENTS {
                    queue.pending.pop_front();
                }
                queue.pending.push_back(envelope);
            }
            if std::mem::replace(&mut queue.draining, true) {
                return;
            }
        }
        let (inner, entry, task_id) = (Arc::clone(self), Arc::clone(entry), task_id.to_owned());
        spawn_tracked(Arc::clone(self), async move {
            loop {
                let next = {
                    let mut queue = guard(&entry.queue);
                    let live =
                        !inner.is_stopped() && !entry.is_aborted() && inner.mcp_events.is_current(&task_id, &entry);
                    let next = if live { queue.pending.pop_front() } else { None };
                    queue.draining = next.is_some();
                    next
                };
                let Some(envelope) = next else { return };
                if let Err(error) = inner.handle_mcp_event(&task_id, &entry, envelope).await {
                    inner.deps.on_error(&error);
                }
            }
        });
    }

    /// `handleMcpEvent`.
    async fn handle_mcp_event(
        &self,
        task_id: &str,
        entry: &Arc<ActiveSubscription>,
        envelope: McpPushEventEnvelope,
    ) -> Result<(), String> {
        let epoch = self.epoch();
        let mut signal = entry.abort.subscribe();
        let interrupted = || self.is_stopped() || entry.is_aborted();
        if interrupted() || !self.deps.is_active() {
            return Ok(());
        }
        let routine = self.store.list(task_id).await.filter(|routine| routine.enabled);
        let Some(routine) = routine else {
            self.unsubscribe_mcp_task(task_id).await;
            return Ok(());
        };
        let Some(ScheduledTaskTrigger::McpEvent { args, code, .. }) = routine.task.trigger.clone() else {
            self.unsubscribe_mcp_task(task_id).await;
            return Ok(());
        };
        if subscription_key(&routine) != entry.key {
            return Ok(());
        }
        let now = self.deps.now_ms();
        if is_expired(&routine, now) {
            self.expire_mcp_task(&routine).await;
            return Ok(());
        }
        let revision = routine.revision;
        let event_id = utf16_prefix(&envelope.id, EVENT_ID_CHARS).to_owned();
        let cursor = envelope.cursor.clone();

        let Some(code) = code else {
            // No filter: the event itself wakes the model.
            let payload = format_mcp_event_payload(&envelope);
            let delivery = self.deliver_wake(task_id, &event_id, payload, &signal, revision).await?;
            if interrupted() || !delivery.delivered {
                return Ok(());
            }
            if cursor.is_some() {
                let commit = CodemodeStateCommit {
                    event_cursor: Some(cursor),
                    expected_revision: Some(revision),
                    ..CodemodeStateCommit::default()
                };
                self.store.commit_codemode_state(task_id, commit).await?;
            }
            self.deps.changed(task_id);
            return Ok(());
        };

        let request = CodemodeCheckRequest {
            task: routine.task.clone(),
            code,
            args: args.map(serde_json::Value::Object),
            state: routine.codemode_state.clone(),
            runs: routine.codemode_runs.unwrap_or(0),
            event: Some(ScheduledCodemodeEventInput {
                id: envelope.id,
                method: envelope.method,
                timestamp: envelope.timestamp,
                data: envelope.data,
            }),
        };
        let outcome = tokio::select! {
            biased;
            () = aborted(&mut signal) => return Ok(()),
            outcome = self.deps.run_codemode(request) => outcome,
        };
        if interrupted() || !self.deps.is_active() {
            return Ok(());
        }
        let payload = format_codemode_wake_payload(&outcome);
        let (state, done, logs) = match outcome {
            ScheduledCodemodeOutcome::Err { unavailable: true, .. } => return Ok(()),
            ScheduledCodemodeOutcome::Err { error, logs, .. } => {
                let error = mask_failure_text(&error);
                let failed = self.record_codemode_failure(task_id, revision, now, None, &error, logs).await?;
                let Some((paused, task)) = failed else { return Ok(()) };
                if paused {
                    self.unsubscribe_mcp_task(task_id).await;
                    self.deps.notify_paused(&task, &error, true).await;
                }
                self.deps.changed(task_id);
                return Ok(());
            }
            ScheduledCodemodeOutcome::Ok { state, has_state, done, logs, .. } => {
                (has_state.then_some(state), done, logs)
            }
        };
        let woke = payload.is_some();
        if let Some(payload) = payload {
            let delivery = self.deliver_wake(task_id, &event_id, payload, &signal, revision).await?;
            if interrupted() || !delivery.delivered {
                return Ok(());
            }
        }
        let settled = SettledCheck {
            checked: watch_definition(&routine.task),
            revision,
            epoch,
            checked_at: now,
            next_check_at: None,
            woke,
            done,
            commit: CodemodeStateCommit {
                state,
                increment_runs: true,
                last_logs: Some(logs),
                event_cursor: cursor.map(Some),
                expected_revision: Some(revision),
            },
        };
        if self.settle_codemode(task_id, settled).await? {
            self.unsubscribe_mcp_task(task_id).await;
        }
        Ok(())
    }
}
