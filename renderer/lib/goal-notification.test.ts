import assert from "node:assert/strict";
import test from "node:test";
import type { GoalView } from "../shared/goal";
import { settledGoalNotification } from "./goal-notification";

const active: GoalView = {
  id: "goal-1",
  chatId: "chat-1",
  objective: "Make the test suite pass",
  status: "active",
  rounds: 4,
  maxRounds: 50,
  stalls: 0,
  source: "slash",
  setAt: 1,
  updatedAt: 2,
  revision: 5,
};

test("a goal that settles on its own is announced with its reason", () => {
  assert.deepEqual(
    settledGoalNotification({
      ...active,
      status: "done",
      cause: "done",
      reason: "All 214 tests pass",
    }),
    {
      title: "Goal done",
      body: "All 214 tests pass",
    },
  );
  assert.deepEqual(
    settledGoalNotification({
      ...active,
      status: "needs-you",
      cause: "blocked",
      reason: "Needs an API key",
    }),
    {
      title: "Goal needs you",
      body: "Needs an API key",
    },
  );
  assert.equal(
    settledGoalNotification({
      ...active,
      status: "paused",
      cause: "stalled",
      reason: "Not making progress",
    })?.title,
    "Goal paused",
  );
  assert.equal(
    settledGoalNotification({ ...active, status: "paused", cause: "chat-closed" })?.title,
    "Goal paused",
  );
  assert.equal(
    settledGoalNotification({ ...active, status: "done", reason: "Done" })?.body,
    "Make the test suite pass",
    "a bare status word falls back to the objective",
  );
});

test("an active goal and the person's own pause say nothing", () => {
  assert.equal(settledGoalNotification(active), undefined);
  assert.equal(settledGoalNotification({ ...active, rounds: 5 }), undefined);
  assert.equal(
    settledGoalNotification({
      ...active,
      status: "paused",
      cause: "person",
      reason: "Paused",
    }),
    undefined,
  );
});

test("a long reason is cut to one short line", () => {
  const body =
    settledGoalNotification({
      ...active,
      status: "needs-you",
      reason: `Blocked:\n${"x".repeat(300)}`,
    })?.body ?? "";
  assert.equal([...body].length, 120);
  assert.ok(body.endsWith("…"));
  assert.doesNotMatch(body, /\n/u);
});
