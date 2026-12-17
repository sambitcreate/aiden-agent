/**
 * Electron-free lifecycle controller for the process-wide Bot session runtime.
 *
 * Enforces a terminal shutdown latch and single-flight shutdown drain so once
 * shutdown begins (either via `shutdownBotSessionRuntime()` or the process quit
 * fence), no late caller can create a new runtime or start peers, messages,
 * `powerMonitor` listeners, or health checks.
 */

export class BotSessionRuntimeShutdownError extends Error {
  constructor() {
    super("Bot session runtime is shutting down.");
    this.name = "BotSessionRuntimeShutdownError";
  }
}

export interface BotSessionLifecycleService {
  initialize(): Promise<{
    removedOrphans: readonly unknown[];
    interrupted: readonly unknown[];
  }>;
  shutdown(): Promise<void>;
}

export interface BotSessionLifecycleDeps<TService extends BotSessionLifecycleService> {
  isShutdownCommitted(): boolean;
  createRuntime(): Promise<TService>;
  startBotPeers(): Promise<void> | void;
  stopBotPeers(): Promise<void> | void;
  startBotMessages(): Promise<void>;
  disposeBotMessages(): Promise<void>;
  attachPowerMonitorResume(): void;
  detachPowerMonitorResume(): void;
  startBotHealth(): Promise<void>;
  stopBotHealth(): Promise<void>;
  stopProjections(): void;
  closeLiveProjection(): Promise<void>;
  shutdownMemoryReview(): void;
  disposeRunWatchdog(): void;
  shutdownToolSources(): Promise<void>;
  logInfo(message: string): void;
  logWarn(message: string, error?: unknown): void;
  logError(message: string, error?: unknown): void;
}

export interface BotSessionLifecycleController<TService extends BotSessionLifecycleService> {
  botSessionRuntime(): Promise<TService>;
  initializeBotSessionRuntime(): Promise<void>;
  shutdownBotSessionRuntime(): Promise<void>;
  isShutdownLatched(): boolean;
}

export function createBotSessionLifecycleController<TService extends BotSessionLifecycleService>(
  deps: BotSessionLifecycleDeps<TService>,
): BotSessionLifecycleController<TService> {
  let runtime: Promise<TService> | undefined;
  let initialized: Promise<void> | undefined;
  let healthStart: Promise<void> | undefined;
  let watchingResume = false;
  let shutdownLatched = false;
  let shutdownPromise: Promise<void> | undefined;

  const isClosed = (): boolean => shutdownLatched || deps.isShutdownCommitted();

  function botSessionRuntime(): Promise<TService> {
    if (isClosed()) {
      return Promise.reject(new BotSessionRuntimeShutdownError());
    }
    runtime ??= deps.createRuntime().catch((error: unknown) => {
      runtime = undefined;
      throw error;
    });
    if (!initialized && !isClosed()) {
      queueMicrotask(() => {
        if (!initialized && !isClosed()) {
          void initializeBotSessionRuntime().catch((error: unknown) => {
            if (!isClosed()) {
              deps.logError("The Bot runtime could not start.", error);
            }
          });
        }
      });
    }
    return runtime;
  }

  function initializeBotSessionRuntime(): Promise<void> {
    if (isClosed()) {
      return Promise.resolve();
    }
    initialized ??= botSessionRuntime()
      .then(async (service) => {
        if (isClosed()) return;
        const { removedOrphans, interrupted } = await service.initialize();
        if (isClosed()) return;
        await deps.startBotPeers();
        if (isClosed()) return;
        await deps.startBotMessages();
        if (isClosed()) return;
        if (removedOrphans.length > 0) {
          deps.logInfo(`Removed ${removedOrphans.length} orphaned Bot sessions.`);
        }
        if (interrupted.length > 0) {
          deps.logInfo(`${interrupted.length} Bot turns are waiting for Resume.`);
        }
        if (!watchingResume && !isClosed()) {
          deps.attachPowerMonitorResume();
          watchingResume = true;
        }
        if (isClosed()) return;
        // Pre-fire checks arm only once Bots are open, never during onboarding.
        healthStart = deps.startBotHealth().catch((error: unknown) => {
          deps.logWarn("Bot health checks did not start.", error);
        });
      })
      .catch((error: unknown) => {
        initialized = undefined;
        if (isClosed() && error instanceof BotSessionRuntimeShutdownError) {
          return;
        }
        throw error;
      });
    return initialized;
  }

  function shutdownBotSessionRuntime(): Promise<void> {
    shutdownLatched = true;
    shutdownPromise ??= (async () => {
      // Every disposer is guarded so one failure never skips later cleanup
      // (in particular `service.shutdown()`, which closes the session DB).
      const runStep = async (label: string, step: () => Promise<void> | void): Promise<void> => {
        try {
          await step();
        } catch (error) {
          try {
            deps.logWarn(`Bot runtime shutdown step failed: ${label}.`, error);
          } catch {
            // Logging must never stop teardown.
          }
        }
      };

      // Drain any in-flight initialization before tearing down resources so no
      // background step can start peers, messages, listeners, or health checks
      // after teardown completes.
      await initialized?.catch(() => undefined);
      await healthStart?.catch(() => undefined);
      await runStep("stopBotPeers", () => deps.stopBotPeers());
      await runStep("stopProjections", () => deps.stopProjections());
      if (runtime === undefined) return;
      await runStep("disposeBotMessages", () => deps.disposeBotMessages());
      const service = await runtime.catch(() => undefined);
      runtime = undefined;
      initialized = undefined;
      healthStart = undefined;
      await runStep("closeLiveProjection", () => deps.closeLiveProjection());
      await runStep("shutdownMemoryReview", () => deps.shutdownMemoryReview());
      await runStep("disposeRunWatchdog", () => deps.disposeRunWatchdog());
      if (watchingResume) {
        watchingResume = false;
        await runStep("detachPowerMonitorResume", () => deps.detachPowerMonitorResume());
      }
      await runStep("stopBotHealth", () => deps.stopBotHealth());
      await runStep("service.shutdown", async () => {
        await service?.shutdown();
      });
      await runStep("shutdownToolSources", () => deps.shutdownToolSources());
    })();
    return shutdownPromise;
  }

  return {
    botSessionRuntime,
    initializeBotSessionRuntime,
    shutdownBotSessionRuntime,
    isShutdownLatched: () => shutdownLatched,
  };
}
