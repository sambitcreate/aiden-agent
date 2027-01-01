//! What a quit ends, in which order, and how long each part may take (`runShutdownAndQuit` in
//! `main/index.ts`). The steps are registered in the kernel; [`App`]'s drop runs them.
//!
//! Replies settle before the work behind them, chats and spending are written before usage data
//! goes out, and the subsystems that own processes end side by side at the end. Quitting is
//! committed first (`services.quit`), so nothing new starts while this runs.

use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aiden_core::{Clock as _, SystemClock};
use aiden_feature_transcript::artifacts_panel::artifacts_panel_flush;
use aiden_kernel::{
    Feature, KernelBuilder, KernelError, KernelHost as _, Slot, TeardownEvent, TeardownOutcome, TeardownStep,
    TeardownWork,
};
use tokio::sync::oneshot::error::TryRecvError;

use crate::app::{App, AppEvent, SHUTDOWN_GENERATION_GRACE_MS, UiEvent};
use crate::environment_ui::files::save::SAVE_WAIT;
use crate::schedule_runtime::ScheduleUiEvent;
use crate::subagents_core::STOPPED_HELPERS_BUDGET;
use crate::subagents_ui::BACKGROUND_RUN_BUDGET;
use crate::turns::rollback::ROLLBACK_WAIT;

/// `TEARDOWN_ORDER`.
mod order {
    pub const LISTENERS: u32 = 0;
    pub const STORAGE_AND_VOICE: u32 = 10;
    pub const GENERATIONS: u32 = 20;
    pub const BACKGROUND_WORK: u32 = 30;
    pub const SUBAGENTS: u32 = 40;
    pub const ACCOUNTING_AND_ANALYTICS: u32 = 50;
    pub const REMOTE_ACCESS: u32 = 70;
    pub const SYNC_CLEANUP: u32 = 80;
    pub const BOT_STARTUP_DRAIN: u32 = 85;
    pub const SUBSYSTEMS: u32 = 90;
    pub const FINAL_FLUSH: u32 = 100;
}

/// The subsystems that end side by side.
const SUBSYSTEMS: &str = "subsystems";

/// What is saved once the replies ended. Each takes what it saves from the app before either
/// starts to write, and they write different files.
const LAST_WORDS: &str = "last words";
/// Cleaning up storage and writing the open file touch different files.
const FILES: &str = "files";

/// `SHUTDOWN_CEILING_SLACK_MS`: what the hard ceiling allows beyond the whole budget of every step
/// and of [`crate::quit`]'s release after them.
const CEILING_SLACK: Duration = Duration::from_secs(5);

/// `PRE_SHUTDOWN_BUDGET_MS.computerUseSettings`.
const COMPUTER_USE_SAVE_BUDGET: Duration = Duration::from_secs(5);

/// How long the scheduled runs may take to record their end, within the step's budget
/// (`SHUTDOWN_BUDGET_MS.schedule`).
const SCHEDULED_RUNS_WAIT: Duration = Duration::from_millis(5_500);

/// How much of [`SCHEDULED_RUNS_WAIT`] a run has once its reply ended, before it is cancelled.
const SCHEDULED_RUNS_GRACE: Duration = Duration::from_millis(2_500);

/// How long an exported chat or a saved picture may take to reach the disk.
const WRITES_WAIT: Duration = Duration::from_secs(4);

/// How long connectors may take to close (`SHUTDOWN_BUDGET_MS.mcpServers`), within the step's budget.
const CONNECTORS_WAIT: Duration = Duration::from_secs(2);

/// How long the person's hooks may take to end once they are stopped, as in `aiden serve`.
const HOOKS_WAIT: Duration = Duration::from_secs(2);

const fn ms(ms: u64) -> Duration {
    Duration::from_millis(ms)
}

fn work(work: impl FnOnce() + Send + 'static) -> Option<TeardownWork> {
    Some(Box::new(work))
}

/// The quit steps.
pub struct Teardown;

impl Feature<App> for Teardown {
    fn id(&self) -> &'static str {
        "teardown"
    }
    fn register(&self, builder: &mut KernelBuilder<App>) -> Result<(), KernelError> {
        builder.register_slot(&QUIT_CEILING)?;
        for step in steps() {
            builder.add_teardown_step(step)?;
        }
        Ok(())
    }
}

fn steps() -> Vec<TeardownStep<App>> {
    type Step = TeardownStep<App>;
    vec![
        Step::on_host("work that starts work", order::LISTENERS, ms(2_000), stop_starting_work),
        Step::on_host("background subagents", order::LISTENERS, BACKGROUND_RUN_BUDGET, stop_subagents),
        Step::on_worker("storage cleanup", order::STORAGE_AND_VOICE, ms(6_000), |s| s.storage.end_cleanup())
            .in_group(FILES),
        // The old file has already made way: ended now, the project would be without it.
        Step::on_worker("the file being saved", order::STORAGE_AND_VOICE, SAVE_WAIT, |s| {
            work(s.file_saves_on_their_way()?)
        })
        .in_group(FILES),
        Step::on_worker("files being written", order::STORAGE_AND_VOICE, WRITES_WAIT + ms(500), |s| {
            work(s.writes_on_their_way(WRITES_WAIT)?)
        })
        .in_group(FILES),
        // NOTE Review-H1-live-2: Live lets go of the microphone, its capture file and its session.
        Step::on_host("Aiden Live", order::STORAGE_AND_VOICE, ms(3_000), |s| s.live.shutdown()),
        Step::on_worker("replies", order::GENERATIONS, ms(SHUTDOWN_GENERATION_GRACE_MS + 1_000), settle_replies),
        Step::on_host("replies cut short", order::GENERATIONS, ms(6_000), save_replies_cut_short),
        Step::on_worker("finished replies", order::GENERATIONS, ms(2_000), save_finished_replies).in_group(LAST_WORDS),
        // After the replies: guidance a stopped one never read is back in its chat's box by now.
        Step::on_worker("unsent text", order::GENERATIONS, ms(2_000), crate::composer::drafts::save_on_quit)
            .in_group(LAST_WORDS),
        // The checks and jobs bound their own stops.
        Step::on_host("background jobs", order::BACKGROUND_WORK, ms(6_000), |s| s.goals.shutdown_checks()),
        Step::on_host("follow-through", order::BACKGROUND_WORK, ms(1_000), |s| s.services.github.shutdown()),
        // Their last words, their conversations and their runs.
        Step::on_worker("subagents", order::SUBAGENTS, STOPPED_HELPERS_BUDGET + ms(500), |s| {
            // Without the background half nothing ran, so nothing waits to be written.
            let handle = s.services.background.as_ref()?.runtime.handle().clone();
            let core = Arc::clone(&s.services.subagents_core);
            work(move || core.save_stopped_helpers(&handle))
        }),
        Step::on_worker("spending and usage", order::ACCOUNTING_AND_ANALYTICS, ms(1_000), |s| {
            let (spending, usage) = (Arc::clone(&s.services.limits.spending), Arc::clone(&s.services.limits.usage));
            work(move || {
                spending.flush();
                if let Err(error) = usage.flush() {
                    eprintln!("aiden: usage was not saved while quitting: {error}");
                }
            })
        }),
        Step::on_worker("usage data", order::ACCOUNTING_AND_ANALYTICS, ms(2_000), |s| {
            let analytics = Arc::clone(&s.services.analytics);
            work(move || analytics.shutdown(None))
        }),
        Step::on_worker("Remote Access", order::REMOTE_ACCESS, ms(5_000), |s| {
            let background = s.services.background.as_ref()?;
            let (remote, handle) = (Arc::clone(&background.remote), background.runtime.handle().clone());
            work(move || remote.stop_and_settle(&handle))
        }),
        Step::on_host("the window's own services", order::SYNC_CLEANUP, ms(1_000), |s| {
            // Before the Bots end: what the person deleted from a Bot's memory stays deleted.
            crate::bots::side_panel::memory::delete_before_quit(s);
            // `browserService.shutdown()` on quit: its file previews stop too.
            s.services.browser_files.shutdown();
            s.services.updater.dispose();
        }),
        Step::on_worker("Bot startup", order::BOT_STARTUP_DRAIN, ms(2_000), |s| {
            let started = s.services.bots.runtime.take_startup()?;
            work(move || drop(started.join()))
        }),
        Step::on_worker("Bot routines", order::BOT_STARTUP_DRAIN, ms(5_500), |s| {
            let routines = s.scheduled.bot_routines.take()?;
            work(move || routines.shutdown())
        }),
        // Before the studio asset store closes: the last Images edit, then the runs and their ledger.
        Step::on_host("the last image edit", order::SUBSYSTEMS, ms(1_000), crate::create_images::save_before_quit),
        Step::on_worker("image runs", order::SUBSYSTEMS, ms(5_000), crate::create_images::stop_runs),
        Step::on_host(
            "the last canvas edit",
            order::SUBSYSTEMS,
            ms(1_500),
            crate::create_images::save_canvas_before_quit,
        ),
        Step::on_worker("design canvas", order::SUBSYSTEMS, ms(3_000), |s| {
            let design = Arc::clone(&s.services.design);
            work(move || design.close_canvas())
        }),
        // Half of them put back would be neither the turn nor what was there before it.
        Step::on_worker("files of a turn being put back", order::SUBSYSTEMS, ROLLBACK_WAIT + ms(500), |s| {
            work(s.rollbacks_on_their_way()?)
        })
        .in_group(SUBSYSTEMS),
        Step::on_worker("saved pages' commands", order::SUBSYSTEMS, ms(4_000), |s| {
            artifacts_panel_flush(s);
            let artifacts = Arc::clone(&s.services.artifacts);
            work(move || artifacts.stop_page_work(ms(3_500)))
        })
        .in_group(SUBSYSTEMS),
        // `stopBackgroundHooks()` (`hook-service-main.ts:64-71`), after the replies and helpers whose end
        // starts them. A Bot that ends beside it starts none either.
        Step::on_worker("hooks", order::SUBSYSTEMS, HOOKS_WAIT + ms(500), |s| {
            // Without the background half none ran.
            let handle = s.services.background.as_ref()?.runtime.handle().clone();
            let setup = s.services.worktree_setup.clone();
            work(move || {
                if handle.block_on(async { tokio::time::timeout(HOOKS_WAIT, setup.shut_down()).await }).is_err() {
                    eprintln!("aiden: a hook did not end before Aiden quit");
                }
            })
        })
        .in_group(SUBSYSTEMS),
        Step::on_worker("the design's app servers", order::SUBSYSTEMS, ms(3_000), |s| {
            let design = Arc::clone(&s.services.design);
            work(move || design.stop_apps())
        })
        .in_group(SUBSYSTEMS),
        Step::on_worker("Bots", order::SUBSYSTEMS, ms(5_000), |s| {
            let bots = Arc::clone(&s.services.bots);
            work(move || bots.shutdown())
        })
        .in_group(SUBSYSTEMS),
        Step::on_worker("provider sign-in", order::SUBSYSTEMS, ms(2_000), |s| {
            let sign_in = Arc::clone(&s.services.background.as_ref()?.sign_in);
            work(move || sign_in.shutdown())
        })
        .in_group(SUBSYSTEMS),
        Step::on_worker("Computer Use", order::SUBSYSTEMS, ms(5_500), |s| {
            let computer_use = Arc::clone(&s.services.computer_use);
            work(move || computer_use.shutdown())
        })
        .in_group(SUBSYSTEMS),
        Step::on_worker("the browser", order::SUBSYSTEMS, ms(4_000), |s| {
            let (engine, extensions) = (s.services.browser.engine(), Arc::clone(&s.services.extensions));
            work(move || {
                extensions.end_visual_snapshots();
                engine.shutdown();
            })
        })
        .in_group(SUBSYSTEMS),
        Step::on_worker("Bot computers", order::SUBSYSTEMS, ms(5_000), |s| {
            let computers = Arc::clone(&s.services.bot_computers);
            work(move || computers.shutdown())
        })
        .in_group(SUBSYSTEMS),
        Step::on_worker("devices", order::SUBSYSTEMS, ms(12_000), |s| s.devices.begin_shutdown()).in_group(SUBSYSTEMS),
        Step::on_worker("connectors", order::SUBSYSTEMS, ms(3_000), |s| {
            let mcp = Arc::clone(&s.services.mcp);
            work(move || {
                // `mcpManager.closeAllWithin(2_000)`: nothing that still holds it can connect again.
                if !mcp.shutdown_within(CONNECTORS_WAIT) {
                    eprintln!("aiden: MCP servers did not close within the shutdown budget");
                }
            })
        })
        .in_group(SUBSYSTEMS),
        // `flushHistory()` and `prepareRestartHandoff()` or `shutdown()`. Main allows 2 s and 5 s,
        // and ends the shells when the helper is slower; here it gets 7 s, and then 3 s to end.
        Step::on_worker("terminals", order::SUBSYSTEMS, ms(12_000), crate::terminal::shutdown).in_group(SUBSYSTEMS),
        Step::on_worker("Apple Foundation Models", order::SUBSYSTEMS, ms(2_000), |s| {
            let models = Arc::clone(&s.services.foundation_models);
            work(move || models.settle_stops())
        })
        .in_group(SUBSYSTEMS),
        Step::on_worker("agent harnesses", order::SUBSYSTEMS, ms(4_000), |s| {
            let background = s.services.background.as_ref()?;
            let (harness, handle) = (Arc::clone(&background.antigravity), background.runtime.handle().clone());
            work(move || handle.block_on(harness.shutdown()))
        })
        .in_group(SUBSYSTEMS),
        Step::on_worker("the last records", order::FINAL_FLUSH, ms(3_000), final_flush).after_abandoned(),
    ]
}

/// `closeLazyIpcGroups`, `stopKeepAwake` and `shutdownGoalLoop`: nothing below may start more.
fn stop_starting_work(s: &mut App) {
    if let Some(background) = &s.services.background {
        // `llmClient.abortAll()`: no owed turn begins while the app is tearing down.
        background.service.shut_down_owed_turns();
    }
    // `btwService.shutdown()`: a side question is not saved, so nothing waits for its answer.
    s.services.btw.shutdown();
    // No goal round starts for a reply the quit itself ended.
    s.goals.engine.shutdown();
    s.scheduled.runtime.begin_quit();
    aiden_agent_runtime::cache_warming::stop_all_pi_cache_warmers();
    s.keep_awake.stop();
    s.dictation.pill.stop_following();
    s.services.foundation_models.dispose();
}

/// `llmClient.shutdown()`: stops the replies, waits for them to settle, then ends every provider
/// stream that is still open.
fn settle_replies(s: &mut App) -> Option<TeardownWork> {
    let background = s.services.background.as_ref()?;
    let (service, handle) = (background.service.clone(), background.runtime.handle().clone());
    let streams = Arc::clone(&background.stream_shutdown);
    work(move || {
        if !handle.block_on(service.shutdown(ms(SHUTDOWN_GENERATION_GRACE_MS))) {
            eprintln!("aiden: a reply did not settle before Aiden quit");
        }
        streams.abort_all();
    })
}

/// Saves what every stopped reply had written. A reply is saved by the window it runs in, which no
/// longer draws frames, so this takes the events a frame would have. The scheduled runs that
/// waited for one of those replies record their end meanwhile (`scheduleService.stopAndSettle()`).
fn save_replies_cut_short(s: &mut App) {
    let clock = SystemClock::new();
    let deadline = clock.monotonic() + SCHEDULED_RUNS_WAIT;
    let mut runs = s.scheduled.runtime.settle_runs(SCHEDULED_RUNS_GRACE);
    let service = s.services.background.as_ref().map(|background| background.service.clone());
    loop {
        // Read before the events: the end of a reply that is over by now is among them.
        let replies_over = service.as_ref().is_none_or(|service| !service.has_unsettled_runs());
        while let Ok(event) = s.services.events.try_recv() {
            apply_while_quitting(s, event);
        }
        crate::schedule_runtime::poll(s);
        // Closed counts as settled: the scheduler's runtime is gone.
        let settled = runs.as_mut().is_none_or(|runs| runs.try_recv() != Err(TryRecvError::Empty));
        if (settled && replies_over) || clock.monotonic() >= deadline {
            return;
        }
        if let Ok(event) = s.services.events.recv_timeout(ms(10)) {
            apply_while_quitting(s, event);
        }
    }
}

/// What still has to be saved, and what a scheduled run needs to finish. Everything else only
/// changed a window that is gone, or would start new work.
fn apply_while_quitting(s: &mut App, event: UiEvent) {
    match event {
        UiEvent::Turns(crate::turns::Event::StartOwed(_)) => {}
        UiEvent::Turns(event) => crate::turns::apply_event(s, event),
        UiEvent::App(AppEvent::Scheduled(
            event @ (ScheduleUiEvent::ChatInfo { .. }
            | ScheduleUiEvent::EnsureChat { .. }
            | ScheduleUiEvent::Append { .. }
            | ScheduleUiEvent::IsIdle { .. }),
        )) => crate::schedule_runtime::apply_ui_event(s, event),
        UiEvent::App(_) | UiEvent::Providers(_) => {}
    }
}

/// `postTurnSettlement`: what the settled replies still had to save, then the chat list.
fn save_finished_replies(s: &mut App) -> Option<TeardownWork> {
    let (settlement, chats) = (Arc::clone(&s.services.post_turn_settlement), Arc::clone(&s.services.chats));
    work(move || crate::turns::post_turn::shutdown(&settlement, &chats))
}

/// `backgroundSubagentMain.shutdown(2_000)`, then `subagentRuntimeRegistry.abortAll()`: every
/// helper is told to stop now, so the reply that waits for one can settle. The background runs are
/// saved as interrupted first; a run whose helper is aborted before that is saved as failed.
fn stop_subagents(s: &mut App) {
    if let Some(runtime) = s.services.subagents_core.runtime_handle() {
        s.services.subagents.interrupt_background_runs(&runtime);
    }
    s.services.subagents.abort_background_children_for_shutdown();
}

/// The chat list once more, for what ended after the replies did, then the diagnostics that
/// recorded this quit.
fn final_flush(s: &mut App) -> Option<TeardownWork> {
    let chats = Arc::clone(&s.services.chats);
    let (journal, health) = (Arc::clone(&s.services.diagnostics), Arc::clone(&s.services.diagnostic_health));
    let subagents = Arc::clone(&s.services.subagents_core);
    let ran = s.services.background.is_some();
    work(move || {
        if ran {
            // What the Bots' own helpers still had to write.
            subagents.flush_persistence(ms(500));
        }
        if let Err(error) = chats.flush_index() {
            eprintln!("aiden: could not flush coalesced chat index on shutdown: {error}");
        }
        journal.flush(Some(ms(1_000)));
        subagents.runtime_diagnostics.flush(Some(ms(500)));
        health.flush(Some(ms(500)));
    })
}

/// `commitProcessShutdownAfter(prepareComputerUseForQuit)`: makes the quit final once Computer
/// Use's settings are saved. False, with everything still running, when they could not be: a grant
/// the person took back must not return at the next launch.
pub fn commit_quit(s: &mut App) -> bool {
    if s.services.quit.is_committed() {
        return true;
    }
    let computer_use = Arc::clone(&s.services.computer_use);
    let (tx, saved) = channel();
    let spawned = std::thread::Builder::new()
        .name("aiden-quit-computer-use".to_owned())
        .spawn(move || drop(tx.send(computer_use.prepare_for_quit())));
    let outcome = match (spawned, saved.recv_timeout(COMPUTER_USE_SAVE_BUDGET)) {
        (Ok(_), Ok(outcome)) => outcome,
        (Err(error), _) => Err(error.to_string()),
        (Ok(_), Err(_)) => Err("the save did not finish in time".to_owned()),
    };
    if let Err(error) = outcome {
        eprintln!("aiden: Computer Use was not saved; Aiden stays open: {error}");
        s.services.computer_use.resume_after_cancelled_quit();
        #[cfg(unix)]
        super::quit_signals::quit_called_off();
        crate::updates_ui::restart_called_off(s);
        s.toast_error_now("Aiden is still open because Computer Use settings could not be saved.", None);
        return false;
    }
    s.services.quit.commit();
    true
}

/// Quits, unless the quit could not be made final ([`commit_quit`]).
pub(crate) fn quit(s: &mut App, tx: &mut rune::Tx) {
    if commit_quit(s) {
        tx.quit();
    }
}

/// Runs every step (`App`'s drop). The hard ceiling, when `main.rs` attached one, is armed first.
pub(crate) fn run(s: &mut App) {
    s.services.quit.commit();
    let ceiling = s.kernel.slots.peek(&QUIT_CEILING).cloned().flatten();
    if let Some(ceiling) = &ceiling {
        ceiling.arm(s.kernel.teardown.worst_case() + crate::quit::RELEASE_BUDGET + CEILING_SLACK);
    }
    s.run_teardown(&mut |event| match event {
        TeardownEvent::Started(label) => {
            if let Some(ceiling) = &ceiling {
                ceiling.started(label);
            }
        }
        TeardownEvent::Finished(label, outcome) => {
            if let Some(ceiling) = &ceiling {
                ceiling.finished(label);
            }
            match outcome {
                TeardownOutcome::Done | TeardownOutcome::Skipped => {}
                TeardownOutcome::TimedOut => eprintln!("aiden: quitting did not wait for {label} to finish"),
                TeardownOutcome::Failed => eprintln!("aiden: quitting could not end {label} cleanly"),
            }
        }
    });
}

/// The app's hard ceiling, once `main.rs` attached it. Tests attach none, so none can end their
/// process.
pub static QUIT_CEILING: Slot<Option<QuitCeiling>> = Slot::new();

/// What to do when the ceiling is reached, given the steps still running.
type OnReached = Box<dyn FnOnce(&[&'static str]) + Send>;

/// `armShutdownCeiling`: the last resort for a quit that hangs outside every step's budget. It is
/// armed when the teardown starts and holds until [`Self::disarm`], so it also covers whatever the
/// app's own fields still do as they go.
#[derive(Clone)]
pub struct QuitCeiling(Arc<Mutex<Ceiling>>);

struct Ceiling {
    on_reached: Option<OnReached>,
    running: Vec<&'static str>,
    /// Dropped to disarm.
    armed: Option<Sender<()>>,
}

impl std::fmt::Debug for QuitCeiling {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("QuitCeiling").finish_non_exhaustive()
    }
}

impl QuitCeiling {
    /// A ceiling that is not armed yet. `on_reached` runs at most once, on a thread of its own.
    pub fn new(on_reached: impl FnOnce(&[&'static str]) + Send + 'static) -> Self {
        Self(Arc::new(Mutex::new(Ceiling { on_reached: Some(Box::new(on_reached)), running: Vec::new(), armed: None })))
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Ceiling> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn arm(&self, after: Duration) {
        let (armed, disarmed) = channel();
        self.lock().armed = Some(armed);
        let ceiling = self.clone();
        let spawned = std::thread::Builder::new()
            .name("aiden-quit-ceiling".to_owned())
            .spawn(move || ceiling.wait(&disarmed, after));
        if let Err(error) = spawned {
            eprintln!("aiden: quitting has no time limit: {error}");
        }
    }

    fn wait(&self, disarmed: &Receiver<()>, after: Duration) {
        if disarmed.recv_timeout(after) != Err(RecvTimeoutError::Timeout) {
            return;
        }
        let (on_reached, running) = {
            let mut ceiling = self.lock();
            // Disarmed just as the time ran out.
            if ceiling.armed.is_none() {
                return;
            }
            (ceiling.on_reached.take(), std::mem::take(&mut ceiling.running))
        };
        if let Some(on_reached) = on_reached {
            on_reached(&running);
        }
    }

    fn started(&self, label: &'static str) {
        self.lock().running.push(label);
    }

    fn finished(&self, label: &'static str) {
        self.lock().running.retain(|running| *running != label);
    }

    /// The app is gone; let the process end on its own.
    pub fn disarm(&self) {
        self.lock().armed = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_quit_that_hangs_ends_naming_what_it_waited_for() {
        let (tx, reached) = channel();
        let ceiling = QuitCeiling::new(move |running| tx.send(running.to_vec()).unwrap());
        ceiling.started("replies");
        ceiling.finished("replies");
        ceiling.started("devices");
        ceiling.arm(ms(1));
        assert_eq!(reached.recv_timeout(Duration::from_secs(20)).unwrap(), ["devices"]);
    }

    /// `btwService.shutdown()` in `llmClient.abortAll()` (llm-client.ts:11970).
    #[test]
    fn no_side_question_starts_once_aiden_is_quitting() {
        let provider = aiden_fake_provider::FakeProvider::start().unwrap();
        let (mut app, _dir) = crate::turns::tests::test_app_prepared(&provider, |_| {});
        let chat = aiden_chats::store::NewChat {
            id: Some("chat-a".to_owned()),
            provider_id: Some("fake-lm".to_owned()),
            model: Some("fake-model".to_owned()),
            ..aiden_chats::store::NewChat::default()
        };
        app.services.chats.create(chat).unwrap();
        let runtime = tokio::runtime::Runtime::new().unwrap();

        stop_starting_work(&mut app);
        app.services.btw.start_async(runtime.handle(), "chat-a".to_owned(), "One more thing?".to_owned(), 1);
        let refused = loop {
            let event = app.services.events.recv_timeout(Duration::from_secs(20)).expect("an answer");
            if let UiEvent::Turns(crate::turns::Event::BtwStartSettled { result, .. }) = event {
                break result.map(drop);
            }
        };
        assert_eq!(refused, Err("Aiden is quitting.".to_owned()));
    }

    #[test]
    fn a_disarmed_ceiling_never_ends_the_process() {
        let (tx, reached) = channel::<()>();
        let ceiling = QuitCeiling::new(move |_| tx.send(()).unwrap());
        ceiling.arm(Duration::from_secs(20));
        ceiling.disarm();
        // Its thread ends at once and drops the callback unused.
        drop(ceiling);
        assert_eq!(reached.recv_timeout(Duration::from_secs(10)), Err(RecvTimeoutError::Disconnected));
    }

    #[test]
    fn replies_are_saved_before_anything_that_could_hang_and_records_come_last() {
        let builder = crate::kernel_features::builder().unwrap();
        let kernel = builder.build().unwrap();
        let order = kernel.teardown.pending();
        let at = |label: &str| order.iter().position(|step| *step == label).unwrap();
        for (first, then) in [
            ("work that starts work", "replies"),
            ("replies", "replies cut short"),
            ("replies cut short", "finished replies"),
            ("finished replies", "background jobs"),
            // Guidance a stopped reply never read is back in its chat's box by then.
            ("replies cut short", "unsent text"),
            ("unsent text", "background jobs"),
            ("work that starts work", "background subagents"),
            // A reply waits for its helpers.
            ("background subagents", "replies"),
            ("finished replies", "subagents"),
            // Their end runs the person's hooks once more.
            ("subagents", "hooks"),
            ("subagents", "spending and usage"),
            ("spending and usage", "usage data"),
            ("usage data", "Remote Access"),
            ("Bot startup", "Bots"),
            ("Bot routines", "Bots"),
            ("the last image edit", "image runs"),
            // The runs write into the asset store the design canvas closes.
            ("image runs", "design canvas"),
            ("the last canvas edit", "design canvas"),
            // A dev server takes its time to stop. Nothing that is saved waits for it.
            ("design canvas", "the design's app servers"),
            // The canvas saves its views through the browser engine.
            ("design canvas", "the browser"),
        ] {
            assert!(at(first) < at(then), "{first} before {then}: {order:?}");
        }
        assert_eq!(order.last(), Some(&"the last records"));
        // Main's own ceiling is about a minute and a half; a quit never takes minutes.
        assert!(kernel.teardown.worst_case() < Duration::from_secs(90), "{:?}", kernel.teardown.worst_case());
    }
}
