// Writes a fixture file under rust/parity/fixtures/<shard>/ with a provenance header, so every
// golden says which script and which TS commit produced it.

import { execFileSync } from "node:child_process";
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join, relative } from "node:path";
import { repoRoot } from "./preflight.mjs";

/** The TS commit a fixture came from: `--ts-commit <sha>` for another checkout, else HEAD. */
function tsCommit() {
  const flag = process.argv.indexOf("--ts-commit");
  if (flag !== -1 && process.argv[flag + 1]) return process.argv[flag + 1].slice(0, 9);
  try {
    return execFileSync("git", ["-C", repoRoot, "rev-parse", "--short=9", "HEAD"], { encoding: "utf8" }).trim();
  } catch {
    return "unknown";
  }
}

/** `writeFixture("foundation", "json-corpus.json", scriptUrl, body)`; returns the repo-relative path. */
export function writeFixture(shard, name, scriptPath, body) {
  const path = join(repoRoot, "rust", "parity", "fixtures", shard, name);
  mkdirSync(dirname(path), { recursive: true });
  const document = {
    generated: {
      by: relative(repoRoot, scriptPath),
      tsCommit: tsCommit(),
      node: process.version,
      note: "Generated; do not edit. Regenerate with `cargo xtask parity fixtures " + shard + "`.",
    },
    ...body,
  };
  writeFileSync(path, `${JSON.stringify(document, null, 2)}\n`);
  return relative(repoRoot, path);
}

/**
 * Replaces part of a fixture another script writes: `update(body)` changes the parsed document, and
 * its header says which part came from this script and commit.
 */
export function updateFixture(shard, name, scriptPath, part, update) {
  const path = join(repoRoot, "rust", "parity", "fixtures", shard, name);
  const document = JSON.parse(readFileSync(path, "utf8"));
  update(document);
  document.generated.parts = {
    ...document.generated.parts,
    [part]: { by: relative(repoRoot, scriptPath), tsCommit: tsCommit(), node: process.version },
  };
  writeFileSync(path, `${JSON.stringify(document, null, 2)}\n`);
  return relative(repoRoot, path);
}
