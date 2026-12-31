//! Attach Files, Stop Reply and Find in Chat while a Bot's chat is open, here and on a paired
//! computer. Main registers them from the message box and the find bar of the chat that is mounted
//! (`renderer/components/composer.tsx:2802-2809`, `use-chat-find.tsx:48`).

use aiden_feature_bots_pages::chat_pane::BotLiveSnapshot;
use aiden_feature_bots_pages::chat_pause::BotSessionState;
use aiden_feature_bots_pages::turns::BotTranscriptEntry;
use aiden_feature_transcript::chat_find_bar as bar;
use aiden_keymap::CommandId;

use super::*;

fn offered(h: &Harness<App>, id: CommandId) -> bool {
    h.state().kernel.commands.can_run(id, h.state())
}

/// Runs `id` as a menu item or a key does, and lets the window answer.
fn run(h: &mut Harness<App>, id: CommandId) {
    h.update(|s, tx| {
        assert!(crate::commands::run(s, id, tx), "{id:?} runs");
        crate::app::poll(s, 0.0, tx);
    });
    h.settle();
}

/// The file dialog opens and gives back one text file.
fn pick_notes(dir: &tempfile::TempDir, h: &mut Harness<App>) {
    let notes = dir.path().join("notes.txt");
    std::fs::write(&notes, "Buy lemons").expect("write the file");
    assert!(h.rt.file_dialog().is_some(), "the file dialog is open");
    h.rt.resolve_file_dialog_files(Some(vec![notes])).expect("answer the dialog");
    h.settle();
}

fn shown(h: &mut Harness<App>, seq: u64, state: BotSessionState, answers: &[&str]) {
    h.update(|s, tx| {
        let entries = answers
            .iter()
            .enumerate()
            .map(|(n, text)| BotTranscriptEntry::User {
                id: format!("a-{n}"),
                text: (*text).to_owned(),
                image_count: 0,
                at: None,
            })
            .collect();
        s.bots_ui.chat_pane.on_snapshot(BotLiveSnapshot {
            seq,
            state,
            entries,
            ..BotLiveSnapshot::empty("bot-ui-test")
        });
        crate::app::poll(s, 0.0, tx);
    });
    h.settle();
}

fn running() -> BotSessionState {
    BotSessionState::Running { submission_id: "submission-1".to_owned() }
}

#[test]
fn files_go_to_the_message_box_of_the_bot_on_screen() {
    let (dir, mut h) = bot_composer::opened();
    run(&mut h, CommandId::ComposerAttach);
    pick_notes(&dir, &mut h);
    let names: Vec<&str> = h.state().bots_ui.chat_pane.attachments.iter().map(|file| file.name.as_str()).collect();
    assert_eq!(names, ["notes.txt"]);
    assert!(h.state().composer.attachments.is_empty(), "not to a message box that is not shown");

    // A paused Bot takes no message yet, but files can be got ready for it: `attachDisabled`
    // (renderer/components/composer.tsx:3074) does not ask whether the message can be sent.
    shown(&mut h, 2, BotSessionState::Paused { since: 1, by: "phone".to_owned(), interrupted: None }, &["First ask"]);
    assert!(offered(&h, CommandId::ComposerAttach));
}

#[test]
fn files_go_to_the_message_box_of_a_paired_computers_bot() {
    let (dir, mut h) = remote_bot_composer::opened("idle");
    run(&mut h, CommandId::ComposerAttach);
    pick_notes(&dir, &mut h);
    let bot = &h.state().bots_ui.remote_bot.as_ref().expect("open").state;
    assert_eq!(bot.attachments.iter().map(|file| file.name.as_str()).collect::<Vec<_>>(), ["notes.txt"]);
    assert!(h.state().composer.attachments.is_empty());
}

#[test]
fn stop_reply_stops_the_bot_that_works() {
    let (_dir, mut h) = bot_composer::opened();
    assert!(!offered(&h, CommandId::ChatStop), "nothing to stop");
    shown(&mut h, 2, running(), &["First ask"]);
    run(&mut h, CommandId::ChatStop);
    assert!(h.state().bots_ui.chat_pane.stopping_requested);

    let (_dir, h) = remote_bot_composer::opened("idle");
    assert!(!offered(&h, CommandId::ChatStop));
    let (_dir, mut h) = remote_bot_composer::opened("running");
    run(&mut h, CommandId::ChatStop);
    let effects = &h.state().bots_ui.remote_bot_transport.recorded_effects;
    assert!(effects.iter().any(|effect| matches!(effect, RemoteBotChatEffect::BotStop { .. })), "{effects:?}");
}

#[test]
fn find_opens_the_bar_of_a_paired_computers_bot() {
    let (_dir, mut h) = remote_bot_composer::opened("idle");
    h.focus(crate::bots::composer_sync::REMOTE_BOX);
    run(&mut h, CommandId::ChatFind);
    assert!(h.state().bots_ui.remote_bot.as_ref().expect("open").state.find_open);
    assert_eq!(h.focused().as_deref(), Some("rb-find-input"));
}

fn status(h: &Harness<App>) -> String {
    h.by_key(bar::CHAT_FIND_STATUS_KEY).and_then(|node| node.info.text).unwrap_or_default()
}

/// Whether the first line of the message `index`, where its match is, is on screen.
fn first_line_shows(h: &Harness<App>, index: usize) -> bool {
    let transcript = h.by_key("bcp-transcript").expect("the conversation").info.rect;
    let row = h.by_key(&format!("bcp-message-a-{index}")).expect("the message").info.rect;
    row[1] >= transcript[1] - 1.0 && row[1] + 20.0 <= transcript[1] + transcript[3]
}

#[test]
fn find_steps_through_the_words_of_a_bots_chat() {
    let (_dir, mut h) = bot_composer::opened();
    let long = format!("lemons\n{}", "More words to fill the page.\n".repeat(60));
    let seen: Vec<&str> = std::iter::repeat_n(long.as_str(), 3).collect();
    shown(&mut h, 2, BotSessionState::Idle, &seen);
    h.focus(crate::bots::composer_sync::LOCAL_BOX);
    run(&mut h, CommandId::ChatFind);
    assert_eq!(h.focused().as_deref(), Some(bar::CHAT_FIND_INPUT_KEY));
    // `settle` puts a conversation that follows its end back there, so the frames run by the clock.
    h.type_text("lemons");
    h.advance(100.0);
    assert_eq!(status(&h), "1 of 3");
    assert!(first_line_shows(&h, 0) && !first_line_shows(&h, 1));
    h.press("Enter");
    h.advance(100.0);
    assert_eq!(status(&h), "2 of 3");
    assert!(first_line_shows(&h, 1) && !first_line_shows(&h, 0));
    h.press("shift+Enter");
    h.press("shift+Enter");
    h.advance(100.0);
    assert_eq!(status(&h), "3 of 3");
    assert!(first_line_shows(&h, 2));

    // A shorter conversation leaves fewer matches.
    shown(&mut h, 3, BotSessionState::Idle, &["lemons", "limes"]);
    assert_eq!(status(&h), "1 of 1");
    h.press("Escape");
    h.settle();
    assert!(h.by_key(bar::CHAT_FIND_BAR_KEY).is_none());
    assert_eq!(h.focused().as_deref(), Some(crate::bots::composer_sync::LOCAL_BOX));
}

#[test]
fn leaving_a_bots_chat_forgets_its_find_bar() {
    let (_dir, mut h) = bot_composer::opened();
    run(&mut h, CommandId::ChatFind);
    h.type_text("ask");
    h.settle();
    assert_eq!(status(&h), "1 of 2");
    for route in ["/bots", "/bots/bot-ui-test"] {
        h.update(|s, tx| {
            s.navigate(Route::NotFound { pathname: route.to_owned() });
            crate::app::poll(s, 0.0, tx);
        });
        h.settle();
        assert!(h.by_key(bar::CHAT_FIND_BAR_KEY).is_none(), "{route}");
    }
}
