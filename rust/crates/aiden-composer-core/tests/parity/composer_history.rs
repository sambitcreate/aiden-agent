//! port-of: renderer/lib/composer-history.test.ts

use std::collections::BTreeSet;

use aiden_composer_core::history::{
    BOT_FAILED_TURN_TEXT, BotEntry, CLOSED_COMPOSER_HISTORY, ReplyStatus, composer_history_from_bot_entries,
    composer_history_from_messages, detach_composer_history, dismiss_composer_history, follow_composer_history,
    format_history_prompt_preview, format_history_reply_preview, open_composer_history, reconcile_composer_history,
    resolve_composer_history_index, select_composer_history_entry, step_composer_history_down,
    step_composer_history_up,
};
use aiden_json::{Value, json};
use aiden_protocol::ChatMessage;
use aiden_shared::silent_reply::BOT_SILENT_REPLY;

fn msg(id: &str, role: &str, content: &str, extra: Value) -> ChatMessage {
    let mut value = json!({ "id": id, "role": role, "content": content, "createdAt": 1000 });
    if let (Some(object), Some(extra)) = (value.as_object_mut(), extra.as_object()) {
        for (key, item) in extra.iter() {
            object.insert(key.clone(), item.clone());
        }
    }
    aiden_json::from_value(value).expect("message")
}

fn plain(id: &str, role: &str, content: &str) -> ChatMessage {
    msg(id, role, content, json!({}))
}

fn shape(entries: &[aiden_composer_core::history::HistoryEntry]) -> Vec<(String, ReplyStatus, Option<String>)> {
    entries.iter().map(|e| (e.id.clone(), e.reply_status, e.reply_preview.clone())).collect()
}

fn row(id: &str, status: ReplyStatus, preview: Option<&str>) -> (String, ReplyStatus, Option<String>) {
    (id.to_owned(), status, preview.map(str::to_owned))
}

/// ts: composerHistoryFromMessages filters non-person turns, preserves order, and pairs replies
#[test]
fn composerhistoryfrommessages_filters_non_person_turns_preserves_order_and_pairs_replies() {
    let messages = vec![
        plain("s0", "system", "System prompt"),
        msg(
            "u1",
            "user",
            "Plan the release\nwith milestones",
            json!({
                "createdAt": 100,
                "attachments": [{ "id": "a1", "name": "spec.md", "mimeType": "text/plain", "kind": "text", "size": 20 }],
            }),
        ),
        msg(
            "a1",
            "assistant",
            "## Release Plan\n> - Ship **v2.0** via [checklist](https://example.com)\n```c++ title=\"demo\"\nconst ok = true;\n```\n~~~sh\necho done\n~~~",
            json!({ "createdAt": 200 }),
        ),
        msg(
            "n1",
            "user",
            "CI failed on PR #12",
            json!({
                "notice": { "version": 1, "source": "pull_request", "tone": "failure", "title": "CI failed", "summary": "lint" },
            }),
        ),
        plain("a-notice", "assistant", "I looked at the CI failure."),
        msg("lead-1", "user", "Check the child build", json!({ "fromLeadChat": true })),
        plain("a-lead", "assistant", "Checked."),
        msg(
            "u-empty",
            "user",
            "   \n  ",
            json!({
                "attachments": [{ "id": "img1", "name": "shot.png", "mimeType": "image/png", "kind": "image", "size": 10 }],
            }),
        ),
        plain("a-empty", "assistant", "Nice screenshot."),
        msg("u2", "user", "Summarize the diff", json!({ "inputSource": "voice", "createdAt": 300 })),
        msg(
            "a2",
            "assistant",
            "",
            json!({
                "providerFailure": { "version": 1, "category": "rate_limit", "attempts": 1, "retryExhausted": false },
            }),
        ),
        msg(
            "u3",
            "user",
            "Deploy with secret",
            json!({ "createdAt": 400, "hookBlocked": { "reason": "Blocked secret pattern" } }),
        ),
        msg("u4", "user", "Write release notes", json!({ "createdAt": 500 })),
    ];
    let forkable: BTreeSet<String> = ["u1", "u2"].iter().map(|s| (*s).to_owned()).collect();
    let entries = composer_history_from_messages(&messages, Some(&forkable));
    assert_eq!(entries.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(), vec!["u1", "u2", "u3", "u4"]);
    assert_eq!(entries[0].prompt, "Plan the release\nwith milestones");
    assert_eq!(entries[0].prompt_preview, "Plan the release with milestones");
    assert_eq!(entries[0].reply_status, ReplyStatus::Answered);
    assert_eq!(
        entries[0].reply_preview.as_deref(),
        Some("Release Plan Ship v2.0 via checklist const ok = true; echo done")
    );
    assert_eq!(entries[0].attachment_count, Some(1));
    assert_eq!(entries[0].fork_message_id.as_deref(), Some("u1"));
    assert_eq!(entries[1].reply_status, ReplyStatus::Failed);
    assert_eq!(
        entries[1].reply_preview.as_deref(),
        Some("The model provider is receiving too many requests. Wait a moment and try again.")
    );
    assert_eq!(entries[1].fork_message_id.as_deref(), Some("u2"));
    assert_eq!(entries[2].reply_status, ReplyStatus::Blocked);
    assert_eq!(entries[2].reply_preview.as_deref(), Some("Blocked secret pattern"));
    assert_eq!(entries[2].fork_message_id, None);
    assert_eq!(entries[3].reply_status, ReplyStatus::Pending);
    assert_eq!(entries[3].reply_preview, None);
}

/// ts: composerHistoryFromMessages distinguishes non-latest unanswered ('none'), trailing pending, and non-text replies
#[test]
fn composerhistoryfrommessages_distinguishes_non_latest_unanswered_none_trailing_pending_and_non_text_replies() {
    let messages = vec![
        plain("u1", "user", "Wait for tests"),
        msg(
            "n1",
            "user",
            "Tests finished",
            json!({
                "notice": { "version": 1, "source": "check", "tone": "success", "title": "Tests passed", "summary": "ok" },
            }),
        ),
        plain("a-notice", "assistant", "Notice reply should not belong to u1"),
        plain("u2", "user", "Draw a chart"),
        msg(
            "a2",
            "assistant",
            "",
            json!({ "htmlArtifacts": [{ "id": "art-1", "title": "Chart", "kind": "html", "status": "ready" }] }),
        ),
        plain("u3", "user", "Send screenshot"),
        msg(
            "a3",
            "assistant",
            "",
            json!({
                "attachments": [{ "id": "img-1", "name": "out.png", "mimeType": "image/png", "kind": "image", "size": 12 }],
            }),
        ),
        plain("u4", "user", "Still running"),
    ];
    assert_eq!(
        shape(&composer_history_from_messages(&messages, None)),
        vec![
            row("u1", ReplyStatus::None, None),
            row("u2", ReplyStatus::Answered, Some("Visual reply")),
            row("u3", ReplyStatus::Answered, Some("Attachment reply")),
            row("u4", ReplyStatus::Pending, None),
        ]
    );
}

/// ts: composerHistoryFromMessages reports timeline-only cancelled turns as stopped and failed turns as failed
#[test]
fn composerhistoryfrommessages_reports_timeline_only_cancelled_turns_as_stopped_and_failed_turns_as_failed() {
    let timeline = |status: &str| json!({ "timeline": { "version": 1, "generationId": format!("g-{status}"), "status": status, "startedAt": 1000, "steps": [] } });
    let messages = vec![
        plain("u1", "user", "Write the summary"),
        msg("a1", "assistant", "Partial **summary** so", timeline("cancelled")),
        plain("u2", "user", "Try once more"),
        msg("a2", "assistant", "", timeline("cancelled")),
        plain("u3", "user", "And again"),
        msg("a3", "assistant", "Half an answer", timeline("failed")),
        plain("u4", "user", "Last try"),
        msg("a4", "assistant", "", timeline("failed")),
    ];
    assert_eq!(
        shape(&composer_history_from_messages(&messages, None)),
        vec![
            row("u1", ReplyStatus::Stopped, Some("Partial summary so")),
            row("u2", ReplyStatus::Stopped, None),
            row("u3", ReplyStatus::Failed, Some("Half an answer")),
            row("u4", ReplyStatus::Failed, None),
        ]
    );
}

/// ts: composerHistoryFromBotEntries handles failed_turn, silent replies, stopped turns, non-text outputs, and turn boundaries
#[test]
fn composerhistoryfrombotentries_handles_failed_turn_silent_replies_stopped_turns_non_text_outputs_and_turn_boundaries()
{
    let raw = json!([
        { "id": "r1", "type": "routine", "label": "Morning check", "text": "Check inbox", "at": 10 },
        { "id": "a0", "type": "assistant", "text": "Inbox clear.", "toolCalls": [], "stopReason": "stop", "at": 11 },
        { "id": "u1", "type": "user", "text": "Draft the update", "imageCount": 2, "at": 20 },
        { "id": "a1-silent", "type": "assistant", "text": BOT_SILENT_REPLY, "toolCalls": [], "stopReason": "stop", "at": 21 },
        { "id": "a1", "type": "assistant", "text": "Here is **the update**.", "toolCalls": [], "stopReason": "stop", "at": 22 },
        { "id": "u2", "type": "user", "text": "Check before reset", "imageCount": 0, "at": 23 },
        { "id": "n1", "type": "notice", "notice": "session_reset" },
        { "id": "a-after-reset", "type": "assistant", "text": "Fresh session greeting.", "toolCalls": [], "stopReason": "stop", "at": 24 },
        { "id": "u3", "type": "user", "text": "Idle check", "imageCount": 0, "at": 25 },
        { "id": "p1", "type": "peer", "exchangeId": "ex-1", "direction": "received", "peerBotId": "b2", "peerName": "Ops", "messageKind": "request", "at": 26 },
        { "id": "a-peer", "type": "assistant", "text": "Answering Ops.", "toolCalls": [], "stopReason": "stop", "at": 27 },
        { "id": "u4", "type": "user", "text": "Retry deployment", "imageCount": 0, "at": 30 },
        { "id": "f1", "type": "failed_turn", "retryText": "Retry deployment", "errorMessage": "Gateway 503", "at": 31 },
        { "id": "u5", "type": "user", "text": "Second try", "imageCount": 0, "at": 32 },
        { "id": "f2", "type": "failed_turn", "retryText": "Second try", "at": 33 },
        { "id": "u6", "type": "user", "text": "Long search", "imageCount": 0, "at": 34 },
        { "id": "a6", "type": "assistant", "text": "", "toolCalls": [], "stopReason": "aborted", "at": 35 },
        { "id": "u7", "type": "user", "text": "Take a photo", "imageCount": 0, "at": 36 },
        { "id": "a7", "type": "assistant", "text": BOT_SILENT_REPLY, "toolCalls": [], "stopReason": "stop", "at": 37 },
        { "id": "img1", "type": "shared_image", "name": "snap.png", "mimeType": "image/png", "size": 100, "data": "abc" },
        { "id": "u8", "type": "user", "text": "Update notes", "imageCount": 0, "at": 38 },
        { "id": "file1", "type": "file", "path": "notes.md", "operation": "edited", "at": 39 },
        { "id": "u9", "type": "user", "text": "   ", "imageCount": 1, "at": 40 },
    ]);
    let entries: Vec<BotEntry> =
        raw.as_array().map(|items| items.iter().map(BotEntry::from_value).collect()).unwrap_or_default();
    let history = composer_history_from_bot_entries(&entries);
    assert_eq!(
        shape(&history),
        vec![
            row("u1", ReplyStatus::Answered, Some("Here is the update.")),
            row("u2", ReplyStatus::None, None),
            row("u3", ReplyStatus::None, None),
            row("u4", ReplyStatus::Failed, Some("Gateway 503")),
            row("u5", ReplyStatus::Failed, Some(BOT_FAILED_TURN_TEXT)),
            row("u6", ReplyStatus::Stopped, None),
            row("u7", ReplyStatus::Answered, Some("Shared an image")),
            row("u8", ReplyStatus::Answered, Some("Updated notes.md")),
        ]
    );
    assert_eq!(history[0].attachment_count, Some(2));
    assert_eq!(history[0].fork_message_id, None);
}

/// rust-only: v0.75.0 "composerHistoryFromBotEntries ignores marker-shaped silent lookalikes while keeping genuine short replies"
#[test]
fn composerhistoryfrombotentries_ignores_marker_shaped_silent_lookalikes_while_keeping_genuine_short_replies() {
    let silent = ["[silent]", "[[SILENT]]", "[NO_UPDATE]", "(no update)", "[[]]"];
    let spoken = ["No reply.", "No updates today.", "Silent mode is on."];
    let entries: Vec<BotEntry> = (1..)
        .zip(silent.iter().chain(&spoken))
        .flat_map(|(at, reply)| {
            let (user, answer) = (format!("u{at}"), format!("a{at}"));
            [
                json!({ "id": user, "type": "user", "text": "Any updates?", "imageCount": 0, "at": 2 * at }),
                json!({ "id": answer, "type": "assistant", "text": *reply, "toolCalls": [], "stopReason": "stop", "at": 2 * at + 1 }),
            ]
        })
        .map(|entry| BotEntry::from_value(&entry))
        .collect();
    assert_eq!(
        shape(&composer_history_from_bot_entries(&entries)),
        vec![
            row("u1", ReplyStatus::None, None),
            row("u2", ReplyStatus::None, None),
            row("u3", ReplyStatus::None, None),
            row("u4", ReplyStatus::None, None),
            row("u5", ReplyStatus::None, None),
            row("u6", ReplyStatus::Answered, Some("No reply.")),
            row("u7", ReplyStatus::Answered, Some("No updates today.")),
            row("u8", ReplyStatus::Answered, Some("Silent mode is on.")),
        ]
    );
}

/// ts: formatHistoryReplyPreview preserves snake_case identifiers, strips nested markdown prefixes, and safely clips surrogate pairs
#[test]
fn formathistoryreplypreview_preserves_snake_case_identifiers_strips_nested_markdown_prefixes_and_safely_clips_surrogate_pairs()
 {
    assert_eq!(
        format_history_reply_preview("> # Heading\n> 1. Updated `my_helper_fn` in **snake_case_module**"),
        "Heading Updated my_helper_fn in snake_case_module"
    );
    let clipped = format_history_prompt_preview(&"🚀".repeat(120));
    assert!(clipped.ends_with('…'));
    assert!(!clipped.contains('\u{FFFD}'));
    // A Rust string cannot hold a lone surrogate; the unit before the ellipsis is a whole emoji.
    assert!(clipped.trim_end_matches('…').chars().all(|c| c == '🚀'));
}

/// ts: history state transitions: open, step up/down, clamp, restore draft, select, detach, reconcile
#[test]
fn history_state_transitions_open_step_up_down_clamp_restore_draft_select_detach_reconcile() {
    let entries = composer_history_from_messages(
        &[
            plain("u1", "user", "First prompt"),
            plain("a1", "assistant", "First reply"),
            plain("u2", "user", "Second prompt"),
            plain("a2", "assistant", "Second reply"),
            plain("u3", "user", "Third prompt"),
            plain("a3", "assistant", "Third reply"),
        ],
        None,
    );
    assert_eq!(open_composer_history(&[], ""), None);
    let opened = open_composer_history(&entries, "").expect("opened");
    assert_eq!(opened.text, "Third prompt");
    assert_eq!(opened.state.active_id.as_deref(), Some("u3"));
    assert_eq!(resolve_composer_history_index(&entries, &opened.state), Some(2));

    let up1 = step_composer_history_up(&entries, &opened.state).expect("up1");
    assert_eq!((up1.text.as_str(), up1.state.active_id.as_deref()), ("Second prompt", Some("u2")));
    let up2 = step_composer_history_up(&entries, &up1.state).expect("up2");
    assert_eq!((up2.text.as_str(), up2.state.active_id.as_deref()), ("First prompt", Some("u1")));
    let clamped = step_composer_history_up(&entries, &up2.state).expect("clamped");
    assert_eq!((clamped.text.as_str(), clamped.state.active_id.as_deref()), ("First prompt", Some("u1")));

    let down1 = step_composer_history_down(&entries, &clamped.state).expect("down1");
    assert_eq!((down1.closed, down1.text.as_str()), (false, "Second prompt"));
    let down2 = step_composer_history_down(&entries, &down1.state).expect("down2");
    assert_eq!((down2.closed, down2.text.as_str()), (false, "Third prompt"));
    let close = step_composer_history_down(&entries, &down2.state).expect("close");
    assert_eq!((close.closed, close.text.as_str()), (true, ""));
    assert_eq!(close.state, CLOSED_COMPOSER_HISTORY);

    let selected = select_composer_history_entry(&entries, "u1").expect("selected");
    assert_eq!(selected.text, "First prompt");
    assert_eq!(selected.state, CLOSED_COMPOSER_HISTORY);

    let with_draft = open_composer_history(&entries, "draft").expect("draft");
    let dismissed = dismiss_composer_history(&with_draft.state);
    assert_eq!(dismissed.text, "draft");
    assert_eq!(dismissed.state, CLOSED_COMPOSER_HISTORY);
    assert_eq!(detach_composer_history(), CLOSED_COMPOSER_HISTORY);

    let mut appended = entries.clone();
    appended.extend(composer_history_from_messages(&[plain("u4", "user", "Fourth prompt")], None));
    assert_eq!(reconcile_composer_history(&appended, &up1.state).active_id.as_deref(), Some("u2"));
    let fallback = reconcile_composer_history(&entries[..1], &up1.state);
    assert!(fallback.open);
    assert_eq!(fallback.active_id.as_deref(), Some("u1"));
    assert_eq!(reconcile_composer_history(&[], &up1.state), CLOSED_COMPOSER_HISTORY);
}

/// rust-only (the effect on `reconciledHistory` in renderer/components/composer.tsx:1373-1385).
#[test]
fn open_history_follows_the_sent_messages() {
    let entries = composer_history_from_messages(
        &[plain("u1", "user", "First prompt"), plain("u2", "user", "Second prompt")],
        None,
    );
    let open = open_composer_history(&entries, "draft").expect("open");
    assert_eq!(follow_composer_history(&entries, &open.state), None, "nothing changed");
    assert_eq!(follow_composer_history(&entries[..1], &CLOSED_COMPOSER_HISTORY), None);
    let moved = follow_composer_history(&entries[..1], &open.state).expect("the highlighted message is gone");
    assert_eq!((moved.text.as_str(), moved.state.active_id.as_deref()), ("First prompt", Some("u1")));
    assert_eq!(moved.state.saved_draft, "draft");
    let closed = follow_composer_history(&[], &moved.state).expect("no messages are left");
    assert_eq!((closed.text.as_str(), closed.state), ("draft", CLOSED_COMPOSER_HISTORY));
}
