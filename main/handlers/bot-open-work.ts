import {
  BOT_OPEN_WORK_CHANNELS,
  parseBotOpenWorkId,
  parseBotOpenWorkMutation,
  type BotOpenWorkMutation,
  type BotOpenWorkResult,
  type BotOpenWorkSnapshot,
  type BotOpenWorkEvidence,
} from "../../renderer/shared/bot-open-work.js";
import { parseBotId } from "./bot-params.js";
import type { RendererDocumentOwner } from "../services/renderer-document-owner.js";
import { bindTrustedHandlers, singleArg } from "../trusted-ipc-core.js";
import type { BotOpenWorkEndpoints, BotOpenWorkMutateDecodedInput } from "./bot-lazy-groups.js";
import type { GroupHandlers } from "./define-ipc-group.js";

export interface BotOpenWorkOwnerPort {
  snapshot(botId: string): Promise<BotOpenWorkSnapshot>;
  mutateByPerson(botId: string, mutation: BotOpenWorkMutation): Promise<BotOpenWorkResult>;
  evidence(
    botId: string,
    id: string,
    kind: "source" | "result",
  ): Promise<BotOpenWorkEvidence | undefined>;
}

export interface BotOpenWorkHandlerPorts<Event> {
  owner(event: Event): Pick<RendererDocumentOwner, "isDestroyed">;
  service(): Promise<BotOpenWorkOwnerPort>;
}

function exactOpenWorkFields(value: unknown, allowed: readonly string[]): Record<string, unknown> {
  if (
    !value ||
    typeof value !== "object" ||
    Array.isArray(value) ||
    Object.keys(value).some((key) => !allowed.includes(key))
  ) {
    throw new Error("Invalid Open work request.");
  }
  return value as Record<string, unknown>;
}

function decodeOpenWorkSnapshot(value: unknown): { botId: string } {
  try {
    const data = exactOpenWorkFields(value, ["botId"]);
    return { botId: parseBotId(data.botId) };
  } catch {
    throw new Error("Invalid Open work request.");
  }
}

function decodeOpenWorkMutate(value: unknown): BotOpenWorkMutateDecodedInput {
  try {
    const data = exactOpenWorkFields(value, ["botId", "mutation"]);
    return {
      ok: true,
      botId: parseBotId(data.botId),
      mutation: parseBotOpenWorkMutation(data.mutation),
    };
  } catch {
    return {
      ok: false,
      rejection: {
        ok: false,
        code: "invalid",
        error: "Review this Open work change and try again.",
      },
    };
  }
}

function decodeOpenWorkEvidence(value: unknown): {
  botId: string;
  id: string;
  kind: "source" | "result";
} {
  try {
    const data = exactOpenWorkFields(value, ["botId", "id", "kind"]);
    const botId = parseBotId(data.botId);
    const id = parseBotOpenWorkId(data.id);
    if (data.kind !== "source" && data.kind !== "result") throw new Error("Invalid evidence.");
    return { botId, id, kind: data.kind };
  } catch {
    throw new Error("Invalid Open work request.");
  }
}

export function createBotOpenWorkHandlers<Event>(
  ports: BotOpenWorkHandlerPorts<Event>,
): GroupHandlers<BotOpenWorkEndpoints, Event> {
  const assertActive = (event: Event) => {
    if (ports.owner(event).isDestroyed())
      throw new Error("This Open work request came from an inactive application document.");
  };

  return {
    [BOT_OPEN_WORK_CHANNELS.snapshot]: {
      decode: singleArg(decodeOpenWorkSnapshot),
      handle: async (event, { botId }) => {
        assertActive(event);
        const service = await ports.service();
        return service.snapshot(botId);
      },
    },
    [BOT_OPEN_WORK_CHANNELS.mutate]: {
      decode: singleArg(decodeOpenWorkMutate),
      handle: async (event, decoded) => {
        assertActive(event);
        if (!decoded.ok) return decoded.rejection;
        const service = await ports.service();
        return service.mutateByPerson(decoded.botId, decoded.mutation);
      },
    },
    [BOT_OPEN_WORK_CHANNELS.evidence]: {
      decode: singleArg(decodeOpenWorkEvidence),
      handle: async (event, { botId, id, kind }) => {
        assertActive(event);
        const service = await ports.service();
        return (await service.evidence(botId, id, kind)) ?? null;
      },
    },
  };
}

export function registerBotOpenWorkHandlers<Event>(
  ports: BotOpenWorkHandlerPorts<Event> & {
    handle(channel: string, action: (event: Event, value: unknown) => Promise<unknown>): void;
  },
): void {
  bindTrustedHandlers(ports.handle, createBotOpenWorkHandlers(ports));
}
