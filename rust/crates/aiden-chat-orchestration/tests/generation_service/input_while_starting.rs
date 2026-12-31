//! rust-only: what a person sends while the files are recorded before a turn
//! (`capturePreTurnCheckpoint` in `llm-client.ts`), so before the run takes any input. main refuses
//! it as `run_not_active` then: its window asks again (`admitRunInputOnceStarted`), its phones are
//! told that the run already finished.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use aiden_chat_orchestration::service::{OpenTurnCheckpoint, RUN_START_WAIT, RunInputStart, TurnCheckpoints};
use aiden_chat_orchestration::{ChatRunInputAdmissionResult, RunInputRejectionReason};
use aiden_generation_core::contracts::CancelOrigin;

use super::stopping::SOON;
use super::*;

const CHAT: &str = "chat-1";

/// Records nothing until it is let go.
#[derive(Default)]
struct Held {
    asked: AtomicBool,
    release: Notify,
}

#[async_trait::async_trait]
impl TurnCheckpoints for Held {
    async fn before_turn(&self, _chat_id: &str, _turn_id: &str) -> Option<Box<dyn OpenTurnCheckpoint>> {
        self.asked.store(true, Ordering::SeqCst);
        self.release.notified().await;
        None
    }
}

struct Starting {
    rig: Rig,
    held: Arc<Held>,
    chats: Arc<ChatStore>,
    /// The chats whose snooze and authorship a person's message changed.
    wrote: Arc<Mutex<Vec<String>>>,
    receipt: oneshot::Receiver<Result<StartReceipt, AgentCommandError>>,
    _dir: tempfile::TempDir,
}

/// A turn whose files are being recorded.
async fn starting(steps: Vec<FauxStep>) -> Starting {
    let rig = rig(steps, Vec::new());
    let dir = tempfile::tempdir().unwrap();
    let chats = Arc::new(ChatStore::new(dir.path(), ChatStoreOptions::default()));
    let named = |value: &str| Some(value.to_owned());
    chats
        .create(NewChat { id: named(CHAT), provider_id: named("faux"), model: named("faux"), ..NewChat::default() })
        .unwrap();
    let (held, wrote) = (Arc::new(Held::default()), Arc::new(Mutex::new(Vec::new())));
    let heard = wrote.clone();
    drop(rig.service.clone().with_chat_store(chats.clone()).with_turn_checkpoints(held.clone()).with_on_person_wrote(
        Arc::new(move |chat| {
            heard.lock().unwrap().push(chat.to_owned());
            Ok(())
        }),
    ));
    let receipt = rig.send_start("s1", CHAT, Object::new());
    while !held.asked.load(Ordering::SeqCst) {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    Starting { rig, held, chats, wrote, receipt, _dir: dir }
}

fn input(mode: ChatRunInputMode, text: &str) -> ChatRunInputAdmissionRequest {
    ChatRunInputAdmissionRequest {
        chat_id: Some(CHAT.to_owned()),
        owner_document_id: Some("doc-1".to_owned()),
        ..ChatRunInputAdmissionRequest::new("s1", mode, text)
    }
}

impl Starting {
    /// What a paired phone's request does: it waits for the run, then sends.
    async fn phone_sends(
        &self,
        mode: ChatRunInputMode,
        text: &str,
    ) -> tokio::task::JoinHandle<ChatRunInputAdmissionResult> {
        let (service, request) = (self.rig.service.clone(), input(mode, text));
        let sent = tokio::spawn(async move {
            let _turn = service.wait_for_run_start("s1", RUN_START_WAIT).await;
            service.admit_run_input(request).await.unwrap()
        });
        // Long enough to stand in line.
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert!(!sent.is_finished(), "{text}: the run takes no input yet");
        sent
    }

    fn saved(&self) -> Vec<String> {
        let chat = self.chats.get(CHAT).unwrap().unwrap();
        let messages = chat.get("messages").and_then(Value::as_array).cloned().unwrap_or_default();
        messages.iter().filter_map(|message| message.get("content")?.as_str().map(str::to_owned)).collect()
    }
}

fn not_active() -> ChatRunInputAdmissionResult {
    ChatRunInputAdmissionResult::refused(RunInputRejectionReason::RunNotActive, false, None)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_a_phone_sends_while_the_files_are_recorded_reaches_the_run_in_order() {
    let release = Arc::new(Notify::new());
    let first = FauxStep::Gated(release.clone(), text_reply("First."));
    let mut turn = starting(vec![first, text("2"), text("3"), text("4"), text("5"), text("6")]).await;
    let steer = turn.phone_sends(ChatRunInputMode::Steer, "Keep it short.").await;
    let follow_up = turn.phone_sends(ChatRunInputMode::Queue, "Then list the files.").await;
    let second_steer = turn.phone_sends(ChatRunInputMode::Steer, "In English.").await;
    // The window asks again by itself, so it is told at once and nothing is saved.
    let window = turn.rig.service.admit_run_input(input(ChatRunInputMode::Steer, "Shorter.")).await.unwrap();
    assert_eq!((window, turn.saved().len()), (not_active(), 0));
    let second = turn.rig.start("s2", CHAT, "another").await;
    assert!(matches!(second, Err(AgentCommandError::Busy)), "{second:?}");

    turn.held.release.notify_one();
    for sent in [steer, follow_up, second_steer] {
        let result = tokio::time::timeout(SOON, sent).await.expect("answered").unwrap();
        assert!(result.admitted && result.committed, "{result:?}");
    }
    assert_eq!(turn.saved(), ["Keep it short.", "Then list the files.", "In English."]);
    assert_eq!(*turn.wrote.lock().unwrap(), [CHAT, CHAT, CHAT], "each one is the person writing");
    let window = turn.rig.service.admit_run_input(input(ChatRunInputMode::Steer, "Shorter.")).await.unwrap();
    assert!(window.admitted, "{window:?}");

    release.notify_one();
    turn.rig.until_end().await;
    let asked: Vec<String> = turn.rig.model.requests().last().unwrap().iter().map(llm_text).collect();
    for sent in ["Keep it short.", "Then list the files.", "In English.", "Shorter."] {
        assert!(asked.iter().any(|text| text.contains(sent)), "{sent}: {asked:?}");
    }
    assert!(turn.receipt.await.unwrap().is_ok());
}

/// The chat keeps nothing the run will not answer, and the phone keeps its draft.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_while_the_files_are_recorded_answers_the_waiting_input_at_once() {
    let mut turn = starting(vec![text("Never.")]).await;
    let steer = turn.phone_sends(ChatRunInputMode::Steer, "Keep it short.").await;
    turn.rig.stop("s1", "doc-1", CancelOrigin::UserStop);
    let refused = tokio::time::timeout(SOON, steer).await.expect("answered").unwrap();
    assert!(!refused.admitted && !refused.committed, "{refused:?}");
    let (_, end) = tokio::time::timeout(SOON, turn.rig.until_end()).await.expect("the turn ends");
    assert!(end.cancelled);
    assert_eq!((turn.saved().len(), turn.wrote.lock().unwrap().len()), (0, 0));
    let over = turn.rig.service.wait_for_run_start("s1", RUN_START_WAIT).await;
    assert!(matches!(over, RunInputStart::Asked(None)), "a run that is over is not waited for");
}

/// Input that comes when the run has begun, but before the waiting one is saved, does not overtake it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn input_that_comes_as_the_run_begins_stands_behind_the_waiting_one() {
    let first = FauxStep::Gated(Arc::new(Notify::new()), text_reply("First."));
    let turn = starting(vec![first]).await;
    let service = turn.rig.service.clone();
    let waiting = tokio::spawn(async move { service.wait_for_run_start("s1", RUN_START_WAIT).await });
    tokio::time::sleep(Duration::from_millis(60)).await;
    turn.held.release.notify_one();
    let RunInputStart::Asked(Some(place)) = tokio::time::timeout(SOON, waiting).await.unwrap().unwrap() else {
        panic!("the waiting input has its place");
    };
    let service = turn.rig.service.clone();
    let mut later = tokio::spawn(async move { service.wait_for_run_start("s1", RUN_START_WAIT).await });
    assert!(tokio::time::timeout(Duration::from_millis(100), &mut later).await.is_err(), "it waits for its turn");
    drop(place);
    let later = tokio::time::timeout(SOON, later).await.unwrap().unwrap();
    assert!(matches!(later, RunInputStart::Asked(Some(_))));
}

/// An answer would be kept for the phone's request, and the same words would get it again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_run_that_takes_too_long_to_start_is_told_apart_from_one_that_is_over() {
    let mut turn = starting(vec![text("Late.")]).await;
    let waited = turn.rig.service.wait_for_run_start("s1", Duration::from_millis(60)).await;
    assert!(matches!(waited, RunInputStart::StillStarting), "{waited:?}");
    turn.held.release.notify_one();
    tokio::time::timeout(SOON, turn.rig.until_end()).await.expect("the turn ends");
}
