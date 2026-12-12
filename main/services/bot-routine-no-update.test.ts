import assert from "node:assert/strict";
import test from "node:test";
import {
  BOT_ROUTINE_NO_UPDATE_TOOL_NAME,
  createRoutineNoUpdateTracker,
  routineNoUpdateCandidate,
} from "./bot-routine-no-update.js";

test("routineNoUpdateTracker marks and consumes quiet routine turns per Bot and requestId", () => {
  const tracker = createRoutineNoUpdateTracker();
  tracker.mark("bot-1", ["routine:r1:100", undefined]);
  assert.equal(tracker.consume("bot-2", "routine:r1:100"), false);
  assert.equal(tracker.consume("bot-1", "routine:r1:100"), true);
  assert.equal(tracker.consume("bot-1", "routine:r1:100"), false, "consumed once");
});

test("routineNoUpdateCandidate records quiet status via bound call requestIds", async () => {
  const tracker = createRoutineNoUpdateTracker();
  const candidate = routineNoUpdateCandidate("bot-1", tracker);
  assert.equal(candidate.tool.name, BOT_ROUTINE_NO_UPDATE_TOOL_NAME);
  await assert.rejects(() => candidate.tool.execute("c0", {}, undefined), /live routine run/u);
  const bound = candidate.bind!({
    callId: "c1",
    signal: new AbortController().signal,
    entries: async () => [],
    submissions: async () => [],
    appendEntry: async () => {},
    memo: async (_name, value) => value,
    runRequestIds: async () => ["routine:r1:200"],
  });
  const res = await bound.execute("c1", { reason: "No new emails" }, undefined);
  assert.equal(res.content[0]?.type, "text");
  assert.equal(tracker.consume("bot-1", "routine:r1:200"), true);
});
