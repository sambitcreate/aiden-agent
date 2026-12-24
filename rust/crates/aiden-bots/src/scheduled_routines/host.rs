//! Bot routines on a host that runs one `aiden-schedule` service for all its tasks (`aiden serve`).

use std::sync::Arc;

use aiden_schedule::service::{
    ScheduleServiceCore as RealService, ScheduledRunTrigger as RealTrigger, ServiceMutationOptions,
};
use aiden_schedule::types::{PendingRoutineFire as RealFire, ScheduledRun as RealRun, ScheduledTask as RealTask};

use super::{
    BotAbortSignal, BotRoutineExecutor, BotRoutineRunOptions, ScheduleServiceCore, ScheduleServiceCoreDeps,
    ScheduleStore, from_real_task, from_real_trigger, replayed_fire, to_real_run,
};

impl ScheduleServiceCore {
    /// A Bot's view of the scheduler `host` already runs `service` on: its changes and its runs go
    /// through that service, which owns the timers.
    pub fn of_host(store: ScheduleStore, service: Arc<RealService>, host: tokio::runtime::Handle) -> Self {
        let mut core = Self::new(ScheduleServiceCoreDeps {
            store,
            claim_routine_execution: None,
            run: Arc::new(|_, _, _, _| Err("The host's scheduler runs its routines.".to_owned())),
            now: None,
        });
        core.inner = service;
        core.host = Some(host);
        core
    }

    pub(super) fn start_now_on(&self, host: &tokio::runtime::Handle, task_id: &str, run_id: String) {
        let (service, task_id) = (Arc::clone(&self.inner), task_id.to_owned());
        host.spawn(async move {
            let options = ServiceMutationOptions { run_id: Some(run_id), ..Default::default() };
            if let Err(error) = service.run_now(&task_id, options).await {
                eprintln!("aiden: routine {task_id} could not run now: {error}");
            }
        });
    }
}

impl BotRoutineExecutor {
    /// Runs a fire the host's scheduler started, and records it.
    pub fn run_scheduled(
        &self,
        task: RealTask,
        run_id: Option<String>,
        trigger: RealTrigger,
        signal: BotAbortSignal,
    ) -> Result<RealRun, String> {
        let task = from_real_task(task);
        let trigger = from_real_trigger(trigger, &task.timezone);
        self.run(&task, BotRoutineRunOptions { run_id, trigger: Some(trigger), signal }).map(|run| to_real_run(&run))
    }

    /// Replays a fire the task claimed before: it reads the answer the Bot already gave, or runs it.
    pub fn run_claimed(
        &self,
        task: &RealTask,
        fire: &RealFire,
        now: i64,
        signal: BotAbortSignal,
    ) -> Result<RealRun, String> {
        let (task, trigger) = replayed_fire(task, fire, now);
        let options = BotRoutineRunOptions { run_id: Some(fire.request_id.clone()), trigger: Some(trigger), signal };
        self.run(&task, options).map(|run| to_real_run(&run))
    }
}
