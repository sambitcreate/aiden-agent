//! port-of: renderer/components/interface-polish.test.tsx

use aiden_feature_transcript::TranscriptHost;
use aiden_rune_test::Harness;
use aiden_theme::Scheme;
use aiden_theme::generated::MOTION;
use aiden_ui::components::button::Button;
use aiden_ui::components::text::{BadgeColor, badge, badge_colors, badge_icon};
use aiden_ui::pal::Tone;
use aiden_ui::{Pal, Type};
use serde_json::json;

use crate::support::{host, mount};

/// ts: tinted error text renders one explicit foreground utility
#[test]
fn tinted_error_text_renders_one_explicit_foreground() {
    // The transcript's tinted error text is the failure title: it takes the red status ink, and
    // only that ink (never a second, raw red).
    for dark in [false, true] {
        let mut fake = host(json!([]));
        fake.dark = dark;
        fake.snapshot.error = Some("The model server closed the connection.".into());
        let red = fake.markdown_theme().pal.status(Tone::Red).ink;
        let h = mount(fake);
        let title = h
            .elements()
            .into_iter()
            .find(|e| e.text.as_deref() == Some("Generation failed"))
            .expect("the failure title");
        assert_eq!(title.text_color, Some(red), "dark: {dark}");
        let reason = h
            .elements()
            .into_iter()
            .find(|e| e.text.as_deref() == Some("The model server closed the connection."))
            .unwrap();
        assert_ne!(reason.text_color, Some(red), "the reason stays in secondary ink");
    }
}

/// ts: badge glyphs express caller meaning independently of tone
#[test]
fn badge_glyphs_express_caller_meaning_independently_of_tone() {
    let p = Pal::fallback(Scheme::Light);
    let t = Type::at(14.0, 12.0);

    // Without an explicit icon, a green badge renders no icon glyph and uses the green status surface.
    let h_plain = Harness::mount(
        (),
        |_, _| {
            let p = Pal::fallback(Scheme::Light);
            let t = Type::at(14.0, 12.0);
            badge("Tools", BadgeColor::Green, false, &p, &t)
        },
        (240.0, 60.0),
        false,
    );
    let (green_surface, _) = badge_colors(BadgeColor::Green, &p);
    assert!(h_plain.elements().iter().any(|e| e.fill == green_surface), "uses status-green surface");
    assert!(h_plain.elements().iter().any(|e| e.text.as_deref() == Some("Tools")));
    // Only the pill container and text element exist (no icon child).
    assert_eq!(h_plain.elements().len(), 2, "plain badge draws no icon");

    // With a caller-supplied icon, the icon is rendered and hidden from assistive tech (`a11y_hidden`).
    let h_icon = Harness::mount(
        (),
        |_, _| {
            let p = Pal::fallback(Scheme::Light);
            let t = Type::at(14.0, 12.0);
            badge_icon("Preparing", Some(&aiden_icons::lucide::LOADER_CIRCLE), BadgeColor::Blue, false, &p, &t)
        },
        (240.0, 60.0),
        false,
    );
    assert!(h_icon.elements().len() > h_plain.elements().len(), "icon badge includes the caller glyph");
    assert!(h_icon.elements().iter().any(|e| e.text.as_deref() == Some("Preparing")));
    // `aria-hidden="true"`: the glyph is drawn but the accessibility tree never exposes it, so
    // the badge reads as its label alone.
    fn roles(v: &serde_json::Value, out: &mut Vec<String>) {
        if let Some(role) = v.get("role").and_then(serde_json::Value::as_str) {
            out.push(role.to_owned());
        }
        for c in v.get("children").and_then(serde_json::Value::as_array).into_iter().flatten() {
            roles(c, out);
        }
    }
    let drawn_icon = h_icon.elements().into_iter().any(|e| e.role == "icon" || e.role == "image");
    assert!(drawn_icon, "the caller glyph is drawn");
    let mut exposed = Vec::new();
    roles(&h_icon.a11y(), &mut exposed);
    assert!(
        !exposed.iter().any(|r| r == "icon" || r == "image" || r == "img"),
        "the glyph is hidden from assistive tech: {exposed:?}"
    );
    let mut plain = Vec::new();
    roles(&h_plain.a11y(), &mut plain);
    assert_eq!(exposed, plain, "the icon badge exposes exactly what the plain badge does");
    let _ = t;
}

/// ts: routine buttons stay static and optional press feedback honors reduced motion
#[test]
fn routine_buttons_stay_static_and_optional_press_feedback_honors_reduced_motion() {
    let routine: Button<()> = Button::new("copy", "Copy");
    assert_eq!(routine.effective_press_scale(), 1.0, "routine buttons stay static");

    let feedback: Button<()> = Button::new("continue", "Continue").press_feedback(false);
    assert!((feedback.effective_press_scale() - MOTION.popup_scale).abs() < 1e-6, "press feedback scales to 0.96");
    assert!((MOTION.popup_scale - 0.96).abs() < 1e-6);

    let reduced: Button<()> = Button::new("continue-reduced", "Continue").press_feedback(true);
    assert_eq!(reduced.effective_press_scale(), 1.0, "reduced motion suppresses press scale");
}
