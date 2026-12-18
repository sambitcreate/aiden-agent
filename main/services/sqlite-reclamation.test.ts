import assert from "node:assert/strict";
import { mkdtempSync, rmSync, statSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { DatabaseSync } from "node:sqlite";
import test from "node:test";
import { Worker } from "node:worker_threads";
import {
  configureSqliteWalConnection,
  DEFAULT_SQLITE_BUSY_TIMEOUT_MS,
  DEFAULT_SQLITE_JOURNAL_SIZE_LIMIT_BYTES,
} from "./sqlite-connection.js";
import { initializeSqliteReclamation, reclaimSqlitePages } from "./sqlite-reclamation.js";

function pragma(database: DatabaseSync, name: string): number {
  return Number(Object.values(database.prepare(`PRAGMA ${name}`).get()!)[0]);
}

test("new stores reclaim a bounded number of deleted pages and retain live rows across reopen", (t) => {
  const root = mkdtempSync(path.join(os.tmpdir(), "aiden-sqlite-reclaim-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const file = path.join(root, "store.sqlite");
  const database = new DatabaseSync(file);
  initializeSqliteReclamation(database);
  assert.equal(pragma(database, "auto_vacuum"), 2);
  database.exec("CREATE TABLE payload (id INTEGER PRIMARY KEY, bytes BLOB); BEGIN");
  const insert = database.prepare("INSERT INTO payload VALUES (?, zeroblob(8192))");
  for (let id = 0; id < 512; id++) insert.run(id);
  database.exec("COMMIT; DELETE FROM payload WHERE id > 0");
  const before = statSync(file).size;
  const freeBefore = pragma(database, "freelist_count");
  reclaimSqlitePages(database);
  const reclaimed = freeBefore - pragma(database, "freelist_count");
  assert.ok(reclaimed > 0 && reclaimed <= 128, `reclaimed ${reclaimed} pages`);
  assert.ok(statSync(file).size < before, "returns pages to the filesystem");
  assert.ok(pragma(database, "freelist_count") > 0, "large backlog is left for later passes");
  database.close();
  const reopened = new DatabaseSync(file);
  try {
    initializeSqliteReclamation(reopened);
    assert.equal(pragma(reopened, "auto_vacuum"), 2);
    assert.equal(
      reopened.prepare("SELECT length(bytes) AS size FROM payload WHERE id=0").get()?.size,
      8192,
    );
    assert.equal(reopened.prepare("PRAGMA integrity_check").get()?.integrity_check, "ok");
  } finally {
    reopened.close();
  }
});

test("existing databases retain their format and contents without a full rewrite", () => {
  for (const mode of [0, 1]) {
    const database = new DatabaseSync(":memory:");
    try {
      database.exec(
        `PRAGMA auto_vacuum=${mode}; CREATE TABLE payload (text TEXT); INSERT INTO payload VALUES ('keep')`,
      );
      initializeSqliteReclamation(database);
      reclaimSqlitePages(database);
      assert.equal(pragma(database, "auto_vacuum"), mode);
      assert.equal(database.prepare("SELECT text FROM payload").get()?.text, "keep");
    } finally {
      database.close();
    }
  }
});

test("a competing writer defers reclamation without changing committed rows", (t) => {
  const root = mkdtempSync(path.join(os.tmpdir(), "aiden-sqlite-busy-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const file = path.join(root, "store.sqlite");
  const database = new DatabaseSync(file);
  initializeSqliteReclamation(database);
  database.exec("CREATE TABLE payload (text TEXT); INSERT INTO payload VALUES ('keep')");
  const blocker = new DatabaseSync(file);
  try {
    blocker.exec("BEGIN IMMEDIATE");
    reclaimSqlitePages(database);
    assert.equal(database.prepare("SELECT text FROM payload").get()?.text, "keep");
    blocker.exec("ROLLBACK");
    database.exec("INSERT INTO payload VALUES ('still writable')");
    assert.equal(database.prepare("SELECT count(*) AS count FROM payload").get()?.count, 2);
  } finally {
    blocker.close();
    database.close();
  }
});

test("configureSqliteWalConnection applies the standardized WAL pragma profile and auto_vacuum ordering", (t) => {
  const root = mkdtempSync(path.join(os.tmpdir(), "aiden-sqlite-wal-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const file = path.join(root, "store.sqlite");
  const database = new DatabaseSync(file);
  try {
    configureSqliteWalConnection(database);
    assert.equal(pragma(database, "busy_timeout"), DEFAULT_SQLITE_BUSY_TIMEOUT_MS);
    assert.equal(pragma(database, "auto_vacuum"), 2);
    assert.equal(pragma(database, "foreign_keys"), 1);
    assert.equal(
      String(
        (database.prepare("PRAGMA journal_mode").get() as { journal_mode: string }).journal_mode,
      ).toLowerCase(),
      "wal",
    );
    assert.equal(pragma(database, "synchronous"), 1);
    assert.equal(pragma(database, "checkpoint_fullfsync"), 1);
    assert.equal(pragma(database, "temp_store"), 2);
    assert.equal(pragma(database, "journal_size_limit"), DEFAULT_SQLITE_JOURNAL_SIZE_LIMIT_BYTES);
  } finally {
    database.close();
  }
});

test("configureSqliteWalConnection supports busyTimeoutMs overrides and beforeWal fail-closed checks", (t) => {
  const root = mkdtempSync(path.join(os.tmpdir(), "aiden-sqlite-wal-opts-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const file = path.join(root, "override.sqlite");
  const database = new DatabaseSync(file);
  try {
    configureSqliteWalConnection(database, { busyTimeoutMs: 250 });
    assert.equal(pragma(database, "busy_timeout"), 250);
    configureSqliteWalConnection(database, { busyTimeoutMs: -1 });
    assert.equal(pragma(database, "busy_timeout"), DEFAULT_SQLITE_BUSY_TIMEOUT_MS);
  } finally {
    database.close();
  }

  const rejectedFile = path.join(root, "rejected.sqlite");
  const rejected = new DatabaseSync(rejectedFile);
  try {
    rejected.exec("PRAGMA user_version = 99;");
    assert.throws(
      () =>
        configureSqliteWalConnection(rejected, {
          beforeWal: () => {
            throw new Error("unsupported schema");
          },
        }),
      /unsupported schema/u,
    );
    assert.notEqual(
      String(
        (rejected.prepare("PRAGMA journal_mode").get() as { journal_mode: string }).journal_mode,
      ).toLowerCase(),
      "wal",
    );
  } finally {
    rejected.close();
  }
});

test("configureSqliteWalConnection rides out brief two-connection write contention without SQLITE_BUSY", async (t) => {
  const root = mkdtempSync(path.join(os.tmpdir(), "aiden-sqlite-wal-contention-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const file = path.join(root, "store.sqlite");
  const database = new DatabaseSync(file);
  t.after(() => database.close());
  configureSqliteWalConnection(database);
  database.exec("CREATE TABLE items (id INTEGER PRIMARY KEY, value TEXT);");

  const worker = new Worker(
    `
      const { DatabaseSync } = require("node:sqlite");
      const { parentPort, workerData } = require("node:worker_threads");
      const db = new DatabaseSync(workerData.file);
      db.exec("PRAGMA busy_timeout = 5000; BEGIN IMMEDIATE;");
      parentPort.postMessage("locked");
      setTimeout(() => {
        try {
          db.exec("INSERT INTO items (value) VALUES ('from-worker'); COMMIT;");
        } finally {
          db.close();
          parentPort.close();
        }
      }, 220);
    `,
    { eval: true, workerData: { file } },
  );

  const workerDone = new Promise<void>((resolve, reject) => {
    worker.once("exit", (code) => {
      if (code === 0) resolve();
      else reject(new Error(`contention worker exited with ${code}`));
    });
    worker.once("error", reject);
  });

  await new Promise<void>((resolve, reject) => {
    worker.once("message", (msg) => {
      if (msg === "locked") resolve();
    });
    worker.once("error", reject);
  });

  database.exec("INSERT INTO items (value) VALUES ('from-main');");
  await workerDone;
  assert.equal(
    Number(
      (database.prepare("SELECT COUNT(*) AS count FROM items").get() as { count: number }).count,
    ),
    2,
  );
});
