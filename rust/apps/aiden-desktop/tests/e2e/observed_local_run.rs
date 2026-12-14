//! port-of: renderer/lib/hosts/observed-local-run.test.ts
//!
//! `ObservedLocalRun` mirrors a phone's run on this Mac into the open chat from main's stream
//! frames, then hands over to the saved reply. The Rust desktop runs a paired phone's turn through
//! the window's own generation sink (`remote_api.rs` `DesktopGenerationSink`), so the open chat
//! shows that run as its own live turn and its saved reply with no mirror in between. The cases a
//! person sees run here through the real desktop-hosted Remote: the run streams live into the open
//! chat and gives way to the saved reply exactly once, and a run that finished before the chat was
//! opened shows only its saved reply. The mirror-internal cases are excluded in the ledger, each
//! with its reason.
//!
//! Loopback only (`AIDEN_REMOTE_LOOPBACK_ONLY=1`, curl `-k`); never the real Keychain.

use aiden_e2e::{AppHarness, E2E_ASSISTANT_RESPONSE};
use aiden_json::Value;

use super::local_host_adapter::{create_chat, launch_and_pair, open_chat, phone_turn, stream_until_end};

/// How many times the reply's text is on screen.
fn reply_count(app: &AppHarness) -> usize {
    app.h.tree().to_string().matches(E2E_ASSISTANT_RESPONSE).count()
}

/// The saved assistant replies in this Mac's copy of the chat.
fn saved_replies(app: &AppHarness, chat_id: &str) -> Vec<String> {
    let chat = app.state().services.chats.get(chat_id).ok().flatten().expect("the chat is saved");
    chat.get("messages")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|m| m.get("role").and_then(Value::as_str) == Some("assistant"))
        .filter_map(|m| m.get("content").and_then(Value::as_str).map(str::to_owned))
        .collect()
}

/// ts: a phone's turn on this Mac streams into the open chat live and gives way to the saved reply
#[test]
fn a_phones_turn_streams_into_the_open_chat_live_and_gives_way_to_the_saved_reply() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let (mut app, port, credential, _device) = launch_and_pair(true, false);
    let chat_id = create_chat(port, &credential);
    open_chat(&mut app, &chat_id);

    // The model's first chunk arrives and the finish is held: the window shows the run live.
    app.provider.hold_completions();
    let stream = phone_turn(port, &credential, &chat_id, "turn-start-key-live00001", "Summarize the notes");
    app.wait_until("the phone's run streams into the open chat", |app| {
        app.has_text("Summarize the notes")
            && app.has_text(E2E_ASSISTANT_RESPONSE)
            && app.button("Stop generating").is_some()
    });
    assert!(saved_replies(&app, &chat_id).is_empty(), "the reply on screen is the live run, not yet saved");

    // The run ends: its saved reply takes over, shown once, and the run's controls leave.
    app.provider.release_completions();
    let events = stream_until_end(port, &stream, &credential);
    assert!(events.contains("\"type\":\"done\""), "the phone's run finished: {events}");
    app.wait_until("the saved reply replaces the live run", |app| {
        app.button("Stop generating").is_none() && saved_replies(app, &chat_id) == [E2E_ASSISTANT_RESPONSE]
    });
    assert_eq!(reply_count(&app), 1, "the saved reply replaces the live one rather than doubling it");
}

/// ts: a run that had already finished before the chat was opened shows nothing
#[test]
fn a_run_that_had_already_finished_before_the_chat_was_opened_shows_nothing() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let (mut app, port, credential, _device) = launch_and_pair(true, false);
    let chat_id = create_chat(port, &credential);

    let stream = phone_turn(port, &credential, &chat_id, "turn-start-key-done00001", "Summarize the notes");
    let events = stream_until_end(port, &stream, &credential);
    assert!(events.contains("\"type\":\"done\""), "the phone's run finished: {events}");
    app.wait_until("the run is over", |app| !app.state().turns.live.contains_key(&chat_id));

    // Opened afterwards, the chat shows only its saved transcript: no live run, no second reply.
    open_chat(&mut app, &chat_id);
    app.wait_until("the saved reply", |app| app.has_text(E2E_ASSISTANT_RESPONSE));
    assert!(app.button("Stop generating").is_none(), "no live run for a finished turn");
    assert_eq!(reply_count(&app), 1, "only the saved reply is shown");
}
