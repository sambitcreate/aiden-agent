//! port-of: main/services/git-repo-watcher.test.ts
//!
//! The synthetic cases drive [`GitRepoWatcher`] through a fake [`WatchSource`] and a mocked timer
//! clock (TS: injected `watch` and `t.mock.timers`). The native cases use the real
//! [`PollingWatchSource`] against real Git repositories: the harness pumps its events into the
//! watcher every 15 ms, the way the TS harness waits on libuv's `fs.watch` stream.

#![allow(
    clippy::disallowed_methods,
    reason = "the native cases wait on the real filesystem and Git with wall-clock deadlines, as the TS harness does"
)]

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;
use std::time::{Duration, Instant};

use aiden_worktrees::repo_watcher::{
    GitRepoWatcher, GitWatchTargets, PollingWatchSource, WatchHandle, WatchSource, resolve_git_watch_targets,
};

type Events = Rc<RefCell<Vec<(String, u64)>>>;

fn git(cwd: &Path, args: &[&str]) {
    let output = Command::new("git")
        .args(args)
        .current_dir(cwd)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .expect("git runs");
    assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
}

struct Repo {
    _dir: tempfile::TempDir,
    root: PathBuf,
    repo: PathBuf,
}

fn make_repo() -> Repo {
    let dir = tempfile::Builder::new().prefix("aiden-git-watch-").tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let repo = root.join("repo");
    std::fs::create_dir_all(repo.join("src")).unwrap();
    git(&repo, &["init", "--initial-branch=main"]);
    git(&repo, &["config", "user.name", "Synthetic"]);
    git(&repo, &["config", "user.email", "s@example.test"]);
    std::fs::write(repo.join("src").join("a.txt"), "a\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-m", "init"]);
    Repo { _dir: dir, root, repo }
}

#[derive(Clone)]
struct SyntheticHandle {
    recursive: bool,
    closed: Rc<Cell<bool>>,
}

struct SyntheticClose(Rc<Cell<bool>>);

impl WatchHandle for SyntheticClose {
    fn close(&mut self) {
        self.0.set(true);
    }
}

#[derive(Clone, Default)]
struct SyntheticSource {
    handles: Rc<RefCell<BTreeMap<PathBuf, SyntheticHandle>>>,
    fail_recursive: bool,
}

impl WatchSource for SyntheticSource {
    type Handle = SyntheticClose;

    fn watch(&mut self, target: &Path, recursive: bool) -> Option<Self::Handle> {
        if self.fail_recursive && recursive {
            // "recursive watch unsupported"
            return None;
        }
        let closed = Rc::new(Cell::new(false));
        self.handles
            .borrow_mut()
            .insert(target.to_path_buf(), SyntheticHandle { recursive, closed: Rc::clone(&closed) });
        Some(SyntheticClose(closed))
    }
}

struct Synthetic {
    watcher: GitRepoWatcher,
    events: Events,
    source: SyntheticSource,
    timers: Rc<Cell<i64>>,
}

impl Synthetic {
    fn new(targets: GitWatchTargets, debounce_ms: Option<i64>, fail_recursive: bool) -> Self {
        let events: Events = Rc::default();
        let sink = Rc::clone(&events);
        let timers = Rc::new(Cell::new(0_i64));
        let clock = Rc::clone(&timers);
        let mut watcher = GitRepoWatcher::new(Box::new(move |workspace, generation| {
            sink.borrow_mut().push((workspace.to_owned(), generation));
        }))
        .with_timer_clock(move || clock.get())
        .with_resolve_targets(move |_| Some(targets.clone()));
        if let Some(debounce_ms) = debounce_ms {
            watcher = watcher.with_debounce_ms(debounce_ms);
        }
        Self { watcher, events, source: SyntheticSource { fail_recursive, ..Default::default() }, timers }
    }

    fn observe(&mut self, workspace_id: &str, folder: &str) {
        let mut source = self.source.clone();
        self.watcher.observe_with(workspace_id, Path::new(folder), &mut source);
    }

    fn handle(&self, target: &Path) -> Option<SyntheticHandle> {
        self.source.handles.borrow().get(target).cloned()
    }

    fn emit(&mut self, target: &Path, filename: Option<&str>) {
        let handle = self.handle(target);
        assert!(handle.is_some_and(|handle| !handle.closed.get()), "expected an open watcher for {target:?}");
        self.watcher.deliver_path_event(target, filename);
    }

    /// `t.mock.timers.tick(ms)`.
    fn tick(&mut self, ms: i64) {
        self.timers.set(self.timers.get() + ms);
        self.watcher.tick();
    }

    fn events(&self) -> Vec<(String, u64)> {
        self.events.borrow().clone()
    }
}

fn event(workspace: &str, generation: u64) -> (String, u64) {
    (workspace.to_owned(), generation)
}

struct Native {
    watcher: GitRepoWatcher,
    source: PollingWatchSource,
    events: Events,
}

impl Native {
    fn new(debounce_ms: i64, idle: Option<(i64, Rc<Cell<i64>>)>) -> Self {
        let events: Events = Rc::default();
        let sink = Rc::clone(&events);
        let mut watcher = GitRepoWatcher::new(Box::new(move |workspace, generation| {
            sink.borrow_mut().push((workspace.to_owned(), generation));
        }))
        .with_debounce_ms(debounce_ms);
        if let Some((idle_ms, clock)) = idle {
            watcher = watcher.with_idle_ms(idle_ms).with_now(move || clock.get());
        }
        Self { watcher, source: PollingWatchSource::new(), events }
    }

    fn observe(&mut self, workspace_id: &str, folder: &Path) {
        let mut source = self.source.clone();
        self.watcher.observe_with(workspace_id, folder, &mut source);
    }

    fn pump(&mut self) {
        let polled = self.source.poll();
        self.watcher.deliver_polled(polled);
        self.watcher.tick();
    }

    fn settle(&mut self, ms: u64) {
        let deadline = Instant::now() + Duration::from_millis(ms);
        while Instant::now() < deadline {
            self.pump();
            std::thread::sleep(Duration::from_millis(15));
        }
    }

    /// Creates a uniquely named sentinel branch until its debounced notification lands: proves the
    /// watch is live and drains prior setup events before the caller records a baseline.
    fn wait_until_live(&mut self, workspace_id: &str, git_repo: &Path, sequence: &mut u32) -> u64 {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            *sequence += 1;
            let floor = self.events.borrow().len();
            git(git_repo, &["branch", &format!("__watch_ready_{sequence}")]);
            let probe = (Instant::now() + Duration::from_millis(150)).min(deadline);
            while Instant::now() < probe {
                self.pump();
                if self.events.borrow()[floor..].iter().any(|(workspace, _)| workspace == workspace_id) {
                    return self.watcher.generation(workspace_id);
                }
                std::thread::sleep(Duration::from_millis(15));
            }
        }
        panic!("timed out waiting for native Git watcher readiness on {workspace_id}");
    }

    fn wait_for_generation(&mut self, workspace_id: &str, min_generation: u64) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            self.pump();
            if self
                .events
                .borrow()
                .iter()
                .any(|(workspace, generation)| workspace == workspace_id && *generation >= min_generation)
            {
                return;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        panic!("expected {workspace_id} generation >= {min_generation}, saw {}", self.watcher.generation(workspace_id));
    }

    fn last_generation(&self, workspace_id: &str) -> Option<u64> {
        self.events
            .borrow()
            .iter()
            .rev()
            .find(|(workspace, _)| workspace == workspace_id)
            .map(|(_, generation)| *generation)
    }
}

/// ts: resolves the administrative and shared Git directories for checkouts, subfolders and linked worktrees
#[test]
fn resolves_the_administrative_and_shared_git_directories_for_checkouts_subfolders_and_linked_worktrees() {
    let Repo { root, repo, _dir } = make_repo();
    let git_dir = repo.join(".git");
    assert_eq!(
        resolve_git_watch_targets(&repo),
        Some(GitWatchTargets { git_dir: git_dir.clone(), common_dir: git_dir.clone() })
    );
    assert_eq!(
        resolve_git_watch_targets(&repo.join("src")),
        Some(GitWatchTargets { git_dir: git_dir.clone(), common_dir: git_dir.clone() })
    );

    let linked = root.join("linked");
    git(&repo, &["worktree", "add", "-b", "feature", linked.to_str().unwrap()]);
    assert_eq!(
        resolve_git_watch_targets(&linked),
        Some(GitWatchTargets { git_dir: git_dir.join("worktrees").join("linked"), common_dir: git_dir.clone() })
    );

    let plain = root.join("plain");
    std::fs::create_dir(&plain).unwrap();
    // The temp dir is not inside a repository, so discovery must stop at the filesystem root.
    assert_eq!(resolve_git_watch_targets(&plain), None);
}

/// ts: coalesces metadata bursts across the quiet period, ignores unrelated Git files, and advances generations monotonically
#[test]
fn coalesces_metadata_bursts_across_the_quiet_period_ignores_unrelated_git_files_and_advances_generations_monotonically()
 {
    let git_dir = Path::new("/synthetic/repo").join(".git");
    let refs_dir = git_dir.join("refs");
    let mut h = Synthetic::new(GitWatchTargets { git_dir: git_dir.clone(), common_dir: git_dir.clone() }, None, false);

    h.observe("ws-1", "/synthetic/repo");
    assert_eq!(h.handle(&git_dir).map(|handle| handle.recursive), Some(false));
    assert_eq!(h.handle(&refs_dir).map(|handle| handle.recursive), Some(true));

    for ignored in ["COMMIT_EDITMSG", "index.lock", "HEAD.lock", "config", "logs", "objects"] {
        h.emit(&git_dir, Some(ignored));
    }
    h.tick(500);
    assert_eq!(h.events(), vec![]);
    assert_eq!(h.watcher.generation("ws-1"), 0);

    // Commit metadata changes arrive as a burst across .git admin files and refs;
    // each relevant event restarts the 250 ms quiet period, while ignored lockfiles do not.
    h.emit(&git_dir, Some("index"));
    h.tick(249);
    h.emit(&git_dir, Some("HEAD"));
    h.tick(249);
    h.emit(&refs_dir, Some("heads/main"));
    h.tick(249);
    h.emit(&git_dir, Some("ORIG_HEAD"));
    h.tick(249);
    h.emit(&git_dir, Some("index.lock"));
    assert_eq!(h.events(), vec![], "no notification fires before the quiet period completes");

    h.tick(1);
    assert_eq!(h.events(), vec![event("ws-1", 1)]);
    assert_eq!(h.watcher.generation("ws-1"), 1);
    h.tick(2_500);
    assert_eq!(h.events().len(), 1);

    h.emit(&git_dir, Some("HEAD"));
    h.emit(&refs_dir, Some("heads/topic"));
    h.tick(249);
    assert_eq!(h.events().len(), 1);
    h.tick(1);
    assert_eq!(h.events(), vec![event("ws-1", 1), event("ws-1", 2)]);
    assert_eq!(h.watcher.generation("ws-1"), 2);

    // Platforms or overflowed event queues that omit the filename still invalidate conservatively.
    h.emit(&git_dir, None);
    h.tick(250);
    assert_eq!(h.events(), vec![event("ws-1", 1), event("ws-1", 2), event("ws-1", 3)]);
    assert_eq!(h.watcher.generation("ws-1"), 3);

    // Closing and re-observing a workspace never rewinds its generation counter.
    h.watcher.close("ws-1");
    h.observe("ws-1", "/synthetic/repo");
    h.emit(&git_dir, Some("HEAD"));
    h.tick(250);
    assert_eq!(h.watcher.generation("ws-1"), 4);
}

/// ts: linked worktrees filter common-dir admin noise and fall back to refs/heads when recursive watch is unavailable
#[test]
fn linked_worktrees_filter_common_dir_admin_noise_and_fall_back_to_refs_heads_when_recursive_watch_is_unavailable() {
    let common_dir = Path::new("/synthetic/repo").join(".git");
    let linked_git_dir = common_dir.join("worktrees").join("linked");
    let heads_dir = common_dir.join("refs").join("heads");
    let mut h =
        Synthetic::new(GitWatchTargets { git_dir: linked_git_dir, common_dir: common_dir.clone() }, Some(50), true);

    h.observe("linked", "/synthetic/linked");
    assert!(h.handle(&heads_dir).is_some(), "falls back to watching refs/heads directly");

    // Another checkout's index or HEAD inside commonDir does not belong to the linked worktree.
    h.emit(&common_dir, Some("index"));
    h.emit(&common_dir, Some("HEAD"));
    h.tick(100);
    assert_eq!(h.events(), vec![]);

    h.emit(&common_dir, Some("packed-refs"));
    h.tick(50);
    assert_eq!(h.events(), vec![event("linked", 1)]);

    h.emit(&heads_dir, Some("main"));
    h.tick(50);
    assert_eq!(h.events(), vec![event("linked", 1), event("linked", 2)]);
}

/// ts: a commit advances the repository generation once the native watch is live
#[test]
fn a_commit_advances_the_repository_generation_once_the_native_watch_is_live() {
    let Repo { repo, _dir, .. } = make_repo();
    let mut h = Native::new(20, None);
    let mut sequence = 0;
    h.observe("ws-1", &repo);
    let baseline = h.wait_until_live("ws-1", &repo, &mut sequence);

    std::fs::write(repo.join("src").join("a.txt"), "a\nb\n").unwrap();
    git(&repo, &["commit", "-am", "second"]);
    h.wait_for_generation("ws-1", baseline + 1);
    assert!(h.watcher.generation("ws-1") > baseline);
    assert_eq!(Some(h.watcher.generation("ws-1")), h.last_generation("ws-1"));
}

/// ts: unstaged working-tree edits do not notify because only Git metadata is watched
#[test]
fn unstaged_working_tree_edits_do_not_notify_because_only_git_metadata_is_watched() {
    let Repo { repo, _dir, .. } = make_repo();
    let mut h = Native::new(20, None);
    let mut sequence = 0;
    h.observe("ws-1", &repo);
    h.wait_until_live("ws-1", &repo, &mut sequence);

    let before = h.events.borrow().len();
    std::fs::write(repo.join("src").join("a.txt"), "edited\n").unwrap();
    std::fs::write(repo.join("src").join("new.txt"), "new\n").unwrap();
    h.settle(400);
    assert_eq!(h.events.borrow()[before..].to_vec(), vec![]);
}

/// ts: a linked worktree is told when another checkout moves a shared branch
#[test]
fn a_linked_worktree_is_told_when_another_checkout_moves_a_shared_branch() {
    let Repo { root, repo, _dir } = make_repo();
    let linked = root.join("linked");
    git(&repo, &["worktree", "add", "-b", "feature", linked.to_str().unwrap()]);
    let mut h = Native::new(20, None);
    let mut sequence = 0;
    h.observe("linked", &linked);
    let baseline = h.wait_until_live("linked", &repo, &mut sequence);

    // The main checkout commits on main: refs live in the common dir, not the linked gitdir.
    git(&repo, &["commit", "--allow-empty", "-m", "elsewhere"]);
    h.wait_for_generation("linked", baseline + 1);
    assert!(h.watcher.generation("linked") > baseline);
}

/// ts: idle workspaces stop being watched until they are read again
#[test]
fn idle_workspaces_stop_being_watched_until_they_are_read_again() {
    let Repo { repo, _dir, .. } = make_repo();
    let clock = Rc::new(Cell::new(0_i64));
    let mut h = Native::new(20, Some((1_000, Rc::clone(&clock))));
    let mut sequence = 0;
    h.observe("ws-1", &repo);
    h.wait_until_live("ws-1", &repo, &mut sequence);

    clock.set(500);
    h.watcher.evict_idle();
    assert_eq!(h.watcher.watched_workspace_count(), 1);
    clock.set(1_000);
    h.watcher.evict_idle();
    assert_eq!(h.watcher.watched_workspace_count(), 0);

    let before_idle_commit = h.events.borrow().len();
    git(&repo, &["commit", "--allow-empty", "-m", "while idle"]);
    h.settle(400);
    assert_eq!(h.events.borrow()[before_idle_commit..].to_vec(), vec![]);

    h.observe("ws-1", &repo);
    let baseline = h.wait_until_live("ws-1", &repo, &mut sequence);

    git(&repo, &["commit", "--allow-empty", "-m", "after reading again"]);
    h.wait_for_generation("ws-1", baseline + 1);
    assert!(h.watcher.generation("ws-1") > baseline);
}

/// ts: non-repository folders are tolerated and never notify
#[test]
fn non_repository_folders_are_tolerated_and_never_notify() {
    let dir = tempfile::Builder::new().prefix("aiden-git-watch-plain-").tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let mut h = Native::new(20, None);
    h.observe("plain", &root);
    std::fs::write(root.join("file.txt"), "x").unwrap();
    h.settle(200);
    assert_eq!(h.events.borrow().clone(), vec![]);
}
