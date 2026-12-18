import { createTrustedIpc } from "../platform.js";
import {
  BOT_ROUTINE_PROPOSAL_CHANNELS,
  type BotRoutineProposalRespondResult,
} from "../../renderer/shared/bot-routine-proposals.js";
import { parseBotRoutineProposalRespond } from "../services/bot-routine-proposals.js";
import { botRoutineProposals } from "../services/bot-routine-proposals-main.js";
import { botRoutineService } from "../services/scheduled-bot-routines-main.js";
import {
  parseBotRoutineBotId,
  parseBotRoutineCreate,
  parseBotRoutineDelete,
  parseBotRoutineRunNow,
  parseBotRoutineUpdate,
} from "../services/scheduled-bot-routines.js";
import { singleArg } from "../trusted-ipc-core.js";
import { BOT_ROUTINE_IPC_GROUP } from "./bot-lazy-groups.js";
import { bindTrustedIpcGroup } from "./define-ipc-group.js";

/**
 * Bot routine IPC. Every call names its Bot; a routine id from another Bot is
 * reported as missing. Raw cron never crosses this boundary.
 */
export function registerBotRoutineHandlers(): void {
  const registrar = createTrustedIpc();

  bindTrustedIpcGroup(BOT_ROUTINE_IPC_GROUP, registrar, {
    "bots:routines:list": {
      decode: singleArg(parseBotRoutineBotId),
      handle: (_event, botId) => botRoutineService.list(botId),
    },
    "bots:routines:create": {
      decode: singleArg(parseBotRoutineCreate),
      handle: (_event, input) => botRoutineService.create(input),
    },
    "bots:routines:update": {
      decode: singleArg(parseBotRoutineUpdate),
      handle: (_event, input) => botRoutineService.update(input),
    },
    "bots:routines:delete": {
      decode: singleArg(parseBotRoutineDelete),
      handle: (_event, input) => botRoutineService.delete(input),
    },
    // Run now, from the "skipped while paused" notice: starts one run and returns its id.
    "bots:routines:runNow": {
      decode: singleArg(parseBotRoutineRunNow),
      handle: (_event, input) => botRoutineService.runNow(input),
    },
    // Stop one running isolated routine without stopping the Bot's main chat or other routines.
    "bots:routines:stop": {
      decode: singleArg(parseBotRoutineRunNow),
      handle: async (_event, { botId, routineId }) => {
        const { botSessionRuntime } = await import("../services/bot-runtime/bot-session-main.js");
        return (await botSessionRuntime()).stopRoutine(botId, routineId);
      },
    },
    // Add routine / Not now on a card the Bot showed. A repeat returns the settled answer.
    // Accepting a link routine shows its link once, here only: the token never
    // reaches the Bot, the conversation or a phone.
    [BOT_ROUTINE_PROPOSAL_CHANNELS.respond]: {
      decode: singleArg(parseBotRoutineProposalRespond),
      handle: async (_event, input): Promise<BotRoutineProposalRespondResult> => {
        const { token, ...answer } = await botRoutineProposals.respond(input);
        if (token === undefined) return answer;
        const { botRoutineWebhookLink } =
          await import("../services/bot-routine-events/sources-main.js");
        return { ...answer, link: await botRoutineWebhookLink(token) };
      },
    },
  });
}
