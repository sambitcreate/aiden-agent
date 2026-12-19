//! port-of: renderer/shared/design-canvas/chat-pages.test.ts

use std::collections::HashSet;

use aiden_design_core::chat_pages::{
    ChatPagesFullError, DeletedPage, add_chat_page, apply_stored_claims, chats_on_page, claim_page, deleted_claims,
    follow_chat_title, forget_chat_move, forget_chat_on_canvas, landed_page_id, merge_saved_chat_pages,
    unique_page_name, with_lazy_claim,
};
use aiden_design_core::pages::{add_page, delete_page};
use aiden_design_core::schema::{
    DesignAnchorState, DesignAuthor, DesignCanvas, DesignCanvasLimits, DesignComment, DesignCommentState,
    DesignConnectorEnd, DesignFrame, DesignFrameKind, DesignPage, empty_design_canvas,
};
use indexmap::IndexMap;
use pretty_assertions::assert_eq;

fn note(id: &str, page_id: &str) -> DesignFrame {
    let mut f = DesignFrame::new(id, DesignFrameKind::Note, id, page_id);
    f.w = 200.0;
    f.h = 120.0;
    f.created_by = DesignAuthor::Person;
    f.text = Some(id.to_owned());
    f
}

fn artifact(id: &str, page_id: &str, chat_id: &str) -> DesignFrame {
    let mut f = DesignFrame::new(id, DesignFrameKind::Artifact, id, page_id);
    f.x = 300.0;
    f.w = 200.0;
    f.h = 120.0;
    f.created_by = DesignAuthor::Aiden;
    f.media_id = Some(format!("m-{id}"));
    f.chat_id = Some(chat_id.to_owned());
    f
}

fn comment(id: &str, page_id: &str, frame_id: Option<&str>, chat_id: Option<&str>) -> DesignComment {
    DesignComment {
        id: id.to_owned(),
        frame_id: frame_id.map(str::to_owned),
        page_id: page_id.to_owned(),
        chat_id: chat_id.map(str::to_owned),
        x: 0.0,
        y: 0.0,
        note: id.to_owned(),
        state: DesignCommentState::Open,
        queued: None,
        sent_at: None,
        anchor: None,
        anchor_state: DesignAnchorState::Anchored,
        marks: None,
        reply: None,
        created_at: "2026-11-23T10:00:00.000Z".into(),
        resolved_at: None,
    }
}

fn canvas(page_ids: &[&str]) -> DesignCanvas {
    let mut doc = empty_design_canvas();
    for id in page_ids {
        doc = add_page(&doc, id, Some(&id.to_uppercase()), None);
    }
    doc
}

fn cp(pairs: &[(&str, &str)]) -> IndexMap<String, String> {
    pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()
}

fn names(doc: &DesignCanvas) -> Vec<&str> {
    doc.pages.iter().map(|p| p.name.as_str()).collect()
}

fn page_of<'a>(doc: &'a DesignCanvas, id: &str) -> Option<&'a DesignPage> {
    doc.pages.iter().find(|p| p.id == id)
}

/// ts: uniquePageName adds the lowest free number and cuts the base so the name stays within 60 characters
#[test]
fn unique_page_name_lowest_free_and_clipped() {
    let mut doc = canvas(&[]);
    assert_eq!(unique_page_name(&doc.pages, "  Northwind   landing  ", None), "Northwind landing");
    assert_eq!(unique_page_name(&doc.pages, "   ", None), "Chat");
    assert_eq!(unique_page_name(&doc.pages, "page 1", None), "page 1 2");
    doc = add_page(&add_page(&doc, "p2", Some("Pricing"), None), "p3", Some("pricing 2"), None);
    assert_eq!(unique_page_name(&doc.pages, "Pricing", None), "Pricing 3");

    let long = "x".repeat(80);
    let cut = unique_page_name(&doc.pages, &long, None);
    assert_eq!(cut, "x".repeat(DesignCanvasLimits::PAGE_NAME_CHARS));
    doc = add_page(&doc, "p4", Some(&cut), None);
    let numbered = unique_page_name(&doc.pages, &long, None);
    assert_eq!(numbered.len(), DesignCanvasLimits::PAGE_NAME_CHARS);
    assert!(numbered.ends_with(" 2"), "{numbered}");
}

/// ts: uniquePageName ignores the page being renamed
#[test]
fn unique_page_name_ignores_renamed_page() {
    let doc = add_page(&canvas(&[]), "p2", Some("Pricing"), None);
    assert_eq!(unique_page_name(&doc.pages, "Pricing", Some("p2")), "Pricing");
    assert_eq!(unique_page_name(&doc.pages, "Pricing", None), "Pricing 2");
}

/// ts: addChatPage adds a named page after the given page, marks it and claims it; at the page limit it changes nothing
#[test]
fn add_chat_page_inserts_marks_claims_and_caps() {
    let mut base = canvas(&["p2"]);
    base.chat_pages = cp(&[("other", "p2")]);
    let doc = add_chat_page(&base, "chat-b", "Sketch the pricing table", "pb", Some("page-1"), None).unwrap();
    assert_eq!(names(&doc), vec!["Page 1", "Sketch the pricing table", "P2"]);
    assert_eq!(
        page_of(&doc, "pb"),
        Some(&DesignPage {
            id: "pb".into(),
            name: "Sketch the pricing table".into(),
            named_for: Some("chat-b".into()),
        })
    );
    assert_eq!(doc.chat_pages, cp(&[("other", "p2"), ("chat-b", "pb")]));

    let mut full = empty_design_canvas();
    for i in 2..=DesignCanvasLimits::PAGES {
        full = add_page(&full, &format!("p{i}"), None, None);
    }
    assert_eq!(add_chat_page(&full, "chat-b", "Title", "one-more", None, None).unwrap(), full);
}

/// ts: claimPage at the cap evicts a dead chat's entry, and refuses when every entry is a live chat's
#[test]
fn claim_page_evicts_dead_and_refuses_all_live() {
    let mut chat_pages = IndexMap::new();
    for i in 0..DesignCanvasLimits::CHAT_PAGES {
        chat_pages.insert(format!("chat-{i}"), "page-1".to_owned());
    }
    let mut full = canvas(&["p2"]);
    full.chat_pages = chat_pages;

    assert_eq!(
        claim_page(&full, "chat-3", "p2", None).unwrap().chat_pages.get("chat-3").map(String::as_str),
        Some("p2")
    );
    assert_eq!(claim_page(&full, "chat-3", "page-1", None).unwrap(), full);

    let dead: HashSet<&str> = ["chat-7"].into_iter().collect();
    let is_live = |id: &str| !dead.contains(id);
    let evicted = claim_page(&full, "new-chat", "p2", Some(&is_live)).unwrap();
    assert_eq!(evicted.chat_pages.get("new-chat").map(String::as_str), Some("p2"));
    assert!(!evicted.chat_pages.contains_key("chat-7"));
    assert_eq!(evicted.chat_pages.len(), DesignCanvasLimits::CHAT_PAGES);

    let all_live = |_: &str| true;
    assert_eq!(claim_page(&full, "new-chat", "p2", Some(&all_live)), Err(ChatPagesFullError));
    assert_eq!(claim_page(&full, "new-chat", "p2", None), Err(ChatPagesFullError));
}

/// ts: chatsOnPage lists the chats whose page it is, skipping chats that are not live
#[test]
fn chats_on_page_filters_live() {
    let mut doc = canvas(&["p2"]);
    doc.chat_pages = cp(&[("a", "p2"), ("b", "page-1"), ("c", "p2")]);
    let mut all = chats_on_page(&doc, "p2", None);
    all.sort();
    assert_eq!(all, vec!["a", "c"]);
    let is_live = |id: &str| id != "c";
    assert_eq!(chats_on_page(&doc, "p2", Some(&is_live)), vec!["a"]);
    assert!(chats_on_page(&doc, "missing", None).is_empty());
}

/// ts: followChatTitle renames only pages named for that chat, and changes nothing when none is
#[test]
fn follow_chat_title_renames_only_matching() {
    let base = add_chat_page(
        &add_chat_page(&canvas(&[]), "chat-a", "New chat", "pa", None, None).unwrap(),
        "chat-b",
        "Other",
        "pb",
        None,
        None,
    )
    .unwrap();
    let doc = follow_chat_title(&base, "chat-a", "Northwind landing");
    assert_eq!(page_of(&doc, "pa").map(|p| p.name.as_str()), Some("Northwind landing"));
    assert_eq!(page_of(&doc, "pa").and_then(|p| p.named_for.as_deref()), Some("chat-a"));
    assert_eq!(page_of(&doc, "pb").map(|p| p.name.as_str()), Some("Other"));
    assert_eq!(follow_chat_title(&doc, "chat-a", "Northwind landing"), doc);
    assert_eq!(follow_chat_title(&doc, "chat-z", "Anything"), doc);
    assert_eq!(page_of(&follow_chat_title(&doc, "chat-a", "Other"), "pa").map(|p| p.name.as_str()), Some("Other 2"));
}

/// ts: forgetChatOnCanvas drops the claim, the named-for marks and the artifact frames with the comments on them, and keeps other chats' frames, the page and the chat's notes
#[test]
fn forget_chat_on_canvas_drops_artifacts_and_claims() {
    let base = add_chat_page(&canvas(&[]), "chat-a", "Landing", "pa", None, None).unwrap();
    let mut doc = base;
    doc.chat_pages.insert("chat-b".into(), "pa".into());
    let mut a_note = note("a-note", "pa");
    a_note.chat_id = Some("chat-a".into());
    a_note.created_by = DesignAuthor::Aiden;
    doc.frames = vec![artifact("a-art", "pa", "chat-a"), artifact("b-art", "pa", "chat-b"), a_note];
    doc.comments = vec![
        comment("on-a-art", "pa", Some("a-art"), Some("chat-b")),
        comment("on-b-art", "pa", Some("b-art"), None),
        comment("a-own", "pa", None, Some("chat-a")),
    ];
    let forgotten = forget_chat_on_canvas(&doc, "chat-a");
    assert_eq!(forgotten.chat_pages, cp(&[("chat-b", "pa")]));
    assert_eq!(
        page_of(&forgotten, "pa"),
        Some(&DesignPage { id: "pa".into(), name: "Landing".into(), named_for: None })
    );
    let frame_ids: Vec<&str> = forgotten.frames.iter().map(|f| f.id.as_str()).collect();
    assert_eq!(frame_ids, vec!["b-art", "a-note"]);
    let comment_ids: Vec<&str> = forgotten.comments.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(comment_ids, vec!["on-b-art", "a-own"]);
    assert_eq!(forget_chat_on_canvas(&forgotten, "chat-a"), forgotten);
}

/// ts: forgetChatOnCanvas lets go of an arrow joined to a removed artifact frame and refits its group
#[test]
fn forget_chat_releases_connector_and_refits_group() {
    let mut group = DesignFrame::new("g", DesignFrameKind::Group, "Group", "page-1");
    group.w = 1000.0;
    group.h = 400.0;
    group.created_by = DesignAuthor::Aiden;
    let mut kept = note("kept", "page-1");
    kept.group_id = Some("g".into());
    kept.x = 20.0;
    kept.y = 40.0;
    let mut art = artifact("art", "page-1", "chat-a");
    art.group_id = Some("g".into());
    art.x = 600.0;
    art.y = 40.0;
    art.w = 300.0;
    art.h = 200.0;
    let mut other = note("other", "page-1");
    other.y = 600.0;
    let mut arrow = DesignFrame::new("arrow", DesignFrameKind::Connector, "Arrow", "page-1");
    arrow.w = 1.0;
    arrow.h = 1.0;
    arrow.created_by = DesignAuthor::Person;
    arrow.ends = Some([
        DesignConnectorEnd { x: 0.0, y: 0.0, frame_id: Some("other".into()), side: None },
        DesignConnectorEnd { x: 0.0, y: 0.0, frame_id: Some("art".into()), side: None },
    ]);
    let mut doc = canvas(&[]);
    doc.frames = vec![group.clone(), kept, art, other, arrow];
    let forgotten = forget_chat_on_canvas(&doc, "chat-a");
    let arrow_after = forgotten.frames.iter().find(|f| f.id == "arrow").unwrap();
    let ends = arrow_after.ends.as_ref().unwrap();
    assert_eq!(ends[0].frame_id.as_deref(), Some("other"));
    assert_eq!(ends[1].frame_id, None);
    let refit = forgotten.frames.iter().find(|f| f.id == "g").unwrap();
    assert!(refit.w < group.w);
}

/// ts: forgetChatMove deletes the empty page made for the chat, and keeps a page with frames, a comment or another chat's claim, clearing namedFor
#[test]
fn forget_chat_move_deletes_empty_and_keeps_used() {
    let empty = add_chat_page(&canvas(&[]), "chat-a", "Landing", "pa", None, None).unwrap();
    let gone = forget_chat_move(&empty, "chat-a");
    let page_ids: Vec<&str> = gone.pages.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(page_ids, vec!["page-1"]);
    assert!(gone.chat_pages.is_empty());

    let mut with_frame = empty.clone();
    with_frame.frames = vec![note("n", "pa")];
    let mut with_comment = empty.clone();
    with_comment.comments = vec![comment("c", "pa", None, None)];
    let mut with_other_claim = empty.clone();
    with_other_claim.chat_pages = cp(&[("chat-a", "pa"), ("chat-b", "pa")]);

    for doc in [with_frame, with_comment, with_other_claim] {
        let moved = forget_chat_move(&doc, "chat-a");
        assert_eq!(
            page_of(&moved, "pa"),
            Some(&DesignPage { id: "pa".into(), name: "Landing".into(), named_for: None })
        );
        assert!(!moved.chat_pages.contains_key("chat-a"));
    }

    let mut only = empty_design_canvas();
    only.pages = vec![DesignPage { id: "pa".into(), name: "Landing".into(), named_for: Some("chat-a".into()) }];
    only.chat_pages = cp(&[("chat-a", "pa")]);
    assert_eq!(
        forget_chat_move(&only, "chat-a").pages,
        vec![DesignPage { id: "pa".into(), name: "Landing".into(), named_for: None }]
    );

    let mut first = empty_design_canvas();
    first.pages = vec![
        DesignPage { id: "pa".into(), name: "Landing".into(), named_for: Some("chat-a".into()) },
        DesignPage { id: "page-1".into(), name: "Page 1".into(), named_for: None },
    ];
    first.chat_pages = cp(&[("chat-a", "pa"), ("chat-b", "page-1")]);
    let left = forget_chat_move(&first, "chat-a");
    assert_eq!(left.pages, vec![DesignPage { id: "page-1".into(), name: "Page 1".into(), named_for: None }]);
    assert_eq!(left.chat_pages, cp(&[("chat-b", "page-1")]));
}

/// ts: deletedClaims records each removed page's chats and where they went, and its namedFor
#[test]
fn deleted_claims_records_removed_pages() {
    let mut base = canvas(&["p2"]);
    base.chat_pages = cp(&[("b", "p2")]);
    let before = add_chat_page(&base, "a", "Landing", "pa", None, None).unwrap();
    let after = delete_page(&delete_page(&before, "p2"), "pa");
    let record = deleted_claims(&before, &after);
    let mut keys: Vec<&str> = record.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(keys, vec!["p2", "pa"]);
    assert_eq!(record.get("p2").unwrap().claims, cp(&[("b", "page-1")]));
    assert_eq!(record.get("p2").unwrap().named_for, None);
    assert_eq!(record.get("pa").unwrap().claims, cp(&[("a", "page-1")]));
    assert_eq!(record.get("pa").unwrap().named_for.as_deref(), Some("a"));
    assert!(deleted_claims(&canvas(&["p2"]), &canvas(&[])).is_empty());
}

/// ts: mergeSavedChatPages keeps the stored claims when the save carries stale ones
#[test]
fn merge_saved_chat_pages_keeps_stored_claims() {
    let mut current = canvas(&["p2"]);
    current.revision = 4;
    current.chat_pages = cp(&[("a", "p2")]);
    let mut saved = canvas(&["p2"]);
    saved.revision = 4;
    saved.chat_pages = cp(&[("a", "page-1"), ("b", "page-1")]);
    saved.frames = vec![note("n", "page-1")];
    let merged = merge_saved_chat_pages(&current, &saved, &IndexMap::new(), None);
    assert!(merged.changed);
    assert_eq!(merged.doc.chat_pages, cp(&[("a", "p2")]));
    assert_eq!(merged.doc.frames, saved.frames);
    assert!(merged.deleted_now.is_empty());

    let mut same_saved = saved;
    same_saved.chat_pages = cp(&[("a", "p2")]);
    let same = merge_saved_chat_pages(&current, &same_saved, &IndexMap::new(), None);
    assert!(!same.changed);
}

/// ts: mergeSavedChatPages restores a claim for a brought-back page only when the delete record has it and the chat is still where the delete moved it
#[test]
fn merge_saved_chat_pages_restores_on_undo() {
    let mut before = canvas(&["p2"]);
    before.chat_pages = cp(&[("a", "p2"), ("b", "p2"), ("c", "p2")]);
    let after_delete = delete_page(&before, "p2");
    let deleted = deleted_claims(&before, &after_delete);
    let mut current = add_page(&after_delete, "p3", None, None);
    current.chat_pages = cp(&[("a", "page-1"), ("b", "p3")]);
    let mut saved = add_page(&before, "p3", None, None);
    saved.chat_pages = before.chat_pages.clone();
    let is_live = |id: &str| id != "c";
    let merged = merge_saved_chat_pages(&current, &saved, &deleted, Some(&is_live));
    assert_eq!(merged.doc.chat_pages, cp(&[("a", "p2"), ("b", "p3")]));
    assert_eq!(merged.restored.get("p2").unwrap().claims, cp(&[("a", "page-1")]));
}

/// ts: mergeSavedChatPages does not let a save move a chat on the first page onto a new page id
#[test]
fn merge_saved_chat_pages_blocks_move_onto_new_page() {
    let mut current = canvas(&[]);
    current.chat_pages = cp(&[("b", "page-1")]);
    let mut saved = canvas(&["p9"]);
    saved.chat_pages = cp(&[("b", "p9")]);
    let merged = merge_saved_chat_pages(&current, &saved, &IndexMap::new(), None);
    assert_eq!(merged.doc.chat_pages, cp(&[("b", "page-1")]));
    let pids: Vec<&str> = merged.doc.pages.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(pids, vec!["page-1", "p9"]);

    let mut record = IndexMap::new();
    record.insert("p8".to_owned(), DeletedPage { claims: cp(&[("b", "page-1")]), named_for: None });
    assert_eq!(merge_saved_chat_pages(&current, &saved, &record, None).doc.chat_pages, cp(&[("b", "page-1")]));
}

/// ts: mergeSavedChatPages reassigns claims on a page the save removed and records them
#[test]
fn merge_saved_chat_pages_reassigns_removed_page_claims() {
    let mut base = canvas(&["p2"]);
    base.chat_pages = cp(&[("b", "p2")]);
    let current = add_chat_page(&base, "a", "Landing", "pa", None, None).unwrap();
    let saved = canvas(&[]);
    let merged = merge_saved_chat_pages(&current, &saved, &IndexMap::new(), None);
    assert_eq!(merged.doc.chat_pages, cp(&[("b", "page-1"), ("a", "page-1")]));
    assert_eq!(merged.deleted_now.get("p2").unwrap().claims, cp(&[("b", "page-1")]));
    assert_eq!(merged.deleted_now.get("pa").unwrap().claims, cp(&[("a", "page-1")]));
    assert_eq!(merged.deleted_now.get("pa").unwrap().named_for.as_deref(), Some("a"));
}

/// ts: mergeSavedChatPages never adds namedFor to a stored page without it, and restores it on a brought-back page the record holds
#[test]
fn merge_saved_chat_pages_named_for_rules() {
    let current = canvas(&["p2"]);
    let mut marked = current.clone();
    for p in &mut marked.pages {
        if p.id == "p2" {
            p.named_for = Some("a".into());
        }
    }
    assert_eq!(
        page_of(&merge_saved_chat_pages(&current, &marked, &IndexMap::new(), None).doc, "p2").unwrap().named_for,
        None
    );
    assert_eq!(
        page_of(&merge_saved_chat_pages(&marked, &current, &IndexMap::new(), None).doc, "p2").unwrap().named_for,
        None
    );
    assert_eq!(
        page_of(&merge_saved_chat_pages(&marked, &marked, &IndexMap::new(), None).doc, "p2")
            .unwrap()
            .named_for
            .as_deref(),
        Some("a")
    );

    let before = add_chat_page(&canvas(&[]), "a", "Landing", "pa", None, None).unwrap();
    let after_delete = delete_page(&before, "pa");
    let deleted = deleted_claims(&before, &after_delete);
    let mut now = add_page(&after_delete, "p3", None, None);
    now.chat_pages = cp(&[("a", "p3")]);
    let mut undone = add_page(&before, "p3", None, None);
    undone.chat_pages = before.chat_pages.clone();
    let always_live = |_: &str| true;
    let merged = merge_saved_chat_pages(&now, &undone, &deleted, Some(&always_live));
    assert_eq!(page_of(&merged.doc, "pa").unwrap().named_for.as_deref(), Some("a"));
    assert_eq!(merged.doc.chat_pages.get("a").map(String::as_str), Some("p3"));
    assert_eq!(merged.restored.get("pa").unwrap().named_for.as_deref(), Some("a"));

    let never_live = |_: &str| false;
    assert_eq!(
        page_of(&merge_saved_chat_pages(&now, &undone, &deleted, Some(&never_live)).doc, "pa").unwrap().named_for,
        None
    );
    assert_eq!(
        page_of(&merge_saved_chat_pages(&now, &undone, &IndexMap::new(), Some(&always_live)).doc, "pa")
            .unwrap()
            .named_for,
        None
    );
}

/// ts: applyStoredClaims takes the stored claims and marks, keeps newer edits, and moves a claim on a page since deleted to the first page
#[test]
fn apply_stored_claims_updates_and_preserves_edits() {
    let mut local = canvas(&["p2", "p3"]);
    local.chat_pages = cp(&[("a", "page-1"), ("stale", "p2")]);
    local.frames = vec![note("newer", "p3")];
    for p in &mut local.pages {
        if p.id == "p3" {
            p.named_for = Some("x".into());
        }
    }
    let applied = apply_stored_claims(&local, &cp(&[("a", "p2"), ("b", "gone")]), &cp(&[("p2", "a")]));
    assert_eq!(applied.chat_pages, cp(&[("a", "p2"), ("b", "page-1")]));
    assert_eq!(page_of(&applied, "p2").unwrap().named_for.as_deref(), Some("a"));
    assert_eq!(page_of(&applied, "p3").unwrap().named_for, None);
    assert_eq!(applied.frames, local.frames);
}

/// ts: the lazy claim at a full chatPages evicts a gone chat's entry and claims, and skips only the claim when every entry is live
#[test]
fn lazy_claim_evicts_gone_and_skips_when_all_live() {
    let full = |prefix: &str| {
        let mut doc = empty_design_canvas();
        for i in 0..DesignCanvasLimits::CHAT_PAGES {
            doc.chat_pages.insert(format!("{prefix}-{i}"), "page-1".to_owned());
        }
        doc
    };
    let is_live = |id: &str| !id.starts_with("gone-");
    let claimed = with_lazy_claim(&full("gone"), "chat-1", "page-1", Some(&is_live));
    assert_eq!(claimed.chat_pages.get("chat-1").map(String::as_str), Some("page-1"));
    assert!(claimed.chat_pages.len() <= DesignCanvasLimits::CHAT_PAGES);
    let live = full("live");
    let all_live = |_: &str| true;
    assert_eq!(with_lazy_claim(&live, "chat-1", "page-1", Some(&all_live)), live);
}

/// ts: a write lands on the page of the first frame it adds or changes, else on the fallback
#[test]
fn landed_page_id_tracks_first_added_or_changed_frame() {
    let mut before = add_page(&empty_design_canvas(), "p2", Some("Pricing"), None);
    before.frames = vec![note("a", "page-1")];
    let mut added = before.clone();
    added.frames.push(note("b", "p2"));
    assert_eq!(landed_page_id(&before, &added, "page-1"), "p2");

    let mut moved = before.clone();
    moved.frames[0].x = 50.0;
    assert_eq!(landed_page_id(&before, &moved, "p2"), "page-1");

    let same = before.clone();
    assert_eq!(landed_page_id(&before, &same, "p2"), "p2");

    let mut emptied = before.clone();
    emptied.frames.clear();
    assert_eq!(landed_page_id(&before, &emptied, "p2"), "p2");
}
