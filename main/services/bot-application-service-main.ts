import { lstat, readdir } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { app, logger } from "../platform.js";
import { isShutdownCommitted } from "../process-quit-fence.js";
import { registerTeardownStep, TEARDOWN_ORDER } from "../teardown-registry.js";
import { createBotApplicationLifecycle } from "./bot-startup-core.js";
import { createBotApplicationService } from "./bot-application-service.js";
import {
  botCapabilityCatalog,
  botCapabilityMigrationSeal,
  botCapabilityStore,
  botLifecycleJournal,
  botManagedWorkspace,
  prepareBotServiceStorage,
} from "./bot-capability-services-main.js";
import { botMutationGate } from "./bot-mutation-gate.js";
import { botStore } from "./bot-store.js";
import { chatStore } from "./chat-store.js";
import { chatApplicationService } from "./chat-application-service-main.js";
import { botAvatarStore } from "./bot-avatar-store-main.js";
import { createBotLegacyTranscriptWipeMarker } from "./bot-legacy-transcript-wipe.js";
import { piCompactionSessionStore } from "./pi-compaction-session-store.js";
import { botRuntimeInventoryLeases } from "./bot-runtime-inventory-lease.js";
import { fileBotFolderGrantJournal } from "./bot-folder-grant-journal.js";
import { botAccessPrivateRoots } from "./bot-runtime/bot-access-target.js";
import { aidenConfigDir } from "./aiden-config-dir.js";

const BOT_RUNTIME_LOCK_FILES = new Set(["runtime.lock", "runtime.lease.lock"]);
const BOT_SESSION_STATE_FILES = [
  "bot-folder-grants.json",
  path.join("bot-service", "bot-pauses.json"),
] as const;

async function hasPersistedBotSessionState(userDataPath: string): Promise<boolean> {
  const botsDir = path.join(userDataPath, "bots");
  try {
    const entries = await readdir(botsDir);
    if (entries.some((entry) => !entry.startsWith(".") && !BOT_RUNTIME_LOCK_FILES.has(entry))) {
      return true;
    }
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code !== "ENOENT") return true;
  }
  const filesExist = await Promise.all(
    BOT_SESSION_STATE_FILES.map(async (relativePath) => {
      try {
        await lstat(path.join(userDataPath, relativePath));
        return true;
      } catch (error) {
        return (error as NodeJS.ErrnoException).code !== "ENOENT";
      }
    }),
  );
  return filesExist.some(Boolean);
}

const botLifecycle = createBotApplicationLifecycle({
  isShutdownCommitted,
  prepareStorage: prepareBotServiceStorage,
  initializeService: () => botApplicationService.initialize(),
  listBots: () => botApplicationService.list(),
  hasPersistedSessionState: () => hasPersistedBotSessionState(app.getPath("userData")),
  loadBotSessionRuntime: () => import("./bot-runtime/bot-session-main.js"),
  loadStartupModules: async () => {
    const [{ installElectronConnectorWatchTransport }, { trackConnectionSetupFocus }] =
      await Promise.all([
        import("./bot-routine-events/connector-watch-startup.js"),
        import("./bot-connection-setup.js"),
      ]);
    return { installElectronConnectorWatchTransport, trackConnectionSetupFocus };
  },
  logWarn: (message, error) => logger.warn("bots", message, error),
  logError: (message, error) => logger.error("bots", message, error),
});

function startBotSessionRuntimeInBackground(): void {
  botLifecycle.startBotSessionRuntimeInBackground();
}

registerTeardownStep({
  order: TEARDOWN_ORDER.BOT_STARTUP_DRAIN,
  scope: "bots",
  label: "In-flight Bot startup",
  budgetMs: 2_000,
  run: () => botLifecycle.drainBotStartupForShutdown(),
});

const approvedFolderRuntime = async () =>
  (await import("./aiden-remote-service-main.js")).getAidenRemoteRuntime();

export const botApplicationService = createBotApplicationService({
  botStore,
  chatStore,
  capabilityStore: botCapabilityStore,
  catalog: botCapabilityCatalog,
  // Loaded on use: the model runtime is heavy and Bot startup doesn't need it.
  modelThinkingLevels: async (providerId, modelId) => {
    const [{ resolveRuntimeModelMetadata }, { botRoutineModelThinkingLevels }] = await Promise.all([
      import("./model-runtime.js"),
      import("./bot-routine-models.js"),
    ]);
    return botRoutineModelThinkingLevels(await resolveRuntimeModelMetadata(providerId, modelId));
  },
  managedWorkspace: botManagedWorkspace,
  lifecycleJournal: botLifecycleJournal,
  migrationSeal: botCapabilityMigrationSeal,
  mutationGate: botMutationGate,
  inventoryLeases: botRuntimeInventoryLeases,
  approvedFolders: {
    list: async () => (await (await approvedFolderRuntime()).state.snapshot()).approvedRoots,
    add: async (folderPath, input) =>
      (await approvedFolderRuntime()).approvedRoots.addLocalFolder(folderPath, {
        ...input,
        botsOnly: true,
      }),
    removeOwned: async (rootId, operationId) =>
      (await approvedFolderRuntime()).approvedRoots.removeLocalRoot(rootId, operationId),
    withInventoryLock: async (action) =>
      (await approvedFolderRuntime()).approvedRoots.withInventoryLock(action),
    target: {
      homeDirectory: os.homedir,
      privateRoots: () => botAccessPrivateRoots(app.getPath("userData"), aidenConfigDir()),
    },
    journal: fileBotFolderGrantJournal(() => app.getPath("userData")),
  },
  deleteChatWithEffects: (chatId, assertCurrent, onDeletionRollForward) =>
    chatApplicationService.remove(chatId, { assertCurrent, onDeletionRollForward }),
  deleteBotPhoto: (botId) => botAvatarStore.deleteBot(botId),
  forgetBotApprovalRules: async (botId) => {
    const { approvalRules } = await import("./approval-rules/store-main.js");
    await approvalRules.forgetOwner({ kind: "bot", botId });
  },
  // Its cookies and site data go with it; loaded lazily (Electron web contents).
  deleteBotBrowserProfile: async (botId) => {
    const managed = await botManagedWorkspace.resolve(botId).catch(() => undefined);
    const { browserService } = await import("./browser/service.js");
    await browserService.clearBotProfile(botId, managed?.workspaceId ?? "");
  },
  legacyTranscriptWipe: {
    ...createBotLegacyTranscriptWipeMarker(() => app.getPath("userData")),
    clearChatJournal: (chatId) => piCompactionSessionStore.deleteChat(chatId),
  },
  onBotCreated: () => startBotSessionRuntimeInBackground(),
});

export function initializeBotApplicationService(): Promise<void> {
  return botLifecycle.initializeBotApplicationService();
}

export function markBotApplicationStarted(): void {
  botLifecycle.markBotApplicationStarted();
}

/**
 * Idempotently initializes Bot storage, connector watch transport, and window
 * setup focus tracking on first lazy Bot access (for example, when pre-admission
 * startup skipped Bots on a zero-bot profile).
 */
export function ensureBotApplicationStarted(): Promise<void> {
  return botLifecycle.ensureBotApplicationStarted();
}

/**
 * Awaits any in-flight Bot application startup or background `sessionRuntimeStart`
 * import so shutdown never races ahead of a mid-quit Bot runtime load.
 */
export function drainBotStartupForShutdown(): Promise<void> {
  return botLifecycle.drainBotStartupForShutdown();
}
