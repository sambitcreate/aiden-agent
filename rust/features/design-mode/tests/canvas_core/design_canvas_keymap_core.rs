//! port-of: renderer/design/canvas-keymap-core.test.ts

use aiden_feature_design_mode::canvas_core::canvas_keymap::{CanvasKeyContext, CanvasKeyEvent, resolve_canvas_key};
use aiden_feature_design_mode::canvas_core::design_canvas_keymap::{
    DesignCanvasCommand, DesignDrawTool, DesignKeyContext, DesignKeyPlatform, resolve_design_canvas_key,
};
use pretty_assertions::assert_eq;

fn key(code: &str) -> CanvasKeyEvent {
    let k = code.strip_prefix("Key").or_else(|| code.strip_prefix("Digit")).unwrap_or(code).to_lowercase();
    CanvasKeyEvent { key: k, code: code.to_owned(), ..Default::default() }
}

const MAC: DesignKeyContext = DesignKeyContext { editable: false, platform: DesignKeyPlatform::Darwin };
const OTHER: DesignKeyContext = DesignKeyContext { editable: false, platform: DesignKeyPlatform::Other };

/// ts: Command chords undo, redo and duplicate on a Mac
#[test]
fn command_chords_undo_redo_and_duplicate_on_a_mac() {
    assert_eq!(
        resolve_design_canvas_key(&CanvasKeyEvent { meta_key: true, ..key("KeyZ") }, MAC),
        Some(DesignCanvasCommand::Undo)
    );
    assert_eq!(
        resolve_design_canvas_key(&CanvasKeyEvent { meta_key: true, shift_key: true, ..key("KeyZ") }, MAC),
        Some(DesignCanvasCommand::Redo)
    );
    assert_eq!(
        resolve_design_canvas_key(&CanvasKeyEvent { meta_key: true, ..key("KeyD") }, MAC),
        Some(DesignCanvasCommand::Duplicate)
    );
    assert_eq!(resolve_design_canvas_key(&CanvasKeyEvent { ctrl_key: true, ..key("KeyZ") }, MAC), None);
    assert_eq!(resolve_design_canvas_key(&CanvasKeyEvent { meta_key: true, alt_key: true, ..key("KeyZ") }, MAC), None);
}

/// ts: Control replaces Command elsewhere
#[test]
fn control_replaces_command_elsewhere() {
    assert_eq!(
        resolve_design_canvas_key(&CanvasKeyEvent { ctrl_key: true, ..key("KeyZ") }, OTHER),
        Some(DesignCanvasCommand::Undo)
    );
    assert_eq!(
        resolve_design_canvas_key(&CanvasKeyEvent { ctrl_key: true, shift_key: true, ..key("KeyZ") }, OTHER),
        Some(DesignCanvasCommand::Redo)
    );
    assert_eq!(
        resolve_design_canvas_key(&CanvasKeyEvent { ctrl_key: true, ..key("KeyD") }, OTHER),
        Some(DesignCanvasCommand::Duplicate)
    );
    assert_eq!(resolve_design_canvas_key(&CanvasKeyEvent { meta_key: true, ..key("KeyZ") }, OTHER), None);
}

/// ts: unmodified keys delete, fit the selection, escape and enter
#[test]
fn unmodified_keys_delete_fit_the_selection_escape_and_enter() {
    assert_eq!(
        resolve_design_canvas_key(&CanvasKeyEvent { key: "Backspace".into(), ..key("Backspace") }, MAC),
        Some(DesignCanvasCommand::Delete)
    );
    assert_eq!(
        resolve_design_canvas_key(&CanvasKeyEvent { key: "Delete".into(), ..key("Delete") }, OTHER),
        Some(DesignCanvasCommand::Delete)
    );
    assert_eq!(
        resolve_design_canvas_key(&CanvasKeyEvent { shift_key: true, key: "@".into(), ..key("Digit2") }, MAC),
        Some(DesignCanvasCommand::FitSelection)
    );
    assert_eq!(
        resolve_design_canvas_key(&CanvasKeyEvent { key: "Escape".into(), ..key("Escape") }, MAC),
        Some(DesignCanvasCommand::Escape)
    );
    assert_eq!(
        resolve_design_canvas_key(&CanvasKeyEvent { key: "Enter".into(), ..key("Enter") }, MAC),
        Some(DesignCanvasCommand::Enter)
    );
    assert_eq!(
        resolve_design_canvas_key(&CanvasKeyEvent { key: "Enter".into(), ..key("NumpadEnter") }, OTHER),
        Some(DesignCanvasCommand::Enter)
    );
    assert_eq!(
        resolve_design_canvas_key(&CanvasKeyEvent { key: "Enter".into(), shift_key: true, ..key("Enter") }, MAC),
        None
    );
    assert_eq!(
        resolve_design_canvas_key(&CanvasKeyEvent { key: "Enter".into(), repeat: true, ..key("Enter") }, MAC),
        None
    );
    assert_eq!(
        resolve_design_canvas_key(&CanvasKeyEvent { key: "Backspace".into(), meta_key: true, ..key("Backspace") }, MAC),
        None
    );
}

/// ts: F2 renames the selected frame and N adds a note, but not with a modifier or held down
#[test]
fn f2_renames_the_selected_frame_and_n_adds_a_note_but_not_with_a_modifier_or_held_down() {
    assert_eq!(
        resolve_design_canvas_key(&CanvasKeyEvent { key: "F2".into(), ..key("F2") }, MAC),
        Some(DesignCanvasCommand::Rename)
    );
    assert_eq!(resolve_design_canvas_key(&key("KeyN"), OTHER), Some(DesignCanvasCommand::AddNote));
    assert_eq!(
        resolve_design_canvas_key(&CanvasKeyEvent { shift_key: true, key: "N".into(), ..key("KeyN") }, MAC),
        None
    );
    assert_eq!(resolve_design_canvas_key(&CanvasKeyEvent { repeat: true, ..key("KeyN") }, MAC), None);
    assert_eq!(resolve_design_canvas_key(&CanvasKeyEvent { meta_key: true, ..key("KeyN") }, MAC), None);
    assert_eq!(
        resolve_design_canvas_key(
            &key("KeyN"),
            DesignKeyContext { editable: true, platform: DesignKeyPlatform::Darwin }
        ),
        None
    );
}

/// ts: I shows or hides the side panel, but not with a modifier or while typing
#[test]
fn i_shows_or_hides_the_side_panel_but_not_with_a_modifier_or_while_typing() {
    assert_eq!(resolve_design_canvas_key(&key("KeyI"), MAC), Some(DesignCanvasCommand::Panel));
    assert_eq!(resolve_design_canvas_key(&CanvasKeyEvent { meta_key: true, alt_key: true, ..key("KeyI") }, MAC), None);
    assert_eq!(
        resolve_design_canvas_key(&CanvasKeyEvent { shift_key: true, key: "I".into(), ..key("KeyI") }, OTHER),
        None
    );
    assert_eq!(
        resolve_design_canvas_key(
            &key("KeyI"),
            DesignKeyContext { editable: true, platform: DesignKeyPlatform::Darwin }
        ),
        None
    );
}

/// ts: C turns on the comment tool, but Command-C still copies
#[test]
fn c_turns_on_the_comment_tool_but_command_c_still_copies() {
    assert_eq!(resolve_design_canvas_key(&key("KeyC"), MAC), Some(DesignCanvasCommand::Comment));
    assert_eq!(resolve_design_canvas_key(&CanvasKeyEvent { meta_key: true, ..key("KeyC") }, MAC), None);
    assert_eq!(resolve_design_canvas_key(&CanvasKeyEvent { ctrl_key: true, ..key("KeyC") }, OTHER), None);
    assert_eq!(
        resolve_design_canvas_key(
            &key("KeyC"),
            DesignKeyContext { editable: true, platform: DesignKeyPlatform::Other }
        ),
        None
    );
}

/// ts: inside a text field every design key is left to the field, so Command-Z undoes typing
#[test]
fn inside_a_text_field_every_design_key_is_left_to_the_field_so_command_z_undoes_typing() {
    let editable = DesignKeyContext { editable: true, platform: DesignKeyPlatform::Darwin };
    for event in [
        CanvasKeyEvent { meta_key: true, ..key("KeyZ") },
        CanvasKeyEvent { meta_key: true, shift_key: true, ..key("KeyZ") },
        CanvasKeyEvent { meta_key: true, ..key("KeyD") },
        CanvasKeyEvent { key: "Backspace".into(), ..key("Backspace") },
        CanvasKeyEvent { key: "Delete".into(), ..key("Delete") },
        CanvasKeyEvent { shift_key: true, key: "@".into(), ..key("Digit2") },
        CanvasKeyEvent { key: "Escape".into(), ..key("Escape") },
        key("KeyV"),
    ] {
        assert_eq!(resolve_design_canvas_key(&event, editable), None, "{}", event.code);
    }
}

/// ts: while composing text nothing resolves
#[test]
fn while_composing_text_nothing_resolves() {
    assert_eq!(
        resolve_design_canvas_key(&CanvasKeyEvent { meta_key: true, is_composing: true, ..key("KeyZ") }, MAC),
        None
    );
    assert_eq!(
        resolve_design_canvas_key(
            &CanvasKeyEvent { key: "Backspace".into(), is_composing: true, ..key("Backspace") },
            MAC
        ),
        None
    );
}

/// ts: the shared canvas keys still resolve as they do on every canvas
#[test]
fn the_shared_canvas_keys_still_resolve_as_they_do_on_every_canvas() {
    let shared = [
        key("KeyV"),
        key("KeyH"),
        CanvasKeyEvent { key: "=".into(), ..key("Equal") },
        CanvasKeyEvent { key: "-".into(), ..key("Minus") },
        CanvasKeyEvent { shift_key: true, key: ")".into(), ..key("Digit0") },
        CanvasKeyEvent { shift_key: true, key: "!".into(), ..key("Digit1") },
        key("KeyM"),
    ];
    for event in shared {
        let expected = resolve_canvas_key(&event, CanvasKeyContext { editable: false });
        assert!(expected.is_some(), "{}", event.code);
        assert_eq!(resolve_design_canvas_key(&event, MAC), expected.map(DesignCanvasCommand::Canvas), "{}", event.code);
    }
}

/// ts: letters choose the drawing tools, with Shift for the arrow and the pen
#[test]
fn letters_choose_the_drawing_tools_with_shift_for_the_arrow_and_the_pen() {
    let cases = [
        ("KeyT", false, DesignDrawTool::Text),
        ("KeyF", false, DesignDrawTool::Frame),
        ("KeyR", false, DesignDrawTool::Rect),
        ("KeyO", false, DesignDrawTool::Oval),
        ("KeyL", false, DesignDrawTool::Line),
        ("KeyL", true, DesignDrawTool::Arrow),
        ("KeyP", false, DesignDrawTool::Pencil),
        ("KeyP", true, DesignDrawTool::Pen),
    ];
    for (code, shift_key, expected) in cases {
        let ev = CanvasKeyEvent { shift_key, ..key(code) };
        assert_eq!(resolve_design_canvas_key(&ev, MAC), Some(DesignCanvasCommand::Draw(expected)), "{code}");
    }
    assert_eq!(resolve_design_canvas_key(&key("KeyR"), DesignKeyContext { editable: true, ..MAC }), None);
    assert_eq!(resolve_design_canvas_key(&CanvasKeyEvent { repeat: true, ..key("KeyR") }, MAC), None);
    assert_eq!(resolve_design_canvas_key(&CanvasKeyEvent { meta_key: true, ..key("KeyR") }, MAC), None);
    assert_eq!(
        resolve_design_canvas_key(&CanvasKeyEvent { shift_key: true, ..key("KeyT") }, MAC),
        Some(DesignCanvasCommand::Tidy)
    );
}

/// ts: 4a: X is inspect; ⇧X, ⌘X, ⌥X and repeats aren't
#[test]
fn x_is_inspect_modifiers_and_repeats_arent() {
    assert_eq!(resolve_design_canvas_key(&key("KeyX"), MAC), Some(DesignCanvasCommand::Inspect));
    assert_eq!(resolve_design_canvas_key(&key("KeyX"), OTHER), Some(DesignCanvasCommand::Inspect));
    assert_ne!(
        resolve_design_canvas_key(&CanvasKeyEvent { shift_key: true, ..key("KeyX") }, MAC),
        Some(DesignCanvasCommand::Inspect)
    );
    assert_eq!(resolve_design_canvas_key(&CanvasKeyEvent { meta_key: true, ..key("KeyX") }, MAC), None);
    assert_eq!(resolve_design_canvas_key(&CanvasKeyEvent { ctrl_key: true, ..key("KeyX") }, OTHER), None);
    assert_ne!(
        resolve_design_canvas_key(&CanvasKeyEvent { alt_key: true, ..key("KeyX") }, MAC),
        Some(DesignCanvasCommand::Inspect)
    );
    assert_ne!(
        resolve_design_canvas_key(&CanvasKeyEvent { repeat: true, ..key("KeyX") }, MAC),
        Some(DesignCanvasCommand::Inspect)
    );
    assert_eq!(
        resolve_design_canvas_key(
            &key("KeyX"),
            DesignKeyContext { editable: true, platform: DesignKeyPlatform::Darwin }
        ),
        None
    );
}

/// ts: 4c: Shift+T resolves to tidy; T stays the Text tool; Shift+T with ⌘, Ctrl or Alt, or repeated, resolves nothing
#[test]
fn shift_t_resolves_to_tidy_t_stays_the_text_tool() {
    for platform in [MAC, OTHER] {
        assert_eq!(
            resolve_design_canvas_key(&CanvasKeyEvent { shift_key: true, ..key("KeyT") }, platform),
            Some(DesignCanvasCommand::Tidy)
        );
        assert_eq!(
            resolve_design_canvas_key(&key("KeyT"), platform),
            Some(DesignCanvasCommand::Draw(DesignDrawTool::Text))
        );
        for extra in [
            CanvasKeyEvent { shift_key: true, meta_key: true, ..key("KeyT") },
            CanvasKeyEvent { shift_key: true, ctrl_key: true, ..key("KeyT") },
            CanvasKeyEvent { shift_key: true, alt_key: true, ..key("KeyT") },
            CanvasKeyEvent { shift_key: true, repeat: true, ..key("KeyT") },
        ] {
            assert_eq!(resolve_design_canvas_key(&extra, platform), None);
        }
    }
    assert_eq!(
        resolve_design_canvas_key(
            &CanvasKeyEvent { shift_key: true, ..key("KeyT") },
            DesignKeyContext { editable: true, ..MAC }
        ),
        None
    );
}

/// ts: 4c: ⇧⌘C and ⌥⇧⌘C copy as image on macOS, and Ctrl+Shift+C and Ctrl+Alt+Shift+C off it; ⌘C alone and repeats don't
#[test]
fn shift_cmd_c_and_opt_shift_cmd_c_copy_as_image() {
    assert_eq!(
        resolve_design_canvas_key(&CanvasKeyEvent { meta_key: true, shift_key: true, ..key("KeyC") }, MAC),
        Some(DesignCanvasCommand::CopyImage)
    );
    assert_eq!(
        resolve_design_canvas_key(
            &CanvasKeyEvent { meta_key: true, alt_key: true, shift_key: true, ..key("KeyC") },
            MAC
        ),
        Some(DesignCanvasCommand::CopyImage)
    );
    assert_eq!(
        resolve_design_canvas_key(&CanvasKeyEvent { ctrl_key: true, shift_key: true, ..key("KeyC") }, OTHER),
        Some(DesignCanvasCommand::CopyImage)
    );
    assert_eq!(
        resolve_design_canvas_key(
            &CanvasKeyEvent { ctrl_key: true, alt_key: true, shift_key: true, ..key("KeyC") },
            OTHER
        ),
        Some(DesignCanvasCommand::CopyImage)
    );
    assert_eq!(resolve_design_canvas_key(&CanvasKeyEvent { meta_key: true, ..key("KeyC") }, MAC), None);
    assert_eq!(
        resolve_design_canvas_key(&CanvasKeyEvent { ctrl_key: true, shift_key: true, ..key("KeyC") }, MAC),
        None
    );
    assert_eq!(
        resolve_design_canvas_key(
            &CanvasKeyEvent { meta_key: true, shift_key: true, repeat: true, ..key("KeyC") },
            MAC
        ),
        None
    );
    assert_eq!(
        resolve_design_canvas_key(
            &CanvasKeyEvent { meta_key: true, shift_key: true, ..key("KeyC") },
            DesignKeyContext { editable: true, ..MAC }
        ),
        None
    );
}
