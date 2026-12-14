//! port-of: renderer/lib/subagent-context-usage-store.test.ts
use std::sync::Arc;

use aiden_transcript_core::subagent_context_usage::{
    SubagentContextUsageStore, SubagentContextUsageV1, active_subagent_context_usage,
    parse_subagent_context_usage_notification, subagent_context_is_approaching_limit, subagent_context_percent,
    subagent_context_usage_from_report, subagent_context_usage_labels,
};
use aiden_transcript_core::subagent_view::SubagentViewState;
use indexmap::IndexMap;
use serde_json::{Value, json};

fn payload(chat_id: &str, run_id: &str, tokens: i64, window: i64) -> Value {
    json!({ "streamId": "stream-1", "chatId": chat_id, "runId": run_id, "usage": { "tokens": tokens, "window": window } })
}

fn p(chat_id: &str, run_id: &str, tokens: i64) -> Value {
    payload(chat_id, run_id, tokens, 200_000)
}

fn usage(tokens: u64, window: u64) -> SubagentContextUsageV1 {
    SubagentContextUsageV1 { tokens, window }
}

/// ts: a provider report becomes a reading only when both the window and usage are known
#[test]
fn a_provider_report_becomes_a_reading_only_when_both_the_window_and_usage_are_known() {
    assert_eq!(subagent_context_usage_from_report(84_000.0, Some(200_000.0)), Some(usage(84_000, 200_000)));
    assert_eq!(subagent_context_usage_from_report(1_234.9, Some(8_192.5)), Some(usage(1_234, 8_192)));
    assert_eq!(subagent_context_usage_from_report(84_000.0, None), None);
    assert_eq!(subagent_context_usage_from_report(84_000.0, Some(0.0)), None);
    assert_eq!(subagent_context_usage_from_report(0.0, Some(200_000.0)), None);
    assert_eq!(subagent_context_usage_from_report(f64::NAN, Some(200_000.0)), None);
}

/// ts: labels round the share of the window and flag the last fifth
#[test]
fn labels_round_the_share_of_the_window_and_flag_the_last_fifth() {
    let labels = subagent_context_usage_labels(usage(84_000, 200_000));
    assert_eq!(labels.percent, "42%");
    assert_eq!(labels.amount, "84K / 200K tokens");
    assert_eq!(labels.spoken, "context 42 percent, 84K of 200K tokens");
    assert_eq!(subagent_context_percent(usage(1, 1_000)), 0);
    assert_eq!(subagent_context_percent(usage(210_000, 200_000)), 105);
    assert!(!subagent_context_is_approaching_limit(usage(158_000, 200_000)));
    assert!(subagent_context_is_approaching_limit(usage(160_000, 200_000)));
}

/// ts: notification parsing rejects unsafe ids and malformed usage
#[test]
fn notification_parsing_rejects_unsafe_ids_and_malformed_usage() {
    assert_eq!(
        serde_json::to_value(parse_subagent_context_usage_notification(&p("chat-1", "run-1", 10)).unwrap()).unwrap(),
        p("chat-1", "run-1", 10)
    );
    let with = |extra: Value| {
        let mut base = p("chat-1", "run-1", 10);
        for (k, v) in extra.as_object().unwrap() {
            base[k] = v.clone();
        }
        base
    };
    let rejected = vec![
        Value::Null,
        json!([]),
        with(json!({ "chatId": "" })),
        with(json!({ "streamId": 7 })),
        p("chat-1", "../escape", 10),
        p("chat-1", "run-1", -1),
        json!({ "streamId": "stream-1", "chatId": "chat-1", "runId": "run-1", "usage": { "tokens": 1.5, "window": 200_000 } }),
        payload("chat-1", "run-1", 10, 0),
        with(json!({ "usage": "10/200" })),
    ];
    for value in rejected {
        assert_eq!(parse_subagent_context_usage_notification(&value), None, "{value}");
    }
}

/// ts: the store keeps the latest reading per run and stays reference-stable between changes
#[test]
fn the_store_keeps_the_latest_reading_per_run_and_stays_reference_stable_between_changes() {
    let mut store = SubagentContextUsageStore::default();
    let listener = store.subscribe();
    let empty = store.for_chat(Some("chat-1"));
    assert_eq!(empty.len(), 0);
    assert!(Arc::ptr_eq(&store.for_chat(None), &empty));

    assert!(store.apply(&p("chat-1", "run-1", 12_000)));
    let first = store.for_chat(Some("chat-1"));
    assert_eq!(first.get("run-1"), Some(&usage(12_000, 200_000)));
    assert!(Arc::ptr_eq(&store.for_chat(Some("chat-1")), &first));

    assert!(!store.apply(&p("chat-1", "run-1", 12_000)));
    assert!(Arc::ptr_eq(&store.for_chat(Some("chat-1")), &first));

    assert!(store.apply(&p("chat-1", "run-1", 9_000)));
    assert!(!Arc::ptr_eq(&store.for_chat(Some("chat-1")), &first));
    assert_eq!(store.for_chat(Some("chat-1")).get("run-1").map(|u| u.tokens), Some(9_000));
    assert_eq!(first.get("run-1").map(|u| u.tokens), Some(12_000));

    assert!(!store.apply(&json!({ "nope": true })));
    assert_eq!(store.for_chat(Some("chat-2")).len(), 0);
    assert_eq!(store.notifications(), 2);
    store.unsubscribe(listener);
    store.apply(&p("chat-1", "run-1", 1));
    assert_eq!(store.notifications(), 2);
}

/// ts: the store evicts the least recently updated runs and chats
#[test]
fn the_store_evicts_the_least_recently_updated_runs_and_chats() {
    let mut store = SubagentContextUsageStore::new(Some(2), Some(2));
    store.apply(&p("chat-1", "run-a", 1));
    store.apply(&p("chat-1", "run-b", 2));
    store.apply(&p("chat-1", "run-a", 3));
    store.apply(&p("chat-1", "run-c", 4));
    assert_eq!(store.for_chat(Some("chat-1")).keys().cloned().collect::<Vec<_>>(), vec!["run-a", "run-c"]);

    store.apply(&p("chat-2", "run-x", 1));
    store.apply(&p("chat-1", "run-c", 5));
    store.apply(&p("chat-3", "run-y", 1));
    assert_eq!(store.for_chat(Some("chat-2")).len(), 0);
    assert_eq!(store.for_chat(Some("chat-1")).len(), 2);
    assert_eq!(store.for_chat(Some("chat-3")).len(), 1);
}

/// ts: only runs that are still active keep their reading
#[test]
fn only_runs_that_are_still_active_keep_their_reading() {
    let readings: Arc<IndexMap<String, SubagentContextUsageV1>> = Arc::new(IndexMap::from([
        ("running".to_owned(), usage(1, 10)),
        ("waiting".to_owned(), usage(2, 10)),
        ("finished".to_owned(), usage(3, 10)),
        ("stopped".to_owned(), usage(4, 10)),
    ]));
    let shown = active_subagent_context_usage(
        &[
            ("running", SubagentViewState::Running),
            ("waiting", SubagentViewState::NeedsAttention),
            ("finished", SubagentViewState::Completed),
            ("stopped", SubagentViewState::Stopped),
            ("unread", SubagentViewState::Running),
        ],
        &readings,
    );
    let mut keys: Vec<_> = shown.keys().cloned().collect();
    keys.sort();
    assert_eq!(keys, vec!["running", "waiting"]);
    assert_eq!(active_subagent_context_usage(&[("finished", SubagentViewState::Completed)], &readings).len(), 0);
}
