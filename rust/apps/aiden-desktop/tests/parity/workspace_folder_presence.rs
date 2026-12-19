//! port-of: main/services/workspace-folder-presence.test.ts

use std::path::{Path, PathBuf};

use aiden_core::{EnvSnapshot, Platform};
use aiden_desktop::App;
use aiden_desktop::launch::{bootstrap, launch_env, test_profile};
use aiden_desktop::workspace_folder::{
    MissingWorktreeGit, MissingWorktreeOptions, WorkspaceFolderPresence, display_folder, missing_folder_refusal,
    missing_worktree_options, read_is_dir, workspace_folder_missing, workspace_folder_missing_with,
    workspace_folder_presence,
};
use aiden_desktop::workspaces::{create_no_workspace, restore_no_workspace_folder};
use aiden_json::{Value, json};
use aiden_remote_server::chats::{WorkspaceFolderRefusalHost, workspace_folder_remote_refusal};

fn presence(folder: &Path) -> WorkspaceFolderPresence {
    workspace_folder_presence(read_is_dir(&folder.to_string_lossy()))
}

fn record(name: &str, folder: &Path, permission: &str) -> Value {
    json!({ "name": name, "folderPath": folder.to_string_lossy(), "permission": permission })
}

fn denied(_: &str) -> std::io::Result<bool> {
    Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied))
}

/// ts: a folder that is on disk is present, and a moved one is missing
#[test]
fn a_folder_that_is_on_disk_is_present_and_a_moved_one_is_missing() {
    let root = tempfile::tempdir().unwrap();
    let folder = root.path().join("project");
    std::fs::create_dir(&folder).unwrap();
    assert_eq!(presence(&folder), WorkspaceFolderPresence::Present);
    std::fs::rename(&folder, root.path().join("project-moved")).unwrap();
    assert_eq!(presence(&folder), WorkspaceFolderPresence::Missing);
}

/// ts: a file where the folder used to be counts as missing
#[test]
fn a_file_where_the_folder_used_to_be_counts_as_missing() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("now-a-file");
    std::fs::write(&file, "not a folder").unwrap();
    assert_eq!(presence(&file), WorkspaceFolderPresence::Missing);
    assert_eq!(presence(&file.join("child")), WorkspaceFolderPresence::Missing);
}

/// ts: a check that cannot answer is not reported as missing
#[test]
fn a_check_that_cannot_answer_is_not_reported_as_missing() {
    assert_eq!(workspace_folder_presence(denied("/anywhere")), WorkspaceFolderPresence::Unknown);
    assert!(!workspace_folder_missing_with(&record("Locked", Path::new("/anywhere"), "ask"), denied));
}

/// ts: starting in a missing folder is refused with the workspace and folder named
#[test]
fn starting_in_a_missing_folder_is_refused_with_the_workspace_and_folder_named() {
    let root = tempfile::tempdir().unwrap();
    let gone = root.path().join("deleted-project");
    assert_eq!(
        missing_folder_refusal(&record("Website", &gone, "ask"), Path::new("/Users/sam")),
        Some(format!(
            "The folder for “Website” is missing: {}. It may have been moved, renamed or deleted, or its drive isn't connected. Put it back, or start the chat in another workspace.",
            gone.display()
        ))
    );
}

/// ts: only workspaces whose chats use their folder are checked
#[test]
fn only_workspaces_whose_chats_use_their_folder_are_checked() {
    let root = tempfile::tempdir().unwrap();
    let gone = root.path().join("never-there");
    assert!(workspace_folder_missing(&record("Website", &gone, "ask")));
    // No folder, No Access (the folder is never touched) and a No workspace chat's hidden folder
    // (made again when the chat runs) are left alone.
    assert!(!workspace_folder_missing(&json!({ "name": "No folder", "permission": "ask" })));
    assert!(!workspace_folder_missing(&record("Website", &gone, "none")));
    assert!(!workspace_folder_missing(&json!({
        "name": "No workspace", "folderPath": gone.to_string_lossy(), "permission": "ask", "noWorkspace": true,
    })));
}

/// ts: a deleted Aiden-managed worktree is checked at its checkout root and named as a worktree
#[test]
fn a_deleted_aiden_managed_worktree_is_checked_at_its_checkout_root_and_named_as_a_worktree() {
    let root = tempfile::tempdir().unwrap();
    let shown_root = root.path().to_string_lossy().into_owned();
    let checkout = root.path().join("worktrees").join("fix");
    let managed = json!({
        "name": "Website · aiden/fix",
        // The workspace can point inside the checkout.
        "folderPath": checkout.join("packages").join("site").to_string_lossy(),
        "permission": "ask",
        "managedWorktree": {
            "repositoryPath": shown_root, "worktreePath": checkout.to_string_lossy(),
            "branch": "aiden/fix", "createdFromHead": "abc123",
        },
    });
    std::fs::create_dir_all(checkout.join("packages")).unwrap();
    // The nested folder alone is gone: the checkout is still there, so this is no deleted worktree.
    assert!(!workspace_folder_missing(&managed));
    std::fs::remove_dir_all(&checkout).unwrap();
    assert!(workspace_folder_missing(&managed));
    // Aiden picked the worktree's folder, so its path is left out.
    assert_eq!(
        missing_folder_refusal(&managed, Path::new("/Users/sam")).as_deref(),
        Some(
            "The worktree folder for “Website · aiden/fix” is missing. Restore it, or start the chat in another workspace."
        )
    );
    let mac = workspace_folder_remote_refusal(&managed, WorkspaceFolderRefusalHost::Mac).unwrap();
    assert!(mac.message.contains("worktree folder is missing on your computer"), "{}", mac.message);
    assert_eq!(mac.reason, "worktree_missing");
    assert!(!mac.message.contains(&shown_root), "a paired device never hears a path");
    // `aiden serve` may not be a Mac and has no chat window to restore the worktree from.
    let server = workspace_folder_remote_refusal(&managed, WorkspaceFolderRefusalHost::Server).unwrap();
    assert!(server.message.contains("worktree folder is missing on the server"), "{}", server.message);
    assert!(!server.message.contains("Mac"), "{}", server.message);
    let gone = record("Gone", &root.path().join("gone"), "ask");
    let refusal = workspace_folder_remote_refusal(&gone, WorkspaceFolderRefusalHost::Mac).unwrap();
    assert_eq!(refusal.reason, "folder_missing");
    let here = record("Here", root.path(), "ask");
    assert!(workspace_folder_remote_refusal(&here, WorkspaceFolderRefusalHost::Mac).is_none());
    assert!(workspace_folder_remote_refusal(&here, WorkspaceFolderRefusalHost::Server).is_none());
}

/// ts: the home folder is shown as ~ and other paths are left alone
#[test]
fn the_home_folder_is_shown_as_tilde_and_other_paths_are_left_alone() {
    let home = Path::new("/Users/sam");
    assert_eq!(display_folder("/Users/sam/projects/site", home), "~/projects/site");
    assert_eq!(display_folder("/Users/samantha/site", home), "/Users/samantha/site");
    assert_eq!(display_folder("/opt/site", home), "/opt/site");
}

/// What Git and the disk answer.
#[derive(Default)]
struct FakeGit {
    branch: bool,
    fails: bool,
    worktrees: Vec<(&'static str, &'static str)>,
    deletion_pending: bool,
    parent_gone: bool,
    parent: Option<&'static str>,
}

impl MissingWorktreeGit for FakeGit {
    fn branch_exists(&self, _: &Path, _: &str) -> Result<bool, String> {
        if self.fails { Err("not a repository".to_owned()) } else { Ok(self.branch) }
    }
    fn worktrees(&self, _: &Path) -> Result<Vec<(PathBuf, Option<String>)>, String> {
        Ok(self.worktrees.iter().map(|(path, branch)| (PathBuf::from(path), Some((*branch).to_owned()))).collect())
    }
    fn deletion_pending(&self, _: &Path, _: &Path, _: &str) -> Result<bool, String> {
        Ok(self.deletion_pending)
    }
    fn folder_exists(&self, folder: &Path) -> bool {
        if let Some(parent) = self.parent {
            assert_eq!(folder, Path::new(parent), "Restore needs the folder the checkout lived in");
        }
        !self.parent_gone
    }
}

fn workspace(id: &str, folder: &str) -> Value {
    json!({ "id": id, "name": id, "folderPath": folder, "permission": "ask", "createdAt": 0, "updatedAt": 0 })
}

fn set(record: &Value, key: &str, value: Value) -> Value {
    let mut record = record.clone();
    record.as_object_mut().unwrap().insert(key, value);
    record
}

/// ts: a deleted worktree offers Restore only while its branch is free, and a new chat in its main checkout
#[test]
fn a_deleted_worktree_offers_restore_only_while_its_branch_is_free_and_a_new_chat_in_its_main_checkout() {
    let repo = "/repos/site";
    let checkout = "/data/worktrees/fix";
    let managed = json!({
        "repositoryPath": repo, "worktreePath": checkout, "branch": "aiden/fix", "createdFromHead": "abc123",
        "worktreeGitDir": "/repos/site/.git/worktrees/fix", "ownershipToken": "token",
    });
    let deleted = json!({
        "folderPath": "/data/worktrees/fix/packages/web", "permission": "ask", "managedWorktree": managed,
    });
    let other = set(
        &workspace("other-worktree", "/repos/site/packages/web"),
        "managedWorktree",
        set(&managed, "branch", Value::from("aiden/other")),
    );
    let all = [workspace("root", repo), workspace("web", "/repos/site/packages/web"), other];
    let git = || FakeGit { branch: true, parent: Some("/data/worktrees"), ..FakeGit::default() };
    let restorable = |git: FakeGit| missing_worktree_options(&deleted, &all, &git).unwrap().restorable;

    // Its own stale record does not count as taking the branch; the nested main workspace is preferred.
    assert_eq!(
        missing_worktree_options(
            &deleted,
            &all,
            &FakeGit { worktrees: vec![(repo, "main"), (checkout, "aiden/fix")], ..git() }
        ),
        Some(MissingWorktreeOptions {
            branch: "aiden/fix".to_owned(),
            restorable: true,
            repository_path: repo.into(),
            worktree_path: checkout.into(),
            main_workspace_id: Some("web".to_owned()),
            main_workspace_name: Some("web".to_owned()),
        })
    );
    assert!(!restorable(FakeGit { branch: false, ..git() }), "the branch is gone");
    assert!(
        !restorable(FakeGit { worktrees: vec![("/elsewhere", "aiden/fix")], ..git() }),
        "another worktree has the branch"
    );
    assert!(
        !restorable(FakeGit { deletion_pending: true, ..git() }),
        "Aiden was removing it: its files may be waiting in quarantine"
    );
    assert!(!restorable(FakeGit { parent_gone: true, ..git() }), "the folder it lived in is gone too");
    let no_access = set(&deleted, "permission", Value::from("none"));
    assert!(
        !missing_worktree_options(&no_access, &all, &git()).unwrap().restorable,
        "No Access never touches the folder"
    );
    let mut unmarked = managed.clone();
    unmarked.as_object_mut().unwrap().remove("ownershipToken");
    let legacy = set(&deleted, "managedWorktree", unmarked);
    assert!(!missing_worktree_options(&legacy, &all, &git()).unwrap().restorable, "no ownership marker to check");
    assert!(!restorable(FakeGit { fails: true, ..git() }), "a Git error only takes Restore away");
    // Without a nested match, the repository root's workspace; No Access and scratch never count.
    let main = |workspaces: &[Value]| missing_worktree_options(&deleted, workspaces, &git()).unwrap().main_workspace_id;
    assert_eq!(main(&all[..1]).as_deref(), Some("root"));
    assert_eq!(main(&[set(&workspace("locked", repo), "permission", Value::from("none"))]), None);
    let plain = json!({ "folderPath": repo, "permission": "ask" });
    assert_eq!(missing_worktree_options(&plain, &all, &git()), None, "not a worktree");
}

/// ts: the main checkout is found when its workspace was added through a symlink
#[test]
fn the_main_checkout_is_found_when_its_workspace_was_added_through_a_symlink() {
    let root = tempfile::tempdir().unwrap();
    let (repo, link) = (root.path().join("real-repo"), root.path().join("linked-repo"));
    std::fs::create_dir(&repo).unwrap();
    std::os::unix::fs::symlink(&repo, &link).unwrap();
    let gone = root.path().join("gone-worktree");
    let deleted = json!({
        "folderPath": gone.to_string_lossy(), "permission": "ask",
        "managedWorktree": {
            "repositoryPath": repo.to_string_lossy(), "worktreePath": gone.to_string_lossy(),
            "branch": "aiden/x", "createdFromHead": "abc",
        },
    });
    let linked = workspace("linked", &link.to_string_lossy());
    let options = missing_worktree_options(&deleted, &[linked], &FakeGit { branch: true, ..FakeGit::default() });
    assert_eq!(options.unwrap().main_workspace_id.as_deref(), Some("linked"));
}

/// ts: a No workspace chat's missing folder is made again; a project folder never is
#[test]
fn a_no_workspace_chats_missing_folder_is_made_again_a_project_folder_never_is() {
    let root = tempfile::tempdir().unwrap();
    let paths = test_profile(root.path());
    bootstrap(&paths).unwrap();
    let mut app = App::new(paths, launch_env(&EnvSnapshot::default(), Platform::MacOs, (1280.0, 800.0)));
    let string = |record: &Value, key: &str| record.get(key).and_then(Value::as_str).unwrap().to_owned();

    let hidden = create_no_workspace(&app).unwrap();
    let chat_folder = PathBuf::from(string(&hidden, "folderPath"));
    std::fs::remove_dir_all(&chat_folder).unwrap();
    restore_no_workspace_folder(&app, &string(&hidden, "id")).unwrap();
    assert_eq!(presence(&chat_folder), WorkspaceFolderPresence::Present);

    let project = root.path().join("gone-project");
    std::fs::create_dir(&project).unwrap();
    let id = aiden_desktop::workspaces::add_folder(&mut app, &project).unwrap();
    std::fs::remove_dir(&project).unwrap();
    restore_no_workspace_folder(&app, &id).unwrap();
    assert_eq!(presence(&project), WorkspaceFolderPresence::Missing);
}
