import { spawnSync } from "node:child_process";
import { readFileSync } from "node:fs";
import path from "node:path";
import process from "node:process";
import { fileURLToPath } from "node:url";
import { isSafeDocumentationPath } from "./ci-changes.mjs";
import { listSourceFiles, selectRelatedCli, selectRelatedUnitFiles } from "./ci-related-tests.mjs";
import {
  PROJECT_ROOT,
  readPackageManifest,
  readRegistry,
  registryPreservedFiles,
  validateRegistry,
} from "./ci-test-registry.mjs";
import { buildPlan, executePlan } from "./run-ci-tests.mjs";

const TEST_FILE_PATTERN = /\.test\.(?:cjs|mjs|js|ts|tsx)$/u;
const DEFAULT_BASE_REFS = ["origin/main", "main"];

function usage() {
  console.log(`Usage: node scripts/run-local-related-tests.mjs [options] [paths...]

Selection:
  --changed           Select tests related to git working-tree changes (falls back to
                      committed changes ahead of origin/main when the working tree is clean)
  --base <ref>        Compare changes since merge-base(<ref>, HEAD) plus working-tree edits
  --related [paths]   Select tests related to explicit repository file paths
  --full              Allow launching the full runnable suite when selection falls back to mode "all"
  --unit-only         Skip related preserved suites (printing the skipped commands)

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
    base: null,
    full: false,
    unitOnly: false,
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
    if (argument === "--base") {
      const ref = argumentsList[index + 1];
      if (!ref || ref.startsWith("-")) {
        throw new Error("--base requires a git ref");
      }
      result.base = ref;
      index += 1;
      continue;
    }
    if (argument.startsWith("--base=")) {
      const ref = argument.slice("--base=".length).trim();
      if (!ref) {
        throw new Error("--base requires a git ref");
      }
      result.base = ref;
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
    if (argument === "--unit-only") {
      result.unitOnly = true;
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
      if (result.paths.length > 0 && !result.base) {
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

function collectUntrackedPaths({ cwd, env }) {
  const untracked = runGit(["ls-files", "--others", "--exclude-standard", "-z"], { cwd, env });
  if (untracked.status !== 0) {
    throw new Error(`git ls-files failed: ${(untracked.stderr || "unknown error").trim()}`);
  }
  return splitNullLines(untracked.stdout)
    .map((file) => normalizeRepoPath(file, cwd))
    .filter(Boolean);
}

function collectWorkingTreePaths({ cwd, env }) {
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

  for (const file of collectUntrackedPaths({ cwd, env })) {
    paths.add(file);
  }
  return [...paths].filter(Boolean).sort();
}

export function collectGitChanges({
  cwd = PROJECT_ROOT,
  env = process.env,
  base = null,
  defaultBaseRefs = DEFAULT_BASE_REFS,
} = {}) {
  if (base) {
    const resolvedBase = runGit(["rev-parse", "--verify", "--quiet", `${base}^{commit}`], {
      cwd,
      env,
    });
    if (resolvedBase.status !== 0) {
      throw new Error(`Invalid --base ref: ${base}`);
    }
    const mergeBaseResult = runGit(["merge-base", base, "HEAD"], { cwd, env });
    const diffTarget =
      mergeBaseResult.status === 0 && mergeBaseResult.stdout.trim()
        ? mergeBaseResult.stdout.trim()
        : resolvedBase.stdout.trim();
    const diffBase = runGit(["diff", "--name-only", "-z", diffTarget], { cwd, env });
    if (diffBase.status !== 0) {
      throw new Error(`git diff failed: ${(diffBase.stderr || "unknown error").trim()}`);
    }
    const paths = new Set(
      splitNullLines(diffBase.stdout).map((file) => normalizeRepoPath(file, cwd)),
    );
    for (const file of collectUntrackedPaths({ cwd, env })) {
      paths.add(file);
    }
    return {
      paths: [...paths].filter(Boolean).sort(),
      source: "base",
      baseRef: base,
    };
  }

  const workingTreePaths = collectWorkingTreePaths({ cwd, env });
  if (workingTreePaths.length > 0) {
    return {
      paths: workingTreePaths,
      source: "working-tree",
      baseRef: null,
    };
  }

  const headResult = runGit(["rev-parse", "--verify", "--quiet", "HEAD"], { cwd, env });
  const headSha = headResult.status === 0 ? headResult.stdout.trim() : "";
  if (!headSha) {
    return { paths: [], source: "clean", baseRef: null };
  }

  let resolvedDefaultRef = null;
  for (const candidateRef of defaultBaseRefs) {
    const refCheck = runGit(["rev-parse", "--verify", "--quiet", `${candidateRef}^{commit}`], {
      cwd,
      env,
    });
    if (refCheck.status !== 0) continue;
    if (!resolvedDefaultRef) resolvedDefaultRef = candidateRef;
    const mergeBaseResult = runGit(["merge-base", candidateRef, "HEAD"], { cwd, env });
    const mergeBase = mergeBaseResult.status === 0 ? mergeBaseResult.stdout.trim() : "";
    if (!mergeBase || mergeBase === headSha) continue;
    const committedDiff = runGit(["diff", "--name-only", "-z", mergeBase, "HEAD"], { cwd, env });
    if (committedDiff.status !== 0) {
      throw new Error(`git diff failed: ${(committedDiff.stderr || "unknown error").trim()}`);
    }
    const committedPaths = [
      ...new Set(
        splitNullLines(committedDiff.stdout)
          .map((file) => normalizeRepoPath(file, cwd))
          .filter(Boolean),
      ),
    ].sort();
    if (committedPaths.length > 0) {
      return {
        paths: committedPaths,
        source: "committed",
        baseRef: candidateRef,
      };
    }
  }

  return {
    paths: [],
    source: "clean",
    baseRef: resolvedDefaultRef,
  };
}

export function collectGitChangedPaths(options = {}) {
  return collectGitChanges(options).paths;
}

function normalizePreservedFileMap(registry, packageManifest, preservedFilesOverride, root) {
  const result = new Map();
  const addOwner = (file, id) => {
    const normalizedFile = normalizeRepoPath(file, root);
    if (!normalizedFile || !id) return;
    const existing = result.get(normalizedFile) ?? [];
    if (!existing.includes(id)) {
      result.set(normalizedFile, [...existing, id]);
    }
  };

  if (preservedFilesOverride) {
    const entries =
      preservedFilesOverride instanceof Map
        ? preservedFilesOverride.entries()
        : Object.entries(preservedFilesOverride);
    for (const [file, owners] of entries) {
      const list = Array.isArray(owners) ? owners : [owners];
      for (const owner of list) {
        const id = String(owner).split(/\s+/u)[0];
        addOwner(file, id);
      }
    }
    return result;
  }

  const hasSourceScripts = (registry.preserved ?? []).some((entry) =>
    Array.isArray(entry.sourceScripts),
  );
  if (!hasSourceScripts) {
    return result;
  }

  const manifest = packageManifest ?? readPackageManifest();
  for (const [file, owners] of registryPreservedFiles(registry, manifest)) {
    for (const owner of owners) {
      const id = String(owner).split(/\s+/u)[0];
      addOwner(file, id);
    }
  }
  return result;
}

export function buildLocalRelatedPlan({
  changedPaths,
  registry = readRegistry(),
  packageManifest,
  preservedFiles,
  workflowFiles,
  manualFiles,
  cliFiles,
  sourceFiles,
  readFile,
  root = PROJECT_ROOT,
  platform = process.platform,
  full = false,
  unitOnly = false,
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
      unregisteredTestFiles: [],
      selection: null,
      cliSelection: null,
      plan: null,
      skippedPreserved: [],
      skippedPlatformLanes: [],
      platform,
    };
  }

  const lanes = registry.lanes ?? [];
  const preservedEntries = registry.preserved ?? [];
  const preservedById = new Map(preservedEntries.map((entry) => [entry.id, entry]));
  const preservedOwnerLane = new Map();
  for (const lane of lanes) {
    for (const id of lane.preserved ?? []) {
      preservedOwnerLane.set(id, lane.name);
    }
  }

  const allUnitTestFiles = lanes.flatMap((lane) => lane.files ?? []);
  const unitFileSet = new Set(allUnitTestFiles);
  const preservedFileMap = normalizePreservedFileMap(
    registry,
    packageManifest,
    preservedFiles,
    root,
  );

  const knownTestFiles = new Set([
    ...allUnitTestFiles,
    ...preservedFileMap.keys(),
    ...(workflowFiles ?? []).map((file) => normalizeRepoPath(file, root)),
    ...(manualFiles ?? []).map((file) => normalizeRepoPath(file, root)),
    ...(cliFiles ?? []).map((file) => normalizeRepoPath(file, root)),
  ]);

  const unregisteredTestFiles = normalizedChanged.filter((file) => {
    if (!TEST_FILE_PATTERN.test(file)) return false;
    if (knownTestFiles.has(file)) return false;
    if (
      cliFiles === undefined &&
      file.startsWith("packages/cli/tests/") &&
      preservedById.has("cli-package")
    ) {
      return false;
    }
    return true;
  });

  if (unregisteredTestFiles.length > 0) {
    return {
      status: "unregistered-tests",
      changedPaths: normalizedChanged,
      unregisteredTestFiles,
      selection: null,
      cliSelection: null,
      plan: null,
      skippedPreserved: [],
      skippedPlatformLanes: [],
      platform,
    };
  }

  const reader = readFile ?? ((file) => readFileSync(path.join(root, file), "utf8"));
  const sources = sourceFiles ?? listSourceFiles(root);
  const combinedTestFiles = [...new Set([...allUnitTestFiles, ...preservedFileMap.keys()])];

  const cliSelection = preservedById.has("cli-package")
    ? selectRelatedCli({
        changedPaths: normalizedChanged,
        testFiles: allUnitTestFiles,
        sourceFiles: sources,
        readFile: reader,
      })
    : { run: false, reason: "not-configured" };

  const nonDocChanged = normalizedChanged.filter((file) => !isSafeDocumentationPath(file));
  const effectiveChanged = nonDocChanged.length > 0 ? nonDocChanged : normalizedChanged;
  const touchesCli = cliSelection.run && cliSelection.reason === "related";
  const touchesBroker =
    preservedById.has("computer-use-rust-native") &&
    effectiveChanged.some((file) => file.startsWith("native/computer-use-broker/"));

  let rawSelection = selectRelatedUnitFiles({
    changedPaths: normalizedChanged,
    testFiles: combinedTestFiles,
    sourceFiles: sources,
    readFile: reader,
  });

  if (rawSelection.mode === "all" && rawSelection.reason === "unmapped-path") {
    const handledByPreservedOnly = effectiveChanged.every(
      (file) =>
        (touchesCli && file.startsWith("packages/cli/")) ||
        (touchesBroker && file.startsWith("native/computer-use-broker/")),
    );
    if (handledByPreservedOnly) {
      rawSelection = { mode: "related", reason: "related", files: [] };
    }
  }

  const isLaneRunnable = (lane) => lane.name !== "macos" || platform === "darwin";
  const isPreservedRunnable = (id) =>
    (preservedOwnerLane.get(id) ?? "") !== "macos" || platform === "darwin";

  const runnableUnitPool = lanes.filter(isLaneRunnable).flatMap((lane) => lane.files ?? []);

  if (rawSelection.mode === "all" && !full) {
    return {
      status: "fallback-requires-full",
      changedPaths: normalizedChanged,
      unregisteredTestFiles: [],
      selection: { ...rawSelection, files: runnableUnitPool },
      cliSelection,
      plan: null,
      skippedPreserved: [],
      skippedPlatformLanes: [],
      platform,
    };
  }

  const selectedUnitSet = new Set(
    rawSelection.mode === "related"
      ? rawSelection.files.filter((file) => unitFileSet.has(file))
      : allUnitTestFiles,
  );

  const affectedPreservedSet = new Set();
  if (rawSelection.mode === "all") {
    for (const lane of lanes) {
      for (const id of lane.preserved ?? []) {
        if (preservedById.has(id)) affectedPreservedSet.add(id);
      }
    }
  } else {
    for (const file of rawSelection.files) {
      for (const id of preservedFileMap.get(file) ?? []) {
        if (preservedById.has(id)) affectedPreservedSet.add(id);
      }
    }
    if (cliSelection.run && preservedById.has("cli-package")) {
      affectedPreservedSet.add("cli-package");
    }
    if (touchesBroker) {
      affectedPreservedSet.add("computer-use-rust-native");
    }
  }

  const affectedPreservedIds = preservedEntries
    .map((entry) => entry.id)
    .filter((id) => affectedPreservedSet.has(id));

  const skippedPlatformLanes = [];
  for (const lane of lanes) {
    if (isLaneRunnable(lane)) continue;
    const laneFiles = (lane.files ?? []).filter((file) => selectedUnitSet.has(file));
    const lanePreserved = (lane.preserved ?? []).filter((id) => affectedPreservedSet.has(id));
    if (laneFiles.length > 0 || lanePreserved.length > 0) {
      skippedPlatformLanes.push({
        name: lane.name,
        files: laneFiles,
        preserved: lanePreserved,
      });
    }
  }

  const runnableLanes = lanes.filter(isLaneRunnable);
  const runnableUnitFiles = runnableLanes
    .flatMap((lane) => lane.files ?? [])
    .filter((file) => selectedUnitSet.has(file))
    .sort();
  const activeLanes = runnableLanes
    .filter((lane) => (lane.files ?? []).some((file) => selectedUnitSet.has(file)))
    .map((lane) => lane.name);

  const runnablePreservedIds = affectedPreservedIds.filter(isPreservedRunnable);
  const scheduledPreservedIds = unitOnly ? [] : runnablePreservedIds;
  const skippedPreserved = unitOnly
    ? runnablePreservedIds.map((id) => preservedById.get(id)).filter(Boolean)
    : [];

  const unitSelection = {
    ...rawSelection,
    files: runnableUnitFiles,
  };

  if (activeLanes.length === 0 && scheduledPreservedIds.length === 0) {
    if (skippedPlatformLanes.length > 0) {
      return {
        status: "platform-skipped",
        changedPaths: normalizedChanged,
        unregisteredTestFiles: [],
        selection: unitSelection,
        cliSelection,
        plan: null,
        skippedPreserved,
        skippedPlatformLanes,
        platform,
      };
    }
    if (skippedPreserved.length > 0) {
      return {
        status: "preserved-skipped",
        changedPaths: normalizedChanged,
        unregisteredTestFiles: [],
        selection: unitSelection,
        cliSelection,
        plan: null,
        skippedPreserved,
        skippedPlatformLanes,
        platform,
      };
    }
  }

  const scopedRegistry = {
    ...registry,
    lanes: runnableLanes.map((lane) => ({ ...lane, preserved: [] })),
  };

  const plan = buildPlan(scopedRegistry, {
    lanes: activeLanes,
    preserved: scheduledPreservedIds,
    allPreserved: false,
    defaultAll: false,
    list,
    dryRun,
    parallel,
    summary,
    json,
    selection: {
      unit: unitSelection,
      cli: cliSelection,
    },
  });

  return {
    status: "ready",
    changedPaths: normalizedChanged,
    unregisteredTestFiles: [],
    selection: unitSelection,
    cliSelection,
    plan,
    skippedPreserved,
    skippedPlatformLanes,
    platform,
  };
}

function commandText(command) {
  return command
    .map((part) => (/^[A-Za-z0-9_./:=@+-]+$/u.test(part) ? part : JSON.stringify(part)))
    .join(" ");
}

function printSkippedNotices(result) {
  for (const skippedLane of result.skippedPlatformLanes ?? []) {
    const parts = [];
    if (skippedLane.files.length > 0) parts.push(`${skippedLane.files.length} unit file(s)`);
    if (skippedLane.preserved.length > 0) {
      parts.push(`preserved: ${skippedLane.preserved.join(", ")}`);
    }
    console.log(
      `Skipping macOS-only lane "${skippedLane.name}" on ${result.platform} (${parts.join("; ")}).`,
    );
  }
  if ((result.skippedPreserved ?? []).length > 0) {
    console.log("Skipped related preserved suite(s) (--unit-only):");
    for (const entry of result.skippedPreserved) {
      console.log(`  [preserved:${entry.id}] ${commandText(entry.command)}`);
    }
  }
}

function printResult(result, options, gitInfo = null) {
  if (options.json) {
    console.log(
      JSON.stringify(
        {
          status: result.status,
          platform: result.platform,
          diffSource: gitInfo?.source ?? null,
          baseRef: gitInfo?.baseRef ?? null,
          changedPaths: result.changedPaths,
          unregisteredTestFiles: result.unregisteredTestFiles,
          selection: result.selection,
          cliSelection: result.cliSelection,
          skippedPlatformLanes: result.skippedPlatformLanes,
          skippedPreserved: result.skippedPreserved.map((entry) => ({
            id: entry.id,
            command: entry.command,
          })),
          prerequisites: result.plan?.prerequisites.map((entry) => ({
            id: entry.id,
            command: entry.command,
          })),
          lanes: result.plan?.lanes.map((lane) => ({
            name: lane.name,
            files: lane.files,
            prerequisites: lane.prerequisites ?? [],
          })),
          preserved: result.plan?.preserved.map((entry) => ({
            id: entry.id,
            kind: entry.kind,
            command: entry.command,
          })),
        },
        null,
        2,
      ),
    );
    return;
  }

  if (gitInfo?.source === "committed") {
    console.log(
      `Working tree is clean; using ${gitInfo.paths.length} committed change(s) ahead of ${gitInfo.baseRef}.`,
    );
  } else if (gitInfo?.source === "base") {
    console.log(`Comparing changes against merge-base with ${gitInfo.baseRef}.`);
  }

  if (result.status === "no-changes") {
    const baseHint = gitInfo?.baseRef ? ` or commits ahead of ${gitInfo.baseRef}` : "";
    console.log(
      `No working-tree changes${baseHint} detected; skipping tests. Pass --base <ref> (for example --base HEAD~1) to test committed changes.`,
    );
    return;
  }

  if (result.status === "unregistered-tests") {
    console.error(
      `Unregistered test file(s) detected: ${result.unregisteredTestFiles.join(", ")}.`,
    );
    console.error(
      "Register new test files in package.json and scripts/ci-test-registry.json, or run them directly with `npx tsx --test <file>`.",
    );
    return;
  }

  if (result.status === "fallback-requires-full") {
    console.log(
      `Related-test selection fell back to mode "all" (reason: ${result.selection.reason}; ${result.selection.files.length} runnable unit files on ${result.platform}).`,
    );
    console.log("Pass --full to launch the full runnable suite, or run `npm test`.");
    return;
  }

  if (result.status === "platform-skipped") {
    printSkippedNotices(result);
    console.log(`No runnable tests for ${result.platform}; selected tests require macOS.`);
    return;
  }

  if (result.status === "preserved-skipped") {
    printSkippedNotices(result);
    console.log("Re-run without --unit-only (or run the commands above directly) to execute them.");
    return;
  }

  const preservedSummary =
    result.plan.preserved.length > 0
      ? ` and ${result.plan.preserved.length} preserved suite(s)`
      : "";
  console.log(
    `Selected ${result.selection.files.length} related unit test file(s)${preservedSummary} from ${result.changedPaths.length} path(s) (mode: ${result.selection.mode}, reason: ${result.selection.reason}).`,
  );
  printSkippedNotices(result);
  for (const prerequisite of result.plan.prerequisites) {
    console.log(`[prerequisite:${prerequisite.id}] ${commandText(prerequisite.command)}`);
  }
  for (const lane of result.plan.lanes) {
    console.log(`[lane:${lane.name}] ${lane.files.length} file(s)`);
    for (const file of lane.files) {
      console.log(`  ${file}`);
    }
  }
  for (const entry of result.plan.preserved) {
    console.log(`[preserved:${entry.id}] ${commandText(entry.command)}`);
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

  const registry = readRegistry();
  const packageManifest = readPackageManifest();
  const validation = validateRegistry({ registry, packageManifest });

  const changedPaths = [];
  let gitInfo = null;
  if (options.changed) {
    gitInfo = collectGitChanges({ base: options.base });
    changedPaths.push(...gitInfo.paths);
  }
  if (options.paths.length > 0) {
    changedPaths.push(...options.paths);
  }

  const result = buildLocalRelatedPlan({
    changedPaths,
    registry,
    packageManifest,
    workflowFiles: validation.workflowFiles,
    manualFiles: validation.manualFiles,
    cliFiles: validation.cliFiles,
    full: options.full,
    unitOnly: options.unitOnly,
    parallel: options.parallel,
    dryRun: options.dryRun,
    list: options.list,
    summary: options.summary,
    json: options.json,
  });

  if (result.status === "no-changes") {
    printResult(result, options, gitInfo);
    return;
  }

  if (result.status === "unregistered-tests") {
    printResult(result, options, gitInfo);
    process.exitCode = 1;
    return;
  }

  if (result.status === "fallback-requires-full") {
    printResult(result, options, gitInfo);
    if (!options.dryRun && !options.list) {
      process.exitCode = 1;
    }
    return;
  }

  if (result.status === "platform-skipped" || result.status === "preserved-skipped") {
    printResult(result, options, gitInfo);
    return;
  }

  if (options.dryRun || options.list) {
    printResult(result, options, gitInfo);
    return;
  }

  if (gitInfo?.source === "committed") {
    console.log(
      `Working tree is clean; using ${gitInfo.paths.length} committed change(s) ahead of ${gitInfo.baseRef}.`,
    );
  } else if (gitInfo?.source === "base") {
    console.log(`Comparing changes against merge-base with ${gitInfo.baseRef}.`);
  }
  printSkippedNotices(result);
  const preservedSummary =
    result.plan.preserved.length > 0
      ? ` and ${result.plan.preserved.length} preserved suite(s)`
      : "";
  console.log(
    `Running ${result.selection.files.length} related unit test file(s)${preservedSummary} across ${result.plan.lanes.length} lane(s) (mode: ${result.selection.mode}, reason: ${result.selection.reason}).`,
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
