import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { chmod, mkdtemp, readFile, rm, stat, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import {
  BOT_FULL_ACCESS_NOTICE_VERSION,
  type BotCapabilityCatalog,
  type BotCustomSelection,
} from "../../renderer/shared/bot-capabilities.js";
import {
  BotCapabilityNoticeRequiredError,
  BotCapabilityRevisionConflictError,
  BotCapabilityUnavailableError,
  emptyBotCapabilityState,
  isSafeBotCapabilityState,
  parseBotCapabilityState,
  type BotCapabilityState,
} from "./bot-capability-store-core.js";
import {
  bindBotCustomSelection,
  assertBoundBotCustomSelectionOpaqueIds,
  assertBoundBotProviderModelCurrent,
  BotCapabilityBindingDriftError,
  createBotCapabilityOpaqueIdMint,
  mintLegacyBotCapabilityOpaqueId,
  withBotCapabilityTombstones,
} from "./bot-capability-bindings.js";
import {
  buildBotCapabilityCatalogSnapshot,
  type BotCapabilityInventory,
} from "./bot-capability-catalog-core.js";
import { BotCapabilityLeaseRegistry } from "./bot-capability-lease.js";
import { createBotCapabilityStore } from "./bot-capability-store.js";
import { DataStore } from "./data-store.js";
import { BotRuntimeInventoryLeaseRegistry } from "./bot-runtime-inventory-lease.js";

const filename = "bot-capabilities.json";

const digest = (value: string) => createHash("sha256").update(value).digest("hex");
const opaqueKey = Buffer.alloc(32, 9);

function inventory(): BotCapabilityInventory {
  return {
    providers: [
      {
        sourceId: "private-provider",
        label: "Provider",
        available: true,
        connectionFingerprint: digest("provider"),
        models: [
          {
            sourceId: "private-model",
            label: "Model",
            available: true,
            modelFingerprint: digest("model"),
          },
          {
            sourceId: "private-model-next",
            label: "Model Next",
            available: true,
            supportsImages: true,
            modelFingerprint: digest("model-next"),
          },
        ],
      },
    ],
    fileScopes: [
      {
        sourceId: "private-full",
        label: "Full Mac",
        available: true,
        kind: "full_mac",
        scopeFingerprint: digest("full"),
      },
      {
        sourceId: "private-home",
        label: "Bot folder",
        available: true,
        kind: "bot_home",
        scopeFingerprint: digest("home"),
      },
    ],
    shell: { available: true, shellFingerprint: digest("shell") },
    connections: ["Mail", "Calendar"].map((label) => ({
      sourceId: `private-${label.toLowerCase()}`,
      label,
      available: true,
      connectionFingerprint: digest(`connection-${label}`),
      tools: [
        {
          name: `${label.toLowerCase()}_tool`,
          inputSchemaFingerprint: digest(`input-${label}`),
          outputSchemaFingerprint: digest(`output-${label}`),
          effect: "mutating" as const,
          effectFingerprint: digest(`effect-${label}`),
        },
      ],
    })),
    skills: ["Writing", "Review"].map((label) => ({
      sourceId: `private-${label.toLowerCase()}`,
      label,
      available: true,
      identityFingerprint: digest(`identity-${label}`),
      contentFingerprint: digest(`content-${label}`),
    })),
    otherCapabilities: [
      {
        kind: "web",
        label: "Web",
        available: true,
        capabilityFingerprint: digest("capability-web"),
      },
    ],
  };
}

function snapshotFor(source: BotCapabilityInventory = inventory()) {
  return buildBotCapabilityCatalogSnapshot({
    inventory: source,
    notice: { version: BOT_FULL_ACCESS_NOTICE_VERSION, requiresAcknowledgement: true },
    mintOpaqueId: createBotCapabilityOpaqueIdMint(opaqueKey),
  });
}

const snapshot = snapshotFor();
const catalogRevision = snapshot.catalog.revision;

function catalog(revision = catalogRevision): BotCapabilityCatalog {
  return { ...structuredClone(snapshot.catalog), revision };
}

function selection(overrides: Partial<BotCustomSelection> = {}): BotCustomSelection {
  return {
    providerId: snapshot.catalog.providers[0]!.id,
    modelId: snapshot.catalog.providers[0]!.models[0]!.id,
    fileScopeIds: [snapshot.catalog.fileScopes.find(({ kind }) => kind === "bot_home")!.id],
    shellEnabled: true,
    connectionIds: snapshot.catalog.connections.map(({ id }) => id),
    skillIds: snapshot.catalog.skills.map(({ id }) => id),
    otherCapabilityIds: snapshot.catalog.otherCapabilities.map(({ id }) => id),
    ...overrides,
  };
}

function binding(custom: BotCustomSelection) {
  return bindBotCustomSelection({ selection: custom, catalogRevision, snapshot });
}

function selectionForModel(index: number): BotCustomSelection {
  return selection({ modelId: snapshot.catalog.providers[0]!.models[index]!.id });
}

function modelBinding(index: number) {
  return binding(selectionForModel(index)).provider;
}

async function temporaryRoot(t: test.TestContext): Promise<string> {
  const root = await mkdtemp(join(tmpdir(), "aiden-bot-capabilities-"));
  t.after(() => rm(root, { recursive: true, force: true }));
  return root;
}

function storeAt(root: string, leases = new BotCapabilityLeaseRegistry()) {
  let timestamp = 10_000;
  let incarnation = 0;
  return {
    leases,
    store: createBotCapabilityStore({
      root: () => root,
      leases,
      now: () => ++timestamp,
      mintRevision: (kind, sequence) => `revision:${kind}:${sequence}`,
      mintIncarnation: () => Buffer.alloc(32, ++incarnation).toString("base64url"),
    }),
  };
}

function stagedCapabilityPersistence(root: string) {
  let armed = false;
  let entered!: () => void;
  let release!: () => void;
  let enteredPromise = Promise.resolve();
  let releasePromise = Promise.resolve();
  const persistence = new DataStore<BotCapabilityState>(
    filename,
    emptyBotCapabilityState(),
    () => root,
    {
      maxBytes: 8 * 1024 * 1024,
      fileMode: 0o600,
      normalize: (value) => {
        try {
          return parseBotCapabilityState(value);
        } catch {
          return emptyBotCapabilityState();
        }
      },
      isSafe: isSafeBotCapabilityState,
      rejectCorruptWrite: true,
      rejectUnsafeWrite: true,
      rejectExternalChanges: true,
      beforeProtectedPublish: async () => {
        if (!armed) return;
        armed = false;
        entered();
        await releasePromise;
      },
    },
  );
  return {
    persistence,
    arm() {
      armed = true;
      enteredPromise = new Promise<void>((resolve) => {
        entered = resolve;
      });
      releasePromise = new Promise<void>((resolve) => {
        release = resolve;
      });
      return {
        entered: enteredPromise,
        release: () => release(),
      };
    },
  };
}

const acknowledgement = (decision: "continue_full" | "customize_first" = "continue_full") => ({
  version: BOT_FULL_ACCESS_NOTICE_VERSION,
  decision,
  confirmedForeground: true as const,
});

test("durable policy and per-device notice state survive restart with private 0600 semantics", async (t) => {
  const root = await temporaryRoot(t);
  const first = storeAt(root);
  await first.store.initialize();
  assert.equal((await stat(join(root, filename))).mode & 0o777, 0o600);

  const policy = await first.store.createBotPolicy({
    botId: "bot:one",
    catalog: catalog(),
    access: { accessMode: "full", catalogRevision, confirmedForeground: true },
  });
  assert.equal(policy.accessMode, "full");
  await first.store.acknowledgeNotice("device:a", acknowledgement());
  assert.equal((await first.store.noticeStatus("device:a")).requiresAcknowledgement, false);
  assert.equal((await first.store.noticeStatus("device:b")).requiresAcknowledgement, true);

  await chmod(join(root, filename), 0o644);
  const restarted = storeAt(root);
  await restarted.store.initialize();
  assert.equal((await stat(join(root, filename))).mode & 0o777, 0o600);
  assert.equal((await restarted.store.getBotPolicy("bot:one")).accessMode, "full");
  assert.equal((await restarted.store.noticeStatus("device:a")).requiresAcknowledgement, false);
  assert.equal((await restarted.store.noticeStatus("device:b")).requiresAcknowledgement, true);
  await assert.rejects(
    restarted.store.admit({ audienceId: "device:b", botId: "bot:one" }),
    BotCapabilityNoticeRequiredError,
  );
  const admission = await restarted.store.admit({ audienceId: "device:a", botId: "bot:one" });
  admission.lease.assertCurrent();

  const disk = await readFile(join(root, filename), "utf8");
  assert.doesNotMatch(disk, /fingerprint|credential|\/Users\//u);
});

test("Full model authority persists, revisions, and durably rebases only the canonical chat", async (t) => {
  const root = await temporaryRoot(t);
  const first = storeAt(root);
  await first.store.initialize();
  const initialSelection = selectionForModel(0);
  const initial = await first.store.createBotPolicy({
    botId: "bot:model-owner",
    catalog: catalog(),
    access: {
      accessMode: "full",
      catalogRevision,
      confirmedForeground: true,
      providerId: initialSelection.providerId,
      modelId: initialSelection.modelId,
    },
    modelBinding: modelBinding(0),
  });
  const mailId = snapshot.catalog.connections[0]!.id;
  const writingId = snapshot.catalog.skills[0]!.id;
  const reduced = selectionForModel(0);
  reduced.shellEnabled = false;
  reduced.connectionIds = [mailId];
  reduced.skillIds = [writingId];
  reduced.otherCapabilityIds = [];
  const canonical = await first.store.createChatPolicy({
    chatId: "chat:canonical",
    botId: initial.botId,
    expectedBotPolicyRevision: initial.revision,
    catalog: catalog(),
    custom: reduced,
  });
  const legacy = await first.store.createChatPolicy({
    chatId: "chat:legacy",
    botId: initial.botId,
    expectedBotPolicyRevision: initial.revision,
    catalog: catalog(),
    custom: reduced,
  });
  const legacyBefore = await first.store.getChatPolicy(legacy.chatId);
  const nextSelection = selectionForModel(1);

  const updated = await first.store.updateBotPolicy({
    botId: initial.botId,
    expectedRevision: initial.revision,
    catalog: catalog(),
    access: {
      accessMode: "full",
      catalogRevision,
      confirmedForeground: true,
      providerId: nextSelection.providerId,
      modelId: nextSelection.modelId,
    },
    modelBinding: modelBinding(1),
    canonicalChatId: canonical.chatId,
  });
  assert.notEqual(updated.revision, initial.revision);
  assert.notEqual(updated.policyEpoch, initial.policyEpoch);
  await assert.rejects(
    first.store.updateBotPolicy({
      botId: initial.botId,
      expectedRevision: initial.revision,
      catalog: catalog(),
      access: {
        accessMode: "full",
        catalogRevision,
        confirmedForeground: true,
        providerId: initialSelection.providerId,
        modelId: initialSelection.modelId,
      },
      modelBinding: modelBinding(0),
      canonicalChatId: canonical.chatId,
    }),
    BotCapabilityRevisionConflictError,
  );

  const restarted = storeAt(root);
  await restarted.store.initialize();
  assert.deepEqual((await restarted.store.getBotModelAuthority(initial.botId))?.selection, {
    providerId: nextSelection.providerId,
    modelId: nextSelection.modelId,
  });
  const canonicalAfter = await restarted.store.getChatPolicy(canonical.chatId);
  assert.equal(canonicalAfter.mode, "custom");
  if (canonicalAfter.mode !== "custom") assert.fail("expected canonical Custom chat");
  assert.equal(canonicalAfter.custom.providerId, nextSelection.providerId);
  assert.equal(canonicalAfter.custom.modelId, nextSelection.modelId);
  assert.equal(canonicalAfter.custom.shellEnabled, false);
  assert.deepEqual(canonicalAfter.custom.connectionIds, [mailId]);
  assert.deepEqual(canonicalAfter.custom.skillIds, [writingId]);
  assert.deepEqual(canonicalAfter.custom.otherCapabilityIds, []);
  assert.notEqual(canonicalAfter.revision, canonical.revision);
  const legacyAfter = await restarted.store.getChatPolicy(legacy.chatId);
  assert.equal(legacyAfter.mode, "custom");
  assert.equal(legacyAfter.revision, legacyBefore.revision);
  assert.equal(legacyAfter.botPolicyRevision, updated.revision);
  if (legacyAfter.mode !== "custom" || legacyBefore.mode !== "custom") {
    assert.fail("expected legacy Custom chat");
  }
  assert.deepEqual(legacyAfter.custom, legacyBefore.custom);
});

test("staged DataStore publication rechecks inventory leases for Bot and chat policies", async (t) => {
  const root = await temporaryRoot(t);
  const staged = stagedCapabilityPersistence(root);
  let timestamp = 20_000;
  let incarnation = 0;
  const store = createBotCapabilityStore({
    persistence: staged.persistence,
    leases: new BotCapabilityLeaseRegistry(),
    now: () => ++timestamp,
    mintRevision: (kind, sequence) => `revision:${kind}:${sequence}`,
    mintIncarnation: () => Buffer.alloc(32, ++incarnation).toString("base64url"),
  });
  await store.initialize();

  const botInventory = new BotRuntimeInventoryLeaseRegistry();
  const botLease = botInventory.acquire();
  const botPublish = staged.arm();
  const botPolicy = store.createBotPolicy({
    botId: "bot:staged",
    catalog: catalog(),
    access: { accessMode: "full", catalogRevision, confirmedForeground: true },
    assertCurrent: botLease.assertCurrent,
  });
  await botPublish.entered;
  botInventory.invalidate("provider_configuration");
  botPublish.release();

  await assert.rejects(botPolicy, /capabilities changed/u);
  await assert.rejects(store.getBotPolicy("bot:staged"), BotCapabilityUnavailableError);
  assert.deepEqual(
    parseBotCapabilityState(JSON.parse(await readFile(join(root, filename), "utf8"))).policies,
    [],
  );

  const committed = await store.createBotPolicy({
    botId: "bot:staged",
    catalog: catalog(),
    access: { accessMode: "full", catalogRevision, confirmedForeground: true },
  });
  const chatInventory = new BotRuntimeInventoryLeaseRegistry();
  const chatLease = chatInventory.acquire();
  const chatPublish = staged.arm();
  const chatPolicy = store.createChatPolicy({
    chatId: "chat:staged",
    botId: "bot:staged",
    expectedBotPolicyRevision: committed.revision,
    catalog: catalog(),
    assertCurrent: chatLease.assertCurrent,
  });
  await chatPublish.entered;
  chatInventory.invalidate("mcp_configuration");
  chatPublish.release();

  await assert.rejects(chatPolicy, /capabilities changed/u);
  await assert.rejects(store.getChatPolicy("chat:staged"), BotCapabilityUnavailableError);
  const durable = parseBotCapabilityState(JSON.parse(await readFile(join(root, filename), "utf8")));
  assert.deepEqual(
    durable.policies.map(({ botId }) => botId),
    ["bot:staged"],
  );
  assert.deepEqual(durable.chats, []);
});

test("companion replacement fences an active Bot lease before durable publication", async (t) => {
  const root = await temporaryRoot(t);
  const staged = stagedCapabilityPersistence(root);
  let timestamp = 25_000;
  let incarnation = 0;
  const leases = new BotCapabilityLeaseRegistry();
  const store = createBotCapabilityStore({
    persistence: staged.persistence,
    leases,
    now: () => ++timestamp,
    mintRevision: (kind, sequence) => `revision:${kind}:${sequence}`,
    mintIncarnation: () => Buffer.alloc(32, ++incarnation).toString("base64url"),
  });
  await store.initialize();
  await store.acknowledgeNotice("device:a", acknowledgement());
  const primary = selectionForModel(0);
  const companionModel = snapshot.catalog.providers[0]!.models.find(
    ({ supportsImages }) => supportsImages,
  )!;
  const companion = selection({ modelId: companionModel.id });
  const policy = await store.createBotPolicy({
    botId: "bot:vision-fence",
    catalog: catalog(),
    access: {
      accessMode: "full",
      catalogRevision,
      confirmedForeground: true,
      providerId: primary.providerId,
      modelId: primary.modelId,
      visionModel: {
        providerId: companion.providerId,
        modelId: companion.modelId,
      },
    },
    modelBinding: modelBinding(0),
    visionModelBinding: binding(companion).provider,
  });
  await store.createChatPolicy({
    chatId: "chat:vision-fence",
    botId: policy.botId,
    expectedBotPolicyRevision: policy.revision,
    catalog: catalog(),
  });
  const admitted = await store.admit({
    audienceId: "device:a",
    botId: policy.botId,
    chatId: "chat:vision-fence",
    snapshot,
  });

  const publication = staged.arm();
  const update = store.updateBotPolicy({
    botId: policy.botId,
    expectedRevision: policy.revision,
    catalog: catalog(),
    access: {
      accessMode: "full",
      catalogRevision,
      confirmedForeground: true,
      visionModel: null,
    },
  });
  await publication.entered;
  assert.equal(admitted.lease.signal.aborted, true);
  assert.throws(() => admitted.lease.assertCurrent(), /access changed/u);
  publication.release();
  await update;
});

test("Web Search authority changes fence an active Bot lease before durable publication", async (t) => {
  const root = await temporaryRoot(t);
  const staged = stagedCapabilityPersistence(root);
  let timestamp = 30_000;
  let incarnation = 0;
  const leases = new BotCapabilityLeaseRegistry();
  const store = createBotCapabilityStore({
    persistence: staged.persistence,
    leases,
    now: () => ++timestamp,
    mintRevision: (kind, sequence) => `revision:${kind}:${sequence}`,
    mintIncarnation: () => Buffer.alloc(32, ++incarnation).toString("base64url"),
  });
  await store.initialize();
  await store.acknowledgeNotice("device:a", acknowledgement());
  const policy = await store.createBotPolicy({
    botId: "bot:web-fence",
    catalog: catalog(),
    access: { accessMode: "full", catalogRevision, confirmedForeground: true },
  });
  // Omission never grants network access.
  assert.equal(await store.getBotWebSearchEnabled(policy.botId), false);
  await store.createChatPolicy({
    chatId: "chat:web-fence",
    botId: policy.botId,
    expectedBotPolicyRevision: policy.revision,
    catalog: catalog(),
  });
  const admitted = await store.admit({
    audienceId: "device:a",
    botId: policy.botId,
    chatId: "chat:web-fence",
    snapshot,
  });

  const publication = staged.arm();
  const update = store.updateBotPolicy({
    botId: policy.botId,
    expectedRevision: policy.revision,
    catalog: catalog(),
    access: {
      accessMode: "full",
      catalogRevision,
      confirmedForeground: true,
      webSearchEnabled: true,
    },
  });
  await publication.entered;
  assert.equal(admitted.lease.signal.aborted, true);
  assert.throws(() => admitted.lease.assertCurrent(), /access changed/u);
  publication.release();
  const enabled = await update;
  assert.equal(await store.getBotWebSearchEnabled(policy.botId), true);

  const reAdmitted = await store.admit({
    audienceId: "device:a",
    botId: policy.botId,
    chatId: "chat:web-fence",
    snapshot,
  });
  const revocationPublication = staged.arm();
  const revocation = store.updateBotPolicy({
    botId: policy.botId,
    expectedRevision: enabled.revision,
    catalog: catalog(),
    access: {
      accessMode: "full",
      catalogRevision,
      confirmedForeground: true,
      webSearchEnabled: false,
    },
  });
  await revocationPublication.entered;
  assert.equal(reAdmitted.lease.signal.aborted, true);
  assert.throws(() => reAdmitted.lease.assertCurrent(), /access changed/u);
  revocationPublication.release();
  await revocation;
  assert.equal(await store.getBotWebSearchEnabled(policy.botId), false);
});

test("Custom bindings survive restart, stay out of public views, and gate drift before leasing", async (t) => {
  const root = await temporaryRoot(t);
  const first = storeAt(root);
  await first.store.initialize();
  await first.store.acknowledgeNotice("device:a", acknowledgement());
  const custom = selection();
  const view = await first.store.createBotPolicy({
    botId: "bot:one",
    catalog: catalog(),
    access: { accessMode: "custom", catalogRevision, custom },
    binding: binding(custom),
  });
  assert.doesNotMatch(JSON.stringify(view), /binding|sourceId|fingerprint|private-/iu);
  const privateClone = await first.store.getBotBinding("bot:one");
  assert.ok(privateClone);
  privateClone.provider.sourceProviderId = "mutated-return-value";
  const privateCloneAgain = await first.store.getBotBinding("bot:one");
  assert.equal(privateCloneAgain?.provider.sourceProviderId, "private-provider");
  assert.notStrictEqual(privateClone, privateCloneAgain);

  const persisted = await readFile(join(root, filename), "utf8");
  assert.match(persisted, /"binding"/u);
  assert.match(persisted, /"sourceProviderId":\s*"private-provider"/u);
  assert.equal((await stat(join(root, filename))).mode & 0o777, 0o600);

  const restarted = storeAt(root);
  await restarted.store.initialize();
  assert.doesNotMatch(
    JSON.stringify(await restarted.store.getBotPolicy("bot:one")),
    /binding|sourceId|fingerprint|private-/iu,
  );
  await assert.rejects(
    restarted.store.admit({ audienceId: "device:a", botId: "bot:one" }),
    /bindings are required/u,
  );
  const admission = await restarted.store.admit({
    audienceId: "device:a",
    botId: "bot:one",
    snapshot,
  });
  admission.lease.assertCurrent();
  admission.lease.release();

  const changedInventory = inventory();
  changedInventory.skills[0]!.contentFingerprint = digest("changed-skill-content");
  const drifted = snapshotFor(changedInventory);
  await assert.rejects(
    restarted.store.admit({
      audienceId: "device:a",
      botId: "bot:one",
      snapshot: drifted,
    }),
    BotCapabilityBindingDriftError,
  );
  assert.equal(restarted.leases.activeCount("bot:one"), 0);
});

test("missing, future, or corrupt persisted Custom bindings are preserved and fail closed", async (t) => {
  type TestDocument = {
    policies: Array<{ binding?: Record<string, unknown> }>;
  };
  const cases: Array<{
    name: string;
    mutate(document: TestDocument): void;
  }> = [
    {
      name: "missing binding",
      mutate(document) {
        delete document.policies[0]!.binding;
      },
    },
    {
      name: "future binding",
      mutate(document) {
        document.policies[0]!.binding!.version = 99;
      },
    },
    {
      name: "corrupt binding fingerprint",
      mutate(document) {
        const provider = document.policies[0]!.binding!.provider as Record<string, unknown>;
        provider.connectionFingerprint = "0".repeat(64);
      },
    },
  ];

  for (const fixture of cases) {
    await t.test(fixture.name, async (child) => {
      const root = await temporaryRoot(child);
      const first = storeAt(root);
      await first.store.initialize();
      const custom = selection();
      await first.store.createBotPolicy({
        botId: "bot:one",
        catalog: catalog(),
        access: { accessMode: "custom", catalogRevision, custom },
        binding: binding(custom),
      });
      const path = join(root, filename);
      const document = JSON.parse(await readFile(path, "utf8")) as TestDocument;
      fixture.mutate(document);
      const unsafeContents = JSON.stringify(document);
      await writeFile(path, unsafeContents, "utf8");

      const restarted = storeAt(root);
      await assert.rejects(restarted.store.initialize(), BotCapabilityUnavailableError);
      assert.equal(await readFile(path, "utf8"), unsafeContents);
    });
  }
});

test("corrupt, old, future, and sequence-rollback documents remain preserved and fail closed", async (t) => {
  const cases: Array<{ name: string; contents: string }> = [
    { name: "corrupt", contents: "{not-json" },
    {
      name: "old",
      contents: JSON.stringify({ version: 1, sequence: 0, policies: [], chats: [], notices: [] }),
    },
    {
      name: "future",
      contents: JSON.stringify({ version: 99, sequence: 0, policies: [], chats: [], notices: [] }),
    },
    {
      name: "rollback",
      contents: JSON.stringify({
        version: 3,
        sequence: 0,
        policies: [
          {
            botId: "bot:one",
            accessMode: "full",
            catalogRevision,
            policyEpoch: 1,
            revision: "revision:policy:1",
            revisionSequence: 1,
            createdAt: 1,
            updatedAt: 1,
          },
        ],
        chats: [],
        notices: [],
      }),
    },
  ];
  for (const fixture of cases) {
    await t.test(fixture.name, async () => {
      const root = await temporaryRoot(t);
      const path = join(root, filename);
      await writeFile(path, fixture.contents, "utf8");
      const { store } = storeAt(root);
      await assert.rejects(store.initialize(), BotCapabilityUnavailableError);
      assert.equal(await readFile(path, "utf8"), fixture.contents);
    });
  }
});

test("optimistic revisions reject stale edits and narrowing fences active work immediately", async (t) => {
  const root = await temporaryRoot(t);
  const { store } = storeAt(root);
  await store.initialize();
  await store.acknowledgeNotice("device:a", acknowledgement());
  const full = await store.createBotPolicy({
    botId: "bot:one",
    catalog: catalog(),
    access: { accessMode: "full", catalogRevision, confirmedForeground: true },
  });
  const inheritedChat = await store.createChatPolicy({
    chatId: "chat:one",
    botId: "bot:one",
    expectedBotPolicyRevision: full.revision,
    catalog: catalog(),
  });
  const running = await store.admit({
    audienceId: "device:a",
    botId: "bot:one",
    chatId: "chat:one",
  });

  const mailId = snapshot.catalog.connections[0]!.id;
  const customSelection = selection({ shellEnabled: false, connectionIds: [mailId] });
  const custom = await store.updateBotPolicy({
    botId: "bot:one",
    expectedRevision: full.revision,
    catalog: catalog(),
    access: {
      accessMode: "custom",
      catalogRevision,
      custom: customSelection,
    },
    binding: binding(customSelection),
  });
  assert.equal(running.lease.signal.aborted, true);
  assert.throws(() => running.lease.assertCurrent(), /access changed/u);
  assert.notEqual(custom.policyEpoch, full.policyEpoch);
  await assert.rejects(
    store.updateBotPolicy({
      botId: "bot:one",
      expectedRevision: full.revision,
      catalog: catalog(),
      access: { accessMode: "full", catalogRevision, confirmedForeground: true },
    }),
    BotCapabilityRevisionConflictError,
  );

  const beforeWiden = await store.admit({
    audienceId: "device:a",
    botId: "bot:one",
    chatId: "chat:one",
    snapshot,
  });
  assert.ok(beforeWiden.effectiveCustom);
  const widened = await store.updateBotPolicy({
    botId: "bot:one",
    expectedRevision: custom.revision,
    catalog: catalog(),
    access: { accessMode: "full", catalogRevision, confirmedForeground: true },
  });
  assert.equal(widened.accessMode, "full");
  assert.equal(beforeWiden.lease.signal.aborted, false);
  beforeWiden.lease.assertCurrent();

  const reduced = selection({ shellEnabled: false, connectionIds: [] });
  const customChat = await store.updateChatPolicy({
    chatId: "chat:one",
    expectedRevision: inheritedChat.revision,
    catalog: catalog(),
    access: {
      mode: "custom",
      catalogRevision,
      expectedBotPolicyRevision: widened.revision,
      custom: selection(),
    },
  });
  const chatRunning = await store.admit({
    audienceId: "device:a",
    botId: "bot:one",
    chatId: "chat:one",
    snapshot,
  });
  await store.updateChatPolicy({
    chatId: "chat:one",
    expectedRevision: customChat.revision,
    catalog: catalog(),
    access: {
      mode: "custom",
      catalogRevision,
      expectedBotPolicyRevision: widened.revision,
      custom: reduced,
    },
  });
  assert.equal(chatRunning.lease.signal.aborted, true);
});

test("the public chat lifecycle fence invalidates an acquired lease synchronously", async (t) => {
  const root = await temporaryRoot(t);
  const { store } = storeAt(root);
  await store.initialize();
  await store.acknowledgeNotice("device:a", acknowledgement());
  const bot = await store.createBotPolicy({
    botId: "bot:one",
    catalog: catalog(),
    access: { accessMode: "full", catalogRevision, confirmedForeground: true },
  });
  await store.createChatPolicy({
    chatId: "chat:one",
    botId: "bot:one",
    expectedBotPolicyRevision: bot.revision,
    catalog: catalog(),
  });
  const admission = await store.admit({
    audienceId: "device:a",
    botId: "bot:one",
    chatId: "chat:one",
  });

  store.invalidateChatAuthority("bot:one", "chat:one");
  assert.equal(admission.lease.signal.aborted, true);
  assert.throws(() => admission.lease.assertCurrent(), /access changed/u);
});

test("Bot delete fences live leases and stays erased across restart", async (t) => {
  const root = await temporaryRoot(t);
  const first = storeAt(root);
  await first.store.initialize();
  await first.store.acknowledgeNotice("device:a", acknowledgement());
  const policy = await first.store.createBotPolicy({
    botId: "bot:one",
    catalog: catalog(),
    access: { accessMode: "full", catalogRevision, confirmedForeground: true },
  });
  await first.store.createChatPolicy({
    chatId: "chat:one",
    botId: "bot:one",
    expectedBotPolicyRevision: policy.revision,
    catalog: catalog(),
  });
  const running = await first.store.admit({ audienceId: "device:a", botId: "bot:one" });

  assert.equal(await first.store.deleteBotAuthority("bot:one"), true);
  assert.equal(running.lease.signal.aborted, true);
  await assert.rejects(first.store.admit({ audienceId: "device:a", botId: "bot:one" }));
  assert.equal(await first.store.deleteBotAuthority("bot:one"), false);

  const restarted = storeAt(root);
  await restarted.store.initialize();
  await assert.rejects(restarted.store.getBotPolicy("bot:one"), BotCapabilityUnavailableError);
  await assert.rejects(restarted.store.getChatPolicy("chat:one"), BotCapabilityUnavailableError);
  assert.deepEqual((await restarted.store.auditBotInventory([])).orphanedBotIds, []);
});

test("accepting Full access while keeping a review-first choice never overwrites it", async (t) => {
  const root = await temporaryRoot(t);
  const { store } = storeAt(root);
  await store.initialize();
  // No decision yet: it accepts Full access.
  const accepted = await store.acknowledgeNotice("device:new", acknowledgement(), undefined, {
    keepReviewFirst: true,
  });
  assert.equal(accepted.acceptedDecision, "continue_full");
  // A review-first choice stands, however often Full access is asked for.
  await store.acknowledgeNotice("device:careful", acknowledgement("customize_first"));
  const kept = await store.acknowledgeNotice("device:careful", acknowledgement(), undefined, {
    keepReviewFirst: true,
  });
  assert.equal(kept.acceptedDecision, "customize_first");
  assert.equal((await store.noticeStatus("device:careful")).acceptedDecision, "customize_first");
  // Without the option, the person's own explicit acceptance still widens it.
  const widened = await store.acknowledgeNotice("device:careful", acknowledgement());
  assert.equal(widened.acceptedDecision, "continue_full");
});

test("device notice revocation is isolated and survives restart", async (t) => {
  const root = await temporaryRoot(t);
  const { store } = storeAt(root);
  await store.initialize();
  const full = await store.createBotPolicy({
    botId: "bot:one",
    catalog: catalog(),
    access: { accessMode: "full", catalogRevision, confirmedForeground: true },
  });
  await store.acknowledgeNotice("device:a", acknowledgement());
  await store.acknowledgeNotice("device:b", acknowledgement("customize_first"));
  await assert.rejects(
    store.admit({ audienceId: "device:b", botId: "bot:one" }),
    BotCapabilityNoticeRequiredError,
  );
  const custom = selection({ shellEnabled: false });
  await store.updateBotPolicy({
    botId: "bot:one",
    expectedRevision: full.revision,
    catalog: catalog(),
    access: { accessMode: "custom", catalogRevision, custom },
    binding: binding(custom),
  });
  const phoneA = await store.admit({
    audienceId: "device:a",
    botId: "bot:one",
    snapshot,
  });
  const phoneB = await store.admit({
    audienceId: "device:b",
    botId: "bot:one",
    snapshot,
  });
  assert.equal(await store.revokeNoticeAudience("device:a"), true);
  assert.equal(phoneA.lease.signal.aborted, true);
  assert.equal(phoneB.lease.signal.aborted, false);
  assert.equal((await store.noticeStatus("device:a")).requiresAcknowledgement, true);
  assert.equal((await store.noticeStatus("device:b")).requiresAcknowledgement, false);

  const restarted = storeAt(root);
  await restarted.store.initialize();
  assert.equal((await restarted.store.noticeStatus("device:a")).requiresAcknowledgement, true);
  assert.equal((await restarted.store.noticeStatus("device:b")).requiresAcknowledgement, false);
});

test("create compensation refuses committed identity and cannot remove another Bot", async (t) => {
  const root = await temporaryRoot(t);
  const { store } = storeAt(root);
  await store.initialize();
  await store.acknowledgeNotice("device:a", acknowledgement());
  const first = await store.createBotPolicy({
    botId: "bot:first",
    catalog: catalog(),
    access: { accessMode: "full", catalogRevision, confirmedForeground: true },
  });
  await store.createChatPolicy({
    chatId: "chat:first",
    botId: "bot:first",
    expectedBotPolicyRevision: first.revision,
    catalog: catalog(),
  });
  await store.createBotPolicy({
    botId: "bot:second",
    catalog: catalog(),
    access: { accessMode: "full", catalogRevision, confirmedForeground: true },
  });
  const running = await store.admit({
    audienceId: "device:a",
    botId: "bot:first",
    chatId: "chat:first",
  });

  assert.equal(
    await store.rollbackUncommittedBotPolicy({
      botId: "bot:missing",
      identityCommitted: false,
    }),
    false,
  );
  await assert.rejects(
    store.rollbackUncommittedBotPolicy({
      botId: "bot:first",
      identityCommitted: true,
    } as unknown as { botId: string; identityCommitted: false }),
    /committed Bot identity/u,
  );
  assert.equal((await store.getBotPolicy("bot:first")).botId, "bot:first");
  assert.equal(
    await store.rollbackUncommittedBotPolicy({
      botId: "bot:first",
      identityCommitted: false,
    }),
    true,
  );
  assert.equal(running.lease.signal.aborted, true);
  await assert.rejects(store.getBotPolicy("bot:first"), BotCapabilityUnavailableError);
  assert.equal((await store.getBotPolicy("bot:second")).botId, "bot:second");
  await assert.rejects(store.getChatPolicy("chat:first"), BotCapabilityUnavailableError);
});

/**
 * The same catalog as `inventory()` except for the first model's fingerprint,
 * as a Bot bound before descriptive metadata stopped feeding that fingerprint.
 */
function staleModelSnapshot() {
  const stale = inventory();
  stale.providers[0]!.models[0]!.modelFingerprint = digest("model-with-old-context-window");
  return snapshotFor(stale);
}

function firstModelSelection(source: ReturnType<typeof snapshotFor>): BotCustomSelection {
  const provider = source.resources.providers[0]!;
  return {
    providerId: provider.option.id,
    modelId: provider.models.find(({ sourceId }) => sourceId === "private-model")!.option.id,
    fileScopeIds: [source.catalog.fileScopes.find(({ kind }) => kind === "bot_home")!.id],
    shellEnabled: false,
    connectionIds: [],
    skillIds: [],
    otherCapabilityIds: [],
  };
}

async function createStaleFullBot(store: ReturnType<typeof storeAt>["store"], botId: string) {
  const stale = staleModelSnapshot();
  const chosen = firstModelSelection(stale);
  const view = await store.createBotPolicy({
    botId,
    catalog: stale.catalog,
    access: {
      accessMode: "full",
      catalogRevision: stale.catalog.revision,
      confirmedForeground: true,
      providerId: chosen.providerId,
      modelId: chosen.modelId,
    },
    modelBinding: bindBotCustomSelection({
      selection: chosen,
      catalogRevision: stale.catalog.revision,
      snapshot: stale,
    }).provider,
  });
  return { stale, chosen, view };
}

test("a stale model fingerprint is repaired at admission without widening or fencing authority", async (t) => {
  const root = await temporaryRoot(t);
  const first = storeAt(root);
  await first.store.initialize();
  await first.store.acknowledgeNotice("device:a", acknowledgement());
  const { stale, chosen, view } = await createStaleFullBot(first.store, "bot:chief");
  const reduced = await first.store.createChatPolicy({
    chatId: "chat:reduced",
    botId: "bot:chief",
    expectedBotPolicyRevision: view.revision,
    catalog: stale.catalog,
    custom: chosen,
  });
  // Public ids are identity-stable; only the private model fingerprint moved.
  const current = firstModelSelection(snapshot);
  assert.deepEqual(current, chosen);
  assert.throws(
    () =>
      assertBoundBotProviderModelCurrent(
        bindBotCustomSelection({
          selection: chosen,
          catalogRevision: stale.catalog.revision,
          snapshot: stale,
        }).provider,
        snapshot,
      ),
    BotCapabilityBindingDriftError,
  );

  const admission = await first.store.admit({
    audienceId: "device:a",
    botId: "bot:chief",
    chatId: reduced.chatId,
    snapshot,
  });
  admission.lease.assertCurrent();
  assert.equal(`epoch:${admission.policy.policyEpoch}`, view.policyEpoch);
  assert.equal(admission.modelAuthority?.binding.sourceModelId, "private-model");
  assert.equal(admission.effectiveCustom?.modelId, current.modelId);
  admission.lease.release();

  const restarted = storeAt(root);
  await restarted.store.initialize();
  assert.deepEqual((await restarted.store.getBotModelAuthority("bot:chief"))?.selection, {
    providerId: current.providerId,
    modelId: current.modelId,
  });
  const chatAfter = await restarted.store.getChatPolicy(reduced.chatId);
  if (chatAfter.mode !== "custom") assert.fail("expected the Custom chat reduction to survive");
  assert.equal(chatAfter.custom.modelId, current.modelId);
  const again = await restarted.store.admit({
    audienceId: "device:a",
    botId: "bot:chief",
    chatId: reduced.chatId,
    snapshot,
  });
  again.lease.release();
});

test("model binding repair never covers a changed connection, image capability, or missing model", async (t) => {
  const root = await temporaryRoot(t);
  const { store } = storeAt(root);
  await store.initialize();
  await store.acknowledgeNotice("device:a", acknowledgement());
  const { chosen } = await createStaleFullBot(store, "bot:chief");

  const reconnected = inventory();
  reconnected.providers[0]!.connectionFingerprint = digest("provider-other-account");
  const lostImages = inventory();
  lostImages.providers[0]!.models[0]!.supportsImages = true;
  const removed = inventory();
  removed.providers[0]!.models.shift();
  for (const source of [reconnected, lostImages, removed]) {
    await assert.rejects(
      store.admit({ audienceId: "device:a", botId: "bot:chief", snapshot: snapshotFor(source) }),
      BotCapabilityBindingDriftError,
    );
  }
  assert.deepEqual((await store.getBotModelAuthority("bot:chief"))?.selection, {
    providerId: chosen.providerId,
    modelId: chosen.modelId,
  });
});

test("a Custom Bot's stale model fingerprint fails closed and keeps its legacy ids verifiable", async (t) => {
  const root = await temporaryRoot(t);
  const { store } = storeAt(root);
  await store.initialize();
  await store.acknowledgeNotice("device:a", acknowledgement());
  // Legacy (v1) public ids embed the exact fingerprint they were minted with.
  const staleInventory = inventory();
  staleInventory.providers[0]!.models[0]!.modelFingerprint = digest(
    "model-with-old-context-window",
  );
  const legacyStale = buildBotCapabilityCatalogSnapshot({
    inventory: staleInventory,
    notice: { version: BOT_FULL_ACCESS_NOTICE_VERSION, requiresAcknowledgement: true },
    mintOpaqueId: (namespace, source, exact) =>
      mintLegacyBotCapabilityOpaqueId(opaqueKey, namespace, source, exact),
  });
  const custom = firstModelSelection(legacyStale);
  const staleBinding = bindBotCustomSelection({
    selection: custom,
    catalogRevision: legacyStale.catalog.revision,
    snapshot: legacyStale,
  });
  await store.createBotPolicy({
    botId: "bot:custom",
    catalog: legacyStale.catalog,
    access: { accessMode: "custom", catalogRevision: legacyStale.catalog.revision, custom },
    binding: staleBinding,
  });
  const before = await store.getBotBinding("bot:custom");

  // Production runtime snapshots retain the Bot's binding as tombstones.
  await assert.rejects(
    store.admit({
      audienceId: "device:a",
      botId: "bot:custom",
      snapshot: withBotCapabilityTombstones(snapshot, [staleBinding]),
    }),
    BotCapabilityBindingDriftError,
  );
  const after = await store.getBotBinding("bot:custom");
  assert.deepEqual(after, before);
  // Every runtime and access-settings catalog read re-verifies these ids.
  assert.doesNotThrow(() =>
    assertBoundBotCustomSelectionOpaqueIds(after!, createBotCapabilityOpaqueIdMint(opaqueKey)),
  );
});

test("source-only admission ignores model availability but preserves Bot, chat, schedule and exact connection ceilings", async (t) => {
  const sourceInventory = inventory();
  sourceInventory.otherCapabilities.push({
    kind: "schedules",
    label: "Schedules",
    available: true,
    capabilityFingerprint: digest("schedules"),
  });
  const sourceSnapshot = snapshotFor(sourceInventory),
    sourceCatalog = sourceSnapshot.catalog;
  const sourceSelection = (overrides: Partial<BotCustomSelection> = {}) => ({
    ...selection(),
    otherCapabilityIds: sourceCatalog.otherCapabilities.map((row) => row.id),
    ...overrides,
  });
  const sourceBinding = (custom: BotCustomSelection) =>
    bindBotCustomSelection({
      selection: custom,
      catalogRevision: sourceCatalog.revision,
      snapshot: sourceSnapshot,
    });
  const { store } = storeAt(await temporaryRoot(t));
  await store.initialize();
  await store.acknowledgeNotice("device:a", acknowledgement());
  const chosen = sourceSelection();
  const policy = await store.createBotPolicy({
    botId: "bot:source",
    catalog: sourceCatalog,
    access: { accessMode: "custom", catalogRevision: sourceCatalog.revision, custom: chosen },
    binding: sourceBinding(chosen),
  });
  const chat = await store.createChatPolicy({
    chatId: "chat:source",
    botId: policy.botId,
    expectedBotPolicyRevision: policy.revision,
    catalog: sourceCatalog,
  });
  // Ordinary model admission still requires the current provider snapshot.
  await assert.rejects(
    store.admit({ audienceId: "device:a", botId: policy.botId, chatId: chat.chatId }),
  );
  const source = {
    audienceId: "device:a",
    botId: policy.botId,
    chatId: chat.chatId,
    serverId: "private-mail",
  };
  const first = await store.admitConnectorSource(source);
  assert.equal(first.connection?.sourceId, "private-mail");
  first.lease.assertCurrent();
  await assert.rejects(store.admitConnectorSource({ ...source, serverId: "unselected-server" }));
  await assert.rejects(store.admitConnectorSource({ ...source, audienceId: "unknown-person" }));
  await store.updateChatPolicy({
    chatId: chat.chatId,
    expectedRevision: chat.revision,
    catalog: sourceCatalog,
    access: {
      mode: "custom",
      catalogRevision: sourceCatalog.revision,
      expectedBotPolicyRevision: policy.revision,
      custom: sourceSelection({ connectionIds: [] }),
    },
  });
  assert.equal(first.lease.signal.aborted, true);
  await assert.rejects(store.admitConnectorSource(source));
  first.lease.release();
});

test("a Full Bot's chat reduction grants only its host-minted source and Schedules IDs", async (t) => {
  const sourceInventory = inventory();
  sourceInventory.otherCapabilities.push({
    kind: "schedules",
    label: "Schedules",
    available: true,
    capabilityFingerprint: digest("schedules"),
  });
  const sourceSnapshot = snapshotFor(sourceInventory),
    sourceCatalog = sourceSnapshot.catalog;
  const sourceSelection = (overrides: Partial<BotCustomSelection> = {}) => ({
    ...selection(),
    otherCapabilityIds: sourceCatalog.otherCapabilities.map((row) => row.id),
    ...overrides,
  });
  const { store } = storeAt(await temporaryRoot(t));
  await store.initialize();
  await store.acknowledgeNotice("device:a", acknowledgement());
  const policy = await store.createBotPolicy({
    botId: "bot:source-full",
    catalog: sourceCatalog,
    access: {
      accessMode: "full",
      catalogRevision: sourceCatalog.revision,
      confirmedForeground: true,
    },
  });
  const custom = sourceSelection({ connectionIds: [snapshot.catalog.connections[0]!.id] });
  const chat = await store.createChatPolicy({
    chatId: "chat:source-full",
    botId: policy.botId,
    expectedBotPolicyRevision: policy.revision,
    catalog: sourceCatalog,
    custom,
  });
  const schedules = sourceSnapshot.resources.otherCapabilities.find(
    (row) => row.kind === "schedules",
  )!;
  const input = {
    audienceId: "device:a",
    botId: policy.botId,
    chatId: chat.chatId,
    serverId: snapshot.resources.connections[0]!.sourceId,
    sourceSelectionIds: {
      connectionId: custom.connectionIds[0]!,
      schedulesId: schedules.option.id,
    },
  };
  const allowed = await store.admitConnectorSource(input);
  allowed.lease.release();
  await assert.rejects(
    store.admitConnectorSource({
      ...input,
      sourceSelectionIds: {
        ...input.sourceSelectionIds,
        connectionId: snapshot.catalog.connections[1]!.id,
      },
    }),
  );
  const noSchedules = await store.updateChatPolicy({
    chatId: chat.chatId,
    expectedRevision: chat.revision,
    catalog: sourceCatalog,
    access: {
      mode: "custom",
      catalogRevision: sourceCatalog.revision,
      expectedBotPolicyRevision: policy.revision,
      custom: { ...custom, otherCapabilityIds: [] },
    },
  });
  assert.equal(noSchedules.mode, "custom");
  await assert.rejects(store.admitConnectorSource(input));
});

test("isLegacyMigrationSealed reports seal state and sealed restart skips catalogRevision", async (t) => {
  const { store } = storeAt(await temporaryRoot(t));
  await store.initialize();
  assert.equal(await store.isLegacyMigrationSealed(), false);

  await store.migrateLegacyBotsToFull({
    botIds: ["bot:one"],
    chats: [{ botId: "bot:one", chatId: "chat:one" }],
    catalogRevision,
    confirmedExplicitFull: true,
  });
  assert.equal(await store.isLegacyMigrationSealed(), true);

  const views = await store.migrateLegacyBotsToFull({
    botIds: ["bot:one"],
    chats: [{ botId: "bot:one", chatId: "chat:one" }],
    confirmedExplicitFull: true,
  });
  assert.equal(views.length, 1);
  assert.equal(views[0]?.botId, "bot:one");
});
