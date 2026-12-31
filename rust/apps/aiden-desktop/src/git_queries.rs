//! The window's Git display queries (`renderer/lib/git-query-sync.ts` and `queries.ts`).
//!
//! The top bar's workspace Git info and the composer's branch read are display queries: they are
//! cached for [`aiden_worktrees::GIT_STALE_MS`] and refreshed from events instead of fast polling.
//! [`GitQuerySync`] decides what an event invalidates; this module owns the cache those decisions
//! apply to, and [`workspace_read`] reads through the one shared Git service, off the window's thread.
//!
//! Events fed here are the desktop's own: `git:changed` after a mutation the window made,
//! `chats:settled` when a turn ends (a local generation's done/error, or a remote chat settling),
//! `chat:tool` results (one trailing refresh, at most every five seconds),
//! `workspace:files-touched` after a tool that can write files, and window activation. The
//! repository watcher ([`GitWatch`], on its own
//! thread) turns Git metadata changes made by other apps into `git:changed`.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc;

use aiden_json::Value;
use aiden_worktrees::repo_watcher::{GitRepoWatcher, PolledWatchEvent, PollingWatchSource};
use aiden_worktrees::{
    GIT_SAFETY_POLL_MS, GIT_STALE_MS, GitQueryCache, GitQueryPredicate, GitQueryRef, GitQuerySync, PULL_REQUEST_ROOT,
    REPOSITORY_ROOTS, WORKING_TREE_ROOTS,
};

mod workspace_read;

use workspace_read::{GitAnswer, Reading};

/// One workspace's display reads.
#[derive(Debug, Clone)]
struct Entry {
    folder: PathBuf,
    answer: Option<GitAnswer>,
    stale: bool,
    fetched_at: i64,
    /// When the last read began, whatever came of it.
    asked_at: i64,
    /// Reads that failed since the last answer or event.
    failures: usize,
    /// When a failed read is tried again.
    retry_at: Option<i64>,
}

impl Entry {
    /// An event came: what is known is old, and a read that fails gets all its later attempts.
    fn invalidate(&mut self) {
        self.stale = true;
        self.failures = 0;
        self.retry_at = None;
    }
}

/// How long after each failed read the window tries again. The renderer retries a failed query once
/// after a second and then has its minute poll; the window tries a few times and then waits for the
/// next event or look: a folder where Git always fails is not asked forever.
const RETRY_AFTER_MS: [i64; 3] = [1_000, 5_000, 30_000];

/// The window's Git display cache.
#[derive(Default)]
pub struct GitQueries {
    /// Another app is in front: nothing is read on the clock (`pollWhileWindowActive`).
    window_inactive: bool,
    sync: GitQuerySync,
    entries: BTreeMap<String, Entry>,
    reading: Option<Reading>,
    /// How many reads began.
    reads: u64,
    /// Workspaces whose mounted reads an event invalidated since they were last read: the app's
    /// poll refetches the active one (`refetchType: "active"`).
    invalidated: BTreeSet<String>,
}

impl std::fmt::Debug for GitQueries {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GitQueries").field("entries", &self.entries.len()).finish_non_exhaustive()
    }
}

/// `queryKeys.git(workspaceId)`.
pub const GIT_ROOT: &str = "git";
/// `queryKeys.gitBranches(workspaceId)`.
pub const BRANCHES_ROOT: &str = "gitBranches";

impl GitQueries {
    /// A window's cache.
    pub fn new() -> Self {
        Self::default()
    }

    /// The last answer for `workspace_id` in `folder`, however old.
    fn known(&self, workspace_id: &str, folder: &Path) -> Option<&GitAnswer> {
        self.entries.get(workspace_id).filter(|entry| entry.folder == folder)?.answer.as_ref()
    }

    /// Whether the last answer needs no new read. A folder that is not a repository can become one
    /// any moment (a clone, `git init`): its answer is never fresh.
    fn is_fresh(&self, workspace_id: &str, now: i64) -> bool {
        self.entries.get(workspace_id).is_some_and(|entry| {
            !entry.stale
                && now.saturating_sub(entry.fetched_at) < GIT_STALE_MS
                && entry.answer.as_ref().is_some_and(|answer| answer.branches.info.is_repo)
        })
    }

    /// Whether an event came for `workspace_id` since its read began.
    fn is_stale(&self, workspace_id: &str) -> bool {
        self.entries.get(workspace_id).is_some_and(|entry| entry.stale)
    }

    /// The reads of `workspace_id` in `folder`; another folder's answer and failures are dropped.
    fn entry(&mut self, workspace_id: &str, folder: &Path) -> &mut Entry {
        let new = || Entry {
            folder: folder.to_owned(),
            answer: None,
            stale: false,
            fetched_at: i64::MIN,
            asked_at: i64::MIN,
            failures: 0,
            retry_at: None,
        };
        let entry = self.entries.entry(workspace_id.to_owned()).or_insert_with(new);
        if entry.folder != folder {
            *entry = new();
        }
        entry
    }

    /// A read began: an event that comes from now on makes its answer stale.
    fn begin(&mut self, reading: Reading, now: i64) {
        let entry = self.entry(reading.workspace_id(), reading.folder());
        entry.stale = false;
        entry.asked_at = now;
        entry.retry_at = None;
        self.invalidated.remove(reading.workspace_id());
        self.reads += 1;
        self.reading = Some(reading);
    }

    fn publish(&mut self, workspace_id: &str, answer: GitAnswer, now: i64) {
        if let Some(entry) = self.entries.get_mut(workspace_id) {
            entry.answer = Some(answer);
            entry.fetched_at = now;
            entry.failures = 0;
        }
    }

    /// A read ended without an answer: the event it was for is still to be answered.
    fn unanswered(&mut self, workspace_id: &str) {
        if let Some(entry) = self.entries.get_mut(workspace_id) {
            entry.stale = true;
        }
    }

    /// A read failed, or could not start: it is tried again later, a few times.
    fn failed(&mut self, workspace_id: &str, folder: &Path, now: i64) {
        let entry = self.entry(workspace_id, folder);
        entry.stale = true;
        entry.asked_at = now;
        entry.retry_at = RETRY_AFTER_MS.get(entry.failures).map(|delay| now.saturating_add(*delay));
        entry.failures += 1;
    }

    /// When `workspace_id`'s failed read is tried again, if it is.
    fn retry_at(&self, workspace_id: &str) -> Option<i64> {
        self.entries.get(workspace_id)?.retry_at
    }

    /// Whether `workspace_id`'s failed read is due; it is asked for once.
    fn take_due_retry(&mut self, workspace_id: &str, now: i64) -> bool {
        self.entries.get_mut(workspace_id).is_some_and(|entry| entry.retry_at.take_if(|due| *due <= now).is_some())
    }

    /// When `workspace_id` is read again although nothing said that it changed (`gitSafetyPoll`): a
    /// change the watcher missed shows within a minute. None while another app is in front.
    fn safety_read_at(&self, workspace_id: &str) -> Option<i64> {
        let waits = self.window_inactive || self.reading.is_some();
        let entry = self.entries.get(workspace_id).filter(|entry| entry.failures == 0 && !waits)?;
        (entry.answer.is_some()).then(|| entry.fetched_at.max(entry.asked_at).saturating_add(GIT_SAFETY_POLL_MS))
    }

    /// A safety read that was due could not start (no access, no folder): it is due again in a
    /// minute, not at once.
    fn put_off_safety_read(&mut self, workspace_id: &str, now: i64) {
        if self.safety_read_at(workspace_id).is_some_and(|due| due <= now)
            && let Some(entry) = self.entries.get_mut(workspace_id)
        {
            entry.asked_at = now;
        }
    }

    /// Nobody watches `workspace_id` any more: what is known of it may be old by the next look.
    fn unwatched(&mut self, workspace_id: &str) {
        if let Some(entry) = self.entries.get_mut(workspace_id) {
            entry.stale = true;
        }
    }

    /// The result of the tool `name` (`chat:tool`): it may have written files.
    pub fn tool_ended(&mut self, name: &str, now: i64) {
        self.event("chat:tool", &aiden_json::json!({ "phase": "result", "toolName": name }), now);
    }

    /// One channel event: `git:changed`, `chats:settled` or `workspace:files-touched`.
    pub fn on_event(&mut self, channel: &str, workspace_id: Option<&str>, now: i64) {
        if let Some(workspace_id) = workspace_id {
            self.event(channel, &aiden_json::json!({ "workspaceId": workspace_id }), now);
        }
    }

    fn event(&mut self, channel: &str, payload: &Value, now: i64) {
        let mut cache = Cache { entries: &mut self.entries, invalidated: &mut self.invalidated, now };
        self.sync.on_event(channel, payload, &mut cache, now);
    }

    /// The window came to the front, or went behind another app's. In front again it restarts the
    /// safety-net reads and refetches stale ones.
    pub fn window_focused(&mut self, focused: bool, now: i64) {
        self.window_inactive = !focused;
        if !focused {
            return;
        }
        let mut cache = Cache { entries: &mut self.entries, invalidated: &mut self.invalidated, now };
        self.sync.on_window_activated(&mut cache, now);
    }

    /// Fires the trailing tool-result refresh once its five-second window elapsed; returns whether
    /// it fired.
    pub fn poll(&mut self, now: i64) -> bool {
        let mut cache = Cache { entries: &mut self.entries, invalidated: &mut self.invalidated, now };
        self.sync.fire_tool_refresh(&mut cache, now)
    }

    /// When the armed tool-result refresh is due, if one is armed.
    pub fn tool_refresh_due_at(&self) -> Option<i64> {
        self.sync.tool_refresh_due_at()
    }

    /// Whether an event invalidated `workspace_id`'s reads since they were last read.
    pub fn is_invalidated(&self, workspace_id: &str) -> bool {
        self.invalidated.contains(workspace_id)
    }

    /// Marks `workspace_id`'s invalidation handled.
    pub fn clear_invalidated(&mut self, workspace_id: &str) {
        self.invalidated.remove(workspace_id);
    }
}

/// The `QueryClient` subset `subscribeGitQuerySync` drives.
struct Cache<'a> {
    entries: &'a mut BTreeMap<String, Entry>,
    invalidated: &'a mut BTreeSet<String>,
    now: i64,
}

/// Whether `predicate` takes `workspace`'s reads: one read answers both queries.
fn shows(workspace: &str, predicate: GitQueryPredicate<'_>) -> bool {
    [GIT_ROOT, BRANCHES_ROOT]
        .into_iter()
        .any(|root| predicate(&GitQueryRef { root, workspace_id: Some(workspace), data: None }))
}

impl GitQueryCache for Cache<'_> {
    fn invalidate_queries(&mut self, predicate: GitQueryPredicate<'_>) {
        for (workspace, entry) in self.entries.iter_mut() {
            if shows(workspace, predicate) {
                entry.invalidate();
                self.invalidated.insert(workspace.clone());
            }
        }
    }

    fn refetch_active_stale_queries(&mut self, predicate: GitQueryPredicate<'_>) {
        // Every cached entry belongs to a mounted surface. Only a stale one (invalidated, or past
        // its five-second freshness) refetches; the app's poll asks for the active workspace's.
        let now = self.now;
        for (workspace, entry) in self.entries.iter_mut() {
            let stale = entry.stale || now.saturating_sub(entry.fetched_at) >= GIT_STALE_MS;
            if stale && shows(workspace, predicate) {
                entry.invalidate();
                self.invalidated.insert(workspace.clone());
            }
        }
    }

    fn reapply_active_observer_options(&mut self, _predicate: GitQueryPredicate<'_>) {
        // The app's poll asks for the next safety read each time ([`GitQueries::safety_read_at`]).
    }
}

/// How often the watcher thread re-reads the watched Git metadata directories while a repository
/// is watched. Nothing is read while no repository is watched (the thread blocks on its channel).
const WATCH_POLL_MS: u64 = 500;

enum WatchCommand {
    /// Watch `folder` as `workspace_id` (closing the previously watched workspace).
    Observe { workspace_id: String, folder: PathBuf },
    /// Stop watching.
    Clear,
}

/// The active workspace's Git metadata watcher (`main/services/git-repo-watcher.ts`): an external
/// commit, checkout or index change invalidates the display reads without fast polling.
///
/// The watcher runs on its own thread: it stats the repository's `HEAD`/index/refs directories
/// every [`WATCH_POLL_MS`] while a repository is watched, debounces like the TS watcher, and only
/// when Git metadata changed sends `git:changed` ([`AppEvent::GitChanged`]) to the UI thread, which
/// wakes it. The UI thread is never woken by the watcher otherwise. Dropping the window's
/// `GitWatch` closes the channel, which ends and joins the thread.
///
/// [`AppEvent::GitChanged`]: crate::app::AppEvent::GitChanged
#[derive(Default)]
pub struct GitWatch {
    commands: Option<mpsc::Sender<WatchCommand>>,
    thread: Option<std::thread::JoinHandle<()>>,
    watching: Option<(String, PathBuf)>,
}

impl std::fmt::Debug for GitWatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GitWatch").field("watching", &self.watching).finish_non_exhaustive()
    }
}

impl GitWatch {
    /// A watcher for this window (its thread starts with the first watched repository).
    pub fn new() -> Self {
        Self::default()
    }

    /// Watches `folder` (the active workspace's repository) as `workspace_id`; a change of
    /// workspace closes the previous watch and returns its workspace.
    pub fn observe(&mut self, workspace_id: &str, folder: &Path, ui: &crate::app::UiSender) -> Option<String> {
        if self.watching.as_ref().is_some_and(|(id, path)| id == workspace_id && path == folder) {
            return None;
        }
        let before = self.watching.replace((workspace_id.to_owned(), folder.to_path_buf())).map(|(id, _)| id);
        let command = WatchCommand::Observe { workspace_id: workspace_id.to_owned(), folder: folder.to_path_buf() };
        if let Some(commands) = &self.commands
            && commands.send(command).is_ok()
        {
            return before;
        }
        let command = WatchCommand::Observe { workspace_id: workspace_id.to_owned(), folder: folder.to_path_buf() };
        let (tx, rx) = mpsc::channel();
        if tx.send(command).is_err() {
            return before;
        }
        let ui = ui.clone();
        match std::thread::Builder::new().name("aiden-git-watch".to_owned()).spawn(move || watch_thread(&rx, &ui)) {
            Ok(handle) => {
                self.commands = Some(tx);
                self.thread = Some(handle);
            }
            Err(_) => self.watching = None,
        }
        before
    }

    /// Stops watching (no active workspace with a folder), and returns what was watched.
    pub fn clear(&mut self) -> Option<String> {
        let (before, _) = self.watching.take()?;
        if let Some(commands) = &self.commands {
            drop(commands.send(WatchCommand::Clear));
        }
        Some(before)
    }

    /// The workspace being watched, if any.
    pub fn watching(&self) -> Option<&str> {
        self.watching.as_ref().map(|(id, _)| id.as_str())
    }

    /// Whether the watcher thread is running.
    pub fn thread_running(&self) -> bool {
        self.thread.as_ref().is_some_and(|thread| !thread.is_finished())
    }
}

impl Drop for GitWatch {
    fn drop(&mut self) {
        // Closing the channel ends the thread within one poll interval.
        self.commands = None;
        if let Some(thread) = self.thread.take() {
            drop(thread.join());
        }
    }
}

/// The watcher thread: owns the [`GitRepoWatcher`] and its polling source.
fn watch_thread(commands: &mpsc::Receiver<WatchCommand>, ui: &crate::app::UiSender) {
    let changed: Rc<RefCell<Vec<String>>> = Rc::default();
    let sink = Rc::clone(&changed);
    let mut watcher = GitRepoWatcher::new(Box::new(move |workspace_id, _generation| {
        let mut sink = sink.borrow_mut();
        if !sink.iter().any(|id| id == workspace_id) {
            sink.push(workspace_id.to_owned());
        }
    }));
    let mut source = PollingWatchSource::new();
    let mut current: Option<(String, PathBuf)> = None;
    loop {
        let command = if current.is_some() {
            match commands.recv_timeout(std::time::Duration::from_millis(WATCH_POLL_MS)) {
                Ok(command) => Some(command),
                Err(mpsc::RecvTimeoutError::Timeout) => None,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        } else {
            // Nothing watched: block until there is something to watch (no polling).
            match commands.recv() {
                Ok(command) => Some(command),
                Err(_) => break,
            }
        };
        match command {
            Some(WatchCommand::Observe { workspace_id, folder }) => {
                if let Some((previous, _)) = current.take()
                    && previous != workspace_id
                {
                    watcher.close(&previous);
                }
                watcher.observe_with(&workspace_id, &folder, &mut source);
                current = Some((workspace_id, folder));
                continue;
            }
            Some(WatchCommand::Clear) => {
                watcher.dispose();
                current = None;
                continue;
            }
            None => {}
        }
        // The active workspace's Git info is on screen: it counts as read, so the idle sweep never
        // closes the watch the window depends on.
        if let Some((workspace_id, folder)) = &current {
            watcher.observe_with(workspace_id, folder, &mut source);
        }
        let events: Vec<PolledWatchEvent> = source.poll();
        if !events.is_empty() {
            watcher.deliver_polled(events);
        }
        watcher.tick();
        let ids = std::mem::take(&mut *changed.borrow_mut());
        for workspace_id in ids {
            if !ui.try_send(crate::app::UiEvent::App(crate::app::AppEvent::GitChanged { workspace_id })) {
                watcher.dispose();
                return;
            }
        }
    }
    watcher.dispose();
}

/// The query roots a `git:changed` event refreshes (repository + working tree reads).
pub fn repository_roots() -> &'static [&'static str] {
    &REPOSITORY_ROOTS
}

/// The query roots a working-tree change refreshes.
pub fn working_tree_roots() -> &'static [&'static str] {
    &WORKING_TREE_ROOTS
}

/// The pull-request status root (`git:changed` refreshes it while GitHub has not paused reads).
pub fn pull_request_root() -> &'static str {
    PULL_REQUEST_ROOT
}

impl crate::app::App {
    /// `git:changed` for `workspace_id`: invalidate its display queries, refresh the probe when
    /// the window shows that workspace, and redraw.
    pub fn git_changed(&mut self, workspace_id: &str) {
        let now = self.now();
        self.git_queries.on_event("git:changed", Some(workspace_id), now);
        // No reader beside the window's own (the base branches of a pull request) goes back behind it.
        self.services.git.note_outside_change();
        if self.top_bar_workspace_entry().map(|workspace| workspace.id.as_str()) == Some(workspace_id) {
            self.refresh_workspace_git_probe();
            crate::git_review_ui::branches_changed(self);
            self.git_queries.clear_invalidated(workspace_id);
        }
        self.sync();
    }
}

impl crate::app::App {
    /// An agent tool in `workspace_id` may have written files: the panels that show them read
    /// again now, whichever window, phone or routine started the turn.
    pub(crate) fn workspace_files_touched(&mut self, workspace_id: &str) {
        let now = self.now();
        self.git_queries.on_event("workspace:files-touched", Some(workspace_id), now);
        if self.top_bar_workspace_entry().map(|workspace| workspace.id.as_str()) == Some(workspace_id) {
            self.refresh_workspace_files();
        }
        self.sync();
    }

    /// `notifyWorkspaceFilesTouched(workspaceId, toolName)`: a tool of `stream_id` ended. A failed
    /// command may still have written files.
    pub(crate) fn tool_may_have_touched_files(&self, stream_id: &str, tool_name: &str) {
        let Some(background) = &self.services.background else { return };
        let turns = background.service.live_turns();
        let Some((_, chat_id)) = turns.iter().find(|(id, _)| id == stream_id) else { return };
        let meta = self.services.chats.get_meta(chat_id).ok().flatten();
        let workspace_id = meta.as_ref().and_then(|meta| meta.get("workspaceId")).and_then(Value::as_str);
        background.files_touched.notify(workspace_id, tool_name);
    }
}

/// The app's poll step for Git display queries: keeps the watcher on the active workspace's
/// repository, fires the trailing tool-result refresh when due (waking the loop for it), refetches
/// the window's Git probe once its reads were invalidated, and tries a failed read again.
pub fn poll(s: &mut crate::app::App, tx: &mut rune::Tx) -> bool {
    let now = s.now();
    s.git_queries.poll(now);
    if let Some(due) = s.git_queries.tool_refresh_due_at() {
        tx.wake_after(std::time::Duration::from_millis(u64::try_from(due.saturating_sub(now).max(1)).unwrap_or(1)));
    }
    let active = s.top_bar_workspace_entry().cloned();
    let left = match active.as_ref().and_then(|workspace| {
        workspace
            .folder_path
            .as_deref()
            .filter(|path| !path.is_empty() && !workspace.no_workspace)
            .map(|f| (workspace, f))
    }) {
        Some((workspace, folder)) => {
            let ui = s.services.ui.clone();
            s.git_watch.observe(&workspace.id, Path::new(folder), &ui)
        }
        None => s.git_watch.clear(),
    };
    if let Some(left) = left {
        s.git_queries.unwatched(&left);
    }
    let Some(workspace) = active else { return false };
    let safety_read = s.git_queries.safety_read_at(&workspace.id);
    let read = s.git_queries.take_due_retry(&workspace.id, now)
        || s.git_queries.is_invalidated(&workspace.id)
        || safety_read.is_some_and(|due| due <= now);
    if read {
        s.refresh_workspace_git_probe();
        // A read that could not run (no access, no folder) must not refetch on every poll.
        s.git_queries.clear_invalidated(&workspace.id);
        s.git_queries.put_off_safety_read(&workspace.id, now);
        s.sync_environment_ui();
    }
    let next = [s.git_queries.retry_at(&workspace.id), s.git_queries.safety_read_at(&workspace.id)];
    if let Some(due) = next.into_iter().flatten().min() {
        tx.wake_after(std::time::Duration::from_millis(u64::try_from(due.saturating_sub(now).max(1)).unwrap_or(1)));
    }
    read
}

/// `chats:settled` for `chat_id`'s workspace: a turn finished (on this window or a paired
/// phone), so its working-tree reads refetch.
pub fn turn_settled(s: &mut crate::app::App, chat_id: &str) {
    let workspace_id = s
        .services
        .chats
        .get_meta(chat_id)
        .ok()
        .flatten()
        .and_then(|meta| meta.get("workspaceId").and_then(Value::as_str).map(str::to_owned));
    let now = s.now();
    s.git_queries.on_event("chats:settled", workspace_id.as_deref(), now);
}

#[cfg(test)]
mod tests {
    use std::process::Command;
    use std::sync::Arc;

    use aiden_core::{EnvSnapshot, FakeClock};
    use aiden_git::{ExecPlatform, GitExecutableResolver, GitService, GitServiceOptions};

    use super::*;

    fn service() -> GitService {
        let clock: Arc<FakeClock> = Arc::new(FakeClock::new(1_000_000));
        let platform = if cfg!(target_os = "macos") { ExecPlatform::Darwin } else { ExecPlatform::Linux };
        GitService::new(GitServiceOptions {
            git_binary: None,
            max_buffer_bytes: None,
            read_timeout_ms: None,
            env: EnvSnapshot::from_pairs([(
                "PATH".to_owned(),
                "/usr/bin:/bin:/usr/local/bin:/opt/homebrew/bin".to_owned(),
            )]),
            platform,
            clock: clock.clone(),
            resolver: Arc::new(GitExecutableResolver::system(clock)),
        })
    }

    fn git(folder: &Path, args: &[&str]) {
        let status = Command::new("git")
            .arg("-C")
            .arg(folder)
            .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
            .args(args)
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?}");
    }

    /// A workspace folder that becomes a repository (`git init`, a commit, a branch) after the
    /// window read it is read again at once: the earlier not-a-repository answer was never fresh, so
    /// neither the five-second display cache nor a missing `git:changed` (the watcher had not polled
    /// yet) can keep the branch picker empty.
    #[test]
    fn a_folder_that_becomes_a_repository_is_read_again_without_waiting_for_git_changed() {
        let dir = tempfile::tempdir().unwrap();
        let folder = std::fs::canonicalize(dir.path()).unwrap();
        let git_service = service();
        let mut queries = GitQueries::new();
        let now = 5_000;
        let read = |queries: &mut GitQueries| {
            let answer = workspace_read::ask(&git_service, &folder, None, &aiden_git::CancelToken::new()).unwrap();
            queries.entries.insert(
                "ws".to_owned(),
                Entry {
                    folder: folder.clone(),
                    answer: Some(answer),
                    stale: false,
                    fetched_at: now,
                    asked_at: now,
                    failures: 0,
                    retry_at: None,
                },
            );
        };

        read(&mut queries);
        assert!(!queries.known("ws", &folder).unwrap().branches.info.is_repo);
        assert!(!queries.is_fresh("ws", now), "the same instant asks again");

        git(&folder, &["init", "-b", "main"]);
        git(&folder, &["commit", "--allow-empty", "-m", "Fixture"]);
        git(&folder, &["branch", "focus-test"]);

        // Same instant: no time passed and no event was delivered.
        read(&mut queries);
        let known = &queries.known("ws", &folder).unwrap().branches;
        assert_eq!(known.info.branch.as_deref(), Some("main"));
        assert_eq!(known.branches, ["focus-test", "main"]);
        assert!(queries.is_fresh("ws", now));
        assert!(!queries.is_fresh("ws", now + GIT_STALE_MS));

        // Without any event it is read again after a minute, as long as the window is in front.
        assert_eq!(queries.safety_read_at("ws"), Some(now + GIT_SAFETY_POLL_MS));
        queries.window_focused(false, now);
        assert_eq!(queries.safety_read_at("ws"), None);
        queries.window_focused(true, now);
        queries.failed("ws", &folder, now + GIT_SAFETY_POLL_MS);
        assert_eq!(queries.safety_read_at("ws"), None, "a failed read has its own later attempts");
    }
}
