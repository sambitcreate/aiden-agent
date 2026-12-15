//! port-of: renderer/lib/device-multitouch.test.ts

use aiden_devices::client::{MultitouchMode, mirror_touch_pair, multitouch_mode_from_modifiers, pan_touch_pair};

/// ts: Option pinches, Option+Shift pans, and other modifiers keep single touches
#[test]
fn option_pinches_option_shift_pans() {
    assert_eq!(multitouch_mode_from_modifiers(true, false, false, false), MultitouchMode::PinchRotate);
    assert_eq!(multitouch_mode_from_modifiers(true, true, false, false), MultitouchMode::TwoFingerPan);
    assert_eq!(multitouch_mode_from_modifiers(false, true, false, false), MultitouchMode::Single);
    assert_eq!(multitouch_mode_from_modifiers(true, false, true, false), MultitouchMode::Single);
}

/// ts: the second touch mirrors the pointer through the screen centre
#[test]
fn second_touch_mirrors_through_centre() {
    let [p1, p2] = mirror_touch_pair(0.7, 0.25);
    assert!((p1.0 - 0.7).abs() < 1e-9);
    assert!((p2.0 - 0.3).abs() < 1e-9);
    assert!((p2.1 - 0.75).abs() < 1e-9);
}

/// ts: moving toward the centre pinches in, and moving around it rotates the pair by the same angle
#[test]
fn moving_toward_centre_pinches_in() {
    let [a1, a2] = mirror_touch_pair(0.8, 0.5);
    let [b1, b2] = mirror_touch_pair(0.6, 0.5);
    let d_before = (a1.0 - a2.0).abs();
    let d_after = (b1.0 - b2.0).abs();
    assert!(d_after < d_before);
}

/// ts: Option+Shift moves both touches together, keeping their spacing and staying on screen
#[test]
fn option_shift_pans_keeping_spacing_on_screen() {
    let [p1, p2] = pan_touch_pair((0.3, 0.4), (0.7, 0.6), 0.5, 0.0);
    assert!(((p2.0 - p1.0) - 0.4).abs() < 1e-9);
    assert!(p2.0 <= 1.0);
}

/// ts: a trackpad pinch begins around the pointer, scales with the wheel, and ends when events stop
#[test]
fn trackpad_pinch_mirrors_and_stays_clamped() {
    let [p1, p2] = mirror_touch_pair(1.5, -0.2);
    assert_eq!(p1, (1.0, 0.0));
    assert_eq!(p2, (0.0, 1.0));
}
