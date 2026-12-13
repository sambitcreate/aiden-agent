// Profile → Memory over desktop IPC (spec 2026-10-09 §12).
//
// - `bots:memory:get(botId)` → `BotMemoryView`.
// - `bots:memory:edit({ botId, edit })` → `BotMemoryEditResult`. A refused
//   edit (stale entry, over budget, blocked, invalid) is a result, not a
//   throw, so the page can show its message; malformed input throws.
// - `bots:memory:changed` is pushed to every window by the memory service on
//   any write (`bot-memory-main.ts`).

import {
  BOT_MEMORY_CHANNELS,
  type BotMemoryEditResult,
  type BotMemoryView,
} from "../../renderer/shared/bot-memory.js";
import type { BotMemoryService } from "../services/bot-memory/service.js";
import { bindTrustedHandlers, singleArg } from "../trusted-ipc-core.js";
import type { BotMemoryEndpoints } from "./bot-lazy-groups.js";
import type { GroupHandlers } from "./define-ipc-group.js";
import { parseBotId, parseBotMemoryEdit } from "./bot-params.js";

export interface BotMemoryHandlerPorts {
  memory: Pick<BotMemoryService, "view" | "edit">;
  /** Whether the Bot exists; memory of an unknown Bot is refused. */
  botExists(botId: string): Promise<boolean>;
}

export interface BotMemoryHandlerDependencies extends BotMemoryHandlerPorts {
  handle(channel: string, handler: (event: unknown, ...args: unknown[]) => unknown): void;
}

/**
 * `botExists` for a Bot lookup, such as the Bot application service, that
 * answers `null` (or `undefined`) for a Bot it doesn't have.
 */
export function botExistsIn(bots: {
  get(botId: string): Promise<unknown>;
}): (botId: string) => Promise<boolean> {
  return async (botId) => (await bots.get(botId)) != null;
}

export function requireBot(
  botExists: (botId: string) => Promise<boolean>,
): (raw: unknown) => Promise<string> {
  return async (raw) => {
    const botId = parseBotId(raw);
    if (!(await botExists(botId))) throw new Error("This Bot no longer exists.");
    return botId;
  };
}

export function createBotMemoryHandlers<Event = unknown>(
  dependencies: BotMemoryHandlerPorts,
): GroupHandlers<BotMemoryEndpoints, Event> {
  const knownBot = requireBot(dependencies.botExists);

  return {
    [BOT_MEMORY_CHANNELS.get]: {
      decode: singleArg(parseBotId),
      handle: async (_event, botId): Promise<BotMemoryView> =>
        dependencies.memory.view(await knownBot(botId)),
    },
    [BOT_MEMORY_CHANNELS.edit]: {
      decode: singleArg(parseBotMemoryEdit),
      handle: async (_event, parsed): Promise<BotMemoryEditResult> => {
        await knownBot(parsed.botId);
        return dependencies.memory.edit(parsed);
      },
    },
  };
}

export function registerBotMemoryHandlers(dependencies: BotMemoryHandlerDependencies): void {
  bindTrustedHandlers(dependencies.handle, createBotMemoryHandlers(dependencies));
}
