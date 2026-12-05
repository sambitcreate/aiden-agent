import assert from "node:assert/strict";
import test from "node:test";
import {
  MAX_SUBAGENT_MANAGEMENT_WAIT_MS,
  parseSubagentManagementRequestV2,
} from "./management-v2.js";

test("management V2 accepts only exact action-specific envelopes", () => {
  assert.deepEqual(
    parseSubagentManagementRequestV2({ version: 2, action: "stop", runId: "run-1" }),
    { version: 2, action: "stop", runId: "run-1" },
  );
  assert.deepEqual(
    parseSubagentManagementRequestV2({
      version: 2,
      action: "wait",
      runId: "run-1",
      timeoutMs: MAX_SUBAGENT_MANAGEMENT_WAIT_MS,
    }),
    {
      version: 2,
      action: "wait",
      runId: "run-1",
      timeoutMs: MAX_SUBAGENT_MANAGEMENT_WAIT_MS,
    },
  );
  assert.deepEqual(
    parseSubagentManagementRequestV2({
      version: 2,
      action: "steer",
      runId: "run-1",
      instruction: "Recheck the cancellation path.",
    }),
    {
      version: 2,
      action: "steer",
      runId: "run-1",
      instruction: "Recheck the cancellation path.",
    },
  );
  assert.throws(
    () =>
      parseSubagentManagementRequestV2({
        version: 2,
        action: "stop",
        runId: "run-1",
        reason: "extra",
      }),
    /fields/u,
  );
  assert.throws(
    () =>
      parseSubagentManagementRequestV2({
        version: 2,
        action: "wait",
        runId: "run-1",
        timeoutMs: MAX_SUBAGENT_MANAGEMENT_WAIT_MS + 1,
      }),
    /fields/u,
  );
  assert.throws(
    () =>
      parseSubagentManagementRequestV2({
        version: 2,
        action: "steer",
        runId: "run-1",
        instruction: "\0",
      }),
    /instruction/u,
  );
  assert.deepEqual(
    parseSubagentManagementRequestV2({
      version: 2,
      action: "resume",
      runId: "run-1",
      instruction: "Continue from the migration step.",
    }),
    {
      version: 2,
      action: "resume",
      runId: "run-1",
      instruction: "Continue from the migration step.",
    },
  );
  assert.deepEqual(
    parseSubagentManagementRequestV2({ version: 2, action: "detach", runId: "run-1" }),
    { version: 2, action: "detach", runId: "run-1" },
  );
  assert.deepEqual(
    parseSubagentManagementRequestV2({
      version: 2,
      action: "discard_worktree",
      runId: "run-1",
      confirmed: true,
    }),
    { version: 2, action: "discard_worktree", runId: "run-1", confirmed: true },
  );
  assert.throws(
    () =>
      parseSubagentManagementRequestV2({
        version: 2,
        action: "discard_worktree",
        runId: "run-1",
        confirmed: false,
      }),
    /fields/u,
  );
  assert.throws(
    () =>
      parseSubagentManagementRequestV2({
        version: 2,
        action: "detach",
        runId: "run-1",
        extra: true,
      }),
    /fields/u,
  );
});
