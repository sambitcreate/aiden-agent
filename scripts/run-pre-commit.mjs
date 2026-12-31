import { execFileSync, spawnSync } from "node:child_process";
import console from "node:console";
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  realpathSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { createRequire } from "node:module";
import { homedir, tmpdir } from "node:os";
import path from "node:path";
import process from "node:process";
import { pathToFileURL } from "node:url";

const ESLINT_FILE = /\.(?:[cm]?[jt]s|tsx|jsx)$/u;
const ESLINT_CONFIG_FILES = ["eslint.config.js", "eslint.config.mjs", "eslint.config.cjs"];
const ESLINT_CONFIG_FILE_PATTERN = /^eslint\.config\.(?:js|mjs|cjs)$/u;
const OXFMT_CONFIG_FILES = [".oxfmtrc.json", ".oxfmtrc.jsonc"];
const AIDEN_RULES_SCRIPT = "scripts/check-aiden-rules.mjs";
const TEST_OR_SPEC_FILE = /(?:\.test\.[cm]?[jt]sx?|\.spec\.[cm]?[jt]sx?)$/u;
const E2E_SPEC_FILE = /^tests\/e2e\/.+\.spec\.ts$/u;
const TRACKED_TYPESCRIPT_PATH = /\.(?:tsx?|[cm]ts)$/u;
const CLI_POLICY_FILES = new Set([
  "packages/cli/package.json",
  "packages/cli/package-lock.json",
  "packages/cli/Dockerfile",
  "packages/cli/Dockerfile.dockerignore",
]);
const NATIVE_POLICY_FILE = /^native\/[^/]+\/(?:Cargo\.toml|Cargo\.lock|Package\.swift)$/u;
const IOS_UI_TEST_FILE = /^ios\/AidenOnTheGoUITests\/[^/]+\.swift$/u;
const STANDALONE_FIXTURE_AND_TEMPLATE_TS_PREFIXES = [
  "resources/design-app-template/",
  "tests/fixtures/",
];
const ROOT_COVERED_TS_FILES = new Set([
  "vite.config.ts",
  "vite.visual-viewer.config.ts",
  "playwright.config.ts",
  "playwright.generative-ui.config.ts",
  "playwright.readme-hero.config.ts",
]);
const RUSTFMT_TRIGGER_FILE = /(?:^|\/)(?:Cargo\.toml|\.?rustfmt\.toml)$|\.rs$/u;
const POLICY_DOCUMENTS = new Set([
  "AGENTS.md",
  "CONTRIBUTING.md",
  "docs/ci.md",
  "docs/design-guide.md",
  "docs/development.md",
  "docs/hooks.md",
  "docs/linux.md",
  "docs/releasing.md",
  "packages/cli/README.md",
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

function isUncoveredTypeScriptPath(file) {
  if (!TRACKED_TYPESCRIPT_PATH.test(file)) {
    return false;
  }
  if (STANDALONE_FIXTURE_AND_TEMPLATE_TS_PREFIXES.some((prefix) => file.startsWith(prefix))) {
    return false;
  }
  if (ROOT_COVERED_TS_FILES.has(file)) {
    return false;
  }
  if (file.startsWith("renderer/") || file.startsWith("main/")) {
    return false;
  }
  if (
    (file.startsWith("scripts/") || file.startsWith("docs/")) &&
    /\.(?:ts|mts|cts)$/u.test(file)
  ) {
    return false;
  }
  if (
    (file.startsWith("tests/e2e/") || file.startsWith("tests/generative-ui/")) &&
    file.endsWith(".ts")
  ) {
    return false;
  }
  if (file.startsWith("packages/cli/src/") && file.endsWith(".ts")) {
    return false;
  }
  if (file === "website/vite.config.ts" || file.startsWith("website/src/")) {
    return false;
  }
  return true;
}

export function shouldRunCiPolicy({ present, deleted }) {
  for (const file of [...present.keys(), ...deleted]) {
    if (
      file === "package.json" ||
      file === "package-lock.json" ||
      file === "website/package.json" ||
      file === "tsconfig.json" ||
      file === "tsconfig.main.json" ||
      file === "tsconfig.renderer.json" ||
      file.endsWith("/tsconfig.json") ||
      file === "main/services/aiden-remote-protocol.ts" ||
      file.startsWith("main/services/remote-protocol/") ||
      file === ".git-blame-ignore-revs" ||
      ESLINT_CONFIG_FILE_PATTERN.test(file) ||
      file.startsWith(".oxfmtrc") ||
      CLI_POLICY_FILES.has(file) ||
      NATIVE_POLICY_FILE.test(file) ||
      IOS_UI_TEST_FILE.test(file) ||
      E2E_SPEC_FILE.test(file) ||
      file.startsWith(".github/") ||
      file.startsWith("scripts/") ||
      file.startsWith(".githooks/") ||
      file.startsWith(".memory/") ||
      file.startsWith("docs/plans/") ||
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
    if (isUncoveredTypeScriptPath(file)) {
      return true;
    }
  }

  return false;
}

export function shouldRunAidenRules({ present, deleted }, isRelevantFile) {
  if (typeof isRelevantFile !== "function") {
    throw new TypeError("shouldRunAidenRules requires an isRelevantFile predicate");
  }
  for (const file of [...present.keys(), ...deleted]) {
    if (
      file === "scripts/aiden-rules-allowlist.json" ||
      file === AIDEN_RULES_SCRIPT ||
      isRelevantFile(file)
    ) {
      return true;
    }
  }
  return false;
}

function parseStagedRawDiff(rawOutput) {
  const present = new Map();
  const deleted = new Set();
  if (!rawOutput) {
    return { present, deleted };
  }
  const tokens = rawOutput.split("\0");
  for (let index = 0; index < tokens.length; ) {
    const meta = tokens[index++];
    if (!meta) continue;
    const match = meta.match(/^:(\d+)\s+(\d+)\s+[0-9a-f]+\s+[0-9a-f]+\s+([A-Z]\d*)$/iu);
    if (!match) continue;
    const [, , newMode, status] = match;
    const code = status[0];
    if (code === "R" || code === "C") {
      const oldPath = tokens[index++] ?? "";
      const newPath = tokens[index++] ?? "";
      if (code === "R" && oldPath) deleted.add(oldPath);
      if (newPath) {
        deleted.delete(newPath);
        present.set(newPath, { status: code, mode: newMode });
      }
    } else {
      const filePath = tokens[index++] ?? "";
      if (!filePath) continue;
      if (code === "D") {
        present.delete(filePath);
        deleted.add(filePath);
      } else {
        deleted.delete(filePath);
        present.set(filePath, { status: code, mode: newMode });
      }
    }
  }
  return { present, deleted };
}

function getIndexRegularFileBlobSha(root, file, env) {
  const output = execFileSync("git", ["ls-files", "--stage", "-z", "--", file], {
    cwd: root,
    env,
    encoding: "utf8",
    maxBuffer: 64 * 1024 * 1024,
  });
  for (const record of output.split("\0")) {
    if (!record) continue;
    const tabIndex = record.indexOf("\t");
    if (tabIndex === -1) continue;
    const fields = record.slice(0, tabIndex).trim().split(/\s+/u);
    const mode = fields[0] ?? "";
    const blobSha = fields[1] ?? "";
    const entryPath = record.slice(tabIndex + 1);
    if (entryPath === file && (mode === "100644" || mode === "100755")) {
      return blobSha || "staged";
    }
  }
  return null;
}

function indexHasRegularFile(root, file, env) {
  return getIndexRegularFileBlobSha(root, file, env) !== null;
}

function readIndexBlob(root, file, env) {
  return execFileSync("git", ["show", `:${file}`], {
    cwd: root,
    env,
    encoding: "utf8",
    maxBuffer: 64 * 1024 * 1024,
  });
}

function readIndexBlobBuffer(root, file, env) {
  return execFileSync("git", ["show", `:${file}`], {
    cwd: root,
    env,
    maxBuffer: 64 * 1024 * 1024,
  });
}

function resolveCargoBinary(env) {
  const explicit = String(env.CARGO ?? "").trim();
  if (explicit) {
    return explicit;
  }
  const cargoName = process.platform === "win32" ? "cargo.exe" : "cargo";
  const pathDirs = String(env.PATH ?? "")
    .split(path.delimiter)
    .filter(Boolean);
  for (const dir of pathDirs) {
    if (existsSync(path.join(dir, cargoName))) {
      return cargoName;
    }
  }
  const homeCargo = path.join(homedir(), ".cargo", "bin", cargoName);
  if (existsSync(homeCargo)) {
    return homeCargo;
  }
  return cargoName;
}

function runStagedOxfmt(topLevel, commonRoot, present, env, stderr) {
  const stagedFiles = [];
  for (const [file, { mode }] of present.entries()) {
    if (mode !== "100644" && mode !== "100755") continue;
    stagedFiles.push(file);
  }
  if (stagedFiles.length === 0) {
    return true;
  }

  const baseRoot = resolveDependencyRoot(topLevel, commonRoot);
  const oxfmtBinName = process.platform === "win32" ? "oxfmt.cmd" : "oxfmt";
  const localOxfmtBin = path.join(baseRoot, "node_modules", ".bin", oxfmtBinName);
  const oxfmtCommand = existsSync(localOxfmtBin) ? localOxfmtBin : oxfmtBinName;
  const oxfmtDir = realpathSync(mkdtempSync(path.join(tmpdir(), "aiden-pre-commit-oxfmt-")));

  try {
    linkNodeModules(baseRoot, oxfmtDir);
    for (const configFile of OXFMT_CONFIG_FILES) {
      if (indexHasRegularFile(topLevel, configFile, env)) {
        writeFileSync(
          path.join(oxfmtDir, configFile),
          readIndexBlobBuffer(topLevel, configFile, env),
        );
      }
    }
    for (const file of stagedFiles) {
      const destPath = path.join(oxfmtDir, file);
      mkdirSync(path.dirname(destPath), { recursive: true });
      writeFileSync(destPath, readIndexBlobBuffer(topLevel, file, env));
    }

    const chunkSize = 200;
    let passed = true;
    for (let offset = 0; offset < stagedFiles.length; offset += chunkSize) {
      const chunk = stagedFiles.slice(offset, offset + chunkSize);
      const result = spawnSync(
        oxfmtCommand,
        ["--check", "--no-error-on-unmatched-pattern", ...chunk],
        {
          cwd: oxfmtDir,
          env: sanitizeSnapshotEnv(env),
          encoding: "utf8",
          maxBuffer: 64 * 1024 * 1024,
        },
      );
      if (result.error) {
        stderr(`Failed to run oxfmt on staged files: ${result.error.message}`);
        return false;
      }
      if (result.status !== 0) {
        passed = false;
        const out = String(result.stdout ?? "").trimEnd();
        const err = String(result.stderr ?? "").trimEnd();
        if (out) stderr(out);
        if (err) stderr(err);
      }
    }
    if (!passed) {
      stderr(
        "\nStaged formatting check failed. Run `npm run format` and re-stage formatted files.",
      );
    }
    return passed;
  } finally {
    rmSync(oxfmtDir, { recursive: true, force: true });
  }
}

function runStagedRustfmt(topLevel, present, env, stderr) {
  const rustFiles = [];
  for (const [file, { mode }] of present.entries()) {
    if (mode !== "100644" && mode !== "100755") continue;
    if (RUSTFMT_TRIGGER_FILE.test(file)) {
      rustFiles.push(file);
    }
  }
  if (rustFiles.length === 0) {
    return true;
  }

  const indexFiles = execFileSync("git", ["ls-files", "-z"], {
    cwd: topLevel,
    env,
    encoding: "utf8",
    maxBuffer: 64 * 1024 * 1024,
  })
    .split("\0")
    .filter(Boolean);

  const crateDirs = indexFiles
    .filter((file) => file === "Cargo.toml" || file.endsWith("/Cargo.toml"))
    .map((file) => {
      const dir = path.posix.dirname(file);
      return dir === "." ? "" : dir;
    })
    .sort((a, b) => b.length - a.length);

  const affectedCrates = new Set();
  const rootRustfmtChanged = rustFiles.some(
    (file) => file === "rustfmt.toml" || file === ".rustfmt.toml",
  );
  if (rootRustfmtChanged) {
    for (const crateDir of crateDirs) {
      affectedCrates.add(crateDir);
    }
  } else {
    for (const file of rustFiles) {
      const owner = crateDirs.find((crateDir) =>
        crateDir === "" ? true : file === crateDir || file.startsWith(`${crateDir}/`),
      );
      if (owner !== undefined) {
        affectedCrates.add(owner);
      }
    }
  }

  if (affectedCrates.size === 0) {
    return true;
  }

  const cargoCommand = resolveCargoBinary(env);
  const rustfmtDir = realpathSync(mkdtempSync(path.join(tmpdir(), "aiden-pre-commit-rustfmt-")));
  try {
    for (const rootConfig of ["rustfmt.toml", ".rustfmt.toml"]) {
      if (indexHasRegularFile(topLevel, rootConfig, env)) {
        writeFileSync(
          path.join(rustfmtDir, rootConfig),
          readIndexBlobBuffer(topLevel, rootConfig, env),
        );
      }
    }

    let passed = true;
    for (const crateDir of [...affectedCrates].sort()) {
      const crateFiles = indexFiles.filter((file) =>
        crateDir === "" ? true : file.startsWith(`${crateDir}/`),
      );
      for (const file of crateFiles) {
        if (!indexHasRegularFile(topLevel, file, env)) continue;
        const destPath = path.join(rustfmtDir, file);
        mkdirSync(path.dirname(destPath), { recursive: true });
        writeFileSync(destPath, readIndexBlobBuffer(topLevel, file, env));
      }

      const manifestPath = crateDir
        ? path.join(rustfmtDir, crateDir, "Cargo.toml")
        : path.join(rustfmtDir, "Cargo.toml");
      const result = spawnSync(
        cargoCommand,
        ["fmt", "--manifest-path", manifestPath, "--", "--check"],
        {
          cwd: path.dirname(manifestPath),
          env: sanitizeSnapshotEnv(env),
          encoding: "utf8",
          maxBuffer: 64 * 1024 * 1024,
        },
      );
      if (result.error) {
        stderr(`Failed to run cargo fmt on staged Rust crate: ${result.error.message}`);
        return false;
      }
      if (result.status !== 0) {
        passed = false;
        const out = String(result.stdout ?? "").trimEnd();
        const err = String(result.stderr ?? "").trimEnd();
        if (out) stderr(out);
        if (err) stderr(err);
      }
    }
    return passed;
  } finally {
    rmSync(rustfmtDir, { recursive: true, force: true });
  }
}

function resolveDependencyRoot(topLevel, commonRoot, env = process.env) {
  if (
    commonRoot &&
    path.resolve(topLevel) !== path.resolve(commonRoot) &&
    env.AIDEN_WORKTREE_ROOT &&
    path.resolve(env.AIDEN_WORKTREE_ROOT) === path.resolve(topLevel) &&
    existsSync(path.join(commonRoot, "node_modules"))
  ) {
    return commonRoot;
  }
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
      writeFileSync(
        path.join(eslintDir, "package.json"),
        readIndexBlob(topLevel, "package.json", env),
        "utf8",
      );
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

async function runStagedAidenRules(topLevel, commonRoot, changes, env) {
  const rulesBlobSha = getIndexRegularFileBlobSha(topLevel, AIDEN_RULES_SCRIPT, env);
  if (!rulesBlobSha) {
    return { problems: [], allowances: 0, allowlistCount: 0, checkedFiles: 0 };
  }

  const workingTreeDiff = spawnSync("git", ["diff", "--quiet", "--", AIDEN_RULES_SCRIPT], {
    cwd: topLevel,
    env,
  });
  if (workingTreeDiff.error) {
    throw workingTreeDiff.error;
  }

  let rulesDir = null;
  try {
    let stagedRulesModule;
    const workingScriptPath = path.join(topLevel, AIDEN_RULES_SCRIPT);
    const canImportWorkingScript =
      workingTreeDiff.status === 0 &&
      existsSync(workingScriptPath) &&
      existsSync(path.join(topLevel, "node_modules"));

    if (canImportWorkingScript) {
      const moduleUrl = `${pathToFileURL(workingScriptPath).href}?blob=${encodeURIComponent(rulesBlobSha)}`;
      stagedRulesModule = await import(moduleUrl);
    } else {
      const baseRoot = resolveDependencyRoot(topLevel, commonRoot);
      rulesDir = realpathSync(mkdtempSync(path.join(tmpdir(), "aiden-pre-commit-rules-")));
      linkNodeModules(baseRoot, rulesDir);
      if (indexHasRegularFile(topLevel, "package.json", env)) {
        writeFileSync(
          path.join(rulesDir, "package.json"),
          readIndexBlob(topLevel, "package.json", env),
          "utf8",
        );
      }
      const scriptPath = path.join(rulesDir, AIDEN_RULES_SCRIPT);
      mkdirSync(path.dirname(scriptPath), { recursive: true });
      writeFileSync(scriptPath, readIndexBlob(topLevel, AIDEN_RULES_SCRIPT, env), "utf8");
      stagedRulesModule = await import(pathToFileURL(scriptPath).href);
    }

    const isRelevantFile =
      typeof stagedRulesModule.isRelevantAidenRuleFile === "function"
        ? stagedRulesModule.isRelevantAidenRuleFile
        : () => true;
    if (!shouldRunAidenRules(changes, isRelevantFile)) {
      return { problems: [], allowances: 0, allowlistCount: 0, checkedFiles: 0 };
    }
    return stagedRulesModule.checkStagedAidenRules(topLevel, { env });
  } finally {
    if (rulesDir) {
      rmSync(rulesDir, { recursive: true, force: true });
    }
  }
}

function resolveRepositoryObjectDirs(topLevel, env) {
  const objectDirs = new Set();
  if (env.GIT_OBJECT_DIRECTORY) {
    objectDirs.add(path.resolve(topLevel, env.GIT_OBJECT_DIRECTORY));
  }
  const repoObjectsDir = execFileSync(
    "git",
    ["rev-parse", "--path-format=absolute", "--git-path", "objects"],
    { cwd: topLevel, env, encoding: "utf8" },
  ).trim();
  if (repoObjectsDir) {
    objectDirs.add(repoObjectsDir);
  }
  if (env.GIT_ALTERNATE_OBJECT_DIRECTORIES) {
    for (const altDir of env.GIT_ALTERNATE_OBJECT_DIRECTORIES.split(path.delimiter)) {
      if (altDir) {
        objectDirs.add(path.resolve(topLevel, altDir));
      }
    }
  }
  return [...objectDirs];
}

function runStagedCiPolicy(topLevel, commonRoot, env) {
  const baseRoot = resolveDependencyRoot(topLevel, commonRoot);
  const snapshotDir = realpathSync(mkdtempSync(path.join(tmpdir(), "aiden-pre-commit-policy-")));
  const snapshotEnv = sanitizeSnapshotEnv(env);
  try {
    execFileSync(
      "git",
      ["checkout-index", "--all", "--force", `--prefix=${snapshotDir}${path.sep}`],
      {
        cwd: topLevel,
        env,
        maxBuffer: 64 * 1024 * 1024,
      },
    );
    const stagedIndexInfo = execFileSync("git", ["ls-files", "--stage", "-z"], {
      cwd: topLevel,
      env,
      maxBuffer: 64 * 1024 * 1024,
    });
    const objectDirs = resolveRepositoryObjectDirs(topLevel, env);
    execFileSync("git", ["init", "--quiet"], {
      cwd: snapshotDir,
      env: snapshotEnv,
    });
    if (objectDirs.length > 0) {
      const alternatesPath = path.join(snapshotDir, ".git", "objects", "info", "alternates");
      mkdirSync(path.dirname(alternatesPath), { recursive: true });
      writeFileSync(alternatesPath, `${objectDirs.join("\n")}\n`, "utf8");
    }
    execFileSync("git", ["update-index", "-z", "--index-info"], {
      cwd: snapshotDir,
      env: snapshotEnv,
      input: stagedIndexInfo,
      maxBuffer: 64 * 1024 * 1024,
    });
    const treeSha = execFileSync("git", ["write-tree"], {
      cwd: snapshotDir,
      env: snapshotEnv,
      encoding: "utf8",
    }).trim();
    const commitSha = execFileSync(
      "git",
      ["commit-tree", treeSha, "-m", "pre-commit staged snapshot"],
      {
        cwd: snapshotDir,
        env: {
          ...snapshotEnv,
          GIT_AUTHOR_NAME: "Aiden Pre-Commit",
          GIT_AUTHOR_EMAIL: "pre-commit@aiden.local",
          GIT_COMMITTER_NAME: "Aiden Pre-Commit",
          GIT_COMMITTER_EMAIL: "pre-commit@aiden.local",
        },
        encoding: "utf8",
      },
    ).trim();
    execFileSync("git", ["update-ref", "HEAD", commitSha], {
      cwd: snapshotDir,
      env: snapshotEnv,
    });
    linkNodeModules(baseRoot, snapshotDir);
    const policyResult = spawnSync("npm", ["run", "test:ci-policy"], {
      cwd: snapshotDir,
      env: snapshotEnv,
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

  const oxfmtPassed = runStagedOxfmt(topLevel, commonRoot, changes.present, env, stderr);
  if (!oxfmtPassed) {
    failed = true;
  }

  const rustfmtPassed = runStagedRustfmt(topLevel, changes.present, env, stderr);
  if (!rustfmtPassed) {
    failed = true;
  }

  const eslintPassed = await runStagedEslint(topLevel, commonRoot, changes.present, env, stderr);
  if (!eslintPassed) {
    failed = true;
  }

  const { problems } = await runStagedAidenRules(topLevel, commonRoot, changes, env);
  if (problems.length > 0) {
    for (const problem of problems) {
      stderr(`${problem.file}:${problem.line} ${problem.rule} ${problem.message}`);
    }
    stderr(
      `\n${problems.length} Aiden rule problem(s) in staged changes (see docs/design-guide.md "Enforced rules").`,
    );
    failed = true;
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
