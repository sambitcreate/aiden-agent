import assert from "node:assert/strict";
import test from "node:test";
import type { GitHubPullRequestCheckStatus } from "../types.js";
import {
  createWorkspacePullRequestPortWithDeps as createWorkspacePullRequestPort,
  type PullRequestPortDependencies,
} from "./pull-request-port-core.js";

function makeFixture(options?: {
  currentPrNumber?: number;
  currentRepo?: string;
  currentHeadSha?: string;
  checks?: Array<{ name: string; status: GitHubPullRequestCheckStatus; url?: string }>;
  threadRepo?: string;
  threadPrNumber?: number;
  threadAuthors?: Array<{ __typename: string; login: string }>;
  workflowRun?: {
    head_sha?: string;
    repository?: { full_name?: string };
    pull_requests?: Array<{ number?: number }>;
  };
}) {
  let prNumber = options?.currentPrNumber ?? 42;
  const repoFull = options?.currentRepo ?? "sambitcreate/aiden-agent";
  const [owner, name] = repoFull.split("/");
  const headSha = options?.currentHeadSha ?? "1111111111111111111111111111111111111111";
  let threadRepo = options?.threadRepo ?? repoFull;
  let threadPrNumber = options?.threadPrNumber ?? prNumber;
  let threadAuthors = options?.threadAuthors ?? [{ __typename: "Bot", login: "pullfrog[bot]" }];
  const mutations: string[] = [];

  const deps: PullRequestPortDependencies = {
    githubRepositories: {
      resolve: async () => ({
        ok: true as const,
        repository: {
          host: "github.com",
          owner: owner!,
          name: name!,
          remoteName: "origin",
          remoteUrl: `https://github.com/${repoFull}.git`,
          repository: repoFull,
        },
      }),
    },
    githubPullRequests: {
      currentPullRequest: async () => ({
        availability: "ready" as const,
        pullRequest: {
          number: prNumber,
          title: "Test PR",
          url: `https://github.com/${repoFull}/pull/${prNumber}`,
          state: "open" as const,
          isDraft: false,
          headBranch: "feat/test",
          baseBranch: "main",
          headSha,
          checks: options?.checks ?? [
            {
              name: "ci",
              status: "failure",
              url: `https://github.com/${repoFull}/actions/runs/555/job/999`,
            },
          ],
        },
      }),
      createPullRequest: async () => ({
        kind: "created" as const,
        pullRequest: {
          number: prNumber,
          title: "New PR",
          url: `https://github.com/${repoFull}/pull/${prNumber}`,
          state: "open" as const,
          isDraft: false,
          headBranch: "feat/test",
          baseBranch: "main",
          headSha,
          checks: [],
        },
      }),
    },
    githubApi: {
      graphql: async (req) => {
        if (req.operation === "pr.tool.read") {
          return {
            kind: "ok" as const,
            data: {
              repository: {
                pullRequest: {
                  id: "PR_node_42",
                  headRefOid: headSha,
                  reviewThreads: {
                    nodes: [
                      {
                        id: "PRRT_bot_1",
                        isResolved: false,
                        path: "main/index.ts",
                        line: 10,
                        comments: {
                          pageInfo: { hasNextPage: false },
                          nodes: threadAuthors.map((author) => ({
                            body: "Please check this",
                            author,
                          })),
                        },
                      },
                    ],
                  },
                },
              },
            },
          } as never;
        }
        if (req.operation === "pr.tool.thread_check") {
          return {
            kind: "ok" as const,
            data: {
              node: {
                __typename: "PullRequestReviewThread",
                pullRequest: {
                  number: threadPrNumber,
                  repository: { nameWithOwner: threadRepo },
                },
                comments: {
                  pageInfo: { hasNextPage: false },
                  nodes: threadAuthors.map((author) => ({ author })),
                },
              },
            },
          } as never;
        }
        if (req.operation === "pr.tool.auto_merge_check") {
          return {
            kind: "ok" as const,
            data: {
              repository: {
                pullRequest: { id: "PR_node_42", headRefOid: headSha },
              },
            },
          } as never;
        }
        mutations.push(req.operation);
        return { kind: "ok" as const, data: {} } as never;
      },
      rest: async (req) => {
        if (req.operation === "pr.tool.rerun_verify") {
          return {
            kind: "ok" as const,
            data: options?.workflowRun ?? {
              head_sha: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
              repository: { full_name: repoFull },
              pull_requests: [{ number: 999 }],
            },
          } as never;
        }
        mutations.push(`${req.operation}:${req.path}`);
        return { kind: "ok" as const, data: { merged: true, message: "Merged" } } as never;
      },
    },
  };

  return {
    port: createWorkspacePullRequestPort("/tmp/repo", deps),
    mutations,
    setThreadAuthors: (next: Array<{ __typename: string; login: string }>) => {
      threadAuthors = next;
    },
    setThreadTarget: (nextRepo: string, nextPrNumber: number) => {
      threadRepo = nextRepo;
      threadPrNumber = nextPrNumber;
    },
    setCurrentPrNumber: (next: number) => {
      prNumber = next;
    },
  };
}

test("pull-request-port-main revalidates bot-only threads live (no stale cache) and blocks cross-PR/cross-repo IDOR", async () => {
  const f = makeFixture();

  // First read sees PRRT_bot_1 as bot-only.
  const current = await f.port.readCurrent();
  assert.equal(current.reviewThreads?.[0]?.isBotAuthor, true);

  // Before mutation, a human replies to PRRT_bot_1: must NOT trust stale bot-only state!
  f.setThreadAuthors([
    { __typename: "Bot", login: "pullfrog[bot]" },
    { __typename: "User", login: "sambit" },
  ]);
  await assert.rejects(
    f.port.replyToThread({ threadId: "PRRT_bot_1", body: "Fixed", allowHumanThread: false }),
    /human participation/u,
  );
  await assert.rejects(
    f.port.resolveThread({ threadId: "PRRT_bot_1", allowHumanThread: false }),
    /human participation/u,
  );
  assert.equal(f.mutations.length, 0);

  // Cross-PR IDOR: thread belongs to PR #999 in same repo while current branch is PR #42.
  f.setThreadAuthors([{ __typename: "Bot", login: "pullfrog[bot]" }]);
  f.setThreadTarget("sambitcreate/aiden-agent", 999);
  await assert.rejects(
    f.port.resolveThread({ threadId: "PRRT_other_pr", allowHumanThread: true }),
    /does not belong to current pull request #42/u,
  );

  // Cross-repo IDOR: thread belongs to another repository.
  f.setThreadTarget("evil/other-repo", 42);
  await assert.rejects(
    f.port.replyToThread({ threadId: "PRRT_other_repo", body: "hi", allowHumanThread: true }),
    /does not belong to repository/u,
  );

  // Matching repo + PR + bot-only succeeds cleanly.
  f.setThreadTarget("sambitcreate/aiden-agent", 42);
  const resolved = await f.port.resolveThread({ threadId: "PRRT_bot_1", allowHumanThread: false });
  assert.equal(resolved.resolved, true);
  assert.deepEqual(f.mutations, ["pr.tool.resolve_thread"]);
});

test("pull-request-port-main binds mergePullRequest and rerunFailedJobs strictly to current branch PR", async () => {
  const f = makeFixture({ currentPrNumber: 42 });

  // Attempting to merge a different PR number is blocked.
  await assert.rejects(
    f.port.mergePullRequest({
      pullNumber: 99,
      expectedHeadSha: "1111111111111111111111111111111111111111",
      method: "squash",
      autoMerge: false,
    }),
    /does not match the current branch's pull request #42/u,
  );

  // Attempting to rerun a workflow run from another PR is blocked.
  await assert.rejects(f.port.rerunFailedJobs(777), /does not belong to current pull request #42/u);
  assert.equal(f.mutations.length, 0);

  // Rerunning a runId present on current PR's checks succeeds.
  const rerun = await f.port.rerunFailedJobs(555);
  assert.equal(rerun.requested, true);
  assert.equal(f.mutations.length, 1);

  // Merging the exact current branch PR succeeds.
  const merged = await f.port.mergePullRequest({
    pullNumber: 42,
    expectedHeadSha: "1111111111111111111111111111111111111111",
    method: "squash",
    autoMerge: false,
  });
  assert.equal(merged.merged, true);
});
