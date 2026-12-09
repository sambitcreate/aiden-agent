//! port-of: main/services/aiden-remote-workspace-git-cache.test.ts
//!
//! The TS suite answers reads through promises and lets them settle with `setImmediate`. Here a
//! read answers through its `GitReadCompletion`, which settles it at once, so `settle()` has
//! nothing left to wait for.

use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};

use aiden_git::CancelToken;
use aiden_worktrees::{
    GitReadCompletion, RemoteWorkspaceGitCache, RemoteWorkspaceGitCacheOptions, RemoteWorkspaceGitInfo,
    RemoteWorkspaceGitRead, RemoteWorkspaceGitSummary, project_remote_workspace_git,
};
use pretty_assertions::assert_eq;

struct Timer {
    at: i64,
    run: Option<Box<dyn FnOnce() + Send>>,
    cancelled: Arc<AtomicBool>,
}

/// A clock and timer queue the test moves by hand, so nothing really sleeps.
#[derive(Clone, Default)]
struct ManualTime {
    now: Arc<AtomicI64>,
    timers: Arc<Mutex<Vec<Timer>>>,
}

impl ManualTime {
    fn advance(&self, ms: i64) {
        let now = self.now.fetch_add(ms, Ordering::SeqCst) + ms;
        let due: Vec<Box<dyn FnOnce() + Send>> = {
            let mut timers = self.timers.lock().unwrap();
            timers
                .iter_mut()
                .filter(|timer| !timer.cancelled.load(Ordering::SeqCst) && timer.at <= now)
                .filter_map(|timer| {
                    timer.cancelled.store(true, Ordering::SeqCst);
                    timer.run.take()
                })
                .collect()
        };
        for run in due {
            run();
        }
    }
}

struct PendingRead {
    folder: String,
    signal: CancelToken,
    completion: GitReadCompletion,
}

impl PendingRead {
    fn resolve(self, read: RemoteWorkspaceGitRead) {
        self.completion.finish(Ok(read));
    }

    fn reject(self, error: &str) {
        self.completion.finish(Err(error.to_owned()));
    }
}

/// A reader whose answers the test gives one at a time.
#[derive(Clone, Default)]
struct ManualReader {
    reads: Arc<Mutex<Vec<PendingRead>>>,
}

impl ManualReader {
    fn folders(&self) -> Vec<String> {
        self.reads.lock().unwrap().iter().map(|read| read.folder.clone()).collect()
    }

    fn len(&self) -> usize {
        self.reads.lock().unwrap().len()
    }

    fn pending(&self, folder: &str) -> PendingRead {
        let mut reads = self.reads.lock().unwrap();
        let index =
            reads.iter().position(|read| read.folder == folder).unwrap_or_else(|| panic!("no read of {folder}"));
        reads.remove(index)
    }

    fn first(&self) -> PendingRead {
        self.reads.lock().unwrap().remove(0)
    }
}

fn settle() {}

fn repo(root: &str, branch: &str, uncommitted: u64) -> RemoteWorkspaceGitRead {
    RemoteWorkspaceGitRead {
        root: root.to_owned(),
        info: RemoteWorkspaceGitInfo {
            is_repo: true,
            branch: Some(branch.to_owned()),
            detached: false,
            uncommitted: Some(uncommitted),
        },
    }
}

fn summary(branch: &str, uncommitted: u64) -> Option<RemoteWorkspaceGitSummary> {
    Some(RemoteWorkspaceGitSummary { is_repo: true, branch: Some(branch.to_owned()), uncommitted: Some(uncommitted) })
}

fn cache_with(concurrency: usize, max_abandoned: Option<usize>) -> (ManualTime, ManualReader, RemoteWorkspaceGitCache) {
    let time = ManualTime::default();
    let reader = ManualReader::default();
    let reads = reader.clone();
    let clock = time.clone();
    let timers = time.clone();
    let mut options = RemoteWorkspaceGitCacheOptions::new(Arc::new(move |folder, signal, completion| {
        reads.reads.lock().unwrap().push(PendingRead { folder: folder.to_owned(), signal, completion });
    }));
    options.now = Some(Arc::new(move || clock.now.load(Ordering::SeqCst)));
    options.schedule = Some(Arc::new(move |ms, run| {
        let cancelled = Arc::new(AtomicBool::new(false));
        timers.timers.lock().unwrap().push(Timer {
            at: timers.now.load(Ordering::SeqCst) + ms,
            run: Some(run),
            cancelled: Arc::clone(&cancelled),
        });
        Box::new(move || cancelled.store(true, Ordering::SeqCst))
    }));
    options.fresh_ms = Some(30_000);
    options.read_timeout_ms = Some(15_000);
    options.concurrency = Some(concurrency);
    options.backoff_max_ms = Some(10 * 60_000);
    options.max_abandoned = max_abandoned;
    (time, reader, RemoteWorkspaceGitCache::new(options))
}

fn cache() -> (ManualTime, ManualReader, RemoteWorkspaceGitCache) {
    cache_with(3, None)
}

/// ts: a peek answers at once, and the summary appears once the background read finishes
#[test]
fn a_peek_answers_at_once() {
    let (_time, reader, git) = cache();

    assert_eq!(git.peek("/code/app"), None, "nothing is known before the first read");
    assert_eq!(reader.len(), 1);

    reader.pending("/code/app").resolve(repo("/code/app", "feature/mobile", 2));
    settle();
    assert_eq!(git.peek("/code/app"), summary("feature/mobile", 2));
    assert_eq!(reader.len(), 0, "a fresh summary starts no read");
}

/// ts: a stale summary is served while one refresh replaces it
#[test]
fn a_stale_summary_is_served_while_one_refresh_replaces_it() {
    let (time, reader, git) = cache();
    git.peek("/code/app");
    reader.pending("/code/app").resolve(repo("/code/app", "main", 0));
    settle();

    time.advance(30_000);
    assert_eq!(git.peek("/code/app"), summary("main", 0));
    assert_eq!(git.peek("/code/app"), summary("main", 0));
    assert_eq!(reader.len(), 1, "repeated peeks share one refresh");

    reader.pending("/code/app").resolve(repo("/code/app", "main", 4));
    settle();
    assert_eq!(git.peek("/code/app"), summary("main", 4));
}

/// ts: folders in one repository share its entry and its refresh
#[test]
fn folders_in_one_repository_share_its_entry_and_its_refresh() {
    let (time, reader, git) = cache();
    git.peek("/code/app");
    git.peek("/code/app/packages/web");
    reader.pending("/code/app").resolve(repo("/code/app", "main", 1));
    reader.pending("/code/app/packages/web").resolve(repo("/code/app", "main", 1));
    settle();

    time.advance(30_000);
    git.peek("/code/app");
    git.peek("/code/app/packages/web");
    assert_eq!(reader.len(), 1, "one refresh for the repository");

    reader.first().resolve(repo("/code/app", "release", 5));
    reader.reads.lock().unwrap().clear();
    settle();
    assert_eq!(git.peek("/code/app/packages/web"), summary("release", 5));
    assert_eq!(git.peek("/code/app"), summary("release", 5));
}

/// ts: background reads respect the concurrency limit and never repeat a folder already waiting
#[test]
fn background_reads_respect_the_concurrency_limit() {
    let (_time, reader, git) = cache_with(2, None);
    for folder in ["/a", "/b", "/c", "/d"] {
        git.peek(folder);
    }
    for folder in ["/a", "/b", "/c", "/d"] {
        git.peek(folder);
    }
    assert_eq!(reader.folders(), ["/a", "/b"]);

    reader.pending("/a").resolve(repo("/a", "main", 0));
    settle();
    assert_eq!(reader.folders(), ["/b", "/c"]);

    reader.pending("/b").reject("unreadable");
    reader.pending("/c").resolve(repo("/c", "main", 0));
    settle();
    assert_eq!(reader.folders(), ["/d"]);
}

/// ts: a failed read leaves the folder without a summary and backs it off, longer each time
#[test]
fn a_failed_read_leaves_the_folder_without_a_summary_and_backs_it_off() {
    let (time, reader, git) = cache();
    git.peek("/code/app");
    reader.pending("/code/app").resolve(repo("/code/app", "main", 0));
    settle();

    time.advance(30_000);
    git.peek("/code/app");
    reader.pending("/code/app").reject("fatal: not readable");
    settle();
    assert_eq!(git.peek("/code/app"), None, "a failure drops the old summary rather than reporting it");
    assert_eq!(reader.len(), 0);

    time.advance(59_999);
    git.peek("/code/app");
    assert_eq!(reader.len(), 0, "still backing off");
    time.advance(1);
    git.peek("/code/app");
    reader.pending("/code/app").reject("fatal: not readable");
    settle();

    time.advance(60_000);
    git.peek("/code/app");
    assert_eq!(reader.len(), 0, "the second failure waits longer");
    time.advance(60_000);
    git.peek("/code/app");
    assert_eq!(reader.len(), 1);
}

/// ts: a read that outlasts its deadline is abandoned, gives up its slot, and its folder is not read twice
#[test]
fn a_read_that_outlasts_its_deadline_is_abandoned() {
    let (time, reader, git) = cache_with(1, None);
    git.peek("/slow");
    git.peek("/fast");
    let slow = reader.pending("/slow");
    assert_eq!(reader.len(), 0, "the second folder waits for the slot");

    time.advance(15_000);
    assert!(slow.signal.is_cancelled(), "the abandoned read is cancelled");
    assert_eq!(git.peek("/slow"), None);
    assert_eq!(reader.folders(), ["/fast"], "the waiting folder gets the slot");

    time.advance(60_000);
    git.peek("/slow");
    assert_eq!(reader.folders(), ["/fast"], "the folder is not read again while its old read lives");

    slow.resolve(repo("/slow", "late", 9));
    settle();
    assert_eq!(git.peek("/slow"), None, "an answer after the deadline is ignored");
    assert_eq!(reader.folders(), ["/fast", "/slow"], "once the old read ends, the folder is read again");
}

/// ts: a stuck folder inside a repository is not read twice once its back-off ends
#[test]
fn a_stuck_folder_inside_a_repository_is_not_read_twice() {
    let (time, reader, git) = cache();
    git.peek("/code/repo/sub");
    reader.pending("/code/repo/sub").resolve(repo("/code/repo", "main", 0));
    settle();

    time.advance(30_000);
    git.peek("/code/repo/sub");
    let stuck = reader.pending("/code/repo/sub");
    time.advance(15_000);
    assert!(stuck.signal.is_cancelled());

    time.advance(10 * 60_000);
    git.peek("/code/repo/sub");
    assert_eq!(reader.len(), 0, "the folder waits for its stuck read to end");

    stuck.reject("ESTALE");
    settle();
    git.peek("/code/repo/sub");
    assert_eq!(reader.folders(), ["/code/repo/sub"], "then it is read again");
}

/// ts: reads that never settle cannot stop other folders from getting a summary
#[test]
fn reads_that_never_settle_cannot_stop_other_folders() {
    let (time, reader, git) = cache_with(3, None);
    for folder in ["/mnt/a", "/mnt/b", "/mnt/c", "/code/app"] {
        git.peek(folder);
    }
    assert_eq!(reader.folders(), ["/mnt/a", "/mnt/b", "/mnt/c"]);

    // The three mounts are gone: their reads never answer, even after they are cancelled.
    time.advance(15_000);
    assert_eq!(reader.len(), 4, "the local repository is read once the stuck reads pass their deadline");
    reader.pending("/code/app").resolve(repo("/code/app", "main", 3));
    settle();
    assert_eq!(git.peek("/code/app"), summary("main", 3));

    // Long after every back-off, the dead mounts still hold one read each and nothing more.
    time.advance(60 * 60_000);
    for folder in ["/mnt/a", "/mnt/b", "/mnt/c", "/code/app", "/code/other"] {
        git.peek(folder);
    }
    let mut folders = reader.folders();
    folders.sort();
    assert_eq!(folders, ["/code/app", "/code/other", "/mnt/a", "/mnt/b", "/mnt/c"]);
}

/// ts: stuck reads that give up their slot are capped, then hold their slot
#[test]
fn stuck_reads_that_give_up_their_slot_are_capped() {
    let (time, reader, git) = cache_with(1, Some(1));
    for folder in ["/mnt/a", "/mnt/b", "/code/app"] {
        git.peek(folder);
    }
    assert_eq!(reader.folders(), ["/mnt/a"]);

    time.advance(15_000);
    assert_eq!(reader.folders(), ["/mnt/a", "/mnt/b"], "the first stuck read gives up its slot");
    time.advance(15_000);
    assert_eq!(reader.len(), 2, "the second stuck read keeps its slot, so no third read starts");

    // The first stuck read ending frees no slot: the second still holds the only one.
    reader.pending("/mnt/a").reject("ESTALE");
    settle();
    assert_eq!(reader.folders(), ["/mnt/b"]);
    reader.pending("/mnt/b").reject("ESTALE");
    settle();
    assert_eq!(reader.folders(), ["/code/app"], "the slot frees when the read ends");
}

/// ts: a failure in a repository's root folder leaves its other folders their summary and no back-off
#[test]
fn a_failure_in_a_repositorys_root_folder_leaves_its_other_folders_their_summary() {
    let (time, reader, git) = cache();
    git.peek("/code/repo/packages/web");
    git.peek("/code/repo");
    reader.pending("/code/repo/packages/web").resolve(repo("/code/repo", "main", 1));
    settle();
    reader.pending("/code/repo").resolve(repo("/code/repo", "main", 1));
    settle();
    assert_eq!(git.peek("/code/repo/packages/web"), summary("main", 1));

    time.advance(30_000);
    git.peek("/code/repo");
    reader.pending("/code/repo").reject("index.lock exists");
    settle();
    assert_eq!(git.peek("/code/repo"), None, "the failing folder shows nothing");
    assert_eq!(reader.len(), 0, "and is backed off");

    assert_eq!(git.peek("/code/repo/packages/web"), summary("main", 1), "the other folder keeps its summary");
    assert_eq!(reader.folders(), ["/code/repo/packages/web"], "and reads the repository afresh");
    reader.pending("/code/repo/packages/web").resolve(repo("/code/repo", "main", 2));
    settle();
    assert_eq!(git.peek("/code/repo/packages/web"), summary("main", 2));
    assert_eq!(git.peek("/code/repo"), None, "the failed folder waits for its own retry");
    assert_eq!(reader.len(), 0);

    time.advance(60_000);
    git.peek("/code/repo");
    reader.pending("/code/repo").resolve(repo("/code/repo", "main", 2));
    settle();
    assert_eq!(git.peek("/code/repo"), summary("main", 2), "a clean retry restores it");
}

fn info(branch: &str, detached: bool, uncommitted: Option<u64>) -> RemoteWorkspaceGitInfo {
    RemoteWorkspaceGitInfo { is_repo: true, branch: Some(branch.to_owned()), detached, uncommitted }
}

/// ts: the summary omits a detached HEAD's branch and cuts long names between code points
#[test]
fn the_summary_omits_a_detached_heads_branch_and_cuts_long_names() {
    assert_eq!(
        project_remote_workspace_git(&info("HEAD", true, Some(1))),
        RemoteWorkspaceGitSummary { is_repo: true, branch: None, uncommitted: Some(1) }
    );

    let long =
        project_remote_workspace_git(&info(&format!("{}\u{1F600}tail", "a".repeat(254)), false, None)).branch.unwrap();
    assert_eq!(long.chars().count(), 255);
    assert!(long.ends_with('\u{1F600}'), "the emoji is kept whole");

    let emoji = project_remote_workspace_git(&info(&"\u{1F33F}".repeat(300), false, None)).branch.unwrap();
    assert_eq!(emoji.chars().count(), 255);
    // A Rust `String` cannot hold a lone surrogate; the cut is on a `char` boundary.
    assert!(emoji.chars().all(|ch| ch == '\u{1F33F}'), "no lone surrogate");

    assert_eq!(
        project_remote_workspace_git(&info("bad\nname", false, None)),
        RemoteWorkspaceGitSummary { is_repo: true, branch: None, uncommitted: None }
    );
    assert_eq!(
        project_remote_workspace_git(&RemoteWorkspaceGitInfo {
            is_repo: false,
            branch: Some("main".to_owned()),
            ..RemoteWorkspaceGitInfo::default()
        }),
        RemoteWorkspaceGitSummary { is_repo: false, branch: None, uncommitted: None }
    );
}
