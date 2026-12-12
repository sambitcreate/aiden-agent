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

/**
 * Whether the calling conversation's committed tool results already brought
 * content from outside the chat (a page, a search, an app's data), earlier
 * turns included, since the model may still hold it. A conversation that
 * can't be read counts as having read it.
 */
export async function updateBotReadOutside(call: Pick<BotToolCall, "entries">): Promise<boolean> {
  try {
    for (const entry of await call.entries()) {
      for (const message of entry.model ?? []) {
        if (
          message.role === "toolResult" &&
          typeof message.toolName === "string" &&
          botHistoryToolTaints(message.toolName)
        )
          return true;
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
