//! port-of: renderer/lib/browser-ui-state.test.ts

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use aiden_browser::types::{
    BROWSER_VIEWPORT_PRESETS, BrowserAnnotation, BrowserAppearance, BrowserBounds, BrowserCommandResult,
    BrowserElement, BrowserImage, BrowserSnapshot, BrowserState, BrowserTab, BrowserViewport, BrowserViewportMode,
    chat_browser_state,
};
use aiden_browser::ui_state::{
    BROWSER_NATIVE_OCCLUDER_SELECTOR, BrowserPresentationQueue, OcclusionMutation, OcclusionTree,
    ViewportResizeDimension, accept_browser_state, browser_annotation_crop_bounds, browser_annotation_region,
    browser_bounds_from_rect, browser_element_at_point, browser_native_view_obstructed, browser_occlusion_mutated,
    browser_occlusion_scrolled, resize_browser_viewport, saved_browser_screenshot_path, valid_browser_viewport,
};
use serde_json::json;

fn empty_state(workspace_id: &str, revision: u64) -> BrowserState {
    let mut s = BrowserState::empty(workspace_id);
    s.revision = revision;
    s
}

fn stub_tab(id: &str, chat_id: Option<&str>, selected_in_chat: bool) -> BrowserTab {
    BrowserTab {
        id: id.to_owned(),
        workspace_id: "ws".to_owned(),
        profile_id: "default".to_owned(),
        presentation_chat_id: chat_id.map(str::to_owned),
        selected_in_chat: selected_in_chat.then_some(true),
        url: "about:blank".to_owned(),
        title: "New tab".to_owned(),
        favicon: None,
        loading: false,
        can_go_back: false,
        can_go_forward: false,
        error: None,
        crashed: false,
        audible: false,
        muted: false,
        viewport: BrowserViewport::default(),
        appearance: BrowserAppearance::System,
        zoom: 1.0,
        recording: false,
        agent_controlling: false,
        floating: false,
        picture_in_picture: None,
        visible: None,
        grabbing: None,
        held_for_person: None,
    }
}

/// ts: browser updates reject another workspace and an older revision
#[test]
fn browser_updates_reject_another_workspace_and_an_older_revision() {
    let current = empty_state("a", 5);
    assert_eq!(accept_browser_state(Some(&current), empty_state("b", 8), "a"), Some(current.clone()));
    assert_eq!(accept_browser_state(Some(&current), empty_state("a", 4), "a"), Some(current.clone()));
    let next = empty_state("a", 6);
    assert_eq!(accept_browser_state(Some(&current), next.clone(), "a"), Some(next));
}

/// ts: a chat restores its selected live browser guest while another chat uses the workspace browser
#[test]
fn a_chat_restores_its_selected_live_browser_guest_while_another_chat_uses_the_workspace_browser() {
    let mut state = empty_state("ws", 1);
    state.active_tab_id = Some("b".to_owned());
    state.tabs = vec![
        stub_tab("a1", Some("first"), false),
        stub_tab("a2", Some("first"), true),
        stub_tab("b", Some("second"), false),
    ];
    let first = chat_browser_state(&state, Some("first"));
    let first_ids: Vec<&str> = first.tabs.iter().map(|t| t.id.as_str()).collect();
    assert_eq!(first_ids, vec!["a1", "a2"]);
    assert_eq!(first.active_tab_id.as_deref(), Some("a2"));
    assert_eq!(chat_browser_state(&state, Some("third")).active_tab_id, None);
    assert_eq!(chat_browser_state(&state, Some("second")).active_tab_id.as_deref(), Some("b"));

    let mut shared = empty_state("ws", 2);
    shared.active_tab_id = Some("shared".to_owned());
    let mut by_chat = BTreeMap::new();
    by_chat.insert("first".to_owned(), "shared".to_owned());
    by_chat.insert("second".to_owned(), "b".to_owned());
    shared.selected_tab_id_by_chat = Some(by_chat);
    shared.tabs = vec![
        stub_tab("shared", None, false),
        stub_tab("a1", Some("first"), false),
        stub_tab("b", Some("second"), true),
    ];
    assert_eq!(chat_browser_state(&shared, Some("first")).active_tab_id.as_deref(), Some("shared"));
    assert_eq!(chat_browser_state(&shared, Some("second")).active_tab_id.as_deref(), Some("b"));
    assert_eq!(chat_browser_state(&shared, Some("third")).active_tab_id.as_deref(), Some("shared"));
}

/// ts: device dimensions have bounded area and lock ratio without accepting invalid edits
#[test]
fn device_dimensions_have_bounded_area_and_lock_ratio_without_accepting_invalid_edits() {
    assert_eq!(BROWSER_VIEWPORT_PRESETS.len(), 17);
    for preset in BROWSER_VIEWPORT_PRESETS {
        assert!(valid_browser_viewport(preset.width, preset.height));
    }
    assert!(!valid_browser_viewport(3840, 3840));
    assert!(!valid_browser_viewport(239, 240));
    let viewport = BrowserViewport {
        mode: BrowserViewportMode::Responsive,
        width: 800,
        height: 600,
        device_name: None,
        ratio_locked: Some(true),
    };
    assert_eq!(
        resize_browser_viewport(&viewport, 1200.0, 600.0, ViewportResizeDimension::Width),
        Some(BrowserViewport { width: 1200, height: 900, ..viewport.clone() })
    );
    assert_eq!(
        resize_browser_viewport(&viewport, 800.0, 900.0, ViewportResizeDimension::Height),
        Some(BrowserViewport { width: 1200, height: 900, ..viewport.clone() })
    );
    assert_eq!(resize_browser_viewport(&viewport, 200.0, 600.0, ViewportResizeDimension::Width), None);
}

/// ts: annotations normalize reverse drags and pick the smallest enclosing element
#[test]
fn annotations_normalize_reverse_drags_and_pick_the_smallest_enclosing_element() {
    assert_eq!(
        browser_annotation_region((50.0, 80.0), (10.0, 20.0)),
        BrowserBounds { x: 10.0, y: 20.0, width: 40.0, height: 60.0 }
    );
    let make_el = |r: &str, b: BrowserBounds| BrowserElement {
        ref_id: r.to_owned(),
        tag: "div".to_owned(),
        role: None,
        text: String::new(),
        selector: format!("#{r}"),
        bounds: b,
        attributes: Some(BTreeMap::new()),
        source: None,
    };
    let elements = vec![
        make_el("outer", BrowserBounds { x: 0.0, y: 0.0, width: 100.0, height: 100.0 }),
        make_el("inner", BrowserBounds { x: 5.0, y: 5.0, width: 20.0, height: 20.0 }),
    ];
    assert_eq!(browser_element_at_point(&elements, 10.0, 10.0).map(|e| e.ref_id.as_str()), Some("inner"));
    assert!(browser_element_at_point(&elements, 110.0, 110.0).is_none());
}

/// ts: native browser stays visible unless an overlay actually covers its slot
#[test]
fn native_browser_stays_visible_unless_an_overlay_actually_covers_its_slot() {
    let host = BrowserBounds { x: 800.0, y: 40.0, width: 400.0, height: 600.0 };
    assert!(!browser_native_view_obstructed(host, &[BrowserBounds { x: 80.0, y: 420.0, width: 320.0, height: 220.0 }]));
    assert!(browser_native_view_obstructed(host, &[BrowserBounds { x: 790.0, y: 100.0, width: 40.0, height: 40.0 }]));
    assert!(browser_native_view_obstructed(host, &[BrowserBounds { x: 0.0, y: 0.0, width: 1920.0, height: 1080.0 }]));
    assert!(!browser_native_view_obstructed(host, &[BrowserBounds { x: 800.0, y: 40.0, width: 0.0, height: 600.0 }]));
    assert!(BROWSER_NATIVE_OCCLUDER_SELECTOR.contains(r#"data-slot="popover-content""#));
    assert!(BROWSER_NATIVE_OCCLUDER_SELECTOR.contains(r#"data-slot="dialog-overlay""#));
    assert!(BROWSER_NATIVE_OCCLUDER_SELECTOR.contains("data-browser-occluder"));
    assert!(BROWSER_NATIVE_OCCLUDER_SELECTOR.contains(r#"[role="listbox"]"#));
}

/// ts: a modal's aria-hidden full-window overlay still occludes a browser outside the dialog
#[test]
fn a_modals_aria_hidden_full_window_overlay_still_occludes_a_browser_outside_the_dialog() {
    let viewport = BrowserBounds { x: 0.0, y: 0.0, width: 1600.0, height: 900.0 };
    let mut tree = OcclusionTree::new();
    let body = tree.add(None, &[], viewport);
    let overlay_portal = tree.add(Some(body), &[("aria-hidden", "true"), ("data-aria-hidden", "true")], viewport);
    tree.add(Some(overlay_portal), &[("data-slot", "dialog-overlay"), ("data-state", "open")], viewport);
    let content_portal = tree.add(Some(body), &[], viewport);
    let content_rect = BrowserBounds { x: 560.0, y: 300.0, width: 480.0, height: 300.0 };
    tree.add(
        Some(content_portal),
        &[("role", "dialog"), ("data-slot", "dialog-content"), ("data-state", "open")],
        content_rect,
    );
    let app = tree.add(Some(body), &[("aria-hidden", "true"), ("data-aria-hidden", "true")], viewport);
    tree.add(
        Some(app),
        &[("data-browser-occluder", ""), ("aria-hidden", "true")],
        BrowserBounds { x: 1200.0, y: 600.0, width: 300.0, height: 200.0 },
    );
    tree.add(
        Some(body),
        &[("role", "menu"), ("data-state", "closed")],
        BrowserBounds { x: 1200.0, y: 100.0, width: 200.0, height: 200.0 },
    );

    let browser_slot = BrowserBounds { x: 1100.0, y: 40.0, width: 480.0, height: 820.0 };
    assert!(!browser_native_view_obstructed(browser_slot, &[content_rect]));
    let occluders = tree.visible_browser_native_occluders(body);
    let slots: Vec<Option<&str>> =
        occluders.iter().map(|&id| tree.nodes[id].attrs.get("data-slot").map(String::as_str)).collect();
    assert_eq!(slots, vec![Some("dialog-overlay"), Some("dialog-content")]);
    let rects: Vec<BrowserBounds> = occluders.iter().map(|&id| tree.nodes[id].rect).collect();
    assert!(browser_native_view_obstructed(browser_slot, &rects));
}

/// ts: only mutations near the browser slot or its occluders ask for a new presentation
#[test]
fn only_mutations_near_the_browser_slot_or_its_occluders_ask_for_a_new_presentation() {
    let rect = BrowserBounds { x: 0.0, y: 0.0, width: 100.0, height: 100.0 };
    let mut tree = OcclusionTree::new();
    let body = tree.add(None, &[], rect);
    let split = tree.add(Some(body), &[], rect);
    let chat = tree.add(Some(split), &[], rect);
    let transcript = tree.add(Some(chat), &[], rect);
    let reply = tree.add(Some(transcript), &[], rect);
    let panel = tree.add(Some(split), &[], rect);
    let host = tree.add(Some(panel), &[], rect);
    let portal = tree.add(Some(body), &[], rect);
    let menu = tree.add(Some(portal), &[("role", "menu"), ("data-state", "open")], rect);
    let item = tree.add(Some(menu), &[], rect);

    let span = tree.add(Some(reply), &[], rect);
    assert!(!browser_occlusion_mutated(
        &tree,
        &[OcclusionMutation::ChildList { target: reply, added: vec![span], removed: vec![] }],
        host,
        &[menu],
    ));
    assert!(!browser_occlusion_mutated(&tree, &[OcclusionMutation::Attributes { target: reply }], host, &[menu]));
    assert!(browser_occlusion_mutated(&tree, &[OcclusionMutation::Attributes { target: panel }], host, &[menu]));
    assert!(browser_occlusion_mutated(&tree, &[OcclusionMutation::Attributes { target: chat }], host, &[menu]));
    assert!(browser_occlusion_mutated(&tree, &[OcclusionMutation::Attributes { target: menu }], host, &[menu]));
    assert!(browser_occlusion_mutated(&tree, &[OcclusionMutation::Attributes { target: item }], host, &[menu]));
    assert!(browser_occlusion_mutated(&tree, &[OcclusionMutation::Attributes { target: portal }], host, &[menu]));
    assert!(browser_occlusion_mutated(
        &tree,
        &[OcclusionMutation::ChildList { target: body, added: vec![], removed: vec![portal] }],
        host,
        &[menu],
    ));
    let dialog_wrap = tree.add(Some(body), &[], rect);
    tree.add(Some(dialog_wrap), &[("role", "dialog")], rect);
    assert!(browser_occlusion_mutated(
        &tree,
        &[OcclusionMutation::ChildList { target: body, added: vec![dialog_wrap], removed: vec![] }],
        host,
        &[menu],
    ));
    let popover = tree.add(Some(transcript), &[], rect);
    assert!(browser_occlusion_mutated(
        &tree,
        &[OcclusionMutation::Attributes { target: popover }],
        host,
        &[menu, popover],
    ));

    assert!(!browser_occlusion_scrolled(&tree, Some(transcript), host, &[menu]));
    assert!(browser_occlusion_scrolled(&tree, Some(panel), host, &[menu]));
    assert!(browser_occlusion_scrolled(&tree, None, host, &[menu]));
}

/// ts: native presentation never receives empty or nonfinite geometry
#[test]
fn native_presentation_never_receives_empty_or_nonfinite_geometry() {
    assert_eq!(browser_bounds_from_rect(BrowserBounds { x: 0.0, y: 0.0, width: 0.0, height: 10.0 }), None);
    assert_eq!(browser_bounds_from_rect(BrowserBounds { x: f64::NAN, y: 0.0, width: 10.0, height: 10.0 }), None);
    assert_eq!(
        browser_bounds_from_rect(BrowserBounds { x: 12.4, y: 40.6, width: 345.7, height: 299.2 }),
        Some(BrowserBounds { x: 12.0, y: 41.0, width: 346.0, height: 299.0 })
    );
}

/// ts: an old view's delayed hide cannot overtake its replacement's show
#[tokio::test]
async fn an_old_views_delayed_hide_cannot_overtake_its_replacements_show() {
    let queue = Arc::new(BrowserPresentationQueue::new());
    let calls = Arc::new(Mutex::new(Vec::<&'static str>::new()));
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();

    let q1 = Arc::clone(&queue);
    let c1 = Arc::clone(&calls);
    let old = tokio::spawn(async move {
        q1.enqueue(|| async move {
            rx.await.unwrap();
            c1.lock().unwrap().push("old-show");
            Ok::<_, &'static str>(())
        })
        .await
    });
    tokio::task::yield_now().await;

    let q2 = Arc::clone(&queue);
    let c2 = Arc::clone(&calls);
    let hide = tokio::spawn(async move {
        q2.enqueue(|| async move {
            c2.lock().unwrap().push("old-hide");
            Ok::<_, &'static str>(())
        })
        .await
    });
    tokio::task::yield_now().await;

    let q3 = Arc::clone(&queue);
    let c3 = Arc::clone(&calls);
    let next = tokio::spawn(async move {
        q3.enqueue(|| async move {
            c3.lock().unwrap().push("new-show");
            Ok::<_, &'static str>(())
        })
        .await
    });
    tokio::task::yield_now().await;

    assert!(calls.lock().unwrap().is_empty(), "the replacement waits for the in-flight presentation to settle");
    tx.send(()).unwrap();
    old.await.unwrap().unwrap();
    hide.await.unwrap().unwrap();
    next.await.unwrap().unwrap();
    assert_eq!(*calls.lock().unwrap(), vec!["old-show", "old-hide", "new-show"]);

    let err = queue.enqueue(|| async { Err::<(), _>("gone") }).await;
    assert!(err.is_err());
    queue
        .enqueue(|| {
            let c = Arc::clone(&calls);
            async move {
                c.lock().unwrap().push("retry");
                Ok::<_, &'static str>(())
            }
        })
        .await
        .unwrap();
    assert_eq!(calls.lock().unwrap().last().copied(), Some("retry"));
}

/// ts: annotation crops combine scaled DOM bounds with drawn regions and clamp to captured frame
#[test]
fn annotation_crops_combine_scaled_dom_bounds_with_drawn_regions_and_clamp_to_captured_frame() {
    let mut tab = stub_tab("t1", None, false);
    tab.viewport = BrowserViewport {
        mode: BrowserViewportMode::Responsive,
        width: 500,
        height: 400,
        device_name: None,
        ratio_locked: None,
    };
    let snapshot = BrowserSnapshot {
        tab,
        text: String::new(),
        elements: Vec::new(),
        image: None,
        image_note: None,
        diagnostics: Vec::new(),
        accessibility_tree: None,
        console_entries: None,
        network_entries: None,
        action_timeline: None,
    };
    let element = BrowserElement {
        ref_id: "e1".to_owned(),
        tag: "div".to_owned(),
        role: None,
        text: String::new(),
        selector: "div".to_owned(),
        bounds: BrowserBounds { x: 10.0, y: 20.0, width: 30.0, height: 40.0 },
        attributes: None,
        source: None,
    };
    let annotation = BrowserAnnotation {
        url: "http://localhost".to_owned(),
        comment: String::new(),
        image: Some(BrowserImage { data: String::new(), mime_type: "image/png".to_owned(), width: 1000, height: 800 }),
        image_bounds: None,
        elements: vec![element],
        regions: vec![BrowserBounds { x: 200.0, y: 300.0, width: 40.0, height: 30.0 }],
        strokes: Vec::new(),
    };
    assert_eq!(
        browser_annotation_crop_bounds(&annotation, &snapshot),
        Some(BrowserBounds { x: 12.0, y: 32.0, width: 236.0, height: 306.0 })
    );
    let clamped = BrowserAnnotation {
        elements: Vec::new(),
        regions: vec![BrowserBounds { x: -10.0, y: -20.0, width: 1040.0, height: 850.0 }],
        ..annotation.clone()
    };
    assert_eq!(
        browser_annotation_crop_bounds(&clamped, &snapshot),
        Some(BrowserBounds { x: 0.0, y: 0.0, width: 1000.0, height: 800.0 })
    );
    let no_image = BrowserAnnotation { image: None, ..annotation };
    assert_eq!(browser_annotation_crop_bounds(&no_image, &snapshot), None);
}

/// ts: canceling a screenshot Save dialog is not reported as a saved file
#[test]
fn canceling_a_screenshot_save_dialog_is_not_reported_as_a_saved_file() {
    let state = empty_state("workspace", 1);
    assert_eq!(saved_browser_screenshot_path(None), None);
    assert_eq!(
        saved_browser_screenshot_path(Some(&BrowserCommandResult { state: state.clone(), tab_id: None, value: None })),
        None
    );
    assert_eq!(
        saved_browser_screenshot_path(Some(&BrowserCommandResult {
            state: state.clone(),
            tab_id: None,
            value: Some(json!({ "path": "" }))
        })),
        None
    );
    assert_eq!(
        saved_browser_screenshot_path(Some(&BrowserCommandResult {
            state: state.clone(),
            tab_id: None,
            value: Some(json!({ "path": "   " }))
        })),
        None
    );
    assert_eq!(
        saved_browser_screenshot_path(Some(&BrowserCommandResult {
            state: state.clone(),
            tab_id: None,
            value: Some(json!({ "path": 42 }))
        })),
        None
    );
    assert_eq!(
        saved_browser_screenshot_path(Some(&BrowserCommandResult {
            state,
            tab_id: None,
            value: Some(json!({ "path": "/tmp/browser-screenshot.png" })),
        })),
        Some("/tmp/browser-screenshot.png".to_owned())
    );
}
