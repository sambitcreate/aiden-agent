//! port-of: renderer/lib/device-mini-player-layout.test.ts

use aiden_devices::client::{
    MINI_PLAYER_MARGIN, MiniPlayerRect, clamp_and_snap_mini_player, default_mini_player_aspect,
    initial_mini_player_rect, mini_player_keyboard_step, parse_stored_mini_player_rect, resize_mini_player_aspect,
};
use aiden_devices::shared::DeviceKind;

/// ts: a fresh player sits in the top-right of the chat at the screen's shape
#[test]
fn fresh_player_sits_top_right() {
    let r = initial_mini_player_rect(1000.0, 800.0, 0.5);
    assert!((r.y - MINI_PLAYER_MARGIN).abs() < 1e-6);
    assert!((r.x + r.width + MINI_PLAYER_MARGIN - 1000.0).abs() < 1e-6);
    assert!((r.width / r.height - 0.5).abs() < 1e-6);
    assert!(r.width > 0.0 && r.height > 0.0);
}

/// ts: before the first frame an iPad floats as an iPad and a phone as a phone
#[test]
fn ipad_and_phone_default_aspects_differ() {
    assert!(default_mini_player_aspect(DeviceKind::Ipad) > default_mini_player_aspect(DeviceKind::Iphone));
    assert!(default_mini_player_aspect(DeviceKind::Iphone) > 0.4);
    assert!(default_mini_player_aspect(DeviceKind::Ipad) < 1.0);
}

/// ts: dragging clamps to the chat area, and a release near an edge snaps to the corner
#[test]
fn dragging_clamps_and_snaps_to_corner() {
    let r = MiniPlayerRect { x: -50.0, y: 20.0, width: 200.0, height: 400.0 };
    let snapped = clamp_and_snap_mini_player(r, 1000.0, 800.0, true);
    assert_eq!(snapped.x, MINI_PLAYER_MARGIN);
    assert_eq!(snapped.y, MINI_PLAYER_MARGIN);
    let br = MiniPlayerRect { x: 950.0, y: 700.0, width: 200.0, height: 400.0 };
    let snapped_br = clamp_and_snap_mini_player(br, 1000.0, 800.0, true);
    assert!((snapped_br.x + snapped_br.width + MINI_PLAYER_MARGIN - 1000.0).abs() < 1e-6);
    assert!((snapped_br.y + snapped_br.height + MINI_PLAYER_MARGIN - 800.0).abs() < 1e-6);
}

/// ts: resizing keeps the screen's aspect ratio, anchors the opposite corner, and stops at the chat
#[test]
fn resizing_keeps_aspect_and_anchors_opposite_corner() {
    let r = initial_mini_player_rect(1000.0, 800.0, 0.5);
    let right_before = r.x + r.width;
    let resized = resize_mini_player_aspect(r, 40.0, 0.5, 1000.0, 800.0);
    assert!(((resized.width / resized.height) - 0.5).abs() < 1e-6);
    assert!(((resized.x + resized.width) - right_before).abs() < 1e-6);
    assert!(resized.width > r.width);
    let clamped = resize_mini_player_aspect(r, 5000.0, 0.5, 1000.0, 800.0);
    assert!(clamped.x >= MINI_PLAYER_MARGIN - 1e-6);
    assert!(clamped.y + clamped.height <= 800.0);
}

/// ts: a stored size and position are re-fitted to a smaller window without being lost
#[test]
fn stored_rect_refitted_to_smaller_window() {
    let r = MiniPlayerRect { x: 800.0, y: 500.0, width: 200.0, height: 400.0 };
    let refit = clamp_and_snap_mini_player(r, 600.0, 600.0, false);
    assert!(refit.x >= MINI_PLAYER_MARGIN);
    assert!(refit.y >= MINI_PLAYER_MARGIN);
    assert!(refit.x + refit.width <= 600.0);
    assert!(refit.y + refit.height <= 600.0);
}

/// ts: keyboard: arrows move, Shift moves further, plus and minus resize, other keys pass through
#[test]
fn keyboard_moves_and_resizes() {
    let r = MiniPlayerRect { x: 200.0, y: 200.0, width: 200.0, height: 400.0 };
    let m1 = mini_player_keyboard_step(r, "ArrowLeft", false, 0.5, 1000.0, 800.0).unwrap();
    let m2 = mini_player_keyboard_step(r, "ArrowLeft", true, 0.5, 1000.0, 800.0).unwrap();
    assert!(m1.x < r.x);
    assert!(m2.x < m1.x);
    let right = mini_player_keyboard_step(r, "ArrowRight", false, 0.5, 1000.0, 800.0).unwrap();
    assert!(right.x > r.x);
    let up = mini_player_keyboard_step(r, "ArrowUp", false, 0.5, 1000.0, 800.0).unwrap();
    assert!(up.y < r.y);
    let down = mini_player_keyboard_step(r, "ArrowDown", false, 0.5, 1000.0, 800.0).unwrap();
    assert!(down.y > r.y);
    let bigger = mini_player_keyboard_step(r, "+", false, 0.5, 1000.0, 800.0).unwrap();
    assert!(bigger.width > r.width);
    let smaller = mini_player_keyboard_step(r, "-", false, 0.5, 1000.0, 800.0).unwrap();
    assert!(smaller.width < r.width);
    assert!(mini_player_keyboard_step(r, "a", false, 0.5, 1000.0, 800.0).is_none());
}

/// ts: size and position persist for the window and reject damaged values
#[test]
fn stored_rect_rejects_damaged_values() {
    let r = MiniPlayerRect { x: 100.0, y: 20.0, width: 220.0, height: 440.0 };
    let json = serde_json::to_string(&r).unwrap();
    assert_eq!(parse_stored_mini_player_rect(&json), Some(r));
    assert!(parse_stored_mini_player_rect("not json").is_none());
    assert!(parse_stored_mini_player_rect(r#"{"x":0,"y":0,"width":10,"height":10}"#).is_none());
    assert!(parse_stored_mini_player_rect(r#"{"x":null,"y":0,"width":220,"height":440}"#).is_none());
}
