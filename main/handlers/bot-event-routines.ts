// Event routines from the Bot profile (spec §6 P1).
//
// - `bots:eventRoutines:list({ botId })`: this Bot's event routines.
// - `bots:eventRoutines:create({ botId, name, prompt, trigger })`: a new one.
//   A webhook routine answers with its link once; only a hash is kept.
// - `bots:eventRoutines:update({ botId, id, name?, prompt?, trigger?, enabled?, approveOwnerUrl?, expectedTrigger? })`.
//   `expectedTrigger` is the trigger the editor opened with; a watch whose source
//   changed since is refused instead of saved.
// - `bots:eventRoutines:remove({ botId, id })`.
// - `bots:eventRoutines:rotateLink({ botId, id })`: a new link; the old one stops working.

import type {
  BotEventRoutineStore,
  BotEventRoutineView,
} from "../services/bot-routine-events/store.js";
import { viewOf } from "../services/bot-routine-events/store.js";
import {
  parseBotRoutineTrigger,
  type BotRoutineTrigger,
} from "../../renderer/shared/bot-routine-trigger.js";
import { parseBotId } from "./bot-params.js";
import { bindTrustedHandlers, singleArg } from "../trusted-ipc-core.js";
import type { BotEventRoutineEndpoints } from "./bot-lazy-groups.js";
import type { GroupHandlers } from "./define-ipc-group.js";

export const BOT_EVENT_ROUTINE_CHANNELS = {
  list: "bots:eventRoutines:list",
  create: "bots:eventRoutines:create",
  update: "bots:eventRoutines:update",
  remove: "bots:eventRoutines:remove",
  rotateLink: "bots:eventRoutines:rotateLink",
} as const;

const ROUTINE_ID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/iu;

function fields(value: unknown, allowed: readonly string[]): Record<string, unknown> {
  if (!value || typeof value !== "object" || Array.isArray(value))
    throw new Error("Invalid event routine request.");
  const record = value as Record<string, unknown>;
  if (Object.keys(record).some((key) => !allowed.includes(key)))
    throw new Error("Invalid event routine request.");
  return record;
}

function routineId(value: unknown): string {
  if (typeof value !== "string" || !ROUTINE_ID.test(value))
    throw new Error("Invalid event routine id.");
  return value;
}

function text(value: unknown): string {
  if (typeof value !== "string") throw new Error("Invalid event routine request.");
  return value;
}

function rendererTrigger(value: unknown): BotRoutineTrigger {
  const trigger = parseBotRoutineTrigger(value);
  if (trigger.kind === "watch") {
    const { agentProposed: _agentProposed, ...rest } = trigger;
    return rest;
  }
  return trigger;
}

export interface BotEventRoutineHandlerPorts {
  store: Pick<BotEventRoutineStore, "list" | "create" | "update" | "remove" | "rotateToken">;
  /** The link a person can call, from the Remote listener's address; null when Aiden Remote is off. */
  linkFor(token: string): Promise<string | null>;
  changed(botId: string): void;
}

export interface BotEventRoutineHandlerDependencies<
  Event = unknown,
> extends BotEventRoutineHandlerPorts {
  handle(channel: string, handler: (event: Event, ...args: unknown[]) => unknown): void;
}

function decodeEventRoutineList(input: unknown): { botId: string } {
  const { botId } = fields(input, ["botId"]);
  return { botId: parseBotId(botId) };
}

function decodeEventRoutineCreate(input: unknown): {
  botId: string;
  name: string;
  prompt: string;
  trigger: BotRoutineTrigger;
} {
  const record = fields(input, ["botId", "name", "prompt", "trigger"]);
  const botId = parseBotId(record.botId);
  const trigger = rendererTrigger(record.trigger);
  if (trigger.kind === "watch" && trigger.source.type === "connector")
    throw new Error("Create a connector watch through its approved source controls.");
  return {
    botId,
    name: text(record.name),
    prompt: text(record.prompt),
    trigger,
  };
}

function decodeEventRoutineUpdate(input: unknown): {
  botId: string;
  id: string;
  name?: string;
  prompt?: string;
  trigger?: BotRoutineTrigger;
  enabled?: boolean;
  approveOwnerUrl?: true;
  expectedTrigger?: BotRoutineTrigger;
} {
  const record = fields(input, [
    "botId",
    "id",
    "name",
    "prompt",
    "trigger",
    "enabled",
    "approveOwnerUrl",
    "expectedTrigger",
  ]);
  const botId = parseBotId(record.botId);
  if (record.enabled !== undefined && typeof record.enabled !== "boolean")
    throw new Error("Invalid event routine request.");
  if (record.approveOwnerUrl !== undefined && record.approveOwnerUrl !== true)
    throw new Error("Invalid event routine request.");
  const trigger = record.trigger === undefined ? undefined : rendererTrigger(record.trigger);
  if (trigger?.kind === "watch" && trigger.source.type === "connector")
    throw new Error("Edit a connector watch through its approved source controls.");
  const expectedTrigger =
    record.expectedTrigger === undefined
      ? undefined
      : parseBotRoutineTrigger(record.expectedTrigger);
  if (
    record.approveOwnerUrl === true &&
    (trigger?.kind !== "watch" || trigger.source.type !== "url")
  ) {
    throw new Error("Invalid event routine request.");
  }
  return {
    botId,
    id: routineId(record.id),
    ...(record.name !== undefined ? { name: text(record.name) } : {}),
    ...(record.prompt !== undefined ? { prompt: text(record.prompt) } : {}),
    ...(trigger !== undefined ? { trigger } : {}),
    ...(record.enabled !== undefined ? { enabled: record.enabled as boolean } : {}),
    ...(record.approveOwnerUrl === true ? { approveOwnerUrl: true as const } : {}),
    ...(expectedTrigger !== undefined ? { expectedTrigger } : {}),
  };
}

function decodeEventRoutineId(input: unknown): { botId: string; id: string } {
  const record = fields(input, ["botId", "id"]);
  return { botId: parseBotId(record.botId), id: routineId(record.id) };
}

export function createBotEventRoutineHandlers<Event = unknown>(
  ports: BotEventRoutineHandlerPorts,
): GroupHandlers<BotEventRoutineEndpoints, Event> {
  return {
    [BOT_EVENT_ROUTINE_CHANNELS.list]: {
      decode: singleArg(decodeEventRoutineList),
      handle: async (_event, { botId }): Promise<BotEventRoutineView[]> => {
        return (await ports.store.list(botId)).map(viewOf);
      },
    },
    [BOT_EVENT_ROUTINE_CHANNELS.create]: {
      decode: singleArg(decodeEventRoutineCreate),
      handle: async (_event, { botId, name, prompt, trigger }) => {
        const { routine, token } = await ports.store.create(botId, {
          name,
          prompt,
          trigger,
        });
        ports.changed(botId);
        return {
          routine: viewOf(routine),
          ...(token ? { link: await ports.linkFor(token), token } : {}),
        };
      },
    },
    [BOT_EVENT_ROUTINE_CHANNELS.update]: {
      decode: singleArg(decodeEventRoutineUpdate),
      handle: async (
        _event,
        { botId, id, name, prompt, trigger, enabled, approveOwnerUrl, expectedTrigger },
      ): Promise<BotEventRoutineView> => {
        const routine = await ports.store.update(botId, id, {
          ...(name !== undefined ? { name } : {}),
          ...(prompt !== undefined ? { prompt } : {}),
          ...(trigger !== undefined ? { trigger } : {}),
          ...(enabled !== undefined ? { enabled } : {}),
          ...(approveOwnerUrl === true ? { approveOwnerUrl: true as const } : {}),
          ...(expectedTrigger !== undefined ? { expectedTrigger } : {}),
        });
        ports.changed(botId);
        return viewOf(routine);
      },
    },
    [BOT_EVENT_ROUTINE_CHANNELS.remove]: {
      decode: singleArg(decodeEventRoutineId),
      handle: async (_event, { botId, id }): Promise<{ removed: boolean }> => {
        const removed = await ports.store.remove(botId, id);
        ports.changed(botId);
        return { removed };
      },
    },
    [BOT_EVENT_ROUTINE_CHANNELS.rotateLink]: {
      decode: singleArg(decodeEventRoutineId),
      handle: async (_event, { botId, id }): Promise<{ link: string | null; token: string }> => {
        const token = await ports.store.rotateToken(botId, id);
        return { link: await ports.linkFor(token), token };
      },
    },
  };
}

export function registerBotEventRoutineHandlers<Event = unknown>(
  dependencies: BotEventRoutineHandlerDependencies<Event>,
): void {
  bindTrustedHandlers(dependencies.handle, createBotEventRoutineHandlers(dependencies));
}
