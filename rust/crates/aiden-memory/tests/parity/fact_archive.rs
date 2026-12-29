//! port-of: main/services/memory-store.test.ts
//!
//! The archive of a full scope (v0.75.0), on files both apps have written.

use std::sync::{Arc, Mutex};

use aiden_core::Clock;
use aiden_memory::{
    MAX_SCOPE_FACTS, MEMORY_DATABASE_FILENAME, MemoryFact, MemoryFactInput, MemoryImportSource, MemoryProvenance,
    MemoryReader, MemoryScope, MemoryStore, ScopeAlias,
};
use pretty_assertions::assert_eq;
use rusqlite::{Connection, params};

/// What Electron 0.75 runs on opening the file.
const ELECTRON_SCHEMA: &str = include_str!("../electron-memory-schema.sql");
/// The same for 0.74, which knows no archive.
const V0_74_SCHEMA: &str = include_str!("../memory-schema.sql");
const FULL: &str = "This memory scope is full. Remove some saved facts before adding more.";

struct TestClock(Mutex<i64>);

impl Clock for TestClock {
    fn now_ms(&self) -> i64 {
        *self.0.lock().unwrap()
    }

    fn monotonic(&self) -> std::time::Duration {
        std::time::Duration::from_millis(self.now_ms().max(0) as u64)
    }
}

struct Fixture {
    root: tempfile::TempDir,
    clock: Arc<TestClock>,
    store: MemoryStore,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let clock = Arc::new(TestClock(Mutex::new(1_000)));
        let store = MemoryStore::new(root.path(), clock.clone());
        Self { root, clock, store }
    }

    fn at(&self, now: i64) -> &MemoryStore {
        *self.clock.0.lock().unwrap() = now;
        &self.store
    }

    fn db(&self) -> Connection {
        Connection::open(self.root.path().join(MEMORY_DATABASE_FILENAME)).unwrap()
    }

    /// `(archived_at, last_used_at)` of a fact.
    fn marks(&self, id: &str) -> (Option<i64>, Option<i64>) {
        self.db()
            .query_row("SELECT archived_at, last_used_at FROM memory_facts WHERE id = ?1", [id], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .unwrap()
    }

    /// Facts that count towards the maximum.
    fn shown(&self) -> usize {
        self.store.list(&scope()).unwrap().iter().filter(|f| f.state == "active" && f.archived_at.is_none()).count()
    }
}

fn scope() -> MemoryScope {
    MemoryScope::workspace("workspace-a")
}

fn chat() -> MemoryProvenance {
    MemoryProvenance::ChatMessage { chat_id: "chat-1".into(), message_id: "m-1".into() }
}

fn typed() -> MemoryProvenance {
    MemoryProvenance::UserEdit { source_id: "settings".into() }
}

fn input(id: &str, text: &str, provenance: MemoryProvenance) -> MemoryFactInput {
    MemoryFactInput {
        id: Some(id.to_owned()),
        scope: scope(),
        text: text.to_owned(),
        provenance,
        confidence: None,
        expires_at: None,
        supersedes_id: None,
        always_on: false,
    }
}

fn always_on(id: &str, text: &str) -> MemoryFactInput {
    MemoryFactInput { always_on: true, ..input(id, text, chat()) }
}

fn ids(facts: &[MemoryFact]) -> Vec<&str> {
    facts.iter().map(|fact| fact.id.as_str()).collect()
}

/// `seedAutoFacts`, with Electron's own INSERT: `<prefix>-<index>`, saved from `base` on.
fn seed(db: &Connection, count: usize, prefix: &str, kind: &str, always_on: bool, base: i64) {
    db.execute_batch("BEGIN IMMEDIATE").unwrap();
    for index in 0..count {
        let typed = kind == "user_edit";
        db.execute(
            "INSERT INTO memory_facts (
               id, scope_kind, scope_id, normalized_text, provenance_kind,
               source_id, source_chat_id, source_message_id, source_turn_id, created_at, updated_at,
               confidence, expires_at, review_state, state, supersedes_id, always_on
             ) VALUES (?1, 'workspace', 'workspace-a', ?2, ?3, ?4, ?5, ?6, NULL, ?7, ?7, 1, NULL, 'approved', 'active', NULL, ?8)",
            params![
                format!("{prefix}-{index}"),
                format!("Seeded {prefix} fact number {index} with uniquetoken{prefix}{index}."),
                kind,
                typed.then(|| format!("editor-{index}")),
                (!typed).then_some("chat-seed"),
                (!typed).then(|| format!("msg-{index}")),
                base + index as i64,
                i64::from(always_on),
            ],
        )
        .unwrap();
    }
    db.execute_batch("COMMIT").unwrap();
}

/// rust-only: v0.75.0 "opening a legacy memory-v1.sqlite adds archived_at and last_used_at safely under concurrent opens"
#[test]
fn opening_an_older_file_adds_both_columns_safely_when_several_programs_open_it_at_once() {
    for _ in 0..10 {
        let root = tempfile::tempdir().unwrap();
        let db = Connection::open(root.path().join(MEMORY_DATABASE_FILENAME)).unwrap();
        db.execute_batch("PRAGMA journal_mode = WAL;").unwrap();
        db.execute_batch(V0_74_SCHEMA).unwrap();
        seed(&db, 1, "legacy", "chat_message", true, 100);

        let clock = Arc::new(TestClock(Mutex::new(2_000)));
        let reader = MemoryReader::new(root.path(), 100, clock.clone());
        assert_eq!(ids(&reader.always_on("workspace-a", 6).unwrap()), ["legacy-0"], "read before any writer came");

        let start = std::sync::Barrier::new(4);
        std::thread::scope(|threads| {
            for _ in 0..4 {
                threads.spawn(|| {
                    let store = MemoryStore::new(root.path(), clock.clone());
                    start.wait();
                    let facts = store.list(&scope()).unwrap();
                    assert_eq!((ids(&facts), facts[0].archived_at), (vec!["legacy-0"], None));
                });
            }
        });
        db.execute_batch("SELECT source_turn_id, archived_at, last_used_at FROM memory_facts").unwrap();
    }
}

/// rust-only: v0.75.0 "saving the 2,001st fact archives the LRU eligible automatic fact and respects recall recency"
#[test]
fn saving_the_2_001st_fact_archives_the_least_recently_used_automatic_fact() {
    let f = Fixture::new();
    f.store.put(input("protected-user", "User edited preference stays active.", typed())).unwrap();
    f.store.put(always_on("protected-always-on", "Always-on automatic fact stays active.")).unwrap();
    f.at(2_000).put(input("auto-a", "Automatic fact alpha with zephyralpha.", chat())).unwrap();
    f.store.put(input("auto-b", "Automatic fact beta with zephyrbeta.", chat())).unwrap();
    seed(&f.db(), MAX_SCOPE_FACTS - 4, "fill", "chat_message", false, 5_000);

    // Recalling auto-a makes auto-b the one used least recently.
    assert_eq!(f.at(50_000).search(&scope(), "zephyralpha", 8).unwrap()[0].fact.id, "auto-a");
    assert_eq!(ids(&f.store.always_on(&scope(), 6).unwrap()), ["protected-always-on"]);
    assert_eq!(f.marks("auto-a"), (None, Some(50_000)));
    assert_eq!(f.marks("protected-always-on"), (None, Some(50_000)));

    let saved = f.at(60_000).put(input("fact-2001", "The 2,001st durable fact succeeds cleanly.", chat())).unwrap();
    assert_eq!((saved.id.as_str(), saved.archived_at), ("fact-2001", None));
    let archived: Vec<_> =
        f.store.list(&scope()).unwrap().into_iter().filter_map(|fact| Some((fact.id, fact.archived_at?))).collect();
    assert_eq!(archived, [("auto-b".to_owned(), 60_000)]);
    assert_eq!(f.shown(), MAX_SCOPE_FACTS);
}

/// rust-only: v0.75.0 "saving a fact when all 2,000 active facts are protected fails without modifying any row"
#[test]
fn a_scope_full_of_protected_facts_refuses_and_changes_nothing() {
    let f = Fixture::new();
    f.store.list(&scope()).unwrap();
    seed(&f.db(), 12, "always", "chat_message", true, 1_000);
    seed(&f.db(), MAX_SCOPE_FACTS - 12, "user", "user_edit", false, 2_000);
    let before = f.store.list(&scope()).unwrap();

    let refused = f.store.put(input("over-capacity", "Cannot evict protected facts.", chat())).unwrap_err();
    assert_eq!(refused.to_string(), FULL);
    assert_eq!(f.store.list(&scope()).unwrap(), before);

    // Replacing a fact needs no room, and an automatic one may still be exchanged.
    let replacement = MemoryFactInput {
        supersedes_id: Some("user-0".to_owned()),
        ..input("replacement", "A newer automatic version.", chat())
    };
    f.store.put(replacement).unwrap();
    f.at(3_000).put(input("next", "The next automatic fact.", chat())).unwrap();
    assert_eq!(f.marks("replacement").0, Some(3_000));
    assert_eq!(f.shown(), MAX_SCOPE_FACTS);
}

/// rust-only: v0.75.0 "search restores matched archived facts, updates last_used_at, and archives LRU active fact at capacity"
#[test]
fn a_search_brings_an_archived_fact_back_and_archives_another_when_the_scope_is_full() {
    let f = Fixture::new();
    f.store.put(input("oldest-auto", "Archived memory about cobaltquartztelescope.", chat())).unwrap();
    f.at(2_000).put(input("second-oldest-auto", "Second oldest automatic fact.", chat())).unwrap();
    seed(&f.db(), MAX_SCOPE_FACTS - 2, "cap", "chat_message", false, 10_000);
    f.at(20_000).put(input("trigger", "Trigger archival of oldest automatic fact.", chat())).unwrap();
    assert_eq!(f.marks("oldest-auto"), (Some(20_000), None));

    let found = f.at(30_000).search(&scope(), "cobaltquartztelescope", 8).unwrap();
    assert_eq!((found.len(), found[0].fact.id.as_str(), found[0].fact.archived_at), (1, "oldest-auto", None));
    assert_eq!(f.marks("oldest-auto"), (None, Some(30_000)));
    assert_eq!(f.marks("second-oldest-auto"), (Some(30_000), None));
    assert_eq!(f.shown(), MAX_SCOPE_FACTS);
}

/// A matched fact never makes room for another match, and without room a match stays archived.
#[test]
fn a_search_without_room_still_finds_archived_facts_and_leaves_them_archived() {
    let f = Fixture::new();
    f.store.put(input("shown", "Shown note about opalharbor.", chat())).unwrap();
    f.store.put(input("hidden", "Hidden note about opalharbor.", chat())).unwrap();
    f.db().execute("UPDATE memory_facts SET archived_at = 500 WHERE id = 'hidden'", []).unwrap();
    seed(&f.db(), MAX_SCOPE_FACTS - 1, "user", "user_edit", false, 2_000);

    let found = f.at(9_000).search(&scope(), "opalharbor", 8).unwrap();
    let mut archived: Vec<_> = found.iter().map(|hit| (hit.fact.id.as_str(), hit.fact.archived_at)).collect();
    archived.sort();
    assert_eq!(archived, [("hidden", Some(500)), ("shown", None)]);
    assert_eq!((f.marks("hidden"), f.marks("shown")), ((Some(500), Some(9_000)), (None, Some(9_000))));

    // One deleted fact is room enough.
    assert!(f.store.remove(&scope(), "user-0").unwrap());
    f.store.search(&scope(), "opalharbor", 8).unwrap();
    assert_eq!((f.marks("hidden").0, f.shown()), (None, MAX_SCOPE_FACTS));
}

/// rust-only: v0.75.0 "put with exact normalized text of an archived fact restores the existing row in place"
#[test]
fn saving_an_archived_text_again_brings_the_same_fact_back() {
    let f = Fixture::new();
    f.store.put(input("archived-target", "Prefer strict TypeScript checks.", chat())).unwrap();
    f.at(2_000).put(input("next-lru", "Next LRU automatic fact.", chat())).unwrap();
    seed(&f.db(), MAX_SCOPE_FACTS - 2, "dup", "chat_message", false, 10_000);
    f.at(20_000).put(input("push", "Push target into archive.", chat())).unwrap();
    assert_eq!(f.marks("archived-target").0, Some(20_000));

    let again = MemoryFactInput {
        expires_at: Some(90_000),
        ..input("would-be-duplicate", "  Prefer   strict TypeScript checks. ", chat())
    };
    let restored = f.at(35_000).put(again).unwrap();
    assert_eq!((restored.id.as_str(), restored.archived_at), ("archived-target", None));
    assert_eq!((restored.updated_at, restored.expires_at), (35_000, Some(90_000)));
    assert_eq!(f.marks("archived-target"), (None, Some(35_000)));
    assert_eq!(f.marks("next-lru").0, Some(35_000));
    let copies = f.store.list(&scope()).unwrap().into_iter().filter(|fact| fact.text == restored.text).count();
    assert_eq!((copies, f.shown()), (1, MAX_SCOPE_FACTS));
}

/// rust-only: v0.75.0 "user_edit put restoring an archived automatic fact upgrades provenance so it stays protected"
#[test]
fn an_archived_fact_the_person_types_again_becomes_theirs() {
    let f = Fixture::new();
    f.store.put(input("auto-promoted", "Use strict linting everywhere.", chat())).unwrap();
    f.db().execute("UPDATE memory_facts SET archived_at = 500", []).unwrap();
    let restored =
        f.at(30_000).put(MemoryFactInput { id: None, ..input("", "Use strict linting everywhere.", typed()) }).unwrap();
    assert_eq!((restored.id.as_str(), restored.archived_at), ("auto-promoted", None));
    assert_eq!(restored.provenance, typed());

    // It is the oldest, and stays.
    seed(&f.db(), MAX_SCOPE_FACTS - 1, "newer", "chat_message", false, 40_000);
    f.at(60_000).put(input("push", "Push one fact out.", chat())).unwrap();
    assert_eq!((f.marks("auto-promoted").0, f.marks("newer-0").0), (None, Some(60_000)));
}

/// Coming back as an always-on fact needs a place among the twelve.
#[test]
fn an_archived_fact_cannot_come_back_past_the_always_on_maximum() {
    let f = Fixture::new();
    f.store.put(input("archived", "Archived note about ambercompass.", chat())).unwrap();
    f.db().execute("UPDATE memory_facts SET archived_at = 500", []).unwrap();
    seed(&f.db(), 12, "always", "chat_message", true, 1_000);

    let refused = f.store.put(always_on("again", "Archived note about ambercompass.")).unwrap_err();
    assert_eq!(refused.to_string(), "This memory scope already has the maximum always-on facts.");
    assert_eq!(f.marks("archived"), (Some(500), None));

    f.db().execute("UPDATE memory_facts SET always_on = 1 WHERE id = 'archived'", []).unwrap();
    assert_eq!(f.store.search(&scope(), "ambercompass", 8).unwrap()[0].fact.archived_at, Some(500));
    assert_eq!(f.store.always_on(&scope(), 12).unwrap().len(), 12);
    f.store.remove(&scope(), "always-0").unwrap();
    assert_eq!(f.store.search(&scope(), "ambercompass", 8).unwrap()[0].fact.archived_at, None);
}

/// rust-only: v0.75.0 "alwaysOn and search degrade gracefully when another connection holds a write lock"
#[test]
fn reads_go_on_while_another_program_holds_the_write_lock() {
    let root = tempfile::tempdir().unwrap();
    let store = MemoryStore::new(root.path(), Arc::new(TestClock(Mutex::new(5_000)))).with_busy_timeout_ms(0);
    store.put(always_on("always-fact", "Always-on rule for lock resilience.")).unwrap();
    store.put(input("archived-fact", "Archived note about ambercompass.", chat())).unwrap();
    let locker = Connection::open(store.file()).unwrap();
    locker.execute("UPDATE memory_facts SET archived_at = 1000 WHERE id = 'archived-fact'", []).unwrap();
    locker.execute_batch("BEGIN IMMEDIATE").unwrap();

    assert_eq!(ids(&store.always_on(&scope(), 6).unwrap()), ["always-fact"]);
    let found = store.search(&scope(), "ambercompass", 8).unwrap();
    assert_eq!((found.len(), found[0].fact.archived_at), (1, Some(1_000)));

    locker.execute_batch("ROLLBACK").unwrap();
    assert_eq!(store.search(&scope(), "ambercompass", 8).unwrap()[0].fact.archived_at, None);
}

/// A file Electron 0.75 filled and archived in is read, filled on and handed back.
#[test]
fn electrons_full_file_goes_on_here_and_back_in_electron() {
    let f = Fixture::new();
    let db = f.db();
    db.execute_batch("PRAGMA journal_mode = WAL;").unwrap();
    db.execute_batch(ELECTRON_SCHEMA).unwrap();
    seed(&db, 3, "archived", "chat_message", false, 1_000);
    db.execute("UPDATE memory_facts SET archived_at = 9000, last_used_at = 1500", []).unwrap();
    seed(&db, MAX_SCOPE_FACTS, "fact", "chat_message", false, 10_000);

    // Electron's archived facts do not count: only the one new fact needs a place.
    f.at(20_000).put(input("fact-2001", "The 2,001st fact.", chat())).unwrap();
    assert_eq!(f.shown(), MAX_SCOPE_FACTS);
    assert_eq!(f.marks("fact-0"), (Some(20_000), None));
    assert_eq!(f.marks("archived-0"), (Some(9_000), Some(1_500)));
    assert_eq!(f.at(30_000).search(&scope(), "uniquetokenarchived1", 8).unwrap()[0].fact.archived_at, None);
    assert_eq!(f.marks("fact-1"), (Some(30_000), None));
    f.store.close();

    // Electron opens it again: its schema applies, and it counts and finds what is here.
    db.execute_batch(ELECTRON_SCHEMA).unwrap();
    let count = |sql: &str| db.query_row(sql, [], |row| row.get::<_, i64>(0)).unwrap();
    assert_eq!(count("SELECT count(*) FROM memory_facts WHERE state = 'active' AND archived_at IS NULL"), 2_000);
    assert_eq!(count("SELECT count(*) FROM memory_facts WHERE archived_at IS NOT NULL"), 4);
    assert_eq!(count("SELECT count(*) FROM memory_facts_fts WHERE memory_facts_fts MATCH 'uniquetokenfact0'"), 1);
    db.execute("INSERT INTO memory_facts_fts(memory_facts_fts, rank) VALUES ('integrity-check', 1)", []).unwrap();
    // Electron 0.74 can open and write it too.
    db.execute_batch(V0_74_SCHEMA).unwrap();
    seed(&db, 1, "older-app", "chat_message", false, 50_000);
}

/// The read-only reader of `aiden serve` leaves out what a writer archived.
#[test]
fn the_reader_leaves_archived_facts_out_of_the_prompt() {
    let f = Fixture::new();
    f.store.put(always_on("shown", "Shown rule.")).unwrap();
    f.store.put(always_on("hidden", "Hidden rule.")).unwrap();
    f.db().execute("UPDATE memory_facts SET archived_at = 500 WHERE id = 'hidden'", []).unwrap();
    let reader = MemoryReader::new(f.root.path(), 100, f.clock.clone());
    assert_eq!(ids(&reader.always_on("workspace-a", 6).unwrap()), ["shown"]);
}

#[test]
fn an_import_and_a_scope_copy_keep_facts_archived() {
    let source = tempfile::tempdir().unwrap();
    let db = Connection::open(source.path().join(MEMORY_DATABASE_FILENAME)).unwrap();
    db.execute_batch(ELECTRON_SCHEMA).unwrap();
    seed(&db, 2, "old", "chat_message", false, 1_000);
    db.execute("UPDATE memory_facts SET archived_at = 9000, last_used_at = 1500 WHERE id = 'old-0'", []).unwrap();
    drop(db);

    let root = tempfile::tempdir().unwrap();
    let copy = MemoryScope::workspace("copy");
    let store = MemoryStore::new(root.path(), Arc::new(TestClock(Mutex::new(10_000))))
        .with_imports(vec![MemoryImportSource {
            file: source.path().join(MEMORY_DATABASE_FILENAME),
            scope_ids: Default::default(),
        }])
        .with_scope_aliases(vec![ScopeAlias { from: scope(), to: copy.clone() }]);
    for scope in [scope(), copy] {
        let facts = store.list(&scope).unwrap();
        let mut archived: Vec<_> = facts.iter().map(|fact| fact.archived_at).collect();
        archived.sort();
        assert_eq!(archived, [None, Some(9_000)], "{}", scope.id);
    }
    let db = Connection::open(store.file()).unwrap();
    let used: i64 =
        db.query_row("SELECT count(*) FROM memory_facts WHERE last_used_at = 1500", [], |row| row.get(0)).unwrap();
    assert_eq!(used, 2);
}
