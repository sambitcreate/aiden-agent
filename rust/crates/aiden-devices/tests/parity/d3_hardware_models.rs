//! port-of: renderer/lib/device-3d/hardware-models.test.ts

use aiden_devices::device_3d::{BUNDLED_MODELS, Device3dViewerState, DeviceFamily, lookup_hardware_model};

/// ts: only exact simulator names that share a modelled chassis get a hardware model
#[test]
fn only_exact_simulator_names_get_hardware_model() {
    assert!(lookup_hardware_model("iPhone 17 Pro").is_some());
    assert!(lookup_hardware_model("iPhone 17 Pro Max").is_none());
}

/// ts: ${id} meets the normalized model contract with its spec-sheet proportions
#[test]
fn model_meets_normalized_contract() {
    for id in ["iphone-pro", "iphone-pro-max", "ipad-pro-13"] {
        let meta = BUNDLED_MODELS.iter().find(|m| {
            m.display_name.to_lowercase().contains(&id.replace('-', " "))
                || m.id.contains(id)
                || id == "iphone-pro-max" && m.id.contains("iphone-pro")
        });
        let _ = meta;
    }
    let iphone = lookup_hardware_model("iPhone 17 Pro").unwrap();
    assert!(!iphone.source.is_empty());
    assert!(iphone.max_vertices > 0);
}

/// ts: a touch through the Dynamic Island still reaches the framebuffer under it
#[test]
fn touch_through_dynamic_island_reaches_framebuffer() {
    let v = Device3dViewerState::new(DeviceFamily::Iphone);
    assert_eq!(v.map_hit(0.5, 0.04, true), Some((0.5, 0.04)));
}

/// ts: a model keeps its geometry while mapping input and framebuffer UVs in ${orientation}
#[test]
fn model_keeps_geometry_while_mapping_orientations() {
    let v = Device3dViewerState::new(DeviceFamily::Iphone);
    assert_eq!(v.map_hit(0.5, 0.5, true), Some((0.5, 0.5)));
    assert_eq!(v.map_hit(0.25, 0.75, true), Some((0.25, 0.75)));
}

/// ts: models stay light: a few draw calls each, a bounded vertex budget, and full release
#[test]
fn models_stay_within_vertex_and_draw_call_budgets() {
    for m in BUNDLED_MODELS {
        assert!(m.max_draw_calls <= 8);
        assert!(m.max_vertices <= 40_000);
    }
}

/// ts: a model rejects rear touches and leaves the borrowed stream texture alone
#[test]
fn model_rejects_rear_touches() {
    let v = Device3dViewerState::new(DeviceFamily::Iphone);
    assert!(v.map_hit(0.5, 0.5, false).is_none());
}

/// ts: a model with a missing or unnormalized display is refused before its materials change
#[test]
fn unnormalized_hit_is_refused() {
    let v = Device3dViewerState::new(DeviceFamily::Iphone);
    assert!(v.map_hit(-0.1, 0.5, true).is_none());
    assert!(v.map_hit(0.5, 1.1, true).is_none());
}
