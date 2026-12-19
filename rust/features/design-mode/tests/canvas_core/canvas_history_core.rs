//! port-of: renderer/design/canvas-history-core.test.ts

use aiden_design_core::pages::{add_page, delete_page, move_page, rename_page};
use aiden_design_core::schema::{
    DesignAnchorState, DesignCanvas, DesignCanvasLimits, DesignComment, DesignCommentState, DesignFrame,
    DesignFrameKind, DesignPage, empty_design_canvas,
};
use aiden_feature_design_mode::canvas_core::canvas_history::{
    CANVAS_HISTORY_LIMIT, CanvasHistory, TakeInChange, changes_between, keep_unchanged, record, redo, take_in, undo,
};
use pretty_assertions::assert_eq;

fn note(id: &str, x: f64) -> DesignFrame {
    let mut f = DesignFrame::new(id, DesignFrameKind::Note, id, "page-1");
    f.x = x;
    f.w = 200.0;
    f.h = 120.0;
    f.text = Some(id.to_owned());
    f
}

fn state(label: &str) -> DesignCanvas {
    let mut doc = empty_design_canvas();
    doc.frames = vec![note(label, 0.0)];
    doc
}

fn with_frames(frames: Vec<DesignFrame>) -> DesignCanvas {
    let mut doc = empty_design_canvas();
    doc.frames = frames;
    doc
}

fn label_of(doc: Option<&DesignCanvas>) -> Option<&str> {
    doc.and_then(|d| d.frames.first()).map(|f| f.id.as_str())
}

fn page_ids(doc: &DesignCanvas) -> Vec<&str> {
    doc.pages.iter().map(|p| p.id.as_str()).collect()
}

fn frame_ids(doc: &DesignCanvas) -> Vec<&str> {
    doc.frames.iter().map(|f| f.id.as_str()).collect()
}

fn make_comment(id: &str, frame_id: Option<&str>, page_id: &str, created_at: &str) -> DesignComment {
    DesignComment {
        id: id.into(),
        page_id: page_id.into(),
        frame_id: frame_id.map(str::to_owned),
        x: 0.0,
        y: 0.0,
        anchor: None,
        marks: None,
        note: id.into(),
        state: DesignCommentState::Open,
        anchor_state: DesignAnchorState::Anchored,
        created_at: created_at.into(),
        queued: None,
        sent_at: None,
        resolved_at: None,
        reply: None,
        chat_id: None,
    }
}

/// ts: undo walks back through recorded edits and redo walks forward again
#[test]
fn undo_walks_back_through_recorded_edits_and_redo_walks_forward_again() {
    let fresh = CanvasHistory::default();
    let (s0, s1, s2) = (state("s0"), state("s1"), state("s2"));
    let history = record(&fresh, s0, CANVAS_HISTORY_LIMIT);
    let history = record(&history, s1, CANVAS_HISTORY_LIMIT);

    let back = undo(&history, s2).unwrap();
    assert_eq!(label_of(Some(&back.doc)), Some("s1"));
    let back_again = undo(&back.history, back.doc).unwrap();
    assert_eq!(label_of(Some(&back_again.doc)), Some("s0"));
    assert_eq!(undo(&back_again.history, back_again.doc.clone()), None);

    let forward = redo(&back_again.history, back_again.doc).unwrap();
    assert_eq!(label_of(Some(&forward.doc)), Some("s1"));
    let forward_again = redo(&forward.history, forward.doc).unwrap();
    assert_eq!(label_of(Some(&forward_again.doc)), Some("s2"));
    assert_eq!(redo(&forward_again.history, forward_again.doc), None);
}

/// ts: a new edit after an undo clears the redo stack
#[test]
fn a_new_edit_after_an_undo_clears_the_redo_stack() {
    let fresh = CanvasHistory::default();
    let history = record(&record(&fresh, state("s0"), CANVAS_HISTORY_LIMIT), state("s1"), CANVAS_HISTORY_LIMIT);
    let back = undo(&history, state("s2")).unwrap();
    assert_eq!(back.history.future.len(), 1);
    let edited = record(&back.history, back.doc, CANVAS_HISTORY_LIMIT);
    assert!(edited.future.is_empty());
    assert_eq!(redo(&edited, state("s3")), None);
}

/// ts: history keeps the newest 100 states and drops the oldest
#[test]
fn history_keeps_the_newest_100_states_and_drops_the_oldest() {
    let mut history = CanvasHistory::default();
    for index in 0..101 {
        history = record(&history, state(&format!("s{index}")), CANVAS_HISTORY_LIMIT);
    }
    assert_eq!(history.past.len(), 100);
    assert_eq!(label_of(history.past.first().map(|e| &e.doc)), Some("s1"));
    assert_eq!(label_of(history.past.last().map(|e| &e.doc)), Some("s100"));

    let fresh = CanvasHistory::default();
    assert_eq!(record(&fresh, state("a"), 2).past.len(), 1);
    let trimmed = record(&record(&record(&fresh, state("a"), 2), state("b"), 2), state("c"), 2);
    let joined: Vec<&str> = trimmed.past.iter().filter_map(|d| label_of(Some(&d.doc))).collect();
    assert_eq!(joined.join(","), "b,c");
}

/// ts: undoing a page delete brings the page and its frames back, and keeps a frame someone else added meanwhile
#[test]
fn undoing_a_page_delete_brings_the_page_and_its_frames_back_and_keeps_a_frame_added_meanwhile() {
    let with_page = add_page(&state("kept"), "p2", Some("Pricing"), None);
    let mut before = with_page.clone();
    let mut on_p2 = before.frames[0].clone();
    on_p2.id = "on-p2".into();
    on_p2.page_id = "p2".into();
    before.frames.push(on_p2);

    let deleted = delete_page(&before, "p2");
    let mut elsewhere = deleted.clone();
    let mut aiden_note = deleted.frames[0].clone();
    aiden_note.id = "aiden".into();
    elsewhere.frames.push(aiden_note);

    let restored = changes_between(&deleted, &before)(&elsewhere);
    let names: Vec<&str> = restored.pages.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, vec!["Page 1", "Pricing"]);
    let mut ids = frame_ids(&restored);
    ids.sort_unstable();
    assert_eq!(ids, vec!["aiden", "kept", "on-p2"]);
}

/// ts: undoing a frame move keeps a page rename another chat made meanwhile
#[test]
fn undoing_a_frame_move_keeps_a_page_rename_another_chat_made_meanwhile() {
    let two = add_page(&state("a"), "p2", Some("Pricing"), None);
    let mut moved = two.clone();
    moved.frames[0].x = 300.0;
    let renamed_elsewhere = rename_page(&moved, "p2", "Plans");
    let kept = changes_between(&moved, &two)(&renamed_elsewhere);
    let mut expected = renamed_elsewhere.clone();
    expected.frames = two.frames;
    assert_eq!(kept, expected);
}

/// ts: undoing a page edit puts the pages back, and a chat on a page the undo removes moves to the first page
#[test]
fn undoing_a_page_edit_puts_the_pages_back_and_moves_orphaned_chat_claim_to_first_page() {
    let mut two = add_page(&state("a"), "p2", None, None);
    two.chat_pages.insert("chat-1".into(), "p2".into());
    let reordered = move_page(&two, "p2", -1);
    assert_eq!(page_ids(&changes_between(&reordered, &two)(&reordered)), vec!["page-1", "p2"]);

    let mut target = state("a");
    target.chat_pages.insert("chat-1".into(), "p2".into());
    let mut current = two.clone();
    current.chat_pages.insert("chat-2".into(), "p2".into());

    let without_p2 = changes_between(&two, &target)(&current);
    assert_eq!(page_ids(&without_p2), vec!["page-1"]);
    assert_eq!(without_p2.chat_pages.get("chat-1").map(String::as_str), Some("page-1"));
    assert_eq!(without_p2.chat_pages.get("chat-2").map(String::as_str), Some("page-1"));
}

/// ts: a page another writer adds or renames does not stop an undo from bringing back a deleted page, its frames and its comments
#[test]
fn a_page_another_writer_adds_or_renames_does_not_stop_undo_bringing_back_deleted_page() {
    let three = add_page(&add_page(&state("kept"), "P", Some("Pricing"), None), "Q", Some("Plans"), None);
    let mut before = three.clone();
    let mut on_p = before.frames[0].clone();
    on_p.id = "on-p".into();
    on_p.page_id = "P".into();
    before.frames.push(on_p);
    before.comments = vec![make_comment("c", Some("on-p"), "P", "2026-11-23T10:00:00.000Z")];

    let deleted = delete_page(&before, "P");
    let history = record(&CanvasHistory::default(), before, CANVAS_HISTORY_LIMIT);
    let elsewhere =
        keep_unchanged(&deleted, &rename_page(&add_page(&deleted, "R", Some("Roadmap"), None), "Q", "Tiers"));
    let history = take_in(
        &history,
        TakeInChange { before: &deleted, from: &deleted, to: &elsewhere, aiden_turn: None },
        CANVAS_HISTORY_LIMIT,
    );
    let back = undo(&history, elsewhere).unwrap();
    assert_eq!(page_ids(&back.doc), vec!["page-1", "P", "Q", "R"]);
    assert_eq!(back.doc.pages.iter().find(|p| p.id == "Q").map(|p| p.name.as_str()), Some("Tiers"));
    let mut fids = frame_ids(&back.doc);
    fids.sort_unstable();
    assert_eq!(fids, vec!["kept", "on-p"]);
    let cids: Vec<&str> = back.doc.comments.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(cids, vec!["c"]);
}

/// ts: a claim another writer made reaches every kept step, so undoing a page delete brings back the current claim
#[test]
fn a_claim_another_writer_made_reaches_every_kept_step() {
    let mut before = add_page(&add_page(&state("a"), "P", None, None), "Q", None, None);
    before.chat_pages.insert("B".into(), "P".into());
    let deleted = delete_page(&before, "P");
    let history = record(&CanvasHistory::default(), before, CANVAS_HISTORY_LIMIT);
    let mut claimed = deleted.clone();
    claimed.chat_pages.insert("B".into(), "Q".into());
    let history = take_in(
        &history,
        TakeInChange { before: &deleted, from: &deleted, to: &claimed, aiden_turn: None },
        CANVAS_HISTORY_LIMIT,
    );
    let back = undo(&history, claimed).unwrap();
    assert_eq!(page_ids(&back.doc), vec!["page-1", "P", "Q"]);
    assert_eq!(back.doc.chat_pages.get("B").map(String::as_str), Some("Q"));
}

/// ts: a page that exists only in an older step stays in that step after a carry
#[test]
fn a_page_that_exists_only_in_an_older_step_stays_in_that_step_after_a_carry() {
    let from = state("a");
    let to = add_page(&from, "R", Some("Roadmap"), None);
    let step = add_page(&from, "X", Some("Mine"), None);
    let carried = changes_between(&from, &to)(&step);
    assert_eq!(page_ids(&carried), vec!["page-1", "R", "X"]);

    let wide = add_page(&add_page(&add_page(&state("a"), "P1", None, None), "P2", None, None), "P3", None, None);
    let narrowed = delete_page(&delete_page(&wide, "P1"), "P2");
    let restored = changes_between(&narrowed, &wide)(&delete_page(&narrowed, "page-1"));
    assert_eq!(page_ids(&restored), vec!["P1", "P2", "P3"]);
}

/// ts: undoing a comment edit keeps comments someone else changed, and a comment goes with its frame
#[test]
fn undoing_a_comment_edit_keeps_comments_someone_else_changed_and_a_comment_goes_with_its_frame() {
    let mine = make_comment("mine", None, "page-1", "2026-11-05T10:00:00.000Z");
    let pinned = make_comment("pinned", Some("frame"), "page-1", "2026-11-05T10:00:00.000Z");

    let mut before = state("frame");
    before.comments = vec![mine.clone(), pinned.clone()];

    let mut after = before.clone();
    after.comments[0].note = "edited".into();

    let mut meanwhile = after.clone();
    meanwhile.comments[1].state = DesignCommentState::Resolved;

    let undone = changes_between(&after, &before)(&meanwhile);
    assert_eq!(undone.comments.iter().find(|c| c.id == "mine").map(|c| c.note.as_str()), Some("mine"));
    assert_eq!(undone.comments.iter().find(|c| c.id == "pinned").map(|c| c.state), Some(DesignCommentState::Resolved));

    let mut no_frames = before.clone();
    no_frames.frames.clear();
    let removed = changes_between(&before, &no_frames)(&before);
    let remaining_ids: Vec<&str> = removed.comments.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(remaining_ids, vec!["mine"]);
}

/// ts: every change from one reply undoes as one step, and a second reply is a step of its own
#[test]
fn every_change_from_one_reply_undoes_as_one_step_and_a_second_reply_is_a_step_of_its_own() {
    let start = with_frames(vec![note("a", 0.0)]);
    let first = with_frames(vec![note("a", 0.0), note("b", 0.0)]);
    let second = with_frames(vec![note("a", 0.0), note("b", 0.0), note("c", 0.0)]);
    let third = with_frames(vec![note("a", 0.0), note("b", 0.0), note("c", 0.0), note("d", 0.0)]);

    let history = take_in(
        &CanvasHistory::default(),
        TakeInChange { before: &start, from: &start, to: &first, aiden_turn: Some("reply-1") },
        CANVAS_HISTORY_LIMIT,
    );
    let history = take_in(
        &history,
        TakeInChange { before: &first, from: &first, to: &second, aiden_turn: Some("reply-1") },
        CANVAS_HISTORY_LIMIT,
    );
    let history = take_in(
        &history,
        TakeInChange { before: &second, from: &second, to: &third, aiden_turn: Some("reply-2") },
        CANVAS_HISTORY_LIMIT,
    );

    let back = undo(&history, third).unwrap();
    assert_eq!(frame_ids(&back.doc), vec!["a", "b", "c"]);
    let back_again = undo(&back.history, back.doc).unwrap();
    assert_eq!(frame_ids(&back_again.doc), vec!["a"]);
    assert_eq!(undo(&back_again.history, back_again.doc), None);
}

/// ts: a change from another writer is carried into earlier steps rather than becoming a step
#[test]
fn a_change_from_another_writer_is_carried_into_earlier_steps_rather_than_becoming_a_step() {
    let start = with_frames(vec![note("a", 0.0)]);
    let moved = with_frames(vec![note("a", 100.0)]);
    let history = record(&CanvasHistory::default(), start, CANVAS_HISTORY_LIMIT);
    let elsewhere = keep_unchanged(&moved, &with_frames(vec![note("a", 100.0), note("z", 0.0)]));
    let history = take_in(
        &history,
        TakeInChange { before: &moved, from: &moved, to: &elsewhere, aiden_turn: None },
        CANVAS_HISTORY_LIMIT,
    );
    let back = undo(&history, elsewhere).unwrap();
    let pairs: Vec<(&str, f64)> = back.doc.frames.iter().map(|f| (f.id.as_str(), f.x)).collect();
    assert_eq!(pairs, vec![("a", 0.0), ("z", 0.0)]);
    assert_eq!(undo(&back.history, back.doc), None);
}

/// ts: a fetched canvas keeps the objects of frames that did not change, so undo leaves them alone
#[test]
fn a_fetched_canvas_keeps_the_objects_of_frames_that_did_not_change_so_undo_leaves_them_alone() {
    let local = with_frames(vec![note("a", 0.0), note("b", 0.0)]);
    let fetched = with_frames(vec![note("a", 0.0), note("b", 300.0)]);
    let merged = keep_unchanged(&local, &fetched);
    assert_eq!(merged.frames[0], local.frames[0]);
    assert_ne!(merged.frames[1], local.frames[1]);
    assert_eq!(merged.frames[1].x, 300.0);

    let carried = changes_between(&local, &merged)(&with_frames(vec![note("a", 50.0), note("b", 0.0)]));
    let pairs: Vec<(&str, f64)> = carried.frames.iter().map(|f| (f.id.as_str(), f.x)).collect();
    assert_eq!(pairs, vec![("a", 50.0), ("b", 300.0)]);
}

/// ts: a carry that only drops namedFor keeps the rename a redo step holds
#[test]
fn a_carry_that_only_drops_named_for_keeps_the_rename_a_redo_step_holds() {
    let mut base = empty_design_canvas();
    base.pages = vec![
        DesignPage { id: "page-1".into(), name: "Page 1".into(), named_for: None },
        DesignPage { id: "P".into(), name: "Chat A".into(), named_for: Some("chat-a".into()) },
    ];
    let renamed = rename_page(&base, "P", "Bar");
    let back = undo(&record(&CanvasHistory::default(), base.clone(), CANVAS_HISTORY_LIMIT), renamed).unwrap();
    let mut stored = base.clone();
    stored.pages[1].named_for = None;
    let history = take_in(
        &back.history,
        TakeInChange { before: &back.doc, from: &back.doc, to: &stored, aiden_turn: None },
        CANVAS_HISTORY_LIMIT,
    );
    let forward = redo(&history, stored).unwrap();
    assert_eq!(forward.doc.pages[1], DesignPage { id: "P".into(), name: "Bar".into(), named_for: None });
}

/// ts: a carry never takes a step past the page limit: pages only the step has go first
#[test]
fn a_carry_never_takes_a_step_past_the_page_limit() {
    let mut full = empty_design_canvas();
    for index in 2..=DesignCanvasLimits::PAGES {
        full = add_page(&full, &format!("p{index}"), Some(&format!("P{index}")), None);
    }
    let deleted = delete_page(&full, "p100");
    let history = record(&CanvasHistory::default(), full, CANVAS_HISTORY_LIMIT);
    let mut other = add_page(&deleted, "R", Some("Roadmap"), None);
    other.chat_pages.insert("chat-b".into(), "R".into());
    let kept = keep_unchanged(&deleted, &other);
    let history = take_in(
        &history,
        TakeInChange { before: &deleted, from: &deleted, to: &kept, aiden_turn: None },
        CANVAS_HISTORY_LIMIT,
    );
    let back = undo(&history, other).unwrap();
    assert_eq!(back.doc.pages.len(), DesignCanvasLimits::PAGES);
    assert!(back.doc.pages.iter().any(|p| p.id == "R"));
    assert_eq!(back.doc.chat_pages.get("chat-b").map(String::as_str), Some("R"));
}

/// ts: a frame only an older step has, on a page another writer deleted, does not come back on another page
#[test]
fn a_frame_only_an_older_step_has_on_a_deleted_page_does_not_come_back() {
    let two = add_page(&empty_design_canvas(), "Q", Some("Q"), None);
    let mut with_g = two.clone();
    let mut g = note("G", 0.0);
    g.page_id = "Q".into();
    with_g.frames = vec![g];
    let without_g = two;

    let history = record(&CanvasHistory::default(), with_g, CANVAS_HISTORY_LIMIT);
    let other = delete_page(&without_g, "Q");
    let kept = keep_unchanged(&without_g, &other);
    let history = take_in(
        &history,
        TakeInChange { before: &without_g, from: &without_g, to: &kept, aiden_turn: None },
        CANVAS_HISTORY_LIMIT,
    );
    let back = undo(&history, other).unwrap();
    assert_eq!(page_ids(&back.doc), vec!["page-1"]);
    assert!(back.doc.frames.is_empty());
}
