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
}) {
  const fence = createProcessQuitFence();
  const events: string[] = [];
  let createCalls = 0;
  let serviceShutdownCalls = 0;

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
    },
    startBotMessages: async () => {
      events.push("startBotMessages");
    },
    disposeBotMessages: async () => {
      events.push("disposeBotMessages");
    },
    attachPowerMonitorResume: () => {
      events.push("powerMonitor.on");
    },
    detachPowerMonitorResume: () => {
      events.push("powerMonitor.removeListener");
    },
    startBotHealth: async () => {
      events.push("startBotHealth");
    },
    stopBotHealth: async () => {
      events.push("stopBotHealth");
    },
    stopProjections: () => {
      events.push("stopProjections");
    },
    closeLiveProjection: async () => {
      events.push("closeLiveProjection");
    },
    shutdownMemoryReview: () => {
      events.push("shutdownMemoryReview");
    },
    disposeRunWatchdog: () => {
      events.push("disposeRunWatchdog");
    },
    shutdownToolSources: async () => {
      events.push("shutdownToolSources");
    },
    logInfo: () => undefined,
    logWarn: () => undefined,
    logError: () => undefined,
  });

  return {
    fence,
    controller,
    events,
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
