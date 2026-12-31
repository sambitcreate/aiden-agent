//! port-of: main/services/bot-computers/keysyms.test.ts

use aiden_bot_computers::keysyms::{
    CharacterKey, KeyStroke, character_key, chord_key_strokes, hid_usage_for_code, keysym_for_hid_usage,
    text_key_strokes, xk,
};

fn down(keysym: u32) -> KeyStroke {
    KeyStroke { keysym, down: true }
}

fn up(keysym: u32) -> KeyStroke {
    KeyStroke { keysym, down: false }
}

/// ts: what the viewer sends for each physical key reaches the guest as that key's keysym
#[test]
fn what_the_viewer_sends_for_each_physical_key_reaches_the_guest_as_that_key_s_keysym() {
    let cases: [(&str, u32); 28] = [
        ("KeyA", 0x61),
        ("KeyZ", 0x7a),
        ("Digit1", 0x31),
        ("Digit9", 0x39),
        ("Digit0", 0x30),
        ("Enter", xk::Return),
        ("Escape", xk::Escape),
        ("Backspace", xk::BackSpace),
        ("Delete", xk::Delete),
        ("Tab", xk::Tab),
        ("Space", 0x20),
        ("Minus", 0x2d),
        ("Equal", 0x3d),
        ("BracketLeft", 0x5b),
        ("Backslash", 0x5c),
        ("Semicolon", 0x3b),
        ("Quote", 0x27),
        ("Backquote", 0x60),
        ("Comma", 0x2c),
        ("Period", 0x2e),
        ("Slash", 0x2f),
        ("ArrowLeft", xk::Left),
        ("ArrowUp", xk::Up),
        ("ShiftLeft", xk::Shift_L),
        ("ControlLeft", xk::Control_L),
        ("AltLeft", xk::Alt_L),
        ("MetaLeft", xk::Super_L),
        ("MetaRight", xk::Super_R),
    ];
    for (code, keysym) in cases {
        let usage = hid_usage_for_code(code).expect(code);
        assert_eq!(keysym_for_hid_usage(usage), Some(keysym), "{code}");
    }
}

/// ts: function keys and unknown usages
#[test]
fn function_keys_and_unknown_usages() {
    assert_eq!(keysym_for_hid_usage(0x3a), Some(0xffbe));
    assert_eq!(keysym_for_hid_usage(0x45), Some(0xffc9));
    assert_eq!(keysym_for_hid_usage(0x68), Some(0xffca));
    assert_eq!(keysym_for_hid_usage(0x00), None);
    assert_eq!(keysym_for_hid_usage(0x46), None);
}

/// ts: typing holds Shift for capitals and shifted symbols, pressing the unshifted US key
#[test]
fn typing_holds_shift_for_capitals_and_shifted_symbols_pressing_the_unshifted_us_key() {
    assert_eq!(
        text_key_strokes("aB!").unwrap(),
        vec![
            down(0x61),
            up(0x61),
            down(xk::Shift_L),
            down(0x62),
            up(0x62),
            up(xk::Shift_L),
            down(xk::Shift_L),
            down(0x31),
            up(0x31),
            up(xk::Shift_L),
        ]
    );
    assert_eq!(character_key("?").unwrap(), CharacterKey { keysym: 0x2f, shift: true });
    assert_eq!(character_key("~").unwrap(), CharacterKey { keysym: 0x60, shift: true });
    assert_eq!(character_key(" ").unwrap(), CharacterKey { keysym: 0x20, shift: false });
}

/// ts: line breaks and tabs are keys, other characters are Unicode keysyms, and control characters are refused
#[test]
fn line_breaks_and_tabs_are_keys_other_characters_are_unicode_keysyms_and_control_characters_are_refused() {
    assert_eq!(character_key("\n").unwrap(), CharacterKey { keysym: xk::Return, shift: false });
    assert_eq!(character_key("\t").unwrap(), CharacterKey { keysym: xk::Tab, shift: false });
    assert_eq!(character_key("é").unwrap(), CharacterKey { keysym: 0x0100_00e9, shift: false });
    assert_eq!(character_key("😀").unwrap(), CharacterKey { keysym: 0x0101_f600, shift: false });
    assert!(character_key("\u{0007}").is_err());
    assert!(character_key("ab").is_err());
}

/// ts: a chord presses modifiers in order, mapping Command to Control on Linux, then releases in reverse
#[test]
fn a_chord_presses_modifiers_in_order_the_key_then_releases_in_reverse() {
    assert_eq!(
        chord_key_strokes("cmd+shift+t").unwrap(),
        vec![down(xk::Shift_L), down(xk::Control_L), down(0x74), up(0x74), up(xk::Control_L), up(xk::Shift_L),]
    );
    assert_eq!(chord_key_strokes("Return").unwrap(), vec![down(xk::Return), up(xk::Return)]);
    assert_eq!(
        chord_key_strokes("option+left").unwrap(),
        vec![down(xk::Alt_L), down(xk::Left), up(xk::Left), up(xk::Alt_L)]
    );
    assert_eq!(chord_key_strokes("f5").unwrap(), vec![down(0xffc2), up(0xffc2)]);
}

/// ts: a chord on a shifted symbol adds Shift once
#[test]
fn a_chord_on_a_shifted_symbol_adds_shift_once() {
    assert_eq!(
        chord_key_strokes("cmd+?").unwrap(),
        vec![down(xk::Control_L), down(xk::Shift_L), down(0x2f), up(0x2f), up(xk::Shift_L), up(xk::Control_L),]
    );
    assert_eq!(chord_key_strokes("shift+?").unwrap(), vec![down(xk::Shift_L), down(0x2f), up(0x2f), up(xk::Shift_L)]);
}

/// ts: Computer Use's blocked shortcuts, fn and unknown keys are refused
#[test]
fn computer_use_s_blocked_shortcuts_fn_and_unknown_keys_are_refused() {
    assert!(chord_key_strokes("cmd+q").unwrap_err().contains("blocked"));
    assert!(chord_key_strokes("cmd+option+backspace").unwrap_err().contains("blocked"));
    assert!(chord_key_strokes("fn+f1").unwrap_err().contains("can't be sent"));
    assert!(chord_key_strokes("cmd+warp").unwrap_err().contains("Unknown key"));
    assert!(chord_key_strokes("").unwrap_err().contains("non-empty"));
}

/// ts: Command key chords and click modifiers map to Ctrl while Super stays Super
#[test]
fn command_key_chords_and_click_modifiers_map_to_ctrl_while_super_stays_super() {
    assert_eq!(chord_key_strokes("cmd+s").unwrap(), vec![down(xk::Control_L), down(0x73), up(0x73), up(xk::Control_L)]);
    assert_eq!(
        chord_key_strokes("command+shift+t").unwrap(),
        vec![down(xk::Shift_L), down(xk::Control_L), down(0x74), up(0x74), up(xk::Control_L), up(xk::Shift_L)]
    );
    assert_eq!(
        chord_key_strokes("cmd+ctrl+c").unwrap(),
        vec![down(xk::Control_L), down(0x63), up(0x63), up(xk::Control_L)]
    );
    assert_eq!(chord_key_strokes("super+a").unwrap(), vec![down(xk::Super_L), down(0x61), up(0x61), up(xk::Super_L)]);
    let held = |names: &[&str]| {
        let names = names.iter().map(|name| serde_json::Value::from(*name)).collect();
        aiden_bot_computers::computer_tool::bot_computer_modifier_keysyms(Some(&names)).unwrap()
    };
    assert_eq!(held(&["cmd", "shift"]), vec![xk::Shift_L, xk::Control_L]);
    assert_eq!(held(&["cmd", "ctrl"]), vec![xk::Control_L]);
}
