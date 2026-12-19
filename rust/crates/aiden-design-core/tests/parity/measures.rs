//! port-of: renderer/shared/design-canvas/measures.test.ts

use std::collections::HashMap;

use aiden_design_core::app_frame::AppViewport;
use aiden_design_core::comments::{DesignLocateCandidate, DesignLocateResult, DesignPageElement};
use aiden_design_core::inspect_values::DesignGaps;
use aiden_design_core::measures::{
    DesignMeasure, DesignMeasureEnd, DesignMeasureInput, DesignMeasureLimits, DesignMeasureRelation,
    DesignMeasureState, KeepMeasureResult, MeasureLocateItem, apply_measure_locate, keep_measure, measure_label,
    measure_locate_items, measures_on_page, parse_design_measure, remove_measure, unfound_measure_ends,
};
use aiden_design_core::schema::{
    DesignCanvas, DesignFrame, DesignFrameKind, DesignPage, DesignRect, empty_design_canvas,
};
use aiden_json::{Value, json};

fn app(id: &str) -> DesignFrame {
    let mut f = DesignFrame::new(id, DesignFrameKind::App, id, "page-1");
    f.w = 320.0;
    f.h = 200.0;
    f.app_root = Some(".".into());
    f.route = Some("/pricing".into());
    f.viewport = Some(AppViewport { width: 1280, height: 800 });
    f.scale = Some(0.25);
    f
}

fn canvas(frames: Vec<DesignFrame>) -> DesignCanvas {
    let mut doc = empty_design_canvas();
    doc.revision = 1;
    doc.frames = frames;
    doc
}

fn title_end() -> DesignMeasureEnd {
    DesignMeasureEnd {
        selector: "main > h1".into(),
        tag: "h1".into(),
        text: "Pricing".into(),
        rect: DesignRect { x: 100.0, y: 100.0, w: 400.0, h: 40.0 },
    }
}

fn card_end() -> DesignMeasureEnd {
    DesignMeasureEnd {
        selector: "main > section:nth-of-type(1)".into(),
        tag: "section".into(),
        text: "Pro".into(),
        rect: DesignRect { x: 100.0, y: 164.0, w: 400.0, h: 300.0 },
    }
}

fn input_with(from: DesignMeasureEnd, to: DesignMeasureEnd) -> DesignMeasureInput {
    DesignMeasureInput {
        from,
        to,
        relation: DesignMeasureRelation::Apart,
        gaps: DesignGaps::Apart { horizontal: None, vertical: Some(24) },
    }
}

fn measure(id: &str) -> DesignMeasure {
    let inp = input_with(title_end(), card_end());
    DesignMeasure {
        id: id.into(),
        from: inp.from,
        to: inp.to,
        relation: inp.relation,
        gaps: inp.gaps,
        state: DesignMeasureState::Ok,
        created_at: "2026-11-29T00:00:00.000Z".into(),
    }
}

fn found(end: &DesignMeasureEnd, rect: DesignRect, selector_match: bool) -> DesignLocateCandidate {
    DesignLocateCandidate {
        element: DesignPageElement {
            selector: end.selector.clone(),
            tag: end.tag.clone(),
            text: end.text.clone(),
            rect,
            source_path: None,
            comment_id: None,
            html: None,
        },
        selector_match,
    }
}

/// ts: keepMeasure adds one, answers already for the same ends and relation, and full at 20 on a frame and 100 on a page
#[test]
fn keep_measure_adds_dedupes_and_enforces_20_per_frame_and_100_per_page() {
    let inp = input_with(title_end(), card_end());
    let (doc1, res1) = keep_measure(&canvas(vec![app("a")]), "a", &inp, "m1", "2026-11-29T00:00:00.000Z");
    assert_eq!(res1, KeepMeasureResult::Kept);
    assert_eq!(doc1.frames[0].measures, Some(vec![measure("m1")]));

    let (doc_again, res_again) = keep_measure(&doc1, "a", &inp, "m2", "2026-11-29T00:00:01.000Z");
    assert_eq!(res_again, KeepMeasureResult::Already);
    assert_eq!(doc_again, doc1);

    let inside_inp = DesignMeasureInput {
        from: title_end(),
        to: card_end(),
        relation: DesignMeasureRelation::Inside,
        gaps: DesignGaps::Inside { top: 1, right: 1, bottom: 1, left: 1 },
    };
    assert_eq!(keep_measure(&doc1, "a", &inside_inp, "m3", "t").1, KeepMeasureResult::Kept);

    let twenty: Vec<DesignMeasure> = (0..DesignMeasureLimits::PER_FRAME)
        .map(|i| {
            let mut m = measure(&format!("m{i}"));
            m.from.selector = format!("p:nth-of-type({})", i + 1);
            m
        })
        .collect();
    let mut full_frame = app("a");
    full_frame.measures = Some(twenty.clone());
    assert_eq!(keep_measure(&canvas(vec![full_frame]), "a", &inp, "new", "t").1, KeepMeasureResult::FullFrame);

    let mut page_frames: Vec<DesignFrame> = (0..5)
        .map(|fi| {
            let mut f = app(&format!("f{fi}"));
            f.measures = Some(
                twenty
                    .iter()
                    .map(|m| {
                        let mut c = m.clone();
                        c.id = format!("{fi}-{}", m.id);
                        c
                    })
                    .collect(),
            );
            f
        })
        .collect();
    page_frames.push(app("last"));
    let page_full = canvas(page_frames.clone());
    assert_eq!(keep_measure(&page_full, "last", &inp, "new", "t").1, KeepMeasureResult::FullPage);

    let mut other_page = page_full;
    other_page.pages.push(DesignPage { id: "page-2".into(), name: "Page 2".into(), named_for: None });
    other_page.frames[5].page_id = "page-2".into();
    assert_eq!(keep_measure(&other_page, "last", &inp, "new", "t").1, KeepMeasureResult::Kept);
}

/// ts: an end whose tag changed is another end: keeping it again after the old one went stale is kept, not already (S301)
#[test]
fn an_end_whose_tag_changed_is_another_end() {
    let heading =
        DesignMeasureEnd { selector: "#hero".into(), tag: "h1".into(), text: "Pricing".into(), rect: title_end().rect };
    let (doc1, res1) = keep_measure(&canvas(vec![app("a")]), "a", &input_with(heading.clone(), card_end()), "m1", "t");
    assert_eq!(res1, KeepMeasureResult::Kept);

    let mut h2_heading = heading.clone();
    h2_heading.tag = "h2".into();
    let results = HashMap::from([
        (
            "m1:from".to_owned(),
            DesignLocateResult { by_id: None, candidates: vec![found(&h2_heading, heading.rect, true)] },
        ),
        (
            "m1:to".to_owned(),
            DesignLocateResult { by_id: None, candidates: vec![found(&card_end(), card_end().rect, true)] },
        ),
    ]);
    let stale = apply_measure_locate(&doc1.frames[0], &results, false).unwrap();
    assert_eq!(stale[0].state, DesignMeasureState::Stale);

    let mut with_stale = doc1;
    with_stale.frames[0].measures = Some(stale);
    let (again_doc, again_res) = keep_measure(&with_stale, "a", &input_with(h2_heading.clone(), card_end()), "m2", "t");
    assert_eq!(again_res, KeepMeasureResult::Kept);
    let summary: Vec<(&str, &str, DesignMeasureState)> = again_doc.frames[0]
        .measures
        .as_ref()
        .unwrap()
        .iter()
        .map(|m| (m.id.as_str(), m.from.tag.as_str(), m.state))
        .collect();
    assert_eq!(summary, vec![("m1", "h1", DesignMeasureState::Stale), ("m2", "h2", DesignMeasureState::Ok)]);
    assert_eq!(
        keep_measure(&again_doc, "a", &input_with(h2_heading, card_end()), "m3", "t").1,
        KeepMeasureResult::Already
    );
}

/// ts: only app and file frames keep measurements
#[test]
fn only_app_and_file_frames_keep_measurements() {
    let mut note = DesignFrame::new("n", DesignFrameKind::Note, "n", "page-1");
    note.w = 10.0;
    note.h = 10.0;
    let (doc, res) = keep_measure(&canvas(vec![note]), "n", &input_with(title_end(), card_end()), "m1", "t");
    assert_ne!(res, KeepMeasureResult::Kept);
    assert_eq!(doc.frames[0].measures, None);
}

/// ts: removeMeasure takes out only that one
#[test]
fn remove_measure_takes_out_only_that_one() {
    let mut m2 = measure("m2");
    m2.relation = DesignMeasureRelation::Inside;
    let mut a = app("a");
    a.measures = Some(vec![measure("m1"), m2]);
    let mut b = app("b");
    b.measures = Some(vec![measure("m1")]);
    let doc = canvas(vec![a, b]);
    let next = remove_measure(&doc, "a", "m1");
    assert_eq!(next.frames[0].measures.as_ref().unwrap().iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), vec!["m2"]);
    assert_eq!(next.frames[1].measures.as_ref().unwrap().iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), vec!["m1"]);
    assert_eq!(remove_measure(&next, "a", "m2").frames[0].measures, None);
    assert_eq!(remove_measure(&doc, "a", "nope"), doc);
}

/// ts: applyMeasureLocate with both ends found by selector and tag updates rects and recomputes the gaps
#[test]
fn apply_measure_locate_updates_rects_and_recomputes_gaps() {
    let mut frame = app("a");
    frame.measures = Some(vec![measure("m1")]);
    assert_eq!(
        measure_locate_items(&frame),
        vec![
            MeasureLocateItem {
                comment_id: "m1:from".into(),
                selector: title_end().selector,
                text: title_end().text,
                tag: "h1".into(),
            },
            MeasureLocateItem {
                comment_id: "m1:to".into(),
                selector: card_end().selector,
                text: card_end().text,
                tag: "section".into(),
            },
        ]
    );
    let results = HashMap::from([
        (
            "m1:from".to_owned(),
            DesignLocateResult {
                by_id: None,
                candidates: vec![found(&title_end(), DesignRect { x: 100.0, y: 110.0, w: 400.0, h: 40.0 }, true)],
            },
        ),
        (
            "m1:to".to_owned(),
            DesignLocateResult {
                by_id: None,
                candidates: vec![found(&card_end(), DesignRect { x: 120.0, y: 204.0, w: 380.0, h: 300.0 }, true)],
            },
        ),
    ]);
    let next = apply_measure_locate(&frame, &results, false).unwrap();
    assert_eq!(next[0].from.rect, DesignRect { x: 100.0, y: 110.0, w: 400.0, h: 40.0 });
    assert_eq!(next[0].to.rect, DesignRect { x: 120.0, y: 204.0, w: 380.0, h: 300.0 });
    assert_eq!(next[0].gaps, DesignGaps::Apart { horizontal: None, vertical: Some(54) });
    assert_eq!(next[0].state, DesignMeasureState::Ok);
}

/// ts: a fuzzy or missing end marks it stale and keeps the last rects and gaps
#[test]
fn a_fuzzy_or_missing_end_marks_it_stale_and_keeps_last_rects_and_gaps() {
    let mut m2 = measure("m2");
    m2.from.selector = "h2".into();
    let mut frame = app("a");
    frame.measures = Some(vec![measure("m1"), m2]);
    let mut fuzzy = found(&card_end(), DesignRect { x: 0.0, y: 0.0, w: 10.0, h: 10.0 }, false);
    fuzzy.element.selector = "div > section".into();
    let results = HashMap::from([
        (
            "m1:from".to_owned(),
            DesignLocateResult {
                by_id: None,
                candidates: vec![found(&title_end(), DesignRect { x: 1.0, y: 1.0, w: 1.0, h: 1.0 }, true)],
            },
        ),
        ("m1:to".to_owned(), DesignLocateResult { by_id: None, candidates: vec![fuzzy] }),
        (
            "m2:to".to_owned(),
            DesignLocateResult { by_id: None, candidates: vec![found(&card_end(), card_end().rect, true)] },
        ),
    ]);
    let next = apply_measure_locate(&frame, &results, false).unwrap();
    for entry in &next {
        assert_eq!(entry.state, DesignMeasureState::Stale);
        assert_eq!(entry.from.rect, title_end().rect);
        assert_eq!(entry.gaps, DesignGaps::Apart { horizontal: None, vertical: Some(24) });
    }
    let partial = HashMap::from([(
        "m1:from".to_owned(),
        DesignLocateResult { by_id: None, candidates: vec![found(&title_end(), title_end().rect, true)] },
    )]);
    assert_eq!(unfound_measure_ends(&frame, &partial), 3);
}

/// ts: with keepUnfound, a measurement with an end not found yet is left as it was
#[test]
fn with_keep_unfound_a_measurement_with_an_unfound_end_is_left_as_it_was() {
    let mut frame = app("a");
    frame.measures = Some(vec![measure("m1")]);
    let partial = HashMap::from([(
        "m1:from".to_owned(),
        DesignLocateResult { by_id: None, candidates: vec![found(&title_end(), title_end().rect, true)] },
    )]);
    assert_eq!(apply_measure_locate(&frame, &partial, true), None);
}

/// ts: a byId match from the page, with no matching selector candidate, still marks it stale
#[test]
fn a_by_id_match_with_no_selector_candidate_marks_it_stale() {
    let mut frame = app("a");
    frame.measures = Some(vec![measure("m1")]);
    let results = HashMap::from([
        (
            "m1:from".to_owned(),
            DesignLocateResult {
                by_id: Some(found(&title_end(), DesignRect { x: 0.0, y: 0.0, w: 1.0, h: 1.0 }, false).element),
                candidates: vec![],
            },
        ),
        (
            "m1:to".to_owned(),
            DesignLocateResult { by_id: Some(found(&card_end(), card_end().rect, false).element), candidates: vec![] },
        ),
    ]);
    let next = apply_measure_locate(&frame, &results, false).unwrap();
    assert_eq!(next[0].state, DesignMeasureState::Stale);
    assert_eq!(next[0].from.rect, title_end().rect);
}

/// ts: a stale one found again is ok
#[test]
fn a_stale_one_found_again_is_ok() {
    let mut m = measure("m1");
    m.state = DesignMeasureState::Stale;
    let mut frame = app("a");
    frame.measures = Some(vec![m]);
    let results = HashMap::from([
        (
            "m1:from".to_owned(),
            DesignLocateResult { by_id: None, candidates: vec![found(&title_end(), title_end().rect, true)] },
        ),
        (
            "m1:to".to_owned(),
            DesignLocateResult { by_id: None, candidates: vec![found(&card_end(), card_end().rect, true)] },
        ),
    ]);
    let next = apply_measure_locate(&frame, &results, false).unwrap();
    assert_eq!(next[0].state, DesignMeasureState::Ok);
}

/// ts: nothing changed returns null
#[test]
fn nothing_changed_returns_null() {
    let mut frame = app("a");
    frame.measures = Some(vec![measure("m1")]);
    let results = HashMap::from([
        (
            "m1:from".to_owned(),
            DesignLocateResult { by_id: None, candidates: vec![found(&title_end(), title_end().rect, true)] },
        ),
        (
            "m1:to".to_owned(),
            DesignLocateResult { by_id: None, candidates: vec![found(&card_end(), card_end().rect, true)] },
        ),
    ]);
    assert_eq!(apply_measure_locate(&frame, &results, false), None);

    let mut m = measure("m1");
    m.state = DesignMeasureState::Stale;
    let mut stale = app("a");
    stale.measures = Some(vec![m]);
    assert_eq!(apply_measure_locate(&stale, &HashMap::new(), false), None);
    assert_eq!(apply_measure_locate(&app("b"), &HashMap::new(), false), None);
}

/// ts: measuresOnPage lists the page's measures as JSON-safe values, at most 100, with stale: true only when stale
#[test]
fn measures_on_page_lists_json_safe_values_capped_at_100() {
    let twenty = |prefix: &str| -> Vec<DesignMeasure> {
        (0..20)
            .map(|i| {
                let mut m = measure(&format!("{prefix}-{i}"));
                if i == 0 {
                    m.state = DesignMeasureState::Stale;
                }
                m
            })
            .collect()
    };
    let mut frames: Vec<DesignFrame> = (0..6)
        .map(|i| {
            let id = format!("f{i}");
            let mut f = app(&id);
            f.measures = Some(twenty(&id));
            f
        })
        .collect();
    let mut elsewhere = app("elsewhere");
    elsewhere.page_id = "page-2".into();
    elsewhere.measures = Some(vec![measure("x")]);
    frames.push(elsewhere);

    let doc = canvas(frames);
    let listed = measures_on_page(&doc, "page-1");
    assert_eq!(listed.len(), 100);
    let serialized = aiden_json::to_string(&Value::Array(listed.clone()));
    assert_eq!(aiden_json::parse(&serialized).unwrap(), Value::Array(listed.clone()));
    assert_eq!(
        listed[0],
        json!({
            "id": "f0-0",
            "frameId": "f0",
            "from": {"selector": "main > h1", "tag": "h1", "text": "Pricing"},
            "to": {"selector": "main > section:nth-of-type(1)", "tag": "section", "text": "Pro"},
            "relation": "apart",
            "gaps": {"horizontal": null, "vertical": 24},
            "stale": true
        })
    );
    assert!(listed[1].as_object().unwrap().get("stale").is_none());
    assert!(!listed.iter().any(|v| v.as_object().unwrap().get("frameId").and_then(Value::as_str) == Some("elsewhere")));
}

/// ts: measureLabel says the distances and both ends
#[test]
fn measure_label_says_the_distances_and_both_ends() {
    assert_eq!(
        measure_label(&measure("m1")),
        "Measurement: 24 px apart vertically, from h1 \"Pricing\" to section \"Pro\""
    );
    let mut m2 = measure("m2");
    m2.relation = DesignMeasureRelation::Inside;
    m2.gaps = DesignGaps::Inside { top: 16, right: 8, bottom: -4, left: 8 };
    m2.state = DesignMeasureState::Stale;
    assert_eq!(
        measure_label(&m2),
        "Measurement: inside, 16 px top, 8 px right, −4 px bottom, 8 px left, from h1 \"Pricing\" to section \"Pro\", not found"
    );
    let mut m3 = measure("m3");
    m3.gaps = DesignGaps::Apart { horizontal: Some(12), vertical: Some(24) };
    assert_eq!(
        measure_label(&m3),
        "Measurement: 24 px apart vertically and 12 px horizontally, from h1 \"Pricing\" to section \"Pro\""
    );
}

// rust-only: JSON null `text` on a measurement end is treated as "" (matching TS `value.text ?? ""`)
#[test]
fn parse_design_measure_treats_null_text_as_empty_string() {
    let raw = json!({
        "id": "m-null-text",
        "from": { "selector": "main > h1", "tag": "h1", "text": null, "rect": { "x": 10, "y": 20, "w": 100, "h": 30 } },
        "to": { "selector": "main > p", "tag": "p", "text": null, "rect": { "x": 10, "y": 70, "w": 100, "h": 20 } },
        "relation": "apart",
        "gaps": { "kind": "apart", "horizontal": null, "vertical": 20 },
        "createdAt": "2026-12-04T12:00:00.000Z"
    });
    let parsed = parse_design_measure(Some(&raw)).expect("null text should parse as empty string");
    assert_eq!(parsed.from.text, "");
    assert_eq!(parsed.to.text, "");
}
