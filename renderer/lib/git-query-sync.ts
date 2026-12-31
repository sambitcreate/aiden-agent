// Keeps Git display queries fresh from push events instead of fast polling:
// - `git:changed` (main watches HEAD, index, refs) for repository changes;
// - agent tool results, `workspace:files-touched` (any window's or phone's
//   turn) and `chats:settled` for working-tree edits;
// - window re-activation for edits made in other apps.
// Queries keep a slow safety-net interval while the window is active.

import type { Query, QueryClient } from "@tanstack/react-query";
import { queryKeys } from "./queries";
import { githubPausedUntil } from "./github-pause";
import { subscribeWindowActivated } from "./window-activity";

type Subscribe = (channel: string, handler: (payload: unknown) => void) => () => void;

const root = (key: readonly unknown[]) => key[0] as string;
const WORKING_TREE_ROOTS = new Set([
  root(queryKeys.git(undefined)),
  root(queryKeys.gitReview(undefined)),
  root(queryKeys.gitComparisons(undefined)),
]);
const REPOSITORY_ROOTS = new Set([
  ...WORKING_TREE_ROOTS,
  root(queryKeys.gitPushCapability(undefined)),
  root(queryKeys.gitBranches(undefined)),
  root(queryKeys.gitWorktrees(undefined)),
]);
const PULL_REQUEST_ROOT = root(queryKeys.gitPullRequestStatus(undefined));
/** Agent tools can run in quick succession; refresh working-tree state at most this often. */
export const TOOL_RESULT_REFRESH_MS = 5_000;

/**
 * Built-in tools guaranteed never to mutate files in the workspace folder.
 * Legacy short names (`edit`, `write`, `bash`), mutating tools, and unknown /
 * MCP tools stay out of this set so working-tree queries stay conservative.
 */
const READ_ONLY_BUILT_IN_TOOLS = new Set([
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
]);

function workspaceOf(payload: unknown): string | undefined {
  const id =
    payload && typeof payload === "object"
      ? (payload as { workspaceId?: unknown }).workspaceId
      : undefined;
  return typeof id === "string" && id ? id : undefined;
}

function matches(roots: ReadonlySet<string>, workspaceId?: string) {
  return (query: Query) => {
    const [root, id] = query.queryKey;
    return (
      typeof root === "string" &&
      roots.has(root) &&
      (workspaceId === undefined || id === workspaceId)
    );
  };
}

export function subscribeGitQuerySync(
  queryClient: QueryClient,
  subscribe: Subscribe,
  options: { onWindowActivated?: (listener: () => void) => () => void; now?: () => number } = {},
): () => void {
  const now = options.now ?? Date.now;
  const onWindowActivated = options.onWindowActivated ?? subscribeWindowActivated;
  let lastToolRefresh = Number.NEGATIVE_INFINITY;
  let pendingToolRefresh: ReturnType<typeof setTimeout> | undefined;
  let pendingRefreshAll = false;
  const pendingRefreshWorkspaces = new Set<string>();

  const refreshWorkingTree = (workspaceId?: string) => {
    void queryClient.invalidateQueries({ predicate: matches(WORKING_TREE_ROOTS, workspaceId) });
  };
  const flushToolRefresh = () => {
    pendingToolRefresh = undefined;
    lastToolRefresh = now();
    if (pendingRefreshAll) {
      pendingRefreshAll = false;
      pendingRefreshWorkspaces.clear();
      // Tool events carry no workspace; only mounted (active) queries refetch.
      refreshWorkingTree();
      return;
    }
    const workspaces = [...pendingRefreshWorkspaces];
    pendingRefreshWorkspaces.clear();
    for (const id of workspaces) refreshWorkingTree(id);
  };
  const scheduleToolRefresh = (workspaceId?: string) => {
    if (workspaceId === undefined) pendingRefreshAll = true;
    else pendingRefreshWorkspaces.add(workspaceId);
    if (pendingToolRefresh) return;
    const wait = Math.max(0, lastToolRefresh + TOOL_RESULT_REFRESH_MS - now());
    pendingToolRefresh = setTimeout(flushToolRefresh, wait);
  };
  // Pull-request status is a GitHub API call: refresh it on change events
  // only when its cached answer is already stale, and never while GitHub has
  // paused reads after a rate limit.
  const refreshPullRequestIfStale = (workspaceId?: string) => {
    void queryClient.refetchQueries({
      predicate: (query) =>
        query.queryKey[0] === PULL_REQUEST_ROOT &&
        (workspaceId === undefined || query.queryKey[1] === workspaceId) &&
        githubPausedUntil(query.state.data, now()) === undefined,
      type: "active",
      stale: true,
    });
  };

  const unsubscribers = [
    subscribe("git:changed", (payload) => {
      const workspaceId = workspaceOf(payload);
      if (!workspaceId) return;
      void queryClient.invalidateQueries({ predicate: matches(REPOSITORY_ROOTS, workspaceId) });
      refreshPullRequestIfStale(workspaceId);
    }),
    subscribe("chats:settled", (payload) => {
      const workspaceId = workspaceOf(payload);
      if (workspaceId) refreshWorkingTree(workspaceId);
    }),
    subscribe("workspace:files-touched", (payload) => {
      const workspaceId = workspaceOf(payload);
      if (!workspaceId) return;
      const wait = Math.max(0, lastToolRefresh + TOOL_RESULT_REFRESH_MS - now());
      if (!pendingToolRefresh && wait === 0) {
        lastToolRefresh = now();
        refreshWorkingTree(workspaceId);
        return;
      }
      scheduleToolRefresh(workspaceId);
    }),
    subscribe("chat:tool", (payload) => {
      if (!payload || typeof payload !== "object") return;
      const { phase, toolName } = payload as { phase?: unknown; toolName?: unknown };
      if (phase !== "result" && phase !== "error") return;
      if (typeof toolName === "string" && READ_ONLY_BUILT_IN_TOOLS.has(toolName)) return;
      scheduleToolRefresh();
    }),
    onWindowActivated(() => {
      const gitQuery = (query: Query) =>
        matches(REPOSITORY_ROOTS)(query) || query.queryKey[0] === PULL_REQUEST_ROOT;
      // Safety-net intervals were switched off while inactive; re-evaluating
      // each observer's options restarts them without a fetch.
      for (const query of queryClient
        .getQueryCache()
        .findAll({ predicate: gitQuery, type: "active" })) {
        for (const observer of query.observers) observer.setOptions(observer.options);
      }
      void queryClient.refetchQueries({
        predicate: matches(REPOSITORY_ROOTS),
        type: "active",
        stale: true,
      });
      refreshPullRequestIfStale();
    }),
  ];
  return () => {
    if (pendingToolRefresh) clearTimeout(pendingToolRefresh);
    pendingToolRefresh = undefined;
    pendingRefreshAll = false;
    pendingRefreshWorkspaces.clear();
    for (const unsubscribe of unsubscribers) unsubscribe();
  };
}
