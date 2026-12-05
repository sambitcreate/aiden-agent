import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

import { ANALYTICS_EVENTS, EXCEPTION_EVENT } from "./analytics-events.js";

const root = join(dirname(fileURLToPath(import.meta.url)), "..", "..", "..");
const doc = readFileSync(join(root, "docs", "analytics.md"), "utf8");

function section(startHeading: string, endHeading: string): string {
  const start = doc.indexOf(startHeading);
  assert.ok(start >= 0, `docs/analytics.md is missing ${startHeading}`);
  const end = endHeading ? doc.indexOf(endHeading, start) : -1;
  assert.ok(
    !endHeading || end > start,
    `docs/analytics.md is missing ${endHeading} after ${startHeading}`,
  );
  return doc.slice(start, end > start ? end : undefined);
}

function rows(text: string): string[][] {
  return text
    .split("\n")
    .filter(
      (line) => line.startsWith("| ") && !line.startsWith("| ---") && !line.startsWith("| Event"),
    )
    .map((line) =>
      line
        .split("|")
        .slice(1, -1)
        .map((cell) => cell.trim()),
    );
}

function backticked(cell: string): string[] {
  return [...cell.matchAll(/`([^`]+)`/gu)].map((match) => match[1]);
}

test("docs/analytics.md documents exactly the registry's events", () => {
  const registry = new Set(Object.keys(ANALYTICS_EVENTS));
  const normalTables = new Set(
    rows(section("## What is sent", "## Crash reports"))
      .map((cells) => backticked(cells[0] ?? "")[0])
      .filter((event): event is string => Boolean(event)),
  );
  const crashTables = new Set(
    rows(section("## Crash reports", "## What is never sent"))
      .map((cells) => backticked(cells[1] ?? "").find((token) => !token.includes(":")))
      .filter((event): event is string => Boolean(event)),
  );

  const documentedRegistry = new Set([
    ...normalTables,
    ...[...crashTables].filter((event) => registry.has(event)),
  ]);
  assert.deepEqual(
    [...documentedRegistry].sort(),
    [...registry].sort(),
    "documented events and ANALYTICS_EVENTS must match in both directions",
  );

  // Every crash-table event must be the exception transport or a closed registry event.
  for (const event of crashTables) {
    assert.ok(
      event === EXCEPTION_EVENT || registry.has(event),
      `crash table documents ${event}, which is neither $exception nor a registry event`,
    );
  }
  assert.equal(EXCEPTION_EVENT, "$exception");
  assert.ok(crashTables.has(EXCEPTION_EVENT), "the crash table must document $exception");
  assert.ok(crashTables.has("app_crashed"), "the crash table must document app_crashed");
  assert.ok(!normalTables.has(EXCEPTION_EVENT), "$exception belongs to the crash table only");
});
