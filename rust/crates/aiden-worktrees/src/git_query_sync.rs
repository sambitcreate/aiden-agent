//! Git display query synchronisation (`renderer/lib/git-query-sync.ts`).
//!
//! Keeps Git display queries fresh from push events instead of fast polling: `git:changed` for
//! repository changes, agent tool results / `workspace:files-touched` / `chats:settled` for
//! working-tree edits, and window re-activation for edits made in other apps. The query cache and
//! its safety-net intervals live in the renderer; this module decides what to invalidate.

use std::collections::BTreeSet;

use aiden_json::Value;

/// Working-tree reads refreshed at most this often from agent tool results.
pub const TOOL_RESULT_REFRESH_MS: i64 = 5_000;

/// `READ_ONLY_BUILT_IN_TOOLS`: built-in tools that never change files in the workspace folder. Legacy
/// names (`edit`, `write`, `bash`), tools that write, and unknown or MCP tools stay out.
const READ_ONLY_BUILT_IN_TOOLS: [&str; 33] = [
    "read_file",
    "list_dir",
    "list_files",
    "glob",
    "grep",
    "web_search",
    "web_fetch",
    "memory_search",
    "tool_search",
    "read_tool_output",
    "vcc_recall",
    "compact_context",
    "ask_user_question",
    "todo",
    "list_operation_models",
    "list_image_references",
    "classify",
    "share_image",
    "display_image",
    "follow_pull_request",
    "check_back",
    "submit_result",
    "list_projects",
    "list_mcp_servers",
    "device_list",
    "device_open",
    "device_screenshot",
    "device_close",
    "look_at_aiden",
    "catalog_snapshot",
    "canvas_read",
    "canvas_inspect",
    "design_inspect",
];

/// Query roots refreshed for a working-tree change: the first element of `queryKeys.git`,
/// `queryKeys.gitReview` and `queryKeys.gitComparisons` (`renderer/lib/queries.ts`).
pub const WORKING_TREE_ROOTS: [&str; 3] = ["git", "git-review", "git-comparison"];
/// Query roots refreshed for a repository change (adds remote and branch reads):
/// `gitPushCapability`, `gitBranches` and `gitWorktrees`.
pub const REPOSITORY_ROOTS: [&str; 6] =
    ["git", "git-review", "git-comparison", "git-push-capability", "gitBranches", "gitWorktrees"];
/// Pull-request status root (`queryKeys.gitPullRequestStatus`).
pub const PULL_REQUEST_ROOT: &str = "git-pull-request-status";

/// `GIT_SAFETY_POLL_MS` (`renderer/lib/queries.ts`): the slow safety-net interval of Git reads.
pub const GIT_SAFETY_POLL_MS: i64 = 60_000;
/// `PULL_REQUEST_POLL_MS`: pull-request status polls GitHub every five minutes.
pub const PULL_REQUEST_POLL_MS: i64 = 5 * 60_000;
/// `PULL_REQUEST_STALE_MS`: a pull-request answer is fresh for a minute.
pub const PULL_REQUEST_STALE_MS: i64 = 60_000;
/// `GIT_STALE_MS`: a local Git read is fresh for five seconds.
pub const GIT_STALE_MS: i64 = 5_000;

/// `gitSafetyPoll(enabled)` evaluated now: the refetch interval of a Git read, `None` (off) while the
/// window is hidden or blurred (`pollWhileWindowActive`) or when the read is disabled.
pub fn git_safety_poll(enabled: bool, window_active: bool) -> Option<i64> {
    (enabled && window_active).then_some(GIT_SAFETY_POLL_MS)
}

/// `githubPausedUntil(status, now)` (`renderer/lib/github-pause.ts`): when a `rate-limited` answer may
/// be retried, if that is still ahead.
pub fn github_paused_until(status: Option<&Value>, now_ms: i64) -> Option<i64> {
    let status = status?;
    if status.get("availability").and_then(Value::as_str) != Some("rate-limited") {
        return None;
    }
    let retry_at = status.get("retryAt").and_then(Value::as_f64)?;
    (retry_at > now_ms as f64).then_some(retry_at as i64)
}

/// `pausedPollInterval(status, now, intervalMs)`: the poll interval, stretched so the next poll lands
/// after a pause ends.
pub fn paused_poll_interval(status: Option<&Value>, now_ms: i64, interval_ms: i64) -> i64 {
    github_paused_until(status, now_ms).map_or(interval_ms, |until| interval_ms.max(until - now_ms + 1_000))
}

/// The `refetchInterval` of `gitPullRequestStatusQueryOptions(workspaceId, enabled)` evaluated now:
/// the five-minute poll, stretched past a rate-limit pause, and off while the window is inactive.
pub fn pull_request_poll_interval(
    enabled: bool,
    data: Option<&Value>,
    now_ms: i64,
    window_active: bool,
) -> Option<i64> {
    (enabled && window_active).then(|| paused_poll_interval(data, now_ms, PULL_REQUEST_POLL_MS))
}

/// `keepPullRequestWhilePaused(previous, next)`: while paused, keep showing the pull request from the
/// last good answer (the query's `structuralSharing`).
pub fn keep_pull_request_while_paused(previous: Option<&Value>, next: Value) -> Value {
    let rate_limited = next.get("availability").and_then(Value::as_str) == Some("rate-limited");
    let has_pull_request = next.get("pullRequest").is_some_and(|pr| !pr.is_null());
    let previous_pull_request = previous.and_then(|previous| previous.get("pullRequest")).filter(|pr| !pr.is_null());
    match (rate_limited, has_pull_request, previous_pull_request) {
        (true, false, Some(pull_request)) => {
            let mut next = next;
            if let Value::Object(map) = &mut next {
                map.insert("pullRequest".to_owned(), pull_request.clone());
            }
            next
        }
        _ => next,
    }
}

/// One cached query as the sync's predicates see it: `queryKey[0]`, `queryKey[1]` and `state.data`.
#[derive(Debug, Clone, Copy)]
pub struct GitQueryRef<'a> {
    /// `queryKey[0]`.
    pub root: &'a str,
    /// `queryKey[1]` when it is a string (the workspace id, or `"none"`).
    pub workspace_id: Option<&'a str>,
    /// The cached answer.
    pub data: Option<&'a Value>,
}

/// Which queries a call applies to.
pub type GitQueryPredicate<'a> = &'a dyn Fn(&GitQueryRef<'_>) -> bool;

/// The query cache `subscribeGitQuerySync` drives (TanStack's `QueryClient` subset it uses).
pub trait GitQueryCache {
    /// `invalidateQueries({ predicate })`: mark matching queries stale and refetch the active ones.
    fn invalidate_queries(&mut self, predicate: GitQueryPredicate<'_>);
    /// `refetchQueries({ predicate, type: "active", stale: true })`: refetch matching active queries
    /// whose cached answer is stale.
    fn refetch_active_stale_queries(&mut self, predicate: GitQueryPredicate<'_>);
    /// For each matching active query, `observer.setOptions(observer.options)`: re-evaluate each
    /// observer's options so a safety-net interval switched off while inactive restarts.
    fn reapply_active_observer_options(&mut self, predicate: GitQueryPredicate<'_>);
}

fn matches_roots(roots: &[&str], workspace_id: Option<&str>, query: &GitQueryRef<'_>) -> bool {
    roots.contains(&query.root) && workspace_id.is_none_or(|id| query.workspace_id == Some(id))
}

fn workspace_of(payload: &Value) -> Option<&str> {
    payload.get("workspaceId").and_then(Value::as_str).filter(|id| !id.is_empty())
}

/// The renderer side this dispatcher drives.
pub trait GitQueryClient {
    /// Invalidate queries whose root is in `roots` and whose workspace is `workspace_id` (any when
    /// `None`).
    fn invalidate(&mut self, roots: &[&str], workspace_id: Option<&str>);
    /// Refetch active, stale queries for `roots`, optionally only for one workspace.
    fn refetch(&mut self, roots: &[&str], workspace_id: Option<&str>, stale: bool);
    /// Refetch pull-request status for `workspace_id` unless GitHub has paused reads.
    fn refetch_pull_request(&mut self, workspace_id: Option<&str>);
    /// Re-evaluate each active query's options so its safety-net interval restarts.
    fn restart_safety_intervals(&mut self);
}

/// The Git refresh state machine for one window.
#[derive(Debug, Default)]
pub struct GitQuerySync {
    last_tool_refresh: i64,
    tool_refresh_armed: bool,
    /// When the armed tool-result refresh fires (`setTimeout(…, wait)` armed at that moment).
    tool_refresh_due: Option<i64>,
    /// What the armed refresh reads again.
    pending: PendingRefresh,
    stopped: bool,
}

/// `pendingRefreshAll` and `pendingRefreshWorkspaces`.
#[derive(Debug, Default)]
struct PendingRefresh {
    all: bool,
    workspaces: BTreeSet<String>,
}

impl GitQuerySync {
    /// A fresh subscription (TS `subscribeGitQuerySync`).
    pub fn new() -> Self {
        Self { last_tool_refresh: i64::MIN, ..Self::default() }
    }

    /// A channel event at `now_ms` against the real query cache (`subscribe(channel, handler)` in
    /// `subscribeGitQuerySync`). Unknown channels and events after [`Self::stop`] are ignored.
    ///
    /// A `chat:tool` result arms one trailing refresh; the host fires it at
    /// [`Self::tool_refresh_due_at`] with [`Self::fire_tool_refresh`].
    pub fn on_event<Q: GitQueryCache + ?Sized>(&mut self, channel: &str, payload: &Value, cache: &mut Q, now_ms: i64) {
        if self.stopped {
            return;
        }
        match channel {
            "git:changed" => {
                let Some(workspace_id) = workspace_of(payload) else {
                    return;
                };
                cache.invalidate_queries(&|query| matches_roots(&REPOSITORY_ROOTS, Some(workspace_id), query));
                refresh_pull_request_if_stale(cache, Some(workspace_id), now_ms);
            }
            "chats:settled" => {
                if let Some(workspace_id) = workspace_of(payload) {
                    cache.invalidate_queries(&|query| matches_roots(&WORKING_TREE_ROOTS, Some(workspace_id), query));
                }
            }
            "workspace:files-touched" => {
                let Some(workspace_id) = workspace_of(payload) else { return };
                if self.tool_refresh_due.is_none() && self.next_tool_refresh(now_ms) == now_ms {
                    self.last_tool_refresh = now_ms;
                    cache.invalidate_queries(&|query| matches_roots(&WORKING_TREE_ROOTS, Some(workspace_id), query));
                    return;
                }
                self.pending.workspaces.insert(workspace_id.to_owned());
                self.schedule_tool_refresh(now_ms);
            }
            "chat:tool" => {
                let phase = payload.get("phase").and_then(Value::as_str);
                if phase != Some("result") && phase != Some("error") {
                    return;
                }
                let tool = payload.get("toolName").and_then(Value::as_str);
                if tool.is_some_and(|tool| READ_ONLY_BUILT_IN_TOOLS.contains(&tool)) {
                    return;
                }
                self.pending.all = true;
                self.schedule_tool_refresh(now_ms);
            }
            _ => {}
        }
    }

    /// When a refresh that is asked for at `now_ms` may run.
    fn next_tool_refresh(&self, now_ms: i64) -> i64 {
        match self.last_tool_refresh {
            i64::MIN => now_ms,
            last => now_ms.max(last.saturating_add(TOOL_RESULT_REFRESH_MS)),
        }
    }

    /// `scheduleToolRefresh`: an armed refresh keeps its time.
    fn schedule_tool_refresh(&mut self, now_ms: i64) {
        if self.tool_refresh_due.is_none() {
            self.tool_refresh_due = Some(self.next_tool_refresh(now_ms));
        }
    }

    /// When the armed tool-result refresh is due, if one is armed.
    pub fn tool_refresh_due_at(&self) -> Option<i64> {
        self.tool_refresh_due
    }

    /// Fires the armed refresh when it is due at `now_ms`. Tool events carry no workspace, so every
    /// mounted working-tree read refetches after one. Returns whether it fired.
    pub fn fire_tool_refresh<Q: GitQueryCache + ?Sized>(&mut self, cache: &mut Q, now_ms: i64) -> bool {
        match self.tool_refresh_due {
            Some(due) if due <= now_ms && !self.stopped => {
                self.tool_refresh_due = None;
                self.last_tool_refresh = now_ms;
                let pending = std::mem::take(&mut self.pending);
                if pending.all {
                    cache.invalidate_queries(&|query| matches_roots(&WORKING_TREE_ROOTS, None, query));
                    return true;
                }
                for id in &pending.workspaces {
                    cache.invalidate_queries(&|query| matches_roots(&WORKING_TREE_ROOTS, Some(id), query));
                }
                true
            }
            _ => false,
        }
    }

    /// `onWindowActivated` at `now_ms`: restart safety-net intervals of active Git reads, refetch
    /// stale repository reads, and refresh stale pull-request status unless GitHub paused reads.
    pub fn on_window_activated<Q: GitQueryCache + ?Sized>(&mut self, cache: &mut Q, now_ms: i64) {
        if self.stopped {
            return;
        }
        cache.reapply_active_observer_options(&|query| {
            matches_roots(&REPOSITORY_ROOTS, None, query) || query.root == PULL_REQUEST_ROOT
        });
        cache.refetch_active_stale_queries(&|query| matches_roots(&REPOSITORY_ROOTS, None, query));
        refresh_pull_request_if_stale(cache, None, now_ms);
    }

    /// The returned unsubscribe: clears a pending tool refresh and ignores later events.
    pub fn stop(&mut self) {
        self.stopped = true;
        self.tool_refresh_due = None;
        self.pending = PendingRefresh::default();
        self.tool_refresh_armed = false;
    }

    /// One channel event; unknown channels are ignored.
    pub fn handle<C: GitQueryClient>(
        &mut self,
        channel: &str,
        payload: &Value,
        client: &mut C,
        _now: &mut dyn FnMut() -> i64,
        github_paused: &mut dyn FnMut() -> bool,
    ) {
        let workspace = payload.get("workspaceId").and_then(Value::as_str).map(str::to_owned);
        match channel {
            "git:changed" => {
                let Some(workspace) = workspace else {
                    return;
                };
                client.invalidate(&REPOSITORY_ROOTS, Some(&workspace));
                if !github_paused() {
                    client.refetch_pull_request(Some(&workspace));
                }
            }
            "chats:settled" | "workspace:files-touched" => {
                if let Some(workspace) = workspace {
                    client.invalidate(&WORKING_TREE_ROOTS, Some(&workspace));
                }
            }
            "chat:tool" => {
                let phase = payload.get("phase").and_then(Value::as_str);
                if phase != Some("result") && phase != Some("error") {
                    return;
                }
                if self.tool_refresh_armed {
                    return;
                }
                self.tool_refresh_armed = true;
            }
            _ => {}
        }
    }

    /// The window became active: restart safety-net intervals and refresh repository reads.
    pub fn window_activated<C: GitQueryClient>(&mut self, client: &mut C, github_paused: &mut dyn FnMut() -> bool) {
        client.restart_safety_intervals();
        client.refetch(&REPOSITORY_ROOTS, None, true);
        if !github_paused() {
            client.refetch_pull_request(None);
        }
    }

    /// Flush an armed tool-result refresh once its 5 s window elapsed. Returns whether it refreshed.
    pub fn flush_tool_refresh<C: GitQueryClient>(&mut self, client: &mut C, now: &mut dyn FnMut() -> i64) -> bool {
        if !self.tool_refresh_armed {
            return false;
        }
        let now = now();
        if self.last_tool_refresh != i64::MIN && now < self.last_tool_refresh + TOOL_RESULT_REFRESH_MS {
            return false;
        }
        self.tool_refresh_armed = false;
        self.last_tool_refresh = now;
        client.invalidate(&WORKING_TREE_ROOTS, None);
        true
    }
}

/// Pull-request status is a GitHub API call: refresh it on change events only when its cached answer
/// is already stale, and never while GitHub has paused reads after a rate limit.
fn refresh_pull_request_if_stale<Q: GitQueryCache + ?Sized>(cache: &mut Q, workspace_id: Option<&str>, now_ms: i64) {
    cache.refetch_active_stale_queries(&|query| {
        query.root == PULL_REQUEST_ROOT
            && workspace_id.is_none_or(|id| query.workspace_id == Some(id))
            && github_paused_until(query.data, now_ms).is_none()
    });
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::*;

    type Calls<T> = Rc<RefCell<Vec<T>>>;

    #[derive(Default)]
    struct FakeClient {
        invalidated: Calls<(Vec<String>, Option<String>)>,
        refetched: Calls<(Vec<String>, Option<String>, bool)>,
        pull_requests: Rc<RefCell<Vec<Option<String>>>>,
        restarts: Rc<RefCell<u32>>,
    }

    impl GitQueryClient for FakeClient {
        fn invalidate(&mut self, roots: &[&str], workspace_id: Option<&str>) {
            self.invalidated
                .borrow_mut()
                .push((roots.iter().map(|root| (*root).to_owned()).collect(), workspace_id.map(str::to_owned)));
        }
        fn refetch(&mut self, roots: &[&str], workspace_id: Option<&str>, stale: bool) {
            self.refetched.borrow_mut().push((
                roots.iter().map(|root| (*root).to_owned()).collect(),
                workspace_id.map(str::to_owned),
                stale,
            ));
        }
        fn refetch_pull_request(&mut self, workspace_id: Option<&str>) {
            self.pull_requests.borrow_mut().push(workspace_id.map(str::to_owned));
        }
        fn restart_safety_intervals(&mut self) {
            *self.restarts.borrow_mut() += 1;
        }
    }

    fn event(sync: &mut GitQuerySync, client: &mut FakeClient, channel: &str, payload: Value) {
        sync.handle(channel, &payload, client, &mut || 0, &mut || false);
    }

    fn roots(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    #[test]
    fn a_repository_change_refreshes_that_workspaces_mounted_git_reads_only() {
        let mut sync = GitQuerySync::new();
        let mut client = FakeClient::default();
        event(&mut sync, &mut client, "git:changed", aiden_json::json!({ "workspaceId": "ws-1" }));
        let invalidated = client.invalidated.borrow().clone();
        assert_eq!(invalidated, vec![(roots(&REPOSITORY_ROOTS), Some("ws-1".to_owned()))]);
        assert_eq!(client.pull_requests.borrow().as_slice(), &[Some("ws-1".to_owned())]);
        event(&mut sync, &mut client, "git:changed", aiden_json::json!({}));
        assert_eq!(client.invalidated.borrow().len(), 1, "an event without a workspace changes nothing");
    }

    #[test]
    fn a_settled_chat_refreshes_working_tree_reads_but_not_remote_or_branch_reads() {
        let mut sync = GitQuerySync::new();
        let mut client = FakeClient::default();
        event(&mut sync, &mut client, "chats:settled", aiden_json::json!({ "workspaceId": "ws-2" }));
        let invalidated = client.invalidated.borrow().clone();
        assert_eq!(invalidated[0].0, roots(&WORKING_TREE_ROOTS));
        assert!(!invalidated[0].0.iter().any(|root| root == "gitBranches"));
        event(&mut sync, &mut client, "workspace:files-touched", aiden_json::json!({ "workspaceId": "ws-3" }));
        assert_eq!(client.invalidated.borrow()[1].1.as_deref(), Some("ws-3"));
    }

    #[test]
    fn a_burst_of_agent_tool_results_refreshes_working_tree_reads_at_most_once_per_window() {
        let mut sync = GitQuerySync::new();
        let mut client = FakeClient::default();
        event(&mut sync, &mut client, "chat:tool", aiden_json::json!({ "phase": "start" }));
        assert!(client.invalidated.borrow().is_empty(), "a start event is not a result");
        event(&mut sync, &mut client, "chat:tool", aiden_json::json!({ "phase": "result" }));
        event(&mut sync, &mut client, "chat:tool", aiden_json::json!({ "phase": "error" }));
        let mut clock = 0;
        assert!(sync.flush_tool_refresh(&mut client, &mut || clock));
        assert_eq!(client.invalidated.borrow().len(), 1);
        assert!(!sync.flush_tool_refresh(&mut client, &mut || clock), "the burst is already served");
        event(&mut sync, &mut client, "chat:tool", aiden_json::json!({ "phase": "result" }));
        clock = 1_000;
        assert!(!sync.flush_tool_refresh(&mut client, &mut || clock), "inside the 5 s window");
        clock = 5_000;
        assert!(sync.flush_tool_refresh(&mut client, &mut || clock));
        assert_eq!(client.invalidated.borrow().len(), 2);
    }

    #[test]
    fn activation_restarts_safety_intervals_and_refetches_repository_reads() {
        let mut sync = GitQuerySync::new();
        let mut client = FakeClient::default();
        sync.window_activated(&mut client, &mut || false);
        assert_eq!(*client.restarts.borrow(), 1);
        assert_eq!(client.refetched.borrow()[0].0, roots(&REPOSITORY_ROOTS));
        assert!(client.refetched.borrow()[0].2);
        assert_eq!(client.pull_requests.borrow().len(), 1);
        sync.window_activated(&mut client, &mut || true);
        assert_eq!(client.pull_requests.borrow().len(), 1, "a paused GitHub holds pull-request reads");
    }

    #[test]
    fn a_paused_github_holds_change_refreshes_until_it_ends() {
        let mut sync = GitQuerySync::new();
        let mut client = FakeClient::default();
        sync.handle("git:changed", &aiden_json::json!({ "workspaceId": "ws" }), &mut client, &mut || 0, &mut || true);
        assert!(client.pull_requests.borrow().is_empty());
        assert_eq!(client.invalidated.borrow().len(), 1, "repository reads still refresh");
    }
}
