import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import path from "node:path";
import process from "node:process";
import test from "node:test";
import { fileURLToPath } from "node:url";

import {
  IOS_UI_SHARD_COUNT,
  IOS_UI_TARGET_NAME,
  formatOnlyTestingArgs,
  parseShardSpec,
  planIosUiShards,
  selectIosUiShard,
} from "./ci-ios-ui-shards.mjs";
import { discoverIosUiTests } from "./ci-test-registry.mjs";

const PROJECT_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const SCRIPT_PATH = path.join(PROJECT_ROOT, "scripts/ci-ios-ui-shards.mjs");

test("parseShardSpec validates <index>/<total> boundaries", () => {
  assert.deepEqual(parseShardSpec("1/4"), { index: 1, total: 4 });
  assert.deepEqual(parseShardSpec("4/4"), { index: 4, total: 4 });
  for (const bad of ["", "0/4", "5/4", "1/0", "abc", "1/2/3", "-1/4"]) {
    assert.throws(() => parseShardSpec(bad), /Invalid shard specification|out of range/u, bad);
  }
});

test("planIosUiShards covers all discovered iOS UI tests evenly without duplicates or omissions", () => {
  const discovered = discoverIosUiTests(PROJECT_ROOT);
  assert.equal(discovered.classes.length, 16);
  assert.equal(discovered.tests.length, 131);

  const shards = planIosUiShards(discovered.tests, IOS_UI_SHARD_COUNT);
  assert.equal(shards.length, IOS_UI_SHARD_COUNT);

  const combined = shards.flat();
  assert.equal(combined.length, discovered.tests.length);
  assert.deepEqual([...new Set(combined)].sort(), [...discovered.tests].sort());

  // Counts differ by at most 1 across shards (33, 33, 33, 32 for 131 tests).
  const counts = shards.map((shard) => shard.length);
  assert.ok(Math.max(...counts) - Math.min(...counts) <= 1, `Unbalanced counts: ${counts}`);

  // AidenShellUITests is split evenly across every shard alongside the other classes.
  for (const shard of shards) {
    const shellCount = shard.filter((id) => id.startsWith("AidenShellUITests/")).length;
    const nonShellCount = shard.length - shellCount;
    assert.ok(
      shellCount >= 20,
      `Expected AidenShellUITests to be split across shards, got ${shellCount}`,
    );
    assert.ok(
      nonShellCount >= 11,
      `Expected other classes to be split across shards, got ${nonShellCount}`,
    );
  }
});

test("selectIosUiShard and CLI emit deterministic -only-testing arguments", () => {
  const discovered = discoverIosUiTests(PROJECT_ROOT);
  const seen = new Set();
  for (let i = 1; i <= IOS_UI_SHARD_COUNT; i += 1) {
    const spec = `${i}/${IOS_UI_SHARD_COUNT}`;
    const selection = selectIosUiShard(spec);
    assert.equal(selection.index, i);
    assert.equal(selection.total, IOS_UI_SHARD_COUNT);
    assert.equal(selection.count, selection.tests.length);
    assert.deepEqual(selection.onlyTestingArgs, formatOnlyTestingArgs(selection.tests));

    const cliArgs = spawnSync(process.execPath, [SCRIPT_PATH, spec, "--args"], {
      encoding: "utf8",
    });
    assert.equal(cliArgs.status, 0, cliArgs.stderr);
    const lines = cliArgs.stdout.trim().split("\n").filter(Boolean);
    assert.deepEqual(lines, selection.onlyTestingArgs);
    for (const line of lines) {
      assert.ok(line.startsWith(`-only-testing:${IOS_UI_TARGET_NAME}/`), line);
      seen.add(line.slice(`-only-testing:${IOS_UI_TARGET_NAME}/`.length));
    }
  }
  assert.deepEqual([...seen].sort(), [...discovered.tests].sort());

  const cliAll = spawnSync(process.execPath, [SCRIPT_PATH, "--list"], {
    encoding: "utf8",
  });
  assert.equal(cliAll.status, 0, cliAll.stderr);
  const parsed = JSON.parse(cliAll.stdout);
  assert.equal(parsed.total, IOS_UI_SHARD_COUNT);
  assert.equal(parsed.totalTests, discovered.tests.length);
  assert.equal(parsed.shards.length, IOS_UI_SHARD_COUNT);
});
