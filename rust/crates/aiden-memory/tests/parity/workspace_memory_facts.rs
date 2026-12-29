//! port-of: main/services/workspace-memory-facts.test.ts

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use aiden_core::Clock;
use aiden_json::json;
use aiden_memory::{
    MemoryFactInput, MemoryProvenance, MemoryScope, MemoryStore, MemoryWorkspaceRecord, WorkspaceMemoryFactView,
    WorkspaceMemoryFacts, persisted_chat_workspace_id, shared_workspace_scope_id,
};
use pretty_assertions::assert_eq;

struct MutableClock(Mutex<i64>);

impl MutableClock {
    fn new(now: i64) -> Self {
        Self(Mutex::new(now))
    }

    fn advance(&self, ms: i64) {
        *self.0.lock().unwrap() += ms;
    }
}

impl Clock for MutableClock {
    fn now_ms(&self) -> i64 {
        *self.0.lock().unwrap()
    }

    fn monotonic(&self) -> std::time::Duration {
        std::time::Duration::from_millis(self.now_ms().max(0) as u64)
    }
}

struct Fixture {
    _root: tempfile::TempDir,
    store: Arc<MemoryStore>,
    facts: WorkspaceMemoryFacts,
    clock: Arc<MutableClock>,
    project_scope: MemoryScope,
    scratch_scope: MemoryScope,
}

impl Fixture {
    fn advance(&self, ms: i64) {
        self.clock.advance(ms);
    }
}

fn fixture() -> Fixture {
    let root = tempfile::tempdir().expect("temp dir");
    let clock = Arc::new(MutableClock::new(1_000));
    let store = Arc::new(MemoryStore::new(root.path(), clock.clone()));
    let workspaces = vec![
        MemoryWorkspaceRecord {
            id: "project".to_owned(),
            folder_path: Some(PathBuf::from("/Users/me/project")),
            no_workspace: false,
        },
        MemoryWorkspaceRecord { id: "scratch".to_owned(), folder_path: None, no_workspace: false },
        MemoryWorkspaceRecord {
            id: "default".to_owned(),
            folder_path: Some(PathBuf::from("/data/chat-folders/home")),
            no_workspace: true,
        },
        MemoryWorkspaceRecord {
            id: "chat-b".to_owned(),
            folder_path: Some(PathBuf::from("/data/chat-folders/chat-b")),
            no_workspace: true,
        },
    ];
    let clock_for_now = clock.clone();
    let facts = WorkspaceMemoryFacts::new(workspaces, store.clone(), move || clock_for_now.now_ms());
    Fixture {
        _root: root,
        store,
        facts,
        clock,
        project_scope: MemoryScope::workspace(shared_workspace_scope_id(std::path::Path::new("/Users/me/project"))),
        scratch_scope: MemoryScope::workspace(persisted_chat_workspace_id(Some("scratch"))),
    }
}

fn put(
    store: &MemoryStore,
    id: &str,
    scope: &MemoryScope,
    text: &str,
    provenance: MemoryProvenance,
    expires_at: Option<i64>,
    always_on: bool,
) {
    store
        .put(MemoryFactInput {
            id: Some(id.to_owned()),
            scope: scope.clone(),
            text: text.to_owned(),
            provenance,
            confidence: None,
            expires_at,
            supersedes_id: None,
            always_on,
        })
        .expect("put");
}

fn user_edit() -> MemoryProvenance {
    MemoryProvenance::UserEdit { source_id: "settings".to_owned() }
}

/// ts: lists the facts a chat in that workspace can recall, newest first, with who saved them
#[test]
fn lists_the_facts_a_chat_in_that_workspace_can_recall_newest_first_with_who_saved_them() {
    let f = fixture();
    put(&f.store, "older", &f.project_scope, "The release branch is called stable.", user_edit(), None, true);
    f.advance(10);
    put(
        &f.store,
        "newer",
        &f.project_scope,
        "Use pnpm in this repository.",
        MemoryProvenance::ModelProposal {
            chat_id: "chat-1".to_owned(),
            turn_id: "turn-1".to_owned(),
            anchor_message_id: "m-1".to_owned(),
        },
        Some(5_000),
        false,
    );
    put(&f.store, "elsewhere", &f.scratch_scope, "Scratch notes stay in scratch.", user_edit(), None, false);

    assert_eq!(
        f.facts.list(&json!("project")).unwrap(),
        vec![
            WorkspaceMemoryFactView {
                id: "newer".to_owned(),
                text: "Use pnpm in this repository.".to_owned(),
                always_on: false,
                saved_by: "aiden".to_owned(),
                updated_at: 1_010,
                expires_at: Some(5_000),
            },
            WorkspaceMemoryFactView {
                id: "older".to_owned(),
                text: "The release branch is called stable.".to_owned(),
                always_on: true,
                saved_by: "you".to_owned(),
                updated_at: 1_000,
                expires_at: None,
            },
        ]
    );
    let texts: Vec<String> = f.facts.list(&json!("scratch")).unwrap().into_iter().map(|fact| fact.text).collect();
    assert_eq!(texts, vec!["Scratch notes stay in scratch.".to_owned()]);
}

/// ts: replaced and expired facts are not listed
#[test]
fn replaced_and_expired_facts_are_not_listed() {
    let f = fixture();
    put(&f.store, "first", &f.project_scope, "Deploys happen on Fridays.", user_edit(), None, false);
    f.store
        .put(MemoryFactInput {
            id: Some("second".to_owned()),
            scope: f.project_scope.clone(),
            text: "Deploys happen on Tuesdays.".to_owned(),
            provenance: user_edit(),
            confidence: None,
            expires_at: None,
            supersedes_id: Some("first".to_owned()),
            always_on: false,
        })
        .unwrap();
    put(
        &f.store,
        "short-lived",
        &f.project_scope,
        "The staging server is down today.",
        user_edit(),
        Some(2_000),
        false,
    );
    let mut ids: Vec<String> = f.facts.list(&json!("project")).unwrap().into_iter().map(|fact| fact.id).collect();
    ids.sort();
    assert_eq!(ids, vec!["second".to_owned(), "short-lived".to_owned()]);
    f.advance(1_000);
    let ids: Vec<String> = f.facts.list(&json!("project")).unwrap().into_iter().map(|fact| fact.id).collect();
    assert_eq!(ids, vec!["second".to_owned()]);
}

/// ts: deleting a fact removes it for good and stays inside the chosen workspace
#[test]
fn deleting_a_fact_removes_it_for_good_and_stays_inside_the_chosen_workspace() {
    let f = fixture();
    put(&f.store, "keep", &f.scratch_scope, "Scratch fact.", user_edit(), None, false);
    put(&f.store, "forget", &f.project_scope, "Forget me.", user_edit(), None, false);
    assert!(!f.facts.remove(&json!("project"), &json!("keep")).unwrap());
    assert!(f.facts.remove(&json!("project"), &json!("forget")).unwrap());
    assert_eq!(f.facts.list(&json!("project")).unwrap(), Vec::new());
    assert!(!f.facts.remove(&json!("project"), &json!("forget")).unwrap());
    let ids: Vec<String> = f.facts.list(&json!("scratch")).unwrap().into_iter().map(|fact| fact.id).collect();
    assert_eq!(ids, vec!["keep".to_owned()]);
    assert_eq!(f.store.search(&f.project_scope, "forget", 8).unwrap().len(), 0);
}

/// ts: unknown workspaces and malformed ids are refused
#[test]
fn unknown_workspaces_and_malformed_ids_are_refused() {
    let f = fixture();
    assert!(f.facts.list(&json!("missing")).unwrap_err().contains("no longer exists"));
    assert!(f.facts.list(&json!("../project")).unwrap_err().contains("Invalid workspace"));
    assert!(f.facts.list(&json!(42)).unwrap_err().contains("Invalid workspace"));
    assert!(f.facts.remove(&json!("project"), &json!("a b")).unwrap_err().contains("Invalid memory"));
}

/// ts: every No workspace chat recalls the facts the folderless default workspace saved
#[test]
fn every_no_workspace_chat_recalls_the_facts_the_folderless_default_workspace_saved() {
    let f = fixture();
    put(
        &f.store,
        "before-folders",
        &MemoryScope::workspace("default"),
        "Prefers metric units.",
        user_edit(),
        None,
        true,
    );
    for workspace_id in ["default", "chat-b"] {
        let texts: Vec<String> =
            f.facts.list(&json!(workspace_id)).unwrap().into_iter().map(|fact| fact.text).collect();
        assert_eq!(texts, vec!["Prefers metric units.".to_owned()]);
    }
    assert_eq!(f.facts.list(&json!("project")).unwrap(), Vec::new());
}

/// rust-only: v0.75.0 "archived facts are excluded from workspace memory list until restored"
#[test]
fn archived_facts_are_excluded_from_workspace_memory_list_until_restored() {
    let f = fixture();
    for (id, text) in
        [("active-fact", "Keep builds reproducible."), ("archived-fact", "Archived note about velvetlantern.")]
    {
        put(
            &f.store,
            id,
            &f.project_scope,
            text,
            MemoryProvenance::ChatMessage { chat_id: "chat-1".into(), message_id: "m-1".into() },
            None,
            false,
        );
    }
    let db = rusqlite::Connection::open(f.store.file()).unwrap();
    db.execute("UPDATE memory_facts SET archived_at = 900 WHERE id = 'archived-fact'", []).unwrap();
    drop(db);
    let listed = || {
        let mut ids: Vec<String> = f.facts.list(&json!("project")).unwrap().into_iter().map(|fact| fact.id).collect();
        ids.sort();
        ids
    };
    assert_eq!(listed(), ["active-fact"]);

    f.store.search(&f.project_scope, "velvetlantern", 8).unwrap();
    assert_eq!(listed(), ["active-fact", "archived-fact"]);
}
