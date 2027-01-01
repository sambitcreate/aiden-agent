//! The keys of a message box, for every box the app draws: the composer, Quick Chat, a Bot's chat
//! and the side question. Main's boxes are `<textarea>`s that match the person's own keys
//! (`renderer/lib/composer-shortcuts.ts`) and leave the rest to the browser.
//!
//! A box asks [`ComposerKeys::press`] from its field's `on_input_key`. Rune gives a Return that
//! belongs to an input method to the input method, so no press arrives while text is being composed.

use aiden_core::Platform;
use aiden_keymap::accelerator::KeyboardPlatform;
pub use aiden_keymap::composer_shortcuts::{ComposerKeyAction, ComposerShortcutBindings};
use rune::{Key, KeyEvent, Mods, TextEdit, Tx};

use crate::rune_input::{DomKey, from_rune, from_tx};

/// What a message box does with a key press.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComposerPress {
    /// Do this.
    Act(ComposerKeyAction),
    /// A Return with a modifier that no key of the box names: the box does nothing with it. The
    /// window may have a command on it.
    Unclaimed,
    /// A held send key repeats: one press sends once.
    Repeat,
    /// Not the box's: the field and the window decide.
    Pass,
}

/// The person's message box keys on this computer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComposerKeys {
    /// The keys as set.
    pub bindings: ComposerShortcutBindings,
    /// Whose modifiers they name.
    pub platform: Platform,
}

impl Default for ComposerKeys {
    fn default() -> Self {
        Self::defaults(Platform::current())
    }
}

impl ComposerKeys {
    /// Aiden's own keys on `platform`: Return, Shift+Return and ⌘Return or Ctrl+Return.
    #[must_use]
    pub fn defaults(platform: Platform) -> Self {
        Self { bindings: ComposerShortcutBindings::default(), platform }
    }

    /// What `ev` means, inside its key handler.
    #[must_use]
    pub fn press(&self, ev: &KeyEvent, tx: &Tx) -> ComposerPress {
        self.read(&from_tx(ev, tx, self.platform), ev)
    }

    /// What Return without a modifier means: the system can ask a field for it with no key press (a
    /// key rebound to `insertNewline:`).
    #[must_use]
    pub fn plain_return(&self) -> ComposerPress {
        let ev = KeyEvent { key: Key::Enter, mods: Mods::default() };
        self.read(&from_rune(&ev, None, false, self.platform), &ev)
    }

    fn read(&self, dom: &DomKey, ev: &KeyEvent) -> ComposerPress {
        match self.bindings.action(&dom.event, KeyboardPlatform::from_host(self.platform)) {
            Some(ComposerKeyAction::Newline) => ComposerPress::Act(ComposerKeyAction::Newline),
            Some(_) if dom.repeat => ComposerPress::Repeat,
            Some(action) => ComposerPress::Act(action),
            // A textarea takes a Return nobody claimed as a line break, except with the primary
            // modifier. Rune's field would send.
            None if ev.key == Key::Enter && ev.mods.cmd => ComposerPress::Unclaimed,
            None if ev.key == Key::Enter => ComposerPress::Act(ComposerKeyAction::Newline),
            None => ComposerPress::Pass,
        }
    }
}

/// Puts a line break at the caret, or over the selection, as one undo step.
pub fn insert_newline(edit: &mut TextEdit) {
    // Shift+Return is a multi-line field's own line break.
    let _ = edit.key(&KeyEvent { key: Key::Enter, mods: Mods { shift: true, ..Mods::default() } }, None);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn enter(mods: Mods) -> KeyEvent {
        KeyEvent { key: Key::Enter, mods }
    }

    fn cmd() -> Mods {
        Mods { cmd: true, logo: true, ..Mods::default() }
    }

    fn shift() -> Mods {
        Mods { shift: true, ..Mods::default() }
    }

    #[test]
    fn an_unclaimed_return_breaks_the_line_as_a_textarea_does_and_never_sends() {
        let tx = Tx::default();
        let mut keys = ComposerKeys::defaults(Platform::MacOs);
        let act = ComposerPress::Act;
        assert_eq!(keys.press(&enter(Mods::default()), &tx), act(ComposerKeyAction::Submit));
        assert_eq!(keys.plain_return(), act(ComposerKeyAction::Submit));
        assert_eq!(keys.press(&enter(shift()), &tx), act(ComposerKeyAction::Newline));
        assert_eq!(keys.press(&enter(cmd()), &tx), act(ComposerKeyAction::SubmitAlternate));
        assert_eq!(
            keys.press(&KeyEvent { key: Key::Text("a".into()), mods: Mods::default() }, &tx),
            ComposerPress::Pass
        );

        // Every key turned off.
        keys.bindings = ComposerShortcutBindings { submit: None, newline: None, submit_alternate: None };
        assert_eq!(keys.press(&enter(Mods::default()), &tx), act(ComposerKeyAction::Newline));
        assert_eq!(keys.plain_return(), act(ComposerKeyAction::Newline));
        assert_eq!(keys.press(&enter(shift()), &tx), act(ComposerKeyAction::Newline));
        assert_eq!(keys.press(&enter(cmd()), &tx), ComposerPress::Unclaimed);
    }

    #[test]
    fn a_line_break_goes_over_the_selection_and_undoes_in_one_step() {
        let mut edit = TextEdit::new("one two");
        edit.anchor = 3;
        edit.focus = 4;
        insert_newline(&mut edit);
        assert_eq!((edit.text.as_str(), edit.focus), ("one\ntwo", 4));
        edit.undo();
        assert_eq!(edit.text, "one two");
    }
}
