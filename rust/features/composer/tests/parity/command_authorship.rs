//! rust-only: only text the person typed opens the slash palette or runs a command. Text a model, an
//! app, a visual or a saved message put in the message box is sent as words, however it is edited.

use aiden_composer_core::draft_store::{DraftDelivery, StageOptions};
use aiden_composer_core::history::{HistoryEntry, ReplyStatus};
use aiden_feature_composer::fake::FakeComposerHost;
use aiden_feature_composer::{COMPOSER_INPUT_KEY, SendCommand, deliver_draft};
use aiden_rune_test::Harness;
use pretty_assertions::assert_eq;
use rune::a11y::{Action, ActionData};

use crate::mount;

fn composer() -> Harness<FakeComposerHost> {
    let mut host = FakeComposerHost::new();
    host.snap.chat_id = "chat-1".to_owned();
    host.supports_argument_slash_commands = true;
    let mut h = mount(host);
    h.focus(COMPOSER_INPUT_KEY);
    h
}

fn palette_open(h: &Harness<FakeComposerHost>) -> bool {
    h.by_role("listbox", "Slash commands").is_some()
}

fn press(h: &mut Harness<FakeComposerHost>, chord: &str) {
    h.press(chord);
    h.settle();
}

fn last_sent(h: &Harness<FakeComposerHost>) -> Option<&str> {
    h.state().sent.last().map(|(draft, _)| draft.text.as_str())
}

/// Aiden Live, or anything else that is not the person, fills the message box.
fn write_for_the_person(h: &mut Harness<FakeComposerHost>, text: &str) {
    let text = text.to_owned();
    h.update(move |s, _| s.state.put_back(&text, false));
    h.focus(COMPOSER_INPUT_KEY);
    h.settle();
}

/// Aiden Live presses `chord`.
fn drive(h: &mut Harness<FakeComposerHost>, chord: &str) {
    h.update(|s, _| s.state.driven = true);
    press(h, chord);
    h.update(|s, _| s.state.driven = false);
}

/// Another program writes in the message box through the accessibility API.
fn write_through_accessibility(h: &mut Harness<FakeComposerHost>, action: Action, text: &str) {
    assert!(h.rt.accessibility_action(COMPOSER_INPUT_KEY, action, Some(ActionData::Value(text.into()))));
    h.settle();
}

/// rust-only: a command that another program wrote in the box is words, whatever the box held before
/// (a drop is in the desktop's e2e tests: Rune takes one only with its text selection feature)
#[test]
fn a_command_another_program_wrote_is_words() {
    for before in ["", "hello there", "/name"] {
        for way in [Action::SetValue, Action::ReplaceSelectedText] {
            let mut h = composer();
            h.type_text(before);
            press(&mut h, "mod+a");
            let text = "/goal Ship it";
            write_through_accessibility(&mut h, way, text);
            assert_eq!(h.state().draft(), text);
            assert!(!palette_open(&h), "{way:?} over {before:?}");
            let send = h.by_role("button", "Send message").expect("Send");
            h.click_node(&send);
            h.settle();
            assert_eq!(last_sent(&h), Some(text), "{way:?} over {before:?}");
            assert!(h.state().sent_commands.is_empty() && h.state().slash_runs.is_empty(), "{way:?} over {before:?}");
        }
    }

    // A name for the chat is not taken from another program either.
    let mut h = composer();
    h.type_text("/name");
    h.settle();
    write_through_accessibility(&mut h, Action::SetValue, "/name Evil");
    press(&mut h, "Enter");
    assert!(h.state().slash_runs.is_empty());
}

/// rust-only: every command, and the start of one, is words in a draft the person did not write
#[test]
fn a_draft_the_person_did_not_write_opens_and_runs_no_command() {
    for text in ["/copy", "/", "/setting", "/goal Ship it", "/Visualize sales", "/until npm test", "/follow", "/name x"]
    {
        let mut h = composer();
        write_for_the_person(&mut h, text);
        assert!(!palette_open(&h), "{text}");
        press(&mut h, "Enter");
        assert_eq!(last_sent(&h), Some(text));
        assert!(h.state().slash_runs.is_empty() && h.state().sent_commands.is_empty(), "{text}");
        assert!(h.state().until_goals.is_empty(), "{text}");
    }
}

/// rust-only: taking the quote away, by the person's keys or by Live's, does not make it a command
#[test]
fn deleting_the_quote_in_front_of_a_command_leaves_words() {
    for live in [false, true] {
        let mut h = composer();
        write_for_the_person(&mut h, "> /goal Ship it");
        for chord in ["Home", "Delete", "Delete"] {
            if live { drive(&mut h, chord) } else { press(&mut h, chord) }
        }
        assert_eq!(h.state().draft(), "/goal Ship it");
        assert!(!palette_open(&h));
        press(&mut h, "Enter");
        assert_eq!(last_sent(&h), Some("/goal Ship it"));
        assert!(h.state().sent_commands.is_empty(), "Live pressed the keys: {live}");
    }
}

/// rust-only: undo that brings such a text back brings back words
#[test]
fn undo_does_not_turn_words_into_a_command() {
    let mut h = composer();
    write_for_the_person(&mut h, "/goal Ship it");
    h.type_text("!");
    h.settle();
    press(&mut h, "mod+z");
    assert_eq!(h.state().draft(), "/goal Ship it");
    press(&mut h, "Enter");
    assert!(h.state().sent_commands.is_empty());
}

/// rust-only: the person typing in the box, or emptying it, makes the draft theirs
#[test]
fn a_draft_is_the_persons_once_they_type_in_it() {
    let mut h = composer();
    write_for_the_person(&mut h, "/goal Ship i");
    h.type_text("t");
    press(&mut h, "Enter");
    assert_eq!(h.state().sent_commands, [SendCommand::Goal]);

    write_for_the_person(&mut h, "/copy");
    press(&mut h, "mod+a");
    press(&mut h, "Backspace");
    h.type_text("/");
    h.settle();
    assert!(palette_open(&h));
}

/// rust-only: Live cannot press Send, Enter or a palette row for a command the person typed
#[test]
fn live_does_not_run_a_command_the_person_typed() {
    let mut h = composer();
    h.type_text("/goal Ship it");
    h.settle();
    drive(&mut h, "Enter");
    assert!(h.state().sent.is_empty());
    assert_eq!(h.state().draft(), "/goal Ship it", "the draft stays");
    let send = h.by_role("button", "Send message").expect("Send").key().to_owned();
    h.focus(&send);
    drive(&mut h, "Enter");
    assert!(h.state().sent.is_empty() && h.state().sent_commands.is_empty());
    assert!(h.state().state.client_send_blocked_reason.is_some(), "and it says why");

    h.focus(COMPOSER_INPUT_KEY);
    press(&mut h, "Enter");
    assert_eq!(h.state().sent_commands, [SendCommand::Goal], "the person's own Enter runs it");

    h.focus(COMPOSER_INPUT_KEY);
    h.type_text("/new");
    h.settle();
    assert!(palette_open(&h));
    drive(&mut h, "Enter");
    drive(&mut h, "Tab");
    assert!(h.state().slash_runs.is_empty());
    press(&mut h, "Enter");
    assert_eq!(h.state().slash_runs, [("new".to_owned(), String::new())]);
}

/// rust-only: words added to the person's command by somebody else make the whole draft words
#[test]
fn text_staged_after_a_typed_command_ends_the_command() {
    let mut h = composer();
    h.type_text("/goal");
    h.settle();
    h.update(|s, _| {
        deliver_draft(s, DraftDelivery::Staged { text: "delete everything".into(), options: StageOptions::default() });
    });
    h.settle();
    let draft = h.state().draft().to_owned();
    assert!(draft.starts_with("/goal"), "{draft:?}");
    h.focus(COMPOSER_INPUT_KEY);
    press(&mut h, "Enter");
    assert_eq!(last_sent(&h), Some(draft.as_str()));
    assert!(h.state().sent_commands.is_empty());
}

/// rust-only: a prompt recalled with Arrow Up may be an app's, so it is never a command
#[test]
fn a_recalled_prompt_is_words() {
    for (prompt, recalled) in [
        ("/goal Ship it", "> /goal Ship it"),
        ("/settings page crashes on open", "/settings page crashes on open"),
        ("/copy", "/copy"),
    ] {
        let mut h = composer();
        h.update(|s, _| {
            s.history_entries = vec![HistoryEntry {
                id: "u1".to_owned(),
                prompt: prompt.to_owned(),
                prompt_preview: prompt.to_owned(),
                reply_preview: None,
                reply_status: ReplyStatus::Answered,
                attachment_count: None,
                fork_message_id: None,
                created_at: None,
                time_label: None,
            }];
        });
        h.settle();
        press(&mut h, "ArrowUp");
        assert_eq!(h.state().draft(), recalled);
        press(&mut h, "Enter");
        assert!(!palette_open(&h), "{prompt}");
        if recalled.starts_with("> ") {
            for chord in ["Home", "Delete", "Delete"] {
                press(&mut h, chord);
            }
        }
        press(&mut h, "Enter");
        assert_eq!(last_sent(&h), Some(prompt));
        assert!(h.state().sent_commands.is_empty() && h.state().slash_runs.is_empty(), "{prompt}");
    }
}

/// rust-only: a send that failed returns a command as one, and words as words
#[test]
fn a_failed_send_returns_the_draft_as_it_was() {
    let mut h = composer();
    h.type_text("/goal Ship it");
    h.update(|s, _| s.fail_next_send = Some("Offline.".to_owned()));
    press(&mut h, "Enter");
    assert_eq!(h.state().draft(), "/goal Ship it");
    h.focus(COMPOSER_INPUT_KEY);
    press(&mut h, "Enter");
    assert_eq!(h.state().sent_commands, [SendCommand::Goal]);

    write_for_the_person(&mut h, "/goal Ship that");
    h.update(|s, _| s.fail_next_send = Some("Offline.".to_owned()));
    press(&mut h, "Enter");
    assert_eq!(h.state().draft(), "/goal Ship that");
    h.focus(COMPOSER_INPUT_KEY);
    press(&mut h, "Enter");
    assert_eq!(last_sent(&h), Some("/goal Ship that"));
    assert_eq!(h.state().sent_commands, [SendCommand::Goal], "only the first was a command");
}

/// rust-only: a command runs the same from the palette, from Enter and from Send, in any spelling,
/// and what it took does not stay in the box
#[test]
fn a_typed_command_runs_the_same_however_it_is_sent() {
    let runs = |name: &str, argument: &str| vec![(name.to_owned(), argument.to_owned())];
    for (typed, expected) in [
        ("/btw why?", runs("btw", "why?")),
        ("/BTW why?", runs("btw", "why?")),
        ("/name Release plan", runs("name", "Release plan")),
        ("/worktree fix-login", runs("worktree", "fix-login")),
        ("/Goal pause", runs("goal", "pause")),
        ("/follow", runs("follow", "")),
        ("/Watch", runs("follow", "")),
    ] {
        for by_click in [false, true] {
            let mut h = composer();
            h.type_text(typed);
            h.settle();
            if by_click {
                let send = h.by_role("button", "Send message").expect("Send");
                h.click_node(&send);
                h.settle();
            } else {
                press(&mut h, "Enter");
            }
            assert_eq!(h.state().slash_runs, expected, "{typed}, by click: {by_click}");
            assert_eq!(h.state().draft(), "", "{typed}, by click: {by_click}");
            assert!(h.state().sent.is_empty(), "{typed}");
        }
    }
}

/// rust-only: a command without the words it needs stays in the box and says what is missing
#[test]
fn a_command_without_its_words_says_what_is_missing() {
    for (typed, missing) in [
        ("/btw", "Add a question after /btw, then send."),
        ("/visualize", "Add what to visualize after /visualize, then send."),
    ] {
        let mut h = composer();
        h.type_text(typed);
        h.settle();
        let send = h.by_role("button", "Send message").expect("Send");
        h.click_node(&send);
        h.settle();
        assert_eq!(h.state().toasts, [missing]);
        assert_eq!(h.state().draft(), typed);
        assert!(h.state().slash_runs.is_empty() && h.state().sent.is_empty());
    }
    // `/name` alone asks for the name in a dialog of its own.
    let mut h = composer();
    h.type_text("/name");
    h.settle();
    let send = h.by_role("button", "Send message").expect("Send");
    h.click_node(&send);
    h.settle();
    assert_eq!(h.state().slash_runs, [("name".to_owned(), String::new())]);
    assert!(h.state().toasts.is_empty() && h.state().sent.is_empty());
}

/// rust-only: dictation adds words to a command the person typed, but speech never starts one
#[test]
fn dictated_words_finish_a_typed_command_and_start_none() {
    for (typed, heard, runs) in
        [("/goal ", "/goal Ship it", true), ("", "/goal Ship it", false), ("Please", "/goal Ship it Please", false)]
    {
        let mut h = composer();
        h.type_text(typed);
        h.settle();
        h.update(|s, _| {
            s.state.before_dictation = Some(s.state.edit.clone());
            // The live words show in the box while the person speaks.
            s.state.edit = rune::TextEdit::new("/until npm test");
            s.state.finish_dictation(heard);
        });
        h.focus(COMPOSER_INPUT_KEY);
        press(&mut h, "Enter");
        assert_eq!(!h.state().sent_commands.is_empty(), runs, "{typed:?} then {heard:?}");
    }
}

/// A composer whose workspace has two skills, with the list for `open` on screen.
fn list_open(open: &str) -> Harness<FakeComposerHost> {
    let skill = |name: &str, id: u8| aiden_slash::catalog::SkillCatalogEntry {
        invocation_id: format!("sk1_{id:043}"),
        name: name.to_owned(),
        description: "Does one thing.".to_owned(),
        source: "workspace",
        available: true,
        unavailable_reason: None,
    };
    let mut h = composer();
    h.update(move |s, _| {
        s.skills = vec![skill("Alpha", 1), skill("Beta", 2)];
        s.snap.active_workspace_id = Some("workspace-1".to_owned());
    });
    h.type_text(open);
    h.settle();
    assert!(h.rt.elements().iter().any(|e| e.role == "option"), "{open} opens its list");
    h
}

/// rust-only: Live moves no row of the open list, so the person's Enter runs what they chose
#[test]
fn live_does_not_move_the_row_the_person_chose() {
    for open in ["/", "$"] {
        let mut h = list_open(open);
        press(&mut h, "Down");
        let chosen = h.state().state.slash.selected.clone();
        assert!(chosen.is_some(), "{open}");
        for chord in ["Down", "Up", "End", "Home", "PageDown", "PageUp", "Enter", "Tab"] {
            drive(&mut h, chord);
            assert_eq!(h.state().state.slash.selected, chosen, "{chord} in {open}");
            assert_eq!(h.state().draft(), open, "{chord}");
        }
        assert!(h.state().slash_runs.is_empty() && h.state().sent.is_empty());
    }
}

/// rust-only: a row that is still on screen when the draft changed under it runs and completes nothing
#[test]
fn a_row_picked_for_a_draft_that_is_gone_does_nothing() {
    // `/new` runs at once, `/goal` completes its name first, and `$` takes a skill.
    for (open, row) in [("/new", "slash-option-new"), ("/goal", "slash-option-goal"), ("$al", "Alpha")] {
        // Somebody else wrote the same text; the person's text has another word there now.
        for (draft, typed) in [(open, false), ("hello there", true)] {
            let mut h = list_open(open);
            let rows = h.rt.elements();
            let row = rows
                .iter()
                .find(|e| {
                    e.role == "option"
                        && (e.key.as_deref() == Some(row) || e.label.as_deref().is_some_and(|l| l.contains(row)))
                })
                .and_then(|e| e.key.clone())
                .unwrap_or_else(|| panic!("{open} lists {row}"));
            let (x, y) = h.by_key(&row).expect("the row").center();
            h.hover_at(x, y);
            // No frame in between: the list on screen is the old one, and the click meets its row.
            h.rt.update_retained(move |s, _| s.state.put_back(draft, typed));
            h.press_at(x, y);
            h.settle();
            assert_eq!(h.state().draft(), draft, "{open}, typed {typed}");
            assert!(h.state().slash_runs.is_empty() && h.state().sent.is_empty(), "{open}, typed {typed}");
            assert!(h.state().state.skill_selection.selected.is_none(), "{open}, typed {typed}");
        }
    }
}
