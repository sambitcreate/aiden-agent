import {
  parseBotPeerId,
  parseBotPeerMutation,
  parseBotPeerStopMutation,
  parseBotPeerSettings,
  parseBotPeerCatalog,
  parseBotPeerMutationResult,
  parseBotPeerExchangeList,
  parseBotPeerExchangeDetail,
  parseBotPeerStopResult,
  parseBotPeerEvidence,
  type BotPeerSettings,
  type BotPeerCatalog,
  type BotPeerMutation,
  type BotPeerMutationResult,
  type BotPeerExchangeList,
  type BotPeerExchangeDetail,
  type BotPeerStopMutation,
  type BotPeerStopResult,
  type BotPeerEvidence,
} from "../../renderer/shared/bot-peers.js";
import type { RendererDocumentOwner } from "../services/renderer-document-owner.js";
import { bindTrustedHandlers, singleArg } from "../trusted-ipc-core.js";
import type { BotPeerEndpoints } from "./bot-lazy-groups.js";
import type { GroupHandlers } from "./define-ipc-group.js";

export interface BotPeerInvocation {
  signal: AbortSignal;
  assertCurrent(): void | Promise<void>;
}
export interface BotPeerOwnerPort {
  settings(botId: string): Promise<BotPeerSettings>;
  catalog(botId: string): Promise<BotPeerCatalog>;
  mutate(
    botId: string,
    input: BotPeerMutation,
    lifetime: BotPeerInvocation,
  ): Promise<BotPeerMutationResult>;
  exchanges(botId: string): Promise<BotPeerExchangeList>;
  exchange(botId: string, exchangeId: string): Promise<BotPeerExchangeDetail | undefined>;
  stop(
    botId: string,
    exchangeId: string,
    input: BotPeerStopMutation,
    lifetime: BotPeerInvocation,
  ): Promise<BotPeerStopResult>;
  evidence(
    botId: string,
    exchangeId: string,
    kind: "source" | "result",
  ): Promise<BotPeerEvidence | undefined>;
}

export function assertBotPeerExchangeOwner(
  botId: string,
  id: string,
  value: BotPeerExchangeDetail,
): void {
  if (
    value.id !== id ||
    (value.direction === "sent" ? value.sender : value.recipient).botId !== botId
  )
    throw new Error("The peer exchange belongs to another Bot.");
}

export interface BotPeerHandlerPorts<Event> {
  owner(event: Event): Pick<RendererDocumentOwner, "isDestroyed" | "onInvalidated">;
  service(): Promise<BotPeerOwnerPort>;
}

function exactPeerFields(raw: unknown, keys: readonly string[]): Record<string, unknown> {
  if (!raw || typeof raw !== "object" || Array.isArray(raw))
    throw new Error("Invalid Bot messaging request.");
  const input = raw as Record<string, unknown>;
  if (
    Object.keys(input).length !== keys.length ||
    Object.keys(input).some((key) => !keys.includes(key))
  )
    throw new Error("Invalid Bot messaging request.");
  return input;
}

function decodePeerBotOnly(raw: unknown): { botId: string } {
  const input = exactPeerFields(raw, ["botId"]);
  return { botId: parseBotPeerId(input.botId) };
}

function decodePeerExchange(raw: unknown): { botId: string; exchangeId: string } {
  const input = exactPeerFields(raw, ["botId", "exchangeId"]);
  return {
    botId: parseBotPeerId(input.botId),
    exchangeId: parseBotPeerId(input.exchangeId),
  };
}

function decodePeerEvidence(raw: unknown): {
  botId: string;
  exchangeId: string;
  kind: "source" | "result";
} {
  const input = exactPeerFields(raw, ["botId", "exchangeId", "kind"]);
  const botId = parseBotPeerId(input.botId);
  const exchangeId = parseBotPeerId(input.exchangeId);
  if (input.kind !== "source" && input.kind !== "result")
    throw new Error("Invalid exchange evidence.");
  return { botId, exchangeId, kind: input.kind };
}

/** A renderer supplies an owner command, never delegation provenance. */
export function createBotPeerHandlers<Event>(
  ports: BotPeerHandlerPorts<Event>,
): GroupHandlers<BotPeerEndpoints, Event> {
  async function withLifetime<T>(
    event: Event,
    run: (service: BotPeerOwnerPort, lifetime: BotPeerInvocation) => Promise<T>,
  ): Promise<T> {
    const owner = ports.owner(event),
      controller = new AbortController();
    const current = () => {
      controller.signal.throwIfAborted();
      if (owner.isDestroyed()) throw new Error("The application document is no longer active.");
    };
    current();
    const detach = owner.onInvalidated(() => controller.abort());
    try {
      const service = await ports.service();
      current();
      const value = await run(service, {
        signal: controller.signal,
        assertCurrent: current,
      });
      current();
      return value;
    } finally {
      detach();
      controller.abort();
    }
  }

  return {
    "bots:peers:settings": {
      decode: singleArg(decodePeerBotOnly),
      handle: (event, { botId }) =>
        withLifetime(event, async (service) => {
          const result = parseBotPeerSettings(await service.settings(botId));
          if (result.botId !== botId) throw new Error("Bot messaging settings changed owner.");
          return result;
        }),
    },
    "bots:peers:catalog": {
      decode: singleArg(decodePeerBotOnly),
      handle: (event, { botId }) =>
        withLifetime(event, async (service) => {
          const result = parseBotPeerCatalog(await service.catalog(botId));
          if (result.botId !== botId) throw new Error("The Bot catalog changed owner.");
          return result;
        }),
    },
    "bots:peers:mutate": {
      decode: singleArg(parseBotPeerMutation),
      handle: (event, mutation) =>
        withLifetime(event, async (service, lifetime) => {
          const result = parseBotPeerMutationResult(
            await service.mutate(mutation.botId, mutation, lifetime),
          );
          if (
            (result.ok && result.mutationId !== mutation.mutationId) ||
            (result.snapshot && result.snapshot.botId !== mutation.botId)
          )
            throw new Error("The Bot pair receipt changed owner.");
          return result;
        }),
    },
    "bots:peers:exchanges": {
      decode: singleArg(decodePeerBotOnly),
      handle: (event, { botId }) =>
        withLifetime(event, async (service) => {
          const result = parseBotPeerExchangeList(await service.exchanges(botId));
          if (result.botId !== botId) throw new Error("The exchange list changed owner.");
          return result;
        }),
    },
    "bots:peers:exchange": {
      decode: singleArg(decodePeerExchange),
      handle: (event, { botId, exchangeId }) =>
        withLifetime(event, async (service) => {
          const raw = await service.exchange(botId, exchangeId);
          const result = raw === undefined ? null : parseBotPeerExchangeDetail(raw);
          if (result) assertBotPeerExchangeOwner(botId, exchangeId, result);
          return result;
        }),
    },
    "bots:peers:stop": {
      decode: singleArg(parseBotPeerStopMutation),
      handle: (event, stop) =>
        withLifetime(event, async (service, lifetime) => {
          const result = parseBotPeerStopResult(
            await service.stop(stop.botId, stop.exchangeId, stop, lifetime),
          );
          if (result.ok && result.mutationId !== stop.mutationId)
            throw new Error("The exchange Stop receipt changed.");
          if (result.exchange)
            assertBotPeerExchangeOwner(stop.botId, stop.exchangeId, result.exchange);
          return result;
        }),
    },
    "bots:peers:evidence": {
      decode: singleArg(decodePeerEvidence),
      handle: (event, { botId, exchangeId, kind }) =>
        withLifetime(event, async (service) => {
          const raw = await service.evidence(botId, exchangeId, kind);
          const result = raw === undefined ? null : parseBotPeerEvidence(raw);
          if (result && (result.exchangeId !== exchangeId || result.kind !== kind))
            throw new Error("The exchange evidence changed owner.");
          return result;
        }),
    },
  };
}

/** A renderer supplies an owner command, never delegation provenance. */
export function registerBotPeerHandlers<Event>(
  ports: BotPeerHandlerPorts<Event> & {
    handle(channel: string, handler: (event: Event, input: unknown) => Promise<unknown>): void;
  },
): void {
  bindTrustedHandlers(ports.handle, createBotPeerHandlers(ports));
}
