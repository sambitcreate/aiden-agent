//! The window's Git display queries (`renderer/lib/git-query-sync.ts` and `queries.ts`).
//!
//! The top bar's workspace Git info and the composer's branch read are display queries: they are
//! cached for [`aiden_worktrees::GIT_STALE_MS`] and refreshed from events instead of fast polling.
//! [`GitQuerySync`] decides what an event invalidates; this module owns the cache those decisions
//! apply to and performs the reads through the one shared [`GitService`].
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

use aiden_git::GitService;
use aiden_json::{Object, Value};
use aiden_worktrees::repo_watcher::{GitRepoWatcher, PolledWatchEvent, PollingWatchSource};
use aiden_worktrees::{
    GIT_STALE_MS, GitQueryCache, GitQueryPredicate, GitQueryRef, GitQuerySync, PULL_REQUEST_ROOT, REPOSITORY_ROOTS,
    WORKING_TREE_ROOTS,
};

/// One cached display read.
#[derive(Debug, Clone)]
struct Entry {
    value: Option<Value>,
    stale: bool,
    fetched_at: i64,
}

/// The window's Git display cache.
#[derive(Default)]
pub struct GitQueries {
    sync: GitQuerySync,
    entries: BTreeMap<(String, String), Entry>,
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

    /// `useGitInfo` for `workspace_id`: the cached answer while it is fresh, else a read through
    /// `git` (the one shared service, so a mutation's epoch applies).
    pub fn read_info(&mut self, git: &GitService, workspace_id: &str, folder: &Path, now: i64) -> Option<Value> {
        if let Some(entry) = self.entries.get(&(GIT_ROOT.to_owned(), workspace_id.to_owned()))
            && !entry.stale
            && now.saturating_sub(entry.fetched_at) < GIT_STALE_MS
            && let Some(value) = &entry.value
        {
            return Some(value.clone());
        }
        let info = git.info(folder, None).ok()?;
        let mut value = Object::new();
        value.insert("isRepo", info.is_repo.into());
        if let Some(branch) = &info.branch {
            value.insert("branch", branch.clone().into());
        }
        value.insert("detached", info.detached.into());
        value.insert("unborn", info.unborn.into());
        value.insert("uncommitted", (info.uncommitted as f64).into());
        if let Some(upstream) = &info.upstream {
            value.insert("upstream", upstream.clone().into());
        }
        value.insert("ahead", (info.ahead as f64).into());
        value.insert("behind", (info.behind as f64).into());
        if let Some(default_branch) = &info.default_branch {
            value.insert("defaultBranch", default_branch.clone().into());
        }
        value.insert("hasRemote", info.has_remote.into());
        let value = Value::Object(value);
        // A folder that is not a repository can become one any moment (a clone, `git init`): its
        // answer is never cached as fresh.
        let stale = !info.is_repo;
        self.publish_stale(GIT_ROOT, workspace_id, value.clone(), now, stale);
        Some(value)
    }

    /// `useGitBranches` for `workspace_id`.
    pub fn read_branches(&mut self, git: &GitService, workspace_id: &str, folder: &Path, now: i64) -> Option<Value> {
        if let Some(entry) = self.entries.get(&(BRANCHES_ROOT.to_owned(), workspace_id.to_owned()))
            && !entry.stale
            && now.saturating_sub(entry.fetched_at) < GIT_STALE_MS
            && let Some(value) = &entry.value
        {
            return Some(value.clone());
        }
        let branches = git.branches(folder, None).ok()?;
        let mut value = Object::new();
        if let Some(current) = &branches.current {
            value.insert("current", current.clone().into());
        }
        value.insert("branches", Value::Array(branches.branches.iter().map(|b| Value::from(b.as_str())).collect()));
        value.insert(
            "remoteBranches",
            Value::Array(branches.remote_branches.iter().map(|b| Value::from(b.as_str())).collect()),
        );
        value.insert("uncommitted", (branches.info.uncommitted as f64).into());
        if let Some(default_branch) = &branches.info.default_branch {
            value.insert("defaultBranch", default_branch.clone().into());
        }
        value.insert("hasRemote", branches.info.has_remote.into());
        value.insert("unborn", branches.info.unborn.into());
        let value = Value::Object(value);
        // As for `read_info`: a folder that is not a repository yet (no branches) can become one any
        // moment, so its empty answer is never cached as fresh.
        let stale = !branches.info.is_repo;
        self.publish_stale(BRANCHES_ROOT, workspace_id, value.clone(), now, stale);
        Some(value)
    }

    fn publish_stale(&mut self, root: &str, workspace_id: &str, value: Value, now: i64, stale: bool) {
        self.invalidated.remove(workspace_id);
        self.entries
            .insert((root.to_owned(), workspace_id.to_owned()), Entry { value: Some(value), stale, fetched_at: now });
    }

    /// One channel event: `git:changed`, `chats:settled`, `workspace:files-touched` or `chat:tool`.
    pub fn on_event(&mut self, channel: &str, workspace_id: Option<&str>, now: i64) {
        let payload = match (channel, workspace_id) {
            ("chat:tool", _) => aiden_json::json!({ "phase": "result" }),
            (_, Some(workspace_id)) => aiden_json::json!({ "workspaceId": workspace_id }),
            (_, None) => return,
        };
        let mut cache = Cache { entries: &mut self.entries, invalidated: &mut self.invalidated, now };
        self.sync.on_event(channel, &payload, &mut cache, now);
    }

    /// The window came back to the front: restart the safety-net reads and refetch stale ones.
    pub fn window_activated(&mut self, now: i64) {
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

    /// Whether any entry is stale (the next read refetches it).
    pub fn has_stale(&self) -> bool {
        self.entries.values().any(|entry| entry.stale)
    }

    /// Drops every entry of `workspace_id` (a workspace that went away).
    pub fn forget(&mut self, workspace_id: &str) {
        self.entries.retain(|(_, id), _| id != workspace_id);
        self.invalidated.remove(workspace_id);
    }
}

/// The `QueryClient` subset `subscribeGitQuerySync` drives.
struct Cache<'a> {
    entries: &'a mut BTreeMap<(String, String), Entry>,
    invalidated: &'a mut BTreeSet<String>,
    now: i64,
}

impl GitQueryCache for Cache<'_> {
    fn invalidate_queries(&mut self, predicate: GitQueryPredicate<'_>) {
        for ((root, workspace), entry) in self.entries.iter_mut() {
            let query = GitQueryRef { root, workspace_id: Some(workspace), data: entry.value.as_ref() };
            if predicate(&query) {
                entry.stale = true;
                self.invalidated.insert(workspace.clone());
            }
        }
    }

    fn refetch_active_stale_queries(&mut self, predicate: GitQueryPredicate<'_>) {
        // Every cached entry belongs to a mounted surface. Only a stale one (invalidated, or past
        // its five-second freshness) refetches; the app's poll performs the read for the active
        // workspace (`read_info` / `read_branches` publish the fresh value).
        let now = self.now;
        for ((root, workspace), entry) in self.entries.iter_mut() {
            let stale = entry.stale || now.saturating_sub(entry.fetched_at) >= GIT_STALE_MS;
            let query = GitQueryRef { root, workspace_id: Some(workspace), data: entry.value.as_ref() };
            if stale && predicate(&query) {
                entry.stale = true;
                self.invalidated.insert(workspace.clone());
            }
        }
    }

    fn reapply_active_observer_options(&mut self, _predicate: GitQueryPredicate<'_>) {
        // The safety-net interval is the app's poll; there is no per-query timer to restart.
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
    /// workspace closes the previous watch.
    pub fn observe(&mut self, workspace_id: &str, folder: &Path, ui: &crate::app::UiSender) {
        if self.watching.as_ref().is_some_and(|(id, path)| id == workspace_id && path == folder) {
            return;
        }
        self.watching = Some((workspace_id.to_owned(), folder.to_path_buf()));
        let command = WatchCommand::Observe { workspace_id: workspace_id.to_owned(), folder: folder.to_path_buf() };
        if let Some(commands) = &self.commands
            && commands.send(command).is_ok()
        {
            return;
        }
        let command = WatchCommand::Observe { workspace_id: workspace_id.to_owned(), folder: folder.to_path_buf() };
        let (tx, rx) = mpsc::channel();
        if tx.send(command).is_err() {
            return;
        }
        let ui = ui.clone();
        match std::thread::Builder::new().name("aiden-git-watch".to_owned()).spawn(move || watch_thread(&rx, &ui)) {
            Ok(handle) => {
                self.commands = Some(tx);
                self.thread = Some(handle);
            }
            Err(_) => self.watching = None,
        }
    }

    /// Stops watching (no active workspace with a folder).
    pub fn clear(&mut self) {
        if self.watching.take().is_some()
            && let Some(commands) = &self.commands
        {
            drop(commands.send(WatchCommand::Clear));
        }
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
/// repository, fires the trailing tool-result refresh when due (waking the loop for it), and
/// refetches the window's Git probe once its reads were invalidated.
pub fn poll(s: &mut crate::app::App, tx: &mut rune::Tx) -> bool {
    let now = s.now();
    s.git_queries.poll(now);
    if let Some(due) = s.git_queries.tool_refresh_due_at() {
        tx.wake_after(std::time::Duration::from_millis(u64::try_from(due.saturating_sub(now).max(1)).unwrap_or(1)));
    }
    let active = s.top_bar_workspace_entry().cloned();
    match active.as_ref().and_then(|workspace| {
        workspace
            .folder_path
            .as_deref()
            .filter(|path| !path.is_empty() && !workspace.no_workspace)
            .map(|f| (workspace, f))
    }) {
        Some((workspace, folder)) => {
            let ui = s.services.ui.clone();
            s.git_watch.observe(&workspace.id, Path::new(folder), &ui);
        }
        None => s.git_watch.clear(),
    }
    if let Some(workspace) = active
        && s.git_queries.is_invalidated(&workspace.id)
    {
        s.refresh_workspace_git_probe();
        // A read that could not run (no access, no folder) must not refetch on every poll.
        s.git_queries.clear_invalidated(&workspace.id);
        s.sync_environment_ui();
        return true;
    }
    false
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
    use aiden_git::{ExecPlatform, GitExecutableResolver, GitServiceOptions};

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

    fn branch_names(value: &Value) -> Vec<String> {
        value
            .get("branches")
            .and_then(Value::as_array)
            .map(|branches| branches.iter().filter_map(Value::as_str).map(str::to_owned).collect())
            .unwrap_or_default()
    }

    /// A workspace folder that becomes a repository (`git init`, a commit, a branch) after the
    /// window read it is read again at once: the earlier not-a-repository answers were never
    /// fresh, so neither the five-second display cache nor a missing `git:changed` (the watcher
    /// had not polled yet) can keep the branch picker empty.
    #[test]
    fn a_folder_that_becomes_a_repository_is_read_again_without_waiting_for_git_changed() {
        let dir = tempfile::tempdir().unwrap();
        let folder = std::fs::canonicalize(dir.path()).unwrap();
        let git_service = service();
        let mut queries = GitQueries::new();
        let now = 5_000;

        let info = queries.read_info(&git_service, "ws", &folder, now).unwrap();
        assert_eq!(info.get("isRepo").and_then(Value::as_bool), Some(false));
        let branches = queries.read_branches(&git_service, "ws", &folder, now).unwrap();
        assert!(branch_names(&branches).is_empty());

        git(&folder, &["init", "-b", "main"]);
        git(&folder, &["commit", "--allow-empty", "-m", "Fixture"]);
        git(&folder, &["branch", "focus-test"]);

        // Same instant: no time passed and no event was delivered.
        let info = queries.read_info(&git_service, "ws", &folder, now).unwrap();
        assert_eq!(info.get("isRepo").and_then(Value::as_bool), Some(true));
        assert_eq!(info.get("branch").and_then(Value::as_str), Some("main"));
        let branches = queries.read_branches(&git_service, "ws", &folder, now).unwrap();
        assert_eq!(branch_names(&branches), ["focus-test", "main"].map(str::to_owned).to_vec());
    }
}
