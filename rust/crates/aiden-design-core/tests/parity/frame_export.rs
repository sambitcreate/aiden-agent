//! port-of: renderer/shared/design-canvas/frame-export.test.ts

use aiden_design_core::app_frame::AppViewport;
use aiden_design_core::frame_export::{
    DesignExportFormat, DesignPdfLayout, DesignPdfPageSize, design_export_file_name, design_export_formats,
    design_export_width, design_pdf_layout,
};
use aiden_design_core::presentation::presentation_order;
use aiden_design_core::schema::{DesignFrame, DesignFrameKind, DesignPaper, DesignPrintMode};

fn box_frame(id: &str, x: f64, y: f64, w: f64, h: f64) -> DesignFrame {
    let mut f = DesignFrame::new(id, DesignFrameKind::File, id, "page-1");
    f.x = x;
    f.y = y;
    f.w = w;
    f.h = h;
    f
}

/// ts: pages and artifacts save as a picture, a PDF or the original; images only as themselves
#[test]
fn pages_and_artifacts_save_as_png_pdf_source_and_images_as_source() {
    assert_eq!(
        design_export_formats(DesignFrameKind::File),
        &[DesignExportFormat::Png, DesignExportFormat::Pdf, DesignExportFormat::Source]
    );
    assert_eq!(
        design_export_formats(DesignFrameKind::Artifact),
        &[DesignExportFormat::Png, DesignExportFormat::Pdf, DesignExportFormat::Source]
    );
    assert_eq!(design_export_formats(DesignFrameKind::Image), &[DesignExportFormat::Source]);
    for kind in [
        DesignFrameKind::Note,
        DesignFrameKind::Text,
        DesignFrameKind::Shape,
        DesignFrameKind::Group,
        DesignFrameKind::Frame,
        DesignFrameKind::Connector,
        DesignFrameKind::Stroke,
    ] {
        assert_eq!(design_export_formats(kind), &[], "{kind:?}");
    }
}

/// ts: a download is named after the frame, safely, and the original keeps its own name
#[test]
fn download_is_named_after_frame_safely_and_source_keeps_own_name() {
    assert_eq!(
        design_export_file_name("Checkout: step 2 / mobile", Some("site/checkout v2.html"), DesignExportFormat::Png),
        "Checkout-step-2-mobile.png"
    );
    assert_eq!(
        design_export_file_name("Checkout: step 2 / mobile", Some("site/checkout v2.html"), DesignExportFormat::Pdf),
        "Checkout-step-2-mobile.pdf"
    );
    assert_eq!(
        design_export_file_name("Checkout: step 2 / mobile", Some("site/checkout v2.html"), DesignExportFormat::Source),
        "checkout v2.html"
    );
    assert_eq!(design_export_file_name("index.html", None, DesignExportFormat::Png), "index.png");
    assert_eq!(design_export_file_name("../../etc", None, DesignExportFormat::Source), "etc.html");
    assert_eq!(design_export_file_name("???", None, DesignExportFormat::Pdf), "design.pdf");
    assert_eq!(design_export_file_name("Ünïcode café", None, DesignExportFormat::Png), "Ünïcode-café.png");
}

/// ts: a page exports at its design width; an artifact at its box width within sensible bounds
#[test]
fn page_exports_at_design_width_and_artifact_at_clamped_box_width() {
    let mut f1 = box_frame("f1", 0.0, 0.0, 300.0, 100.0);
    f1.design_width = Some(390);
    assert_eq!(design_export_width(&f1), 390);

    let f2 = box_frame("f2", 0.0, 0.0, 300.0, 100.0);
    assert_eq!(design_export_width(&f2), 1280);

    let mut a1 = DesignFrame::new("a1", DesignFrameKind::Artifact, "a1", "page-1");
    a1.w = 612.4;
    assert_eq!(design_export_width(&a1), 612);

    a1.w = 90.0;
    assert_eq!(design_export_width(&a1), 320);

    a1.w = 5000.0;
    assert_eq!(design_export_width(&a1), 1440);
}

/// ts: flow prints at full size; fixed scales the design width to the paper's printable width
#[test]
fn flow_prints_at_full_size_and_fixed_scales_to_paper_printable_width() {
    assert_eq!(
        design_pdf_layout(None, None, 1280.0),
        DesignPdfLayout {
            paper: DesignPaper::Letter,
            page_size: DesignPdfPageSize::Letter,
            margin_inches: 0.4,
            scale: 1.0,
        }
    );
    let letter = design_pdf_layout(None, Some(DesignPrintMode::Fixed), 1280.0);
    let a4 = design_pdf_layout(Some(DesignPaper::A4), Some(DesignPrintMode::Fixed), 1280.0);
    assert_eq!(a4.page_size, DesignPdfPageSize::A4);
    assert!((letter.scale * 1280.0 - 739.2).abs() < 1.0);
    assert!((a4.scale * 1280.0 - 717.1).abs() < 1.0);
    assert_eq!(design_pdf_layout(None, Some(DesignPrintMode::Fixed), 300.0).scale, 2.0);
}

/// ts: Present reads a page row by row from the top, left to right, and skips lines, grouped items and hidden frames
#[test]
fn present_reads_row_by_row_and_skips_lines_grouped_and_hidden() {
    let mut arrow = box_frame("arrow", 50.0, 50.0, 300.0, 5.0);
    arrow.kind = DesignFrameKind::Connector;
    let mut in_group = box_frame("in-group", 10.0, 10.0, 50.0, 50.0);
    in_group.group_id = Some("left-top".to_owned());
    let mut hidden = box_frame("hidden", 900.0, 0.0, 100.0, 100.0);
    hidden.hidden = Some(true);

    let frames = vec![
        box_frame("right-top", 600.0, 0.0, 400.0, 300.0),
        box_frame("left-top", 0.0, 40.0, 400.0, 200.0),
        box_frame("below", 0.0, 400.0, 100.0, 100.0),
        box_frame("below-right", 300.0, 380.0, 100.0, 100.0),
        arrow,
        in_group,
        hidden,
    ];
    assert_eq!(presentation_order(&frames), vec!["left-top", "right-top", "below", "below-right"]);
    assert!(presentation_order(&[]).is_empty());
}

/// ts: a tall frame beside short ones is one row, and a frame below the row's middle starts the next
#[test]
fn tall_frame_beside_short_ones_and_row_middle_break() {
    let frames = vec![
        box_frame("tall", 0.0, 0.0, 100.0, 1000.0),
        box_frame("short", 200.0, 100.0, 100.0, 100.0),
        box_frame("later", 400.0, 600.0, 100.0, 100.0),
    ];
    assert_eq!(presentation_order(&frames), vec!["tall", "short", "later"]);

    let mut with_left = frames;
    with_left.push(box_frame("left-later", -100.0, 620.0, 100.0, 100.0));
    assert_eq!(presentation_order(&with_left), vec!["tall", "short", "left-later", "later"]);
}

/// ts: an app frame saves as a picture or a PDF, never its source, at its viewport width
#[test]
fn app_frame_saves_as_png_or_pdf_at_viewport_width() {
    let mut app = DesignFrame::new("a", DesignFrameKind::App, "App", "page-1");
    app.viewport = Some(AppViewport { width: 1024, height: 700 });
    app.w = 512.0;
    assert_eq!(design_export_formats(app.kind), &[DesignExportFormat::Png, DesignExportFormat::Pdf]);
    assert_eq!(design_export_width(&app), 1024);
}

/// ts: 6a: a component card frame saves as a picture or a PDF at its viewport width
#[test]
fn six_a_component_card_frame_saves_as_png_or_pdf_at_viewport_width() {
    let mut card = DesignFrame::new("c", DesignFrameKind::Component, "Card", "page-1");
    card.viewport = Some(AppViewport { width: 320, height: 180 });
    card.w = 160.0;
    assert_eq!(design_export_formats(card.kind), &[DesignExportFormat::Png, DesignExportFormat::Pdf]);
    assert_eq!(design_export_width(&card), 320);
}
