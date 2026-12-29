import { appendFileSync, readFileSync, rmSync } from "node:fs";
import os from "node:os";
import { createInterface } from "node:readline";
import { createRequire } from "node:module";
import path from "node:path";
import { spawn } from "node:child_process";
import { fileURLToPath } from "node:url";
import { PROJECT_ROOT, readRegistry, validateRegistry } from "./ci-test-registry.mjs";
import { readTestSelection } from "./ci-e2e-shards.mjs";

const require = createRequire(import.meta.url);
const tsxCli = require.resolve("tsx/cli");
const failureDigestReporter = fileURLToPath(
  new URL("./ci-failure-digest-reporter.mjs", import.meta.url),
);
const nodeExecutable = process.execPath;
const LANE_ALIASES = new Map([
  ["core", "core-git"],
  ["runtime", "runtime-subagents"],
  ["bots", "runtime-bots"],
  ["renderer", "renderer-other"],
  ["cli", "cli-unit"],
]);

function usage() {
  console.log(`Usage: node scripts/run-ci-tests.mjs [options]

Unit lanes:
  --lane <name>       Run one unit lane (repeatable); core/runtime/bots/renderer/cli are aliases

Execution:
  --parallel          Run the selected prerequisites concurrently, then the
                      unit lanes concurrently, then independent preserved
                      commands with bounded concurrency

Preserved modes:
  --preserved         Run all preserved commands (lane selection includes its assigned modes)
  --preserved=<id>    Run one preserved command (repeatable)

Inspection:
  --list              Print selected files and commands
  --dry-run           Print selected commands without executing them
  --summary           Print per-lane counts and elapsed times
  --json              Emit inspection output as JSON
  --help              Show this help`);
}

export function parseArguments(argumentsList) {
  const result = {
    lanes: [],
    preserved: [],
    allPreserved: false,
    list: false,
    dryRun: false,
    parallel: false,
    summary: false,
    json: false,
  };
  for (let index = 0; index < argumentsList.length; index += 1) {
    const argument = argumentsList[index];
    if (argument === "--help" || argument === "-h") {
      result.help = true;
      continue;
    }
    if (argument === "--list") {
      result.list = true;
      continue;
    }
    if (argument === "--dry-run") {
      result.dryRun = true;
      continue;
    }
    if (argument === "--parallel") {
      result.parallel = true;
      continue;
    }
    if (argument === "--summary") {
      result.summary = true;
      continue;
    }
    if (argument === "--json") {
      result.json = true;
      result.list = true;
      continue;
    }
    if (argument === "--preserved") {
      const next = argumentsList[index + 1];
      if (next && !next.startsWith("-") && !next.includes("/")) {
        result.preserved.push(next);
        index += 1;
      } else {
        result.allPreserved = true;
      }
      continue;
    }
    if (argument.startsWith("--preserved=")) {
      result.preserved.push(argument.slice("--preserved=".length));
      continue;
    }
    if (argument === "--lane") {
      const lane = argumentsList[index + 1];
      if (!lane || lane.startsWith("-")) throw new Error("--lane needs a lane name");
      result.lanes.push(lane);
      index += 1;
      continue;
    }
    if (argument.startsWith("--lane=")) {
      result.lanes.push(argument.slice("--lane=".length));
      continue;
    }
    if (!argument.startsWith("-")) {
      result.lanes.push(argument);
      continue;
    }
    throw new Error(`Unknown option: ${argument}`);
  }
  result.defaultAll =
    result.lanes.length === 0 && result.preserved.length === 0 && !result.allPreserved;
  return result;
}

function commandText(command) {
  return command
    .map((part) => (/^[A-Za-z0-9_./:=@+-]+$/u.test(part) ? part : JSON.stringify(part)))
    .join(" ");
}

function resolveCommand(command) {
  const [executable, ...argumentsList] = command;
  if (executable === "node") return [nodeExecutable, ...argumentsList];
  if (executable === "npm" && process.env.npm_execpath) {
    return [nodeExecutable, process.env.npm_execpath, ...argumentsList];
  }
  return command;
}

function parallelTestFlags(laneCount) {
  // Concurrent lanes pipe their output, which would switch Node to the verbose
  // TAP reporter. They also share one machine: split Node's default per-process
  // file concurrency between them so wall-clock budget tests are not starved.
  const workers = Math.max(1, Math.floor((os.availableParallelism() - 1) / Math.max(1, laneCount)));
  return [
    "--test-reporter=spec",
    "--test-reporter-destination=stdout",
    `--test-concurrency=${workers}`,
  ];
}

function reporterFlags(options, laneCount, digest) {
  // Naming a second reporter means naming the first: keep Node's own choice
  // (spec on a terminal, TAP otherwise) unless multiple lanes run side by side.
  const output =
    options.parallel && laneCount > 1
      ? parallelTestFlags(laneCount)
      : [
          `--test-reporter=${process.stdout.isTTY ? "spec" : "tap"}`,
          "--test-reporter-destination=stdout",
        ];
  return [
    ...output,
    `--test-reporter=${failureDigestReporter}`,
    `--test-reporter-destination=${digest}`,
  ];
}

function unitCommands(lane, options, laneCount) {
  // Some .mjs tests import TypeScript with .js specifiers. Preserve the tsx
  // resolver used by the original npm test graph for the whole ordinary lane.
  const digest = path.join(os.tmpdir(), `aiden-ci-failures-${lane.name}-${process.pid}.txt`);
  return [
    {
      id: `${lane.name}:tests`,
      lane: lane.name,
      files: lane.files,
      digest,
      command: [
        nodeExecutable,
        tsxCli,
        ...reporterFlags(options, laneCount, digest),
        "--test",
        ...lane.files,
      ],
    },
  ];
}

export function applyUnitSelection(files, selection) {
  if (!selection || selection.unit?.mode !== "related") return files;
  const allowed = new Set(selection.unit.files ?? []);
  return files.filter((file) => allowed.has(file));
}

export function buildPlan(registry, options) {
  const lanesByName = new Map((registry.lanes ?? []).map((lane) => [lane.name, lane]));
  const preservedById = new Map((registry.preserved ?? []).map((entry) => [entry.id, entry]));
  const laneNames =
    options.lanes.length > 0
      ? [...new Set(options.lanes.map((name) => LANE_ALIASES.get(name) ?? name))]
      : options.allPreserved || options.preserved.length > 0
        ? []
        : (registry.lanes ?? []).map((lane) => lane.name);
  for (const name of laneNames) {
    if (!lanesByName.has(name)) throw new Error(`Unknown CI unit lane: ${name}`);
  }

  const selection = options.selection;
  const selectedLanes = laneNames.map((name) => {
    const lane = lanesByName.get(name);
    return { ...lane, files: applyUnitSelection(lane.files ?? [], selection) };
  });
  const lanePreservedIds = selectedLanes.flatMap((lane) => lane.preserved ?? []);
  const skipUnreachableCli =
    selection?.cli?.run === false &&
    !options.allPreserved &&
    !options.preserved.includes("cli-package");
  const rawPreservedIds =
    options.allPreserved || options.defaultAll
      ? [...preservedById.keys()]
      : [...new Set([...lanePreservedIds, ...options.preserved])];
  const preservedIds = skipUnreachableCli
    ? rawPreservedIds.filter((id) => id !== "cli-package")
    : rawPreservedIds;
  for (const id of preservedIds) {
    if (!preservedById.has(id)) throw new Error(`Unknown preserved CI command: ${id}`);
  }

  const selectedPreserved = preservedIds.map((id) => preservedById.get(id));
  const prerequisiteIds = new Set();
  for (const lane of selectedLanes)
    for (const id of lane.prerequisites ?? []) prerequisiteIds.add(id);
  for (const entry of selectedPreserved)
    for (const id of entry.requires ?? []) prerequisiteIds.add(id);
  const prerequisites = (registry.prerequisites ?? []).filter((entry) =>
    prerequisiteIds.has(entry.id),
  );
  const declaredPrerequisites = new Set((registry.prerequisites ?? []).map((entry) => entry.id));
  for (const id of prerequisiteIds) {
    if (!declaredPrerequisites.has(id))
      throw new Error(`CI registry references missing prerequisite: ${id}`);
  }

  return {
    lanes: selectedLanes,
    preserved: selectedPreserved,
    prerequisites,
    unitCommands: selectedLanes
      .filter((lane) => lane.files.length > 0)
      .map((lane) => unitCommands(lane, options, selectedLanes.length))
      .flat(),
  };
}

function planSummary(plan) {
  return {
    prerequisites: plan.prerequisites.map((entry) => ({ id: entry.id, command: entry.command })),
    lanes: plan.lanes.map((lane) => ({
      name: lane.name,
      files: lane.files.length,
      ts: lane.files.filter((file) => /\.test\.(?:ts|tsx)$/u.test(file)).length,
      node: lane.files.filter((file) => /\.test\.(?:cjs|mjs|js)$/u.test(file)).length,
      prerequisites: lane.prerequisites ?? [],
      preserved: lane.preserved ?? [],
    })),
    preserved: plan.preserved.map((entry) => ({
      id: entry.id,
      kind: entry.kind,
      command: entry.command,
      requires: entry.requires ?? [],
    })),
  };
}

function printPlan(plan, options, validation) {
  const summary = planSummary(plan);
  if (options.json) {
    console.log(
      JSON.stringify(
        {
          sourceFiles: validation.sourceFiles.length,
          unitFiles: validation.unitFiles.length,
          preservedFiles: validation.preservedFiles.length,
          ...summary,
        },
        null,
        2,
      ),
    );
    return;
  }
  console.log(
    `CI registry: ${validation.sourceFiles.length} source files, ${validation.unitFiles.length} unit files, ${validation.preservedFiles.length} preserved files`,
  );
  for (const prerequisite of summary.prerequisites) {
    console.log(
      `[prerequisite:${prerequisite.id}] ${commandText(resolveCommand(prerequisite.command))}`,
    );
  }
  for (const lane of summary.lanes) {
    console.log(
      `[lane:${lane.name}] ${lane.files} files (${lane.ts} ts/tsx, ${lane.node} node tests)`,
    );
    if (lane.files === 0)
      console.log(`[lane:${lane.name}] no files selected; skipping node --test`);
    if (options.list) {
      const selected = plan.lanes.find((candidate) => candidate.name === lane.name);
      for (const file of selected.files) console.log(`  ${file}`);
    }
  }
  for (const entry of summary.preserved) {
    console.log(
      `[preserved:${entry.id}] ${entry.kind ?? "command"}: ${commandText(resolveCommand(entry.command))}`,
    );
  }
  for (const command of plan.unitCommands) {
    console.log(`[command:${command.id}] ${commandText(command.command)}`);
  }
}

function prefixLines(stream, prefix, target) {
  const lines = createInterface({ input: stream, crlfDelay: Infinity });
  lines.on("line", (line) => target.write(`${prefix} ${line}\n`));
  return new Promise((resolve) => lines.once("close", resolve));
}

function runCommand(command, label, { prefix } = {}) {
  return new Promise((resolve, reject) => {
    const child = spawn(command[0], command.slice(1), {
      cwd: PROJECT_ROOT,
      env: process.env,
      stdio: prefix ? ["ignore", "pipe", "pipe"] : "inherit",
      shell: false,
    });
    // Concurrent lanes share one terminal, so each output line names its lane.
    const drained = prefix
      ? Promise.all([
          prefixLines(child.stdout, prefix, process.stdout),
          prefixLines(child.stderr, prefix, process.stderr),
        ])
      : Promise.resolve();
    child.once("error", reject);
    child.once("exit", (code, signal) => {
      drained.then(() => {
        if (signal) reject(new Error(`${label} terminated by ${signal}`));
        else if (code !== 0) reject(new Error(`${label} exited with status ${code}`));
        else resolve();
      });
    });
  });
}

async function timedRun(command, options, timings, runOptions) {
  console.log(`\n[ci] ${command.id}: ${commandText(command.command)}`);
  if (options.dryRun) return;
  if (command.digest) rmSync(command.digest, { force: true });
  const started = Date.now();
  const record = (status) =>
    timings.push({
      id: command.id,
      lane: command.lane,
      files: command.files.length,
      seconds: (Date.now() - started) / 1000,
      status,
    });
  try {
    await runCommand(command.command, command.id, runOptions);
    record("passed");
  } catch (error) {
    record("failed");
    throw error;
  }
}

const PRESERVED_PARALLEL_CONCURRENCY = 2;

/**
 * Runs a group of independent commands: concurrently with each output line
 * prefixed when `--parallel` is set and multiple commands exist, one at a time
 * otherwise. A concurrent group lets every command finish before reporting all
 * of its failures.
 */
async function runGroup(commands, options, timings, prefix, { maxConcurrency } = {}) {
  if (!options.parallel || commands.length <= 1) {
    for (const command of commands) await timedRun(command, options, timings);
    return;
  }
  const limit =
    typeof maxConcurrency === "number" && maxConcurrency >= 1
      ? Math.min(maxConcurrency, commands.length)
      : commands.length;
  let nextIndex = 0;
  const failures = [];
  const workers = Array.from({ length: limit }, async () => {
    while (nextIndex < commands.length) {
      const command = commands[nextIndex++];
      try {
        await timedRun(command, options, timings, { prefix: prefix(command) });
      } catch (error) {
        failures.push(error);
      }
    }
  });
  await Promise.all(workers);
  if (failures.length > 0) throw new Error(failures.map((error) => error.message).join("; "));
}

export async function executePlan(plan, options) {
  for (const lane of plan.lanes ?? []) {
    if (lane.files.length === 0) {
      console.log(`[lane:${lane.name}] no files selected; skipping node --test`);
    }
  }
  const timings = [];
  const prerequisites = plan.prerequisites.map((entry) => ({
    id: `prerequisite:${entry.id}`,
    lane: "prerequisite",
    files: [],
    command: resolveCommand(entry.command),
  }));
  const preserved = plan.preserved.map((entry) => ({
    id: `preserved:${entry.id}`,
    lane: `preserved:${entry.kind ?? "command"}`,
    files: [],
    command: resolveCommand(entry.command),
  }));
  try {
    // Each prerequisite builds its own helper into its own output (and stamp)
    // with no shared temp directory or npm pre-hook, so they can overlap.
    await runGroup(prerequisites, options, timings, (command) => `[${command.id}]`);
    // Lanes share no build step, so they can overlap too.
    await runGroup(plan.unitCommands, options, timings, (command) => `[${command.lane}]`);
    // Independent preserved commands share no mutable build output once
    // prerequisites complete, so --parallel overlaps them with bounded
    // concurrency (2) to avoid saturating 3-vCPU macOS runners.
    await runGroup(preserved, options, timings, (command) => `[${command.id}]`, {
      maxConcurrency: PRESERVED_PARALLEL_CONCURRENCY,
    });
  } finally {
    if (!options.dryRun) printFailureDigests(plan.unitCommands);
    if (options.summary) printTimingSummary(timings);
  }
  return timings;
}

/** Each lane's failed tests again, after all of its output. */
function printFailureDigests(commands) {
  for (const command of commands) {
    if (!command.digest) continue;
    let digest = "";
    try {
      digest = readFileSync(command.digest, "utf8").trim();
    } catch {
      // A lane that never started, or a reporter that never ran, wrote nothing.
    }
    rmSync(command.digest, { force: true });
    if (!digest) continue;
    console.log(`\nFailed tests in ${command.id}:\n\n${digest}`);
    if (process.env.GITHUB_STEP_SUMMARY) {
      appendFileSync(
        process.env.GITHUB_STEP_SUMMARY,
        `## Failed tests in ${command.id}\n\n\`\`\`\n${digest}\n\`\`\`\n\n`,
      );
    }
  }
}

function printTimingSummary(timings) {
  if (timings.length === 0) {
    console.log("\nCI timing summary: dry-run (no elapsed timings)");
    return;
  }
  if (process.env.GITHUB_STEP_SUMMARY) {
    appendFileSync(
      process.env.GITHUB_STEP_SUMMARY,
      "## Test lane execution\n\n" +
        timings
          .map(
            (timing) =>
              `- ${timing.id}: ${timing.status}, ${timing.files} files, ${timing.seconds.toFixed(1)}s`,
          )
          .join("\n") +
        "\n",
    );
  }
  console.log("\nCI timing summary:");
  for (const timing of timings) {
    console.log(
      `  ${timing.id}: ${timing.status}, ${timing.files} files, ${timing.seconds.toFixed(1)}s`,
    );
  }
}

export async function main(argumentsList = process.argv.slice(2)) {
  const options = parseArguments(argumentsList);
  if (options.help) {
    usage();
    return;
  }
  const registry = readRegistry();
  const validation = validateRegistry({ registry });
  const plan = buildPlan(registry, { ...options, selection: readTestSelection() });
  if (options.list || options.dryRun) printPlan(plan, options, validation);
  if (options.list && !options.dryRun) return;
  await executePlan(plan, options);
}

const invokedScript = process.argv[1] ? path.resolve(process.argv[1]) : "";
if (invokedScript === fileURLToPath(import.meta.url)) {
  main().catch((error) => {
    console.error(`CI test runner failed: ${error.message}`);
    process.exitCode = 1;
  });
}
