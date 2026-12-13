// Profile → Rules over desktop IPC (plan §6.3).
//
// - `bots:rules:get(botId)` → `BotRulesView`: locked, built-in and custom
//   rules, with the revision every edit must name.
// - `bots:rules:update({ botId, revision, change })` → `BotRulesUpdateResult`.
//   A refused edit (stale revision, locked rule, invalid text, over the limit,
//   already removed) is a result with the current view, not a throw, so the
//   page can show its message; malformed input throws.

import {
  BOT_RULE_CHANNELS,
  type BotRulesUpdateResult,
  type BotRulesView,
} from "../../renderer/shared/bot-rules.js";
import type { BotRuleStore } from "../services/bot-rules/store.js";
import { bindTrustedHandlers, singleArg } from "../trusted-ipc-core.js";
import type { BotRuleEndpoints } from "./bot-lazy-groups.js";
import { requireBot } from "./bot-memory.js";
import { parseBotId, parseBotRulesUpdate } from "./bot-params.js";
import type { GroupHandlers } from "./define-ipc-group.js";

export interface BotRuleHandlerPorts {
  rules: Pick<BotRuleStore, "get" | "update">;
  /** Whether the Bot exists; rules of an unknown Bot are refused. */
  botExists(botId: string): Promise<boolean>;
}

export interface BotRuleHandlerDependencies extends BotRuleHandlerPorts {
  handle(channel: string, handler: (event: unknown, ...args: unknown[]) => unknown): void;
}

export function createBotRuleHandlers<Event = unknown>(
  ports: BotRuleHandlerPorts,
): GroupHandlers<BotRuleEndpoints, Event> {
  const knownBot = requireBot(ports.botExists);

  return {
    [BOT_RULE_CHANNELS.get]: {
      decode: singleArg(parseBotId),
      handle: async (_event, botId): Promise<BotRulesView> => {
        return ports.rules.get(await knownBot(botId));
      },
    },
    [BOT_RULE_CHANNELS.update]: {
      decode: singleArg(parseBotRulesUpdate),
      handle: async (_event, parsed): Promise<BotRulesUpdateResult> => {
        await knownBot(parsed.botId);
        return ports.rules.update(parsed.botId, parsed.revision, parsed.change);
      },
    },
  };
}

export function registerBotRuleHandlers(dependencies: BotRuleHandlerDependencies): void {
  bindTrustedHandlers(dependencies.handle, createBotRuleHandlers(dependencies));
}
