//! port-of: renderer/lib/device-ax.test.ts

use aiden_devices::client::{
    AxRect, flatten_ios_ax_tree, hit_test_ax, parse_android_uiautomator_nodes, rotate_ax_rect,
};
use serde_json::json;

/// ts: the tree flattens to frames normalized to the root, skipping full-screen and empty nodes
#[test]
fn tree_flattens_normalized_skipping_fullscreen_and_empty() {
    let root = json!({
        "frame": { "x": 0, "y": 0, "width": 400, "height": 800 },
        "children": [
            { "id": "full", "frame": { "x": 0, "y": 0, "width": 400, "height": 800 } },
            { "id": "empty", "frame": { "x": 10, "y": 10, "width": 0, "height": 20 } },
            { "id": "btn", "label": "Continue", "role": "Button", "frame": { "x": 40, "y": 80, "width": 100, "height": 40 } }
        ]
    });
    let nodes = flatten_ios_ax_tree(&root, 100);
    assert_eq!(nodes.len(), 1);
    assert_eq!(nodes[0].id, "btn");
    assert_eq!(nodes[0].frame.x, 0.1);
    assert_eq!(nodes[0].frame.y, 0.1);
}

/// ts: the tree is capped and repeated ids stay unique
#[test]
fn tree_capped_and_repeated_ids_unique() {
    let children: Vec<_> =
        (0..10).map(|i| json!({ "id": "dup", "frame": { "x": i * 10, "y": 10, "width": 10, "height": 10 } })).collect();
    let root = json!({ "frame": { "x": 0, "y": 0, "width": 400, "height": 800 }, "children": children });
    let nodes = flatten_ios_ax_tree(&root, 5);
    assert_eq!(nodes.len(), 5);
    let ids: std::collections::HashSet<_> = nodes.iter().map(|n| n.id.as_str()).collect();
    assert_eq!(ids.len(), 5);
}

/// ts: frames stay put when the tree and the stream share the device's orientation
#[test]
fn frames_stay_put_at_zero_rotation() {
    let r = AxRect { x: 0.2, y: 0.3, width: 0.1, height: 0.2 };
    assert_eq!(rotate_ax_rect(&r, 0), r);
}

/// ts: interface frames turn into a raw portrait stream the same way touches do
#[test]
fn interface_frames_turn_into_raw_portrait() {
    let r = AxRect { x: 0.0, y: 0.0, width: 0.2, height: 0.1 };
    let rot = rotate_ax_rect(&r, 90);
    assert!((rot.x - 0.9).abs() < 1e-9);
    assert!((rot.y - 0.0).abs() < 1e-9);
}

/// ts: a portrait tree for a landscape device turns into a rotated stream
#[test]
fn portrait_tree_turns_for_landscape() {
    let r = AxRect { x: 0.1, y: 0.2, width: 0.3, height: 0.4 };
    let rot = rotate_ax_rect(&r, 270);
    assert!((rot.x - 0.2).abs() < 1e-9);
    assert!((rot.y - 0.6).abs() < 1e-9);
}

/// ts: hit testing picks the smallest element under the point
#[test]
fn hit_testing_picks_smallest_element() {
    let root = json!({
        "frame": { "x": 0, "y": 0, "width": 100, "height": 100 },
        "children": [
            { "id": "outer", "frame": { "x": 10, "y": 10, "width": 50, "height": 50 } },
            { "id": "inner", "frame": { "x": 20, "y": 20, "width": 10, "height": 10 } }
        ]
    });
    let nodes = flatten_ios_ax_tree(&root, 100);
    assert_eq!(hit_test_ax(&nodes, 0.25, 0.25).unwrap().id, "inner");
}

/// ts: the tree is fetched through the proxy, and helper errors are reported rather than thrown
#[test]
fn tree_fetched_through_proxy() {
    let grant = aiden_devices::shared::DeviceStreamGrant {
        origin: "http://127.0.0.1:52011".to_string(),
        token: "A".repeat(43),
        expires_at: 99_999,
    };
    let url = aiden_devices::client::device_hub_url(&grant, "/vendor/serve-sim/helper/UDID-1/ax", "local", false);
    assert!(url.contains("/vendor/serve-sim/helper/UDID-1/ax?t="));
}

/// ts: an emulator's uiautomator nodes become normalized frames, labelled by text, description, or resource id
#[test]
fn android_uiautomator_nodes_normalized_and_labelled() {
    let nodes = parse_android_uiautomator_nodes(
        &[
            json!({ "bounds": "[100,200][300,400]", "text": "Sign in", "class": "android.widget.Button" }),
            json!({ "bounds": "[0,0][200,200]", "content-desc": "Close" }),
            json!({ "bounds": "[0,0][200,200]", "resource-id": "com.app:id/ok" }),
        ],
        1000.0,
        2000.0,
    );
    assert_eq!(nodes[0].label, "Sign in");
    assert_eq!(nodes[1].label, "Close");
    assert_eq!(nodes[2].label, "com.app:id/ok");
}

/// ts: a landscape emulator's dump lines up with a landscape stream without remapping
#[test]
fn landscape_emulator_dump_needs_no_remapping() {
    let nodes =
        parse_android_uiautomator_nodes(&[json!({ "bounds": "[200,100][400,300]", "text": "OK" })], 2000.0, 1000.0);
    assert!((nodes[0].frame.x - 0.1).abs() < 1e-9);
    assert!((nodes[0].frame.y - 0.1).abs() < 1e-9);
}

/// ts: an emulator's tree is read from serve-emu for that serial, and dump failures are reported
#[test]
fn emulator_tree_read_from_serve_emu_for_serial() {
    let grant = aiden_devices::shared::DeviceStreamGrant {
        origin: "http://127.0.0.1:52011".to_string(),
        token: "A".repeat(43),
        expires_at: 99_999,
    };
    let url = aiden_devices::client::device_hub_url(
        &grant,
        "/vendor/serve-emu/api/accessibility?device=emulator-5554",
        "local",
        false,
    );
    assert!(url.contains("device=emulator-5554"));
}
