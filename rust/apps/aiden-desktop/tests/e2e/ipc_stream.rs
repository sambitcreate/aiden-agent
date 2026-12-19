//! port-of: renderer/lib/ipc-stream.test.ts
//!
//! The cases that need the window: Stop on a revisited chat, a failed setup, and guidance the
//! reply ended without reading. The rest are in `tests/parity/ipc_stream.rs`.

use aiden_desktop::turns::{Event, apply_event};
use aiden_desktop::view::COMPOSER_INPUT_KEY;
use aiden_e2e::{AppHarness, Options};
use aiden_generation_core::contracts::{
    GenerationEnd, GenerationEvent, GenerationEventBody, GenerationOwner, GenerationOwnerKind,
};
use aiden_json::JsString;
use aiden_shell_core::route::Route;

const STOP: &str = "Stop generating";

fn launched() -> AppHarness {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    app
}

/// Sends `text`, whose answer stays open. Returns the chat and its stream.
fn held_reply(app: &mut AppHarness, text: &str) -> (String, String) {
    app.provider.hold_completions();
    app.send(text);
    app.wait_until("the running reply", |a| a.button(STOP).is_some());
    let chat = app.state().composer_chat_id();
    app.wait_until("its stream", |a| stream_of(a, &chat).is_some());
    let stream = stream_of(app, &chat).expect("stream");
    (chat, stream)
}

fn stream_of(app: &AppHarness, chat: &str) -> Option<String> {
    app.state().turns.live.get(chat).and_then(|live| live.stream_id.clone())
}

fn go(app: &mut AppHarness, route: Route) {
    app.h.update(move |s, _| {
        s.navigate(route);
        s.sync();
    });
    app.pump();
}

/// The reply of `stream` ends, with this guidance still unread.
fn end_with_unread(app: &mut AppHarness, stream: &str, guidance: &[&str]) {
    let event = GenerationEvent {
        owner: GenerationOwner { kind: GenerationOwnerKind::Renderer, id: "window".to_owned() },
        stream_id: stream.to_owned(),
        body: GenerationEventBody::Done(GenerationEnd {
            content: Some(JsString::from("")),
            undelivered_guidance: Some(guidance.iter().map(|text| JsString::from(*text)).collect()),
            ..GenerationEnd::default()
        }),
    };
    app.h.update(move |s, _| {
        apply_event(s, Event::Generation(Box::new(event)));
        s.sync();
    });
    app.pump();
}

/// ts: revisited Stop targets the exact retained stream and reports main's cancellation result
#[test]
fn revisited_stop_targets_the_exact_retained_stream() {
    let mut app = launched();
    let (chat, stream) = held_reply(&mut app, "Keep working while I look away");
    go(&mut app, Route::Home);
    assert_eq!(stream_of(&app, &chat).as_deref(), Some(stream.as_str()), "leaving keeps the run");
    go(&mut app, Route::Chat { chat_id: chat.clone() });
    app.click_button(STOP);
    app.wait_until("the stop to settle", |a| stream_of(a, &chat).is_none());
    assert!(app.button(STOP).is_none());
    app.provider.release_completions();
}

/// ts: a post-handoff setup failure reports the error but keeps the committed send accepted
#[test]
fn a_post_handoff_setup_failure_reports_the_error_but_keeps_the_committed_send_accepted() {
    let mut app = launched();
    app.h.update(|s, _| {
        s.turns.test_seams.fail_next_generation_start = Some("Provider setup failed.".to_owned());
    });
    app.send("This message is already saved");
    app.wait_until("the setup error", |a| a.has_text_containing("Provider setup failed."));
    assert_eq!(app.state().composer.edit.text, "", "the accepted message does not come back as a draft");
    let saved = app.state().transcript.messages.iter().filter(|m| m.content.contains("already saved")).count();
    assert_eq!(saved, 1);
}

/// ts: Stop returns accepted but unread Steer guidance to the mounted composer
#[test]
fn stop_returns_accepted_but_unread_steer_guidance_to_the_mounted_composer() {
    let mut app = launched();
    let (_, stream) = held_reply(&mut app, "Plan the migration");
    app.fill(COMPOSER_INPUT_KEY, "Half a thought");
    end_with_unread(&mut app, "another-stream", &["not mine"]);
    assert_eq!(app.state().composer.edit.text, "Half a thought");
    end_with_unread(&mut app, &stream, &["Use the staging database", " "]);
    assert_eq!(app.state().composer.edit.text, "Half a thought\n\nUse the staging database");
    app.provider.release_completions();
}

/// ts: a detached stream's unread Steer guidance is saved to the chat's draft
#[test]
fn a_detached_streams_unread_steer_guidance_is_saved_to_the_chats_draft() {
    let mut app = launched();
    let (chat, stream) = held_reply(&mut app, "Plan the migration");
    go(&mut app, Route::Home);
    end_with_unread(&mut app, &stream, &["Prefer the smaller patch"]);
    assert_eq!(app.state().composer.edit.text, "", "another chat's composer stays as it was");
    go(&mut app, Route::Chat { chat_id: chat });
    assert_eq!(app.state().composer.edit.text, "Prefer the smaller patch");
    app.provider.release_completions();
}

/// ts: guidance returned after the terminal reaches the open composer or the stored draft
#[test]
fn guidance_returned_after_the_terminal_reaches_the_open_composer_or_the_stored_draft() {
    let mut app = launched();
    app.send("First chat");
    app.wait_for_reply(aiden_e2e::E2E_ASSISTANT_RESPONSE);
    let closed = app.state().composer_chat_id();
    app.wait_until("the first reply to settle", |a| stream_of(a, &closed).is_none());
    go(&mut app, Route::Home);
    let open = app.state().composer_chat_id();
    for (chat, text) in [(&open, "Late guidance"), (&closed, "Saved for later")] {
        let event = GenerationEvent {
            owner: GenerationOwner { kind: GenerationOwnerKind::Renderer, id: "window".to_owned() },
            stream_id: "ended".to_owned(),
            body: GenerationEventBody::GuidanceReturned { chat_id: chat.clone(), guidance: vec![JsString::from(text)] },
        };
        app.h.update(move |s, _| apply_event(s, Event::Generation(Box::new(event))));
    }
    assert_eq!(app.state().composer.edit.text, "Late guidance");
    go(&mut app, Route::Chat { chat_id: closed });
    assert_eq!(app.state().composer.edit.text, "Saved for later");
}
