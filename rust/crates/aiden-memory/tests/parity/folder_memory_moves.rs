//! port-of: main/services/folder-memory-moves.test.ts

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use aiden_memory::{FolderMemoryMove, FolderMemoryMoves, FolderMemoryMovesDeps, parse_folder_memory_moves};
use serde_json::json;

#[derive(Default)]
struct WorldState {
    file: Vec<FolderMemoryMove>,
    records: BTreeMap<String, String>,
    memory: BTreeMap<String, Vec<String>>,
    failing_moves: BTreeSet<String>,
    errors: Vec<String>,
}

struct WorldDeps {
    state: Arc<Mutex<WorldState>>,
}

impl FolderMemoryMovesDeps for WorldDeps {
    fn read(&self) -> Result<Vec<FolderMemoryMove>, String> {
        Ok(self.state.lock().unwrap().file.clone())
    }

    fn write(&self, moves: &[FolderMemoryMove]) -> Result<(), String> {
        self.state.lock().unwrap().file = moves.to_vec();
        Ok(())
    }

    fn move_scope(&self, from: &str, to: &str) -> Result<(), String> {
        let mut st = self.state.lock().unwrap();
        if st.failing_moves.contains(&format!("{from}->{to}")) {
            return Err("database is locked".into());
        }
        let moved = st.memory.remove(from).unwrap_or_default();
        st.memory.entry(to.to_owned()).or_default().extend(moved);
        Ok(())
    }

    fn current_scope(&self, workspace_id: &str) -> Result<Option<String>, String> {
        Ok(self.state.lock().unwrap().records.get(workspace_id).cloned())
    }

    fn log_error(&self, message: &str, _error: &str) {
        self.state.lock().unwrap().errors.push(message.to_owned());
    }
}

struct World {
    state: Arc<Mutex<WorldState>>,
}

impl World {
    fn new(initial_scopes: &[(&str, &str)]) -> Self {
        let mut records = BTreeMap::new();
        for &(k, v) in initial_scopes {
            records.insert(k.to_owned(), v.to_owned());
        }
        Self { state: Arc::new(Mutex::new(WorldState { records, ..Default::default() })) }
    }

    fn launch(&self) -> FolderMemoryMoves<WorldDeps> {
        FolderMemoryMoves::new(WorldDeps { state: Arc::clone(&self.state) })
    }

    fn set_record(&self, ws: &str, scope: &str) {
        self.state.lock().unwrap().records.insert(ws.to_owned(), scope.to_owned());
    }

    fn set_memory(&self, scope: &str, facts: &[&str]) {
        self.state.lock().unwrap().memory.insert(scope.to_owned(), facts.iter().map(|s| (*s).to_owned()).collect());
    }

    fn memory(&self, scope: &str) -> Option<Vec<String>> {
        self.state.lock().unwrap().memory.get(scope).cloned()
    }

    fn pending(&self) -> Vec<FolderMemoryMove> {
        self.state.lock().unwrap().file.clone()
    }

    fn fail_move(&self, key: &str) {
        self.state.lock().unwrap().failing_moves.insert(key.to_owned());
    }

    fn clear_failures(&self) {
        self.state.lock().unwrap().failing_moves.clear();
    }

    fn errors_len(&self) -> usize {
        self.state.lock().unwrap().errors.len()
    }
}

fn mv(ws: &str, from: &str, to: &str) -> FolderMemoryMove {
    FolderMemoryMove { workspace_id: ws.to_owned(), from: from.to_owned(), to: to.to_owned() }
}

/// ts: a saved folder change moves the workspace's memory and leaves nothing pending
#[test]
fn saved_folder_change_moves_memory_and_leaves_nothing_pending() {
    let w = World::new(&[("ws", "scope-old")]);
    w.set_memory("scope-old", &["ships on Fridays"]);
    let moves = w.launch();

    let intent = moves.begin(mv("ws", "scope-old", "scope-new")).unwrap();
    assert_eq!(w.pending().len(), 1, "the intent is on disk before the record is saved");
    w.set_record("ws", "scope-new");
    intent.finish(true);

    assert_eq!(w.memory("scope-new"), Some(vec!["ships on Fridays".to_owned()]));
    assert!(w.pending().is_empty());
}

/// ts: a change whose save failed forgets its intent and leaves memory where it was
#[test]
fn unsaved_change_forgets_intent_and_leaves_memory() {
    let w = World::new(&[("ws", "scope-old")]);
    w.set_memory("scope-old", &["ships on Fridays"]);
    let intent = w.launch().begin(mv("ws", "scope-old", "scope-new")).unwrap();

    intent.finish(false);

    assert_eq!(w.memory("scope-old"), Some(vec!["ships on Fridays".to_owned()]));
    assert!(w.pending().is_empty());
}

/// ts: a move that fails stays pending and lands on the next launch
#[test]
fn failed_move_stays_pending_and_lands_on_next_launch() {
    let w = World::new(&[("ws", "scope-old")]);
    w.set_memory("scope-old", &["ships on Fridays"]);
    w.fail_move("scope-old->scope-new");
    let intent = w.launch().begin(mv("ws", "scope-old", "scope-new")).unwrap();
    w.set_record("ws", "scope-new");

    intent.finish(true);
    assert_eq!(w.memory("scope-new"), None);
    assert_eq!(w.pending().len(), 1);
    assert_eq!(w.errors_len(), 1);

    w.clear_failures();
    w.launch().settle();
    assert_eq!(w.memory("scope-new"), Some(vec!["ships on Fridays".to_owned()]));
    assert!(w.pending().is_empty());
}

/// ts: after a crash, the next launch moves memory only if the record was saved
#[test]
fn after_crash_next_launch_moves_memory_only_if_saved() {
    // Crashed after the save, before the move.
    let saved = World::new(&[("ws", "scope-old")]);
    saved.set_memory("scope-old", &["fact"]);
    let _ = saved.launch().begin(mv("ws", "scope-old", "scope-new")).unwrap();
    saved.set_record("ws", "scope-new");
    saved.launch().settle();
    assert_eq!(saved.memory("scope-new"), Some(vec!["fact".to_owned()]));
    assert!(saved.pending().is_empty());

    // Crashed before the save: the workspace still uses its old folder.
    let unsaved = World::new(&[("ws", "scope-old")]);
    unsaved.set_memory("scope-old", &["fact"]);
    let _ = unsaved.launch().begin(mv("ws", "scope-old", "scope-new")).unwrap();
    unsaved.launch().settle();
    assert_eq!(unsaved.memory("scope-old"), Some(vec!["fact".to_owned()]));
    assert!(unsaved.pending().is_empty());

    // The workspace was removed since.
    let removed = World::new(&[]);
    removed.set_memory("scope-old", &["fact"]);
    let _ = removed.launch().begin(mv("ws", "scope-old", "scope-new")).unwrap();
    removed.launch().settle();
    assert!(removed.pending().is_empty());
}

/// ts: a settle while a change is saving leaves that change's intent alone
#[test]
fn settle_while_saving_leaves_in_flight_intent_alone() {
    let w = World::new(&[("ws", "scope-old")]);
    w.set_memory("scope-old", &["fact"]);
    let moves = w.launch();
    let intent = moves.begin(mv("ws", "scope-old", "scope-new")).unwrap();

    // Launch-time settle runs before the record is saved.
    moves.settle();
    assert_eq!(w.pending().len(), 1);

    w.set_record("ws", "scope-new");
    intent.finish(true);
    assert_eq!(w.memory("scope-new"), Some(vec!["fact".to_owned()]));
    assert!(w.pending().is_empty());
}

/// ts: chained folder changes land in order, and a stuck earlier move holds back the later one
#[test]
fn chained_folder_changes_land_in_order_and_stuck_earlier_holds_later() {
    let w = World::new(&[("ws", "scope-a")]);
    w.set_memory("scope-a", &["from a"]);
    w.fail_move("scope-a->scope-b");
    let moves = w.launch();
    let first = moves.begin(mv("ws", "scope-a", "scope-b")).unwrap();
    w.set_record("ws", "scope-b");
    first.finish(true);
    w.set_memory("scope-b", &["from b"]);
    let second = moves.begin(mv("ws", "scope-b", "scope-c")).unwrap();
    w.set_record("ws", "scope-c");
    second.finish(true);

    // Neither moved: b -> c waits for a -> b.
    assert_eq!(w.memory("scope-a"), Some(vec!["from a".to_owned()]));
    assert_eq!(w.memory("scope-c"), None);
    assert_eq!(w.pending().len(), 2);

    w.clear_failures();
    w.launch().settle();
    let mut got = w.memory("scope-c").unwrap();
    got.sort();
    assert_eq!(got, vec!["from a".to_owned(), "from b".to_owned()]);
    assert!(w.pending().is_empty());
}

/// ts: an intent that never landed is dropped even when a later change of the workspace succeeds
#[test]
fn unlanded_intent_is_dropped_when_later_change_succeeds() {
    let w = World::new(&[("ws", "scope-a")]);
    w.set_memory("scope-a", &["fact"]);
    // Crashed before saving a -> b: the record still points at a.
    let _ = w.launch().begin(mv("ws", "scope-a", "scope-b")).unwrap();

    // Next launch, before anything settled the stale intent, a -> c is saved.
    let moves = w.launch();
    let intent = moves.begin(mv("ws", "scope-a", "scope-c")).unwrap();
    w.set_record("ws", "scope-c");
    intent.finish(true);

    assert_eq!(w.memory("scope-c"), Some(vec!["fact".to_owned()]));
    assert_eq!(w.memory("scope-b"), None);
    assert!(w.pending().is_empty());
}

struct FailingWriteDeps;

impl FolderMemoryMovesDeps for FailingWriteDeps {
    fn read(&self) -> Result<Vec<FolderMemoryMove>, String> {
        Ok(Vec::new())
    }
    fn write(&self, _moves: &[FolderMemoryMove]) -> Result<(), String> {
        Err("disk full".into())
    }
    fn move_scope(&self, _from: &str, _to: &str) -> Result<(), String> {
        Ok(())
    }
    fn current_scope(&self, _workspace_id: &str) -> Result<Option<String>, String> {
        Ok(None)
    }
    fn log_error(&self, _message: &str, _error: &str) {}
}

/// ts: a folder change stops when its intent cannot be written
#[test]
fn folder_change_stops_when_intent_cannot_be_written() {
    let moves = FolderMemoryMoves::new(FailingWriteDeps);
    let err = moves.begin(mv("ws", "a", "b")).err().expect("begin must fail");
    assert!(err.contains("disk full"), "unexpected error: {err}");
}

/// ts: a malformed pending-moves file is read as nothing pending
#[test]
fn malformed_pending_moves_file_is_read_as_empty() {
    assert!(parse_folder_memory_moves(&json!(null)).is_empty());
    assert!(parse_folder_memory_moves(&json!({ "moves": "x" })).is_empty());
    assert_eq!(
        parse_folder_memory_moves(&json!({
            "moves": [
                { "workspaceId": "ws", "from": "a", "to": "b" },
                { "workspaceId": "ws", "from": "a", "to": "a" },
                { "workspaceId": "", "from": "a", "to": "b" },
                { "workspaceId": "ws", "from": 1, "to": "b" },
            ]
        })),
        vec![mv("ws", "a", "b")]
    );
}
