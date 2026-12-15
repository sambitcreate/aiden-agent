//! port-of: renderer/lib/device-multitouch.test.ts
//!
//! Port of `renderer/lib/device-multitouch.test.ts`.

use std::f64::consts::FRAC_PI_2;

use aiden_devices::client::{
    MultiTouchGesture, MultiTouchMode, MultiTouchPhase, TRACKPAD_PINCH_IDLE_MS, TRACKPAD_PINCH_START_RADIUS, TouchPair,
    TrackpadPinch, mirror_touch_pair, multi_touch_mode, pair_geometry, translate_pair,
};

use MultiTouchPhase::{Begin, End, Move};

type Sent = Vec<(MultiTouchPhase, TouchPair)>;

#[track_caller]
fn close(actual: f64, expected: f64) {
    assert!((actual - expected).abs() < 1e-9, "{actual} ≈ {expected}");
}

fn phases(sent: &Sent) -> Vec<MultiTouchPhase> {
    sent.iter().map(|(phase, _)| *phase).collect()
}

/// ts: Option pinches, Option+Shift pans, and other modifiers keep single touches
#[test]
fn option_pinches_option_shift_pans_and_other_modifiers_keep_single_touches() {
    assert_eq!(multi_touch_mode(true, false, false, false), Some(MultiTouchMode::Pinch));
    assert_eq!(multi_touch_mode(true, true, false, false), Some(MultiTouchMode::Pan));
    assert_eq!(multi_touch_mode(false, true, false, false), None);
    assert_eq!(multi_touch_mode(true, false, true, false), None);
}

/// ts: the second touch mirrors the pointer through the screen centre
#[test]
fn the_second_touch_mirrors_the_pointer_through_the_screen_centre() {
    let pair = mirror_touch_pair(0.3, 0.2);
    close(pair[1].0, 0.7);
    close(pair[1].1, 0.8);
    close(pair_geometry(pair).center.0, 0.5);
    close(pair_geometry(pair).center.1, 0.5);
    // Mirrors stay on the screen.
    assert_eq!(mirror_touch_pair(1.2, -0.1), [(1.0, 0.0), (0.0, 1.0)]);
}

/// ts: moving toward the centre pinches in, and moving around it rotates the pair by the same angle
#[test]
fn moving_toward_the_centre_pinches_and_moving_around_it_rotates() {
    let mut sent = Sent::new();
    let mut sink = |phase, pair| sent.push((phase, pair));
    let mut gesture = MultiTouchGesture::default();
    let start = pair_geometry(gesture.begin((0.8, 0.5), MultiTouchMode::Pinch, &mut sink));
    close(start.distance, 0.6);

    let pinched = pair_geometry(gesture.move_to((0.65, 0.5), &mut sink).unwrap());
    close(pinched.distance, 0.3);
    close(pinched.center.0, 0.5);

    // A quarter turn of the pointer around the centre turns the pair a quarter turn.
    let rotated = gesture.move_to((0.5, 0.8), &mut sink).unwrap();
    let raw = pair_geometry(rotated).angle - start.angle;
    close(raw.sin().atan2(raw.cos()), FRAC_PI_2);
    close(pair_geometry(rotated).distance, 0.6);

    gesture.end(&mut sink);
    assert!(!gesture.active());
    assert_eq!(gesture.move_to((0.1, 0.1), &mut sink), None);
    assert_eq!(phases(&sent), [Begin, Move, Move, End]);
    assert_eq!(sent[3].1, rotated, "end lifts both fingers where they were");
}

/// ts: Option+Shift moves both touches together, keeping their spacing and staying on screen
#[test]
fn option_shift_moves_both_touches_together() {
    let mut sink = |_, _| {};
    let mut gesture = MultiTouchGesture::default();
    let start = gesture.begin((0.4, 0.4), MultiTouchMode::Pan, &mut sink);
    let moved = gesture.move_to((0.5, 0.45), &mut sink).unwrap();
    close(moved[0].0 - start[0].0, 0.1);
    close(moved[1].0 - start[1].0, 0.1);
    close(moved[0].1 - start[0].1, 0.05);
    close(pair_geometry(moved).distance, pair_geometry(start).distance);
    // A drag past the edge stops when the outer touch reaches it.
    let clamped = translate_pair(start, (5.0, 0.0));
    close(clamped[0].0.max(clamped[1].0), 1.0);
    close(pair_geometry(clamped).distance, pair_geometry(start).distance);
}

/// ts: a trackpad pinch begins around the pointer, scales with the wheel, and ends when events stop
#[test]
fn a_trackpad_pinch_begins_around_the_pointer_scales_and_ends_when_events_stop() {
    let mut sent = Sent::new();
    let mut sink = |phase, pair| sent.push((phase, pair));
    let mut pinch = TrackpadPinch::default();
    let out = pair_geometry(pinch.wheel(-100.0, (0.5, 0.4), 0, &mut sink));
    assert!(out.distance > 2.0 * TRACKPAD_PINCH_START_RADIUS, "negative delta spreads the fingers");
    close(out.center.1, 0.4);
    let inward = pair_geometry(pinch.wheel(300.0, (0.9, 0.9), 100, &mut sink));
    assert!(inward.distance < out.distance, "positive delta pinches in");
    close(inward.center.0, 0.5);

    // Each event restarts the idle timer.
    assert!(!pinch.poll(TRACKPAD_PINCH_IDLE_MS, &mut sink));
    assert!(pinch.poll(100 + TRACKPAD_PINCH_IDLE_MS, &mut sink));
    assert!(!pinch.active());

    // Near an edge the pinch starts where both fingers fit.
    let edge = pinch.wheel(0.0, (0.01, 0.5), 1_000, &mut sink);
    assert!(edge[0].0 >= 0.0 && edge[1].0 <= 1.0);
    pinch.cancel(&mut sink);
    assert_eq!(phases(&sent), [Begin, Move, Move, End, Begin, Move, End]);
    close(pair_geometry(sent[0].1).distance, 2.0 * TRACKPAD_PINCH_START_RADIUS);
}
