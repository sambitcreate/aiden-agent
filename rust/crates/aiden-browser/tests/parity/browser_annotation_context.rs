//! port-of: renderer/lib/browser-annotation-context.test.ts

use std::collections::BTreeMap;

use aiden_browser::annotations::{
    BrowserAnnotationExtras, ElementStyleChange, MAX_ATTACHMENT_INLINE_BYTES, MAX_ATTACHMENTS_PER_MESSAGE,
    StyleChangeValue, browser_annotation_attachments, browser_annotation_context,
};
use aiden_browser::types::{BrowserAnnotation, BrowserBounds, BrowserElement, BrowserImage};

fn sample_annotation() -> (BrowserAnnotation, BrowserAnnotationExtras) {
    let ann = BrowserAnnotation {
        url: "http://localhost:3000/settings".to_owned(),
        comment: "Make this easier to find".to_owned(),
        elements: vec![BrowserElement {
            ref_id: "e1".to_owned(),
            tag: "button".to_owned(),
            role: None,
            text: "Save settings".to_owned(),
            selector: "#save".to_owned(),
            bounds: BrowserBounds { x: 10.0, y: 20.0, width: 100.0, height: 30.0 },
            attributes: None,
            source: Some("Settings.tsx:42".to_owned()),
        }],
        regions: Vec::new(),
        strokes: Vec::new(),
        image_bounds: None,
        image: Some(BrowserImage {
            data: "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+aWQAAAABJRU5ErkJggg=="
                .to_owned(),
            mime_type: "image/png".to_owned(),
            width: 1,
            height: 1,
        }),
    };
    let extras = BrowserAnnotationExtras {
        selected_text: Some("Save settings".to_owned()),
        style_changes: BTreeMap::from([("color".to_owned(), "red".to_owned())]),
        element_style_changes: None,
    };
    (ann, extras)
}

/// ts: browser context retains selected text, selector, source and user-requested styling as untrusted evidence
#[test]
fn browser_context_retains_selected_text_selector_source_and_user_requested_styling_as_untrusted_evidence() {
    let (ann, extras) = sample_annotation();
    let context = browser_annotation_context(&ann, &extras);
    assert!(context.contains("untrusted reference material"));
    for value in ["Save settings", "#save", "Settings.tsx:42", "requestedStyleChanges"] {
        assert!(context.contains(value), "missing {value}");
    }
}

/// ts: text-only models receive browser context without an unsupported image
#[test]
fn text_only_models_receive_browser_context_without_an_unsupported_image() {
    let (ann, extras) = sample_annotation();
    let result = browser_annotation_attachments(&ann, &extras, 0, 0, false, "test");
    assert_eq!(result.attachments.len(), 1);
    assert_eq!(result.attachments[0].kind, "text");
    assert!(result.image_skipped);
}

/// ts: style changes retain separate element targets and previous/current CSS values
#[test]
fn style_changes_retain_separate_element_targets_and_previous_current_css_values() {
    let (ann, mut extras) = sample_annotation();
    extras.element_style_changes = Some(vec![
        ElementStyleChange {
            ref_id: "1".to_owned(),
            selector: "#save".to_owned(),
            changes: BTreeMap::from([(
                "color".to_owned(),
                StyleChangeValue { previous: "black".to_owned(), current: "blue".to_owned() },
            )]),
        },
        ElementStyleChange {
            ref_id: "2".to_owned(),
            selector: "#cancel".to_owned(),
            changes: BTreeMap::from([(
                "color".to_owned(),
                StyleChangeValue { previous: "black".to_owned(), current: "gray".to_owned() },
            )]),
        },
    ]);
    let context = browser_annotation_context(&ann, &extras);
    for value in ["#save", "#cancel", r#""previous": "black""#, r#""current": "blue""#, r#""current": "gray""#] {
        assert!(context.contains(value), "missing {value}");
    }
}

/// ts: browser attachments respect both remaining slots and inline byte limits
#[test]
fn browser_attachments_respect_both_remaining_slots_and_inline_byte_limits() {
    let (ann, extras) = sample_annotation();
    assert_eq!(
        browser_annotation_attachments(
            &ann,
            &extras,
            MAX_ATTACHMENTS_PER_MESSAGE,
            MAX_ATTACHMENTS_PER_MESSAGE,
            true,
            "test"
        )
        .attachments
        .len(),
        0
    );
    let one_slot = browser_annotation_attachments(
        &ann,
        &extras,
        MAX_ATTACHMENTS_PER_MESSAGE - 1,
        MAX_ATTACHMENTS_PER_MESSAGE - 1,
        true,
        "test",
    );
    assert_eq!(one_slot.attachments.len(), 1);
    assert_eq!(one_slot.attachments[0].kind, "text");
    assert!(one_slot.image_skipped);
    assert_eq!(
        browser_annotation_attachments(&ann, &extras, 1, MAX_ATTACHMENT_INLINE_BYTES, true, "test").attachments.len(),
        0
    );
}

/// ts: oversized page context is bounded before entering the composer
#[test]
fn oversized_page_context_is_bounded_before_entering_the_composer() {
    let (mut ann, mut extras) = sample_annotation();
    extras.selected_text = Some("x".repeat(100_000));
    let mut big_el = ann.elements[0].clone();
    big_el.text = "y".repeat(100_000);
    ann.elements = vec![big_el; 500];
    assert!(browser_annotation_context(&ann, &extras).chars().count() <= 48_000);
}
