//! port-of: renderer/shared/chat-copy-contract.test.ts

use aiden_chats::contracts::{
    MAX_CHAT_TITLE_CHARS, MAX_FORK_SUMMARY_FILES, MAX_FORK_SUMMARY_TEXT_CHARS, fork_summary_holds_send,
    parse_chat_fork_lineage_v1,
};
use aiden_chats::store::next_fork_title;
use aiden_json::{Value, json};

/// ts: fork titles count past the highest fork of the same base title
#[test]
fn fork_titles_count_past_the_highest_fork_of_the_same_base_title() {
    assert_eq!(next_fork_title("Plan", []), "Plan (fork)");
    assert_eq!(next_fork_title("Plan", ["Plan", "Plan (copy)"]), "Plan (fork)");
    assert_eq!(next_fork_title("Plan", ["Plan (fork)"]), "Plan (fork 2)");
    assert_eq!(next_fork_title("Plan (fork 2)", ["Plan (fork)", "Plan (fork 7)"]), "Plan (fork 8)");
    // Another chat whose title merely ends the same way is not a sibling.
    assert_eq!(next_fork_title("Plan", ["Other plan (fork 4)"]), "Plan (fork)");
}

/// ts: fork titles stay within the title limit without splitting a character
#[test]
fn fork_titles_stay_within_the_title_limit_without_splitting_a_character() {
    let source = "😀".repeat(MAX_CHAT_TITLE_CHARS);
    let title = next_fork_title(&source, []);
    assert!(title.ends_with(" (fork)"));
    assert!(title.chars().count() <= MAX_CHAT_TITLE_CHARS);
    let prefix = title.strip_suffix(" (fork)").unwrap();
    assert!(!prefix.contains('\u{FFFD}'));
    assert!(!prefix.is_empty() && prefix.chars().all(|c| c == '😀'));
}

/// ts: long titles keep numbering forks after the base is truncated
#[test]
fn long_titles_keep_numbering_forks_after_the_base_is_truncated() {
    let source = "x".repeat(MAX_CHAT_TITLE_CHARS);
    let mut titles: Vec<String> = Vec::new();
    for _ in 0..11 {
        let next = next_fork_title(&source, titles.iter().map(String::as_str));
        titles.push(next);
    }
    let extracted: Vec<&str> = titles
        .iter()
        .map(|title| {
            let start = title.rfind(" (").unwrap() + 2;
            let end = title.len() - 1;
            &title[start..end]
        })
        .collect();
    let mut expected = vec!["fork".to_owned()];
    for index in 0..10 {
        expected.push(format!("fork {}", index + 2));
    }
    let expected_refs: Vec<&str> = expected.iter().map(String::as_str).collect();
    assert_eq!(extracted, expected_refs);
    assert!(titles.iter().all(|title| title.chars().count() <= MAX_CHAT_TITLE_CHARS));
    // Forking one of those forks continues the same sequence.
    let twelfth = next_fork_title(&titles[0], titles.iter().map(String::as_str));
    assert!(twelfth.ends_with(" (fork 12)"), "expected (fork 12) suffix, got {twelfth:?}");
}

/// ts: fork lineage parsing accepts only the exact recorded shape
#[test]
fn fork_lineage_parsing_accepts_only_the_exact_recorded_shape() {
    let lineage = json!({
        "chatId": "chat_1",
        "messageId": "msg-2",
        "position": "before",
        "at": 1_700_000_000_000i64,
    });
    assert_eq!(parse_chat_fork_lineage_v1(&lineage), Some(lineage.clone()));
    let invalids: Vec<Value> = vec![
        Value::Null,
        json!([]),
        json!("chat_1"),
        json!({ "chatId": "chat_1", "messageId": "msg-2", "position": "before", "at": 1_700_000_000_000i64, "extra": true }),
        json!({ "chatId": "chat_1", "messageId": "msg-2", "position": "before" }),
        json!({ "chatId": "../chat", "messageId": "msg-2", "position": "before", "at": 1_700_000_000_000i64 }),
        json!({ "chatId": "chat_1", "messageId": "x".repeat(161), "position": "before", "at": 1_700_000_000_000i64 }),
        json!({ "chatId": "chat_1", "messageId": "msg-2", "position": "at", "at": 1_700_000_000_000i64 }),
        json!({ "chatId": "chat_1", "messageId": "msg-2", "position": "before", "at": -1 }),
        json!({ "chatId": "chat_1", "messageId": "msg-2", "position": "before", "at": 1.5 }),
    ];
    for invalid in invalids {
        assert_eq!(parse_chat_fork_lineage_v1(&invalid), None, "should reject {invalid:?}");
    }
}

/// ts: a fork summary survives parsing only in its exact shape, and never takes the lineage with it
#[test]
fn a_fork_summary_survives_parsing_only_in_its_exact_shape_and_never_takes_the_lineage_with_it() {
    let lineage = json!({
        "chatId": "chat_1",
        "messageId": "msg-2",
        "position": "after",
        "at": 1,
    });
    let ready = json!({
        "state": "ready",
        "afterMessageId": "copy-9",
        "instructions": "the database choice",
        "text": "## Goal\nShip it",
        "files": { "read": ["a.ts"], "modified": [] },
    });
    let with_ready = json!({
        "chatId": "chat_1",
        "messageId": "msg-2",
        "position": "after",
        "at": 1,
        "summary": ready,
    });
    assert_eq!(parse_chat_fork_lineage_v1(&with_ready), Some(with_ready));

    let too_many_files: Vec<&str> = vec!["a"; MAX_FORK_SUMMARY_FILES + 1];
    let damaged_cases: Vec<Value> = vec![
        json!({ "state": "done", "afterMessageId": "copy-9", "instructions": "the database choice", "text": "## Goal\nShip it", "files": { "read": ["a.ts"], "modified": [] } }),
        json!({ "state": "ready", "afterMessageId": "../x", "instructions": "the database choice", "text": "## Goal\nShip it", "files": { "read": ["a.ts"], "modified": [] } }),
        json!({ "state": "ready", "afterMessageId": "copy-9", "instructions": "the database choice", "text": "## Goal\nShip it", "files": { "read": ["a.ts"], "modified": [] }, "extra": 1 }),
        json!({ "state": "ready", "afterMessageId": "copy-9", "instructions": "the database choice", "text": "", "files": { "read": ["a.ts"], "modified": [] } }),
        json!({ "state": "ready", "afterMessageId": "copy-9", "instructions": "the database choice", "text": "x".repeat(MAX_FORK_SUMMARY_TEXT_CHARS + 1), "files": { "read": ["a.ts"], "modified": [] } }),
        json!({ "state": "ready", "afterMessageId": "copy-9", "instructions": "the database choice", "text": "## Goal\nShip it", "files": { "read": [] } }),
        json!({ "state": "ready", "afterMessageId": "copy-9", "instructions": "the database choice", "text": "## Goal\nShip it", "files": { "read": too_many_files, "modified": [] } }),
        json!("ready"),
    ];
    for damaged in damaged_cases {
        let input = json!({
            "chatId": "chat_1",
            "messageId": "msg-2",
            "position": "after",
            "at": 1,
            "summary": damaged,
        });
        assert_eq!(parse_chat_fork_lineage_v1(&input), Some(lineage.clone()), "damaged summary should be dropped");
    }
}

/// ts: only an unsettled summary holds a fork's sends
#[test]
fn only_an_unsettled_summary_holds_a_forks_sends() {
    let lineage = json!({ "chatId": "c", "messageId": "m", "position": "after", "at": 1 });
    assert!(!fork_summary_holds_send(None));
    assert!(!fork_summary_holds_send(Some(&lineage)));
    for (state, held) in [("pending", true), ("failed", true), ("ready", false)] {
        let with_summary = json!({
            "chatId": "c",
            "messageId": "m",
            "position": "after",
            "at": 1,
            "summary": { "state": state, "afterMessageId": "x" },
        });
        assert_eq!(fork_summary_holds_send(Some(&with_summary)), held);
    }
}
