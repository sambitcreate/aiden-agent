//! The person's own keys for Send and New line, saved in Settings, in every message box.

use aiden_desktop::menu;
use aiden_e2e::{AppHarness, E2E_ASSISTANT_RESPONSE};
use aiden_keymap::CommandId;
use aiden_keymap::overrides::KeybindingMutation;

use super::{bind, started};

/// ⌘↩ sends, ↩ breaks the line.
pub(crate) fn swap(app: &mut AppHarness) {
    // The other busy action gives up ⌘↩ first, then Send gives up ↩.
    bind(app, CommandId::ComposerSubmitAlternate, "Command+Shift+Return");
    bind(app, CommandId::ComposerSubmit, "Command+Return");
    bind(app, CommandId::ComposerNewline, "Return");
}

fn prompts(app: &AppHarness, words: &str) -> usize {
    app.provider.requests().iter().filter(|r| aiden_json::to_string(&r.body).contains(words)).count()
}

/// rust-only: the saved form is Electron's, it lasts, and the message box and Quick Chat follow it at once.
#[test]
fn saved_send_and_new_line_keys_work_in_every_message_box() {
    let mut app = started();
    swap(&mut app);
    let saved = aiden_e2e::read_json(&app.paths().user_data.join("settings.json"));
    let commands = ["settings", "keybindings", "commands"].iter().try_fold(&saved, |at, name| at.get(name));
    let commands = commands.expect("the saved shortcuts");
    let key = |id: &str| commands.get(id).and_then(|c| c.get("binding")).and_then(aiden_json::Value::as_str);
    // The same words keybindings.ts saves (`applyKeybindingMutation`).
    assert_eq!(key("composer.submit"), Some("Command+Return"));
    assert_eq!(key("composer.newline"), Some("Return"));
    assert_eq!(key("composer.submitAlternate"), Some("Command+Shift+Return"));

    app.h.focus(aiden_desktop::view::COMPOSER_INPUT_KEY);
    app.type_text("First line");
    app.press("Enter");
    app.type_text("second line");
    app.pump();
    assert_eq!(app.state().composer.edit.text, "First line\nsecond line");
    app.press("mod+Enter");
    app.wait_until("the sent message", |a| prompts(a, r"First line\nsecond line") > 0);
    app.wait_until("an empty box", |a| a.state().composer.edit.text.is_empty());

    let mut app = app.relaunch();
    app.pump();
    app.h.update(|s, _| {
        assert!(aiden_desktop::quick_chat::toggle(s, aiden_shell_core::quick_chat::QuickChatOpenSource::Command));
    });
    app.pump();
    app.quick_chat.focus(aiden_desktop::quick_chat::view::INPUT_KEY);
    app.quick_chat.type_text("Quick first");
    app.quick_chat.press("Enter");
    app.pump();
    assert_eq!(app.quick_chat_state().input.text, "Quick first\n");
    assert_eq!(prompts(&app, "Quick first"), 0);

    // A key changed while the window is open counts at once.
    app.h.update(|s, _| {
        menu::save_keybinding_override(s, KeybindingMutation::bind(CommandId::ComposerSubmit, "Command+Alt+Return"))
            .expect("save the shortcut");
    });
    app.pump();
    app.quick_chat.press("mod+Enter");
    app.pump();
    assert_eq!(prompts(&app, "Quick first"), 0);
    app.quick_chat.press("mod+alt+Enter");
    app.wait_until("Quick Chat's message", |a| prompts(a, "Quick first") > 0);
    app.wait_until("Quick Chat's answer", |a| {
        a.quick_chat.elements().iter().any(|e| e.text.as_deref().is_some_and(|t| t.contains(E2E_ASSISTANT_RESPONSE)))
    });
}
