//! port-of: renderer/lib/browser-annotation-capture.test.ts
//!
//! TS records every call on a fake 2D context. `paint_browser_annotation` returns the same paint
//! program as ops; `canvas_calls` lowers it to the exact canvas calls (a stroke path is
//! `beginPath`, `moveTo`, `lineTo`…, `stroke`).

use aiden_browser::annotation_capture::{AnnotationPaintColors, AnnotationPaintOp, paint_browser_annotation};
use aiden_browser::types::{
    BrowserAnnotation, BrowserAppearance, BrowserBounds, BrowserElement, BrowserImage, BrowserSnapshot, BrowserTab,
    BrowserViewport, BrowserViewportMode,
};
use aiden_browser::ui_state::browser_annotation_crop_bounds;

/// `{ tab: { viewport: { width, height } } } as BrowserSnapshot`.
fn snapshot(width: u32, height: u32) -> BrowserSnapshot {
    BrowserSnapshot {
        tab: BrowserTab {
            id: String::new(),
            workspace_id: String::new(),
            profile_id: String::new(),
            presentation_chat_id: None,
            selected_in_chat: None,
            url: String::new(),
            title: String::new(),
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
                width,
                height,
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
        elements: vec![],
        diagnostics: vec![],
        console_entries: None,
        network_entries: None,
        action_timeline: None,
        accessibility_tree: None,
        image: None,
        image_note: None,
    }
}

/// `{ bounds } as BrowserElement`.
fn element(x: f64, y: f64, width: f64, height: f64) -> BrowserElement {
    BrowserElement {
        ref_id: String::new(),
        tag: String::new(),
        role: None,
        text: String::new(),
        selector: String::new(),
        bounds: BrowserBounds { x, y, width, height },
        attributes: None,
        source: None,
    }
}

fn bounds(x: f64, y: f64, width: f64, height: f64) -> BrowserBounds {
    BrowserBounds { x, y, width, height }
}

fn annotation() -> BrowserAnnotation {
    BrowserAnnotation {
        url: "http://localhost/".to_owned(),
        comment: "Change this".to_owned(),
        elements: vec![element(10.0, 20.0, 60.0, 30.0)],
        regions: vec![bounds(160.0, 200.0, 40.0, 60.0)],
        strokes: vec![vec![(80.0, 100.0), (120.0, 140.0)]],
        image: Some(BrowserImage { mime_type: "image/png".to_owned(), data: String::new(), width: 780, height: 1688 }),
        image_bounds: None,
    }
}

fn colors() -> AnnotationPaintColors {
    AnnotationPaintColors { foreground: "black".to_owned(), background: "white".to_owned() }
}

fn canvas_calls(ops: &[AnnotationPaintOp]) -> Vec<(&'static str, Vec<String>)> {
    let n = |v: f64| format!("{v}");
    let mut calls = Vec::new();
    for op in ops {
        match op {
            AnnotationPaintOp::Save => calls.push(("save", vec![])),
            AnnotationPaintOp::Restore => calls.push(("restore", vec![])),
            AnnotationPaintOp::Translate { x, y } => calls.push(("translate", vec![n(*x), n(*y)])),
            AnnotationPaintOp::StrokeRect { x, y, width, height, .. } => {
                calls.push(("strokeRect", vec![n(*x), n(*y), n(*width), n(*height)]));
            }
            AnnotationPaintOp::StrokeText { text, x, y, .. } => {
                calls.push(("strokeText", vec![text.clone(), n(*x), n(*y)]))
            }
            AnnotationPaintOp::FillText { text, x, y, .. } => {
                calls.push(("fillText", vec![text.clone(), n(*x), n(*y)]))
            }
            AnnotationPaintOp::StrokePath { points, .. } => {
                calls.push(("beginPath", vec![]));
                calls.push(("moveTo", vec![n(points[0].0), n(points[0].1)]));
                for point in &points[1..] {
                    calls.push(("lineTo", vec![n(point.0), n(point.1)]));
                }
                calls.push(("stroke", vec![]));
            }
        }
    }
    calls
}

fn args(calls: &[(&'static str, Vec<String>)], method: &str) -> Vec<Vec<String>> {
    calls.iter().filter(|(m, _)| *m == method).map(|(_, a)| a.clone()).collect()
}

fn strs(values: &[&str]) -> Vec<String> {
    values.iter().map(|v| (*v).to_owned()).collect()
}

/// ts: responsive annotation crop uses captured CSS viewport, never the host panel width
#[test]
fn responsive_annotation_crop_uses_captured_css_viewport_never_the_host_panel_width() {
    assert_eq!(
        browser_annotation_crop_bounds(&annotation(), &snapshot(390, 844)),
        Some(bounds(12.0, 32.0, 196.0, 236.0))
    );
    // The visible panel may be only 300px wide; the captured guest remains 390 CSS px.
    let fill_snapshot = snapshot(780, 1688);
    let marks_only = BrowserAnnotation { regions: vec![], strokes: vec![], ..annotation() };
    assert_eq!(browser_annotation_crop_bounds(&marks_only, &fill_snapshot), Some(bounds(2.0, 12.0, 76.0, 46.0)));
}

/// ts: export paints element labels, region boxes and drawings in original image coordinates
#[test]
fn export_paints_element_labels_region_boxes_and_drawings_in_original_image_coordinates() {
    let ops = paint_browser_annotation(&annotation(), &snapshot(390, 844), bounds(12.0, 32.0, 196.0, 236.0), &colors());
    let calls = canvas_calls(&ops);
    assert_eq!(args(&calls, "translate").first(), Some(&strs(&["-12", "-32"])));
    assert_eq!(
        args(&calls, "strokeRect"),
        vec![
            strs(&["20", "40", "120", "60"]),
            strs(&["20", "40", "120", "60"]),
            strs(&["160", "200", "40", "60"]),
            strs(&["160", "200", "40", "60"]),
        ]
    );
    assert_eq!(args(&calls, "fillText").first(), Some(&strs(&["1", "24", "56"])));
    assert_eq!(args(&calls, "moveTo"), vec![strs(&["80", "100"]), strs(&["80", "100"])]);
    assert_eq!(args(&calls, "lineTo"), vec![strs(&["120", "140"]), strs(&["120", "140"])]);
    assert_eq!(calls.last().map(|(m, _)| *m), Some("restore"));
}

/// ts: image-less annotations remain useful and do not allocate a canvas
#[test]
fn image_less_annotations_remain_useful_and_do_not_allocate_a_canvas() {
    let image_less = BrowserAnnotation { image: None, ..annotation() };
    assert_eq!(browser_annotation_crop_bounds(&image_less, &snapshot(390, 844)), None);
    // TS paints into `{}`: any context call would throw. No call is made.
    assert!(
        paint_browser_annotation(&image_less, &snapshot(390, 844), bounds(0.0, 0.0, 1.0, 1.0), &colors()).is_empty()
    );
}

/// ts: annotation coordinates follow the cropped page image at fractional scales
#[test]
fn annotation_coordinates_follow_the_cropped_page_image_at_fractional_scales() {
    // A portrait page in a wide native slot is cropped at capture time: the image
    // is 263 × 570, rather than the full 550 × 570 slot with its empty right side.
    let base = annotation();
    let captured = BrowserAnnotation {
        elements: vec![element(100.0, 200.0, 100.0, 100.0)],
        regions: vec![],
        strokes: vec![],
        image: base.image.clone().map(|image| BrowserImage { width: 263, height: 570, ..image }),
        ..base
    };
    let crop = browser_annotation_crop_bounds(&captured, &snapshot(390, 844)).unwrap();
    assert_eq!(crop.x, (100.0 * 263.0 / 390.0 - 8.0_f64).floor());
    assert_eq!(crop.y, (200.0 * 570.0 / 844.0 - 8.0_f64).floor());
    assert_eq!(crop.width, (200.0 * 263.0 / 390.0 + 8.0_f64).ceil() - crop.x);
    assert_eq!(crop.height, (300.0 * 570.0 / 844.0 + 8.0_f64).ceil() - crop.y);
}
