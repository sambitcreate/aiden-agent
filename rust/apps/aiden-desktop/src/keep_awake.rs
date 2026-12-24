//! Keep the computer awake while Aiden works (`docs/plans/proactive-aiden-plan.md`, C1; the
//! desktop binding of `main/services/keep-awake/keep-awake-main.ts`).
//!
//! One [`aiden_keep_awake::KeepAwakeController`] drives the window's Settings row, the Remote
//! `/server/keep-awake` switch and the real power-save blocker. Its inputs are the same services
//! TS reads: the host-run registry, usage-limit waits, background jobs (excluding adopted commands
//! and listening dev servers), the goal loop's between-round checks, the running `/until` checks,
//! and check-backs due within the hour (on AC power).
//!
//! `AIDEN_E2E_KEEP_AWAKE_LOG` (log holds to `<userData>/keep-awake.log` or the named file),
//! `AIDEN_E2E_KEEP_AWAKE_IDLE_SECONDS` and `AIDEN_E2E_KEEP_AWAKE_ON_BATTERY` are the e2e seams so a
//! test never asks the host to sleep-block and never depends on the runner's idle time or power.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use aiden_core::Clock as _;
use aiden_generation_core::contracts::UsageOwner;
use aiden_keep_awake::{
    FileBlocker, KeepAwakeBlocker, KeepAwakeController, KeepAwakeOptions, KeepAwakeStatus, OnBattery, PowerBlocker,
    TimerClock, background_job_keep_awake_input, done_when_keep_awake_input, due_soon_keep_awake_input,
    goal_look_keep_awake_input, host_run_keep_awake_input, system_idle_seconds, system_on_battery,
    usage_limit_keep_awake_input,
};
use aiden_limits::usage_limit_gate::UsageLimitWait;

use crate::app::{App, AppEvent, UiEvent};

/// The e2e recorder's file in the profile when its variable is `1`.
pub const KEEP_AWAKE_LOG_FILE: &str = "keep-awake.log";

/// The window's controller, handed to the Remote runtime so `/server/keep-awake` reads and applies
/// the same hold the window shows.
#[derive(Clone, Default)]
pub struct KeepAwakeSlot(Arc<Mutex<Option<KeepAwakeController>>>);

impl KeepAwakeSlot {
    /// Fills the slot once the app has started its controller.
    pub fn set(&self, controller: KeepAwakeController) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(controller);
    }

    /// The controller, once started.
    pub fn controller(&self) -> Option<KeepAwakeController> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Whether a power-save blocker is held right now.
    pub fn holding(&self) -> bool {
        self.controller().is_some_and(|controller| controller.status().holding)
    }

    /// Applies a just-saved switch now (`applyKeepAwakeEnabled`).
    pub fn set_enabled(&self, enabled: bool) {
        if let Some(controller) = self.controller() {
            controller.set_enabled(enabled);
        }
    }
}

struct KeepAwakeRuntime {
    controller: KeepAwakeController,
    slot: KeepAwakeSlot,
    running_checks: Arc<Mutex<Vec<String>>>,
    /// Unsubscribes for the event listeners (host runs).
    unsubscribes: Vec<Box<dyn FnOnce() + Send>>,
    /// The usage-limit gate's listener.
    gate_unsubscribe: Option<aiden_limits::usage_limit_gate::Unsubscribe>,
}

/// The desktop's keep-awake binding.
#[derive(Default)]
pub struct DesktopKeepAwake {
    runtime: Option<KeepAwakeRuntime>,
}

fn saved_enabled(app: &App) -> bool {
    let doc = app.services.stores.settings.load().ok();
    doc.as_ref()
        .and_then(|document| document.get("settings"))
        .and_then(|settings| settings.get("keepAwakeWhileWorking"))
        .and_then(aiden_json::Value::as_bool)
        != Some(false)
}

fn usage_waits(gate: &aiden_limits::usage_limit_gate::UsageLimitGate) -> Vec<UsageLimitWait> {
    gate.waits()
}

fn owner_pair(owner: &UsageOwner) -> (String, String) {
    match owner {
        UsageOwner::Chat(chat_id) => ("chat".to_owned(), chat_id.clone()),
        UsageOwner::Bot(bot_id) => ("bot".to_owned(), bot_id.clone()),
    }
}

/// Starts the controller over this app's services (`startKeepAwake`); a no-op where the host can't
/// keep itself awake.
pub fn start(app: &App) -> DesktopKeepAwake {
    if !aiden_profile::capabilities::current_host_capabilities().keep_awake {
        return DesktopKeepAwake::default();
    }
    let env = &app.env.env_snapshot;
    let clock = {
        let clock = Arc::clone(&app.env.clock);
        Arc::new(move || clock.now_ms()) as Arc<dyn Fn() -> i64 + Send + Sync>
    };
    let blocker: Box<dyn KeepAwakeBlocker> = match env.get("AIDEN_E2E_KEEP_AWAKE_LOG") {
        Some("1") => Box::new(FileBlocker::new(app.paths.user_data.join(KEEP_AWAKE_LOG_FILE))),
        Some(path) => Box::new(FileBlocker::new(PathBuf::from(path))),
        None => Box::new(PowerBlocker::new()),
    };
    let idle_seconds = match env.get("AIDEN_E2E_KEEP_AWAKE_IDLE_SECONDS").and_then(|value| value.parse::<f64>().ok()) {
        Some(seconds) => Arc::new(move || seconds),
        None => system_idle_seconds(Arc::clone(&clock)),
    };
    let ui = app.services.ui.clone();
    let controller = KeepAwakeController::new(KeepAwakeOptions {
        blocker,
        clock: Arc::new(TimerClock::new(Arc::clone(&clock))) as Arc<dyn aiden_keep_awake::KeepAwakeClock>,
        idle_seconds,
        enabled: saved_enabled(app),
        on_status: Some(Arc::new(move |_status: &KeepAwakeStatus| {
            ui.try_send(UiEvent::App(AppEvent::KeepAwakeChanged));
        })),
        // TS `logger.warn("keep-awake", "Keep-awake could not read an input or change the hold.")`.
        on_error: Some(Arc::new(|error: &str| {
            eprintln!("aiden: keep-awake: Keep-awake could not read an input or change the hold. {error}");
        })),
    });

    // Host runs: one the person's own window started or a paired phone's run.
    let host_runs = Arc::clone(&app.services.host_runs);
    let runs: Arc<dyn Fn() -> Vec<aiden_keep_awake::KeepAwakeRun> + Send + Sync> = {
        let host_runs = Arc::clone(&host_runs);
        Arc::new(move || {
            host_runs
                .list()
                .into_iter()
                .map(|run| aiden_keep_awake::KeepAwakeRun {
                    chat_id: run.chat_id,
                    state: run.state.as_str().to_owned(),
                })
                .collect()
        })
    };
    let gate = app.services.limits.gate.clone();
    let waits: Arc<dyn Fn() -> Vec<aiden_keep_awake::KeepAwakeUsageLimitWait> + Send + Sync> = {
        let gate = gate.clone();
        Arc::new(move || {
            usage_waits(&gate)
                .into_iter()
                .map(|wait| {
                    let (owner_kind, owner_id) = owner_pair(&wait.owner);
                    aiden_keep_awake::KeepAwakeUsageLimitWait { owner_kind, owner_id, next_try_at: wait.next_try_at }
                })
                .collect()
        })
    };
    drop(controller.add_input(Arc::new(host_run_keep_awake_input(Arc::clone(&runs), Arc::clone(&waits)))));
    drop(controller.add_input(Arc::new(usage_limit_keep_awake_input(Arc::clone(&waits)))));

    // Background jobs: builds/tests hold awake; adopted `run_command` leftovers and listening dev servers do not.
    let background_jobs = Arc::clone(&app.services.background_jobs);
    let jobs_source = {
        let background_jobs = Arc::clone(&background_jobs);
        Arc::new(move || {
            background_jobs
                .list_all()
                .into_iter()
                .map(|job| aiden_keep_awake::KeepAwakeJob {
                    id: job.id,
                    state: job.state.as_str().to_owned(),
                    ports: job.ports.into_iter().map(u32::from).collect(),
                    origin: job.origin,
                })
                .collect()
        })
    };
    drop(controller.add_input(Arc::new(background_job_keep_awake_input(jobs_source))));
    let jobs_update = controller.clone();
    background_jobs.on_change(Arc::new(move || jobs_update.update()));

    // The `/until` checks the window is running now (TS `goalChecks.list()`).
    let running_checks: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let checks = {
        let running_checks = Arc::clone(&running_checks);
        Arc::new(move || {
            running_checks
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .iter()
                .map(|chat_id| aiden_keep_awake::KeepAwakeCheck {
                    chat_id: chat_id.clone(),
                    state: "running".to_owned(),
                })
                .collect()
        })
    };
    drop(controller.add_input(Arc::new(done_when_keep_awake_input(checks))));

    // A keep-going goal the loop is checking between rounds.
    let goal_loop = Arc::clone(&app.goals.engine.goal_loop);
    let looking = {
        let goal_loop = Arc::clone(&goal_loop);
        Arc::new(move || goal_loop.looking())
    };
    drop(controller.add_input(Arc::new(goal_look_keep_awake_input(looking))));

    // Check-backs, Bot wake-ups, and (when opted in) scheduled Bot routines due within the hour,
    // on AC power only (`main/services/keep-awake/keep-awake-main.ts`).
    let on_battery: OnBattery = match env.get("AIDEN_E2E_KEEP_AWAKE_ON_BATTERY").map(str::to_owned) {
        Some(value) => Arc::new(move || value == "1"),
        None => {
            let update = controller.clone();
            system_on_battery(Arc::clone(&clock), Arc::new(move || update.update()))
        }
    };
    let check_backs = app.services.github.check_backs.clone();
    let bot_due = follow_bot_due(app, &controller);
    let stores = Arc::clone(&app.services.stores);
    drop(controller.add_input(Arc::new(due_soon_keep_awake_input(
        Arc::new(move || {
            check_backs
                .pending_all()
                .into_iter()
                .map(|check_back| aiden_keep_awake::KeepAwakeDue { id: check_back.id, fire_at: check_back.fire_at })
                .collect()
        }),
        Arc::new(move || {
            let document = stores.settings.load_shared().ok();
            let settings = document.as_ref().and_then(|document| document.get("settings"));
            let flag = |key: &str| settings?.get(key)?.as_bool();
            if flag("scheduledTasksEnabled") == Some(false) {
                return Vec::new();
            }
            due_that_hold(&bot_due.items(), flag("keepAwakeForBotRoutines") == Some(true))
        }),
        on_battery,
    ))));

    // A run beginning, changing attention or ending re-reads the inputs at once.
    let update = controller.clone();
    let unsubscribe = host_runs.on_change(Arc::new(move |_summary, _removed| update.update()));
    let gate_update = controller.clone();
    let gate_unsubscribe = gate.on_change(move || gate_update.update());

    let schedule_store = Arc::clone(&app.scheduled.schedule_store);
    let slot = KeepAwakeSlot::default();
    slot.set(controller.clone());
    DesktopKeepAwake {
        runtime: Some(KeepAwakeRuntime {
            controller,
            slot,
            running_checks,
            unsubscribes: vec![unsubscribe, Box::new(move || schedule_store.set_after_commit(None))],
            gate_unsubscribe: Some(gate_unsubscribe),
        }),
    }
}

impl DesktopKeepAwake {
    /// The window's live controller, for the Remote runtime.
    pub fn slot(&self) -> KeepAwakeSlot {
        self.runtime.as_ref().map_or_else(KeepAwakeSlot::default, |runtime| runtime.slot.clone())
    }

    /// What the Settings row shows (`keepAwakeStatus()`; unsupported before start or off-host).
    pub fn status(&self) -> KeepAwakeStatus {
        self.runtime
            .as_ref()
            .map_or_else(aiden_keep_awake::keep_awake_unsupported, |runtime| runtime.controller.status())
    }

    /// Applies the Settings switch now, so the row reports the hold that follows.
    pub fn set_enabled(&self, enabled: bool) {
        if let Some(runtime) = &self.runtime {
            runtime.controller.set_enabled(enabled);
        }
    }

    /// The `/until` checks running in the window now (the App owns them, not the engine).
    pub fn sync_checks<'a>(&self, chat_ids: impl IntoIterator<Item = &'a String>) {
        let Some(runtime) = &self.runtime else { return };
        let next: Vec<String> = chat_ids.into_iter().cloned().collect();
        let mut running = runtime.running_checks.lock().unwrap_or_else(PoisonError::into_inner);
        if *running != next {
            *running = next;
        }
    }

    /// Re-reads every input when its answer changed; called from the window's sync.
    pub fn refresh(&self) {
        if let Some(runtime) = &self.runtime {
            runtime.controller.update_if_changed();
        }
    }

    /// Lets go of the hold and stops listening; for quit.
    pub fn stop(&mut self) {
        let Some(runtime) = self.runtime.take() else { return };
        if let Some(unsubscribe) = runtime.gate_unsubscribe {
            unsubscribe.call();
        }
        for unsubscribe in runtime.unsubscribes {
            unsubscribe();
        }
        runtime.controller.dispose();
    }
}

/// Refreshes Settings → Scheduled tasks' keep-awake row from the live controller.
pub fn refresh_view(app: &mut App) {
    app.scheduled.settings_state.keep_awake =
        aiden_feature_scheduled::KeepAwakeStatusView::from_status(&app.keep_awake.status());
}

/// A Bot's wake-up or routine with a next run.
#[derive(Clone)]
struct BotDue {
    due: aiden_keep_awake::KeepAwakeDue,
    wake_up: bool,
}

/// The Bots' next runs, kept beside the schedule store so an input read never waits for it.
#[derive(Clone, Default)]
struct BotDueList(Arc<Mutex<Option<Vec<BotDue>>>>);

impl BotDueList {
    fn items(&self) -> Vec<BotDue> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).clone().unwrap_or_default()
    }
}

/// Reads the Bots' next runs once off the window's thread and follows every later schedule write
/// (`refreshWakeUps`, keep-awake-main.ts:54-91).
fn follow_bot_due(app: &App, controller: &KeepAwakeController) -> BotDueList {
    let list = BotDueList::default();
    let store = Arc::clone(&app.scheduled.schedule_store);
    let update = {
        let (controller, handle) = (controller.clone(), app.scheduled.runtime_handle.clone());
        move || {
            let controller = controller.clone();
            // The store is still locked during its commit hook, so the hold changes elsewhere.
            match &handle {
                Some(handle) => drop(handle.spawn_blocking(move || controller.update_if_changed())),
                None => controller.update_if_changed(),
            }
        }
    };
    {
        let (list, update) = (list.clone(), update.clone());
        store.set_after_commit(Some(Arc::new(move |tasks| {
            *list.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(bot_due_items(tasks));
            update();
            Ok(())
        })));
    }
    let first = list.clone();
    let read = async move {
        let tasks = store.list().await;
        // A write that landed meanwhile is newer.
        first.0.lock().unwrap_or_else(PoisonError::into_inner).get_or_insert_with(|| bot_due_items(&tasks));
        update();
    };
    match &app.scheduled.runtime_handle {
        Some(handle) => drop(handle.spawn(read)),
        None => app.scheduled.run_async(read),
    }
    list
}

fn bot_due_items(tasks: &[aiden_schedule::types::ScheduledTask]) -> Vec<BotDue> {
    let due = tasks.iter().filter(|task| task.enabled && task.trigger.is_none()).filter_map(|task| {
        let wake_up = task.wake_up.is_some();
        let due = aiden_keep_awake::KeepAwakeDue { id: task.id.clone(), fire_at: task.next_run_at? };
        (wake_up || task.bot_id.is_some()).then_some(BotDue { due, wake_up })
    });
    due.collect()
}

/// Wake-ups always hold; a Bot's scheduled routines only when the person opted in.
fn due_that_hold(due: &[BotDue], include_bot_routines: bool) -> Vec<aiden_keep_awake::KeepAwakeDue> {
    due.iter().filter(|item| item.wake_up || include_bot_routines).map(|item| item.due.clone()).collect()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use aiden_keep_awake::{KeepAwakeInput, due_soon_keep_awake_input};
    use aiden_schedule::types::{BotWakeUpMarker, ScheduledTask};

    use super::{bot_due_items, due_that_hold};

    fn eligible(task: &ScheduledTask, include: bool) -> Vec<aiden_keep_awake::KeepAwakeDue> {
        due_that_hold(&bot_due_items(std::slice::from_ref(task)), include)
    }

    #[test]
    fn bot_routines_only_hold_keep_awake_when_opted_in_and_on_ac_power() {
        let now = 1_000_000_i64;
        let routine = ScheduledTask {
            id: "r1".to_owned(),
            bot_id: Some("bot:1".to_owned()),
            enabled: true,
            next_run_at: Some(now + 60_000),
            ..ScheduledTask::default()
        };
        let wake_up = ScheduledTask {
            id: "w1".to_owned(),
            bot_id: Some("bot:1".to_owned()),
            enabled: true,
            next_run_at: Some(now + 60_000),
            wake_up: Some(BotWakeUpMarker { generation: None, set_at: now }),
            ..ScheduledTask::default()
        };
        assert_eq!(eligible(&routine, false).len(), 0);
        assert_eq!(eligible(&routine, true).len(), 1);
        assert_eq!(eligible(&wake_up, false).len(), 1);

        let due = eligible(&routine, true);
        let ac_input = due_soon_keep_awake_input(Arc::new(Vec::new), Arc::new(move || due.clone()), Arc::new(|| false));
        assert_eq!(ac_input.read(now).reasons.len(), 1, "AC power holds keep-awake for opted-in Bot routine");
        let bat_due = eligible(&wake_up, false);
        let bat_input =
            due_soon_keep_awake_input(Arc::new(Vec::new), Arc::new(move || bat_due.clone()), Arc::new(|| true));
        assert!(bat_input.read(now).reasons.is_empty(), "battery power never holds due-soon keep-awake");
    }
}
