//! port-of: renderer/design/canvas-adapter-core.test.ts

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

use aiden_design_core::app_frame::{AppResizeMode, AppViewport};
use aiden_design_core::connectors::{DesignBox, DesignPoint};
use aiden_design_core::inspect_values::DesignGaps;
use aiden_design_core::measures::{DesignMeasure, DesignMeasureEnd, DesignMeasureRelation, DesignMeasureState};
use aiden_design_core::schema::{
    DesignAnchorState, DesignAuthor, DesignCanvas, DesignComment, DesignCommentState, DesignConnectorEnd, DesignFrame,
    DesignFrameKind, DesignPage, DesignRect, DesignShapeKind, DesignSide, empty_design_canvas,
};
use aiden_feature_design_mode::canvas_core::canvas_adapter::{
    CanvasFocusResolution, NodeChange, PlaceFrameInput, PlaceFrameResult, ResolveCanvasFocusInput, apply_node_changes,
    duplicate_frames, nodes_from_canvas, place_frame, presented_frame_ids, resolve_canvas_focus,
};
use pretty_assertions::assert_eq;

fn frame(id: &str) -> DesignFrame {
    let mut f = DesignFrame::new(id, DesignFrameKind::Note, id, "page-1");
    f.w = 200.0;
    f.h = 120.0;
    f.text = Some(String::new());
    f
}

fn canvas(frames: Vec<DesignFrame>) -> DesignCanvas {
    let mut doc = empty_design_canvas();
    doc.revision = 3;
    doc.frames = frames;
    doc
}

fn by_id<'a>(doc: &'a DesignCanvas, id: &str) -> Option<&'a DesignFrame> {
    doc.frames.iter().find(|entry| entry.id == id)
}

fn box_of(entry: Option<&DesignFrame>) -> Option<(f64, f64, f64, f64)> {
    entry.map(|f| (f.x, f.y, f.w, f.h))
}

fn grouped() -> DesignCanvas {
    let mut a = frame("a");
    a.group_id = Some("g".into());
    a.x = 120.0;
    a.y = 140.0;
    let mut g = frame("g");
    g.kind = DesignFrameKind::Group;
    g.x = 100.0;
    g.y = 100.0;
    g.w = 800.0;
    g.h = 400.0;
    let mut b = frame("b");
    b.group_id = Some("g".into());
    b.x = 400.0;
    b.y = 140.0;
    let mut loose = frame("loose");
    loose.x = 2000.0;
    loose.y = 0.0;
    canvas(vec![a, g, b, loose])
}

fn live_app(modify: impl FnOnce(&mut DesignFrame)) -> DesignCanvas {
    let mut f = frame("app");
    f.kind = DesignFrameKind::App;
    f.app_root = Some(".".into());
    f.route = Some("/pricing".into());
    f.viewport = Some(AppViewport { width: 1280, height: 800 });
    f.scale = Some(0.5);
    f.x = 1000.0;
    f.w = 640.0;
    f.h = 436.0;
    modify(&mut f);
    canvas(vec![f])
}

fn styles_at(id: &str) -> DesignFrame {
    let mut f = DesignFrame::new(id, DesignFrameKind::Styles, "Web", "page-1");
    f.app_root = Some("apps/web".into());
    f.w = 960.0;
    f.h = 720.0;
    f
}

fn make_new_id() -> impl FnMut() -> String {
    let mut counter = 0usize;
    move || {
        counter += 1;
        format!("new-{counter}")
    }
}

/// ts: groups come first so their frames draw above them, and selection and box carry over
#[test]
fn groups_come_first_so_their_frames_draw_above_them_and_selection_and_box_carry_over() {
    let doc = grouped();
    let sel: HashSet<String> = ["b".to_owned()].into_iter().collect();
    let nodes = nodes_from_canvas(&doc, "page-1", &sel);
    let ids: Vec<&str> = nodes.iter().map(|n| n.id.as_str()).collect();
    assert_eq!(ids, vec!["g", "a", "b", "loose"]);

    let b = nodes.iter().find(|n| n.id == "b").unwrap();
    assert_eq!(b.kind, DesignFrameKind::Note);
    assert_eq!(b.position, DesignPoint { x: 400.0, y: 140.0 });
    assert_eq!(b.width, 200.0);
    assert_eq!(b.height, 120.0);
    assert!(b.selected);
    assert!(!nodes.iter().find(|n| n.id == "a").unwrap().selected);
    assert_eq!(&b.data.frame, by_id(&doc, "b").unwrap());
}

/// ts: moving a frame inside a group moves only that frame
#[test]
fn moving_a_frame_inside_a_group_moves_only_that_frame() {
    let doc = grouped();
    let next = apply_node_changes(
        &doc,
        &[NodeChange::Position { id: "a".into(), position: Some(DesignPoint { x: 150.0, y: 160.0 }), dragging: None }],
        None,
    );
    assert_eq!(box_of(by_id(&next, "a")), Some((150.0, 160.0, 200.0, 120.0)));
    assert_eq!(box_of(by_id(&next, "g")), box_of(by_id(&doc, "g")));
    assert_eq!(box_of(by_id(&next, "b")), box_of(by_id(&doc, "b")));
    assert_eq!(doc.frames[0].x, 120.0);
}

/// ts: moving a group carries its frames by the same delta and leaves other frames
#[test]
fn moving_a_group_carries_its_frames_by_the_same_delta_and_leaves_other_frames() {
    let doc = grouped();
    let next = apply_node_changes(
        &doc,
        &[NodeChange::Position { id: "g".into(), position: Some(DesignPoint { x: 130.0, y: 90.0 }), dragging: None }],
        None,
    );
    assert_eq!(box_of(by_id(&next, "g")), Some((130.0, 90.0, 800.0, 400.0)));
    assert_eq!(box_of(by_id(&next, "a")), Some((150.0, 130.0, 200.0, 120.0)));
    assert_eq!(box_of(by_id(&next, "b")), Some((430.0, 130.0, 200.0, 120.0)));
    assert_eq!(box_of(by_id(&next, "loose")), box_of(by_id(&doc, "loose")));
}

/// ts: dragging a group together with one of its selected frames moves that frame once
#[test]
fn dragging_a_group_together_with_one_of_its_selected_frames_moves_that_frame_once() {
    let doc = grouped();
    let next = apply_node_changes(
        &doc,
        &[
            NodeChange::Position { id: "g".into(), position: Some(DesignPoint { x: 130.0, y: 100.0 }), dragging: None },
            NodeChange::Position { id: "a".into(), position: Some(DesignPoint { x: 150.0, y: 140.0 }), dragging: None },
        ],
        None,
    );
    assert_eq!(box_of(by_id(&next, "a")), Some((150.0, 140.0, 200.0, 120.0)));
    assert_eq!(box_of(by_id(&next, "b")), Some((430.0, 140.0, 200.0, 120.0)));
}

/// ts: a resize is clamped to 40-8000 px on each side
#[test]
fn a_resize_is_clamped_to_40_8000_px_on_each_side() {
    let doc = grouped();
    let small = apply_node_changes(
        &doc,
        &[NodeChange::Dimensions {
            id: "a".into(),
            dimensions: Some((5.0, 20_000.0)),
            resizing: Some(true),
            set_attributes: true,
        }],
        None,
    );
    assert_eq!(box_of(by_id(&small, "a")), Some((120.0, 140.0, 40.0, 8000.0)));
}

/// ts: an app frame's edge resize changes its viewport and keeps its scale
#[test]
fn an_app_frames_edge_resize_changes_its_viewport_and_keeps_its_scale() {
    let doc = live_app(|_| {});
    let modes: HashMap<String, AppResizeMode> = [("app".to_owned(), AppResizeMode::Right)].into_iter().collect();
    let next = apply_node_changes(
        &doc,
        &[NodeChange::Dimensions {
            id: "app".into(),
            dimensions: Some((590.0, 436.0)),
            resizing: Some(true),
            set_attributes: true,
        }],
        Some(&modes),
    );
    let resized = by_id(&next, "app").unwrap();
    assert_eq!(resized.viewport, Some(AppViewport { width: 1180, height: 800 }));
    assert_eq!(resized.scale, Some(0.5));
    assert_eq!(box_of(Some(resized)), Some((1000.0, 0.0, 590.0, 436.0)));
}

/// ts: an app frame's corner resize still scales: the corner mode and no map both match today's call
#[test]
fn an_app_frames_corner_resize_still_scales_the_corner_mode_and_no_map_both_match_todays_call() {
    let doc = live_app(|_| {});
    let change = [NodeChange::Dimensions {
        id: "app".into(),
        dimensions: Some((800.0, 536.0)),
        resizing: Some(true),
        set_attributes: true,
    }];
    let today = apply_node_changes(&doc, &change, None);
    assert_eq!(by_id(&today, "app").unwrap().scale, Some(0.625));
    assert_eq!(by_id(&today, "app").unwrap().viewport, Some(AppViewport { width: 1280, height: 800 }));

    let corner_map: HashMap<String, AppResizeMode> = [("app".to_owned(), AppResizeMode::Corner)].into_iter().collect();
    let empty_map: HashMap<String, AppResizeMode> = HashMap::new();
    let other_map: HashMap<String, AppResizeMode> = [("other".to_owned(), AppResizeMode::Right)].into_iter().collect();

    assert_eq!(*apply_node_changes(&doc, &change, Some(&corner_map)), *today);
    assert_eq!(*apply_node_changes(&doc, &change, Some(&empty_map)), *today);
    assert_eq!(*apply_node_changes(&doc, &change, Some(&other_map)), *today);
}

/// ts: a left-edge batch of position and dimensions keeps the right edge, even past the clamp
#[test]
fn a_left_edge_batch_of_position_and_dimensions_keeps_the_right_edge_even_past_the_clamp() {
    let doc = live_app(|_| {});
    let modes: HashMap<String, AppResizeMode> = [("app".to_owned(), AppResizeMode::Left)].into_iter().collect();
    let next = apply_node_changes(
        &doc,
        &[
            NodeChange::Position {
                id: "app".into(),
                position: Some(DesignPoint { x: 1600.0, y: 0.0 }),
                dragging: None,
            },
            NodeChange::Dimensions {
                id: "app".into(),
                dimensions: Some((40.0, 436.0)),
                resizing: Some(true),
                set_attributes: true,
            },
        ],
        Some(&modes),
    );
    let resized = by_id(&next, "app").unwrap();
    assert_eq!(resized.viewport.unwrap().width, 200);
    assert_eq!(resized.w, 100.0);
    assert_eq!(resized.x, 1000.0 + 640.0 - 100.0);
    assert_eq!(resized.scale, Some(0.5));
}

/// ts: the final resizing:false change in edge mode keeps the scale
#[test]
fn the_final_resizing_false_change_in_edge_mode_keeps_the_scale() {
    let doc = live_app(|_| {});
    let modes: HashMap<String, AppResizeMode> = [("app".to_owned(), AppResizeMode::Left)].into_iter().collect();
    let dragged = apply_node_changes(
        &doc,
        &[
            NodeChange::Position {
                id: "app".into(),
                position: Some(DesignPoint { x: 1600.0, y: 0.0 }),
                dragging: None,
            },
            NodeChange::Dimensions {
                id: "app".into(),
                dimensions: Some((40.0, 436.0)),
                resizing: Some(true),
                set_attributes: true,
            },
        ],
        Some(&modes),
    );
    let ended = apply_node_changes(
        &dragged,
        &[NodeChange::Dimensions {
            id: "app".into(),
            dimensions: Some((40.0, 436.0)),
            resizing: Some(false),
            set_attributes: false,
        }],
        Some(&modes),
    );
    let final_frame = by_id(&ended, "app").unwrap();
    assert_eq!(final_frame.scale, Some(0.5));
    assert_eq!(final_frame.viewport, Some(AppViewport { width: 200, height: 800 }));
    assert_eq!(final_frame.x + final_frame.w, 1640.0);
}

/// ts: a viewport change that rounds to the same box is still saved
#[test]
fn a_viewport_change_that_rounds_to_the_same_box_is_still_saved() {
    let modes: HashMap<String, AppResizeMode> = [("app".to_owned(), AppResizeMode::Right)].into_iter().collect();
    let quarter = live_app(|f| {
        f.scale = Some(0.25);
        f.w = 320.0;
        f.h = 236.0;
    });
    let same = apply_node_changes(
        &quarter,
        &[NodeChange::Dimensions {
            id: "app".into(),
            dimensions: Some((320.1, 236.0)),
            resizing: Some(true),
            set_attributes: true,
        }],
        Some(&modes),
    );
    assert!(matches!(same, Cow::Borrowed(_)));

    let moved = apply_node_changes(
        &quarter,
        &[NodeChange::Dimensions {
            id: "app".into(),
            dimensions: Some((320.2, 236.0)),
            resizing: Some(true),
            set_attributes: true,
        }],
        Some(&modes),
    );
    assert!(matches!(moved, Cow::Owned(_)));
    assert_eq!(by_id(&moved, "app").unwrap().w, 320.0);
    assert_eq!(by_id(&moved, "app").unwrap().viewport.unwrap().width, 1281);
}

/// ts: a corner resize of a live app frame keeps its aspect: the width sets the scale, the viewport stays
#[test]
fn a_corner_resize_of_a_live_app_frame_keeps_its_aspect() {
    let app = live_app(|f| f.x = 0.0);
    let wider = apply_node_changes(
        &app,
        &[NodeChange::Dimensions {
            id: "app".into(),
            dimensions: Some((800.0, 450.0)),
            resizing: Some(true),
            set_attributes: true,
        }],
        None,
    );
    let resized = by_id(&wider, "app").unwrap();
    assert_eq!(resized.scale, Some(0.625));
    assert_eq!(resized.viewport, Some(AppViewport { width: 1280, height: 800 }));
    assert_eq!(box_of(Some(resized)), Some((0.0, 0.0, 800.0, 500.0 + 36.0)));

    let taller = apply_node_changes(
        &app,
        &[NodeChange::Dimensions {
            id: "app".into(),
            dimensions: Some((640.0, 636.0)),
            resizing: Some(true),
            set_attributes: true,
        }],
        None,
    );
    assert_eq!(by_id(&taller, "app").unwrap().scale, Some(0.75));
    assert_eq!(box_of(by_id(&taller, "app")), Some((0.0, 0.0, 960.0, 636.0)));
}

/// ts: React Flow measuring a node is not an edit
#[test]
fn react_flow_measuring_a_node_is_not_an_edit() {
    let doc = grouped();
    let next = apply_node_changes(
        &doc,
        &[
            NodeChange::Dimensions {
                id: "a".into(),
                dimensions: Some((333.0, 222.0)),
                resizing: None,
                set_attributes: false,
            },
            NodeChange::Select { id: "a".into(), selected: true },
        ],
        None,
    );
    assert!(matches!(next, Cow::Borrowed(_)));
}

/// ts: removing a group keeps its frames and clears their group
#[test]
fn removing_a_group_keeps_its_frames_and_clears_their_group() {
    let doc = grouped();
    let next = apply_node_changes(&doc, &[NodeChange::Remove { id: "g".into() }], None);
    let ids: Vec<&str> = next.frames.iter().map(|f| f.id.as_str()).collect();
    assert_eq!(ids, vec!["a", "b", "loose"]);
    assert_eq!(by_id(&next, "a").unwrap().group_id, None);
    assert_eq!(by_id(&next, "b").unwrap().group_id, None);
    assert_eq!(box_of(by_id(&next, "a")), box_of(by_id(&doc, "a")));
}

/// ts: removing a frame drops only that frame, with its comments
#[test]
fn removing_a_frame_drops_only_that_frame_with_its_comments() {
    let make_comment = |id: &str, frame_id: Option<&str>| DesignComment {
        id: id.into(),
        page_id: "page-1".into(),
        frame_id: frame_id.map(str::to_owned),
        x: 0.0,
        y: 0.0,
        anchor: None,
        marks: None,
        note: id.into(),
        state: DesignCommentState::Open,
        anchor_state: DesignAnchorState::Anchored,
        created_at: "2026-11-05T10:00:00.000Z".into(),
        queued: None,
        sent_at: None,
        resolved_at: None,
        reply: None,
        chat_id: None,
    };
    let mut doc = grouped();
    doc.comments = vec![make_comment("on-b", Some("b")), make_comment("on-a", Some("a")), make_comment("free", None)];
    let next = apply_node_changes(&doc, &[NodeChange::Remove { id: "b".into() }], None);
    let frame_ids: Vec<&str> = next.frames.iter().map(|f| f.id.as_str()).collect();
    let comment_ids: Vec<&str> = next.comments.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(frame_ids, vec!["a", "g", "loose"]);
    assert_eq!(comment_ids, vec!["on-a", "free"]);
}

/// ts: a new frame on an empty canvas is centred in the view
#[test]
fn a_new_frame_on_an_empty_canvas_is_centred_in_the_view() {
    let mut f = frame("tmp");
    f.title = "Note".into();
    f.w = 200.0;
    f.h = 100.0;
    let placed = place_frame(
        &empty_design_canvas(),
        PlaceFrameInput { frame: f, x: None, y: None },
        DesignBox { x: -500.0, y: 200.0, w: 1000.0, h: 600.0 },
        || "n1".into(),
    );
    match placed {
        PlaceFrameResult::Placed { doc, id } => {
            assert_eq!(id, "n1");
            assert_eq!(box_of(by_id(&doc, "n1")), Some((-100.0, 450.0, 200.0, 100.0)));
        }
        PlaceFrameResult::Limit => panic!("unexpected limit"),
    }
}

/// ts: a new frame beside others in view goes 64 px right of the last one, on the same top, not on top of it
#[test]
fn a_new_frame_beside_others_in_view_goes_64_px_right_of_the_last_one() {
    let view = DesignBox { x: 0.0, y: 0.0, w: 1000.0, h: 800.0 };
    let note = || {
        let mut f = frame("tmp");
        f.title = "Note".into();
        f.w = 200.0;
        f.h = 100.0;
        PlaceFrameInput { frame: f, x: None, y: None }
    };
    let PlaceFrameResult::Placed { doc: first, .. } = place_frame(&empty_design_canvas(), note(), view, || "n1".into())
    else {
        panic!("expected placed");
    };
    let PlaceFrameResult::Placed { doc: second, .. } = place_frame(&first, note(), view, || "n2".into()) else {
        panic!("expected placed");
    };
    assert_eq!(box_of(by_id(&second, "n2")), Some((400.0 + 200.0 + 64.0, 350.0, 200.0, 100.0)));

    let PlaceFrameResult::Placed { doc: placed, .. } = place_frame(&grouped(), note(), view, || "n3".into()) else {
        panic!("expected placed");
    };
    assert_eq!(box_of(by_id(&placed, "n3")), Some((900.0 + 64.0, 100.0, 200.0, 100.0)));
}

/// ts: frames added one after another never land on each other, even once the row runs past the view
#[test]
fn frames_added_one_after_another_never_land_on_each_other() {
    let view = DesignBox { x: 0.0, y: 0.0, w: 800.0, h: 800.0 };
    let mut doc = empty_design_canvas();
    let sizes = [(200.0, 100.0), (640.0, 400.0), (1280.0, 800.0), (1280.0, 800.0), (320.0, 240.0)];
    for (index, (w, h)) in sizes.into_iter().enumerate() {
        let mut f = frame(&format!("f{index}"));
        f.title = format!("F{index}");
        f.w = w;
        f.h = h;
        let PlaceFrameResult::Placed { doc: next, .. } =
            place_frame(&doc, PlaceFrameInput { frame: f, x: None, y: None }, view, || format!("f{index}"))
        else {
            panic!("expected placed");
        };
        doc = next;
    }
    for (i, a) in doc.frames.iter().enumerate() {
        for (j, b) in doc.frames.iter().enumerate() {
            if i == j {
                continue;
            }
            let overlap = a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h;
            assert!(!overlap, "{} overlaps {}", a.id, b.id);
        }
    }
}

/// ts: a new frame is centred when every other frame is out of view
#[test]
fn a_new_frame_is_centred_when_every_other_frame_is_out_of_view() {
    let mut f = frame("tmp");
    f.title = "Note".into();
    f.w = 200.0;
    f.h = 100.0;
    let PlaceFrameResult::Placed { doc, .. } = place_frame(
        &grouped(),
        PlaceFrameInput { frame: f, x: None, y: None },
        DesignBox { x: 5000.0, y: 5000.0, w: 1000.0, h: 800.0 },
        || "n4".into(),
    ) else {
        panic!("expected placed");
    };
    assert_eq!(box_of(by_id(&doc, "n4")), Some((5400.0, 5350.0, 200.0, 100.0)));
}

/// ts: a new frame in a group goes 64 px right of the group's last frame, on the same top
#[test]
fn a_new_frame_in_a_group_goes_64_px_right_of_the_groups_last_frame() {
    let g = grouped();
    let mut f = DesignFrame::new("tmp", DesignFrameKind::File, "Pricing", "page-1");
    f.w = 390.0;
    f.h = 844.0;
    f.group_id = Some("g".into());
    f.path = Some("design/pricing.html".into());
    f.created_by = DesignAuthor::Aiden;
    let PlaceFrameResult::Placed { doc, .. } = place_frame(
        &g,
        PlaceFrameInput { frame: f, x: None, y: None },
        DesignBox { x: 0.0, y: 0.0, w: 1000.0, h: 800.0 },
        || "f1".into(),
    ) else {
        panic!("expected placed");
    };
    assert_eq!(box_of(by_id(&doc, "f1")), Some((664.0, 140.0, 390.0, 844.0)));
    assert_eq!(by_id(&doc, "f1").unwrap().group_id.as_deref(), Some("g"));
    assert_eq!(doc.frames.len(), g.frames.len() + 1);
}

/// ts: an explicit position is kept, and a size outside the limits is clamped
#[test]
fn an_explicit_position_is_kept_and_a_size_outside_the_limits_is_clamped() {
    let mut f = frame("tmp");
    f.title = "Here".into();
    f.w = 1.0;
    f.h = 99_999.0;
    let PlaceFrameResult::Placed { doc, .. } = place_frame(
        &grouped(),
        PlaceFrameInput { frame: f, x: Some(10.0), y: Some(20.0) },
        DesignBox { x: 0.0, y: 0.0, w: 1000.0, h: 800.0 },
        || "p1".into(),
    ) else {
        panic!("expected placed");
    };
    assert_eq!(box_of(by_id(&doc, "p1")), Some((10.0, 20.0, 40.0, 8000.0)));
}

/// ts: a page holds at most 400 frames, and the canvas 4 000
#[test]
fn a_page_holds_at_most_400_frames_and_the_canvas_4_000() {
    let make_note = |page_id: &str| {
        let mut f = frame("tmp");
        f.title = "One more".into();
        f.w = 200.0;
        f.h = 100.0;
        f.page_id = page_id.into();
        PlaceFrameInput { frame: f, x: None, y: None }
    };
    let view = DesignBox { x: 0.0, y: 0.0, w: 1000.0, h: 800.0 };
    let full = canvas((0..400).map(|i| frame(&format!("f{i}"))).collect());
    assert!(matches!(place_frame(&full, make_note("page-1"), view, || "extra".into()), PlaceFrameResult::Limit));

    let almost = canvas((0..399).map(|i| frame(&format!("f{i}"))).collect());
    assert!(matches!(
        place_frame(&almost, make_note("page-1"), view, || "last".into()),
        PlaceFrameResult::Placed { .. }
    ));

    let pages: Vec<DesignPage> = (0..10)
        .map(|i| DesignPage {
            id: if i == 0 { "page-1".into() } else { format!("page-{}", i + 1) },
            name: format!("Page {}", i + 1),
            named_for: None,
        })
        .collect();
    let mut second = full.clone();
    second.pages = pages.clone();
    assert!(matches!(
        place_frame(&second, make_note("page-2"), view, || "other".into()),
        PlaceFrameResult::Placed { .. }
    ));

    let mut everywhere = second.clone();
    for page in &pages[1..9] {
        for i in 0..400 {
            let mut f = frame(&format!("{}-{i}", page.id));
            f.page_id = page.id.clone();
            everywhere.frames.push(f);
        }
    }
    for i in 0..400 {
        let mut f = frame(&format!("last-{i}"));
        f.page_id = "page-10".into();
        everywhere.frames.push(f);
    }
    assert_eq!(everywhere.frames.len(), 4000);
    everywhere.pages.push(DesignPage { id: "page-11".into(), name: "Page 11".into(), named_for: None });
    assert!(matches!(place_frame(&everywhere, make_note("page-11"), view, || "over".into()), PlaceFrameResult::Limit));
}

/// ts: placeFrame puts the frame on the given page, and on the first page when that page is gone
#[test]
fn place_frame_puts_the_frame_on_the_given_page_and_on_the_first_page_when_that_page_is_gone() {
    let make_note = |page_id: &str| {
        let mut f = frame("tmp");
        f.title = "N".into();
        f.w = 200.0;
        f.h = 100.0;
        f.page_id = page_id.into();
        PlaceFrameInput { frame: f, x: None, y: None }
    };
    let view = DesignBox { x: 0.0, y: 0.0, w: 1000.0, h: 800.0 };
    let mut doc = canvas(vec![frame("a")]);
    doc.pages = vec![
        DesignPage { id: "page-1".into(), name: "Page 1".into(), named_for: None },
        DesignPage { id: "p2".into(), name: "Page 2".into(), named_for: None },
    ];
    let PlaceFrameResult::Placed { doc: placed, .. } = place_frame(&doc, make_note("p2"), view, || "n".into()) else {
        panic!("expected placed");
    };
    assert_eq!(by_id(&placed, "n").unwrap().page_id, "p2");
    assert_eq!(box_of(by_id(&placed, "n")), Some((400.0, 350.0, 200.0, 100.0)));

    let PlaceFrameResult::Placed { doc: gone, .. } = place_frame(&doc, make_note("deleted"), view, || "m".into())
    else {
        panic!("expected placed");
    };
    assert_eq!(by_id(&gone, "m").unwrap().page_id, "page-1");
}

/// ts: duplicating frames copies them 32 px down and right with new ids
#[test]
fn duplicating_frames_copies_them_32_px_down_and_right_with_new_ids() {
    let doc = grouped();
    let next = duplicate_frames(&doc, &["a", "loose"], make_new_id()).doc;
    assert_eq!(next.frames.len(), doc.frames.len() + 2);
    assert_eq!(box_of(by_id(&next, "new-1")), Some((152.0, 172.0, 200.0, 120.0)));
    assert_eq!(by_id(&next, "new-1").unwrap().group_id.as_deref(), Some("g"));
    assert_eq!(box_of(by_id(&next, "new-2")), Some((2032.0, 32.0, 200.0, 120.0)));
    assert_eq!(box_of(by_id(&next, "a")), box_of(by_id(&doc, "a")));
}

/// ts: duplicating a group copies its frames into the new group
#[test]
fn duplicating_a_group_copies_its_frames_into_the_new_group() {
    let doc = grouped();
    let next = duplicate_frames(&doc, &["g"], make_new_id()).doc;
    let copy = next.frames.iter().find(|e| e.kind == DesignFrameKind::Group && e.id != "g").unwrap();
    let members: Vec<[f64; 2]> =
        next.frames.iter().filter(|e| e.group_id.as_deref() == Some(copy.id.as_str())).map(|e| [e.x, e.y]).collect();
    assert_eq!(box_of(Some(copy)), Some((132.0, 132.0, 800.0, 400.0)));
    assert_eq!(members, vec![[152.0, 172.0], [432.0, 172.0]]);
    assert_eq!(next.frames.iter().filter(|e| e.group_id.as_deref() == Some("g")).count(), 2);
}

/// ts: a copy never joins a locked group it was not copied with, and a copied locked group stays locked
#[test]
fn a_copy_never_joins_a_locked_group_and_a_copied_locked_group_stays_locked() {
    let mut locked = grouped();
    for entry in &mut locked.frames {
        if entry.id == "g" {
            entry.locked = Some(true);
        }
    }
    let member = duplicate_frames(&locked, &["a"], make_new_id()).doc;
    assert_eq!(by_id(&member, "new-1").unwrap().group_id, None);
    assert_eq!(member.frames.iter().filter(|e| e.group_id.as_deref() == Some("g")).count(), 2);
    assert_eq!(box_of(by_id(&member, "g")), box_of(by_id(&locked, "g")));

    let whole = duplicate_frames(&locked, &["g"], make_new_id()).doc;
    let copy = whole.frames.iter().find(|e| e.kind == DesignFrameKind::Group && e.id != "g").unwrap();
    assert_eq!(copy.locked, Some(true));
    assert_eq!(whole.frames.iter().filter(|e| e.group_id.as_deref() == Some(copy.id.as_str())).count(), 2);
    assert_eq!(whole.frames.iter().filter(|e| e.group_id.as_deref() == Some("g")).count(), 2);
}

/// ts: a duplicate that would pass 400 frames on a page changes nothing
#[test]
fn a_duplicate_that_would_pass_400_frames_on_a_page_changes_nothing() {
    let full = canvas((0..399).map(|i| frame(&format!("f{i}"))).collect());
    assert!(matches!(duplicate_frames(&full, &["f0", "f1"], make_new_id()).doc, Cow::Borrowed(_)));
    assert_eq!(duplicate_frames(&full, &["f0"], make_new_id()).doc.frames.len(), 400);
}

/// ts: an arrow is drawn where its ends are, and only its line takes the pointer
#[test]
fn an_arrow_is_drawn_where_its_ends_are_and_only_its_line_takes_the_pointer() {
    let mut a = frame("a");
    a.kind = DesignFrameKind::Shape;
    a.shape = Some(DesignShapeKind::Rect);
    a.w = 100.0;
    a.h = 60.0;
    let mut b = frame("b");
    b.kind = DesignFrameKind::Shape;
    b.shape = Some(DesignShapeKind::Rect);
    b.x = 400.0;
    b.w = 100.0;
    b.h = 60.0;
    let mut ab = frame("ab");
    ab.kind = DesignFrameKind::Connector;
    ab.x = 9999.0;
    ab.y = 9999.0;
    ab.w = 1.0;
    ab.h = 1.0;
    ab.ends = Some([
        DesignConnectorEnd { x: 0.0, y: 0.0, frame_id: Some("a".into()), side: None },
        DesignConnectorEnd { x: 0.0, y: 0.0, frame_id: Some("b".into()), side: None },
    ]);
    let doc = canvas(vec![a, b, ab]);
    let nodes = nodes_from_canvas(&doc, "page-1", &HashSet::new());
    let node = nodes.iter().find(|n| n.id == "ab").unwrap();
    assert_eq!(node.data.ends, Some([DesignPoint { x: 100.0, y: 30.0 }, DesignPoint { x: 400.0, y: 30.0 }]));
    assert_eq!((node.position.x, node.position.y, node.width), (88.0, 18.0, 324.0));
    assert_eq!(node.style.map(|s| s.pointer_events), Some("none"));
    assert_eq!(nodes.iter().find(|n| n.id == "a").unwrap().style, None);
}

/// ts: an artboard draws under what is in it and carries it when moved
#[test]
fn an_artboard_draws_under_what_is_in_it_and_carries_it_when_moved() {
    let mut card = frame("card");
    card.kind = DesignFrameKind::Shape;
    card.shape = Some(DesignShapeKind::Rect);
    card.x = 50.0;
    card.y = 50.0;
    card.group_id = Some("board".into());
    let mut board = frame("board");
    board.kind = DesignFrameKind::Frame;
    board.w = 800.0;
    board.h = 600.0;
    let doc = canvas(vec![card, board]);

    let ids: Vec<String> = nodes_from_canvas(&doc, "page-1", &HashSet::new()).into_iter().map(|n| n.id).collect();
    assert_eq!(ids, vec!["board", "card"]);

    let moved = apply_node_changes(
        &doc,
        &[NodeChange::Position {
            id: "board".into(),
            position: Some(DesignPoint { x: 100.0, y: 0.0 }),
            dragging: Some(true),
        }],
        None,
    );
    assert_eq!(box_of(by_id(&moved, "card")), Some((150.0, 50.0, 200.0, 120.0)));
}

/// ts: a shape can be resized small, but an arrow's box is not resized at all
#[test]
fn a_shape_can_be_resized_small_but_an_arrows_box_is_not_resized_at_all() {
    let mut s = frame("s");
    s.kind = DesignFrameKind::Shape;
    s.shape = Some(DesignShapeKind::Oval);
    let mut c = frame("c");
    c.kind = DesignFrameKind::Connector;
    c.ends = Some([
        DesignConnectorEnd { x: 0.0, y: 0.0, frame_id: None, side: None },
        DesignConnectorEnd { x: 100.0, y: 0.0, frame_id: None, side: None },
    ]);
    let doc = canvas(vec![s, c]);
    let next = apply_node_changes(
        &doc,
        &[
            NodeChange::Dimensions {
                id: "s".into(),
                dimensions: Some((10.0, 2.0)),
                resizing: Some(true),
                set_attributes: false,
            },
            NodeChange::Dimensions {
                id: "c".into(),
                dimensions: Some((500.0, 500.0)),
                resizing: Some(true),
                set_attributes: false,
            },
        ],
        None,
    );
    assert_eq!((by_id(&next, "s").unwrap().w, by_id(&next, "s").unwrap().h), (10.0, 8.0));
    assert_eq!(by_id(&next, "c").unwrap().ends, by_id(&doc, "c").unwrap().ends);
}

/// ts: duplicating boxes with the arrow between them joins the copied arrow to the copies
#[test]
fn duplicating_boxes_with_the_arrow_between_them_joins_the_copied_arrow_to_the_copies() {
    let mut a = frame("a");
    a.kind = DesignFrameKind::Shape;
    a.shape = Some(DesignShapeKind::Rect);
    a.w = 100.0;
    a.h = 60.0;
    let mut b = frame("b");
    b.kind = DesignFrameKind::Shape;
    b.shape = Some(DesignShapeKind::Rect);
    b.x = 400.0;
    b.w = 100.0;
    b.h = 60.0;
    let mut ab = frame("ab");
    ab.kind = DesignFrameKind::Connector;
    ab.ends = Some([
        DesignConnectorEnd { x: 100.0, y: 30.0, frame_id: Some("a".into()), side: None },
        DesignConnectorEnd { x: 400.0, y: 30.0, frame_id: Some("b".into()), side: None },
    ]);
    let doc = canvas(vec![a, b, ab]);

    let all = duplicate_frames(&doc, &["a", "b", "ab"], make_new_id()).doc;
    let copied = all.frames.iter().find(|e| e.kind == DesignFrameKind::Connector && e.id != "ab").unwrap();
    let end_ids: Vec<Option<&str>> = copied.ends.as_ref().unwrap().iter().map(|e| e.frame_id.as_deref()).collect();
    assert_eq!(end_ids, vec![Some("new-1"), Some("new-2")]);

    let alone = duplicate_frames(&doc, &["ab"], make_new_id()).doc;
    assert_eq!(
        by_id(&alone, "new-1").unwrap().ends,
        Some([
            DesignConnectorEnd { x: 132.0, y: 62.0, frame_id: None, side: None },
            DesignConnectorEnd { x: 432.0, y: 62.0, frame_id: None, side: None },
        ])
    );
}

/// ts: a hidden frame is not drawn, and an artboard's items hide with it
#[test]
fn a_hidden_frame_is_not_drawn_and_an_artboards_items_hide_with_it() {
    let mut board = frame("board");
    board.kind = DesignFrameKind::Frame;
    board.hidden = Some(true);
    let mut inside = frame("inside");
    inside.group_id = Some("board".into());
    let doc = canvas(vec![board, inside, frame("shown")]);
    let hidden: HashMap<String, bool> =
        nodes_from_canvas(&doc, "page-1", &HashSet::new()).into_iter().map(|n| (n.id, n.hidden)).collect();
    assert_eq!(hidden.get("board"), Some(&true));
    assert_eq!(hidden.get("inside"), Some(&true));
    assert_eq!(hidden.get("shown"), Some(&false));
}

/// ts: a locked frame does not move, resize or go away, and its copy is unlocked
#[test]
fn a_locked_frame_does_not_move_resize_or_go_away_and_its_copy_is_unlocked() {
    let mut pinned = frame("pinned");
    pinned.locked = Some(true);
    pinned.x = 10.0;
    pinned.y = 20.0;
    let doc = canvas(vec![pinned, frame("free")]);
    let after = apply_node_changes(
        &doc,
        &[
            NodeChange::Position {
                id: "pinned".into(),
                position: Some(DesignPoint { x: 500.0, y: 500.0 }),
                dragging: None,
            },
            NodeChange::Dimensions {
                id: "pinned".into(),
                dimensions: Some((900.0, 900.0)),
                resizing: Some(true),
                set_attributes: false,
            },
            NodeChange::Remove { id: "pinned".into() },
        ],
        None,
    );
    assert!(matches!(after, Cow::Borrowed(_)));
    let removed_free = apply_node_changes(&doc, &[NodeChange::Remove { id: "free".into() }], None);
    assert_eq!(box_of(by_id(&removed_free, "pinned")), Some((10.0, 20.0, 200.0, 120.0)));

    let sel: HashSet<String> = ["pinned".to_owned()].into_iter().collect();
    let nodes = nodes_from_canvas(&doc, "page-1", &sel);
    let node = nodes.iter().find(|n| n.id == "pinned").unwrap();
    assert_eq!(node.draggable, Some(false));
    assert_eq!(node.deletable, Some(false));

    let copied = duplicate_frames(&doc, &["pinned"], make_new_id()).doc;
    assert_eq!(copied.frames.last().unwrap().locked, None);
}

/// ts: presenting a frame shows it with what is in it and its own arrows, never a neighbour on top of it
#[test]
fn presenting_a_frame_shows_it_with_what_is_in_it_and_its_own_arrows() {
    let mut board = frame("board");
    board.kind = DesignFrameKind::Frame;
    board.w = 1000.0;
    board.h = 800.0;
    let mut inner = frame("inner");
    inner.kind = DesignFrameKind::Group;
    inner.group_id = Some("board".into());
    inner.x = 50.0;
    inner.y = 50.0;
    inner.w = 400.0;
    inner.h = 300.0;
    let mut deep = frame("deep");
    deep.group_id = Some("inner".into());
    deep.x = 60.0;
    deep.y = 60.0;
    let mut title = frame("title");
    title.group_id = Some("board".into());
    title.x = 500.0;
    title.y = 50.0;
    let mut overlap = frame("overlap");
    overlap.x = 100.0;
    overlap.y = 100.0;
    let mut beside = frame("beside");
    beside.x = 1010.0;
    let mut inside_arrow = frame("inside-arrow");
    inside_arrow.kind = DesignFrameKind::Connector;
    inside_arrow.ends = Some([
        DesignConnectorEnd { x: 0.0, y: 0.0, frame_id: Some("deep".into()), side: Some(DesignSide::Right) },
        DesignConnectorEnd { x: 0.0, y: 0.0, frame_id: Some("title".into()), side: Some(DesignSide::Left) },
    ]);
    let mut outward_arrow = frame("outward-arrow");
    outward_arrow.kind = DesignFrameKind::Connector;
    outward_arrow.ends = Some([
        DesignConnectorEnd { x: 0.0, y: 0.0, frame_id: Some("title".into()), side: Some(DesignSide::Right) },
        DesignConnectorEnd { x: 0.0, y: 0.0, frame_id: Some("beside".into()), side: Some(DesignSide::Left) },
    ]);
    let mut loose_arrow = frame("loose-arrow");
    loose_arrow.kind = DesignFrameKind::Connector;
    loose_arrow.ends = Some([
        DesignConnectorEnd { x: 10.0, y: 10.0, frame_id: None, side: None },
        DesignConnectorEnd { x: 90.0, y: 90.0, frame_id: None, side: None },
    ]);

    let doc = canvas(vec![board, inner, deep, title, overlap, beside, inside_arrow, outward_arrow, loose_arrow]);
    let mut shown: Vec<String> = presented_frame_ids(&doc, "board").into_iter().collect();
    shown.sort();
    assert_eq!(shown, vec!["board", "deep", "inner", "inside-arrow", "title"]);
    let beside_shown: Vec<String> = presented_frame_ids(&doc, "beside").into_iter().collect();
    assert_eq!(beside_shown, vec!["beside"]);
    assert!(presented_frame_ids(&doc, "gone").is_empty());
}

/// ts: canvas focus waits until every target frame is present and measured before fitting
#[test]
fn canvas_focus_waits_until_every_target_frame_is_present_and_measured_before_fitting() {
    let mut measured: HashSet<&str> = ["f1"].into_iter().collect();
    assert_eq!(
        resolve_canvas_focus(ResolveCanvasFocusInput {
            requested_ids: &["f1", "f2"],
            node_ids: &["f1", "f2"],
            hidden_ids: &[],
            is_measured: |id: &str| measured.contains(id),
            waited_ms: 200,
            max_wait_ms: 3_000,
        }),
        CanvasFocusResolution::Wait
    );
    assert_eq!(
        resolve_canvas_focus(ResolveCanvasFocusInput {
            requested_ids: &[],
            node_ids: &["f1", "f2"],
            hidden_ids: &[],
            is_measured: |id: &str| measured.contains(id),
            waited_ms: 200,
            max_wait_ms: 3_000,
        }),
        CanvasFocusResolution::Wait
    );

    measured.insert("f2");
    assert_eq!(
        resolve_canvas_focus(ResolveCanvasFocusInput {
            requested_ids: &["f1", "f2"],
            node_ids: &["f1", "f2", "other"],
            hidden_ids: &[],
            is_measured: |id: &str| measured.contains(id),
            waited_ms: 200,
            max_wait_ms: 3_000,
        }),
        CanvasFocusResolution::Fit(vec!["f1".into(), "f2".into()])
    );
    assert_eq!(
        resolve_canvas_focus(ResolveCanvasFocusInput {
            requested_ids: &[],
            node_ids: &["f1", "f2"],
            hidden_ids: &[],
            is_measured: |id: &str| measured.contains(id),
            waited_ms: 200,
            max_wait_ms: 3_000,
        }),
        CanvasFocusResolution::Fit(vec![])
    );
    assert_eq!(
        resolve_canvas_focus(ResolveCanvasFocusInput {
            requested_ids: &["gone"],
            node_ids: &["f1"],
            hidden_ids: &[],
            is_measured: |_: &str| true,
            waited_ms: 3_000,
            max_wait_ms: 3_000,
        }),
        CanvasFocusResolution::Drop
    );
}

/// ts: hidden frames never stall canvas focus or enter fitView targets
#[test]
fn hidden_frames_never_stall_canvas_focus_or_enter_fit_view_targets() {
    let measured: HashSet<&str> = ["f1"].into_iter().collect();
    assert_eq!(
        resolve_canvas_focus(ResolveCanvasFocusInput {
            requested_ids: &[],
            node_ids: &["f1", "hidden-1"],
            hidden_ids: &["hidden-1"],
            is_measured: |id: &str| measured.contains(id),
            waited_ms: 0,
            max_wait_ms: 3_000,
        }),
        CanvasFocusResolution::Fit(vec![])
    );
    assert_eq!(
        resolve_canvas_focus(ResolveCanvasFocusInput {
            requested_ids: &["f1", "hidden-1"],
            node_ids: &["f1", "hidden-1"],
            hidden_ids: &["hidden-1"],
            is_measured: |id: &str| measured.contains(id),
            waited_ms: 0,
            max_wait_ms: 3_000,
        }),
        CanvasFocusResolution::Fit(vec!["f1".into()])
    );
    assert_eq!(
        resolve_canvas_focus(ResolveCanvasFocusInput {
            requested_ids: &["hidden-1"],
            node_ids: &["f1", "hidden-1"],
            hidden_ids: &["hidden-1"],
            is_measured: |id: &str| measured.contains(id),
            waited_ms: 0,
            max_wait_ms: 3_000,
        }),
        CanvasFocusResolution::Drop
    );
    assert_eq!(
        resolve_canvas_focus(ResolveCanvasFocusInput {
            requested_ids: &[],
            node_ids: &["hidden-1"],
            hidden_ids: &["hidden-1"],
            is_measured: |_: &str| false,
            waited_ms: 0,
            max_wait_ms: 3_000,
        }),
        CanvasFocusResolution::Drop
    );
}

/// ts: 4c: ⌘D's copy of a frame has no measures
#[test]
fn cmd_d_copy_of_a_frame_has_no_measures() {
    let measure = DesignMeasure {
        id: "m1".into(),
        from: DesignMeasureEnd {
            selector: "h1".into(),
            tag: "h1".into(),
            text: String::new(),
            rect: DesignRect { x: 0.0, y: 0.0, w: 10.0, h: 10.0 },
        },
        to: DesignMeasureEnd {
            selector: "main".into(),
            tag: "main".into(),
            text: String::new(),
            rect: DesignRect { x: 0.0, y: 0.0, w: 100.0, h: 100.0 },
        },
        relation: DesignMeasureRelation::Inside,
        gaps: DesignGaps::Inside { top: 0, right: 90, bottom: 90, left: 0 },
        state: DesignMeasureState::Ok,
        created_at: "2026-11-29T00:00:00.000Z".into(),
    };
    let mut p = frame("p");
    p.kind = DesignFrameKind::File;
    p.path = Some("design/home.html".into());
    p.measures = Some(vec![measure.clone()]);
    let doc = canvas(vec![p]);
    let next = duplicate_frames(&doc, &["p"], || "copy".into()).doc;
    assert_eq!(by_id(&next, "p").unwrap().measures, Some(vec![measure]));
    assert_eq!(by_id(&next, "copy").unwrap().measures, None);
}

/// ts: 5b: a resize below 480 × 360 stops at it, per axis
#[test]
fn styles_resize_below_480_x_360_stops_at_it_per_axis() {
    let doc = canvas(vec![styles_at("s")]);
    let resized = apply_node_changes(
        &doc,
        &[NodeChange::Dimensions {
            id: "s".into(),
            dimensions: Some((100.0, 900.0)),
            resizing: Some(true),
            set_attributes: true,
        }],
        None,
    );
    assert_eq!((by_id(&resized, "s").unwrap().w, by_id(&resized, "s").unwrap().h), (480.0, 900.0));
    let short = apply_node_changes(
        &doc,
        &[NodeChange::Dimensions {
            id: "s".into(),
            dimensions: Some((700.0, 50.0)),
            resizing: Some(true),
            set_attributes: true,
        }],
        None,
    );
    assert_eq!((by_id(&short, "s").unwrap().w, by_id(&short, "s").unwrap().h), (700.0, 360.0));
}

/// ts: 5b: ⌘D of a lone styles frame copies nothing and reports it as existing
#[test]
fn cmd_d_of_a_lone_styles_frame_copies_nothing_and_reports_it_as_existing() {
    let doc = canvas(vec![styles_at("s")]);
    let copied = duplicate_frames(&doc, &["s"], make_new_id());
    assert!(matches!(copied.doc, Cow::Borrowed(_)));
    assert_eq!(copied.existing, vec!["s"]);
}

/// ts: 5b: ⌘D of a styles frame and a note copies the note only
#[test]
fn cmd_d_of_a_styles_frame_and_a_note_copies_the_note_only() {
    let mut n = frame("n");
    n.x = 2000.0;
    let doc = canvas(vec![styles_at("s"), n]);
    let copied = duplicate_frames(&doc, &["s", "n"], make_new_id());
    assert_eq!(copied.existing, vec!["s"]);
    let summary: Vec<(&str, DesignFrameKind)> = copied.doc.frames.iter().map(|e| (e.id.as_str(), e.kind)).collect();
    assert_eq!(
        summary,
        vec![("s", DesignFrameKind::Styles), ("n", DesignFrameKind::Note), ("new-1", DesignFrameKind::Note)]
    );
}

/// ts: 5b: ⌘D of a group holding a styles frame copies the group and its other members
#[test]
fn cmd_d_of_a_group_holding_a_styles_frame_copies_the_group_and_its_other_members() {
    let mut g = frame("g");
    g.kind = DesignFrameKind::Group;
    g.w = 3000.0;
    g.h = 1000.0;
    let mut s = styles_at("s");
    s.group_id = Some("g".into());
    let mut n = frame("n");
    n.group_id = Some("g".into());
    n.x = 1200.0;
    let doc = canvas(vec![g, s, n]);
    let copied = duplicate_frames(&doc, &["g"], make_new_id());
    assert_eq!(copied.existing, vec!["s"]);
    let group = copied.doc.frames.iter().find(|e| e.kind == DesignFrameKind::Group && e.id != "g").unwrap();
    let member_kinds: Vec<DesignFrameKind> =
        copied.doc.frames.iter().filter(|e| e.group_id.as_deref() == Some(group.id.as_str())).map(|e| e.kind).collect();
    assert_eq!(member_kinds, vec![DesignFrameKind::Note]);
    assert_eq!(copied.doc.frames.iter().filter(|e| e.kind == DesignFrameKind::Styles).count(), 1);
}

/// ts: 6a: edge resize on a component card clamps viewport to 120×80 min while keeping scale
#[test]
fn edge_resize_on_a_component_card_clamps_viewport_to_120x80_min_while_keeping_scale() {
    let mut card = DesignFrame::new("c1", DesignFrameKind::Component, "Primary", "page-1");
    card.x = 100.0;
    card.y = 100.0;
    card.w = 200.0;
    card.h = 176.0;
    card.app_root = Some(".".into());
    card.component_file = Some("src/Button.canvas.tsx".into());
    card.export_name = Some("Primary".into());
    card.viewport = Some(AppViewport { width: 400, height: 280 });
    card.scale = Some(0.5);
    let doc = canvas(vec![card]);
    let modes: HashMap<String, AppResizeMode> = [("c1".to_owned(), AppResizeMode::Right)].into_iter().collect();
    let resized = apply_node_changes(
        &doc,
        &[NodeChange::Dimensions {
            id: "c1".into(),
            dimensions: Some((20.0, 176.0)),
            resizing: Some(true),
            set_attributes: true,
        }],
        Some(&modes),
    );
    let after = by_id(&resized, "c1").unwrap();
    assert_eq!(after.viewport.unwrap().width, 120);
    assert_eq!(after.scale, Some(0.5));
}
