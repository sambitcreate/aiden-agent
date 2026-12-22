import assert from "node:assert/strict";
import { mkdtempSync, rmSync, writeFileSync, readdirSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { DatabaseSync } from "node:sqlite";
import { after, test } from "node:test";
import {
  SCHEDULE_RUNS_DB_FILE,
  SqliteScheduleRunLedger,
  readScheduledRunChatIdsFromSqlite,
} from "./schedule-run-ledger.js";
import {
  applyScheduleRunsMigrations,
  readSqliteUserVersion,
} from "./sqlite-migrations/schedule-runs/index.js";
import { createScheduleStore, normalizeStoredRun } from "./schedule-store-core.js";
import { MemoryPersistence } from "./task-persistence-test-support.js";
import type { ScheduledRun } from "./types.js";

const roots: string[] = [];
function tempDir(prefix = "aiden-run-ledger-"): string {
  const dir = mkdtempSync(path.join(os.tmpdir(), prefix));
  roots.push(dir);
  return dir;
}

after(() => {
  for (const dir of roots) rmSync(dir, { recursive: true, force: true });
});

function makeRun(
  taskId: string,
  id: string,
  startedAt: number,
  overrides: Partial<ScheduledRun> = {},
): ScheduledRun {
  return {
    id,
    taskId,
    startedAt,
    finishedAt: startedAt + 100,
    result: "success",
    output: `output-${id}`,
    ...overrides,
  };
}

test("SqliteScheduleRunLedger records single rows per run without rewriting other tasks", async () => {
  const dir = tempDir();
  const ledger = new SqliteScheduleRunLedger({
    root: () => dir,
    normalizeRun: normalizeStoredRun,
    runsPerTask: 5,
  });
  try {
    await ledger.recordRun(makeRun("task-a", "run-a1", 1_000, { chatId: "chat-a" }), new Set());
    await ledger.recordRun(makeRun("task-a", "run-a2", 2_000, { chatId: "chat-a" }), new Set());

    // Capture exact rowid of task-a rows before recording runs for task-b.
    const inspectDb = new DatabaseSync(path.join(dir, SCHEDULE_RUNS_DB_FILE), { readOnly: true });
    const beforeRows = inspectDb
      .prepare(
        "SELECT rowid, run_id, payload FROM schedule_runs WHERE task_id = 'task-a' ORDER BY run_id",
      )
      .all();
    inspectDb.close();

    await ledger.recordRun(makeRun("task-b", "run-b1", 3_000, { chatId: "chat-b" }), new Set());
    await ledger.recordRun(makeRun("task-b", "run-b2", 4_000, { chatId: "chat-b" }), new Set());

    const inspectAfter = new DatabaseSync(path.join(dir, SCHEDULE_RUNS_DB_FILE), {
      readOnly: true,
    });
    const afterRows = inspectAfter
      .prepare(
        "SELECT rowid, run_id, payload FROM schedule_runs WHERE task_id = 'task-a' ORDER BY run_id",
      )
      .all();
    inspectAfter.close();

    assert.deepEqual(
      afterRows,
      beforeRows,
      "task-a rows must never be rewritten when recording task-b",
    );
    assert.deepEqual(
      (await ledger.listRuns("task-a", 10)).map((r) => r.id),
      ["run-a2", "run-a1"],
    );
    assert.deepEqual(
      (await ledger.listRuns("task-b", 10)).map((r) => r.id),
      ["run-b2", "run-b1"],
    );
    assert.deepEqual(readScheduledRunChatIdsFromSqlite(dir).sort(), ["chat-a", "chat-b"]);
  } finally {
    ledger.close();
  }
});

test("SqliteScheduleRunLedger enforces per-task retention while preserving unsettled pendingIds", async () => {
  const dir = tempDir();
  const ledger = new SqliteScheduleRunLedger({
    root: () => dir,
    normalizeRun: normalizeStoredRun,
    runsPerTask: 3,
  });
  try {
    const pending = new Set(["run-1"]);
    for (let i = 1; i <= 6; i += 1) {
      await ledger.recordRun(makeRun("task-1", `run-${i}`, i * 1_000), pending);
    }
    const db = new DatabaseSync(path.join(dir, SCHEDULE_RUNS_DB_FILE), { readOnly: true });
    const storedIds = (
      db
        .prepare(
          "SELECT run_id FROM schedule_runs WHERE task_id = 'task-1' ORDER BY started_at DESC",
        )
        .all() as Array<{ run_id: string }>
    ).map((r) => r.run_id);
    db.close();

    // Newest 3 (run-6, run-5, run-4) PLUS unsettled pending run-1 are retained; run-2 and run-3 pruned.
    assert.deepEqual(storedIds, ["run-6", "run-5", "run-4", "run-1"]);
  } finally {
    ledger.close();
  }
});

test("SqliteScheduleRunLedger enforces global row and byte caps while never evicting unsettled pending fires", async () => {
  const dir = tempDir();
  const ledger = new SqliteScheduleRunLedger({
    root: () => dir,
    normalizeRun: normalizeStoredRun,
    runsPerTask: 10,
    maxRows: 3,
    maxBytes: 1_200,
  });
  try {
    const protectedAcrossTasks = new Set(["pending-a"]);
    await ledger.recordRun(
      makeRun("task-a", "pending-a", 1_000, { output: "a".repeat(200) }),
      new Set(["pending-a"]),
      protectedAcrossTasks,
    );
    await ledger.recordRun(
      makeRun("task-a", "settled-a", 2_000, { output: "b".repeat(200) }),
      new Set(),
      protectedAcrossTasks,
    );
    await ledger.recordRun(
      makeRun("task-b", "settled-b1", 3_000, { output: "c".repeat(200) }),
      new Set(),
      protectedAcrossTasks,
    );
    await ledger.recordRun(
      makeRun("task-b", "settled-b2", 4_000, { output: "d".repeat(200) }),
      new Set(),
      protectedAcrossTasks,
    );

    const db = new DatabaseSync(path.join(dir, SCHEDULE_RUNS_DB_FILE), { readOnly: true });
    const remaining = (
      db.prepare("SELECT run_id FROM schedule_runs ORDER BY started_at ASC").all() as Array<{
        run_id: string;
      }>
    ).map((r) => r.run_id);
    db.close();

    assert.ok(remaining.includes("pending-a"), "unsettled pending fire must never be evicted");
    assert.ok(!remaining.includes("settled-a"), "oldest settled run must be evicted first");
    assert.ok(remaining.length <= 3, "global row cap must be enforced");
  } finally {
    ledger.close();
  }
});

test("SqliteScheduleRunLedger fails closed on unsupported future schema version", async () => {
  const dir = tempDir();
  const dbPath = path.join(dir, SCHEDULE_RUNS_DB_FILE);
  const future = new DatabaseSync(dbPath);
  future.exec("PRAGMA user_version = 99;");
  future.close();

  const ledger = new SqliteScheduleRunLedger({
    root: () => dir,
    normalizeRun: normalizeStoredRun,
  });
  await assert.rejects(
    () => ledger.listRuns("task-1", 10),
    /Unsupported schedule-runs schema version 99/u,
  );
});

test("createScheduleStore works end-to-end with SqliteScheduleRunLedger and removes runs on task delete", async () => {
  const dir = tempDir();
  const ledger = new SqliteScheduleRunLedger({
    root: () => dir,
    normalizeRun: normalizeStoredRun,
  });
  try {
    const store = createScheduleStore(
      new MemoryPersistence<unknown[]>([]),
      ledger,
      () => 1_800_000_000_000,
    );
    const task = await store.save({
      name: "Daily report",
      mode: "llm",
      cron: "0 9 * * *",
      timezone: "UTC",
      prompt: "Summarize metrics",
    });
    const recorded = await store.recordRun({
      taskId: task.id,
      startedAt: 1_800_000_000_100,
      finishedAt: 1_800_000_000_500,
      result: "success",
      output: "All good",
      chatId: "chat-42",
    });
    const runs = await store.runs(task.id);
    assert.equal(runs.length, 1);
    assert.equal(runs[0]?.id, recorded.id);
    assert.equal(runs[0]?.chatId, "chat-42");

    await store.remove(task.id);
    assert.deepEqual(await store.runs(task.id), []);
  } finally {
    ledger.close();
  }
});

test("SqliteScheduleRunLedger migrates legacy schedule-runs.json once and preserves it aside", async () => {
  const dir = tempDir();
  const legacyPath = path.join(dir, "schedule-runs.json");
  writeFileSync(
    legacyPath,
    JSON.stringify([
      makeRun("task-legacy", "run-old-1", 10_000, { chatId: "chat-legacy-1" }),
      makeRun("task-legacy", "run-old-2", 20_000, { chatId: "chat-legacy-2" }),
    ]),
  );

  const ledger = new SqliteScheduleRunLedger({
    root: () => dir,
    normalizeRun: normalizeStoredRun,
    now: () => 1_700_000_000_000,
  });
  try {
    const migrated = await ledger.listRuns("task-legacy", 10);
    assert.deepEqual(
      migrated.map((r) => r.id),
      ["run-old-2", "run-old-1"],
    );
    const entries = readdirSync(dir);
    assert.ok(!entries.includes("schedule-runs.json"), "legacy file should be moved aside");
    assert.ok(
      entries.some((name) => name.startsWith("schedule-runs.json.migrated-v1-")),
      "legacy file should be preserved aside with migrated suffix",
    );
  } finally {
    ledger.close();
  }
});

test("SqliteScheduleRunLedger quarantines corrupt SQLite DB and recreates a clean ledger", async () => {
  const dir = tempDir("aiden-run-ledger-corrupt-");
  const dbPath = path.join(dir, SCHEDULE_RUNS_DB_FILE);
  writeFileSync(dbPath, "not a sqlite database at all");

  const warnings: string[] = [];
  const ledger = new SqliteScheduleRunLedger({
    root: () => dir,
    normalizeRun: normalizeStoredRun,
    now: () => 1_750_000_000_000,
    onWarning: (message) => warnings.push(message),
  });
  try {
    assert.deepEqual(await ledger.listRuns("task-1", 10), []);
    await ledger.recordRun(makeRun("task-1", "run-recovered", 10_000), new Set());
    assert.deepEqual(
      (await ledger.listRuns("task-1", 10)).map((r) => r.id),
      ["run-recovered"],
    );
    assert.equal(warnings.length, 1);
    assert.ok(
      readdirSync(dir).some((name) => name.startsWith(`${SCHEDULE_RUNS_DB_FILE}.corrupt-`)),
      "corrupt SQLite DB should be quarantined aside",
    );
  } finally {
    ledger.close();
  }
});

test("SqliteScheduleRunLedger quarantines unparseable legacy schedule-runs.json instead of wedging open", async () => {
  const dir = tempDir("aiden-run-ledger-bad-legacy-");
  writeFileSync(path.join(dir, "schedule-runs.json"), "{corrupt legacy json");

  const warnings: string[] = [];
  const ledger = new SqliteScheduleRunLedger({
    root: () => dir,
    normalizeRun: normalizeStoredRun,
    now: () => 1_760_000_000_000,
    onWarning: (message) => warnings.push(message),
  });
  try {
    assert.deepEqual(await ledger.listRuns("task-1", 10), []);
    await ledger.recordRun(makeRun("task-1", "run-after-bad-legacy", 20_000), new Set());
    assert.deepEqual(
      (await ledger.listRuns("task-1", 10)).map((r) => r.id),
      ["run-after-bad-legacy"],
    );
    assert.equal(warnings.length, 1);
    const entries = readdirSync(dir);
    assert.ok(!entries.includes("schedule-runs.json"));
    assert.ok(
      entries.some((name) => name.startsWith("schedule-runs.json.corrupt-")),
      "corrupt legacy file should be quarantined aside",
    );
  } finally {
    ledger.close();
  }
});

test("scheduleStore.remove tolerates ledger failure, sweeps orphans on recovery, and readScheduledRunChatIdsFromSqlite filters by active tasks", async () => {
  const dir = tempDir("aiden-run-ledger-orphans-");
  const ledger = new SqliteScheduleRunLedger({
    root: () => dir,
    normalizeRun: normalizeStoredRun,
  });
  let failRemove = false;
  const ledgerErrors: string[] = [];
  const wrappedLedger = {
    recordRun: ledger.recordRun.bind(ledger),
    listRuns: ledger.listRuns.bind(ledger),
    getRun: ledger.getRun.bind(ledger),
    pruneOrphanRuns: ledger.pruneOrphanRuns.bind(ledger),
    removeRuns: async (taskId: string) => {
      if (failRemove) throw new Error("Simulated ledger unavailability");
      return ledger.removeRuns(taskId);
    },
  };
  try {
    const store = createScheduleStore(
      new MemoryPersistence<unknown[]>([]),
      wrappedLedger,
      () => 1_800_000_000_000,
      undefined,
      (message) => ledgerErrors.push(message),
    );
    const t1 = await store.save({
      name: "Keep me",
      mode: "llm",
      cron: "0 9 * * *",
      timezone: "UTC",
      prompt: "Keep",
    });
    const t2 = await store.save({
      name: "Delete me",
      mode: "llm",
      cron: "0 10 * * *",
      timezone: "UTC",
      prompt: "Delete",
    });
    await store.recordRun({
      taskId: t1.id,
      startedAt: 1_000,
      finishedAt: 1_100,
      result: "success",
      output: "ok1",
      chatId: "chat-live",
    });
    await store.recordRun({
      taskId: t2.id,
      startedAt: 2_000,
      finishedAt: 2_100,
      result: "success",
      output: "ok2",
      chatId: "chat-orphan",
    });

    // Simulate ledger failure during remove(): task must still be removed cleanly.
    failRemove = true;
    await store.remove(t2.id);
    assert.equal(await store.get(t2.id), undefined);
    assert.equal(ledgerErrors.length, 1);

    // Even before orphan sweep runs, filtering by active task IDs excludes deleted task's chat_id.
    assert.deepEqual(readScheduledRunChatIdsFromSqlite(dir, new Set([t1.id])), ["chat-live"]);

    // Once ledger recovers, next recordRun drains pending orphan deletes automatically.
    failRemove = false;
    await store.recordRun({
      taskId: t1.id,
      startedAt: 3_000,
      finishedAt: 3_100,
      result: "success",
      output: "ok3",
      chatId: "chat-live",
    });
    assert.deepEqual(await ledger.listRuns(t2.id, 10), []);

    // Explicit pruneOrphanRuns removes any pre-existing orphan task rows.
    await ledger.recordRun(
      makeRun("ghost-task", "ghost-run", 4_000, { chatId: "chat-ghost" }),
      new Set(),
    );
    assert.equal(await store.pruneOrphanRuns(), 1);
    assert.deepEqual(await ledger.listRuns("ghost-task", 10), []);
  } finally {
    ledger.close();
  }
});

test("opening a v1 schedule-runs DB applies 0002_finished_at_index atomically and uses index range search without temp sort", async () => {
  const dir = tempDir("aiden-run-ledger-v1-upgrade-");
  const dbPath = path.join(dir, SCHEDULE_RUNS_DB_FILE);

  // Create a v1 database using only migration 0001_initial.
  const v1Db = new DatabaseSync(dbPath);
  assert.equal(applyScheduleRunsMigrations(v1Db, 1), 1);
  assert.equal(readSqliteUserVersion(v1Db), 1);
  const seeded = makeRun("task-v1", "run-v1", 1_000, { finishedAt: 1_500 });
  const seededPayload = JSON.stringify(seeded);
  v1Db
    .prepare(
      `INSERT INTO schedule_runs
        (task_id, run_id, started_at, finished_at, result, chat_id, payload_bytes, payload)
       VALUES (?, ?, ?, ?, ?, ?, ?, ?)`,
    )
    .run(
      seeded.taskId,
      seeded.id,
      seeded.startedAt,
      seeded.finishedAt,
      seeded.result,
      null,
      Buffer.byteLength(seededPayload, "utf8"),
      seededPayload,
    );
  v1Db.close();

  const ledger = new SqliteScheduleRunLedger({
    root: () => dir,
    normalizeRun: normalizeStoredRun,
  });
  try {
    const runs = await ledger.listRunsFinishedSince({ since: 1_500, limit: 10 });
    assert.deepEqual(
      runs.map((r) => r.id),
      ["run-v1"],
    );

    const inspectDb = new DatabaseSync(dbPath, { readOnly: true });
    try {
      assert.equal(readSqliteUserVersion(inspectDb), 2);
      const initialPlan = inspectDb
        .prepare(
          `EXPLAIN QUERY PLAN
           SELECT task_id, run_id, finished_at, result, payload
           FROM schedule_runs
           WHERE finished_at >= ? AND result NOT IN (?, ?)
           ORDER BY finished_at ASC, result ASC, task_id ASC, run_id ASC
           LIMIT ?`,
        )
        .all(1_500, "silent", "skipped", 100) as Array<{ detail: string }>;
      const initialDetails = initialPlan.map((row) => row.detail).join("\n");
      assert.match(
        initialDetails,
        /SEARCH schedule_runs USING INDEX idx_schedule_runs_finished_result/u,
      );
      assert.doesNotMatch(initialDetails, /TEMP B-TREE/u);
      assert.doesNotMatch(initialDetails, /SCAN schedule_runs\b/u);

      const keysetPlan = inspectDb
        .prepare(
          `EXPLAIN QUERY PLAN
           SELECT task_id, run_id, finished_at, result, payload
           FROM schedule_runs
           WHERE (finished_at, result, task_id, run_id) > (?, ?, ?, ?)
             AND result NOT IN (?, ?)
           ORDER BY finished_at ASC, result ASC, task_id ASC, run_id ASC
           LIMIT ?`,
        )
        .all(1_500, "success", "task-v1", "run-v1", "silent", "skipped", 100) as Array<{
        detail: string;
      }>;
      const keysetDetails = keysetPlan.map((row) => row.detail).join("\n");
      assert.match(
        keysetDetails,
        /SEARCH schedule_runs USING INDEX idx_schedule_runs_finished_result/u,
      );
      assert.doesNotMatch(keysetDetails, /TEMP B-TREE/u);
      assert.doesNotMatch(keysetDetails, /SCAN schedule_runs\b/u);
    } finally {
      inspectDb.close();
    }
  } finally {
    ledger.close();
  }
});

test("SqliteScheduleRunLedger.listRunsFinishedSince handles inclusive since, excludeResults, taskIds without parsing excluded rows, corrupt rows, and keyset continuation", async () => {
  const dir = tempDir("aiden-run-ledger-since-");
  let normalizedTaskIds: string[] = [];
  const ledger = new SqliteScheduleRunLedger({
    root: () => dir,
    normalizeRun: (value) => {
      if (
        value &&
        typeof value === "object" &&
        typeof (value as { taskId?: unknown }).taskId === "string"
      ) {
        normalizedTaskIds.push((value as { taskId: string }).taskId);
      }
      return normalizeStoredRun(value);
    },
    runsPerTask: 200,
    maxRows: 5_000,
  });
  try {
    // Seed 5 excluded-task rows (e.g. bot/trigger/deleted) and 2 corrupt rows BEFORE eligible runs,
    // plus silent/skipped runs and sibling runs sharing the exact same finished_at timestamp.
    for (let i = 0; i < 5; i += 1) {
      await ledger.recordRun(
        makeRun("task-excluded", `ex-${i}`, 1_000 + i, { finishedAt: 2_000 }),
        new Set(),
      );
    }
    await ledger.recordRun(makeRun("task-a", "run-before", 900, { finishedAt: 1_999 }), new Set());
    await ledger.recordRun(
      makeRun("task-a", "run-silent", 1_000, { finishedAt: 2_000, result: "silent" }),
      new Set(),
    );
    await ledger.recordRun(
      makeRun("task-a", "run-skipped", 1_000, { finishedAt: 2_000, result: "skipped" }),
      new Set(),
    );
    await ledger.recordRun(
      makeRun("task-a", "run-boundary-1", 1_000, { finishedAt: 2_000, result: "success" }),
      new Set(),
    );
    await ledger.recordRun(
      makeRun("task-b", "run-boundary-2", 1_000, {
        finishedAt: 2_000,
        result: "error",
        error: "boom",
      }),
      new Set(),
    );
    await ledger.recordRun(
      makeRun("task-a", "run-after-1", 2_000, { finishedAt: 2_500, result: "success" }),
      new Set(),
    );
    await ledger.recordRun(
      makeRun("task-b", "run-after-2", 2_100, {
        finishedAt: 2_600,
        result: "blocked",
        error: "denied",
      }),
      new Set(),
    );

    // Inject corrupt payloads directly into SQLite (invalid JSON and invalid shape) at finished_at = 2_000.
    const db = new DatabaseSync(path.join(dir, SCHEDULE_RUNS_DB_FILE));
    try {
      const insertCorrupt = db.prepare(
        `INSERT INTO schedule_runs
          (task_id, run_id, started_at, finished_at, result, chat_id, payload_bytes, payload)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)`,
      );
      insertCorrupt.run("task-a", "corrupt-json", 1_000, 2_000, "success", null, 5, "{bad}");
      insertCorrupt.run(
        "task-a",
        "corrupt-shape",
        1_000,
        2_000,
        "success",
        null,
        2,
        JSON.stringify({ invalid: true }),
      );
    } finally {
      db.close();
    }

    normalizedTaskIds = [];
    // Limit = 3 forces keyset continuation across the 5 excluded-task rows + 2 corrupt rows!
    const page = await ledger.listRunsFinishedSince({
      since: 2_000,
      excludeResults: ["silent", "skipped"],
      taskIds: new Set(["task-a", "task-b"]),
      limit: 3,
    });
    assert.deepEqual(
      page.map((r) => r.id),
      ["run-boundary-2", "run-boundary-1", "run-after-1"],
    );
    assert.ok(
      !normalizedTaskIds.includes("task-excluded"),
      "excluded task rows must never be JSON-parsed or normalized",
    );

    // Limit = 10 returns all 4 valid eligible runs in ascending finished_at order.
    const all = await ledger.listRunsFinishedSince({
      since: 2_000,
      excludeResults: ["silent", "skipped"],
      taskIds: new Set(["task-a", "task-b"]),
      limit: 10,
    });
    assert.deepEqual(
      all.map((r) => r.id),
      ["run-boundary-2", "run-boundary-1", "run-after-1", "run-after-2"],
    );

    // Empty taskIds or non-positive limit short-circuits without returning runs.
    assert.deepEqual(
      await ledger.listRunsFinishedSince({ since: 2_000, taskIds: new Set(), limit: 10 }),
      [],
    );
    assert.deepEqual(await ledger.listRunsFinishedSince({ since: 2_000, limit: 0 }), []);
  } finally {
    ledger.close();
  }
});

test("createScheduleStore.runsFinishedSince falls back cleanly on legacy JSON persistence", async () => {
  const store = createScheduleStore(
    new MemoryPersistence<unknown[]>([]),
    new MemoryPersistence<unknown[]>([]),
    () => 1_800_000_000_000,
  );
  const taskA = await store.save({
    name: "Legacy A",
    mode: "llm",
    cron: "0 9 * * *",
    timezone: "UTC",
    prompt: "Check",
  });
  const taskB = await store.save({
    name: "Legacy B",
    mode: "llm",
    cron: "0 10 * * *",
    timezone: "UTC",
    prompt: "Check",
  });
  await store.recordRun({
    id: "r1",
    taskId: taskA.id,
    startedAt: 100,
    finishedAt: 200,
    result: "success",
    output: "ok-1",
  });
  await store.recordRun({
    id: "r2",
    taskId: taskB.id,
    startedAt: 150,
    finishedAt: 250,
    result: "silent",
    output: "",
  });
  await store.recordRun({
    id: "r3",
    taskId: taskB.id,
    startedAt: 200,
    finishedAt: 300,
    result: "error",
    output: "",
    error: "fail",
  });

  const runs = await store.runsFinishedSince({
    since: 200,
    excludeResults: ["silent"],
    taskIds: new Set([taskA.id, taskB.id]),
    limit: 10,
  });
  assert.deepEqual(
    runs.map((r) => r.id),
    ["r1", "r3"],
  );
});
