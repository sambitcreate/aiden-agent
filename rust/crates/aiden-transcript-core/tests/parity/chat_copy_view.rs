//! port-of: renderer/lib/chat-copy-view.test.ts

use aiden_json::{Object, from_value, json};
use aiden_protocol::ChatMessage;
use aiden_transcript_core::chat_copy_view::{
    ForkTurnOptions, MAX_VISIBLE_COPY_MESSAGES, filter_fork_turn_choices, fork_summary_rows, fork_turn_eligibility,
    with_fork_lineage,
};

fn msg(id: &str, role: &str, content: impl Into<String>, created_at: i64) -> ChatMessage {
    from_value(json!({
        "id": id,
        "role": role,
        "content": content.into(),
        "createdAt": created_at,
    }))
    .unwrap()
}

/// ts: fork labels read only a bounded prefix and preserve code points
#[test]
fn fork_labels_read_only_a_bounded_prefix_and_preserve_code_points() {
    let mut content = " ".repeat(255);
    content.push_str("😀 ignored");
    content.push_str(&"never scanned".repeat(100_000));
    let result = fork_turn_eligibility(
        &[msg("u", "user", content, 1), msg("a", "assistant", "answer", 2)],
        ForkTurnOptions::default(),
    );
    assert_eq!(result.turns.first().map(|t| t.label.as_str()), Some("😀"));
}

/// ts: copy eligibility stops at the shared limit and keeps only searchable eligible turns
#[test]
fn copy_eligibility_stops_at_the_shared_limit_and_keeps_only_searchable_eligible_turns() {
    let messages: Vec<ChatMessage> = (0..=MAX_VISIBLE_COPY_MESSAGES)
        .map(|index| {
            let role = if index % 2 == 0 { "user" } else { "assistant" };
            msg(&format!("m-{index}"), role, format!("turn {index}"), index as i64)
        })
        .collect();
    let result = fork_turn_eligibility(&messages, ForkTurnOptions::default());
    assert!(result.clone_blocked);
    assert_eq!(
        result.turns.last().map(|t| t.id.as_str()),
        Some(format!("m-{}", MAX_VISIBLE_COPY_MESSAGES - 1)).as_deref()
    );
    assert_eq!(filter_fork_turn_choices(&result.turns, "").len(), 100);
    assert_eq!(filter_fork_turn_choices(&result.turns, "1").first().map(|t| t.turn_number), Some(1));
    assert!(filter_fork_turn_choices(&result.turns, &"x".repeat(257)).is_empty());
}

/// ts: each fork choice points Edit in fork at the prompt that opened its turn
#[test]
fn each_fork_choice_points_edit_in_fork_at_the_prompt_that_opened_its_turn() {
    let result = fork_turn_eligibility(
        &[
            msg("system", "system", "hidden", 0),
            msg("u1", "user", "first", 1),
            msg("a1", "assistant", "one", 2),
            msg("a1b", "assistant", "one more", 3),
            msg("u2", "user", "second", 4),
            msg("a2", "assistant", "two", 5),
        ],
        ForkTurnOptions::default(),
    );
    let pairs: Vec<(&str, Option<&str>)> =
        result.turns.iter().map(|t| (t.id.as_str(), t.user_message_id.as_deref())).collect();
    assert_eq!(pairs, vec![("a1", Some("u1")), ("a1b", Some("u1")), ("a2", Some("u2"))]);
}

/// ts: Bot chats offer no Edit in fork, including on their first prompt
#[test]
fn bot_chats_offer_no_edit_in_fork_including_on_their_first_prompt() {
    let messages = vec![
        msg("u1", "user", "first", 1),
        msg("a1", "assistant", "one", 2),
        msg("u2", "user", "second", 3),
        msg("a2", "assistant", "two", 4),
    ];
    let result = fork_turn_eligibility(&messages, ForkTurnOptions { edit_in_fork: false });
    let ids: Vec<&str> = result.turns.iter().map(|t| t.id.as_str()).collect();
    assert_eq!(ids, vec!["a1", "a2"]);
    assert!(result.turns.iter().all(|turn| turn.user_message_id.is_none()));
}

/// ts: a fork summary update replaces or clears only the cached chat's lineage
#[test]
fn a_fork_summary_update_replaces_or_clears_only_the_cached_chats_lineage() {
    let mut chat = Object::new();
    chat.insert("id", "fork".into());
    chat.insert("title", "Fork".into());
    chat.insert(
        "forkedFrom",
        json!({
            "chatId": "source",
            "messageId": "a1",
            "position": "after",
            "at": 1,
            "summary": { "state": "pending", "afterMessageId": "a1" },
        }),
    );

    let ready = json!({
        "chatId": "source",
        "messageId": "a1",
        "position": "after",
        "at": 1,
        "summary": { "state": "ready", "afterMessageId": "a1", "text": "Done." },
    });
    let updated = with_fork_lineage(&chat, Some(ready.clone()));
    assert_eq!(updated.get("id").and_then(|v| v.as_str()), Some("fork"));
    assert_eq!(updated.get("title").and_then(|v| v.as_str()), Some("Fork"));
    assert_eq!(updated.get("forkedFrom"), Some(&ready));
    assert_eq!(
        chat.get("forkedFrom").and_then(|v| v.get("summary")).and_then(|v| v.get("state")).and_then(|v| v.as_str()),
        Some("pending"),
    );

    let cleared = with_fork_lineage(&chat, None);
    assert_eq!(cleared.get("id").and_then(|v| v.as_str()), Some("fork"));
    assert_eq!(cleared.get("title").and_then(|v| v.as_str()), Some("Fork"));
    assert!(!cleared.contains_key("forkedFrom"));
}

/// ts: Fork with summary is offered only where the fork leaves later messages to summarize
#[test]
fn fork_with_summary_is_offered_only_where_the_fork_leaves_later_messages_to_summarize() {
    let eligible = fork_summary_rows(&[
        msg("u1", "user", "first", 1),
        msg("a1", "assistant", "one", 2),
        msg("u2", "user", "second", 3),
        msg("a2", "assistant", "two", 4),
    ]);
    let mut sorted: Vec<String> = eligible.into_iter().collect();
    sorted.sort();
    assert_eq!(sorted, vec!["a1", "u2"]);
    assert!(fork_summary_rows(&[]).is_empty());
}
