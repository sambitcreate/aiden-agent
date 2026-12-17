import { BOT_PLAN_CHANNELS, parseBotPlanResponse } from "../../renderer/shared/bot-plans.js";
import type { BotPlans } from "../services/bot-plans/plans.js";
import { singleArg } from "../trusted-ipc-core.js";
import type { BotPlanEndpoints } from "./bot-lazy-groups.js";
import type { GroupHandlers } from "./define-ipc-group.js";

/** A renderer may answer the captured plan, never supply its authority. */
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
