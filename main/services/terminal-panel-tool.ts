// On-demand agent tool for Aiden's integrated workspace Terminal panel.
//
// Scoped strictly to the active chat's workspace and desktop window owner.
// Reading/listing/opening manage the drawer; sending input (`send`) and ending
// a session with whatever it runs (`close`) are approval-gated under the Mac `shell` class in `workspace-tool-approval.ts`.

import type { AgentTool } from "@earendil-works/pi-agent-core";
import { Type } from "typebox";
import { declarePiRuntimeReplay } from "./pi-runtime-tool.js";
import { declareOnDemandSummary } from "./on-demand-tools.js";

export const TERMINAL_PANEL_TOOL_NAME = "terminal_panel";

const DEFAULT_READ_CHARS = 8_000;
const MAX_READ_CHARS = 32_000;
const MAX_SEND_CHARS = 16_000;

export interface TerminalPanelSessionSummary {
  id: string;
  workspaceId: string;
  cwd: string;
  resolvedShell: string;
  foregroundCommand: string | null;
}

export interface TerminalPanelPort {
  list(): TerminalPanelSessionSummary[];
  open(): Promise<{
    id: string;
    workspaceId: string;
    cwd: string;
    resolvedShell: string;
  }>;
  read(sessionId: string): { buffer: string; sequence: number };
  send(sessionId: string, input: string): void;
  close(sessionId: string): void;
}

export function terminalPanelRequiresApproval(toolName: string, args: unknown): boolean {
  if (toolName !== TERMINAL_PANEL_TOOL_NAME) return false;
  const action = (args as { action?: unknown } | undefined)?.action;
  return action === "open" || action === "read" || action === "send" || action === "close";
}

export function createTerminalPanelTool(port: TerminalPanelPort): AgentTool {
  const json = (value: unknown, outside = false) => ({
    content: [{ type: "text" as const, text: JSON.stringify(value) }],
    details: outside ? ({ outside: true } as const) : null,
  });

  const tool: AgentTool = {
    name: TERMINAL_PANEL_TOOL_NAME,
    label: "Terminal panel",
    description:
      "Inspect or control Aiden's integrated workspace Terminal panel: list open sessions, open a terminal, read recent output, send input, or close a session.",
    parameters: Type.Object(
      {
        action: Type.Union([
          Type.Literal("list"),
          Type.Literal("open"),
          Type.Literal("read"),
          Type.Literal("send"),
          Type.Literal("close"),
        ]),
        sessionId: Type.Optional(Type.String({ minLength: 1, maxLength: 128 })),
        input: Type.Optional(Type.String({ minLength: 1, maxLength: MAX_SEND_CHARS })),
        maxChars: Type.Optional(Type.Integer({ minimum: 256, maximum: MAX_READ_CHARS })),
      },
      { additionalProperties: false },
    ),
    execute: async (_id, rawArgs, signal) => {
      if (signal?.aborted) throw new Error("Terminal panel request was cancelled.");
      const args = rawArgs as {
        action?: string;
        sessionId?: string;
        input?: string;
        maxChars?: number;
      };
      switch (args.action) {
        case "list": {
          const sessions = port.list();
          return json({ sessions });
        }
        case "open": {
          const created = await port.open();
          return json({ opened: true, session: created });
        }
        case "read": {
          const sessionId = args.sessionId ?? port.list()[0]?.id;
          if (!sessionId) throw new Error("No open terminal session in this workspace.");
          const snap = port.read(sessionId);
          const limit = Math.min(
            Math.max(256, args.maxChars ?? DEFAULT_READ_CHARS),
            MAX_READ_CHARS,
          );
          const truncated = snap.buffer.length > limit;
          const output = truncated ? snap.buffer.slice(-limit) : snap.buffer;
          return json({ sessionId, sequence: snap.sequence, truncated, output }, true);
        }
        case "send": {
          const sessionId = args.sessionId?.trim();
          if (!sessionId) {
            throw new Error(
              "Provide an explicit sessionId (call list first) before sending input to a terminal.",
            );
          }
          if (typeof args.input !== "string" || args.input.length === 0) {
            throw new Error("Provide non-empty input to send to the terminal.");
          }
          port.send(sessionId, args.input);
          return json({ sent: true, sessionId, bytes: Buffer.byteLength(args.input, "utf8") });
        }
        case "close": {
          const { sessionId } = args;
          if (!sessionId) throw new Error("Provide the sessionId of the terminal to close.");
          port.close(sessionId);
          return json({ closed: true, sessionId });
        }
        default:
          throw new Error("Unsupported terminal_panel action.");
      }
    },
  };

  return declareOnDemandSummary(
    declarePiRuntimeReplay(tool, "never"),
    "List, open, read, send input to, or close Aiden's integrated workspace Terminal panel.",
  );
}
