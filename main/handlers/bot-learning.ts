// What a Bot learned, from the desktop (spec 2026-10-27 §7 L5).
//
// - `bots:learning:get({ botId })`: lessons, recent changes, follow-ups, today's budget.
// - `bots:learning:undo({ botId, changeId })`: Undo one change; `conflict` when it changed since.
// - `bots:learning:undoInChat({ botId, target })`: the chat line's Undo (a correction lesson, or the newest tidy).
// - `bots:lessons:respond({ botId, lessonId, decision })`: Keep this or Not now.
// - `bots:lessons:remove({ botId, lessonId })`.

import { parseBotId } from "./bot-params.js";
import type { BotLearningOverview } from "../../renderer/shared/bot-learning-overview.js";
import { bindTrustedHandlers, singleArg } from "../trusted-ipc-core.js";
import type { BotLearningEndpoints } from "./bot-lazy-groups.js";
import type { GroupHandlers } from "./define-ipc-group.js";

const ID = /^[A-Za-z0-9-]{8,64}$/u;

function fields(value: unknown, allowed: readonly string[]): Record<string, unknown> {
  if (!value || typeof value !== "object" || Array.isArray(value))
    throw new Error("Invalid learning request.");
  const record = value as Record<string, unknown>;
  if (Object.keys(record).some((key) => !allowed.includes(key)))
    throw new Error("Invalid learning request.");
  return record;
}

function id(value: unknown): string {
  if (typeof value !== "string" || !ID.test(value)) throw new Error("Invalid learning id.");
  return value;
}

export interface BotLearningHandlerPorts {
  overview(botId: string): Promise<BotLearningOverview>;
  undo(botId: string, changeId: string): Promise<{ ok: true } | { ok: false; code: string }>;
  undoLesson(botId: string, lessonId: string): Promise<void>;
  respondLesson(
    botId: string,
    lessonId: string,
    decision: "keep" | "dismiss",
  ): Promise<"active" | "dismissed">;
  removeLesson(botId: string, lessonId: string): Promise<void>;
}

export interface BotLearningHandlerDependencies<Event = unknown> extends BotLearningHandlerPorts {
  handle(channel: string, handler: (event: Event, ...args: unknown[]) => unknown): void;
}

export function createBotLearningHandlers<Event = unknown>(
  deps: BotLearningHandlerPorts,
): GroupHandlers<BotLearningEndpoints, Event> {
  return {
    "bots:learning:get": {
      decode: singleArg((input) => ({ botId: parseBotId(fields(input, ["botId"]).botId) })),
      handle: async (_event, { botId }) => deps.overview(botId),
    },
    "bots:learning:undo": {
      decode: singleArg((input) => {
        const record = fields(input, ["botId", "changeId"]);
        return { botId: parseBotId(record.botId), changeId: id(record.changeId) };
      }),
      handle: async (_event, { botId, changeId }) => deps.undo(botId, changeId),
    },
    "bots:learning:undoInChat": {
      decode: singleArg((input) => {
        const record = fields(input, ["botId", "target"]);
        const botId = parseBotId(record.botId);
        const target = fields(record.target, ["kind", "lessonId", "changeId"]);
        if (target.kind === "lesson") {
          return { botId, kind: "lesson" as const, lessonId: id(target.lessonId) };
        }
        // The line's own change: never whichever tidy happens to be newest.
        if (target.kind === "change") {
          return { botId, kind: "change" as const, changeId: id(target.changeId) };
        }
        throw new Error("Invalid learning request.");
      }),
      handle: async (_event, parsed) => {
        if (parsed.kind === "lesson") {
          await deps.undoLesson(parsed.botId, parsed.lessonId);
          return { ok: true as const };
        }
        return deps.undo(parsed.botId, parsed.changeId);
      },
    },
    "bots:lessons:respond": {
      decode: singleArg((input) => {
        const record = fields(input, ["botId", "lessonId", "decision"]);
        if (record.decision !== "keep" && record.decision !== "dismiss")
          throw new Error("Invalid learning request.");
        return {
          botId: parseBotId(record.botId),
          lessonId: id(record.lessonId),
          decision: record.decision as "keep" | "dismiss",
        };
      }),
      handle: async (_event, { botId, lessonId, decision }) => ({
        status: await deps.respondLesson(botId, lessonId, decision),
      }),
    },
    "bots:lessons:remove": {
      decode: singleArg((input) => {
        const record = fields(input, ["botId", "lessonId"]);
        return { botId: parseBotId(record.botId), lessonId: id(record.lessonId) };
      }),
      handle: async (_event, { botId, lessonId }) => {
        await deps.removeLesson(botId, lessonId);
      },
    },
  };
}

export function registerBotLearningHandlers<Event = unknown>(
  deps: BotLearningHandlerDependencies<Event>,
): void {
  bindTrustedHandlers(deps.handle, createBotLearningHandlers(deps));
}
