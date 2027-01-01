//! port-of: renderer/lib/git-query-sync.test.ts
//!
//! The TS suite drives `subscribeGitQuerySync` against a real TanStack `QueryClient` with mocked
//! timers. Here [`Cache`] is the same subset of TanStack's semantics the suite relies on: a query
//! is stale once `staleTime` passed or it was invalidated; `invalidateQueries` refetches active
//! (observed) queries; `refetchQueries({ type: "active", stale: true })` refetches active stale
//! ones; each fetch re-evaluates the observer's `refetchInterval` and restarts it from that moment
//! (off when it evaluates to `false`); `observer.setOptions` restarts the interval only when its
//! value changed. The refetch intervals themselves are the real `queries.ts` rules
//! ([`git_safety_poll`], [`pull_request_poll_interval`], [`keep_pull_request_while_paused`]).

use aiden_json::{Value, json};
use aiden_worktrees::git_query_sync::{
    GIT_SAFETY_POLL_MS, GitQueryCache, GitQueryPredicate, GitQueryRef, GitQuerySync, PULL_REQUEST_STALE_MS,
    TOOL_RESULT_REFRESH_MS, git_safety_poll, keep_pull_request_while_paused, pull_request_poll_interval,
};

/// The `refetchInterval` option of a mounted read.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Interval {
    Off,
    /// `gitSafetyPoll(true)`.
    Safety,
    /// `gitPullRequestStatusQueryOptions(…).refetchInterval`.
    PullRequest,
}

type QueryFn = Box<dyn FnMut(u32) -> Value>;

struct Query {
    key: Vec<String>,
    stale_time: i64,
    interval: Interval,
    keep_pull_request: bool,
    query_fn: QueryFn,
    reads: u32,
    data: Option<Value>,
    updated_at: Option<i64>,
    invalidated: bool,
    current_interval: Option<i64>,
    next_poll: Option<i64>,
}

struct Cache {
    now: i64,
    /// `document.hasFocus()`; the document is always visible in these tests.
    focused: bool,
    queries: Vec<Query>,
}

impl Cache {
    fn window_active(&self) -> bool {
        self.focused
    }

    fn compute_interval(&self, index: usize) -> Option<i64> {
        let query = &self.queries[index];
        match query.interval {
            Interval::Off => None,
            Interval::Safety => git_safety_poll(true, self.window_active()),
            Interval::PullRequest => {
                pull_request_poll_interval(true, query.data.as_ref(), self.now, self.window_active())
            }
        }
    }

    fn restart_interval(&mut self, index: usize, interval: Option<i64>) {
        let now = self.now;
        let query = &mut self.queries[index];
        query.current_interval = interval;
        query.next_poll = interval.map(|interval| now + interval);
    }

    fn fetch(&mut self, index: usize) {
        let now = self.now;
        let query = &mut self.queries[index];
        query.reads += 1;
        let next = (query.query_fn)(query.reads);
        query.data = Some(if query.keep_pull_request {
            keep_pull_request_while_paused(query.data.as_ref(), next)
        } else {
            next
        });
        query.updated_at = Some(now);
        query.invalidated = false;
        let interval = self.compute_interval(index);
        self.restart_interval(index, interval);
    }

    fn stale(&self, index: usize) -> bool {
        let query = &self.queries[index];
        query.invalidated || query.updated_at.is_none_or(|at| self.now >= at + query.stale_time)
    }

    fn matching(&self, predicate: GitQueryPredicate<'_>) -> Vec<usize> {
        (0..self.queries.len())
            .filter(|index| {
                let query = &self.queries[*index];
                predicate(&GitQueryRef {
                    root: &query.key[0],
                    workspace_id: query.key.get(1).map(String::as_str),
                    data: query.data.as_ref(),
                })
            })
            .collect()
    }

    fn mount(&mut self, key: &[&str], stale_time: i64, interval: Interval, query_fn: Option<QueryFn>) -> usize {
        self.queries.push(Query {
            key: key.iter().map(|part| (*part).to_owned()).collect(),
            stale_time,
            interval,
            keep_pull_request: interval == Interval::PullRequest,
            query_fn: query_fn.unwrap_or_else(|| Box::new(|reads| json!(reads))),
            reads: 0,
            data: None,
            updated_at: None,
            invalidated: false,
            current_interval: None,
            next_poll: None,
        });
        let index = self.queries.len() - 1;
        self.fetch(index);
        index
    }
}

impl GitQueryCache for Cache {
    fn invalidate_queries(&mut self, predicate: GitQueryPredicate<'_>) {
        for index in self.matching(predicate) {
            self.queries[index].invalidated = true;
            self.fetch(index);
        }
    }

    fn refetch_active_stale_queries(&mut self, predicate: GitQueryPredicate<'_>) {
        for index in self.matching(predicate) {
            if self.stale(index) {
                self.fetch(index);
            }
        }
    }

    fn reapply_active_observer_options(&mut self, predicate: GitQueryPredicate<'_>) {
        for index in self.matching(predicate) {
            let interval = self.compute_interval(index);
            if interval != self.queries[index].current_interval {
                self.restart_interval(index, interval);
            }
        }
    }
}

struct Harness {
    cache: Cache,
    sync: GitQuerySync,
}

impl Harness {
    fn new() -> Self {
        Self { cache: Cache { now: 0, focused: true, queries: Vec::new() }, sync: GitQuerySync::new() }
    }

    fn mount(&mut self, key: &[&str]) -> usize {
        self.cache.mount(key, 5_000, Interval::Off, None)
    }

    fn reads(&self, index: usize) -> u32 {
        self.cache.queries[index].reads
    }

    fn emit(&mut self, channel: &str, payload: Value) {
        let now = self.cache.now;
        self.sync.on_event(channel, &payload, &mut self.cache, now);
    }

    fn activate(&mut self) {
        let now = self.cache.now;
        self.sync.on_window_activated(&mut self.cache, now);
    }

    /// `t.mock.timers.tick(ms)`: runs every timer due up to `now + ms`, in order.
    fn tick(&mut self, ms: i64) {
        let target = self.cache.now + ms;
        loop {
            let poll = self
                .cache
                .queries
                .iter()
                .enumerate()
                .filter_map(|(index, query)| query.next_poll.map(|at| (at, index)))
                .filter(|(at, _)| *at <= target)
                .min();
            let tool = self.sync.tool_refresh_due_at().filter(|at| *at <= target);
            match (poll, tool) {
                (Some((at, index)), tool) if tool.is_none_or(|tool| at < tool) => {
                    self.cache.now = at;
                    self.cache.fetch(index);
                }
                (_, Some(at)) => {
                    self.cache.now = at;
                    self.sync.fire_tool_refresh(&mut self.cache, at);
                }
                _ => break,
            }
        }
        self.cache.now = target;
    }

    fn minute(&mut self, n: u32) {
        for _ in 0..n {
            self.tick(60_000);
        }
    }
}

/// ts: a repository change refreshes that workspace's mounted Git reads only
#[test]
fn a_repository_change_refreshes_that_workspaces_mounted_git_reads_only() {
    let mut h = Harness::new();
    let info = h.mount(&["git", "ws-1"]);
    let review = h.mount(&["git-review", "ws-1"]);
    let push = h.mount(&["git-push-capability", "ws-1"]);
    let branches = h.mount(&["gitBranches", "ws-1"]);
    let comparison = h.mount(&["git-comparison", "ws-1", "origin/main"]);
    let pull_request = h.cache.mount(&["git-pull-request-status", "ws-1"], 60_000, Interval::Off, None);
    let other_info = h.mount(&["git", "ws-2"]);
    let unrelated = h.mount(&["chats"]);

    h.emit("git:changed", json!({ "workspaceId": "ws-1", "generation": 1 }));
    assert_eq!(
        [h.reads(info), h.reads(review), h.reads(push), h.reads(branches), h.reads(comparison)],
        [2, 2, 2, 2, 2]
    );
    assert_eq!(h.reads(other_info), 1);
    assert_eq!(h.reads(unrelated), 1);
    // A fresh pull-request answer is not re-requested from GitHub on every index write.
    assert_eq!(h.reads(pull_request), 1);

    h.emit("git:changed", json!({ "generation": 2 }));
    assert_eq!(h.reads(info), 2, "a payload without a workspace is ignored");
}

/// ts: a settled chat refreshes working-tree reads but not remote or branch reads
#[test]
fn a_settled_chat_refreshes_working_tree_reads_but_not_remote_or_branch_reads() {
    let mut h = Harness::new();
    let info = h.mount(&["git", "ws-1"]);
    let review = h.mount(&["git-review", "ws-1"]);
    let push = h.mount(&["git-push-capability", "ws-1"]);
    let branches = h.mount(&["gitBranches", "ws-1"]);
    h.emit("chats:settled", json!({ "chatId": "c", "workspaceId": "ws-1" }));
    assert_eq!([h.reads(info), h.reads(review), h.reads(push), h.reads(branches)], [2, 2, 1, 1]);
}

/// ts: files touched by a turn this window didn't start refresh that workspace's working-tree reads
#[test]
fn files_touched_by_a_turn_this_window_didnt_start_refresh_that_workspaces_working_tree_reads() {
    let mut h = Harness::new();
    let info = h.mount(&["git", "ws-1"]);
    let review = h.mount(&["git-review", "ws-1"]);
    let branches = h.mount(&["gitBranches", "ws-1"]);
    let other_info = h.mount(&["git", "ws-2"]);
    h.emit("workspace:files-touched", json!({ "workspaceId": "ws-1" }));
    assert_eq!([h.reads(info), h.reads(review), h.reads(branches), h.reads(other_info)], [2, 2, 1, 1]);
}

/// ts: a burst of agent tool results refreshes working-tree reads at most once per window
#[test]
fn a_burst_of_agent_tool_results_refreshes_working_tree_reads_at_most_once_per_window() {
    let mut h = Harness::new();
    let review = h.mount(&["git-review", "ws-1"]);

    h.emit("chat:tool", json!({ "streamId": "s", "phase": "start", "toolName": "edit" }));
    h.tick(0);
    assert_eq!(h.reads(review), 1, "tool starts do not change files yet");

    for _ in 0..3 {
        h.emit("chat:tool", json!({ "streamId": "s", "phase": "result", "toolName": "edit" }));
    }
    h.tick(0);
    assert_eq!(h.reads(review), 2);

    h.emit("chat:tool", json!({ "streamId": "s", "phase": "result", "toolName": "write" }));
    h.emit("chat:tool", json!({ "streamId": "s", "phase": "error", "toolName": "bash" }));
    h.tick(TOOL_RESULT_REFRESH_MS - 1);
    assert_eq!(h.reads(review), 2);
    h.tick(1);
    assert_eq!(h.reads(review), 3, "results inside the window are coalesced into one trailing refresh");
}

/// ts: read-only built-in tools skip working-tree refreshes while unknown/MCP and legacy names stay conservative
#[test]
fn read_only_built_in_tools_skip_working_tree_refreshes_while_unknown_mcp_and_legacy_names_stay_conservative() {
    let mut h = Harness::new();
    let review = h.mount(&["git-review", "ws-1"]);
    let read_only = [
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
    ];
    for tool in read_only {
        h.emit("chat:tool", json!({ "streamId": "s", "phase": "result", "toolName": tool }));
        h.emit("chat:tool", json!({ "streamId": "s", "phase": "error", "toolName": tool }));
    }
    h.tick(TOOL_RESULT_REFRESH_MS);
    assert_eq!(h.reads(review), 1, "read-only built-in tools do not refresh Git queries");

    h.emit("chat:tool", json!({ "streamId": "s", "phase": "result", "toolName": "github__create_issue" }));
    h.tick(0);
    assert_eq!(h.reads(review), 2, "unknown/MCP tools still trigger working-tree refresh");

    h.tick(TOOL_RESULT_REFRESH_MS);
    h.emit("chat:tool", json!({ "streamId": "s", "phase": "result" }));
    h.tick(0);
    assert_eq!(h.reads(review), 3, "missing tool names stay conservative");
}

/// ts: workspace:files-touched coalesces with pendingToolRefresh so writes do not double-invalidate 750 ms apart
#[test]
fn workspace_files_touched_coalesces_with_a_pending_tool_refresh_so_writes_do_not_double_invalidate() {
    let mut h = Harness::new();
    let review = h.mount(&["git-review", "ws-1"]);
    let other_review = h.mount(&["git-review", "ws-2"]);

    h.emit("chat:tool", json!({ "streamId": "s", "phase": "result", "toolName": "write_file" }));
    h.tick(0);
    assert_eq!([h.reads(review), h.reads(other_review)], [2, 2]);

    // 750 ms later, workspace:files-touched arrives for that same write.
    h.tick(750);
    h.emit("workspace:files-touched", json!({ "workspaceId": "ws-1" }));
    assert_eq!(h.reads(review), 2, "must not invalidate a second time 750 ms after chat:tool");

    // Another write runs inside the same window and shares the pending trailing timer.
    h.emit("chat:tool", json!({ "streamId": "s", "phase": "result", "toolName": "edit_file" }));
    h.tick(TOOL_RESULT_REFRESH_MS - 751);
    assert_eq!(h.reads(review), 2);
    h.tick(1);
    assert_eq!([h.reads(review), h.reads(other_review)], [3, 3], "one trailing refresh for both");

    // Rust-only: a touch alone reads its own workspace again, now or when the window is over.
    h.tick(1_000);
    h.emit("workspace:files-touched", json!({ "workspaceId": "ws-1" }));
    h.tick(TOOL_RESULT_REFRESH_MS);
    assert_eq!([h.reads(review), h.reads(other_review)], [4, 3]);
}

/// ts: safety-net polling stops while the window is inactive and resumes when it is activated
#[test]
fn safety_net_polling_stops_while_the_window_is_inactive_and_resumes_when_it_is_activated() {
    let mut h = Harness::new();
    let info = h.cache.mount(&["git", "ws-1"], 5_000, Interval::Safety, None);
    h.tick(GIT_SAFETY_POLL_MS);
    assert_eq!(h.reads(info), 2, "polls while the window is active");

    h.cache.focused = false;
    // The tick already scheduled still lands once; afterwards the interval is off.
    for _ in 0..5 {
        h.tick(GIT_SAFETY_POLL_MS);
    }
    assert_eq!(h.reads(info), 3);

    h.cache.focused = true;
    h.activate();
    assert_eq!(h.reads(info), 4, "activation refreshes the stale read");
    h.tick(GIT_SAFETY_POLL_MS);
    assert_eq!(h.reads(info), 5, "and restarts the safety-net interval");

    // An event-driven read while inactive leaves fresh data and no interval.
    h.cache.focused = false;
    h.emit("chats:settled", json!({ "chatId": "c", "workspaceId": "ws-1" }));
    assert_eq!(h.reads(info), 6);
    h.cache.focused = true;
    h.activate();
    assert_eq!(h.reads(info), 6, "fresh data is not re-read on activation");
    h.tick(GIT_SAFETY_POLL_MS);
    assert_eq!(h.reads(info), 7, "but polling still resumes");
}

/// ts: pull-request status polls GitHub every five minutes and repository changes refresh it at most once a minute
#[test]
fn pull_request_status_polls_github_every_five_minutes_and_repository_changes_refresh_it_at_most_once_a_minute() {
    let mut h = Harness::new();
    let status =
        h.cache.mount(&["git-pull-request-status", "ws-1"], PULL_REQUEST_STALE_MS, Interval::PullRequest, None);

    h.minute(4);
    assert_eq!(h.reads(status), 1, "no GitHub call in the first four idle minutes");
    h.minute(1);
    assert_eq!(h.reads(status), 2, "the five-minute safety poll");

    h.emit("git:changed", json!({ "workspaceId": "ws-1", "generation": 1 }));
    assert_eq!(h.reads(status), 2, "a change right after a fresh answer does not call GitHub again");
    h.minute(1);
    h.tick(1_000);
    h.emit("git:changed", json!({ "workspaceId": "ws-1", "generation": 2 }));
    assert_eq!(h.reads(status), 3, "a change once the answer is a minute old refreshes it");
}

/// ts: a GitHub rate-limit pause holds pull-request polls and change refreshes until it ends
#[test]
fn a_github_rate_limit_pause_holds_pull_request_polls_and_change_refreshes_until_it_ends() {
    let mut h = Harness::new();
    let start = h.cache.now;
    let pull_request = json!({
        "number": 7, "title": "Change", "url": "https://github.com/acme/app/pull/7", "state": "open",
        "headBranch": "a", "baseBranch": "main", "checks": [],
    });
    let retry_at = start + 20 * 60_000;
    let query_fn: QueryFn = Box::new(move |calls| {
        if calls == 2 {
            json!({ "availability": "rate-limited", "retryAt": retry_at, "message": "paused" })
        } else {
            json!({ "availability": "ready", "pullRequest": pull_request.clone() })
        }
    });
    let status = h.cache.mount(
        &["git-pull-request-status", "ws-1"],
        PULL_REQUEST_STALE_MS,
        Interval::PullRequest,
        Some(query_fn),
    );
    let calls = |h: &Harness| h.reads(status);

    h.minute(5);
    assert_eq!(calls(&h), 2, "the five-minute poll hit the rate limit");
    let paused = h.cache.queries[status].data.clone().unwrap();
    assert_eq!(paused.get("availability").and_then(Value::as_str), Some("rate-limited"));
    assert_eq!(
        paused.get("pullRequest").and_then(|pr| pr.get("number")).and_then(Value::as_f64),
        Some(7.0),
        "the last pull request stays visible"
    );

    h.minute(2);
    h.emit("git:changed", json!({ "workspaceId": "ws-1", "generation": 1 }));
    h.activate();
    h.minute(12);
    assert_eq!(calls(&h), 2, "no change event, activation or poll asks GitHub during the pause");

    h.minute(2);
    assert_eq!(calls(&h), 3, "polling resumes once the pause is over");
}
