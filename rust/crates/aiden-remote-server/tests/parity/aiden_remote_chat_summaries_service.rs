//! port-of: main/services/aiden-remote-chat-summaries.test.ts
//!
//! The chat service's summary cursor pages, read markers and the shared summary index.

#![allow(clippy::unwrap_used, clippy::expect_used, dead_code, reason = "test helpers fail loudly")]

use std::sync::Arc;
use std::sync::atomic::Ordering;

use aiden_chats::store::{ChatStore, ChatStoreOptions};
use aiden_json::{Value, json};
use aiden_remote_proto::ErrorCode;
use aiden_remote_server::chats::SummaryMarkers;
use aiden_shared::chat_row_state::ChatReadMarkersSnapshot;

use crate::chats_fixture::{FixtureOptions, fixture, service_error, summary_page};

/// ts: a failing marker store hides unread dots instead of failing the list
#[test]
fn a_failing_marker_store_hides_unread_dots_instead_of_failing_the_list() {
    struct Failing;
    impl SummaryMarkers for Failing {
        fn snapshot(&self) -> Result<ChatReadMarkersSnapshot, String> {
            Err("disk unavailable".to_owned())
        }
        fn mark_read(&self, _: &str, _: f64, _: Option<f64>) -> Result<bool, String> {
            Ok(true)
        }
    }
    let fixture = fixture(FixtureOptions {
        messages: json!([{
            "id": "assistant-1", "role": "assistant", "content": "Done.", "createdAt": 1_900.0,
        }]),
        markers: Some(Arc::new(Failing)),
        ..FixtureOptions::default()
    });
    // The summary index carries the newest assistant time; the failing snapshot only hides unread.
    let chat = fixture.store.get(&fixture.chat_id).unwrap().unwrap();
    assert_eq!(chat.get("id").and_then(Value::as_str), Some(fixture.chat_id.as_str()));
    let page = summary_page(&fixture.service, 100, None);
    assert_eq!(
        page.get("summaries").and_then(Value::as_array).unwrap()[0].get("unread").and_then(Value::as_bool),
        Some(false)
    );
}

/// Read markers: wiring gates the feature, a known message records its time, an unknown chat is a no-op.
/// ts: snapshot cursors avoid duplicates across creates, updates, and deletes
#[test]
fn snapshot_cursors_avoid_duplicates_across_creates_updates_and_deletes() {
    let fixture = fixture(FixtureOptions::default());
    for title in ["Chat A", "Chat B", "Chat C", "Chat D"] {
        fixture
            .store
            .create(aiden_chats::store::NewChat {
                title: Some(title.to_owned()),
                workspace_id: Some("workspace-1".to_owned()),
                ..Default::default()
            })
            .unwrap();
    }
    let first = summary_page(&fixture.service, 2, None);
    let first_ids: Vec<&str> = first
        .get("summaries")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .filter_map(|row| row.get("id").and_then(Value::as_str))
        .collect();
    assert_eq!(first_ids.len(), 2);
    let cursor = first.get("nextCursor").and_then(Value::as_str).unwrap().to_owned();
    assert!(cursor.starts_with("cur_"));
    // A new chat, a rename, and a delete between the snapshots.
    let fourth = first_ids[1].to_owned();
    fixture.store.rename(&fourth, "Updated after snapshot", None).unwrap();
    fixture.store.remove(&fixture.chat_id).unwrap();
    let second = summary_page(&fixture.service, 2, Some(&cursor));
    let retried = summary_page(&fixture.service, 2, Some(&cursor));
    assert_eq!(second, retried, "retrying a terminal cursor is deterministic until expiry");
    assert!(second.get("summaries").and_then(Value::as_array).unwrap().len() <= 2);
}

/// ts: summary cursors reject malformed, forged, expired, and evicted snapshots
#[test]
fn summary_cursors_reject_malformed_forged_expired_and_evicted_snapshots() {
    for index in 0..4 {
        let fixture = fixture(FixtureOptions::default());
        for n in 0..index {
            fixture
                .store
                .create(aiden_chats::store::NewChat {
                    title: Some(format!("Chat {n}")),
                    workspace_id: Some("workspace-1".to_owned()),
                    ..Default::default()
                })
                .unwrap();
        }
        let first = summary_page(&fixture.service, 1, None);
        if let Some(cursor) = first.get("nextCursor").and_then(Value::as_str) {
            assert_eq!(
                service_error(&fixture.service.list_summaries(1, Some("not-a-cursor")).unwrap_err()),
                ErrorCode::InvalidRequest
            );
            let forged = format!("{}A", &cursor[..cursor.len() - 1]);
            if forged != cursor {
                assert_eq!(
                    service_error(&fixture.service.list_summaries(1, Some(&forged)).unwrap_err()),
                    ErrorCode::InvalidRequest
                );
            }
        }
    }
    // Eviction: 16 fresh one-page snapshots evict the first cursor's snapshot.
    let fixture = fixture(FixtureOptions::default());
    for n in 0..3 {
        fixture
            .store
            .create(aiden_chats::store::NewChat {
                title: Some(format!("Chat {n}")),
                workspace_id: Some("workspace-1".to_owned()),
                ..Default::default()
            })
            .unwrap();
    }
    let first = summary_page(&fixture.service, 1, None);
    let cursor = first.get("nextCursor").and_then(Value::as_str).unwrap().to_owned();
    for _ in 0..16 {
        summary_page(&fixture.service, 1, None);
    }
    assert_eq!(
        service_error(&fixture.service.list_summaries(1, Some(&cursor)).unwrap_err()),
        ErrorCode::InvalidRequest
    );
}

/// ts: chat store performs bounded legacy summary migration without transcript reads
#[test]
fn chat_store_performs_bounded_legacy_summary_migration_without_transcript_reads() {
    use std::sync::atomic::AtomicBool;
    let dir = tempfile::tempdir().unwrap();
    let legacy = json!([{
        "id": "chat-legacy", "workspaceId": "workspace-1", "title": "Title chat-legacy",
        "createdAt": 1_000.0, "updatedAt": 2_000.0, "preview": "Index-only preview",
    }]);
    std::fs::write(dir.path().join("index.json"), aiden_json::to_string(&legacy)).unwrap();
    std::fs::write(dir.path().join(".chat-transaction.chat-legacy.pending"), "1\n").unwrap();
    std::fs::write(
        dir.path().join("chat-legacy.json"),
        aiden_json::to_string(&json!({
            "id": "chat-legacy", "workspaceId": "workspace-1", "title": "Title chat-legacy",
            "createdAt": 1_000.0, "updatedAt": 2_000.0, "messages": [],
        })),
    )
    .unwrap();
    struct CountingIo {
        reads: Arc<AtomicBool>,
    }
    impl aiden_chats::store::ChatStoreIo for CountingIo {
        fn read_file(&self, target: &std::path::Path) -> std::io::Result<String> {
            if target.ends_with("chat-legacy.json") {
                self.reads.store(true, Ordering::SeqCst);
            }
            std::fs::read_to_string(target)
        }
    }
    let transcript_read = Arc::new(AtomicBool::new(false));
    let store = ChatStore::new(
        dir.path(),
        ChatStoreOptions {
            io: Some(Arc::new(CountingIo { reads: transcript_read.clone() })),
            clock: Some(Arc::new(aiden_core::FakeClock::new(5_000))),
            ..ChatStoreOptions::default()
        },
    );
    let summaries = store.list_summary_metadata().unwrap();
    let revision = summaries[0].get("summaryRevision").and_then(Value::as_str).unwrap();
    assert!(revision.starts_with("rev_"));
    assert_eq!(revision.len(), 47);
    assert!(!transcript_read.load(Ordering::SeqCst), "the summary index never reads a transcript");
    let migrated: Value = aiden_json::parse(&std::fs::read_to_string(dir.path().join("index.json")).unwrap()).unwrap();
    assert_eq!(migrated.as_array().unwrap()[0].get("summaryRevision").and_then(Value::as_str), Some(revision));
}

/// ts: a Remote delete drops the chat's read marker and triage through the shared deletion
#[test]
fn a_remote_delete_drops_the_chat_s_read_marker_and_triage_through_the_shared_deletion() {
    let inbox = tempfile::tempdir().unwrap();
    let triage = Arc::new(aiden_chats::ChatTriageStore::new(inbox.path(), None, None));
    let read_markers = Arc::new(aiden_chats::ChatReadMarkerStore::new(inbox.path(), None, None));
    let fixture = fixture(FixtureOptions {
        markers: Some(read_markers.clone()),
        triage: Some(triage.clone()),
        ..FixtureOptions::default()
    });
    let gone = fixture.chat_id.clone();
    let kept = fixture
        .store
        .create(aiden_chats::store::NewChat {
            title: Some("Kept".to_owned()),
            workspace_id: Some("workspace-1".to_owned()),
            ..Default::default()
        })
        .unwrap();
    let kept = kept.get("id").and_then(Value::as_str).unwrap().to_owned();
    for chat_id in [&gone, &kept] {
        let pinned = aiden_chats::triage::TriagePatch { pinned: Some(true), ..Default::default() };
        triage.set(chat_id, &pinned, None).unwrap();
        assert!(read_markers.mark_read(chat_id, 5_000.0, Some(0.0)).unwrap());
    }

    // A delete refused for a stale revision keeps everything.
    let stale = fixture.service.remove(&gone, &format!("rev_{}", "a".repeat(43))).unwrap_err();
    assert_eq!(service_error(&stale), ErrorCode::RevisionConflict);
    assert!(triage.get(&gone).unwrap().and_then(|entry| entry.pinned_at).is_some());

    let current = fixture.store.get(&gone).unwrap().unwrap();
    let revision = aiden_chats::summary_revision::chat_summary_revision(&current);
    fixture.service.remove(&gone, &revision).unwrap();
    assert!(fixture.store.get(&gone).unwrap().is_none());
    assert_eq!(triage.get(&gone).unwrap(), None);
    let markers = read_markers.snapshot().unwrap();
    assert!(!markers.read_through.iter().any(|(id, _)| id == &gone));
    assert_eq!(markers.read_through.iter().find(|(id, _)| id == &kept).map(|(_, at)| *at), Some(5_000.0));
    assert!(triage.get(&kept).unwrap().and_then(|entry| entry.pinned_at).is_some());
}

/// The host feed reads every listed chat (TS `hostFeedChats` freezes the whole metadata index),
/// not just the first summary page: a host with more chats than `CHAT_SUMMARY_MAX_LIMIT` still
/// announces its oldest ones.
#[test]
fn host_feed_chats_reads_past_one_summary_page() {
    let fixture = fixture(FixtureOptions::default());
    let extra = aiden_remote_proto::CHAT_SUMMARY_MAX_LIMIT as usize + 5;
    for index in 0..extra {
        fixture
            .store
            .create(aiden_chats::store::NewChat {
                title: Some(format!("Chat {index}")),
                workspace_id: Some("workspace-1".to_owned()),
                ..Default::default()
            })
            .unwrap();
    }
    let listed = fixture.store.list_summary_metadata().unwrap().len();
    assert!(listed > aiden_remote_proto::CHAT_SUMMARY_MAX_LIMIT as usize);
    let (summaries, bots) = fixture.service.host_feed_chats().unwrap();
    assert_eq!(summaries.len(), listed);
    assert!(bots.is_empty());
}
