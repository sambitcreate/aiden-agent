//! port-of: main/services/git.test.ts
//!
//! v0.1 ports the read-only surface (parsers, info, branches, workspace summary, the runner's
//! bounds, environment and redaction). Mutations, review, push, commit, worktrees and the read
//! caches port at v0.3 (see the ledger's excludedCases).

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use aiden_core::FakeClock;
use aiden_git::runner::pause;
use aiden_git::{
    CancelToken, GitErrorCode, ParsedStatus, RemoteRefs, ReviewFile, ReviewFileStatus, parse_git_name_status,
    parse_git_numstat, parse_git_review_status, parse_git_status, parse_remote_refs,
};
use aiden_testkit::TempRoot;

use crate::support::{
    Overrides, canonical, create_repository, fixture_git, fixture_service, wait_for_file, write_script,
};

fn file(path: &str, previous: Option<&str>, status: ReviewFileStatus, staged: bool, unstaged: bool) -> ReviewFile {
    ReviewFile { path: path.into(), previous_path: previous.map(str::to_owned), status, staged, unstaged }
}

/// ts: a workspace summary names the repository root, and only a clean answer says a folder is not a repository
#[test]
fn a_workspace_summary_names_the_repository_root() {
    let repo = create_repository();
    let service = fixture_service(repo.root(), None, None);
    let repository = repo.path();
    let canonical_repository = canonical(repository).to_string_lossy().into_owned();
    let subfolder = repository.join("packages/web");
    std::fs::create_dir_all(&subfolder).unwrap();
    repo.write("NOTES.md", "draft\n");

    let top = service.workspace_summary(repository, None).unwrap();
    let nested = service.workspace_summary(&subfolder, None).unwrap();
    assert_eq!(top.root, canonical_repository);
    assert_eq!(nested.root, canonical_repository, "folders in one repository share its root");
    assert!(nested.info.is_repo);
    assert_eq!(nested.info.branch.as_deref(), Some("main"));
    assert_eq!(nested.info.uncommitted, 1);

    let plain = TempRoot::new();
    let summary = service.workspace_summary(plain.path(), None).unwrap();
    assert_eq!((summary.root, summary.info.is_repo), (canonical(plain.path()).to_string_lossy().into_owned(), false));
    assert_eq!(summary.info.to_value(), aiden_json::json!({ "isRepo": false }));

    assert!(service.workspace_summary(&plain.path().join("missing"), None).is_err(), "a missing folder is a failure");

    let corrupt_root = TempRoot::new();
    let corrupt = corrupt_root.dir("corrupt");
    std::fs::write(corrupt.join(".git"), "gitdir: /nonexistent/aiden-corrupt-repository\n").unwrap();
    assert!(service.workspace_summary(&corrupt, None).is_err(), "a broken repository is a failure");

    repo.git(&["checkout", "-q", "--detach"]);
    let detached = service.workspace_summary(repository, None).unwrap();
    assert!(detached.info.is_repo);
    assert!(detached.info.detached);
}

/// ts: the workspace summary reader lets a slow git status finish that an ordinary read gives up on
#[test]
fn the_workspace_summary_reader_lets_a_slow_git_status_finish() {
    let repo = create_repository();
    let root = repo.root().path();
    let started = root.join("status-started");
    let release = root.join("status-release");
    // `git status` waits, in real time, until the test releases it; everything else is real Git.
    let wrapper = write_script(
        &root.join("git-slow-status"),
        &format!(
            "#!/bin/sh\nif [ \"$1\" = status ]; then\n  echo started > '{0}'\n  while [ ! -f '{1}' ] && kill -0 $PPID; do sleep 0.01; done\nfi\nexec git \"$@\"\n",
            started.display(),
            release.display()
        ),
    );
    // Git's time limits run on the fake clock, so ten seconds pass at once.
    let clock = Arc::new(FakeClock::new(0));
    let overrides = |summary_reader| Overrides { clock: Some(clock.clone()), summary_reader, ..Overrides::default() };

    let ordinary = Arc::new(fixture_service(repo.root(), Some(&wrapper), Some(overrides(false))));
    let path = repo.path().to_path_buf();
    let reading = {
        let (service, path) = (Arc::clone(&ordinary), path.clone());
        std::thread::spawn(move || service.info(&path, None))
    };
    assert!(wait_for_file(&started, Duration::from_secs(10)), "git status never started");
    std::fs::remove_file(&started).unwrap();
    clock.advance(10_000);
    assert_eq!(
        reading.join().unwrap().map_err(|e| e.code),
        Err(GitErrorCode::Timeout),
        "an ordinary read keeps its short limit"
    );

    let summary = Arc::new(fixture_service(repo.root(), Some(&wrapper), Some(overrides(true))));
    let reading = {
        let (service, path) = (Arc::clone(&summary), path.clone());
        std::thread::spawn(move || service.workspace_summary(&path, None))
    };
    assert!(wait_for_file(&started, Duration::from_secs(10)), "git status never started");
    clock.advance(10_000);
    std::fs::write(&release, "go\n").unwrap();
    let read = reading.join().unwrap().unwrap();
    assert_eq!(read.root, canonical(&path).to_string_lossy());
    assert!(read.info.is_repo);
    assert_eq!(read.info.branch.as_deref(), Some("main"));
}

/// ts: parseGitStatus handles NUL-delimited paths and rename pairs
#[test]
fn parse_git_status_handles_nul_delimited_paths_and_rename_pairs() {
    let raw = [
        "# branch.oid 1234567890abcdef",
        "# branch.head main",
        "# branch.upstream origin/main",
        "# branch.ab +2 -3",
        "1 .M N... 100644 100644 100644 a a tab\tname.txt",
        "2 R. N... 100644 100644 100644 a b R100 new\nname.txt",
        "old\nname.txt",
        "? untracked\nfile.txt",
        "! ignored\nfile.txt",
        "",
    ]
    .join("\0");
    assert_eq!(
        parse_git_status(&raw),
        ParsedStatus {
            branch: Some("main".into()),
            detached: false,
            unborn: false,
            uncommitted: 3,
            ignored: 1,
            ignored_paths: vec!["ignored\nfile.txt".into()],
            upstream: Some("origin/main".into()),
            ahead: 2,
            behind: 3,
        }
    );
}

/// ts: parseRemoteRefs resolves a non-origin default and omits symbolic HEAD refs
#[test]
fn parse_remote_refs_resolves_a_non_origin_default_and_omits_symbolic_head_refs() {
    let raw = [
        "refs/remotes/upstream/HEAD",
        "refs/remotes/upstream/main",
        "\nrefs/remotes/upstream/main",
        "",
        "\nrefs/remotes/upstream/topic",
        "",
        "\n",
    ]
    .join("\0");
    assert_eq!(
        parse_remote_refs(&raw),
        RemoteRefs {
            branches: vec!["upstream/main".into(), "upstream/topic".into()],
            default_branch: Some("main".into())
        }
    );
}

/// ts: review parsers preserve unusual paths, staged state, and rename statistics
#[test]
fn review_parsers_preserve_unusual_paths_staged_state_and_rename_statistics() {
    let status = [
        "# branch.head main",
        "1 MM N... 100644 100644 100644 a b tab\tname.txt",
        "2 R. N... 100644 100644 100644 a b R100 new\nname.txt",
        "old\nname.txt",
        "? untracked.txt",
        "",
    ]
    .join("\0");
    assert_eq!(
        parse_git_review_status(&status),
        [
            file("new\nname.txt", Some("old\nname.txt"), ReviewFileStatus::Renamed, true, false),
            file("tab\tname.txt", None, ReviewFileStatus::Modified, true, true),
            file("untracked.txt", None, ReviewFileStatus::Untracked, false, true),
        ]
    );
    let stats = parse_git_numstat("2\t1\tplain.txt\u{0}3\t0\t\u{0}old.txt\u{0}new.txt\u{0}");
    let summary: Vec<_> = stats.iter().map(|s| (s.path.as_str(), s.additions, s.deletions, s.binary)).collect();
    assert_eq!(summary, [("plain.txt", Some(2.0), Some(1.0), false), ("new.txt", Some(3.0), Some(0.0), false)]);
    assert_eq!(
        parse_git_name_status("M\u{0}plain.txt\u{0}R100\u{0}old name.txt\u{0}new name.txt\u{0}D\u{0}gone.txt\u{0}"),
        [
            file("gone.txt", None, ReviewFileStatus::Deleted, false, false),
            file("new name.txt", Some("old name.txt"), ReviewFileStatus::Renamed, false, false),
            file("plain.txt", None, ReviewFileStatus::Modified, false, false),
        ]
    );
}

/// ts: GitService aborts an admitted repository read when its renderer owner is invalidated
#[test]
fn git_service_aborts_an_admitted_repository_read_when_its_owner_is_invalidated() {
    let repo = create_repository();
    let root = repo.root().path();
    let marker = root.join("git-read-started");
    let wrapper = write_script(
        &root.join("git-read-abort"),
        &format!(
            "#!/bin/sh\nif [ \"$1\" = rev-parse ] && [ \"$2\" = --is-inside-work-tree ]; then\n  echo started > '{0}'\n  while [ -f '{0}' ]; do sleep 1; done\nfi\nexec git \"$@\"\n",
            marker.display()
        ),
    );
    let service = Arc::new(fixture_service(
        repo.root(),
        Some(&wrapper),
        Some(Overrides { read_timeout_ms: Some(5_000), ..Overrides::default() }),
    ));
    let token = CancelToken::new();
    let operation = {
        let (service, token, path) = (Arc::clone(&service), token.clone(), repo.path().to_path_buf());
        std::thread::spawn(move || service.info(&path, Some(&token)))
    };
    assert!(wait_for_file(&marker, Duration::from_secs(10)));
    token.cancel();
    assert_eq!(operation.join().unwrap().map_err(|e| e.code), Err(GitErrorCode::Aborted));
}

/// ts: GitService reports remotes, upstream divergence, default branch, and remote refs
#[test]
fn git_service_reports_remotes_upstream_divergence_default_branch_and_remote_refs() {
    let root = TempRoot::new();
    let home = root.home();
    let remote = root.dir("remote.git");
    let repository = root.dir("primary");
    let peer = root.path().join("peer");
    let remote_text = remote.to_string_lossy().into_owned();
    fixture_git(&remote, &home, &["init", "-q", "--bare", "--initial-branch=main"]);
    fixture_git(&repository, &home, &["init", "-q", "--initial-branch=main"]);
    std::fs::write(repository.join("base.txt"), "base\n").unwrap();
    fixture_git(&repository, &home, &["add", "base.txt"]);
    fixture_git(&repository, &home, &["commit", "-q", "--no-gpg-sign", "-m", "Base"]);
    fixture_git(&repository, &home, &["remote", "add", "origin", &remote_text]);
    fixture_git(&repository, &home, &["push", "-q", "-u", "origin", "main"]);
    fixture_git(&repository, &home, &["remote", "set-head", "origin", "--auto"]);
    std::fs::write(repository.join("local.txt"), "local\n").unwrap();
    fixture_git(&repository, &home, &["add", "local.txt"]);
    fixture_git(&repository, &home, &["commit", "-q", "--no-gpg-sign", "-m", "Local"]);
    fixture_git(root.path(), &home, &["clone", "-q", &remote_text, &peer.to_string_lossy()]);
    std::fs::write(peer.join("remote.txt"), "remote\n").unwrap();
    fixture_git(&peer, &home, &["add", "remote.txt"]);
    fixture_git(&peer, &home, &["commit", "-q", "--no-gpg-sign", "-m", "Remote"]);
    fixture_git(&peer, &home, &["push", "-q", "origin", "main"]);
    fixture_git(&repository, &home, &["fetch", "-q", "origin"]);

    let service = fixture_service(&root, None, None);
    let info = service.info(&repository, None).unwrap();
    assert_eq!(info.upstream.as_deref(), Some("origin/main"));
    assert_eq!((info.ahead, info.behind), (1, 1));
    assert_eq!(info.default_branch.as_deref(), Some("main"));
    assert!(info.has_remote);
    assert_eq!(info.remote_state(), Some("local-ref"));

    let branches = service.branches(&repository, None).unwrap();
    assert_eq!(branches.branches, ["main"]);
    assert_eq!(branches.remote_branches, ["origin/main"]);
}

fn process_alive(pid: &str) -> bool {
    std::process::Command::new("/bin/sh")
        .args(["-c", "kill -0 \"$1\" 2>/dev/null", "sh", pid])
        .status()
        .is_ok_and(|s| s.success())
}

/// ts: GitService bounds subprocess time and output
#[test]
fn git_service_bounds_subprocess_time_and_output() {
    let root = TempRoot::new();
    let child_pid_file = root.path().join("child.pid");
    let slow_git = write_script(
        &root.path().join("slow-git"),
        &format!("#!/bin/sh\nsleep 30 &\necho $! > '{}'\nwait\n", child_pid_file.display()),
    );
    let slow =
        fixture_service(&root, Some(&slow_git), Some(Overrides { read_timeout_ms: Some(250), ..Overrides::default() }));
    assert_eq!(slow.info(root.path(), None).map_err(|e| e.code), Err(GitErrorCode::Timeout));
    if let Ok(pid) = std::fs::read_to_string(&child_pid_file) {
        let pid = pid.trim().to_owned();
        let mut alive = true;
        for _ in 0..10 {
            pause(Duration::from_millis(25));
            alive = process_alive(&pid);
            if !alive {
                break;
            }
        }
        assert!(!alive, "timeout should terminate descendants in Git's process group");
    }

    let repo = create_repository();
    for index in 0..20 {
        repo.git(&["branch", &format!("long-branch-name-{index:02}")]);
    }
    let bounded =
        fixture_service(repo.root(), None, Some(Overrides { max_buffer_bytes: Some(160), ..Overrides::default() }));
    assert_eq!(bounded.branches(repo.path(), None).map_err(|e| e.code), Err(GitErrorCode::OutputLimit));
}

/// ts: GitService strips inherited repository-routing environment variables
#[test]
fn git_service_strips_inherited_repository_routing_environment_variables() {
    let repository = create_repository();
    let other = create_repository();
    other.git(&["checkout", "-q", "-b", "other-branch"]);
    let extra_env = vec![
        ("GIT_DIR".to_owned(), other.path().join(".git").to_string_lossy().into_owned()),
        ("GIT_WORK_TREE".to_owned(), other.path().to_string_lossy().into_owned()),
    ];
    let service = fixture_service(repository.root(), None, Some(Overrides { extra_env, ..Overrides::default() }));
    let info = service.info(repository.path(), None).unwrap();
    assert!(info.is_repo);
    assert_eq!(info.branch.as_deref(), Some("main"));
}

/// ts: GitService redacts credentials from command failures
#[test]
fn git_service_redacts_credentials_from_command_failures() {
    let root = TempRoot::new();
    let failing_git = write_script(
        &root.path().join("failing-git"),
        "#!/bin/sh\necho \"fatal: unable to access 'https://secret-token@example.test/repo?access_token=also-secret'\" >&2\nexit 1\n",
    );
    let service = fixture_service(&root, Some(&failing_git), None);
    let error = service.info(root.path(), None).unwrap_err();
    assert_eq!(error.code, GitErrorCode::CommandFailed);
    assert!(!error.message.contains("secret-token"));
    assert!(!error.message.contains("also-secret"));
    assert!(error.message.contains("***"));
}

/// ts: GitService fails soft for non-repositories
#[test]
fn git_service_fails_soft_for_non_repositories() {
    let directory = TempRoot::new();
    let service = fixture_service(&directory, None, None);
    let info = service.info(directory.path(), None).unwrap();
    assert_eq!(info.to_value(), aiden_json::json!({ "isRepo": false }));
    assert!(!Path::new(&directory.path().join(".git")).exists());
}
