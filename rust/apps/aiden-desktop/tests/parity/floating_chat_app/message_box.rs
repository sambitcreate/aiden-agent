//! port-of: renderer/quick-chat/floating-chat-app.test.tsx
//!
//! The message box of Quick Chat: its keys, and a message longer than the box.

use aiden_core::Platform;
use aiden_desktop::quick_chat::view::INPUT_KEY;
use aiden_kernel::composer_keys::{ComposerKeys, ComposerShortcutBindings};
use aiden_rune_test::Harness;
use rune::Ime;

use super::{Call, FakeQuickChatHost, mount};

fn swapped() -> ComposerKeys {
    let own = |key: &str| Some(key.to_owned());
    ComposerKeys {
        bindings: ComposerShortcutBindings {
            submit: own("Command+Return"),
            newline: own("Return"),
            submit_alternate: own("Command+Shift+Return"),
        },
        platform: Platform::MacOs,
    }
}

fn started(h: &Harness<FakeQuickChatHost>) -> bool {
    h.state().calls.iter().any(|call| matches!(call, Call::StartGeneration(_)))
}

fn press(h: &mut Harness<FakeQuickChatHost>, chord: &str) {
    h.press(chord);
    h.settle();
}

/// ts: FloatingChatApp and FloatingComposer respect rebound composer shortcuts and ignore IME keyCode 229
#[test]
fn quick_chat_follows_the_persons_own_send_and_new_line_keys() {
    let mut host = FakeQuickChatHost::new();
    host.keys = swapped();
    let mut h = mount(host);
    h.focus(INPUT_KEY);
    h.type_text("Hello");
    press(&mut h, "Enter");
    assert_eq!(h.state().state.input.text, "Hello\n");
    assert!(!started(&h), "Return alone must not send");

    // The Return that confirms an input method's word stays its own.
    h.rt.ime(Ime::Preedit("に".to_owned(), Some((0, 3)), Vec::new()));
    h.rt.frame(0.0);
    press(&mut h, "Enter");
    press(&mut h, "Meta+Enter");
    assert!(!started(&h) && h.state().state.input.is_composing());
    h.rt.ime(Ime::Preedit(String::new(), None, Vec::new()));
    h.rt.ime(Ime::Disabled);
    h.settle();
    assert_eq!(h.state().state.input.text, "Hello\n");

    press(&mut h, "Meta+Enter");
    assert!(started(&h));
}

/// rust-only: a message longer than the box scrolls inside it (`max-h-[140px]`, and `max-h-full` in
/// the compact card, floating-composer.tsx:451-452) and the line being written stays in sight.
#[test]
fn a_long_message_scrolls_inside_the_box_with_the_caret_in_view() {
    for compact in [false, true] {
        let mut host = FakeQuickChatHost::new();
        host.keys = swapped();
        host.compact = compact;
        let mut h = mount(host);
        h.focus(INPUT_KEY);
        for _ in 0..20 {
            press(&mut h, "Enter");
        }
        let caret = h.rt.input_caret(INPUT_KEY).expect("a caret");
        let area = h.by_key("quick-chat-input-scroll").expect("the box").info.rect;
        assert!(compact || area[3] == 140.0, "{area:?}");
        assert!(
            caret[1] >= area[1] && caret[1] + caret[3] <= area[1] + area[3] + 0.5,
            "compact {compact}: {caret:?} in {area:?}"
        );
        let send = h.by_key(aiden_desktop::quick_chat::view::SEND_BTN_KEY).expect("Send").info.rect;
        assert!(area[1] + area[3] <= send[1], "compact {compact}: {area:?} over Send {send:?}");
    }
}
