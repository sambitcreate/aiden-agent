//! port-of: main/services/managed-worktree-lifecycle.test.ts
//!
//! The Git-backed cases over [`ManagedWorktreeGit`] (the Rust `GitService` managed-worktree steps)
//! and the provisioner. Cases not ported, with reasons, are listed in
//! `.orch/reports/R-worktrees-B.md`.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use aiden_core::{EnvSnapshot, SystemClock};
use aiden_git::{ExecPlatform, GitExecutableResolver, GitService, GitServiceOptions};
use aiden_worktrees::{
    CreateWorktreeOptions, ManagedWorktreeGit, WorktreeProvisionerDependencies, provision_worktree_included_files,
};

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

/// A temporary folder with a `home` and a `main` repository holding one commit
/// (`createGitRepository`).
struct Fixture {
    _temp: tempfile::TempDir,
    base: PathBuf,
    home: PathBuf,
    repository: PathBuf,
    next: std::cell::Cell<usize>,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::Builder::new().prefix("aiden-lifecycle-test-").tempdir().unwrap();
        let base = std::fs::canonicalize(temp.path()).unwrap();
        let home = base.join("home");
        std::fs::create_dir(&home).unwrap();
        let repository = base.join("repository");
        std::fs::create_dir(&repository).unwrap();
        let fixture = Self { _temp: temp, base, home, repository, next: std::cell::Cell::new(0) };
        fixture.git(&fixture.repository, &["init", "-q", "-b", "main"]);
        std::fs::write(fixture.repository.join("README.md"), "hello\n").unwrap();
        fixture.git(&fixture.repository, &["add", "-A"]);
        fixture.git(&fixture.repository, &["commit", "-q", "-m", "init"]);
        fixture
    }

    /// `temporaryDirectory(t)`.
    fn directory(&self) -> PathBuf {
        self.next.set(self.next.get() + 1);
        let path = self.base.join(format!("dir-{}", self.next.get()));
        std::fs::create_dir(&path).unwrap();
        path
    }

    fn command(&self, cwd: &Path, args: &[&str]) -> std::process::Output {
        Command::new("git")
            .args(args)
            .current_dir(cwd)
            .env_clear()
            .envs(hardened_env(&self.home))
            .output()
            .expect("git runs")
    }

    /// `git(cwd, args)`: trimmed stdout, failing loudly.
    fn git(&self, cwd: &Path, args: &[&str]) -> String {
        let output = self.command(cwd, args);
        assert!(output.status.success(), "git {args:?} failed: {}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    }

    /// `assert.rejects(git(cwd, args))`.
    fn git_fails(&self, cwd: &Path, args: &[&str]) -> bool {
        !self.command(cwd, args).status.success()
    }

    /// `new GitService({ cacheTtlMs: 0, maxBufferBytes })`.
    fn service(&self, max_buffer_bytes: Option<usize>) -> GitService {
        let clock: Arc<dyn aiden_core::Clock> = Arc::new(SystemClock::new());
        GitService::new(GitServiceOptions {
            git_binary: None,
            max_buffer_bytes,
            read_timeout_ms: None,
            env: EnvSnapshot::from_pairs(hardened_env(&self.home)),
            platform: ExecPlatform::current(),
            resolver: Arc::new(GitExecutableResolver::system(Arc::clone(&clock))),
            clock,
        })
    }
}

fn write_executable(path: &Path, contents: &str) {
    std::fs::write(path, contents).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn code_of(error: &aiden_worktrees::WorktreeServiceError) -> Option<&str> {
    error.code.as_deref()
}

/// ts: managed worktree creation never executes repository Git hooks
#[test]
fn managed_worktree_creation_never_executes_repository_git_hooks() {
    let fixture = Fixture::new();
    let root = fixture.directory();
    let marker = fixture.directory().join("hook-ran");
    write_executable(
        &fixture.repository.join(".git").join("hooks").join("post-checkout"),
        &format!("#!/bin/sh\necho ran > {:?}\n", marker.display().to_string()),
    );

    let service = fixture.service(None);
    let created = ManagedWorktreeGit::new(&service)
        .create_worktree(&fixture.repository, &root, "codex/no-hooks", None, None)
        .unwrap();

    assert!(std::fs::symlink_metadata(&marker).is_err());
    assert!(!created.path.as_os_str().is_empty());
    // The repository's persistent hook configuration is untouched.
    assert!(fixture.git_fails(&fixture.repository, &["config", "--get", "core.hooksPath"]));
}

/// ts: captureManagedWorktreeSnapshot records tracked, staged, deleted, and untracked state
#[test]
fn capture_managed_worktree_snapshot_records_tracked_staged_deleted_and_untracked_state() {
    let fixture = Fixture::new();
    let root = fixture.directory();
    let service = fixture.service(None);
    let managed = ManagedWorktreeGit::new(&service);
    let created = managed.create_worktree(&fixture.repository, &root, "codex/snapshot-capture", None, None).unwrap();

    let exclude = fixture.repository.join(".git").join("info").join("exclude");
    let mut excluded = std::fs::read_to_string(&exclude).unwrap_or_default();
    excluded.push_str("\n.ignored-cache\n");
    std::fs::write(&exclude, excluded).unwrap();
    std::fs::write(created.path.join("README.md"), "modified\n").unwrap();
    std::fs::write(created.path.join("staged.txt"), "staged\n").unwrap();
    fixture.git(&created.path, &["add", "staged.txt"]);
    std::fs::write(created.path.join("untracked.txt"), "untracked\n").unwrap();
    std::fs::write(created.path.join(".ignored-cache"), "cache\n").unwrap();
    std::fs::write(created.path.join("committed.txt"), "local\n").unwrap();
    fixture.git(&created.path, &["add", "committed.txt"]);
    fixture.git(&created.path, &["commit", "-m", "local only"]);

    let snapshot_id = uuid::Uuid::new_v4().to_string();
    let capture =
        managed.capture_managed_worktree_snapshot(&fixture.repository, &created.path, &snapshot_id, None).unwrap();
    assert_eq!(capture.snapshot_ref, format!("refs/aiden/snapshots/{snapshot_id}"));
    assert_eq!(
        fixture.git(&fixture.repository, &["show-ref", "--verify", "--hash", &capture.snapshot_ref]),
        capture.commit
    );
    // The synthetic commit is never reachable from the user branch.
    let log = fixture.git(&created.path, &["log", "--format=%s", "HEAD"]);
    assert!(!log.contains(&format!("aiden snapshot {snapshot_id}")));
    // The snapshot tree carries every captured class of change.
    let tree = fixture.git(&fixture.repository, &["ls-tree", "-r", "--name-only", &capture.commit]);
    for name in ["README.md", "staged.txt", "untracked.txt", "committed.txt"] {
        assert!(tree.contains(name), "expected {name} in snapshot tree");
    }
    // Arbitrary ignored content is never captured into Git objects.
    assert!(!tree.contains(".ignored-cache"));
}

/// ts: managedWorktreeBranchHead resolves exact branches without matching nested branch prefixes
#[test]
fn managed_worktree_branch_head_resolves_exact_branches_without_matching_nested_branch_prefixes() {
    let fixture = Fixture::new();
    let repository = &fixture.repository;
    let service = fixture.service(None);
    let managed = ManagedWorktreeGit::new(&service);
    let base = fixture.git(repository, &["rev-parse", "HEAD"]);
    fixture.git(repository, &["branch", "conflict-target", &base]);

    std::fs::write(repository.join("other.txt"), "other\n").unwrap();
    fixture.git(repository, &["add", "other.txt"]);
    fixture.git(repository, &["commit", "-m", "advance"]);
    let moved = fixture.git(repository, &["rev-parse", "HEAD"]);

    // A missing branch stays undefined even when a nested branch shares its prefix.
    fixture.git(repository, &["branch", "codex/nested/child", &moved]);
    assert_eq!(managed.managed_worktree_branch_head(repository, "codex/nested").unwrap(), None);
    assert_eq!(managed.managed_worktree_branch_head(repository, "codex/nested/child").unwrap(), Some(moved));
    assert_eq!(managed.managed_worktree_branch_head(repository, "conflict-target").unwrap(), Some(base));
}

/// The provisioner's Git steps over one service (`{ listFiles, checkIgnored }`).
struct ProvisionerGit<'a>(ManagedWorktreeGit<'a>);

impl WorktreeProvisionerDependencies for ProvisionerGit<'_> {
    fn list_files(&mut self, cwd: &Path, args: &[String]) -> Result<String, String> {
        self.0.list_files(cwd, args).map_err(|error| error.message)
    }
    fn check_ignored(&mut self, cwd: &Path, paths: &[String]) -> Result<Vec<String>, String> {
        self.0.check_ignored_paths(cwd, paths, None).map_err(|error| error.message)
    }
}

fn provision(service: &GitService, source: &Path, worktree: &Path) -> Vec<String> {
    let mut deps = ProvisionerGit(ManagedWorktreeGit::new(service));
    provision_worktree_included_files(&mut deps, source, worktree, |_| {}, &mut || false).unwrap().provisioned
}

/// ts: .worktreeinclude provisions only ignored+untracked files with mode preserved
#[test]
fn worktreeinclude_provisions_only_ignored_untracked_files_with_mode_preserved() {
    use std::os::unix::fs::PermissionsExt;
    let fixture = Fixture::new();
    let repository = &fixture.repository;
    let worktree_path = fixture.directory();
    std::fs::write(repository.join(".gitignore"), ".env\ngenerated/\n.envrc\n").unwrap();
    fixture.git(repository, &["add", ".gitignore"]);
    fixture.git(repository, &["commit", "-m", "ignore env files"]);

    std::fs::write(repository.join(".env"), "SECRET=42\n").unwrap();
    std::fs::set_permissions(repository.join(".env"), std::fs::Permissions::from_mode(0o600)).unwrap();
    std::fs::create_dir(repository.join("generated")).unwrap();
    std::fs::write(repository.join("generated").join("fixture.bin"), "fixture\n").unwrap();
    std::fs::write(repository.join("untracked.txt"), "not ignored\n").unwrap();
    std::fs::write(repository.join("tracked.txt"), "tracked\n").unwrap();
    fixture.git(repository, &["add", "tracked.txt"]);
    fixture.git(repository, &["commit", "-m", "add tracked"]);
    std::fs::write(repository.join(".worktreeinclude"), ".env\ngenerated/**\ntracked.txt\nuntracked.txt\n").unwrap();

    let service = fixture.service(None);
    let mut provisioned = provision(&service, repository, &worktree_path);
    provisioned.sort();
    assert_eq!(provisioned, vec![".env", "generated/fixture.bin"]);

    let env = std::fs::symlink_metadata(worktree_path.join(".env")).unwrap();
    assert_eq!(env.permissions().mode() & 0o777, 0o600);
    assert_eq!(std::fs::read_to_string(worktree_path.join(".env")).unwrap(), "SECRET=42\n");
    assert_eq!(std::fs::read_to_string(worktree_path.join("generated").join("fixture.bin")).unwrap(), "fixture\n");
    // Tracked and non-ignored untracked files are never provisioned this way.
    assert!(std::fs::symlink_metadata(worktree_path.join("tracked.txt")).is_err());
    assert!(std::fs::symlink_metadata(worktree_path.join("untracked.txt")).is_err());
}

/// ts: .worktreeinclude with checkIgnored skips unrelated huge ignored trees and handles zero ignored matches
#[test]
fn worktreeinclude_with_check_ignored_skips_unrelated_huge_ignored_trees_and_handles_zero_ignored_matches() {
    use std::os::unix::fs::PermissionsExt;
    let fixture = Fixture::new();
    let repository = &fixture.repository;
    let worktree_path = fixture.directory();
    std::fs::write(repository.join(".gitignore"), "node_modules/\n.env\n").unwrap();
    fixture.git(repository, &["add", ".gitignore"]);
    fixture.git(repository, &["commit", "-m", "ignore node_modules and env"]);

    // Populate node_modules with enough files that `ls-files --exclude-standard` exceeds this
    // service's maxBufferBytes cap.
    let package = repository.join("node_modules").join("pkg");
    std::fs::create_dir_all(&package).unwrap();
    for index in 0..120 {
        std::fs::write(package.join(format!("module-with-long-name-{index:04}.js")), "export {};\n").unwrap();
    }
    std::fs::write(repository.join(".env"), "SECRET=ok\n").unwrap();
    std::fs::set_permissions(repository.join(".env"), std::fs::Permissions::from_mode(0o600)).unwrap();
    std::fs::write(repository.join("untracked-only.txt"), "not ignored\n").unwrap();
    std::fs::write(repository.join(".worktreeinclude"), ".env\nuntracked-only.txt\n").unwrap();

    let bounded = fixture.service(Some(2_048));
    let naive: Vec<String> = ["ls-files", "-z", "-o", "-i", "--exclude-standard", "--full-name"]
        .iter()
        .map(|arg| (*arg).to_owned())
        .collect();
    let error = ManagedWorktreeGit::new(&bounded).list_files(repository, &naive).unwrap_err();
    assert_eq!(
        code_of(&error),
        Some("output_limit"),
        "naive --exclude-standard overflows the stdout cap when node_modules is large"
    );

    assert_eq!(provision(&bounded, repository, &worktree_path), vec![".env"]);
    assert_eq!(std::fs::read_to_string(worktree_path.join(".env")).unwrap(), "SECRET=ok\n");

    // When `.worktreeinclude` matches only non-ignored untracked files, `git check-ignore` exits
    // with code 1 and provisioning returns empty cleanly.
    let empty_worktree = fixture.directory();
    std::fs::write(repository.join(".worktreeinclude"), "untracked-only.txt\n").unwrap();
    assert_eq!(provision(&bounded, repository, &empty_worktree), Vec::<String>::new());
}

/// ts: checkIgnoredPaths neutralizes colon pathspec magic and resolves paths from repo topLevel
#[test]
fn check_ignored_paths_neutralizes_colon_pathspec_magic_and_resolves_paths_from_repo_top_level() {
    let fixture = Fixture::new();
    let repository = &fixture.repository;
    std::fs::create_dir_all(repository.join("nested")).unwrap();
    std::fs::create_dir_all(repository.join(":")).unwrap();
    std::fs::write(repository.join(".gitignore"), "/b.log\n:!c.log\n:(icase).env\n").unwrap();
    fixture.git(repository, &["add", ".gitignore"]);
    fixture.git(repository, &["commit", "-m", "ignore literal colon patterns"]);

    std::fs::write(repository.join(":").join("b.log"), "not ignored\n").unwrap();
    std::fs::write(repository.join(":!c.log"), "ignored literal\n").unwrap();
    std::fs::write(repository.join(":(icase).env"), "ignored literal\n").unwrap();

    let service = fixture.service(None);
    let paths: Vec<String> = [":/b.log", ":!c.log", ":(icase).env"].iter().map(|path| (*path).to_owned()).collect();
    let mut matched =
        ManagedWorktreeGit::new(&service).check_ignored_paths(&repository.join("nested"), &paths, None).unwrap();
    matched.sort();
    assert_eq!(matched, vec![":!c.log", ":(icase).env"]);
}

/// ts: resolveWorktreeBase streams prefix matches without output_limit and preserves invalid_ref precedence
#[test]
fn resolve_worktree_base_streams_prefix_matches_without_output_limit_and_preserves_invalid_ref_precedence() {
    let fixture = Fixture::new();
    let repository = &fixture.repository;
    let head = fixture.git(repository, &["rev-parse", "HEAD"]);
    for index in 0..80 {
        fixture.git(repository, &["update-ref", &format!("refs/heads/feat/branch-with-long-name-{index:03}"), &head]);
    }
    let bounded = fixture.service(Some(1_024));
    let managed = ManagedWorktreeGit::new(&bounded);
    let error = managed.resolve_worktree_base(repository, "feat", None).unwrap_err();
    assert_eq!(code_of(&error), Some("invalid_ref"), "{}", error.message);
    for invalid in ["", "main/", "foo..bar", "HEAD~1", "*"] {
        let error = managed.resolve_worktree_base(repository, invalid, None).unwrap_err();
        assert_eq!(code_of(&error), Some("invalid_ref"), "{invalid:?}: {}", error.message);
    }
}

/// ts: streaming check-attr admission handles attribute output larger than maxBufferBytes and still rejects forbidden filters
#[test]
fn streaming_check_attr_admission_handles_attribute_output_larger_than_max_buffer_bytes_and_still_rejects_forbidden_filters()
 {
    let fixture = Fixture::new();
    let repository = &fixture.repository;
    std::fs::create_dir_all(repository.join("src")).unwrap();
    for index in 0..120 {
        std::fs::write(
            repository.join("src").join(format!("file-with-a-reasonably-long-name-{index:04}.ts")),
            "export const x = 1;\n",
        )
        .unwrap();
    }
    std::fs::write(
        repository.join(".gitattributes"),
        "* text=auto eol=lf\n*.ts diff=typescript linguist-language=TypeScript\n",
    )
    .unwrap();
    fixture.git(repository, &["add", "."]);
    fixture.git(repository, &["commit", "-m", "many attributed files"]);

    // `ls-tree` output (~10 KiB) fits inside 14 KB while buffered `check-attr --all` would overflow.
    let service = fixture.service(Some(14_000));
    let managed = ManagedWorktreeGit::new(&service);
    let estimate = managed.managed_worktree_checkout_bytes(repository, None).unwrap();
    assert!(estimate > 120 * 4096, "{estimate}");

    // Adding a single forbidden filter anywhere in the streamed output must still reject.
    let mut attributes = std::fs::read_to_string(repository.join(".gitattributes")).unwrap();
    attributes.push_str("src/file-with-a-reasonably-long-name-0119.ts filter=expanding\n");
    std::fs::write(repository.join(".gitattributes"), attributes).unwrap();
    fixture.git(repository, &["add", ".gitattributes"]);
    fixture.git(repository, &["commit", "-m", "add forbidden filter"]);
    let error = managed.managed_worktree_checkout_bytes(repository, None).unwrap_err();
    assert_eq!(code_of(&error), Some("unsupported_scope"), "{}", error.message);
}

/// ts: createWorktree validates additionalAllocationBytes atomically before creating directories or branches
#[test]
fn create_worktree_validates_additional_allocation_bytes_atomically_before_creating_directories_or_branches() {
    let fixture = Fixture::new();
    let root = fixture.directory();
    let service = fixture.service(None);
    let managed = ManagedWorktreeGit::new(&service);
    let negative = CreateWorktreeOptions { additional_allocation_bytes: Some(-1), ..CreateWorktreeOptions::default() };
    let error =
        managed.create_worktree(&fixture.repository, &root, "feature/bad-reserve", None, Some(&negative)).unwrap_err();
    assert_eq!(code_of(&error), Some("invalid_input"), "{}", error.message);
    let overflow = CreateWorktreeOptions {
        additional_allocation_bytes: Some(aiden_worktrees::managed_git::MAX_SAFE_INTEGER),
        ..CreateWorktreeOptions::default()
    };
    let error = managed
        .create_worktree(&fixture.repository, &root, "feature/overflow-reserve", None, Some(&overflow))
        .unwrap_err();
    assert_eq!(code_of(&error), Some("unsupported_scope"), "{}", error.message);
    assert!(fixture.git_fails(&fixture.repository, &["show-ref", "--verify", "refs/heads/feature/overflow-reserve"]));
}

/// ts: checkout estimates include the entire pinned tree from a nested workspace despite deleted source files
#[test]
fn checkout_estimates_include_the_entire_pinned_tree_from_a_nested_workspace_despite_deleted_source_files() {
    let fixture = Fixture::new();
    let repository = &fixture.repository;
    std::fs::create_dir(repository.join("nested")).unwrap();
    std::fs::write(repository.join("nested").join("small"), "x").unwrap();
    std::fs::write(repository.join("large"), "a".repeat(50_000)).unwrap();
    fixture.git(repository, &["add", "."]);
    fixture.git(repository, &["commit", "-m", "whole tree"]);
    let commit = fixture.git(repository, &["rev-parse", "HEAD"]);
    let marker = repository.join("estimate-hook-ran");
    write_executable(
        &repository.join(".git").join("hooks").join("post-index-change"),
        &format!("#!/bin/sh\ntouch '{}'\n", marker.display()),
    );
    std::fs::remove_file(repository.join("large")).unwrap();
    let service = fixture.service(None);
    let managed = ManagedWorktreeGit::new(&service);
    let root_estimate = managed.managed_worktree_checkout_bytes(repository, Some(&commit)).unwrap();
    assert!(root_estimate >= 100_000, "{root_estimate}");
    assert!(!marker.exists());
    assert_eq!(
        managed.managed_worktree_checkout_bytes(&repository.join("nested"), Some(&commit)).unwrap(),
        root_estimate
    );
    fixture.git(repository, &["add", "."]);
    fixture.git(repository, &["commit", "-m", "delete large"]);
    assert_eq!(managed.managed_worktree_checkout_bytes(repository, Some(&commit)).unwrap(), root_estimate);
    assert!(managed.managed_worktree_checkout_bytes(repository, None).unwrap() < root_estimate);
}

/// ts: checkout admission rejects filters and encodings without executing transformations or creating a branch
#[test]
fn checkout_admission_rejects_filters_and_encodings_without_executing_transformations_or_creating_a_branch() {
    let fixture = Fixture::new();
    let repository = &fixture.repository;
    let root = fixture.directory();
    let marker = root.join("filter-ran");
    for driver in ["expanding", "unset", "unspecified"] {
        fixture.git(
            repository,
            &["config", &format!("filter.{driver}.smudge"), &format!("touch '{}'; cat", marker.display())],
        );
    }
    let service = fixture.service(None);
    let managed = ManagedWorktreeGit::new(&service);
    for attribute in ["filter=expanding", "filter=unset", "filter=unspecified", "ident", "working-tree-encoding=UTF-16"]
    {
        std::fs::write(repository.join(".gitattributes"), format!("README.md {attribute}\n")).unwrap();
        fixture.git(repository, &["add", ".gitattributes"]);
        fixture.git(repository, &["commit", "-m", "checkout transformation"]);
        let error = managed.create_worktree(repository, &root, "feature/rejected", None, None).unwrap_err();
        assert_eq!(code_of(&error), Some("unsupported_scope"), "{attribute}: {}", error.message);
        assert!(fixture.git_fails(repository, &["show-ref", "--verify", "refs/heads/feature/rejected"]));
        assert!(!marker.exists(), "{attribute}");
    }
}

/// ts: checkout admission allows disabled ident without expanding content
#[test]
fn checkout_admission_allows_disabled_ident_without_expanding_content() {
    let fixture = Fixture::new();
    let repository = &fixture.repository;
    let root = fixture.directory();
    let service = fixture.service(None);
    let managed = ManagedWorktreeGit::new(&service);
    let content = "$Id$ remains literal\n";
    for (index, attribute) in ["-ident", "ident=unset", "ident=unspecified"].iter().enumerate() {
        std::fs::write(repository.join("README.md"), content).unwrap();
        std::fs::write(repository.join(".gitattributes"), format!("README.md {attribute}\n")).unwrap();
        fixture.git(repository, &["add", "."]);
        fixture.git(repository, &["commit", "-m", "disabled ident"]);
        let created =
            managed.create_worktree(repository, &root, &format!("feature/disabled-ident-{index}"), None, None).unwrap();
        assert_eq!(std::fs::read_to_string(created.path.join("README.md")).unwrap(), content);
    }
}

/// ts: checkout admission rejects ambiguous filter sentinels activated only inside a worktree
#[test]
fn checkout_admission_rejects_ambiguous_filter_sentinels_activated_only_inside_a_worktree() {
    let fixture = Fixture::new();
    let repository = &fixture.repository;
    let root = fixture.directory();
    let probe = root.join("config-probe");
    fixture.git(repository, &["worktree", "add", "--detach", probe.to_str().unwrap(), "HEAD"]);
    let marker = root.join("conditional-filter-ran");
    let conditional_config = root.join("conditional.gitconfig");
    let smudge = format!("touch '{}'; cat", marker.display());
    fixture
        .git(repository, &["config", "--file", conditional_config.to_str().unwrap(), "filter.unset.smudge", &smudge]);
    fixture.git(repository, &["config", "includeIf.gitdir:**/worktrees/**.path", conditional_config.to_str().unwrap()]);
    assert!(fixture.git_fails(repository, &["config", "--get", "filter.unset.smudge"]));
    assert_eq!(fixture.git(&probe, &["config", "--get", "filter.unset.smudge"]), smudge);
    std::fs::write(repository.join(".gitattributes"), "README.md filter=unset\n").unwrap();
    fixture.git(repository, &["add", ".gitattributes"]);
    fixture.git(repository, &["commit", "-m", "conditional checkout filter"]);
    let service = fixture.service(None);
    let error = ManagedWorktreeGit::new(&service)
        .create_worktree(repository, &root, "feature/conditional-filter", None, None)
        .unwrap_err();
    assert_eq!(code_of(&error), Some("unsupported_scope"), "{}", error.message);
    assert!(!marker.exists());
    assert!(fixture.git_fails(repository, &["show-ref", "--verify", "refs/heads/feature/conditional-filter"]));
}

/// `Number.MAX_SAFE_INTEGER`.
const MAX_SAFE: u64 = (1 << 53) - 1;

/// `isExpectedCapacityDenial(error)`. Byte counts are `u64` in Rust, so the TS non-finite and
/// negative observations cannot occur; every representable predicate term is kept.
fn is_expected_capacity_denial(error: &aiden_worktrees::WorktreeCapacityError) -> bool {
    let aiden_worktrees::WorktreeCapacityError::Insufficient(error) = error else {
        return false;
    };
    error.code() == "insufficient_disk_space"
        && error.required_bytes > error.available_bytes
        && error.required_bytes > error.reserve_bytes
        && error.reserve_bytes > 0
        && error.estimated_bytes == MAX_SAFE
}

/// ts: capacity admission reports a typed insufficient_disk_space error
#[test]
fn capacity_admission_reports_a_typed_insufficient_disk_space_error() {
    let fixture = Fixture::new();
    let root = fixture.directory();
    let available = aiden_worktrees::statfs_available_bytes(&root).unwrap();
    assert!(available > 0);
    let denied = aiden_worktrees::try_check_create_capacity(&root, MAX_SAFE).unwrap_err();
    assert!(is_expected_capacity_denial(&denied), "{denied:?}");
    // Snapshot admission uses a much smaller reserve than creation.
    let report = aiden_worktrees::try_check_snapshot_capacity(&root, 0).unwrap();
    assert!(report.reserve_bytes <= 64 * 1024 * 1024);
}

/// ts: capacity denial predicate supports large finite filesystem observations
#[test]
fn capacity_denial_predicate_supports_large_finite_filesystem_observations() {
    use aiden_worktrees::{InsufficientDiskSpaceError, WorktreeCapacityError};
    #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let required_bytes = (MAX_SAFE as f64 * 1.25).ceil() as u64 + 512 * 1024 * 1024;
    let report = InsufficientDiskSpaceError {
        available_bytes: MAX_SAFE + 1,
        required_bytes,
        reserve_bytes: 512 * 1024 * 1024,
        estimated_bytes: MAX_SAFE,
    };
    assert!(report.available_bytes > MAX_SAFE, "not a safe integer");
    assert!(is_expected_capacity_denial(&WorktreeCapacityError::Insufficient(report.clone())));
    // `NaN`, `±Infinity` and `-1` have no `u64` form; the equal-to-required observation remains.
    let equal = InsufficientDiskSpaceError { available_bytes: report.required_bytes, ..report.clone() };
    assert!(!is_expected_capacity_denial(&WorktreeCapacityError::Insufficient(equal)));
    // An untyped denial is never the expected one.
    assert!(!is_expected_capacity_denial(&WorktreeCapacityError::Unavailable(
        aiden_worktrees::WorktreeCapacityUnavailableError
    )));
}

/// ts: provisioning refuses symlinked sources, escapes, and existing destinations
#[test]
fn provisioning_refuses_symlinked_sources_escapes_and_existing_destinations() {
    use aiden_worktrees::ManagedWorktreeProvisionerErrorCode as Code;
    let fixture = Fixture::new();
    let repository = &fixture.repository;
    let outside = fixture.directory();
    let worktree = fixture.directory();
    std::fs::write(repository.join(".gitignore"), "linkdir\n.env\n").unwrap();
    fixture.git(repository, &["add", ".gitignore"]);
    fixture.git(repository, &["commit", "-m", "ignore"]);

    std::fs::write(outside.join("secret.txt"), "outside\n").unwrap();
    std::os::unix::fs::symlink(&outside, repository.join("linkdir")).unwrap();
    std::fs::write(repository.join(".env"), "V=1\n").unwrap();
    std::fs::write(repository.join(".worktreeinclude"), "linkdir\n.env\n").unwrap();

    let service = fixture.service(None);
    let provision_once = || {
        let mut deps = ProvisionerGit(ManagedWorktreeGit::new(&service));
        provision_worktree_included_files(&mut deps, repository, &worktree, |_| {}, &mut || false)
    };
    // The symlinked directory itself is ignored+untracked and matches the WI — it is a symlink,
    // not a regular file, so provisioning must refuse.
    let error = provision_once().unwrap_err();
    assert_eq!(error.code, Code::UnsafeSource, "{error:?}");

    // An existing destination is never overwritten.
    std::fs::write(worktree.join(".env"), "existing\n").unwrap();
    let error = provision_once().unwrap_err();
    assert!(matches!(error.code, Code::UnsafeSource | Code::DestinationExists), "{error:?}");
}

/// ts: provisioned blob storage captures bytes with mode and sha256 digest
#[test]
fn provisioned_blob_storage_captures_bytes_with_mode_and_sha256_digest() {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let fixture = Fixture::new();
    let snapshot_root = fixture.directory();
    let worktree = fixture.directory();
    let snapshot_id = uuid::Uuid::new_v4().to_string();
    let snapshot_dir = snapshot_root.join(&snapshot_id);
    std::fs::create_dir_all(snapshot_dir.join("files")).unwrap();
    {
        use std::io::Write;
        let mut file =
            std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(worktree.join(".env")).unwrap();
        file.write_all(b"CAPTURED=1\n").unwrap();
    }

    let identity = aiden_worktrees::capture_managed_worktree_root_identity(&worktree).unwrap();
    let entry = aiden_worktrees::capture_provisioned_file(&snapshot_dir, &identity, ".env").unwrap();
    assert_eq!(entry.relative_path, ".env");
    assert_eq!(entry.mode, 0o600);
    assert_eq!(entry.size, 11);
    let blob = snapshot_dir.join(&entry.blob_path);
    assert_eq!(std::fs::read_to_string(&blob).unwrap(), "CAPTURED=1\n");
    assert_eq!(std::fs::symlink_metadata(&blob).unwrap().permissions().mode() & 0o777, 0o600);

    let error = aiden_worktrees::capture_provisioned_file(&snapshot_dir, &identity, "../escape").unwrap_err();
    assert_eq!(error.code, aiden_worktrees::ManagedWorktreeSnapshotErrorCode::SnapshotInvalid);
}

/// ts: snapshot manifests persist durably and reject invalid records
#[test]
fn snapshot_manifests_persist_durably_and_reject_invalid_records() {
    let fixture = Fixture::new();
    let snapshot_root = fixture.directory();
    let snapshot_id = uuid::Uuid::new_v4().to_string();
    let manifest = aiden_worktrees::ManagedWorktreeSnapshot {
        id: snapshot_id.clone(),
        workspace_id: "w1".to_owned(),
        repository_path: "/tmp/repo".to_owned(),
        worktree_path: "/tmp/wt".to_owned(),
        workspace_subpath: "sub/dir".to_owned(),
        branch: "codex/x".to_owned(),
        original_head: "a".repeat(40),
        snapshot_ref: format!("refs/aiden/snapshots/{snapshot_id}"),
        snapshot_commit: "b".repeat(40),
        snapshot_tree: "c".repeat(40),
        created_at: 1,
        provisioned_files: Vec::new(),
        state: "ready".to_owned(),
    };
    aiden_worktrees::persist_managed_worktree_snapshot(&snapshot_root, &manifest).unwrap();
    let stored: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(snapshot_root.join(&snapshot_id).join("manifest.json")).unwrap())
            .unwrap();
    assert_eq!(stored, serde_json::to_value(&manifest).unwrap());
    let tampered = aiden_worktrees::ManagedWorktreeSnapshot {
        snapshot_ref: "refs/aiden/snapshots/tampered".to_owned(),
        ..manifest.clone()
    };
    let error = aiden_worktrees::persist_managed_worktree_snapshot(&snapshot_root, &tampered).unwrap_err();
    assert_eq!(error.code, aiden_worktrees::ManagedWorktreeSnapshotErrorCode::SnapshotInvalid);
}

/// ts: readWorktreeInclude rejects symlinks and oversized includes
#[test]
fn read_worktree_include_rejects_symlinks_and_oversized_includes() {
    let fixture = Fixture::new();
    assert_eq!(aiden_worktrees::read_worktree_include(&fixture.repository).unwrap(), None);
    let outside = fixture.directory();
    let target = outside.join("real-include");
    std::fs::write(&target, ".env\n").unwrap();
    std::os::unix::fs::symlink(&target, fixture.repository.join(".worktreeinclude")).unwrap();
    let error = aiden_worktrees::read_worktree_include(&fixture.repository).unwrap_err();
    assert_eq!(error.code, aiden_worktrees::ManagedWorktreeProvisionerErrorCode::IncludeInvalid);
}

/// ts: capacity admission rejects unknown numeric estimates and uses the destination's existing ancestor
#[test]
fn capacity_admission_rejects_unknown_numeric_estimates_and_uses_the_destinations_existing_ancestor() {
    let fixture = Fixture::new();
    let root = fixture.directory();
    // `NaN`, `Infinity`, `-1` and `0.5` have no `u64` form; the sizes TS cannot represent exactly
    // are the unknown estimates that remain.
    for estimate in [MAX_SAFE + 1, u64::MAX] {
        let error = aiden_worktrees::try_check_create_capacity(&root, estimate).unwrap_err();
        assert_eq!(error.code(), "capacity_unavailable", "{error:?}");
        assert!(!matches!(error, aiden_worktrees::WorktreeCapacityError::Insufficient(_)));
    }
    let missing = root.join("not-created").join("worktrees");
    let report = aiden_worktrees::try_check_create_capacity(&missing, 0).unwrap();
    assert!(report.available_bytes > 0);
    assert!(std::fs::metadata(missing.parent().unwrap()).is_err());
}

/// ts: worktree admission reserves shared or unknown pools against both volume limits
#[test]
fn worktree_admission_reserves_shared_or_unknown_pools_against_both_volume_limits() {
    use aiden_worktrees::{
        CREATE_CAPACITY_POLICY, InsufficientDiskSpaceError, WORKTREE_GIT_METADATA_BYTES,
        WorktreeAllocationSizeUnverifiedError, WorktreeCapacityUnavailableError, capacity::WorktreeFilesystemCapacity,
        check_worktree_allocation_with,
    };
    let destination = Path::new("/destination");
    let common = Path::new("/repository/.git");
    let checkout_bytes = 1024_u64;
    fn unavailable(error: &(dyn std::error::Error + Send + Sync + 'static)) -> bool {
        error.downcast_ref::<WorktreeCapacityUnavailableError>().is_some()
            || error.downcast_ref::<WorktreeAllocationSizeUnverifiedError>().is_some()
    }
    let error = check_worktree_allocation_with(destination, common, MAX_SAFE + 1, |_| {
        panic!("invalid estimates must fail before filesystem inspection")
    })
    .unwrap_err();
    assert!(unavailable(error.as_ref()), "{error}");
    #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let required = |bytes: u64| {
        CREATE_CAPACITY_POLICY.reserve_bytes + (bytes as f64 * CREATE_CAPACITY_POLICY.overhead_factor).ceil() as u64
    };
    let combined = checkout_bytes + WORKTREE_GIT_METADATA_BYTES;
    for same_device in [true, false] {
        let inspect = |destination_free: u64, metadata_free: u64| {
            move |directory: &Path| {
                Ok::<_, WorktreeCapacityUnavailableError>(WorktreeFilesystemCapacity {
                    device: if same_device { "shared".to_owned() } else { directory.display().to_string() },
                    available_bytes: if directory == Path::new("/destination") {
                        destination_free
                    } else {
                        metadata_free
                    },
                })
            }
        };
        // Different APFS volume devices can still share a pool. Separate component budgets must
        // not pass when their aggregate would consume the reserve.
        let error = check_worktree_allocation_with(
            destination,
            common,
            checkout_bytes,
            inspect(required(checkout_bytes), required(WORKTREE_GIT_METADATA_BYTES)),
        )
        .unwrap_err();
        assert_eq!(error.downcast_ref::<InsufficientDiskSpaceError>().map(|e| e.estimated_bytes), Some(combined));
        check_worktree_allocation_with(
            destination,
            common,
            checkout_bytes,
            inspect(required(combined), required(combined)),
        )
        .unwrap();
        // Either volume can have a stricter quota than the underlying shared pool.
        for (destination_free, metadata_free) in
            [(required(combined) - 1, required(combined)), (required(combined), required(combined) - 1)]
        {
            let error = check_worktree_allocation_with(
                destination,
                common,
                checkout_bytes,
                inspect(destination_free, metadata_free),
            )
            .unwrap_err();
            assert!(error.downcast_ref::<InsufficientDiskSpaceError>().is_some(), "{error}");
        }
        // Only `Number.MAX_SAFE_INTEGER + 1` of the TS invalid observations has a `u64` form.
        let error = check_worktree_allocation_with(
            destination,
            common,
            checkout_bytes,
            inspect(required(combined), MAX_SAFE + 1),
        )
        .unwrap_err();
        assert!(unavailable(error.as_ref()), "{error}");
    }
}

/// ts: capacity admission derives exact reports from controlled filesystem observations
#[test]
fn capacity_admission_derives_exact_reports_from_controlled_filesystem_observations() {
    use aiden_worktrees::{
        DiskCapacityReport, WorktreeCapacityError, WorktreeCapacityUnavailableError, try_check_create_capacity_with,
        try_check_snapshot_capacity_with,
    };
    type Check = fn(
        &Path,
        u64,
        &dyn Fn(&Path) -> Result<u64, WorktreeCapacityUnavailableError>,
    ) -> Result<DiskCapacityReport, WorktreeCapacityError>;
    let fixture = Fixture::new();
    let root = fixture.directory();
    let blocks = std::cell::Cell::new(10_u64);
    let paths = std::cell::RefCell::new(Vec::<PathBuf>::new());
    let statfs = |dir: &Path| -> Result<u64, WorktreeCapacityUnavailableError> {
        paths.borrow_mut().push(dir.to_path_buf());
        Ok(blocks.get() * 4096)
    };
    let create: Check = |dir, estimate, available| try_check_create_capacity_with(dir, estimate, available);
    let snapshot: Check = |dir, estimate, available| try_check_snapshot_capacity_with(dir, estimate, available);
    let estimate = 101_u64;
    for (check, reserve, factor) in [(create, 512 * 1024 * 1024, 1.25), (snapshot, 64 * 1024 * 1024, 1.1)] {
        #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let required = (estimate as f64 * factor).ceil() as u64 + reserve;
        blocks.set(10);
        match check(&root, estimate, &statfs).unwrap_err() {
            WorktreeCapacityError::Insufficient(error) => {
                assert_eq!(error.code(), "insufficient_disk_space");
                assert_eq!(error.available_bytes, 40960);
                assert_eq!(error.required_bytes, required);
                assert_eq!(error.reserve_bytes, reserve);
                assert_eq!(error.estimated_bytes, estimate);
            }
            other => panic!("expected insufficient_disk_space, got {other:?}"),
        }
        blocks.set(1 << 30); // Large, safely representable filesystems remain supported.
        assert_eq!(
            check(&root, estimate, &statfs).unwrap(),
            DiskCapacityReport {
                available_bytes: (1 << 30) * 4096,
                required_bytes: required,
                reserve_bytes: reserve,
                estimated_bytes: estimate,
            }
        );
    }
    assert_eq!(*paths.borrow(), vec![root.clone(); 4]);
    blocks.set(1 << 42);
    assert_eq!(create(&root, 101, &statfs).unwrap_err().code(), "capacity_unavailable");
    assert_eq!(snapshot(&root, 101, &statfs).unwrap_err().code(), "capacity_unavailable");
}

// ---------------------------------------------------------------------------------------------
// Snapshot-aware deletion and Restore (aiden-git `deleteManagedWorktree` lifecycle and
// `restoreDeletedManagedWorktreeCheckout`).
// ---------------------------------------------------------------------------------------------

fn remove_after_authorize() -> aiden_git::WorktreeDirectoryRemover {
    Arc::new(|request: &aiden_git::RemovalRequest<'_>| {
        if let Some(authorize) = request.authorize {
            authorize(request.path, &"a".repeat(64))?;
        }
        std::fs::remove_dir_all(request.path)
            .map_err(|_| aiden_git::ManagedRemoverError::new(aiden_git::RemoverFailure::IoFailed))
    })
}

fn lifecycle_snapshot(
    id: &str,
    capture: &aiden_worktrees::ManagedWorktreeSnapshotCapture,
    provisioned_ignored: &[&str],
) -> aiden_git::ManagedWorktreeDeletionLifecycle {
    aiden_git::ManagedWorktreeDeletionLifecycle {
        force: false,
        snapshot: Some(aiden_git::ManagedWorktreeDeletionSnapshot {
            id: id.to_owned(),
            snapshot_ref: capture.snapshot_ref.clone(),
            commit: capture.commit.clone(),
            tree: capture.tree.clone(),
        }),
        provisioned_ignored: provisioned_ignored.iter().map(|entry| (*entry).to_owned()).collect(),
    }
}

fn delete_with(
    service: &GitService,
    repository: &Path,
    created: &aiden_worktrees::GitCreatedWorktree,
    retain_journal: bool,
    lifecycle: Option<&aiden_git::ManagedWorktreeDeletionLifecycle>,
) -> Result<aiden_git::GitDeleteWorktreeResult, aiden_git::ManagedDeleteError> {
    service.delete_managed_worktree_with_lifecycle(
        repository,
        &created.path,
        &created.branch,
        &created.created_from_head,
        Some(&created.worktree_git_dir),
        Some(&created.ownership_token),
        Some(created.worktree_device),
        Some(created.worktree_inode),
        retain_journal,
        lifecycle,
        None,
    )
}

fn usable(service: &GitService, repository: &Path, created: &aiden_worktrees::GitCreatedWorktree) -> bool {
    service
        .managed_worktree_usable(
            repository,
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

fn restore(
    service: &GitService,
    repository: &Path,
    root: &Path,
    created: &aiden_worktrees::GitCreatedWorktree,
    workspace_subpath: &str,
    commit: &mut dyn FnMut(&aiden_git::GitCreatedWorktree) -> Result<(), aiden_git::GitError>,
) -> Result<aiden_git::GitCreatedWorktree, aiden_git::GitError> {
    service.restore_deleted_managed_worktree_checkout(
        repository,
        root,
        &created.path,
        &created.branch,
        &created.worktree_git_dir,
        &created.ownership_token,
        workspace_subpath,
        commit,
        None,
    )
}

fn missing(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_err()
}

/// ts: snapshot-aware deletion removes a dirty managed worktree and journals it
#[test]
fn snapshot_aware_deletion_removes_a_dirty_managed_worktree_and_journals_it() {
    let fixture = Fixture::new();
    let root = fixture.directory();
    let service = fixture.service(None).with_worktree_directory_remover(remove_after_authorize());
    let created = ManagedWorktreeGit::new(&service)
        .create_worktree(&fixture.repository, &root, "codex/snapshot-delete", None, None)
        .unwrap();
    std::fs::write(created.path.join("README.md"), "dirty\n").unwrap();

    let snapshot_id = uuid::Uuid::new_v4().to_string();
    let capture = ManagedWorktreeGit::new(&service)
        .capture_managed_worktree_snapshot(&fixture.repository, &created.path, &snapshot_id, None)
        .unwrap();
    let journal = created.path.parent().unwrap().join(format!(".aiden-removing-{}.json", created.ownership_token));
    let lifecycle = lifecycle_snapshot(&snapshot_id, &capture, &[]);
    delete_with(&service, &fixture.repository, &created, true, Some(&lifecycle)).unwrap();

    assert!(missing(&created.path));
    let persisted: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&journal).unwrap()).unwrap();
    assert_eq!(persisted["version"], 4);
    assert_eq!(persisted["deletionMode"], "safe");
    assert_eq!(persisted["snapshotId"], snapshot_id);
    assert_eq!(persisted["snapshotRef"], capture.snapshot_ref);
    assert_eq!(persisted["snapshotCommit"], capture.commit);
    assert_eq!(persisted["snapshotTree"], capture.tree);
    assert_eq!(persisted["phase"], "filesystem_complete");
}

/// ts: safe deletion fails closed when the snapshot anchor disappeared after capture
#[test]
fn safe_deletion_fails_closed_when_the_snapshot_anchor_disappeared_after_capture() {
    let fixture = Fixture::new();
    let root = fixture.directory();
    let service = fixture.service(None).with_worktree_directory_remover(remove_after_authorize());
    let created = ManagedWorktreeGit::new(&service)
        .create_worktree(&fixture.repository, &root, "codex/anchor-loss", None, None)
        .unwrap();
    std::fs::write(created.path.join("README.md"), "dirty\n").unwrap();

    let snapshot_id = uuid::Uuid::new_v4().to_string();
    let capture = ManagedWorktreeGit::new(&service)
        .capture_managed_worktree_snapshot(&fixture.repository, &created.path, &snapshot_id, None)
        .unwrap();
    // Another Git process removes the durable anchor after capture. The captured tree is still
    // reachable in the object store, but nothing keeps it alive, so a safe deletion can no longer
    // promise a restorable result.
    fixture.git(&fixture.repository, &["update-ref", "-d", &capture.snapshot_ref]);

    let lifecycle = lifecycle_snapshot(&snapshot_id, &capture, &[]);
    let error = delete_with(&service, &fixture.repository, &created, true, Some(&lifecycle)).unwrap_err();
    assert_eq!(error.code(), aiden_git::GitErrorCode::DirtyWorktree);
    // The recoverable checkout is preserved rather than silently discarded.
    assert!(created.path.is_dir());
}

/// ts: safe deletion rejects a snapshot ref moved to another commit with the same tree
#[test]
fn safe_deletion_rejects_a_snapshot_ref_moved_to_another_commit_with_the_same_tree() {
    let fixture = Fixture::new();
    let root = fixture.directory();
    let service = fixture.service(None).with_worktree_directory_remover(remove_after_authorize());
    let created = ManagedWorktreeGit::new(&service)
        .create_worktree(&fixture.repository, &root, "codex/same-tree-ref", None, None)
        .unwrap();
    std::fs::write(created.path.join("README.md"), "dirty\n").unwrap();
    let snapshot_id = uuid::Uuid::new_v4().to_string();
    let capture = ManagedWorktreeGit::new(&service)
        .capture_managed_worktree_snapshot(&fixture.repository, &created.path, &snapshot_id, None)
        .unwrap();
    let replacement = fixture.git(
        &fixture.repository,
        &["commit-tree", &capture.tree, "-p", &capture.head, "-m", "same tree, different commit"],
    );
    assert_ne!(replacement, capture.commit);
    fixture.git(&fixture.repository, &["update-ref", &capture.snapshot_ref, &replacement, &capture.commit]);

    let lifecycle = lifecycle_snapshot(&snapshot_id, &capture, &[]);
    let error = delete_with(&service, &fixture.repository, &created, true, Some(&lifecycle)).unwrap_err();
    assert_eq!(error.code(), aiden_git::GitErrorCode::DirtyWorktree);
    assert!(created.path.is_dir());
    assert_eq!(std::fs::read_to_string(created.path.join("README.md")).unwrap(), "dirty\n");
}

/// ts: an unknown ignored file blocks safe deletion even with a snapshot
#[test]
fn an_unknown_ignored_file_blocks_safe_deletion_even_with_a_snapshot() {
    let fixture = Fixture::new();
    let root = fixture.directory();
    let service = fixture.service(None).with_worktree_directory_remover(remove_after_authorize());
    let created = ManagedWorktreeGit::new(&service)
        .create_worktree(&fixture.repository, &root, "codex/unknown-ignored", None, None)
        .unwrap();
    let exclude = fixture.repository.join(".git").join("info").join("exclude");
    let mut excluded = std::fs::read_to_string(&exclude).unwrap_or_default();
    excluded.push_str("\nuser-secret.env\n");
    std::fs::write(&exclude, excluded).unwrap();
    std::fs::write(created.path.join("user-secret.env"), "SECRET=1\n").unwrap();

    let snapshot_id = uuid::Uuid::new_v4().to_string();
    let capture = ManagedWorktreeGit::new(&service)
        .capture_managed_worktree_snapshot(&fixture.repository, &created.path, &snapshot_id, None)
        .unwrap();
    let lifecycle = lifecycle_snapshot(&snapshot_id, &capture, &[]);
    let error = delete_with(&service, &fixture.repository, &created, false, Some(&lifecycle)).unwrap_err();
    assert_eq!(error.code(), aiden_git::GitErrorCode::DirtyWorktree);
    assert!(!error.destructive_mutation_attempted);
    assert!(created.path.is_dir());
    assert_eq!(std::fs::read_to_string(created.path.join("user-secret.env")).unwrap(), "SECRET=1\n");
}

/// ts: a provisioned file inside an ignored directory does not block safe deletion
#[test]
fn a_provisioned_file_inside_an_ignored_directory_does_not_block_safe_deletion() {
    let fixture = Fixture::new();
    let root = fixture.directory();
    let service = fixture.service(None).with_worktree_directory_remover(remove_after_authorize());
    let created = ManagedWorktreeGit::new(&service)
        .create_worktree(&fixture.repository, &root, "codex/ignored-dir", None, None)
        .unwrap();
    // `generated/` collapses to a directory record under --ignored=matching while the allowlist
    // names the file inside it.
    let exclude = fixture.repository.join(".git").join("info").join("exclude");
    let mut excluded = std::fs::read_to_string(&exclude).unwrap_or_default();
    excluded.push_str("\ngenerated/\n");
    std::fs::write(&exclude, excluded).unwrap();
    std::fs::create_dir(created.path.join("generated")).unwrap();
    std::fs::write(created.path.join("generated").join("fixture.bin"), "fixture\n").unwrap();

    let snapshot_id = uuid::Uuid::new_v4().to_string();
    let capture = ManagedWorktreeGit::new(&service)
        .capture_managed_worktree_snapshot(&fixture.repository, &created.path, &snapshot_id, None)
        .unwrap();
    let lifecycle = lifecycle_snapshot(&snapshot_id, &capture, &["generated/fixture.bin"]);
    delete_with(&service, &fixture.repository, &created, false, Some(&lifecycle)).unwrap();
    assert!(missing(&created.path));
}

/// ts: an ignored directory holding unprovisioned files still blocks safe deletion
#[test]
fn an_ignored_directory_holding_unprovisioned_files_still_blocks_safe_deletion() {
    let fixture = Fixture::new();
    let root = fixture.directory();
    let service = fixture.service(None).with_worktree_directory_remover(remove_after_authorize());
    let created = ManagedWorktreeGit::new(&service)
        .create_worktree(&fixture.repository, &root, "codex/mixed-ignored", None, None)
        .unwrap();
    let exclude = fixture.repository.join(".git").join("info").join("exclude");
    let mut excluded = std::fs::read_to_string(&exclude).unwrap_or_default();
    excluded.push_str("\ngenerated/\n");
    std::fs::write(&exclude, excluded).unwrap();
    std::fs::create_dir(created.path.join("generated")).unwrap();
    std::fs::write(created.path.join("generated").join("fixture.bin"), "fixture\n").unwrap();
    std::fs::write(created.path.join("generated").join("extra.bin"), "user file\n").unwrap();

    let snapshot_id = uuid::Uuid::new_v4().to_string();
    let capture = ManagedWorktreeGit::new(&service)
        .capture_managed_worktree_snapshot(&fixture.repository, &created.path, &snapshot_id, None)
        .unwrap();
    let lifecycle = lifecycle_snapshot(&snapshot_id, &capture, &["generated/fixture.bin"]);
    let error = delete_with(&service, &fixture.repository, &created, false, Some(&lifecycle)).unwrap_err();
    assert_eq!(error.code(), aiden_git::GitErrorCode::DirtyWorktree);
    assert!(!error.destructive_mutation_attempted);
    assert!(created.path.is_dir());
    assert_eq!(std::fs::read_to_string(created.path.join("generated").join("extra.bin")).unwrap(), "user file\n");
}

/// ts: force deletion bypasses recoverability checks but not identity checks
#[test]
fn force_deletion_bypasses_recoverability_checks_but_not_identity_checks() {
    let fixture = Fixture::new();
    let root = fixture.directory();
    let service = fixture.service(None).with_worktree_directory_remover(remove_after_authorize());
    let created = ManagedWorktreeGit::new(&service)
        .create_worktree(&fixture.repository, &root, "codex/force-delete", None, None)
        .unwrap();
    std::fs::write(created.path.join("README.md"), "dirty\n").unwrap();
    let exclude = fixture.repository.join(".git").join("info").join("exclude");
    let mut excluded = std::fs::read_to_string(&exclude).unwrap_or_default();
    excluded.push_str("\nscratch.bin\n");
    std::fs::write(&exclude, excluded).unwrap();
    std::fs::write(created.path.join("scratch.bin"), "scratch\n").unwrap();

    let force = aiden_git::ManagedWorktreeDeletionLifecycle { force: true, ..Default::default() };
    delete_with(&service, &fixture.repository, &created, false, Some(&force)).unwrap();
    assert!(missing(&created.path));

    // Identity checks remain authoritative under force.
    let other = ManagedWorktreeGit::new(&service)
        .create_worktree(&fixture.repository, &root, "codex/force-identity", None, None)
        .unwrap();
    let error = service
        .delete_managed_worktree_with_lifecycle(
            &fixture.repository,
            &other.path,
            &other.branch,
            &other.created_from_head,
            Some(&other.worktree_git_dir),
            Some("11111111-1111-4111-8111-111111111111"),
            Some(other.worktree_device),
            Some(other.worktree_inode),
            false,
            Some(&force),
            None,
        )
        .unwrap_err();
    assert_eq!(error.code(), aiden_git::GitErrorCode::CommandFailed);
}

/// ts: content changed after the snapshot cannot be silently discarded
#[test]
fn content_changed_after_the_snapshot_cannot_be_silently_discarded() {
    let fixture = Fixture::new();
    let root = fixture.directory();
    let service = fixture.service(None).with_worktree_directory_remover(remove_after_authorize());
    let created = ManagedWorktreeGit::new(&service)
        .create_worktree(&fixture.repository, &root, "codex/snapshot-drift", None, None)
        .unwrap();
    std::fs::write(created.path.join("README.md"), "snapshot me\n").unwrap();
    let snapshot_id = uuid::Uuid::new_v4().to_string();
    let capture = ManagedWorktreeGit::new(&service)
        .capture_managed_worktree_snapshot(&fixture.repository, &created.path, &snapshot_id, None)
        .unwrap();
    // The user keeps working after the snapshot — the tree no longer matches.
    std::fs::write(created.path.join("README.md"), "newer content\n").unwrap();

    let lifecycle = lifecycle_snapshot(&snapshot_id, &capture, &[]);
    let error = delete_with(&service, &fixture.repository, &created, true, Some(&lifecycle)).unwrap_err();
    assert!(
        error.message().contains("snapshot")
            || error.message().contains("review")
            || error.message().contains("preserved"),
        "{}",
        error.message()
    );
    // needs_review semantics: the checkout survives inside quarantine with the post-snapshot edits
    // still on disk; nothing is silently discarded.
    let quarantine = created.path.parent().unwrap().join(format!(".aiden-removing-{}", created.ownership_token));
    assert_eq!(std::fs::read_to_string(quarantine.join("README.md")).unwrap(), "newer content\n");
    let journal: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(format!("{}.json", quarantine.display())).unwrap()).unwrap();
    assert_eq!(journal["phase"], "needs_review");
}

/// ts: a managed worktree deleted outside Aiden comes back on its branch, with commits made since
#[test]
fn a_managed_worktree_deleted_outside_aiden_comes_back_on_its_branch_with_commits_made_since() {
    let fixture = Fixture::new();
    let root = fixture.directory();
    let service = fixture.service(None);
    let created =
        ManagedWorktreeGit::new(&service).create_worktree(&fixture.repository, &root, "aiden/fix", None, None).unwrap();
    std::fs::write(created.path.join("fix.txt"), "fixed\n").unwrap();
    fixture.git(&created.path, &["add", "fix.txt"]);
    fixture.git(&created.path, &["commit", "-m", "Fix"]);
    let branch_head = fixture.git(&fixture.repository, &["rev-parse", "aiden/fix"]);
    std::fs::remove_dir_all(&created.path).unwrap();
    assert!(!usable(&service, &fixture.repository, &created));

    // Saving the restored record fails: the new checkout is taken away again and the branch is
    // untouched, so Restore can simply be tried again.
    let failed = restore(&service, &fixture.repository, &root, &created, "", &mut |_| {
        Err(aiden_git::GitError::new(aiden_git::GitErrorCode::CommandFailed, "disk full"))
    })
    .unwrap_err();
    assert!(failed.message.contains("disk full"), "{}", failed.message);
    assert!(missing(&created.path));
    assert_eq!(fixture.git(&fixture.repository, &["rev-parse", "aiden/fix"]), branch_head, "the branch is kept");
    assert!(
        !fixture
            .git(&fixture.repository, &["worktree", "list", "--porcelain"])
            .contains(&format!("worktree {}", created.path.display())),
        "the rolled-back checkout is not registered"
    );

    let mut recorded: Option<String> = None;
    let restored = restore(&service, &fixture.repository, &root, &created, "", &mut |worktree| {
        recorded = Some(worktree.ownership_token.clone());
        Ok(())
    })
    .unwrap();
    assert_eq!(
        recorded.as_deref(),
        Some(restored.ownership_token.as_str()),
        "the new identity is recorded before it returns"
    );
    assert_eq!(restored.path, created.path, "it is back in the same place");
    assert_eq!(std::fs::read_to_string(restored.path.join("fix.txt")).unwrap(), "fixed\n", "with the branch's commits");
    assert_eq!(fixture.git(&restored.path, &["rev-parse", "HEAD"]), branch_head);
    assert_eq!(fixture.git(&restored.path, &["branch", "--show-current"]), "aiden/fix");
    assert_ne!(restored.ownership_token, created.ownership_token);
    let usable_restored = service
        .managed_worktree_usable(
            &fixture.repository,
            &restored.path,
            "aiden/fix",
            Some(&restored.worktree_git_dir),
            Some(&restored.ownership_token),
            Some(restored.worktree_device),
            Some(restored.worktree_inode),
            None,
        )
        .unwrap();
    assert!(usable_restored, "Aiden admits the restored checkout under its new identity");
    let listed: Vec<String> =
        fixture.git(&fixture.repository, &["worktree", "list", "--porcelain"]).split('\n').map(str::to_owned).collect();
    assert_eq!(
        listed.iter().filter(|line| line.as_str() == "branch refs/heads/aiden/fix").count(),
        1,
        "Git records it once"
    );
    assert!(!listed.iter().any(|line| line.starts_with("prunable")), "the stale record is gone");
}

/// ts: a failed restore keeps the folder when something was written into it meanwhile
#[test]
fn a_failed_restore_keeps_the_folder_when_something_was_written_into_it_meanwhile() {
    let fixture = Fixture::new();
    let root = fixture.directory();
    let service = fixture.service(None);
    let created = ManagedWorktreeGit::new(&service)
        .create_worktree(&fixture.repository, &root, "aiden/edited", None, None)
        .unwrap();
    let branch_head = fixture.git(&fixture.repository, &["rev-parse", "aiden/edited"]);
    std::fs::remove_dir_all(&created.path).unwrap();
    // An editor still open on the folder writes into it as soon as it is back, and then saving
    // the restored record fails.
    let error = restore(&service, &fixture.repository, &root, &created, "", &mut |restored| {
        std::fs::write(restored.path.join("editor-unsaved-work.txt"), "unsaved\n").unwrap();
        Err(aiden_git::GitError::new(aiden_git::GitErrorCode::CommandFailed, "disk full"))
    })
    .unwrap_err();
    assert!(error.message.contains("kept the folder"), "{}", error.message);
    assert_eq!(
        std::fs::read_to_string(created.path.join("editor-unsaved-work.txt")).unwrap(),
        "unsaved\n",
        "what was written is still there"
    );
    assert_eq!(fixture.git(&fixture.repository, &["rev-parse", "aiden/edited"]), branch_head, "the branch is kept");
    assert_eq!(
        fixture.git(&created.path, &["branch", "--show-current"]),
        "aiden/edited",
        "the kept folder is still a checkout"
    );

    // As the message says: delete the folder, then Restore again.
    std::fs::remove_dir_all(&created.path).unwrap();
    let restored = restore(&service, &fixture.repository, &root, &created, "", &mut |_| Ok(())).unwrap();
    assert_eq!(restored.path, created.path);
    assert_eq!(fixture.git(&restored.path, &["branch", "--show-current"]), "aiden/edited");
    assert!(missing(&restored.path.join("editor-unsaved-work.txt")));
}

/// ts: a failed restore never deletes an ignored file written while it was undoing itself
#[test]
fn a_failed_restore_never_deletes_an_ignored_file_written_while_it_was_undoing_itself() {
    let fixture = Fixture::new();
    let root = fixture.directory();
    let armed = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let backup_written = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let checkout = Arc::new(std::sync::Mutex::new(PathBuf::new()));
    let hooks = {
        let armed = Arc::clone(&armed);
        let backup_written = Arc::clone(&backup_written);
        let checkout = Arc::clone(&checkout);
        aiden_git::ManagedRestoreHooks {
            after_rollback_status: Some(Arc::new(move |work_tree: &Path| {
                if armed.swap(false, std::sync::atomic::Ordering::SeqCst) {
                    std::fs::write(work_tree.join("editor-backup.txt"), "backup\n").unwrap();
                    backup_written.store(true, std::sync::atomic::Ordering::SeqCst);
                    *checkout.lock().unwrap() = work_tree.to_path_buf();
                }
            })),
            ..Default::default()
        }
    };
    let service = fixture.service(None).with_managed_restore_hooks(hooks);
    let created = ManagedWorktreeGit::new(&service)
        .create_worktree(&fixture.repository, &root, "aiden/backup", None, None)
        .unwrap();
    std::fs::write(created.path.join(".gitignore"), "editor-backup.txt\n").unwrap();
    fixture.git(&created.path, &["add", ".gitignore"]);
    fixture.git(&created.path, &["commit", "-m", "Ignore editor backups"]);
    std::fs::remove_dir_all(&created.path).unwrap();
    // An editor saves an ignored backup right after the rollback has looked at the folder and
    // found it clean.
    let armed_for_commit = Arc::clone(&armed);
    restore(&service, &fixture.repository, &root, &created, "", &mut move |_| {
        armed_for_commit.store(true, std::sync::atomic::Ordering::SeqCst);
        Err(aiden_git::GitError::new(aiden_git::GitErrorCode::CommandFailed, "disk full"))
    })
    .unwrap_err();
    assert!(!armed.load(std::sync::atomic::Ordering::SeqCst), "the rollback looked at the folder");
    assert!(backup_written.load(std::sync::atomic::Ordering::SeqCst));
    assert_eq!(
        std::fs::read_to_string(created.path.join("editor-backup.txt")).unwrap(),
        "backup\n",
        "the backup survives in the worktree's place"
    );
}

/// ts: a restore leaves alone a folder put back from the Trash while it was checking for room
#[test]
fn a_restore_leaves_alone_a_folder_put_back_from_the_trash_while_it_was_checking_for_room() {
    let fixture = Fixture::new();
    let root = fixture.directory();
    let trash = fixture.directory().join("in-the-trash");
    let target = Arc::new(std::sync::Mutex::new(PathBuf::new()));
    let hooks = {
        let trash = trash.clone();
        let target = Arc::clone(&target);
        aiden_git::ManagedRestoreHooks {
            after_checkout_measure: Some(Arc::new(move || {
                let target = target.lock().unwrap().clone();
                std::fs::rename(&trash, target).unwrap();
            })),
            ..Default::default()
        }
    };
    let service = fixture.service(None).with_managed_restore_hooks(hooks);
    let created = ManagedWorktreeGit::new(&service)
        .create_worktree(&fixture.repository, &root, "aiden/trash", None, None)
        .unwrap();
    std::fs::write(created.path.join(".gitignore"), ".env\n").unwrap();
    fixture.git(&created.path, &["add", ".gitignore"]);
    fixture.git(&created.path, &["commit", "-m", "Ignore .env"]);
    std::fs::write(created.path.join(".env"), "SECRET=1\n").unwrap();
    *target.lock().unwrap() = created.path.clone();
    std::fs::rename(&created.path, &trash).unwrap();
    let error = restore(&service, &fixture.repository, &root, &created, "", &mut |_| Ok(())).unwrap_err();
    assert!(error.message.contains("already there"), "{}", error.message);
    assert_eq!(
        std::fs::read_to_string(created.path.join(".env")).unwrap(),
        "SECRET=1\n",
        "the ignored file it held is kept"
    );
}

/// ts: a restore leaves alone a folder put back from the Trash just as Git's old record is cleared
#[test]
fn a_restore_leaves_alone_a_folder_put_back_from_the_trash_just_as_gits_old_record_is_cleared() {
    let fixture = Fixture::new();
    let root = fixture.directory();
    let trash = fixture.directory().join("in-the-trash");
    let target = Arc::new(std::sync::Mutex::new(PathBuf::new()));
    let hooks = {
        let trash = trash.clone();
        let target = Arc::clone(&target);
        aiden_git::ManagedRestoreHooks {
            after_set_aside_record: Some(Arc::new(move |_set_aside: &Path, _git_dir: &Path| {
                let target = target.lock().unwrap().clone();
                drop(std::fs::rename(&trash, target));
            })),
            ..Default::default()
        }
    };
    let service = fixture.service(None).with_managed_restore_hooks(hooks);
    let created = ManagedWorktreeGit::new(&service)
        .create_worktree(&fixture.repository, &root, "aiden/late-trash", None, None)
        .unwrap();
    std::fs::write(created.path.join(".gitignore"), ".env\n").unwrap();
    fixture.git(&created.path, &["add", ".gitignore"]);
    fixture.git(&created.path, &["commit", "-m", "Ignore .env"]);
    std::fs::write(created.path.join(".env"), "SECRET=1\n").unwrap();
    *target.lock().unwrap() = created.path.clone();
    std::fs::rename(&created.path, &trash).unwrap();
    let error = restore(&service, &fixture.repository, &root, &created, "", &mut |_| Ok(())).unwrap_err();
    assert!(error.message.contains("already there"), "{}", error.message);
    assert_eq!(
        std::fs::read_to_string(created.path.join(".env")).unwrap(),
        "SECRET=1\n",
        "the ignored file it held is kept"
    );
    assert_eq!(
        fixture.git(&created.path, &["branch", "--show-current"]),
        "aiden/late-trash",
        "and Git's record of it is back, so it is still a checkout"
    );
}

/// ts: a folder put back from the Trash just before the new checkout keeps its Git record
#[test]
fn a_folder_put_back_from_the_trash_just_before_the_new_checkout_keeps_its_git_record() {
    let fixture = Fixture::new();
    let root = fixture.directory();
    let trash = fixture.directory().join("in-the-trash");
    let target = Arc::new(std::sync::Mutex::new(PathBuf::new()));
    let hooks = {
        let trash = trash.clone();
        let target = Arc::clone(&target);
        aiden_git::ManagedRestoreHooks {
            before_worktree_add: Some(Arc::new(move |_target: &Path| {
                let target = target.lock().unwrap().clone();
                drop(std::fs::rename(&trash, target));
            })),
            ..Default::default()
        }
    };
    let service = fixture.service(None).with_managed_restore_hooks(hooks);
    let created = ManagedWorktreeGit::new(&service)
        .create_worktree(&fixture.repository, &root, "aiden/at-add", None, None)
        .unwrap();
    std::fs::write(created.path.join(".gitignore"), ".env\n").unwrap();
    fixture.git(&created.path, &["add", ".gitignore"]);
    fixture.git(&created.path, &["commit", "-m", "Ignore .env"]);
    std::fs::write(created.path.join(".env"), "SECRET=1\n").unwrap();
    *target.lock().unwrap() = created.path.clone();
    std::fs::rename(&created.path, &trash).unwrap();
    let _ = restore(&service, &fixture.repository, &root, &created, "", &mut |_| Ok(())).unwrap_err();
    assert_eq!(
        std::fs::read_to_string(created.path.join(".env")).unwrap(),
        "SECRET=1\n",
        "the ignored file it held is kept"
    );
    assert_eq!(
        fixture.git(&created.path, &["branch", "--show-current"]),
        "aiden/at-add",
        "and Git's record of it is back, so it is still a checkout"
    );
}

/// ts: a restore finishes when Git's old record cannot be deleted afterwards
#[test]
fn a_restore_finishes_when_gits_old_record_cannot_be_deleted_afterwards() {
    let fixture = Fixture::new();
    let root = fixture.directory();
    let hooks = aiden_git::ManagedRestoreHooks {
        before_discard_set_aside: Some(Arc::new(|_set_aside: &Path| Err("permission denied".to_owned()))),
        ..Default::default()
    };
    let service = fixture.service(None).with_managed_restore_hooks(hooks);
    let created = ManagedWorktreeGit::new(&service)
        .create_worktree(&fixture.repository, &root, "aiden/stuck-record", None, None)
        .unwrap();
    std::fs::remove_dir_all(&created.path).unwrap();
    let mut recorded: Option<String> = None;
    let restored = restore(&service, &fixture.repository, &root, &created, "", &mut |worktree| {
        recorded = Some(worktree.ownership_token.clone());
        Ok(())
    })
    .unwrap();
    assert_eq!(recorded.as_deref(), Some(restored.ownership_token.as_str()), "the new identity is still recorded");
    let usable_restored = service
        .managed_worktree_usable(
            &fixture.repository,
            &restored.path,
            "aiden/stuck-record",
            Some(&restored.worktree_git_dir),
            Some(&restored.ownership_token),
            Some(restored.worktree_device),
            Some(restored.worktree_inode),
            None,
        )
        .unwrap();
    assert!(usable_restored);
}

/// ts: a restore never lets a folder that was moved to the Trash share the new checkout
#[test]
fn a_restore_never_lets_a_folder_that_was_moved_to_the_trash_share_the_new_checkout() {
    let fixture = Fixture::new();
    let root = fixture.directory();
    let trash = fixture.directory();
    let service = fixture.service(None);
    let created = ManagedWorktreeGit::new(&service)
        .create_worktree(&fixture.repository, &root, "aiden/trashed", None, None)
        .unwrap();
    let trashed = trash.join(created.path.file_name().unwrap());
    std::fs::rename(&created.path, &trashed).unwrap();
    let restored = restore(&service, &fixture.repository, &root, &created, "", &mut |_| Ok(())).unwrap();
    assert_eq!(fixture.git(&restored.path, &["branch", "--show-current"]), "aiden/trashed");
    // The trashed copy still points at the old record; it must not reach the new one, or Git
    // commands there would change the restored checkout.
    std::fs::write(trashed.join("stray.txt"), "stray\n").unwrap();
    assert!(fixture.git_fails(&trashed, &["add", "stray.txt"]));
    assert_eq!(
        fixture.git(&restored.path, &["status", "--porcelain"]),
        "",
        "the restored checkout's index is untouched"
    );
}

/// ts: a workspace in a subfolder the branch no longer has is not restored
#[test]
fn a_workspace_in_a_subfolder_the_branch_no_longer_has_is_not_restored() {
    let fixture = Fixture::new();
    let root = fixture.directory();
    let service = fixture.service(None);
    let created = ManagedWorktreeGit::new(&service)
        .create_worktree(&fixture.repository, &root, "aiden/nested", None, None)
        .unwrap();
    std::fs::create_dir(created.path.join("app")).unwrap();
    std::fs::write(created.path.join("app").join("index.txt"), "app\n").unwrap();
    fixture.git(&created.path, &["add", "app"]);
    fixture.git(&created.path, &["commit", "-m", "Add app"]);
    fixture.git(&created.path, &["rm", "-r", "-q", "app"]);
    fixture.git(&created.path, &["commit", "-m", "Remove app"]);
    std::fs::remove_dir_all(&created.path).unwrap();
    let mut saved = false;
    let error = restore(&service, &fixture.repository, &root, &created, "app", &mut |_| {
        saved = true;
        Ok(())
    })
    .unwrap_err();
    assert!(error.message.contains("no longer has this workspace's folder"), "{}", error.message);
    assert!(!saved, "nothing is recorded for a folder that is not there");
    assert!(missing(&created.path), "the checkout it made is taken away again");
}

/// ts: a failed restore puts the folder back when a late write stops its removal
#[test]
fn a_failed_restore_puts_the_folder_back_when_a_late_write_stops_its_removal() {
    let fixture = Fixture::new();
    let root = fixture.directory();
    let removals = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let remover = {
        let removals = Arc::clone(&removals);
        Arc::new(move |request: &aiden_git::RemovalRequest<'_>| {
            removals.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            std::fs::write(request.path.join("editor-unsaved-work.txt"), "unsaved\n").unwrap();
            if let Some(authorize) = request.authorize {
                authorize(request.path, "digest")?;
            }
            Err(aiden_git::ManagedRemoverError::with_message(
                aiden_git::RemoverFailure::IoFailed,
                "the removal should have been refused",
            ))
        }) as aiden_git::WorktreeDirectoryRemover
    };
    let service = fixture.service(None).with_worktree_directory_remover(remover);
    let created = ManagedWorktreeGit::new(&service)
        .create_worktree(&fixture.repository, &root, "aiden/late", None, None)
        .unwrap();
    let branch_head = fixture.git(&fixture.repository, &["rev-parse", "aiden/late"]);
    std::fs::remove_dir_all(&created.path).unwrap();
    let error = restore(&service, &fixture.repository, &root, &created, "", &mut |_| {
        Err(aiden_git::GitError::new(aiden_git::GitErrorCode::CommandFailed, "disk full"))
    })
    .unwrap_err();
    assert!(error.message.contains("kept the folder"), "{}", error.message);
    assert_eq!(removals.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_eq!(
        std::fs::read_to_string(created.path.join("editor-unsaved-work.txt")).unwrap(),
        "unsaved\n",
        "back where it was"
    );
    assert_eq!(
        fixture.git(&created.path, &["branch", "--show-current"]),
        "aiden/late",
        "and still a checkout of its branch"
    );
    assert_eq!(fixture.git(&fixture.repository, &["rev-parse", "aiden/late"]), branch_head, "the branch is kept");
    let leftovers: Vec<String> = std::fs::read_dir(created.path.parent().unwrap())
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with(".aiden-"))
        .collect();
    assert_eq!(leftovers, Vec::<String>::new(), "nothing is left set aside");
}

/// ts: a failed restore keeps its removal record when something new took the folder's place
#[test]
fn a_failed_restore_keeps_its_removal_record_when_something_new_took_the_folders_place() {
    let fixture = Fixture::new();
    let root = fixture.directory();
    let target = Arc::new(std::sync::Mutex::new(PathBuf::new()));
    let remover = {
        let target = Arc::clone(&target);
        Arc::new(move |request: &aiden_git::RemovalRequest<'_>| {
            std::fs::write(request.path.join("editor-unsaved-work.txt"), "unsaved\n").unwrap();
            let target = target.lock().unwrap().clone();
            if std::fs::create_dir(&target).is_err() {
                return Err(aiden_git::ManagedRemoverError::new(aiden_git::RemoverFailure::IoFailed));
            }
            std::fs::write(target.join("watcher.txt"), "watcher\n").unwrap();
            if let Some(authorize) = request.authorize {
                drop(authorize(request.path, "digest"));
            }
            Ok(())
        }) as aiden_git::WorktreeDirectoryRemover
    };
    let service = fixture.service(None).with_worktree_directory_remover(remover);
    let created = ManagedWorktreeGit::new(&service)
        .create_worktree(&fixture.repository, &root, "aiden/collide", None, None)
        .unwrap();
    *target.lock().unwrap() = created.path.clone();
    std::fs::remove_dir_all(&created.path).unwrap();
    let error = restore(&service, &fixture.repository, &root, &created, "", &mut |_| {
        Err(aiden_git::GitError::new(aiden_git::GitErrorCode::CommandFailed, "disk full"))
    })
    .unwrap_err();
    assert!(!error.message.contains("kept the folder"), "{}", error.message);
    assert_eq!(
        std::fs::read_to_string(created.path.join("watcher.txt")).unwrap(),
        "watcher\n",
        "the new folder is left alone"
    );
    let set_aside: Vec<String> = std::fs::read_dir(created.path.parent().unwrap())
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with(".aiden-"))
        .collect();
    assert!(set_aside.iter().any(|name| name.ends_with(".json")), "the removal record is kept for recovery");
    let folder = set_aside.iter().find(|name| !name.ends_with(".json")).unwrap();
    assert_eq!(
        std::fs::read_to_string(created.path.parent().unwrap().join(folder).join("editor-unsaved-work.txt")).unwrap(),
        "unsaved\n",
        "and the saved work is still in the set-aside folder"
    );
}

/// ts: a deleted worktree whose branch now needs a checkout filter is not restored
#[test]
fn a_deleted_worktree_whose_branch_now_needs_a_checkout_filter_is_not_restored() {
    let fixture = Fixture::new();
    let root = fixture.directory();
    let service = fixture.service(None);
    let created = ManagedWorktreeGit::new(&service)
        .create_worktree(&fixture.repository, &root, "aiden/filtered", None, None)
        .unwrap();
    // After its first checkout, the branch gained a file that a configured filter would rewrite
    // (and run a command for) on checkout.
    let sentinel = fixture.directory().join("smudged");
    fixture.git(
        &fixture.repository,
        &["config", "filter.probe.smudge", &format!("touch {:?}; cat", sentinel.display().to_string())],
    );
    std::fs::write(created.path.join(".gitattributes"), "data.txt filter=probe\n").unwrap();
    std::fs::write(created.path.join("data.txt"), "data\n").unwrap();
    fixture.git(&created.path, &["add", ".gitattributes", "data.txt"]);
    fixture.git(&created.path, &["commit", "-m", "Add filtered data"]);
    std::fs::remove_dir_all(&created.path).unwrap();
    let _ = restore(&service, &fixture.repository, &root, &created, "", &mut |_| Ok(())).unwrap_err();
    assert!(missing(&created.path), "no checkout was made");
    assert!(missing(&sentinel), "the filter never ran");
    assert!(
        fixture
            .git(&fixture.repository, &["worktree", "list", "--porcelain"])
            .contains(&format!("worktree {}", created.path.display())),
        "Git's record of the deleted folder is left as it was"
    );
}

/// ts: a deleted worktree is not restored when its branch is gone, taken, or the record is not Aiden's
#[test]
fn a_deleted_worktree_is_not_restored_when_its_branch_is_gone_taken_or_the_record_is_not_aidens() {
    let fixture = Fixture::new();
    let root = fixture.directory();
    let service = fixture.service(None);
    let restore_with = |created: &aiden_worktrees::GitCreatedWorktree,
                        branch: &str,
                        token: &str|
     -> Result<aiden_git::GitCreatedWorktree, aiden_git::GitError> {
        service.restore_deleted_managed_worktree_checkout(
            &fixture.repository,
            &root,
            &created.path,
            branch,
            &created.worktree_git_dir,
            token,
            "",
            &mut |_| Ok(()),
            None,
        )
    };

    // The folder is still there.
    let present = ManagedWorktreeGit::new(&service)
        .create_worktree(&fixture.repository, &root, "aiden/present", None, None)
        .unwrap();
    assert!(
        restore_with(&present, "aiden/present", &present.ownership_token)
            .unwrap_err()
            .message
            .contains("already there")
    );

    // The branch was deleted after the folder.
    let deleted = ManagedWorktreeGit::new(&service)
        .create_worktree(&fixture.repository, &root, "aiden/deleted", None, None)
        .unwrap();
    std::fs::remove_dir_all(&deleted.path).unwrap();
    fixture.git(&fixture.repository, &["worktree", "prune"]);
    fixture.git(&fixture.repository, &["branch", "-D", "aiden/deleted"]);
    assert!(
        restore_with(&deleted, "aiden/deleted", &deleted.ownership_token)
            .unwrap_err()
            .message
            .contains("no longer exists")
    );
    assert_eq!(
        service.managed_worktree_branch_head(&fixture.repository, "aiden/deleted").unwrap(),
        None,
        "nothing recreated the branch"
    );

    // Another worktree now has the branch checked out.
    let taken = ManagedWorktreeGit::new(&service)
        .create_worktree(&fixture.repository, &root, "aiden/taken", None, None)
        .unwrap();
    std::fs::remove_dir_all(&taken.path).unwrap();
    fixture.git(&fixture.repository, &["worktree", "prune"]);
    let elsewhere = fixture.directory().join("elsewhere");
    fixture.git(&fixture.repository, &["worktree", "add", &elsewhere.display().to_string(), "aiden/taken"]);
    assert!(
        restore_with(&taken, "aiden/taken", &taken.ownership_token)
            .unwrap_err()
            .message
            .contains("checked out in another worktree")
    );

    // Git's record of the folder carries another owner's marker: it is left alone.
    let foreign = ManagedWorktreeGit::new(&service)
        .create_worktree(&fixture.repository, &root, "aiden/foreign", None, None)
        .unwrap();
    std::fs::remove_dir_all(&foreign.path).unwrap();
    let foreign_token = uuid::Uuid::new_v4().to_string();
    assert!(
        restore_with(&foreign, "aiden/foreign", &foreign_token)
            .unwrap_err()
            .message
            .contains("ownership could not be verified")
    );
    assert!(
        fixture
            .git(&fixture.repository, &["worktree", "list", "--porcelain"])
            .contains(&format!("worktree {}", foreign.path.display())),
        "the registration it could not verify is kept"
    );
}

/// A provisioner whose host has no included-file transfer capability (the TS helper is
/// Darwin-only): Git queries still run for real.
struct NoTransfer<'a> {
    git: ManagedWorktreeGit<'a>,
}

impl WorktreeProvisionerDependencies for NoTransfer<'_> {
    fn list_files(&mut self, cwd: &Path, args: &[String]) -> Result<String, String> {
        self.git.list_files(cwd, args).map_err(|error| error.message)
    }
    fn check_ignored(&mut self, cwd: &Path, paths: &[String]) -> Result<Vec<String>, String> {
        self.git.check_ignored_paths(cwd, paths, None).map_err(|error| error.message)
    }
    fn included_file_transfer_supported(&self) -> bool {
        false
    }
}

/// ts: .worktreeinclude provisioning is a no-op without the macOS transfer helper
#[test]
fn worktreeinclude_provisioning_is_a_no_op_without_the_macos_transfer_helper() {
    let fixture = Fixture::new();
    let worktree_path = fixture.directory();
    std::fs::write(fixture.repository.join(".gitignore"), ".env\n").unwrap();
    fixture.git(&fixture.repository, &["add", ".gitignore"]);
    fixture.git(&fixture.repository, &["commit", "-m", "ignore"]);
    std::fs::write(fixture.repository.join(".env"), "SECRET=42\n").unwrap();
    std::fs::write(fixture.repository.join(".worktreeinclude"), ".env\n").unwrap();

    let service = fixture.service(None);
    // The Darwin-only transfer helper cannot exist on this host; provisioning must degrade to an
    // empty record instead of failing worktree creation.
    let mut dependencies = NoTransfer { git: ManagedWorktreeGit::new(&service) };
    let provisioned =
        provision_worktree_included_files(&mut dependencies, &fixture.repository, &worktree_path, |_| {}, &mut || {
            false
        })
        .unwrap();
    assert_eq!(provisioned.provisioned, Vec::<String>::new());
    assert!(missing(&worktree_path.join(".env")));
}

/// ts: provisionManagedWorktreeFilesBatch settles only after exit on abort and keeps disk 1:1 with onProvisioned
#[test]
fn provision_managed_worktree_files_batch_settles_only_after_exit_on_abort_and_keeps_disk_1_1_with_on_provisioned() {
    let fixture = Fixture::new();
    let source_root = fixture.directory();
    let destination_root = fixture.directory();
    let mut paths: Vec<String> = Vec::new();
    for index in 0..40 {
        let name = format!("f-{index:02}.txt");
        std::fs::write(source_root.join(&name), format!("payload-{index}\n")).unwrap();
        paths.push(name);
    }
    let mut source_identity = aiden_worktrees::capture_managed_worktree_root_identity(&source_root).unwrap();
    source_identity.path = source_root.clone();
    let destination_identity = aiden_worktrees::capture_managed_worktree_root_identity(&destination_root).unwrap();

    // 1. Mid-batch abort: every file on disk was reported to on_provisioned (0 untracked or temp
    // files), and no callbacks fire after the rejection.
    let aborted = std::cell::Cell::new(false);
    let reported: std::cell::RefCell<Vec<String>> = std::cell::RefCell::new(Vec::new());
    let mut is_aborted = || aborted.get();
    let error = aiden_worktrees::provision_files_until(
        &source_identity,
        &destination_identity,
        &paths,
        1024 * 1024,
        &mut is_aborted,
        |relative, _| {
            reported.borrow_mut().push(relative.to_owned());
            if reported.borrow().len() == 5 {
                aborted.set(true);
            }
        },
    )
    .unwrap_err();
    assert_eq!(error.code, aiden_worktrees::ManagedWorktreeFileIoCode::Aborted);
    let count_at_reject = reported.borrow().len();
    let mut files_on_disk: Vec<String> = std::fs::read_dir(&destination_root)
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    files_on_disk.sort();
    let mut reported_sorted = reported.borrow().clone();
    reported_sorted.sort();
    assert_eq!(
        files_on_disk, reported_sorted,
        "Every file installed on disk must match onProvisioned 1:1 at rejection (no untracked or .tmp leftovers)"
    );
    assert_eq!(reported.borrow().len(), count_at_reject, "No onProvisioned callbacks may fire after rejection");
    let mut after: Vec<String> = std::fs::read_dir(&destination_root)
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    after.sort();
    assert_eq!(after, files_on_disk);

    // 2. A panic inside onProvisioned unwinds instead of corrupting the batch's bookkeeping: the
    // file it was called for is already on disk, and the reported set stays 1:1 with the disk.
    let destination_two = fixture.directory();
    let destination_two_identity = aiden_worktrees::capture_managed_worktree_root_identity(&destination_two).unwrap();
    let reported_two: std::cell::RefCell<Vec<String>> = std::cell::RefCell::new(Vec::new());
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut is_aborted = || false;
        aiden_worktrees::provision_files_until(
            &source_identity,
            &destination_two_identity,
            &paths[..5],
            1024 * 1024,
            &mut is_aborted,
            |relative, _| {
                reported_two.borrow_mut().push(relative.to_owned());
                panic!("callback boom");
            },
        )
    }));
    assert!(outcome.is_err(), "the callback panic propagates");
    let mut disk: Vec<String> = std::fs::read_dir(&destination_two)
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    disk.sort();
    assert_eq!(disk, vec!["f-00.txt".to_owned()], "the reported file is already installed");
}
