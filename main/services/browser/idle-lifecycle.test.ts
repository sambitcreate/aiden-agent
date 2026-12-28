import assert from "node:assert/strict";
import { test } from "node:test";
import { BrowserActionQueue } from "./core.js";
import {
  BROWSER_IDLE_FREEZE_MS,
  BROWSER_IDLE_LOW_MEMORY_SLEEP_MS,
  BROWSER_IDLE_LRU_GRACE_MS,
  BROWSER_IDLE_MAX_AWAKE_TABS,
  BROWSER_IDLE_SLEEP_MS,
  BrowserIdleLifecycle,
  evaluateIdleTabEligibility,
  lowMemoryThresholdBytes,
  parseProcMemInfoAvailableBytes,
  parseVmStatAvailableBytes,
  type IdleTabCandidate,
  type IdleTabEligibilityInput,
} from "./idle-lifecycle.js";

function baseEligibility(
  overrides: Partial<IdleTabEligibilityInput> = {},
): IdleTabEligibilityInput {
  return {
    visible: false,
    closing: false,
    destroyed: false,
    queueBusy: false,
    activeHosts: 0,
    held: false,
    recording: false,
    pendingRecorder: false,
    pip: false,
    grab: false,
    picking: false,
    audible: false,
    muted: false,
    devToolsOpened: false,
    openPopupCount: 0,
    url: "https://example.com",
    hasPreviewReservation: false,
    isPreviewUrl: (url) => url.includes("__aiden_preview"),
    ...overrides,
  };
}

interface MockTab extends IdleTabCandidate {
  unsentText?: boolean;
}

function createHarness(initialNow = 1_000_000_000) {
  let currentNow = initialNow;
  let lowMemory = false;
  let lowMemoryChecks = 0;
  const tabs = new Map<string, MockTab>();
  const frozenEvents: string[] = [];
  const unloadedEvents: string[] = [];
  const probedEvents: string[] = [];
  let onBeforeProbe: ((tabId: string) => void) | undefined;

  const lifecycle = new BrowserIdleLifecycle({
    listTabs: () => [...tabs.values()].map((tab) => ({ ...tab })),
    canFreeze: (tabId) => tabs.get(tabId)?.canFreeze ?? false,
    canUnload: (tabId) => tabs.get(tabId)?.canUnload ?? false,
    hasUnsentText: async (tabId) => {
      probedEvents.push(tabId);
      onBeforeProbe?.(tabId);
      return tabs.get(tabId)?.unsentText === true;
    },
    freezeTab: async (tabId) => {
      const tab = tabs.get(tabId);
      if (!tab) return;
      tab.frozen = true;
      frozenEvents.push(tabId);
    },
    unloadTab: async (tabId) => {
      if (!tabs.delete(tabId)) return;
      unloadedEvents.push(tabId);
    },
    isLowMemory: async () => {
      lowMemoryChecks += 1;
      return lowMemory;
    },
    now: () => currentNow,
  });

  return {
    lifecycle,
    tabs,
    frozenEvents,
    unloadedEvents,
    probedEvents,
    addTab(id: string, idleMs: number, overrides: Partial<MockTab> = {}) {
      tabs.set(id, {
        id,
        lastActiveAt: currentNow - idleMs,
        frozen: false,
        canFreeze: true,
        canUnload: true,
        ...overrides,
      });
    },
    advance(ms: number) {
      currentNow += ms;
    },
    setLowMemory(value: boolean) {
      lowMemory = value;
    },
    lowMemoryChecks: () => lowMemoryChecks,
    setOnBeforeProbe(fn: ((tabId: string) => void) | undefined) {
      onBeforeProbe = fn;
    },
  };
}

test("freezes eligible hidden tabs after 2 minutes without double-freezing", async () => {
  const h = createHarness();
  h.addTab("recent", BROWSER_IDLE_FREEZE_MS - 1);
  h.addTab("stale", BROWSER_IDLE_FREEZE_MS);

  await h.lifecycle.sweep();
  assert.deepEqual(h.frozenEvents, ["stale"]);
  assert.deepEqual(h.unloadedEvents, []);
  assert.equal(h.lowMemoryChecks(), 0);

  // Second sweep should not freeze an already-frozen tab again.
  await h.lifecycle.sweep();
  assert.deepEqual(h.frozenEvents, ["stale"]);
});

test("unloads eligible tabs after 15 minutes by default and skips memory check outside 5-15m window", async () => {
  const h = createHarness();
  h.addTab("under-5m", BROWSER_IDLE_LOW_MEMORY_SLEEP_MS - 1_000);
  h.addTab("over-15m", BROWSER_IDLE_SLEEP_MS);

  await h.lifecycle.sweep();
  assert.deepEqual(h.unloadedEvents, ["over-15m"]);
  assert.equal(h.lowMemoryChecks(), 0, "memory check should be skipped when no tab is in 5-15m");
  assert.equal(h.tabs.has("under-5m"), true);
  assert.equal(h.tabs.has("over-15m"), false);
});

test("checks host memory lazily for 5-15m idle tabs and accelerates unload to 5 minutes when low", async () => {
  const h = createHarness();
  h.addTab("mid-idle", BROWSER_IDLE_LOW_MEMORY_SLEEP_MS + 10_000);

  // Under normal memory, the 5-15m tab freezes instead of unloading.
  h.setLowMemory(false);
  await h.lifecycle.sweep();
  assert.equal(h.lowMemoryChecks(), 1);
  assert.deepEqual(h.unloadedEvents, []);
  assert.deepEqual(h.frozenEvents, ["mid-idle"]);

  // Under low memory, the same tab unloads immediately without re-probing a frozen renderer.
  h.probedEvents.length = 0;
  h.setLowMemory(true);
  await h.lifecycle.sweep();
  assert.equal(h.lowMemoryChecks(), 2);
  assert.deepEqual(h.unloadedEvents, ["mid-idle"]);
  assert.deepEqual(h.probedEvents, [], "already-frozen tab should not be re-probed before unload");
});

test("enforces global 3-tab awake LRU cap after the 2-minute grace period", async () => {
  const h = createHarness();
  assert.equal(BROWSER_IDLE_MAX_AWAKE_TABS, 3);

  // Five tabs all under the 2-minute grace period stay awake.
  for (let i = 0; i < 5; i += 1) {
    h.addTab(`grace-${i}`, BROWSER_IDLE_LRU_GRACE_MS - 10_000 + i * 1_000);
  }
  await h.lifecycle.sweep();
  assert.deepEqual(h.unloadedEvents, []);

  // Once past the 2-minute grace period, the 2 least recently active tabs unload and 3 remain.
  h.advance(20_000);
  await h.lifecycle.sweep();
  assert.deepEqual(h.unloadedEvents, ["grace-3", "grace-4"]);
  assert.equal(h.tabs.size, 3);
  assert.equal(h.tabs.has("grace-0"), true);
  assert.equal(h.tabs.has("grace-1"), true);
  assert.equal(h.tabs.has("grace-2"), true);
});

test("skips freezing and unloading when unsent form text is detected", async () => {
  const h = createHarness();
  h.addTab("draft-old", BROWSER_IDLE_SLEEP_MS + 60_000, { unsentText: true });
  h.addTab("draft-mid", BROWSER_IDLE_FREEZE_MS + 30_000, { unsentText: true });

  await h.lifecycle.sweep();
  assert.deepEqual(h.unloadedEvents, []);
  assert.deepEqual(h.frozenEvents, []);
  // Each tab should be probed at most once per sweep even when checked by both sleep and freeze stages.
  assert.deepEqual(h.probedEvents, ["draft-old", "draft-mid"]);
});

test("re-checks eligibility after async unsent-text probe before freezing or unloading", async () => {
  const h = createHarness();
  h.addTab("woken-during-probe", BROWSER_IDLE_SLEEP_MS + 1_000);
  h.setOnBeforeProbe((tabId) => {
    const tab = h.tabs.get(tabId);
    if (tab) {
      tab.canUnload = false;
      tab.canFreeze = false;
    }
  });

  await h.lifecycle.sweep();
  assert.deepEqual(h.unloadedEvents, []);
  assert.deepEqual(h.frozenEvents, []);
});

test("evaluateIdleTabEligibility enforces every exemption guard", () => {
  assert.deepEqual(evaluateIdleTabEligibility(baseEligibility()), {
    canFreeze: true,
    canUnload: true,
  });

  const fullExemptions: Array<[string, Partial<IdleTabEligibilityInput>]> = [
    ["visible", { visible: true }],
    ["closing", { closing: true }],
    ["destroyed", { destroyed: true }],
    ["queueBusy", { queueBusy: true }],
    ["activeHosts", { activeHosts: 1 }],
    ["held", { held: true }],
    ["recording", { recording: true }],
    ["pendingRecorder", { pendingRecorder: true }],
    ["pip", { pip: true }],
    ["grab", { grab: true }],
    ["picking", { picking: true }],
    ["unmuted audio", { audible: true, muted: false }],
    ["DevTools open", { devToolsOpened: true }],
    ["open child popup", { openPopupCount: 1 }],
  ];

  for (const [label, override] of fullExemptions) {
    assert.deepEqual(
      evaluateIdleTabEligibility(baseEligibility(override)),
      { canFreeze: false, canUnload: false },
      `expected ${label} to exempt tab from freeze and unload`,
    );
  }

  // Muted audio does not exempt a hidden tab.
  assert.deepEqual(evaluateIdleTabEligibility(baseEligibility({ audible: true, muted: true })), {
    canFreeze: true,
    canUnload: true,
  });

  // Closing the last child popup makes the opener tab eligible again.
  assert.deepEqual(evaluateIdleTabEligibility(baseEligibility({ openPopupCount: 0 })), {
    canFreeze: true,
    canUnload: true,
  });

  // about:blank and local file preview URLs are exempt from unload, not freeze.
  const unloadExemptions: Array<[string, Partial<IdleTabEligibilityInput>]> = [
    ["about:blank", { url: "about:blank" }],
    ["empty url", { url: "" }],
    ["preview url", { url: "http://127.0.0.1:4123/index.html?__aiden_preview=tok" }],
    [
      "pending preview url",
      { pendingNavigationUrl: "http://127.0.0.1:4123/doc.pdf?__aiden_preview=tok" },
    ],
    ["active preview reservation", { hasPreviewReservation: true }],
  ];

  for (const [label, override] of unloadExemptions) {
    assert.deepEqual(
      evaluateIdleTabEligibility(baseEligibility(override)),
      { canFreeze: true, canUnload: false },
      `expected ${label} to exempt tab from unload`,
    );
  }
});

test("stop prevents subsequent sweeps and clears the interval cleanly", async () => {
  const h = createHarness();
  h.addTab("stale", BROWSER_IDLE_SLEEP_MS + 1_000);
  h.lifecycle.start();
  h.lifecycle.stop();
  await h.lifecycle.sweep();
  assert.deepEqual(h.unloadedEvents, []);
  assert.deepEqual(h.frozenEvents, []);
});

test("platform memory parsers extract available memory accurately", () => {
  const vmStat = [
    "Mach Virtual Memory Statistics: (page size of 16384 bytes)",
    "Pages free:                               1000.",
    "Pages active:                            50000.",
    "Pages inactive:                           2000.",
    "Pages speculative:                         500.",
    "Pages purgeable:                          3000.",
  ].join("\n");
  assert.equal(parseVmStatAvailableBytes(vmStat), (1000 + 2000 + 3000) * 16384);
  assert.equal(parseVmStatAvailableBytes("malformed"), undefined);

  const memInfo = [
    "MemTotal:       16384000 kB",
    "MemFree:          512000 kB",
    "MemAvailable:    4096000 kB",
  ].join("\n");
  assert.equal(parseProcMemInfoAvailableBytes(memInfo), 4096000 * 1024);
  assert.equal(parseProcMemInfoAvailableBytes("MemFree: 512000 kB"), undefined);

  const GiB = 1024 * 1024 * 1024;
  assert.equal(lowMemoryThresholdBytes(8 * GiB), GiB);
  assert.equal(lowMemoryThresholdBytes(16 * GiB), Math.floor(16 * GiB * 0.1));
  assert.equal(lowMemoryThresholdBytes(64 * GiB), 2 * GiB);
});

test("BrowserActionQueue.busy reflects active and queued commands", async () => {
  const queue = new BrowserActionQueue();
  assert.equal(queue.busy, false);

  let releaseFirst!: () => void;
  const gate = new Promise<void>((resolve) => {
    releaseFirst = resolve;
  });
  const first = queue.run(() => gate);
  assert.equal(queue.busy, true);

  const second = queue.run(async () => {});
  assert.equal(queue.busy, true);

  releaseFirst();
  await Promise.all([first, second]);
  assert.equal(queue.busy, false);
});
