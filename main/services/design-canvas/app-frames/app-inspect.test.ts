// design_inspect's runtime (design mode v2 Phase 4a, S126, S147): one slot
// per workspace across every chat, a fresh hidden load that stops on abort or
// after 30 s, and the answer the tool gets. A fake window stands in for
// Electron's.

import assert from "node:assert/strict";
import test from "node:test";
import type { DesignAppsSnapshot } from "../../../../renderer/shared/design-app.ts";
import type { DesignFrame } from "../../../../renderer/shared/design-canvas/schema.ts";
import { Window } from "happy-dom";
import type { AppRouteList } from "../../../../renderer/shared/design-canvas/app-routes.ts";
import {
  acquireAppInspectSlot,
  APP_DRAFT_TOKENS_DEADLINE_MS,
  appInspectQueuedWorkspaces,
  AppInspectBusy,
  inspectAppFrame,
  readAppTokensForDraft,
  runDesignInspect,
  type AppInspectWindow,
} from "./app-inspect.ts";
import { createDesignZoomGate } from "../zoom-gate.ts";
import type { SnapshotNativeImage } from "./app-export-core.ts";

const ORIGIN = "http://127.0.0.1:5173";
const tick = () => new Promise((resolve) => setImmediate(resolve));
const isAbort = (error: Error) => error.name === "AbortError";

test("two calls from two chats in one workspace run one after the other; another workspace isn't held up", async () => {
  const order: string[] = [];
  const first = await acquireAppInspectSlot("ws-a");
  const second = acquireAppInspectSlot("ws-a").then((release) => (order.push("a2"), release));
  const other = acquireAppInspectSlot("ws-b").then((release) => (order.push("b1"), release));
  await tick();
  assert.deepEqual(order, ["b1"], "the other workspace went at once; the second call waits");
  (await other)();
  first();
  (await second)();
  assert.deepEqual(order, ["b1", "a2"]);
  assert.equal(
    appInspectQueuedWorkspaces(),
    0,
    "each workspace's entry is gone after its last call",
  );
});

test("an abort while waiting leaves the queue at once, and the call after it still gets its turn", async () => {
  const first = await acquireAppInspectSlot("ws-a");
  const waiting = new AbortController();
  const aborted = acquireAppInspectSlot("ws-a", waiting.signal);
  const third = acquireAppInspectSlot("ws-a");
  waiting.abort();
  await assert.rejects(aborted, isAbort);
  first();
  (await third)();
  assert.equal(appInspectQueuedWorkspaces(), 0);
  const gone = new AbortController();
  gone.abort();
  await assert.rejects(
    acquireAppInspectSlot("ws-a", gone.signal),
    isAbort,
    "an aborted signal never queues",
  );
  assert.equal(appInspectQueuedWorkspaces(), 0);
});

test("a wait past 30 s answers busy", async () => {
  const first = await acquireAppInspectSlot("ws-a");
  let fire: (() => void) | undefined;
  let waitedMs = 0;
  const late = acquireAppInspectSlot("ws-a", undefined, {
    schedule: (callback, ms) => {
      fire = callback;
      waitedMs = ms;
      return { cancel: () => undefined };
    },
  });
  fire!();
  await assert.rejects(
    late,
    (error: Error) =>
      error instanceof AppInspectBusy &&
      error.message === "Another inspect is still running. Try again in a moment.",
  );
  assert.equal(waitedMs, 30_000);
  first();
  await tick();
  assert.equal(appInspectQueuedWorkspaces(), 0);
});

/** A hidden window that loads and answers as told; it records what it was asked. */
function fakeWindow(
  options: { load?: () => Promise<void>; answer?: (script: string) => unknown } = {},
) {
  const scripts: string[] = [];
  let destroyed = false;
  const window: AppInspectWindow = {
    webContents: {
      id: 41,
      on: () => undefined,
      setZoomFactor: () => undefined,
      setWindowOpenHandler: () => undefined,
      setWebRTCIPHandlingPolicy: () => undefined,
      executeJavaScript: async (script: string) => {
        scripts.push(script);
        return options.answer?.(script);
      },
    },
    loadURL: async () => {
      await (options.load?.() ?? Promise.resolve());
    },
    isDestroyed: () => destroyed,
    destroy: () => {
      destroyed = true;
    },
  };
  return { window, scripts, destroyed: () => destroyed };
}

const openGate = { enter: async () => () => undefined };
const request = {
  url: `${ORIGIN}/pricing`,
  origin: ORIGIN,
  width: 1280,
  height: 800,
  target: { selector: ".card" } as const,
  limit: 1,
};

test("an abort during the quiet-network wait stops its loop and closes the window with no timer left running", async () => {
  const { window, destroyed } = fakeWindow();
  const registered: number[] = [];
  // The page keeps starting requests, so it never goes quiet on its own.
  const registry = () => ({
    addExportContents: (id: number) => (registered.push(id), () => registered.pop()),
    lastExportRequest: () => Date.now(),
  });
  const turn = new AbortController();
  const timersBefore = process.getActiveResourcesInfo().filter((kind) => kind === "Timeout").length;
  const started = Date.now();
  const pending = inspectAppFrame(request, registry, turn.signal, {
    createWindow: () => window,
    zoomGate: openGate,
  });
  setTimeout(() => turn.abort(), 40);
  await assert.rejects(pending, isAbort);
  assert.ok(Date.now() - started < 400, "stopped at the abort, not at the 15 s settle cap");
  assert.equal(destroyed(), true);
  assert.deepEqual(registered, [], "unregistered");
  await tick();
  assert.equal(
    process.getActiveResourcesInfo().filter((kind) => kind === "Timeout").length,
    timersBefore,
    "no sleep or 30 s timer is left",
  );
});

test("a page that hits the 30 s cap answers not-settled", async () => {
  // The load never finishes.
  const { window, destroyed } = fakeWindow({ load: () => new Promise<void>(() => undefined) });
  const answer = await runDesignInspect(
    {
      workspaceId: "ws-1",
      workspaceRoot: "/work",
      frame: appFrame(),
      target: { selector: ".card" },
      limit: 1,
    },
    {
      servers: servers(),
      registry: () => ({
        addExportContents: () => () => undefined,
        lastExportRequest: () => undefined,
      }),
      inspectWindow: { createWindow: () => window, zoomGate: openGate, timeoutMs: 30 },
      resolveSource: async () => null,
    },
  );
  assert.deepEqual(answer, { error: "not-settled" });
  assert.equal(destroyed(), true);
});

function appFrame(overrides: Partial<DesignFrame> = {}): DesignFrame {
  return {
    id: "app-1",
    kind: "app",
    title: "Pricing",
    x: 0,
    y: 0,
    w: 640,
    h: 436,
    appRoot: "web",
    route: "/pricing",
    viewport: { width: 1280, height: 800 },
    pageId: "page-1",
    createdBy: "aiden",
    ...overrides,
  } as DesignFrame;
}

function servers(phase: "running" | "stopped" = "running") {
  const snapshot: DesignAppsSnapshot = {
    workspaceId: "ws-1",
    target: "single",
    apps: [
      {
        workspaceId: "ws-1",
        appRoot: "web",
        source: "started",
        frameworkLabel: "Vite",
        phase,
        since: 1,
        revision: 1,
        ...(phase === "running" ? { origin: ORIGIN, port: 5173 } : {}),
      },
    ],
    candidates: [],
    chosen: [],
  };
  const cleared: string[] = [];
  return {
    cleared,
    apps: {
      snapshot: async () => snapshot,
      appForOrigin: (origin: string) =>
        origin === ORIGIN ? { workspaceId: "ws-1", appRoot: "web" } : undefined,
    },
    clearSettled: async (origin: string) => void cleared.push(origin),
  };
}

const probeAnswer = JSON.stringify({
  matched: 1,
  elements: [
    {
      selector: "main > section",
      tag: "section",
      text: "Pro plan",
      rect: { x: 40, y: 120, w: 320, h: 200 },
      crumbs: ["body"],
      values: {},
      source: { component: "PriceCard", owners: [], path: "src/PriceCard.tsx", line: 12 },
    },
  ],
});

test("a fresh load of the frame's route, after its origin's workers are cleared, with each source resolved by main", async () => {
  const { window, scripts, destroyed } = fakeWindow({
    answer: (script) => (script.startsWith("(async (window, target") ? probeAnswer : undefined),
  });
  const loaded: string[] = [];
  const loading = window.loadURL;
  window.loadURL = async (url) => {
    loaded.push(url);
    await loading(url);
  };
  const live = servers();
  const resolved: unknown[] = [];
  const answer = await runDesignInspect(
    {
      workspaceId: "ws-1",
      workspaceRoot: "/work",
      frame: appFrame({ colorScheme: "dark" }),
      target: { selector: "main > section" },
      limit: 1,
    },
    {
      servers: live,
      registry: () => ({
        addExportContents: () => () => undefined,
        lastExportRequest: () => undefined,
      }),
      inspectWindow: { createWindow: () => window, zoomGate: openGate, quietMs: 1 },
      resolveSource: async (root, sourceRequest) => {
        resolved.push([root, sourceRequest]);
        return { path: "web/src/PriceCard.tsx", line: 12 };
      },
    },
  );
  assert.ok("elements" in answer);
  assert.deepEqual(answer.elements[0]!.resolved, { path: "web/src/PriceCard.tsx", line: 12 });
  assert.deepEqual(resolved, [["/work", { appRoot: "web", path: "src/PriceCard.tsx", line: 12 }]]);
  assert.deepEqual(loaded, [`${ORIGIN}/pricing`], "the frame's own route");
  assert.deepEqual(live.cleared, [ORIGIN]);
  assert.ok(
    scripts.some((script) => script.includes('setAttribute("data-theme", "dark")')),
    "the frame's dark look",
  );
  assert.equal(destroyed(), true);
  assert.equal(appInspectQueuedWorkspaces(), 0);
});

test("an app that isn't running refuses before any window opens", async () => {
  let opened = 0;
  const answer = await runDesignInspect(
    {
      workspaceId: "ws-1",
      workspaceRoot: "/work",
      frame: appFrame(),
      target: { selector: ".card" },
      limit: 1,
    },
    {
      servers: servers("stopped"),
      registry: () => ({
        addExportContents: () => () => undefined,
        lastExportRequest: () => undefined,
      }),
      inspectWindow: {
        createWindow: () => ((opened += 1), fakeWindow().window),
        zoomGate: openGate,
      },
      resolveSource: async () => null,
    },
  );
  assert.deepEqual(answer, { error: "app-not-running" });
  assert.equal(opened, 0);
});

test("a turn stopped while the inspect waits behind a 2× export rejects as an abort, not as a page that didn't load", async () => {
  const gate = createDesignZoomGate();
  const leaveExport = await gate.enter(2);
  const turn = new AbortController();
  let opened = 0;
  const pending = runDesignInspect(
    {
      workspaceId: "ws-1",
      workspaceRoot: "/work",
      frame: appFrame(),
      target: { selector: ".card" },
      limit: 1,
      signal: turn.signal,
    },
    {
      servers: servers(),
      registry: () => ({
        addExportContents: () => () => undefined,
        lastExportRequest: () => undefined,
      }),
      inspectWindow: { createWindow: () => ((opened += 1), fakeWindow().window), zoomGate: gate },
      resolveSource: async () => null,
    },
  );
  await tick();
  turn.abort();
  await assert.rejects(pending, isAbort);
  assert.equal(opened, 0);
  leaveExport();
  assert.equal(appInspectQueuedWorkspaces(), 0);
});

test("a call that waited for its turn while the app stopped answers app-not-running and opens no window", async () => {
  const live = servers();
  let phase: "running" | "stopped" = "running";
  const snapshot = await live.apps.snapshot();
  const changing = {
    ...live,
    apps: {
      ...live.apps,
      snapshot: async () => ({
        ...snapshot,
        apps: snapshot.apps.map((app) =>
          phase === "running"
            ? app
            : {
                workspaceId: app.workspaceId,
                appRoot: app.appRoot,
                source: app.source,
                frameworkLabel: app.frameworkLabel,
                phase,
                since: 2,
                revision: 2,
              },
        ),
      }),
      appForOrigin: (origin: string) =>
        phase === "running" ? live.apps.appForOrigin(origin) : undefined,
    },
  };
  const holding = await acquireAppInspectSlot("ws-1");
  let opened = 0;
  const pending = runDesignInspect(
    {
      workspaceId: "ws-1",
      workspaceRoot: "/work",
      frame: appFrame(),
      target: { selector: ".card" },
      limit: 1,
    },
    {
      servers: changing as never,
      registry: () => ({
        addExportContents: () => () => undefined,
        lastExportRequest: () => undefined,
      }),
      inspectWindow: {
        createWindow: () => ((opened += 1), fakeWindow().window),
        zoomGate: openGate,
        quietMs: 1,
      },
      resolveSource: async () => null,
    },
  );
  await tick();
  phase = "stopped";
  holding();
  assert.deepEqual(await pending, { error: "app-not-running" });
  assert.equal(opened, 0, "the freed port is never loaded");
  assert.deepEqual(live.cleared, []);
  assert.equal(appInspectQueuedWorkspaces(), 0);
});

test("5a (S265): the frame's DESIGN.md and the page's variables make the answer's token set; no page tokens, no set", async () => {
  const tokens = {
    rootFontSize: 16,
    vars: [{ name: "--radius-md", value: "8px" }],
    truncated: false,
  };
  for (const [withTokens, expectSet] of [
    [true, true],
    [false, false],
  ] as const) {
    const answerText = JSON.stringify({
      ...JSON.parse(probeAnswer),
      ...(withTokens ? { tokens } : {}),
    });
    const { window } = fakeWindow({
      answer: (script) => (script.startsWith("(async (window, target") ? answerText : undefined),
    });
    const asked: Array<[string, string]> = [];
    const answer = await runDesignInspect(
      {
        workspaceId: "ws-1",
        workspaceRoot: "/work",
        frame: appFrame(),
        target: { selector: "main > section" },
        limit: 1,
      },
      {
        servers: servers(),
        registry: () => ({
          addExportContents: () => () => undefined,
          lastExportRequest: () => undefined,
        }),
        inspectWindow: { createWindow: () => window, zoomGate: openGate, quietMs: 1 },
        resolveSource: async () => null,
        designMdTokens: async (root, appRoot) => {
          asked.push([root, appRoot]);
          return [{ path: "spacing.md", kind: "dimension", value: "16px" }];
        },
      },
    );
    assert.ok("elements" in answer);
    assert.equal(answer.tokenSet !== undefined, expectSet);
    if (answer.tokenSet) {
      assert.equal(answer.tokenSet.scales.spacing.source, "design-md");
      assert.equal(answer.tokenSet.scales.radius.source, "css-vars");
    }
    assert.deepEqual(
      asked,
      withTokens ? [["/work", "web"]] : [],
      "DESIGN.md is read only when the page's tokens came back",
    );
  }
});

// ---- The draft's live tokens (design mode v2 Phase 5b, S240) ----

/** A fake schedule and clock: timers are recorded and fired by hand. */
function fakeTime() {
  const timers: Array<{ ms: number; fire: () => void; cancelled: boolean }> = [];
  let now = 0;
  return {
    timers,
    now: () => now,
    advance: (ms: number) => {
      now += ms;
    },
    schedule: (callback: () => void, ms: number) => {
      const timer = { ms, fire: callback, cancelled: false };
      timers.push(timer);
      return { cancel: () => void (timer.cancelled = true) };
    },
  };
}

/** Servers whose app `web` runs on ORIGIN, with the routes given. */
function draftServers(
  routes: AppRouteList["routes"] | null,
  phase: "running" | "stopped" = "running",
) {
  const live = servers(phase);
  return {
    ...live,
    apps: {
      ...live.apps,
      routes: async () =>
        routes
          ? { appRoot: "web", source: "discovered" as const, truncated: false, routes }
          : { error: "unavailable" as const },
    },
  };
}

const entry = (route: string) => ({ route, source: "discovered" as const });

/** A hidden window that runs the tokens-only script in a happy-dom page with this CSS. */
function tokensWindow(css: string) {
  const page = new Window({ url: `${ORIGIN}/` });
  page.document.write(
    `<!doctype html><html><head><style>${css}</style></head><body><main>App</main></body></html>`,
  );
  const loaded: string[] = [];
  const fake = fakeWindow({
    answer: (script) =>
      script.includes("tokensCore") ? new Function("window", `return ${script}`)(page) : undefined,
  });
  const loading = fake.window.loadURL;
  fake.window.loadURL = async (url) => {
    loaded.push(url);
    await loading(url);
  };
  return { ...fake, loaded };
}

const registry = () => ({
  addExportContents: () => () => undefined,
  lastExportRequest: () => undefined,
});

test("readAppTokensForDraft loads / when it's a route, else the first concrete route, never /blog/[slug], and / when there is none; it parses the reply with 5a's rules", async () => {
  const cases: Array<[AppRouteList["routes"] | null, string]> = [
    [[entry("/pricing"), entry("/")], "/"],
    [[entry("/blog/[slug]"), entry("/pricing"), entry("/about")], "/pricing"],
    [[entry("/blog/[slug]")], "/"],
    [[], "/"],
    [null, "/"],
  ];
  for (const [routes, expected] of cases) {
    const { window, loaded, destroyed } = tokensWindow(
      ":root { --color-primary: #1a1c1e; --radius-md: 0.5rem; --x: y; }",
    );
    const tokens = await readAppTokensForDraft(
      {
        servers: draftServers(routes),
        registry,
        inspectWindow: { createWindow: () => window, zoomGate: openGate, quietMs: 1 },
      },
      { workspaceId: "ws-1", appRoot: "web" },
    );
    assert.deepEqual(loaded, [`${ORIGIN}${expected}`], JSON.stringify(routes));
    assert.equal(destroyed(), true);
    assert.ok(tokens, JSON.stringify(routes));
    assert.equal(tokens.rootFontSize, 16);
    const names = Object.fromEntries(tokens.vars.map((v) => [v.name, v.value]));
    assert.equal(names["--color-primary"], "#1a1c1e");
    assert.equal(names["--radius-md"], "0.5rem");
  }
  assert.equal(appInspectQueuedWorkspaces(), 0);
});

test("waiting 8 s for a running design_inspect leaves 2 s for the load, and the whole probe gives null at 10 s", async () => {
  const time = fakeTime();
  // The load never finishes, so only the deadline can end the probe.
  const { window, destroyed } = fakeWindow({ load: () => new Promise<void>(() => undefined) });
  const holding = await acquireAppInspectSlot("ws-1");
  let opened = 0;
  const pending = readAppTokensForDraft(
    {
      servers: draftServers([entry("/")]),
      registry,
      inspectWindow: {
        createWindow: () => ((opened += 1), window),
        zoomGate: openGate,
        quietMs: 1,
      },
      schedule: time.schedule,
      now: time.now,
    },
    { workspaceId: "ws-1", appRoot: "web" },
  );
  await tick();
  assert.equal(APP_DRAFT_TOKENS_DEADLINE_MS, 10_000);
  // The deadline and the slot wait both start at 10 s.
  assert.deepEqual(
    time.timers.map((timer) => timer.ms),
    [10_000, 10_000],
  );
  time.advance(8_000);
  holding();
  for (let index = 0; index < 20 && opened === 0; index++) await tick();
  assert.equal(opened, 1);
  await tick();
  // The load gets what is left: 2 s.
  assert.deepEqual(
    time.timers.map((timer) => timer.ms),
    [10_000, 10_000, 2_000],
  );
  time.advance(2_000);
  time.timers[0]!.fire();
  assert.equal(await pending, null);
  assert.equal(destroyed(), true);
  assert.equal(appInspectQueuedWorkspaces(), 0);

  // A slot still held when the deadline passes gives null too, without loading.
  const held = await acquireAppInspectSlot("ws-1");
  const busy = fakeTime();
  const waiting = readAppTokensForDraft(
    {
      servers: draftServers([entry("/")]),
      registry,
      inspectWindow: { createWindow: () => ((opened += 1), window), zoomGate: openGate },
      schedule: busy.schedule,
      now: busy.now,
    },
    { workspaceId: "ws-1", appRoot: "web" },
  );
  await tick();
  busy.timers[1]!.fire();
  assert.equal(await waiting, null);
  assert.equal(opened, 1, "no second window");
  held();
  await tick();
  assert.equal(appInspectQueuedWorkspaces(), 0);
});

test("design_inspect alone still waits up to 30 s for its slot", async () => {
  const first = await acquireAppInspectSlot("ws-a");
  const waits: number[] = [];
  const record = (_callback: () => void, ms: number) => (
    waits.push(ms), { cancel: () => undefined }
  );
  const plain = acquireAppInspectSlot("ws-a", undefined, { schedule: record });
  const short = acquireAppInspectSlot("ws-a", undefined, { schedule: record, waitMs: 4_000 });
  assert.deepEqual(waits, [30_000, 4_000]);
  first();
  (await plain)();
  (await short)();
  assert.equal(appInspectQueuedWorkspaces(), 0);
});

test("an app that stopped while the probe waited for the slot isn't loaded, and clearSettled is called for its origin", async () => {
  // Still running after the wait: its origin's workers are cleared before the load.
  const running = draftServers([entry("/")]);
  const { window } = tokensWindow(":root { --spacing: 0.25rem; }");
  const tokens = await readAppTokensForDraft(
    {
      servers: running,
      registry,
      inspectWindow: { createWindow: () => window, zoomGate: openGate, quietMs: 1 },
    },
    { workspaceId: "ws-1", appRoot: "web" },
  );
  assert.ok(tokens);
  assert.deepEqual(running.cleared, [ORIGIN]);

  // Stopped while it waited: no load and no clearing.
  let phase: "running" | "stopped" = "running";
  const live = draftServers([entry("/")]);
  const snapshot = await live.apps.snapshot();
  const changing = {
    ...live,
    apps: {
      ...live.apps,
      snapshot: async () => ({
        ...snapshot,
        apps: snapshot.apps.map((app) =>
          phase === "running"
            ? app
            : {
                workspaceId: app.workspaceId,
                appRoot: app.appRoot,
                source: app.source,
                frameworkLabel: app.frameworkLabel,
                phase,
                since: 2,
                revision: 2,
              },
        ),
      }),
      appForOrigin: (origin: string) =>
        phase === "running" ? live.apps.appForOrigin(origin) : undefined,
    },
  };
  const holding = await acquireAppInspectSlot("ws-1");
  let opened = 0;
  const pending = readAppTokensForDraft(
    {
      servers: changing as never,
      registry,
      inspectWindow: {
        createWindow: () => ((opened += 1), fakeWindow().window),
        zoomGate: openGate,
        quietMs: 1,
      },
    },
    { workspaceId: "ws-1", appRoot: "web" },
  );
  await tick();
  phase = "stopped";
  holding();
  assert.equal(await pending, null);
  assert.equal(opened, 0);
  assert.deepEqual(live.cleared, []);

  // Not running at all: null at once, without queueing.
  assert.equal(
    await readAppTokensForDraft(
      {
        servers: draftServers([entry("/")], "stopped"),
        registry,
        inspectWindow: {
          createWindow: () => ((opened += 1), fakeWindow().window),
          zoomGate: openGate,
        },
      },
      { workspaceId: "ws-1", appRoot: "web" },
    ),
    null,
  );
  assert.equal(opened, 0);
  assert.equal(appInspectQueuedWorkspaces(), 0);
});

test("a snapshot or clearSettled that stalls once the probe holds the slot ends at the deadline, or at the turn's stop, and frees the slot", async () => {
  const never = new Promise<never>(() => undefined);
  for (const stall of ["snapshot", "clearSettled"] as const) {
    for (const end of ["deadline", "turn"] as const) {
      const live = draftServers([entry("/")]);
      let snapshots = 0;
      const stalling = {
        ...live,
        // The first read is before the slot; the second, after it, never answers.
        apps: {
          ...live.apps,
          snapshot: async () =>
            stall === "snapshot" && ++snapshots > 1 ? never : live.apps.snapshot(),
        },
        clearSettled: async (origin: string) =>
          stall === "clearSettled" ? never : live.clearSettled(origin),
      };
      const time = fakeTime();
      const turn = new AbortController();
      let opened = 0;
      const pending = readAppTokensForDraft(
        {
          servers: stalling,
          registry,
          inspectWindow: {
            createWindow: () => ((opened += 1), fakeWindow().window),
            zoomGate: openGate,
          },
          schedule: time.schedule,
          now: time.now,
        },
        { workspaceId: "ws-1", appRoot: "web", signal: turn.signal },
      );
      for (let index = 0; index < 10; index++) await tick();
      if (end === "deadline") {
        time.advance(APP_DRAFT_TOKENS_DEADLINE_MS);
        time.timers[0]!.fire();
        assert.equal(await pending, null, `${stall} ${end}`);
      } else {
        turn.abort();
        await assert.rejects(pending, isAbort, `${stall} ${end}`);
      }
      assert.equal(opened, 0);
      // The slot is free: the next design_inspect gets it at once.
      const next = await Promise.race([acquireAppInspectSlot("ws-1"), tick().then(() => null)]);
      assert.ok(next, `${stall} ${end}: the slot is still held`);
      next();
      await tick();
      assert.equal(appInspectQueuedWorkspaces(), 0);
    }
  }
});

test("a malformed reply gives null", async () => {
  for (const reply of [
    "not json",
    JSON.stringify({ vars: "no" }),
    JSON.stringify([1]),
    JSON.stringify({ error: "unreadable" }),
    "x".repeat(70_000),
    7,
    undefined,
  ]) {
    const { window } = fakeWindow({
      answer: (script) => (script.includes("tokensCore") ? reply : undefined),
    });
    const tokens = await readAppTokensForDraft(
      {
        servers: draftServers([entry("/")]),
        registry,
        inspectWindow: { createWindow: () => window, zoomGate: openGate, quietMs: 1 },
      },
      { workspaceId: "ws-1", appRoot: "web" },
    );
    assert.equal(tokens, null, String(reply).slice(0, 40));
  }
  // A failed load gives null too.
  const { window } = fakeWindow({
    load: async () => Promise.reject(new Error("ERR_CONNECTION_REFUSED")),
  });
  assert.equal(
    await readAppTokensForDraft(
      {
        servers: draftServers([entry("/")]),
        registry,
        inspectWindow: { createWindow: () => window, zoomGate: openGate, quietMs: 1 },
      },
      { workspaceId: "ws-1", appRoot: "web" },
    ),
    null,
  );
  // A stopped turn is an abort, not a quiet fallback.
  const turn = new AbortController();
  turn.abort();
  await assert.rejects(
    readAppTokensForDraft(
      {
        servers: draftServers([entry("/")]),
        registry,
        inspectWindow: { createWindow: () => fakeWindow().window, zoomGate: openGate },
      },
      { workspaceId: "ws-1", appRoot: "web", signal: turn.signal },
    ),
    isAbort,
  );
  assert.equal(appInspectQueuedWorkspaces(), 0);
});

test("6a (S408): runDesignInspect loads a component frame from runningBoardOrigin + cardPath and refuses when only app runs", async () => {
  const BOARD_ORIGIN = "http://127.0.0.1:5174";
  const componentFrame: DesignFrame = {
    id: "card-1",
    kind: "component",
    title: "Primary",
    x: 0,
    y: 0,
    w: 160,
    h: 126,
    appRoot: "web",
    componentFile: "src/Button.canvas.tsx",
    exportName: "Primary",
    viewport: { width: 320, height: 180 },
    scale: 0.5,
    pageId: "page-1",
    createdBy: "aiden",
  };
  const noBoard = await runDesignInspect(
    {
      workspaceId: "ws-1",
      workspaceRoot: "/work",
      frame: componentFrame,
      target: { selector: "button" },
      limit: 1,
    },
    {
      servers: servers("running"),
      registry: () => ({
        addExportContents: () => () => undefined,
        lastExportRequest: () => undefined,
      }),
      inspectWindow: { createWindow: () => fakeWindow().window, zoomGate: openGate, quietMs: 1 },
      resolveSource: async () => null,
    },
  );
  assert.deepEqual(noBoard, { error: "app-not-running" });

  const { window } = fakeWindow({
    answer: (script) => (script.startsWith("(async (window, target") ? probeAnswer : undefined),
  });
  const loaded: string[] = [];
  const origLoad = window.loadURL.bind(window);
  window.loadURL = async (url: string) => {
    loaded.push(url);
    return origLoad(url);
  };
  const liveWithBoard = {
    ...servers("stopped"),
    boards: {
      snapshot: async () => ({
        workspaceId: "ws-1",
        boards: [
          {
            workspaceId: "ws-1",
            appRoot: "web",
            frameworkLabel: "Vite",
            phase: "running" as const,
            since: 1,
            revision: 1,
            runtime: "app-vite" as const,
            origin: BOARD_ORIGIN,
            port: 5174,
          },
        ],
      }),
      boardForOrigin: (origin: string) =>
        origin === BOARD_ORIGIN
          ? { workspaceId: "ws-1", appRoot: "web", server: "board" as const }
          : undefined,
    },
  };
  const answer = await runDesignInspect(
    {
      workspaceId: "ws-1",
      workspaceRoot: "/work",
      frame: componentFrame,
      target: { selector: "button" },
      limit: 1,
    },
    {
      servers: liveWithBoard,
      registry: () => ({
        addExportContents: () => () => undefined,
        lastExportRequest: () => undefined,
      }),
      inspectWindow: { createWindow: () => window, zoomGate: openGate, quietMs: 1 },
      resolveSource: async () => ({ path: "web/src/Button.tsx", line: 7 }),
    },
  );
  assert.ok("elements" in answer);
  assert.deepEqual(loaded, [
    `${BOARD_ORIGIN}/__aiden/card?file=src%2FButton.canvas.tsx&export=Primary`,
  ]);
  assert.deepEqual(answer.elements[0]!.resolved, { path: "web/src/Button.tsx", line: 7 });
});

// ---- F4: design_inspect picture: true runtime -------------------------------

function fakeSnapshotImage(
  width: number,
  height: number,
  options: {
    empty?: boolean;
    bytesFor?: (w: number, h: number) => number;
    resizes?: Array<{ width: number; height: number; quality?: string }>;
  } = {},
): SnapshotNativeImage {
  return {
    isEmpty: () => options.empty === true || width <= 0 || height <= 0,
    getSize: () => ({ width, height }),
    resize: (next) => {
      options.resizes?.push(next);
      return fakeSnapshotImage(next.width, next.height, options);
    },
    toPNG: () =>
      Buffer.alloc(
        options.bytesFor
          ? options.bytesFor(width, height)
          : Math.max(16, Math.round((width * height) / 100)),
        0x42,
      ),
  };
}

test("F4: picture: true with target captures a 1× bounded PNG in the same hidden window and calls setContentSize", async () => {
  const { window, scripts, destroyed } = fakeWindow({
    answer: (script) => (script.startsWith("(async (window, target") ? probeAnswer : undefined),
  });
  const resizedTo: Array<{ width: number; height: number }> = [];
  const imageResizes: Array<{ width: number; height: number; quality?: string }> = [];
  const capturedRects: unknown[] = [];
  window.setContentSize = (width, height) => void resizedTo.push({ width, height });
  window.webContents.capturePage = async (rect, opts) => {
    capturedRects.push({ rect, opts });
    // Simulate 2× Retina capture for a 1280×800 viewport.
    return fakeSnapshotImage(2560, 1600, { resizes: imageResizes });
  };
  let windowsCreated = 0;
  const answer = await runDesignInspect(
    {
      workspaceId: "ws-1",
      workspaceRoot: "/work",
      frame: appFrame(),
      target: { selector: "main > section" },
      limit: 1,
      picture: true,
    },
    {
      servers: servers(),
      registry,
      inspectWindow: {
        createWindow: () => ((windowsCreated += 1), window),
        zoomGate: openGate,
        quietMs: 1,
      },
      resolveSource: async () => ({ path: "web/src/PriceCard.tsx", line: 12 }),
    },
  );
  assert.equal(windowsCreated, 1, "one hidden window serves both probe and screenshot");
  assert.ok("elements" in answer);
  assert.equal(answer.elements.length, 1);
  assert.deepEqual(resizedTo, [{ width: 1280, height: 800 }]);
  assert.deepEqual(capturedRects, [
    { rect: { x: 0, y: 0, width: 1280, height: 800 }, opts: { stayHidden: true } },
  ]);
  assert.deepEqual(imageResizes, [{ width: 1024, height: 640, quality: "best" }]);
  assert.ok(answer.picture);
  assert.equal(answer.picture.mimeType, "image/png");
  assert.equal(answer.picture.width, 1024);
  assert.equal(answer.picture.height, 640);
  assert.deepEqual(answer.picture.covered, { width: 1280, height: 800 });
  assert.ok(Buffer.from(answer.picture.data, "base64").byteLength > 0);
  assert.ok(scripts.some((script) => script.startsWith("(async (window, target")));
  assert.equal(destroyed(), true);
});

test("F4: picture-only call skips DOM probe script and works on app frames", async () => {
  const { window, scripts, destroyed } = fakeWindow();
  window.webContents.capturePage = async () => fakeSnapshotImage(390, 844);
  const answer = await runDesignInspect(
    {
      workspaceId: "ws-1",
      workspaceRoot: "/work",
      frame: appFrame({ viewport: { width: 390, height: 844 } }),
      limit: 1,
      picture: true,
    },
    {
      servers: servers(),
      registry,
      inspectWindow: { createWindow: () => window, zoomGate: openGate, quietMs: 1 },
    },
  );
  assert.ok("elements" in answer);
  assert.equal(answer.matched, 0);
  assert.deepEqual(answer.elements, []);
  assert.equal(answer.picture?.width, 390);
  assert.equal(answer.picture?.height, 844);
  assert.equal(
    scripts.some((script) => script.startsWith("(async (window, target")),
    false,
    "no DOM probe script runs for picture-only inspect",
  );
  assert.equal(destroyed(), true);
});

test("F4: empty capturePage retries up to 3 times; persistent failure degrades gracefully with target and fails picture-only", async () => {
  // Succeeds on 2nd attempt.
  let attempts = 0;
  const first = fakeWindow();
  first.window.webContents.capturePage = async () => {
    attempts += 1;
    return attempts < 2 ? fakeSnapshotImage(0, 0, { empty: true }) : fakeSnapshotImage(640, 400);
  };
  const ok = await runDesignInspect(
    {
      workspaceId: "ws-1",
      workspaceRoot: "/work",
      frame: appFrame({ viewport: { width: 640, height: 400 } }),
      limit: 1,
      picture: true,
    },
    {
      servers: servers(),
      registry,
      inspectWindow: {
        createWindow: () => first.window,
        zoomGate: openGate,
        quietMs: 1,
        pictureRetryDelayMs: 1,
      },
    },
  );
  assert.equal(attempts, 2);
  assert.ok("elements" in ok && ok.picture?.width === 640);

  // Persistent empty: picture-only returns picture-failed.
  const emptyOnly = fakeWindow();
  let emptyCalls = 0;
  emptyOnly.window.webContents.capturePage = async () => {
    emptyCalls += 1;
    return fakeSnapshotImage(0, 0, { empty: true });
  };
  const failedOnly = await runDesignInspect(
    { workspaceId: "ws-1", workspaceRoot: "/work", frame: appFrame(), limit: 1, picture: true },
    {
      servers: servers(),
      registry,
      inspectWindow: {
        createWindow: () => emptyOnly.window,
        zoomGate: openGate,
        quietMs: 1,
        pictureRetryDelayMs: 1,
      },
    },
  );
  assert.equal(emptyCalls, 3);
  assert.deepEqual(failedOnly, { error: "picture-failed" });

  // Oversized PNG with target keeps element values and reports pictureError: "too-large".
  const hugeWithTarget = fakeWindow({
    answer: (script) => (script.startsWith("(async (window, target") ? probeAnswer : undefined),
  });
  hugeWithTarget.window.webContents.capturePage = async () =>
    fakeSnapshotImage(640, 400, { bytesFor: () => 20_000 });
  const degraded = await runDesignInspect(
    {
      workspaceId: "ws-1",
      workspaceRoot: "/work",
      frame: appFrame({ viewport: { width: 640, height: 400 } }),
      target: { selector: "main > section" },
      limit: 1,
      picture: true,
    },
    {
      servers: servers(),
      registry,
      inspectWindow: {
        createWindow: () => hugeWithTarget.window,
        zoomGate: openGate,
        quietMs: 1,
        pictureMaxBytes: 100,
      },
      resolveSource: async () => null,
    },
  );
  assert.ok("elements" in degraded);
  assert.equal(degraded.elements.length, 1);
  assert.equal(degraded.picture, undefined);
  assert.equal(degraded.pictureError, "too-large");

  // Throwing capturePage with target preserves element values and reports pictureError: "failed".
  const throwing = fakeWindow({
    answer: (script) => (script.startsWith("(async (window, target") ? probeAnswer : undefined),
  });
  throwing.window.webContents.capturePage = async () => {
    throw new Error("GPU process crashed");
  };
  const survived = await runDesignInspect(
    {
      workspaceId: "ws-1",
      workspaceRoot: "/work",
      frame: appFrame(),
      target: { selector: "main > section" },
      limit: 1,
      picture: true,
    },
    {
      servers: servers(),
      registry,
      inspectWindow: { createWindow: () => throwing.window, zoomGate: openGate, quietMs: 1 },
      resolveSource: async () => null,
    },
  );
  assert.ok("elements" in survived);
  assert.equal(survived.elements.length, 1);
  assert.equal(survived.pictureError, "failed");
});

test("F4: abort during capturePage rejects with AbortError and destroys window; missing target and picture returns unreadable", async () => {
  const noArgs = await runDesignInspect(
    { workspaceId: "ws-1", workspaceRoot: "/work", frame: appFrame(), limit: 1 },
    {
      servers: servers(),
      registry,
      inspectWindow: { createWindow: () => fakeWindow().window, zoomGate: openGate, quietMs: 1 },
    },
  );
  assert.deepEqual(noArgs, { error: "unreadable" });

  const turn = new AbortController();
  const { window, destroyed } = fakeWindow();
  window.webContents.capturePage = async () => {
    turn.abort();
    return new Promise<SnapshotNativeImage>(() => undefined);
  };
  await assert.rejects(
    runDesignInspect(
      {
        workspaceId: "ws-1",
        workspaceRoot: "/work",
        frame: appFrame(),
        limit: 1,
        picture: true,
        signal: turn.signal,
      },
      {
        servers: servers(),
        registry,
        inspectWindow: { createWindow: () => window, zoomGate: openGate, quietMs: 1 },
      },
    ),
    isAbort,
  );
  assert.equal(destroyed(), true);
  assert.equal(appInspectQueuedWorkspaces(), 0);
});

test("F4: execution order runs dark -> setContentSize -> settle -> probe -> capturePage, and setContentSize runs on text-only loads too", async () => {
  const order: string[] = [];
  const { window } = fakeWindow({
    load: async () => void order.push("load"),
    answer: (script) => {
      if (script.includes('setAttribute("data-theme", "dark")')) order.push("dark");
      else if (script.includes("requestAnimationFrame")) order.push("settle");
      else if (script.startsWith("(async (window, target")) {
        order.push("probe");
        return probeAnswer;
      }
      return undefined;
    },
  });
  window.setContentSize = () => void order.push("setContentSize");
  window.webContents.capturePage = async () => {
    order.push("capturePage");
    return fakeSnapshotImage(1280, 800);
  };
  await runDesignInspect(
    {
      workspaceId: "ws-1",
      workspaceRoot: "/work",
      frame: appFrame({ colorScheme: "dark" }),
      target: { selector: "main > section" },
      limit: 1,
      picture: true,
    },
    {
      servers: servers(),
      registry,
      inspectWindow: { createWindow: () => window, zoomGate: openGate, quietMs: 1 },
      resolveSource: async () => null,
    },
  );
  assert.deepEqual(order, ["load", "dark", "setContentSize", "settle", "probe", "capturePage"]);

  // Text-only inspect also calls setContentSize for Linux/X11 parity.
  const textOrder: string[] = [];
  const textWin = fakeWindow({
    answer: (script) => (script.startsWith("(async (window, target") ? probeAnswer : undefined),
  });
  textWin.window.setContentSize = (w, h) => void textOrder.push(`resize:${w}x${h}`);
  await runDesignInspect(
    {
      workspaceId: "ws-1",
      workspaceRoot: "/work",
      frame: appFrame(),
      target: { selector: "main > section" },
      limit: 1,
    },
    {
      servers: servers(),
      registry,
      inspectWindow: { createWindow: () => textWin.window, zoomGate: openGate, quietMs: 1 },
      resolveSource: async () => null,
    },
  );
  assert.deepEqual(textOrder, ["resize:1280x800"]);
});

test("F4: component card picture checks mount readiness and invalid-selector skips capturePage", async () => {
  const BOARD_ORIGIN = "http://127.0.0.1:5174";
  const componentFrame: DesignFrame = {
    id: "card-1",
    kind: "component",
    title: "Primary",
    x: 0,
    y: 0,
    w: 160,
    h: 126,
    appRoot: "web",
    componentFile: "src/Button.canvas.tsx",
    exportName: "Primary",
    viewport: { width: 320, height: 180 },
    scale: 0.5,
    pageId: "page-1",
    createdBy: "aiden",
  };
  const liveWithBoard = {
    ...servers("stopped"),
    boards: {
      snapshot: async () => ({
        workspaceId: "ws-1",
        boards: [
          {
            workspaceId: "ws-1",
            appRoot: "web",
            frameworkLabel: "Vite",
            phase: "running" as const,
            since: 1,
            revision: 1,
            runtime: "app-vite" as const,
            origin: BOARD_ORIGIN,
            port: 5174,
          },
        ],
      }),
      boardForOrigin: (origin: string) =>
        origin === BOARD_ORIGIN
          ? { workspaceId: "ws-1", appRoot: "web", server: "board" as const }
          : undefined,
    },
  };

  // Mounted component card returns 1× screenshot.
  const mountedWin = fakeWindow({
    answer: (script) => (script.includes("#aiden-card-root") ? true : undefined),
  });
  mountedWin.window.webContents.capturePage = async () => fakeSnapshotImage(640, 360);
  const mounted = await runDesignInspect(
    { workspaceId: "ws-1", workspaceRoot: "/work", frame: componentFrame, limit: 1, picture: true },
    {
      servers: liveWithBoard,
      registry,
      inspectWindow: { createWindow: () => mountedWin.window, zoomGate: openGate, quietMs: 1 },
    },
  );
  assert.ok("elements" in mounted && mounted.picture);
  assert.equal(mounted.picture.width, 320);
  assert.equal(mounted.picture.height, 180);

  // Unmounted card skips capturePage and reports pictureError: "not-mounted".
  let captured = 0;
  const unmountedWin = fakeWindow({
    answer: (script) => {
      if (script.startsWith("(async (window, target")) return probeAnswer;
      if (script.includes("#aiden-card-root")) return false;
      return undefined;
    },
  });
  unmountedWin.window.webContents.capturePage = async () => {
    captured += 1;
    return fakeSnapshotImage(320, 180);
  };
  const unmountedWithTarget = await runDesignInspect(
    {
      workspaceId: "ws-1",
      workspaceRoot: "/work",
      frame: componentFrame,
      target: { selector: "button" },
      limit: 1,
      picture: true,
    },
    {
      servers: liveWithBoard,
      registry,
      inspectWindow: { createWindow: () => unmountedWin.window, zoomGate: openGate, quietMs: 1 },
      resolveSource: async () => null,
    },
  );
  assert.equal(captured, 0);
  assert.ok("elements" in unmountedWithTarget);
  assert.equal(unmountedWithTarget.pictureError, "not-mounted");

  // Invalid selector skips capturePage completely.
  const invalidWin = fakeWindow({
    answer: (script) =>
      script.startsWith("(async (window, target")
        ? JSON.stringify({ error: "invalid-selector" })
        : undefined,
  });
  let invalidCaptures = 0;
  invalidWin.window.webContents.capturePage = async () => {
    invalidCaptures += 1;
    return fakeSnapshotImage(1280, 800);
  };
  const invalidRes = await runDesignInspect(
    {
      workspaceId: "ws-1",
      workspaceRoot: "/work",
      frame: appFrame(),
      target: { selector: "[[" },
      limit: 1,
      picture: true,
    },
    {
      servers: servers(),
      registry,
      inspectWindow: { createWindow: () => invalidWin.window, zoomGate: openGate, quietMs: 1 },
    },
  );
  assert.deepEqual(invalidRes, { error: "invalid-selector" });
  assert.equal(invalidCaptures, 0);
});

test("F4: HiDPI two-axis clipped capture uses window.getContentSize() for exact coverage and marks unmappable without it", async () => {
  const tallFrame = appFrame({ viewport: { width: 1280, height: 1600 } });

  // With window.getContentSize() returning [800, 600] and a 2× capture of 1600×1200:
  const withSize = fakeWindow();
  withSize.window.getContentSize = () => [800, 600];
  withSize.window.webContents.capturePage = async () => fakeSnapshotImage(1600, 1200);
  const exact = await runDesignInspect(
    { workspaceId: "ws-1", workspaceRoot: "/work", frame: tallFrame, limit: 1, picture: true },
    {
      servers: servers(),
      registry,
      inspectWindow: { createWindow: () => withSize.window, zoomGate: openGate, quietMs: 1 },
    },
  );
  assert.ok("elements" in exact && exact.picture);
  assert.deepEqual(exact.picture.covered, { width: 800, height: 600 });
  assert.equal(exact.picture.width, 800);
  assert.equal(exact.picture.height, 600);
  assert.equal(exact.picture.unmappable, undefined);

  // Without getContentSize(), the same 1600×1200 capture for 1280×1600 is marked unmappable (never claims 1280×960).
  const withoutSize = fakeWindow();
  withoutSize.window.webContents.capturePage = async () => fakeSnapshotImage(1600, 1200);
  const ambiguous = await runDesignInspect(
    { workspaceId: "ws-1", workspaceRoot: "/work", frame: tallFrame, limit: 1, picture: true },
    {
      servers: servers(),
      registry,
      inspectWindow: { createWindow: () => withoutSize.window, zoomGate: openGate, quietMs: 1 },
    },
  );
  assert.ok("elements" in ambiguous && ambiguous.picture);
  assert.equal(ambiguous.picture.covered, undefined);
  assert.equal(ambiguous.picture.unmappable, true);
  assert.equal(ambiguous.picture.width, 1024);
  assert.equal(ambiguous.picture.height, 768);
});
