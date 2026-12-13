// Settings → Computers & VMs → Bot computers and the Bot profile's Computer section over IPC
// (plan §8.1). Registered only where `hostPlatformCapabilities().botComputers`
// is true (Apple silicon), so Linux never reaches any of this.
//
// - `botComputers:status()` → `BotComputersStatus`. Reading it never runs Lume.
// - `botComputers:setUp()` / `updateBase()` start the person's explicit setup
//   and return at once; progress arrives as `botComputers:changed` broadcasts.
// - `cancelSetUp`, `removeEverything`, `updateSettings(patch)`,
//   `dismissMigrationNotice()`.
// - `give(botId)`, `reset(botId)`, `remove(botId)`, `stop(botId)`.
// - The Computer tab (plan §8.5): `viewerGrant(botId, { start })` lends a
//   device stream target (starting the computer only with `start`, and
//   cancelled if the asking window goes away), `takeOver` (a running
//   computer only) / `giveBack` switch who drives it, and `pointer` reads the
//   Bot's last action point.

import {
  BOT_COMPUTER_CHANNELS,
  BOT_COMPUTERS_CHANGED_CHANNEL,
  parseBotComputerAssignTarget,
  parseBotComputerDeleteOptions,
  parseBotComputerId,
  parseBotComputerName,
  parseBotComputerResetOptions,
  parseBotComputersSettingsPatch,
  parseBotComputerViewerRequest,
  type BotComputerPointer,
  type BotComputersSettings,
  type BotComputersStatus,
  type BotComputerStatus,
  type BotComputerViewerGrant,
  type BotComputerVmStatus,
} from "../../renderer/shared/bot-computers.js";
import type {
  BotComputerControl,
  BotComputerHost,
  BotComputerSessions,
} from "../services/bot-computers/types.js";
import type { BotComputerViewer } from "../services/bot-computers/viewer-main.js";
import { bindTrustedHandlers, singleArg, tupleArgs } from "../trusted-ipc-core.js";
import type { BotComputerEndpoints } from "./bot-lazy-groups.js";
import { parseBotId } from "./bot-params.js";
import type { GroupHandlers } from "./define-ipc-group.js";

export interface BotComputerHandlerPorts {
  host: Pick<
    BotComputerHost,
    | "status"
    | "setUp"
    | "cancelSetUp"
    | "updateBase"
    | "removeEverything"
    | "updateSettings"
    | "give"
    | "reset"
    | "deleteForBot"
    | "stop"
    | "assignComputer"
    | "createComputer"
    | "renameComputer"
    | "deleteComputer"
    | "resetComputer"
    | "onChange"
    | "computer"
    | "dismissMigrationNotice"
  >;
  viewer: Pick<BotComputerViewer, "grant">;
  control: Pick<BotComputerControl, "takeOver" | "giveBack">;
  sessions: Pick<BotComputerSessions, "lastPointer">;
  /** Runs `listener` once the window that invoked goes away; returns the unsubscribe. */
  onSenderGone?(event: unknown, listener: () => void): () => void;
  broadcast(channel: string, payload: unknown): void;
  /** A computer is only given to, reset or removed for a Bot that exists. */
  botExists(botId: string): Promise<boolean>;
  log?(message: string, error?: unknown): void;
  /** Progress can fire many times a second; changes inside this window send one status. */
  coalesceMs?: number;
}

export interface BotComputerHandlerDependencies extends BotComputerHandlerPorts {
  handle(channel: string, handler: (event: unknown, ...args: unknown[]) => unknown): void;
}

export function createBotComputerHandlers(
  deps: BotComputerHandlerPorts,
): GroupHandlers<BotComputerEndpoints, unknown> {
  const log = deps.log ?? (() => undefined);
  const coalesceMs = deps.coalesceMs ?? 150;
  let pending = false;
  deps.host.onChange(() => {
    if (pending) return;
    pending = true;
    setTimeout(() => {
      pending = false;
      void deps.host
        .status()
        .then((status) => deps.broadcast(BOT_COMPUTERS_CHANGED_CHANNEL, status))
        .catch((error: unknown) => log("Could not publish Bot computer status.", error));
    }, coalesceMs);
  });

  async function knownBot(botId: string): Promise<string> {
    if (!(await deps.botExists(botId))) throw new Error("This Bot no longer exists.");
    return botId;
  }

  const start = (operation: () => Promise<void>, what: string) => {
    void operation().catch((error: unknown) => log(`Bot computer ${what} did not finish.`, error));
  };

  async function computerOf(botId: string): Promise<BotComputerStatus> {
    const computer = await deps.host.computer(botId);
    if (!computer) throw new Error("This Bot doesn't have a computer.");
    return computer;
  }

  return {
    [BOT_COMPUTER_CHANNELS.status]: {
      handle: (): Promise<BotComputersStatus> => deps.host.status(),
    },
    [BOT_COMPUTER_CHANNELS.setUp]: {
      handle: async (): Promise<BotComputersStatus> => {
        start(() => deps.host.setUp(), "setup");
        return deps.host.status();
      },
    },
    [BOT_COMPUTER_CHANNELS.updateBase]: {
      handle: async (): Promise<BotComputersStatus> => {
        start(() => deps.host.updateBase(), "base update");
        return deps.host.status();
      },
    },
    [BOT_COMPUTER_CHANNELS.cancelSetUp]: {
      handle: () => {
        deps.host.cancelSetUp();
      },
    },
    [BOT_COMPUTER_CHANNELS.dismissMigrationNotice]: {
      handle: async (): Promise<BotComputersStatus> => {
        await deps.host.dismissMigrationNotice();
        return deps.host.status();
      },
    },
    [BOT_COMPUTER_CHANNELS.removeEverything]: {
      handle: async (): Promise<BotComputersStatus> => {
        await deps.host.removeEverything();
        return deps.host.status();
      },
    },
    [BOT_COMPUTER_CHANNELS.updateSettings]: {
      decode: singleArg((raw) => raw),
      handle: async (_event, patch): Promise<BotComputersSettings> => {
        const limit = (await deps.host.status()).requirements.maxRunningLimit;
        return deps.host.updateSettings(parseBotComputersSettingsPatch(patch, limit));
      },
    },
    [BOT_COMPUTER_CHANNELS.give]: {
      decode: singleArg(parseBotId),
      handle: async (_event, botId): Promise<BotComputerStatus> =>
        deps.host.give(await knownBot(botId)),
    },
    [BOT_COMPUTER_CHANNELS.reset]: {
      decode: tupleArgs(parseBotId, parseBotComputerResetOptions),
      handle: async (_event, botId, options): Promise<BotComputerStatus> =>
        deps.host.reset(await knownBot(botId), options),
    },
    // Removing a computer is allowed for a Bot that is already gone: it is the cleanup.
    [BOT_COMPUTER_CHANNELS.remove]: {
      decode: singleArg(parseBotId),
      handle: async (_event, botId): Promise<void> => {
        await deps.host.deleteForBot(botId);
      },
    },
    [BOT_COMPUTER_CHANNELS.stop]: {
      decode: singleArg(parseBotId),
      handle: async (_event, botId): Promise<void> => {
        await deps.host.stop(botId, { reason: "person" });
      },
    },
    [BOT_COMPUTER_CHANNELS.assignComputer]: {
      decode: tupleArgs(parseBotId, parseBotComputerAssignTarget),
      handle: async (_event, botId, target): Promise<BotComputerStatus> =>
        deps.host.assignComputer(await knownBot(botId), target),
    },
    [BOT_COMPUTER_CHANNELS.createComputer]: {
      decode: singleArg((raw) => (raw === undefined ? undefined : parseBotComputerName(raw))),
      handle: async (_event, name): Promise<BotComputerVmStatus> => deps.host.createComputer(name),
    },
    [BOT_COMPUTER_CHANNELS.renameComputer]: {
      decode: tupleArgs(parseBotComputerId, parseBotComputerName),
      handle: async (_event, computerId, name): Promise<BotComputerVmStatus> =>
        deps.host.renameComputer(computerId, name),
    },
    [BOT_COMPUTER_CHANNELS.deleteComputer]: {
      decode: tupleArgs(parseBotComputerId, parseBotComputerDeleteOptions),
      handle: async (_event, computerId, options): Promise<void> => {
        await deps.host.deleteComputer(computerId, options);
      },
    },
    [BOT_COMPUTER_CHANNELS.resetComputer]: {
      decode: tupleArgs(parseBotComputerId, parseBotComputerResetOptions),
      handle: async (_event, computerId, options): Promise<BotComputerVmStatus> =>
        deps.host.resetComputer(computerId, options),
    },
    [BOT_COMPUTER_CHANNELS.viewerGrant]: {
      decode: tupleArgs(parseBotId, parseBotComputerViewerRequest),
      handle: async (event, rawBotId, { start }): Promise<BotComputerViewerGrant> => {
        const botId = await knownBot(rawBotId);
        // A start the asking window no longer waits for is cancelled, unless another caller still wants it.
        const controller = new AbortController();
        const unsubscribe = deps.onSenderGone?.(event, () => controller.abort());
        try {
          return await deps.viewer.grant(botId, { start, signal: controller.signal });
        } finally {
          unsubscribe?.();
        }
      },
    },
    [BOT_COMPUTER_CHANNELS.takeOver]: {
      decode: singleArg(parseBotId),
      handle: async (_event, rawBotId): Promise<BotComputerStatus> => {
        const botId = await knownBot(rawBotId);
        // Only a running computer can be used. Control taken over a stopped one would keep the Bot
        // waiting for a Give back the tab doesn't offer until the computer runs again.
        if ((await computerOf(botId)).state !== "running")
          throw new Error("This Bot's computer isn't running.");
        deps.control.takeOver(botId, "viewer");
        return computerOf(botId);
      },
    },
    [BOT_COMPUTER_CHANNELS.giveBack]: {
      decode: singleArg(parseBotId),
      handle: async (_event, rawBotId): Promise<BotComputerStatus> => {
        const botId = await knownBot(rawBotId);
        await computerOf(botId);
        deps.control.giveBack(botId);
        return computerOf(botId);
      },
    },
    [BOT_COMPUTER_CHANNELS.pointer]: {
      decode: singleArg(parseBotId),
      handle: async (_event, botId): Promise<BotComputerPointer | null> =>
        deps.sessions.lastPointer(botId) ?? null,
    },
  };
}

export function registerBotComputerHandlers(deps: BotComputerHandlerDependencies): void {
  bindTrustedHandlers(deps.handle, createBotComputerHandlers(deps));
}
