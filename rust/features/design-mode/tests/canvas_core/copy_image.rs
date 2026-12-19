//! port-of: renderer/design/copy-image.test.ts

use std::sync::{Arc, Barrier, mpsc};

use aiden_feature_design_mode::canvas_core::copy_image::{
    CanvasCaptureBoard, CanvasNodeBox, CaptureChromeState, CopyDesignImageReply, CopyImageArea, CopyImageOutcome,
    ScreenRect, copy_canvas_image, copy_image_rect,
};
use pretty_assertions::assert_eq;

fn rect(x: f64, y: f64, width: f64, height: f64) -> ScreenRect {
    ScreenRect::new(x, y, width, height)
}

fn board(nodes: Vec<(&str, ScreenRect)>) -> CanvasCaptureBoard {
    CanvasCaptureBoard {
        canvas_rect: rect(0.0, 0.0, 1000.0, 800.0),
        nodes: nodes.into_iter().map(|(id, r)| CanvasNodeBox { id: id.to_owned(), rect: r }).collect(),
    }
}

/// ts: the selection's union inside the canvas is copied unclipped
#[test]
fn the_selections_union_inside_the_canvas_is_copied_unclipped() {
    let answer = copy_image_rect(
        rect(0.0, 0.0, 1000.0, 800.0),
        &[rect(100.0, 100.0, 200.0, 100.0), rect(400.0, 300.0, 100.0, 100.0)],
    );
    assert_eq!(answer, Some(CopyImageArea { rect: rect(100.0, 100.0, 400.0, 300.0), clipped: false }));
}

/// ts: a selection half outside the canvas is clipped and says so
#[test]
fn a_selection_half_outside_the_canvas_is_clipped_and_says_so() {
    let answer = copy_image_rect(rect(0.0, 0.0, 1000.0, 800.0), &[rect(900.0, 700.0, 200.0, 200.0)]);
    assert_eq!(answer, Some(CopyImageArea { rect: rect(900.0, 700.0, 100.0, 100.0), clipped: true }));
}

/// ts: a selection wholly outside answers off-screen and nothing is captured
#[test]
fn a_selection_wholly_outside_answers_off_screen_and_nothing_is_captured() {
    assert_eq!(copy_image_rect(rect(0.0, 0.0, 1000.0, 800.0), &[rect(1200.0, 0.0, 100.0, 100.0)]), None);
    let b = board(vec![("far", rect(1200.0, 0.0, 100.0, 100.0))]);
    let chrome = CaptureChromeState::new();
    let mut asked = Vec::new();
    let result = copy_canvas_image(
        &b,
        &["far"],
        &chrome,
        || {},
        |r| {
            asked.push(r);
            Ok(CopyDesignImageReply::Ok { width: r.width, height: r.height })
        },
    );
    assert_eq!(result, CopyImageOutcome::OffScreen);
    assert!(asked.is_empty());
}

/// ts: no selection copies the whole canvas
#[test]
fn no_selection_copies_the_whole_canvas() {
    let answer = copy_image_rect(rect(20.0, 40.0, 1000.0, 800.0), &[]);
    assert_eq!(answer, Some(CopyImageArea { rect: rect(20.0, 40.0, 1000.0, 800.0), clipped: false }));

    let b = board(vec![]);
    let chrome = CaptureChromeState::new();
    let mut asked = Vec::new();
    let result = copy_canvas_image(
        &b,
        &[],
        &chrome,
        || {},
        |r| {
            asked.push(r);
            Ok(CopyDesignImageReply::Ok { width: r.width, height: r.height })
        },
    );
    assert_eq!(result, CopyImageOutcome::Copied);
    assert_eq!(asked, vec![rect(0.0, 0.0, 1000.0, 800.0)]);
}

/// ts: a node is found by its dataset id even when the id needs CSS escaping
#[test]
fn a_node_is_found_by_its_dataset_id_even_when_the_id_needs_css_escaping() {
    let id = "odd\"]id\\";
    let b = board(vec![(id, rect(10.0, 20.0, 30.0, 40.0)), ("other", rect(500.0, 500.0, 10.0, 10.0))]);
    let chrome = CaptureChromeState::new();
    let mut asked = Vec::new();
    let result = copy_canvas_image(
        &b,
        &[id],
        &chrome,
        || {},
        |r| {
            asked.push(r);
            Ok(CopyDesignImageReply::Ok { width: r.width, height: r.height })
        },
    );
    assert_eq!(result, CopyImageOutcome::Copied);
    assert_eq!(asked, vec![rect(10.0, 20.0, 30.0, 40.0)]);
}

/// ts: the capturing attribute is on <html> during the capture and gone after it, even when the capture fails
#[test]
fn the_capturing_attribute_is_on_html_during_capture_and_gone_after_it_even_when_capture_fails() {
    let b = board(vec![]);
    let chrome = CaptureChromeState::new();
    let mut seen = Vec::new();
    let outcome = copy_canvas_image(
        &b,
        &[],
        &chrome,
        || {},
        |_| {
            seen.push(chrome.is_capturing());
            Err("gone".into())
        },
    );
    assert_eq!(outcome, CopyImageOutcome::Failed);
    assert_eq!(seen, vec![true]);
    assert!(!chrome.is_capturing());

    let unavailable =
        copy_canvas_image(&b, &[], &chrome, || {}, |_| Ok(CopyDesignImageReply::Error("unavailable".into())));
    assert_eq!(unavailable, CopyImageOutcome::Failed);
    assert!(!chrome.is_capturing());
}

/// ts: two overlapping copies keep the attribute until the second finishes
#[test]
fn two_overlapping_copies_keep_the_attribute_until_the_second_finishes() {
    let chrome = Arc::new(CaptureChromeState::new());
    let both_entered = Arc::new(Barrier::new(3));
    let (tx1, rx1) = mpsc::channel::<()>();
    let (tx2, rx2) = mpsc::channel::<()>();

    let c1 = Arc::clone(&chrome);
    let b1 = Arc::clone(&both_entered);
    let h1 = std::thread::spawn(move || {
        let board_data = board(vec![]);
        copy_canvas_image(
            &board_data,
            &[],
            &c1,
            || {},
            |_| {
                b1.wait();
                rx1.recv().unwrap();
                Ok(CopyDesignImageReply::Ok { width: 1.0, height: 1.0 })
            },
        )
    });

    let c2 = Arc::clone(&chrome);
    let b2 = Arc::clone(&both_entered);
    let h2 = std::thread::spawn(move || {
        let board_data = board(vec![]);
        copy_canvas_image(
            &board_data,
            &[],
            &c2,
            || {},
            |_| {
                b2.wait();
                rx2.recv().unwrap();
                Ok(CopyDesignImageReply::Ok { width: 1.0, height: 1.0 })
            },
        )
    });

    both_entered.wait();
    assert!(chrome.is_capturing());

    tx1.send(()).unwrap();
    assert_eq!(h1.join().unwrap(), CopyImageOutcome::Copied);
    assert!(chrome.is_capturing(), "the second is still capturing");

    tx2.send(()).unwrap();
    assert_eq!(h2.join().unwrap(), CopyImageOutcome::Copied);
    assert!(!chrome.is_capturing());
}
