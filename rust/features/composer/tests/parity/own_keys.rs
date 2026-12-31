//! port-of: renderer/components/chat-preferences.test.tsx
//!
//! The person's own keys for Send, New line and the other busy action, in the message box.

use aiden_composer_core::history::{HistoryEntry, ReplyStatus};
use aiden_composer_core::submission::BusySendMode;
use aiden_core::Platform;
use aiden_feature_composer::fake::FakeComposerHost;
use aiden_feature_composer::{COMPOSER_INPUT_KEY, COMPOSER_INPUT_SCROLL_KEY, SendMode};
use aiden_kernel::composer_keys::{ComposerKeys, ComposerShortcutBindings};
use aiden_rune_test::Harness;
use pretty_assertions::assert_eq;
use rune::Ime;

use crate::mount;

/// Send, new line and the other busy action on these keys (`None`: turned off).
pub fn keys(submit: Option<&str>, newline: Option<&str>, alternate: Option<&str>) -> ComposerKeys {
    let own = |key: Option<&str>| key.map(str::to_owned);
    let bindings =
        ComposerShortcutBindings { submit: own(submit), newline: own(newline), submit_alternate: own(alternate) };
    ComposerKeys { bindings, platform: Platform::MacOs }
}

/// ⌘Return sends, Return breaks the line.
pub fn swapped() -> ComposerKeys {
    keys(Some("Command+Return"), Some("Return"), Some("Command+Shift+Return"))
}

fn composer(keys: ComposerKeys, set: impl FnOnce(&mut FakeComposerHost)) -> Harness<FakeComposerHost> {
    let mut host = FakeComposerHost::new();
    host.snap.chat_id = "chat-1".to_owned();
    host.snap.has_messages = true;
    host.keys = Some(keys);
    set(&mut host);
    let mut h = mount(host);
    h.focus(COMPOSER_INPUT_KEY);
    h
}

fn steering(host: &mut FakeComposerHost) {
    host.snap.is_generating = true;
    host.snap.steer_available = true;
    host.snap.busy_mode = BusySendMode::Steer;
}

fn press(h: &mut Harness<FakeComposerHost>, chord: &str) {
    h.press(chord);
    h.settle();
}

fn modes(h: &Harness<FakeComposerHost>) -> Vec<SendMode> {
    h.state().sent.iter().map(|(_, mode)| *mode).collect()
}

/// ts: swapped composer shortcuts make Enter insert a newline and Cmd/Ctrl+Enter send
#[test]
fn swapped_keys_make_return_break_the_line_and_cmd_return_send() {
    let mut h = composer(swapped(), steering);
    h.type_text("Line 1");
    press(&mut h, "Enter");
    assert!(h.state().sent.is_empty(), "Return alone must not send");
    assert_eq!(h.state().draft(), "Line 1\n");

    // The Return that confirms an input method's word neither sends nor breaks the line.
    h.rt.ime(Ime::Preedit("に".to_owned(), Some((0, 3)), Vec::new()));
    h.rt.frame(0.0);
    press(&mut h, "Enter");
    press(&mut h, "Meta+Enter");
    assert!(h.state().sent.is_empty() && h.state().state.edit.is_composing());
    h.rt.ime(Ime::Preedit(String::new(), None, Vec::new()));
    h.rt.ime(Ime::Disabled);
    h.settle();
    assert_eq!(h.state().draft(), "Line 1\n");

    press(&mut h, "Meta+Enter");
    assert_eq!(modes(&h), [SendMode::Steer], "the saved way");
    h.type_text("Queue this");
    press(&mut h, "Meta+Shift+Enter");
    assert_eq!(modes(&h), [SendMode::Steer, SendMode::Queue], "the other way");
}

/// ts: non-Enter newline binding inserts a newline programmatically at the caret
#[test]
fn a_line_break_on_another_key_goes_in_at_the_caret() {
    let mut h = composer(keys(Some("Return"), Some("Alt+J"), Some("Command+Return")), |_| {});
    h.type_text("hello world");
    h.update(|s, _| s.state.edit.set_caret(5));
    press(&mut h, "Alt+j");
    assert_eq!(h.state().draft(), "hello\n world");
    assert_eq!(h.state().state.edit.focus, 6);
    assert!(h.state().sent.is_empty());
    // It is an edit like typing: one undo takes it back.
    press(&mut h, "mod+z");
    assert_eq!(h.state().draft(), "hello world");
}

/// ts: Enter still accepts active slash palette items when Enter is rebound to composer.newline
#[test]
fn return_still_picks_in_the_slash_palette_when_it_breaks_the_line() {
    let mut h = composer(swapped(), |_| {});
    h.type_text("/settings");
    h.settle();
    assert!(h.by_role("listbox", "Slash commands").is_some());
    press(&mut h, "Enter");
    assert_eq!(h.state().slash_runs.len(), 1, "the command ran");
    assert!(h.state().sent.is_empty() && !h.state().draft().contains('\n'));
}

/// rust-only: Rune's field sends on Return by itself, so a Return that no key names must be stopped;
/// main's textarea breaks the line (renderer/components/composer.tsx, the native default)
#[test]
fn a_return_no_key_names_breaks_the_line_and_a_modified_one_is_the_windows() {
    let mut h = composer(keys(None, None, None), |_| {});
    h.type_text("one");
    press(&mut h, "Enter");
    press(&mut h, "Shift+Enter");
    assert_eq!(h.state().draft(), "one\n\n");
    press(&mut h, "Meta+Enter");
    assert_eq!(h.state().draft(), "one\n\n");
    assert!(h.state().sent.is_empty());
    assert_eq!(h.state().window_keys.len(), 1, "the window may have a command on it");
}

/// rust-only: one press sends once, and a held line break repeats (`allowRepeat`,
/// renderer/shared/keybindings.ts:884)
#[test]
fn a_held_send_key_sends_once() {
    let mut h = composer(ComposerKeys::defaults(Platform::MacOs), |host| host.fail_next_send = Some("offline".into()));
    h.type_text("hi");
    let enter = |mods| rune::KeyEvent { key: rune::Key::Enter, mods };
    h.rt.key(enter(rune::Mods::default()));
    h.rt.repeat_key(enter(rune::Mods::default()));
    h.settle();
    assert_eq!(h.state().sent.len(), 0);
    assert_eq!(h.state().draft(), "hi", "the refused draft is back and was not sent again");
    let shift = rune::Mods { shift: true, ..rune::Mods::default() };
    h.rt.key(enter(shift));
    h.rt.repeat_key(enter(shift));
    h.settle();
    assert_eq!(h.state().draft(), "hi\n\n");
}

/// rust-only: Up, then Return keeps an older prompt whatever Return does otherwise
/// (renderer/components/composer.tsx handles the open history first)
#[test]
fn return_still_takes_the_older_prompt_when_it_breaks_the_line() {
    let mut h = composer(swapped(), older_prompt);
    press(&mut h, "ArrowUp");
    press(&mut h, "Enter");
    assert_eq!(h.state().draft(), "an older prompt");
    assert!(h.state().sent.is_empty() && !h.state().state.history.open);
}

/// One sent prompt, which can be changed in a fork.
fn older_prompt(host: &mut FakeComposerHost) {
    host.supports_history_fork = true;
    host.history_entries = vec![HistoryEntry {
        id: "h1".to_owned(),
        prompt: "an older prompt".to_owned(),
        prompt_preview: "an older prompt".to_owned(),
        reply_preview: None,
        reply_status: ReplyStatus::Answered,
        attachment_count: None,
        fork_message_id: Some("u1".to_owned()),
        created_at: Some(1.0),
        time_label: None,
    }];
}

/// rust-only: only Return alone keeps the older prompt and only ⌥Return forks; every other press is
/// the person's own key and sends it (renderer/components/composer.tsx:3326, 3676, 3690, 3767)
#[test]
fn the_own_send_key_sends_the_older_prompt_at_once() {
    for (own, chord) in [
        (swapped(), "Meta+Enter"),
        (keys(Some("Command+Alt+Return"), Some("Return"), None), "Meta+Alt+Enter"),
        // The other busy action sends as usual while nothing runs.
        (ComposerKeys::defaults(Platform::MacOs), "Meta+Enter"),
    ] {
        let mut h = composer(own, older_prompt);
        press(&mut h, "ArrowUp");
        assert!(h.state().state.history.open);
        press(&mut h, chord);
        let sent: Vec<_> = h.state().sent.iter().map(|(draft, _)| draft.text.clone()).collect();
        assert_eq!(sent, ["an older prompt"], "{chord}");
        assert!(!h.state().state.history.open && h.state().forks.is_empty(), "{chord}");
        assert_eq!(h.state().draft(), "", "{chord}");
    }
}

/// rust-only: a tall draft keeps the caret in view when a key breaks its line, as typing does
#[test]
fn a_line_break_keeps_the_caret_in_view() {
    let mut h = composer(swapped(), |_| {});
    for _ in 0..30 {
        press(&mut h, "Enter");
    }
    let caret = h.rt.input_caret(COMPOSER_INPUT_KEY).expect("a caret");
    let area = h.by_key(COMPOSER_INPUT_SCROLL_KEY).expect("the message box").info.rect;
    // renderer/components/composer.tsx:4436: `max-h-48`, and the textarea scrolls inside it.
    assert_eq!(area[3], 192.0);
    assert!(caret[1] > area[1] && caret[1] + caret[3] <= area[1] + area[3], "{caret:?} in {area:?}");
}
