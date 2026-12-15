//! port-of: renderer/lib/device-3d/device-motion.test.ts

use std::cell::RefCell;
use std::f64::consts::PI;
use std::rc::Rc;

use aiden_devices::device_3d::{
    Box3, DeviceViewSnap, Quaternion, Vec3, create_device_framing, create_device_motion, nearest_device_view,
    rotation_vector,
};

fn rotation(x: f64, y: f64, z: f64) -> Quaternion {
    let axis = Vec3::new(x, y, z);
    let length = x.hypot(y).hypot(z);
    Quaternion::from_axis_angle(axis / length, length)
}

fn snaps() -> Vec<DeviceViewSnap> {
    ["portrait", "landscape_left", "portrait_upside_down", "landscape_right"]
        .into_iter()
        .enumerate()
        .map(|(index, orientation)| DeviceViewSnap {
            orientation,
            rotation: Quaternion::from_axis_angle(Vec3::new(0.0, 0.0, 1.0), -(index as f64) * PI / 2.0),
            yaw_limit: PI / 3.0,
        })
        .collect()
}

/// ts: the nearest view keeps a nearby yaw, clamps a far one, and ignores the quaternion's sign
#[test]
fn nearest_view_keeps_nearby_yaw_clamps_far_one_and_ignores_sign() {
    let snaps = snaps();
    let side = Quaternion::from_axis_angle(Vec3::new(0.0, 0.0, 1.0), -PI / 2.0);
    let released = rotation(0.0, 0.4, 0.0).multiplied(&side);
    let nearest = nearest_device_view(&released, &snaps).expect("nearest");
    assert_eq!(nearest.orientation, "landscape_left");
    assert!(nearest.rotation.angle_to(&released) < 1e-6);
    let negative = Quaternion::new(-released.x, -released.y, -released.z, -released.w);
    assert!(nearest_device_view(&negative, &snaps).expect("nearest").rotation.angle_to(&nearest.rotation) < 1e-6);
    assert!(
        nearest_device_view(&rotation(0.0, 3.0, 0.0), &snaps)
            .expect("nearest")
            .rotation
            .angle_to(&Quaternion::IDENTITY)
            <= PI / 3.0 + 1e-6
    );
}

/// ts: a drag springs toward its cumulative target and lands the same however events are partitioned
#[test]
fn drag_springs_toward_cumulative_target_and_lands_same_partitioned() {
    let run = |parts: i32| -> Quaternion {
        let calls = Rc::new(RefCell::new(0usize));
        let calls_clone = calls.clone();
        let mut motion = create_device_motion(move |q| {
            *calls_clone.borrow_mut() += 1;
            *q
        });
        motion.drag_active(true, 0.0);
        for _ in 0..parts {
            motion.orbit(160.0 / parts as f64, 80.0 / parts as f64, 0.0);
        }
        assert!(motion.rotation().angle_to(&Quaternion::IDENTITY) < 1e-6);
        let mut time = 8.0;
        while time <= 400.0 {
            motion.advance(time, false);
            time += 8.0;
        }
        assert!(motion.rotation().angle_to(&Quaternion::IDENTITY) > 0.5);
        motion.drag_active(false, 400.0);
        let mut time = 408.0;
        while time <= 2400.0 {
            motion.advance(time, false);
            time += 8.0;
        }
        assert_eq!(*calls.borrow(), 1);
        assert!(!motion.needs_frame());
        motion.rotation()
    };
    assert!(run(1).angle_to(&run(20)) < 1e-6);
}

/// ts: release picks the predicted view once, and a new drag takes over at the displayed pose
#[test]
fn release_picks_predicted_view_once_and_new_drag_takes_over() {
    let snaps = snaps();
    let calls = Rc::new(RefCell::new(Vec::<Quaternion>::new()));
    let calls_clone = calls.clone();
    let snaps_clone = snaps.clone();
    let mut motion = create_device_motion(move |q| {
        calls_clone.borrow_mut().push(*q);
        nearest_device_view(q, &snaps_clone).expect("snap").rotation
    });
    motion.drag_active(true, 0.0);
    motion.orbit(0.0, 240.0, 0.0);
    motion.orbit(0.0, 20.0, 20.0);
    motion.advance(40.0, false);
    motion.drag_active(false, 40.0);
    let before = motion.rotation();
    motion.advance(80.0, false);
    assert!(motion.rotation().angle_to(&before) > 0.01);
    let interrupted = motion.rotation();
    motion.drag_active(true, 80.0);
    assert!(motion.rotation().angle_to(&interrupted) < 1e-6);
    motion.orbit(30.0, -30.0, 80.0);
    motion.advance(96.0, false);
    motion.drag_active(false, 100.0);
    let mut time = 116.0;
    while time <= 2500.0 {
        motion.advance(time, false);
        time += 16.0;
    }
    assert_eq!(calls.borrow().len(), 2);
    assert!(!motion.needs_frame());
}

/// ts: a hard flick coasts through several turns, then settles on its chosen view
#[test]
fn hard_flick_coasts_through_turns_and_settles() {
    let calls = Rc::new(RefCell::new(0usize));
    let calls_clone = calls.clone();
    let mut motion = create_device_motion(move |_| {
        *calls_clone.borrow_mut() += 1;
        Quaternion::IDENTITY
    });
    motion.drag_active(true, 0.0);
    motion.orbit(0.0, 80.0, 16.0);
    motion.advance(16.0, false);
    motion.orbit(0.0, 80.0, 32.0);
    motion.advance(32.0, false);
    motion.drag_active(false, 32.0);
    let mut previous = motion.rotation();
    let mut travel = 0.0;
    let mut late_speed: f64 = 0.0;
    let mut time = 40.0;
    while time <= 8500.0 {
        motion.advance(time, false);
        let distance = motion.rotation().angle_to(&previous);
        travel += distance;
        if time >= 2500.0 {
            late_speed = late_speed.max(distance / 0.008);
        }
        previous = motion.rotation();
        time += 8.0;
    }
    assert!(travel > 4.0 * PI, "travel {travel}");
    assert!(late_speed < 2.5, "late speed {late_speed}");
    assert_eq!(*calls.borrow(), 1);
    assert!(motion.rotation().angle_to(&Quaternion::IDENTITY) < 1e-6);
    assert!(!motion.needs_frame());
}

/// ts: release is independent of frame rate, and a captured touch freezes the pose
#[test]
fn release_independent_of_frame_rate_and_captured_touch_freezes_pose() {
    let run = |step: f64| {
        let mut motion = create_device_motion(|_| Quaternion::IDENTITY);
        motion.drag_active(true, 0.0);
        motion.orbit(160.0, 80.0, 0.0);
        motion.advance(50.0, false);
        motion.drag_active(false, 50.0);
        let mut time = 50.0;
        while time < 450.0 {
            motion.advance(time, false);
            time += step;
        }
        motion.advance(450.0, false);
        motion
    };
    let fast_run = run(8.0);
    let slow_run = run(33.0);
    let throttled = run(1000.0);
    assert!(fast_run.rotation().angle_to(&slow_run.rotation()) < 1e-6);
    assert!(fast_run.rotation().angle_to(&throttled.rotation()) < 1e-6);
    let mut fast = fast_run;
    fast.hold(true, 450.0);
    let contact = fast.rotation();
    fast.orbit(100.0, 100.0, 500.0);
    fast.advance(10_000.0, false);
    assert!(fast.rotation().angle_to(&contact) < 1e-6);
    fast.hold(false, 10_000.0);
    fast.advance(12_000.0, false);
    assert!(!fast.needs_frame());
}

/// ts: a trackpad orbit holds through a pause and snaps only when the gesture ends
#[test]
fn trackpad_orbit_holds_through_pause_and_snaps_on_end() {
    let calls = Rc::new(RefCell::new(0usize));
    let calls_clone = calls.clone();
    let mut motion = create_device_motion(move |_| {
        *calls_clone.borrow_mut() += 1;
        Quaternion::IDENTITY
    });
    motion.orbit(f64::NAN, 0.0, 0.0);
    assert!(!motion.needs_frame());
    motion.orbit(200.0, 100.0, 0.0);
    motion.advance(100.0, false);
    assert_eq!(*calls.borrow(), 0);
    assert!(motion.rotation().angle_to(&Quaternion::IDENTITY) > 0.0);
    // Reduced motion jumps to the target.
    motion.advance(140.0, true);
    let held = motion.rotation();
    assert!(held.angle_to(&Quaternion::IDENTITY) > 0.5);
    assert!(!motion.needs_frame());
    motion.orbit(80.0, 0.0, 200.0);
    motion.advance(340.0, true);
    assert!(motion.rotation().angle_to(&held) > 0.1);
    assert_eq!(*calls.borrow(), 0);
    motion.drag_active(false, 340.0);
    motion.advance(2500.0, false);
    assert_eq!(*calls.borrow(), 1);
    assert!(motion.rotation().angle_to(&Quaternion::IDENTITY) < 1e-6);
    assert!(!motion.needs_frame());
    assert!((rotation_vector(&rotation(0.0, PI, 0.0)).length() - PI).abs() < 1e-6);
}

/// ts: release speed stays bounded even across a back-facing half turn
#[test]
fn release_speed_bounded_across_back_facing_half_turn() {
    let target = rotation(0.0, PI, 0.0);
    let mut motion = create_device_motion(move |_| target);
    motion.set_pose(target, 0.0, false);
    let mut previous = motion.rotation();
    let mut time = 8.0;
    while time <= 1600.0 {
        motion.advance(time, false);
        assert!(motion.rotation().angle_to(&previous) <= 9.0 * 0.008 + 1e-5);
        previous = motion.rotation();
        time += 8.0;
    }
    assert!(motion.rotation().angle_to(&target) < 1e-6);
    assert!(!motion.needs_frame());
}

/// ts: a click without dragging resumes the interrupted rest view instead of stranding the device
#[test]
fn click_without_dragging_resumes_interrupted_rest_view() {
    let calls = Rc::new(RefCell::new(0usize));
    let calls_clone = calls.clone();
    let mut motion = create_device_motion(move |_| {
        *calls_clone.borrow_mut() += 1;
        Quaternion::IDENTITY
    });
    let rest = rotation(0.0, 0.8, 0.0);
    motion.set_pose(rest, 0.0, false);
    motion.advance(50.0, false);
    motion.drag_active(true, 50.0);
    motion.advance(60.0, false);
    motion.drag_active(false, 60.0);
    motion.advance(2100.0, false);
    assert!(motion.rotation().angle_to(&rest) < 1e-6);
    assert_eq!(*calls.borrow(), 0);
    assert!(!motion.needs_frame());
}

fn box3(x: f64, width: f64) -> Box3 {
    Box3::new(Vec3::new(x - width / 2.0, -1.0, -0.2), Vec3::new(x + width / 2.0, 1.0, 0.2))
}

/// ts: framing fits a moving assembly on both axes, freezes during contact, and stops once settled
#[test]
fn framing_fits_moving_assembly_and_freezes_until_settled() {
    let mut framing = create_device_framing();
    framing.set_bounds(box3(0.0, 1.0), PI / 8.0, 0.7, 0.0, false);
    let initial_distance = framing.distance();
    let next = box3(1.5, 3.0);
    framing.set_bounds(next, PI / 8.0, 0.7, 10.0, false);
    framing.advance(50.0, false);
    assert!(framing.center.x > 0.0 && framing.center.x < 1.5);
    for x in [next.min.x, next.max.x] {
        assert!((x - framing.center.x).abs() / ((framing.distance() - next.max.z) * (PI / 8.0).tan() * 0.7) < 1.0);
    }
    framing.hold(true, 50.0);
    let center = framing.center;
    let distance = framing.distance();
    framing.advance(10_000.0, false);
    assert!(framing.center.equals(center));
    assert_eq!(framing.distance(), distance);
    assert!(!framing.needs_frame());
    framing.hold(false, 10_000.0);
    framing.advance(10_016.0, false);
    assert!(framing.center.x < 1.5);
    framing.advance(12_000.0, false);
    assert_eq!(framing.center.x, 1.5);
    assert!(framing.distance() > initial_distance);
    assert!(!framing.needs_frame());
}

/// ts: framing uses elapsed time, not frame count, and fits a changed viewport immediately
#[test]
fn framing_uses_elapsed_time_not_frame_count() {
    let run = |step: f64| {
        let mut framing = create_device_framing();
        framing.set_bounds(box3(0.0, 1.0), PI / 8.0, 1.0, 0.0, false);
        framing.set_bounds(box3(-1.0, 2.0), PI / 8.0, 1.0, 0.0, false);
        let mut time = step;
        while time < 400.0 {
            framing.advance(time, false);
            time += step;
        }
        framing.advance(400.0, false);
        framing
    };
    let mut fast = run(8.0);
    let slow = run(33.0);
    assert!(fast.center.distance_to(slow.center) < 1e-8);
    assert!((fast.distance() - slow.distance()).abs() < 1e-8);
    fast.set_bounds(box3(-1.0, 2.0), PI / 8.0, 0.4, 400.0, true);
    assert!(fast.distance() > slow.distance());
    assert!(!fast.needs_frame());
}
