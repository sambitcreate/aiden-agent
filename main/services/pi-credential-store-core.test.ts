import assert from "node:assert/strict";
import * as fs from "node:fs/promises";
import * as path from "node:path";
import { test } from "node:test";
import type { Credential, CredentialStore } from "@earendil-works/pi-ai";
import {
  EncryptedPiCredentialStore,
  piCredentialChangeFencesBotAuthority,
  piCredentialGrantIdentity,
  piCredentialWithFreshGrant,
  type CredentialCipher,
  type PiCredentialWriteChange,
} from "./pi-credential-store-core.js";
import { BotRuntimeInventoryLeaseRegistry } from "./bot-runtime-inventory-lease.js";
import { deferred } from "../shared/async-test-support.js";
import { createTempDirRegistry } from "../shared/temp-dir-test-support.js";

const tempDirs = createTempDirRegistry();

function cipher(overrides: Partial<CredentialCipher> = {}): CredentialCipher {
  return {
    isEncryptionAvailable: () => true,
    encryptString: (value) => Buffer.from(`encrypted:${value}`, "utf8"),
    decryptString: (value) => {
      const text = value.toString("utf8");
      if (!text.startsWith("encrypted:")) throw new Error("bad ciphertext");
      return text.slice("encrypted:".length);
    },
    ...overrides,
  };
}

async function fixture(
  overrides: Partial<CredentialCipher> = {},
  storeOptions: {
    onLockQueued?: (scope: string) => void;
    onDurabilityWarning?: (error: Error) => void;
    syncDirectory?: (directory: string) => Promise<void>;
  } = {},
) {
  const directory = await tempDirs.create("aiden-pi-credentials-");
  const file = path.join(directory, "credentials.json");
  const makeStore = () =>
    new EncryptedPiCredentialStore({
      filePath: () => file,
      cipher: cipher(overrides),
      ...storeOptions,
    });
  return {
    file,
    makeStore,
    store: makeStore(),
  };
}

const TEST_EXPIRY = 2_000_000_000_000;

const oauth = (
  access: string,
  refresh = `refresh-${access}`,
): Extract<Credential, { type: "oauth" }> => ({
  type: "oauth",
  access,
  refresh,
  expires: TEST_EXPIRY,
  accountId: "account-test",
});

test("stores full credentials encrypted and lists metadata only", async () => {
  const { file, store } = await fixture();
  await store.modify("openai-codex", async () => oauth("access-secret"));

  assert.deepEqual(await store.read("openai-codex"), oauth("access-secret"));
  assert.deepEqual(await store.list(), [{ providerId: "openai-codex", type: "oauth" }]);
  const raw = await fs.readFile(file, "utf8");
  assert.doesNotMatch(raw, /access-secret|refresh-access-secret|account-test/);
  assert.equal((await fs.stat(file)).mode & 0o777, 0o600);
});

test("a post-commit directory sync failure warns without rejecting the committed credential", async () => {
  const warnings: Error[] = [];
  const { store } = await fixture(
    {},
    {
      syncDirectory: async () => {
        throw new Error("directory sync unsupported");
      },
      onDurabilityWarning: (error) => warnings.push(error),
    },
  );
  await store.modify("example-api-key-provider", async () => ({ type: "api_key", key: "secret" }));
  assert.deepEqual(await store.read("example-api-key-provider"), {
    type: "api_key",
    key: "secret",
  });
  assert.equal(warnings.length, 1);
  assert.match(warnings[0].message, /unsupported/u);
});

test("a throwing durability reporter cannot turn a committed credential write into a failure", async () => {
  const { store } = await fixture(
    {},
    {
      syncDirectory: async () => {
        throw new Error("directory sync unsupported");
      },
      onDurabilityWarning: () => {
        throw new Error("diagnostic failure");
      },
    },
  );
  await store.modify("example-api-key-provider", async () => ({ type: "api_key", key: "secret" }));
  assert.deepEqual(await store.read("example-api-key-provider"), {
    type: "api_key",
    key: "secret",
  });
});

test("serializes same-provider refreshes and preserves rotated credentials", async () => {
  const { store } = await fixture();
  await store.modify("openai-codex", async () => oauth("old"));

  let releaseFirst!: () => void;
  const firstMayFinish = new Promise<void>((resolve) => {
    releaseFirst = resolve;
  });
  let firstStarted!: () => void;
  const firstDidStart = new Promise<void>((resolve) => {
    firstStarted = resolve;
  });
  const seen: string[] = [];
  const first = store.modify("openai-codex", async (current) => {
    seen.push((current as { access: string }).access);
    firstStarted();
    await firstMayFinish;
    return oauth("first");
  });
  await firstDidStart;
  const second = store.modify("openai-codex", async (current) => {
    seen.push((current as { access: string }).access);
    return oauth("second");
  });
  releaseFirst();
  await Promise.all([first, second]);

  assert.deepEqual(seen, ["old", "first"]);
  assert.deepEqual(await store.read("openai-codex"), oauth("second"));
});

test("does not lose entries when different providers update concurrently", async () => {
  const { store, makeStore } = await fixture();
  const otherStore = makeStore();
  await Promise.all([
    store.modify("openai-codex", async () => oauth("codex")),
    otherStore.modify("anthropic", async () => ({ type: "api_key", key: "anthropic-secret" })),
  ]);

  assert.equal((await store.read("openai-codex"))?.type, "oauth");
  assert.deepEqual(await store.read("anthropic"), { type: "api_key", key: "anthropic-secret" });
});

test("serializes refresh and logout across independent store instances", async () => {
  const { store, file } = await fixture();
  await store.modify("openai-codex", async () => oauth("old"));

  let releaseRefresh!: () => void;
  const refreshMayFinish = new Promise<void>((resolve) => {
    releaseRefresh = resolve;
  });
  let refreshStarted!: () => void;
  const refreshDidStart = new Promise<void>((resolve) => {
    refreshStarted = resolve;
  });
  const refresh = store.modify("openai-codex", async () => {
    refreshStarted();
    await refreshMayFinish;
    return oauth("rotated");
  });
  await refreshDidStart;

  let logoutQueued!: () => void;
  const logoutDidQueue = new Promise<void>((resolve) => {
    logoutQueued = resolve;
  });
  const otherStore = new EncryptedPiCredentialStore({
    filePath: () => file,
    cipher: cipher(),
    onLockQueued: (scope) => {
      if (scope === "provider:openai-codex") logoutQueued();
    },
  });
  const logout = otherStore.delete("openai-codex");
  await logoutDidQueue;
  releaseRefresh();
  await Promise.all([refresh, logout]);
  assert.equal(await store.read("openai-codex"), undefined);
});

test("a second store instance observes a rotated token before modifying", async () => {
  const { store, makeStore } = await fixture();
  const otherStore = makeStore();
  await store.modify("openai-codex", async () => oauth("old"));
  let releaseFirst!: () => void;
  const firstMayFinish = new Promise<void>((resolve) => {
    releaseFirst = resolve;
  });
  let firstStarted!: () => void;
  const firstDidStart = new Promise<void>((resolve) => {
    firstStarted = resolve;
  });
  const first = store.modify("openai-codex", async () => {
    firstStarted();
    await firstMayFinish;
    return oauth("first");
  });
  await firstDidStart;
  const second = otherStore.modify("openai-codex", async (current) =>
    oauth(`after-${(current as { access: string }).access}`),
  );
  releaseFirst();
  await Promise.all([first, second]);
  assert.deepEqual(await store.read("openai-codex"), oauth("after-first"));
});

test("undefined and rejected modifiers leave the current credential intact", async () => {
  const { store } = await fixture();
  await store.modify("openai-codex", async () => oauth("current"));
  assert.deepEqual(await store.modify("openai-codex", async () => undefined), oauth("current"));
  await assert.rejects(
    store.modify("openai-codex", async () => {
      throw new Error("refresh failed");
    }),
    /refresh failed/,
  );
  assert.deepEqual(await store.read("openai-codex"), oauth("current"));
});

test("delete is serialized with modify", async () => {
  const { store } = await fixture();
  await store.modify("openai-codex", async () => oauth("current"));
  await store.delete("openai-codex");
  assert.equal(await store.read("openai-codex"), undefined);
  assert.deepEqual(await store.list(), []);
});

test("fails closed for unavailable secure storage, corrupt files, and bad ciphertext", async () => {
  const unavailable = await fixture({ isEncryptionAvailable: () => false });
  await assert.rejects(
    unavailable.store.modify("openai-codex", async () => oauth("secret")),
    /Secure storage is unavailable/,
  );

  const corrupt = await fixture();
  await fs.writeFile(corrupt.file, "not json", "utf8");
  await assert.rejects(corrupt.store.list(), /not valid JSON/);

  const undecryptable = await fixture();
  await undecryptable.store.modify("openai-codex", async () => oauth("secret"));
  const brokenReader = new EncryptedPiCredentialStore({
    filePath: () => undecryptable.file,
    cipher: cipher({
      decryptString: () => {
        throw new Error("keychain failure");
      },
    }),
  });
  await assert.rejects(brokenReader.read("openai-codex"), /could not be decrypted/);

  const sentinel = "sentinel-access-token-should-never-leak";
  const malformedReader = new EncryptedPiCredentialStore({
    filePath: () => undecryptable.file,
    cipher: cipher({ decryptString: () => `{"access":"${sentinel}` }),
  });
  await assert.rejects(malformedReader.read("openai-codex"), (error: unknown) => {
    assert.ok(error instanceof Error);
    assert.match(error.message, /invalid or corrupted/);
    assert.doesNotMatch(error.message, new RegExp(sentinel));
    return true;
  });
});

for (const operation of ["modify", "delete"] as const) {
  test(`cancelled queued ${operation} cannot replace or remove a newer credential`, async () => {
    const { store, file } = await fixture();
    const entered = deferred();
    const release = deferred();
    const first = store.modify("anthropic", async () => {
      entered.resolve();
      await release.promise;
      return { type: "api_key", key: "current" };
    });
    await entered.promise;
    const queued = deferred();
    const other: CredentialStore = new EncryptedPiCredentialStore({
      filePath: () => file,
      cipher: cipher(),
      onLockQueued: () => queued.resolve(),
    });
    const controller = new AbortController();
    let modifierCalls = 0;
    const pending =
      operation === "modify"
        ? other.modify(
            "anthropic",
            async () => {
              modifierCalls += 1;
              return { type: "api_key", key: "cancelled" };
            },
            { signal: controller.signal },
          )
        : other.delete("anthropic", { signal: controller.signal });
    const rejected = assert.rejects(pending, { name: "AbortError" });
    await queued.promise;
    controller.abort();
    release.resolve();
    await Promise.all([first, rejected]);
    // Drain the same lock so a detached cancelled operation cannot write later.
    await other.modify("anthropic", async () => undefined);
    assert.equal(modifierCalls, 0);
    assert.deepEqual(await store.read("anthropic"), { type: "api_key", key: "current" });
  });
}

test("cancelling an active refresh promptly rejects but retains its lock until cleanup settles", async () => {
  const { store, makeStore } = await fixture();
  await store.modify("anthropic", async () => ({ type: "api_key", key: "current" }));
  const entered = deferred();
  const release = deferred();
  const controller = new AbortController();
  const cancellable: CredentialStore = store;
  const pending = cancellable.modify(
    "anthropic",
    async () => {
      entered.resolve();
      await release.promise; // Simulate a provider that finishes after abort.
      return { type: "api_key", key: "cancelled" };
    },
    { signal: controller.signal },
  );
  await entered.promise;
  controller.abort();
  let settled = false;
  const rejected = assert.rejects(pending, { name: "AbortError" }).then(() => {
    settled = true;
  });
  let followingStarted = false;
  const following = makeStore().modify("anthropic", async (current) => {
    followingStarted = true;
    assert.deepEqual(current, { type: "api_key", key: "current" });
    return { type: "api_key", key: "replacement" };
  });
  try {
    await new Promise<void>((resolve) => setImmediate(resolve));
    assert.equal(settled, true, "cancellation must not wait for uncooperative provider cleanup");
    assert.equal(followingStarted, false, "cleanup must keep exclusive provider ownership");
  } finally {
    release.resolve();
    await Promise.all([rejected, following]);
  }
  assert.deepEqual(await store.read("anthropic"), { type: "api_key", key: "replacement" });
});

test("cancellation during encryption prevents publication and leaves the prior credential intact", async () => {
  const { store, file } = await fixture();
  await store.modify("anthropic", async () => ({ type: "api_key", key: "current" }));
  const controller = new AbortController();
  const cancellable: CredentialStore = new EncryptedPiCredentialStore({
    filePath: () => file,
    cipher: cipher({
      encryptString: (value) => {
        controller.abort();
        return Buffer.from(`encrypted:${value}`, "utf8");
      },
    }),
  });
  await assert.rejects(
    cancellable.modify("anthropic", async () => ({ type: "api_key", key: "cancelled" }), {
      signal: controller.signal,
    }),
    { name: "AbortError" },
  );
  await cancellable.modify("anthropic", async () => undefined);
  assert.deepEqual(await store.read("anthropic"), { type: "api_key", key: "current" });
});

test("cancellation after file publication reports the committed credential", async () => {
  const { file } = await fixture();
  const controller = new AbortController();
  const store: CredentialStore = new EncryptedPiCredentialStore({
    filePath: () => file,
    cipher: cipher(),
    afterWritePublish: () => controller.abort(),
  });
  const credential = { type: "api_key" as const, key: "committed" };
  assert.deepEqual(
    await store.modify("anthropic", async () => credential, {
      signal: controller.signal,
    }),
    credential,
  );
  assert.deepEqual(await store.read("anthropic"), credential);
});

test("already aborted reads and metadata listings do not touch the credential file", async () => {
  let reads = 0;
  const store: CredentialStore = new EncryptedPiCredentialStore({
    filePath: () => {
      reads += 1;
      throw new Error("must not access storage");
    },
    cipher: cipher(),
  });
  const signal = AbortSignal.abort();
  await assert.rejects(store.read("anthropic", { signal }), { name: "AbortError" });
  await assert.rejects(store.list({ signal }), { name: "AbortError" });
  assert.equal(reads, 0);
});

for (const operation of ["modify", "delete"] as const) {
  test(`cancelling ${operation} immediately before rename preserves the file and cleans staging`, async () => {
    const { store, file } = await fixture();
    const original = { type: "api_key" as const, key: "current" };
    await store.modify("anthropic", async () => original);
    const controller = new AbortController();
    const cancellable = new EncryptedPiCredentialStore({
      filePath: () => file,
      cipher: cipher(),
      beforeWritePublish: () => controller.abort(),
    });
    await assert.rejects(
      operation === "modify"
        ? cancellable.modify("anthropic", async () => ({ type: "api_key", key: "cancelled" }), {
            signal: controller.signal,
          })
        : cancellable.delete("anthropic", { signal: controller.signal }),
      { name: "AbortError" },
    );
    await store.modify("anthropic", async () => undefined); // Drain cleanup under the shared lock.
    assert.deepEqual(await store.read("anthropic"), original);
    assert.deepEqual(await fs.readdir(path.dirname(file)), [path.basename(file)]);
  });
}

test("Azure identity migration durably moves ciphertext and survives restart and logout", async () => {
  const { store, makeStore, file } = await fixture();
  await store.modify("azure-openai-responses", async () => ({
    type: "api_key",
    key: "azure-secret",
    env: { AZURE_OPENAI_BASE_URL: "https://deployment.example" },
  }));
  const before = JSON.parse(await fs.readFile(file, "utf8"));
  assert.deepEqual(await store.read("azure"), {
    type: "api_key",
    key: "azure-secret",
    env: { AZURE_OPENAI_BASE_URL: "https://deployment.example" },
  });
  const after = JSON.parse(await fs.readFile(file, "utf8"));
  assert.deepEqual(after.entries.azure, before.entries["azure-openai-responses"]);
  assert.equal(after.entries["azure-openai-responses"], undefined);
  assert.deepEqual(await makeStore().list(), [{ providerId: "azure", type: "api_key" }]);
  await makeStore().delete("azure");
  assert.equal(await makeStore().read("azure"), undefined);
});

test("Azure collision preserves the current credential and encrypted recovery data", async () => {
  const { store, makeStore, file } = await fixture();
  await store.modify("azure", async () => oauth("current"));
  await store.modify("azure-openai-responses", async () => oauth("previous"));
  const legacy = JSON.parse(await fs.readFile(file, "utf8")).entries["azure-openai-responses"];
  assert.deepEqual(await makeStore().read("azure"), oauth("current"));
  assert.deepEqual(JSON.parse(await fs.readFile(file, "utf8")).retiredAzureCredential, legacy);
  await makeStore().modify("other-provider", async () => oauth("other"));
  assert.deepEqual(JSON.parse(await fs.readFile(file, "utf8")).retiredAzureCredential, legacy);
  await makeStore().delete("azure");
  assert.equal(
    await makeStore().read("azure"),
    undefined,
    "logout must not resurrect the retired credential",
  );
  assert.deepEqual(await makeStore().list(), [{ providerId: "other-provider", type: "oauth" }]);
});

test("Pi persists a rotated OAuth credential even when the requesting turn is cancelled", async () => {
  const { createModels } = await import("@earendil-works/pi-ai");
  const { builtinProviders } = await import("@earendil-works/pi-ai/providers/all");
  const { store, makeStore } = await fixture();
  const models = createModels({ credentials: store });
  let begin!: () => void;
  const started = new Promise<void>((resolve) => {
    begin = resolve;
  });
  let finish!: () => void;
  const released = new Promise<void>((resolve) => {
    finish = resolve;
  });
  const base = builtinProviders().find((provider) => provider.id === "openai-codex")!;
  models.setProvider({
    ...base,
    auth: {
      oauth: {
        name: "Fixture",
        login: async () => oauth("unused"),
        refresh: async () => {
          begin();
          await released;
          return oauth("rotated-after-cancel");
        },
        toAuth: async (credential) => ({ apiKey: credential.access }),
      },
    },
  });
  await store.modify(base.id, async () => ({ ...oauth("expired"), expires: 0 }));
  const controller = new AbortController();
  const pending = models.getAuth(base.id, { signal: controller.signal });
  const rejected = assert.rejects(pending, /abort/i);
  await started;
  controller.abort();
  finish();
  await rejected;
  // Join the credential queue before simulating a new process reading disk.
  await store.modify(base.id, async () => undefined);
  assert.deepEqual(await makeStore().read(base.id), oauth("rotated-after-cancel"));
});

test("a Pi OAuth refresh publishes as the same grant, so a running Bot lease survives it", async () => {
  const { createModels } = await import("@earendil-works/pi-ai");
  const { builtinProviders } = await import("@earendil-works/pi-ai/providers/all");
  const { file } = await fixture();
  const changes: boolean[] = [];
  const leases = new BotRuntimeInventoryLeaseRegistry();
  // Production wiring: only a grant change fences Bot runtime authority.
  const fence = ({ grantChanged }: PiCredentialWriteChange) => {
    changes.push(grantChanged);
    if (grantChanged) leases.invalidate("provider_credential");
  };
  const store = new EncryptedPiCredentialStore({
    filePath: () => file,
    cipher: cipher(),
    beforeWritePublish: fence,
  });
  const base = builtinProviders().find((provider) => provider.id === "openai-codex")!;
  const models = createModels({ credentials: store });
  models.setProvider({
    ...base,
    auth: {
      oauth: {
        name: "Fixture",
        login: async () => oauth("unused"),
        refresh: async (current) => ({
          ...oauth("refreshed", "rotated-refresh"),
          accountId: current.accountId,
        }),
        toAuth: async (credential) => ({ apiKey: credential.access }),
      },
    },
  });

  await store.modify(base.id, async () => ({ ...oauth("expired"), expires: 0 }));
  assert.deepEqual(changes, [true], "signing in is a grant change");

  const turn = leases.acquire();
  await models.getAuth(base.id);
  const refreshed = await store.read(base.id);
  assert.equal(refreshed?.type === "oauth" ? refreshed.access : undefined, "refreshed");
  assert.deepEqual(changes, [true, false]);
  assert.doesNotThrow(() => turn.assertCurrent());

  await store.modify(base.id, async () => ({ ...oauth("other"), accountId: "account-other" }));
  await store.delete(base.id);
  assert.deepEqual(changes, [true, false, true, true]);
  assert.throws(() => turn.assertCurrent());
});

test("an explicit sign-in to a token-only OAuth account is a new grant, and refreshes keep it", async () => {
  const { file } = await fixture();
  const changes: boolean[] = [];
  const store = new EncryptedPiCredentialStore({
    filePath: () => file,
    cipher: cipher(),
    beforeWritePublish: ({ grantChanged }: PiCredentialWriteChange) => changes.push(grantChanged),
  });
  const signature = async () =>
    JSON.stringify(piCredentialGrantIdentity((await store.read("anthropic"))!));
  // Token-only credentials (no account field), as Anthropic returns them.
  await store.modify("anthropic", async () => piCredentialWithFreshGrant(oauth("account-a")));
  const accountA = await signature();

  // Pi rebuilds the credential on refresh and drops fields it does not know.
  await store.modify("anthropic", async () => oauth("refreshed-a", "rotated-a"));
  assert.equal(await signature(), accountA);

  await store.modify("anthropic", async () => piCredentialWithFreshGrant(oauth("account-b")));
  assert.notEqual(await signature(), accountA);
  assert.deepEqual(changes, [true, false, true]);
});

test("writing an aiden-internal slot keeps running Bot turns, while a provider key change fences them", async () => {
  const { file } = await fixture();
  const leases = new BotRuntimeInventoryLeaseRegistry();
  const fence = (change: PiCredentialWriteChange) => {
    if (piCredentialChangeFencesBotAuthority(change)) leases.invalidate("provider_credential");
  };
  const store = new EncryptedPiCredentialStore({
    filePath: () => file,
    cipher: cipher(),
    beforeWritePublish: fence,
    afterWritePublish: fence,
  });

  const turn = leases.acquire();
  await store.modify("aiden-internal:image-gen:fal", async () => ({
    type: "api_key",
    key: "fal-image-key",
  }));
  await store.modify("aiden-internal:image-gen:fal", async () => ({
    type: "api_key",
    key: "fal-image-key-2",
  }));
  await store.delete("aiden-internal:image-gen:fal");
  assert.doesNotThrow(() => turn.assertCurrent());

  await store.modify("openrouter", async () => ({ type: "api_key", key: "sk-or-chat-key" }));
  assert.throws(() => turn.assertCurrent());

  const next = leases.acquire();
  await store.delete("openrouter");
  assert.throws(() => next.assertCurrent());
});

test("stat-stamped decrypt cache reuses decrypted entries, isolates mutations, and invalidates on writes or clearCache", async () => {
  let decryptCalls = 0;
  let available = true;
  const base = cipher();
  const { store, makeStore } = await fixture({
    isEncryptionAvailable: () => available,
    decryptString: async (value) => {
      decryptCalls += 1;
      return base.decryptString(value);
    },
  });

  await store.modify("openai-codex", async () => oauth("access-1"));
  decryptCalls = 0;

  // list() must read metadata without decrypting.
  assert.deepEqual(await store.list(), [{ providerId: "openai-codex", type: "oauth" }]);
  assert.equal(decryptCalls, 0);

  // First read decrypts once; repeated reads hit cache without decrypting again.
  const first = await store.read("openai-codex");
  assert.equal(decryptCalls, 1);
  if (first?.type === "oauth") {
    first.access = "mutated-by-caller";
  }
  const second = await store.read("openai-codex");
  assert.equal(decryptCalls, 1);
  assert.equal(second?.type, "oauth");
  if (second?.type === "oauth") {
    assert.equal(second.access, "access-1");
  }

  // Unavailable secure storage still fails closed even on a warm cache.
  available = false;
  await assert.rejects(store.read("openai-codex"), /Secure storage is unavailable/);
  available = true;

  // clearCache() forces a fresh decrypt on next read.
  store.clearCache();
  assert.deepEqual(await store.read("openai-codex"), oauth("access-1"));
  assert.equal(decryptCalls, 2);

  // Another store instance replacing the file changes the stat stamp and invalidates cache.
  await makeStore().modify("openai-codex", async () => oauth("access-2"));
  assert.equal(decryptCalls, 3); // makeStore().modify called read() on the uncached instance
  const afterExternalWrite = await store.read("openai-codex");
  assert.equal(decryptCalls, 4);
  assert.deepEqual(afterExternalWrite, oauth("access-2"));

  // Delete immediately clears cached entry.
  await store.delete("openai-codex");
  assert.equal(await store.read("openai-codex"), undefined);
});

test("read('azure') and list() avoid duplicate reads when legacy azure-openai-responses is absent", async () => {
  const { store } = await fixture();
  await store.modify("azure", async () => oauth("azure-current"));
  store.clearCache();

  const parseSpy = JSON.parse;
  let parseCount = 0;
  const originalParse = JSON.parse;
  // Count JSON.parse calls only for the outer credential document (version: 1).
  JSON.parse = ((
    text: string,
    reviver?: (this: unknown, key: string, value: unknown) => unknown,
  ) => {
    const parsed = originalParse.call(JSON, text, reviver) as { version?: number } | undefined;
    if (parsed && typeof parsed === "object" && parsed.version === 1) {
      parseCount += 1;
    }
    return parsed;
  }) as typeof JSON.parse;

  try {
    await store.list();
    assert.equal(parseCount, 1);
    await store.read("azure");
    assert.equal(parseCount, 1);
  } finally {
    JSON.parse = parseSpy;
  }
});
