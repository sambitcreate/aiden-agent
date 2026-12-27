import { hardenPrivateFile } from "./private-storage.js";
import assert from "node:assert/strict";
import * as fs from "node:fs/promises";
import * as path from "node:path";
import test from "node:test";
import { DataStore, type DataStorePublicationReceipt } from "./data-store.js";
import { deferred } from "../shared/async-test-support.js";
import { temporaryDirectory } from "../shared/temp-dir-test-support.js";

test("serializes full config mutations so a delayed write cannot resurrect stale settings", async (t) => {
  const directory = await temporaryDirectory(t, "aiden-data-store-");
  const store = new DataStore(
    "config.json",
    { settings: { computerUseEnabled: true, appearance: "system" }, providers: ["first"] },
    () => directory,
  );
  await store.save(await store.load());

  const firstStarted = deferred<void>();
  const releaseFirst = deferred<void>();
  const disable = store.update(async (draft) => {
    draft.settings.computerUseEnabled = false;
    firstStarted.resolve();
    await releaseFirst.promise;
  });
  await firstStarted.promise;

  const unrelated = store.update((draft) => {
    draft.settings.appearance = "dark";
    draft.providers.push("second");
  });
  releaseFirst.resolve();
  await Promise.all([disable, unrelated]);

  assert.deepEqual(await store.load(), {
    settings: { computerUseEnabled: false, appearance: "dark" },
    providers: ["first", "second"],
  });
  assert.deepEqual(
    JSON.parse(await fs.readFile(path.join(directory, "config.json"), "utf-8")),
    await store.load(),
  );
});

for (const protectedPublication of [false, true]) {
  for (const stage of ["before", "after", "success"] as const) {
    test(`DataStore receipt identifies ${stage} publication for ${protectedPublication ? "protected" : "ordinary"} updates`, async (t) => {
      const directory = await temporaryDirectory(t, "aiden-data-store-receipt-");
      let fail = false;
      const error = new Error(`${stage} publication failure`);
      const store = new DataStore("receipt.json", { value: "previous" }, () => directory, {
        rejectExternalChanges: protectedPublication,
        beforeWritePublish: () => {
          if (fail && stage === "before") throw error;
        },
        afterWritePublish: () => {
          if (fail && stage === "after") throw error;
        },
      });
      await store.update(() => undefined);
      const receipt: DataStorePublicationReceipt = { state: "uncertain" };
      fail = true;
      const update = store.update(
        (draft) => {
          draft.value = "next";
        },
        undefined,
        receipt,
      );
      if (stage === "success") await update;
      else await assert.rejects(update, (caught) => caught === error);
      assert.equal(receipt.state, stage === "before" ? "not-published" : "published");
      assert.equal(
        JSON.parse(await fs.readFile(path.join(directory, "receipt.json"), "utf8")).value,
        stage === "before" ? "previous" : "next",
      );
    });
  }
}

test("a compact store writes single-line JSON and still loads an indented file", async (t) => {
  const directory = await temporaryDirectory(t, "aiden-data-store-compact-");
  const file = path.join(directory, "journal.json");
  const previous = { version: 1, streams: [{ id: "stream-1", events: [1, 2, 3] }] };
  // Written by an earlier release with indentation.
  await fs.writeFile(file, `${JSON.stringify(previous, null, 2)}\n`);

  const compact = new DataStore(
    "journal.json",
    { version: 1, streams: [] as unknown[] },
    () => directory,
    {
      compact: true,
    },
  );
  assert.deepEqual(await compact.load(), previous);
  assert.equal(await compact.loadedFromCorruptFile(), false);

  const next = { version: 1, streams: [{ id: "stream-2", events: [4] }] };
  await compact.save(next);
  const written = await fs.readFile(file, "utf-8");
  assert.equal(written, `${JSON.stringify(next)}\n`);
  assert.deepEqual(
    await new DataStore(
      "journal.json",
      { version: 1, streams: [] as unknown[] },
      () => directory,
    ).load(),
    next,
  );
});

test("a storage preparation failure does not load defaults or publish over existing data", async (t) => {
  const root = await temporaryDirectory(t, "aiden-storage-access-");
  const target = path.join(root, "config.json");
  await fs.writeFile(target, '{"value":"preserve"}');
  const store = new DataStore("config.json", { value: "default" }, () => root, {
    beforeAccess: async () => {
      throw Object.assign(new Error("permission hardening failed"), { code: "EACCES" });
    },
  });
  await assert.rejects(store.load(), /permission hardening failed/u);
  await assert.rejects(
    store.update((draft) => {
      draft.value = "lost";
    }),
    /permission hardening failed/u,
  );
  assert.equal(await fs.readFile(target, "utf8"), '{"value":"preserve"}');
});

test("a concurrent private-store read accepts only its own active publication link", async (t) => {
  const root = await temporaryDirectory(t, "aiden-private-publication-");
  const file = path.join(root, "config.json"),
    outside = path.join(root, "unapproved-link");
  await fs.writeFile(file, '{"value":1}');
  const store: DataStore<{ value: number }> = new DataStore(
    "config.json",
    { value: 0 },
    () => root,
    {
      fileMode: 0o600,
      reloadBeforeWrite: true,
      rejectExternalChanges: true,
      beforeAccess: async (ownedPaths) => hardenPrivateFile(file, ownedPaths),
      afterProtectedPublish: async (): Promise<void> => {
        assert.equal(
          (await fs.stat(file)).nlink,
          2,
          "publication temporarily owns canonical and staging names",
        );
        assert.equal((await store.load()).value, 2);
        await fs.link(file, outside);
        await assert.rejects(store.load(), /storage must be a private/u);
        await fs.unlink(outside);
        assert.equal((await store.load()).value, 2);
      },
    },
  );
  await store.update((draft) => {
    draft.value = 2;
  });
  assert.equal((await fs.stat(file)).nlink, 1);
  assert.equal((await store.load()).value, 2);
});

test("DataStore.load coalesces concurrent beforeAccess checks on cache hits", async (t) => {
  const root = await temporaryDirectory(t, "aiden-coalesce-access-");
  const file = path.join(root, "config.json");
  await fs.writeFile(file, '{"value":7}');
  let accessCalls = 0;
  let releaseAccess!: () => void;
  let gate: Promise<void> | null = null;
  const store = new DataStore<{ value: number }>("config.json", { value: 0 }, () => root, {
    beforeAccess: async () => {
      accessCalls += 1;
      if (gate) await gate;
    },
  });
  assert.equal((await store.load()).value, 7);
  assert.equal(accessCalls, 1);

  gate = new Promise((resolve) => {
    releaseAccess = resolve;
  });
  const concurrent = Promise.all(Array.from({ length: 8 }, () => store.load()));
  await new Promise((resolve) => setTimeout(resolve, 10));
  assert.equal(accessCalls, 2);
  releaseAccess();
  const values = await concurrent;
  assert.deepEqual(
    values.map((entry) => entry.value),
    Array.from({ length: 8 }, () => 7),
  );
  gate = null;
  assert.equal((await store.load()).value, 7);
  assert.equal(accessCalls, 3);
});

test("DataStore.update skips disk writes when the serialized document is unchanged", async (t) => {
  const root = await temporaryDirectory(t, "aiden-data-store-noop-");
  const file = path.join(root, "state.json");
  let dirSyncs = 0;
  const store = new DataStore<{ count: number }>("state.json", { count: 0 }, () => root, {
    compact: true,
    syncDirectory: async () => {
      dirSyncs += 1;
    },
  });
  await store.update((draft) => {
    draft.count = 1;
  });
  const firstIno = (await fs.stat(file)).ino;
  assert.equal(dirSyncs, 1);

  await store.update(() => undefined);
  assert.equal((await fs.stat(file)).ino, firstIno, "no-op update must not replace the file");
  assert.equal(dirSyncs, 1, "no-op update must not fsync the directory");

  await store.update((draft) => {
    draft.count = 2;
  });
  assert.equal(dirSyncs, 2);
  assert.deepEqual(JSON.parse(await fs.readFile(file, "utf8")), { count: 2 });
});

test("DataStore with fsync: false writes atomically without directory fsyncs", async (t) => {
  const root = await temporaryDirectory(t, "aiden-data-store-nofsync-");
  const file = path.join(root, "cache.json");
  let dirSyncs = 0;
  const store = new DataStore<{ ok: boolean }>("cache.json", { ok: false }, () => root, {
    compact: true,
    fsync: false,
    syncDirectory: async () => {
      dirSyncs += 1;
    },
  });
  await store.update((draft) => {
    draft.ok = true;
  });
  assert.equal(dirSyncs, 0);
  assert.deepEqual(JSON.parse(await fs.readFile(file, "utf8")), { ok: true });
});

test("DataStore.update does not elide when mode is permissive, disk was altered, or directory fsync failed", async (t) => {
  const root = await temporaryDirectory(t, "aiden-data-store-elide-safety-");
  const file = path.join(root, "private.json");
  let failSync = false;
  let dirSyncs = 0;
  const store = new DataStore<{ count: number }>("private.json", { count: 0 }, () => root, {
    compact: true,
    fileMode: 0o600,
    reloadBeforeWrite: false,
    syncDirectory: async () => {
      dirSyncs += 1;
      if (failSync) throw new Error("synthetic directory sync failure");
    },
  });

  await store.update((draft) => {
    draft.count = 1;
  });
  assert.equal(dirSyncs, 1);

  // 1. Permissive file mode must be re-hardened instead of elided.
  await fs.chmod(file, 0o644);
  await store.update(() => undefined);
  assert.equal((await fs.stat(file)).mode & 0o777, 0o600, "permissive file must be re-hardened");
  assert.equal(dirSyncs, 2);

  // 2. Externally edited file must be restored when reloadBeforeWrite is false.
  await fs.writeFile(file, '{"count":9}\n', { mode: 0o600 });
  await store.update(() => undefined);
  assert.deepEqual(JSON.parse(await fs.readFile(file, "utf8")), { count: 1 });
  assert.equal(dirSyncs, 3);

  // 3. Externally deleted file must be recreated instead of elided.
  await fs.rm(file);
  await store.update(() => undefined);
  assert.deepEqual(JSON.parse(await fs.readFile(file, "utf8")), { count: 1 });
  assert.equal(dirSyncs, 4);

  // 4. Failed post-rename syncDirectory must be retried on the next byte-identical write.
  failSync = true;
  await assert.rejects(
    store.update((draft) => {
      draft.count = 2;
    }),
    /synthetic directory sync failure/u,
  );
  assert.equal(dirSyncs, 5);
  failSync = false;
  await store.update(() => undefined);
  assert.equal(dirSyncs, 6, "pending directory fsync must be retried on identical write");

  // 5. Subsequent truly identical healthy write elides again.
  const healthyIno = (await fs.stat(file)).ino;
  await store.update(() => undefined);
  assert.equal((await fs.stat(file)).ino, healthyIno);
  assert.equal(dirSyncs, 6);
});

test("DataStore.update does not elide when destination pathname is replaced while elision descriptor is open", async (t) => {
  const root = await temporaryDirectory(t, "aiden-data-store-elide-race-");
  const file = path.join(root, "state.json");
  let replaceOnNextElision = false;
  let dirSyncs = 0;
  const store = new DataStore<{ count: number }>("state.json", { count: 0 }, () => root, {
    compact: true,
    fileMode: 0o600,
    syncDirectory: async () => {
      dirSyncs += 1;
    },
    beforeElisionRecheck: async () => {
      if (!replaceOnNextElision) return;
      replaceOnNextElision = false;
      const replacement = path.join(root, "external-replacement.tmp");
      await fs.writeFile(replacement, '{"count":999}\n', { mode: 0o600 });
      await fs.rename(replacement, file);
    },
  });

  await store.update((draft) => {
    draft.count = 1;
  });
  assert.equal(dirSyncs, 1);

  replaceOnNextElision = true;
  await store.update(() => undefined);
  assert.equal(dirSyncs, 2, "must not elide after external atomic replacement");
  assert.deepEqual(JSON.parse(await fs.readFile(file, "utf8")), { count: 1 });
});

test("DataStore.update with lastGoodBackup does not elide when .last-good backup is missing", async (t) => {
  const root = await temporaryDirectory(t, "aiden-data-store-lastgood-elide-");
  const file = path.join(root, "state.json");
  const backup = `${file}.last-good`;
  let dirSyncs = 0;
  const store = new DataStore<{ count: number }>("state.json", { count: 0 }, () => root, {
    compact: true,
    fileMode: 0o600,
    lastGoodBackup: true,
    syncDirectory: async () => {
      dirSyncs += 1;
    },
  });

  await store.update((draft) => {
    draft.count = 7;
  });
  const syncsAfterFirstWrite = dirSyncs;
  await fs.rm(backup);

  await store.update(() => undefined);
  assert.ok(dirSyncs > syncsAfterFirstWrite, "missing .last-good must prevent elision");
  assert.deepEqual(JSON.parse(await fs.readFile(backup, "utf8")), { count: 7 });
});

test("DataStore rechecks future schema version on warm-cache writes instead of clobbering a newer primary", async (t) => {
  const root = await temporaryDirectory(t, "aiden-data-store-warm-schema-");
  const file = path.join(root, "schedules.json");
  let isolatedEvents = 0;
  const store = new DataStore<{ version: number; count: number }>(
    "schedules.json",
    { version: 1, count: 0 },
    () => root,
    {
      compact: true,
      fileMode: 0o600,
      schemaVersion: 1,
      getSchemaVersion: (value) =>
        value &&
        typeof value === "object" &&
        typeof (value as { version?: unknown }).version === "number"
          ? ((value as { version: number }).version as number)
          : null,
      onFallbackIsolated: () => {
        isolatedEvents += 1;
      },
    },
  );

  // Warm the cache on v1.
  await store.update((draft) => {
    draft.count = 1;
  });
  assert.equal(await store.isFallbackIsolated(), false);

  // A newer process upgrades the primary file to version 2 while this process stays warm.
  const v2Payload = `${JSON.stringify({ version: 2, count: 99, futureField: true })}\n`;
  await fs.writeFile(file, v2Payload, { mode: 0o600 });

  await store.update((draft) => {
    draft.count = 2;
  });

  assert.equal(isolatedEvents, 1);
  assert.equal(await store.isFallbackIsolated(), true);
  assert.equal(
    await fs.readFile(file, "utf8"),
    v2Payload,
    "newer v2 primary must remain untouched",
  );
  assert.deepEqual(JSON.parse(await fs.readFile(`${file}.v1`, "utf8")), { version: 1, count: 2 });
});

test("DataStore removes stale .last-good backup when backup publication fails so corruption cannot roll back", async (t) => {
  const root = await temporaryDirectory(t, "aiden-data-store-stale-backup-");
  const file = path.join(root, "state.json");
  const backup = `${file}.last-good`;
  const store = new DataStore<{ count: number }>("state.json", { count: 0 }, () => root, {
    compact: true,
    fileMode: 0o600,
    lastGoodBackup: true,
  });

  await store.update((draft) => {
    draft.count = 1;
  });
  assert.deepEqual(JSON.parse(await fs.readFile(backup, "utf8")), { count: 1 });

  // Replace `.last-good` with a directory so renaming a file over it fails (EISDIR),
  // then verify the primary write surfaces the error rather than silently leaving a stale backup.
  await fs.rm(backup, { force: true });
  await fs.mkdir(backup);

  await assert.rejects(
    store.update((draft) => {
      draft.count = 2;
    }),
  );
  assert.deepEqual(JSON.parse(await fs.readFile(file, "utf8")), { count: 2 });
});
