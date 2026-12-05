//! port-of: renderer/lib/dialog-motion-contract.test.ts
//!
//! The TS file reads `styles.css` and `ui.tsx`; here the same rules are checked against the
//! rendered Rune dialog and the motion/elevation tokens it draws with.

use aiden_rune_test::Harness;
use aiden_theme::generated::{MOTION, Z};
use aiden_theme::{Rgba, Scheme, ShadowSpec};
use aiden_ui::Motion;
use aiden_ui::components::overlay::{self, DialogFrame, DialogLayer, DialogSize, DialogState};
use aiden_ui::pal::CLEAR;
use aiden_ui::{Pal, Type};

/// Whether the dialog is open, and whether Reduce Motion is on.
#[derive(Default)]
struct Shown {
    open: bool,
    reduced: bool,
}

fn view(s: &Shown, _: &mut rune::Cx<Shown>) -> rune::El {
    let (p, t) = (Pal::fallback(Scheme::Light), Type::at(14.0, 12.0));
    if !s.open {
        return rune::el();
    }
    overlay::dialog(
        DialogFrame {
            key: "dialog",
            title: "Rename chat",
            description: Some("Pick a short name."),
            size: DialogSize::Default,
            layer: DialogLayer::Modal,
            viewport: (800.0, 600.0),
        },
        &DialogState::new(),
        rune::text("body"),
        None,
        |_: &mut Shown, _tx: &mut rune::Tx| {},
        &Motion::new(s.reduced),
        &p,
        &t,
    )
}

fn open(reduced: bool) -> Harness<Shown> {
    let mut h = Harness::mount(Shown { open: false, reduced }, view, (800.0, 600.0), false);
    h.update(|s, tx| {
        s.open = true;
        tx.animated();
    });
    h
}

/// ts: dialogs fade and scale from the popup scale token without changing their position
#[test]
fn dialogs_fade_and_scale_from_the_popup_scale_token_without_changing_their_position() {
    let duration = 200.0;
    let (scale0, opacity0) = overlay::popup_entrance(0.0, duration, false);
    assert!((scale0 - MOTION.popup_scale).abs() < 1e-6, "starts at --motion-popup-scale");
    assert_eq!(opacity0, 0.0, "starts transparent");
    assert_eq!(overlay::popup_entrance(duration, duration, false), (1.0, 1.0), "ends at scale 1, opacity 1");

    // The mounted dialog plays that entrance: it starts small and faint, grows and fades in
    // monotonically, and lands at scale 1 and full opacity without moving its centre.
    let mut h = open(false);
    let pose = |h: &Harness<Shown>| {
        let n = h.by_key("dialog").expect("dialog");
        let [x, y, w, hh] = n.info.rect;
        (n.info.scale, n.info.opacity, (x + w / 2.0, y + hh / 2.0))
    };
    let (s0, o0, _) = pose(&h);
    assert!((MOTION.popup_scale - 1e-3..1.0).contains(&s0), "enters from the popup scale, got {s0}");
    assert!(o0 < 1.0, "enters transparent, got {o0}");
    let mut last = (s0, o0);
    for _ in 0..12 {
        h.advance(20.0);
        let (sc, op, (cx, cy)) = pose(&h);
        assert!(sc >= last.0 - 1e-4 && op >= last.1 - 1e-4, "monotonic entrance");
        assert!((cx - 400.0).abs() <= 0.5 && (cy - 300.0).abs() <= 0.5, "no translate: stays centred");
        last = (sc, op);
    }
    h.settle();
    let (sc, op, (cx, cy)) = pose(&h);
    assert!((sc - 1.0).abs() < 1e-4 && (op - 1.0).abs() < 1e-4, "ends at scale 1, opacity 1");
    assert!(((cx) - 400.0).abs() <= 0.5, "centred horizontally");
    assert!(((cy) - 300.0).abs() <= 0.5, "centred vertically");

    // Reduce Motion skips the entrance.
    assert_eq!(overlay::popup_entrance(0.0, duration, true), (1.0, 1.0), "reduced motion skips the entrance");
    let mut h = open(true);
    h.advance(1000.0 / 60.0);
    let n = h.by_key("dialog").expect("dialog");
    assert_eq!((n.info.scale, n.info.opacity), (1.0, 1.0), "reduced: whole on the next frame, no entrance");
}

fn mounted() -> Harness<Shown> {
    Harness::mount(Shown { open: true, reduced: false }, view, (800.0, 600.0), false)
}

/// ts: every application-modal overlay stays transparent and unblurred
#[test]
fn every_application_modal_overlay_stays_transparent_and_unblurred() {
    let h = mounted();
    // The overlay sits behind the modal content, so it is inert; read it from the raw list.
    let overlay = h.elements().into_iter().find(|e| e.key.as_deref() == Some("dialog-overlay")).expect("overlay");
    assert_eq!(overlay.fill, CLEAR, "bg-transparent");
    assert_eq!(overlay.backdrop_blur, 0.0, "no backdrop-blur");
    assert_eq!(DialogLayer::Modal.z(), 50);
    assert_eq!(DialogLayer::Onboarding.z(), 70);
    assert_eq!(DialogLayer::Modal.z(), Z.modal);
}

fn layer(y: f32, blur: f32, spread: f32, color: Rgba) -> ShadowSpec {
    ShadowSpec { x: 0.0, y, blur, spread, color, inset: false }
}

/// ts: strong modal elevation stays modal-only while floating tools use dialog elevation
#[test]
fn strong_modal_elevation_stays_modal_only_while_floating_tools_use_dialog_elevation() {
    let light = Pal::fallback(Scheme::Light);
    let dark = Pal::fallback(Scheme::Dark);
    assert_eq!(
        light.elevation.dialog,
        [layer(0.0, 0.0, 0.5, Rgba::new(0, 0, 0, 0.14)), layer(16.0, 32.0, -8.0, Rgba::new(0, 0, 0, 0.3))]
    );
    assert_eq!(
        dark.elevation.dialog,
        [layer(0.0, 0.0, 0.5, Rgba::new(255, 255, 255, 0.14)), layer(16.0, 32.0, -8.0, Rgba::new(0, 0, 0, 0.72))]
    );
    assert_eq!(
        light.elevation.modal,
        [layer(0.0, 0.0, 0.5, Rgba::new(0, 0, 0, 0.16)), layer(20.0, 44.0, -10.0, Rgba::new(0, 0, 0, 0.38))]
    );
    assert_eq!(
        dark.elevation.modal,
        [layer(0.0, 0.0, 0.5, Rgba::new(255, 255, 255, 0.16)), layer(22.0, 48.0, -10.0, Rgba::new(0, 0, 0, 0.78))]
    );
    // Application-modal dialogs draw the modal step; nothing else resolves to it.
    for p in [&light, &dark] {
        assert_eq!(DialogLayer::Modal.elevation(p), p.elevation.modal);
        assert_ne!(DialogLayer::Onboarding.elevation(p), p.elevation.modal);
        assert_ne!(p.elevation.dialog, p.elevation.modal, "floating tools keep the dialog step");
    }
}
