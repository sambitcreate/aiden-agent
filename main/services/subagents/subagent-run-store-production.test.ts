import assert from "node:assert/strict";
import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import test from "node:test";
import type { SubagentRunStoreStorage } from "./subagent-run-store-io.js";
import {
  createProductionSubagentRunStore,
  productionSubagentRunStoreSelection,
} from "./subagent-run-store-production.js";

interface MemoryFile {
  contents?: Buffer;
  generation: "missing" | string;
  counter: number;
}

function memoryStorageFactory(files: Map<string, MemoryFile>, generationFields = 9) {
  return (directory: string): SubagentRunStoreStorage => {
    const file = files.get(directory) ?? { generation: "missing", counter: 0 };
    files.set(directory, file);
    return {
      async cleanup() {
        return false;
      },
      async read() {
        if (!file.contents) {
          return {
            status: "missing" as const,
            contents: undefined,
            generation: "missing" as const,
          };
        }
        return {
          status: "data" as const,
          contents: Buffer.from(file.contents),
          generation: file.generation as string,
        };
      },
      async write(expected, contents) {
        if (expected !== file.generation) throw new Error("destination changed");
        file.counter += 1;
        file.generation = Array.from({ length: generationFields }, () =>
          file.counter.toString(16),
        ).join("-");
        file.contents = Buffer.from(contents, "utf8");
        return file.generation;
      },
      async syncDirectory() {},
      async close() {},
    };
  };
}

test("production V2 switch is effective and either rollback switch selects only V1", () => {
  assert.equal(productionSubagentRunStoreSelection({}), "v2");
  assert.equal(productionSubagentRunStoreSelection({ AIDEN_SUBAGENTS_V2_ENABLED: " 0 " }), "v1");
  assert.equal(
    productionSubagentRunStoreSelection({
      AIDEN_SUBAGENTS_ENABLED: "0",
      AIDEN_SUBAGENTS_V2_ENABLED: "1",
    }),
    "v1",
  );
});

test("production V1 rollback initializes no V2 evidence", async () => {
  const files = new Map<string, MemoryFile>();
  const store = createProductionSubagentRunStore({
    environment: { AIDEN_SUBAGENTS_V2_ENABLED: "0" },
    resolveUserDataDirectory: async () => "/private/aiden-user-data",
    storageFactory: memoryStorageFactory(files),
    now: () => 100,
  });

  await store.initialize();

  assert.equal(store.selection, "v1");
  assert.equal(files.has("/private/aiden-user-data/subagent-runs"), true);
  assert.equal(files.has("/private/aiden-user-data/subagent-runs-v2"), false);
});

test("production V2 startup migrates once and never falls back after canonical corruption", async () => {
  const files = new Map<string, MemoryFile>();
  const store = createProductionSubagentRunStore({
    environment: {},
    resolveUserDataDirectory: async () => "/private/aiden-user-data",
    storageFactory: memoryStorageFactory(files),
    now: () => 100,
  });

  await store.initialize();
  const v2File = files.get("/private/aiden-user-data/subagent-runs-v2");
  assert.equal(store.selection, "v2");
  assert.match(v2File?.contents?.toString("utf8") ?? "", /"status": "committed"/u);

  v2File!.contents = Buffer.from("{corrupt", "utf8");
  await assert.rejects(store.get("run-any"), /unreadable evidence/u);
});

for (const generationFields of [7, 9]) {
  test(`production deletion advances and reloads the ${generationFields}-field native checkpoint`, async () => {
    const files = new Map<string, MemoryFile>();
    const options = {
      resolveUserDataDirectory: async () => "/private/aiden-user-data",
      storageFactory: memoryStorageFactory(files, generationFields),
      now: () => 100,
    };
    const store = createProductionSubagentRunStore(options);
    await store.initialize();
    await store.deleteChat("legacy-empty");
    assert.deepEqual(await store.pendingChatDeletions(), ["legacy-empty"]);
    const restarted = createProductionSubagentRunStore(options);
    await restarted.initialize();
    assert.deepEqual(await restarted.pendingChatDeletions(), ["legacy-empty"]);
    await restarted.completeChatDeletion("legacy-empty");
    const afterCompletion = createProductionSubagentRunStore(options);
    await afterCompletion.initialize();
    assert.deepEqual(await afterCompletion.pendingChatDeletions(), []);
  });
}

function spyDiskBackedMemoryStorageFactory(
  files: Map<string, MemoryFile>,
  counts: {
    v1Creates: number;
    v2Creates: number;
    v2Cleanups: number;
    v2Reads: number;
    v2Writes: number;
    v2Stats: number;
    v2Closes: number;
  },
) {
  return (directory: string): SubagentRunStoreStorage => {
    const isV2 = path.basename(directory) === "subagent-runs-v2";
    if (isV2) counts.v2Creates += 1;
    else counts.v1Creates += 1;
    const file = files.get(directory) ?? { generation: "missing", counter: 0 };
    files.set(directory, file);
    return {
      async cleanup() {
        if (isV2) counts.v2Cleanups += 1;
        return false;
      },
      async read() {
        if (isV2) counts.v2Reads += 1;
        if (!file.contents) {
          return {
            status: "missing" as const,
            contents: undefined,
            generation: "missing" as const,
          };
        }
        return {
          status: "data" as const,
          contents: Buffer.from(file.contents),
          generation: file.generation as string,
        };
      },
      async write(expected, contents) {
        if (isV2) counts.v2Writes += 1;
        if (expected !== file.generation) throw new Error("destination changed");
        await fs.mkdir(directory, { recursive: true });
        await fs.writeFile(path.join(directory, "runs.json"), contents, "utf8");
        file.counter += 1;
        file.generation = Array.from({ length: 9 }, () => file.counter.toString(16)).join("-");
        file.contents = Buffer.from(contents, "utf8");
        return file.generation;
      },
      async stat() {
        if (isV2) counts.v2Stats += 1;
        return file.contents
          ? { status: "data" as const, generation: file.generation }
          : { status: "missing" as const, generation: "missing" as const };
      },
      async syncDirectory() {},
      async close() {
        if (isV2) counts.v2Closes += 1;
      },
    };
  };
}

test("production V2 skips spawns on empty disk, materializes lazily, and restarts with 1 V2 spawn and 0 V1 spawns", async (t) => {
  const userData = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-prod-fastpath-"));
  t.after(() => fs.rm(userData, { recursive: true, force: true }));

  const files = new Map<string, MemoryFile>();
  const counts = {
    v1Creates: 0,
    v2Creates: 0,
    v2Cleanups: 0,
    v2Reads: 0,
    v2Writes: 0,
    v2Stats: 0,
    v2Closes: 0,
  };
  const makeStore = () =>
    createProductionSubagentRunStore({
      environment: {},
      resolveUserDataDirectory: async () => userData,
      storageFactory: spyDiskBackedMemoryStorageFactory(files, counts),
      useFilesystemFastPaths: true,
      now: () => 100,
    });

  const emptyStore = makeStore();
  await emptyStore.initialize();
  assert.equal(counts.v1Creates, 0);
  assert.equal(counts.v2Creates, 0);
  assert.equal(await emptyStore.get("run-missing"), null);
  assert.deepEqual(await emptyStore.listByChat("chat-empty"), []);
  assert.deepEqual(await emptyStore.pendingChatDeletions(), []);
  assert.deepEqual(await emptyStore.background?.list(), []);
  assert.equal(counts.v1Creates, 0);
  assert.equal(counts.v2Creates, 0);
  await emptyStore.flush();
  await emptyStore.close();
  assert.equal(counts.v1Creates, 0);
  assert.equal(counts.v2Creates, 0);

  const firstWriteStore = makeStore();
  await firstWriteStore.initialize();
  await firstWriteStore.reserveRun("run-init");
  firstWriteStore.releaseRunReservation("run-init");
  assert.equal(counts.v1Creates, 1, "initial missing-V1 migration verifies V1 checkpoint once");
  assert.equal(counts.v2Creates, 1, "V2 reuses one long-lived storage handle across prepare+init");
  assert.equal(counts.v2Cleanups, 1);
  assert.equal(counts.v2Reads, 1);
  await firstWriteStore.close();

  const restartCounts = {
    v1Creates: 0,
    v2Creates: 0,
    v2Cleanups: 0,
    v2Reads: 0,
    v2Writes: 0,
    v2Stats: 0,
    v2Closes: 0,
  };
  const restarted = createProductionSubagentRunStore({
    environment: {},
    resolveUserDataDirectory: async () => userData,
    storageFactory: spyDiskBackedMemoryStorageFactory(files, restartCounts),
    useFilesystemFastPaths: true,
    now: () => 200,
  });
  await restarted.initialize();
  assert.equal(
    restartCounts.v1Creates,
    0,
    "committed V2 with missing V1 dir skips V1 helper spawn",
  );
  assert.equal(restartCounts.v2Creates, 1, "committed restart opens exactly one V2 handle");
  assert.equal(restartCounts.v2Cleanups, 1);
  assert.equal(restartCounts.v2Reads, 1);
  assert.equal(restartCounts.v2Stats, 0);
  assert.deepEqual(await restarted.listByChat("chat-missing"), []);
  assert.equal(restartCounts.v1Creates, 0);
  await restarted.close();
});

test("production V2 fails closed and checks V1 if subagent-runs contains an unexpected symlink", async (t) => {
  const userData = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-prod-symlink-"));
  t.after(() => fs.rm(userData, { recursive: true, force: true }));

  const files = new Map<string, MemoryFile>();
  const bootCounts = {
    v1Creates: 0,
    v2Creates: 0,
    v2Cleanups: 0,
    v2Reads: 0,
    v2Writes: 0,
    v2Stats: 0,
    v2Closes: 0,
  };
  const seeded = createProductionSubagentRunStore({
    environment: {},
    resolveUserDataDirectory: async () => userData,
    storageFactory: spyDiskBackedMemoryStorageFactory(files, bootCounts),
    useFilesystemFastPaths: true,
    now: () => 100,
  });
  await seeded.initialize();
  await seeded.reserveRun("run-init");
  seeded.releaseRunReservation("run-init");
  await seeded.close();

  await fs.symlink(path.join(userData, "missing-v1-target"), path.join(userData, "subagent-runs"));

  const reloadCounts = {
    v1Creates: 0,
    v2Creates: 0,
    v2Cleanups: 0,
    v2Reads: 0,
    v2Writes: 0,
    v2Stats: 0,
    v2Closes: 0,
  };
  const reloaded = createProductionSubagentRunStore({
    environment: {},
    resolveUserDataDirectory: async () => userData,
    storageFactory: spyDiskBackedMemoryStorageFactory(files, reloadCounts),
    useFilesystemFastPaths: true,
    now: () => 200,
  });
  await reloaded.initialize();
  assert.equal(reloadCounts.v1Creates, 1, "symlinked V1 root must not be trusted as missing");
  await reloaded.close();
});
