import {
  BOT_CONNECTOR_WATCH_CHANNELS as CHANNELS,
  type BotConnectorWatchRejection,
} from "../../renderer/shared/bot-connector-watches.js";
import { parseBotId } from "./bot-params.js";
import {
  BotConnectorWatchError,
  connectorFields,
  type BotConnectorWatchService,
} from "../services/bot-routine-events/connector-service.js";
import type { RendererDocumentOwner } from "../services/renderer-document-owner.js";
import { bindTrustedHandlers, singleArg } from "../trusted-ipc-core.js";
import type {
  BotConnectorWatchDecodedInput,
  BotConnectorWatchEndpoints,
} from "./bot-lazy-groups.js";
import type { GroupHandlers } from "./define-ipc-group.js";

const WATCH_FIELDS = [
  "botId",
  "id",
  "expectedRevision",
  "mutationId",
  "sourceChoiceId",
  "name",
  "prompt",
  "condition",
  "everyMinutes",
  "enabled",
] as const;

type ConnectorWatchMethod = Exclude<keyof typeof CHANNELS, "changed">;

function toWatchRejection(error: BotConnectorWatchError): BotConnectorWatchRejection {
  return {
    ok: false,
    code: error.code,
    message: error.message,
    ...(typeof error.details?.currentRevision === "string"
      ? { currentRevision: error.details.currentRevision }
      : {}),
    ...(error.details?.current
      ? { current: error.details.current as BotConnectorWatchRejection["current"] }
      : {}),
  };
}

function decodeWatchInput(
  method: ConnectorWatchMethod,
  input: unknown,
): BotConnectorWatchDecodedInput {
  try {
    const data = connectorFields(input, WATCH_FIELDS);
    const botId = parseBotId(data.botId);
    if (method === "discoverSources" || method === "list") {
      connectorFields(input, ["botId"]);
    }
    return { ok: true, botId, data };
  } catch (error) {
    if (!(error instanceof BotConnectorWatchError)) throw error;
    return { ok: false, rejection: toWatchRejection(error) };
  }
}

export interface BotConnectorWatchHandlerPorts<Event> {
  owner(event: Event): Pick<RendererDocumentOwner, "isDestroyed" | "onInvalidated">;
  service(): Promise<BotConnectorWatchService>;
}

export function createBotConnectorWatchHandlers<Event>(
  ports: BotConnectorWatchHandlerPorts<Event>,
): GroupHandlers<BotConnectorWatchEndpoints, Event> {
  const makeHandler = (method: ConnectorWatchMethod) => ({
    decode: singleArg((input) => decodeWatchInput(method, input)),
    handle: async (event: Event, decoded: BotConnectorWatchDecodedInput) => {
      const owner = ports.owner(event);
      if (owner.isDestroyed())
        throw new Error("This watch request came from an inactive renderer.");
      if (!decoded.ok) return decoded.rejection;
      const abort = new AbortController();
      const detach =
        method === "discoverSources" ? owner.onInvalidated(() => abort.abort()) : () => {};
      try {
        const service = await ports.service();
        if (method === "discoverSources") {
          const assertCurrent = () => {
            if (owner.isDestroyed() || abort.signal.aborted)
              throw new BotConnectorWatchError(
                "unavailable",
                "This source inspection's application document is no longer active.",
              );
          };
          assertCurrent();
          return await service.discoverSources(decoded.botId, {
            signal: abort.signal,
            assertCurrent,
          });
        }
        if (method === "list") {
          return await service.list(decoded.botId);
        }
        // Each concrete service method performs its own exact shape validation.
        return await (service[method] as (input: never) => Promise<unknown>)({
          ...decoded.data,
          botId: decoded.botId,
        } as never);
      } catch (error) {
        if (!(error instanceof BotConnectorWatchError)) throw error;
        return toWatchRejection(error);
      } finally {
        detach();
      }
    },
  });

  return {
    [CHANNELS.list]: makeHandler("list"),
    [CHANNELS.discoverSources]: makeHandler("discoverSources"),
    [CHANNELS.create]: makeHandler("create"),
    [CHANNELS.update]: makeHandler("update"),
    [CHANNELS.setEnabled]: makeHandler("setEnabled"),
    [CHANNELS.remove]: makeHandler("remove"),
    [CHANNELS.testCheck]: makeHandler("testCheck"),
    [CHANNELS.runNow]: makeHandler("runNow"),
  };
}

export function registerBotConnectorWatchHandlers<Event>(
  ports: BotConnectorWatchHandlerPorts<Event> & {
    handle(channel: string, handler: (event: Event, input: unknown) => Promise<unknown>): void;
  },
): void {
  bindTrustedHandlers(ports.handle, createBotConnectorWatchHandlers(ports));
}
