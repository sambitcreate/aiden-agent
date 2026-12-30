//! port-of: main/services/checkpoint-restore-safety.test.ts

use std::path::{Path, PathBuf};

use aiden_chats::checkpoint_restore_safety::{
    OtherChat, RestoreSafetyInput, RollbackRefusal, RollbackSafetySource, RunningHelper, check_turn_rollback_safety,
    evaluate_checkpoint_restore_safety,
};
use aiden_chats::{AppendMeta, NewChat};
use aiden_json::{Object, Value, json};
use pretty_assertions::assert_eq;

use crate::support::{Scratch, store};

const TARGET: &str = "/worktrees/aiden-wt-1";

fn isolated() -> RestoreSafetyInput {
    RestoreSafetyInput {
        target_chat_id: "chat-1".to_owned(),
        is_managed_worktree: true,
        target_resolved_path: Some(TARGET.into()),
        ..RestoreSafetyInput::default()
    }
}

fn other(id: &str, path: &str) -> OtherChat {
    OtherChat { id: id.to_owned(), resolved_path: Some(path.into()), ..OtherChat::default() }
}

fn refusal(input: &RestoreSafetyInput) -> Option<RollbackRefusal> {
    evaluate_checkpoint_restore_safety(input).err()
}

/// ts: allows rollback in an isolated managed worktree with no active generation or conflicting sessions
#[test]
fn an_isolated_worktree_may_be_rolled_back() {
    let elsewhere = "/worktrees/aiden-wt-2";
    let input = RestoreSafetyInput {
        other_chats: vec![OtherChat { is_active: true, has_edits: true, ..other("chat-other-wt", elsewhere) }],
        helpers: vec![RunningHelper { resolved_path: Some(elsewhere.into()) }],
        ..isolated()
    };
    assert_eq!(refusal(&input), None);
}

/// ts: blocks rollback when target chat has an active generation
#[test]
fn a_busy_chat_refuses() {
    let input = RestoreSafetyInput { target_chat_busy: true, ..isolated() };
    assert_eq!(refusal(&input), Some(RollbackRefusal::ActiveGeneration));
}

/// ts: blocks rollback when target workspace is not a managed worktree
#[test]
fn a_shared_checkout_refuses() {
    let input = RestoreSafetyInput {
        is_managed_worktree: false,
        target_resolved_path: Some("/repos/shared-checkout".into()),
        ..isolated()
    };
    assert_eq!(refusal(&input), Some(RollbackRefusal::NotManagedWorktree));
}

/// ts: fails closed when target checkout path cannot be verified
#[test]
fn an_unknown_folder_refuses() {
    for unknown in [None, Some(PathBuf::from("worktrees/relative"))] {
        let input = RestoreSafetyInput { target_resolved_path: unknown, ..isolated() };
        assert_eq!(refusal(&input), Some(RollbackRefusal::UnverifiablePath));
    }
}

/// ts: blocks rollback when another active chat shares the same worktree path
#[test]
fn another_chat_in_the_worktree_refuses() {
    // The same folder, one inside it, one around it, and one nobody can tell.
    for path in [Some(TARGET), Some("/worktrees/aiden-wt-1/packages/app"), Some("/worktrees"), None] {
        let chat = OtherChat { resolved_path: path.map(PathBuf::from), is_active: true, ..other("chat-2", TARGET) };
        let input = RestoreSafetyInput { other_chats: vec![chat], ..isolated() };
        assert_eq!(refusal(&input), Some(RollbackRefusal::SharedActiveChat), "{path:?}");
    }
    let itself = OtherChat { is_active: true, ..other("chat-1", TARGET) };
    assert_eq!(refusal(&RestoreSafetyInput { other_chats: vec![itself], ..isolated() }), None);
    if cfg!(target_os = "macos") {
        let folded = OtherChat { is_active: true, ..other("chat-2", "/Worktrees/AIDEN-wt-1") };
        let input = RestoreSafetyInput { other_chats: vec![folded], ..isolated() };
        assert_eq!(refusal(&input), Some(RollbackRefusal::SharedActiveChat));
    }
}

/// ts: blocks rollback when a child chat with edits shares the same worktree path
#[test]
fn a_child_chat_with_edits_refuses() {
    let child =
        |has_edits| OtherChat { is_child: true, has_edits, ..other("child-1", "/worktrees/aiden-wt-1/packages/app") };
    let with = |chat| RestoreSafetyInput { other_chats: vec![chat], ..isolated() };
    assert_eq!(refusal(&with(child(true))), Some(RollbackRefusal::ChildChatWithEdits));
    assert_eq!(refusal(&with(child(false))), None);
}

/// ts: blocks rollback when a running subagent shares the same worktree path
#[test]
fn a_running_helper_refuses() {
    for path in [Some(TARGET), None] {
        let helpers = vec![RunningHelper { resolved_path: path.map(PathBuf::from) }];
        let input = RestoreSafetyInput { helpers, ..isolated() };
        assert_eq!(refusal(&input), Some(RollbackRefusal::RunningSubagent), "{path:?}");
    }
}

/// main's order: the first reason that holds is the one the person reads.
#[test]
fn the_reasons_are_given_in_mains_order() {
    let mut input = RestoreSafetyInput {
        target_chat_busy: true,
        is_managed_worktree: false,
        target_resolved_path: None,
        helpers: vec![RunningHelper { resolved_path: Some(TARGET.into()) }],
        other_chats: vec![OtherChat { is_active: true, is_child: true, has_edits: true, ..other("chat-2", TARGET) }],
        ..isolated()
    };
    assert_eq!(refusal(&input), Some(RollbackRefusal::ActiveGeneration));
    input.target_chat_busy = false;
    assert_eq!(refusal(&input), Some(RollbackRefusal::NotManagedWorktree));
    input.is_managed_worktree = true;
    assert_eq!(refusal(&input), Some(RollbackRefusal::UnverifiablePath));
    input.target_resolved_path = Some(TARGET.into());
    assert_eq!(refusal(&input), Some(RollbackRefusal::RunningSubagent));
    input.helpers.clear();
    assert_eq!(refusal(&input), Some(RollbackRefusal::ChildChatWithEdits));
    input.other_chats[0].has_edits = false;
    assert_eq!(refusal(&input), Some(RollbackRefusal::SharedActiveChat));
}

/// The app's chats, workspaces and helpers.
struct Everyone {
    workspaces: Vec<Value>,
    chats: Vec<Value>,
    busy: Vec<&'static str>,
    helpers: Result<Vec<&'static str>, String>,
}

impl RollbackSafetySource for Everyone {
    fn is_chat_busy(&self, chat_id: &str) -> bool {
        self.busy.contains(&chat_id)
    }
    fn workspaces(&self) -> Result<Vec<Object>, String> {
        Ok(self.workspaces.iter().filter_map(Value::as_object).cloned().collect())
    }
    fn chats(&self) -> Result<Vec<Object>, String> {
        Ok(self.chats.iter().filter_map(Value::as_object).cloned().collect())
    }
    fn chat(&self, chat_id: &str) -> Result<Option<Object>, String> {
        if chat_id == "unreadable" {
            return Err("The chat could not be read.".to_owned());
        }
        Ok(self.chats()?.into_iter().find(|chat| chat.get("id").and_then(Value::as_str) == Some(chat_id)))
    }
    fn running_helper_workspaces(&self) -> Result<Vec<String>, String> {
        self.helpers.clone().map(|ids| ids.into_iter().map(str::to_owned).collect())
    }
}

fn folder(root: &Scratch, name: &str) -> String {
    let path = root.join(name);
    std::fs::create_dir_all(&path).unwrap();
    path.to_string_lossy().into_owned()
}

fn worktree(path: &str) -> Value {
    json!({ "id": "wt", "folderPath": path, "managedWorktree": { "worktreePath": path } })
}

fn everyone(workspaces: Vec<Value>, chats: Vec<Value>) -> Everyone {
    Everyone { workspaces, chats, busy: Vec::new(), helpers: Ok(Vec::new()) }
}

fn check(source: &Everyone) -> Option<RollbackRefusal> {
    let workspace = source.workspaces[0].as_object().unwrap();
    check_turn_rollback_safety(source, "target", workspace).err()
}

#[test]
fn the_apps_chats_workspaces_and_helpers_are_all_asked() {
    let root = Scratch::new("aiden-rollback-safety-");
    let (own, away) = (folder(&root, "wt"), folder(&root, "other"));
    let link = root.join("link");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&own, &link).unwrap();
    let with = |chat: Value| {
        let workspaces = vec![
            worktree(&own),
            json!({ "id": "away", "folderPath": away }),
            json!({ "id": "linked", "folderPath": link.to_string_lossy() }),
            json!({ "id": "gone", "folderPath": root.join("never-made").to_string_lossy() }),
            json!({ "id": "gone-inside", "folderPath": Path::new(&own).join("sub").to_string_lossy() }),
            json!({ "id": "relative", "folderPath": "somewhere" }),
            json!({ "id": "folderless" }),
        ];
        everyone(workspaces, vec![json!({ "id": "target", "workspaceId": "wt" }), chat])
    };
    let changed = json!([{ "role": "assistant", "turnCheckpoint": { "hasChanges": true } }]);

    let shared = Some(RollbackRefusal::SharedActiveChat);
    let child = Some(RollbackRefusal::ChildChatWithEdits);
    let unverifiable = Some(RollbackRefusal::UnverifiableUsers);
    for (expected, why, chat) in [
        (None, "elsewhere", json!({ "id": "c", "workspaceId": "away" })),
        (shared, "same worktree", json!({ "id": "c", "workspaceId": "wt" })),
        (shared, "through a link", json!({ "id": "c", "workspaceId": "linked" })),
        (shared, "a folder in the worktree that is gone", json!({ "id": "c", "workspaceId": "gone-inside" })),
        (shared, "a folder nobody can place", json!({ "id": "c", "workspaceId": "relative" })),
        (None, "a folder that is gone", json!({ "id": "c", "workspaceId": "gone" })),
        (None, "no folder at all", json!({ "id": "c", "workspaceId": "folderless" })),
        (None, "a workspace that was removed", json!({ "id": "c", "workspaceId": "removed" })),
        (None, "idle and temporary", json!({ "id": "c", "workspaceId": "wt", "ephemeral": true })),
        (None, "idle and a feature's own", json!({ "id": "c", "workspaceId": "wt", "owner": { "kind": "design" } })),
        (
            shared,
            "started, nothing changed yet",
            json!({ "id": "c", "workspaceId": "wt", "startedBy": {}, "messages": [] }),
        ),
        (
            child,
            "started, with edits",
            json!({ "id": "c", "workspaceId": "wt", "ephemeral": true, "startedBy": {}, "messages": changed }),
        ),
        (
            unverifiable,
            "started, unreadable",
            json!({ "id": "unreadable", "workspaceId": "wt", "startedBy": {}, "messages": [] }),
        ),
    ] {
        assert_eq!(check(&with(chat)), expected, "{why}");
    }
    // A chat that generates counts wherever it cannot be placed, and also when a feature owns it.
    for chat in [
        json!({ "id": "c", "workspaceId": "removed" }),
        json!({ "id": "c", "workspaceId": "folderless" }),
        json!({ "id": "c", "workspaceId": "wt", "owner": { "kind": "design" } }),
        json!({ "id": "c", "workspaceId": "wt", "ephemeral": true }),
    ] {
        let source = Everyone { busy: vec!["c"], ..with(chat) };
        assert_eq!(check(&source), shared);
    }
    let idle = || with(json!({ "id": "c", "workspaceId": "away" }));
    assert_eq!(
        check(&Everyone { busy: vec!["target"], ..idle() }),
        Some(RollbackRefusal::ActiveGeneration),
        "the chat itself"
    );
    assert_eq!(check(&Everyone { helpers: Ok(vec!["away"]), ..idle() }), None);
    for id in ["wt", "linked", "removed"] {
        assert_eq!(
            check(&Everyone { helpers: Ok(vec![id]), ..idle() }),
            Some(RollbackRefusal::RunningSubagent),
            "{id}"
        );
    }
    assert_eq!(check(&Everyone { helpers: Err("closed".to_owned()), ..idle() }), unverifiable);
}

#[test]
fn only_the_worktree_of_the_workspace_itself_counts() {
    let root = Scratch::new("aiden-rollback-worktree-");
    let (own, away) = (folder(&root, "wt"), folder(&root, "other"));
    let below = folder(&root, "wt/packages");
    let ask = |workspace: Value| check(&everyone(vec![workspace], Vec::new()));
    assert_eq!(ask(worktree(&own)), None);
    assert_eq!(
        ask(json!({ "id": "wt", "folderPath": below, "managedWorktree": { "worktreePath": own } })),
        None,
        "a folder in the worktree"
    );
    assert_eq!(ask(json!({ "id": "wt", "folderPath": own })), Some(RollbackRefusal::NotManagedWorktree));
    let unverifiable = Some(RollbackRefusal::UnverifiablePath);
    // The files would be written in another folder than the worktree that was checked.
    assert_eq!(
        ask(json!({ "id": "wt", "folderPath": away, "managedWorktree": { "worktreePath": own } })),
        unverifiable
    );
    let gone = root.join("gone").to_string_lossy().into_owned();
    assert_eq!(ask(worktree(&gone)), unverifiable);
}

/// The exact words of main (`checkpoint-restore-safety.ts`, `git-turn-checkpoints.ts`).
#[test]
fn every_refusal_says_what_main_says() {
    let blocked = "Rollback is blocked because";
    let instead = "View the turn diff or copy a reverse patch instead.";
    for (refusal, text) in [
        (
            RollbackRefusal::ActiveGeneration,
            "Cannot roll back while this chat is actively generating. Stop or wait for the current turn to finish first."
                .to_owned(),
        ),
        (
            RollbackRefusal::NotManagedWorktree,
            format!(
                "Rollback is only allowed in an isolated managed worktree so shared repository checkouts are never overwritten. {instead}"
            ),
        ),
        (
            RollbackRefusal::UnverifiablePath,
            "Aiden could not verify workspace path isolation for this checkout. Rollback was blocked to protect your files; view the turn diff or copy a reverse patch instead."
                .to_owned(),
        ),
        (
            RollbackRefusal::RunningSubagent,
            format!(
                "{blocked} a running subagent shares this worktree. Wait for the subagent to finish, or view the turn diff / copy a reverse patch instead."
            ),
        ),
        (
            RollbackRefusal::ChildChatWithEdits,
            format!("{blocked} a child chat with recorded edits shares this worktree. {instead}"),
        ),
        (
            RollbackRefusal::SharedActiveChat,
            format!("{blocked} another active chat shares this worktree checkout. {instead}"),
        ),
        (
            RollbackRefusal::UnverifiableUsers,
            "Aiden could not verify whether other chats or subagents share this worktree. Rollback was blocked to protect your files."
                .to_owned(),
        ),
        (
            RollbackRefusal::ChatMoved,
            format!("{blocked} this chat is no longer bound to the selected workspace. {instead}"),
        ),
        (
            RollbackRefusal::WorktreeDiverged,
            format!("{blocked} files or HEAD changed after this turn finished. {instead}"),
        ),
    ] {
        assert_eq!(refusal.message(), text);
    }
}

/// `markTurnCheckpointRolledBack`: the reply says so, also after a restart, and nothing else moves.
#[test]
fn a_rolled_back_turn_is_marked_on_its_reply() {
    let dir = Scratch::new("aiden-chat-rolled-back-");
    let chats = store(dir.path());
    let chat = chats.create(NewChat { workspace_id: Some("wt".into()), ..NewChat::default() }).unwrap();
    let id = chat.get("id").and_then(Value::as_str).unwrap().to_owned();
    let checkpoint = |turn: &str| {
        json!({
            "version": 1, "turnId": turn,
            "preRef": format!("refs/aiden/checkpoints/c/{turn}/pre"),
            "postRef": format!("refs/aiden/checkpoints/c/{turn}/post"),
            "preCommit": "a".repeat(40), "postCommit": "b".repeat(40),
            "fileCount": 1, "additions": 2, "deletions": 0, "hasChanges": true, "capturedAt": 5
        })
    };
    for turn in ["one", "two"] {
        let reply = json!({
            "role": "assistant", "content": format!("Did {turn}"), "turnCheckpoint": checkpoint(turn)
        });
        chats.append_message(&id, &reply, AppendMeta::default()).unwrap();
    }
    assert!(chats.mark_turn_checkpoint_rolled_back(&id, "two", 1234).unwrap());
    assert!(!chats.mark_turn_checkpoint_rolled_back(&id, "three", 1234).unwrap());
    assert!(!chats.mark_turn_checkpoint_rolled_back("no-such-chat", "two", 1234).unwrap());

    let read = store(dir.path()).get(&id).unwrap().unwrap();
    let kept: Vec<Value> =
        aiden_shared::turn_checkpoints::recorded_checkpoints(&read).map(|kept| Value::Object(kept.clone())).collect();
    let mut second = checkpoint("two");
    second.as_object_mut().unwrap().insert("rolledBackAt", 1234.into());
    assert_eq!(kept, [checkpoint("one"), second]);
}
