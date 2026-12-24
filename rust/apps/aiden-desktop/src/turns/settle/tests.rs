//! What a turn leaves behind when its reply was saved, was not saved, or showed pictures and visuals.

use std::sync::Arc;
use std::time::Duration;

use aiden_chat_orchestration::PostTurnSettlementTaskOptions;
use aiden_chats::generative_ui_store::{ChatHtmlArtifact, StageHtmlInput};
use aiden_chats::store::{AppendMeta, NewChat};
use aiden_composer_core::queue::QueuedChatMessage;
use aiden_fake_provider::FakeProvider;
use aiden_generation_core::contracts::{GenerationEnd, GenerationEvent, GenerationEventBody};
use aiden_json::{Value, json};
use aiden_remote_host::host_runs::HostRunRead;
use aiden_remote_server::run_records::RunRecordOrigin;
use tokio::sync::{Notify, oneshot};

use crate::app::{App, AppEvent, UiEvent, owner};
use crate::schedule_runtime::TurnFinish;
use crate::turns::post_turn::{HTML_ARTIFACT_COMMIT_LABEL, delete_chat_entry, saved_reply_settlement};
use crate::turns::recovery::{
    IMAGE_RECOVERY_PENDING_COPY_MESSAGE, IMAGE_RECOVERY_PENDING_SEND_MESSAGE, guard_image_recovery_copy,
    guard_image_recovery_send, image_recovery_state,
};
use crate::turns::tests::test_app_prepared;
use crate::turns::{LiveTurn, queue};

const CHAT: &str = "chat-settles";
const STREAM: &str = "stream-settles";

fn create_chat(app: &App) {
    let chat = NewChat {
        id: Some(CHAT.to_owned()),
        provider_id: Some("fake-lm".to_owned()),
        model: Some("fake-model".to_owned()),
        ..NewChat::default()
    };
    app.services.chats.create(chat).expect("create the chat");
}

/// A run that is about to end, with a follow-up queued behind it and a scheduled task waiting for it.
fn run_about_to_end(app: &mut App) -> oneshot::Receiver<TurnFinish> {
    app.services.run_records.begin(STREAM, CHAT, RunRecordOrigin::Renderer);
    app.turns.live.insert(
        CHAT.to_owned(),
        LiveTurn {
            chat_id: CHAT.to_owned(),
            stream_id: Some(STREAM.to_owned()),
            provider_id: "fake-lm".to_owned(),
            model: "fake-model".to_owned(),
            ..LiveTurn::default()
        },
    );
    queue::queue_row(app, CHAT, QueuedChatMessage::text("q-1", "And then this")).expect("queue a follow-up");
    let (finished, run) = oneshot::channel();
    app.scheduled.runtime.follow_turn(CHAT, "task-1".to_owned(), STREAM.to_owned(), finished);
    run
}

fn ends(app: &mut App, body: GenerationEventBody) {
    app.apply_generation(GenerationEvent { owner: owner(), stream_id: STREAM.to_owned(), body });
}

fn answer(text: &str, cancelled: bool) -> GenerationEnd {
    GenerationEnd { content: Some(text.into()), cancelled, ..GenerationEnd::default() }
}

/// How the run's journal ended, as a paired device reads it.
fn journal_end(app: &App) -> (String, Value) {
    let journal = Arc::clone(app.services.run_records.journal().expect("the Remote journal"));
    let HostRunRead::Events { events, .. } = journal.read(STREAM, 0.0, None, false).expect("read the run") else {
        panic!("a short run keeps every event")
    };
    let last = events.last().expect("a last event");
    assert!(last.terminal, "the run ended: {last:?}");
    (last.r#type.as_str().to_owned(), Value::Object(last.payload.clone()))
}

const UNSAVED: &str = "The response completed but could not be saved: local storage failed";

/// rust-only: a finished run whose reply cannot be saved fails everywhere it is waited for
/// (`llm-client.ts` sends `chat:error` for `persisted.error`).
#[test]
fn an_answer_that_cannot_be_saved_is_a_failed_run() {
    let provider = FakeProvider::start().expect("fake provider");
    let (mut app, _dir) = test_app_prepared(&provider, |_| {});
    // The store has no such chat, so the append is refused.
    let mut run = run_about_to_end(&mut app);
    ends(&mut app, GenerationEventBody::Done(answer("Forty-two.", false)));

    assert_eq!(journal_end(&app).0, "error", "a paired device does not read it as done");
    let finish = run.try_recv().expect("the scheduled run hears about it");
    assert_eq!((finish.error.as_deref(), finish.cancelled), (Some(UNSAVED), false));
    assert_eq!(app.turns.turn_errors.get(CHAT).map(String::as_str), Some(UNSAVED), "the chat says so");
    assert!(queue::paused(&mut app, CHAT), "the follow-up waits for the person");
    assert_eq!(app.queue.rows(CHAT).len(), 1);
}

#[test]
fn a_failed_run_whose_reply_cannot_be_saved_reports_both() {
    let provider = FakeProvider::start().expect("fake provider");
    let (mut app, _dir) = test_app_prepared(&provider, |_| {});
    let mut run = run_about_to_end(&mut app);
    let mut end = answer("Half an ans", false);
    end.provider_failure = Some(json!({ "version": 1, "code": "overloaded", "retryable": true }));
    ends(&mut app, GenerationEventBody::Error { message: "The provider is overloaded.".to_owned(), end });

    let both = "The provider is overloaded. The partial response could not be saved: local storage failed";
    assert_eq!(run.try_recv().expect("the scheduled run").error.as_deref(), Some(both));
    assert_eq!(app.turns.turn_errors.get(CHAT).map(String::as_str), Some(both));
    assert_eq!(journal_end(&app).0, "error");
}

#[test]
fn a_stopped_run_is_stopped_whether_or_not_its_reply_was_saved() {
    let provider = FakeProvider::start().expect("fake provider");
    let (mut app, _dir) = test_app_prepared(&provider, |_| {});
    let mut run = run_about_to_end(&mut app);
    ends(&mut app, GenerationEventBody::Done(answer("Half an ans", true)));
    let unsaved = "Generation stopped, and the partial response could not be saved: local storage failed";
    let finish = run.try_recv().expect("the scheduled run");
    assert_eq!((finish.error.as_deref(), finish.cancelled), (Some(unsaved), true));
    assert_eq!(journal_end(&app).0, "cancelled");

    let (mut app, _dir) = test_app_prepared(&provider, |_| {});
    create_chat(&app);
    let mut run = run_about_to_end(&mut app);
    ends(&mut app, GenerationEventBody::Done(answer("Half an ans", true)));
    let finish = run.try_recv().expect("the scheduled run");
    assert_eq!((finish.error, finish.cancelled), (None, true));
    assert_eq!(journal_end(&app).0, "cancelled", "a paired device reads a stopped run as stopped");
    assert!(!app.turns.turn_errors.contains_key(CHAT));
}

#[test]
fn an_answer_that_was_saved_is_done_everywhere() {
    let provider = FakeProvider::start().expect("fake provider");
    let (mut app, _dir) = test_app_prepared(&provider, |_| {});
    create_chat(&app);
    let mut run = run_about_to_end(&mut app);
    ends(&mut app, GenerationEventBody::Done(answer("Forty-two.", false)));
    let finish = run.try_recv().expect("the scheduled run");
    assert_eq!((finish.content.as_str(), finish.error, finish.cancelled), ("Forty-two.", None, false));
    let (kind, payload) = journal_end(&app);
    assert_eq!(kind, "done");
    let saved = app.services.chats.get(CHAT).unwrap().expect("the chat");
    let reply = saved.get("messages").and_then(Value::as_array).and_then(|all| all.last()).cloned().expect("the reply");
    assert_eq!(payload.get("messageId"), reply.get("id"));
    assert!(!queue::paused(&mut app, CHAT), "the follow-up goes out next");
}

const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScL2aQAAAABJRU5ErkJggg==";

/// rust-only: the settlement carries the reply as the chat store keeps it (`chatTurnSettlement`
/// reads the saved chat), so a picture is a reference and never megabytes on every device's stream.
#[test]
fn a_settlement_holds_no_picture_bytes() {
    let provider = FakeProvider::start().expect("fake provider");
    let (app, _dir) = test_app_prepared(&provider, |_| {});
    create_chat(&app);
    let picture = json!({ "id": "img_1", "name": "chart.png", "mimeType": "image/png", "kind": "image", "size": 70, "data": PNG });
    let reply = json!({ "id": "a_1", "role": "assistant", "content": "The chart", "createdAt": 1_767_225_600_100.0, "attachments": [picture] });
    let persisted = app.services.chats.append_message(CHAT, &reply, AppendMeta::default()).expect("save the reply");
    let settlement = saved_reply_settlement(&persisted, "a_1", None);
    let sent = Value::Object(settlement.to_object());
    let shown = sent
        .get("message")
        .and_then(|message| message.get("attachments"))
        .and_then(Value::as_array)
        .and_then(|all| all.first())
        .unwrap_or_else(|| panic!("the reply's picture: {sent:?}"));
    assert_eq!(shown.get("name").and_then(Value::as_str), Some("chart.png"));
    assert!(shown.get("sha256").is_some(), "it names the stored bytes: {shown:?}");
    assert!(!aiden_json::to_string(&sent).contains(PNG), "the bytes stay in the store");
}

const HTML: &str = "<p>Weekly total</p>";

fn html_artifact(media_id: &str) -> ChatHtmlArtifact {
    ChatHtmlArtifact {
        id: media_id.to_owned(),
        title: "Weekly total".to_owned(),
        mime_type: "text/html".to_owned(),
        size: HTML.len() as u64,
        media_id: media_id.to_owned(),
    }
}

/// `render_artifact` staged a page during a turn.
fn stage_page(app: &App, media_id: &str) {
    let artifact = html_artifact(media_id);
    let page =
        StageHtmlInput { chat_id: CHAT, generation_id: "gen-1", model: Some("fake-model"), artifact, html: HTML };
    app.services.extensions.generative_ui_artifacts().stage(page).expect("stage the page");
}

/// rust-only: `unresolvedGuiArtifactMessage` (main/ipc/chats.ts) covers HTML visuals as well as
/// images: a page no reply took over blocks the chat, one whose commit is only queued does not, and
/// one a saved reply holds is settled on the spot.
#[test]
fn a_staged_page_no_reply_took_over_blocks_the_chat() {
    let provider = FakeProvider::start().expect("fake provider");
    let (app, _dir) = test_app_prepared(&provider, |_| {});
    create_chat(&app);
    let pages = Arc::clone(app.services.extensions.generative_ui_artifacts());

    // Its commit only waits its turn: nothing to recover, and the next message waits for it.
    stage_page(&app, "media-queued");
    let store = Arc::clone(&pages);
    app.services.post_turn_settlement.enqueue(
        CHAT,
        HTML_ARTIFACT_COMMIT_LABEL,
        Arc::new(move || {
            let store = Arc::clone(&store);
            Box::pin(async move {
                tokio::time::sleep(Duration::from_millis(50)).await;
                store.commit(CHAT, &["media-queued"]).map_err(|error| error.to_string())
            })
        }),
        PostTurnSettlementTaskOptions::default(),
    );
    assert!(!image_recovery_state(&app, CHAT).pending, "a queued commit is no recovery error");
    guard_image_recovery_send(&app, CHAT).expect("the next message goes out once the commit is done");
    assert!(!pages.has_pending(CHAT).unwrap());

    // A saved reply holds it, but its commit never ran.
    stage_page(&app, "media-saved");
    let reply = json!({
        "id": "a_1", "role": "assistant", "content": "Here it is", "createdAt": 1_767_225_600_100.0,
        "htmlArtifacts": [html_artifact("media-saved").to_value()]
    });
    app.services.chats.append_message(CHAT, &reply, AppendMeta::default()).expect("save the reply");
    guard_image_recovery_copy(&app, CHAT).expect("the page is in the chat, so the copy has it");
    assert!(!pages.has_pending(CHAT).unwrap(), "it was committed");

    // No reply holds this one.
    stage_page(&app, "media-lost");
    assert!(image_recovery_state(&app, CHAT).pending);
    assert_eq!(guard_image_recovery_send(&app, CHAT), Err(IMAGE_RECOVERY_PENDING_SEND_MESSAGE.to_owned()));
    assert_eq!(guard_image_recovery_copy(&app, CHAT), Err(IMAGE_RECOVERY_PENDING_COPY_MESSAGE.to_owned()));
    assert!(pages.has_pending(CHAT).unwrap(), "a refused send keeps the page for recovery");
}

/// Runs the window's queued work until the deletion that waited for `CHAT`'s post-turn work is through.
fn finish_deferred_delete(app: &mut App) {
    loop {
        let event = app.services.events.recv_timeout(Duration::from_secs(10)).expect("the deletion goes on");
        if let UiEvent::App(AppEvent::WindowTask(task)) = event {
            task.run(app);
            return;
        }
    }
}

/// Post-turn work for `CHAT` that ends when it is told to.
fn queue_held_work(app: &App) -> Arc<Notify> {
    let release = Arc::new(Notify::new());
    let gate = Arc::clone(&release);
    app.services.post_turn_settlement.enqueue(
        CHAT,
        "test-held-work",
        Arc::new(move || {
            let gate = Arc::clone(&gate);
            Box::pin(async move {
                gate.notified().await;
                Ok(())
            })
        }),
        PostTurnSettlementTaskOptions::default(),
    );
    release
}

/// rust-only: `chatDeletionGate.begin` runs before `drainPostTurnSettlement` (main/ipc/chats.ts
/// `chats:delete`), so nothing slips into a chat while its queued work still runs.
#[test]
fn a_chat_is_closed_while_its_deletion_waits_and_opens_again_if_it_fails() {
    let provider = FakeProvider::start().expect("fake provider");
    let (mut app, _dir) = test_app_prepared(&provider, |_| {});
    create_chat(&app);

    // The deletion fails once the wait is over: the chat is open again.
    let release = queue_held_work(&app);
    delete_chat_entry(&mut app, CHAT).expect("the window does not wait");
    assert!(app.services.deleting_chats.is_deleting(CHAT));
    assert_eq!(app.start_turn_with(CHAT, "One more thing", Vec::new()), Err("This chat is being deleted.".to_owned()));
    assert!(delete_chat_entry(&mut app, CHAT).is_err(), "a second delete is refused");
    app.turns.live.insert(CHAT.to_owned(), LiveTurn::default());
    release.notify_one();
    finish_deferred_delete(&mut app);
    assert!(app.services.chats.get(CHAT).unwrap().is_some(), "a chat with a run is kept");
    assert!(!app.services.deleting_chats.is_deleting(CHAT), "and it takes messages again");

    app.turns.live.remove(CHAT);
    let release = queue_held_work(&app);
    delete_chat_entry(&mut app, CHAT).expect("the window does not wait");
    release.notify_one();
    finish_deferred_delete(&mut app);
    assert!(app.services.chats.get(CHAT).unwrap().is_none(), "the chat is gone");
    assert!(!app.services.deleting_chats.is_deleting(CHAT));
}
