//! port-of: main/services/workspace-record-removal.test.ts

use aiden_json::{Object, json};
use aiden_remote_host::workspace_service::assert_workspace_record_removal_allowed;

fn managed_workspace() -> Object {
    json!({
        "id": "workspace-managed",
        "name": "Managed",
        "folderPath": "/tmp/aiden-managed",
        "permission": "full",
        "managedWorktree": {
            "repositoryPath": "/tmp/repository",
            "worktreePath": "/tmp/aiden-managed",
            "branch": "codex/managed",
            "worktreeGitDir": "/tmp/repository/.git/worktrees/managed",
            "ownershipToken": "00000000-0000-4000-8000-000000000000",
            "worktreeDevice": 1,
            "worktreeInode": 2,
            "createdFromHead": "a".repeat(40),
        },
        "createdAt": 1,
        "updatedAt": 1,
    })
    .as_object()
    .cloned()
    .unwrap()
}

/// ts: generic workspace removal cannot orphan managed-worktree recovery metadata
#[test]
fn generic_workspace_removal_cannot_orphan_managed_worktree_recovery_metadata() {
    let error = assert_workspace_record_removal_allowed(Some(&managed_workspace())).unwrap_err();
    assert!(error.contains("must be deleted with Delete worktree"), "{error}");
}

/// ts: ordinary and already-absent workspace records remain removable
#[test]
fn ordinary_and_already_absent_workspace_records_remain_removable() {
    let mut workspace = managed_workspace();
    workspace.insert("id", "workspace-folder".into());
    workspace.remove("managedWorktree");
    assert_eq!(assert_workspace_record_removal_allowed(Some(&workspace)), Ok(()));
    assert_eq!(assert_workspace_record_removal_allowed(None), Ok(()));
}
