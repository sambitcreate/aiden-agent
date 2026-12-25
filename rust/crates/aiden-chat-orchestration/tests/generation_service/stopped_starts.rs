//! rust-only: what a turn's start answers when the turn is over before the answer is read: one
//! stopped while it was prepared gets no title (`if (started) startTitle(...)`,
//! `chat-generation-start.ts:20-28`), and one that ended holds up no other.

use std::time::Duration;

use aiden_chat_orchestration::generation::remote_start::RemoteGenerationStart;
use aiden_chat_orchestration::generation::start::{ChatGenerationStartParams, start_generation_and_maybe_title};
use aiden_chat_orchestration::title::{
    ChatTitleService, ChatTitleServiceDeps, ChatTitleStore, UnavailableFoundationModels,
};
use aiden_chat_orchestration::{ChatTurnAdmission, ChatTurnAdmissionOptions};
use aiden_generation_core::contracts::CancelOrigin;

use super::stopping::{SOON, silent_rig};
use super::*;

/// Reports the chats a title is made for; it has none of them, so nothing further happens.
struct AskedTitles(mpsc::UnboundedSender<String>);

impl ChatTitleStore for AskedTitles {
    fn get_with_image_references(&self, id: &str) -> Result<Option<Object>, String> {
        self.0.send(id.to_owned()).ok();
        Ok(None)
    }
    fn read_image(&self, _sha256: &str, _size: u64) -> Option<Vec<u8>> {
        None
    }
    fn replace_auto_title(
        &self,
        _id: &str,
        _expected_seed: &str,
        _title: &str,
        _first_user_message_id: Option<&str>,
    ) -> Result<Option<Object>, String> {
        Ok(None)
    }
    fn replace_title_if_unchanged(&self, _id: &str, _expected: &str, _title: &str) -> Result<Option<Object>, String> {
        Ok(None)
    }
}

struct NoUsage;

impl UsageRecorder for NoUsage {
    fn record(&self, _usage: &ResponseUsage) {}
}

fn asked_titles() -> (ChatTitleService, mpsc::UnboundedReceiver<String>) {
    let (asked, asks) = mpsc::unbounded_channel();
    let service = ChatTitleService::new(ChatTitleServiceDeps {
        chat_store: Arc::new(AskedTitles(asked)),
        title_provider_id: Arc::new(|| None),
        foundation_models: Arc::new(UnavailableFoundationModels),
        apple_foundation_models: Arc::new(|| false),
        resolve_model_runtime: Arc::new(|_: &str, _: &str, _: &str| Err("no title model".to_owned())),
        usage: Arc::new(NoUsage),
        broadcast_metadata_updated: Arc::new(|_| {}),
        log_warn: Arc::new(|_: &str, _: &str, _: &str| {}),
        now_ms: Arc::new(|| 0.0),
        timeout: Duration::from_secs(1),
    });
    (service, asks)
}

/// A paired device's first turn in `chat`, as both hosts start it.
fn phone_start(rig: &Rig, chat: &str, titles: &ChatTitleService) -> (RemoteGenerationStart, ChatGenerationStartParams) {
    let admission = ChatTurnAdmission::new(ChatTurnAdmissionOptions::default());
    let lease = admission.try_begin(chat, "turn-1", "phone-doc", false).expect("lease");
    lease.settle_async_work(false).expect("the message is saved");
    let turn = StartTurnParams {
        chat_id: chat.to_owned(),
        provider_id: "faux".to_owned(),
        model: "faux".to_owned(),
        thinking_level: None,
        content: JsString::from("hello"),
        attachments: Vec::new(),
        turn_id: Some("turn-1".to_owned()),
        visible_message_id: None,
        extra: Object::new(),
    };
    let start = RemoteGenerationStart::new(
        admission,
        lease,
        rig.commands.clone(),
        owner("remote:phone"),
        turn,
        chat.to_owned(),
        "turn-1".to_owned(),
        "phone-doc".to_owned(),
    );
    let params = ChatGenerationStartParams {
        chat_id: chat.to_owned(),
        workspace_id: "default".to_owned(),
        provider_id: "faux".to_owned(),
        model: "faux".to_owned(),
    };
    (start.with_titles(Some(titles.clone())), params)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_first_turn_stopped_while_it_was_starting_asks_for_no_title() {
    let (mut rig, mut connects) = silent_rig(vec![text("Hi.")]);
    let (titles, mut asks) = asked_titles();

    let (slow, params) = phone_start(&rig, "slow", &titles);
    let starting = start_generation_and_maybe_title(&slow, "s-slow", &params);
    let stopping = async {
        connects.recv().await.unwrap();
        rig.stop("s-slow", "remote:phone", CancelOrigin::UserStop);
    };
    let both = async { tokio::join!(starting, stopping) };
    let (accepted, ()) = tokio::time::timeout(SOON, both).await.expect("the Stop ends the start");
    assert!(accepted, "the phone's turn was accepted; its stream says that it was stopped");
    tokio::time::timeout(SOON, rig.until_end()).await.expect("the turn ends");
    assert!(rig.model.requests().is_empty());

    // The next chat's first turn begins, so its title is the only one asked for.
    let (quick, params) = phone_start(&rig, "quick", &titles);
    assert!(start_generation_and_maybe_title(&quick, "s-quick", &params).await);
    assert_eq!(tokio::time::timeout(SOON, asks.recv()).await.expect("a title"), Some("quick".to_owned()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_turn_that_ended_before_its_start_was_read_does_not_hold_up_the_chats_next_one() {
    let mut rig = rig(vec![text("One."), text("Two.")], Vec::new());
    let (read, reading) = std::sync::mpsc::channel::<()>();
    assert!(rig.commands.send(AgentCommand::StartTurn {
        stream_id: "s1".to_owned(),
        owner: owner("doc-1"),
        params: Box::new(StartTurnParams {
            chat_id: "chat-1".to_owned(),
            provider_id: "faux".to_owned(),
            model: "faux".to_owned(),
            thinking_level: None,
            content: JsString::from("first"),
            attachments: Vec::new(),
            turn_id: None,
            visible_message_id: None,
            extra: Object::new(),
        }),
        // The host reads the answer late: the turn is over by then.
        reply: Box::new(move |_| {
            reading.recv_timeout(SOON).ok();
        }),
    }));
    let (_, first) = tokio::time::timeout(SOON, rig.until_end()).await.expect("the first turn ends");
    assert_eq!(content(&first), "One.");
    while rig.service.is_busy("chat-1") {
        tokio::task::yield_now().await;
    }
    let next = rig.start("s2", "chat-1", "second").await;
    read.send(()).ok();
    next.expect("the chat is free");
    assert_eq!(content(&rig.until_end().await.1), "Two.");
}
