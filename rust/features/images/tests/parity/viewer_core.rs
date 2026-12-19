//! port-of: renderer/images/viewer/viewer-core.test.ts

use aiden_create_images::ipc_types::{GalleryItem, ImageActionFailure, ImageActionResponse};
use aiden_create_images::run_types::ImageMediaType;
use aiden_feature_images::core::viewer::{
    ActionOutcome, ImageActionOp, Point, Size, action_outcome, can_zoom, clamp_pan, detail_rows, filmstrip_window,
    fit_scale, position_label, reveal_label, step_index, thrown_outcome, zoom_anchor_pan,
};
use pretty_assertions::assert_eq;

use crate::support::{gallery_item, model_option};

const fn size(width: f64, height: f64) -> Size {
    Size { width, height }
}

const fn point(x: f64, y: f64) -> Point {
    Point { x, y }
}

fn item() -> GalleryItem {
    GalleryItem {
        width: 1024,
        height: 768,
        model: "google/gemini-3.1-flash-image".to_owned(),
        created_at: 1_700_000_000_000,
        ..gallery_item("a")
    }
}

/// ts: stepping stops at either end instead of wrapping, and the position counts from one
#[test]
fn stepping_stops_at_either_end() {
    assert_eq!(step_index(0, -1, 5), 0);
    assert_eq!(step_index(4, 1, 5), 4);
    assert_eq!(step_index(2, 1, 5), 3);
    assert_eq!(step_index(0, 1, 0), 0);
    assert_eq!(position_label(2, 12), "3 of 12");
}

/// ts: the filmstrip window holds the active image, centred except at the ends, and never runs past the list
#[test]
fn the_filmstrip_window_holds_the_active_image() {
    for count in [1, 5, 11, 12, 40] {
        for index in 0..count {
            let window = filmstrip_window(index, count, 11);
            assert!(window.contains(&index), "index {index} of {count} is inside {window:?}");
            assert!(window.end <= count);
            assert_eq!(window.len(), count.min(11));
        }
    }
    let middle = filmstrip_window(20, 40, 11);
    assert_eq!(20 - middle.start, middle.end - 1 - 20);
}

/// ts: fit never upscales, and only an image larger than the stage can zoom to 100%
#[test]
fn fit_never_upscales() {
    let stage = size(800.0, 600.0);
    assert_eq!(fit_scale(size(200.0, 100.0), stage), 1.0);
    assert!(!can_zoom(size(200.0, 100.0), stage));
    assert_eq!(fit_scale(size(1600.0, 600.0), stage), 0.5);
    assert!(can_zoom(size(1600.0, 600.0), stage));
    // Before the stage is measured there is nothing to fit to.
    assert_eq!(fit_scale(size(1600.0, 600.0), size(0.0, 0.0)), 1.0);
}

/// ts: an actual-size pan keeps the image covering the stage on each axis it overhangs
#[test]
fn a_pan_keeps_the_image_covering_the_stage() {
    let (natural, stage) = (size(2000.0, 500.0), size(1000.0, 800.0));
    assert_eq!(clamp_pan(point(900.0, 40.0), natural, stage), point(500.0, 0.0));
    assert_eq!(clamp_pan(point(-900.0, 0.0), natural, stage), point(-500.0, 0.0));
}

/// ts: zooming in keeps the clicked spot of the image under the pointer
#[test]
fn zooming_keeps_the_clicked_spot_under_the_pointer() {
    let (natural, stage, click) = (size(4000.0, 3000.0), size(1000.0, 750.0), point(100.0, -50.0));
    let scale = fit_scale(natural, stage);
    // The image pixel under the click at fit, measured from the image's centre.
    let pixel = point(click.x / scale, click.y / scale);
    let pan = zoom_anchor_pan(click, natural, stage);
    assert_eq!(point(pixel.x + pan.x, pixel.y + pan.y), click);
    // At the right edge the image moves left only until its right edge meets the stage's.
    let edge = zoom_anchor_pan(point(500.0, 0.0), natural, stage);
    assert_eq!(edge.x, -(natural.width - stage.width) / 2.0);
}

/// ts: details name the model and provider from the catalog and leave out what was not recorded
#[test]
fn details_name_the_model_and_provider() {
    let models = [model_option("google/gemini-3.1-flash-image", "Nano Banana 2")];
    let full = GalleryItem { workflow_title: Some("Poster".to_owned()), node_title: Some("Hero".to_owned()), ..item() };
    let rows = detail_rows(&full, &models, |_| "Nov 14".to_owned());
    let rows: Vec<_> = rows.iter().map(|(label, value)| (*label, value.as_str())).collect();
    assert_eq!(
        rows,
        [
            ("Model", "Nano Banana 2"),
            ("Provider", "OpenRouter"),
            ("Size", "1024 × 768"),
            ("Format", "PNG"),
            ("Created", "Nov 14"),
            ("Workflow", "Poster"),
            ("Node", "Hero"),
        ]
    );
    let bare = GalleryItem {
        provider: String::new(),
        model: String::new(),
        created_at: 0,
        media_type: ImageMediaType::Webp,
        ..item()
    };
    let labels: Vec<_> = detail_rows(&bare, &[], |_| "never".to_owned()).into_iter().map(|(label, _)| label).collect();
    assert_eq!(labels, ["Size", "Format"]);
    // A model no longer in the catalog shows its id rather than nothing.
    let retired = GalleryItem { model: "someone/retired".to_owned(), ..item() };
    assert_eq!(detail_rows(&retired, &models, |at| at.to_string())[0].1, "someone/retired");
}

fn done(count: Option<usize>, saved_id: Option<&str>) -> ImageActionResponse {
    ImageActionResponse::Done { url: None, count, saved_id: saved_id.map(str::to_owned) }
}

fn failed(message: Option<&str>, saved_id: Option<&str>) -> ImageActionResponse {
    ImageActionResponse::Refused {
        reason: ImageActionFailure::Failed,
        message: message.map(str::to_owned),
        saved_id: saved_id.map(str::to_owned),
    }
}

fn says(error: bool, text: &str, saved_id: Option<&str>) -> Option<ActionOutcome> {
    Some(ActionOutcome { error, text: text.to_owned(), saved_id: saved_id.map(str::to_owned) })
}

/// ts: action outcomes: cancelled says nothing, failures read as plain sentences, saves and copies confirm
#[test]
fn action_outcomes_read_as_plain_sentences() {
    use ImageActionOp::{Copy, Reveal, RevealSaved, SaveAll, SaveAs};
    let refused = ImageActionResponse::refused;
    assert_eq!(action_outcome(SaveAs, &refused(ImageActionFailure::Cancelled)), None);
    assert_eq!(action_outcome(SaveAs, &ImageActionResponse::done()), says(false, "Image saved", None));
    assert_eq!(action_outcome(SaveAll, &done(Some(4), None)), says(false, "Saved 4 images", None));
    assert_eq!(action_outcome(Copy, &ImageActionResponse::done()), says(false, "Image copied", None));
    // Showing a saved file says nothing on success, and plainly when the session forgot it.
    assert_eq!(action_outcome(RevealSaved, &ImageActionResponse::done()), None);
    assert_eq!(
        action_outcome(RevealSaved, &refused(ImageActionFailure::NotFound)),
        says(true, "Aiden no longer knows where that was saved.", None)
    );
    assert_eq!(action_outcome(Reveal, &ImageActionResponse::done()), None);
    assert_eq!(
        action_outcome(Copy, &refused(ImageActionFailure::Unsupported)),
        says(true, "Copying images isn't available on this computer.", None)
    );
    assert_eq!(action_outcome(SaveAs, &failed(Some("The disk is full."), None)), says(true, "The disk is full.", None));
    assert_eq!(action_outcome(SaveAs, &failed(None, None)), says(true, "Aiden couldn't save the image.", None));
    assert!(action_outcome(Reveal, &refused(ImageActionFailure::NotFound)).is_some_and(|outcome| outcome.error));
    assert!(thrown_outcome(Copy).error);
    // A save names what it wrote, so the toast can show it; a Save All that wrote only some files
    // still says so plainly and can show the folder.
    assert_eq!(action_outcome(SaveAll, &done(Some(2), Some("s1"))), says(false, "Saved 2 images", Some("s1")));
    let partial = "Aiden saved 2 of 3 images.";
    assert_eq!(action_outcome(SaveAll, &failed(Some(partial), Some("s2"))), says(true, partial, Some("s2")));
    let none = "Aiden saved 0 of 3 images.";
    assert_eq!(action_outcome(SaveAll, &failed(Some(none), None)), says(true, none, None));
}

/// ts: the file-manager action follows the platform's name for it
#[test]
fn the_file_manager_action_follows_the_platform() {
    assert_eq!(reveal_label(true), "Show in Finder");
    assert_eq!(reveal_label(false), "Show in folder");
}
