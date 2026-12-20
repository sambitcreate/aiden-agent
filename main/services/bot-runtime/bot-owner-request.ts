// What the Auto judge may read as "what the owner asked for" (plan §3.2): only
// words the owner wrote. A person's own message counts, and so does the
// prompt of a routine they accepted. Anything else in a run's inputs (an
// event's payload, notes the Bot kept from earlier runs, a wake-up the Bot set
// itself, another Bot's message or a peer) could carry someone
// else's instructions, so a run that has any of it is never judged.

import { BOT_ROUTINE_NOTES_HEADER } from "../bot-routine-notes.js";
import { BOT_OPEN_WAITS_HEADER } from "../bot-waits/store.js";
import { EVENT_TRIGGER_BLOCK_PATTERN } from "../event-trigger-block.js";
import { botRoutinePromptOf } from "../scheduled-bot-routines.js";
import {
  BOT_PERSON_INPUT_KIND,
  BOT_ROUTINE_INPUT_KIND,
  parseBotRoutineInputOrigin,
} from "./bot-input-entry.js";
import { BOT_CHAT_BRIDGE_REQUEST_PREFIX } from "../../../renderer/shared/bot-messages.js";
import { botTurnOf } from "./bot-tool-policy.js";

export { BOT_CHAT_BRIDGE_REQUEST_PREFIX };

export interface BotRunInputForJudge {
  /** The submission's request id, when the host gave one. */
  requestId?: string;
  /** The input entry's kind and data. */
  kind: string;
  data?: unknown;
  /** The user text the input put in front of the model. */
  text: string;
}

/** A routine's event block, as `eventTriggerBlock` writes it. */
const EVENT_BLOCK = EVENT_TRIGGER_BLOCK_PATTERN;

/** Whether a request id can carry the owner's words: not another Bot, a peer, a chat bridge, a self-introduction or a wake-up the Bot set. */
function ownerRequestId(requestId: string | undefined): boolean {
  const turn = botTurnOf(requestId);
  return !(
    turn.botMessage ||
    turn.retiredIngress ||
    turn.peer ||
    turn.intro ||
    turn.chatBridge ||
    requestId?.startsWith("wake:") ||
    requestId?.startsWith(BOT_CHAT_BRIDGE_REQUEST_PREFIX)
  );
}

/**
 * Whether a run was started only by the owner's own messages: every input is
 * one the person sent, never a routine (even one they accepted), an event,
 * another Bot, a peer, a self-introduction or a wake-up. A run with
 * no known inputs is not. A Bot's claim that "the person asked" for something
 * counts only in such a run.
 */
export function botRunStartedByOwner(
  requestIds: readonly (string | undefined)[] | undefined,
): boolean {
  if (!requestIds || requestIds.length === 0) return false;
  return requestIds.every(
    (requestId) =>
      requestId !== undefined && ownerRequestId(requestId) && !botTurnOf(requestId).routine,
  );
}

/** The owner's own words in one input, or `undefined` when the input carries anyone else's. */
export function ownerWordsOf(input: BotRunInputForJudge): string | undefined {
  const turn = botTurnOf(input.requestId);
  if (!ownerRequestId(input.requestId)) return undefined;
  if (input.kind === BOT_ROUTINE_INPUT_KIND) {
    const data = input.data as { routineOrigin?: unknown } | undefined;
    const origin = parseBotRoutineInputOrigin(data?.routineOrigin);
    // No accepted-routine origin: a wake-up the Bot set, a model-authored
    // routine prompt the person never reviewed, or a labelled input.
    if (!origin || origin.kind === "event" || origin.modelAuthoredPrompt === true) return undefined;
    if (
      input.text.startsWith(BOT_ROUTINE_NOTES_HEADER) ||
      input.text.includes(BOT_OPEN_WAITS_HEADER) ||
      input.text.includes("<open_waits>") ||
      EVENT_BLOCK.test(input.text)
    )
      return undefined;
    return botRoutinePromptOf(input.text);
  }
  if (input.kind === BOT_PERSON_INPUT_KIND || input.kind === "pi.user") {
    if (turn.routine) return undefined;
    return input.text;
  }
  return undefined;
}

/** The owner's request for a run: every input's own words, or `undefined` when any input isn't only the owner's. */
export function ownerRequestOf(inputs: readonly BotRunInputForJudge[]): string | undefined {
  if (inputs.length === 0) return undefined;
  const words: string[] = [];
  for (const input of inputs) {
    const own = ownerWordsOf(input);
    if (own === undefined) return undefined;
    words.push(own);
  }
  return words.join("\n\n");
}
