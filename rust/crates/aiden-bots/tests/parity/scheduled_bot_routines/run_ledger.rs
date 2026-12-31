//! A routine whose run cannot be written down (`main/services/scheduled-bot-routines.test.ts:2349`).
//!
//! port-of: main/services/schedule-execution-tool-policy.test.ts

use aiden_schedule::store::ScheduleStoreGate;

use super::*;

struct BrokenLedger;

#[async_trait::async_trait]
impl ScheduleStoreGate for BrokenLedger {
    async fn before_runs_commit(&self, _draft: &[aiden_schedule::types::ScheduledRun]) -> Result<(), String> {
        Err("Simulated SQLite ledger write error".to_owned())
    }
}

/// ts: a run-ledger recordRun failure still delivers notifications and broadcasts schedule:updated
/// rust-only: a run the ledger refuses is still delivered and announced (v0.74
/// scheduled-bot-routines.test.ts:2349)
#[test]
fn a_run_that_cannot_be_recorded_still_reaches_the_person() {
    let h = Harness::new(None, true, false);
    let routine = h
        .routines
        .create(BotRoutineCreateInput {
            bot_id: "bot-scout".into(),
            name: "Ledger resilient brief".into(),
            schedule: BotRoutineSchedule::Daily { time: "07:30".into() },
            prompt: "Summarize updates.".into(),
            timezone: None,
            source_proposal_id: None,
            wake_up: None,
            enabled: None,
        })
        .unwrap();
    let task = h.store.get(&routine.id).unwrap();
    let broadcasts: Arc<Mutex<Vec<ScheduledRun>>> = Arc::default();
    let (session, delivering, seen) = (h.session.clone(), h.session.clone(), broadcasts.clone());
    let executor = BotRoutineExecutor::new(BotRoutineExecutorDeps {
        store: h.store.clone(),
        ports: Arc::new(move || Ok(session.clone() as Arc<dyn BotRoutineExecutorPorts>)),
        deliver: Some(Arc::new(move |input| delivering.deliver(input))),
        after_run: None,
        hook_dispatch: None,
        analytics: None,
        broadcast: Some(Arc::new(move |_task, _bot, run| seen.lock().unwrap().push(run.clone()))),
        now: None,
    });
    h.store.inner_store().set_gate(Some(Arc::new(BrokenLedger)));

    let trigger = Some(ScheduledRunTrigger::Manual { key: "ledger-fail-1".into() });
    let options =
        BotRoutineRunOptions { run_id: Some("run-ledger-fail-1".into()), trigger, signal: BotAbortSignal::new() };
    let run = executor.run(&task, options).unwrap();
    assert_eq!((run.id.as_str(), run.result.as_str()), ("run-ledger-fail-1", "success"));
    assert!(h.store.runs(&routine.id).is_empty(), "nothing was recorded");
    assert_eq!(h.session.st.lock().unwrap().deliveries.len(), 1, "the person still hears about it");
    assert_eq!(*broadcasts.lock().unwrap(), [run]);
}
