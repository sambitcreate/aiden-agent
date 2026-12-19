//! port-of: renderer/design/handoff-chips.test.ts

use std::collections::HashMap;

use aiden_design_core::app_frame::AppViewport;
use aiden_design_core::element_chips::{
    ChipFrameKind, DesignChip, DesignElementChip, HandoffCommentState, HandoffReadyState, design_chip_detail,
    design_elements_block,
};
use aiden_design_core::ready_for_dev::{ReadyForDevStaleReason, create_ready_for_dev, parse_iso_timestamp_ms};
use aiden_design_core::schema::{
    DESIGN_FIRST_PAGE_ID, DesignAnchorState, DesignAuthor, DesignCanvas, DesignColorScheme, DesignComment,
    DesignCommentState, DesignFrame, DesignFrameKind, empty_design_canvas,
};
use aiden_feature_design_mode::canvas_core::element_chip_store::{AddChipOutcome, ElementChipStore};
use aiden_feature_design_mode::canvas_core::handoff_chips::{HandoffChipOutcome, add_handoff_chip};
use pretty_assertions::assert_eq;

fn app(id: &str, route: &str) -> DesignFrame {
    let mut f = DesignFrame::new(id, DesignFrameKind::App, "Pricing", DESIGN_FIRST_PAGE_ID);
    f.w = 320.0;
    f.h = 236.0;
    f.created_by = DesignAuthor::Aiden;
    f.app_root = Some("web".into());
    f.route = Some(route.into());
    f.viewport = Some(AppViewport { width: 1280, height: 800 });
    f.scale = Some(0.25);
    f
}

fn component_card(id: &str) -> DesignFrame {
    let mut f = DesignFrame::new(id, DesignFrameKind::Component, "Primary Button", DESIGN_FIRST_PAGE_ID);
    f.w = 400.0;
    f.h = 276.0;
    f.app_root = Some("web".into());
    f.component_file = Some("src/Button.canvas.tsx".into());
    f.export_name = Some("Primary".into());
    f.viewport = Some(AppViewport { width: 400, height: 240 });
    f.scale = Some(1.0);
    f
}

fn file_frame(id: &str) -> DesignFrame {
    let mut f = DesignFrame::new(id, DesignFrameKind::File, "Landing", DESIGN_FIRST_PAGE_ID);
    f.w = 640.0;
    f.h = 480.0;
    f.path = Some("design/landing.html".into());
    f.design_width = Some(1280);
    f.dark = Some(true);
    f
}

fn comment(
    id: &str,
    frame_id: &str,
    state: DesignCommentState,
    created_at: &str,
    note: &str,
    owner_chat_id: &str,
) -> DesignComment {
    DesignComment {
        id: id.into(),
        page_id: DESIGN_FIRST_PAGE_ID.into(),
        frame_id: Some(frame_id.into()),
        x: 0.5,
        y: 0.5,
        anchor: None,
        marks: None,
        note: note.into(),
        state,
        anchor_state: DesignAnchorState::Anchored,
        created_at: created_at.into(),
        queued: None,
        sent_at: None,
        resolved_at: None,
        reply: None,
        chat_id: Some(owner_chat_id.into()),
    }
}

/// ts: addHandoffChip builds app, component, and file chips with ready status, DESIGN.md flag, and unresolved comments
#[test]
fn add_handoff_chip_builds_app_component_and_file_chips() {
    let store = ElementChipStore::new();
    let chat_id = "handoff-1";
    let base_app = app("a1", "/pricing");
    let mut stamped_app = base_app.clone();
    stamped_app.ready_for_dev = Some(create_ready_for_dev(&base_app, DesignAuthor::Person, "2026-12-04T12:00:00.000Z"));
    let mut styles = DesignFrame::new("s1", DesignFrameKind::Styles, "Styles", DESIGN_FIRST_PAGE_ID);
    styles.w = 480.0;
    styles.h = 360.0;
    styles.created_by = DesignAuthor::Aiden;
    styles.app_root = Some("web".into());

    let mut doc = empty_design_canvas();
    doc.frames = vec![stamped_app, styles, component_card("c1"), file_frame("f1")];
    doc.comments = vec![
        comment("cm-old", "a1", DesignCommentState::Open, "2026-12-04T10:00:00.000Z", "Older open note", chat_id),
        comment("cm-new", "a1", DesignCommentState::Sent, "2026-12-04T11:00:00.000Z", "Newer sent note", chat_id),
        comment("cm-done", "a1", DesignCommentState::Resolved, "2026-12-04T11:30:00.000Z", "Resolved note", chat_id),
    ];

    let mut said: Vec<String> = Vec::new();
    let mut toasts: Vec<String> = Vec::new();
    assert_eq!(
        add_handoff_chip(
            &store,
            chat_id,
            "ws",
            &doc,
            "a1",
            parse_iso_timestamp_ms("2026-12-04T12:05:00.000Z"),
            &mut |s| said.push(s.into()),
            &mut |s| toasts.push(s.into()),
        ),
        HandoffChipOutcome::Added
    );
    let DesignChip::Handoff(first) = &store.peek(chat_id).unwrap().chips[0] else {
        panic!("expected handoff chip");
    };
    assert_eq!(first.frame_kind, ChipFrameKind::App);
    assert_eq!(first.route.as_deref(), Some("/pricing"));
    assert_eq!(first.has_styles_frame, Some(true));
    assert_eq!(first.ready_state, HandoffReadyState::Stale);
    assert_eq!(
        first.stale_reasons,
        Some(vec![ReadyForDevStaleReason::CodeSaved, ReadyForDevStaleReason::OpenComments])
    );
    let comments_summary: Vec<(&str, HandoffCommentState, &str)> =
        first.comments.as_ref().unwrap().iter().map(|e| (e.comment_id.as_str(), e.state, e.note.as_str())).collect();
    assert_eq!(
        comments_summary,
        vec![
            ("cm-new", HandoffCommentState::Sent, "Newer sent note"),
            ("cm-old", HandoffCommentState::Open, "Older open note"),
        ]
    );

    assert_eq!(
        add_handoff_chip(&store, chat_id, "ws", &doc, "c1", None, &mut |s| said.push(s.into()), &mut |s| toasts
            .push(s.into()),),
        HandoffChipOutcome::Added
    );
    let DesignChip::Handoff(second) = &store.peek(chat_id).unwrap().chips[1] else {
        panic!("expected handoff chip");
    };
    assert_eq!(second.frame_kind, ChipFrameKind::Component);
    assert_eq!(second.component_file.as_deref(), Some("src/Button.canvas.tsx"));
    assert_eq!(second.export_name.as_deref(), Some("Primary"));
    assert_eq!(second.ready_state, HandoffReadyState::Draft);
    assert_eq!(second.has_styles_frame, Some(true));

    assert_eq!(
        add_handoff_chip(&store, chat_id, "ws", &doc, "f1", None, &mut |s| said.push(s.into()), &mut |s| toasts
            .push(s.into()),),
        HandoffChipOutcome::Added
    );
    let DesignChip::Handoff(third) = &store.peek(chat_id).unwrap().chips[2] else {
        panic!("expected handoff chip");
    };
    assert_eq!(third.frame_kind, ChipFrameKind::File);
    assert_eq!(third.file.as_deref(), Some("design/landing.html"));
    assert_eq!(third.design_width, Some(1280));
    assert_eq!(third.look, DesignColorScheme::Dark);
    assert_eq!(third.has_styles_frame, None);
}

/// ts: re-clicking Implement & open PR refreshes the same frame's chip in place, even at the 8-chip cap
#[test]
fn re_clicking_implement_and_open_pr_refreshes_the_same_frames_chip_in_place_even_at_cap() {
    let store = ElementChipStore::new();
    let chat_id = "handoff-2";
    let base_app = app("a1", "/pricing");
    let mut doc_draft = empty_design_canvas();
    doc_draft.frames = vec![base_app.clone(), app("a2", "/about")];

    let mut said: Vec<String> = Vec::new();
    let mut toasts: Vec<String> = Vec::new();
    assert_eq!(
        add_handoff_chip(&store, chat_id, "ws", &doc_draft, "a1", None, &mut |s| said.push(s.into()), &mut |s| toasts
            .push(s.into()),),
        HandoffChipOutcome::Added
    );
    let DesignChip::Handoff(h) = &store.peek(chat_id).unwrap().chips[0] else {
        panic!("expected handoff");
    };
    assert_eq!(h.ready_state, HandoffReadyState::Draft);

    for index in 1..8 {
        let elem = DesignChip::Element(DesignElementChip {
            id: format!("e-{index}"),
            frame_id: "a1".into(),
            frame_title: "Pricing".into(),
            frame_kind: ChipFrameKind::App,
            route: Some("/pricing".into()),
            component_file: None,
            export_name: None,
            file: None,
            viewport: None,
            design_width: None,
            look: DesignColorScheme::Light,
            component: None,
            owners: vec![],
            source: None,
            selector: format!("#el-{index}"),
            tag: "div".into(),
            text: String::new(),
        });
        assert_eq!(store.add(chat_id, "ws", elem, None, None), AddChipOutcome::Added);
    }
    assert_eq!(store.peek(chat_id).unwrap().chips.len(), 8);

    assert_eq!(
        add_handoff_chip(&store, chat_id, "ws", &doc_draft, "a2", None, &mut |s| said.push(s.into()), &mut |s| toasts
            .push(s.into()),),
        HandoffChipOutcome::Full
    );
    assert_eq!(toasts.len(), 1);

    let mut ready_app = base_app.clone();
    ready_app.ready_for_dev = Some(create_ready_for_dev(&base_app, DesignAuthor::Person, "2026-12-04T12:00:00.000Z"));
    let mut doc_ready = empty_design_canvas();
    doc_ready.frames = vec![ready_app];
    assert_eq!(
        add_handoff_chip(&store, chat_id, "ws", &doc_ready, "a1", None, &mut |s| said.push(s.into()), &mut |s| toasts
            .push(s.into()),),
        HandoffChipOutcome::Replaced
    );
    assert_eq!(store.peek(chat_id).unwrap().chips.len(), 8);
    let DesignChip::Handoff(updated) = &store.peek(chat_id).unwrap().chips[0] else {
        panic!("expected handoff");
    };
    assert_eq!(updated.ready_state, HandoffReadyState::Ready);
}

/// ts: addHandoffChip refuses ineligible frames, preserves true unresolved count past 10, and never splits surrogate pairs
#[test]
fn add_handoff_chip_refuses_ineligible_frames_preserves_true_unresolved_count_and_never_splits_surrogates() {
    let store = ElementChipStore::new();
    let chat_id = "handoff-3";
    let mut note = DesignFrame::new("n1", DesignFrameKind::Note, "Note", DESIGN_FIRST_PAGE_ID);
    note.text = Some("hi".into());
    note.w = 200.0;
    note.h = 100.0;
    let base_app = app("a1", "/pricing");
    let mut stamped_app = base_app.clone();
    stamped_app.ready_for_dev = Some(create_ready_for_dev(&base_app, DesignAuthor::Person, "2026-12-04T12:00:00.000Z"));

    let many_comments: Vec<DesignComment> = (0..14)
        .map(|index| {
            let text = if index == 13 { format!("{}😀tail", "a".repeat(239)) } else { format!("Note {index}") };
            comment(
                &format!("cm-{index}"),
                "a1",
                if index % 2 == 0 { DesignCommentState::Open } else { DesignCommentState::Sent },
                &format!("2026-12-04T12:{index:02}:00.000Z"),
                &text,
                chat_id,
            )
        })
        .collect();

    let mut doc = empty_design_canvas();
    doc.frames = vec![note, app("bad", "pricing-no-slash"), stamped_app];
    doc.comments = many_comments;

    let mut said: Vec<String> = Vec::new();
    let mut toasts: Vec<String> = Vec::new();
    assert_eq!(
        add_handoff_chip(&store, chat_id, "ws", &doc, "n1", None, &mut |s| said.push(s.into()), &mut |s| toasts
            .push(s.into())),
        HandoffChipOutcome::NotFound
    );
    assert_eq!(
        add_handoff_chip(&store, chat_id, "ws", &doc, "bad", None, &mut |s| said.push(s.into()), &mut |s| toasts
            .push(s.into())),
        HandoffChipOutcome::NotFound
    );
    assert_eq!(
        add_handoff_chip(&store, chat_id, "ws", &doc, "missing", None, &mut |s| said.push(s.into()), &mut |s| toasts
            .push(s.into())),
        HandoffChipOutcome::NotFound
    );

    assert_eq!(
        add_handoff_chip(&store, chat_id, "ws", &doc, "a1", None, &mut |s| said.push(s.into()), &mut |s| toasts
            .push(s.into())),
        HandoffChipOutcome::Added
    );
    let chip = &store.peek(chat_id).unwrap().chips[0];
    let DesignChip::Handoff(h) = chip else {
        panic!("expected handoff chip");
    };
    assert_eq!(h.comments.as_ref().unwrap().len(), 10);
    assert_eq!(h.unresolved_comments, Some(14));
    let detail = design_chip_detail(chip);
    assert!(detail.contains("14 unresolved comments"), "detail: {detail}");
    assert!(detail.contains("14 comments"), "detail: {detail}");
    assert_eq!(h.comments.as_ref().unwrap()[0].note, "a".repeat(239));

    let block = design_elements_block(std::slice::from_ref(chip), &HashMap::new());
    let start = block.find("\n[").unwrap() + 1;
    let end = block.rfind("\n</attached-design-elements>").unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&block[start..end]).unwrap();
    assert_eq!(parsed[0]["unresolvedComments"].as_u64(), Some(14));
    assert_eq!(parsed[0]["comments"].as_array().unwrap().len(), 10);
}

/// ts: H8: handoff comments strictly follow per-chat ownership when two chats share a frame
#[test]
fn handoff_comments_strictly_follow_per_chat_ownership_when_two_chats_share_a_frame() {
    let store = ElementChipStore::new();
    let chat_a = "handoff-a";
    let chat_b = "handoff-b";
    let chat_clean = "handoff-clean";

    let base_app = app("a1", "/pricing");
    let mut stamped_app = base_app.clone();
    stamped_app.ready_for_dev = Some(create_ready_for_dev(&base_app, DesignAuthor::Person, "2026-12-04T12:00:00.000Z"));
    let mut doc: DesignCanvas = empty_design_canvas();
    doc.frames = vec![stamped_app];
    doc.comments = vec![
        comment("c-a1", "a1", DesignCommentState::Open, "2026-12-04T12:01:00.000Z", "Chat A secret note", chat_a),
        comment("c-a2", "a1", DesignCommentState::Sent, "2026-12-04T12:02:00.000Z", "Chat A sent note", chat_a),
        comment("c-b1", "a1", DesignCommentState::Open, "2026-12-04T12:03:00.000Z", "Chat B private note", chat_b),
    ];

    let mut noop = |_: &str| {};
    let mut noop2 = |_: &str| {};
    assert_eq!(
        add_handoff_chip(&store, chat_a, "ws", &doc, "a1", None, &mut noop, &mut noop2),
        HandoffChipOutcome::Added
    );
    let DesignChip::Handoff(chip_a) = &store.peek(chat_a).unwrap().chips[0] else {
        panic!("expected handoff chip");
    };
    assert_eq!(chip_a.ready_state, HandoffReadyState::Stale);
    assert_eq!(chip_a.stale_reasons, Some(vec![ReadyForDevStaleReason::OpenComments]));
    assert_eq!(chip_a.unresolved_comments, Some(2));
    let a_ids: Vec<&str> = chip_a.comments.as_ref().unwrap().iter().map(|c| c.comment_id.as_str()).collect();
    assert_eq!(a_ids, vec!["c-a2", "c-a1"]);

    assert_eq!(
        add_handoff_chip(&store, chat_b, "ws", &doc, "a1", None, &mut noop, &mut noop2),
        HandoffChipOutcome::Added
    );
    let DesignChip::Handoff(chip_b) = &store.peek(chat_b).unwrap().chips[0] else {
        panic!("expected handoff chip");
    };
    assert_eq!(chip_b.unresolved_comments, Some(1));
    let b_ids: Vec<&str> = chip_b.comments.as_ref().unwrap().iter().map(|c| c.comment_id.as_str()).collect();
    assert_eq!(b_ids, vec!["c-b1"]);

    assert_eq!(
        add_handoff_chip(&store, chat_clean, "ws", &doc, "a1", None, &mut noop, &mut noop2),
        HandoffChipOutcome::Added
    );
    let DesignChip::Handoff(chip_c) = &store.peek(chat_clean).unwrap().chips[0] else {
        panic!("expected handoff chip");
    };
    assert_eq!(chip_c.ready_state, HandoffReadyState::Ready);
    assert_eq!(chip_c.stale_reasons, None);
    assert_eq!(chip_c.unresolved_comments, None);
    assert_eq!(chip_c.comments, None);
}
