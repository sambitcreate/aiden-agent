//! port-of: renderer/design/kept-measures.test.tsx

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::rc::Rc;

use aiden_design_core::app_bridge_messages::{AppBridgeCommand, AppBridgeMessage};
use aiden_design_core::app_frame::AppViewport;
use aiden_design_core::app_frame_errors::{DesignAppFrameError, PageErrorKind};
use aiden_design_core::comments::{DesignLocateCandidate, DesignLocateResult, DesignPageElement};
use aiden_design_core::inspect_values::DesignGaps;
use aiden_design_core::measures::{DesignMeasure, DesignMeasureEnd, DesignMeasureRelation, DesignMeasureState};
use aiden_design_core::schema::{
    DesignAuthor, DesignCanvas, DesignFrame, DesignFrameKind, DesignRect, empty_design_canvas,
};
use aiden_feature_design_mode::inspect::{
    BoxRect, FrameCommand, FrameEvent, FrameProbe, FrameProbeKind, FrameReply, HMR_RETRY_MS, HMR_SETTLE_MS,
    KEPT_MEASURE_POPOVER_KEY, KEPT_MEASURE_REMOVE_KEY, KeptMeasureLocator, KeptMeasuresState, PageGeometry,
    ProbeRegistrationId, ScreenRect, kept_measures_view, segment_y2,
};
use aiden_rune_test::{Harness, Node};
use aiden_theme::Scheme;
use aiden_ui::{Motion, Pal, Type};
use pretty_assertions::assert_eq;
use rune::{Cx, El};

fn title_end() -> DesignMeasureEnd {
    DesignMeasureEnd {
        selector: "main > h1".to_owned(),
        tag: "h1".to_owned(),
        text: "Pricing".to_owned(),
        rect: DesignRect { x: 100.0, y: 100.0, w: 400.0, h: 40.0 },
    }
}

fn card_end() -> DesignMeasureEnd {
    DesignMeasureEnd {
        selector: "main > section".to_owned(),
        tag: "section".to_owned(),
        text: "Pro".to_owned(),
        rect: DesignRect { x: 100.0, y: 164.0, w: 400.0, h: 300.0 },
    }
}

fn make_measure(id: &str) -> DesignMeasure {
    DesignMeasure {
        id: id.to_owned(),
        from: title_end(),
        to: card_end(),
        relation: DesignMeasureRelation::Apart,
        gaps: DesignGaps::Apart { horizontal: None, vertical: Some(24) },
        state: DesignMeasureState::Ok,
        created_at: "2026-11-29T00:00:00.000Z".to_owned(),
    }
}

fn app_frame(id: &str, measures: Vec<DesignMeasure>) -> DesignFrame {
    let mut f = DesignFrame::new(id, DesignFrameKind::App, id, "page-1");
    f.x = 0.0;
    f.y = 0.0;
    f.w = 640.0;
    f.h = 436.0;
    f.app_root = Some(".".to_owned());
    f.route = Some("/pricing".to_owned());
    f.viewport = Some(AppViewport { width: 1280, height: 800 });
    f.scale = Some(0.5);
    f.created_by = DesignAuthor::Person;
    f.measures = Some(measures);
    f
}

fn canvas_with(frames: Vec<DesignFrame>) -> DesignCanvas {
    let mut doc = empty_design_canvas();
    doc.revision = 1;
    doc.frames = frames;
    doc
}

fn mount_kept(state: KeptMeasuresState) -> Harness<KeptMeasuresState> {
    fn view(s: &KeptMeasuresState, _: &mut Cx<KeptMeasuresState>) -> El {
        let p = Pal::fallback(Scheme::Light);
        let t = Type::at(14.0, 12.0);
        let m = Motion::new(true);
        kept_measures_view(s, &p, &t, &m)
    }
    Harness::mount(state, view, (1000.0, 800.0), false)
}

fn label_buttons(h: &Harness<KeptMeasuresState>) -> Vec<Node> {
    h.all_by_role("button")
        .into_iter()
        .filter(|n| n.name().is_some_and(|name| name.starts_with("Measurement:")))
        .collect()
}

fn line_ys(h: &Harness<KeptMeasuresState>) -> Vec<[f64; 2]> {
    h.state().drawn().into_iter().flat_map(|item| item.lines.into_iter().map(|seg| [seg.y, segment_y2(seg)])).collect()
}

fn line_elements_count(h: &Harness<KeptMeasuresState>) -> usize {
    h.elements()
        .into_iter()
        .filter(|e| !e.inert && e.key.as_deref().is_some_and(|k| k.starts_with("kept-measure-line-")))
        .count()
}

fn subtree_text(h: &Harness<KeptMeasuresState>, prefix_key: &str) -> String {
    let root_path = h.by_key(prefix_key).map(|n| n.info.path).unwrap_or_default();
    if root_path.is_empty() {
        return String::new();
    }
    let prefix = format!("{root_path}/");
    h.elements()
        .into_iter()
        .filter(|e| e.path == root_path || e.path.starts_with(&prefix))
        .filter_map(|e| e.text)
        .collect::<Vec<_>>()
        .join(" ")
}

type PostedLog = Rc<RefCell<Vec<(String, FrameCommand)>>>;

fn register_dummy_probe(
    probes: &aiden_feature_design_mode::inspect::SharedProbes,
    posted: &PostedLog,
    frame_id: &str,
    page_key: &str,
) -> ProbeRegistrationId {
    let posted_cb = Rc::clone(posted);
    let fid = frame_id.to_owned();
    let fid_scroll = frame_id.to_owned();
    let probes_scroll = Rc::clone(probes);
    let geom = PageGeometry {
        body_rect: BoxRect::from_xywh(0.0, 36.0, 640.0, 400.0),
        page_width: 1280.0,
        page_height: Some(800.0),
    };
    let probe = FrameProbe::new(frame_id, FrameProbeKind::App, page_key, move |cmd| {
        posted_cb.borrow_mut().push((fid.clone(), cmd));
    })
    .with_page_point(move |cx, cy| geom.page_point(cx, cy))
    .with_screen_rect(move |rect| {
        let scroll = probes_scroll.borrow().frame_scroll(&fid_scroll);
        let mapped = geom.screen_rect(&rect, scroll)?;
        Some(ScreenRect { x: mapped.left, y: mapped.top, width: mapped.width(), height: mapped.height() })
    });
    probes.borrow_mut().register_frame_probe(probe)
}

fn found_result(end: &DesignMeasureEnd, rect: DesignRect) -> DesignLocateResult {
    DesignLocateResult {
        by_id: None,
        candidates: vec![DesignLocateCandidate {
            element: DesignPageElement {
                selector: end.selector.clone(),
                tag: end.tag.clone(),
                text: end.text.clone(),
                rect,
                source_path: None,
                comment_id: None,
                html: None,
            },
            selector_match: true,
        }],
    }
}

fn answer_latest_locate(
    locator: &mut KeptMeasureLocator,
    posted: &PostedLog,
    frame_id: &str,
    reply_key: &str,
    results: HashMap<String, DesignLocateResult>,
) {
    let req_id = posted
        .borrow()
        .iter()
        .rev()
        .find_map(|(fid, cmd)| {
            if fid != frame_id {
                return None;
            }
            match cmd {
                FrameCommand::App(AppBridgeCommand::Locate { request_id, .. }) => Some(request_id.clone()),
                _ => None,
            }
        })
        .expect("locate command posted");
    locator.deliver_reply(
        frame_id,
        reply_key,
        FrameReply::App(AppBridgeMessage::Anchors { request_id: req_id, results: results.into_iter().collect() }),
    );
}

/// ts: a kept measurement on a frame of the page on screen draws one labelled button per measurement
#[test]
fn kept_measurement_draws_one_labelled_button_per_measurement() {
    let mut inside = make_measure("m2");
    inside.relation = DesignMeasureRelation::Inside;
    inside.to.rect = DesignRect { x: 0.0, y: 0.0, w: 1280.0, h: 600.0 };
    inside.gaps = DesignGaps::Inside { top: 100, right: 780, bottom: 460, left: 100 };

    let mut elsewhere = app_frame("elsewhere", vec![make_measure("x")]);
    elsewhere.page_id = "page-2".to_owned();

    let h = mount_kept(KeptMeasuresState::new(
        canvas_with(vec![app_frame("a", vec![make_measure("m1"), inside]), elsewhere]),
        "page-1",
    ));
    assert_eq!(label_buttons(&h).len(), 2);
    assert_eq!(line_elements_count(&h), 1 + 4, "one apart line, four inside lines");
    // 24 page px apart at scale 0.5: from title bottom (36 + 140/2 = 106) to card top (36 + 164/2 = 118).
    assert_eq!(line_ys(&h)[0], [106.0, 118.0]);
}

/// ts: its label names the distance and both ends, and says not found when stale
#[test]
fn label_names_distance_and_both_ends_and_stale() {
    let mut stale = make_measure("m2");
    stale.state = DesignMeasureState::Stale;
    stale.to.selector = "aside".to_owned();

    let h = mount_kept(KeptMeasuresState::new(
        canvas_with(vec![app_frame("a", vec![make_measure("m1"), stale])]),
        "page-1",
    ));
    let buttons = label_buttons(&h);
    let names: Vec<String> = buttons.iter().filter_map(|b| b.name().map(str::to_owned)).collect();
    assert_eq!(
        names,
        vec![
            "Measurement: 24 px apart vertically, from h1 \"Pricing\" to section \"Pro\"",
            "Measurement: 24 px apart vertically, from h1 \"Pricing\" to section \"Pro\", not found",
        ]
    );
    assert_eq!(subtree_text(&h, buttons[0].key()), "24 px");
}

/// ts: Enter on a label opens a labelled dialog with the distances; Remove removes it and focus goes back to the canvas
#[test]
fn enter_on_label_opens_dialog_and_remove_returns_focus() {
    let mut stale = make_measure("m1");
    stale.state = DesignMeasureState::Stale;
    let mut h = mount_kept(KeptMeasuresState::new(canvas_with(vec![app_frame("a", vec![stale])]), "page-1"));
    let label = label_buttons(&h).into_iter().next().expect("label button");
    h.focus(label.key());
    h.press("Enter");

    let dialog = h.by_role("dialog", "Kept measurement").expect("kept measurement dialog");
    assert_eq!(dialog.key(), KEPT_MEASURE_POPOVER_KEY);
    let text = subtree_text(&h, KEPT_MEASURE_POPOVER_KEY);
    assert!(text.contains("24 px apart vertically"), "got: {text}");
    assert!(text.contains("Not found on the page now. These are the last distances seen."), "got: {text}");

    let remove = h.by_role("button", "Remove").expect("Remove button");
    assert_eq!(remove.key(), KEPT_MEASURE_REMOVE_KEY);
    h.click_node(&remove);

    assert_eq!(h.state().removed.len(), 1);
    assert_eq!(h.state().removed[0].frame_id, "a");
    assert_eq!(h.state().removed[0].measure_id, "m1");
    assert_eq!(h.state().closed_count, 1);
}

/// ts: Delete in the popover removes it
#[test]
fn delete_in_popover_removes_it() {
    let mut h =
        mount_kept(KeptMeasuresState::new(canvas_with(vec![app_frame("a", vec![make_measure("m1")])]), "page-1"));
    let label = label_buttons(&h).into_iter().next().expect("label button");
    h.click_node(&label);
    assert!(h.by_role("dialog", "Kept measurement").is_some());
    let remove = h.by_role("button", "Remove").expect("Remove button");
    h.focus(remove.key());
    h.press("Delete");
    assert_eq!(h.state().removed.len(), 1);
    assert_eq!(h.state().removed[0].measure_id, "m1");
}

/// ts: below 25 % zoom, while presenting, on the entered frame, and while Inspect measures that frame, nothing is drawn
#[test]
fn hidden_conditions_draw_nothing_and_25_percent_draws() {
    let doc = canvas_with(vec![app_frame("a", vec![make_measure("m1")])]);

    type StateMutator = fn(&mut KeptMeasuresState);
    let cases: [(&str, StateMutator); 5] = [
        ("zoom 0.2", |s| s.zoom = 0.2),
        ("presenting", |s| s.presenting = true),
        ("hidden", |s| s.hidden = true),
        ("entered", |s| s.entered = Some("a".to_owned())),
        ("hiddenFor", |s| {
            let _ = s.hidden_for.insert("a".to_owned());
        }),
    ];
    for (label, mutate) in cases {
        let mut st = KeptMeasuresState::new(doc.clone(), "page-1");
        mutate(&mut st);
        let h = mount_kept(st);
        assert_eq!(label_buttons(&h).len(), 0, "labels should be empty for {label}");
        assert_eq!(line_elements_count(&h), 0, "lines should be empty for {label}");
    }

    let mut at_25 = KeptMeasuresState::new(doc, "page-1");
    at_25.zoom = 0.25;
    let h = mount_kept(at_25);
    assert_eq!(label_buttons(&h).len(), 1, "at 25 % it is drawn");
}

/// ts: a frame showing its error card draws none; hiding the card brings them back (4b, D4)
#[test]
fn error_card_hides_kept_measures_and_hiding_card_restores_them() {
    let mut b = app_frame("b", vec![make_measure("m2")]);
    b.x = 700.0;
    let mut h =
        mount_kept(KeptMeasuresState::new(canvas_with(vec![app_frame("a", vec![make_measure("m1")]), b]), "page-1"));
    assert_eq!(label_buttons(&h).len(), 2);

    h.update(|s, _| {
        s.error_cards.note_page_error(
            "a",
            DesignAppFrameError::Page { kind: PageErrorKind::Error, message: "Boom".to_owned(), at: None, more: 0 },
        );
    });
    assert_eq!(label_buttons(&h).len(), 1, "only the other frame's");

    h.update(|s, _| s.error_cards.hide("a"));
    assert_eq!(label_buttons(&h).len(), 2, "the person hid the card");
}

/// ts: segments outside the frame's body are clipped
#[test]
fn segments_outside_frame_body_are_clipped() {
    let mut far = make_measure("m1");
    far.to.rect = DesignRect { x: 100.0, y: 900.0, w: 400.0, h: 100.0 };
    far.gaps = DesignGaps::Apart { horizontal: None, vertical: Some(760) };
    let h = mount_kept(KeptMeasuresState::new(canvas_with(vec![app_frame("a", vec![far])]), "page-1"));
    assert_eq!(line_ys(&h), vec![[106.0, 436.0]], "cut at the frame's bottom edge");
}

/// ts: on a scrolled app frame, the lines move with the scroll, and a new page puts them back at the top
#[test]
fn scrolled_app_frame_moves_lines_and_ready_resets_scroll() {
    let mut h =
        mount_kept(KeptMeasuresState::new(canvas_with(vec![app_frame("a", vec![make_measure("m1")])]), "page-1"));
    assert_eq!(line_ys(&h), vec![[106.0, 118.0]]);

    h.update(|s, _| s.deliver_event("a", &FrameEvent::Scroll { x: 0.0, y: 40.0 }));
    assert_eq!(line_ys(&h), vec![[86.0, 98.0]], "40 page px at scale 0.5 is 20 canvas units up");

    h.update(|s, _| s.deliver_event("a", &FrameEvent::Ready { page_key: "k2".to_owned() }));
    assert_eq!(line_ys(&h), vec![[106.0, 118.0]]);
}

/// ts: a measurement popover closes when the canvas is hidden or presenting
#[test]
fn measurement_popover_closes_when_hidden_or_presenting() {
    let mut h =
        mount_kept(KeptMeasuresState::new(canvas_with(vec![app_frame("a", vec![make_measure("m1")])]), "page-1"));
    let label = label_buttons(&h).into_iter().next().expect("label");
    h.click_node(&label);
    assert!(h.by_role("dialog", "Kept measurement").is_some());

    h.update(|s, _| s.set_hidden(true));
    assert!(h.by_role("dialog", "Kept measurement").is_none());

    h.update(|s, _| s.set_hidden(false));
    assert!(h.by_role("dialog", "Kept measurement").is_none(), "it doesn't come back by itself");

    let label = label_buttons(&h).into_iter().next().expect("label");
    h.click_node(&label);
    assert!(h.by_role("dialog", "Kept measurement").is_some());

    h.update(|s, _| s.set_presenting(true));
    assert!(h.by_role("dialog", "Kept measurement").is_none());
}

/// ts: a scroll from before a page switch isn't used once that frame's page went away
#[test]
fn scroll_before_page_switch_is_cleared_when_probe_unregisters() {
    let st = KeptMeasuresState::new(canvas_with(vec![app_frame("a", vec![make_measure("m1")])]), "page-1");
    let posted: PostedLog = Rc::new(RefCell::new(Vec::new()));
    let reg_id = register_dummy_probe(&st.probes, &posted, "a", "k1");
    let mut h = mount_kept(st);

    h.update(|s, _| s.deliver_event("a", &FrameEvent::Scroll { x: 0.0, y: 40.0 }));
    assert_eq!(line_ys(&h), vec![[86.0, 98.0]]);

    h.update(|s, _| s.set_page_id("page-2"));
    assert_eq!(line_elements_count(&h), 0);

    h.update(|s, _| s.unregister_probe("a", reg_id));
    h.update(|s, _| s.set_page_id("page-1"));
    assert_eq!(line_ys(&h), vec![[106.0, 118.0]], "drawn from the top, as the frame's page now is");
}

/// ts: an open measurement popover closes when its measurement stops being drawn, and doesn't reopen when it's back
#[test]
fn open_popover_closes_when_measurement_stops_being_drawn() {
    let doc = canvas_with(vec![app_frame("a", vec![make_measure("m1")])]);
    let without = canvas_with(vec![app_frame("a", vec![])]);
    let mut h = mount_kept(KeptMeasuresState::new(doc.clone(), "page-1"));

    // 1. entered
    let label = label_buttons(&h).into_iter().next().expect("label");
    h.click_node(&label);
    assert!(h.by_role("dialog", "Kept measurement").is_some());
    h.update(|s, _| s.set_entered(Some("a".to_owned())));
    assert!(h.by_role("dialog", "Kept measurement").is_none(), "entered");
    h.update(|s, _| s.set_entered(None));
    assert!(h.by_role("dialog", "Kept measurement").is_none(), "entered: doesn't come back");

    // 2. hiddenFor (measuring)
    let label = label_buttons(&h).into_iter().next().expect("label");
    h.click_node(&label);
    assert!(h.by_role("dialog", "Kept measurement").is_some());
    h.update(|s, _| s.set_hidden_for(BTreeSet::from(["a".to_owned()])));
    assert!(h.by_role("dialog", "Kept measurement").is_none(), "measuring");
    h.update(|s, _| s.set_hidden_for(BTreeSet::new()));
    assert!(h.by_role("dialog", "Kept measurement").is_none(), "measuring: doesn't come back");

    // 3. removed, then undone
    let label = label_buttons(&h).into_iter().next().expect("label");
    h.click_node(&label);
    assert!(h.by_role("dialog", "Kept measurement").is_some());
    h.update(|s, _| s.set_doc(without));
    assert!(h.by_role("dialog", "Kept measurement").is_none(), "removed");
    h.update(|s, _| s.set_doc(doc));
    assert!(h.by_role("dialog", "Kept measurement").is_none(), "removed, then undone: doesn't come back");
}

/// ts: a measurement with no distance to draw keeps its label: a child that fills its parent and overlapping siblings (S303)
#[test]
fn zero_distance_and_overlapping_measurements_keep_their_labels() {
    let mut filled = make_measure("fill");
    filled.relation = DesignMeasureRelation::Inside;
    filled.to.rect = title_end().rect;
    filled.gaps = DesignGaps::Inside { top: 0, right: 0, bottom: 0, left: 0 };

    let mut over = make_measure("over");
    over.to.rect = DesignRect { x: 300.0, y: 110.0, w: 400.0, h: 40.0 };
    over.gaps = DesignGaps::Apart { horizontal: None, vertical: None };

    let mut h = mount_kept(KeptMeasuresState::new(canvas_with(vec![app_frame("a", vec![filled, over])]), "page-1"));
    assert_eq!(line_elements_count(&h), 0, "nothing to draw a line for");
    let buttons = label_buttons(&h);
    assert_eq!(buttons.len(), 2);

    assert_eq!(
        buttons[0].name(),
        Some(
            "Measurement: inside, 0 px top, 0 px right, 0 px bottom, 0 px left, from h1 \"Pricing\" to section \"Pro\""
        )
    );
    assert_eq!(subtree_text(&h, buttons[0].key()), "0 px");
    let drawn = h.state().drawn();
    assert_eq!((drawn[0].labels[0].x, drawn[0].labels[0].y), (150.0, 96.0));

    assert_eq!(buttons[1].name(), Some("Measurement: overlapping, from h1 \"Pricing\" to section \"Pro\""));
    assert_eq!(subtree_text(&h, buttons[1].key()), "overlap");
    assert_eq!((drawn[1].labels[0].x, drawn[1].labels[0].y), (200.0, 98.5));

    h.click_node(&buttons[1]);
    assert!(h.by_role("dialog", "Kept measurement").is_some(), "and its popover, with Remove");
    assert!(h.by_role("button", "Remove").is_some());
}

/// ts: touching siblings (0 px apart) keep their label where they meet; scrolled out of the frame, it isn't drawn
#[test]
fn touching_siblings_keep_label_and_hide_when_scrolled_out() {
    let mut touching = make_measure("touch");
    touching.to.rect = DesignRect { x: 100.0, y: 140.0, w: 400.0, h: 300.0 };
    touching.gaps = DesignGaps::Apart { horizontal: None, vertical: Some(0) };

    let mut h = mount_kept(KeptMeasuresState::new(canvas_with(vec![app_frame("a", vec![touching])]), "page-1"));
    let buttons = label_buttons(&h);
    assert_eq!(buttons.len(), 1);
    assert_eq!(subtree_text(&h, buttons[0].key()), "0 px");
    let drawn = h.state().drawn();
    assert_eq!((drawn[0].labels[0].x, drawn[0].labels[0].y), (150.0, 106.0));

    h.update(|s, _| s.deliver_event("a", &FrameEvent::Scroll { x: 0.0, y: 400.0 }));
    assert_eq!(label_buttons(&h).len(), 0, "the place they meet is above the page area");
}

// ── Locator tests ──

/// ts: a ready posts one locate for the frame's measurements and writes the update without an undo step
#[test]
fn ready_posts_locate_and_updates_without_undo_step() {
    let doc = canvas_with(vec![app_frame("a", vec![make_measure("m1")])]);
    let mut locator = KeptMeasureLocator::new(doc, BTreeSet::from(["a".to_owned()]), true);
    let posted: PostedLog = Rc::new(RefCell::new(Vec::new()));
    let _ = register_dummy_probe(&locator.probes, &posted, "a", "k1");

    locator.deliver_event("a", &FrameEvent::Ready { page_key: "k1".to_owned() });
    assert_eq!(posted.borrow().len(), 1);
    match &posted.borrow()[0].1 {
        FrameCommand::App(AppBridgeCommand::Locate { items, .. }) => {
            let ids: Vec<&str> = items.iter().map(|i| i.comment_id.as_str()).collect();
            assert_eq!(ids, vec!["m1:from", "m1:to"]);
        }
        other => panic!("expected Locate, got {other:?}"),
    }

    let mut moved_title = title_end().rect;
    moved_title.y = 110.0;
    let results = HashMap::from([
        ("m1:from".to_owned(), found_result(&title_end(), moved_title)),
        ("m1:to".to_owned(), found_result(&card_end(), card_end().rect)),
    ]);
    answer_latest_locate(&mut locator, &posted, "a", "k1", results);

    assert_eq!(locator.changes.len(), 1);
    assert!(!locator.changes[0].record);
    let updated = &locator.changes[0].doc.frames[0].measures.as_ref().expect("measures")[0];
    assert_eq!(updated.gaps, DesignGaps::Apart { horizontal: None, vertical: Some(14) });
}

/// ts: a page's first ready that comes before passive effects run is still located (S302)
#[test]
fn first_ready_at_commit_is_still_located() {
    let doc = canvas_with(vec![app_frame("a", vec![make_measure("m1")])]);
    let mut locator = KeptMeasureLocator::new(doc, BTreeSet::from(["a".to_owned()]), true);
    let posted: PostedLog = Rc::new(RefCell::new(Vec::new()));
    let _ = register_dummy_probe(&locator.probes, &posted, "a", "k1");

    // Synchronous ready right after mount before any async tick.
    locator.deliver_event("a", &FrameEvent::Ready { page_key: "k1".to_owned() });
    assert_eq!(posted.borrow().len(), 1);

    let mut moved_title = title_end().rect;
    moved_title.y = 110.0;
    let results = HashMap::from([
        ("m1:from".to_owned(), found_result(&title_end(), moved_title)),
        ("m1:to".to_owned(), found_result(&card_end(), card_end().rect)),
    ]);
    answer_latest_locate(&mut locator, &posted, "a", "k1", results);
    assert_eq!(locator.changes.len(), 1);
}

/// ts: an hmr re-locates 250 ms later, and an end still missing then is looked for once more 500 ms later
#[test]
fn hmr_relocates_after_250ms_and_retries_missing_end_500ms_later() {
    let doc = canvas_with(vec![app_frame("a", vec![make_measure("m1")])]);
    let mut locator = KeptMeasureLocator::new(doc, BTreeSet::from(["a".to_owned()]), true);
    let posted: PostedLog = Rc::new(RefCell::new(Vec::new()));
    let _ = register_dummy_probe(&locator.probes, &posted, "a", "k1");

    locator.deliver_event("a", &FrameEvent::Hmr);
    locator.advance_ms(150.0);
    assert_eq!(posted.borrow().len(), 0, "not before the page settles");

    locator.advance_ms(HMR_SETTLE_MS - 150.0);
    assert_eq!(posted.borrow().len(), 1);
    // First answer misses the card.
    answer_latest_locate(
        &mut locator,
        &posted,
        "a",
        "k1",
        HashMap::from([("m1:from".to_owned(), found_result(&title_end(), title_end().rect))]),
    );
    assert_eq!(locator.changes.len(), 0, "the first miss isn't marked stale");

    locator.advance_ms(300.0);
    assert_eq!(posted.borrow().len(), 1, "the second look waits 500 ms");

    locator.advance_ms(HMR_RETRY_MS - 300.0);
    assert_eq!(posted.borrow().len(), 2);

    let mut moved_card = card_end().rect;
    moved_card.y = 200.0;
    answer_latest_locate(
        &mut locator,
        &posted,
        "a",
        "k1",
        HashMap::from([
            ("m1:from".to_owned(), found_result(&title_end(), title_end().rect)),
            ("m1:to".to_owned(), found_result(&card_end(), moved_card)),
        ]),
    );
    assert_eq!(locator.changes.len(), 1);
    let updated = &locator.changes[0].doc.frames[0].measures.as_ref().expect("measures")[0];
    assert_eq!(updated.state, DesignMeasureState::Ok);
    assert_eq!(updated.gaps, DesignGaps::Apart { horizontal: None, vertical: Some(60) });
}

/// ts: an end the second look still misses marks it stale
#[test]
fn end_still_missing_on_second_look_is_marked_stale() {
    let doc = canvas_with(vec![app_frame("a", vec![make_measure("m1")])]);
    let mut locator = KeptMeasureLocator::new(doc, BTreeSet::from(["a".to_owned()]), true);
    let posted: PostedLog = Rc::new(RefCell::new(Vec::new()));
    let _ = register_dummy_probe(&locator.probes, &posted, "a", "k1");

    locator.deliver_event("a", &FrameEvent::Hmr);
    locator.advance_ms(HMR_SETTLE_MS);
    answer_latest_locate(
        &mut locator,
        &posted,
        "a",
        "k1",
        HashMap::from([("m1:from".to_owned(), found_result(&title_end(), title_end().rect))]),
    );
    locator.advance_ms(HMR_RETRY_MS);
    answer_latest_locate(
        &mut locator,
        &posted,
        "a",
        "k1",
        HashMap::from([("m1:from".to_owned(), found_result(&title_end(), title_end().rect))]),
    );

    assert_eq!(posted.borrow().len(), 2);
    assert_eq!(locator.changes.len(), 1);
    let updated = &locator.changes[0].doc.frames[0].measures.as_ref().expect("measures")[0];
    assert_eq!(updated.state, DesignMeasureState::Stale);
}

/// ts: a reply for an older page key is dropped
#[test]
fn reply_for_older_page_key_is_dropped() {
    let doc = canvas_with(vec![app_frame("a", vec![make_measure("m1")])]);
    let mut locator = KeptMeasureLocator::new(doc, BTreeSet::from(["a".to_owned()]), true);
    let posted: PostedLog = Rc::new(RefCell::new(Vec::new()));
    let _ = register_dummy_probe(&locator.probes, &posted, "a", "k1");

    locator.deliver_event("a", &FrameEvent::Ready { page_key: "k1".to_owned() });
    assert_eq!(posted.borrow().len(), 1);

    let mut moved_title = title_end().rect;
    moved_title.y = 0.0;
    answer_latest_locate(
        &mut locator,
        &posted,
        "a",
        "k0",
        HashMap::from([
            ("m1:from".to_owned(), found_result(&title_end(), moved_title)),
            ("m1:to".to_owned(), found_result(&card_end(), card_end().rect)),
        ]),
    );
    assert_eq!(locator.changes.len(), 0);
}

/// ts: a frame with no measurements posts nothing, and a frame that isn't live isn't asked
#[test]
fn bare_or_non_live_frames_post_nothing() {
    let doc = canvas_with(vec![app_frame("bare", vec![]), app_frame("idle", vec![make_measure("m1")])]);
    let mut locator = KeptMeasureLocator::new(doc, BTreeSet::from(["bare".to_owned()]), true);
    let posted: PostedLog = Rc::new(RefCell::new(Vec::new()));
    let _ = register_dummy_probe(&locator.probes, &posted, "bare", "k1");
    let _ = register_dummy_probe(&locator.probes, &posted, "idle", "k1");

    locator.deliver_event("bare", &FrameEvent::Ready { page_key: "k1".to_owned() });
    locator.deliver_event("idle", &FrameEvent::Ready { page_key: "k1".to_owned() });
    assert!(posted.borrow().is_empty());
}
