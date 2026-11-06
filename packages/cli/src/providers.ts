import { migrateCliAzureConfig } from "./azure-config-migration.ts";
import { googleThinkingLevelsForModel } from "../../../renderer/shared/google-thinking.js";
import { anthropicThinkingLevelsForModel } from "../../../renderer/shared/anthropic-thinking.js";
import { codexThinkingLevelsForModel } from "../../../renderer/shared/codex-thinking.js";
import { join } from "node:path";
import { ModelRuntime, VERSION } from "@earendil-works/pi-coding-agent";
import { concentrateProvider } from "../../../main/services/concentrate-provider.js";
import { withPiRemoteCatalog, isPiRemoteCatalogProvider } from "../../../main/services/pi-remote-catalog.js";
import { fetchModelsDevCatalog, parseModelsDevCacheDocument } from "../../../main/services/models-dev-cache-core.js";
import { fetchArtificialAnalysisUserCache } from "../../../main/services/artificial-analysis-runtime-core.js";
import { fetchOpenRouterBenchmarkCache } from "../../../main/services/openrouter-benchmark-runtime-core.js";
import { parseArtificialAnalysisUserCache } from "../../../main/services/artificial-analysis-catalog-core.js";
import { parseOpenRouterBenchmarkCache } from "../../../main/services/openrouter-benchmark-catalog-core.js";
import { insightCredentials } from "./credentials.ts";
import { atomicJson, readJson, JsonStore } from "./state.ts";
import { readFileSync, rmSync } from "node:fs";
import { createHash, randomUUID } from "node:crypto";

export async function importProviders(agentDir: string, value: unknown) {
  if (!value || typeof value !== "object" || Array.isArray(value)) throw new Error("Expected a models.json object.");
  const input = value as Record<string, unknown>;
  if (!input.providers || typeof input.providers !== "object" || Array.isArray(input.providers)) throw new Error("Expected a providers object.");
  return new JsonStore<Record<string, unknown>>(join(agentDir, "models.json"), {}).update(async (draft) => {
    Object.assign(draft, input, { providers: { ...(draft.providers as object ?? {}), ...input.providers as object } });
    const temporary = join(agentDir, `.models-validation-${randomUUID()}.json`);
    try {
      atomicJson(temporary, draft);
      const runtime = await ModelRuntime.create({ modelsPath: temporary, authPath: join(agentDir, "auth.json"), allowModelNetwork: false, refreshOnCreate: false });
      const error = runtime.getError();
      if (error) throw new Error(error);
    } finally { rmSync(temporary, { force: true }); }
    return { imported: Object.keys(input.providers as object) };
  });
}

async function buildCliModelRuntime(agentDir: string, serializeRefresh = false) {
  migrateCliAzureConfig(agentDir);
  const runtime = await ModelRuntime.create({ authPath: join(agentDir, "auth.json"), modelsPath: join(agentDir, "models.json"), modelsStorePath: join(agentDir, "models-store.json"), allowModelNetwork: false });
  if (serializeRefresh) {
    // Native registration starts an offline refresh too. Keep it in the same
    // queue as later reads so an older pass cannot replace a newer inventory.
    const refresh = runtime.refresh.bind(runtime);
    let tail = Promise.resolve();
    runtime.refresh = (options) => {
      const result = tail.then(() => refresh(options));
      tail = result.then(() => undefined, () => undefined);
      return result;
    };
  }
  for (const provider of runtime.getProviders()) {
    if (isPiRemoteCatalogProvider(provider)) runtime.registerNativeProvider(withPiRemoteCatalog(provider));
  }
  runtime.registerNativeProvider(concentrateProvider());
  return runtime;
}

export function createCliModelRuntime(agentDir: string) {
  return buildCliModelRuntime(agentDir);
}

/** One host's inventory only. Execution and sign-in keep their own runtimes. */
export function createCliProviderInventory(agentDir: string) {
  let runtime: Awaited<ReturnType<typeof buildCliModelRuntime>> | undefined;
  let catalogFingerprint: string | undefined;
  let tail = Promise.resolve();
  const fingerprint = () => {
    let content: Buffer | string;
    try { content = readFileSync(join(agentDir, "models-store.json")); }
    catch (error) {
      if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
      // FileModelsStore creates this exact empty document on its first read.
      // Missing means empty; permission and parse failures remain failures.
      content = "{}";
    }
    return createHash("sha256").update(content).digest("hex");
  };
  return () => {
    const read = tail.then(async () => {
      // Every read reopens configuration, catalogs and credentials offline.
      // Keep migrations live too, as with a newly constructed runtime.
      migrateCliAzureConfig(agentDir);
      try {
        const currentCatalog = fingerprint();
        // Some native providers retain mutable catalog state when a persisted
        // entry disappears. Reconstruct only when catalog bytes change, keeping
        // their fresh-runtime fallback semantics without caching authority.
        if (!runtime || currentCatalog !== catalogFingerprint) runtime = await buildCliModelRuntime(agentDir, true);
        const refreshed = await runtime.refresh({ allowNetwork: false });
        if (refreshed.errors.size) throw new AggregateError(refreshed.errors.values(), "Cannot refresh the offline provider inventory.");
        if (refreshed.aborted) throw new Error("Offline provider inventory refresh was aborted.");
        const error = runtime.getError();
        if (error) throw new Error(error);
        if (fingerprint() !== currentCatalog) throw new Error("Offline model catalog changed during inventory refresh. Read the inventory again.");
        catalogFingerprint = currentCatalog;
        return projectCliProviders(runtime);
      } catch (error) {
        // A failed pass may have partially mutated native provider state.
        runtime = undefined;
        throw error;
      }
    });
    tail = read.then(() => undefined, () => undefined);
    return read;
  };
}

export async function catalogCommand(agentDir: string, args: string[]) {
  if (args[0] === "refresh" && args.length === 1) {
    const runtime = await createCliModelRuntime(agentDir);
    return runtime.refresh({ allowNetwork: true });
  }
  // Deliberately no startup path to this endpoint. Metadata is display-only.
  if (args.join(" ") === "models-dev fetch") {
    const catalog = await fetchModelsDevCatalog();
    const cache = { schemaVersion: 1, appVersion: VERSION, fetchedAt: new Date().toISOString(), catalog };
    const checked = parseModelsDevCacheDocument(cache);
    atomicJson(join(agentDir, "models-dev.json"), checked);
    return { fetchedAt: checked.fetchedAt };
  }
  if (args.join(" ") === "models-dev status") return readJson(join(agentDir, "models-dev.json"), null);
  throw new Error("Usage: catalog refresh | models-dev fetch | models-dev status");
}

export async function insightsCommand(agentDir: string, args: string[]) {
  const [source, action = "show"] = args;
  if (source !== "aa" && source !== "openrouter") throw new Error("Usage: insights <aa|openrouter> <show|fetch|disconnect>");
  const file = join(agentDir, `${source}-insights.json`);
  if (action === "show") {
    const value = readJson(file, null);
    return value ? (source === "openrouter" ? parseOpenRouterBenchmarkCache(value) : parseArtificialAnalysisUserCache(value)) : null;
  }
  if (action === "disconnect") { await insightCredentials(agentDir).delete(source); atomicJson(file, null); return { disconnected: source }; }
  if (action !== "fetch" && action !== "connect") throw new Error("Expected show, fetch, or disconnect.");
  // Dedicated benchmark key only; never fall back to OPENROUTER_API_KEY.
  const key = process.env[source === "aa" ? "AIDEN_AA_KEY" : "AIDEN_OPENROUTER_BENCHMARK_KEY"]?.trim() ?? (action === "fetch" ? await insightCredentials(agentDir).read(source) : undefined);
  if (!key) throw new Error(`Set ${source === "aa" ? "AIDEN_AA_KEY" : "AIDEN_OPENROUTER_BENCHMARK_KEY"} for this manual fetch.`);
  const value = source === "aa" ? await fetchArtificialAnalysisUserCache(key) : await fetchOpenRouterBenchmarkCache(key);
  if (action === "connect") await insightCredentials(agentDir).write(source, key);
  atomicJson(file, value);
  return value;
}

/** Main-owned provider inventory. Remote projections remove endpoints and credentials. */
export async function listCliProviders(agentDir: string): Promise<import("../../../main/services/types.js").Provider[]> {
  return projectCliProviders(await createCliModelRuntime(agentDir));
}

function projectCliProviders(runtime: Awaited<ReturnType<typeof createCliModelRuntime>>): import("../../../main/services/types.js").Provider[] {
  const available = runtime.getAvailableSnapshot();
  return runtime.getProviders().map((provider) => {
    const models = available.filter((model) => model.provider === provider.id);
    return { id: provider.id, kind: "openai", label: provider.name, baseUrl: models[0]?.baseUrl ?? "", needsKey: false, hasKey: true, models: models.map((model) => model.id),
      modelMetadata: Object.fromEntries(models.map((model) => [model.id, { name: model.name, source: "provider", type: "llm", vision: model.input.includes("image"), reasoning: model.reasoning, thinkingLevels: cliThinkingLevels(model), contextLength: model.contextWindow }])) };
  });
}

export function cliThinkingLevels(model: import("@earendil-works/pi-ai").Model<import("@earendil-works/pi-ai").Api>) {
  if (model.api === "anthropic-messages") return anthropicThinkingLevelsForModel(model);
  if (model.api === "google-generative-ai" || model.api === "google-vertex") return googleThinkingLevelsForModel(model);
  if (model.api === "openai-codex-responses") return codexThinkingLevelsForModel(model);
  return model.reasoning ? (["off", "low", "medium", "high"] as const).filter((level) => model.thinkingLevelMap?.[level] !== null) : [];
}
