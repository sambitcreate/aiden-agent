import type { BotRoutineModelDirectory } from "../../renderer/shared/bot-routine-model-directory.js";
import type { BotExecutionResumeStatus } from "../../renderer/shared/bot-execution-resume.js";
import type { RendererDocumentOwner } from "../services/renderer-document-owner.js";
import {
  parseBotRoutineModelId,
  parseBotRoutineModelSave,
  type BotRoutineModelCatalog,
  type BotRoutineModelResult,
  type BotRoutineModelSave,
  type BotRoutineModelSettings,
  type BotRoutineModelRun,
} from "../../renderer/shared/bot-routine-models.js";
import { bindTrustedHandlers, singleArg } from "../trusted-ipc-core.js";
import type { BotRoutineModelEndpoints } from "./bot-lazy-groups.js";
import type { GroupHandlers } from "./define-ipc-group.js";

export interface BotRoutineModelInvocation {
  signal: AbortSignal;
  assertCurrent(): void | Promise<void>;
}
export interface BotRoutineModelSettingsPort {
  listRoutines(botId: string): Promise<BotRoutineModelDirectory>;
  resumeStatus(botId: string): Promise<BotExecutionResumeStatus>;
  read(botId: string, routineId: string): Promise<BotRoutineModelSettings>;
  catalog(botId: string, routineId: string): Promise<BotRoutineModelCatalog>;
  readRuns(botId: string, routineId: string): Promise<BotRoutineModelRun[]>;
  save(
    input: BotRoutineModelSave,
    lifetime: BotRoutineModelInvocation,
  ): Promise<BotRoutineModelResult>;
}

export interface BotRoutineModelHandlerPorts<Event> {
  owner(event: Event): Pick<RendererDocumentOwner, "isDestroyed" | "onInvalidated">;
  service(): Promise<BotRoutineModelSettingsPort>;
}

function decodeBotOnly(input: unknown): { botId: string } {
  if (
    !input ||
    typeof input !== "object" ||
    Array.isArray(input) ||
    Object.keys(input).length !== 1 ||
    !("botId" in input)
  )
    throw new Error("Invalid Bot resume request.");
  return { botId: parseBotRoutineModelId((input as { botId: unknown }).botId) };
}

function decodeBotAndRoutine(input: unknown): { botId: string; routineId: string } {
  if (
    !input ||
    typeof input !== "object" ||
    Array.isArray(input) ||
    Object.keys(input).length !== 2 ||
    Object.keys(input).some((key) => key !== "botId" && key !== "routineId")
  )
    throw new Error("Invalid routine model request.");
  const raw = input as Record<string, unknown>;
  return {
    botId: parseBotRoutineModelId(raw.botId),
    routineId: parseBotRoutineModelId(raw.routineId),
  };
}

/** The active person can authorize a routine choice; JSON never carries that authority. */
export function createBotRoutineModelHandlers<Event>(
  ports: BotRoutineModelHandlerPorts<Event>,
): GroupHandlers<BotRoutineModelEndpoints, Event> {
  async function withLifetime<T>(
    event: Event,
    run: (service: BotRoutineModelSettingsPort, lifetime: BotRoutineModelInvocation) => Promise<T>,
  ): Promise<T> {
    const owner = ports.owner(event);
    const controller = new AbortController();
    const current = () => {
      controller.signal.throwIfAborted();
      if (owner.isDestroyed()) throw new Error("The application document is no longer active.");
    };
    current();
    const detach = owner.onInvalidated(() => controller.abort());
    try {
      current();
      const service = await ports.service();
      current();
      const result = await run(service, {
        signal: controller.signal,
        assertCurrent: current,
      });
      current();
      return result;
    } finally {
      detach();
      controller.abort();
    }
  }

  return {
    "bots:routineModels:read": {
      decode: singleArg(decodeBotAndRoutine),
      handle: (event, { botId, routineId }) =>
        withLifetime(event, (service) => service.read(botId, routineId)),
    },
    "bots:routineModels:catalog": {
      decode: singleArg(decodeBotAndRoutine),
      handle: (event, { botId, routineId }) =>
        withLifetime(event, (service) => service.catalog(botId, routineId)),
    },
    "bots:routineModels:runs": {
      decode: singleArg(decodeBotAndRoutine),
      handle: (event, { botId, routineId }) =>
        withLifetime(event, (service) => service.readRuns(botId, routineId)),
    },
    "bots:routineModels:save": {
      decode: singleArg(parseBotRoutineModelSave),
      handle: (event, request) =>
        withLifetime(event, (service, lifetime) => service.save(request, lifetime)),
    },
    "bots:routineModels:resumeStatus": {
      decode: singleArg(decodeBotOnly),
      handle: (event, { botId }) => withLifetime(event, (service) => service.resumeStatus(botId)),
    },
    "bots:routineModels:directory": {
      decode: singleArg(decodeBotOnly),
      handle: (event, { botId }) => withLifetime(event, (service) => service.listRoutines(botId)),
    },
  };
}

/** The active person can authorize a routine choice; JSON never carries that authority. */
export function registerBotRoutineModels<Event>(
  ports: BotRoutineModelHandlerPorts<Event> & {
    handle(channel: string, handler: (event: Event, input: unknown) => Promise<unknown>): void;
  },
) {
  bindTrustedHandlers(ports.handle, createBotRoutineModelHandlers(ports));
}
