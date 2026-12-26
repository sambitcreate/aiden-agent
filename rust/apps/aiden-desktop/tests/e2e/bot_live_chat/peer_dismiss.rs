//! Ending an interrupted reply to another Bot leaves the person's own messages behind it in place
//! (`dismissPaused` in `main/services/bot-runtime/bot-session-service.ts`).

use aiden_bot_runtime::bot_session_service::BotSessionState;
use aiden_bot_runtime::live_projection::BOT_PEER_MESSAGE_ENTRY_KIND;
use aiden_e2e::{AppHarness, Options, ToolScenario};
use aiden_json::json;

use super::hooks::{folder, of, save_hook};
use super::outside_content::{approve_peer, ask, call, create_bot, launch, open, saved_inputs};
use super::pause_and_stop::{block_on, running};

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
    // Held in a step, not in a request to the model: the cost of a request that was cut off can be unknown, and
    // then the person is asked about that first.
    let started = folder(&app, RECEIVER).join("started");
    save_hook(&app, of(RECEIVER), "PreToolUse", None, held(&started));
    app.provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: REQUEST.to_owned(),
            calls: vec![call("bot_recall", json!({ "query": "spoons" }))],
            final_text: "Counted.".to_owned(),
        })
        .expect("scripted reply");
    open(&mut app, SENDER);
    let message = json!({ "action": "send", "peerId": pair, "kind": "request", "title": "Spoons", "text": REQUEST });
    let answers = ask(&mut app, "Have the spoons counted.", vec![call("message_peer", message)]);
    assert!(answers[0].1.contains("accepted"), "{answers:?}");
    app.wait_until("the other Bot works on it", |_| started.exists());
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

fn held(started: &std::path::Path) -> serde_json::Value {
    let wait = format!("touch '{}'; exec sleep 60", started.display());
    serde_json::json!({ "command": wait })
}

/// How often `bot`'s chat shows its request, and the answer of the other Bot.
fn exchange_rows(app: &AppHarness, bot: &str) -> usize {
    let sessions = app.state().services.bots.runtime.sessions.clone();
    let entries = block_on(sessions.conversation(bot)).expect("its chat").all_entries().expect("entries");
    entries.iter().filter(|entry| entry.kind == BOT_PEER_MESSAGE_ENTRY_KIND).count()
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
    // The end is written by the next round of the peers service, which can come after the answer.
    app.wait_until("the end of the exchange is shown", |a| exchange_rows(a, RECEIVER) > 0);
    // However often the exchange is looked at, its request and its end are each one row.
    assert_eq!((exchange_rows(&app, SENDER), exchange_rows(&app, RECEIVER)), (1, 1));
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
