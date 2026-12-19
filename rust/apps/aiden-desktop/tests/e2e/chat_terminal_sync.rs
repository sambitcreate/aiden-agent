//! port-of: renderer/lib/chat-terminal-sync.test.ts
//!
//! A chat the person left keeps its running reply in the one window process, so there is no
//! detached-stream registry, terminal event or cache to reconcile; the ledger excludes those cases.

use aiden_desktop::turns::recovery::detached_text_streaming_remaining;
use aiden_desktop::turns::{Event, apply_event};
use aiden_e2e::{AppHarness, Options};
use aiden_generation_core::contracts::{GenerationEvent, GenerationEventBody, GenerationOwner, GenerationOwnerKind};
use aiden_json::JsString;
use aiden_protocol::ChatRole;
use aiden_shell_core::route::Route;

fn launched() -> AppHarness {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    app
}

fn go(app: &mut AppHarness, route: Route) {
    app.h.update(move |s, _| {
        s.navigate(route);
        s.sync();
    });
    app.pump();
}

fn live_text(app: &AppHarness, chat: &str) -> String {
    app.state().turns.live.get(chat).map(|live| live.text.clone()).unwrap_or_default()
}

fn live_reasoning(app: &AppHarness, chat: &str) -> String {
    app.state().turns.live.get(chat).map(|live| live.reasoning.clone()).unwrap_or_default()
}

/// Assistant messages of the open chat that contain `text`.
fn saved_replies(app: &AppHarness, text: &str) -> usize {
    app.state().transcript.messages.iter().filter(|m| m.role == ChatRole::Assistant && m.content.contains(text)).count()
}

/// Hands the window one notification of the chat's running generation.
fn notify(app: &mut AppHarness, chat: &str, body: GenerationEventBody) {
    let stream_id = app.state().turns.live.get(chat).and_then(|live| live.stream_id.clone()).expect("a live stream");
    let owner = GenerationOwner { kind: GenerationOwnerKind::Renderer, id: "window".to_owned() };
    app.h.update(move |s, _| {
        apply_event(s, Event::Generation(Box::new(GenerationEvent { owner, stream_id, body })));
        s.sync();
    });
}

/// ts: a revisited chat retains and advances its detached answer and subagent projection
#[test]
fn a_revisited_chat_retains_and_advances_its_detached_answer() {
    let mut app = launched();
    let prompt = "Write the release notes";
    let reply = app.provider.enqueue_streamed_reply(prompt).expect("streamed reply");
    app.send(prompt);
    reply.push("Partial answer");
    let chat = app.state().composer_chat_id();
    app.wait_until("the first words", |a| live_text(a, &chat) == "Partial answer");
    notify(&mut app, &chat, GenerationEventBody::ReasoningDelta { delta: JsString::from("Initial reasoning") });

    go(&mut app, Route::Home);
    reply.push(" continues");
    app.wait_until("more words while away", |a| live_text(a, &chat) == "Partial answer continues");
    notify(&mut app, &chat, GenerationEventBody::ReasoningDelta { delta: JsString::from(" more") });
    go(&mut app, Route::Chat { chat_id: chat.clone() });
    assert_eq!(live_reasoning(&app, &chat), "Initial reasoning more");
    app.wait_until("the kept reply on screen", |a| a.has_text_containing("Partial answer continues"));

    // An overflow retry discards the attempt: its words and its reasoning.
    notify(&mut app, &chat, GenerationEventBody::Delta { delta: JsString::from(""), reset: true });
    assert_eq!((live_text(&app, &chat), live_reasoning(&app, &chat)), (String::new(), String::new()));

    reply.finish(false);
    app.wait_until("the saved reply", |a| !a.state().turns.live.contains_key(&chat));
    assert_eq!(saved_replies(&app, "Partial answer continues"), 1);
}

/// ts: detached text streaming expires relative to the last prose delta
#[test]
fn detached_text_streaming_expires_relative_to_the_last_prose_delta() {
    let remaining = |last| detached_text_streaming_remaining(last, 5_000.0, 2_000.0);
    assert_eq!(remaining(None), 0.0);
    assert_eq!(remaining(Some(4_250.0)), 1_250.0);
    assert_eq!(remaining(Some(2_000.0)), 0.0);
    assert_eq!(remaining(Some(6_000.0)), 2_000.0);
}

/// ts: a late terminal handoff repairs a refetched chat after A to B to A navigation
#[test]
fn a_reply_that_ends_after_a_to_b_to_a_navigation_shows_once() {
    let mut app = launched();
    let prompt = "Summarize the incident";
    let reply = app.provider.enqueue_streamed_reply(prompt).expect("streamed reply");
    app.send(prompt);
    reply.push("The incident");
    let chat = app.state().composer_chat_id();
    app.wait_until("the first words", |a| live_text(a, &chat) == "The incident");
    go(&mut app, Route::Home);
    go(&mut app, Route::Chat { chat_id: chat.clone() });
    assert_eq!(saved_replies(&app, "The incident"), 0, "nothing is saved before it ends");
    reply.push(" lasted an hour.");
    reply.finish(false);
    app.wait_until("the saved reply", |a| saved_replies(a, "The incident lasted an hour.") == 1);
    assert!(!app.state().turns.live.contains_key(&chat));
}
