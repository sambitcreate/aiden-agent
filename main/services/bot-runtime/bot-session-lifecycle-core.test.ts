import assert from "node:assert/strict";
import test from "node:test";
import { createProcessQuitFence } from "../../process-quit-fence.js";
import {
  BotSessionRuntimeShutdownError,
  createBotSessionLifecycleController,
  type BotSessionLifecycleService,
} from "./bot-session-lifecycle-core.js";

function deferred<T = void>() {
  let resolve!: (value: T | PromiseLike<T>) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

function createHarness(options?: {
  onServiceInitialize?: () => Promise<{ removedOrphans: unknown[]; interrupted: unknown[] }>;
  onCreateRuntime?: () => Promise<BotSessionLifecycleService>;
  failingSteps?: Set<string>;
}) {
  const fence = createProcessQuitFence();
  const events: string[] = [];
  const warnLogs: Array<{ message: string; error: unknown }> = [];
  let createCalls = 0;
  let serviceShutdownCalls = 0;
  const maybeFail = (step: string): void => {
    if (options?.failingSteps?.has(step)) throw new Error(`${step} failed`);
  };

  const defaultService: BotSessionLifecycleService = {
    initialize: async () => {
      events.push("service.initialize");
      if (options?.onServiceInitialize) {
        return options.onServiceInitialize();
      }
      return { removedOrphans: [], interrupted: [] };
    },
    shutdown: async () => {
      serviceShutdownCalls += 1;
      events.push("service.shutdown");
      maybeFail("service.shutdown");
    },
  };

  const controller = createBotSessionLifecycleController<BotSessionLifecycleService>({
    isShutdownCommitted: () => fence.isShutdownCommitted(),
    createRuntime: async () => {
      createCalls += 1;
      events.push("createRuntime");
      if (options?.onCreateRuntime) return options.onCreateRuntime();
      return defaultService;
    },
    startBotPeers: () => {
      events.push("startBotPeers");
    },
    stopBotPeers: () => {
      events.push("stopBotPeers");
      maybeFail("stopBotPeers");
    },
    startBotMessages: async () => {
      events.push("startBotMessages");
    },
    disposeBotMessages: async () => {
      events.push("disposeBotMessages");
      maybeFail("disposeBotMessages");
    },
    attachPowerMonitorResume: () => {
      events.push("powerMonitor.on");
    },
    detachPowerMonitorResume: () => {
      events.push("powerMonitor.removeListener");
      maybeFail("detachPowerMonitorResume");
    },
    startBotHealth: async () => {
      events.push("startBotHealth");
    },
    stopBotHealth: async () => {
      events.push("stopBotHealth");
      maybeFail("stopBotHealth");
    },
    stopProjections: () => {
      events.push("stopProjections");
      maybeFail("stopProjections");
    },
    closeLiveProjection: async () => {
      events.push("closeLiveProjection");
      maybeFail("closeLiveProjection");
    },
    shutdownMemoryReview: () => {
      events.push("shutdownMemoryReview");
      maybeFail("shutdownMemoryReview");
    },
    disposeRunWatchdog: () => {
      events.push("disposeRunWatchdog");
      maybeFail("disposeRunWatchdog");
    },
    shutdownToolSources: async () => {
      events.push("shutdownToolSources");
      maybeFail("shutdownToolSources");
    },
    logInfo: () => undefined,
    logWarn: (message, error) => {
      warnLogs.push({ message, error });
    },
    logError: () => undefined,
  });

  return {
    fence,
    controller,
    events,
    warnLogs,
    getCreateCalls: () => createCalls,
    getServiceShutdownCalls: () => serviceShutdownCalls,
  };
}

test("shutdownBotSessionRuntime latches permanently and blocks late botSessionRuntime() calls", async () => {
  const { controller, events, getCreateCalls, getServiceShutdownCalls } = createHarness();

  await controller.initializeBotSessionRuntime();
  assert.ok(events.includes("startBotPeers"));
  assert.ok(events.includes("startBotMessages"));
  assert.ok(events.includes("powerMonitor.on"));
  assert.ok(events.includes("startBotHealth"));

  // Single-flight concurrent shutdown calls only tear down once.
  await Promise.all([
    controller.shutdownBotSessionRuntime(),
    controller.shutdownBotSessionRuntime(),
  ]);
  assert.equal(controller.isShutdownLatched(), true);
  assert.equal(getServiceShutdownCalls(), 1);
  assert.ok(events.includes("powerMonitor.removeListener"));
  assert.ok(events.includes("stopBotPeers"));
  assert.ok(events.includes("stopBotHealth"));

  // Late calls after shutdown must refuse new service creation cleanly.
  const countBefore = events.length;
  await assert.rejects(controller.botSessionRuntime(), BotSessionRuntimeShutdownError);
  await controller.initializeBotSessionRuntime();
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(getCreateCalls(), 1);
  assert.equal(events.length, countBefore);
});

test("shutdownBotSessionRuntime drains in-flight initializeBotSessionRuntime and aborts before starting services", async () => {
  const initGate = deferred<{ removedOrphans: unknown[]; interrupted: unknown[] }>();
  const { controller, events } = createHarness({
    onServiceInitialize: () => initGate.promise,
  });

  const initPromise = controller.initializeBotSessionRuntime();
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(events, ["createRuntime", "service.initialize"]);

  // Trigger shutdown while service.initialize() is still in flight.
  const shutdownPromise = controller.shutdownBotSessionRuntime();
  assert.equal(controller.isShutdownLatched(), true);

  // Teardown must wait for in-flight initialization to drain before running stop steps.
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(events.includes("service.shutdown"), false);

  // Release service.initialize(): initializeBotSessionRuntime must abort before
  // starting peers, messages, powerMonitor, or health checks.
  initGate.resolve({ removedOrphans: [], interrupted: [] });
  await Promise.all([initPromise, shutdownPromise]);

  assert.equal(events.includes("startBotPeers"), false);
  assert.equal(events.includes("startBotMessages"), false);
  assert.equal(events.includes("powerMonitor.on"), false);
  assert.equal(events.includes("startBotHealth"), false);
  assert.ok(events.includes("service.shutdown"));
  assert.ok(events.includes("shutdownToolSources"));
});

test("committed process quit fence refuses botSessionRuntime and initializeBotSessionRuntime before shutdown runs", async () => {
  const { fence, controller, events, getCreateCalls } = createHarness();

  fence.commitProcessShutdown();
  await assert.rejects(controller.botSessionRuntime(), BotSessionRuntimeShutdownError);
  await controller.initializeBotSessionRuntime();
  await new Promise((resolve) => setImmediate(resolve));

  assert.equal(getCreateCalls(), 0);
  assert.deepEqual(events, []);
});

test("shutdownBotSessionRuntime before any runtime exists still latches permanently", async () => {
  const { controller, getCreateCalls } = createHarness();

  await controller.shutdownBotSessionRuntime();
  assert.equal(controller.isShutdownLatched(), true);
  await assert.rejects(controller.botSessionRuntime(), BotSessionRuntimeShutdownError);
  assert.equal(getCreateCalls(), 0);
});

test("shutdownBotSessionRuntime runs every disposer even when earlier steps reject", async () => {
  const failingSteps = new Set([
    "stopBotPeers",
    "disposeBotMessages",
    "closeLiveProjection",
    "shutdownMemoryReview",
    "disposeRunWatchdog",
    "detachPowerMonitorResume",
    "stopBotHealth",
    "service.shutdown",
    "shutdownToolSources",
  ]);
  const { controller, events, warnLogs, getServiceShutdownCalls } = createHarness({
    failingSteps,
  });

  await controller.initializeBotSessionRuntime();
  await controller.shutdownBotSessionRuntime();

  assert.ok(events.includes("stopBotPeers"));
  assert.ok(events.includes("stopProjections"));
  assert.ok(events.includes("disposeBotMessages"));
  assert.ok(events.includes("closeLiveProjection"));
  assert.ok(events.includes("shutdownMemoryReview"));
  assert.ok(events.includes("disposeRunWatchdog"));
  assert.ok(events.includes("powerMonitor.removeListener"));
  assert.ok(events.includes("stopBotHealth"));
  assert.equal(getServiceShutdownCalls(), 1);
  assert.ok(events.includes("shutdownToolSources"));
  assert.equal(warnLogs.length, failingSteps.size);

  // The settled shutdown remains single-flight and latched.
  await controller.shutdownBotSessionRuntime();
  assert.equal(getServiceShutdownCalls(), 1);
  assert.equal(warnLogs.length, failingSteps.size);
  assert.equal(controller.isShutdownLatched(), true);
  await assert.rejects(controller.botSessionRuntime(), BotSessionRuntimeShutdownError);
});
