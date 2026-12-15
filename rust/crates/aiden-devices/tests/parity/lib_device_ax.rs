//! port-of: renderer/lib/device-ax.test.ts
//!
//! Port of `renderer/lib/device-ax.test.ts`.

use std::collections::HashSet;

use aiden_devices::client::{
    AxNode, AxRect, DEVICE_AX_ELEMENT_LIMIT, DeviceAxTree, DeviceAxUnauthorizedError, DeviceScreenSize,
    ax_rect_to_display, device_ax_url, flatten_android_ax_snapshot, flatten_ios_ax_tree, hit_test_ax,
    read_device_ax_response,
};
use aiden_devices::shared::{DeviceOrientationValue, DevicePlatform, DeviceStreamGrant};
use serde_json::{Value, json};

use DeviceOrientationValue::{LandscapeLeft, LandscapeRight, Portrait, PortraitUpsideDown};

fn grant() -> DeviceStreamGrant {
    DeviceStreamGrant { origin: "http://127.0.0.1:4100".into(), token: "tok".into(), expires_at: 60_000 }
}

fn rect(x: f64, y: f64, width: f64, height: f64) -> AxRect {
    AxRect { x, y, width, height }
}

fn screen(width: f64, height: f64, orientation: DeviceOrientationValue) -> DeviceScreenSize {
    DeviceScreenSize { width, height, orientation }
}

#[track_caller]
fn close(actual: AxRect, expected: AxRect) {
    for (key, a, e) in [
        ("x", actual.x, expected.x),
        ("y", actual.y, expected.y),
        ("width", actual.width, expected.width),
        ("height", actual.height, expected.height),
    ] {
        assert!((a - e).abs() < 1e-9, "{key}: {a} ≈ {e}");
    }
}

fn hit(elements: &[AxNode], x: f64, y: f64) -> Option<&str> {
    hit_test_ax(elements, (x, y), |frame| frame).map(|node| node.label.as_str())
}

fn failed(error: &str) -> DeviceAxTree {
    DeviceAxTree { elements: Vec::new(), root: None, errors: vec![error.to_owned()] }
}

fn tree() -> Value {
    json!([{
        "type": "Application",
        "AXLabel": "Settings",
        "frame": { "x": 0, "y": 0, "width": 400, "height": 800 },
        "children": [
            { "type": "Button", "AXLabel": "General", "AXUniqueId": "general",
              "frame": { "x": 40, "y": 200, "width": 320, "height": 40 } },
            { "type": "Other", "frame": { "x": 0, "y": 0, "width": 400, "height": 800 },
              "children": [{ "type": "StaticText", "AXLabel": "Wi-Fi",
                             "frame": { "x": 60, "y": 210, "width": 80, "height": 20 } }] },
            { "type": "Image", "frame": { "x": 10, "y": 10, "width": 0, "height": 10 } },
        ],
    }])
}

fn flatten(tree: &Value) -> DeviceAxTree {
    flatten_ios_ax_tree(tree.as_array().unwrap())
}

/// ts: the tree flattens to frames normalized to the root, skipping full-screen and empty nodes
#[test]
fn the_tree_flattens_to_frames_normalized_to_the_root() {
    let DeviceAxTree { elements, root, .. } = flatten(&tree());
    assert_eq!(root, Some((400.0, 800.0)));
    let found: Vec<_> = elements.iter().map(|e| (e.id.as_str(), e.role.as_str(), e.label.as_str())).collect();
    assert_eq!(found, [("general", "Button", "General"), ("0.1.0", "StaticText", "Wi-Fi")]);
    close(elements[0].frame, rect(0.1, 0.25, 0.8, 0.05));
}

/// ts: the tree is capped and repeated ids stay unique
#[test]
fn the_tree_is_capped_and_repeated_ids_stay_unique() {
    let child = json!({ "type": "Cell", "AXUniqueId": "same", "frame": { "x": 1, "y": 1, "width": 10, "height": 10 } });
    let children = vec![child; DEVICE_AX_ELEMENT_LIMIT + 50];
    let elements =
        flatten(&json!([{ "frame": { "x": 0, "y": 0, "width": 100, "height": 100 }, "children": children }])).elements;
    assert_eq!(elements.len(), DEVICE_AX_ELEMENT_LIMIT);
    assert_eq!(elements.iter().map(|element| &element.id).collect::<HashSet<_>>().len(), elements.len());
}

/// ts: frames stay put when the tree and the stream share the device's orientation
#[test]
fn frames_stay_put_when_tree_and_stream_share_the_orientation() {
    let frame = rect(0.1, 0.2, 0.3, 0.1);
    close(ax_rect_to_display(frame, Some((400.0, 800.0)), Some(&screen(1179.0, 2556.0, Portrait))), frame);
    // A rotated stream (landscape-shaped) with a landscape tree.
    close(ax_rect_to_display(frame, Some((800.0, 400.0)), Some(&screen(2556.0, 1179.0, LandscapeLeft))), frame);
    close(ax_rect_to_display(frame, None, None), frame);
}

/// ts: interface frames turn into a raw portrait stream the same way touches do
#[test]
fn interface_frames_turn_into_a_raw_portrait_stream() {
    let frame = rect(0.1, 0.2, 0.3, 0.1);
    let raw = |orientation| screen(1179.0, 2556.0, orientation);
    // landscape_left: raw = (y, 1 - x), so the rect's x span becomes the raw y span from the bottom.
    close(ax_rect_to_display(frame, Some((800.0, 400.0)), Some(&raw(LandscapeLeft))), rect(0.2, 0.6, 0.1, 0.3));
    // landscape_right: raw = (1 - y, x).
    close(ax_rect_to_display(frame, Some((800.0, 400.0)), Some(&raw(LandscapeRight))), rect(0.7, 0.1, 0.1, 0.3));
    close(ax_rect_to_display(frame, Some((400.0, 800.0)), Some(&raw(PortraitUpsideDown))), rect(0.6, 0.7, 0.3, 0.1));
}

/// ts: a portrait tree for a landscape device turns into a rotated stream
#[test]
fn a_portrait_tree_for_a_landscape_device_turns_into_a_rotated_stream() {
    // The inverse of the landscape_left case above: back to interface space.
    let rotated = screen(2556.0, 1179.0, LandscapeLeft);
    close(ax_rect_to_display(rect(0.2, 0.6, 0.1, 0.3), Some((400.0, 800.0)), Some(&rotated)), rect(0.1, 0.2, 0.3, 0.1));
}

/// ts: hit testing picks the smallest element under the point
#[test]
fn hit_testing_picks_the_smallest_element_under_the_point() {
    let elements = flatten(&tree()).elements;
    assert_eq!(hit(&elements, 0.2, 0.27), Some("Wi-Fi"));
    assert_eq!(hit(&elements, 0.8, 0.27), Some("General"));
    assert_eq!(hit(&elements, 0.5, 0.9), None);
}

/// ts: the tree is fetched through the proxy, and helper errors are reported rather than thrown
#[test]
fn the_tree_is_read_through_the_proxy_and_helper_errors_are_reported() {
    let ios = DevicePlatform::Ios;
    assert_eq!(
        device_ax_url(&grant(), "local", ios, "ABCD-1234"),
        "http://127.0.0.1:4100/vendor/serve-sim/helper/ABCD-1234/ax?t=tok&host=local"
    );
    let read = |body: Value, status| read_device_ax_response(ios, status, &body.to_string());
    assert_eq!(read(tree(), 200).unwrap().elements.len(), 2);
    let unavailable = json!({ "error": "ax_unavailable", "message": "Accessibility is off" });
    assert_eq!(read(unavailable, 503), Ok(failed("Accessibility is off")));
    assert_eq!(read(json!({}), 401), Err(DeviceAxUnauthorizedError));
}

/// serve-emu's `/api/accessibility` snapshot: a flattened `uiautomator dump`, bounds in pixels.
fn android_snapshot() -> Value {
    let node = |id: &str, text: &str, description: &str, resource: &str, class: &str, b: [i32; 4]| {
        json!({ "id": id, "text": text, "contentDescription": description, "resourceId": resource, "className": class,
                "bounds": { "left": b[0], "top": b[1], "right": b[2], "bottom": b[3] } })
    };
    json!({
        "ok": true,
        "capturedAt": "2026-10-08T09:41:00.000Z",
        "screen": { "width": 1080, "height": 2400 },
        "nodes": [
            node("0", "", "", "", "android.widget.FrameLayout", [0, 0, 1080, 2400]),
            node("1", "Sign in", "", "com.example.shop:id/sign_in", "android.widget.Button", [100, 2000, 980, 2160]),
            node("2", "", "Profile", "", "android.widget.ImageView", [900, 120, 1020, 240]),
            node("3", "", "", "com.example.shop:id/title", "android.widget.TextView", [60, 300, 1020, 400]),
            { "id": "4", "text": "Broken", "className": "android.view.View",
              "bounds": { "left": 10, "top": 10, "right": 5, "bottom": 20 } },
        ],
    })
}

/// ts: an emulator's uiautomator nodes become normalized frames, labelled by text, description, or resource id
#[test]
fn an_emulators_nodes_become_normalized_labelled_frames() {
    let tree = flatten_android_ax_snapshot(&android_snapshot());
    assert_eq!(tree.root, Some((1080.0, 2400.0)));
    // The full-screen root is skipped like iOS's application frame; an inverted box is dropped.
    let found: Vec<_> = tree.elements.iter().map(|e| (e.label.as_str(), e.role.as_str())).collect();
    assert_eq!(found, [("Sign in", "Button"), ("Profile", "ImageView"), ("title", "TextView")]);
    close(tree.elements[0].frame, rect(100.0 / 1080.0, 2000.0 / 2400.0, 880.0 / 1080.0, 160.0 / 2400.0));
    // A point inside the button's pixels hits the button.
    assert_eq!(hit(&tree.elements, 540.0 / 1080.0, 2080.0 / 2400.0), Some("Sign in"));

    // Without a screen size the furthest bound stands in, so frames still land in 0..1.
    let mut unsized_snapshot = android_snapshot();
    unsized_snapshot.as_object_mut().unwrap().remove("screen");
    assert_eq!(flatten_android_ax_snapshot(&unsized_snapshot).root, Some((1080.0, 2400.0)));
    assert_eq!(flatten_android_ax_snapshot(&json!({ "ok": true, "nodes": [] })), DeviceAxTree::default());
    assert_eq!(flatten_android_ax_snapshot(&json!("nonsense")), DeviceAxTree::default());
}

/// ts: a landscape emulator's dump lines up with a landscape stream without remapping
#[test]
fn a_landscape_emulators_dump_lines_up_without_remapping() {
    // uiautomator reports rotated bounds, and serve-emu swaps the screen to match.
    let landscape = flatten_android_ax_snapshot(&json!({
        "ok": true,
        "screen": { "width": 2400, "height": 1080 },
        "nodes": [{ "id": "0", "text": "Play", "className": "android.widget.Button",
                    "bounds": { "left": 2000, "top": 100, "right": 2300, "bottom": 300 } }],
    }));
    let stream = screen(2400.0, 1080.0, LandscapeLeft);
    close(
        ax_rect_to_display(landscape.elements[0].frame, landscape.root, Some(&stream)),
        rect(2000.0 / 2400.0, 100.0 / 1080.0, 300.0 / 2400.0, 200.0 / 1080.0),
    );
}

/// ts: an emulator's tree is read from serve-emu for that serial, and dump failures are reported
#[test]
fn an_emulators_tree_is_read_from_serve_emu_for_that_serial() {
    let android = DevicePlatform::Android;
    assert_eq!(
        device_ax_url(&grant(), "local", android, "emulator-5554"),
        "http://127.0.0.1:4100/vendor/serve-emu/api/accessibility?device=emulator-5554&t=tok&host=local"
    );
    let read = |body: Value, status| read_device_ax_response(android, status, &body.to_string());
    assert_eq!(read(android_snapshot(), 200).unwrap().elements.len(), 3);
    let error = json!({ "ok": false, "error": "ERROR: could not get idle state." });
    assert_eq!(read(error, 400), Ok(failed("ERROR: could not get idle state.")));
    assert_eq!(read(json!({}), 401), Err(DeviceAxUnauthorizedError));
}
