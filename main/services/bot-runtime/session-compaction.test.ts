import assert from "node:assert/strict";
import { mkdtempSync, rmSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { DatabaseSync } from "node:sqlite";
import { after, test } from "node:test";
import { BACKGROUND_CONTEXT } from "@earendil-works/chord/context";
import { AssistantEntry, createRegistry, Harness } from "@earendil-works/pi-durable";
import { openNodeSqliteStorage } from "@earendil-works/pi-durable/storage/sqlite/node";
import { fauxAssistantMessage } from "@earendil-works/pi-ai/providers/faux";
import {
  BOT_SESSION_FILE,
  createBotHarnessHost,
  isBotHarnessHostUnavailable,
} from "./harness-host.js";
import {
  compactSessionBatch,
  computeAdaptiveRestMs,
  runSessionCompaction,
} from "./session-compaction.js";
import { createBotSessionService } from "./bot-session-service.js";
import { createFauxModels, FAUX_MODEL_REF, waitFor } from "./test-support/faux.js";
import { recordingDeps } from "./test-support/fixtures.js";
import { AIDEN_PI_CLIENT_IDENTITY } from "../pi-client-identity.js";
import { initializeSqliteReclamation } from "../sqlite-reclamation.js";

const ctx = BACKGROUND_CONTEXT;
const roots: string[] = [];
function tempDir(prefix = "aiden-session-compact-"): string {
  const dir = mkdtempSync(path.join(os.tmpdir(), prefix));
  roots.push(dir);
  return dir;
}

after(() => {
  for (const dir of roots) rmSync(dir, { recursive: true, force: true });
});

async function createSeededSession(sessionPath: string): Promise<void> {
  const storage = await openNodeSqliteStorage(sessionPath);
  const faux = createFauxModels([
    fauxAssistantMessage("answer one"),
    fauxAssistantMessage("answer two"),
  ]);
  const harness = await Harness.open(
    storage,
    {
      models: faux.models,
      identity: AIDEN_PI_CLIENT_IDENTITY,
      registry: createRegistry(),
    },
    ctx,
  );
  const conv = await harness.root(ctx);
  await conv.configure({ model: FAUX_MODEL_REF }, ctx);
  await (await conv.submit({ type: "input", content: "turn 1" }, ctx)).wait(ctx);
  await (await conv.submit({ type: "input", content: "turn 2" }, ctx)).wait(ctx);
  await harness.close(ctx);
}

test("compactSessionBatch deletes superseded document_revisions in bounded batches while keeping Pi Durable readable", async () => {
  const dir = tempDir();
  const sessionPath = path.join(dir, "session.sqlite");
  await createSeededSession(sessionPath);

  // Seed 25 superseded revisions on a current-only document (`pi.live` has history='latest')
  // below its latest base seq.
  const db = new DatabaseSync(sessionPath);
  const liveDoc = db
    .prepare(
      `SELECT d.id, MAX(dr.seq) AS latest_seq
       FROM documents d
       INNER JOIN document_revisions dr ON dr.document_id = d.id AND dr.kind = 'base'
       WHERE json_extract(d.record, '$.history') = 'latest'
       GROUP BY d.id
       LIMIT 1`,
    )
    .get() as { id: number; latest_seq: number } | undefined;
  assert.ok(liveDoc, "expected a current-only document with a base revision");

  // Insert a higher base revision so older ones are superseded.
  const newBaseSeq = liveDoc.latest_seq + 100;
  db.prepare(
    "INSERT INTO document_revisions (document_id, seq, kind, version, content) VALUES (?, ?, 'base', 1, '{}')",
  ).run(liveDoc.id, newBaseSeq);
  for (let offset = 1; offset <= 25; offset += 1) {
    db.prepare(
      "INSERT INTO document_revisions (document_id, seq, kind, version, content) VALUES (?, ?, 'delta', 1, '[]')",
    ).run(liveDoc.id, liveDoc.latest_seq + offset);
  }

  // First bounded batch of 10 deletes 10 rows and reports hasMore = true.
  const batch1 = compactSessionBatch(db, { batchSize: 10 });
  assert.equal(batch1.skippedReason, undefined);
  assert.equal(batch1.deletedRevisions, 10);
  assert.equal(batch1.hasMore, true);

  // Remaining revisions are cleaned up in subsequent batches.
  const batch2 = compactSessionBatch(db, { batchSize: 50 });
  assert.ok(batch2.deletedRevisions >= 15);
  assert.equal(batch2.hasMore, false);

  // Latest base revision is preserved.
  const remainingBase = db
    .prepare("SELECT seq FROM document_revisions WHERE document_id = ? AND seq = ?")
    .get(liveDoc.id, newBaseSeq);
  assert.ok(remainingBase, "latest base revision must be preserved");
  db.close();

  // Verify Pi Durable still opens and reads the conversation cleanly.
  const storage = await openNodeSqliteStorage(sessionPath);
  const harness = await Harness.open(
    storage,
    {
      models: createFauxModels().models,
      identity: AIDEN_PI_CLIENT_IDENTITY,
      registry: createRegistry(),
    },
    ctx,
  );
  try {
    const conv = await harness.root(ctx);
    const view = await conv.context(ctx);
    assert.equal(view.entries.filter((e) => e.kind === AssistantEntry.kind).length, 2);
  } finally {
    await harness.close(ctx);
  }
});

test("compactSessionBatch refuses to compact when active Pi Durable tasks or unfinished submissions exist", async () => {
  const dir = tempDir();
  const sessionPath = path.join(dir, "session.sqlite");
  await createSeededSession(sessionPath);

  const db = new DatabaseSync(sessionPath);
  try {
    // Simulate an active running task.
    db.prepare(
      `INSERT INTO tasks (id, conversation_id, kind, status, abort_requested, background, record)
       VALUES (9999, 1, 'pi.generation', 'running', 0, 0, '{"id":9999}')`,
    ).run();
    const blockedByTask = compactSessionBatch(db, { batchSize: 10 });
    assert.equal(blockedByTask.skippedReason, "active_tasks");
    assert.equal(blockedByTask.rowsAffected, 0);

    // Mark task terminal, insert an unfinished 'placed' submission.
    db.prepare("UPDATE tasks SET status = 'terminal' WHERE id = 9999").run();
    db.prepare(
      `INSERT INTO submissions (id, conversation_id, request_id, status, record)
       VALUES (9998, 1, NULL, 'placed', '{"id":9998}')`,
    ).run();
    const blockedBySub = compactSessionBatch(db, { batchSize: 10 });
    assert.equal(blockedBySub.skippedReason, "active_submissions");
    assert.equal(blockedBySub.rowsAffected, 0);
  } finally {
    db.close();
  }
});

test("runSessionCompaction uses adaptive rest pauses, respects AbortSignal, and runs reclaimSqlitePages", async () => {
  assert.equal(computeAdaptiveRestMs(0, { minRestMs: 25, maxRestMs: 500, restMultiplier: 3 }), 25);
  assert.equal(
    computeAdaptiveRestMs(50, { minRestMs: 25, maxRestMs: 500, restMultiplier: 3 }),
    150,
  );
  assert.equal(
    computeAdaptiveRestMs(999, { minRestMs: 25, maxRestMs: 500, restMultiplier: 3 }),
    500,
  );

  const dir = tempDir();
  const sessionPath = path.join(dir, "session.sqlite");
  await createSeededSession(sessionPath);

  // Seed 15 large superseded revisions so freeing them reclaims pages/bytes.
  const db = new DatabaseSync(sessionPath);
  const liveDoc = db
    .prepare(
      `SELECT d.id, MAX(dr.seq) AS latest_seq
       FROM documents d
       INNER JOIN document_revisions dr ON dr.document_id = d.id AND dr.kind = 'base'
       WHERE json_extract(d.record, '$.history') = 'latest'
       GROUP BY d.id
       LIMIT 1`,
    )
    .get() as { id: number; latest_seq: number };
  db.prepare(
    "INSERT INTO document_revisions (document_id, seq, kind, version, content) VALUES (?, ?, 'base', 1, '{}')",
  ).run(liveDoc.id, liveDoc.latest_seq + 50);
  const largeDelta = JSON.stringify({ pad: "x".repeat(4096) });
  for (let i = 1; i <= 15; i += 1) {
    db.prepare(
      "INSERT INTO document_revisions (document_id, seq, kind, version, content) VALUES (?, ?, 'delta', 1, ?)",
    ).run(liveDoc.id, liveDoc.latest_seq + i, largeDelta);
  }
  db.close();

  // Dry-run inspects candidates without mutating rows or claiming reclamation.
  const dry = await runSessionCompaction(sessionPath, { batchSize: 100, dryRun: true });
  assert.equal(dry.dryRun, true);
  assert.equal(dry.deletedRevisions, 0);
  assert.ok(dry.candidateRevisions >= 15);
  assert.equal(dry.reclaimed, false);
  assert.equal(dry.convertedAutoVacuum, false);

  const sleeps: number[] = [];
  const result = await runSessionCompaction(sessionPath, {
    batchSize: 6,
    maxBatches: 10,
    minRestMs: 10,
    maxRestMs: 100,
    sleep: async (ms) => {
      sleeps.push(ms);
    },
  });
  assert.ok(result.batchesRun >= 3);
  assert.ok(result.deletedRevisions >= 15);
  assert.ok(sleeps.length >= 2, "must insert adaptive rest pauses between batches");
  assert.equal(result.convertedAutoVacuum, true, "legacy auto_vacuum=0 DB converted offline");
  assert.equal(result.reclaimed, true);
  assert.ok(result.reclaimedBytes > 0);
  assert.equal(result.aborted, false);

  // A second pass with nothing to delete or reclaim accurately reports reclaimed = false.
  const noop = await runSessionCompaction(sessionPath);
  assert.equal(noop.totalRowsAffected, 0);
  assert.equal(noop.reclaimed, false);
  assert.equal(noop.reclaimedPages, 0);

  // Verify AbortSignal stops immediately.
  const controller = new AbortController();
  controller.abort();
  const aborted = await runSessionCompaction(sessionPath, { signal: controller.signal });
  assert.equal(aborted.aborted, true);
  assert.equal(aborted.batchesRun, 0);
});

test("compactSessionBatch never strips history from history='full', 'rewindable', or unspecified-history documents regardless of scope or retirement", async () => {
  const dir = tempDir("aiden-session-preserve-");
  const sessionPath = path.join(dir, "session.sqlite");
  const initDb = new DatabaseSync(sessionPath);
  initializeSqliteReclamation(initDb);
  initDb.close();
  await createSeededSession(sessionPath);

  const db = new DatabaseSync(sessionPath);
  try {
    const protectedDocs = [
      {
        id: 8101,
        kind: "test.session-full",
        scopeKind: "session",
        ownerId: 0,
        retiredAt: null,
        record: {
          id: 8101,
          kind: "test.session-full",
          scope: { kind: "session" },
          history: "full",
          fork: "none",
          createdAt: 1,
        },
      },
      {
        id: 8102,
        kind: "test.task-rewindable",
        scopeKind: "task",
        ownerId: 42,
        retiredAt: 50,
        record: {
          id: 8102,
          kind: "test.task-rewindable",
          scope: { kind: "task", taskId: 42 },
          history: "rewindable",
          fork: "none",
          createdAt: 1,
          retiredAt: 50,
        },
      },
      {
        id: 8103,
        kind: "test.conv-retired-full",
        scopeKind: "conversation",
        ownerId: 1,
        retiredAt: 50,
        record: {
          id: 8103,
          kind: "test.conv-retired-full",
          scope: { kind: "conversation", conversationId: 1 },
          history: "full",
          fork: "none",
          createdAt: 1,
          retiredAt: 50,
        },
      },
      {
        id: 8104,
        kind: "test.session-unspecified",
        scopeKind: "session",
        ownerId: 0,
        retiredAt: null,
        record: {
          id: 8104,
          kind: "test.session-unspecified",
          scope: { kind: "session" },
          createdAt: 1,
        },
      },
    ];

    for (const doc of protectedDocs) {
      db.prepare(
        `INSERT INTO documents (id, kind, family, key_value, scope_kind, owner_id, created_at, retired_at, record)
         VALUES (?, ?, 0, '', ?, ?, 1, ?, ?)`,
      ).run(
        doc.id,
        doc.kind,
        doc.scopeKind,
        doc.ownerId,
        doc.retiredAt,
        JSON.stringify(doc.record),
      );
      db.prepare(
        "INSERT INTO document_revisions (document_id, seq, kind, version, content) VALUES (?, 1, 'base', 1, '{}')",
      ).run(doc.id);
      db.prepare(
        "INSERT INTO document_revisions (document_id, seq, kind, version, content) VALUES (?, 2, 'delta', 1, '[]')",
      ).run(doc.id);
      db.prepare(
        "INSERT INTO document_revisions (document_id, seq, kind, version, content) VALUES (?, 10, 'base', 1, '{}')",
      ).run(doc.id);
    }

    // Run compaction: NONE of the protected documents' historical revisions may be deleted.
    const batch = compactSessionBatch(db, { batchSize: 100 });
    assert.equal(batch.skippedReason, undefined);
    for (const doc of protectedDocs) {
      const count = (
        db
          .prepare("SELECT COUNT(*) AS cnt FROM document_revisions WHERE document_id = ?")
          .get(doc.id) as { cnt: number }
      ).cnt;
      assert.equal(
        count,
        3,
        `expected all 3 revisions of ${doc.kind} to remain intact after compaction`,
      );
    }
  } finally {
    db.close();
  }
});

test("runSessionCompaction accurately reports reclaimed=false on auto_vacuum=0 when conversion is disabled", async () => {
  const dir = tempDir("aiden-session-noreclaim-");
  const sessionPath = path.join(dir, "session.sqlite");
  await createSeededSession(sessionPath);

  const db = new DatabaseSync(sessionPath);
  const liveDoc = db
    .prepare(
      `SELECT d.id, MAX(dr.seq) AS latest_seq
       FROM documents d
       INNER JOIN document_revisions dr ON dr.document_id = d.id AND dr.kind = 'base'
       WHERE json_extract(d.record, '$.history') = 'latest'
       GROUP BY d.id
       LIMIT 1`,
    )
    .get() as { id: number; latest_seq: number };
  db.prepare(
    "INSERT INTO document_revisions (document_id, seq, kind, version, content) VALUES (?, ?, 'base', 1, '{}')",
  ).run(liveDoc.id, liveDoc.latest_seq + 50);
  db.prepare(
    "INSERT INTO document_revisions (document_id, seq, kind, version, content) VALUES (?, ?, 'delta', 1, ?)",
  ).run(liveDoc.id, liveDoc.latest_seq + 1, JSON.stringify({ pad: "y".repeat(8192) }));
  db.close();

  const res = await runSessionCompaction(sessionPath, { convertLegacyAutoVacuum: false });
  assert.ok(res.deletedRevisions >= 1);
  assert.equal(res.convertedAutoVacuum, false);
  assert.equal(res.reclaimed, false);
  assert.equal(res.reclaimedPages, 0);
});

test("createBotHarnessHost and createBotSessionService keep idle compaction opt-in by default", async () => {
  const profile = tempDir("aiden-host-optin-");
  const fauxModels = createFauxModels([fauxAssistantMessage("one"), fauxAssistantMessage("two")]);
  const service = await createBotSessionService({
    profileDir: profile,
    models: fauxModels.models,
    extension: recordingDeps(),
    resolveModel: async () => FAUX_MODEL_REF,
    knownBotIds: async () => new Set(["bot-optin"]),
    idleCloseMs: 40,
    // idleCompaction intentionally omitted -> must NOT compact on idle close.
  });
  try {
    const sent = await service.send("bot-optin", { text: "hi", requestId: "req-1" });
    await service.awaitReply("bot-optin", sent.submissionId, new AbortController().signal);
    const sessionPath = path.join(profile, "bots", "bot-optin", BOT_SESSION_FILE);
    await waitFor(
      () => {
        // Wait past idleCloseMs for the harness to close.
        const check = new DatabaseSync(sessionPath, { readOnly: true });
        try {
          return (
            check
              .prepare("SELECT 1 FROM submissions WHERE status IN ('queued', 'placed') LIMIT 1")
              .get() === undefined
          );
        } finally {
          check.close();
        }
      },
      { what: "turn settlement" },
    );
    await new Promise((resolve) => setTimeout(resolve, 120));

    // Seed superseded revisions on a history='latest' doc, then reopen + let idle close happen again.
    const db = new DatabaseSync(sessionPath);
    const docId = 9050;
    db.prepare(
      `INSERT INTO documents (id, kind, family, key_value, scope_kind, owner_id, created_at, retired_at, record)
       VALUES (?, 'test.optin', 0, '', 'conversation', 1, 1, NULL, ?)`,
    ).run(
      docId,
      JSON.stringify({
        id: docId,
        kind: "test.optin",
        scope: { kind: "conversation", conversationId: 1 },
        history: "latest",
        fork: "none",
        createdAt: 1,
      }),
    );
    db.prepare(
      "INSERT INTO document_revisions (document_id, seq, kind, version, content) VALUES (?, 10, 'base', 1, '{}')",
    ).run(docId);
    db.prepare(
      "INSERT INTO document_revisions (document_id, seq, kind, version, content) VALUES (?, 1, 'delta', 1, '[]')",
    ).run(docId);
    db.close();

    const sent2 = await service.send("bot-optin", { text: "again", requestId: "req-2" });
    await service.awaitReply("bot-optin", sent2.submissionId, new AbortController().signal);
    await new Promise((resolve) => setTimeout(resolve, 150));

    const verify = new DatabaseSync(sessionPath, { readOnly: true });
    try {
      const cnt = (
        verify
          .prepare(
            "SELECT COUNT(*) AS cnt FROM document_revisions WHERE document_id = ? AND seq < 10",
          )
          .get(docId) as { cnt: number }
      ).cnt;
      assert.equal(cnt, 1, "idle compaction must not run when idleCompaction is omitted");
    } finally {
      verify.close();
    }
  } finally {
    await service.shutdown();
  }
});

test("createBotSessionService forwards explicit idleCompaction policy to compact safely after idle close", async () => {
  const profile = tempDir("aiden-service-explicit-compact-");
  const fauxModels = createFauxModels([fauxAssistantMessage("one"), fauxAssistantMessage("two")]);
  const service = await createBotSessionService({
    profileDir: profile,
    models: fauxModels.models,
    extension: recordingDeps(),
    resolveModel: async () => FAUX_MODEL_REF,
    knownBotIds: async () => new Set(["bot-explicit"]),
    idleCloseMs: 40,
    idleCompaction: {
      batchSize: 10,
      minRestMs: 0,
      maxRestMs: 5,
      sleep: async () => undefined,
    },
  });
  try {
    const sent = await service.send("bot-explicit", { text: "hi", requestId: "req-e1" });
    await service.awaitReply("bot-explicit", sent.submissionId, new AbortController().signal);
    await new Promise((resolve) => setTimeout(resolve, 120));

    const sessionPath = path.join(profile, "bots", "bot-explicit", BOT_SESSION_FILE);
    const db = new DatabaseSync(sessionPath);
    db.prepare(
      `INSERT INTO documents (id, kind, family, key_value, scope_kind, owner_id, created_at, retired_at, record)
       VALUES (9060, 'test.latest', 0, '', 'conversation', 1, 1, NULL, ?)`,
    ).run(
      JSON.stringify({
        id: 9060,
        kind: "test.latest",
        scope: { kind: "conversation", conversationId: 1 },
        history: "latest",
        fork: "none",
        createdAt: 1,
      }),
    );
    db.prepare(
      "INSERT INTO document_revisions (document_id, seq, kind, version, content) VALUES (9060, 1, 'delta', 1, '[]')",
    ).run();
    db.prepare(
      "INSERT INTO document_revisions (document_id, seq, kind, version, content) VALUES (9060, 10, 'base', 1, '{}')",
    ).run();
    db.prepare(
      `INSERT INTO documents (id, kind, family, key_value, scope_kind, owner_id, created_at, retired_at, record)
       VALUES (9061, 'test.full', 0, '', 'session', 0, 1, NULL, ?)`,
    ).run(
      JSON.stringify({
        id: 9061,
        kind: "test.full",
        scope: { kind: "session" },
        history: "full",
        fork: "none",
        createdAt: 1,
      }),
    );
    db.prepare(
      "INSERT INTO document_revisions (document_id, seq, kind, version, content) VALUES (9061, 1, 'delta', 1, '[]')",
    ).run();
    db.prepare(
      "INSERT INTO document_revisions (document_id, seq, kind, version, content) VALUES (9061, 10, 'base', 1, '{}')",
    ).run();
    db.close();

    const sent2 = await service.send("bot-explicit", { text: "again", requestId: "req-e2" });
    await service.awaitReply("bot-explicit", sent2.submissionId, new AbortController().signal);

    await waitFor(
      () => {
        const check = new DatabaseSync(sessionPath, { readOnly: true });
        try {
          const latestSuperseded = (
            check
              .prepare(
                "SELECT COUNT(*) AS cnt FROM document_revisions WHERE document_id = 9060 AND seq < 10",
              )
              .get() as { cnt: number }
          ).cnt;
          return latestSuperseded === 0;
        } finally {
          check.close();
        }
      },
      { what: "explicit service idleCompaction to prune history='latest'" },
    );

    const check = new DatabaseSync(sessionPath, { readOnly: true });
    try {
      const fullCount = (
        check
          .prepare("SELECT COUNT(*) AS cnt FROM document_revisions WHERE document_id = 9061")
          .get() as { cnt: number }
      ).cnt;
      assert.equal(fullCount, 2, "non-conversation history='full' doc must remain untouched");
    } finally {
      check.close();
    }
  } finally {
    await service.shutdown();
  }
});

test("harness-host triggers throttled background compaction on idle close and aborts cleanly on reopen", async () => {
  const profile = tempDir("aiden-host-compact-");
  const fauxModels = createFauxModels([
    fauxAssistantMessage("hello"),
    fauxAssistantMessage("after idle"),
  ]);
  let compactionSleeps = 0;
  const host = await createBotHarnessHost({
    profileDir: profile,
    buildRegistry: () => createRegistry(),
    models: fauxModels.models,
    idleCloseMs: 40,
    idleCompaction: {
      batchSize: 5,
      minRestMs: 5,
      maxRestMs: 20,
      sleep: async () => {
        compactionSleeps += 1;
      },
    },
  });
  assert.ok(!isBotHarnessHostUnavailable(host));

  try {
    const first = await host.open("bot-compact");
    await first.conversation.configure({ model: FAUX_MODEL_REF }, ctx);
    await (await first.conversation.submit({ type: "input", content: "hi" }, ctx)).wait(ctx);

    // Wait for idle close + background compaction to finish.
    await waitFor(() => !host.isOpen("bot-compact"), { what: "idle close" });

    // Seed 12 superseded revisions on a retired document while closed, then reopen + let idle close compact them.
    const sessionPath = path.join(profile, "bots", "bot-compact", BOT_SESSION_FILE);
    const db = new DatabaseSync(sessionPath);
    const retiredDocId = 9001;
    db.prepare(
      `INSERT INTO documents (id, kind, family, key_value, scope_kind, owner_id, created_at, retired_at, record)
       VALUES (?, 'test.retired', 0, '', 'conversation', 1, 1, 50, ?)`,
    ).run(
      retiredDocId,
      JSON.stringify({
        id: retiredDocId,
        kind: "test.retired",
        scope: { kind: "conversation", conversationId: 1 },
        history: "latest",
        fork: "none",
        createdAt: 1,
        retiredAt: 50,
      }),
    );
    db.prepare(
      "INSERT INTO document_revisions (document_id, seq, kind, version, content) VALUES (?, ?, 'base', 1, '{}')",
    ).run(retiredDocId, 100);
    for (let i = 1; i <= 12; i += 1) {
      db.prepare(
        "INSERT INTO document_revisions (document_id, seq, kind, version, content) VALUES (?, ?, 'delta', 1, '[]')",
      ).run(retiredDocId, i);
    }
    db.close();

    const second = await host.open("bot-compact");
    await (await second.conversation.submit({ type: "input", content: "again" }, ctx)).wait(ctx);
    await waitFor(() => !host.isOpen("bot-compact"), { what: "second idle close" });
    await waitFor(
      () => {
        const check = new DatabaseSync(sessionPath, { readOnly: true });
        try {
          const cnt = (
            check
              .prepare(
                "SELECT COUNT(*) AS cnt FROM document_revisions WHERE document_id = ? AND seq < 100",
              )
              .get(retiredDocId) as { cnt: number }
          ).cnt;
          return cnt === 0;
        } finally {
          check.close();
        }
      },
      { what: "idle compaction to delete superseded revisions" },
    );
    assert.ok(
      compactionSleeps >= 2,
      "idle compaction ran throttled batches with adaptive rest pauses",
    );
  } finally {
    await host.shutdown();
  }
});
