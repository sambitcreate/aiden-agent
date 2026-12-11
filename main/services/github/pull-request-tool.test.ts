import assert from "node:assert/strict";
import test from "node:test";
import { createPullRequestTool, pullRequestToolRequiresApproval } from "./pull-request-tool.js";

const VALID_SHA = "0123456789abcdef0123456789abcdef01234567";

test("pull_request enforces C1/C2 approval tiers, 40-char head SHA pinning, read-only guard, and taint", async () => {
  assert.equal(pullRequestToolRequiresApproval({ action: "read" }), false);
  assert.equal(pullRequestToolRequiresApproval({ action: "checks" }), false);
  assert.equal(pullRequestToolRequiresApproval({ action: "job_logs" }), false);
  assert.equal(pullRequestToolRequiresApproval({ action: "rerun_failed" }), "mutate");
  assert.equal(
    pullRequestToolRequiresApproval({ action: "reply_thread", isHumanThread: false }),
    "mutate",
  );
  assert.equal(
    pullRequestToolRequiresApproval({ action: "reply_thread", isHumanThread: true }),
    "explicit",
  );
  assert.equal(pullRequestToolRequiresApproval({ action: "merge" }), "explicit");
  assert.equal(pullRequestToolRequiresApproval({ action: "enable_auto_merge" }), "explicit");

  const mergedCalls: Array<{ pullNumber: number; expectedHeadSha: string; autoMerge?: boolean }> =
    [];
  const port = {
    readCurrent: async () => ({
      number: 42,
      title: "Ship Wave 3",
      url: "https://github.com/acme/app/pull/42",
      state: "OPEN",
      isDraft: false,
      headRefName: "wave-3",
      baseRefName: "main",
      headSha: VALID_SHA,
      checks: [{ name: "CI", status: "failure", jobId: 101, runId: 202 }],
    }),
    readJobLogs: async (jobId: number) => ({ jobId, logTail: "x".repeat(20_000) }),
    rerunFailedJobs: async (runId: number) => ({ runId, requested: true }),
    createPullRequest: async () => ({
      number: 43,
      url: "https://github.com/acme/app/pull/43",
      title: "New",
    }),
    replyToThread: async ({ threadId }: { threadId: string }) => ({ threadId, replied: true }),
    resolveThread: async ({ threadId }: { threadId: string }) => ({ threadId, resolved: true }),
    mergePullRequest: async (input: {
      pullNumber: number;
      expectedHeadSha: string;
      method: "merge" | "squash" | "rebase";
      autoMerge?: boolean;
    }) => {
      mergedCalls.push(input);
      return { merged: !input.autoMerge, autoMergeEnabled: input.autoMerge, message: "ok" };
    },
  };

  // Read-only workspace cannot mutate GitHub.
  const readOnlyTool = createPullRequestTool({ canMutate: false, unattended: false, port });
  await assert.rejects(
    readOnlyTool.execute("pr-ro", { action: "rerun_failed", runId: 202 }, undefined, undefined),
    /read-only/u,
  );

  // Unattended turns are strictly blocked from merging or replying to human threads.
  const unattendedTool = createPullRequestTool({ canMutate: true, unattended: true, port });
  await assert.rejects(
    unattendedTool.execute(
      "pr1",
      { action: "merge", pullNumber: 42, expectedHeadSha: VALID_SHA },
      undefined,
      undefined,
    ),
    /explicit human approval/u,
  );
  await assert.rejects(
    unattendedTool.execute(
      "pr2",
      { action: "reply_thread", threadId: "t1", body: "hi", isHumanThread: true },
      undefined,
      undefined,
    ),
    /not allowed unattended/u,
  );

  // Interactive tool tags outputs as outside content (`details: { outside: true }`), truncates logs, and enforces 40-char SHA.
  const interactiveTool = createPullRequestTool({ canMutate: true, unattended: false, port });
  const logsResult = await interactiveTool.execute(
    "pr3",
    { action: "job_logs", jobId: 101 },
    undefined,
    undefined,
  );
  assert.deepEqual(logsResult.details, { outside: true });
  const logsOut = JSON.parse((logsResult.content[0] as { text: string }).text);
  assert.equal(logsOut.source, "github_external_untrusted");
  assert.equal(logsOut.truncated, true);
  assert.equal(logsOut.logTail.length, 14_000);

  // Short 12-char SHA is rejected (must be full 40-char SHA).
  await assert.rejects(
    interactiveTool.execute(
      "pr4",
      { action: "merge", pullNumber: 42, expectedHeadSha: "0123456789ab" },
      undefined,
      undefined,
    ),
    /full 40-character expectedHeadSha/u,
  );

  await interactiveTool.execute(
    "pr5",
    { action: "enable_auto_merge", pullNumber: 42, expectedHeadSha: VALID_SHA },
    undefined,
    undefined,
  );
  assert.equal(mergedCalls.length, 1);
  assert.equal(mergedCalls[0].autoMerge, true);
});
