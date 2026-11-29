import { execFileSync, spawnSync } from "node:child_process";
import console from "node:console";
import { existsSync, mkdirSync, mkdtempSync, realpathSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import path from "node:path";
import process from "node:process";
import { pathToFileURL } from "node:url";

import {
  checkStagedAidenRules,
  indexHasRegularFile,
  isRelevantAidenRuleFile,
  parseStagedRawDiff,
} from "./check-aiden-rules.mjs";

const ESLINT_FILE = /\.(?:[cm]?[jt]s|tsx|jsx)$/u;
const ESLINT_CONFIG_FILES = ["eslint.config.js", "eslint.config.mjs", "eslint.config.cjs"];
const AIDEN_RULES_SCRIPT = "scripts/check-aiden-rules.mjs";
const TEST_OR_SPEC_FILE = /(?:\.test\.[cm]?[jt]sx?|\.spec\.[cm]?[jt]sx?)$/u;
const POLICY_DOCUMENTS = new Set([
  "AGENTS.md",
  "CONTRIBUTING.md",
  "docs/ci.md",
  "docs/design-guide.md",
  "docs/development.md",
  "docs/hooks.md",
]);
const GIT_REPO_ENV_VARS = new Set([
  "GIT_DIR",
  "GIT_WORK_TREE",
  "GIT_INDEX_FILE",
  "GIT_OBJECT_DIRECTORY",
  "GIT_ALTERNATE_OBJECT_DIRECTORIES",
  "GIT_COMMON_DIR",
  "GIT_PREFIX",
  "GIT_SUPER_PREFIX",
  "GIT_QUARANTINE_PATH",
  "AIDEN_WORKTREE_ROOT",
  "AIDEN_COMMON_ROOT",
]);

export function shouldRunCiPolicy({ present, deleted }) {
  for (const file of [...present.keys(), ...deleted]) {
    if (
      file === "package.json" ||
      file === "package-lock.json" ||
      file.startsWith(".github/") ||
      file.startsWith("scripts/") ||
      file.startsWith(".githooks/") ||
      POLICY_DOCUMENTS.has(file)
    ) {
      return true;
    }
  }

  for (const file of deleted) {
    if (TEST_OR_SPEC_FILE.test(file)) {
      return true;
    }
  }

  for (const [file, { status }] of present.entries()) {
    if (status !== "M" && TEST_OR_SPEC_FILE.test(file)) {
      return true;
    }
  }

  return false;
}

export function shouldRunAidenRules({ present, deleted }) {
  for (const file of [...present.keys(), ...deleted]) {
    if (
      file === "scripts/aiden-rules-allowlist.json" ||
      file === AIDEN_RULES_SCRIPT ||
      isRelevantAidenRuleFile(file)
    ) {
      return true;
    }
  }
  return false;
}

function readIndexBlob(root, file, env) {
  return execFileSync("git", ["show", `:${file}`], {
    cwd: root,
    env,
    encoding: "utf8",
    maxBuffer: 64 * 1024 * 1024,
  });
}

function resolveDependencyRoot(topLevel, commonRoot) {
  return existsSync(path.join(topLevel, "node_modules")) ? topLevel : commonRoot;
}

function linkNodeModules(baseRoot, targetDir) {
  const sourceNodeModules = path.join(baseRoot, "node_modules");
  const destNodeModules = path.join(targetDir, "node_modules");
  if (existsSync(sourceNodeModules) && !existsSync(destNodeModules)) {
    symlinkSync(sourceNodeModules, destNodeModules, "dir");
  }
  const cliNodeModules = path.join(baseRoot, "packages/cli/node_modules");
  const destCliDir = path.join(targetDir, "packages/cli");
  const destCliNodeModules = path.join(destCliDir, "node_modules");
  if (existsSync(destCliDir) && existsSync(cliNodeModules) && !existsSync(destCliNodeModules)) {
    symlinkSync(cliNodeModules, destCliNodeModules, "dir");
  }
}

function sanitizeSnapshotEnv(env) {
  const nextEnv = { ...env };
  for (const key of GIT_REPO_ENV_VARS) {
    delete nextEnv[key];
  }
  return nextEnv;
}

function loadESLintClass(baseRoot) {
  const requireFromRepo = createRequire(path.join(baseRoot, "package.json"));
  return requireFromRepo("eslint").ESLint;
}

async function runStagedEslint(topLevel, commonRoot, present, env, stderr) {
  const stagedFiles = [];
  for (const [file, { mode }] of present.entries()) {
    if (!ESLINT_FILE.test(file)) continue;
    if (mode !== "100644" && mode !== "100755") continue;
    stagedFiles.push(file);
  }
  if (stagedFiles.length === 0) {
    return true;
  }

  const baseRoot = resolveDependencyRoot(topLevel, commonRoot);
  const ESLint = loadESLintClass(baseRoot);
  const eslintDir = realpathSync(mkdtempSync(path.join(tmpdir(), "aiden-pre-commit-eslint-")));

  try {
    linkNodeModules(baseRoot, eslintDir);
    if (indexHasRegularFile(topLevel, "package.json", env)) {
      writeFileSync(path.join(eslintDir, "package.json"), readIndexBlob(topLevel, "package.json", env), "utf8");
    }

    let overrideConfigFile;
    for (const configFile of ESLINT_CONFIG_FILES) {
      if (indexHasRegularFile(topLevel, configFile, env)) {
        overrideConfigFile = path.join(eslintDir, configFile);
        writeFileSync(overrideConfigFile, readIndexBlob(topLevel, configFile, env), "utf8");
        break;
      }
    }

    const eslint = new ESLint({
      cwd: eslintDir,
      ...(overrideConfigFile ? { overrideConfigFile } : {}),
    });

    const results = [];
    for (const file of stagedFiles) {
      const virtualPath = path.join(eslintDir, file);
      if (await eslint.isPathIgnored(virtualPath)) {
        continue;
      }
      const source = readIndexBlob(topLevel, file, env);
      const fileResults = await eslint.lintText(source, { filePath: virtualPath });
      results.push(...fileResults);
    }

    let errorCount = 0;
    for (const result of results) {
      errorCount += result.errorCount + result.fatalErrorCount;
      const relPath = path.relative(eslintDir, result.filePath).replaceAll("\\", "/");
      for (const message of result.messages) {
        const severity = message.fatal || message.severity === 2 ? "error" : "warning";
        const line = message.line ?? 1;
        const column = message.column ?? 1;
        const ruleSuffix = message.ruleId ? ` (${message.ruleId})` : "";
        stderr(`${relPath}:${line}:${column} ${severity} ${message.message}${ruleSuffix}`);
      }
    }

    return errorCount === 0;
  } finally {
    rmSync(eslintDir, { recursive: true, force: true });
  }
}

async function runStagedAidenRules(topLevel, commonRoot, env) {
  if (!indexHasRegularFile(topLevel, AIDEN_RULES_SCRIPT, env)) {
    return { problems: [], allowances: 0, allowlistCount: 0, checkedFiles: 0 };
  }

  const workingTreeDiff = spawnSync("git", ["diff", "--quiet", "--", AIDEN_RULES_SCRIPT], {
    cwd: topLevel,
    env,
  });
  if (workingTreeDiff.error) {
    throw workingTreeDiff.error;
  }
  if (workingTreeDiff.status === 0) {
    return checkStagedAidenRules(topLevel, { env });
  }

  const baseRoot = resolveDependencyRoot(topLevel, commonRoot);
  const rulesDir = realpathSync(mkdtempSync(path.join(tmpdir(), "aiden-pre-commit-rules-")));
  try {
    linkNodeModules(baseRoot, rulesDir);
    if (indexHasRegularFile(topLevel, "package.json", env)) {
      writeFileSync(path.join(rulesDir, "package.json"), readIndexBlob(topLevel, "package.json", env), "utf8");
    }
    const scriptPath = path.join(rulesDir, AIDEN_RULES_SCRIPT);
    mkdirSync(path.dirname(scriptPath), { recursive: true });
    writeFileSync(scriptPath, readIndexBlob(topLevel, AIDEN_RULES_SCRIPT, env), "utf8");
    const stagedRulesModule = await import(pathToFileURL(scriptPath).href);
    return stagedRulesModule.checkStagedAidenRules(topLevel, { env });
  } finally {
    rmSync(rulesDir, { recursive: true, force: true });
  }
}

function runStagedCiPolicy(topLevel, commonRoot, env) {
  const baseRoot = resolveDependencyRoot(topLevel, commonRoot);
  const snapshotDir = realpathSync(mkdtempSync(path.join(tmpdir(), "aiden-pre-commit-policy-")));
  try {
    execFileSync("git", ["checkout-index", "--all", "--force", `--prefix=${snapshotDir}${path.sep}`], {
      cwd: topLevel,
      env,
      maxBuffer: 64 * 1024 * 1024,
    });
    linkNodeModules(baseRoot, snapshotDir);
    const policyResult = spawnSync("npm", ["run", "test:ci-policy"], {
      cwd: snapshotDir,
      env: sanitizeSnapshotEnv(env),
      stdio: "inherit",
    });
    if (policyResult.error) {
      throw policyResult.error;
    }
    return policyResult.status === 0;
  } finally {
    rmSync(snapshotDir, { recursive: true, force: true });
  }
}

export async function runPreCommit({
  cwd = process.cwd(),
  env = process.env,
  stderr = (line) => console.error(line),
} = {}) {
  const topLevel = execFileSync("git", ["rev-parse", "--show-toplevel"], {
    cwd,
    env,
    encoding: "utf8",
  }).trim();
  const commonGitDir = execFileSync(
    "git",
    ["rev-parse", "--path-format=absolute", "--git-common-dir"],
    {
      cwd: topLevel,
      env,
      encoding: "utf8",
    },
  ).trim();
  const commonRoot = path.dirname(commonGitDir);

  const rawDiff = execFileSync("git", ["diff", "--cached", "--raw", "-z"], {
    cwd: topLevel,
    env,
    encoding: "utf8",
    maxBuffer: 64 * 1024 * 1024,
  });
  const changes = parseStagedRawDiff(rawDiff);
  if (changes.present.size === 0 && changes.deleted.size === 0) {
    return 0;
  }

  let failed = false;

  const eslintPassed = await runStagedEslint(topLevel, commonRoot, changes.present, env, stderr);
  if (!eslintPassed) {
    failed = true;
  }

  if (shouldRunAidenRules(changes)) {
    const { problems } = await runStagedAidenRules(topLevel, commonRoot, env);
    if (problems.length > 0) {
      for (const problem of problems) {
        stderr(`${problem.file}:${problem.line} ${problem.rule} ${problem.message}`);
      }
      stderr(
        `\n${problems.length} Aiden rule problem(s) in staged changes (see docs/design-guide.md "Enforced rules").`,
      );
      failed = true;
    }
  }

  if (shouldRunCiPolicy(changes)) {
    const policyPassed = runStagedCiPolicy(topLevel, commonRoot, env);
    if (!policyPassed) {
      failed = true;
    }
  }

  return failed ? 1 : 0;
}

if (import.meta.url === pathToFileURL(path.resolve(process.argv[1] ?? "")).href) {
  const exitCode = await runPreCommit();
  if (exitCode !== 0) {
    process.exit(exitCode);
  }
}
