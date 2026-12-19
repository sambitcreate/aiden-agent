//! port-of: renderer/design/live-set-core.test.ts

use std::collections::HashSet;

use aiden_design_core::app_frame::AppViewport;
use aiden_design_core::schema::{DesignAuthor, DesignFrame, DesignFrameKind};
use aiden_feature_design_mode::canvas_core::live_set::{
    DESIGN_LIVE_LIMIT, LiveViewSize, LiveViewport, SelectLiveFramesInput, select_live_frames,
};
use pretty_assertions::assert_eq;

fn file_frame(id: &str, x: f64, y: f64, w: f64, h: f64) -> DesignFrame {
    let mut f = DesignFrame::new(id, DesignFrameKind::File, id, "page-1");
    f.x = x;
    f.y = y;
    f.w = w;
    f.h = h;
    f.path = Some(format!("design/{id}.html"));
    f.created_by = DesignAuthor::Aiden;
    f
}

fn app_frame(id: &str, x: f64, y: f64, w: f64, h: f64) -> DesignFrame {
    let mut f = DesignFrame::new(id, DesignFrameKind::App, id, "page-1");
    f.x = x;
    f.y = y;
    f.w = w;
    f.h = h;
    f.app_root = Some(".".into());
    f.route = Some("/".into());
    f.viewport = Some(AppViewport { width: 400, height: 400 });
    f.scale = Some(0.5);
    f.created_by = DesignAuthor::Aiden;
    f
}

const VIEW: LiveViewSize = LiveViewSize { w: 1000.0, h: 800.0 };
const ORIGIN: LiveViewport = LiveViewport { x: 0.0, y: 0.0, zoom: 1.0 };

fn sorted(set: &HashSet<String>) -> Vec<String> {
    let mut list: Vec<String> = set.iter().cloned().collect();
    list.sort();
    list
}

fn run_live(
    frames: &[DesignFrame],
    viewport: LiveViewport,
    selected: &[&str],
    entered: Option<&str>,
    previous: &[&str],
    visible: Option<bool>,
) -> HashSet<String> {
    let sel: HashSet<String> = selected.iter().map(|s| (*s).to_owned()).collect();
    let prev: HashSet<String> = previous.iter().map(|s| (*s).to_owned()).collect();
    select_live_frames(SelectLiveFramesInput {
        frames,
        viewport,
        view: VIEW,
        selected: &sel,
        entered,
        previous: &prev,
        visible,
    })
}

/// ts: only file and artifact frames are ever live
#[test]
fn only_file_and_artifact_frames_are_ever_live() {
    let mut art = DesignFrame::new("art", DesignFrameKind::Artifact, "Art", "page-1");
    art.x = 300.0;
    art.w = 200.0;
    art.h = 200.0;
    art.media_id = Some("a1".into());
    art.created_by = DesignAuthor::Aiden;
    let mut note = DesignFrame::new("note", DesignFrameKind::Note, "Note", "page-1");
    note.y = 300.0;
    note.w = 200.0;
    note.h = 200.0;
    note.text = Some(String::new());
    let mut pic = DesignFrame::new("pic", DesignFrameKind::Image, "Pic", "page-1");
    pic.x = 300.0;
    pic.y = 300.0;
    pic.w = 200.0;
    pic.h = 200.0;
    pic.path = Some("a.png".into());
    let mut group = DesignFrame::new("group", DesignFrameKind::Group, "Group", "page-1");
    group.w = 900.0;
    group.h = 700.0;

    let frames = vec![file_frame("page", 0.0, 0.0, 200.0, 200.0), art, note, pic, group];
    assert_eq!(sorted(&run_live(&frames, ORIGIN, &["note", "group"], Some("pic"), &[], None)), vec!["art", "page"]);
}

/// ts: below 25 % zoom nothing is live, not even the selection or the entered frame
#[test]
fn below_25_percent_zoom_nothing_is_live_not_even_the_selection_or_the_entered_frame() {
    let frames = vec![file_frame("a", 0.0, 0.0, 200.0, 200.0), file_frame("b", 300.0, 0.0, 200.0, 200.0)];
    assert_eq!(
        sorted(&run_live(&frames, LiveViewport { x: 0.0, y: 0.0, zoom: 0.2 }, &["a"], Some("b"), &[], None)),
        Vec::<String>::new()
    );
    assert_eq!(
        sorted(&run_live(&frames, LiveViewport { x: 0.0, y: 0.0, zoom: 0.25 }, &[], Some("b"), &[], None)),
        vec!["a", "b"]
    );
}

/// ts: the entered frame is live even off-screen, ahead of everything else
#[test]
fn the_entered_frame_is_live_even_off_screen_ahead_of_everything_else() {
    let mut frames: Vec<DesignFrame> = (0..10)
        .map(|i| file_frame(&format!("on{i}"), (i % 5) as f64 * 200.0, (i / 5) as f64 * 300.0, 200.0, 200.0))
        .collect();
    frames.push(file_frame("far", 50_000.0, 50_000.0, 200.0, 200.0));
    let result = run_live(&frames, ORIGIN, &[], Some("far"), &[], None);
    assert!(result.contains("far"));
    assert_eq!(result.len(), DESIGN_LIVE_LIMIT);
}

/// ts: selected frames come before frames that are only in view, even off-screen
#[test]
fn selected_frames_come_before_frames_that_are_only_in_view_even_off_screen() {
    let mut frames: Vec<DesignFrame> = (0..10)
        .map(|i| file_frame(&format!("on{i}"), (i % 5) as f64 * 200.0, (i / 5) as f64 * 300.0, 200.0, 200.0))
        .collect();
    frames.push(file_frame("far", 50_000.0, 0.0, 200.0, 200.0));
    frames.push(file_frame("far2", -50_000.0, 0.0, 200.0, 200.0));
    let result = run_live(&frames, ORIGIN, &["far", "far2"], None, &[], None);
    assert!(result.contains("far"));
    assert!(result.contains("far2"));
    assert_eq!(result.len(), DESIGN_LIVE_LIMIT);
}

/// ts: frames in view are ranked by the screen area they cover
#[test]
fn frames_in_view_are_ranked_by_the_screen_area_they_cover() {
    let mut frames = vec![
        file_frame("small", 0.0, 0.0, 50.0, 50.0),
        file_frame("large", 100.0, 0.0, 400.0, 400.0),
        file_frame("clipped", 980.0, 0.0, 800.0, 300.0),
    ];
    for i in 0..5 {
        frames.push(file_frame(&format!("mid{i}"), i as f64 * 160.0, 500.0, 150.0, 150.0));
    }
    let result = run_live(&frames, ORIGIN, &[], None, &[], None);
    assert_eq!(result.len(), DESIGN_LIVE_LIMIT);
    assert!(result.contains("large"));
    assert!(!result.contains("small"));
    assert!(!result.contains("clipped"));
}

/// ts: with 40 frames in view at most 6 are live
#[test]
fn with_40_frames_in_view_at_most_6_are_live() {
    let frames: Vec<DesignFrame> = (0..40)
        .map(|i| file_frame(&format!("f{i}"), (i % 8) as f64 * 120.0, (i / 8) as f64 * 150.0, 100.0, 100.0))
        .collect();
    assert_eq!(run_live(&frames, ORIGIN, &[], None, &[], None).len(), DESIGN_LIVE_LIMIT);
}

/// ts: frames fully off-screen are not live unless entered or selected
#[test]
fn frames_fully_off_screen_are_not_live_unless_entered_or_selected() {
    let frames = vec![
        file_frame("left", -500.0, 0.0, 200.0, 200.0),
        file_frame("below", 0.0, 900.0, 200.0, 200.0),
        file_frame("here", 0.0, 0.0, 200.0, 200.0),
    ];
    assert_eq!(sorted(&run_live(&frames, ORIGIN, &[], None, &[], None)), vec!["here"]);
    assert_eq!(
        sorted(&run_live(&frames, LiveViewport { x: 600.0, y: 0.0, zoom: 1.0 }, &[], None, &[], None)),
        vec!["here", "left"]
    );
}

/// ts: a live frame still half in view keeps its place over a newcomer of the same size
#[test]
fn a_live_frame_still_half_in_view_keeps_its_place_over_a_newcomer_of_the_same_size() {
    let mut frames: Vec<DesignFrame> =
        (0..5).map(|i| file_frame(&format!("f{i}"), 100.0 + i as f64 * 140.0, 0.0, 120.0, 200.0)).collect();
    let newcomer = file_frame("new", 400.0, 300.0, 60.0, 200.0);
    let edge = file_frame("edge", -60.0, 300.0, 120.0, 200.0);
    frames.push(newcomer);
    frames.push(edge);

    let result = run_live(&frames, ORIGIN, &[], None, &["f0", "f1", "f2", "f3", "f4", "edge"], None);
    assert!(result.contains("edge"));
    assert!(!result.contains("new"));
    assert_eq!(result.len(), DESIGN_LIVE_LIMIT);
    assert!(run_live(&frames, ORIGIN, &[], None, &[], None).contains("new"));
}

/// ts: a live frame less than half in view gives way to a newcomer that shows more
#[test]
fn a_live_frame_less_than_half_in_view_gives_way_to_a_newcomer_that_shows_more() {
    let mut frames: Vec<DesignFrame> =
        (0..5).map(|i| file_frame(&format!("f{i}"), 100.0 + i as f64 * 140.0, 0.0, 120.0, 200.0)).collect();
    frames.push(file_frame("edge", -90.0, 300.0, 120.0, 200.0));
    frames.push(file_frame("new", 400.0, 300.0, 60.0, 200.0));

    let result = run_live(&frames, ORIGIN, &[], None, &["f0", "f1", "f2", "f3", "f4", "edge"], None);
    assert!(!result.contains("edge"));
    assert!(result.contains("new"));
}

/// ts: zoom scales the on-screen area and the view in canvas coordinates
#[test]
fn zoom_scales_the_on_screen_area_and_the_view_in_canvas_coordinates() {
    let frames = vec![file_frame("in", 1700.0, 1300.0, 200.0, 200.0), file_frame("out", 2100.0, 0.0, 200.0, 200.0)];
    assert_eq!(
        sorted(&run_live(&frames, LiveViewport { x: 0.0, y: 0.0, zoom: 0.5 }, &[], None, &[], None)),
        vec!["in"]
    );
}

/// ts: app frames compete with page frames for the six live slots, and an entered app frame is always live
#[test]
fn app_frames_compete_with_page_frames_for_the_six_live_slots_and_entered_app_frame_is_always_live() {
    let mut frames: Vec<DesignFrame> = Vec::new();
    for i in 0..4 {
        frames.push(file_frame(&format!("page-{i}"), i as f64 * 210.0, 0.0, 200.0, 200.0));
    }
    for i in 0..4 {
        frames.push(app_frame(&format!("app-{i}"), i as f64 * 210.0, 300.0, 200.0, 200.0));
    }
    let chosen = run_live(&frames, ORIGIN, &[], None, &[], None);
    assert_eq!(chosen.len(), DESIGN_LIVE_LIMIT);
    assert!(chosen.iter().any(|id| id.starts_with("app-")));

    frames.push(app_frame("far", 5000.0, 5000.0, 200.0, 200.0));
    assert!(run_live(&frames, ORIGIN, &[], Some("far"), &[], None).contains("far"));
}

/// ts: 6a (n4): component card frames share the 6-live slot cap and promote when selected or entered
#[test]
fn component_card_frames_share_the_6_live_slot_cap_and_promote_when_selected_or_entered() {
    let eight: Vec<DesignFrame> = (0..8)
        .map(|i| {
            let mut card = DesignFrame::new(format!("c{i}"), DesignFrameKind::Component, format!("c{i}"), "page-1");
            card.x = (i % 4) as f64 * 220.0;
            card.y = (i / 4) as f64 * 200.0;
            card.w = 200.0;
            card.h = 176.0;
            card.app_root = Some(".".into());
            card.component_file = Some("src/Button.canvas.tsx".into());
            card.export_name = Some(format!("Cardc{i}"));
            card.viewport = Some(AppViewport { width: 400, height: 280 });
            card.scale = Some(0.5);
            card
        })
        .collect();
    let initial = run_live(&eight, ORIGIN, &[], None, &[], None);
    assert_eq!(initial.len(), DESIGN_LIVE_LIMIT);
    assert!(!initial.contains("c7"));

    let prev_refs: Vec<&str> = initial.iter().map(String::as_str).collect();
    let promoted = run_live(&eight, ORIGIN, &["c7"], None, &prev_refs, None);
    assert_eq!(promoted.len(), DESIGN_LIVE_LIMIT);
    assert!(promoted.contains("c7"));
}

/// ts: while hidden, no frame stays live — not even selected or entered frames
#[test]
fn while_hidden_no_frame_stays_live_not_even_selected_or_entered_frames() {
    let frames = vec![file_frame("a", 0.0, 0.0, 200.0, 200.0), file_frame("b", 300.0, 0.0, 200.0, 200.0)];
    assert_eq!(sorted(&run_live(&frames, ORIGIN, &["a"], Some("b"), &[], Some(false))), Vec::<String>::new());
}
