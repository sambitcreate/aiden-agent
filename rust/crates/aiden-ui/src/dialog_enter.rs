//! `renderer/lib/dialog-enter.ts`: when a key press inside a dialog runs its primary action.
//!
//! Plain Enter confirms from a single-line text field; Mod+Enter confirms from anywhere, including
//! multi-line text. Widgets that own Enter are left alone.

use rune::{Key, KeyEvent};

/// The control that had focus when the key arrived (`DialogEnterTarget`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DialogEnterTarget {
    /// A one-line text field.
    TextField,
    /// A text field that opens a list; Enter picks from it.
    Combobox,
    /// Multi-line text, a button, a toggle or anything else with its own Enter.
    Other,
    /// Anything inside a form whose own submit handles Enter.
    InForm,
}

/// `shouldSubmitDialogOnEnter`. `composing` is true while an input method owns the key. A key some
/// inner handler claimed never reaches a Rune `on_key`, which is TypeScript's `defaultPrevented`.
pub fn should_submit_dialog_on_enter(ev: &KeyEvent, composing: bool, target: DialogEnterTarget) -> bool {
    if ev.key != Key::Enter || composing || ev.mods.shift || ev.mods.alt || target == DialogEnterTarget::InForm {
        return false;
    }
    ev.mods.cmd || ev.mods.ctrl || target == DialogEnterTarget::TextField
}
