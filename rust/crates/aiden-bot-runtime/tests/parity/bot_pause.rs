//! port-of: main/services/bot-runtime/bot-pause.test.ts
//!
//! Pausing a Bot against the real session service and harness. The model's request count is the
//! independent oracle for "nothing ran".

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::Duration;

use aiden_bot_runtime::bot_compaction::DurableMemoryConversation;
use aiden_bot_runtime::bot_legacy_chat_pause::{BotLegacyChatWork, stop_bot_legacy_chat_work};
use aiden_bot_runtime::bot_pause_steps::{BotPauseStep, LegacyChatStream, LegacyChatWorkHost};
use aiden_bot_runtime::bot_question_tool::bot_question_candidate;
use aiden_bot_runtime::bot_questions::{BotQuestionAnswerOutcome, create_bot_questions};
use aiden_bot_runtime::bot_session_service::{
    BOT_NOTICE_ENTRY_KIND, BotReplyOutcome, BotSessionErrorReason, BotSessionService, BotSessionServiceHooks,
    BotSessionState, suggest_connection_candidate,
};
use aiden_bot_runtime::durable_harness::{DurableTool, EntryScanOrder, ToolReplay};
use aiden_bot_runtime::error::BotSignal;
use aiden_bot_runtime::harness_host::bot_directory_name;
use aiden_bot_runtime::live_projection::{
    BotLiveSessionState, BotLiveSnapshot, BotSkippedRoutine, BotTranscriptEntry, LiveConversationPort,
    LiveTranscriptEntry, SessionBotLiveEvent, SessionBotLiveEventBody, SessionBotLiveProjection,
    SessionLiveProjectionDeps, apply_bot_live_event, create_session_live_projection, project_bot_transcript,
};
use aiden_bot_runtime::tools::{BotToolCall, BotToolCandidate};
use aiden_bots::memory::review::{
    BotMemoryAdmission, BotMemoryReviewOutcome, MemoryAuthority, create_bot_memory_review,
};
use aiden_bots::memory::service::{BotMemoryRuntime, create_bot_memory_service};
use aiden_bots::memory::store::FileBotMemoryStore;
use aiden_bots::memory::transcript::{
    MemoryConversation, MemoryModel, MemoryReviewModel, Message as MemoryMessage, ModelRequest,
    StopReason as MemoryStopReason,
};
use aiden_bots::memory::types::{BOT_MEMORY_REVIEW_ENTRY_KIND, BotMemoryError};
use aiden_bots::pause_store::{BotPauseOrigin, BotPauseRecord, BotPauseStore};
use aiden_protocol::GenerationCancellationOrigin;
use aiden_subagents::child_runtime::{ChildScope, SubagentRuntimeRegistry};
use aiden_subagents::wire::SubagentExecutionModeV2;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use tokio::sync::Semaphore;

use crate::bot_question_tool::ajson;
use crate::bot_session_service::{
    BoxFuture, CountingTool, Reply, Script, Setup, ToolRun, call_tool, completed, input, reply, say, settle, slow,
    wait_for,
};
use crate::support::{faux_call, faux_tool_use, json_answer, registry_with};

const BOT: &str = "bot:a";
const REFUSED: &str = "This Bot is paused. Resume it to continue.";

type Published = Arc<Mutex<Vec<BotSessionState>>>;
type Reports = Arc<Mutex<Vec<String>>>;

fn setup(models: &Arc<Script>) -> Setup {
    let mut setup = Setup::new(models);
    setup.now = Some(Arc::new(|| 1_000));
    setup
}

fn publish(hooks: &mut BotSessionServiceHooks) -> Published {
    let published = Published::default();
    let sink = Arc::clone(&published);
    hooks.on_state_change = Some(Arc::new(move |_, state| sink.lock().unwrap().push(state.clone())));
    published
}

fn report(hooks: &mut BotSessionServiceHooks) -> Reports {
    let reports = Reports::default();
    let sink = Arc::clone(&reports);
    hooks.on_report = Some(Arc::new(move |_, error| sink.lock().unwrap().push(error.to_owned())));
    reports
}

fn paused_at(interrupted: Option<&str>) -> BotSessionState {
    BotSessionState::Paused { since: 1_000, by: "mac".to_owned(), interrupted: interrupted.map(str::to_owned) }
}

fn interrupted(submission_id: &str) -> BotSessionState {
    BotSessionState::Interrupted { submission_id: submission_id.to_owned() }
}

async fn state(service: &BotSessionService) -> BotSessionState {
    service.state(BOT).await.unwrap()
}

/// Start a long reply and wait until the provider is answering it.
async fn streaming(service: &BotSessionService, models: &Script) -> String {
    let sent = service.send(BOT, input("write a lot", "desk-1")).await.unwrap();
    wait_for("the reply to start", async || {
        matches!(state(service).await, BotSessionState::Running { .. }) && models.calls() == 1
    })
    .await;
    sent.submission_id
}

/// Pause and answer only once the pause does, bounded so a wedged one fails.
async fn pause(service: &BotSessionService) -> BotSessionState {
    let pausing = service.pause(BOT, BotPauseOrigin::Mac);
    tokio::time::timeout(Duration::from_secs(10), pausing).await.expect("the pause finishes").unwrap();
    state(service).await
}

fn step(
    background: bool,
    run: impl Fn(String) -> BoxFuture<Result<(), String>> + Send + Sync + 'static,
) -> BotPauseStep {
    BotPauseStep { run: Arc::new(run), background }
}

/// ts: pausing while a reply streams leaves it interrupted under the pause and runs nothing more
#[tokio::test]
async fn pausing_while_a_reply_streams_leaves_it_interrupted_under_the_pause_and_runs_nothing_more() {
    let profile = tempfile::tempdir().unwrap();
    let models = Script::new(vec![slow(), say("never")]);
    let order: Arc<Mutex<Vec<String>>> = Arc::default();
    let mut setup = setup(&models);
    let (before, after, counted) = (order.clone(), order.clone(), models.clone());
    setup.after_paused = vec![step(false, move |_| {
        after.lock().unwrap().push(format!("afterPaused:{}", counted.calls()));
        Box::pin(async { Ok(()) })
    })];
    let mut published = None;
    let service = setup
        .hooks(|hooks| {
            published = Some(publish(hooks));
            hooks.on_paused = Some(Arc::new(move |_| before.lock().unwrap().push("onPaused".to_owned())));
        })
        .open(profile.path());
    let submission_id = streaming(&service, &models).await;
    let waiter = service.clone();
    let awaited = submission_id.clone();
    let waiting = tokio::spawn(async move { waiter.reply_outcome(BOT, &awaited, BotSignal::new()).await });

    assert_eq!(pause(&service).await, paused_at(Some(&submission_id)));
    assert_eq!(*order.lock().unwrap(), ["onPaused", "afterPaused:1"], "hooks run before and after the turn is closed");
    let last = published.unwrap().lock().unwrap().last().cloned();
    assert_eq!(last, Some(paused_at(Some(&submission_id))), "the paused state is published");
    let interrupted = BotReplyOutcome::Interrupted { settled: false };
    assert_eq!(waiting.await.unwrap().unwrap(), interrupted, "a waiting reply is interrupted, not settled");
    assert_eq!(reply(&service, BOT, &submission_id).await, interrupted);
    settle().await;
    assert_eq!(models.calls(), 1, "a paused Bot makes no provider request");
    assert_eq!(state(&service).await, paused_at(Some(&submission_id)));
    service.shutdown().await.unwrap();
}

/// ts: pausing while a tool is running closes the turn; unpause and Resume finish it
#[tokio::test]
async fn pausing_while_a_tool_is_running_closes_the_turn_unpause_and_resume_finish_it() {
    let profile = tempfile::tempdir().unwrap();
    let models = Script::new(vec![call_tool("run_command", "x"), say("done after resume")]);
    // The first run waits for its abort; the second finishes.
    let runs: Arc<Mutex<u32>> = Arc::default();
    let blocked = CountingTool::new("run_command", ToolReplay::Safe, ToolRun::UntilAborted);
    let finishing = CountingTool::new("run_command", ToolReplay::Safe, ToolRun::Done);
    let (count, first, second) = (runs.clone(), blocked.tool.execute.clone(), finishing.tool.execute.clone());
    let tool = DurableTool {
        execute: Arc::new(move |args, api, signal| {
            let mut runs = count.lock().unwrap();
            *runs += 1;
            if *runs == 1 { first(args, api, signal) } else { second(args, api, signal) }
        }),
        ..blocked.tool.clone()
    };
    let unpaused: Arc<Mutex<Vec<BotPauseRecord>>> = Arc::default();
    let cleared = unpaused.clone();
    let service = setup(&models)
        .tools(vec![tool])
        .hooks(|hooks| {
            hooks.on_unpaused = Some(Arc::new(move |_, record| {
                cleared.lock().unwrap().push(record);
                Box::pin(async { Ok(()) })
            }));
        })
        .open(profile.path());
    let sent = service.send(BOT, input("run it", "desk-1")).await.unwrap().submission_id;
    wait_for("the tool to start", async || *runs.lock().unwrap() == 1).await;

    assert_eq!(pause(&service).await, paused_at(Some(&sent)));
    assert!(service.unpause(BOT).await.unwrap());
    assert_eq!(state(&service).await, interrupted(&sent));
    assert_eq!(
        *unpaused.lock().unwrap(),
        [BotPauseRecord { since: 1_000, by: BotPauseOrigin::Mac }],
        "the cleared pause reaches the unpause hook"
    );
    settle().await;
    assert_eq!(models.calls(), 1, "unpausing alone runs nothing");

    service.resume_with_options(BOT, Some("resume-1"), None).await.unwrap();
    assert_eq!(reply(&service, BOT, &sent).await, completed("done after resume"));
    assert_eq!(*runs.lock().unwrap(), 2, "the interrupted tool call runs again after Resume");
    service.shutdown().await.unwrap();
}

/// ts: while paused, sends, Resume and Dismiss are refused, and a redelivered request still dedupes
#[tokio::test]
async fn while_paused_sends_resume_and_dismiss_are_refused_and_a_redelivered_request_still_dedupes() {
    let profile = tempfile::tempdir().unwrap();
    let models = Script::new(vec![say("hello back"), say("later")]);
    let service = setup(&models).open(profile.path());
    let first = service.send(BOT, input("hello", "tg:1:2:0:3")).await.unwrap();
    assert_eq!(reply(&service, BOT, &first.submission_id).await, completed("hello back"));
    assert_eq!(pause(&service).await, paused_at(None));

    let again = service.send(BOT, input("hello", "tg:1:2:0:3")).await.unwrap();
    assert!(again.deduped);
    assert_eq!(again.submission_id, first.submission_id);
    let refused = service.try_send(BOT, input("more", "desk-2")).await.unwrap_err();
    assert_eq!(refused.reason, Some(BotSessionErrorReason::PausedByPerson));
    assert_eq!(refused.message, REFUSED);
    assert_eq!(service.resume_with_options(BOT, Some("resume-1"), None).await.unwrap_err(), REFUSED);
    assert_eq!(service.dismiss(BOT).await.unwrap_err(), REFUSED);
    assert_eq!(models.calls(), 1, "nothing reached the provider while paused");

    service.unpause(BOT).await.unwrap();
    assert_eq!(state(&service).await, BotSessionState::Idle);
    let after = service.send(BOT, input("more", "desk-2")).await.unwrap();
    assert!(!after.deduped, "the refused send used no request id");
    assert_eq!(reply(&service, BOT, &after.submission_id).await, completed("later"));
    service.shutdown().await.unwrap();
}

/// ts: pausing again keeps the first time and origin, and unpausing twice is harmless
#[tokio::test]
async fn pausing_again_keeps_the_first_time_and_origin_and_unpausing_twice_is_harmless() {
    let profile = tempfile::tempdir().unwrap();
    let clock = Arc::new(AtomicI64::new(1_000));
    let mut setup = setup(&Script::new(Vec::new()));
    let now = clock.clone();
    setup.now = Some(Arc::new(move || now.load(Ordering::SeqCst)));
    let service = setup.open(profile.path());
    assert_eq!(pause(&service).await, paused_at(None));
    clock.store(9_000, Ordering::SeqCst);
    service.pause(BOT, BotPauseOrigin::Phone).await.unwrap();
    assert_eq!(state(&service).await, paused_at(None));
    assert!(service.unpause(BOT).await.unwrap());
    assert_eq!(state(&service).await, BotSessionState::Idle);
    assert!(!service.unpause(BOT).await.unwrap());
    assert_eq!(state(&service).await, BotSessionState::Idle);
    service.shutdown().await.unwrap();
}

/// ts: a pause survives a restart, with its interrupted turn still waiting underneath
#[tokio::test]
async fn a_pause_survives_a_restart_with_its_interrupted_turn_still_waiting_underneath() {
    let profile = tempfile::tempdir().unwrap();
    let models = Script::new(vec![slow()]);
    let before = setup(&models).open(profile.path());
    let submission_id = streaming(&before, &models).await;
    pause(&before).await;
    before.shutdown().await.unwrap();

    let later = Script::new(vec![say("picked up")]);
    let mut published = None;
    let service = setup(&later).hooks(|hooks| published = Some(publish(hooks))).open(profile.path());
    service.initialize().await.unwrap();
    assert_eq!(
        *published.unwrap().lock().unwrap(),
        [paused_at(Some(&submission_id))],
        "startup reports the Bot as paused, not interrupted"
    );
    let refused = service.resume_with_options(BOT, Some("resume-after-restart"), None).await.unwrap_err();
    assert_eq!(refused, REFUSED);
    assert_eq!(later.calls(), 0);
    service.unpause(BOT).await.unwrap();
    assert_eq!(state(&service).await, interrupted(&submission_id));
    service.resume_with_options(BOT, Some("resume-after-unpause"), None).await.unwrap();
    assert_eq!(reply(&service, BOT, &submission_id).await, completed("picked up"));
    service.shutdown().await.unwrap();
}

/// ts: entries written while paused never start the interrupted turn, and the skipped-routines notice shows
#[tokio::test]
async fn entries_written_while_paused_never_start_the_interrupted_turn_and_the_skipped_routines_notice_shows() {
    let profile = tempfile::tempdir().unwrap();
    let models = Script::new(vec![slow(), say("never")]);
    let service = setup(&models).open(profile.path());
    let submission_id = streaming(&service, &models).await;
    pause(&service).await;

    let notice = json!({
        "notice": "routines_skipped",
        "since": 1_000,
        "routines": [{ "routineId": "r1", "name": "Daily digest", "count": 3 }],
    });
    service.append_entry(BOT, BOT_NOTICE_ENTRY_KIND, Some(notice), None).await.unwrap();
    service.mark_silent(BOT, "41").await.unwrap();
    settle().await;
    assert_eq!(models.calls(), 1, "appending started nothing");
    assert_eq!(state(&service).await, paused_at(Some(&submission_id)));

    let entries = service.conversation(BOT).await.unwrap().all_entries().unwrap();
    let skipped: Vec<_> = project_bot_transcript(&entries)
        .into_iter()
        .filter_map(|entry| match entry {
            BotTranscriptEntry::RoutinesSkipped { since, routines, .. } => Some((since, routines)),
            _ => None,
        })
        .collect();
    let digest = BotSkippedRoutine { routine_id: "r1".to_owned(), name: "Daily digest".to_owned(), count: 3 };
    assert_eq!(skipped, [(1_000, vec![digest])]);
    service.shutdown().await.unwrap();
}

/// ts: a paused Bot can be deleted, and the delete forgets its pause
#[tokio::test]
async fn a_paused_bot_can_be_deleted_and_the_delete_forgets_its_pause() {
    let profile = tempfile::tempdir().unwrap();
    let models = Script::new(vec![slow(), say("never")]);
    let service = setup(&models).open(profile.path());
    streaming(&service, &models).await;
    pause(&service).await;
    let pauses = BotPauseStore::at(profile.path().join("bot-service"));
    assert!(pauses.get(BOT).unwrap().is_some());

    service.delete_bot(BOT).await.unwrap();
    assert!(!session_dir(profile.path()).exists());
    assert!(BotPauseStore::at(profile.path().join("bot-service")).get(BOT).unwrap().is_none());
    settle().await;
    assert_eq!(models.calls(), 1, "deleting a paused Bot does not run its interrupted turn");
    assert!(service.pause(BOT, BotPauseOrigin::Mac).await.is_err(), "a deleted Bot cannot be paused");
    service.shutdown().await.unwrap();
}

fn session_dir(profile: &Path) -> std::path::PathBuf {
    profile.join("bots").join(bot_directory_name(BOT).unwrap())
}

/// ts: a question waiting when the Bot pauses is withdrawn, then asked again under the same waitId after Resume
#[tokio::test]
async fn a_question_waiting_when_the_bot_pauses_is_withdrawn_then_asked_again_under_the_same_wait_id_after_resume() {
    let profile = tempfile::tempdir().unwrap();
    let questions = create_bot_questions();
    let ask = json!({ "questions": [{
        "question": "Which colour should the banner use?",
        "header": "Colour",
        "options": [
            { "label": "Blue", "description": "Calm and cool." },
            { "label": "Green", "description": "Fresh." },
        ],
    }] });
    let asks = faux_tool_use(vec![faux_call("call-question", "ask_user_question", ask)]);
    let question: Reply = Box::new(move |_, _| Box::pin(async move { Ok(asks) }));
    let models = Script::new(vec![question, say("Green, noted.")]);
    let mut setup = setup(&models);
    let asked_through = questions.clone();
    setup.build_registry = Some(Arc::new(move |_| registry_with(vec![bot_question_candidate(BOT, &asked_through)])));
    let service = setup.open(profile.path());
    let sent = service.send(BOT, input("pick a colour", "desk-1")).await.unwrap().submission_id;
    wait_for("the question card", async || questions.pending(Some(BOT)).len() == 1).await;
    let wait_id = questions.pending(Some(BOT))[0].wait_id.clone();

    pause(&service).await;
    assert!(questions.pending(Some(BOT)).is_empty(), "pausing withdraws the card");
    assert_eq!(
        questions.answer(BOT, &wait_id, &ajson(&json_answer(&wait_id, "Blue"))),
        BotQuestionAnswerOutcome::NotWaiting
    );
    service.unpause(BOT).await.unwrap();
    settle().await;
    assert!(questions.pending(Some(BOT)).is_empty(), "unpausing alone asks nothing");

    service.resume_with_options(BOT, Some("resume-1"), None).await.unwrap();
    wait_for("the re-asked question", async || questions.pending(Some(BOT)).len() == 1).await;
    assert_eq!(questions.pending(Some(BOT))[0].wait_id, wait_id);
    assert_eq!(
        questions.answer(BOT, &wait_id, &ajson(&json_answer(&wait_id, "Green"))),
        BotQuestionAnswerOutcome::Answered
    );
    assert_eq!(reply(&service, BOT, &sent).await, completed("Green, noted."));
    assert_eq!(models.calls(), 2, "the question is not generated again");
    service.shutdown().await.unwrap();
}

/// ts: a pause whose close outlives its bound returns in time and reports the turn once the close ends
#[tokio::test]
async fn a_pause_whose_close_outlives_its_bound_returns_in_time_and_reports_the_turn_once_the_close_ends() {
    let profile = tempfile::tempdir().unwrap();
    let models = Script::new(vec![call_tool("run_command", "x")]);
    let release = Arc::new(Semaphore::new(0));
    let started = Arc::new(AtomicBool::new(false));
    let (gate, begun) = (release.clone(), started.clone());
    // Ignores its abort signal until the test lets it go.
    let stubborn = DurableTool {
        execute: Arc::new(move |_, _, _| {
            begun.store(true, Ordering::SeqCst);
            let gate = gate.clone();
            Box::pin(async move {
                gate.acquire().await.unwrap().forget();
                Err("finally".to_owned())
            })
        }),
        ..CountingTool::new("run_command", ToolReplay::Safe, ToolRun::Done).tool
    };
    let (mut published, mut reports) = (None, None);
    let service = setup(&models)
        .tools(vec![stubborn])
        .hooks(|hooks| {
            published = Some(publish(hooks));
            reports = Some(report(hooks));
            hooks.suspend_timeout_ms = Some(150);
        })
        .open(profile.path());
    let sent = service.send(BOT, input("run it", "desk-1")).await.unwrap().submission_id;
    wait_for("the tool to start", async || started.load(Ordering::SeqCst)).await;

    let answered = tokio::time::timeout(Duration::from_secs(3), pause(&service)).await;
    let state_now = answered.expect("pause returned within its bound");
    assert_eq!(state_now, paused_at(None), "paused at once; the turn is not known yet");
    assert!(!reports.unwrap().lock().unwrap().is_empty(), "the slow close is reported");
    assert_eq!(state(&service).await, paused_at(None), "state reads do not wait for the close");
    // Whoever would open the conversation can tell that this waits for the tool.
    assert!(service.is_suspending(BOT));
    let opening = tokio::time::timeout(Duration::from_millis(100), service.conversation(BOT)).await;
    assert!(opening.is_err(), "it opens only once the close ended");

    release.add_permits(1);
    let published = published.unwrap();
    wait_for("the interrupted turn under the pause", async || {
        published.lock().unwrap().contains(&paused_at(Some(&sent)))
    })
    .await;
    assert!(!service.is_suspending(BOT));
    assert_eq!(state(&service).await, paused_at(Some(&sent)));
    assert_eq!(models.calls(), 1);
    service.shutdown().await.unwrap();
}

/// ts: an unreadable pause file refuses to run turns instead of guessing
#[tokio::test]
async fn an_unreadable_pause_file_refuses_to_run_turns_instead_of_guessing() {
    let profile = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(profile.path().join("bot-service")).unwrap();
    std::fs::write(profile.path().join("bot-service/bot-pauses.json"), "{ torn").unwrap();
    let models = Script::new(vec![say("never")]);
    let mut reports = None;
    let service = setup(&models).hooks(|hooks| reports = Some(report(hooks))).open(profile.path());
    let refused = service.send(BOT, input("hi", "desk-1")).await.unwrap_err();
    assert!(refused.contains("can't read which Bots are paused"), "{refused}");
    let refused = service.pause(BOT, BotPauseOrigin::Mac).await.unwrap_err();
    assert!(refused.contains("can't read which Bots are paused"), "{refused}");
    assert_eq!(state(&service).await, BotSessionState::Idle, "state reads still answer");
    assert!(!reports.unwrap().lock().unwrap().is_empty(), "the unreadable file is reported");
    assert_eq!(models.calls(), 0);
    service.shutdown().await.unwrap();
}

/// ts: a pause answers without waiting for the Bot's computer to stop, which begins only once the run has stopped
#[tokio::test]
async fn a_pause_answers_without_waiting_for_the_bots_computer_to_stop_which_begins_only_once_the_run_has_stopped() {
    let profile = tempfile::tempdir().unwrap();
    let models = Script::new(vec![call_tool("run_command", "build"), say("never")]);
    let run_stopped = Arc::new(AtomicBool::new(false));
    let started = Arc::new(AtomicBool::new(false));
    let (begun, stopped) = (started.clone(), run_stopped.clone());
    let tool = DurableTool {
        execute: Arc::new(move |_, _, signal| {
            begun.store(true, Ordering::SeqCst);
            let stopped = stopped.clone();
            Box::pin(async move {
                signal.cancelled().await;
                stopped.store(true, Ordering::SeqCst);
                Err("aborted".to_owned())
            })
        }),
        ..CountingTool::new("run_command", ToolReplay::Unsafe, ToolRun::Done).tool
    };
    let order: Arc<Mutex<Vec<&'static str>>> = Arc::default();
    let computer = Arc::new(Semaphore::new(0));
    let mut setup = setup(&models);
    let (legacy, stopping, graceful) = (order.clone(), order.clone(), computer.clone());
    setup.after_paused = vec![
        step(false, move |_| {
            legacy.lock().unwrap().push("legacy chats");
            Box::pin(async { Err("the legacy chats could not be read".to_owned()) })
        }),
        step(true, move |_| {
            let (stopping, graceful) = (stopping.clone(), graceful.clone());
            let after_run = run_stopped.load(Ordering::SeqCst);
            Box::pin(async move {
                let line =
                    if after_run { "computer stopping after the run" } else { "computer stopping DURING the run" };
                stopping.lock().unwrap().push(line);
                graceful.acquire().await.unwrap().forget();
                stopping.lock().unwrap().push("computer stopped");
                Ok(())
            })
        }),
    ];
    let mut reports = None;
    let service = setup.tools(vec![tool]).hooks(|hooks| reports = Some(report(hooks))).open(profile.path());
    service.send(BOT, input("build it", "desk-1")).await.unwrap();
    wait_for("the tool to start", async || started.load(Ordering::SeqCst)).await;

    // Bounded: it answers while the computer is still stopping.
    pause(&service).await;
    wait_for("the computer to begin stopping", async || order.lock().unwrap().len() == 2).await;
    assert_eq!(*order.lock().unwrap(), ["legacy chats", "computer stopping after the run"]);
    assert_eq!(
        *reports.unwrap().lock().unwrap(),
        ["the legacy chats could not be read"],
        "a step that fails is reported, and the next one still runs"
    );
    computer.add_permits(1);
    wait_for("the computer to stop", async || order.lock().unwrap().contains(&"computer stopped")).await;
    service.shutdown().await.unwrap();
}

struct LegacyWork {
    stopped: Arc<Mutex<Vec<String>>>,
    settles: bool,
}

impl BotLegacyChatWork for LegacyWork {
    fn chat_ids(&self, bot_id: &str) -> BoxFuture<Result<Vec<String>, String>> {
        let chats = if bot_id == BOT { vec!["bot-chat".to_owned(), "bot-older-chat".to_owned()] } else { Vec::new() };
        Box::pin(async move { Ok(chats) })
    }

    fn stop_chat(&self, chat_id: &str) -> BoxFuture<Result<bool, String>> {
        self.stopped.lock().unwrap().push(chat_id.to_owned());
        let settles = self.settles;
        Box::pin(async move { Ok(settles) })
    }
}

/// rust-only: the legacy-chat step stops every chat of the paused Bot and says when one did not settle
#[tokio::test]
async fn the_legacy_chat_step_stops_every_chat_of_the_paused_bot_and_says_when_one_did_not_settle() {
    let stopped: Arc<Mutex<Vec<String>>> = Arc::default();
    let work = |settles| LegacyWork { stopped: stopped.clone(), settles };
    stop_bot_legacy_chat_work(BOT, &work(true)).await.unwrap();
    assert_eq!(*stopped.lock().unwrap(), ["bot-chat", "bot-older-chat"]);
    let unsettled = stop_bot_legacy_chat_work(BOT, &work(false)).await.unwrap_err();
    assert!(unsettled.starts_with("2 of the Bot's chats were still stopping"), "{unsettled}");
}

/// ts: a pause whose session can't reopen still stops the Bot's other work and tells every window it is paused
#[tokio::test]
async fn a_pause_whose_session_cant_reopen_still_stops_other_work_and_tells_every_window() {
    use std::sync::atomic::AtomicUsize;

    let profile = tempfile::tempdir().unwrap();
    let models = Script::new(vec![slow(), say("never")]);
    let opens = Arc::new(AtomicUsize::new(0));
    let opens_c = Arc::clone(&opens);
    let order: Arc<Mutex<Vec<&'static str>>> = Arc::default();
    let order_c = Arc::clone(&order);
    let mut published = None;
    let mut reports = None;
    let mut cfg = setup(&models);
    cfg.after_paused = vec![step(false, move |_| {
        order_c.lock().unwrap().push("afterPaused");
        Box::pin(async { Ok(()) })
    })];
    let service = cfg
        .hooks(|hooks| {
            published = Some(publish(hooks));
            reports = Some(report(hooks));
            hooks.on_session_open = Some(Arc::new(move |_| {
                if opens_c.fetch_add(1, Ordering::SeqCst) == 1 {
                    return Err("the session could not reopen".to_owned());
                }
                Ok(())
            }));
        })
        .open(profile.path());

    service.send(BOT, input("hello", "desk-1")).await.unwrap();
    wait_for("turn start", async || models.calls() == 1).await;
    pause(&service).await;
    assert_eq!(*order.lock().unwrap(), ["afterPaused"]);
    let published = published.unwrap();
    assert_eq!(published.lock().unwrap().last(), Some(&paused_at(None)));
    let reports = reports.unwrap();
    assert!(reports.lock().unwrap().iter().any(|r| r.contains("the session could not reopen")));
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(models.calls(), 1);
    assert_eq!(state(&service).await, paused_at(None));
    service.shutdown().await.unwrap();
}

/// rust-only: a tool that ends only when stopped never wedges the pause, the next message or quit
#[tokio::test]
async fn a_tool_that_ends_only_when_stopped_never_wedges_the_pause_the_next_message_or_quit() {
    let profile = tempfile::tempdir().unwrap();
    let models = Script::new(vec![call_tool("suggest_connection", "gmail"), say("never"), say("Hello again.")]);
    let started = Arc::new(AtomicBool::new(false));
    let started_c = Arc::clone(&started);
    let tool = DurableTool {
        execute: Arc::new(move |_, _, signal| {
            started_c.store(true, Ordering::SeqCst);
            Box::pin(async move {
                signal.cancelled().await;
                Err("aborted".to_owned())
            })
        }),
        ..CountingTool::new("suggest_connection", ToolReplay::Unsafe, ToolRun::Done).tool
    };
    let service = setup(&models)
        .tools(vec![tool])
        .hooks(|hooks| {
            hooks.suspend_timeout_ms = Some(300);
        })
        .open(profile.path());

    service.send(BOT, input("check my mail", "desk-1")).await.unwrap();
    wait_for("suggest_connection start", async || started.load(Ordering::SeqCst)).await;
    tokio::time::timeout(Duration::from_secs(5), pause(&service)).await.expect("pause finished");
    assert_eq!(models.calls(), 1);
    tokio::time::timeout(Duration::from_secs(5), service.unpause(BOT)).await.expect("unpause finished").unwrap();
    tokio::time::timeout(Duration::from_secs(5), service.send(BOT, input("hello?", "desk-2")))
        .await
        .expect("next message finished")
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), service.shutdown()).await.expect("quit finished").unwrap();
}

/// rust-only: a case main had until v0.75.0, "while paused, sends, Resume, Dismiss and compaction are refused, and a redelivered request still dedupes"
#[tokio::test]
async fn while_paused_sends_resume_dismiss_and_compaction_are_refused_and_redelivered_dedupes() {
    let profile = tempfile::tempdir().unwrap();
    let models = Script::new(vec![slow(), say("never")]);
    let service = setup(&models).open(profile.path());
    let first = service.send(BOT, input("first", "desk-1")).await.unwrap();
    wait_for("turn start", async || models.calls() == 1).await;
    pause(&service).await;

    // Sends, Resume, Dismiss and compaction are all refused while paused.
    let refused = service.try_send(BOT, input("second", "desk-2")).await.unwrap_err();
    assert_eq!(refused.reason, Some(BotSessionErrorReason::PausedByPerson));
    assert_eq!(service.resume_with_options(BOT, Some("resume-1"), None).await.unwrap_err(), REFUSED);
    assert_eq!(service.dismiss(BOT).await.unwrap_err(), REFUSED);
    let compact_err = service.compact(BOT).await.unwrap_err();
    assert_eq!(compact_err.reason, Some(BotSessionErrorReason::PausedByPerson));

    // A redelivered request still dedupes to the original submission.
    let redelivered = service.send(BOT, input("first", "desk-1")).await.unwrap();
    assert!(redelivered.deduped);
    assert_eq!(redelivered.submission_id, first.submission_id);
    assert_eq!(models.calls(), 1);
    service.shutdown().await.unwrap();
}

/// rust-only: a skipped-routines notice written after the unpause projects into the transcript
#[tokio::test]
async fn a_skipped_routines_notice_written_after_the_unpause_projects_into_the_transcript() {
    use aiden_bot_runtime::live_projection::{BotTranscriptEntry, project_bot_transcript};
    use std::sync::atomic::AtomicUsize;

    let profile = tempfile::tempdir().unwrap();
    let models = Script::new(vec![say("hello")]);
    let published: Arc<Mutex<Vec<BotSessionState>>> = Arc::default();
    let published_c = Arc::clone(&published);
    let skipped = Arc::new(AtomicUsize::new(2));
    let skipped_c = Arc::clone(&skipped);
    let service = setup(&models)
        .hooks(|hooks| {
            hooks.on_state_change = Some(Arc::new(move |_, st| published_c.lock().unwrap().push(st.clone())));
        })
        .open(profile.path());

    let sent = service.send(BOT, input("hi", "desk-1")).await.unwrap();
    let conv = service.conversation(BOT).await.unwrap();
    conv.settled(sent.submission_id.parse().unwrap()).await.unwrap();

    pause(&service).await;
    assert_eq!(published.lock().unwrap().last(), Some(&paused_at(None)));

    let count = skipped_c.swap(0, Ordering::SeqCst);
    service.unpause(BOT).await.unwrap();
    service
        .append_entry(
            BOT,
            aiden_bot_runtime::bot_session_service::BOT_NOTICE_ENTRY_KIND,
            Some(serde_json::json!({
                "notice": "routines_skipped",
                "since": 1_000,
                "routines": [{ "routineId": "r1", "name": "Daily brief", "count": count }],
            })),
            None,
        )
        .await
        .unwrap();
    let entries = conv.context(None).unwrap().entries;
    let projected = project_bot_transcript(&entries);
    assert!(
        projected.iter().any(|row| matches!(
            row,
            BotTranscriptEntry::RoutinesSkipped { since: 1_000, routines, .. }
                if routines.len() == 1 && routines[0].count == 2
        )),
        "skipped-routines notice projected after unpause: {:?}",
        projected
    );
    service.shutdown().await.unwrap();
}

/// rust-only: pausing calls the hook a memory review is cancelled from
#[tokio::test]
async fn pausing_calls_the_hook_a_memory_review_is_cancelled_from() {
    let profile = tempfile::tempdir().unwrap();
    let models = Script::new(vec![slow(), say("never")]);
    let review_cancelled = Arc::new(AtomicBool::new(false));
    let review_cancelled_c = Arc::clone(&review_cancelled);
    let service = setup(&models)
        .hooks(|hooks| {
            hooks.on_paused = Some(Arc::new(move |_| {
                review_cancelled_c.store(true, Ordering::SeqCst);
            }));
        })
        .open(profile.path());

    let sent = service.send(BOT, input("hi", "desk-1")).await.unwrap();
    wait_for("turn start", async || models.calls() == 1).await;
    pause(&service).await;
    assert!(review_cancelled.load(Ordering::SeqCst));
    assert_eq!(state(&service).await, paused_at(Some(&sent.submission_id)));
    let conv = service.conversation(BOT).await.unwrap();
    let entries = conv.context(None).unwrap().entries;
    assert!(!entries.iter().any(|e| e.kind == "aiden.bot-memory-review"));
    assert_eq!(models.calls(), 1);
    service.shutdown().await.unwrap();
}

/// rust-only: a memory-review entry appended while paused starts nothing
#[tokio::test]
async fn a_memory_review_entry_appended_while_paused_starts_nothing() {
    let profile = tempfile::tempdir().unwrap();
    let models = Script::new(vec![slow(), say("never")]);
    let service = setup(&models).open(profile.path());

    let sent = service.send(BOT, input("hi", "desk-1")).await.unwrap();
    wait_for("turn start", async || models.calls() == 1).await;
    pause(&service).await;
    assert_eq!(state(&service).await, paused_at(Some(&sent.submission_id)));

    service.append_entry(BOT, "aiden.bot-memory-review", Some(serde_json::json!({ "added": 1 })), None).await.unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(models.calls(), 1, "appending review marker while paused must not restart the interrupted turn");
    assert_eq!(state(&service).await, paused_at(Some(&sent.submission_id)));
    let conv = service.conversation(BOT).await.unwrap();
    let entries = conv.context(None).unwrap().entries;
    assert!(entries.iter().any(|e| e.kind == "aiden.bot-memory-review"));
    service.shutdown().await.unwrap();
}

/// rust-only: a pause asks to stop only the paused Bot's legacy chats
#[tokio::test]
async fn a_pause_asks_to_stop_only_the_paused_bots_legacy_chats() {
    let profile = tempfile::tempdir().unwrap();
    let models = Script::new(vec![say("hello")]);
    let stopped: Arc<Mutex<Vec<String>>> = Arc::default();
    let work = Arc::new(LegacyWork { stopped: Arc::clone(&stopped), settles: true });
    let work_c = Arc::clone(&work);
    let mut cfg = setup(&models);
    cfg.after_paused = vec![step(false, move |bot_id| {
        let work = Arc::clone(&work_c);
        Box::pin(async move { stop_bot_legacy_chat_work(&bot_id, work.as_ref()).await })
    })];
    let service = cfg.open(profile.path());
    pause(&service).await;
    assert_eq!(*stopped.lock().unwrap(), ["bot-chat", "bot-older-chat"]);
    service.shutdown().await.unwrap();
}

struct SuggestGate {
    started: AtomicBool,
    released: Mutex<bool>,
    cv: Condvar,
}

impl SuggestGate {
    fn new() -> Arc<Self> {
        Arc::new(Self { started: AtomicBool::new(false), released: Mutex::new(false), cv: Condvar::new() })
    }
    fn start(&self) {
        self.started.store(true, Ordering::SeqCst);
    }
    fn is_started(&self) -> bool {
        self.started.load(Ordering::SeqCst)
    }
    fn wait_released(&self) {
        let mut released = self.released.lock().unwrap();
        while !*released {
            released = self.cv.wait(released).unwrap();
        }
    }
    fn release(&self) {
        *self.released.lock().unwrap() = true;
        self.cv.notify_all();
    }
}

/// ts: a connect card the Bot is suggesting as it pauses never wedges it: the pause, the next message and quit all finish
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_connect_card_the_bot_is_suggesting_as_it_pauses_never_wedges_it_the_pause_the_next_message_and_quit_all_finish()
 {
    let gate = SuggestGate::new();
    let connect_gate = Arc::clone(&gate);
    let base = suggest_connection_candidate(
        BOT,
        Arc::new(move |_plugin_id: &str| {
            connect_gate.start();
            connect_gate.wait_released();
            false
        }),
        None,
        None,
        Arc::new(|_, _| false),
    );
    let inner_bind = base.bind.clone().expect("the suggestion is bound");
    let bind_gate = Arc::clone(&gate);
    let candidate = BotToolCandidate {
        tool: base.tool.clone(),
        replay: base.replay,
        mcp: base.mcp,
        interactive: base.interactive,
        bind: Some(Arc::new(move |call: BotToolCall| {
            let gate = Arc::clone(&bind_gate);
            let signal = call.signal.clone();
            signal.add_listener(move || gate.release());
            inner_bind(call)
        })),
    };
    let suggest_call = faux_tool_use(vec![faux_call(
        "call-suggest",
        "suggest_connection",
        json!({ "pluginId": "gmail", "reason": "To read your mail." }),
    )]);
    let first: Reply = Box::new(move |_, _| {
        let message = suggest_call.clone();
        Box::pin(async move { Ok(message) })
    });
    let models = Script::new(vec![first, say("never"), say("Hello again.")]);
    let mut cfg = setup(&models);
    cfg.build_registry = Some(Arc::new(move |_| registry_with(vec![candidate.clone()])));
    cfg.hooks.suspend_timeout_ms = Some(300);
    let service = cfg.open(tempfile::tempdir().unwrap().path());
    async {
        service.send(BOT, input("check my mail", "desk-1")).await.unwrap();
        wait_for("the card suggestion to begin", async || gate.is_started()).await;
        tokio::time::timeout(Duration::from_secs(5), service.pause(BOT, BotPauseOrigin::Mac))
            .await
            .expect("the pause never finished")
            .unwrap();
        assert!(matches!(service.state(BOT).await.unwrap(), BotSessionState::Paused { .. }), "the pause completed");
        assert_eq!(models.calls(), 1, "nothing ran under the pause");
        tokio::time::timeout(Duration::from_secs(5), service.unpause(BOT))
            .await
            .expect("the unpause never finished")
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), service.send(BOT, input("hello?", "desk-2")))
            .await
            .expect("the next message never finished")
            .unwrap();
    }
    .await;
    gate.release();
    tokio::time::timeout(Duration::from_secs(5), service.shutdown()).await.expect("quit never finished").unwrap();
}

/// ts: an open chat gets a new-epoch snapshot showing the Bot paused, then the skipped-routines notice on unpause
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_open_chat_gets_a_new_epoch_snapshot_showing_the_bot_paused_then_the_skipped_routines_notice_on_unpause() {
    let profile = tempfile::tempdir().unwrap();
    let models = Script::new(vec![slow()]);
    let skipped = vec![BotSkippedRoutine { routine_id: "r1".to_owned(), name: "Daily digest".to_owned(), count: 2 }];
    let projection_slot: Arc<Mutex<Option<SessionBotLiveProjection>>> = Arc::default();
    let service_slot: Arc<OnceLock<BotSessionService>> = Arc::default();
    let skipped_hook = skipped.clone();
    let mut cfg = setup(&models);
    cfg.hooks = BotSessionServiceHooks {
        on_state_change: Some(Arc::new({
            let slot = Arc::clone(&projection_slot);
            move |bot_id, state| {
                if let Some(projection) = slot.lock().unwrap().as_ref() {
                    projection.notify_state(bot_id, BotLiveSessionState::from(state.clone()));
                }
            }
        })),
        on_unpaused: Some(Arc::new({
            let slot = Arc::clone(&service_slot);
            move |bot_id, record| {
                let slot = Arc::clone(&slot);
                let skipped = skipped_hook.clone();
                Box::pin(async move {
                    let service = slot.get().expect("the service exists").clone();
                    service
                        .append_entry(
                            &bot_id,
                            BOT_NOTICE_ENTRY_KIND,
                            Some(json!({
                                "notice": "routines_skipped",
                                "since": record.since,
                                "routines": skipped.iter().map(|routine| json!({
                                    "routineId": routine.routine_id,
                                    "name": routine.name,
                                    "count": routine.count,
                                })).collect::<Vec<_>>(),
                            })),
                            None,
                        )
                        .await
                        .map(|_| ())
                })
            }
        })),
        ..BotSessionServiceHooks::default()
    };
    let service = cfg.open(profile.path());
    service_slot.set(service.clone()).ok().unwrap();
    let svc_conv = service.clone();
    let svc_state = service.clone();
    let svc_quiet = service.clone();
    let deps = SessionLiveProjectionDeps {
        conversation: Arc::new(move |bot_id| {
            let svc = svc_conv.clone();
            Box::pin(async move {
                let conversation = svc.conversation(&bot_id).await?;
                Ok(Arc::new(conversation) as Arc<dyn LiveConversationPort>)
            })
        }),
        state: Arc::new(move |bot_id| {
            let svc = svc_state.clone();
            Box::pin(async move { svc.state(&bot_id).await.map(BotLiveSessionState::from) })
        }),
        question: None,
        handoff: None,
        access_request: None,
        plan: None,
        quiet_inputs: Arc::new(move |bot_id, ids| {
            let svc = svc_quiet.clone();
            Box::pin(async move { svc.quiet_submissions(&bot_id, &ids).await.map_err(|error| error.message) })
        }),
        approval_pending: None,
        issue_pending: None,
        now: None,
        run_starts: None,
        connect_card_status: None,
        schedule: None,
        max_pending: None,
        max_pending_bytes: None,
        coalesce_window_ms: None,
        classify_retry_ms: None,
        new_epoch: None,
        on_run_settled: None,
        on_error: None,
    };
    let projection = create_session_live_projection(deps);
    *projection_slot.lock().unwrap() = Some(projection.clone());
    let events: Arc<Mutex<Vec<SessionBotLiveEvent>>> = Arc::default();
    let view: Arc<Mutex<Option<BotLiveSnapshot>>> = Arc::default();
    let gaps = Arc::new(AtomicUsize::new(0));
    let sink = {
        let (events, view, gaps) = (Arc::clone(&events), Arc::clone(&view), Arc::clone(&gaps));
        Arc::new(move |event: SessionBotLiveEvent| {
            events.lock().unwrap().push(event.clone());
            let mut slot = view.lock().unwrap();
            if let Some(current) = slot.as_ref() {
                match apply_bot_live_event(current, &event) {
                    Some(next) => *slot = Some(next),
                    None => {
                        gaps.fetch_add(1, Ordering::SeqCst);
                    }
                }
            }
            Ok(())
        })
    };
    let subscribed = projection.subscribe(BOT, sink).await.unwrap();
    let initial_epoch = subscribed.snapshot.epoch.clone();
    *view.lock().unwrap() = Some(subscribed.snapshot.clone());
    let submission_id = streaming(&service, &models).await;
    pause(&service).await;
    let expected_paused = BotLiveSessionState::from(paused_at(Some(&submission_id)));
    wait_for("the paused state in the chat", async || {
        view.lock().unwrap().as_ref().is_some_and(|view| view.state == expected_paused)
    })
    .await;
    {
        let view = view.lock().unwrap();
        let current = view.as_ref().unwrap();
        assert_eq!(current.state, expected_paused);
        assert_ne!(current.epoch, initial_epoch, "the reopened session is a new epoch");
    }
    assert!(
        events
            .lock()
            .unwrap()
            .iter()
            .any(|event| matches!(event.body, SessionBotLiveEventBody::Snapshot { .. }) && event.epoch != initial_epoch),
        "a new-epoch snapshot reached the open chat"
    );
    assert!(service.unpause(BOT).await.unwrap());
    wait_for("the skipped-routines notice in the open chat", async || {
        view.lock().unwrap().as_ref().is_some_and(|view| {
            view.entries.iter().any(|entry| matches!(entry.as_ref(), LiveTranscriptEntry::RoutinesSkipped { .. }))
        })
    })
    .await;
    let notice = {
        let view = view.lock().unwrap();
        view.as_ref()
            .unwrap()
            .entries
            .iter()
            .find_map(|entry| match entry.as_ref() {
                LiveTranscriptEntry::RoutinesSkipped { since, routines, .. } => Some((*since, routines.clone())),
                _ => None,
            })
            .expect("the skipped routines notice")
    };
    assert_eq!(notice, (1_000, skipped));
    assert_eq!(
        view.lock().unwrap().as_ref().unwrap().state,
        BotLiveSessionState::from(BotSessionState::Interrupted { submission_id: submission_id.clone() }),
        "the notice does not start the turn"
    );
    assert_eq!(models.calls(), 1);
    assert_eq!(gaps.load(Ordering::SeqCst), 0);
    subscribed.unsubscribe();
    projection.close(None).await;
    service.shutdown().await.unwrap();
}

struct ReviewHoldGate {
    state: Mutex<(bool, bool)>,
    cv: Condvar,
}

impl ReviewHoldGate {
    fn new() -> Arc<Self> {
        Arc::new(Self { state: Mutex::new((false, false)), cv: Condvar::new() })
    }
    fn hold(&self) {
        let mut state = self.state.lock().unwrap();
        state.0 = true;
        self.cv.notify_all();
        while !state.1 {
            state = self.cv.wait(state).unwrap();
        }
    }
    fn is_held(&self) -> bool {
        self.state.lock().unwrap().0
    }
    fn release(&self) {
        self.state.lock().unwrap().1 = true;
        self.cv.notify_all();
    }
}

struct CountingReviewModel {
    calls: Arc<AtomicUsize>,
}

impl MemoryModel for CountingReviewModel {
    fn complete_simple(&self, request: ModelRequest) -> Result<MemoryMessage, BotMemoryError> {
        assert!(
            request.system_prompt.contains("long-term memory up to date"),
            "a memory review request: {}",
            request.system_prompt
        );
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(MemoryMessage::assistant_text("NOTHING", MemoryStopReason::Stop))
    }
}

struct HeldReview {
    _profile: tempfile::TempDir,
    service: BotSessionService,
    review: Arc<aiden_bots::memory::review::BotMemoryReview>,
    reviewing: tokio::task::JoinHandle<BotMemoryReviewOutcome>,
    submission_id: String,
    calls: Arc<AtomicUsize>,
    gate: Arc<ReviewHoldGate>,
}

async fn memory_review_markers(service: &BotSessionService, bot_id: &str) -> Vec<Value> {
    let entries =
        service.conversation(bot_id).await.unwrap().entries(EntryScanOrder::Ascending, 500, None).unwrap().items;
    entries
        .into_iter()
        .filter(|entry| entry.kind == BOT_MEMORY_REVIEW_ENTRY_KIND)
        .filter_map(|entry| entry.data)
        .collect()
}

async fn review_held_at_its_marker(cancel_on_pause: bool) -> HeldReview {
    let profile = tempfile::tempdir().unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let counted = |inner: Reply, calls: Arc<AtomicUsize>| -> Reply {
        Box::new(move |request, signal| {
            calls.fetch_add(1, Ordering::SeqCst);
            inner(request, signal)
        })
    };
    let mut replies: Vec<Reply> = (0..10).map(|_| counted(say("ok"), Arc::clone(&calls))).collect();
    replies.push(counted(slow(), Arc::clone(&calls)));
    let models = Script::new(replies);
    let memory_runtime = create_bot_memory_service(Arc::new(FileBotMemoryStore::new(profile.path())));
    let memory_access = BotMemoryRuntime::as_access(Arc::clone(&memory_runtime));
    let review_slot: Arc<OnceLock<Arc<aiden_bots::memory::review::BotMemoryReview>>> = Arc::default();
    let mut cfg = setup(&models);
    if cancel_on_pause {
        let slot = Arc::clone(&review_slot);
        cfg.hooks.on_paused = Some(Arc::new(move |bot_id| {
            if let Some(review) = slot.get() {
                review.cancel(bot_id);
            }
        }));
    }
    let service = cfg.open(profile.path());
    let conversation = service.conversation(BOT).await.unwrap();
    let memory_conversation: Arc<dyn MemoryConversation> = Arc::new(DurableMemoryConversation(conversation));
    let gate = ReviewHoldGate::new();
    let conversation_calls = Arc::new(AtomicUsize::new(0));
    let conversation_dep = {
        let (gate, calls, memory_conversation) =
            (Arc::clone(&gate), Arc::clone(&conversation_calls), Arc::clone(&memory_conversation));
        Arc::new(move |_bot_id: &str| -> Result<Arc<dyn MemoryConversation>, BotMemoryError> {
            let call = calls.fetch_add(1, Ordering::SeqCst);
            if call >= 1 {
                gate.hold();
            }
            Ok(Arc::clone(&memory_conversation))
        })
    };
    let idle_service = service.clone();
    let idle_handle = tokio::runtime::Handle::current();
    let is_idle = Arc::new(move |bot_id: &str| {
        idle_handle.block_on(async { matches!(idle_service.state(bot_id).await, Ok(BotSessionState::Idle)) })
    });
    let authority = MemoryAuthority::new();
    let model_calls = Arc::clone(&calls);
    let admit = Arc::new(move |_bot_id: &str| {
        Ok(BotMemoryAdmission::Admitted {
            model: MemoryReviewModel::new(Arc::new(CountingReviewModel { calls: Arc::clone(&model_calls) })),
            lease: authority.lease(),
        })
    });
    let review = create_bot_memory_review(aiden_bots::memory::review::BotMemoryReviewDeps::new(
        memory_access,
        conversation_dep,
        is_idle,
        admit,
    ));
    review_slot.set(Arc::clone(&review)).ok().unwrap();
    for index in 1..=10 {
        let sent =
            service.send(BOT, input(&format!("Person message {index}"), &format!("desk-{index}"))).await.unwrap();
        assert_eq!(reply(&service, BOT, &sent.submission_id).await, completed("ok"));
    }
    let reviewing = {
        let review = Arc::clone(&review);
        tokio::task::spawn_blocking(move || review.run_now(BOT))
    };
    wait_for("the review to hold at its marker", async || gate.is_held()).await;
    let sent = service.send(BOT, input("write a lot", "desk-long")).await.unwrap();
    wait_for("the long reply to start after the review's request", async || {
        matches!(service.state(BOT).await.unwrap(), BotSessionState::Running { .. })
            && calls.load(Ordering::SeqCst) == 12
    })
    .await;
    HeldReview { _profile: profile, service, review, reviewing, submission_id: sent.submission_id, calls, gate }
}

/// ts: a memory review cancelled by the pause writes no marker and never restarts the interrupted turn
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_memory_review_cancelled_by_the_pause_writes_no_marker_and_never_restarts_the_interrupted_turn() {
    let held = review_held_at_its_marker(true).await;
    assert_eq!(pause(&held.service).await, paused_at(Some(&held.submission_id)));
    held.gate.release();
    let outcome = held.reviewing.await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(held.calls.load(Ordering::SeqCst), 12, "the paused turn makes no further provider request");
    assert_eq!(state(&held.service).await, paused_at(Some(&held.submission_id)));
    assert_eq!(outcome, BotMemoryReviewOutcome::Aborted, "the cancelled review stops before its marker");
    assert_eq!(memory_review_markers(&held.service, BOT).await, Vec::<Value>::new());
    held.gate.release();
    held.review.shutdown();
    held.service.shutdown().await.unwrap();
}

/// ts: a review marker that lands while the Bot is paused is appended without starting its interrupted turn
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_review_marker_that_lands_while_the_bot_is_paused_is_appended_without_starting_its_interrupted_turn() {
    // Nothing cancels this review, so it reaches its marker after the pause.
    let held = review_held_at_its_marker(false).await;
    assert_eq!(pause(&held.service).await, paused_at(Some(&held.submission_id)));
    held.gate.release();
    assert_eq!(held.reviewing.await.unwrap(), BotMemoryReviewOutcome::Reviewed { added: 0, targets: Vec::new() });
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(held.calls.load(Ordering::SeqCst), 12, "the marker starts nothing");
    assert_eq!(state(&held.service).await, paused_at(Some(&held.submission_id)));
    assert_eq!(
        memory_review_markers(&held.service, BOT).await,
        vec![json!({ "source": "review", "added": 0, "targets": [] })]
    );
    held.gate.release();
    held.review.shutdown();
    held.service.shutdown().await.unwrap();
}

struct LegacyRun {
    stream: LegacyChatStream,
    stop: Arc<AtomicBool>,
    effects: Arc<AtomicUsize>,
    task: tokio::task::JoinHandle<()>,
}

impl LegacyRun {
    fn start(host: &LegacyChatWorkHost, stream_id: &str, chat_id: &str) -> Self {
        let stream = host.start_stream(stream_id, chat_id);
        let stop = Arc::new(AtomicBool::new(false));
        let effects = Arc::new(AtomicUsize::new(0));
        {
            let stop = Arc::clone(&stop);
            stream.on_cancel(Arc::new(move || stop.store(true, Ordering::SeqCst)));
        }
        let task_stream = stream.clone();
        let task_stop = Arc::clone(&stop);
        let task_effects = Arc::clone(&effects);
        let task = tokio::spawn(async move {
            loop {
                if task_stop.load(Ordering::SeqCst) {
                    break;
                }
                task_effects.fetch_add(1, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            // Its tools take a moment to unwind before the run settles.
            tokio::time::sleep(Duration::from_millis(50)).await;
            task_stream.settle();
        });
        Self { stream, stop, effects, task }
    }

    fn effects(&self) -> usize {
        self.effects.load(Ordering::SeqCst)
    }

    fn end(self) {
        self.stop.store(true, Ordering::SeqCst);
        self.stream.settle();
        self.task.abort();
    }
}

struct HostLegacyWork {
    host: LegacyChatWorkHost,
}

impl BotLegacyChatWork for HostLegacyWork {
    fn chat_ids(&self, bot_id: &str) -> BoxFuture<Result<Vec<String>, String>> {
        let chats = if bot_id == BOT { vec!["bot-chat".to_owned(), "bot-older-chat".to_owned()] } else { Vec::new() };
        Box::pin(async move { Ok(chats) })
    }

    fn stop_chat(&self, chat_id: &str) -> BoxFuture<Result<bool, String>> {
        let host = self.host.clone();
        let chat_id = chat_id.to_owned();
        Box::pin(async move { host.stop_chat_work(&chat_id).await })
    }
}

fn child_scope(generation_id: &str, chat_id: &str) -> ChildScope {
    ChildScope {
        generation_id: generation_id.to_owned(),
        chat_id: chat_id.to_owned(),
        workspace_id: "workspace-1".to_owned(),
        execution: SubagentExecutionModeV2::Foreground,
    }
}

/// ts: pausing stops the Bot's legacy chat streams and tools and waits for them, leaving other chats running
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pausing_stops_the_bots_legacy_chat_streams_and_tools_and_waits_for_them_leaving_other_chats_running() {
    let profile = tempfile::tempdir().unwrap();
    let models = Script::new(Vec::new());
    let subagents = Arc::new(SubagentRuntimeRegistry::new(None));
    let subagent = |chat_id: &str| {
        let subagents = Arc::clone(&subagents);
        let chat_id = chat_id.to_owned();
        async move { subagents.create(format!("child-{chat_id}"), child_scope("stream", &chat_id), None).await.unwrap() }
    };
    let bot_child = subagent("bot-chat").await;
    let older_bot_child = subagent("bot-older-chat").await;
    let other_bot_child = subagent("other-bot-chat").await;
    let workspace_child = subagent("workspace-chat").await;
    let host = LegacyChatWorkHost::new(Arc::clone(&subagents), Duration::from_secs(5));
    let work = Arc::new(HostLegacyWork { host: host.clone() });
    let work_c = Arc::clone(&work);
    let mut cfg = setup(&models);
    cfg.after_paused = vec![step(false, move |bot_id| {
        let work = Arc::clone(&work_c);
        Box::pin(async move { stop_bot_legacy_chat_work(&bot_id, work.as_ref()).await })
    })];
    let service = cfg.open(profile.path());
    let paired = LegacyRun::start(&host, "stream-paired", "bot-chat");
    let other_bot = LegacyRun::start(&host, "stream-other-bot", "other-bot-chat");
    let workspace = LegacyRun::start(&host, "stream-workspace", "workspace-chat");
    wait_for("the legacy streams to run", async || {
        paired.effects() > 2 && other_bot.effects() > 2 && workspace.effects() > 2
    })
    .await;

    let paused = pause(&service).await;
    assert_eq!(paused, paused_at(None));
    assert!(paired.stream.is_settled(), "the pause returns once the Bot's legacy run has settled");
    assert_eq!(
        paired.stream.cancellation_origin(),
        Some(GenerationCancellationOrigin::UserStop),
        "it ends as a Stop, and the chat is kept"
    );
    assert_eq!(serde_json::to_value(paired.stream.cancellation_origin().unwrap()).unwrap(), json!("user_stop"));
    assert!(bot_child.is_cancelled(), "the paused Bot's chat loses its subagents");
    assert!(older_bot_child.is_cancelled(), "so does its older chat without a live stream");
    assert!(!other_bot_child.is_cancelled(), "another Bot's chat keeps its subagents");
    assert!(!workspace_child.is_cancelled(), "a workspace chat keeps its subagents");

    let (paired_at, other_at, workspace_at) = (paired.effects(), other_bot.effects(), workspace.effects());
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(paired.effects(), paired_at, "nothing more happens for the paused Bot");
    assert!(other_bot.effects() > other_at, "another Bot keeps running");
    assert!(workspace.effects() > workspace_at, "a workspace chat keeps running");
    assert_eq!(other_bot.stream.cancellation_origin(), None);
    assert_eq!(workspace.stream.cancellation_origin(), None);
    assert_eq!(state(&service).await, paused_at(None));

    paired.end();
    other_bot.end();
    workspace.end();
    service.shutdown().await.unwrap();
}
