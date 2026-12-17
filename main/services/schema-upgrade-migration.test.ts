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

function createDesktopScheduleEnvelopeStore(
  root: string,
  maxBytes = 16 * 1024 * 1024,
  onFallbackIsolated?: (info: {
    primaryPath: string;
    isolatedPath: string;
    detectedVersion: number;
    supportedVersion: number;
  }) => void,
) {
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
      ...(onFallbackIsolated ? { onFallbackIsolated } : {}),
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

  // 4. Future schema version (v2) on disk -> isolates writes to `.v1` without modifying primary v2 file
  //    and invokes the `onFallbackIsolated` diagnostic hook.
  const futureRoot = tempDir();
  const futurePrimary = path.join(futureRoot, "schedules.json");
  const futurePayload = JSON.stringify({ version: 2, tasks: [{ id: "future-v2" }] });
  writeFileSync(futurePrimary, futurePayload);
  const isolatedEvents: Array<{
    primaryPath: string;
    isolatedPath: string;
    detectedVersion: number;
    supportedVersion: number;
  }> = [];
  const v1Store = createDesktopScheduleEnvelopeStore(futureRoot, 16 * 1024 * 1024, (info) =>
    isolatedEvents.push(info),
  );
  await v1Store.load();
  assert.equal(await v1Store.isFallbackIsolated(), true);
  assert.deepEqual(isolatedEvents, [
    {
      primaryPath: futurePrimary,
      isolatedPath: `${futurePrimary}.v1`,
      detectedVersion: 2,
      supportedVersion: 1,
    },
  ]);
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

  // 5. Oversized primary file (EFBIG) must NOT roll back to `.last-good` or park primary as `.invalid-*`.
  const oversizedRoot = tempDir("aiden-efbig-");
  const oversizedPrimary = path.join(oversizedRoot, "schedules.json");
  const validBackup = JSON.stringify({ version: 1, tasks: [{ id: "stale-backup" }] });
  const oversizedValid = JSON.stringify({
    version: 1,
    tasks: [{ id: "huge", data: "x".repeat(400) }],
  });
  writeFileSync(`${oversizedPrimary}.last-good`, validBackup);
  writeFileSync(oversizedPrimary, oversizedValid);
  const efbigStore = createDesktopScheduleEnvelopeStore(oversizedRoot, 128);
  const efbigLoaded = await efbigStore.load();
  assert.deepEqual(efbigLoaded.tasks, [], "EFBIG must not silently roll back to stale .last-good");
  assert.equal(await efbigStore.loadedFromCorruptFile(), true);
  assert.equal(
    readdirSync(oversizedRoot).some((name) => name.startsWith("schedules.json.invalid-")),
    false,
    "EFBIG must not quarantine oversized primary file as .invalid-*",
  );
  assert.equal(readFileSync(oversizedPrimary, "utf8"), oversizedValid);
  await assert.rejects(
    () => efbigStore.save({ version: 1, tasks: [] }),
    DataStoreCorruptWriteError,
  );

  // 6. Enforce maxBytes ceiling on write.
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
  assert.equal(conversion.converted, true);
  assert.equal(conversion.reason, "converted");

  // Second call is a no-op.
  const second = await convertSqliteToIncrementalAutoVacuum(sessionPath);
  assert.deepEqual(second, { converted: false, reason: "already_incremental" });

  const afterDb = new DatabaseSync(sessionPath);
  assert.equal(
    Number((afterDb.prepare("PRAGMA auto_vacuum").get() as { auto_vacuum: number }).auto_vacuum),
    2,
  );
  const reclaimRes = reclaimSqlitePages(afterDb);
  assert.equal(reclaimRes.autoVacuumMode, 2);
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

test("convertSqliteToIncrementalAutoVacuum refuses safely when WAL checkpoint is busy and preserves WAL commits", async () => {
  const dir = tempDir("aiden-busy-wal-");
  const dbPath = path.join(dir, "legacy.sqlite");

  const writer = new DatabaseSync(dbPath);
  writer.exec("PRAGMA journal_mode=WAL;");
  writer.exec("CREATE TABLE items (id INTEGER PRIMARY KEY, body TEXT);");
  writer.exec("INSERT INTO items VALUES (1, 'initial');");

  // Open a second connection holding an active read transaction so wal_checkpoint(TRUNCATE) is busy.
  const reader = new DatabaseSync(dbPath);
  reader.exec("BEGIN TRANSACTION;");
  reader.prepare("SELECT * FROM items").all();

  // Commit a new row into WAL while the reader holds the snapshot.
  writer.exec("INSERT INTO items VALUES (2, 'wal-only-commit');");

  try {
    const result = await convertSqliteToIncrementalAutoVacuum(dbPath);
    assert.deepEqual(result, { converted: false, reason: "busy" });
  } finally {
    reader.exec("COMMIT;");
    reader.close();
    writer.close();
  }

  // Verify the WAL commit was never lost and auto_vacuum was not corrupted.
  const verify = new DatabaseSync(dbPath, { readOnly: true });
  try {
    const rows = verify.prepare("SELECT id, body FROM items ORDER BY id").all() as Array<{
      id: number;
      body: string;
    }>;
    assert.deepEqual(
      rows.map((r) => ({ id: r.id, body: r.body })),
      [
        { id: 1, body: "initial" },
        { id: 2, body: "wal-only-commit" },
      ],
    );
  } finally {
    verify.close();
  }
});

test("reclaimSqlitePages accurately reports reclaimed pages and bytes only when incremental_vacuum frees pages", () => {
  const dir = tempDir("aiden-reclaim-measure-");
  const legacyPath = path.join(dir, "mode0.sqlite");
  const legacy = new DatabaseSync(legacyPath);
  try {
    legacy.exec("CREATE TABLE blob (id INTEGER PRIMARY KEY, data TEXT);");
    for (let i = 0; i < 40; i += 1) {
      legacy.prepare("INSERT INTO blob VALUES (?, ?)").run(i, "a".repeat(2048));
    }
    legacy.exec("DELETE FROM blob;");
    const res = reclaimSqlitePages(legacy);
    assert.equal(res.autoVacuumMode, 0);
    assert.equal(res.reclaimed, false);
    assert.equal(res.reclaimedPages, 0);
    assert.equal(res.reclaimedBytes, 0);
  } finally {
    legacy.close();
  }

  const incPath = path.join(dir, "mode2.sqlite");
  const inc = new DatabaseSync(incPath);
  try {
    inc.exec("PRAGMA auto_vacuum=INCREMENTAL;");
    inc.exec("CREATE TABLE blob (id INTEGER PRIMARY KEY, data TEXT);");
    for (let i = 0; i < 40; i += 1) {
      inc.prepare("INSERT INTO blob VALUES (?, ?)").run(i, "b".repeat(2048));
    }
    inc.exec("DELETE FROM blob;");
    const res = reclaimSqlitePages(inc);
    assert.equal(res.autoVacuumMode, 2);
    assert.equal(res.reclaimed, true);
    assert.ok(res.reclaimedPages > 0);
    assert.ok(res.reclaimedBytes > 0);
  } finally {
    inc.close();
  }
});
