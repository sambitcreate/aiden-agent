//! Harness behaviour tests for `W1-12` Step 5 composer capabilities (5a-5n).

use std::path::PathBuf;

use aiden_composer_core::context_pressure::{ChatContextPressure, ContextPressureSource};
use aiden_composer_core::history::{HistoryEntry, ReplyStatus};
use aiden_composer_core::mentions::{MentionCandidate, MentionKind};
use aiden_composer_core::queue::{QueuedChatMessage, RunInputRejectionReason, SteerDraftOutcome};
use aiden_composer_core::submission::BusySendMode;
use aiden_feature_composer::fake::FakeComposerHost;
use aiden_feature_composer::{
    APPROVALS_OPTIONS_KEY, APPROVALS_TRIGGER_KEY, COMPOSER_INPUT_KEY, COMPOSER_KEY, HISTORY_KEY, MENTION_PICKER_KEY,
    SendMode, WorkspaceApprovals, WorkspaceEntry, settle_steer_outcome, submit,
};
use aiden_protocol::chat_message_contract::MAX_CHAT_MESSAGE_CONTENT_BYTES;
use aiden_protocol::{Attachment, AttachmentKind};
use pretty_assertions::assert_eq;

use super::{all_texts, focused_on, mount, states, subtree_texts};

fn text_attachment() -> Attachment {
    Attachment {
        id: "att-1".to_owned(),
        name: "note.txt".into(),
        mime_type: "text/plain".to_owned(),
        kind: AttachmentKind::Text,
        size: 12.0,
        data: None,
        sha256: None,
        width: None,
        height: None,
        url: None,
        text: Some("hello".into()),
        extra: Default::default(),
    }
}

fn sample_pressure() -> ChatContextPressure {
    ChatContextPressure {
        context_tokens: 40_000.0,
        context_window: 128_000.0,
        input_budget_tokens: 96_000.0,
        reserved_tokens: 32_000.0,
        percent_of_window: 31.25,
        percent_of_usable_input: 41.6,
        should_compact: false,
        compacted: None,
        message_tokens: 30_000.0,
        static_tokens: 10_000.0,
        provider_usage_tokens: None,
        added_after_usage_anchor_tokens: None,
        compressible_history_messages: 4.0,
        source: ContextPressureSource::Estimated,
        computed_at: 1_789_000_000_000.0,
        breakdown: None,
        prompt_cache: None,
        last_cache_miss: None,
    }
}

/// 5a: Queued-messages editor supports edit, reorder, and delete without touching the composer draft.
#[test]
fn queued_messages_editor_edits_reorders_and_deletes_without_touching_draft() {
    let mut host = FakeComposerHost::new();
    host.snap.is_generating = true;
    host.snap.queued =
        vec![QueuedChatMessage::text("q1", "First queued"), QueuedChatMessage::text("q2", "Second queued")];
    host.state.edit = rune::TextEdit::new("Live draft text");
    host.state.attachments = vec![text_attachment()];
    let mut h = mount(host);
    h.settle();

    // `queued-messages.tsx`: a "Queued messages" section with a status line, Pause, and the note.
    assert!(h.by_role("region", "Queued messages").is_some());
    let texts = subtree_texts(&h, "queued-messages");
    assert!(texts.iter().any(|t| t == "2") && texts.iter().any(|t| t == " queued"), "{texts:?}");
    assert!(
        texts
            .iter()
            .any(|t| t == "Unsent messages stay in this window until it closes. Open this chat to continue its queue.")
    );
    assert!(h.by_role("button", "Pause queue").is_some());
    // Steer is offered per row but needs a running reply that takes steering.
    assert!(states(&h, "button", "Steer with queued message 1").contains(&"disabled".to_owned()));
    // Pressing the drag handle alone never reorders.
    let handle = h.by_role("button", "Reorder queued message 1").expect("reorder handle");
    h.click_node(&handle);
    h.settle();
    assert_eq!(h.state().snap.queued.iter().map(|q| q.id.as_str()).collect::<Vec<_>>(), vec!["q1", "q2"]);

    // Edit queued message 1 inside modal dialog, move it down, save changes.
    let edit_btn = h.by_role("button", "Edit queued message 1").expect("edit button");
    h.click_node(&edit_btn);
    h.settle();
    assert!(h.by_role("dialog", "Edit queued message").is_some());
    assert!(
        all_texts(&h).iter().any(|t| t == "Save changes to the queued message. Your composer draft stays separate.")
    );
    assert_eq!(h.state().editing_queued, Some("q1".to_owned()), "the host holds the row while it is edited");

    let move_down = h.by_role("button", "Move down").expect("move down");
    h.click_node(&move_down);
    h.settle();
    assert_eq!(h.state().snap.queued.iter().map(|q| q.id.as_str()).collect::<Vec<_>>(), vec!["q2", "q1"]);

    h.update(|s, _| {
        s.state.queued_edit_text = rune::TextEdit::new("Edited queued message");
    });
    let save = h.by_role("button", "Save changes").expect("save");
    h.click_node(&save);
    h.settle();
    assert!(h.by_role("dialog", "Edit queued message").is_none());
    assert_eq!(h.state().editing_queued, None, "closing the editor releases the row");
    assert_eq!(h.state().snap.queued[1].text, "Edited queued message");

    // Reorder via Alt+Up shortcut on the reorder handle.
    let reorder = h.by_role("button", "Reorder queued message 2").expect("reorder handle");
    h.focus(reorder.key());
    h.press("alt+ArrowUp");
    h.settle();
    assert_eq!(h.state().snap.queued.iter().map(|q| q.id.as_str()).collect::<Vec<_>>(), vec!["q1", "q2"]);

    // Delete queued message 2.
    let delete_btn = h.by_role("button", "Delete queued message 2").expect("delete button");
    h.click_node(&delete_btn);
    h.settle();
    assert_eq!(h.state().snap.queued.iter().map(|q| q.id.as_str()).collect::<Vec<_>>(), vec!["q1"]);

    // Draft and attachments remained completely untouched throughout.
    assert_eq!(h.state().draft(), "Live draft text");
    assert_eq!(h.state().state.attachments.len(), 1);
}

/// 5b: Stop pauses the queue, and Resume sends the next queued message.
#[test]
fn stop_pauses_queue_and_resume_sends_it() {
    let mut host = FakeComposerHost::new();
    host.snap.is_generating = true;
    host.snap.queued = vec![QueuedChatMessage::text("q1", "Queued follow-up")];
    let mut h = mount(host);
    h.settle();

    let stop = h.by_role("button", "Stop generating").expect("stop button");
    h.click_node(&stop);
    h.settle();
    assert_eq!(h.state().stops, 1);
    assert!(h.state().queue_paused);
    assert!({
        let texts = subtree_texts(&h, "queued-messages");
        texts.iter().any(|t| t == "1") && texts.iter().any(|t| t == " queued · Paused")
    });
    assert!(h.by_role("button", "Resume queue").is_some());

    // Host settles stop; clicking Resume queue dispatches the queued message.
    h.update(|s, _| {
        s.snap.is_generating = false;
        s.snap.stopping = false;
    });
    h.settle();
    let resume = h.by_role("button", "Resume queue").expect("resume button");
    h.click_node(&resume);
    h.settle();
    assert!(!h.state().queue_paused);
    assert!(h.state().snap.queued.is_empty());
    assert_eq!(h.state().sent.len(), 1);
    assert_eq!(h.state().sent[0].0.text, "Queued follow-up");
    assert_eq!(h.state().sent[0].1, SendMode::Send);
}

/// 5c: Busy send pill offers only Steer and Queue with hold-drag-release choosing.
#[test]
fn busy_send_pill_offers_only_steer_and_queue_with_hold_drag_release_choosing() {
    let mut host = FakeComposerHost::new();
    host.snap.is_generating = true;
    host.snap.steer_available = true;
    host.snap.busy_mode = BusySendMode::Queue;
    host.state.edit = rune::TextEdit::new("Hold drag to steer");
    let mut h = mount(host);
    h.settle();

    // Open menu via chevron and verify only Steer & Queue are offered.
    assert!(h.click("composer-busy-mode"));
    h.settle();
    let items: Vec<String> =
        h.all_by_role("menuitemradio").into_iter().filter_map(|n| n.name().map(str::to_owned)).collect();
    assert_eq!(items, vec!["Steer Add guidance without stopping", "Queue Run after this response"]);
    h.press("Escape");
    h.settle();

    // Hold-drag-release from busy label onto Steer menu row.
    let (sx, sy) = h.by_key("composer-busy-send").expect("busy send").center();
    h.rt.pointer_move(sx, sy);
    h.rt.pointer_down(sx, sy);
    h.rt.frame(0.0);
    h.advance(500.0);
    // Tiny nudge after hold timer triggers menu open with busy_hold_opened = true.
    h.rt.pointer_move(sx + 1.0, sy);
    h.rt.frame(0.0);
    h.settle();
    assert!(h.by_role("menu", "Choose message action").is_some(), "hold opens menu");

    let (tx, ty) = h.by_key("composer-busy-menu-steer").expect("steer row").center();
    h.rt.pointer_move(tx, ty);
    h.rt.frame(0.0);
    assert_eq!(h.state().state.busy_menu_highlight, Some(0));

    h.rt.pointer_up(tx, ty);
    h.rt.frame(0.0);
    h.settle();

    assert_eq!(h.state().snap.busy_mode, BusySendMode::Steer);
    assert_eq!(h.state().sent.len(), 1);
    assert_eq!(h.state().sent[0].0.text, "Hold drag to steer");
    assert_eq!(h.state().sent[0].1, SendMode::Steer);
}

/// 5d: Steer eligibility depends on host `steer_available` and having nothing attached.
#[test]
fn steer_eligibility_requires_host_flag_and_no_attachments() {
    let mut host = FakeComposerHost::new();
    host.snap.is_generating = true;
    host.snap.steer_available = false;
    host.snap.busy_mode = BusySendMode::Steer;
    host.state.edit = rune::TextEdit::new("Draft");
    let mut h = mount(host);

    // Not eligible when steer_available is false -> Queue sends.
    h.focus(COMPOSER_INPUT_KEY);
    h.press("Enter");
    h.settle();
    assert_eq!(h.state().sent[0].1, SendMode::Queue);

    // Eligible when steer_available is true and no attachments.
    h.update(|s, _| {
        s.snap.steer_available = true;
        s.state.edit = rune::TextEdit::new("Steer text");
    });
    h.focus(COMPOSER_INPUT_KEY);
    h.press("Enter");
    h.settle();
    assert_eq!(h.state().sent[1].1, SendMode::Steer);

    // Ineligible again once an attachment is staged -> Queue sends & Steer option disabled.
    h.update(|s, _| {
        s.state.edit = rune::TextEdit::new("With file");
        s.state.attachments = vec![text_attachment()];
    });
    assert!(h.click("composer-busy-mode"));
    h.settle();
    assert!(states(&h, "menuitemradio", "Steer Add guidance without stopping").contains(&"disabled".to_owned()));
    h.press("Escape");
    h.focus(COMPOSER_INPUT_KEY);
    h.press("Enter");
    assert_eq!(h.state().sent[2].1, SendMode::Queue);
}

/// 5e: Rejected and unknown Steer receipts keep the draft without replaying.
#[test]
fn rejected_and_unknown_steer_receipts_keep_draft_without_replaying() {
    let mut host = FakeComposerHost::new();
    host.snap.is_generating = true;
    host.snap.steer_available = true;
    host.snap.busy_mode = BusySendMode::Steer;
    host.defer_next_send = true;
    host.state.edit = rune::TextEdit::new("Important steer");
    let mut h = mount(host);

    h.update(submit);
    assert_eq!(h.state().sent.len(), 1);
    assert!(h.state().state.sending);

    h.update(|s, tx| {
        settle_steer_outcome::<FakeComposerHost, String>(
            s,
            SteerDraftOutcome::Rejected(Some(RunInputRejectionReason::Capacity)),
            tx,
        );
    });
    assert!(!h.state().state.sending);
    assert_eq!(h.state().draft(), "Important steer");
    assert_eq!(h.state().sent.len(), 1, "rejected steer must not replay");
    assert!(
        h.by_key("composer-send-error")
            .and_then(|n| n.info.text)
            .is_some_and(|t| t.contains("maximum pending guidance"))
    );

    // Unknown receipt likewise restores draft without replaying.
    h.update(|s, tx| {
        s.defer_next_send = true;
        submit(s, tx);
    });
    assert_eq!(h.state().sent.len(), 2);
    h.update(|s, tx| {
        settle_steer_outcome(s, SteerDraftOutcome::Unknown("Channel closed".to_owned()), tx);
    });
    assert_eq!(h.state().draft(), "Important steer");
    assert_eq!(h.state().sent.len(), 2, "unknown steer receipt must not replay");
    assert_eq!(h.by_key("composer-send-error").and_then(|n| n.info.text).as_deref(), Some("Channel closed"));
}

/// 5f: Client-side blocked-send explanation clears on draft change.
#[test]
fn blocked_send_explanation_clears_on_draft_change() {
    let mut host = FakeComposerHost::new();
    host.state.edit = rune::TextEdit::new("a".repeat(MAX_CHAT_MESSAGE_CONTENT_BYTES + 1));
    let mut h = mount(host);

    let send = h.by_role("button", "Send message").expect("send");
    h.click_node(&send);
    h.settle();
    assert!(h.state().sent.is_empty());
    assert!(h.by_key("composer-send-blocked").is_some(), "blocked-send explanation shows");

    h.focus(COMPOSER_INPUT_KEY);
    h.press("Backspace");
    h.settle();
    assert!(h.by_key("composer-send-blocked").is_none(), "blocked explanation clears on edit");
}

/// 5g: Drop target overlay activates on file drag-over and clears on leave.
#[test]
fn drop_target_activates_on_drag_over_and_clears_on_leave() {
    let mut h = mount(FakeComposerHost::new());
    let (cx, cy) = h.by_key(COMPOSER_KEY).expect("composer").center();

    h.rt.drag_files(vec![PathBuf::from("/tmp/spec.md")], Some((cx, cy)));
    h.rt.frame(0.0);
    assert!(h.by_key("composer-drop-overlay").is_some());

    h.rt.drag_files_leave();
    h.rt.frame(0.0);
    assert!(h.by_key("composer-drop-overlay").is_none());
}

/// 5h: Escape in an empty composer stops generation, not while a draft or menu owns it.
#[test]
fn escape_stops_only_when_empty_and_no_menu_owns_it() {
    let mut host = FakeComposerHost::new().with_workspaces(vec![WorkspaceEntry::new("ws", "Repo", 1_000)], Some("ws"));
    host.workspace_files =
        vec![MentionCandidate { path: "src/lib.rs".into(), name: "lib.rs".into(), kind: MentionKind::File }];
    host.snap.is_generating = true;
    host.snap.steer_available = true;
    host.global_approval_mode = aiden_feature_composer::ApprovalMode::Never;
    host.workspace_approvals = Some(WorkspaceApprovals {
        permission: Some("ask".into()),
        approval_mode: Some(aiden_feature_composer::ApprovalMode::Ask),
    });
    let mut h = mount(host);

    // Non-empty draft owns Escape.
    h.focus(COMPOSER_INPUT_KEY);
    h.type_text("Draft");
    h.press("Escape");
    assert_eq!(h.state().stops, 0);

    // Attachment owns empty-text Escape.
    h.update(|s, _| {
        s.state.edit = rune::TextEdit::new("");
        s.state.attachments = vec![text_attachment()];
    });
    h.press("Escape");
    assert_eq!(h.state().stops, 0);

    // Staged mention owns empty-text Escape.
    h.update(|s, _| s.state.attachments.clear());
    h.focus(COMPOSER_INPUT_KEY);
    h.type_text("@lib");
    h.settle();
    h.press("Enter");
    h.settle();
    assert_eq!(h.state().state.mentions.len(), 1);
    h.press("Escape");
    assert_eq!(h.state().stops, 0);

    // Clear mention, open slash palette -> Escape closes slash palette without stopping.
    h.update(|s, _| s.state.mentions.clear());
    h.type_text("/comp");
    h.press("Escape");
    assert_eq!(h.state().stops, 0);

    // Clear draft, open workspace picker -> Escape closes picker without stopping.
    h.update(|s, _| s.state.edit = rune::TextEdit::new(""));
    h.click("workspace-picker-trigger");
    h.settle();
    h.press("Escape");
    h.settle();
    assert!(!h.state().state.picker.open);
    assert_eq!(h.state().stops, 0);

    // Now completely empty with no menus open -> Escape stops generation.
    h.focus(COMPOSER_INPUT_KEY);
    h.press("Escape");
    assert_eq!(h.state().stops, 1);
}

/// 5i: Footer controls share one horizontal row and collapse labels instead of wrapping above 420px.
#[test]
fn footer_controls_share_one_row_and_collapse_instead_of_wrapping() {
    let mut host = FakeComposerHost::new().with_workspaces(vec![WorkspaceEntry::new("ws", "Repo", 1_000)], Some("ws"));
    host.snap.has_messages = true;
    host.snap.show_context_meter = true;
    host.snap.context = Some(sample_pressure());
    host.global_approval_mode = aiden_feature_composer::ApprovalMode::Never;
    host.workspace_approvals = Some(WorkspaceApprovals {
        permission: Some("ask".into()),
        approval_mode: Some(aiden_feature_composer::ApprovalMode::Ask),
    });
    host.fill_slots = true;
    let mut h = mount(host);

    // At wide width (720px): approvals text + context meter percent visible, all footer items on 1 row.
    h.rt.set_viewport((720.0, 640.0), 1.0);
    h.rt.frame(0.0);
    h.settle();
    assert!(h.by_key("context-meter-percent").is_some());
    assert!(subtree_texts(&h, APPROVALS_TRIGGER_KEY).iter().any(|t| t == "Ask"));
    let footer_wide = h.by_key("composer-footer").expect("footer").info.rect;
    assert!(footer_wide[3] <= 40.0, "wide footer is single row: {footer_wide:?}");

    // At a 520 px shell (window 584 after the dock's 16 pt inset): the approvals chip collapses
    // its label and the footer still stays one row.
    h.rt.set_viewport((584.0, 640.0), 1.0);
    h.rt.frame(0.0);
    h.settle();
    assert!(subtree_texts(&h, APPROVALS_TRIGGER_KEY).is_empty(), "approvals label collapses <=560px");
    assert!(h.by_key("context-meter-percent").is_some());
    let footer_520 = h.by_key("composer-footer").expect("footer").info.rect;
    assert!(footer_520[3] <= 40.0, "520px footer stays single row: {footer_520:?}");

    // At a 448 px shell (window 512): the context meter percent hides (`max-width: 460px`) so
    // the footer still shares one row without wrapping.
    h.rt.set_viewport((512.0, 640.0), 1.0);
    h.rt.frame(0.0);
    h.settle();
    assert!(h.by_key("context-meter-percent").is_none(), "context meter percent collapses <=460px");
    let footer_448 = h.by_key("composer-footer").expect("footer").info.rect;
    assert!(footer_448[3] <= 40.0, "448px container footer stays single row: {footer_448:?}");
}

/// 5j: `composer selector menus use opaque theme surfaces on hover and keyboard focus`
/// (chat-shell-interactions.spec.ts): the approvals radiogroup opened by hover and by keyboard
/// focus draws the opaque popover surface, as does the busy mode menu. The slash palette, `@`
/// picker and history tray stay `bg-popover/98` with a backdrop blur, as in React.
#[test]
fn selector_menus_use_opaque_theme_surfaces() {
    let mut host = FakeComposerHost::new().with_workspaces(vec![WorkspaceEntry::new("ws", "Repo", 1_000)], Some("ws"));
    host.snap.is_generating = true;
    host.snap.steer_available = true;
    host.workspace_approvals = Some(WorkspaceApprovals {
        permission: Some("ask".into()),
        approval_mode: Some(aiden_feature_composer::ApprovalMode::Never),
    });
    host.workspace_files =
        vec![MentionCandidate { path: "src/main.rs".into(), name: "main.rs".into(), kind: MentionKind::File }];
    host.history_entries = vec![HistoryEntry {
        id: "h1".into(),
        prompt: "First".into(),
        prompt_preview: "First".into(),
        reply_preview: Some("Ok".into()),
        reply_status: ReplyStatus::Answered,
        created_at: Some(1.0),
        attachment_count: None,
        fork_message_id: None,
    }];
    let mut h = mount(host);
    let opaque = |h: &aiden_rune_test::Harness<FakeComposerHost>, key: &str| {
        let fill = h.by_key(key).unwrap_or_else(|| panic!("{key} is open")).info.fill;
        assert!(fill.a >= 0.999, "{key} must be opaque, got {fill:?}");
    };
    let translucent = |h: &aiden_rune_test::Harness<FakeComposerHost>, key: &str| {
        let fill = h.by_key(key).unwrap_or_else(|| panic!("{key} is open")).info.fill;
        assert!((fill.a - 0.98).abs() < 0.005, "{key} is bg-popover/98, got {fill:?}");
    };

    // Approvals, opened by click.
    assert!(h.click(APPROVALS_TRIGGER_KEY));
    h.settle();
    opaque(&h, APPROVALS_OPTIONS_KEY);
    h.press("Escape");
    h.settle();
    assert!(h.by_key(APPROVALS_OPTIONS_KEY).is_none());

    // Approvals, opened by keyboard Enter on trigger.
    h.focus(APPROVALS_TRIGGER_KEY);
    h.press("Enter");
    h.settle();
    opaque(&h, APPROVALS_OPTIONS_KEY);
    h.press("Escape");
    h.settle();

    // The busy mode menu.
    assert!(h.click("composer-busy-mode"));
    h.settle();
    opaque(&h, "composer-busy-menu");
    h.press("Escape");
    h.settle();

    // History tray, slash palette and `@` picker: `bg-popover/98 backdrop-blur-xl`.
    h.focus(COMPOSER_INPUT_KEY);
    h.press("ArrowUp");
    h.settle();
    translucent(&h, HISTORY_KEY);
    h.press("Escape");
    h.type_text("/co");
    h.settle();
    translucent(&h, "slash-palette-overlay");
    h.update(|s, _| s.state.edit = rune::TextEdit::new(""));
    h.focus(COMPOSER_INPUT_KEY);
    h.type_text("@ma");
    h.settle();
    translucent(&h, MENTION_PICKER_KEY);
}

/// 5k: `@` in a workspace picks a file into one chip that Backspace removes whole.
#[test]
fn at_mention_in_workspace_picks_chip_and_backspace_removes_whole() {
    let mut host = FakeComposerHost::new().with_workspaces(vec![WorkspaceEntry::new("ws", "Repo", 1_000)], Some("ws"));
    host.workspace_files = vec![
        MentionCandidate { path: "docs/guide.md".into(), name: "guide.md".into(), kind: MentionKind::File },
        MentionCandidate { path: "src/main.rs".into(), name: "main.rs".into(), kind: MentionKind::File },
    ];
    let mut h = mount(host);
    h.focus(COMPOSER_INPUT_KEY);

    h.type_text("Review @ma");
    h.settle();
    assert!(h.by_role("listbox", "Workspace files").is_some());
    assert!(h.by_role("option", "src/main.rs").is_some());

    h.press("Enter");
    h.settle();
    assert!(h.by_role("listbox", "Workspace files").is_none());
    assert_eq!(h.state().draft(), "Review ");
    assert!(h.by_role("list", "Mentioned files").is_some());
    assert!(h.by_role("button", "Remove mention src/main.rs").is_some());
    assert!(focused_on(&h, COMPOSER_INPUT_KEY));

    // Move caret to 0 -> Backspace removes the entire chip whole.
    h.update(|s, _| s.state.edit.set_caret(0));
    h.press("Backspace");
    h.settle();
    assert!(h.state().state.mentions.is_empty());
    assert!(h.by_role("list", "Mentioned files").is_none());

    // Pick again and send -> formatted `@src/main.rs` prefixes the submitted text.
    h.update(|s, _| s.state.edit.set_caret(s.state.edit.text.len()));
    h.type_text("@gui");
    h.press("Enter");
    h.settle();
    h.press("Enter");
    assert_eq!(h.state().sent.len(), 1);
    assert_eq!(h.state().sent[0].0.text, "@docs/guide.md Review");
}

/// 5l: Composer squircle follows viewport resize and draft growth without clipping controls.
#[test]
fn squircle_follows_resize_and_draft_growth_without_clipping_controls() {
    let host = FakeComposerHost::new();
    let mut h = mount(host);

    h.rt.set_viewport((900.0, 640.0), 1.0);
    h.rt.frame(0.0);
    h.settle();
    let wide_shell = h.by_key(COMPOSER_KEY).expect("shell").info.rect;

    h.rt.set_viewport((540.0, 640.0), 1.0);
    h.rt.frame(0.0);
    h.settle();
    let narrow_shell = h.by_key(COMPOSER_KEY).expect("shell").info.rect;
    assert!(narrow_shell[2] < wide_shell[2], "squircle width follows resize: {narrow_shell:?} < {wide_shell:?}");

    h.focus(COMPOSER_INPUT_KEY);
    h.type_text("Line 1\nLine 2\nLine 3\nLine 4\nLine 5");
    h.rt.frame(0.0);
    h.settle();
    let grown_shell = h.by_key(COMPOSER_KEY).expect("shell").info.rect;
    assert!(grown_shell[3] > narrow_shell[3], "squircle height grows with draft: {grown_shell:?} > {narrow_shell:?}");

    for control in ["composer-attach", "composer-send"] {
        let btn = h.by_key(control).expect(control).info.rect;
        assert!(
            btn[0] >= grown_shell[0]
                && btn[0] + btn[2] <= grown_shell[0] + grown_shell[2]
                && btn[1] >= grown_shell[1]
                && btn[1] + btn[3] <= grown_shell[1] + grown_shell[3],
            "{control} clipped outside squircle {grown_shell:?}: {btn:?}"
        );
    }
}

/// 5m & 5n: Workspace bar auto-hides after sending and exposes canonical accessibility labels.
#[test]
fn workspace_bar_auto_hides_after_sending_and_exposes_a11y_labels() {
    let host = FakeComposerHost::new().with_workspaces(
        vec![
            WorkspaceEntry::new("api", "api", 10),
            WorkspaceEntry { no_workspace: true, ..WorkspaceEntry::new("none", "No workspace", 5) },
        ],
        Some("api"),
    );
    let mut h = mount(host);
    h.settle();

    assert!(h.by_role("group", "Composer workspace bar").is_some());
    assert!(h.by_role("button", "api. Choose a workspace.").is_some());

    // Sending (which transitions chat to has_messages = true) auto-hides the bar.
    h.focus(COMPOSER_INPUT_KEY);
    h.type_text("Hello workspace");
    h.press("Enter");
    assert_eq!(h.state().sent.len(), 1);
    h.update(|s, _| s.snap.has_messages = true);
    h.settle();
    assert!(h.by_role("group", "Composer workspace bar").is_none());

    // Also verify No workspace label on a fresh draft.
    h.update(|s, _| {
        s.snap.has_messages = false;
        s.snap.active_workspace_id = Some("none".to_owned());
    });
    h.settle();
    assert!(h.by_role("button", "No workspace. Choose a workspace.").is_some());
}

/// rust-only: the mic's status names a slow model load only while its transcription waits.
#[test]
fn the_composer_names_a_slow_model_load_while_it_transcribes() {
    let notice = |transcribing: bool, loading_model: bool| {
        let mut host = FakeComposerHost::new();
        host.voice = Some(aiden_feature_composer::ComposerVoiceInput {
            transcribing,
            loading_model,
            ..aiden_feature_composer::ComposerVoiceInput::default()
        });
        let h = mount(host);
        h.by_key("composer-loading-model").map(|node| (node.info.role.to_owned(), node.info.text.clone()))
    };
    assert_eq!(notice(true, true), Some(("status".to_owned(), Some("Loading model…".to_owned()))));
    assert_eq!(notice(true, false), None);
    assert_eq!(notice(false, true), None);
}

/// rust-only (`#1128`): quiet_context_meter hides the meter while pressure is healthy (<80%)
/// and surfaces it when approaching the limit or compacting.
#[test]
fn quiet_context_meter_hides_while_healthy_and_surfaces_when_approaching_or_compacting() {
    let pressure = |pct: f64| aiden_composer_core::context_pressure::ChatContextPressure {
        context_tokens: 42_000.0,
        context_window: 128_000.0,
        input_budget_tokens: 100_000.0,
        reserved_tokens: 28_000.0,
        percent_of_window: pct * 0.78,
        percent_of_usable_input: pct,
        should_compact: pct >= 95.0,
        compacted: None,
        message_tokens: 30_000.0,
        static_tokens: 12_000.0,
        provider_usage_tokens: None,
        added_after_usage_anchor_tokens: None,
        compressible_history_messages: 4.0,
        source: aiden_composer_core::context_pressure::ContextPressureSource::Estimated,
        computed_at: 1_789_000_000_000.0,
        breakdown: None,
        prompt_cache: None,
        last_cache_miss: None,
    };

    let mut healthy = FakeComposerHost::new();
    healthy.snap.show_context_meter = true;
    healthy.snap.quiet_context_meter = true;
    healthy.snap.context = Some(pressure(42.0));
    let h = mount(healthy);
    assert!(h.by_key(aiden_feature_composer::METER_KEY).is_none(), "hidden while healthy & closed");

    let mut approaching = FakeComposerHost::new();
    approaching.snap.show_context_meter = true;
    approaching.snap.quiet_context_meter = true;
    approaching.snap.context = Some(pressure(82.0));
    let h = mount(approaching);
    assert!(h.by_key(aiden_feature_composer::METER_KEY).is_some(), "shown when approaching >=80%");

    let mut compacting = FakeComposerHost::new();
    compacting.snap.show_context_meter = true;
    compacting.snap.quiet_context_meter = true;
    compacting.snap.compacting = true;
    compacting.snap.context = Some(pressure(42.0));
    let h = mount(compacting);
    assert!(h.by_key(aiden_feature_composer::METER_KEY).is_some(), "shown while compacting");
}

/// rust-only (`#1153` UI-06 M6): host-supplied Status banners and composer Environment/Attention
/// banners render in one unified priority stack (`spending` above Status above `approval`).
#[test]
fn unified_composer_banner_stack_orders_spending_above_status_above_approval() {
    use aiden_ui::components::banner_stack::{BannerGroup, BannerSlot};
    let mut host = FakeComposerHost::new();
    host.fill_slots = true;
    host.snap.spending = Some(aiden_feature_composer::SpendingStatus {
        bot_name: None,
        bot: false,
        period: "day".to_owned(),
        limit_usd: 10.0,
        extra_usd: 0.0,
        spent_usd: 10.0,
        state: aiden_feature_composer::SpendingState::Reached,
    });
    host.extra_banners = Some(std::rc::Rc::new(|p: &aiden_ui::Pal, t: &aiden_ui::Type| {
        vec![BannerSlot::custom(
            "host-goal-bar",
            BannerGroup::Status,
            rune::el().key("host-goal-bar-card").h(28.0).child(rune::text("Goal active").font(t.small).color(p.text)),
        )]
    }));
    host.approval_slot = Some(Box::new(|p: &aiden_ui::Pal, t: &aiden_ui::Type| {
        rune::el().key("test-approval-card").h(44.0).child(rune::text("Approve command").font(t.small).color(p.text))
    }));
    let h = mount(host);
    let spending_y = h.by_key("spending-notice").expect("spending notice").info.rect[1];
    let status_y = h.by_key("host-goal-bar-card").expect("host status banner").info.rect[1];
    let approval_y = h.by_key("test-approval-card").expect("approval card").info.rect[1];
    assert!(
        spending_y < status_y && status_y < approval_y,
        "Environment spending ({spending_y}) < Status ({status_y}) < Attention approval ({approval_y})"
    );
}

/// rust-only (`#1153` UI-06 M8): a tall approval card inside `composer()` shrinks to stay inside
/// a short viewport instead of being pushed out through the top.
#[test]
fn tall_approval_card_shrinks_inside_composer_in_short_viewport() {
    let mut host = FakeComposerHost::new();
    host.fill_slots = true;
    host.approval_slot = Some(Box::new(|p: &aiden_ui::Pal, t: &aiden_ui::Type| {
        let mut body = rune::col().w_full().gap(4.0);
        for i in 0..24 {
            body = body.child(rune::text(format!("Detail line {i}")).font(t.small).color(p.text2));
        }
        rune::col()
            .key("tall-approval-card")
            .w_full()
            .shrink()
            .min_h(0.0)
            .child(rune::text("Approve shell command").key("tall-approval-heading").font(t.small_strong).color(p.text))
            .child(rune::col().w_full().grow(1.0).shrink().min_h(0.0).scroll(rune::ScrollSpec::default()).child(body))
            .child(rune::text("Allow once").key("tall-approval-allow").font(t.small_strong).color(p.accent_text))
    }));
    let h = aiden_rune_test::Harness::mount(
        host,
        |s, cx| rune::col().w_full().h_full().justify_end().child(aiden_feature_composer::view(s, cx)),
        (760.0, 260.0),
        false,
    );
    let card = h.by_key("tall-approval-card").expect("approval card mounted").info.rect;
    let heading = h.by_key("tall-approval-heading").expect("heading mounted").info.rect;
    let allow = h.by_key("tall-approval-allow").expect("allow mounted").info.rect;
    assert!(card[1] >= -0.5, "approval card must not overflow above top edge: {card:?}");
    assert!(heading[1] >= -0.5, "approval heading must stay visible in short viewport: {heading:?}");
    assert!(allow[1] + allow[3] <= 260.5, "approval actions must stay inside viewport: {allow:?}");
}

/// rust-only (`ScrollAreaFooterStack` parity): when a tall composer (12 image chips + 10-line draft
/// + banner) exceeds a short viewport, excess leaves through the top so input and Send stay in view.
#[test]
fn tall_composer_with_many_attachments_keeps_input_and_send_in_short_viewport() {
    use aiden_ui::components::banner_stack::{BannerGroup, BannerSlot};
    let mut host = FakeComposerHost::new();
    host.fill_slots = true;
    host.extra_banners = Some(std::rc::Rc::new(|p: &aiden_ui::Pal, t: &aiden_ui::Type| {
        vec![BannerSlot::custom(
            "tall-top-strip",
            BannerGroup::Environment,
            rune::el()
                .key("tall-top-strip-card")
                .w_full()
                .h(56.0)
                .child(rune::text("Get started").font(t.small).color(p.text)),
        )]
    }));
    for i in 0..12 {
        host.state.attachments.push(aiden_protocol::Attachment {
            id: format!("img-{i}"),
            name: format!("Pasted image {i}.png").into(),
            mime_type: "image/png".to_owned(),
            kind: aiden_protocol::AttachmentKind::Image,
            size: 1024.0,
            data: Some("AQID".to_owned()),
            sha256: None,
            width: None,
            height: None,
            url: None,
            text: None,
            extra: Default::default(),
        });
    }
    host.state.edit.text = (1..=10).map(|i| format!("Line {i} of a long message")).collect::<Vec<_>>().join("\n");
    let viewport_h = 460.0_f32;
    let h = aiden_rune_test::Harness::mount(
        host,
        |s, cx| {
            rune::col()
                .w_full()
                .h_full()
                .min_h(0.0)
                .child(rune::col().w_full().grow(1.0).shrink().min_h(0.0).child(rune::el().h(120.0)))
                .child(
                    rune::col()
                        .w_full()
                        .shrink()
                        .min_h(0.0)
                        .justify_end()
                        .pt(12.0)
                        .pb(20.0)
                        .child(aiden_feature_composer::view(s, cx)),
                )
        },
        (740.0, viewport_h),
        false,
    );
    let send = h.by_role("button", "Send message").expect("Send message button").info.rect;
    let input = h.by_key(aiden_feature_composer::COMPOSER_INPUT_KEY).expect("composer input").info.rect;
    assert!(send[1] + send[3] <= viewport_h + 0.5, "Send must stay within {viewport_h}px viewport: {send:?}");
    assert!(input[1] + input[3] <= viewport_h + 0.5, "input must stay within {viewport_h}px viewport: {input:?}");
}
