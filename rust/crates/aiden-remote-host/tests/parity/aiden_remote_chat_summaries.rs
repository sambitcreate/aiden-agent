//! port-of: main/services/aiden-remote-chat-summaries.test.ts
//!
//! The summary projection (`safeSummaryMetadata`/`freezeSummaryPage` in
//! `main/services/aiden-remote-chats.ts`) and the revision-52 Inbox signals. Cursor, HTTP and
//! three-store cases live with the chat service in `aiden-remote-server`.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test helpers fail loudly")]

use std::collections::{HashMap, HashSet};

use aiden_chats::triage::{TriageEntry, TriageSnapshot};
use aiden_json::{Object, Value, json};
use aiden_remote_host::chats::{RunTimes, SummarySignals, host_inbox_placement, summarize_rows};
use aiden_remote_proto::contract::{parse_chat_summary_page, parse_chat_summary_projection};
use aiden_shared::chat_row_state::{ChatReadMarkersSnapshot, ChatRowState};

fn metadata(id: &str, updated_at: f64, overrides: Value) -> Object {
    let mut base = json!({
        "id": id,
        "workspaceId": "workspace-1",
        "title": format!("Title {id}"),
        "createdAt": 1_000.0_f64.min(updated_at),
        "updatedAt": updated_at,
    });
    if let (Some(base), Some(overrides)) = (base.as_object_mut(), overrides.as_object()) {
        for (key, value) in overrides {
            base.insert(key, value.clone());
        }
    }
    base.as_object().cloned().unwrap()
}

#[allow(clippy::too_many_arguments)]
fn signals<'a>(
    title_pending: &'a dyn Fn(&str) -> bool,
    active: &'a HashSet<String>,
    approvals: &'a HashSet<String>,
    inputs: &'a HashSet<String>,
    run_times: &'a dyn Fn(&str) -> Option<RunTimes>,
    triage: Option<&'a TriageSnapshot>,
    markers: Option<&'a ChatReadMarkersSnapshot>,
    now: i64,
) -> SummarySignals<'a> {
    SummarySignals { title_pending, active, approvals, inputs, run_times, triage, markers, now }
}

fn set(ids: &[&str]) -> HashSet<String> {
    ids.iter().map(|id| (*id).to_owned()).collect()
}

fn rows(metadata: &[Object], signals: &SummarySignals<'_>) -> Vec<Value> {
    summarize_rows(metadata, signals)
}

fn field<'a>(row: &'a Value, key: &str) -> &'a Value {
    row.get(key).unwrap_or(&Value::Null)
}

fn ids(rows: &[Value]) -> Vec<String> {
    rows.iter().map(|row| field(row, "id").as_str().unwrap_or_default().to_owned()).collect()
}

fn iso(ms: i64) -> String {
    aiden_remote_proto::time::iso_millis(ms).unwrap()
}

fn with(summary: &Value, pairs: &[(&str, Value)]) -> Value {
    let mut object = summary.as_object().cloned().unwrap();
    for (key, value) in pairs {
        object.insert((*key).to_owned(), value.clone());
    }
    Value::Object(object)
}

fn base_summary() -> Value {
    json!({
        "id": "chat-1",
        "workspaceId": "workspace-1",
        "title": "Release planning",
        "titlePending": false,
        "createdAt": "2026-08-30T20:00:00.000Z",
        "updatedAt": "2026-08-30T21:00:00.000Z",
        "revision": format!("rev_{}", "a".repeat(43)),
        "activity": "idle",
    })
}

/// ts: summary projection accepts additive fields but rejects recursively private fields
#[test]
fn summary_projection_accepts_additive_fields_but_rejects_recursively_private_fields() {
    let summary = base_summary();
    assert_eq!(field(&parse_chat_summary_projection(&summary, "summary").unwrap(), "id").as_str(), Some("chat-1"));
    let page = parse_chat_summary_page(Some(&json!({"summaries": [summary], "pageHint": "future"})), "page").unwrap();
    assert_eq!(page.summaries.len(), 1);

    let with_nested = json!({
        "id": "chat-1",
        "workspaceId": "workspace-1",
        "title": "Release planning",
        "titlePending": false,
        "createdAt": "2026-08-30T20:00:00.000Z",
        "updatedAt": "2026-08-30T21:00:00.000Z",
        "revision": format!("rev_{}", "a".repeat(43)),
        "activity": "idle",
        "nested": {"prompt": "private"},
    });
    let error = parse_chat_summary_projection(&with_nested, "summary").unwrap_err();
    assert!(error.to_string().contains("private field nested.prompt"), "{error}");
    let error =
        parse_chat_summary_page(Some(&json!({"summaries": [summary.clone()], "credential": "private"})), "page")
            .unwrap_err();
    assert!(error.to_string().contains("private field credential"), "{error}");
    for private_key in [
        "messages",
        "attachments",
        "htmlArtifacts",
        "outcome",
        "timeline",
        "reasoning",
        "botId",
        "providerId",
        "modelId",
        "preview",
    ] {
        let mut candidate = summary.clone();
        candidate.as_object_mut().unwrap().insert("futureEnvelope", json!([{ private_key: "private" }]));
        let error = parse_chat_summary_projection(&candidate, "summary").unwrap_err();
        assert!(
            error.to_string().contains(&format!("private field futureEnvelope.[].{private_key}")),
            "{private_key}: {error}"
        );
    }
    let mut without_title_pending = summary.clone();
    without_title_pending.as_object_mut().unwrap().remove("titlePending");
    assert!(
        parse_chat_summary_projection(&without_title_pending, "summary")
            .unwrap_err()
            .to_string()
            .contains("titlePending")
    );
    let mut other_revision = summary.clone();
    other_revision.as_object_mut().unwrap().insert("revision", json!("other_revision"));
    assert!(
        parse_chat_summary_projection(&other_revision, "summary")
            .unwrap_err()
            .to_string()
            .contains("revision is invalid")
    );
    let error =
        parse_chat_summary_page(Some(&json!({"summaries": [summary], "nextCursor": "cursor"})), "page").unwrap_err();
    assert!(error.to_string().contains("nextCursor is invalid"), "{error}");
}

/// ts: summary pages are transcript-free, deterministic, and exclude reserved chats
#[test]
fn summary_pages_are_transcript_free_deterministic_and_exclude_reserved_chats() {
    let active = set(&["chat-a"]);
    let empty = HashSet::new();
    let title_pending = |id: &str| id == "chat-b";
    let no_run = |_: &str| None;
    let metadata = [
        metadata("chat-b", 3_000.0, json!({})),
        // Design mode is a desktop layout preference; it never reaches a phone.
        metadata("chat-a", 3_000.0, json!({"designMode": true})),
        metadata("assistant-chat", 4_000.0, json!({"workspaceId": "assistant"})),
        metadata("bot-chat", 5_000.0, json!({"botId": "bot-1"})),
    ];
    let page = rows(&metadata, &signals(&title_pending, &active, &HashSet::new(), &empty, &no_run, None, None, 10_000));
    assert_eq!(ids(&page), ["chat-a", "chat-b"]);
    assert_eq!(field(&page[0], "activity").as_str(), Some("active"));
    assert_eq!(field(&page[1], "activity").as_str(), Some("idle"));
    assert_eq!(field(&page[0], "titlePending").as_bool(), Some(false));
    assert_eq!(field(&page[1], "titlePending").as_bool(), Some(true));
    let mut keys: Vec<&str> = page[0].as_object().unwrap().keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            "activity",
            "createdAt",
            "id",
            "inboxBucket",
            "inboxSortAt",
            "revision",
            "rowState",
            "title",
            "titlePending",
            "unread",
            "updatedAt",
            "workspaceId",
        ]
    );
    assert_eq!(field(&page[0], "rowState").as_str(), Some("working"));
    assert_eq!(field(&page[1], "rowState").as_str(), Some("idle"));
    // Without a read-marker store no summary can claim unread output.
    assert_eq!(field(&page[0], "unread").as_bool(), Some(false));
    assert_eq!(field(&page[1], "unread").as_bool(), Some(false));
}

/// ts: summaries project attention row states and honest unread from shared markers
#[test]
fn summaries_project_attention_row_states_and_honest_unread_from_shared_markers() {
    let markers = ChatReadMarkersSnapshot {
        revision: 1.0,
        baseline_at: 1_500.0,
        read_through: vec![("chat-seen".to_owned(), 2_500.0)],
        read_through_sequence: None,
    };
    let metadata = [
        metadata("chat-approve", 6_000.0, json!({"lastAssistantAt": 1_200.0})),
        metadata("chat-ask", 5_000.0, json!({})),
        metadata("chat-busy", 4_000.0, json!({"lastAssistantAt": 2_000.0})),
        metadata("chat-seen", 3_000.0, json!({"lastAssistantAt": 2_500.0})),
        metadata("chat-new", 2_900.0, json!({"lastAssistantAt": 2_800.0, "lastAssistantMessageId": "reply-2"})),
        metadata("chat-failed", 2_850.0, json!({"lastAssistantAt": 2_700.0, "lastAssistantFailed": true})),
    ];
    let active = set(&["chat-approve", "chat-ask", "chat-busy"]);
    let approvals = set(&["chat-approve"]);
    let inputs = set(&["chat-ask"]);
    let title_pending = |_: &str| false;
    let no_run = |_: &str| None;
    let page =
        rows(&metadata, &signals(&title_pending, &active, &approvals, &inputs, &no_run, None, Some(&markers), 10_000));
    let by_id: HashMap<String, Value> =
        page.into_iter().map(|row| (field(&row, "id").as_str().unwrap_or_default().to_owned(), row)).collect();
    assert_eq!(field(&by_id["chat-approve"], "rowState").as_str(), Some("needs_approval"));
    assert_eq!(field(&by_id["chat-approve"], "activity").as_str(), Some("active"));
    assert_eq!(field(&by_id["chat-ask"], "rowState").as_str(), Some("needs_input"));
    assert_eq!(field(&by_id["chat-busy"], "rowState").as_str(), Some("working"));
    assert_eq!(field(&by_id["chat-new"], "rowState").as_str(), Some("idle"));
    assert_eq!(field(&by_id["chat-approve"], "unread").as_bool(), Some(false));
    assert_eq!(field(&by_id["chat-seen"], "unread").as_bool(), Some(false));
    assert_eq!(field(&by_id["chat-busy"], "unread").as_bool(), Some(true));
    assert_eq!(field(&by_id["chat-new"], "unread").as_bool(), Some(true));
    assert_eq!(field(&by_id["chat-ask"], "unread").as_bool(), Some(false));
    assert_eq!(field(&by_id["chat-failed"], "unread").as_bool(), Some(true));
    assert_eq!(field(&by_id["chat-failed"], "lastRunFailed").as_bool(), Some(true));
    let failed_rows: Vec<&str> = by_id
        .values()
        .filter(|row| row.get("lastRunFailed").is_some())
        .map(|row| field(row, "id").as_str().unwrap_or_default())
        .collect();
    assert_eq!(failed_rows, ["chat-failed"]);
    assert_eq!(field(&by_id["chat-new"], "lastAssistantMessageId").as_str(), Some("reply-2"));
    assert_eq!(field(&by_id["chat-new"], "lastAssistantAt").as_str(), Some(iso(2_800).as_str()));
    assert!(by_id["chat-ask"].get("lastAssistantAt").is_none());
    assert!(by_id.values().all(|row| row.get("lastAssistantFailed").is_none()));
}

/// ts: revision 52 summaries carry a live run's times and the chat's triage
#[test]
fn revision_52_summaries_carry_a_live_run_s_times_and_the_chat_s_triage() {
    let pinned_at = 1_793_523_600_000i64; // 2026-11-01T09:00:00.000Z
    let triage = TriageSnapshot {
        revision: 1,
        chats: vec![
            (
                "chat-pinned".to_owned(),
                TriageEntry {
                    revision: 2.0,
                    updated_at: pinned_at as f64 + 60_000.0,
                    pinned_at: Some(pinned_at as f64),
                    done_at: None,
                    snoozed_until: Some((pinned_at + 8 * 3_600_000) as f64),
                },
            ),
            (
                "chat-cleared".to_owned(),
                TriageEntry {
                    revision: 2.0,
                    updated_at: pinned_at as f64,
                    pinned_at: None,
                    done_at: None,
                    snoozed_until: None,
                },
            ),
        ],
    };
    let times: HashMap<String, RunTimes> = HashMap::from([
        ("chat-waiting".to_owned(), RunTimes { run_started_at: Some(3_000.0), attention_since: Some(3_500.0) }),
        ("chat-ended".to_owned(), RunTimes { run_started_at: Some(1_000.0), attention_since: None }),
    ]);
    let metadata = [
        metadata("chat-waiting", 4_000.0, json!({})),
        metadata("chat-ended", 3_900.0, json!({})),
        metadata("chat-pinned", 3_800.0, json!({})),
        metadata("chat-cleared", 3_700.0, json!({})),
    ];
    let active = set(&["chat-waiting"]);
    let empty = HashSet::new();
    let title_pending = |_: &str| false;
    let run_times = |id: &str| times.get(id).copied();
    let page =
        rows(&metadata, &signals(&title_pending, &active, &empty, &empty, &run_times, Some(&triage), None, 10_000));
    let by_id: HashMap<String, Value> =
        page.into_iter().map(|row| (field(&row, "id").as_str().unwrap_or_default().to_owned(), row)).collect();
    assert_eq!(field(&by_id["chat-waiting"], "runStartedAt").as_str(), Some(iso(3_000).as_str()));
    assert_eq!(field(&by_id["chat-waiting"], "attentionSince").as_str(), Some(iso(3_500).as_str()));
    // A chat with no live run reports no run times, whatever the registry last held.
    assert!(by_id["chat-ended"].get("runStartedAt").is_none());
    assert_eq!(field(&by_id["chat-pinned"], "triageRevision").as_f64(), Some(2.0));
    assert_eq!(field(&by_id["chat-pinned"], "pinnedAt").as_str(), Some(iso(pinned_at).as_str()));
    assert_eq!(field(&by_id["chat-pinned"], "snoozedUntil").as_str(), Some(iso(pinned_at + 8 * 3_600_000).as_str()));
    assert_eq!(field(&by_id["chat-cleared"], "triageRevision").as_f64(), Some(2.0));
    assert!(by_id["chat-cleared"].get("doneAt").is_none());
    // A chat never triaged carries no revision, so a client can tell "never" from "cleared".
    assert!(by_id["chat-waiting"].get("triageRevision").is_none());
}

/// ts: summaries carry the host's Inbox bucket and sort time for each kind of row
#[test]
fn summaries_carry_the_host_s_inbox_bucket_and_sort_time_for_each_kind_of_row() {
    let minute = 60_000i64;
    let hour = 60 * minute;
    let day = 24 * hour;
    let n = 1_793_524_800_000i64; // 2026-11-01T12:00:00.000Z
    let triage = TriageSnapshot {
        revision: 1,
        chats: vec![
            ("chat-approve".to_owned(), entry(1.0, n - day, None, None, Some(n + 3 * hour))),
            ("chat-pinned".to_owned(), entry(2.0, n - 30 * minute, Some(n - 30 * minute), None, None)),
            ("chat-done".to_owned(), entry(3.0, n - 3 * hour, None, Some(n - 3 * hour), None)),
            ("chat-done-then-output".to_owned(), entry(4.0, n - 2 * hour, None, Some(n - 2 * hour), None)),
            ("chat-snoozed".to_owned(), entry(5.0, n - 6 * hour, None, None, Some(n + 3 * hour))),
            ("chat-failed-snoozed".to_owned(), entry(6.0, n - 6 * hour, None, None, Some(n + 3 * hour))),
            ("chat-working-snoozed".to_owned(), entry(7.0, n - 6 * hour, None, None, Some(n + 3 * hour))),
            ("chat-done-snoozed".to_owned(), entry(8.0, n - 3 * hour, None, Some(n - 3 * hour), Some(n + 3 * hour))),
        ],
    };
    let read_through = vec![
        ("chat-failed-seen".to_owned(), (n - 2 * hour) as f64),
        ("chat-pinned".to_owned(), (n - 3 * day) as f64),
        ("chat-snoozed".to_owned(), (n - 5 * hour) as f64),
        ("chat-recent".to_owned(), (n - day) as f64),
        ("chat-old".to_owned(), (n - 30 * day) as f64),
    ];
    let markers =
        ChatReadMarkersSnapshot { revision: 1.0, baseline_at: 0.0, read_through, read_through_sequence: None };
    let times: HashMap<String, RunTimes> = HashMap::from([
        (
            "chat-approve".to_owned(),
            RunTimes { run_started_at: Some((n - 10 * minute) as f64), attention_since: Some((n - 5 * minute) as f64) },
        ),
        ("chat-working".to_owned(), RunTimes { run_started_at: Some((n - 2 * minute) as f64), attention_since: None }),
        (
            "chat-question".to_owned(),
            RunTimes { run_started_at: Some((n - 15 * minute) as f64), attention_since: Some((n - 7 * minute) as f64) },
        ),
        (
            "chat-working-snoozed".to_owned(),
            RunTimes { run_started_at: Some((n - 3 * minute) as f64), attention_since: None },
        ),
    ]);
    let metadata = [
        metadata("chat-approve", (n - 4 * minute) as f64, json!({})),
        metadata("chat-working", (n - minute) as f64, json!({})),
        metadata("chat-question", (n - 6 * minute) as f64, json!({})),
        metadata("chat-working-snoozed", (n - 2 * minute) as f64, json!({})),
        metadata(
            "chat-failed-snoozed",
            (n - 90 * minute) as f64,
            json!({"lastAssistantAt": (n - 90 * minute) as f64, "lastAssistantFailed": true}),
        ),
        metadata("chat-done-snoozed", (n - 4 * hour) as f64, json!({"lastAssistantAt": (n - 4 * hour) as f64})),
        metadata(
            "chat-failed",
            (n - hour) as f64,
            json!({"lastAssistantAt": (n - hour) as f64, "lastAssistantFailed": true}),
        ),
        metadata(
            "chat-failed-seen",
            (n - 2 * hour) as f64,
            json!({"lastAssistantAt": (n - 2 * hour) as f64, "lastAssistantFailed": true}),
        ),
        metadata("chat-pinned", (n - 3 * day) as f64, json!({"lastAssistantAt": (n - 3 * day) as f64})),
        metadata("chat-done", (n - 4 * hour) as f64, json!({"lastAssistantAt": (n - 4 * hour) as f64})),
        metadata("chat-done-then-output", (n - hour) as f64, json!({"lastAssistantAt": (n - hour) as f64})),
        metadata("chat-snoozed", (n - 5 * hour) as f64, json!({"lastAssistantAt": (n - 5 * hour) as f64})),
        metadata("chat-new", (n - 20 * minute) as f64, json!({"lastAssistantAt": (n - 20 * minute) as f64})),
        metadata("chat-recent", (n - day) as f64, json!({"lastAssistantAt": (n - day) as f64})),
        metadata("chat-old", (n - 30 * day) as f64, json!({"lastAssistantAt": (n - 30 * day) as f64})),
    ];
    let active = set(&["chat-approve", "chat-working", "chat-question", "chat-working-snoozed"]);
    let approvals = set(&["chat-approve"]);
    let inputs = set(&["chat-question"]);
    let title_pending = |_: &str| false;
    let run_times = |id: &str| times.get(id).copied();
    let placed = |now: i64| {
        let page = rows(
            &metadata,
            &signals(&title_pending, &active, &approvals, &inputs, &run_times, Some(&triage), Some(&markers), now),
        );
        page.into_iter()
            .map(|row| {
                (
                    field(&row, "id").as_str().unwrap_or_default().to_owned(),
                    (
                        field(&row, "inboxBucket").as_str().unwrap_or_default().to_owned(),
                        field(&row, "inboxSortAt").as_str().unwrap_or_default().to_owned(),
                    ),
                )
            })
            .collect::<HashMap<_, _>>()
    };
    let page = placed(n);
    let expected: HashMap<&str, (&str, String)> = HashMap::from([
        // Needs you orders by the wait, falling back to the row's update time.
        ("chat-approve", ("needs_you", iso(n - 5 * minute))),
        ("chat-failed", ("needs_you", iso(n - hour))),
        ("chat-question", ("needs_you", iso(n - 7 * minute))),
        ("chat-failed-snoozed", ("needs_you", iso(n - 90 * minute))),
        // A failure the person has seen is an ordinary read chat.
        ("chat-failed-seen", ("earlier", iso(n - 2 * hour))),
        ("chat-working", ("working", iso(n - 2 * minute))),
        ("chat-working-snoozed", ("working", iso(n - 3 * minute))),
        ("chat-pinned", ("pinned", iso(n - 30 * minute))),
        // Done and snoozed rows carry the time they order by once they come back.
        ("chat-done", ("done", iso(n - 4 * hour))),
        ("chat-done-snoozed", ("done", iso(n - 4 * hour))),
        ("chat-done-then-output", ("updates", iso(n - hour))),
        ("chat-snoozed", ("snoozed", iso(n - 5 * hour))),
        ("chat-new", ("updates", iso(n - 20 * minute))),
        ("chat-recent", ("earlier", iso(n - day))),
        // The host applies no recent window: an old read chat is still Earlier.
        ("chat-old", ("earlier", iso(n - 30 * day))),
    ]);
    for (id, (bucket, sort_at)) in expected {
        assert_eq!(page.get(id), Some(&(bucket.to_owned(), sort_at)), "{id}");
    }
    // The snooze is judged on the host's clock when the row is computed.
    let later = placed(n + 4 * hour);
    assert_eq!(later.get("chat-snoozed"), Some(&("earlier".to_owned(), iso(n - 5 * hour))));
}

fn entry(
    revision: f64,
    updated_at: i64,
    pinned_at: Option<i64>,
    done_at: Option<i64>,
    snoozed_until: Option<i64>,
) -> TriageEntry {
    TriageEntry {
        revision,
        updated_at: updated_at as f64,
        pinned_at: pinned_at.map(|at| at as f64),
        done_at: done_at.map(|at| at as f64),
        snoozed_until: snoozed_until.map(|at| at as f64),
    }
}

/// ts: summary parser accepts additive row state and rejects unknown values
#[test]
fn summary_parser_accepts_additive_row_state_and_rejects_unknown_values() {
    let summary = json!({
        "id": "chat-1",
        "workspaceId": "workspace-1",
        "title": "Release planning",
        "titlePending": false,
        "createdAt": "2026-08-30T20:00:00.000Z",
        "updatedAt": "2026-08-30T21:00:00.000Z",
        "revision": format!("rev_{}", "a".repeat(43)),
        "activity": "active",
    });
    let parsed = parse_chat_summary_projection(&summary, "summary").unwrap();
    assert!(parsed.get("rowState").is_none());
    let with_state = parse_chat_summary_projection(
        &with(&summary, &[("rowState", json!("needs_input")), ("unread", json!(true))]),
        "summary",
    )
    .unwrap();
    assert_eq!(with_state.get("rowState").and_then(Value::as_str), Some("needs_input"));
    assert_eq!(with_state.get("unread").and_then(Value::as_bool), Some(true));
    assert!(
        parse_chat_summary_projection(&with(&summary, &[("rowState", json!("blocked"))]), "summary")
            .unwrap_err()
            .to_string()
            .contains("rowState")
    );
    assert!(
        parse_chat_summary_projection(&with(&summary, &[("unread", json!("yes"))]), "summary")
            .unwrap_err()
            .to_string()
            .contains("unread")
    );
    assert_eq!(
        parse_chat_summary_projection(&with(&summary, &[("lastRunFailed", json!(true))]), "summary")
            .unwrap()
            .get("lastRunFailed")
            .and_then(Value::as_bool),
        Some(true)
    );
    assert!(parse_chat_summary_projection(&summary, "summary").unwrap().get("lastRunFailed").is_none());
    assert!(
        parse_chat_summary_projection(&with(&summary, &[("lastRunFailed", json!(false))]), "summary")
            .unwrap_err()
            .to_string()
            .contains("lastRunFailed")
    );
    // Revision 52: RFC 3339 times, and triage times only beside the revision that wrote them.
    let signals = parse_chat_summary_projection(
        &with(
            &summary,
            &[
                ("attentionSince", json!("2026-08-30T21:05:00Z")),
                ("lastAssistantAt", json!("2026-08-30T21:04:00.000Z")),
                ("triageRevision", json!(3)),
                ("doneAt", json!("2026-08-30T21:10:00.000Z")),
            ],
        ),
        "summary",
    )
    .unwrap();
    assert_eq!(signals.get("triageRevision").and_then(Value::as_f64), Some(3.0));
    assert_eq!(signals.get("doneAt").and_then(Value::as_str), Some("2026-08-30T21:10:00.000Z"));
    for (label, candidate) in [
        ("triageRevision", with(&summary, &[("pinnedAt", json!("2026-08-30T21:10:00.000Z"))])),
        ("triageRevision", with(&summary, &[("triageRevision", json!(0))])),
        ("runStartedAt", with(&summary, &[("runStartedAt", json!(1_700_000_000_000i64))])),
    ] {
        let error = parse_chat_summary_projection(&candidate, "summary").unwrap_err();
        assert!(error.to_string().contains(label), "{label}: {error}");
    }
    // The host's bucket travels with its sort time; a pair the desktop can't use is dropped.
    let bucketed = parse_chat_summary_projection(
        &with(&summary, &[("inboxBucket", json!("snoozed")), ("inboxSortAt", json!("2026-08-30T21:00:00Z"))]),
        "summary",
    )
    .unwrap();
    assert_eq!(bucketed.get("inboxBucket").and_then(Value::as_str), Some("snoozed"));
    assert_eq!(bucketed.get("inboxSortAt").and_then(Value::as_str), Some("2026-08-30T21:00:00Z"));
    let later = parse_chat_summary_projection(
        &with(&summary, &[("inboxBucket", json!("archived")), ("inboxSortAt", json!("2026-08-30T21:00:00Z"))]),
        "summary",
    )
    .unwrap();
    assert!(later.get("inboxBucket").is_none());
    assert!(later.get("inboxSortAt").is_none());
    for unusable in [
        json!({"inboxBucket": "done"}),
        json!({"inboxSortAt": "2026-08-30T21:00:00Z"}),
        json!({"inboxBucket": 3, "inboxSortAt": "2026-08-30T21:00:00Z"}),
        json!({"inboxBucket": "done", "inboxSortAt": "yesterday"}),
    ] {
        let row = parse_chat_summary_projection(
            &with(
                &summary,
                &unusable.as_object().unwrap().iter().map(|(k, v)| (k.as_str(), v.clone())).collect::<Vec<_>>(),
            ),
            "summary",
        )
        .unwrap();
        assert!(row.get("inboxBucket").is_none());
        assert!(row.get("inboxSortAt").is_none());
        assert_eq!(row.get("title").and_then(Value::as_str), Some("Release planning"));
    }
}

/// ts: equal timestamps use ordinal chat ID ordering
#[test]
fn equal_timestamps_use_ordinal_chat_id_ordering() {
    let metadata = [
        metadata("chat_1", 3_000.0, json!({})),
        metadata("chat:1", 3_000.0, json!({})),
        metadata("chat.1", 3_000.0, json!({})),
        metadata("chat-1", 3_000.0, json!({})),
        metadata("Chat-1", 3_000.0, json!({})),
    ];
    let active = HashSet::new();
    let title_pending = |_: &str| false;
    let no_run = |_: &str| None;
    let page = rows(
        &metadata,
        &signals(&title_pending, &active, &HashSet::new(), &HashSet::new(), &no_run, None, None, 10_000),
    );
    assert_eq!(ids(&page), ["Chat-1", "chat-1", "chat.1", "chat:1", "chat_1"]);
}

/// ts: pathological synthetic history keeps summary responses bounded without payload reads
#[test]
fn pathological_synthetic_history_keeps_summary_responses_bounded_without_payload_reads() {
    let metadata: Vec<Object> = (0..2_000)
        .map(|index| {
            metadata(
                &format!("chat-{index:04}"),
                10_000.0 - f64::from(index / 2),
                json!({"title": format!("{index} {}", "x".repeat(2_000))}),
            )
        })
        .collect();
    let active = HashSet::new();
    let title_pending = |_: &str| false;
    let no_run = |_: &str| None;
    let page = rows(
        &metadata,
        &signals(&title_pending, &active, &HashSet::new(), &HashSet::new(), &no_run, None, None, 10_000),
    );
    let first_page: Vec<Value> = page.into_iter().take(200).collect();
    assert_eq!(first_page.len(), 200);
    let page = json!({ "summaries": first_page });
    assert!(aiden_json::to_string(&page).len() < 1_048_576);
}

/// ts: deterministic performance fixtures record full-history and summary costs
#[test]
fn deterministic_performance_fixtures_record_full_history_and_summary_costs() {
    for (chats, message_repeat) in [(50usize, 64usize), (250, 256), (1_000, 1_024)] {
        let metadata: Vec<Object> = (0..chats)
            .map(|index| metadata(&format!("chat-{index:04}"), 100_000.0 - index as f64, json!({})))
            .collect();
        let active = HashSet::new();
        let title_pending = |_: &str| false;
        let no_run = |_: &str| None;
        let page = rows(
            &metadata,
            &signals(&title_pending, &active, &HashSet::new(), &HashSet::new(), &no_run, None, None, 10_000),
        );
        let first_page: Vec<Value> = page.into_iter().take(200).collect();
        let serialized = aiden_json::to_string(&json!({ "summaries": first_page }));
        assert!(serialized.len() < 1_048_576, "{chats} chats, {message_repeat} chars");
    }
}

/// ts: feature-owned chats never reach summaries or the host feed
#[test]
fn feature_owned_chats_never_reach_summaries_or_the_host_feed() {
    let owner = json!({"kind": "design-project", "projectId": "project-1"});
    let metadata = [
        metadata("chat-a", 3_000.0, json!({})),
        metadata("design-chat", 4_000.0, json!({"workspaceId": "default", "owner": owner})),
        metadata("owned-bot-chat", 4_500.0, json!({"botId": "bot-1", "owner": owner})),
        metadata("bot-chat", 4_600.0, json!({"botId": "bot-1"})),
        metadata("assistant-chat", 5_000.0, json!({"workspaceId": "assistant"})),
    ];
    let active = set(&["design-chat"]);
    let title_pending = |_: &str| false;
    let no_run = |_: &str| None;
    let page = rows(
        &metadata,
        &signals(&title_pending, &active, &HashSet::new(), &HashSet::new(), &no_run, None, None, 10_000),
    );
    assert_eq!(ids(&page), ["chat-a"]);
    assert!(!aiden_json::to_string(&Value::Array(page.clone())).contains("design-chat"));
    let feed = aiden_remote_host::chats::host_feed_chats(
        &metadata,
        &signals(&title_pending, &active, &HashSet::new(), &HashSet::new(), &no_run, None, None, 10_000),
    );
    assert_eq!(ids(&feed.summaries), ["chat-a"]);
    assert!(!feed.bot_chat_ids.contains("owned-bot-chat"));
    assert!(feed.bot_chat_ids.contains("bot-chat"));
}

/// `host_inbox_placement` is exposed for the sidebar's shared placement rules.
#[test]
fn host_inbox_placement_exports_bucket_and_sort_time() {
    let signals = aiden_remote_host::chats::HostInboxSignals {
        row_state: ChatRowState::Working,
        unread: false,
        failed: false,
        updated_at: 1_000.0,
        last_assistant_at: None,
        attention_since: None,
        run_started_at: Some(900.0),
        pinned_at: None,
        done_at: None,
        snoozed_until: None,
    };
    assert_eq!(host_inbox_placement(signals, 2_000), ("working", 900.0));
}
