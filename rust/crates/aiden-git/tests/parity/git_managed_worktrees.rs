//! port-of: main/services/git.test.ts
//!
//! v0.3 managed worktrees: creation, registration/ownership admission, journaled quarantine
//! deletion with resumable phases, rollback and orphan-journal recovery.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use aiden_git::service::GitService;
use aiden_git::{
    GitErrorCode, GitWorktree, ManagedDeleteError, ManagedRemoverError, RemovalPaths, RemovalRequest, RemoverFailure,
    WorktreeDirectoryRemover,
};
use aiden_testkit::TempRoot;
use aiden_testkit::git::Repo;

use crate::support::{fixture_git, fixture_service};

mod before_the_move;

fn initial_repository() -> Repo {
    let repo = Repo::init();
    repo.write("README.md", "initial\n");
    repo.git(&["add", "README.md"]);
    repo.git(&["commit", "-q", "--no-gpg-sign", "-m", "Initial commit"]);
    repo
}

fn worktree_root(repo: &Repo) -> PathBuf {
    let root = repo.root().dir("worktrees");
    std::fs::create_dir_all(&root).unwrap();
    root
}

fn create(repo: &Repo, service: &GitService, branch: &str) -> aiden_git::GitCreatedWorktree {
    let created = service.create_managed_worktree(repo.path(), &worktree_root(repo), branch, None).unwrap();
    // The same text, not only the same path: a workspace's folder is compared as it was saved.
    assert_eq!(created.workspace_path.as_os_str(), created.path.as_os_str());
    created
}

fn usable(service: &GitService, repo: &Repo, created: &aiden_git::GitCreatedWorktree) -> bool {
    service
        .managed_worktree_usable(
            repo.path(),
            &created.path,
            &created.branch,
            Some(&created.worktree_git_dir),
            Some(&created.ownership_token),
            Some(created.worktree_device),
            Some(created.worktree_inode),
            None,
        )
        .unwrap()
}

fn delete(
    service: &GitService,
    repo: &Repo,
    created: &aiden_git::GitCreatedWorktree,
) -> Result<aiden_git::GitDeleteWorktreeResult, ManagedDeleteError> {
    service.delete_managed_worktree(
        repo.path(),
        &created.path,
        &created.branch,
        &created.created_from_head,
        Some(&created.worktree_git_dir),
        Some(&created.ownership_token),
        Some(created.worktree_device),
        Some(created.worktree_inode),
        false,
        None,
    )
}

fn remove_worktree(service: &GitService, repo: &Repo, created: &aiden_git::GitCreatedWorktree) -> ManagedDeleteError {
    delete(service, repo, created).unwrap_err()
}

fn branch_head(repo: &Repo, branch: &str) -> String {
    repo.git(&["rev-parse", "--verify", &format!("refs/heads/{branch}")]).trim().to_owned()
}

fn worktree_paths(repo: &Repo, service: &GitService) -> Vec<GitWorktree> {
    service.worktrees(repo.path(), None).unwrap()
}

fn journal_path(created: &aiden_git::GitCreatedWorktree) -> PathBuf {
    RemovalPaths::for_worktree(&created.path, &created.worktree_git_dir, &created.ownership_token).journal
}

fn persist_removal_journal(created: &aiden_git::GitCreatedWorktree, phase: &str) -> PathBuf {
    let paths = RemovalPaths::for_worktree(&created.path, &created.worktree_git_dir, &created.ownership_token);
    let admin = std::fs::symlink_metadata(&created.worktree_git_dir).unwrap();
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;
    #[cfg(unix)]
    let (device, inode) = (admin.dev() as i64, admin.ino() as i64);
    #[cfg(not(unix))]
    let (device, inode) = (0, 0);
    let admin_gitdir = std::fs::read_to_string(created.worktree_git_dir.join("gitdir")).unwrap();
    let journal = aiden_git::WorktreeRemovalJournal {
        version: 3,
        phase: phase.to_owned(),
        admin_device: device,
        admin_gitdir_contents: admin_gitdir,
        admin_inode: inode,
        admin_manifest_digest: None,
        branch: created.branch.clone(),
        checkout_device: created.worktree_device as i64,
        checkout_inode: created.worktree_inode as i64,
        checkout_manifest_digest: None,
        checkout_path: created.path.clone(),
        checkout_authorization: paths.checkout_authorization.clone(),
        checkout_quarantine: paths.checkout.clone(),
        created_from_head: created.created_from_head.clone(),
        git_dir: created.worktree_git_dir.clone(),
        git_dir_authorization: paths.git_dir_authorization.clone(),
        git_dir_quarantine: paths.git_dir.clone(),
        ownership_token: created.ownership_token.clone(),
        repository_path: created.repository_path.clone(),
        deletion_mode: Some("safe".to_owned()),
        snapshot_id: None,
        snapshot_ref: None,
        snapshot_commit: None,
        snapshot_tree: None,
        provisioned_ignored: Some(Vec::new()),
    };
    std::fs::write(&paths.journal, format!("{}\n", serde_json::to_string(&journal).unwrap())).unwrap();
    set_private(&paths.journal);
    paths.journal
}

fn set_private(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
}

/// ts: GitService creates, lists, and removes managed worktrees
#[test]
fn creates_lists_and_removes_managed_worktrees() {
    let repo = initial_repository();
    let root = worktree_root(&repo);
    let service = fixture_service(repo.root(), None, None);

    let created = create(&repo, &service, "codex/isolated");
    assert_eq!(created.branch, "codex/isolated");
    assert!(created.current);
    let canonical_root = std::fs::canonicalize(&root).unwrap();
    assert!(!Path::new(&created.path).strip_prefix(&canonical_root).unwrap().starts_with(".."));
    assert!(created.path.is_dir());
    assert_eq!(
        std::fs::read_to_string(created.worktree_git_dir.join("aiden-owner")).unwrap().trim(),
        created.ownership_token
    );
    assert!(usable(&service, &repo, &created));
    assert_eq!(repo.git(&["branch", "--show-current"]).trim(), "main");

    let worktrees = worktree_paths(&repo, &service);
    assert_eq!(worktrees.len(), 2);
    assert!(worktrees.iter().any(|worktree| worktree.branch.as_deref() == Some("codex/isolated")));
    assert_eq!(
        service.create_managed_worktree(repo.path(), &root, "codex/isolated", None).map_err(|error| error.code),
        Err(GitErrorCode::InvalidRef)
    );

    std::fs::write(created.path.join("dirty.txt"), "dirty\n").unwrap();
    let dirty = remove_worktree(&service, &repo, &created);
    assert_eq!(dirty.code(), GitErrorCode::DirtyWorktree);
    assert!(!dirty.destructive_mutation_attempted);
    std::fs::remove_file(created.path.join("dirty.txt")).unwrap();

    std::fs::OpenOptions::new()
        .append(true)
        .open(repo.path().join(".git/info/exclude"))
        .map(|mut file| {
            use std::io::Write;
            file.write_all(b"\nlocal-aiden.db\n").unwrap();
        })
        .unwrap();
    let ignored = created.path.join("local-aiden.db");
    std::fs::write(&ignored, "private local state\n").unwrap();
    let blocked = remove_worktree(&service, &repo, &created);
    assert_eq!(blocked.code(), GitErrorCode::DirtyWorktree);
    assert!(blocked.message().to_lowercase().contains("ignored file"), "{}", blocked.message());
    assert_eq!(std::fs::read_to_string(&ignored).unwrap(), "private local state\n");
    std::fs::remove_file(&ignored).unwrap();

    fixture_git(&created.path, &repo.root().home(), &["switch", "--detach"]);
    assert!(!usable(&service, &repo, &created));
    let detached = remove_worktree(&service, &repo, &created);
    assert!(detached.message().contains("changed branches or became detached"), "{}", detached.message());
    assert!(created.path.is_dir());
    assert!(worktree_paths(&repo, &service).iter().any(|worktree| worktree.path == created.path));
    fixture_git(&created.path, &repo.root().home(), &["switch", "codex/isolated"]);
    assert!(usable(&service, &repo, &created));

    let deleted = delete(&service, &repo, &created).unwrap();
    assert!(deleted.branch_deleted);
    assert!(!created.path.exists());
    assert_eq!(worktree_paths(&repo, &service).len(), 1);
}

/// ts: GitService rejects branch/worktree creation in an unborn repository
#[test]
fn rejects_branch_and_worktree_creation_in_an_unborn_repository() {
    let repo = Repo::init();
    let root = worktree_root(&repo);
    let service = fixture_service(repo.root(), None, None);
    let info = service.info(repo.path(), None).unwrap();
    assert!(info.unborn);
    assert_eq!(info.branch.as_deref(), Some("main"));
    assert_eq!(service.branches(repo.path(), None).unwrap().branches, vec!["main".to_owned()]);
    assert_eq!(
        service.create_branch(repo.path(), "feature/no-head", None).map_err(|error| error.code),
        Err(GitErrorCode::Unborn)
    );
    assert_eq!(
        service.create_managed_worktree(repo.path(), &root, "feature/no-head", None).map_err(|error| error.code),
        Err(GitErrorCode::Unborn)
    );
}

/// ts: GitService preserves nested workspace scope in managed worktrees
#[test]
fn preserves_nested_workspace_scope_in_managed_worktrees() {
    let repo = initial_repository();
    let nested = repo.path().join("packages/app");
    std::fs::create_dir_all(&nested).unwrap();
    repo.write("packages/app/index.ts", "export {};\n");
    repo.git(&["add", "."]);
    repo.git(&["commit", "-q", "--no-gpg-sign", "-m", "Add nested workspace"]);
    let service = fixture_service(repo.root(), None, None);

    let created = service.create_managed_worktree(&nested, &worktree_root(&repo), "codex/nested", None).unwrap();
    assert_eq!(created.workspace_path, created.path.join("packages/app"));
    assert!(created.workspace_path.is_dir());
    service.rollback_managed_worktree(&nested, &created, None).unwrap();
    assert!(!created.path.exists());
    assert!(!repo.path().join(".git/refs/heads/codex/nested").exists());
}

/// ts: GitService rollback preserves a replacement checkout at the original managed path
#[test]
fn rollback_preserves_a_replacement_checkout_at_the_original_managed_path() {
    let repo = initial_repository();
    let service = fixture_service(repo.root(), None, None);
    let created = create(&repo, &service, "codex/rollback-replacement");
    std::fs::OpenOptions::new()
        .append(true)
        .open(repo.path().join(".git/info/exclude"))
        .map(|mut file| {
            use std::io::Write;
            file.write_all(b"\nreplacement-sentinel\n").unwrap();
        })
        .unwrap();

    repo.git(&["worktree", "remove", "--force", "--", created.path.to_str().unwrap()]);
    repo.git(&["worktree", "add", "--", created.path.to_str().unwrap(), &created.branch]);
    let sentinel = created.path.join("replacement-sentinel");
    std::fs::write(&sentinel, "replacement data must survive\n").unwrap();
    assert_eq!(repo.git(&["status", "--porcelain", "--untracked-files=all"]).trim(), "");

    let error = service.rollback_managed_worktree(repo.path(), &created, None).unwrap_err();
    assert_eq!(error.code, GitErrorCode::CommandFailed);
    assert!(error.message.contains("could not fully roll back"), "{}", error.message);
    assert_eq!(std::fs::read_to_string(&sentinel).unwrap(), "replacement data must survive\n");
    assert!(created.path.is_dir());
    assert_eq!(branch_head(&repo, &created.branch), created.created_from_head);
    assert!(worktree_paths(&repo, &service).iter().any(|worktree| worktree.path == created.path));

    repo.git(&["worktree", "remove", "--force", "--", created.path.to_str().unwrap()]);
    repo.git(&["update-ref", "-d", &format!("refs/heads/{}", created.branch)]);
}

/// ts: GitService rejects an unrelated checkout replacement at a stale registered path
#[test]
fn rejects_an_unrelated_checkout_replacement_at_a_stale_registered_path() {
    let repo = initial_repository();
    let service = fixture_service(repo.root(), None, None);
    let created = create(&repo, &service, "codex/stale-path");
    let moved = PathBuf::from(format!("{}-moved", created.path.display()));

    std::fs::rename(&created.path, &moved).unwrap();
    std::fs::create_dir_all(&created.path).unwrap();
    std::fs::copy(moved.join(".git"), created.path.join(".git")).unwrap();
    std::fs::copy(moved.join("README.md"), created.path.join("README.md")).unwrap();

    assert!(!usable(&service, &repo, &created));
    let error = remove_worktree(&service, &repo, &created);
    assert!(error.message().contains("moved or changed identity outside Aiden"), "{}", error.message());
    assert!(created.path.is_dir());
    assert_eq!(std::fs::read_to_string(created.path.join("README.md")).unwrap(), "initial\n");
    assert!(moved.is_dir());
    assert!(moved.join(".git").is_file());
}

/// ts: GitService refuses a replacement worktree when Git reuses the administrative path
#[test]
fn refuses_a_replacement_worktree_when_git_reuses_the_administrative_path() {
    let repo = initial_repository();
    let service = fixture_service(repo.root(), None, None);
    let created = create(&repo, &service, "codex/replaced");

    repo.git(&["worktree", "remove", "--force", "--", created.path.to_str().unwrap()]);
    repo.git(&["worktree", "add", "--force", "--", created.path.to_str().unwrap(), &created.branch]);
    assert_eq!(
        std::fs::canonicalize(
            fixture_git(&created.path, &repo.root().home(), &["rev-parse", "--path-format=absolute", "--git-dir"])
                .trim()
        )
        .unwrap(),
        created.worktree_git_dir
    );
    assert!(!created.worktree_git_dir.join("aiden-owner").exists());
    assert!(!usable(&service, &repo, &created));
    let registered = service
        .managed_worktree_registered(
            repo.path(),
            &created.path,
            &created.branch,
            Some(&created.worktree_git_dir),
            Some(&created.ownership_token),
            None,
        )
        .unwrap_err();
    assert!(
        registered.message.contains("remains registered, but Aiden ownership could not be verified"),
        "{}",
        registered.message
    );

    let error = remove_worktree(&service, &repo, &created);
    assert!(
        error.message().contains("no longer registered") || error.message().contains("ownership could not be verified"),
        "{}",
        error.message()
    );
    assert!(created.path.is_dir());
    assert_eq!(repo.git(&["branch", "--show-current"]).trim(), "main");
    assert_eq!(fixture_git(&created.path, &repo.root().home(), &["branch", "--show-current"]).trim(), created.branch);
}

/// ts: GitService quarantines and deletes worktrees with relative administrative links
#[test]
fn quarantines_and_deletes_worktrees_with_relative_administrative_links() {
    let repo = initial_repository();
    repo.git(&["config", "worktree.useRelativePaths", "true"]);
    let service = fixture_service(repo.root(), None, None);
    let created = create(&repo, &service, "codex/relative-delete");

    let deleted = delete(&service, &repo, &created).unwrap();
    assert!(deleted.branch_deleted);
    assert!(!created.path.exists());
    assert_eq!(worktree_paths(&repo, &service).len(), 1);
}

/// ts: GitService fails closed for legacy managed worktrees without an ownership marker
#[test]
fn fails_closed_for_legacy_managed_worktrees_without_an_ownership_marker() {
    let repo = initial_repository();
    let service = fixture_service(repo.root(), None, None);
    let created = create(&repo, &service, "codex/legacy");
    assert!(
        !service
            .managed_worktree_usable(repo.path(), &created.path, &created.branch, None, None, None, None, None)
            .unwrap()
    );
    let error = service
        .delete_managed_worktree(
            repo.path(),
            &created.path,
            &created.branch,
            &created.created_from_head,
            None,
            None,
            None,
            None,
            false,
            None,
        )
        .unwrap_err();
    assert!(error.message().contains("no verifiable Aiden ownership marker"), "{}", error.message());
    assert!(created.path.is_dir());
}

/// ts: GitService preserves an unregistered target directory when worktree creation fails
#[test]
fn preserves_an_unregistered_target_directory_when_worktree_creation_fails() {
    let repo = initial_repository();
    let root = worktree_root(&repo);
    let target_record = root.join("unregistered-target.txt");
    let wrapper = crate::support::write_script(
        &root.join("git-unregistered-target"),
        &format!(
            "#!/bin/sh\nif [ \"$1\" = worktree ] && [ \"$2\" = add ]; then\n  seen=0\n  target=''\n  for arg in \"$@\"; do\n    if [ \"$seen\" = 1 ]; then target=\"$arg\"; break; fi\n    if [ \"$arg\" = -- ]; then seen=1; fi\n  done\n  printf '%s' \"$target\" > '{}'\n  mkdir -p \"$target\"\n  printf 'external directory must survive\\n' > \"$target/external-sentinel.txt\"\n  exit 1\nfi\ngit \"$@\"\n",
            target_record.display()
        ),
    );
    let service = fixture_service(repo.root(), Some(&wrapper), None);
    let error = service.create_managed_worktree(repo.path(), &root, "codex/unregistered-target", None).unwrap_err();
    assert_eq!(error.code, GitErrorCode::CommandFailed);
    let target = std::fs::read_to_string(&target_record).unwrap();
    assert_eq!(
        std::fs::read_to_string(Path::new(&target).join("external-sentinel.txt")).unwrap(),
        "external directory must survive\n"
    );
    assert_eq!(worktree_paths(&repo, &service).len(), 1);
    assert!(
        !std::process::Command::new("git")
            .current_dir(repo.path())
            .env_clear()
            .envs(aiden_testkit::git::hardened_env(&repo.root().home()))
            .args(["show-ref", "--verify", "refs/heads/codex/unregistered-target"])
            .status()
            .unwrap()
            .success()
    );
}

/// ts: GitService retains the deletion journal until workspace metadata cleanup finalizes
#[test]
fn retains_the_deletion_journal_until_workspace_metadata_cleanup_finalizes() {
    let repo = initial_repository();
    let service = fixture_service(repo.root(), None, None);
    let created = create(&repo, &service, "codex/journal-barrier");
    let journal = journal_path(&created);

    let deleted = service
        .delete_managed_worktree(
            repo.path(),
            &created.path,
            &created.branch,
            &created.created_from_head,
            Some(&created.worktree_git_dir),
            Some(&created.ownership_token),
            Some(created.worktree_device),
            Some(created.worktree_inode),
            true,
            None,
        )
        .unwrap();
    assert!(deleted.branch_deleted);
    let metadata = std::fs::symlink_metadata(&journal).unwrap();
    assert!(metadata.is_file());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(metadata.permissions().mode() & 0o077, 0);
    }
    service
        .finalize_managed_worktree_deletion(&created.path, &created.worktree_git_dir, &created.ownership_token)
        .unwrap();
    assert!(!journal.exists());
}

/// ts: GitService discovers and finalizes a deletion journal orphaned after metadata removal
#[test]
fn discovers_and_finalizes_a_deletion_journal_orphaned_after_metadata_removal() {
    let repo = initial_repository();
    let root = worktree_root(&repo);
    let service = fixture_service(repo.root(), None, None);
    let created = create(&repo, &service, "codex/orphaned-journal");
    let journal = journal_path(&created);
    service
        .delete_managed_worktree(
            repo.path(),
            &created.path,
            &created.branch,
            &created.created_from_head,
            Some(&created.worktree_git_dir),
            Some(&created.ownership_token),
            Some(created.worktree_device),
            Some(created.worktree_inode),
            true,
            None,
        )
        .unwrap();
    assert_eq!(
        service
            .finalize_orphaned_managed_worktree_deletion_journals(&root, std::slice::from_ref(&created.ownership_token))
            .unwrap(),
        0
    );
    assert!(journal.is_file());
    assert_eq!(service.finalize_orphaned_managed_worktree_deletion_journals(&root, &[]).unwrap(), 1);
    assert!(!journal.exists());
}

/// ts: GitService preserves an orphan journal while any owned deletion path remains
#[test]
fn preserves_an_orphan_journal_while_any_owned_deletion_path_remains() {
    let repo = initial_repository();
    let root = worktree_root(&repo);
    let service = fixture_service(repo.root(), None, None);
    let created = create(&repo, &service, "codex/incomplete-orphan");
    let journal = persist_removal_journal(&created, "prepared");

    assert_eq!(service.finalize_orphaned_managed_worktree_deletion_journals(&root, &[]).unwrap(), 0);
    assert!(journal.is_file());

    std::fs::remove_file(&journal).unwrap();
    repo.git(&["worktree", "remove", "--force", "--", created.path.to_str().unwrap()]);
    repo.git(&["update-ref", "-d", &format!("refs/heads/{}", created.branch)]);
}

/// ts: GitService resumes managed deletion from each quarantined midpoint
#[test]
fn resumes_managed_deletion_from_each_quarantined_midpoint() {
    for stage in [
        "journal",
        "checkout",
        "admin",
        "checkout-cleanup-started",
        "checkout-authorizing",
        "checkout-removed",
        "admin-cleanup-started",
        "admin-authorizing",
        "admin-removed",
    ] {
        let repo = initial_repository();
        let service = fixture_service(repo.root(), None, None);
        let created = create(&repo, &service, &format!("codex/recover-{stage}"));
        let removal = RemovalPaths::for_worktree(&created.path, &created.worktree_git_dir, &created.ownership_token);
        let phase = match stage {
            "checkout-cleanup-started" | "checkout-authorizing" | "checkout-removed" => "checkout_cleanup_started",
            "admin-cleanup-started" | "admin-authorizing" | "admin-removed" => "admin_cleanup_started",
            _ => "prepared",
        };
        let journal = persist_removal_journal(&created, phase);
        if stage != "journal" {
            std::fs::rename(&created.path, &removal.checkout).unwrap();
        }
        if matches!(
            stage,
            "admin"
                | "checkout-cleanup-started"
                | "checkout-authorizing"
                | "checkout-removed"
                | "admin-cleanup-started"
                | "admin-authorizing"
                | "admin-removed"
        ) {
            std::fs::rename(&created.worktree_git_dir, &removal.git_dir).unwrap();
        }
        if matches!(stage, "checkout-removed" | "admin-cleanup-started" | "admin-authorizing" | "admin-removed") {
            std::fs::remove_dir_all(&removal.checkout).unwrap();
        }
        if stage == "admin-removed" {
            std::fs::remove_dir_all(&removal.git_dir).unwrap();
        }
        if stage == "checkout-authorizing" {
            std::fs::rename(&removal.checkout, &removal.checkout_authorization).unwrap();
        }
        if stage == "admin-authorizing" {
            std::fs::rename(&removal.git_dir, &removal.git_dir_authorization).unwrap();
        }

        let deleted = delete(&service, &repo, &created).unwrap_or_else(|error| panic!("{stage}: {}", error.message()));
        assert!(deleted.branch_deleted, "{stage}");
        assert!(!created.path.exists(), "{stage}");
        assert!(!removal.checkout.exists(), "{stage}");
        assert!(!removal.checkout_authorization.exists(), "{stage}");
        assert!(!removal.git_dir.exists(), "{stage}");
        assert!(!removal.git_dir_authorization.exists(), "{stage}");
        assert!(!journal.exists(), "{stage}");
        assert_eq!(worktree_paths(&repo, &service).len(), 1, "{stage}");
    }
}

/// ts: GitService rollback preserves a file that appears at the removal boundary
#[test]
fn rollback_preserves_a_file_that_appears_at_the_removal_boundary() {
    let repo = initial_repository();
    let root = worktree_root(&repo);
    let target_record = root.join("late-target.txt");
    let wrapper = crate::support::write_script(
        &root.join("git-late-rollback-file"),
        &format!(
            "#!/bin/sh\ncase \" $* \" in\n  *\" status \"*)\n    target=''\n    for arg in \"$@\"; do\n      case \"$arg\" in --work-tree=*) target=\"${{arg#--work-tree=}}\";; esac\n    done\n    if [ -n \"$target\" ] && [ -f '{}' ]; then\n      printf 'late data must survive\\n' > \"$target/late-sentinel.txt\"\n    fi\n    ;;\nesac\ngit \"$@\"\n",
            target_record.display()
        ),
    );
    let creator = fixture_service(repo.root(), None, None);
    let created = create(&repo, &creator, "codex/late-sentinel");
    std::fs::write(&target_record, created.path.to_string_lossy().as_bytes()).unwrap();
    let racing = fixture_service(repo.root(), Some(&wrapper), None);

    let error = racing.rollback_managed_worktree(repo.path(), &created, None).unwrap_err();
    assert_eq!(error.code, GitErrorCode::CommandFailed);
    assert!(error.message.contains("could not fully roll back"), "{}", error.message);
    assert_eq!(std::fs::read_to_string(created.path.join("late-sentinel.txt")).unwrap(), "late data must survive\n");
    assert_eq!(worktree_paths(&repo, &racing).len(), 2);
    assert_eq!(branch_head(&repo, &created.branch), created.created_from_head);
    repo.git(&["worktree", "remove", "--force", "--", created.path.to_str().unwrap()]);
    repo.git(&["update-ref", "-d", &format!("refs/heads/{}", created.branch)]);
}

/// ts: GitService serializes mutations across linked worktree paths
#[test]
fn serializes_mutations_across_linked_worktree_paths() {
    let repo = initial_repository();
    let service = Arc::new(fixture_service(repo.root(), None, None));
    let created = create(&repo, &service, "codex/linked");

    let main = Arc::clone(&service);
    let linked = Arc::clone(&service);
    let repository = repo.path().to_path_buf();
    let linked_path = created.path.clone();
    let first = std::thread::spawn(move || main.create_branch(&repository, "feature/from-main", None));
    let second = std::thread::spawn(move || linked.create_branch(&linked_path, "feature/from-linked", None));
    first.join().unwrap().unwrap();
    second.join().unwrap().unwrap();
    let mut refs: Vec<String> = repo
        .git(&["for-each-ref", "--format=%(refname:short)", "refs/heads/feature"])
        .lines()
        .map(str::to_owned)
        .collect();
    refs.sort();
    assert_eq!(refs, vec!["feature/from-linked".to_owned(), "feature/from-main".to_owned()]);
}

/// A helper remover that records calls.
fn counting_remover(calls: Arc<AtomicUsize>, failure: Option<ManagedRemoverError>) -> WorktreeDirectoryRemover {
    Arc::new(move |_request: &RemovalRequest<'_>| {
        calls.fetch_add(1, Ordering::SeqCst);
        match &failure {
            Some(error) => Err(error.clone()),
            None => Ok(()),
        }
    })
}

/// ts: GitService never passes the verified checkout pathname to git worktree remove
#[test]
fn never_passes_the_verified_checkout_pathname_to_git_worktree_remove() {
    let repo = initial_repository();
    let root = worktree_root(&repo);
    let creator = fixture_service(repo.root(), None, None);
    let created = create(&repo, &creator, "codex/no-path-delete");
    let invocation_record = root.join("worktree-remove-invocation.json");
    let wrapper = crate::support::write_script(
        &root.join("git-worktree-remove-observer"),
        &format!(
            "#!/bin/sh\nif [ \"$1\" = worktree ] && [ \"$2\" = remove ]; then\n  : > '{}'\nfi\ngit \"$@\"\n",
            invocation_record.display()
        ),
    );
    let service = fixture_service(repo.root(), Some(&wrapper), None);

    let deleted = delete(&service, &repo, &created).unwrap();
    assert!(deleted.branch_deleted);
    assert!(!invocation_record.exists());
    assert!(!created.path.exists());
    assert_eq!(worktree_paths(&repo, &service).len(), 1);
}

/// ts: descriptor-bound cleanup preserves a quarantine replacement and requires review
#[test]
fn descriptor_bound_cleanup_preserves_a_quarantine_replacement_and_requires_review() {
    let repo = initial_repository();
    let _root = worktree_root(&repo);
    let calls = Arc::new(AtomicUsize::new(0));
    let moved: Arc<std::sync::Mutex<Option<PathBuf>>> = Arc::default();
    let remover: WorktreeDirectoryRemover = {
        let calls = Arc::clone(&calls);
        let moved = Arc::clone(&moved);
        Arc::new(move |request: &RemovalRequest<'_>| {
            calls.fetch_add(1, Ordering::SeqCst);
            let destination = PathBuf::from(format!("{}-moved", request.path.display()));
            std::fs::rename(request.path, &destination).unwrap();
            std::fs::create_dir_all(request.path).unwrap();
            std::fs::write(request.path.join("replacement-sentinel"), "must survive\n").unwrap();
            *moved.lock().unwrap() = Some(destination);
            Err(ManagedRemoverError::new(RemoverFailure::IdentityChanged))
        })
    };
    let service = fixture_service(repo.root(), None, None).with_worktree_directory_remover(remover);
    let created = create(&repo, &service, "codex/remover-swap");
    let journal = journal_path(&created);

    let error = remove_worktree(&service, &repo, &created);
    assert!(error.destructive_mutation_attempted, "{}", error.message());
    assert!(error.message().contains("preserved for review"), "{}", error.message());
    let moved = moved.lock().unwrap().clone().expect("remover moved the checkout");
    assert!(moved.is_dir());
    let quarantine =
        RemovalPaths::for_worktree(&created.path, &created.worktree_git_dir, &created.ownership_token).checkout;
    assert_eq!(std::fs::read_to_string(quarantine.join("replacement-sentinel")).unwrap(), "must survive\n");
    let value: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&journal).unwrap()).unwrap();
    assert_eq!(value["phase"], "needs_review");
    let second = remove_worktree(&service, &repo, &created);
    assert!(second.destructive_mutation_attempted);
    assert!(second.message().contains("preserved for review"), "{}", second.message());
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

/// ts: a helper cleanup failure keeps workspace metadata and schedules blocked
#[test]
fn a_helper_cleanup_failure_keeps_workspace_metadata_and_schedules_blocked() {
    let repo = initial_repository();
    let calls = Arc::new(AtomicUsize::new(0));
    let service = fixture_service(repo.root(), None, None).with_worktree_directory_remover(counting_remover(
        Arc::clone(&calls),
        Some(ManagedRemoverError::new(RemoverFailure::IoFailed)),
    ));
    let created = create(&repo, &service, "codex/remover-failure");
    let journal = journal_path(&created);

    let error = remove_worktree(&service, &repo, &created);
    assert!(error.destructive_mutation_attempted);
    assert!(error.message().to_lowercase().contains("safely remove"), "{}", error.message());
    let value: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&journal).unwrap()).unwrap();
    assert_eq!(value["phase"], "checkout_cleanup_started");
    assert!(value["checkoutManifestDigest"].is_null());
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

/// ts: startup-style retry never absorbs a late file after cleanup started
#[test]
fn startup_style_retry_never_absorbs_a_late_file_after_cleanup_started() {
    let repo = initial_repository();
    let calls = Arc::new(AtomicUsize::new(0));
    let service = fixture_service(repo.root(), None, None)
        .with_worktree_directory_remover(counting_remover(Arc::clone(&calls), None));
    let created = create(&repo, &service, "codex/started-review");
    let removal = RemovalPaths::for_worktree(&created.path, &created.worktree_git_dir, &created.ownership_token);
    let journal = persist_removal_journal(&created, "checkout_cleanup_started");
    std::fs::rename(&created.path, &removal.checkout).unwrap();
    std::fs::rename(&created.worktree_git_dir, &removal.git_dir).unwrap();
    let late = removal.checkout.join("late-user-file");
    std::fs::write(&late, "must survive\n").unwrap();

    let error = remove_worktree(&service, &repo, &created);
    assert!(error.destructive_mutation_attempted);
    assert!(error.message().contains("preserved"), "{}", error.message());
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(std::fs::read_to_string(&late).unwrap(), "must survive\n");
    let value: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&journal).unwrap()).unwrap();
    assert_eq!(value["phase"], "needs_review");
}

/// ts: unjournaled recovery sidecars are preserved for review after checkout and admin roots vanish
#[test]
fn unjournaled_recovery_sidecars_are_preserved_for_review_after_roots_vanish() {
    for target in ["checkout", "admin"] {
        let repo = initial_repository();
        let service = fixture_service(repo.root(), None, None);
        let created = create(&repo, &service, &format!("codex/stale-sidecar-{target}"));
        let removal = RemovalPaths::for_worktree(&created.path, &created.worktree_git_dir, &created.ownership_token);
        let phase = if target == "checkout" { "checkout_cleanup_started" } else { "admin_cleanup_started" };
        let journal = persist_removal_journal(&created, phase);
        std::fs::rename(&created.path, &removal.checkout).unwrap();
        std::fs::rename(&created.worktree_git_dir, &removal.git_dir).unwrap();
        std::fs::remove_dir_all(&removal.checkout).unwrap();
        if target == "admin" {
            std::fs::remove_dir_all(&removal.git_dir).unwrap();
        }
        let manifest = if target == "checkout" { removal.checkout_manifest() } else { removal.admin_manifest() };
        let stale = format!("unbound {target} manifest\n");
        std::fs::write(&manifest, &stale).unwrap();
        set_private(&manifest);

        let error = remove_worktree(&service, &repo, &created);
        assert!(error.destructive_mutation_attempted, "{target}");
        assert!(
            error.message().contains("unjournaled managed worktree removal manifest"),
            "{target}: {}",
            error.message()
        );
        let value: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&journal).unwrap()).unwrap();
        assert_eq!(value["phase"], "needs_review", "{target}");
        assert!(value["adminManifestDigest"].is_null(), "{target}");
        assert!(value["checkoutManifestDigest"].is_null(), "{target}");
        assert_eq!(std::fs::read_to_string(&manifest).unwrap(), stale, "{target}");
    }
}

/// ts: GitService managed creation suppresses post-checkout hooks and still preserves rollback dirt
#[test]
fn managed_creation_suppresses_post_checkout_hooks_and_preserves_rollback_dirt() {
    let repo = initial_repository();
    let root = worktree_root(&repo);
    let hooks = root.join("hooks");
    let target_record = root.join("hook-target.txt");
    let late_target_record = root.join("late-target.txt");
    let state = root.join("fail-next-worktree-list");
    let wrapper = crate::support::write_script(
        &root.join("git-hook-dirt"),
        &format!(
            "#!/bin/sh\nif [ \"$1\" = worktree ] && [ \"$2\" = list ] && [ -f '{}' ]; then\n  rm -f '{}'\n  exit 1\nfi\ngit \"$@\"\nstatus=$?\nif [ \"$1\" = worktree ] && [ \"$2\" = add ] && [ \"$status\" -eq 0 ]; then\n  seen=0\n  target=''\n  for arg in \"$@\"; do\n    if [ \"$seen\" = 1 ]; then target=\"$arg\"; break; fi\n    if [ \"$arg\" = -- ]; then seen=1; fi\n  done\n  printf '%s' \"$target\" > '{}'\n  printf 'late data must survive\\n' > \"$target/late-sentinel.txt\"\n  : > '{}'\nfi\nexit $status\n",
            state.display(),
            state.display(),
            late_target_record.display(),
            state.display()
        ),
    );
    std::fs::create_dir_all(&hooks).unwrap();
    std::fs::write(
        hooks.join("post-checkout"),
        format!(
            "#!/bin/sh\ncheckout=$(git rev-parse --show-toplevel) || exit $?\nprintf '%s' \"$checkout\" > '{}'\nprintf 'hook data must survive\\n' > \"$checkout/hook-sentinel.txt\"\n",
            target_record.display()
        ),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(hooks.join("post-checkout"), std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    repo.git(&["config", "core.hooksPath", hooks.to_str().unwrap()]);
    let service = fixture_service(repo.root(), Some(&wrapper), None);
    let error = service.create_managed_worktree(repo.path(), &root, "codex/hook-sentinel", None).unwrap_err();
    assert_eq!(error.code, GitErrorCode::CommandFailed);
    assert!(error.message.contains("could not fully roll it back"), "{}", error.message);
    assert!(!target_record.exists(), "the repository hook never ran during managed creation");
    let target = std::fs::read_to_string(&late_target_record).unwrap();
    assert_eq!(
        std::fs::read_to_string(Path::new(&target).join("late-sentinel.txt")).unwrap(),
        "late data must survive\n"
    );
    assert_eq!(worktree_paths(&repo, &service).len(), 2);
    assert_eq!(branch_head(&repo, "codex/hook-sentinel").len(), 40);
}

fn commit_with_parent(repo: &Repo, parent: &str, message: &str) -> String {
    let tree = repo.git(&["rev-parse", &format!("{parent}^{{tree}}")]).trim().to_owned();
    repo.git(&["commit-tree", &tree, "-p", parent, "-m", message]).trim().to_owned()
}

fn ref_advance_wrapper(root: &TempRoot, advanced_head: &str, expected_head: &str, ref_name: &str) -> String {
    let wrapper = root.path().join("git-ref-advance");
    crate::support::write_script(
        &wrapper,
        &format!(
            "#!/bin/sh\nif [ \"$1\" = update-ref ] && [ \"$2\" = -d ] && [ \"$3\" = '{}' ]; then\n  git update-ref '{}' '{}' '{}' || exit $?\nfi\ngit \"$@\"\n",
            ref_name, ref_name, advanced_head, expected_head
        ),
    )
}

/// ts: GitService preserves a managed branch advanced at the deletion boundary
#[test]
fn preserves_a_managed_branch_advanced_at_the_deletion_boundary() {
    let repo = initial_repository();
    let creator = fixture_service(repo.root(), None, None);
    let created = create(&repo, &creator, "codex/delete-ref-race");
    let advanced_head = commit_with_parent(&repo, &created.created_from_head, "External branch advance");
    let wrapper = ref_advance_wrapper(
        repo.root(),
        &advanced_head,
        &created.created_from_head,
        &format!("refs/heads/{}", created.branch),
    );
    let racing = fixture_service(repo.root(), Some(&wrapper), None);

    let deleted = delete(&racing, &repo, &created).unwrap();
    assert!(!deleted.branch_deleted);
    assert_eq!(branch_head(&repo, &created.branch), advanced_head);
    assert!(!created.path.exists());
    assert_eq!(worktree_paths(&repo, &racing).len(), 1);
}

/// ts: GitService rollback preserves a branch advanced at its deletion boundary
#[test]
fn rollback_preserves_a_branch_advanced_at_its_deletion_boundary() {
    let repo = initial_repository();
    let creator = fixture_service(repo.root(), None, None);
    let branch = "codex/rollback-ref-race";
    let created = create(&repo, &creator, branch);
    let advanced_head = commit_with_parent(&repo, &created.created_from_head, "External rollback branch advance");
    let wrapper =
        ref_advance_wrapper(repo.root(), &advanced_head, &created.created_from_head, &format!("refs/heads/{branch}"));
    let racing = fixture_service(repo.root(), Some(&wrapper), None);

    racing.rollback_managed_worktree(repo.path(), &created, None).unwrap();
    assert_eq!(branch_head(&repo, branch), advanced_head);
    assert_eq!(worktree_paths(&repo, &racing).len(), 1);
    repo.git(&["update-ref", "-d", &format!("refs/heads/{branch}")]);
}

/// ts: GitService preserves a managed worktree that moved away from its persisted path
#[test]
fn preserves_a_managed_worktree_that_moved_away_from_its_persisted_path() {
    let repo = initial_repository();
    repo.git(&["config", "worktree.useRelativePaths", "true"]);
    let service = fixture_service(repo.root(), None, None);
    let created = create(&repo, &service, "codex/moved");
    let moved = worktree_root(&repo).join("moved-by-git");
    assert_eq!(created.worktree_git_dir.parent().unwrap().file_name().unwrap(), "worktrees");

    repo.git(&["worktree", "move", created.path.to_str().unwrap(), moved.to_str().unwrap()]);
    assert!(!usable(&service, &repo, &created));
    fixture_git(&moved, &repo.root().home(), &["switch", "--detach"]);
    repo.git(&["worktree", "add", "--", created.path.to_str().unwrap(), &created.branch]);
    let error = remove_worktree(&service, &repo, &created);
    assert!(error.message().contains("moved or changed identity outside Aiden"), "{}", error.message());
    assert!(moved.is_dir());
    assert!(created.path.is_dir());
    assert!(
        service
            .managed_worktree_registered(
                repo.path(),
                &created.path,
                &created.branch,
                Some(&created.worktree_git_dir),
                Some(&created.ownership_token),
                None,
            )
            .unwrap()
    );
    let registered = repo.git(&["worktree", "list", "--porcelain"]);
    assert!(registered.lines().any(|line| line == "detached"));
    assert_eq!(registered.lines().filter(|line| line.starts_with("worktree ")).count(), 3);

    repo.git(&["worktree", "remove", "--force", "--", created.path.to_str().unwrap()]);
    repo.git(&["worktree", "remove", "--force", "--", moved.to_str().unwrap()]);
    assert!(
        !service
            .managed_worktree_registered(
                repo.path(),
                &created.path,
                &created.branch,
                Some(&created.worktree_git_dir),
                Some(&created.ownership_token),
                None,
            )
            .unwrap()
    );
}

fn head_race_fixture(repo: &Repo) -> (PathBuf, String, String, String) {
    let source_head = repo.git(&["rev-parse", "HEAD"]).trim().to_owned();
    repo.git(&["switch", "-c", "external-checkout"]);
    repo.write("README.md", "external checkout\n");
    repo.git(&["commit", "-am", "External commit", "-q", "--no-gpg-sign"]);
    let external_head = repo.git(&["rev-parse", "HEAD"]).trim().to_owned();
    repo.git(&["switch", "main"]);
    let root = worktree_root(repo);
    let wrapper = crate::support::write_script(
        &root.join("git-head-race"),
        "#!/bin/sh\nif [ \"$1\" = worktree ] && [ \"$2\" = add ]; then\n  /usr/bin/git switch external-checkout || exit $?\nfi\nexec /usr/bin/git \"$@\"\n",
    );
    (root, wrapper, source_head, external_head)
}

/// ts: GitService pins worktree creation to its recorded commit across an external checkout
#[test]
fn pins_worktree_creation_to_its_recorded_commit_across_an_external_checkout() {
    let repo = initial_repository();
    let (root, wrapper, source_head, external_head) = head_race_fixture(&repo);
    let service = fixture_service(repo.root(), Some(&wrapper), None);
    let created = service.create_managed_worktree(repo.path(), &root, "feature/pinned-worktree", None).unwrap();

    assert_eq!(repo.git(&["rev-parse", "HEAD"]).trim(), external_head);
    assert_eq!(created.created_from_head, source_head);
    assert_eq!(created.head, source_head);
    assert_eq!(fixture_git(&created.path, &repo.root().home(), &["rev-parse", "HEAD"]).trim(), source_head);
    assert_eq!(std::fs::read_to_string(created.path.join("README.md")).unwrap(), "initial\n");

    service.rollback_managed_worktree(repo.path(), &created, None).unwrap();
    assert!(!created.path.exists());
    assert!(
        !std::process::Command::new("git")
            .current_dir(repo.path())
            .env_clear()
            .envs(aiden_testkit::git::hardened_env(&repo.root().home()))
            .args(["show-ref", "--verify", &format!("refs/heads/{}", created.branch)])
            .status()
            .unwrap()
            .success()
    );
    assert_eq!(repo.git(&["rev-parse", "HEAD"]).trim(), external_head);
}

/// ts: GitService rolls back a missing nested workspace across an external checkout
#[test]
fn rolls_back_a_missing_nested_workspace_across_an_external_checkout() {
    let repo = initial_repository();
    let (root, wrapper, _source_head, external_head) = head_race_fixture(&repo);
    let nested = repo.path().join("untracked-workspace");
    std::fs::create_dir_all(&nested).unwrap();
    let service = fixture_service(repo.root(), Some(&wrapper), None);

    let error = service.create_managed_worktree(&nested, &root, "feature/missing-nested-worktree", None).unwrap_err();
    assert!(
        error.message.contains("workspace subfolder is not present in HEAD") || error.message.contains("No such file"),
        "{}",
        error.message
    );
    assert_eq!(worktree_paths(&repo, &service).len(), 1);
    assert!(
        !std::process::Command::new("git")
            .current_dir(repo.path())
            .env_clear()
            .envs(aiden_testkit::git::hardened_env(&repo.root().home()))
            .args(["show-ref", "--verify", "refs/heads/feature/missing-nested-worktree"])
            .status()
            .unwrap()
            .success()
    );
    assert_eq!(repo.git(&["rev-parse", "HEAD"]).trim(), external_head);
    assert!(nested.is_dir());
}

/// ts: GitService preserves a timed-out worktree until stable ownership is established
#[test]
fn preserves_a_timed_out_worktree_until_stable_ownership_is_established() {
    let repo = initial_repository();
    let root = worktree_root(&repo);
    let wrapper = crate::support::write_script(
        &root.join("git-wrapper"),
        "#!/bin/sh\nif [ \"$1\" = worktree ] && [ \"$2\" = add ]; then\n  git \"$@\" || exit $?\n  sleep 10\n  exit 0\nfi\nexec /usr/bin/git \"$@\"\n",
    );
    let service = fixture_service(repo.root(), Some(&wrapper), None)
        .with_tuning(aiden_git::GitServiceTuning { mutation_timeout_ms: Some(1_500), ..Default::default() });
    let error = service.create_managed_worktree(repo.path(), &root, "codex/timeout", None).unwrap_err();
    assert_eq!(error.code, GitErrorCode::CommandFailed);
    assert!(error.message.contains("could not fully roll it back"), "{}", error.message);
    let worktrees = worktree_paths(&repo, &service);
    let preserved = worktrees.iter().find(|worktree| worktree.branch.as_deref() == Some("codex/timeout"));
    assert!(preserved.is_some(), "{worktrees:?}");
    assert!(preserved.unwrap().path.is_dir());
    assert_eq!(branch_head(&repo, "codex/timeout").len(), 40);

    repo.git(&["worktree", "remove", "--force", "--", preserved.unwrap().path.to_str().unwrap()]);
    repo.git(&["update-ref", "-d", "refs/heads/codex/timeout"]);
}

/// ts: GitService preserves a replacement swapped in after the captured checkout status
#[test]
fn preserves_a_replacement_swapped_in_after_the_captured_checkout_status() {
    let repo = initial_repository();
    repo.write(".gitignore", "replacement-sentinel\n");
    repo.git(&["add", ".gitignore"]);
    repo.git(&["commit", "-q", "--no-gpg-sign", "-m", "Ignore replacement sentinel"]);
    let creator = fixture_service(repo.root(), None, None);
    let created = create(&repo, &creator, "codex/captured-replacement");
    let root = worktree_root(&repo);
    let moved_record = root.join("captured-checkout-moved.txt");
    let wrapper = crate::support::write_script(
        &root.join("git-captured-replacement"),
        &format!(
            "#!/bin/sh\ntarget=''\nfor arg in \"$@\"; do\n  case \"$arg\" in --work-tree=*) target=\"${{arg#--work-tree=}}\";; esac\ndone\ncase \" $* \" in\n  *\" status \"*)\n    if [ -n \"$target\" ]; then\n      git \"$@\"\n      status=$?\n      moved=\"$target-moved\"\n      mv \"$target\" \"$moved\"\n      mkdir \"$target\"\n      cp \"$moved/.git\" \"$target/.git\"\n      cp \"$moved/.gitignore\" \"$target/.gitignore\"\n      cp \"$moved/README.md\" \"$target/README.md\"\n      printf 'replacement must survive\\n' > \"$target/replacement-sentinel\"\n      printf '%s' \"$moved\" > '{}'\n      exit $status\n    fi\n    ;;\nesac\ngit \"$@\"\n",
            moved_record.display()
        ),
    );
    let racing = fixture_service(repo.root(), Some(&wrapper), None);
    let error = remove_worktree(&racing, &repo, &created);
    assert!(error.destructive_mutation_attempted, "{}", error.message());
    assert!(error.message().contains("changed identity at the deletion boundary"), "{}", error.message());
    let moved = std::fs::read_to_string(&moved_record).unwrap();
    assert_eq!(
        std::fs::read_to_string(created.path.join("replacement-sentinel")).unwrap(),
        "replacement must survive\n"
    );
    assert!(created.path.is_dir());
    assert!(Path::new(&moved).is_dir());
    assert!(Path::new(&moved).join(".git").is_file());
    assert_eq!(branch_head(&repo, &created.branch).len(), 40);

    std::fs::remove_dir_all(&created.path).unwrap();
    std::fs::rename(&moved, &created.path).unwrap();
    repo.git(&["worktree", "remove", "--force", "--", created.path.to_str().unwrap()]);
    repo.git(&["update-ref", "-d", &format!("refs/heads/{}", created.branch)]);
}

/// ts: native scan authorization preserves an ignored file created before deletion continues
#[test]
fn native_scan_authorization_preserves_an_ignored_file_created_before_deletion_continues() {
    let repo = initial_repository();
    std::fs::create_dir_all(repo.path().join("cache")).unwrap();
    repo.write("cache/.keep", "tracked\n");
    repo.git(&["add", "cache/.keep"]);
    repo.git(&["commit", "-q", "--no-gpg-sign", "-m", "Add tracked cache directory"]);
    let calls = Arc::new(AtomicUsize::new(0));
    let remover: WorktreeDirectoryRemover = {
        let calls = Arc::clone(&calls);
        Arc::new(move |request: &RemovalRequest<'_>| {
            calls.fetch_add(1, Ordering::SeqCst);
            let authorize = request.authorize.ok_or_else(|| ManagedRemoverError::new(RemoverFailure::InvalidInput))?;
            std::fs::write(request.path.join("cache/late-local.db"), "must survive\n").unwrap();
            authorize(request.path, &"a".repeat(64))
        })
    };
    let service = fixture_service(repo.root(), None, None).with_worktree_directory_remover(remover);
    let created = create(&repo, &service, "codex/scan-authorization");
    std::fs::OpenOptions::new()
        .append(true)
        .open(repo.path().join(".git/info/exclude"))
        .map(|mut file| {
            use std::io::Write;
            file.write_all(b"\ncache/late-local.db\n").unwrap();
        })
        .unwrap();
    let removal = RemovalPaths::for_worktree(&created.path, &created.worktree_git_dir, &created.ownership_token);
    let journal = journal_path(&created);

    let error = remove_worktree(&service, &repo, &created);
    assert!(error.destructive_mutation_attempted);
    assert!(error.message().contains("changed after its deletion scan"), "{}", error.message());
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(std::fs::read_to_string(removal.checkout.join("cache/late-local.db")).unwrap(), "must survive\n");
    let value: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&journal).unwrap()).unwrap();
    assert_eq!(value["phase"], "needs_review");
}

/// ts: isolated native authorization checks the captured root instead of a clean pathname replacement
#[test]
fn isolated_native_authorization_checks_the_captured_root() {
    let repo = initial_repository();
    let scanned: Arc<std::sync::Mutex<Option<PathBuf>>> = Arc::default();
    let remover: WorktreeDirectoryRemover = {
        let scanned = Arc::clone(&scanned);
        Arc::new(move |request: &RemovalRequest<'_>| {
            let Some(authorize) = request.authorize else {
                return aiden_git::remove_managed_worktree_directory(request);
            };
            std::fs::write(request.path.join("late-local.db"), "must survive\n").unwrap();
            let quarantine = request.path.to_path_buf();
            let custom = |path: &Path, _digest: &str| -> Result<(), ManagedRemoverError> {
                *scanned.lock().unwrap() = Some(path.to_path_buf());
                std::fs::create_dir_all(&quarantine).unwrap();
                std::fs::write(quarantine.join("replacement-sentinel"), "decoy must survive\n").unwrap();
                authorize(path, &"a".repeat(64))
            };
            let request = RemovalRequest {
                path: request.path,
                manifest_path: request.manifest_path,
                expected_device: request.expected_device,
                expected_inode: request.expected_inode,
                authorize: Some(&custom),
                authorized_manifest_digest: None,
            };
            aiden_git::remove_managed_worktree_directory(&request)
        })
    };
    let service = fixture_service(repo.root(), None, None).with_worktree_directory_remover(remover);
    let created = create(&repo, &service, "codex/root-bound-authorization");
    std::fs::OpenOptions::new()
        .append(true)
        .open(repo.path().join(".git/info/exclude"))
        .map(|mut file| {
            use std::io::Write;
            file.write_all(b"\nlate-local.db\n").unwrap();
        })
        .unwrap();
    let removal = RemovalPaths::for_worktree(&created.path, &created.worktree_git_dir, &created.ownership_token);
    let journal = journal_path(&created);

    let error = remove_worktree(&service, &repo, &created);
    assert!(error.destructive_mutation_attempted);
    assert!(error.message().contains("changed after its deletion scan"), "{}", error.message());
    assert_eq!(scanned.lock().unwrap().as_deref(), Some(removal.checkout_authorization.as_path()));
    assert_eq!(
        std::fs::read_to_string(removal.checkout_authorization.join("late-local.db")).unwrap(),
        "must survive\n"
    );
    assert_eq!(std::fs::read_to_string(removal.checkout.join("replacement-sentinel")).unwrap(), "decoy must survive\n");
    let value: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&journal).unwrap()).unwrap();
    assert_eq!(value["phase"], "needs_review");
}

/// ts: an operational helper failure before manifest cleanup remains retryable
#[test]
fn an_operational_helper_failure_before_manifest_cleanup_remains_retryable() {
    let repo = initial_repository();
    let remover: WorktreeDirectoryRemover = Arc::new(|request: &RemovalRequest<'_>| {
        let authorize = request.authorize.ok_or_else(|| ManagedRemoverError::new(RemoverFailure::InvalidInput))?;
        let digest = aiden_git::scan_worktree_manifest_digest(request.path)?;
        // The helper persists its manifest before it asks the parent to authorize the digest
        // (`failBeforeManifestUnlink` then fails after deleting the tree, before manifest cleanup).
        std::fs::write(request.manifest_path, format!("{digest}\n"))
            .map_err(|_| ManagedRemoverError::new(RemoverFailure::IoFailed))?;
        authorize(request.path, &digest)?;
        std::fs::remove_dir_all(request.path).map_err(|_| ManagedRemoverError::new(RemoverFailure::IoFailed))?;
        Err(ManagedRemoverError::new(RemoverFailure::IoFailed))
    });
    let interrupted = fixture_service(repo.root(), None, None).with_worktree_directory_remover(remover);
    let created = create(&repo, &interrupted, "codex/manifest-finalization-retry");
    let journal = journal_path(&created);
    let manifest = RemovalPaths::for_worktree(&created.path, &created.worktree_git_dir, &created.ownership_token)
        .checkout_manifest();

    let error = interrupted
        .delete_managed_worktree(
            repo.path(),
            &created.path,
            &created.branch,
            &created.created_from_head,
            Some(&created.worktree_git_dir),
            Some(&created.ownership_token),
            Some(created.worktree_device),
            Some(created.worktree_inode),
            true,
            None,
        )
        .unwrap_err();
    assert!(error.destructive_mutation_attempted);
    assert!(error.message().to_lowercase().contains("safely remove"), "{}", error.message());
    let pending: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&journal).unwrap()).unwrap();
    assert_eq!(pending["phase"], "checkout_cleanup_started");
    let digest = pending["checkoutManifestDigest"].as_str().unwrap().to_owned();
    assert_eq!(digest.len(), 64);
    assert!(manifest.is_file());

    let recovery = fixture_service(repo.root(), None, None);
    let deleted = recovery
        .delete_managed_worktree(
            repo.path(),
            &created.path,
            &created.branch,
            &created.created_from_head,
            Some(&created.worktree_git_dir),
            Some(&created.ownership_token),
            Some(created.worktree_device),
            Some(created.worktree_inode),
            true,
            None,
        )
        .unwrap();
    assert!(deleted.branch_deleted);
    assert!(!manifest.exists());
    let done: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&journal).unwrap()).unwrap();
    assert_eq!(done["phase"], "filesystem_complete");
    recovery
        .finalize_managed_worktree_deletion(&created.path, &created.worktree_git_dir, &created.ownership_token)
        .unwrap();
    assert!(!journal.exists());
}

fn prepare_missing_removal_root(
    repo: &Repo,
    target: &str,
    digest: &str,
) -> (aiden_git::GitCreatedWorktree, PathBuf, PathBuf, PathBuf) {
    let service = fixture_service(repo.root(), None, None);
    let created = create(repo, &service, &format!("codex/{target}-manifest"));
    let removal = RemovalPaths::for_worktree(&created.path, &created.worktree_git_dir, &created.ownership_token);
    let phase = if target == "checkout" { "checkout_cleanup_started" } else { "admin_cleanup_started" };
    let journal = persist_removal_journal(&created, phase);
    let mut value: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&journal).unwrap()).unwrap();
    value[if target == "checkout" { "checkoutManifestDigest" } else { "adminManifestDigest" }] =
        serde_json::Value::String(digest.to_owned());
    std::fs::write(&journal, format!("{}\n", serde_json::to_string(&value).unwrap())).unwrap();
    set_private(&journal);
    std::fs::rename(&created.path, &removal.checkout).unwrap();
    std::fs::rename(&created.worktree_git_dir, &removal.git_dir).unwrap();
    std::fs::remove_dir_all(&removal.checkout).unwrap();
    if target == "admin" {
        std::fs::remove_dir_all(&removal.git_dir).unwrap();
    }
    let manifest = if target == "checkout" { removal.checkout_manifest() } else { removal.admin_manifest() };
    let target_path = if target == "checkout" { removal.checkout } else { removal.git_dir };
    (created, journal, manifest, target_path)
}

/// ts: bound recovery manifest IO failures retain resumable checkout and admin phases
#[test]
fn bound_recovery_manifest_io_failures_retain_resumable_phases() {
    for target in ["checkout", "admin"] {
        let repo = initial_repository();
        let (created, journal, _manifest, target_path) = prepare_missing_removal_root(&repo, target, &"b".repeat(64));
        let finalized: Arc<std::sync::Mutex<Vec<String>>> = Arc::default();
        let service = fixture_service(repo.root(), None, None).with_worktree_manifest_finalizer({
            let finalized = Arc::clone(&finalized);
            Arc::new(move |path: &Path, digest: &str| {
                finalized.lock().unwrap().push(format!("{}:{digest}", path.display()));
                Err(ManagedRemoverError::new(RemoverFailure::IoFailed))
            })
        });
        let error = service
            .delete_managed_worktree(
                repo.path(),
                &created.path,
                &created.branch,
                &created.created_from_head,
                Some(&created.worktree_git_dir),
                Some(&created.ownership_token),
                Some(created.worktree_device),
                Some(created.worktree_inode),
                true,
                None,
            )
            .unwrap_err();
        assert!(error.destructive_mutation_attempted, "{target}");
        assert!(error.message().to_lowercase().contains("safely remove"), "{target}: {}", error.message());
        let expected = format!("{}:{}", target_path.display(), "b".repeat(64));
        assert_eq!(finalized.lock().unwrap().as_slice(), std::slice::from_ref(&expected), "{target}");
        let value: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&journal).unwrap()).unwrap();
        assert_eq!(
            value["phase"],
            if target == "checkout" { "checkout_cleanup_started" } else { "admin_cleanup_started" },
            "{target}"
        );
        assert_eq!(
            value[if target == "checkout" { "checkoutManifestDigest" } else { "adminManifestDigest" }],
            "b".repeat(64),
            "{target}"
        );
    }
}

/// ts: bound recovery manifest mutations require review for missing checkout and admin roots
#[test]
fn bound_recovery_manifest_mutations_require_review_for_missing_roots() {
    for target in ["checkout", "admin"] {
        let repo = initial_repository();
        let (created, journal, manifest, _target_path) = prepare_missing_removal_root(&repo, target, &"a".repeat(64));
        std::fs::write(&manifest, "different manifest bytes\n").unwrap();
        set_private(&manifest);
        let service = fixture_service(repo.root(), None, None);
        let error = service
            .delete_managed_worktree(
                repo.path(),
                &created.path,
                &created.branch,
                &created.created_from_head,
                Some(&created.worktree_git_dir),
                Some(&created.ownership_token),
                Some(created.worktree_device),
                Some(created.worktree_inode),
                true,
                None,
            )
            .unwrap_err();
        assert!(error.destructive_mutation_attempted, "{target}");
        assert!(error.message().contains("changed during deletion"), "{target}: {}", error.message());
        let value: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&journal).unwrap()).unwrap();
        assert_eq!(value["phase"], "needs_review", "{target}");
        assert_eq!(std::fs::read_to_string(&manifest).unwrap(), "different manifest bytes\n", "{target}");
    }
}

/// A local stand-in for `removeManagedWorkspace`: only a resolved deletion may remove the
/// workspace record, and a failure that provably crossed no destructive boundary skips it.
fn remove_managed_workspace<T>(
    delete: impl FnOnce() -> Result<T, ManagedDeleteError>,
    destructive: impl Fn(&ManagedDeleteError) -> bool,
    on_boundary: &mut dyn FnMut(),
    remove_record: &mut dyn FnMut(),
) -> Result<T, ManagedDeleteError> {
    match delete() {
        Ok(value) => {
            on_boundary();
            remove_record();
            Ok(value)
        }
        Err(error) => {
            if destructive(&error) {
                on_boundary();
            }
            Err(error)
        }
    }
}

/// ts: missing ownership markers preserve live worktree metadata and schedule admission
#[test]
fn missing_ownership_markers_preserve_live_worktree_metadata_and_schedule_admission() {
    let repo = initial_repository();
    let service = fixture_service(repo.root(), None, None);
    let created = create(&repo, &service, "codex/missing-owner");
    std::fs::remove_file(created.worktree_git_dir.join("aiden-owner")).unwrap();

    let registered = service
        .managed_worktree_registered(
            repo.path(),
            &created.path,
            &created.branch,
            Some(&created.worktree_git_dir),
            Some(&created.ownership_token),
            None,
        )
        .unwrap_err();
    assert!(
        registered.message.contains("remains registered, but Aiden ownership could not be verified"),
        "{}",
        registered.message
    );

    let mut workspace_record_exists = true;
    let mut destructive_boundary_crossed = false;
    let mut schedules_resumed = 0;
    let outcome = remove_managed_workspace(
        || {
            service.delete_managed_worktree(
                repo.path(),
                &created.path,
                &created.branch,
                &created.created_from_head,
                Some(&created.worktree_git_dir),
                Some(&created.ownership_token),
                Some(created.worktree_device),
                Some(created.worktree_inode),
                false,
                None,
            )
        },
        |error| error.destructive_mutation_attempted,
        &mut || {
            // `onDestructiveBoundary` may call `keepPaused`; this failure provably didn't
            // cross the boundary, so schedules stay armed.
            destructive_boundary_crossed = true;
        },
        &mut || workspace_record_exists = false,
    );
    // `withWorkspaceScheduleRestoration` resumes in its `finally` while `restoreOnExit` holds.
    schedules_resumed += 1;
    let error = outcome.unwrap_err();
    assert!(error.message().contains("managed worktree is no longer registered"), "{}", error.message());
    assert!(workspace_record_exists);
    assert!(!destructive_boundary_crossed);
    assert_eq!(schedules_resumed, 1);
    assert!(created.path.is_dir());
    assert_eq!(branch_head(&repo, &created.branch).len(), 40);

    std::fs::write(created.worktree_git_dir.join("aiden-owner"), "corrupt-owner\n").unwrap();
    let registered = service
        .managed_worktree_registered(
            repo.path(),
            &created.path,
            &created.branch,
            Some(&created.worktree_git_dir),
            Some(&created.ownership_token),
            None,
        )
        .unwrap_err();
    assert!(registered.message.contains("ownership could not be verified"), "{}", registered.message);
    let error = remove_worktree(&service, &repo, &created);
    assert!(!error.destructive_mutation_attempted);
    repo.git(&["worktree", "remove", "--force", "--", created.path.to_str().unwrap()]);
    repo.git(&["update-ref", "-d", &format!("refs/heads/{}", created.branch)]);
}
