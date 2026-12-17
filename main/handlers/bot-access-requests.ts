import type { BotAccessChoice } from "../../renderer/shared/bot-access-requests.js";
import { singleArg } from "../trusted-ipc-core.js";
import type { BotAccessRequestEndpoints } from "./bot-lazy-groups.js";
import type { GroupHandlers } from "./define-ipc-group.js";
import { parseBotAccessAnswer } from "./bot-params.js";

export const BOT_ANSWER_ACCESS_REQUEST_CHANNEL = "bots:answerAccessRequest";

/** Renderer answers carry only the Bot, current attempt and offered choice. */
export function createBotAccessRequestHandlers<Event = unknown>(deps: {
  answer(
    botId: string,
    waitId: string,
    choice: BotAccessChoice,
  ): Promise<{ answered: boolean; savedForFuture?: true }>;
}): GroupHandlers<BotAccessRequestEndpoints, Event> {
  return {
    [BOT_ANSWER_ACCESS_REQUEST_CHANNEL]: {
      decode: singleArg(parseBotAccessAnswer),
      handle: async (_event, { botId, waitId, choice }) => deps.answer(botId, waitId, choice),
    },
  };
}
