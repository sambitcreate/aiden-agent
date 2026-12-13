import assert from "node:assert/strict";
import test from "node:test";
import {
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

  // bots:live:unsubscribe remains allowed for an overlay whose head just closed.
  assert.deepEqual(await invoke("bots:live:unsubscribe", { kind: "overlay", heads: [] }, "bot-1"), {
    unsubscribed: "bot-1",
  });

  // Approval channel scopes via approvalBotId.
  await assert.rejects(
    () => invoke("bots:approve", { kind: "overlay", heads: ["bot-2"] }, { waitId: "wait-1" }),
    /bubble/iu,
  );
  assert.deepEqual(
    await invoke("bots:approve", { kind: "overlay", heads: ["bot-1"] }, { waitId: "wait-1" }),
    { approved: "wait-1" },
  );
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

  const lazy = createLazyIpcGroup<FakeEvent>(
    {
      handle: (channel, listener) =>
        scope.handle(channel, listener, (target, fn) => {
          registered.set(target, fn);
        }),
      capture: (run) => scope.capture(run),
    },
    group,
    async () => {
      loadCount += 1;
      const registrar = createTrustedIpcRegistrar<FakeEvent>(
        (channel, listener) => scope.handle(channel, listener, () => undefined),
        {
          assertMainWindow: (event) => {
            if (event.kind !== "main") throw new Error("main only");
          },
        },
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
  assert.equal(await handler({ kind: "main" }, "hi"), "pong:hi");
  assert.equal(loadCount, 1);
  assert.equal(lazy.isLoaded(), true);

  await assert.rejects(() => Promise.resolve(handler({ kind: "other" }, "hi")), /main only/u);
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
  // @ts-expect-error Missing "ct:one" handler
  bindTrustedIpcGroup(sampleGroup, registrar, {
    "ct:zero": { handle: () => 1 },
  });

  // 2. Omitting decode when endpoint has payload arguments is a compile error.
  bindTrustedIpcGroup(sampleGroup, registrar, {
    "ct:zero": { handle: () => 1 },
    // @ts-expect-error Missing decode for non-empty args tuple
    "ct:one": { handle: (_event, botId: string) => botId.length > 0 },
  });

  // 3. Mismatched decoded arg type is a compile error.
  bindTrustedIpcGroup(sampleGroup, registrar, {
    "ct:zero": { handle: () => 1 },
    "ct:one": {
      // @ts-expect-error Decoder returns number instead of string
      decode: singleArg(() => 42),
      handle: (_event, botId) => botId.length > 0,
    },
  });

  // 4. Mismatched return type is a compile error.
  bindTrustedIpcGroup(sampleGroup, registrar, {
    "ct:zero": {
      // @ts-expect-error Handler returns string instead of number
      handle: () => "wrong",
    },
    "ct:one": {
      decode: singleArg((raw) => String(raw)),
      handle: (_event, botId) => botId.length > 0,
    },
  });
}
