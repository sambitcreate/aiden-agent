//! The Git state of many managed worktrees at once, as main v0.74 (#1101) reads it for Storage.

use std::path::PathBuf;

use aiden_git::{CancelToken, WorktreeState, WorktreeStateTarget};
use aiden_testkit::git::Repo;

use crate::git_mutations::{initial_repository, service_for};
use crate::support::{Overrides, fixture_git, fixture_service, write_script};

struct Worktrees {
    repo: Repo,
    log: PathBuf,
    git: String,
}

impl Worktrees {
    /// A repository whose `main` a remote holds, and a Git that logs each call it is given.
    fn new() -> Self {
        let repo = initial_repository();
        repo.git(&["update-ref", "refs/remotes/origin/main", "HEAD"]);
        repo.git(&["remote", "add", "origin", "https://example.com/repo.git"]);
        let log = repo.root().path().join("git-calls.log");
        let script = format!("#!/bin/sh\necho \"$*\" >> '{}'\nexec git \"$@\"\n", log.display());
        let git = write_script(&repo.root().path().join("logged-git"), &script);
        Self { repo, log, git }
    }

    fn add(&self, branch: &str, dirty: bool, commits: usize) -> WorktreeStateTarget {
        let path = self.repo.root().path().join(format!("wt-{branch}"));
        self.repo.git(&["worktree", "add", "-b", branch, &path.to_string_lossy(), "origin/main"]);
        self.repo.git(&["branch", "--unset-upstream", branch]);
        let home = self.repo.root().home();
        for index in 0..commits {
            fixture_git(&path, &home, &["commit", "--allow-empty", "-m", &format!("{branch} {index}")]);
        }
        if dirty {
            std::fs::write(path.join("UNTRACKED.txt"), "hello\n").unwrap();
        }
        WorktreeStateTarget {
            repository_path: self.repo.path().to_owned(),
            worktree_path: path,
            branch: branch.to_owned(),
        }
    }

    fn calls(&self) -> Vec<String> {
        std::fs::read_to_string(&self.log).unwrap_or_default().lines().map(str::to_owned).collect()
    }
}

fn state(uncommitted: u64, unpushed: u64) -> Option<WorktreeState> {
    Some(WorktreeState { uncommitted, unpushed })
}

/// rust-only: main v0.74's "managedWorktreeStates batches worktrees per repository, matches single-worktree counts, and fails closed on missing branches"
#[test]
fn managed_worktree_states_batches_worktrees_per_repository_and_fails_closed_on_missing_branches() {
    let fixture = Worktrees::new();
    let mut targets = vec![
        fixture.add("feat-clean", false, 0),
        fixture.add("feat-dirty", true, 0),
        fixture.add("feat-up", false, 1),
        fixture.add("feat-noup", false, 2),
    ];
    fixture.repo.git(&["branch", "--set-upstream-to=origin/main", "feat-up"]);
    // A remote-tracking branch that is not `feat-stale`'s upstream holds its commit.
    targets.push(fixture.add("feat-stale", false, 1));
    fixture.repo.git(&["branch", "--set-upstream-to=origin/main", "feat-stale"]);
    fixture.repo.git(&["update-ref", "refs/remotes/origin/elsewhere", "feat-stale"]);
    targets.push(WorktreeStateTarget { branch: "no-such-branch".to_owned(), ..targets[0].clone() });

    let service = fixture_service(fixture.repo.root(), Some(&fixture.git), None);
    let states = service.managed_worktree_states(&targets, &CancelToken::new());
    assert_eq!(states, [state(0, 0), state(1, 0), state(0, 1), state(0, 2), state(0, 1), None]);

    // The same counts as asking about one worktree at a time.
    let plain = service_for(&fixture.repo);
    for (target, state) in targets.iter().zip(&states).take(5) {
        let unpushed = plain.managed_worktree_unpushed_commits(&target.repository_path, &target.branch, None).unwrap();
        assert_eq!(unpushed, state.unwrap().unpushed, "{}", target.branch);
    }

    let calls = fixture.calls();
    assert_eq!(calls.iter().filter(|call| call.contains("rev-parse ")).count(), 1, "{calls:?}");
    assert_eq!(calls.iter().filter(|call| call.contains("for-each-ref ")).count(), 1, "{calls:?}");

    let cancelled = CancelToken::new();
    cancelled.cancel();
    assert!(service.managed_worktree_states(&targets, &cancelled).iter().all(Option::is_none));
    assert_eq!(fixture.calls().len(), calls.len(), "a cancelled read starts no Git");
}

/// rust-only: main v0.74's "managedWorktreeStates isolates an interior worktree probe failure without dropping neighbours"
#[test]
fn managed_worktree_states_isolates_an_interior_worktree_probe_failure() {
    let fixture = Worktrees::new();
    let first = fixture.add("feat-first", false, 0);
    let missing = WorktreeStateTarget { worktree_path: fixture.repo.root().path().join("wt-missing"), ..first.clone() };
    let targets = [first, missing, fixture.add("feat-third", true, 0)];
    let states = service_for(&fixture.repo).managed_worktree_states(&targets, &CancelToken::new());
    assert_eq!(states, [state(0, 0), None, state(1, 0)]);
}

/// rust-only: main v0.74's "managedWorktreeStates falls back to per-worktree probes when a repository ref listing overflows"
#[test]
fn managed_worktree_states_falls_back_to_per_worktree_probes_when_a_ref_listing_overflows() {
    let fixture = Worktrees::new();
    let targets = [fixture.add("feat-clean", false, 0), fixture.add("feat-dirty", true, 0)];
    for index in 0..12 {
        fixture.repo.git(&["branch", &format!("extra-{index:02}")]);
    }
    let overrides = Overrides { max_buffer_bytes: Some(800), ..Overrides::default() };
    let service = fixture_service(fixture.repo.root(), Some(&fixture.git), Some(overrides));
    assert_eq!(service.managed_worktree_states(&targets, &CancelToken::new()), [state(0, 0), state(1, 0)]);
    let calls = fixture.calls();
    assert!(calls.iter().any(|call| call.contains("for-each-ref --format=%(refname) refs/remotes")), "{calls:?}");
}
