//! port-of: renderer/lib/input-modality.test.ts

use aiden_ui::modality::{InputModality, ModalityKey, ModalityTracker};

fn key(t: &mut ModalityTracker, key: &str) {
    t.key(ModalityKey { key, ..ModalityKey::default() });
}

/// ts: a click hides keyboard rings until a navigation key is pressed
#[test]
fn a_click_hides_keyboard_rings_until_a_navigation_key_is_pressed() {
    let mut t = ModalityTracker::install();
    assert_eq!(t.current(), None, "rings stay on until the first input");
    assert!(t.rings_visible());
    t.pointer_down();
    assert_eq!(t.current(), Some(InputModality::Pointer));
    assert!(!t.rings_visible());
    key(&mut t, "ArrowDown");
    assert_eq!(t.current(), Some(InputModality::Keyboard));
    t.pointer_down();
    // Shift+Tab: shift alone is not a chord.
    key(&mut t, "Tab");
    assert_eq!(t.current(), Some(InputModality::Keyboard), "Shift+Tab is navigation");
}

/// ts: modifier keys and shortcut chords keep the pointer modality
#[test]
fn modifier_keys_and_shortcut_chords_keep_the_pointer_modality() {
    let mut t = ModalityTracker::install();
    t.pointer_down();
    t.key(ModalityKey { key: "Meta", meta: true, ..ModalityKey::default() });
    t.key(ModalityKey { key: "Shift", ..ModalityKey::default() });
    t.key(ModalityKey { key: "k", meta: true, ..ModalityKey::default() });
    t.key(ModalityKey { key: "c", ctrl: true, ..ModalityKey::default() });
    assert_eq!(t.current(), Some(InputModality::Pointer));
    // The Rune key path agrees: a ⌘ chord implies nothing.
    let chord =
        rune::KeyEvent { key: rune::Key::Text("k".into()), mods: rune::Mods { cmd: true, ..rune::Mods::default() } };
    assert_eq!(aiden_ui::modality::modality_from_rune_key(&chord), None);
    let arrow = rune::KeyEvent { key: rune::Key::Down, mods: rune::Mods::default() };
    assert_eq!(aiden_ui::modality::modality_from_rune_key(&arrow), Some(InputModality::Keyboard));
}

/// ts: uninstalling stops tracking
#[test]
fn uninstalling_stops_tracking() {
    let mut t = ModalityTracker::install();
    t.pointer_down();
    t.uninstall();
    key(&mut t, "Tab");
    assert_eq!(t.current(), Some(InputModality::Pointer));
}

/// ts: moving the mouse over a menu hides rings, a still or outside pointer does not
#[test]
fn moving_the_mouse_over_a_menu_hides_rings_a_still_or_outside_pointer_does_not() {
    let mut t = ModalityTracker::install();
    key(&mut t, "ArrowDown");
    t.pointer_move(4.0, 0.0, false);
    assert_eq!(t.current(), Some(InputModality::Keyboard), "a moving mouse outside menus keeps keyboard rings");
    t.pointer_move(0.0, 0.0, true);
    assert_eq!(t.current(), Some(InputModality::Keyboard), "a layout shift under a still cursor is not navigation");
    t.pointer_move(4.0, 0.0, true);
    assert_eq!(t.current(), Some(InputModality::Pointer));
    key(&mut t, "ArrowDown");
    assert_eq!(t.current(), Some(InputModality::Keyboard));
}

/// The overlay primitives feed the tracker themselves, so every app surface that uses them
/// reaches the modality rule: a pointer over a menu row is pointer navigation, a nav key is
/// keyboard navigation, and Escape from a dialog restores the keyboard ring.
#[test]
fn the_overlay_primitives_drive_input_modality() {
    use aiden_ui::components::overlay::{DialogState, EscapeOutcome, MenuNav, MenuState};
    use aiden_ui::layers::{EscapeKey, LayerStack};
    use rune::Key;

    let mut layers = LayerStack::new();
    let mut menu = MenuState::new();
    menu.set_open(&mut layers, true, true);
    assert!(menu.rings_visible(), "rings stay on until an input");
    menu.hover(Some(0));
    assert!(!menu.rings_visible(), "a moving pointer over a row is pointer navigation");
    menu.key(&mut layers, &Key::Down, &[MenuNav::new("Rename", false)], 0.0);
    assert!(menu.rings_visible(), "a nav key is keyboard navigation");
    menu.hover(Some(1));
    assert!(!menu.rings_visible());

    let mut dialog = DialogState::new();
    dialog.open(&mut layers, Some("rename-chat"));
    dialog.modality.pointer_down();
    assert!(!dialog.rings_visible(), "a pointer dismissal draws no ring");
    assert_eq!(dialog.escape(&mut layers, EscapeKey::ESCAPE), EscapeOutcome::Closed);
    assert!(dialog.rings_visible(), "Escape restores the keyboard ring");
}
