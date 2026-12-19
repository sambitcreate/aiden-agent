//! port-of: renderer/lib/dialog-enter.test.ts

use aiden_ui::dialog_enter::DialogEnterTarget::{Combobox, InForm, Other, TextField};
use aiden_ui::dialog_enter::should_submit_dialog_on_enter;
use rune::{Key, KeyEvent, Mods};

fn enter(mods: Mods) -> KeyEvent {
    KeyEvent { key: Key::Enter, mods }
}

fn cmd() -> Mods {
    Mods { cmd: true, ..Mods::default() }
}

/// ts: plain Enter confirms from single-line text fields only
#[test]
fn plain_enter_confirms_from_single_line_text_fields_only() {
    assert!(should_submit_dialog_on_enter(&enter(Mods::default()), false, TextField));
    // Multi-line text keeps Enter for new lines; buttons and toggles keep native activation.
    assert!(!should_submit_dialog_on_enter(&enter(Mods::default()), false, Other));
}

/// ts: Mod+Enter confirms from multi-line text and other controls
#[test]
fn mod_enter_confirms_from_multi_line_text_and_other_controls() {
    assert!(should_submit_dialog_on_enter(&enter(cmd()), false, Other));
    assert!(should_submit_dialog_on_enter(&enter(Mods { ctrl: true, ..Mods::default() }), false, Other));
    assert!(should_submit_dialog_on_enter(&enter(cmd()), false, Combobox));
}

/// ts: Enter is left to IME composition, comboboxes, forms, and handlers that claimed it
#[test]
fn enter_is_left_to_ime_composition_comboboxes_forms_and_handlers_that_claimed_it() {
    let plain = enter(Mods::default());
    assert!(!should_submit_dialog_on_enter(&plain, true, TextField));
    assert!(!should_submit_dialog_on_enter(&plain, false, Combobox));
    assert!(!should_submit_dialog_on_enter(&plain, false, InForm));
    assert!(!should_submit_dialog_on_enter(&enter(cmd()), false, InForm));
    assert!(!should_submit_dialog_on_enter(&enter(Mods { shift: true, ..Mods::default() }), false, TextField));
    assert!(!should_submit_dialog_on_enter(&enter(Mods { alt: true, ..cmd() }), false, TextField));
    assert!(!should_submit_dialog_on_enter(&KeyEvent { key: Key::Text("a".into()), mods: cmd() }, false, TextField));
}
