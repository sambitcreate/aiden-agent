//! What is left of a durable Bot's turn or routine that was cut short on `aiden serve`: by a stop, an
//! edit of its routine, a deleted Bot or a disk that takes no writes.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_bot_runtime::bot_input_entry::BOT_PERSON_INPUT_KIND;
use aiden_bot_runtime::durable_harness::TOOL_INTERRUPTED;
use aiden_schedule::store::ScheduleStoreGate;
use aiden_schedule::types::{ScheduledRunResult, ScheduledTask};
use aiden_server::serve_parity::state::{atomic_json, read_json_value};
use aiden_server::serve_startup::CliScheduler;
use async_trait::async_trait;
use serde_json::{Value, json};
use tokio::sync::Notify;

use crate::serve_parity::bot::planning::{daily, say};
use crate::serve_parity::bot::queue::FIRE;
use crate::serve_parity::bot::routine_turns::{Host, Reply, TASK};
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

impl Host {
    /// Puts a message of the person in the Bot's queue, as a crash leaves it.
    fn leave_message(&self, id: &str) {
        let mut session = read_json_value(&self.session_file(), Value::Null).unwrap();
        session["queued"] = json!([{
            "submissionId": id, "entryId": format!("msg_{id}"), "requestId": id, "text": "Change my digest.",
            "kind": BOT_PERSON_INPUT_KIND, "createdAt": 1,
        }]);
        atomic_json(&self.session_file(), &session).unwrap();
    }

    /// The conversations can be read, but nothing can be written.
    fn refuse_writes(&self) {
        let sessions = self.dir.join("bot-service").join("sessions");
        let real = sessions.with_file_name("sessions-real");
        std::fs::rename(&sessions, &real).unwrap();
        std::os::unix::fs::symlink(&real, &sessions).unwrap();
    }

    fn allow_writes(&self) {
        let sessions = self.dir.join("bot-service").join("sessions");
        std::fs::remove_file(&sessions).unwrap();
        std::fs::rename(sessions.with_file_name("sessions-real"), &sessions).unwrap();
    }
}

/// rust-only: a fire waiting behind the person's message survives an edit of its routine made in that
/// message's turn: the Bot answers it once and it is recorded. An edit that turns the routine off takes
/// it back
#[tokio::test(flavor = "multi_thread")]
async fn an_edit_keeps_the_fire_that_waits_for_the_bot() {
    for keeps in [true, false] {
        let tmp = temp_dir();
        let host = Host::open(tmp.path()).await;
        host.script([Reply::Say("Hi.")]);
        let _ = host.say("Hello").await.unwrap().unwrap();
        let _ = host.scheduler();
        host.bots.stop().await;
        host.leave_message("left");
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
        // Hello, then two requests of the edit, then the fire's own.
        let asked = if keeps { 4 } else { 3 };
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

/// rust-only: the same for a routine that comes due by itself while the Bot answers (`run` of the
/// routine host, not a fire replayed after a restart): a Bot that changes the routine in the turn before
/// still answers that fire once, and turning the routine off takes it back
#[tokio::test(flavor = "multi_thread")]
async fn an_edit_keeps_a_fire_that_came_due_while_the_bot_answered() {
    for keeps in [true, false] {
        let tmp = temp_dir();
        let host = Host::open(tmp.path()).await;
        let edit = if keeps { json!({ "name": "Morning digest" }) } else { json!({ "enabled": false }) };
        let mut update = json!({ "action": "update", "id": TASK });
        update.as_object_mut().unwrap().extend(edit.as_object().unwrap().clone());
        let due = Arc::new(Notify::new());
        host.script([
            Reply::After(Arc::clone(&due), Box::new(Reply::Call("routines", update))),
            Reply::Say("Changed."),
            Reply::Say("Digest."),
        ]);
        // Due a second ago, so it runs as soon as the scheduler starts.
        let due_at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() - 1_000;
        let mut task = serde_json::to_value(host.task()).unwrap();
        task["nextRunAt"] = json!(u64::try_from(due_at).unwrap());
        atomic_json(&host.dir.join("schedules.json"), &json!({ "version": 1, "tasks": [task] })).unwrap();
        let scheduler = CliScheduler::open(host.dir.clone());
        host.bots.attach_scheduler(&scheduler);
        let changed = host.say("Change my digest.");
        host.wait_asked(1).await;
        scheduler.start().await.unwrap();
        host.wait_queued(1).await;
        due.notify_one();
        assert_eq!(ends(changed).await.unwrap()["reply"], "Changed.");
        let asked = if keeps { 3 } else { 2 };
        until("the Bot is done", async || {
            let session = host.status().await;
            host.asked() >= asked && session["status"] == "idle" && session["queued"].is_null()
        })
        .await;
        let task = scheduler.store.get(TASK).await.unwrap();
        assert_eq!((task.name == "Morning digest", task.enabled), (keeps, keeps), "{}", host.last_asked());
        scheduler.stop_and_settle().await;
        host.bots.stop().await;

        // What the edit cut off is recorded when the fire is looked at again.
        let serve = host.serve().await;
        until("the fire is settled", async || {
            let task = serve.scheduler.store.get(TASK).await.unwrap();
            task.pending_routine_fires.is_none_or(|fires| fires.is_empty())
        })
        .await;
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

/// rust-only: a turn stopped between two calls of one step goes on from there. The model gets the first
/// call's result and is told the second was interrupted, and neither runs again (tool-adapter.ts and the
/// shared durable harness do the same on the desktop). Dropping the turn keeps both in the conversation
#[tokio::test]
async fn a_finished_call_is_never_made_twice() {
    for how in ["resume", "next message"] {
        let tmp = temp_dir();
        let host = Host::open(tmp.path()).await;
        let _scheduler = host.scheduler();
        let (calendar, calls) = host.connect_calendar(&["list_events"]).await;
        host.script([Reply::Calls(vec![("routines", daily("Brief")), ("srv-cal__list_events", json!({}))])]);
        let sent = host.say("Brief me each morning, and look at my day.");
        let _ = host.wait_approval().await;
        host.stop_bot().await;
        assert_eq!(sent.await.unwrap().unwrap()["status"], "interrupted");

        host.script([Reply::Say("Both.")]);
        let answer = if how == "resume" {
            host.bots.resume_durable(&host.bot_id, Some("resume")).await.unwrap()
        } else {
            host.say("What did you do?").await.unwrap().unwrap()
        };
        assert_eq!(answer["reply"], "Both.", "{how}");
        let request: Value = serde_json::from_str(&host.last_asked()).unwrap();
        let results = request["messages"].as_array().unwrap().iter().filter(|message| message["role"] == "tool");
        let results: Vec<String> = results.map(|message| message["content"].to_string()).collect();
        assert_eq!(results.len(), 2, "{how}: {request}");
        assert!(results[0].contains("Routine created and active"), "{how}: {results:?}");
        assert!(results[1].contains(TOOL_INTERRUPTED), "{how}: {results:?}");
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
/// (bot-session-service.ts:1985-2005 closes the Bot first). When its routines can't be removed the Bot
/// stays, and can be deleted later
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
    host.script([Reply::Say("Still here.")]);
    assert_eq!(host.say("Hello?").await.unwrap().unwrap()["reply"], "Still here.");
    gate.refuse.store(false, Ordering::SeqCst);
    host.bots.delete_bot(&host.bot_id).await.unwrap();
    assert!(host.tasks().is_empty());
    host.close().await;
}

/// rust-only: when a Bot can't be deleted after all, a message it took just before is answered, and
/// whoever sent the one its turn was on hears it was interrupted, not that the message was dropped
#[tokio::test(flavor = "multi_thread")]
async fn a_bot_that_stays_answers_what_it_had_taken() {
    let tmp = temp_dir();
    let host = Host::open(tmp.path()).await;
    let scheduler = host.scheduler();
    let refuse = || async {
        let (answer, asked) = (Arc::new(Notify::new()), Arc::clone(&host.asked));
        let gate = Deletion { refuse: AtomicBool::new(true), answer, asked, seen: AtomicBool::new(true) };
        scheduler.store.set_gate(Some(Arc::new(gate)));
        let refused = host.bots.delete_bot(&host.bot_id).await.unwrap_err();
        assert!(refused.contains("The disk is full."), "{refused}");
    };
    host.script([say()]);
    let _ = host.say("Hello").await.unwrap().unwrap();
    host.leave_message("left");
    host.script([Reply::Say("Changed.")]);
    refuse().await;
    until("the waiting message is answered", async || {
        let session = host.status().await;
        session["status"] == "idle" && session["queued"].is_null() && host.asked() == 2
    })
    .await;

    host.script([Reply::Hold]);
    let running = host.say("Look around");
    host.wait_asked(3).await;
    let waiting = host.say("And then?");
    host.wait_queued(1).await;
    refuse().await;
    assert_eq!(ends(running).await.unwrap()["status"], "interrupted");
    assert_eq!(ends(waiting).await.unwrap()["status"], "queued");
    host.script([Reply::Say("Done."), Reply::Say("Then this.")]);
    let resumed = host.bots.resume_durable(&host.bot_id, Some("resume")).await.unwrap();
    assert_eq!(resumed["reply"], "Done.");
    assert_eq!(host.say("And then?").await.unwrap().unwrap()["reply"], "Then this.");
    host.close().await;
}

/// rust-only: when the conversation can't be written, whoever waits for the answer is told so instead of
/// waiting for ever, and the Bot goes on once it can be written again
#[tokio::test(flavor = "multi_thread")]
async fn a_turn_that_cannot_be_saved_ends_with_an_error() {
    let tmp = temp_dir();
    let host = Host::open(tmp.path()).await;
    let scheduler = host.scheduler();

    // The end of a turn, for a message and for a routine's run.
    let answer = Arc::new(Notify::new());
    let answered = || Reply::After(Arc::clone(&answer), Box::new(Reply::Say("Lost.")));
    host.script([answered()]);
    let sent = host.say("Hello");
    host.wait_asked(1).await;
    host.refuse_writes();
    answer.notify_one();
    let error = ends(sent).await.unwrap_err();
    assert!(error.contains("Expected private directory"), "{error}");
    host.allow_writes();

    host.script([Reply::Say("Hi."), answered()]);
    assert_eq!(host.say("Again").await.unwrap().unwrap()["reply"], "Hi.");
    let run = {
        let scheduler = Arc::clone(&scheduler);
        tokio::spawn(async move { scheduler.run_now(TASK, None).await })
    };
    host.wait_asked(3).await;
    host.refuse_writes();
    answer.notify_one();
    let run = ends(run).await.unwrap();
    assert_eq!(run.result, ScheduledRunResult::Error, "{run:?}");
    host.allow_writes();

    // The start of a turn. The message is on disk, so sending it again waits for the same one.
    host.script([say()]);
    let _ = host.say("Go on").await.unwrap().unwrap();
    host.leave_message("left");
    host.refuse_writes();
    let left = || {
        let (bots, bot_id) = (Arc::clone(&host.bots), host.bot_id.clone());
        tokio::spawn(async move { bots.send_durable(&bot_id, "Change my digest.", Some("left"), None).await })
    };
    let error = ends(left()).await.unwrap_err();
    assert!(error.contains("Expected private directory"), "{error}");
    host.allow_writes();
    host.script([Reply::Say("Changed.")]);
    assert_eq!(ends(left()).await.unwrap()["reply"], "Changed.");
    host.close().await;
}
