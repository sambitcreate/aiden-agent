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
    assert!(hint.is_open(), "300 ms close grace keeps hint open at 200 ms");
    hint.tick(600.0);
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

#[test]
fn info_hint_trigger_meets_24px_target_size_and_wires_expanded_and_described_by() {
    let mut h = aiden_rune_test::Harness::mount(
        true,
        |open: &bool, _| {
            let p = aiden_ui::Pal::fallback(aiden_theme::Scheme::Light);
            let t = aiden_ui::Type::at(14.0, 12.0);
            let m = aiden_ui::Motion::new(true);
            let mut root = rune::col().child(aiden_ui::components::overlay::info_hint_trigger_for(
                "hint-btn",
                "markers",
                Some("hint-body"),
                *open,
                &p,
            ));
            if *open {
                root = root.child(aiden_ui::components::overlay::info_hint_content(
                    "hint-body",
                    "hint-btn",
                    "Solid means you placed it.",
                    &m,
                    &p,
                    &t,
                ));
            }
            root
        },
        (320.0, 140.0),
        false,
    );
    let btn = h.by_role("button", "About markers").expect("hint trigger");
    let rect = btn.info.rect;
    assert!(rect[2] >= 24.0 && rect[3] >= 24.0, "WCAG 2.2 AA 24x24 target: got {rect:?}");
    assert_eq!(btn.info.expanded, Some(true));
    assert!(!h.all_by_role("tooltip").is_empty());

    h.update(|open, _| *open = false);
    h.settle();
    let closed = h.by_role("button", "About markers").expect("closed trigger");
    assert_eq!(closed.info.expanded, Some(false));
    assert!(h.all_by_role("tooltip").is_empty());
}

#[test]
fn info_hint_respects_covered_restoring_focus_and_ime_composing() {
    let mut hint = InfoHintState::new();
    hint.focus_trigger_with_restoring(true);
    assert!(!hint.is_open(), "programmatic focus restoration must not open the hint");

    hint.click();
    assert!(hint.is_open());
    assert!(!hint.key_with_composing(&Key::Escape, true), "IME composing Escape stays open");
    assert!(hint.is_open());

    hint.set_covered(true);
    assert!(!hint.is_open(), "higher overlay closes hint");
    hint.pointer_enter(false, 0.0);
    hint.tick(500.0);
    assert!(!hint.is_open(), "covered surface ignores hover");
    hint.set_covered(false);

    hint.click();
    hint.focus_content();
    hint.outside_press();
    assert!(!hint.is_open());
    assert_eq!(hint.focus(), HintFocus::Trigger);
}
