//! Messages to a busy, stopped or restarted durable Bot on `aiden serve`
//! (`main/services/bot-runtime/bot-session-service.ts:1360-1590`).

use std::sync::Arc;
use std::time::Duration;

use aiden_core::EnvSnapshot;
use aiden_schedule::types::{ScheduledRun, ScheduledRunResult};
use aiden_server::serve_parity::state::{atomic_json, read_json_value};
use aiden_server::serve_startup::{ServeOptions, start_serve};
use serde_json::{Value, json};

use crate::serve_parity::bot::routine_turns::{Host, Reply, TASK};
use crate::serve_parity::support::temp_dir;

const FIRE: &str = "routine:r-turn:1700000000000";

impl Host {
    fn say(&self, text: &'static str) -> tokio::task::JoinHandle<Result<Value, String>> {
        let (bots, bot_id) = (Arc::clone(&self.bots), self.bot_id.clone());
        tokio::spawn(async move { bots.send_durable(&bot_id, text, Some(text), None).await })
    }

    async fn status(&self) -> Value {
        self.bots.durable_session_snapshot(&self.bot_id).await.unwrap()
    }

    async fn wait_queued(&self, count: usize) {
        let queued = async {
            while self.status().await["queued"].as_array().map_or(0, Vec::len) != count {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(10), queued).await.expect("the messages are queued");
    }

    async fn stop_bot(&self) {
        let _ = self.bots.command(&["stop".to_owned(), self.bot_id.clone()]).await.unwrap();
    }

    fn session_file(&self) -> std::path::PathBuf {
        self.dir.join("bot-service").join("sessions").join(format!("{}.json", self.bot_id))
    }
}

/// rust-only: messages sent while the Bot answers wait their turn, in order; a stop holds them until
/// the person resumes, dismisses, or writes again (bot-session-service.ts:1369, 1452)
#[tokio::test]
async fn messages_to_a_busy_bot_wait_their_turn() {
    let tmp = temp_dir();
    let host = Host::open(tmp.path()).await;
    host.script([Reply::Hold]);
    let first = host.say("First");
    host.wait_asked(1).await;
    let second = host.say("Second");
    host.wait_queued(1).await;
    let third = host.say("Third");
    host.wait_queued(2).await;
    host.stop_bot().await;
    // Nobody waits on a message that can't move.
    assert_eq!(first.await.unwrap().unwrap()["status"], "interrupted");
    for held in [second, third] {
        assert_eq!(held.await.unwrap().unwrap()["status"], "queued");
    }
    assert_eq!(host.asked(), 1, "a stopped Bot starts nothing");

    host.script([Reply::Say("One."), Reply::Say("Two."), Reply::Say("Three."), Reply::Say("Four.")]);
    let resumed = host.bots.resume_durable(&host.bot_id, Some("resume")).await.unwrap();
    assert_eq!(resumed["reply"], "One.");
    // The same message is not sent twice: this waits for the one already queued.
    assert_eq!(host.say("Third").await.unwrap().unwrap()["reply"], "Three.");
    assert_eq!(host.say("Fourth").await.unwrap().unwrap()["reply"], "Four.");
    let session = host.status().await;
    let texts: Vec<&str> =
        session["entries"].as_array().unwrap().iter().filter_map(|entry| entry["content"].as_str()).collect();
    assert_eq!(texts, ["First", "One.", "Second", "Two.", "Third", "Three.", "Fourth", "Four."]);

    // The person's next message drops the turn that waited.
    host.script([Reply::Hold]);
    let dropped = host.say("Dropped");
    host.wait_asked(6).await;
    host.stop_bot().await;
    let _ = dropped.await.unwrap().unwrap();
    host.script([Reply::Say("Five.")]);
    assert_eq!(host.say("Fifth").await.unwrap().unwrap()["reply"], "Five.");
    assert_eq!(host.status().await["status"], "idle");
    host.close().await;
}

/// rust-only: Resume goes on from the last finished step with the message's own picture
/// (bot-session-service.ts:1579)
#[tokio::test]
async fn resume_sends_the_messages_picture_again() {
    let tmp = temp_dir();
    let host = Host::open(tmp.path()).await;
    let picture = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+aX1sAAAAASUVORK5CYII=";
    host.script([Reply::Call("bot_recall", json!({ "query": "tea" })), Reply::Hold]);
    let sent = {
        let (bots, bot_id) = (Arc::clone(&host.bots), host.bot_id.clone());
        let picture = json!({ "type": "image", "mimeType": "image/png", "data": picture });
        tokio::spawn(async move { bots.send_durable(&bot_id, "What is this?", None, Some(vec![picture])).await })
    };
    host.wait_asked(2).await;
    host.stop_bot().await;
    let _ = sent.await.unwrap().unwrap();
    host.script([Reply::Say("A dot.")]);
    let resumed = host.bots.resume_durable(&host.bot_id, Some("resume")).await.unwrap();
    assert_eq!(resumed["reply"], "A dot.");
    let asked = host.asked.lock().unwrap().clone();
    assert_eq!(asked.len(), 3);
    assert!(asked[2].contains(picture), "the picture is sent again");
    assert_eq!(asked[2].matches("bot_recall").count(), asked[1].matches("bot_recall").count(), "no step runs twice");
    host.close().await;
}

/// rust-only: cancelling a fire that already runs ends the Bot's turn too, so the Bot goes on with
/// its next message and nothing looks at the fire again
#[tokio::test]
async fn a_cancelled_routine_leaves_nothing_behind() {
    let tmp = temp_dir();
    let host = Host::open(tmp.path()).await;
    let scheduler = host.scheduler();
    host.script([Reply::Hold]);
    let run = {
        let scheduler = Arc::clone(&scheduler);
        tokio::spawn(async move { scheduler.run_now(TASK, None).await })
    };
    host.wait_asked(1).await;
    assert!(scheduler.cancel_running(TASK));
    assert_eq!(run.await.unwrap().unwrap().result, ScheduledRunResult::Blocked);
    assert_eq!(host.status().await["interruptedSubmission"], Value::Null, "nothing waits for Resume");
    host.script([Reply::Say("Hi.")]);
    assert_eq!(host.say("Hello").await.unwrap().unwrap()["reply"], "Hi.");
    host.close().await;
}

/// rust-only: after a crash the server answers the messages it had taken, sends a claimed fire the Bot
/// never got, and records the answer of one the Bot had finished, without asking again
/// (`queuePendingRecovery` in schedule-service-core.ts, bot-session-service.ts:1360)
#[tokio::test(flavor = "multi_thread")]
async fn a_restarted_server_goes_on_with_messages_and_fires() {
    for answered in [false, true] {
        let tmp = temp_dir();
        let host = Host::open(tmp.path()).await;
        host.script([Reply::Say("Hi.")]);
        let _ = host.say("Hello").await.unwrap().unwrap();
        if answered {
            host.script([Reply::Say("Digest.")]);
            let _ = host.bots.send_durable(&host.bot_id, "Write the digest.", Some(FIRE), None).await.unwrap();
        }
        let _scheduler = host.scheduler();
        host.bots.stop().await;

        // What a crash leaves: a message on disk and a fire the scheduler claimed.
        let mut session = read_json_value(&host.session_file(), Value::Null).unwrap();
        session["queued"] = json!([{
            "submissionId": "left", "entryId": "msg_left", "requestId": "left", "text": "Are you there?",
            "kind": "aiden.bot-person-input", "createdAt": 1,
        }]);
        atomic_json(&host.session_file(), &session).unwrap();
        let schedules = host.dir.join("schedules.json");
        let mut saved = read_json_value(&schedules, Value::Null).unwrap();
        saved["tasks"][0]["pendingRoutineFires"] = json!([{
            "requestId": FIRE, "fireTime": 1_700_000_000_000_i64, "prompt": "Write the digest.", "name": "Digest",
        }]);
        atomic_json(&schedules, &saved).unwrap();
        let before = host.asked();
        host.script([Reply::Say("Back."), Reply::Say("Digest.")]);

        std::fs::create_dir(host.dir.join("home")).unwrap();
        let options = ServeOptions { remote: false, stderr: Arc::new(|_| {}), ..ServeOptions::default() };
        let env = EnvSnapshot::from_pairs([("HOME".to_owned(), host.dir.join("home").to_string_lossy().into_owned())]);
        let serve = start_serve(&host.dir, options, &env).await.unwrap();
        let settled = async {
            loop {
                let runs = serve.scheduler.store.runs(TASK, 5).await;
                let task = serve.scheduler.store.get(TASK).await.unwrap();
                let session = serve.bots.durable_session_snapshot(&host.bot_id).await.unwrap();
                let idle = session["status"] == "idle" && session["queued"].is_null();
                if !runs.is_empty() && idle && task.pending_routine_fires.is_none_or(|fires| fires.is_empty()) {
                    return (runs, session);
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        let (runs, session): (Vec<ScheduledRun>, Value) =
            tokio::time::timeout(Duration::from_secs(20), settled).await.expect("the server goes on by itself");
        assert_eq!(runs.len(), 1, "{runs:?}");
        assert_eq!((runs[0].id.as_str(), runs[0].result), (FIRE, ScheduledRunResult::Success), "{runs:?}");
        assert_eq!(runs[0].output, if answered { "Digest." } else { runs[0].output.as_str() });
        assert_eq!(host.asked() - before, if answered { 1 } else { 2 }, "each message is answered once");
        let sent: Vec<&str> =
            session["entries"].as_array().unwrap().iter().filter_map(|e| e["content"].as_str()).collect();
        assert!(sent.contains(&"Are you there?"), "{sent:?}");
        serve.stop().await;
    }
}
