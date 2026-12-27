// Wave 1.6 on-demand utility tools:
// - `aiden_usage`: read-only token & spending readout (available to Chat & Bots).
// - `aiden_window`: non-destructive window chrome, Quick Chat & Bot Bubbles control (desktop chat only).
// - `create_images_studio`: list/inspect/run Create Images Studio workflows (run_workflow is explicit-only).

import type { AgentTool } from "@earendil-works/pi-agent-core";
import { Type } from "typebox";
import { declarePiRuntimeReplay } from "./pi-runtime-tool.js";
import { declareOnDemandSummary } from "./on-demand-tools.js";
import type { UsageDateRange } from "./types.js";

export const AIDEN_USAGE_TOOL_NAME = "aiden_usage";
export const AIDEN_WINDOW_TOOL_NAME = "aiden_window";
export const CREATE_IMAGES_STUDIO_TOOL_NAME = "create_images_studio";

export interface AidenUsagePort {
  summary(range: UsageDateRange): Promise<unknown>;
  spending(): Promise<unknown>;
}

export interface AidenWindowPort {
  assertWindowControlAllowed?(): Promise<void>;
  getState(): { maximized: boolean; fullScreen: boolean; minimized: boolean } | null;
  minimize(): boolean;
  maximize(): { maximized: boolean; fullScreen: boolean } | null;
  restore(): { maximized: boolean; fullScreen: boolean } | null;
  openQuickChat(): Promise<boolean>;
  listBotBubbles(): Promise<unknown>;
  toggleBotBubble(botId: string, open: boolean): Promise<unknown>;
}

export interface CreateImagesStudioPort {
  listWorkflows(): Promise<unknown>;
  getWorkflow(workflowId: string): Promise<unknown>;
  listRuns(workflowId?: string): Promise<unknown>;
  runWorkflow(workflowId: string, toolCallId?: string): Promise<unknown>;
}

export function createImagesStudioRequiresApproval(toolName: string, args: unknown): boolean {
  if (toolName !== CREATE_IMAGES_STUDIO_TOOL_NAME) return false;
  return (args as { action?: unknown } | undefined)?.action === "run_workflow";
}

function jsonResult(value: unknown) {
  return {
    content: [{ type: "text" as const, text: JSON.stringify(value) }],
    details: null,
  };
}

export function createAidenUsageTool(port: AidenUsagePort): AgentTool {
  const tool: AgentTool = {
    name: AIDEN_USAGE_TOOL_NAME,
    label: "Usage & spending",
    description:
      "Read local token usage statistics and spending totals/limits for today, 7d, 30d, or all time. Strictly read-only.",
    parameters: Type.Object(
      {
        range: Type.Optional(
          Type.Union([
            Type.Literal("today"),
            Type.Literal("7d"),
            Type.Literal("30d"),
            Type.Literal("all"),
          ]),
        ),
      },
      { additionalProperties: false },
    ),
    execute: async (_id, rawArgs, signal) => {
      if (signal?.aborted) throw new Error("Usage read cancelled.");
      const range = ((rawArgs as { range?: UsageDateRange } | undefined)?.range ??
        "today") as UsageDateRange;
      const [usage, spending] = await Promise.all([port.summary(range), port.spending()]);
      return jsonResult({ range, usage, spending });
    },
  };
  return declareOnDemandSummary(
    declarePiRuntimeReplay(tool, "safe"),
    "Read token usage statistics and spending totals/limits (today, 7d, 30d, or all).",
  );
}

export function createAidenWindowTool(port: AidenWindowPort): AgentTool {
  const tool: AgentTool = {
    name: AIDEN_WINDOW_TOOL_NAME,
    label: "Aiden window controls",
    description:
      "Control Aiden's desktop window chrome (get_state, minimize, maximize, restore), open Quick Chat, or list/toggle Bot Bubbles. Never closes or quits the app.",
    parameters: Type.Object(
      {
        action: Type.Union([
          Type.Literal("get_state"),
          Type.Literal("minimize"),
          Type.Literal("maximize"),
          Type.Literal("restore"),
          Type.Literal("open_quick_chat"),
          Type.Literal("list_bot_bubbles"),
          Type.Literal("toggle_bot_bubble"),
        ]),
        botId: Type.Optional(Type.String({ minLength: 1, maxLength: 128 })),
        open: Type.Optional(Type.Boolean()),
      },
      { additionalProperties: false },
    ),
    execute: async (_id, rawArgs, signal) => {
      if (signal?.aborted) throw new Error("Window action cancelled.");
      const args = rawArgs as { action?: string; botId?: string; open?: boolean };
      switch (args.action) {
        case "get_state":
          return jsonResult({ state: port.getState() });
        case "minimize":
          await port.assertWindowControlAllowed?.();
          return jsonResult({ minimized: port.minimize() });
        case "maximize":
          await port.assertWindowControlAllowed?.();
          return jsonResult({ state: port.maximize() });
        case "restore":
          await port.assertWindowControlAllowed?.();
          return jsonResult({ state: port.restore() });
        case "open_quick_chat":
          await port.assertWindowControlAllowed?.();
          return jsonResult({ opened: await port.openQuickChat() });
        case "list_bot_bubbles":
          return jsonResult({ bubbles: await port.listBotBubbles() });
        case "toggle_bot_bubble": {
          if (!args.botId) throw new Error("Provide botId to toggle a Bot Bubble.");
          if (typeof args.open !== "boolean")
            throw new Error("Provide open (true or false) to toggle a Bot Bubble.");
          await port.assertWindowControlAllowed?.();
          return jsonResult({ bubbles: await port.toggleBotBubble(args.botId, args.open) });
        }
        default:
          throw new Error("Unsupported aiden_window action.");
      }
    },
  };
  return declareOnDemandSummary(
    declarePiRuntimeReplay(tool, "never"),
    "Inspect or minimize/maximize/restore Aiden's window, open Quick Chat, or toggle Bot Bubbles.",
  );
}

export function createCreateImagesStudioTool(port: CreateImagesStudioPort): AgentTool {
  const tool: AgentTool = {
    name: CREATE_IMAGES_STUDIO_TOOL_NAME,
    label: "Create Images Studio",
    description:
      "List or inspect Create Images Studio node workflows and runs, or trigger a workflow run (running a workflow requires explicit user confirmation).",
    parameters: Type.Object(
      {
        action: Type.Union([
          Type.Literal("list_workflows"),
          Type.Literal("get_workflow"),
          Type.Literal("list_runs"),
          Type.Literal("run_workflow"),
        ]),
        workflowId: Type.Optional(Type.String({ minLength: 1, maxLength: 160 })),
      },
      { additionalProperties: false },
    ),
    execute: async (toolCallId, rawArgs, signal) => {
      if (signal?.aborted) throw new Error("Studio action cancelled.");
      const args = rawArgs as { action?: string; workflowId?: string };
      switch (args.action) {
        case "list_workflows":
          return jsonResult({ workflows: await port.listWorkflows() });
        case "get_workflow": {
          if (!args.workflowId) throw new Error("Provide workflowId to inspect a workflow.");
          return jsonResult({ workflow: await port.getWorkflow(args.workflowId) });
        }
        case "list_runs":
          return jsonResult({ runs: await port.listRuns(args.workflowId) });
        case "run_workflow": {
          if (!args.workflowId) throw new Error("Provide workflowId to run a workflow.");
          return jsonResult({ run: await port.runWorkflow(args.workflowId, toolCallId) });
        }
        default:
          throw new Error("Unsupported create_images_studio action.");
      }
    },
  };
  return declareOnDemandSummary(
    declarePiRuntimeReplay(tool, "never"),
    "List, inspect, or run Create Images Studio node-graph workflows and runs.",
  );
}
