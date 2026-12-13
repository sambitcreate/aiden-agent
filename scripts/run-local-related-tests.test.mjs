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
    ["renderer/lib/format.ts", "export const format = (s: string) => s.trim();\n"],
    [
      "renderer/lib/format.test.ts",
      'import { format } from "./format.ts";\nexport const ok = format("x");\n',
    ],
  ]);
  return {
    sourceFiles: [...files.keys()],
    readFile: (file) => {
      if (!files.has(file)) throw new Error(`Missing fixture file: ${file}`);
      return files.get(file);
    },
  };
}

test("parseArguments handles --changed, --related, --dry-run, --full, and validation", () => {
  assert.deepEqual(parseArguments([]), {
    changed: true,
    related: false,
    full: false,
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
    "main/services/bot-lock.ts",
  ]);
  assert.equal(related.related, true);
  assert.equal(related.changed, false);
  assert.equal(related.dryRun, true);
  assert.equal(related.parallel, true);
  assert.deepEqual(related.paths, ["main/services/bot-lock.ts"]);

  assert.throws(() => parseArguments(["--related"]), /--related requires at least one file path/u);
  assert.throws(() => parseArguments(["--bogus-flag"]), /Unknown option: --bogus-flag/u);
  assert.equal(normalizeRepoPath("./main\\services\\foo.ts"), "main/services/foo.ts");
});

test("buildLocalRelatedPlan selects related unit tests via reverse imports and preserves lane prerequisites", () => {
  const registry = createFixtureRegistry();
  const { sourceFiles, readFile } = createFixtureSources();

  const runtimeResult = buildLocalRelatedPlan({
    changedPaths: ["./main/services/bot-lock.ts"],
    registry,
    sourceFiles,
    readFile,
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
    sourceFiles,
    readFile,
  });

  assert.equal(rendererResult.status, "ready");
  assert.deepEqual(rendererResult.selection.files, ["renderer/lib/format.test.ts"]);
  assert.deepEqual(
    rendererResult.plan.prerequisites.map((entry) => entry.id),
    ["worktree-remover-build"],
    "only prerequisites for active lanes should be included",
  );
});

test("buildLocalRelatedPlan blocks mode 'all' fallback unless --full is passed", () => {
  const registry = createFixtureRegistry();
  const { sourceFiles, readFile } = createFixtureSources();

  const infraBlocked = buildLocalRelatedPlan({
    changedPaths: ["package.json"],
    registry,
    sourceFiles,
    readFile,
    full: false,
  });
  assert.equal(infraBlocked.status, "fallback-requires-full");
  assert.equal(infraBlocked.selection.mode, "all");
  assert.equal(infraBlocked.selection.reason, "infrastructure");
  assert.equal(infraBlocked.plan, null);

  const unmappedBlocked = buildLocalRelatedPlan({
    changedPaths: ["unknown/unmapped-file.txt"],
    registry,
    sourceFiles,
    readFile,
    full: false,
  });
  assert.equal(unmappedBlocked.status, "fallback-requires-full");
  assert.equal(unmappedBlocked.selection.mode, "all");
  assert.equal(unmappedBlocked.selection.reason, "unmapped-path");
  assert.equal(unmappedBlocked.plan, null);

  const infraAllowed = buildLocalRelatedPlan({
    changedPaths: ["package.json"],
    registry,
    sourceFiles,
    readFile,
    full: true,
  });
  assert.equal(infraAllowed.status, "ready");
  assert.equal(infraAllowed.selection.mode, "all");
  assert.deepEqual(
    infraAllowed.plan.lanes.map((lane) => lane.name),
    ["runtime-subagents", "renderer-other"],
  );
  assert.deepEqual(
    infraAllowed.plan.prerequisites.map((entry) => entry.id),
    ["worktree-remover-build", "lease-flock-build"],
  );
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

test("collectGitChangedPaths detects staged, unstaged, and untracked files", async () => {
  const tempRepo = await mkdtemp(path.join(os.tmpdir(), "aiden-local-related-git-"));
  const env = sanitizedGitEnv();
  try {
    runGit(tempRepo, ["init"], env);
    await mkdir(path.join(tempRepo, "main/services"), { recursive: true });
    await writeFile(path.join(tempRepo, "main/services/staged.ts"), "export const a = 1;\n");
    await writeFile(path.join(tempRepo, "main/services/unstaged.ts"), "export const b = 1;\n");
    await writeFile(path.join(tempRepo, ".gitignore"), "ignored.log\n");
    runGit(tempRepo, ["add", "."], env);
    runGit(tempRepo, ["commit", "-m", "initial"], env);

    assert.deepEqual(collectGitChangedPaths({ cwd: tempRepo, env }), []);

    await writeFile(path.join(tempRepo, "main/services/staged.ts"), "export const a = 2;\n");
    runGit(tempRepo, ["add", "main/services/staged.ts"], env);
    await writeFile(path.join(tempRepo, "main/services/unstaged.ts"), "export const b = 2;\n");
    await writeFile(path.join(tempRepo, "main/services/untracked.ts"), "export const c = 3;\n");
    await writeFile(path.join(tempRepo, "ignored.log"), "ignore me\n");

    const detected = collectGitChangedPaths({ cwd: tempRepo, env });
    assert.deepEqual(detected, [
      "main/services/staged.ts",
      "main/services/unstaged.ts",
      "main/services/untracked.ts",
    ]);
  } finally {
    await rm(tempRepo, { recursive: true, force: true });
  }
});

test("CLI --dry-run prints related selection, prerequisites, and fallback guidance without executing", () => {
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
