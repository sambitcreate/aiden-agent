import { createHash } from "node:crypto";
import console from "node:console";
import { existsSync, readdirSync, readFileSync } from "node:fs";
import path from "node:path";
import process from "node:process";
import { URL, fileURLToPath, pathToFileURL } from "node:url";

const REPO_ROOT = fileURLToPath(new URL("..", import.meta.url));
export const DEFAULT_MANIFEST_RELATIVE_PATH =
  "main/services/sqlite-migrations/frozen-migrations.json";

const MIGRATION_FILE_PATTERN = /^\d+_.+\.(?:ts|mts|cts|js|mjs|cjs|sql)$/u;
const TEST_FILE_PATTERN = /\.test\.(?:ts|mts|cts|js|mjs|cjs)$/u;

export function sha256File(filePath) {
  return createHash("sha256").update(readFileSync(filePath)).digest("hex");
}

function toPosixRelative(repoRoot, absolutePath) {
  return path.relative(repoRoot, absolutePath).split(path.sep).join("/");
}

/** Recursively discover migration source files under `migrationsRoot`. */
export function discoverMigrationFiles(migrationsRoot) {
  if (!existsSync(migrationsRoot)) return [];
  const discovered = [];
  const stack = [migrationsRoot];
  while (stack.length > 0) {
    const current = stack.pop();
    const entries = readdirSync(current, { withFileTypes: true }).sort((a, b) =>
      a.name.localeCompare(b.name),
    );
    for (const entry of entries) {
      if (entry.name.startsWith(".") || entry.name === "node_modules") continue;
      const fullPath = path.join(current, entry.name);
      if (entry.isDirectory()) {
        stack.push(fullPath);
        continue;
      }
      if (!entry.isFile() || TEST_FILE_PATTERN.test(entry.name)) continue;
      if (MIGRATION_FILE_PATTERN.test(entry.name) || entry.name.endsWith(".sql")) {
        discovered.push(fullPath);
      }
    }
  }
  return discovered.sort();
}

/**
 * Verifies that:
 * 1. Every previously released SQLite migration listed in the frozen manifest still
 *    exists on disk and has not been modified.
 * 2. Every numbered migration file (or `.sql` migration) discovered under
 *    `migrationsRoot` is pinned in the frozen manifest so new migrations cannot go
 *    unprotected.
 */
export function verifyFrozenMigrations({
  repoRoot = REPO_ROOT,
  manifestPath = path.join(repoRoot, DEFAULT_MANIFEST_RELATIVE_PATH),
  migrationsRoot = path.dirname(manifestPath),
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
  const pinnedAbsolutePaths = new Set();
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

    const normalizedPath = entry.path.replaceAll("\\", "/");
    if (seenPaths.has(normalizedPath)) {
      errors.push(`Duplicate frozen migration path: ${entry.path}`);
      continue;
    }
    seenPaths.add(normalizedPath);

    const storeVersionKey = `${entry.store}@v${entry.version}`;
    if (seenStoreVersions.has(storeVersionKey)) {
      errors.push(`Duplicate frozen migration version: ${storeVersionKey}`);
      continue;
    }
    seenStoreVersions.add(storeVersionKey);

    const absolutePath = path.resolve(repoRoot, entry.path);
    pinnedAbsolutePaths.add(absolutePath);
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

  for (const discoveredPath of discoverMigrationFiles(migrationsRoot)) {
    const resolved = path.resolve(discoveredPath);
    if (!pinnedAbsolutePaths.has(resolved)) {
      const rel = toPosixRelative(repoRoot, resolved);
      errors.push(
        `Unpinned migration file found: ${rel}. Add its sha256 (${sha256File(resolved)}) to ${toPosixRelative(repoRoot, manifestPath)} before merging.`,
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
