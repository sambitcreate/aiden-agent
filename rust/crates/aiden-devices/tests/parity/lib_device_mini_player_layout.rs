//! port-of: renderer/lib/device-mini-player-layout.test.ts
//!
//! Port of `renderer/lib/device-mini-player-layout.test.ts`.

use std::sync::Arc;

use aiden_devices::client::{
    DEVICE_MINI_PLAYER_CHROME_HEIGHT, DEVICE_MINI_PLAYER_GAP as GAP, DeviceWorkspaceStore, MiniPlayerEdge,
    MiniPlayerFrame, MiniPlayerGeometry, MiniPlayerSize, device_mini_player_frame, device_mini_player_geometry,
    device_mini_player_source, keyboard_device_mini_player, move_device_mini_player, parse_device_mini_player_geometry,
    resize_device_mini_player, serialize_device_mini_player_geometry, snap_device_mini_player,
};
use aiden_devices::shared::DeviceKind;

use crate::lib_device_tabs::MemoryStorage;

const CHAT: MiniPlayerSize = MiniPlayerSize { width: 1200.0, height: 1000.0 };
const PHONE: MiniPlayerSize = MiniPlayerSize { width: 1206.0, height: 2622.0 };

fn at(width: f64, x: f64, y: f64) -> MiniPlayerGeometry {
    MiniPlayerGeometry { width: Some(width), position: Some((x, y)) }
}

#[track_caller]
fn inside(frame: MiniPlayerFrame, container: MiniPlayerSize) {
    assert!(frame.x >= GAP && frame.y >= GAP, "frame {frame:?} starts inside the gap");
    assert!(frame.x + frame.width <= container.width - GAP + 0.5, "right edge stays inside");
    assert!(frame.y + frame.height <= container.height - GAP + 0.5, "bottom edge stays inside");
}

#[track_caller]
fn same(actual: f64, expected: f64) {
    assert!((actual - expected).abs() < 1e-9, "{actual} = {expected}");
}

fn screen_aspect(frame: MiniPlayerFrame) -> f64 {
    frame.width / (frame.height - DEVICE_MINI_PLAYER_CHROME_HEIGHT)
}

/// ts: a fresh player sits in the top-right of the chat at the screen's shape
#[test]
fn a_fresh_player_sits_in_the_top_right_at_the_screens_shape() {
    assert_eq!(device_mini_player_source(DeviceKind::Iphone, Some((1206.0, 2622.0))), PHONE);
    let frame = device_mini_player_frame(PHONE, CHAT, MiniPlayerGeometry::default());
    inside(frame, CHAT);
    same(frame.y, GAP);
    same(frame.x + frame.width, CHAT.width - GAP);
    assert!((screen_aspect(frame) - 1206.0 / 2622.0).abs() < 0.02);
}

/// ts: before the first frame an iPad floats as an iPad and a phone as a phone
#[test]
fn before_the_first_frame_each_kind_floats_as_itself() {
    let ipad = device_mini_player_source(DeviceKind::Ipad, None);
    let phone = device_mini_player_source(DeviceKind::Iphone, None);
    assert!(ipad.width / ipad.height > phone.width / phone.height);
    // A rotated stream reports a landscape screen, so the player turns with it.
    let landscape = device_mini_player_source(DeviceKind::Iphone, Some((2622.0, 1206.0)));
    assert!(landscape.width > landscape.height);
}

/// ts: dragging clamps to the chat area, and a release near an edge snaps to the corner
#[test]
fn dragging_clamps_to_the_chat_and_a_release_near_an_edge_snaps() {
    let start = device_mini_player_frame(PHONE, CHAT, MiniPlayerGeometry::default());
    let dragged = move_device_mini_player(start, (-5_000.0, 5_000.0), PHONE, CHAT);
    let bottom = CHAT.height - dragged.height - GAP;
    inside(dragged, CHAT);
    same(dragged.x, GAP);
    same(dragged.y, bottom);

    // Released 30px from the left and 20px above the bottom corner: it lands in the corner.
    let snapped = snap_device_mini_player(MiniPlayerFrame { x: GAP + 30.0, y: bottom - 20.0, ..dragged }, CHAT);
    same(snapped.x, GAP);
    same(snapped.y, bottom);

    // Released mid-chat it stays exactly where it was dropped.
    let middle = MiniPlayerFrame { x: 300.0, y: 120.0, ..dragged };
    assert_eq!(snap_device_mini_player(middle, CHAT), middle);

    // Near only the top edge, it slides flush to that edge and keeps its column.
    let top = snap_device_mini_player(MiniPlayerFrame { x: 300.0, y: GAP + 10.0, ..dragged }, CHAT);
    same(top.x, 300.0);
    same(top.y, GAP);
}

/// ts: resizing keeps the screen's aspect ratio, anchors the opposite corner, and stops at the chat
#[test]
fn resizing_keeps_the_aspect_anchors_the_opposite_corner_and_stops_at_the_chat() {
    let start = device_mini_player_frame(PHONE, CHAT, at(240.0, 400.0, 40.0));
    let grown = resize_device_mini_player(start, MiniPlayerEdge::Southwest, (-60.0, 0.0), PHONE, CHAT);
    assert!(grown.width > start.width);
    same(grown.x + grown.width, start.x + start.width);
    same(grown.y, start.y);
    assert!((screen_aspect(grown) - screen_aspect(start)).abs() < 0.02);
    inside(resize_device_mini_player(start, MiniPlayerEdge::Southeast, (5_000.0, 5_000.0), PHONE, CHAT), CHAT);
}

/// ts: a stored size and position are re-fitted to a smaller window without being lost
#[test]
fn a_stored_choice_is_refitted_to_a_smaller_window_without_being_lost() {
    let geometry = at(320.0, 560.0, 300.0);
    let small = MiniPlayerSize { width: 420.0, height: 380.0 };
    let fitted = device_mini_player_frame(PHONE, small, geometry);
    inside(fitted, small);
    assert!(fitted.width < 320.0);
    // Back in the full chat area the original choice applies again.
    let full = MiniPlayerSize { width: 1400.0, height: 1400.0 };
    let restored = device_mini_player_frame(PHONE, full, geometry);
    same(restored.width, 320.0);
    assert_eq!(Some((restored.x, restored.y)), geometry.position);
}

/// ts: keyboard: arrows move, Shift moves further, plus and minus resize, other keys pass through
#[test]
fn keyboard_moves_and_resizes_and_other_keys_pass_through() {
    let frame = device_mini_player_frame(PHONE, CHAT, at(260.0, 300.0, 100.0));
    let key = |name: &str, shift| keyboard_device_mini_player(name, shift, frame, PHONE, CHAT);
    same(key("ArrowLeft", false).unwrap().x, frame.x - 16.0);
    same(key("ArrowDown", true).unwrap().y, frame.y + 48.0);
    assert!(key("+", false).unwrap().width > frame.width);
    assert!(key("-", false).unwrap().width < frame.width);
    assert_eq!(key("a", false), None);
    assert_eq!(key("Escape", false), None);
}

/// ts: size and position persist for the window and reject damaged values
#[test]
fn size_and_position_persist_and_reject_damaged_values() {
    let storage = Arc::new(MemoryStorage::default());
    let mut store = DeviceWorkspaceStore::new(Some(storage.clone()));
    assert_eq!(store.geometry(), MiniPlayerGeometry::default());
    let frame = device_mini_player_frame(PHONE, CHAT, at(250.4, 33.6, 20.2));
    store.set_geometry(device_mini_player_geometry(frame));
    assert_eq!(DeviceWorkspaceStore::new(Some(storage)).geometry(), at(250.0, 34.0, 20.0));

    assert_eq!(parse_device_mini_player_geometry(Some("{")), MiniPlayerGeometry::default());
    let damaged = r#"{"version":1,"width":-4,"position":{"x":"1","y":2}}"#;
    assert_eq!(parse_device_mini_player_geometry(Some(damaged)), MiniPlayerGeometry::default());
    let width_only = MiniPlayerGeometry { width: Some(300.0), position: None };
    let stored = serialize_device_mini_player_geometry(width_only);
    assert_eq!(parse_device_mini_player_geometry(Some(&stored)), width_only);
}
