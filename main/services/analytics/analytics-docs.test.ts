import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

import { ANALYTICS_EVENTS, EXCEPTION_EVENT } from "./analytics-events.js";

const root = join(dirname(fileURLToPath(import.meta.url)), "..", "..", "..");
const doc = readFileSync(join(root, "docs", "analytics.md"), "utf8");

function tableCells() {
  return doc
    .split("\n")
    .filter((line) => line.startsWith("| "))
    .map((line) => line.split("|").slice(1, -1).map((cell) => cell.trim()));
}

test("docs/analytics.md documents exactly the registry's events", () => {
  const registry = new Set(Object.keys(ANALYTICS_EVENTS));
  const normalTables = new Set<string>();
  const crashTables = new Set<string>();

  for (const cells of tableCells()) {
    const event = cells[0]?.match(/^`([^`]+)`$/u)?.[1];
    if (event) {
      normalTables.add(event);
      continue;
    }
    const sentAs = cells[1] ?? "";
    const crashEvent = sentAs.match(/`(\$exception|app_crashed)`/u)?.[1];
    if (crashEvent) crashTables.add(crashEvent);
  }

  // The crash table's `$exception` is the exception transport, not a registry
  // entry; every other documented event must be in the closed registry.
  const documented = new Set([...normalTables, ...crashTables]);
  const documentedRegistryEvents = [...documented].filter((event) => event !== EXCEPTION_EVENT);
  assert.deepEqual(
    documentedRegistryEvents.sort(),
    [...registry].sort(),
    "documented events and ANALYTICS_EVENTS must match in both directions",
  );

  assert.equal(EXCEPTION_EVENT, "$exception");
  assert.ok(crashTables.has(EXCEPTION_EVENT), "the crash table must document $exception");
  assert.ok(crashTables.has("app_crashed"), "the crash table must document app_crashed");
  assert.ok(!normalTables.has(EXCEPTION_EVENT), "$exception belongs to the crash table only");
});
