import assert from "node:assert/strict";
import * as nodePath from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { build } from "esbuild";

// Imports the registry loads but never calls on the hydration path. Any other
// import fails loudly instead of silently receiving an empty stub.
const UNUSED_IMPORTS = new Set([
  "./pi-credential-store.js",
  "./pi-credential-store-core.js",
  "./pi-models-store.js",
  "./analytics/analytics-report.js",
  "./custom-provider-id.js",
  "./secrets.js",
  "./config-store.js",
  "./provider-registry-legacy-migration-core.js",
  "./onboarding-provider-validation.js",
  "./provider-list-core.js",
  "./pi-remote-catalog.js",
  "./pi-provider-compatibility.js",
  "./pi-model-metadata.js",
  "./pi-default-models.js",
  "./bot-runtime-inventory-publication.js",
  "./bot-runtime-inventory-lease.js",
  "./antigravity/models.js",
]);

// Bundles the real ProviderRegistry with every import external. Only Electron,
// Pi's provider table and the catalog refresh are synthetic.
async function registryHarness(refresh: () => Promise<unknown>) {
  const ports: Record<string, unknown> = {
    "node:path": nodePath,
    "@earendil-works/pi-ai/providers/all": { builtinProviders: () => [] },
    "@earendil-works/pi-ai": {
      createModels: () => ({
        setProvider() {},
        getProviders: () => [],
        getProvider: () => undefined,
      }),
    },
    "./codex-provider.js": {
      CodexProviderService: class {},
      OPENAI_CODEX_PROVIDER_ID: "openai-codex",
    },
    "./concentrate-provider.js": { registerAidenBuiltinProviders: (models: unknown) => models },
    "./antigravity/provider.js": { antigravityEnabled: () => false },
    "./provider-login-identity.js": { createProviderLoginDeviceId: () => () => "device" },
    "../platform.js": { app: { getPath: () => "/nonexistent" } },
    "./pi-catalog-refresh.js": { refreshPiCatalogs: refresh, staleCatalogProviderIds: () => [] },
  };
  const bundle = await build({
    entryPoints: [fileURLToPath(new URL("./provider-registry.ts", import.meta.url))],
    bundle: true,
    write: false,
    platform: "node",
    format: "cjs",
    plugins: [
      {
        name: "synthetic-registry-ports",
        setup(builder) {
          builder.onResolve({ filter: /.*/ }, (args) =>
            args.importer.endsWith("/provider-registry.ts")
              ? { path: args.path, external: true }
              : undefined,
          );
        },
      },
    ],
  });
  const module = { exports: {} };
  new Function("require", "module", "exports", bundle.outputFiles[0]!.text)(
    (id: string) => {
      if (id in ports) return ports[id];
      if (UNUSED_IMPORTS.has(id)) return {};
      throw new Error(`Unexpected provider-registry import ${id}`);
    },
    module,
    module.exports,
  );
  return (module.exports as typeof import("./provider-registry.js")).providerRegistry;
}

test("a failed offline catalog hydration is retried by the next caller while concurrent callers share one attempt", async () => {
  // Provider failures are reported in a fulfilled result's `errors`; an
  // unexpected fault rejects. Neither may be remembered as a completed hydration.
  const outcomes: Array<"provider-error" | "throw" | "ok"> = ["provider-error", "throw", "ok"];
  let calls = 0;
  let release!: () => void;
  const registry = await registryHarness(async () => {
    const outcome = outcomes[calls];
    calls += 1;
    await new Promise<void>((resolve) => {
      release = resolve;
    });
    if (outcome === "throw") throw new Error("transient catalog read failure");
    return {
      aborted: false,
      errors:
        outcome === "provider-error"
          ? new Map([["openrouter", new Error("offline cache unreadable")]])
          : new Map(),
    };
  });
  const settle = () => new Promise((resolve) => setImmediate(resolve));

  const first = [registry.ensureBuiltinCatalogs(), registry.ensureBuiltinCatalogs()];
  await Promise.resolve();
  assert.equal(calls, 1, "concurrent callers join the in-flight hydration");
  release();
  await Promise.all(first);

  const afterProviderError = registry.ensureBuiltinCatalogs();
  await settle();
  assert.equal(calls, 2, "a provider error reported in the result is retried");
  release();
  await afterProviderError;

  const afterThrow = registry.ensureBuiltinCatalogs();
  await settle();
  assert.equal(calls, 3, "a rejected hydration is retried");
  release();
  await afterThrow;

  await registry.ensureBuiltinCatalogs();
  assert.equal(calls, 3, "a successful hydration is not repeated");
});
