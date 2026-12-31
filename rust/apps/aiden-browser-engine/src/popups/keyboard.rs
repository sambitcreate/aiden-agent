//! The shortcuts of an app's Edit and Window menus in a page's own window. This process has no menus, and
//! a password that cannot be pasted ends a sign-in.

use cef::rc::Rc as _;
use cef::{
    Browser, ImplBrowser, ImplBrowserHost, ImplKeyboardHandler, KeyEvent, KeyEventType, KeyboardHandler,
    WrapKeyboardHandler, wrap_keyboard_handler,
};

use crate::keys::{cef_mods, menu_edit};
use crate::protocol::MOD_CMD;

/// Whether `event` is a key going down, and which one, as [`menu_edit`] names it.
fn pressed(event: &KeyEvent) -> Option<String> {
    let key = u8::try_from(event.windows_key_code).ok().filter(u8::is_ascii_alphabetic)?;
    (event.type_ == KeyEventType::RAWKEYDOWN).then(|| char::from(key).to_string())
}

/// Command and W, and nothing else.
fn closes(key: &str, modifiers: u32) -> bool {
    key.eq_ignore_ascii_case("w") && modifiers & cef_mods(u8::MAX) == cef_mods(MOD_CMD)
}

wrap_keyboard_handler! {
    pub struct PopupKeyboardHandler;

    impl KeyboardHandler {
        fn on_pre_key_event(
            &self,
            browser: Option<&mut Browser>,
            event: Option<&KeyEvent>,
            _os_event: *mut u8,
            _is_keyboard_shortcut: Option<&mut ::std::os::raw::c_int>,
        ) -> ::std::os::raw::c_int {
            let (Some(browser), Some(event)) = (browser, event) else { return 0 };
            let Some(key) = pressed(event) else { return 0 };
            if closes(&key, event.modifiers) {
                if let Some(host) = browser.host() {
                    host.close_browser(0);
                }
                return 1;
            }
            let (Some(edit), Some(frame)) = (menu_edit(&key, event.modifiers), browser.focused_frame()) else {
                return 0;
            };
            edit.apply(&frame);
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::MOD_SHIFT;

    #[test]
    fn command_w_closes_the_window_and_letters_alone_are_text() {
        let key = |code: u8, bits: u8| KeyEvent {
            type_: KeyEventType::RAWKEYDOWN,
            windows_key_code: i32::from(code),
            modifiers: cef_mods(bits),
            ..KeyEvent::default()
        };
        assert_eq!(pressed(&key(b'V', MOD_CMD)).as_deref(), Some("V"));
        assert_eq!(pressed(&KeyEvent { type_: KeyEventType::KEYUP, ..key(b'V', MOD_CMD) }), None);
        assert!(closes("W", cef_mods(MOD_CMD)));
        assert!(!closes("W", 0) && !closes("W", cef_mods(MOD_CMD | MOD_SHIFT)) && !closes("V", cef_mods(MOD_CMD)));
    }
}
