//! What dictation has heard so far, in a Bot's message box.

use super::*;
use crate::hosts::voice::{apply_composer_dictation_result, apply_composer_stream_text};

fn drafts(h: &Harness<App>, paired: bool) -> (String, String) {
    let ui = &h.state().bots_ui;
    match ui.remote_bot.as_ref().filter(|_| paired) {
        Some(active) => (active.state.draft.clone(), active.edits.composer.text.clone()),
        None => (ui.chat_pane.draft.clone(), ui.chat_edits.composer.text.clone()),
    }
}

fn shown(h: &Harness<App>, field: &str) -> String {
    h.by_key(field).and_then(|node| node.info.text).unwrap_or_default()
}

/// rust-only (`composer.tsx:1462-1470`, `:1710`, `:4324`): the words show in the box as they are heard,
/// after the draft. Until they are final nobody can edit or send them, and the draft stays as it was.
#[test]
fn a_bots_message_box_shows_the_words_as_they_are_heard() {
    for paired in [false, true] {
        let (_dir, mut h) = if paired { paired_bot_look::show("conversation") } else { bot_composer::opened() };
        let (field, chat) = if paired {
            (crate::bots::composer_sync::REMOTE_BOX, format!("host-studio/{}", paired_bot_look::BOT))
        } else {
            (crate::bots::composer_sync::LOCAL_BOX, "bot-ui-test".to_owned())
        };
        h.focus(field);
        h.type_text("Buy milk");
        h.settle();
        let same = |text: &str| (text.to_owned(), text.to_owned());
        assert_eq!(drafts(&h, paired), same("Buy milk"));

        h.update(|s, _| {
            s.bots_ui.voice_bot = Some(chat.clone());
            s.composer_dictation.start_recording("", 0, 0, Some("session-1".to_owned()));
            assert!(apply_composer_stream_text(s, "session-1", "and oat", "mil"));
        });
        h.settle();
        assert_eq!(shown(&h, field), "Buy milk and oat mil");
        h.focus(field);
        h.type_text("x");
        h.press("Enter");
        h.press("mod+Enter");
        h.press("Shift+Enter");
        h.settle();
        assert_eq!(drafts(&h, paired), same("Buy milk"), "nothing was typed or sent");
        assert_eq!(shown(&h, field), "Buy milk and oat mil");

        // They belong to this Bot: another one that listens shows nothing here.
        h.update(|s, _| s.bots_ui.voice_bot = Some("another-bot".to_owned()));
        h.settle();
        assert_eq!(shown(&h, field), "Buy milk");

        h.update(|s, _| {
            s.bots_ui.voice_bot = Some(chat);
            apply_composer_dictation_result(s, "and oat milk.");
            s.bots_ui.voice_bot = None;
        });
        h.settle();
        assert_eq!(drafts(&h, paired), same("Buy milk and oat milk."));
        h.focus(field);
        h.type_text("!");
        h.settle();
        assert_eq!(drafts(&h, paired), same("Buy milk and oat milk.!"), "the box can be edited again");
    }
}
