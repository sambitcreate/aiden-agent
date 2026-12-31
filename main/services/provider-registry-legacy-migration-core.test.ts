import assert from "node:assert/strict";
import test from "node:test";
import type { Credential } from "@earendil-works/pi-ai";
import {
  deleteLegacyApiKeysForPiProvider,
  migrateLegacyApiKeysToPi,
} from "./provider-registry-legacy-migration-core.js";

/** Durable stores shared across simulated launches; each launch builds fresh dependencies. */
function durableStores(
  legacy: Record<string, string>,
  pi: Record<string, Credential> = {},
  options: { customOwned?: string[] } = {},
) {
  const legacyKeys = new Map(Object.entries(legacy));
  const piCredentials = new Map(Object.entries(pi));
  const signedOut = new Set<string>();
  let failModifyFor: string | undefined;
  const launch = () => ({
    readLegacy: async (id: string) => legacyKeys.get(id) ?? null,
    deleteLegacy: async (id: string) => void legacyKeys.delete(id),
    signedOut: async (id: string) => signedOut.has(id),
    credentials: {
      read: async (id: string) => piCredentials.get(id),
      modify: async (
        id: string,
        fn: (current: Credential | undefined) => Promise<Credential | undefined>,
      ) => {
        if (id === failModifyFor) throw new Error("credential store unavailable");
        const next = await fn(piCredentials.get(id));
        if (next) piCredentials.set(id, next);
        return next;
      },
    },
  });
  /** What the provider logout path does: drop Pi's credential and its pre-Pi record. */
  const logout = async (piId: string) => {
    piCredentials.delete(piId);
    await deleteLegacyApiKeysForPiProvider(piId, {
      // An alias can map the legacy id to a custom endpoint, whose only recovery key it then is.
      ownedByBuiltin: async (id) => !(options.customOwned ?? []).includes(id),
      deleteLegacy: launch().deleteLegacy,
      markSignedOut: async (id) => void signedOut.add(id),
    });
  };
  return {
    legacyKeys,
    piCredentials,
    signedOut,
    launch,
    logout,
    failModify: (id: string) => {
      failModifyFor = id;
    },
  };
}

test("a provider logged out after migration stays logged out on the next launch", async () => {
  const stores = durableStores({ openai: " sk-openai ", moonshot: "sk-moonshot" });

  await migrateLegacyApiKeysToPi(stores.launch());
  assert.deepEqual(stores.piCredentials.get("openai"), { type: "api_key", key: "sk-openai" });
  assert.deepEqual(stores.piCredentials.get("moonshotai"), { type: "api_key", key: "sk-moonshot" });
  assert.deepEqual([...stores.legacyKeys.keys()], [], "migration moves the legacy records");

  await stores.logout("openai");
  await migrateLegacyApiKeysToPi(stores.launch());

  assert.equal(stores.piCredentials.has("openai"), false);
  assert.deepEqual(stores.piCredentials.get("moonshotai"), { type: "api_key", key: "sk-moonshot" });
});

test("logging out removes a renamed provider's pre-Pi record before it is migrated", async () => {
  // A copy left by an earlier build: Pi already holds the key and the legacy record survived.
  const stores = durableStores(
    { moonshot: "sk-moonshot", deepseek: "sk-deepseek" },
    { moonshotai: { type: "api_key", key: "sk-moonshot" } },
  );

  await stores.logout("moonshotai");
  await migrateLegacyApiKeysToPi(stores.launch());

  assert.equal(stores.piCredentials.has("moonshotai"), false);
  assert.equal(stores.legacyKeys.has("moonshot"), false);
  assert.deepEqual(stores.piCredentials.get("deepseek"), { type: "api_key", key: "sk-deepseek" });
});

test("logout keeps a legacy key a custom alias owns, and the next launch still does not import it", async () => {
  // `openai` is aliased to custom:openai-legacy with migration deferred: its legacy record is that endpoint's key.
  const stores = durableStores(
    { openai: "sk-custom-endpoint" },
    { openai: { type: "api_key", key: "sk-builtin" } },
    { customOwned: ["openai"] },
  );

  await stores.logout("openai");
  assert.equal(
    stores.legacyKeys.get("openai"),
    "sk-custom-endpoint",
    "the custom endpoint's key survives",
  );

  await migrateLegacyApiKeysToPi(stores.launch());
  assert.equal(
    stores.piCredentials.has("openai"),
    false,
    "the signed-out built-in stays signed out",
  );
  assert.equal(stores.legacyKeys.get("openai"), "sk-custom-endpoint");
});

test("an unreadable sign-out marker skips the import this run instead of resurrecting the key", async () => {
  const stores = durableStores({ openai: "sk-custom-endpoint" }, {}, { customOwned: ["openai"] });
  await stores.logout("openai");
  let failures = 1;
  const launch = stores.launch();
  await migrateLegacyApiKeysToPi({
    ...launch,
    // One launch cannot decrypt the marker.
    signedOut: async (id) => {
      if (failures-- > 0) throw new Error("decryption failed");
      return launch.signedOut(id);
    },
  });
  assert.equal(stores.piCredentials.has("openai"), false, "an unreadable marker fails closed");
  assert.equal(stores.legacyKeys.get("openai"), "sk-custom-endpoint");

  await migrateLegacyApiKeysToPi(stores.launch());
  assert.equal(stores.piCredentials.has("openai"), false, "the marker still holds once it reads");
});

test("a current Pi credential wins over the legacy record", async () => {
  const oauth = { type: "oauth", access: "a", refresh: "r", expires: 1 } as unknown as Credential;
  const stores = durableStores({ anthropic: "sk-stale" }, { anthropic: oauth });

  await migrateLegacyApiKeysToPi(stores.launch());

  assert.equal(stores.piCredentials.get("anthropic"), oauth);
});

test("a failed Pi write keeps the legacy record so the key is not lost", async () => {
  const stores = durableStores({ google: "sk-google" });
  stores.failModify("google");

  await assert.rejects(migrateLegacyApiKeysToPi(stores.launch()), /credential store unavailable/);

  assert.equal(stores.legacyKeys.get("google"), "sk-google");
  assert.equal(stores.piCredentials.has("google"), false);
});

test("uses metadata listing to avoid decrypting existing Pi credentials and reports incomplete when secrets fail", async () => {
  const stores = durableStores(
    { openai: "sk-stale" },
    { openai: { type: "api_key", key: "sk-current" } },
  );
  let readCalls = 0;
  let listCalls = 0;
  const launch = stores.launch();

  const clean = await migrateLegacyApiKeysToPi({
    ...launch,
    hasLegacy: async (id) => stores.legacyKeys.has(id),
    credentials: {
      list: async () => {
        listCalls += 1;
        return [...stores.piCredentials.entries()].map(([providerId, cred]) => ({
          providerId,
          type: cred.type,
        }));
      },
      read: async (id) => {
        readCalls += 1;
        return launch.credentials.read(id);
      },
      modify: launch.credentials.modify,
    },
  });
  assert.equal(clean.complete, true);
  assert.equal(listCalls, 1);
  assert.equal(readCalls, 0);

  // When a legacy secret entry exists on disk yet decrypt/read returns null, complete stays false.
  const locked = await migrateLegacyApiKeysToPi({
    ...launch,
    readLegacy: async () => null,
    hasLegacy: async (id) => id === "anthropic",
  });
  assert.equal(locked.complete, false);
});
