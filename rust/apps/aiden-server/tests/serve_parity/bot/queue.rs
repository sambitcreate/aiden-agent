//! Messages to a busy, stopped or restarted durable Bot on `aiden serve`
//! (`main/services/bot-runtime/bot-session-service.ts:1360-1590`).

use std::sync::Arc;
use std::time::Duration;

use aiden_bots::pause_store::BotPauseOrigin;
use aiden_core::EnvSnapshot;
use aiden_schedule::types::{ScheduledRun, ScheduledRunResult};
use aiden_server::serve_parity::state::{atomic_json, read_json_value};
use aiden_server::serve_startup::{RunningServe, ServeOptions, start_serve};
use serde_json::{Value, json};

use crate::serve_parity::bot::routine_turns::{Host, Reply, TASK};
use crate::serve_parity::bot::shared_store::{old_exchange, old_queued};
use crate::serve_parity::support::temp_dir;

pub const FIRE: &str = "routine:r-turn:1700000000000";

impl Host {
    pub fn say(&self, text: &'static str) -> tokio::task::JoinHandle<Result<Value, String>> {
        let (bots, bot_id) = (Arc::clone(&self.bots), self.bot_id.clone());
        tokio::spawn(async move { bots.send_durable(&bot_id, text, Some(text), None).await })
    }

    pub async fn status(&self) -> Value {
        self.bots.durable_session_snapshot(&self.bot_id).await.unwrap()
    }

    pub async fn wait_queued(&self, count: usize) {
        let queued = async {
            while self.status().await["queued"].as_array().map_or(0, Vec::len) != count {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(10), queued).await.expect("the messages are queued");
    }

    pub async fn stop_bot(&self) {
        let _ = self.bots.command(&["stop".to_owned(), self.bot_id.clone()]).await.unwrap();
    }
}

impl Host {
    /// Starts the server over what this Bot left on disk.
    pub async fn serve(&self) -> RunningServe {
        std::fs::create_dir_all(self.dir.join("home")).unwrap();
        let options = ServeOptions { remote: false, stderr: Arc::new(|_| {}), ..ServeOptions::default() };
        let env = EnvSnapshot::from_pairs([("HOME".to_owned(), self.dir.join("home").to_string_lossy().into_owned())]);
        start_serve(&self.dir, options, &env).await.unwrap()
    }
}

/// rust-only: a turn has no limit of steps, as in the npm CLI and the desktop app (bot-durable.ts:178-300
/// sets none; this server ended a turn after 16), and every step is kept
#[tokio::test(flavor = "multi_thread")]
async fn a_bot_works_for_as_many_steps_as_it_needs() {
    let tmp = temp_dir();
    let host = Host::open(tmp.path()).await;
    host.script((0..20).map(|_| Reply::Call("bot_recall", json!({ "query": "tea" }))));
    host.script([Reply::Say("Found it.")]);
    assert_eq!(host.say("Keep looking").await.unwrap().unwrap()["reply"], "Found it.");
    let session = host.status().await;
    assert_eq!(session["entries"].as_array().unwrap().len(), 1 + 20 * 2 + 1, "the message, each step, the answer");
    host.close().await;
}

/// rust-only: Stop ends the turn for good and withdraws the messages behind it, so nothing waits for
/// Resume, and the Bot answers the next one (packages/cli/src/bots.ts:909-911, bot-session-service.ts:300-310)
#[tokio::test(flavor = "multi_thread")]
async fn a_stopped_turn_is_over() {
    let tmp = temp_dir();
    let host = Host::open(tmp.path()).await;
    host.script([Reply::Hold, Reply::Say("Three.")]);
    let first = host.say("First");
    host.wait_asked(1).await;
    let second = host.say("Second");
    host.wait_queued(1).await;
    host.stop_bot().await;
    assert_eq!(first.await.unwrap().unwrap()["status"], "dismissed");
    assert_eq!(second.await.unwrap().unwrap()["status"], "dismissed");
    let session = host.status().await;
    assert_eq!((session["status"].as_str(), session["interruptedSubmission"].as_str()), (Some("idle"), None));
    assert!(host.bots.resume_durable(&host.bot_id, None).await.is_err());
    assert_eq!(host.say("Third").await.unwrap().unwrap()["reply"], "Three.");
    host.close().await;
}

/// rust-only: messages sent while the Bot answers wait their turn, in order; a pause holds them until
/// the person resumes, dismisses, or writes again (bot-session-service.ts:1369, 1452)
#[tokio::test(flavor = "multi_thread")]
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
    let _ = host.bots.pause_bot(&host.bot_id, BotPauseOrigin::Cli).await.unwrap();
    // Nobody waits on a message that can't move.
    assert_eq!(first.await.unwrap().unwrap()["status"], "interrupted");
    for held in [second, third] {
        assert_eq!(held.await.unwrap().unwrap()["status"], "queued");
    }
    let _ = host.bots.unpause_bot(&host.bot_id).await.unwrap();
    assert_eq!(host.asked(), 1, "a Bot that was cut off starts nothing");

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
    host.cut_off().await;
    let _ = dropped.await.unwrap().unwrap();
    host.script([Reply::Say("Five.")]);
    assert_eq!(host.say("Fifth").await.unwrap().unwrap()["reply"], "Five.");
    assert_eq!(host.status().await["status"], "idle");
    host.close().await;
}

/// rust-only: Resume goes on from the last finished step with the message's own picture
/// (bot-session-service.ts:1579)
#[tokio::test(flavor = "multi_thread")]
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
    host.cut_off().await;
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
#[tokio::test(flavor = "multi_thread")]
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
        let _scheduler = host.scheduler();
        host.bots.stop().await;

        // What a crash leaves: a message on disk and a fire the scheduler claimed.
        let mut entries = old_exchange("Hello", "Hello", "Hi.").to_vec();
        if answered {
            entries.extend(old_exchange(FIRE, "Write the digest.", "Digest."));
        }
        host.leave_old_session(entries, json!({ "queued": [old_queued("left", "Are you there?")] }));
        let schedules = host.dir.join("schedules.json");
        let mut saved = read_json_value(&schedules, Value::Null).unwrap();
        saved["tasks"][0]["pendingRoutineFires"] = json!([{
            "requestId": FIRE, "fireTime": 1_700_000_000_000_i64, "prompt": "Write the digest.", "name": "Digest",
        }]);
        atomic_json(&schedules, &saved).unwrap();
        let before = host.asked();
        host.script([Reply::Say("Back."), Reply::Say("Digest.")]);

        let serve = host.serve().await;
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
        assert_eq!(runs[0].output, "Digest.", "the answer to the fire, not to the message before it");
        assert_eq!(host.asked() - before, if answered { 1 } else { 2 }, "each message is answered once");
        let sent: Vec<&str> =
            session["entries"].as_array().unwrap().iter().filter_map(|e| e["content"].as_str()).collect();
        let asked = sent.iter().position(|text| *text == "Are you there?").expect("the message was answered");
        assert_eq!(sent.get(asked + 1), Some(&"Back."), "{sent:?}");
        serve.stop().await;
    }
}

/// rust-only: a routine that comes due while the Bot's own turn writes down a charge is not refused for a
/// charge of unknown cost: only one that was never finished is (spending-service.ts, `block`)
#[tokio::test(flavor = "multi_thread")]
async fn a_charge_being_written_refuses_nobody() {
    let tmp = temp_dir();
    let host = Host::open(tmp.path()).await;
    let (bots, bot_id) = (Arc::clone(&host.bots), host.bot_id.clone());
    let charges = std::thread::spawn(move || {
        for _ in 0..60 {
            bots.spending().record_request(&bot_id, None, 0.01, false, Some("api_key")).unwrap();
        }
    });
    while !charges.is_finished() {
        assert_eq!(host.bots.spending().refusal(&host.bot_id, None, Some(FIRE)), Ok(None));
    }
    charges.join().unwrap();
    host.close().await;
}
