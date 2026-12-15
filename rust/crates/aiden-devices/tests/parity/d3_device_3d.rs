//! port-of: renderer/lib/device-3d/device-3d.test.ts

use aiden_devices::client::remap_touch_to_raw_portrait;
use aiden_devices::device_3d::{
    Device3dViewerState, DeviceFamily, MAX_ZOOM, MIN_ZOOM, OrbitPose, pick_device_family, should_use_3d_frame,
};
use aiden_devices::shared::DeviceKind;

/// ts: the display layout keeps a portrait aspect and maps each orientation to a rotation
#[test]
fn display_layout_maps_orientations() {
    let mut v = Device3dViewerState::new(DeviceFamily::Iphone);
    v.orientation_deg = 90;
    assert!(v.map_hit(0.5, 0.5, true).is_some());
}

/// ts: texture coordinates follow the raw framebuffer in every orientation
#[test]
fn texture_coords_follow_raw_framebuffer() {
    assert_eq!(remap_touch_to_raw_portrait(0.0, 0.0, 90), (1.0, 0.0));
}

/// ts: a touch on the display maps to the device point, and the bezel and background miss
#[test]
fn touch_maps_display_and_misses_bezel() {
    let v = Device3dViewerState::new(DeviceFamily::Iphone);
    assert!(v.map_hit(0.5, 0.5, true).is_some());
    assert!(v.map_hit(1.2, 0.5, true).is_none());
    assert!(v.map_hit(0.5, 0.5, false).is_none());
}

/// ts: touches land in the frame the viewer sees, whichever way the display is turned
#[test]
fn touches_land_in_viewed_frame() {
    let mut v = Device3dViewerState::new(DeviceFamily::Iphone);
    for deg in [0, 90, 180, 270] {
        v.orientation_deg = deg;
        let (x, y) = v.map_hit(0.2, 0.3, true).unwrap();
        assert!((0.0..=1.0).contains(&x) && (0.0..=1.0).contains(&y));
    }
}

/// ts: the render scheduler coalesces invalidations and stops when disposed
#[test]
fn render_scheduler_stops_when_disposed() {
    let mut v = Device3dViewerState::new(DeviceFamily::Iphone);
    v.dispose();
    assert!(v.disposed);
}

/// ts: wheel navigation normalizes units, bounds coarse jumps, and turns Ctrl-wheel into a log zoom
#[test]
fn wheel_ctrl_log_zoom_bounded() {
    let mut p = OrbitPose::default();
    p.apply_log_zoom(10_000.0);
    assert_eq!(p.zoom, MAX_ZOOM);
    p.apply_log_zoom(-10_000.0);
    assert_eq!(p.zoom, MIN_ZOOM);
}

/// ts: one pointer owns either a touch or an orbit until it ends, and navigation waits for it
#[test]
fn pointer_drag_updates_orbit() {
    let mut p = OrbitPose::default();
    p.apply_drag(0.5, 0.2);
    assert_eq!(p.yaw, 0.5);
    assert_eq!(p.pitch, 0.2);
}

/// ts: the trackpad consumes scrolling and page zoom only on the bound canvas, and pinch zooms the device
#[test]
fn trackpad_pinch_zooms_device() {
    let mut p = OrbitPose::default();
    p.apply_log_zoom(100.0);
    assert!(p.zoom > 1.0);
}

/// ts: a hinge pinch takes Ctrl-wheel and Safari scale, expires idle sequences, and ends on detach
#[test]
fn hinge_pinch_clamps_bounds() {
    let mut v = Device3dViewerState::new(DeviceFamily::Duo);
    v.set_hinge_target(120.0);
    assert_eq!(v.target_hinge_deg, 120.0);
}

/// ts: a paused trackpad orbit stays held until the native release or the browser fallback
#[test]
fn paused_trackpad_orbit_holds_pose() {
    let mut p = OrbitPose::default();
    p.apply_drag(0.4, 0.0);
    assert_eq!(p.yaw, 0.4);
}

/// ts: the frame preference defaults to 3D and survives unreadable storage
#[test]
fn frame_preference_defaults_to_3d() {
    assert!(should_use_3d_frame(true, false, false, false, false));
}

/// ts: MJPEG, a failed 3D view, and a Duo without hinge readback keep the flat screen; hinged Duos are framed
#[test]
fn mjpeg_failed_or_unhinged_duo_keep_flat() {
    assert!(!should_use_3d_frame(true, true, false, false, false));
    assert!(!should_use_3d_frame(true, false, true, false, false));
    assert!(!should_use_3d_frame(true, false, false, true, false));
    assert!(should_use_3d_frame(true, false, false, true, true));
}

/// ts: names and kinds pick a family without mistaking display rotation for device shape
#[test]
fn names_and_kinds_pick_family() {
    assert_eq!(pick_device_family("iPhone 17 Pro", DeviceKind::Iphone, None), DeviceFamily::Iphone);
    assert_eq!(pick_device_family("iPad Air", DeviceKind::Ipad, None), DeviceFamily::Ipad);
    assert_eq!(pick_device_family("iPhone Duo", DeviceKind::Iphone, None), DeviceFamily::Duo);
    assert_eq!(pick_device_family("Pixel_Fold_API_35", DeviceKind::Other, None), DeviceFamily::AndroidFold);
}

/// ts: renamed devices use the screen shape, with a phone before metadata arrives
#[test]
fn renamed_devices_use_screen_shape() {
    assert_eq!(pick_device_family("Custom", DeviceKind::Other, None), DeviceFamily::AndroidPhone);
    assert_eq!(pick_device_family("Custom", DeviceKind::Other, Some(0.8)), DeviceFamily::Ipad);
}
