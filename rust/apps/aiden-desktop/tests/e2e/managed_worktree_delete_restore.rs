//! port-of: renderer/components/chat-sidebar.test.tsx
//!
//! Managed worktree Delete (sidebar ••• → "Delete worktree…" → `chat-sidebar.tsx` confirmation →
//! `git:deleteManagedWorktree`) and Restore (missing-folder notice → `workspaces:restoreDeletedWorktree`)
//! through the real app, over a real Git repository. No TS spec covers these flows end to end; the
//! assertions follow `chat-sidebar.tsx`, `workspace-worktree-application-service.ts` and `git.ts`.

use std::path::{Path, PathBuf};
use std::process::Command;

use aiden_desktop::worktree_delete::DELETE_WORKTREE_TITLE;
use aiden_e2e::{AppHarness, E2E_ASSISTANT_RESPONSE, Node, Options};
use aiden_json::Value;

const BRANCH: &str = "aiden/fix-the-login-bug";

fn run_git(args: &[&str]) -> String {
    let out = Command::new("git").args(args).output().expect("git command should execute");
    assert!(out.status.success(), "git {:?} failed: {}", args, String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn worktree_path(repository: &Path, branch: &str) -> Option<PathBuf> {
    let stdout = run_git(&["-C", &repository.to_string_lossy(), "worktree", "list", "--porcelain"]);
    aiden_git::parse_worktree_list_porcelain(&stdout)
        .into_iter()
        .find(|e| e.branch.as_deref() == Some(branch))
        .map(|e| e.path)
}

fn reply_count(app: &AppHarness) -> usize {
    app.state().transcript.messages.iter().filter(|m| m.content.contains(E2E_ASSISTANT_RESPONSE)).count()
}

#[track_caller]
fn click_when_hittable(app: &mut AppHarness, what: &str, find: impl Fn(&AppHarness) -> Option<Node>) {
    app.wait_until(what, |a| find(a).is_some_and(|n| a.hittable(&n)));
    let node = find(app).expect(what);
    app.h.click_node(&node);
    app.pump();
}

/// A repository in the workspace folder, then a first send in a New worktree draft (the same
/// path `worktree_folder_deleted` takes), returning the repository and the new checkout.
fn launch_with_managed_worktree() -> (AppHarness, PathBuf, PathBuf) {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    let repository = app.workspace_dir().to_path_buf();
    let repo_arg = repository.to_string_lossy().into_owned();
    run_git(&["init", "-b", "main", &repo_arg]);
    run_git(&[
        "-C",
        &repo_arg,
        "-c",
        "user.email=e2e@example.com",
        "-c",
        "user.name=Aiden E2E",
        "commit",
        "--allow-empty",
        "-m",
        "init",
    ]);
    app.h.update(|s, _| {
        s.workspace_folder.cached_branch = None;
        s.sync();
    });
    app.finish_lm_studio_onboarding();
    click_when_hittable(&mut app, "the main branch button", |a| {
        let bar = a.role("group", "Composer workspace bar")?;
        a.within(&bar.info.path, "button").into_iter().find(|n| n.name() == Some("main"))
    });
    click_when_hittable(&mut app, "the New worktree radio", |a| {
        let work_in = a.role("radiogroup", "Work in")?;
        a.within(&work_in.info.path, "radio")
            .into_iter()
            .find(|n| n.name().is_some_and(|name| name.starts_with("New worktree")))
    });
    app.press("Escape");
    app.send("Fix the login bug");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    app.wait_until("first response settled", |a| reply_count(a) == 1 && a.button("Stop generating").is_none());
    let checkout = worktree_path(&repository, BRANCH).expect("the New worktree checkout");
    (app, repository, checkout)
}

fn worktree_workspace(app: &AppHarness) -> (String, String) {
    let w = app.state().workspaces.iter().find(|w| w.managed_worktree).expect("the managed worktree workspace");
    (w.id.clone(), w.name.clone())
}

fn managed_record(app: &AppHarness, workspace_id: &str) -> aiden_json::Object {
    let record = app.state().services.stores.get_workspace(workspace_id).unwrap().expect("workspace record");
    record.get("managedWorktree").and_then(Value::as_object).cloned().expect("managedWorktree")
}

fn text_of(record: &aiden_json::Object, key: &str) -> String {
    record.get(key).and_then(Value::as_str).unwrap_or_default().to_owned()
}

fn open_delete_confirmation(app: &mut AppHarness, name: &str) {
    // The button says which checkout it acts on: the name, then the worktree's branch.
    let actions = format!("Actions for {name}, {BRANCH}");
    let trigger = app.button(&actions).expect("the worktree group's ••• button");
    let (x, y) = trigger.center();
    app.h.rt.pointer_move(x, y);
    app.pump();
    app.click_button(&actions);
    // A managed worktree's menu offers Delete worktree… in Remove's place.
    assert!(app.role("menuitem", &format!("Remove “{name}”")).is_none(), "no Remove item on a managed worktree");
    app.click_role("menuitem", "Delete worktree…");
    app.wait_until("the Delete this worktree? confirmation", |a| {
        a.role("alertdialog", DELETE_WORKTREE_TITLE).is_some()
    });
}

/// Delete worktree… asks first; a dirty checkout is archived into a durable snapshot and then
/// deleted like the TS application service does (its branch is kept because it has commits), and
/// the workspace leaves the sidebar. A clean checkout without commits takes its branch with it.
#[test]
fn delete_worktree_confirms_snapshots_a_dirty_checkout_then_removes_it_and_its_unchanged_branch() {
    let (mut app, repository, checkout) = launch_with_managed_worktree();
    let (workspace_id, name) = worktree_workspace(&app);
    let token = text_of(&managed_record(&app, &workspace_id), "ownershipToken");

    open_delete_confirmation(&mut app, &name);
    let expected = format!(
        "The clean checkout for “{name}” will be removed. Its branch is deleted only if it has no commits beyond \
         where Aiden created it. Chats stay on disk. Dirty worktrees are refused. Target: {}.",
        checkout.display()
    );
    assert!(app.has_text_containing(&expected), "the React description");
    assert!(app.button("Cancel").is_some());

    // Cancel closes it and keeps everything.
    app.click_button("Cancel");
    app.wait_until("the confirmation closes", |a| a.role("alertdialog", DELETE_WORKTREE_TITLE).is_none());
    assert!(checkout.is_dir());

    // The branch gets a commit, so deletion keeps it, and the checkout is dirty: Delete archives
    // the dirty state in a durable snapshot instead of refusing.
    std::fs::write(checkout.join("fix.txt"), "fixed\n").unwrap();
    run_git(&[
        "-C",
        &checkout.to_string_lossy(),
        "-c",
        "user.email=e2e@example.com",
        "-c",
        "user.name=Aiden E2E",
        "add",
        "fix.txt",
    ]);
    run_git(&[
        "-C",
        &checkout.to_string_lossy(),
        "-c",
        "user.email=e2e@example.com",
        "-c",
        "user.name=Aiden E2E",
        "commit",
        "-m",
        "Fix the login bug",
    ]);
    std::fs::write(checkout.join("unsaved.txt"), "work in progress\n").unwrap();
    open_delete_confirmation(&mut app, &name);
    app.click_button("Delete worktree");
    app.wait_until("the deleted toast", |a| {
        a.state().live_toasts().iter().any(|t| t == "Worktree deleted; branch kept.")
    });
    app.wait_until("the confirmation closes", |a| a.role("alertdialog", DELETE_WORKTREE_TITLE).is_none());
    assert!(!checkout.exists(), "the checkout is gone");
    assert!(worktree_path(&repository, BRANCH).is_none(), "Git no longer lists it");
    let branches = run_git(&["-C", &repository.to_string_lossy(), "branch", "--list", BRANCH]);
    assert!(!branches.trim().is_empty(), "the branch with commits beyond creation is kept: {branches}");
    assert!(!app.state().workspaces.iter().any(|w| w.id == workspace_id), "the workspace record is removed");
    assert!(app.starting_with("button", &format!("Actions for {name}")).is_none(), "the group left the sidebar");
    let journal = checkout.parent().unwrap().join(format!(".aiden-removing-{token}.json"));
    assert!(!journal.exists(), "the deletion journal is finalized");

    // The dirty state is recoverable: one archival snapshot whose tree carries the unsaved file,
    // plus its durable manifest.
    let snapshot = run_git(&[
        "-C",
        &repository.to_string_lossy(),
        "for-each-ref",
        "--format=%(objectname)",
        "refs/aiden/snapshots",
    ]);
    let snapshot = snapshot.trim();
    assert!(!snapshot.is_empty(), "the dirty deletion kept an archival snapshot");
    let tree = run_git(&["-C", &repository.to_string_lossy(), "ls-tree", "-r", "--name-only", snapshot]);
    assert!(tree.lines().any(|line| line == "unsaved.txt"), "the snapshot tree holds the dirty file: {tree}");
    let contents = run_git(&["-C", &repository.to_string_lossy(), "show", &format!("{snapshot}:unsaved.txt")]);
    assert_eq!(contents, "work in progress\n");
    let snapshot_root = app.state().paths.user_data.join("worktree-snapshots");
    let manifests: Vec<PathBuf> = std::fs::read_dir(&snapshot_root)
        .map(|entries| {
            entries.flatten().map(|entry| entry.path().join("manifest.json")).filter(|path| path.is_file()).collect()
        })
        .unwrap_or_default();
    assert_eq!(manifests.len(), 1, "one durable snapshot manifest");
    let manifest: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&manifests[0]).unwrap()).unwrap();
    assert_eq!(manifest["state"], "ready");
}

/// Restore worktree brings a checkout deleted outside Aiden back on its branch under a fresh
/// ownership token and identity (its uncommitted files stay gone: Restore restores the branch as
/// it stands), and the next message runs in it.
#[test]
fn restore_worktree_brings_a_deleted_checkout_back_under_a_fresh_ownership_token() {
    let (mut app, _repository, checkout) = launch_with_managed_worktree();
    let (workspace_id, _name) = worktree_workspace(&app);
    let before = managed_record(&app, &workspace_id);

    // The checkout is dirty when its folder is deleted outside Aiden; Restore brings the branch's
    // committed state back, not uncommitted work.
    std::fs::write(checkout.join("unsaved.txt"), "work in progress\n").unwrap();
    std::fs::remove_dir_all(&checkout).expect("delete the worktree folder outside Aiden");
    let next = "Now add a test for it";
    app.send(next);
    app.wait_until("Worktree folder missing notice", |a| a.role("status", "Worktree folder missing").is_some());
    click_when_hittable(&mut app, "Restore worktree", |a| {
        let callout = a.role("status", "Worktree folder missing")?;
        a.within(&callout.info.path, "button").into_iter().find(|n| n.name() == Some("Restore worktree"))
    });
    app.wait_until("notice cleared after restore", |a| a.role("status", "Worktree folder missing").is_none());

    assert!(checkout.is_dir(), "the checkout is back in the same place");
    assert_eq!(run_git(&["-C", &checkout.to_string_lossy(), "branch", "--show-current"]).trim(), BRANCH);
    let after = managed_record(&app, &workspace_id);
    let token = text_of(&after, "ownershipToken");
    assert_ne!(token, text_of(&before, "ownershipToken"), "a fresh ownership token");
    let marker = PathBuf::from(text_of(&after, "worktreeGitDir")).join("aiden-owner");
    assert_eq!(std::fs::read_to_string(&marker).unwrap().trim(), token, "the new Git record carries it");
    {
        use std::os::unix::fs::MetadataExt;
        let meta = std::fs::symlink_metadata(&checkout).unwrap();
        assert_eq!(after.get("worktreeInode").and_then(Value::as_f64), Some(meta.ino() as f64), "the new identity");
    }
    assert_eq!(text_of(&after, "branch"), BRANCH);

    // The restored checkout is admitted: the held message sends and is answered.
    assert_eq!(app.state().composer.edit.text, next);
    app.h.focus(aiden_desktop::view::COMPOSER_INPUT_KEY);
    app.press("Enter");
    app.wait_until("a reply in the restored worktree", |a| reply_count(a) == 2);
}

/// rust-only: main refuses a Delete or Restore while another change holds the workspace
/// (workspace-environment-application-service.ts:104, workspace-mutation-gate.ts `begin`)
///
/// A card's removal runs on its own thread, so the window can ask for the same checkout meanwhile.
#[test]
fn delete_and_restore_are_refused_while_the_worktree_is_being_changed_elsewhere() {
    const CHANGING: &str = "The workspace is changing. Try again in a moment.";
    let (mut app, _repository, checkout) = launch_with_managed_worktree();
    let (workspace_id, name) = worktree_workspace(&app);
    let before = managed_record(&app, &workspace_id);
    let gate = std::sync::Arc::clone(&app.state().workspace_changes.mutations);
    let held = gate.begin(&workspace_id).expect("a card's removal");

    open_delete_confirmation(&mut app, &name);
    app.click_button("Delete worktree");
    app.wait_until("the refusal", |a| a.state().live_toasts().iter().any(|t| t == CHANGING));
    assert!(checkout.is_dir());
    assert_eq!(managed_record(&app, &workspace_id), before);
    assert!(gate.is_changing(Some(&workspace_id)), "the other change still holds it");

    // The other change has taken the folder away: Restore must not check it out again under it.
    std::fs::remove_dir_all(&checkout).expect("the folder goes");
    app.h.update(|s, _| {
        let refused = aiden_desktop::worktree_delete::restore_deleted(s, &workspace_id).expect_err("refused");
        assert_eq!(refused.message, CHANGING);
    });
    assert!(!checkout.exists());
    assert_eq!(managed_record(&app, &workspace_id), before);

    drop(held);
    app.h.update(|s, _| drop(aiden_desktop::worktree_delete::restore_deleted(s, &workspace_id).expect("restored")));
    assert!(checkout.is_dir());
}
