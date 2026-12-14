import assert from "node:assert/strict";
import test from "node:test";
import {
  CREATE_IMAGES_STUDIO_TOOL_NAME,
  createAidenUsageTool,
  createAidenWindowTool,
  createCreateImagesStudioTool,
  createImagesStudioRequiresApproval,
} from "./aiden-utility-tools.js";

test("aiden_usage reads summary and spending cleanly", async () => {
  const ranges: string[] = [];
  const tool = createAidenUsageTool({
    summary: async (range) => {
      ranges.push(range);
      return { totalTokens: 4200 };
    },
    spending: async () => ({ chat: { spentUsd: 0.12 } }),
  });
  const res = JSON.parse(
    (
      (await tool.execute("u1", { range: "7d" }, undefined, undefined)).content[0] as {
        text: string;
      }
    ).text,
  );
  assert.deepEqual(ranges, ["7d"]);
  assert.equal(res.usage.totalTokens, 4200);
  assert.equal(res.spending.chat.spentUsd, 0.12);
});

test("aiden_window performs non-destructive chrome, quick-chat, and bot-bubble actions", async () => {
  const actions: string[] = [];
  const tool = createAidenWindowTool({
    getState: () => ({ maximized: false, fullScreen: false, minimized: false }),
    minimize: () => {
      actions.push("minimize");
      return true;
    },
    maximize: () => {
      actions.push("maximize");
      return { maximized: true, fullScreen: false };
    },
    restore: () => {
      actions.push("restore");
      return { maximized: false, fullScreen: false };
    },
    openQuickChat: async () => {
      actions.push("quick_chat");
      return true;
    },
    listBotBubbles: async () => ({ items: [] }),
    toggleBotBubble: async (botId, open) => {
      actions.push(`bubble:${botId}:${open}`);
      return { toggled: true };
    },
  });
  await tool.execute("w1", { action: "minimize" }, undefined, undefined);
  await tool.execute("w2", { action: "open_quick_chat" }, undefined, undefined);
  await tool.execute(
    "w3",
    { action: "toggle_bot_bubble", botId: "bot-1", open: true },
    undefined,
    undefined,
  );
  assert.deepEqual(actions, ["minimize", "quick_chat", "bubble:bot-1:true"]);
  await assert.rejects(
    tool.execute("w4", { action: "toggle_bot_bubble" }, undefined, undefined),
    /botId/u,
  );

  // Enforces appControlPolicy on mutations while keeping read-only state queries allowed.
  const restrictedWindowTool = createAidenWindowTool({
    assertWindowControlAllowed: async () => {
      throw new Error("App control is turned off in Settings.");
    },
    getState: () => ({ maximized: false, fullScreen: false, minimized: false }),
    minimize: () => true,
    maximize: () => null,
    restore: () => null,
    openQuickChat: async () => true,
    listBotBubbles: async () => ({ items: [] }),
    toggleBotBubble: async () => ({ toggled: true }),
  });
  await restrictedWindowTool.execute("w-read", { action: "get_state" }, undefined, undefined);
  await restrictedWindowTool.execute(
    "w-bubbles",
    { action: "list_bot_bubbles" },
    undefined,
    undefined,
  );
  for (const act of [
    { action: "minimize" },
    { action: "maximize" },
    { action: "restore" },
    { action: "open_quick_chat" },
    { action: "toggle_bot_bubble", botId: "b1", open: true },
  ]) {
    await assert.rejects(
      restrictedWindowTool.execute(`w-deny-${act.action}`, act, undefined, undefined),
      /App control is turned off/u,
    );
  }
});

test("create_images_studio is in DISCLOSURE_TOOL_NAMES so Always-allow rules cannot bypass run_workflow", async () => {
  const { DISCLOSURE_TOOL_NAMES } = await import("../../renderer/shared/approval-rules.js");
  assert.equal(DISCLOSURE_TOOL_NAMES.has(CREATE_IMAGES_STUDIO_TOOL_NAME), true);
});

test("create_images_studio marks run_workflow as explicit-only and runs workflows via port", async () => {
  assert.equal(
    createImagesStudioRequiresApproval(CREATE_IMAGES_STUDIO_TOOL_NAME, {
      action: "list_workflows",
    }),
    false,
  );
  assert.equal(
    createImagesStudioRequiresApproval(CREATE_IMAGES_STUDIO_TOOL_NAME, { action: "run_workflow" }),
    true,
  );
  const started: string[] = [];
  const tool = createCreateImagesStudioTool({
    listWorkflows: async () => [{ id: "wf-1", title: "Hero" }],
    getWorkflow: async (id) => ({ id, nodes: [] }),
    listRuns: async () => [],
    runWorkflow: async (id) => {
      started.push(id);
      return { runId: "run-9" };
    },
  });
  const res = JSON.parse(
    (
      (
        await tool.execute(
          "s1",
          { action: "run_workflow", workflowId: "wf-1" },
          undefined,
          undefined,
        )
      ).content[0] as { text: string }
    ).text,
  );
  assert.deepEqual(started, ["wf-1"]);
  assert.equal(res.run.runId, "run-9");
});
