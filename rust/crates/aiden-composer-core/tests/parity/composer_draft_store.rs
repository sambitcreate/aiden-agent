//! port-of: renderer/lib/composer-draft-store.test.ts

use aiden_composer_core::draft_store::{
    COMPOSER_DRAFT_WRITE_DELAY_MS, COMPOSER_DRAFT_WRITE_MAX_WAIT_MS, DraftChips, DraftDelivery, DraftStore,
    MemoryDraftStorage, StageOptions,
};
use aiden_json::{Value, json};
use aiden_protocol::Attachment;

fn store() -> DraftStore<MemoryDraftStorage> {
    DraftStore::new(MemoryDraftStorage::default())
}

fn stored_text(store: &DraftStore<MemoryDraftStorage>, chat_id: &str) -> Option<String> {
    let raw = store.storage().items.get(&format!("aiden:composer-draft:{chat_id}"))?;
    aiden_json::parse(raw).ok()?.get("text").and_then(Value::as_str).map(str::to_owned)
}

/// ts: typing coalesces keystrokes into one storage write per delay, and the latest text wins
#[test]
fn typing_coalesces_keystrokes_into_one_storage_write_per_delay_and_the_latest_text_wins() {
    let mut drafts = store();
    for text in ["H", "He", "Hel", "Hell", "Hello"] {
        drafts.save_text("chat-typing", text, 0.0);
    }
    assert_eq!(drafts.storage().writes, 0, "no keystroke writes synchronously");
    assert_eq!(drafts.load("chat-typing").text, "Hello", "reads see the pending draft");
    drafts.tick(COMPOSER_DRAFT_WRITE_DELAY_MS);
    assert_eq!(drafts.storage().writes, 1);
    assert_eq!(stored_text(&drafts, "chat-typing").as_deref(), Some("Hello"));
    drafts.save_text("chat-typing", "Hello!", COMPOSER_DRAFT_WRITE_DELAY_MS);
    drafts.tick(2.0 * COMPOSER_DRAFT_WRITE_DELAY_MS);
    assert_eq!(drafts.storage().writes, 2);
    assert_eq!(stored_text(&drafts, "chat-typing").as_deref(), Some("Hello!"));
}

/// ts: pagehide and beforeunload write pending drafts before the delay ends
#[test]
fn pagehide_and_beforeunload_write_pending_drafts_before_the_delay_ends() {
    let mut drafts = store();
    drafts.save_text("chat-hide", "Unsent thought", 0.0);
    drafts.flush_all();
    assert_eq!(stored_text(&drafts, "chat-hide").as_deref(), Some("Unsent thought"));
    drafts.save_text("chat-unload", "Closing now", 0.0);
    drafts.flush_all();
    assert_eq!(stored_text(&drafts, "chat-unload").as_deref(), Some("Closing now"));
}

/// ts: leaving a chat writes its pending draft at once and leaves other chats pending
#[test]
fn leaving_a_chat_writes_its_pending_draft_at_once_and_leaves_other_chats_pending() {
    let mut drafts = store();
    drafts.save_text("chat-left", "Draft A", 0.0);
    drafts.save_text("chat-still-open", "Draft B", 0.0);
    drafts.flush("chat-left");
    assert_eq!(stored_text(&drafts, "chat-left").as_deref(), Some("Draft A"));
    assert_eq!(stored_text(&drafts, "chat-still-open"), None);
    drafts.tick(COMPOSER_DRAFT_WRITE_DELAY_MS);
    assert_eq!(stored_text(&drafts, "chat-still-open").as_deref(), Some("Draft B"));
}

/// ts: clearing the composer removes the stored draft once the write lands
#[test]
fn clearing_the_composer_removes_the_stored_draft_once_the_write_lands() {
    let mut drafts = store();
    drafts.save_text("chat-clear", "Something", 0.0);
    drafts.flush_all();
    drafts.save_text("chat-clear", "", 0.0);
    drafts.tick(COMPOSER_DRAFT_WRITE_DELAY_MS);
    assert!(!drafts.storage().items.contains_key("aiden:composer-draft:chat-clear"));
}

/// ts: discarding a chat drops its pending draft so a later timer cannot resurrect it
#[test]
fn discarding_a_chat_drops_its_pending_draft_so_a_later_timer_cannot_resurrect_it() {
    let mut drafts = store();
    drafts.save_text("chat-discard", "Gone soon", 0.0);
    drafts.discard("chat-discard");
    drafts.tick(COMPOSER_DRAFT_WRITE_DELAY_MS);
    assert!(!drafts.storage().items.contains_key("aiden:composer-draft:chat-discard"));
    assert_eq!(drafts.load("chat-discard").text, "");
}

/// rust-only (main f50cd3847e, composer-draft-store.test.ts:206): sustained typing delays trailing debounce until pause
/// or max-wait cap
#[test]
fn sustained_typing_delays_trailing_debounce_until_pause_or_max_wait_cap() {
    let mut drafts = store();
    drafts.save_text("chat-debounce", "a", 0.0);
    drafts.tick(200.0);
    assert_eq!(drafts.storage().writes, 0, "does not write before trailing delay");
    drafts.save_text("chat-debounce", "ab", 200.0);
    drafts.tick(400.0);
    assert_eq!(drafts.storage().writes, 0, "typing at 200ms pushes trailing delay past 400ms");
    drafts.tick(400.0 + COMPOSER_DRAFT_WRITE_DELAY_MS);
    assert_eq!(drafts.storage().writes, 1, "writes once after pause");
    assert_eq!(stored_text(&drafts, "chat-debounce").as_deref(), Some("ab"));
}

/// rust-only (main f50cd3847e, composer-draft-store.test.ts:226): sustained typing flushes at
/// COMPOSER_DRAFT_WRITE_MAX_WAIT_MS and flush/discard cancel timers
#[test]
fn sustained_typing_flushes_at_composer_draft_write_max_wait_ms_and_flush_discard_cancel_timers() {
    let mut drafts = store();
    let mut draft = String::new();
    let mut now = 0.0;
    while now < COMPOSER_DRAFT_WRITE_MAX_WAIT_MS {
        drafts.tick(now);
        assert_eq!(drafts.storage().writes, 0, "no write yet before max-wait at {now}");
        draft.push('x');
        drafts.save_text("chat-max-wait", &draft, now);
        now += 200.0;
    }
    drafts.tick(now);
    assert_eq!(drafts.storage().writes, 1, "max-wait caps starvation under continuous typing");
    assert_eq!(stored_text(&drafts, "chat-max-wait"), Some(draft.clone()));

    // Flushing or discarding cancels the timer for the chat.
    drafts.save_text("chat-max-wait", &format!("{draft}!"), now);
    drafts.flush("chat-max-wait");
    assert_eq!(drafts.storage().writes, 2);
    assert_eq!(drafts.due_at(), None);
    drafts.tick(now + COMPOSER_DRAFT_WRITE_MAX_WAIT_MS);
    assert_eq!(drafts.storage().writes, 2, "no duplicate timer write after flush");

    drafts.save_text("chat-max-wait", &format!("{draft}!!"), now);
    drafts.discard("chat-max-wait");
    assert_eq!(drafts.due_at(), None);
    drafts.tick(now + COMPOSER_DRAFT_WRITE_MAX_WAIT_MS);
    assert_eq!(drafts.storage().writes, 2, "no timer write after discard");
}

/// ts: staged text joins a closed chat's saved draft
#[test]
fn staged_text_joins_a_closed_chat_s_saved_draft() {
    let mut drafts = store();
    drafts.save_text("chat-a", "My own words", 0.0);
    drafts.stage_text("chat-a", "Tell me more about B", StageOptions::default());
    assert_eq!(drafts.load("chat-a").text, "My own words\n\nTell me more about B");
}

/// ts: a mounted composer receives staged text instead of storage
#[test]
fn a_mounted_composer_receives_staged_text_instead_of_storage() {
    let mut drafts = store();
    drafts.mount("chat-b");
    let mut received = Vec::new();
    received.extend(drafts.stage_text("chat-b", "Drill into EMEA", StageOptions::default()));
    received.extend(drafts.stage_text("chat-other", "Elsewhere", StageOptions::default()));
    drafts.unmount("chat-b");
    received.extend(drafts.stage_text("chat-b", "After unmount", StageOptions::default()));
    assert_eq!(
        received,
        vec![DraftDelivery::Staged { text: "Drill into EMEA".to_owned(), options: StageOptions::default() }]
    );
    assert_eq!(drafts.load("chat-b").text, "After unmount");
    assert_eq!(drafts.load("chat-other").text, "Elsewhere");
}

/// ts: staging the same request once adds it a single time, while plain staging appends again
#[test]
fn staging_the_same_request_once_adds_it_a_single_time_while_plain_staging_appends_again() {
    let mut drafts = store();
    let request = "Please retry the helper.";
    let once = StageOptions { once: true, ..StageOptions::default() };
    drafts.stage_text("chat-once", request, once.clone());
    drafts.stage_text("chat-once", request, once);
    assert_eq!(drafts.load("chat-once").text, request);
    drafts.stage_text("chat-twice", request, StageOptions::default());
    drafts.stage_text("chat-twice", request, StageOptions::default());
    assert_eq!(drafts.load("chat-twice").text, format!("{request}\n\n{request}"));
}

/// ts: grabbed elements and thumbnails stay in memory per chat and never write to localStorage
#[test]
fn grabbed_elements_and_thumbnails_stay_in_memory_per_chat_and_never_write_to_localstorage() {
    let element = json!({
        "version": 1, "id": "el-1", "label": "<Hero />", "framework": "react", "tagName": "section",
        "selector": "section.hero", "htmlSnippet": "<section></section>",
        "boundingBox": { "x": 0, "y": 0, "width": 100, "height": 50 }, "pageUrl": "http://localhost:3000/",
        "thumbnailAttachmentId": "grab-thumb_el-1", "capturedAt": 1,
    });
    let thumb: Attachment = aiden_json::from_value(json!({
        "id": "grab-thumb_el-1", "name": "Hero.png", "kind": "image", "mimeType": "image/png", "size": 4, "data": "iVBORw0KGgo=",
    }))
    .expect("thumb");
    let mut drafts = store();
    drafts.save_grabbed_elements("chat-grab", std::slice::from_ref(&element), std::slice::from_ref(&thumb));
    assert!(drafts.storage().items.is_empty(), "grabbed elements never write to localStorage");
    assert_eq!(drafts.grabbed_elements("chat-grab")[0].get("id").and_then(Value::as_str), Some("el-1"));
    assert_eq!(drafts.grabbed_thumbnails("chat-grab")[0].id, thumb.id);
    drafts.discard("chat-grab");
    assert!(drafts.grabbed_elements("chat-grab").is_empty());
    assert!(drafts.grabbed_thumbnails("chat-grab").is_empty());

    drafts.mount("chat-live");
    let restored = drafts.restore_unsent_message(
        "chat-live",
        "Retry this",
        std::slice::from_ref(&thumb),
        std::slice::from_ref(&element),
        &DraftChips::default(),
    );
    drafts.unmount("chat-live");
    let Some(DraftDelivery::Restored { text, grabbed_elements, .. }) = restored else { panic!("delivered") };
    assert_eq!(text, "Retry this");
    let grabbed_ids: Vec<_> = grabbed_elements
        .unwrap_or_default()
        .iter()
        .filter_map(|e| e.get("id").and_then(Value::as_str).map(str::to_owned))
        .collect();
    assert_eq!(grabbed_ids, vec!["el-1"]);

    drafts.restore_unsent_message(
        "chat-closed",
        "Later",
        std::slice::from_ref(&thumb),
        std::slice::from_ref(&element),
        &DraftChips::default(),
    );
    assert_eq!(drafts.grabbed_elements("chat-closed")[0].get("id").and_then(Value::as_str), Some("el-1"));
    drafts.discard("chat-closed");
}

/// rust-only: v0.75.0: review comment drafts stay in memory per chat, clear on discard, and restore on failed send
#[test]
fn review_comment_drafts_stay_in_memory_per_chat_clear_on_discard_and_restore_on_failed_send() {
    use aiden_composer_core::review_comments::ReviewComment;
    let chips = |comment: ReviewComment| DraftChips { review_comments: vec![comment], ..DraftChips::default() };
    let review = "renderer/components/review-panel.tsx";
    let a = chips(ReviewComment::on_diff("rc-a", review, "L10-L12", "Check truncation", &["+const a = 1;"]));
    let files = "renderer/components/files-panel.tsx";
    let b = chips(ReviewComment::on_file("rc-b", files, "const b = 2;", 1, 1, "Simplify handler"));

    let mut drafts = store();
    drafts.save_chips("chat-rc-a", &a);
    drafts.save_chips("chat-rc-b", &b);
    assert_eq!((drafts.chips("chat-rc-a"), drafts.chips("chat-rc-b")), (a.clone(), b.clone()));
    drafts.flush_all();
    assert!(drafts.storage().items.is_empty(), "nothing of a chip is ever saved");

    drafts.discard("chat-rc-a");
    assert_eq!((drafts.chips("chat-rc-a"), drafts.chips("chat-rc-b")), (DraftChips::default(), b));

    drafts.restore_unsent_message("chat-rc-a", "Retry comment", &[], &[], &a);
    assert_eq!(drafts.chips("chat-rc-a"), a);
    assert_eq!(drafts.load("chat-rc-a").text, "Retry comment");
}

/// `seedComposerAttachments` (renderer/lib/composer-draft-store.ts:322 of v0.75.0) takes a PDF with
/// its bytes only.
#[test]
fn a_seeded_pdf_needs_its_bytes() {
    let pdf = |id: &str, data: Option<&str>| -> Attachment {
        let mut pdf =
            json!({ "id": id, "name": "a.pdf", "mimeType": "application/pdf", "kind": "document", "size": 5 });
        if let (Some(data), Some(pdf)) = (data, pdf.as_object_mut()) {
            pdf.insert("data", data.into());
        }
        aiden_json::from_value(pdf).expect("a PDF")
    };
    let mut drafts = store();
    drafts.seed_attachments("chat", &[pdf("whole", Some("JVBERi0=")), pdf("reference", None)]);
    assert_eq!(drafts.take_attachment_seed("chat"), Some(vec![pdf("whole", Some("JVBERi0="))]));
}
