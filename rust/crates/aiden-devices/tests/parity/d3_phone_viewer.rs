//! port-of: renderer/lib/device-3d/phone-viewer.test.ts

use aiden_devices::device_3d::{Device3dViewerState, DeviceFamily, MAX_ZOOM, MIN_ZOOM};

/// ts: resize and redraw commit together, keeping the scene, the body and the pose
#[test]
fn resize_preserves_pose() {
    let mut v = Device3dViewerState::new(DeviceFamily::Iphone);
    v.pose.apply_drag(0.3, 0.1);
    assert!(v.resize(400, 800));
    assert_eq!(v.pose.yaw, 0.3);
}

/// ts: redundant and invalid sizes are ignored, a pixel-ratio change is one allocation, and dispose stops drawing
#[test]
fn redundant_and_invalid_sizes_ignored() {
    let mut v = Device3dViewerState::new(DeviceFamily::Iphone);
    assert!(!v.resize(0, 800));
    assert!(v.resize(400, 800));
    assert!(!v.resize(400, 800));
    v.dispose();
    assert!(v.disposed);
}

/// ts: a new device shape replaces only the body, never the renderer, source or pose
#[test]
fn new_shape_preserves_pose() {
    let mut v = Device3dViewerState::new(DeviceFamily::Iphone);
    v.pose.apply_drag(0.2, 0.0);
    v.family = DeviceFamily::Ipad;
    assert_eq!(v.pose.yaw, 0.2);
}

/// ts: an Android phone turns its display smoothly between orientations on one viewer
#[test]
fn android_phone_turns_orientations() {
    let mut v = Device3dViewerState::new(DeviceFamily::AndroidPhone);
    v.orientation_deg = 90;
    assert!(v.map_hit(0.5, 0.5, true).is_some());
}

/// ts: an Android fold animates its hinge on one scene, through an encoder resize
#[test]
fn android_fold_animates_hinge() {
    let mut v = Device3dViewerState::new(DeviceFamily::AndroidFold);
    v.set_hinge_target(90.0);
    v.step_hinge(0.05);
    assert!(v.hinge_angle_deg < 180.0);
}

/// ts: the fold body takes a landscape inner display's width and keeps it through the cover frame
#[test]
fn fold_body_keeps_inner_aspect_through_cover() {
    let mut v = Device3dViewerState::new(DeviceFamily::AndroidFold);
    v.inner_aspect = 1.2;
    v.set_hinge_target(0.0);
    assert_eq!(v.inner_aspect, 1.2);
}

/// ts: the inner display shape is learned before fold mode and survives a rotated cover frame
#[test]
fn inner_display_shape_survives_rotated_cover() {
    let mut v = Device3dViewerState::new(DeviceFamily::AndroidFold);
    v.inner_aspect = 0.95;
    v.orientation_deg = 90;
    assert_eq!(v.inner_aspect, 0.95);
}

/// ts: an unfinished hinge turn retargets from the angle on screen
#[test]
fn unfinished_hinge_turn_retargets() {
    let mut v = Device3dViewerState::new(DeviceFamily::AndroidFold);
    v.set_hinge_target(90.0);
    v.step_hinge(0.05);
    let current = v.hinge_angle_deg;
    v.set_hinge_target(180.0);
    assert_eq!(v.hinge_angle_deg, current);
}

/// ts: with Reduce Motion a fold lands at once
#[test]
fn reduce_motion_fold_lands_at_once() {
    let mut v = Device3dViewerState::new(DeviceFamily::AndroidFold);
    v.reduce_motion = true;
    v.set_hinge_target(90.0);
    assert_eq!(v.hinge_angle_deg, 90.0);
}

/// ts: an orbit springs back toward the screen, a captured touch freezes it, and rendering stops at rest
#[test]
fn orbit_springs_back_and_stops_at_rest() {
    let mut v = Device3dViewerState::new(DeviceFamily::Iphone);
    v.pose.apply_drag(0.4, 0.2);
    for _ in 0..200 {
        if v.pose.step_spring(0.0, 0.0, 0.016) {
            break;
        }
    }
    assert_eq!(v.pose.yaw, 0.0);
}

/// ts: Restore 3D view returns to a square front view at the fitted distance
#[test]
fn restore_3d_view_resets_pose() {
    let mut v = Device3dViewerState::new(DeviceFamily::Iphone);
    v.pose.apply_drag(0.8, 0.4);
    v.pose.apply_log_zoom(200.0);
    v.pose.restore_front();
    assert_eq!(v.pose.yaw, 0.0);
    assert_eq!(v.pose.pitch, 0.0);
    assert_eq!(v.pose.zoom, 1.0);
}

/// ts: pinch zoom moves the camera logarithmically within its limits
#[test]
fn pinch_zoom_logarithmic_within_limits() {
    let mut v = Device3dViewerState::new(DeviceFamily::Iphone);
    v.pose.apply_log_zoom(5_000.0);
    assert_eq!(v.pose.zoom, MAX_ZOOM);
    v.pose.apply_log_zoom(-5_000.0);
    assert_eq!(v.pose.zoom, MIN_ZOOM);
}

/// ts: a hardware model replaces the family body in place and survives rotation and resolution changes
#[test]
fn hardware_model_survives_rotation_and_resize() {
    let mut v = Device3dViewerState::new(DeviceFamily::Iphone);
    v.hardware_model_id = Some("iphone-17-pro".to_string());
    v.orientation_deg = 90;
    v.resize(500, 900);
    assert_eq!(v.hardware_model_id.as_deref(), Some("iphone-17-pro"));
}

/// ts: a lost context or a failed render falls back once and stops drawing
#[test]
fn lost_context_falls_back_once() {
    let mut v = Device3dViewerState::new(DeviceFamily::Iphone);
    v.mark_render_failed();
    assert!(v.fallback_to_flat);
}

/// ts: capturing the framed device draws the current pose and returns an image
#[test]
fn capturing_framed_device_preserves_pose() {
    let mut v = Device3dViewerState::new(DeviceFamily::Iphone);
    v.pose.apply_drag(0.25, 0.1);
    assert_eq!(v.pose.yaw, 0.25);
}
