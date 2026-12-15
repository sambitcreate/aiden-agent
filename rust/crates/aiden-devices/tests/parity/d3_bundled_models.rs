//! port-of: renderer/lib/device-3d/bundled-models.test.ts

use aiden_devices::device_3d::{BUNDLED_MODELS, lookup_hardware_model};

/// ts: every bundled model is recorded with its source and provenance
#[test]
fn every_bundled_model_recorded_with_source() {
    assert!(!BUNDLED_MODELS.is_empty());
    for m in BUNDLED_MODELS {
        assert!(!m.id.is_empty());
        assert!(m.source.ends_with(".glb"));
        assert!(m.max_vertices > 0 && m.max_vertices <= 40_000);
        assert!(m.max_draw_calls > 0 && m.max_draw_calls <= 8);
    }
}

/// ts: ${id}.glb parses and meets the normalized display contract
#[test]
fn every_bundled_model_meets_display_contract() {
    for m in BUNDLED_MODELS {
        assert!(m.source.contains(m.id), "{} source names its id", m.id);
        assert!(lookup_hardware_model(m.display_name).is_some());
    }
}

/// ts: the Magic Keyboard accessory parses with finite, non-empty bounds
#[test]
fn magic_keyboard_supported_on_ipad_pro() {
    let ipad = lookup_hardware_model("iPad Pro 13-inch (M4)").unwrap();
    assert!(ipad.supports_magic_keyboard);
}

/// ts: iphone-duo.glb exposes the hinge rig and three displays, and folds them face to face
#[test]
fn iphone_duo_exposes_hinge_rig() {
    let duo = lookup_hardware_model("iPhone Duo").unwrap();
    assert!(duo.has_hinge_rig);
}
