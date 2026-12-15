//! port-of: renderer/lib/device-3d/hardware-models.test.ts

use std::f64::consts::PI;
use std::rc::Rc;

use aiden_devices::client::DeviceScreen;
use aiden_devices::device_3d::{
    Box3, DISPLAY_HEIGHT, DeviceModelId, EulerOrder, Material, PerspectiveCamera, Texture, Vec3, box_geometry,
    build_duo_model, build_handset_model, create_group, create_mesh, create_model_phone_scene, display_size,
    dispose_device_model, handset_spec, is_duo_device, material_ref, model_geometries, phone_display_layout,
    plane_geometry, resolve_device_model_id,
};
use aiden_devices::device_3d::{NodeExt, NodeRef};

fn close(actual: f64, expected: f64, epsilon: f64, label: &str) {
    assert!((actual - expected).abs() <= epsilon, "{label} {actual} is not within {epsilon} of {expected}");
}

fn screen(width: f64, height: f64, orientation: aiden_devices::shared::DeviceOrientationValue) -> DeviceScreen {
    DeviceScreen::new(width, height, orientation)
}

/// ts: only exact simulator names that share a modelled chassis get a hardware model
#[test]
fn only_exact_simulator_names_get_hardware_model() {
    let id = |platform: &str, name: &str| resolve_device_model_id(platform, name).map(DeviceModelId::as_str);
    assert_eq!(id("ios", "iPhone 17 Pro"), Some("iphone-pro"));
    assert_eq!(id("ios", "iPhone 18 Pro"), Some("iphone-pro"));
    assert_eq!(id("ios", "iPhone 18 Pro Max"), Some("iphone-pro-max"));
    assert_eq!(id("ios", "iPad Pro 13-inch (M5)"), Some("ipad-pro-13"));
    assert_eq!(id("ios", "iPad Pro 13-inch (M4)"), Some("ipad-pro-13"));
    assert_eq!(id("ios", "iPhone Duo"), Some("iphone-duo"));
    for name in
        ["iPhone 16 Pro", "iPhone 18", "iPhone Air", "iPad Pro 11-inch (M5)", "Pixel_10_Pro", "My iPhone 17 Pro"]
    {
        assert_eq!(id("ios", name), None, "{name}");
    }
    assert_eq!(id("android", "iPhone 18 Pro"), None);
    assert!(is_duo_device("ios", "Julius", Some(true)));
    assert!(is_duo_device("ios", "iPhone Duo", None));
    assert!(!is_duo_device("ios", "iPhone 17 Pro", Some(false)));
    assert!(!is_duo_device("android", "Pixel Fold", Some(true)));
}

/// ts: ${id} meets the normalized model contract with its spec-sheet proportions
#[test]
fn handset_meets_normalized_model_contract() {
    for id in [DeviceModelId::IphonePro, DeviceModelId::IphoneProMax, DeviceModelId::IpadPro13] {
        let spec = handset_spec(id).expect("spec");
        let asset = build_handset_model(id);
        let texture = Texture::new();
        let layout = phone_display_layout(None, spec.pixels.width, spec.pixels.height);
        let phone = create_model_phone_scene(asset.clone(), texture.clone(), layout).expect("scene");
        let screen_mesh = asset.get_object_by_name("device-screen").expect("device-screen");
        asset.update_world();
        let screen_bounds = screen_mesh.bounding_box();
        let screen_size = screen_bounds.get_size();
        close(screen_size.y, DISPLAY_HEIGHT, 1e-3, "display height");
        close(screen_size.x / screen_size.y, spec.pixels.width / spec.pixels.height, 2e-3, "display aspect");
        let scale = DISPLAY_HEIGHT / display_size(spec).1;
        let mut front = Box3::make_empty();
        asset.traverse(&mut |object| {
            if object.is_mesh() && object.name().ends_with("-frame") {
                front.union(&object.bounding_box());
            }
        });
        let body = front.get_size();
        close(body.x, spec.body.width * scale, 0.01, "body width");
        close(body.y, spec.body.height * scale, 0.01, "body height");
        close(body.z, spec.body.depth * scale, 0.01, "body depth");
        let all = asset.bounding_box();
        let has_left = spec.buttons.iter().any(|button| button.side == aiden_devices::device_3d::Side::Left);
        let has_right = spec.buttons.iter().any(|button| button.side == aiden_devices::device_3d::Side::Right);
        if has_right {
            assert!(all.max.x > front.max.x + 1e-3, "right keys");
        }
        if has_left {
            assert!(all.min.x < front.min.x - 1e-3, "left keys");
        }
        assert!(all.min.z < front.min.z - 1e-3, "rear camera");
        assert!(screen_bounds.max.z > front.max.z, "display above the frame");
        assert!(all.max.z - screen_bounds.max.z < 0.005, "only thin cut-outs sit above the display");
        phone.dispose();
        dispose_device_model(&asset);
        texture.dispose();
    }
}

/// ts: a touch through the Dynamic Island still reaches the framebuffer under it
#[test]
fn touch_through_dynamic_island_reaches_framebuffer() {
    let asset = build_handset_model(DeviceModelId::IphonePro);
    let texture = Texture::new();
    let layout = phone_display_layout(
        Some(&screen(1206.0, 2622.0, aiden_devices::shared::DeviceOrientationValue::Portrait)),
        1206.0,
        2622.0,
    );
    let phone = create_model_phone_scene(asset.clone(), texture, layout).expect("scene");
    let mut camera = PerspectiveCamera::new(32.0, 1.0, 0.1, 30.0);
    camera.position.z = 6.0;
    camera.update_matrix_world();
    phone.root.update_world();
    let spec = handset_spec(DeviceModelId::IphonePro).expect("spec");
    let island_top = DISPLAY_HEIGHT / 2.0 - (1.9 / display_size(spec).1) * DISPLAY_HEIGHT;
    let point = camera.project(Vec3::new(0.0, island_top - 0.03, 0.08));
    let hit = phone.screen_point((point.x + 1.0) / 2.0, (1.0 - point.y) / 2.0, &camera, false).expect("hit");
    close(hit.x, 0.5, 0.01, "x");
    assert!(hit.y < 0.05 && hit.y > 0.0);
    phone.dispose();
    dispose_device_model(&asset);
}

/// ts: models stay light: a few draw calls each, a bounded vertex budget, and full release
#[test]
fn models_stay_light_with_bounded_vertices_and_full_release() {
    let builds: [(&str, fn() -> NodeRef); 4] = [
        ("iphone-pro", || build_handset_model(DeviceModelId::IphonePro)),
        ("iphone-pro-max", || build_handset_model(DeviceModelId::IphoneProMax)),
        ("ipad-pro-13", || build_handset_model(DeviceModelId::IpadPro13)),
        ("iphone-duo", build_duo_model),
    ];
    for (label, build) in builds {
        let asset = build();
        let mut meshes = 0usize;
        let mut vertices = 0usize;
        asset.traverse(&mut |object| {
            if let Some(geometry) = object.geometry() {
                meshes += 1;
                vertices += geometry.position_count();
            }
        });
        assert!(meshes <= 24, "{label}: {meshes} meshes");
        assert!(vertices < 60_000, "{label}: {vertices} vertices");
        let geometries = model_geometries(&asset);
        dispose_device_model(&asset);
        let released = geometries.iter().filter(|geometry| geometry.is_disposed()).count();
        assert_eq!(released, geometries.len());
    }
}

fn fixture_asset() -> (NodeRef, NodeRef) {
    let root = create_group("");
    let body_geometry = box_geometry(1.15, 2.3, 0.1);
    let body = create_mesh("", body_geometry, material_ref(Material::new("", 0xffffff)));
    body.set_position(Vec3::new(0.0, 0.0, -0.02));
    let screen_geometry = plane_geometry(1.0, 2.2, 1, 1);
    screen_geometry.translate_z(0.043);
    let screen_mesh = create_mesh("device-screen", screen_geometry, material_ref(Material::new("", 0xffffff)));
    root.add(&body);
    root.add(&screen_mesh);
    (root, screen_mesh)
}

/// ts: a model keeps its geometry while mapping input and framebuffer UVs in ${orientation}
#[test]
fn model_keeps_geometry_while_mapping_uvs_in_orientation() {
    use aiden_devices::shared::DeviceOrientationValue::{LandscapeLeft, LandscapeRight, Portrait, PortraitUpsideDown};
    for (name, orientation) in [
        ("portrait", Portrait),
        ("landscape_left", LandscapeLeft),
        ("landscape_right", LandscapeRight),
        ("portrait_upside_down", PortraitUpsideDown),
    ] {
        let (root, screen_mesh) = fixture_asset();
        let texture = Texture::new();
        let original = screen_mesh.material().expect("material");
        screen_mesh.geometry().expect("geometry").delete_uv();
        let phone = create_model_phone_scene(root.clone(), texture.clone(), phone_display_layout(None, 1206.0, 2622.0))
            .expect("scene");
        let layout = phone_display_layout(Some(&screen(1206.0, 2622.0, orientation)), 1206.0, 2622.0);
        phone.set_display(texture, layout);
        phone.root.set_rotation(0.2, -0.3, 0.0, EulerOrder::Yxz);
        phone.orientation.set_rotation_z(layout.rotation);
        phone.root.update_world();
        let mut camera = PerspectiveCamera::new(32.0, 1.0, 0.1, 30.0);
        camera.position.z = 6.0;
        camera.update_matrix_world();
        let world_point = phone.orientation.local_to_world(Vec3::new(-0.25, -0.55, 0.043));
        let point = camera.project(world_point);
        let hit = phone.screen_point((point.x + 1.0) / 2.0, (1.0 - point.y) / 2.0, &camera, false).expect("hit");
        let expected = match name {
            "landscape_left" => [0.25, 0.25],
            "landscape_right" => [0.75, 0.75],
            "portrait_upside_down" => [0.75, 0.25],
            _ => [0.25, 0.75],
        };
        close(hit.x, expected[0], 1e-3, "hit x");
        close(hit.y, expected[1], 1e-3, "hit y");
        let geometry = screen_mesh.geometry().expect("geometry");
        let geometry_handle = geometry.clone();
        phone.set_display(
            Texture::new(),
            phone_display_layout(Some(&screen(2622.0, 1206.0, LandscapeLeft)), 2622.0, 1206.0),
        );
        let current = screen_mesh.geometry().expect("geometry");
        assert!(current.same(&geometry_handle), "{name}: geometry kept");
        let positions = current.positions();
        for (i, position) in positions.iter().enumerate() {
            close(current.get_uv_x(i), position[1] / 2.2 + 0.5, 1e-6, "uv x");
            close(current.get_uv_y(i), 0.5 - position[0], 1e-6, "uv y");
        }
        phone.dispose();
        assert!(Rc::ptr_eq(&screen_mesh.material().expect("material"), &original));
        dispose_device_model(&root);
    }
}

/// ts: a model rejects rear touches and leaves the borrowed stream texture alone
#[test]
fn model_rejects_rear_touches_and_leaves_borrowed_texture() {
    let (root, screen_mesh) = fixture_asset();
    let texture = Texture::new();
    let phone = create_model_phone_scene(
        root.clone(),
        texture.clone(),
        phone_display_layout(
            Some(&screen(1206.0, 2622.0, aiden_devices::shared::DeviceOrientationValue::Portrait)),
            1206.0,
            2622.0,
        ),
    )
    .expect("scene");
    let mut camera = PerspectiveCamera::new(32.0, 1.0, 0.1, 30.0);
    camera.position.z = 6.0;
    camera.update_matrix_world();
    phone.root.set_rotation_y(PI);
    assert_eq!(phone.screen_point(0.5, 0.5, &camera, false), None);
    phone.dispose();
    assert!(screen_mesh.material().expect("material").borrow().map.is_none());
    dispose_device_model(&root);
    assert!(!texture.is_disposed());
}

/// ts: a model with a missing or unnormalized display is refused before its materials change
#[test]
fn model_with_missing_or_unnormalized_display_refused() {
    let (root, screen_mesh) = fixture_asset();
    let original = screen_mesh.material().expect("material");
    let texture = Texture::new();
    screen_mesh.geometry().expect("geometry").scale(1.0, 2.0, 1.0);
    let error = create_model_phone_scene(root.clone(), texture.clone(), phone_display_layout(None, 1206.0, 2622.0))
        .err()
        .expect("error");
    assert!(error.contains("not normalized"), "{error}");
    assert!(Rc::ptr_eq(&screen_mesh.material().expect("material"), &original));
    screen_mesh.geometry().expect("geometry").scale(1.0, 0.5, 1.0);
    root.set_rotation_y(PI);
    let error = create_model_phone_scene(root.clone(), texture.clone(), phone_display_layout(None, 1206.0, 2622.0))
        .err()
        .expect("error");
    assert!(error.contains("not normalized"), "{error}");
    screen_mesh.set_name("wrong-screen");
    let error = create_model_phone_scene(root.clone(), texture.clone(), phone_display_layout(None, 1206.0, 2622.0))
        .err()
        .expect("error");
    assert!(error.contains("one device-screen"), "{error}");
    dispose_device_model(&root);
}
