//! What a quit ends, in which order, and how long each part may take (`runShutdownAndQuit` in
//! `main/index.ts`). The steps are registered in the kernel; [`App`]'s drop runs them.
//!
//! Replies settle before the work behind them, chats and spending are written before usage data
//! goes out, and the subsystems that own processes end side by side at the end. Quitting is
//! committed first (`services.quit`), so nothing new starts while this runs.

use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aiden_kernel::{
    Feature, KernelBuilder, KernelError, KernelHost as _, Slot, TeardownEvent, TeardownOutcome, TeardownStep,
    TeardownWork,
};

use crate::app::{App, SHUTDOWN_GENERATION_GRACE_MS};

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

/// `SHUTDOWN_CEILING_SLACK_MS`: what the hard ceiling allows beyond every step's whole budget.
const CEILING_SLACK: Duration = Duration::from_secs(5);

/// `PRE_SHUTDOWN_BUDGET_MS.computerUseSettings`.
const COMPUTER_USE_SAVE_BUDGET: Duration = Duration::from_secs(5);

/// How long subagent children may take to stop, within the step's budget.
const SUBAGENT_STOP_MS: u64 = 6_000;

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
        Step::on_host("work that starts work", order::LISTENERS, ms(500), stop_starting_work),
        Step::on_worker("storage cleanup", order::STORAGE_AND_VOICE, ms(6_000), |s| s.storage.end_cleanup()),
        // NOTE Review-H1-live-2: Live lets go of the microphone, its capture file and its session.
        Step::on_host("Aiden Live", order::STORAGE_AND_VOICE, ms(3_000), |s| s.live.shutdown()),
        Step::on_worker("replies", order::GENERATIONS, ms(SHUTDOWN_GENERATION_GRACE_MS + 1_000), settle_replies),
        Step::on_worker("finished replies", order::GENERATIONS, ms(2_000), save_finished_replies),
        // The checks and jobs bound their own stops.
        Step::on_host("background jobs", order::BACKGROUND_WORK, ms(6_000), |s| s.goals.shutdown_checks()),
        Step::on_host("follow-through", order::BACKGROUND_WORK, ms(1_000), |s| s.services.github.shutdown()),
        Step::on_worker("subagents", order::SUBAGENTS, ms(SUBAGENT_STOP_MS + 1_000), stop_subagents),
        Step::on_worker("subagent records", order::SUBAGENTS, ms(3_000), |s| {
            let core = Arc::clone(&s.services.subagents_core);
            // Without the background half nothing ran, so nothing waits to be written.
            s.services.background.as_ref()?;
            work(move || {
                core.flush_persistence(ms(2_500));
            })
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
            // `browserService.shutdown()` on quit: its file previews stop too.
            s.services.browser_files.shutdown();
            s.services.updater.dispose();
        }),
        Step::on_worker("Bot startup", order::BOT_STARTUP_DRAIN, ms(2_000), |s| {
            let started = s.services.bots.runtime().take_startup()?;
            work(move || drop(started.join()))
        }),
        Step::on_worker("Bot routines", order::BOT_STARTUP_DRAIN, ms(5_500), |s| {
            let routines = s.scheduled.bot_routines.take()?;
            work(move || routines.shutdown())
        }),
        // Before the studio asset store closes: the last Images edit, then the runs and their ledger.
        Step::on_host("the last image edit", order::SUBSYSTEMS, ms(1_000), crate::create_images::save_before_quit),
        Step::on_worker("image runs", order::SUBSYSTEMS, ms(5_000), crate::create_images::stop_runs),
        Step::on_worker("design canvas", order::SUBSYSTEMS, ms(3_000), |s| {
            let design = Arc::clone(&s.services.design);
            work(move || design.shutdown())
        }),
        Step::on_worker("Bots", order::SUBSYSTEMS, ms(5_000), |s| {
            let bots = Arc::clone(&s.services.bots);
            work(move || bots.shutdown())
        })
        .in_group(SUBSYSTEMS),
        Step::on_worker("provider sign-in", order::SUBSYSTEMS, ms(2_000), |s| {
            let codex = s.services.background.as_ref()?.codex.clone()?;
            work(move || codex.shutdown())
        })
        .in_group(SUBSYSTEMS),
        Step::on_worker("Computer Use", order::SUBSYSTEMS, ms(5_500), |s| {
            let computer_use = Arc::clone(&s.services.computer_use);
            work(move || computer_use.shutdown())
        })
        .in_group(SUBSYSTEMS),
        Step::on_worker("the browser", order::SUBSYSTEMS, ms(4_000), |s| {
            let engine = s.services.browser.engine();
            work(move || engine.shutdown())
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
            work(move || mcp.shutdown())
        })
        .in_group(SUBSYSTEMS),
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
    // No goal round starts for a reply the quit itself ended.
    s.goals.engine.shutdown();
    // `scheduleService.stop()`: no task starts and the running ones are cancelled.
    s.scheduled.runtime.stop();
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

/// `postTurnSettlement`: what the settled replies still had to save, then the chat list.
fn save_finished_replies(s: &mut App) -> Option<TeardownWork> {
    let (settlement, chats) = (Arc::clone(&s.services.post_turn_settlement), Arc::clone(&s.services.chats));
    work(move || crate::turns::post_turn::shutdown(&settlement, &chats))
}

/// `subagentRuntimeRegistry.shutdown()`: the children were told to stop when the quit began.
fn stop_subagents(s: &mut App) -> Option<TeardownWork> {
    let handle = s.services.background.as_ref()?.runtime.handle().clone();
    let children = s.services.subagents.runtime_registry();
    work(move || {
        if !handle.block_on(children.shutdown_with_timeout(SUBAGENT_STOP_MS)) {
            eprintln!("aiden: a subagent did not stop before Aiden quit");
        }
    })
}

/// The chat list once more, for what ended after the replies did, then the diagnostics that
/// recorded this quit.
fn final_flush(s: &mut App) -> Option<TeardownWork> {
    let chats = Arc::clone(&s.services.chats);
    let (journal, health) = (Arc::clone(&s.services.diagnostics), Arc::clone(&s.services.diagnostic_health));
    let subagents = Arc::clone(&s.services.subagents_core.runtime_diagnostics);
    work(move || {
        if let Err(error) = chats.flush_index() {
            eprintln!("aiden: could not flush coalesced chat index on shutdown: {error}");
        }
        journal.flush(Some(ms(1_000)));
        subagents.flush(Some(ms(1_000)));
        health.flush(Some(ms(1_000)));
    })
}

/// `commitProcessShutdownAfter(prepareComputerUseForQuit)`: makes the quit final once Computer
/// Use's settings are saved. False, with everything still running, when they could not be: a grant
/// the person took back must not return at the next launch.
pub fn commit_quit(s: &mut App) -> bool {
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
        if std::mem::take(&mut s.update_quit_requested) {
            s.post_exit_update.withdraw();
        }
        s.toast_error_now("Aiden is still open because Computer Use settings could not be saved.", None);
        return false;
    }
    s.services.quit.commit();
    true
}

/// Runs every step (`App`'s drop). The hard ceiling, when `main.rs` attached one, is armed first.
pub(crate) fn run(s: &mut App) {
    s.services.quit.commit();
    let ceiling = s.kernel.slots.peek(&QUIT_CEILING).cloned().flatten();
    if let Some(ceiling) = &ceiling {
        ceiling.arm(s.kernel.teardown.worst_case() + CEILING_SLACK);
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
        Self(Arc::new(Mutex::new(Ceiling {
            on_reached: Some(Box::new(on_reached)),
            running: Vec::new(),
            armed: None,
        })))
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
            ("replies", "finished replies"),
            ("finished replies", "background jobs"),
            ("subagents", "subagent records"),
            ("subagent records", "spending and usage"),
            ("spending and usage", "usage data"),
            ("usage data", "Remote Access"),
            ("Bot startup", "Bots"),
            ("Bot routines", "Bots"),
            ("the last image edit", "image runs"),
            // The runs write into the asset store the design canvas closes.
            ("image runs", "design canvas"),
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
