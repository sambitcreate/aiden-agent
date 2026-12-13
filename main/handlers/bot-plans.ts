import { BOT_PLAN_CHANNELS, parseBotPlanResponse } from "../../renderer/shared/bot-plans.js";
import type { BotPlans } from "../services/bot-plans/plans.js";
import { bindTrustedHandlers, singleArg } from "../trusted-ipc-core.js";
import type { BotPlanEndpoints } from "./bot-lazy-groups.js";
import type { GroupHandlers } from "./define-ipc-group.js";

export function createBotPlanHandlers<Event = unknown>(deps: {
  plans: Pick<BotPlans, "respond">;
}): GroupHandlers<BotPlanEndpoints, Event> {
  return {
    [BOT_PLAN_CHANNELS.respond]: {
      decode: singleArg(parseBotPlanResponse),
      handle: async (_event, { botId, planId, decision }) => ({
        result: await deps.plans.respond(botId, planId, decision),
      }),
    },
  };
}

/** A renderer may answer the captured plan, never supply its authority. */
export function registerBotPlanHandlers<Event = unknown>(deps: {
  handle(channel: string, handler: (event: Event, ...args: unknown[]) => unknown): void;
  plans: Pick<BotPlans, "respond">;
}): void {
  bindTrustedHandlers(deps.handle, createBotPlanHandlers(deps));
}
