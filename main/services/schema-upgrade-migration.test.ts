import assert from "node:assert/strict";
import { existsSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { DatabaseSync } from "node:sqlite";
import { after, test } from "node:test";
import { BACKGROUND_CONTEXT } from "@earendil-works/chord/context";
import { AssistantEntry, createRegistry, Harness } from "@earendil-works/pi-durable";
import { openNodeSqliteStorage } from "@earendil-works/pi-durable/storage/sqlite/node";
import { fauxAssistantMessage } from "@earendil-works/pi-ai/providers/faux";
import { DataStore, DataStoreCorruptWriteError, DataStoreUnsafeWriteError } from "./data-store.js";
import {
  SCHEDULE_TASKS_SCHEMA_VERSION,
  createScheduleTasksPersistenceAdapter,
  defaultScheduleTasksEnvelope,
  extractScheduleTasksVersion,
  extractScheduledChatIdsFromJson,
  isSafeScheduleTasksPayload,
  normalizeScheduleTasksEnvelope,
  type ScheduleTasksEnvelope,
} from "./schedule-store-envelope.js";
import {
  LATEST_SCHEDULE_RUNS_SCHEMA_VERSION,
  SCHEDULE_RUNS_MIGRATIONS,
  applyScheduleRunsMigrations,
  readSqliteUserVersion,
} from "./sqlite-migrations/schedule-runs/index.js";
import { convertSqliteToIncrementalAutoVacuum, reclaimSqlitePages } from "./sqlite-reclamation.js";
import { createFauxModels, FAUX_MODEL_REF } from "./bot-runtime/test-support/faux.js";
import { AIDEN_PI_CLIENT_IDENTITY } from "./pi-client-identity.js";

const roots: string[] = [];
function tempDir(prefix = "aiden-schema-upgrade-"): string {
  const dir = mkdtempSync(path.join(os.tmpdir(), prefix));
  roots.push(dir);
  return dir;
}

after(() => {
  for (const dir of roots) rmSync(dir, { recursive: true, force: true });
});

function createDesktopScheduleEnvelopeStore(root: string, maxBytes = 16 * 1024 * 1024) {
  return new DataStore<ScheduleTasksEnvelope>(
    "schedules.json",
    defaultScheduleTasksEnvelope(),
    () => root,
    {
      compact: true,
      fileMode: 0o600,
      maxBytes,
      preserveCorruptFile: true,
      normalize: normalizeScheduleTasksEnvelope,
      isSafe: isSafeScheduleTasksPayload,
      rejectCorruptWrite: true,
      rejectUnsafeWrite: true,
      lastGoodBackup: true,
      schemaVersion: SCHEDULE_TASKS_SCHEMA_VERSION,
      getSchemaVersion: extractScheduleTasksVersion,
    },
  );
}

test("desktop schedules.json transparently migrates legacy array to v1 envelope, restores .last-good, and isolates future v2 files", async () => {
  const root = tempDir();
  const primaryPath = path.join(root, "schedules.json");

  // 1. Seed legacy unversioned array.
  writeFileSync(primaryPath, JSON.stringify([{ id: "legacy-1", chatId: "chat-legacy" }]));
  const store = createDesktopScheduleEnvelopeStore(root);
  const adapter = createScheduleTasksPersistenceAdapter(store);
  const loaded = await adapter.load();
  assert.equal(loaded.length, 1);
  assert.equal((loaded[0] as { id: string }).id, "legacy-1");

  // Writing upgrades on-disk format to version 1 envelope and writes `.last-good`.
  await adapter.update((draft) => {
    draft.push({ id: "task-2", chatId: "chat-2" });
  });
  const onDisk = JSON.parse(readFileSync(primaryPath, "utf8")) as ScheduleTasksEnvelope;
  assert.equal(onDisk.version, 1);
  assert.equal(onDisk.tasks.length, 2);
  assert.equal(existsSync(`${primaryPath}.last-good`), true);

  // 2. Corrupt primary file -> restores from `.last-good` and parks corrupt copy aside.
  writeFileSync(primaryPath, "{corrupt json");
  const recoveredStore = createDesktopScheduleEnvelopeStore(root);
  const recovered = await recoveredStore.load();
  assert.equal(recovered.version, 1);
  assert.equal(recovered.tasks.length, 2);
  assert.equal(await recoveredStore.loadedFromCorruptFile(), false);
  assert.ok(
    readdirSync(root).some((name) => name.startsWith("schedules.json.invalid-")),
    "damaged file should be parked aside before recovery",
  );

  // 3. Corrupt primary file with NO `.last-good` -> fails closed on write.
  const noBackupRoot = tempDir();
  writeFileSync(path.join(noBackupRoot, "schedules.json"), "{truncated");
  const failClosedStore = createDesktopScheduleEnvelopeStore(noBackupRoot);
  await failClosedStore.load();
  assert.equal(await failClosedStore.loadedFromCorruptFile(), true);
  await assert.rejects(
    () => failClosedStore.save({ version: 1, tasks: [] }),
    DataStoreCorruptWriteError,
  );

  // 4. Future schema version (v2) on disk -> isolates writes to `.v1` without modifying primary v2 file.
  const futureRoot = tempDir();
  const futurePrimary = path.join(futureRoot, "schedules.json");
  const futurePayload = JSON.stringify({ version: 2, tasks: [{ id: "future-v2" }] });
  writeFileSync(futurePrimary, futurePayload);
  const v1Store = createDesktopScheduleEnvelopeStore(futureRoot);
  await v1Store.load();
  assert.equal(await v1Store.isFallbackIsolated(), true);
  await v1Store.save({ version: 1, tasks: [{ id: "isolated-v1" }] });
  assert.equal(
    readFileSync(futurePrimary, "utf8"),
    futurePayload,
    "newer v2 primary file must remain completely untouched",
  );
  const isolatedOnDisk = JSON.parse(
    readFileSync(`${futurePrimary}.v1`, "utf8"),
  ) as ScheduleTasksEnvelope;
  assert.equal(isolatedOnDisk.version, 1);
  assert.deepEqual(isolatedOnDisk.tasks, [{ id: "isolated-v1" }]);

  // 5. Enforce maxBytes ceiling.
  const cappedStore = createDesktopScheduleEnvelopeStore(tempDir(), 64);
  await assert.rejects(
    () => cappedStore.save({ version: 1, tasks: [{ id: "big", payload: "x".repeat(200) }] }),
    DataStoreUnsafeWriteError,
  );
});

test("extractScheduledChatIdsFromJson supports both legacy arrays and version 1 envelopes and fails closed on invalid shapes", () => {
  assert.deepEqual(
    extractScheduledChatIdsFromJson([{ chatId: "c1" }, { id: "no-chat" }], "tasks"),
    ["c1"],
  );
  assert.deepEqual(
    extractScheduledChatIdsFromJson({ version: 1, tasks: [{ chatId: "c2" }] }, "tasks"),
    ["c2"],
  );
  assert.throws(
    () => extractScheduledChatIdsFromJson({ version: 2, tasks: [{ chatId: "c3" }] }, "tasks"),
    /could not be read safely/u,
  );
  assert.throws(
    () => extractScheduledChatIdsFromJson({ invalid: true }, "tasks"),
    /could not be read safely/u,
  );
});

test("schedule-runs SQLite schema upgrades cleanly from every shipped migration version to latest", () => {
  for (const shipped of SCHEDULE_RUNS_MIGRATIONS) {
    const dir = tempDir(`aiden-mig-v${shipped.version}-`);
    const dbPath = path.join(dir, "schedule-runs-v1.sqlite");
    const db = new DatabaseSync(dbPath);
    try {
      // Apply up to the shipped version.
      const applied = applyScheduleRunsMigrations(db, shipped.version);
      assert.equal(applied, shipped.version);
      assert.equal(readSqliteUserVersion(db), shipped.version);

      // Seed representative data at the shipped schema version.
      db.prepare(
        `INSERT INTO schedule_runs
          (task_id, run_id, started_at, finished_at, result, chat_id, payload_bytes, payload)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)`,
      ).run(
        "task-upgrade",
        `run-v${shipped.version}`,
        1_000,
        1_100,
        "success",
        "chat-upgrade",
        24,
        JSON.stringify({ id: `run-v${shipped.version}` }),
      );

      // Upgrade to latest schema version.
      applyScheduleRunsMigrations(db, LATEST_SCHEDULE_RUNS_SCHEMA_VERSION);
      assert.equal(readSqliteUserVersion(db), LATEST_SCHEDULE_RUNS_SCHEMA_VERSION);

      const row = db
        .prepare("SELECT task_id, run_id, chat_id FROM schedule_runs WHERE run_id = ?")
        .get(`run-v${shipped.version}`) as
        | { task_id: string; run_id: string; chat_id: string }
        | undefined;
      assert.deepEqual(row && { ...row }, {
        task_id: "task-upgrade",
        run_id: `run-v${shipped.version}`,
        chat_id: "chat-upgrade",
      });
    } finally {
      db.close();
    }
  }
});

test("convertSqliteToIncrementalAutoVacuum safely converts legacy session.sqlite without auto_vacuum=INCREMENTAL", async () => {
  const dir = tempDir("aiden-legacy-session-");
  const sessionPath = path.join(dir, "session.sqlite");

  // Create a legacy session.sqlite WITHOUT auto_vacuum=INCREMENTAL (default auto_vacuum=0).
  const storage = await openNodeSqliteStorage(sessionPath);
  const faux = createFauxModels([fauxAssistantMessage("legacy reply")]);
  const harness = await Harness.open(
    storage,
    {
      models: faux.models,
      identity: AIDEN_PI_CLIENT_IDENTITY,
      registry: createRegistry(),
    },
    BACKGROUND_CONTEXT,
  );
  const conv = await harness.root(BACKGROUND_CONTEXT);
  await conv.configure({ model: FAUX_MODEL_REF }, BACKGROUND_CONTEXT);
  await (
    await conv.submit({ type: "input", content: "hello legacy" }, BACKGROUND_CONTEXT)
  ).wait(BACKGROUND_CONTEXT);
  await harness.close(BACKGROUND_CONTEXT);

  const before = new DatabaseSync(sessionPath);
  const beforeMode = Number(
    (before.prepare("PRAGMA auto_vacuum").get() as { auto_vacuum: number }).auto_vacuum,
  );
  before.close();
  assert.equal(beforeMode, 0, "legacy session.sqlite starts without incremental auto_vacuum");

  // Safe offline conversion.
  const conversion = await convertSqliteToIncrementalAutoVacuum(sessionPath);
  assert.deepEqual(conversion, { converted: true, reason: "converted" });

  // Second call is a no-op.
  const second = await convertSqliteToIncrementalAutoVacuum(sessionPath);
  assert.deepEqual(second, { converted: false, reason: "already_incremental" });

  const afterDb = new DatabaseSync(sessionPath);
  assert.equal(
    Number((afterDb.prepare("PRAGMA auto_vacuum").get() as { auto_vacuum: number }).auto_vacuum),
    2,
  );
  reclaimSqlitePages(afterDb);
  afterDb.close();

  // Reopen with Pi Durable and verify conversation history is 100% intact.
  const reopenedStorage = await openNodeSqliteStorage(sessionPath);
  const reopenedHarness = await Harness.open(
    reopenedStorage,
    {
      models: createFauxModels().models,
      identity: AIDEN_PI_CLIENT_IDENTITY,
      registry: createRegistry(),
    },
    BACKGROUND_CONTEXT,
  );
  try {
    const rootConv = await reopenedHarness.root(BACKGROUND_CONTEXT);
    const view = await rootConv.context(BACKGROUND_CONTEXT);
    const answers = view.entries.filter((entry) => entry.kind === AssistantEntry.kind);
    assert.equal(answers.length, 1);
  } finally {
    await reopenedHarness.close(BACKGROUND_CONTEXT);
  }
});
