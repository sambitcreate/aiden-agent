import { lstat } from "node:fs/promises";
import path from "node:path";

export type BotStartupOutcome = "started" | "failed" | "unsupported" | "aborted";

export const BOT_STARTUP_FAILURE_MESSAGE =
  "Bot storage could not be restored safely; the rest of Aiden will remain available for repair.";

const PERSISTED_BOT_STATE_ENTRIES = [
  "bots.json",
  "bot-service",
  "bot-lifecycle-journal.json",
  "bot-folder-grants.json",
] as const;

/**
 * Lightweight dependency-free check for any persisted Bot state under `userDataPath`.
 * Fail-closed: any error other than `ENOENT` (permissions, I/O errors, loops, etc.)
 * returns `true` so Bot startup runs its normal validation and repair path.
 */
export async function hasPersistedBotState(userDataPath: string): Promise<boolean> {
  const results = await Promise.all(
    PERSISTED_BOT_STATE_ENTRIES.map(async (entry) => {
      try {
        await lstat(path.join(userDataPath, entry));
        return true;
      } catch (error) {
        return (error as NodeJS.ErrnoException).code !== "ENOENT";
      }
    }),
  );
  return results.some(Boolean);
}

/**
 * Starts the Bot application during app launch without ever blocking it. A host without
 * Bots touches nothing. On a host with Bots, a keyring or storage failure is logged and
 * reported, so the rest of Aiden still opens and the person can repair Bots from it.
 * If shutdown commits before or during initialization, startup aborts immediately
 * without attaching focus tracking.
 */
export async function startBotApplication(deps: {
  supported: boolean;
  initialize: () => Promise<void>;
  trackConnectionSetupFocus: () => void;
  isShutdownCommitted?: () => boolean;
  logError: (message: string, error: unknown) => void;
}): Promise<BotStartupOutcome> {
  if (!deps.supported) return "unsupported";
  if (deps.isShutdownCommitted?.()) return "aborted";
  let outcome: BotStartupOutcome = "started";
  try {
    await deps.initialize();
  } catch (error) {
    if (deps.isShutdownCommitted?.()) return "aborted";
    deps.logError(BOT_STARTUP_FAILURE_MESSAGE, error);
    outcome = "failed";
  }
  if (deps.isShutdownCommitted?.()) return "aborted";
  try {
    deps.trackConnectionSetupFocus();
  } catch (error) {
    deps.logError("Connection setup focus tracking could not start.", error);
  }
  return outcome;
}

export interface BotApplicationLifecycleDeps {
  isShutdownCommitted(): boolean;
  prepareStorage(): Promise<void>;
  initializeService(): Promise<void>;
  listBots(): Promise<readonly unknown[]>;
  hasPersistedSessionState(): Promise<boolean>;
  loadBotSessionRuntime(): Promise<{
    initializeBotSessionRuntime: () => Promise<void>;
    reconcileBotAllowList: () => Promise<void>;
  }>;
  loadStartupModules(): Promise<{
    installElectronConnectorWatchTransport: (enabled: boolean) => void;
    trackConnectionSetupFocus: () => void;
  }>;
  logWarn(message: string, error: unknown): void;
  logError(message: string, error: unknown): void;
}

export interface BotApplicationLifecycle {
  startBotSessionRuntimeInBackground(): void;
  initializeBotApplicationService(): Promise<void>;
  markBotApplicationStarted(): void;
  ensureBotApplicationStarted(): Promise<void>;
  drainBotStartupForShutdown(): Promise<void>;
}

/**
 * Coordinates lazy Bot application startup and background session runtime
 * initialization behind the shared process quit fence. Every async boundary
 * re-checks `isShutdownCommitted()` and `drainBotStartupForShutdown()` awaits
 * any in-flight startup or dynamic import so teardown never races with a
 * mid-quit Bot start.
 */
export function createBotApplicationLifecycle(
  deps: BotApplicationLifecycleDeps,
): BotApplicationLifecycle {
  let sessionRuntimeStart: Promise<void> | undefined;
  let initialization: Promise<void> | undefined;
  let botApplicationStarted = false;
  let botApplicationStartup: Promise<void> | undefined;

  function startBotSessionRuntimeInBackground(): void {
    if (deps.isShutdownCommitted()) return;
    sessionRuntimeStart ??= deps
      .loadBotSessionRuntime()
      .then(async ({ initializeBotSessionRuntime, reconcileBotAllowList }) => {
        if (deps.isShutdownCommitted()) return;
        // Journal recovery is complete. Reconcile historical obligations,
        // without publishing new consent or restoring ephemeral run access.
        try {
          await reconcileBotAllowList();
        } catch (error) {
          if (deps.isShutdownCommitted()) return;
          deps.logWarn("Bot approval history could not be reconciled.", error);
        }
        if (deps.isShutdownCommitted()) return;
        await initializeBotSessionRuntime();
      })
      .catch((error: unknown) => {
        sessionRuntimeStart = undefined;
        if (!deps.isShutdownCommitted()) {
          deps.logError("The Bot runtime could not start.", error);
        }
      });
  }

  function initializeBotApplicationService(): Promise<void> {
    if (deps.isShutdownCommitted()) return Promise.resolve();
    initialization ??= deps
      .prepareStorage()
      .then(async () => {
        if (deps.isShutdownCommitted()) return;
        await deps.initializeService();
        if (deps.isShutdownCommitted()) return;
        // The durable Bot runtime starts once Bot identity is restored: it sweeps
        // orphaned sessions and records interrupted turns, and never resumes one.
        // Zero-bot profiles without persisted Bot session state defer this until a
        // Bot or session runtime is actually accessed.
        const bots = await deps.listBots();
        if (deps.isShutdownCommitted()) return;
        if (bots.length > 0 || (await deps.hasPersistedSessionState())) {
          if (deps.isShutdownCommitted()) return;
          startBotSessionRuntimeInBackground();
        }
      })
      .catch((error: unknown) => {
        initialization = undefined;
        throw error;
      });
    return initialization;
  }

  function markBotApplicationStarted(): void {
    botApplicationStarted = true;
  }

  function ensureBotApplicationStarted(): Promise<void> {
    if (botApplicationStarted || deps.isShutdownCommitted()) return Promise.resolve();
    botApplicationStartup ??= deps
      .loadStartupModules()
      .then(async ({ installElectronConnectorWatchTransport, trackConnectionSetupFocus }) => {
        if (deps.isShutdownCommitted()) {
          botApplicationStartup = undefined;
          return;
        }
        installElectronConnectorWatchTransport(true);
        if (deps.isShutdownCommitted()) {
          botApplicationStartup = undefined;
          return;
        }
        const outcome = await startBotApplication({
          supported: true,
          initialize: initializeBotApplicationService,
          trackConnectionSetupFocus,
          isShutdownCommitted: deps.isShutdownCommitted,
          logError: deps.logError,
        });
        if (outcome === "started" && !deps.isShutdownCommitted()) {
          botApplicationStarted = true;
        } else {
          botApplicationStartup = undefined;
        }
      })
      .catch((error: unknown) => {
        botApplicationStartup = undefined;
        if (!deps.isShutdownCommitted()) {
          deps.logError("Bot application startup could not complete.", error);
        }
      });
    return botApplicationStartup;
  }

  async function drainBotStartupForShutdown(): Promise<void> {
    // Drain in dependency order: ensureBotApplicationStarted -> initialize -> sessionRuntimeStart.
    // Loop once more in case an in-flight initialization scheduled sessionRuntimeStart right
    // before the quit fence committed.
    await botApplicationStartup?.catch(() => undefined);
    await initialization?.catch(() => undefined);
    await sessionRuntimeStart?.catch(() => undefined);
  }

  return {
    startBotSessionRuntimeInBackground,
    initializeBotApplicationService,
    markBotApplicationStarted,
    ensureBotApplicationStarted,
    drainBotStartupForShutdown,
  };
}
