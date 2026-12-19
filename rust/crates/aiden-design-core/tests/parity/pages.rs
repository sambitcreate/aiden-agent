//! port-of: renderer/shared/design-canvas/pages.test.ts

use std::collections::{HashMap, HashSet};

use aiden_design_core::inspect_values::DesignGaps;
use aiden_design_core::measures::{DesignMeasure, DesignMeasureEnd, DesignMeasureRelation, DesignMeasureState};
use aiden_design_core::pages::{
    MoveFramesResult, add_page, append_canvas_pages, can_add_page, delete_page, duplicate_page, move_frames_to_page,
    move_page, next_page_name, rename_page,
};
use aiden_design_core::schema::{
    DesignAnchorState, DesignCanvas, DesignCanvasLimits, DesignCanvasParseResult, DesignComment, DesignCommentAnchor,
    DesignCommentState, DesignConnectorEnd, DesignFrame, DesignFrameKind, DesignPage, DesignRect, DesignShapeKind,
    empty_design_canvas, parse_design_canvas,
};
use indexmap::IndexMap;

fn note_frame(id: &str, page_id: &str) -> DesignFrame {
    let mut f = DesignFrame::new(id, DesignFrameKind::Note, id, page_id);
    f.x = 10.0;
    f.y = 20.0;
    f.w = 200.0;
    f.h = 120.0;
    f.text = Some(id.into());
    f
}

fn two_pages() -> DesignCanvas {
    add_page(&empty_design_canvas(), "p2", None, None)
}

fn names(doc: &DesignCanvas) -> Vec<&str> {
    doc.pages.iter().map(|p| p.name.as_str()).collect()
}

fn open_comment(id: &str, page_id: &str, frame_id: Option<&str>) -> DesignComment {
    DesignComment {
        id: id.into(),
        page_id: page_id.into(),
        frame_id: frame_id.map(str::to_owned),
        x: 0.0,
        y: 0.0,
        anchor: None,
        marks: None,
        note: String::new(),
        state: DesignCommentState::Open,
        anchor_state: DesignAnchorState::Anchored,
        created_at: "t".into(),
        queued: None,
        sent_at: None,
        resolved_at: None,
        reply: None,
        chat_id: None,
    }
}

fn styles_frame(id: &str, page_id: &str) -> DesignFrame {
    let mut f = DesignFrame::new(id, DesignFrameKind::Styles, "Web", page_id);
    f.app_root = Some("apps/web".into());
    f.w = 960.0;
    f.h = 720.0;
    f
}

/// ts: a new page goes at the end and takes the next free name
#[test]
fn a_new_page_goes_at_the_end_and_takes_the_next_free_name() {
    let mut doc = add_page(&empty_design_canvas(), "p2", None, None);
    assert_eq!(names(&doc), vec!["Page 1", "Page 2"]);
    assert_eq!(doc.pages[1], DesignPage { id: "p2".into(), name: "Page 2".into(), named_for: None });
    doc = add_page(&doc, "p3", Some("Later"), Some("missing"));
    assert_eq!(names(&doc), vec!["Page 1", "Page 2", "Later"]);
    doc = rename_page(&doc, "p2", "page 4");
    assert_eq!(next_page_name(&doc), "Page 5");
    assert_eq!(add_page(&doc, "p2", None, None), doc);
}

/// ts: addPage inserts after the given page and leaves chatPages alone
#[test]
fn add_page_inserts_after_the_given_page_and_leaves_chat_pages_alone() {
    let mut base = two_pages();
    base.chat_pages.insert("chat-1".into(), "p2".into());
    base.chat_pages.insert("chat-2".into(), "page-1".into());
    let doc = add_page(&base, "p3", Some("  Pricing   options "), Some("page-1"));
    assert_eq!(names(&doc), vec!["Page 1", "Pricing options", "Page 2"]);
    assert_eq!(doc.chat_pages, base.chat_pages);
}

/// ts: pages stop at the limit
#[test]
fn pages_stop_at_the_limit() {
    let mut doc = empty_design_canvas();
    for index in 2..=DesignCanvasLimits::PAGES {
        doc = add_page(&doc, &format!("p{index}"), None, None);
    }
    assert_eq!(doc.pages.len(), DesignCanvasLimits::PAGES);
    assert!(!can_add_page(&doc));
    assert_eq!(add_page(&doc, "one-more", None, None), doc);
    assert_eq!(duplicate_page(&doc, "page-1", "copy", || "x".into()), doc);
}

/// ts: renaming refuses an empty name and cuts a long one
#[test]
fn renaming_refuses_an_empty_name_and_cuts_a_long_one() {
    let doc = two_pages();
    assert_eq!(rename_page(&doc, "p2", "   "), doc);
    assert_eq!(rename_page(&doc, "nope", "Name"), doc);
    let long = rename_page(&doc, "p2", &"x".repeat(200));
    assert_eq!(long.pages[1].name.len(), DesignCanvasLimits::PAGE_NAME_CHARS);
}

/// ts: duplicating copies the page's frames with new ids and keeps groups together
#[test]
fn duplicating_copies_frames_with_new_ids_and_keeps_groups_together() {
    let mut doc = two_pages();
    let mut g = note_frame("g", "page-1");
    g.kind = DesignFrameKind::Group;
    let mut n = note_frame("n", "page-1");
    n.group_id = Some("g".into());
    doc.frames = vec![g, n, note_frame("other", "p2")];
    let mut next = 0usize;
    let copy = duplicate_page(&doc, "page-1", "copy", || {
        let id = format!("new-{next}");
        next += 1;
        id
    });
    assert_eq!(names(&copy), vec!["Page 1", "Page 1 copy", "Page 2"]);
    assert_eq!(copy.pages[1], DesignPage { id: "copy".into(), name: "Page 1 copy".into(), named_for: None });
    let copied: Vec<&DesignFrame> = copy.frames.iter().filter(|f| f.page_id == "copy").collect();
    assert_eq!(copied.len(), 2);
    let group = copied.iter().find(|f| f.kind == DesignFrameKind::Group).unwrap();
    let member = copied.iter().find(|f| f.kind == DesignFrameKind::Note).unwrap();
    assert_ne!(group.id, "g");
    assert_eq!(member.group_id.as_deref(), Some(group.id.as_str()));
    assert_eq!((member.x, member.y, member.text.as_deref()), (10.0, 20.0, Some("n")));
    assert_eq!(copy.frames.iter().filter(|f| f.page_id == "page-1").count(), 2);
}

/// ts: a duplicate that would pass the frame limit changes nothing
#[test]
fn a_duplicate_that_would_pass_the_frame_limit_changes_nothing() {
    let mut doc = empty_design_canvas();
    doc.frames = (0..=(DesignCanvasLimits::FRAMES / 2)).map(|i| note_frame(&format!("f{i}"), "page-1")).collect();
    let mut n = 0usize;
    assert_eq!(
        duplicate_page(&doc, "page-1", "copy", || {
            n += 1;
            format!("id-{n}")
        }),
        doc
    );
}

/// ts: deleting a page removes its frames and comments
#[test]
fn deleting_a_page_removes_its_frames_and_comments() {
    let mut doc = add_page(&two_pages(), "p3", None, None);
    doc.frames = vec![note_frame("a", "page-1"), note_frame("b", "p3")];
    doc.comments = vec![open_comment("c", "p3", Some("b"))];
    let after = delete_page(&doc, "p3");
    assert_eq!(after.pages.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), vec!["page-1", "p2"]);
    assert_eq!(after.frames.iter().map(|f| f.id.as_str()).collect::<Vec<_>>(), vec!["a"]);
    assert!(after.comments.is_empty());
    let single = empty_design_canvas();
    assert_eq!(delete_page(&single, "page-1"), single);
}

/// ts: deletePage moves the deleted page's chats to the first page left
#[test]
fn delete_page_moves_deleted_pages_chats_to_first_page_left() {
    let mut doc = add_page(&two_pages(), "p3", None, None);
    doc.chat_pages = IndexMap::from([
        ("chat-1".into(), "p3".into()),
        ("chat-2".into(), "p2".into()),
        ("chat-3".into(), "p3".into()),
    ]);
    assert_eq!(
        delete_page(&doc, "p3").chat_pages,
        IndexMap::<String, String>::from([
            ("chat-1".into(), "page-1".into()),
            ("chat-2".into(), "p2".into()),
            ("chat-3".into(), "page-1".into()),
        ])
    );
    let mut first = doc;
    first.chat_pages = IndexMap::from([("chat-1".into(), "page-1".into()), ("chat-2".into(), "p3".into())]);
    assert_eq!(
        delete_page(&first, "page-1").chat_pages,
        IndexMap::<String, String>::from([("chat-1".into(), "p2".into()), ("chat-2".into(), "p3".into())])
    );
}

/// ts: renaming a page stops it following its chat
#[test]
fn renaming_a_page_stops_it_following_its_chat() {
    let mut doc = empty_design_canvas();
    doc.pages = vec![DesignPage { id: "page-1".into(), name: "Landing".into(), named_for: Some("chat-1".into()) }];
    assert_eq!(rename_page(&doc, "page-1", "Landing"), doc);
    assert_eq!(
        rename_page(&doc, "page-1", "Mine").pages,
        vec![DesignPage { id: "page-1".into(), name: "Mine".into(), named_for: None }]
    );
}

/// ts: duplicating a page copies neither namedFor nor claims
#[test]
fn duplicating_a_page_copies_neither_named_for_nor_claims() {
    let mut doc = empty_design_canvas();
    doc.pages = vec![DesignPage { id: "page-1".into(), name: "Landing".into(), named_for: Some("chat-1".into()) }];
    doc.chat_pages.insert("chat-1".into(), "page-1".into());
    let copied = duplicate_page(&doc, "page-1", "copy", || "x".into());
    assert_eq!(copied.pages[1], DesignPage { id: "copy".into(), name: "Landing copy".into(), named_for: None });
    assert_eq!(copied.chat_pages, IndexMap::<String, String>::from([("chat-1".into(), "page-1".into())]));
}

/// ts: pages move one place at a time and stop at the ends
#[test]
fn pages_move_one_place_at_a_time_and_stop_at_the_ends() {
    let doc = add_page(&two_pages(), "p3", None, Some("page-1"));
    assert_eq!(doc.pages.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), vec!["page-1", "p3", "p2"]);
    assert_eq!(
        move_page(&doc, "p2", -1).pages.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
        vec!["page-1", "p2", "p3"]
    );
    assert_eq!(
        move_page(&doc, "page-1", 1).pages.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
        vec!["p3", "page-1", "p2"]
    );
    assert_eq!(move_page(&doc, "page-1", -1), doc);
    assert_eq!(move_page(&doc, "p2", 1), doc);
}

/// ts: moving frames to another page brings a group's members and comments, and a lone member leaves its group
#[test]
fn moving_frames_to_another_page_brings_group_members_and_comments() {
    let mut doc = two_pages();
    let mut g = note_frame("g", "page-1");
    g.kind = DesignFrameKind::Group;
    let mut m = note_frame("m", "page-1");
    m.group_id = Some("g".into());
    let mut solo = note_frame("solo", "page-1");
    solo.group_id = Some("g".into());
    doc.frames = vec![g, m, solo];
    doc.comments = vec![open_comment("c", "page-1", Some("m"))];

    let moved = move_frames_to_page(&doc, &["g"], "p2").doc;
    let summary: Vec<(&str, &str, Option<&str>)> =
        moved.frames.iter().map(|f| (f.id.as_str(), f.page_id.as_str(), f.group_id.as_deref())).collect();
    assert_eq!(summary, vec![("g", "p2", None), ("m", "p2", Some("g")), ("solo", "p2", Some("g"))]);
    assert_eq!(moved.comments[0].page_id, "p2");

    let lone = move_frames_to_page(&doc, &["m"], "p2").doc;
    assert_eq!(lone.frames[1].page_id, "p2");
    assert_eq!((lone.frames[1].x, lone.frames[1].y), (10.0, 20.0));
    assert_eq!(lone.frames[2].page_id, "page-1");
    assert_eq!(lone.frames[1].group_id, None);
    assert_eq!(move_frames_to_page(&doc, &["m"], "nowhere"), MoveFramesResult { doc, kept: vec![] });
}

/// ts: a copied page's arrows join the copies of their boxes
#[test]
fn a_copied_pages_arrows_join_the_copies_of_their_boxes() {
    let mut a = DesignFrame::new("a", DesignFrameKind::Shape, "A", "page-1");
    a.shape = Some(DesignShapeKind::Rect);
    a.w = 100.0;
    a.h = 60.0;
    let mut ab = DesignFrame::new("ab", DesignFrameKind::Connector, "Arrow", "page-1");
    ab.w = 1.0;
    ab.h = 1.0;
    ab.ends = Some([
        DesignConnectorEnd { x: 100.0, y: 30.0, frame_id: Some("a".into()), side: None },
        DesignConnectorEnd { x: 400.0, y: 30.0, frame_id: None, side: None },
    ]);
    let mut doc = empty_design_canvas();
    doc.frames = vec![a, ab];
    let mut next = 0usize;
    let copy = duplicate_page(&doc, "page-1", "page-2", || {
        next += 1;
        format!("copy-{next}")
    });
    let arrow = copy.frames.iter().find(|f| f.page_id == "page-2" && f.kind == DesignFrameKind::Connector).unwrap();
    assert_eq!(
        arrow.ends,
        Some([
            DesignConnectorEnd { x: 100.0, y: 30.0, frame_id: Some("copy-1".into()), side: None },
            DesignConnectorEnd { x: 400.0, y: 30.0, frame_id: None, side: None },
        ])
    );
}

/// ts: appendCanvasPages: pages with frames merge after the target's, ids kept, with groups, arrows and comments still joined
#[test]
fn append_canvas_pages_merges_pages_keeping_ids_groups_arrows_comments() {
    let mut target = empty_design_canvas();
    target.revision = 9;
    target.frames = vec![note_frame("a", "page-1")];
    target.chat_pages.insert("chat-t".into(), "page-1".into());

    let mut g = note_frame("g", "p3");
    g.kind = DesignFrameKind::Group;
    let mut inside = note_frame("in", "p3");
    inside.group_id = Some("g".into());
    let mut arrow = note_frame("arrow", "p3");
    arrow.kind = DesignFrameKind::Connector;
    arrow.w = 1.0;
    arrow.h = 1.0;
    arrow.ends = Some([
        DesignConnectorEnd { x: 0.0, y: 0.0, frame_id: Some("in".into()), side: None },
        DesignConnectorEnd { x: 50.0, y: 50.0, frame_id: None, side: None },
    ]);
    let mut c1 = open_comment("c1", "p3", Some("in"));
    c1.x = 1.0;
    c1.y = 2.0;
    c1.note = "Tighter".into();
    c1.chat_id = Some("chat-s".into());
    c1.queued = Some(true);
    let mut c2 = open_comment("c2", "page-1", Some("a"));
    c2.note = "On a".into();
    c2.chat_id = Some("chat-s".into());

    let mut source = empty_design_canvas();
    source.pages = vec![
        DesignPage { id: "page-1".into(), name: "Page 1".into(), named_for: None },
        DesignPage { id: "empty".into(), name: "Nothing".into(), named_for: None },
        DesignPage { id: "p3".into(), name: "Ideas".into(), named_for: None },
    ];
    source.chat_pages.insert("chat-s".into(), "p3".into());
    source.frames = vec![note_frame("a", "page-1"), g, inside, arrow];
    source.comments = vec![c1, c2];

    let mut next = 0usize;
    let merged = append_canvas_pages(&target, &source, "Sketches", &HashMap::new(), || {
        next += 1;
        format!("n{next}")
    })
    .unwrap();
    let doc = merged.doc;
    assert_eq!(doc.revision, 9);
    assert_eq!(doc.chat_pages, IndexMap::<String, String>::from([("chat-t".into(), "page-1".into())]));
    assert_eq!(names(&doc), vec!["Page 1", "Sketches · Page 1", "Sketches · Ideas"]);
    assert_eq!(merged.page_ids, vec!["n1", "p3"]);
    let unique_ids: HashSet<&str> = doc.frames.iter().map(|f| f.id.as_str()).collect();
    assert_eq!(unique_ids.len(), doc.frames.len());
    let mut keys: Vec<&str> = doc.frames.iter().map(|f| f.id.as_str()).collect();
    keys.sort();
    assert_eq!(keys, vec!["a", "arrow", "g", "in", "n2"]);
    assert_eq!(doc.frames.iter().find(|f| f.id == "n2").unwrap().page_id, "n1");
    assert_eq!(doc.frames.iter().find(|f| f.id == "in").unwrap().group_id.as_deref(), Some("g"));
    let arrow_ends = doc.frames.iter().find(|f| f.id == "arrow").unwrap().ends.as_ref().unwrap();
    assert_eq!([arrow_ends[0].frame_id.as_deref(), arrow_ends[1].frame_id.as_deref()], [Some("in"), None]);
    let rc1 = doc.comments.iter().find(|c| c.id == "c1").unwrap();
    assert_eq!(rc1.frame_id.as_deref(), Some("in"));
    assert_eq!(rc1.page_id, "p3");
    assert_eq!(rc1.chat_id.as_deref(), Some("chat-s"));
    let rc2 = doc.comments.iter().find(|c| c.id == "c2").unwrap();
    assert_eq!(rc2.frame_id.as_deref(), Some("n2"));

    let raw = aiden_json::to_value(&doc).unwrap();
    let DesignCanvasParseResult::Ok { dropped, .. } = parse_design_canvas(&raw) else {
        panic!("expected ok");
    };
    assert_eq!(dropped, 0);
}

/// ts: appendCanvasPages: page and image paths follow the copied files, and a frame whose file stayed behind is dropped
#[test]
fn append_canvas_pages_remaps_paths_and_drops_unmapped_files() {
    let mut home = note_frame("home", "page-1");
    home.kind = DesignFrameKind::File;
    home.path = Some("design/home.html".into());
    home.text = None;
    let mut logo = note_frame("logo", "page-1");
    logo.kind = DesignFrameKind::Image;
    logo.path = Some("logo.png".into());
    logo.text = None;
    let mut left = note_frame("left", "page-1");
    left.kind = DesignFrameKind::File;
    left.path = Some("design/old.html".into());
    left.text = None;
    let mut c = open_comment("c", "page-1", Some("left"));
    c.chat_id = Some("chat-s".into());

    let mut source = empty_design_canvas();
    source.frames = vec![home, logo, left.clone(), note_frame("idea", "page-1")];
    source.comments = vec![c];

    let path_map = HashMap::from([
        ("design/home.html".to_owned(), "aiden-scratch/design/home.html".to_owned()),
        ("logo.png".to_owned(), "aiden-scratch/logo.png".to_owned()),
    ]);
    let merged = append_canvas_pages(&empty_design_canvas(), &source, "Chat", &path_map, || "fresh".into()).unwrap();
    let paths: Vec<(&str, Option<&str>)> =
        merged.doc.frames.iter().map(|f| (f.id.as_str(), f.path.as_deref())).collect();
    assert_eq!(
        paths,
        vec![
            ("home", Some("aiden-scratch/design/home.html")),
            ("logo", Some("aiden-scratch/logo.png")),
            ("idea", None)
        ]
    );
    assert!(merged.doc.comments.is_empty());

    let mut only_files = source;
    only_files.frames = vec![left];
    only_files.comments.clear();
    let none = append_canvas_pages(&empty_design_canvas(), &only_files, "Chat", &path_map, || "x".into()).unwrap();
    assert!(none.page_ids.is_empty());
}

/// ts: appendCanvasPages: a carried comment's source stamp follows its copied file, and one whose file stayed behind is dropped
#[test]
fn append_canvas_pages_remaps_comment_source_stamps() {
    let make_anchor = |sp: &str| DesignCommentAnchor {
        comment_id: "old".into(),
        selector: "h1".into(),
        text: "Hi".into(),
        tag: "h1".into(),
        source_path: Some(sp.into()),
        rect: None,
        point: None,
        html: None,
    };
    let mut home = note_frame("home", "page-1");
    home.kind = DesignFrameKind::File;
    home.path = Some("design/index.html".into());
    home.text = None;

    let mut c1 = open_comment("c1", "page-1", Some("home"));
    c1.note = "Bigger".into();
    c1.chat_id = Some("chat-s".into());
    c1.anchor = Some(make_anchor("design/index.html:12"));
    let mut c2 = open_comment("c2", "page-1", Some("home"));
    c2.note = "Partial".into();
    c2.chat_id = Some("chat-s".into());
    c2.anchor = Some(make_anchor("design/part.html"));

    let mut source = empty_design_canvas();
    source.frames = vec![home];
    source.comments = vec![c1, c2];

    let mut target = empty_design_canvas();
    let mut tc = open_comment("c1", "page-1", None);
    tc.note = "Mine".into();
    tc.chat_id = Some("chat-t".into());
    target.comments = vec![tc];

    let path_map = HashMap::from([("design/index.html".to_owned(), "aiden-scratch/design/index.html".to_owned())]);
    let merged = append_canvas_pages(&target, &source, "Chat", &path_map, || "fresh".into()).unwrap();
    let carried: Vec<&DesignComment> =
        merged.doc.comments.iter().filter(|c| c.chat_id.as_deref() == Some("chat-s")).collect();
    let first = carried.iter().find(|c| c.note == "Bigger").unwrap();
    assert_eq!(first.id, "fresh");
    assert_eq!(first.anchor.as_ref().unwrap().comment_id, "fresh");
    assert_eq!(first.anchor.as_ref().unwrap().source_path.as_deref(), Some("aiden-scratch/design/index.html:12"));
    let second = carried.iter().find(|c| c.note == "Partial").unwrap();
    assert_eq!(second.anchor.as_ref().unwrap().source_path, None);
    assert_eq!(second.anchor.as_ref().unwrap().selector, "h1");
}

/// ts: appendCanvasPages: one past any limit is refused whole
#[test]
fn append_canvas_pages_refuses_when_any_limit_exceeded() {
    let mut source = empty_design_canvas();
    source.frames = vec![note_frame("s", "page-1")];
    let mut next = 0usize;
    let mut id_gen = || {
        next += 1;
        format!("n{next}")
    };

    let mut full_pages = empty_design_canvas();
    full_pages.pages = (0..DesignCanvasLimits::PAGES)
        .map(|i| DesignPage { id: format!("p{i}"), name: format!("P{i}"), named_for: None })
        .collect();
    assert_eq!(append_canvas_pages(&full_pages, &source, "Chat", &HashMap::new(), &mut id_gen), None);

    let mut full_frames = empty_design_canvas();
    full_frames.pages =
        (0..10).map(|i| DesignPage { id: format!("p{i}"), name: format!("P{i}"), named_for: None }).collect();
    full_frames.frames =
        (0..DesignCanvasLimits::FRAMES).map(|i| note_frame(&format!("f{i}"), &format!("p{}", i % 10))).collect();
    assert_eq!(append_canvas_pages(&full_frames, &source, "Chat", &HashMap::new(), &mut id_gen), None);

    let mut full_comments = empty_design_canvas();
    full_comments.comments =
        (0..DesignCanvasLimits::COMMENTS).map(|i| open_comment(&format!("c{i}"), "page-1", None)).collect();
    let mut with_comment = source;
    with_comment.comments = vec![open_comment("one", "page-1", None)];
    assert_eq!(append_canvas_pages(&full_comments, &with_comment, "Chat", &HashMap::new(), &mut id_gen), None);
}

/// ts: 4c: duplicating a page copies its frames' measures
#[test]
fn duplicating_a_page_copies_its_frames_measures() {
    let mut doc = two_pages();
    let measure = DesignMeasure {
        id: "m1".into(),
        from: DesignMeasureEnd {
            selector: "h1".into(),
            tag: "h1".into(),
            text: "".into(),
            rect: DesignRect { x: 0.0, y: 0.0, w: 10.0, h: 10.0 },
        },
        to: DesignMeasureEnd {
            selector: "main".into(),
            tag: "main".into(),
            text: "".into(),
            rect: DesignRect { x: 0.0, y: 0.0, w: 100.0, h: 100.0 },
        },
        relation: DesignMeasureRelation::Inside,
        gaps: DesignGaps::Inside { top: 0, right: 90, bottom: 90, left: 0 },
        state: DesignMeasureState::Ok,
        created_at: "2026-11-29T00:00:00.000Z".into(),
    };
    let mut page = note_frame("f", "page-1");
    page.kind = DesignFrameKind::File;
    page.path = Some("design/home.html".into());
    page.text = None;
    page.measures = Some(vec![measure.clone()]);
    doc.frames = vec![page];
    let copy = duplicate_page(&doc, "page-1", "copy", || "new-f".into());
    assert_eq!(copy.frames.iter().find(|f| f.id == "new-f").unwrap().measures, Some(vec![measure]));
}

/// ts: 5b: duplicating a page copies its styles frame
#[test]
fn duplicating_a_page_copies_its_styles_frame() {
    let mut doc = empty_design_canvas();
    doc.frames = vec![styles_frame("s", "page-1"), note_frame("n", "page-1")];
    let mut next = 0usize;
    let copied = duplicate_page(&doc, "page-1", "p2", || {
        next += 1;
        format!("copy-{next}")
    });
    let on_copy: Vec<(DesignFrameKind, Option<&str>)> =
        copied.frames.iter().filter(|f| f.page_id == "p2").map(|f| (f.kind, f.app_root.as_deref())).collect();
    assert_eq!(on_copy, vec![(DesignFrameKind::Styles, Some("apps/web")), (DesignFrameKind::Note, None)]);
    let raw = aiden_json::to_value(&copied).unwrap();
    let DesignCanvasParseResult::Ok { dropped, .. } = parse_design_canvas(&raw) else {
        panic!("expected ok");
    };
    assert_eq!(dropped, 0);
}

/// ts: 5b: moving a styles frame to a page that has one for its app root keeps it where it was and lists it in kept
#[test]
fn moving_a_styles_frame_to_a_page_that_has_one_keeps_it() {
    let mut doc = two_pages();
    doc.frames = vec![styles_frame("here", "page-1"), styles_frame("there", "p2")];
    let moved = move_frames_to_page(&doc, &["here"], "p2");
    assert_eq!(moved.kept, vec!["here"]);
    assert_eq!(moved.doc, doc);
}

/// ts: 5b: moving it to a page without one moves it
#[test]
fn moving_a_styles_frame_to_a_page_without_one_moves_it() {
    let mut doc = two_pages();
    let mut admin = styles_frame("admin", "p2");
    admin.app_root = Some("apps/admin".into());
    doc.frames = vec![styles_frame("here", "page-1"), admin];
    let moved = move_frames_to_page(&doc, &["here"], "p2");
    assert!(moved.kept.is_empty());
    assert_eq!(moved.doc.frames.iter().find(|f| f.id == "here").unwrap().page_id, "p2");
}

/// ts: 5b: moving a group holding a styles frame onto a page with one for its app root moves the group, keeps the styles frame on its page without a groupId, and leaves its comments with it
#[test]
fn moving_group_with_conflicting_styles_frame_moves_group_and_keeps_styles_unparented() {
    let mut doc = two_pages();
    let mut g = note_frame("g", "page-1");
    g.kind = DesignFrameKind::Group;
    let mut s = styles_frame("s", "page-1");
    s.group_id = Some("g".into());
    let mut m = note_frame("m", "page-1");
    m.group_id = Some("g".into());
    doc.frames = vec![g, s, m, styles_frame("there", "p2")];
    doc.comments = vec![open_comment("on-styles", "page-1", Some("s")), open_comment("on-note", "page-1", Some("m"))];

    let moved = move_frames_to_page(&doc, &["g"], "p2");
    assert_eq!(moved.kept, vec!["s"]);
    let at = |id: &str| moved.doc.frames.iter().find(|f| f.id == id).unwrap();
    assert_eq!(
        (at("g").page_id.as_str(), at("m").page_id.as_str(), at("m").group_id.as_deref()),
        ("p2", "p2", Some("g"))
    );
    assert_eq!((at("s").page_id.as_str(), at("s").group_id.as_deref()), ("page-1", None));
    assert_eq!(
        moved.doc.comments.iter().map(|c| (c.id.as_str(), c.page_id.as_str())).collect::<Vec<_>>(),
        vec![("on-styles", "page-1"), ("on-note", "p2")]
    );
}

/// ts: 5b: moving two styles frames for one app root from two pages onto an empty page moves the first and keeps the second
#[test]
fn moving_two_styles_frames_for_same_root_moves_first_and_keeps_second() {
    let mut doc = add_page(&two_pages(), "p3", None, None);
    doc.frames = vec![styles_frame("one", "page-1"), styles_frame("two", "p2")];
    let moved = move_frames_to_page(&doc, &["one", "two"], "p3");
    assert_eq!(moved.kept, vec!["two"]);
    assert_eq!(
        moved.doc.frames.iter().map(|f| (f.id.as_str(), f.page_id.as_str())).collect::<Vec<_>>(),
        vec![("one", "p3"), ("two", "p2")]
    );
}
