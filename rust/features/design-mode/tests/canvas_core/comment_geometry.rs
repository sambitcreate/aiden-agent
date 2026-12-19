//! port-of: renderer/design/comment-geometry.test.ts

use std::collections::HashMap;

use aiden_design_core::app_frame::AppViewport;
use aiden_design_core::comments::{DesignCommentPlace, DesignPageElement};
use aiden_design_core::schema::{
    DesignAnchorState, DesignAuthor, DesignCanvas, DesignComment, DesignCommentAnchor, DesignCommentMark,
    DesignCommentState, DesignFrame, DesignFrameKind, DesignRect, empty_design_canvas,
};
use aiden_feature_design_mode::canvas_core::comment_geometry::{
    CanvasPoint, FrameScroll, PinPlace, comment_numbers, element_place, marks_from_canvas, marks_on_canvas, page_place,
    pin_place,
};
use pretty_assertions::assert_eq;

fn page_frame() -> DesignFrame {
    let mut f = DesignFrame::new("hero", DesignFrameKind::File, "Hero", "page-1");
    f.x = 100.0;
    f.y = 200.0;
    f.w = 640.0;
    f.h = 436.0;
    f.design_width = Some(1280);
    f.path = Some("design/hero.html".into());
    f.created_by = DesignAuthor::Aiden;
    f
}

fn note_frame() -> DesignFrame {
    let mut f = DesignFrame::new("note", DesignFrameKind::Note, "Note", "page-1");
    f.x = 1000.0;
    f.y = 0.0;
    f.w = 200.0;
    f.h = 100.0;
    f.text = Some(String::new());
    f
}

fn phone_frame() -> DesignFrame {
    let mut f = DesignFrame::new("phone", DesignFrameKind::App, "Pricing", "page-1");
    f.x = 100.0;
    f.y = 200.0;
    f.w = 195.0;
    f.h = 458.0;
    f.app_root = Some(".".into());
    f.route = Some("/pricing".into());
    f.viewport = Some(AppViewport { width: 390, height: 844 });
    f.scale = Some(0.5);
    f.created_by = DesignAuthor::Aiden;
    f
}

fn base_doc(frames: Vec<DesignFrame>) -> DesignCanvas {
    let mut doc = empty_design_canvas();
    doc.frames = frames;
    doc
}

fn make_comment() -> DesignComment {
    DesignComment {
        id: "c".into(),
        page_id: "page-1".into(),
        frame_id: None,
        x: 0.0,
        y: 0.0,
        anchor: None,
        marks: None,
        note: String::new(),
        state: DesignCommentState::Open,
        anchor_state: DesignAnchorState::Anchored,
        created_at: "2026-11-05T10:00:00.000Z".into(),
        queued: None,
        sent_at: None,
        resolved_at: None,
        reply: None,
        chat_id: None,
    }
}

/// ts: a pin on a page's element is scaled to the frame, below its title bar, and moves with the page's scroll
#[test]
fn a_pin_on_a_pages_element_is_scaled_to_the_frame_below_its_title_bar_and_moves_with_scroll() {
    let doc = base_doc(vec![page_frame(), note_frame()]);
    let mut on_element = make_comment();
    on_element.frame_id = Some("hero".into());
    on_element.anchor = Some(DesignCommentAnchor {
        comment_id: "c".into(),
        selector: "h1".into(),
        text: String::new(),
        tag: "h1".into(),
        source_path: None,
        rect: None,
        point: Some([400.0, 300.0]),
        html: None,
    });

    assert_eq!(pin_place(&doc, &on_element, &HashMap::new()), PinPlace { x: 300.0, y: 386.0, hidden: false });
    let scroll200: HashMap<String, FrameScroll> =
        [("hero".to_owned(), FrameScroll { x: 0.0, y: 200.0 })].into_iter().collect();
    assert_eq!(pin_place(&doc, &on_element, &scroll200), PinPlace { x: 300.0, y: 286.0, hidden: false });
    let scroll700: HashMap<String, FrameScroll> =
        [("hero".to_owned(), FrameScroll { x: 0.0, y: 700.0 })].into_iter().collect();
    assert!(pin_place(&doc, &on_element, &scroll700).hidden);
}

/// ts: a pin on a frame keeps its spot on it, and a free pin stays put
#[test]
fn a_pin_on_a_frame_keeps_its_spot_on_it_and_a_free_pin_stays_put() {
    let doc = base_doc(vec![page_frame(), note_frame()]);
    let mut on_note = make_comment();
    on_note.frame_id = Some("note".into());
    on_note.x = 20.0;
    on_note.y = 30.0;
    assert_eq!(pin_place(&doc, &on_note, &HashMap::new()), PinPlace { x: 1020.0, y: 30.0, hidden: false });

    on_note.x = 900.0;
    assert_eq!(pin_place(&doc, &on_note, &HashMap::new()), PinPlace { x: 1200.0, y: 30.0, hidden: false });

    let mut free = make_comment();
    free.x = -50.0;
    free.y = 70.0;
    assert_eq!(pin_place(&doc, &free, &HashMap::new()), PinPlace { x: -50.0, y: 70.0, hidden: false });
}

/// ts: marks on a frame are stored as fractions of it and follow it when it moves
#[test]
fn marks_on_a_frame_are_stored_as_fractions_of_it_and_follow_it_when_it_moves() {
    let note = note_frame();
    let strokes = vec![vec![[1000.0, 0.0], [1100.0, 50.0], [1200.0, 100.0]], vec![[5.0, 5.0]]];
    let stored = marks_from_canvas(Some(&note), &strokes);
    assert_eq!(stored, Some(vec![DesignCommentMark { points: vec![[0.0, 0.0], [0.5, 0.5], [1.0, 1.0]] }]));

    let mut moved = note.clone();
    moved.x = 0.0;
    moved.y = 0.0;
    moved.w = 400.0;
    moved.h = 200.0;
    assert_eq!(
        marks_on_canvas(Some(&moved), stored.as_deref()),
        vec![vec![[0.0, 0.0], [200.0, 100.0], [400.0, 200.0]]]
    );
    assert_eq!(
        marks_from_canvas(None, &[vec![[1.0, 2.0], [3.0, 4.0]]]),
        Some(vec![DesignCommentMark { points: vec![[1.0, 2.0], [3.0, 4.0]] }])
    );
    assert_eq!(marks_from_canvas(Some(&note), &[]), None);
}

/// ts: pins are numbered per page, oldest first
#[test]
fn pins_are_numbered_per_page_oldest_first() {
    let mut late = make_comment();
    late.id = "late".into();
    late.created_at = "2026-11-05T12:00:00.000Z".into();
    let mut other = make_comment();
    other.id = "other-page".into();
    other.page_id = "p2".into();
    other.created_at = "2026-11-05T09:00:00.000Z".into();
    let mut early = make_comment();
    early.id = "early".into();
    early.created_at = "2026-11-05T08:00:00.000Z".into();

    let mut doc = base_doc(vec![page_frame(), note_frame()]);
    doc.comments = vec![late, other, early];
    let numbered = comment_numbers(&doc);
    let mut entries: Vec<(String, usize)> = numbered.into_iter().collect();
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(entries, vec![("early".into(), 1), ("late".into(), 2), ("other-page".into(), 1)]);
}

/// ts: an anchored pin on a 390 px app frame at scale 0.5 sits at frame.x + point.x × 0.5, below the header, and moves with scroll
#[test]
fn an_anchored_pin_on_a_390_px_app_frame_at_scale_0_5_sits_below_header_and_moves_with_scroll() {
    let phone = phone_frame();
    let with_phone = base_doc(vec![page_frame(), phone.clone()]);
    let mut on_card = make_comment();
    on_card.frame_id = Some("phone".into());
    on_card.anchor = Some(DesignCommentAnchor {
        comment_id: "c".into(),
        selector: "section".into(),
        text: String::new(),
        tag: "section".into(),
        source_path: None,
        rect: None,
        point: Some([200.0, 300.0]),
        html: None,
    });
    assert_eq!(pin_place(&with_phone, &on_card, &HashMap::new()), PinPlace { x: 200.0, y: 386.0, hidden: false });
    let scroll200: HashMap<String, FrameScroll> =
        [("phone".to_owned(), FrameScroll { x: 0.0, y: 200.0 })].into_iter().collect();
    assert_eq!(pin_place(&with_phone, &on_card, &scroll200), PinPlace { x: 200.0, y: 286.0, hidden: false });
    assert_eq!(
        page_place(&phone, [200.0, 300.0], FrameScroll { x: 0.0, y: 200.0 }),
        CanvasPoint { x: 200.0, y: 286.0 }
    );

    let mut unscaled = phone;
    unscaled.scale = None;
    assert_eq!(page_place(&unscaled, [200.0, 300.0], FrameScroll::default()), CanvasPoint { x: 200.0, y: 386.0 });
}

/// ts: a pin scrolled out of an app frame is hidden
#[test]
fn a_pin_scrolled_out_of_an_app_frame_is_hidden() {
    let with_phone = base_doc(vec![page_frame(), phone_frame()]);
    let mut on_card = make_comment();
    on_card.frame_id = Some("phone".into());
    on_card.anchor = Some(DesignCommentAnchor {
        comment_id: "c".into(),
        selector: "section".into(),
        text: String::new(),
        tag: "section".into(),
        source_path: None,
        rect: None,
        point: Some([200.0, 300.0]),
        html: None,
    });
    let scroll700: HashMap<String, FrameScroll> =
        [("phone".to_owned(), FrameScroll { x: 0.0, y: 700.0 })].into_iter().collect();
    assert!(pin_place(&with_phone, &on_card, &scroll700).hidden);

    let mut below = make_comment();
    below.frame_id = Some("phone".into());
    below.anchor = Some(DesignCommentAnchor {
        comment_id: "c".into(),
        selector: "footer".into(),
        text: String::new(),
        tag: "footer".into(),
        source_path: None,
        rect: None,
        point: Some([200.0, 1200.0]),
        html: None,
    });
    assert!(pin_place(&with_phone, &below, &HashMap::new()).hidden);
}

/// ts: a comment on an element of a phone-width app frame is placed on the element, inside the frame
#[test]
fn a_comment_on_an_element_of_a_phone_width_app_frame_is_placed_on_the_element_inside_the_frame() {
    let phone = phone_frame();
    let page = page_frame();
    let card = DesignPageElement {
        selector: "#main > section".into(),
        text: "Pro plan".into(),
        tag: "section".into(),
        rect: DesignRect { x: 20.0, y: 600.0, w: 350.0, h: 40.0 },
        source_path: None,
        comment_id: None,
        html: None,
    };
    let DesignCommentPlace::OnFrame { x, y, anchor, .. } = element_place(&phone, &card, FrameScroll::default()) else {
        panic!("expected OnFrame");
    };
    assert_eq!((x, y), (97.5, 336.0));
    assert!(x >= 0.0 && x <= phone.w && y >= 0.0 && y <= phone.h);
    assert_eq!(anchor.unwrap().point, Some([195.0, 600.0]));

    let DesignCommentPlace::OnFrame { y: scrolled_y, .. } =
        element_place(&phone, &card, FrameScroll { x: 0.0, y: 400.0 })
    else {
        panic!("expected OnFrame");
    };
    assert_eq!(scrolled_y, 136.0);

    let on_page_el = DesignPageElement {
        selector: "h1".into(),
        text: String::new(),
        tag: "h1".into(),
        rect: DesignRect { x: 300.0, y: 100.0, w: 200.0, h: 40.0 },
        source_path: None,
        comment_id: None,
        html: None,
    };
    let DesignCommentPlace::OnFrame { x: px, y: py, .. } = element_place(&page, &on_page_el, FrameScroll::default())
    else {
        panic!("expected OnFrame");
    };
    assert_eq!((px, py), (200.0, 36.0 + 50.0));

    let mut far_card = card;
    far_card.rect.y = 5000.0;
    let DesignCommentPlace::OnFrame { y: clamped_y, .. } = element_place(&phone, &far_card, FrameScroll::default())
    else {
        panic!("expected OnFrame");
    };
    assert_eq!(clamped_y, phone.h);
}

/// ts: UI M3: component card pagePlace and pinPlace scale by frame.scale (default 1), not w/1280
#[test]
fn component_card_page_place_and_pin_place_scale_by_frame_scale_default_1() {
    let mut card = DesignFrame::new("comp-1", DesignFrameKind::Component, "Primary", "page-1");
    card.x = 100.0;
    card.y = 200.0;
    card.w = 400.0;
    card.h = 276.0;
    card.app_root = Some(".".into());
    card.component_file = Some("src/Button.canvas.tsx".into());
    card.export_name = Some("Primary".into());
    card.viewport = Some(AppViewport { width: 400, height: 240 });
    card.scale = Some(1.0);

    let with_card = base_doc(vec![card.clone()]);
    assert_eq!(page_place(&card, [100.0, 50.0], FrameScroll::default()), CanvasPoint { x: 200.0, y: 286.0 });

    let mut anchored = make_comment();
    anchored.frame_id = Some("comp-1".into());
    anchored.anchor = Some(DesignCommentAnchor {
        comment_id: "c".into(),
        selector: "button".into(),
        text: "Save".into(),
        tag: "button".into(),
        source_path: None,
        rect: None,
        point: Some([100.0, 50.0]),
        html: None,
    });
    assert_eq!(pin_place(&with_card, &anchored, &HashMap::new()), PinPlace { x: 200.0, y: 286.0, hidden: false });
    let scroll400: HashMap<String, FrameScroll> =
        [("comp-1".to_owned(), FrameScroll { x: 0.0, y: 400.0 })].into_iter().collect();
    assert!(pin_place(&with_card, &anchored, &scroll400).hidden);

    let mut unscaled = card.clone();
    unscaled.scale = None;
    assert_eq!(page_place(&unscaled, [100.0, 50.0], FrameScroll::default()), CanvasPoint { x: 200.0, y: 286.0 });

    let mut half = card;
    half.w = 200.0;
    half.h = 156.0;
    half.scale = Some(0.5);
    assert_eq!(page_place(&half, [100.0, 50.0], FrameScroll::default()), CanvasPoint { x: 150.0, y: 261.0 });
}
