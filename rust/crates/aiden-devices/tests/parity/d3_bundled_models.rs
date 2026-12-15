//! port-of: renderer/lib/device-3d/bundled-models.test.ts

use std::path::PathBuf;
use std::rc::Rc;

use aiden_devices::device_3d::{
    DuoRestFace, ModelResource, NodeExt, Texture, Vec3, create_duo_scene, create_model_phone_scene, parse_device_model,
    phone_display_layout,
};

fn models_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../renderer/assets/devices/models")
}

fn read_model_bytes(file: &str) -> Vec<u8> {
    std::fs::read(models_dir().join(file)).expect("bundled model file")
}

fn underneath(
    mesh: &Rc<std::cell::RefCell<aiden_devices::device_3d::Node>>,
    group: &aiden_devices::device_3d::NodeRef,
) -> bool {
    let mut parent = mesh.parent_node();
    while let Some(node) = parent {
        if Rc::ptr_eq(&node, group) {
            return true;
        }
        parent = node.parent_node();
    }
    false
}

/// ts: every bundled model is recorded with its source and provenance
#[test]
fn every_bundled_model_recorded_with_provenance() {
    let sources_text = std::fs::read_to_string(models_dir().join("sources.json")).expect("sources.json");
    let sources: serde_json::Value = serde_json::from_str(&sources_text).expect("sources json");
    assert_eq!(sources["author"], "Apple Inc.");
    let license = sources["assetLicense"].as_str().expect("license");
    assert!(license.contains("No ") && license.contains("redistribution license"), "{license}");
    let ids = ["iphone-18-pro", "iphone-18-pro-max", "ipad-pro-13-m5", "ipad-pro-13-m5-magic-keyboard", "iphone-duo"];
    let mut expected: Vec<&str> = ids.to_vec();
    expected.sort();
    let models = sources["models"].as_array().expect("models");
    let mut actual: Vec<String> =
        models.iter().map(|model| model["id"].as_str().unwrap_or_default().to_string()).collect();
    actual.sort();
    assert_eq!(actual, expected);
    for model in models {
        let id = model["id"].as_str().expect("id");
        let file = model["file"].as_str().expect("file");
        assert_eq!(file, format!("{id}.glb"));
        let url = model["sourceUrl"].as_str().expect("sourceUrl");
        assert!(url.starts_with("https://www.apple.com/"), "{url}");
        let sha = model["sourceSha256"].as_str().expect("sha");
        assert_eq!(sha.len(), 64);
        assert!(sha.chars().all(|ch| ch.is_ascii_digit() || ('a'..='f').contains(&ch)), "{sha}");
        assert!(read_model_bytes(file).len() > 1024, "{file}");
    }
}

/// ts: ${id}.glb parses and meets the normalized display contract
#[test]
fn bundled_phone_glb_parses_and_meets_display_contract() {
    for id in ["iphone-18-pro", "iphone-18-pro-max", "ipad-pro-13-m5"] {
        let file = format!("{id}.glb");
        let model = parse_device_model(&read_model_bytes(&file), &file, None).expect("parse");
        let texture = Texture::new();
        let phone = create_model_phone_scene(model.asset.clone(), texture, phone_display_layout(None, 1206.0, 2622.0))
            .expect("scene");
        let display = model.asset.get_object_by_name("device-screen").expect("device-screen");
        model.asset.update_world();
        let display_size = display.bounding_box().get_size();
        assert!((display_size.y - 2.2).abs() < 1e-3, "display height {}", display_size.y);
        assert!(phone.width > display_size.x && phone.height > display_size.y);
        phone.dispose();
        model.dispose();
    }
}

/// ts: the Magic Keyboard accessory parses with finite, non-empty bounds
#[test]
fn magic_keyboard_parses_with_finite_non_empty_bounds() {
    let model =
        parse_device_model(&read_model_bytes("ipad-pro-13-m5-magic-keyboard.glb"), "keyboard", None).expect("parse");
    model.asset.update_world();
    let bounds = model.asset.bounding_box();
    assert!(!bounds.is_empty());
    assert!(
        [bounds.min.x, bounds.min.y, bounds.min.z, bounds.max.x, bounds.max.y, bounds.max.z]
            .into_iter()
            .all(f64::is_finite)
    );
    model.dispose();
}

/// ts: iphone-duo.glb exposes the hinge rig and three displays, and folds them face to face
#[test]
fn duo_glb_exposes_hinge_rig_and_folds_face_to_face() {
    let model = parse_device_model(&read_model_bytes("iphone-duo.glb"), "iphone-duo.glb", None).expect("parse");
    for name in ["left-half", "right-half"] {
        assert!(model.asset.get_object_by_name(name).is_some(), "{name}");
    }
    let left = model.asset.get_object_by_name("left-half").expect("left");
    let right = model.asset.get_object_by_name("right-half").expect("right");
    let display = |name: &str| {
        let mesh = model.asset.get_object_by_name(name).expect(name);
        assert!(mesh.is_mesh(), "{name}");
        mesh
    };
    let cover = display("cover-display");
    let inner_left = display("inner-display-left");
    let inner_right = display("inner-display-right");
    assert!(underneath(&inner_left, &left));
    assert!(underneath(&cover, &left));
    assert!(underneath(&inner_right, &right));
    let scene = create_duo_scene(model.asset.clone(), (Texture::new(), Texture::new())).expect("duo scene");
    let normal = |mesh: &aiden_devices::device_3d::NodeRef| {
        let geometry = mesh.geometry().expect("geometry");
        let n = geometry.get_normal(0).expect("normal");
        let mut vector = Vec3::new(n[0], n[1], n[2]);
        let matrix = mesh.borrow().matrix_world;
        matrix.transform_direction(&mut vector);
        vector
    };
    scene.set_angle(180.0);
    scene.root.update_world();
    assert!(normal(&inner_left).dot(normal(&inner_right)) > 0.99, "open: both inner halves face the same way");
    scene.set_angle(0.0);
    scene.root.update_world();
    assert!(normal(&inner_left).dot(normal(&inner_right)) < -0.99, "closed: inner halves face each other");
    assert_eq!(scene.rest_frames(1)[0].face, DuoRestFace::Cover);
    scene.dispose();
    model.dispose();
}
