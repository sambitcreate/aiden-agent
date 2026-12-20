//! port-of: main/services/memory-store.perf.test.ts
//!
//! Timing budgets for incremental metadata diffing and indexed source-chat deletion. This file
//! remains in the CI-selected target so `cargo xtask parity verify` (which reads `ci` and `e2e`
//! JUnit reports) verifies both `/// ts:` parity cases; its assertions carry the same ex-sync
//! budgets because the measurement subtracts the machine's raw WAL sync cost. For isolated serial
//! opt-in measurement outside CI (with warm-up and printed telemetry), run
//! `cargo xtask test --profile manual -p aiden-memory` (`tests/manual/main.rs`).

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "perf fixtures fail loudly")]

use std::path::Path;
use std::sync::Arc;

use aiden_core::{Clock as _, FakeClock, SystemClock};
use aiden_memory::{
    MemoryChat, MemoryChatMessage, MemoryFactInput, MemoryMetadataInput, MemoryProvenance, MemoryScope, MemoryStore,
    memory_metadata_for_chat,
};
use rusqlite::Connection;

/// Node runs the two timed cases one after the other ("run it alone"); libtest would run them on
/// parallel threads that contend for the disk, so each case holds this lock while it measures.
static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

const DELETE_SOURCE_CHAT_EX_SYNC_BUDGET_MS: f64 = 2.0;
const INCREMENTAL_APPEND_EX_SYNC_BUDGET_MS: f64 = 5.0;

fn median(values: &mut [f64]) -> f64 {
    values.sort_by(|a, b| a.total_cmp(b));
    values[values.len() / 2]
}

struct Probe {
    normal: Connection,
    full: Connection,
    normal_tick: i64,
    full_tick: i64,
    clock: SystemClock,
}

impl Probe {
    fn open(file: &Path, sync_mode: &str) -> (Connection, i64) {
        let database = Connection::open(file).expect("probe database");
        database
            .execute_batch(&format!(
                "PRAGMA journal_mode = WAL;
                 PRAGMA synchronous = {sync_mode};
                 CREATE TABLE sync_probe (id INTEGER PRIMARY KEY, tick INTEGER NOT NULL);
                 INSERT INTO sync_probe (id, tick) VALUES (1, 0);"
            ))
            .expect("probe schema");
        let mut probe = (database, 0);
        commit_once(&mut probe);
        commit_once(&mut probe);
        probe
    }

    fn new(dir: &Path) -> Self {
        let clock = SystemClock::new();
        let (normal, normal_tick) = Self::open(&dir.join("wal-sync-normal.sqlite"), "NORMAL");
        let (full, full_tick) = Self::open(&dir.join("wal-sync-full.sqlite"), "FULL");
        Self { normal, full, normal_tick, full_tick, clock }
    }

    fn sample(&mut self) -> (f64, f64) {
        let clock = self.clock;
        let normal = commit(&mut self.normal, &mut self.normal_tick, &clock);
        let full = commit(&mut self.full, &mut self.full_tick, &clock);
        (normal, full)
    }
}

fn commit(database: &mut Connection, tick: &mut i64, clock: &SystemClock) -> f64 {
    *tick += 1;
    let start = clock.monotonic();
    database.execute_batch("BEGIN IMMEDIATE").expect("begin");
    database.execute("UPDATE sync_probe SET tick = ?1 WHERE id = 1", [*tick]).expect("update");
    database.execute_batch("COMMIT").expect("commit");
    (clock.monotonic() - start).as_secs_f64() * 1_000.0
}

fn commit_once(probe: &mut (Connection, i64)) {
    let clock = SystemClock::new();
    commit(&mut probe.0, &mut probe.1, &clock);
}

struct Fixture {
    _root: tempfile::TempDir,
    store: MemoryStore,
    probe: Probe,
}

fn fixture(now: i64) -> Fixture {
    let root = tempfile::tempdir().expect("temp dir");
    let store_dir = root.path().join("store");
    let probe_dir = root.path().join("probe");
    std::fs::create_dir_all(&probe_dir).expect("probe dir");
    Fixture {
        store: MemoryStore::new(&store_dir, Arc::new(FakeClock::new(now))),
        probe: Probe::new(&probe_dir),
        _root: root,
    }
}

fn documents(chat: &str, count: usize, base: i64, text: impl Fn(usize) -> String) -> Vec<MemoryMetadataInput> {
    (0..count)
        .map(|i| MemoryMetadataInput {
            id: format!("{chat}-{i}"),
            kind: "transcript".to_owned(),
            text: text(i),
            chat_id: chat.to_owned(),
            source_id: format!("m-{i}"),
            created_at: Some(base + i as i64),
        })
        .collect()
}

fn put(
    store: &MemoryStore,
    scope: &MemoryScope,
    id: &str,
    text: &str,
    provenance: MemoryProvenance,
    supersedes: Option<&str>,
) {
    store
        .put(MemoryFactInput {
            id: Some(id.to_owned()),
            scope: scope.clone(),
            text: text.to_owned(),
            provenance,
            confidence: None,
            expires_at: None,
            supersedes_id: supersedes.map(str::to_owned),
            always_on: false,
        })
        .expect("put");
}

/// ts: deleteSourceChat finishes under 2 ms ex-sync median over a 4,000-document workspace
#[test]
fn delete_source_chat_finishes_under_2_ms_ex_sync_median_over_a_4000_document_workspace() {
    let _serial = SERIAL.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut fixture = fixture(1_000);
    let workspace = MemoryScope::workspace("workspace-perf");
    for chat in 0..4 {
        let chat_id = format!("bulk-chat-{chat}");
        let documents = documents(&chat_id, 1_000, 1_000, |i| format!("Workspace history chat {chat} entry {i}."));
        fixture.store.replace_chat_metadata(&workspace, &chat_id, &documents).expect("bulk documents");
    }
    for i in 0..200usize {
        let base = fixture
            .store
            .put(MemoryFactInput {
                id: Some(format!("fact-base-{i}")),
                scope: workspace.clone(),
                text: format!("Baseline durable fact number {i}."),
                provenance: MemoryProvenance::ChatMessage {
                    chat_id: format!("bulk-chat-{}", i % 4),
                    message_id: format!("m-{i}"),
                },
                confidence: None,
                expires_at: None,
                supersedes_id: None,
                always_on: false,
            })
            .expect("base fact");
        if i % 5 == 0 {
            put(
                &fixture.store,
                &workspace,
                &format!("fact-sup-{i}"),
                &format!("Updated durable fact number {i}."),
                MemoryProvenance::UserEdit { source_id: "editor".to_owned() },
                Some(&base.id),
            );
        }
    }

    let mut durations = Vec::new();
    let mut normal_samples = Vec::new();
    let mut full_samples = Vec::new();
    for i in 0..15 {
        let target_chat = format!("ephemeral-del-{i}");
        let documents = (0..20).map(|d| MemoryMetadataInput {
            id: format!("{target_chat}-{d}"),
            kind: "transcript".to_owned(),
            text: format!("Disposable transcript item {d} in {target_chat}."),
            chat_id: target_chat.clone(),
            source_id: format!("m-{d}"),
            created_at: Some(5_000 + d as i64),
        });
        fixture
            .store
            .replace_chat_metadata(&workspace, &target_chat, &documents.collect::<Vec<_>>())
            .expect("ephemeral documents");
        put(
            &fixture.store,
            &workspace,
            &format!("fact-{target_chat}"),
            &format!("Fact sourced from {target_chat}."),
            MemoryProvenance::ChatMessage { chat_id: target_chat.clone(), message_id: "m-0".to_owned() },
            None,
        );
        let (normal, full) = fixture.probe.sample();
        normal_samples.push(normal);
        full_samples.push(full);
        let start = fixture.probe.clock.monotonic();
        let deleted = fixture.store.delete_source_chat(&target_chat, None).expect("delete source chat");
        durations.push((fixture.probe.clock.monotonic() - start).as_secs_f64() * 1_000.0);
        assert_eq!(deleted, 1);
    }
    let median_ms = median(&mut durations);
    let wal_sync_median = (median(&mut full_samples) - median(&mut normal_samples)).max(0.0);
    let ex_sync = median_ms - wal_sync_median;
    assert!(
        ex_sync < DELETE_SOURCE_CHAT_EX_SYNC_BUDGET_MS,
        "expected deleteSourceChat ex-sync median < {DELETE_SOURCE_CHAT_EX_SYNC_BUDGET_MS} ms (WAL sync delta {wal_sync_median:.3} ms), recorded {median_ms:.3} ms ({ex_sync:.3} ms ex-sync)"
    );
}

/// ts: appending 1 message to a 1,000-message chat over a 4,000-document workspace runs under 5 ms ex-sync median
#[test]
fn appending_1_message_to_a_1000_message_chat_over_a_4000_document_workspace_runs_under_5_ms_ex_sync_median() {
    let _serial = SERIAL.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut fixture = fixture(1_000);
    let workspace = MemoryScope::workspace("workspace-perf");
    for chat in 0..4 {
        let chat_id = format!("workspace-chat-{chat}");
        let documents = documents(&chat_id, 1_000, 1_000 + chat as i64 * 1_000, |i| {
            format!("Historical workspace conversation {chat} turn {i} covering architecture.")
        });
        fixture.store.replace_chat_metadata(&workspace, &chat_id, &documents).expect("bulk documents");
    }
    let mut messages: Vec<MemoryChatMessage> = (0..1_000)
        .map(|i| MemoryChatMessage {
            id: format!("active-msg-{i}"),
            role: if i % 2 == 0 { "user" } else { "assistant" }.to_owned(),
            content: format!("Active conversation turn {i} discussing release milestones and verification."),
            created_at: 10_000 + i as i64,
            ..MemoryChatMessage::default()
        })
        .collect();
    let mut active_chat = MemoryChat { id: "active-long-chat".to_owned(), messages: messages.clone() };
    fixture
        .store
        .replace_chat_metadata(&workspace, "active-long-chat", &memory_metadata_for_chat(&active_chat))
        .expect("initial metadata");

    let mut durations = Vec::new();
    let mut normal_samples = Vec::new();
    let mut full_samples = Vec::new();
    for turn in 0..15 {
        messages.push(MemoryChatMessage {
            id: format!("active-msg-{}", 1_000 + turn),
            role: if turn % 2 == 0 { "user" } else { "assistant" }.to_owned(),
            content: format!("Follow-up prompt {turn} extending the 1,000-message workspace conversation."),
            created_at: 20_000 + turn,
            ..MemoryChatMessage::default()
        });
        active_chat.messages = messages.clone();
        let (normal, full) = fixture.probe.sample();
        normal_samples.push(normal);
        full_samples.push(full);
        let start = fixture.probe.clock.monotonic();
        let metadata = memory_metadata_for_chat(&active_chat);
        fixture.store.replace_chat_metadata(&workspace, "active-long-chat", &metadata).expect("append metadata");
        durations.push((fixture.probe.clock.monotonic() - start).as_secs_f64() * 1_000.0);
    }
    let median_ms = median(&mut durations);
    let wal_sync_median = (median(&mut full_samples) - median(&mut normal_samples)).max(0.0);
    let ex_sync = median_ms - wal_sync_median;
    assert!(
        ex_sync < INCREMENTAL_APPEND_EX_SYNC_BUDGET_MS,
        "expected 1-message append ex-sync median < {INCREMENTAL_APPEND_EX_SYNC_BUDGET_MS} ms (WAL sync delta {wal_sync_median:.3} ms), recorded {median_ms:.3} ms ({ex_sync:.3} ms ex-sync)"
    );
}
