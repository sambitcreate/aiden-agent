import assert from "node:assert/strict";
import test from "node:test";
import {
  BOT_ROUTINE_NO_UPDATE_ENTRY_KIND,
  BOT_ROUTINE_NO_UPDATE_TOOL_NAME,
  createRoutineNoUpdateTracker,
  routineNoUpdateCandidate,
} from "./bot-routine-no-update.js";

test("routineNoUpdateTracker marks and consumes quiet routine turns per Bot and requestId", () => {
  const tracker = createRoutineNoUpdateTracker();
  tracker.mark("bot-1", "routine:r1:100");
  assert.equal(tracker.consume("bot-2", "routine:r1:100"), false);
  assert.equal(tracker.consume("bot-1", "routine:r1:100"), true);
  assert.equal(tracker.consume("bot-1", "routine:r1:100"), false, "consumed once");
});

test("routineNoUpdateCandidate records quiet status for a single runRequestId, persists durable entry, and refuses coalesced runs", async () => {
  const tracker = createRoutineNoUpdateTracker();
  const candidate = routineNoUpdateCandidate("bot-1", tracker);
  assert.equal(candidate.tool.name, BOT_ROUTINE_NO_UPDATE_TOOL_NAME);
  await assert.rejects(() => candidate.tool.execute("c0", {}, undefined), /live routine run/u);

  const appended: Array<{ kind: string; data: unknown }> = [];
  const boundSingle = candidate.bind!({
    callId: "c1",
    signal: new AbortController().signal,
    entries: async () => [],
    submissions: async () => [],
    appendEntry: async (kind, data) => {
      appended.push({ kind, data });
    },
    memo: async (_name, value) => value,
    runRequestIds: async () => ["routine:r1:200"],
  });
  const res = await boundSingle.execute("c1", { reason: "No new emails" }, undefined);
  assert.equal(res.content[0]?.type, "text");
  assert.equal(tracker.consume("bot-1", "routine:r1:200"), true);
  assert.deepEqual(appended as unknown, [
    { kind: BOT_ROUTINE_NO_UPDATE_ENTRY_KIND, data: { requestId: "routine:r1:200" } },
  ]);

  // Coalesced run with multiple requestIds must NOT mark all coalesced IDs quiet.
  const boundCoalesced = candidate.bind!({
    callId: "c2",
    signal: new AbortController().signal,
    entries: async () => [],
    submissions: async () => [],
    appendEntry: async (kind, data) => {
      appended.push({ kind, data });
    },
    memo: async (_name, value) => value,
    runRequestIds: async () => ["routine:r1:300", "routine:r2:300"],
  });
  const coalescedRes = await boundCoalesced.execute("c2", {}, undefined);
  assert.equal(coalescedRes.content[0]?.type, "text");
  assert.match((coalescedRes.content[0] as { text: string }).text, /Multiple requests/u);
  assert.equal(tracker.consume("bot-1", "routine:r1:300"), false);
  assert.equal(tracker.consume("bot-1", "routine:r2:300"), false);
  assert.equal(appended.length, 1);
});
