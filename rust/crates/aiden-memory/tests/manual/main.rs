//! Opt-in performance budgets for `aiden-memory` (mirroring `main/services/memory-store.perf.test.ts`).
//!
//! Run serially outside CI:
//! - Debug:   `cargo xtask test --profile manual -p aiden-memory`
//! - Release: `cargo test --locked --release -p aiden-memory --test manual -- --test-threads=1 --nocapture`
//!
//! Never carries `//! port-of:` or `/// ts:` parity markers: those stay on `tests/perf.rs` so
//! `cargo xtask parity check` and `cargo xtask parity verify` remain satisfied without ledger edits.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "opt-in perf harness")]

use std::path::Path;
use std::sync::Arc;

use aiden_core::{Clock as _, FakeClock, SystemClock};
use aiden_memory::{
    MemoryChat, MemoryChatMessage, MemoryFactInput, MemoryMetadataInput, MemoryProvenance, MemoryScope, MemoryStore,
    memory_metadata_for_chat,
};
use rusqlite::Connection;

const DELETE_SOURCE_CHAT_EX_SYNC_BUDGET_MS: f64 = 2.0;
const INCREMENTAL_APPEND_EX_SYNC_BUDGET_MS: f64 = 5.0;
const WARMUP_SAMPLES: usize = 2;
const MEASURED_SAMPLES: usize = 15;

fn percentile(values: &mut [f64], num: usize, den: usize) -> f64 {
    values.sort_by(|a, b| a.total_cmp(b));
    let idx = ((values.len() * num) / den).min(values.len().saturating_sub(1));
    values[idx]
}

fn median(values: &mut [f64]) -> f64 {
    percentile(values, 1, 2)
}

fn build_profile() -> &'static str {
    if cfg!(debug_assertions) { "debug" } else { "release" }
}

struct WalSyncProbe {
    normal: Connection,
    full: Connection,
    normal_tick: i64,
    full_tick: i64,
    clock: SystemClock,
}

impl WalSyncProbe {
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
    probe: WalSyncProbe,
}

fn fixture(now: i64) -> Fixture {
    let root = tempfile::tempdir().expect("temp dir");
    let store_dir = root.path().join("store");
    let probe_dir = root.path().join("probe");
    std::fs::create_dir_all(&probe_dir).expect("probe dir");
    Fixture {
        store: MemoryStore::new(&store_dir, Arc::new(FakeClock::new(now))),
        probe: WalSyncProbe::new(&probe_dir),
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

#[test]
fn memory_delete_source_chat_ex_sync_budget() {
    let mut fixture = fixture(1_000);
    let workspace = MemoryScope::workspace("workspace-perf");
    for chat in 0..4 {
        let chat_id = format!("bulk-chat-{chat}");
        let docs = documents(&chat_id, 1_000, 1_000, |i| format!("Workspace history chat {chat} entry {i}."));
        fixture.store.replace_chat_metadata(&workspace, &chat_id, &docs).expect("bulk documents");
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

    let mut durations = Vec::with_capacity(MEASURED_SAMPLES);
    let mut normal_samples = Vec::with_capacity(MEASURED_SAMPLES);
    let mut full_samples = Vec::with_capacity(MEASURED_SAMPLES);
    for i in 0..(WARMUP_SAMPLES + MEASURED_SAMPLES) {
        let target_chat = format!("ephemeral-del-{i}");
        let docs: Vec<MemoryMetadataInput> = (0..20)
            .map(|d| MemoryMetadataInput {
                id: format!("{target_chat}-{d}"),
                kind: "transcript".to_owned(),
                text: format!("Disposable transcript item {d} in {target_chat}."),
                chat_id: target_chat.clone(),
                source_id: format!("m-{d}"),
                created_at: Some(5_000 + d as i64),
            })
            .collect();
        fixture.store.replace_chat_metadata(&workspace, &target_chat, &docs).expect("ephemeral documents");
        put(
            &fixture.store,
            &workspace,
            &format!("fact-{target_chat}"),
            &format!("Fact sourced from {target_chat}."),
            MemoryProvenance::ChatMessage { chat_id: target_chat.clone(), message_id: "m-0".to_owned() },
            None,
        );
        let (normal, full) = fixture.probe.sample();
        let start = fixture.probe.clock.monotonic();
        let deleted = fixture.store.delete_source_chat(&target_chat, None).expect("delete source chat");
        let elapsed_ms = (fixture.probe.clock.monotonic() - start).as_secs_f64() * 1_000.0;
        assert_eq!(deleted, 1);
        if i >= WARMUP_SAMPLES {
            normal_samples.push(normal);
            full_samples.push(full);
            durations.push(elapsed_ms);
        }
    }

    let p95_ms = percentile(&mut durations, 95, 100);
    let median_ms = median(&mut durations);
    let wal_sync_median = (median(&mut full_samples) - median(&mut normal_samples)).max(0.0);
    let ex_sync = median_ms - wal_sync_median;
    eprintln!(
        "[perf:aiden-memory] delete_source_chat profile={} median={median_ms:.3}ms p95={p95_ms:.3}ms wal_sync={wal_sync_median:.3}ms ex_sync={ex_sync:.3}ms budget={DELETE_SOURCE_CHAT_EX_SYNC_BUDGET_MS:.1}ms",
        build_profile()
    );
    assert!(
        ex_sync < DELETE_SOURCE_CHAT_EX_SYNC_BUDGET_MS,
        "expected deleteSourceChat ex-sync median < {DELETE_SOURCE_CHAT_EX_SYNC_BUDGET_MS} ms (WAL sync delta {wal_sync_median:.3} ms), recorded {median_ms:.3} ms ({ex_sync:.3} ms ex-sync)"
    );
}

#[test]
fn memory_incremental_append_ex_sync_budget() {
    let mut fixture = fixture(1_000);
    let workspace = MemoryScope::workspace("workspace-perf");
    for chat in 0..4 {
        let chat_id = format!("workspace-chat-{chat}");
        let docs = documents(&chat_id, 1_000, 1_000 + chat as i64 * 1_000, |i| {
            format!("Historical workspace conversation {chat} turn {i} covering architecture.")
        });
        fixture.store.replace_chat_metadata(&workspace, &chat_id, &docs).expect("bulk documents");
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

    let mut durations = Vec::with_capacity(MEASURED_SAMPLES);
    let mut normal_samples = Vec::with_capacity(MEASURED_SAMPLES);
    let mut full_samples = Vec::with_capacity(MEASURED_SAMPLES);
    for turn in 0..(WARMUP_SAMPLES + MEASURED_SAMPLES) {
        messages.push(MemoryChatMessage {
            id: format!("active-msg-{}", 1_000 + turn),
            role: if turn % 2 == 0 { "user" } else { "assistant" }.to_owned(),
            content: format!("Follow-up prompt {turn} extending the 1,000-message workspace conversation."),
            created_at: 20_000 + turn as i64,
            ..MemoryChatMessage::default()
        });
        active_chat.messages = messages.clone();
        let (normal, full) = fixture.probe.sample();
        let start = fixture.probe.clock.monotonic();
        let metadata = memory_metadata_for_chat(&active_chat);
        fixture.store.replace_chat_metadata(&workspace, "active-long-chat", &metadata).expect("append metadata");
        let elapsed_ms = (fixture.probe.clock.monotonic() - start).as_secs_f64() * 1_000.0;
        if turn >= WARMUP_SAMPLES {
            normal_samples.push(normal);
            full_samples.push(full);
            durations.push(elapsed_ms);
        }
    }

    let p95_ms = percentile(&mut durations, 95, 100);
    let median_ms = median(&mut durations);
    let wal_sync_median = (median(&mut full_samples) - median(&mut normal_samples)).max(0.0);
    let ex_sync = median_ms - wal_sync_median;
    eprintln!(
        "[perf:aiden-memory] incremental_append profile={} median={median_ms:.3}ms p95={p95_ms:.3}ms wal_sync={wal_sync_median:.3}ms ex_sync={ex_sync:.3}ms budget={INCREMENTAL_APPEND_EX_SYNC_BUDGET_MS:.1}ms",
        build_profile()
    );
    assert!(
        ex_sync < INCREMENTAL_APPEND_EX_SYNC_BUDGET_MS,
        "expected 1-message append ex-sync median < {INCREMENTAL_APPEND_EX_SYNC_BUDGET_MS} ms (WAL sync delta {wal_sync_median:.3} ms), recorded {median_ms:.3} ms ({ex_sync:.3} ms ex-sync)"
    );
}
