//! The routines of durable Bots on `aiden serve`: running them, and the tools a Bot plans its own
//! work with (`setScheduler` in `packages/cli/src/bots.ts`, `bot-durable.ts`).

use std::path::PathBuf;
use std::sync::{Arc, PoisonError, Weak};
use std::time::Duration;

use aiden_analytics::feature_reports::report_bot_routine_ran;
use aiden_bot_runtime::bot_message_sessions::block_on_handle;
use aiden_bot_runtime::bot_routines_tool::BotRoutineServicePort;
use aiden_bot_runtime::harness_host::SessionSlot;
use aiden_bots::capability::abort::BotAbortSignal;
use aiden_bots::proactive::{BotWaitStore, RoutineNoUpdateTracker};
use aiden_bots::routine_notes::BotRoutineNotesStore;
use aiden_bots::routine_proposals::{
    BotRoutineProposalService, BotRoutineProposalServiceDeps, ProposalConversationEntry,
};
use aiden_bots::scheduled_routines::{
    BotRoutineExecutor, BotRoutineExecutorDeps, BotRoutineExecutorPorts, BotRoutineHookEvent, BotRoutineService,
    BotRoutineServiceDeps, PendingFireReplays, ScheduleServiceCore, ScheduleStore,
};
use aiden_bots::wake_ups::{BotWakeUpDependencies, BotWakeUps};
use aiden_hooks::observe_bot_routine_hooks;
use aiden_schedule::service::ScheduledRunTrigger;
use aiden_schedule::types::{PendingRoutineFire, ScheduledRun, ScheduledTask};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use super::bot::snapshot::all_entries;
use super::{CliBots, CliScheduler};
use crate::bot_routines_proactive::{CLI_ROUTINE_DURABLE_REQUIRED, cli_bot_routine_request_id};
use crate::serve_hosts::CliBotRoutineExecutorFn;

mod ports;
mod tools;

/// How often fires that ended in the dark are looked at again.
const REPLAY_EVERY: Duration = Duration::from_secs(30);
/// Why a run ends early when the person changed its routine and left it on.
const ROUTINE_EDITED: &str = "Routine was changed.";

/// What a Bot's routines need from the scheduler and the Bots.
pub(super) struct CliRoutineHost {
    // The Bots own this host.
    bots: Weak<CliBots>,
    scheduler: Weak<CliScheduler>,
    store: ScheduleStore,
    executor: BotRoutineExecutor,
    pub(super) routines: BotRoutineService,
    pub(super) proposals: BotRoutineProposalService,
    wake_ups: BotWakeUps,
    waits: BotWaitStore,
    notes: BotRoutineNotesStore,
    no_update: RoutineNoUpdateTracker,
}

/// Runs blocking store work off the async threads.
pub(super) async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(work).await.map_err(|error| error.to_string())?
}

impl CliRoutineHost {
    fn new(bots: &Arc<CliBots>, scheduler: &Arc<CliScheduler>) -> Self {
        let runtime = tokio::runtime::Handle::current();
        let weak = Arc::downgrade(bots);
        let clock = Arc::clone(&bots.clock);
        let now: Arc<dyn Fn() -> i64 + Send + Sync> = Arc::new(move || clock.now_ms());
        let timezone: Arc<dyn Fn() -> String + Send + Sync> = Arc::new(aiden_schedule::tz::system_timezone);
        let dir = bots.agent_dir.clone();
        let profile_dir: Arc<dyn Fn() -> PathBuf + Send + Sync> = Arc::new(move || dir.clone());

        let store = ScheduleStore::from_real(Arc::clone(&scheduler.store));
        let core = ScheduleServiceCore::of_host(store.clone(), Arc::clone(&scheduler.service), runtime.clone());
        let (notes, waits) = (scheduler.bot_notes.clone(), scheduler.bot_waits.clone());
        let no_update = RoutineNoUpdateTracker::new();

        let (bot_store, pauses) = (Arc::clone(&bots.bot_store), Arc::clone(&bots.pauses));
        let closing = Arc::clone(&bots.host);
        let (removed_waits, removed_notes) = (waits.clone(), notes.clone());
        let (removed_from, removed_on) = (Arc::downgrade(bots), runtime.clone());
        let routines = BotRoutineService::new(BotRoutineServiceDeps {
            store: store.clone(),
            scheduler: core,
            bot_exists: Arc::new(move |id| !closing.is_closing(id) && bot_store.get(id).is_ok_and(|bot| bot.is_some())),
            is_paused: Some(Arc::new(move |id| {
                pauses.get(id).map(|pause| pause.is_some()).map_err(|error| error.to_string())
            })),
            default_timezone: Arc::clone(&timezone),
            notify_changed: None,
            routine_deleted: Some(Arc::new(move |bot_id, routine_id| {
                let (bots, bot, routine) = (removed_from.upgrade(), bot_id.to_owned(), routine_id.to_owned());
                let removed = block_on_handle(&removed_on, async move {
                    let Some(bots) = bots else { return Ok(()) };
                    bots.remove_routine_conversation(&bot, &routine).await
                });
                removed_waits.clear_for_routine(bot_id, routine_id)?;
                removed_notes.clear(bot_id, routine_id)?;
                removed
            })),
            routine_resumed: None,
            now: Some(Arc::clone(&now)),
        });
        let (cards, history) = (bots.bot_service.clone(), bots.bot_service.clone());
        let (cards_on, history_on) = (runtime.clone(), runtime.clone());
        let proposals = BotRoutineProposalService::new(BotRoutineProposalServiceDeps {
            profile_dir,
            routines: Arc::new(BotRoutineServicePort(routines.clone())),
            event_routines: None,
            default_timezone: Arc::clone(&timezone),
            append_entry: Arc::new(move |bot_id, kind, data| {
                let (cards, bot_id, kind) = (cards.clone(), bot_id.to_owned(), kind.to_owned());
                block_on_handle(&cards_on, async move {
                    cards.append_entry(&bot_id, &kind, Some(data), None).await.map(|_| ())
                })
            }),
            // The newest first.
            conversation_entries: Arc::new(move |bot_id| {
                let (history, bot_id) = (history.clone(), bot_id.to_owned());
                let opened = async move { history.conversation(&bot_id).await };
                let entries = all_entries(&block_on_handle(&history_on, opened)?)?;
                let entry = |record: aiden_bot_runtime::durable_harness::EntryRecord| ProposalConversationEntry {
                    kind: record.kind,
                    data: record.data.unwrap_or(Value::Null),
                };
                Ok(entries.into_iter().rev().map(entry).collect())
            }),
            on_settled: None,
            on_revised: None,
            suggestion_budget: None,
            owner_asked: None,
            now: Arc::clone(&now),
            new_id: Arc::new(|| uuid::Uuid::new_v4().to_string()),
        });
        let (listed, generations) = (store.clone(), Arc::clone(&bots.bot_store));
        let wake_ups = BotWakeUps::new(BotWakeUpDependencies {
            list: Arc::new(move || listed.list()),
            routines: routines.clone(),
            timezone,
            generation: Arc::new(move |id| generations.wake_up_generation(id).map_err(|error| error.to_string())),
            now: Arc::clone(&now),
        });
        let (port_bots, port_hooks) = (weak.clone(), weak.clone());
        let ports = ports::CliRoutinePorts::new(bots, runtime.clone(), notes.clone(), waits.clone(), no_update.clone());
        let ports: Arc<dyn BotRoutineExecutorPorts> = Arc::new(ports);
        let hook_runtime = runtime.clone();
        let (deliveries, tasks, reading) =
            (Arc::clone(&bots.deliveries), Arc::clone(&scheduler.store), runtime.clone());
        let executor = BotRoutineExecutor::new(BotRoutineExecutorDeps {
            store: store.clone(),
            ports: Arc::new(move || {
                let durable = port_bots.upgrade().is_some_and(|bots| bots.is_durable_active());
                if durable { Ok(Arc::clone(&ports)) } else { Err(CLI_ROUTINE_DURABLE_REQUIRED.to_owned()) }
            }),
            deliver: Some(Arc::new(move |result| {
                let notify = reading.block_on(tasks.get(&result.task_id)).is_none_or(|task| task.notify);
                deliveries.deliver(result, notify)
            })),
            after_run: None,
            hook_dispatch: Some(Arc::new(move |event| {
                if let Some(bots) = port_hooks.upgrade() {
                    let _on_runtime = hook_runtime.enter();
                    routine_ran(&bots, &event);
                }
            })),
            analytics: Some(Arc::new(|ran| report_bot_routine_ran(&ran.trigger, &ran.result))),
            broadcast: None,
            now: Some(now),
        });
        Self {
            bots: weak,
            scheduler: Arc::downgrade(scheduler),
            store,
            executor,
            routines,
            proposals,
            wake_ups,
            waits,
            notes,
            no_update,
        }
    }

    /// Runs one fire and records it. Cancelling it also ends the Bot's turn, or takes the message out
    /// of the Bot's queue, so nothing goes on that the person stopped. An edit that leaves the routine
    /// on stops nothing that has not started: the Bot still gets the fire.
    async fn run(
        self: Arc<Self>,
        task: ScheduledTask,
        run_id: Option<String>,
        trigger: ScheduledRunTrigger,
        cancel: CancellationToken,
    ) -> Result<ScheduledRun, String> {
        let fire = match &trigger {
            ScheduledRunTrigger::Automatic { .. } => Some(cli_bot_routine_request_id(&task.id, &trigger, 0, None)),
            _ => None,
        };
        let (task_id, bot_id) = (task.id.clone(), task.bot_id.clone().unwrap_or_default());
        let host = Arc::clone(&self);
        let waits = fire.is_some().then_some(task_id.as_str());
        let run = self
            .until_cancelled(cancel, waits, move |signal| host.executor.run_scheduled(task, run_id, trigger, signal));
        let (run, signal) = run.await;
        if let Some(fire) = fire
            && signal.aborted()
        {
            self.settle_cancelled(&bot_id, &task_id, &fire, &signal).await;
        }
        run
    }

    /// A run the person cancelled is over: its fire is not looked at again. After an edit only a turn
    /// that was cut short is over.
    async fn settle_cancelled(&self, bot_id: &str, task_id: &str, fire: &str, signal: &BotAbortSignal) {
        let Some(bots) = self.bots.upgrade().filter(|bots| !bots.stopping.is_cancelled()) else { return };
        if signal.reason() == ROUTINE_EDITED {
            // The run is in the routine's own conversation, or in the Bot's with the person.
            let own = SessionSlot::of(bot_id, Some(task_id));
            if !bots.was_dismissed(&own, fire).await && !bots.was_dismissed(&SessionSlot::main(bot_id), fire).await {
                return;
            }
        }
        let (store, task_id, fire) = (self.store.clone(), task_id.to_owned(), fire.to_owned());
        if let Err(error) = blocking(move || store.settle_routine_fire(&task_id, &fire)).await {
            eprintln!("aiden: a cancelled Bot routine could not be settled: {error}");
        }
    }

    /// Runs `run` with a signal that says why it must end. `waits` names the routine whose fire may
    /// stay with the Bot through an edit.
    async fn until_cancelled(
        &self,
        cancel: CancellationToken,
        waits: Option<&str>,
        run: impl FnOnce(BotAbortSignal) -> Result<ScheduledRun, String> + Send + 'static,
    ) -> (Result<ScheduledRun, String>, BotAbortSignal) {
        let signal = BotAbortSignal::new();
        let (watched, running) = (signal.clone(), signal.clone());
        let (scheduler, waits) = (self.scheduler.clone(), waits.map(ToOwned::to_owned));
        let watch = tokio::spawn(async move {
            cancel.cancelled().await;
            let edited = scheduler
                .upgrade()
                .zip(waits)
                .is_some_and(|(scheduler, task_id)| scheduler.service.is_being_edited(&task_id));
            watched.abort(if edited { ROUTINE_EDITED } else { "Routine was cancelled." });
        });
        let run = blocking(move || run(running)).await;
        watch.abort();
        (run, signal)
    }

    /// Settles the fires a stop or crash left open: a fire the Bot answered gets that answer, one it
    /// never got is sent now (`queuePendingRecovery`).
    async fn replay_fires(self: Arc<Self>, stop: CancellationToken) {
        let mut replays = PendingFireReplays::default();
        loop {
            let Some(scheduler) = self.scheduler.upgrade() else { return };
            let tasks = scheduler.store.list().await;
            replays.keep(&tasks);
            for task in tasks {
                if scheduler.is_running(&task.id) {
                    replays.running(&task.id, self.now());
                } else if let Some(fire) = replays.due(&task, self.now()) {
                    self.replay_fire(&scheduler, task, &fire, &mut replays).await;
                }
            }
            drop(scheduler);
            if let Some(bots) = self.bots.upgrade() {
                bots.answer_unsaved().await;
            }
            tokio::select! {
                () = stop.cancelled() => return,
                () = tokio::time::sleep(REPLAY_EVERY) => {}
            }
        }
    }

    async fn replay_fire(
        self: &Arc<Self>,
        scheduler: &Arc<CliScheduler>,
        task: ScheduledTask,
        fire: &PendingRoutineFire,
        replays: &mut PendingFireReplays,
    ) {
        let (host, claimed, now, id) = (Arc::clone(self), fire.clone(), self.now(), task.id.clone());
        let ran = scheduler.replay_claimed(&id, move |cancel| async move {
            let (runner, request_id, task_id) = (Arc::clone(&host), claimed.request_id.clone(), task.id.clone());
            let bot_id = task.bot_id.clone().unwrap_or_default();
            // A retry belongs to the routine as it was: main drops it when the routine changes.
            let waits = claimed.retry.is_none().then_some(task_id.as_str());
            let run = host.until_cancelled(cancel, waits, move |signal| {
                runner.executor.run_claimed(&task, &claimed, now, signal)
            });
            let (run, signal) = run.await;
            if let Err(error) = run {
                eprintln!("aiden: Bot routine {task_id} could not be checked again: {error}");
            }
            if signal.aborted() {
                host.settle_cancelled(&bot_id, &task_id, &request_id, &signal).await;
            }
        });
        if ran.await.is_some() {
            replays.replayed(&id, fire, scheduler.store.get(&id).await.as_ref(), self.now());
        }
    }

    fn now(&self) -> i64 {
        self.bots.upgrade().map_or(0, |bots| bots.clock.now_ms())
    }

    /// Removes everything a deleted Bot planned.
    async fn forget_bot(&self, bot_id: &str) -> Result<(), String> {
        self.no_update.clear(bot_id);
        let (routines, waits, bot_id) = (self.routines.clone(), self.waits.clone(), bot_id.to_owned());
        blocking(move || {
            routines.delete_routines_for_bot(&bot_id)?;
            waits.forget_bot(&bot_id)
        })
        .await
    }
}

impl CliBots {
    /// Runs this computer's Bot routines on `scheduler`, and lets Bots plan with it.
    pub fn attach_scheduler(self: &Arc<Self>, scheduler: &Arc<CliScheduler>) {
        self.host.bind(self);
        let host = Arc::new(CliRoutineHost::new(self, scheduler));
        *self.routine_host.lock().unwrap_or_else(PoisonError::into_inner) = Some(host);
        scheduler.set_bot_routine_executor(self.bot_routine_executor());
        *scheduler.bots.lock().unwrap_or_else(PoisonError::into_inner) = Arc::downgrade(self);
    }

    /// Ends and removes the conversation of a routine that is gone.
    pub(super) async fn remove_routine_conversation(&self, bot_id: &str, routine_id: &str) -> Result<(), String> {
        let slot = SessionSlot::of(bot_id, Some(routine_id));
        self.host.forget_conversations(|other| *other == slot);
        self.bot_service.destroy_routine(&slot).await
    }

    pub(super) fn routine_host(&self) -> Option<Arc<CliRoutineHost>> {
        self.routine_host.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Runs one fire of a Bot routine. It needs [`Self::attach_scheduler`].
    pub fn bot_routine_executor(self: &Arc<Self>) -> CliBotRoutineExecutorFn {
        let bots = Arc::downgrade(self);
        Arc::new(move |task, run_id, trigger, cancel| {
            let host = bots.upgrade().and_then(|bots| bots.routine_host());
            Box::pin(async move {
                host.ok_or_else(|| CLI_ROUTINE_DURABLE_REQUIRED.to_owned())?.run(task, run_id, trigger, cancel).await
            })
        })
    }

    /// Goes on with what was under way when this computer last stopped: messages nobody answered, and
    /// routine fires with no known end. Messages held through quiet hours show when those end.
    pub(super) fn recover(self: &Arc<Self>) {
        tokio::spawn(Arc::clone(&self.deliveries).show_held(self.stopping.clone()));
        let bots = Arc::clone(self);
        tokio::spawn(async move {
            // The fires look at what the Bots still answer.
            bots.answer_all_queued().await;
            if let Some(host) = bots.routine_host() {
                host.replay_fires(bots.stopping.clone()).await;
            }
        });
    }

    /// Removes the routines, wake-ups and waits of a Bot that is being deleted.
    pub(super) async fn forget_routines(self: &Arc<Self>, bot_id: &str) -> Result<(), String> {
        if let Some(host) = self.routine_host() {
            return host.forget_bot(bot_id).await;
        }
        let scheduler = CliScheduler::open(self.agent_dir.clone());
        CliRoutineHost::new(self, &scheduler).forget_bot(bot_id).await
    }
}

/// The hooks a person set for this Bot's routines. What they print goes to the server's log
/// (bots.ts:791).
fn routine_ran(bots: &CliBots, ran: &BotRoutineHookEvent) {
    let Some(service) = bots.daemon_chats.hook_service() else { return };
    observe_bot_routine_hooks(&service, &ran.event, &ran.cwd, &ran.payload, |bot_id, lines| {
        for line in aiden_hooks::hook_lines_for_log(&lines) {
            eprintln!("aiden: Bot {bot_id} routine hook: {line}");
        }
    });
}
