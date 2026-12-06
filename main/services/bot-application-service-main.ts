import { lstat, readdir } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { app, logger } from "../platform.js";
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
import {
  telegramBotBindingAuthority,
  telegramBotBindings,
} from "./telegram/telegram-bot-bindings.js";
import { reconcileTelegramBotBindings } from "./telegram/telegram-bot-binding-reconciliation.js";
import { assertTelegramBackingChatMayBeDeleted } from "./telegram/telegram-bot-chat-lifecycle.js";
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

let sessionRuntimeStart: Promise<void> | undefined;

function startBotSessionRuntimeInBackground(): void {
  sessionRuntimeStart ??= import("./bot-runtime/bot-session-main.js")
    .then(async ({ initializeBotSessionRuntime, reconcileBotAllowList }) => {
      // Journal recovery is complete. Reconcile historical obligations,
      // without publishing new consent or restoring ephemeral run access.
      try {
        await reconcileBotAllowList();
      } catch (error) {
        logger.warn("bots", "Bot approval history could not be reconciled.", error);
      }
      await initializeBotSessionRuntime();
    })
    .catch((error: unknown) => {
      sessionRuntimeStart = undefined;
      logger.error("bots", "The Bot runtime could not start.", error);
    });
}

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
  assertChatDeletionAllowed: (botId, chatId) =>
    assertTelegramBackingChatMayBeDeleted({
      botId,
      chatId,
      getBinding: (id) => telegramBotBindings.get(id),
    }),
  onBotCreated: () => startBotSessionRuntimeInBackground(),
});

let initialization: Promise<void> | undefined;

export function initializeBotApplicationService(): Promise<void> {
  initialization ??= prepareBotServiceStorage()
    .then(async () => {
      await botApplicationService.initialize();
      await reconcileTelegramBotBindings({
        listBindings: () => telegramBotBindings.list(),
        disableBinding: (botId) => telegramBotBindingAuthority.disableBot(botId),
        withBotMutation: (botId, action) => botApplicationService.withBotMutation(botId, action),
        getChat: (chatId) => chatStore.get(chatId),
        getChatAccess: (chatId) => botApplicationService.getChatAccess(chatId),
      });
      // The durable Bot runtime starts once Bot identity is restored: it sweeps
      // orphaned sessions and records interrupted turns, and never resumes one.
      // Zero-bot profiles without persisted Bot session state defer this until a
      // Bot or session runtime is actually accessed.
      const bots = await botApplicationService.list();
      if (bots.length > 0 || (await hasPersistedBotSessionState(app.getPath("userData")))) {
        startBotSessionRuntimeInBackground();
      }
    })
    .catch((error) => {
      initialization = undefined;
      throw error;
    });
  return initialization;
}

let botApplicationStarted = false;
let botApplicationStartup: Promise<void> | undefined;

export function markBotApplicationStarted(): void {
  botApplicationStarted = true;
}

/**
 * Idempotently initializes Bot storage, connector watch transport, and window
 * setup focus tracking on first lazy Bot access (for example, when pre-admission
 * startup skipped Bots on a zero-bot profile).
 */
export function ensureBotApplicationStarted(): Promise<void> {
  if (botApplicationStarted) return Promise.resolve();
  botApplicationStartup ??= Promise.all([
    import("./bot-routine-events/connector-watch-startup.js"),
    import("./bot-connection-setup.js"),
    import("./bot-startup-core.js"),
  ])
    .then(
      async ([
        { installElectronConnectorWatchTransport },
        { trackConnectionSetupFocus },
        { startBotApplication },
      ]) => {
        installElectronConnectorWatchTransport(true);
        const outcome = await startBotApplication({
          supported: true,
          initialize: initializeBotApplicationService,
          trackConnectionSetupFocus,
          logError: (message, error) => logger.error("bots", message, error),
        });
        if (outcome === "started") {
          botApplicationStarted = true;
        } else {
          botApplicationStartup = undefined;
        }
      },
    )
    .catch((error: unknown) => {
      botApplicationStartup = undefined;
      logger.error("bots", "Bot application startup could not complete.", error);
    });
  return botApplicationStartup;
}
