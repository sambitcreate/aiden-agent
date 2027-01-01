//! rust-only: when a turn's files are recorded (`capturePreTurnCheckpoint` before the run and
//! `capturePostTurnCheckpointAndPrune` before the reply is saved, in `llm-client.ts`).

use std::time::Duration;

use aiden_chat_orchestration::reply::assistant_reply;
use aiden_chat_orchestration::service::{OpenTurnCheckpoint, TurnCheckpoints};
use aiden_generation_core::contracts::CancelOrigin;

use super::stopping::SOON;
use super::*;

/// What happened, in order.
type Log = Arc<Mutex<Vec<String>>>;

/// Records turns by name only; `stuck` never finishes the state after one, and the chat `slow`
/// never finishes the one before.
struct Recorder {
    log: Log,
    stuck: bool,
}

struct Open(Log, String, bool);

#[async_trait::async_trait]
impl TurnCheckpoints for Recorder {
    async fn before_turn(&self, chat_id: &str, turn_id: &str) -> Option<Box<dyn OpenTurnCheckpoint>> {
        self.log.lock().unwrap().push(format!("before {chat_id} {turn_id}"));
        if chat_id == "slow" {
            std::future::pending::<()>().await;
        }
        Some(Box::new(Open(self.log.clone(), turn_id.to_owned(), self.stuck)))
    }
}

#[async_trait::async_trait]
impl OpenTurnCheckpoint for Open {
    async fn after_turn(self: Box<Self>) -> Option<Value> {
        self.0.lock().unwrap().push(format!("after {}", self.1));
        if self.2 {
            std::future::pending::<()>().await;
        }
        Some(json!({ "turnId": self.1 }))
    }
}

fn recording(steps: Vec<FauxStep>, stuck: bool) -> (Rig, Log) {
    let log = Log::default();
    let written = log.clone();
    let write = FakeTool::new(
        "write_file",
        Arc::new(move |_| {
            written.lock().unwrap().push("write_file".to_owned());
            Ok(aiden_agent_core::AgentToolResult::text("written"))
        }),
    );
    let rig = rig(steps, vec![Arc::new(write)]);
    drop(rig.service.clone().with_turn_checkpoints(Arc::new(Recorder { log: log.clone(), stuck })));
    (rig, log)
}

fn write(id: &str) -> FauxStep {
    FauxStep::Reply(tool_reply(&[(id, "write_file", json!({}))]))
}

#[tokio::test(start_paused = true)]
async fn a_turn_is_recorded_once_before_its_first_tool_and_once_after_its_last() {
    let (mut rig, log) = recording(vec![write("a"), write("b"), text("Done."), text("Again.")], false);
    rig.start("s1", "chat-1", "go").await.unwrap();
    // A turn that already shows takes what the person sends, so nothing is left to wait for.
    assert_eq!(log.lock().unwrap().first().map(String::as_str), Some("before chat-1 s1"));
    let (_, end) = rig.until_end().await;
    assert_eq!(*log.lock().unwrap(), ["before chat-1 s1", "write_file", "write_file", "after s1"]);
    assert_eq!(end.turn_checkpoint, Some(json!({ "turnId": "s1" })));
    let reply = assistant_reply("reply", &end, None, 5.0);
    assert_eq!(reply.get("turnCheckpoint"), end.turn_checkpoint.as_ref());

    rig.start("s2", "chat-1", "again").await.unwrap();
    assert_eq!(rig.until_end().await.1.turn_checkpoint, Some(json!({ "turnId": "s2" })));
}

#[tokio::test(start_paused = true)]
async fn a_stopped_turn_is_recorded_too() {
    let (mut rig, log) = recording(vec![write("a"), FauxStep::Hang("Half".to_owned())], false);
    rig.start("s1", "chat-1", "go").await.unwrap();
    rig.until(|b| matches!(b, GenerationEventBody::Delta { delta, .. } if !delta.as_ref().is_empty())).await;
    rig.stop("s1", "doc-1", CancelOrigin::UserStop);
    let (_, end) = rig.until_end().await;
    assert!(end.cancelled);
    assert_eq!(end.turn_checkpoint, Some(json!({ "turnId": "s1" })));
    assert_eq!(*log.lock().unwrap(), ["before chat-1 s1", "write_file", "after s1"]);
}

/// `wasCancelled` and `timeline.finish` in `llm-client.ts` come before the recording.
#[tokio::test(start_paused = true)]
async fn a_stop_while_a_finished_turn_is_recorded_leaves_the_reply_complete() {
    let (mut rig, log) = recording(vec![text("All of it.")], true);
    let deleting = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let asked = deleting.clone();
    drop(rig.service.clone().with_is_chat_deleting(Arc::new(move |_| asked.load(std::sync::atomic::Ordering::SeqCst))));
    rig.start("s1", "chat-1", "go").await.unwrap();
    while log.lock().unwrap().len() < 2 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    rig.stop("s1", "doc-1", CancelOrigin::UserStop);
    deleting.store(true, std::sync::atomic::Ordering::SeqCst);
    let (_, end) = rig.until_end().await;
    assert_eq!((content(&end).as_str(), end.cancelled, end.cancellation_origin), ("All of it.", false, None));
    let timeline = end.timeline_snapshot.unwrap();
    assert_eq!(timeline.get("status").and_then(Value::as_str), Some("completed"));
}

/// A folder that takes long holds up its own chat only, and a Stop does not wait for it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_ends_the_recording_before_the_turn() {
    let (mut rig, log) = recording(vec![text("From the other chat.")], false);
    let slow = rig.send_start("s-slow", "slow", Object::new());
    while log.lock().unwrap().is_empty() {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    rig.start("s-other", "chat-1", "go").await.unwrap();
    assert_eq!(content(&rig.until_end().await.1), "From the other chat.");

    rig.stop("s-slow", "doc-1", CancelOrigin::UserStop);
    tokio::time::timeout(SOON, slow).await.expect("the start is answered").unwrap().unwrap();
    let (_, end) = tokio::time::timeout(SOON, rig.until_end()).await.expect("the turn ends");
    assert!(end.cancelled);
    assert_eq!((end.turn_checkpoint, rig.model.call_count()), (None, 1));
}

/// The end of a reply is saved within the quit's own grace, however long Git takes.
#[tokio::test(start_paused = true)]
async fn a_quit_does_not_wait_for_a_recording_that_does_not_end() {
    let (mut rig, log) = recording(vec![text("All of it.")], true);
    rig.start("s1", "chat-1", "go").await.unwrap();
    while log.lock().unwrap().len() < 2 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(rig.service.is_busy("chat-1"), "the chat takes no other turn yet");
    assert!(rig.service.shutdown(SOON).await);
    let (_, end) = rig.until_end().await;
    assert_eq!((content(&end).as_str(), end.turn_checkpoint), ("All of it.", None));
}

/// A chat being deleted waits for its turn to end, and its refs go anyway.
#[tokio::test(start_paused = true)]
async fn a_deleted_chats_turn_ends_without_its_recording() {
    let (mut rig, log) = recording(vec![text("All of it.")], true);
    let deleting = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let asked = deleting.clone();
    drop(rig.service.clone().with_is_chat_deleting(Arc::new(move |_| asked.load(std::sync::atomic::Ordering::SeqCst))));
    rig.start("s1", "chat-1", "go").await.unwrap();
    while log.lock().unwrap().len() < 2 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    deleting.store(true, std::sync::atomic::Ordering::SeqCst);
    let started = tokio::time::Instant::now();
    assert_eq!(rig.until_end().await.1.turn_checkpoint, None);
    assert!(started.elapsed() < Duration::from_millis(200));
}

/// `aiden serve` registers no recorder.
#[tokio::test(start_paused = true)]
async fn without_a_recorder_nothing_is_recorded() {
    let mut rig = rig(vec![text("Done.")], Vec::new());
    rig.start("s1", "chat-1", "go").await.unwrap();
    let (_, end) = rig.until_end().await;
    assert_eq!(end.turn_checkpoint, None);
    assert_eq!(assistant_reply("reply", &end, None, 5.0).get("turnCheckpoint"), None);
}
