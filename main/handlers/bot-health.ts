// A Bot's health from the desktop profile.
//
// - `bots:health:report({ botId })`: the newest check report, or null when
//   the Bot was not checked since Aiden started.
// - `bots:health:check({ botId })`: run the checks now (the person pressed
//   Check now). It may refresh a sign-in and connect the Bot's services, the
//   same as the pre-fire check; it never starts a Bot computer.

import { BOT_HEALTH_CHANNELS, type BotHealthReport } from "../../renderer/shared/bot-health.js";
import { bindTrustedHandlers, singleArg } from "../trusted-ipc-core.js";
import type { BotHealthEndpoints } from "./bot-lazy-groups.js";
import type { GroupHandlers } from "./define-ipc-group.js";
import { parseBotId } from "./bot-params.js";

function parseBotHealthInput(input: unknown): { botId: string } {
  if (!input || typeof input !== "object" || Array.isArray(input))
    throw new Error("Invalid bot health fields.");
  const fields = input as Record<string, unknown>;
  if (Object.keys(fields).some((key) => key !== "botId"))
    throw new Error("Invalid bot health fields.");
  return { botId: parseBotId(fields.botId) };
}

export interface BotHealthHandlerPorts {
  report(botId: string): BotHealthReport | undefined;
  check(botId: string): Promise<BotHealthReport>;
}

export interface BotHealthHandlerDependencies<Event = unknown> extends BotHealthHandlerPorts {
  handle(channel: string, handler: (event: Event, ...args: unknown[]) => unknown): void;
}

export function createBotHealthHandlers<Event = unknown>(
  dependencies: BotHealthHandlerPorts,
): GroupHandlers<BotHealthEndpoints, Event> {
  return {
    [BOT_HEALTH_CHANNELS.report]: {
      decode: singleArg(parseBotHealthInput),
      handle: async (_event, { botId }): Promise<BotHealthReport | null> =>
        dependencies.report(botId) ?? null,
    },
    [BOT_HEALTH_CHANNELS.check]: {
      decode: singleArg(parseBotHealthInput),
      handle: async (_event, { botId }): Promise<BotHealthReport> => dependencies.check(botId),
    },
  };
}

export function registerBotHealthHandlers<Event = unknown>(
  dependencies: BotHealthHandlerDependencies<Event>,
): void {
  bindTrustedHandlers(dependencies.handle, createBotHealthHandlers(dependencies));
}
