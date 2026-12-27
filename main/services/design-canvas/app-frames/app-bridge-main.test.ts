// Injecting the live app bridge into admitted app frames (design mode v2
// Phase 3a, D12, S11): which frames get it, with which nonce, and that the
// page can never hand main a value to wait on.

import assert from "node:assert/strict";
import { EventEmitter } from "node:events";
import test, { before } from "node:test";

import { createLazyModule, type LazyModule } from "../../../lazy-module.js";
import { installAppBridge, type AppBridgeSourceModule } from "./app-bridge-main.ts";

const ORIGIN = "http://127.0.0.1:5173";

const preloadedSourceModule = createLazyModule<AppBridgeSourceModule>(
  () => import("./app-bridge-source.js"),
);

before(async () => {
  await preloadedSourceModule.load();
});

function createDeferredSource(implementation?: (nonce: string) => string): {
  sourceModule: LazyModule<AppBridgeSourceModule>;
  loadCalls: () => number;
  resolve: () => void;
  reject: (error: Error) => void;
} {
  let calls = 0;
  let resolveLoader!: (mod: AppBridgeSourceModule) => void;
  let rejectLoader!: (error: Error) => void;
  const pending = new Promise<AppBridgeSourceModule>((resolve, reject) => {
    resolveLoader = resolve;
    rejectLoader = reject;
  });
  const sourceModule = createLazyModule<AppBridgeSourceModule>(() => {
    calls += 1;
    return pending;
  });
  return {
    sourceModule,
    loadCalls: () => calls,
    resolve: () => {
      resolveLoader({
        appBridgeInjection:
          implementation ?? ((nonce) => `void (() => {})(${JSON.stringify(nonce)}, null)`),
      });
    },
    reject: (error: Error) => {
      rejectLoader(error);
    },
  };
}

class FakeFrame extends EventEmitter {
  readonly calls: Array<{ code: string; userGesture: boolean | undefined }> = [];
  result: unknown = Promise.resolve(undefined);
  destroyed = false;
  constructor(
    readonly frameTreeNodeId: number,
    public origin: string,
    readonly processId = 1,
    readonly routingId = frameTreeNodeId,
  ) {
    super();
  }
  isDestroyed(): boolean {
    return this.destroyed;
  }
  executeJavaScript(code: string, userGesture?: boolean): unknown {
    this.calls.push({ code, userGesture });
    return this.result;
  }
  nonces(): string[] {
    return this.calls.map((call) => /\)\("([^"]+)",/u.exec(call.code)?.[1] ?? "?");
  }
}

function setup(
  options: {
    enabled?: boolean;
    members?: number[];
    appOrigins?: string[];
    sourceModule?: LazyModule<AppBridgeSourceModule> | null;
  } = {},
) {
  const contents = new EventEmitter();
  const frames = new Map<string, FakeFrame>();
  const members = new Set(options.members ?? [7]);
  const appOrigins = new Set(options.appOrigins ?? [ORIGIN]);
  let counter = 0;
  const remove = installAppBridge(contents, {
    enabled: options.enabled ?? true,
    registry: () => ({ isAppFrame: (id: number) => members.has(id) }),
    isAppOrigin: (origin) => appOrigins.has(origin),
    fromId: (processId, routingId) => frames.get(`${processId}:${routingId}`) ?? null,
    nonce: () => `nonce-${++counter}`,
    ...(options.sourceModule === null
      ? {}
      : { sourceModule: options.sourceModule ?? preloadedSourceModule }),
  });
  const add = (frame: FakeFrame) => {
    frames.set(`${frame.processId}:${frame.routingId}`, frame);
    return frame;
  };
  const created = (frame: FakeFrame) => contents.emit("frame-created", {}, { frame });
  const finished = (frame: FakeFrame, isMainFrame = false) =>
    contents.emit("did-frame-finish-load", {}, isMainFrame, frame.processId, frame.routingId);
  const navigated = (frame: FakeFrame, isMainFrame = false, code = 200) =>
    contents.emit(
      "did-frame-navigate",
      {},
      `${frame.origin}/`,
      code,
      "",
      isMainFrame,
      frame.processId,
      frame.routingId,
    );
  return { contents, add, created, finished, navigated, remove, members, appOrigins };
}

test("a registered app frame gets the bridge on dom-ready, with a nonce and userGesture false", () => {
  const s = setup();
  const frame = s.add(new FakeFrame(7, ORIGIN));
  s.created(frame);
  assert.equal(frame.calls.length, 0, "nothing before dom-ready");
  frame.emit("dom-ready");
  assert.equal(frame.calls.length, 1);
  assert.equal(frame.calls[0]!.userGesture, false);
  assert.match(frame.calls[0]!.code, /^void \(/u, "the expression's value is undefined");
  assert.deepEqual(frame.nonces(), ["nonce-1"]);
});

test("did-frame-finish-load in the same document reuses the nonce; after did-frame-navigate it is new", () => {
  const s = setup();
  const frame = s.add(new FakeFrame(7, ORIGIN));
  s.created(frame);
  frame.emit("dom-ready");
  s.finished(frame);
  s.navigated(frame);
  s.finished(frame);
  assert.deepEqual(frame.nonces(), ["nonce-1", "nonce-1", "nonce-2"]);
});

test("after a full navigation, the next dom-ready injects again with the new document's nonce, until the bridge is removed", () => {
  const s = setup();
  const frame = s.add(new FakeFrame(7, ORIGIN));
  s.created(frame);
  frame.emit("dom-ready");
  s.navigated(frame);
  frame.emit("dom-ready");
  assert.deepEqual(
    frame.nonces(),
    ["nonce-1", "nonce-2"],
    "a reload is bridged before its load event",
  );
  s.remove();
  s.navigated(frame);
  frame.emit("dom-ready");
  assert.deepEqual(frame.nonces(), ["nonce-1", "nonce-2"], "nothing once removed");
});

test("a nested frame, a frame on another origin, and file, genui, backstop or main frames get nothing", () => {
  const s = setup({ members: [7, 8] });
  const nested = s.add(new FakeFrame(9, ORIGIN));
  const moved = s.add(new FakeFrame(8, "http://127.0.0.1:6006"));
  const design = s.add(new FakeFrame(10, "null"));
  const genui = s.add(new FakeFrame(11, "null"));
  const backstop = s.add(new FakeFrame(12, "http://127.0.0.1:9999"));
  const main = s.add(new FakeFrame(1, "file://"));
  for (const frame of [nested, moved, design, genui, backstop]) {
    s.created(frame);
    frame.emit("dom-ready");
    s.finished(frame);
  }
  s.created(main);
  main.emit("dom-ready");
  s.finished(main, true);
  for (const frame of [nested, moved, design, genui, backstop, main])
    assert.equal(frame.calls.length, 0, String(frame.frameTreeNodeId));
});

test("a rejected executeJavaScript is swallowed, and a thenable result is never awaited", async () => {
  const s = setup();
  const rejected = s.add(new FakeFrame(7, ORIGIN));
  rejected.result = Promise.reject(new Error("frame navigated away"));
  s.finished(rejected);
  const thenable = s.add(new FakeFrame(7, ORIGIN, 2, 70));
  let adopted = 0;
  thenable.result = { then: () => (adopted += 1) };
  s.finished(thenable);
  const thrower = s.add(new FakeFrame(7, ORIGIN, 3, 71));
  thrower.executeJavaScript = () => {
    throw new Error("Render frame was disposed");
  };
  s.finished(thrower);
  await new Promise((resolve) => setTimeout(resolve, 5));
  assert.equal(rejected.calls.length, 1);
  assert.equal(adopted, 0);
});

test("each window gets its own injection, and with live apps off nothing is listened to", () => {
  const first = setup();
  const second = setup();
  for (const s of [first, second]) {
    const frame = s.add(new FakeFrame(7, ORIGIN));
    s.finished(frame);
    assert.equal(frame.calls.length, 1);
  }
  first.remove();
  const after = first.add(new FakeFrame(7, ORIGIN, 4, 72));
  first.finished(after);
  assert.equal(after.calls.length, 0, "removed");

  const off = setup({ enabled: false });
  for (const event of ["frame-created", "did-frame-finish-load", "did-frame-navigate"])
    assert.equal(off.contents.listenerCount(event), 0, event);
});

// Phase 4b (S169, N1): an HTTP error document is never bridged.
test("a frame whose document answered 500 isn't injected on dom-ready or finish-load, and the next 200 document is", () => {
  const s = setup();
  const frame = s.add(new FakeFrame(7, ORIGIN));
  s.created(frame);
  s.navigated(frame, false, 500);
  frame.emit("dom-ready");
  s.finished(frame);
  assert.equal(frame.calls.length, 0, "the error page posts no ready");
  s.navigated(frame, false, 404);
  frame.emit("dom-ready");
  assert.equal(frame.calls.length, 0);
  s.navigated(frame, false, 200);
  frame.emit("dom-ready");
  s.finished(frame);
  assert.equal(frame.calls.length, 2);
});

test("the >= 400 set never holds more than 512 frames", () => {
  const ids = Array.from({ length: 513 }, (_, index) => index + 1);
  const s = setup({ members: ids });
  const frames = ids.map((id) => s.add(new FakeFrame(id, ORIGIN)));
  for (const frame of frames) {
    s.created(frame);
    s.navigated(frame, false, 500);
  }
  // The oldest entry went out when the 513th came in; the newest is still held.
  frames[0]!.emit("dom-ready");
  frames[512]!.emit("dom-ready");
  assert.equal(frames[0]!.calls.length, 1);
  assert.equal(frames[512]!.calls.length, 0);
});

async function flushMicrotasks(): Promise<void> {
  await Promise.resolve();
  await Promise.resolve();
  await new Promise((resolve) => setTimeout(resolve, 0));
}

test("first admitted app frame loads bridge source lazily, then subsequent commits inject synchronously", async () => {
  const s = setup({ sourceModule: null });
  const frame = s.add(new FakeFrame(7, ORIGIN));
  s.created(frame);
  frame.emit("dom-ready");
  assert.equal(frame.calls.length, 0, "first commit waits for lazy source load");

  await flushMicrotasks();
  assert.equal(frame.calls.length, 1);
  assert.equal(frame.calls[0]!.userGesture, false);
  assert.match(frame.calls[0]!.code, /^void \(/u);
  assert.deepEqual(frame.nonces(), ["nonce-1"]);

  // Cached via peek(): subsequent commits inject synchronously with the same document nonce.
  s.finished(frame);
  assert.equal(frame.calls.length, 2, "cached source injects synchronously");
  assert.deepEqual(frame.nonces(), ["nonce-1", "nonce-1"]);
});

test("non-app frames and HTTP error frames never trigger lazy bridge source loading", () => {
  const deferred = createDeferredSource();
  const s = setup({ members: [7], sourceModule: deferred.sourceModule });
  const nested = s.add(new FakeFrame(9, ORIGIN));
  const wrongOrigin = s.add(new FakeFrame(7, "http://127.0.0.1:6006"));
  const errored = s.add(new FakeFrame(7, ORIGIN, 2, 70));

  s.created(nested);
  nested.emit("dom-ready");
  s.finished(nested);
  s.created(wrongOrigin);
  wrongOrigin.emit("dom-ready");
  s.created(errored);
  s.navigated(errored, false, 500);
  errored.emit("dom-ready");

  assert.equal(deferred.loadCalls(), 0);
});

test("in-flight bridge source load cancels if disposed, destroyed, unregistered, origin-changed, or errored", async () => {
  // 1. Disposed while loading
  {
    const deferred = createDeferredSource();
    const s = setup({ sourceModule: deferred.sourceModule });
    const frame = s.add(new FakeFrame(7, ORIGIN));
    s.created(frame);
    frame.emit("dom-ready");
    await Promise.resolve();
    assert.equal(deferred.loadCalls(), 1);
    s.remove();
    deferred.resolve();
    await flushMicrotasks();
    assert.equal(frame.calls.length, 0, "disposed bridge must not inject");
  }

  // 2. Frame destroyed while loading
  {
    const deferred = createDeferredSource();
    const s = setup({ sourceModule: deferred.sourceModule });
    const frame = s.add(new FakeFrame(7, ORIGIN));
    s.created(frame);
    frame.emit("dom-ready");
    frame.destroyed = true;
    deferred.resolve();
    await flushMicrotasks();
    assert.equal(frame.calls.length, 0, "destroyed frame must not inject");
  }

  // 3. Frame removed from registry while loading
  {
    const deferred = createDeferredSource();
    const s = setup({ sourceModule: deferred.sourceModule });
    const frame = s.add(new FakeFrame(7, ORIGIN));
    s.created(frame);
    frame.emit("dom-ready");
    s.members.delete(7);
    deferred.resolve();
    await flushMicrotasks();
    assert.equal(frame.calls.length, 0, "unregistered frame must not inject");
  }

  // 4. Frame origin changed while loading
  {
    const deferred = createDeferredSource();
    const s = setup({ sourceModule: deferred.sourceModule });
    const frame = s.add(new FakeFrame(7, ORIGIN));
    s.created(frame);
    frame.emit("dom-ready");
    frame.origin = "http://127.0.0.1:6006";
    deferred.resolve();
    await flushMicrotasks();
    assert.equal(frame.calls.length, 0, "frame on non-app origin must not inject");
  }

  // 5. Frame navigated to an HTTP 500 error while loading
  {
    const deferred = createDeferredSource();
    const s = setup({ sourceModule: deferred.sourceModule });
    const frame = s.add(new FakeFrame(7, ORIGIN));
    s.created(frame);
    frame.emit("dom-ready");
    s.navigated(frame, false, 500);
    deferred.resolve();
    await flushMicrotasks();
    assert.equal(frame.calls.length, 0, "errored document must not inject");
  }
});

test("in-flight bridge source load aborts on navigation and next document injects synchronously with a fresh nonce", async () => {
  const deferred = createDeferredSource();
  const s = setup({ sourceModule: deferred.sourceModule });
  const frame = s.add(new FakeFrame(7, ORIGIN));
  s.created(frame);
  frame.emit("dom-ready");
  await Promise.resolve();
  assert.equal(deferred.loadCalls(), 1);

  // Navigate to a new 200 document while the import is still in flight.
  s.navigated(frame, false, 200);
  deferred.resolve();
  await flushMicrotasks();
  assert.equal(frame.calls.length, 0, "stale navigation load must not inject");

  // The new document's dom-ready injects synchronously using the now-cached module.
  frame.emit("dom-ready");
  assert.equal(frame.calls.length, 1);
  assert.deepEqual(frame.nonces(), ["nonce-1"]);
});

test("in-flight bridge source load remains cancelled even after >512 other frames navigate", async () => {
  const deferred = createDeferredSource();
  const s = setup({ sourceModule: deferred.sourceModule });
  const frame = s.add(new FakeFrame(7, ORIGIN));
  s.created(frame);
  frame.emit("dom-ready");
  await Promise.resolve();
  assert.equal(deferred.loadCalls(), 1);

  // Navigate frame 7, then navigate 520 other frames while the load is still in flight.
  s.navigated(frame, false, 200);
  for (let i = 100; i < 620; i += 1) {
    const other = s.add(new FakeFrame(i, ORIGIN, 2, i));
    s.navigated(other, false, 200);
  }

  deferred.resolve();
  await flushMicrotasks();
  assert.equal(
    frame.calls.length,
    0,
    "stale load must stay cancelled after many other navigations",
  );
});

test("a rejected lazy bridge source load is swallowed and does not throw", async () => {
  const deferred = createDeferredSource();
  const s = setup({ sourceModule: deferred.sourceModule });
  const frame = s.add(new FakeFrame(7, ORIGIN));
  s.created(frame);
  frame.emit("dom-ready");
  deferred.reject(new Error("shutdown committed"));
  await flushMicrotasks();
  assert.equal(frame.calls.length, 0);
});
