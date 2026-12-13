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
