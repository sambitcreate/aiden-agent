//! port-of: renderer/shared/design-canvas/connectors.test.ts

use std::collections::{HashMap, HashSet};

use aiden_design_core::connectors::{
    DesignPoint, attach_target_at, connector_geometry, sync_connectors, translate_connector,
};
use aiden_design_core::pages::move_frames_to_page;
use aiden_design_core::placement::clamp_coord;
use aiden_design_core::schema::{
    DesignArrow, DesignCanvas, DesignCanvasParseResult, DesignConnectorEnd, DesignFrame, DesignFrameKind, DesignPage,
    DesignShapeKind, DesignSide, empty_design_canvas, parse_design_canvas,
};
use aiden_json::json;

fn rect_box(id: &str, x: f64, y: f64) -> DesignFrame {
    let mut f = DesignFrame::new(id, DesignFrameKind::Shape, id, "page-1");
    f.shape = Some(DesignShapeKind::Rect);
    f.x = x;
    f.y = y;
    f.w = 100.0;
    f.h = 60.0;
    f
}

fn arrow(id: &str, ends: [DesignConnectorEnd; 2]) -> DesignFrame {
    let mut f = DesignFrame::new(id, DesignFrameKind::Connector, "Arrow", "page-1");
    f.w = 1.0;
    f.h = 1.0;
    f.arrow = Some(DesignArrow::End);
    f.ends = Some(ends);
    f
}

fn canvas(frames: Vec<DesignFrame>) -> DesignCanvas {
    let mut doc = empty_design_canvas();
    doc.revision = 1;
    doc.frames = frames;
    sync_connectors(&doc)
}

fn frame_of<'a>(doc: &'a DesignCanvas, id: &str) -> &'a DesignFrame {
    doc.frames.iter().find(|f| f.id == id).unwrap()
}

fn ends_of(doc: &DesignCanvas, id: &str) -> [DesignPoint; 2] {
    let by_id: HashMap<&str, &DesignFrame> = doc.frames.iter().map(|f| (f.id.as_str(), f)).collect();
    connector_geometry(&by_id, frame_of(doc, id)).ends
}

fn move_node(doc: &DesignCanvas, id: &str, x: f64, y: f64) -> DesignCanvas {
    let mut next = doc.clone();
    if let Some(frame) = next.frames.iter_mut().find(|f| f.id == id) {
        if frame.kind == DesignFrameKind::Connector {
            let dx = clamp_coord(x) - frame.x;
            let dy = clamp_coord(y) - frame.y;
            *frame = translate_connector(frame, dx, dy);
        } else {
            frame.x = clamp_coord(x);
            frame.y = clamp_coord(y);
        }
    }
    sync_connectors(&next)
}

fn remove_node(doc: &DesignCanvas, id: &str) -> DesignCanvas {
    let mut next = doc.clone();
    next.frames.retain(|f| f.id != id);
    sync_connectors(&next)
}

/// ts: an arrow between two boxes leaves from the sides that face each other, and follows a box that moves
#[test]
fn an_arrow_between_two_boxes_leaves_from_facing_sides_and_follows_moves() {
    let doc = canvas(vec![
        rect_box("a", 0.0, 0.0),
        rect_box("b", 400.0, 0.0),
        arrow(
            "ab",
            [
                DesignConnectorEnd { x: 0.0, y: 0.0, frame_id: Some("a".into()), side: None },
                DesignConnectorEnd { x: 0.0, y: 0.0, frame_id: Some("b".into()), side: None },
            ],
        ),
    ]);
    assert_eq!(ends_of(&doc, "ab"), [DesignPoint { x: 100.0, y: 30.0 }, DesignPoint { x: 400.0, y: 30.0 }]);
    let ab = frame_of(&doc, "ab");
    let ab_ends = ab.ends.as_ref().unwrap();
    assert_eq!([(ab_ends[0].x, ab_ends[0].y), (ab_ends[1].x, ab_ends[1].y)], [(100.0, 30.0), (400.0, 30.0)]);
    assert_eq!((ab.x, ab.y, ab.w), (88.0, 18.0, 324.0));

    let moved = move_node(&doc, "b", 0.0, 300.0);
    assert_eq!(ends_of(&moved, "ab"), [DesignPoint { x: 50.0, y: 60.0 }, DesignPoint { x: 50.0, y: 300.0 }]);
}

/// ts: a side named on an end is kept wherever the other end goes
#[test]
fn a_side_named_on_an_end_is_kept_wherever_the_other_end_goes() {
    let doc = canvas(vec![
        rect_box("a", 0.0, 0.0),
        arrow(
            "free",
            [
                DesignConnectorEnd { x: 0.0, y: 0.0, frame_id: Some("a".into()), side: Some(DesignSide::Top) },
                DesignConnectorEnd { x: 500.0, y: 30.0, frame_id: None, side: None },
            ],
        ),
    ]);
    assert_eq!(ends_of(&doc, "free"), [DesignPoint { x: 50.0, y: 0.0 }, DesignPoint { x: 500.0, y: 30.0 }]);
}

/// ts: removing a box leaves the arrow's end where it was, as a free end
#[test]
fn removing_a_box_leaves_the_arrows_end_where_it_was_as_a_free_end() {
    let doc = canvas(vec![
        rect_box("a", 0.0, 0.0),
        rect_box("b", 400.0, 0.0),
        arrow(
            "ab",
            [
                DesignConnectorEnd { x: 0.0, y: 0.0, frame_id: Some("a".into()), side: None },
                DesignConnectorEnd { x: 0.0, y: 0.0, frame_id: Some("b".into()), side: None },
            ],
        ),
    ]);
    let removed = remove_node(&doc, "b");
    let ends = frame_of(&removed, "ab").ends.as_ref().unwrap();
    assert_eq!(ends[1], DesignConnectorEnd { x: 400.0, y: 30.0, frame_id: None, side: None });
    assert_eq!(ends[0].frame_id.as_deref(), Some("a"));
    let after = move_node(&removed, "a", 0.0, 500.0);
    assert_eq!(ends_of(&after, "ab")[1], DesignPoint { x: 400.0, y: 30.0 });
}

/// ts: dragging an arrow moves its free ends and leaves the joined ones on their box
#[test]
fn dragging_an_arrow_moves_its_free_ends_and_leaves_the_joined_ones_on_their_box() {
    let doc = canvas(vec![
        rect_box("a", 0.0, 0.0),
        arrow(
            "out",
            [
                DesignConnectorEnd { x: 0.0, y: 0.0, frame_id: Some("a".into()), side: None },
                DesignConnectorEnd { x: 400.0, y: 30.0, frame_id: None, side: None },
            ],
        ),
    ]);
    let before = frame_of(&doc, "out");
    let dragged = move_node(&doc, "out", before.x + 50.0, before.y + 100.0);
    let ends = ends_of(&dragged, "out");
    assert_eq!(ends[1], DesignPoint { x: 450.0, y: 130.0 });
    assert_eq!(frame_of(&dragged, "out").ends.as_ref().unwrap()[0].frame_id.as_deref(), Some("a"));
}

/// ts: an arrow moved to another page without its boxes lets go of them
#[test]
fn an_arrow_moved_to_another_page_without_its_boxes_lets_go_of_them() {
    let mut doc = canvas(vec![
        rect_box("a", 0.0, 0.0),
        rect_box("b", 400.0, 0.0),
        arrow(
            "ab",
            [
                DesignConnectorEnd { x: 0.0, y: 0.0, frame_id: Some("a".into()), side: None },
                DesignConnectorEnd { x: 0.0, y: 0.0, frame_id: Some("b".into()), side: None },
            ],
        ),
    ]);
    doc.pages.push(DesignPage { id: "page-2".into(), name: "Page 2".into(), named_for: None });
    let moved = move_frames_to_page(&doc, &["ab"], "page-2").doc;
    assert_eq!(
        frame_of(&moved, "ab").ends,
        Some([
            DesignConnectorEnd { x: 100.0, y: 30.0, frame_id: None, side: None },
            DesignConnectorEnd { x: 400.0, y: 30.0, frame_id: None, side: None },
        ])
    );
}

/// ts: an end dropped on the canvas joins the topmost box there, never a line or the artboard under it
#[test]
fn an_end_dropped_on_the_canvas_joins_the_topmost_box_there() {
    let mut board = rect_box("board", 0.0, 0.0);
    board.kind = DesignFrameKind::Frame;
    board.shape = None;
    board.w = 1000.0;
    board.h = 800.0;
    let doc = canvas(vec![
        board,
        rect_box("card", 100.0, 100.0),
        arrow(
            "line",
            [
                DesignConnectorEnd { x: 0.0, y: 0.0, frame_id: None, side: None },
                DesignConnectorEnd { x: 300.0, y: 300.0, frame_id: None, side: None },
            ],
        ),
    ]);
    let page = &doc.pages[0].id;
    let empty = HashSet::new();
    assert_eq!(
        attach_target_at(&doc, page, DesignPoint { x: 120.0, y: 120.0 }, &empty).map(|f| f.id.as_str()),
        Some("card")
    );
    assert_eq!(
        attach_target_at(&doc, page, DesignPoint { x: 600.0, y: 600.0 }, &empty).map(|f| f.id.as_str()),
        Some("board")
    );
    assert_eq!(attach_target_at(&doc, page, DesignPoint { x: 5000.0, y: 5000.0 }, &empty), None);
    let exclude = HashSet::from(["card".to_owned()]);
    assert_eq!(
        attach_target_at(&doc, page, DesignPoint { x: 120.0, y: 120.0 }, &exclude).map(|f| f.id.as_str()),
        Some("board")
    );
}

/// ts: reading a document lets go of an end on a frame that is not there, another page's, or another arrow
#[test]
fn reading_a_document_lets_go_of_invalid_or_cross_page_connector_ends() {
    let raw = json!({
        "version": 3,
        "revision": 1,
        "pages": [{"id": "p1", "name": "One"}, {"id": "p2", "name": "Two"}],
        "chatPages": {},
        "frames": [
            {"id": "here", "kind": "shape", "shape": "rect", "title": "here", "x": 0, "y": 0, "w": 100, "h": 60, "pageId": "p1", "createdBy": "person"},
            {"id": "there", "kind": "shape", "shape": "rect", "title": "there", "x": 0, "y": 0, "w": 100, "h": 60, "pageId": "p2", "createdBy": "person"},
            {"id": "other", "kind": "connector", "title": "Arrow", "x": 0, "y": 0, "w": 1, "h": 1, "arrow": "end", "ends": [{"x": 1, "y": 1}, {"x": 2, "y": 2}], "pageId": "p1", "createdBy": "person"},
            {"id": "a1", "kind": "connector", "title": "Arrow", "x": 0, "y": 0, "w": 1, "h": 1, "arrow": "end", "ends": [{"x": 10, "y": 10, "frameId": "there"}, {"x": 20, "y": 20, "frameId": "missing"}], "pageId": "p1", "createdBy": "person"},
            {"id": "a2", "kind": "connector", "title": "Arrow", "x": 0, "y": 0, "w": 1, "h": 1, "arrow": "end", "ends": [{"x": 10, "y": 10, "frameId": "other"}, {"x": 900, "y": 30, "frameId": "here", "side": "right"}], "pageId": "p1", "createdBy": "person"}
        ],
        "comments": []
    });
    let DesignCanvasParseResult::Ok { doc, .. } = parse_design_canvas(&raw) else {
        panic!("expected ok");
    };
    assert_eq!(
        frame_of(&doc, "a1").ends,
        Some([
            DesignConnectorEnd { x: 10.0, y: 10.0, frame_id: None, side: None },
            DesignConnectorEnd { x: 20.0, y: 20.0, frame_id: None, side: None },
        ])
    );
    assert_eq!(
        frame_of(&doc, "a2").ends,
        Some([
            DesignConnectorEnd { x: 10.0, y: 10.0, frame_id: None, side: None },
            DesignConnectorEnd { x: 100.0, y: 30.0, frame_id: Some("here".into()), side: Some(DesignSide::Right) },
        ])
    );
}
