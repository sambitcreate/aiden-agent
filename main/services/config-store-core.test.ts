// Routing tests for the split config store: every configStore method must land
// in the right file, and seeding must run the two migrations in the right order.

import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import * as fs from "node:fs/promises";
import * as path from "node:path";
import test from "node:test";
import { createConfigStore, type SecretsPort } from "./config-store-core.js";
import {
  LEGACY_CONFIG_ARCHIVE_SUFFIX,
  LOCAL_CONFIG_FILENAME,
  PORTABLE_CONFIG_FILENAME,
  PROVIDER_MODEL_CACHE_FILENAME,
  SETTINGS_FILENAME,
  createPortableConfigStores,
  isProviderAliasMap,
  splitStoredProvider,
} from "./portable-config-core.js";
import { withoutWorkspaceDisabledMcpServers } from "./workspace-capabilities.js";
import { freshWebSearchSettings } from "./web-search-provider-registry-core.js";
import { defaultWebFetchSettings } from "../../renderer/shared/web-fetch-settings.js";
import { effectiveApprovalMode } from "../../renderer/shared/approval-mode.js";
import type { AssistantConfig, StoredProvider, Workspace } from "./types.js";
import { temporaryDirectory } from "../shared/temp-dir-test-support.js";

function expectedWebSearchSettings(enabled: boolean) {
  return { ...freshWebSearchSettings(), enabled };
}

function fakeSecrets(initial: Record<string, unknown> = {}) {
  const keys = { ...initial };
  let migrateCalls = 0;
  const bindingId = (id: string) => `__test_binding__:${id}`;
  const port: SecretsPort = {
    async hasKey(id) {
      return Boolean(keys[id]);
    },
    async getProviderKey(id, binding) {
      return keys[bindingId(id)] === binding && typeof keys[id] === "string"
        ? (keys[id] as string)
        : null;
    },
    async deleteKey(id) {
      delete keys[id];
      delete keys[bindingId(id)];
    },
    async deleteProviderKeyWithQuarantine(id) {
      delete keys[id];
      delete keys[bindingId(id)];
    },
    async migrateKeys(migrate) {
      migrateCalls += 1;
      migrate(keys);
    },
    async migrateProviderKeysWithBindings(migrations) {
      const byTarget = new Map<string, { binding: string; sources: string[] }>();
      for (const migration of migrations) {
        const target = byTarget.get(migration.providerId);
        if (target && target.binding !== migration.binding) return false;
        if (target) target.sources.push(migration.legacyProviderId);
        else {
          byTarget.set(migration.providerId, {
            binding: migration.binding,
            sources: [migration.legacyProviderId],
          });
        }
      }
      const pending: Array<{ source: string; id: string; binding: string }> = [];
      for (const [id, target] of byTarget) {
        const present = target.sources.filter((source) =>
          Object.prototype.hasOwnProperty.call(keys, source),
        );
        if (present.length > 1) return false;
        if (present.length === 1) {
          if (
            typeof keys[present[0]] !== "string" ||
            Object.prototype.hasOwnProperty.call(keys, id) ||
            Object.prototype.hasOwnProperty.call(keys, bindingId(id))
          ) {
            return false;
          }
          pending.push({ source: present[0], id, binding: target.binding });
          continue;
        }
        const hasKey = Object.prototype.hasOwnProperty.call(keys, id);
        const hasBinding = Object.prototype.hasOwnProperty.call(keys, bindingId(id));
        if (!hasKey && !hasBinding) continue;
        if (typeof keys[id] !== "string" || keys[bindingId(id)] !== target.binding) return false;
      }
      for (const migration of pending) {
        keys[migration.id] = keys[migration.source];
        keys[bindingId(migration.id)] = migration.binding;
        delete keys[migration.source];
      }
      return true;
    },
  };
  return {
    port,
    keys,
    get migrateCalls() {
      return migrateCalls;
    },
  };
}

async function harness(t: test.TestContext, legacy?: unknown) {
  const base = await temporaryDirectory(t, "aiden-config-store-");
  const portableRoot = path.join(base, "dot-aiden");
  const localRoot = path.join(base, "userData");
  await fs.mkdir(localRoot, { recursive: true });
  if (legacy !== undefined) {
    await fs.writeFile(
      path.join(localRoot, LOCAL_CONFIG_FILENAME),
      JSON.stringify(legacy, null, 2),
      "utf-8",
    );
  }
  const stores = createPortableConfigStores(
    () => portableRoot,
    () => localRoot,
  );
  const secrets = fakeSecrets();
  return {
    store: createConfigStore(stores, secrets.port),
    stores,
    secrets,
    portableFile: path.join(portableRoot, PORTABLE_CONFIG_FILENAME),
    localFile: path.join(localRoot, LOCAL_CONFIG_FILENAME),
    settingsFile: path.join(localRoot, SETTINGS_FILENAME),
    cacheFile: path.join(localRoot, PROVIDER_MODEL_CACHE_FILENAME),
  };
}

// A profile an older Aiden already used starts in Ask, never Auto (plan §7);
// the seed records that once so a later start never re-decides it.
const UPGRADED_APPROVAL_MODE = { approvalMode: "ask", approvalModeOrigin: "upgrade" } as const;
// A new profile records only that it started fresh; its mode stays unset.
const FRESH_APPROVAL_MODE = { approvalModeOrigin: "fresh" } as const;

async function readJson<T>(file: string): Promise<T> {
  return JSON.parse(await fs.readFile(file, "utf-8")) as T;
}

// Already in the Aiden-reserved namespace, so the Pi migration leaves it alone.
const provider: StoredProvider = {
  id: "custom:lmstudio",
  kind: "openai",
  label: "LM Studio",
  baseUrl: "http://localhost:1234/v1",
  models: ["qwen3-8b"],
  modelMetadata: { "qwen3-8b": { source: "lmstudio" } },
  needsKey: false,
  deployment: "local",
};

const assistantConfig: AssistantConfig = {
  enabled: false,
  hotkeyEnabled: true,
  hotkeyAccelerator: "Command+Shift+J",
  watchUncommitted: true,
  watchUntouchedProjects: true,
  watchConfigChanges: true,
  pollIntervalMinutes: 30,
  untouchedThresholdDays: 14,
  quietHoursEnabled: false,
  quietHoursStart: "22:00",
  quietHoursEnd: "08:00",
  maxNudgesPerDay: 5,
  urgencyThreshold: 7,
  settingsPermission: "ask",
};

// ── Provider routing ─────────────────────────────────────────────────────────

test("a saved provider splits across the portable file and the local cache", async (t) => {
  const h = await harness(t);
  const saved = await h.store.saveProvider(provider);

  assert.equal(saved.id, provider.id);
  assert.deepEqual(saved.models, provider.models, "the caller still sees one whole provider");

  const portable = await readJson<{ providers: Record<string, unknown>[] }>(h.portableFile);
  assert.equal("models" in portable.providers[0], false);
  assert.equal("modelMetadata" in portable.providers[0], false);
  assert.equal(portable.providers[0].baseUrl, provider.baseUrl);

  const cache = await readJson<{ byProvider: Record<string, unknown> }>(h.cacheFile);
  assert.deepEqual(cache.byProvider[provider.id], {
    models: provider.models,
    modelMetadata: provider.modelMetadata,
  });
});

test("listProviders recombines intent with this machine's cache", async (t) => {
  const h = await harness(t);
  await h.store.saveProvider(provider);

  const [listed] = await h.store.listProviders();
  assert.deepEqual(listed.models, provider.models);
  assert.deepEqual(listed.modelMetadata, provider.modelMetadata);
  assert.equal(listed.hasKey, false);
  assert.equal(await h.store.providerLegacyCredentialMigrationReady(), true);
  assert.equal(
    await h.store.legacyProviderKeyOwnedByBuiltin("openai"),
    true,
    "no alias claims the legacy id",
  );
  assert.equal(h.secrets.migrateCalls, 1);
});

test("getProvider recombines intent with this machine's cache", async (t) => {
  const h = await harness(t);
  await h.store.saveProvider(provider);

  assert.deepEqual(await h.store.getProvider(provider.id), provider);
  assert.equal(await h.store.getProvider("nope"), undefined);
});

test("listStoredProviders returns composed providers without consulting the keychain", async (t) => {
  const h = await harness(t);
  await h.store.saveProvider(provider);
  h.secrets.keys[provider.id] = "ciphertext";
  await h.store.listProviders(); // settle seeding and secret migration first
  let keychainReads = 0;
  const { hasKey, getProviderKey } = h.secrets.port;
  h.secrets.port.hasKey = async (id) => {
    keychainReads += 1;
    return hasKey(id);
  };
  h.secrets.port.getProviderKey = async (id, binding) => {
    keychainReads += 1;
    return getProviderKey!(id, binding);
  };

  assert.deepEqual(await h.store.listStoredProviders(), [provider]);
  assert.equal(keychainReads, 0);
  await h.store.listProviders();
  assert.ok(keychainReads > 0, "the full listing still reports key presence");
});

// A provider carried to a new machine has intent but no cache and no key. It must
// still list, with an empty model list, rather than break the picker.
test("a provider with no local cache lists with an empty model list", async (t) => {
  const h = await harness(t);
  await h.store.saveProvider(provider);
  await h.stores.modelCache.save({ byProvider: {} });

  const [listed] = await h.store.listProviders();
  assert.deepEqual(listed.models, []);
  assert.equal(listed.baseUrl, provider.baseUrl);
  assert.equal(listed.hasKey, false);
});

test("an upsert that omits modelMetadata keeps what is already cached", async (t) => {
  const h = await harness(t);
  await h.store.saveProvider(provider);
  const { modelMetadata: _dropped, ...withoutMetadata } = provider;

  const saved = await h.store.saveProvider({ ...withoutMetadata, label: "Renamed" });
  assert.equal(saved.label, "Renamed");
  assert.deepEqual(saved.modelMetadata, provider.modelMetadata, "cache is retained, not blanked");
});

test("removing a provider clears its cache entry and its key", async (t) => {
  const h = await harness(t);
  await h.store.saveProvider(provider);
  h.secrets.keys[provider.id] = "ciphertext";

  await h.store.removeProvider(provider.id);

  assert.deepEqual(await h.store.listProviders(), []);
  const cache = await readJson<{ byProvider: Record<string, unknown> }>(h.cacheFile);
  assert.deepEqual(cache.byProvider, {}, "no orphan cache under an ID nothing references");
  assert.equal(h.secrets.keys[provider.id], undefined);
});

test("model visibility updates are atomic and provider-scoped", async (t) => {
  const h = await harness(t);
  await Promise.all([
    h.store.setModelVisibility("google", "gemini-pro", true),
    h.store.setModelVisibility("anthropic", "claude-sonnet", true),
    h.store.setModelVisibility("google", "gemini-flash", true),
  ]);

  assert.deepEqual((await h.store.getSettings()).hiddenModelsByProvider, {
    anthropic: { defaultVisibility: "shown", exceptions: ["claude-sonnet"] },
    google: { defaultVisibility: "shown", exceptions: ["gemini-flash", "gemini-pro"] },
  });

  await h.store.setModelVisibility("google", "gemini-pro", false);
  assert.deepEqual((await h.store.getSettings()).hiddenModelsByProvider, {
    anthropic: { defaultVisibility: "shown", exceptions: ["claude-sonnet"] },
    google: { defaultVisibility: "shown", exceptions: ["gemini-flash"] },
  });
  await h.store.showAllProviderModels("google");
  assert.deepEqual((await h.store.getSettings()).hiddenModelsByProvider, {
    anthropic: { defaultVisibility: "shown", exceptions: ["claude-sonnet"] },
  });

  await h.store.hideAllProviderModels("google", ["gemini-pro", "gemini-flash"]);
  assert.deepEqual((await h.store.getSettings()).hiddenModelsByProvider?.google, {
    defaultVisibility: "shown",
    exceptions: ["gemini-flash", "gemini-pro"],
  });
  await h.store.setModelVisibility("google", "gemini-pro", false);
  assert.deepEqual((await h.store.getSettings()).hiddenModelsByProvider?.google, {
    defaultVisibility: "shown",
    exceptions: ["gemini-flash"],
  });
  assert.equal(await h.store.hidesFutureModels(), false);
});

test("Gemini voice setup atomically selects voice and gates every Google chat model", async (t) => {
  const h = await harness(t);
  await h.store.setModelVisibility("google", "gemini-private", true);
  await h.store.setModelVisibility("anthropic", "claude-private", true);

  const voiceOnly = await h.store.setGeminiVoiceSetup(
    "transcription_only",
    "gemini-3.5-transcribe-live",
  );
  assert.equal(voiceOnly.voiceProvider, "gemini");
  assert.equal(voiceOnly.voiceModel, "gemini-3.5-transcribe-live");
  assert.equal(voiceOnly.geminiUsageScope, "transcription_only");
  assert.deepEqual(voiceOnly.hiddenModelsByProvider, {
    anthropic: { defaultVisibility: "shown", exceptions: ["claude-private"] },
    google: {
      defaultVisibility: "shown",
      exceptions: ["gemini-private"],
      policyHidden: true,
    },
  });

  await h.store.setModelVisibility("google", "future-gemini", false);
  await h.store.showAllProviderModels("google");
  assert.deepEqual((await h.store.getSettings()).hiddenModelsByProvider?.google, {
    defaultVisibility: "shown",
    exceptions: ["gemini-private"],
    policyHidden: true,
  });

  const full = await h.store.setGeminiVoiceSetup(
    "models_and_transcription",
    "gemini-3.5-transcribe",
  );
  assert.equal(full.geminiUsageScope, "models_and_transcription");
  assert.deepEqual(full.hiddenModelsByProvider, {
    anthropic: { defaultVisibility: "shown", exceptions: ["claude-private"] },
    google: { defaultVisibility: "shown", exceptions: ["gemini-private"] },
  });
});

test("Gemini usage scope gates Google models without changing local or OpenAI voice", async (t) => {
  const h = await harness(t);

  await h.store.setSettings({
    voiceProvider: "local",
    voiceModel: "local-voice-selection",
  });
  const local = await h.store.setGeminiUsageScope("transcription_only");
  assert.equal(local.voiceProvider, "local");
  assert.equal(local.voiceModel, "local-voice-selection");
  assert.equal(local.geminiUsageScope, "transcription_only");
  assert.deepEqual(local.hiddenModelsByProvider?.google, {
    defaultVisibility: "shown",
    exceptions: [],
    policyHidden: true,
  });

  await h.store.setSettings({
    voiceProvider: "openai",
    voiceModel: "gpt-4o-mini-transcribe",
  });
  const openai = await h.store.setGeminiUsageScope("models_and_transcription");
  assert.equal(openai.voiceProvider, "openai");
  assert.equal(openai.voiceModel, "gpt-4o-mini-transcribe");
  assert.equal(openai.geminiUsageScope, "models_and_transcription");
  assert.equal(openai.hiddenModelsByProvider?.google, undefined);
});

test("Gemini usage scope repairs divergent imported Google policy state", async (t) => {
  const full = await harness(t);
  await fs.writeFile(
    full.settingsFile,
    JSON.stringify({
      settings: {
        geminiUsageScope: "models_and_transcription",
        hiddenModelsByProvider: { google: ["*", "gemini-private"] },
      },
    }),
    "utf-8",
  );

  assert.deepEqual((await full.store.getSettings()).hiddenModelsByProvider?.google, {
    defaultVisibility: "shown",
    exceptions: ["gemini-private"],
  });
  await full.store.setSettings({ profileName: "Repaired" });
  assert.deepEqual(
    (await readJson<{ settings: { hiddenModelsByProvider?: unknown } }>(full.settingsFile)).settings
      .hiddenModelsByProvider,
    { google: { defaultVisibility: "shown", exceptions: ["gemini-private"] } },
  );

  const transcriptionOnly = await harness(t);
  await fs.writeFile(
    transcriptionOnly.settingsFile,
    JSON.stringify({
      settings: {
        geminiUsageScope: "transcription_only",
        hiddenModelsByProvider: {
          google: { defaultVisibility: "shown", exceptions: ["gemini-private"] },
        },
      },
    }),
    "utf-8",
  );
  assert.deepEqual((await transcriptionOnly.store.getSettings()).hiddenModelsByProvider?.google, {
    defaultVisibility: "shown",
    exceptions: ["gemini-private"],
    policyHidden: true,
  });
});

test("removing a provider clears its model visibility preferences", async (t) => {
  const h = await harness(t);
  await h.store.saveProvider(provider);
  await h.store.setModelVisibility(provider.id, provider.models[0], true);
  await h.store.setModelVisibility("other", "other-model", true);

  await h.store.removeProvider(provider.id);

  assert.deepEqual((await h.store.getSettings()).hiddenModelsByProvider, {
    other: { defaultVisibility: "shown", exceptions: ["other-model"] },
  });
});

test("removing a provider drops its pins and recent models", async (t) => {
  const h = await harness(t);
  await h.store.saveProvider(provider);
  await h.store.setSettings({
    pinnedModels: [`${provider.id}::qwen3-8b`, "openai::gpt"],
    recentModels: ["openai::gpt", `${provider.id}::qwen3-8b`, "google::gemini"],
  });

  await h.store.removeProvider(provider.id);

  const settings = await createConfigStore(h.stores, h.secrets.port).getSettings();
  assert.deepEqual(settings.pinnedModels, ["openai::gpt"]);
  assert.deepEqual(settings.recentModels, ["openai::gpt", "google::gemini"]);
});

const sliderStops = (providerId: string) => [
  { id: "stop_fast", label: "Fast" },
  {
    id: "stop_mid",
    label: "Balanced",
    providerId,
    model: "qwen3-8b",
    thinkingLevel: "medium" as const,
  },
  {
    id: "stop_smart",
    label: "Smart",
    providerId: "openai",
    model: "gpt",
    thinkingLevel: "high" as const,
  },
];
const sliderFor = (providerId: string) => ({
  version: 1 as const,
  stops: sliderStops(providerId),
  homeStopId: "stop_mid",
});

test("the Agent Slider lives only in the portable config and reads back through settings", async (t) => {
  const h = await harness(t);
  await h.store.saveProvider(provider);
  await h.store.setSettings({
    lastProviderId: provider.id,
    lastModel: "qwen3-8b",
    lastThinkingLevel: "high",
  });

  const returned = await h.store.setAgentSlider(sliderFor(provider.id));

  assert.deepEqual(returned.agentSlider, sliderFor(provider.id));
  assert.equal(returned.lastThinkingLevel, "high", "the slider write keeps machine-local settings");
  assert.deepEqual(
    (await readJson<{ agentSlider?: unknown }>(h.portableFile)).agentSlider,
    sliderFor(provider.id),
  );
  const local = await readJson<{ settings: Record<string, unknown> }>(h.settingsFile);
  assert.equal("agentSlider" in local.settings, false, "settings.json never holds the slider");
  assert.equal(local.settings.lastThinkingLevel, "high", "the new-chat level stays machine-local");
  assert.equal((await fs.readFile(h.portableFile, "utf-8")).includes("lastThinkingLevel"), false);

  // Copying ~/.aiden to a new machine: a fresh store over a fresh local root reads it.
  const elsewhere = createConfigStore(
    createPortableConfigStores(
      () => path.dirname(h.portableFile),
      () => path.join(path.dirname(h.settingsFile), "..", "other-machine"),
    ),
    fakeSecrets().port,
  );
  assert.deepEqual((await elsewhere.getSettings()).agentSlider, sliderFor(provider.id));
  assert.equal((await elsewhere.getSettings()).lastThinkingLevel, undefined);

  await h.store.setAgentSlider(null);
  assert.equal((await h.store.getSettings()).agentSlider, undefined);
  assert.equal("agentSlider" in (await readJson<Record<string, unknown>>(h.portableFile)), false);
});

test("the Agent Slider never goes through the settings patch, and bad sliders are refused", async (t) => {
  const h = await harness(t);
  await h.store.saveProvider(provider);
  await assert.rejects(
    h.store.setSettings({ agentSlider: sliderFor(provider.id) } as never),
    /its own settings call/u,
  );
  await assert.rejects(
    h.store.setAgentSlider({
      ...sliderFor(provider.id),
      stops: sliderStops(provider.id).slice(0, 2),
    }),
    /3 to 7 stops/u,
  );
  assert.equal((await h.store.getSettings()).agentSlider, undefined);
  assert.equal("agentSlider" in (await readJson<Record<string, unknown>>(h.portableFile)), false);
});

test("an external edit of config.json changes the slider and a stray settings.json copy never shadows it", async (t) => {
  const h = await harness(t);
  await h.store.saveProvider(provider);
  await h.store.setSettings({ lastProviderId: provider.id, lastModel: "qwen3-8b" });
  await h.store.setAgentSlider(sliderFor(provider.id));

  // A stray slider hand-written into the machine-local file.
  const local = await readJson<{ settings: Record<string, unknown> }>(h.settingsFile);
  await fs.writeFile(
    h.settingsFile,
    JSON.stringify({ ...local, settings: { ...local.settings, agentSlider: sliderFor("stray") } }),
    "utf-8",
  );
  await h.stores.settings.reload();
  // The person edits the portable file by hand: a new home stop and label.
  const portable = await readJson<Record<string, unknown>>(h.portableFile);
  const edited = { ...sliderFor(provider.id), homeStopId: "stop_smart" };
  edited.stops[0]!.label = "Quick";
  await fs.writeFile(
    h.portableFile,
    JSON.stringify({ ...portable, agentSlider: edited }, null, 2),
    "utf-8",
  );
  assert.equal(await h.stores.portable.reload(), true);

  const settings = await h.store.getSettings();
  assert.deepEqual(settings.agentSlider, edited);
  assert.equal(settings.lastModel, "qwen3-8b");
});

test("a malformed hand-edited slider reads as absent and is never rewritten", async (t) => {
  const h = await harness(t);
  await h.store.saveProvider(provider);
  const portable = await readJson<Record<string, unknown>>(h.portableFile);
  const broken = { version: 1, stops: [{ id: "only", label: "One" }], homeStopId: "only" };
  await fs.writeFile(
    h.portableFile,
    JSON.stringify({ ...portable, agentSlider: broken }, null, 2),
    "utf-8",
  );
  await h.stores.portable.reload();
  const before = await fs.readFile(h.portableFile, "utf-8");

  const read = await h.store.getSettings();
  assert.equal(read.agentSlider, undefined);
  assert.equal(
    read.agentSliderUnreadable,
    true,
    "the editor can tell a bad hand edit from no slider",
  );
  assert.equal(
    await fs.readFile(h.portableFile, "utf-8"),
    before,
    "reading does not rewrite the file",
  );
  await h.store.saveProvider({ ...provider, label: "LM Studio 2" });
  assert.deepEqual(
    (await readJson<{ agentSlider?: unknown }>(h.portableFile)).agentSlider,
    broken,
    "an unrelated write keeps the hand edit for the person to fix",
  );
});

test("the first-run seed writes only when config.json holds no slider at all", async (t) => {
  const h = await harness(t);
  await h.store.saveProvider(provider);
  const seed = {
    version: 1 as const,
    stops: [
      { id: "stop_seed_a", label: "Fast" },
      { id: "stop_seed_b", label: "Balanced", providerId: provider.id, model: "qwen3-8b" },
      { id: "stop_seed_c", label: "Smart" },
    ],
    homeStopId: "stop_seed_b",
  };

  // Absent: nothing to report as unreadable.
  assert.equal((await h.store.getSettings()).agentSliderUnreadable, undefined);

  // Absent: the seed is saved and read back.
  const seeded = await h.store.seedAgentSlider(seed);
  assert.deepEqual(seeded.agentSlider, seed);
  assert.deepEqual((await readJson<{ agentSlider?: unknown }>(h.portableFile)).agentSlider, seed);

  // A valid slider is already there: a second seed (another window) changes nothing.
  await h.store.setAgentSlider(sliderFor(provider.id));
  const again = await h.store.seedAgentSlider(seed);
  assert.deepEqual(
    again.agentSlider,
    sliderFor(provider.id),
    "the call still returns the current settings",
  );
  assert.deepEqual(
    (await readJson<{ agentSlider?: unknown }>(h.portableFile)).agentSlider,
    sliderFor(provider.id),
  );

  // A malformed hand edit reads as no slider, but the seed never overwrites it.
  const portable = await readJson<Record<string, unknown>>(h.portableFile);
  const broken = { version: 1, stops: [{ id: "only", label: "One" }], homeStopId: "only" };
  await fs.writeFile(
    h.portableFile,
    JSON.stringify({ ...portable, agentSlider: broken }, null, 2),
    "utf-8",
  );
  await h.stores.portable.reload();
  assert.equal((await h.store.getSettings()).agentSlider, undefined);
  const afterBroken = await h.store.seedAgentSlider(seed);
  assert.equal(afterBroken.agentSlider, undefined);
  assert.deepEqual((await readJson<{ agentSlider?: unknown }>(h.portableFile)).agentSlider, broken);

  // A malformed seed is refused before anything is written.
  await assert.rejects(
    h.store.seedAgentSlider({ ...seed, stops: seed.stops.slice(0, 2) }),
    /3 to 7 stops/u,
  );

  // Replacing it on purpose goes through setAgentSlider, and the flag clears.
  const replaced = await h.store.setAgentSlider(seed);
  assert.deepEqual(replaced.agentSlider, seed);
  assert.equal(replaced.agentSliderUnreadable, undefined);
  assert.deepEqual((await readJson<{ agentSlider?: unknown }>(h.portableFile)).agentSlider, seed);
});

test("removing a provider keeps the slider stops that use it", async (t) => {
  const h = await harness(t);
  await h.store.saveProvider(provider);
  await h.store.setAgentSlider(sliderFor(provider.id));

  await h.store.removeProvider(provider.id);

  assert.deepEqual((await h.store.getSettings()).agentSlider, sliderFor(provider.id));
});

test("slider stops follow a renamed provider in the same portable write, and a new slider resolves aliases", async (t) => {
  const releasedId = "custom:onboarding-lmstudio";
  const h = await harness(t, { workspaces: [], seeded: true, aidenDirMigratedAt: Date.now() });
  await fs.mkdir(path.dirname(h.portableFile), { recursive: true });
  const legacySlider = {
    version: 1,
    stops: [
      ...sliderStops(releasedId),
      { id: "stop_azure", label: "Azure", providerId: "azure-openai-responses", model: "gpt-5" },
    ],
    homeStopId: "stop_mid",
  };
  await fs.writeFile(
    h.portableFile,
    JSON.stringify({
      providers: [
        splitStoredProvider({ ...provider, id: releasedId, defaultModel: "qwen3-8b" }).intent,
      ],
      providerIdAliases: {},
      mcpServers: [],
      skills: [],
      agentSlider: legacySlider,
    }),
    "utf-8",
  );

  const [listed] = await h.store.listProviders();
  assert.equal(listed?.id, provider.id);
  const onDisk = await readJson<{
    providers: Array<{ id: string }>;
    agentSlider: typeof legacySlider;
  }>(h.portableFile);
  assert.deepEqual(
    onDisk.providers.map(({ id }) => id),
    [provider.id],
  );
  assert.deepEqual(
    onDisk.agentSlider.stops.map((stop) => stop.providerId),
    [undefined, provider.id, "openai", "azure"],
  );
  assert.deepEqual((await h.store.getSettings()).agentSlider, onDisk.agentSlider);

  await h.store.setAgentSlider(sliderFor(releasedId));
  assert.equal((await h.store.getSettings()).agentSlider?.stops[1]?.providerId, provider.id);
});

test("a provider rename moves only the provider IDs of a slider this build cannot read", async (t) => {
  const releasedId = "custom:onboarding-lmstudio";
  const h = await harness(t, { workspaces: [], seeded: true, aidenDirMigratedAt: Date.now() });
  await fs.mkdir(path.dirname(h.portableFile), { recursive: true });
  const eight = Array.from({ length: 8 }, (_, index) => ({
    id: `stop_${index}`,
    label: ` Stop ${index} `,
  }));
  const handEdited = {
    version: 1,
    stops: [
      ...eight,
      { id: "stop_lm", label: "LM", providerId: releasedId, model: "qwen3-8b", pinned: true },
    ],
    homeStopId: "stop_0",
    note: "kept for later",
  };
  await fs.writeFile(
    h.portableFile,
    JSON.stringify({
      providers: [
        splitStoredProvider({ ...provider, id: releasedId, defaultModel: "qwen3-8b" }).intent,
      ],
      providerIdAliases: {},
      mcpServers: [],
      skills: [],
      agentSlider: handEdited,
    }),
    "utf-8",
  );

  await h.store.listProviders();
  assert.deepEqual((await readJson<{ agentSlider: unknown }>(h.portableFile)).agentSlider, {
    ...handEdited,
    stops: [...eight, { ...handEdited.stops[8], providerId: provider.id }],
  });
});

test("the new-chat level is cleared when the new-chat model changes without one", async (t) => {
  const h = await harness(t);
  await h.store.saveProvider(provider);
  await h.store.setSettings({
    lastProviderId: provider.id,
    lastModel: "qwen3-8b",
    lastThinkingLevel: "high",
  });
  await h.store.setSettings({ lastProviderId: provider.id, lastModel: "qwen3-8b" });
  assert.equal(
    (await h.store.getSettings()).lastThinkingLevel,
    "high",
    "the same model keeps its level",
  );
  await h.store.setSettings({ lastModel: "other-model" });
  assert.equal(
    (await h.store.getSettings()).lastThinkingLevel,
    undefined,
    "another model starts without one",
  );
  await h.store.setSettings({ lastModel: "qwen3-8b", lastThinkingLevel: "low" });
  assert.equal((await h.store.getSettings()).lastThinkingLevel, "low");
  await h.store.setSettings({ lastThinkingLevel: undefined });
  assert.equal((await h.store.getSettings()).lastThinkingLevel, undefined, "an explicit clear");
  await assert.rejects(
    h.store.setSettings({ lastThinkingLevel: "turbo" as never }),
    /Invalid thinking level/u,
  );
});

test("recent models are machine-local history and never reach the portable config", async (t) => {
  const h = await harness(t);
  await h.store.saveProvider(provider);
  await h.store.setSettings({ recentModels: [`${provider.id}::qwen3-8b`, "openai::gpt"] });

  const portableRaw = await fs.readFile(h.portableFile, "utf-8");
  assert.equal(portableRaw.includes("recentModels"), false);
  assert.equal(portableRaw.includes("openai::gpt"), false);
  const local = await readJson<{ settings: { recentModels?: string[] } }>(h.settingsFile);
  assert.deepEqual(local.settings.recentModels, [`${provider.id}::qwen3-8b`, "openai::gpt"]);
});

test("admitted provider removal finishes cache and visibility cleanup after renderer navigation", async (t) => {
  const h = await harness(t);
  await h.store.saveProvider(provider);
  await h.store.setModelVisibility(provider.id, provider.models[0], true);
  h.secrets.keys[provider.id] = "ciphertext";
  let validityChecks = 0;

  await h.store.removeProvider(provider.id, () => {
    validityChecks += 1;
    return validityChecks <= 5;
  });

  assert.equal(validityChecks, 5);
  assert.deepEqual(await h.store.listProviders(), []);
  assert.equal((await h.store.getSettings()).hiddenModelsByProvider?.[provider.id], undefined);
  assert.equal(h.secrets.keys[provider.id], undefined);
  const cache = await readJson<{ byProvider: Record<string, unknown> }>(h.cacheFile);
  assert.equal(cache.byProvider[provider.id], undefined);
});

// ── Store placement ──────────────────────────────────────────────────────────

test("MCP servers and skills are portable; workspaces and settings are not", async (t) => {
  const h = await harness(t);
  await h.store.saveMcpServer({
    id: "fs",
    name: "Filesystem",
    transport: "stdio",
    command: "mcp-fs",
    enabled: true,
  });
  await h.store.saveSkill({
    id: "s1",
    name: "Summarize",
    description: "d",
    instructions: "i",
    enabled: true,
  });
  const workspace: Workspace = {
    id: "w1",
    name: "Thing",
    permission: "ask",
    folderPath: "/Users/someone/projects/thing",
    createdAt: 1,
    updatedAt: 1,
  };
  await h.store.saveWorkspace(workspace);
  await h.store.setSettings({ exaEnabled: true, showLocalModelReasoning: false });

  const portableRaw = await fs.readFile(h.portableFile, "utf-8");
  assert.match(portableRaw, /mcp-fs/);
  assert.match(portableRaw, /Summarize/);
  assert.equal(portableRaw.includes("/Users/someone/projects/thing"), false);
  assert.equal(portableRaw.includes("exaEnabled"), false);

  const local = await readJson<{ workspaces: Workspace[] }>(h.localFile);
  assert.equal(
    local.workspaces.some((w) => w.id === "w1"),
    true,
  );
  assert.deepEqual((await readJson<{ settings: unknown }>(h.settingsFile)).settings, {
    ...FRESH_APPROVAL_MODE,
    exaEnabled: true,
    showLocalModelReasoning: false,
    webSearch: expectedWebSearchSettings(true),
  });
});

test("a workspace keeps only a literal scratch mark across saves and reloads", async (t) => {
  const h = await harness(t);
  const base = { permission: "ask" as const, createdAt: 1, updatedAt: 1 };
  await h.store.saveWorkspace({
    ...base,
    id: "scratch",
    name: "calm-moon-run",
    folderPath: "/x/aiden/calm-moon-run",
    scratch: true,
  });
  await h.store.saveWorkspace({
    ...base,
    id: "odd",
    name: "Odd",
    scratch: "yes" as unknown as true,
  });
  await h.store.saveWorkspace({ ...base, id: "plain", name: "Plain" });
  const listed = new Map(
    (await h.store.listWorkspaces()).map((workspace) => [workspace.id, workspace]),
  );
  assert.equal(listed.get("scratch")?.scratch, true);
  assert.equal("scratch" in (listed.get("odd") ?? {}), false);
  assert.equal("scratch" in (listed.get("plain") ?? {}), false);
  // Renaming keeps the mark.
  await h.store.saveWorkspace({ ...listed.get("scratch")!, name: "Landing page" });
  assert.equal((await h.store.getWorkspace("scratch"))?.scratch, true);
});

test("workspace skill and connector off-lists survive restarts, and a damaged list never loses the workspace", async (t) => {
  const h = await harness(t);
  const base = { permission: "ask" as const, createdAt: 1, updatedAt: 1 };
  await h.store.saveWorkspace({
    ...base,
    id: "client",
    name: "Client",
    disabledSkills: ["Deploy"],
    disabledMcpServerIds: [" gmail ", "\tgithub"],
  });
  await h.store.saveWorkspace({ ...base, id: "damaged", name: "Damaged" });
  const local = await readJson<{ workspaces: Array<Record<string, unknown>> }>(h.localFile);
  for (const entry of local.workspaces) {
    if (entry.id === "damaged")
      Object.assign(entry, { disabledSkills: "deploy", disabledMcpServerIds: [7, "notion"] });
  }
  await fs.writeFile(h.localFile, JSON.stringify(local), "utf-8");

  const next = createConfigStore(
    createPortableConfigStores(
      () => path.dirname(h.portableFile),
      () => path.dirname(h.localFile),
    ),
    fakeSecrets().port,
  );
  const client = await next.getWorkspace("client");
  assert.deepEqual(client?.disabledSkills, ["deploy"]);
  assert.deepEqual(
    withoutWorkspaceDisabledMcpServers(
      [" gmail ", "gmail", "\tgithub", "github"].map((id) => ({ id })),
      client?.disabledMcpServerIds,
    ).map((server) => server.id),
    ["gmail", "github"],
  );
  const damaged = await next.getWorkspace("damaged");
  assert.equal(damaged?.name, "Damaged");
  assert.equal("disabledSkills" in (damaged ?? {}), false);
  assert.deepEqual(damaged?.disabledMcpServerIds, ["notion"]);

  // Turning everything back on removes the stored list.
  await next.saveWorkspace({ ...client!, disabledSkills: undefined });
  assert.equal("disabledSkills" in ((await next.getWorkspace("client")) ?? {}), false);
});

test("a workspace keeps only a literal No workspace mark across saves and reloads", async (t) => {
  const h = await harness(t);
  const base = { permission: "ask" as const, createdAt: 1, updatedAt: 1 };
  // No workspace chats use the global skills and connectors, so an off-list is never kept for them.
  await h.store.saveWorkspace({
    ...base,
    id: "chat",
    name: "No workspace",
    folderPath: "/x/chats/kind-fern-hike",
    noWorkspace: true,
    disabledSkills: ["deploy"],
    disabledMcpServerIds: ["gmail"],
  });
  await h.store.saveWorkspace({
    ...base,
    id: "odd",
    name: "Odd",
    noWorkspace: 1 as unknown as true,
  });
  const listed = new Map(
    (await h.store.listWorkspaces()).map((workspace) => [workspace.id, workspace]),
  );
  assert.equal(listed.get("chat")?.noWorkspace, true);
  assert.equal("noWorkspace" in (listed.get("odd") ?? {}), false);
  await h.store.saveWorkspace({ ...listed.get("chat")!, permission: "full" });
  const chat = await h.store.getWorkspace("chat");
  assert.equal(chat?.noWorkspace, true);
  assert.equal("disabledSkills" in (chat ?? {}), false);
  assert.equal("disabledMcpServerIds" in (chat ?? {}), false);
});

test("resetUserSetup clears setup and preferences while preserving skills and workspaces", async (t) => {
  const h = await harness(t);
  await h.store.saveProvider(provider);
  await h.stores.portable.update((config) => {
    config.providerIdAliases = { "legacy-lmstudio": provider.id };
  });
  await h.store.saveMcpServer({
    id: "filesystem",
    name: "Filesystem",
    transport: "stdio",
    command: "mcp-fs",
    enabled: true,
  });
  await h.store.saveSkill({
    id: "summarize",
    name: "Summarize",
    description: "Summarize a document",
    instructions: "Keep it concise.",
    enabled: true,
  });
  await h.store.saveWorkspace({
    id: "project",
    name: "Project",
    permission: "ask",
    folderPath: "/Users/example/project",
    createdAt: 1,
    updatedAt: 1,
  });
  await h.store.setSettings({
    profileName: "Sambit",
    lastProviderId: provider.id,
    lastModel: "qwen3-8b",
    exaEnabled: true,
  });

  await h.store.resetUserSetup();

  assert.deepEqual(await h.store.listProviders(), []);
  assert.deepEqual(await h.store.listMcpServers(), []);
  assert.deepEqual(await h.store.getSettings(), { compactionEngine: "llm" });
  assert.deepEqual(await h.store.listSkills(), [
    {
      id: "summarize",
      name: "Summarize",
      description: "Summarize a document",
      instructions: "Keep it concise.",
      enabled: true,
    },
  ]);
  assert.ok((await h.store.listWorkspaces()).some((workspace) => workspace.id === "project"));

  const portable = await readJson<{
    providerIdAliases: Record<string, string>;
    skills: Array<{ id: string }>;
  }>(h.portableFile);
  assert.deepEqual(portable.providerIdAliases, {});
  assert.deepEqual(
    portable.skills.map(({ id }) => id),
    ["summarize"],
  );
  assert.deepEqual(
    (await readJson<{ byProvider: Record<string, unknown> }>(h.cacheFile)).byProvider,
    {},
  );
});

test("reads and writes survive a restart of the whole store", async (t) => {
  const h = await harness(t);
  await h.store.saveProvider(provider);
  await h.store.setSettings({ exaEnabled: true, assistant: assistantConfig });

  // A second bundle over the same directories stands in for the next launch.
  const next = createConfigStore(
    createPortableConfigStores(
      () => path.dirname(h.portableFile),
      () => path.dirname(h.localFile),
    ),
    fakeSecrets().port,
  );

  // Seeding stamps isPreset/isBuiltin false on every retained provider, so
  // compare the fields the round trip is actually about.
  assert.deepEqual(await next.getProvider(provider.id), {
    ...provider,
    isPreset: false,
    isBuiltin: false,
  });
  assert.deepEqual(await next.getSettings(), {
    ...FRESH_APPROVAL_MODE,
    compactionEngine: "llm",
    exaEnabled: true,
    assistant: assistantConfig,
    webSearch: expectedWebSearchSettings(true),
  });
});

test("analytics consent stays in machine-local settings.json, apart from app settings", async (t) => {
  const h = await harness(t);
  await h.store.setSettings({ exaEnabled: true });
  const saved = await h.store.updateAnalyticsState((state) => ({
    ...state,
    installId: "0b6f4a6e-3c1d-4f8e-9a2b-7c5d1e0f9a8b",
    noticeShownAt: "2026-10-30T12:00:00.000Z",
  }));
  // An unrelated settings write must not drop the analytics state.
  await h.store.setSettings({ exaEnabled: false });

  const next = createConfigStore(
    createPortableConfigStores(
      () => path.dirname(h.portableFile),
      () => path.dirname(h.localFile),
    ),
    fakeSecrets().port,
  );
  assert.deepEqual(await next.getAnalyticsState(), saved);
  assert.equal(saved.enabled, true);
  assert.equal("analytics" in (await next.getSettings()), false);
  const portableText = await fs.readFile(h.portableFile, "utf-8").catch(() => "");
  assert.equal(portableText.includes("0b6f4a6e"), false);
  assert.equal(
    (await readJson<{ analytics?: { installId?: string } }>(h.settingsFile)).analytics?.installId,
    saved.installId,
  );
});

test("damaged analytics state reads back as the default instead of failing", async (t) => {
  const h = await harness(t);
  await h.store.setSettings({ exaEnabled: true });
  const file = await readJson<Record<string, unknown>>(h.settingsFile);
  await fs.writeFile(
    h.settingsFile,
    JSON.stringify({ ...file, analytics: { enabled: "nope", installId: 7 } }),
    "utf-8",
  );

  const next = createConfigStore(
    createPortableConfigStores(
      () => path.dirname(h.portableFile),
      () => path.dirname(h.localFile),
    ),
    fakeSecrets().port,
  );
  assert.deepEqual(await next.getAnalyticsState(), { enabled: true });
});

test("hand-edited dictation preferences reach consumers only in supported shapes", async (t) => {
  const h = await harness(t);
  await h.store.setSettings({ exaEnabled: true });
  const file = await readJson<Record<string, unknown>>(h.settingsFile);
  const settings = (file.settings ?? file) as Record<string, unknown>;
  Object.assign(settings, {
    dictationActivationMode: "double-tap",
    dictationLinuxPasteMethod: "middle-click",
    dictationHistoryRetention: "forever",
    dictationHistoryAudio: 7,
    localVoiceIdleUnloadMinutes: -5,
    voiceLanguage: "klingon!",
    voiceTranslateToEnglish: "yes",
    voiceTrimSilence: 0,
    localVoicePreload: "yes",
    dictationDictionary: [
      { from: "  aiden  ", to: "Aiden" },
      { from: 42, to: "nope" },
      { from: "AIDEN", to: "duplicate" },
      { from: "pie", to: "Pi" },
    ],
    dictationVocabulary: ["  Kubernetes ", 7, "kubernetes", "x".repeat(49), "Aiden"],
  });
  await fs.writeFile(h.settingsFile, JSON.stringify(file, null, 2), "utf-8");

  const restarted = createConfigStore(
    createPortableConfigStores(
      () => path.dirname(h.portableFile),
      () => path.dirname(h.localFile),
    ),
    fakeSecrets().port,
  );
  const runtime = await restarted.getSettings();
  assert.equal(runtime.dictationActivationMode, undefined);
  assert.equal(runtime.dictationLinuxPasteMethod, undefined);
  assert.equal(runtime.dictationHistoryRetention, undefined);
  assert.equal(runtime.dictationHistoryAudio, undefined);
  assert.equal(runtime.localVoiceIdleUnloadMinutes, undefined);
  assert.equal(runtime.voiceLanguage, undefined);
  assert.equal(runtime.voiceTranslateToEnglish, undefined);
  assert.equal(runtime.voiceTrimSilence, undefined);
  assert.equal(runtime.localVoicePreload, undefined);
  assert.deepEqual(runtime.dictationDictionary, [
    { from: "aiden", to: "Aiden" },
    { from: "pie", to: "Pi" },
  ]);
  assert.deepEqual(runtime.dictationVocabulary, ["Kubernetes", "Aiden"]);
});

test("saved voice language and decode preferences survive a restart", async (t) => {
  const h = await harness(t);
  await h.store.setSettings({
    voiceLanguage: "de",
    voiceTranslateToEnglish: true,
    voiceTrimSilence: false,
    localVoicePreload: false,
    dictationLinuxPasteMethod: "type",
  });
  const restarted = createConfigStore(
    createPortableConfigStores(
      () => path.dirname(h.portableFile),
      () => path.dirname(h.localFile),
    ),
    fakeSecrets().port,
  );
  const runtime = await restarted.getSettings();
  assert.equal(runtime.voiceLanguage, "de");
  assert.equal(runtime.voiceTranslateToEnglish, true);
  assert.equal(runtime.voiceTrimSilence, false);
  assert.equal(runtime.localVoicePreload, false);
  assert.equal(runtime.dictationLinuxPasteMethod, "type");
});

test("clearing the voice provider returns to Automatic after a restart", async (t) => {
  const h = await harness(t);
  await h.store.setSettings({ voiceProvider: "openai" });
  await h.store.setSettings({ voiceProvider: undefined });
  const restarted = createConfigStore(
    createPortableConfigStores(
      () => path.dirname(h.portableFile),
      () => path.dirname(h.localFile),
    ),
    fakeSecrets().port,
  );
  assert.equal((await restarted.getSettings()).voiceProvider, undefined);
});

test("every install ends up with at least one workspace", async (t) => {
  const h = await harness(t);
  const workspaces = await h.store.listWorkspaces();
  assert.equal(workspaces.length, 1);

  await h.store.removeWorkspace(workspaces[0].id);
  assert.equal((await h.store.listWorkspaces()).length, 1, "the app is never workspace-less");
});

// ── Seeding order ────────────────────────────────────────────────────────────

/**
 * A legacy seeded preset, byte-for-byte as the Pi migration expects to find it —
 * the model list and default must match LEGACY_PRESET_MODELS/DEFAULT_MODELS in
 * provider-config-migration-core.ts or it reads as user-edited.
 */
const untouchedPreset: StoredProvider = {
  id: "openai",
  kind: "openai",
  label: "OpenAI",
  baseUrl: "https://api.openai.com/v1",
  models: ["gpt-4o", "gpt-4o-mini", "gpt-4.1", "o3-mini"],
  defaultModel: "gpt-4o",
  needsKey: true,
  deployment: "hosted",
  isPreset: true,
};

// The ordering bug this pins: the ~/.aiden migration strips models into the cache
// before the Pi migration runs, and isUntouchedPiPreset compares models. If the
// composite it sees were built from an empty cache, this preset would look edited
// and survive as a custom connection.
test("an untouched legacy preset is still retired when seeding follows the split", async (t) => {
  const h = await harness(t, {
    providers: [untouchedPreset],
    settings: { lastProviderId: "openai" },
    seeded: true,
  });

  const listed = await h.store.listProviders();
  assert.deepEqual(
    listed.map((p) => p.id),
    [],
    "the preset is Pi-owned now and must not be retained",
  );
});

test("released onboarding local identity migration re-homes cache and remembered provider", async (t) => {
  const releasedId = "custom:onboarding-lmstudio";
  const h = await harness(t, {
    providers: [
      {
        ...provider,
        id: releasedId,
        defaultModel: "qwen3-8b",
      },
    ],
    settings: {
      lastProviderId: releasedId,
      hiddenModelsByProvider: { [releasedId]: ["qwen3-8b"] },
    },
    seeded: true,
  });

  const [listed] = await h.store.listProviders();

  assert.equal(listed.id, "custom:lmstudio");
  assert.deepEqual(listed.legacyIds, [releasedId]);
  assert.deepEqual(listed.models, provider.models);
  assert.deepEqual(listed.modelMetadata, provider.modelMetadata);
  assert.equal((await h.store.getSettings()).lastProviderId, "custom:lmstudio");
  assert.deepEqual((await h.store.getSettings()).hiddenModelsByProvider, {
    "custom:lmstudio": { defaultVisibility: "shown", exceptions: ["qwen3-8b"] },
  });
  const cache = await readJson<{ byProvider: Record<string, unknown> }>(h.cacheFile);
  assert.equal(cache.byProvider[releasedId], undefined);
  assert.deepEqual(cache.byProvider["custom:lmstudio"], {
    models: provider.models,
    modelMetadata: provider.modelMetadata,
  });
});

test("provider identity migration re-homes pins and recent models with canonical precedence", async (t) => {
  const releasedId = "custom:onboarding-lmstudio";
  const canonicalId = "custom:lmstudio";
  const h = await harness(t, {
    providers: [{ ...provider, id: releasedId, defaultModel: "qwen3-8b" }],
    settings: {
      pinnedModels: [
        `${releasedId}::other`,
        "openai::gpt",
        `${canonicalId}::other`,
        `${releasedId}::qwen3-8b`,
      ],
      recentModels: [`${releasedId}::qwen3-8b`, `${canonicalId}::other`, `${releasedId}::other`],
    },
    seeded: true,
  });

  await h.store.listProviders();

  const settings = await h.store.getSettings();
  assert.deepEqual(settings.pinnedModels, [
    "openai::gpt",
    `${canonicalId}::other`,
    `${canonicalId}::qwen3-8b`,
  ]);
  const persisted = await readJson<{ settings: typeof settings }>(h.settingsFile);
  assert.deepEqual(persisted.settings.pinnedModels, settings.pinnedModels);
  assert.deepEqual(settings.recentModels, [`${canonicalId}::qwen3-8b`, `${canonicalId}::other`]);
  assert.deepEqual(persisted.settings.recentModels, settings.recentModels);
});

test("an edited legacy preset is retained under a reserved ID with its cache re-homed", async (t) => {
  const h = await harness(t, {
    providers: [{ ...untouchedPreset, baseUrl: "https://proxy.internal/v1" }],
    settings: { lastProviderId: "openai" },
    seeded: true,
  });

  const [listed] = await h.store.listProviders();
  assert.notEqual(listed.id, "openai", "it gets an Aiden-reserved ID");
  assert.deepEqual(listed.models, untouchedPreset.models, "its cache follows the new ID");
  assert.deepEqual(listed.legacyIds, ["openai"]);
  assert.equal(
    (await h.store.getSettings()).lastProviderId,
    listed.id,
    "the remembered provider is remapped even though settings moved stores",
  );
});

test("an interrupted provider-ID migration re-homes legacy cache on the next launch", async (t) => {
  const h = await harness(t, {
    workspaces: [],
    seeded: true,
    aidenDirMigratedAt: Date.now(),
  });
  const targetId = "custom:openai-legacy";
  await fs.mkdir(path.dirname(h.portableFile), { recursive: true });
  await fs.writeFile(
    h.portableFile,
    JSON.stringify(
      {
        providers: [
          splitStoredProvider({
            ...untouchedPreset,
            id: targetId,
            isPreset: false,
            isBuiltin: false,
          }).intent,
        ],
        providerIdAliases: { openai: targetId },
        mcpServers: [],
        skills: [],
      },
      null,
      2,
    ),
    "utf-8",
  );
  await fs.writeFile(
    h.settingsFile,
    JSON.stringify({ settings: { lastProviderId: "openai" } }),
    "utf-8",
  );
  await fs.writeFile(
    h.cacheFile,
    JSON.stringify({ byProvider: { openai: { models: untouchedPreset.models } } }),
    "utf-8",
  );

  const [listed] = await h.store.listProviders();

  assert.equal(listed.id, targetId);
  assert.deepEqual(listed.models, untouchedPreset.models);
  assert.equal((await h.store.getSettings()).lastProviderId, targetId);
  const cache = await readJson<{
    byProvider: Record<string, { models?: string[] }>;
  }>(h.cacheFile);
  assert.deepEqual(cache.byProvider[targetId]?.models, untouchedPreset.models);
  assert.equal(cache.byProvider.openai, undefined);
});

test("retry-safe cache repair never overwrites a newer destination cache", async (t) => {
  const h = await harness(t, {
    workspaces: [],
    seeded: true,
    aidenDirMigratedAt: Date.now(),
  });
  const targetId = "custom:openai-legacy";
  const freshModels = ["fresh-model"];
  await fs.mkdir(path.dirname(h.portableFile), { recursive: true });
  await fs.writeFile(
    h.portableFile,
    JSON.stringify({
      providers: [
        splitStoredProvider({
          ...untouchedPreset,
          id: targetId,
          isPreset: false,
          isBuiltin: false,
        }).intent,
      ],
      providerIdAliases: { openai: targetId },
      mcpServers: [],
      skills: [],
    }),
    "utf-8",
  );
  await fs.writeFile(
    h.cacheFile,
    JSON.stringify({
      byProvider: {
        openai: {
          models: untouchedPreset.models,
          modelMetadata: {
            "legacy-metadata": { source: "provider", reasoning: true },
          },
        },
        [targetId]: { models: freshModels },
      },
    }),
    "utf-8",
  );

  const [listed] = await h.store.listProviders();

  assert.deepEqual(listed.models, freshModels);
  const cache = await readJson<{
    byProvider: Record<string, { models?: string[] }>;
  }>(h.cacheFile);
  assert.deepEqual(cache.byProvider[targetId]?.models, freshModels);
  assert.deepEqual((cache.byProvider[targetId] as { modelMetadata?: unknown })?.modelMetadata, {
    "legacy-metadata": { source: "provider", reasoning: true },
  });
  assert.equal(cache.byProvider.openai, undefined);
});

test("retry-safe cache repair keeps destination metadata while restoring legacy models", async (t) => {
  const h = await harness(t, {
    workspaces: [],
    seeded: true,
    aidenDirMigratedAt: Date.now(),
  });
  const targetId = "custom:openai-legacy";
  const freshMetadata = {
    "fresh-model": { source: "provider" as const, vision: true },
  };
  await fs.mkdir(path.dirname(h.portableFile), { recursive: true });
  await fs.writeFile(
    h.portableFile,
    JSON.stringify({
      providers: [
        splitStoredProvider({
          ...untouchedPreset,
          id: targetId,
          isPreset: false,
          isBuiltin: false,
        }).intent,
      ],
      providerIdAliases: { openai: targetId },
      mcpServers: [],
      skills: [],
    }),
    "utf-8",
  );
  await fs.writeFile(
    h.cacheFile,
    JSON.stringify({
      byProvider: {
        openai: { models: untouchedPreset.models },
        [targetId]: { modelMetadata: freshMetadata },
      },
    }),
    "utf-8",
  );

  const [listed] = await h.store.listProviders();

  assert.deepEqual(listed.models, untouchedPreset.models);
  assert.deepEqual(listed.modelMetadata, freshMetadata);
  const cache = await readJson<{
    byProvider: Record<string, { models?: string[]; modelMetadata?: unknown }>;
  }>(h.cacheFile);
  assert.deepEqual(cache.byProvider[targetId]?.models, untouchedPreset.models);
  assert.deepEqual(cache.byProvider[targetId]?.modelMetadata, freshMetadata);
  assert.equal(cache.byProvider.openai, undefined);
});

test("provider migration folds complementary caches from every historical alias", async (t) => {
  const h = await harness(t, {
    workspaces: [],
    seeded: true,
    aidenDirMigratedAt: Date.now(),
  });
  const targetId = "custom:openai-legacy";
  await fs.mkdir(path.dirname(h.portableFile), { recursive: true });
  await fs.writeFile(
    h.portableFile,
    JSON.stringify({
      providers: [
        splitStoredProvider({
          ...untouchedPreset,
          id: targetId,
          isPreset: false,
          isBuiltin: false,
        }).intent,
      ],
      providerIdAliases: {
        "old-models": targetId,
        "old-metadata": targetId,
      },
      mcpServers: [],
      skills: [],
    }),
    "utf-8",
  );
  await fs.writeFile(
    h.settingsFile,
    JSON.stringify({ settings: { lastProviderId: "old-models" } }),
    "utf-8",
  );
  await fs.writeFile(
    h.cacheFile,
    JSON.stringify({
      byProvider: {
        "old-models": { models: untouchedPreset.models },
        "old-metadata": {
          modelMetadata: {
            "gpt-4o": { source: "provider", reasoning: true },
          },
        },
      },
    }),
    "utf-8",
  );

  const [listed] = await h.store.listProviders();

  assert.deepEqual(listed.models, untouchedPreset.models);
  assert.deepEqual(listed.modelMetadata, {
    "gpt-4o": { source: "provider", reasoning: true },
  });
  const cache = await readJson<{
    byProvider: Record<string, { models?: string[]; modelMetadata?: unknown }>;
  }>(h.cacheFile);
  assert.deepEqual(cache.byProvider[targetId], {
    models: untouchedPreset.models,
    modelMetadata: {
      "gpt-4o": { source: "provider", reasoning: true },
    },
  });
  assert.equal(cache.byProvider["old-models"], undefined);
  assert.equal(cache.byProvider["old-metadata"], undefined);
});

test("provider keys are re-homed onto the reserved ID during seeding", async (t) => {
  const base = await temporaryDirectory(t, "aiden-config-keys-");
  const localRoot = path.join(base, "userData");
  await fs.mkdir(localRoot, { recursive: true });
  await fs.writeFile(
    path.join(localRoot, LOCAL_CONFIG_FILENAME),
    JSON.stringify({
      providers: [{ ...untouchedPreset, baseUrl: "https://proxy.internal/v1" }],
      settings: {},
      seeded: true,
    }),
    "utf-8",
  );
  const futureSecret = { version: 2, ciphertext: "future" };
  const secrets = fakeSecrets({ openai: "ciphertext", "future-provider": futureSecret });
  const store = createConfigStore(
    createPortableConfigStores(
      () => path.join(base, "dot-aiden"),
      () => localRoot,
    ),
    secrets.port,
  );

  const [listed] = await store.listProviders();
  assert.equal(secrets.keys.openai, undefined, "the key does not stay under the retired ID");
  assert.equal(secrets.keys[listed.id], "ciphertext");
  assert.deepEqual(secrets.keys["future-provider"], futureSecret);
  assert.equal(listed.hasKey, true);
});

test("secret migration preserves unknown future-shaped source and destination records", async (t) => {
  const base = await temporaryDirectory(t, "aiden-config-future-keys-");
  const localRoot = path.join(base, "userData");
  await fs.mkdir(localRoot, { recursive: true });
  await fs.writeFile(
    path.join(localRoot, LOCAL_CONFIG_FILENAME),
    JSON.stringify({
      providers: [{ ...untouchedPreset, baseUrl: "https://proxy.internal/v1" }],
      settings: {},
      seeded: true,
    }),
    "utf-8",
  );
  const futureSource = { version: 2, ciphertext: "future-source" };
  const futureTarget = { version: 2, ciphertext: "future-target" };
  const secrets = fakeSecrets({
    openai: futureSource,
    "custom:openai": futureTarget,
    gemini: "legacy-google-ciphertext",
    google: futureTarget,
  });
  const store = createConfigStore(
    createPortableConfigStores(
      () => path.join(base, "dot-aiden"),
      () => localRoot,
    ),
    secrets.port,
  );

  await store.listProviders();
  assert.deepEqual(secrets.keys.openai, futureSource);
  assert.deepEqual(secrets.keys["custom:openai"], futureTarget);
  assert.equal(secrets.keys.gemini, "legacy-google-ciphertext");
  assert.deepEqual(secrets.keys.google, futureTarget);
  assert.equal(
    await store.providerLegacyCredentialMigrationReady(),
    false,
    "future destinations keep Pi import deferred",
  );
});

test("a string legacy key cannot bypass a future-shaped custom destination", async (t) => {
  const base = await temporaryDirectory(t, "aiden-config-future-target-");
  const localRoot = path.join(base, "userData");
  await fs.mkdir(localRoot, { recursive: true });
  await fs.writeFile(
    path.join(localRoot, LOCAL_CONFIG_FILENAME),
    JSON.stringify({
      providers: [{ ...untouchedPreset, baseUrl: "https://proxy.internal/v1" }],
      settings: {},
      seeded: true,
    }),
    "utf-8",
  );
  const futureTarget = { version: 2, ciphertext: "future-target" };
  const secrets = fakeSecrets({
    openai: "legacy-ciphertext",
    "custom:openai-legacy": futureTarget,
  });
  const store = createConfigStore(
    createPortableConfigStores(
      () => path.join(base, "dot-aiden"),
      () => localRoot,
    ),
    secrets.port,
  );

  await store.listProviders();
  assert.equal(secrets.keys.openai, "legacy-ciphertext");
  assert.deepEqual(secrets.keys["custom:openai-legacy"], futureTarget);
  assert.equal(await store.providerLegacyCredentialMigrationReady(), false);
  assert.equal(
    await store.legacyProviderKeyOwnedByBuiltin("openai"),
    false,
    "a deferred custom alias may own the legacy openai key, so logout must keep it",
  );
});

test("a future-shaped custom alias source stays unresolved when its destination is absent", async (t) => {
  const base = await temporaryDirectory(t, "aiden-config-future-source-");
  const localRoot = path.join(base, "userData");
  await fs.mkdir(localRoot, { recursive: true });
  await fs.writeFile(
    path.join(localRoot, LOCAL_CONFIG_FILENAME),
    JSON.stringify({
      providers: [{ ...untouchedPreset, baseUrl: "https://proxy.internal/v1" }],
      settings: {},
      seeded: true,
    }),
    "utf-8",
  );
  const futureSource = { version: 2, ciphertext: "future-source" };
  const secrets = fakeSecrets({ openai: futureSource });
  const store = createConfigStore(
    createPortableConfigStores(
      () => path.join(base, "dot-aiden"),
      () => localRoot,
    ),
    secrets.port,
  );

  const [listed] = await store.listProviders();
  assert.deepEqual(secrets.keys.openai, futureSource);
  assert.equal(secrets.keys[listed.id], undefined);
  assert.equal(listed.hasKey, false);
  assert.equal(await store.providerLegacyCredentialMigrationReady(), false);
});

test("conflicting custom alias ciphertexts stay preserved and unbound", async (t) => {
  const base = await temporaryDirectory(t, "aiden-config-conflicting-keys-");
  const localRoot = path.join(base, "userData");
  await fs.mkdir(localRoot, { recursive: true });
  await fs.writeFile(
    path.join(localRoot, LOCAL_CONFIG_FILENAME),
    JSON.stringify({
      providers: [{ ...untouchedPreset, baseUrl: "https://proxy.internal/v1" }],
      settings: {},
      seeded: true,
    }),
    "utf-8",
  );
  const targetId = "custom:openai-legacy";
  const secrets = fakeSecrets({
    openai: "source-ciphertext",
    [targetId]: "destination-ciphertext",
  });
  const store = createConfigStore(
    createPortableConfigStores(
      () => path.join(base, "dot-aiden"),
      () => localRoot,
    ),
    secrets.port,
  );

  const [listed] = await store.listProviders();
  assert.equal(listed.id, targetId);
  assert.equal(secrets.keys.openai, "source-ciphertext");
  assert.equal(secrets.keys[targetId], "destination-ciphertext");
  assert.equal(secrets.keys[`__test_binding__:${targetId}`], undefined);
  assert.equal(listed.hasKey, false, "an unproven destination cannot reach the custom endpoint");
  assert.equal(await store.providerLegacyCredentialMigrationReady(), false);
});

test("converging custom alias sources migrate all-or-none", async (t) => {
  for (const [name, sourceKeys] of [
    ["two-string-sources", { ancient: "ancient-ciphertext", legacy: "legacy-ciphertext" }],
    [
      "future-and-string-sources",
      {
        ancient: { version: 2, ciphertext: "future-ciphertext" },
        legacy: "legacy-ciphertext",
      },
    ],
  ] as const) {
    await t.test(name, async (t) => {
      const h = await harness(t, {
        workspaces: [],
        seeded: true,
        aidenDirMigratedAt: Date.now(),
      });
      const targetId = "custom:converged";
      await fs.mkdir(path.dirname(h.portableFile), { recursive: true });
      await fs.writeFile(
        h.portableFile,
        JSON.stringify({
          providers: [
            {
              ...splitStoredProvider(provider).intent,
              id: targetId,
              label: "Converged proxy",
              baseUrl: "https://proxy.internal/v1",
            },
          ],
          providerIdAliases: {
            ancient: "legacy",
            legacy: targetId,
          },
          mcpServers: [],
          skills: [],
        }),
        "utf-8",
      );
      const secrets = fakeSecrets(sourceKeys);
      const store = createConfigStore(h.stores, secrets.port);

      const [listed] = await store.listProviders();
      assert.deepEqual(secrets.keys.ancient, sourceKeys.ancient);
      assert.equal(secrets.keys.legacy, sourceKeys.legacy);
      assert.equal(secrets.keys[targetId], undefined);
      assert.equal(secrets.keys[`__test_binding__:${targetId}`], undefined);
      assert.equal(listed.hasKey, false);
      assert.equal(await store.providerLegacyCredentialMigrationReady(), false);
    });
  }
});

test("a custom Gemini alias cannot fall through to built-in Google key migration", async (t) => {
  const h = await harness(t, {
    workspaces: [],
    seeded: true,
    aidenDirMigratedAt: Date.now(),
  });
  const targetId = "custom:gemini-legacy";
  await fs.mkdir(path.dirname(h.portableFile), { recursive: true });
  await fs.writeFile(
    h.portableFile,
    JSON.stringify({
      providers: [
        {
          ...splitStoredProvider(provider).intent,
          id: targetId,
          label: "Gemini proxy",
          baseUrl: "https://proxy.internal/v1",
        },
      ],
      providerIdAliases: { gemini: targetId },
      mcpServers: [],
      skills: [],
    }),
    "utf-8",
  );
  const futureTarget = { version: 2, ciphertext: "future-target" };
  const secrets = fakeSecrets({
    gemini: "legacy-gemini-ciphertext",
    [targetId]: futureTarget,
  });
  const store = createConfigStore(h.stores, secrets.port);

  await store.listProviders();
  assert.equal(secrets.keys.gemini, "legacy-gemini-ciphertext");
  assert.equal(secrets.keys.google, undefined);
  assert.deepEqual(secrets.keys[targetId], futureTarget);
  assert.equal(await store.providerLegacyCredentialMigrationReady(), false);
});

test("conflicting custom Gemini ciphertexts stay unbound and never reach Google", async (t) => {
  const h = await harness(t, {
    workspaces: [],
    seeded: true,
    aidenDirMigratedAt: Date.now(),
  });
  const targetId = "custom:gemini-legacy";
  await fs.mkdir(path.dirname(h.portableFile), { recursive: true });
  await fs.writeFile(
    h.portableFile,
    JSON.stringify({
      providers: [
        {
          ...splitStoredProvider(provider).intent,
          id: targetId,
          label: "Gemini proxy",
          baseUrl: "https://proxy.internal/v1",
        },
      ],
      providerIdAliases: { gemini: targetId },
      mcpServers: [],
      skills: [],
    }),
    "utf-8",
  );
  const secrets = fakeSecrets({
    gemini: "source-ciphertext",
    [targetId]: "destination-ciphertext",
  });
  const store = createConfigStore(h.stores, secrets.port);

  const [listed] = await store.listProviders();
  assert.equal(secrets.keys.gemini, "source-ciphertext");
  assert.equal(secrets.keys[targetId], "destination-ciphertext");
  assert.equal(secrets.keys[`__test_binding__:${targetId}`], undefined);
  assert.equal(secrets.keys.google, undefined);
  assert.equal(listed.hasKey, false);
  assert.equal(await store.providerLegacyCredentialMigrationReady(), false);
});

test("corrupt portable roots cannot move or bind legacy provider secrets", async (t) => {
  for (const kind of ["invalid-json", "invalid-utf8", "fifo", "directory"] as const) {
    await t.test(kind, async (t) => {
      const h = await harness(t, {
        workspaces: [],
        seeded: true,
        aidenDirMigratedAt: Date.now(),
      });
      await fs.mkdir(path.dirname(h.portableFile), { recursive: true });
      if (kind === "invalid-json") {
        await fs.writeFile(h.portableFile, "{", "utf-8");
      } else if (kind === "invalid-utf8") {
        await fs.writeFile(h.portableFile, Buffer.from([0xc3, 0x28]));
      } else if (kind === "fifo") {
        execFileSync("/usr/bin/mkfifo", [h.portableFile]);
      } else {
        await fs.mkdir(h.portableFile);
      }
      const secrets = fakeSecrets({ gemini: "custom-gemini-ciphertext" });
      const store = createConfigStore(h.stores, secrets.port);

      if (kind === "fifo" || kind === "directory")
        await assert.rejects(store.listProviders(), /storage must be a private/u);
      else assert.deepEqual(await store.listProviders(), []);
      assert.equal(secrets.keys.gemini, "custom-gemini-ciphertext");
      assert.equal(secrets.keys.google, undefined);
      assert.equal(secrets.migrateCalls, 0);
      if (kind === "fifo" || kind === "directory")
        await assert.rejects(
          store.providerLegacyCredentialMigrationReady(),
          /storage must be a private/u,
        );
      else assert.equal(await store.providerLegacyCredentialMigrationReady(), false);
    });
  }
});

test("unsafe or active-source aliases never move or delete provider keys", async (t) => {
  const secondProvider = {
    ...provider,
    id: "custom:other",
    label: "Other",
    baseUrl: "http://localhost:2345/v1",
  };
  for (const aliases of [
    { [provider.id]: secondProvider.id },
    { [provider.id]: secondProvider.id, [secondProvider.id]: provider.id },
    { [provider.id]: "" },
  ]) {
    const base = await temporaryDirectory(t, "aiden-config-alias-safety-");
    const localRoot = path.join(base, "userData");
    const portableRoot = path.join(base, "dot-aiden");
    await fs.mkdir(localRoot, { recursive: true });
    await fs.mkdir(portableRoot, { recursive: true });
    await fs.writeFile(
      path.join(localRoot, LOCAL_CONFIG_FILENAME),
      JSON.stringify({
        workspaces: [],
        seeded: true,
        aidenDirMigratedAt: Date.now(),
      }),
      "utf-8",
    );
    await fs.writeFile(
      path.join(portableRoot, PORTABLE_CONFIG_FILENAME),
      JSON.stringify({
        providers: [
          splitStoredProvider(provider).intent,
          splitStoredProvider(secondProvider).intent,
        ],
        providerIdAliases: aliases,
        mcpServers: [],
        skills: [],
      }),
      "utf-8",
    );
    const secrets = fakeSecrets({
      [provider.id]: "first-key",
      [secondProvider.id]: "second-key",
    });
    const store = createConfigStore(
      createPortableConfigStores(
        () => portableRoot,
        () => localRoot,
      ),
      secrets.port,
    );

    await store.listProviders();

    assert.equal(secrets.keys[provider.id], "first-key");
    assert.equal(secrets.keys[secondProvider.id], "second-key");
    assert.equal(secrets.keys[""], undefined);
  }
});

test("seeding runs once even under concurrent first reads", async (t) => {
  const h = await harness(t, { providers: [], settings: {}, seeded: true });
  const [providers, skills, servers, settings] = await Promise.all([
    h.store.listProviders(),
    h.store.listSkills(),
    h.store.listMcpServers(),
    h.store.getSettings(),
  ]);

  assert.deepEqual(providers, []);
  assert.deepEqual(skills, []);
  assert.deepEqual(servers, []);
  assert.deepEqual(settings, {
    ...UPGRADED_APPROVAL_MODE,
    compactionEngine: "llm",
    webSearch: expectedWebSearchSettings(false),
  });
  const local = await readJson<{ aidenDirMigratedAt: number }>(h.localFile);
  assert.equal(typeof local.aidenDirMigratedAt, "number");
});

test("a first-ever launch has no providers and records that it seeded", async (t) => {
  const h = await harness(t);
  assert.deepEqual(await h.store.listProviders(), []);

  const local = await readJson<{ seeded: boolean }>(h.localFile);
  assert.equal(local.seeded, true);
});

test("fresh config-store startup materializes the enabled anonymous Exa route", async (t) => {
  const h = await harness(t);

  assert.deepEqual(await h.store.getWebSearchSettings(), expectedWebSearchSettings(true));
  const persisted = await readJson<{ settings: { webSearch: unknown } }>(h.settingsFile);
  assert.deepEqual(persisted.settings.webSearch, expectedWebSearchSettings(true));
  const local = await readJson<{ webSearchProfileKind?: string }>(h.localFile);
  assert.equal(local.webSearchProfileKind, "fresh");
});

test("config-store migration follows every legacy Exa flag/key combination", async (t) => {
  const cases: Array<{
    name: string;
    legacySettings: Record<string, unknown>;
    hasKey: boolean;
    enabled: boolean;
    mode: "automatic" | "fixed";
    credentialMode: "anonymous" | "api-key";
  }> = [
    {
      name: "explicit false with key",
      legacySettings: { exaEnabled: false },
      hasKey: true,
      enabled: false,
      mode: "automatic",
      credentialMode: "anonymous",
    },
    {
      name: "explicit true with key",
      legacySettings: { exaEnabled: true },
      hasKey: true,
      enabled: true,
      mode: "fixed",
      credentialMode: "api-key",
    },
    {
      name: "explicit true without key",
      legacySettings: { exaEnabled: true },
      hasKey: false,
      enabled: true,
      mode: "automatic",
      credentialMode: "anonymous",
    },
    {
      name: "undefined flag with dormant key",
      legacySettings: {},
      hasKey: true,
      enabled: false,
      mode: "automatic",
      credentialMode: "anonymous",
    },
  ];
  for (const entry of cases) {
    await t.test(entry.name, async (caseContext) => {
      const h = await harness(caseContext, {
        providers: [],
        settings: entry.legacySettings,
        seeded: true,
      });
      if (entry.hasKey) h.secrets.keys.exa = "legacy-exa-key";
      const settings = await h.store.getWebSearchSettings();
      assert.equal(settings.enabled, entry.enabled);
      assert.equal(settings.selection.mode, entry.mode);
      if (settings.selection.mode === "fixed") {
        assert.equal(settings.selection.providerId, "exa");
        assert.equal(settings.selection.credentialMode, entry.credentialMode);
      } else {
        assert.deepEqual(settings.selection.route, [
          { providerId: "exa", credentialMode: entry.credentialMode },
        ]);
      }
      assert.equal(h.secrets.keys.exa, entry.hasKey ? "legacy-exa-key" : undefined);
    });
  }
});

test("Web Search config updates are durable and do not touch provider transport", async (t) => {
  const h = await harness(t);
  const selected = await h.store.updateWebSearchSettings((current) => ({
    ...current,
    selection: {
      mode: "fixed",
      providerId: "exa",
      credentialMode: "anonymous",
    },
  }));
  assert.deepEqual(selected.webSearch?.selection, {
    mode: "fixed",
    providerId: "exa",
    credentialMode: "anonymous",
  });
  const restarted = createConfigStore(
    createPortableConfigStores(
      () => path.dirname(h.portableFile),
      () => path.dirname(h.localFile),
    ),
    h.secrets.port,
  );
  assert.deepEqual(
    (await restarted.getWebSearchSettings()).selection,
    selected.webSearch?.selection,
  );
  assert.equal(h.secrets.keys.exa, undefined, "settings persistence must not create a credential");
});

test("web page settings persist through their own seam and never through a broad settings patch", async (t) => {
  const h = await harness(t);
  assert.deepEqual(await h.store.getWebFetchSettings(), defaultWebFetchSettings());
  const accountId = "0123456789abcdef0123456789abcdef";
  const saved = await h.store.updateWebFetchSettings((current) => ({
    ...current,
    extract: { ...current.extract, accountId },
  }));
  assert.equal(saved.extract.accountId, accountId);
  const restarted = createConfigStore(
    createPortableConfigStores(
      () => path.dirname(h.portableFile),
      () => path.dirname(h.localFile),
    ),
    h.secrets.port,
  );
  assert.deepEqual(await restarted.getWebFetchSettings(), saved);
  // Machine-local: the account ID never reaches the portable config.
  assert.doesNotMatch(
    await fs.readFile(h.portableFile, "utf-8").catch(() => ""),
    new RegExp(accountId, "u"),
  );
  await assert.rejects(
    () => h.store.setSettings({ webFetch: { ...saved, enabled: false } }),
    /own settings call/u,
  );
  await assert.rejects(
    () =>
      h.store.updateWebFetchSettings((current) => ({
        ...current,
        extract: { ...current.extract, accountId: "nope" },
      })),
    /supported version 1/u,
  );
  assert.deepEqual(await restarted.getWebFetchSettings(), saved);
});

test("a future web page settings document survives and reads as off", async (t) => {
  const h = await harness(t);
  const future = { version: 2, enabled: true, extract: { enabled: true, model: "future-model" } };
  await fs.writeFile(
    h.settingsFile,
    JSON.stringify({ settings: { webFetch: future, profileName: "Before" } }),
    "utf-8",
  );
  assert.equal((await h.store.getSettings()).webFetch, undefined);
  assert.equal((await h.store.getWebFetchSettings()).enabled, false);
  await h.store.setSettings({ profileName: "After" });
  assert.deepEqual(
    (await readJson<{ settings: { webFetch: unknown } }>(h.settingsFile)).settings.webFetch,
    future,
  );
  await assert.rejects(
    () => h.store.updateWebFetchSettings((current) => current),
    /newer version/u,
  );
});

test("future Web Search settings survive unrelated writes and project closed across restart", async (t) => {
  const h = await harness(t);
  const futureWebSearch = {
    version: 99,
    enabled: true,
    selection: {
      mode: "automatic",
      route: [{ providerId: "future-search", credentialMode: "anonymous" }],
      fallbackOn: ["timeout"],
    },
    providerConfig: {
      "future-search": { endpoint: "https://search.future.example/v2" },
    },
  };
  await fs.writeFile(
    h.settingsFile,
    JSON.stringify({ settings: { webSearch: futureWebSearch, profileName: "Before" } }),
    "utf-8",
  );

  const firstRead = await h.store.getSettings();
  assert.equal(
    firstRead.webSearch,
    undefined,
    "unsupported Web Search state is hidden from runtime",
  );
  assert.equal(firstRead.profileName, "Before");
  assert.deepEqual(await h.store.getWebSearchSettings(), {
    ...freshWebSearchSettings(),
    enabled: false,
  });

  let mutationCalled = false;
  await assert.rejects(
    () =>
      h.store.updateWebSearchSettings((current) => {
        mutationCalled = true;
        return current;
      }),
    /invalid or from a newer version/u,
  );
  assert.equal(mutationCalled, false, "unsupported state is not handed to a mutator");
  await assert.rejects(
    () => h.store.setSettings({ webSearch: freshWebSearchSettings() }),
    /invalid or from a newer version/u,
  );

  // A normal settings write remains allowed, but it must carry the unknown
  // provider/version document through byte-for-byte as a value.
  await h.store.setSettings({ profileName: "After" });
  const saved = await readJson<{
    settings: { webSearch: typeof futureWebSearch; profileName: string };
  }>(h.settingsFile);
  assert.deepEqual(saved.settings.webSearch, futureWebSearch);
  assert.equal(saved.settings.profileName, "After");

  const restarted = createConfigStore(
    createPortableConfigStores(
      () => path.dirname(h.portableFile),
      () => path.dirname(h.localFile),
    ),
    h.secrets.port,
  );
  assert.equal((await restarted.getSettings()).webSearch, undefined);
  assert.deepEqual(await restarted.getWebSearchSettings(), {
    ...freshWebSearchSettings(),
    enabled: false,
  });
  const afterRestart = await readJson<{
    settings: { webSearch: typeof futureWebSearch };
  }>(h.settingsFile);
  assert.deepEqual(afterRestart.settings.webSearch, futureWebSearch);
});

test("a copied portable provider survives first launch on a fresh local root", async (t) => {
  const h = await harness(t);
  const copiedProvider = splitStoredProvider(provider).intent;
  await fs.mkdir(path.dirname(h.portableFile), { recursive: true });
  await fs.writeFile(
    h.portableFile,
    JSON.stringify(
      {
        providers: [copiedProvider],
        providerIdAliases: {},
        mcpServers: [],
        skills: [],
      },
      null,
      2,
    ),
    "utf-8",
  );

  const [listed] = await h.store.listProviders();
  assert.equal(listed.id, provider.id);
  assert.deepEqual(listed.models, [], "the copied intent has no local model cache yet");
  assert.equal(listed.hasKey, false, "the copied intent has no local secret yet");

  const portable = await readJson<{ providers: Array<{ id: string }> }>(h.portableFile);
  assert.deepEqual(
    portable.providers.map((copied) => copied.id),
    [provider.id],
  );
  assert.equal((await readJson<{ seeded: boolean }>(h.localFile)).seeded, true);
});

test("a previously split config without providers is repaired before startup migration", async (t) => {
  const h = await harness(t, {
    workspaces: [],
    seeded: true,
    aidenDirMigratedAt: Date.now(),
  });
  await fs.mkdir(path.dirname(h.portableFile), { recursive: true });
  await fs.writeFile(
    h.portableFile,
    JSON.stringify({ providerIdAliases: {}, mcpServers: [], skills: [] }, null, 2),
    "utf-8",
  );

  assert.deepEqual(await h.store.listProviders(), []);
  assert.deepEqual((await readJson<{ providers: unknown[] }>(h.portableFile)).providers, []);
});

test("a post-startup edit missing providers is normalized inside the next write", async (t) => {
  const h = await harness(t, {
    workspaces: [],
    seeded: true,
    aidenDirMigratedAt: Date.now(),
  });
  await h.store.listProviders();
  const missingProviders = JSON.stringify(
    { providerIdAliases: {}, mcpServers: [], skills: [] },
    null,
    2,
  );
  await fs.writeFile(h.portableFile, missingProviders, "utf-8");
  await h.stores.portable.reload();

  const saved = await h.store.saveProvider(provider);

  assert.equal(saved.id, provider.id);
  assert.deepEqual(
    (await readJson<{ providers: Array<{ id: string }> }>(h.portableFile)).providers.map(
      ({ id }) => id,
    ),
    [provider.id],
  );
});

test("a first upgrade with an existing portable file repairs its missing providers field", async (t) => {
  const h = await harness(t, { workspaces: [], seeded: true });
  await fs.mkdir(path.dirname(h.portableFile), { recursive: true });
  await fs.writeFile(
    h.portableFile,
    JSON.stringify({ providerIdAliases: {}, mcpServers: [], skills: [] }, null, 2),
    "utf-8",
  );

  assert.deepEqual(await h.store.listProviders(), []);
  assert.equal(
    typeof (await readJson<{ aidenDirMigratedAt: number }>(h.localFile)).aidenDirMigratedAt,
    "number",
  );
  assert.deepEqual((await readJson<{ providers: unknown[] }>(h.portableFile)).providers, []);
});

test("malformed provider data does not crash startup or overwrite the portable file", async (t) => {
  const h = await harness(t);
  await fs.mkdir(path.dirname(h.portableFile), { recursive: true });
  const malformed = JSON.stringify(
    { providers: [null], providerIdAliases: {}, mcpServers: [], skills: [] },
    null,
    2,
  );
  await fs.writeFile(h.portableFile, malformed, "utf-8");

  assert.deepEqual(await h.store.listProviders(), []);
  assert.equal(await h.store.portableConfigSafeForCredentialReconciliation(), false);
  assert.equal(await h.store.providerLegacyCredentialMigrationReady(), false);
  assert.equal(h.secrets.migrateCalls, 0, "unsafe aliases cannot authorize legacy key migration");
  assert.equal(await fs.readFile(h.portableFile, "utf-8"), malformed);
  await h.stores.portable.reload();
  assert.deepEqual(await h.store.listProviders(), []);
  await assert.rejects(
    h.store.saveSkill({
      id: "s1",
      name: "S",
      description: "d",
      instructions: "i",
      enabled: true,
    }),
    /Config migration is deferred/u,
  );
  assert.equal(await fs.readFile(h.portableFile, "utf-8"), malformed);
});

test("already-migrated malformed portable state blocks every config write", async (t) => {
  const local = {
    workspaces: [],
    seeded: true,
    aidenDirMigratedAt: Date.now(),
  };
  const h = await harness(t, local);
  await fs.mkdir(path.dirname(h.portableFile), { recursive: true });
  const malformed = JSON.stringify(
    { providers: [null], providerIdAliases: {}, mcpServers: [], skills: [] },
    null,
    2,
  );
  await fs.writeFile(h.portableFile, malformed, "utf-8");

  assert.deepEqual(await h.store.listProviders(), []);
  await assert.rejects(h.store.setSettings({ exaEnabled: true }), /migration is deferred/iu);
  await assert.rejects(
    h.store.saveWorkspace({
      id: "blocked",
      name: "Blocked",
      permission: "ask",
      folderPath: "/blocked",
      createdAt: 1,
      updatedAt: 1,
    }),
    /migration is deferred/iu,
  );
  await assert.rejects(
    h.store.saveSkill({
      id: "blocked",
      name: "Blocked",
      description: "",
      instructions: "",
      enabled: true,
    }),
    /migration is deferred/iu,
  );

  assert.equal(await fs.readFile(h.portableFile, "utf-8"), malformed);
  assert.deepEqual(await readJson(h.localFile), local);
  await assert.rejects(fs.stat(h.settingsFile), { code: "ENOENT" });
});

test("an active provider ID is never redirected through an alias", async (t) => {
  const h = await harness(t, {
    workspaces: [],
    seeded: true,
    aidenDirMigratedAt: Date.now(),
  });
  await fs.mkdir(path.dirname(h.portableFile), { recursive: true });
  const intent = splitStoredProvider(provider).intent;
  const raw = JSON.stringify({
    providers: [intent],
    providerIdAliases: { [intent.id]: "custom:replacement" },
    mcpServers: [],
    skills: [],
  });
  await fs.writeFile(h.portableFile, raw, "utf-8");

  const [listed] = await h.store.listProviders();
  assert.equal(listed.id, intent.id);
  assert.equal(await h.store.resolveProviderId(intent.id), intent.id);
  await assert.rejects(h.store.setSettings({ exaEnabled: true }), /migration is deferred/iu);
  assert.equal(await fs.readFile(h.portableFile, "utf-8"), raw);
});

test("malformed portable MCP and skill entries stay byte-identical and read as empty", async (t) => {
  for (const field of ["mcpServers", "skills"] as const) {
    const h = await harness(t, {
      workspaces: [],
      seeded: true,
      aidenDirMigratedAt: Date.now(),
    });
    await fs.mkdir(path.dirname(h.portableFile), { recursive: true });
    const raw = JSON.stringify({
      providers: [],
      providerIdAliases: {},
      mcpServers: field === "mcpServers" ? [null] : [],
      skills: field === "skills" ? [null] : [],
    });
    await fs.writeFile(h.portableFile, raw, "utf-8");

    assert.deepEqual(
      field === "mcpServers" ? await h.store.listMcpServers() : await h.store.listSkills(),
      [],
    );
    assert.equal(await fs.readFile(h.portableFile, "utf-8"), raw);
    await assert.rejects(
      h.store.saveSkill({
        id: "safe",
        name: "Safe",
        description: "",
        instructions: "",
        enabled: true,
      }),
      /(?:Portable config is malformed|Config migration is deferred|schema is not safe)/u,
    );
    assert.equal(await fs.readFile(h.portableFile, "utf-8"), raw);
  }
});

test("credential reconciliation reloads authoritative portable config from disk", async (t) => {
  const h = await harness(t);
  assert.deepEqual(await h.store.listMcpServers(), []);
  const server = {
    id: "authoritative-server",
    name: "Authoritative",
    transport: "stdio" as const,
    command: "mcp-authoritative",
    enabled: true,
  };
  await fs.writeFile(
    h.portableFile,
    JSON.stringify(
      {
        providers: [],
        providerIdAliases: {},
        mcpServers: [server],
        skills: [],
      },
      null,
      2,
    ),
    "utf-8",
  );

  assert.equal(await h.store.portableConfigSafeForCredentialReconciliation(), true);
  assert.deepEqual(await h.store.listMcpServers(), [server]);
});

test("saved legacy SSE MCP servers are dropped on load without discarding the other servers", async (t) => {
  const h = await harness(t, { workspaces: [], seeded: true, aidenDirMigratedAt: Date.now() });
  const kept = {
    id: "kept",
    name: "Kept",
    transport: "http" as const,
    url: "https://tools.test/mcp",
    enabled: true,
  };
  await fs.mkdir(path.dirname(h.portableFile), { recursive: true });
  await fs.writeFile(
    h.portableFile,
    JSON.stringify({
      providers: [],
      providerIdAliases: {},
      mcpServers: [
        {
          id: "legacy",
          name: "Legacy",
          transport: "sse",
          url: "https://legacy.test/sse",
          enabled: true,
        },
        kept,
      ],
      skills: [],
    }),
    "utf-8",
  );

  assert.deepEqual(await h.store.listMcpServers(), [kept]);
  assert.deepEqual(
    await h.store.retiredMcpServerIds(),
    ["legacy"],
    "the dropped server's id is reported for credential cleanup",
  );
  const added = {
    id: "added",
    name: "Added",
    transport: "stdio" as const,
    command: "mcp-added",
    enabled: true,
  };
  await h.store.saveMcpServer(added);
  const saved = await readJson<{ mcpServers: Array<{ id: string }> }>(h.portableFile);
  assert.deepEqual(
    saved.mcpServers.map(({ id }) => id),
    ["kept", "added"],
  );
  assert.deepEqual(
    await h.store.retiredMcpServerIds(),
    ["legacy"],
    "a write that dropped the entry keeps its id until cleanup",
  );
  h.store.forgetRetiredMcpServerIds(["legacy"]);
  assert.deepEqual(await h.store.retiredMcpServerIds(), []);
});

test("duplicate portable MCP and skill IDs are rejected as ambiguous identities", async (t) => {
  const validMcp = {
    id: "duplicate",
    name: "One",
    transport: "stdio" as const,
    command: "one",
    enabled: true,
  };
  const validSkill = {
    id: "duplicate",
    name: "One",
    description: "",
    instructions: "",
    enabled: true,
  };
  for (const field of ["mcpServers", "skills"] as const) {
    const h = await harness(t, {
      workspaces: [],
      seeded: true,
      aidenDirMigratedAt: Date.now(),
    });
    await fs.mkdir(path.dirname(h.portableFile), { recursive: true });
    const raw = JSON.stringify({
      providers: [],
      providerIdAliases: {},
      mcpServers:
        field === "mcpServers" ? [validMcp, { ...validMcp, name: "Two", command: "two" }] : [],
      skills:
        field === "skills" ? [validSkill, { ...validSkill, name: "Two", instructions: "two" }] : [],
    });
    await fs.writeFile(h.portableFile, raw, "utf-8");

    assert.deepEqual(
      field === "mcpServers" ? await h.store.listMcpServers() : await h.store.listSkills(),
      [],
    );
    assert.equal(await fs.readFile(h.portableFile, "utf-8"), raw);
  }
});

test("duplicate provider IDs are rejected before one endpoint can borrow another cache", async (t) => {
  const h = await harness(t, {
    workspaces: [],
    seeded: true,
    aidenDirMigratedAt: Date.now(),
  });
  const intent = splitStoredProvider(provider).intent;
  await fs.mkdir(path.dirname(h.portableFile), { recursive: true });
  const raw = JSON.stringify({
    providers: [intent, { ...intent, baseUrl: "http://different-host:1234/v1" }],
    providerIdAliases: {},
    mcpServers: [],
    skills: [],
  });
  await fs.writeFile(h.portableFile, raw, "utf-8");
  await fs.writeFile(
    h.cacheFile,
    JSON.stringify({ byProvider: { [provider.id]: { models: provider.models } } }),
    "utf-8",
  );

  assert.deepEqual(await h.store.listProviders(), []);
  assert.equal(await fs.readFile(h.portableFile, "utf-8"), raw);
});

test("valid-JSON malformed local roots are normalized before startup reads", async (t) => {
  for (const malformed of [null, []] as const) {
    const h = await harness(t, malformed);

    assert.deepEqual(await h.store.listProviders(), []);
    assert.equal((await h.store.listWorkspaces()).length, 1);
    assert.deepEqual(await h.store.getSettings(), {
      ...UPGRADED_APPROVAL_MODE,
      compactionEngine: "llm",
      webSearch: expectedWebSearchSettings(false),
    });
  }
});

test("unsafe workspace records are hidden without rewriting the local source", async (t) => {
  for (const workspaces of [
    [{}],
    [
      {
        id: "duplicate",
        name: "One",
        folderPath: "/first",
        permission: "full",
        createdAt: 1,
        updatedAt: 1,
      },
      {
        id: "duplicate",
        name: "Two",
        folderPath: "/second",
        permission: "none",
        createdAt: 2,
        updatedAt: 2,
      },
    ],
  ] as const) {
    const raw = JSON.stringify({
      workspaces,
      seeded: true,
      aidenDirMigratedAt: Date.now(),
    });
    const h = await harness(t);
    await fs.writeFile(h.localFile, raw, "utf-8");

    assert.deepEqual(await h.store.listWorkspaces(), []);
    assert.equal(await h.store.getWorkspace("duplicate"), undefined);
    assert.equal(await fs.readFile(h.localFile, "utf-8"), raw);
    await assert.rejects(
      h.store.saveWorkspace({
        id: "blocked",
        name: "Blocked",
        permission: "ask",
        createdAt: 1,
        updatedAt: 1,
      }),
      /Config migration is deferred/u,
    );
    assert.equal(await fs.readFile(h.localFile, "utf-8"), raw);
  }
});

test("duplicate workspace IDs never route one record's path through another", async (t) => {
  const legacy = {
    workspaces: [
      {
        id: "duplicate",
        name: "One",
        folderPath: "/first",
        permission: "full",
        createdAt: 1,
        updatedAt: 1,
      },
      {
        id: "duplicate",
        name: "Two",
        folderPath: "/second",
        permission: "none",
        createdAt: 2,
        updatedAt: 2,
      },
    ],
    seeded: true,
    aidenDirMigratedAt: Date.now(),
  };
  const h = await harness(t, legacy);

  const workspaces = await h.store.listWorkspaces();

  assert.deepEqual(workspaces, []);
  assert.equal(await h.store.getWorkspace("duplicate"), undefined);
  assert.deepEqual(await readJson(h.localFile), legacy);
});

test("deferred migration leaves an unarchived corrupt legacy source read-only", async (t) => {
  const h = await harness(t);
  const brokenLegacy = '{ "providers": [broken legacy] }';
  await fs.writeFile(h.localFile, brokenLegacy, "utf-8");
  await fs.mkdir(path.dirname(h.portableFile), { recursive: true });
  await fs.writeFile(h.portableFile, "null", "utf-8");

  assert.deepEqual(await h.store.listProviders(), []);
  assert.deepEqual(await h.store.listWorkspaces(), []);
  assert.equal(await fs.readFile(h.localFile, "utf-8"), brokenLegacy);
  await assert.rejects(
    h.store.saveWorkspace({
      id: "blocked",
      name: "Blocked",
      permission: "ask",
      createdAt: 1,
      updatedAt: 1,
    }),
    /Config migration is deferred/u,
  );
  assert.equal(await fs.readFile(h.localFile, "utf-8"), brokenLegacy);
  await assert.rejects(
    fs.stat(`${h.localFile}${LEGACY_CONFIG_ARCHIVE_SUFFIX}`),
    (error: NodeJS.ErrnoException) => error.code === "ENOENT",
  );
});

test("valid-JSON malformed settings roots are normalized before reads and writes", async (t) => {
  for (const malformed of [null, [], { settings: null }] as const) {
    const h = await harness(t, {
      workspaces: [],
      seeded: true,
      aidenDirMigratedAt: Date.now(),
    });
    await fs.writeFile(h.settingsFile, JSON.stringify(malformed), "utf-8");

    assert.deepEqual(await h.store.getSettings(), {
      ...UPGRADED_APPROVAL_MODE,
      compactionEngine: "llm",
      webSearch: expectedWebSearchSettings(false),
    });
    assert.equal(
      (await h.store.setSettings({ lastProviderId: "custom:test" })).lastProviderId,
      "custom:test",
    );
  }
});

test("invalid settings JSON boots with defaults but remains read-only", async (t) => {
  const h = await harness(t, {
    workspaces: [],
    seeded: true,
    aidenDirMigratedAt: Date.now(),
  });
  const broken = '{ "settings": { "keybindings": [broken] } }';
  await fs.writeFile(h.settingsFile, broken, "utf-8");

  assert.deepEqual(await h.store.getSettings(), { compactionEngine: "llm" });
  await assert.rejects(h.store.setSettings({ exaEnabled: true }), /does not parse/u);
  assert.equal(await fs.readFile(h.settingsFile, "utf-8"), broken);
});

test("malformed legacy settings are normalized before same-process consumers run", async (t) => {
  const h = await harness(t, {
    providers: [],
    settings: "bad",
    workspaces: [],
    seeded: true,
  });

  assert.deepEqual(await h.store.getSettings(), {
    ...UPGRADED_APPROVAL_MODE,
    compactionEngine: "llm",
    webSearch: expectedWebSearchSettings(false),
  });
  assert.deepEqual(await h.store.setGoogleThinkingLevel("gemini-test", "high"), {
    ...UPGRADED_APPROVAL_MODE,
    compactionEngine: "llm",
    googleThinkingByModel: { "gemini-test": "high" },
    webSearch: expectedWebSearchSettings(false),
  });
});

test("valid-JSON malformed model-cache roots cannot block migrated startup", async (t) => {
  for (const malformed of [null, { byProvider: null }] as const) {
    const h = await harness(t, {
      workspaces: [],
      seeded: true,
      aidenDirMigratedAt: Date.now(),
    });
    await fs.mkdir(path.dirname(h.portableFile), { recursive: true });
    await fs.writeFile(
      h.portableFile,
      JSON.stringify(
        {
          providers: [splitStoredProvider(provider).intent],
          providerIdAliases: {},
          mcpServers: [],
          skills: [],
        },
        null,
        2,
      ),
      "utf-8",
    );
    await fs.writeFile(h.cacheFile, JSON.stringify(malformed), "utf-8");

    const [listed] = await h.store.listProviders();
    assert.equal(listed.id, provider.id);
    assert.deepEqual(listed.models, []);
  }
});

test("malformed nested model metadata is dropped before renderer consumers see it", async (t) => {
  const h = await harness(t, {
    workspaces: [],
    seeded: true,
    aidenDirMigratedAt: Date.now(),
  });
  await fs.mkdir(path.dirname(h.portableFile), { recursive: true });
  await fs.writeFile(
    h.portableFile,
    JSON.stringify({
      providers: [splitStoredProvider(provider).intent],
      providerIdAliases: {},
      mcpServers: [],
      skills: [],
    }),
    "utf-8",
  );
  await fs.writeFile(
    h.cacheFile,
    JSON.stringify({
      byProvider: {
        [provider.id]: {
          models: provider.models,
          modelMetadata: {
            [provider.models[0]]: {
              source: "provider",
              thinkingLevels: { length: 1 },
            },
          },
        },
      },
    }),
    "utf-8",
  );

  const [listed] = await h.store.listProviders();

  assert.deepEqual(listed.models, provider.models);
  assert.equal(listed.modelMetadata, undefined);
});

test("malformed metadata embedded directly in portable intent cannot reach consumers", async (t) => {
  const h = await harness(t, {
    workspaces: [],
    seeded: true,
    aidenDirMigratedAt: Date.now(),
  });
  await fs.mkdir(path.dirname(h.portableFile), { recursive: true });
  await fs.writeFile(
    h.portableFile,
    JSON.stringify({
      providers: [
        {
          ...splitStoredProvider(provider).intent,
          modelMetadata: {
            bad: { source: "provider", thinkingLevels: { length: 1 } },
          },
        },
      ],
      providerIdAliases: {},
      mcpServers: [],
      skills: [],
    }),
    "utf-8",
  );

  const [listed] = await h.store.listProviders();

  assert.deepEqual(listed.models, []);
  assert.equal(listed.modelMetadata, undefined);
});

test("blank and duplicate cached model IDs are removed before renderer consumers see them", async (t) => {
  const h = await harness(t, {
    workspaces: [],
    seeded: true,
    aidenDirMigratedAt: Date.now(),
  });
  await fs.mkdir(path.dirname(h.portableFile), { recursive: true });
  await fs.writeFile(
    h.portableFile,
    JSON.stringify({
      providers: [splitStoredProvider(provider).intent],
      providerIdAliases: {},
      mcpServers: [],
      skills: [],
    }),
    "utf-8",
  );
  await fs.writeFile(
    h.cacheFile,
    JSON.stringify({
      byProvider: {
        [provider.id]: {
          models: ["", "qwen3-8b", "qwen3-8b", 7],
        },
      },
    }),
    "utf-8",
  );

  const [listed] = await h.store.listProviders();

  assert.deepEqual(listed.models, ["qwen3-8b"]);
});

test("setSettings remaps a legacy lastProviderId through the portable aliases", async (t) => {
  const h = await harness(t, {
    providers: [{ ...untouchedPreset, baseUrl: "https://proxy.internal/v1" }],
    settings: {},
    seeded: true,
  });
  const [listed] = await h.store.listProviders();

  const settings = await h.store.setSettings({ lastProviderId: "openai" });
  assert.equal(settings.lastProviderId, listed.id);
});

test("resolveProviderId reads the aliases from the portable file", async (t) => {
  const h = await harness(t, {
    providers: [],
    providerIdAliases: { ancient: "custom-ancient" },
    settings: {},
    seeded: true,
  });

  assert.equal(await h.store.resolveProviderId("ancient"), "custom-ancient");
  assert.equal(await h.store.resolveProviderId(undefined), undefined);
});

test("provider migration compresses a maximum-depth alias graph before publication", async (t) => {
  const h = await harness(t, {
    workspaces: [],
    seeded: true,
    aidenDirMigratedAt: Date.now(),
  });
  const sourceId = "legacy-provider";
  const aliases = Object.fromEntries(
    Array.from({ length: 256 }, (_, index) => [
      `old-${index}`,
      index === 255 ? sourceId : `old-${index + 1}`,
    ]),
  );
  await fs.mkdir(path.dirname(h.portableFile), { recursive: true });
  await fs.writeFile(
    h.portableFile,
    JSON.stringify({
      providers: [splitStoredProvider({ ...provider, id: sourceId }).intent],
      providerIdAliases: aliases,
      mcpServers: [],
      skills: [],
    }),
    "utf-8",
  );

  const [listed] = await h.store.listProviders();
  const saved = await readJson<{
    providerIdAliases: Record<string, string>;
  }>(h.portableFile);
  assert.equal(listed.id, `custom:${sourceId}`);
  assert.equal(isProviderAliasMap(saved.providerIdAliases), true);
  assert.equal(saved.providerIdAliases["old-0"], listed.id);
  assert.equal(saved.providerIdAliases[sourceId], listed.id);
});

test("provider migration never publishes beyond the maximum alias count", async (t) => {
  const h = await harness(t, {
    workspaces: [],
    seeded: true,
    aidenDirMigratedAt: Date.now(),
  });
  const sourceId = "legacy-at-capacity";
  const aliases = Object.fromEntries(
    Array.from({ length: 4_096 }, (_, index) => [`old-${index}`, `custom:historical-${index}`]),
  );
  await fs.mkdir(path.dirname(h.portableFile), { recursive: true });
  const raw = JSON.stringify({
    providers: [splitStoredProvider({ ...provider, id: sourceId }).intent],
    providerIdAliases: aliases,
    mcpServers: [],
    skills: [],
  });
  await fs.writeFile(h.portableFile, raw, "utf-8");

  const [listed] = await h.store.listProviders();
  assert.equal(listed.id, sourceId);
  assert.equal(await fs.readFile(h.portableFile, "utf-8"), raw);
});

test("alias chains resolve fully and re-home oldest cache and secret data", async (t) => {
  const h = await harness(t, {
    workspaces: [],
    seeded: true,
    aidenDirMigratedAt: Date.now(),
  });
  const target = { ...provider, id: "custom:target" };
  await fs.mkdir(path.dirname(h.portableFile), { recursive: true });
  await fs.writeFile(
    h.portableFile,
    JSON.stringify({
      providers: [splitStoredProvider(target).intent],
      providerIdAliases: {
        ancient: "legacy",
        legacy: target.id,
      },
      mcpServers: [],
      skills: [],
    }),
    "utf-8",
  );
  await fs.writeFile(
    h.cacheFile,
    JSON.stringify({
      byProvider: {
        ancient: {
          models: ["oldest-model"],
          modelMetadata: { "oldest-model": { source: "provider" } },
        },
      },
    }),
    "utf-8",
  );
  const secrets = fakeSecrets({ ancient: "oldest-key" });
  const store = createConfigStore(h.stores, secrets.port);

  const [listed] = await store.listProviders();

  assert.equal(await store.resolveProviderId("ancient"), target.id);
  assert.deepEqual(listed.legacyIds, ["ancient", "legacy"]);
  assert.deepEqual(listed.models, ["oldest-model"]);
  assert.equal(listed.hasKey, true);
  assert.equal(secrets.keys.ancient, undefined);
  assert.equal(secrets.keys[target.id], "oldest-key");
  const cache = await readJson<{ byProvider: Record<string, unknown> }>(h.cacheFile);
  assert.equal(cache.byProvider.ancient, undefined);
  assert.deepEqual(cache.byProvider[target.id], {
    models: ["oldest-model"],
    modelMetadata: { "oldest-model": { source: "provider" } },
  });
});

test("provider normalization keeps the nearest alias cache and resolves remembered chains", async (t) => {
  const nearProvider = {
    ...provider,
    id: "near",
    models: ["embedded"],
  };
  const h = await harness(t, {
    providers: [nearProvider],
    providerIdAliases: { ancient: "near" },
    settings: { lastProviderId: "ancient" },
    workspaces: [],
    seeded: true,
  });
  await fs.writeFile(
    h.cacheFile,
    JSON.stringify({
      byProvider: {
        near: { models: ["fresh-near"] },
        ancient: { models: ["stale-ancestor"] },
      },
    }),
    "utf-8",
  );

  const [listed] = await h.store.listProviders();

  assert.equal(listed.id, "custom:near");
  assert.deepEqual(listed.models, ["fresh-near"]);
  assert.equal((await h.store.getSettings()).lastProviderId, listed.id);
  const cache = await readJson<{ byProvider: Record<string, unknown> }>(h.cacheFile);
  assert.deepEqual(cache.byProvider[listed.id], {
    models: ["fresh-near"],
    modelMetadata: provider.modelMetadata,
  });
  assert.equal(cache.byProvider.near, undefined);
  assert.equal(cache.byProvider.ancient, undefined);
});

test("alias lookup never reads inherited object properties", async (t) => {
  const h = await harness(t, {
    providers: [],
    providerIdAliases: {},
    settings: {},
    workspaces: [],
    seeded: true,
  });

  assert.equal(await h.store.resolveProviderId("toString"), "toString");
  assert.equal(
    (await h.store.setSettings({ lastProviderId: "toString" })).lastProviderId,
    "toString",
  );
});

test("prototype-sensitive provider IDs retain their local model cache", async (t) => {
  const h = await harness(t, {
    workspaces: [],
    seeded: true,
    aidenDirMigratedAt: Date.now(),
  });
  const prototypeProvider = { ...provider, id: "__proto__" };
  await fs.mkdir(path.dirname(h.portableFile), { recursive: true });
  await fs.writeFile(
    h.portableFile,
    JSON.stringify({
      providers: [splitStoredProvider(prototypeProvider).intent],
      providerIdAliases: {},
      mcpServers: [],
      skills: [],
    }),
    "utf-8",
  );
  await fs.writeFile(
    h.cacheFile,
    JSON.stringify({
      byProvider: {
        ["__proto__"]: { models: ["prototype-model"] },
      },
    }),
    "utf-8",
  );

  const [listed] = await h.store.listProviders();

  assert.equal(listed.id, "custom:__proto__");
  assert.deepEqual(listed.legacyIds, ["__proto__"]);
  assert.deepEqual(listed.models, ["prototype-model"]);
  assert.equal(listed.hasKey, false);
  assert.equal(h.secrets.keys[listed.id], undefined);
  assert.deepEqual(
    (await readJson<{ byProvider: Record<string, unknown> }>(h.cacheFile)).byProvider[listed.id],
    { models: ["prototype-model"] },
  );
});

test("relative workspace paths stay hidden and block local writes", async (t) => {
  const unsafe = {
    workspaces: [
      {
        id: "relative",
        name: "Relative",
        permission: "full",
        folderPath: ".",
        managedWorktree: {
          repositoryPath: ".",
          worktreePath: ".",
          branch: "main",
          createdFromHead: "abc",
        },
        createdAt: 1,
        updatedAt: 1,
      },
    ],
    seeded: true,
    aidenDirMigratedAt: Date.now(),
  };
  const h = await harness(t, unsafe);

  assert.deepEqual(await h.store.listWorkspaces(), []);
  await assert.rejects(
    h.store.saveWorkspace({
      id: "safe",
      name: "Safe",
      permission: "ask",
      folderPath: "/safe",
      createdAt: 1,
      updatedAt: 1,
    }),
    /Config migration is deferred/u,
  );
  assert.deepEqual(await readJson(h.localFile), unsafe);
});

test("malformed known settings fields are dropped before type-assuming consumers", async (t) => {
  const h = await harness(t, {
    workspaces: [],
    seeded: true,
    aidenDirMigratedAt: Date.now(),
  });
  await fs.writeFile(
    h.settingsFile,
    JSON.stringify({
      settings: {
        profileName: { bad: true },
        exaEnabled: "yes",
        showLocalModelReasoning: "yes",
        aidenLiveEnabled: "off",
        aidenLiveButtonVisible: 0,
        lastProviderId: 7,
        futureSetting: { retained: true },
      },
    }),
    "utf-8",
  );

  assert.deepEqual(await h.store.getSettings(), {
    ...UPGRADED_APPROVAL_MODE,
    compactionEngine: "llm",
    futureSetting: { retained: true },
    webSearch: expectedWebSearchSettings(false),
  });
});

test("local reasoning visibility is a durable boolean presentation preference", async (t) => {
  const h = await harness(t);

  assert.equal((await h.store.getSettings()).showLocalModelReasoning, undefined);
  assert.equal(
    (await h.store.setSettings({ showLocalModelReasoning: false })).showLocalModelReasoning,
    false,
  );

  const next = createConfigStore(
    createPortableConfigStores(
      () => path.dirname(h.portableFile),
      () => path.dirname(h.localFile),
    ),
    fakeSecrets().port,
  );
  assert.equal((await next.getSettings()).showLocalModelReasoning, false);
});

test("Aiden Live switches default on and persist an explicit off", async (t) => {
  const h = await harness(t);

  const initial = await h.store.getSettings();
  assert.equal(initial.aidenLiveEnabled, undefined);
  assert.equal(initial.aidenLiveButtonVisible, undefined);
  await h.store.setSettings({ aidenLiveEnabled: false, aidenLiveButtonVisible: false });

  const next = createConfigStore(
    createPortableConfigStores(
      () => path.dirname(h.portableFile),
      () => path.dirname(h.localFile),
    ),
    fakeSecrets().port,
  );
  const reloaded = await next.getSettings();
  assert.equal(reloaded.aidenLiveEnabled, false);
  assert.equal(reloaded.aidenLiveButtonVisible, false);
});

test("future nested settings versions survive unrelated writes", async (t) => {
  const h = await harness(t, {
    workspaces: [],
    seeded: true,
    aidenDirMigratedAt: Date.now(),
  });
  const appearance = { version: 2, mode: "future", futurePalette: { accent: "#abcdef" } };
  const keybindings = {
    version: 2,
    commands: { "future.command": { binding: "Command+Shift+Y" } },
  };
  const assistant = { enabled: true, futureMode: "ambient" };
  const googleThinkingByModel = { "future-google": "ultra" };
  const codexThinkingByModel = { "future-codex": "ultra" };
  const anthropicThinkingByModel = { "future-anthropic": "ultra" };
  const providerThinkingByModel = { "future-provider": { "future-model": "ultra" } };
  await fs.writeFile(
    h.settingsFile,
    JSON.stringify({
      settings: {
        appearance,
        keybindings,
        assistant,
        voiceProvider: "future-voice",
        chatTitleProviderId: "future-title-policy",
        scheduledDefaultMode: "future-mode",
        scheduledDefaultPermission: "future-permission",
        googleThinkingByModel,
        codexThinkingByModel,
        anthropicThinkingByModel,
        providerThinkingByModel,
      },
    }),
    "utf-8",
  );

  await h.store.setSettings({ exaEnabled: true });

  const saved = (await readJson<{ settings: Record<string, unknown> }>(h.settingsFile)).settings;
  assert.deepEqual(saved.appearance, appearance);
  assert.deepEqual(saved.keybindings, keybindings);
  assert.equal((saved.assistant as Record<string, unknown>).futureMode, "ambient");
  assert.deepEqual(saved.googleThinkingByModel, googleThinkingByModel);
  assert.deepEqual(saved.codexThinkingByModel, codexThinkingByModel);
  assert.deepEqual(saved.anthropicThinkingByModel, anthropicThinkingByModel);
  assert.deepEqual(saved.providerThinkingByModel, providerThinkingByModel);
  assert.equal(saved.voiceProvider, "future-voice");
  assert.equal(saved.chatTitleProviderId, "future-title-policy");
  assert.equal(saved.scheduledDefaultMode, "future-mode");
  assert.equal(saved.scheduledDefaultPermission, "future-permission");
  assert.equal(saved.exaEnabled, true);

  const runtime = await h.store.getSettings();
  assert.equal((runtime.assistant as unknown as Record<string, unknown>).futureMode, undefined);
  assert.equal(runtime.googleThinkingByModel, undefined);
  assert.equal(runtime.codexThinkingByModel, undefined);
  assert.equal(runtime.anthropicThinkingByModel, undefined);
  assert.equal(runtime.providerThinkingByModel, undefined);
  assert.equal(runtime.voiceProvider, undefined);
  assert.equal(runtime.chatTitleProviderId, undefined);
  assert.equal(runtime.scheduledDefaultMode, undefined);
  assert.equal(runtime.scheduledDefaultPermission, undefined);

  await h.store.setSettings({ assistant: assistantConfig });
  await h.store.setGoogleThinkingLevel("known-google", "high");
  await h.store.setCodexThinkingLevel("known-codex", "xhigh");
  await h.store.setAnthropicThinkingLevel("known-anthropic", "max");
  await h.store.setProviderThinkingLevel("opencode-go", "ox-alpha-free", "high");

  const edited = (await readJson<{ settings: Record<string, unknown> }>(h.settingsFile)).settings;
  assert.equal((edited.assistant as Record<string, unknown>).futureMode, "ambient");
  assert.equal((edited.googleThinkingByModel as Record<string, unknown>)["future-google"], "ultra");
  assert.equal((edited.codexThinkingByModel as Record<string, unknown>)["future-codex"], "ultra");
  assert.equal(
    (edited.anthropicThinkingByModel as Record<string, unknown>)["future-anthropic"],
    "ultra",
  );
  assert.deepEqual((edited.providerThinkingByModel as Record<string, unknown>)["future-provider"], {
    "future-model": "ultra",
  });
  const editedRuntime = await h.store.getSettings();
  assert.equal(editedRuntime.googleThinkingByModel?.["known-google"], "high");
  assert.equal(editedRuntime.codexThinkingByModel?.["known-codex"], "xhigh");
  assert.equal(editedRuntime.anthropicThinkingByModel?.["known-anthropic"], "max");
  assert.equal(editedRuntime.providerThinkingByModel?.["opencode-go"]?.["ox-alpha-free"], "high");
});

test("editing MCP servers and skills preserves unknown future fields", async (t) => {
  const h = await harness(t, {
    workspaces: [],
    seeded: true,
    aidenDirMigratedAt: Date.now(),
  });
  await fs.mkdir(path.dirname(h.portableFile), { recursive: true });
  await fs.writeFile(
    h.portableFile,
    JSON.stringify({
      providers: [],
      providerIdAliases: {},
      mcpServers: [
        {
          id: "future-server",
          name: "Old",
          transport: "stdio",
          command: "old",
          enabled: true,
          futurePolicy: { mode: "strict" },
        },
      ],
      skills: [
        {
          id: "future-skill",
          name: "Old",
          description: "",
          instructions: "",
          enabled: true,
          futureMetadata: { owner: "newer-aiden" },
        },
      ],
    }),
    "utf-8",
  );

  await h.store.saveMcpServer({
    id: "future-server",
    name: "New",
    transport: "stdio",
    command: "new",
    enabled: true,
  });
  await h.store.saveSkill({
    id: "future-skill",
    name: "New",
    description: "",
    instructions: "updated",
    enabled: true,
  });

  const portable = await readJson<{
    mcpServers: Array<Record<string, unknown>>;
    skills: Array<Record<string, unknown>>;
  }>(h.portableFile);
  assert.deepEqual(portable.mcpServers[0].futurePolicy, { mode: "strict" });
  assert.deepEqual(portable.skills[0].futureMetadata, { owner: "newer-aiden" });
});

test("prototype-sensitive model IDs survive all thinking-preference reads and writes", async (t) => {
  const h = await harness(t, {
    workspaces: [],
    seeded: true,
    aidenDirMigratedAt: Date.now(),
  });
  await fs.writeFile(
    h.settingsFile,
    JSON.stringify({
      settings: {
        googleThinkingByModel: { ["__proto__"]: "high" },
        codexThinkingByModel: { ["__proto__"]: "xhigh" },
        anthropicThinkingByModel: { ["__proto__"]: "max" },
      },
    }),
    "utf-8",
  );

  const loaded = await h.store.getSettings();
  assert.equal(loaded.googleThinkingByModel?.["__proto__"], "high");
  assert.equal(loaded.codexThinkingByModel?.["__proto__"], "xhigh");
  assert.equal(loaded.anthropicThinkingByModel?.["__proto__"], "max");

  await h.store.setGoogleThinkingLevel("__proto__", "low");
  await h.store.setCodexThinkingLevel("__proto__", "medium");
  await h.store.setAnthropicThinkingLevel("__proto__", "off");

  const saved = await h.store.getSettings();
  assert.equal(saved.googleThinkingByModel?.["__proto__"], "low");
  assert.equal(saved.codexThinkingByModel?.["__proto__"], "medium");
  assert.equal(saved.anthropicThinkingByModel?.["__proto__"], "off");
});

// ── Hand-edited file safety ──────────────────────────────────────────────────

// The regression: ensureSeeded used to write the portable file unconditionally,
// so a JSON typo was replaced with empty defaults by merely launching the app —
// no user action required. Migration alone was not enough to cover this.
test("launching the app does not destroy a portable file with a JSON typo", async (t) => {
  const h = await harness(t);
  await fs.mkdir(path.dirname(h.portableFile), { recursive: true });
  const handWritten = '{\n  "providers": [{ "id": "custom:mine" }],  <-- typo\n}';
  await fs.writeFile(h.portableFile, handWritten, "utf-8");

  await h.store.listSkills();

  assert.equal(await fs.readFile(h.portableFile, "utf-8"), handWritten);
  assert.equal(await h.store.portableConfigSafeForCredentialReconciliation(), false);
});

test("an already-migrated corrupt portable file cannot be overwritten by a UI write", async (t) => {
  const h = await harness(t, {
    workspaces: [],
    seeded: true,
    aidenDirMigratedAt: Date.now(),
  });
  await fs.mkdir(path.dirname(h.portableFile), { recursive: true });
  const broken = '{ "providers": [broken] }';
  await fs.writeFile(h.portableFile, broken, "utf-8");

  assert.deepEqual(await h.store.listSkills(), []);
  await assert.rejects(
    h.store.saveSkill({
      id: "blocked",
      name: "Blocked",
      description: "",
      instructions: "",
      enabled: true,
    }),
    /Config migration is deferred/u,
  );
  assert.equal(await fs.readFile(h.portableFile, "utf-8"), broken);
});

test("a JSON typo introduced after startup stays write-protected after reload", async (t) => {
  const h = await harness(t);
  await h.store.listSkills();
  const broken = '{ "providers": [broken after startup] }';
  await fs.writeFile(h.portableFile, broken, "utf-8");
  await h.stores.portable.reload();

  assert.deepEqual(await h.store.listSkills(), []);
  await assert.rejects(
    h.store.saveSkill({
      id: "blocked",
      name: "Blocked",
      description: "",
      instructions: "",
      enabled: true,
    }),
    /Portable config contains invalid JSON/u,
  );
  assert.equal(await fs.readFile(h.portableFile, "utf-8"), broken);
});

test("a JSON typo introduced after startup is blocked without an explicit reload", async (t) => {
  const h = await harness(t);
  await h.store.listSkills();
  const broken = '{ "providers": [broken while focused] }';
  await fs.writeFile(h.portableFile, broken, "utf-8");

  await assert.rejects(
    h.store.saveSkill({
      id: "blocked",
      name: "Blocked",
      description: "",
      instructions: "",
      enabled: true,
    }),
    /does not parse/u,
  );
  assert.equal(await fs.readFile(h.portableFile, "utf-8"), broken);
});

test("a write after a JSON typo is blocked without touching the source", async (t) => {
  const h = await harness(t);
  await fs.mkdir(path.dirname(h.portableFile), { recursive: true });
  const handWritten = '{ "providers": [broken] }';
  await fs.writeFile(h.portableFile, handWritten, "utf-8");

  await assert.rejects(
    h.store.saveSkill({
      id: "s1",
      name: "S",
      description: "d",
      instructions: "i",
      enabled: true,
    }),
    /Config migration is deferred/u,
  );

  const dir = path.dirname(h.portableFile);
  const preserved = (await fs.readdir(dir)).filter((n) => n.includes(".invalid-"));
  assert.equal(preserved.length, 0, "no replacement means no rescue copy is needed");
  assert.equal(await fs.readFile(h.portableFile, "utf-8"), handWritten);
});

test("a healthy file is never shadowed by a rescue copy", async (t) => {
  const h = await harness(t);
  await h.store.saveSkill({
    id: "s1",
    name: "S",
    description: "d",
    instructions: "i",
    enabled: true,
  });
  await h.store.saveSkill({
    id: "s2",
    name: "T",
    description: "d",
    instructions: "i",
    enabled: true,
  });

  const entries = await fs.readdir(path.dirname(h.portableFile));
  assert.deepEqual(
    entries.filter((n) => n.includes(".invalid-")),
    [],
  );
});

test("cached credential safety checks do not consume an external reload signal", async (t) => {
  const h = await harness(t);
  await h.store.saveSkill({
    id: "first",
    name: "First",
    description: "",
    instructions: "",
    enabled: true,
  });
  const external = await readJson<Record<string, unknown>>(h.portableFile);
  await fs.writeFile(
    h.portableFile,
    JSON.stringify({
      ...external,
      skills: [
        ...((external.skills as unknown[]) ?? []),
        {
          id: "external",
          name: "External",
          description: "",
          instructions: "",
          enabled: true,
        },
      ],
    }),
    "utf-8",
  );

  assert.equal(await h.store.cachedPortableConfigSafeForCredentialReconciliation(), true);
  assert.equal(await h.stores.portable.reload(), true);
  assert.equal(await h.store.cachedPortableConfigSafeForCredentialReconciliation(), true);
});

test("portable mutations validate the resulting document before publication", async (t) => {
  const h = await harness(t);
  await h.store.listSkills();
  const before = await fs.readFile(h.portableFile, "utf-8");

  await assert.rejects(
    h.store.saveSkill({
      id: "   ",
      name: "Invalid",
      description: "",
      instructions: "",
      enabled: true,
    }),
    /invalid portable config/u,
  );
  await assert.rejects(
    h.store.saveMcpServer({
      id: "\t",
      name: "Invalid",
      transport: "stdio",
      enabled: true,
    }),
    /invalid portable config/u,
  );
  assert.equal(await fs.readFile(h.portableFile, "utf-8"), before);
});

// An unchanged portable file must not be rewritten on launch: doing so reorders a
// hand-maintained file's keys and drops anything Aiden does not model. The first
// launch after a provider is added does legitimately normalize it (the Pi
// migration stamps isPreset/isBuiltin), so the invariant is that it settles.
test("a launch that changes nothing leaves the portable file byte-identical", async (t) => {
  const h = await harness(t);
  await h.store.saveProvider(provider);

  function relaunch() {
    return createConfigStore(
      createPortableConfigStores(
        () => path.dirname(h.portableFile),
        () => path.dirname(h.localFile),
      ),
      fakeSecrets().port,
    );
  }

  await relaunch().listProviders(); // settles the normalization
  const settled = await fs.readFile(h.portableFile, "utf-8");
  const settledStat = await fs.stat(h.portableFile);

  await relaunch().listProviders();
  assert.equal(await fs.readFile(h.portableFile, "utf-8"), settled);
  assert.equal((await fs.stat(h.portableFile)).mtimeMs, settledStat.mtimeMs, "not even rewritten");

  await relaunch().listProviders();
  assert.equal((await fs.stat(h.portableFile)).mtimeMs, settledStat.mtimeMs, "still stable");
});

test("a failed secret migration never blocks startup reads and retries later", async (t) => {
  const h = await harness(t);
  let calls = 0;
  const reports: Array<{ area: string; error: unknown }> = [];
  const flaky: SecretsPort = {
    async hasKey() {
      return false;
    },
    async deleteKey() {},
    async deleteProviderKeyWithQuarantine() {},
    async migrateKeys() {
      calls += 1;
      if (calls === 1) throw new Error("keychain locked");
    },
    async migrateProviderKeysWithBindings() {
      return true;
    },
  };
  const store = createConfigStore(h.stores, flaky, (area, error) => {
    reports.push({ area, error });
  });

  assert.deepEqual(await store.listSkills(), [], "malformed secrets cannot abort config startup");
  assert.equal(calls, 1);
  assert.equal(reports[0]?.area, "provider-secret-migration");
  assert.match(String(reports[0]?.error), /keychain locked/u);
  assert.deepEqual(await store.listSkills(), [], "a retry gets through");
  assert.equal(calls, 2);
});

test("a legacy gemini key beside a current google key converges instead of re-running per read", async (t) => {
  const h = await harness(t);
  const secrets = fakeSecrets({ gemini: "legacy-ciphertext", google: "current-ciphertext" });
  const reports: string[] = [];
  const store = createConfigStore(h.stores, secrets.port, (area) => reports.push(area));

  await store.getSettings();
  for (let i = 0; i < 5; i += 1) await store.getCompactionSettings();
  for (let i = 0; i < 5; i += 1) await store.listProviders();

  assert.equal(secrets.keys.google, "current-ciphertext", "the current google key wins");
  assert.equal(secrets.keys.gemini, undefined);
  assert.equal(
    secrets.keys["__aiden_internal_provider_legacy_quarantine_key_v1__:gemini"],
    "legacy-ciphertext",
    "the superseded key stays recoverable",
  );
  assert.equal(secrets.migrateCalls, 1);
  assert.deepEqual(reports, []);
  assert.equal(await store.providerLegacyCredentialMigrationReady(), true);
});

test("an unresolvable legacy secret is migrated and reported once per process", async (t) => {
  const h = await harness(t);
  const futureGoogle = { version: 2, ciphertext: "future" };
  const secrets = fakeSecrets({ gemini: "legacy-ciphertext", google: futureGoogle });
  const reports: string[] = [];
  const store = createConfigStore(h.stores, secrets.port, (area) => reports.push(area));

  await store.getSettings();
  for (let i = 0; i < 5; i += 1) await store.getCompactionSettings();
  for (let i = 0; i < 5; i += 1) await store.listProviders();

  assert.equal(secrets.keys.gemini, "legacy-ciphertext");
  assert.deepEqual(secrets.keys.google, futureGoogle);
  assert.equal(secrets.migrateCalls, 1);
  assert.deepEqual(reports, ["provider-secret-migration"]);
  assert.equal(await store.providerLegacyCredentialMigrationReady(), false);
});

test("compaction preference defaults to LLM and survives a restart independently of memory", async (t) => {
  const h = await harness(t);
  assert.equal((await h.store.getSettings()).compactionEngine, "llm");
  await h.store.setSettings({ compactionEngine: "vcc", memoryEnabled: false });
  const next = createConfigStore(
    createPortableConfigStores(
      () => path.dirname(h.portableFile),
      () => path.dirname(h.localFile),
    ),
    fakeSecrets().port,
  );
  assert.equal((await next.getSettings()).compactionEngine, "vcc");
  assert.equal((await next.getSettings()).memoryEnabled, false);
  await next.setSettings({ compactionEngine: "llm" });
  assert.equal((await next.getSettings()).compactionEngine, "llm");
});

test("global skills preference persists independently of individual skill choices", async (t) => {
  const h = await harness(t);
  assert.notEqual((await h.store.getSettings()).skillsEnabled, false);
  const skill = {
    id: "saved-skill",
    name: "Review",
    description: "Review code",
    instructions: "Review carefully",
    enabled: true,
  };
  await h.store.saveSkill(skill);
  await h.store.setSettings({ skillsEnabled: false });
  await h.store.setSettings({ profileName: "Unrelated preference" });
  assert.equal((await h.store.getSettings()).skillsEnabled, false);
  assert.equal(
    (await readJson<{ settings: { skillsEnabled: boolean } }>(h.settingsFile)).settings
      .skillsEnabled,
    false,
  );
  assert.deepEqual(await h.store.listSkills(), [skill]);
  await h.store.setSettings({ skillsEnabled: true });
  assert.equal((await h.store.getSettings()).skillsEnabled, true);
  assert.deepEqual(await h.store.listSkills(), [skill]);
});

test("custom model overrides survive restart and reset through the config store", async (t) => {
  const h = await harness(t);
  const configured = {
    ...provider,
    modelMetadata: {
      "qwen3-8b": { source: "lmstudio" as const, overrides: { vision: true, maxImages: 2 } },
    },
  };
  await h.store.saveProvider(configured);
  const loaded = await h.store.getProvider(provider.id);
  assert.deepEqual(loaded?.modelMetadata?.["qwen3-8b"].overrides, { vision: true, maxImages: 2 });
  await h.store.saveProvider({ ...loaded!, modelMetadata: { "qwen3-8b": { source: "lmstudio" } } });
  const reset = await h.store.getProvider(provider.id);
  assert.equal(reset?.modelMetadata?.["qwen3-8b"].overrides, undefined);
  assert.equal(reset?.customModelOptions, undefined);
});

test("chat appearance mutations merge inside the settings lease and reject stale controls", async (t) => {
  const h = await harness(t);
  const { appControlRevision } = await import("./app-controls-core.js");
  const { normalizeAppearanceConfig } = await import("../../renderer/shared/appearance.js");
  await h.store.setSettings({ appControlPolicy: "safe" });
  const state = { settings: await h.store.getSettings() };
  const operation = {
    control: "appearance.mode" as const,
    value: "dark",
    expectedRevision: appControlRevision(state, "appearance.mode"),
    operationId: "first",
  };
  await h.store.setSettings({
    appearance: { ...normalizeAppearanceConfig(state.settings.appearance), chatWidth: "wide" },
  });
  await h.store.updateAppControl(operation, () => true);
  const saved = await h.store.getSettings();
  assert.equal(saved.appearance?.mode, "dark");
  assert.equal(saved.appearance?.chatWidth, "wide");
  await assert.rejects(
    h.store.updateAppControl({ ...operation, value: "light" }, () => true),
    /Settings changed/u,
  );
});

test("chat color theme and new-chat model controls save what Settings would save", async (t) => {
  const h = await harness(t);
  const { appControlRevision, appControlValue } = await import("./app-controls-core.js");
  const { getPresetVariant, normalizeAppearanceConfig } =
    await import("../../renderer/shared/appearance.js");
  await h.store.setSettings({
    appControlPolicy: "safe",
    lastProviderId: "lmstudio",
    lastModel: "qwen3-8b",
  });
  let state = { settings: await h.store.getSettings() };
  await h.store.setSettings({
    appearance: {
      ...normalizeAppearanceConfig(state.settings.appearance),
      mode: "dark",
      chatWidth: "wide",
    },
  });
  state = { settings: await h.store.getSettings() };
  await h.store.updateAppControl(
    {
      control: "appearance.theme",
      value: "moss",
      expectedRevision: appControlRevision(state, "appearance.theme"),
      operationId: "theme",
    },
    () => true,
  );
  let saved = await h.store.getSettings();
  assert.deepEqual(saved.appearance?.light, getPresetVariant("moss", "light"));
  assert.deepEqual(saved.appearance?.dark, getPresetVariant("moss", "dark"));
  assert.equal(appControlValue({ settings: saved }, "appearance.theme"), "moss");
  // Other appearance choices are kept.
  assert.equal(saved.appearance?.mode, "dark");
  assert.equal(saved.appearance?.chatWidth, "wide");

  state = { settings: saved };
  await h.store.updateAppControl(
    {
      control: "models.newChat",
      value: "openai::gpt-5.5",
      expectedRevision: appControlRevision(state, "models.newChat"),
      operationId: "model",
    },
    () => true,
  );
  saved = await h.store.getSettings();
  assert.equal(saved.lastProviderId, "openai");
  assert.equal(saved.lastModel, "gpt-5.5");
  // The model control leaves the switches alone.
  assert.equal(saved.skillsEnabled, state.settings.skillsEnabled);
});

test("chat controls cannot widen a disabled or revoked paired-host policy", async (t) => {
  const h = await harness(t);
  const { appControlRevision } = await import("./app-controls-core.js");
  await h.store.setSettings({ appControlPolicy: "safe", memoryEnabled: true });
  const operation = {
    control: "memory.enabled" as const,
    value: false,
    expectedRevision: appControlRevision(
      { settings: await h.store.getSettings() },
      "memory.enabled",
    ),
    operationId: "first",
  };
  await assert.rejects(
    h.store.updateAppControl(operation, () => true, true),
    /paired devices were disabled/u,
  );
  await assert.rejects(
    h.store.updateAppControl(operation, () => false),
    /cancel|current|authority|no longer active/iu,
  );
  await assert.rejects(
    h.store.updateAppControl(
      operation,
      () => true,
      false,
      async () => {
        throw new Error("Chat access revoked");
      },
    ),
    /Chat access revoked/u,
  );
  assert.equal((await h.store.getSettings()).memoryEnabled, true);
});

test("per-model compaction budgets persist, reset and reject invalid patches atomically", async (t) => {
  const h = await harness(t);
  await h.store.setSettings({
    compactionModelOverrides: { "openai/model": { reserveTokens: 8_000, keepRecentTokens: 0 } },
  });
  const next = createConfigStore(
    createPortableConfigStores(
      () => path.dirname(h.portableFile),
      () => path.dirname(h.localFile),
    ),
    fakeSecrets().port,
  );
  assert.equal(
    (await next.getSettings()).compactionModelOverrides?.["openai/model"]?.keepRecentTokens,
    0,
  );
  await assert.rejects(
    next.setSettings({
      compactionModelOverrides: { "openai/model": { reserveTokens: -1 } },
      memoryEnabled: false,
    }),
  );
  assert.equal(
    (await next.getSettings()).compactionModelOverrides?.["openai/model"]?.reserveTokens,
    8_000,
  );
  assert.notEqual((await next.getSettings()).memoryEnabled, false);
  await next.setSettings({ compactionModelOverrides: {} });
  assert.deepEqual((await next.getSettings()).compactionModelOverrides, {});
});

test("cache warming is off by default and persists only an explicit boolean opt-in", async (t) => {
  const h = await harness(t);
  assert.equal((await h.store.getSettings()).cacheWarmingEnabled ?? false, false);
  await h.store.setSettings({ cacheWarmingEnabled: true });
  const restarted = createConfigStore(
    createPortableConfigStores(
      () => path.dirname(h.portableFile),
      () => path.dirname(h.localFile),
    ),
    fakeSecrets().port,
  );
  assert.equal((await restarted.getSettings()).cacheWarmingEnabled, true);
  await assert.rejects(restarted.setSettings({ cacheWarmingEnabled: "true" as never }));
  await restarted.setSettings({ cacheWarmingEnabled: false });
  assert.equal((await restarted.getSettings()).cacheWarmingEnabled, false);
});

test("hour-long prompt caches are off by default and persist only an explicit boolean opt-in", async (t) => {
  const h = await harness(t);
  assert.equal((await h.store.getSettings()).longPromptCacheRetention ?? false, false);
  await h.store.setSettings({ longPromptCacheRetention: true });
  const restarted = createConfigStore(
    createPortableConfigStores(
      () => path.dirname(h.portableFile),
      () => path.dirname(h.localFile),
    ),
    fakeSecrets().port,
  );
  assert.equal((await restarted.getSettings()).longPromptCacheRetention, true);
  assert.equal(
    (await restarted.getSettings()).cacheWarmingEnabled ?? false,
    false,
    "the hour does not turn on warming",
  );
  await assert.rejects(restarted.setSettings({ longPromptCacheRetention: 1 as never }));
  await restarted.setSettings({ longPromptCacheRetention: false });
  assert.equal((await restarted.getSettings()).longPromptCacheRetention, false);
});

test("local classifier opt-in persists independently of cached models and can be disabled", async (t) => {
  const h = await harness(t);
  await h.store.saveProvider({ ...provider, llamaCppClassifierEnabled: true });
  const restarted = createConfigStore(h.stores, h.secrets.port);
  assert.equal((await restarted.getProvider(provider.id))?.llamaCppClassifierEnabled, true);
  const portable = await readJson<{ providers: StoredProvider[] }>(h.portableFile);
  assert.equal(portable.providers[0].llamaCppClassifierEnabled, true);
  assert.equal("models" in portable.providers[0], false);
  await restarted.saveProvider({ ...provider, llamaCppClassifierEnabled: false });
  assert.equal((await h.store.getProvider(provider.id))?.llamaCppClassifierEnabled, false);
  await assert.rejects(
    restarted.saveProvider({ ...provider, deployment: "hosted", llamaCppClassifierEnabled: true }),
    /custom local/,
  );
  assert.equal((await h.store.getProvider(provider.id))?.deployment, "local");
});

test("compaction settings track writes and hand-edits while reusing the parsed snapshot between them", async (t) => {
  const h = await harness(t);
  assert.deepEqual(
    { ...(await h.store.getCompactionSettings()) },
    { compactionEngine: "llm", compactionModelOverrides: undefined },
  );

  await h.store.setSettings({
    compactionEngine: "vcc",
    compactionModelOverrides: { "openai/gpt-5": { reserveTokens: 8_000 } },
  });
  const first = await h.store.getCompactionSettings();
  assert.equal(first.compactionEngine, "vcc");
  assert.deepEqual(first.compactionModelOverrides, { "openai/gpt-5": { reserveTokens: 8_000 } });
  assert.equal(
    await h.store.getCompactionSettings(),
    first,
    "unchanged settings are not re-parsed",
  );

  // An external edit that stores an invalid override reads as absent, exactly as getSettings projects it.
  const onDisk = await readJson<{ settings: Record<string, unknown> }>(h.settingsFile);
  onDisk.settings.compactionModelOverrides = { "openai/gpt-5": { reserveTokens: -1 } };
  await fs.writeFile(h.settingsFile, JSON.stringify(onDisk), "utf-8");
  assert.equal(await h.stores.settings.reload(), true);
  const edited = await h.store.getCompactionSettings();
  assert.equal(edited.compactionEngine, "vcc");
  assert.equal(edited.compactionModelOverrides, undefined);
  assert.equal((await h.store.getSettings()).compactionModelOverrides, undefined);
});

test("per-model compaction budgets merge atomically and clear without disturbing other models", async (t) => {
  const h = await harness(t);
  await h.store.setSettings({
    compactionModelOverrides: { "anthropic/claude-sonnet": { keepRecentTokens: 4_000 } },
  });
  await Promise.all([
    h.store.setCompactionModelBudget("openai/gpt-5", { reserveTokens: 8_000 }),
    h.store.setCompactionModelBudget("google/gemini-pro", {
      reserveTokens: 6_000,
      keepRecentTokens: 0,
    }),
  ]);
  assert.deepEqual((await h.store.getSettings()).compactionModelOverrides, {
    "anthropic/claude-sonnet": { keepRecentTokens: 4_000 },
    "openai/gpt-5": { reserveTokens: 8_000 },
    "google/gemini-pro": { reserveTokens: 6_000, keepRecentTokens: 0 },
  });

  await assert.rejects(h.store.setCompactionModelBudget("no-slash", { reserveTokens: 8_000 }));
  await assert.rejects(h.store.setCompactionModelBudget("openai/gpt-5", { reserveTokens: 1 }));
  await h.store.setCompactionModelBudget("openai/gpt-5", undefined);
  await h.store.setCompactionModelBudget("google/gemini-pro", {});
  assert.deepEqual((await h.store.getSettings()).compactionModelOverrides, {
    "anthropic/claude-sonnet": { keepRecentTokens: 4_000 },
  });
  await h.store.setCompactionModelBudget("anthropic/claude-sonnet", undefined);
  assert.equal(
    Object.prototype.hasOwnProperty.call(
      (await readJson<{ settings: object }>(h.settingsFile)).settings,
      "compactionModelOverrides",
    ),
    false,
  );

  // A hand-edited invalid document is not silently replaced by a one-model write.
  const onDisk = await readJson<{ settings: Record<string, unknown> }>(h.settingsFile);
  onDisk.settings.compactionModelOverrides = { "openai/gpt-5": { reserveTokens: -1 } };
  await fs.writeFile(h.settingsFile, JSON.stringify(onDisk), "utf-8");
  await assert.rejects(
    h.store.setCompactionModelBudget("google/gemini-pro", { reserveTokens: 6_000 }),
    /repair settings\.json/u,
  );
  assert.deepEqual(
    (await readJson<{ settings: Record<string, unknown> }>(h.settingsFile)).settings
      .compactionModelOverrides,
    {
      "openai/gpt-5": { reserveTokens: -1 },
    },
  );
});

test("Azure preferences migrate durably with current-model precedence and custom alias priority", async (t) => {
  for (const custom of [false, true]) {
    const h = await harness(t, {
      providers: custom
        ? [
            {
              id: "azure-openai-responses",
              label: "My Azure",
              kind: "openai",
              baseUrl: "https://private.example/v1",
              models: ["deployment"],
              needsKey: true,
            },
          ]
        : [],
      settings: {
        lastProviderId: "azure-openai-responses",
        hiddenModelsByProvider: { "azure-openai-responses": ["hidden"] },
        providerThinkingByModel: {
          "azure-openai-responses": { deployment: "high", other: "low" },
          azure: { deployment: "medium" },
        },
        compactionModelOverrides: {
          "azure-openai-responses/deployment": { reserveTokens: 1234 },
          "azure/deployment": { reserveTokens: 5678 },
        },
      },
    });
    const settings = await h.store.getSettings();
    const target = custom ? "custom:azure-openai-responses" : "azure";
    assert.equal(settings.lastProviderId, target);
    assert.deepEqual(settings.hiddenModelsByProvider?.[target], {
      defaultVisibility: "shown",
      exceptions: ["hidden"],
    });
    assert.equal(
      settings.providerThinkingByModel?.[target]?.deployment,
      custom ? "high" : "medium",
    );
    assert.equal(settings.providerThinkingByModel?.[target]?.other, "low");
    assert.equal(
      settings.compactionModelOverrides?.[`${target}/deployment`]?.reserveTokens,
      custom ? 1234 : 5678,
    );
    assert.equal(await h.store.resolveProviderId("azure-openai-responses"), target);
    const persisted = await readJson<{ settings: typeof settings }>(h.settingsFile);
    assert.equal(persisted.settings.providerThinkingByModel?.["azure-openai-responses"], undefined);
    assert.equal(
      persisted.settings.compactionModelOverrides?.["azure-openai-responses/deployment"],
      undefined,
    );
    assert.deepEqual(await createConfigStore(h.stores, h.secrets.port).getSettings(), settings);
  }
});

test("botMessaging validates booleans and persists only off", async (t) => {
  const h = await harness(t);
  await assert.rejects(h.store.setSettings({ botMessaging: "no" as never }), /messaging/);
  await h.store.setSettings({ botMessaging: false });
  assert.equal((await h.store.getSettings()).botMessaging, false);
  await h.store.setSettings({ botMessaging: true });
  assert.equal((await h.store.getSettings()).botMessaging, undefined);
});

// ── Approval mode migration ────────────────────────────────────────────────

function restartStore(h: Awaited<ReturnType<typeof harness>>) {
  return createConfigStore(
    createPortableConfigStores(
      () => path.dirname(h.portableFile),
      () => path.dirname(h.localFile),
    ),
    fakeSecrets().port,
  );
}

test("approval mode: a fresh install stays unset (Auto once a model exists) across restarts", async (t) => {
  const h = await harness(t);
  const first = await h.store.getSettings();
  assert.equal(first.approvalMode, undefined);
  assert.equal(first.approvalModeOrigin, "fresh");
  // Onboarding connects a model; the next start must not treat this install as an upgrade.
  await h.store.setSettings({ lastProviderId: "openai", lastModel: "gpt-5" });
  const restarted = await restartStore(h).getSettings();
  assert.equal(restarted.approvalMode, undefined);
  assert.equal(restarted.approvalModeOrigin, "fresh");
});

test("approval mode: an install already in use starts in Ask, never Auto, and keeps its Full workspace", async (t) => {
  const h = await harness(t, {
    providers: [],
    settings: { lastProviderId: "anthropic", lastModel: "claude" },
    workspaces: [
      {
        id: "proj",
        name: "Project",
        folderPath: "/work/proj",
        permission: "full",
        createdAt: 1,
        updatedAt: 1,
      },
      {
        id: "docs",
        name: "Docs",
        folderPath: "/work/docs",
        permission: "ask",
        createdAt: 1,
        updatedAt: 1,
      },
    ],
    seeded: true,
  });
  const settings = await h.store.getSettings();
  assert.equal(settings.approvalMode, "ask");
  assert.equal(settings.approvalModeOrigin, "upgrade");
  // The Full workspace is untouched on disk, so the previous release still reads Full.
  const proj = await h.store.getWorkspace("proj");
  assert.equal(proj?.permission, "full");
  assert.equal(proj?.approvalMode, undefined);
  // A person's later choice is kept on the next start.
  await h.store.setSettings({ approvalMode: "auto" });
  assert.equal((await restartStore(h).getSettings()).approvalMode, "auto");
});

test("approval mode: onboarding finished on an earlier release counts as in use", async (t) => {
  const h = await harness(t);
  await fs.rm(h.settingsFile, { force: true });
  await fs.writeFile(
    h.settingsFile,
    JSON.stringify({
      settings: { onboarding: { version: 2, outcome: "completed", lastSatisfiedStep: "tour" } },
    }),
    "utf-8",
  );
  const settings = await restartStore(h).getSettings();
  assert.equal(settings.approvalModeOrigin, "upgrade");
  assert.equal(settings.approvalMode, "ask");
});

test("approval mode: changing the global mode tells workspace observers, so phones see the new access tier", async (t) => {
  const h = await harness(t);
  let notified = 0;
  h.store.onWorkspacesChanged(() => {
    notified += 1;
  });
  await h.store.setSettings({ memoryEnabled: false });
  assert.equal(notified, 0, "an unrelated setting changes no workspace");
  await h.store.setSettings({ approvalMode: "never" });
  assert.equal(notified, 1);
  await h.store.setSettings({ approvalMode: "never" });
  assert.equal(notified, 1, "saving the same mode again changes nothing");
});

test("approval mode: an install whose settings file is unreadable runs in Ask, never Auto", async (t) => {
  const h = await harness(t, {
    providers: [],
    settings: { lastProviderId: "anthropic", lastModel: "claude" },
    workspaces: [
      {
        id: "proj",
        name: "Project",
        folderPath: "/work/proj",
        permission: "ask",
        createdAt: 1,
        updatedAt: 1,
      },
    ],
    seeded: true,
  });
  await fs.writeFile(h.settingsFile, "{ this is not json", "utf-8");
  const settings = await restartStore(h).getSettings();
  assert.equal(effectiveApprovalMode(settings, true), "ask");
  // Only the fresh-install seed's own marker lets an unset mode follow a model to Auto.
  const fresh = await (await harness(t)).store.getSettings();
  assert.equal(effectiveApprovalMode(fresh, true), "auto");
});

test("a workspace keeps only a valid approval mode and Mac grants across saves and reloads", async (t) => {
  const h = await harness(t);
  const base = { permission: "ask" as const, createdAt: 1, updatedAt: 1 };
  await h.store.saveWorkspace({
    ...base,
    id: "custom",
    name: "Custom",
    approvalMode: "never",
    macGrants: { shell: true },
  });
  await h.store.saveWorkspace({
    ...base,
    id: "odd",
    name: "Odd",
    approvalMode: "full" as unknown as "never",
    macGrants: { shell: "yes", root: true } as unknown as { shell: true },
  });
  const reloaded = restartStore(h);
  const custom = await reloaded.getWorkspace("custom");
  assert.equal(custom?.approvalMode, "never");
  assert.deepEqual(custom?.macGrants, { shell: true });
  const odd = await reloaded.getWorkspace("odd");
  assert.equal("approvalMode" in (odd ?? {}), false);
  assert.equal("macGrants" in (odd ?? {}), false);
  // Back to the global mode: the fields go, not just their values.
  const { approvalMode: _mode, macGrants: _grants, ...plain } = custom!;
  await reloaded.saveWorkspace(plain);
  const cleared = await restartStore(h).getWorkspace("custom");
  assert.equal("approvalMode" in (cleared ?? {}), false);
  assert.equal("macGrants" in (cleared ?? {}), false);
});

test("managedWorktree preserves sourceWorkspaceId and parses legacy records without it", async (t) => {
  const h = await harness(t);
  const base = { permission: "ask" as const, createdAt: 1, updatedAt: 1 };
  await h.store.saveWorkspace({
    ...base,
    id: "wt-linked",
    name: "Linked",
    folderPath: "/worktrees/linked",
    managedWorktree: {
      sourceWorkspaceId: "ws-source",
      repositoryPath: "/repos/project",
      worktreePath: "/worktrees/linked",
      branch: "feat/linked",
      createdFromHead: "a".repeat(40),
    },
  });
  await h.store.saveWorkspace({
    ...base,
    id: "wt-legacy",
    name: "Legacy",
    folderPath: "/worktrees/legacy",
    managedWorktree: {
      repositoryPath: "/repos/project",
      worktreePath: "/worktrees/legacy",
      branch: "feat/legacy",
      createdFromHead: "b".repeat(40),
    },
  });
  await h.store.saveWorkspace({
    ...base,
    id: "wt-blank",
    name: "Blank",
    folderPath: "/worktrees/blank",
    managedWorktree: {
      sourceWorkspaceId: "   ",
      repositoryPath: "/repos/project",
      worktreePath: "/worktrees/blank",
      branch: "feat/blank",
      createdFromHead: "c".repeat(40),
    },
  });

  const reloaded = restartStore(h);
  const linked = await reloaded.getWorkspace("wt-linked");
  assert.equal(linked?.managedWorktree?.sourceWorkspaceId, "ws-source");

  const legacy = await reloaded.getWorkspace("wt-legacy");
  assert.equal(legacy?.managedWorktree?.repositoryPath, "/repos/project");
  assert.equal("sourceWorkspaceId" in (legacy?.managedWorktree ?? {}), false);

  const blank = await reloaded.getWorkspace("wt-blank");
  assert.equal("sourceWorkspaceId" in (blank?.managedWorktree ?? {}), false);
});
