import assert from "node:assert/strict";
import test from "node:test";
import { type SubagentRunSnapshotV2 } from "../../../renderer/shared/subagent-runs.js";
import { createSubagentAuthorityV2, subagentAuthorityDigestV2 } from "./authority-v2.js";
import { McpToolCallNotSentError, subagentEffectEvidenceDigestV2 } from "./subagent-effect-v2.js";
import {
  parseBackgroundSubagentRunV2,
  type BackgroundSubagentRunV2,
} from "./background-lifecycle-v2.js";
import {
  createSubagentRunStoreV2,
  parseMutableSubagentRunDatabaseV2,
  type MutableSubagentRunDatabaseV2,
  type NativeSubagentPrivateRunManifestV2,
} from "./subagent-run-store-v2-core.js";
import {
  SubagentRunStoreStorageError,
  type SubagentRunStoreGeneration,
  type SubagentRunStoreStorage,
} from "./subagent-run-store-io.js";

interface StorageState {
  contents?: string;
  generation: SubagentRunStoreGeneration;
  counter: number;
  writes: number;
  conflicts?: number;
  onConflict?: () => void;
  failWrites?: number;
  closes?: number;
}

function storage(state: StorageState): SubagentRunStoreStorage {
  return {
    async cleanup() {
      return false;
    },
    async read() {
      if (state.contents === undefined)
        return { status: "missing" as const, contents: undefined, generation: "missing" as const };
      return {
        status: "data" as const,
        contents: Buffer.from(state.contents),
        generation: state.generation as string,
      };
    },
    async write(expected, contents) {
      if (expected !== state.generation)
        throw new SubagentRunStoreStorageError("destination_changed");
      if ((state.conflicts ?? 0) > 0) {
        state.conflicts = (state.conflicts ?? 1) - 1;
        state.onConflict?.();
        state.counter += 1;
        state.generation = `${state.counter.toString(16)}-1-1-1-1-1-1-1-1`;
        throw new SubagentRunStoreStorageError("destination_changed");
      }
      if ((state.failWrites ?? 0) > 0) {
        state.failWrites = (state.failWrites ?? 1) - 1;
        throw new Error("simulated durable write failure");
      }
      state.counter += 1;
      state.writes += 1;
      state.generation = `${state.counter.toString(16)}-1-1-1-1-1-1-1-1`;
      state.contents = contents;
      return state.generation;
    },
    async syncDirectory() {},
    async close() {
      state.closes = (state.closes ?? 0) + 1;
    },
  };
}

function snapshot(overrides: Partial<SubagentRunSnapshotV2> = {}): SubagentRunSnapshotV2 {
  return {
    version: 2,
    runId: "run-1",
    groupId: "group-1",
    generationId: "generation-1",
    childId: "child-1",
    chatId: "chat-1",
    workspaceId: "workspace-1",
    revision: 1,
    role: "reviewer",
    label: "Review persistence",
    taskPreview: "Review persistence",
    state: "queued",
    startedAt: 10,
    updatedAt: 10,
    modelId: "test-model",
    turns: 0,
    tools: 0,
    tokens: 0,
    warnings: [],
    depth: 1,
    execution: "foreground",
    context: "fresh",
    authorityRevision: 1,
    ...overrides,
  };
}

function manifest(): NativeSubagentPrivateRunManifestV2 {
  const authority = createSubagentAuthorityV2({
    grantId: "grant-1",
    treeRootId: "tree-1",
    runId: "run-1",
    depth: 1,
    authorityRevision: 1,
    generationId: "generation-1",
    chatId: "chat-1",
    workspaceId: "workspace-1",
    workspaceRevision: "workspace-revision-1",
    ownerDocumentId: "1:1:document",
    providerFingerprint: "provider-fingerprint",
    modelFingerprint: "model-fingerprint",
    contextRevision: "context-revision",
    execution: "foreground",
    context: "fresh",
    thinkingLevel: "high",
    capabilities: {
      workspaceRead: true,
      workspaceWrite: false,
      shell: false,
      web: false,
      delegation: false,
      mcp: [],
    },
    budgets: {
      deadlineMs: 60_000,
      maxTurns: 8,
      maxToolCalls: 16,
      maxOutputChars: 24_000,
      maxTokens: 40_000,
      maxLaunches: 1,
      maxDepth: 1,
      maxActive: 1,
      maxQueued: 1,
      maxNetworkOperations: 1,
    },
    expiresAt: 100_000,
  });
  return {
    version: 2,
    provenance: "v2_native",
    runId: "run-1",
    generationId: "generation-1",
    childId: "child-1",
    chatId: "chat-1",
    workspaceId: "workspace-1",
    task: "Review persistence",
    reusableAuthority: false,
    authority,
  };
}

function backgroundRecord(overrides: Partial<SubagentRunSnapshotV2> = {}): BackgroundSubagentRunV2 {
  const authority = createSubagentAuthorityV2({
    ...manifest().authority,
    grantId: "grant-background",
    treeRootId: "run-1",
    execution: "background",
    context: "fresh",
  });
  const runSnapshot = snapshot({
    execution: "background",
    context: "fresh",
    ...overrides,
  });
  return {
    version: 2,
    manifest: {
      version: 2,
      execution: "background",
      context: "fresh",
      reusableAuthority: false,
      acceptedAt: 10,
      task: runSnapshot.taskPreview,
      authority,
    },
    snapshot: runSnapshot,
    events: [{ sequence: 1, at: 10, kind: "accepted", state: "queued" }],
    steering: [],
    waitCount: 0,
    waitedMs: 0,
  };
}

function backgroundManifest(run: BackgroundSubagentRunV2): NativeSubagentPrivateRunManifestV2 {
  return {
    version: 2,
    provenance: "v2_native",
    runId: run.snapshot.runId,
    generationId: run.snapshot.generationId,
    childId: run.snapshot.childId,
    chatId: run.snapshot.chatId,
    workspaceId: run.snapshot.workspaceId,
    task: run.manifest.task,
    reusableAuthority: false,
    authority: run.manifest.authority,
  };
}

function database(
  snapshots: SubagentRunSnapshotV2[] = [],
  manifests: NativeSubagentPrivateRunManifestV2[] = [],
): MutableSubagentRunDatabaseV2 {
  return {
    version: 2,
    storeRevision: 2,
    migration: {
      status: "committed",
      adapterVersion: 1,
      source: "missing",
      sourceGeneration: "missing",
      sourceSha256: "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
      migratedAt: 1,
    },
    snapshots,
    manifests,
    approvals: [],
    effects: [],
    backgroundRuns: [],
    acceptanceRecords: [],
    pendingChatDeletions: [],
    deletionTransactions: [],
  };
}

function stateWith(databaseValue: MutableSubagentRunDatabaseV2): StorageState {
  return {
    contents: `${JSON.stringify(databaseValue, null, 2)}\n`,
    generation: "1-1-1-1-1-1-1-1-1",
    counter: 1,
    writes: 0,
  };
}

const DIGEST_A = "a".repeat(64);
const DIGEST_B = "b".repeat(64);

function effectInput(toolCallId = "tool-call-1") {
  return {
    approvalId: `approval-${toolCallId}`,
    effectId: `effect-${toolCallId}`,
    runId: "run-1",
    chatId: "chat-1",
    childId: "child-1",
    toolCallId,
    toolName: "mcp_write",
    effectKind: "mcp_mutation" as const,
    argumentDigest: DIGEST_A,
    effectDigest: DIGEST_B,
    authorityDigest: subagentAuthorityDigestV2(manifest().authority),
    expiresAt: 100,
  };
}

function effectOwner(toolCallId = "tool-call-1") {
  return {
    approvalId: `approval-${toolCallId}`,
    effectId: `effect-${toolCallId}`,
    runId: "run-1",
    chatId: "chat-1",
  };
}

test("strict V2 store persists a native authority manifest and monotonic lifecycle", async () => {
  const state = stateWith(database());
  const store = createSubagentRunStoreV2(async () => "/private/v2", {
    storageFactory: () => storage(state),
    now: () => 20,
  });
  await store.initialize();
  await store.upsert(snapshot(), manifest());
  const running = snapshot({
    revision: 2,
    state: "running",
    updatedAt: 30,
    turns: 1,
    tools: 1,
    tokens: 10,
  });
  await store.upsert(running, manifest());

  assert.deepEqual(await store.get("run-1"), running);
  assert.deepEqual(await store.listByChat("chat-1"), [running]);
  const persisted = parseMutableSubagentRunDatabaseV2(JSON.parse(state.contents ?? "null"));
  assert.equal(persisted?.storeRevision, 4);
  assert.equal(persisted?.manifests[0]?.provenance, "v2_native");

  await assert.rejects(
    store.upsert(snapshot({ revision: 3, state: "starting", updatedAt: 40 }), manifest()),
    /lifecycle cannot move backward/u,
  );
});

test("V2 store preserves projection provenance until terminal additions", async () => {
  const state = stateWith(database());
  const store = createSubagentRunStoreV2(async () => "/private/v2", {
    storageFactory: () => storage(state),
  });
  await store.initialize();
  const running = snapshot({
    state: "running",
    projectionNotices: ["task_truncated"],
  });
  await store.upsert(running, manifest());

  await assert.rejects(
    store.upsert(
      snapshot({ ...running, revision: 2, updatedAt: 20, projectionNotices: undefined }),
      manifest(),
    ),
    /lifecycle cannot move backward/u,
  );
  await assert.rejects(
    store.upsert(
      snapshot({
        ...running,
        revision: 2,
        updatedAt: 20,
        projectionNotices: ["task_truncated", "display_filtered"],
      }),
      manifest(),
    ),
    /lifecycle cannot move backward/u,
  );

  const completed = snapshot({
    ...running,
    revision: 2,
    state: "completed",
    updatedAt: 21,
    finishedAt: 21,
    terminalMarkdown: "Done.\n\n... [report truncated]",
    projectionNotices: ["task_truncated", "report_truncated", "display_filtered"],
  });
  await store.upsert(completed, manifest());
  assert.deepEqual(
    (await store.get(running.runId))?.projectionNotices,
    completed.projectionNotices,
  );
});

test("run reservations reject an over-cap batch before any queued snapshot is written", async () => {
  const state = stateWith(database());
  const store = createSubagentRunStoreV2(async () => "/private/v2", {
    storageFactory: () => storage(state),
    maxRuns: 1,
  });
  await store.initialize();
  await store.reserveRun("run-1");
  await assert.rejects(store.reserveRun("run-2"), /history is at capacity/u);
  assert.equal(state.writes, 0);

  store.releaseRunReservation("run-1");
  await store.reserveRun("run-2");
  store.releaseRunReservation("run-2");
  await store.reserveRun("run-1");
  await store.upsert(snapshot(), manifest());
  await assert.rejects(store.reserveRun("run-2"), /history is at capacity/u);
});

test("native manifest authority is immutable and cross-record exact", async () => {
  const snap = snapshot();
  const native = manifest();
  assert.ok(parseMutableSubagentRunDatabaseV2(database([snap], [native])));
  assert.equal(
    parseMutableSubagentRunDatabaseV2({
      ...database([snap], [native]),
      manifests: [{ ...native, childId: "child-other" }],
    }),
    undefined,
  );
  assert.equal(
    parseMutableSubagentRunDatabaseV2({
      ...database([snap], [native]),
      manifests: [{ ...native, authority: { ...native.authority, authorityRevision: 2 } }],
    }),
    undefined,
  );
});

test("corrupt canonical V2 blocks every read without rewriting evidence", async () => {
  const corrupt = `{"version":2,"version":2}`;
  const state: StorageState = {
    contents: corrupt,
    generation: "1-1-1-1-1-1-1-1-1",
    counter: 1,
    writes: 0,
  };
  const store = createSubagentRunStoreV2(async () => "/private/v2", {
    storageFactory: () => storage(state),
  });
  await assert.rejects(store.initialize(), /unreadable evidence and was preserved/u);
  assert.equal(state.contents, corrupt);
  assert.equal(state.writes, 0);
});

test("startup reconciles active native runs once and preserves manifests", async () => {
  const state = stateWith(
    database([snapshot({ state: "needs_attention", activity: "Needs attention." })], [manifest()]),
  );
  const store = createSubagentRunStoreV2(async () => "/private/v2", {
    storageFactory: () => storage(state),
    now: () => 50,
  });
  await store.initialize();
  const interrupted = await store.get("run-1");
  assert.equal(interrupted?.state, "interrupted");
  assert.equal(interrupted?.revision, 2);
  assert.equal(interrupted?.finishedAt, 50);
  assert.equal(
    parseMutableSubagentRunDatabaseV2(JSON.parse(state.contents ?? "null"))?.manifests[0]
      ?.provenance,
    "v2_native",
  );
});

test("chat deletion is durable, blocks late writes, and clears only on completion", async () => {
  const state = stateWith(database());
  const store = createSubagentRunStoreV2(async () => "/private/v2", {
    storageFactory: () => storage(state),
  });
  await store.initialize();
  await store.upsert(snapshot(), manifest());
  await store.deleteChat("chat-1");
  assert.equal(await store.get("run-1"), null);
  assert.deepEqual(await store.pendingChatDeletions(), ["chat-1"]);
  await assert.rejects(store.upsert(snapshot(), manifest()), /no longer available/u);
  await store.completeChatDeletion("chat-1");
  assert.deepEqual(await store.pendingChatDeletions(), []);
});

test("one stale native generation is re-read and merged before V2 acknowledgement", async () => {
  const state = stateWith(database());
  state.conflicts = 1;
  const store = createSubagentRunStoreV2(async () => "/private/v2", {
    storageFactory: () => storage(state),
  });
  await store.initialize();
  await store.upsert(snapshot(), manifest());
  assert.deepEqual(await store.get("run-1"), snapshot());
  assert.equal(state.writes, 1);
  assert.equal(state.conflicts, 0);
});

test("intentional V1 rollback-journal writes advance the committed migration checkpoint", async () => {
  const state = stateWith(database());
  const store = createSubagentRunStoreV2(async () => "/private/v2", {
    storageFactory: () => storage(state),
  });
  await store.initialize();
  await store.updateV1Checkpoint({
    source: "v1",
    sourceGeneration: "a-1-1-1-1-1-1-1-1",
    sourceSha256: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
  });
  const persisted = parseMutableSubagentRunDatabaseV2(JSON.parse(state.contents ?? "null"));
  assert.equal(persisted?.migration.source, "v1");
  assert.equal(persisted?.migration.sourceGeneration, "a-1-1-1-1-1-1-1-1");
  assert.equal(persisted?.migration.sourceSha256, "a".repeat(64));
});

test("durable effects advance monotonically from preparation through terminal evidence", async () => {
  let clock = 20;
  const state = stateWith(database([snapshot()], [manifest()]));
  const store = createSubagentRunStoreV2(async () => "/private/v2", {
    storageFactory: () => storage(state),
    now: () => clock,
  });
  await store.initialize();
  assert.equal((await store.prepareEffect(effectInput())).state, "prepared");
  clock = 21;
  assert.equal((await store.authorizeEffect(effectOwner())).state, "authorized");
  clock = 22;
  assert.equal((await store.markEffectDispatchStarted(effectOwner())).state, "dispatch_started");
  clock = 23;
  const terminalDigest = subagentEffectEvidenceDigestV2("remote_completed");
  assert.equal(
    (await store.finishEffect({ ...effectOwner(), state: "completed", terminalDigest })).state,
    "completed",
  );
  await assert.rejects(store.authorizeEffect(effectOwner()), /cannot move from completed/u);
  assert.deepEqual(
    (await store.listEffectsByChat("chat-1")).map(({ state }) => state),
    ["completed"],
  );
  assert.deepEqual(await store.listEffectActivityForRun("run-1", "chat-1"), [
    {
      version: 1,
      kind: "mcp_mutation",
      state: "completed",
      label: "Remote change completed",
      updatedAt: 23,
    },
  ]);
  const persisted = parseMutableSubagentRunDatabaseV2(JSON.parse(state.contents ?? "null"));
  assert.equal(persisted?.effects[0]?.terminalDigest, terminalDigest);
  assert.equal(persisted?.approvals[0]?.state, "consumed");
});

test("a dispatch-started MCP mutation needs local proof of no send to persist cancellation", async () => {
  const state = stateWith(database([snapshot()], [manifest()]));
  const open = () =>
    createSubagentRunStoreV2(async () => "/private/v2", {
      storageFactory: () => storage(state),
      now: () => 20,
    });
  const store = open();
  await store.initialize();
  await store.prepareEffect(effectInput());
  await store.authorizeEffect(effectOwner());
  await store.markEffectDispatchStarted(effectOwner());
  await assert.rejects(store.cancelEffectBeforeDispatch(effectOwner()), /after dispatch/u);
  await store.cancelEffectBeforeDispatch(
    effectOwner(),
    new McpToolCallNotSentError("Inventory changed"),
  );
  const reopened = open();
  await reopened.initialize();
  assert.equal((await reopened.getEffect(effectOwner()))?.state, "cancelled_before_dispatch");
  const saved = parseMutableSubagentRunDatabaseV2(JSON.parse(state.contents!));
  assert.equal(saved?.approvals[0]?.state, "cancelled");
});

test("expired prepared approval cannot cross the authorization barrier", async () => {
  let clock = 20;
  const state = stateWith(database([snapshot()], [manifest()]));
  const store = createSubagentRunStoreV2(async () => "/private/v2", {
    storageFactory: () => storage(state),
    now: () => clock,
  });
  await store.initialize();
  await store.prepareEffect({ ...effectInput(), expiresAt: 21 });
  clock = 21;
  await assert.rejects(store.authorizeEffect(effectOwner()), /expired before authorization/u);
  assert.equal((await store.getEffect(effectOwner()))?.state, "prepared");
});

test("authorized approval expiring at dispatch is durably cancelled before request bytes", async () => {
  let clock = 20;
  const state = stateWith(database([snapshot()], [manifest()]));
  const store = createSubagentRunStoreV2(async () => "/private/v2", {
    storageFactory: () => storage(state),
    now: () => clock,
  });
  await store.initialize();
  await store.prepareEffect({ ...effectInput(), expiresAt: 21 });
  await store.authorizeEffect(effectOwner());
  clock = 21;
  await assert.rejects(store.markEffectDispatchStarted(effectOwner()), /expired before dispatch/u);
  assert.equal((await store.getEffect(effectOwner()))?.state, "cancelled_before_dispatch");
});

test("effect preparation rejects imported runs and authority digest drift", async () => {
  const state = stateWith(database([snapshot()], [manifest()]));
  const store = createSubagentRunStoreV2(async () => "/private/v2", {
    storageFactory: () => storage(state),
    now: () => 20,
  });
  await store.initialize();
  await assert.rejects(
    store.prepareEffect({ ...effectInput(), authorityDigest: "d".repeat(64) }),
    /ownership does not match/u,
  );

  const importedState = stateWith(database([snapshot({ authorityRevision: 0 })], []));
  importedState.contents = `${JSON.stringify(
    {
      ...database([snapshot({ authorityRevision: 0 })], []),
      manifests: [
        {
          version: 2,
          provenance: "v1_import",
          runId: "run-1",
          generationId: "generation-1",
          childId: "child-1",
          chatId: "chat-1",
          workspaceId: "workspace-1",
          task: "Review persistence",
          reusableAuthority: false,
        },
      ],
    },
    null,
    2,
  )}\n`;
  const importedStore = createSubagentRunStoreV2(async () => "/private/v2-imported", {
    storageFactory: () => storage(importedState),
    now: () => 20,
  });
  await importedStore.initialize();
  await assert.rejects(importedStore.prepareEffect(effectInput()), /ownership does not match/u);
});

test("startup cancels undispatched effects and marks dispatched outcomes unknown without retry", async () => {
  let clock = 20;
  const state = stateWith(database([snapshot()], [manifest()]));
  const first = createSubagentRunStoreV2(async () => "/private/v2", {
    storageFactory: () => storage(state),
    now: () => clock,
  });
  await first.initialize();
  await first.prepareEffect(effectInput("tool-call-prepared"));
  await first.prepareEffect(effectInput("tool-call-dispatched"));
  await first.authorizeEffect(effectOwner("tool-call-dispatched"));
  await first.markEffectDispatchStarted(effectOwner("tool-call-dispatched"));

  clock = 50;
  const restarted = createSubagentRunStoreV2(async () => "/private/v2", {
    storageFactory: () => storage(state),
    now: () => clock,
  });
  await restarted.initialize();
  const effects = await restarted.listEffectsByChat("chat-1");
  assert.equal(
    effects.find(({ toolCallId }) => toolCallId === "tool-call-prepared")?.state,
    "cancelled_before_dispatch",
  );
  assert.equal(
    effects.find(({ toolCallId }) => toolCallId === "tool-call-dispatched")?.state,
    "unknown",
  );
});

test("private background records atomically own their matching snapshot and reject stale CAS", async () => {
  const state = stateWith(database());
  const store = createSubagentRunStoreV2(async () => "/private/v2-background", {
    storageFactory: () => storage(state),
    now: () => 20,
  });
  await store.initialize();
  const accepted = backgroundRecord();
  assert.ok(parseBackgroundSubagentRunV2(accepted));
  assert.equal(await store.background.put(accepted, null), true);
  assert.equal((await store.get("run-1"))?.execution, "background");
  assert.equal((await store.background.get("run-1"))?.snapshot.revision, 1);

  const starting = structuredClone(accepted);
  starting.snapshot = {
    ...starting.snapshot,
    revision: 2,
    state: "starting",
    activity: "Starting",
    updatedAt: 20,
  };
  starting.events = [
    ...starting.events,
    { sequence: 2, at: 20, kind: "transition", state: "starting" },
  ];
  assert.equal(await store.background.put(starting, 1), true);
  assert.equal(await store.background.put(starting, 1), false);

  const persisted = parseMutableSubagentRunDatabaseV2(JSON.parse(state.contents ?? "null"));
  assert.equal(persisted?.backgroundRuns.length, 1);
  assert.deepEqual(persisted?.backgroundRuns[0]?.snapshot, persisted?.snapshots[0]);
  assert.deepEqual(persisted?.manifests[0], backgroundManifest(persisted!.backgroundRuns[0]!));
});

test("startup reconciliation and chat deletion keep private background records synchronized", async () => {
  const accepted = backgroundRecord({ state: "running", activity: "Running", updatedAt: 10 });
  accepted.events = [
    ...accepted.events,
    { sequence: 2, at: 10, kind: "transition", state: "running" },
  ];
  const persisted = database([accepted.snapshot], [backgroundManifest(accepted)]);
  persisted.backgroundRuns = [accepted];
  const state = stateWith(persisted);
  const restarted = createSubagentRunStoreV2(async () => "/private/v2-background", {
    storageFactory: () => storage(state),
    now: () => 30,
  });
  await restarted.initialize();
  const interrupted = await restarted.background.get("run-1");
  assert.equal(interrupted?.snapshot.state, "interrupted");
  assert.equal(interrupted?.events[interrupted.events.length - 1]?.kind, "reconciled");
  assert.deepEqual(interrupted?.snapshot, await restarted.get("run-1"));

  await restarted.preflightChatDeletion("chat-1");
  await restarted.deleteChat("chat-1");
  const deleted = parseMutableSubagentRunDatabaseV2(JSON.parse(state.contents ?? "null"));
  assert.equal(deleted?.backgroundRuns.length, 0);
  assert.equal(deleted?.snapshots.length, 0);
});

test("pre-dispatch durability failure prevents a prepared acknowledgement", async () => {
  const state = stateWith(database([snapshot()], [manifest()]));
  const store = createSubagentRunStoreV2(async () => "/private/v2", {
    storageFactory: () => storage(state),
    now: () => 20,
  });
  await store.initialize();
  state.failWrites = 1;
  await assert.rejects(store.prepareEffect(effectInput()), /simulated durable write failure/u);
  assert.equal(
    parseMutableSubagentRunDatabaseV2(JSON.parse(state.contents ?? "null"))?.effects.length,
    0,
  );
});

test("failed terminal persistence stays locally visible as unknown", async () => {
  let clock = 20;
  const state = stateWith(database([snapshot()], [manifest()]));
  const store = createSubagentRunStoreV2(async () => "/private/v2", {
    storageFactory: () => storage(state),
    now: () => clock,
  });
  await store.initialize();
  await store.prepareEffect(effectInput());
  await store.authorizeEffect(effectOwner());
  await store.markEffectDispatchStarted(effectOwner());
  clock = 30;
  state.failWrites = 1;
  await assert.rejects(
    store.finishEffect({
      ...effectOwner(),
      state: "remote_error",
      terminalDigest: subagentEffectEvidenceDigestV2("remote_error"),
    }),
    /simulated durable write failure/u,
  );
  assert.equal((await store.getEffect(effectOwner()))?.state, "unknown");
  assert.equal((await store.listEffectsByChat("chat-1"))[0]?.state, "unknown");
  assert.equal(
    (
      await store.finishEffect({
        ...effectOwner(),
        state: "completed",
        terminalDigest: subagentEffectEvidenceDigestV2("late_completion"),
      })
    ).state,
    "unknown",
  );
  await store.preflightChatDeletion("chat-1");
  await store.deleteChat("chat-1");
  assert.equal(
    parseMutableSubagentRunDatabaseV2(JSON.parse(state.contents ?? "null"))?.effects.length,
    0,
  );
});

test("a proven externally persisted terminal outcome supersedes conservative local unknown", async () => {
  let clock = 20;
  const state = stateWith(database([snapshot()], [manifest()]));
  const store = createSubagentRunStoreV2(async () => "/private/v2", {
    storageFactory: () => storage(state),
    now: () => clock,
  });
  await store.initialize();
  await store.prepareEffect(effectInput());
  await store.authorizeEffect(effectOwner());
  await store.markEffectDispatchStarted(effectOwner());
  clock = 30;
  state.failWrites = 1;
  await assert.rejects(
    store.finishEffect({
      ...effectOwner(),
      state: "completed",
      terminalDigest: subagentEffectEvidenceDigestV2("first_completion"),
    }),
  );

  const durable = parseMutableSubagentRunDatabaseV2(JSON.parse(state.contents ?? "null"))!;
  const terminalDigest = subagentEffectEvidenceDigestV2("external_completion");
  durable.effects[0] = {
    ...durable.effects[0]!,
    state: "completed",
    updatedAt: 31,
    terminalDigest,
  };
  durable.approvals[0] = { ...durable.approvals[0]!, updatedAt: 31 };
  state.contents = `${JSON.stringify(durable, null, 2)}\n`;
  assert.equal((await store.getEffect(effectOwner()))?.state, "completed");
  assert.equal((await store.getEffect(effectOwner()))?.terminalDigest, terminalDigest);
});

test("generation-conflict terminalization is not shadowed by conservative unknown", async () => {
  let clock = 20;
  const state = stateWith(database([snapshot()], [manifest()]));
  const store = createSubagentRunStoreV2(async () => "/private/v2", {
    storageFactory: () => storage(state),
    now: () => clock,
  });
  await store.initialize();
  await store.prepareEffect(effectInput());
  await store.authorizeEffect(effectOwner());
  await store.markEffectDispatchStarted(effectOwner());
  clock = 30;
  const competingDigest = subagentEffectEvidenceDigestV2("competing_completion");
  state.conflicts = 1;
  state.onConflict = () => {
    const durable = parseMutableSubagentRunDatabaseV2(JSON.parse(state.contents ?? "null"))!;
    durable.storeRevision += 1;
    durable.effects[0] = {
      ...durable.effects[0]!,
      state: "completed",
      updatedAt: 30,
      terminalDigest: competingDigest,
    };
    durable.approvals[0] = { ...durable.approvals[0]!, updatedAt: 30 };
    state.contents = `${JSON.stringify(durable, null, 2)}\n`;
  };
  await assert.rejects(
    store.finishEffect({
      ...effectOwner(),
      state: "remote_error",
      terminalDigest: subagentEffectEvidenceDigestV2("losing_completion"),
    }),
    /must be dispatch-started/u,
  );
  const proven = await store.getEffect(effectOwner());
  assert.equal(proven?.state, "completed");
  assert.equal(proven?.terminalDigest, competingDigest);
});

test("chat deletion blocks active effects and removes terminal effect evidence with its tombstone", async () => {
  const state = stateWith(database([snapshot()], [manifest()]));
  const store = createSubagentRunStoreV2(async () => "/private/v2", {
    storageFactory: () => storage(state),
    now: () => 20,
  });
  await store.initialize();
  await store.prepareEffect(effectInput());
  await assert.rejects(store.deleteChat("chat-1"), /active durable effects/u);
  assert.ok(await store.get("run-1"));
  await store.cancelEffectBeforeDispatch(effectOwner());
  await store.deleteChat("chat-1");
  const persisted = parseMutableSubagentRunDatabaseV2(JSON.parse(state.contents ?? "null"));
  assert.equal(persisted?.effects.length, 0);
  assert.equal(persisted?.approvals.length, 0);
  assert.deepEqual(persisted?.pendingChatDeletions, ["chat-1"]);
});

test("generation-fenced secondary indexes serve cached reads via stat, return defensive clones, and reload on external edits or mode drift", async () => {
  const state = stateWith(database());
  let reads = 0;
  let stats = 0;
  let invalidModeOnce = false;
  const fencedStorage = (): SubagentRunStoreStorage => {
    const base = storage(state);
    return {
      ...base,
      async stat() {
        stats += 1;
        if (invalidModeOnce) {
          invalidModeOnce = false;
          throw new SubagentRunStoreStorageError("invalid_mode");
        }
        if (state.contents === undefined) {
          return { status: "missing", generation: "missing" };
        }
        return { status: "data", generation: state.generation as string };
      },
      async read() {
        reads += 1;
        return base.read();
      },
    };
  };

  const store = createSubagentRunStoreV2(async () => "/private/v2-indexed", {
    storageFactory: fencedStorage,
    now: () => 20,
  });
  await store.initialize();
  assert.equal(reads, 1);

  const runA = snapshot({ runId: "run-1", chatId: "chat-1", updatedAt: 20 });
  const manifestA = manifest();
  const runB = snapshot({
    runId: "run-2",
    childId: "child-2",
    chatId: "chat-2",
    updatedAt: 25,
  });
  const manifestB: NativeSubagentPrivateRunManifestV2 = {
    ...manifest(),
    runId: "run-2",
    childId: "child-2",
    chatId: "chat-2",
    authority: createSubagentAuthorityV2({
      ...manifest().authority,
      grantId: "grant-2",
      runId: "run-2",
      chatId: "chat-2",
    }),
  };
  await store.upsert(runA, manifestA);
  await store.upsert(runB, manifestB);
  await store.prepareEffect(effectInput("tool-indexed"));
  await store.authorizeEffect(effectOwner("tool-indexed"));
  await store.markEffectDispatchStarted(effectOwner("tool-indexed"));

  const bgSnapshot = snapshot({
    runId: "run-bg",
    childId: "child-bg",
    chatId: "chat-1",
    execution: "background",
    context: "fresh",
    updatedAt: 15,
  });
  const bg = backgroundRecord({
    runId: "run-bg",
    childId: "child-bg",
    chatId: "chat-1",
    updatedAt: 15,
  });
  bg.snapshot = bgSnapshot;
  bg.manifest = {
    ...bg.manifest,
    authority: createSubagentAuthorityV2({
      ...manifest().authority,
      grantId: "grant-bg",
      treeRootId: "run-bg",
      runId: "run-bg",
      execution: "background",
      context: "fresh",
    }),
  };
  assert.equal(await store.background.put(bg, null), true);

  // Writes advanced the cached generation without rereading durable bytes.
  assert.equal(reads, 1);
  const statsBeforeReads = stats;

  const gotA = await store.get("run-1");
  const chat1List = await store.listByChat("chat-1");
  const combined = await store.getWithEffectActivity("run-1", "chat-1");
  const crossChatCombined = await store.getWithEffectActivity("run-1", "chat-2");
  const effectById = await store.getEffect(effectOwner("tool-indexed"));
  const chatEffects = await store.listEffectsByChat("chat-1");
  const runEffects = await store.listEffectActivityForRun("run-1", "chat-1");
  const bgGot = await store.background.get("run-bg");
  const bgList = await store.background.list();

  assert.equal(reads, 1);
  assert.equal(stats - statsBeforeReads, 9);
  assert.deepEqual(gotA, runA);
  assert.deepEqual(
    chat1List.map((entry) => entry.runId),
    ["run-1", "run-bg"],
  );
  assert.deepEqual(combined?.snapshot, runA);
  assert.equal(combined?.effects.length, 1);
  assert.equal(combined?.effects[0]?.state, "dispatch_started");
  assert.equal(crossChatCombined, null);
  assert.equal(effectById?.state, "dispatch_started");
  assert.equal(chatEffects.length, 1);
  assert.deepEqual(runEffects, combined?.effects);
  assert.equal(bgGot?.snapshot.runId, "run-bg");
  assert.equal(bgList.length, 1);

  // Mutating returned objects or arrays never corrupts cached indexes.
  gotA!.warnings.push("mutated-warning");
  chat1List[0]!.label = "mutated-label";
  chat1List.pop();
  combined!.snapshot.label = "mutated-combined";
  combined!.effects[0]!.label = "mutated-effect";
  bgGot!.events.push({ sequence: 99, at: 99, kind: "transition", state: "completed" });
  bgList[0]!.snapshot.label = "mutated-bg";
  assert.deepEqual(await store.get("run-1"), runA);
  assert.equal((await store.listByChat("chat-1")).length, 2);
  assert.notEqual(
    (await store.getWithEffectActivity("run-1", "chat-1"))?.effects[0]?.label,
    "mutated-effect",
  );
  assert.equal((await store.background.get("run-bg"))?.events.length, 1);
  assert.equal(reads, 1);

  // External generation advance triggers exactly one full durable reload.
  const durable = parseMutableSubagentRunDatabaseV2(JSON.parse(state.contents ?? "null"))!;
  durable.storeRevision += 1;
  durable.snapshots = durable.snapshots.map((entry) =>
    entry.runId === "run-2"
      ? { ...entry, revision: 2, label: "Externally updated", updatedAt: 40 }
      : entry,
  );
  state.counter += 1;
  state.generation = `${state.counter.toString(16)}-1-1-1-1-1-1-1-1`;
  state.contents = `${JSON.stringify(durable, null, 2)}\n`;

  assert.equal((await store.get("run-2"))?.label, "Externally updated");
  assert.equal(reads, 2);
  assert.equal((await store.get("run-2"))?.label, "Externally updated");
  assert.equal(reads, 2);

  // Permissive mode drift reported by stat falls back to read() to repair and reload.
  invalidModeOnce = true;
  assert.equal((await store.get("run-2"))?.label, "Externally updated");
  assert.equal(reads, 3);
});

test("storage doubles without stat fall back to generation-checked read calls", async () => {
  const state = stateWith(database([snapshot()], [manifest()]));
  let reads = 0;
  const base = storage(state);
  const store = createSubagentRunStoreV2(async () => "/private/v2-no-stat", {
    storageFactory: () => ({
      ...base,
      async read() {
        reads += 1;
        return base.read();
      },
    }),
    now: () => 20,
  });
  await store.initialize();
  assert.equal(reads, 1);
  assert.equal((await store.get("run-1"))?.runId, "run-1");
  assert.equal((await store.getWithEffectActivity("run-1", "chat-1"))?.snapshot.runId, "run-1");
  assert.equal(reads, 3);
});

test("authority digest caches frozen authorities without colliding distinct grants", () => {
  const first = manifest().authority;
  const second = createSubagentAuthorityV2({
    ...first,
    grantId: "grant-distinct",
  });
  const digest1 = subagentAuthorityDigestV2(first);
  const digest2 = subagentAuthorityDigestV2(first);
  const digestDistinct = subagentAuthorityDigestV2(second);
  const uncachedClone = structuredClone(first);
  assert.equal(digest1, digest2);
  assert.equal(subagentAuthorityDigestV2(uncachedClone), digest1);
  assert.notEqual(digest1, digestDistinct);
});

test("compact serialization and incremental index patching stay consistent with fresh reload across mutations", async () => {
  const state = stateWith(database([], []));
  let reads = 0;
  const clockNow = 100;
  const base = storage(state);
  const store = createSubagentRunStoreV2(async () => "/private/v2-incremental", {
    storageFactory: () => ({
      ...base,
      async read() {
        reads += 1;
        return base.read();
      },
      async stat() {
        return state.contents === undefined
          ? { status: "missing" as const, generation: "missing" as const }
          : { status: "data" as const, generation: state.generation };
      },
    }),
    now: () => clockNow,
  });
  await store.initialize();
  assert.equal(reads, 1);

  const s1 = snapshot({ runId: "run-1", chatId: "chat-1", updatedAt: 20 });
  const m1 = manifest();
  const s2 = snapshot({ runId: "run-2", childId: "child-2", chatId: "chat-1", updatedAt: 40 });
  const m2: NativeSubagentPrivateRunManifestV2 = {
    ...manifest(),
    runId: "run-2",
    childId: "child-2",
    chatId: "chat-1",
    authority: createSubagentAuthorityV2({
      ...manifest().authority,
      grantId: "grant-2",
      runId: "run-2",
      chatId: "chat-1",
    }),
  };
  await store.upsert(s1, m1);

  // Verify persisted JSON is compact (no pretty multi-space indent).
  assert.ok(state.contents?.endsWith("\n"));
  assert.equal(state.contents?.includes('\n  "'), false);

  await store.upsert(s2, m2);

  await store.prepareEffect({
    ...effectInput("tool-patch-1"),
    expiresAt: 10_000,
  });
  const owner = effectOwner("tool-patch-1");
  await store.authorizeEffect(owner);
  await store.markEffectDispatchStarted(owner);
  const terminalDigest = subagentEffectEvidenceDigestV2("remote_completed");
  await store.finishEffect({
    ...owner,
    state: "completed",
    terminalDigest,
  });

  await store.upsertWorkflowRun({
    version: 2,
    workflowId: "wf-1",
    chatId: "chat-1",
    workspaceId: s1.workspaceId,
    state: "interrupted",
    createdAt: 50,
    updatedAt: 60,
    finishedAt: 60,
    resumeChainDepth: 0,
    autoResumeEligible: true,
    descriptor: {
      version: 2,
      kind: "pipeline",
      definitionDigest: DIGEST_A,
      label: "Release pipeline",
      isolation: "lane-worktree",
      sanitizedPayloadJson: '{"lanes":[]}',
      reusableAuthority: false,
    },
    steps: [],
  });
  const claimed = await store.claimWorkflowResume({
    workflowId: "wf-1",
    chatId: "chat-1",
    claimId: "claim-1",
    ownerId: "owner-1",
  });
  assert.equal(claimed.claimed, true);
  assert.equal(await store.releaseWorkflowResumeClaim("wf-1", "claim-1"), true);

  // Reading every index must serve from cache (reads remains 1).
  assert.deepEqual(
    (await store.listByChat("chat-1")).map((entry) => entry.runId),
    ["run-2", "run-1"],
  );
  const withEffects = await store.getWithEffectActivity("run-1", "chat-1");
  assert.equal(withEffects?.effects[0]?.state, "completed");
  assert.equal((await store.getWorkflowRun("wf-1"))?.activeClaim, undefined);
  assert.equal(reads, 1);

  // Compare all reads against a cold second store loading the exact persisted bytes.
  const cold = createSubagentRunStoreV2(async () => "/private/v2-incremental", {
    storageFactory: () => storage(state),
    now: () => clockNow,
  });
  await cold.initialize();
  assert.deepEqual(await cold.listByChat("chat-1"), await store.listByChat("chat-1"));
  assert.deepEqual(
    await cold.getWithEffectActivity("run-1", "chat-1"),
    await store.getWithEffectActivity("run-1", "chat-1"),
  );
  assert.deepEqual(await cold.getWorkflowRun("wf-1"), await store.getWorkflowRun("wf-1"));
});
