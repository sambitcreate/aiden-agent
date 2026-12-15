//! port-of: renderer/lib/device-3d/android-fold-scene.test.ts

use std::f64::consts::PI;

use aiden_devices::device_3d::{
    DEFAULT_FOLD_INNER_ASPECT, NodeExt, PerspectiveCamera, Texture, Vec3, create_android_fold_scene,
    is_fold_inner_aspect, phone_display_layout,
};

fn close(actual: f64, expected: f64, epsilon: f64) {
    assert!((actual - expected).abs() <= epsilon, "{actual} is not within {epsilon} of {expected}");
}

/// ts: one half turns about the hinge while both screen halves stay joined at the crease
#[test]
fn one_half_turns_about_hinge_with_screen_halves_joined() {
    let texture = Texture::new();
    let scene = create_android_fold_scene(
        texture.clone(),
        phone_display_layout(None, 2200.0, 1840.0),
        180.0,
        DEFAULT_FOLD_INNER_ASPECT,
    );
    let children = scene.orientation.children();
    let moving = children[0].clone();
    let fixed = children[1].clone();
    scene.root.update_world();
    let open_width = scene.root.bounding_box().get_size().x;
    let left_screen = scene.root.get_object_by_name("left-inner-screen").expect("left screen");
    let right_screen = scene.root.get_object_by_name("right-inner-screen").expect("right screen");
    let left_bounds = left_screen.geometry().expect("geometry").compute_bounding_box();
    let right_bounds = right_screen.geometry().expect("geometry").compute_bounding_box();
    assert!(right_bounds.min.x - left_bounds.max.x < 0.01);
    let continuous = scene.root.get_object_by_name("continuous-inner-screen").expect("continuous");
    let geometry = continuous.geometry().expect("geometry");
    assert!(geometry.is_indexed());
    assert!((0..geometry.position_count()).any(|i| geometry.get_x(i) == 0.0));
    scene.set_angle(90.0);
    close(moving.rotation_y(), PI / 2.0, 1e-6);
    assert_eq!(fixed.rotation_y(), 0.0);
    scene.set_angle(0.0);
    scene.root.update_world();
    let closed_width = scene.root.bounding_box().get_size().x;
    assert!(closed_width < open_width * 0.7);
    assert!(scene.root.get_object_by_name("cover-screen").expect("cover").visible());
    scene.dispose();
    texture.dispose();
}

/// ts: touches on each open half and on the closed cover map to the live frame
#[test]
fn touches_on_open_halves_and_closed_cover_map_to_live_frame() {
    let texture = Texture::new();
    let scene = create_android_fold_scene(
        texture.clone(),
        phone_display_layout(None, 2200.0, 1840.0),
        180.0,
        DEFAULT_FOLD_INNER_ASPECT,
    );
    let mut camera = PerspectiveCamera::new(32.0, 1.0, 0.1, 30.0);
    camera.position.z = 6.0;
    camera.update_matrix_world();
    let project = |x: f64| {
        let point = camera.project(Vec3::new(x, 0.0, 0.041));
        scene.screen_point((point.x + 1.0) / 2.0, (1.0 - point.y) / 2.0, &camera, false)
    };
    close(project(-0.52).expect("left").x, 0.25, 0.05);
    close(project(0.52).expect("right").x, 0.75, 0.05);
    assert_eq!(scene.screen_point(0.99, 0.5, &camera, true).expect("captured").x, 1.0);
    scene.set_angle(0.0);
    close(project(0.52).expect("cover").x, 0.5, 0.05);
    scene.dispose();
    texture.dispose();
}

/// ts: the inner display takes the raw frame's shape, portrait or landscape; cover frames never retune it
#[test]
fn inner_display_takes_raw_frame_shape_cover_frames_never_retune() {
    let texture = Texture::new();
    for (width, height) in [(2076.0, 2152.0), (2208.0, 1840.0)] {
        let scene = create_android_fold_scene(
            texture.clone(),
            phone_display_layout(None, width, height),
            180.0,
            width / height,
        );
        let screen = scene.root.get_object_by_name("continuous-inner-screen").expect("continuous");
        let bounds = screen.geometry().expect("geometry").compute_bounding_box();
        let size = bounds.get_size();
        close(size.x / size.y, width / height, 0.01);
        scene.dispose();
    }
    assert!(is_fold_inner_aspect(DEFAULT_FOLD_INNER_ASPECT));
    assert!(!is_fold_inner_aspect(1080.0 / 2424.0));
    assert!(!is_fold_inner_aspect(2424.0 / 1080.0));
    assert!(!is_fold_inner_aspect(f64::NAN));
    texture.dispose();
}
