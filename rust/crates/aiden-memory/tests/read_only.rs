//! Rust-only checks of the v0.1 read-only memory reader against a database built with the TS
//! schema (`memory-schema.sql`). The TS memory-store tests all seed through writes, which v0.1
//! does not port, so they stay pending in the ledger.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test helpers fail loudly")]

use std::fs;
use std::sync::Arc;

use aiden_core::FakeClock;
use aiden_memory::{MemoryProvenance, MemoryReader, fts_query};
use rusqlite::{Connection, params};

/// id, scope, text, provenance, source, chat, message, turn, at, expires, state, always-on.
type FactRow<'a> = (
    &'a str,
    &'a str,
    &'a str,
    &'a str,
    Option<&'a str>,
    Option<&'a str>,
    Option<&'a str>,
    Option<&'a str>,
    i64,
    Option<i64>,
    &'a str,
    i64,
);

fn seed(root: &std::path::Path) {
    let db = Connection::open(root.join("memory-v1.sqlite")).unwrap();
    db.execute_batch(include_str!("memory-schema.sql")).unwrap();
    let insert = "INSERT INTO memory_facts (id, scope_kind, scope_id, normalized_text, provenance_kind, source_id, source_chat_id,
        source_message_id, source_turn_id, created_at, updated_at, confidence, expires_at, review_state, state, supersedes_id, always_on)
        VALUES (?1, 'workspace', ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9, 0.9, ?10, 'approved', ?11, NULL, ?12)";
    let rows: [FactRow; 4] = [
        ("f1", "ws", "Prefers tabs over spaces", "user_edit", Some("edit-1"), None, None, None, 10, None, "active", 1),
        (
            "f2",
            "ws",
            "Deploys with cf deploy",
            "chat_message",
            None,
            Some("chat-1"),
            Some("m-1"),
            Some("turn-1"),
            20,
            None,
            "active",
            0,
        ),
        (
            "f3",
            "ws",
            "Old expired preference for tabs",
            "user_edit",
            Some("edit-2"),
            None,
            None,
            None,
            30,
            Some(50),
            "active",
            1,
        ),
        (
            "f4",
            "other",
            "Prefers tabs in another scope",
            "user_edit",
            Some("edit-3"),
            None,
            None,
            None,
            40,
            None,
            "active",
            1,
        ),
    ];
    for (id, scope, text, kind, source, chat, message, turn, at, expires, state, always) in rows {
        db.execute(insert, params![id, scope, text, kind, source, chat, message, turn, at, expires, state, always])
            .unwrap();
    }
    db.execute(
        "INSERT INTO memory_documents (id, scope_kind, scope_id, kind, normalized_text, source_chat_id, source_id, updated_at)
         VALUES ('d1', 'workspace', 'ws', 'transcript', 'We talked about tabs and deploys', 'chat-9', 'msg-9', 5)",
        [],
    )
    .unwrap();
}

#[test]
fn a_missing_database_reads_as_empty_and_is_never_created() {
    let root = tempfile::tempdir().unwrap();
    let reader = MemoryReader::new(root.path(), 100, Arc::new(FakeClock::new(100)));
    assert!(reader.list("ws").unwrap().is_empty());
    assert!(reader.always_on("ws", 6).unwrap().is_empty());
    assert!(reader.search("ws", "tabs", 8).unwrap().is_empty());
    assert!(fs::read_dir(root.path()).unwrap().next().is_none(), "reading created nothing");
}

#[test]
fn reads_are_scoped_unexpired_and_cited_like_the_ts_store() {
    let root = tempfile::tempdir().unwrap();
    seed(root.path());
    let reader = MemoryReader::new(root.path(), 100, Arc::new(FakeClock::new(100)));

    let listed: Vec<_> = reader.list("ws").unwrap().into_iter().map(|f| f.id).collect();
    assert_eq!(listed, ["f3", "f2", "f1"]);

    // f3 expired at 50, so only f1 is always-on now; f4 is another scope.
    let always: Vec<_> = reader.always_on("ws", 6).unwrap().into_iter().map(|f| f.id).collect();
    assert_eq!(always, ["f1"]);

    let found = reader.search("ws", "TABS!", 8).unwrap();
    assert_eq!(found.iter().map(|r| r.fact.id.as_str()).collect::<Vec<_>>(), ["f1"]);
    assert_eq!(found[0].citation, "memory:f1");
    assert_eq!(found[0].fact.provenance, MemoryProvenance::UserEdit { source_id: "edit-1".into() });

    let deploy = reader.search("ws", "deploy deploys", 8).unwrap();
    assert_eq!(
        deploy[0].fact.provenance,
        MemoryProvenance::ModelProposal {
            chat_id: "chat-1".into(),
            turn_id: "turn-1".into(),
            anchor_message_id: "m-1".into()
        }
    );

    let recalled = reader.recall("ws", "tabs", 8).unwrap();
    let citations: Vec<_> = recalled.iter().map(|r| r.citation.as_str()).collect();
    assert_eq!(citations, ["memory:f1", "transcript:chat-9/msg-9"]);
    assert!(reader.list("../escape").unwrap_err().to_string().contains("The memory scope is invalid."));
}

#[test]
fn the_reader_never_writes_the_database() {
    let root = tempfile::tempdir().unwrap();
    seed(root.path());
    let file = root.path().join("memory-v1.sqlite");
    let before = fs::read(&file).unwrap();
    let reader = MemoryReader::new(root.path(), 100, Arc::new(FakeClock::new(100)));
    reader.list("ws").unwrap();
    reader.recall("ws", "tabs", 8).unwrap();
    assert_eq!(fs::read(&file).unwrap(), before);
}

#[test]
fn fts_queries_quote_distinct_terms_like_the_ts_helper() {
    assert_eq!(fts_query("Tabs, TABS and \"x\" ２０２６").as_deref(), Some("\"tabs\" OR \"and\" OR \"2026\""));
    assert_eq!(fts_query("a ! ?"), None);
}
