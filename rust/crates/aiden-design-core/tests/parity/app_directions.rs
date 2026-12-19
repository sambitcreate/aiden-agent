//! port-of: renderer/shared/design-canvas/app-directions.test.ts

use std::collections::HashSet;

use aiden_design_core::app_directions::{
    AdoptCanvasInput, adopt_canvas_change, adopt_locked_frames, direction_of, direction_path_of, set_directions,
};
use aiden_design_core::app_frame::AppViewport;
use aiden_design_core::comments::{AddCommentInput, DesignCommentPlace, add_comment};
use aiden_design_core::schema::{
    DESIGN_FIRST_PAGE_ID, DesignAuthor, DesignCanvas, DesignConnectorEnd, DesignFrame, DesignFrameKind, DesignPage,
    empty_design_canvas,
};

const PAGE: &str = DESIGN_FIRST_PAGE_ID;
const OTHER: &str = "page-2";

const ADOPT: AdoptCanvasInput<'static> =
    AdoptCanvasInput { original_id: "o", app_root: ".", direction_paths: &["/pricing-v2", "/pricing-v3"] };

fn app(id: &str, route: &str) -> DesignFrame {
    let mut f = DesignFrame::new(id, DesignFrameKind::App, route, PAGE);
    f.x = 0.0;
    f.y = 0.0;
    f.w = 320.0;
    f.h = 236.0;
    f.created_by = DesignAuthor::Aiden;
    f.app_root = Some(".".to_owned());
    f.route = Some(route.to_owned());
    f.viewport = Some(AppViewport { width: 1280, height: 800 });
    f.scale = Some(0.25);
    f
}

fn app_var(id: &str, route: &str, variant_of: &str) -> DesignFrame {
    let mut f = app(id, route);
    f.variant_of = Some(variant_of.to_owned());
    f
}

fn group(id: &str) -> DesignFrame {
    let mut f = DesignFrame::new(id, DesignFrameKind::Group, id, PAGE);
    f.x = -100.0;
    f.y = -100.0;
    f.w = 3000.0;
    f.h = 800.0;
    f.created_by = DesignAuthor::Person;
    f
}

fn arrow(id: &str, from: &str, to: &str, page_id: &str) -> DesignFrame {
    let mut f = DesignFrame::new(id, DesignFrameKind::Connector, "Arrow", page_id);
    f.w = 1.0;
    f.h = 1.0;
    f.created_by = DesignAuthor::Person;
    f.ends = Some([
        DesignConnectorEnd { x: 0.0, y: 0.0, frame_id: Some(from.to_owned()), side: None },
        DesignConnectorEnd { x: 0.0, y: 0.0, frame_id: Some(to.to_owned()), side: None },
    ]);
    f
}

fn canvas(frames: Vec<DesignFrame>) -> DesignCanvas {
    let mut c = empty_design_canvas();
    c.revision = 1;
    c.pages.push(DesignPage { id: OTHER.to_owned(), name: "Two".to_owned(), named_for: None });
    c.frames = frames;
    c
}

fn add_test_comment(doc: &DesignCanvas, id: &str, frame_id: &str, note: &str) -> DesignCanvas {
    let page_id = doc.frames.iter().find(|f| f.id == frame_id).unwrap().page_id.clone();
    add_comment(
        doc,
        AddCommentInput {
            id: id.to_owned(),
            place: DesignCommentPlace::OnFrame { frame_id: frame_id.to_owned(), x: 5.0, y: 5.0, anchor: None },
            note: note.to_owned(),
            created_at: "2026-11-29T00:00:00.000Z".to_owned(),
            page_id,
            chat_id: "chat-1".to_owned(),
            queued: false,
            marks: None,
        },
    )
    .unwrap()
}

fn ids(doc: &DesignCanvas) -> Vec<&str> {
    doc.frames.iter().map(|f| f.id.as_str()).collect()
}

fn frame_of<'a>(doc: &'a DesignCanvas, id: &str) -> Option<&'a DesignFrame> {
    doc.frames.iter().find(|f| f.id == id)
}

/// ts: a /pricing-v2 frame with variantOf naming /pricing on the same page is direction 2 of it
#[test]
fn pricing_v2_with_variant_of_on_same_page_is_direction_2() {
    let doc = canvas(vec![app("o", "/pricing"), app_var("d", "/pricing-v2", "o")]);
    let found = direction_of(&doc, "d").unwrap();
    assert_eq!(found.original.id, "o");
    assert_eq!(found.direction.id, "d");
    assert_eq!(found.n, 2);
    assert_eq!(found.base, "/pricing");
    assert_eq!(direction_of(&doc, "o"), None);
}

/// ts: a /pricing-v2 frame without variantOf, or whose variantOf is on another page, isn't a direction
#[test]
fn pricing_v2_without_variant_of_or_other_page_not_direction() {
    assert_eq!(direction_of(&canvas(vec![app("o", "/pricing"), app("d", "/pricing-v2")]), "d"), None);
    let mut o_other = app("o", "/pricing");
    o_other.page_id = OTHER.to_owned();
    assert_eq!(direction_of(&canvas(vec![o_other, app_var("d", "/pricing-v2", "o")]), "d"), None);
    assert_eq!(direction_of(&canvas(vec![app_var("d", "/pricing-v2", "gone")]), "d"), None);
    assert_eq!(direction_of(&canvas(vec![app("o", "/pricing")]), "missing"), None);
}

/// ts: an original whose own path is /pricing-v2 has no directions; /pricing-v3 under it isn't one
#[test]
fn original_with_v2_path_has_no_directions() {
    let doc =
        canvas(vec![app("o", "/pricing-v2"), app_var("d", "/pricing-v3", "o"), app_var("dd", "/pricing-v2-v2", "o")]);
    assert_eq!(direction_of(&doc, "d"), None);
    assert_eq!(direction_of(&doc, "dd"), None);
    assert!(set_directions(&doc, frame_of(&doc, "o").unwrap()).paths.is_empty());
}

/// ts: / with /index-v2 is direction 2 of /; /index-v10 and /pricing-v1 aren't directions
#[test]
fn root_with_index_v2_is_direction_2_and_out_of_range_rejected() {
    let doc = canvas(vec![
        app("home", "/"),
        app_var("i2", "/index-v2", "home"),
        app_var("i10", "/index-v10", "home"),
        app("p", "/pricing"),
        app_var("p1", "/pricing-v1", "p"),
    ]);
    let found = direction_of(&doc, "i2").unwrap();
    assert_eq!(found.n, 2);
    assert_eq!(found.original.id, "home");
    assert_eq!(direction_of(&doc, "i10"), None);
    assert_eq!(direction_of(&doc, "p1"), None);
    assert_eq!(direction_path_of("/", 3), "/index-v3");
    assert_eq!(direction_path_of("/pricing", 4), "/pricing-v4");
    assert_eq!(direction_path_of("/docs/intro", 2), "/docs/intro-v2");
}

/// ts: a /pricing-v2?plan=pro#top route is direction 2; the label v7 doesn't change n
#[test]
fn query_and_hash_ignored_and_label_does_not_change_n() {
    let mut d = app_var("d", "/pricing-v2?plan=pro#top", "o");
    d.label = Some("v7".to_owned());
    let doc = canvas(vec![app("o", "/pricing/"), d]);
    assert_eq!(direction_of(&doc, "d").map(|x| x.n), Some(2));
}

/// ts: a view of /pricing at phone width in the set is a view, not a direction
#[test]
fn phone_view_of_original_is_view_not_direction() {
    let mut phone = app_var("phone", "/pricing", "o");
    phone.viewport = Some(AppViewport { width: 390, height: 844 });
    let doc = canvas(vec![app("o", "/pricing"), phone, app_var("d", "/pricing-v2", "o")]);
    assert_eq!(direction_of(&doc, "phone"), None);
    let set = set_directions(&doc, frame_of(&doc, "o").unwrap());
    assert_eq!(set.views, vec!["phone"]);
    assert_eq!(set.frame_ids, vec!["d"]);
}

/// ts: setDirections lists v2 and v4 once each, sorted by n, with every frame of those routes for that app root on every page, and the original's views
#[test]
fn set_directions_lists_sorted_paths_all_matching_frames_and_views() {
    let mut v2_phone = app_var("v2-phone", "/pricing-v2", "o");
    v2_phone.viewport = Some(AppViewport { width: 390, height: 844 });
    let mut view = app_var("view", "/pricing", "o");
    view.viewport = Some(AppViewport { width: 768, height: 1024 });
    let mut v4_else = app("v4-elsewhere", "/pricing-v4");
    v4_else.page_id = OTHER.to_owned();

    let doc = canvas(vec![
        app("o", "/pricing"),
        app_var("v4", "/pricing-v4", "o"),
        app_var("v2", "/pricing-v2", "o"),
        v2_phone,
        view,
        app("v2-loose", "/pricing-v2"),
        v4_else,
        app("v3-loose", "/pricing-v3"),
    ]);
    let set = set_directions(&doc, frame_of(&doc, "o").unwrap());
    assert_eq!(set.paths, vec!["/pricing-v2", "/pricing-v4"]);
    let got_ids: HashSet<&str> = set.frame_ids.iter().map(String::as_str).collect();
    let expected_ids: HashSet<&str> = ["v4", "v2", "v2-phone", "v2-loose", "v4-elsewhere"].into_iter().collect();
    assert_eq!(got_ids, expected_ids);
    assert_eq!(set.views, vec!["view"]);
}

/// ts: another app root's /pricing-v2 on the same page isn't in the set
#[test]
fn another_app_roots_direction_not_in_set() {
    let mut admin_d = app_var("admin-d", "/pricing-v2", "o");
    admin_d.app_root = Some("apps/admin".to_owned());
    let mut admin_loose = app("admin-loose", "/pricing-v2");
    admin_loose.app_root = Some("apps/admin".to_owned());
    let doc = canvas(vec![app("o", "/pricing"), app_var("d", "/pricing-v2", "o"), admin_d, admin_loose]);
    assert_eq!(direction_of(&doc, "admin-d"), None);
    let set = set_directions(&doc, frame_of(&doc, "o").unwrap());
    assert_eq!(set.paths, vec!["/pricing-v2"]);
    assert_eq!(set.frame_ids, vec!["d"]);
}

/// ts: adoptCanvasChange takes off every /pricing-v2 and /pricing-v3 frame of that app root on every page, keeps the original and its views with their ids
#[test]
fn adopt_canvas_change_removes_directions_keeps_original_and_views() {
    let mut view = app_var("view", "/pricing", "o");
    view.x = 400.0;
    let mut v2 = app_var("v2", "/pricing-v2", "o");
    v2.x = 800.0;
    let mut v3 = app_var("v3", "/pricing-v3", "o");
    v3.x = 1200.0;
    let mut v2_other = app("v2-other", "/pricing-v2?x=1");
    v2_other.page_id = OTHER.to_owned();
    let mut admin_v2 = app("admin-v2", "/pricing-v2");
    admin_v2.app_root = Some("apps/admin".to_owned());

    let doc = canvas(vec![app("o", "/pricing"), view, v2, v3, v2_other, admin_v2, app("home", "/")]);
    let result = adopt_canvas_change(&doc, ADOPT);
    let removed: HashSet<&str> = result.removed.iter().map(String::as_str).collect();
    assert_eq!(removed, ["v2", "v3", "v2-other"].into_iter().collect());
    assert!(result.groups.is_empty());
    assert_eq!(ids(&result.doc), vec!["o", "view", "admin-v2", "home"]);
    for id in ["o", "view", "home"] {
        assert_eq!(frame_of(&result.doc, id), frame_of(&doc, id), "{id}");
    }
}

/// ts: adoptCanvasChange drops comments on the removed frames and connectors to them
#[test]
fn adopt_canvas_change_drops_comments_and_frees_connectors() {
    let mut v2 = app_var("v2", "/pricing-v2", "o");
    v2.x = 800.0;
    let mut doc = canvas(vec![app("o", "/pricing"), v2, arrow("a", "o", "v2", PAGE)]);
    doc = add_test_comment(&doc, "c-1", "v2", "on the direction");
    doc = add_test_comment(&doc, "c-2", "o", "on the original");
    let result = adopt_canvas_change(&doc, ADOPT);
    let comment_ids: Vec<&str> = result.doc.comments.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(comment_ids, vec!["c-2"]);
    let ends = frame_of(&result.doc, "a").unwrap().ends.as_ref().unwrap();
    assert_eq!(ends[0].frame_id.as_deref(), Some("o"));
    assert_eq!(ends[1].frame_id, None);
}

/// ts: adoptCanvasChange shrinks the set's person-made group to the original and a view; dissolves a group left with only the original, keeping its place
#[test]
fn adopt_canvas_change_shrinks_set_group_or_dissolves_singleton() {
    let mut set_grp = group("set");
    set_grp.w = 4000.0;
    let mut o = app("o", "/pricing");
    o.group_id = Some("set".to_owned());
    let mut view = app_var("view", "/pricing", "o");
    view.group_id = Some("set".to_owned());
    view.x = 400.0;
    let mut v2 = app_var("v2", "/pricing-v2", "o");
    v2.group_id = Some("set".to_owned());
    v2.x = 800.0;
    let mut v3 = app_var("v3", "/pricing-v3", "o");
    v3.group_id = Some("set".to_owned());
    v3.x = 1200.0;
    let doc = canvas(vec![set_grp, o, view, v2, v3]);

    let shrunk = adopt_canvas_change(&doc, ADOPT);
    let fitted = frame_of(&shrunk.doc, "set").unwrap();
    assert!(shrunk.groups.is_empty());
    assert_eq!(fitted.x, -32.0);
    assert_eq!(fitted.w, 400.0 + 320.0 + 64.0);

    let mut o_alone = app("o", "/pricing");
    o_alone.group_id = Some("set".to_owned());
    o_alone.x = 50.0;
    o_alone.y = 60.0;
    let mut v2_alone = app_var("v2", "/pricing-v2", "o");
    v2_alone.group_id = Some("set".to_owned());
    v2_alone.x = 800.0;
    let alone = canvas(vec![group("set"), o_alone, v2_alone]);

    let dissolved = adopt_canvas_change(&alone, ADOPT);
    assert_eq!(dissolved.groups, vec!["set"]);
    assert_eq!(dissolved.removed, vec!["v2"]);
    assert_eq!(frame_of(&dissolved.doc, "set"), None);
    let original = frame_of(&dissolved.doc, "o").unwrap();
    assert_eq!(original.group_id, None);
    assert_eq!((original.x, original.y), (50.0, 60.0));
}

/// ts: adoptCanvasChange leaves a person's group on another page that lost a member at its size, not dissolved, while it holds two
#[test]
fn adopt_canvas_change_leaves_other_page_person_group_size() {
    let mut v2 = app_var("v2", "/pricing-v2", "o");
    v2.x = 800.0;
    let mut there = group("there");
    there.page_id = OTHER.to_owned();
    there.x = 0.0;
    there.y = 0.0;
    there.w = 2500.0;
    there.h = 900.0;
    let mut there_v2 = app("there-v2", "/pricing-v2");
    there_v2.page_id = OTHER.to_owned();
    there_v2.group_id = Some("there".to_owned());
    there_v2.x = 1800.0;
    there_v2.y = 100.0;
    let mut there_a = app("there-a", "/a");
    there_a.page_id = OTHER.to_owned();
    there_a.group_id = Some("there".to_owned());
    there_a.x = 40.0;
    there_a.y = 100.0;
    let mut there_b = app("there-b", "/b");
    there_b.page_id = OTHER.to_owned();
    there_b.group_id = Some("there".to_owned());
    there_b.x = 400.0;
    there_b.y = 100.0;

    let doc = canvas(vec![app("o", "/pricing"), v2, there, there_v2, there_a, there_b]);
    let result = adopt_canvas_change(&doc, ADOPT);
    let removed: HashSet<&str> = result.removed.iter().map(String::as_str).collect();
    assert_eq!(removed, ["v2", "there-v2"].into_iter().collect());
    assert!(result.groups.is_empty());
    let kept = frame_of(&result.doc, "there").unwrap();
    assert_eq!((kept.x, kept.y, kept.w, kept.h), (0.0, 0.0, 2500.0, 900.0));
    assert_eq!(frame_of(&result.doc, "there-a").unwrap().group_id.as_deref(), Some("there"));
}

/// ts: adoptCanvasChange dissolves a group left empty, and drops comments and connectors on the dissolved group
#[test]
fn adopt_canvas_change_dissolves_empty_group_and_cleans_comments_and_connectors() {
    let mut only = group("only");
    only.page_id = OTHER.to_owned();
    let mut v2 = app("v2", "/pricing-v2");
    v2.page_id = OTHER.to_owned();
    v2.group_id = Some("only".to_owned());
    v2.x = 100.0;
    v2.y = 100.0;
    let mut target = app("note-target", "/elsewhere");
    target.page_id = OTHER.to_owned();
    target.x = 5000.0;
    target.y = 5000.0;

    let mut doc = canvas(vec![app("o", "/pricing"), only, v2, target, arrow("a", "only", "note-target", OTHER)]);
    doc = add_test_comment(&doc, "c-1", "only", "on the group");
    let result = adopt_canvas_change(&doc, ADOPT);
    assert_eq!(result.removed, vec!["v2"]);
    assert_eq!(result.groups, vec!["only"]);
    assert_eq!(frame_of(&result.doc, "only"), None);
    assert!(result.doc.comments.is_empty());
    let ends = frame_of(&result.doc, "a").unwrap().ends.as_ref().unwrap();
    assert_eq!(ends[0].frame_id, None);
    assert_eq!(ends[1].frame_id.as_deref(), Some("note-target"));
}

/// ts: adoptCanvasChange never dissolves or refits an artboard holding a direction frame
#[test]
fn adopt_canvas_change_never_dissolves_or_refits_artboard() {
    let mut board = DesignFrame::new("board", DesignFrameKind::Frame, "Board", PAGE);
    board.x = -50.0;
    board.y = -50.0;
    board.w = 5000.0;
    board.h = 2000.0;
    board.created_by = DesignAuthor::Person;
    let mut o = app("o", "/pricing");
    o.group_id = Some("board".to_owned());
    let mut v2 = app_var("v2", "/pricing-v2", "o");
    v2.group_id = Some("board".to_owned());
    v2.x = 800.0;

    let doc = canvas(vec![board.clone(), o, v2]);
    let result = adopt_canvas_change(&doc, ADOPT);
    assert!(result.groups.is_empty());
    assert_eq!(frame_of(&result.doc, "board"), Some(&board));
    assert_eq!(frame_of(&result.doc, "o").unwrap().group_id.as_deref(), Some("board"));
}

/// ts: adoptLockedFrames names a locked direction frame on another page, a locked original, and a locked group that would be refitted
#[test]
fn adopt_locked_frames_reports_locked_direction_original_and_group() {
    let mut o = app("o", "/pricing");
    o.group_id = Some("set".to_owned());
    let mut view = app_var("view", "/pricing", "o");
    view.group_id = Some("set".to_owned());
    view.x = 400.0;
    let mut v2 = app_var("v2", "/pricing-v2", "o");
    v2.group_id = Some("set".to_owned());
    v2.x = 800.0;
    let mut v2_other = app("v2-other", "/pricing-v2");
    v2_other.page_id = OTHER.to_owned();
    let open = canvas(vec![group("set"), o, view, v2, v2_other]);

    assert!(adopt_locked_frames(&open, ADOPT).is_empty());
    let lock = |doc: &DesignCanvas, id: &str| {
        let mut copy = doc.clone();
        for f in &mut copy.frames {
            if f.id == id {
                f.locked = Some(true);
            }
        }
        copy
    };
    assert_eq!(adopt_locked_frames(&lock(&open, "v2-other"), ADOPT), vec!["v2-other"]);
    assert_eq!(adopt_locked_frames(&lock(&open, "o"), ADOPT), vec!["o"]);
    assert_eq!(adopt_locked_frames(&lock(&open, "set"), ADOPT), vec!["set"]);
    assert!(adopt_locked_frames(&lock(&open, "view"), ADOPT).is_empty());

    let locked_set_doc = lock(&open, "set");
    let kept = adopt_canvas_change(&locked_set_doc, ADOPT);
    assert_eq!(frame_of(&kept.doc, "set"), frame_of(&locked_set_doc, "set"));
}
