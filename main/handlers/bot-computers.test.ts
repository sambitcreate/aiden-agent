import assert from "node:assert/strict";
import { EventEmitter } from "node:events";
import test from "node:test";

import {
  BOT_COMPUTER_CHANNELS,
  BOT_COMPUTER_SHARED_DEFAULT_NAME,
  BOT_COMPUTER_SHARED_ID,
  BOT_COMPUTERS_CHANGED_CHANNEL,
  DEFAULT_BOT_COMPUTERS_SETTINGS,
  parseBotComputersStatus,
  type BotComputersSettings,
  type BotComputersStatus,
  type BotComputerSetupState,
  type BotComputerStatus,
  type BotComputerViewerGrant,
  type BotComputerVmStatus,
} from "../../renderer/shared/bot-computers.js";
import { createBotComputerControl } from "../services/bot-computers/control.js";
import {
  BotComputerTakenOverError,
  type BotComputerPointer,
} from "../services/bot-computers/types.js";
import { createBotComputerHandlers, type BotComputerHandlerPorts } from "./bot-computers.js";
import {
  BOT_COMPUTER_CHANNELS as LAZY_BOT_COMPUTER_CHANNELS,
  BOT_COMPUTER_IPC_GROUP,
} from "./bot-lazy-groups.js";
import { bindTrustedIpcHandlersForTest } from "./test-support/trusted-ipc.js";

const BOT = "bot:ada";

/** A host that runs setup in steps the test releases, and records what reached it. */
function fakeHost(control: ReturnType<typeof createBotComputerControl>) {
  const listeners = new Set<(botId: string | undefined) => void>();
  const reached: string[] = [];
  let setup: BotComputerSetupState = { kind: "not_set_up" };
  let settings: BotComputersSettings = { ...DEFAULT_BOT_COMPUTERS_SETTINGS };
  const computers = new Map<string, BotComputerStatus>();
  let finishSetup: (() => void) | undefined;
  const emit = (botId?: string) => {
    for (const listener of listeners) listener(botId);
  };
  const host: BotComputerHandlerPorts["host"] = {
    status: async (): Promise<BotComputersStatus> => ({
      setup,
      settings,
      diskUsedBytes: 0,
      vms: [],
      computers: [...computers.values()],
      requirements: {
        downloadBytes: 3_221_225_472,
        baseDiskBytes: 8_000_000_000,
        setupFreeBytes: 24_696_061_952,
        memoryPerComputerBytes: 4 * 1024 ** 3,
        baseVersion: "13",
        maxRunningLimit: 2,
      },
    }),
    setUp: () =>
      new Promise<void>((resolve) => {
        reached.push("setUp");
        for (let received = 0; received <= 10; received += 1) {
          setup = { kind: "downloading", receivedBytes: received, totalBytes: 10 };
          emit();
        }
        finishSetup = () => {
          setup = {
            kind: "ready",
            baseVersion: "26.6.2",
            baseBuild: "25G83",
            updateAvailable: false,
          };
          emit();
          resolve();
        };
      }),
    cancelSetUp: () => void reached.push("cancelSetUp"),
    updateBase: async () => void reached.push("updateBase"),
    removeEverything: async () => {
      reached.push("removeEverything");
      computers.clear();
      setup = { kind: "not_set_up" };
    },
    updateSettings: async (patch) => {
      reached.push("updateSettings");
      settings = { ...settings, ...patch };
      return settings;
    },
    give: async (botId) => {
      reached.push(`give:${botId}`);
      const computer: BotComputerStatus = {
        botId,
        vmName: "aiden-bot-0123456789abcdef",
        computerId: BOT_COMPUTER_SHARED_ID,
        computerName: BOT_COMPUTER_SHARED_DEFAULT_NAME,
        shared: true,
        state: "stopped",
        baseBuild: "25G83",
        outdated: false,
        controller: "bot",
      };
      computers.set(botId, computer);
      emit(botId);
      return computer;
    },
    reset: async (botId) => {
      reached.push(`reset:${botId}`);
      return computers.get(botId)!;
    },
    deleteForBot: async (botId) => {
      reached.push(`delete:${botId}`);
      computers.delete(botId);
    },
    stop: async (botId, options) => void reached.push(`stop:${botId}:${options?.reason ?? ""}`),
    assignComputer: async (botId, target) => {
      reached.push(
        `assign:${botId}:${target.kind}${target.kind === "existing" ? `:${target.computerId}` : target.kind === "new" && target.name ? `:${target.name}` : ""}`,
      );
      const computerId =
        target.kind === "shared"
          ? BOT_COMPUTER_SHARED_ID
          : target.kind === "existing"
            ? target.computerId
            : "vm-new123";
      const computer: BotComputerStatus = {
        botId,
        vmName: target.kind === "shared" ? "aiden-vm-shared" : "aiden-vm-0123456789abcdef",
        computerId,
        computerName:
          target.kind === "new" && target.name ? target.name : BOT_COMPUTER_SHARED_DEFAULT_NAME,
        shared: target.kind === "shared",
        state: "stopped",
        baseBuild: "25G83",
        outdated: false,
        controller: "bot",
      };
      computers.set(botId, computer);
      return computer;
    },
    createComputer: async (name): Promise<BotComputerVmStatus> => {
      reached.push(`create:${name ?? ""}`);
      return {
        id: "vm-created",
        name: name ?? "Computer 1",
        kind: "dedicated",
        vmName: "aiden-vm-0123456789abcdef",
        state: "stopped",
        baseBuild: "25G83",
        outdated: false,
        assignedBotIds: [],
        queuedBotIds: [],
        controller: "bot",
      };
    },
    renameComputer: async (computerId, name): Promise<BotComputerVmStatus> => {
      reached.push(`rename:${computerId}:${name}`);
      return {
        id: computerId,
        name,
        kind: computerId === BOT_COMPUTER_SHARED_ID ? "shared" : "dedicated",
        vmName: "aiden-vm-shared",
        state: "stopped",
        baseBuild: "25G83",
        outdated: false,
        assignedBotIds: [],
        queuedBotIds: [],
        controller: "bot",
      };
    },
    deleteComputer: async (computerId, options) => {
      reached.push(`deleteComputer:${computerId}:${options?.force === true}`);
    },
    resetComputer: async (computerId): Promise<BotComputerVmStatus> => {
      reached.push(`resetComputer:${computerId}`);
      return {
        id: computerId,
        name: "Computer 1",
        kind: computerId === BOT_COMPUTER_SHARED_ID ? "shared" : "dedicated",
        vmName: "aiden-vm-shared",
        state: "stopped",
        baseBuild: "25G83",
        outdated: false,
        assignedBotIds: [],
        queuedBotIds: [],
        controller: "bot",
      };
    },
    // Like the real host, the status says who drives the computer.
    computer: async (botId) => {
      const computer = computers.get(botId);
      return computer ? { ...computer, controller: control.controller(botId) } : undefined;
    },
    onChange: (listener) => {
      listeners.add(listener);
      return () => void listeners.delete(listener);
    },
    dismissMigrationNotice: async () => void reached.push("dismissMigrationNotice"),
  };
  return { host, reached, computers, finish: () => finishSetup?.() };
}

/** A viewer whose grants wait until the test settles them, so cancellation can be seen. */
function fakeViewer() {
  const grants: { botId: string; start: boolean; signal?: AbortSignal; settle(): void }[] = [];
  const viewer: BotComputerHandlerPorts["viewer"] = {
    grant: (botId, { start, signal }) =>
      new Promise<BotComputerViewerGrant>((resolve, reject) => {
        signal?.addEventListener("abort", () => reject(new Error("cancelled")), { once: true });
        grants.push({
          botId,
          start,
          signal,
          settle: () =>
            resolve({
              hostId: "bot-computers",
              deviceId: "aiden-bot-0123456789abcdef",
              grant: {
                origin: "http://127.0.0.1:4100",
                token: "t".repeat(43),
                expiresAt: Date.now() + 60_000,
              },
            }),
        });
      }),
  };
  return { viewer, grants };
}

function setup() {
  const control = createBotComputerControl();
  const fake = fakeHost(control);
  const { viewer, grants } = fakeViewer();
  const pointers = new Map<string, BotComputerPointer>();
  const handlers = new Map<string, (event: unknown, ...args: unknown[]) => unknown>();
  const broadcasts: { channel: string; payload: unknown }[] = [];
  bindTrustedIpcHandlersForTest(
    BOT_COMPUTER_IPC_GROUP,
    (channel, handler) => handlers.set(channel, handler),
    createBotComputerHandlers({
      host: fake.host,
      viewer,
      control,
      sessions: { lastPointer: (botId) => pointers.get(botId) },
      // The event's sender stands in for Electron's WebContents.
      onSenderGone: (event, listener) => {
        const sender = (event as { sender?: EventEmitter }).sender;
        sender?.once("destroyed", listener);
        return () => void sender?.off("destroyed", listener);
      },
      broadcast: (channel, payload) => broadcasts.push({ channel, payload }),
      botExists: async (botId) => botId === BOT,
      coalesceMs: 20,
    }),
  );
  const invokeFrom = (event: unknown, channel: string, ...args: unknown[]) => {
    const handler = handlers.get(channel);
    if (!handler) throw new Error(`No handler for ${channel}`);
    return Promise.resolve(handler(event, ...args));
  };
  const invoke = (channel: string, ...args: unknown[]) => invokeFrom({}, channel, ...args);
  return { ...fake, control, grants, pointers, handlers, broadcasts, invoke, invokeFrom };
}

const settle = (ms = 60) => new Promise((resolve) => setTimeout(resolve, ms));

test("every channel is registered under the botComputers: prefix", () => {
  const { handlers } = setup();
  assert.deepEqual([...handlers.keys()].sort(), Object.values(BOT_COMPUTER_CHANNELS).sort());
  for (const channel of handlers.keys()) assert.ok(channel.startsWith("botComputers:"));
});

test("the lazy IPC group routes exactly the channels the registrar handles", () => {
  // A channel the lazy group does not list never loads the registrar, so the
  // renderer's call would fail before Bot computers start.
  const { handlers } = setup();
  assert.deepEqual([...LAZY_BOT_COMPUTER_CHANNELS].sort(), [...handlers.keys()].sort());
});

test("Set up returns at once and its progress arrives as coalesced status broadcasts", async () => {
  const { invoke, broadcasts, finish } = setup();
  const first = parseBotComputersStatus(await invoke(BOT_COMPUTER_CHANNELS.setUp));
  assert.equal(first?.setup.kind, "downloading", "the reply does not wait for the 20 GB download");
  await settle();
  assert.equal(broadcasts.length, 1, "eleven progress changes became one broadcast");
  assert.equal(broadcasts[0]?.channel, BOT_COMPUTERS_CHANGED_CHANNEL);
  assert.deepEqual(parseBotComputersStatus(broadcasts[0]?.payload)?.setup, {
    kind: "downloading",
    receivedBytes: 10,
    totalBytes: 10,
  });
  finish();
  await settle();
  assert.equal(
    parseBotComputersStatus(broadcasts[broadcasts.length - 1]?.payload)?.setup.kind,
    "ready",
  );
});

test("a computer is given only to a Bot that exists, with a well-formed id", async () => {
  const { invoke, reached } = setup();
  await assert.rejects(invoke(BOT_COMPUTER_CHANNELS.give, "bot:ghost"), /no longer exists/u);
  await assert.rejects(invoke(BOT_COMPUTER_CHANNELS.give, "../escape"), /Invalid bot id/u);
  await assert.rejects(invoke(BOT_COMPUTER_CHANNELS.reset, 42), /Invalid bot id/u);
  assert.deepEqual(reached, []);
  const given = (await invoke(BOT_COMPUTER_CHANNELS.give, BOT)) as BotComputerStatus;
  assert.equal(given.botId, BOT);
  // Removing is cleanup, so it works for a Bot that is already gone.
  await invoke(BOT_COMPUTER_CHANNELS.remove, "bot:ghost");
  await invoke(BOT_COMPUTER_CHANNELS.stop, BOT);
  assert.deepEqual(reached, [`give:${BOT}`, "delete:bot:ghost", `stop:${BOT}:person`]);
});

test("settings outside the offered choices are refused before they reach the host", async () => {
  const { invoke, reached } = setup();
  for (const patch of [
    { maxRunning: 3 },
    { idleStopMinutes: 7 },
    { idleStopMinutes: "10" },
    { other: true },
    null,
    [],
  ]) {
    await assert.rejects(invoke(BOT_COMPUTER_CHANNELS.updateSettings, patch));
  }
  assert.deepEqual(reached, []);
  assert.deepEqual(
    await invoke(BOT_COMPUTER_CHANNELS.updateSettings, { maxRunning: 1, idleStopMinutes: 30 }),
    {
      maxRunning: 1,
      idleStopMinutes: 30,
      defaultComputerMode: "shared",
    },
  );
  assert.deepEqual(
    await invoke(BOT_COMPUTER_CHANNELS.updateSettings, { defaultComputerMode: "dedicated" }),
    {
      maxRunning: 1,
      idleStopMinutes: 30,
      defaultComputerMode: "dedicated",
    },
  );
});

test("first-class computer management IPC channels validate inputs and forward to host", async () => {
  const { invoke, reached } = setup();
  await assert.rejects(
    invoke(BOT_COMPUTER_CHANNELS.assignComputer, "bot:ghost", { kind: "shared" }),
    /no longer exists/u,
  );
  await assert.rejects(invoke(BOT_COMPUTER_CHANNELS.assignComputer, BOT, { kind: "bogus" }));
  await assert.rejects(invoke(BOT_COMPUTER_CHANNELS.createComputer, "   "));
  await assert.rejects(invoke(BOT_COMPUTER_CHANNELS.renameComputer, "../bad", "Lab"));
  await assert.rejects(invoke(BOT_COMPUTER_CHANNELS.renameComputer, "shared", ""));
  await assert.rejects(invoke(BOT_COMPUTER_CHANNELS.deleteComputer, "shared", { force: "yes" }));
  await assert.rejects(invoke(BOT_COMPUTER_CHANNELS.resetComputer, "BAD ID"));
  assert.deepEqual(reached, []);

  const assigned = (await invoke(BOT_COMPUTER_CHANNELS.assignComputer, BOT, {
    kind: "new",
    name: "Research",
  })) as BotComputerStatus;
  assert.equal(assigned.computerName, "Research");
  const created = (await invoke(
    BOT_COMPUTER_CHANNELS.createComputer,
    "Sandbox",
  )) as BotComputerVmStatus;
  assert.equal(created.name, "Sandbox");
  const renamed = (await invoke(
    BOT_COMPUTER_CHANNELS.renameComputer,
    "shared",
    "Team Linux",
  )) as BotComputerVmStatus;
  assert.equal(renamed.name, "Team Linux");
  await invoke(BOT_COMPUTER_CHANNELS.deleteComputer, "vm-created", { force: true });
  await invoke(BOT_COMPUTER_CHANNELS.resetComputer, "shared");
  assert.deepEqual(reached, [
    `assign:${BOT}:new:Research`,
    "create:Sandbox",
    "rename:shared:Team Linux",
    "deleteComputer:vm-created:true",
    "resetComputer:shared",
  ]);
});

test("Remove everything replies with the emptied status", async () => {
  const { invoke } = setup();
  await invoke(BOT_COMPUTER_CHANNELS.give, BOT);
  const status = parseBotComputersStatus(await invoke(BOT_COMPUTER_CHANNELS.removeEverything));
  assert.equal(status?.setup.kind, "not_set_up");
  assert.deepEqual(status?.computers, []);
});

test("the Computer tab's grant starts the computer only when asked, and only for a Bot that exists", async () => {
  const { invoke, grants } = setup();
  const started = invoke(BOT_COMPUTER_CHANNELS.viewerGrant, BOT, { start: true });
  const restored = invoke(BOT_COMPUTER_CHANNELS.viewerGrant, BOT);
  await settle(10);
  assert.deepEqual(
    grants.map(({ botId, start }) => [botId, start]),
    [
      [BOT, true],
      [BOT, false],
    ],
  );
  for (const grant of grants) grant.settle();
  assert.equal(((await started) as BotComputerViewerGrant).deviceId, "aiden-bot-0123456789abcdef");
  await restored;
  await assert.rejects(
    invoke(BOT_COMPUTER_CHANNELS.viewerGrant, "bot:ghost", { start: true }),
    /no longer exists/u,
  );
  await assert.rejects(
    invoke(BOT_COMPUTER_CHANNELS.viewerGrant, BOT, { start: "yes" }),
    /start: boolean/u,
  );
  await assert.rejects(
    invoke(BOT_COMPUTER_CHANNELS.viewerGrant, BOT, { start: true, vm: "other" }),
    /start: boolean/u,
  );
  assert.equal(grants.length, 2);
});

test("a grant whose window goes away is cancelled, and a finished one leaves no listener behind", async () => {
  const { invokeFrom, grants } = setup();
  const sender = new EventEmitter();
  const leaving = invokeFrom({ sender }, BOT_COMPUTER_CHANNELS.viewerGrant, BOT, { start: true });
  await settle(10);
  assert.equal(sender.listenerCount("destroyed"), 1);
  sender.emit("destroyed");
  await assert.rejects(leaving, /cancelled/u);
  assert.equal(grants[0].signal?.aborted, true);

  const staying = invokeFrom({ sender }, BOT_COMPUTER_CHANNELS.viewerGrant, BOT, { start: true });
  await settle(10);
  grants[1].settle();
  await staying;
  assert.equal(sender.listenerCount("destroyed"), 0);
  assert.equal(grants[1].signal?.aborted, false);
});

test("Take over interrupts the Bot's action and Give back returns the computer, each replying with who drives it", async () => {
  const { invoke, control, computers } = setup();
  await assert.rejects(invoke(BOT_COMPUTER_CHANNELS.takeOver, BOT), /doesn't have a computer/u);
  await invoke(BOT_COMPUTER_CHANNELS.give, BOT);
  // A stopped computer can't be taken over, so the Bot is never left waiting on one nobody can give back.
  await assert.rejects(invoke(BOT_COMPUTER_CHANNELS.takeOver, BOT), /isn't running/u);
  assert.equal(control.controller(BOT), "bot");
  computers.set(BOT, { ...computers.get(BOT)!, state: "running" });
  const action = control.run(
    BOT,
    undefined,
    (signal) =>
      new Promise<never>((_resolve, reject) =>
        signal.addEventListener("abort", () => reject(signal.reason)),
      ),
  );
  const taken = (await invoke(BOT_COMPUTER_CHANNELS.takeOver, BOT)) as BotComputerStatus;
  assert.equal(taken.controller, "person");
  assert.equal(control.takenOverBy(BOT), "viewer");
  await assert.rejects(action, BotComputerTakenOverError);
  const back = (await invoke(BOT_COMPUTER_CHANNELS.giveBack, BOT)) as BotComputerStatus;
  assert.equal(back.controller, "bot");
  await assert.rejects(invoke(BOT_COMPUTER_CHANNELS.takeOver, "bot:ghost"), /no longer exists/u);
});

test("dismissMigrationNotice forwards to the host", async () => {
  const { invoke, reached } = setup();
  await invoke(BOT_COMPUTER_CHANNELS.dismissMigrationNotice);
  assert.deepEqual(reached, ["dismissMigrationNotice"]);
});

test("the pointer is the Bot's last action point, or null before it acted", async () => {
  const { invoke, pointers } = setup();
  assert.equal(await invoke(BOT_COMPUTER_CHANNELS.pointer, BOT), null);
  pointers.set(BOT, { x: 512, y: 300, width: 1024, height: 768 });
  assert.deepEqual(await invoke(BOT_COMPUTER_CHANNELS.pointer, BOT), {
    x: 512,
    y: 300,
    width: 1024,
    height: 768,
  });
  await assert.rejects(invoke(BOT_COMPUTER_CHANNELS.pointer, "../escape"), /Invalid bot id/u);
});

test("Linux host maxRunningLimit up to 4 is honored by updateSettings while values above it are refused", async () => {
  const control = createBotComputerControl();
  const fake = fakeHost(control);
  const originalStatus = fake.host.status;
  fake.host.status = async () => ({
    ...(await originalStatus()),
    requirements: {
      downloadBytes: 3_221_225_472,
      baseDiskBytes: 8_000_000_000,
      setupFreeBytes: 20_401_094_656,
      memoryPerComputerBytes: 4 * 1024 ** 3,
      baseVersion: "13",
      maxRunningLimit: 4,
    },
  });
  const { viewer } = fakeViewer();
  const handlers = new Map<string, (event: unknown, ...args: unknown[]) => unknown>();
  bindTrustedIpcHandlersForTest(
    BOT_COMPUTER_IPC_GROUP,
    (channel, handler) => handlers.set(channel, handler),
    createBotComputerHandlers({
      host: fake.host,
      viewer,
      control,
      sessions: { lastPointer: () => undefined },
      broadcast: () => undefined,
      botExists: async () => true,
    }),
  );
  const invoke = (channel: string, ...args: unknown[]) =>
    Promise.resolve(handlers.get(channel)!.call(null, {}, ...args));
  await assert.rejects(invoke(BOT_COMPUTER_CHANNELS.updateSettings, { maxRunning: 5 }));
  assert.deepEqual(fake.reached, []);
  assert.deepEqual(await invoke(BOT_COMPUTER_CHANNELS.updateSettings, { maxRunning: 4 }), {
    maxRunning: 4,
    idleStopMinutes: 10,
    defaultComputerMode: "shared",
  });
});
