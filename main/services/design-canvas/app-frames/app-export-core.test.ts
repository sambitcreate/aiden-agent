// What a live app frame's Download decides (design mode v2 Phase 3a, D18,
// S73): the export window's options and navigation rules, its registration
// as an export window, and when the app has settled.

import assert from "node:assert/strict";
import { EventEmitter } from "node:events";
import test from "node:test";
import { Window } from "happy-dom";

import { getEventListeners } from "node:events";
import {
  APP_EXPORT_DARK_SCRIPT,
  AppExportTimeout,
  COMPONENT_SNAPSHOT_MAX_BYTES,
  COMPONENT_SNAPSHOT_READY_SCRIPT,
  type SnapshotNativeImage,
  abortableSleep,
  appExportPixels,
  appExportWindowOptions,
  encodeBoundedSnapshotPng,
  guardAppExportContents,
  waitForQuietNetwork,
  withAppExportRegistration,
} from "./app-export-core.ts";
import { AppFrameRegistry } from "./app-frame-registry.ts";

const ORIGIN = "http://127.0.0.1:5173";

test("the export window is hidden, sandboxed, dialog-free, preload-free, at zoom 1, on the default session", () => {
  const options = appExportWindowOptions({ width: 1280, height: 800 });
  assert.equal(options.show, false);
  assert.deepEqual({ width: options.width, height: options.height }, { width: 1280, height: 800 });
  const web = options.webPreferences as Record<string, unknown>;
  assert.equal(web.sandbox, true);
  assert.equal(web.contextIsolation, true);
  assert.equal(web.nodeIntegration, false);
  assert.equal(web.disableDialogs, true);
  assert.equal(web.zoomFactor, 1);
  for (const key of ["preload", "session", "partition"])
    assert.equal(key in web, false, `no ${key}: the default session, nothing injected`);
});

test("a PNG is the viewport's width by the page's height, at 1×, never shorter than the viewport", () => {
  assert.deepEqual(appExportPixels({ width: 1280, height: 800 }, 2400.2, 16_000), {
    width: 1280,
    height: 2401,
  });
  assert.deepEqual(appExportPixels({ width: 1280, height: 800 }, 300, 16_000), {
    width: 1280,
    height: 800,
  });
  assert.deepEqual(appExportPixels({ width: 390, height: 844 }, 90_000, 16_000), {
    width: 390,
    height: 16_000,
  });
  assert.deepEqual(appExportPixels({ width: 390, height: 844 }, Number.NaN, 16_000), {
    width: 390,
    height: 844,
  });
});

function fakeContents() {
  const emitter = new EventEmitter();
  const zooms: number[] = [];
  let openHandler: (() => unknown) | undefined;
  let policy: string | undefined;
  const contents = Object.assign(emitter, {
    setZoomFactor: (factor: number) => zooms.push(factor),
    setWindowOpenHandler: (handler: () => unknown) => (openHandler = handler),
    setWebRTCIPHandlingPolicy: (value: string) => (policy = value),
  });
  const navigate = (event: string, url: string, isMainFrame = true) => {
    let prevented = false;
    emitter.emit(event, { url, isMainFrame, preventDefault: () => (prevented = true) });
    return prevented ? "prevented" : "allowed";
  };
  return { contents, zooms, navigate, openHandler: () => openHandler?.(), policy: () => policy };
}

test("the export window sets zoom 1 on each commit, opens nothing and goes nowhere but its app", () => {
  const f = fakeContents();
  const guard = guardAppExportContents(f.contents as never, ORIGIN);
  assert.equal(f.policy(), "disable_non_proxied_udp");
  assert.deepEqual(f.openHandler(), { action: "deny" });
  f.contents.emit("did-navigate");
  f.contents.emit("did-navigate");
  assert.deepEqual(f.zooms, [1, 1]);

  assert.equal(
    f.navigate("will-frame-navigate", `${ORIGIN}/pricing`),
    "allowed",
    "the first load of the app",
  );
  assert.equal(f.navigate("will-frame-navigate", "https://example.com/"), "prevented");
  assert.equal(
    f.navigate("will-frame-navigate", `${ORIGIN}/embed`, false),
    "prevented",
    "frames inside the app draw empty",
  );
  assert.equal(
    f.navigate("will-redirect", `${ORIGIN}/pricing/`),
    "allowed",
    "a redirect within the app",
  );
  assert.equal(f.navigate("will-redirect", "http://127.0.0.1:6006/"), "prevented");
  assert.equal(f.navigate("will-redirect", `${ORIGIN}/x`, false), "prevented");
  assert.equal(
    f.navigate("will-navigate", `${ORIGIN}/other`),
    "prevented",
    "the page navigates nowhere itself",
  );
  guard.markLoaded();
  assert.equal(
    f.navigate("will-frame-navigate", `${ORIGIN}/again`),
    "prevented",
    "after the load, nothing more",
  );
});

test("the export window answers a Bluetooth chooser with no device, so Electron never picks the first one", () => {
  const f = fakeContents();
  guardAppExportContents(f.contents as never, ORIGIN);
  let prevented = false;
  let chosen: string | undefined;
  f.contents.emit(
    "select-bluetooth-device",
    { preventDefault: () => (prevented = true) },
    [{ deviceId: "d1", deviceName: "Keyboard" }],
    (id: string) => (chosen = id),
  );
  assert.equal(prevented, true);
  assert.equal(chosen, "");
});

test("the export window is registered for the render's life and unregistered on success, failure and timeout", async () => {
  const registry = new AppFrameRegistry({ mainContents: () => ({}), liveIds: () => new Set() });
  const seen: boolean[] = [];
  assert.equal(
    await withAppExportRegistration(registry, 9, async () => {
      seen.push(registry.isExportContents(9));
      return "drawn";
    }),
    "drawn",
  );
  assert.equal(registry.isExportContents(9), false);
  await assert.rejects(
    withAppExportRegistration(registry, 9, async () => {
      seen.push(registry.isExportContents(9));
      throw new Error("crashed");
    }),
    /crashed/u,
  );
  assert.equal(registry.isExportContents(9), false);
  // A plain function that throws before returning its promise is unregistered too.
  await assert.rejects(
    withAppExportRegistration(registry, 9, () => {
      throw new Error("threw at once");
    }),
    /threw at once/u,
  );
  assert.equal(registry.isExportContents(9), false);
  let fire: (() => void) | undefined;
  let cancelled = 0;
  const pending = withAppExportRegistration(
    registry,
    9,
    () => new Promise<never>(() => undefined),
    {
      schedule: (callback) => {
        fire = callback;
        return { cancel: () => (cancelled += 1) };
      },
    },
  );
  seen.push(registry.isExportContents(9));
  fire!();
  await assert.rejects(pending, /too long/u);
  assert.equal(registry.isExportContents(9), false);
  assert.deepEqual(seen, [true, true, true]);
  assert.equal(cancelled, 1);
  await assert.rejects(
    withAppExportRegistration(null, 9, async () => "drawn"),
    /network policy/u,
  );
});

test("the app has settled after 500 ms with no request started, or at the 15 s cap", async () => {
  let clock = 0;
  const sleep = async (ms: number) => {
    clock += ms;
  };
  let last: number | undefined;
  assert.equal(
    await waitForQuietNetwork({ lastRequestAt: () => last, now: () => clock, sleep }),
    "quiet",
  );
  assert.equal(clock, 500, "no request at all: quiet after 500 ms");

  clock = 0;
  const requests = [100, 450, 900];
  const busy = async (ms: number) => {
    clock += ms;
    while (requests.length > 0 && requests[0]! <= clock) last = requests.shift();
  };
  last = undefined;
  assert.equal(
    await waitForQuietNetwork({
      lastRequestAt: () => last,
      now: () => clock,
      sleep: busy,
      startedAt: 0,
    }),
    "quiet",
  );
  assert.equal(clock, 1_400, "500 ms after the last request, at 900");

  clock = 0;
  const chatty = async (ms: number) => {
    clock += ms;
    last = clock;
  };
  assert.equal(
    await waitForQuietNetwork({
      lastRequestAt: () => last,
      now: () => clock,
      sleep: chatty,
      startedAt: 0,
    }),
    "cap",
  );
  assert.ok(clock >= 15_000 && clock < 15_600);
});

test("the dark script sets the same three things the bridge's Dark switch does", () => {
  const window = new Window({ url: `${ORIGIN}/` });
  new Function("document", APP_EXPORT_DARK_SCRIPT)(window.document);
  const root = window.document.documentElement;
  assert.equal(root.style.colorScheme, "dark");
  assert.equal(root.getAttribute("data-theme"), "dark");
  assert.ok(root.classList.contains("dark"));
});

// ── 4a (S147): the signal design_inspect passes ──

test("4a: withAppExportRegistration and waitForQuietNetwork stop on an aborted signal, with the caller's AbortError", async () => {
  const registry = new AppFrameRegistry({ mainContents: () => ({}), liveIds: () => new Set() });
  const caller = new AbortController();
  let inner: AbortSignal | undefined;
  let slept = 0;
  const pending = withAppExportRegistration(
    registry,
    9,
    (signal) => {
      inner = signal;
      // A page that never settles: requests keep starting.
      let clock = 0;
      return waitForQuietNetwork({
        lastRequestAt: () => clock,
        now: () => clock,
        sleep: async (ms, sleepSignal) => {
          slept += 1;
          assert.equal(sleepSignal, signal, "the sleep gets the work's signal");
          clock += ms;
          if (slept === 3) caller.abort();
        },
        startedAt: 0,
        capMs: 1_000_000,
        signal,
      });
    },
    { signal: caller.signal },
  );
  await assert.rejects(
    pending,
    (error: Error) => error.name === "AbortError" && !(error instanceof AppExportTimeout),
  );
  assert.equal(inner?.aborted, true, "the work sees its signal aborted");
  assert.equal(slept, 3, "the quiet-network loop stopped at the abort");
  assert.equal(registry.isExportContents(9), false);
});

test("4a: after a timeout the work sees its signal aborted, rejects with AppExportTimeout, and its late rejection raises no unhandledRejection", async () => {
  const registry = new AppFrameRegistry({ mainContents: () => ({}), liveIds: () => new Set() });
  const unhandled: unknown[] = [];
  const spy = (reason: unknown) => unhandled.push(reason);
  process.on("unhandledRejection", spy);
  try {
    let fire: (() => void) | undefined;
    let inner: AbortSignal | undefined;
    let failLate: ((error: Error) => void) | undefined;
    const pending = withAppExportRegistration(
      registry,
      9,
      (signal) => {
        inner = signal;
        return new Promise<never>((_resolve, reject) => (failLate = reject));
      },
      { schedule: (callback) => ((fire = callback), { cancel: () => undefined }) },
    );
    fire!();
    await assert.rejects(
      pending,
      (error: Error) => error instanceof AppExportTimeout && /too long/u.test(error.message),
    );
    assert.equal(inner?.aborted, true);
    // The window is destroyed under a pending loadURL, which then rejects.
    failLate!(new Error("ERR_ABORTED"));
    await new Promise((resolve) => setImmediate(resolve));
    await new Promise((resolve) => setImmediate(resolve));
    assert.deepEqual(unhandled, []);
  } finally {
    process.off("unhandledRejection", spy);
  }
});

test("4a: an already-aborted signal refuses before registering", async () => {
  let registered = 0;
  const registry = { addExportContents: () => ((registered += 1), () => undefined) };
  let ran = false;
  const caller = new AbortController();
  caller.abort();
  await assert.rejects(
    withAppExportRegistration(registry, 9, async () => ((ran = true), "drawn"), {
      signal: caller.signal,
    }),
    (error: Error) => error.name === "AbortError",
  );
  assert.equal(registered, 0);
  assert.equal(ran, false);
});

test("4a: ten calls sharing one signal leave no abort listeners on it, and a call with no signal works as before", async () => {
  const registry = new AppFrameRegistry({ mainContents: () => ({}), liveIds: () => new Set() });
  const turn = new AbortController();
  for (let call = 0; call < 10; call += 1) {
    assert.equal(
      await withAppExportRegistration(
        registry,
        9,
        async (signal) => (signal.aborted ? "aborted" : "drawn"),
        { signal: turn.signal },
      ),
      "drawn",
    );
  }
  assert.equal(getEventListeners(turn.signal, "abort").length, 0);
  assert.equal(
    await withAppExportRegistration(registry, 9, async (signal) =>
      signal.aborted ? "aborted" : "drawn",
    ),
    "drawn",
  );
});

test("4a: an abort mid-sleep clears the sleep's timer at once", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const caller = new AbortController();
  let done = false;
  const sleeping = abortableSleep(10_000, caller.signal).then(() => (done = true));
  caller.abort();
  await sleeping;
  assert.equal(done, true, "resolved by the abort, not the clock");
  // Nothing is left on the clock: advancing it runs no stray callback.
  t.mock.timers.tick(10_000);
  const plain = abortableSleep(50).then(() => "slept");
  t.mock.timers.tick(50);
  assert.equal(await plain, "slept", "with no signal it is a plain sleep");
});

// ── 6c (S441, S442, m3): bounded component snapshot PNG encoding & readiness guard ──

function fakeSnapshotImage(
  width: number,
  height: number,
  bytesForSize: (w: number, h: number) => number,
  options: {
    empty?: boolean;
    resizes?: Array<{ width: number; height: number }>;
    encodes?: number[];
  } = {},
): SnapshotNativeImage {
  const resizes = options.resizes ?? [];
  const encodes = options.encodes ?? [];
  const make = (w: number, h: number): SnapshotNativeImage => ({
    isEmpty: () => options.empty === true,
    getSize: () => ({ width: w, height: h }),
    resize: (next) => {
      resizes.push({ width: next.width, height: next.height });
      return make(next.width, next.height);
    },
    toPNG: () => {
      const bytes = bytesForSize(w, h);
      encodes.push(bytes);
      return Buffer.alloc(bytes);
    },
  });
  return make(width, height);
}

test("6c: encodeBoundedSnapshotPng passes through images within 512 KiB untouched", () => {
  const resizes: Array<{ width: number; height: number }> = [];
  const image = fakeSnapshotImage(400, 240, () => 12_345, { resizes });
  const result = encodeBoundedSnapshotPng(image);
  assert.equal(result.ok, true);
  if (!result.ok) return;
  assert.equal(result.downscaled, false);
  assert.equal(result.width, 400);
  assert.equal(result.height, 240);
  assert.equal(result.bytes, 12_345);
  assert.equal(resizes.length, 0);
});

test("6c: encodeBoundedSnapshotPng downscales oversized captures preserving aspect ratio until under 512 KiB", () => {
  const resizes: Array<{ width: number; height: number }> = [];
  // Simulate high-entropy PNG (~3 bytes per pixel -> 1600x1200 = 5.76 MiB)
  const image = fakeSnapshotImage(1600, 1200, (w, h) => w * h * 3, { resizes });
  const result = encodeBoundedSnapshotPng(image, COMPONENT_SNAPSHOT_MAX_BYTES);
  assert.equal(result.ok, true);
  if (!result.ok) return;
  assert.equal(result.downscaled, true);
  assert.ok(
    result.bytes <= COMPONENT_SNAPSHOT_MAX_BYTES,
    `expected <= ${COMPONENT_SNAPSHOT_MAX_BYTES}, got ${result.bytes}`,
  );
  assert.ok(resizes.length >= 1 && resizes.length <= 6);
  // 4:3 aspect ratio preserved within rounding tolerance
  assert.ok(Math.abs(result.width / result.height - 1600 / 1200) < 0.02);
});

test("6c: encodeBoundedSnapshotPng returns too-large when PNG cannot fit cap, and empty for empty images", () => {
  const empty = fakeSnapshotImage(400, 240, () => 0, { empty: true });
  assert.deepEqual(encodeBoundedSnapshotPng(empty), { ok: false, reason: "empty" });

  // Uncompressible pathological image always returns > 512 KiB even after downscaling
  const uncompressible = fakeSnapshotImage(1600, 1200, () => COMPONENT_SNAPSHOT_MAX_BYTES + 1024);
  assert.deepEqual(encodeBoundedSnapshotPng(uncompressible), { ok: false, reason: "too-large" });

  // Tiny floor guard (<= 32 px side) stops without shrinking below floor
  const tinyOverCap = fakeSnapshotImage(32, 32, () => COMPONENT_SNAPSHOT_MAX_BYTES + 10);
  assert.deepEqual(encodeBoundedSnapshotPng(tinyOverCap), { ok: false, reason: "too-large" });
});

test("6c: encodeBoundedSnapshotPng pre-scales 4000x4000 captures before encoding so at most 2 PNG encodes run (Main m2)", () => {
  const resizes: Array<{ width: number; height: number }> = [];
  const encodes: number[] = [];
  // High-entropy 4000x4000 image (~3 bytes/pixel -> 48 MiB raw)
  const image = fakeSnapshotImage(4000, 4000, (w, h) => w * h * 3, { resizes, encodes });
  const result = encodeBoundedSnapshotPng(image, COMPONENT_SNAPSHOT_MAX_BYTES);
  assert.equal(result.ok, true);
  if (!result.ok) return;
  assert.equal(result.downscaled, true);
  assert.ok(
    result.bytes <= COMPONENT_SNAPSHOT_MAX_BYTES,
    `expected <= ${COMPONENT_SNAPSHOT_MAX_BYTES}, got ${result.bytes}`,
  );
  assert.ok(
    encodes.length <= 2,
    `expected at most 2 PNG encodes for 4000x4000 input, got ${encodes.length}`,
  );
  assert.equal(result.width, result.height, "square aspect ratio preserved");
});

test("6c: COMPONENT_SNAPSHOT_READY_SCRIPT rejects blank root and error boundary renders, and accepts text-only cards (Main m3)", () => {
  const evalReady = (html: string, lastErr?: unknown): boolean => {
    const win = new Window({ url: `${ORIGIN}/` });
    win.document.body.innerHTML = html;
    (win as unknown as { __aidenLastCardError?: unknown }).__aidenLastCardError = lastErr;
    return Boolean(
      new Function("document", "window", `return (${COMPONENT_SNAPSHOT_READY_SCRIPT});`)(
        win.document,
        win,
      ),
    );
  };
  assert.equal(evalReady('<div id="aiden-card-root"></div>'), false, "empty root is rejected");
  assert.equal(
    evalReady('<div id="aiden-card-root">   \n  </div>'),
    false,
    "whitespace-only root is rejected",
  );
  assert.equal(evalReady('<div id="aiden-card-root">Beta</div>'), true, "text-only card is ready");
  assert.equal(
    evalReady('<div id="aiden-card-root"><button>OK</button></div>'),
    true,
    "mounted DOM is ready",
  );
  assert.equal(
    evalReady('<div id="aiden-card-root"><button>OK</button></div>', { message: "boom" }),
    false,
    "early card error is rejected",
  );
  assert.equal(
    evalReady('<div id="aiden-card-root"><div data-aiden-card-error="1">Boom</div></div>'),
    false,
    "rendered error boundary is rejected",
  );
});
