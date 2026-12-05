// Fails a fixture script when installed npm packages differ from package-lock.json
// (master plan 9.0 step 2). Fixtures generated from a stale node_modules would pin the Rust
// port to code the TS app no longer ships. Local reads only; no network, no npm commands.
//
// Usage: import { preflight } from "../lib/preflight.mjs"; preflight(["extra-package"]);
// or run directly: node rust/tools/ts-fixtures/lib/preflight.mjs [extra-package...]

import { existsSync, readFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

export const repoRoot = resolve(dirname(fileURLToPath(import.meta.url)), "../../../..");

/** Packages every fixture run depends on, besides the `@earendil-works/*` scope. */
export const BASELINE_PACKAGES = ["lucide-react", "sonner", "playwright-core", "tsx"];

function lockedPackages(lock) {
  return Object.keys(lock.packages ?? {})
    .filter((key) => /^node_modules\/@earendil-works\/[^/]+$/u.test(key))
    .map((key) => key.slice("node_modules/".length));
}

/** Returns the mismatches as `name: installed X, locked Y` lines. */
export function preflightProblems(extra = [], root = repoRoot) {
  const lock = JSON.parse(readFileSync(join(root, "package-lock.json"), "utf8"));
  const names = [...new Set([...lockedPackages(lock), ...BASELINE_PACKAGES, ...extra])].sort();
  const problems = [];
  for (const name of names) {
    const locked = lock.packages?.[`node_modules/${name}`]?.version;
    if (!locked) {
      problems.push(`${name}: not in package-lock.json`);
      continue;
    }
    const manifest = join(root, "node_modules", name, "package.json");
    if (!existsSync(manifest)) {
      problems.push(`${name}: not installed (locked ${locked})`);
      continue;
    }
    const installed = JSON.parse(readFileSync(manifest, "utf8")).version;
    if (installed !== locked) problems.push(`${name}: installed ${installed}, locked ${locked}`);
  }
  return problems;
}

/** Exit non-zero when node_modules does not match package-lock.json. */
export function preflight(extra = []) {
  const problems = preflightProblems(extra);
  if (problems.length > 0) {
    console.error("ts-fixtures preflight failed: node_modules differs from package-lock.json. Run `npm ci` first.");
    for (const problem of problems) console.error(`  ${problem}`);
    process.exit(1);
  }
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  preflight(process.argv.slice(2));
  console.log("ts-fixtures preflight: node_modules matches package-lock.json");
}
