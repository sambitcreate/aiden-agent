// The Electron settings loader reads the settings.json the Rust SettingsService writes
// (rust/parity/fixtures/settings/rust-written-settings.json, produced and checked by
// aiden-settings-service tests/settings_roundtrip.rs). The document goes through the real
// createPortableConfigStores settings DataStore in a temp profile, and what TS loads is recorded,
// so the Rust test can prove no key is dropped or rewritten on the way back to Electron.
// Writes rust/parity/fixtures/settings/settings-roundtrip.json.
//
// Run from the repository root: node --import tsx rust/tools/ts-fixtures/settings/settings-roundtrip.mjs

/* global console */

import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { settingsPreflight } from "./lib/preflight.mjs";
import { repoRoot } from "../lib/preflight.mjs";
import { writeFixture } from "../lib/fixture.mjs";

settingsPreflight();

const input = JSON.parse(
  readFileSync(join(repoRoot, "rust/parity/fixtures/settings/rust-written-settings.json"), "utf8"),
).document;
const core = await import(pathToFileURL(join(repoRoot, "main/services/portable-config-core.ts")).href);

const scratch = mkdtempSync(join(tmpdir(), "aiden-settings-roundtrip-"));
try {
  const portable = join(scratch, "dot-aiden");
  const local = join(scratch, "userData");
  mkdirSync(local, { recursive: true });
  writeFileSync(join(local, core.SETTINGS_FILENAME), `${JSON.stringify(input, null, 2)}\n`);
  const stores = core.createPortableConfigStores(() => portable, () => local);
  const loaded = await stores.settings.load();
  const path = writeFixture("settings", "settings-roundtrip.json", fileURLToPath(import.meta.url), {
    input,
    tsLoaded: loaded,
  });
  console.log(`wrote ${path}`);
} finally {
  rmSync(scratch, { recursive: true, force: true });
}
