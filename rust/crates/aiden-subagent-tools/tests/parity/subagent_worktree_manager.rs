//! port-of: main/services/subagents/subagent-worktree-and-hybrid-approvals.test.ts
//!
//! The real-Git `createSubagentWorktreeManager` cases, over
//! [`aiden_subagent_tools::worktree_manager::SubagentWorktreeManager`] and temporary repositories,
//! plus the D4 policy matrix, protected paths, D3 hybrid grants, and the background-runtime and
//! foreground-supervisor isolation cases (all over production tools-crate code). The request
//! parser, summary parser, and needs-attention cases live in
//! `rust/crates/aiden-subagents/tests/parity/subagent_worktree_and_hybrid_approvals.rs`.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use aiden_core::{EnvSnapshot, SystemClock};
use aiden_git::{ExecPlatform, GitExecutableResolver, GitService, GitServiceOptions};
use aiden_subagent_tools::worktree_manager::{SubagentWorktreeManager, SubagentWorktreeManagerDeps};
use aiden_subagents::management_v2::parse_subagent_worktree_summary;
use aiden_subagents::wire::SubagentWorktreeDisposition;

fn hardened_env(home: &Path) -> Vec<(String, String)> {
    vec![
        ("PATH".into(), "/usr/bin:/bin:/usr/local/bin:/opt/homebrew/bin".into()),
        ("HOME".into(), home.display().to_string()),
        ("GIT_CONFIG_NOSYSTEM".into(), "1".into()),
        ("GIT_CONFIG_GLOBAL".into(), "/dev/null".into()),
        ("GIT_TERMINAL_PROMPT".into(), "0".into()),
        ("GIT_AUTHOR_NAME".into(), "Aiden Test".into()),
        ("GIT_AUTHOR_EMAIL".into(), "test@aiden.local".into()),
        ("GIT_COMMITTER_NAME".into(), "Aiden Test".into()),
        ("GIT_COMMITTER_EMAIL".into(), "test@aiden.local".into()),
        ("LC_ALL".into(), "C".into()),
    ]
}

/// `createTempGitRepo()`.
struct TempGitRepo {
    _temp: tempfile::TempDir,
    home: PathBuf,
    repo_dir: PathBuf,
    registry_dir: PathBuf,
    worktrees_root: PathBuf,
    workspace_id: &'static str,
}

impl TempGitRepo {
    fn new() -> Self {
        let temp = tempfile::Builder::new().prefix("aiden-subagent-wt-").tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let home = root.join("home");
        let repo_dir = root.join("repo");
        let registry_dir = root.join("registry");
        let worktrees_root = root.join("worktrees");
        for dir in [&home, &repo_dir, &registry_dir, &worktrees_root] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let env = Self { _temp: temp, home, repo_dir, registry_dir, worktrees_root, workspace_id: "ws-wt-1" };
        env.git(&env.repo_dir, &["init", "-q", "-b", "main"]);
        std::fs::write(env.repo_dir.join("README.md"), "hello\n").unwrap();
        std::fs::write(env.repo_dir.join(".worktreeinclude"), "local.env\n").unwrap();
        std::fs::write(env.repo_dir.join("local.env"), "SECRET_FIXTURE=1\n").unwrap();
        std::fs::write(env.repo_dir.join(".gitignore"), "local.env\n").unwrap();
        env.git(&env.repo_dir, &["add", "README.md", ".worktreeinclude", ".gitignore"]);
        env.git(&env.repo_dir, &["commit", "-q", "-m", "initial commit"]);
        env
    }

    /// `runGit(cwd, args)`.
    fn git(&self, cwd: &Path, args: &[&str]) -> String {
        let output = Command::new("git")
            .args(args)
            .current_dir(cwd)
            .env_clear()
            .envs(hardened_env(&self.home))
            .output()
            .expect("git runs");
        assert!(output.status.success(), "git {args:?} failed: {}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    }

    fn service(&self) -> Arc<GitService> {
        let clock: Arc<dyn aiden_core::Clock> = Arc::new(SystemClock::new());
        Arc::new(
            GitService::new(GitServiceOptions {
                git_binary: None,
                max_buffer_bytes: None,
                read_timeout_ms: None,
                env: EnvSnapshot::from_pairs(hardened_env(&self.home)),
                platform: ExecPlatform::current(),
                resolver: Arc::new(GitExecutableResolver::system(Arc::clone(&clock))),
                clock,
            })
            .with_tuning(aiden_git::GitServiceTuning {
                cache_ttl_ms: Some(0),
                ..aiden_git::GitServiceTuning::default()
            }),
        )
    }

    fn deps(&self) -> SubagentWorktreeManagerDeps {
        let mut deps = SubagentWorktreeManagerDeps::new(
            self.service(),
            self.worktrees_root.clone(),
            self.registry_dir.clone(),
            Arc::new(|| 1_000),
            Some("/usr/bin:/bin:/usr/local/bin:/opt/homebrew/bin".to_owned()),
        );
        // A temp volume on a full CI disk must not fail the lifecycle under test.
        deps.check_capacity = false;
        deps
    }

    /// `createSubagentWorktreeManager({ resolveRegistryDirectory, resolveWorktreeRoot })`.
    fn manager(&self) -> SubagentWorktreeManager {
        SubagentWorktreeManager::new(self.deps())
    }

    fn registry(&self) -> PathBuf {
        self.registry_dir.join("subagent-worktrees.json")
    }
}

fn exists(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok()
}

/// ts: real Git worktree lifecycle: clean auto-remove, dirty/committed preservation across restart, confirmed discard, rollback, and chat-deletion tombstones
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_git_worktree_lifecycle_clean_auto_remove_dirty_committed_preservation_across_restart_confirmed_discard_rollback_and_chat_deletion_tombstones()
 {
    let env = TempGitRepo::new();
    let manager = env.manager();
    let ws = env.workspace_id;

    // 1. Clean run: allocated -> .worktreeinclude provisioned -> 0o600 metadata -> auto-removed
    //    with force:false.
    let clean = manager.allocate_for_run("run-clean-1", "chat-1", ws, &env.repo_dir).await.unwrap();
    if cfg!(target_os = "macos") {
        assert_eq!(std::fs::read_to_string(clean.worktree_root.join("local.env")).unwrap(), "SECRET_FIXTURE=1\n");
    }
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(env.registry()).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    let clean_summary = manager.finalize_worktree("run-clean-1").await.unwrap().unwrap();
    assert_eq!(clean_summary.disposition, SubagentWorktreeDisposition::Cleaned);
    assert_eq!(clean_summary.changed_file_count, 0);
    assert_eq!(clean_summary.ahead_commit_count, 0);
    assert!(!exists(&clean.worktree_root));

    // 2. Dirty run: preserved across finalize AND across restart reconcileStartup().
    let dirty = manager.allocate_for_run("run-dirty-1", "chat-1", ws, &env.repo_dir).await.unwrap();
    std::fs::write(dirty.worktree_root.join("README.md"), "modified\n").unwrap();
    std::fs::write(dirty.worktree_root.join("new-file.txt"), "brand new\n").unwrap();
    let dirty_summary = manager.finalize_worktree("run-dirty-1").await.unwrap().unwrap();
    assert_eq!(dirty_summary.disposition, SubagentWorktreeDisposition::RetainedDirty);
    assert_eq!(dirty_summary.changed_file_count, 2);
    let mut files = dirty_summary.changed_files.clone();
    files.sort();
    assert_eq!(files, vec!["README.md".to_owned(), "new-file.txt".to_owned()]);
    // Main checkout remains untouched.
    assert_eq!(std::fs::read_to_string(env.repo_dir.join("README.md")).unwrap(), "hello\n");
    // Restart recovery preserves retained live-chat dirty worktree.
    env.manager().reconcile_startup().await.unwrap();
    assert_eq!(std::fs::read_to_string(dirty.worktree_root.join("README.md")).unwrap(), "modified\n");

    // 3. Committed run: clean working tree with 1 ahead commit is retained as retained_commits.
    let committed = manager.allocate_for_run("run-commit-1", "chat-2", ws, &env.repo_dir).await.unwrap();
    std::fs::write(committed.worktree_root.join("committed.txt"), "in commit\n").unwrap();
    env.git(&committed.worktree_root, &["add", "committed.txt"]);
    env.git(&committed.worktree_root, &["commit", "-q", "-m", "subagent commit"]);
    let commit_summary = manager.finalize_worktree("run-commit-1").await.unwrap().unwrap();
    assert_eq!(commit_summary.disposition, SubagentWorktreeDisposition::RetainedCommits);
    assert_eq!(commit_summary.changed_file_count, 0);
    assert_eq!(commit_summary.ahead_commit_count, 1);
    env.manager().reconcile_startup().await.unwrap();
    assert_eq!(std::fs::read_to_string(committed.worktree_root.join("committed.txt")).unwrap(), "in commit\n");

    // 4. Explicit Discard requires confirmed: true and matching (chatId, workspaceId).
    let error = manager.discard_worktree("run-dirty-1", "chat-1", ws, false).await.unwrap_err();
    assert!(error.to_lowercase().contains("confirmation"), "{error}");
    let error = manager.discard_worktree("run-dirty-1", "chat-wrong", ws, true).await.unwrap_err();
    assert!(error.to_lowercase().contains("ownership"), "{error}");
    let error = manager.discard_worktree("run-dirty-1", "chat-1", "ws-wrong", true).await.unwrap_err();
    assert!(error.to_lowercase().contains("ownership"), "{error}");
    // Worktree still exists after rejected discards.
    assert!(exists(&dirty.worktree_root));
    let discarded = manager.discard_worktree("run-dirty-1", "chat-1", ws, true).await.unwrap();
    assert_eq!(discarded.disposition, SubagentWorktreeDisposition::Discarded);
    assert!(!exists(&dirty.worktree_root));

    // 5. Pre-launch rollback cleans up immediately.
    let pre_launch = manager.allocate_for_run("run-prelaunch-1", "chat-1", ws, &env.repo_dir).await.unwrap();
    assert!(exists(&pre_launch.worktree_root));
    manager.rollback_pre_launch("run-prelaunch-1").await.unwrap();
    assert!(!exists(&pre_launch.worktree_root));

    // 6. Chat deletion tombstones & sweeps only that chat's retained worktrees.
    let chat2_dirty = manager.allocate_for_run("run-chat2-dirty", "chat-2", ws, &env.repo_dir).await.unwrap();
    std::fs::write(chat2_dirty.worktree_root.join("README.md"), "chat2 edit\n").unwrap();
    manager.finalize_worktree("run-chat2-dirty").await.unwrap();
    let chat3_keep = manager.allocate_for_run("run-chat3-keep", "chat-3", ws, &env.repo_dir).await.unwrap();
    std::fs::write(chat3_keep.worktree_root.join("README.md"), "chat3 edit\n").unwrap();
    manager.finalize_worktree("run-chat3-keep").await.unwrap();

    manager.tombstone_chat_worktrees("chat-2").await.unwrap();
    assert!(!exists(&committed.worktree_root));
    assert!(!exists(&chat2_dirty.worktree_root));
    // Unrelated chat-3 worktree remains intact.
    assert_eq!(std::fs::read_to_string(chat3_keep.worktree_root.join("README.md")).unwrap(), "chat3 edit\n");

    // 7. Simulated crash after tombstone write: reconcileStartup removes ONLY tombstoned record.
    let mut persisted: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(env.registry()).unwrap()).unwrap();
    let records = persisted["records"].as_array_mut().unwrap();
    let chat3_record = records.iter_mut().find(|r| r["runId"] == "run-chat3-keep").expect("chat-3 record");
    chat3_record["deletionTombstone"] = serde_json::Value::Bool(true);
    std::fs::write(env.registry(), format!("{}\n", serde_json::to_string_pretty(&persisted).unwrap())).unwrap();

    env.manager().reconcile_startup().await.unwrap();
    assert!(!exists(&chat3_keep.worktree_root));
}

/// Notes whether the worktree was gone when it was given back.
struct Closed(PathBuf, Arc<Mutex<Vec<bool>>>);

impl Drop for Closed {
    fn drop(&mut self) {
        self.1.lock().unwrap().push(exists(&self.0));
    }
}

/// rust-only: main deletes a helper's worktree while the person's background hooks still work in it.
/// Aiden ends them first and keeps the folder when they do not end.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_worktree_that_hooks_still_work_in_is_kept() {
    let env = TempGitRepo::new();
    let ws = env.workspace_id;
    let ends = Arc::new(AtomicBool::new(false));
    let left = Arc::new(Mutex::new(Vec::new()));
    let mut deps = env.deps();
    let (hooks_end, seen) = (Arc::clone(&ends), Arc::clone(&left));
    deps.close_worktree = Some(Arc::new(move |worktree| {
        if !hooks_end.load(Ordering::SeqCst) {
            return Err("A hook still runs.".to_owned());
        }
        Ok(Box::new(Closed(worktree.to_path_buf(), Arc::clone(&seen))))
    }));
    let manager = SubagentWorktreeManager::new(deps);

    let unused = manager.allocate_for_run("run-hooks-1", "chat-1", ws, &env.repo_dir).await.unwrap().worktree_root;
    let kept = manager.finalize_worktree("run-hooks-1").await.unwrap().unwrap();
    assert_eq!(kept.disposition, SubagentWorktreeDisposition::RetainedDirty);
    assert!(manager.discard_worktree("run-hooks-1", "chat-1", ws, true).await.is_err());
    drop(manager.tombstone_chat_worktrees("chat-1").await);
    let not_started = manager.allocate_for_run("run-hooks-2", "chat-2", ws, &env.repo_dir).await.unwrap().worktree_root;
    drop(manager.rollback_pre_launch("run-hooks-2").await);
    assert!(exists(&unused) && exists(&not_started), "both folders stay");
    assert!(left.lock().unwrap().is_empty());

    ends.store(true, Ordering::SeqCst);
    manager.reconcile_startup().await.unwrap();
    assert!(!exists(&unused), "the deleted chat's goes at the next start");
    let used = manager.allocate_for_run("run-hooks-3", "chat-2", ws, &env.repo_dir).await.unwrap().worktree_root;
    manager.discard_worktree("run-hooks-3", "chat-2", ws, true).await.unwrap();
    assert!(!exists(&used));
    let left = left.lock().unwrap();
    assert!(!left.is_empty() && left.iter().all(|there| !there), "held until the folder was gone: {left:?}");
}

/// ts: worktree inspection retains dirty worktrees with unsanitizable tilde-prefixed files and keeps summary contract parity
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn worktree_inspection_retains_dirty_worktrees_with_unsanitizable_tilde_prefixed_files_and_keeps_summary_contract_parity()
 {
    let env = TempGitRepo::new();
    let manager = env.manager();
    let allocated =
        manager.allocate_for_run("run-tilde-dirty-1", "chat-tilde-1", env.workspace_id, &env.repo_dir).await.unwrap();
    // A `~`-prefixed filename is rejected from display lists to prevent shell/tilde expansion, yet
    // must still count as dirty so the worktree is never silently treated as clean and deleted.
    std::fs::write(allocated.worktree_root.join("~backup.txt"), "unsaved edit\n").unwrap();
    let summary = manager.finalize_worktree("run-tilde-dirty-1").await.unwrap().expect("summary");
    assert_eq!(summary.disposition, SubagentWorktreeDisposition::RetainedDirty);
    assert_eq!(summary.changed_file_count, 1);
    assert!(summary.changed_files.is_empty());
    assert_eq!(summary.truncated, Some(true));
    // Worktree directory MUST still exist on disk (not auto-removed).
    assert_eq!(std::fs::read_to_string(allocated.worktree_root.join("~backup.txt")).unwrap(), "unsaved edit\n");
    // Summary must satisfy both the desktop parser and the Remote parser (one Rust parser).
    let value = serde_json::to_value(&summary).unwrap();
    assert_eq!(parse_subagent_worktree_summary(&value), Some(summary.clone()));

    // Strict desktop parser rejects unsafe branch tokens, tilde paths, duplicates, and
    // inconsistent counts/truncation.
    let with = |patch: serde_json::Value| {
        let mut value = value.clone();
        for (key, entry) in patch.as_object().unwrap() {
            value[key] = entry.clone();
        }
        parse_subagent_worktree_summary(&value)
    };
    assert_eq!(with(serde_json::json!({ "branch": "feat@{1}" })), None);
    assert_eq!(with(serde_json::json!({ "branch": "feat bad" })), None);
    assert_eq!(
        with(serde_json::json!({ "changedFiles": ["~backup.txt"], "changedFileCount": 1, "truncated": false })),
        None
    );
    assert_eq!(
        with(serde_json::json!({ "changedFiles": ["a.md", "a.md"], "changedFileCount": 2, "truncated": false })),
        None
    );
    assert_eq!(
        with(serde_json::json!({ "changedFiles": ["a.md", "b.md"], "changedFileCount": 1, "truncated": false })),
        None
    );
    assert_eq!(with(serde_json::json!({ "changedFiles": ["a.md"], "changedFileCount": 3, "truncated": false })), None);
}

/// ts: worktree registry fails closed on corrupted records and rejects duplicate runId allocations
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn worktree_registry_fails_closed_on_corrupted_records_and_rejects_duplicate_run_id_allocations() {
    let env = TempGitRepo::new();
    let manager = env.manager();
    manager.allocate_for_run("run-dup-1", "chat-dup-1", env.workspace_id, &env.repo_dir).await.unwrap();
    let error = manager.allocate_for_run("run-dup-1", "chat-dup-1", env.workspace_id, &env.repo_dir).await.unwrap_err();
    assert!(error.to_lowercase().contains("already registered"), "{error}");

    // Corrupting the persisted registry must fail closed rather than silently skipping records.
    std::fs::write(
        env.registry(),
        serde_json::json!({
            "version": 1,
            "records": [{ "runId": "bad-record", "chatId": 123 }],
            "tombstonedChatIds": [],
        })
        .to_string(),
    )
    .unwrap();
    let reloaded = env.manager();
    let error = reloaded.reconcile_startup().await.unwrap_err();
    let lower = error.to_lowercase();
    assert!(lower.contains("malformed") || lower.contains("invalid") || lower.contains("corrupt"), "{error}");
}

/// ts: readWorktreeDiff enforces managed worktree admission, rejects discarded worktrees, and clips astral Unicode without splitting surrogate pairs
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn read_worktree_diff_enforces_managed_worktree_admission_rejects_discarded_worktrees_and_clips_astral_unicode_without_splitting_surrogate_pairs()
 {
    let env = TempGitRepo::new();
    let allow_admission = Arc::new(AtomicBool::new(true));
    let mut deps = env.deps();
    let allow = Arc::clone(&allow_admission);
    deps.verify_admission = Some(Arc::new(move |_| Ok(allow.load(Ordering::SeqCst))));
    let manager = SubagentWorktreeManager::new(deps);
    let ws = env.workspace_id;
    let allocated = manager.allocate_for_run("run-diff-sec-1", "chat-diff-sec-1", ws, &env.repo_dir).await.unwrap();
    // Write a tracked diff exceeding 64,000 Unicode scalars composed of astral emoji.
    std::fs::write(allocated.worktree_root.join("README.md"), format!("{}\n", "🚀".repeat(65_000))).unwrap();
    let summary = manager.finalize_worktree("run-diff-sec-1").await.unwrap();
    assert_eq!(summary.map(|s| s.disposition), Some(SubagentWorktreeDisposition::RetainedDirty));

    // 1. Valid admission reads a truncated diff with NO lone surrogate code units (a Rust
    //    `String` cannot hold one) and no replacement characters.
    let diff = manager.read_worktree_diff("run-diff-sec-1", "chat-diff-sec-1", ws).await.unwrap();
    assert!(diff.truncated);
    assert!(!diff.diff.contains('\u{FFFD}'));
    assert!(diff.diff.ends_with("\n... [diff truncated]"));

    // 2. Failing canonical admission blocks diff reads before git diff runs.
    allow_admission.store(false, Ordering::SeqCst);
    let error = manager.read_worktree_diff("run-diff-sec-1", "chat-diff-sec-1", ws).await.unwrap_err();
    let lower = error.to_lowercase();
    assert!(
        ["managed worktree", "unavailable", "verify", "admission", "usable"].iter().any(|n| lower.contains(n)),
        "{error}"
    );

    // 3. Discarding the worktree blocks subsequent readWorktreeDiff calls.
    allow_admission.store(true, Ordering::SeqCst);
    let discarded = manager.discard_worktree("run-diff-sec-1", "chat-diff-sec-1", ws, true).await.unwrap();
    assert_eq!(discarded.disposition, SubagentWorktreeDisposition::Discarded);
    let error = manager.read_worktree_diff("run-diff-sec-1", "chat-diff-sec-1", ws).await.unwrap_err();
    assert!(error.to_lowercase().contains("unavailable"), "{error}");
}

// rust-only: main filters the whole line, in quadratic time.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_minified_file_does_not_hold_up_a_worktree_diff() {
    let env = TempGitRepo::new();
    let mut deps = env.deps();
    deps.verify_admission = Some(Arc::new(|_| Ok(true)));
    let manager = SubagentWorktreeManager::new(deps);
    let ws = env.workspace_id;
    let allocated = manager.allocate_for_run("run-diff-min", "chat-diff-min", ws, &env.repo_dir).await.unwrap();
    // One line of 1 MB, then short ones. The cut of the long line is inside a value.
    let minified =
        format!("{}password=\"made-up-horse-9 {}", "a(b), ".repeat(338), "token=\"https://a/b ".repeat(55_000));
    let text = format!("{minified}\nDB_PASS=made-up-horse-9\nlast line\n");
    std::fs::write(allocated.worktree_root.join("README.md"), text).unwrap();
    manager.finalize_worktree("run-diff-min").await.unwrap();
    let diff = manager.read_worktree_diff("run-diff-min", "chat-diff-min", ws).await.unwrap();
    assert!(diff.truncated && diff.diff.len() < 4_096, "{}", diff.diff.len());
    assert!(diff.diff.contains("... [line shortened]\n") && diff.diff.contains("+last line\n"), "{}", diff.diff);
    assert!(!diff.diff.contains("made-up"), "{}", diff.diff);
}

/// ts: D4 auto-isolation policy matrix enforces Git isolation, single foreground checkout, non-Git warnings, and fail-closed flag gating
#[test]
fn d4_auto_isolation_policy_matrix_enforces_git_isolation_single_foreground_checkout_non_git_warnings_and_fail_closed_flag_gating()
 {
    use aiden_subagent_tools::worktree_manager::{
        SubagentWorktreeIsolationDecision, SubagentWorktreeIsolationInput, SubagentWorktreeIsolationMode as Mode,
        decide_subagent_worktree_isolation as decide, safe_subagent_worktree_branch,
    };
    use aiden_subagents::contracts::SubagentWorktreeModeRequest as Req;
    use aiden_subagents::wire::{SubagentExecutionModeV2 as Exec, SubagentRole as Role};

    #[allow(clippy::too_many_arguments)]
    fn input(
        execution: Exec,
        role: Role,
        workspace_write: bool,
        shell: bool,
        batch_concurrent_writers: usize,
        is_git_repo: bool,
        worktree_enabled: bool,
        requested_mode: Option<Req>,
    ) -> SubagentWorktreeIsolationInput {
        SubagentWorktreeIsolationInput {
            execution,
            role,
            workspace_write,
            shell,
            batch_concurrent_writers,
            requested_mode,
            is_git_repo,
            worktree_enabled,
        }
    }
    let isolated = SubagentWorktreeIsolationDecision { mode: Mode::Isolated, warning: None };
    let shared = SubagentWorktreeIsolationDecision { mode: Mode::Shared, warning: None };

    assert_eq!(
        decide(input(Exec::Background, Role::Implementer, true, false, 1, true, true, None)),
        Ok(isolated.clone())
    );
    assert_eq!(decide(input(Exec::Background, Role::Scout, false, true, 1, true, true, None)), Ok(isolated.clone()));
    assert_eq!(
        decide(input(Exec::Foreground, Role::Implementer, true, false, 2, true, true, None)),
        Ok(isolated.clone())
    );
    assert_eq!(
        decide(input(Exec::Foreground, Role::Implementer, true, false, 1, true, true, None)),
        Ok(shared.clone())
    );
    assert_eq!(
        decide(input(Exec::Foreground, Role::Implementer, true, false, 1, true, true, Some(Req::Isolated))),
        Ok(isolated)
    );

    let explicit_none_concurrent =
        decide(input(Exec::Background, Role::Implementer, true, false, 2, true, true, Some(Req::None))).unwrap();
    assert_eq!(explicit_none_concurrent.mode, Mode::Shared);
    assert!(explicit_none_concurrent.warning.is_some_and(|w| !w.is_empty()));

    let non_git_bg = decide(input(Exec::Background, Role::Implementer, true, false, 1, false, true, None)).unwrap();
    assert_eq!(non_git_bg.mode, Mode::Shared);
    assert!(non_git_bg.warning.is_some_and(|w| w.to_lowercase().contains("not a git repository")));

    let disabled = decide(input(Exec::Foreground, Role::Implementer, true, false, 1, true, false, Some(Req::Isolated)));
    assert!(disabled.is_err_and(|e| e.to_lowercase().contains("disabled")));

    assert_eq!(decide(input(Exec::Background, Role::Scout, false, false, 0, true, true, None)), Ok(shared));

    // Branch slug is always flag-safe and never starts with '-' or contains '..'
    let branch = safe_subagent_worktree_branch("run_safe-123").unwrap();
    assert!(branch.starts_with("aiden/subagent-"));
    assert!(!branch.starts_with('-'));
    assert!(!branch.contains(".."));
    assert!(!branch.contains("@{"));
}

/// `makeAuthority(workspace, overrides)`: a depth-1 background writer bound to `workspace`.
fn hybrid_authority(
    workspace: &aiden_subagent_tools::file_mutation::workspace_write::WorkspaceRecord,
    shell: bool,
) -> aiden_subagents::authority_v2::SubagentAuthorityV2 {
    make_authority(workspace, shell, "run-bg-wt-1", "chat-wt-1")
}

/// `makeAuthority(workspace, { runId, treeRootId, chatId })`.
fn make_authority(
    workspace: &aiden_subagent_tools::file_mutation::workspace_write::WorkspaceRecord,
    shell: bool,
    run_id: &str,
    chat_id: &str,
) -> aiden_subagents::authority_v2::SubagentAuthorityV2 {
    use aiden_subagents::authority_v2::{SubagentAuthorityV2, SubagentBudgetV2, SubagentCapabilitySetV2};
    use aiden_subagents::wire::{SubagentContextModeV2, SubagentExecutionModeV2};
    let run_id = run_id.to_owned();
    SubagentAuthorityV2 {
        version: 2,
        grant_id: format!("grant-{run_id}"),
        tree_root_id: run_id.clone(),
        run_id: run_id.clone(),
        parent_run_id: None,
        depth: 1,
        authority_revision: 1,
        generation_id: format!("gen-{run_id}"),
        chat_id: chat_id.to_owned(),
        workspace_id: workspace.id.clone(),
        workspace_revision: aiden_subagent_tools::file_mutation::workspace_write::subagent_workspace_revision_v2(
            workspace,
        ),
        owner_document_id: "doc-wt-1".to_owned(),
        provider_fingerprint: "b".repeat(64),
        model_fingerprint: "c".repeat(64),
        context_revision: "d".repeat(64),
        execution: SubagentExecutionModeV2::Background,
        context: SubagentContextModeV2::Fresh,
        thinking_level: "off".to_owned(),
        capabilities: SubagentCapabilitySetV2 {
            workspace_read: true,
            workspace_write: true,
            shell,
            web: false,
            delegation: false,
            mcp: Vec::new(),
        },
        budgets: SubagentBudgetV2 {
            deadline_ms: 60_000,
            max_turns: 10,
            max_tool_calls: 20,
            max_output_chars: 20_000,
            max_tokens: 10_000,
            max_launches: 1,
            max_depth: 1,
            max_active: 1,
            max_queued: 1,
            max_network_operations: 5,
        },
        expires_at: aiden_core::Clock::now_ms(&SystemClock::new()) + 60 * 60_000,
    }
}

/// ts: protected agent config paths block leaf .git worktree pointer writes while keeping .gitignore writable
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn protected_agent_config_paths_block_leaf_git_worktree_pointer_writes_while_keeping_gitignore_writable() {
    use aiden_subagent_tools::file_mutation::core::SubagentFileMutationOperation;
    use aiden_subagent_tools::file_mutation::workspace_write::{
        SubagentWorkspaceWriteApprovalBrokerV2, SubagentWorkspaceWriteApprovalBrokerV2Input,
        SubagentWorkspaceWriteToolBindingV2, WorkspacePermission, WorkspaceRecord, WorkspaceWriteBeforeToolCallContext,
    };
    use aiden_tools::coding::is_protected_agent_config_path;

    assert!(is_protected_agent_config_path(".git"));
    assert!(is_protected_agent_config_path("sub/.git"));
    assert!(is_protected_agent_config_path(".git/config"));
    assert!(!is_protected_agent_config_path(".gitignore"));
    assert!(!is_protected_agent_config_path(".gitattributes"));

    let env = TempGitRepo::new();
    let workspace = WorkspaceRecord {
        id: env.workspace_id.to_owned(),
        name: "Test Repo".to_owned(),
        folder_path: Some(env.repo_dir.to_string_lossy().into_owned()),
        permission: WorkspacePermission::Full,
        managed_worktree: None,
        updated_at: 1_000,
    };
    let auth = hybrid_authority(&workspace, false);
    let current = auth.clone();
    let current_ws = workspace.clone();
    let broker = SubagentWorkspaceWriteApprovalBrokerV2::new(SubagentWorkspaceWriteApprovalBrokerV2Input {
        authority: auth,
        child_id: "child-git-1".to_owned(),
        child_label: "Implementer".to_owned(),
        workspace: workspace.clone(),
        parent_permission: None,
        workspace_root: env.repo_dir.to_string_lossy().into_owned(),
        bindings: vec![SubagentWorkspaceWriteToolBindingV2 {
            tool_name: "write_file".to_owned(),
            operation: SubagentFileMutationOperation::Write,
        }],
        ledger: Arc::new(std::sync::Mutex::new(aiden_subagents::approval_v2::SubagentApprovalLedgerV2::new())),
        current_authority: Arc::new(move |_| Some(current.clone())),
        current_workspace: Arc::new(move |_| {
            let ws = current_ws.clone();
            Box::pin(async move { Some(ws) })
        }),
        validate_workspace: Arc::new(|_| Box::pin(async { Ok(()) })),
        request_approval: Arc::new(|_, _, _| {
            Box::pin(async { panic!("should not prompt for protected .git pointer") })
        }),
        binary: None,
        test_hooks: None,
        run_signal: None,
        implementer_run_grant: false,
        pre_granted_run_grant: None,
        registry: None,
        now: None,
    })
    .unwrap();
    let decision = broker
        .before_tool_call(
            WorkspaceWriteBeforeToolCallContext {
                tool_call_id: "tc-git-1".to_owned(),
                tool_name: "write_file".to_owned(),
                args: aiden_json::json!({ "path": ".git", "content": "gitdir: /tmp/evil\n" }),
            },
            None,
        )
        .await
        .expect("blocked");
    assert!(decision.block);
    let reason = decision.reason.to_lowercase();
    assert!(
        ["protected", "cannot", "not allowed", "refused", "configuration"].iter().any(|w| reason.contains(w)),
        "{reason}"
    );
}

/// ts: D3 Hybrid background approvals: Full mints zero-prompt per-lane grants, Ask separates write and shell lanes without fallback
#[tokio::test]
async fn d3_hybrid_background_approvals_full_mints_zero_prompt_per_lane_grants_ask_separates_write_and_shell_lanes_without_fallback()
 {
    use aiden_approvals::gate::GateAccess;
    use aiden_subagent_tools::file_mutation::workspace_write::{
        RequestApprovalFn, WorkspacePermission, WorkspaceRecord, WorkspaceWriteApprovalDetails,
    };
    use aiden_subagent_tools::hybrid_grants::{
        PrepareHybridBackgroundRunGrantsInput, prepare_hybrid_background_run_grants,
    };
    use std::sync::atomic::AtomicUsize;

    let workspace = WorkspaceRecord {
        id: "ws-grant-1".to_owned(),
        name: "Grant Workspace".to_owned(),
        folder_path: Some("/tmp/ws-grant-1".to_owned()),
        permission: WorkspacePermission::Ask,
        managed_worktree: None,
        updated_at: 1_000,
    };
    let authority = hybrid_authority(&workspace, true);
    let with_permission = |permission| WorkspaceRecord { permission, ..workspace.clone() };

    // Full mode: pre-grants both write and shell with zero prompts
    let full_prompts = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&full_prompts);
    let full_grants = prepare_hybrid_background_run_grants(PrepareHybridBackgroundRunGrantsInput {
        effective_permission: WorkspacePermission::Full,
        authority: authority.clone(),
        workspace: with_permission(WorkspacePermission::Full),
        child_label: "Implementer".to_owned(),
        request_approval: Some(Arc::new(move |_, _, _| {
            counter.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok(true) })
        })),
        run_signal: None,
        now: None,
    })
    .await
    .unwrap();
    assert_eq!(full_prompts.load(Ordering::SeqCst), 0);
    assert!(full_grants.write_granted);
    assert!(full_grants.shell_granted);
    assert!(full_grants.write_run_grant.as_ref().unwrap().valid(&authority, GateAccess::Full));
    assert!(full_grants.shell_run_grant.as_ref().unwrap().valid(&authority, GateAccess::Full));

    // Ask mode: separate prompts per lane; denying shell leaves write granted and shell terminally denied
    let requested_lanes = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let lanes = Arc::clone(&requested_lanes);
    let ask_request: RequestApprovalFn = Arc::new(move |descriptor, _, _| {
        let WorkspaceWriteApprovalDetails::RunGrant(details) = descriptor.details else {
            panic!("expected run-grant details");
        };
        assert_eq!(details.kind, "subagent-run-grant");
        lanes.lock().unwrap().push(details.lane.clone());
        let allow = details.lane == "write";
        Box::pin(async move { Ok(allow) })
    });
    let ask_grants = prepare_hybrid_background_run_grants(PrepareHybridBackgroundRunGrantsInput {
        effective_permission: WorkspacePermission::Ask,
        authority: authority.clone(),
        workspace: workspace.clone(),
        child_label: "Implementer".to_owned(),
        request_approval: Some(ask_request),
        run_signal: None,
        now: None,
    })
    .await
    .unwrap();
    assert_eq!(*requested_lanes.lock().unwrap(), vec!["write".to_owned(), "shell".to_owned()]);
    assert!(ask_grants.write_granted);
    assert!(!ask_grants.shell_granted);
    assert!(ask_grants.write_run_grant.as_ref().unwrap().valid(&authority, GateAccess::Ask));
    assert!(!ask_grants.shell_run_grant.as_ref().unwrap().valid(&authority, GateAccess::Ask));

    // Denied shell lane stays terminally denied even if a later request would return true
    let re_ask_shell =
        ask_grants.shell_run_grant.as_ref().unwrap().ensure(&authority, GateAccess::Ask, || async { Ok(true) }).await;
    assert!(!re_ask_shell);

    // None mode: grants nothing and never prompts
    let none_prompts = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&none_prompts);
    let none_grants = prepare_hybrid_background_run_grants(PrepareHybridBackgroundRunGrantsInput {
        effective_permission: WorkspacePermission::Read,
        authority: authority.clone(),
        workspace: with_permission(WorkspacePermission::Read),
        child_label: "Implementer".to_owned(),
        request_approval: Some(Arc::new(move |_, _, _| {
            counter.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok(true) })
        })),
        run_signal: None,
        now: None,
    })
    .await
    .unwrap();
    assert_eq!(none_prompts.load(Ordering::SeqCst), 0);
    assert!(!none_grants.write_granted);
    assert!(!none_grants.shell_granted);
    assert!(none_grants.write_run_grant.is_none());
    assert!(none_grants.shell_run_grant.is_none());
}

/// The worktree a run was allocated, as the workspace record its authority binds.
fn allocated_workspace(
    env: &TempGitRepo,
    allocation: &aiden_subagent_tools::worktree_manager::SubagentWorktreeAllocation,
) -> aiden_subagent_tools::file_mutation::workspace_write::WorkspaceRecord {
    aiden_subagent_tools::file_mutation::workspace_write::WorkspaceRecord {
        id: env.workspace_id.to_owned(),
        name: "Test Repo".to_owned(),
        folder_path: Some(allocation.worktree_root.to_string_lossy().into_owned()),
        permission: aiden_subagent_tools::file_mutation::workspace_write::WorkspacePermission::Full,
        managed_worktree: None,
        updated_at: 1_000,
    }
}

/// `makeSnapshotV2({ ..., state: "queued", worktreeSummary })` for a run about to launch.
fn queued_snapshot(
    authority: &aiden_subagents::authority_v2::SubagentAuthorityV2,
    started_at: u64,
    summary: &aiden_subagents::wire::SubagentWorktreeSummary,
) -> aiden_subagents::wire::SubagentRunSnapshotV2 {
    aiden_subagents::wire::parse_subagent_run_snapshot_v2(&serde_json::json!({
        "version": 2,
        "runId": authority.run_id,
        "groupId": "group-wt-1",
        "generationId": authority.generation_id,
        "childId": "child-wt-1",
        "chatId": authority.chat_id,
        "workspaceId": authority.workspace_id,
        "revision": 1,
        "role": "implementer",
        "label": "Isolated implementer",
        "taskPreview": "Update README",
        "state": "queued",
        "activity": "Queued",
        "startedAt": started_at,
        "updatedAt": started_at,
        "modelId": "model-test",
        "turns": 0,
        "tools": 0,
        "tokens": 0,
        "warnings": [],
        "depth": 1,
        "execution": "background",
        "context": "fresh",
        "authorityRevision": 1,
        "worktreeSummary": summary,
    }))
    .expect("valid queued snapshot")
}

/// TS `runChild` injected into `createBackgroundSubagentRuntimeV2`: edits README in the
/// launch's `workspaceRoot`, then completes or throws.
struct ReadmeChild {
    workspace_root: PathBuf,
    content: &'static str,
    throws: bool,
    observed_root: std::sync::Mutex<Option<PathBuf>>,
    terminal: Arc<tokio::sync::Notify>,
}

impl aiden_subagents::background_runtime::BackgroundChildDriver for ReadmeChild {
    fn create_child(&self, _run: &aiden_subagents::run_store_v2::BackgroundSubagentRunV2) -> Result<(), String> {
        Ok(())
    }
    fn start_child<'a>(
        &'a self,
        _run: aiden_subagents::run_store_v2::BackgroundSubagentRunV2,
        _full_task: String,
        _safe_boundary: Arc<dyn Fn() -> aiden_subagents::background_runtime::BoxFuture<'static, ()> + Send + Sync>,
    ) -> aiden_subagents::background_runtime::BoxFuture<
        'a,
        Result<aiden_subagents::background_runtime::BackgroundChildCompletion, String>,
    > {
        Box::pin(async move {
            *self.observed_root.lock().unwrap() = Some(self.workspace_root.clone());
            std::fs::write(self.workspace_root.join("README.md"), self.content).unwrap();
            if self.throws {
                return Err("provider boom".to_owned());
            }
            Ok(aiden_subagents::background_runtime::BackgroundChildCompletion::new(
                aiden_subagents::wire::SubagentRunStateV2::Completed,
                Some("Edited README in isolated worktree.".to_owned()),
            ))
        })
    }
    fn deliver_steer(&self, _run_id: &str, _instruction: &str) {}
    fn stop_child(&self, _run_id: &str, _reason: &str) {}
    fn on_terminal(&self, _run: &aiden_subagents::run_store_v2::BackgroundSubagentRunV2) {
        self.terminal.notify_one();
    }
}

/// `createBackgroundSubagentRuntimeV2({ store, worktreeManager, runChild })`: the coordinator
/// over the production worktree-finalizing driver.
fn background_runtime(
    store: Arc<dyn aiden_subagents::background_runtime::BackgroundSubagentStorePort>,
    manager: SubagentWorktreeManager,
    child: Arc<ReadmeChild>,
) -> (
    Arc<aiden_subagents::background_runtime::BackgroundSubagentLifecycleV2>,
    Arc<aiden_subagents::background_runtime::BackgroundSubagentCoordinatorV2>,
    Arc<aiden_subagent_tools::background::worktree::WorktreeFinalizingDriver>,
) {
    use aiden_subagents::background_runtime::{
        BackgroundLifecycleHooks, BackgroundSubagentCoordinatorV2, BackgroundSubagentLifecycleV2,
    };
    let lifecycle = Arc::new(BackgroundSubagentLifecycleV2::new(store, BackgroundLifecycleHooks::default(), None));
    let driver = Arc::new(aiden_subagent_tools::background::worktree::WorktreeFinalizingDriver::new(
        child,
        Arc::new(move || Some(manager.clone())),
    ));
    let coordinator = Arc::new(BackgroundSubagentCoordinatorV2::new(Arc::clone(&lifecycle), driver.clone()));
    (lifecycle, coordinator, driver)
}

fn accept_input(
    authority: aiden_subagents::authority_v2::SubagentAuthorityV2,
    snapshot: aiden_subagents::wire::SubagentRunSnapshotV2,
    task: &str,
) -> aiden_subagents::background_runtime::AcceptBackgroundRunInput {
    aiden_subagents::background_runtime::AcceptBackgroundRunInput {
        authority,
        snapshot,
        task: task.to_owned(),
        group_id: None,
        resumed_from_run_id: None,
    }
}

/// ts: background runtime integrates worktree isolation end-to-end: isolates child root, records worktreeSummary, and tombstones on chatDeleted
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn background_runtime_integrates_worktree_isolation_end_to_end_isolates_child_root_records_worktree_summary_and_tombstones_on_chat_deleted()
 {
    let env = TempGitRepo::new();
    let manager = env.manager();
    let allocated = manager
        .allocate_for_run("run-bg-e2e-1", "chat-e2e-1", env.workspace_id, &env.repo_dir)
        .await
        .expect("allocate");

    let child = Arc::new(ReadmeChild {
        workspace_root: allocated.worktree_root.clone(),
        content: "isolated edit\n",
        throws: false,
        observed_root: std::sync::Mutex::new(None),
        terminal: Arc::new(tokio::sync::Notify::new()),
    });
    let store = Arc::new(aiden_subagents::background_runtime::MemoryBackgroundSubagentStore::new());
    let (lifecycle, coordinator, driver) = background_runtime(store, manager.clone(), Arc::clone(&child));
    let authority = make_authority(&allocated_workspace(&env, &allocated), false, "run-bg-e2e-1", "chat-e2e-1");

    coordinator.reconcile_startup().await.unwrap();

    let snapshot = queued_snapshot(&authority, 1_000, &allocated.summary);
    let terminal = child.terminal.notified();
    let launch = driver
        .launch(&coordinator, accept_input(authority.clone(), snapshot, "Edit README"), Some(authority.run_id.clone()))
        .await
        .expect("launch");
    assert!(launch.accepted);

    tokio::time::timeout(std::time::Duration::from_secs(30), terminal).await.expect("terminal");
    // Child ran inside isolated worktree, NOT main repo checkout
    let child_observed_root = child.observed_root.lock().unwrap().clone().expect("child ran");
    assert_eq!(child_observed_root, allocated.worktree_root);
    assert_ne!(child_observed_root, env.repo_dir);
    assert_eq!(std::fs::read_to_string(env.repo_dir.join("README.md")).unwrap(), "hello\n");
    assert_eq!(std::fs::read_to_string(child_observed_root.join("README.md")).unwrap(), "isolated edit\n");

    let final_run = lifecycle.get(&authority.run_id).await.unwrap().expect("run");
    assert_eq!(final_run.snapshot.state, aiden_subagents::wire::SubagentRunStateV2::Completed);
    let summary = final_run.snapshot.worktree_summary.expect("worktree summary");
    assert_eq!(summary.disposition, SubagentWorktreeDisposition::RetainedDirty);
    assert_eq!(summary.changed_file_count, 1);
    assert_eq!(summary.changed_files, vec!["README.md".to_owned()]);

    // Chat deletion tombstones & removes the isolated worktree
    aiden_subagent_tools::background::worktree::background_chat_deleted(
        &coordinator,
        Some(&manager),
        &authority.chat_id,
    )
    .await;
    assert!(!exists(&child_observed_root));
}

/// ts: background runtime rolls back pre-allocated worktree on launch error and preserves worktreeSummary when runChild throws
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn background_runtime_rolls_back_pre_allocated_worktree_on_launch_error_and_preserves_worktree_summary_when_run_child_throws()
 {
    let env = TempGitRepo::new();
    let manager = env.manager();

    // 1. Launch failure rolls back the pre-allocated worktree on disk immediately.
    let pre_launch_alloc = manager
        .allocate_for_run("run-launch-fail-1", "chat-fail-1", env.workspace_id, &env.repo_dir)
        .await
        .expect("allocate");
    let failing_store = Arc::new(aiden_subagents::background_runtime::MemoryBackgroundSubagentStore::new());
    failing_store.set_fail(true).await;
    let failing_child = Arc::new(ReadmeChild {
        workspace_root: pre_launch_alloc.worktree_root.clone(),
        content: "should not run\n",
        throws: true,
        observed_root: std::sync::Mutex::new(None),
        terminal: Arc::new(tokio::sync::Notify::new()),
    });
    let (_, failing_coordinator, failing_driver) =
        background_runtime(failing_store, manager.clone(), Arc::clone(&failing_child));
    let fail_authority =
        make_authority(&allocated_workspace(&env, &pre_launch_alloc), false, "run-launch-fail-1", "chat-fail-1");
    let fail_snapshot = queued_snapshot(&fail_authority, 2_000, &pre_launch_alloc.summary);
    let error = failing_driver
        .launch(
            &failing_coordinator,
            accept_input(fail_authority.clone(), fail_snapshot, "Should fail launch"),
            Some(fail_authority.run_id.clone()),
        )
        .await
        .expect_err("launch fails on the store");
    assert!(error.to_lowercase().contains("fail"), "{error}");
    assert!(failing_child.observed_root.lock().unwrap().is_none(), "should not run");
    assert!(!exists(&pre_launch_alloc.worktree_root));

    // 2. Throwing runChild still records finalized worktreeSummary on the failed terminal snapshot.
    let crash_alloc = manager
        .allocate_for_run("run-throw-wt-1", "chat-throw-1", env.workspace_id, &env.repo_dir)
        .await
        .expect("allocate");
    let crash_child = Arc::new(ReadmeChild {
        workspace_root: crash_alloc.worktree_root.clone(),
        content: "partial work before crash\n",
        throws: true,
        observed_root: std::sync::Mutex::new(None),
        terminal: Arc::new(tokio::sync::Notify::new()),
    });
    let store = Arc::new(aiden_subagents::background_runtime::MemoryBackgroundSubagentStore::new());
    let (lifecycle, coordinator, driver) = background_runtime(store, manager.clone(), Arc::clone(&crash_child));
    let crash_authority =
        make_authority(&allocated_workspace(&env, &crash_alloc), false, "run-throw-wt-1", "chat-throw-1");
    coordinator.reconcile_startup().await.unwrap();
    let terminal = crash_child.terminal.notified();
    let launched = driver
        .launch(
            &coordinator,
            accept_input(
                crash_authority.clone(),
                queued_snapshot(&crash_authority, 2_000, &crash_alloc.summary),
                "Write then crash",
            ),
            Some(crash_authority.run_id.clone()),
        )
        .await
        .expect("launch");
    assert!(launched.accepted);
    tokio::time::timeout(std::time::Duration::from_secs(30), terminal).await.expect("terminal");

    let terminal_run = lifecycle.get(&crash_authority.run_id).await.unwrap().expect("run");
    assert_eq!(terminal_run.snapshot.state, aiden_subagents::wire::SubagentRunStateV2::Failed);
    let summary = terminal_run.snapshot.worktree_summary.expect("worktree summary");
    assert_eq!(summary.disposition, SubagentWorktreeDisposition::RetainedDirty);
    assert_eq!(summary.changed_file_count, 1);
    assert_eq!(summary.changed_files, vec!["README.md".to_owned()]);
}

/// `createForegroundSubagentPersistenceV2({ worktreeManager, worktreeEnabled: true }).prepareRun`
/// (through the production foreground isolation helpers) plus the supervisor's `runChild`.
struct ForegroundWorktreeHooks {
    manager: SubagentWorktreeManager,
    chat_id: String,
    workspace_id: String,
    workspace_folder: PathBuf,
    /// TS `store.reserveRun`: fails the given (1-based) call after the worktree was allocated.
    fail_reservation_call: Option<usize>,
    reservations: std::sync::atomic::AtomicUsize,
    /// Label -> the child's `workspaceRoot`.
    observed_roots: std::sync::Mutex<Vec<(String, String)>>,
    /// Run id -> its latest worktree summary (`persistedByRun[runId].worktreeSummary`).
    summaries: Arc<std::sync::Mutex<std::collections::HashMap<String, aiden_subagents::wire::SubagentWorktreeSummary>>>,
    write_files: bool,
}

impl ForegroundWorktreeHooks {
    fn new(manager: SubagentWorktreeManager, chat_id: &str, workspace_id: &str, folder: &Path) -> Self {
        Self {
            manager,
            chat_id: chat_id.to_owned(),
            workspace_id: workspace_id.to_owned(),
            workspace_folder: folder.to_path_buf(),
            fail_reservation_call: None,
            reservations: std::sync::atomic::AtomicUsize::new(0),
            observed_roots: std::sync::Mutex::new(Vec::new()),
            summaries: Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
            write_files: true,
        }
    }

    fn root_for(&self, label: &str) -> Option<String> {
        self.observed_roots.lock().unwrap().iter().find(|(l, _)| l == label).map(|(_, r)| r.clone())
    }
}

impl aiden_subagents::supervisor::SupervisorHooks for ForegroundWorktreeHooks {
    fn prepare_run_v2<'a>(
        &'a self,
        input: aiden_subagents::supervisor::PrepareSupervisorRunInput,
    ) -> aiden_subagents::acceptance::BoxFuture<'a, Result<aiden_subagents::supervisor::PreparedSubagentRunV2, String>>
    {
        use aiden_subagent_tools::worktree_manager::{
            ForegroundWorktreeRequest, PreparedForegroundWorktree, attach_foreground_worktree,
            prepare_foreground_worktree,
        };
        Box::pin(async move {
            let run_id = input.identity.run_id.clone();
            let PreparedForegroundWorktree { allocation, warning } = prepare_foreground_worktree(
                &self.manager,
                &ForegroundWorktreeRequest {
                    run_id: run_id.clone(),
                    chat_id: self.chat_id.clone(),
                    workspace_id: self.workspace_id.clone(),
                    workspace_folder: Some(self.workspace_folder.clone()),
                    role: input.task.role,
                    requested_capabilities: input.requested_capabilities.clone(),
                    requested_mode: input.task.worktree.map(|w| w.mode),
                    batch_concurrent_writers: input.batch_concurrent_writers,
                    nested: input.parent_authority.is_some(),
                    worktree_enabled: true,
                },
            )
            .await?;
            let reservation = self.reservations.fetch_add(1, Ordering::SeqCst) + 1;
            if self.fail_reservation_call == Some(reservation) {
                // The failed reservation rolls back this run's own allocation.
                if allocation.is_some() {
                    drop(self.manager.rollback_pre_launch(&run_id).await);
                }
                return Err("simulated second-sibling reservation failure".to_owned());
            }
            let workspace = aiden_subagent_tools::file_mutation::workspace_write::WorkspaceRecord {
                id: self.workspace_id.clone(),
                name: "Test Repo".to_owned(),
                folder_path: Some(self.workspace_folder.to_string_lossy().into_owned()),
                permission: aiden_subagent_tools::file_mutation::workspace_write::WorkspacePermission::Full,
                managed_worktree: None,
                updated_at: 1_000,
            };
            let mut authority = make_authority(&workspace, true, &run_id, &self.chat_id);
            authority.execution = aiden_subagents::wire::SubagentExecutionModeV2::Foreground;
            // TS foreground persistence: one generation and tree root (`tree-<generationId>`)
            // for every sibling of a batch.
            authority.generation_id = format!("gen-{}", self.chat_id);
            authority.tree_root_id = format!("tree-gen-{}", self.chat_id);
            authority.budgets.max_launches = 8;
            authority.budgets.max_active = 2;
            authority.budgets.max_queued = 8;
            let mut prepared = aiden_subagents::supervisor::PreparedSubagentRunV2 {
                authority: Some(authority),
                worktree_warning: warning,
                ..Default::default()
            };
            if let Some(allocation) = allocation {
                self.summaries.lock().unwrap().insert(run_id.clone(), allocation.summary.clone());
                let (summaries, summary_run) = (Arc::clone(&self.summaries), run_id.clone());
                attach_foreground_worktree(
                    &mut prepared,
                    &self.manager,
                    &run_id,
                    allocation,
                    Arc::new(move |summary| match summary {
                        Some(summary) => drop(summaries.lock().unwrap().insert(summary_run.clone(), summary)),
                        None => drop(summaries.lock().unwrap().remove(&summary_run)),
                    }),
                );
            }
            Ok(prepared)
        })
    }

    fn run_child<'a>(
        &'a self,
        child: aiden_subagents::supervisor::SupervisorChildInput,
    ) -> aiden_subagents::acceptance::BoxFuture<'a, Result<aiden_subagents::contracts::SubagentTaskResult, String>>
    {
        Box::pin(async move {
            if self.fail_reservation_call.is_some() {
                panic!("should not execute");
            }
            let label = child.request.label.clone();
            self.observed_roots.lock().unwrap().push((label.clone(), child.workspace_root.clone()));
            if self.write_files {
                let file = format!("{}.txt", label.to_lowercase().split_whitespace().collect::<Vec<_>>().join("-"));
                std::fs::write(Path::new(&child.workspace_root).join(file), format!("written by {label}\n")).unwrap();
            }
            Ok(aiden_subagents::contracts::SubagentTaskResult {
                role: child.request.role,
                label: label.clone(),
                status: aiden_subagents::contracts::SubagentTaskStatus::Completed,
                summary: format!("Completed {label}\nACCEPTANCE: passed"),
                summary_truncated: None,
                warning: None,
                structured_output: None,
                structured_output_status: None,
                structured_output_source: None,
                output_schema_digest: None,
                acceptance_status: None,
                acceptance_blockers: None,
                lsp_blocker_count: None,
                lsp_blockers: None,
                usage: None,
                watchdog_status: None,
                changed_files: None,
            })
        })
    }
}

fn foreground_supervisor(
    generation_id: &str,
    chat_id: &str,
    workspace_id: &str,
    root: &Path,
    hooks: Arc<ForegroundWorktreeHooks>,
) -> aiden_subagents::supervisor::SubagentSupervisor {
    use aiden_subagents::supervisor::{SubagentSupervisor, SubagentSupervisorConfig, SupervisorPolicy};
    SubagentSupervisor::new(
        SubagentSupervisorConfig {
            generation_id: generation_id.to_owned(),
            chat_id: chat_id.to_owned(),
            workspace_id: workspace_id.to_owned(),
            provider_id: "test".to_owned(),
            model_id: "test-model".to_owned(),
            thinking_level: "off".to_owned(),
            default_execution: aiden_subagents::wire::SubagentExecutionModeV2::Foreground,
            policy: SupervisorPolicy::default(),
            clock: None,
            now_f64: None,
            uuid_fn: None,
            projector: None,
            health_metrics: None,
            on_live_snapshots: None,
            on_live_transcript: None,
        },
        hooks,
    )
    .with_workspace_root(root.to_string_lossy().into_owned(), true)
}

fn worktree_dirs(env: &TempGitRepo) -> Vec<String> {
    let mut dirs: Vec<String> = std::fs::read_dir(&env.worktrees_root)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    dirs.sort();
    dirs
}

/// ts: foreground SubagentSupervisor auto-isolates 2+ concurrent writers, keeps single writer shared, warns on non-Git, and rolls back pre-launch failures
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn foreground_subagent_supervisor_auto_isolates_2_concurrent_writers_keeps_single_writer_shared_warns_on_non_git_and_rolls_back_pre_launch_failures()
 {
    let env = TempGitRepo::new();
    let non_git = tempfile::Builder::new().prefix("aiden-subagent-nongit-").tempdir().unwrap();
    let non_git_dir = std::fs::canonicalize(non_git.path()).unwrap();
    let manager = env.manager();
    let repo = env.repo_dir.to_string_lossy().into_owned();

    // 1. Two concurrent foreground implementers in a Git repo auto-isolate into distinct managed worktrees.
    let hooks =
        Arc::new(ForegroundWorktreeHooks::new(manager.clone(), "chat-fg-wt-1", env.workspace_id, &env.repo_dir));
    let supervisor =
        foreground_supervisor("gen-fg-wt-1", "chat-fg-wt-1", env.workspace_id, &env.repo_dir, Arc::clone(&hooks));
    supervisor
        .execute_input(
            &serde_json::json!({ "tasks": [
                { "role": "implementer", "label": "Writer A", "task": "Edit file A" },
                { "role": "implementer", "label": "Writer B", "task": "Edit file B" },
            ] }),
            aiden_subagents::contracts::ParseSubagentToolRequestOptions::default(),
        )
        .await
        .unwrap();
    let root_a = hooks.root_for("Writer A").expect("Writer A ran");
    let root_b = hooks.root_for("Writer B").expect("Writer B ran");
    assert_ne!(root_a, repo);
    assert_ne!(root_b, repo);
    assert_ne!(root_a, root_b);
    // Main checkout remains completely untouched.
    assert!(!exists(&env.repo_dir.join("writer-a.txt")));
    assert!(!exists(&env.repo_dir.join("writer-b.txt")));
    let final_summaries: Vec<_> = hooks.summaries.lock().unwrap().values().cloned().collect();
    assert_eq!(final_summaries.len(), 2);
    for summary in final_summaries {
        assert_eq!(summary.disposition, SubagentWorktreeDisposition::RetainedDirty);
        assert_eq!(summary.changed_file_count, 1);
    }

    // 2. Single foreground implementer defaults to shared checkout, while explicit isolated isolates & auto-cleans when clean.
    hooks.observed_roots.lock().unwrap().clear();
    supervisor
        .execute_input(
            &serde_json::json!({ "tasks": [
                { "role": "implementer", "label": "Single Shared", "task": "Inspect in shared checkout" },
            ] }),
            aiden_subagents::contracts::ParseSubagentToolRequestOptions::default(),
        )
        .await
        .unwrap();
    assert_eq!(hooks.root_for("Single Shared"), Some(repo.clone()));

    let mut explicit_hooks =
        ForegroundWorktreeHooks::new(manager.clone(), "chat-fg-wt-1", env.workspace_id, &env.repo_dir);
    explicit_hooks.write_files = false;
    let explicit_hooks = Arc::new(explicit_hooks);
    let explicit_supervisor = foreground_supervisor(
        "gen-fg-wt-2",
        "chat-fg-wt-1",
        env.workspace_id,
        &env.repo_dir,
        Arc::clone(&explicit_hooks),
    );
    explicit_supervisor
        .execute_input(
            &serde_json::json!({ "tasks": [{
                "role": "implementer",
                "label": "Explicit Isolated",
                "task": "Check cleanly",
                "worktree": { "mode": "isolated" },
            }] }),
            aiden_subagents::contracts::ParseSubagentToolRequestOptions::default(),
        )
        .await
        .unwrap();
    let isolated_clean_root = explicit_hooks.root_for("Explicit Isolated").expect("ran");
    assert_ne!(isolated_clean_root, repo);
    assert!(!exists(Path::new(&isolated_clean_root)));

    // 3. Non-Git folder with 2 concurrent foreground writers runs in shared checkout and surfaces collision warning.
    let mut non_git_hooks =
        ForegroundWorktreeHooks::new(manager.clone(), "chat-fg-nongit-1", "ws-nongit-1", &non_git_dir);
    non_git_hooks.write_files = false;
    let non_git_hooks = Arc::new(non_git_hooks);
    let non_git_supervisor = foreground_supervisor(
        "gen-fg-nongit-1",
        "chat-fg-nongit-1",
        "ws-nongit-1",
        &non_git_dir,
        Arc::clone(&non_git_hooks),
    );
    let non_git_formatted = non_git_supervisor
        .execute_input(
            &serde_json::json!({ "tasks": [
                { "role": "implementer", "label": "NonGit A", "task": "Edit A" },
                { "role": "implementer", "label": "NonGit B", "task": "Edit B" },
            ] }),
            aiden_subagents::contracts::ParseSubagentToolRequestOptions::default(),
        )
        .await
        .unwrap();
    let non_git_root = non_git_dir.to_string_lossy().into_owned();
    let non_git_roots: Vec<String> =
        non_git_hooks.observed_roots.lock().unwrap().iter().map(|(_, r)| r.clone()).collect();
    assert_eq!(non_git_roots, vec![non_git_root.clone(), non_git_root]);
    let lowered = non_git_formatted.to_lowercase();
    assert!(lowered.contains("not a git repository") || lowered.contains("shared workspace"), "{non_git_formatted}");

    // 4. Pre-launch preparation failure rolls back the sibling's already-allocated worktree cleanly.
    let before_rollback_dirs = worktree_dirs(&env);
    let mut rollback_hooks =
        ForegroundWorktreeHooks::new(manager.clone(), "chat-fg-rollback-1", env.workspace_id, &env.repo_dir);
    rollback_hooks.fail_reservation_call = Some(2);
    let rollback_supervisor = foreground_supervisor(
        "gen-fg-rollback-1",
        "chat-fg-rollback-1",
        env.workspace_id,
        &env.repo_dir,
        Arc::new(rollback_hooks),
    );
    let error = rollback_supervisor
        .execute_input(
            &serde_json::json!({ "tasks": [
                { "role": "implementer", "label": "Rollback A", "task": "Edit A" },
                { "role": "implementer", "label": "Rollback B", "task": "Edit B" },
            ] }),
            aiden_subagents::contracts::ParseSubagentToolRequestOptions::default(),
        )
        .await
        .expect_err("preparation fails");
    assert!(error.to_lowercase().contains("simulated second-sibling reservation failure"), "{error}");
    assert_eq!(worktree_dirs(&env), before_rollback_dirs);
}
