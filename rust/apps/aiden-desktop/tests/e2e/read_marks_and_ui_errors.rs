//! The real app paths behind two unit-ported rows: `useMarkChatRead` → `chats:markRead`
//! (renderer/lib/use-mark-chat-read.ts) writing `chat-read-markers.json`, and the UI error
//! boundary (`ErrorBoundaryView`, the router's `errorComponent`) → `diagnostics:renderer-event`.
//! The limiter and report contract are ported in tests/e2e/diagnostics_settings.rs.

use aiden_e2e::{AppHarness, E2E_ASSISTANT_RESPONSE, Options};

fn read_through(app: &AppHarness, chat_id: &str) -> Option<f64> {
    let snapshot = app.state().read_marks.store.snapshot().ok()?;
    snapshot.read_through(chat_id)
}

fn journal(app: &AppHarness) -> String {
    std::fs::read_to_string(app.paths().user_data.join("logs").join("aiden-dev.log")).unwrap_or_default()
}

#[test]
fn the_open_chat_is_marked_read_through_its_newest_saved_reply_while_the_window_shows() {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    app.send("Mark me read");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let chat_id = app.state().open_chat_id().expect("the new chat is open").to_owned();
    let reply_at = app
        .state()
        .transcript
        .messages
        .iter()
        .rev()
        .find(|message| message.role == aiden_protocol::ChatRole::Assistant)
        .map(|message| message.created_at)
        .expect("a saved reply");
    app.wait_until("the read marker", |a| read_through(a, &chat_id) == Some(reply_at));

    // The file on disk is the one the Inbox, Dock badge and paired devices read.
    let file = std::fs::read_to_string(app.paths().user_data.join("chat-read-markers.json")).expect("markers");
    let parsed: serde_json::Value = serde_json::from_str(&file).expect("json");
    assert_eq!(parsed["readThrough"][&chat_id].as_f64(), Some(reply_at));
}

#[test]
fn a_reply_saved_while_the_window_is_hidden_stays_unread_until_it_shows() {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    app.send("First");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let chat_id = app.state().open_chat_id().expect("open").to_owned();
    app.wait_until("first marker", |a| read_through(a, &chat_id).is_some());
    let first = read_through(&app, &chat_id);

    // A newer reply while hidden: the effect does not report it.
    app.h.update(|s, _| {
        let mut next = s.transcript.messages.last().cloned().expect("a reply");
        next.id = "hidden-reply".to_owned();
        next.created_at += 1_000.0;
        s.transcript.messages.push(next);
        assert!(!aiden_desktop::read_marks::tick(s, false), "hidden: nothing is marked");
        assert_eq!(s.read_marks.store.snapshot().ok().and_then(|m| m.read_through(&chat_id)), first);
        s.transcript.messages.pop();
    });
    assert_eq!(read_through(&app, &chat_id), first);
}

#[test]
fn a_view_that_panics_shows_the_error_boundary_with_its_reference_and_try_again_recovers() {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    app.h.update(|s, _| s.ui_diagnostics.fail_next_view.set(true));
    app.pump();
    app.wait_until("the boundary", |a| a.has_text("Something went wrong"));
    assert!(app.has_text("Aiden Agent could not render this screen. Try again or open Diagnostics in Settings."));
    let reference = app.state().ui_diagnostics.fault_reference().expect("a reference");
    assert!(app.has_text(&format!("Reference {reference}")));
    app.wait_until("the route-error record", |a| journal(a).contains("renderer-route-error"));
    let journal_text = journal(&app);
    assert!(journal_text.contains(&reference), "the record carries the shown reference");
    assert!(journal_text.contains("\"failurePhase\":\"renderer-route\""));
    assert!(journal_text.contains("\"rendererContext\":\"router\""));
    assert!(!journal_text.contains("injected view fault"), "the panic text never reaches the journal");

    app.click_button("Try again");
    app.wait_until("the page is back", |a| !a.has_text("Something went wrong"));
    assert!(!app.state().ui_diagnostics.fault_showing());
}
