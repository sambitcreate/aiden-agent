//! port-of: main/services/aiden-remote-protocol.test.ts
//!
//! Revision 52's Inbox signals on the shared fixture: the host's bucket and sort time recomputed
//! from each row's own fields, and the fail-closed rules for a stray or malformed signal.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests fail loudly on malformed fixtures")]

use aiden_json::{Object, Value};
use aiden_remote_host::chats::{HostInboxSignals, host_inbox_placement};
use aiden_remote_proto::contract::parse_chat_summary_page;
use aiden_remote_proto::host_feed_fixture::parse_run_state;
use aiden_shared::chat_row_state::ChatRowState;

fn contract() -> Value {
    aiden_json::parse(&aiden_testkit::repo_file("protocol/aiden-remote/v1/fixtures/contract.json")).unwrap()
}

fn row<'a>(fixture: &'a Value, id: &str) -> &'a Value {
    fixture
        .get("chatSummaries")
        .unwrap()
        .get("summaries")
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row.get("id").and_then(Value::as_str) == Some(id))
        .unwrap()
}

fn ms(value: Option<&Value>) -> Option<f64> {
    value
        .and_then(Value::as_str)
        .and_then(|text| aiden_remote_proto::time::parse_rfc3339(text, "time").ok())
        .map(|ms| ms as f64)
}

fn signals(row: &Value) -> HostInboxSignals {
    let row_state = match row.get("rowState").and_then(Value::as_str) {
        Some("needs_approval") => ChatRowState::NeedsApproval,
        Some("needs_input") => ChatRowState::NeedsInput,
        Some("working") => ChatRowState::Working,
        _ => ChatRowState::Idle,
    };
    HostInboxSignals {
        row_state,
        unread: row.get("unread").and_then(Value::as_bool) == Some(true),
        failed: row.get("lastRunFailed").and_then(Value::as_bool) == Some(true),
        updated_at: ms(row.get("updatedAt")).unwrap_or_default(),
        last_assistant_at: ms(row.get("lastAssistantAt")),
        attention_since: ms(row.get("attentionSince")),
        run_started_at: ms(row.get("runStartedAt")),
        pinned_at: ms(row.get("pinnedAt")),
        done_at: ms(row.get("doneAt")),
        snoozed_until: ms(row.get("snoozedUntil")),
    }
}

fn page(fixture: &Value) -> Value {
    fixture.get("chatSummaries").unwrap().clone()
}

/// ts: revision 52 fixtures carry Inbox signals, and a stray or malformed signal fails closed
#[test]
fn revision_52_fixtures_carry_inbox_signals_and_a_stray_or_malformed_signal_fails_closed() {
    let fixture = contract();
    let summaries = parse_chat_summary_page(Some(&page(&fixture)), "Fixture Chat summary page").unwrap();
    assert!(!summaries.summaries.is_empty());
    let waiting = row(&fixture, "chat_fixture_summary_02");
    assert_eq!(waiting.get("attentionSince").and_then(Value::as_str), Some("2026-08-18T19:01:08.000Z"));
    assert_eq!(waiting.get("runStartedAt").and_then(Value::as_str), Some("2026-08-18T19:01:00.000Z"));
    assert!(waiting.get("triageRevision").is_none());
    let pinned = row(&fixture, "chat_fixture_summary_01");
    assert_eq!(pinned.get("triageRevision").and_then(Value::as_f64), Some(3.0));
    assert_eq!(pinned.get("pinnedAt").and_then(Value::as_str), Some("2026-08-18T18:45:00.000Z"));
    assert_eq!(pinned.get("snoozedUntil").and_then(Value::as_str), Some("2026-08-19T09:00:00.000Z"));
    assert!(pinned.get("doneAt").is_none());
    // The host's bucket: the waiting run orders by its wait, the unseen failure
    // (which outranks its snooze) by its update time.
    assert_eq!(waiting.get("inboxBucket").and_then(Value::as_str), Some("needs_you"));
    assert_eq!(waiting.get("inboxSortAt"), waiting.get("attentionSince"));
    assert_eq!(pinned.get("inboxBucket").and_then(Value::as_str), Some("needs_you"));
    assert_eq!(pinned.get("inboxSortAt"), pinned.get("updatedAt"));
    // Recomputed from each row's own fields, so a placement rule change fails the fixture.
    let before_snooze_ends = ms(pinned.get("snoozedUntil")).unwrap() as i64 - 60_000;
    for summary in [waiting, pinned] {
        let placed = host_inbox_placement(signals(summary), before_snooze_ends);
        assert_eq!(
            (summary.get("inboxBucket").and_then(Value::as_str).unwrap(), ms(summary.get("inboxSortAt")).unwrap()),
            (placed.0, placed.1),
            "{}",
            summary.get("id").and_then(Value::as_str).unwrap_or_default()
        );
    }

    let run_state = |fixture: &Value| -> Object {
        fixture
            .get("hostFeedEvents")
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .find(|event| event.get("type").and_then(Value::as_str) == Some("run.state"))
            .unwrap()
            .get("payload")
            .unwrap()
            .as_object()
            .unwrap()
            .clone()
    };
    let mutate_run_state = |change: &dyn Fn(&mut Object)| {
        let mut state = run_state(&fixture);
        change(&mut state);
        parse_run_state(&Value::Object(state))
    };
    let error = mutate_run_state(&|state| {
        state.insert("state", "working".into());
    })
    .unwrap_err();
    assert!(error.message().contains("belongs to a waiting run"), "{}", error.message());
    let error = mutate_run_state(&|state| {
        state.insert("attentionSummary", " Allow a write operation?".into());
    })
    .unwrap_err();
    assert!(error.message().contains("must be trimmed"), "{}", error.message());
    assert!(
        mutate_run_state(&|state| {
            state.insert("attentionSummary", "x".repeat(201).into());
        })
        .is_err()
    );

    let mutate_page = |change: &dyn Fn(&mut Value), pattern: &str| {
        let mut copy = page(&fixture);
        change(&mut copy);
        let error = parse_chat_summary_page(Some(&copy), "Fixture Chat summary page").unwrap_err();
        assert!(error.message().contains(pattern), "{pattern}: {}", error.message());
    };
    mutate_page(
        &|copy| {
            let pinned = copy
                .as_object_mut()
                .unwrap()
                .get_mut("summaries")
                .unwrap()
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .find(|row| row.get("id").and_then(Value::as_str) == Some("chat_fixture_summary_01"))
                .unwrap();
            pinned.as_object_mut().unwrap().remove("triageRevision");
        },
        "triage times need a triageRevision",
    );
    mutate_page(
        &|copy| {
            let waiting = copy
                .as_object_mut()
                .unwrap()
                .get_mut("summaries")
                .unwrap()
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .find(|row| row.get("id").and_then(Value::as_str) == Some("chat_fixture_summary_02"))
                .unwrap();
            waiting.as_object_mut().unwrap().insert("attentionSince", "yesterday".into());
        },
        "attentionSince",
    );
    // A waiting run with no ask is still a waiting run.
    let without_summary = mutate_run_state(&|state| {
        state.remove("attentionSummary");
    });
    assert!(without_summary.is_ok());
}
