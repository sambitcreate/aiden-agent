import assert from "node:assert/strict";
import test from "node:test";
import type { SubagentRunSnapshotV2 } from "../../../renderer/shared/subagent-runs.js";
import {
  buildSubagentDeepLinkPath,
  buildSubagentNotificationPayload,
  createSubagentNotificationService,
} from "./subagent-notifications.js";

function backgroundSnapshot(
  overrides: Partial<SubagentRunSnapshotV2> = {},
): SubagentRunSnapshotV2 {
  return {
    version: 2,
    runId: "run-bg-1",
    groupId: "group-1",
    generationId: "gen-1",
    chatId: "chat-1",
    workspaceId: "ws-1",
    childId: "child-1",
    depth: 1,
    execution: "background",
    context: "fresh",
    authorityRevision: 1,
    role: "scout",
    label: "Audit auth middleware",
    taskPreview: "Check auth middleware",
    state: "needs_attention",
    activity: "Waiting for approval",
    revision: 3,
    startedAt: 1_000,
    updatedAt: 2_000,
    modelId: "model-1",
    turns: 1,
    tools: 2,
    tokens: 500,
    warnings: [],
    ...overrides,
  };
}

test("buildSubagentNotificationPayload emits only sanitized single-line label and fixed state phrase", () => {
  const needsAttention = buildSubagentNotificationPayload(
    backgroundSnapshot({
      state: "needs_attention",
      label: "Check /Users/alice/secret\nwith sk-1234567890abcdef1234567890abcdef",
      error: "Raw secret sk-should-never-appear /private/var/secret",
      terminalMarkdown: "Sensitive report body",
    }),
  );
  assert.ok(needsAttention);
  assert.equal(needsAttention.body, "Needs your input");
  assert.doesNotMatch(needsAttention.title, /[\r\n]/u);
  assert.doesNotMatch(needsAttention.title, /sk-1234567890abcdef1234567890abcdef/u);
  assert.doesNotMatch(needsAttention.body, /Raw secret|Sensitive report/u);

  const failed = buildSubagentNotificationPayload(
    backgroundSnapshot({ state: "failed", finishedAt: 3_000 }),
  );
  assert.deepEqual(failed, {
    title: "Audit auth middleware",
    body: "Stopped with an error",
  });

  const timedOut = buildSubagentNotificationPayload(
    backgroundSnapshot({ state: "timed_out", finishedAt: 3_000 }),
  );
  assert.deepEqual(timedOut, {
    title: "Audit auth middleware",
    body: "Timed out",
  });

  // Never fires for foreground runs, running runs, or ordinary completion/stop.
  assert.equal(
    buildSubagentNotificationPayload(backgroundSnapshot({ execution: "foreground" })),
    null,
  );
  assert.equal(
    buildSubagentNotificationPayload(backgroundSnapshot({ state: "running" })),
    null,
  );
  assert.equal(
    buildSubagentNotificationPayload(backgroundSnapshot({ state: "completed", finishedAt: 3_000 })),
    null,
  );
  assert.equal(
    buildSubagentNotificationPayload(backgroundSnapshot({ state: "stopped", finishedAt: 3_000 })),
    null,
  );
});

test("buildSubagentDeepLinkPath validates both chatId and runId strictly", () => {
  assert.equal(
    buildSubagentDeepLinkPath("chat-1", "run-bg-1"),
    "/chat/chat-1?subagentRunId=run-bg-1",
  );
  assert.equal(buildSubagentDeepLinkPath("../escape", "run-bg-1"), null);
  assert.equal(buildSubagentDeepLinkPath("chat-1", "run/escape"), null);
  assert.equal(buildSubagentDeepLinkPath("", "run-bg-1"), null);
});

test("createSubagentNotificationService fires only when unfocused, dedupes revisions, and verifies chat existence on click", async () => {
  let focused = true;
  let existingChats = new Set(["chat-1"]);
  const shown: Array<{ title: string; body: string; triggerClick: () => void }> = [];
  const opened: string[] = [];

  const service = createSubagentNotificationService({
    isSupported: () => true,
    isAppFocused: () => focused,
    chatExists: async (chatId) => existingChats.has(chatId),
    create: (options) => {
      let clickHandler: (() => void) | undefined;
      return {
        on(_event, listener) {
          clickHandler = listener;
        },
        show() {
          shown.push({
            ...options,
            triggerClick: () => clickHandler?.(),
          });
        },
      };
    },
    openPath: async (targetPath) => {
      opened.push(targetPath);
    },
  });

  // Focused window suppresses OS notification.
  assert.equal(service.notify(backgroundSnapshot({ revision: 3 })), false);
  assert.equal(shown.length, 0);

  // Unfocused window delivers once per (runId, revision, state).
  focused = false;
  assert.equal(service.notify(backgroundSnapshot({ revision: 3 })), true);
  assert.equal(service.notify(backgroundSnapshot({ revision: 3 })), false);
  assert.equal(shown.length, 1);
  assert.equal(shown[0]!.body, "Needs your input");

  // Click navigates when chat exists.
  shown[0]!.triggerClick();
  await new Promise((resolve) => setTimeout(resolve, 10));
  assert.deepEqual(opened, ["/chat/chat-1?subagentRunId=run-bg-1"]);

  // Click does not navigate if the chat was deleted before clicking.
  existingChats = new Set();
  assert.equal(
    service.notify(backgroundSnapshot({ revision: 4, state: "failed", finishedAt: 4_000 })),
    true,
  );
  assert.equal(shown.length, 2);
  shown[1]!.triggerClick();
  await new Promise((resolve) => setTimeout(resolve, 10));
  assert.deepEqual(opened, ["/chat/chat-1?subagentRunId=run-bg-1"]);
});
