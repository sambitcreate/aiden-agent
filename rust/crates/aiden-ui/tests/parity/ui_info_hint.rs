//! port-of: renderer/components/ui-info-hint.test.tsx

use aiden_ui::info_hint::{HintFocus, InfoHintState, OpenHint};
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

/// ts: a click opens the hint, describes the button once, and a second click closes it
#[test]
fn a_click_opens_the_hint_describes_the_button_and_a_second_click_closes_it() {
    let mut hint = InfoHintState::new();
    hint.click();
    assert!(hint.is_open());
    assert!(hint.is_pinned());
    hint.click();
    assert!(!hint.is_open());
}

/// ts: Enter and Space open the hint with expanded state and Escape closes it, leaving focus on the button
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

/// ts: hovering opens the hint after a short delay and leaving closes an unpinned hint after grace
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

/// ts: SurfaceCovered suppresses the hint portal and resets pinned state so it does not reappear stale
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

/// Two hints of one page and a button after them.
fn page() -> aiden_rune_test::Harness<OpenHint> {
    aiden_rune_test::Harness::mount(
        OpenHint::default(),
        |s: &OpenHint, _| {
            let p = aiden_ui::Pal::fallback(aiden_theme::Scheme::Light);
            let m = aiden_ui::Motion::new(true);
            let t = aiden_ui::Type::at(14.0, 13.0);
            let hint = |key: &'static str, body: &str| {
                aiden_ui::components::overlay::info_hint(key, (key, body), s, |s: &mut OpenHint| s, &m, &p, &t)
            };
            rune::row()
                .overlay_target(aiden_ui::components::overlay::INFO_HINTS)
                .gap(40.0)
                .padding(20.0)
                .child(hint("first", "First body"))
                .child(hint("second", "Second body"))
                .child(rune::text("Next").key("next").role("button").focusable(true).on_press(|_: &mut OpenHint| {}))
        },
        (600.0, 300.0),
        false,
    )
}

/// ts: moving the pointer from the trigger into the tooltip content keeps it open until leaving content
/// rust-only: through the rendered button, resting the pointer opens the hint after a delay and leaving closes it after a grace
#[test]
fn resting_the_pointer_opens_the_hint_after_a_delay_and_leaving_closes_it_after_a_grace() {
    let mut h = page();
    assert!(h.hover("first"));
    h.advance(200.0);
    assert!(h.by_key("first-tip").is_none(), "a passing pointer opens nothing");
    h.advance(100.0);
    assert!(h.by_key("first-tip").is_some());
    h.hover_at(590.0, 290.0);
    h.advance(250.0);
    assert!(h.by_key("first-tip").is_some(), "the grace lets the pointer come back");
    h.advance(100.0);
    assert!(h.by_key("first-tip").is_none());
}

/// rust-only: through the rendered button, a pinned hint ignores the pointer leaving
#[test]
fn a_clicked_hint_ignores_the_pointer_leaving_and_closes_on_the_next_press() {
    let mut h = page();
    assert!(h.click("first"));
    h.hover_at(590.0, 290.0);
    h.advance(1_000.0);
    assert!(h.by_key("first-tip").is_some());
    assert!(h.click("first"));
    assert!(h.by_key("first-tip").is_none());
    assert!(h.click("first"));
    assert!(h.click("next"));
    assert!(h.by_key("first-tip").is_none(), "a press elsewhere closes it");
}

/// rust-only: through the rendered button, keyboard focus opens the hint without moving focus, and moving on closes it
#[test]
fn reaching_a_hint_by_keyboard_opens_it_and_moving_on_closes_it() {
    let mut h = page();
    h.press("Tab");
    assert_eq!(h.focused().as_deref(), Some("first"));
    assert!(h.by_key("first-tip").is_some());
    h.press("Escape");
    assert!(h.by_key("first-tip").is_none());
    assert_eq!(h.focused().as_deref(), Some("first"));
    h.press("Tab");
    assert!(h.by_key("second-tip").is_some());
    h.press("Tab");
    assert_eq!(h.focused().as_deref(), Some("next"));
    assert!(h.by_key("second-tip").is_none());
}

const LONG: &str = "Safe controls permits reversible presentation changes. Enabling features still needs you.";

/// rust-only: a hint in a short settings row is as wide as main's popover, lies over the rows below it, and stays while the pointer is on its text
#[test]
fn an_open_hint_is_wide_enough_to_read_and_lies_over_the_rows_below() {
    let mut h = aiden_rune_test::Harness::mount(
        OpenHint::default(),
        |s: &OpenHint, _| {
            let p = aiden_ui::Pal::fallback(aiden_theme::Scheme::Light);
            let m = aiden_ui::Motion::new(true);
            let t = aiden_ui::Type::at(14.0, 13.0);
            let hint =
                aiden_ui::components::overlay::info_hint("row", ("rows", LONG), s, |s: &mut OpenHint| s, &m, &p, &t);
            let below = rune::el().key("below").role("button").focusable(true).w(400.0).h(120.0);
            rune::col()
                .overlay_target(aiden_ui::components::overlay::INFO_HINTS)
                .padding(20.0)
                .child(rune::col().w(400.0).h(30.0).child(rune::row().child(hint)))
                .child(below.on_press(|s: &mut OpenHint| s.press("below")))
        },
        (600.0, 300.0),
        false,
    );
    assert!(h.hover("row"));
    h.advance(300.0);
    let tip = h.by_key("row-tip").expect("the hint is open");
    let [x, y, width, height] = tip.info.rect;
    assert!((200.0..=256.0).contains(&width), "the text is {width} wide");
    assert!(height < 90.0, "the text is {height} high");
    // The pointer moves from the button onto the text and rests there.
    h.hover_at(x + width / 2.0, y + height / 2.0);
    h.advance(1_000.0);
    assert!(h.by_key("row-tip").is_some(), "reading the text keeps it open");
    h.click_at(x + width / 2.0, y + height - 4.0);
    assert!(!h.state().is_open("below"), "the row below is not pressed through the text");
    h.hover_at(590.0, 290.0);
    h.advance(400.0);
    assert!(h.by_key("row-tip").is_none());
}
