import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import test from "node:test";
import { BOT_PRESETS } from "../../renderer/shared/bot-presets.js";
import { ApprovalRuleBook, memoryApprovalRuleStore } from "./approval-rules/store.js";
import { analyticsSettled, captureAnalyticsEvents } from "./analytics/test-support.js";
import * as fs from "node:fs/promises";
import path from "node:path";
import os from "node:os";
import { AidenRemoteStateRegistry, createDefaultAidenRemoteState } from "./aiden-remote-state.js";
import { AidenRemoteApprovedRootService } from "./aiden-remote-approved-roots.js";
import {
  createBotFolderGrantJournal,
  fileBotFolderGrantJournal,
} from "./bot-folder-grant-journal.js";
import { resolveBotAccessTarget } from "./bot-runtime/bot-access-target.js";
import { BotAccessRequestStaleError } from "./bot-runtime/bot-access-requests.js";
import { createBotIssueService } from "./bot-issues/service.js";
import { createBotIssueStore } from "./bot-issues/store.js";
import {
  BOT_FULL_ACCESS_NOTICE_VERSION,
  type BotAccessUpdate,
  type BotAccessView,
  type BotCapabilityCatalog,
  type BotChatAccessView,
  type BotCustomSelection,
} from "../../renderer/shared/bot-capabilities.js";
import type { BotDefinition, BotUpdateInput } from "../../renderer/shared/bots.js";
import {
  buildBotCapabilityCatalogSnapshot,
  type BotCapabilityCatalogSnapshot,
} from "./bot-capability-catalog-core.js";
import {
  bindBotCustomSelection,
  createBotCapabilityOpaqueIdMint,
} from "./bot-capability-bindings.js";
import { createBotCapabilityStore } from "./bot-capability-store.js";
import {
  createBotCapabilityStateCheckpoint,
  type BotCapabilityBootstrapMarker,
  type BotCapabilityBootstrapMarkerState,
  type BotCapabilityRollbackAnchor,
} from "./bot-capability-state-checkpoint.js";
import { createBotCapabilityOpaqueKeyStore } from "./bot-capability-key-store.js";
import { BotCapabilityLeaseRegistry } from "./bot-capability-lease.js";
import { BotCapabilityUnavailableError } from "./bot-capability-store-core.js";
import type {
  BotLifecycleBeginInput,
  BotLifecycleOperation,
  BotLifecycleStage,
} from "./bot-lifecycle-journal-core.js";
import { BotMutationGate } from "./bot-mutation-gate.js";
import { BotRuntimeInventoryLeaseInvalidError } from "./bot-runtime-inventory-lease.js";
import { createChatImageStore } from "./chat-image-store.js";
import { createChatStore } from "./chat-store-core.js";
import type { Chat } from "./types.js";
import {
  BotPersistentChatDeletionError,
  createBotApplicationService,
  type BotApplicationDependencies,
} from "./bot-application-service.js";

async function folderFixture(t: import("node:test").TestContext, extraBots: BotDefinition[] = []) {
  const directory = await fs.realpath(
    await fs.mkdtemp(path.join(os.tmpdir(), "bot-folder-grant-")),
  );
  t.after(() => fs.rm(directory, { recursive: true, force: true }));
  const folderPath = path.join(directory, "Taxes"),
    privateRoot = path.join(directory, "private");
  await fs.mkdir(folderPath);
  await fs.mkdir(privateRoot);
  const owner = bot("bot:folder");
  const app = fixture({ bots: [owner, ...extraBots] });
  await app.service.initialize();
  const policy = await app.service.updateBotAccess({
    audienceId: "device:a",
    botId: owner.id,
    expectedRevision: app.policies.get(owner.id)!.revision,
    access: {
      accessMode: "custom",
      catalogRevision: CATALOG_REVISION,
      custom: {
        providerId: "provider:opaque",
        modelId: "model:opaque",
        fileScopeIds: ["scope:home"],
        shellEnabled: false,
        connectionIds: ["keep:connection"],
        skillIds: ["keep:skill"],
        otherCapabilityIds: [],
      },
    },
  });
  let document = createDefaultAidenRemoteState();
  const state = new AidenRemoteStateRegistry({
    load: async () => document,
    save: async (next) => {
      document = structuredClone(next);
    },
  });
  const roots = new AidenRemoteApprovedRootService(state, {
    homeDirectory: () => directory,
    now: Date.now,
    randomBytes: (await import("node:crypto")).randomBytes,
  });
  const journal = fileBotFolderGrantJournal(() => privateRoot);
  const counts = { adds: 0, removes: 0, saves: 0 };
  app.deps.approvedFolders = {
    list: async () => (await state.snapshot()).approvedRoots,
    add: async (folder, input) => {
      counts.adds++;
      return roots.addLocalFolder(folder, { ...input, botsOnly: true });
    },
    removeOwned: async (rootId, operationId) => {
      counts.removes++;
      return roots.removeLocalRoot(rootId, operationId);
    },
    withInventoryLock: (action) => roots.withInventoryLock(action),
    journal,
    target: { homeDirectory: () => directory, privateRoots: () => [privateRoot] },
  };
  const snapshot = app.deps.catalog.snapshot.bind(app.deps.catalog);
  app.deps.catalog.snapshot = async (input) => {
    const value = await snapshot(input);
    const extra = (await state.snapshot()).approvedRoots.map((root) => ({
      sourceId: root.id,
      scopeFingerprint: "a".repeat(64),
      exactFingerprint: "b".repeat(64),
      option: {
        id: `scope:${root.id}`,
        label: root.label,
        available: true,
        kind: "approved_location" as const,
      },
    }));
    return {
      ...value,
      catalog: {
        ...value.catalog,
        fileScopes: [...value.catalog.fileScopes, ...extra.map((entry) => entry.option)],
      },
      resources: { ...value.resources, fileScopes: extra },
    };
  };
  const bind = app.deps.catalog.bindCustom.bind(app.deps.catalog);
  app.deps.catalog.bindCustom = async (input) => ({
    ...(await bind(input)),
    fileScopes: input.snapshot!.resources.fileScopes.filter((scope) =>
      input.selection.fileScopeIds.includes(scope.option.id),
    ),
  });
  const save = app.deps.capabilityStore.updateBotPolicy.bind(app.deps.capabilityStore);
  app.deps.capabilityStore.updateBotPolicy = async (input) => {
    counts.saves++;
    input.assertCurrent?.();
    return save(input);
  };
  const stat = await fs.stat(folderPath, { bigint: true });
  const input = {
    audienceId: "device:a",
    botId: owner.id,
    folderPath,
    expectedRevision: policy.revision,
    expectedIdentity: { device: String(stat.dev), inode: String(stat.ino) },
    operationId: "folder-attempt-1",
  };
  return {
    ...app,
    directory,
    folderPath,
    privateRoot,
    owner,
    roots,
    state,
    journal,
    counts,
    input,
  };
}

test("grantBotFolder adds exactly one Bot-only root, preserves selection and returns its publication receipt", async (t) => {
  const app = await folderFixture(t);
  assert.equal(await app.service.grantBotFolder(app.input), "added");
  const roots = (await app.state.snapshot()).approvedRoots;
  assert.equal(roots.length, 1);
  assert.equal(roots[0]!.botsOnly, true);
  const policy = app.policies.get(app.owner.id)!;
  assert.deepEqual(policy.custom?.fileScopeIds, ["scope:home", `scope:${roots[0]!.id}`]);
  assert.deepEqual(policy.custom?.connectionIds, ["keep:connection"]);
  assert.deepEqual(policy.custom?.skillIds, ["keep:skill"]);
  assert.equal(
    await app.service.botFolderGrantPolicyRevision(app.owner.id, app.input.operationId),
    policy.revision,
  );
  assert.equal(await app.service.grantBotFolder(app.input), "already_allowed");
  assert.deepEqual(app.counts, { adds: 1, removes: 0, saves: 1 });
  await assert.rejects(
    app.service.grantBotFolder({ ...app.input, folderPath: app.directory }),
    /another request/u,
  );
});

test("a malformed on-disk folder journal fences only grants and preserves its repair evidence", async (t) => {
  for (const malformed of ["{not-json", "null", '{"unexpected":"object"}']) {
    const app = await folderFixture(t);
    const file = path.join(app.privateRoot, "bot-folder-grants.json");
    await fs.writeFile(file, malformed);
    const service = createBotApplicationService(app.deps);
    assert.deepEqual(
      (await service.list()).map((bot) => bot.id),
      [app.owner.id],
    );
    assert.equal(await service.getCanonicalChat(app.owner.id), null);
    const chat = await service.createChat({ audienceId: "device:a", botId: app.owner.id });
    assert.equal(chat.botId, app.owner.id);
    assert.equal((await service.getCanonicalChat(app.owner.id))?.id, chat.id);
    const policy = app.policies.get(app.owner.id)!;
    const updated = await service.updateBotAccess({
      audienceId: "device:a",
      botId: app.owner.id,
      expectedRevision: policy.revision,
      access: { accessMode: "custom", catalogRevision: CATALOG_REVISION, custom: policy.custom! },
    });
    assert.notEqual(updated.revision, policy.revision);
    await assert.rejects(
      service.grantBotFolder({ ...app.input, expectedRevision: updated.revision }),
      /folder.*journal.*repair.*preserv|folder.*journal.*preserv.*repair/iu,
    );
    await assert.rejects(
      service.botFolderGrantCommitted(app.owner.id, app.input.operationId),
      /journal needs repair/u,
    );
    assert.equal(app.counts.adds, 0);
    assert.equal((await app.state.snapshot()).approvedRoots.length, 0);
    assert.equal(await fs.readFile(file, "utf8"), malformed);
  }
});

test("committed folder receipts acknowledge only the original Bot and desktop operation after access removal", async (t) => {
  const app = await folderFixture(t);
  const input = { ...app.input, audienceId: "desktop:local" };
  assert.equal(await app.service.botFolderGrantCommitted(app.owner.id, input.operationId), false);
  await app.service.grantBotFolder(input);
  assert.equal(await app.service.botFolderGrantCommitted(app.owner.id, input.operationId), true);
  assert.equal(await app.service.botFolderGrantCommitted("bot:other", input.operationId), false);
  assert.equal(
    await app.service.botFolderGrantCommitted(app.owner.id, "different-operation"),
    false,
  );
  const policy = app.policies.get(app.owner.id)!;
  await app.service.updateBotAccess({
    audienceId: "desktop:local",
    botId: app.owner.id,
    expectedRevision: policy.revision,
    access: {
      accessMode: "custom",
      catalogRevision: CATALOG_REVISION,
      custom: { ...policy.custom!, fileScopeIds: ["scope:home"] },
    },
  });
  assert.equal(
    await app.service.botFolderGrantCommitted(app.owner.id, input.operationId),
    true,
    "a receipt is history, not current access",
  );
  await assert.rejects(
    app.service.grantBotFolder(input),
    (error: unknown) =>
      error instanceof Error &&
      !(error instanceof BotAccessRequestStaleError) &&
      /access changed/u.test(error.message),
  );
  assert.deepEqual(app.policies.get(app.owner.id)!.custom!.fileScopeIds, ["scope:home"]);
  const record = (await app.journal.list())[0]!;
  await assert.rejects(
    app.journal.put({ ...record, input: { ...record.input, audienceId: "device:phone" } }),
    /identity changed/u,
  );
  const phone = await folderFixture(t);
  await phone.service.grantBotFolder({ ...phone.input, audienceId: "device:phone" });
  assert.equal(
    await phone.service.botFolderGrantCommitted(phone.owner.id, phone.input.operationId),
    false,
  );
});

for (const drift of ["grant removed", "directory replaced"] as const) {
  test(`a committed issue replay settles without restoring authority after ${drift}`, async (t) => {
    const app = await folderFixture(t);
    let service = app.service,
      interrupt = true;
    const statuses: { kind: string; data: unknown }[] = [];
    const issues = () =>
      createBotIssueService({
        store: createBotIssueStore({ profileDir: () => app.privateRoot }),
        appendEntry: async (_botId, kind, data) => {
          statuses.push({ kind, data });
        },
        funnel: { deliver: async () => "sent" },
        now: Date.now,
        actions: {
          resumeRoutine: async () => "missing",
          stopRun: async () => {},
          snoozeStall() {},
          openSettings() {},
          allowFolder: async (botId, access, operationId) => {
            const auth = access.authorization;
            const result = await service.grantBotFolder({
              audienceId: "desktop:local",
              botId,
              folderPath: auth.root,
              expectedRevision: auth.policyRevision,
              expectedIdentity: auth.identity!,
              operationId,
            });
            if (interrupt) {
              interrupt = false;
              throw new Error("interrupted after publication before issue settlement");
            }
            return result;
          },
        },
      });
    const first = issues();
    const issue = await first.raise({
      botId: app.owner.id,
      kind: "access_needed",
      dedupeKey: "access:Taxes",
      title: "Needs Taxes",
      body: "Prepare a return",
      actions: [{ kind: "dismiss_access" }, { kind: "allow_folder" }],
      access: {
        label: "Taxes",
        folderPath: app.folderPath,
        authorization: {
          policyRevision: app.input.expectedRevision,
          requestIds: ["routine:r1:1"],
          target: "folder",
          root: app.folderPath,
          identity: app.input.expectedIdentity,
          choices: ["not_now", "always", "once"],
        },
      },
    });
    await assert.rejects(
      first.act(app.owner.id, issue.id, { kind: "allow_folder" }),
      /interrupted after publication/u,
    );
    assert.equal((await app.journal.list())[0]!.state, "committed");
    assert.equal((await first.list(app.owner.id, { open: true })).length, 1);
    if (drift === "grant removed") {
      const policy = app.policies.get(app.owner.id)!;
      await app.service.updateBotAccess({
        audienceId: "desktop:local",
        botId: app.owner.id,
        expectedRevision: policy.revision,
        access: {
          accessMode: "custom",
          catalogRevision: CATALOG_REVISION,
          custom: { ...policy.custom!, fileScopeIds: ["scope:home"] },
        },
      });
    } else {
      await fs.rename(app.folderPath, app.folderPath + "-original");
      await fs.mkdir(app.folderPath);
    }
    const policyBeforeRetry = structuredClone(app.policies.get(app.owner.id));
    const receiptBeforeRetry = await fs.readFile(
      path.join(app.privateRoot, "bot-folder-grants.json"),
      "utf8",
    );
    service = createBotApplicationService(app.deps);
    const reopened = issues();
    assert.equal(await reopened.act(app.owner.id, issue.id, { kind: "allow_folder" }), "not_open");
    assert.deepEqual(await reopened.list(app.owner.id, { open: true }), []);
    assert.equal((await reopened.list(app.owner.id))[0]!.resolution, "superseded");
    assert.equal(await issues().act(app.owner.id, issue.id, { kind: "allow_folder" }), "not_open");
    assert.deepEqual(app.policies.get(app.owner.id), policyBeforeRetry);
    assert.equal(
      await fs.readFile(path.join(app.privateRoot, "bot-folder-grants.json"), "utf8"),
      receiptBeforeRetry,
    );
    assert.equal(app.counts.adds, 1, "the historical publication is never repeated");
    assert.equal(
      await service.botFolderGrantCommitted(app.owner.id, issue.id),
      true,
      "history remains true without restored authority",
    );
    assert.ok(
      statuses.some((row) => (row.data as { resolution?: string }).resolution === "superseded"),
    );
    assert.ok(
      !statuses.some((row) => (row.data as { resolution?: string }).resolution === "fixed"),
    );
  });
}

test("committed issue replay preserves the open issue and publication on folder-validation I/O", async (t) => {
  const app = await folderFixture(t);
  let interrupt = true;
  const issues = createBotIssueService({
    store: createBotIssueStore({ profileDir: () => app.privateRoot }),
    appendEntry: async () => {},
    funnel: { deliver: async () => "sent" },
    now: Date.now,
    actions: {
      resumeRoutine: async () => "missing",
      stopRun: async () => {},
      snoozeStall() {},
      openSettings() {},
      allowFolder: async (botId, access, operationId) => {
        const result = await app.service.grantBotFolder({
          ...app.input,
          botId,
          operationId,
          folderPath: access.authorization.root,
          expectedRevision: access.authorization.policyRevision,
        });
        if (interrupt) {
          interrupt = false;
          throw new Error("interrupted after publication");
        }
        return result;
      },
    },
  });
  const issue = await issues.raise({
    botId: app.owner.id,
    kind: "access_needed",
    dedupeKey: "access:Taxes",
    title: "Needs Taxes",
    body: "Prepare a return",
    actions: [{ kind: "dismiss_access" }, { kind: "allow_folder" }],
    access: {
      label: "Taxes",
      folderPath: app.folderPath,
      authorization: {
        policyRevision: app.input.expectedRevision,
        requestIds: ["routine:r1:1"],
        target: "folder",
        root: app.folderPath,
        identity: app.input.expectedIdentity,
        choices: ["not_now", "always", "once"],
      },
    },
  });
  await assert.rejects(
    issues.act(app.owner.id, issue.id, { kind: "allow_folder" }),
    /interrupted after publication/u,
  );
  const policy = structuredClone(app.policies.get(app.owner.id));
  const roots = (await app.state.snapshot()).approvedRoots;
  const journalFile = path.join(app.privateRoot, "bot-folder-grants.json");
  const journal = await fs.readFile(journalFile, "utf8");
  const list = app.deps.approvedFolders!.list;
  const unavailable = Object.assign(new Error("approved folder inventory I/O"), { code: "EIO" });
  app.deps.approvedFolders!.list = async () => {
    throw unavailable;
  };
  await assert.rejects(
    issues.act(app.owner.id, issue.id, { kind: "allow_folder" }),
    (error) => error === unavailable,
  );
  assert.deepEqual(
    (await issues.list(app.owner.id, { open: true })).map((row) => row.id),
    [issue.id],
  );
  assert.deepEqual(app.policies.get(app.owner.id), policy);
  assert.deepEqual((await app.state.snapshot()).approvedRoots, roots);
  assert.equal(await fs.readFile(journalFile, "utf8"), journal);
  app.deps.approvedFolders!.list = list;
  assert.equal(await issues.act(app.owner.id, issue.id, { kind: "allow_folder" }), "done");
  assert.deepEqual(await issues.list(app.owner.id, { open: true }), []);
  assert.deepEqual(app.counts, { adds: 1, removes: 0, saves: 1 });
});

test("an unavailable folder journal read leaves ordinary Bot operations available without inferring a committed receipt", async (t) => {
  const app = await folderFixture(t);
  let writes = 0;
  app.deps.approvedFolders!.journal = createBotFolderGrantJournal({
    read: async () => {
      throw Object.assign(new Error("disk read unavailable"), { code: "EIO" });
    },
    write: async () => {
      writes++;
    },
  });
  const service = createBotApplicationService(app.deps);
  assert.equal((await service.list())[0]!.id, app.owner.id);
  const chat = await service.createChat({ audienceId: "device:a", botId: app.owner.id });
  assert.equal((await service.getCanonicalChat(app.owner.id))?.id, chat.id);
  const policy = app.policies.get(app.owner.id)!;
  await service.updateBotAccess({
    audienceId: "device:a",
    botId: app.owner.id,
    expectedRevision: policy.revision,
    access: { accessMode: "custom", catalogRevision: CATALOG_REVISION, custom: policy.custom! },
  });
  await assert.rejects(
    service.grantBotFolder(app.input),
    /journal could not be read.*preserve.*repair/iu,
  );
  await assert.rejects(
    service.botFolderGrantCommitted(app.owner.id, app.input.operationId),
    /journal could not be read/u,
  );
  assert.equal(writes, 0);
  assert.equal(app.counts.adds, 0);
  assert.deepEqual((await app.state.snapshot()).approvedRoots, []);
});

test("a failure after folder recovery starts mutating keeps the existing global lifecycle fence", async (t) => {
  const app = await folderFixture(t);
  const remove = app.deps.approvedFolders!.removeOwned;
  app.deps.capabilityStore.updateBotPolicy = async () => {
    throw new Error("save failed");
  };
  app.deps.approvedFolders!.removeOwned = async () => {
    throw new Error("compensation unavailable");
  };
  await assert.rejects(app.service.grantBotFolder(app.input), /compensation unavailable/u);
  assert.equal((await app.journal.list())[0]!.state, "pending");
  app.deps.approvedFolders!.removeOwned = remove;
  app.deps.approvedFolders!.journal = {
    list: () => app.journal.list(),
    put: async () => {
      throw new Error("recovery receipt write unavailable");
    },
  };
  const service = createBotApplicationService(app.deps);
  await assert.rejects(service.list(), /recovery receipt write unavailable/u);
  await assert.rejects(
    service.getCanonicalChat(app.owner.id),
    /recovery receipt write unavailable/u,
  );
  assert.equal((await app.state.snapshot()).approvedRoots.length, 0);
  assert.equal(
    (await app.journal.list())[0]!.state,
    "pending",
    "uncertain recovery evidence remains intact",
  );
});

test("unrelated root changes leave a captured folder grant valid and phone parents never widen its Bot binding", async (t) => {
  const app = await folderFixture(t);
  const target = await resolveBotAccessTarget(app.folderPath, {
    ...app.deps.approvedFolders!.target,
    approvedRoots: app.deps.approvedFolders!.list,
  });
  assert.equal(target.kind, "folder");
  if (target.kind !== "folder") throw new Error("Expected target");
  const unrelated = path.join(app.directory, "Music");
  await fs.mkdir(unrelated);
  const unrelatedRoot = await app.roots.addLocalFolder(unrelated);
  assert.equal(
    await app.service.grantBotFolder({
      ...app.input,
      expectedInventoryRevision: target.inventoryRevision,
    }),
    "added",
  );
  const hidden = (await app.state.snapshot()).approvedRoots.find(
    (root) => root.folderPath === app.folderPath,
  )!;
  const before = structuredClone(app.botBindings.get(app.owner.id));
  await app.roots.removeLocalRoot(unrelatedRoot.id);
  await app.roots.addLocalFolder(app.directory, { confirmHomeDirectory: true });
  assert.deepEqual(app.botBindings.get(app.owner.id), before);
  assert.deepEqual(app.policies.get(app.owner.id)!.custom!.fileScopeIds, [
    "scope:home",
    `scope:${hidden.id}`,
  ]);
});
test("grantBotFolder reuses an exact root and never compensates a reused root on save failure", async (t) => {
  const app = await folderFixture(t);
  const root = await app.roots.addLocalFolder(app.folderPath);
  app.deps.capabilityStore.updateBotPolicy = async () => {
    throw new Error("save failed");
  };
  await assert.rejects(
    app.service.grantBotFolder({ ...app.input, rootId: root.id }),
    /save failed/u,
  );
  assert.equal(app.counts.adds, 0);
  assert.equal(app.counts.removes, 0);
  assert.equal((await app.state.snapshot()).approvedRoots[0]!.id, root.id);
});
test("drift, stale policy, Files off, private links, directory replacement and overlap write nothing", async (t) => {
  for (const scenario of [
    "drift",
    "stale",
    "off",
    "full",
    "private",
    "inode",
    "covered",
    "overlap",
  ] as const) {
    const app = await folderFixture(t);
    if (scenario === "drift") app.botBindings.set(app.owner.id, { version: 1, drifted: true });
    if (scenario === "stale")
      app.policies.set(app.owner.id, { ...app.policies.get(app.owner.id)!, revision: "different" });
    if (scenario === "off")
      app.policies.set(app.owner.id, {
        ...app.policies.get(app.owner.id)!,
        accessMode: "custom",
        custom: { ...app.policies.get(app.owner.id)!.custom!, fileScopeIds: [] },
      });
    if (scenario === "full")
      app.policies.set(app.owner.id, {
        ...app.policies.get(app.owner.id)!,
        accessMode: "full",
        custom: undefined,
      });
    if (scenario === "private") {
      await fs.rename(app.folderPath, app.folderPath + "old");
      await fs.symlink(app.privateRoot, app.folderPath);
    }
    if (scenario === "inode") {
      await fs.rename(app.folderPath, app.folderPath + "old");
      await fs.mkdir(app.folderPath);
    }
    if (scenario === "covered")
      await app.roots.addLocalFolder(app.directory, { confirmHomeDirectory: true });
    if (scenario === "overlap") {
      const sub = path.join(app.folderPath, "sub");
      await fs.mkdir(sub);
      await app.roots.addLocalFolder(sub);
    }
    await assert.rejects(
      app.service.grantBotFolder(app.input),
      scenario === "drift" ? /Review it in the Bot's settings first/u : /changed/u,
      scenario,
    );
    assert.equal(app.counts.adds, 0, scenario);
    assert.equal(app.counts.saves, 0, scenario);
  }
});
test("a failed save compensates its new root; a crash before publication recovers the preallocated root exactly once", async (t) => {
  const app = await folderFixture(t);
  app.deps.capabilityStore.updateBotPolicy = async () => {
    throw new Error("save failed");
  };
  await assert.rejects(app.service.grantBotFolder(app.input), /save failed/u);
  assert.equal((await app.state.snapshot()).approvedRoots.length, 0);
  assert.equal((await app.journal.list())[0]!.state, "rolled_back");
  const add = app.deps.approvedFolders!.add;
  app.deps.approvedFolders!.add = async (...args) => {
    await add(...args);
    throw new Error("crash after root creation");
  };
  const remove = app.deps.approvedFolders!.removeOwned;
  app.deps.approvedFolders!.removeOwned = async () => {
    throw new Error("process stopped before compensation");
  };
  await assert.rejects(
    app.service.grantBotFolder({ ...app.input, operationId: "crash-attempt" }),
    /process stopped/u,
  );
  assert.equal((await app.state.snapshot()).approvedRoots.length, 1);
  await assert.rejects(
    app.service.updateBot({
      id: app.owner.id,
      expectedRevision: app.owner.revision,
      name: "Should not save",
      instructions: app.owner.instructions,
      avatar: app.owner.avatar,
    }),
    /paused until Aiden restarts/u,
  );
  app.deps.approvedFolders!.removeOwned = remove;
  await createBotApplicationService(app.deps).initialize();
  assert.equal((await app.state.snapshot()).approvedRoots.length, 0);
  assert.equal(
    (await app.journal.list()).find((entry) => entry.input.operationId === "crash-attempt")!.state,
    "rolled_back",
  );
});
test("a crash after policy publication retains the committed root and never issues another policy save", async (t) => {
  const app = await folderFixture(t);
  const save = app.deps.capabilityStore.updateBotPolicy;
  app.deps.capabilityStore.updateBotPolicy = async (input) => {
    await save(input);
    throw new Error("crash after publish");
  };
  assert.equal(
    await app.service.grantBotFolder(app.input),
    "added",
    "recovery acknowledges the verified commit rather than reporting a failed approval with hidden authority",
  );
  assert.equal((await app.journal.list())[0]!.state, "committed");
  assert.equal((await app.state.snapshot()).approvedRoots.length, 1);
  assert.equal(await app.service.grantBotFolder(app.input), "already_allowed");
  assert.equal(app.counts.saves, 1);
  assert.equal(app.counts.removes, 0);
  const stat = await fs.stat(path.join(app.privateRoot, "bot-folder-grants.json"));
  assert.equal(stat.mode & 0o777, 0o600);
});

const approvalTally = () => ({
  version: 1 as const,
  authorizationFingerprint: "d".repeat(64),
  offered: true,
  decidedAt: 1_793_793_600_000,
});

test("D folder receipts retain original desktop tally context after removal and never restore authority", async (t) => {
  const app = await folderFixture(t);
  const input = { ...app.input, audienceId: "desktop:local", approvalTally: approvalTally() };
  await app.service.grantBotFolder(input);
  const expected = [
    {
      botId: app.owner.id,
      decisionId: input.operationId,
      path: app.folderPath,
      authorizationFingerprint: input.approvalTally.authorizationFingerprint,
      offered: true,
      decidedAt: input.approvalTally.decidedAt,
      answer: "always",
      source: "person",
    },
  ];
  assert.deepEqual(await app.service.botFolderApprovalReceipts(), expected);
  assert.deepEqual(await app.service.botFolderApprovalReceipts({ botId: "bot:other" }), []);
  assert.deepEqual(await app.service.botFolderApprovalReceipts({ decisionId: "different" }), []);
  const root = (await app.state.snapshot()).approvedRoots[0]!;
  assert.equal(
    await app.service.revokeBotFolder({
      audienceId: "desktop:local",
      botId: app.owner.id,
      sourceId: root.id,
    }),
    true,
  );
  const before = { ...app.counts };
  assert.deepEqual(
    await createBotApplicationService(app.deps).botFolderApprovalReceipts({
      botId: app.owner.id,
      decisionId: input.operationId,
    }),
    expected,
  );
  assert.deepEqual(app.counts, before, "historical acknowledgement creates no root or policy save");
  assert.deepEqual(app.policies.get(app.owner.id)!.custom!.fileScopeIds, ["scope:home"]);
});

test("D folder history excludes legacy, phone, rolled-back and deleted Bot publications", async (t) => {
  for (const mode of ["legacy", "phone", "rollback", "deleted", "deleting"] as const) {
    const app = await folderFixture(t);
    const input = {
      ...app.input,
      audienceId: mode === "phone" ? "device:phone" : "desktop:local",
      ...(mode === "legacy" ? {} : { approvalTally: approvalTally() }),
    };
    if (mode === "rollback") {
      app.deps.capabilityStore.updateBotPolicy = async () => {
        throw new Error("save failed");
      };
      await assert.rejects(app.service.grantBotFolder(input), /save failed/u);
    } else await app.service.grantBotFolder(input);
    if (mode === "deleted") app.bots.splice(0);
    if (mode === "deleting")
      app.pending.set("delete-intent", {
        operationId: "delete-intent",
        botId: app.owner.id,
        kind: "delete_bot",
        subject: {},
        stage: "prepared",
        startedAt: 1,
        updatedAt: 1,
      });
    assert.deepEqual(await app.service.botFolderApprovalReceipts(), [], mode);
  }
});

test("D folder journal validates and preserves immutable tally context through roll-forward", async (t) => {
  const app = await folderFixture(t);
  const input = { ...app.input, audienceId: "desktop:local", approvalTally: approvalTally() };
  await app.service.grantBotFolder(input);
  const record = (await app.journal.list())[0]!;
  await assert.rejects(
    app.journal.put({
      ...record,
      input: { ...input, approvalTally: { ...input.approvalTally, offered: false } },
    }),
    /identity|changed|immutable/u,
  );
  const expected = await app.service.botFolderApprovalReceipts();
  let interrupted = [{ ...record, state: "pending" as const }];
  app.deps.approvedFolders!.journal = createBotFolderGrantJournal({
    read: async () => interrupted,
    write: async (records) => {
      interrupted = structuredClone(records) as typeof interrupted;
    },
  });
  const recovered = createBotApplicationService(app.deps);
  await recovered.initialize();
  assert.equal(interrupted[0]!.state, "committed");
  assert.deepEqual(interrupted[0]!.input.approvalTally, input.approvalTally);
  assert.deepEqual(await recovered.botFolderApprovalReceipts(), expected);
  assert.equal(app.counts.saves, 1);
});

test("D folder publication snapshots tally metadata before its first asynchronous check", async (t) => {
  const app = await folderFixture(t);
  const tally = approvalTally(),
    original = structuredClone(tally);
  const input = { ...app.input, audienceId: "desktop:local", approvalTally: tally };
  const pending = app.service.grantBotFolder(input);
  tally.offered = false;
  tally.decidedAt += 1;
  tally.authorizationFingerprint = "e".repeat(64);
  await pending;
  const receipt = (await app.service.botFolderApprovalReceipts())[0]!;
  assert.equal(receipt.offered, original.offered);
  assert.equal(receipt.decidedAt, original.decidedAt);
  assert.equal(receipt.authorizationFingerprint, original.authorizationFingerprint);
});

test("D malformed folder tally context is refused without poisoning valid journal evidence", async (t) => {
  const app = await folderFixture(t);
  await app.service.grantBotFolder({ ...app.input, approvalTally: approvalTally() });
  const record = (await app.journal.list())[0]!;
  const file = path.join(app.privateRoot, "bot-folder-grants.json");
  const before = await fs.readFile(file, "utf8");
  const invalid = [
    null,
    { ...approvalTally(), version: 2 },
    { ...approvalTally(), extra: "private" },
    { ...approvalTally(), authorizationFingerprint: "not-a-hash" },
    { ...approvalTally(), authorizationFingerprint: ["d".repeat(64)] },
    { ...approvalTally(), offered: "yes" },
    { ...approvalTally(), decidedAt: -1 },
    { ...approvalTally(), decidedAt: Number.NaN },
    { ...approvalTally(), decidedAt: undefined },
  ];
  for (const [index, tally] of invalid.entries()) {
    await assert.rejects(
      app.journal.put({
        ...record,
        input: { ...record.input, operationId: `invalid-${index}`, approvalTally: tally as never },
      }),
      /journal needs repair/u,
    );
    assert.equal(await fs.readFile(file, "utf8"), before);
  }
  assert.equal((await app.journal.list()).length, 1);
});

test("D folder rows remove only the selected Bot binding and keep shared approved roots", async (t) => {
  const app = await folderFixture(t);
  await app.service.grantBotFolder(app.input);
  const root = (await app.state.snapshot()).approvedRoots[0]!;
  const other = bot("bot:shared");
  app.bots.push(other);
  const policy = structuredClone(app.policies.get(app.owner.id)!);
  app.policies.set(other.id, { ...policy, botId: other.id });
  app.botBindings.set(other.id, structuredClone(app.botBindings.get(app.owner.id)));
  const rows = await app.service.botFolderEntries();
  assert.deepEqual(
    rows
      .map((row) => [row.id, row.botId, row.kind, row.what])
      .sort((a, b) => String(a[1]).localeCompare(String(b[1]))),
    [
      [`folder_${root.id}`, app.owner.id, "folder", "Folder · ~/Taxes"],
      [`folder_${root.id}`, other.id, "folder", "Folder · ~/Taxes"],
    ],
  );
  assert.equal(
    await app.service.revokeBotFolder({
      audienceId: "desktop:local",
      botId: app.owner.id,
      sourceId: root.id,
    }),
    true,
  );
  assert.equal(
    await app.service.revokeBotFolder({
      audienceId: "desktop:local",
      botId: app.owner.id,
      sourceId: root.id,
    }),
    false,
  );
  assert.deepEqual(await app.service.botFolderEntries(app.owner.id), []);
  assert.equal((await app.service.botFolderEntries(other.id)).length, 1);
  assert.deepEqual(app.policies.get(other.id)!.custom!.fileScopeIds, policy.custom!.fileScopeIds);
  assert.deepEqual(app.policies.get(app.owner.id)!.custom!.fileScopeIds, ["scope:home"]);
  assert.equal((await app.state.snapshot()).approvedRoots.length, 1);
  const full = fixture({ bots: [bot("bot:full")] });
  assert.deepEqual(await full.service.botFolderEntries("bot:full"), []);
});

test("D folder rows sanitize bidi and whitespace while Remove keeps the exact root identity", async (t) => {
  const app = await folderFixture(t);
  const folderPath = path.join(app.directory, "bidi\u202e\tfolder\nnotes\u007f");
  await fs.rename(app.folderPath, folderPath);
  await app.service.grantBotFolder({ ...app.input, folderPath });
  const [root] = (await app.state.snapshot()).approvedRoots;
  assert.equal(
    root!.folderPath,
    folderPath,
    "display cleanup must never rewrite the enforced filesystem path",
  );
  const [entry] = await app.service.botFolderEntries(app.owner.id);
  assert.equal(entry!.what, "Folder · ~/bidi folder notes");
  assert.equal(entry!.id, `folder_${root!.id}`);
  assert.equal(
    await app.service.revokeBotFolder({
      audienceId: "desktop:local",
      botId: app.owner.id,
      sourceId: root!.id,
    }),
    true,
  );
  assert.deepEqual(await app.service.botFolderEntries(app.owner.id), []);
  assert.equal((await app.state.snapshot()).approvedRoots[0]!.folderPath, folderPath);
  assert.deepEqual(app.policies.get(app.owner.id)!.custom!.fileScopeIds, ["scope:home"]);
});

test("inventory changes and path replacement at binding refuse publication and compensate only owned roots", async (t) => {
  for (const scenario of ["inventory", "inode"] as const) {
    const app = await folderFixture(t);
    if (scenario === "inventory") {
      let stale = false;
      app.deps.inventoryLeases = {
        acquire: () => ({
          assertCurrent() {
            if (stale) throw new Error("inventory revoked");
          },
          release() {},
        }),
      };
      const add = app.deps.approvedFolders!.add;
      app.deps.approvedFolders!.add = async (...args) => {
        const result = await add(...args);
        stale = true;
        return result;
      };
    } else {
      const bind = app.deps.catalog.bindCustom;
      app.deps.catalog.bindCustom = async (input) => {
        const result = await bind(input);
        await fs.rename(app.folderPath, app.folderPath + "old");
        await fs.mkdir(app.folderPath);
        return result;
      };
    }
    await assert.rejects(app.service.grantBotFolder(app.input), /revoked|changed/u);
    assert.equal(app.counts.saves, 0);
    assert.equal((await app.state.snapshot()).approvedRoots.length, 0);
    assert.equal(app.counts.removes, 1);
  }
});
test("compensation preserves an operation-owned root already committed to another Bot", async (t) => {
  const app = await folderFixture(t);
  const other = bot("bot:shared");
  app.bots.push(other);
  const add = app.deps.approvedFolders!.add;
  app.deps.approvedFolders!.add = async (...args) => {
    const root = await add(...args);
    const policy = app.policies.get(app.owner.id)!;
    app.policies.set(other.id, {
      ...policy,
      botId: other.id,
      accessMode: "custom",
      custom: { ...policy.custom!, fileScopeIds: ["scope:home", `scope:${root.id}`] },
    });
    app.botBindings.set(other.id, {
      fileScopes: [
        { sourceId: root.id, option: { id: `scope:${root.id}`, kind: "approved_location" } },
      ],
    });
    throw new Error("save interrupted");
  };
  await assert.rejects(app.service.grantBotFolder(app.input), /save interrupted/u);
  assert.equal((await app.state.snapshot()).approvedRoots.length, 1);
  assert.equal(app.counts.removes, 0);
  assert.equal((await app.journal.list())[0]!.state, "rolled_back");
});

const WORKSPACE_ID = "11111111-1111-4111-8111-111111111111";
const CATALOG_REVISION = "catalog:1";

type FixtureConnection = { id: string; sourceId: string; available: boolean };

function catalog(connections: readonly FixtureConnection[] = []): BotCapabilityCatalogSnapshot {
  const connectionOptions = connections.map(({ id, available }) => ({ id, label: id, available }));
  const publicCatalog: BotCapabilityCatalog = {
    revision: CATALOG_REVISION,
    providers: [
      {
        id: "provider:opaque",
        label: "Provider",
        available: true,
        models: [{ id: "model:opaque", label: "Model", available: true }],
      },
    ],
    fileScopes: [
      {
        id: "scope:home",
        label: "Bot folder",
        available: true,
        kind: "bot_home",
      },
    ],
    shellAvailable: true,
    connections: connectionOptions,
    skills: [],
    otherCapabilities: [],
    notice: {
      version: BOT_FULL_ACCESS_NOTICE_VERSION,
      requiresAcknowledgement: false,
      acceptedAt: "2026-08-23T00:00:00.000Z",
      acceptedDecision: "continue_full",
    },
  };
  return {
    catalog: publicCatalog,
    resources: {
      providers: [
        {
          option: publicCatalog.providers[0]!,
          sourceId: "provider:exact",
          connectionFingerprint: "1".repeat(64),
          exactFingerprint: "2".repeat(64),
          models: [
            {
              option: publicCatalog.providers[0]!.models[0]!,
              sourceId: "model:exact",
              modelFingerprint: "3".repeat(64),
              exactFingerprint: "4".repeat(64),
            },
          ],
        },
      ],
      fileScopes: [],
      shell: {
        available: true,
        shellFingerprint: "a".repeat(64),
        exactFingerprint: "b".repeat(64),
      },
      connections: connections.map(({ sourceId }, index) => ({
        option: connectionOptions[index]!,
        sourceId,
        connectionFingerprint: "c".repeat(64),
        toolsetFingerprint: "d".repeat(64),
        exactFingerprint: "e".repeat(64),
        tools: [],
      })),
      skills: [],
      otherCapabilities: [],
    },
  };
}

function bot(id: string, overrides: Partial<BotDefinition> = {}): BotDefinition {
  return {
    id,
    revision: `botrev:${id}`,
    name: "Planner",
    description: "Keeps projects moving",
    instructions: "Help plan projects.",
    avatar: { version: 1, shape: "wisp", color: "lilac" },
    createdAt: 1,
    updatedAt: 1,
    ...overrides,
  };
}

function fixture(
  options: {
    bots?: BotDefinition[];
    pending?: BotLifecycleOperation[];
    failIdentityCreate?: boolean;
    migrationSealed?: boolean;
    failModelWriteOnce?: boolean;
    failJournalOnceAfter?: { method: "checkpoint" | "complete"; stage: BotLifecycleStage };
    failPendingReadAfterEvent?: string;
    /** One invalidation decision per acquired runtime inventory lease. */
    inventoryLeaseInvalidationPlan?: boolean[];
    /** Sequential catalog revisions per snapshot call; last value repeats. */
    catalogRevisionPlan?: string[];
    /** MCP connections the catalog offers. */
    connections?: FixtureConnection[];
  } = {},
) {
  const events: string[] = [];
  const catalogTargets: Array<string | undefined> = [];
  const policyCatalogRevisions: string[] = [];
  const policyAccesses: BotAccessUpdate[] = [];
  const bindCatalogRevisions: string[] = [];
  const catalogRetainedProviders: Array<
    | readonly {
        sourceProviderId: string;
        sourceModelId: string;
      }[]
    | undefined
  > = [];
  const bots = [...(options.bots ?? [])];
  const chats = new Map<string, Chat>();
  const policies = new Map<string, BotAccessView>();
  const authorityStatuses = new Map<string, "active" | "archived">(
    bots.map((entry) => [
      entry.id,
      (entry as { archivedAt?: number }).archivedAt === undefined ? "active" : "archived",
    ]),
  );
  const chatPolicies = new Map<string, BotChatAccessView>();
  const botBindings = new Map<string, unknown>();
  const modelAuthorities = new Map<
    string,
    {
      selection: { providerId: string; modelId: string };
      binding: { sourceProviderId: string; sourceModelId: string };
    }
  >();
  const homes = new Map<string, { botId: string; workspaceId: string; createdAt: number }>();
  const pending = new Map((options.pending ?? []).map((entry) => [entry.operationId, entry]));
  let revision = 0;
  let identityRevision = 0;
  let journalFailureRemaining = options.failJournalOnceAfter ? 1 : 0;
  let modelWriteFailureRemaining = options.failModelWriteOnce ? 1 : 0;
  let migrationSealed = options.migrationSealed === true;
  // Sequential revisions handed to audience-facing catalog snapshots; the
  // final value repeats. Simulates per-build revision churn from live
  // credential probes without touching runtime-snapshot consumers.
  const revisionPlan = [...(options.catalogRevisionPlan ?? [])];
  let lastPlannedRevision = CATALOG_REVISION;
  const plannedCatalog = (): BotCapabilityCatalogSnapshot => {
    lastPlannedRevision = revisionPlan.shift() ?? lastPlannedRevision;
    const snapshot = catalog(options.connections);
    return { ...snapshot, catalog: { ...snapshot.catalog, revision: lastPlannedRevision } };
  };
  const inventoryInvalidationPlan = [...(options.inventoryLeaseInvalidationPlan ?? [])];
  let inventoryLeaseAcquisitions = 0;

  const botPolicy = (botId: string): BotAccessView => ({
    botId,
    accessMode: "full",
    revision: `revision:policy:${++revision}`,
    policyEpoch: "epoch:1",
    summary: "Full",
  });

  const chatPolicy = (botId: string, chatId: string): BotChatAccessView => ({
    botId,
    chatId,
    mode: "inherit",
    revision: `revision:chat:${++revision}`,
    botPolicyRevision: policies.get(botId)?.revision ?? "revision:policy:missing",
    summary: "Full",
  });

  const lifecycleJournal = {
    async begin(input: BotLifecycleBeginInput) {
      const operation: BotLifecycleOperation = {
        ...input,
        stage: "prepared",
        startedAt: 1,
        updatedAt: 1,
      };
      pending.set(input.operationId, operation);
      events.push(`journal:begin:${input.kind}`);
      return { status: "pending" as const, operation };
    },
    async checkpoint(operationId: string, expected: BotLifecycleStage, next: BotLifecycleStage) {
      const operation = pending.get(operationId);
      assert.ok(operation);
      assert.equal(operation.stage, expected);
      const updated = { ...operation, stage: next, updatedAt: operation.updatedAt + 1 };
      pending.set(operationId, updated);
      events.push(`journal:${next}`);
      if (
        journalFailureRemaining > 0 &&
        options.failJournalOnceAfter?.method === "checkpoint" &&
        options.failJournalOnceAfter.stage === next
      ) {
        journalFailureRemaining -= 1;
        throw new Error("journal checkpoint committed then disconnected");
      }
      return updated;
    },
    async complete(operationId: string, expected: BotLifecycleStage) {
      assert.equal(pending.get(operationId)?.stage, expected);
      pending.delete(operationId);
      events.push("journal:complete");
      if (
        journalFailureRemaining > 0 &&
        options.failJournalOnceAfter?.method === "complete" &&
        options.failJournalOnceAfter.stage === expected
      ) {
        journalFailureRemaining -= 1;
        throw new Error("journal completion committed then disconnected");
      }
    },
    async rollback(operationId: string, expected: BotLifecycleStage) {
      assert.equal(pending.get(operationId)?.stage, expected);
      pending.delete(operationId);
      events.push("journal:rollback");
    },
    async listPending() {
      if (options.failPendingReadAfterEvent && events.includes(options.failPendingReadAfterEvent)) {
        throw new Error("journal unavailable during live recovery");
      }
      return [...pending.values()];
    },
  };

  const deps = {
    botStore: {
      async list() {
        return bots.filter((entry) => (entry as { archivedAt?: number }).archivedAt === undefined);
      },
      async get(id: string) {
        return (
          bots.find(
            (entry) =>
              entry.id === id && (entry as { archivedAt?: number }).archivedAt === undefined,
          ) ?? null
        );
      },
      async storedIds() {
        return bots.map(({ id }) => id);
      },
      async legacyArchivedIds() {
        return bots
          .filter((entry) => (entry as { archivedAt?: number }).archivedAt !== undefined)
          .map(({ id }) => id);
      },
      async delete(id: string) {
        const index = bots.findIndex((entry) => entry.id === id);
        events.push("identity:delete");
        if (index < 0) return false;
        bots.splice(index, 1);
        return true;
      },
      async createWithId(id: string, input: Omit<BotDefinition, "id" | "createdAt" | "updatedAt">) {
        events.push("identity:create");
        if (options.failIdentityCreate) throw new Error("identity failed");
        const created = bot(id, input);
        bots.push(created);
        return created;
      },
      async update(input: BotDefinition & { expectedRevision?: string }) {
        const index = bots.findIndex(({ id }) => id === input.id);
        const current = bots[index]!;
        if (input.expectedRevision && current.revision !== input.expectedRevision) {
          throw new Error("This Bot changed on another surface. Refresh it and try again.");
        }
        const updated = {
          ...current,
          ...input,
          revision: `botrev:${input.id}:${++identityRevision}`,
          updatedAt: current.updatedAt + 1,
        };
        bots[index] = updated;
        events.push("identity:update");
        return updated;
      },
    },
    chatStore: {
      async list() {
        return [...chats.values()];
      },
      async get(id: string) {
        return chats.get(id) ?? null;
      },
      async listByBot(botId: string) {
        return [...chats.values()].filter((entry) => entry.botId === botId);
      },
      async create(input: {
        id?: string;
        title?: string;
        workspaceId?: string;
        botId?: string;
        providerId?: string;
        model?: string;
        assertCurrent?: () => void;
      }) {
        input.assertCurrent?.();
        events.push("chat:create");
        const created: Chat = {
          id: input.id!,
          title: input.title!,
          workspaceId: input.workspaceId,
          botId: input.botId,
          providerId: input.providerId,
          model: input.model,
          createdAt: 1,
          updatedAt: 1,
          messages: [],
        };
        chats.set(created.id, created);
        return created;
      },
      async copyVisibleHistory(input: {
        sourceChatId: string;
        targetChatId?: string;
        expectedWorkspaceId?: string;
        targetWorkspaceId?: string;
        assertCurrent?: () => void;
      }) {
        input.assertCurrent?.();
        events.push("chat:copy");
        const source = chats.get(input.sourceChatId)!;
        assert.equal(source.workspaceId, input.expectedWorkspaceId);
        const copied = {
          ...source,
          id: input.targetChatId!,
          workspaceId: input.targetWorkspaceId ?? source.workspaceId,
          messages: [...source.messages],
        };
        chats.set(copied.id, copied);
        return copied;
      },
      async remove(id: string, assertCurrent?: (chat: Chat | null) => void | Promise<void>) {
        const current = chats.get(id) ?? null;
        await assertCurrent?.(current);
        events.push("chat:remove");
        chats.delete(id);
      },
      async clearMessages(id: string, assertCurrent?: (chat: Chat) => void | Promise<void>) {
        const current = chats.get(id);
        if (!current) return false;
        await assertCurrent?.(current);
        events.push("chat:clear");
        const changed = current.messages.length > 0;
        current.messages = [];
        return changed;
      },
      async setBotModelSelection(
        id: string,
        providerId: string,
        model: string,
        assertCurrent?: (chat: Chat) => void | Promise<void>,
      ) {
        const current = chats.get(id)!;
        await assertCurrent?.(current);
        if (modelWriteFailureRemaining > 0) {
          modelWriteFailureRemaining -= 1;
          throw new Error("chat model write interrupted");
        }
        current.providerId = providerId;
        current.model = model;
        events.push("chat:model-update");
        return current;
      },
    },
    capabilityStore: {
      async initialize() {
        events.push("policy:initialize");
      },
      async noticeStatus() {
        return catalog().catalog.notice;
      },
      async acknowledgeNotice() {
        return catalog().catalog.notice;
      },
      async revokeNoticeAudience() {
        return true;
      },
      async auditBotInventory(botIds: readonly string[]) {
        return {
          complete: botIds.every((id) => policies.has(id)),
          missingBotIds: botIds.filter((id) => !policies.has(id)),
          orphanedBotIds: [...policies.keys()].filter((id) => !botIds.includes(id)),
        };
      },
      async migrateLegacyBotsToFull(input: {
        botIds: readonly string[];
        chats?: readonly { chatId: string; botId: string }[];
      }) {
        events.push("policy:migrate-full");
        for (const id of input.botIds) {
          const expected = "active";
          if (!policies.has(id)) {
            policies.set(id, botPolicy(id));
            authorityStatuses.set(id, expected);
          } else if (authorityStatuses.get(id) !== expected) {
            throw new BotCapabilityUnavailableError("authority mismatch");
          }
        }
        for (const chat of input.chats ?? []) {
          if (!chatPolicies.has(chat.chatId)) {
            chatPolicies.set(chat.chatId, chatPolicy(chat.botId, chat.chatId));
          }
        }
        return input.botIds.map((id) => policies.get(id)!);
      },
      async getBotPolicy(id: string) {
        const value = policies.get(id);
        if (!value) throw new Error("missing policy");
        return value;
      },
      async getBotAuthorityStatus(id: string) {
        const value = authorityStatuses.get(id);
        if (!value || !policies.has(id)) throw new Error("missing policy authority");
        return value;
      },
      async assertBotAuthorityMatchesIdentity(input: { botId: string; archived: boolean }) {
        const value = authorityStatuses.get(input.botId);
        const expected = input.archived ? "archived" : "active";
        if (value !== expected) throw new BotCapabilityUnavailableError("authority mismatch");
      },
      async deleteBotAuthority(id: string) {
        events.push("policy:delete");
        const removed = policies.delete(id);
        authorityStatuses.delete(id);
        for (const [chatId, value] of chatPolicies) {
          if (value.botId === id) chatPolicies.delete(chatId);
        }
        return removed;
      },
      async getBotBinding(id: string) {
        return botBindings.get(id);
      },
      async getBotModelAuthority(id: string) {
        return modelAuthorities.get(id);
      },
      async assertAuthorityBindingsCurrent(input: { botId: string }) {
        if (!botBindings.has(input.botId)) {
          throw new BotCapabilityUnavailableError("missing binding");
        }
        events.push("policy:validate-current-binding");
        return botBindings.get(input.botId);
      },
      async admit(input: { botId: string; chatId?: string }) {
        if (
          authorityStatuses.get(input.botId) !== "active" ||
          (input.chatId !== undefined && !chatPolicies.has(input.chatId))
        ) {
          throw new BotCapabilityUnavailableError("authority unavailable");
        }
        events.push("policy:admit");
        return {
          policy: {},
          lease: {
            release() {
              events.push("policy:release");
            },
          },
        };
      },
      async createBotPolicy(input: {
        botId: string;
        access: BotAccessUpdate;
        binding?: { provider?: { sourceProviderId: string; sourceModelId: string } };
        modelBinding?: { sourceProviderId: string; sourceModelId: string };
      }) {
        policyCatalogRevisions.push(input.access.catalogRevision);
        policyAccesses.push(input.access);
        events.push(input.binding ? "policy:create:bound" : "policy:create");
        const value = botPolicy(input.botId);
        policies.set(input.botId, value);
        authorityStatuses.set(input.botId, "active");
        const provider =
          input.access.accessMode === "custom" ? input.binding?.provider : input.modelBinding;
        const providerId =
          input.access.accessMode === "custom"
            ? input.access.custom.providerId
            : input.access.providerId;
        const modelId =
          input.access.accessMode === "custom" ? input.access.custom.modelId : input.access.modelId;
        if (provider && providerId && modelId) {
          modelAuthorities.set(input.botId, {
            selection: { providerId, modelId },
            binding: provider,
          });
        }
        return value;
      },
      async updateBotPolicy(input: {
        botId: string;
        expectedRevision: string;
        access: BotAccessUpdate;
        binding?: {
          version?: number;
          provider?: { sourceProviderId: string; sourceModelId: string };
        };
        modelBinding?: { sourceProviderId: string; sourceModelId: string };
      }) {
        policyCatalogRevisions.push(input.access.catalogRevision);
        const current = policies.get(input.botId);
        if (!current) throw new BotCapabilityUnavailableError("missing policy");
        if (current.revision !== input.expectedRevision) {
          throw new Error("This Bot access changed on another surface. Refresh it and try again.");
        }
        if (input.access.accessMode === "custom") {
          assert.equal((input.binding as { version?: number }).version, 1);
          events.push("policy:validate-binding");
        } else {
          assert.equal(input.binding, undefined);
        }
        events.push(input.binding ? "policy:update:bound" : "policy:update");
        const issued = botPolicy(input.botId);
        const value: BotAccessView =
          input.access.accessMode === "custom"
            ? {
                ...issued,
                accessMode: "custom",
                custom: structuredClone(input.access.custom),
              }
            : issued;
        if (input.binding) botBindings.set(input.botId, input.binding);
        else botBindings.delete(input.botId);
        const provider =
          input.access.accessMode === "custom"
            ? input.binding?.provider
            : (input.modelBinding ?? modelAuthorities.get(input.botId)?.binding);
        const providerId =
          input.access.accessMode === "custom"
            ? input.access.custom.providerId
            : (input.access.providerId ?? modelAuthorities.get(input.botId)?.selection.providerId);
        const modelId =
          input.access.accessMode === "custom"
            ? input.access.custom.modelId
            : (input.access.modelId ?? modelAuthorities.get(input.botId)?.selection.modelId);
        if (provider && providerId && modelId) {
          modelAuthorities.set(input.botId, {
            selection: { providerId, modelId },
            binding: provider,
          });
        }
        policies.set(input.botId, value);
        return value;
      },
      async getChatPolicy(id: string) {
        const value = chatPolicies.get(id);
        if (!value) throw new BotCapabilityUnavailableError("missing chat policy");
        return value;
      },
      async createChatPolicy(input: { botId: string; chatId: string }) {
        events.push("chat-policy:create");
        const value = chatPolicy(input.botId, input.chatId);
        chatPolicies.set(input.chatId, value);
        return value;
      },
      async updateChatPolicy(input: {
        chatId: string;
        access?: {
          mode: "inherit" | "custom";
          custom?: BotChatAccessView extends never ? never : unknown;
        };
      }) {
        events.push("chat-policy:update");
        const current = chatPolicies.get(input.chatId)!;
        const custom =
          input.access?.mode === "custom"
            ? (input.access.custom as Extract<BotChatAccessView, { mode: "custom" }>["custom"])
            : undefined;
        const next: BotChatAccessView = custom
          ? {
              ...current,
              mode: "custom",
              custom: structuredClone(custom),
              revision: `revision:chat:${++revision}`,
            }
          : current;
        chatPolicies.set(input.chatId, next);
        return next;
      },
      async copyChatPolicy(input: { botId: string; targetChatId: string }) {
        events.push("chat-policy:copy");
        const value = chatPolicy(input.botId, input.targetChatId);
        chatPolicies.set(input.targetChatId, value);
        return value;
      },
      async deleteChatPolicy(input: { chatId: string }) {
        events.push("chat-policy:delete");
        return chatPolicies.delete(input.chatId);
      },
      async rollbackUncommittedBotPolicy(input: { botId: string }) {
        events.push("policy:rollback");
        authorityStatuses.delete(input.botId);
        return policies.delete(input.botId);
      },
      invalidateBotAuthority() {
        events.push("policy:fence");
      },
      invalidateChatAuthority() {
        events.push("chat-policy:fence");
      },
    },
    catalog: {
      async snapshot(input?: {
        retainedBindings?: readonly unknown[];
        retainedProviders?: readonly { sourceProviderId: string; sourceModelId: string }[];
        botId?: string;
      }) {
        catalogTargets.push(input?.botId);
        catalogRetainedProviders.push(input?.retainedProviders);
        if (input?.retainedBindings?.length) events.push("catalog:retained-binding");
        return plannedCatalog();
      },
      async snapshotForRuntime(input?: {
        botId?: string;
        retainedProviders?: readonly { sourceProviderId: string; sourceModelId: string }[];
      }) {
        catalogTargets.push(input?.botId);
        catalogRetainedProviders.push(input?.retainedProviders);
        return catalog();
      },
      // A saved binding marked `drifted` stands for approved facts that changed
      // since; `reconcileStates` answers each reconcile in turn.
      async reconcile(binding: unknown) {
        const saved = binding as { drifted?: boolean; reconcileStates?: string[] };
        return { state: saved.reconcileStates?.shift() ?? (saved.drifted ? "drifted" : "ready") };
      },
      async bindCustom(input?: {
        botId?: string;
        snapshot?: BotCapabilityCatalogSnapshot;
        catalogRevision?: string;
      }) {
        if (!input?.snapshot) catalogTargets.push(input?.botId);
        if (input?.catalogRevision !== undefined) bindCatalogRevisions.push(input.catalogRevision);
        events.push("catalog:bind-custom");
        return {
          version: 1,
          provider: {
            sourceProviderId: "provider:exact",
            sourceModelId: "model:exact",
          },
        };
      },
    },
    managedWorkspace: {
      reserve(botId: string) {
        return { botId, workspaceId: WORKSPACE_ID, createdAt: 1 };
      },
      async provision(botId: string, reservation?: { workspaceId: string; createdAt: number }) {
        events.push("home:provision");
        const value = {
          botId,
          workspaceId: reservation?.workspaceId ?? WORKSPACE_ID,
          createdAt: reservation?.createdAt ?? 1,
        };
        homes.set(botId, value);
        return { ...value, homePath: `/private/${value.workspaceId}` };
      },
      async reconcileProvision(reservation: {
        botId: string;
        workspaceId: string;
        createdAt: number;
      }) {
        events.push("home:reconcile");
        homes.set(reservation.botId, reservation);
        return { ...reservation, homePath: `/private/${reservation.workspaceId}` };
      },
      async resolve(botId: string) {
        const value = homes.get(botId);
        if (!value) throw new Error("missing home");
        if (value.botId !== botId) throw new Error("corrupt home");
        return { ...value, homePath: `/private/${value.workspaceId}` };
      },
      async listBindings() {
        return [...homes.values()];
      },
      async audit() {
        events.push("home:audit");
      },
      async rollbackProvision(input: { botId: string }) {
        events.push("home:rollback");
        homes.delete(input.botId);
      },
      async deleteHome(botId: string) {
        events.push("home:delete");
        return homes.delete(botId);
      },
    },
    lifecycleJournal,
    migrationSeal: {
      async isSealed() {
        return migrationSealed;
      },
      async seal() {
        migrationSealed = true;
        events.push("migration:seal");
      },
    },
    mutationGate: new BotMutationGate(),
    ...(options.inventoryLeaseInvalidationPlan
      ? (() => {
          return {
            inventoryLeases: {
              acquire() {
                inventoryLeaseAcquisitions += 1;
                const alreadyInvalidated = inventoryInvalidationPlan.shift() ?? false;
                return {
                  assertCurrent() {
                    if (alreadyInvalidated) {
                      throw new BotRuntimeInventoryLeaseInvalidError();
                    }
                  },
                  release() {},
                };
              },
            },
          };
        })()
      : {}),
    mintBotId: () => "bot:new",
    mintChatId: (() => {
      let sequence = 0;
      return () => `chat:${++sequence}`;
    })(),
    mintOperationId: (() => {
      let sequence = 0;
      return () => `operation:${++sequence}`;
    })(),
  } as unknown as BotApplicationDependencies;

  return {
    service: createBotApplicationService(deps),
    deps,
    events,
    bots,
    chats,
    policies,
    authorityStatuses,
    chatPolicies,
    botBindings,
    modelAuthorities,
    homes,
    pending,
    catalogTargets,
    catalogRetainedProviders,
    policyCatalogRevisions,
    policyAccesses,
    bindCatalogRevisions,
    inventoryLeaseAcquisitions: () => inventoryLeaseAcquisitions,
  };
}

test("initialization migrates legacy Bots to explicit Full and gives each exactly one hidden home", async () => {
  const app = fixture({ bots: [bot("bot:legacy")] });
  await app.service.initialize();
  assert.equal(app.policies.get("bot:legacy")?.accessMode, "full");
  assert.equal(app.homes.size, 1);
  assert.equal(app.homes.get("bot:legacy")?.workspaceId, WORKSPACE_ID);
  assert.deepEqual(app.events, [
    "policy:initialize",
    "policy:migrate-full",
    "catalog:bind-custom",
    "policy:update",
    "journal:begin:create_bot",
    "home:reconcile",
    "journal:workspace_provisioned",
    "journal:policy_committed",
    "journal:identity_committed",
    "journal:complete",
    "home:audit",
    "migration:seal",
  ]);
});

test("identity updates require a live Bot, exact revision, managed home, and policy", async () => {
  const active = bot("bot:update");
  const archived = bot("bot:archived-update", { archivedAt: 2 } as never);
  const app = fixture({ bots: [active, archived] });
  await app.service.initialize();
  app.events.length = 0;

  const input: BotUpdateInput = {
    id: active.id,
    expectedRevision: active.revision,
    name: "Updated planner",
    description: "Keeps the current plan moving",
    instructions: "Keep the plan current.",
    avatar: { version: 1, shape: "orb", color: "sky" },
  };
  const updated = await app.service.updateBot(input);
  assert.equal(updated.name, input.name);
  assert.notEqual(updated.revision, input.expectedRevision);
  assert.deepEqual(app.events, ["identity:update"]);

  await assert.rejects(
    app.service.updateBot({ ...input, name: "Stale writer" }),
    /changed on another surface/u,
  );
  assert.equal(app.bots.find(({ id }) => id === active.id)?.name, input.name);

  await assert.rejects(
    app.service.updateBot({ ...input, id: archived.id, expectedRevision: archived.revision }),
    /no longer available/u,
  );
  await assert.rejects(
    app.service.updateBot({ ...input, id: "bot:missing" }),
    /no longer available/u,
  );

  app.homes.delete(active.id);
  await assert.rejects(
    app.service.updateBot({ ...input, expectedRevision: updated.revision }),
    /missing home/u,
  );
  app.homes.set(active.id, {
    botId: "bot:wrong-owner",
    workspaceId: WORKSPACE_ID,
    createdAt: 1,
  });
  await assert.rejects(
    app.service.updateBot({ ...input, expectedRevision: updated.revision }),
    /corrupt home/u,
  );
  app.homes.set(active.id, { botId: active.id, workspaceId: WORKSPACE_ID, createdAt: 1 });
  app.policies.delete(active.id);
  await assert.rejects(
    app.service.updateBot({ ...input, expectedRevision: updated.revision }),
    /missing policy/u,
  );
});

test("identity updates serialize under the Bot mutation gate", async () => {
  const owner = bot("bot:serialized-update");
  const app = fixture({ bots: [owner] });
  await app.service.initialize();
  app.events.length = 0;

  const originalUpdate = app.deps.botStore.update.bind(app.deps.botStore);
  let releaseFirst!: () => void;
  const held = new Promise<void>((resolve) => {
    releaseFirst = resolve;
  });
  app.deps.botStore.update = async (input) => {
    app.events.push(`identity:update-start:${input.name}`);
    if (input.name === "First") await held;
    return originalUpdate(input);
  };
  const base: BotUpdateInput = {
    id: owner.id,
    expectedRevision: owner.revision,
    name: "First",
    instructions: owner.instructions,
    avatar: owner.avatar,
  };
  const first = app.service.updateBot(base);
  await new Promise<void>((resolve) => setImmediate(resolve));
  const second = app.service.updateBot({ ...base, name: "Second" });
  await new Promise<void>((resolve) => setImmediate(resolve));
  assert.deepEqual(app.events, ["identity:update-start:First"]);

  releaseFirst();
  const firstResult = await first;
  await assert.rejects(second, /changed on another surface/u);
  assert.equal(firstResult.name, "First");
  assert.deepEqual(app.events, [
    "identity:update-start:First",
    "identity:update",
    "identity:update-start:Second",
  ]);
});

test("Bot access updates use a scoped catalog and publish only a validated private binding", async () => {
  const owner = bot("bot:access-update");
  const app = fixture({ bots: [owner] });
  await app.service.initialize();
  app.events.length = 0;
  app.catalogTargets.length = 0;

  const originalRevision = app.policies.get(owner.id)!.revision;
  const custom: BotAccessUpdate = {
    accessMode: "custom",
    catalogRevision: CATALOG_REVISION,
    custom: {
      providerId: "provider:opaque",
      modelId: "model:opaque",
      fileScopeIds: ["scope:home"],
      shellEnabled: false,
      connectionIds: [],
      skillIds: [],
      otherCapabilityIds: [],
    },
  };
  const customResult = await app.service.updateBotAccess({
    audienceId: "device:a",
    botId: owner.id,
    expectedRevision: originalRevision,
    access: custom,
  });

  assert.equal(customResult.accessMode, "custom");
  assert.deepEqual(customResult.custom, custom.custom);
  assert.deepEqual(app.catalogTargets, [owner.id]);
  assert.ok(
    app.events.indexOf("catalog:bind-custom") < app.events.indexOf("policy:validate-binding") &&
      app.events.indexOf("policy:validate-binding") < app.events.indexOf("policy:update:bound"),
  );

  app.events.length = 0;
  app.catalogTargets.length = 0;
  const fullResult = await app.service.updateBotAccess({
    audienceId: "device:a",
    botId: owner.id,
    expectedRevision: customResult.revision,
    access: {
      accessMode: "full",
      catalogRevision: CATALOG_REVISION,
      confirmedForeground: true,
    },
  });

  assert.equal(fullResult.accessMode, "full");
  assert.deepEqual(app.catalogTargets, [owner.id]);
  assert.deepEqual(app.events, ["policy:update"]);

  await assert.rejects(
    app.service.updateBotAccess({
      audienceId: "device:a",
      botId: owner.id,
      expectedRevision: customResult.revision,
      access: {
        accessMode: "full",
        catalogRevision: CATALOG_REVISION,
        confirmedForeground: true,
      },
    }),
    /changed on another surface/u,
  );
  assert.equal(app.policies.get(owner.id)?.revision, fullResult.revision);
  assert.equal(app.policies.get(owner.id)?.accessMode, "full");
});

test("Add to this Bot grants one connected app to Custom access and nothing else", async () => {
  const owner = bot("bot:add-connection");
  const app = fixture({
    bots: [owner],
    connections: [
      { id: "connection:notion", sourceId: "mcp-preset-notion", available: true },
      { id: "connection:github", sourceId: "mcp-preset-github", available: false },
    ],
  });
  await app.service.initialize();

  assert.equal(
    await app.service.grantBotConnection({
      audienceId: "device:a",
      botId: owner.id,
      sourceId: "mcp-preset-notion",
    }),
    "already_allowed",
    "Full access already uses every enabled connection",
  );
  assert.equal(app.policies.get(owner.id)?.accessMode, "full");
  assert.equal(await app.service.botLacksConnection(owner.id, "mcp-preset-notion"), false);

  const custom = await app.service.updateBotAccess({
    audienceId: "device:a",
    botId: owner.id,
    expectedRevision: app.policies.get(owner.id)!.revision,
    access: {
      accessMode: "custom",
      catalogRevision: CATALOG_REVISION,
      custom: {
        providerId: "provider:opaque",
        modelId: "model:opaque",
        fileScopeIds: ["scope:home"],
        shellEnabled: false,
        connectionIds: [],
        skillIds: [],
        otherCapabilityIds: [],
      },
    },
  });
  app.botBindings.set(owner.id, { version: 1, connections: [] });
  assert.equal(await app.service.botLacksConnection(owner.id, "mcp-preset-notion"), true);

  await assert.rejects(
    app.service.grantBotConnection({
      audienceId: "device:a",
      botId: owner.id,
      sourceId: "mcp-preset-github",
    }),
    /Connect this app in Aiden first/u,
  );
  assert.equal(
    app.policies.get(owner.id)?.revision,
    custom.revision,
    "a refused add changes nothing",
  );

  assert.equal(
    await app.service.grantBotConnection({
      audienceId: "device:a",
      botId: owner.id,
      sourceId: "mcp-preset-notion",
    }),
    "added",
  );
  const added = app.policies.get(owner.id)!;
  assert.equal(added.accessMode, "custom");
  assert.deepEqual(added.custom, { ...custom.custom, connectionIds: ["connection:notion"] });

  assert.equal(
    await app.service.grantBotConnection({
      audienceId: "device:a",
      botId: owner.id,
      sourceId: "mcp-preset-notion",
    }),
    "already_allowed",
  );
  assert.equal(app.policies.get(owner.id)?.revision, added.revision, "a second tap is a no-op");
});

test("Add to this Bot refuses to re-approve another app whose tools changed since access was saved", async () => {
  const owner = bot("bot:add-connection-drift");
  const app = fixture({
    bots: [owner],
    connections: [
      { id: "connection:notion", sourceId: "mcp-preset-notion", available: true },
      { id: "connection:linear", sourceId: "mcp-preset-linear", available: true },
    ],
  });
  await app.service.initialize();
  const custom = await app.service.updateBotAccess({
    audienceId: "device:a",
    botId: owner.id,
    expectedRevision: app.policies.get(owner.id)!.revision,
    access: {
      accessMode: "custom",
      catalogRevision: CATALOG_REVISION,
      custom: {
        providerId: "provider:opaque",
        modelId: "model:opaque",
        fileScopeIds: [],
        shellEnabled: false,
        connectionIds: ["connection:linear"],
        skillIds: [],
        otherCapabilityIds: [],
      },
    },
  });
  // Linear was approved with tools that have since changed under the same id.
  const drifted = { version: 1, connections: [{ sourceId: "mcp-preset-linear" }], drifted: true };
  app.botBindings.set(owner.id, drifted);

  await assert.rejects(
    app.service.grantBotConnection({
      audienceId: "device:a",
      botId: owner.id,
      sourceId: "mcp-preset-notion",
    }),
    /changed since you last saved it/u,
  );
  assert.equal(app.policies.get(owner.id)?.revision, custom.revision, "nothing was re-approved");
  assert.deepEqual(app.policies.get(owner.id)?.custom?.connectionIds, ["connection:linear"]);
  assert.equal(app.botBindings.get(owner.id), drifted);

  // With Linear's saved approval still current, the same tap adds Notion.
  app.botBindings.set(owner.id, { version: 1, connections: [{ sourceId: "mcp-preset-linear" }] });
  assert.equal(
    await app.service.grantBotConnection({
      audienceId: "device:a",
      botId: owner.id,
      sourceId: "mcp-preset-notion",
    }),
    "added",
  );
  assert.deepEqual(app.policies.get(owner.id)?.custom?.connectionIds, [
    "connection:linear",
    "connection:notion",
  ]);
});

test("Add to this Bot checks the other apps' approvals again when the save retries on fresh inventory", async () => {
  const owner = bot("bot:add-connection-race");
  // The setup save takes the first lease; the grant's first save lease is
  // invalidated (inventory changed mid-save), so it retries on a third.
  const app = fixture({
    bots: [owner],
    connections: [
      { id: "connection:notion", sourceId: "mcp-preset-notion", available: true },
      { id: "connection:linear", sourceId: "mcp-preset-linear", available: true },
    ],
    inventoryLeaseInvalidationPlan: [false, true, false],
  });
  await app.service.initialize();
  const custom = await app.service.updateBotAccess({
    audienceId: "device:a",
    botId: owner.id,
    expectedRevision: app.policies.get(owner.id)!.revision,
    access: {
      accessMode: "custom",
      catalogRevision: CATALOG_REVISION,
      custom: {
        providerId: "provider:opaque",
        modelId: "model:opaque",
        fileScopeIds: [],
        shellEnabled: false,
        connectionIds: ["connection:linear"],
        skillIds: [],
        otherCapabilityIds: [],
      },
    },
  });
  // Linear still matched when the save began, and changed before it could commit.
  app.botBindings.set(owner.id, {
    version: 1,
    connections: [{ sourceId: "mcp-preset-linear" }],
    reconcileStates: ["ready", "drifted"],
  });

  await assert.rejects(
    app.service.grantBotConnection({
      audienceId: "device:a",
      botId: owner.id,
      sourceId: "mcp-preset-notion",
    }),
    /changed since you last saved it/u,
  );
  assert.equal(app.inventoryLeaseAcquisitions(), 3, "the refusal came from the retried save");
  assert.equal(app.policies.get(owner.id)?.revision, custom.revision, "nothing was re-approved");
  assert.deepEqual(app.policies.get(owner.id)?.custom?.connectionIds, ["connection:linear"]);
});

test("Edit Bot model updates the one persistent Full Access chat without rewriting history", async () => {
  const owner = bot("bot:model-edit");
  const app = fixture({ bots: [owner] });
  await app.service.initialize();
  app.modelAuthorities.set(owner.id, {
    selection: { providerId: "provider:old", modelId: "model:old" },
    binding: { sourceProviderId: "provider:old", sourceModelId: "model:old" },
  });
  const chat = await app.service.createChat({
    audienceId: "device:a",
    botId: owner.id,
    providerId: "provider:old",
    model: "model:old",
  });
  chat.messages.push({
    id: "existing-message",
    role: "user",
    content: "Keep this history",
    createdAt: 2,
  });
  const previousUpdatedAt = chat.updatedAt;
  app.events.length = 0;

  await app.service.updateBotAccess({
    audienceId: "device:a",
    botId: owner.id,
    expectedRevision: app.policies.get(owner.id)!.revision,
    access: {
      accessMode: "full",
      catalogRevision: CATALOG_REVISION,
      confirmedForeground: true,
      providerId: "provider:opaque",
      modelId: "model:opaque",
    },
  });

  const updated = app.chats.get(chat.id)!;
  assert.equal(updated.providerId, "provider:exact");
  assert.equal(updated.model, "model:exact");
  assert.equal(updated.updatedAt, previousUpdatedAt);
  assert.ok(updated.messages.some(({ content }) => content === "Keep this history"));
  assert.ok(app.events.includes("chat:model-update"));
  assert.deepEqual(await app.service.modelSelection("device:a", owner.id), {
    providerId: "provider:opaque",
    modelId: "model:opaque",
  });
});

test("an interrupted Bot model mirror is recovered from durable Bot settings", async () => {
  const owner = bot("bot:model-recovery");
  const app = fixture({ bots: [owner], failModelWriteOnce: true });
  await app.service.initialize();
  app.modelAuthorities.set(owner.id, {
    selection: { providerId: "provider:old", modelId: "model:old" },
    binding: { sourceProviderId: "provider:old", sourceModelId: "model:old" },
  });
  const chat = await app.service.createChat({
    audienceId: "device:a",
    botId: owner.id,
    providerId: "provider:old",
    model: "model:old",
  });

  await app.service.updateBotAccess({
    audienceId: "device:a",
    botId: owner.id,
    expectedRevision: app.policies.get(owner.id)!.revision,
    access: {
      accessMode: "full",
      catalogRevision: CATALOG_REVISION,
      confirmedForeground: true,
      providerId: "provider:opaque",
      modelId: "model:opaque",
    },
  });

  assert.equal(app.chats.get(chat.id)?.providerId, "provider:exact");
  assert.equal(app.chats.get(chat.id)?.model, "model:exact");
  assert.equal(app.pending.size, 0);
  assert.equal(app.events.filter((event) => event === "chat:model-update").length, 1);
});

test("Bot model save retries the complete transaction after runtime inventory invalidation", async () => {
  const owner = bot("bot:inventory-race");
  // createChat acquires the first healthy lease; the first access-save lease is
  // invalid and the bounded retry must acquire a third, fresh lease.
  const app = fixture({
    bots: [owner],
    inventoryLeaseInvalidationPlan: [false, true, false],
  });
  await app.service.initialize();
  app.modelAuthorities.set(owner.id, {
    selection: { providerId: "provider:old", modelId: "model:old" },
    binding: { sourceProviderId: "provider:old", sourceModelId: "model:old" },
  });
  await app.service.createChat({
    audienceId: "device:a",
    botId: owner.id,
    providerId: "provider:old",
    model: "model:old",
  });

  app.catalogTargets.length = 0;
  const policyUpdatesBeforeSave = app.events.filter((event) => event === "policy:update").length;
  const result = await app.service.updateBotAccess({
    audienceId: "device:a",
    botId: owner.id,
    expectedRevision: app.policies.get(owner.id)!.revision,
    access: {
      accessMode: "full",
      catalogRevision: CATALOG_REVISION,
      confirmedForeground: true,
      providerId: "provider:opaque",
      modelId: "model:opaque",
    },
  });

  assert.equal(result.accessMode, "full");
  assert.ok(app.events.includes("policy:update"));
  assert.ok(app.events.includes("chat:model-update"));
  assert.equal(app.inventoryLeaseAcquisitions(), 3);
  assert.deepEqual(app.catalogTargets, [owner.id, owner.id]);
  assert.equal(
    app.events.filter((event) => event === "policy:update").length,
    policyUpdatesBeforeSave + 1,
  );
});

test("Bot access save fails closed after bounded inventory retries", async () => {
  const owner = bot("bot:inventory-keeps-changing");
  const app = fixture({
    bots: [owner],
    inventoryLeaseInvalidationPlan: [true, true, true],
  });
  await app.service.initialize();
  const originalRevision = app.policies.get(owner.id)!.revision;
  const catalogWritesBeforeSave = app.policyCatalogRevisions.length;

  await assert.rejects(
    app.service.updateBotAccess({
      audienceId: "device:a",
      botId: owner.id,
      expectedRevision: originalRevision,
      access: {
        accessMode: "full",
        catalogRevision: CATALOG_REVISION,
        confirmedForeground: true,
      },
    }),
    BotRuntimeInventoryLeaseInvalidError,
  );

  assert.equal(app.inventoryLeaseAcquisitions(), 3);
  assert.equal(app.policies.get(owner.id)!.revision, originalRevision);
  assert.equal(app.policyCatalogRevisions.length, catalogWritesBeforeSave);
});

test("Bot access save re-bases a stale client catalog revision onto the current snapshot", async () => {
  const owner = bot("bot:stale-catalog");
  const app = fixture({
    bots: [owner],
    // The client loaded CATALOG_REVISION before the catalog changed.
    catalogRevisionPlan: ["catalog:churned"],
  });
  await app.service.initialize();
  app.modelAuthorities.set(owner.id, {
    selection: { providerId: "provider:old", modelId: "model:old" },
    binding: { sourceProviderId: "provider:old", sourceModelId: "model:old" },
  });
  app.chats.set("chat:canonical", {
    id: "chat:canonical",
    title: "Canonical",
    botId: owner.id,
    providerId: "provider:old",
    model: "model:old",
    messages: [],
    createdAt: 1,
    updatedAt: 1,
  } as unknown as Chat);
  app.chatPolicies.set("chat:canonical", {
    botId: owner.id,
    chatId: "chat:canonical",
    mode: "inherit",
    revision: "revision:chat:seed",
    botPolicyRevision: app.policies.get(owner.id)!.revision,
    summary: "Full",
  } as typeof app.chatPolicies extends Map<string, infer V> ? V : never);

  const result = await app.service.updateBotAccess({
    audienceId: "device:a",
    botId: owner.id,
    expectedRevision: app.policies.get(owner.id)!.revision,
    access: {
      accessMode: "full",
      catalogRevision: CATALOG_REVISION,
      confirmedForeground: true,
      providerId: "provider:opaque",
      modelId: "model:opaque",
    },
  });

  assert.equal(result.accessMode, "full");
  assert.equal(app.catalogTargets[app.catalogTargets.length - 1], owner.id);
  assert.equal(
    app.policyCatalogRevisions[app.policyCatalogRevisions.length - 1],
    "catalog:churned",
  );
  assert.equal(app.chats.get("chat:canonical")?.providerId, "provider:exact");
  assert.equal(app.chats.get("chat:canonical")?.model, "model:exact");
  assert.equal(app.events.filter((event) => event === "chat:model-update").length, 1);
});

test("Bot access save still re-bases and commits when catalog churn persists", async () => {
  const owner = bot("bot:churning-catalog");
  const app = fixture({
    bots: [owner],
    // The fresh snapshot differs from the client's revision; the save must
    // commit against the exact snapshot it actually read.
    catalogRevisionPlan: ["catalog:churn-a"],
  });
  await app.service.initialize();

  const result = await app.service.updateBotAccess({
    audienceId: "device:a",
    botId: owner.id,
    expectedRevision: app.policies.get(owner.id)!.revision,
    access: {
      accessMode: "full",
      catalogRevision: CATALOG_REVISION,
      confirmedForeground: true,
    },
  });

  assert.equal(result.accessMode, "full");
  assert.equal(app.catalogTargets[app.catalogTargets.length - 1], owner.id);
  assert.equal(
    app.policyCatalogRevisions[app.policyCatalogRevisions.length - 1],
    "catalog:churn-a",
  );
});

test("sealed policy or managed-home loss blocks instead of reminting Full authority", async () => {
  const app = fixture({ bots: [bot("bot:legacy")] });
  await app.service.initialize();

  app.policies.clear();
  await assert.rejects(
    createBotApplicationService(app.deps).initialize(),
    /access storage is missing/u,
  );

  app.policies.set("bot:legacy", {
    botId: "bot:legacy",
    accessMode: "full",
    revision: "revision:policy:restored",
    policyEpoch: "epoch:1",
    summary: "Full",
  });
  app.homes.clear();
  await assert.rejects(
    createBotApplicationService(app.deps).initialize(),
    /managed-home storage is missing/u,
  );
});

function seedChat(
  app: ReturnType<typeof fixture>,
  input: { id: string; botId: string; updatedAt: number; messages?: number },
): Chat {
  const chat: Chat = {
    id: input.id,
    title: input.id,
    workspaceId: WORKSPACE_ID,
    botId: input.botId,
    createdAt: 1,
    updatedAt: input.updatedAt,
    messages: Array.from({ length: input.messages ?? 0 }, (_, index) => ({
      id: `${input.id}:m${index}`,
      role: index % 2 === 0 ? ("user" as const) : ("assistant" as const),
      content: `message ${index}`,
      createdAt: index + 1,
    })),
  };
  app.chats.set(chat.id, chat);
  app.chatPolicies.set(chat.id, {
    botId: input.botId,
    chatId: chat.id,
    mode: "inherit",
    revision: `revision:chat:${chat.id}`,
    botPolicyRevision: app.policies.get(input.botId)?.revision ?? "revision:policy:missing",
    summary: "Full",
  });
  return chat;
}

test("Bot delete erases photo, browser, home, access and chats, then the record last", async () => {
  const owner = bot("bot:doomed");
  const survivor = bot("bot:survivor");
  const app = fixture({ bots: [owner, survivor] });
  const photos: string[] = [];
  const browsers: string[] = [];
  (app.deps as { deleteBotPhoto?: (botId: string) => Promise<void> }).deleteBotPhoto = async (
    botId,
  ) => {
    photos.push(botId);
    app.events.push("photo:delete");
  };
  (
    app.deps as { deleteBotBrowserProfile?: (botId: string) => Promise<void> }
  ).deleteBotBrowserProfile = async (botId) => {
    // Its tabs close while its home still resolves.
    assert.equal(app.homes.has(botId), true);
    browsers.push(botId);
    app.events.push("browser:delete");
  };
  await app.service.initialize();
  const chat = await app.service.createChat({ audienceId: "device:a", botId: owner.id });
  const kept = await app.service.createChat({ audienceId: "device:a", botId: survivor.id });
  app.events.length = 0;

  await app.service.deleteBot({ botId: owner.id });

  const order = [
    "photo:delete",
    "browser:delete",
    "home:delete",
    "policy:delete",
    "chat:remove",
    "identity:delete",
  ];
  assert.deepEqual(
    app.events.filter((event) => order.includes(event)),
    order,
  );
  assert.deepEqual(photos, [owner.id]);
  assert.deepEqual(browsers, [owner.id]);
  assert.deepEqual(
    (await app.service.list()).map(({ id }) => id),
    [survivor.id],
  );
  assert.equal(app.homes.has(owner.id), false);
  assert.equal(app.policies.has(owner.id), false);
  assert.equal(app.chats.has(chat.id), false);
  assert.equal(app.chatPolicies.has(chat.id), false);
  assert.equal(app.pending.size, 0);
  assert.equal(app.chats.has(kept.id), true);
  assert.equal(app.homes.has(survivor.id), true);

  app.events.length = 0;
  await app.service.deleteBot({ botId: owner.id });
  assert.deepEqual(app.events, [], "deleting a deleted Bot changes nothing");
});

test("Bot delete forgets that Bot's own approval rules and nobody else's, and an unreadable rule book never stops it", async () => {
  const owner = bot("bot:ruled");
  const survivor = bot("bot:kept");
  const app = fixture({ bots: [owner, survivor] });
  const book = new ApprovalRuleBook(memoryApprovalRuleStore());
  await book.add({
    target: { kind: "tool", tool: "browser_click" },
    decision: "block",
    owner: { kind: "bot", botId: owner.id },
  });
  await book.add({
    target: { kind: "tool", tool: "browser_click" },
    decision: "block",
    owner: { kind: "bot", botId: survivor.id },
  });
  await book.add({
    target: { kind: "site", host: "shop.example" },
    decision: "ask",
    owner: { kind: "mac" },
  });
  (
    app.deps as { forgetBotApprovalRules?: (botId: string) => Promise<void> }
  ).forgetBotApprovalRules = async (botId) => {
    await book.forgetOwner({ kind: "bot", botId });
  };
  await app.service.initialize();
  await app.service.deleteBot({ botId: owner.id });
  assert.deepEqual(
    (await book.list()).map((rule) => rule.owner),
    [{ kind: "bot", botId: survivor.id }, { kind: "mac" }],
  );

  (
    app.deps as { forgetBotApprovalRules?: (botId: string) => Promise<void> }
  ).forgetBotApprovalRules = async () => {
    throw new Error("Your approval rules couldn’t be read.");
  };
  await app.service.deleteBot({ botId: survivor.id });
  assert.deepEqual(
    (await app.service.list()).map(({ id }) => id),
    [],
    "the Bot is deleted all the same",
  );
});

test("an interrupted Bot delete keeps the Bot listed, and a retry finishes it", async () => {
  const owner = bot("bot:interrupted");
  const app = fixture({ bots: [owner] });
  await app.service.initialize();
  await app.service.createChat({ audienceId: "device:a", botId: owner.id });
  const chatStore = app.deps.chatStore as unknown as {
    remove: (...args: unknown[]) => Promise<void>;
  };
  const remove = chatStore.remove;
  chatStore.remove = async () => {
    throw new Error("disk went away");
  };

  await assert.rejects(app.service.deleteBot({ botId: owner.id }), /disk went away/u);
  assert.deepEqual(
    (await app.service.list()).map(({ id }) => id),
    [owner.id],
  );
  assert.deepEqual(
    [...app.pending.values()].map(({ kind }) => kind),
    ["delete_bot"],
  );

  chatStore.remove = remove;
  await app.service.deleteBot({ botId: owner.id });
  assert.deepEqual(await app.service.list(), []);
  assert.equal(app.chats.size, 0);
  assert.equal(app.pending.size, 0);
});

test("startup rolls a pending Bot delete forward", async () => {
  const owner = bot("bot:crashed-delete");
  const app = fixture({
    bots: [owner],
    pending: [
      {
        operationId: "operation:delete-crashed",
        kind: "delete_bot",
        botId: owner.id,
        subject: {},
        stage: "prepared",
        startedAt: 1,
        updatedAt: 1,
      },
    ],
  });
  // The crash happened after access and the home were already erased.
  await app.service.initialize();
  assert.deepEqual(await app.service.list(), []);
  assert.equal(app.bots.length, 0);
  assert.equal(app.pending.size, 0);
  assert.ok(app.events.includes("identity:delete"));
});

test("archived Bots left by an older release are erased at startup", async () => {
  const archived = bot("bot:archived-legacy", { archivedAt: 2 } as never);
  const live = bot("bot:live");
  const app = fixture({ bots: [archived, live] });
  app.policies.set(archived.id, {
    botId: archived.id,
    accessMode: "full",
    revision: "revision:policy:archived",
    policyEpoch: "epoch:2",
    summary: "Full",
  });
  app.authorityStatuses.set(archived.id, "archived");
  app.homes.set(archived.id, { botId: archived.id, workspaceId: WORKSPACE_ID, createdAt: 1 });
  const chat = seedChat(app, {
    id: "chat:archived",
    botId: archived.id,
    updatedAt: 2,
    messages: 2,
  });

  await app.service.initialize();

  assert.deepEqual(
    app.bots.map(({ id }) => id),
    [live.id],
  );
  assert.equal(app.policies.has(archived.id), false);
  assert.equal(app.homes.has(archived.id), false);
  assert.equal(app.chats.has(chat.id), false);
  assert.equal(app.chatPolicies.has(chat.id), false);
  assert.equal(app.policies.get(live.id)?.accessMode, "full");
  assert.equal(app.pending.size, 0);
});

test("a pending archive or restore from an older release erases its Bot and closes", async (t) => {
  for (const legacy of [
    { kind: "archive_bot" as const, stage: "authority_archived" as const },
    { kind: "restore_bot" as const, stage: "identity_restored" as const },
    { kind: "archive_bot" as const, stage: "identity_archived" as const },
  ]) {
    await t.test(`${legacy.kind} at ${legacy.stage}`, async () => {
      const current = bot(`bot:${legacy.kind}:${legacy.stage}`);
      const app = fixture({
        bots: [current],
        pending: [
          {
            operationId: `operation:${legacy.kind}`,
            kind: legacy.kind,
            botId: current.id,
            subject: { expectedRevision: current.revision },
            stage: legacy.stage,
            startedAt: 1,
            updatedAt: 1,
          },
        ],
      });
      app.homes.set(current.id, { botId: current.id, workspaceId: WORKSPACE_ID, createdAt: 1 });
      await app.service.initialize();
      assert.deepEqual(app.bots, []);
      assert.equal(app.homes.size, 0);
      assert.equal(app.pending.size, 0);
    });
  }
});

test("legacy Bot transcripts are wiped once, keeping only an empty canonical chat", async () => {
  const owner = bot("bot:wiped");
  const app = fixture({ bots: [owner] });
  let done = false;
  const journals: string[] = [];
  (app.deps as { legacyTranscriptWipe?: unknown }).legacyTranscriptWipe = {
    async isDone() {
      return done;
    },
    async markDone() {
      done = true;
    },
    async clearChatJournal(chatId: string) {
      journals.push(chatId);
    },
  };
  app.policies.set(owner.id, {
    botId: owner.id,
    accessMode: "full",
    revision: "revision:policy:wiped",
    policyEpoch: "epoch:1",
    summary: "Full",
  });
  app.authorityStatuses.set(owner.id, "active");
  const canonical = seedChat(app, {
    id: "chat:canonical",
    botId: owner.id,
    updatedAt: 9,
    messages: 4,
  });
  const historical = seedChat(app, {
    id: "chat:historical",
    botId: owner.id,
    updatedAt: 5,
    messages: 3,
  });

  await app.service.initialize();

  assert.deepEqual(app.chats.get(canonical.id)?.messages, []);
  assert.equal(app.chats.has(historical.id), false);
  assert.equal(app.chatPolicies.has(historical.id), false);
  assert.deepEqual(journals, [canonical.id]);
  assert.equal(done, true);
  assert.equal((await app.service.getCanonicalChat(owner.id))?.id, canonical.id);

  // A second start must not repeat the wipe.
  app.chats
    .get(canonical.id)!
    .messages.push({ id: "new", role: "user", content: "hi", createdAt: 10 });
  const restarted = createBotApplicationService(app.deps);
  await restarted.initialize();
  assert.equal(app.chats.get(canonical.id)?.messages.length, 1);
});

test("Bot creation commits home then policy then visible identity", async () => {
  const app = fixture();
  await app.service.initialize();
  app.events.length = 0;
  const created = await app.service.createBot({
    audienceId: "device:a",
    bot: {
      name: "Planner",
      instructions: "Plan carefully.",
      avatar: { version: 1, shape: "wisp", color: "lilac" },
    },
  });
  assert.equal(created.id, "bot:new");
  assert.ok(
    app.events.indexOf("home:provision") < app.events.indexOf("policy:create") &&
      app.events.indexOf("policy:create") < app.events.indexOf("identity:create"),
  );
  assert.equal(app.pending.size, 0);
});

test("only a creator that discloses Web Search grants it to a new Full Access Bot", async () => {
  const app = fixture();
  await app.service.initialize();
  const identity = (name: string) => ({
    name,
    instructions: "Help.",
    avatar: { version: 1 as const, shape: "wisp" as const, color: "lilac" as const },
  });
  await app.service.createBot({ audienceId: "device:a", bot: identity("Phone") });
  await app.service.createBot({
    audienceId: "device:a",
    botId: "bot:starter",
    bot: identity("Starter"),
    grantFullWebSearch: true,
  });
  await app.service.createBot({
    audienceId: "device:a",
    botId: "bot:declined",
    bot: identity("Declined"),
    access: {
      accessMode: "full",
      catalogRevision: "stale",
      confirmedForeground: true,
      webSearchEnabled: false,
    },
    grantFullWebSearch: true,
  });
  const web = app.policyAccesses.map((access) =>
    access.accessMode === "full" ? access.webSearchEnabled : "custom",
  );
  assert.deepEqual(web, [undefined, true, false]);
});

test("a paired device moving a Full Bot to Custom never adds Web search that Full did not grant", async () => {
  for (const fullWeb of [false, true]) {
    const app = fixture({ bots: [bot("bot:web")] });
    await app.service.initialize();
    // The catalog offers Web search (kind "web") beside another ordinary capability.
    const other = (id: string, kind: "web" | "browser") => ({
      option: { id, label: id === "other:web" ? "Web search" : "Browser", available: true },
      kind,
      capabilityFingerprint: "f".repeat(64),
      exactFingerprint: "e".repeat(64),
    });
    const snapshot = app.deps.catalog.snapshot.bind(app.deps.catalog);
    app.deps.catalog.snapshot = async (...args: Parameters<typeof snapshot>) => {
      const value = await snapshot(...args);
      value.resources.otherCapabilities = [
        other("other:browser", "browser"),
        other("other:web", "web"),
      ];
      value.catalog.otherCapabilities = value.resources.otherCapabilities.map(
        ({ option }) => option,
      );
      return value;
    };
    app.deps.capabilityStore.getBotWebSearchEnabled = async () => fullWeb;
    const custom = {
      providerId: "provider:opaque",
      modelId: "model:opaque",
      fileScopeIds: ["scope:home"],
      shellEnabled: true,
      connectionIds: [],
      skillIds: [],
      otherCapabilityIds: ["other:browser", "other:web"],
    };
    const update = (noWiderThanFull?: true) =>
      app.service.updateBotAccess({
        audienceId: "device:phone",
        botId: "bot:web",
        expectedRevision: app.policies.get("bot:web")!.revision,
        access: { accessMode: "custom", catalogRevision: CATALOG_REVISION, custom },
        ...(noWiderThanFull ? { noWiderThanFull } : {}),
      });
    const saved = await update(true);
    assert.deepEqual(
      saved.custom?.otherCapabilityIds,
      fullWeb ? ["other:browser", "other:web"] : ["other:browser"],
      `Full with web ${fullWeb ? "on" : "off"}`,
    );
    // Already Custom: a device's later change is not a Full conversion, so its explicit choice stands.
    const again = await update(true);
    assert.deepEqual(again.custom?.otherCapabilityIds, ["other:browser", "other:web"]);
  }
});

test("Bot creation retries its policy after a runtime inventory invalidation", async () => {
  // An MCP OAuth token refresh or provider credential write during the create
  // snapshot fences the first lease; the Bot must still be created once.
  const app = fixture({ inventoryLeaseInvalidationPlan: [true, false] });
  await app.service.initialize();

  const created = await app.service.createBot({
    audienceId: "device:a",
    bot: {
      name: "Chief",
      instructions: "Keep my week on track.",
      avatar: { version: 1, shape: "wisp", color: "lilac" },
    },
  });

  assert.equal(created.id, "bot:new");
  assert.equal(app.bots.filter(({ id }) => id === created.id).length, 1);
  assert.equal(app.homes.size, 1);
  assert.equal(app.pending.size, 0);
});

test("a post-identity journal failure is recovered live without duplicating the Bot", async () => {
  const app = fixture({
    failJournalOnceAfter: { method: "complete", stage: "identity_committed" },
  });
  await app.service.initialize();

  const created = await app.service.createBot({
    audienceId: "device:a",
    bot: {
      name: "One Bot",
      instructions: "Stay singular.",
      avatar: { version: 1, shape: "wisp", color: "lilac" },
    },
  });

  assert.equal(created.id, "bot:new");
  assert.equal(app.bots.filter(({ id }) => id === created.id).length, 1);
  assert.equal(app.homes.size, 1);
  assert.equal(app.pending.size, 0);
});

test("post-visible chat journal failures recover the exact chat in the live service", async () => {
  const owner = bot("bot:chat-live-recovery");
  const app = fixture({
    bots: [owner],
    failJournalOnceAfter: { method: "checkpoint", stage: "chat_committed" },
  });
  await app.service.initialize();

  const chat = await app.service.createChat({ audienceId: "device:a", botId: owner.id });

  assert.equal(chat.botId, owner.id);
  assert.equal(app.chats.size, 1);
  assert.equal(app.chatPolicies.size, 1);
  assert.equal(app.pending.size, 0);
});

test("Custom Bot chats atomically derive their exact bound provider and model", async () => {
  const owner = bot("bot:custom-chat");
  const app = fixture({ bots: [owner] });
  await app.service.initialize();
  const current = app.policies.get(owner.id)!;
  const custom = {
    providerId: "provider:opaque",
    modelId: "model:opaque",
    fileScopeIds: ["scope:home"],
    shellEnabled: false,
    connectionIds: [],
    skillIds: [],
    otherCapabilityIds: [],
  };
  app.policies.set(owner.id, {
    ...current,
    accessMode: "custom",
    custom,
    summary: "Custom",
  });
  app.botBindings.set(owner.id, {
    provider: {
      sourceProviderId: "provider:exact",
      sourceModelId: "model:exact",
    },
  });
  app.events.length = 0;

  const chat = await app.service.createChat({
    audienceId: "device:a",
    botId: owner.id,
  });
  assert.equal(chat.providerId, "provider:exact");
  assert.equal(chat.model, "model:exact");
  assert.ok(
    app.events.indexOf("catalog:retained-binding") <
      app.events.indexOf("policy:validate-current-binding"),
  );
  assert.ok(
    app.events.indexOf("policy:validate-current-binding") <
      app.events.indexOf("chat-policy:create"),
  );

  const reopened = await app.service.createChat({
    audienceId: "device:a",
    botId: owner.id,
    providerId: "provider:other",
    model: "model:other",
    assertCurrent: () => {
      throw new Error("creation-only provider lease is stale");
    },
  });
  assert.equal(reopened.id, chat.id);
  assert.equal(app.chats.size, 1);
});

test("concurrent opens for one Bot converge on one persistent chat", async () => {
  const owner = bot("bot:concurrent-open");
  const app = fixture({ bots: [owner] });
  await app.service.initialize();

  const [first, second] = await Promise.all([
    app.service.createChat({ audienceId: "device:a", botId: owner.id }),
    app.service.createChat({ audienceId: "device:b", botId: owner.id }),
  ]);

  assert.equal(second.id, first.id);
  assert.equal(app.chats.size, 1);
  assert.equal(app.chatPolicies.size, 1);
});

test("an unrecoverable visible commit fences later Bot mutations until restart", async () => {
  const owner = bot("bot:poisoned-live-recovery");
  const app = fixture({
    bots: [owner],
    failJournalOnceAfter: { method: "checkpoint", stage: "chat_committed" },
    failPendingReadAfterEvent: "chat:create",
  });
  await app.service.initialize();

  const first = app.service.createChat({ audienceId: "device:a", botId: owner.id });
  const preadmittedWaiter = app.service.createChat({ audienceId: "device:a", botId: owner.id });
  await assert.rejects(first, /committed but its recovery record could not be finalized/u);
  await assert.rejects(preadmittedWaiter, /changes are paused/u);
  assert.equal(app.chats.size, 1);
  assert.equal(app.pending.size, 1);
});

test("copying a Bot chat reopens the canonical chat without duplication", async () => {
  const owner = bot("bot:copy-canonical");
  const app = fixture({ bots: [owner] });
  await app.service.initialize();
  const source: Chat = {
    id: "chat:source-live",
    title: "Source",
    workspaceId: WORKSPACE_ID,
    botId: owner.id,
    createdAt: 1,
    updatedAt: 1,
    messages: [],
  };
  app.chats.set(source.id, source);
  app.chatPolicies.set(source.id, {
    botId: owner.id,
    chatId: source.id,
    mode: "inherit",
    revision: "revision:chat:source-live",
    botPolicyRevision: app.policies.get(owner.id)!.revision,
    summary: "Full",
  });

  const copy = await app.service.copyChat({ botId: owner.id, sourceChatId: source.id });

  assert.equal(copy.id, source.id);
  assert.equal(app.chats.size, 1);
  assert.equal(app.pending.size, 0);
});

test("new Bot chats publish policy before chat and later copies reopen it", async () => {
  const app = fixture({ bots: [bot("bot:one")] });
  await app.service.initialize();
  app.events.length = 0;
  const chat = await app.service.createChat({ audienceId: "device:a", botId: "bot:one" });
  assert.equal(chat.workspaceId, WORKSPACE_ID);
  assert.deepEqual(chat.messages, [], "a new Bot chat starts empty: no opening greeting");
  assert.ok(app.events.indexOf("chat-policy:create") < app.events.indexOf("chat:create"));

  chat.workspaceId = "legacy-workspace";
  app.events.length = 0;
  const copy = await app.service.copyChat({ botId: "bot:one", sourceChatId: chat.id });
  assert.equal(copy.id, chat.id);
  assert.equal(copy.workspaceId, "legacy-workspace");
  assert.deepEqual(app.events, []);
});

test("initialization gives legacy Bot chats inherited policy without moving history", async () => {
  const app = fixture({ bots: [bot("bot:one")] });
  const legacy: Chat = {
    id: "chat:legacy",
    title: "Legacy",
    workspaceId: "old-visible-workspace",
    botId: "bot:one",
    createdAt: 1,
    updatedAt: 1,
    messages: [{ id: "message:1", role: "user", content: "Keep me", createdAt: 1 }],
  };
  app.chats.set(legacy.id, legacy);
  await app.service.initialize();
  assert.equal(app.chatPolicies.get(legacy.id)?.mode, "inherit");
  assert.equal(app.chats.get(legacy.id)?.workspaceId, "old-visible-workspace");
  assert.equal(app.chats.get(legacy.id)?.messages[0]?.content, "Keep me");

  const copy = await app.service.copyChat({ botId: "bot:one", sourceChatId: legacy.id });
  assert.equal(copy.id, legacy.id);
  assert.equal(copy.workspaceId, "old-visible-workspace");
  assert.equal(copy.messages[0]?.content, "Keep me");

  const policyCount = app.chatPolicies.size;
  await createBotApplicationService(app.deps).initialize();
  assert.equal(app.chatPolicies.size, policyCount);
});

test("a stale chat owner prevents visible create and compensates its pending policy", async () => {
  const app = fixture({ bots: [bot("bot:one")] });
  await app.service.initialize();
  app.events.length = 0;
  await assert.rejects(
    app.service.createChat({
      audienceId: "device:a",
      botId: "bot:one",
      assertCurrent: () => {
        throw new Error("owner stale");
      },
    }),
    /owner stale/u,
  );
  assert.equal(app.chats.size, 0);
  assert.equal(app.chatPolicies.size, 0);
  assert.equal(app.pending.size, 0);
  assert.deepEqual(app.events.slice(-2), ["chat-policy:delete", "journal:rollback"]);
});

test("failed identity creation rolls back only uncommitted policy and empty home", async () => {
  const app = fixture({ failIdentityCreate: true });
  await app.service.initialize();
  app.events.length = 0;
  await assert.rejects(
    app.service.createBot({
      audienceId: "device:a",
      bot: {
        name: "Planner",
        instructions: "Plan.",
        avatar: { version: 1, shape: "wisp", color: "lilac" },
      },
    }),
    /identity failed/u,
  );
  assert.equal(app.bots.length, 0);
  assert.equal(app.policies.size, 0);
  assert.equal(app.homes.size, 0);
  assert.equal(app.pending.size, 0);
  assert.deepEqual(app.events.slice(-3), ["policy:rollback", "home:rollback", "journal:rollback"]);
});

test("startup reconciliation finishes a visible identity without creating a duplicate home", async () => {
  const operation: BotLifecycleOperation = {
    operationId: "operation:pending",
    kind: "create_bot",
    botId: "bot:one",
    subject: { workspaceId: WORKSPACE_ID, workspaceCreatedAt: 1 },
    stage: "policy_committed",
    startedAt: 1,
    updatedAt: 2,
  };
  const app = fixture({ bots: [bot("bot:one")], pending: [operation] });
  app.policies.set("bot:one", {
    botId: "bot:one",
    accessMode: "full",
    revision: "revision:policy:existing",
    policyEpoch: "epoch:1",
    summary: "Full",
  });
  await app.service.initialize();
  assert.equal(app.bots.length, 1);
  assert.equal(app.homes.size, 1);
  assert.equal(app.pending.size, 0);
  assert.equal(app.events.filter((event) => event === "home:reconcile").length, 1);
  assert.equal(app.events.includes("identity:create"), false);
});

test("startup reconciliation is idempotent at every Bot-create checkpoint", async (t) => {
  const incomplete: Array<{
    name: string;
    stage: BotLifecycleStage;
    home: boolean;
    policy: boolean;
  }> = [
    { name: "prepared before home", stage: "prepared", home: false, policy: false },
    { name: "prepared after home crash window", stage: "prepared", home: true, policy: false },
    { name: "workspace checkpoint", stage: "workspace_provisioned", home: true, policy: false },
    { name: "policy checkpoint", stage: "policy_committed", home: true, policy: true },
  ];
  for (const scenario of incomplete) {
    await t.test(scenario.name, async () => {
      const operation: BotLifecycleOperation = {
        operationId: "operation:pending",
        kind: "create_bot",
        botId: "bot:pending",
        subject: { workspaceId: WORKSPACE_ID, workspaceCreatedAt: 1 },
        stage: scenario.stage,
        startedAt: 1,
        updatedAt: 2,
      };
      const app = fixture({ pending: [operation] });
      if (scenario.home) {
        app.homes.set("bot:pending", {
          botId: "bot:pending",
          workspaceId: WORKSPACE_ID,
          createdAt: 1,
        });
      }
      if (scenario.policy) {
        app.policies.set("bot:pending", {
          botId: "bot:pending",
          accessMode: "full",
          revision: "revision:policy:pending",
          policyEpoch: "epoch:1",
          summary: "Full",
        });
      }
      await app.service.initialize();
      assert.equal(app.pending.size, 0);
      assert.equal(app.homes.size, 0);
      assert.equal(app.policies.size, 0);
      assert.equal(app.bots.length, 0);
    });
  }

  await t.test("identity commit", async () => {
    const operation: BotLifecycleOperation = {
      operationId: "operation:pending",
      kind: "create_bot",
      botId: "bot:committed",
      subject: { workspaceId: WORKSPACE_ID, workspaceCreatedAt: 1 },
      stage: "identity_committed",
      startedAt: 1,
      updatedAt: 2,
    };
    const app = fixture({ bots: [bot("bot:committed")], pending: [operation] });
    app.homes.set("bot:committed", {
      botId: "bot:committed",
      workspaceId: WORKSPACE_ID,
      createdAt: 1,
    });
    app.policies.set("bot:committed", {
      botId: "bot:committed",
      accessMode: "full",
      revision: "revision:policy:committed",
      policyEpoch: "epoch:1",
      summary: "Full",
    });
    await app.service.initialize();
    assert.equal(app.pending.size, 0);
    assert.equal(app.homes.size, 1);
    assert.equal(app.policies.size, 1);
    assert.equal(app.bots.length, 1);
  });
});

test("Custom access is privately bound before it is committed", async () => {
  const app = fixture();
  await app.service.initialize();
  app.events.length = 0;
  await app.service.createBot({
    audienceId: "device:a",
    bot: {
      name: "Planner",
      instructions: "Plan.",
      avatar: { version: 1, shape: "wisp", color: "lilac" },
    },
    access: {
      accessMode: "custom",
      catalogRevision: CATALOG_REVISION,
      custom: {
        providerId: "provider:opaque",
        modelId: "model:opaque",
        fileScopeIds: ["scope:home"],
        shellEnabled: false,
        connectionIds: [],
        skillIds: [],
        otherCapabilityIds: [],
      },
    },
  });
  assert.ok(app.events.indexOf("catalog:bind-custom") < app.events.indexOf("policy:create:bound"));
});

test("Bot creation re-bases a stale client catalog revision onto the current snapshot", async () => {
  const app = fixture({
    catalogRevisionPlan: ["catalog:churned"],
  });
  await app.service.initialize();
  await app.service.createBot({
    audienceId: "device:a",
    bot: {
      name: "Planner",
      instructions: "Plan.",
      avatar: { version: 1, shape: "wisp", color: "lilac" },
    },
    access: {
      accessMode: "custom",
      catalogRevision: CATALOG_REVISION,
      custom: {
        providerId: "provider:opaque",
        modelId: "model:opaque",
        fileScopeIds: ["scope:home"],
        shellEnabled: false,
        connectionIds: [],
        skillIds: [],
        otherCapabilityIds: [],
      },
    },
  });
  assert.equal(app.bindCatalogRevisions[app.bindCatalogRevisions.length - 1], "catalog:churned");
  assert.equal(
    app.policyCatalogRevisions[app.policyCatalogRevisions.length - 1],
    "catalog:churned",
  );
});

test("capability catalog retains a private binding but returns only the safe public projection", async () => {
  const app = fixture({ bots: [bot("bot:one")] });
  await app.service.initialize();
  app.botBindings.set("bot:one", { privatePath: "/must/not/escape" });
  app.events.length = 0;
  const result = await app.service.capabilityCatalog("device:a", "bot:one");
  assert.equal(result.revision, CATALOG_REVISION);
  assert.equal("resources" in result, false);
  assert.doesNotMatch(JSON.stringify(result), /must\/not\/escape/u);
  assert.deepEqual(app.events, ["catalog:retained-binding"]);
  assert.equal(app.catalogTargets[app.catalogTargets.length - 1], "bot:one");
});

test("model thinking levels resolve only the named picker model, by its source ids, and answer null when it is unknown or unreadable", async () => {
  const app = fixture({ bots: [bot("bot:one")] });
  await app.service.initialize();
  const asked: string[] = [];
  Object.assign(app.deps, {
    modelThinkingLevels: async (providerId: string, modelId: string) => {
      asked.push(`${providerId}/${modelId}`);
      return ["low", "high", "max"];
    },
  });
  const catalog = await app.service.capabilityCatalog("device:a", "bot:one");
  const providerId = catalog.providers[0]!.id,
    modelId = catalog.providers[0]!.models[0]!.id;
  assert.deepEqual(
    await app.service.modelThinkingLevels("device:a", "bot:one", providerId, modelId),
    ["low", "high", "max"],
  );
  assert.deepEqual(
    asked,
    ["provider:exact/model:exact"],
    "the picker's opaque ids map to the provider's own ids",
  );
  assert.equal(
    await app.service.modelThinkingLevels("device:a", "bot:one", providerId, "provider:exact"),
    null,
    "a source id is not a picker id",
  );
  assert.equal(
    await app.service.modelThinkingLevels("device:a", "bot:one", "missing", modelId),
    null,
  );
  assert.equal(asked.length, 1, "an unknown model resolves nothing");
  Object.assign(app.deps, {
    modelThinkingLevels: async () => {
      throw new Error("Saved model metadata is unavailable.");
    },
  });
  assert.equal(
    await app.service.modelThinkingLevels("device:a", "bot:one", providerId, modelId),
    null,
  );
  await assert.rejects(
    app.service.modelThinkingLevels("device:a", "bot:gone", providerId, modelId),
    /no longer available/u,
  );
});

test("Bot and chat access catalogs are scoped to their owning Bot while create is targetless", async () => {
  const owner = bot("bot:scope");
  const app = fixture({ bots: [owner] });
  await app.service.initialize();
  app.catalogTargets.length = 0;
  const chat = await app.service.createChat({ audienceId: "device:a", botId: owner.id });
  chat.providerId = "provider:late";
  chat.model = "model:late";
  app.chats.set(chat.id, chat);
  await app.service.updateChatAccess({
    audienceId: "device:a",
    botId: owner.id,
    chatId: chat.id,
    expectedRevision: app.chatPolicies.get(chat.id)!.revision,
    access: {
      mode: "inherit",
      catalogRevision: CATALOG_REVISION,
      expectedBotPolicyRevision: app.policies.get(owner.id)!.revision,
    },
  });
  assert.deepEqual(app.catalogRetainedProviders[app.catalogRetainedProviders.length - 1], [
    {
      sourceProviderId: chat.providerId,
      sourceModelId: chat.model,
    },
  ]);
  await app.service.createBot({
    audienceId: "device:a",
    bot: {
      name: "New",
      instructions: "Help.",
      avatar: { version: 1, shape: "wisp", color: "lilac" },
    },
  });
  assert.deepEqual(app.catalogTargets, [owner.id, owner.id, undefined]);
});

test("legacy duplicate Bot chats keep the newest canonical and older history read-only", async () => {
  const owner = bot("bot:legacy-duplicates");
  const app = fixture({ bots: [owner] });
  await app.service.initialize();
  const older: Chat = {
    id: "chat:older",
    title: "Older history",
    workspaceId: WORKSPACE_ID,
    botId: owner.id,
    createdAt: 10,
    updatedAt: 20,
    messages: [{ id: "message:older", role: "user", content: "Keep me", createdAt: 20 }],
  };
  const newest: Chat = {
    id: "chat:newest",
    title: "Canonical history",
    workspaceId: WORKSPACE_ID,
    botId: owner.id,
    createdAt: 15,
    updatedAt: 30,
    messages: [{ id: "message:newest", role: "user", content: "Use me", createdAt: 30 }],
  };
  for (const chat of [older, newest]) {
    app.chats.set(chat.id, chat);
    app.chatPolicies.set(chat.id, {
      botId: owner.id,
      chatId: chat.id,
      mode: "inherit",
      revision: `revision:${chat.id}`,
      botPolicyRevision: app.policies.get(owner.id)!.revision,
      summary: "Full",
    });
  }
  app.events.length = 0;

  assert.equal((await app.service.getCanonicalChat(owner.id))?.id, newest.id);
  assert.equal(
    (
      await app.service.createChat({
        audienceId: "device:a",
        botId: owner.id,
        providerId: "ignored-provider",
        model: "ignored-model",
      })
    ).id,
    newest.id,
  );
  assert.equal(app.chats.size, 2);
  assert.equal(app.chats.get(older.id)?.messages[0]?.content, "Keep me");
  assert.deepEqual(app.events, []);

  assert.equal(
    await app.service.authorizeRetainedChat({
      audienceId: "device:a",
      botId: owner.id,
      chatId: older.id,
      access: "read",
    }),
    true,
  );
  assert.equal(
    await app.service.authorizeRetainedChat({
      audienceId: "device:a",
      botId: owner.id,
      chatId: older.id,
      access: "write",
    }),
    false,
  );
  await assert.rejects(
    app.service.updateChatAccess({
      audienceId: "device:a",
      botId: owner.id,
      chatId: older.id,
      expectedRevision: app.chatPolicies.get(older.id)!.revision,
      access: {
        mode: "inherit",
        catalogRevision: CATALOG_REVISION,
        expectedBotPolicyRevision: app.policies.get(owner.id)!.revision,
      },
    }),
    /read-only/u,
  );
  await assert.rejects(app.service.deleteChat({ botId: owner.id, chatId: older.id }), /read-only/u);
  await assert.rejects(
    app.service.deleteChat({ botId: owner.id, chatId: newest.id }),
    /persistent chat cannot be deleted independently/u,
  );
  assert.equal((await app.service.getCanonicalChat(owner.id))?.id, newest.id);
  assert.equal(
    await app.service.authorizeRetainedChat({
      audienceId: "device:a",
      botId: owner.id,
      chatId: older.id,
      access: "write",
    }),
    false,
  );
  assert.equal(app.chats.size, 2);
});

test("retained Bot authorization admits active writes and refuses unknown chats", async () => {
  const owner = bot("bot:retained");
  const app = fixture({ bots: [owner] });
  await app.service.initialize();
  const chat = await app.service.createChat({
    audienceId: "device:a",
    botId: owner.id,
  });
  chat.providerId = "provider:late";
  chat.model = "model:late";
  app.chats.set(chat.id, chat);
  app.events.length = 0;
  assert.equal(
    await app.service.authorizeRetainedChat({
      audienceId: "device:a",
      botId: owner.id,
      chatId: chat.id,
      access: "read",
    }),
    true,
  );
  assert.equal(
    await app.service.authorizeRetainedChat({
      audienceId: "device:a",
      botId: owner.id,
      chatId: chat.id,
      access: "write",
    }),
    true,
  );
  assert.deepEqual(app.catalogRetainedProviders[app.catalogRetainedProviders.length - 1], [
    {
      sourceProviderId: chat.providerId,
      sourceModelId: chat.model,
    },
  ]);
  assert.deepEqual(
    app.events.filter((event) => event.startsWith("policy:a") || event === "policy:release"),
    ["policy:admit", "policy:release"],
  );

  assert.equal(
    await app.service.authorizeRetainedChat({
      audienceId: "device:a",
      botId: owner.id,
      chatId: "chat:missing",
      access: "read",
    }),
    false,
  );
});

test("a Bot's persistent chat cannot be deleted independently", async () => {
  const owner = bot("bot:persistent-chat");
  const app = fixture({ bots: [owner] });
  await app.service.initialize();
  const backing = await app.service.createChat({
    audienceId: "device:a",
    botId: owner.id,
  });
  let effectDeletionCalled = false;
  app.deps.deleteChatWithEffects = async () => {
    effectDeletionCalled = true;
  };
  app.events.length = 0;

  await assert.rejects(
    app.service.deleteChat({ botId: owner.id, chatId: backing.id }),
    /persistent chat cannot be deleted independently/u,
  );
  assert.equal(app.chats.has(backing.id), true);
  assert.equal(app.chatPolicies.has(backing.id), true);
  assert.equal(app.pending.size, 0);
  assert.equal(effectDeletionCalled, false);
  assert.equal(app.events.includes("chat:remove"), false);

  const restarted = createBotApplicationService(app.deps);
  await restarted.initialize();
  assert.equal(
    (await restarted.listChats(owner.id)).filter(({ id }) => id === backing.id).length,
    1,
  );
});

test("delete-chat recovery is idempotent at every durable checkpoint", async (t) => {
  const stages: BotLifecycleStage[] = [
    "prepared",
    "authority_fenced",
    "chat_deleted",
    "policy_removed",
  ];
  for (const stage of stages) {
    await t.test(stage, async () => {
      const operation: BotLifecycleOperation = {
        operationId: "operation:delete",
        kind: "delete_chat",
        botId: "bot:one",
        subject: { chatId: "chat:one" },
        stage,
        startedAt: 1,
        updatedAt: 2,
      };
      const app = fixture({ bots: [bot("bot:one")], pending: [operation] });
      if (stage === "prepared" || stage === "authority_fenced") {
        app.chats.set("chat:one", {
          id: "chat:one",
          title: "Delete",
          workspaceId: "legacy-workspace",
          botId: "bot:one",
          createdAt: 1,
          updatedAt: 1,
          messages: [],
        });
      }
      if (stage !== "policy_removed") {
        app.chatPolicies.set("chat:one", {
          botId: "bot:one",
          chatId: "chat:one",
          mode: "inherit",
          revision: "revision:chat:delete",
          botPolicyRevision: "revision:policy:old",
          summary: "Full",
        });
      }
      await app.service.initialize();
      assert.equal(app.pending.size, 0);
      assert.equal(app.chats.has("chat:one"), false);
      assert.equal(app.chatPolicies.has("chat:one"), false);
    });
  }
});

test("disabled Full Bot catalog retains only its own saved chat-reduction skill IDs as presentation tombstones", async () => {
  const app = fixture({ bots: [bot("bot:one"), bot("bot:other")] });
  await app.service.initialize();
  const own = await app.service.createChat({ audienceId: "device:a", botId: "bot:one" });
  const other = await app.service.createChat({ audienceId: "device:a", botId: "bot:other" });
  for (const [chat, skillId] of [
    [own, "skill:saved"],
    [other, "skill:other-bot"],
  ] as const) {
    app.chatPolicies.set(chat.id, {
      ...app.chatPolicies.get(chat.id)!,
      mode: "custom",
      custom: {
        providerId: "provider:opaque",
        modelId: "model:opaque",
        fileScopeIds: ["scope:home"],
        shellEnabled: false,
        connectionIds: [],
        skillIds: [skillId],
        otherCapabilityIds: [],
      },
    });
  }
  const paused = catalog();
  paused.catalog.skillsEnabled = false;
  paused.catalog.providers[0]!.models[0]!.supportsImages = false;
  app.deps.catalog.snapshot = async () => paused;
  const result = await app.service.capabilityCatalog("device:a", "bot:one");
  assert.equal(result.skillsEnabled, false);
  assert.deepEqual(result.skills, [{ id: "skill:saved", label: "Saved skill", available: false }]);
  assert.deepEqual(
    paused.resources.skills,
    [],
    "presentation IDs never become executable resources",
  );
  assert.deepEqual((await app.service.capabilityCatalog("device:a")).skills, []);
  assert.doesNotMatch(JSON.stringify(result), /other-bot|sourceId|instructions/u);
});

test("a created Bot counts once with its preset and how many there are, and a failed one counts nothing", async (t) => {
  const sent = captureAnalyticsEvents(t);
  const app = fixture();
  await app.service.initialize();
  await app.service.createBot({
    audienceId: "device:a",
    presetId: "a-preset-this-build-does-not-ship",
    bot: {
      name: "Planner",
      instructions: "Plan.",
      avatar: { version: 1, shape: "wisp", color: "lilac" },
    },
  });
  await analyticsSettled();
  assert.deepEqual(sent, [
    { event: "bot_created", props: { preset_id: "custom", bot_count: "1" } },
  ]);

  sent.length = 0;
  const preset = BOT_PRESETS[0]!;
  const shipped = fixture();
  await shipped.service.initialize();
  await shipped.service.createBot({
    audienceId: "device:a",
    presetId: preset.id,
    source: "template",
    bot: {
      name: "Planner",
      instructions: "Plan.",
      avatar: { version: 1, shape: "wisp", color: "lilac" },
    },
  });
  await analyticsSettled();
  assert.equal(sent[0]?.props?.preset_id, preset.id);
  assert.equal(sent[0]?.props?.source, "template", "how the Bot was made travels with it");

  sent.length = 0;
  const failing = fixture({ failIdentityCreate: true });
  await failing.service.initialize();
  await assert.rejects(
    failing.service.createBot({
      audienceId: "device:a",
      bot: {
        name: "Planner",
        instructions: "Plan.",
        avatar: { version: 1, shape: "wisp", color: "lilac" },
      },
    }),
    /identity failed/u,
  );
  await analyticsSettled();
  assert.deepEqual(sent, []);
});

test("access changes notify allowed-list readers only after successful saves and unsubscribe cleanly", async (t) => {
  const app = await folderFixture(t),
    observed: string[] = [];
  const unsubscribe = app.service.onAccessChange((botId) => {
    observed.push(botId);
  });
  const badObserver = app.service.onAccessChange(() => {
    throw new Error("window closed");
  });
  await app.service.grantBotFolder(app.input);
  assert.deepEqual(observed, [app.owner.id]);
  const root = (await app.state.snapshot()).approvedRoots[0]!;
  assert.equal(
    await app.service.revokeBotFolder({
      audienceId: "device:a",
      botId: app.owner.id,
      sourceId: root.id,
    }),
    true,
  );
  assert.deepEqual(observed, [app.owner.id, app.owner.id]);
  assert.equal(
    await app.service.revokeBotFolder({
      audienceId: "device:a",
      botId: app.owner.id,
      sourceId: root.id,
    }),
    false,
  );
  assert.deepEqual(observed, [app.owner.id, app.owner.id]);
  await assert.rejects(
    app.service.updateBotAccess({
      audienceId: "device:a",
      botId: app.owner.id,
      expectedRevision: app.input.expectedRevision,
      access: { accessMode: "full", catalogRevision: CATALOG_REVISION, confirmedForeground: true },
    }),
  );
  assert.equal(observed.length, 2);
  unsubscribe();
  badObserver();
  await app.service.updateBotAccess({
    audienceId: "device:a",
    botId: app.owner.id,
    expectedRevision: app.policies.get(app.owner.id)!.revision,
    access: { accessMode: "full", catalogRevision: CATALOG_REVISION, confirmedForeground: true },
  });
  assert.equal(observed.length, 2);
});

for (const deleting of ["grant owner", "another Bot", "binding disappears"] as const) {
  test(`folder recovery completes an interrupted delete without blocking surviving Bots (${deleting})`, async (t) => {
    const other = bot("bot:other");
    const app = await folderFixture(t, [other]);
    const root = await app.roots.addLocalFolder(app.folderPath, {
      operationId: app.input.operationId,
      botsOnly: true,
    });
    await app.journal.put({ input: app.input, rootId: root.id, ownsRoot: true, state: "pending" });
    const deletedId = deleting === "grant owner" ? app.owner.id : other.id;
    const survivorId = deletedId === app.owner.id ? other.id : app.owner.id;
    const originalPolicy = app.deps.capabilityStore.getBotPolicy.bind(app.deps.capabilityStore);
    app.deps.capabilityStore.getBotPolicy = async (id) => {
      if (!app.policies.has(id))
        throw new BotCapabilityUnavailableError("missing policy during interrupted deletion");
      return originalPolicy(id);
    };
    if (deleting === "binding disappears") {
      app.policies.set(other.id, { ...app.policies.get(app.owner.id)!, botId: other.id });
      const binding = app.deps.capabilityStore.getBotBinding.bind(app.deps.capabilityStore);
      app.deps.capabilityStore.getBotBinding = async (id) => {
        if (id === deletedId) {
          await app.deps.capabilityStore.deleteBotAuthority(deletedId);
          throw new BotCapabilityUnavailableError("binding removed after policy read");
        }
        return binding(id);
      };
    } else {
      // Persisted crash window: the home/access are gone, but identity and delete intent remain.
      await app.deps.managedWorkspace.deleteHome(deletedId);
      await app.deps.capabilityStore.deleteBotAuthority(deletedId);
    }
    app.pending.set("delete-in-progress", {
      operationId: "delete-in-progress",
      kind: "delete_bot",
      botId: deletedId,
      subject: {},
      stage: "prepared",
      startedAt: 1,
      updatedAt: 1,
    });
    const restarted = createBotApplicationService(app.deps);
    await restarted.initialize();
    assert.deepEqual(
      (await restarted.list()).map((entry) => entry.id),
      [survivorId],
    );
    assert.equal(app.pending.size, 0, "startup must finish the durable delete intent");
    assert.equal((await app.journal.list())[0]!.state, "rolled_back");
    assert.deepEqual((await app.state.snapshot()).approvedRoots, []);
    assert.equal(app.counts.removes, 1);
    const chat = await restarted.createChat({ audienceId: "device:a", botId: survivorId });
    assert.equal(chat.botId, survivorId, "unrelated Bots remain operational");
    const reopened = createBotApplicationService(app.deps);
    await reopened.initialize();
    assert.deepEqual(
      (await reopened.list()).map((entry) => entry.id),
      [survivorId],
    );
    assert.equal(app.counts.removes, 1, "recovery cannot repeat owned-root removal");
    assert.ok(
      (await fs.stat(app.folderPath)).isDirectory(),
      "root-record compensation never erases the person's folder",
    );
  });
}

for (const failure of ["disk read", "named impostor"] as const) {
  test(`folder recovery preserves its fail-closed fence for ${failure} errors`, async (t) => {
    const app = await folderFixture(t);
    const root = await app.roots.addLocalFolder(app.folderPath, {
      operationId: app.input.operationId,
      botsOnly: true,
    });
    await app.journal.put({ input: app.input, rootId: root.id, ownsRoot: true, state: "pending" });
    const evidence = await fs.readFile(
      path.join(app.privateRoot, "bot-folder-grants.json"),
      "utf8",
    );
    const error = Object.assign(
      new Error("capability storage read failed"),
      failure === "disk read" ? { code: "EIO" } : { name: "BotCapabilityUnavailableError" },
    );
    app.deps.capabilityStore.getBotPolicy = async () => {
      throw error;
    };
    await assert.rejects(
      createBotApplicationService(app.deps).initialize(),
      (value) => value === error,
    );
    await assert.rejects(
      createBotApplicationService(app.deps).initialize(),
      (value) => value === error,
    );
    assert.equal(
      await fs.readFile(path.join(app.privateRoot, "bot-folder-grants.json"), "utf8"),
      evidence,
    );
    assert.equal((await app.state.snapshot()).approvedRoots[0]!.id, root.id);
    assert.equal(app.counts.removes, 0);
  });
}

test("uncertain folder publication keeps its root and recovery fence until the real checkpoint rolls forward", async (t) => {
  const app = await folderFixture(t);
  const capabilityRoot = path.join(app.privateRoot, "authority");
  let anchorValue: string | null = null,
    failAnchor = false;
  let markerValue: BotCapabilityBootstrapMarkerState | null = null;
  const anchor: BotCapabilityRollbackAnchor = {
    load: async () => anchorValue,
    async store(next, expected) {
      assert.equal(anchorValue, expected);
      if (failAnchor) {
        failAnchor = false;
        throw new Error("Keychain anchor write failed");
      }
      anchorValue = next;
    },
  };
  const marker: BotCapabilityBootstrapMarker = {
    load: async () => markerValue,
    async store(next, expected) {
      assert.deepEqual(markerValue, expected);
      markerValue = { ...next };
    },
  };
  const open = () =>
    createBotCapabilityStore({
      root: () => capabilityRoot,
      leases: new BotCapabilityLeaseRegistry(),
      checkpoint: createBotCapabilityStateCheckpoint({
        root: () => capabilityRoot,
        keyStore: createBotCapabilityOpaqueKeyStore({
          root: () => capabilityRoot,
          randomKey: () => Buffer.alloc(32, 31),
        }),
        anchor,
        bootstrapMarker: marker,
        inspectInitialBootstrap: () => "clean",
      }),
    });
  const hash = (value: string) => createHash("sha256").update(value).digest("hex");
  const mintOpaqueId = createBotCapabilityOpaqueIdMint(Buffer.alloc(32, 31));
  const snapshot = async () =>
    buildBotCapabilityCatalogSnapshot({
      notice: { version: BOT_FULL_ACCESS_NOTICE_VERSION, requiresAcknowledgement: true },
      mintOpaqueId,
      inventory: {
        providers: [
          {
            sourceId: "provider",
            label: "Provider",
            available: true,
            connectionFingerprint: hash("provider"),
            models: [
              {
                sourceId: "model",
                label: "Model",
                available: true,
                modelFingerprint: hash("model"),
              },
            ],
          },
        ],
        fileScopes: [
          {
            sourceId: "home",
            label: "Bot folder",
            available: true,
            kind: "bot_home",
            scopeFingerprint: hash("home"),
          },
          {
            sourceId: "mac",
            label: "This Mac",
            available: true,
            kind: "full_mac",
            scopeFingerprint: hash("mac"),
          },
          ...(await app.state.snapshot()).approvedRoots.map((root) => ({
            sourceId: root.id,
            label: root.label,
            available: true,
            kind: "approved_location" as const,
            scopeFingerprint: hash(root.folderPath),
          })),
        ],
        shell: { available: false, shellFingerprint: hash("shell") },
        connections: [],
        skills: [],
        otherCapabilities: [],
      },
    });
  const first = open();
  await first.initialize();
  const initial = await snapshot();
  const selection: BotCustomSelection = {
    providerId: initial.catalog.providers[0]!.id,
    modelId: initial.catalog.providers[0]!.models[0]!.id,
    fileScopeIds: [initial.catalog.fileScopes.find((scope) => scope.kind === "bot_home")!.id],
    shellEnabled: false,
    connectionIds: [],
    skillIds: [],
    otherCapabilityIds: [],
  };
  const policy = await first.createBotPolicy({
    botId: app.owner.id,
    catalog: initial.catalog,
    access: { accessMode: "custom", catalogRevision: initial.catalog.revision, custom: selection },
    binding: bindBotCustomSelection({
      selection,
      catalogRevision: initial.catalog.revision,
      snapshot: initial,
    }),
  });
  app.deps.capabilityStore = first;
  app.deps.catalog.snapshot = snapshot;
  app.deps.catalog.snapshotForRuntime = snapshot;
  app.deps.catalog.bindCustom = async (input) =>
    bindBotCustomSelection({
      selection: input.selection,
      catalogRevision: input.catalogRevision,
      snapshot: input.snapshot ?? (await snapshot()),
    });
  const service = createBotApplicationService(app.deps);
  await service.initialize();
  const input = { ...app.input, audienceId: "desktop:local", expectedRevision: policy.revision };
  failAnchor = true;
  await assert.rejects(service.grantBotFolder(input), BotCapabilityUnavailableError);
  const [record] = await app.journal.list();
  assert.equal(record!.state, "pending", "uncertainty cannot be recorded as a rollback");
  assert.equal((await app.state.snapshot()).approvedRoots[0]!.id, record!.rootId);
  assert.equal(app.counts.removes, 0);
  await assert.rejects(service.getCanonicalChat(app.owner.id), /paused until Aiden restarts/u);
  await assert.rejects(
    first.auditBotInventory([app.owner.id]),
    /paused after an uncertain commit/u,
  );
  const published = JSON.parse(
    await fs.readFile(path.join(capabilityRoot, "bot-capabilities.json"), "utf8"),
  );
  assert.ok(
    published.policies[0].binding.fileScopes.some(
      (scope: { sourceId: string }) => scope.sourceId === record!.rootId,
    ),
  );

  const restartedStore = open();
  app.deps.capabilityStore = restartedStore;
  const restarted = createBotApplicationService(app.deps);
  await restarted.initialize();
  assert.equal((await app.journal.list())[0]!.state, "committed");
  assert.equal((await app.state.snapshot()).approvedRoots[0]!.id, record!.rootId);
  assert.equal(app.counts.removes, 0);
  assert.equal(await restarted.botFolderGrantCommitted(app.owner.id, input.operationId), true);
  assert.equal(await restarted.grantBotFolder(input), "already_allowed");
  assert.equal((await app.journal.list())[0]!.rootId, record!.rootId);
  assert.ok((await fs.stat(app.folderPath)).isDirectory());
});

test("Bot count metadata cannot move an earlier action to a new analytics sender", async (t) => {
  const previous = captureAnalyticsEvents(t),
    app = fixture();
  await app.service.initialize();
  const list = app.deps.botStore.list.bind(app.deps.botStore);
  let release!: () => void;
  const held = new Promise<void>((resolve) => {
    release = resolve;
  });
  app.deps.botStore.list = async () => {
    await held;
    return list();
  };
  await app.service.createBot({
    audienceId: "device:a",
    bot: {
      name: "Planner",
      instructions: "Plan.",
      avatar: { version: 1, shape: "wisp", color: "lilac" },
    },
  });
  const current = captureAnalyticsEvents(t);
  release();
  await analyticsSettled();
  assert.deepEqual(previous, []);
  assert.deepEqual(
    current,
    [],
    "the earlier Bot creation cannot be attributed to the replacement sender",
  );
});

test("sealed initialize skips catalog snapshotForRuntime unless custom canonical chat drifts, and createBot invokes onBotCreated", async () => {
  const createdBots: string[] = [];
  const app = fixture({ migrationSealed: true });
  let sealed = false;
  app.deps.capabilityStore.isLegacyMigrationSealed = async () => sealed;
  app.deps.onBotCreated = (created) => {
    createdBots.push(created.id);
  };

  let snapshotCalls = 0;
  const originalSnapshot = app.deps.catalog.snapshotForRuntime.bind(app.deps.catalog);
  app.deps.catalog.snapshotForRuntime = async (input) => {
    snapshotCalls += 1;
    return originalSnapshot(input);
  };

  await app.service.initialize();
  assert.equal(snapshotCalls, 1, "unsealed first initialize calls snapshotForRuntime once");

  const created = await app.service.createBot({
    audienceId: "device:a",
    bot: {
      name: "Sealed",
      instructions: "Help.",
      avatar: { version: 1, shape: "wisp", color: "lilac" },
    },
  });
  assert.deepEqual(createdBots, [created.id]);
  const chat = await app.service.createChat({ audienceId: "device:a", botId: created.id });

  sealed = true;
  snapshotCalls = 0;
  await createBotApplicationService(app.deps).initialize();
  assert.equal(
    snapshotCalls,
    0,
    "sealed initialize skips snapshotForRuntime when policies and model authority match",
  );

  // Simulate canonical custom chat model drift against Bot authority.
  const currentChat = app.chatPolicies.get(chat.id)!;
  app.chatPolicies.set(chat.id, {
    ...currentChat,
    mode: "custom",
    custom: {
      providerId: "stale-provider",
      modelId: "stale-model",
      fileScopeIds: ["scope:home"],
      shellEnabled: false,
      connectionIds: [],
      skillIds: [],
      otherCapabilityIds: [],
    },
  });
  await createBotApplicationService(app.deps).initialize();
  assert.equal(
    snapshotCalls,
    1,
    "sealed initialize lazily snapshots runtime catalog when repairing drifted custom chat policy",
  );
});

test("Bot application service metadata and canonical-chat operations do not hydrate stored images from disk", async (t) => {
  const chatsDir = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-bot-app-img-"));
  t.after(() => fs.rm(chatsDir, { recursive: true, force: true }));

  const baseImages = createChatImageStore(async () => chatsDir);
  let imageReads = 0;
  const countingImages: typeof baseImages = {
    ...baseImages,
    async read(sha256, size) {
      imageReads += 1;
      return baseImages.read(sha256, size);
    },
  };
  const realChatStore = createChatStore(async () => chatsDir, undefined, {
    images: countingImages,
  });

  const app = fixture();
  const service = createBotApplicationService({
    ...app.deps,
    chatStore: realChatStore,
  });
  await service.initialize();

  const created = await service.createBot({
    audienceId: "device:a",
    bot: {
      name: "Image Heavy Bot",
      instructions: "Help.",
      avatar: { version: 1, shape: "wisp", color: "lilac" },
    },
  });
  const chat = await service.createChat({ audienceId: "device:a", botId: created.id });
  for (let i = 0; i < 4; i += 1) {
    const raw = Buffer.alloc(1024, i + 20);
    raw.set([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a], 0);
    await realChatStore.appendMessage(chat.id, {
      role: "user",
      content: `Screenshot ${i}`,
      attachments: [
        {
          id: `app-img-${i}`,
          name: `app-${i}.png`,
          kind: "image",
          mimeType: "image/png",
          size: raw.byteLength,
          data: raw.toString("base64"),
        },
      ],
    });
  }

  // Control: chatStore.get() hydrates every stored image from disk.
  imageReads = 0;
  assert.ok(await realChatStore.get(chat.id));
  assert.equal(imageReads, 4);

  // Hot-path BotApplicationService operations must avoid reading stored image files.
  imageReads = 0;
  const canonical = await service.getCanonicalChat(created.id);
  assert.equal(canonical?.id, chat.id);
  assert.equal(canonical?.messages.length, 4);
  assert.equal(canonical?.messages[0]?.attachments?.[0]?.data, undefined);
  assert.ok(canonical?.messages[0]?.attachments?.[0]?.sha256);

  const catalog = await service.capabilityCatalog("device:a", created.id);
  assert.ok(catalog.providers.length > 0);
  const selected = await service.modelSelection("device:a", created.id);
  assert.ok(selected);
  assert.equal(
    await service.authorizeRetainedChat({
      audienceId: "device:a",
      botId: created.id,
      chatId: chat.id,
      access: "read",
    }),
    true,
  );
  assert.equal(
    await service.authorizeRetainedChat({
      audienceId: "device:a",
      botId: created.id,
      chatId: chat.id,
      access: "write",
    }),
    true,
  );
  const copied = await service.copyChat({ botId: created.id, sourceChatId: chat.id });
  assert.equal(copied.id, chat.id);
  await assert.rejects(
    service.deleteChat({ botId: created.id, chatId: chat.id }),
    BotPersistentChatDeletionError,
  );
  assert.equal(
    imageReads,
    0,
    "BotApplicationService operations must not hydrate stored images from disk",
  );
});
