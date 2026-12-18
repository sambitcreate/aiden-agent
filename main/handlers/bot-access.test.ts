import assert from "node:assert/strict";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import {
  BOT_FULL_ACCESS_NOTICE_VERSION,
  type BotNoticeStatus,
} from "../../renderer/shared/bot-capabilities.js";
import { BOT_PRESETS, BOT_TEMPLATE_STALE_MESSAGE } from "../../renderer/shared/bot-presets.js";
import { BotCapabilityLeaseRegistry } from "../services/bot-capability-lease.js";
import { createBotCapabilityStore } from "../services/bot-capability-store.js";
import { BotCapabilityRevisionConflictError } from "../services/bot-capability-store-core.js";
import { BotRuntimeInventoryLeaseInvalidError } from "../services/bot-runtime-inventory-lease.js";
import { createBotAccessHandlers, type BotAccessHandlerPorts } from "./bot-access.js";
import { BOT_IPC_GROUP } from "./bot-lazy-groups.js";
import { BOT_CREATE_RETRY_MESSAGE } from "./bot-renderer-errors.js";
import { bindTrustedIpcHandlersForTest } from "./test-support/trusted-ipc.js";

interface FakeEvent {
  document: { destroyed: boolean } | null;
}

const DESKTOP = "desktop:sentinel-audience";
const BOT_FIELDS = {
  name: "Reviewer",
  description: "Checks work",
  instructions: "Be precise.",
  avatar: { version: 1 as const, shape: "hex" as const, color: "sun" as const },
};
const FULL_ACCESS = {
  accessMode: "full" as const,
  catalogRevision: "bot_catalog_deadbeef",
  confirmedForeground: true,
  providerId: "bc_provider_9zzLPOGDo0Cdjuvu6xdhjutPM",
  modelId: "bc_model_I_zCzuPPxmjgUmte8tPqPAs1",
};
const ACKNOWLEDGEMENT = {
  version: BOT_FULL_ACCESS_NOTICE_VERSION,
  decision: "continue_full" as const,
  confirmedForeground: true as const,
};

function setup(
  options: {
    createBot?: () => Promise<unknown>;
    updateBotAccess?: () => Promise<unknown>;
    startFromPreset?: (...args: unknown[]) => Promise<{ bot: { id: string }; created: boolean }>;
    /** The notice status the store answers an acknowledgement with. */
    noticeAfterAcknowledge?: unknown;
    catalog?: unknown;
  } = {},
) {
  const calls: Array<{ method: string; args: unknown[] }> = [];
  const warnings: string[] = [];
  const record =
    (method: string, result: (...args: unknown[]) => unknown = () => ({ method })) =>
    async (...args: unknown[]) => {
      calls.push({ method, args });
      return result(...args);
    };
  const service = {
    acknowledgeNotice: record(
      "acknowledgeNotice",
      (audienceId, _ack, assertCurrent, ackOptions) => {
        (assertCurrent as () => void)();
        const after = options.noticeAfterAcknowledge;
        if (typeof after === "function")
          return (after as (ackOptions: unknown) => unknown)(ackOptions);
        return after ?? { audienceId, acknowledged: true };
      },
    ),
    createBot: record("createBot", options.createBot ?? (() => ({ id: "bot-created" }))),
    capabilityCatalog: record(
      "capabilityCatalog",
      () => options.catalog ?? { revision: "catalog" },
    ),
    getBotAccess: record("getBotAccess", () => ({ revision: "policy" })),
    modelSelection: record("modelSelection", () => ({ providerId: "p", modelId: "m" })),
    visionModelSelection: record("visionModelSelection", () => undefined),
    botWebSearchEnabled: record("botWebSearchEnabled", () => true),
    updateBotAccess: record(
      "updateBotAccess",
      options.updateBotAccess ?? (() => ({ revision: "next" })),
    ),
  };
  const starter = {
    startFromPreset: record(
      "startFromPreset",
      options.startFromPreset ??
        (() => ({ bot: { id: "bot-preset" }, created: true, introduced: false })),
    ),
    introduce: record("introduce", () => true),
  };
  const handlers = new Map<string, (event: FakeEvent, ...args: unknown[]) => unknown>();
  bindTrustedIpcHandlersForTest(
    BOT_IPC_GROUP,
    (channel, handler) => handlers.set(channel, handler),
    createBotAccessHandlers<FakeEvent>({
      service: service as unknown as BotAccessHandlerPorts<FakeEvent>["service"],
      desktopAudienceId: DESKTOP,
      documentOwner: (event) => {
        const document = event.document;
        if (!document)
          throw new Error("Bot access notice requires the active application document.");
        return { isDestroyed: () => document.destroyed };
      },
      starter: () => starter as unknown as ReturnType<BotAccessHandlerPorts<FakeEvent>["starter"]>,
      warn: (message) => warnings.push(message),
    }),
  );
  const liveEvent = (): FakeEvent => ({ document: { destroyed: false } });
  const invoke = (channel: string, ...args: unknown[]) => invokeFrom(liveEvent(), channel, ...args);
  const invokeFrom = (event: FakeEvent, channel: string, ...args: unknown[]) => {
    const handler = handlers.get(channel);
    assert.ok(handler, `${channel} is registered`);
    return Promise.resolve().then(() => handler(event, ...args));
  };
  const audiences = (method: string) =>
    calls.filter((call) => call.method === method).map((call) => call.args[0]);
  return { calls, warnings, invoke, invokeFrom, audiences };
}

test("Bot creation acts as the desktop audience and refuses a renderer-named audience", async () => {
  const { calls, invoke } = setup();
  assert.deepEqual(await invoke("bots:create", { bot: BOT_FIELDS, access: FULL_ACCESS }), {
    id: "bot-created",
  });
  assert.deepEqual(calls, [
    {
      method: "createBot",
      args: [{ audienceId: DESKTOP, bot: BOT_FIELDS, access: FULL_ACCESS, source: "new" }],
    },
  ]);

  calls.length = 0;
  for (const forged of [
    { bot: BOT_FIELDS, access: FULL_ACCESS, audienceId: "device:other" },
    { bot: { ...BOT_FIELDS, systemPrompt: "forged" }, access: FULL_ACCESS },
    { bot: BOT_FIELDS, access: FULL_ACCESS, chatId: "chat-forged" },
  ]) {
    await assert.rejects(invoke("bots:create", forged), Error, JSON.stringify(forged));
  }
  assert.deepEqual(calls, [], "malformed creation never reaches the Bot application service");
});

test("Bot creation failures cross IPC as renderer recovery guidance", async () => {
  const { invoke, warnings } = setup({
    createBot: () => {
      throw new BotRuntimeInventoryLeaseInvalidError();
    },
  });
  await assert.rejects(invoke("bots:create", { bot: BOT_FIELDS, access: FULL_ACCESS }), {
    message: BOT_CREATE_RETRY_MESSAGE,
  });
  assert.deepEqual(warnings, ["Bot creation failed."]);
});

test("the Bot editor reads catalog, access, and models as the desktop audience", async () => {
  const { calls, invoke, audiences } = setup();
  await invoke("bots:getCapabilityCatalog", undefined);
  await invoke("bots:getCapabilityCatalog", "bot-1");
  assert.deepEqual(
    calls.map((call) => call.args),
    [
      [DESKTOP, undefined],
      [DESKTOP, "bot-1"],
    ],
  );
  await assert.rejects(invoke("bots:getCapabilityCatalog", "../bot"), /bot id/u);

  calls.length = 0;
  assert.deepEqual(await invoke("bots:getBotAccess", "bot-1"), {
    access: { revision: "policy" },
    modelSelection: { providerId: "p", modelId: "m" },
    visionModelSelection: undefined,
    webSearchEnabled: true,
  });
  assert.deepEqual(audiences("modelSelection"), [DESKTOP]);
  assert.deepEqual(audiences("visionModelSelection"), [DESKTOP]);
  assert.deepEqual(audiences("getBotAccess"), ["bot-1"]);
});

test("Bot access updates are revisioned, desktop-owned, and exact", async () => {
  const { calls, invoke } = setup();
  const update = { botId: "bot-1", expectedRevision: "revision:policy:16", access: FULL_ACCESS };
  await invoke("bots:updateBotAccess", update);
  assert.deepEqual(calls, [
    { method: "updateBotAccess", args: [{ audienceId: DESKTOP, ...update }] },
  ]);

  calls.length = 0;
  await assert.rejects(
    invoke("bots:updateBotAccess", { ...update, audienceId: "device:other" }),
    /Invalid bot access update fields/u,
  );
  await assert.rejects(
    invoke("bots:updateBotAccess", { botId: "bot-1", access: FULL_ACCESS }),
    /bot revision/u,
  );
  assert.deepEqual(calls, []);
});

test("Bot access update conflicts become refresh guidance instead of raw service errors", async () => {
  const { invoke } = setup({
    updateBotAccess: () => {
      throw new BotCapabilityRevisionConflictError("revision:policy:17");
    },
  });
  await assert.rejects(
    invoke("bots:updateBotAccess", {
      botId: "bot-1",
      expectedRevision: "revision:policy:16",
      access: FULL_ACCESS,
    }),
    { message: "This Bot changed. Refresh it before trying again." },
  );
});

test("the desktop one-time notice is acknowledged only as the desktop audience", async () => {
  const { calls, invoke, invokeFrom, audiences } = setup();
  assert.deepEqual(await invoke("bots:acknowledgeAccessNotice", ACKNOWLEDGEMENT), {
    audienceId: DESKTOP,
    acknowledged: true,
  });
  assert.deepEqual(audiences("acknowledgeNotice"), [DESKTOP]);
  assert.deepEqual(calls[calls.length - 1]?.args[1], ACKNOWLEDGEMENT);

  calls.length = 0;
  for (const malformed of [
    { ...ACKNOWLEDGEMENT, confirmedForeground: false },
    { ...ACKNOWLEDGEMENT, version: "bot-full-access-v0" },
    { ...ACKNOWLEDGEMENT, audienceId: "device:other" },
  ]) {
    await assert.rejects(
      invoke("bots:acknowledgeAccessNotice", malformed),
      /notice acknowledgement/u,
    );
  }
  await assert.rejects(
    invokeFrom({ document: null }, "bots:acknowledgeAccessNotice", ACKNOWLEDGEMENT),
    /active application document/u,
  );
  assert.deepEqual(calls, []);

  // A document replaced before the store commits cannot complete the acknowledgement.
  await assert.rejects(
    invokeFrom({ document: { destroyed: true } }, "bots:acknowledgeAccessNotice", ACKNOWLEDGEMENT),
    /application changed before Bot access was confirmed/u,
  );
});

test("onboarding's first-Bot acceptance asks main to keep a review-first choice, for the desktop audience only", async () => {
  const { invoke, invokeFrom, calls } = setup();
  await invoke("bots:acceptFirstBotAccess", ACKNOWLEDGEMENT);
  const call = calls.find((entry) => entry.method === "acknowledgeNotice");
  assert.equal(call?.args[0], DESKTOP);
  assert.deepEqual(call?.args[3], { keepReviewFirst: true });
  await assert.rejects(
    invoke("bots:acceptFirstBotAccess", { ...ACKNOWLEDGEMENT, decision: "customize_first" }),
    /Invalid first Bot access/u,
  );
  await assert.rejects(
    invokeFrom({ document: { destroyed: true } }, "bots:acceptFirstBotAccess", ACKNOWLEDGEMENT),
    /changed before Bot access was confirmed/u,
  );
});

test("a template Bot made after a review-first choice starts with only a model, so it can still introduce itself", async () => {
  const mealPlanner = BOT_PRESETS.find((preset) => preset.id === "meal-planner")!;
  const { invoke, calls } = setup({
    // The store keeps the earlier review-first choice (keepReviewFirst).
    noticeAfterAcknowledge: {
      version: BOT_FULL_ACCESS_NOTICE_VERSION,
      requiresAcknowledgement: false,
      acceptedAt: "2026-12-01T00:00:00.000Z",
      acceptedDecision: "customize_first",
    },
    catalog: {
      revision: "bot_catalog_review",
      providers: [
        {
          id: "bc_provider_offline",
          label: "Offline",
          available: false,
          models: [{ id: "bc_model_offline", available: true }],
        },
        {
          id: "bc_provider_live",
          label: "Live",
          available: true,
          models: [
            { id: "bc_model_gone", available: false },
            { id: "bc_model_live", available: true },
          ],
        },
      ],
    },
  });
  assert.deepEqual(
    await invoke("bots:createFromPreset", {
      presetId: mealPlanner.id,
      version: mealPlanner.version,
    }),
    { bot: { id: "bot-preset" }, created: true },
  );
  assert.deepEqual(
    calls.map((call) => call.method),
    ["acknowledgeNotice", "capabilityCatalog", "startFromPreset", "introduce"],
  );
  assert.deepEqual(
    calls[0]?.args[3],
    { keepReviewFirst: true },
    "the review-first choice is never overwritten",
  );
  assert.deepEqual(calls[1]?.args[0], DESKTOP);
  assert.deepEqual(calls[2]?.args, [
    mealPlanner.id,
    {
      access: {
        accessMode: "custom",
        catalogRevision: "bot_catalog_review",
        custom: {
          providerId: "bc_provider_live",
          modelId: "bc_model_live",
          fileScopeIds: [],
          shellEnabled: false,
          connectionIds: [],
          skillIds: [],
          otherCapabilityIds: [],
        },
      },
      version: mealPlanner.version,
      introduce: false,
    },
  ]);
  assert.deepEqual(calls[3]?.args, ["bot-preset"]);

  // With no usable model there is nothing the Bot could run on: nothing is created.
  const noModel = setup({
    noticeAfterAcknowledge: {
      version: BOT_FULL_ACCESS_NOTICE_VERSION,
      requiresAcknowledgement: false,
      acceptedAt: "2026-12-01T00:00:00.000Z",
      acceptedDecision: "customize_first",
    },
    catalog: { revision: "bot_catalog_empty", providers: [] },
  });
  await assert.rejects(
    noModel.invoke("bots:createFromPreset", {
      presetId: mealPlanner.id,
      version: mealPlanner.version,
    }),
    /available provider and model/u,
  );
  assert.deepEqual(
    noModel.calls.map((call) => call.method),
    ["acknowledgeNotice", "capabilityCatalog"],
  );
});

test("a template Bot given Full access the person confirmed accepts the notice over a review-first choice, as New bot does", async () => {
  const mealPlanner = BOT_PRESETS.find((preset) => preset.id === "meal-planner")!;
  // The store's contract: keepReviewFirst leaves a review-first choice as it is;
  // without it, a Full acknowledgement replaces that choice.
  const reviewFirst = {
    version: BOT_FULL_ACCESS_NOTICE_VERSION,
    requiresAcknowledgement: false,
    acceptedAt: "2026-12-01T00:00:00.000Z",
    acceptedDecision: "customize_first",
  };
  const { invoke, calls } = setup({
    noticeAfterAcknowledge: (options: unknown) =>
      (options as { keepReviewFirst?: boolean } | undefined)?.keepReviewFirst
        ? reviewFirst
        : { ...reviewFirst, acceptedDecision: "continue_full" },
  });
  const explicitFull = {
    accessMode: "full" as const,
    catalogRevision: "bot_catalog_deadbeef",
    confirmedForeground: true,
  };
  assert.deepEqual(
    await invoke("bots:createFromPreset", {
      presetId: mealPlanner.id,
      version: mealPlanner.version,
      access: explicitFull,
    }),
    { bot: { id: "bot-preset" }, created: true },
  );
  assert.deepEqual(
    calls.map((call) => call.method),
    ["acknowledgeNotice", "startFromPreset", "introduce"],
  );
  assert.equal(calls[0]?.args[0], DESKTOP);
  assert.deepEqual(calls[0]?.args[1], ACKNOWLEDGEMENT);
  assert.equal(
    calls[0]?.args[3],
    undefined,
    "confirmed Full access replaces the review-first choice",
  );
  // The Bot keeps the Full access the person chose, under a notice that now admits it.
  assert.deepEqual(calls[1]?.args, [
    mealPlanner.id,
    { access: explicitFull, version: mealPlanner.version, introduce: false },
  ]);
  assert.deepEqual(calls[2]?.args, ["bot-preset"]);
});

test("template Bot creation acknowledges Full access for the active desktop document before starting and introducing", async () => {
  const mealPlanner = BOT_PRESETS.find((preset) => preset.id === "meal-planner")!;
  const { invoke, invokeFrom, calls } = setup();
  assert.deepEqual(
    await invoke("bots:createFromPreset", {
      presetId: mealPlanner.id,
      version: mealPlanner.version,
    }),
    { bot: { id: "bot-preset" }, created: true },
  );
  assert.deepEqual(
    calls.map((call) => call.method),
    ["acknowledgeNotice", "startFromPreset", "introduce"],
  );
  assert.equal(calls[0]?.args[0], DESKTOP);
  assert.deepEqual(calls[0]?.args[1], ACKNOWLEDGEMENT);
  assert.deepEqual(calls[0]?.args[3], { keepReviewFirst: true });
  assert.deepEqual(calls[1]?.args, [
    mealPlanner.id,
    { version: mealPlanner.version, introduce: false },
  ]);
  assert.deepEqual(calls[2]?.args, ["bot-preset"]);

  // Repeat/idempotent calls where the preset Bot already exists do not re-introduce it.
  const existingSetup = setup({
    startFromPreset: async () => ({ bot: { id: "bot-existing" }, created: false }),
  });
  await existingSetup.invoke("bots:createFromPreset", {
    presetId: mealPlanner.id,
    version: mealPlanner.version,
  });
  assert.deepEqual(
    existingSetup.calls.map((call) => call.method),
    ["acknowledgeNotice", "startFromPreset"],
  );

  // Stale template versions, unknown presets, malformed inputs, and destroyed documents never acknowledge or create.
  calls.length = 0;
  await assert.rejects(
    invoke("bots:createFromPreset", { presetId: mealPlanner.id, version: mealPlanner.version + 1 }),
    { message: BOT_TEMPLATE_STALE_MESSAGE },
  );
  await assert.rejects(
    invoke("bots:createFromPreset", { presetId: "unknown-preset", version: 1 }),
    /isn't available/u,
  );
  await assert.rejects(
    invoke("bots:createFromPreset", {
      presetId: mealPlanner.id,
      audienceId: "device:other",
    }),
    /Invalid starter Bot fields/u,
  );
  await assert.rejects(
    invokeFrom({ document: null }, "bots:createFromPreset", {
      presetId: mealPlanner.id,
      version: mealPlanner.version,
    }),
    /active application document/u,
  );
  assert.equal(calls.length, 0);

  await assert.rejects(
    invokeFrom({ document: { destroyed: true } }, "bots:createFromPreset", {
      presetId: mealPlanner.id,
      version: mealPlanner.version,
    }),
    /changed before Bot access was confirmed/u,
  );
  assert.deepEqual(
    calls.map((call) => call.method),
    ["acknowledgeNotice"],
    "a replaced document never starts or introduces the preset Bot",
  );
});

// Onboarding's Step 3 reads this Mac's notice to say what finishing keeps, and
// finishing accepts Full access only where no review-first choice stands.
// Wired to the real notice store, so the keepReviewFirst contract is the store's.
async function realNoticeHandlers(t: test.TestContext) {
  const root = await mkdtemp(join(tmpdir(), "aiden-bot-access-notice-"));
  t.after(() => rm(root, { recursive: true, force: true }));
  let timestamp = 10_000;
  const store = createBotCapabilityStore({
    root: () => root,
    leases: new BotCapabilityLeaseRegistry(),
    now: () => ++timestamp,
    mintRevision: (kind, sequence) => `revision:${kind}:${sequence}`,
    mintIncarnation: () => Buffer.alloc(32, 1).toString("base64url"),
  });
  await store.initialize();
  const handlers = new Map<string, (event: FakeEvent, ...args: unknown[]) => unknown>();
  bindTrustedIpcHandlersForTest(
    BOT_IPC_GROUP,
    (channel, handler) => handlers.set(channel, handler),
    createBotAccessHandlers<FakeEvent>({
      service: {
        noticeStatus: (audienceId: string) => store.noticeStatus(audienceId),
        acknowledgeNotice: (...args: Parameters<typeof store.acknowledgeNotice>) =>
          store.acknowledgeNotice(...args),
      } as unknown as BotAccessHandlerPorts<FakeEvent>["service"],
      desktopAudienceId: DESKTOP,
      documentOwner: () => ({ isDestroyed: () => false }),
      starter: () => {
        throw new Error("no Bot is started here");
      },
      warn: () => undefined,
    }),
  );
  const invoke = async (channel: string, ...args: unknown[]) =>
    handlers.get(channel)!({ document: { destroyed: false } }, ...args) as Promise<BotNoticeStatus>;
  return { store, invoke };
}

test("reopened onboarding reads a review-first choice and finishing keeps it instead of accepting Full access", async (t) => {
  const { store, invoke } = await realNoticeHandlers(t);
  await store.acknowledgeNotice(DESKTOP, { ...ACKNOWLEDGEMENT, decision: "customize_first" });

  const read = await invoke("bots:getAccessNotice");
  assert.equal(read.requiresAcknowledgement, false);
  assert.equal(read.acceptedDecision, "customize_first");

  const finished = await invoke("bots:acceptFirstBotAccess", ACKNOWLEDGEMENT);
  assert.equal(finished.acceptedDecision, "customize_first", "the answer says the choice was kept");
  assert.equal((await store.noticeStatus(DESKTOP)).acceptedDecision, "customize_first");
  await assert.rejects(
    invoke("bots:getAccessNotice", "device:other"),
    /Invalid Bot access notice request/u,
  );
});

test("onboarding with no Bot access decision reads an unanswered notice and finishing accepts Full access", async (t) => {
  const { store, invoke } = await realNoticeHandlers(t);

  const read = await invoke("bots:getAccessNotice");
  assert.equal(read.requiresAcknowledgement, true);
  assert.equal(read.acceptedDecision, undefined);

  const finished = await invoke("bots:acceptFirstBotAccess", ACKNOWLEDGEMENT);
  assert.equal(finished.acceptedDecision, "continue_full");
  assert.equal((await store.noticeStatus(DESKTOP)).acceptedDecision, "continue_full");
});
