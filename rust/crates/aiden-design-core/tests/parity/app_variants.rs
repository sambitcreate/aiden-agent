//! port-of: renderer/shared/design-canvas/app-variants.test.ts

use aiden_design_core::app_frame::AppViewport;
use aiden_design_core::app_variants::{
    AppVariantInput, AppVariantRefusal, AppVariantStyle, JoinAppVariantRefusal, join_app_variant, place_app_variant,
    variant_root_of,
};
use aiden_design_core::inspect_values::DesignGaps;
use aiden_design_core::measures::{DesignMeasure, DesignMeasureEnd, DesignMeasureRelation, DesignMeasureState};
use aiden_design_core::placement::DESIGN_FRAME_GAP;
use aiden_design_core::schema::{
    DESIGN_FIRST_PAGE_ID, DesignAuthor, DesignCanvas, DesignCanvasLimits, DesignFrame, DesignFrameKind, DesignRect,
    empty_design_canvas,
};

const PAGE: &str = DESIGN_FIRST_PAGE_ID;

fn app_frame(id: &str) -> DesignFrame {
    let mut f = DesignFrame::new(id, DesignFrameKind::App, "/pricing", PAGE);
    f.x = 100.0;
    f.y = 200.0;
    f.w = 320.0;
    f.h = 236.0;
    f.created_by = DesignAuthor::Aiden;
    f.app_root = Some(".".to_owned());
    f.route = Some("/pricing".to_owned());
    f.viewport = Some(AppViewport { width: 1280, height: 800 });
    f.scale = Some(0.25);
    f
}

fn canvas(frames: Vec<DesignFrame>) -> DesignCanvas {
    let mut c = empty_design_canvas();
    c.revision = 1;
    c.frames = frames;
    c
}

fn input(id: &str) -> AppVariantInput {
    AppVariantInput {
        id: id.to_owned(),
        group_id: format!("group-of-{id}"),
        title: "iPhone".to_owned(),
        route: "/pricing".to_owned(),
        viewport: AppViewport { width: 390, height: 844 },
        scale: 0.25,
        label: Some("iPhone".to_owned()),
        created_by: DesignAuthor::Person,
        style: AppVariantStyle::default(),
    }
}

fn inside(outer: &DesignFrame, inner: &DesignFrame) -> bool {
    outer.x <= inner.x
        && inner.x + inner.w <= outer.x + outer.w
        && outer.y <= inner.y
        && inner.y + inner.h <= outer.y + outer.h
}

/// ts: a variant goes right of its set, in a new group titled with the route
#[test]
fn a_variant_goes_right_of_its_set_in_a_new_group_titled_with_the_route() {
    let original = app_frame("a");
    let res = place_app_variant(&canvas(vec![original.clone()]), &original, input("v1")).unwrap();
    let variant = res.doc.frames.iter().find(|f| f.id == res.frame_id).unwrap();
    assert_eq!(variant.x, original.x + original.w + DESIGN_FRAME_GAP);
    assert_eq!(variant.y, original.y);
    assert_eq!(variant.variant_of.as_deref(), Some("a"));
    assert_eq!(variant.created_by, DesignAuthor::Person);
    assert_eq!(variant.label.as_deref(), Some("iPhone"));
    assert_eq!(variant.viewport, Some(AppViewport { width: 390, height: 844 }));
    assert_eq!((variant.w, variant.h), (98.0, 211.0 + 36.0));

    let group = res.doc.frames.iter().find(|f| f.id == "group-of-v1").unwrap();
    assert_eq!(group.kind, DesignFrameKind::Group);
    assert_eq!(group.title, "/pricing");
    assert_eq!(res.doc.frames.iter().find(|f| f.id == "a").unwrap().group_id.as_deref(), Some(group.id.as_str()));
    assert_eq!(variant.group_id.as_deref(), Some(group.id.as_str()));
    assert!(inside(group, &original));
    assert!(inside(group, variant));
}

/// ts: a second variant goes right of the first
#[test]
fn a_second_variant_goes_right_of_the_first() {
    let original = app_frame("a");
    let first = place_app_variant(&canvas(vec![original.clone()]), &original, input("v1")).unwrap();
    let root = first.doc.frames.iter().find(|f| f.id == "a").unwrap().clone();
    let second = place_app_variant(&first.doc, &root, input("v2")).unwrap();
    let v1 = second.doc.frames.iter().find(|f| f.id == "v1").unwrap();
    let v2 = second.doc.frames.iter().find(|f| f.id == "v2").unwrap();
    assert_eq!(v2.x, v1.x + v1.w + DESIGN_FRAME_GAP);
    assert_eq!(v2.group_id, v1.group_id);
    assert_eq!(second.doc.frames.iter().filter(|f| f.kind == DesignFrameKind::Group).count(), 1);
}

/// ts: a variant of a variant joins the root's set
#[test]
fn a_variant_of_a_variant_joins_the_roots_set() {
    let original = app_frame("a");
    let first = place_app_variant(&canvas(vec![original.clone()]), &original, input("v1")).unwrap();
    let v1 = first.doc.frames.iter().find(|f| f.id == "v1").unwrap();
    let root = variant_root_of(&first.doc, v1).clone();
    assert_eq!(root.id, "a");
    let second = place_app_variant(&first.doc, &root, input("v2")).unwrap();
    assert_eq!(second.doc.frames.iter().find(|f| f.id == "v2").unwrap().variant_of.as_deref(), Some("a"));
}

/// ts: a variant whose original is gone is its own root
#[test]
fn a_variant_whose_original_is_gone_is_its_own_root() {
    let mut orphan = app_frame("v1");
    orphan.variant_of = Some("gone".to_owned());
    let orphan_doc = canvas(vec![orphan.clone()]);
    assert_eq!(variant_root_of(&orphan_doc, &orphan).id, "v1");

    let mut note = DesignFrame::new("n", DesignFrameKind::Note, "Note", PAGE);
    note.w = 240.0;
    note.h = 160.0;
    note.created_by = DesignAuthor::Person;
    let mut pointing = app_frame("v2");
    pointing.variant_of = Some("n".to_owned());
    let pointing_doc = canvas(vec![note, pointing.clone()]);
    assert_eq!(variant_root_of(&pointing_doc, &pointing).id, "v2");
}

/// ts: a locked original, a locked group and a full page are refused
#[test]
fn locked_original_locked_group_and_full_page_are_refused() {
    let mut locked = app_frame("a");
    locked.locked = Some(true);
    assert_eq!(place_app_variant(&canvas(vec![locked.clone()]), &locked, input("v1")), Err(AppVariantRefusal::Locked));

    let mut grp = DesignFrame::new("g", DesignFrameKind::Group, "G", PAGE);
    grp.w = 1000.0;
    grp.h = 600.0;
    grp.created_by = DesignAuthor::Person;
    grp.locked = Some(true);
    let mut grouped = app_frame("a");
    grouped.group_id = Some("g".to_owned());
    assert_eq!(
        place_app_variant(&canvas(vec![grp, grouped.clone()]), &grouped, input("v1")),
        Err(AppVariantRefusal::LockedGroup)
    );

    let original = app_frame("a");
    let mut frames = vec![original.clone()];
    for i in 0..(DesignCanvasLimits::FRAMES_PER_PAGE - 1) {
        let mut f = app_frame(&format!("f{i}"));
        f.x = (i * 400) as f64;
        f.y = 2000.0;
        frames.push(f);
    }
    let full = canvas(frames);
    let before = full.clone();
    assert_eq!(place_app_variant(&full, &original, input("v1")), Err(AppVariantRefusal::PageFull));
    assert_eq!(full, before);
}

/// ts: 4c: a variant has no measures
#[test]
fn four_c_a_variant_has_no_measures() {
    let measure = DesignMeasure {
        id: "m1".to_owned(),
        from: DesignMeasureEnd {
            selector: "h1".to_owned(),
            tag: "h1".to_owned(),
            text: String::new(),
            rect: DesignRect { x: 0.0, y: 0.0, w: 10.0, h: 10.0 },
        },
        to: DesignMeasureEnd {
            selector: "main".to_owned(),
            tag: "main".to_owned(),
            text: String::new(),
            rect: DesignRect { x: 0.0, y: 0.0, w: 100.0, h: 100.0 },
        },
        relation: DesignMeasureRelation::Inside,
        gaps: DesignGaps::Inside { top: 0, right: 90, bottom: 90, left: 0 },
        state: DesignMeasureState::Ok,
        created_at: "2026-11-29T00:00:00.000Z".to_owned(),
    };
    let mut original = app_frame("a");
    original.measures = Some(vec![measure]);
    let res = place_app_variant(&canvas(vec![original.clone()]), &original, input("v1")).unwrap();
    assert_eq!(res.doc.frames.iter().find(|f| f.id == res.frame_id).unwrap().measures, None);
}

/// ts: 5c: joinAppVariant moves an outside /pricing-v2 frame right of the set into its group and sets variantOf
#[test]
fn five_c_join_app_variant_moves_outside_frame_into_group() {
    let mut grp = DesignFrame::new("g", DesignFrameKind::Group, "/pricing", PAGE);
    grp.x = 60.0;
    grp.y = 140.0;
    grp.w = 900.0;
    grp.h = 400.0;
    grp.created_by = DesignAuthor::Person;
    let mut original = app_frame("a");
    original.group_id = Some("g".to_owned());
    let mut view = app_frame("phone");
    view.group_id = Some("g".to_owned());
    view.variant_of = Some("a".to_owned());
    view.x = 484.0;
    view.w = 98.0;
    view.h = 247.0;
    let mut outside = app_frame("d");
    outside.route = Some("/pricing-v2".to_owned());
    outside.x = 3000.0;
    outside.y = 3000.0;

    let res = join_app_variant(
        &canvas(vec![grp, original.clone(), view.clone(), outside]),
        &original,
        "d",
        "set-group",
        DesignAuthor::Aiden,
    )
    .unwrap();
    assert!(res.joined);
    let moved = res.doc.frames.iter().find(|f| f.id == "d").unwrap();
    assert_eq!(moved.variant_of.as_deref(), Some("a"));
    assert_eq!(moved.group_id.as_deref(), Some("g"));
    assert_eq!(moved.x, view.x + view.w + DESIGN_FRAME_GAP);
    assert_eq!(moved.y, original.y);
    assert_eq!(res.doc.frames.iter().filter(|f| f.kind == DesignFrameKind::Group).count(), 1);
    assert!(inside(res.doc.frames.iter().find(|f| f.id == "g").unwrap(), moved));
}

/// ts: 5c (S370): joinAppVariant never moves a frame the person placed
#[test]
fn five_c_join_app_variant_never_moves_person_frame() {
    let original = app_frame("a");
    let mut theirs = app_frame("d");
    theirs.route = Some("/pricing-v2".to_owned());
    theirs.x = 3000.0;
    theirs.y = 3000.0;
    theirs.created_by = DesignAuthor::Person;
    let before = canvas(vec![original.clone(), theirs.clone()]);
    assert_eq!(
        join_app_variant(&before, &original, "d", "set-group", DesignAuthor::Aiden),
        Err(JoinAppVariantRefusal::Person)
    );
    assert_eq!(before.frames.iter().find(|f| f.id == "d"), Some(&theirs));
}

/// ts: 5c: joinAppVariant makes a new group of the given id and createdBy around the original and the joined frame when there is none
#[test]
fn five_c_join_app_variant_makes_new_group_when_none() {
    let original = app_frame("a");
    let mut outside = app_frame("d");
    outside.route = Some("/pricing-v2".to_owned());
    outside.x = -2000.0;
    outside.y = 900.0;
    let res =
        join_app_variant(&canvas(vec![original.clone(), outside]), &original, "d", "new-group", DesignAuthor::Person)
            .unwrap();
    let group = res.doc.frames.iter().find(|f| f.id == "new-group").unwrap();
    assert_eq!(group.kind, DesignFrameKind::Group);
    assert_eq!(group.created_by, DesignAuthor::Person);
    assert_eq!(group.title, "/pricing");
    for id in ["a", "d"] {
        let member = res.doc.frames.iter().find(|f| f.id == id).unwrap();
        assert_eq!(member.group_id.as_deref(), Some("new-group"), "{id}");
        assert!(inside(group, member), "{id}");
    }
    assert_eq!(res.doc.frames.iter().find(|f| f.id == "d").unwrap().x, original.x + original.w + DESIGN_FRAME_GAP);
}

/// ts: 5c: joining the original to itself, or a frame already in the set, answers joined: false and changes nothing
#[test]
fn five_c_joining_self_or_existing_member_is_noop() {
    let original = app_frame("a");
    let mut member = app_frame("d");
    member.route = Some("/pricing-v2".to_owned());
    member.variant_of = Some("a".to_owned());
    member.x = 5000.0;
    member.y = 5000.0;
    let doc = canvas(vec![original.clone(), member]);

    let self_res = join_app_variant(&doc, &original, "a", "set-group", DesignAuthor::Aiden).unwrap();
    assert!(!self_res.joined);
    assert_eq!(self_res.doc, doc);

    let already = join_app_variant(&doc, &original, "d", "set-group", DesignAuthor::Aiden).unwrap();
    assert!(!already.joined);
    assert_eq!(already.doc, doc);

    assert_eq!(
        join_app_variant(&doc, &original, "missing", "set-group", DesignAuthor::Aiden),
        Err(JoinAppVariantRefusal::NotFound)
    );
}

/// ts: 5c: a frame leaving another unlocked group refits that group; leaving a locked group refuses locked-group
#[test]
fn five_c_leaving_unlocked_group_refits_and_locked_refuses() {
    let original = app_frame("a");
    let mut old = DesignFrame::new("old", DesignFrameKind::Group, "Old", PAGE);
    old.x = 2968.0;
    old.y = 2952.0;
    old.w = 800.0;
    old.h = 400.0;
    old.created_by = DesignAuthor::Aiden;
    let mut stays = app_frame("stay");
    stays.route = Some("/about".to_owned());
    stays.group_id = Some("old".to_owned());
    stays.x = 3000.0;
    stays.y = 3000.0;
    let mut leaving = app_frame("d");
    leaving.route = Some("/pricing-v2".to_owned());
    leaving.group_id = Some("old".to_owned());
    leaving.x = 3400.0;
    leaving.y = 3000.0;

    let res = join_app_variant(
        &canvas(vec![original.clone(), old.clone(), stays.clone(), leaving.clone()]),
        &original,
        "d",
        "set-group",
        DesignAuthor::Aiden,
    )
    .unwrap();
    let refit = res.doc.frames.iter().find(|f| f.id == "old").unwrap();
    assert_eq!(refit.w, stays.w + 64.0);
    assert!(inside(refit, &stays));
    assert_eq!(res.doc.frames.iter().find(|f| f.id == "d").unwrap().group_id.as_deref(), Some("set-group"));

    let mut locked_old = old;
    locked_old.locked = Some(true);
    let before = canvas(vec![original.clone(), locked_old, stays, leaving]);
    let snapshot = before.clone();
    assert_eq!(
        join_app_variant(&before, &original, "d", "set-group", DesignAuthor::Aiden),
        Err(JoinAppVariantRefusal::LockedGroup)
    );
    assert_eq!(before, snapshot);
}

/// ts: 5c: a locked original or set group refuses, and the document is unchanged
#[test]
fn five_c_locked_original_or_set_group_refuses() {
    let mut outside = app_frame("d");
    outside.route = Some("/pricing-v2".to_owned());
    outside.x = 3000.0;

    let mut locked = app_frame("a");
    locked.locked = Some(true);
    let locked_doc = canvas(vec![locked.clone(), outside.clone()]);
    let locked_before = locked_doc.clone();
    assert_eq!(
        join_app_variant(&locked_doc, &locked, "d", "set-group", DesignAuthor::Aiden),
        Err(JoinAppVariantRefusal::Locked)
    );
    assert_eq!(locked_doc, locked_before);

    let mut grp = DesignFrame::new("g", DesignFrameKind::Group, "G", PAGE);
    grp.w = 1000.0;
    grp.h = 600.0;
    grp.created_by = DesignAuthor::Person;
    grp.locked = Some(true);
    let mut grouped = app_frame("a");
    grouped.group_id = Some("g".to_owned());
    let group_doc = canvas(vec![grp, grouped.clone(), outside]);
    let group_before = group_doc.clone();
    assert_eq!(
        join_app_variant(&group_doc, &grouped, "d", "set-group", DesignAuthor::Aiden),
        Err(JoinAppVariantRefusal::LockedGroup)
    );
    assert_eq!(group_doc, group_before);
}

/// ts: 5c: on a page one frame below the cap with no set group, the join still fits (the frame already exists)
#[test]
fn five_c_page_one_below_cap_join_fits_and_full_refuses() {
    let original = app_frame("a");
    let mut outside = app_frame("d");
    outside.route = Some("/pricing-v2".to_owned());
    outside.x = 3000.0;
    let mut frames = vec![original.clone(), outside.clone()];
    for i in 0..(DesignCanvasLimits::FRAMES_PER_PAGE - 3) {
        let mut f = app_frame(&format!("f{i}"));
        f.x = (i * 400) as f64;
        f.y = 2000.0;
        frames.push(f);
    }
    let doc = canvas(frames.clone());
    assert_eq!(doc.frames.len(), DesignCanvasLimits::FRAMES_PER_PAGE - 1);
    let next = join_app_variant(&doc, &original, "d", "set-group", DesignAuthor::Aiden).unwrap();
    assert_eq!(next.doc.frames.len(), DesignCanvasLimits::FRAMES_PER_PAGE);

    let mut extra = app_frame("one-more");
    extra.x = 0.0;
    extra.y = 4000.0;
    frames.push(extra);
    let full = canvas(frames);
    assert_eq!(
        join_app_variant(&full, &original, "d", "set-group", DesignAuthor::Aiden),
        Err(JoinAppVariantRefusal::PageFull)
    );
}
