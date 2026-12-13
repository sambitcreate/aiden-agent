/* global console, process */

import { spawnSync } from "node:child_process";
import { readFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { listSourceFiles, selectRelatedUnitFiles } from "./ci-related-tests.mjs";
import { PROJECT_ROOT, readRegistry } from "./ci-test-registry.mjs";
import { buildPlan, executePlan } from "./run-ci-tests.mjs";

function usage() {
  console.log(`Usage: node scripts/run-local-related-tests.mjs [options] [paths...]

Selection:
  --changed           Select unit tests related to git working-tree changes (staged, unstaged, untracked)
  --related [paths]   Select unit tests related to explicit repository file paths
  --full              Allow launching the full unit suite when selection falls back to mode "all"

Execution:
  --parallel          Run prerequisites and active lanes concurrently
  --dry-run           Print selected files and planned commands without executing them
  --list              Print selected files and planned commands without executing them
  --summary           Print per-lane counts and elapsed times
  --json              Emit inspection output as JSON
  --help              Show this help`);
}

export function normalizeRepoPath(filePath, root = PROJECT_ROOT) {
  const raw = String(filePath ?? "").trim();
  if (!raw) return "";
  const relative = path.isAbsolute(raw) ? path.relative(root, raw) : raw;
  return relative.replaceAll("\\", "/").replace(/^\.\//u, "");
}

export function parseArguments(argumentsList) {
  const result = {
    changed: false,
    related: false,
    full: false,
    dryRun: false,
    list: false,
    parallel: false,
    summary: false,
    json: false,
    help: false,
    paths: [],
  };

  let positionalOnly = false;
  for (let index = 0; index < argumentsList.length; index += 1) {
    const argument = argumentsList[index];
    if (positionalOnly) {
      result.paths.push(argument);
      continue;
    }
    if (argument === "--") {
      positionalOnly = true;
      continue;
    }
    if (argument === "--help" || argument === "-h") {
      result.help = true;
      continue;
    }
    if (argument === "--changed") {
      result.changed = true;
      continue;
    }
    if (argument === "--related") {
      result.related = true;
      continue;
    }
    if (argument === "--full") {
      result.full = true;
      continue;
    }
    if (argument === "--dry-run") {
      result.dryRun = true;
      continue;
    }
    if (argument === "--list") {
      result.list = true;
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
    if (argument.startsWith("-")) {
      throw new Error(`Unknown option: ${argument}`);
    }
    result.paths.push(argument);
  }

  if (!result.help) {
    if (result.related && result.paths.length === 0) {
      throw new Error("--related requires at least one file path");
    }
    if (!result.changed && !result.related) {
      if (result.paths.length > 0) {
        result.related = true;
      } else {
        result.changed = true;
      }
    }
  }

  return result;
}

function runGit(args, { cwd = PROJECT_ROOT, env = process.env } = {}) {
  return spawnSync("git", args, {
    cwd,
    env,
    encoding: "utf8",
    maxBuffer: 16 * 1024 * 1024,
  });
}

function splitNullLines(output) {
  return String(output ?? "")
    .split("\0")
    .filter(Boolean);
}

export function collectGitChangedPaths({ cwd = PROJECT_ROOT, env = process.env } = {}) {
  const paths = new Set();
  const diffHead = runGit(["diff", "--name-only", "-z", "HEAD"], { cwd, env });
  if (diffHead.status === 0) {
    for (const file of splitNullLines(diffHead.stdout)) {
      paths.add(normalizeRepoPath(file, cwd));
    }
  } else {
    const diffCached = runGit(["diff", "--name-only", "--cached", "-z"], { cwd, env });
    if (diffCached.status !== 0) {
      throw new Error(
        `git diff failed: ${(diffCached.stderr || diffHead.stderr || "unknown error").trim()}`,
      );
    }
    for (const file of splitNullLines(diffCached.stdout)) {
      paths.add(normalizeRepoPath(file, cwd));
    }
    const diffWorktree = runGit(["diff", "--name-only", "-z"], { cwd, env });
    if (diffWorktree.status !== 0) {
      throw new Error(`git diff failed: ${(diffWorktree.stderr || "unknown error").trim()}`);
    }
    for (const file of splitNullLines(diffWorktree.stdout)) {
      paths.add(normalizeRepoPath(file, cwd));
    }
  }

  const untracked = runGit(["ls-files", "--others", "--exclude-standard", "-z"], { cwd, env });
  if (untracked.status !== 0) {
    throw new Error(`git ls-files failed: ${(untracked.stderr || "unknown error").trim()}`);
  }
  for (const file of splitNullLines(untracked.stdout)) {
    paths.add(normalizeRepoPath(file, cwd));
  }

  return [...paths].filter(Boolean).sort();
}

export function buildLocalRelatedPlan({
  changedPaths,
  registry = readRegistry(),
  sourceFiles,
  readFile,
  root = PROJECT_ROOT,
  full = false,
  parallel = false,
  dryRun = false,
  list = false,
  summary = false,
  json = false,
} = {}) {
  const normalizedChanged = [
    ...new Set((changedPaths ?? []).map((file) => normalizeRepoPath(file, root)).filter(Boolean)),
  ].sort();

  if (normalizedChanged.length === 0) {
    return {
      status: "no-changes",
      changedPaths: [],
      selection: null,
      plan: null,
    };
  }

  const testFiles = (registry.lanes ?? []).flatMap((lane) => lane.files ?? []);
  const reader = readFile ?? ((file) => readFileSync(path.join(root, file), "utf8"));
  const sources = sourceFiles ?? listSourceFiles(root);
  const selection = selectRelatedUnitFiles({
    changedPaths: normalizedChanged,
    testFiles,
    sourceFiles: sources,
    readFile: reader,
  });

  if (selection.mode === "all" && !full) {
    return {
      status: "fallback-requires-full",
      changedPaths: normalizedChanged,
      selection,
      plan: null,
    };
  }

  const matchedSet = new Set(selection.files);
  const activeLanes = (registry.lanes ?? [])
    .filter((lane) =>
      selection.mode === "related"
        ? (lane.files ?? []).some((file) => matchedSet.has(file))
        : (lane.files ?? []).length > 0,
    )
    .map((lane) => lane.name);

  const unitOnlyRegistry = {
    ...registry,
    lanes: (registry.lanes ?? []).map((lane) => ({ ...lane, preserved: [] })),
  };

  const plan = buildPlan(unitOnlyRegistry, {
    lanes: activeLanes,
    preserved: [],
    allPreserved: false,
    defaultAll: false,
    list,
    dryRun,
    parallel,
    summary,
    json,
    selection: {
      unit: selection,
      cli: { run: false, reason: "local-unit-only" },
    },
  });

  return {
    status: "ready",
    changedPaths: normalizedChanged,
    selection,
    plan,
  };
}

function commandText(command) {
  return command
    .map((part) => (/^[A-Za-z0-9_./:=@+-]+$/u.test(part) ? part : JSON.stringify(part)))
    .join(" ");
}

function printResult(result, options) {
  if (options.json) {
    console.log(
      JSON.stringify(
        {
          status: result.status,
          changedPaths: result.changedPaths,
          selection: result.selection,
          prerequisites: result.plan?.prerequisites.map((entry) => ({
            id: entry.id,
            command: entry.command,
          })),
          lanes: result.plan?.lanes.map((lane) => ({
            name: lane.name,
            files: lane.files,
            prerequisites: lane.prerequisites ?? [],
          })),
        },
        null,
        2,
      ),
    );
    return;
  }

  if (result.status === "no-changes") {
    console.log("No changed files detected; skipping tests.");
    return;
  }

  if (result.status === "fallback-requires-full") {
    console.log(
      `Related-test selection fell back to mode "all" (reason: ${result.selection.reason}; ${result.selection.files.length} unit files).`,
    );
    console.log("Pass --full to launch the full unit suite, or run `npm test`.");
    return;
  }

  console.log(
    `Selected ${result.selection.files.length} related unit test file(s) from ${result.changedPaths.length} path(s) (mode: ${result.selection.mode}, reason: ${result.selection.reason}).`,
  );
  for (const prerequisite of result.plan.prerequisites) {
    console.log(`[prerequisite:${prerequisite.id}] ${commandText(prerequisite.command)}`);
  }
  for (const lane of result.plan.lanes) {
    console.log(`[lane:${lane.name}] ${lane.files.length} file(s)`);
    for (const file of lane.files) {
      console.log(`  ${file}`);
    }
  }
  for (const command of result.plan.unitCommands) {
    console.log(`[command:${command.id}] ${commandText(command.command)}`);
  }
}

export async function main(argumentsList = process.argv.slice(2)) {
  const options = parseArguments(argumentsList);
  if (options.help) {
    usage();
    return;
  }

  const changedPaths = [];
  if (options.changed) {
    changedPaths.push(...collectGitChangedPaths());
  }
  if (options.paths.length > 0) {
    changedPaths.push(...options.paths);
  }

  const result = buildLocalRelatedPlan({
    changedPaths,
    full: options.full,
    parallel: options.parallel,
    dryRun: options.dryRun,
    list: options.list,
    summary: options.summary,
    json: options.json,
  });

  if (result.status === "no-changes") {
    printResult(result, options);
    return;
  }

  if (result.status === "fallback-requires-full") {
    printResult(result, options);
    if (!options.dryRun && !options.list) {
      process.exitCode = 1;
    }
    return;
  }

  if (options.dryRun || options.list) {
    printResult(result, options);
    return;
  }

  console.log(
    `Running ${result.selection.files.length} related unit test file(s) across ${result.plan.lanes.length} lane(s) (mode: ${result.selection.mode}, reason: ${result.selection.reason}).`,
  );
  await executePlan(result.plan, {
    dryRun: false,
    parallel: options.parallel,
    summary: options.summary,
  });
}

const invokedScript = process.argv[1] ? path.resolve(process.argv[1]) : "";
if (invokedScript === fileURLToPath(import.meta.url)) {
  main().catch((error) => {
    console.error(`Local related-test runner failed: ${error.message}`);
    process.exitCode = 1;
  });
}
