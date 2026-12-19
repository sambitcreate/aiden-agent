//! port-of: renderer/canvas/canvas-keymap-core.test.ts

use std::collections::HashSet;

use aiden_feature_design_mode::canvas_core::canvas_keymap::{
    CANVAS_COMMAND_SHORTCUTS, CANVAS_TOOL_SHORTCUTS, CanvasCommand, CanvasKeyContext, CanvasKeyEvent, CanvasTool,
    resolve_canvas_key,
};
use aiden_feature_design_mode::canvas_core::canvas_viewport::format_zoom_percent;
use aiden_keymap::{COMMANDS, KeyboardPlatform};
use pretty_assertions::assert_eq;

fn key(code: &str) -> CanvasKeyEvent {
    let k = code.strip_prefix("Key").or_else(|| code.strip_prefix("Digit")).unwrap_or(code).to_lowercase();
    CanvasKeyEvent { key: k, code: code.to_owned(), ..Default::default() }
}

const IDLE: CanvasKeyContext = CanvasKeyContext { editable: false };

/// ts: single letters switch tools and Shift digits fit or reset the zoom
#[test]
fn single_letters_switch_tools_and_shift_digits_fit_or_reset_the_zoom() {
    assert_eq!(resolve_canvas_key(&key("KeyV"), IDLE), Some(CanvasCommand::Tool(CanvasTool::Select)));
    assert_eq!(resolve_canvas_key(&key("KeyH"), IDLE), Some(CanvasCommand::Tool(CanvasTool::Hand)));
    assert_eq!(
        resolve_canvas_key(&CanvasKeyEvent { shift_key: true, key: "!".into(), ..key("Digit1") }, IDLE),
        Some(CanvasCommand::FitView)
    );
    assert_eq!(
        resolve_canvas_key(&CanvasKeyEvent { shift_key: true, key: ")".into(), ..key("Digit0") }, IDLE),
        Some(CanvasCommand::ZoomReset)
    );
    assert_eq!(resolve_canvas_key(&key("KeyM"), IDLE), Some(CanvasCommand::ToggleMinimap));
}

/// ts: plus and minus zoom, including the shifted plus and held repeats
#[test]
fn plus_and_minus_zoom_including_the_shifted_plus_and_held_repeats() {
    assert_eq!(
        resolve_canvas_key(&CanvasKeyEvent { key: "=".into(), ..key("Equal") }, IDLE),
        Some(CanvasCommand::ZoomIn)
    );
    assert_eq!(
        resolve_canvas_key(&CanvasKeyEvent { key: "+".into(), shift_key: true, ..key("Equal") }, IDLE),
        Some(CanvasCommand::ZoomIn)
    );
    assert_eq!(
        resolve_canvas_key(&CanvasKeyEvent { key: "-".into(), repeat: true, ..key("Minus") }, IDLE),
        Some(CanvasCommand::ZoomOut)
    );
}

/// ts: text entry, modifiers, IME and repeated tool keys never trigger canvas commands
#[test]
fn text_entry_modifiers_ime_and_repeated_tool_keys_never_trigger_canvas_commands() {
    assert_eq!(resolve_canvas_key(&key("KeyV"), CanvasKeyContext { editable: true }), None);
    assert_eq!(resolve_canvas_key(&CanvasKeyEvent { meta_key: true, ..key("KeyV") }, IDLE), None);
    assert_eq!(resolve_canvas_key(&CanvasKeyEvent { ctrl_key: true, ..key("KeyV") }, IDLE), None);
    assert_eq!(resolve_canvas_key(&CanvasKeyEvent { key: "=".into(), meta_key: true, ..key("Equal") }, IDLE), None);
    assert_eq!(resolve_canvas_key(&CanvasKeyEvent { alt_key: true, ..key("KeyH") }, IDLE), None);
    assert_eq!(resolve_canvas_key(&CanvasKeyEvent { is_composing: true, ..key("KeyH") }, IDLE), None);
    assert_eq!(resolve_canvas_key(&CanvasKeyEvent { repeat: true, ..key("KeyH") }, IDLE), None);
    assert_eq!(resolve_canvas_key(&CanvasKeyEvent { shift_key: true, ..key("KeyV") }, IDLE), None);
    assert_eq!(resolve_canvas_key(&key("KeyQ"), IDLE), None);
}

/// ts: no app command binding resolves to a canvas command on macOS or Linux
#[test]
fn no_app_command_binding_resolves_to_a_canvas_command_on_macos_or_linux() {
    fn code_for(base: &str) -> (String, String) {
        if base.len() == 1 && base.bytes().all(|b| b.is_ascii_uppercase()) {
            return (base.to_ascii_lowercase(), format!("Key{base}"));
        }
        if base.len() == 1 && base.bytes().all(|b| b.is_ascii_digit()) {
            return (base.to_owned(), format!("Digit{base}"));
        }
        let code = match base {
            "=" => "Equal",
            "-" => "Minus",
            "[" => "BracketLeft",
            "]" => "BracketRight",
            "," => "Comma",
            "Space" => "Space",
            other => other,
        };
        (base.to_owned(), code.to_owned())
    }

    fn event_for(accelerator: &str, platform: KeyboardPlatform) -> CanvasKeyEvent {
        let parts: Vec<&str> = accelerator.split('+').collect();
        let base_str = parts.last().copied().unwrap_or("");
        let (k, code) = code_for(base_str);
        let mods: HashSet<&str> = parts[..parts.len().saturating_sub(1)].iter().copied().collect();
        let primary = mods.contains("Command");
        let secondary = mods.contains("Control");
        CanvasKeyEvent {
            key: k,
            code,
            meta_key: if platform == KeyboardPlatform::Darwin { primary } else { secondary },
            ctrl_key: if platform == KeyboardPlatform::Darwin { secondary } else { primary },
            alt_key: mods.contains("Alt"),
            shift_key: mods.contains("Shift"),
            repeat: false,
            is_composing: false,
        }
    }

    let bindings: Vec<&str> = COMMANDS.iter().filter_map(|cmd| cmd.default_binding).collect();
    assert!(bindings.len() > 5);
    let extras = ["Command+V", "Command+=", "Command+0", "Command+-"];
    for platform in [KeyboardPlatform::Darwin, KeyboardPlatform::Linux] {
        for accelerator in bindings.iter().copied().chain(extras) {
            assert_eq!(
                resolve_canvas_key(&event_for(accelerator, platform), IDLE),
                None,
                "{accelerator} on {platform:?}"
            );
        }
    }
}

/// ts: tool shortcut labels match the keys that switch tools
#[test]
fn tool_shortcut_labels_match_the_keys_that_switch_tools() {
    for (tool, letter) in CANVAS_TOOL_SHORTCUTS {
        assert_eq!(resolve_canvas_key(&key(&format!("Key{letter}")), IDLE), Some(CanvasCommand::Tool(tool)));
    }
}

/// ts: zoom percentages round to whole numbers
#[test]
fn zoom_percentages_round_to_whole_numbers() {
    assert_eq!(format_zoom_percent(1.0), "100%");
    assert_eq!(format_zoom_percent(1.2), "120%");
    assert_eq!(format_zoom_percent(0.3333), "33%");
}

fn event_for_shortcut(shortcut: &str) -> CanvasKeyEvent {
    let mut parts: Vec<&str> = shortcut.split('+').collect();
    let base = parts.pop().unwrap_or("");
    let code = match base {
        "=" => "Equal".to_owned(),
        "-" => "Minus".to_owned(),
        _ if base.len() == 1 && base.bytes().all(|b| b.is_ascii_digit()) => format!("Digit{base}"),
        _ => format!("Key{}", base.to_ascii_uppercase()),
    };
    CanvasKeyEvent { key: base.to_owned(), code, shift_key: parts.contains(&"Shift"), ..Default::default() }
}

/// ts: every advertised command shortcut resolves to its own command
#[test]
fn every_advertised_command_shortcut_resolves_to_its_own_command() {
    let mut names: Vec<&str> = CANVAS_COMMAND_SHORTCUTS.iter().map(|(n, _)| *n).collect();
    names.sort_unstable();
    assert_eq!(names, vec!["fitView", "toggleMinimap", "zoomIn", "zoomOut", "zoomReset"]);
    for (name, shortcut) in CANVAS_COMMAND_SHORTCUTS {
        let expected = match name {
            "zoomIn" => CanvasCommand::ZoomIn,
            "zoomOut" => CanvasCommand::ZoomOut,
            "zoomReset" => CanvasCommand::ZoomReset,
            "fitView" => CanvasCommand::FitView,
            "toggleMinimap" => CanvasCommand::ToggleMinimap,
            other => panic!("unexpected shortcut {other}"),
        };
        assert_eq!(resolve_canvas_key(&event_for_shortcut(shortcut), IDLE), Some(expected), "{name} ({shortcut})");
    }
}
