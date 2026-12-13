// Pause and resume a Bot from the Mac (plan §7).
//
// - `bots:pause(botId)`: stop the Bot's turn where it stands and refuse new
//   turns until the person resumes it. Idempotent: pausing a paused Bot keeps
//   its first time. Returns the Bot's state (`{ kind: "paused", ... }`).
// - `bots:unpause(botId)`: lift the pause. A turn the pause cut short reads as
//   interrupted until the person resumes or dismisses it. Returns the state.
// - Throws for a malformed Bot id, a Bot that does not exist (pause only), or
//   an unreadable pause file. Unpausing a Bot that is gone is a harmless no-op.

import type {
  BotSessionService,
  BotSessionState,
} from "../services/bot-runtime/bot-session-service.js";
import { bindTrustedHandlers, singleArg } from "../trusted-ipc-core.js";
import type { BotPauseEndpoints } from "./bot-lazy-groups.js";
import type { GroupHandlers } from "./define-ipc-group.js";
import { parseBotId } from "./bot-params.js";

export const BOT_PAUSE_CHANNEL = "bots:pause";
export const BOT_UNPAUSE_CHANNEL = "bots:unpause";

export interface BotPauseHandlerPorts {
  runtime: () => Promise<Pick<BotSessionService, "pause" | "unpause">>;
  /**
   * The Bot's stored record, or `null`/`undefined` when there is none (the Bot
   * store answers `null`), so a stray id never leaves a pause behind.
   */
  getBot(botId: string): Promise<object | null | undefined>;
}

export interface BotPauseHandlerDependencies extends BotPauseHandlerPorts {
  handle(channel: string, handler: (event: unknown, ...args: unknown[]) => unknown): void;
}

export function createBotPauseHandlers<Event = unknown>(
  dependencies: BotPauseHandlerPorts,
): GroupHandlers<BotPauseEndpoints, Event> {
  return {
    [BOT_PAUSE_CHANNEL]: {
      decode: singleArg(parseBotId),
      handle: async (_event, botId): Promise<BotSessionState> => {
        if ((await dependencies.getBot(botId)) == null)
          throw new Error("This Bot no longer exists.");
        return (await dependencies.runtime()).pause(botId, "mac");
      },
    },
    [BOT_UNPAUSE_CHANNEL]: {
      decode: singleArg(parseBotId),
      handle: async (_event, botId): Promise<BotSessionState> =>
        (await dependencies.runtime()).unpause(botId),
    },
  };
}

export function registerBotPauseHandlers(dependencies: BotPauseHandlerDependencies): void {
  bindTrustedHandlers(dependencies.handle, createBotPauseHandlers(dependencies));
}
