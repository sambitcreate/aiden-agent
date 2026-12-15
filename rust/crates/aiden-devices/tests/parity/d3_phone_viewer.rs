//! port-of: renderer/lib/device-3d/phone-viewer.test.ts

use std::cell::Cell;
use std::f64::consts::PI;
use std::rc::Rc;

use aiden_devices::client::DeviceScreen;
use aiden_devices::device_3d::{
    ANDROID_PHONE_SHAPE, DeviceModelId, DeviceShapeOptions, DeviceShapePlatform, DeviceShapeProfile, IOS_TABLET_SHAPE,
    InteractionMode, NodeExt, PHONE_ZOOM_LIMITS, PhoneViewer, PhoneViewerOptions, Quaternion, SourceCanvas,
    resolve_device_shape,
};
use aiden_devices::shared::DeviceOrientationValue;

use crate::device_3d_test_support::{RecordedFrame, RendererState, TestCanvas, TestHarness};

fn close(actual: f64, expected: f64, epsilon: f64, label: &str) {
    assert!((actual - expected).abs() <= epsilon, "{label} {actual} is not within {epsilon} of {expected}");
}

struct Fixture {
    harness: TestHarness,
    viewer: PhoneViewer,
    canvas: TestCanvas,
    source: SourceCanvas,
    unavailable: Rc<Cell<usize>>,
}

#[derive(Default)]
struct FixtureOptions {
    profile: Option<&'static DeviceShapeProfile>,
    model: Option<DeviceModelId>,
    reduced: bool,
}

fn fixture(options: FixtureOptions) -> Fixture {
    let harness = TestHarness::new(options.reduced, false);
    let canvas = harness.test_canvas();
    let source = SourceCanvas::new(1206, 2622);
    let unavailable = Rc::new(Cell::new(0usize));
    let unavailable_clone = unavailable.clone();
    let mut viewer = PhoneViewer::new(PhoneViewerOptions {
        canvas: harness.canvas(),
        source: source.clone(),
        on_unavailable: Box::new(move || unavailable_clone.set(unavailable_clone.get() + 1)),
        on_framing_aspect: None,
        profile: options.profile,
        model: options.model,
        asset: None,
        accessory: None,
        fold_angle: None,
        runtime: harness.runtime(),
        load_model: None,
        on_model_error: None,
    });
    viewer.resize(400.0, 700.0, 2.0);
    viewer.frame_updated();
    harness.draw(None);
    Fixture { harness, viewer, canvas, source, unavailable }
}

impl Fixture {
    fn unavailable(&self) -> usize {
        self.unavailable.get()
    }
    fn last_frame(&self) -> RecordedFrame {
        self.harness.last_frame(0)
    }
    fn state(&self) -> RendererState {
        self.harness.renderer_state(0)
    }
}

/// ts: resize and redraw commit together, keeping the scene, the body and the pose
#[test]
fn resize_and_redraw_commit_together_keeping_scene_body_pose() {
    let mut f = fixture(FixtureOptions::default());
    f.viewer.orbit(0.08, 0.04);
    f.harness.draw(None);
    let previous = f.last_frame();
    let allocations = f.state().allocations;
    f.viewer.resize(500.0, 700.0, 2.0);
    f.viewer.resize(450.0, 700.0, 2.0);
    f.viewer.frame_updated();
    assert!(!f.state().blank);
    assert_eq!(f.state().allocations, allocations);
    assert_eq!(f.harness.pending_frames(), 1);
    f.harness.draw(None);
    assert_eq!(f.state().size, (450.0, 700.0, 2.0));
    assert_eq!(f.state().allocations, allocations + 1);
    let current = f.last_frame();
    assert_eq!(current.scene_id, previous.scene_id);
    assert!(Rc::ptr_eq(&current.root.expect("root"), &previous.root.expect("root")));
    assert_eq!(current.yaw, previous.yaw);
    f.viewer.resize(400.0, 700.0, 2.0);
    f.harness.draw(None);
    close(f.last_frame().camera.position.z, previous.camera.position.z, 1e-6, "camera z");
    assert_eq!((f.source.width(), f.source.height()), (1206, 2622));
    assert!(!f.harness.renderer_frames(0).is_empty());
    assert_eq!(f.state().allocations, allocations + 2);
    assert_eq!(f.unavailable(), 0);
    f.viewer.dispose();
}

/// ts: redundant and invalid sizes are ignored, a pixel-ratio change is one allocation, and dispose stops drawing
#[test]
fn redundant_and_invalid_sizes_ignored_and_dispose_stops_drawing() {
    let mut f = fixture(FixtureOptions::default());
    let allocations = f.state().allocations;
    f.viewer.resize(400.0, 700.0, 2.0);
    f.viewer.resize(400.0, 700.0, 5.0);
    f.viewer.resize(0.0, 700.0, 2.0);
    f.viewer.resize(f64::NAN, 700.0, 2.0);
    assert_eq!(f.harness.pending_frames(), 0);
    f.viewer.resize(400.0, 700.0, 1.0);
    f.harness.draw(None);
    assert_eq!(f.state().size.2, 1.0);
    assert_eq!(f.state().allocations, allocations + 1);
    f.viewer.resize(450.0, 700.0, 1.0);
    f.viewer.dispose();
    f.harness.draw(None);
    assert_eq!(f.state().allocations, allocations + 1);
    assert!(f.state().disposed);
    assert_eq!(f.harness.environments_disposed(), 1);
}

/// ts: a new device shape replaces only the body, never the renderer, source or pose
#[test]
fn new_device_shape_replaces_only_body() {
    let mut f = fixture(FixtureOptions::default());
    f.viewer.orbit(0.1, 0.05);
    f.harness.draw(None);
    let previous = f.last_frame();
    let allocations = f.state().allocations;
    f.viewer.set_screen(None, Some(&IOS_TABLET_SHAPE));
    f.harness.draw(None);
    let current = f.last_frame();
    let current_root = current.root.clone().expect("root");
    let previous_root = previous.root.clone().expect("root");
    assert!(!Rc::ptr_eq(&current_root, &previous_root));
    assert_eq!(current.yaw, previous.yaw);
    assert_eq!(current.scene_id, previous.scene_id);
    assert_eq!(f.state().allocations, allocations);
    assert_eq!(f.source.width(), 1206);
    assert!(!f.harness.renderer_frames(0).is_empty());
    let tablet = current_root;
    f.viewer.frame_updated();
    f.harness.draw(None);
    assert!(Rc::ptr_eq(&f.last_frame().root.expect("root"), &tablet));
    f.viewer.dispose();
}

/// ts: an Android phone turns its display smoothly between orientations on one viewer
#[test]
fn android_phone_turns_display_smoothly_between_orientations() {
    let open = resolve_device_shape(DeviceShapeOptions {
        platform: Some(DeviceShapePlatform::Android),
        portrait_aspect: 0.96,
        ..DeviceShapeOptions::default()
    });
    let mut f = fixture(FixtureOptions { profile: Some(open), ..FixtureOptions::default() });
    let scene = f.last_frame().scene_id;
    f.source.set_size(2076, 2152);
    f.viewer.set_screen(Some(DeviceScreen::new(2076.0, 2152.0, DeviceOrientationValue::LandscapeLeft)), None);
    f.viewer.frame_updated();
    f.harness.draw(Some(0.0));
    close(f.last_frame().display_angle.expect("angle"), 0.0, 1e-6, "0ms");
    f.harness.draw(Some(225.0));
    close(f.last_frame().display_angle.expect("angle"), -PI / 4.0, 1e-6, "225ms");
    f.harness.draw(Some(450.0));
    close(f.last_frame().display_angle.expect("angle"), -PI / 2.0, 1e-6, "450ms");
    assert_eq!(f.last_frame().scene_id, scene);
    f.source.set_size(1080, 2424);
    f.viewer.set_screen(
        Some(DeviceScreen::new(1080.0, 2424.0, DeviceOrientationValue::Portrait)),
        Some(&ANDROID_PHONE_SHAPE),
    );
    f.viewer.frame_updated();
    f.harness.draw(Some(450.0));
    close(f.last_frame().display_angle.expect("angle"), -PI / 2.0, 1e-6, "450ms again");
    f.harness.draw(Some(675.0));
    close(f.last_frame().display_angle.expect("angle"), -PI / 4.0, 1e-6, "675ms");
    f.harness.draw(Some(900.0));
    close(f.last_frame().display_angle.expect("angle"), 0.0, 1e-6, "900ms");
    assert!(!f.harness.renderer_frames(0).is_empty());
    f.viewer.dispose();
}

/// ts: an Android fold animates its hinge on one scene, through an encoder resize
#[test]
fn android_fold_animates_hinge_on_one_scene_through_resize() {
    let open = resolve_device_shape(DeviceShapeOptions {
        platform: Some(DeviceShapePlatform::Android),
        portrait_aspect: 0.96,
        ..DeviceShapeOptions::default()
    });
    let mut f = fixture(FixtureOptions { profile: Some(open), ..FixtureOptions::default() });
    f.viewer.set_fold_angle(Some(180.0));
    f.harness.draw(Some(0.0));
    let shell = f.last_frame().root.expect("root");
    let moving = shell.children()[0].children()[0].clone();
    f.viewer.set_fold_angle(Some(0.0));
    f.harness.draw(Some(425.0));
    close(moving.rotation_y(), PI / 2.0, 1e-6, "mid fold");
    f.source.set_size(1080, 2424);
    f.viewer.set_screen(
        Some(DeviceScreen::new(1080.0, 2424.0, DeviceOrientationValue::Portrait)),
        Some(&ANDROID_PHONE_SHAPE),
    );
    f.viewer.frame_updated();
    f.harness.draw(Some(850.0));
    close(moving.rotation_y(), PI, 1e-6, "closed");
    assert!(Rc::ptr_eq(&f.last_frame().root.expect("root"), &shell));
    f.viewer.dispose();
}

/// ts: the fold body takes a landscape inner display's width and keeps it through the cover frame
#[test]
fn fold_body_takes_landscape_inner_width_through_cover_frame() {
    let open = resolve_device_shape(DeviceShapeOptions {
        platform: Some(DeviceShapePlatform::Android),
        portrait_aspect: 0.83,
        ..DeviceShapeOptions::default()
    });
    let mut f = fixture(FixtureOptions { profile: Some(open), ..FixtureOptions::default() });
    f.viewer.set_fold_angle(Some(180.0));
    f.harness.draw(Some(0.0));
    let portrait_width = f.last_frame().root.expect("root").bounding_box().get_size().x;
    f.source.set_size(2208, 1840);
    f.viewer.set_screen(Some(DeviceScreen::new(2208.0, 1840.0, DeviceOrientationValue::Portrait)), None);
    f.viewer.frame_updated();
    f.harness.draw(Some(10.0));
    let landscape = f.last_frame().root.expect("root");
    let landscape_width = landscape.bounding_box().get_size().x;
    assert!(landscape_width / portrait_width > 1.15, "{landscape_width} / {portrait_width}");
    f.source.set_size(1080, 2092);
    f.viewer.set_screen(
        Some(DeviceScreen::new(1080.0, 2092.0, DeviceOrientationValue::Portrait)),
        Some(&ANDROID_PHONE_SHAPE),
    );
    f.viewer.frame_updated();
    f.harness.draw(Some(20.0));
    assert!(Rc::ptr_eq(&f.last_frame().root.expect("root"), &landscape));
    f.viewer.dispose();
}

/// ts: the inner display shape is learned before fold mode and survives a rotated cover frame
#[test]
fn inner_shape_learned_before_fold_mode_survives_rotated_cover() {
    let mut f = fixture(FixtureOptions { profile: Some(&ANDROID_PHONE_SHAPE), ..FixtureOptions::default() });
    f.source.set_size(2208, 1840);
    f.viewer.set_screen(Some(DeviceScreen::new(2208.0, 1840.0, DeviceOrientationValue::Portrait)), None);
    f.viewer.frame_updated();
    f.harness.draw(Some(0.0));
    f.viewer.set_fold_angle(Some(180.0));
    f.harness.draw(Some(10.0));
    let landscape = f.last_frame().root.expect("root");
    let size = landscape.bounding_box().get_size();
    assert!(size.x / size.y > 1.1, "aspect {}", size.x / size.y);
    f.source.set_size(2092, 1080);
    f.viewer.set_screen(Some(DeviceScreen::new(2092.0, 1080.0, DeviceOrientationValue::LandscapeLeft)), None);
    f.viewer.frame_updated();
    f.harness.draw(Some(20.0));
    assert!(Rc::ptr_eq(&f.last_frame().root.expect("root"), &landscape));
    f.viewer.dispose();
}

/// ts: an unfinished hinge turn retargets from the angle on screen
#[test]
fn unfinished_hinge_turn_retargets_from_visible_angle() {
    let mut f = fixture(FixtureOptions { profile: Some(&ANDROID_PHONE_SHAPE), ..FixtureOptions::default() });
    f.viewer.set_fold_angle(Some(180.0));
    f.harness.draw(Some(0.0));
    let moving = f.last_frame().root.expect("root").children()[0].children()[0].clone();
    f.viewer.set_fold_angle(Some(0.0));
    f.harness.draw(Some(200.0));
    let visible = moving.rotation_y();
    f.viewer.set_fold_angle(Some(180.0));
    f.harness.draw(Some(200.0));
    close(moving.rotation_y(), visible, 1e-6, "retarget start");
    f.harness.draw(Some(1050.0));
    close(moving.rotation_y(), 0.0, 1e-6, "retarget end");
    f.viewer.dispose();
}

/// ts: with Reduce Motion a fold lands at once
#[test]
fn reduce_motion_fold_lands_at_once() {
    let mut f =
        fixture(FixtureOptions { profile: Some(&ANDROID_PHONE_SHAPE), reduced: true, ..FixtureOptions::default() });
    f.viewer.set_fold_angle(Some(180.0));
    f.harness.draw(Some(0.0));
    let moving = f.last_frame().root.expect("root").children()[0].children()[0].clone();
    f.viewer.set_fold_angle(Some(0.0));
    f.harness.draw(Some(16.0));
    close(moving.rotation_y(), PI, 1e-6, "closed at once");
    assert_eq!(f.harness.pending_frames(), 0);
    f.viewer.dispose();
}

/// ts: an orbit springs back toward the screen, a captured touch freezes it, and rendering stops at rest
#[test]
fn orbit_springs_back_captured_touch_freezes_and_rendering_stops() {
    let mut f = fixture(FixtureOptions::default());
    let initial_yaw = f.last_frame().yaw.expect("yaw");
    f.viewer.set_interaction_active(true, InteractionMode::Orbit);
    f.viewer.orbit(0.8, 0.4);
    f.harness.draw(Some(80.0));
    let dragged = f.last_frame();
    assert!((dragged.yaw.expect("yaw") - initial_yaw).abs() > 0.05);
    f.viewer.set_interaction_active(false, InteractionMode::Orbit);
    f.harness.draw(Some(160.0));
    f.viewer.set_interaction_active(true, InteractionMode::Touch);
    f.harness.draw(Some(180.0));
    let captured = f.last_frame();
    f.viewer.orbit(1.0, 1.0);
    f.viewer.frame_updated();
    f.harness.draw(Some(1000.0));
    assert_eq!(f.last_frame().yaw, captured.yaw);
    assert_eq!(f.last_frame().camera.position.z, captured.camera.position.z);
    assert_eq!(f.harness.pending_frames(), 0);
    f.viewer.set_interaction_active(false, InteractionMode::Touch);
    f.harness.settle_default();
    assert_eq!(f.harness.pending_frames(), 0);
    assert!(f.last_frame().yaw.expect("yaw").abs() <= PI / 3.0 + 1e-6);
    assert!(Rc::ptr_eq(&f.last_frame().root.expect("root"), &dragged.root.expect("root")));
    f.viewer.dispose();
}

/// ts: Restore 3D view returns to a square front view at the fitted distance
#[test]
fn restore_3d_view_returns_to_square_front_view_and_fitted_distance() {
    let mut f = fixture(FixtureOptions::default());
    let front = f.last_frame();
    assert!(front.rotation.expect("rotation").angle_to(&Quaternion::IDENTITY) < 1e-6);
    f.viewer.orbit(0.8, 0.4);
    f.viewer.zoom_by(0.5);
    f.harness.draw(Some(80.0));
    assert!(f.last_frame().rotation.expect("rotation").angle_to(&front.rotation.expect("rotation")) > 0.05);
    f.viewer.reset_pose();
    f.harness.settle_default();
    assert!(f.last_frame().rotation.expect("rotation").angle_to(&Quaternion::IDENTITY) < 1e-6);
    close(f.last_frame().camera.position.z, front.camera.position.z, 1e-6, "distance");
    f.viewer.dispose();
}

/// ts: pinch zoom moves the camera logarithmically within its limits
#[test]
fn pinch_zoom_moves_camera_logarithmically_within_limits() {
    let mut f = fixture(FixtureOptions::default());
    let fitted = f.last_frame().camera.position.z;
    f.viewer.zoom_by(0.4);
    f.harness.draw(None);
    close(f.last_frame().camera.position.z, fitted * (-0.4f64).exp(), 1e-6, "0.4");
    f.viewer.zoom_by(10.0);
    f.harness.draw(None);
    close(f.last_frame().camera.position.z, fitted * (-PHONE_ZOOM_LIMITS.closer).exp(), 1e-6, "closer");
    f.viewer.zoom_by(-10.0);
    f.harness.draw(None);
    close(f.last_frame().camera.position.z, fitted * PHONE_ZOOM_LIMITS.farther.exp(), 1e-6, "farther");
    f.viewer.zoom_by(f64::NAN);
    f.harness.draw(None);
    close(f.last_frame().camera.position.z, fitted * PHONE_ZOOM_LIMITS.farther.exp(), 1e-6, "nan");
    f.viewer.dispose();
}

/// ts: a hardware model replaces the family body in place and survives rotation and resolution changes
#[test]
fn hardware_model_replaces_family_body_and_survives_rotation_resolution() {
    let mut f = fixture(FixtureOptions::default());
    f.viewer.orbit(0.05, 0.0);
    f.harness.draw(Some(40.0));
    let family_root = f.last_frame().root.expect("root");
    let allocations = f.state().allocations;
    f.viewer.set_model(Some(DeviceModelId::IphonePro));
    f.harness.draw(Some(60.0));
    let model_root = f.last_frame().root.expect("root");
    assert!(!Rc::ptr_eq(&model_root, &family_root));
    assert!(model_root.get_object_by_name("device-screen").is_some());
    assert_eq!(f.state().allocations, allocations);
    let mut geometries: Vec<aiden_devices::device_3d::Geometry> = Vec::new();
    model_root.traverse(&mut |object| {
        if let Some(geometry) = object.geometry()
            && !geometries.iter().any(|existing| existing.same(&geometry))
        {
            geometries.push(geometry);
        }
    });
    f.source.set_size(2622, 1206);
    f.viewer.set_screen(Some(DeviceScreen::new(2622.0, 1206.0, DeviceOrientationValue::LandscapeLeft)), None);
    f.viewer.frame_updated();
    f.harness.draw(Some(80.0));
    f.source.set_size(2412, 1110);
    f.viewer.frame_updated();
    f.harness.draw(Some(100.0));
    assert!(Rc::ptr_eq(&f.last_frame().root.expect("root"), &model_root));
    assert!(geometries.iter().all(|geometry| !geometry.is_disposed()));
    f.viewer.set_model(Some(DeviceModelId::IphoneDuo));
    f.harness.draw(Some(120.0));
    assert!(f.last_frame().root.expect("root").get_object_by_name("device-screen").is_none());
    assert!(geometries.iter().all(|geometry| geometry.is_disposed()));
    f.viewer.dispose();
}

/// ts: a lost context or a failed render falls back once and stops drawing
#[test]
fn lost_context_or_failed_render_falls_back_once_and_stops() {
    let mut f = fixture(FixtureOptions::default());
    f.harness.renderer_mutate(0, |state| state.fail_next_render = true);
    f.viewer.orbit(0.1, 0.0);
    f.harness.draw(Some(20.0));
    assert_eq!(f.unavailable(), 1);
    f.canvas.dispatch_context_lost();
    f.viewer.frame_updated();
    f.harness.draw(Some(40.0));
    assert_eq!(f.unavailable(), 1);
    assert_eq!(f.harness.pending_frames(), 0);
    f.viewer.dispose();
}

/// ts: capturing the framed device draws the current pose and returns an image
#[test]
fn capturing_framed_device_draws_pose_and_returns_image() {
    let mut f = fixture(FixtureOptions { model: Some(DeviceModelId::IphonePro), ..FixtureOptions::default() });
    let frames = f.harness.frame_count(0);
    let image = f.viewer.capture().expect("image");
    assert_eq!(image.mime_type(), "image/png");
    assert_eq!(f.harness.frame_count(0), frames + 1);
    f.viewer.dispose();
    assert!(f.viewer.capture().is_none());
}

/// Rust-only: the first body is lit before any model swaps in, by every light of the rig.
#[test]
fn family_body_is_lit_by_the_whole_rig_from_its_first_frame() {
    let mut f = fixture(FixtureOptions::default());
    let frame = f.last_frame();
    assert_eq!(frame.ambient, if frame.environment_present { 0.6 } else { 2.4 });
    let rig: Vec<(u32, f64, f64)> =
        frame.lights.iter().map(|light| (light.color, light.intensity, light.position.z)).collect();
    assert_eq!(rig, [(0xffffff, 3.2, 5.0), (0xffffff, 2.2, -3.0), (0xc7dcff, 1.2, -4.0)]);
    f.viewer.dispose();
}
