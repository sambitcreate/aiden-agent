//! port-of: renderer/shared/design-canvas/arrange.test.ts

use aiden_design_core::arrange::tidy_up;
use aiden_design_core::connectors::sync_connectors;
use aiden_design_core::schema::{
    DesignArrow, DesignCanvas, DesignConnectorEnd, DesignFrame, DesignFrameKind, DesignShapeKind, empty_design_canvas,
};

fn card(id: &str, x: f64, y: f64) -> DesignFrame {
    let mut f = DesignFrame::new(id, DesignFrameKind::Shape, id, "page-1");
    f.shape = Some(DesignShapeKind::Rect);
    f.x = x;
    f.y = y;
    f.w = 100.0;
    f.h = 80.0;
    f
}

fn group(id: &str, x: f64, y: f64, w: f64, h: f64) -> DesignFrame {
    let mut f = DesignFrame::new(id, DesignFrameKind::Group, id, "page-1");
    f.x = x;
    f.y = y;
    f.w = w;
    f.h = h;
    f
}

fn canvas(frames: Vec<DesignFrame>) -> DesignCanvas {
    let mut doc = empty_design_canvas();
    doc.revision = 1;
    doc.frames = frames;
    sync_connectors(&doc)
}

fn at(doc: &DesignCanvas, id: &str) -> (f64, f64) {
    let f = doc.frames.iter().find(|entry| entry.id == id).unwrap();
    (f.x, f.y)
}

fn box_of(doc: &DesignCanvas, id: &str) -> (f64, f64, f64, f64) {
    let f = doc.frames.iter().find(|entry| entry.id == id).unwrap();
    (f.x, f.y, f.w, f.h)
}

/// ts: three loose frames tidy into a row from their top-left, in reading order, 64 apart
#[test]
fn three_loose_frames_tidy_into_a_row_from_their_top_left_in_reading_order_64_apart() {
    let doc = canvas(vec![card("b", 300.0, 10.0), card("a", 0.0, 0.0), card("c", 150.0, 200.0)]);
    let result = tidy_up(&doc, "page-1", &["a", "b", "c"]);
    assert_eq!(
        [at(&result.doc, "a"), at(&result.doc, "b"), at(&result.doc, "c")],
        [(0.0, 0.0), (164.0, 0.0), (328.0, 0.0)]
    );
    assert_eq!(result.moved, 2);
    assert_eq!(result.locked, 0);
}

/// ts: five frames tidy into a 3-column grid with an 80 row gap
#[test]
fn five_frames_tidy_into_a_3_column_grid_with_an_80_row_gap() {
    let doc = canvas(vec![
        card("1", 20.0, 0.0),
        card("2", 600.0, 5.0),
        card("3", 1200.0, 0.0),
        card("4", 30.0, 660.0),
        card("5", 900.0, 650.0),
    ]);
    let next = tidy_up(&doc, "page-1", &["1", "2", "3", "4", "5"]).doc;
    let positions: Vec<(f64, f64)> = ["1", "2", "3", "4", "5"].iter().map(|id| at(&next, id)).collect();
    assert_eq!(positions, vec![(20.0, 0.0), (184.0, 0.0), (348.0, 0.0), (20.0, 160.0), (184.0, 160.0)]);
}

/// ts: with nothing selected, the page's top-level frames move and lines and strokes stay
#[test]
fn with_nothing_selected_top_level_frames_move_and_lines_and_strokes_stay() {
    let mut stroke = DesignFrame::new("pencil", DesignFrameKind::Stroke, "Pencil", "page-1");
    stroke.x = 500.0;
    stroke.y = 500.0;
    stroke.w = 40.0;
    stroke.h = 40.0;
    stroke.points = Some(vec![[0.0, 0.0], [1.0, 1.0]]);
    let mut line = DesignFrame::new("line", DesignFrameKind::Connector, "Line", "page-1");
    line.w = 1.0;
    line.h = 1.0;
    let line_ends = [
        DesignConnectorEnd { x: 700.0, y: 700.0, frame_id: None, side: None },
        DesignConnectorEnd { x: 800.0, y: 760.0, frame_id: None, side: None },
    ];
    line.ends = Some(line_ends.clone());
    let mut other = card("elsewhere", 900.0, 900.0);
    other.page_id = "page-2".into();

    let doc = canvas(vec![card("a", 0.0, 0.0), card("b", 400.0, 300.0), stroke, line, other]);
    let result = tidy_up(&doc, "page-1", &[]);
    assert_eq!([at(&result.doc, "a"), at(&result.doc, "b")], [(0.0, 0.0), (164.0, 0.0)]);
    assert_eq!(box_of(&result.doc, "pencil"), box_of(&doc, "pencil"));
    assert_eq!(result.doc.frames.iter().find(|f| f.id == "line").unwrap().ends, Some(line_ends));
    assert_eq!(at(&result.doc, "elsewhere"), (900.0, 900.0));
    assert_eq!(result.moved, 1);
}

/// ts: hidden frames are neither moved nor counted, with or without a selection
#[test]
fn hidden_frames_are_neither_moved_nor_counted() {
    let mut ghost = card("ghost", 50.0, 900.0);
    ghost.hidden = Some(true);
    let doc = canvas(vec![card("a", 0.0, 0.0), card("b", 400.0, 300.0), ghost]);
    for selection in [vec![], vec!["a", "b", "ghost"]] {
        let result = tidy_up(&doc, "page-1", &selection);
        assert_eq!(at(&result.doc, "ghost"), (50.0, 900.0));
        assert_eq!(at(&result.doc, "b"), (164.0, 0.0));
        assert_eq!(result.moved, 1);
    }
}

/// ts: unlocked members of a locked group are tidied, and the locked group keeps its box
#[test]
fn unlocked_members_of_a_locked_group_are_tidied_and_group_keeps_its_box() {
    let mut g = group("g", 0.0, 0.0, 600.0, 600.0);
    g.locked = Some(true);
    let mut m1 = card("m1", 100.0, 100.0);
    m1.group_id = Some("g".into());
    let mut m2 = card("m2", 300.0, 400.0);
    m2.group_id = Some("g".into());
    let doc = canvas(vec![g, m1, m2]);
    let result = tidy_up(&doc, "page-1", &["m1", "m2"]);
    assert_eq!([at(&result.doc, "m1"), at(&result.doc, "m2")], [(100.0, 100.0), (264.0, 100.0)]);
    assert_eq!(box_of(&result.doc, "g"), (0.0, 0.0, 600.0, 600.0));
}

/// ts: a selected group moves with its members, and its selected members aren't moved twice
#[test]
fn a_selected_group_moves_with_its_members_without_double_move() {
    let mut m1 = card("m1", 32.0, 48.0);
    m1.group_id = Some("g".into());
    let mut m2 = card("m2", 168.0, 48.0);
    m2.group_id = Some("g".into());
    let doc = canvas(vec![group("g", 0.0, 0.0, 300.0, 200.0), m1, m2, card("f", 50.0, 600.0)]);
    let result = tidy_up(&doc, "page-1", &["g", "m1", "f"]);
    assert_eq!(at(&result.doc, "f"), (364.0, 0.0));
    assert_eq!(
        [at(&result.doc, "g"), at(&result.doc, "m1"), at(&result.doc, "m2")],
        [(0.0, 0.0), (32.0, 48.0), (168.0, 48.0)]
    );
    assert_eq!(result.moved, 1);
}

/// ts: members of two groups are tidied inside each group, and each group refits
#[test]
fn members_of_two_groups_are_tidied_inside_each_group_and_each_group_refits() {
    let mut a1 = card("a1", 32.0, 48.0);
    a1.group_id = Some("ga".into());
    let mut a2 = card("a2", 300.0, 300.0);
    a2.group_id = Some("ga".into());
    let mut b1 = card("b1", 1032.0, 300.0);
    b1.group_id = Some("gb".into());
    let mut b2 = card("b2", 1300.0, 48.0);
    b2.group_id = Some("gb".into());
    let doc = canvas(vec![group("ga", 0.0, 0.0, 500.0, 500.0), a1, a2, group("gb", 1000.0, 0.0, 500.0, 500.0), b1, b2]);
    let result = tidy_up(&doc, "page-1", &["a1", "a2", "b1", "b2"]);
    assert_eq!([at(&result.doc, "a1"), at(&result.doc, "a2")], [(32.0, 48.0), (196.0, 48.0)]);
    assert_eq!([at(&result.doc, "b2"), at(&result.doc, "b1")], [(1032.0, 48.0), (1196.0, 48.0)]);
    assert_eq!(box_of(&result.doc, "ga"), (0.0, 0.0, 328.0, 160.0));
    assert_eq!(box_of(&result.doc, "gb"), (1000.0, 0.0, 328.0, 160.0));
}

/// ts: locked frames and a group with a locked member stay, and are counted
#[test]
fn locked_frames_and_a_group_with_a_locked_member_stay_and_are_counted() {
    let mut pinned = card("pinned", 900.0, 50.0);
    pinned.locked = Some(true);
    let mut held = card("held", 1232.0, 48.0);
    held.group_id = Some("g".into());
    held.locked = Some(true);
    let doc =
        canvas(vec![card("a", 0.0, 0.0), card("b", 400.0, 300.0), pinned, group("g", 1200.0, 0.0, 300.0, 200.0), held]);
    let result = tidy_up(&doc, "page-1", &["a", "b", "pinned", "g"]);
    assert_eq!([at(&result.doc, "a"), at(&result.doc, "b")], [(0.0, 0.0), (164.0, 0.0)]);
    assert_eq!(at(&result.doc, "pinned"), (900.0, 50.0));
    assert_eq!(box_of(&result.doc, "g"), (1200.0, 0.0, 300.0, 200.0));
    assert_eq!(result.locked, 2);
}

/// ts: a single frame, or frames already tidy, return the same document object and moved 0
#[test]
fn a_single_frame_or_already_tidy_frames_return_unchanged_and_moved_0() {
    let single = canvas(vec![card("a", 40.0, 40.0), card("b", 900.0, 900.0)]);
    let one = tidy_up(&single, "page-1", &["a"]);
    assert_eq!(one.doc, single);
    assert_eq!(one.moved, 0);
    let tidy = canvas(vec![card("a", 0.0, 0.0), card("b", 164.0, 0.0), card("c", 328.0, 0.0)]);
    let again = tidy_up(&tidy, "page-1", &[]);
    assert_eq!(again.doc, tidy);
    assert_eq!(again.moved, 0);
}

/// ts: a connector between two tidied frames follows them
#[test]
fn a_connector_between_two_tidied_frames_follows_them() {
    let mut arrow = DesignFrame::new("ab", DesignFrameKind::Connector, "Arrow", "page-1");
    arrow.w = 1.0;
    arrow.h = 1.0;
    arrow.arrow = Some(DesignArrow::End);
    arrow.ends = Some([
        DesignConnectorEnd { x: 0.0, y: 0.0, frame_id: Some("a".into()), side: None },
        DesignConnectorEnd { x: 0.0, y: 0.0, frame_id: Some("b".into()), side: None },
    ]);
    let doc = canvas(vec![card("a", 0.0, 0.0), card("b", 600.0, 0.0), arrow]);
    let result = tidy_up(&doc, "page-1", &["a", "b", "ab"]);
    assert_eq!(at(&result.doc, "b"), (164.0, 0.0));
    let ends = result.doc.frames.iter().find(|f| f.id == "ab").unwrap().ends.as_ref().unwrap();
    assert_eq!([(ends[0].x, ends[0].y), (ends[1].x, ends[1].y)], [(100.0, 40.0), (164.0, 40.0)]);
}
