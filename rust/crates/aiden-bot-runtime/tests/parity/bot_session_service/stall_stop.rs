//! Cases of `main/services/bot-runtime/bot-session-service.test.ts` that main added in #1145; the TypeScript in this tree does not have
//! them yet, so they carry `rust-only` with main's title until it lands.

use std::sync::{Arc, Mutex};

use aiden_bot_runtime::bot_routine_sessions::BotRoutineSessionHooks;
use aiden_bot_runtime::bot_run_watchdog::{
    BotRunStalls, BotStallStopResult, create_bot_run_stalls, stop_bot_run_for_stall,
};
use aiden_bot_runtime::bot_session_service::{
    BotPeerWork, BotReplyOutcome, BotSendInput, BotSessionService, BotSessionState, BotStopOutcome, BotStopTarget,
};
use aiden_bot_runtime::durable_harness::ToolReplay;
use aiden_bot_runtime::harness_host::SessionSlot;
use aiden_bots::health::BotRoutineFailureKind;
use aiden_bots::scheduled_routines::{ScheduledRun, ScheduledRunTrigger};
use tokio::sync::Semaphore;

use crate::bot_session_service::{
    CountingTool, Reply, Routines, Script, Setup, ToolRun, call_tool, completed, input, reply, say, wait_for,
};
use crate::support::faux_text;

type Stopped = Arc<Mutex<Vec<String>>>;

fn recording(setup: Setup, stopped: &Stopped) -> Setup {
    let stopped = Arc::clone(stopped);
    setup
        .hooks(|hooks| hooks.on_stopped = Some(Arc::new(move |bot_id| stopped.lock().unwrap().push(bot_id.to_owned()))))
}

fn waiting(text: &str, request_id: &str, when_busy: &str) -> BotSendInput {
    BotSendInput { when_busy: Some(when_busy.to_owned()), ..input(text, request_id) }
}

async fn stop_only(service: &BotSessionService, submission_id: &str) -> BotStopOutcome {
    service.stop_with_outcome("bot:a", BotStopTarget::SubmissionOnly(submission_id)).await.unwrap()
}

fn running(submission_id: &str) -> BotSessionState {
    BotSessionState::Running { submission_id: submission_id.to_owned() }
}

/// rust-only: #1145: stop with preserveQueued aborts a stalled turn, preserves queued follow-ups, and spares a successor turn
#[tokio::test]
async fn stopping_one_submission_keeps_queued_follow_ups_and_spares_a_successor_turn() {
    let profile = tempfile::tempdir().unwrap();
    let stopped = Stopped::default();
    let hold = CountingTool::new("hold", ToolReplay::Unsafe, ToolRun::UntilAborted);
    let faux = Script::new(vec![call_tool("hold", "stalled"), say("Follow-up answer"), call_tool("hold", "successor")]);
    let service = recording(Setup::new(&faux).tools(vec![hold.tool.clone()]), &stopped).open(profile.path());
    let stalled = service.send("bot:a", input("Routine run", "routine-1")).await.unwrap();
    wait_for("the stalled turn", async || hold.executions().len() == 1).await;
    let follow_up = service.send("bot:a", waiting("User follow-up", "desk-followup", "followUp")).await.unwrap();

    assert_eq!(stop_only(&service, &stalled.submission_id).await, BotStopOutcome::Stopped);
    assert_eq!(*stopped.lock().unwrap(), ["bot:a"]);
    let state = service.state("bot:a").await.unwrap();
    assert!(state == BotSessionState::Idle || state == running(&follow_up.submission_id), "{state:?}");
    let ended = reply(&service, "bot:a", &stalled.submission_id).await;
    assert!(matches!(ended, BotReplyOutcome::Interrupted { .. }), "{ended:?}");
    assert_eq!(reply(&service, "bot:a", &follow_up.submission_id).await, completed("Follow-up answer"));

    let successor = service.send("bot:a", input("Successor job", "desk-successor")).await.unwrap();
    wait_for("the successor turn", async || hold.executions().len() == 2).await;
    assert_eq!(stop_only(&service, &stalled.submission_id).await, BotStopOutcome::SubmissionMismatch);
    assert_eq!(service.state("bot:a").await.unwrap(), running(&successor.submission_id));
    assert_eq!(stopped.lock().unwrap().len(), 1);
    let target = BotStopTarget::Submission(&successor.submission_id);
    assert_eq!(service.stop_with_outcome("bot:a", target).await.unwrap(), BotStopOutcome::Stopped);
    assert_eq!(service.state("bot:a").await.unwrap(), BotSessionState::Idle);
    assert_eq!(*stopped.lock().unwrap(), ["bot:a", "bot:a"]);
    assert_eq!(stop_only(&service, &successor.submission_id).await, BotStopOutcome::NotRunning);
    service.shutdown().await.unwrap();
}

/// rust-only: #1145: stop with preserveQueued leaves a mixed-input turn running without calling onStopped
#[tokio::test]
async fn stopping_one_submission_leaves_a_turn_another_input_joined_running() {
    let profile = tempfile::tempdir().unwrap();
    let stopped = Stopped::default();
    let (tool_gate, model_gate) = (Arc::new(Semaphore::new(0)), Arc::new(Semaphore::new(0)));
    let hold = CountingTool::new("hold", ToolReplay::Safe, ToolRun::Held(Arc::clone(&tool_gate)));
    let gate = Arc::clone(&model_gate);
    let held: Reply = Box::new(move |_, _| {
        Box::pin(async move {
            gate.acquire().await.unwrap().forget();
            Ok(faux_text("Both inputs answered"))
        })
    });
    let faux = Script::new(vec![call_tool("hold", "mixed"), held]);
    let service = recording(Setup::new(&faux).tools(vec![hold.tool.clone()]), &stopped).open(profile.path());
    let first = service.send("bot:a", input("Routine run", "routine-mixed")).await.unwrap();
    wait_for("the first turn's tool", async || hold.executions().len() == 1).await;
    let steered = service.send("bot:a", waiting("Steered user message", "desk-steer", "steer")).await.unwrap();
    tool_gate.add_permits(1);
    wait_for("the second model call", async || faux.calls() == 2).await;

    assert_eq!(stop_only(&service, &first.submission_id).await, BotStopOutcome::MixedInputs);
    assert_eq!(service.state("bot:a").await.unwrap(), running(&first.submission_id));
    assert!(stopped.lock().unwrap().is_empty(), "the turn was not stopped");

    model_gate.add_permits(1);
    assert_eq!(reply(&service, "bot:a", &first.submission_id).await, completed("Both inputs answered"));
    assert_eq!(reply(&service, "bot:a", &steered.submission_id).await, completed("Both inputs answered"));
    service.shutdown().await.unwrap();
}

/// rust-only: #1145: explicit stop without preserveQueued still withdraws queued follow-ups
#[tokio::test]
async fn a_persons_stop_still_withdraws_queued_follow_ups() {
    let profile = tempfile::tempdir().unwrap();
    let hold = CountingTool::new("hold", ToolReplay::Unsafe, ToolRun::UntilAborted);
    let faux = Script::new(vec![call_tool("hold", "running"), say("Should not run")]);
    let service = Setup::new(&faux).tools(vec![hold.tool.clone()]).open(profile.path());
    let first = service.send("bot:a", input("First job", "desk-explicit-1")).await.unwrap();
    wait_for("the first turn", async || hold.executions().len() == 1).await;
    let queued = service.send("bot:a", waiting("Queued follow-up", "desk-explicit-2", "followUp")).await.unwrap();
    service.stop("bot:a").await.unwrap();
    assert_eq!(service.state("bot:a").await.unwrap(), BotSessionState::Idle);
    for submission_id in [&queued.submission_id, &first.submission_id] {
        let ended = reply(&service, "bot:a", submission_id).await;
        assert!(matches!(ended, BotReplyOutcome::Interrupted { .. }), "{ended:?}");
    }
    assert_eq!(faux.calls(), 1);
    service.shutdown().await.unwrap();
}

/// Every input asked another Bot for something, which stops at once.
struct AskedAnotherBot;

impl BotPeerWork for AskedAnotherBot {
    fn has_source(&self, _bot_id: &str, _request_ids: &[String]) -> Result<bool, String> {
        Ok(true)
    }

    fn stop_source(&self, _bot_id: &str, _request_ids: &[String]) -> Result<bool, String> {
        Ok(true)
    }
}

/// rust-only: a turn with work for another Bot whose tool doesn't hear Stop: a person's Stop still counts and
/// ends what goes with the turn (`stopWithOutcome`), and a stall stop says it can't tell
#[tokio::test]
async fn a_persons_stop_of_a_slow_turn_with_peer_work_still_runs_its_effects() {
    let profile = tempfile::tempdir().unwrap();
    let stopped = Stopped::default();
    let gate = Arc::new(Semaphore::new(0));
    let mut hold = CountingTool::new("hold", ToolReplay::Unsafe, ToolRun::Done);
    let (started, released) = (Arc::new(Semaphore::new(0)), Arc::clone(&gate));
    let starting = Arc::clone(&started);
    hold.tool.execute = Arc::new(move |_, _, _| {
        let (starting, released) = (Arc::clone(&starting), Arc::clone(&released));
        Box::pin(async move {
            starting.add_permits(1);
            released.acquire().await.unwrap().forget();
            Err("ended late".to_owned())
        })
    });
    let faux = Script::new(vec![call_tool("hold", "slow")]);
    let setup = Setup::new(&faux).tools(vec![hold.tool.clone()]);
    let setup = setup.hooks(|hooks| hooks.peer_work = Some(Arc::new(AskedAnotherBot)));
    let service = recording(setup, &stopped).open(profile.path());
    let slow = service.send("bot:a", input("Ask the other Bot", "desk-slow")).await.unwrap();
    started.acquire().await.unwrap().forget();

    assert_eq!(stop_only(&service, &slow.submission_id).await, BotStopOutcome::Uncertain);
    assert!(stopped.lock().unwrap().is_empty());
    let person = service.stop_with_outcome("bot:a", BotStopTarget::Current).await.unwrap();
    assert_eq!(person, BotStopOutcome::Stopped);
    assert_eq!(*stopped.lock().unwrap(), ["bot:a"]);

    gate.add_permits(1);
    let ended = reply(&service, "bot:a", &slow.submission_id).await;
    assert!(matches!(ended, BotReplyOutcome::Interrupted { .. }), "{ended:?}");
    service.shutdown().await.unwrap();
}

/// A routine whose only tool call hangs until it is stopped, and the watchdog's marks. It runs in its own
/// conversation (`runSession.send` in `main/services/scheduled-bot-routines-main.ts` of v0.75.0).
struct StalledRoutine {
    _profile: tempfile::TempDir,
    service: BotSessionService,
    stalls: BotRunStalls,
    slot: SessionSlot,
    submission_id: String,
    run: tokio::task::JoinHandle<ScheduledRun>,
}

impl StalledRoutine {
    async fn start(after: Vec<Reply>) -> Self {
        let profile = tempfile::tempdir().unwrap();
        let hold = CountingTool::new("hold", ToolReplay::Unsafe, ToolRun::UntilAborted);
        let faux = Script::new(std::iter::once(call_tool("hold", "stalled")).chain(after).collect());
        let service = Setup::new(&faux).tools(vec![hold.tool.clone()]).open(profile.path());
        let stalls = create_bot_run_stalls();
        let hooks = BotRoutineSessionHooks { stalls: Some(stalls.clone()), ..BotRoutineSessionHooks::default() };
        let routines = Routines::new(&service, hooks);
        let task = routines.task("Briefing", "Brief me.");
        let slot = SessionSlot::of("bot:a", Some(&task.id));
        let run = tokio::spawn(async move {
            routines.run(&task, None, ScheduledRunTrigger::Manual { key: "stall".to_owned() }).await
        });
        wait_for("the routine's tool", async || hold.executions().len() == 1).await;
        assert_eq!(service.state("bot:a").await.unwrap(), BotSessionState::Idle, "the chat is free");
        let BotSessionState::Running { submission_id } = service.routine_state_in(&slot).await.unwrap() else {
            panic!("the routine is running");
        };
        Self { _profile: profile, service, stalls, slot, submission_id, run }
    }

    async fn stop(&self) -> BotStopOutcome {
        self.service.stop_routine_turn(&self.slot, &self.submission_id).await.unwrap()
    }

    async fn stall_stop(&self) -> BotStallStopResult {
        let stop = async { Ok(self.stop().await) };
        stop_bot_run_for_stall(&self.slot.run_key(), &self.submission_id, &self.stalls, stop).await.unwrap()
    }
}

/// rust-only: #1145: a preserved follow-up running after a stall stop still leaves the routine stalled mark intact
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_message_answered_beside_a_stalled_routine_leaves_the_routine_recorded_as_stalled() {
    let routine = StalledRoutine::start(vec![say("Follow-up answer")]).await;
    let service = &routine.service;
    let follow_up = service.send("bot:a", waiting("Person follow-up", "desk-follow-up", "followUp")).await.unwrap();
    assert_eq!(reply(service, "bot:a", &follow_up.submission_id).await, completed("Follow-up answer"));
    assert_eq!(routine.stall_stop().await, BotStallStopResult::Stopped);
    let run = routine.run.await.unwrap();
    assert_eq!(run.result, "error");
    let failure = run.failure.unwrap();
    assert_eq!((failure.kind, failure.code.as_str()), (BotRoutineFailureKind::Stalled, "no_progress"));
    service.shutdown().await.unwrap();
}

/// rust-only: #1145: a person's Stop that wins the queue clears the stall mark so the routine is not reported stalled
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_persons_stop_that_gets_there_first_is_not_reported_as_a_stall() {
    let routine = StalledRoutine::start(Vec::new()).await;
    // The person's Stop is first in the routine's queue of commands, and the watchdog's waits behind it.
    let (person, stall) = tokio::join!(biased; routine.stop(), routine.stall_stop());
    assert_eq!(person, BotStopOutcome::Stopped);
    assert_eq!(routine.service.routine_state_in(&routine.slot).await.unwrap(), BotSessionState::Idle);
    assert_eq!(stall, BotStallStopResult::Skipped);
    assert!(
        !routine.stalls.consume(&routine.slot.run_key(), &routine.submission_id).await,
        "a deliberate Stop leaves no mark"
    );
    let run = routine.run.await.unwrap();
    assert_ne!(run.failure.map(|failure| failure.kind), Some(BotRoutineFailureKind::Stalled));
    routine.service.shutdown().await.unwrap();
}

/// rust-only: #1145: a stale stall mark for an earlier submission does not mark a later routine run as stalled
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stall_mark_of_an_earlier_submission_does_not_mark_a_later_run() {
    let routine = StalledRoutine::start(Vec::new()).await;
    routine.stalls.mark(&routine.slot.run_key(), "earlier");
    assert_eq!(routine.stop().await, BotStopOutcome::Stopped);
    let run = routine.run.await.unwrap();
    assert_eq!(run.result, "error");
    assert_ne!(run.failure.map(|failure| failure.kind), Some(BotRoutineFailureKind::Stalled));
    routine.service.shutdown().await.unwrap();
}
