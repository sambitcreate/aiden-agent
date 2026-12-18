import assert from "node:assert/strict";
import test from "node:test";
import {
  BOT_BUBBLE_IPC_GROUP,
  BOT_COMPUTER_IPC_GROUP,
  BOT_IPC_GROUP,
  BOT_READ_IPC_GROUP,
  BOT_ROUTINE_IPC_GROUP,
  BOT_WORKSPACE_CHAT_IPC_GROUP,
} from "../handlers/bot-lazy-groups.js";
import { SCHEDULED_TASK_IPC_GROUP } from "../handlers/scheduled-tasks-ipc-group.js";
import { createTrustedIpcRegistrar, type TrustedIpcSenderPolicy } from "../trusted-ipc-core.js";
import {
  BOT_BUBBLE_OVERLAY_BOT_ARGUMENT,
  BOT_BUBBLE_OVERLAY_UNSCOPED_CHANNELS,
  type BotBubbleOverlayAccess,
} from "./bot-bubbles-overlay-access.js";

type FakeEvent = { from: "overlay" | "main"; display?: "left" | "right"; trusted?: boolean };
// The overlay on the right-hand display draws bot-in; bot-elsewhere's head is on the left one.
const overlay: FakeEvent = { from: "overlay", display: "right", trusted: true };
const leftOverlay: FakeEvent = { from: "overlay", display: "left", trusted: true };
// A subframe, or a page the overlay window navigated to: not the bubble page itself.
const untrustedOverlay: FakeEvent = { from: "overlay", display: "right", trusted: false };
const main: FakeEvent = { from: "main" };

const ALL_GROUP_POLICIES: Readonly<Record<string, TrustedIpcSenderPolicy>> = {
  ...BOT_READ_IPC_GROUP.policies,
  ...BOT_IPC_GROUP.policies,
  ...BOT_BUBBLE_IPC_GROUP.policies,
  ...BOT_ROUTINE_IPC_GROUP.policies,
  ...BOT_COMPUTER_IPC_GROUP.policies,
  ...BOT_WORKSPACE_CHAT_IPC_GROUP.policies,
  ...SCHEDULED_TASK_IPC_GROUP.policies,
};

function harness(options?: { approvalBotId?: (waitId: string) => string | null }) {
  const handlers = new Map<string, (event: FakeEvent, ...args: unknown[]) => unknown>();
  const calls: string[] = [];
  const access: BotBubbleOverlayAccess<FakeEvent> = {
    isOverlayEvent: (event) => event.from === "overlay",
    isTrustedOverlayEvent: (event) => event.from === "overlay" && event.trusted === true,
    bubbledBotIds: (event) => new Set(event.display === "left" ? ["bot-elsewhere"] : ["bot-in"]),
    approvalBotId:
      options?.approvalBotId ??
      ((waitId) =>
        ({ "wait-in": "bot-in", "wait-out": "bot-out", "wait-elsewhere": "bot-elsewhere" })[
          waitId
        ] ?? null),
  };
  const registrar = createTrustedIpcRegistrar<FakeEvent>(
    (channel, listener) => {
      handlers.set(channel, listener);
    },
    {
      assertMainWindow: (event) => {
        if (event.from !== "main") throw new Error("Main window only.");
      },
      bubbleOverlay: access,
    },
  );
  for (const channel of [
    "bots:send",
    "bots:stop",
    "bots:live:subscribe",
    "bots:approve",
    "bots:answerQuestion",
    "bots:bubbles:open",
    "bots:bubbles:bringBack",
    "bots:delete",
    "bots:live:unsubscribe",
    "bots:bubbles:forgetRecent",
    "bots:bubbles:state",
  ]) {
    const policy = ALL_GROUP_POLICIES[channel];
    assert.ok(policy, `Missing policy for ${channel}`);
    registrar.handle(channel, {
      policy,
      decode: (...raw: unknown[]) => raw as [unknown, ...unknown[]],
      handle: (_event, ...args) => {
        calls.push(`${channel} ${JSON.stringify(args)}`);
        return "ok";
      },
    });
  }
  registrar.handle("bots:list", {
    policy: BOT_READ_IPC_GROUP.policies["bots:list"],
    handle: async () => [{ id: "bot-in" }, { id: "bot-out" }, { id: "bot-elsewhere" }],
  });
  const invoke = (channel: string, event: FakeEvent, ...args: unknown[]) =>
    Promise.resolve().then(() => handlers.get(channel)!(event, ...args));
  return { registrar, invoke, calls };
}

test("an overlay may act on a bubbled Bot", async () => {
  const { invoke, calls } = harness();
  assert.equal(await invoke("bots:send", overlay, { botId: "bot-in", text: "hi" }), "ok");
  assert.equal(await invoke("bots:stop", overlay, "bot-in"), "ok");
  assert.equal(await invoke("bots:live:subscribe", overlay, "bot-in"), "ok");
  assert.equal(
    await invoke("bots:approve", overlay, { waitId: "wait-in", decision: "allow" }),
    "ok",
  );
  assert.equal(
    await invoke("bots:bubbles:open", overlay, { botId: null }),
    "ok",
    "tucking the chat away names no Bot",
  );
  // A conditional tuck may arrive after its head was closed elsewhere; it can only ever tuck, so it still passes.
  assert.equal(await invoke("bots:bubbles:open", overlay, { botId: null, ifOpen: "bot-in" }), "ok");
  assert.equal(
    await invoke("bots:bubbles:open", overlay, { botId: null, ifOpen: "bot-out" }),
    "ok",
  );
  assert.equal(calls.length, 7);
});

test("an unresolvable or null approvalBotId fails closed for overlay approvals", async () => {
  const { invoke, calls } = harness();
  await assert.rejects(
    invoke("bots:approve", overlay, { waitId: "nothing-waits", decision: "allow" }),
    /only on its own Bots/,
  );

  // Even if approvalBotId defaults to () => null, overlay approvals must still fail closed.
  const fallback = harness({ approvalBotId: () => null });
  await assert.rejects(
    fallback.invoke("bots:approve", overlay, { waitId: "wait-in", decision: "allow" }),
    /only on its own Bots/,
  );
  assert.deepEqual(calls, []);
  assert.deepEqual(fallback.calls, []);
});

test("an overlay can't reach a Bot that isn't bubbled", async () => {
  const { invoke, calls } = harness();
  const refused: Array<[string, unknown]> = [
    ["bots:send", { botId: "bot-out", text: "hi" }],
    ["bots:stop", "bot-out"],
    ["bots:live:subscribe", "bot-out"],
    ["bots:answerQuestion", { botId: "bot-out", waitId: "w", answer: {} }],
    ["bots:approve", { waitId: "wait-out", decision: "allow" }],
    ["bots:bubbles:open", { botId: "bot-out" }],
    ["bots:bubbles:open", { botId: "bot-out", ifOpen: "bot-in" }],
    ["bots:bubbles:bringBack", { botId: "bot-out" }],
    ["bots:send", "not an object"],
  ];
  for (const [channel, payload] of refused) {
    await assert.rejects(
      invoke(channel, overlay, payload),
      /only on its own Bots/,
      `${channel} ${JSON.stringify(payload)}`,
    );
  }
  assert.deepEqual(calls, []);
});

test("an overlay can let go of a closed head's live feed from its trusted page but can't use channels meant for the main window", async () => {
  const { invoke, calls } = harness();
  assert.equal(
    await invoke("bots:live:unsubscribe", overlay, "bot-out"),
    "ok",
    "a head that just closed still unsubscribes from the trusted overlay page",
  );
  await assert.rejects(invoke("bots:delete", overlay, "bot-in"), /can't do that/);
  await assert.rejects(
    invoke("bots:bubbles:forgetRecent", overlay, { botId: "bot-out" }),
    /can't do that/,
  );
  assert.deepEqual(calls, ['bots:live:unsubscribe ["bot-out"]']);
});

test("the main window is unaffected and other channels pass through", async () => {
  const { invoke, calls } = harness();
  assert.equal(await invoke("bots:send", main, { botId: "bot-out", text: "hi" }), "ok");
  assert.equal(await invoke("bots:approve", main, { waitId: "wait-out", decision: "deny" }), "ok");
  assert.equal(await invoke("bots:delete", main, "bot-out"), "ok");
  assert.equal(calls.length, 3);
});

test("an overlay's Bot list holds only bubbled Bots", async () => {
  const { invoke } = harness();
  assert.deepEqual(await invoke("bots:list", overlay), [{ id: "bot-in" }]);
  assert.deepEqual(await invoke("bots:list", main), [
    { id: "bot-in" },
    { id: "bot-out" },
    { id: "bot-elsewhere" },
  ]);
});

test("an overlay reaches only the heads on its own display", async () => {
  const { invoke, calls } = harness();
  await assert.rejects(
    invoke("bots:send", overlay, { botId: "bot-elsewhere", text: "hi" }),
    /only on its own Bots/,
  );
  await assert.rejects(
    invoke("bots:live:subscribe", overlay, "bot-elsewhere"),
    /only on its own Bots/,
  );
  await assert.rejects(
    invoke("bots:approve", overlay, { waitId: "wait-elsewhere", decision: "allow" }),
    /only on its own Bots/,
  );
  assert.deepEqual(await invoke("bots:list", overlay), [{ id: "bot-in" }]);
  assert.equal(
    await invoke("bots:send", leftOverlay, { botId: "bot-elsewhere", text: "hi" }),
    "ok",
  );
  assert.deepEqual(await invoke("bots:list", leftOverlay), [{ id: "bot-elsewhere" }]);
  assert.deepEqual(calls, ['bots:send [{"botId":"bot-elsewhere","text":"hi"}]']);
});

test("a document in an overlay window that isn't the bubble page can't read or act on any Bot", async () => {
  const { invoke, calls } = harness();
  await assert.rejects(
    invoke("bots:send", untrustedOverlay, { botId: "bot-in", text: "hi" }),
    /Invalid Bot bubble sender/,
  );
  await assert.rejects(
    invoke("bots:live:subscribe", untrustedOverlay, "bot-in"),
    /Invalid Bot bubble sender/,
  );
  await assert.rejects(
    invoke("bots:approve", untrustedOverlay, { waitId: "wait-in", decision: "allow" }),
    /Invalid Bot bubble sender/,
  );
  await assert.rejects(invoke("bots:list", untrustedOverlay), /Invalid Bot bubble sender/);
  await assert.rejects(invoke("bots:bubbles:state", untrustedOverlay), /Invalid Bot bubble sender/);
  await assert.rejects(
    invoke("bots:live:unsubscribe", untrustedOverlay, "bot-in"),
    /Invalid Bot bubble sender/,
  );
  assert.deepEqual(calls, []);
});

test("every overlay-allowed channel is explicitly mapped and unmapped overlay channels fail closed", async () => {
  const overlayAllowed = Object.entries(ALL_GROUP_POLICIES)
    .filter(([, policy]) => policy === "main-or-bubble-overlay" || policy === "overlay-only")
    .map(([channel]) => channel);

  assert.ok(overlayAllowed.length > 0);
  for (const channel of overlayAllowed) {
    const mapped =
      channel === "bots:list" ||
      Object.prototype.hasOwnProperty.call(BOT_BUBBLE_OVERLAY_BOT_ARGUMENT, channel) ||
      BOT_BUBBLE_OVERLAY_UNSCOPED_CHANNELS.has(channel);
    assert.equal(
      mapped,
      true,
      `Overlay-allowed channel "${channel}" must be mapped in BOT_BUBBLE_OVERLAY_BOT_ARGUMENT or BOT_BUBBLE_OVERLAY_UNSCOPED_CHANNELS`,
    );
  }

  // Unmapped channels marked overlay-reachable fail closed for overlays rather than failing open.
  const { registrar, invoke } = harness();
  let called = 0;
  registrar.handle("bots:unmappedOverlayChannel", {
    policy: "main-or-bubble-overlay",
    handle: () => {
      called += 1;
      return "leaked";
    },
  });
  registrar.handle("bots:unmappedOverlayOnlyChannel", {
    policy: "overlay-only",
    handle: () => {
      called += 1;
      return "leaked";
    },
  });

  await assert.rejects(invoke("bots:unmappedOverlayChannel", overlay), /can't do that/);
  await assert.rejects(invoke("bots:unmappedOverlayOnlyChannel", overlay), /can't do that/);
  assert.equal(called, 0);
  // Main window can still call a main-or-bubble-overlay channel.
  assert.equal(await invoke("bots:unmappedOverlayChannel", main), "leaked");
  assert.equal(called, 1);
});
