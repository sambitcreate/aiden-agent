import { createHash } from "node:crypto";
import console from "node:console";
import { existsSync, readFileSync } from "node:fs";
import path from "node:path";
import process from "node:process";
import { URL, fileURLToPath, pathToFileURL } from "node:url";

const REPO_ROOT = fileURLToPath(new URL("..", import.meta.url));
export const DEFAULT_MANIFEST_RELATIVE_PATH =
  "main/services/sqlite-migrations/frozen-migrations.json";

export function sha256File(filePath) {
  return createHash("sha256").update(readFileSync(filePath)).digest("hex");
}

/**
 * Verifies that every previously released SQLite migration listed in the frozen
 * manifest still exists on disk and has not been modified.
 */
export function verifyFrozenMigrations({
  repoRoot = REPO_ROOT,
  manifestPath = path.join(repoRoot, DEFAULT_MANIFEST_RELATIVE_PATH),
} = {}) {
  const errors = [];
  if (!existsSync(manifestPath)) {
    return {
      ok: false,
      checked: 0,
      errors: [`Frozen migrations manifest is missing: ${manifestPath}`],
    };
  }

  let manifest;
  try {
    manifest = JSON.parse(readFileSync(manifestPath, "utf8"));
  } catch (error) {
    return {
      ok: false,
      checked: 0,
      errors: [
        `Frozen migrations manifest is invalid JSON: ${error instanceof Error ? error.message : String(error)}`,
      ],
    };
  }

  if (
    !manifest ||
    typeof manifest !== "object" ||
    manifest.version !== 1 ||
    !Array.isArray(manifest.migrations)
  ) {
    return {
      ok: false,
      checked: 0,
      errors: ["Frozen migrations manifest must have { version: 1, migrations: [...] }."],
    };
  }

  const seenPaths = new Set();
  const seenStoreVersions = new Set();

  for (const entry of manifest.migrations) {
    if (
      !entry ||
      typeof entry !== "object" ||
      typeof entry.store !== "string" ||
      !entry.store.trim() ||
      typeof entry.version !== "number" ||
      !Number.isSafeInteger(entry.version) ||
      entry.version < 1 ||
      typeof entry.path !== "string" ||
      !entry.path.trim() ||
      typeof entry.sha256 !== "string" ||
      !/^[a-f0-9]{64}$/u.test(entry.sha256)
    ) {
      errors.push(`Invalid frozen migration entry: ${JSON.stringify(entry)}`);
      continue;
    }

    if (seenPaths.has(entry.path)) {
      errors.push(`Duplicate frozen migration path: ${entry.path}`);
      continue;
    }
    seenPaths.add(entry.path);

    const storeVersionKey = `${entry.store}@v${entry.version}`;
    if (seenStoreVersions.has(storeVersionKey)) {
      errors.push(`Duplicate frozen migration version: ${storeVersionKey}`);
      continue;
    }
    seenStoreVersions.add(storeVersionKey);

    const absolutePath = path.resolve(repoRoot, entry.path);
    if (!existsSync(absolutePath)) {
      errors.push(
        `Released migration was deleted or moved: ${entry.path} (${storeVersionKey}). Add a new migration instead.`,
      );
      continue;
    }

    const actualSha256 = sha256File(absolutePath);
    if (actualSha256 !== entry.sha256) {
      errors.push(
        `Released migration was modified: ${entry.path} (${storeVersionKey}). Expected sha256 ${entry.sha256}, got ${actualSha256}. Released migrations are immutable; add a new numbered migration instead.`,
      );
    }
  }

  return {
    ok: errors.length === 0,
    checked: manifest.migrations.length,
    errors,
  };
}

if (import.meta.url === pathToFileURL(path.resolve(process.argv[1] ?? "")).href) {
  const result = verifyFrozenMigrations();
  if (!result.ok) {
    for (const error of result.errors) {
      console.error(`[check:frozen-migrations] ${error}`);
    }
    process.exit(1);
  }
  console.log(`[check:frozen-migrations] ok (${result.checked} frozen migration(s) verified)`);
}
