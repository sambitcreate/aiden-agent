//! Runs one accepted event through the routine executor (`main/services/bot-routine-events/runner.ts`).

use std::collections::HashMap;
use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use aiden_bots::scheduled_routines::{ScheduledRun, ScheduledRunTrigger, ScheduledTask, bot_routine_request_id};

use crate::dispatcher::{DispatchedRunEvent, EventClaimPort, EventPreparePort};
use crate::runtime_scope::{BotConnectorExecutionRestriction, run_restricted_scope};
use crate::store::BotEventRoutine;
use crate::tasks::Defer;
use crate::util::{AbortSignal, BoxFuture};

/// `withEventExecutionScope`: a connector routine runs with its own source restricted. `action` is
/// called inside the scope, so what it starts is restricted from the first step.
async fn with_event_execution_scope<T, F>(routine: &BotEventRoutine, action: impl FnOnce() -> F) -> Result<T, String>
where
    F: Future<Output = Result<T, String>>,
{
    let Some(connector) = &routine.connector else { return action().await };
    let restriction = BotConnectorExecutionRestriction {
        routine_id: routine.id.clone(),
        revision: routine.updated_at,
        binding: connector.binding.clone(),
        condition: (connector.binding.adapter == "composio-calendar-v1").then(|| connector.condition.clone()),
    };
    run_restricted_scope(restriction, async move { action().await }).await
}

/// Production model-ownership wiring sharing one source boundary across both store phases
/// (`createEventModelOwnershipPorts`).
pub fn create_event_model_ownership_ports(
    prepare: EventPreparePort,
    claim: EventClaimPort,
) -> (EventPreparePort, EventClaimPort) {
    let prepare: EventPreparePort = Arc::new(move |routine| {
        let prepare = prepare.clone();
        Box::pin(async move { with_event_execution_scope(&routine, || prepare(routine.clone())).await })
    });
    let claim: EventClaimPort = Arc::new(move |routine, event, hash| {
        let claim = claim.clone();
        Box::pin(async move { with_event_execution_scope(&routine, || claim(routine.clone(), event, hash)).await })
    });
    (prepare, claim)
}

/// `eventRoutineTask`.
pub fn event_routine_task(routine: &BotEventRoutine) -> ScheduledTask {
    ScheduledTask {
        id: routine.id.clone(),
        name: routine.name.clone(),
        mode: "llm".to_owned(),
        cron: String::new(),
        timezone: aiden_schedule::system_timezone(),
        prompt: Some(routine.prompt.clone()),
        permission: "read-only".to_owned(),
        bot_id: Some(routine.bot_id.clone()),
        chat_id: None,
        routine_schedule: None,
        source_proposal_id: None,
        wake_up: None,
        approved_read_actions: None,
        model_authored_prompt: false,
        enabled: routine.enabled,
        next_run_at: None,
        last_run_at: None,
        last_result: None,
        last_error: None,
        pending_routine_fires: Vec::new(),
        created_at: routine.created_at,
        updated_at: routine.updated_at,
    }
}

/// Minimal run-store port matching `BotRoutineExecutorDependencies["store"]`.
pub trait EventRunStorePort: Send + Sync {
    fn run_by_id(&self, task_id: &str, run_id: &str) -> BoxFuture<'static, Result<Option<ScheduledRun>, String>>;
    fn get(&self, task_id: &str) -> BoxFuture<'static, Result<Option<ScheduledTask>, String>>;
    fn settle_routine_fire(&self, task_id: &str, request_id: &str) -> BoxFuture<'static, Result<(), String>>;
    fn record_run(&self, run: ScheduledRun) -> BoxFuture<'static, Result<ScheduledRun, String>>;
}

/// Wrapper implementing `eventRoutineRunStore`: if `record_run` saves the run and then fails
/// because no scheduled task exists for `run.task_id`, returns the saved run instead of the error.
pub struct EventRoutineRunStore {
    inner: Arc<dyn EventRunStorePort>,
}

/// `eventRoutineRunStore`.
pub fn event_routine_run_store(store: Arc<dyn EventRunStorePort>) -> EventRoutineRunStore {
    EventRoutineRunStore { inner: store }
}

impl EventRunStorePort for EventRoutineRunStore {
    fn run_by_id(&self, task_id: &str, run_id: &str) -> BoxFuture<'static, Result<Option<ScheduledRun>, String>> {
        self.inner.run_by_id(task_id, run_id)
    }

    fn get(&self, task_id: &str) -> BoxFuture<'static, Result<Option<ScheduledTask>, String>> {
        self.inner.get(task_id)
    }

    fn settle_routine_fire(&self, task_id: &str, request_id: &str) -> BoxFuture<'static, Result<(), String>> {
        self.inner.settle_routine_fire(task_id, request_id)
    }

    fn record_run(&self, mut run: ScheduledRun) -> BoxFuture<'static, Result<ScheduledRun, String>> {
        let inner = self.inner.clone();
        Box::pin(async move {
            if run.id.is_empty() {
                run.id = aiden_core::IdSource::uuid(&aiden_core::RandomIds);
            }
            let task_id = run.task_id.clone();
            let run_id = run.id.clone();
            match inner.record_run(run).await {
                Ok(saved) => Ok(saved),
                Err(error) => {
                    let saved = inner.run_by_id(&task_id, &run_id).await.ok().flatten();
                    let task = inner.get(&task_id).await.ok().flatten();
                    if let (Some(saved), None) = (saved, task) {
                        return Ok(saved);
                    }
                    Err(error)
                }
            }
        })
    }
}

/// Options passed to the routine executor's `run`.
pub struct EventExecutorRunOptions {
    pub trigger: ScheduledRunTrigger,
    pub run_id: String,
    /// The event was never sent before.
    pub first_run: bool,
    pub signal: AbortSignal,
}

/// Dependencies for [`create_bot_event_runner`].
pub struct BotEventRunnerDependencies {
    pub execute: Arc<
        dyn Fn(ScheduledTask, EventExecutorRunOptions) -> BoxFuture<'static, Result<ScheduledRun, String>>
            + Send
            + Sync,
    >,
    pub undelivered: Arc<dyn Fn(&str) -> bool + Send + Sync>,
    pub run_started: Option<Arc<dyn Fn(&BotEventRoutine) + Send + Sync>>,
    pub run_ended: Option<Arc<dyn Fn(&BotEventRoutine) + Send + Sync>>,
}

/// `BotEventRunner`.
#[derive(Clone)]
pub struct BotEventRunner {
    deps: Arc<BotEventRunnerDependencies>,
    in_flight: Arc<Mutex<HashMap<u64, AbortSignal>>>,
    next_id: Arc<AtomicU64>,
}

impl BotEventRunner {
    /// `run`.
    pub async fn run(
        &self,
        routine: &BotEventRoutine,
        event: &DispatchedRunEvent,
        signal: Option<AbortSignal>,
    ) -> Result<bool, String> {
        let trigger = ScheduledRunTrigger::Event {
            event_id: event.event_id.clone(),
            source: event.source.to_owned(),
            payload: event.payload.clone(),
        };
        let request_id = bot_routine_request_id(&routine.id, &trigger);
        let controller = AbortSignal::new();
        let slot = self.next_id.fetch_add(1, Ordering::SeqCst);
        self.in_flight.lock().unwrap_or_else(PoisonError::into_inner).insert(slot, controller.clone());
        if let Some(run_started) = &self.deps.run_started {
            run_started(routine);
        }
        let _ended = Defer::new(|| {
            self.in_flight.lock().unwrap_or_else(PoisonError::into_inner).remove(&slot);
            if let Some(run_ended) = &self.deps.run_ended {
                run_ended(routine);
            }
        });
        let signal = match signal {
            Some(signal) => AbortSignal::any(&[signal, controller]),
            None => controller,
        };
        let options =
            EventExecutorRunOptions { trigger, run_id: request_id.clone(), first_run: event.first_run, signal };
        let execute = || (self.deps.execute)(event_routine_task(routine), options);
        let run = with_event_execution_scope(routine, execute).await?;
        Ok(run.id == request_id && !(self.deps.undelivered)(&request_id))
    }

    /// `abortAll`.
    pub fn abort_all(&self) {
        // Abort listeners run right away, so the lock is already free again.
        let running = std::mem::take(&mut *self.in_flight.lock().unwrap_or_else(PoisonError::into_inner));
        for controller in running.into_values() {
            controller.abort("This operation was aborted");
        }
    }
}

/// `createBotEventRunner`.
pub fn create_bot_event_runner(dependencies: BotEventRunnerDependencies) -> BotEventRunner {
    BotEventRunner {
        deps: Arc::new(dependencies),
        in_flight: Arc::new(Mutex::new(HashMap::new())),
        next_id: Arc::new(AtomicU64::new(0)),
    }
}
