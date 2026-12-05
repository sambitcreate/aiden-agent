//! The one adapter from a Rune key press to the DOM-shaped key events the headless crates take
//! (`KeyboardEventLike`, `ShortcutKeyEvent`, `DismissKeyEvent`).
//!
//! Rune's `Mods::cmd` is the platform's primary modifier: ⌘ on macOS (reported with `logo`) and
//! Ctrl elsewhere (reported with `ctrl`). The DOM has no such flag: `metaKey` is ⌘ / Super and
//! `ctrlKey` is Control on every platform. Mapping `meta_key = mods.cmd` would set both on Linux,
//! which breaks `approval_shortcut_for_key` (`ctrl && !meta`) and every `Control` accelerator, so
//! callers convert here instead. The physical key (`code`) comes from the handler's
//! `Tx::physical_key` (winit names its codes as the DOM does: `KeyA`, `Digit1`, `BracketLeft`),
//! so accelerators such as `Command+Alt+[` stay layout independent.

use aiden_composer_core::keys::{DismissKeyEvent, ShortcutKeyEvent};
use aiden_core::Platform;
use aiden_keymap::accelerator::KeyboardEventLike;
use rune::{Key, KeyEvent, Mods, PhysicalKeyCode, Tx};

/// A Rune key press as the DOM would report it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DomKey {
    /// `key`, `code` and the four modifier flags.
    pub event: KeyboardEventLike,
    /// `repeat`: the OS auto-repeat of a held key.
    pub repeat: bool,
}

impl DomKey {
    /// The press as an approval-shortcut event.
    pub fn shortcut(&self) -> ShortcutKeyEvent {
        ShortcutKeyEvent {
            key: self.event.key.clone(),
            meta_key: self.event.meta_key,
            ctrl_key: self.event.ctrl_key,
            alt_key: self.event.alt_key,
            shift_key: self.event.shift_key,
            repeat: self.repeat,
        }
    }

    /// The press as a dismiss-key event. Rune delivers no key events while an input method is
    /// composing (the text field takes them), so the composing flags stay off; the caller sets
    /// `default_prevented` when something nearer the focus handled the key.
    pub fn dismiss(&self, default_prevented: bool) -> DismissKeyEvent {
        DismissKeyEvent { key: self.event.key.clone(), default_prevented, ..DismissKeyEvent::default() }
    }
}

/// `metaKey` and `ctrlKey` for `mods` on `platform`.
pub fn dom_modifiers(mods: Mods, platform: Platform) -> (bool, bool) {
    if platform == Platform::MacOs {
        // ⌘ is `logo` (and `cmd`); Control is `ctrl`.
        (mods.logo || mods.cmd, mods.ctrl)
    } else {
        // Ctrl is `ctrl` (and `cmd`); Super is `logo`. A bare `cmd` (a script) is Ctrl.
        (mods.logo, mods.ctrl || mods.cmd)
    }
}

/// The DOM `key` for a Rune key (`Unidentified` for keys the DOM names differently or not at
/// all, such as modifier and media keys).
pub fn dom_key(key: &Key, shift: bool) -> String {
    match key {
        Key::Text(t) => t.clone(),
        // Cmd+V arrives as `Command('v')`; the DOM reports "v", or "V" with Shift.
        Key::Command(c) if shift => c.to_uppercase().collect(),
        Key::Command(c) => c.to_string(),
        Key::Function(n) => format!("F{n}"),
        other => match other {
            Key::Enter => "Enter",
            Key::Backspace => "Backspace",
            Key::Delete => "Delete",
            Key::Left => "ArrowLeft",
            Key::Right => "ArrowRight",
            Key::Up => "ArrowUp",
            Key::Down => "ArrowDown",
            Key::Home => "Home",
            Key::End => "End",
            Key::PageUp => "PageUp",
            Key::PageDown => "PageDown",
            Key::Insert => "Insert",
            Key::PrintScreen => "PrintScreen",
            Key::ScrollLock => "ScrollLock",
            Key::Pause => "Pause",
            Key::Escape => "Escape",
            Key::Tab => "Tab",
            Key::ContextMenu => "ContextMenu",
            Key::BrowserBack => "BrowserBack",
            Key::BrowserForward => "BrowserForward",
            _ => "Unidentified",
        }
        .to_owned(),
    }
}

/// The DOM `code` for a physical key: winit's variant names are the UI Events codes.
pub fn dom_code(code: PhysicalKeyCode) -> String {
    format!("{code:?}")
}

/// A Rune key press, its physical key and repeat flag, as the DOM reports it on `platform`.
pub fn from_rune(event: &KeyEvent, physical: Option<PhysicalKeyCode>, repeat: bool, platform: Platform) -> DomKey {
    let (meta_key, ctrl_key) = dom_modifiers(event.mods, platform);
    DomKey {
        event: KeyboardEventLike {
            key: dom_key(&event.key, event.mods.shift),
            code: physical.map(dom_code),
            meta_key,
            ctrl_key,
            alt_key: event.mods.alt,
            shift_key: event.mods.shift,
        },
        repeat,
    }
}

/// [`from_rune`] inside a key handler: the physical key and repeat come from `tx`.
pub fn from_tx(event: &KeyEvent, tx: &Tx, platform: Platform) -> DomKey {
    from_rune(event, tx.physical_key(), tx.key_repeat(), platform)
}

#[cfg(test)]
mod tests {
    use super::*;
    use aiden_composer_core::keys::{ApprovalShortcut, approval_shortcut_for_key, is_dismiss_key};
    use aiden_keymap::accelerator::{KeyboardPlatform, matches_accelerator};

    fn press(key: Key, mods: Mods) -> KeyEvent {
        KeyEvent { key, mods }
    }

    /// What Rune reports for Ctrl held off macOS: `cmd` with `ctrl`.
    fn linux_ctrl() -> Mods {
        Mods { cmd: true, ctrl: true, ..Mods::default() }
    }

    /// What Rune reports for ⌘ held on macOS: `cmd` with `logo`.
    fn mac_cmd() -> Mods {
        Mods { cmd: true, logo: true, ..Mods::default() }
    }

    #[test]
    fn ctrl_enter_on_linux_is_the_approval_shortcut_and_not_meta() {
        let k = from_rune(&press(Key::Enter, linux_ctrl()), Some(PhysicalKeyCode::Enter), false, Platform::Linux);
        assert!(k.event.ctrl_key && !k.event.meta_key, "Ctrl only, never Ctrl+Meta");
        assert_eq!(approval_shortcut_for_key(&k.shortcut(), Platform::Linux), Some(ApprovalShortcut::Allow));
    }

    #[test]
    fn cmd_enter_on_macos_is_the_approval_shortcut() {
        let k = from_rune(&press(Key::Enter, mac_cmd()), Some(PhysicalKeyCode::Enter), false, Platform::MacOs);
        assert!(k.event.meta_key && !k.event.ctrl_key, "⌘ only");
        assert_eq!(approval_shortcut_for_key(&k.shortcut(), Platform::MacOs), Some(ApprovalShortcut::Allow));
        // Control+Enter on macOS is not ⌘↩.
        let ctrl = from_rune(&press(Key::Enter, Mods { ctrl: true, ..Mods::default() }), None, false, Platform::MacOs);
        assert_eq!(approval_shortcut_for_key(&ctrl.shortcut(), Platform::MacOs), None);
    }

    #[test]
    fn a_repeated_press_is_no_approval() {
        let k = from_rune(&press(Key::Enter, linux_ctrl()), None, true, Platform::Linux);
        assert_eq!(approval_shortcut_for_key(&k.shortcut(), Platform::Linux), None);
    }

    #[test]
    fn physical_codes_keep_punctuation_accelerators_layout_independent() {
        // ⌘⌥[ on a German layout types another character; the physical key still names it.
        let mods = Mods { alt: true, ..mac_cmd() };
        let k = from_rune(&press(Key::Command('ü'), mods), Some(PhysicalKeyCode::BracketLeft), false, Platform::MacOs);
        assert_eq!(k.event.code.as_deref(), Some("BracketLeft"));
        assert!(matches_accelerator(&k.event, "Command+Alt+[", KeyboardPlatform::Darwin));
        let linux = Mods { alt: true, ..linux_ctrl() };
        let k = from_rune(&press(Key::Command('k'), linux), Some(PhysicalKeyCode::KeyK), false, Platform::Linux);
        assert_eq!(k.event.code.as_deref(), Some("KeyK"));
        assert!(matches_accelerator(&k.event, "Command+Alt+K", KeyboardPlatform::Linux));
        assert!(!matches_accelerator(&k.event, "Control+Alt+K", KeyboardPlatform::Linux), "Ctrl is Command off macOS");
    }

    #[test]
    fn escape_is_a_dismiss_key_unless_handled() {
        let k = from_rune(&press(Key::Escape, Mods::default()), Some(PhysicalKeyCode::Escape), false, Platform::Linux);
        assert!(is_dismiss_key(&k.dismiss(false)));
        assert!(!is_dismiss_key(&k.dismiss(true)));
    }

    #[test]
    fn keys_take_their_dom_names() {
        assert_eq!(dom_key(&Key::Left, false), "ArrowLeft");
        assert_eq!(dom_key(&Key::Command('v'), true), "V");
        assert_eq!(dom_key(&Key::Function(5), false), "F5");
        assert_eq!(dom_key(&Key::Text("é".into()), false), "é");
    }
}
