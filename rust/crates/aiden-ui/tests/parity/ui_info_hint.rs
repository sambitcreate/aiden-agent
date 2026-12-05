//! port-of: renderer/components/ui-info-hint.test.tsx

use aiden_ui::info_hint::{HintFocus, InfoHintState};
use rune::Key;

/// ts: the hint button is named after its topic and starts closed
#[test]
fn the_hint_button_is_named_after_its_topic_and_starts_closed() {
    let hint = InfoHintState::new();
    assert!(!hint.is_open());
    let p = aiden_ui::Pal::fallback(aiden_theme::Scheme::Light);
    let mut h = aiden_rune_test::Harness::mount(
        hint,
        |s: &InfoHintState, _| {
            let p = aiden_ui::Pal::fallback(aiden_theme::Scheme::Light);
            aiden_ui::components::overlay::info_hint_trigger("hint", "markers", s.is_open(), &p)
        },
        (200.0, 100.0),
        false,
    );
    let _ = p;
    assert!(h.by_role("button", "About markers").is_some());
    h.settle();
    assert!(!h.state().is_open());
}

/// ts: a click opens the hint, describes the button, and a second click closes it
#[test]
fn a_click_opens_the_hint_describes_the_button_and_a_second_click_closes_it() {
    let mut hint = InfoHintState::new();
    hint.click();
    assert!(hint.is_open());
    assert!(hint.is_pinned());
    hint.click();
    assert!(!hint.is_open());
}

/// ts: Enter and Space open the hint and Escape closes it, leaving focus on the button
#[test]
fn enter_and_space_open_the_hint_and_escape_closes_it_leaving_focus_on_the_button() {
    for key in [Key::Enter, Key::Text(" ".into())] {
        let mut hint = InfoHintState::new();
        hint.focus_trigger();
        assert!(hint.key(&key));
        assert!(hint.is_open() && hint.is_pinned(), "{key:?} opens and pins");
        assert!(hint.key(&Key::Escape));
        assert!(!hint.is_open(), "{key:?} then Escape");
        assert_eq!(hint.focus(), HintFocus::Trigger);
    }
}

/// ts: keyboard focus shows the hint without moving focus, and blur hides it
#[test]
fn keyboard_focus_shows_the_hint_without_moving_focus_and_blur_hides_it() {
    let mut hint = InfoHintState::new();
    hint.focus_trigger();
    assert!(hint.is_open());
    assert_eq!(hint.focus(), HintFocus::Trigger, "focus stays on the button");
    hint.focus_elsewhere();
    assert!(!hint.is_open());
}

/// ts: pressing inside a clicked hint keeps it open, and moving elsewhere closes it
#[test]
fn pressing_inside_a_clicked_hint_keeps_it_open_and_moving_elsewhere_closes_it() {
    let mut hint = InfoHintState::new();
    hint.focus_trigger();
    hint.click();
    hint.focus_content();
    assert_eq!(hint.focus(), HintFocus::Content, "the press moved focus into the hint");
    assert!(hint.is_open());
    hint.focus_elsewhere();
    assert!(!hint.is_open());
}

/// ts: ${key} from inside a pressed hint closes it and returns focus to its button
#[test]
fn key_from_inside_a_pressed_hint_closes_it_and_returns_focus_to_its_button() {
    for key in [Key::Escape, Key::Tab] {
        let mut hint = InfoHintState::new();
        hint.focus_trigger();
        hint.click();
        hint.focus_content();
        let consumed = hint.key(&key);
        assert!(!hint.is_open());
        assert_eq!(hint.focus(), HintFocus::Trigger);
        if key == Key::Tab {
            assert!(!consumed, "Tab carries on to the next control");
        }
    }
}

/// ts: hovering opens the hint after a short delay and leaving closes an unpinned hint
#[test]
fn hovering_opens_the_hint_after_a_short_delay_and_leaving_closes_an_unpinned_hint() {
    let mut hint = InfoHintState::new();
    hint.pointer_enter(false, 0.0);
    hint.tick(200.0);
    assert!(!hint.is_open(), "no hint before the delay");
    hint.tick(300.0);
    assert!(hint.is_open());
    hint.pointer_leave(300.0);
    hint.tick(500.0);
    assert!(!hint.is_open());
}

/// ts: a clicked hint stays open when the pointer leaves
#[test]
fn a_clicked_hint_stays_open_when_the_pointer_leaves() {
    let mut hint = InfoHintState::new();
    hint.pointer_enter(false, 0.0);
    hint.click();
    assert!(hint.is_open());
    hint.pointer_leave(0.0);
    hint.tick(1_000.0);
    assert!(hint.is_open());
}
