import assert from "node:assert/strict";
import test from "node:test";
import { settledGoalNotification } from "../../renderer/lib/goal-notification.js";
import type { GoalView } from "../../renderer/shared/goal.js";
import { createOsNotificationGateway } from "./os-notification-core.js";

function createHarness(
  options: {
    previewsEnabled?: boolean;
    supported?: boolean;
    throwOnCreate?: boolean;
    throwOnShow?: boolean;
  } = {},
) {
  let previews = options.previewsEnabled ?? true;
  const posted: Array<{ title: string; body: string }> = [];
  const clicks: Array<() => void> = [];
  const errors: Array<{ stage: string; error: unknown }> = [];

  const gateway = createOsNotificationGateway({
    isSupported: () => options.supported ?? true,
    previewsEnabled: async () => previews,
    create: (payload) => {
      if (options.throwOnCreate) throw new Error("PRIVATE_CREATE_ERROR");
      posted.push(payload);
      return {
        on: (_event, listener) => {
          clicks.push(listener);
        },
        show: () => {
          if (options.throwOnShow) throw new Error("PRIVATE_SHOW_ERROR");
        },
      };
    },
  });

  return {
    gateway,
    posted,
    clicks,
    errors,
    setPreviews(next: boolean) {
      previews = next;
    },
  };
}

test("gateway redacts all four sender categories when notificationPreviews is false", async () => {
  const h = createHarness({ previewsEnabled: false });

  // 1. Scheduled task
  await h.gateway.post({
    title: "Morning brief",
    body: "Secret portfolio balance: $912,400",
    category: "scheduled_task",
  });
  // 2. Bot delivery issue
  await h.gateway.post({
    title: "Ada",
    body: "Failed to sign into payroll.internal with error 403",
    category: "error",
  });
  // 3. Bot handoff / access request
  await h.gateway.post({
    title: "Ada",
    body: "Ada needs you to: Enter the 2FA code 839201",
    category: "needs_input",
  });
  // 4. Settled goal
  const goal: GoalView = {
    id: "goal-1",
    chatId: "chat-1",
    objective: "Rotate production AWS root keys",
    status: "done",
    cause: "done",
    reason: "Rotated key AKIAIOSFODNN7EXAMPLE",
    rounds: 2,
    maxRounds: 10,
    stalls: 0,
    source: "slash",
    setAt: 1,
    updatedAt: 2,
    revision: 3,
  };
  const notice = settledGoalNotification(goal)!;
  await h.gateway.post({
    title: notice.title,
    body: notice.body,
    category: "goal_done",
  });

  assert.deepEqual(h.posted, [
    { title: "Morning brief", body: "New update in chat" },
    { title: "Ada", body: "Stopped with an error" },
    { title: "Ada", body: "Needs your input" },
    { title: "Goal done", body: "New update in chat" },
  ]);
});

test("gateway formats clean single-line previews when notificationPreviews is true", async () => {
  const h = createHarness({ previewsEnabled: true });

  await h.gateway.post({
    title: "Ada",
    body: "**Done!**\nToken `ghp_1234567890abcdef1234567890abcdef1234` was rotated.",
    category: "bot_update",
  });

  assert.equal(h.posted.length, 1);
  assert.equal(h.posted[0]!.title, "Ada");
  assert.equal(h.posted[0]!.body.includes("**"), false);
  assert.equal(h.posted[0]!.body.includes("`"), false);
  assert.equal(h.posted[0]!.body.includes("ghp_1234567890abcdef1234567890abcdef1234"), false);
  assert.ok(h.posted[0]!.body.includes("Done!"));
  assert.ok(h.posted[0]!.body.includes("[REDACTED"));
});

test("gateway honors focus suppression before and after reading settings", async () => {
  let focused = false;
  const posted: Array<{ title: string; body: string }> = [];
  const gateway = createOsNotificationGateway({
    isSupported: () => true,
    previewsEnabled: async () => {
      // Focus changes while settings are loading.
      focused = true;
      return true;
    },
    create: (payload) => {
      posted.push(payload);
      return { on: () => undefined, show: () => undefined };
    },
  });

  const shown = await gateway.post({
    title: "Ada",
    body: "Hello",
    category: "bot_update",
    isSuppressed: () => focused,
  });
  assert.equal(shown, false);
  assert.deepEqual(posted, []);
});

test("gateway wires click navigation and isolates delivery/navigation errors", async () => {
  const h = createHarness({ previewsEnabled: false });
  const clicked: string[] = [];
  const shown = await h.gateway.post({
    title: "Ada",
    body: "Private text",
    category: "needs_input",
    onClick: async () => {
      clicked.push("/bots/ada/chat");
    },
  });
  assert.equal(shown, true);
  assert.equal(h.clicks.length, 1);
  h.clicks[0]!();
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(clicked, ["/bots/ada/chat"]);

  const broken = createHarness({ throwOnShow: true });
  const stages: string[] = [];
  const result = await broken.gateway.post({
    title: "Ada",
    body: "Private text",
    category: "bot_update",
    onError: (stage) => {
      stages.push(stage);
    },
  });
  assert.equal(result, false);
  assert.deepEqual(stages, ["delivery"]);
});

test("gateway fails closed when reading notificationPreviews throws", async () => {
  const posted: Array<{ title: string; body: string }> = [];
  const gateway = createOsNotificationGateway({
    isSupported: () => true,
    previewsEnabled: async () => {
      throw new Error("settings unavailable");
    },
    create: (payload) => {
      posted.push(payload);
      return { on: () => undefined, show: () => undefined };
    },
  });

  const shown = await gateway.post({
    title: "Ada",
    body: "Secret 2FA code 491820",
    category: "needs_input",
  });
  assert.equal(shown, true);
  assert.deepEqual(posted, [{ title: "Ada", body: "Needs your input" }]);
});
