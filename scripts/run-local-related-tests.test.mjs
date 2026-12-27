import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import process from "node:process";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { readRegistry } from "./ci-test-registry.mjs";
import {
  buildLocalRelatedPlan,
  collectGitChangedPaths,
  collectGitChanges,
  normalizeRepoPath,
  parseArguments,
} from "./run-local-related-tests.mjs";
import { shouldRunCiPolicy } from "./run-pre-commit.mjs";

const REPO_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const RUNNER_PATH = path.join(REPO_ROOT, "scripts/run-local-related-tests.mjs");

function sanitizedGitEnv() {
  const env = { ...process.env };
  for (const key of Object.keys(env)) {
    if (key.startsWith("GIT_") || key === "AIDEN_WORKTREE_ROOT" || key === "AIDEN_COMMON_ROOT") {
      delete env[key];
    }
  }
  env.GIT_CONFIG_GLOBAL = "/dev/null";
  env.GIT_CONFIG_SYSTEM = "/dev/null";
  env.GIT_AUTHOR_NAME = "Test";
  env.GIT_AUTHOR_EMAIL = "test@example.com";
  env.GIT_COMMITTER_NAME = "Test";
  env.GIT_COMMITTER_EMAIL = "test@example.com";
  return env;
}

function runGit(cwd, args, env = sanitizedGitEnv()) {
  const result = spawnSync("git", args, { cwd, env, encoding: "utf8" });
  if (result.error) throw result.error;
  assert.equal(result.status, 0, `git ${args.join(" ")} failed: ${result.stderr}`);
  return result;
}

function createFixtureRegistry() {
  return {
    version: 1,
    lanes: [
      {
        name: "runtime-subagents",
        prerequisites: ["worktree-remover-build", "lease-flock-build"],
        preserved: ["browser"],
        files: ["main/services/bot-lock.test.ts", "main/services/bot-worker.test.ts"],
      },
      {
        name: "renderer-other",
        prerequisites: ["worktree-remover-build"],
        preserved: ["cli-package"],
        files: ["renderer/lib/format.test.ts"],
      },
      {
        name: "macos",
        prerequisites: ["worktree-remover-build"],
        preserved: ["terminal-coverage", "computer-use-rust-native"],
        files: ["main/services/keychain-darwin.test.ts"],
      },
    ],
    prerequisites: [
      {
        id: "worktree-remover-build",
        command: ["npm", "run", "build:worktree-remover"],
      },
      {
        id: "lease-flock-build",
        command: ["npm", "run", "build:lease-flock"],
      },
    ],
    preserved: [
      { id: "browser", kind: "browser", command: ["npm", "run", "test:browser"] },
      { id: "cli-package", kind: "cli", command: ["npm", "run", "test:cli"] },
      {
        id: "terminal-coverage",
        kind: "coverage",
        command: ["npm", "run", "test:terminal:coverage"],
      },
      {
        id: "computer-use-rust-native",
        kind: "rust",
        command: ["npm", "run", "test:computer-use:native"],
      },
    ],
  };
}

function createFixtureSources() {
  const files = new Map([
    ["main/services/bot-lock.ts", "export const lock = () => true;\n"],
    [
      "main/services/bot-lock.test.ts",
      'import { lock } from "./bot-lock.ts";\nexport const ok = lock();\n',
    ],
    ["main/services/bot-worker.ts", 'import { lock } from "./bot-lock.ts";\nexport { lock };\n'],
    [
      "main/services/bot-worker.test.ts",
      'import { lock } from "./bot-worker.ts";\nexport const ok = lock();\n',
    ],
    ["main/services/browser/approval.ts", "export const approve = () => true;\n"],
    [
      "main/services/browser/approval.test.ts",
      'import { approve } from "./approval.ts";\nexport const ok = approve();\n',
    ],
    ["main/services/keychain-darwin.ts", "export const readKeychain = () => true;\n"],
    [
      "main/services/keychain-darwin.test.ts",
      'import { readKeychain } from "./keychain-darwin.ts";\nexport const ok = readKeychain();\n',
    ],
    ["main/services/terminal.ts", "export const spawnTerm = () => true;\n"],
    [
      "main/services/terminal.test.ts",
      'import { spawnTerm } from "./terminal.ts";\nexport const ok = spawnTerm();\n',
    ],
    ["main/services/unregistered-new.test.ts", "export const fresh = true;\n"],
    ["renderer/lib/format.ts", "export const format = (s: string) => s.trim();\n"],
    [
      "renderer/lib/format.test.ts",
      'import { format } from "./format.ts";\nexport const ok = format("x");\n',
    ],
    ["packages/cli/src/server.ts", "export const serve = () => true;\n"],
  ]);
  const preservedFiles = {
    "main/services/browser/approval.test.ts": ["browser"],
    "main/services/terminal.test.ts": ["terminal-coverage"],
  };
  return {
    sourceFiles: [...files.keys()],
    preservedFiles,
    readFile: (file) => {
      if (!files.has(file)) throw new Error(`Missing fixture file: ${file}`);
      return files.get(file);
    },
  };
}

test("parseArguments handles --changed, --base, --related, --unit-only, --dry-run, --full, and validation", () => {
  assert.deepEqual(parseArguments([]), {
    changed: true,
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
  });

  const related = parseArguments([
    "--related",
    "--dry-run",
    "--parallel",
    "--unit-only",
    "main/services/bot-lock.ts",
  ]);
  assert.equal(related.related, true);
  assert.equal(related.changed, false);
  assert.equal(related.unitOnly, true);
  assert.equal(related.dryRun, true);
  assert.equal(related.parallel, true);
  assert.deepEqual(related.paths, ["main/services/bot-lock.ts"]);

  const withBase = parseArguments(["--base", "origin/main"]);
  assert.equal(withBase.changed, true);
  assert.equal(withBase.base, "origin/main");

  const withBaseEq = parseArguments(["--changed", "--base=HEAD~2"]);
  assert.equal(withBaseEq.changed, true);
  assert.equal(withBaseEq.base, "HEAD~2");

  assert.throws(() => parseArguments(["--related"]), /--related requires at least one file path/u);
  assert.throws(() => parseArguments(["--base"]), /--base requires a git ref/u);
  assert.throws(() => parseArguments(["--base="]), /--base requires a git ref/u);
  assert.throws(() => parseArguments(["--bogus-flag"]), /Unknown option: --bogus-flag/u);
  assert.equal(normalizeRepoPath("./main\\services\\foo.ts"), "main/services/foo.ts");
});

test("buildLocalRelatedPlan selects related unit tests via reverse imports without pulling unrelated preserved suites", () => {
  const registry = createFixtureRegistry();
  const { sourceFiles, preservedFiles, readFile } = createFixtureSources();

  const runtimeResult = buildLocalRelatedPlan({
    changedPaths: ["./main/services/bot-lock.ts"],
    registry,
    preservedFiles,
    sourceFiles,
    readFile,
    platform: "darwin",
  });

  assert.equal(runtimeResult.status, "ready");
  assert.equal(runtimeResult.selection.mode, "related");
  assert.deepEqual(runtimeResult.selection.files, [
    "main/services/bot-lock.test.ts",
    "main/services/bot-worker.test.ts",
  ]);
  assert.deepEqual(
    runtimeResult.plan.lanes.map((lane) => lane.name),
    ["runtime-subagents"],
  );
  assert.deepEqual(
    runtimeResult.plan.prerequisites.map((entry) => entry.id),
    ["worktree-remover-build", "lease-flock-build"],
  );
  assert.deepEqual(runtimeResult.plan.preserved, []);
  assert.equal(runtimeResult.plan.unitCommands.length, 1);
  assert.deepEqual(runtimeResult.plan.unitCommands[0].files, [
    "main/services/bot-lock.test.ts",
    "main/services/bot-worker.test.ts",
  ]);

  const rendererResult = buildLocalRelatedPlan({
    changedPaths: ["renderer/lib/format.ts"],
    registry,
    preservedFiles,
    sourceFiles,
    readFile,
    platform: "darwin",
  });

  assert.equal(rendererResult.status, "ready");
  assert.deepEqual(rendererResult.selection.files, ["renderer/lib/format.test.ts"]);
  assert.deepEqual(rendererResult.plan.preserved, []);
  assert.deepEqual(
    rendererResult.plan.prerequisites.map((entry) => entry.id),
    ["worktree-remover-build"],
    "only prerequisites for active lanes should be included",
  );
});

test("buildLocalRelatedPlan fails on unregistered changed test files even in mixed source + test changes", () => {
  const registry = createFixtureRegistry();
  const { sourceFiles, preservedFiles, readFile } = createFixtureSources();

  const mixedResult = buildLocalRelatedPlan({
    changedPaths: ["main/services/bot-lock.ts", "main/services/unregistered-new.test.ts"],
    registry,
    preservedFiles,
    sourceFiles,
    readFile,
    platform: "darwin",
  });

  assert.equal(mixedResult.status, "unregistered-tests");
  assert.deepEqual(mixedResult.unregisteredTestFiles, ["main/services/unregistered-new.test.ts"]);
  assert.equal(mixedResult.plan, null);

  const fullResult = buildLocalRelatedPlan({
    changedPaths: ["main/services/unregistered-new.test.ts"],
    registry,
    preservedFiles,
    sourceFiles,
    readFile,
    platform: "darwin",
    full: true,
  });

  assert.equal(fullResult.status, "unregistered-tests");
  assert.deepEqual(fullResult.unregisteredTestFiles, ["main/services/unregistered-new.test.ts"]);
});

test("buildLocalRelatedPlan schedules related preserved suites and reports them when --unit-only is set", () => {
  const registry = createFixtureRegistry();
  const { sourceFiles, preservedFiles, readFile } = createFixtureSources();

  const browserResult = buildLocalRelatedPlan({
    changedPaths: ["main/services/browser/approval.ts"],
    registry,
    preservedFiles,
    sourceFiles,
    readFile,
    platform: "linux",
  });
  assert.equal(browserResult.status, "ready");
  assert.deepEqual(browserResult.plan.lanes, []);
  assert.deepEqual(
    browserResult.plan.preserved.map((entry) => entry.id),
    ["browser"],
  );

  const browserUnitOnly = buildLocalRelatedPlan({
    changedPaths: ["main/services/browser/approval.ts"],
    registry,
    preservedFiles,
    sourceFiles,
    readFile,
    platform: "linux",
    unitOnly: true,
  });
  assert.equal(browserUnitOnly.status, "preserved-skipped");
  assert.deepEqual(
    browserUnitOnly.skippedPreserved.map((entry) => entry.id),
    ["browser"],
  );

  const cliResult = buildLocalRelatedPlan({
    changedPaths: ["packages/cli/src/server.ts"],
    registry,
    preservedFiles,
    sourceFiles,
    readFile,
    platform: "linux",
  });
  assert.equal(cliResult.status, "ready");
  assert.equal(cliResult.selection.mode, "related");
  assert.deepEqual(cliResult.selection.files, []);
  assert.deepEqual(
    cliResult.plan.preserved.map((entry) => entry.id),
    ["cli-package"],
  );
});

test("buildLocalRelatedPlan filters out the macos lane and its preserved commands on Linux", () => {
  const registry = createFixtureRegistry();
  const { sourceFiles, preservedFiles, readFile } = createFixtureSources();

  const linuxFull = buildLocalRelatedPlan({
    changedPaths: ["package.json"],
    registry,
    preservedFiles,
    sourceFiles,
    readFile,
    platform: "linux",
    full: true,
  });
  assert.equal(linuxFull.status, "ready");
  assert.deepEqual(
    linuxFull.plan.lanes.map((lane) => lane.name),
    ["runtime-subagents", "renderer-other"],
  );
  assert.deepEqual(
    linuxFull.plan.preserved.map((entry) => entry.id),
    ["browser", "cli-package"],
  );
  assert.deepEqual(linuxFull.skippedPlatformLanes, [
    {
      name: "macos",
      files: ["main/services/keychain-darwin.test.ts"],
      preserved: ["terminal-coverage", "computer-use-rust-native"],
    },
  ]);

  const darwinFull = buildLocalRelatedPlan({
    changedPaths: ["package.json"],
    registry,
    preservedFiles,
    sourceFiles,
    readFile,
    platform: "darwin",
    full: true,
  });
  assert.equal(darwinFull.status, "ready");
  assert.deepEqual(
    darwinFull.plan.lanes.map((lane) => lane.name),
    ["runtime-subagents", "renderer-other", "macos"],
  );
  assert.deepEqual(
    darwinFull.plan.preserved.map((entry) => entry.id),
    ["browser", "cli-package", "terminal-coverage", "computer-use-rust-native"],
  );
  assert.deepEqual(darwinFull.skippedPlatformLanes, []);

  const linuxMacosOnly = buildLocalRelatedPlan({
    changedPaths: ["main/services/keychain-darwin.ts"],
    registry,
    preservedFiles,
    sourceFiles,
    readFile,
    platform: "linux",
  });
  assert.equal(linuxMacosOnly.status, "platform-skipped");
  assert.deepEqual(linuxMacosOnly.skippedPlatformLanes, [
    {
      name: "macos",
      files: ["main/services/keychain-darwin.test.ts"],
      preserved: [],
    },
  ]);
  assert.equal(linuxMacosOnly.plan, null);

  const linuxTerminalOnly = buildLocalRelatedPlan({
    changedPaths: ["main/services/terminal.ts"],
    registry,
    preservedFiles,
    sourceFiles,
    readFile,
    platform: "linux",
  });
  assert.equal(linuxTerminalOnly.status, "platform-skipped");
  assert.deepEqual(linuxTerminalOnly.skippedPlatformLanes, [
    {
      name: "macos",
      files: [],
      preserved: ["terminal-coverage"],
    },
  ]);
});

test("buildLocalRelatedPlan blocks mode 'all' fallback unless --full is passed", () => {
  const registry = createFixtureRegistry();
  const { sourceFiles, preservedFiles, readFile } = createFixtureSources();

  const infraBlocked = buildLocalRelatedPlan({
    changedPaths: ["package.json"],
    registry,
    preservedFiles,
    sourceFiles,
    readFile,
    platform: "linux",
    full: false,
  });
  assert.equal(infraBlocked.status, "fallback-requires-full");
  assert.equal(infraBlocked.selection.mode, "all");
  assert.equal(infraBlocked.selection.reason, "infrastructure");
  assert.equal(infraBlocked.plan, null);

  const unmappedBlocked = buildLocalRelatedPlan({
    changedPaths: ["unknown/unmapped-file.txt"],
    registry,
    preservedFiles,
    sourceFiles,
    readFile,
    platform: "linux",
    full: false,
  });
  assert.equal(unmappedBlocked.status, "fallback-requires-full");
  assert.equal(unmappedBlocked.selection.mode, "all");
  assert.equal(unmappedBlocked.selection.reason, "unmapped-path");
  assert.equal(unmappedBlocked.plan, null);
});

test("buildLocalRelatedPlan returns no-changes when changedPaths is empty", () => {
  const result = buildLocalRelatedPlan({
    changedPaths: [],
    registry: createFixtureRegistry(),
  });
  assert.equal(result.status, "no-changes");
  assert.deepEqual(result.changedPaths, []);
  assert.equal(result.plan, null);
});

test("collectGitChanges detects working-tree edits, falls back to committed changes ahead of main, and honors --base", async () => {
  const tempRepo = await mkdtemp(path.join(os.tmpdir(), "aiden-local-related-git-"));
  const env = sanitizedGitEnv();
  try {
    runGit(tempRepo, ["init", "-b", "main"], env);
    await mkdir(path.join(tempRepo, "main/services"), { recursive: true });
    await writeFile(path.join(tempRepo, "main/services/staged.ts"), "export const a = 1;\n");
    await writeFile(path.join(tempRepo, "main/services/unstaged.ts"), "export const b = 1;\n");
    await writeFile(path.join(tempRepo, ".gitignore"), "ignored.log\n");
    runGit(tempRepo, ["add", "."], env);
    runGit(tempRepo, ["commit", "-m", "initial"], env);

    const onMainClean = collectGitChanges({ cwd: tempRepo, env });
    assert.deepEqual(onMainClean, { paths: [], source: "clean", baseRef: "main" });
    assert.deepEqual(collectGitChangedPaths({ cwd: tempRepo, env }), []);

    // Feature branch with a clean working tree falls back to committed changes vs main.
    runGit(tempRepo, ["checkout", "-b", "feature/committed"], env);
    await writeFile(path.join(tempRepo, "main/services/committed.ts"), "export const c = 1;\n");
    runGit(tempRepo, ["add", "main/services/committed.ts"], env);
    runGit(tempRepo, ["commit", "-m", "add committed file"], env);

    const committedFallback = collectGitChanges({ cwd: tempRepo, env });
    assert.deepEqual(committedFallback, {
      paths: ["main/services/committed.ts"],
      source: "committed",
      baseRef: "main",
    });

    // Dirty working tree takes precedence over base-branch fallback unless --base is specified.
    await writeFile(path.join(tempRepo, "main/services/staged.ts"), "export const a = 2;\n");
    runGit(tempRepo, ["add", "main/services/staged.ts"], env);
    await writeFile(path.join(tempRepo, "main/services/unstaged.ts"), "export const b = 2;\n");
    await writeFile(path.join(tempRepo, "main/services/untracked.ts"), "export const d = 3;\n");
    await writeFile(path.join(tempRepo, "ignored.log"), "ignore me\n");

    const dirtyChanges = collectGitChanges({ cwd: tempRepo, env });
    assert.deepEqual(dirtyChanges, {
      paths: ["main/services/staged.ts", "main/services/unstaged.ts", "main/services/untracked.ts"],
      source: "working-tree",
      baseRef: null,
    });

    // Explicit --base combines committed changes since merge-base plus working-tree edits.
    const explicitBase = collectGitChanges({ cwd: tempRepo, env, base: "main" });
    assert.deepEqual(explicitBase, {
      paths: [
        "main/services/committed.ts",
        "main/services/staged.ts",
        "main/services/unstaged.ts",
        "main/services/untracked.ts",
      ],
      source: "base",
      baseRef: "main",
    });

    assert.throws(
      () => collectGitChanges({ cwd: tempRepo, env, base: "refs/heads/does-not-exist" }),
      /Invalid --base ref/u,
    );
  } finally {
    await rm(tempRepo, { recursive: true, force: true });
  }
});

test("CLI --dry-run prints related selection, preserved suites, unregistered errors, and fallback guidance", () => {
  const registry = readRegistry();
  const runtimeLane = registry.lanes.find((lane) => lane.name === "runtime-subagents");
  assert.ok(runtimeLane && runtimeLane.files.length > 0);
  const sampleTest = runtimeLane.files[0];

  const dryRun = spawnSync(process.execPath, [RUNNER_PATH, "--related", "--dry-run", sampleTest], {
    cwd: REPO_ROOT,
    encoding: "utf8",
  });
  assert.equal(dryRun.status, 0, dryRun.stderr);
  assert.match(dryRun.stdout, /Selected \d+ related unit test file\(s\)/u);
  assert.match(dryRun.stdout, /\[prerequisite:lease-flock-build\] npm run build:lease-flock/u);
  assert.ok(dryRun.stdout.includes(sampleTest));

  const unregisteredRun = spawnSync(
    process.execPath,
    [RUNNER_PATH, "--related", "--dry-run", sampleTest, "main/services/not-registered-yet.test.ts"],
    { cwd: REPO_ROOT, encoding: "utf8" },
  );
  assert.equal(unregisteredRun.status, 1);
  assert.match(unregisteredRun.stderr, /Unregistered test file\(s\) detected/u);
  assert.match(unregisteredRun.stderr, /not-registered-yet\.test\.ts/u);

  const fallbackBlocked = spawnSync(process.execPath, [RUNNER_PATH, "--related", "package.json"], {
    cwd: REPO_ROOT,
    encoding: "utf8",
  });
  assert.equal(fallbackBlocked.status, 1);
  assert.match(fallbackBlocked.stdout, /mode "all" \(reason: infrastructure/u);
  assert.match(fallbackBlocked.stdout, /Pass --full/u);

  const fallbackDryRun = spawnSync(
    process.execPath,
    [RUNNER_PATH, "--related", "--dry-run", "package.json"],
    { cwd: REPO_ROOT, encoding: "utf8" },
  );
  assert.equal(fallbackDryRun.status, 0, fallbackDryRun.stderr);
  assert.match(fallbackDryRun.stdout, /mode "all" \(reason: infrastructure/u);
  assert.match(fallbackDryRun.stdout, /Pass --full/u);
});

test("pre-commit shouldRunCiPolicy recognizes tsconfig.main.json and tsconfig.renderer.json", () => {
  for (const configFile of ["tsconfig.json", "tsconfig.main.json", "tsconfig.renderer.json"]) {
    assert.equal(
      shouldRunCiPolicy({
        present: new Map([[configFile, { status: "M", mode: "100644" }]]),
        deleted: new Set(),
      }),
      true,
      `${configFile} should trigger CI policy checks`,
    );
  }
});
