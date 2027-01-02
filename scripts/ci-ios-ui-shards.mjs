import path from "node:path";
import process from "node:process";
import { fileURLToPath } from "node:url";
import { discoverIosUiTests } from "./ci-test-registry.mjs";

const PROJECT_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");

export const IOS_UI_SHARD_COUNT = 4;
export const IOS_UI_TARGET_NAME = "AidenOnTheGoUITests";

export function parseShardSpec(spec) {
  const match = /^([1-9]\d*)\/([1-9]\d*)$/u.exec(String(spec ?? "").trim());
  if (!match) {
    throw new Error(`Invalid shard specification "${spec}"; expected <index>/<total> (e.g. 1/4)`);
  }
  const index = Number.parseInt(match[1], 10);
  const total = Number.parseInt(match[2], 10);
  if (index < 1 || index > total) {
    throw new Error(`Shard index ${index} out of range for total ${total}`);
  }
  return { index, total };
}

/**
 * Deterministically assigns sorted unique iOS UI test identifiers (`Class/method`)
 * evenly across `total` shards using round-robin striping, splitting large classes
 * such as `AidenShellUITests` alongside the remaining test classes.
 */
export function planIosUiShards(tests, total = IOS_UI_SHARD_COUNT) {
  if (!Number.isInteger(total) || total < 1) {
    throw new Error(`Shard total must be a positive integer, got ${total}`);
  }
  const sorted = [...new Set(tests)].sort();
  const shards = Array.from({ length: total }, () => []);
  for (let i = 0; i < sorted.length; i += 1) {
    shards[i % total].push(sorted[i]);
  }
  return shards;
}

export function formatOnlyTestingArgs(tests, targetName = IOS_UI_TARGET_NAME) {
  return tests.map((testId) => `-only-testing:${targetName}/${testId}`);
}

export function selectIosUiShard(spec, { root = PROJECT_ROOT, tests } = {}) {
  const { index, total } = parseShardSpec(spec);
  const allTests = tests ?? discoverIosUiTests(root).tests;
  const shards = planIosUiShards(allTests, total);
  const shardTests = shards[index - 1];
  return {
    index,
    total,
    count: shardTests.length,
    tests: shardTests,
    onlyTestingArgs: formatOnlyTestingArgs(shardTests),
  };
}

function main(argv = process.argv.slice(2)) {
  const flags = new Set(argv.filter((arg) => arg.startsWith("--")));
  const positional = argv.filter((arg) => !arg.startsWith("--"));

  if (positional.length === 0 && flags.has("--list")) {
    const discovered = discoverIosUiTests(PROJECT_ROOT);
    const shards = planIosUiShards(discovered.tests, IOS_UI_SHARD_COUNT);
    const payload = {
      total: IOS_UI_SHARD_COUNT,
      totalTests: discovered.tests.length,
      shards: shards.map((shardTests, i) => ({
        index: i + 1,
        total: IOS_UI_SHARD_COUNT,
        count: shardTests.length,
        tests: shardTests,
        onlyTestingArgs: formatOnlyTestingArgs(shardTests),
      })),
    };
    process.stdout.write(`${JSON.stringify(payload, null, 2)}\n`);
    return;
  }

  if (positional.length !== 1) {
    throw new Error(
      "Usage: node scripts/ci-ios-ui-shards.mjs <index>/<total> [--args|--list] | --list",
    );
  }

  const selection = selectIosUiShard(positional[0]);
  if (flags.has("--args")) {
    for (const arg of selection.onlyTestingArgs) {
      process.stdout.write(`${arg}\n`);
    }
    return;
  }
  process.stdout.write(`${JSON.stringify(selection, null, 2)}\n`);
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  main();
}
