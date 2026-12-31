// The designApp:* channels, registered and invoked the way main wires them,
// with the real document-owner check, the real consent broker and a fake
// DesignAppServers.
import assert from "node:assert/strict";
import { EventEmitter } from "node:events";
import test from "node:test";
import type {
  DesignAppRunningScan,
  DesignAppScaffoldResult,
  DesignAppsSnapshot,
  DesignAppStatus,
} from "../../renderer/shared/design-app.js";
import { DesignAppConsent } from "../services/design-canvas/app-server/app-consent.js";
import type {
  DesignAppChooseInput,
  DesignAppConnectInput,
  DesignAppScaffoldInput,
  DesignAppStartInput,
} from "../services/design-canvas/app-server/app-server-main.js";
import { rendererDocumentOwner } from "../services/renderer-document-owner.js";
import {
  createDesignModeCardEnter,
  registerDesignAppHandlers,
  type DesignAppHandlerDeps,
} from "./design-app.js";

type Event = Electron.IpcMainInvokeEvent;
type Handler = (event: Event, ...args: unknown[]) => unknown;

function mainFrame(processId: number, routingId: number, frameToken: string) {
  return {
    processId,
    routingId,
    frameToken,
    detached: false,
    parent: null as unknown,
    isDestroyed: () => false,
    send: () => undefined,
  };
}

/** A window's web contents and the events its main frame (or a subframe in it) sends. */
function windowContents(id: number) {
  const contents = Object.assign(new EventEmitter(), {
    id,
    mainFrame: mainFrame(7, id, `frame-${id}`),
    isDestroyed: () => false,
  });
  const fromMain = {
    sender: contents,
    senderFrame: contents.mainFrame,
    processId: 7,
    frameId: id,
  } as unknown as Event;
  const sub = { ...mainFrame(7, 100 + id, `sub-${id}`), parent: contents.mainFrame };
  const fromSubframe = {
    sender: contents,
    senderFrame: sub,
    processId: 7,
    frameId: 100 + id,
  } as unknown as Event;
  return { contents, fromMain, fromSubframe };
}

function status(overrides: Partial<DesignAppStatus> = {}): DesignAppStatus {
  return {
    workspaceId: "site",
    appRoot: ".",
    source: "started",
    frameworkLabel: "Vite",
    phase: "running",
    since: 1,
    revision: 1,
    ...overrides,
  };
}

const CHATS: Record<
  string,
  { id: string; workspaceId?: string; botId?: string; owner?: unknown; designMode?: boolean }
> = {
  "site-chat": { id: "site-chat", workspaceId: "site", designMode: true },
  "chat-chat": { id: "chat-chat", workspaceId: "site" },
  "bot-chat": { id: "bot-chat", workspaceId: "site", botId: "bot-1" },
  "routine-chat": { id: "routine-chat", workspaceId: "site", owner: { kind: "design-project" } },
  "folderless-chat": { id: "folderless-chat", workspaceId: "remote-only" },
};

function harness(
  options: {
    enabled?: boolean;
    scaffold?: (input: DesignAppScaffoldInput) => Promise<DesignAppScaffoldResult>;
  } = {},
) {
  const handlers = new Map<string, Handler>();
  const calls: Array<{ method: string; input: unknown }> = [];
  const consent = new DesignAppConsent();
  const snapshot: DesignAppsSnapshot = {
    workspaceId: "site",
    target: "single",
    apps: [status()],
    candidates: [],
    chosen: [],
  };
  const deps: DesignAppHandlerDeps<Event> = {
    enabled: () => options.enabled ?? true,
    handle: (channel, handler) => handlers.set(channel, handler),
    owner: (event) => rendererDocumentOwner(event, () => new Error("Active renderer required.")),
    getChat: async (chatId) => CHATS[chatId] ?? null,
    workspace: async (workspaceId) =>
      workspaceId === "site"
        ? { id: "site", folderPath: "/Users/person/site", permission: "ask" }
        : workspaceId === "remote-only"
          ? { id: "remote-only", permission: "ask" }
          : undefined,
    servers: {
      snapshot: async (workspaceId) => {
        calls.push({ method: "snapshot", input: workspaceId });
        return snapshot;
      },
      start: async (input: DesignAppStartInput) => {
        calls.push({ method: "start", input });
        return status();
      },
      stop: async (workspaceId: string, appRoot: string) => {
        calls.push({ method: "stop", input: { workspaceId, appRoot } });
        return status({ phase: "stopped" });
      },
      restart: async (input: DesignAppStartInput & { appRoot: string }) => {
        calls.push({ method: "restart", input });
        return status();
      },
      choose: async (input: DesignAppChooseInput) => {
        calls.push({ method: "choose", input });
        return status();
      },
      logs: async (
        workspaceId: string,
        appRoot: string,
        logOptions: { after?: number; run?: string; maxBytes: number },
      ) => {
        calls.push({ method: "logs", input: { workspaceId, appRoot, ...logOptions } });
        return { text: "ready", from: 0, next: 5, end: 5, truncated: false };
      },
      running: async (input) => {
        calls.push({ method: "running", input });
        return SCAN;
      },
      connect: async (input: DesignAppConnectInput) => {
        calls.push({ method: "connect", input });
        return status({ source: "attached" });
      },
      retry: async (input: DesignAppStartInput & { appRoot: string }) => {
        calls.push({ method: "retry", input });
        return status();
      },
      scaffold: async (input: DesignAppScaffoldInput) => {
        calls.push({ method: "scaffold", input });
        return options.scaffold
          ? options.scaffold(input)
          : {
              status: "existing",
              root: "design-app",
              app: status({ appRoot: "design-app", mock: true }),
            };
      },
    },
    pageOnScreen: async (chatId, pageId) => chatId === "site-chat" && pageId === "page-1",
    consent,
    saveWatchOff: (workspaceId) => {
      calls.push({ method: "saveWatchOff", input: workspaceId });
      return workspaceId === "site" ? [{ appRoot: "apps/web", since: 4 }] : [];
    },
  };
  registerDesignAppHandlers(deps);
  const invoke = async (channel: string, event: Event, ...args: unknown[]) => {
    const handler = handlers.get(channel);
    assert.ok(handler, `${channel} is registered`);
    return handler(event, ...args);
  };
  return { handlers, invoke, calls, consent };
}

const PERSON_CHANNELS: Array<[string, unknown[]]> = [
  ["designApp:status:get", ["site-chat"]],
  ["designApp:saveWatchOff:get", ["site-chat"]],
  ["designApp:start", ["site-chat"]],
  ["designApp:stop", ["site-chat", "."]],
  ["designApp:restart", ["site-chat", ".", {}]],
  ["designApp:choose", ["site-chat", "."]],
  ["designApp:logs", ["site-chat", ".", {}]],
  ["designApp:running", ["site-chat"]],
  ["designApp:connect", ["site-chat", { port: 5173, pid: 300 }]],
  ["designApp:retry", ["site-chat", "."]],
  ["designApp:scaffold", ["site-chat", { pageId: "page-1" }]],
  ["designApp:boardStatus:get", ["site-chat"]],
  ["designApp:boardStart", ["site-chat", "."]],
  ["designApp:boardStop", ["site-chat", "."]],
  ["designApp:boardRestart", ["site-chat", "."]],
  ["designApp:boardRetry", ["site-chat", "."]],
  ["designApp:boardLogs", ["site-chat", ".", {}]],
  ["designApp:components", ["site-chat"]],
];

const SCAN: DesignAppRunningScan = {
  workspaceId: "site",
  ok: true,
  incomplete: false,
  servers: [
    {
      port: 5173,
      pid: 300,
      origin: "http://127.0.0.1:5173",
      appRoot: ".",
      folder: ".",
      processName: "vite",
      connectable: true,
    },
  ],
};

test("every designApp channel is registered, and every handler refuses while the flag is off", async () => {
  const on = harness();
  assert.deepEqual(
    [...on.handlers.keys()].sort(),
    [...PERSON_CHANNELS.map(([channel]) => channel), "designApp:consentAnswer"].sort(),
  );
  const off = harness({ enabled: false });
  const window = windowContents(1);
  for (const [channel, args] of PERSON_CHANNELS) {
    await assert.rejects(
      Promise.resolve(off.invoke(channel, window.fromMain, ...args)),
      /not available/u,
      channel,
    );
  }
  assert.equal(await off.invoke("designApp:consentAnswer", window.fromMain, "r1", "allow"), false);
  assert.deepEqual(off.calls, []);
});

test("every designApp handler refuses a subframe sender", async () => {
  const { invoke, calls } = harness();
  const window = windowContents(1);
  for (const [channel, args] of PERSON_CHANNELS) {
    await assert.rejects(
      Promise.resolve(invoke(channel, window.fromSubframe, ...args)),
      /Active renderer required/u,
      channel,
    );
  }
  assert.equal(await invoke("designApp:consentAnswer", window.fromSubframe, "r1", "allow"), false);
  assert.equal(calls.length, 0);
});

test("status:get, start, stop, restart, choose and logs refuse a Bot chat, a missing chat and a chat whose workspace has no folder", async () => {
  const { invoke, calls } = harness();
  const window = windowContents(1);
  for (const chatId of ["bot-chat", "routine-chat", "missing-chat", "folderless-chat"]) {
    for (const [channel, args] of PERSON_CHANNELS) {
      await assert.rejects(
        Promise.resolve(invoke(channel, window.fromMain, chatId, ...args.slice(1))),
        Error,
        `${channel} ${chatId}`,
      );
    }
  }
  assert.equal(calls.length, 0);
});

test("start passes by person, the sender's document owner and the workspace permission", async () => {
  const { invoke, calls } = harness();
  const window = windowContents(3);
  await invoke("designApp:start", window.fromMain, "site-chat");
  await invoke("designApp:start", window.fromMain, "site-chat", "apps/web");
  await invoke("designApp:restart", window.fromMain, "site-chat", ".", { install: true });
  await invoke("designApp:choose", window.fromMain, "site-chat", "apps/web", "storybook");
  const [first, second, restart, choose] = calls as Array<{
    method: string;
    input: DesignAppStartInput & { script?: string };
  }>;
  assert.equal(first!.method, "start");
  assert.equal(first!.input.by, "person");
  assert.equal(first!.input.chatId, "site-chat");
  assert.equal(first!.input.workspaceId, "site");
  assert.equal(first!.input.permission, "ask");
  assert.equal(first!.input.appRoot, undefined);
  assert.equal(first!.input.owner?.id, 3);
  assert.equal(
    first!.input.owner?.documentId,
    rendererDocumentOwner(window.fromMain, () => new Error("x")).documentId,
  );
  assert.equal(second!.input.appRoot, "apps/web");
  assert.deepEqual(
    [restart!.method, restart!.input.appRoot, restart!.input.install, restart!.input.by],
    ["restart", ".", true, "person"],
  );
  assert.deepEqual(
    [choose!.method, choose!.input.appRoot, choose!.input.script, choose!.input.by],
    ["choose", "apps/web", "storybook", "person"],
  );

  await invoke("designApp:stop", window.fromMain, "site-chat", ".");
  assert.deepEqual(calls[calls.length - 1], {
    method: "stop",
    input: { workspaceId: "site", appRoot: "." },
  });
  const logs = await invoke("designApp:logs", window.fromMain, "site-chat", ".", { after: 12 });
  assert.deepEqual(logs, { text: "ready", from: 0, next: 5, end: 5, truncated: false });
  assert.deepEqual(calls[calls.length - 1], {
    method: "logs",
    input: { workspaceId: "site", appRoot: ".", after: 12, maxBytes: 64 * 1024 },
  });
  await invoke("designApp:logs", window.fromMain, "site-chat", ".", {
    after: 12,
    run: "job_00000002",
  });
  assert.equal(
    (calls[calls.length - 1]!.input as { run?: string }).run,
    "job_00000002",
    "the run reaches the service",
  );
  await invoke("designApp:status:get", window.fromMain, "site-chat");
  assert.deepEqual(calls[calls.length - 1], { method: "snapshot", input: "site" });
});

test("consentAnswer from another window is refused", async () => {
  const { invoke, consent } = harness();
  const asking = windowContents(1);
  const other = windowContents(2);
  const owner = rendererDocumentOwner(asking.fromMain, () => new Error("x"));
  const sent: Array<{ requestId: string }> = [];
  const pending = consent.request({
    key: "site\u0000.",
    by: "person",
    owner: {
      ...owner,
      send: (channel, payload) =>
        channel === "designApp:consent" && sent.push(payload as { requestId: string }),
    },
    request: {
      kind: "launch",
      chatId: "site-chat",
      workspaceId: "site",
      appRoot: ".",
      frameworkLabel: "Vite",
      reason: "first",
      runCommand: "npm run dev",
      scripts: [],
      launchFiles: [],
      savesChoice: false,
    },
  });
  const requestId = sent[0]!.requestId;
  assert.equal(await invoke("designApp:consentAnswer", other.fromMain, requestId, "allow"), false);
  assert.equal(await invoke("designApp:consentAnswer", asking.fromMain, requestId, "maybe"), false);
  assert.equal(await invoke("designApp:consentAnswer", asking.fromMain, requestId, "allow"), true);
  assert.equal(await pending, "allow");
});

test("malformed arguments are refused", async () => {
  const { invoke, calls } = harness();
  const window = windowContents(1);
  const bad: Array<[string, unknown[]]> = [
    ["designApp:status:get", []],
    ["designApp:status:get", [""]],
    ["designApp:start", ["site-chat", 5]],
    ["designApp:start", ["site-chat", "../x"]],
    ["designApp:start", ["site-chat", "/etc"]],
    ["designApp:stop", ["site-chat"]],
    ["designApp:stop", ["site-chat", "apps/../x"]],
    ["designApp:restart", ["site-chat", ".", { install: "yes" }]],
    ["designApp:restart", ["site-chat", ".", "install"]],
    ["designApp:choose", ["site-chat", ".", 3]],
    ["designApp:choose", ["site-chat", ".", ""]],
    ["designApp:logs", ["site-chat", ".", { after: -1 }]],
    ["designApp:logs", ["site-chat", ".", { after: 1.5 }]],
    ["designApp:logs", ["site-chat", ".", null]],
    ["designApp:logs", ["site-chat", ".", { run: 7 }]],
    ["designApp:logs", ["site-chat", ".", { run: "" }]],
  ];
  for (const [channel, args] of bad) {
    await assert.rejects(
      Promise.resolve(invoke(channel, window.fromMain, ...args)),
      Error,
      `${channel} ${JSON.stringify(args)}`,
    );
  }
  assert.equal(calls.length, 0);
});

test("Enter on Aiden's design-mode card starts the workspace's app for the answering window, only with the flag on", async () => {
  const window = windowContents(5);
  const owner = rendererDocumentOwner(window.fromMain, () => new Error("x"));
  const entered: unknown[] = [];
  const broadcasts: string[] = [];
  const enter = (enabled: boolean) =>
    createDesignModeCardEnter({
      setDesignMode: async (chatId) => ({ id: chatId, workspaceId: "site" }),
      broadcastEntered: (chatId) => broadcasts.push(chatId),
      designApp: { enabled: () => enabled, entered: (input) => entered.push(input) },
    });
  await enter(true)(owner)("site-chat");
  assert.deepEqual(entered, [{ chatId: "site-chat", workspaceId: "site", owner }]);
  await enter(false)(owner)("site-chat");
  assert.equal(entered.length, 1, "with the flag off nothing starts");
  assert.deepEqual(broadcasts, ["site-chat", "site-chat"], "design mode turns on either way");
});

test("running, connect and retry refuse a subframe, a Bot chat, a missing chat and a chat whose workspace has no folder", async () => {
  const { invoke, calls } = harness();
  const window = windowContents(1);
  const channels = PERSON_CHANNELS.filter(([channel]) =>
    ["designApp:running", "designApp:connect", "designApp:retry"].includes(channel),
  );
  for (const [channel, args] of channels) {
    await assert.rejects(
      Promise.resolve(invoke(channel, window.fromSubframe, ...args)),
      /Active renderer required/u,
      channel,
    );
    for (const chatId of ["bot-chat", "routine-chat", "missing-chat", "folderless-chat"]) {
      await assert.rejects(
        Promise.resolve(invoke(channel, window.fromMain, chatId, ...args.slice(1))),
        Error,
        `${channel} ${chatId}`,
      );
    }
  }
  assert.equal(calls.length, 0);
});

test("connect takes only a whole port from 1 to 65535 and a positive whole pid", async () => {
  const { invoke, calls } = harness();
  const window = windowContents(1);
  const bad: unknown[] = [
    undefined,
    null,
    "5173",
    [5173, 300],
    { port: "5173", pid: 300 },
    { port: 5173.5, pid: 300 },
    { port: 0, pid: 300 },
    { port: 70_000, pid: 300 },
    { port: -1, pid: 300 },
    { port: 5173 },
    { port: 5173, pid: 0 },
    { port: 5173, pid: -4 },
    { port: 5173, pid: 1.5 },
    { port: 5173, pid: "300" },
    { port: 5173, pid: Number.MAX_SAFE_INTEGER + 2 },
  ];
  for (const pick of bad) {
    await assert.rejects(
      Promise.resolve(invoke("designApp:connect", window.fromMain, "site-chat", pick)),
      Error,
      JSON.stringify(pick),
    );
  }
  assert.equal(calls.length, 0);
  await invoke("designApp:connect", window.fromMain, "site-chat", { port: 65_535, pid: 1 });
  assert.equal(calls.length, 1);
});

test("retry checks the app root like restart", async () => {
  const { invoke, calls } = harness();
  const window = windowContents(1);
  for (const root of [undefined, 5, "", "../x", "/etc", "apps/../x", "apps\\web"]) {
    await assert.rejects(
      Promise.resolve(invoke("designApp:retry", window.fromMain, "site-chat", root)),
      Error,
      String(root),
    );
  }
  assert.equal(calls.length, 0);
});

test("connect and retry pass by person, the sender's document owner and the workspace permission; running returns the scan", async () => {
  const { invoke, calls } = harness();
  const window = windowContents(4);
  const documentId = rendererDocumentOwner(window.fromMain, () => new Error("x")).documentId;
  const connected = (await invoke("designApp:connect", window.fromMain, "site-chat", {
    port: 5173,
    pid: 300,
  })) as DesignAppStatus;
  assert.equal(connected.source, "attached");
  await invoke("designApp:retry", window.fromMain, "site-chat", "apps/web");
  assert.deepEqual(await invoke("designApp:running", window.fromMain, "site-chat"), SCAN);
  const [connect, retry, running] = calls as Array<{
    method: string;
    input: Record<string, unknown> & { owner?: { id: number; documentId: string } };
  }>;
  assert.deepEqual(
    { ...connect!.input, owner: undefined },
    {
      workspaceId: "site",
      chatId: "site-chat",
      by: "person",
      owner: undefined,
      permission: "ask",
      port: 5173,
      pid: 300,
    },
  );
  assert.deepEqual([connect!.input.owner?.id, connect!.input.owner?.documentId], [4, documentId]);
  assert.deepEqual(
    [
      retry!.method,
      retry!.input.appRoot,
      retry!.input.by,
      retry!.input.permission,
      retry!.input.owner?.id,
    ],
    ["retry", "apps/web", "person", "ask", 4],
  );
  assert.deepEqual(
    [
      running!.method,
      running!.input.workspaceId,
      running!.input.permission,
      running!.input.owner?.documentId,
    ],
    ["running", "site", "ask", documentId],
  );
});

test("Enter on Aiden's design-mode card starts no app for a chat the designApp:* channels refuse", async () => {
  const window = windowContents(6);
  const owner = rendererDocumentOwner(window.fromMain, () => new Error("x"));
  const { invoke } = harness();
  const entered: string[] = [];
  const enter = createDesignModeCardEnter({
    // A setDesignMode that lets design mode on for any chat it finds.
    setDesignMode: async (chatId) => CHATS[chatId] ?? null,
    broadcastEntered: () => undefined,
    designApp: { enabled: () => true, entered: (input) => entered.push(input.chatId) },
  })(owner);
  for (const chatId of ["site-chat", "bot-chat", "routine-chat"]) {
    const refused = await Promise.resolve(invoke("designApp:start", window.fromMain, chatId)).then(
      () => false,
      () => true,
    );
    await enter(chatId);
    assert.equal(
      entered.includes(chatId),
      !refused,
      `${chatId}: Enter starts an app exactly when the channel would`,
    );
  }
  assert.deepEqual(entered, ["site-chat"]);
});

// ---- 3d: designApp:scaffold (S102, S112) ----

test("3d: designApp:scaffold passes by person, the sender's owner, the permission and the page on screen", async () => {
  const { invoke, calls } = harness();
  const window = windowContents(1);
  const answer = (await invoke("designApp:scaffold", window.fromMain, "site-chat", {
    pageId: "page-1",
  })) as DesignAppScaffoldResult;
  assert.equal(answer.status, "existing");
  const input = calls.find((call) => call.method === "scaffold")!.input as DesignAppScaffoldInput;
  assert.deepEqual(
    {
      workspaceId: input.workspaceId,
      chatId: input.chatId,
      by: input.by,
      permission: input.permission,
      page: input.page,
    },
    {
      workspaceId: "site",
      chatId: "site-chat",
      by: "person",
      permission: "ask",
      page: { pageId: "page-1" },
    },
  );
  assert.equal(input.owner?.id, 1);
  assert.equal(
    input.owner?.documentId,
    rendererDocumentOwner(window.fromMain, () => new Error("x")).documentId,
  );
});

test("3d: a page id that isn't on screen, or a chat not in design mode, is refused before the service", async () => {
  const { invoke, calls } = harness();
  const window = windowContents(1);
  await assert.rejects(
    Promise.resolve(
      invoke("designApp:scaffold", window.fromMain, "site-chat", { pageId: "page-9" }),
    ),
    /page/u,
  );
  await assert.rejects(
    Promise.resolve(
      invoke("designApp:scaffold", window.fromMain, "chat-chat", { pageId: "page-1" }),
    ),
    /design mode/u,
  );
  for (const bad of [
    undefined,
    {},
    { pageId: 3 },
    { pageId: "" },
    { pageId: "x".repeat(201) },
    "page-1",
  ]) {
    await assert.rejects(
      Promise.resolve(invoke("designApp:scaffold", window.fromMain, "site-chat", bad)),
      Error,
      JSON.stringify(bad),
    );
  }
  assert.equal(calls.length, 0);
});

test("3d: the service's own answers resolve, a refused offer and a declined card included", async () => {
  const answers: DesignAppScaffoldResult[] = [
    { status: "problem", problem: { problem: "scaffold-refused", why: "workspace-runner" } },
    { status: "problem", problem: { problem: "consent-declined" } },
    { status: "problem", problem: { problem: "node-missing", manager: "npm" } as never },
  ];
  for (const expected of answers) {
    const { invoke } = harness({ scaffold: async () => expected });
    assert.deepEqual(
      await invoke("designApp:scaffold", windowContents(1).fromMain, "site-chat", {
        pageId: "page-1",
      }),
      expected,
    );
  }
});

test("saveWatchOff:get answers the chat's workspace apps whose save watch is off this run (S314)", async () => {
  const { invoke, calls } = harness();
  const window = windowContents(1);
  assert.deepEqual(await invoke("designApp:saveWatchOff:get", window.fromMain, "site-chat"), [
    { appRoot: "apps/web", since: 4 },
  ]);
  assert.deepEqual(calls, [{ method: "saveWatchOff", input: "site" }]);
});

test("6a (S413): board and component channels require live enabled and forward person args cleanly", async () => {
  const calls: Array<{ method: string; input: unknown }> = [];
  const handlers = new Map<string, Handler>();
  const boardStatus = {
    workspaceId: "site",
    appRoot: ".",
    frameworkLabel: "Vite",
    phase: "running" as const,
    since: 1,
    revision: 1,
    runtime: "app-vite" as const,
  };
  let enabled = false;
  registerDesignAppHandlers({
    enabled: () => enabled,
    handle: (ch, h) => handlers.set(ch, h),
    owner: (event) =>
      rendererDocumentOwner(event as never, () => new Error("Active renderer required.")),
    getChat: async (chatId) => CHATS[chatId] ?? null,
    workspace: async (workspaceId) =>
      workspaceId === "site"
        ? { id: "site", folderPath: "/Users/person/site", permission: "ask" }
        : undefined,
    servers: {} as never,
    boards: {
      snapshot: async (workspaceId) => {
        calls.push({ method: "boardSnapshot", input: workspaceId });
        return { workspaceId, boards: [boardStatus] };
      },
      start: async (input) => {
        calls.push({ method: "boardStart", input });
        return boardStatus;
      },
      stop: async (workspaceId, appRoot) => {
        calls.push({ method: "boardStop", input: { workspaceId, appRoot } });
        return { ...boardStatus, phase: "stopped" };
      },
      restart: async (input) => {
        calls.push({ method: "boardRestart", input });
        return boardStatus;
      },
      retry: async (input) => {
        calls.push({ method: "boardRetry", input });
        return boardStatus;
      },
      logs: async (workspaceId, appRoot, opts) => {
        calls.push({ method: "boardLogs", input: { workspaceId, appRoot, ...opts } });
        return { text: "board ready", from: 0, next: 11, end: 11, truncated: false };
      },
    },
    discoverComponents: async (workspaceRoot, appRoot) => {
      calls.push({ method: "discoverComponents", input: { workspaceRoot, appRoot } });
      return { status: "ok", appRoot: appRoot ?? ".", files: [], truncated: false };
    },
    pageOnScreen: async () => true,
    consent: new DesignAppConsent(),
    saveWatchOff: () => [],
  });

  const window = windowContents(2);
  // Flag off refuses every new channel
  for (const [ch, args] of [
    ["designApp:boardStatus:get", ["site-chat"]],
    ["designApp:boardStart", ["site-chat", "."]],
    ["designApp:boardStop", ["site-chat", "."]],
    ["designApp:boardRestart", ["site-chat", "."]],
    ["designApp:boardRetry", ["site-chat", "."]],
    ["designApp:boardLogs", ["site-chat", "."]],
    ["designApp:components", ["site-chat"]],
  ] as const) {
    await assert.rejects(
      Promise.resolve(handlers.get(ch)!(window.fromMain, ...args)),
      /not available/u,
      `${ch} refused when live off`,
    );
  }
  assert.equal(calls.length, 0);

  // Flag on forwards all 7 channels
  enabled = true;
  await handlers.get("designApp:boardStatus:get")!(window.fromMain, "site-chat");
  await handlers.get("designApp:boardStart")!(window.fromMain, "site-chat", ".");
  await handlers.get("designApp:boardStop")!(window.fromMain, "site-chat", ".");
  await handlers.get("designApp:boardRestart")!(window.fromMain, "site-chat", ".");
  await handlers.get("designApp:boardRetry")!(window.fromMain, "site-chat", ".");
  await handlers.get("designApp:boardLogs")!(window.fromMain, "site-chat", ".", { after: 0 });
  await handlers.get("designApp:components")!(window.fromMain, "site-chat", "apps/web");
  assert.deepEqual(
    calls.map((c) => c.method),
    [
      "boardSnapshot",
      "boardStart",
      "boardStop",
      "boardRestart",
      "boardRetry",
      "boardLogs",
      "discoverComponents",
    ],
  );
});
