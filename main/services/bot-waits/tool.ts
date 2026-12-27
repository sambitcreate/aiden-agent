import { Type } from "typebox";
import type { AgentTool, AgentToolResult } from "@earendil-works/pi-agent-core";
import type { BotToolCandidate } from "../bot-runtime/bot-tool-assembly.js";
import type { BotToolCall } from "../bot-runtime/tool-adapter.js";
import { BOT_WAIT_MAX_TTL_HOURS, BOT_WAIT_NOTE_MAX_CHARS, type BotWaitStore } from "./store.js";

export const BOT_AWAIT_EVENT_TOOL_NAME = "await_event";

export interface BotAwaitEventDeps {
  store: Pick<BotWaitStore, "list" | "open" | "close">;
  /** Whether the calling turn was started directly by the person. */
  ownerStarted(call: BotToolCall): Promise<boolean>;
  /** Whether the conversation already read untrusted outside content. */
  readOutside(call: BotToolCall): Promise<boolean>;
}

function jsonResult(value: unknown): AgentToolResult<null> {
  return { content: [{ type: "text", text: JSON.stringify(value) }], details: null };
}

export function botAwaitEventCandidate(botId: string, deps: BotAwaitEventDeps): BotToolCandidate {
  const schema: AgentTool = {
    name: BOT_AWAIT_EVENT_TOOL_NAME,
    label: "Await event",
    description:
      "Track open async waits that future routine runs wake and resolve. " +
      "Actions: open (note, optional routineId, optional ttlHours up to 720) records a pending follow-up on a person-started turn; " +
      "list shows open waits; close (waitId) marks a wait resolved once handled.",
    parameters: Type.Object(
      {
        action: Type.Union([Type.Literal("open"), Type.Literal("list"), Type.Literal("close")]),
        note: Type.Optional(
          Type.String({
            maxLength: BOT_WAIT_NOTE_MAX_CHARS,
            description: "What to check or finish when woken (open).",
          }),
        ),
        routineId: Type.Optional(
          Type.String({
            description:
              "Optional routine id from routines list that should wake this wait (open).",
          }),
        ),
        ttlHours: Type.Optional(
          Type.Number({
            minimum: 1,
            maximum: BOT_WAIT_MAX_TTL_HOURS,
            description: "Hours before the wait expires (default 168 / 7 days).",
          }),
        ),
        waitId: Type.Optional(
          Type.String({ description: "Exact wait id from list or open waits block (close)." }),
        ),
      },
      { additionalProperties: false },
    ),
    async execute() {
      throw new Error("await_event needs a live Bot conversation.");
    },
  };

  return {
    tool: schema,
    replay: "unsafe",
    bind: (call) => ({
      ...schema,
      async execute(_toolCallId, rawParams) {
        if (!rawParams || typeof rawParams !== "object" || Array.isArray(rawParams)) {
          throw new Error("Invalid await_event arguments.");
        }
        const params = rawParams as Record<string, unknown>;
        if (params.action === "list") {
          const waits = await deps.store.list(botId);
          return jsonResult({
            waits: waits.map((wait) => ({
              id: wait.id,
              note: wait.note,
              ...(wait.routineId ? { routineId: wait.routineId } : {}),
              expiresAt: new Date(wait.expiresAt).toISOString(),
            })),
          });
        }
        if (params.action === "close") {
          if (typeof params.waitId !== "string" || !params.waitId.trim()) {
            throw new Error("close requires waitId.");
          }
          const closed = await deps.store.close(botId, params.waitId);
          return jsonResult({ ok: closed, waitId: params.waitId.trim() });
        }
        if (params.action === "open") {
          if (!(await deps.ownerStarted(call))) {
            return jsonResult({
              ok: false,
              code: "not_person_turn",
              error: "Only a turn the person started can open a new wait.",
            });
          }
          if (await deps.readOutside(call)) {
            return jsonResult({
              ok: false,
              code: "outside_content_tainted",
              error: "Cannot open a new persistent wait after reading untrusted outside content.",
            });
          }
          if (typeof params.note !== "string" || !params.note.trim()) {
            throw new Error("open requires a non-empty note.");
          }
          const created = await deps.store.open(botId, {
            note: params.note,
            ...(typeof params.routineId === "string" ? { routineId: params.routineId } : {}),
            ...(typeof params.ttlHours === "number" ? { ttlHours: params.ttlHours } : {}),
          });
          return jsonResult({
            ok: true,
            wait: {
              id: created.id,
              note: created.note,
              ...(created.routineId ? { routineId: created.routineId } : {}),
              expiresAt: new Date(created.expiresAt).toISOString(),
            },
          });
        }
        throw new Error("Invalid await_event action.");
      },
    }),
  };
}
