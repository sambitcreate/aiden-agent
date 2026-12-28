import assert from "node:assert/strict";
import { EventEmitter } from "node:events";
import test from "node:test";
import {
  assertTrustedIpcSender,
  createTrustedIpcRegistrar,
  rejectExtraArgs,
  singleArg,
  tripleArgs,
  tupleArgs,
  type TrustedIpcRegistrar,
  type TrustedIpcSenderGuards,
} from "./trusted-ipc-core.js";
import { bindTrustedIpcGroup, defineIpcGroup } from "./handlers/define-ipc-group.js";
import {
  createIpcCaptureScope,
  createLazyIpcGroup,
  type IpcInvokeHandler,
} from "./handlers/lazy-ipc-core.js";
import { rendererDocumentOwner } from "./services/renderer-document-owner.js";

interface FakeEvent {
  readonly kind:
    | "main"
    | "main-subframe"
    | "main-detached"
    | "overlay"
    | "overlay-untrusted"
    | "other";
  readonly heads?: readonly string[];
}

function makeHarness(approvalBotId: (waitId: string) => string | null = () => null) {
  const handlers = new Map<string, (event: FakeEvent, ...args: unknown[]) => unknown>();
  const guards: TrustedIpcSenderGuards<FakeEvent> = {
    assertMainWindow: (event) => {
      if (event.kind !== "main") {
        throw new Error(`Rejected non-main sender: ${event.kind}`);
      }
    },
    bubbleOverlay: {
      isOverlayEvent: (event) => event.kind === "overlay" || event.kind === "overlay-untrusted",
      isTrustedOverlayEvent: (event) => event.kind === "overlay",
      bubbledBotIds: (event) => new Set(event.heads ?? []),
      approvalBotId,
    },
  };
  const registrar = createTrustedIpcRegistrar<FakeEvent>((channel, listener) => {
    handlers.set(channel, listener);
  }, guards);

  const invoke = async (channel: string, event: FakeEvent, ...args: unknown[]) => {
    const fn = handlers.get(channel);
    assert.ok(fn, `Missing handler for ${channel}`);
    return await fn(event, ...args);
  };

  return { registrar, invoke, handlers };
}

test("default main-window policy rejects untrusted, detached, subframe, and overlay senders before decode and handle", async () => {
  const { registrar, invoke } = makeHarness();
  let decodeCalls = 0;
  let handleCalls = 0;

  registrar.handle("bots:delete", {
    decode: singleArg((raw) => {
      decodeCalls += 1;
      if (typeof raw !== "string") throw new Error("Expected string botId");
      return raw;
    }),
    handle: (_event, botId) => {
      handleCalls += 1;
      return { deleted: botId };
    },
  });

  for (const kind of ["main-subframe", "main-detached", "other"] as const) {
    await assert.rejects(() => invoke("bots:delete", { kind }, 12345), /Rejected non-main sender/u);
  }
  await assert.rejects(
    () => invoke("bots:delete", { kind: "overlay", heads: ["bot-1"] }, 12345),
    /A bubble can't do that/u,
  );
  assert.equal(decodeCalls, 0, "decoder must not run for rejected senders");
  assert.equal(handleCalls, 0, "handler must not run for rejected senders");

  // Valid main window still rejects malformed payload in decoder before handler runs.
  await assert.rejects(
    () => invoke("bots:delete", { kind: "main" }, 12345),
    /Expected string botId/u,
  );
  assert.equal(decodeCalls, 1);
  assert.equal(handleCalls, 0);

  // Valid main window + valid payload reaches handler with decoded arg.
  assert.deepEqual(await invoke("bots:delete", { kind: "main" }, "bot-1"), { deleted: "bot-1" });
  assert.equal(decodeCalls, 2);
  assert.equal(handleCalls, 1);
});

test("main-or-bubble-overlay enforces active main window for non-overlays and head scoping for overlays", async () => {
  const { registrar, invoke } = makeHarness((waitId) => (waitId === "wait-1" ? "bot-1" : null));
  let decodeCalls = 0;
  let handleCalls = 0;

  registrar.handle("bots:get", {
    policy: "main-or-bubble-overlay",
    decode: singleArg((raw) => {
      decodeCalls += 1;
      if (typeof raw !== "string") throw new Error("bad id");
      return raw;
    }),
    handle: (_event, botId) => {
      handleCalls += 1;
      return { id: botId };
    },
  });

  registrar.handle("bots:list", {
    policy: "main-or-bubble-overlay",
    handle: () => [{ id: "bot-1" }, { id: "bot-2" }, { id: "bot-3" }],
  });

  registrar.handle("bots:live:unsubscribe", {
    policy: "main-or-bubble-overlay",
    decode: singleArg((raw) => String(raw)),
    handle: (_event, botId) => ({ unsubscribed: botId }),
  });

  registrar.handle("bots:approve", {
    policy: "main-or-bubble-overlay",
    decode: singleArg((raw): { waitId: string } => {
      if (
        !raw ||
        typeof raw !== "object" ||
        typeof (raw as { waitId?: unknown }).waitId !== "string"
      ) {
        throw new Error("bad approval input");
      }
      return { waitId: (raw as { waitId: string }).waitId };
    }),
    handle: (_event, input: { waitId: string }) => ({ approved: input.waitId }),
  });

  // Non-overlay untrusted senders still fail active main-window validation before decode.
  await assert.rejects(
    () => invoke("bots:get", { kind: "main-subframe" }, 999),
    /Rejected non-main sender/u,
  );
  await assert.rejects(
    () => invoke("bots:get", { kind: "other" }, 999),
    /Rejected non-main sender/u,
  );

  // Untrusted overlay document is rejected before decode.
  await assert.rejects(
    () => invoke("bots:get", { kind: "overlay-untrusted", heads: ["bot-1"] }, "bot-1"),
    /Invalid Bot bubble sender/u,
  );

  // Overlay targeting a non-bubbled Bot is rejected before decode.
  await assert.rejects(
    () => invoke("bots:get", { kind: "overlay", heads: ["bot-1"] }, "bot-2"),
    /bubble/iu,
  );
  assert.equal(decodeCalls, 0);
  assert.equal(handleCalls, 0);

  // Overlay targeting its own bubbled Bot succeeds.
  assert.deepEqual(await invoke("bots:get", { kind: "overlay", heads: ["bot-1"] }, "bot-1"), {
    id: "bot-1",
  });
  assert.equal(decodeCalls, 1);
  assert.equal(handleCalls, 1);

  // Main window reaches any Bot.
  assert.deepEqual(await invoke("bots:get", { kind: "main" }, "bot-2"), { id: "bot-2" });

  // bots:list filters to bubbled heads for overlays and returns all for main window.
  assert.deepEqual(await invoke("bots:list", { kind: "overlay", heads: ["bot-2"] }), [
    { id: "bot-2" },
  ]);
  assert.deepEqual(await invoke("bots:list", { kind: "main" }), [
    { id: "bot-1" },
    { id: "bot-2" },
    { id: "bot-3" },
  ]);

  // bots:live:unsubscribe remains allowed for a trusted overlay whose head just closed,
  // while an untrusted overlay document (subframe or navigated page) is rejected.
  assert.deepEqual(await invoke("bots:live:unsubscribe", { kind: "overlay", heads: [] }, "bot-1"), {
    unsubscribed: "bot-1",
  });
  await assert.rejects(
    () => invoke("bots:live:unsubscribe", { kind: "overlay-untrusted", heads: ["bot-1"] }, "bot-1"),
    /Invalid Bot bubble sender/u,
  );

  // Approval channel scopes via approvalBotId and fails closed when approvalBotId returns null.
  await assert.rejects(
    () => invoke("bots:approve", { kind: "overlay", heads: ["bot-2"] }, { waitId: "wait-1" }),
    /bubble/iu,
  );
  await assert.rejects(
    () =>
      invoke("bots:approve", { kind: "overlay", heads: ["bot-1"] }, { waitId: "unknown-wait-id" }),
    /only on its own Bots/u,
  );
  assert.deepEqual(
    await invoke("bots:approve", { kind: "overlay", heads: ["bot-1"] }, { waitId: "wait-1" }),
    { approved: "wait-1" },
  );
});

test("overlay channels missing from BOT_BUBBLE_OVERLAY_BOT_ARGUMENT and unscoped allowlist fail closed", async () => {
  const { registrar, invoke } = makeHarness();
  let decodeCalls = 0;
  let handleCalls = 0;

  registrar.handle("bots:unmappedShared", {
    policy: "main-or-bubble-overlay",
    decode: singleArg((raw) => {
      decodeCalls += 1;
      return String(raw);
    }),
    handle: (_event, value) => {
      handleCalls += 1;
      return { value };
    },
  });

  registrar.handle("bots:unmappedOverlayOnly", {
    policy: "overlay-only",
    decode: singleArg((raw) => {
      decodeCalls += 1;
      return String(raw);
    }),
    handle: (_event, value) => {
      handleCalls += 1;
      return { value };
    },
  });

  await assert.rejects(
    () => invoke("bots:unmappedShared", { kind: "overlay", heads: ["bot-1"] }, "bot-1"),
    /can't do that/u,
  );
  await assert.rejects(
    () => invoke("bots:unmappedOverlayOnly", { kind: "overlay", heads: ["bot-1"] }, "bot-1"),
    /can't do that/u,
  );
  assert.equal(decodeCalls, 0);
  assert.equal(handleCalls, 0);

  // Main window still succeeds on main-or-bubble-overlay.
  assert.deepEqual(await invoke("bots:unmappedShared", { kind: "main" }, "bot-1"), {
    value: "bot-1",
  });
  assert.equal(decodeCalls, 1);
  assert.equal(handleCalls, 1);
});

test("overlay-only policy allows trusted bubble overlays and rejects main window and untrusted frames before decode", async () => {
  const { registrar, invoke } = makeHarness();
  let decodeCalls = 0;

  registrar.handle("bots:bubbles:setInteractive", {
    policy: "overlay-only",
    decode: singleArg((raw) => {
      decodeCalls += 1;
      if (typeof raw !== "boolean") throw new Error("bad bool");
      return raw;
    }),
    handle: (_event, interactive) => ({ interactive }),
  });

  await assert.rejects(
    () => invoke("bots:bubbles:setInteractive", { kind: "main" }, true),
    /Untrusted Bot bubble sender/u,
  );
  await assert.rejects(
    () => invoke("bots:bubbles:setInteractive", { kind: "overlay-untrusted" }, true),
    /Invalid Bot bubble sender/u,
  );
  assert.equal(decodeCalls, 0);

  assert.deepEqual(await invoke("bots:bubbles:setInteractive", { kind: "overlay" }, true), {
    interactive: true,
  });
  assert.equal(decodeCalls, 1);
});

test("decoder helpers support zero-arg, single-arg, pair, and triple tuple channels", async () => {
  const { registrar, invoke } = makeHarness();
  const group = defineIpcGroup<
    {
      "test:zero": { readonly args: readonly []; readonly result: string };
      "test:one": { readonly args: readonly [id: string]; readonly result: string };
      "test:two": { readonly args: readonly [id: string, count: number]; readonly result: string };
      "test:three": {
        readonly args: readonly [a: string, b: number, c: boolean];
        readonly result: string;
      };
    },
    "test-group"
  >("test-group", {
    "test:zero": "main-window",
    "test:one": "main-window",
    "test:two": "main-window",
    "test:three": "main-window",
  });

  bindTrustedIpcGroup(group, registrar, {
    "test:zero": {
      decode: rejectExtraArgs("No args expected"),
      handle: () => "ok",
    },
    "test:one": {
      decode: singleArg((raw) => String(raw)),
      handle: (_event, id) => `one:${id}`,
    },
    "test:two": {
      decode: tupleArgs(
        (raw) => String(raw),
        (raw) => Number(raw),
      ),
      handle: (_event, id, count) => `two:${id}:${count}`,
    },
    "test:three": {
      decode: tripleArgs(
        (raw) => String(raw),
        (raw) => Number(raw),
        (raw) => Boolean(raw),
      ),
      handle: (_event, a, b, c) => `three:${a}:${b}:${c}`,
    },
  });

  assert.equal(await invoke("test:zero", { kind: "main" }), "ok");
  await assert.rejects(() => invoke("test:zero", { kind: "main" }, "extra"), /No args expected/u);
  assert.equal(await invoke("test:one", { kind: "main" }, "abc"), "one:abc");
  assert.equal(await invoke("test:two", { kind: "main" }, "abc", 7), "two:abc:7");
  assert.equal(await invoke("test:three", { kind: "main" }, "x", 2, true), "three:x:2:true");
});

test("createLazyIpcGroup accepts typed DefinedIpcGroup descriptors and defers loading until first invoke", async () => {
  const group = defineIpcGroup<
    {
      "lazy:ping": { readonly args: readonly [value: string]; readonly result: string };
    },
    "lazy-test"
  >("lazy-test", {
    "lazy:ping": "main-window",
  });

  const scope = createIpcCaptureScope<IpcInvokeHandler<FakeEvent>>();
  const registered = new Map<string, IpcInvokeHandler<FakeEvent>>();
  let loadCount = 0;
  const guards: TrustedIpcSenderGuards<FakeEvent> = {
    assertMainWindow: (event) => {
      if (event.kind !== "main") throw new Error("main only");
    },
    bubbleOverlay: {
      isOverlayEvent: (event) => event.kind === "overlay" || event.kind === "overlay-untrusted",
      isTrustedOverlayEvent: (event) => event.kind === "overlay",
      bubbledBotIds: (event) => new Set(event.heads ?? []),
      approvalBotId: () => null,
    },
  };

  const lazy = createLazyIpcGroup<FakeEvent>(
    {
      handle: (channel, listener) =>
        scope.handle(channel, listener, (target, fn) => {
          registered.set(target, fn);
        }),
      capture: (run) => scope.capture(run),
      beforeLoad: (channel, policy, event, args) => {
        assertTrustedIpcSender(channel, policy, guards, event, args);
      },
    },
    group,
    async () => {
      loadCount += 1;
      const registrar = createTrustedIpcRegistrar<FakeEvent>(
        (channel, listener) => scope.handle(channel, listener, () => undefined),
        guards,
      );
      return () =>
        bindTrustedIpcGroup(group, registrar, {
          "lazy:ping": {
            decode: singleArg((raw) => {
              if (typeof raw !== "string") throw new Error("bad ping");
              return raw;
            }),
            handle: (_event, value) => `pong:${value}`,
          },
        });
    },
  );

  assert.equal(loadCount, 0);
  assert.equal(lazy.isLoaded(), false);
  assert.ok(registered.has("lazy:ping"));

  const handler = registered.get("lazy:ping")!;
  // Untrusted senders fail BEFORE loading the lazy module or starting services.
  await assert.rejects(() => Promise.resolve(handler({ kind: "other" }, "hi")), /main only/u);
  await assert.rejects(
    () => Promise.resolve(handler({ kind: "main-subframe" }, "hi")),
    /main only/u,
  );
  await assert.rejects(
    () => Promise.resolve(handler({ kind: "overlay", heads: ["bot-1"] }, "hi")),
    /can't do that/u,
  );
  assert.equal(loadCount, 0, "untrusted senders must not trigger lazy module import");
  assert.equal(lazy.isLoaded(), false);

  assert.equal(await handler({ kind: "main" }, "hi"), "pong:hi");
  assert.equal(loadCount, 1);
  assert.equal(lazy.isLoaded(), true);

  await assert.rejects(() => Promise.resolve(handler({ kind: "other" }, "hi")), /main only/u);
});

test("registrar with real isMainWindow and rendererDocumentOwner rejects subframes, detached, stale, and non-main windows before decode or lazy load", async () => {
  const makeFrame = (
    processId: number,
    routingId: number,
    frameToken: string,
    overrides: Partial<{ detached: boolean; parent: object | null; destroyed: boolean }> = {},
  ) => ({
    processId,
    routingId,
    frameToken,
    detached: overrides.detached ?? false,
    parent: overrides.parent ?? null,
    isDestroyed: () => overrides.destroyed ?? false,
    send: () => undefined,
  });

  const makeContents = (id: number) => {
    const emitter = new EventEmitter();
    let destroyed = false;
    return Object.assign(emitter, {
      id,
      mainFrame: makeFrame(10, 1, "main-token-1"),
      isDestroyed: () => destroyed,
      destroy() {
        destroyed = true;
        emitter.emit("destroyed");
      },
    });
  };

  const mainContents = makeContents(1);
  const otherContents = makeContents(2);

  const eventFor = (
    sender: ReturnType<typeof makeContents>,
    senderFrame: ReturnType<typeof makeFrame> | null,
    overrides: Partial<{ processId: number; frameId: number }> = {},
  ) =>
    ({
      sender,
      senderFrame,
      processId: overrides.processId ?? senderFrame?.processId ?? 0,
      frameId: overrides.frameId ?? senderFrame?.routingId ?? 0,
    }) as unknown as Electron.IpcMainInvokeEvent;

  const mainWindowGuard = (event: Electron.IpcMainInvokeEvent) => {
    const inactive = () => new Error("This action requires the active application window.");
    if (event.sender !== (mainContents as unknown as Electron.WebContents)) throw inactive();
    rendererDocumentOwner(event, inactive);
  };

  const realGuards: TrustedIpcSenderGuards<Electron.IpcMainInvokeEvent> = {
    assertMainWindow: mainWindowGuard,
  };

  const group = defineIpcGroup<
    {
      "bots:delete": { readonly args: readonly [botId: string]; readonly result: string };
      "bots:get": { readonly args: readonly [botId: string]; readonly result: string };
    },
    "real-owner-test"
  >("real-owner-test", {
    "bots:delete": "main-window",
    "bots:get": "main-or-bubble-overlay",
  });

  const scope = createIpcCaptureScope<IpcInvokeHandler<Electron.IpcMainInvokeEvent>>();
  const registered = new Map<string, IpcInvokeHandler<Electron.IpcMainInvokeEvent>>();
  let loadCount = 0;
  let decodeCalls = 0;
  let handleCalls = 0;

  const lazy = createLazyIpcGroup<Electron.IpcMainInvokeEvent>(
    {
      handle: (channel, listener) =>
        scope.handle(channel, listener, (target, fn) => {
          registered.set(target, fn);
        }),
      capture: (run) => scope.capture(run),
      beforeLoad: (channel, policy, event, args) => {
        assertTrustedIpcSender(channel, policy, realGuards, event, args);
      },
    },
    group,
    async () => {
      loadCount += 1;
      const registrar = createTrustedIpcRegistrar<Electron.IpcMainInvokeEvent>(
        (channel, listener) => scope.handle(channel, listener, () => undefined),
        realGuards,
      );
      return () =>
        bindTrustedIpcGroup(group, registrar, {
          "bots:delete": {
            decode: singleArg((raw) => {
              decodeCalls += 1;
              if (typeof raw !== "string") throw new Error("bad id");
              return raw;
            }),
            handle: (_event, botId) => {
              handleCalls += 1;
              return `deleted:${botId}`;
            },
          },
          "bots:get": {
            decode: singleArg((raw) => {
              decodeCalls += 1;
              if (typeof raw !== "string") throw new Error("bad id");
              return raw;
            }),
            handle: (_event, botId) => {
              handleCalls += 1;
              return `got:${botId}`;
            },
          },
        });
    },
  );

  const subframe = makeFrame(10, 2, "subframe-token", { parent: mainContents.mainFrame });
  const detachedMain = makeFrame(10, 1, "main-token-1", { detached: true });
  const destroyedMain = makeFrame(10, 1, "main-token-1", { destroyed: true });
  const staleMain = makeFrame(10, 1, "old-token");

  const rejectedEvents: Array<[string, Electron.IpcMainInvokeEvent]> = [
    ["subframe of main window", eventFor(mainContents, subframe)],
    ["detached main frame", eventFor(mainContents, detachedMain)],
    ["destroyed main frame", eventFor(mainContents, destroyedMain)],
    ["null senderFrame", eventFor(mainContents, null)],
    ["mismatched processId", eventFor(mainContents, mainContents.mainFrame, { processId: 99 })],
    ["mismatched frameId", eventFor(mainContents, mainContents.mainFrame, { frameId: 99 })],
    ["stale frame after navigation", eventFor(mainContents, staleMain)],
    ["non-main window main frame", eventFor(otherContents, otherContents.mainFrame)],
  ];

  for (const channel of ["bots:delete", "bots:get"] as const) {
    const fn = registered.get(channel)!;
    for (const [label, event] of rejectedEvents) {
      await assert.rejects(
        () => Promise.resolve(fn(event, 12345)),
        /active application window/u,
        `${channel} should reject ${label}`,
      );
    }
  }
  assert.equal(loadCount, 0, "rejected senders must never trigger lazy group loading");
  assert.equal(decodeCalls, 0);
  assert.equal(handleCalls, 0);
  assert.equal(lazy.isLoaded(), false);

  // Active main frame of the main window succeeds and loads the group.
  const validEvent = eventFor(mainContents, mainContents.mainFrame);
  assert.equal(await registered.get("bots:delete")!(validEvent, "bot-1"), "deleted:bot-1");
  assert.equal(await registered.get("bots:get")!(validEvent, "bot-1"), "got:bot-1");
  assert.equal(loadCount, 1);
  assert.equal(decodeCalls, 2);
  assert.equal(handleCalls, 2);

  // After loading, subframe and cross-process navigated stale frame are still rejected before decode.
  mainContents.mainFrame = makeFrame(11, 1, "main-token-2");
  await assert.rejects(
    () => Promise.resolve(registered.get("bots:delete")!(validEvent, 999)),
    /active application window/u,
  );
  await assert.rejects(
    () => Promise.resolve(registered.get("bots:get")!(eventFor(mainContents, subframe), 999)),
    /active application window/u,
  );
  assert.equal(decodeCalls, 2);
  assert.equal(handleCalls, 2);
});

test("all 4 trusted surfaces (main, bubble overlay, Quick Chat, pill) are enforced accurately across all multi-surface policies", async () => {
  type SurfaceEvent = {
    readonly kind:
      | "main"
      | "overlay"
      | "overlay-untrusted"
      | "quick-chat"
      | "pill"
      | "subframe"
      | "other";
    readonly heads?: readonly string[];
  };

  const makeSurfaceHarness = (opts: { includeSecondaryGuards?: boolean } = {}) => {
    const handlers = new Map<string, (event: SurfaceEvent, ...args: unknown[]) => unknown>();
    const guards: TrustedIpcSenderGuards<SurfaceEvent> = {
      assertMainWindow: (event) => {
        if (event.kind !== "main") throw new Error(`Rejected non-main: ${event.kind}`);
      },
      ...(opts.includeSecondaryGuards !== false
        ? {
            bubbleOverlay: {
              isOverlayEvent: (event) =>
                event.kind === "overlay" || event.kind === "overlay-untrusted",
              isTrustedOverlayEvent: (event) => event.kind === "overlay",
              bubbledBotIds: (event) => new Set(event.heads ?? []),
              approvalBotId: () => null,
            },
            isQuickChatEvent: (event) => event.kind === "quick-chat",
            isPillEvent: (event) => event.kind === "pill",
          }
        : {}),
    };
    const registrar = createTrustedIpcRegistrar<SurfaceEvent>((channel, listener) => {
      handlers.set(channel, listener);
    }, guards);
    const invoke = async (channel: string, event: SurfaceEvent) => {
      const fn = handlers.get(channel);
      assert.ok(fn, `Missing handler for ${channel}`);
      return await fn(event);
    };
    return { registrar, invoke };
  };

  const { registrar, invoke } = makeSurfaceHarness();
  const cases = [
    {
      channel: "test:main-or-qc",
      policy: "main-or-quick-chat" as const,
      allowed: ["main", "quick-chat"] as const,
    },
    {
      channel: "test:qc-only",
      policy: "quick-chat-only" as const,
      allowed: ["quick-chat"] as const,
    },
    {
      channel: "test:pill-only",
      policy: "pill-only" as const,
      allowed: ["pill"] as const,
    },
    {
      channel: "test:main-or-qc-or-pill",
      policy: "main-or-quick-chat-or-pill" as const,
      allowed: ["main", "quick-chat", "pill"] as const,
    },
    {
      // settings:get is in BOT_BUBBLE_OVERLAY_UNSCOPED_CHANNELS so trusted overlay is allowed.
      channel: "settings:get",
      policy: "main-or-bubble-overlay-or-quick-chat" as const,
      allowed: ["main", "overlay", "quick-chat"] as const,
    },
    {
      // app:getInfo is in BOT_BUBBLE_OVERLAY_UNSCOPED_CHANNELS so all 4 trusted surfaces are allowed.
      channel: "app:getInfo",
      policy: "any-trusted-window" as const,
      allowed: ["main", "overlay", "quick-chat", "pill"] as const,
    },
  ];

  for (const c of cases) {
    registrar.handle(c.channel, {
      policy: c.policy,
      handle: () => "ok",
    });
  }

  const allKinds: readonly SurfaceEvent["kind"][] = [
    "main",
    "overlay",
    "overlay-untrusted",
    "quick-chat",
    "pill",
    "subframe",
    "other",
  ];

  for (const c of cases) {
    const allowedSet = new Set<string>(c.allowed);
    for (const kind of allKinds) {
      if (allowedSet.has(kind)) {
        assert.equal(
          await invoke(c.channel, { kind }),
          "ok",
          `${c.policy} should allow ${kind} on ${c.channel}`,
        );
      } else {
        await assert.rejects(
          () => invoke(c.channel, { kind }),
          /.+/u,
          `${c.policy} should reject ${kind} on ${c.channel}`,
        );
      }
    }
  }

  // When secondary-window guards are absent (unloaded windows), secondary-only and shared policies fail closed.
  const unloaded = makeSurfaceHarness({ includeSecondaryGuards: false });
  unloaded.registrar.handle("quickChat:hide", { policy: "quick-chat-only", handle: () => "ok" });
  unloaded.registrar.handle("pill:stop", { policy: "pill-only", handle: () => "ok" });
  unloaded.registrar.handle("app:getInfo", { policy: "any-trusted-window", handle: () => "ok" });

  await assert.rejects(
    () => unloaded.invoke("quickChat:hide", { kind: "quick-chat" }),
    /Quick Chat/u,
  );
  await assert.rejects(() => unloaded.invoke("pill:stop", { kind: "pill" }), /dictation pill/u);
  await assert.rejects(
    () => unloaded.invoke("app:getInfo", { kind: "quick-chat" }),
    /Rejected non-main/u,
  );
  await assert.rejects(
    () => unloaded.invoke("app:getInfo", { kind: "pill" }),
    /Rejected non-main/u,
  );
  assert.equal(await unloaded.invoke("app:getInfo", { kind: "main" }), "ok");
});

test("createLazyIpcGroup throws synchronously at registration time when any channel lacks a sender policy", () => {
  const scope = createIpcCaptureScope<IpcInvokeHandler<FakeEvent>>();
  assert.throws(
    () =>
      createLazyIpcGroup<FakeEvent>(
        {
          handle: () => undefined,
          capture: (run) => scope.capture(run),
          beforeLoad: () => undefined,
        },
        {
          name: "incomplete",
          channels: ["incomplete:one", "incomplete:two"],
          policies: { "incomplete:one": "main-window" },
        },
        async () => () => undefined,
      ),
    /missing a sender policy for "incomplete:two"/u,
  );
});

// Compile-time contract verification (checked by `npm run type-check`, never executed at runtime).
export function _compileTimeContracts(registrar: TrustedIpcRegistrar<FakeEvent>): void {
  const sampleGroup = defineIpcGroup<
    {
      "ct:zero": { readonly args: readonly []; readonly result: number };
      "ct:one": { readonly args: readonly [botId: string]; readonly result: boolean };
    },
    "ct"
  >("ct", {
    "ct:zero": "main-window",
    "ct:one": "main-window",
  });

  // 1. Missing handler in exhaustive group binding is a compile error.
  // @ts-expect-error -- Missing "ct:one" handler
  bindTrustedIpcGroup(sampleGroup, registrar, {
    "ct:zero": { handle: () => 1 },
  });

  // 2. Omitting decode when endpoint has payload arguments is a compile error.
  bindTrustedIpcGroup(sampleGroup, registrar, {
    "ct:zero": { handle: () => 1 },
    // @ts-expect-error -- Missing decode for non-empty args tuple
    "ct:one": { handle: (_event, botId: string) => botId.length > 0 },
  });

  // 3. Mismatched decoded arg type is a compile error.
  bindTrustedIpcGroup(sampleGroup, registrar, {
    "ct:zero": { handle: () => 1 },
    "ct:one": {
      // @ts-expect-error -- Decoder returns number instead of string
      decode: singleArg(() => 42),
      handle: (_event, botId) => botId.length > 0,
    },
  });

  // 4. Mismatched return type is a compile error.
  bindTrustedIpcGroup(sampleGroup, registrar, {
    "ct:zero": {
      // @ts-expect-error -- Handler returns string instead of number
      handle: () => "wrong",
    },
    "ct:one": {
      decode: singleArg((raw) => String(raw)),
      handle: (_event, botId) => botId.length > 0,
    },
  });
}
