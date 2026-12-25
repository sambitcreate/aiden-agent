//! Ending an interrupted reply to another Bot leaves the person's own messages behind it in place
//! (`dismissPaused` in `main/services/bot-runtime/bot-session-service.ts`).

use aiden_bot_runtime::bot_session_service::BotSessionState;
use aiden_e2e::{AppHarness, Options};
use aiden_json::json;

use super::outside_content::{approve_peer, ask, call, create_bot, launch, open, saved_inputs};
use super::pause_and_stop::{asked_model, block_on, running};

const SENDER: &str = "bot-sender";
const RECEIVER: &str = "bot-receiver";
const REQUEST: &str = "Please count every spoon in the kitchen.";
const WAITING: &str = "And which drawer are the forks in?";

fn state(app: &AppHarness) -> BotSessionState {
    let sessions = app.state().services.bots.runtime.sessions.clone();
    block_on(sessions.state(RECEIVER)).expect("the Bot's state")
}

/// `RECEIVER` was answering `SENDER`, with the person's message waiting behind that, when Aiden quit.
fn interrupted_with_a_message_waiting() -> AppHarness {
    let mut app = launch(Options::default().empty());
    create_bot(&app, SENDER);
    create_bot(&app, RECEIVER);
    let pair = approve_peer(&app, SENDER, RECEIVER);
    let _never_finished = app.provider.enqueue_streamed_reply(REQUEST).expect("a reply that hangs");
    open(&mut app, SENDER);
    let message = json!({ "action": "send", "peerId": pair, "kind": "request", "title": "Spoons", "text": REQUEST });
    let answers = ask(&mut app, "Have the spoons counted.", vec![call("message_peer", message)]);
    assert!(answers[0].1.contains("accepted"), "{answers:?}");
    app.wait_until("the other Bot works on it", |a| asked_model(a, RECEIVER, REQUEST));
    app.h.update(|s, _| s.open_bot_route(RECEIVER));
    app.wait_until("its chat opens", |a| {
        let pane = &a.state().bots_ui.chat_pane;
        pane.bot_found && pane.bot_name == RECEIVER && pane.is_running()
    });
    app.fill("bcp-composer", WAITING);
    app.press("Enter");
    app.wait_until("the message waits", |a| {
        let sessions = a.state().services.bots.runtime.sessions.clone();
        let conversation = block_on(sessions.conversation(RECEIVER)).expect("the conversation");
        conversation.submissions_with_status("queued").is_ok_and(|waiting| waiting.len() == 1)
    });

    let mut app = app.relaunch();
    app.h.update(|s, _| s.open_bot_route(RECEIVER));
    app.wait_until("the chat offers Dismiss", |a| a.button("Dismiss").is_some());
    assert!(matches!(state(&app), BotSessionState::Interrupted { .. }));
    assert!(!asked(&app, WAITING));
    app
}

fn asked(app: &AppHarness, words: &str) -> bool {
    app.provider.requests().iter().any(|request| format!("{:?}", request.body).contains(words))
}

/// rust-only: Dismiss ends the reply to the other Bot and that Bot's request, and the person's message gets its
/// answer (main leaves the reply interrupted until Resume)
#[test]
fn dismissing_a_reply_to_another_bot_answers_the_message_behind_it() {
    let mut app = interrupted_with_a_message_waiting();
    app.click_button("Dismiss");
    app.wait_until("the message is answered", |a| asked(a, WAITING) && !running(a, RECEIVER));
    assert_eq!(state(&app), BotSessionState::Idle);
    assert_eq!(saved_inputs(&app, RECEIVER, WAITING).len(), 1);
    assert!(app.button("Dismiss").is_none());
}

/// rust-only: a new message ends that reply too, and comes after the one that waited
#[test]
fn a_new_message_comes_after_the_one_that_waited() {
    let mut app = interrupted_with_a_message_waiting();
    let newest = "Never mind the spoons.";
    app.fill("bcp-composer", newest);
    app.press("Enter");
    app.wait_until("both are answered", |a| asked(a, WAITING) && asked(a, newest) && !running(a, RECEIVER));
    assert_eq!(state(&app), BotSessionState::Idle);
    let requests: Vec<_> = app.provider.requests().iter().map(|request| format!("{:?}", request.body)).collect();
    let first = |words: &str| requests.iter().position(|request| request.contains(words));
    assert!(first(WAITING) < first(newest));
}
