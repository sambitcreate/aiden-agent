//! port-of: renderer/lib/device-3d/duo.test.ts

use std::f64::consts::PI;
use std::rc::Rc;

use aiden_devices::client::DeviceScreen;
use aiden_devices::device_3d::{
    Box3, DuoHingeLeaf, DuoRestFace, DuoRestFrame, Material, NodeExt, NodeRef, PerspectiveCamera, Quaternion, Texture,
    Vec3, box_geometry, build_duo_model, create_duo_scene, create_group, create_mesh, dispose_device_model,
    duo_display_key, duo_raw_point, duo_view_snaps, material_ref, nearest_duo_view, plane_geometry,
};
use aiden_devices::shared::DeviceOrientationValue;

fn close(actual: f64, expected: f64, epsilon: f64, label: &str) {
    assert!((actual - expected).abs() <= epsilon, "{label} {actual} is not within {epsilon} of {expected}");
}

fn uvs(mesh: &NodeRef, axis: char) -> Vec<f64> {
    let geometry = mesh.geometry().expect("geometry");
    (0..geometry.uv_count()).map(|i| if axis == 'x' { geometry.get_uv_x(i) } else { geometry.get_uv_y(i) }).collect()
}

fn world_normal(mesh: &NodeRef) -> Vec3 {
    let geometry = mesh.geometry().expect("geometry");
    let n = geometry.get_normal(0).expect("normal");
    let mut vector = Vec3::new(n[0], n[1], n[2]);
    let matrix = mesh.borrow().matrix_world;
    matrix.transform_direction(&mut vector);
    vector
}

fn camera() -> PerspectiveCamera {
    let mut view = PerspectiveCamera::new(36.0, 1.0, 0.1, 50.0);
    view.position.z = 6.0;
    view.update_matrix_world();
    view
}

fn project(mesh: &NodeRef, local: Vec3, view: &PerspectiveCamera) -> (f64, f64) {
    let world = mesh.local_to_world(local);
    let ndc = view.project(world);
    ((ndc.x + 1.0) / 2.0, (1.0 - ndc.y) / 2.0)
}

struct Procedural {
    asset: NodeRef,
    scene: aiden_devices::device_3d::DuoScene,
    left: NodeRef,
    right: NodeRef,
    cover: NodeRef,
    inner_left: NodeRef,
    inner_right: NodeRef,
    barrel: NodeRef,
}

fn procedural() -> Procedural {
    let asset = build_duo_model();
    let scene = create_duo_scene(asset.clone(), (Texture::new(), Texture::new())).expect("duo scene");
    let part = |name: &str| asset.get_object_by_name(name).expect(name);
    let left = part("left-half");
    let right = part("right-half");
    let cover = part("cover-display");
    let inner_left = part("inner-display-left");
    let inner_right = part("inner-display-right");
    let barrel = part("hinge-barrel");
    Procedural { asset, scene, left, right, cover, inner_left, inner_right, barrel }
}

/// ts: the procedural Duo has the hinge rig and the three displays, all with identity transforms
#[test]
fn procedural_duo_has_hinge_rig_and_identity_transforms() {
    let p = procedural();
    for object in [&p.left, &p.right, &p.cover, &p.inner_left, &p.inner_right] {
        assert!(object.position().length() == 0.0, "{}", object.name());
        assert!(object.quaternion().angle_to(&Quaternion::IDENTITY) == 0.0, "{}", object.name());
    }
    assert!(Rc::ptr_eq(&p.cover.parent_node().expect("parent"), &p.left));
    assert!(Rc::ptr_eq(&p.inner_left.parent_node().expect("parent"), &p.left));
    assert!(Rc::ptr_eq(&p.inner_right.parent_node().expect("parent"), &p.right));
    p.scene.dispose();
    dispose_device_model(&p.asset);
}

/// ts: the inner display is one continuous surface across the hinge, shaped like the inner framebuffer
#[test]
fn inner_display_continuous_surface_shaped_like_framebuffer() {
    let p = procedural();
    p.scene.set_angle(180.0);
    let left_uvs = uvs(&p.inner_left, 'x');
    let right_uvs = uvs(&p.inner_right, 'x');
    close(left_uvs.iter().copied().fold(f64::NEG_INFINITY, f64::max), 0.5, 1e-6, "left uv max");
    close(right_uvs.iter().copied().fold(f64::INFINITY, f64::min), 0.5, 1e-6, "right uv min");
    let left_bounds = p.inner_left.geometry().expect("geometry").compute_bounding_box();
    let right_bounds = p.inner_right.geometry().expect("geometry").compute_bounding_box();
    let mut inner = Box3::make_empty();
    inner.union(&left_bounds);
    inner.union(&right_bounds);
    let inner_size = inner.get_size();
    close(inner_size.x / inner_size.y, 1600.0 / 1125.0, 2e-3, "inner aspect");
    let cover_bounds = p.cover.geometry().expect("geometry").compute_bounding_box();
    let outer = cover_bounds.get_size();
    close(outer.x / outer.y, 784.0 / 1140.0, 2e-3, "cover aspect");
    close(left_bounds.max.x, 0.0, 1e-6, "left max x");
    close(right_bounds.min.x, 0.0, 1e-6, "right min x");
    close(left_bounds.max.z, 0.0, 1e-6, "left max z");
    p.scene.dispose();
    dispose_device_model(&p.asset);
}

/// ts: closing folds the inner displays face to face, turns the cover outward, and leaves no overlap
#[test]
fn closing_folds_inner_displays_face_to_face_and_cover_outward() {
    let p = procedural();
    p.scene.set_angle(180.0);
    p.scene.root.update_world();
    let open = p.scene.root.bounding_box().get_size();
    assert!(world_normal(&p.inner_left).z > 0.999 && world_normal(&p.inner_right).z > 0.999);
    assert!(world_normal(&p.cover).z < -0.999);
    let leaf_back = p.left.bounding_box().min.z.min(p.right.bounding_box().min.z);
    let inner_bounds = p.inner_left.bounding_box();
    let barrel_bounds = p.barrel.bounding_box();
    assert!(barrel_bounds.min.z >= inner_bounds.min.z - 0.2);
    assert!(barrel_bounds.min.z >= leaf_back - 1e-6);
    p.scene.set_angle(0.0);
    p.scene.root.update_world();
    let closed = p.scene.root.bounding_box().get_size();
    assert!(closed.x < open.x * 0.1, "closed width {} vs open {}", closed.x, open.x);
    close(closed.y, open.y, 1e-6, "height unchanged");
    let a = world_normal(&p.inner_left);
    let b = world_normal(&p.inner_right);
    assert!(a.dot(b) < -0.999);
    let left_bounds = p.left.bounding_box();
    let right_bounds = p.right.bounding_box();
    assert!(left_bounds.max.x <= right_bounds.min.x + 1e-4);
    assert!(world_normal(&p.cover).x.abs() > 0.999);
    p.scene.dispose();
    dispose_device_model(&p.asset);
}

fn screen(width: f64, height: f64, orientation: DeviceOrientationValue, screen_id: u32) -> DeviceScreen {
    let mut screen = DeviceScreen::new(width, height, orientation);
    screen.screen_id = Some(f64::from(screen_id));
    screen
}

/// ts: touches on the real model reach the active display in raw framebuffer space
#[test]
fn touches_on_real_model_reach_active_display() {
    let p = procedural();
    let view = camera();
    p.scene.set_angle(180.0);
    let inner = screen(1125.0, 1600.0, DeviceOrientationValue::LandscapeLeft, 3);
    p.scene.root.update_world();
    let left_bounds = p.inner_left.geometry().expect("geometry").compute_bounding_box();
    let centre = left_bounds.get_center();
    let (point_x, point_y) = project(&p.inner_left, centre, &view);
    let hit = p
        .scene
        .screen_point(point_x, point_y, &view, Some(&inner), &duo_display_key(Some(&inner)), false)
        .expect("left inner half");
    let expected = duo_raw_point(3, 0.25, 0.5);
    close(hit.x, expected.x, 0.01, "hit x");
    close(hit.y, expected.y, 0.01, "hit y");
    let cover_screen = screen(1140.0, 784.0, DeviceOrientationValue::Portrait, 1);
    assert_eq!(
        p.scene.screen_point(
            point_x,
            point_y,
            &view,
            Some(&cover_screen),
            &duo_display_key(Some(&cover_screen)),
            false
        ),
        None
    );
    p.scene.root.set_rotation_y(PI);
    p.scene.root.update_world();
    let cover_bounds = p.cover.geometry().expect("geometry").compute_bounding_box();
    let cover_centre = cover_bounds.get_center() + Vec3::new(0.0, 0.3, 0.0);
    let (cover_x, cover_y) = project(&p.cover, cover_centre, &view);
    let cover_hit = p
        .scene
        .screen_point(cover_x, cover_y, &view, Some(&cover_screen), &duo_display_key(Some(&cover_screen)), false)
        .expect("cover touch when facing");
    close(cover_hit.x, 0.5, 0.02, "cover x");
    assert!(cover_hit.y < 0.5, "up the cover is up the framebuffer");
    p.scene.dispose();
    dispose_device_model(&p.asset);
}

/// ts: the cover's camera cutout lies over the hole in the simulator's cover display
#[test]
fn cover_camera_cutout_lies_over_simulator_hole() {
    let p = procedural();
    let view = camera();
    p.scene.set_angle(180.0);
    p.scene.root.set_rotation_y(PI);
    p.scene.root.update_world();
    let cutout = p
        .left
        .children()
        .into_iter()
        .find(|child| child.is_mesh() && child.material_name().as_deref() == Some("cutout"))
        .expect("cutout");
    let bounds = cutout.geometry().expect("geometry").compute_bounding_box();
    let centre = bounds.get_center();
    let (point_x, point_y) = project(&cutout, centre, &view);
    p.left.remove(&cutout);
    p.scene.root.update_world();
    let cover_screen = screen(1398.0, 2034.0, DeviceOrientationValue::Portrait, 1);
    let hit = p
        .scene
        .screen_point(point_x, point_y, &view, Some(&cover_screen), &duo_display_key(Some(&cover_screen)), false)
        .expect("camera on cover");
    close(hit.x, 1255.0 / 1398.0, 0.01, "camera x");
    close(hit.y, 143.0 / 2034.0, 0.01, "camera y");
    p.scene.dispose();
    dispose_device_model(&p.asset);
}

/// ts: a pinch finds the leaf under the fingers on the real model
#[test]
fn pinch_finds_leaf_under_fingers_on_real_model() {
    let p = procedural();
    let view = camera();
    p.scene.set_angle(150.0);
    p.scene.root.update_world();
    let over = |mesh: &NodeRef| {
        let bounds = mesh.geometry().expect("geometry").compute_bounding_box();
        project(mesh, bounds.get_center(), &view)
    };
    let left_point = over(&p.inner_left);
    let right_point = over(&p.inner_right);
    assert_eq!(p.scene.hinge_leaf_at(left_point.0, left_point.1, &view), Some(DuoHingeLeaf::Left));
    assert_eq!(p.scene.hinge_leaf_at(right_point.0, right_point.1, &view), Some(DuoHingeLeaf::Right));
    assert_eq!(p.scene.hinge_leaf_at(0.01, 0.01, &view), None);
    p.scene.dispose();
    dispose_device_model(&p.asset);
}

fn material() -> Rc<std::cell::RefCell<Material>> {
    material_ref(Material::new("", 0xffffff))
}

fn minimal_screen_mesh(name: &str, x: f64, z: f64, rear: bool) -> NodeRef {
    let geometry = plane_geometry(1.0, 2.0, 1, 1);
    if rear {
        geometry.rotate_y(PI);
    }
    geometry.translate(x, 0.0, z);
    create_mesh(name, geometry, material())
}

fn fixture() -> (aiden_devices::device_3d::DuoScene, PerspectiveCamera, NodeRef, NodeRef, NodeRef, NodeRef) {
    let asset = create_group("");
    let left = create_group("left-half");
    let right = create_group("right-half");
    let inner_left = minimal_screen_mesh("inner-display-left", -0.5, 0.06, false);
    let inner_right = minimal_screen_mesh("inner-display-right", 0.5, 0.06, false);
    let cover = minimal_screen_mesh("cover-display", -0.5, -0.06, true);
    left.add(&inner_left);
    left.add(&cover);
    right.add(&inner_right);
    for (group, x) in [(&left, -0.5), (&right, 0.5)] {
        let geometry = box_geometry(1.0, 2.0, 0.1);
        geometry.translate(x, 0.0, 0.0);
        let body = create_mesh("", geometry, material());
        group.add(&body);
    }
    asset.add(&left);
    asset.add(&right);
    let scene = create_duo_scene(asset, (Texture::new(), Texture::new())).expect("scene");
    (scene, camera(), left, right, inner_left, inner_right)
}

/// ts: leaves fold opposite ways about the hinge and the inner UVs stay continuous
#[test]
fn leaves_fold_opposite_ways_and_inner_uvs_stay_continuous() {
    let (scene, _view, left, right, inner_left, inner_right) = fixture();
    scene.set_angle(90.0);
    close(left.rotation_y(), PI / 4.0, 1e-6, "left rotation");
    close(right.rotation_y(), -PI / 4.0, 1e-6, "right rotation");
    let left_uvs = uvs(&inner_left, 'x');
    let right_uvs = uvs(&inner_right, 'x');
    assert_eq!(left_uvs.iter().copied().fold(f64::NEG_INFINITY, f64::max), 0.5);
    assert_eq!(right_uvs.iter().copied().fold(f64::INFINITY, f64::min), 0.5);
    scene.dispose();
}

/// ts: rest views come from the hinged display planes, independent of the inspection orbit
#[test]
fn rest_views_come_from_hinged_display_planes() {
    let (scene, _view, _left, _right, _inner_left, _inner_right) = fixture();
    scene.set_angle(90.0);
    let frames = scene.rest_frames(3);
    let faces: Vec<DuoRestFace> = frames.iter().map(|frame| frame.face).collect();
    assert_eq!(faces, vec![DuoRestFace::Inside, DuoRestFace::Left, DuoRestFace::Right]);
    assert!(frames[1].normal.x > 0.5);
    assert!(frames[2].normal.x < -0.5);
    scene.root.set_rotation(0.5, 1.2, -0.7, aiden_devices::device_3d::EulerOrder::Xyz);
    scene.root.set_position(Vec3::new(3.0, -2.0, 1.0));
    let rotated = scene.rest_frames(3);
    for index in 0..frames.len() {
        assert!(rotated[index].normal.distance_to(frames[index].normal) < 1e-6);
        assert!(rotated[index].center.distance_to(frames[index].center) < 1e-6);
    }
    scene.set_angle(180.0);
    assert_eq!(scene.rest_frames(3).iter().map(|f| f.face).collect::<Vec<_>>(), vec![DuoRestFace::Inside]);
    assert_eq!(scene.rest_frames(1).iter().map(|f| f.face).collect::<Vec<_>>(), vec![DuoRestFace::Cover]);
    scene.dispose();
}

/// ts: input maps through hardware mounting, only on the active display, and a drag stays on its plane
#[test]
fn input_maps_through_hardware_mounting_and_drag_stays_on_plane() {
    let (scene, view, _left, _right, inner_left, _inner_right) = fixture();
    scene.set_angle(180.0);
    let screen = screen(2007.0, 2853.0, DeviceOrientationValue::Portrait, 3);
    let key = duo_display_key(Some(&screen));
    scene.root.update_world();
    let (x, y) = project(&inner_left, Vec3::new(-0.5, -0.5, 0.06), &view);
    let hit = scene.screen_point(x, y, &view, Some(&screen), &key, false).expect("hit");
    close(hit.x, 0.75, 1e-6, "hit x");
    close(hit.y, 0.75, 1e-6, "hit y");
    let mut cover = screen;
    cover.screen_id = Some(1.0);
    assert_eq!(scene.screen_point(x, y, &view, Some(&cover), &duo_display_key(Some(&cover)), false), None);
    assert_eq!(scene.screen_point(x, y, &view, Some(&screen), "old", false), None);
    assert!(scene.screen_point(x, y, &view, Some(&screen), &key, false).is_some());
    assert!(scene.screen_point(x, 1.1, &view, Some(&screen), &key, true).expect("extend").x > 1.0);
    assert_eq!(duo_raw_point(1, 0.2, 0.7).x, 0.2);
    assert_eq!(duo_raw_point(1, 0.2, 0.7).y, 0.7);
    scene.dispose();
}

fn rotation(x: f64, y: f64, z: f64) -> Quaternion {
    let axis = Vec3::new(x, y, z);
    let length = x.hypot(y).hypot(z);
    Quaternion::from_axis_angle(axis / length, length)
}

/// ts: a leaf-focused seated view wins when it is closer than the middle of the fold
#[test]
fn leaf_focused_seated_view_wins_when_closer() {
    let inside = DuoRestFrame {
        face: DuoRestFace::Inside,
        normal: Vec3::new(0.0, 0.0, 1.0),
        up: Vec3::new(0.0, 1.0, 0.0),
        center: Vec3::ZERO,
    };
    let leaf = DuoRestFrame {
        face: DuoRestFace::Right,
        normal: Vec3::new(0.6, 0.0, 0.8),
        up: Vec3::new(0.0, 1.0, 0.0),
        center: Vec3::new(1.0, 0.0, 0.0),
    };
    let candidates = duo_view_snaps(&[inside, leaf], 3);
    let seat = candidates
        .iter()
        .find(|candidate| {
            candidate.face == DuoRestFace::Right && candidate.orientation == DeviceOrientationValue::Portrait
        })
        .expect("seat");
    let released = rotation(0.04, 0.05, 0.0).multiplied(&seat.rotation);
    let chosen = nearest_duo_view(&released, &candidates).expect("chosen");
    assert_eq!(chosen.face, DuoRestFace::Right);
    assert_eq!(chosen.orientation, DeviceOrientationValue::Portrait);
    assert_eq!(chosen.center.x, 1.0);
}

/// ts: a seated view shows the base, and yaw never turns either inner display away
#[test]
fn seated_view_shows_base_and_yaw_never_turns_inner_away() {
    let inside = DuoRestFrame {
        face: DuoRestFace::Inside,
        normal: Vec3::new(0.0, 0.0, 1.0),
        up: Vec3::new(0.0, 1.0, 0.0),
        center: Vec3::ZERO,
    };
    let root_half = 2.0f64.sqrt() / 2.0;
    let leaf = |face: DuoRestFace, x: f64, center_x: f64| DuoRestFrame {
        face,
        normal: Vec3::new(x, 0.0, root_half),
        up: Vec3::new(0.0, 1.0, 0.0),
        center: Vec3::new(center_x, 0.0, 0.0),
    };
    let folded = [inside, leaf(DuoRestFace::Left, root_half, -1.0), leaf(DuoRestFace::Right, -root_half, 1.0)];
    let candidates = duo_view_snaps(&folded, 3);
    assert_eq!(candidates.iter().filter(|candidate| candidate.face == DuoRestFace::Right).count(), 1);
    for candidate in &candidates {
        for frame in &folded[1..] {
            assert!(frame.normal.apply_quaternion_copy(&candidate.rotation).z > 0.2);
        }
        let side = rotation(0.0, 1.5, 0.0).multiplied(&candidate.rotation);
        let chosen = nearest_duo_view(&side, std::slice::from_ref(candidate)).expect("chosen");
        for frame in &folded[1..] {
            assert!(frame.normal.apply_quaternion_copy(&chosen.rotation).z > 0.02);
        }
    }
}
