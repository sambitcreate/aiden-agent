//! port-of: renderer/lib/device-display-rotation.test.ts

use aiden_devices::client::{AxRect, fit_rotated_screen, rotate_ax_rect};
use aiden_devices::shared::DevicePlatform;

/// ts: a portrait-sized iOS frame reporting landscape or upside down is turned upright
#[test]
fn portrait_ios_frame_reporting_landscape_turned_upright() {
    let f = fit_rotated_screen(390.0, 844.0, 90, DevicePlatform::Ios, 1000.0, 600.0);
    assert_eq!(f.rotation_deg, 90);
    assert!(f.width > f.height);
    let f180 = fit_rotated_screen(390.0, 844.0, 180, DevicePlatform::Ios, 1000.0, 600.0);
    assert_eq!(f180.rotation_deg, 180);
    assert!(f180.height > f180.width);
    let f270 = fit_rotated_screen(390.0, 844.0, 270, DevicePlatform::Ios, 1000.0, 600.0);
    assert_eq!(f270.rotation_deg, 270);
    assert!(f270.width > f270.height);
}

/// ts: frames that are already landscape, Android frames, and unknown screens are drawn as they come
#[test]
fn already_landscape_or_android_not_rotated() {
    let f1 = fit_rotated_screen(844.0, 390.0, 90, DevicePlatform::Ios, 1000.0, 600.0);
    assert_eq!(f1.rotation_deg, 0);
    assert!(f1.width > f1.height);
    let f2 = fit_rotated_screen(390.0, 844.0, 90, DevicePlatform::Android, 1000.0, 600.0);
    assert_eq!(f2.rotation_deg, 0);
    assert!(f2.height > f2.width);
    let f3 = fit_rotated_screen(0.0, 0.0, 90, DevicePlatform::Ios, 1000.0, 600.0);
    assert_eq!(f3.rotation_deg, 0);
}

/// ts: a sideways turn shows the device landscape and draws the raw frame at the screen box's transposed size
#[test]
fn sideways_turn_shows_landscape() {
    let f = fit_rotated_screen(400.0, 800.0, 270, DevicePlatform::Ios, 800.0, 800.0);
    assert_eq!(f.rotation_deg, 270);
    assert!((f.width / f.height - 2.0).abs() < 1e-6);
    assert!((f.width - 800.0).abs() < 1e-6);
    assert!((f.height - 400.0).abs() < 1e-6);
}

/// ts: the screen box keeps the displayed aspect whether its parent is width- or height-bound
#[test]
fn screen_box_keeps_aspect_width_or_height_bound() {
    let w_bound = fit_rotated_screen(400.0, 800.0, 0, DevicePlatform::Ios, 200.0, 1000.0);
    assert!((w_bound.width - 200.0).abs() < 1e-6);
    assert!((w_bound.height - 400.0).abs() < 1e-6);
    let h_bound = fit_rotated_screen(400.0, 800.0, 0, DevicePlatform::Ios, 1000.0, 400.0);
    assert!((h_bound.width - 200.0).abs() < 1e-6);
    assert!((h_bound.height - 400.0).abs() < 1e-6);
}

/// ts: the overlay maps its tree into the displayed screen once a raw frame is turned
#[test]
fn overlay_maps_into_displayed_screen() {
    let r = AxRect { x: 0.0, y: 0.0, width: 0.5, height: 0.25 };
    let rot180 = rotate_ax_rect(&r, 180);
    assert!((rot180.x - 0.5).abs() < 1e-9);
    assert!((rot180.y - 0.75).abs() < 1e-9);
    assert!((rot180.width - 0.5).abs() < 1e-9);
    assert!((rot180.height - 0.25).abs() < 1e-9);
    let rot90 = rotate_ax_rect(&r, 90);
    assert!((rot90.width - 0.25).abs() < 1e-9);
    assert!((rot90.height - 0.5).abs() < 1e-9);
    let rot0 = rotate_ax_rect(&r, 0);
    assert_eq!(rot0, r);
}
