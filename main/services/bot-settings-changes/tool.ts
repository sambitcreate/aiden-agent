// The Bot's `update_bot` tool (plan §4.6). See `service.ts`.

import { Type } from "typebox";
import type { AgentTool } from "@earendil-works/pi-agent-core";
import type { JsonValue } from "@earendil-works/chord/json";
import { BOT_AVATAR_COLORS, BOT_AVATAR_SHAPES } from "../../../renderer/shared/bots.js";
import { UPDATE_BOT_TOOL_NAME } from "../../../renderer/shared/bot-settings-changes.js";
import type { BotToolCandidate } from "../bot-runtime/bot-tool-assembly.js";
import type { BotToolCall } from "../bot-runtime/tool-adapter.js";
import type { BotSettingsChangeService } from "./service.js";
import { botRunStartedByOwner } from "../bot-runtime/bot-owner-request.js";
import { botHistoryToolTaints } from "../bot-runtime/bot-tool-assembly.js";
import {
  BOT_MESSAGE_INPUT_KIND,
  BOT_PEER_INPUT_KIND,
  BOT_PERSON_INPUT_KIND,
  BOT_ROUTINE_INPUT_KIND,
  parseBotRoutineInputOrigin,
} from "../bot-runtime/bot-input-entry.js";
import { BOT_ROUTINE_NOTES_HEADER } from "../bot-routine-notes.js";
import { BOT_OPEN_WAITS_HEADER } from "../bot-waits/store.js";
import { EVENT_TRIGGER_BLOCK_PATTERN } from "../event-trigger-block.js";

/**
 * Whether the person alone started the calling run: both the run's execution
 * scope and the call's own run inputs say so. A routine, an event, another
 * Bot, a peer, a self-intro or a wake-up is not the person.
 */
export function updateBotOwnerStarted(
  scopeRequestIds: readonly (string | undefined)[] | undefined,
  runRequestIds: readonly (string | undefined)[] | undefined,
): boolean {
  return (
    botRunStartedByOwner(scopeRequestIds) &&
    (runRequestIds === undefined || botRunStartedByOwner(runRequestIds))
  );
}

function extractUserText(model: readonly unknown[] | undefined): string {
  if (!Array.isArray(model)) return "";
  const parts: string[] = [];
  for (const message of model) {
    if (!message || typeof message !== "object") continue;
    const typed = message as { role?: unknown; content?: unknown };
    if (typed.role !== "user") continue;
    if (typeof typed.content === "string") {
      parts.push(typed.content);
    } else if (Array.isArray(typed.content)) {
      for (const block of typed.content) {
        if (
          block &&
          typeof block === "object" &&
          typeof (block as { text?: unknown }).text === "string"
        ) {
          parts.push((block as { text: string }).text);
        }
      }
    }
  }
  return parts.join("\n");
}

function entryBringsOutsideContent(entry: {
  kind?: string;
  data?: unknown;
  model?: readonly { role?: string; toolName?: string; content?: unknown }[];
}): boolean {
  for (const message of entry.model ?? []) {
    if (
      message.role === "toolResult" &&
      typeof message.toolName === "string" &&
      botHistoryToolTaints(message.toolName)
    ) {
      return true;
    }
  }
  if (entry.kind === BOT_PEER_INPUT_KIND || entry.kind === BOT_MESSAGE_INPUT_KIND) {
    return true;
  }
  if (entry.kind === BOT_ROUTINE_INPUT_KIND) {
    const data = entry.data as { routineOrigin?: unknown } | undefined;
    const origin = parseBotRoutineInputOrigin(data?.routineOrigin);
    if (!origin || origin.kind === "event" || origin.modelAuthoredPrompt === true) {
      return true;
    }
    const text = extractUserText(entry.model);
    if (
      text.startsWith(BOT_ROUTINE_NOTES_HEADER) ||
      text.includes(BOT_OPEN_WAITS_HEADER) ||
      text.includes("<open_waits>") ||
      EVENT_TRIGGER_BLOCK_PATTERN.test(text)
    ) {
      return true;
    }
  }
  if (
    entry.kind !== undefined &&
    entry.kind !== BOT_PERSON_INPUT_KIND &&
    entry.kind !== "pi.user" &&
    entry.kind !== BOT_ROUTINE_INPUT_KIND &&
    (entry.model ?? []).some((message) => message.role === "user")
  ) {
    return true;
  }
  return false;
}

/**
 * Whether the current turn's committed entries brought content from outside
 * the owner's chat (a tainting tool result such as a web page, search, or
 * connector read, or a non-owner/untrusted input such as a peer message, Bot
 * message, event block, wake-up, or routine notes). Scans newest-first and
 * stops once the current owner turn's input boundary has been checked so
 * unrelated earlier turns do not permanently taint the durable session. A
 * conversation that can't be read counts as tainted.
 */
export async function updateBotReadOutside(
  call: Pick<BotToolCall, "entries" | "runInputIds">,
): Promise<boolean> {
  try {
    const entries = await call.entries();
    const runInputIds = call.runInputIds ? await call.runInputIds() : undefined;
    const remainingRunInputs =
      runInputIds && runInputIds.length > 0 ? new Set(runInputIds.map(String)) : undefined;

    for (const entry of entries) {
      if (entryBringsOutsideContent(entry)) return true;
      if (remainingRunInputs) {
        if (entry.id !== undefined && remainingRunInputs.has(String(entry.id))) {
          remainingRunInputs.delete(String(entry.id));
          if (remainingRunInputs.size === 0) break;
        }
      } else if (entry.kind === BOT_PERSON_INPUT_KIND || entry.kind === "pi.user") {
        break;
      }
    }
    return false;
  } catch {
    return true;
  }
}

const DESCRIPTION = [
  "Read or change your own settings. Call with no fields to read them, with the models you can switch to.",
  "Change a setting only when the person asked for it in this chat, or when you have no job yet and the person just told you what to do (then write yourself a short description and first instructions).",
  'You can change: name, description, look (color, shape), instructions, dailyCheckIns, notifications (perDay, quietHours), model (only one of the connected models this tool lists), computer ("shared", "new", or { kind: "shared" | "existing" | "new", ... } for a Linux Bot computer), and schedules (true to request enabling Schedules for this Bot).',
  "You can't change access, tools, connections, other Bots, Bot messaging, Mac Computer Use (computerMode), approvals, hooks or spending: the person changes those in your settings.",
  "The change waits on a card for the person to apply when they didn't start this run, when this chat has read content from outside it (a page, a search, an app's data), when it requests or switches a Linux computer, when it asks to enable schedules, or when it turns daily check-ins on or raises notifications a day.",
].join(" ");

export function updateBotCandidate(
  botId: string,
  ports: {
    service: Pick<BotSettingsChangeService, "call">;
    /** Whether the person alone started the calling run. */
    ownerStarted(call: BotToolCall): Promise<boolean>;
    /** Whether the calling conversation already read outside content; defaults to `updateBotReadOutside`. */
    readOutside?(call: BotToolCall): Promise<boolean>;
  },
): BotToolCandidate {
  const build = (call?: BotToolCall): AgentTool => ({
    name: UPDATE_BOT_TOOL_NAME,
    label: "Update settings",
    description: DESCRIPTION,
    parameters: Type.Object(
      {
        name: Type.Optional(Type.String()),
        description: Type.Optional(Type.String()),
        look: Type.Optional(
          Type.Object(
            {
              color: Type.Optional(
                Type.Union(BOT_AVATAR_COLORS.map((color) => Type.Literal(color))),
              ),
              shape: Type.Optional(
                Type.Union(BOT_AVATAR_SHAPES.map((shape) => Type.Literal(shape))),
              ),
            },
            { additionalProperties: false },
          ),
        ),
        instructions: Type.Optional(Type.String()),
        dailyCheckIns: Type.Optional(Type.Boolean()),
        notifications: Type.Optional(
          Type.Object(
            {
              perDay: Type.Optional(Type.Integer({ minimum: 0, maximum: 20 })),
              quietHours: Type.Optional(
                Type.Object(
                  {
                    enabled: Type.Optional(Type.Boolean()),
                    start: Type.Optional(Type.String()),
                    end: Type.Optional(Type.String()),
                  },
                  { additionalProperties: false },
                ),
              ),
            },
            { additionalProperties: false },
          ),
        ),
        model: Type.Optional(
          Type.Object(
            { providerId: Type.String(), modelId: Type.String() },
            { additionalProperties: false },
          ),
        ),
        computer: Type.Optional(
          Type.Union([
            Type.Literal("shared"),
            Type.Literal("new"),
            Type.Object({ kind: Type.Literal("shared") }, { additionalProperties: false }),
            Type.Object(
              { kind: Type.Literal("existing"), computerId: Type.String() },
              { additionalProperties: false },
            ),
            Type.Object(
              { kind: Type.Literal("new"), name: Type.Optional(Type.String()) },
              { additionalProperties: false },
            ),
          ]),
        ),
        schedules: Type.Optional(
          Type.Boolean({
            description:
              "Set to true to show the person a one-tap card to enable Schedules for this Bot.",
          }),
        ),
      },
      { additionalProperties: false },
    ),
    async execute(_id, input) {
      if (!call) throw new Error("update_bot needs its calling Bot conversation.");
      const owner = await ports.ownerStarted(call);
      const readOutside = owner ? await (ports.readOutside ?? updateBotReadOutside)(call) : false;
      call.signal.throwIfAborted();
      const text = await ports.service.call(botId, input, {
        owner,
        readOutside,
        append: (kind, data) => call.appendEntry(kind, data as JsonValue),
      });
      return { content: [{ type: "text", text }], details: null };
    },
  });
  // Unsafe to replay: a change applies once, so an interrupted call is never run again.
  return { tool: build(), replay: "unsafe", bind: (call) => build(call) };
}
