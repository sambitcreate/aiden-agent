//! Event routine dispatcher (`main/services/bot-routine-events/dispatcher.ts`).

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use aiden_bots::routine_trigger::BotRoutineTrigger;
use async_trait::async_trait;

use crate::runtime_scope::spawn_scoped;
use crate::store::{
    BOT_EVENT_DROP_NOTICE_TRIES, BOT_EVENT_RUNNING_MAX, BOT_ROUTINE_EVENT_MIN_GAP_MS, BOT_ROUTINE_EVENT_PAYLOAD_CHARS,
    BOT_ROUTINE_EVENT_PER_DAY, BOT_ROUTINE_EVENT_SEEN_IDS, BotEventDayCount, BotEventDropNotice, BotEventDropPart,
    BotEventExecutionSnapshot, BotEventPublicationGuard, BotEventReceipt, BotEventRoutine, BotEventRoutineStore,
};
pub use crate::tasks::TimerHandle;
use crate::tasks::{Defer, Pending, TimerSlots};
use crate::util::{AbortSignal, BoxFuture};

/// The first wait before a failed requeue reconcile is tried again; it doubles each time.
pub const REQUEUE_RECONCILE_MS: u64 = 5_000;
/// The longest wait between requeue reconcile tries.
pub const REQUEUE_RECONCILE_MAX_MS: u64 = 5 * 60_000;

/// `BotRoutineEventOutcome`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotRoutineEventOutcome {
    Queued,
    Held,
    Duplicate,
    DailyLimit,
    Disabled,
    Unknown,
}

/// `BotRoutineEvent`.
#[derive(Clone)]
pub struct BotRoutineEvent {
    pub event_id: String,
    pub payload: String,
    pub watch_revision: Option<i64>,
    pub retries: Option<usize>,
    pub is_current: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
}

impl std::fmt::Debug for BotRoutineEvent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BotRoutineEvent")
            .field("event_id", &self.event_id)
            .field("payload", &self.payload)
            .field("watch_revision", &self.watch_revision)
            .field("retries", &self.retries)
            .finish()
    }
}

impl BotRoutineEvent {
    pub fn simple(event_id: impl Into<String>, payload: impl Into<String>) -> Self {
        Self {
            event_id: event_id.into(),
            payload: payload.into(),
            watch_revision: None,
            retries: None,
            is_current: None,
        }
    }
}

/// Run authorization grant, released once: by [`RunGrant::release`] or when dropped.
pub struct RunGrant {
    pub signal: AbortSignal,
    release: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl RunGrant {
    pub fn new(signal: AbortSignal, release: impl FnOnce() + Send + 'static) -> Self {
        Self { signal, release: Mutex::new(Some(Box::new(release))) }
    }

    pub fn release(&self) {
        let release = locked(&self.release).take();
        if let Some(release) = release {
            release();
        }
    }
}

impl Drop for RunGrant {
    fn drop(&mut self) {
        self.release();
    }
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Outcome of `heldDropped`.
#[derive(Debug, Clone, Default)]
pub struct HeldDroppedOutcome {
    pub done: Vec<BotEventDropPart>,
    pub failed: Option<String>,
}

/// Event passed to `run`.
#[derive(Debug, Clone)]
pub struct DispatchedRunEvent {
    pub event_id: String,
    pub source: &'static str,
    pub payload: String,
    pub retries: Option<usize>,
    /// This process took it in and never ran it, so nothing it started can be there yet.
    pub first_run: bool,
}

/// Store abstraction for `BotRoutineEventDispatcher`.
#[async_trait]
pub trait EventRoutineStorePort: Send + Sync {
    async fn list(&self, owner_key: &str) -> Result<Vec<BotEventRoutine>, String>;
    async fn mutate_routine(
        &self,
        owner_key: &str,
        id: &str,
        change: Box<
            dyn FnOnce(
                    BotEventRoutine,
                    Vec<BotEventRoutine>,
                )
                    -> BoxFuture<'static, Result<(Option<BotEventRoutine>, serde_json::Value), String>>
                + Send,
        >,
        guard: Option<&BotEventPublicationGuard>,
    ) -> Result<Option<serde_json::Value>, String>;
}

#[async_trait]
impl EventRoutineStorePort for BotEventRoutineStore {
    async fn list(&self, owner_key: &str) -> Result<Vec<BotEventRoutine>, String> {
        BotEventRoutineStore::list(self, owner_key).await
    }

    async fn mutate_routine(
        &self,
        owner_key: &str,
        id: &str,
        change: Box<
            dyn FnOnce(
                    BotEventRoutine,
                    Vec<BotEventRoutine>,
                )
                    -> BoxFuture<'static, Result<(Option<BotEventRoutine>, serde_json::Value), String>>
                + Send,
        >,
        guard: Option<&BotEventPublicationGuard>,
    ) -> Result<Option<serde_json::Value>, String> {
        BotEventRoutineStore::mutate(self, owner_key, id, change, guard).await
    }
}

pub fn trigger_kind_str(trigger: &BotRoutineTrigger) -> &'static str {
    match trigger {
        BotRoutineTrigger::FileChange { .. } => "file_change",
        BotRoutineTrigger::Webhook => "webhook",
        BotRoutineTrigger::Watch { .. } => "watch",
    }
}

/// Rate limits for a routine.
#[derive(Debug, Clone, Copy)]
pub struct EventLimits {
    pub min_gap_ms: i64,
    pub per_day: usize,
}

impl Default for EventLimits {
    fn default() -> Self {
        Self { min_gap_ms: BOT_ROUTINE_EVENT_MIN_GAP_MS, per_day: BOT_ROUTINE_EVENT_PER_DAY }
    }
}

/// Port for `prepareRoutineExecution`.
pub type EventPreparePort = Arc<dyn Fn(BotEventRoutine) -> BoxFuture<'static, Result<String, String>> + Send + Sync>;

/// Port for `claimRoutineExecution`.
pub type EventClaimPort = Arc<
    dyn Fn(BotEventRoutine, DispatchedRunEvent, Option<String>) -> BoxFuture<'static, Result<(), String>> + Send + Sync,
>;

/// Emit-only port implemented by [`BotRoutineEventDispatcher`] and test harnesses.
#[async_trait]
pub trait EventEmitPort: Send + Sync {
    async fn emit(
        &self,
        owner_key: &str,
        routine_id: &str,
        event: BotRoutineEvent,
    ) -> Result<BotRoutineEventOutcome, String>;
}

/// Dependencies for [`create_bot_routine_event_dispatcher`].
pub struct BotRoutineEventDispatcherDependencies {
    pub store: Arc<dyn EventRoutineStorePort>,
    pub run: Arc<
        dyn Fn(BotEventRoutine, DispatchedRunEvent, Option<AbortSignal>) -> BoxFuture<'static, Result<bool, String>>
            + Send
            + Sync,
    >,
    pub prepare_routine_execution: Option<EventPreparePort>,
    pub claim_routine_execution: Option<EventClaimPort>,
    pub claim_failed:
        Option<Arc<dyn Fn(BotEventRoutine, String) -> BoxFuture<'static, Result<(), String>> + Send + Sync>>,
    pub claim_recovered: Option<Arc<dyn Fn(BotEventRoutine) -> BoxFuture<'static, Result<(), String>> + Send + Sync>>,
    pub authorize_run:
        Option<Arc<dyn Fn(BotEventRoutine) -> BoxFuture<'static, Result<RunGrant, String>> + Send + Sync>>,
    pub is_paused: Arc<dyn Fn(String) -> BoxFuture<'static, bool> + Send + Sync>,
    pub limits: Option<Arc<dyn Fn(&BotEventRoutine) -> EventLimits + Send + Sync>>,
    pub payload_chars: Option<usize>,
    pub merge_held: Option<Arc<dyn Fn(&BotEventReceipt, &str, &str, &BotEventRoutine) -> String + Send + Sync>>,
    pub held_dropped: Option<
        Arc<
            dyn Fn(
                    BotEventRoutine,
                    BotEventReceipt,
                    String,
                    Vec<BotEventDropPart>,
                ) -> BoxFuture<'static, Result<HeldDroppedOutcome, String>>
                + Send
                + Sync,
        >,
    >,
    pub now: Arc<dyn Fn() -> i64 + Send + Sync>,
    pub time_zone: Arc<dyn Fn() -> String + Send + Sync>,
    pub set_timer: Arc<dyn Fn(Box<dyn FnOnce() + Send + 'static>, u64) -> TimerHandle + Send + Sync>,
    pub on_error: Option<Arc<dyn Fn(String) + Send + Sync>>,
}

/// `combine(older, newer)`: joins a payload held again with one already held.
type CombineHeld = Box<dyn Fn(&str, Option<&str>) -> String + Send + Sync>;

/// Options for `requeue`.
#[derive(Debug, Clone, Default)]
pub struct RequeueOptions {
    pub settles: Option<String>,
    pub refund: bool,
    pub not_before: Option<i64>,
    pub max_retries: Option<usize>,
}

/// The owner's calendar day at `at_ms`, with that zone's rules for the date (daylight saving too).
fn day_key(at_ms: i64, time_zone: &str) -> Result<String, String> {
    aiden_schedule::tz::to_local_datetime(time_zone, at_ms.div_euclid(1_000))
        .map(|day| format!("{:04}-{:02}-{:02}", day.year(), u8::from(day.month()), day.day()))
        .ok_or_else(|| format!("Invalid time zone specified: {time_zone}"))
}

fn is_hex_64(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn original_task(routine: &BotEventRoutine, execution: &BotEventExecutionSnapshot) -> BotEventRoutine {
    let mut out = routine.clone();
    out.name = execution.name.clone();
    out.prompt = execution.prompt.clone();
    out.trigger = execution.trigger.clone();
    out.created_at = execution.created_at;
    out.updated_at = execution.updated_at;
    if let (Some(cond), Some(conn)) = (&execution.condition, out.connector.as_mut()) {
        conn.condition = cond.clone();
    }
    out
}

fn same_source(routine: &BotEventRoutine, event: &BotEventReceipt) -> bool {
    let Some(exec) = &event.execution else {
        return true;
    };
    if exec.created_at != routine.created_at {
        return false;
    }
    match (&exec.trigger, &routine.trigger) {
        (BotRoutineTrigger::Watch { source: a, .. }, BotRoutineTrigger::Watch { source: b, .. }) => a == b,
        (a, b) => a == b,
    }
}

fn event_key(routine: &BotEventRoutine, event_id: &str) -> String {
    format!("{}:{}:{event_id}", routine.bot_id, routine.id)
}

fn full(routine: &BotEventRoutine) -> bool {
    routine.running.as_ref().map_or(0, Vec::len) >= BOT_EVENT_RUNNING_MAX
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    text.chars().take(max_chars).collect()
}

/// A saved receipt as the event to run again.
fn replayed(receipt: BotEventReceipt) -> BotRoutineEvent {
    BotRoutineEvent {
        event_id: receipt.event_id,
        payload: receipt.payload,
        watch_revision: receipt.watch_revision,
        retries: receipt.retries,
        is_current: None,
    }
}

struct DispatcherInner {
    deps: BotRoutineEventDispatcherDependencies,
    payload_chars: usize,
    held_timers: TimerSlots,
    /// Reconciles and replays scheduled after a requeue whose write came back rejected.
    recovery_timers: TimerSlots,
    recoveries: AtomicU64,
    /// Drop notices being shown now, so two passes never show one at once.
    showing_notices: Mutex<HashSet<String>>,
    /// Parts each notice has shown in this process, kept when the write recording them fails.
    shown_parts: Mutex<HashMap<String, Vec<BotEventDropPart>>>,
    active: Mutex<HashSet<String>>,
    /// The events this process took in and has not run yet.
    never_run: Mutex<HashSet<String>>,
    pending: Arc<Pending>,
    disposed: AtomicBool,
    generation: AtomicU64,
}

impl DispatcherInner {
    fn live(&self, armed_for: u64) -> bool {
        !self.disposed.load(Ordering::SeqCst) && armed_for == self.generation.load(Ordering::SeqCst)
    }

    fn limits_of(&self, routine: &BotEventRoutine) -> EventLimits {
        self.deps.limits.as_ref().map(|f| f(routine)).unwrap_or_default()
    }

    /// An event was accepted. One that is tried again has run before.
    fn took_in(&self, routine: &BotEventRoutine, event_id: &str, retries: Option<usize>) {
        if retries.unwrap_or(0) == 0 {
            locked(&self.never_run).insert(event_key(routine, event_id));
        }
    }

    fn on_error(&self, err: String) {
        if let Some(f) = &self.deps.on_error {
            f(err);
        }
    }

    /// Counts `work` in `idle()` and reports its failure.
    fn track(self: &Arc<Self>, work: BoxFuture<'static, Result<(), String>>) {
        let this = self.clone();
        let counted = self.pending.start();
        spawn_scoped(async move {
            let _counted = counted;
            if let Err(error) = work.await {
                this.on_error(error);
            }
        });
    }

    /// Runs an admission to its end even when its caller stops waiting: it may have saved a
    /// receipt whose run still has to start.
    async fn admit<T: Send + 'static>(
        self: &Arc<Self>,
        work: BoxFuture<'static, Result<T, String>>,
    ) -> Result<T, String> {
        let counted = self.pending.start();
        spawn_scoped(async move {
            let _counted = counted;
            work.await
        })
        .await
        .map_err(|error| error.to_string())?
    }

    fn with_running(
        &self,
        routine: &BotEventRoutine,
        event_id: &str,
        payload: &str,
        at: i64,
        watch_revision: Option<i64>,
        retries: Option<usize>,
        execution: BotEventExecutionSnapshot,
    ) -> Vec<BotEventReceipt> {
        let mut others: Vec<BotEventReceipt> =
            routine.running.clone().unwrap_or_default().into_iter().filter(|e| e.event_id != event_id).collect();
        others.push(BotEventReceipt {
            event_id: event_id.to_owned(),
            payload: payload.to_owned(),
            at,
            watch_revision,
            claim_pending: if self.deps.claim_routine_execution.is_some() { Some(true) } else { None },
            execution: Some(execution),
            retries: retries.filter(|&r| r > 0),
        });
        others
    }

    async fn prepare(&self, routine: &BotEventRoutine) -> Result<BotEventExecutionSnapshot, String> {
        if self.deps.claim_routine_execution.is_some() && self.deps.prepare_routine_execution.is_none() {
            return Err("Protected event ownership requires an original-choice preparation.".to_owned());
        }
        let choice_hash = match &self.deps.prepare_routine_execution {
            Some(f) => {
                let hash = f(routine.clone()).await?;
                if !is_hex_64(&hash) {
                    return Err("The protected event preparation is invalid.".to_owned());
                }
                Some(hash)
            }
            None => None,
        };
        Ok(BotEventExecutionSnapshot {
            name: routine.name.clone(),
            prompt: routine.prompt.clone(),
            trigger: routine.trigger.clone(),
            created_at: routine.created_at,
            updated_at: routine.updated_at,
            condition: routine.connector.as_ref().map(|c| c.condition.clone()),
            choice_hash,
        })
    }

    fn arm_held(self: &Arc<Self>, owner_key: String, routine_id: String, at: i64, armed_for: u64) {
        if !self.live(armed_for) {
            return;
        }
        let key = format!("{owner_key}\0{routine_id}");
        let delay = (at - (self.deps.now)()).max(0) as u64;
        let this = self.clone();
        let fired = key.clone();
        self.held_timers.arm(&key, (), |token| {
            (self.deps.set_timer)(
                Box::new(move || {
                    if this.held_timers.fire(&fired, token) && this.live(armed_for) {
                        let held = this.clone();
                        this.track(Box::pin(async move { held.release_held(owner_key, routine_id, armed_for).await }));
                    }
                }),
                delay,
            )
        });
    }

    fn later(
        self: &Arc<Self>,
        ms: u64,
        work: impl FnOnce(Arc<Self>) -> BoxFuture<'static, Result<(), String>> + Send + 'static,
        armed_for: u64,
    ) {
        if !self.live(armed_for) {
            return;
        }
        let key = self.recoveries.fetch_add(1, Ordering::SeqCst).to_string();
        let this = self.clone();
        let fired = key.clone();
        self.recovery_timers.arm(&key, (), |token| {
            (self.deps.set_timer)(
                Box::new(move || {
                    if this.recovery_timers.fire(&fired, token) && this.live(armed_for) {
                        this.track(work(this.clone()));
                    }
                }),
                ms,
            )
        });
    }

    fn retry_wait(attempt: u32) -> u64 {
        let shift = attempt.min(20);
        REQUEUE_RECONCILE_MS.saturating_mul(1u64 << shift).min(REQUEUE_RECONCILE_MAX_MS)
    }

    async fn claim_and_start(
        self: Arc<Self>,
        routine: BotEventRoutine,
        event: BotRoutineEvent,
        armed_for: u64,
    ) -> Result<(), String> {
        if !self.live(armed_for)
            || event.is_current.as_ref().is_some_and(|f| !f())
            || (self.deps.is_paused)(routine.bot_id.clone()).await
        {
            return Ok(());
        }
        let event_id = event.event_id.clone();
        let is_current = event.is_current.clone();
        let this = self.clone();
        let claim_res = self
            .deps
            .store
            .mutate_routine(
                &routine.bot_id,
                &routine.id,
                Box::new(move |current, _| {
                    Box::pin(async move {
                        let Some(receipt) = current
                            .running
                            .as_ref()
                            .and_then(|r| r.iter().find(|row| row.event_id == event_id))
                            .cloned()
                        else {
                            return Ok((None, serde_json::Value::Null));
                        };
                        if !current.enabled
                            || !same_source(&current, &receipt)
                            || !this.live(armed_for)
                            || is_current.as_ref().is_some_and(|f| !f())
                        {
                            return Ok((None, serde_json::Value::Null));
                        }
                        if receipt.watch_revision.is_some_and(|rev| rev != current.updated_at) {
                            return Ok((None, serde_json::Value::Null));
                        }
                        let original = receipt
                            .execution
                            .as_ref()
                            .map(|ex| original_task(&current, ex))
                            .unwrap_or_else(|| current.clone());
                        if receipt.claim_pending == Some(true) {
                            let Some(claim_fn) = &this.deps.claim_routine_execution else {
                                return Err(
                                    "The prepared event's protected execution choice is unavailable.".to_owned()
                                );
                            };
                            claim_fn(
                                original.clone(),
                                DispatchedRunEvent {
                                    event_id: receipt.event_id.clone(),
                                    source: trigger_kind_str(&original.trigger),
                                    payload: receipt.payload.clone(),
                                    retries: receipt.retries,
                                    first_run: false,
                                },
                                receipt.execution.as_ref().and_then(|ex| ex.choice_hash.clone()),
                            )
                            .await?;
                            if !this.live(armed_for) || is_current.as_ref().is_some_and(|f| !f()) {
                                return Ok((None, serde_json::Value::Null));
                            }
                            let mut ready = receipt.clone();
                            ready.claim_pending = None;
                            let mut next = current.clone();
                            if let Some(ref mut list) = next.running {
                                for row in list.iter_mut() {
                                    if row.event_id == event_id {
                                        *row = ready.clone();
                                    }
                                }
                            }
                            let val = serde_json::json!({ "routine": next, "event": ready });
                            return Ok((Some(next), val));
                        }
                        let val = serde_json::json!({ "routine": current, "event": receipt });
                        Ok((None, val))
                    })
                }),
                None,
            )
            .await;

        let claimed_val = match claim_res {
            Ok(Some(v)) if !v.is_null() => Some(v),
            Ok(_) => None,
            Err(err) => {
                if let Some(f) = &self.deps.claim_failed
                    && let Err(report_err) = f(routine.clone(), err.clone()).await
                {
                    self.on_error(report_err);
                }
                return Err(err);
            }
        };
        if let Some(val) = claimed_val {
            let claimed_routine: BotEventRoutine =
                serde_json::from_value(val["routine"].clone()).map_err(|e| e.to_string())?;
            let claimed_event: BotEventReceipt =
                serde_json::from_value(val["event"].clone()).map_err(|e| e.to_string())?;
            if let Some(f) = &self.deps.claim_recovered
                && let Err(e) = f(claimed_routine.clone()).await
            {
                self.on_error(e);
            }
            if !(self.deps.is_paused)(claimed_routine.bot_id.clone()).await {
                let start_event = BotRoutineEvent { is_current: event.is_current, ..replayed(claimed_event) };
                let this2 = self.clone();
                self.track(Box::pin(async move { this2.start(claimed_routine, start_event, armed_for).await }));
            }
        }
        Ok(())
    }

    async fn start(
        self: Arc<Self>,
        mut routine: BotEventRoutine,
        event: BotRoutineEvent,
        armed_for: u64,
    ) -> Result<(), String> {
        let key = event_key(&routine, &event.event_id);
        if !self.live(armed_for) || event.is_current.as_ref().is_some_and(|f| !f()) {
            return Ok(());
        }
        if !locked(&self.active).insert(key.clone()) {
            return Ok(());
        }
        let owner = self.clone();
        let run_key = key.clone();
        let _active = Defer::new(move || {
            locked(&owner.active).remove(&key);
        });
        let mut settled = false;
        let mut grant: Option<RunGrant> = None;

        let run_result: Result<(), String> = async {
            let fresh = self.deps.store.list(&routine.bot_id).await?.into_iter().find(|item| item.id == routine.id);
            let Some(fresh) = fresh else {
                return Ok(());
            };
            let accepted =
                fresh.running.as_ref().and_then(|r| r.iter().find(|i| i.event_id == event.event_id)).cloned();
            let Some(accepted) = accepted else {
                return Ok(());
            };
            if !fresh.enabled || accepted.claim_pending == Some(true) {
                return Ok(());
            }
            if !same_source(&fresh, &accepted) {
                settled = true;
                return Ok(());
            }
            routine = fresh;
            if matches!(routine.trigger, BotRoutineTrigger::Watch { .. }) {
                if accepted.watch_revision.is_some_and(|rev| routine.updated_at != rev) {
                    settled = true;
                    return Ok(());
                }
                if let Some(auth_fn) = &self.deps.authorize_run {
                    match auth_fn(routine.clone()).await {
                        Ok(g) => grant = Some(g),
                        Err(_) => return Ok(()),
                    }
                }
                let ready = self.deps.store.list(&routine.bot_id).await?.into_iter().find(|item| item.id == routine.id);
                let Some(ready) = ready else {
                    return Ok(());
                };
                if !ready.enabled {
                    return Ok(());
                }
                let Some(cur_receipt) =
                    ready.running.as_ref().and_then(|r| r.iter().find(|i| i.event_id == event.event_id))
                else {
                    return Ok(());
                };
                if cur_receipt.watch_revision.is_some_and(|rev| ready.updated_at != rev) {
                    settled = true;
                    return Ok(());
                }
                routine = ready;
            }
            if !self.live(armed_for)
                || event.is_current.as_ref().is_some_and(|f| !f())
                || grant.as_ref().is_some_and(|g| g.signal.is_aborted())
            {
                return Ok(());
            }
            let receipt =
                routine.running.as_ref().and_then(|r| r.iter().find(|row| row.event_id == event.event_id)).cloned();
            if let Some(ref rec) = receipt {
                if rec.claim_pending == Some(true) || !same_source(&routine, rec) {
                    return Ok(());
                }
                if let Some(ref exec) = rec.execution {
                    routine = original_task(&routine, exec);
                }
            }
            let run_ev = DispatchedRunEvent {
                event_id: event.event_id.clone(),
                source: trigger_kind_str(&routine.trigger),
                payload: event.payload.clone(),
                retries: event.retries,
                first_run: locked(&self.never_run).remove(&run_key),
            };
            settled = (self.deps.run)(routine.clone(), run_ev, grant.as_ref().map(|g| g.signal.clone())).await?;
            Ok(())
        }
        .await;

        drop(grant);
        if settled {
            let ev_id = event.event_id.clone();
            let settle_res = self
                .deps
                .store
                .mutate_routine(
                    &routine.bot_id,
                    &routine.id,
                    Box::new(move |mut current, _| {
                        Box::pin(async move {
                            let before = current.running.as_ref().map_or(0, Vec::len);
                            let kept: Vec<BotEventReceipt> = current
                                .running
                                .clone()
                                .unwrap_or_default()
                                .into_iter()
                                .filter(|e| e.event_id != ev_id)
                                .collect();
                            if kept.len() == before {
                                return Ok((None, serde_json::Value::Null));
                            }
                            current.running = if kept.is_empty() { None } else { Some(kept) };
                            Ok((Some(current), serde_json::Value::Null))
                        })
                    }),
                    None,
                )
                .await;
            if let Err(err) = settle_res {
                self.on_error(err);
            }
        }
        run_result
    }

    fn show_drops(
        self: Arc<Self>,
        owner_key: String,
        routine_id: String,
        armed_for: u64,
        attempt: u32,
    ) -> BoxFuture<'static, Result<(), String>> {
        Box::pin(async move {
            if !self.live(armed_for) {
                return Ok(());
            }
            let read_res = self
                .deps
                .store
                .mutate_routine(
                    &owner_key,
                    &routine_id,
                    Box::new(|current, _| {
                        Box::pin(async move { Ok((None, serde_json::to_value(current).map_err(|e| e.to_string())?)) })
                    }),
                    None,
                )
                .await;
            let routine: BotEventRoutine = match read_res {
                Ok(Some(v)) => serde_json::from_value(v).map_err(|e| e.to_string())?,
                Ok(None) => return Ok(()),
                Err(err) => {
                    self.on_error(err);
                    let ok = owner_key.clone();
                    let rid = routine_id.clone();
                    self.later(
                        Self::retry_wait(attempt),
                        move |this| Box::pin(async move { this.show_drops(ok, rid, armed_for, attempt + 1).await }),
                        armed_for,
                    );
                    return Ok(());
                }
            };
            let notices = routine.drop_notices.clone().unwrap_or_default();
            if notices.is_empty() {
                return Ok(());
            }
            let mut outcomes: HashMap<String, (Vec<BotEventDropPart>, bool)> = HashMap::new();
            for notice in notices {
                let notice_key = format!("{owner_key}\0{routine_id}\0{}", notice.id);
                if !locked(&self.showing_notices).insert(notice_key.clone()) {
                    continue;
                }
                let owner = self.clone();
                let shown_key = notice_key.clone();
                let _showing = Defer::new(move || {
                    locked(&owner.showing_notices).remove(&shown_key);
                });
                let mut parts = locked(&self.shown_parts)
                    .entry(notice_key.clone())
                    .or_insert_with(|| notice.done.clone().unwrap_or_default())
                    .clone();
                let mut failed = false;
                if let Some(hd) = &self.deps.held_dropped {
                    match hd(routine.clone(), notice.held.clone(), notice.reason.clone(), parts.clone()).await {
                        Ok(shown) => {
                            for part in shown.done {
                                if !parts.contains(&part) {
                                    parts.push(part);
                                }
                            }
                            if let Some(err) = shown.failed {
                                failed = true;
                                self.on_error(err);
                            }
                        }
                        Err(err) => {
                            failed = true;
                            self.on_error(err);
                        }
                    }
                }
                locked(&self.shown_parts).insert(notice_key, parts.clone());
                outcomes.insert(notice.id, (parts, failed));
            }
            if outcomes.is_empty() {
                return Ok(());
            }
            let retry_flag = Arc::new(AtomicBool::new(false));
            let rf = retry_flag.clone();
            let outcomes_clone = outcomes.clone();
            let this_err = self.clone();
            let write_res = self
                .deps
                .store
                .mutate_routine(
                    &owner_key,
                    &routine_id,
                    Box::new(move |mut current, _| {
                        Box::pin(async move {
                            let mut kept = Vec::new();
                            for mut notice in current.drop_notices.clone().unwrap_or_default() {
                                let Some((done, failed)) = outcomes_clone.get(&notice.id) else {
                                    kept.push(notice);
                                    continue;
                                };
                                if !*failed {
                                    continue;
                                }
                                let failures = notice.failures.unwrap_or(0) + 1;
                                if failures >= BOT_EVENT_DROP_NOTICE_TRIES {
                                    this_err.on_error(format!(
                                    "A dropped event's notice couldn't be shown after {failures} tries; it is given up."
                                ));
                                    continue;
                                }
                                rf.store(true, Ordering::SeqCst);
                                notice.done = Some(done.clone());
                                notice.failures = Some(failures);
                                kept.push(notice);
                            }
                            current.drop_notices = if kept.is_empty() { None } else { Some(kept) };
                            Ok((Some(current), serde_json::Value::Null))
                        })
                    }),
                    None,
                )
                .await;
            if let Err(err) = write_res {
                self.on_error(err);
                retry_flag.store(true, Ordering::SeqCst);
            }
            for (notice_id, (_, failed)) in outcomes {
                if !failed {
                    locked(&self.shown_parts).remove(&format!("{owner_key}\0{routine_id}\0{notice_id}"));
                }
            }
            if retry_flag.load(Ordering::SeqCst) {
                let ok = owner_key.clone();
                let rid = routine_id.clone();
                self.later(
                    Self::retry_wait(attempt),
                    move |this| Box::pin(async move { this.show_drops(ok, rid, armed_for, attempt + 1).await }),
                    armed_for,
                );
            }
            Ok(())
        })
    }

    fn reconcile_requeue(
        self: Arc<Self>,
        owner_key: String,
        routine_id: String,
        settles: Option<String>,
        not_before: Option<i64>,
        armed_for: u64,
        attempt: u32,
    ) -> BoxFuture<'static, Result<(), String>> {
        Box::pin(async move {
            if !self.live(armed_for) {
                return Ok(());
            }
            let read_res = self
                .deps
                .store
                .mutate_routine(
                    &owner_key,
                    &routine_id,
                    Box::new(|current, _| {
                        Box::pin(async move { Ok((None, serde_json::to_value(current).map_err(|e| e.to_string())?)) })
                    }),
                    None,
                )
                .await;
            let routine: BotEventRoutine = match read_res {
                Ok(Some(v)) => serde_json::from_value(v).map_err(|e| e.to_string())?,
                Ok(None) => return Ok(()),
                Err(err) => {
                    self.on_error(err);
                    let ok = owner_key.clone();
                    let rid = routine_id.clone();
                    self.later(
                        Self::retry_wait(attempt),
                        move |this| {
                            Box::pin(async move {
                                this.reconcile_requeue(ok, rid, settles, not_before, armed_for, attempt + 1).await
                            })
                        },
                        armed_for,
                    );
                    return Ok(());
                }
            };
            if !self.live(armed_for) {
                return Ok(());
            }
            let gap_ends = routine.last_run_at.unwrap_or(0) + self.limits_of(&routine).min_gap_ms;
            if routine.held.is_some() {
                self.arm_held(owner_key.clone(), routine_id.clone(), gap_ends, armed_for);
            }
            if let Some(ref settles_id) = settles
                && let Some(receipt) =
                    routine.running.as_ref().and_then(|r| r.iter().find(|e| e.event_id == *settles_id)).cloned()
                && routine.enabled
            {
                let now_ts = (self.deps.now)();
                let due = not_before.unwrap_or(gap_ends).max(now_ts + 1);
                let routine_c = routine.clone();
                let ev = replayed(receipt);
                self.later(
                    (due - now_ts).max(0) as u64,
                    move |this| Box::pin(async move { this.claim_and_start(routine_c, ev, armed_for).await }),
                    armed_for,
                );
            }
            if routine.drop_notices.as_ref().is_some_and(|n| !n.is_empty()) {
                self.show_drops(owner_key, routine_id, armed_for, 0).await?;
            }
            Ok(())
        })
    }

    async fn release_held(
        self: Arc<Self>,
        owner_key: String,
        routine_id: String,
        armed_for: u64,
    ) -> Result<(), String> {
        if !self.live(armed_for) || (self.deps.is_paused)(owner_key.clone()).await {
            return Ok(());
        }
        let now_ts = (self.deps.now)();
        let today = day_key(now_ts, &(self.deps.time_zone)())?;
        let retry_at: Arc<Mutex<Option<i64>>> = Arc::new(Mutex::new(None));
        let dropped: Arc<Mutex<Option<(BotEventRoutine, BotEventReceipt)>>> = Arc::new(Mutex::new(None));
        let ra = retry_at.clone();
        let dr = dropped.clone();
        let this = self.clone();

        let claimed = self
            .deps
            .store
            .mutate_routine(
                &owner_key,
                &routine_id,
                Box::new(move |routine, _| {
                    Box::pin(async move {
                        let Some(held) = routine.held.clone() else {
                            return Ok((None, serde_json::Value::Null));
                        };
                        if !routine.enabled {
                            return Ok((None, serde_json::Value::Null));
                        }
                        let limits = this.limits_of(&routine);
                        let gap_ends = routine.last_run_at.map(|t| t + limits.min_gap_ms).unwrap_or(i64::MIN);
                        if full(&routine) || now_ts < gap_ends {
                            let next_at = if full(&routine) {
                                gap_ends.max(now_ts + limits.min_gap_ms)
                            } else {
                                gap_ends.max(now_ts)
                            };
                            *locked(&ra) = Some(next_at);
                            return Ok((None, serde_json::Value::Null));
                        }
                        let count = routine.day.as_ref().filter(|day| day.key == today).map_or(0, |day| day.count);
                        if count >= limits.per_day {
                            *locked(&dr) = Some((routine.clone(), held));
                            let mut next = routine.clone();
                            next.held = None;
                            return Ok((Some(next), serde_json::Value::Null));
                        }
                        let execution = this.prepare(&routine).await?;
                        let mut next = routine.clone();
                        next.held = None;
                        next.running = Some(this.with_running(
                            &routine,
                            &held.event_id,
                            &held.payload,
                            now_ts,
                            held.watch_revision,
                            held.retries,
                            execution,
                        ));
                        next.last_run_at = Some(now_ts);
                        next.day = Some(BotEventDayCount { key: today, count: count + 1 });
                        let val = serde_json::json!({ "routine": routine, "event": held });
                        Ok((Some(next), val))
                    })
                }),
                None,
            )
            .await?;

        if let Some(val) = claimed
            && !val.is_null()
        {
            let r: BotEventRoutine = serde_json::from_value(val["routine"].clone()).map_err(|e| e.to_string())?;
            let h: BotEventReceipt = serde_json::from_value(val["event"].clone()).map_err(|e| e.to_string())?;
            self.took_in(&r, &h.event_id, h.retries);
            self.clone().claim_and_start(r, replayed(h), armed_for).await?;
        } else if let Some(at) = *locked(&retry_at) {
            self.arm_held(owner_key, routine_id, at, armed_for);
        }
        let dropped_val = locked(&dropped).take();
        if let Some((r, h)) = dropped_val
            && let Some(hd) = &self.deps.held_dropped
        {
            match hd(r, h, "daily_limit".to_owned(), Vec::new()).await {
                Ok(shown) => {
                    if let Some(err) = shown.failed {
                        self.on_error(err);
                    }
                }
                Err(err) => self.on_error(err),
            }
        }
        Ok(())
    }

    async fn rearm_one(self: &Arc<Self>, routine: BotEventRoutine, armed_for: u64) {
        if self.live(armed_for)
            && !routine.running.iter().flatten().any(|event| event.claim_pending == Some(true))
            && let Some(recovered) = &self.deps.claim_recovered
            && let Err(error) = recovered(routine.clone()).await
        {
            self.on_error(error);
        }
        for receipt in routine.running.clone().unwrap_or_default() {
            let replay = self.clone().claim_and_start(routine.clone(), replayed(receipt), armed_for);
            self.track(Box::pin(replay));
        }
        // Drops saved before a stop whose cards weren't shown (or cleared) yet.
        if routine.drop_notices.as_ref().is_some_and(|notices| !notices.is_empty()) {
            self.track(self.clone().show_drops(routine.bot_id.clone(), routine.id.clone(), armed_for, 0));
        }
        if routine.held.is_some() {
            let at = routine.last_run_at.unwrap_or(0) + self.limits_of(&routine).min_gap_ms;
            self.arm_held(routine.bot_id, routine.id, at, armed_for);
        }
    }

    async fn emit_inner(
        self: Arc<Self>,
        owner_key: String,
        routine_id: String,
        event: BotRoutineEvent,
        armed_for: u64,
    ) -> Result<BotRoutineEventOutcome, String> {
        if (self.deps.is_paused)(owner_key.clone()).await
            || event.is_current.as_ref().is_some_and(|f| !f())
            || (event.watch_revision.is_some() && !self.live(armed_for))
        {
            return Ok(BotRoutineEventOutcome::Disabled);
        }
        let now_ts = (self.deps.now)();
        let today = day_key(now_ts, &(self.deps.time_zone)())?;
        let payload = truncate_chars(&event.payload, self.payload_chars);
        let event_id = event.event_id.clone();
        let watch_rev = event.watch_revision;
        let retries = event.retries;
        let is_current = event.is_current.clone();
        let payload_c = payload.clone();
        let this = self.clone();

        let decision = self
            .deps
            .store
            .mutate_routine(
                &owner_key,
                &routine_id,
                Box::new(move |routine, _| {
                    Box::pin(async move {
                        if !routine.enabled
                            || is_current.as_ref().is_some_and(|f| !f())
                            || (watch_rev.is_some() && !this.live(armed_for))
                        {
                            return Ok((None, serde_json::json!({ "kind": "disabled" })));
                        }
                        if let Some(rev) = watch_rev {
                            let matches_watch = matches!(routine.trigger, BotRoutineTrigger::Watch { .. })
                                && routine.updated_at == rev
                                && routine
                                    .watch
                                    .as_ref()
                                    .and_then(|w| w.pending.as_ref())
                                    .is_some_and(|p| p.event_id == event_id);
                            if !matches_watch {
                                return Ok((None, serde_json::json!({ "kind": "disabled" })));
                            }
                        }
                        if routine.running.as_ref().is_some_and(|r| {
                            r.iter().any(|row| row.event_id == event_id && row.claim_pending == Some(true))
                        }) {
                            return Ok((None, serde_json::json!({ "kind": "queued", "routine": routine })));
                        }
                        if routine.seen_event_ids.contains(&event_id)
                            || routine.held.as_ref().is_some_and(|h| h.event_id == event_id)
                            || routine.running.as_ref().is_some_and(|r| r.iter().any(|row| row.event_id == event_id))
                        {
                            return Ok((None, serde_json::json!({ "kind": "duplicate" })));
                        }
                        let mut seen = routine.seen_event_ids.clone();
                        seen.push(event_id.clone());
                        if seen.len() > BOT_ROUTINE_EVENT_SEEN_IDS {
                            seen = seen.split_off(seen.len() - BOT_ROUTINE_EVENT_SEEN_IDS);
                        }
                        let limits = this.limits_of(&routine);
                        let count = routine.day.as_ref().filter(|day| day.key == today).map_or(0, |day| day.count);
                        if count >= limits.per_day {
                            let mut next = routine.clone();
                            next.seen_event_ids = seen;
                            return Ok((Some(next), serde_json::json!({ "kind": "daily_limit" })));
                        }
                        let gap_ends = routine.last_run_at.map(|t| t + limits.min_gap_ms).unwrap_or(i64::MIN);
                        let next_allowed =
                            if full(&routine) { gap_ends.max(now_ts + limits.min_gap_ms) } else { gap_ends };
                        if now_ts < next_allowed {
                            let held_payload = match (&routine.held, &this.deps.merge_held) {
                                (Some(existing_held), Some(merge)) => truncate_chars(
                                    &merge(existing_held, &event_id, &payload_c, &routine),
                                    this.payload_chars,
                                ),
                                _ => payload_c.clone(),
                            };
                            let mut next = routine.clone();
                            next.seen_event_ids = seen;
                            next.held = Some(BotEventReceipt {
                                event_id: event_id.clone(),
                                payload: held_payload,
                                at: now_ts,
                                watch_revision: watch_rev,
                                claim_pending: None,
                                execution: None,
                                retries: None,
                            });
                            return Ok((Some(next), serde_json::json!({ "kind": "held", "at": next_allowed })));
                        }
                        let execution = this.prepare(&routine).await?;
                        if is_current.as_ref().is_some_and(|f| !f()) || (watch_rev.is_some() && !this.live(armed_for)) {
                            return Ok((None, serde_json::json!({ "kind": "disabled" })));
                        }
                        let mut next = routine.clone();
                        next.seen_event_ids = seen;
                        next.running = Some(
                            this.with_running(&routine, &event_id, &payload_c, now_ts, watch_rev, retries, execution),
                        );
                        next.last_run_at = Some(now_ts);
                        next.day = Some(BotEventDayCount { key: today, count: count + 1 });
                        Ok((Some(next), serde_json::json!({ "kind": "queued", "routine": routine })))
                    })
                }),
                None,
            )
            .await?;

        let Some(dec) = decision else {
            return Ok(BotRoutineEventOutcome::Unknown);
        };
        match dec["kind"].as_str().unwrap_or("") {
            "disabled" => Ok(BotRoutineEventOutcome::Disabled),
            "duplicate" => Ok(BotRoutineEventOutcome::Duplicate),
            "daily_limit" => Ok(BotRoutineEventOutcome::DailyLimit),
            "held" => {
                let at = dec["at"].as_i64().unwrap_or(now_ts);
                self.arm_held(owner_key, routine_id, at, armed_for);
                Ok(BotRoutineEventOutcome::Held)
            }
            "queued" => {
                let r: BotEventRoutine = serde_json::from_value(dec["routine"].clone()).map_err(|e| e.to_string())?;
                let mut ev = event;
                ev.payload = payload;
                self.took_in(&r, &ev.event_id, ev.retries);
                self.clone().claim_and_start(r, ev, armed_for).await?;
                Ok(BotRoutineEventOutcome::Queued)
            }
            _ => Ok(BotRoutineEventOutcome::Unknown),
        }
    }

    async fn requeue_inner(
        self: Arc<Self>,
        owner_key: String,
        routine_id: String,
        event: BotRoutineEvent,
        combine: CombineHeld,
        options: RequeueOptions,
        armed_for: u64,
    ) -> Result<(), String> {
        if !self.live(armed_for) {
            return Ok(());
        }
        let retries = event.retries.unwrap_or(0) + 1;
        let dropped = Arc::new(AtomicBool::new(false));
        let dr = dropped.clone();
        let this = self.clone();
        let settles = options.settles.clone();
        let refund = options.refund;
        let not_before = options.not_before;
        let max_retries = options.max_retries;
        let ev_id = event.event_id.clone();
        let ev_payload = event.payload.clone();
        let ev_rev = event.watch_revision;

        let mutate_res = self
            .deps
            .store
            .mutate_routine(
                &owner_key,
                &routine_id,
                Box::new(move |routine, _| {
                    Box::pin(async move {
                        if routine.held.as_ref().is_some_and(|h| h.event_id == ev_id) {
                            return Ok((None, serde_json::Value::Null));
                        }
                        if let Some(ref s) = settles
                            && !routine.running.as_ref().is_some_and(|r| r.iter().any(|e| e.event_id == *s))
                        {
                            return Ok((None, serde_json::Value::Null));
                        }
                        let before_len = routine.running.as_ref().map_or(0, Vec::len);
                        let kept_running: Vec<BotEventReceipt> = routine
                            .running
                            .clone()
                            .unwrap_or_default()
                            .into_iter()
                            .filter(|e| settles.as_deref() != Some(e.event_id.as_str()))
                            .collect();
                        let mut settled = routine.clone();
                        settled.running = if kept_running.is_empty() { None } else { Some(kept_running) };
                        let day = routine.day.clone().map(|mut day| {
                            if refund {
                                day.count = day.count.saturating_sub(1);
                            }
                            day
                        });
                        if !routine.enabled {
                            if settled.running.as_ref().map_or(0, Vec::len) == before_len {
                                return Ok((None, serde_json::Value::Null));
                            }
                            return Ok((Some(settled), serde_json::Value::Null));
                        }
                        if let Some(max_r) = max_retries
                            && retries > max_r
                        {
                            let notice = BotEventDropNotice {
                                id: format!("{ev_id}:retries"),
                                reason: "retries".to_owned(),
                                held: BotEventReceipt {
                                    event_id: ev_id.clone(),
                                    payload: ev_payload.clone(),
                                    at: (this.deps.now)(),
                                    watch_revision: None,
                                    claim_pending: None,
                                    execution: None,
                                    retries: Some(retries - 1),
                                },
                                done: None,
                                failures: None,
                            };
                            dr.store(true, Ordering::SeqCst);
                            let mut notices: Vec<BotEventDropNotice> = routine
                                .drop_notices
                                .clone()
                                .unwrap_or_default()
                                .into_iter()
                                .filter(|n| n.id != notice.id)
                                .collect();
                            notices.push(notice);
                            settled.drop_notices = Some(notices);
                            settled.day = day;
                            return Ok((Some(settled), serde_json::Value::Null));
                        }
                        let combined = combine(&ev_payload, routine.held.as_ref().map(|h| h.payload.as_str()));
                        let payload = truncate_chars(&combined, this.payload_chars);
                        let gap = this.limits_of(&routine).min_gap_ms;
                        let held = match routine.held {
                            Some(mut existing) => {
                                existing.payload = payload;
                                existing.retries = Some(existing.retries.unwrap_or(0).max(retries));
                                existing
                            }
                            None => BotEventReceipt {
                                event_id: ev_id.clone(),
                                payload,
                                at: (this.deps.now)(),
                                watch_revision: ev_rev,
                                claim_pending: None,
                                execution: None,
                                retries: Some(retries),
                            },
                        };
                        let last_run_at = match not_before {
                            Some(nb) => Some(routine.last_run_at.unwrap_or(0).max(nb - gap)),
                            None => routine.last_run_at,
                        };
                        settled.held = Some(held);
                        settled.last_run_at = last_run_at;
                        settled.day = day;
                        let at = last_run_at.unwrap_or(0) + gap;
                        Ok((Some(settled), serde_json::json!(at)))
                    })
                }),
                None,
            )
            .await;

        let at_val = match mutate_res {
            Ok(v) => v,
            Err(err) => {
                let this2 = self.clone();
                let ok = owner_key.clone();
                let rid = routine_id.clone();
                let settles_c = options.settles.clone();
                let nb = options.not_before;
                self.track(Box::pin(
                    async move { this2.reconcile_requeue(ok, rid, settles_c, nb, armed_for, 0).await },
                ));
                return Err(err);
            }
        };
        if let Some(at) = at_val.and_then(|v| v.as_i64()) {
            self.arm_held(owner_key.clone(), routine_id.clone(), at, armed_for);
        }
        if dropped.load(Ordering::SeqCst) {
            self.clone().show_drops(owner_key.clone(), routine_id.clone(), armed_for, 0).await?;
        }
        Ok(())
    }
}

/// `BotRoutineEventDispatcher`.
#[derive(Clone)]
pub struct BotRoutineEventDispatcher {
    inner: Arc<DispatcherInner>,
}

impl BotRoutineEventDispatcher {
    /// `emit`.
    pub async fn emit(
        &self,
        owner_key: &str,
        routine_id: &str,
        event: BotRoutineEvent,
    ) -> Result<BotRoutineEventOutcome, String> {
        let armed_for = self.inner.generation.load(Ordering::SeqCst);
        let work = self.inner.clone().emit_inner(owner_key.to_owned(), routine_id.to_owned(), event, armed_for);
        self.inner.admit(Box::pin(work)).await
    }

    /// `rearm`: after a restart, replay accepted events whose run wasn't recorded, and re-arm held ones.
    pub async fn rearm(&self, routines: Vec<BotEventRoutine>) -> Result<(), String> {
        self.rearm_future(Box::pin(std::future::ready(Ok(routines)))).await
    }

    /// `rearm` with routines still loading: a stop while they load starts nothing.
    pub async fn rearm_future(
        &self,
        routines: BoxFuture<'static, Result<Vec<BotEventRoutine>, String>>,
    ) -> Result<(), String> {
        let armed_for = self.inner.generation.load(Ordering::SeqCst);
        let this = self.inner.clone();
        self.inner
            .admit(Box::pin(async move {
                for routine in routines.await? {
                    this.rearm_one(routine, armed_for).await;
                }
                Ok(())
            }))
            .await
    }

    /// `requeue`.
    pub async fn requeue(
        &self,
        owner_key: &str,
        routine_id: &str,
        event: BotRoutineEvent,
        combine: impl Fn(&str, Option<&str>) -> String + Send + Sync + 'static,
        options: RequeueOptions,
    ) -> Result<(), String> {
        let armed_for = self.inner.generation.load(Ordering::SeqCst);
        let work = self.inner.clone().requeue_inner(
            owner_key.to_owned(),
            routine_id.to_owned(),
            event,
            Box::new(combine),
            options,
            armed_for,
        );
        self.inner.admit(Box::pin(work)).await
    }

    /// `dispose`.
    pub fn dispose(&self) {
        self.inner.disposed.store(true, Ordering::SeqCst);
        self.inner.generation.fetch_add(1, Ordering::SeqCst);
        self.inner.held_timers.clear();
        self.inner.recovery_timers.clear();
    }

    /// `resume`.
    pub fn resume(&self) {
        self.inner.disposed.store(false, Ordering::SeqCst);
    }

    /// `idle`: every admission and run started so far is decided, recorded and its receipt settled
    /// (or kept).
    pub async fn idle(&self) {
        self.inner.pending.idle().await;
    }
}

#[async_trait]
impl EventEmitPort for BotRoutineEventDispatcher {
    async fn emit(
        &self,
        owner_key: &str,
        routine_id: &str,
        event: BotRoutineEvent,
    ) -> Result<BotRoutineEventOutcome, String> {
        BotRoutineEventDispatcher::emit(self, owner_key, routine_id, event).await
    }
}

/// `createBotRoutineEventDispatcher`.
pub fn create_bot_routine_event_dispatcher(
    dependencies: BotRoutineEventDispatcherDependencies,
) -> BotRoutineEventDispatcher {
    let payload_chars = dependencies.payload_chars.unwrap_or(BOT_ROUTINE_EVENT_PAYLOAD_CHARS);
    BotRoutineEventDispatcher {
        inner: Arc::new(DispatcherInner {
            deps: dependencies,
            payload_chars,
            held_timers: TimerSlots::default(),
            recovery_timers: TimerSlots::default(),
            recoveries: AtomicU64::new(0),
            showing_notices: Mutex::new(HashSet::new()),
            shown_parts: Mutex::new(HashMap::new()),
            active: Mutex::new(HashSet::new()),
            never_run: Mutex::new(HashSet::new()),
            pending: Arc::default(),
            disposed: AtomicBool::new(false),
            generation: AtomicU64::new(0),
        }),
    }
}
