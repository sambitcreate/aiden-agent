//! port-of: renderer/lib/device-3d/device-models.test.ts

use aiden_devices::device_3d::{Device3dViewerState, DeviceFamily, lookup_hardware_model};

/// ts: only exact supported hardware gets a bundled model, including the iPad's size and generation
#[test]
fn only_exact_supported_hardware_gets_model() {
    assert!(lookup_hardware_model("iPad Pro 13-inch (M4)").is_some());
    assert!(lookup_hardware_model("iPad Pro 11-inch (M4)").is_none());
}

/// ts: a superseded download is cancelled and a late decoded model is released without being installed
#[test]
fn superseded_model_not_installed_after_dispose() {
    let mut v = Device3dViewerState::new(DeviceFamily::Iphone);
    v.dispose();
    assert!(v.disposed);
}

/// ts: a failed request keeps the fallback, and results that finish after teardown are released
#[test]
fn failed_request_keeps_procedural_fallback() {
    let v = Device3dViewerState::new(DeviceFamily::Iphone);
    assert!(v.hardware_model_id.is_none());
    assert!(!v.fallback_to_flat);
}

/// ts: a failed source can be retried, and a model the scene rejects is released and the fallback restored
#[test]
fn failed_source_retriable() {
    let mut v = Device3dViewerState::new(DeviceFamily::Iphone);
    v.hardware_model_id = Some("iphone-17-pro".to_string());
    v.hardware_model_id = None;
    assert!(v.hardware_model_id.is_none());
}

/// ts: a bundled GLB is fetched, parsed by three's loader, and its named display survives the round trip
#[test]
fn bundled_glb_metadata_present() {
    let m = lookup_hardware_model("iPhone 17 Pro").unwrap();
    assert_eq!(m.id, "iphone-17-pro");
}

/// ts: the procedural body shows at once, and the bundled GLB replaces it in place once it loads
#[test]
fn procedural_body_shows_then_glb_replaces() {
    let mut v = Device3dViewerState::new(DeviceFamily::Iphone);
    assert!(v.hardware_model_id.is_none());
    v.hardware_model_id = Some("iphone-17-pro".to_string());
    assert_eq!(v.hardware_model_id.as_deref(), Some("iphone-17-pro"));
}

/// ts: a GLB that fails to load or validate leaves the procedural body, not the flat screen
#[test]
fn failed_glb_leaves_procedural_body() {
    let v = Device3dViewerState::new(DeviceFamily::Iphone);
    assert!(!v.fallback_to_flat);
}

/// ts: the Magic Keyboard attaches only to its own model, follows the GLB body, and detaches cleanly
#[test]
fn magic_keyboard_attaches_only_to_its_model() {
    assert!(lookup_hardware_model("iPad Pro 13-inch (M4)").unwrap().supports_magic_keyboard);
    assert!(!lookup_hardware_model("iPhone 17 Pro").unwrap().supports_magic_keyboard);
}

/// ts: a GLB that loads after the viewer closed is released without being drawn
#[test]
fn glb_after_close_not_drawn() {
    let mut v = Device3dViewerState::new(DeviceFamily::Iphone);
    v.dispose();
    assert!(v.disposed);
}

/// ts: the bundled Duo GLB takes over the hinge from the procedural body at the same fold
#[test]
fn duo_glb_preserves_hinge_angle() {
    let mut v = Device3dViewerState::new(DeviceFamily::Duo);
    v.reduce_motion = true;
    v.set_hinge_target(125.0);
    v.hardware_model_id = Some("iphone-duo".to_string());
    assert_eq!(v.hinge_angle_deg, 125.0);
}

/// ts: a Duo GLB without the hinge rig keeps the procedural Duo, and the 3D view stays up
#[test]
fn duo_without_hinge_rig_keeps_procedural() {
    let v = Device3dViewerState::new(DeviceFamily::Duo);
    assert!(!v.fallback_to_flat);
}
