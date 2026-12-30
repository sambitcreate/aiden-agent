//! port-of: main/services/computer-use/computer-use-tool.test.ts
//!
//! rust-only: cases that main #1245 added to `main/services/computer-use/computer-use-tool.test.ts`; the
//! TypeScript in this tree does not have them yet.
//!
//! What a read of a window keeps, filters and reports, and how it lists windows and apps.

use super::*;

/// The driver's Safari-sized window-sharing overlay.
fn sharing_indicator() -> Value {
    json!({
        "pid": 42, "window_id": 999, "app_name": "Safari", "title": "Window",
        "bounds": { "x": 100, "y": 50, "width": 200, "height": 100 }, "layer": 0, "z_index": 99,
        "is_on_screen": true, "kind": "window_sharing_indicator"
    })
}

async fn run(h: &Harness, id: &str, args: Value) -> ComputerUseToolResult {
    h.controller.execute(id, &args, None).await.unwrap()
}

fn last_read(h: &Harness) -> Object {
    h.session.calls_named("get_window_state").pop().unwrap().args
}

/// Removes arguments from the session's copy of a tool schema, as an older or Linux driver lists it.
fn undeclare(h: &Harness, tool: &str, keys: &[&str]) {
    let mut catalog = h.session.catalog.lock().unwrap();
    let schema = catalog.get_mut(tool).and_then(|info| info.input_schema.as_mut()).unwrap();
    let properties = schema.as_object_mut().unwrap().get_mut("properties").and_then(Value::as_object_mut).unwrap();
    for key in keys {
        assert!(properties.remove(key).is_some(), "{tool} declares {key}");
    }
}

async fn refused_pixels(h: &Harness, id: &str) {
    let args = json!({ "action": "click", "coordinate": [10, 10] });
    let err = h.controller.approval_for(&args, None).await.unwrap_err();
    assert_eq!(err.code(), Some("snapshot_required"), "{id}");
}

/// rust-only: #1245: list_windows forwards pid and app filters and list_apps supports running_only
#[tokio::test]
async fn list_windows_forwards_its_filters_and_list_apps_supports_running_only() {
    let h = harness(false, 0);
    h.session.driver.lock().unwrap().apps.push(json!({
        "pid": 0, "name": "StoppedApp", "bundle_id": "com.example.stopped", "running": false, "active": false
    }));
    let windows =
        payload_of(&run(&h, "windows", json!({ "action": "list_windows", "pid": 42, "app": "Safari" })).await);
    assert_eq!(windows.get("count"), Some(&json!(1)));
    assert_eq!(windows.get("windows").and_then(Value::as_array).and_then(|w| obj_get(&w[0], "pid")), Some(&json!(42)));
    assert_eq!(
        Value::Object(h.session.calls_named("list_windows").remove(0).args),
        json!({ "app": "Safari", "pid": 42 })
    );
    let names = |payload: &Object| -> Vec<String> {
        let apps = payload.get("apps").and_then(Value::as_array).unwrap();
        apps.iter().map(|app| js_str(obj_get(app, "name"))).collect()
    };
    let running = payload_of(&run(&h, "running", json!({ "action": "list_apps", "running_only": true })).await);
    assert_eq!(running.get("running_only"), Some(&json!(true)));
    assert_eq!(names(&running), ["Safari", "Hidden App", "Finder"]);
    let all = payload_of(&run(&h, "all", json!({ "action": "list_apps" })).await);
    assert_eq!((all.get("running_only"), names(&all).len()), (None, 4));
    h.controller.close().await;
}

/// rust-only: #1245: ax re-capture of the same unchanged window preserves screenshot dimensions for pixel actions
#[tokio::test]
async fn an_ax_read_of_the_same_unchanged_window_keeps_its_screenshot_for_pixels() {
    let h = harness(true, 0);
    let pixels = json!({ "action": "click", "coordinate": [10, 10] });
    capture(&h.controller, "som").await;
    capture(&h.controller, "ax").await;
    approved(&h.controller, "pixel-after-ax", &pixels).await.unwrap();
    assert_eq!(h.session.calls_named("click").len(), 1);

    capture(&h.controller, "ax").await;
    refused_pixels(&h, "after an action").await;

    capture(&h.controller, "som").await;
    h.session.resize_safari(50);
    capture(&h.controller, "ax").await;
    refused_pixels(&h, "after a resize").await;
    h.controller.close().await;
}

/// An approval given while an earlier read was current never runs after another read, even when
/// the screenshot itself is kept.
#[tokio::test]
async fn a_later_read_voids_an_earlier_pixel_approval() {
    let h = harness(true, 0);
    capture(&h.controller, "som").await;
    let pixels = json!({ "action": "click", "coordinate": [10, 10] });
    let approval = h.controller.approval_for(&pixels, None).await.unwrap().unwrap();
    h.controller.authorize("early", &pixels, &approval).unwrap();
    capture(&h.controller, "ax").await;
    assert!(h.controller.execute("early", &pixels, None).await.is_err());
    assert!(h.controller.authorize("again", &pixels, &approval).is_err());
    assert_eq!(h.session.calls_named("click").len(), 0);
    h.controller.close().await;
}

/// rust-only: #1245: list_windows omits macOS window_sharing_indicator overlays
#[tokio::test]
async fn list_windows_leaves_out_the_window_sharing_overlay() {
    let h = harness(false, 0);
    h.session.driver.lock().unwrap().windows.insert(0, sharing_indicator());
    let listed = payload_of(&run(&h, "list", json!({ "action": "list_windows", "app": "Safari" })).await);
    let ids: Vec<_> = listed.get("windows").and_then(Value::as_array).unwrap().iter().collect();
    assert_eq!(ids.iter().map(|w| num(obj_get(w, "window_id"))).collect::<Vec<_>>(), [Some(7.0)]);
    h.controller.close().await;
}

/// rust-only: #1245: window_sharing_indicator as sole match yields no windows on list_windows and capture
#[tokio::test]
async fn a_window_sharing_overlay_alone_is_no_window() {
    let h = harness(false, 0);
    h.session.driver.lock().unwrap().windows = vec![sharing_indicator()];
    let sole = payload_of(&run(&h, "sole", json!({ "action": "list_windows", "app": "Safari" })).await);
    assert_eq!((sole.get("count"), sole.get("windows")), (Some(&json!(0)), Some(&json!([]))));
    let args = json!({ "action": "capture", "mode": "ax", "app": "Safari" });
    let err = h.controller.execute("capture", &args, None).await.unwrap_err();
    assert!(err.to_string().contains("No window matched app \"Safari\""), "{err}");
    h.controller.close().await;
}

/// rust-only: #1245: post_action_wait is set to none on capture_after mutations and omitted when schema lacks it
#[tokio::test]
async fn optional_driver_arguments_are_sent_only_when_the_schema_declares_them() {
    let h = harness(true, 0);
    capture(&h.controller, "som").await;
    let click = json!({ "action": "click", "element": 0, "capture_after": true });
    approved(&h.controller, "click", &click).await.unwrap();
    assert_eq!(h.session.calls_named("click")[0].args.get("post_action_wait"), Some(&json!("none")));

    undeclare(&h, "type_text", &["post_action_wait", "literal"]);
    let typing = json!({ "action": "type", "text": "hello</tag>", "capture_after": true });
    approved(&h.controller, "type", &typing).await.unwrap();
    let typed = h.session.calls_named("type_text").remove(0).args;
    assert_eq!((typed.get("post_action_wait"), typed.get("literal")), (None, None));
    h.controller.close().await;
}

/// rust-only: #1245: target snapshot state machine preserves capture preferences across ax, changes_only, focus_app, and text-only degraded vision
#[tokio::test]
async fn a_capture_after_looks_the_way_the_model_last_looked() {
    // vision(1024), then ax: the capture after the click is a vision(1024) one.
    let h = harness(true, 0);
    let vision = json!({ "action": "capture", "mode": "vision", "app": "Safari", "max_image_dimension": 1024 });
    run(&h, "vision", vision).await;
    capture(&h.controller, "ax").await;
    let click = json!({ "action": "click", "element": 0, "capture_after": true });
    let after = payload_of(&approved(&h.controller, "click", &click).await.unwrap());
    assert_eq!(after.get("capture").and_then(|c| obj_get(c, "mode")), Some(&json!("vision")));
    let read = last_read(&h);
    assert_eq!(read.get("include_accessibility_tree"), Some(&json!(false)));
    assert_eq!(read.get("max_image_dimension"), Some(&json!(1024)));
    h.controller.close().await;

    // som(512), then changes_only, then focus_app on the same window: still som(512).
    let h = harness(true, 0);
    let som = json!({ "action": "capture", "mode": "som", "app": "Safari", "max_image_dimension": 512 });
    run(&h, "som", som).await;
    let changes = json!({ "action": "capture", "mode": "ax", "app": "Safari", "changes_only": true });
    assert_eq!(run(&h, "changes", changes).await.details.changes_only, Some(true));
    let typing = json!({ "action": "type", "text": "hi", "capture_after": true });
    approved(&h.controller, "type", &typing).await.unwrap();
    let read = last_read(&h);
    assert_eq!(read.get("max_image_dimension"), Some(&json!(512)));
    assert_eq!(read.get("tree_format"), Some(&json!("elements")));
    let focus = json!({ "action": "focus_app", "app": "Safari", "capture_after": true });
    approved(&h.controller, "focus", &focus).await.unwrap();
    assert_eq!(last_read(&h).get("max_image_dimension"), Some(&json!(512)));
    // Another window starts over.
    let other = json!({ "action": "focus_app", "app": "Finder", "capture_after": true });
    approved(&h.controller, "other", &other).await.unwrap();
    assert_eq!(last_read(&h).get("max_image_dimension"), None);
    h.controller.close().await;

    // A model that reads no images asked for vision: the next capture lists elements, with no note.
    let h = harness(false, 0);
    assert_eq!(capture(&h.controller, "vision").await.details.degraded_to_accessibility, Some(true));
    let after = payload_of(&approved(&h.controller, "type", &typing).await.unwrap());
    let read = after.get("capture").unwrap();
    assert_eq!((obj_get(read, "mode"), obj_get(read, "note")), (Some(&json!("som")), None));
    assert!(obj_get(read, "elements").and_then(Value::as_array).is_some_and(|rows| !rows.is_empty()));
    h.controller.close().await;
}

/// rust-only: #1245: Linux platform retires screenshot frame on ax re-capture and falls back to PNG when schema omits screenshot_format
#[tokio::test]
async fn a_linux_ax_read_retires_the_screenshot_and_its_screenshots_are_png() {
    let h = harness(true, 0);
    h.session.driver.lock().unwrap().platform = TargetPlatform::Linux;
    undeclare(&h, "get_window_state", &["screenshot_format", "screenshot_quality"]);
    let som = capture(&h.controller, "som").await;
    assert_eq!(image_mime(&som.content[1]), Some("image/png"));
    let read = last_read(&h);
    assert_eq!((read.get("screenshot_format"), read.get("screenshot_quality")), (None, None));
    capture(&h.controller, "ax").await;
    refused_pixels(&h, "linux").await;
    h.controller.close().await;
}

/// rust-only: #1245: forwards query and max_depth on capture, on_screen_only on list_windows, and surfaces bounded observations, committed, and hint
#[tokio::test]
async fn filters_reach_the_driver_and_its_extra_answers_are_bounded() {
    let h = harness(false, 0);
    {
        let mut driver = h.session.driver.lock().unwrap();
        driver.elements_fn = Arc::new(|_| {
            vec![
                json!({ "role": "AXButton", "label": "Save", "depth": 1, "frame": { "x": 110, "y": 60, "w": 20, "h": 20 } }),
                json!({ "role": "AXButton", "label": "Deep", "depth": 8, "frame": { "x": 140, "y": 60, "w": 20, "h": 20 } }),
            ]
        });
        driver.observations = Some(vec![
            json!({ "role": "AXStaticText", "label": "Total", "value": "42", "depth": 2, "parent_index": 0, "raw_secret": "MUST_NOT_LEAK" }),
            json!("Status: Ready"),
            json!({ "raw_secret": "MUST_NOT_LEAK" }),
            json!("  "),
        ]);
        driver.observations_truncated = true;
    }
    let listed = payload_of(&run(&h, "list", json!({ "action": "list_windows", "on_screen_only": true })).await);
    assert_eq!(listed.get("on_screen_only"), Some(&json!(true)));
    assert_eq!(listed.get("count"), Some(&json!(2)), "the hidden window is left out");
    assert_eq!(h.session.calls_named("list_windows")[0].args.get("on_screen_only"), Some(&json!(true)));

    let filtered = json!({ "action": "capture", "mode": "ax", "app": "Safari", "query": "Save", "max_depth": 3 });
    let captured = payload_of(&run(&h, "filtered", filtered).await);
    let read = last_read(&h);
    assert_eq!((read.get("query"), read.get("max_depth")), (Some(&json!("Save")), Some(&json!(3))));
    let rows = captured.get("elements").and_then(Value::as_array).unwrap();
    assert_eq!(rows.iter().map(|row| js_str(obj_get(row, "label"))).collect::<Vec<_>>(), ["Save"]);
    assert_eq!(captured.get("total_elements"), Some(&json!(2)));
    assert_eq!(captured.get("observations_truncated"), Some(&json!(true)));
    assert_eq!(
        captured.get("observations"),
        Some(&json!([
            { "role": "AXStaticText", "label": "Total", "value": "42", "depth": 2, "parent_index": 0 },
            "Status: Ready"
        ]))
    );

    h.session.set_sync_handler(|name, args, driver| match name {
        "set_value" => action_result(
            name,
            json!({
                "effect": "confirmed",
                "committed": "committed",
                "hint": format!("{}TRUNCATED_TAIL", "Try clicking parent AXRow. ".repeat(25))
            }),
        ),
        "click" => action_result(name, json!({ "committed": "bogus_value" })),
        _ => driver.call(name, args),
    });
    let set = json!({ "action": "set_value", "element": 0, "value": "42" });
    let set = approved(&h.controller, "set", &set).await.unwrap();
    assert_eq!(set.details.committed.as_deref(), Some("committed"));
    let payload = payload_of(&set);
    assert_eq!(payload.get("committed"), Some(&json!("committed")));
    let hint = payload.get("hint").and_then(Value::as_str).unwrap();
    assert!(hint.starts_with("Try clicking parent AXRow.") && hint.len() <= 400, "{hint}");
    assert!(!hint.contains("TRUNCATED_TAIL"));

    capture(&h.controller, "ax").await;
    let click = approved(&h.controller, "click", &json!({ "action": "click", "element": 0 })).await.unwrap();
    assert_eq!((click.details.committed.as_ref(), payload_of(&click).get("committed")), (None, None));
    h.controller.close().await;
}

/// More than 200 observations are cut and say so.
#[tokio::test]
async fn a_flood_of_observations_is_cut() {
    let h = harness(false, 0);
    h.session.driver.lock().unwrap().observations = Some((0..201).map(|n| json!(format!("row {n}"))).collect());
    let captured = payload_of(&capture(&h.controller, "ax").await);
    assert_eq!(captured.get("observations").and_then(Value::as_array).map(Vec::len), Some(200));
    assert_eq!(captured.get("observations_truncated"), Some(&json!(true)));
    h.controller.close().await;
}

/// A filtered read that hides a password field must not clear the warning on the next card.
#[tokio::test]
async fn a_filtered_read_never_hides_a_known_password_field() {
    let h = harness(false, 0);
    h.session.driver.lock().unwrap().elements_fn = Arc::new(|_| form_elements());
    let typing = json!({ "action": "type", "text": "abc" });
    capture(&h.controller, "ax").await;
    run(&h, "filtered", json!({ "action": "capture", "mode": "ax", "app": "Safari", "query": "Pay" })).await;
    let card = h.controller.approval_for(&typing, None).await.unwrap().unwrap();
    assert_eq!(card.secure_field_in_capture, Some(true));
    // A full read without the field does clear it.
    h.session.driver.lock().unwrap().elements_fn = Arc::new(|_| default_elements());
    capture(&h.controller, "ax").await;
    assert_eq!(h.controller.approval_for(&typing, None).await.unwrap().unwrap().secure_field_in_capture, None);
    h.controller.close().await;
}
