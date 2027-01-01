//! port-of: main/services/bot-runtime/bot-session-service.test.ts
//!
//! A routine runs in a conversation of its own (#1204, main/services/bot-runtime/bot-session-service.ts and
//! harness-host.ts of v0.75.0).

use std::path::{Path, PathBuf};

use aiden_bot_runtime::bot_linked_work::LinkedWorkEvidenceKind;
use aiden_bot_runtime::bot_session_service::{BotActiveRoutine, BotStopOutcome, SEND_STOPPED};
use aiden_bot_runtime::harness_host::{
    BOT_ROUTINES_DIR, BotHarnessHost, BotHarnessHostCreateResult, BotHarnessHostOptions, create_bot_harness_host,
};
use aiden_bots::open_work::stop::{BotLinkedInput, BotLinkedWorkInspection, BotLinkedWorkStopOutcome};
use pretty_assertions::assert_eq;
use rusqlite::Connection;

use super::*;

const BOT: &str = "bot:a";
const ELECTRON_SESSION: &str = include_str!("../../fixtures/electron-session-pi110.sql");

fn bot_dir(profile: &Path, bot_id: &str) -> PathBuf {
    profile.join("bots").join(bot_directory_name(bot_id).unwrap())
}

fn routine_dir(profile: &Path, bot_id: &str, routine_id: &str) -> PathBuf {
    bot_dir(profile, bot_id).join(BOT_ROUTINES_DIR).join(bot_directory_name(routine_id).unwrap())
}

fn routine_input(routine_id: &str, text: &str, request_id: &str) -> BotSendInput {
    BotSendInput { routine_id: Some(routine_id.to_owned()), ..input(text, request_id) }
}

async fn reply_in(service: &BotSessionService, slot: &SessionSlot, submission_id: &str) -> BotReplyOutcome {
    let waiting = service.reply_outcome_in(slot, submission_id, BotSignal::new());
    tokio::time::timeout(Duration::from_secs(20), waiting).await.expect("the reply settles").unwrap()
}

/// Everything saved in one conversation, as text.
async fn saved(service: &BotSessionService, slot: &SessionSlot) -> String {
    format!("{:?}", service.conversation_in(slot).await.unwrap().all_entries().unwrap())
}

fn host_at(profile: &Path, idle_close_ms: Option<u64>) -> Option<BotHarnessHost> {
    let made = create_bot_harness_host(BotHarnessHostOptions {
        profile_dir: profile.to_path_buf(),
        build_registry: Arc::new(|_| DurableRegistry::new()),
        models: Arc::new(|_| Script::new(Vec::new()) as Arc<dyn DurableModelProvider>),
        idle_close_ms,
        max_retries: None,
        now: None,
        on_report: None,
    });
    match made.unwrap() {
        BotHarnessHostCreateResult::Host(host) => Some(host),
        BotHarnessHostCreateResult::Unavailable { .. } => None,
    }
}

/// rust-only: v0.75.0 "openRoutine isolates each routine's SQLite database, closes idle routines, and cleans up on destroy"
#[tokio::test]
async fn every_routine_has_its_own_file_that_closes_when_idle_and_goes_with_the_routine() {
    let profile = tempfile::tempdir().unwrap();
    let host = host_at(profile.path(), Some(60)).unwrap();
    let (main, one, two) = (
        SessionSlot::main("bot:iso"),
        SessionSlot::of("bot:iso", Some("routine-1")),
        SessionSlot::of("bot:iso", Some("routine-2")),
    );
    for slot in [&main, &one, &two] {
        host.open_slot(slot).await.unwrap();
    }
    let main_file = bot_dir(profile.path(), "bot:iso").join(BOT_SESSION_FILE);
    let one_file = routine_dir(profile.path(), "bot:iso", "routine-1").join(BOT_SESSION_FILE);
    let two_file = routine_dir(profile.path(), "bot:iso", "routine-2").join(BOT_SESSION_FILE);
    assert!(main_file.exists() && one_file.exists() && two_file.exists());
    let mut open = host.open_routines("bot:iso");
    open.sort_by_key(|slot| slot.run_key());
    assert_eq!(open, [one.clone(), two.clone()]);
    // One lock covers the whole profile, so no other Aiden writes to a routine's file meanwhile.
    assert!(host_at(profile.path(), None).is_none());

    wait_for("the idle routines to close", async || !host.is_slot_open(&one) && !host.is_slot_open(&two)).await;
    host.destroy_routine(&one).await.unwrap();
    assert!(!one_file.parent().unwrap().exists());
    assert!(two_file.exists() && main_file.exists());
    host.destroy("bot:iso").await.unwrap();
    assert!(!main_file.exists() && !two_file.exists());
    host.shutdown().await.unwrap();
}

/// ts: isolated routine runs concurrently with main chat, keeps [SILENT] out of main, and supports stopRoutine and pause
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_routine_runs_beside_the_chat_and_stays_out_of_it() {
    let profile = tempfile::tempdir().unwrap();
    let gate = Arc::new(Semaphore::new(0));
    let routine_hold = CountingTool::new("routine_hold", ToolReplay::Unsafe, ToolRun::Held(Arc::clone(&gate)));
    let hold = CountingTool::new("hold", ToolReplay::Unsafe, ToolRun::UntilAborted);
    let faux = Script::new(vec![
        call_tool("routine_hold", "hold"),
        say("Main reply while routine is running"),
        say("[SILENT]"),
        call_tool("hold", "hold"),
    ]);
    let updates: Arc<Mutex<Vec<Vec<BotActiveRoutine>>>> = Arc::default();
    let told = Arc::clone(&updates);
    let service = Setup::new(&faux)
        .tools(vec![routine_hold.tool.clone(), hold.tool.clone()])
        .hooks(|hooks| {
            hooks.on_active_routines = Some(Arc::new(move |_, active| told.lock().unwrap().push(active.to_vec())));
        })
        .open(profile.path());
    let (one, two) = (SessionSlot::of(BOT, Some("r-1")), SessionSlot::of(BOT, Some("r-2")));
    let mut check = routine_input("r-1", "Check inbox.", "routine:r-1:100");
    check.routine_label = Some("Inbox check".to_owned());
    let first = service.send(BOT, check).await.unwrap();
    wait_for("the routine's tool", async || routine_hold.executions().len() == 1).await;
    let active = updates.lock().unwrap().last().cloned().unwrap();
    assert_eq!(
        active.iter().map(|run| (run.routine_id.as_str(), run.name.as_str())).collect::<Vec<_>>(),
        [("r-1", "Inbox check")]
    );

    // The chat does not wait for the routine.
    let chat = service.send(BOT, input("Hi main!", "desk-1")).await.unwrap();
    assert_eq!(reply(&service, BOT, &chat.submission_id).await, completed("Main reply while routine is running"));

    gate.add_permits(1);
    assert_eq!(reply_in(&service, &one, &first.submission_id).await, completed("[SILENT]"));
    service.mark_silent_in(&one, &first.submission_id).await.unwrap();
    wait_for("no routine to be active", async || updates.lock().unwrap().last().unwrap().is_empty()).await;
    let chat_entries = saved(&service, &SessionSlot::main(BOT)).await;
    assert!(!chat_entries.contains("Check inbox.") && !chat_entries.contains("[SILENT]"), "{chat_entries}");
    let known = async |slot: &SessionSlot| service.submission_for_request_in(slot, "routine:r-1:100").await.unwrap();
    assert_eq!(known(&one).await, Some(first.submission_id.clone()));
    assert_eq!(known(&SessionSlot::main(BOT)).await, None);

    // Stop of one routine.
    let second = service.send(BOT, routine_input("r-2", "Long routine.", "routine:r-2:200")).await.unwrap();
    wait_for("the second routine", async || hold.executions().len() == 1).await;
    assert_eq!(service.stop_routine_turn(&two, &second.submission_id).await.unwrap(), BotStopOutcome::Stopped);
    let ended = reply_in(&service, &two, &second.submission_id).await;
    assert!(matches!(ended, BotReplyOutcome::Interrupted { settled: true }), "{ended:?}");
    assert_eq!(service.routine_state_in(&two).await.unwrap(), BotSessionState::Idle);

    service.pause(BOT, BotPauseOrigin::Mac).await.unwrap();
    let refused = service.try_send(BOT, routine_input("r-1", "Blocked routine", "routine:r-1:300")).await.unwrap_err();
    assert_eq!(refused.reason, Some(BotSessionErrorReason::PausedByPerson));
    service.unpause(BOT).await.unwrap();

    service.destroy_routine(&one).await.unwrap();
    assert!(!routine_dir(profile.path(), BOT, "r-1").exists());
    assert_eq!(known(&one).await, None);
    assert_eq!(saved(&service, &SessionSlot::main(BOT)).await, chat_entries);
    service.shutdown().await.unwrap();
}

/// rust-only: Stop beside the chat (`stopRoutine`, `bots:routines:stop`): it ends the one routine it names, and
/// takes one that no longer runs off the list
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_persons_stop_ends_one_routine_and_not_the_other() {
    let profile = tempfile::tempdir().unwrap();
    let hold = CountingTool::new("hold", ToolReplay::Unsafe, ToolRun::UntilAborted);
    let faux = Script::new(vec![call_tool("hold", "hold"), call_tool("hold", "hold")]);
    let updates: Arc<Mutex<Vec<Vec<String>>>> = Arc::default();
    let told = Arc::clone(&updates);
    let service = Setup::new(&faux)
        .tools(vec![hold.tool.clone()])
        .hooks(|hooks| {
            hooks.on_active_routines = Some(Arc::new(move |_, active| {
                told.lock().unwrap().push(active.iter().map(|run| run.routine_id.clone()).collect());
            }));
        })
        .open(profile.path());
    let first = service.send(BOT, routine_input("r-1", "Long routine.", "routine:r-1:1")).await.unwrap();
    wait_for("the first routine", async || hold.executions().len() == 1).await;
    service.send(BOT, routine_input("r-2", "Another one.", "routine:r-2:1")).await.unwrap();
    wait_for("the second routine", async || hold.executions().len() == 2).await;

    assert_eq!(service.stop_routine(BOT, "r-1").await.unwrap(), BotSessionState::Idle);
    let ended = reply_in(&service, &SessionSlot::of(BOT, Some("r-1")), &first.submission_id).await;
    assert!(matches!(ended, BotReplyOutcome::Interrupted { settled: true }), "{ended:?}");
    assert_eq!(updates.lock().unwrap().last().unwrap(), &["r-2"]);

    // One that does not run, or never did, is no error, and no folder is made for it.
    assert_eq!(service.stop_routine(BOT, "r-1").await.unwrap(), BotSessionState::Idle);
    assert_eq!(service.stop_routine(BOT, "r-9").await.unwrap(), BotSessionState::Idle);
    assert!(!routine_dir(profile.path(), BOT, "r-9").exists());
    assert_eq!(updates.lock().unwrap().last().unwrap(), &["r-2"]);
    service.stop_routine(BOT, "r-2").await.unwrap();
    assert!(updates.lock().unwrap().last().unwrap().is_empty());
    service.shutdown().await.unwrap();
}

/// rust-only: a run that is stopped before its model is asked reports what stopped it. Main leaves it
/// interrupted, and its card says why (`executionBlocked`, bot-session-main.ts).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_blocked_routine_reports_what_stopped_it() {
    let profile = tempfile::tempdir().unwrap();
    let hold = CountingTool::new("hold", ToolReplay::Unsafe, ToolRun::UntilAborted);
    let faux = Script::new(vec![call_tool("hold", "hold")]);
    let service = Setup::new(&faux).tools(vec![hold.tool.clone()]).open(profile.path());
    let slot = SessionSlot::of(BOT, Some("r-1"));
    let run = service.send(BOT, routine_input("r-1", "Read the notes.", "routine:r-1:1")).await.unwrap();
    wait_for("the run", async || hold.executions().len() == 1).await;
    service.suspend_for_execution(&slot, "This Bot's access changed.").await.unwrap();
    let BotReplyOutcome::Failed { detail, .. } = reply_in(&service, &slot, &run.submission_id).await else {
        panic!("a blocked run failed");
    };
    assert_eq!(detail.as_deref(), Some("This Bot's access changed."));
    service.shutdown().await.unwrap();
}

/// rust-only: a run for one routine never goes into another's conversation
/// (`The routine harness target does not match origin.`, bot-session-service.ts)
#[tokio::test]
async fn a_run_is_refused_when_its_origin_names_another_routine() {
    let profile = tempfile::tempdir().unwrap();
    let faux = Script::new(vec![say("Nobody asked.")]);
    let service = Setup::new(&faux).open(profile.path());
    let mut wrong = routine_input("r-1", "Check inbox.", "routine:r-2:1");
    wrong.routine_origin = Some(issue_bot_routine_input_origin(BotRoutineInputOrigin {
        version: 1,
        bot_id: BOT.to_owned(),
        routine_id: "r-2".to_owned(),
        run_id: "routine:r-2:1".to_owned(),
        kind: "scheduled".to_owned(),
        model_authored_prompt: false,
    }));
    let refused = service.try_send(BOT, wrong).await.unwrap_err();
    assert_eq!(refused.message, "The routine harness target does not match origin.");
    assert_eq!(refused.reason, Some(BotSessionErrorReason::AccessChanged));
    assert_eq!(faux.calls(), 0);
    assert!(!routine_dir(profile.path(), BOT, "r-1").exists());
    service.shutdown().await.unwrap();
}

/// rust-only: open work a routine filed is about the routine's run. Every conversation counts its own
/// inputs, and main looks the number up in the chat (bot-open-work/service-main.ts:23-34 of v0.75.0), where
/// it is another message: Stop ended the person's turn, and the evidence was the person's.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn work_of_a_routine_is_never_taken_for_the_chats_message_with_the_same_number() {
    let profile = tempfile::tempdir().unwrap();
    let hold = CountingTool::new("hold", ToolReplay::Unsafe, ToolRun::UntilAborted);
    let routine_hold = CountingTool::new("routine_hold", ToolReplay::Unsafe, ToolRun::UntilAborted);
    let faux = Script::new(vec![
        call_tool("hold", "hold"),
        call_tool("routine_hold", "hold"),
        say("Two builds failed."),
        say("Hello again."),
        say("The old run is done."),
    ]);
    let service = Setup::new(&faux).tools(vec![hold.tool.clone(), routine_hold.tool.clone()]).open(profile.path());
    let evidence = async |submission_id: &str, request_id: Option<&str>, kind: LinkedWorkEvidenceKind| {
        let input = BotLinkedInput { submission_id, request_id };
        service.read_linked_work_evidence(BOT, input, kind).await.unwrap().map(|found| found.text)
    };
    let (source, result) = (LinkedWorkEvidenceKind::Source, LinkedWorkEvidenceKind::Result);

    let chat = service.send(BOT, input("Hi main!", "desk-1")).await.unwrap().submission_id;
    wait_for("the chat's tool", async || hold.executions().len() == 1).await;
    let run = service.send(BOT, routine_input("r-1", "Check the builds.", "routine:r-1:1")).await.unwrap();
    let run = run.submission_id;
    wait_for("the routine's tool", async || routine_hold.executions().len() == 1).await;
    assert_eq!(run, chat, "both are the first of their conversation");

    let first = BotLinkedInput { submission_id: &run, request_id: Some("routine:r-1:1") };
    assert!(matches!(
        service.inspect_linked_work(BOT, first).await.unwrap(),
        BotLinkedWorkInspection::Running { input_submission_ids, .. } if input_submission_ids == [run.clone()]
    ));
    assert_eq!(evidence(&run, Some("routine:r-1:1"), source).await.as_deref(), Some("Check the builds."));
    assert_eq!(evidence(&chat, None, source).await.as_deref(), Some("Hi main!"));

    // Stop ends the routine's run and leaves the person's turn alone.
    assert_eq!(service.stop_linked_work(BOT, first).await.unwrap(), BotLinkedWorkStopOutcome::Stopped);
    assert_eq!(
        service.inspect_linked_work(BOT, first).await.unwrap(),
        BotLinkedWorkInspection::Terminal { result_entry_id: None, stopped: true }
    );
    assert_eq!(service.state(BOT).await.unwrap(), BotSessionState::Running { submission_id: chat.clone() });
    service.stop(BOT).await.unwrap();

    // The answer behind the work is the routine's.
    let (one, main) = (SessionSlot::of(BOT, Some("r-1")), SessionSlot::main(BOT));
    let run = service.send(BOT, routine_input("r-1", "Check the builds.", "routine:r-1:2")).await.unwrap();
    assert_eq!(reply_in(&service, &one, &run.submission_id).await, completed("Two builds failed."));
    let chat = service.send(BOT, input("Hi again!", "desk-2")).await.unwrap();
    assert_eq!(reply(&service, BOT, &chat.submission_id).await, completed("Hello again."));
    assert_eq!(run.submission_id, chat.submission_id);
    let answer = evidence(&run.submission_id, Some("routine:r-1:2"), result).await;
    assert_eq!(answer.as_deref(), Some("Two builds failed."));

    // A run an older version left in the chat is found there, and makes no conversation for the question.
    let old = service.send(BOT, input("Check the mail.", "routine:r-old:1")).await.unwrap();
    assert_eq!(reply_in(&service, &main, &old.submission_id).await, completed("The old run is done."));
    let answer = evidence(&old.submission_id, Some("routine:r-old:1"), result).await;
    assert_eq!(answer.as_deref(), Some("The old run is done."));
    assert!(!routine_dir(profile.path(), BOT, "r-old").exists());

    // A deleted routine's work is gone: not another message, and no new conversation.
    service.destroy_routine(&one).await.unwrap();
    let gone = BotLinkedInput { submission_id: &run.submission_id, request_id: Some("routine:r-1:2") };
    assert_eq!(service.inspect_linked_work(BOT, gone).await.unwrap(), BotLinkedWorkInspection::Missing);
    assert_eq!(service.stop_linked_work(BOT, gone).await.unwrap(), BotLinkedWorkStopOutcome::NotRunning);
    assert_eq!(evidence(&run.submission_id, Some("routine:r-1:2"), source).await, None);
    assert!(!routine_dir(profile.path(), BOT, "r-1").exists());
    service.shutdown().await.unwrap();
}

/// Pausing the Bot stops its routines with its chat, and nothing waits for Resume in one.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_pause_ends_the_routines_that_run() {
    let profile = tempfile::tempdir().unwrap();
    let hold = CountingTool::new("hold", ToolReplay::Unsafe, ToolRun::UntilAborted);
    let faux = Script::new(vec![call_tool("hold", "hold"), say("Ran again.")]);
    let service = Setup::new(&faux).tools(vec![hold.tool.clone()]).open(profile.path());
    let routines = Routines::new(&service, BotRoutineSessionHooks::default());
    let task = routines.task("Mail", "Check the mail.");
    let slot = SessionSlot::of(BOT, Some(&task.id));
    let (paused, _) =
        tokio::join!(routines.run(&task, None, ScheduledRunTrigger::Manual { key: "one".to_owned() }), async {
            wait_for("the routine's tool", async || hold.executions().len() == 1).await;
            service.pause(BOT, BotPauseOrigin::Mac).await.unwrap();
        });
    assert_eq!(paused.result, "skipped");
    service.unpause(BOT).await.unwrap();
    assert_eq!(service.routine_state_in(&slot).await.unwrap(), BotSessionState::Idle);
    let again = routines.run(&task, None, ScheduledRunTrigger::Manual { key: "two".to_owned() }).await;
    assert_eq!((again.result.as_str(), again.output.as_str()), ("success", "Ran again."));
    service.shutdown().await.unwrap();
}

/// A routine's message that is about to be handed over as the person pauses its Bot starts no run
/// beside the pause.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_routine_message_on_its_way_never_runs_beside_a_pause() {
    let profile = tempfile::tempdir().unwrap();
    let hold = CountingTool::new("hold", ToolReplay::Unsafe, ToolRun::UntilAborted);
    let faux = Script::new(vec![say("No mail."), call_tool("hold", "hold")]);
    // The last step before the message is handed over. It keeps its thread, so a stop that comes
    // meanwhile finds the message past every wait it could end.
    let (reached, at_the_end) = std::sync::mpsc::channel::<()>();
    let (go_on, may_go_on) = std::sync::mpsc::channel::<()>();
    let gate = Arc::new(Mutex::new((false, may_go_on)));
    let mut setup = Setup::new(&faux).tools(vec![hold.tool.clone()]);
    setup.hooks.prepare_tools = Some({
        let gate = Arc::clone(&gate);
        Arc::new(move |_, _| {
            let (gate, reached) = (Arc::clone(&gate), reached.clone());
            Box::pin(async move {
                let gate = gate.lock().unwrap();
                if gate.0 {
                    reached.send(()).unwrap();
                    gate.1.recv().unwrap();
                }
                Ok(())
            })
        })
    });
    let service = setup.open(profile.path());
    let slot = SessionSlot::of(BOT, Some("r-1"));
    let first = service.send(BOT, routine_input("r-1", "Check the mail.", "routine:r-1:1")).await.unwrap();
    assert_eq!(reply_in(&service, &slot, &first.submission_id).await, completed("No mail."));

    gate.lock().unwrap().0 = true;
    let sending = tokio::spawn({
        let service = service.clone();
        async move { service.send(BOT, routine_input("r-1", "Check the mail.", "routine:r-1:2")).await }
    });
    tokio::task::spawn_blocking(move || at_the_end.recv_timeout(Duration::from_secs(10))).await.unwrap().unwrap();
    let pausing = tokio::spawn({
        let service = service.clone();
        async move { service.pause(BOT, BotPauseOrigin::Mac).await }
    });
    // The pause is recorded, and has looked for what runs unless it waits for the message.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(service.pause_store().get(BOT).unwrap().is_some());
    go_on.send(()).unwrap();
    let sent = sending.await.unwrap();
    pausing.await.unwrap().unwrap();
    assert_eq!(sent.unwrap_err(), SEND_STOPPED);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(hold.executions(), Vec::<String>::new());
    service.shutdown().await.unwrap();
}

/// What a process that is killed now leaves of the Bots' conversations.
fn killed_now(profile: &Path) -> tempfile::TempDir {
    fn copy(from: &Path, to: &Path) {
        for entry in std::fs::read_dir(from).unwrap() {
            let (path, name) = (entry.as_ref().unwrap().path(), entry.unwrap().file_name().into_string().unwrap());
            if path.is_dir() {
                copy(&path, &to.join(&name));
            } else if name.starts_with(BOT_SESSION_FILE) && !name.ends_with("-shm") {
                std::fs::create_dir_all(to).unwrap();
                std::fs::copy(&path, to.join(&name)).unwrap();
            }
        }
    }
    let copied = tempfile::tempdir().unwrap();
    copy(&profile.join("bots"), &copied.path().join("bots"));
    copied
}

/// rust-only: Electron leaves a routine that quitting cut off interrupted for good and skips every later run
/// (`bot_paused`, bot-session-service.ts:1290). Here the start ends it: the run counts once, and the next one works.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_routine_that_a_restart_cut_off_is_over_and_the_next_run_works() {
    for killed in [true, false] {
        let first = tempfile::tempdir().unwrap();
        let hold = CountingTool::new("hold", ToolReplay::Unsafe, ToolRun::UntilAborted);
        let faux = Script::new(vec![say("Hello."), call_tool("hold", "mail")]);
        let service = Setup::new(&faux).tools(vec![hold.tool.clone()]).open(first.path());
        let chat = service.send(BOT, input("Hi.", "desk-1")).await.unwrap();
        assert_eq!(reply(&service, BOT, &chat.submission_id).await, completed("Hello."));
        let routines = Routines::new(&service, BotRoutineSessionHooks::default());
        let task = routines.task("Mail", "Check the mail.");
        let (slot, request) = (SessionSlot::of(BOT, Some(&task.id)), format!("routine:{}:42", task.id));
        let sent = service.send(BOT, routine_input(&task.id, "Check the mail.", &request)).await.unwrap();
        wait_for("the routine's tool", async || hold.executions().len() == 1).await;
        let copied = killed.then(|| killed_now(first.path()));
        service.shutdown().await.unwrap();
        let profile = copied.as_ref().map_or(first.path(), |copied| copied.path());

        let faux = Script::new(vec![say("Checked."), say("Still here.")]);
        let hold = CountingTool::new("hold", ToolReplay::Unsafe, ToolRun::UntilAborted);
        let service = Setup::new(&faux).tools(vec![hold.tool.clone()]).open(profile);
        service.initialize().await.unwrap();
        assert_eq!(service.routine_state_in(&slot).await.unwrap(), BotSessionState::Idle, "killed: {killed}");
        assert_eq!(service.state(BOT).await.unwrap(), BotSessionState::Idle);
        let ended = reply_in(&service, &slot, &sent.submission_id).await;
        assert!(matches!(ended, BotReplyOutcome::Failed { .. }), "{ended:?}");

        let routines =
            Routines { store: routines.store.clone(), ..Routines::new(&service, BotRoutineSessionHooks::default()) };
        let recovered = routines.run(&task, Some(&request), automatic()).await;
        assert_eq!(
            (recovered.result.as_str(), recovered.failure.unwrap().code.as_str()),
            ("error", "retry_effect_unknown")
        );
        assert_eq!((faux.calls(), hold.executions().len()), (0, 0), "nothing it did is done twice");

        let next = routines.run(&task, None, ScheduledRunTrigger::Manual { key: "next".to_owned() }).await;
        assert_eq!((next.result.as_str(), next.output.as_str()), ("success", "Checked."));
        let chat = service.send(BOT, input("Still there?", "desk-2")).await.unwrap();
        assert_eq!(reply(&service, BOT, &chat.submission_id).await, completed("Still here."));
        service.shutdown().await.unwrap();
    }
}

fn left_by_electron(path: &Path, prefix: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let conn = Connection::open(path).unwrap();
    conn.execute_batch(&format!("PRAGMA journal_mode = WAL; {}", ELECTRON_SESSION.replace("desk-", prefix))).unwrap();
}

fn rows(path: &Path, sql: &str) -> Vec<Value> {
    let conn = Connection::open(path).unwrap();
    let mut select = conn.prepare(sql).unwrap();
    let rows = select.query_map([], |row| row.get::<_, String>(0)).unwrap();
    rows.map(|row| serde_json::from_str(&row.unwrap()).unwrap()).collect()
}

/// rust-only: a routine Electron v0.75.0 ran goes on in its file, and the person's conversation gets the
/// report in the form Electron reads (`routine_report`, live-projection.ts)
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_routine_goes_on_in_the_file_electron_left_and_reports_as_electron_does() {
    let profile = tempfile::tempdir().unwrap();
    let long = format!("  {}  ", "report ".repeat(400));
    let faux = Script::new(vec![say(&long)]);
    let service = Setup::new(&faux).open(profile.path());
    let routines = Routines::new(&service, BotRoutineSessionHooks::default());
    let task = routines.task("Mail", "Check the mail.");
    let slot = SessionSlot::of(BOT, Some(&task.id));
    let (file, chat) = (
        routine_dir(profile.path(), BOT, &task.id).join(BOT_SESSION_FILE),
        bot_dir(profile.path(), BOT).join(BOT_SESSION_FILE),
    );
    left_by_electron(&file, &format!("routine:{}:", task.id));
    left_by_electron(&chat, "desk-");
    let conn = Connection::open(&chat).unwrap();
    let schema = "SELECT version FROM durable_schema";
    let version: i64 = conn.query_row(schema, [], |row| row.get(0)).unwrap();
    drop(conn);

    let run = routines.run(&task, None, automatic()).await;
    assert_eq!(run.result, "success");
    let asked = format!("{:?}", faux.requests.lock().unwrap()[0].messages);
    assert!(asked.contains("hi there") && asked.contains("Check the mail."), "it knows its earlier runs: {asked}");
    let request = format!("routine:{}:42", task.id);
    assert!(service.submission_for_request_in(&slot, &request).await.unwrap().is_some());
    // The app closed before the run was recorded: it is looked up, and reported no second time.
    let started_again = Routines::new(&service, BotRoutineSessionHooks::default());
    let seen = started_again.run(&task, Some(&request), automatic()).await;
    assert_eq!((seen.result, seen.output), (run.result.clone(), run.output.clone()));
    assert_eq!(faux.calls(), 1);
    service.shutdown().await.unwrap();

    let notices = "SELECT record FROM entries WHERE record LIKE '%aiden.bot-notice%'";
    let reports = rows(&chat, notices);
    assert_eq!(reports.len(), 1, "{reports:?}");
    let report = &reports[0];
    let text = report["data"]["text"].as_str().unwrap();
    assert!(text.starts_with("report report") && text.ends_with('…'));
    assert!(text.encode_utf16().count() <= 1_200);
    assert!(report["data"]["at"].is_i64());
    let expected = json!({
        "kind": "aiden.bot-notice",
        "data": {
            "notice": "routine_report",
            "effectId": format!("routine-report:{request}"),
            "routineId": task.id,
            "routineName": "Mail",
            "runId": request,
            "text": text,
            "truncated": true,
            "at": report["data"]["at"],
        },
        "id": report["id"],
        "conversationId": 1,
    });
    assert_eq!(report, &expected);
    let conn = Connection::open(&chat).unwrap();
    assert_eq!(conn.query_row(schema, [], |row| row.get::<_, i64>(0)).unwrap(), version);
    assert_eq!(conn.query_row("PRAGMA integrity_check", [], |row| row.get::<_, String>(0)).unwrap(), "ok");
}

/// A routine whose file is damaged goes on in a new one, and the damaged file is kept.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_damaged_routine_file_is_put_aside_for_the_next_run() {
    let profile = tempfile::tempdir().unwrap();
    let faux = Script::new(vec![say("Hello."), say("Checked."), say("Checked again.")]);
    let service = Setup::new(&faux).open(profile.path());
    let chat = service.send(BOT, input("Hi.", "desk-1")).await.unwrap();
    assert_eq!(reply(&service, BOT, &chat.submission_id).await, completed("Hello."));
    let routines = Routines::new(&service, BotRoutineSessionHooks::default());
    let task = routines.task("Mail", "Check the mail.");
    let dir = routine_dir(profile.path(), BOT, &task.id);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(BOT_SESSION_FILE), "not a database, and long enough to be read as one of them").unwrap();
    let mut results = Vec::new();
    for key in ["one", "two"] {
        results.push(routines.run(&task, None, ScheduledRunTrigger::Manual { key: key.to_owned() }).await.result);
    }
    assert_eq!(results, ["success", "success"]);
    let kept = std::fs::read_dir(&dir).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap());
    assert_eq!(kept.filter(|name| name.starts_with("session.sqlite.corrupt-")).count(), 1);
    assert!(saved(&service, &SessionSlot::main(BOT)).await.contains("Hello."));
    service.shutdown().await.unwrap();
}

/// Deleting a routine that runs ends its run and leaves nothing of it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn deleting_a_routine_that_runs_ends_it_and_removes_its_folder() {
    let profile = tempfile::tempdir().unwrap();
    let hold = CountingTool::new("hold", ToolReplay::Unsafe, ToolRun::UntilAborted);
    let faux = Script::new(vec![call_tool("hold", "hold")]);
    let service = Setup::new(&faux).tools(vec![hold.tool.clone()]).open(profile.path());
    let slot = SessionSlot::of(BOT, Some("r-1"));
    let sent = service.send(BOT, routine_input("r-1", "Check.", "routine:r-1:1")).await.unwrap();
    wait_for("the routine's tool", async || hold.executions().len() == 1).await;
    let (waiting, _) = tokio::join!(
        tokio::time::timeout(
            Duration::from_secs(20),
            service.reply_outcome_in(&slot, &sent.submission_id, BotSignal::new())
        ),
        async {
            settle().await;
            service.destroy_routine(&slot).await.unwrap();
        }
    );
    assert!(!matches!(waiting.unwrap(), Ok(BotReplyOutcome::Completed { .. })));
    assert!(!routine_dir(profile.path(), BOT, "r-1").exists());
    let main = service.destroy_routine(&SessionSlot::main(BOT)).await;
    assert!(main.is_err(), "the person's conversation is not a routine's");
    service.shutdown().await.unwrap();
}
