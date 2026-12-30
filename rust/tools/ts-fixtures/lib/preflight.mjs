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
  return packageProblems([...lockedPackages(lock), ...BASELINE_PACKAGES, ...extra], root, lock);
}

function packageProblems(packages, root, lock) {
  const names = [...new Set(packages)].sort();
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

/** The pi-ai release the Rust port is pinned to (`aiden_pi_ai::PI_AI_VERSION`). */
export function rustPiVersion() {
  const lib = readFileSync(join(repoRoot, "rust", "crates", "aiden-pi-ai", "src", "lib.rs"), "utf8");
  return /PI_AI_VERSION: &str = "([^"]+)"/u.exec(lib)?.[1];
}

/**
 * The checkout a pi-ai fixture is generated from: this repository, or `--pi-ai-root <checkout>`.
 * Its node_modules must match its own package-lock.json, and its pi-ai must be the release the
 * Rust port is pinned to. The port follows `main`, so until this branch's own packages catch up
 * the checkout is one of `main` (pass `--ts-commit <sha>` to record it in the fixture).
 */
export function pinnedPiRoot(extra = []) {
  const flag = process.argv.indexOf("--pi-ai-root");
  const root = flag === -1 ? repoRoot : resolve(process.argv[flag + 1] ?? "");
  const problems = preflightProblems(extra, root);
  const manifest = join(root, "node_modules", "@earendil-works", "pi-ai", "package.json");
  const installed = existsSync(manifest) ? JSON.parse(readFileSync(manifest, "utf8")).version : undefined;
  if (installed !== rustPiVersion()) {
    problems.push(`@earendil-works/pi-ai: ${root} has ${installed}, the Rust port is pinned to ${rustPiVersion()}`);
  }
  if (problems.length > 0) {
    console.error(`ts-fixtures preflight failed: ${root} cannot generate the pi-ai fixtures.`);
    for (const problem of problems) console.error(`  ${problem}`);
    process.exit(1);
  }
  return root;
}

/**
 * The checkout a fixture reads main's TypeScript from: this repository, or `--ts-root <checkout>`.
 * The port follows `main`, whose app code this branch does not carry, so a golden of current
 * behaviour comes from a checkout of `main` (pass `--ts-commit <sha>` to record which one). Its
 * node_modules must match its own package-lock.json.
 */
export function tsRoot(extra = []) {
  const root = tsRootFlag();
  return checkedTsRoot(root, preflightProblems(extra, root));
}

/**
 * The same checkout for a golden that depends on these packages alone. Only they must match its
 * package-lock.json, so a checkout whose Pi packages are not installed yet can still be read.
 */
export function tsRootFor(packages) {
  const root = tsRootFlag();
  const lock = JSON.parse(readFileSync(join(root, "package-lock.json"), "utf8"));
  return checkedTsRoot(root, packageProblems(packages, root, lock));
}

function tsRootFlag() {
  const flag = process.argv.indexOf("--ts-root");
  return flag === -1 ? repoRoot : resolve(process.argv[flag + 1] ?? "");
}

function checkedTsRoot(root, problems) {
  if (problems.length > 0) {
    console.error(`ts-fixtures preflight failed: node_modules of ${root} differs from its package-lock.json.`);
    for (const problem of problems) console.error(`  ${problem}`);
    process.exit(1);
  }
  return root;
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
