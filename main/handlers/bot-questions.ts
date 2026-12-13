// `bots:answerQuestion({ botId, waitId, answer })`: answer a Bot's waiting A–E
// question from any desktop window. The first valid answer wins.
//
// - `{ answered: true }`: the answer settled the question.
// - `{ answered: false }`: nothing waits under that `waitId` for that Bot any
//   more (answered elsewhere, withdrawn by Stop/Dismiss/delete/quit, or never
//   asked). Nothing is recorded.
// - Throws for a malformed request, or an answer the waiting question does not
//   accept (an option it does not have, a question index out of range).

import type { BotQuestions } from "../services/bot-runtime/bot-questions.js";
import { bindTrustedHandlers, singleArg } from "../trusted-ipc-core.js";
import type { BotQuestionEndpoints } from "./bot-lazy-groups.js";
import type { GroupHandlers } from "./define-ipc-group.js";
import { parseBotQuestionAnswer } from "./bot-params.js";

export const BOT_ANSWER_QUESTION_CHANNEL = "bots:answerQuestion";

export interface BotQuestionHandlerPorts {
  questions: Pick<BotQuestions, "answer">;
}

export interface BotQuestionHandlerDependencies extends BotQuestionHandlerPorts {
  handle(channel: string, handler: (event: unknown, ...args: unknown[]) => unknown): void;
}

export function createBotQuestionHandlers<Event = unknown>(
  dependencies: BotQuestionHandlerPorts,
): GroupHandlers<BotQuestionEndpoints, Event> {
  return {
    [BOT_ANSWER_QUESTION_CHANNEL]: {
      decode: singleArg(parseBotQuestionAnswer),
      handle: async (_event, { botId, waitId, answer }): Promise<{ answered: boolean }> => {
        const outcome = dependencies.questions.answer(botId, waitId, answer);
        if (outcome === "invalid") throw new Error("That answer doesn’t match the question.");
        return { answered: outcome === "answered" };
      },
    },
  };
}

export function registerBotQuestionHandlers(dependencies: BotQuestionHandlerDependencies): void {
  bindTrustedHandlers(dependencies.handle, createBotQuestionHandlers(dependencies));
}
