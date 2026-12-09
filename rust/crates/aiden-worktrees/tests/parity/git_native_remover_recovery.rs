//! port-of: main/services/git.test.ts
//!
//! The two `git.test.ts` cases that run the real `aiden-worktree-remover` helper and SIGKILL it at
//! a test pause. The helper is ported in `aiden_worktrees::remover` (in process); its test pauses
//! are `remover::native::with_pauses`, and `PauseAction::Kill` stops it exactly where the TS test
//! kills the helper process: no restoration, the manifest and journal left as they are. The
//! service under test is `aiden_git::GitService` with the production remover installed by
//! `aiden_worktrees::git_remover::with_native_remover` (Electron's `GitService` defaults); these
//! cases live here because `aiden-git` cannot depend on this crate.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use aiden_core::{EnvSnapshot, SystemClock};
use aiden_git::managed::{ManagedRemoverError, RemovalPaths, RemovalRequest, RemoverFailure};
use aiden_git::{ExecPlatform, GitCreatedWorktree, GitExecutableResolver, GitService, GitServiceOptions};
use aiden_worktrees::git_remover::{remove_directory, with_native_remover};
use aiden_worktrees::remover::native::{PauseAction, with_pauses};
use aiden_worktrees::{
    ManagedWorktreeDeletionRecovery, RecoveryWorkspace, reconcile_pending_managed_worktree_deletions,
};
use serde_json::Value;

fn hardened_env(home: &Path) -> Vec<(String, String)> {
    vec![
        ("PATH".into(), "/usr/bin:/bin:/usr/local/bin:/opt/homebrew/bin".into()),
        ("HOME".into(), home.display().to_string()),
        ("GIT_CONFIG_NOSYSTEM".into(), "1".into()),
        ("GIT_CONFIG_GLOBAL".into(), "/dev/null".into()),
        ("GIT_TERMINAL_PROMPT".into(), "0".into()),
        ("GIT_AUTHOR_NAME".into(), "Aiden Test".into()),
        ("GIT_AUTHOR_EMAIL".into(), "aiden@example.test".into()),
        ("GIT_COMMITTER_NAME".into(), "Aiden Test".into()),
        ("GIT_COMMITTER_EMAIL".into(), "aiden@example.test".into()),
        ("LC_ALL".into(), "C".into()),
    ]
}

struct Fixture {
    _temp: tempfile::TempDir,
    home: PathBuf,
    repository: PathBuf,
    root: PathBuf,
}

impl Fixture {
    fn git(&self, args: &[&str]) -> String {
        let output = Command::new("git")
            .args(args)
            .current_dir(&self.repository)
            .env_clear()
            .envs(hardened_env(&self.home))
            .output()
            .expect("git runs");
        assert!(output.status.success(), "git {args:?} failed: {}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    }

    fn commit(&self, files: &[(&str, &str)], message: &str) {
        for (name, contents) in files {
            std::fs::write(self.repository.join(name), contents).unwrap();
            self.git(&["add", name]);
        }
        self.git(&["-c", "core.hooksPath=/dev/null", "commit", "-q", "--no-gpg-sign", "-m", message]);
    }

    /// `new GitService({ cacheTtlMs: 0, ... })` with Electron's default remover.
    fn service(&self) -> GitService {
        let clock: Arc<dyn aiden_core::Clock> = Arc::new(SystemClock::new());
        let service = GitService::new(GitServiceOptions {
            git_binary: None,
            max_buffer_bytes: None,
            read_timeout_ms: None,
            env: EnvSnapshot::from_pairs(hardened_env(&self.home)),
            platform: ExecPlatform::current(),
            resolver: Arc::new(GitExecutableResolver::system(Arc::clone(&clock))),
            clock,
        })
        .with_tuning(aiden_git::GitServiceTuning { cache_ttl_ms: Some(0), ..aiden_git::GitServiceTuning::default() });
        with_native_remover(service)
    }
}

/// `createRepository(t)` and `temporaryDirectory(t)`.
fn fixture() -> Fixture {
    let temp = tempfile::Builder::new().prefix("aiden-native-remover-").tempdir().unwrap();
    let base = std::fs::canonicalize(temp.path()).unwrap();
    let home = base.join("home");
    let repository = base.join("repository");
    let root = base.join("worktrees");
    for dir in [&home, &repository, &root] {
        std::fs::create_dir(dir).unwrap();
    }
    let fixture = Fixture { _temp: temp, home, repository, root };
    fixture.git(&["init", "-q", "--initial-branch=main"]);
    fixture.commit(&[("README.md", "initial\n")], "Initial commit");
    fixture
}

fn delete(service: &GitService, fixture: &Fixture, created: &GitCreatedWorktree) -> Result<(), String> {
    service
        .delete_managed_worktree(
            &fixture.repository,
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
        .map(|_| ())
        .map_err(|error| error.message().to_owned())
}

fn journal(path: &Path) -> Value {
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

/// The recovery dependencies the TS test passes to `reconcilePendingManagedWorktreeDeletions`.
struct Recovery<'a> {
    fixture: &'a Fixture,
    service: &'a GitService,
    created: &'a GitCreatedWorktree,
    records: Vec<RecoveryWorkspace>,
    schedules_blocked: bool,
    order: Vec<&'static str>,
}

impl ManagedWorktreeDeletionRecovery for Recovery<'_> {
    fn list_workspaces(&mut self) -> Result<Vec<RecoveryWorkspace>, String> {
        Ok(self.records.clone())
    }
    fn deletion_pending(&mut self, _workspace: &RecoveryWorkspace) -> Result<bool, String> {
        self.service
            .managed_worktree_deletion_pending(
                &self.created.path,
                &self.created.worktree_git_dir,
                &self.created.ownership_token,
            )
            .map_err(|error| error.message)
    }
    fn block_workspace(&mut self, _workspace_id: &str) -> Result<(), String> {
        self.schedules_blocked = true;
        self.order.push("blocked");
        Ok(())
    }
    fn delete_worktree(&mut self, _workspace: &RecoveryWorkspace) -> Result<(), String> {
        assert!(self.schedules_blocked);
        self.order.push("filesystem");
        delete(self.service, self.fixture, self.created)
    }
    fn remove_workspace_record(&mut self, _workspace_id: &str) -> Result<(), String> {
        assert!(self.schedules_blocked);
        self.order.push("metadata");
        self.records.clear();
        Ok(())
    }
    fn finalize_deletion(&mut self, _workspace: &RecoveryWorkspace) -> Result<(), String> {
        assert!(self.schedules_blocked);
        self.order.push("journal");
        self.service
            .finalize_managed_worktree_deletion(
                &self.created.path,
                &self.created.worktree_git_dir,
                &self.created.ownership_token,
            )
            .map_err(|error| error.message)
    }
    fn finalize_orphaned_deletions(&mut self, referenced: &BTreeSet<String>) -> Result<(), String> {
        let referenced: Vec<String> = referenced.iter().cloned().collect();
        self.service
            .finalize_orphaned_managed_worktree_deletion_journals(&self.fixture.root, &referenced)
            .map(|_| ())
            .map_err(|error| error.message)
    }
    fn on_error(&mut self, _workspace_id: &str, error: &str) {
        panic!("recovery reported an error: {error}");
    }
}

/// ts: startup reconciliation resumes a real helper killed after its first tracked unlink
#[test]
fn startup_reconciliation_resumes_a_real_helper_killed_after_its_first_tracked_unlink() {
    let fixture = fixture();
    fixture.commit(
        &[("a-crash-recovery.txt", "first\n"), ("z-crash-recovery.txt", "second\n")],
        "Add crash recovery fixtures",
    );
    let interrupted = fixture.service();
    let created = interrupted
        .create_managed_worktree(&fixture.repository, &fixture.root, "codex/partial-native-cleanup-recovery", None)
        .unwrap();
    let removal = RemovalPaths::for_worktree(&created.path, &created.worktree_git_dir, &created.ownership_token);
    let journal_path = created.path.parent().unwrap().join(format!(".aiden-removing-{}.json", created.ownership_token));
    let checkout_authorization =
        created.path.parent().unwrap().join(format!(".aiden-authorizing-{}", created.ownership_token));
    assert_eq!(removal.journal, journal_path);

    // The helper is killed right after it unlinks its first tracked entry.
    let _ignored = with_pauses(
        |pause, entry| {
            if pause == "AIDEN_REMOVER_TEST_PAUSE_AFTER_UNLINK" && entry == "a-crash-recovery.txt" {
                PauseAction::Kill
            } else {
                PauseAction::Continue
            }
        },
        || delete(&interrupted, &fixture, &created),
    );
    assert!(!checkout_authorization.join("a-crash-recovery.txt").exists(), "the first tracked entry is unlinked");
    assert_eq!(std::fs::read_to_string(checkout_authorization.join("z-crash-recovery.txt")).unwrap(), "second\n");
    let interrupted_journal = journal(&journal_path);
    assert_eq!(interrupted_journal["phase"], "checkout_cleanup_started");
    let digest = interrupted_journal["checkoutManifestDigest"].as_str().unwrap();
    assert!(digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()));

    let recovery_service = fixture.service();
    let mut recovery = Recovery {
        fixture: &fixture,
        service: &recovery_service,
        created: &created,
        records: vec![RecoveryWorkspace {
            id: "partial-cleanup".to_owned(),
            ownership_token: Some(created.ownership_token.clone()),
        }],
        schedules_blocked: true,
        order: Vec::new(),
    };
    reconcile_pending_managed_worktree_deletions(&mut recovery).unwrap();

    assert_eq!(recovery.order, ["blocked", "filesystem", "metadata", "journal"]);
    assert!(recovery.schedules_blocked);
    assert!(recovery.records.is_empty());
    assert!(!created.path.exists());
    assert!(!checkout_authorization.exists());
    assert!(!journal_path.exists());
    assert_eq!(recovery_service.worktrees(&fixture.repository, None).unwrap().len(), 1);
}

/// ts: recovery never rebinds an unjournaled helper manifest after preflight
#[test]
fn recovery_never_rebinds_an_unjournaled_helper_manifest_after_preflight() {
    let fixture = fixture();
    fixture.commit(&[(".gitignore", "late-local.db\n")], "Ignore local recovery fixture");
    let interrupted = fixture.service();
    let created = interrupted
        .create_managed_worktree(&fixture.repository, &fixture.root, "codex/unbound-manifest-recovery", None)
        .unwrap();
    let parent = created.path.parent().unwrap().to_path_buf();
    let journal_path = parent.join(format!(".aiden-removing-{}.json", created.ownership_token));
    let authorization_path = parent.join(format!(".aiden-authorizing-{}", created.ownership_token));
    let quarantine_path = parent.join(format!(".aiden-removing-{}", created.ownership_token));
    let manifest_path = parent.join(format!(".aiden-removal-manifest-{}", created.ownership_token));

    // The helper is killed after its scan, before the parent authorized the manifest.
    let _ignored = with_pauses(
        |pause, _| {
            if pause == "AIDEN_REMOVER_TEST_PAUSE_AFTER_SCAN" { PauseAction::Kill } else { PauseAction::Continue }
        },
        || delete(&interrupted, &fixture, &created),
    );
    let pre_authorization = journal(&journal_path);
    assert_eq!(pre_authorization["phase"], "checkout_cleanup_started");
    assert_eq!(pre_authorization["checkoutManifestDigest"], Value::Null);
    assert!(std::fs::symlink_metadata(&manifest_path).unwrap().file_type().is_file());

    let injected = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let recovery_service = {
        let injected = Arc::clone(&injected);
        let manifest_path = manifest_path.clone();
        fixture.service().with_worktree_directory_remover(Arc::new(
            move |request: &RemovalRequest<'_>| -> Result<(), ManagedRemoverError> {
                if request.authorize.is_none() {
                    return remove_directory(request);
                }
                assert_eq!(request.authorized_manifest_digest, None);
                injected.store(true, std::sync::atomic::Ordering::SeqCst);
                write_private(&manifest_path, "attacker-controlled stale manifest\n");
                std::fs::write(request.path.join("late-local.db"), "must survive\n")
                    .map_err(|_| ManagedRemoverError::new(RemoverFailure::IoFailed))?;
                remove_directory(request)
            },
        ))
    };

    let error = recovery_service
        .delete_managed_worktree(
            &fixture.repository,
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
    assert!(error.message().contains("changed after its deletion scan"), "{}", error.message());

    assert!(injected.load(std::sync::atomic::Ordering::SeqCst));
    let preserved_root = if quarantine_path.exists() { quarantine_path } else { authorization_path };
    assert_eq!(std::fs::read_to_string(preserved_root.join("late-local.db")).unwrap(), "must survive\n");
    let failed = journal(&journal_path);
    assert_eq!(failed["phase"], "needs_review");
    assert_eq!(failed["checkoutManifestDigest"], Value::Null);
}

fn write_private(path: &Path, contents: &str) {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(path).unwrap();
    file.write_all(contents.as_bytes()).unwrap();
}
