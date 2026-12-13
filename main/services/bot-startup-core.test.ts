import assert from "node:assert/strict";
import test from "node:test";
import { createLazyModule } from "../lazy-module.js";
import { createLoadedSubsystemRegistry } from "../loaded-subsystems.js";
import { createProcessQuitFence } from "../process-quit-fence.js";
import { createTeardownRegistry, TEARDOWN_ORDER } from "../teardown-registry.js";
import { createBotApplicationLifecycle, startBotApplication } from "./bot-startup-core.js";

function deferred<T = void>() {
  let resolve!: (value: T | PromiseLike<T>) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

test("startBotApplication aborts immediately if shutdown commits before or during initialization", async () => {
  const fence = createProcessQuitFence();
  let initCalls = 0;
  let focusCalls = 0;

  // Already committed before start.
  fence.commitProcessShutdown();
  const earlyOutcome = await startBotApplication({
    supported: true,
    initialize: async () => {
      initCalls += 1;
    },
    trackConnectionSetupFocus: () => {
      focusCalls += 1;
    },
    isShutdownCommitted: () => fence.isShutdownCommitted(),
    logError: () => undefined,
  });
  assert.equal(earlyOutcome, "aborted");
  assert.equal(initCalls, 0);
  assert.equal(focusCalls, 0);

  // Commits mid-initialization: focus tracking must never attach.
  const midFence = createProcessQuitFence();
  const initGate = deferred();
  const startPromise = startBotApplication({
    supported: true,
    initialize: async () => {
      initCalls += 1;
      await initGate.promise;
    },
    trackConnectionSetupFocus: () => {
      focusCalls += 1;
    },
    isShutdownCommitted: () => midFence.isShutdownCommitted(),
    logError: () => undefined,
  });
  midFence.commitProcessShutdown();
  initGate.resolve();
  assert.equal(await startPromise, "aborted");
  assert.equal(initCalls, 1);
  assert.equal(focusCalls, 0);
});

test("shutdown awaits botStartupBundleModule.peekOrAwaitInFlight() and drains in-flight sessionRuntimeStart before tearing down", async () => {
  const fence = createProcessQuitFence();
  const subsystems = createLoadedSubsystemRegistry<{
    botSessionRuntime: { shutdownBotSessionRuntime: () => Promise<void> };
  }>();
  const teardown = createTeardownRegistry();
  const events: string[] = [];

  const bundleImportGate = deferred();
  const sessionImportGate = deferred();

  const lifecycle = createBotApplicationLifecycle({
    isShutdownCommitted: () => fence.isShutdownCommitted(),
    prepareStorage: async () => undefined,
    initializeService: async () => undefined,
    listBots: async () => [{ id: "bot-1" }],
    hasPersistedSessionState: async () => false,
    loadBotSessionRuntime: async () => {
      events.push("bot-session-main:import-start");
      await sessionImportGate.promise;
      events.push("bot-session-main:import-resolved");
      subsystems.register("botSessionRuntime", {
        shutdownBotSessionRuntime: async () => {
          events.push("shutdownBotSessionRuntime");
        },
      });
      return {
        reconcileBotAllowList: async () => {
          events.push("reconcileBotAllowList");
        },
        initializeBotSessionRuntime: async () => {
          events.push("initializeBotSessionRuntime");
        },
      };
    },
    loadStartupModules: async () => ({
      installElectronConnectorWatchTransport: () => undefined,
      trackConnectionSetupFocus: () => undefined,
    }),
    logWarn: () => undefined,
    logError: () => undefined,
  });

  const botStartupBundleModule = createLazyModule(async () => {
    events.push("bundle:import-start");
    await bundleImportGate.promise;
    events.push("bundle:import-resolved");
    // Simulate a racing background runtime import kicked off just before quit commits.
    lifecycle.startBotSessionRuntimeInBackground();
    return {
      drainBotStartupForShutdown: lifecycle.drainBotStartupForShutdown,
      disposeConnectionSetupFocusTracking: () => {
        events.push("disposeConnectionSetupFocusTracking");
      },
    };
  });

  // Start loading the startup bundle, then commit shutdown mid-load.
  const startupLoad = botStartupBundleModule.load();
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(events, ["bundle:import-start"]);

  // Release the bundle load so startBotSessionRuntimeInBackground() fires right before quit commits.
  bundleImportGate.resolve();
  await startupLoad;
  assert.deepEqual(events, [
    "bundle:import-start",
    "bundle:import-resolved",
    "bot-session-main:import-start",
  ]);

  // Now commit shutdown while bot-session-main dynamic import is still in flight.
  fence.commitProcessShutdown();
  teardown.register({
    order: TEARDOWN_ORDER.PARALLEL_SUBSYSTEMS,
    parallelGroup: "subsystems",
    scope: "bots",
    label: "Bot teardown",
    run: async () => {
      const loadedBundle = await botStartupBundleModule.peekOrAwaitInFlight();
      if (loadedBundle) {
        loadedBundle.disposeConnectionSetupFocusTracking();
        await loadedBundle.drainBotStartupForShutdown();
      }
      const loadedBotSessionRuntime = subsystems.peek("botSessionRuntime");
      if (loadedBotSessionRuntime) {
        await loadedBotSessionRuntime.shutdownBotSessionRuntime();
      }
    },
  });

  const shutdownRun = teardown.runAll();
  await new Promise((resolve) => setImmediate(resolve));
  // Shutdown must still be waiting for the in-flight sessionRuntimeStart import.
  assert.equal(events.includes("shutdownBotSessionRuntime"), false);

  sessionImportGate.resolve();
  await shutdownRun;

  // Because the fence was committed, reconcile/initialize were skipped, AND
  // shutdownBotSessionRuntime ran after awaiting the in-flight import.
  assert.deepEqual(events, [
    "bundle:import-start",
    "bundle:import-resolved",
    "bot-session-main:import-start",
    "disposeConnectionSetupFocusTracking",
    "bot-session-main:import-resolved",
    "shutdownBotSessionRuntime",
  ]);
});

test("untouched botStartupBundleModule is never imported during shutdown", async () => {
  let loaderCalls = 0;
  const botStartupBundleModule = createLazyModule(async () => {
    loaderCalls += 1;
    return { ok: true };
  });

  const loaded = await botStartupBundleModule.peekOrAwaitInFlight();
  assert.equal(loaded, undefined);
  assert.equal(loaderCalls, 0);
});

test("cancelled quit before prepareComputerUseForQuit completes does not trip the quit fence", async () => {
  const fence = createProcessQuitFence();
  let shutdownStarted = false;

  async function attemptShutdown(prepareComputerUseForQuit: () => Promise<void>): Promise<boolean> {
    if (shutdownStarted) return false;
    shutdownStarted = true;
    try {
      await prepareComputerUseForQuit();
    } catch {
      shutdownStarted = false;
      return false;
    }
    fence.commitProcessShutdown();
    return true;
  }

  // First quit attempt fails Computer Use durability and cancels.
  const firstQuitCommitted = await attemptShutdown(async () => {
    throw new Error("Computer Use state not durable");
  });
  assert.equal(firstQuitCommitted, false);
  assert.equal(fence.isShutdownCommitted(), false);

  // Bot startup must still work normally after the cancelled quit.
  const events: string[] = [];
  const lifecycle = createBotApplicationLifecycle({
    isShutdownCommitted: () => fence.isShutdownCommitted(),
    prepareStorage: async () => {
      events.push("prepareStorage");
    },
    initializeService: async () => {
      events.push("initializeService");
    },
    listBots: async () => [{ id: "bot-1" }],
    hasPersistedSessionState: async () => false,
    loadBotSessionRuntime: async () => ({
      reconcileBotAllowList: async () => {
        events.push("reconcileBotAllowList");
      },
      initializeBotSessionRuntime: async () => {
        events.push("initializeBotSessionRuntime");
      },
    }),
    loadStartupModules: async () => ({
      installElectronConnectorWatchTransport: () => {
        events.push("installConnectorWatch");
      },
      trackConnectionSetupFocus: () => {
        events.push("trackConnectionSetupFocus");
      },
    }),
    logWarn: () => undefined,
    logError: () => undefined,
  });

  await lifecycle.ensureBotApplicationStarted();
  await lifecycle.drainBotStartupForShutdown();

  assert.deepEqual(events.slice(0, 3), [
    "installConnectorWatch",
    "prepareStorage",
    "initializeService",
  ]);
  assert.ok(events.includes("trackConnectionSetupFocus"));
  assert.ok(events.includes("reconcileBotAllowList"));
  assert.ok(events.includes("initializeBotSessionRuntime"));
  assert.ok(
    events.indexOf("reconcileBotAllowList") < events.indexOf("initializeBotSessionRuntime"),
  );
});
