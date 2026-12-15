//! port-of: renderer/lib/device-3d/duo-viewer.test.ts

use std::cell::{Cell, RefCell};
use std::f64::consts::PI;
use std::rc::Rc;

use aiden_devices::client::{DeviceScreen, DuoPose};
use aiden_devices::device_3d::{
    CanvasImage, DUO_BLANK_PROBE_MS, DUO_HANDOFF_TIMEOUT_MS, DuoViewer, DuoViewerOptions, Euler, EulerOrder, Material,
    NodeExt, NodeRef, Quaternion, SourceCanvas, Vec3, create_group, create_mesh, material_ref, plane_geometry,
};
use aiden_devices::shared::DeviceOrientationValue;

use crate::device_3d_test_support::{RecordedFrame, TestHarness};

fn close(actual: f64, expected: f64, epsilon: f64, label: &str) {
    assert!((actual - expected).abs() <= epsilon, "{label} {actual} is not within {epsilon} of {expected}");
}

fn cover(orientation: DeviceOrientationValue) -> DeviceScreen {
    let mut screen = DeviceScreen::new(1398.0, 2034.0, orientation);
    screen.screen_id = Some(1.0);
    screen
}
fn inner(orientation: DeviceOrientationValue) -> DeviceScreen {
    let mut screen = DeviceScreen::new(2007.0, 2853.0, orientation);
    screen.screen_id = Some(3.0);
    screen
}

fn asset() -> NodeRef {
    let group = create_group("");
    let material = || material_ref(Material::new("", 0xffffff));
    for (leaf_name, names) in
        [("left-half", &["cover-display", "inner-display-left"][..]), ("right-half", &["inner-display-right"][..])]
    {
        let leaf = create_group(leaf_name);
        for display in names {
            let geometry = plane_geometry(1.0, 2.0, 1, 1);
            if *display == "cover-display" {
                geometry.rotate_y(PI);
            }
            let x = if *display == "inner-display-right" { 0.5 } else { -0.5 };
            let z = if *display == "cover-display" { -0.05 } else { 0.05 };
            geometry.translate(x, 0.0, z);
            let mesh = create_mesh(display, geometry, material());
            leaf.add(&mesh);
        }
        group.add(&leaf);
    }
    group
}

struct Fixture {
    harness: TestHarness,
    viewer: DuoViewer,
    loaded: NodeRef,
    orientations: Rc<RefCell<Vec<DeviceOrientationValue>>>,
    unavailable: Rc<Cell<usize>>,
}

#[derive(Default)]
struct FixtureOptions {
    reduced: Option<bool>,
    on_panel_requested: Option<Rc<RefCell<Vec<u32>>>>,
    blank_probe: bool,
    procedural: bool,
}

fn fixture(options: FixtureOptions) -> Fixture {
    let harness = TestHarness::new(options.reduced.unwrap_or(true), options.blank_probe);
    let orientations = Rc::new(RefCell::new(Vec::<DeviceOrientationValue>::new()));
    let orientations_clone = orientations.clone();
    let unavailable = Rc::new(Cell::new(0usize));
    let unavailable_clone = unavailable.clone();
    let loaded = asset();
    let loaded_clone = loaded.clone();
    let build_model: Option<Rc<dyn Fn() -> NodeRef>> =
        if options.procedural { None } else { Some(Rc::new(move || loaded_clone.clone())) };
    let panels_for_cb = options.on_panel_requested.clone();
    let viewer = DuoViewer::new(DuoViewerOptions {
        canvas: harness.canvas(),
        sources: [SourceCanvas::new(1398, 2034), SourceCanvas::new(2007, 2853)],
        on_unavailable: Box::new(move || unavailable_clone.set(unavailable_clone.get() + 1)),
        on_panel_requested: panels_for_cb
            .map(|panels| Box::new(move |panel: u32| panels.borrow_mut().push(panel)) as Box<dyn FnMut(u32)>),
        on_orientation_requested: Some(Box::new(move |orientation| {
            orientations_clone.borrow_mut().push(orientation);
        })),
        build_model,
        asset: None,
        load_model: None,
        on_model_error: None,
        runtime: harness.runtime(),
    })
    .expect("duo viewer");
    Fixture { harness, viewer, loaded, orientations, unavailable }
}

impl Fixture {
    fn last_frame(&self) -> RecordedFrame {
        self.harness.last_frame(0)
    }
    fn wait(&self, ms: f64) {
        self.harness.set_now(self.harness.now() + ms);
    }
    fn normal_of(&self, name: &str) -> Vec3 {
        let mesh = self.loaded.get_object_by_name(name).expect(name);
        self.loaded.update_world();
        let geometry = mesh.geometry().expect("geometry");
        let n = geometry.get_normal(0).expect("normal");
        let mut vector = Vec3::new(n[0], n[1], n[2]);
        let matrix = mesh.borrow().matrix_world;
        matrix.transform_direction(&mut vector);
        vector
    }
}

fn upright() -> Quaternion {
    Quaternion::from_euler(&Euler::with_order(0.0, PI / 2.0, 0.0, EulerOrder::Yxz))
}

fn press(f: &mut Fixture, angle: f64, configs: &[(DeviceOrientationValue, u32)]) {
    f.viewer.set_hinge_preview(Some(angle), false);
    for (index, (orientation, screen_id)) in configs.iter().enumerate() {
        let mut screen = if *screen_id == 1 { cover(*orientation) } else { inner(*orientation) };
        screen.hinge_pose = None;
        screen.hinge_angle = Some(angle);
        f.viewer.set_screen(Some(screen));
        if index == 0 {
            f.viewer.set_hinge_preview(None, false);
        }
        f.harness.draw(None);
    }
    f.wait(5000.0);
    f.harness.draw(None);
    f.harness.draw(None);
}

/// ts: resize coalesces with the redraw, the renderer and scene persist, and an idle view schedules nothing
#[test]
fn resize_coalesces_scene_persists_idle_schedules_nothing() {
    let mut f = fixture(FixtureOptions::default());
    let mut screen = cover(DeviceOrientationValue::Portrait);
    screen.hinge_angle = Some(0.0);
    f.viewer.set_screen(Some(screen));
    f.viewer.resize(500.0, 700.0, 2.0);
    f.harness.draw(None);
    let scene = f.last_frame().scene_id;
    f.viewer.resize(450.0, 700.0, 2.0);
    f.viewer.resize(400.0, 700.0, 2.0);
    f.viewer.orbit(0.1, 0.04);
    assert!(!f.harness.renderer_state(0).blank);
    assert_eq!(f.harness.renderer_state(0).allocations, 1);
    assert_eq!(f.harness.pending_frames(), 1);
    f.harness.draw(None);
    assert_eq!(f.harness.renderer_state(0).allocations, 2);
    assert_eq!(f.last_frame().scene_id, scene);
    assert!(!f.harness.renderer_frames(0).is_empty());
    f.wait(1000.0);
    f.harness.draw(None);
    f.harness.draw(None);
    assert_eq!(f.harness.pending_frames(), 0);
    let mut handles: Vec<aiden_devices::device_3d::Geometry> = Vec::new();
    f.loaded.traverse(&mut |node| {
        if let Some(geometry) = node.geometry()
            && !handles.iter().any(|existing| existing.same(&geometry))
        {
            handles.push(geometry);
        }
    });
    f.viewer.dispose();
    f.viewer.dispose();
    assert_eq!(handles.len(), 3);
    assert!(handles.iter().all(|geometry| geometry.is_disposed()));
    assert!(f.harness.renderer_state(0).disposed);
    assert_eq!(f.harness.environments_disposed(), 1);
    assert_eq!(f.harness.pending_frames(), 0);
}

/// ts: a release view survives an app that locks orientation, freezes during contact, and stops drawing
#[test]
fn release_view_survives_locked_orientation_and_freezes_during_contact() {
    let mut f = fixture(FixtureOptions::default());
    let mut screen = cover(DeviceOrientationValue::Portrait);
    screen.hinge_angle = Some(0.0);
    f.viewer.set_screen(Some(screen));
    f.viewer.resize(500.0, 700.0, 2.0);
    f.harness.draw(None);
    let initial = f.last_frame().rotation.expect("rotation");
    f.viewer.set_interaction_active(true, Some(aiden_devices::device_3d::InteractionMode::Orbit));
    f.viewer.orbit(0.0, PI / 3.0);
    f.harness.draw(None);
    let held = f.last_frame().rotation.expect("rotation");
    f.harness.set_now(1000.0);
    f.viewer.frame_updated(1, None);
    f.harness.draw(None);
    assert!(f.last_frame().rotation.expect("rotation").angle_to(&held) < 1e-6);
    assert_eq!(f.orientations.borrow().len(), 0);
    f.viewer.set_interaction_active(false, Some(aiden_devices::device_3d::InteractionMode::Orbit));
    f.harness.draw(None);
    assert_eq!(f.orientations.borrow().len(), 1);
    let chosen = f.last_frame().rotation.expect("rotation");
    assert!(chosen.angle_to(&initial) > 1.0);
    f.viewer.set_screen(Some(screen));
    f.harness.draw(None);
    assert!(f.last_frame().rotation.expect("rotation").angle_to(&chosen) < 1e-6);
    assert_eq!(f.harness.pending_frames(), 0);
    f.viewer.reset_pose();
    f.harness.draw(None);
    let orientations = f.orientations.borrow().clone();
    assert_eq!(orientations, vec![orientations[0], DeviceOrientationValue::Portrait]);
    f.viewer.set_screen(Some(screen));
    f.harness.draw(None);
    assert_eq!(f.harness.pending_frames(), 0);
    f.viewer.dispose();
}

/// ts: a hinge transition settles after a throttled frame instead of stretching time
#[test]
fn hinge_transition_settles_after_throttled_frame() {
    let mut f = fixture(FixtureOptions { reduced: Some(false), ..FixtureOptions::default() });
    f.viewer.resize(400.0, 700.0, 2.0);
    let mut cover_screen = cover(DeviceOrientationValue::Portrait);
    cover_screen.hinge_angle = Some(0.0);
    f.viewer.set_screen(Some(cover_screen));
    f.harness.draw(None);
    let mut inner_screen = inner(DeviceOrientationValue::Portrait);
    inner_screen.hinge_angle = Some(180.0);
    f.viewer.set_screen(Some(inner_screen));
    f.wait(1000.0);
    f.harness.draw(None);
    f.harness.draw(None);
    assert_eq!(f.harness.pending_frames(), 0);
    f.viewer.dispose();
}

/// ts: a display handed off by native rotation is faced without another sensor rotation
#[test]
fn display_handed_off_by_native_rotation_faced_without_rotation() {
    let mut f = fixture(FixtureOptions::default());
    f.viewer.resize(500.0, 700.0, 2.0);
    let mut inner_screen = inner(DeviceOrientationValue::Portrait);
    inner_screen.hinge_angle = Some(90.0);
    f.viewer.set_screen(Some(inner_screen));
    f.harness.draw(None);
    f.viewer.set_interaction_active(true, Some(aiden_devices::device_3d::InteractionMode::Orbit));
    f.viewer.orbit(0.0, PI / 6.0);
    f.viewer.set_interaction_active(false, Some(aiden_devices::device_3d::InteractionMode::Orbit));
    f.harness.set_now(1000.0);
    f.harness.draw(None);
    assert_eq!(f.orientations.borrow().len(), 1);
    let mut cover_screen = cover(DeviceOrientationValue::LandscapeLeft);
    cover_screen.hinge_angle = Some(90.0);
    f.viewer.set_screen(Some(cover_screen));
    f.harness.draw(None);
    f.harness.draw(None);
    assert!(f.normal_of("cover-display").z > 0.45);
    assert_eq!(f.orientations.borrow().len(), 1);
    assert_eq!(f.harness.pending_frames(), 0);
    f.viewer.dispose();
}

/// ts: fold buttons present a book, a tablet and an upright closed phone, centred on the hinge
#[test]
fn fold_buttons_present_book_tablet_and_upright_closed_phone() {
    use DeviceOrientationValue::{LandscapeLeft, Portrait};
    let mut f = fixture(FixtureOptions { reduced: Some(false), ..FixtureOptions::default() });
    f.viewer.resize(500.0, 700.0, 2.0);
    let inner_facing = |f: &Fixture, minimum: f64| {
        for name in ["inner-display-left", "inner-display-right"] {
            assert!(f.normal_of(name).z > minimum, "{name}");
        }
    };
    let close_upright = |f: &mut Fixture| {
        press(f, 0.0, &[(LandscapeLeft, 3), (Portrait, 1)]);
        assert!(f.last_frame().rotation.expect("rotation").angle_to(&upright()) < 1e-5);
    };
    let mut inner_screen = inner(LandscapeLeft);
    inner_screen.hinge_angle = Some(180.0);
    f.viewer.set_screen(Some(inner_screen));
    f.harness.draw(None);
    close_upright(&mut f);
    press(
        &mut f,
        90.0,
        &[(Portrait, 1), (LandscapeLeft, 1), (LandscapeLeft, 3), (LandscapeLeft, 1), (LandscapeLeft, 3)],
    );
    inner_facing(&f, 0.45);
    press(&mut f, 180.0, &[(LandscapeLeft, 3)]);
    inner_facing(&f, 0.99);
    press(&mut f, 90.0, &[(LandscapeLeft, 3)]);
    inner_facing(&f, 0.45);
    close_upright(&mut f);
    assert_eq!(f.orientations.borrow().len(), 0);
    f.viewer.dispose();
}

/// ts: a fold button eases the hinge while a pinch follows the fingers
#[test]
fn fold_button_eases_hinge_while_pinch_follows_fingers() {
    let mut f = fixture(FixtureOptions { reduced: Some(false), ..FixtureOptions::default() });
    f.viewer.resize(500.0, 700.0, 2.0);
    let mut screen = inner(DeviceOrientationValue::LandscapeLeft);
    screen.hinge_angle = Some(180.0);
    f.viewer.set_screen(Some(screen));
    f.harness.draw(None);
    let leaf = f.loaded.get_object_by_name("left-half").expect("left-half");
    let half = ((180.0 - 90.0) * PI) / 360.0;
    f.viewer.set_hinge_preview(Some(90.0), false);
    f.wait(16.0);
    f.harness.draw(None);
    assert!(leaf.rotation_y() > 0.0 && leaf.rotation_y() < half * 0.9);
    f.wait(1000.0);
    f.harness.draw(None);
    close(leaf.rotation_y(), half, 1e-4, "eased");
    f.viewer.set_hinge_preview(Some(30.0), true);
    close(leaf.rotation_y(), ((180.0 - 30.0) * PI) / 360.0, 1e-6, "pinch");
    f.viewer.dispose();
}

/// ts: native cover readback for ${hingePose} faces the cover
#[test]
fn native_cover_readback_faces_the_cover() {
    for (hinge_pose, angle) in [(DuoPose::Book, 90.0), (DuoPose::Laptop, 90.0), (DuoPose::Open, 180.0)] {
        let mut f = fixture(FixtureOptions::default());
        f.viewer.resize(500.0, 700.0, 2.0);
        let mut screen = cover(DeviceOrientationValue::LandscapeLeft);
        screen.hinge_angle = Some(angle);
        screen.hinge_pose = Some(hinge_pose);
        f.viewer.set_screen(Some(screen));
        f.harness.draw(None);
        f.harness.draw(None);
        assert!(f.normal_of("cover-display").z > 0.45, "{hinge_pose:?}");
        f.viewer.dispose();
    }
}

/// ts: orbits stay framed across folds and the fit follows the current assembly
#[test]
fn orbits_stay_framed_across_folds() {
    let mut f = fixture(FixtureOptions::default());
    f.viewer.resize(380.0, 620.0, 2.0);
    f.viewer.reset_pose();
    f.viewer.set_interaction_active(true, Some(aiden_devices::device_3d::InteractionMode::Orbit));
    let mut nearest = f64::INFINITY;
    let mut farthest: f64 = 0.0;
    for hinge_angle in [0.0, 30.0, 90.0, 127.0, 180.0] {
        let mut screen = inner(DeviceOrientationValue::Portrait);
        screen.hinge_angle = Some(hinge_angle);
        f.viewer.set_screen(Some(screen));
        for turn in 0..16 {
            f.viewer.orbit(0.1, if turn % 2 == 1 { -0.08 } else { 0.08 });
            f.harness.draw(None);
            let frame = f.last_frame();
            let bounds = frame.bounds.expect("bounds");
            let centre = frame.camera.project(bounds.get_center());
            assert!(centre.x.abs() < 0.18 && centre.y.abs() < 0.18, "centre {centre:?}");
            for root in &frame.scene_nodes {
                root.traverse(&mut |object| {
                    if let Some(geometry) = object.geometry() {
                        let matrix = object.borrow().matrix_world;
                        for position in geometry.positions() {
                            let world = matrix.applied_to_vec3(Vec3::new(position[0], position[1], position[2]));
                            let point = frame.camera.project(world);
                            assert!(point.x.abs() < 1.0 && point.y.abs() < 1.0, "vertex out of view");
                        }
                    }
                });
            }
            nearest = nearest.min(frame.camera.position.z);
            farthest = farthest.max(frame.camera.position.z);
        }
    }
    assert!(farthest > nearest);
    f.viewer.dispose();
}

/// ts: a pinch on a laptop keeps the lid still and blocks input until the device confirms
#[test]
fn pinch_on_laptop_keeps_lid_still_and_blocks_input() {
    let mut f = fixture(FixtureOptions::default());
    f.viewer.resize(500.0, 700.0, 2.0);
    let mut screen = inner(DeviceOrientationValue::LandscapeLeft);
    screen.width = 2853.0;
    screen.height = 2007.0;
    screen.hinge_angle = Some(90.0);
    screen.hinge_pose = Some(DuoPose::Laptop);
    f.viewer.set_screen(Some(screen));
    f.harness.draw(None);
    let lid = f.loaded.get_object_by_name("right-half").expect("right-half");
    f.loaded.update_world();
    let presentation = lid.world_quaternion();
    for value in [127.0, 50.0, 170.0] {
        f.viewer.set_hinge_preview(Some(value), true);
        f.harness.draw(None);
        let left = f.loaded.get_object_by_name("left-half").expect("left-half");
        close(left.rotation_y(), ((180.0 - value) * PI) / 360.0, 1e-6, "hinge");
        f.loaded.update_world();
        assert!(lid.world_quaternion().angle_to(&presentation) < 1e-5, "lid moved");
        assert_eq!(f.viewer.screen_point(0.5, 0.5, false), None);
        let mut next = inner(DeviceOrientationValue::Portrait);
        next.hinge_angle = Some(value);
        next.hinge_pose = None;
        f.viewer.set_screen(Some(next));
        f.harness.draw(None);
        f.loaded.update_world();
        assert!(lid.world_quaternion().angle_to(&presentation) < 1e-5, "lid moved on confirm");
    }
    f.viewer.set_hinge_preview(None, true);
    f.harness.draw(None);
    assert_eq!(f.harness.pending_frames(), 0);
    f.loaded.update_world();
    assert!(lid.world_quaternion().angle_to(&presentation) < 1e-5);
    f.viewer.dispose();
}

/// ts: duplicate native configurations do not restart an animated preset
#[test]
fn duplicate_native_configurations_do_not_restart_preset() {
    let mut f = fixture(FixtureOptions { reduced: Some(false), ..FixtureOptions::default() });
    f.viewer.resize(400.0, 700.0, 2.0);
    let mut cover_screen = cover(DeviceOrientationValue::Portrait);
    cover_screen.hinge_angle = Some(0.0);
    cover_screen.hinge_pose = Some(DuoPose::Closed);
    f.viewer.set_screen(Some(cover_screen));
    f.harness.draw(None);
    let mut next = inner(DeviceOrientationValue::Portrait);
    next.hinge_angle = Some(180.0);
    next.hinge_pose = Some(DuoPose::Open);
    f.viewer.set_screen(Some(next));
    f.wait(1000.0);
    f.viewer.set_screen(Some(next));
    f.harness.draw(None);
    f.wait(1000.0);
    f.harness.draw(None);
    f.harness.draw(None);
    assert_eq!(f.harness.pending_frames(), 0);
    f.viewer.dispose();
}

/// ts: Tent stands on both edges when the cover reads it back
#[test]
fn tent_stands_on_both_edges_when_cover_reads_back() {
    let mut f = fixture(FixtureOptions::default());
    f.viewer.resize(500.0, 700.0, 2.0);
    let mut screen = cover(DeviceOrientationValue::Portrait);
    screen.hinge_angle = Some(80.0);
    screen.hinge_pose = Some(DuoPose::Tent);
    f.viewer.set_screen(Some(screen));
    f.harness.draw(None);
    f.harness.draw(None);
    f.loaded.update_world();
    for (name, outward) in [("left-half", -1.0), ("right-half", 1.0)] {
        let leaf = f.loaded.get_object_by_name(name).expect(name);
        let down = Vec3::new(outward, 0.0, 0.0).apply_quaternion_copy(&leaf.world_quaternion());
        assert!(down.y < -0.4, "{name} down.y {}", down.y);
    }
    f.viewer.dispose();
}

/// ts: a separate rotation leaves Laptop and Tent and stands a closed device upright after hinge edits
#[test]
fn separate_rotation_leaves_laptop_and_tent_and_stands_closed_upright() {
    let mut f = fixture(FixtureOptions::default());
    f.viewer.resize(500.0, 700.0, 2.0);
    f.viewer.reset_pose();
    for hinge_pose in [DuoPose::Laptop, DuoPose::Tent] {
        let mut screen = cover(DeviceOrientationValue::LandscapeLeft);
        screen.hinge_angle = Some(90.0);
        screen.hinge_pose = Some(hinge_pose);
        f.viewer.set_screen(Some(screen));
        f.harness.draw(None);
        f.viewer.set_hinge_preview(Some(0.0), false);
        let mut closed = cover(DeviceOrientationValue::LandscapeLeft);
        closed.hinge_angle = Some(0.0);
        closed.hinge_pose = None;
        f.viewer.set_screen(Some(closed));
        f.viewer.set_hinge_preview(None, false);
        f.harness.draw(None);
        f.viewer.cancel_input();
        let mut portrait = cover(DeviceOrientationValue::Portrait);
        portrait.hinge_angle = Some(0.0);
        portrait.hinge_pose = None;
        f.viewer.set_screen(Some(portrait));
        f.harness.draw(None);
        assert!(f.last_frame().rotation.expect("rotation").angle_to(&upright()) < 1e-5, "{hinge_pose:?}");
        let bounds = f.last_frame().bounds.expect("bounds");
        assert!(bounds.max.y - bounds.min.y > bounds.max.x - bounds.min.x);
    }
    f.viewer.dispose();
}

/// ts: snapping onto the other display asks the device to flip once and keeps the chosen view on readback
#[test]
fn snapping_onto_other_display_asks_flip_once() {
    let panels = Rc::new(RefCell::new(Vec::<u32>::new()));
    let mut f = fixture(FixtureOptions { on_panel_requested: Some(panels.clone()), ..FixtureOptions::default() });
    f.viewer.resize(500.0, 700.0, 2.0);
    let mut open = inner(DeviceOrientationValue::Portrait);
    open.hinge_angle = Some(90.0);
    open.supports_physical_orientation = Some(true);
    f.viewer.set_screen(Some(open));
    f.harness.draw(None);
    f.viewer.set_interaction_active(true, Some(aiden_devices::device_3d::InteractionMode::Orbit));
    f.viewer.orbit(PI / 3.0, 0.0);
    f.harness.draw(None);
    f.viewer.set_interaction_active(false, Some(aiden_devices::device_3d::InteractionMode::Orbit));
    f.harness.draw(None);
    assert_eq!(*panels.borrow(), vec![1]);
    assert_eq!(f.orientations.borrow().len(), 0);
    assert_eq!(f.viewer.screen_point(0.5, 0.5, false), None);
    let chosen = f.last_frame().rotation.expect("rotation");
    open.hinge_pose = None;
    f.viewer.set_screen(Some(open));
    f.harness.draw(None);
    assert!(f.last_frame().rotation.expect("rotation").angle_to(&chosen) < 1e-6);
    let mut cover_screen = cover(DeviceOrientationValue::Portrait);
    cover_screen.hinge_angle = Some(90.0);
    cover_screen.supports_physical_orientation = Some(true);
    f.viewer.set_screen(Some(cover_screen));
    f.harness.draw(None);
    assert!(f.last_frame().rotation.expect("rotation").angle_to(&chosen) < 1e-6);
    f.harness.advance_timers(DUO_HANDOFF_TIMEOUT_MS);
    assert_eq!(*panels.borrow(), vec![1]);
    assert_eq!(f.harness.pending_frames(), 0);
    f.viewer.set_interaction_active(true, Some(aiden_devices::device_3d::InteractionMode::Orbit));
    f.viewer.orbit(-PI / 3.0, 0.0);
    f.harness.draw(None);
    f.viewer.set_interaction_active(false, Some(aiden_devices::device_3d::InteractionMode::Orbit));
    f.harness.draw(None);
    assert_eq!(*panels.borrow(), vec![1, 3]);
    let reverse = f.last_frame().rotation.expect("rotation");
    f.viewer.set_screen(Some(open));
    f.harness.draw(None);
    assert!(f.last_frame().rotation.expect("rotation").angle_to(&reverse) < 1e-6);
    f.harness.advance_timers(DUO_HANDOFF_TIMEOUT_MS);
    f.harness.draw(None);
    assert_eq!(f.harness.pending_frames(), 0);
    assert_eq!(*panels.borrow(), vec![1, 3]);
    f.viewer.dispose();
}

/// ts: an unconfirmed flip rolls back to the native active display after five seconds
#[test]
fn unconfirmed_flip_rolls_back_after_five_seconds() {
    let panels = Rc::new(RefCell::new(Vec::<u32>::new()));
    let mut f = fixture(FixtureOptions { on_panel_requested: Some(panels.clone()), ..FixtureOptions::default() });
    f.viewer.resize(500.0, 700.0, 2.0);
    let mut open = inner(DeviceOrientationValue::Portrait);
    open.hinge_angle = Some(90.0);
    open.supports_physical_orientation = Some(true);
    f.viewer.set_screen(Some(open));
    f.harness.draw(None);
    f.viewer.set_interaction_active(true, Some(aiden_devices::device_3d::InteractionMode::Orbit));
    f.viewer.orbit(PI / 3.0, 0.0);
    f.harness.draw(None);
    f.viewer.set_interaction_active(false, Some(aiden_devices::device_3d::InteractionMode::Orbit));
    f.harness.draw(None);
    let unconfirmed = f.last_frame().rotation.expect("rotation");
    assert_eq!(*panels.borrow(), vec![1]);
    f.harness.advance_timers(DUO_HANDOFF_TIMEOUT_MS - 1.0);
    f.harness.draw(None);
    assert!(f.last_frame().rotation.expect("rotation").angle_to(&unconfirmed) < 1e-6);
    f.harness.advance_timers(1.0);
    f.harness.draw(None);
    assert!(f.last_frame().rotation.expect("rotation").angle_to(&unconfirmed) > 0.5);
    assert_eq!(*panels.borrow(), vec![1]);
    f.harness.settle_default();
    assert_eq!(f.harness.pending_frames(), 0);
    f.viewer.dispose();
}

/// ts: the elected primary frame wins during handoff and a stale fixed-panel feed never overwrites it
#[test]
fn elected_primary_frame_wins_during_handoff() {
    let mut f = fixture(FixtureOptions::default());
    let mut cover_screen = cover(DeviceOrientationValue::Portrait);
    cover_screen.hinge_angle = Some(90.0);
    f.viewer.set_screen(Some(cover_screen));
    let primary = CanvasImage::new(1398, 2034);
    f.viewer.frame_updated(1, Some(&primary));
    assert!(f.harness.drawn().last().is_some_and(|last| last.same(&primary)));
    let uploads = f.harness.drawn_len();
    f.viewer.frame_updated(1, None);
    assert_eq!(f.harness.drawn_len(), uploads);
    f.viewer.frame_updated(3, Some(&primary));
    assert_eq!(f.harness.drawn_len(), uploads);
    let mut other = cover_screen;
    other.width = 2007.0;
    other.height = 2853.0;
    other.screen_id = Some(3.0);
    f.viewer.set_screen(Some(other));
    let elected = CanvasImage::new(2007, 2853);
    f.viewer.frame_updated(3, Some(&elected));
    assert!(f.harness.drawn().last().is_some_and(|last| last.same(&elected)));
    f.viewer.set_screen(Some(cover_screen));
    f.viewer.frame_updated(1, None);
    assert!(f.harness.drawn_len() > uploads + 1);
    f.viewer.dispose();
}

/// ts: a fixed panel's shutdown blank is ignored only while its display is activating
#[test]
fn fixed_panel_shutdown_blank_ignored_while_activating() {
    let mut f = fixture(FixtureOptions { blank_probe: true, ..FixtureOptions::default() });
    let mut cover_screen = cover(DeviceOrientationValue::Portrait);
    cover_screen.hinge_angle = Some(0.0);
    f.viewer.set_screen(Some(cover_screen));
    let uploads = |f: &Fixture| f.harness.drawn().iter().filter(|entry| entry.width == 1398).count();
    f.viewer.frame_updated(1, None);
    let probed = uploads(&f);
    f.viewer.frame_updated(1, None);
    assert_eq!(uploads(&f), probed * 2, "no upload, only probes");
    f.wait(DUO_BLANK_PROBE_MS);
    f.viewer.frame_updated(1, None);
    assert_eq!(uploads(&f), probed * 2 + 1);
    f.viewer.dispose();
}

/// ts: a pinch over the ${face} half keeps the primary surface still through closure and reopening
#[test]
fn pinch_over_half_keeps_primary_surface_still() {
    for face in ["left", "right"] {
        let mut f = fixture(FixtureOptions::default());
        f.viewer.resize(500.0, 700.0, 2.0);
        let mut open = inner(DeviceOrientationValue::Portrait);
        open.hinge_angle = Some(180.0);
        open.hinge_pose = Some(DuoPose::Open);
        f.viewer.set_screen(Some(open));
        f.harness.draw(None);
        assert!(!f.viewer.begin_hinge(-1.0, -1.0));
        let leaf = f.loaded.get_object_by_name("right-half").expect("right-half");
        let mesh = f.loaded.get_object_by_name(&format!("inner-display-{face}")).expect("display");
        let center = mesh.geometry().expect("geometry").compute_bounding_box().get_center();
        f.loaded.update_world();
        let world = mesh.local_to_world(center);
        let frame = f.last_frame();
        let point = frame.camera.project(world);
        assert!(f.viewer.begin_hinge((point.x + 1.0) / 2.0, (1.0 - point.y) / 2.0));
        f.loaded.update_world();
        let orientation = leaf.world_quaternion();
        let partner = f.loaded.get_object_by_name("left-half").expect("left-half");
        let partner_start = partner.world_quaternion();
        for value in [150.0, 90.0, 30.0, 0.0, 30.0, 90.0, 180.0] {
            f.viewer.set_hinge_preview(Some(value), true);
            f.harness.draw(None);
            f.loaded.update_world();
            assert!(leaf.world_quaternion().angle_to(&orientation) < 1e-6);
            if value == 90.0 {
                assert!(partner.world_quaternion().angle_to(&partner_start) > 1.0);
            }
            let next = if value == 0.0 {
                let mut screen = cover(DeviceOrientationValue::Portrait);
                screen.hinge_angle = Some(value);
                screen.hinge_pose = None;
                screen
            } else {
                let mut screen = open;
                screen.hinge_angle = Some(value);
                screen.hinge_pose = None;
                screen
            };
            f.viewer.set_screen(Some(next));
            f.viewer.set_hinge_preview(None, true);
            f.harness.draw(None);
            f.viewer.set_screen(Some(next));
            f.harness.draw(None);
            f.loaded.update_world();
            assert!(leaf.world_quaternion().angle_to(&orientation) < 1e-6);
            assert_eq!(f.viewer.screen_point(0.5, 0.5, false), None);
            if value == 0.0 {
                let cover_mesh = f.loaded.get_object_by_name("cover-display").expect("cover");
                let center = cover_mesh.geometry().expect("geometry").compute_bounding_box().get_center();
                f.loaded.update_world();
                let world = cover_mesh.local_to_world(center);
                let hit = f.last_frame().camera.project(world);
                assert!(f.viewer.begin_hinge((hit.x + 1.0) / 2.0, (1.0 - hit.y) / 2.0));
            }
        }
        assert_eq!(f.orientations.borrow().len(), 0);
        f.harness.draw(None);
        assert_eq!(f.harness.pending_frames(), 0);
        f.viewer.dispose();
    }
}

/// ts: the procedural Duo opens, closes and accepts a touch once its display has a frame
#[test]
fn procedural_duo_opens_closes_and_accepts_touch() {
    let mut f = fixture(FixtureOptions { procedural: true, ..FixtureOptions::default() });
    f.viewer.resize(600.0, 600.0, 1.0);
    let mut open = inner(DeviceOrientationValue::LandscapeLeft);
    open.hinge_angle = Some(180.0);
    f.viewer.set_screen(Some(open));
    f.harness.draw(None);
    assert_eq!(f.viewer.screen_point(0.5, 0.5, false), None);
    f.viewer.frame_updated(3, Some(&CanvasImage::new(2007, 2853)));
    f.harness.draw(None);
    let hit = f.viewer.screen_point(0.5, 0.5, false).expect("inner display takes centre touch");
    close(hit.x, 0.5, 0.05, "hit x");
    close(hit.y, 0.5, 0.05, "hit y");
    let mut cover_screen = cover(DeviceOrientationValue::Portrait);
    cover_screen.hinge_angle = Some(0.0);
    f.viewer.set_screen(Some(cover_screen));
    f.harness.draw(None);
    let bounds = f.last_frame().bounds.expect("bounds");
    assert!(bounds.max.y - bounds.min.y > bounds.max.x - bounds.min.x, "closed Duo stands like a phone");
    assert_eq!(f.unavailable.get(), 0);
    f.viewer.dispose();
}

/// ts: a failed render falls back once, and a capture draws the framed device
#[test]
fn failed_render_falls_back_once_and_capture_draws() {
    let mut f = fixture(FixtureOptions::default());
    f.viewer.resize(500.0, 700.0, 2.0);
    let mut screen = inner(DeviceOrientationValue::Portrait);
    screen.hinge_angle = Some(180.0);
    f.viewer.set_screen(Some(screen));
    f.harness.draw(None);
    let frames = f.harness.frame_count(0);
    let image = f.viewer.capture().expect("image");
    assert_eq!(image.mime_type(), "image/png");
    assert_eq!(f.harness.frame_count(0), frames + 1);
    f.harness.renderer_mutate(0, |state| state.fail_next_render = true);
    f.viewer.orbit(0.2, 0.0);
    f.harness.draw(None);
    f.viewer.orbit(0.2, 0.0);
    f.harness.draw(None);
    assert_eq!(f.unavailable.get(), 1);
    assert!(f.viewer.capture().is_none());
    f.viewer.dispose();
}
