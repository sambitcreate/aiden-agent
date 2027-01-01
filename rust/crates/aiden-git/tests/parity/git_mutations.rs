//! port-of: main/services/git.test.ts
//!
//! v0.3 mutations: review, per-file diffs, commit (isolated index + compare-and-swap ref),
//! branch operations and the merge-base comparison. Managed-worktree deletion journals and the
//! read caches stay listed in the ledger until their cases are ported.

use std::path::{Path, PathBuf};

use aiden_git::{CommitInput, CommitMode, ComparisonDiffInput, DiffInput, GitErrorCode, GitServiceTuning, PushInput};
use aiden_testkit::TempRoot;
use aiden_testkit::git::Repo;

use crate::support::{Overrides, fixture_git, fixture_service, write_script};

pub(crate) fn initial_repository() -> Repo {
    let repo = Repo::init();
    repo.write("README.md", "initial\n");
    repo.git(&["add", "README.md"]);
    repo.git(&["commit", "-q", "--no-gpg-sign", "-m", "Initial commit"]);
    repo
}

pub(crate) fn service_for(repo: &Repo) -> aiden_git::GitService {
    fixture_service(repo.root(), None, None)
}

fn init_repository_at(root: &TempRoot, name: &str) -> PathBuf {
    let dir = root.dir(name);
    fixture_git(&dir, &root.home(), &["init", "-q", "-b", "main"]);
    fixture_git(&dir, &root.home(), &["config", "user.email", "aiden@example.test"]);
    fixture_git(&dir, &root.home(), &["config", "user.name", "Aiden Test"]);
    dir
}

fn write_hook(repo: &Repo, name: &str, body: &str) {
    let hooks = repo.path().join(".git/hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    let path = hooks.join(name);
    write_script(&path, &format!("#!/bin/sh\n{body}\n"));
}

fn assert_hex(value: &str, len: usize) {
    assert_eq!(value.len(), len, "expected a {len}-character hex value: {value}");
    assert!(value.bytes().all(|byte| byte.is_ascii_hexdigit()), "not hex: {value}");
}

/// ts: unpushed commits count what no remote holds, and an unreadable branch is never zero
#[test]
fn unpushed_commits_count_what_no_remote_holds() {
    let repo = initial_repository();
    let service = service_for(&repo);
    repo.git(&["branch", "work"]);
    assert_eq!(service.managed_worktree_unpushed_commits(repo.path(), "work", None).unwrap(), 1, "no remote holds it");

    repo.git(&["update-ref", "refs/remotes/origin/main", "HEAD"]);
    assert_eq!(service.managed_worktree_unpushed_commits(repo.path(), "work", None).unwrap(), 0);

    assert!(
        service.managed_worktree_unpushed_commits(repo.path(), "no-such-branch", None).is_err(),
        "a failed read must not say zero"
    );
}

/// ts: GitService reads NUL-safe status and executes unusual branch names without a shell
#[test]
fn reads_nul_safe_status_and_executes_unusual_branch_names_without_a_shell() {
    let repo = initial_repository();
    let service = service_for(&repo);
    repo.write("tab\tname.txt", "tab\n");
    repo.write("line\nbreak.txt", "line\n");

    let status = service.info(repo.path(), None).unwrap();
    assert!(status.is_repo);
    assert_eq!(status.branch.as_deref(), Some("main"));
    assert_eq!(status.uncommitted, 2);

    let marker = repo.path().join("SHOULD_NOT_EXIST");
    let unusual = "feature/safe;touch-SHOULD_NOT_EXIST";
    service.create_branch(repo.path(), unusual, None).unwrap();
    assert_eq!(repo.git(&["branch", "--show-current"]).trim(), unusual);
    assert!(!marker.exists());

    service.checkout(repo.path(), "main", None).unwrap();
    assert_eq!(repo.git(&["branch", "--show-current"]).trim(), "main");
    repo.git(&["update-ref", "refs/remotes/origin/remote-only", "HEAD"]);
    assert_eq!(
        service.checkout(repo.path(), "remote-only", None).map_err(|error| error.code),
        Err(GitErrorCode::InvalidRef)
    );
    assert!(!repo.path().join(".git/refs/heads/remote-only").exists());

    assert_eq!(
        service.create_branch(repo.path(), "-invalid", None).map_err(|error| error.code),
        Err(GitErrorCode::InvalidRef)
    );
}

/// ts: GitService returns workspace review files and bounded per-file diffs
#[test]
fn returns_workspace_review_files_and_bounded_per_file_diffs() {
    let repo = initial_repository();
    let service = service_for(&repo);
    repo.write("README.md", "staged\n");
    repo.git(&["add", "README.md"]);
    repo.write("README.md", "working\n");
    repo.write("new file.txt", "new\ncontent\n");

    let review = service.review(repo.path(), None).unwrap();
    assert!(review.is_repo);
    assert_eq!(review.branch.as_deref(), Some("main"));
    assert!(review.commit.allowed);
    assert_hex(review.commit.snapshot.as_deref().unwrap(), 64);
    assert!(review.commit.snapshot_complete);
    assert!(review.commit.repository_root);
    assert_eq!(review.summary.file_count, 2);
    assert_eq!(review.summary.additions, 3);
    assert_eq!(review.summary.deletions, 1);
    assert_eq!(review.summary.unavailable_stats, 0);
    assert_eq!(review.summary.staged_files, 1);
    assert_eq!(review.summary.unstaged_files, 2);
    assert_eq!(review.summary.conflicted_files, 0);
    let files: Vec<_> = review
        .files
        .iter()
        .map(|file| (file.path.as_str(), file.status, file.staged, file.unstaged, file.additions, file.deletions))
        .collect();
    assert_eq!(
        files,
        vec![
            ("new file.txt", aiden_git::ReviewFileStatus::Untracked, false, true, Some(2), Some(0)),
            ("README.md", aiden_git::ReviewFileStatus::Modified, true, true, Some(1), Some(1)),
        ]
    );

    let tracked = service
        .diff(
            repo.path(),
            &DiffInput { expected_snapshot: review.commit.snapshot.clone().unwrap(), path: "README.md".into() },
            None,
        )
        .unwrap();
    assert!(tracked.patch.lines().any(|line| line.starts_with("diff --git")));
    assert!(tracked.patch.lines().any(|line| line == "-initial"));
    assert!(tracked.patch.lines().any(|line| line == "+working"));
    let untracked = service
        .diff(
            repo.path(),
            &DiffInput { expected_snapshot: review.commit.snapshot.clone().unwrap(), path: "new file.txt".into() },
            None,
        )
        .unwrap();
    assert!(untracked.patch.lines().any(|line| line == "--- /dev/null"));
    assert!(untracked.patch.lines().any(|line| line == "+content"));

    repo.write("README.md", "changed after review\n");
    assert_eq!(
        service
            .diff(
                repo.path(),
                &DiffInput { expected_snapshot: review.commit.snapshot.clone().unwrap(), path: "README.md".into() },
                None,
            )
            .map_err(|error| error.code),
        Err(GitErrorCode::StaleSnapshot)
    );
}

/// ts: GitService review preserves a nested workspace boundary
#[test]
fn review_preserves_a_nested_workspace_boundary() {
    let repo = initial_repository();
    let nested = repo.path().join("packages/app");
    std::fs::create_dir_all(&nested).unwrap();
    repo.write("packages/app/index.ts", "export const value = 1;\n");
    repo.git(&["add", "."]);
    repo.git(&["commit", "-q", "--no-gpg-sign", "-m", "Add nested workspace"]);
    repo.write("packages/app/index.ts", "export const value = 2;\n");
    repo.write("packages/app/packages/app/deep.ts", "export const deep = true;\n");
    repo.write("outside.txt", "outside\n");

    let service = service_for(&repo);
    let review = service.review(&nested, None).unwrap();
    assert!(!review.commit.allowed);
    assert!(!review.commit.repository_root);
    assert!(review.commit.reason.as_deref().unwrap_or_default().contains("repository root"));
    assert_eq!(
        review.files.iter().map(|file| file.path.as_str()).collect::<Vec<_>>(),
        vec!["index.ts", "packages/app/deep.ts"]
    );
    let diff = service
        .diff(
            &nested,
            &DiffInput { expected_snapshot: review.commit.snapshot.clone().unwrap(), path: "index.ts".into() },
            None,
        )
        .unwrap();
    assert!(diff.patch.lines().any(|line| line == "+export const value = 2;"));

    let error = service
        .diff(
            &nested,
            &DiffInput { expected_snapshot: review.commit.snapshot.clone().unwrap(), path: "../../outside.txt".into() },
            None,
        )
        .unwrap_err();
    assert!(error.message.contains("inside the workspace"), "{}", error.message);
}

/// ts: GitService commits all reviewed changes and refuses a stale content snapshot
#[test]
fn commits_all_reviewed_changes_and_refuses_a_stale_content_snapshot() {
    let repo = initial_repository();
    let service = service_for(&repo);
    repo.write("README.md", "reviewed\n");
    repo.write("new.txt", "new\n");
    let stale = service.review(repo.path(), None).unwrap();
    repo.write("README.md", "changed after review\n");

    assert_eq!(
        service
            .commit(
                repo.path(),
                &CommitInput {
                    expected_snapshot: stale.commit.snapshot.clone().unwrap(),
                    message: "Should not commit".into(),
                    mode: CommitMode::All
                },
                None,
            )
            .map_err(|error| error.code),
        Err(GitErrorCode::StaleSnapshot)
    );
    assert_eq!(repo.git(&["log", "-1", "--format=%s"]).trim(), "Initial commit");

    let current = service.review(repo.path(), None).unwrap();
    let result = service
        .commit(
            repo.path(),
            &CommitInput {
                expected_snapshot: current.commit.snapshot.clone().unwrap(),
                message: "Commit reviewed changes".into(),
                mode: CommitMode::All,
            },
            None,
        )
        .unwrap();
    assert_eq!(result.branch, "main");
    assert_eq!(result.subject, "Commit reviewed changes");
    assert_eq!(result.remaining_changes, Some(0));
    assert_hex(&result.commit, 40);
    assert_eq!(repo.git(&["status", "--porcelain"]), "");
    assert_eq!(repo.git(&["log", "-1", "--format=%s"]).trim(), "Commit reviewed changes");
}

/// ts: GitService detects a working-tree write that races isolated staging
#[test]
fn detects_a_working_tree_write_that_races_isolated_staging() {
    let repo = initial_repository();
    let root = repo.root().path().to_path_buf();
    let marker = root.join("race-triggered");
    let wrapper = write_script(
        &root.join("git-race-wrapper"),
        &format!(
            "#!/bin/sh\nif [ \"$1\" = add ] && [ ! -f '{}' ]; then\n  : > '{}'\n  printf 'changed during staging\\n' > '{}/README.md'\nfi\nexec git \"$@\"\n",
            marker.display(),
            marker.display(),
            repo.path().display()
        ),
    );
    repo.write("README.md", "reviewed\n");
    let service = fixture_service(repo.root(), Some(&wrapper), None);
    let review = service.review(repo.path(), None).unwrap();

    assert_eq!(
        service
            .commit(
                repo.path(),
                &CommitInput {
                    expected_snapshot: review.commit.snapshot.clone().unwrap(),
                    message: "Must not commit raced contents".into(),
                    mode: CommitMode::All,
                },
                None,
            )
            .map_err(|error| error.code),
        Err(GitErrorCode::StaleSnapshot)
    );
    assert_eq!(repo.git(&["log", "-1", "--format=%s"]).trim(), "Initial commit");
    assert_eq!(repo.git(&["diff", "--cached", "--name-only"]), "");
    assert_eq!(std::fs::read_to_string(repo.path().join("README.md")).unwrap(), "changed during staging\n");
}

/// ts: GitService staged-only commit preserves unstaged portions
#[test]
fn staged_only_commit_preserves_unstaged_portions() {
    let repo = initial_repository();
    let service = service_for(&repo);
    repo.write("README.md", "staged version\n");
    repo.git(&["add", "README.md"]);
    repo.write("README.md", "working version\n");
    let review = service.review(repo.path(), None).unwrap();

    let result = service
        .commit(
            repo.path(),
            &CommitInput {
                expected_snapshot: review.commit.snapshot.clone().unwrap(),
                message: "Commit staged version".into(),
                mode: CommitMode::Staged,
            },
            None,
        )
        .unwrap();
    assert_eq!(result.remaining_changes, Some(1));
    assert_eq!(repo.git(&["show", "HEAD:README.md"]).trim_end(), "staged version");
    assert_eq!(std::fs::read_to_string(repo.path().join("README.md")).unwrap(), "working version\n");
}

/// ts: GitService first commit works from an unborn repository
#[test]
fn first_commit_works_from_an_unborn_repository() {
    let root = TempRoot::new();
    let repository = init_repository_at(&root, "first-commit");
    std::fs::write(repository.join("README.md"), "first\n").unwrap();
    let service = fixture_service(&root, None, None);
    let review = service.review(&repository, None).unwrap();
    assert!(review.commit.allowed);

    let result = service
        .commit(
            &repository,
            &CommitInput {
                expected_snapshot: review.commit.snapshot.clone().unwrap(),
                message: "First commit".into(),
                mode: CommitMode::All,
            },
            None,
        )
        .unwrap();
    assert_eq!(result.branch, "main");
    assert_eq!(fixture_git(&repository, &root.home(), &["log", "-1", "--format=%s"]).trim(), "First commit");
}

/// ts: GitService disables commit when a complete content snapshot exceeds its bound
#[test]
fn disables_commit_when_a_complete_content_snapshot_exceeds_its_bound() {
    let repo = initial_repository();
    repo.write("README.md", "content exceeds the test snapshot bound\n");
    let review = fixture_service(repo.root(), None, None)
        .with_tuning(GitServiceTuning { snapshot_max_bytes: Some(8), ..GitServiceTuning::default() })
        .review(repo.path(), None)
        .unwrap();
    assert!(!review.commit.allowed);
    assert!(!review.commit.snapshot_complete);
    assert!(review.commit.snapshot.is_none());
    let reason = review.commit.reason.as_deref().unwrap_or_default();
    assert!(reason.contains("too large") || reason.contains("unsupported path"), "{reason}");
}

/// ts: GitService leaves the real index untouched when a commit hook refuses changes
#[test]
fn leaves_the_real_index_untouched_when_a_commit_hook_refuses_changes() {
    let repo = initial_repository();
    repo.write("README.md", "blocked\n");
    write_hook(&repo, "pre-commit", "echo blocked-by-test >&2\nexit 1");
    let service = service_for(&repo);
    let review = service.review(repo.path(), None).unwrap();

    let error = service
        .commit(
            repo.path(),
            &CommitInput {
                expected_snapshot: review.commit.snapshot.clone().unwrap(),
                message: "Blocked commit".into(),
                mode: CommitMode::All,
            },
            None,
        )
        .unwrap_err();
    assert!(error.message.contains("left the real Git index unchanged"), "{}", error.message);
    assert_eq!(repo.git(&["diff", "--cached", "--name-only"]), "");
    assert_eq!(repo.git(&["log", "-1", "--format=%s"]).trim(), "Initial commit");
}

/// ts: GitService rejects a hook-mutated isolated index without touching the real index
#[test]
fn rejects_a_hook_mutated_isolated_index_without_touching_the_real_index() {
    let repo = initial_repository();
    repo.write("README.md", "selected\n");
    write_hook(&repo, "pre-commit", "git reset -q HEAD -- README.md");
    let service = service_for(&repo);
    let review = service.review(repo.path(), None).unwrap();

    assert_eq!(
        service
            .commit(
                repo.path(),
                &CommitInput {
                    expected_snapshot: review.commit.snapshot.clone().unwrap(),
                    message: "Hook changed selection".into(),
                    mode: CommitMode::All,
                },
                None,
            )
            .map_err(|error| error.code),
        Err(GitErrorCode::StaleSnapshot)
    );
    assert_eq!(repo.git(&["diff", "--cached", "--name-only"]), "");
    assert_eq!(repo.git(&["log", "-1", "--format=%s"]).trim(), "Initial commit");
}

/// ts: GitService reports post-commit hook failure as a successful commit warning
#[test]
fn reports_post_commit_hook_failure_as_a_successful_commit_warning() {
    let repo = initial_repository();
    repo.write("README.md", "committed\n");
    write_hook(&repo, "post-commit", "echo post-commit-warning >&2\nexit 1");
    let service = service_for(&repo);
    let review = service.review(repo.path(), None).unwrap();

    let result = service
        .commit(
            repo.path(),
            &CommitInput {
                expected_snapshot: review.commit.snapshot.clone().unwrap(),
                message: "Commit despite post hook".into(),
                mode: CommitMode::All,
            },
            None,
        )
        .unwrap();
    assert!(result.warning.as_deref().unwrap_or_default().contains("post-commit hook"));
    assert_eq!(repo.git(&["log", "-1", "--format=%s"]).trim(), "Commit despite post hook");
    assert_eq!(repo.git(&["status", "--porcelain"]), "");
}

/// ts: GitService gives commit hooks the non-editor environment used by git commit -m
#[test]
fn gives_commit_hooks_the_non_editor_environment_used_by_git_commit_m() {
    let repo = initial_repository();
    repo.write("README.md", "noninteractive\n");
    write_hook(&repo, "pre-commit", "if [ \"$GIT_EDITOR\" != ':' ]; then echo unexpected-editor >&2; exit 1; fi");
    let service = service_for(&repo);
    let review = service.review(repo.path(), None).unwrap();

    service
        .commit(
            repo.path(),
            &CommitInput {
                expected_snapshot: review.commit.snapshot.clone().unwrap(),
                message: "Noninteractive hooks".into(),
                mode: CommitMode::All,
            },
            None,
        )
        .unwrap();
    assert_eq!(repo.git(&["log", "-1", "--format=%s"]).trim(), "Noninteractive hooks");
}

/// ts: GitService commits through the linked worktree's own index
#[test]
fn commits_through_the_linked_worktrees_own_index() {
    let repo = initial_repository();
    let linked = repo.root().dir("linked");
    repo.git(&["worktree", "add", "-b", "linked", linked.to_str().unwrap()]);
    std::fs::write(linked.join("README.md"), "linked change\n").unwrap();
    let service = service_for(&repo);
    let review = service.review(&linked, None).unwrap();

    let result = service
        .commit(
            &linked,
            &CommitInput {
                expected_snapshot: review.commit.snapshot.clone().unwrap(),
                message: "Commit linked worktree".into(),
                mode: CommitMode::All,
            },
            None,
        )
        .unwrap();
    assert_eq!(result.branch, "linked");
    assert_eq!(repo.git(&["status", "--porcelain"]), "");
    assert_eq!(
        fixture_git(&linked, &repo.root().home(), &["log", "-1", "--format=%s"]).trim(),
        "Commit linked worktree"
    );
    assert_eq!(repo.git(&["log", "-1", "--format=%s"]).trim(), "Initial commit");
}

/// ts: GitService refuses commit while another process owns the real index lock
#[test]
fn refuses_commit_while_another_process_owns_the_real_index_lock() {
    let repo = initial_repository();
    repo.write("README.md", "locked\n");
    let service = service_for(&repo);
    let review = service.review(repo.path(), None).unwrap();
    let lock_path = repo.path().join(".git/index.lock");
    std::fs::write(&lock_path, "owned elsewhere").unwrap();

    let error = service
        .commit(
            repo.path(),
            &CommitInput {
                expected_snapshot: review.commit.snapshot.clone().unwrap(),
                message: "Must not commit".into(),
                mode: CommitMode::All,
            },
            None,
        )
        .unwrap_err();
    assert!(error.message.contains("index is busy"), "{}", error.message);
    assert_eq!(repo.git(&["log", "-1", "--format=%s"]).trim(), "Initial commit");
    std::fs::remove_file(lock_path).unwrap();
}

/// ts: GitService compare-and-swaps HEAD instead of overwriting an external ref update
#[test]
fn compare_and_swaps_head_instead_of_overwriting_an_external_ref_update() {
    let repo = initial_repository();
    repo.write("README.md", "selected\n");
    write_hook(
        &repo,
        "pre-commit",
        "parent=$(git rev-parse HEAD)\ntree=$(git rev-parse 'HEAD^{tree}')\nexternal=$(git commit-tree \"$tree\" -p \"$parent\" -m 'External commit')\ngit update-ref refs/heads/main \"$external\" \"$parent\"",
    );
    let service = service_for(&repo);
    let review = service.review(repo.path(), None).unwrap();

    let error = service
        .commit(
            repo.path(),
            &CommitInput {
                expected_snapshot: review.commit.snapshot.clone().unwrap(),
                message: "Must not replace external commit".into(),
                mode: CommitMode::All,
            },
            None,
        )
        .unwrap_err();
    assert!(error.message.contains("No commit was created"), "{}", error.message);
    assert_eq!(repo.git(&["log", "-1", "--format=%s"]).trim(), "External commit");
    assert_eq!(repo.git(&["diff", "--cached", "--name-only"]), "");
}

/// ts: GitService review expands untracked folders into editable files
#[test]
fn review_expands_untracked_folders_into_editable_files() {
    let repo = initial_repository();
    std::fs::create_dir_all(repo.path().join("src")).unwrap();
    repo.write("src/new.ts", "export const added = true;\n");

    let service = service_for(&repo);
    let review = service.review(repo.path(), None).unwrap();
    assert_eq!(review.files.iter().map(|file| file.path.as_str()).collect::<Vec<_>>(), vec!["src/new.ts"]);
    let diff = service
        .diff(
            repo.path(),
            &DiffInput { expected_snapshot: review.commit.snapshot.clone().unwrap(), path: "src/new.ts".into() },
            None,
        )
        .unwrap();
    assert!(diff.patch.lines().any(|line| line == "+export const added = true;"));
}

/// ts: GitService reviews an untracked symlink as the link Git will commit
#[test]
fn reviews_an_untracked_symlink_as_the_link_git_will_commit() {
    let repo = initial_repository();
    let outside = repo.root().path().join("outside-target.txt");
    std::fs::write(&outside, "outside file contents\n").unwrap();
    std::os::unix::fs::symlink(&outside, repo.path().join("linked.txt")).unwrap();

    let service = service_for(&repo);
    let review = service.review(repo.path(), None).unwrap();
    assert_eq!(review.files[0].additions, Some(1));
    let diff = service
        .diff(
            repo.path(),
            &DiffInput { expected_snapshot: review.commit.snapshot.clone().unwrap(), path: "linked.txt".into() },
            None,
        )
        .unwrap();
    assert!(diff.patch.contains("new file mode 120000"));
    let target_line = format!("+{}", outside.display());
    assert!(diff.patch.lines().any(|line| line == target_line), "{}", diff.patch);
    assert!(!diff.patch.contains("outside file contents"));

    service
        .commit(
            repo.path(),
            &CommitInput {
                expected_snapshot: review.commit.snapshot.clone().unwrap(),
                message: "Add reviewed symlink".into(),
                mode: CommitMode::All,
            },
            None,
        )
        .unwrap();
    assert!(repo.git(&["ls-tree", "HEAD", "linked.txt"]).starts_with("120000 blob "));
    assert_eq!(repo.git(&["show", "HEAD:linked.txt"]).trim_end_matches('\n'), outside.display().to_string());
}

/// ts: GitService reviews untracked regular-file modes, newlines, and literal path characters exactly
#[test]
fn reviews_untracked_regular_file_modes_newlines_and_literal_path_characters_exactly() {
    let repo = initial_repository();
    let executable = repo.path().join("tool.sh");
    std::fs::write(&executable, "#!/bin/sh\nprintf ready").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    repo.write("back\\slash.txt", "literal path\n");
    let service = service_for(&repo);

    let mut review = service.review(repo.path(), None).unwrap();
    let mut executable_diff = service
        .diff(
            repo.path(),
            &DiffInput { expected_snapshot: review.commit.snapshot.clone().unwrap(), path: "tool.sh".into() },
            None,
        )
        .unwrap();
    assert!(executable_diff.patch.contains("new file mode 100755"));
    assert!(executable_diff.patch.contains("\\ No newline at end of file"));
    let literal = service
        .diff(
            repo.path(),
            &DiffInput { expected_snapshot: review.commit.snapshot.clone().unwrap(), path: "back\\slash.txt".into() },
            None,
        )
        .unwrap();
    assert!(
        literal.patch.lines().any(|line| line == r#"diff --git "a/back\\slash.txt" "b/back\\slash.txt""#),
        "{}",
        literal.patch
    );
    assert!(!literal.patch.contains("a/back/slash.txt"));

    repo.git(&["config", "core.fileMode", "false"]);
    review = service.review(repo.path(), None).unwrap();
    executable_diff = service
        .diff(
            repo.path(),
            &DiffInput { expected_snapshot: review.commit.snapshot.clone().unwrap(), path: "tool.sh".into() },
            None,
        )
        .unwrap();
    assert!(executable_diff.patch.contains("new file mode 100644"));
    service
        .commit(
            repo.path(),
            &CommitInput {
                expected_snapshot: review.commit.snapshot.clone().unwrap(),
                message: "Add reviewed regular files".into(),
                mode: CommitMode::All,
            },
            None,
        )
        .unwrap();
    assert!(repo.git(&["ls-tree", "HEAD", "tool.sh"]).starts_with("100644 blob "));
}

/// ts: GitService review uses final working contents for staged-and-edited files before the first commit
#[test]
fn review_uses_final_working_contents_for_staged_and_edited_files_before_the_first_commit() {
    let root = TempRoot::new();
    let repository = init_repository_at(&root, "unborn-review");
    std::fs::write(repository.join("first.txt"), "staged\n").unwrap();
    fixture_git(&repository, &root.home(), &["add", "first.txt"]);
    std::fs::write(repository.join("first.txt"), "working\ncopy\n").unwrap();

    let review = fixture_service(&root, None, None).review(&repository, None).unwrap();
    assert_eq!(review.branch.as_deref(), Some("main"));
    assert_eq!(review.summary.file_count, 1);
    assert_eq!(review.summary.additions, 2);
    assert_eq!(review.summary.deletions, 0);
    assert_eq!(review.summary.unavailable_stats, 0);
    assert_eq!(review.summary.staged_files, 1);
    assert_eq!(review.summary.unstaged_files, 1);
    assert_eq!(review.summary.conflicted_files, 0);
    assert_eq!(review.files[0].additions, Some(2));
}

/// ts: GitService marks an oversized review diff as truncated
#[test]
fn marks_an_oversized_review_diff_as_truncated() {
    let repo = initial_repository();
    repo.write("README.md", &"changed line\n".repeat(300));
    let service =
        fixture_service(repo.root(), None, Some(Overrides { max_buffer_bytes: Some(700), ..Overrides::default() }));
    let review = service.review(repo.path(), None).unwrap();
    let diff = service
        .diff(
            repo.path(),
            &DiffInput { expected_snapshot: review.commit.snapshot.clone().unwrap(), path: "README.md".into() },
            None,
        )
        .unwrap();
    assert!(diff.truncated);
    assert!(diff.patch.lines().any(|line| line.starts_with("diff --git")));
}

/// ts: GitService serializes mutations by common directory
#[test]
fn serializes_mutations_by_common_directory() {
    let repo = initial_repository();
    let service = std::sync::Arc::new(service_for(&repo));
    let path = repo.path().to_path_buf();
    let first = {
        let (service, path) = (std::sync::Arc::clone(&service), path.clone());
        std::thread::spawn(move || service.create_branch(&path, "feature/first", None))
    };
    let second = {
        let (service, path) = (std::sync::Arc::clone(&service), path.clone());
        std::thread::spawn(move || service.create_branch(&path, "feature/second", None))
    };
    first.join().unwrap().unwrap();
    second.join().unwrap().unwrap();

    let refs = repo.git(&["for-each-ref", "--format=%(refname:short)", "refs/heads/feature"]);
    let mut refs: Vec<&str> = refs.lines().filter(|line| !line.is_empty()).collect();
    refs.sort_unstable();
    assert_eq!(refs, vec!["feature/first", "feature/second"]);

    assert!(service.create_branch(repo.path(), "feature/first", None).is_err());
    service.create_branch(repo.path(), "feature/after-failure", None).unwrap();
    assert_eq!(repo.git(&["branch", "--show-current"]).trim(), "feature/after-failure");
}

/// ts: GitService diff rendering never executes repository textconv commands
#[test]
fn diff_rendering_never_executes_repository_textconv_commands() {
    let repo = initial_repository();
    let root = repo.root().path().to_path_buf();
    let marker = root.join("textconv-ran");
    let driver = write_script(
        &root.join("textconv-driver"),
        &format!("#!/bin/sh\n: > '{}'\nif [ -n \"$1\" ]; then cat \"$1\"; fi\n", marker.display()),
    );
    repo.git(&["config", "diff.aiden.textconv", &driver]);
    repo.write(".gitattributes", "*.txt diff=aiden\n");
    repo.write("sample.txt", "base\n");
    repo.git(&["add", ".gitattributes", "sample.txt"]);
    repo.git(&["commit", "-q", "--no-gpg-sign", "-m", "Textconv base"]);
    repo.git(&["branch", "comparison-base"]);

    let service = service_for(&repo);
    repo.write("sample.txt", "working\n");
    let working_review = service.review(repo.path(), None).unwrap();
    let working_diff = service
        .diff(
            repo.path(),
            &DiffInput {
                expected_snapshot: working_review.commit.snapshot.clone().unwrap(),
                path: "sample.txt".into(),
            },
            None,
        )
        .unwrap();
    assert!(working_diff.patch.lines().any(|line| line == "+working"));
    assert!(!marker.exists());

    repo.git(&["add", "sample.txt"]);
    repo.git(&["commit", "-q", "--no-gpg-sign", "-m", "Textconv change"]);
    drop(std::fs::remove_file(&marker));
    let comparison = service.compare(repo.path(), "refs/heads/comparison-base", None).unwrap();
    let comparison_diff = service
        .comparison_diff(
            repo.path(),
            &ComparisonDiffInput {
                expected_head: comparison.expected_head.clone(),
                expected_target: comparison.expected_target.clone(),
                merge_base: comparison.merge_base.clone(),
                path: "sample.txt".into(),
                target_ref: comparison.target_ref.clone(),
            },
            None,
        )
        .unwrap();
    assert!(comparison_diff.patch.lines().any(|line| line == "+working"));
    assert!(!marker.exists());
}

/// ts: GitService compares the current branch from the merge base and freezes per-file diffs
#[test]
fn compares_the_current_branch_from_the_merge_base_and_freezes_per_file_diffs() {
    let repo = initial_repository();
    repo.git(&["branch", "comparison-base"]);
    repo.write("README.md", "changed\n");
    repo.git(&["commit", "-q", "--no-gpg-sign", "-am", "Change on main"]);
    repo.write("other.txt", "other\n");
    repo.git(&["add", "other.txt"]);
    repo.git(&["commit", "-q", "--no-gpg-sign", "-m", "Other"]);

    let service = service_for(&repo);
    let comparison = service.compare(repo.path(), "refs/heads/comparison-base", None).unwrap();
    assert_eq!(comparison.target_label, "comparison-base");
    assert_eq!(comparison.ahead, 2);
    assert_eq!(comparison.behind, 0);
    assert_eq!(comparison.files.len(), 2);
    assert_hex(&comparison.snapshot, 64);
    let diff = service
        .comparison_diff(
            repo.path(),
            &ComparisonDiffInput {
                expected_head: comparison.expected_head.clone(),
                expected_target: comparison.expected_target.clone(),
                merge_base: comparison.merge_base.clone(),
                path: "README.md".into(),
                target_ref: comparison.target_ref.clone(),
            },
            None,
        )
        .unwrap();
    assert!(diff.patch.lines().any(|line| line == "+changed"));
}

/// ts: GitService branch comparison stays inside a nested workspace and rejects unrelated history
#[test]
fn branch_comparison_stays_inside_a_nested_workspace_and_rejects_unrelated_history() {
    let repo = initial_repository();
    let nested = repo.path().join("packages/app");
    std::fs::create_dir_all(&nested).unwrap();
    repo.write("packages/app/inside.txt", "base\n");
    repo.write("outside.txt", "base\n");
    repo.git(&["add", "."]);
    repo.git(&["commit", "-q", "--no-gpg-sign", "-m", "Nested base"]);
    repo.git(&["branch", "base"]);
    repo.write("packages/app/inside.txt", "changed\n");
    repo.write("packages/app/packages/app/deep.txt", "deep\n");
    repo.write("outside.txt", "changed\n");
    repo.git(&["add", "."]);
    repo.git(&["commit", "-q", "--no-gpg-sign", "-m", "Scoped changes"]);

    let service = service_for(&repo);
    let comparison = service.compare(&nested, "refs/heads/base", None).unwrap();
    assert_eq!(
        comparison.files.iter().map(|file| file.path.as_str()).collect::<Vec<_>>(),
        vec!["inside.txt", "packages/app/deep.txt"]
    );
    let nested_diff = service
        .comparison_diff(
            &nested,
            &ComparisonDiffInput {
                expected_head: comparison.expected_head.clone(),
                expected_target: comparison.expected_target.clone(),
                merge_base: comparison.merge_base.clone(),
                path: "packages/app/deep.txt".into(),
                target_ref: comparison.target_ref.clone(),
            },
            None,
        )
        .unwrap();
    assert!(nested_diff.patch.lines().any(|line| line == "+deep"));

    repo.git(&["switch", "--orphan", "unrelated"]);
    repo.write("unrelated.txt", "unrelated\n");
    repo.git(&["add", "unrelated.txt"]);
    repo.git(&["commit", "-q", "--no-gpg-sign", "-m", "Unrelated root"]);
    repo.git(&["switch", "main"]);
    assert_eq!(
        service.compare(repo.path(), "refs/heads/unrelated", None).map_err(|error| error.code),
        Err(GitErrorCode::InvalidRef)
    );
}

/// The push input for a capability.
fn push_input(capability: &aiden_git::PushCapability, remote: &str, destination: &str) -> PushInput {
    PushInput {
        destination_branch: destination.to_owned(),
        expected_branch: capability.branch.clone().unwrap(),
        expected_head: capability.expected_head.clone().unwrap(),
        expected_remote_identity: capability.remote_identities.get(remote).unwrap().clone(),
        remote: remote.to_owned(),
        set_upstream: false,
    }
}

pub(crate) fn make_remote(root: &TempRoot, name: &str) -> PathBuf {
    let dir = root.dir(name);
    fixture_git(&dir, &root.home(), &["init", "-q", "--bare", "--initial-branch=main"]);
    dir
}

fn remote_head(remote: &Path, home: &Path, reference: &str) -> String {
    fixture_git(remote, home, &["rev-parse", reference]).trim().to_owned()
}

/// ts: GitService pushes an immutable reviewed head to an explicit remote branch without fetching
#[test]
fn pushes_an_immutable_reviewed_head_to_an_explicit_remote_branch_without_fetching() {
    let repo = initial_repository();
    let root = repo.root();
    let remote = make_remote(root, "remote.git");
    let log = root.path().join("git-commands.log");
    let wrapper = write_script(
        &root.path().join("git-log-wrapper"),
        &format!("#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nexec git \"$@\"\n", log.display()),
    );
    repo.git(&["remote", "add", "upstream", remote.to_str().unwrap()]);
    repo.git(&["config", "push.recurseSubmodules", "only"]);
    let service = fixture_service(root, Some(&wrapper), None);
    let capability = service.push_capability(repo.path(), None).unwrap();
    assert!(capability.allowed);
    assert_eq!(capability.suggested_remote.as_deref(), Some("upstream"));
    assert_eq!(capability.destination_branch.as_deref(), Some("main"));

    let result = service.push(repo.path(), &push_input(&capability, "upstream", "review/main"), None).unwrap();
    assert_eq!(result.remote, "upstream");
    assert_eq!(result.destination_branch, "review/main");
    assert_eq!(remote_head(&remote, &root.home(), "refs/heads/review/main"), capability.expected_head.clone().unwrap());
    repo.git(&["config", "push.recurseSubmodules", "on-demand"]);
    service.push(repo.path(), &push_input(&capability, "upstream", "review/on-demand"), None).unwrap();
    assert_eq!(
        remote_head(&remote, &root.home(), "refs/heads/review/on-demand"),
        capability.expected_head.clone().unwrap()
    );
    let commands = std::fs::read_to_string(&log).unwrap();
    let push_line = commands
        .lines()
        .find(|line| line.starts_with("push --porcelain --no-force --no-mirror --no-prune --no-follow-tags --no-recurse-submodules -- aiden-reviewed-"))
        .unwrap_or_else(|| panic!("no reviewed push command in: {commands}"));
    assert!(push_line.contains(":refs/heads/review/main"), "{push_line}");
    assert!(!commands.lines().any(|line| line.split_whitespace().any(|part| part == "fetch")));
    assert!(!commands.contains(&format!("+{}:refs/heads/review/main", capability.expected_head.clone().unwrap())));
}

/// ts: GitService runs pre-push once with the reviewed remote name, URL, and ref update
#[test]
fn runs_pre_push_once_with_the_reviewed_remote_name_url_and_ref_update() {
    let repo = initial_repository();
    let root = repo.root();
    let remote = make_remote(root, "remote.git");
    repo.git(&["remote", "add", "origin", remote.to_str().unwrap()]);
    let hook_log = root.path().join("pre-push.log");
    let service = service_for(&repo);
    let capability = service.push_capability(repo.path(), None).unwrap();
    let expected_head = capability.expected_head.clone().unwrap();
    let expected_stdin =
        format!("{expected_head} {expected_head} refs/heads/review/hook {}\n", "0".repeat(expected_head.len()));
    let hook = format!(
        "#!/bin/sh\n{{ printf 'args=%s|%s\\n' \"$1\" \"$2\"; printf 'stdin='; cat; printf '\\n'; }} > '{}'\n",
        hook_log.display()
    );
    repo.write(".git/hooks/pre-push", &hook);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(repo.path().join(".git/hooks/pre-push"), std::fs::Permissions::from_mode(0o700))
            .unwrap();
    }

    service.push(repo.path(), &push_input(&capability, "origin", "review/hook"), None).unwrap();

    let first = std::fs::read_to_string(&hook_log).unwrap();
    assert_eq!(first.lines().next().unwrap(), format!("args=origin|{}", remote.display()));
    assert_eq!(first.lines().nth(1).unwrap(), format!("stdin={}", expected_stdin.trim_end()));
    assert_eq!(remote_head(&remote, &root.home(), "refs/heads/review/hook"), expected_head);

    service.push(repo.path(), &push_input(&capability, "origin", "review/hook"), None).unwrap();
    let second = std::fs::read_to_string(&hook_log).unwrap();
    assert_eq!(second.lines().next().unwrap(), format!("args=origin|{}", remote.display()));
    assert_eq!(second.lines().nth(1).unwrap(), "stdin=");
}

/// ts: GitService pushes through a receive-pack-only transport without probing upload-pack
#[test]
fn pushes_through_a_receive_pack_only_transport_without_probing_upload_pack() {
    let repo = initial_repository();
    let root = repo.root();
    let remote = make_remote(root, "push-only.git");
    let transport = write_script(
        &root.path().join("receive-pack-only"),
        "#!/bin/sh\nservice=$1\nif [ \"$service\" != git-receive-pack ]; then echo 'upload-pack denied' >&2; exit 43; fi\nexec \"$service\" \"$2\"\n",
    );
    repo.git(&["config", "protocol.ext.allow", "always"]);
    repo.git(&["remote", "add", "origin", &format!("ext::{transport} %S {}", remote.display())]);
    let service = service_for(&repo);
    let capability = service.push_capability(repo.path(), None).unwrap();

    service.push(repo.path(), &push_input(&capability, "origin", "main"), None).unwrap();
    assert_eq!(remote_head(&remote, &root.home(), "refs/heads/main"), capability.expected_head.clone().unwrap());
}

/// ts: GitService does not treat a rejected push as success when the remote was already exact
#[test]
fn does_not_treat_a_rejected_push_as_success_when_the_remote_was_already_exact() {
    let repo = initial_repository();
    let root = repo.root();
    let remote = make_remote(root, "remote.git");
    repo.git(&["remote", "add", "origin", remote.to_str().unwrap()]);
    repo.git(&["push", "origin", "main"]);
    let wrapper = write_script(
        &root.path().join("git-push-rejected"),
        "#!/bin/sh\nif [ \"$1\" = push ]; then echo 'pre-push policy rejected this push' >&2; exit 1; fi\nexec git \"$@\"\n",
    );
    let service = fixture_service(root, Some(&wrapper), None);
    let capability = service.push_capability(repo.path(), None).unwrap();

    let error = service.push(repo.path(), &push_input(&capability, "origin", "main"), None).unwrap_err();
    assert_eq!(error.code, GitErrorCode::CommandFailed);
    assert!(error.message.contains("pre-push policy rejected"), "{}", error.message);
    assert_eq!(remote_head(&remote, &root.home(), "refs/heads/main"), capability.expected_head.clone().unwrap());
}

/// ts: GitService explains unavailable push states without widening a nested workspace
#[test]
fn explains_unavailable_push_states_without_widening_a_nested_workspace() {
    let repo = initial_repository();
    let root = repo.root();
    let remote = root.dir("remote.git");
    let nested = repo.path().join("packages/app");
    std::fs::create_dir_all(&nested).unwrap();
    let service = service_for(&repo);

    let no_remote = service.push_capability(repo.path(), None).unwrap();
    assert!(!no_remote.allowed);
    assert!(no_remote.reason.as_deref().unwrap_or_default().contains("Add a Git remote"));

    fixture_git(&remote, &root.home(), &["init", "-q", "--bare", "--initial-branch=main"]);
    repo.git(&["remote", "add", "origin", remote.to_str().unwrap()]);
    let nested_capability = service.push_capability(&nested, None).unwrap();
    assert!(!nested_capability.allowed);
    assert!(!nested_capability.repository_root);
    assert!(nested_capability.reason.as_deref().unwrap_or_default().contains("repository root"));

    repo.git(&["switch", "--detach"]);
    let detached = service.push_capability(repo.path(), None).unwrap();
    assert!(!detached.allowed);
    assert!(detached.reason.as_deref().unwrap_or_default().contains("local branch"));
}

/// ts: GitService refreshes an existing upstream tracking ref after every reviewed push
#[test]
fn refreshes_an_existing_upstream_tracking_ref_after_every_reviewed_push() {
    let repo = initial_repository();
    let root = repo.root();
    let remote = make_remote(root, "remote.git");
    repo.git(&["remote", "add", "origin", remote.to_str().unwrap()]);
    let service = service_for(&repo);

    let initial = service.push_capability(repo.path(), None).unwrap();
    let mut first_input = push_input(&initial, "origin", "main");
    first_input.set_upstream = true;
    service.push(repo.path(), &first_input, None).unwrap();
    assert_eq!(repo.git(&["rev-parse", "refs/remotes/origin/main"]).trim(), initial.expected_head.clone().unwrap());

    repo.write("second.txt", "second\n");
    repo.git(&["add", "second.txt"]);
    repo.git(&["commit", "-q", "--no-gpg-sign", "-m", "Second push"]);
    let second = service.push_capability(repo.path(), None).unwrap();
    assert_eq!(second.upstream.as_deref(), Some("origin/main"));
    assert_eq!(second.ahead, 1);
    let result = service.push(repo.path(), &push_input(&second, "origin", "main"), None).unwrap();

    assert_eq!(result.warning, None);
    assert_eq!(remote_head(&remote, &root.home(), "refs/heads/main"), second.expected_head.clone().unwrap());
    assert_eq!(repo.git(&["rev-parse", "refs/remotes/origin/main"]).trim(), second.expected_head.clone().unwrap());
    let refreshed = service.push_capability(repo.path(), None).unwrap();
    assert_eq!(refreshed.ahead, 0);
    assert_eq!(refreshed.behind, 0);
}

/// ts: GitService preserves remote-scoped receive-pack policy on its frozen alias
#[test]
fn preserves_remote_scoped_receive_pack_policy_on_its_frozen_alias() {
    let repo = initial_repository();
    let root = repo.root();
    let remote = make_remote(root, "remote.git");
    repo.git(&["remote", "add", "origin", remote.to_str().unwrap()]);
    let receive_pack = write_script(
        &root.path().join("reject-receive-pack"),
        "#!/bin/sh\necho 'receive-pack policy refused push' >&2\nexit 42\n",
    );
    repo.git(&["config", "remote.origin.receivepack", &receive_pack]);
    let service = service_for(&repo);
    let capability = service.push_capability(repo.path(), None).unwrap();

    let error = service.push(repo.path(), &push_input(&capability, "origin", "main"), None).unwrap_err();
    assert_eq!(error.code, GitErrorCode::CommandFailed);
    assert!(error.message.contains("receive-pack policy"), "{}", error.message);
    assert!(
        std::process::Command::new("git")
            .current_dir(&remote)
            .env_clear()
            .envs(aiden_testkit::git::hardened_env(&root.home()))
            .args(["rev-parse", "refs/heads/main"])
            .output()
            .map(|output| !output.status.success())
            .unwrap_or(true)
    );
}

/// ts: GitService rejects stale and non-fast-forward pushes without forcing
#[test]
fn rejects_stale_and_non_fast_forward_pushes_without_forcing() {
    let repo = initial_repository();
    let root = repo.root();
    let remote = make_remote(root, "remote.git");
    repo.git(&["remote", "add", "origin", remote.to_str().unwrap()]);
    let service = service_for(&repo);
    let initial = service.push_capability(repo.path(), None).unwrap();
    let mut initial_input = push_input(&initial, "origin", "main");
    initial_input.set_upstream = true;
    service.push(repo.path(), &initial_input, None).unwrap();

    repo.git(&["switch", "-c", "feature"]);
    assert_eq!(
        service.push(repo.path(), &push_input(&initial, "origin", "main"), None).map_err(|error| error.code),
        Err(GitErrorCode::StaleSnapshot)
    );
    assert_eq!(repo.git(&["for-each-ref", "--format=%(upstream:short)", "refs/heads/feature"]).trim(), "");
    repo.git(&["switch", "main"]);

    repo.write("local.txt", "local\n");
    repo.git(&["add", "local.txt"]);
    repo.git(&["commit", "-q", "--no-gpg-sign", "-m", "Local diverged"]);
    assert_eq!(
        service.push(repo.path(), &push_input(&initial, "origin", "main"), None).map_err(|error| error.code),
        Err(GitErrorCode::StaleSnapshot)
    );

    let peer = root.path().join("peer");
    fixture_git(root.path(), &root.home(), &["clone", remote.to_str().unwrap(), peer.to_str().unwrap()]);
    fixture_git(&peer, &root.home(), &["config", "user.email", "peer@example.test"]);
    fixture_git(&peer, &root.home(), &["config", "user.name", "Peer Test"]);
    std::fs::write(peer.join("remote.txt"), "remote\n").unwrap();
    fixture_git(&peer, &root.home(), &["add", "remote.txt"]);
    fixture_git(&peer, &root.home(), &["commit", "-q", "--no-gpg-sign", "-m", "Remote diverged"]);
    fixture_git(&peer, &root.home(), &["push", "origin", "main"]);
    let remote_head_sha = remote_head(&remote, &root.home(), "refs/heads/main");
    let diverged = service.push_capability(repo.path(), None).unwrap();
    assert_eq!(
        service.push(repo.path(), &push_input(&diverged, "origin", "main"), None).map_err(|error| error.code),
        Err(GitErrorCode::CommandFailed)
    );
    assert_eq!(remote_head(&remote, &root.home(), "refs/heads/main"), remote_head_sha);
}

/// ts: GitService does not mutate upstream configuration after a cancelled push reconciles
#[test]
fn does_not_mutate_upstream_configuration_after_a_cancelled_push_reconciles() {
    let repo = initial_repository();
    let root = repo.root();
    let remote = make_remote(root, "remote.git");
    repo.git(&["remote", "add", "origin", remote.to_str().unwrap()]);
    let cancel = aiden_git::CancelToken::new();
    let watcher = {
        let cancel = cancel.clone();
        std::thread::spawn(move || {
            aiden_git::runner::pause(std::time::Duration::from_millis(150));
            cancel.cancel();
        })
    };
    let service = service_for(&repo);
    let capability = service.push_capability(repo.path(), None).unwrap();
    let mut input = push_input(&capability, "origin", "main");
    input.set_upstream = true;
    let result = service.push(repo.path(), &input, Some(&cancel));
    watcher.join().unwrap();

    match result {
        Ok(result) => {
            assert!(
                result.warning.as_deref().unwrap_or_default().contains("cancelled request"),
                "{:?}",
                result.warning
            );
            assert!(!result.upstream_set);
        }
        Err(error) => assert_eq!(error.code, GitErrorCode::Aborted),
    }
    assert_eq!(repo.git(&["for-each-ref", "--format=%(upstream:short)", "refs/heads/main"]).trim(), "");
}

/// ts: GitService reconciles a push timeout against the exact remote ref
#[test]
fn reconciles_a_push_timeout_against_the_exact_remote_ref() {
    let repo = initial_repository();
    let root = repo.root();
    let remote = make_remote(root, "remote.git");
    repo.git(&["remote", "add", "origin", remote.to_str().unwrap()]);
    let wrapper = write_script(
        &root.path().join("git-push-timeout"),
        "#!/bin/sh\nif [ \"$1\" = push ]; then\n  git \"$@\"\n  status=$?\n  if [ \"$status\" -eq 0 ]; then sleep 2; fi\n  exit $status\nfi\nexec git \"$@\"\n",
    );
    let service = fixture_service(root, Some(&wrapper), None)
        .with_tuning(GitServiceTuning { push_timeout_ms: Some(500), ..GitServiceTuning::default() });
    let capability = service.push_capability(repo.path(), None).unwrap();
    let result = service.push(repo.path(), &push_input(&capability, "origin", "main"), None).unwrap();
    assert!(result.warning.as_deref().unwrap_or_default().contains("stopped responding"), "{:?}", result.warning);
    assert_eq!(remote_head(&remote, &root.home(), "refs/heads/main"), capability.expected_head.clone().unwrap());
}

/// ts: GitService never reconciles a timed-out pre-push hook as a completed transport
#[test]
fn never_reconciles_a_timed_out_pre_push_hook_as_a_completed_transport() {
    let repo = initial_repository();
    let root = repo.root();
    let remote = make_remote(root, "remote.git");
    repo.git(&["remote", "add", "origin", remote.to_str().unwrap()]);
    repo.git(&["push", "origin", "main"]);
    write_hook(&repo, "pre-push", "sleep 2");
    let service = fixture_service(root, None, None)
        .with_tuning(GitServiceTuning { push_timeout_ms: Some(100), ..GitServiceTuning::default() });
    let capability = service.push_capability(repo.path(), None).unwrap();
    assert_eq!(
        service.push(repo.path(), &push_input(&capability, "origin", "main"), None).map_err(|error| error.code),
        Err(GitErrorCode::Timeout)
    );
}

/// ts: GitService gives pre-push hooks their own timeout budget while keeping Git transport bounded by pushTimeoutMs
#[test]
fn gives_pre_push_hooks_their_own_timeout_budget() {
    let repo = initial_repository();
    let root = repo.root();
    let remote = make_remote(root, "remote.git");
    repo.git(&["remote", "add", "origin", remote.to_str().unwrap()]);

    // A slow pre-push hook (700ms) succeeds even when pushTimeoutMs is 400ms.
    write_hook(&repo, "pre-push", "sleep 0.7");
    let hook_budget = fixture_service(root, None, None).with_tuning(GitServiceTuning {
        push_timeout_ms: Some(400),
        pre_push_hook_timeout_ms: Some(5_000),
        ..GitServiceTuning::default()
    });
    let first = hook_budget.push_capability(repo.path(), None).unwrap();
    let first_result = hook_budget.push(repo.path(), &push_input(&first, "origin", "main"), None).unwrap();
    assert_eq!(first_result.warning, None);
    assert_eq!(remote_head(&remote, &root.home(), "refs/heads/main"), first.expected_head.clone().unwrap());

    // Once the hook finishes, a stalled transport is cut off by pushTimeoutMs, not the hook budget.
    repo.write("second.txt", "second commit\n");
    repo.git(&["add", "second.txt"]);
    repo.git(&["commit", "-q", "--no-gpg-sign", "-m", "second commit"]);
    write_hook(&repo, "pre-push", "sleep 0.05");
    let stall = write_script(
        &root.path().join("git-push-transport-stall"),
        "#!/bin/sh\nif [ \"$1\" = push ]; then\n  git \"$@\"\n  status=$?\n  if [ \"$status\" -eq 0 ]; then sleep 6; fi\n  exit $status\nfi\nexec git \"$@\"\n",
    );
    let bounded = fixture_service(root, Some(&stall), None).with_tuning(GitServiceTuning {
        push_timeout_ms: Some(400),
        pre_push_hook_timeout_ms: Some(10_000),
        ..GitServiceTuning::default()
    });
    let second = bounded.push_capability(repo.path(), None).unwrap();
    let clock = aiden_core::SystemClock::new();
    let started = aiden_core::Clock::monotonic(&clock);
    let second_result = bounded.push(repo.path(), &push_input(&second, "origin", "main"), None).unwrap();
    let elapsed = aiden_core::Clock::monotonic(&clock).saturating_sub(started);
    assert!(
        second_result.warning.as_deref().unwrap_or_default().to_lowercase().contains("stopped responding"),
        "{:?}",
        second_result.warning
    );
    assert!(elapsed.as_millis() < 4_500, "expected the transport deadline, took {elapsed:?}");
    assert_eq!(remote_head(&remote, &root.home(), "refs/heads/main"), second.expected_head.clone().unwrap());

    // A hook that stalls past prePushHookTimeoutMs still fails closed with timeout.
    repo.write("third.txt", "third commit\n");
    repo.git(&["add", "third.txt"]);
    repo.git(&["commit", "-q", "--no-gpg-sign", "-m", "third commit"]);
    write_hook(&repo, "pre-push", "sleep 2");
    let stalled_hook = fixture_service(root, None, None).with_tuning(GitServiceTuning {
        push_timeout_ms: Some(5_000),
        pre_push_hook_timeout_ms: Some(100),
        ..GitServiceTuning::default()
    });
    let third = stalled_hook.push_capability(repo.path(), None).unwrap();
    assert_eq!(
        stalled_hook.push(repo.path(), &push_input(&third, "origin", "main"), None).map_err(|error| error.code),
        Err(GitErrorCode::Timeout)
    );
}

/// ts: GitService keeps pre-push and receive-pack on one remote advertisement
#[test]
fn keeps_pre_push_and_receive_pack_on_one_remote_advertisement() {
    let repo = initial_repository();
    let root = repo.root();
    let remote = make_remote(root, "remote.git");
    repo.git(&["remote", "add", "origin", remote.to_str().unwrap()]);
    repo.git(&["push", "origin", "main"]);
    repo.write("step.txt", "B\n");
    repo.git(&["add", "step.txt"]);
    repo.git(&["commit", "-q", "--no-gpg-sign", "-m", "Commit B"]);
    let commit_b = repo.git(&["rev-parse", "HEAD"]).trim().to_owned();
    repo.write("step.txt", "C\n");
    repo.git(&["commit", "-q", "--no-gpg-sign", "-am", "Commit C"]);
    write_hook(&repo, "pre-push", &format!("git push --no-verify origin '{commit_b}:refs/heads/main'"));
    let service = service_for(&repo);
    let capability = service.push_capability(repo.path(), None).unwrap();

    assert_eq!(
        service.push(repo.path(), &push_input(&capability, "origin", "main"), None).map_err(|error| error.code),
        Err(GitErrorCode::CommandFailed)
    );
    assert_eq!(remote_head(&remote, &root.home(), "refs/heads/main"), commit_b);
}

/// ts: GitService retries push capability until branch and HEAD form one snapshot
#[test]
fn retries_push_capability_until_branch_and_head_form_one_snapshot() {
    let repo = initial_repository();
    let root = repo.root();
    let marker = root.path().join("push-capability-interleaved");
    repo.git(&["switch", "-c", "feature"]);
    repo.write("feature.txt", "feature\n");
    repo.git(&["add", "feature.txt"]);
    repo.git(&["commit", "-q", "--no-gpg-sign", "-m", "Feature head"]);
    let feature_head = repo.git(&["rev-parse", "HEAD"]).trim().to_owned();
    repo.git(&["switch", "main"]);
    let wrapper = write_script(
        &root.path().join("git-push-capability-race"),
        &format!(
            "#!/bin/sh\nif [ \"$1\" = symbolic-ref ] && [ \"$2\" = --quiet ] && [ \"$3\" = HEAD ] && [ ! -f '{}' ]; then\n  : > '{}'\n  git switch feature >/dev/null 2>&1 || exit $?\nfi\nexec git \"$@\"\n",
            marker.display(),
            marker.display()
        ),
    );
    let service = fixture_service(root, Some(&wrapper), None);
    let capability = service.push_capability(repo.path(), None).unwrap();
    assert_eq!(capability.branch.as_deref(), Some("feature"));
    assert_eq!(capability.expected_head.as_deref(), Some(feature_head.as_str()));
    assert_eq!(repo.git(&["symbolic-ref", "--short", "HEAD"]).trim(), "feature");
}

/// ts: GitService freezes the reviewed push endpoint through timeout reconciliation
#[test]
fn freezes_the_reviewed_push_endpoint_through_timeout_reconciliation() {
    let repo = initial_repository();
    let root = repo.root();
    let reviewed = make_remote(root, "reviewed.git");
    let replacement = make_remote(root, "replacement.git");
    repo.git(&["remote", "add", "origin", reviewed.to_str().unwrap()]);
    let wrapper = write_script(
        &root.path().join("git-freeze-push-endpoint"),
        &format!(
            "#!/bin/sh\nif [ \"$1\" = push ]; then\n  git config remote.origin.url '{}'\n  git \"$@\"\n  status=$?\n  if [ \"$status\" -eq 0 ]; then sleep 3; fi\n  exit $status\nfi\nexec git \"$@\"\n",
            replacement.display()
        ),
    );
    let service = fixture_service(root, Some(&wrapper), None)
        .with_tuning(GitServiceTuning { push_timeout_ms: Some(1_500), ..GitServiceTuning::default() });
    let capability = service.push_capability(repo.path(), None).unwrap();
    let result = service.push(repo.path(), &push_input(&capability, "origin", "main"), None).unwrap();
    assert!(result.warning.as_deref().unwrap_or_default().contains("stopped responding"), "{:?}", result.warning);
    assert_eq!(remote_head(&reviewed, &root.home(), "refs/heads/main"), capability.expected_head.clone().unwrap());
    assert!(
        std::process::Command::new("git")
            .current_dir(&replacement)
            .env_clear()
            .envs(aiden_testkit::git::hardened_env(&root.home()))
            .args(["rev-parse", "refs/heads/main"])
            .output()
            .map(|output| !output.status.success())
            .unwrap_or(true)
    );
    assert_eq!(repo.git(&["remote", "get-url", "origin"]).trim(), replacement.to_string_lossy());
}

/// ts: GitService neutralizes chained URL rewrites after resolving the reviewed push endpoint
#[test]
fn neutralizes_chained_url_rewrites_after_resolving_the_reviewed_push_endpoint() {
    let repo = initial_repository();
    let root = repo.root();
    let reviewed = make_remote(root, "reviewed.git");
    let rerouted = make_remote(root, "rerouted.git");
    repo.git(&["config", &format!("url.{}.insteadOf", reviewed.display()), "aiden-stage-one:"]);
    repo.git(&["config", &format!("url.{}.insteadOf", rerouted.display()), reviewed.to_str().unwrap()]);
    repo.git(&["remote", "add", "origin", "aiden-stage-one:"]);
    let service = service_for(&repo);
    let capability = service.push_capability(repo.path(), None).unwrap();

    service.push(repo.path(), &push_input(&capability, "origin", "main"), None).unwrap();

    assert_eq!(remote_head(&reviewed, &root.home(), "refs/heads/main"), capability.expected_head.clone().unwrap());
    assert!(
        std::process::Command::new("git")
            .current_dir(&rerouted)
            .env_clear()
            .envs(aiden_testkit::git::hardened_env(&root.home()))
            .args(["rev-parse", "refs/heads/main"])
            .output()
            .map(|output| !output.status.success())
            .unwrap_or(true)
    );
}

/// ts: GitService neutralizes pushInsteadOf before a second endpoint rewrite
#[test]
fn neutralizes_push_instead_of_before_a_second_endpoint_rewrite() {
    let repo = initial_repository();
    let root = repo.root();
    let reviewed = make_remote(root, "reviewed-push.git");
    let rerouted = make_remote(root, "rerouted-push.git");
    repo.git(&["config", &format!("url.{}.pushInsteadOf", reviewed.display()), "aiden-push-stage-one:"]);
    repo.git(&["config", &format!("url.{}.insteadOf", rerouted.display()), reviewed.to_str().unwrap()]);
    repo.git(&["remote", "add", "origin", "aiden-push-stage-one:"]);
    let service = service_for(&repo);
    let capability = service.push_capability(repo.path(), None).unwrap();

    service.push(repo.path(), &push_input(&capability, "origin", "main"), None).unwrap();

    assert_eq!(remote_head(&reviewed, &root.home(), "refs/heads/main"), capability.expected_head.clone().unwrap());
    assert!(
        std::process::Command::new("git")
            .current_dir(&rerouted)
            .env_clear()
            .envs(aiden_testkit::git::hardened_env(&root.home()))
            .args(["rev-parse", "refs/heads/main"])
            .output()
            .map(|output| !output.status.success())
            .unwrap_or(true)
    );
}

/// ts: GitService never rewinds a tracking ref advanced after the reviewed transport
#[test]
fn never_rewinds_a_tracking_ref_advanced_after_the_reviewed_transport() {
    let repo = initial_repository();
    let root = repo.root();
    let remote = make_remote(root, "remote.git");
    let peer = root.path().join("peer");
    repo.git(&["remote", "add", "origin", remote.to_str().unwrap()]);
    repo.git(&["push", "-u", "origin", "main"]);
    repo.write("reviewed.txt", "reviewed\n");
    repo.git(&["add", "reviewed.txt"]);
    repo.git(&["commit", "-q", "--no-gpg-sign", "-m", "Reviewed push"]);
    fixture_git(root.path(), &root.home(), &["clone", repo.path().to_str().unwrap(), peer.to_str().unwrap()]);
    fixture_git(&peer, &root.home(), &["config", "user.email", "peer@example.test"]);
    fixture_git(&peer, &root.home(), &["config", "user.name", "Peer Test"]);
    std::fs::write(peer.join("newer.txt"), "newer\n").unwrap();
    fixture_git(&peer, &root.home(), &["add", "newer.txt"]);
    fixture_git(&peer, &root.home(), &["commit", "-q", "--no-gpg-sign", "-m", "Newer remote push"]);
    let newer_head = fixture_git(&peer, &root.home(), &["rev-parse", "HEAD"]).trim().to_owned();
    let wrapper = write_script(
        &root.path().join("git-tracking-race"),
        &format!(
            "#!/bin/sh\ngit \"$@\"\nstatus=$?\nif [ \"$1\" = push ] && [ \"$status\" -eq 0 ]; then\n  git -C '{}' push '{}' HEAD:refs/heads/main >/dev/null 2>&1 || exit $?\n  git fetch origin main >/dev/null 2>&1 || exit $?\nfi\nexit $status\n",
            peer.display(),
            remote.display()
        ),
    );
    let service = fixture_service(root, Some(&wrapper), None);
    let capability = service.push_capability(repo.path(), None).unwrap();
    let result = service.push(repo.path(), &push_input(&capability, "origin", "main"), None).unwrap();

    assert!(
        result.warning.as_deref().unwrap_or_default().contains("could not safely update its local tracking ref"),
        "{:?}",
        result.warning
    );
    assert_eq!(remote_head(&remote, &root.home(), "refs/heads/main"), newer_head);
    assert_eq!(repo.git(&["rev-parse", "refs/remotes/origin/main"]).trim(), newer_head);
}

/// ts: GitService reconciles bounded post-receive output after the exact ref was pushed
#[test]
fn reconciles_bounded_post_receive_output_after_the_exact_ref_was_pushed() {
    let repo = initial_repository();
    let root = repo.root();
    let remote = make_remote(root, "remote.git");
    repo.git(&["remote", "add", "origin", remote.to_str().unwrap()]);
    let hook = remote.join("hooks/post-receive");
    std::fs::write(&hook, "#!/bin/sh\nprintf '%08192d' 0 >&2\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let service =
        fixture_service(root, None, Some(Overrides { max_buffer_bytes: Some(1_024), ..Overrides::default() }));
    let capability = service.push_capability(repo.path(), None).unwrap();
    let result = service.push(repo.path(), &push_input(&capability, "origin", "main"), None).unwrap();

    assert!(
        result.warning.as_deref().unwrap_or_default().contains("more output than Aiden could retain"),
        "{:?}",
        result.warning
    );
    assert_eq!(remote_head(&remote, &root.home(), "refs/heads/main"), capability.expected_head.clone().unwrap());
}

/// ts: GitService rechecks cancellation after post-push branch reads before setting upstream
#[test]
fn rechecks_cancellation_after_post_push_branch_reads_before_setting_upstream() {
    let repo = initial_repository();
    let root = repo.root();
    let remote = make_remote(root, "remote.git");
    let push_marker = root.path().join("push-finished-before-upstream");
    let read_marker = root.path().join("post-push-read-started");
    let release_marker = root.path().join("post-push-read-release");
    repo.git(&["remote", "add", "origin", remote.to_str().unwrap()]);
    let wrapper = write_script(
        &root.path().join("git-post-push-read-delay"),
        &format!(
            "#!/bin/sh\ngit \"$@\"\nstatus=$?\nif [ \"$1\" = push ] && [ \"$status\" -eq 0 ]; then : > '{}'; fi\nif [ -f '{}' ] && [ \"$1\" = rev-parse ] && [ \"$2\" = --verify ] && [ \"$3\" = HEAD ]; then\n  : > '{}'\n  i=0\n  while [ ! -f '{}' ] && [ \"$i\" -lt 1500 ]; do sleep 0.01; i=$((i+1)); done\nfi\nexit $status\n",
            push_marker.display(),
            push_marker.display(),
            read_marker.display(),
            release_marker.display()
        ),
    );
    let service = std::sync::Arc::new(
        fixture_service(root, Some(&wrapper), None)
            .with_tuning(GitServiceTuning { push_timeout_ms: Some(5_000), ..GitServiceTuning::default() }),
    );
    let capability = service.push_capability(repo.path(), None).unwrap();
    let cancel = aiden_git::CancelToken::new();
    let mut input = push_input(&capability, "origin", "main");
    input.set_upstream = true;
    let run = {
        let (service, path, cancel, input) =
            (std::sync::Arc::clone(&service), repo.path().to_path_buf(), cancel.clone(), input);
        std::thread::spawn(move || service.push(&path, &input, Some(&cancel)))
    };
    assert!(
        crate::support::wait_for_file(&read_marker, std::time::Duration::from_secs(15)),
        "post-push read never started"
    );
    cancel.cancel();
    std::fs::write(&release_marker, "released\n").unwrap();
    let result = run.join().unwrap().unwrap();
    assert!(
        result.warning.as_deref().unwrap_or_default().contains("cancelled request did not change the local upstream"),
        "{:?}",
        result.warning
    );
    assert!(!result.upstream_set);
    assert_eq!(repo.git(&["for-each-ref", "--format=%(upstream:short)", "refs/heads/main"]).trim(), "");
    assert_eq!(remote_head(&remote, &root.home(), "refs/heads/main"), capability.expected_head.clone().unwrap());
}

/// ts: GitService preserves an unknown push outcome when remote verification fails
#[test]
fn preserves_an_unknown_push_outcome_when_remote_verification_fails() {
    let repo = initial_repository();
    let root = repo.root();
    let remote = make_remote(root, "remote.git");
    let marker = root.path().join("push-ran");
    repo.git(&["remote", "add", "origin", remote.to_str().unwrap()]);
    let wrapper = write_script(
        &root.path().join("git-push-unknown"),
        &format!(
            "#!/bin/sh\nif [ \"$1\" = ls-remote ] && [ -f '{}' ]; then exit 1; fi\ngit \"$@\"\nstatus=$?\nif [ \"$1\" = push ] && [ \"$status\" -eq 0 ]; then : > '{}'; sleep 5; fi\nexit $status\n",
            marker.display(),
            marker.display()
        ),
    );
    let service = std::sync::Arc::new(fixture_service(root, Some(&wrapper), None));
    let capability = service.push_capability(repo.path(), None).unwrap();
    let cancel = aiden_git::CancelToken::new();
    let input = push_input(&capability, "origin", "main");
    let run = {
        let (service, path, cancel) = (std::sync::Arc::clone(&service), repo.path().to_path_buf(), cancel.clone());
        std::thread::spawn(move || service.push(&path, &input, Some(&cancel)))
    };
    assert!(crate::support::wait_for_file(&marker, std::time::Duration::from_secs(15)), "the push never ran");
    cancel.cancel();
    let error = run.join().unwrap().unwrap_err();
    assert_eq!(error.code, GitErrorCode::Aborted);
    assert!(
        error.message.to_lowercase().contains("could not determine whether the remote branch was updated"),
        "{}",
        error.message
    );
    assert_eq!(remote_head(&remote, &root.home(), "refs/heads/main"), capability.expected_head.clone().unwrap());
}

fn review_snapshot(service: &aiden_git::GitService, repo: &Repo) -> String {
    service.review(repo.path(), None).unwrap().commit.snapshot.expect("a complete review snapshot")
}

fn commit_all(
    service: &aiden_git::GitService,
    repo: &Repo,
    snapshot: &str,
    message: &str,
    cancel: Option<&aiden_git::CancelToken>,
) -> Result<aiden_git::CommitResult, aiden_git::GitError> {
    service.commit(
        repo.path(),
        &CommitInput { expected_snapshot: snapshot.to_owned(), message: message.to_owned(), mode: CommitMode::All },
        cancel,
    )
}

/// ts: GitService reconciles a timeout after the exact branch ref was updated
#[test]
fn reconciles_a_timeout_after_the_exact_branch_ref_was_updated() {
    let repo = initial_repository();
    let root = repo.root();
    let wrapper = write_script(
        &root.path().join("git-update-ref-timeout"),
        "#!/bin/sh\ngit \"$@\"\nstatus=$?\nif [ \"$1\" = update-ref ] && [ \"$status\" -eq 0 ]; then sleep 2; fi\nexit $status\n",
    );
    repo.write("README.md", "timeout reconciled\n");
    let service = fixture_service(root, Some(&wrapper), None)
        .with_tuning(GitServiceTuning { mutation_timeout_ms: Some(500), ..GitServiceTuning::default() });
    let snapshot = review_snapshot(&service, &repo);

    let result = commit_all(&service, &repo, &snapshot, "Reconciled timeout", None).unwrap();
    assert!(result.warning.as_deref().unwrap_or_default().contains("stopped responding"), "{:?}", result.warning);
    assert_eq!(repo.git(&["log", "-1", "--format=%s"]).trim(), "Reconciled timeout");
    assert_eq!(repo.git(&["status", "--porcelain"]), "");
}

/// ts: GitService reports an unknown outcome when ref verification also fails
#[test]
fn reports_an_unknown_outcome_when_ref_verification_also_fails() {
    let repo = initial_repository();
    let root = repo.root();
    let marker = root.path().join("ref-update-ran");
    let wrapper = write_script(
        &root.path().join("git-unknown-ref-outcome"),
        &format!(
            "#!/bin/sh\nif [ \"$1\" = show-ref ] && [ -f '{}' ]; then exit 2; fi\ngit \"$@\"\nstatus=$?\nif [ \"$1\" = update-ref ] && [ \"$status\" -eq 0 ]; then\n  : > '{}'\n  exit 2\nfi\nexit $status\n",
            marker.display(),
            marker.display()
        ),
    );
    repo.write("README.md", "outcome unknown\n");
    let service = fixture_service(root, Some(&wrapper), None);
    let snapshot = review_snapshot(&service, &repo);

    let error = commit_all(&service, &repo, &snapshot, "Unknown ref outcome", None).unwrap_err();
    assert_eq!(error.code, GitErrorCode::CommandFailed);
    assert!(
        error.message.to_lowercase().contains("could not determine whether the branch was updated"),
        "{}",
        error.message
    );
    assert!(!error.message.contains("No commit was created"), "{}", error.message);
    assert_eq!(repo.git(&["log", "-1", "--format=%s"]).trim(), "Unknown ref outcome");
    assert_eq!(repo.git(&["show", ":README.md"]).trim(), "initial");
    assert!(!repo.path().join(".git/index.lock").exists());
}

/// ts: GitService reconciles an abort after the exact branch ref was updated
#[test]
fn reconciles_an_abort_after_the_exact_branch_ref_was_updated() {
    let repo = initial_repository();
    let root = repo.root();
    let marker = root.path().join("update-ref-finished");
    let wrapper = write_script(
        &root.path().join("git-update-ref-abort"),
        &format!(
            "#!/bin/sh\ngit \"$@\"\nstatus=$?\nif [ \"$1\" = update-ref ] && [ \"$status\" -eq 0 ]; then\n  : > '{}'\n  sleep 2\nfi\nexit $status\n",
            marker.display()
        ),
    );
    repo.write("README.md", "abort reconciled\n");
    let service = std::sync::Arc::new(
        fixture_service(root, Some(&wrapper), None)
            .with_tuning(GitServiceTuning { mutation_timeout_ms: Some(30_000), ..GitServiceTuning::default() }),
    );
    let snapshot = review_snapshot(&service, &repo);
    let cancel = aiden_git::CancelToken::new();
    let run = {
        let (service, path, cancel) = (std::sync::Arc::clone(&service), repo.path().to_path_buf(), cancel.clone());
        std::thread::spawn(move || {
            service.commit(
                &path,
                &CommitInput {
                    expected_snapshot: snapshot,
                    message: "Reconciled abort".to_owned(),
                    mode: CommitMode::All,
                },
                Some(&cancel),
            )
        })
    };
    assert!(crate::support::wait_for_file(&marker, std::time::Duration::from_secs(15)));
    cancel.cancel();
    let result = run.join().unwrap().unwrap();
    assert!(result.warning.as_deref().unwrap_or_default().contains("stopped responding"), "{:?}", result.warning);
    assert_eq!(repo.git(&["log", "-1", "--format=%s"]).trim(), "Reconciled abort");
    assert_eq!(repo.git(&["status", "--porcelain"]), "");
}

/// ts: GitService recognizes a candidate in branch ancestry after the ref advances again
#[test]
fn recognizes_a_candidate_in_branch_ancestry_after_the_ref_advances_again() {
    let repo = initial_repository();
    let root = repo.root();
    let wrapper = write_script(
        &root.path().join("git-update-ref-advance"),
        "#!/bin/sh\ngit \"$@\"\nstatus=$?\nif [ \"$1\" = update-ref ] && [ \"$status\" -eq 0 ]; then\n  branch=\"$4\"\n  candidate=\"$5\"\n  tree=$(git rev-parse \"$candidate^{tree}\") || exit $?\n  advanced=$(GIT_AUTHOR_NAME=Aiden GIT_AUTHOR_EMAIL=aiden@example.test GIT_COMMITTER_NAME=Aiden GIT_COMMITTER_EMAIL=aiden@example.test git commit-tree \"$tree\" -p \"$candidate\" -m 'Advanced after candidate') || exit $?\n  git update-ref \"$branch\" \"$advanced\" \"$candidate\" || exit $?\n  sleep 2\nfi\nexit $status\n",
    );
    repo.write("README.md", "candidate contents\n");
    let service = fixture_service(root, Some(&wrapper), None)
        .with_tuning(GitServiceTuning { mutation_timeout_ms: Some(500), ..GitServiceTuning::default() });
    let snapshot = review_snapshot(&service, &repo);

    let result = commit_all(&service, &repo, &snapshot, "Candidate commit", None).unwrap();
    assert!(result.warning.as_deref().unwrap_or_default().contains("branch moved again"), "{:?}", result.warning);
    let ancestor = std::process::Command::new("git")
        .current_dir(repo.path())
        .env_clear()
        .envs(aiden_testkit::git::hardened_env(&root.home()))
        .args(["merge-base", "--is-ancestor", &result.commit, "HEAD"])
        .status()
        .unwrap();
    assert!(ancestor.success(), "the candidate must be in HEAD's ancestry");
    assert_eq!(repo.git(&["log", "-1", "--format=%s"]).trim(), "Advanced after candidate");
    assert_eq!(repo.git(&["diff", "--cached", "--name-only"]).trim(), "README.md");
}

/// ts: GitService holds the worktree HEAD lock through index finalization
#[test]
fn holds_the_worktree_head_lock_through_index_finalization() {
    let repo = initial_repository();
    repo.git(&["branch", "other"]);
    let root = repo.root();
    let marker = root.path().join("head-repoint-result");
    let head_lock = repo.path().join(".git/HEAD.lock");
    let wrapper = write_script(
        &root.path().join("git-head-repoint-race"),
        &format!(
            "#!/bin/sh\nif [ \"$1\" = symbolic-ref ] && [ \"$2\" = --quiet ] && [ -f '{}' ] && [ ! -f '{}' ]; then\n  git symbolic-ref HEAD refs/heads/other >/dev/null 2>&1\n  printf '%s' \"$?\" > '{}'\nfi\ngit \"$@\"\n",
            head_lock.display(),
            marker.display(),
            marker.display()
        ),
    );
    repo.write("README.md", "head guarded\n");
    let service = fixture_service(root, Some(&wrapper), None);
    let snapshot = review_snapshot(&service, &repo);

    let result = commit_all(&service, &repo, &snapshot, "Guard HEAD finalization", None).unwrap();
    let recorded: i32 = std::fs::read_to_string(&marker).unwrap().trim().parse().unwrap();
    assert_ne!(recorded, 0);
    assert_eq!(result.warning, None);
    assert_eq!(repo.git(&["branch", "--show-current"]).trim(), "main");
    assert_eq!(repo.git(&["log", "-1", "--format=%s"]).trim(), "Guard HEAD finalization");
    assert_eq!(repo.git(&["status", "--porcelain"]), "");
    assert!(!head_lock.exists());
}

/// ts: GitService holds the checked-out branch ref lock through index finalization
#[test]
fn holds_the_checked_out_branch_ref_lock_through_index_finalization() {
    let repo = initial_repository();
    let initial_head = repo.git(&["rev-parse", "HEAD"]).trim().to_owned();
    let root = repo.root();
    let marker = root.path().join("branch-repoint-result");
    let ref_lock = repo.path().join(".git/refs/heads/main.lock");
    let wrapper = write_script(
        &root.path().join("git-branch-repoint-race"),
        &format!(
            "#!/bin/sh\nif [ \"$1\" = symbolic-ref ] && [ \"$2\" = --quiet ] && [ -f '{}' ] && [ ! -f '{}' ]; then\n  git update-ref refs/heads/main '{}' >/dev/null 2>&1\n  printf '%s' \"$?\" > '{}'\nfi\ngit \"$@\"\n",
            ref_lock.display(),
            marker.display(),
            initial_head,
            marker.display()
        ),
    );
    repo.write("README.md", "branch ref guarded\n");
    let service = fixture_service(root, Some(&wrapper), None);
    let snapshot = review_snapshot(&service, &repo);

    let result = commit_all(&service, &repo, &snapshot, "Guard branch ref finalization", None).unwrap();
    let recorded: i32 = std::fs::read_to_string(&marker).unwrap().trim().parse().unwrap();
    assert_ne!(recorded, 0);
    assert_eq!(result.warning, None);
    assert_eq!(repo.git(&["log", "-1", "--format=%s"]).trim(), "Guard branch ref finalization");
    assert_eq!(repo.git(&["status", "--porcelain"]), "");
    assert!(!ref_lock.exists());
}

/// ts: GitService leaves the remaining-change count unknown when status refresh fails
#[test]
fn leaves_the_remaining_change_count_unknown_when_status_refresh_fails() {
    let repo = initial_repository();
    let root = repo.root();
    let marker = root.path().join("commit-ref-updated");
    let wrapper = write_script(
        &root.path().join("git-status-failure"),
        &format!(
            "#!/bin/sh\nif [ \"$1\" = status ] && [ -f '{}' ]; then exit 1; fi\ngit \"$@\"\nstatus=$?\nif [ \"$1\" = update-ref ] && [ \"$status\" -eq 0 ]; then : > '{}'; fi\nexit $status\n",
            marker.display(),
            marker.display()
        ),
    );
    repo.write("README.md", "status unavailable\n");
    let service = fixture_service(root, Some(&wrapper), None);
    let snapshot = review_snapshot(&service, &repo);

    let result = commit_all(&service, &repo, &snapshot, "Unknown remaining count", None).unwrap();
    assert_eq!(result.remaining_changes, None);
    assert!(result.warning.as_deref().unwrap_or_default().contains("remaining-change count"), "{:?}", result.warning);
    assert_eq!(repo.git(&["log", "-1", "--format=%s"]).trim(), "Unknown remaining count");
}

/// ts: a commit counts once, and a refused commit counts nothing
#[test]
fn a_commit_counts_once_and_a_refused_commit_counts_nothing() {
    use std::cell::RefCell;
    use std::sync::Arc;

    thread_local! {
        static CAPTURED: RefCell<Option<Vec<String>>> = const { RefCell::new(None) };
    }
    aiden_analytics::report::set_analytics_reporter(
        Some(Arc::new(|event: &str, _props: Option<&aiden_json::Object>| {
            CAPTURED.with(|captured| {
                if let Some(events) = captured.borrow_mut().as_mut() {
                    events.push(event.to_owned());
                }
            });
        })),
        None,
    );
    CAPTURED.with(|captured| *captured.borrow_mut() = Some(Vec::new()));

    let repo = initial_repository();
    let service = service_for(&repo);
    repo.write("changed.txt", "changed\n");
    let review = service.review(repo.path(), None).unwrap();
    commit_all(&service, &repo, &review.commit.snapshot.clone().unwrap(), "Counted", None).unwrap();
    let sent = CAPTURED.with(|captured| captured.borrow().clone().unwrap());
    assert_eq!(sent, vec!["git_commit".to_owned()]);

    repo.write("again.txt", "again\n");
    assert!(
        commit_all(&service, &repo, &review.commit.snapshot.clone().unwrap(), "Stale", None).is_err(),
        "the refused commit must fail"
    );
    assert_eq!(CAPTURED.with(|captured| captured.borrow().clone().unwrap()).len(), 1);
    CAPTURED.with(|captured| *captured.borrow_mut() = None);
    aiden_analytics::report::set_analytics_reporter(None, None);
}

/// ts: GitService strips inherited command config before installing its reviewed pre-push proxy
#[test]
fn strips_inherited_command_config_before_installing_its_reviewed_pre_push_proxy() {
    let repo = initial_repository();
    let root = repo.root();
    let remote = make_remote(root, "remote.git");
    let inherited_hooks = root.path().join("inherited-hooks");
    let hook_log = root.path().join("reviewed-hook-args");
    repo.git(&["remote", "add", "origin", remote.to_str().unwrap()]);
    std::fs::create_dir_all(&inherited_hooks).unwrap();
    write_script(&inherited_hooks.join("pre-push"), "#!/bin/sh\necho inherited-hook-ran >&2\nexit 77\n");
    write_script(
        &repo.path().join(".git/hooks/pre-push"),
        &format!("#!/bin/sh\nprintf '%s\\n%s\\n' \"$1\" \"$2\" > {}\n", hook_log.display()),
    );
    let parameters = format!("'core.hooksPath={}'", inherited_hooks.display());
    let service = fixture_service(
        root,
        None,
        Some(Overrides { extra_env: vec![("GIT_CONFIG_PARAMETERS".to_owned(), parameters)], ..Overrides::default() }),
    );
    let capability = service.push_capability(repo.path(), None).unwrap();
    service.push(repo.path(), &push_input(&capability, "origin", "main"), None).unwrap();
    let logged: Vec<String> = std::fs::read_to_string(&hook_log).unwrap().trim().lines().map(str::to_owned).collect();
    assert_eq!(logged, vec!["origin".to_owned(), remote.to_string_lossy().into_owned()]);
}

/// ts: GitService preserves native failure semantics for an executable hook path that is a directory
#[test]
fn preserves_native_failure_semantics_for_an_executable_hook_path_that_is_a_directory() {
    let repo = initial_repository();
    let root = repo.root();
    let remote = make_remote(root, "remote.git");
    repo.git(&["remote", "add", "origin", remote.to_str().unwrap()]);
    std::fs::create_dir_all(repo.path().join(".git/hooks/pre-push")).unwrap();
    let service = fixture_service(root, None, None);
    let capability = service.push_capability(repo.path(), None).unwrap();

    let error = service.push(repo.path(), &push_input(&capability, "origin", "main"), None).unwrap_err();
    assert_eq!(error.code, GitErrorCode::CommandFailed);
    assert!(
        !std::process::Command::new("git")
            .current_dir(&remote)
            .env_clear()
            .envs(aiden_testkit::git::hardened_env(&root.home()))
            .args(["rev-parse", "refs/heads/main"])
            .status()
            .unwrap()
            .success()
    );
}

/// ts: GitService bounds wide untracked statistics and reuses verified counts
#[test]
fn bounds_wide_untracked_statistics_and_reuses_verified_counts() {
    let repo = initial_repository();
    let contents = "line\n".repeat(200);
    for index in 0..100 {
        repo.write(&format!("file-{index:03}.txt"), &contents);
    }
    // The TS case also instruments `FileHandle.read` to prove serial, bounded reads. The Rust
    // read loop is serial by construction (one file at a time), so the observable budget and
    // reuse assertions are ported here.
    let service = fixture_service(repo.root(), None, None)
        .with_tuning(GitServiceTuning { review_stats_max_bytes: Some(10_010), ..GitServiceTuning::default() });
    let first = service.review(repo.path(), None).unwrap();
    assert_eq!(first.files.len(), 100);
    assert_eq!(first.summary.additions, 2000);
    assert_eq!(first.summary.unavailable_stats, 90);
    assert!(first.commit.allowed, "display stats budget does not weaken the independent commit snapshot");
    let second = service.review(repo.path(), None).unwrap();
    assert_eq!(second.summary.unavailable_stats, 80, "verified cached counts cost no file-read budget");
    let edited = repo.path().join("file-000.txt");
    std::fs::write(&edited, "changed\n").unwrap();
    let third = service.review(repo.path(), None).unwrap();
    assert_eq!(third.files.iter().find(|file| file.path == "file-000.txt").and_then(|file| file.additions), Some(1));
    assert_ne!(third.commit.snapshot, first.commit.snapshot);
    assert_eq!(
        service
            .commit(
                repo.path(),
                &CommitInput {
                    expected_snapshot: first.commit.snapshot.clone().unwrap(),
                    message: "Stale budgeted review".to_owned(),
                    mode: CommitMode::All,
                },
                None,
            )
            .map_err(|error| error.code),
        Err(GitErrorCode::StaleSnapshot)
    );
}

/// ts: GitService cancels bounded line inspection and rejects post-stat growth counts
#[test]
fn cancels_bounded_line_inspection_and_rejects_post_stat_growth_counts() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    let repo = crate::support::create_repository();
    let target = repo.path().join("untracked.txt");
    std::fs::write(&target, "a\n".repeat(100_000)).unwrap();

    let owner = aiden_git::CancelToken::new();
    let calls = Arc::new(AtomicUsize::new(0));
    let service = fixture_service(repo.root(), None, None).with_stats_read_observer({
        let (owner, calls) = (owner.clone(), Arc::clone(&calls));
        Arc::new(move |_path: &Path, _read: usize| {
            calls.fetch_add(1, Ordering::SeqCst);
            owner.cancel();
        })
    });
    assert_eq!(
        service.review(repo.path(), Some(&owner)).map_err(|error| error.code).err(),
        Some(GitErrorCode::Aborted)
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    let grew = Arc::new(AtomicBool::new(false));
    let bytes = Arc::new(AtomicUsize::new(0));
    let service = fixture_service(repo.root(), None, None).with_stats_read_observer({
        let (grew, bytes, target) = (Arc::clone(&grew), Arc::clone(&bytes), target.clone());
        Arc::new(move |_path: &Path, read: usize| {
            if !grew.swap(true, Ordering::SeqCst) {
                use std::io::Write;
                let mut file = std::fs::OpenOptions::new().append(true).open(&target).unwrap();
                file.write_all("late\n".repeat(100_000).as_bytes()).unwrap();
            }
            bytes.fetch_add(read, Ordering::SeqCst);
        })
    });
    let review = service.review(repo.path(), None).unwrap();
    assert_eq!(review.summary.unavailable_stats, 1);
    assert_eq!(review.files[0].additions, None);
    assert_eq!(bytes.load(Ordering::SeqCst), 200_001, "growth is capped at original size plus one EOF probe");
}
