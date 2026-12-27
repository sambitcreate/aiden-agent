import assert from "node:assert/strict";
import test from "node:test";
import { BOT_LIST_RULES_TOOL_NAME, createBotListRulesTool } from "./bot-rules-tool.js";

test("bot_list_rules returns structured self-awareness snapshot and respects abort", async () => {
  const tool = createBotListRulesTool(async () => ({
    accessMode: "custom",
    approvalMode: "ask",
    capabilities: {
      web: true,
      shell: false,
      browser: true,
      computer: false,
      computerUse: false,
      schedules: true,
      subagents: false,
      tasks: true,
    },
    fileScope: { mode: "scoped", locationCount: 1 },
    mcpToolCount: 3,
    skillCount: 2,
    rules: { version: 1, items: [] },
  }));

  assert.equal(tool.name, BOT_LIST_RULES_TOOL_NAME);
  const res = await tool.execute("r1", {}, undefined, undefined);
  const parsed = JSON.parse((res.content[0] as { text: string }).text);
  assert.equal(parsed.accessMode, "custom");
  assert.equal(parsed.capabilities.web, true);
  assert.equal(parsed.capabilities.shell, false);
  assert.equal(parsed.mcpToolCount, 3);

  const ac = new AbortController();
  ac.abort();
  await assert.rejects(tool.execute("r2", {}, ac.signal, undefined), /cancelled/u);
});
