// Shared-layer scan (master plan D21, 9.1): which renderer/shared/* and main/shared/* modules
// does each v0.1 package's code reach, and which of them are reached by more than one package?
// Those modules belong in aiden-shared so no package depends on another for them.
//
// Package sources are approximated by the v0.1 test files of master plan Appendix A and the
// modules they import directly (the modules under test), two relative-import hops deep. A full
// transitive closure fans out through main/ into nearly the whole app and stops telling
// packages apart. Reads files only: it
// imports no TS or npm code, so it needs no preflight. Prints JSON to stdout.

import { existsSync, readFileSync } from "node:fs";
import { dirname, join, normalize, relative } from "node:path";
import { repoRoot } from "../lib/preflight.mjs";

const plan = readFileSync(join(repoRoot, "docs/plans/rust-rune-port-plan.md"), "utf8");
const appendix = plan.slice(plan.indexOf("## Appendix A"), plan.indexOf("## Appendix B"));
const packages = new Map();
let current = null;
for (const line of appendix.split("\n")) {
  const heading = /^#### `([^`]+)`/u.exec(line);
  if (heading) {
    current = heading[1];
    packages.set(current, []);
    continue;
  }
  const item = /^- `([^`]+)`/u.exec(line);
  if (item && current) packages.get(current).push(item[1]);
}

const IMPORT = /(?:import|export)\s[^"'`]*?from\s*["']([^"']+)["']|import\(\s*["']([^"']+)["']\s*\)/gu;

function resolveImport(from, spec) {
  if (!spec.startsWith(".")) return null;
  const base = normalize(join(dirname(from), spec)).replace(/\.js$/u, "");
  for (const candidate of [`${base}.ts`, `${base}.tsx`, `${base}/index.ts`, base]) {
    if (existsSync(join(repoRoot, candidate)) && /\.(ts|tsx)$/u.test(candidate)) return relative(repoRoot, join(repoRoot, candidate));
  }
  return null;
}

const MAX_HOPS = 2;

function closure(entry) {
  const seen = new Set();
  const queue = [[entry, 0]];
  while (queue.length > 0) {
    const [file, hops] = queue.shift();
    if (seen.has(file) || !existsSync(join(repoRoot, file))) continue;
    seen.add(file);
    // Stop at shared modules (they are what we count) and at the hop limit.
    if (hops >= MAX_HOPS || (hops > 0 && /^(renderer|main)\/shared\//u.test(file))) continue;
    const source = readFileSync(join(repoRoot, file), "utf8");
    for (const match of source.matchAll(IMPORT)) {
      const target = resolveImport(file, match[1] ?? match[2]);
      if (target && !target.includes(".test.")) queue.push([target, hops + 1]);
    }
  }
  return seen;
}

const users = new Map();
for (const [pkg, tests] of packages) {
  for (const test of tests) {
    for (const file of closure(test)) {
      if (!/^(renderer|main)\/shared\//u.test(file)) continue;
      if (!users.has(file)) users.set(file, new Set());
      users.get(file).add(pkg);
    }
  }
}

const shared = [...users]
  .filter(([, pkgs]) => pkgs.size > 1)
  .map(([module, pkgs]) => ({ module, packages: [...pkgs].sort() }))
  .sort((a, b) => b.packages.length - a.packages.length || a.module.localeCompare(b.module));
console.log(JSON.stringify({ packages: packages.size, modulesReached: users.size, crossPackage: shared }, null, 2));
