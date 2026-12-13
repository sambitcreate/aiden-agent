// Hand-off cards from any desktop window.
//
// `bots:answerHandoff({ botId, waitId, outcome, note? })`: Done or Skip. The
// first valid answer wins.
// - `{ answered: true }`: the answer settled the card.
// - `{ answered: false }`: nothing waits under that `waitId` for that Bot any
//   more (answered elsewhere, withdrawn by Stop/Dismiss/delete/quit, or never
//   asked). Nothing is recorded.
// - Throws for a malformed request.
//
// `bots:openHandoff({ botId, waitId })`: the card's Open button
// (`bot-handoff-open.ts`). `{ opened: "none" }` once the card no longer waits.

import type { BotHandoffOpened } from "../services/bot-runtime/bot-handoff-open.js";
import type { BotHandoffs } from "../services/bot-runtime/bot-handoffs.js";
import { bindTrustedHandlers, singleArg } from "../trusted-ipc-core.js";
import type { BotHandoffEndpoints } from "./bot-lazy-groups.js";
import type { GroupHandlers } from "./define-ipc-group.js";
import { parseBotHandoffAnswer, parseBotHandoffOpen } from "./bot-params.js";

export const BOT_ANSWER_HANDOFF_CHANNEL = "bots:answerHandoff";
export const BOT_OPEN_HANDOFF_CHANNEL = "bots:openHandoff";

export interface BotHandoffHandlerPorts<Event = unknown> {
  handoffs: Pick<BotHandoffs, "answer">;
  /** Open the card for the person; `event` is the asking window's request. */
  open(botId: string, waitId: string, event: Event): Promise<BotHandoffOpened>;
}

export interface BotHandoffHandlerDependencies<
  Event = unknown,
> extends BotHandoffHandlerPorts<Event> {
  handle(channel: string, handler: (event: Event, ...args: unknown[]) => unknown): void;
}

export function createBotHandoffHandlers<Event = unknown>(
  dependencies: BotHandoffHandlerPorts<Event>,
): GroupHandlers<BotHandoffEndpoints, Event> {
  return {
    [BOT_ANSWER_HANDOFF_CHANNEL]: {
      decode: singleArg(parseBotHandoffAnswer),
      handle: async (_event, { botId, waitId, outcome, note }): Promise<{ answered: boolean }> => {
        const result = dependencies.handoffs.answer(botId, waitId, {
          outcome,
          ...(note === undefined ? {} : { note }),
        });
        if (result === "invalid") throw new Error("That answer doesn’t match the card.");
        return { answered: result === "answered" };
      },
    },
    [BOT_OPEN_HANDOFF_CHANNEL]: {
      decode: singleArg(parseBotHandoffOpen),
      handle: async (event, { botId, waitId }): Promise<{ opened: BotHandoffOpened }> => ({
        opened: await dependencies.open(botId, waitId, event),
      }),
    },
  };
}

export function registerBotHandoffHandlers<Event = unknown>(
  dependencies: BotHandoffHandlerDependencies<Event>,
): void {
  bindTrustedHandlers(dependencies.handle, createBotHandoffHandlers(dependencies));
}
