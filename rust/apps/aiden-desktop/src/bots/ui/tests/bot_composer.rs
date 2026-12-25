//! ↑ for sent messages in a Bot's message box on this computer, while the chat changes under it.

use aiden_feature_bots_pages::chat_pane::BotLiveSnapshot;
use aiden_feature_bots_pages::chat_pause::BotSessionState;
use aiden_feature_bots_pages::turns::BotTranscriptEntry;

use super::*;

fn sent(id: &str, text: &str) -> BotTranscriptEntry {
    BotTranscriptEntry::User { id: id.to_owned(), text: text.to_owned(), image_count: 0, at: None }
}

/// A Bot's chat, open, with `messages` already sent to it.
fn shows(h: &mut Harness<App>, seq: u64, messages: &[BotTranscriptEntry]) {
    h.update(|s, tx| {
        let empty = BotLiveSnapshot::empty("bot-ui-test");
        let snapshot = BotLiveSnapshot { seq, entries: messages.to_vec(), ..empty };
        s.bots_ui.chat_pane.on_snapshot(snapshot);
        crate::app::poll(s, 0.0, tx);
    });
    h.settle();
}

fn opened() -> (tempfile::TempDir, Harness<App>) {
    let (dir, app) = test_app();
    let mut h = Harness::mount(app, crate::view::view, (1280.0, 900.0), true);
    h.update(|s, _| {
        s.open_bot_route("bot-ui-test");
        s.sync();
    });
    h.settle();
    shows(&mut h, 1, &[sent("m-0", "First ask"), sent("m-1", "Second ask")]);
    h.focus(crate::bots::composer_sync::LOCAL_BOX);
    (dir, h)
}

fn boxed(h: &Harness<App>) -> String {
    let ui = &h.state().bots_ui;
    assert_eq!(ui.chat_edits.composer.text, ui.chat_pane.draft, "the box shows what a send would take");
    ui.chat_pane.draft.clone()
}

/// rust-only (`closeHistoryForExternalUpdate` at renderer/components/composer.tsx:708): a refused
/// message comes back as the draft, not joined to a message that was only being looked at.
#[test]
fn a_message_refused_while_history_is_open_is_not_lost() {
    let (_dir, mut h) = opened();
    h.type_text("A long message");
    h.press("Enter");
    h.settle();
    assert_eq!(boxed(&h), "");
    h.press("ArrowUp");
    h.settle();
    assert_eq!(boxed(&h), "Second ask");
    h.update(|s, tx| {
        let request_id = s.bots_ui.chat_pane.pending_sends.first().map(|send| send.request_id.clone());
        assert!(request_id.is_some(), "the message is on its way");
        let result = Err("The spending limit is reached.".to_owned());
        let outcome = crate::bots::live::BotUiOutcome::Send { bot_id: "bot-ui-test".to_owned(), request_id, result };
        s.services.bots.live.report(outcome);
        crate::app::poll(s, 0.0, tx);
    });
    h.settle();
    assert_eq!(boxed(&h), "A long message");
    assert!(h.by_role("listbox", "Message history").is_none());
    h.press("Escape");
    h.press("ArrowUp");
    h.settle();
    assert_eq!(boxed(&h), "A long message");
}

/// rust-only (the effect at renderer/components/composer.tsx:1373-1385): history follows the Bot's
/// conversation when another device changes it.
#[test]
fn history_follows_a_bots_conversation_that_loses_messages() {
    let (_dir, mut h) = opened();
    h.press("ArrowUp");
    h.settle();
    assert_eq!(boxed(&h), "Second ask");
    shows(&mut h, 2, &[sent("m-0", "First ask")]);
    assert_eq!(boxed(&h), "First ask");
    assert!(h.by_role("listbox", "Message history").is_some());
    shows(&mut h, 3, &[]);
    assert_eq!(boxed(&h), "", "the draft is back");
    assert!(h.by_role("listbox", "Message history").is_none());
    h.type_text("New words");
    assert_eq!(boxed(&h), "New words", "the box kept the keyboard");
}

/// rust-only (`escapeStopsGeneration` at renderer/components/composer.tsx:3420): Escape closes the
/// history first; from the empty box it then stops the reply.
#[test]
fn escape_in_an_empty_bot_box_stops_the_reply() {
    let (_dir, mut h) = opened();
    h.update(|s, _| {
        let state = BotSessionState::Running { submission_id: "s-1".to_owned() };
        let snapshot = s.bots_ui.chat_pane.snapshot().expect("the chat").clone();
        s.bots_ui.chat_pane.on_snapshot(BotLiveSnapshot { seq: 2, state, ..snapshot });
    });
    h.settle();
    let stopping = |h: &Harness<App>| h.state().bots_ui.chat_pane.stopping_requested;
    h.focus(crate::bots::composer_sync::LOCAL_BOX);
    h.press("ArrowUp");
    h.press("Escape");
    h.settle();
    assert_eq!((boxed(&h).as_str(), stopping(&h)), ("", false));
    h.press("Escape");
    h.settle();
    assert!(stopping(&h));
}
