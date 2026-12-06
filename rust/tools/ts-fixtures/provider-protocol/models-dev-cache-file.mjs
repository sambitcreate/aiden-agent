// The exact bytes `models-dev-cache.ts` writes for `models-dev-display-cache.json`: the real
// `ModelsDevCacheRuntime.refresh()` writes through a real `DataStore` built with the same options
// as `models-dev-cache.ts` (65 MiB bound, mode 0600, `parseModelsDevCacheDocument` normalization,
// no rescue copy), rooted in a temp directory instead of Electron's userData. The fixture records
// the file's text and mode.
//
// Deterministic: a fixed app version, fetch time and catalog; no network (`fetchCatalog` answers
// in process).
//
// Run: node --import tsx rust/tools/ts-fixtures/provider-protocol/models-dev-cache-file.mjs

import { mkdtemp, readFile, rm, stat } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { writeFixture } from "../lib/fixture.mjs";

const { DataStore } = await import("../../../../main/services/data-store.ts");
const { MODELS_DEV_CACHE_SCHEMA_VERSION, ModelsDevCacheRuntime, parseModelsDevCacheDocument } = await import(
  "../../../../main/services/models-dev-cache-core.ts"
);

const APP_VERSION = "1.0.0";
const FETCHED_AT = "2026-10-15T12:00:00.000Z";
const catalog = {
  openai: {
    id: "openai",
    models: {
      "gpt-x": { id: "gpt-x", name: "GPT X (models.dev)", limit: { context: 9000, output: 900 } },
    },
  },
};

const root = await mkdtemp(path.join(os.tmpdir(), "aiden-models-dev-cache-"));
try {
  // `models-dev-cache.ts`'s store, rooted in the temp directory.
  const store = new DataStore(
    "models-dev-display-cache.json",
    { schemaVersion: MODELS_DEV_CACHE_SCHEMA_VERSION, appVersion: "", fetchedAt: null, catalog: null },
    () => root,
    {
      maxBytes: 65 * 1024 * 1024,
      fileMode: 0o600,
      normalize: parseModelsDevCacheDocument,
      preserveCorruptFile: false,
    },
  );
  const runtime = new ModelsDevCacheRuntime({
    appVersion: () => APP_VERSION,
    store: {
      read: () => store.load(),
      write: async (document) => {
        await store.save(parseModelsDevCacheDocument(document));
      },
    },
    fetchCatalog: async () => structuredClone(catalog),
    now: () => new Date(FETCHED_AT),
  });
  const refreshed = await runtime.refresh();
  const file = path.join(root, "models-dev-display-cache.json");
  const text = await readFile(file, "utf8");
  const mode = (await stat(file)).mode & 0o777;

  const written = writeFixture("provider-protocol", "models-dev-cache-file.json", fileURLToPath(import.meta.url), {
    nowMs: Date.parse(FETCHED_AT),
    appVersion: APP_VERSION,
    status: refreshed.status,
    document: JSON.parse(text),
    file: text,
    mode,
  });
  console.log(`wrote ${written}`);
} finally {
  await rm(root, { recursive: true, force: true });
}
