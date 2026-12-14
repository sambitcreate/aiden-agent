//! port-of: renderer/lib/browser-element-grab-delivery.test.ts
//!
//! `materializeGrabbedElementDraft` and `grabbedElementThumbnailAttachments` are the shared helpers
//! the composer's `receive_grabbed_element` (the app's grab delivery) applies to its draft. The
//! `BrowserElementGrabDeliveryRegistry` case is not here: the Rust app has one composer per
//! window and the grab session delivers to it directly (see the ledger's excluded case).

use aiden_browser::grab::{
    GRABBED_ELEMENT_SCHEMA_VERSION, GrabbedElementBoundingBox, GrabbedElementCapture, GrabbedElementContextV1,
    GrabbedElementFramework, GrabbedElementThumbnail, MAX_GRABBED_ELEMENTS_PER_MESSAGE, MaterializeRejectReason,
    grabbed_element_thumbnail_attachments, grabbed_element_thumbnail_id, materialize_grabbed_element_draft,
};
use aiden_protocol::{Attachment, AttachmentKind};
use aiden_shared::attachment_contract::MAX_ATTACHMENTS_PER_MESSAGE;

/// Valid 1x1 PNG header base64.
const VALID_PNG_BASE64: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";

/// `makeElement(overrides)`: the TS defaults; tests change fields on the result.
fn make_element(id: &str) -> GrabbedElementContextV1 {
    GrabbedElementContextV1 {
        version: GRABBED_ELEMENT_SCHEMA_VERSION,
        id: id.to_owned(),
        label: "<HeroCard />".to_owned(),
        framework: GrabbedElementFramework::React,
        component_name: Some("HeroCard".to_owned()),
        component_stack: None,
        source: None,
        props: None,
        tag_name: "div".to_owned(),
        selector: "main > div.hero-card".to_owned(),
        role: None,
        accessible_name: None,
        html_snippet: "<div class=\"hero-card\">Hello</div>".to_owned(),
        text_preview: None,
        attributes: None,
        computed_styles: None,
        bounding_box: GrabbedElementBoundingBox { x: 0.0, y: 0.0, width: 200.0, height: 100.0 },
        page_url: "http://localhost:3000/".to_owned(),
        page_title: None,
        viewport: None,
        in_iframe: None,
        thumbnail_attachment_id: None,
        captured_at: 1000.0,
    }
}

/// `makeCapture(overrides, withThumbnail)`.
fn make_capture(element: GrabbedElementContextV1, with_thumbnail: bool) -> GrabbedElementCapture {
    GrabbedElementCapture {
        element,
        thumbnail: with_thumbnail.then(|| GrabbedElementThumbnail {
            data: VALID_PNG_BASE64.to_owned(),
            mime_type: "image/png".to_owned(),
            width: 200,
            height: 100,
        }),
        keep_active: None,
    }
}

/// ts: materializeGrabbedElementDraft adds element + linked thumbnail and deduplicates in place
#[test]
fn materialize_grabbed_element_draft_adds_element_linked_thumbnail_and_deduplicates_in_place() {
    let first = materialize_grabbed_element_draft(&make_capture(make_element("el_a"), true), &[], &[]);
    assert!(first.accepted);
    assert!(!first.replaced);
    assert!(!first.thumbnail_skipped);
    assert_eq!(first.elements.len(), 1);
    assert_eq!(first.elements[0].thumbnail_attachment_id, grabbed_element_thumbnail_id("el_a").ok());
    assert_eq!(first.attachments.len(), 1);
    assert_eq!(first.attachments[0].id, grabbed_element_thumbnail_id("el_a").unwrap());
    assert_eq!(first.attachments[0].name.as_str(), "HeroCard.png");

    // Re-grabbing the same element (same URL + selector + componentName) refreshes in place and replaces the old thumbnail.
    let mut updated = make_element("el_b");
    updated.text_preview = Some("Updated".to_owned());
    let refreshed =
        materialize_grabbed_element_draft(&make_capture(updated, true), &first.elements, &first.attachments);
    assert!(refreshed.accepted);
    assert!(refreshed.replaced);
    assert_eq!(refreshed.elements.len(), 1);
    assert_eq!(refreshed.elements[0].id, "el_b");
    assert_eq!(refreshed.elements[0].text_preview.as_deref(), Some("Updated"));
    assert_eq!(refreshed.attachments.len(), 1);
    assert_eq!(refreshed.attachments[0].id, grabbed_element_thumbnail_id("el_b").unwrap());
}

/// ts: materializeGrabbedElementDraft enforces element limit and degrades thumbnail cleanly when attachment slots are full
#[test]
fn materialize_grabbed_element_draft_enforces_element_limit_and_degrades_thumbnail_cleanly_when_attachment_slots_are_full()
 {
    let full_attachments: Vec<Attachment> = (0..MAX_ATTACHMENTS_PER_MESSAGE)
        .map(|index| Attachment {
            id: format!("file_{index}"),
            name: format!("file_{index}.txt").into(),
            mime_type: "text/plain".to_owned(),
            kind: AttachmentKind::Text,
            size: 5.0,
            data: None,
            sha256: None,
            width: None,
            height: None,
            url: None,
            text: Some("hello".into()),
            extra: Default::default(),
        })
        .collect();
    let degraded =
        materialize_grabbed_element_draft(&make_capture(make_element("el_no_slot"), true), &[], &full_attachments);
    assert!(degraded.accepted);
    assert!(degraded.thumbnail_skipped);
    assert_eq!(degraded.elements[0].thumbnail_attachment_id, None);
    assert_eq!(degraded.attachments.len(), MAX_ATTACHMENTS_PER_MESSAGE);

    let full_elements: Vec<GrabbedElementContextV1> = (0..MAX_GRABBED_ELEMENTS_PER_MESSAGE)
        .map(|index| {
            let mut element = make_element(&format!("el_{index}"));
            element.selector = format!("div.item-{index}");
            element
        })
        .collect();
    let mut over = make_element("el_over");
    over.selector = "div.overflow".to_owned();
    let rejected = materialize_grabbed_element_draft(&make_capture(over, true), &full_elements, &[]);
    assert!(!rejected.accepted);
    assert_eq!(rejected.reason, Some(MaterializeRejectReason::Limit));
    assert_eq!(rejected.elements.len(), MAX_GRABBED_ELEMENTS_PER_MESSAGE);
}

/// ts: grabbedElementThumbnailAttachments rejects invalid image magic headers
#[test]
fn grabbed_element_thumbnail_attachments_rejects_invalid_image_magic_headers() {
    let bad = grabbed_element_thumbnail_attachments(
        &GrabbedElementCapture {
            element: make_element("el_bad_img"),
            thumbnail: Some(GrabbedElementThumbnail {
                data: "AAAA".to_owned(),
                mime_type: "image/png".to_owned(),
                width: 10,
                height: 10,
            }),
            keep_active: None,
        },
        &[],
    );
    assert_eq!(bad.attachments.len(), 0);
    assert!(bad.image_skipped);
}
