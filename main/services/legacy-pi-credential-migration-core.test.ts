import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";
import {
  createLegacyPiCredentialMigrationGate,
  listProvidersWithSafeLegacyPiCredentialMigration,
} from "./legacy-pi-credential-migration-core.js";

for (const unsafeShape of [
  "malformed",
  "invalid UTF-8",
  "FIFO",
  "directory",
  "unresolved alias secret",
]) {
  test(`legacy Pi migration stays deferred for ${unsafeShape} portable config`, async () => {
    let migrated = false;
    let deferred = false;
    const providers = [{ id: "safe-projection" }];

    assert.strictEqual(
      await listProvidersWithSafeLegacyPiCredentialMigration({
        listProviders: async () => providers,
        migrationReady: async () => false,
        migrate: async () => {
          migrated = true;
        },
        onDeferred: () => {
          deferred = true;
        },
      }),
      providers,
    );
    assert.equal(migrated, false);
    assert.equal(deferred, true);
  });
}

test("legacy Pi migration runs only after provider and secret reconciliation", async () => {
  const order: string[] = [];
  await listProvidersWithSafeLegacyPiCredentialMigration({
    listProviders: async () => {
      order.push("providers");
      return [];
    },
    migrationReady: async () => {
      order.push("ready");
      return true;
    },
    migrate: async () => {
      order.push("migrate");
    },
  });
  assert.deepEqual(order, ["providers", "ready", "migrate"]);
});

test("a transient Pi credential-store failure is reported without hiding providers", async () => {
  const failure = new Error("keychain unavailable");
  let reported: unknown;
  const providers = [{ id: "custom" }];

  assert.strictEqual(
    await listProvidersWithSafeLegacyPiCredentialMigration({
      listProviders: async () => providers,
      migrationReady: async () => true,
      migrate: async () => {
        throw failure;
      },
      onMigrationError: (error) => {
        reported = error;
      },
    }),
    providers,
  );
  assert.strictEqual(reported, failure);
});

test("every Pi credential consumer uses the centralized safe migration gate", async () => {
  for (const relative of ["../handlers/providers.ts", "model-runtime.ts", "transcription.ts"]) {
    const source = await readFile(new URL(relative, import.meta.url), "utf-8");
    assert.match(source, /listProvidersWithLegacyPiCredentialMigration/u, relative);
    assert.doesNotMatch(source, /\.migrateLegacyApiKeys\(/u, relative);
  }
});

test("migration gate latches once complete, skips listProviders when omitted, and resets cleanly", async () => {
  const gate = createLegacyPiCredentialMigrationGate();
  let listCalls = 0;
  let readyCalls = 0;
  let migrateCalls = 0;
  let forceObserved = false;
  let ready = false;
  let complete = false;

  const deps = {
    listProviders: async () => {
      listCalls += 1;
      return [{ id: "openai" }];
    },
    migrationReady: async () => {
      readyCalls += 1;
      return ready;
    },
    migrate: async (force: boolean) => {
      migrateCalls += 1;
      forceObserved = force;
      return complete;
    },
  };

  // Deferred check must not latch done.
  assert.deepEqual(await gate.run(deps, { includeProviders: false }), []);
  assert.equal(listCalls, 0);
  assert.equal(readyCalls, 1);
  assert.equal(migrateCalls, 0);
  assert.equal(gate.isDone(), false);

  // Incomplete check (e.g. locked keychain) must not latch done.
  ready = true;
  await gate.run(deps, { includeProviders: false });
  assert.equal(migrateCalls, 1);
  assert.equal(gate.isDone(), false);

  // Complete check latches done and short-circuits subsequent turns.
  complete = true;
  await gate.run(deps, { includeProviders: false });
  assert.equal(migrateCalls, 2);
  assert.equal(gate.isDone(), true);

  await gate.run(deps, { includeProviders: false });
  assert.equal(listCalls, 0);
  assert.equal(readyCalls, 3);
  assert.equal(migrateCalls, 2);

  // includeProviders: true still returns providers while skipping migration when latched.
  assert.deepEqual(await gate.run(deps), [{ id: "openai" }]);
  assert.equal(listCalls, 1);
  assert.equal(migrateCalls, 2);

  // Reset clears the latch and forces a fresh migration check.
  gate.reset();
  assert.equal(gate.isDone(), false);
  await gate.run(deps, { includeProviders: false });
  assert.equal(migrateCalls, 3);
  assert.equal(forceObserved, true);
  assert.equal(gate.isDone(), true);
});
