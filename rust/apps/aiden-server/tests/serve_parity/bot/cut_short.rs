//! What is left of a durable Bot's turn or routine that was cut short on `aiden serve`: by a stop, an
//! edit of its routine, a deleted Bot or a disk that takes no writes.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_bot_runtime::durable_harness::TOOL_INTERRUPTED;
use aiden_schedule::store::ScheduleStoreGate;
use aiden_schedule::types::{ScheduledRunResult, ScheduledTask};
use aiden_server::serve_parity::state::{atomic_json, read_json_value};
use aiden_server::serve_startup::CliScheduler;
use async_trait::async_trait;
use serde_json::{Value, json};
use tokio::sync::Notify;

use crate::serve_parity::bot::electron_files::routine_file;
use crate::serve_parity::bot::planning::{daily, say};
use crate::serve_parity::bot::queue::FIRE;
use crate::serve_parity::bot::routine_turns::{Host, Reply, TASK, messages};
use crate::serve_parity::bot::setup::{Ticked, managed_home, tick};
use crate::serve_parity::bot::shared_store::{old_exchange, old_queued};
use crate::serve_parity::support::temp_dir;

/// Returns once `ready` says so.
async fn until(what: &str, ready: impl AsyncFn() -> bool) {
    let wait = async {
        while !ready().await {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(20), wait).await.unwrap_or_else(|_| panic!("{what}"));
}

/// What `waiting` came to. Nobody may wait for ever.
async fn ends<T>(waiting: tokio::task::JoinHandle<T>) -> T {
    tokio::time::timeout(Duration::from_secs(10), waiting).await.expect("nobody waits for ever").unwrap()
}

/// rust-only: a fire that an older version left in the chat, behind the person's message, survives an edit
/// of its routine made in that message's turn: the Bot answers it once and it is recorded. An edit that turns the routine off takes
/// it back
#[tokio::test(flavor = "multi_thread")]
async fn an_edit_keeps_the_fire_that_waits_for_the_bot() {
    for keeps in [true, false] {
        let tmp = temp_dir();
        let host = Host::open(tmp.path()).await;
        let _ = host.scheduler();
        host.bots.stop().await;
        // What a crash leaves: a message on disk and a fire the scheduler claimed.
        let entries = old_exchange("Hello", "Hello", "Hi.").to_vec();
        let queued = json!([old_queued("left", "Change my digest."), old_queued(FIRE, "Write the digest.")]);
        host.leave_old_session(entries, json!({ "queued": queued }));
        let schedules = host.dir.join("schedules.json");
        let mut saved = read_json_value(&schedules, Value::Null).unwrap();
        saved["tasks"][0]["pendingRoutineFires"] = json!([{
            "requestId": FIRE, "fireTime": 1_700_000_000_000_i64, "prompt": "Write the digest.", "name": "Digest",
        }]);
        atomic_json(&schedules, &saved).unwrap();

        let edit = if keeps { json!({ "name": "Morning digest" }) } else { json!({ "enabled": false }) };
        let mut update = json!({ "action": "update", "id": TASK });
        update.as_object_mut().unwrap().extend(edit.as_object().unwrap().clone());
        let due = Arc::new(Notify::new());
        host.script([
            Reply::After(Arc::clone(&due), Box::new(Reply::Call("routines", update))),
            Reply::Say("Changed."),
            Reply::Say("Digest."),
        ]);
        let serve = host.serve().await;
        until("the fire waits behind the message", async || {
            let session = serve.bots.durable_session_snapshot(&host.bot_id).await.unwrap();
            session["queued"][0]["requestId"] == FIRE
        })
        .await;
        due.notify_one();
        // Two requests of the edit, then the fire's own.
        let asked = if keeps { 3 } else { 2 };
        until("the Bot is done", async || {
            let session = serve.bots.durable_session_snapshot(&host.bot_id).await.unwrap();
            host.asked() >= asked && session["status"] == "idle" && session["queued"].is_null()
        })
        .await;
        let task = serve.scheduler.store.get(TASK).await.unwrap();
        assert_eq!((task.name == "Morning digest", task.enabled), (keeps, keeps), "{}", host.last_asked());
        serve.stop().await;

        // What the edit cut off is recorded when the fire is looked at again.
        let serve = host.serve().await;
        let owed = async || {
            let task = serve.scheduler.store.get(TASK).await.unwrap();
            task.pending_routine_fires.is_some_and(|fires| !fires.is_empty())
        };
        until("the fire is settled", async || !owed().await).await;
        let runs = serve.scheduler.store.runs(TASK, 10).await;
        let done: Vec<&str> = runs
            .iter()
            .filter(|run| run.result == ScheduledRunResult::Success)
            .map(|run| run.output.as_str())
            .collect();
        assert_eq!(done, if keeps { vec!["Digest."] } else { vec![] }, "{runs:?}");
        assert_eq!(host.asked(), asked, "the Bot answers it once");
        serve.stop().await;
    }
}

/// rust-only: a routine that runs beside the Bot's chat ends when the Bot changes it there or turns it off.
/// It is recorded once, never as done, and nothing repeats it
#[tokio::test(flavor = "multi_thread")]
async fn a_routine_changed_while_it_runs_ends_and_is_not_repeated() {
    for keeps in [true, false] {
        let tmp = temp_dir();
        let host = Host::open(tmp.path()).await;
        let edit = if keeps { json!({ "name": "Morning digest" }) } else { json!({ "enabled": false }) };
        let mut update = json!({ "action": "update", "id": TASK });
        update.as_object_mut().unwrap().extend(edit.as_object().unwrap().clone());
        host.script_routine([Reply::Hold]);
        host.script([Reply::Call("routines", update), Reply::Say("Changed.")]);
        // Due a second ago, so it runs as soon as the scheduler starts.
        let due_at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() - 1_000;
        let mut task = serde_json::to_value(host.task()).unwrap();
        task["nextRunAt"] = json!(u64::try_from(due_at).unwrap());
        atomic_json(&host.dir.join("schedules.json"), &json!({ "version": 1, "tasks": [task] })).unwrap();
        let scheduler = CliScheduler::open(host.dir.clone());
        host.bots.attach_scheduler(&scheduler);
        scheduler.start().await.unwrap();
        host.wait_asked(1).await;
        assert_eq!(ends(host.say("Change my digest.")).await.unwrap()["reply"], "Changed.");
        let settled = async |store: &aiden_schedule::store::ScheduleStore| {
            store.get(TASK).await.unwrap().pending_routine_fires.is_none_or(|fires| fires.is_empty())
        };
        until("the run ends", async || settled(&scheduler.store).await).await;
        let task = scheduler.store.get(TASK).await.unwrap();
        assert_eq!((task.name == "Morning digest", task.enabled), (keeps, keeps), "{}", host.last_asked());
        scheduler.stop_and_settle().await;
        host.bots.stop().await;

        let serve = host.serve().await;
        until("nothing is left to settle", async || settled(&serve.scheduler.store).await).await;
        let runs = serve.scheduler.store.runs(TASK, 10).await;
        assert!(runs.len() <= 1 && runs.iter().all(|run| run.result != ScheduledRunResult::Success), "{runs:?}");
        assert_eq!(host.asked(), 3, "nothing repeats it");
        serve.stop().await;
    }
}

/// rust-only: a turn cut off between two calls of one step goes on from there, as on the desktop. The
/// first call keeps its result and never runs again; the second only waited for the person, who is asked
/// again (tool-adapter.ts, `run_single_tool` in the shared durable harness). A new message instead tells
/// the model the second was interrupted
#[tokio::test(flavor = "multi_thread")]
async fn a_finished_call_is_never_made_twice() {
    for how in ["resume", "next message"] {
        let tmp = temp_dir();
        let host = Host::open(tmp.path()).await;
        let _scheduler = host.scheduler();
        let (calendar, calls) = host.connect_calendar(&["list_events"]).await;
        host.script([Reply::Calls(vec![("routines", daily("Brief")), ("srv-cal__list_events", json!({}))])]);
        let sent = host.say("Brief me each morning, and look at my day.");
        let _ = host.wait_approval().await;
        host.cut_off().await;
        assert_eq!(sent.await.unwrap().unwrap()["status"], "interrupted");

        host.script([Reply::Say("Both.")]);
        let answer = if how == "resume" {
            let (bots, bot_id) = (Arc::clone(&host.bots), host.bot_id.clone());
            let resumed = tokio::spawn(async move { bots.resume_durable(&bot_id, Some("resume")).await });
            let wait_id = host.wait_approval().await;
            let _ = host.bots.command(&["approve".into(), wait_id, "deny".into()]).await.unwrap();
            ends(resumed).await.unwrap()
        } else {
            host.say("What did you do?").await.unwrap().unwrap()
        };
        assert_eq!(answer["reply"], "Both.", "{how}");
        let request: Value = serde_json::from_str(&host.last_asked()).unwrap();
        let results = request["messages"].as_array().unwrap().iter().filter(|message| message["role"] == "tool");
        let results: Vec<String> = results.map(|message| message["content"].to_string()).collect();
        assert_eq!(results.len(), 2, "{how}: {request}");
        assert!(results[0].contains("Routine created and active"), "{how}: {results:?}");
        let second = if how == "resume" { "declined" } else { TOOL_INTERRUPTED };
        assert!(results[1].contains(second), "{how}: {results:?}");
        assert_eq!(host.tasks().iter().filter(|task| task.name == "Brief").count(), 1, "{how}");
        assert!(calls.lock().unwrap().is_empty(), "{how}: nobody allowed the second call");
        host.close().await;
        calendar.close();
    }
}

/// Lets the Bot's model answer once the deletion removed the first routine, or refuses every change.
struct Deletion {
    refuse: AtomicBool,
    answer: Arc<Notify>,
    asked: Arc<Mutex<Vec<String>>>,
    seen: AtomicBool,
}

#[async_trait]
impl ScheduleStoreGate for Deletion {
    async fn before_tasks_commit(&self, _draft: &[ScheduledTask]) -> Result<(), String> {
        if self.refuse.load(Ordering::SeqCst) { Err("The disk is full.".to_owned()) } else { Ok(()) }
    }

    async fn after_tasks_commit(&self, tasks: &[ScheduledTask]) {
        if tasks.iter().any(|task| task.id == TASK) || self.seen.swap(true, Ordering::SeqCst) {
            return;
        }
        self.answer.notify_one();
        for _ in 0..200 {
            if self.asked.lock().unwrap().len() > 1 {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
}

/// rust-only: a Bot deleted in the middle of a turn plans nothing more, so no routine is left behind
/// (bot-session-service.ts:1985-2005 closes the Bot first). When its routines can't be removed the
/// deletion waits: the Bot takes nothing more, and deleting it again or a restart finishes it
#[tokio::test(flavor = "multi_thread")]
async fn a_deleted_bot_leaves_no_routine_behind() {
    let tmp = temp_dir();
    let host = Host::open(tmp.path()).await;
    let scheduler = host.scheduler();
    let answer = Arc::new(Notify::new());
    host.script([Reply::After(Arc::clone(&answer), Box::new(Reply::Call("routines", daily("Brief")))), say()]);
    let asked = Arc::clone(&host.asked);
    let gate = Arc::new(Deletion { refuse: AtomicBool::new(false), answer, asked, seen: AtomicBool::new(false) });
    scheduler.store.set_gate(Some(gate));
    let sent = host.say("Brief me each morning.");
    host.wait_asked(1).await;
    host.bots.delete_bot(&host.bot_id).await.unwrap();
    assert!(host.tasks().is_empty(), "{:?}", host.tasks());
    assert_eq!(sent.await.unwrap().unwrap()["status"], "dismissed");
    assert!(host.say("Hello?").await.unwrap().is_err());
    host.close().await;

    let tmp = temp_dir();
    let host = Host::open(tmp.path()).await;
    let scheduler = host.scheduler();
    let (answer, asked) = (Arc::new(Notify::new()), Arc::clone(&host.asked));
    let gate = Arc::new(Deletion { refuse: AtomicBool::new(true), answer, asked, seen: AtomicBool::new(true) });
    let held: Arc<dyn ScheduleStoreGate> = gate.clone();
    scheduler.store.set_gate(Some(held));
    let refused = host.bots.delete_bot(&host.bot_id).await.unwrap_err();
    assert!(refused.contains("The disk is full."), "{refused}");
    assert!(host.say("Hello?").await.unwrap().is_err());
    assert_eq!((host.asked(), host.tasks().len()), (0, 1));
    host.bots.stop().await;
    let serve = host.serve().await;
    until("the restarted server finishes it", async || host.tasks().is_empty()).await;
    until("the Bot is gone", async || serve.bots.get_bot(&host.bot_id).unwrap().is_none()).await;
    serve.stop().await;
    host.close().await;
}

/// rust-only: whoever waits for a Bot that is deleted hears that its message was dismissed: the sender
/// whose turn runs and the one who waits behind it, also when the deletion fails half-way
#[tokio::test(flavor = "multi_thread")]
async fn a_deletion_answers_everyone_who_waits() {
    for refuse in [false, true] {
        let tmp = temp_dir();
        let host = Host::open(tmp.path()).await;
        let scheduler = host.scheduler();
        let gate = Deletion {
            refuse: AtomicBool::new(refuse),
            answer: Arc::default(),
            asked: Arc::clone(&host.asked),
            seen: AtomicBool::new(true),
        };
        scheduler.store.set_gate(Some(Arc::new(gate)));
        host.script([Reply::Hold]);
        let running = host.say("One.");
        host.wait_asked(1).await;
        let waiting = host.say("Two.");
        until("the second waits", async || !host.status().await["queued"].is_null()).await;

        let (bots, bot_id) = (Arc::clone(&host.bots), host.bot_id.clone());
        let deleted = ends(tokio::spawn(async move { bots.delete_bot(&bot_id).await })).await;
        assert_eq!(deleted.is_err(), refuse, "{deleted:?}");
        for sent in [running, waiting] {
            assert_eq!(ends(sent).await.unwrap()["status"], "dismissed", "the deletion failed: {refuse}");
        }
        assert_eq!(host.asked(), 1, "the second is never answered");
        host.close().await;
    }
}

/// rust-only: a server that stops answers no question for the person. Each Bot that waited for one asks it
/// again after Resume (bots.ts:878-887 only shuts the runtime down)
#[tokio::test(flavor = "multi_thread")]
async fn stopping_declines_nothing() {
    let tmp = temp_dir();
    let mut host = Host::open(tmp.path()).await;
    let (calendar, calls) = host.connect_calendar(&["list_events"]).await;
    let mut waiting = vec![host.bot_id.clone()];
    for name in ["Bea", "Cem", "Dan"] {
        let bot_id = host.add_bot(name).await;
        tick(&host.bots, &bot_id, &Ticked { connections: &["Calendar"], ..Ticked::default() }).await;
        waiting.push(bot_id);
    }
    let mut sent = Vec::new();
    for bot_id in &waiting {
        host.bot_id.clone_from(bot_id);
        host.script([Reply::Call("srv-cal__list_events", json!({}))]);
        sent.push(host.say("Look at my day."));
        let _ = host.wait_approval().await;
    }
    let _ = host.restart().await;
    for sent in sent {
        assert_eq!(ends(sent).await.unwrap()["status"], "interrupted");
    }
    assert_eq!((host.asked(), calls.lock().unwrap().len()), (4, 0));
    for bot_id in &waiting {
        host.bot_id.clone_from(bot_id);
        host.script([Reply::Say("Free all day.")]);
        let (bots, id) = (Arc::clone(&host.bots), bot_id.clone());
        let resumed = tokio::spawn(async move { bots.resume_durable(&id, Some("resume")).await });
        host.allow_next().await;
        assert_eq!(ends(resumed).await.unwrap()["reply"], "Free all day.");
        assert!(!host.last_asked().contains("declined"), "{}", host.last_asked());
    }
    assert_eq!(calls.lock().unwrap().len(), 4, "each call runs once");
    host.close().await;
    calendar.close();
}

/// rust-only: what can't be removed fails the deletion instead of leaving a Bot behind that is said to be
/// gone, and the next start finishes it; what it spent and the old copy of its memory go with it
/// (application-service.ts `finishDeleteBot`, bot-durable.ts:695-712)
#[tokio::test(flavor = "multi_thread")]
async fn a_deletion_that_failed_is_finished_later() {
    let tmp = temp_dir();
    let host = Host::open(tmp.path()).await;
    host.bots.spending().record_request(&host.bot_id, None, 0.01, false, Some("api_key")).unwrap();
    let spent = || {
        let spending = read_json_value(&host.dir.join("spending.json"), json!({})).unwrap();
        spending["bots"].to_string().contains(&host.bot_id)
    };
    assert!(spent());
    // Where those versions kept it.
    let old_folder = host.dir.join("bots").join(&host.bot_id);
    std::fs::create_dir_all(&old_folder).unwrap();
    std::fs::write(old_folder.join("memory.md"), "Likes tea.").unwrap();

    // The list of Bots takes no change.
    let list = host.dir.join("bot-service").join("bots.json");
    let good = std::fs::read(&list).unwrap();
    std::fs::remove_file(&list).unwrap();
    std::fs::create_dir(&list).unwrap();
    let _ = host.bots.delete_bot(&host.bot_id).await.unwrap_err();
    std::fs::remove_dir(&list).unwrap();
    std::fs::write(&list, good).unwrap();
    assert!(host.say("Hello?").await.unwrap().is_err(), "a Bot being deleted takes nothing");
    host.bots.stop().await;

    let serve = host.serve().await;
    until("the restarted server finishes it", async || serve.bots.get_bot(&host.bot_id).unwrap().is_none()).await;
    until("nothing is left to finish", async || !host.bot_dir().exists() && !old_folder.exists()).await;
    assert!(!spent());
    serve.stop().await;
    host.close().await;
}

/// rust-only: when the conversation can't be opened, whoever sends a message or runs a routine is told so
/// instead of waiting for ever, and the Bot goes on once it can be opened again
#[tokio::test(flavor = "multi_thread")]
async fn a_conversation_that_cannot_be_opened_ends_with_an_error() {
    let tmp = temp_dir();
    let host = Host::open(tmp.path()).await;
    let scheduler = host.scheduler();
    let session = host.bot_dir().join("session.sqlite");
    let own = routine_file(&host.dir, &host.bot_id);
    for file in [&session, &own] {
        std::fs::create_dir_all(file).unwrap();
    }
    let _ = ends(host.say("Hello")).await.unwrap_err();
    let again = Arc::clone(&scheduler);
    let run = tokio::spawn(async move { scheduler.run_now(TASK, None).await });
    assert_eq!(ends(run).await.unwrap().result, ScheduledRunResult::Error);
    assert_eq!(host.asked(), 0);

    std::fs::remove_dir(&session).unwrap();
    std::fs::remove_dir(&own).unwrap();
    host.script([Reply::Say("Hi.")]);
    assert_eq!(ends(host.say("Hello")).await.unwrap()["reply"], "Hi.");
    host.script([Reply::Say("Digest.")]);
    let run = tokio::spawn(async move { again.run_now(TASK, None).await });
    assert_eq!(ends(run).await.unwrap().output, "Digest.");
    host.close().await;
}

/// The conversation in `file` can still be read, but nothing more is saved, as on a full disk.
fn refuse_writes(file: &Path) {
    let session = rusqlite::Connection::open(file).unwrap();
    for (at, change) in ["INSERT ON entries", "INSERT ON submissions", "UPDATE ON submissions"].iter().enumerate() {
        let full = format!("CREATE TRIGGER full_{at} BEFORE {change} BEGIN SELECT RAISE(ABORT, 'disk full'); END");
        session.execute_batch(&full).unwrap();
    }
}

fn allow_writes(file: &Path) {
    let session = rusqlite::Connection::open(file).unwrap();
    session.execute_batch("DROP TRIGGER full_0; DROP TRIGGER full_1; DROP TRIGGER full_2;").unwrap();
}

impl Host {
    fn refuse_writes(&self) {
        refuse_writes(&self.bot_dir().join("session.sqlite"));
    }

    fn resume(&self, action: &str) -> tokio::task::JoinHandle<Result<Value, String>> {
        let (bots, bot_id, action) = (Arc::clone(&self.bots), self.bot_id.clone(), action.to_owned());
        tokio::spawn(async move { bots.resume_durable(&bot_id, Some(&action)).await })
    }

    fn allow_writes(&self) {
        allow_writes(&self.bot_dir().join("session.sqlite"));
    }
}

/// rust-only: when an answer can't be saved, whoever waits for it is told so instead of waiting for ever:
/// the person, a routine's run and another Bot, whose conversation gets a note (courier.ts, `failed`). The
/// turn waits for Resume, which finishes it once the conversation can be written again (`reply_outcome`,
/// bot-session-service.ts:940-963)
#[tokio::test(flavor = "multi_thread")]
async fn a_turn_that_cannot_be_saved_ends_with_an_error() {
    let tmp = temp_dir();
    let host = Host::open(tmp.path()).await;
    let scheduler = host.scheduler();
    let sender = host.add_bot("Eve").await;
    let answer = Arc::new(Notify::new());
    host.script([Reply::After(Arc::clone(&answer), Box::new(Reply::Say("Lost.")))]);
    let waits = host.say("Hello");
    host.wait_asked(1).await;
    host.refuse_writes();
    answer.notify_one();
    let error = ends(waits).await.unwrap_err();
    assert_eq!(error, "The Bot's answer could not be saved. Resume to try again.");
    let session = host.status().await;
    assert_eq!(session["status"], "interrupted", "{session:?}");
    host.allow_writes();
    host.script([Reply::Say("Hi.")]);
    assert_eq!(ends(host.resume("resume-after-1")).await.unwrap()["reply"], "Hi.");
    assert_eq!(host.status().await["status"], "idle");

    // A routine has its own conversation, and nothing there waits for Resume.
    let own = routine_file(&host.dir, &host.bot_id);
    let run = || {
        let scheduler = Arc::clone(&scheduler);
        tokio::spawn(async move { scheduler.run_now(TASK, None).await })
    };
    host.script([Reply::After(Arc::clone(&answer), Box::new(Reply::Say("Lost.")))]);
    let waits = run();
    host.wait_asked(3).await;
    refuse_writes(&own);
    answer.notify_one();
    let lost = ends(waits).await.unwrap();
    assert_eq!((lost.result, lost.output.as_str()), (ScheduledRunResult::Error, ""), "{lost:?}");
    assert_eq!(lost.error.as_deref(), Some("The Bot stopped before its answer could be saved."));
    assert_eq!(host.status().await["status"], "idle", "the chat goes on");
    allow_writes(&own);
    host.script([Reply::Say("Digest.")]);
    let next = ends(run()).await.unwrap();
    assert_eq!((next.result, next.output.as_str()), (ScheduledRunResult::Success, "Digest."), "{next:?}");

    host.script([Reply::After(Arc::clone(&answer), Box::new(Reply::Say("Lost.")))]);
    host.posted_by(&sender, "Hello");
    host.wait_asked(5).await;
    host.refuse_writes();
    answer.notify_one();
    until("the turn ends", async || host.status().await["status"] == "interrupted").await;
    host.allow_writes();
    until("Eve's conversation says so", async || {
        let message = &messages(&host.dir)[0];
        let mut effects = message["effects"].as_array().unwrap().iter();
        message["status"] == "failed"
            && effects.any(|effect| {
                effect["kind"] == "notice" && effect["botId"] == sender && effect["acknowledgedAt"].is_number()
            })
    })
    .await;
    host.script([Reply::Say("Hi, Eve.")]);
    assert_eq!(ends(host.resume("resume-for-eve")).await.unwrap()["reply"], "Hi, Eve.");

    // A message that can't even be taken is refused, and no request reaches the model.
    host.refuse_writes();
    let asked = host.asked();
    let _ = ends(host.say("Lost message")).await.unwrap_err();
    assert_eq!(host.asked(), asked);
    host.allow_writes();
    host.script([Reply::Say("Now I have it.")]);
    assert_eq!(ends(host.say("Lost message")).await.unwrap()["reply"], "Now I have it.");
    host.close().await;
}

/// rust-only: a command that is stopped keeps what it had printed, for the person and for the model.
/// Main keeps only that it was cut off (.orch/ELECTRON-DEFECTS.md).
#[tokio::test(flavor = "multi_thread")]
async fn a_stopped_command_keeps_what_it_printed() {
    let tmp = temp_dir();
    let host = Host::open(tmp.path()).await;
    tick(&host.bots, &host.bot_id, &Ticked { shell: true, ..Ticked::default() }).await;
    let home = managed_home(&host.dir, &host.bot_id);
    // The shell writes the line itself, and only then the file.
    let command = json!({ "command": "echo 41 of 90 moved; echo x > ran; sleep 30", "description": "Move" });
    host.script([Reply::Call("run_command", command)]);
    let sent = host.say("Move my files.");
    until("the command runs", async || home.join("ran").exists()).await;
    host.cut_off().await;
    assert_eq!(sent.await.unwrap().unwrap()["status"], "interrupted");

    host.script([Reply::Say("41 of them.")]);
    let answer = host.say("How far did you get?").await.unwrap().unwrap();
    assert_eq!(answer["reply"], "41 of them.");
    let request: Value = serde_json::from_str(&host.last_asked()).unwrap();
    let results = request["messages"].as_array().unwrap().iter().filter(|message| message["role"] == "tool");
    let results: Vec<String> = results.map(|message| message["content"].to_string()).collect();
    assert!(matches!(&results[..], [one] if one.contains("41 of 90 moved")), "{results:?}");
    host.close().await;
}
