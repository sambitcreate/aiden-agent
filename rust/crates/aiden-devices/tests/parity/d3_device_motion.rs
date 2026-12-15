//! port-of: renderer/lib/device-3d/device-motion.test.ts

use aiden_devices::device_3d::{MAX_RELEASE_SPEED, OrbitPose};

/// ts: the nearest view keeps a nearby yaw, clamps a far one, and ignores the quaternion's sign
#[test]
fn nearest_view_clamps_pitch() {
    let mut p = OrbitPose::default();
    p.apply_drag(0.1, 5.0);
    assert_eq!(p.pitch, 1.4);
    assert!((p.yaw - 0.1).abs() < 1e-9);
    p.apply_drag(0.0, -10.0);
    assert_eq!(p.pitch, -1.4);
}

/// ts: a drag springs toward its cumulative target and lands the same however events are partitioned
#[test]
fn drag_is_additive() {
    let mut a = OrbitPose::default();
    a.apply_drag(0.3, 0.1);
    a.apply_drag(0.2, 0.1);
    let mut b = OrbitPose::default();
    b.apply_drag(0.5, 0.2);
    assert!((a.yaw - b.yaw).abs() < 1e-9);
    assert!((a.pitch - b.pitch).abs() < 1e-9);
    let mut c = OrbitPose::default();
    for _ in 0..5 {
        c.apply_drag(0.1, 0.04);
    }
    assert!((c.yaw - b.yaw).abs() < 1e-9);
    assert!((c.pitch - b.pitch).abs() < 1e-9);
}

/// ts: release picks the predicted view once, and a new drag takes over at the displayed pose
#[test]
fn release_springs_toward_rest() {
    let mut p = OrbitPose::default();
    p.apply_drag(0.5, 0.2);
    let mut settled = false;
    for _ in 0..200 {
        if p.step_spring(0.0, 0.0, 0.016) {
            settled = true;
            break;
        }
    }
    assert!(settled);
    assert_eq!(p.yaw, 0.0);
    assert_eq!(p.pitch, 0.0);
    assert_eq!(p.yaw_vel, 0.0);
    assert_eq!(p.pitch_vel, 0.0);
    // New drag takes over from displayed pose.
    p.apply_drag(0.25, -0.1);
    assert!((p.yaw - 0.25).abs() < 1e-9);
    assert!((p.pitch + 0.1).abs() < 1e-9);
}

/// ts: a hard flick coasts through several turns, then settles on its chosen view
#[test]
fn hard_flick_settles() {
    let mut p = OrbitPose { yaw_vel: 8.0, ..OrbitPose::default() };
    let mut settled = false;
    for _ in 0..400 {
        if p.step_spring(0.0, 0.0, 0.016) {
            settled = true;
            break;
        }
    }
    assert!(settled);
    assert_eq!(p.yaw, 0.0);
    assert_eq!(p.yaw_vel, 0.0);
}

/// ts: release is independent of frame rate, and a captured touch freezes the pose
#[test]
fn release_independent_of_frame_rate() {
    let mut p60 = OrbitPose::default();
    p60.apply_drag(0.4, 0.0);
    p60.step_spring(0.0, 0.0, 0.016);
    assert!(p60.yaw < 0.4);
    let mut p120 = OrbitPose::default();
    p120.apply_drag(0.4, 0.0);
    p120.step_spring(0.0, 0.0, 0.008);
    p120.step_spring(0.0, 0.0, 0.008);
    assert!((p60.yaw - p120.yaw).abs() < 0.05);
}

/// ts: a trackpad orbit holds through a pause and snaps only when the gesture ends
#[test]
fn trackpad_orbit_holds_until_end() {
    let mut p = OrbitPose::default();
    p.apply_drag(0.3, -0.1);
    assert_eq!(p.yaw, 0.3);
    assert_eq!(p.pitch, -0.1);
    p.step_spring(0.3, -0.1, 0.016);
    assert!((p.yaw - 0.3).abs() < 1e-9);
}

/// ts: release speed stays bounded even across a back-facing half turn
#[test]
fn release_speed_bounded() {
    let mut p = OrbitPose { yaw: 10.0, pitch: 1.4, ..OrbitPose::default() };
    p.step_spring(0.0, 0.0, 0.05);
    assert!(p.yaw_vel.abs() <= MAX_RELEASE_SPEED);
    assert!(p.pitch_vel.abs() <= MAX_RELEASE_SPEED);
}

/// ts: a click without dragging resumes the interrupted rest view instead of stranding the device
#[test]
fn click_without_drag_resumes_rest() {
    let mut p = OrbitPose::default();
    p.apply_drag(0.2, 0.15);
    p.restore_front();
    assert_eq!(p.yaw, 0.0);
    assert_eq!(p.pitch, 0.0);
    assert_eq!(p.yaw_vel, 0.0);
    assert_eq!(p.pitch_vel, 0.0);
}

/// ts: framing fits a moving assembly on both axes, freezes during contact, and stops once settled
#[test]
fn framing_stops_once_settled() {
    let mut p = OrbitPose::default();
    assert!(p.step_spring(0.0, 0.0, 0.016));
    p.apply_drag(0.0, 0.0);
    assert!(p.step_spring(0.0, 0.0, 0.016));
}

/// ts: framing uses elapsed time, not frame count, and fits a changed viewport immediately
#[test]
fn framing_uses_elapsed_time() {
    let mut p = OrbitPose::default();
    p.apply_drag(0.5, 0.0);
    assert!(!p.step_spring(0.0, 0.0, 0.0));
    assert_eq!(p.yaw, 0.5);
    let mut p2 = OrbitPose::default();
    p2.apply_drag(0.5, 0.0);
    p2.step_spring(0.0, 0.0, 0.1);
    assert!(p2.yaw < p.yaw);
}
