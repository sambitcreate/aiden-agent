//! port-of: renderer/lib/browser-annotation-editing.test.ts

use std::collections::BTreeMap;

use aiden_browser::annotations::{
    AnnotationDimension, AnnotationMarks, BrowserStylePreview, browser_annotation_dimension_styles,
    browser_annotation_element_bounds, browser_annotation_style_preview, erase_browser_annotation_at_point,
};
use aiden_browser::types::{
    BrowserAppearance, BrowserBounds, BrowserElement, BrowserImage, BrowserSnapshot, BrowserTab, BrowserViewport,
    BrowserViewportMode,
};

fn sample_element(ref_id: &str) -> BrowserElement {
    BrowserElement {
        ref_id: ref_id.to_owned(),
        tag: "div".to_owned(),
        role: None,
        text: String::new(),
        selector: "#one".to_owned(),
        bounds: BrowserBounds { x: 10.0, y: 10.0, width: 30.0, height: 30.0 },
        attributes: None,
        source: None,
    }
}

fn sample_snapshot() -> BrowserSnapshot {
    BrowserSnapshot {
        tab: BrowserTab {
            id: "t1".to_owned(),
            workspace_id: "ws".to_owned(),
            profile_id: "default".to_owned(),
            presentation_chat_id: None,
            selected_in_chat: None,
            url: "http://localhost".to_owned(),
            title: "Test".to_owned(),
            favicon: None,
            loading: false,
            can_go_back: false,
            can_go_forward: false,
            error: None,
            crashed: false,
            audible: false,
            muted: false,
            viewport: BrowserViewport {
                mode: BrowserViewportMode::Responsive,
                width: 100,
                height: 200,
                device_name: None,
                ratio_locked: None,
            },
            appearance: BrowserAppearance::System,
            zoom: 1.0,
            recording: false,
            agent_controlling: false,
            floating: false,
            picture_in_picture: None,
            visible: None,
            grabbing: None,
            held_for_person: None,
        },
        text: String::new(),
        elements: Vec::new(),
        image: Some(BrowserImage { data: String::new(), mime_type: "image/png".to_owned(), width: 200, height: 300 }),
        image_note: None,
        diagnostics: Vec::new(),
        accessibility_tree: None,
        console_entries: None,
        network_entries: None,
        action_timeline: None,
    }
}

/// ts: selected element bounds use both captured image scales
#[test]
fn selected_element_bounds_use_both_captured_image_scales() {
    let element = sample_element("one");
    let snapshot = sample_snapshot();
    assert_eq!(
        browser_annotation_element_bounds(&element, &snapshot, None),
        BrowserBounds { x: 20.0, y: 15.0, width: 60.0, height: 45.0 }
    );
}

/// ts: eraser removes the topmost element, then regions and strokes without disturbing other marks
#[test]
fn eraser_removes_the_topmost_element_then_regions_and_strokes_without_disturbing_other_marks() {
    let snapshot = sample_snapshot();
    let marks = AnnotationMarks {
        elements: vec![sample_element("one"), sample_element("two")],
        regions: vec![BrowserBounds { x: 20.0, y: 15.0, width: 60.0, height: 45.0 }],
        strokes: vec![vec![(20.0, 15.0), (80.0, 60.0)]],
    };
    let first = erase_browser_annotation_at_point(&marks, (30.0, 30.0), &snapshot);
    let refs: Vec<&str> = first.elements.iter().map(|e| e.ref_id.as_str()).collect();
    assert_eq!(refs, vec!["one"]);
    assert_eq!(first.regions, marks.regions);
    assert_eq!(first.strokes, marks.strokes);

    let second = erase_browser_annotation_at_point(&first, (30.0, 30.0), &snapshot);
    let third = erase_browser_annotation_at_point(&second, (30.0, 30.0), &snapshot);
    assert!(third.regions.is_empty());
    assert_eq!(third.strokes.len(), 1);
    assert!(erase_browser_annotation_at_point(&third, (30.0, 30.0), &snapshot).strokes.is_empty());
    assert_eq!(erase_browser_annotation_at_point(&marks, (190.0, 250.0), &snapshot), marks);
}

/// ts: live style previews target each selected element and restore deselected targets
#[test]
fn live_style_previews_target_each_selected_element_and_restore_deselected_targets() {
    let element = sample_element("one");
    let styles = BTreeMap::from([
        ("one".to_owned(), BTreeMap::from([("color".to_owned(), "blue".to_owned())])),
        ("two".to_owned(), BTreeMap::from([("width".to_owned(), "90px".to_owned())])),
        ("hidden".to_owned(), BTreeMap::from([("opacity".to_owned(), "0".to_owned())])),
    ]);
    assert_eq!(
        browser_annotation_style_preview(std::slice::from_ref(&element), &styles),
        vec![BrowserStylePreview {
            ref_id: "one".to_owned(),
            selector: "#one".to_owned(),
            styles: BTreeMap::from([("color".to_owned(), "blue".to_owned())]),
        }]
    );
    assert_eq!(browser_annotation_style_preview(&[], &styles), Vec::new());
    assert_eq!(
        browser_annotation_style_preview(&[element], &BTreeMap::new()),
        vec![BrowserStylePreview { ref_id: "one".to_owned(), selector: "#one".to_owned(), styles: BTreeMap::new() }]
    );
}

/// ts: locked element dimensions preserve ratio and reject incomplete numbers
#[test]
fn locked_element_dimensions_preserve_ratio_and_reject_incomplete_numbers() {
    assert_eq!(
        browser_annotation_dimension_styles(AnnotationDimension::Width, "180", Some(2.0)),
        BTreeMap::from([("width".to_owned(), "180px".to_owned()), ("height".to_owned(), "90px".to_owned())])
    );
    assert_eq!(
        browser_annotation_dimension_styles(AnnotationDimension::Height, "75", Some(2.0)),
        BTreeMap::from([("height".to_owned(), "75px".to_owned()), ("width".to_owned(), "150px".to_owned())])
    );
    assert_eq!(
        browser_annotation_dimension_styles(AnnotationDimension::Height, "75", None),
        BTreeMap::from([("height".to_owned(), "75px".to_owned())])
    );
    for value in ["", "-1", "Infinity", "auto"] {
        assert!(browser_annotation_dimension_styles(AnnotationDimension::Width, value, Some(2.0)).is_empty());
    }
}
