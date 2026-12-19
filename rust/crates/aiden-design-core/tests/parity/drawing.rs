//! port-of: renderer/shared/design-canvas/drawing.test.ts

use aiden_design_core::connectors::{DesignBox, DesignPoint};
use aiden_design_core::drawing::{
    box_from_drag, container_at, regroup_frames, simplify_stroke, snap_angle, stroke_from_canvas, stroke_on_canvas,
    stroke_path,
};
use aiden_design_core::schema::{DesignCanvas, DesignFrame, DesignFrameKind, DesignShapeKind, empty_design_canvas};

fn item(id: &str) -> DesignFrame {
    let mut f = DesignFrame::new(id, DesignFrameKind::Shape, id, "page-1");
    f.shape = Some(DesignShapeKind::Rect);
    f.w = 100.0;
    f.h = 60.0;
    f
}

fn canvas(frames: Vec<DesignFrame>) -> DesignCanvas {
    let mut doc = empty_design_canvas();
    doc.frames = frames;
    doc
}

fn close(a: f64, b: f64, within: f64) -> bool {
    (a - b).abs() <= within
}

/// ts: a drag draws the same box whichever way it goes, and Shift keeps it square
#[test]
fn a_drag_draws_the_same_box_whichever_way_it_goes_and_shift_keeps_it_square() {
    let expected = DesignBox { x: 10.0, y: 20.0, w: 90.0, h: 40.0 };
    assert_eq!(box_from_drag(DesignPoint { x: 10.0, y: 20.0 }, DesignPoint { x: 100.0, y: 60.0 }, false), expected);
    assert_eq!(box_from_drag(DesignPoint { x: 100.0, y: 60.0 }, DesignPoint { x: 10.0, y: 20.0 }, false), expected);
    assert_eq!(box_from_drag(DesignPoint { x: 100.0, y: 20.0 }, DesignPoint { x: 10.0, y: 60.0 }, false), expected);
    assert_eq!(
        box_from_drag(DesignPoint { x: 100.0, y: 60.0 }, DesignPoint { x: 10.0, y: 20.0 }, true),
        DesignBox { x: 10.0, y: -30.0, w: 90.0, h: 90.0 }
    );
}

/// ts: Shift turns a line to the nearest 45° and keeps its length
#[test]
fn shift_turns_a_line_to_the_nearest_45_and_keeps_its_length() {
    let end = snap_angle(DesignPoint { x: 0.0, y: 0.0 }, DesignPoint { x: 100.0, y: 10.0 });
    assert!(close(end.x, 100.0_f64.hypot(10.0), 0.01) && close(end.y, 0.0, 0.01));
    let diagonal = snap_angle(DesignPoint { x: 0.0, y: 0.0 }, DesignPoint { x: 100.0, y: 90.0 });
    assert!(close(diagonal.x, diagonal.y, 0.01));
}

/// ts: a pencil line keeps its corners, drops jitter along straight runs, and never passes 2 000 points
#[test]
fn a_pencil_line_keeps_its_corners_drops_jitter_and_never_passes_2000_points() {
    let mut corner: Vec<DesignPoint> =
        (0..50).map(|i| DesignPoint { x: (i * 2) as f64, y: if i % 2 == 0 { 0.0 } else { 0.3 } }).collect();
    corner.extend((0..50).map(|i| DesignPoint { x: 98.0, y: (i * 2) as f64 }));
    let simplified = simplify_stroke(&corner, 1.0);
    assert_eq!(simplified[0], corner[0]);
    assert_eq!(simplified.last(), corner.last());
    assert!(simplified.len() <= 4, "kept {} points", simplified.len());
    assert!(simplified.iter().any(|p| p.x == 98.0 && p.y == 0.0));

    let scribble: Vec<DesignPoint> =
        (0..6000).map(|i| DesignPoint { x: i as f64, y: ((i * 37) % 101) as f64 }).collect();
    assert!(simplify_stroke(&scribble, 1.0).len() <= 2000);
}

/// ts: a stroke's points come back where they were drawn, and scale with its box
#[test]
fn a_strokes_points_come_back_where_they_were_drawn_and_scale_with_its_box() {
    let drawn =
        [DesignPoint { x: 100.0, y: 200.0 }, DesignPoint { x: 180.0, y: 260.0 }, DesignPoint { x: 300.0, y: 210.0 }];
    let stroke = stroke_from_canvas(&drawn, 4.0, None).unwrap();
    assert!(stroke.x <= 98.0 && stroke.y <= 198.0);
    assert!(stroke.x + stroke.w >= 302.0 && stroke.y + stroke.h >= 262.0);

    let mut frame = item("s");
    frame.kind = DesignFrameKind::Stroke;
    frame.x = stroke.x;
    frame.y = stroke.y;
    frame.w = stroke.w;
    frame.h = stroke.h;
    frame.points = Some(stroke.points);
    for (pt, orig) in stroke_on_canvas(&frame).points.iter().zip(drawn.iter()) {
        assert!(close(pt.x, orig.x, 0.1) && close(pt.y, orig.y, 0.1));
    }
    let mut wide_frame = frame.clone();
    wide_frame.w *= 2.0;
    let wider = stroke_on_canvas(&wide_frame).points;
    assert!(close(wider[2].x - wider[0].x, 2.0 * (drawn[2].x - drawn[0].x), 0.5));
    assert_eq!(stroke_from_canvas(&[DesignPoint { x: 0.0, y: 0.0 }], 3.0, None), None);
}

/// ts: a pen path follows its curve handles, and a closed one returns to its start
#[test]
fn a_pen_path_follows_its_curve_handles_and_a_closed_one_returns_to_its_start() {
    let stroke = stroke_from_canvas(
        &[DesignPoint { x: 0.0, y: 0.0 }, DesignPoint { x: 100.0, y: 0.0 }],
        2.0,
        Some(&[DesignPoint { x: 0.0, y: 0.0 }, DesignPoint { x: 0.0, y: 40.0 }]),
    )
    .unwrap();
    assert!(stroke.y + stroke.h >= 40.0);
    let open = stroke_path(stroke.w, stroke.h, &stroke.points, stroke.handles.as_deref(), false);
    assert!(open.starts_with('M') && open.contains(" C"));
    assert!(!open.ends_with('Z'));
    let closed = stroke_path(stroke.w, stroke.h, &stroke.points, stroke.handles.as_deref(), true);
    assert!(closed.ends_with(" Z"));
}

/// ts: an item drawn or dropped in an artboard belongs to it; dragged out, it leaves
#[test]
fn an_item_drawn_or_dropped_in_an_artboard_belongs_to_it_dragged_out_it_leaves() {
    let mut board = item("board");
    board.kind = DesignFrameKind::Frame;
    board.shape = None;
    board.w = 800.0;
    board.h = 600.0;
    let mut group = item("group");
    group.kind = DesignFrameKind::Group;
    group.shape = None;
    group.x = 2000.0;
    group.w = 800.0;
    group.h = 600.0;
    let mut card = item("card");
    card.x = 100.0;
    card.y = 100.0;
    let mut far = item("far");
    far.x = 5000.0;
    far.group_id = Some("board".into());

    let doc = canvas(vec![board, group, card, far]);
    assert_eq!(
        container_at(&doc, "page-1", DesignBox { x: 100.0, y: 100.0, w: 100.0, h: 60.0 }, None).map(|f| f.id.as_str()),
        Some("board")
    );
    assert_eq!(
        container_at(&doc, "page-1", DesignBox { x: 2100.0, y: 100.0, w: 100.0, h: 60.0 }, None).map(|f| f.id.as_str()),
        Some("group")
    );

    let regrouped = regroup_frames(&doc, ["card", "far"]);
    assert_eq!(regrouped.frames.iter().find(|f| f.id == "card").unwrap().group_id.as_deref(), Some("board"));
    assert_eq!(regrouped.frames.iter().find(|f| f.id == "far").unwrap().group_id, None);
    assert_eq!(regroup_frames(&regrouped, ["card", "far"]), regrouped);
}

/// ts: a locked group or artboard takes no new drawn or dropped items, but its own members stay in it
#[test]
fn a_locked_group_or_artboard_takes_no_new_items_but_its_own_members_stay() {
    let mut locked = item("locked");
    locked.kind = DesignFrameKind::Group;
    locked.shape = None;
    locked.w = 800.0;
    locked.h = 600.0;
    locked.locked = Some(true);
    let mut under = item("under");
    under.kind = DesignFrameKind::Frame;
    under.shape = None;
    under.x = -100.0;
    under.y = -100.0;
    under.w = 1200.0;
    under.h = 1000.0;
    let mut member = item("member");
    member.x = 100.0;
    member.y = 100.0;
    member.group_id = Some("locked".into());
    let mut loose = item("loose");
    loose.x = 200.0;
    loose.y = 200.0;

    let doc = canvas(vec![under, locked, member, loose]);
    assert_eq!(
        container_at(&doc, "page-1", DesignBox { x: 300.0, y: 300.0, w: 100.0, h: 60.0 }, None).map(|f| f.id.as_str()),
        Some("under")
    );
    let regrouped = regroup_frames(&doc, ["member", "loose"]);
    assert_eq!(regrouped.frames.iter().find(|f| f.id == "member").unwrap().group_id.as_deref(), Some("locked"));
    assert_eq!(regrouped.frames.iter().find(|f| f.id == "loose").unwrap().group_id.as_deref(), Some("under"));
    let locked_box = regrouped.frames.iter().find(|f| f.id == "locked").unwrap();
    assert_eq!((locked_box.x, locked_box.y, locked_box.w, locked_box.h), (0.0, 0.0, 800.0, 600.0));
}

/// ts: an item dragged along with its artboard stays in it, and artboards never join one another
#[test]
fn an_item_dragged_along_with_its_artboard_stays_in_it_and_artboards_never_join_one_another() {
    let mut board = item("board");
    board.kind = DesignFrameKind::Frame;
    board.shape = None;
    board.w = 800.0;
    board.h = 600.0;
    let mut inner = item("inner");
    inner.kind = DesignFrameKind::Frame;
    inner.shape = None;
    inner.x = 100.0;
    inner.y = 100.0;
    inner.w = 200.0;
    inner.h = 200.0;
    let mut card = item("card");
    card.x = 5000.0;
    card.group_id = Some("board".into());

    let doc = canvas(vec![board, inner, card]);
    assert_eq!(regroup_frames(&doc, ["board", "card", "inner"]), doc);
}
