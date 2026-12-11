// Wave 4.1: Read-only Bot self-awareness tool (`bot_list_rules`).
//
// Lets a Bot inspect its own effective access mode, capabilities, file scope,
// connected MCP/skill counts, and active per-Bot rules (`rules.json`) so it knows
// what it can do directly, what asks the person, and what is turned off.
// Blocked on peer & botMessage turns in `bot-tool-policy.ts`.

import type { AgentTool } from "@earendil-works/pi-agent-core";
import { Type } from "typebox";
import { declarePiRuntimeReplay } from "../pi-runtime-tool.js";

export const BOT_LIST_RULES_TOOL_NAME = "bot_list_rules";

const BOT_LIST_RULES_PARAMETERS = Type.Object({}, { additionalProperties: false });

export interface BotRulesSnapshot {
  accessMode: "full" | "custom";
  approvalMode: string;
  capabilities: {
    web: boolean;
    shell: boolean;
    browser: boolean;
    computer: boolean;
    computerUse: boolean;
    schedules: boolean;
    subagents: boolean;
    tasks: boolean;
  };
  fileScope: {
    mode: string;
    locationCount: number;
  };
  mcpToolCount: number;
  skillCount: number;
  rules: unknown;
}

export function createBotListRulesTool(readSnapshot: () => Promise<BotRulesSnapshot>): AgentTool {
  const tool: AgentTool = {
    name: BOT_LIST_RULES_TOOL_NAME,
    label: "List Bot rules & capabilities",
    description:
      "Read this Bot's own effective access mode, enabled capabilities, file scope, tool/skill counts, and active approval rules.",
    parameters: BOT_LIST_RULES_PARAMETERS,
    execute: async (_id, _args, signal) => {
      if (signal?.aborted) throw new Error("Rules lookup was cancelled.");
      const snapshot = await readSnapshot();
      return {
        content: [{ type: "text", text: JSON.stringify(snapshot) }],
        details: null,
      };
    },
  };
  return declarePiRuntimeReplay(tool, "safe");
}
