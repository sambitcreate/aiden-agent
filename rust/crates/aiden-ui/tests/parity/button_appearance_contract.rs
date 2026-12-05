//! port-of: renderer/lib/button-appearance-contract.test.ts
//!
//! The TS file greps `ui.tsx` and `styles.css` for the button shape; here the rendered Rune
//! buttons and selection controls are measured instead.

use aiden_rune_test::Harness;
use aiden_theme::Scheme;
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{BUTTON_CORNER, BUTTON_RADIUS, Button};
use aiden_ui::components::controls::{self, Choice};
use aiden_ui::{Pal, Type};

fn kit() -> (Pal, Type) {
    (Pal::fallback(Scheme::Light), Type::at(14.0, 12.0))
}

/// ts: shared action buttons use the same squircle for labeled and icon-only actions
#[test]
fn shared_action_buttons_use_the_same_squircle_for_labeled_and_icon_only_actions() {
    let mut h = Harness::mount(
        (),
        |_: &(), _| {
            let (p, t) = kit();
            rune::col().items_start().gap(8.0).children([
                Button::<()>::new("labelled", "Save").press_feedback(false).on_press(|_: &mut (), _| {}).build(&p, &t),
                Button::<()>::new("icon", "Close").icon(&aiden_icons::lucide::X).icon_only().build(&p, &t),
            ])
        },
        (300.0, 200.0),
        false,
    );
    assert_eq!(BUTTON_RADIUS, 16.0, "--radius-button: 16px");
    let labelled = h.by_key("labelled").expect("labelled");
    let icon = h.by_key("icon").expect("icon-only");
    // Rune draws the 16 px CSS squircle as a smaller continuous corner (`SQUIRCLE_FIT`).
    assert_eq!(labelled.info.radius, BUTTON_CORNER);
    assert_eq!(icon.info.radius, BUTTON_CORNER, "one shape for both");
    assert!((icon.info.rect[2] - icon.info.rect[3]).abs() < 0.5, "icon-only is square (aspect-square px-0)");
    assert!(labelled.info.border_color.is_none(), "border-0");

    // Press feedback scales to 0.96 while held.
    let (x, y) = labelled.center();
    h.rt.pointer_move(x, y);
    h.rt.pointer_down(x, y);
    for _ in 0..90 {
        h.rt.frame(1.0 / 120.0);
    }
    let held = h.by_key("labelled").expect("labelled").info.scale;
    assert!((held - 0.96).abs() < 1e-3, "button-press-feedback scale 0.96, got {held}");
    h.rt.pointer_up(x, y);
}

/// ts: legacy actions and button links share the shape without clipping or changing selection controls
#[test]
fn legacy_actions_and_button_links_share_the_shape_without_clipping_or_changing_selection_controls() {
    let h = Harness::mount(
        false,
        |on: &bool, _| {
            let (p, t) = kit();
            rune::col().items_start().gap(8.0).children([
                Button::<bool>::new("link", "Open docs").as_link().build(&p, &t),
                controls::switch("switch", "Notifications", *on, |s: &mut bool| *s = !*s, &p),
                controls::checkbox("check", "Remember", *on, false, |s: &mut bool| *s = !*s, &p, &t),
                controls::segmented(
                    "seg",
                    "Mode",
                    &[Choice::new("a", "A"), Choice::new("b", "B")],
                    "a",
                    |_: &mut bool, _: &str| {},
                    &p,
                    &t,
                ),
            ])
        },
        (400.0, 300.0),
        false,
    );
    let link = h.by_role("link", "Open docs").expect("link");
    assert_eq!(link.info.radius, BUTTON_CORNER, "button links share the shape");
    assert!(!link.info.clips, "no overflow clipping");

    let switch = h.by_role("switch", "Notifications").expect("switch");
    assert!((switch.info.rect[2] - 40.0).abs() < 0.5 && (switch.info.rect[3] - 24.0).abs() < 0.5, "h-6 w-10");
    assert!(!switch.info.clips, "overflow-visible");
    assert_ne!(switch.info.radius, BUTTON_CORNER, "switches keep their pill");
    for (role, name) in [("checkbox", "Remember"), ("radio", "A")] {
        let control = h.by_role(role, name).expect(role);
        assert_ne!(control.info.radius, BUTTON_CORNER, "{role} keeps its own shape");
    }
    assert_eq!(RADII.button, BUTTON_RADIUS);
}

/// ts: control elevation uses depth without a faux hairline outline
#[test]
fn control_elevation_uses_depth_without_a_faux_hairline_outline() {
    for scheme in [Scheme::Light, Scheme::Dark] {
        let p = Pal::fallback(scheme);
        let steps = [p.elevation.control, p.elevation.control_hover, p.elevation.control_pressed];
        assert!(steps.iter().all(|s| !s.is_empty()));
        for layer in steps.iter().flat_map(|s| s.iter()) {
            let hairline = layer.x == 0.0 && layer.y == 0.0 && layer.blur == 0.0 && layer.spread == 0.5;
            assert!(!hairline, "no 0 0 0 0.5px ring in control elevation ({scheme:?})");
        }
    }
}
