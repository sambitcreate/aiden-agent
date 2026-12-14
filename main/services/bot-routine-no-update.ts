// Tool-first silence for unattended Bot routine turns.
//
// Models sometimes emit conversational filler ("Nothing new to report!") even
// when instructed to reply `[SILENT]`. Offering `routine_no_update` on routine
// runs lets the model signal a quiet turn structurally; the routine executor
// consumes the signal and collapses the turn to silent without alerting.

import { Type } from "typebox";
import type { AgentTool } from "@earendil-works/pi-agent-core";
import type { BotToolCandidate } from "./bot-runtime/bot-tool-assembly.js";

export const BOT_ROUTINE_NO_UPDATE_TOOL_NAME = "routine_no_update";
export const BOT_ROUTINE_NO_UPDATE_ENTRY_KIND = "aiden.routine-no-update";
const MAX_TRACKED_KEYS = 512;

export interface RoutineNoUpdateTracker {
  mark(botId: string, requestId: string): void;
  consume(botId: string, requestId: string): boolean;
  clear(botId: string): void;
}

export function createRoutineNoUpdateTracker(): RoutineNoUpdateTracker {
  const marked = new Set<string>();
  const keyOf = (botId: string, requestId: string) => `${botId}\0${requestId}`;

  return {
    mark(botId, requestId) {
      if (!requestId) return;
      const key = keyOf(botId, requestId);
      marked.delete(key);
      marked.add(key);
      while (marked.size > MAX_TRACKED_KEYS) {
        const oldest = marked.values().next().value;
        if (oldest === undefined) break;
        marked.delete(oldest);
      }
    },
    consume(botId, requestId) {
      return marked.delete(keyOf(botId, requestId));
    },
    clear(botId) {
      const prefix = `${botId}\0`;
      for (const key of marked) {
        if (key.startsWith(prefix)) marked.delete(key);
      }
    },
  };
}

export const botRoutineNoUpdateTracker = createRoutineNoUpdateTracker();

export function routineNoUpdateCandidate(
  botId: string,
  tracker: Pick<RoutineNoUpdateTracker, "mark"> = botRoutineNoUpdateTracker,
): BotToolCandidate {
  const schema: AgentTool = {
    name: BOT_ROUTINE_NO_UPDATE_TOOL_NAME,
    label: "No routine update",
    description:
      "Call this during a routine run when there is nothing noteworthy to report to the person. " +
      "Calling this marks the run quiet so no notification or unread badge is raised.",
    parameters: Type.Object(
      {
        reason: Type.Optional(
          Type.String({
            maxLength: 200,
            description: "Optional brief internal note on why nothing needed reporting.",
          }),
        ),
      },
      { additionalProperties: false },
    ),
    async execute() {
      throw new Error("routine_no_update needs a live routine run.");
    },
  };

  return {
    tool: schema,
    replay: "safe",
    bind: (call) => ({
      ...schema,
      async execute(_toolCallId, params) {
        if (params !== undefined && (typeof params !== "object" || Array.isArray(params))) {
          throw new Error("Invalid routine_no_update arguments.");
        }
        const rawIds = (await call.runRequestIds?.()) ?? [];
        const uniqueIds = [
          ...new Set(rawIds.filter((id): id is string => typeof id === "string" && id.length > 0)),
        ];
        if (uniqueIds.length !== 1) {
          return {
            content: [
              {
                type: "text",
                text:
                  uniqueIds.length === 0
                    ? "Could not identify a single routine run to mark quiet."
                    : "Multiple requests were coalesced into this run; routine_no_update only silences a single uncoalesced routine run.",
              },
            ],
            details: null,
          };
        }
        const requestId = uniqueIds[0]!;
        tracker.mark(botId, requestId);
        await call
          .appendEntry(BOT_ROUTINE_NO_UPDATE_ENTRY_KIND, { requestId })
          .catch(() => undefined);
        return {
          content: [
            {
              type: "text",
              text: "Quiet turn recorded. Reply with exactly [SILENT] and nothing else.",
            },
          ],
          details: null,
        };
      },
    }),
  };
}
