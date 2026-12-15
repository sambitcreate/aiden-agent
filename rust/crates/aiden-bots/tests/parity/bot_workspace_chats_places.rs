//! port-of: main/services/bot-workspace-chats/places.test.ts

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use aiden_bots::workspace_chats::places::{
    BOT_WORKSPACE_CHATS_MAX_PLACES, BotChatPlace, BotChatPlaceApproval, BotChatPlaceStorage, BotChatPlaceStore,
    BotChatPlacesDocument, BotChatPlacesView, BotChatPlacesViewAvailable, BotChatPlacesViewRow,
    FileBotChatPlaceStorage, ManagedWorktreeInfo, WorkspaceRef, bot_chat_place_approval, parse_bot_chat_places,
    parse_bot_chat_places_document, parse_bot_chat_places_view,
};
use serde_json::{Value, json};

fn sample_workspaces() -> (WorkspaceRef, WorkspaceRef, WorkspaceRef) {
    let repo = WorkspaceRef { id: "ws-repo".into(), folder_path: "/Users/me/repo".into(), managed_worktree: None };
    let worktree = WorkspaceRef {
        id: "ws-tree".into(),
        folder_path: "/Users/me/.aiden/worktrees/repo-fix".into(),
        managed_worktree: Some(ManagedWorktreeInfo {
            repository_path: "/Users/me/repo".into(),
            worktree_path: "/Users/me/.aiden/worktrees/repo-fix".into(),
            branch: "fix".into(),
            created_from_head: "abc123".into(),
        }),
    };
    let other = WorkspaceRef { id: "ws-other".into(), folder_path: "/Users/me/other".into(), managed_worktree: None };
    (repo, worktree, other)
}

/// ts: a Bot's list drops damaged and repeated rows, keeps the first, and is capped
#[test]
fn a_bots_list_drops_damaged_and_repeated_rows_keeps_the_first_and_is_capped() {
    assert_eq!(
        parse_bot_chat_places(&json!([
            { "workspaceId": "ws-repo", "approval": "always" },
            { "workspaceId": "ws-repo", "approval": "ask" },
            { "workspaceId": "bad id!", "approval": "ask" },
            { "workspaceId": "ws-other", "approval": "sometimes" },
            "ws-other",
            { "workspaceId": "ws-other", "approval": "ask" },
        ])),
        vec![
            BotChatPlace { workspace_id: "ws-repo".into(), approval: BotChatPlaceApproval::Always },
            BotChatPlace { workspace_id: "ws-other".into(), approval: BotChatPlaceApproval::Ask },
        ]
    );
    let many: Vec<Value> = (0..80).map(|i| json!({ "workspaceId": format!("ws-{i}"), "approval": "ask" })).collect();
    assert_eq!(parse_bot_chat_places(&Value::Array(many)).len(), 50);
    assert_eq!(BOT_WORKSPACE_CHATS_MAX_PLACES, 50);
    assert!(parse_bot_chat_places(&json!({ "workspaceId": "ws-repo", "approval": "ask" })).is_empty());
}

/// ts: a damaged file reads as empty, so a Bot may start chats nowhere
#[test]
fn a_damaged_file_reads_as_empty_so_a_bot_may_start_chats_nowhere() {
    let empty = BotChatPlacesDocument { version: 1, bots: BTreeMap::new() };
    for value in
        [json!(null), json!([]), json!("x"), json!({ "version": 2, "bots": {} }), json!({ "version": 1, "bots": [] })]
    {
        assert_eq!(parse_bot_chat_places_document(&value), empty);
    }
    let parsed = parse_bot_chat_places_document(&json!({
        "version": 1,
        "bots": {
            "cos": [{ "workspaceId": "ws-repo", "approval": "ask" }],
            "bad id!": [{ "workspaceId": "ws-repo", "approval": "ask" }],
            "empty": []
        }
    }));
    let mut expected = BTreeMap::new();
    expected.insert(
        "cos".to_owned(),
        vec![BotChatPlace { workspace_id: "ws-repo".into(), approval: BotChatPlaceApproval::Ask }],
    );
    assert_eq!(parsed, BotChatPlacesDocument { version: 1, bots: expected });
}

/// ts: allowing a repository allows its managed worktrees with the same approval, and nothing else
#[test]
fn allowing_a_repository_allows_its_managed_worktrees_with_the_same_approval_and_nothing_else() {
    let (repo, worktree, other) = sample_workspaces();
    let workspaces = vec![repo.clone(), worktree.clone(), other.clone()];
    let places = vec![BotChatPlace { workspace_id: "ws-repo".into(), approval: BotChatPlaceApproval::Always }];
    assert_eq!(bot_chat_place_approval(&places, &repo, &workspaces), Some(BotChatPlaceApproval::Always));
    assert_eq!(bot_chat_place_approval(&places, &worktree, &workspaces), Some(BotChatPlaceApproval::Always));
    assert_eq!(bot_chat_place_approval(&places, &other, &workspaces), None);

    let mut override_places = places.clone();
    override_places.push(BotChatPlace { workspace_id: "ws-tree".into(), approval: BotChatPlaceApproval::Ask });
    assert_eq!(bot_chat_place_approval(&override_places, &worktree, &workspaces), Some(BotChatPlaceApproval::Ask));

    assert_eq!(
        bot_chat_place_approval(
            &[BotChatPlace { workspace_id: "ws-other".into(), approval: BotChatPlaceApproval::Ask }],
            &worktree,
            &workspaces,
        ),
        None
    );
    assert_eq!(bot_chat_place_approval(&places, &worktree, std::slice::from_ref(&worktree)), None);
}

struct MemoryPlaceStorage {
    initial: Mutex<Value>,
    saves: Arc<Mutex<Vec<BotChatPlacesDocument>>>,
    fail_load: bool,
    fail_save: Arc<AtomicBool>,
}

impl BotChatPlaceStorage for MemoryPlaceStorage {
    fn load(&self) -> Result<Value, String> {
        if self.fail_load {
            return Err("disk".to_owned());
        }
        Ok(self.initial.lock().unwrap().clone())
    }
    fn save(&self, doc: &BotChatPlacesDocument) -> Result<(), String> {
        if self.fail_save.load(Ordering::SeqCst) {
            return Err("disk full".to_owned());
        }
        *self.initial.lock().unwrap() = serde_json::to_value(doc).unwrap();
        self.saves.lock().unwrap().push(doc.clone());
        Ok(())
    }
}

/// ts: the store replaces, reads and forgets one Bot's list without touching another's
#[test]
fn the_store_replaces_reads_and_forgets_one_bots_list_without_touching_anothers() {
    let saves = Arc::new(Mutex::new(Vec::new()));
    let store = BotChatPlaceStore::new(
        Box::new(MemoryPlaceStorage {
            initial: Mutex::new(
                json!({ "version": 1, "bots": { "ada": [{ "workspaceId": "ws-other", "approval": "ask" }] } }),
            ),
            saves: saves.clone(),
            fail_load: false,
            fail_save: Arc::new(AtomicBool::new(false)),
        }),
        None,
    );
    let set_res = store
        .set(
            "cos",
            &[
                BotChatPlace { workspace_id: "ws-repo".into(), approval: BotChatPlaceApproval::Always },
                BotChatPlace { workspace_id: "ws-repo".into(), approval: BotChatPlaceApproval::Ask },
            ],
        )
        .unwrap();
    assert_eq!(set_res, vec![BotChatPlace { workspace_id: "ws-repo".into(), approval: BotChatPlaceApproval::Always }]);
    assert_eq!(store.list("cos"), set_res);
    assert_eq!(
        store.list("ada"),
        vec![BotChatPlace { workspace_id: "ws-other".into(), approval: BotChatPlaceApproval::Ask }]
    );

    store.forget("cos").unwrap();
    assert!(store.list("cos").is_empty());
    let last_save = saves.lock().unwrap().last().unwrap().clone();
    assert_eq!(last_save.bots.len(), 1);
    assert!(last_save.bots.contains_key("ada"));

    assert!(store.set("bad id!", &[]).unwrap_err().contains("Invalid Bot"));
    let mut copy = store.list("ada");
    copy.pop();
    assert_eq!(store.list("ada").len(), 1);
}

/// ts: a store that can't read starts empty; a change that can't be saved rejects and changes nothing
#[test]
fn a_store_that_cant_read_starts_empty_a_change_that_cant_be_saved_rejects_and_changes_nothing() {
    let logged = Arc::new(Mutex::new(Vec::<String>::new()));
    let l1 = logged.clone();
    let store = BotChatPlaceStore::new(
        Box::new(MemoryPlaceStorage {
            initial: Mutex::new(Value::Null),
            saves: Arc::new(Mutex::new(Vec::new())),
            fail_load: true,
            fail_save: Arc::new(AtomicBool::new(true)),
        }),
        Some(Box::new(move |msg, _| l1.lock().unwrap().push(msg.to_owned()))),
    );
    assert!(store.list("cos").is_empty());
    assert!(
        store
            .set("cos", &[BotChatPlace { workspace_id: "ws-repo".into(), approval: BotChatPlaceApproval::Ask }])
            .unwrap_err()
            .contains("disk")
    );
    store.flush();
    assert!(store.list("cos").is_empty());
    assert_eq!(
        *logged.lock().unwrap(),
        [
            "Could not read the workspaces Bots may start chats in.",
            "Could not save the workspaces Bots may start chats in."
        ]
    );
}

/// ts: a removal that couldn't be saved is refused, so a restart can't bring the workspace back unannounced
#[test]
fn a_removal_that_couldnt_be_saved_is_refused_so_a_restart_cant_bring_the_workspace_back_unannounced() {
    let disk = Arc::new(Mutex::new(
        json!({ "version": 1, "bots": { "cos": [{ "workspaceId": "ws-repo", "approval": "always" }] } }),
    ));
    let fail_save = Arc::new(AtomicBool::new(true));

    struct SharedDiskStorage(Arc<Mutex<Value>>, Arc<AtomicBool>);
    impl BotChatPlaceStorage for SharedDiskStorage {
        fn load(&self) -> Result<Value, String> {
            Ok(self.0.lock().unwrap().clone())
        }
        fn save(&self, doc: &BotChatPlacesDocument) -> Result<(), String> {
            if self.1.load(Ordering::SeqCst) {
                return Err("disk full".to_owned());
            }
            *self.0.lock().unwrap() = serde_json::to_value(doc).unwrap();
            Ok(())
        }
    }

    let store = BotChatPlaceStore::new(Box::new(SharedDiskStorage(disk.clone(), fail_save.clone())), None);
    assert!(store.set("cos", &[]).unwrap_err().contains("disk full"));
    assert_eq!(
        store.list("cos"),
        vec![BotChatPlace { workspace_id: "ws-repo".into(), approval: BotChatPlaceApproval::Always }]
    );
    fail_save.store(false, Ordering::SeqCst);
    store.set("cos", &[]).unwrap();
    let restarted = BotChatPlaceStore::new(Box::new(SharedDiskStorage(disk, fail_save)), None);
    assert!(restarted.list("cos").is_empty());
}

/// ts: the Profile's view keeps only listed rows that carry an approval
#[test]
fn the_profiles_view_keeps_only_listed_rows_that_carry_an_approval() {
    assert_eq!(
        parse_bot_chat_places_view(&json!({
            "places": [
                { "workspaceId": "ws-repo", "name": "repo", "folderPath": "/r", "approval": "ask" },
                { "workspaceId": "ws-x", "name": "x", "folderPath": "/x" }
            ],
            "available": [
                { "workspaceId": "ws-other", "name": "other", "folderPath": "/o" },
                { "name": "broken" }
            ],
            "enabled": "yes"
        })),
        BotChatPlacesView {
            places: vec![BotChatPlacesViewRow {
                workspace_id: "ws-repo".into(),
                name: "repo".into(),
                folder_path: "/r".into(),
                approval: BotChatPlaceApproval::Ask,
            }],
            available: vec![BotChatPlacesViewAvailable {
                workspace_id: "ws-other".into(),
                name: "other".into(),
                folder_path: "/o".into(),
            }],
            enabled: false,
        }
    );
}

/// Rust-only: the real file is private, survives a restart, and reads as empty when damaged.
#[test]
fn the_profile_file_is_private_and_a_damaged_one_allows_nothing() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let open = || BotChatPlaceStore::new(Box::new(FileBotChatPlaceStorage::new(dir.path().to_path_buf())), None);
    let places = [BotChatPlace { workspace_id: "ws-repo".into(), approval: BotChatPlaceApproval::Always }];
    open().set("cos", &places).unwrap();
    let file = dir.path().join("bot-chat-places.json");
    assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
    assert_eq!(open().list("cos"), places);
    std::fs::write(&file, "{ not json").unwrap();
    assert!(open().list("cos").is_empty());
}
