// Checks that the TS loaders accept the Rust-written ledgers: spending.json passes
// parseDurableSpendingDocument (the strict store's safety check, so no quarantine) and parses to
// the same document, and usage.json loads into createUsageStore with the same summary, and the
// next record writes the same bytes Rust wrote (usage-next.json), as DataStore writes them
// (compact, trailing newline).
//
// The files come from `cargo test -p aiden-limits --test golden`, in
// rust/parity/fixtures/providers/rust-written/. Usage: node --import tsx <this file>. Local only;
// no network.

process.env.TZ = "UTC";

import { readFileSync } from "node:fs";
import { join } from "node:path";
import { preflightProblems, repoRoot } from "../lib/preflight.mjs";

// The ledgers import no pi packages, so a stale `@earendil-works/*` install does not change them;
// any other mismatch still fails.
const problems = preflightProblems().filter((p) => !p.startsWith("@earendil-works/"));
if (problems.length > 0) {
  console.error("ts-fixtures preflight failed: node_modules differs from package-lock.json. Run `npm ci` first.");
  for (const problem of problems) console.error(`  ${problem}`);
  process.exit(1);
}

const { parseDurableSpendingDocument } = await import("../../../../main/services/spending-dispatch-ledger.ts");
const { createUsageStore } = await import("../../../../main/services/usage-store-core.ts");

const dir = join(repoRoot, "rust", "parity", "fixtures", "providers", "rust-written");
const read = (name) => readFileSync(join(dir, name), "utf8");
const NOW = Date.UTC(2026, 10, 10, 12, 0, 0);

let failed = 0;
function check(name, actual, expected) {
  if (actual === expected) {
    console.log(`ok   ${name}`);
  } else {
    failed += 1;
    console.log(`DIFF ${name}\n  ts:   ${actual.slice(0, 400)}\n  rust: ${expected.slice(0, 400)}`);
  }
}

/** JSON with sorted keys: parsing may list a row's keys in another order than a spread wrote them. */
function canonical(value) {
  if (Array.isArray(value)) return `[${value.map(canonical).join(",")}]`;
  if (value && typeof value === "object") {
    return `{${Object.keys(value).sort().map((key) => `${JSON.stringify(key)}:${canonical(value[key])}`).join(",")}}`;
  }
  return JSON.stringify(value);
}

const spending = read("spending.json");
check("spending.json ends as DataStore writes it", spending.endsWith("}\n") ? "compact" : "other", "compact");
check(
  "spending.json passes the strict safety check unchanged",
  canonical(parseDurableSpendingDocument(JSON.parse(spending))),
  canonical(JSON.parse(spending)),
);

const usage = read("usage.json");
let saved;
const store = createUsageStore(
  { load: async () => JSON.parse(usage), save: async (database) => void (saved = `${JSON.stringify(database)}\n`) },
  () => NOW,
);
check("usage.json summary", JSON.stringify(await store.summary("all")), read("usage-summary.json"));
await store.record({
  timestamp: NOW,
  source: "subagent",
  providerId: "anthropic",
  providerLabel: "anthropic",
  modelId: "claude-opus-4-5",
  modelLabel: "claude-opus-4-5",
  local: false,
  status: "completed",
  tokens: { input: 10, output: 5, cacheRead: 0, cacheWrite: 0, cacheWrite1h: 0, reasoning: 0, total: 15 },
  costStatus: "reported",
  costUsd: 0.01,
});
check("usage.json after the next record", saved ?? "", read("usage-next.json"));

if (failed) {
  console.error(`${failed} ledger checks differ between TS and Rust`);
  process.exit(1);
}
console.log("Rust-written ledgers read back unchanged");
