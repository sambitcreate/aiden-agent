import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import {
  chmodSync,
  cpSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  realpathSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import process from "node:process";
import test from "node:test";
import { setTimeout as delay } from "node:timers/promises";
import { fileURLToPath, pathToFileURL } from "node:url";

import { runCheckRustStatic } from "./check-rust-static.mjs";
import { DEFAULT_HOOKS_PATH, installGitHooks } from "./install-git-hooks.mjs";
import { CLI_HEAP_FLAG, runCliTypeCheck } from "./run-cli-type-check.mjs";
import { runVerifyStatic } from "./run-verify-static.mjs";

const REPO_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");

function resolveRepoDependencyRoot() {
  if (process.env.AIDEN_COMMON_ROOT) {
    const candidate = path.resolve(process.env.AIDEN_COMMON_ROOT);
    if (existsSync(path.join(candidate, "node_modules"))) {
      return candidate;
    }
  }
  const worktreeRoot = process.env.AIDEN_WORKTREE_ROOT
    ? path.resolve(process.env.AIDEN_WORKTREE_ROOT)
    : null;
  if (worktreeRoot !== REPO_ROOT && existsSync(path.join(REPO_ROOT, "node_modules"))) {
    return REPO_ROOT;
  }
  const commonDirResult = spawnSync(
    "git",
    ["rev-parse", "--path-format=absolute", "--git-common-dir"],
    {
      cwd: REPO_ROOT,
      encoding: "utf8",
    },
  );
  if (!commonDirResult.error && commonDirResult.status === 0) {
    const commonRoot = path.dirname(commonDirResult.stdout.trim());
    if (existsSync(path.join(commonRoot, "node_modules"))) {
      return commonRoot;
    }
  }
  return REPO_ROOT;
}

function sanitizedEnv(overrides = {}) {
  const env = { ...process.env };
  for (const key of Object.keys(env)) {
    if (
      key === "CI" ||
      key === "NODE_PATH" ||
      key === "NODE_OPTIONS" ||
      key === "AIDEN_WORKTREE_ROOT" ||
      key === "AIDEN_COMMON_ROOT" ||
      key.startsWith("GIT_")
    ) {
      delete env[key];
    }
  }
  env.GIT_CONFIG_GLOBAL = "/dev/null";
  env.GIT_CONFIG_SYSTEM = "/dev/null";
  for (const [key, value] of Object.entries(overrides)) {
    if (value === undefined) {
      delete env[key];
    } else {
      env[key] = value;
    }
  }
  return env;
}

function runCmd(command, args, { cwd, env = sanitizedEnv() }) {
  const result = spawnSync(command, args, {
    cwd,
    env,
    encoding: "utf8",
  });
  if (result.error) {
    throw result.error;
  }
  return result;
}

function runGit(cwd, args, envOverrides = {}) {
  return runCmd("git", args, { cwd, env: sanitizedEnv(envOverrides) });
}

function createTempWorkspace(t) {
  const dir = realpathSync(mkdtempSync(path.join(tmpdir(), "aiden-git-hooks-")));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  return dir;
}

function seedHookedRepo(
  repoDir,
  {
    policyCommand = "node -e \"const { execFileSync } = require('node:child_process'); const files = execFileSync('git', ['ls-files', '-z'], { encoding: 'utf8' }).split('\\0').filter(Boolean); if (!files.includes('package.json')) process.exit(1); execFileSync('git', ['show', 'HEAD:package.json'], { stdio: 'ignore' });\"",
    verifyStaticCommand,
    includeTypeCheck = false,
  } = {},
) {
  mkdirSync(path.join(repoDir, ".githooks"), { recursive: true });
  mkdirSync(path.join(repoDir, "scripts"), { recursive: true });

  for (const hook of ["pre-commit", "pre-push"]) {
    const dest = path.join(repoDir, ".githooks", hook);
    cpSync(path.join(REPO_ROOT, ".githooks", hook), dest);
    chmodSync(dest, 0o755);
  }

  for (const script of [
    "install-git-hooks.mjs",
    "worktree-node-modules.mjs",
    "run-pre-commit.mjs",
    "run-verify-static.mjs",
    "check-aiden-rules.mjs",
  ]) {
    cpSync(path.join(REPO_ROOT, "scripts", script), path.join(repoDir, "scripts", script));
  }

  writeFileSync(path.join(repoDir, "scripts/aiden-rules-allowlist.json"), "[]\n", "utf8");
  cpSync(path.join(REPO_ROOT, "eslint.config.js"), path.join(repoDir, "eslint.config.js"));
  cpSync(path.join(REPO_ROOT, ".oxfmtrc.json"), path.join(repoDir, ".oxfmtrc.json"));
  writeFileSync(path.join(repoDir, ".gitignore"), "node_modules\n", "utf8");

  if (includeTypeCheck) {
    writeFileSync(
      path.join(repoDir, "tsconfig.json"),
      [
        "{",
        '  "compilerOptions": {',
        '    "target": "ES2022",',
        '    "module": "ESNext",',
        '    "moduleResolution": "bundler",',
        '    "strict": true,',
        '    "noEmit": true,',
        '    "skipLibCheck": true,',
        '    "types": ["node"],',
        '    "baseUrl": ".",',
        '    "paths": {',
        '      "*": ["./node_modules/@types/*", "./node_modules/*"]',
        "    }",
        "  },",
        '  "include": ["renderer"]',
        "}",
        "",
      ].join("\n"),
      "utf8",
    );
  }

  const manifest = {
    name: "aiden-hook-fixture",
    private: true,
    type: "module",
    scripts: {
      prepare: "node scripts/install-git-hooks.mjs",
      "format:check": "oxfmt --check .",
      lint: "eslint .",
      "type-check":
        'NODE_OPTIONS="${NODE_OPTIONS:+$NODE_OPTIONS }--max-old-space-size=4096" tsc --noEmit',
      "check:aiden-rules": "node scripts/check-aiden-rules.mjs",
      "test:ci-policy": policyCommand,
      "verify:static":
        verifyStaticCommand ??
        (includeTypeCheck
          ? "npm run test:ci-policy && npm run format:check && npm run type-check && npm run lint && npm run check:aiden-rules"
          : "npm run test:ci-policy && npm run format:check && npm run lint && npm run check:aiden-rules"),
    },
  };
  writeFileSync(
    path.join(repoDir, "package.json"),
    `${JSON.stringify(manifest, null, 2)}\n`,
    "utf8",
  );

  const dependencyRoot = resolveRepoDependencyRoot();
  symlinkSync(path.join(dependencyRoot, "node_modules"), path.join(repoDir, "node_modules"), "dir");
  if (existsSync(path.join(dependencyRoot, "packages", "cli", "node_modules"))) {
    mkdirSync(path.join(repoDir, "packages", "cli"), { recursive: true });
    symlinkSync(
      path.join(dependencyRoot, "packages", "cli", "node_modules"),
      path.join(repoDir, "packages", "cli", "node_modules"),
      "dir",
    );
  }

  assert.equal(runGit(repoDir, ["init", "-b", "main"]).status, 0);
  assert.equal(runGit(repoDir, ["config", "--local", "user.name", "Test User"]).status, 0);
  assert.equal(runGit(repoDir, ["config", "--local", "user.email", "test@example.com"]).status, 0);
  assert.equal(runGit(repoDir, ["add", "."]).status, 0);
  assert.equal(runGit(repoDir, ["commit", "-m", "initial commit"]).status, 0);
}

test("prepare configures repository-local core.hooksPath only when .git exists, CI is unset, and no custom hooksPath is set", (t) => {
  const workspace = createTempWorkspace(t);

  // 1. Directory without .git skips cleanly.
  const noGitDir = path.join(workspace, "no-git");
  mkdirSync(noGitDir, { recursive: true });
  const noGitResult = installGitHooks({ cwd: noGitDir, env: sanitizedEnv() });
  assert.equal(noGitResult.status, 0);
  assert.equal(noGitResult.action, "skipped-no-git");
  assert.equal(existsSync(path.join(noGitDir, ".git")), false);

  // 2. Real git repo with CI=1 leaves Git configuration unchanged.
  const repoDir = path.join(workspace, "repo");
  mkdirSync(repoDir, { recursive: true });
  seedHookedRepo(repoDir);

  const ciPrepare = runCmd("npm", ["run", "prepare"], {
    cwd: repoDir,
    env: sanitizedEnv({ CI: "1" }),
  });
  assert.equal(ciPrepare.status, 0, ciPrepare.stderr);
  assert.equal(runGit(repoDir, ["config", "--local", "--get", "core.hooksPath"]).status, 1);

  // 3. Local prepare without CI sets core.hooksPath to .githooks.
  const localPrepare = runCmd("npm", ["run", "prepare"], {
    cwd: repoDir,
    env: sanitizedEnv(),
  });
  assert.equal(localPrepare.status, 0, localPrepare.stderr);
  const configured = runGit(repoDir, ["config", "--local", "--get", "core.hooksPath"]);
  assert.equal(configured.status, 0);
  assert.equal(configured.stdout.trim(), DEFAULT_HOOKS_PATH);

  // 4. Custom user core.hooksPath is preserved.
  assert.equal(runGit(repoDir, ["config", "--local", "core.hooksPath", ".custom-hooks"]).status, 0);
  const customResult = installGitHooks({ cwd: repoDir, env: sanitizedEnv() });
  assert.equal(customResult.status, 0);
  assert.equal(customResult.action, "preserved-custom");
  assert.equal(
    runGit(repoDir, ["config", "--local", "--get", "core.hooksPath"]).stdout.trim(),
    ".custom-hooks",
  );

  // 5. Effective global core.hooksPath is preserved and not shadowed by a local entry.
  const globalRepoDir = path.join(workspace, "repo-with-global-hooks");
  mkdirSync(globalRepoDir, { recursive: true });
  seedHookedRepo(globalRepoDir);
  const globalConfigPath = path.join(workspace, "global.gitconfig");
  writeFileSync(globalConfigPath, "[core]\n\thooksPath = /opt/user-global-hooks\n", "utf8");
  const globalEnv = sanitizedEnv({ GIT_CONFIG_GLOBAL: globalConfigPath });
  const globalResult = installGitHooks({ cwd: globalRepoDir, env: globalEnv });
  assert.equal(globalResult.status, 0);
  assert.equal(globalResult.action, "preserved-custom");
  assert.equal(globalResult.hooksPath, "/opt/user-global-hooks");
  assert.equal(
    runGit(globalRepoDir, ["config", "--local", "--get", "core.hooksPath"], {
      GIT_CONFIG_GLOBAL: globalConfigPath,
    }).status,
    1,
  );
  assert.equal(
    runGit(globalRepoDir, ["config", "--get", "core.hooksPath"], {
      GIT_CONFIG_GLOBAL: globalConfigPath,
    }).stdout.trim(),
    "/opt/user-global-hooks",
  );

  // 6. Effective worktree-scoped core.hooksPath is preserved and not shadowed by a local entry.
  const wtBaseDir = path.join(workspace, "repo-with-wt-hooks");
  const wtLinkedDir = path.join(workspace, "linked-wt-hooks");
  mkdirSync(wtBaseDir, { recursive: true });
  seedHookedRepo(wtBaseDir);
  assert.equal(
    runGit(wtBaseDir, ["config", "--local", "extensions.worktreeConfig", "true"]).status,
    0,
  );
  assert.equal(
    runGit(wtBaseDir, ["worktree", "add", wtLinkedDir, "-b", "wt-custom-hooks"]).status,
    0,
  );
  assert.equal(
    runGit(wtLinkedDir, ["config", "--worktree", "core.hooksPath", ".worktree-hooks"]).status,
    0,
  );
  const worktreeResult = installGitHooks({ cwd: wtLinkedDir, env: sanitizedEnv() });
  assert.equal(worktreeResult.status, 0);
  assert.equal(worktreeResult.action, "preserved-custom");
  assert.equal(worktreeResult.hooksPath, ".worktree-hooks");
  assert.equal(runGit(wtLinkedDir, ["config", "--local", "--get", "core.hooksPath"]).status, 1);
  assert.equal(
    runGit(wtLinkedDir, ["config", "--get", "core.hooksPath"]).stdout.trim(),
    ".worktree-hooks",
  );

  // 7. Effective core.hooksPath=/dev/null is preserved with a clear warning.
  const devNullRepoDir = path.join(workspace, "repo-with-dev-null-hooks");
  mkdirSync(devNullRepoDir, { recursive: true });
  seedHookedRepo(devNullRepoDir);
  const devNullConfigPath = path.join(workspace, "dev-null.gitconfig");
  writeFileSync(devNullConfigPath, "[core]\n\thooksPath = /dev/null\n", "utf8");
  const warnings = [];
  const devNullResult = installGitHooks({
    cwd: devNullRepoDir,
    env: sanitizedEnv({ GIT_CONFIG_GLOBAL: devNullConfigPath }),
    warn: (message) => warnings.push(message),
  });
  assert.equal(devNullResult.status, 0);
  assert.equal(devNullResult.action, "preserved-custom");
  assert.equal(devNullResult.hooksPath, "/dev/null");
  assert.equal(warnings.length, 1);
  assert.match(warnings[0], /\/dev\/null/u);
  assert.match(warnings[0], /\.githooks/u);
  assert.equal(devNullResult.warning, warnings[0]);
});

test("pre-commit blocks staged ESLint and Aiden rule violations with file and line diagnostics", (t) => {
  const workspace = createTempWorkspace(t);
  const repoDir = path.join(workspace, "repo");
  mkdirSync(repoDir, { recursive: true });
  seedHookedRepo(repoDir);
  assert.equal(installGitHooks({ cwd: repoDir, env: sanitizedEnv() }).status, 0);

  const initialHead = runGit(repoDir, ["rev-parse", "HEAD"]).stdout.trim();

  // Staged ESLint violation fails with exit code 1 and file:line diagnostics.
  mkdirSync(path.join(repoDir, "renderer"), { recursive: true });
  writeFileSync(
    path.join(repoDir, "renderer/lint-bad.ts"),
    "const unusedLocal = 123;\nexport const ok = 1;\n",
    "utf8",
  );
  assert.equal(runGit(repoDir, ["add", "renderer/lint-bad.ts"]).status, 0);

  const lintCommit = runGit(repoDir, ["commit", "-m", "should fail eslint"]);
  assert.equal(lintCommit.status, 1);
  assert.match(lintCommit.stderr, /renderer\/lint-bad\.ts:1:/u);
  assert.match(lintCommit.stderr, /@typescript-eslint\/no-unused-vars/u);
  assert.equal(runGit(repoDir, ["rev-parse", "HEAD"]).stdout.trim(), initialHead);

  assert.equal(runGit(repoDir, ["reset", "--hard", "HEAD"]).status, 0);

  // Staged Aiden design-rule violation fails with exit code 1 and file:line diagnostics.
  mkdirSync(path.join(repoDir, "renderer/components"), { recursive: true });
  writeFileSync(
    path.join(repoDir, "renderer/components/rule-bad.tsx"),
    'import { BrainCircuit } from "lucide-react";\nexport const Icon = () => <BrainCircuit />;\n',
    "utf8",
  );
  assert.equal(runGit(repoDir, ["add", "renderer/components/rule-bad.tsx"]).status, 0);

  const ruleCommit = runGit(repoDir, ["commit", "-m", "should fail aiden rules"]);
  assert.equal(ruleCommit.status, 1);
  assert.match(ruleCommit.stderr, /renderer\/components\/rule-bad\.tsx:1 no-brain-icon/u);
  assert.equal(runGit(repoDir, ["rev-parse", "HEAD"]).stdout.trim(), initialHead);
});

test("pre-commit reads staged content from the Git index without mutating unstaged working-tree edits", (t) => {
  const workspace = createTempWorkspace(t);
  const repoDir = path.join(workspace, "repo");
  mkdirSync(repoDir, { recursive: true });
  seedHookedRepo(repoDir);
  assert.equal(installGitHooks({ cwd: repoDir, env: sanitizedEnv() }).status, 0);

  mkdirSync(path.join(repoDir, "renderer/components"), { recursive: true });
  const targetPath = path.join(repoDir, "renderer/components/widget-fixture.tsx");

  // Case A: Staged index is valid, unstaged working tree has ESLint + Aiden rule violations.
  const stagedClean = "export const Widget = () => <div>ok</div>;\n";
  const unstagedBroken = [
    'import { BrainCircuit } from "lucide-react";',
    "const unusedDraft = 99;",
    "export const Widget = () => <BrainCircuit />;",
    "",
  ].join("\n");

  writeFileSync(targetPath, stagedClean, "utf8");
  assert.equal(runGit(repoDir, ["add", "renderer/components/widget-fixture.tsx"]).status, 0);
  writeFileSync(targetPath, unstagedBroken, "utf8");

  const cleanCommit = runGit(repoDir, ["commit", "-m", "commit staged clean"]);
  assert.equal(cleanCommit.status, 0, cleanCommit.stderr);
  assert.equal(
    runGit(repoDir, ["show", "HEAD:renderer/components/widget-fixture.tsx"]).stdout,
    stagedClean,
  );
  assert.equal(readFileSync(targetPath, "utf8"), unstagedBroken);

  // Case B: Staged index has violation, unstaged working tree fixes it.
  assert.equal(runGit(repoDir, ["add", "renderer/components/widget-fixture.tsx"]).status, 0);
  const unstagedFixed = "export const Widget = () => <span>fixed in working tree only</span>;\n";
  writeFileSync(targetPath, unstagedFixed, "utf8");

  const brokenCommit = runGit(repoDir, ["commit", "-m", "commit staged broken"]);
  assert.equal(brokenCommit.status, 1);
  assert.match(brokenCommit.stderr, /renderer\/components\/widget-fixture\.tsx:1 no-brain-icon/u);
  assert.match(brokenCommit.stderr, /renderer\/components\/widget-fixture\.tsx:2:/u);
  assert.equal(readFileSync(targetPath, "utf8"), unstagedFixed);
});

test("pre-commit runs test:ci-policy when staged paths touch CI or policy surfaces", (t) => {
  const workspace = createTempWorkspace(t);
  const markerPath = path.join(workspace, "policy-ran.txt");
  const repoDir = path.join(workspace, "repo");
  mkdirSync(repoDir, { recursive: true });

  seedHookedRepo(repoDir, {
    policyCommand: `node -e 'const fs = require("node:fs"); fs.writeFileSync(${JSON.stringify(markerPath)}, "ran"); process.exit(process.env.FAIL_POLICY === "1" ? 1 : 0);'`,
  });
  assert.equal(installGitHooks({ cwd: repoDir, env: sanitizedEnv() }).status, 0);

  mkdirSync(path.join(repoDir, ".github/workflows"), { recursive: true });
  writeFileSync(path.join(repoDir, ".github/workflows/ci.yml"), "name: CI\n", "utf8");
  assert.equal(runGit(repoDir, ["add", ".github/workflows/ci.yml"]).status, 0);

  const failedPolicy = runGit(repoDir, ["commit", "-m", "workflow edit"], { FAIL_POLICY: "1" });
  assert.equal(failedPolicy.status, 1);
  assert.equal(existsSync(markerPath), true);

  rmSync(markerPath, { force: true });
  const passedPolicy = runGit(repoDir, ["commit", "-m", "workflow edit"], { FAIL_POLICY: "0" });
  assert.equal(passedPolicy.status, 0, passedPolicy.stderr);
  assert.equal(existsSync(markerPath), true);
});

test("pre-push runs verify:static on git push and chains through a reviewed pre-push proxy", (t) => {
  const workspace = createTempWorkspace(t);
  const remoteDir = path.join(workspace, "remote.git");
  const repoDir = path.join(workspace, "repo");
  const pushMarker = path.join(workspace, "verify-static.log");
  mkdirSync(remoteDir, { recursive: true });
  mkdirSync(repoDir, { recursive: true });

  assert.equal(runGit(remoteDir, ["init", "--bare"]).status, 0);

  seedHookedRepo(repoDir, {
    verifyStaticCommand: `node -e 'const fs = require("node:fs"); fs.appendFileSync(${JSON.stringify(pushMarker)}, "verify\\n"); if (process.env.FAIL_STATIC === "1") process.exit(1);'`,
  });
  assert.equal(installGitHooks({ cwd: repoDir, env: sanitizedEnv() }).status, 0);
  assert.equal(runGit(repoDir, ["remote", "add", "origin", remoteDir]).status, 0);

  // Failing verify:static aborts git push.
  const failedPush = runGit(repoDir, ["push", "-u", "origin", "main"], { FAIL_STATIC: "1" });
  assert.notEqual(failedPush.status, 0);
  assert.equal(readFileSync(pushMarker, "utf8"), "verify\n");
  assert.notEqual(runGit(remoteDir, ["rev-parse", "--verify", "refs/heads/main"]).status, 0);

  // Passing verify:static allows git push.
  const okPush = runGit(repoDir, ["push", "-u", "origin", "main"], { FAIL_STATIC: "0" });
  assert.equal(okPush.status, 0, okPush.stderr);
  assert.equal(readFileSync(pushMarker, "utf8"), "verify\nverify\n");
  assert.equal(
    runGit(remoteDir, ["rev-parse", "refs/heads/main"]).stdout.trim(),
    runGit(repoDir, ["rev-parse", "HEAD"]).stdout.trim(),
  );

  // Verify GitService prepareReviewedPrePushProxy resolution & chaining contract.
  const resolvedHook = runGit(repoDir, [
    "rev-parse",
    "--path-format=absolute",
    "--git-path",
    "hooks/pre-push",
  ]);
  assert.equal(resolvedHook.status, 0);
  assert.equal(resolvedHook.stdout.trim(), path.join(repoDir, ".githooks/pre-push"));

  writeFileSync(path.join(repoDir, "README.md"), "# Updated\n", "utf8");
  assert.equal(runGit(repoDir, ["add", "README.md"]).status, 0);
  assert.equal(runGit(repoDir, ["commit", "-m", "second commit"]).status, 0);

  const proxyDir = path.join(workspace, "proxy-hooks");
  const completedPath = path.join(proxyDir, "completed");
  mkdirSync(proxyDir, { recursive: true });
  writeFileSync(
    path.join(proxyDir, "pre-push"),
    [
      "#!/bin/sh",
      "unset GIT_CONFIG_COUNT GIT_CONFIG_KEY_0 GIT_CONFIG_VALUE_0",
      `"${resolvedHook.stdout.trim()}" "$1" "$2"`,
      "status=$?",
      'if [ "$status" -ne 0 ]; then exit "$status"; fi',
      `printf 'complete\\n' > "${completedPath}"`,
      "",
    ].join("\n"),
    { encoding: "utf8", mode: 0o700 },
  );

  const blockedProxyPush = runGit(repoDir, ["push", "origin", "main"], {
    FAIL_STATIC: "1",
    GIT_CONFIG_COUNT: "1",
    GIT_CONFIG_KEY_0: "core.hooksPath",
    GIT_CONFIG_VALUE_0: proxyDir,
  });
  assert.notEqual(blockedProxyPush.status, 0);
  assert.equal(existsSync(completedPath), false);

  const allowedProxyPush = runGit(repoDir, ["push", "origin", "main"], {
    FAIL_STATIC: "0",
    GIT_CONFIG_COUNT: "1",
    GIT_CONFIG_KEY_0: "core.hooksPath",
    GIT_CONFIG_VALUE_0: proxyDir,
  });
  assert.equal(allowedProxyPush.status, 0, allowedProxyPush.stderr);
  assert.equal(readFileSync(completedPath, "utf8"), "complete\n");
});

test("managed worktree add bypasses .githooks via core.hooksPath=/dev/null and linked worktrees resolve node_modules from the main checkout", (t) => {
  const workspace = createTempWorkspace(t);
  const remoteDir = path.join(workspace, "remote.git");
  const repoDir = path.join(workspace, "main-checkout");
  const linkedWorktree = path.join(workspace, "linked-worktree");
  mkdirSync(remoteDir, { recursive: true });
  mkdirSync(repoDir, { recursive: true });

  assert.equal(runGit(remoteDir, ["init", "--bare"]).status, 0);
  const unstubbedWorktreePolicy = [
    "node --input-type=module -e '",
    'import assert from "node:assert/strict";',
    'import fs from "node:fs";',
    'import fsPromises from "node:fs/promises";',
    'import { createRequire } from "node:module";',
    'import path from "node:path";',
    'import { pathToFileURL } from "node:url";',
    "const cwd = process.cwd();",
    'const pkgPath = path.join(cwd, "node_modules", "yaml", "package.json");',
    'assert.equal(fs.existsSync(pkgPath), true, "sync existsSync must remap root node_modules");',
    'const pkgText = await fsPromises.readFile(pkgPath, "utf8");',
    'assert.equal(JSON.parse(pkgText).name, "yaml", "fs.promises.readFile must remap root node_modules");',
    'const absMod = await import(path.join(cwd, "node_modules", "yaml", "dist", "index.js"));',
    'assert.equal(typeof absMod.parse, "function", "leading / specifier must remap root node_modules");',
    'const fileUrlMod = await import(pathToFileURL(path.join(cwd, "node_modules", "yaml", "dist", "index.js")).href);',
    'assert.equal(typeof fileUrlMod.parse, "function", "file: specifier must remap root node_modules");',
    'const requireFromHere = createRequire(path.join(cwd, "package.json"));',
    'const pwPkg = requireFromHere.resolve("@playwright/test/package.json");',
    'assert.equal(fs.existsSync(path.join(path.dirname(pwPkg), "cli.js")), true);',
    'const cliDir = path.join(cwd, "packages", "cli", "node_modules");',
    "if (fs.existsSync(cliDir)) {",
    '  const cliTsPkg = JSON.parse(await fsPromises.readFile(path.join(cliDir, "typescript", "package.json"), "utf8"));',
    '  assert.equal(cliTsPkg.name, "typescript");',
    "}",
    "'",
  ].join(" ");
  seedHookedRepo(repoDir, {
    includeTypeCheck: true,
    policyCommand: unstubbedWorktreePolicy,
  });
  mkdirSync(path.join(repoDir, "renderer"), { recursive: true });
  writeFileSync(
    path.join(repoDir, "renderer/init.ts"),
    "export const ready: string = process.platform;\n",
    "utf8",
  );
  assert.equal(runGit(repoDir, ["add", "renderer/init.ts"]).status, 0);
  assert.equal(runGit(repoDir, ["commit", "-m", "add typed file"]).status, 0);
  assert.equal(installGitHooks({ cwd: repoDir, env: sanitizedEnv() }).status, 0);
  assert.equal(runGit(repoDir, ["remote", "add", "origin", remoteDir]).status, 0);
  const initialPush = runGit(repoDir, ["push", "-u", "origin", "main"]);
  assert.equal(initialPush.status, 0, `${initialPush.stdout}\n${initialPush.stderr}`);

  // Add a failing post-checkout hook in .githooks to prove per-command core.hooksPath=/dev/null bypasses hooks.
  const postCheckoutHook = path.join(repoDir, ".githooks/post-checkout");
  writeFileSync(postCheckoutHook, "#!/bin/sh\nexit 1\n", { encoding: "utf8", mode: 0o755 });

  const unguardedWorktree = runGit(repoDir, [
    "worktree",
    "add",
    path.join(workspace, "unguarded-wt"),
    "-b",
    "unguarded",
  ]);
  assert.notEqual(unguardedWorktree.status, 0);

  const guardedWorktree = runGit(
    repoDir,
    ["worktree", "add", linkedWorktree, "-b", "feature/worktree"],
    {
      GIT_CONFIG_COUNT: "1",
      GIT_CONFIG_KEY_0: "core.hooksPath",
      GIT_CONFIG_VALUE_0: "/dev/null",
    },
  );
  assert.equal(guardedWorktree.status, 0, guardedWorktree.stderr);
  assert.equal(existsSync(path.join(linkedWorktree, "node_modules")), false);

  // Commit and push inside the linked worktree (which has no local node_modules).
  mkdirSync(path.join(linkedWorktree, "renderer"), { recursive: true });
  writeFileSync(path.join(linkedWorktree, "renderer/bad.ts"), "const unusedInWt = 1;\n", "utf8");
  assert.equal(runGit(linkedWorktree, ["add", "renderer/bad.ts"]).status, 0);
  const failedWtCommit = runGit(linkedWorktree, ["commit", "-m", "bad worktree commit"]);
  assert.equal(failedWtCommit.status, 1);
  assert.match(failedWtCommit.stderr, /renderer\/bad\.ts:1:/u);

  writeFileSync(
    path.join(linkedWorktree, "renderer/bad.ts"),
    "export const validInWt = 1;\n",
    "utf8",
  );
  assert.equal(runGit(linkedWorktree, ["add", "renderer/bad.ts"]).status, 0);
  const passedWtCommit = runGit(linkedWorktree, ["commit", "-m", "valid worktree commit"]);
  assert.equal(passedWtCommit.status, 0, passedWtCommit.stderr);

  const wtPush = runGit(linkedWorktree, ["push", "-u", "origin", "feature/worktree"]);
  assert.equal(wtPush.status, 0, wtPush.stderr);
  assert.equal(existsSync(path.join(linkedWorktree, "node_modules")), false);
  assert.equal(existsSync(path.join(linkedWorktree, "packages/cli/node_modules")), false);
  assert.equal(runGit(linkedWorktree, ["status", "--porcelain", "--ignored"]).stdout.trim(), "");
});

test("pre-push short-circuits empty and delete-only pushes while running verify:static on mixed pushes", (t) => {
  const workspace = createTempWorkspace(t);
  const remoteDir = path.join(workspace, "remote.git");
  const repoDir = path.join(workspace, "repo");
  const markerPath = path.join(workspace, "verify-count.log");
  mkdirSync(remoteDir, { recursive: true });
  mkdirSync(repoDir, { recursive: true });

  assert.equal(runGit(remoteDir, ["init", "--bare"]).status, 0);
  seedHookedRepo(repoDir, {
    verifyStaticCommand: `node -e 'const fs = require("node:fs"); fs.appendFileSync(${JSON.stringify(markerPath)}, "ran\\n");'`,
  });
  assert.equal(installGitHooks({ cwd: repoDir, env: sanitizedEnv() }).status, 0);
  assert.equal(runGit(repoDir, ["remote", "add", "origin", remoteDir]).status, 0);

  // Seed main and two feature branches on origin.
  assert.equal(runGit(repoDir, ["push", "-u", "origin", "main"]).status, 0);
  assert.equal(runGit(repoDir, ["checkout", "-b", "branch-delete-only"]).status, 0);
  assert.equal(runGit(repoDir, ["push", "-u", "origin", "branch-delete-only"]).status, 0);
  assert.equal(runGit(repoDir, ["checkout", "-b", "branch-mixed-delete"]).status, 0);
  assert.equal(runGit(repoDir, ["push", "-u", "origin", "branch-mixed-delete"]).status, 0);
  assert.equal(runGit(repoDir, ["checkout", "-b", "branch-mixed-live"]).status, 0);
  writeFileSync(path.join(repoDir, "README.md"), "# Live branch\n", "utf8");
  assert.equal(runGit(repoDir, ["add", "README.md"]).status, 0);
  assert.equal(runGit(repoDir, ["commit", "-m", "live commit"]).status, 0);

  rmSync(markerPath, { force: true });

  // 1. Delete-only push exits 0 without invoking verify:static.
  const deletePush = runGit(repoDir, ["push", "origin", "--delete", "branch-delete-only"]);
  assert.equal(deletePush.status, 0, deletePush.stderr);
  assert.equal(existsSync(markerPath), false, "delete-only push must not invoke verify:static");

  // 2. Direct pre-push invocation with empty stdin exits 0 without invoking verify:static.
  const emptyStdin = spawnSync(path.join(repoDir, ".githooks/pre-push"), ["origin", remoteDir], {
    cwd: repoDir,
    env: sanitizedEnv(),
    input: "",
    encoding: "utf8",
  });
  assert.equal(emptyStdin.status, 0, emptyStdin.stderr);
  assert.equal(existsSync(markerPath), false, "empty push stdin must not invoke verify:static");

  // 3. Mixed push (one delete + one live ref) still invokes verify:static.
  const mixedPush = runGit(repoDir, [
    "push",
    "origin",
    ":branch-mixed-delete",
    "branch-mixed-live",
  ]);
  assert.equal(mixedPush.status, 0, mixedPush.stderr);
  assert.equal(readFileSync(markerPath, "utf8"), "ran\n");
});

test("pre-commit enforces staged oxfmt and cargo fmt checks without touching unstaged files and respects .oxfmtrc.json ignorePatterns", (t) => {
  const workspace = createTempWorkspace(t);
  const repoDir = path.join(workspace, "repo");
  mkdirSync(repoDir, { recursive: true });
  seedHookedRepo(repoDir);
  assert.equal(installGitHooks({ cwd: repoDir, env: sanitizedEnv() }).status, 0);

  // 1. Unformatted staged TS fails pre-commit even when unstaged working tree is formatted.
  mkdirSync(path.join(repoDir, "renderer"), { recursive: true });
  const tsPath = path.join(repoDir, "renderer/format-check-fixture.ts");
  const unformattedTs = "export const   value=1;\n";
  const formattedTs = "export const value = 1;\n";
  writeFileSync(tsPath, unformattedTs, "utf8");
  assert.equal(runGit(repoDir, ["add", "renderer/format-check-fixture.ts"]).status, 0);
  writeFileSync(tsPath, formattedTs, "utf8");

  const blockedFormat = runGit(repoDir, ["commit", "-m", "unformatted staged ts"]);
  assert.equal(blockedFormat.status, 1);
  assert.equal(readFileSync(tsPath, "utf8"), formattedTs);

  // Formatted staged TS passes even when unstaged working tree is unformatted.
  assert.equal(runGit(repoDir, ["add", "renderer/format-check-fixture.ts"]).status, 0);
  writeFileSync(tsPath, unformattedTs, "utf8");
  const allowedFormat = runGit(repoDir, ["commit", "-m", "formatted staged ts"]);
  assert.equal(allowedFormat.status, 0, allowedFormat.stderr);
  assert.equal(readFileSync(tsPath, "utf8"), unformattedTs);

  // 2. Files matched by .oxfmtrc.json ignorePatterns stay ignored by staged oxfmt.
  mkdirSync(path.join(repoDir, "protocol"), { recursive: true });
  writeFileSync(path.join(repoDir, "protocol/unformatted.json"), '{"a":1,"b":   2}\n', "utf8");
  assert.equal(runGit(repoDir, ["add", "protocol/unformatted.json"]).status, 0);
  const ignoredCommit = runGit(repoDir, ["commit", "-m", "ignored protocol json"]);
  assert.equal(ignoredCommit.status, 0, ignoredCommit.stderr);

  // 3. Unformatted staged Rust file fails cargo fmt --check without touching unstaged working tree.
  const cargoCheck = spawnSync("cargo", ["fmt", "--version"], { encoding: "utf8" });
  if (!cargoCheck.error && cargoCheck.status === 0) {
    mkdirSync(path.join(repoDir, "native/sample-crate/src"), { recursive: true });
    writeFileSync(
      path.join(repoDir, "native/sample-crate/Cargo.toml"),
      '[package]\nname = "sample-crate"\nversion = "0.1.0"\nedition = "2021"\n',
      "utf8",
    );
    const rsPath = path.join(repoDir, "native/sample-crate/src/lib.rs");
    const unformattedRs = "pub fn add(a:i32,b:i32)->i32{a+b}\n";
    const formattedRs = "pub fn add(a: i32, b: i32) -> i32 {\n    a + b\n}\n";
    writeFileSync(rsPath, unformattedRs, "utf8");
    assert.equal(
      runGit(repoDir, ["add", "native/sample-crate/Cargo.toml", "native/sample-crate/src/lib.rs"])
        .status,
      0,
    );
    writeFileSync(rsPath, formattedRs, "utf8");

    const blockedRust = runGit(repoDir, ["commit", "-m", "unformatted staged rust"]);
    assert.equal(blockedRust.status, 1);
    assert.equal(readFileSync(rsPath, "utf8"), formattedRs);

    assert.equal(runGit(repoDir, ["add", "native/sample-crate/src/lib.rs"]).status, 0);
    writeFileSync(rsPath, unformattedRs, "utf8");
    const allowedRust = runGit(repoDir, ["commit", "-m", "formatted staged rust"]);
    assert.equal(allowedRust.status, 0, allowedRust.stderr);
    assert.equal(readFileSync(rsPath, "utf8"), unformattedRs);
  }
});

test("pre-push from a linked worktree runs verify:static without the hook's GIT_DIR, so scratch git init cannot make the shared repo bare", (t) => {
  const workspace = createTempWorkspace(t);
  const remoteDir = path.join(workspace, "remote.git");
  const repoDir = path.join(workspace, "main-checkout");
  const linkedWorktree = path.join(workspace, "linked-worktree");
  const scratchDir = path.join(workspace, "scratch");
  const gitDirMarker = path.join(workspace, "verify-static-git-dir.txt");
  mkdirSync(remoteDir, { recursive: true });
  mkdirSync(repoDir, { recursive: true });
  mkdirSync(scratchDir, { recursive: true });

  assert.equal(runGit(remoteDir, ["init", "--bare"]).status, 0);
  // Mirrors a test that initializes a throwaway repository with the inherited environment.
  seedHookedRepo(repoDir, {
    verifyStaticCommand: `node -e 'const fs = require("node:fs"); const { execFileSync } = require("node:child_process"); fs.writeFileSync(${JSON.stringify(gitDirMarker)}, process.env.GIT_DIR ?? "unset"); execFileSync("git", ["init", "--quiet"], { cwd: ${JSON.stringify(scratchDir)} });'`,
  });
  assert.equal(installGitHooks({ cwd: repoDir, env: sanitizedEnv() }).status, 0);
  assert.equal(runGit(repoDir, ["remote", "add", "origin", remoteDir]).status, 0);
  const worktreeAdd = runGit(
    repoDir,
    ["worktree", "add", linkedWorktree, "-b", "feature/scratch"],
    {
      GIT_CONFIG_COUNT: "1",
      GIT_CONFIG_KEY_0: "core.hooksPath",
      GIT_CONFIG_VALUE_0: "/dev/null",
    },
  );
  assert.equal(worktreeAdd.status, 0, worktreeAdd.stderr);

  const push = runGit(linkedWorktree, ["push", "-u", "origin", "feature/scratch"]);
  assert.equal(push.status, 0, push.stderr);
  assert.equal(readFileSync(gitDirMarker, "utf8"), "unset");
  assert.equal(existsSync(path.join(scratchDir, ".git")), true);
  assert.equal(runGit(repoDir, ["config", "--get", "core.bare"]).stdout.trim(), "false");
  assert.equal(
    runGit(linkedWorktree, ["rev-parse", "--is-inside-work-tree"]).stdout.trim(),
    "true",
  );
});

test("pre-commit validates staged policy, allowlist, and ESLint config against the Git index rather than unstaged working-tree edits", (t) => {
  const workspace = createTempWorkspace(t);
  const repoDir = path.join(workspace, "repo");
  mkdirSync(repoDir, { recursive: true });

  // Policy script inspects .github/workflows/ci.yml inside its cwd (which must be the staged snapshot).
  seedHookedRepo(repoDir, {
    policyCommand:
      'node -e \'const fs = require("node:fs"); const content = fs.readFileSync(".github/workflows/ci.yml", "utf8"); if (!content.includes("REQUIRED_GATE: true")) { console.error("missing REQUIRED_GATE"); process.exit(1); }\'',
  });
  assert.equal(installGitHooks({ cwd: repoDir, env: sanitizedEnv() }).status, 0);

  mkdirSync(path.join(repoDir, ".github/workflows"), { recursive: true });
  const workflowPath = path.join(repoDir, ".github/workflows/ci.yml");

  // 1. Staged workflow is invalid, working tree repairs it -> commit MUST fail.
  const invalidWorkflow = "name: CI\nREQUIRED_GATE: false\n";
  const validWorkflow = "name: CI\nREQUIRED_GATE: true\n";
  writeFileSync(workflowPath, invalidWorkflow, "utf8");
  assert.equal(runGit(repoDir, ["add", ".github/workflows/ci.yml"]).status, 0);
  writeFileSync(workflowPath, validWorkflow, "utf8");

  const blockedStagedPolicy = runGit(repoDir, ["commit", "-m", "staged broken workflow"]);
  assert.equal(blockedStagedPolicy.status, 1);
  assert.match(blockedStagedPolicy.stderr, /missing REQUIRED_GATE/u);
  assert.equal(readFileSync(workflowPath, "utf8"), validWorkflow);

  // 2. Staged workflow is valid, working tree breaks it -> commit MUST succeed.
  assert.equal(runGit(repoDir, ["add", ".github/workflows/ci.yml"]).status, 0);
  writeFileSync(workflowPath, invalidWorkflow, "utf8");

  const allowedStagedPolicy = runGit(repoDir, ["commit", "-m", "staged valid workflow"]);
  assert.equal(allowedStagedPolicy.status, 0, allowedStagedPolicy.stderr);
  assert.equal(runGit(repoDir, ["show", "HEAD:.github/workflows/ci.yml"]).stdout, validWorkflow);
  assert.equal(readFileSync(workflowPath, "utf8"), invalidWorkflow);

  // Restore clean workflow in working tree before testing allowlist & ESLint config.
  writeFileSync(workflowPath, validWorkflow, "utf8");

  // 3. Unstaged allowlist entry cannot suppress a staged Aiden rule violation.
  mkdirSync(path.join(repoDir, "renderer/components"), { recursive: true });
  const badIconPath = path.join(repoDir, "renderer/components/partial-brain.tsx");
  writeFileSync(
    badIconPath,
    'import { BrainCircuit } from "lucide-react";\nexport const Bad = () => <BrainCircuit />;\n',
    "utf8",
  );
  assert.equal(runGit(repoDir, ["add", "renderer/components/partial-brain.tsx"]).status, 0);

  const allowlistPath = path.join(repoDir, "scripts/aiden-rules-allowlist.json");
  const unstagedAllowlist = JSON.stringify(
    [
      {
        rule: "no-brain-icon",
        file: "renderer/components/partial-brain.tsx",
        reason: "unstaged exemption must not bypass staged check",
      },
    ],
    null,
    2,
  );
  writeFileSync(allowlistPath, `${unstagedAllowlist}\n`, "utf8");

  const blockedByIndexAllowlist = runGit(repoDir, ["commit", "-m", "unstaged allowlist bypass"]);
  assert.equal(blockedByIndexAllowlist.status, 1);
  assert.match(
    blockedByIndexAllowlist.stderr,
    /renderer\/components\/partial-brain\.tsx:1 no-brain-icon/u,
  );

  // Clean up staged violation and unstaged allowlist.
  assert.equal(runGit(repoDir, ["reset", "--hard", "HEAD"]).status, 0);

  // 4. Unstaged ESLint config edits can neither hide staged lint errors nor break valid staged commits.
  const eslintConfigPath = path.join(repoDir, "eslint.config.js");
  const originalEslintConfig = readFileSync(eslintConfigPath, "utf8");
  mkdirSync(path.join(repoDir, "renderer"), { recursive: true });
  const lintTarget = path.join(repoDir, "renderer/partial-lint.ts");

  writeFileSync(lintTarget, "const unusedVar = 42;\nexport const value = 1;\n", "utf8");
  assert.equal(runGit(repoDir, ["add", "renderer/partial-lint.ts"]).status, 0);
  // Weakened working-tree ESLint config (unstaged) must not allow the staged unused var.
  writeFileSync(eslintConfigPath, "export default [];\n", "utf8");

  const blockedWithWeakWorkingConfig = runGit(repoDir, [
    "commit",
    "-m",
    "unstaged weak eslint config",
  ]);
  assert.equal(blockedWithWeakWorkingConfig.status, 1);
  assert.match(blockedWithWeakWorkingConfig.stderr, /renderer\/partial-lint\.ts:1:/u);
  assert.match(blockedWithWeakWorkingConfig.stderr, /@typescript-eslint\/no-unused-vars/u);

  // Valid staged file must pass even when working-tree eslint.config.js has an unstaged syntax error.
  writeFileSync(lintTarget, "export const value = 1;\n", "utf8");
  assert.equal(runGit(repoDir, ["add", "renderer/partial-lint.ts"]).status, 0);
  writeFileSync(eslintConfigPath, "export default (((broken syntax;\n", "utf8");

  const passedWithBrokenWorkingConfig = runGit(repoDir, [
    "commit",
    "-m",
    "valid file despite broken working eslint config",
  ]);
  assert.equal(passedWithBrokenWorkingConfig.status, 0, passedWithBrokenWorkingConfig.stderr);
  assert.equal(readFileSync(eslintConfigPath, "utf8"), "export default (((broken syntax;\n");
  writeFileSync(eslintConfigPath, originalEslintConfig, "utf8");
});

test("pre-commit uses the index-backed Aiden rule predicate even when working-tree check-aiden-rules.mjs is weakened or broken", (t) => {
  const workspace = createTempWorkspace(t);
  const repoDir = path.join(workspace, "repo");
  mkdirSync(repoDir, { recursive: true });
  seedHookedRepo(repoDir);
  assert.equal(installGitHooks({ cwd: repoDir, env: sanitizedEnv() }).status, 0);

  const rulesScriptPath = path.join(repoDir, "scripts/check-aiden-rules.mjs");
  const originalRulesScript = readFileSync(rulesScriptPath, "utf8");
  const weakenedRulesScript = originalRulesScript.replace(
    /export function isRelevantAidenRuleFile\(file\)\s*\{[\s\S]*?\n\}/u,
    "export function isRelevantAidenRuleFile() {\n  return false;\n}",
  );
  assert.notEqual(
    weakenedRulesScript,
    originalRulesScript,
    "expected to replace isRelevantAidenRuleFile",
  );

  // 1. Staged brain-icon violation must still be blocked when working-tree isRelevantAidenRuleFile returns false.
  mkdirSync(path.join(repoDir, "renderer/components"), { recursive: true });
  const badIconPath = path.join(repoDir, "renderer/components/predicate-bypass.tsx");
  writeFileSync(
    badIconPath,
    'import { BrainCircuit } from "lucide-react";\nexport const Icon = () => <BrainCircuit />;\n',
    "utf8",
  );
  assert.equal(runGit(repoDir, ["add", "renderer/components/predicate-bypass.tsx"]).status, 0);
  writeFileSync(rulesScriptPath, weakenedRulesScript, "utf8");

  const blockedCommit = runGit(repoDir, ["commit", "-m", "unstaged weakened rule predicate"]);
  assert.equal(blockedCommit.status, 1);
  assert.match(
    blockedCommit.stderr,
    /renderer\/components\/predicate-bypass\.tsx:1 no-brain-icon/u,
  );
  assert.equal(readFileSync(rulesScriptPath, "utf8"), weakenedRulesScript);

  // 2. Valid staged file must still commit cleanly even when working-tree check-aiden-rules.mjs has a syntax error.
  writeFileSync(badIconPath, "export const Icon = () => <span>clean</span>;\n", "utf8");
  assert.equal(runGit(repoDir, ["add", "renderer/components/predicate-bypass.tsx"]).status, 0);
  const brokenRulesScript = "export function isRelevantAidenRuleFile( { syntax error;\n";
  writeFileSync(rulesScriptPath, brokenRulesScript, "utf8");

  const cleanCommit = runGit(repoDir, [
    "commit",
    "-m",
    "valid file despite broken working rules script",
  ]);
  assert.equal(cleanCommit.status, 0, cleanCommit.stderr);
  assert.equal(readFileSync(rulesScriptPath, "utf8"), brokenRulesScript);
});

async function waitForFile(filePath, timeoutMs = 5_000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (existsSync(filePath)) {
      return;
    }
    await delay(15);
  }
  throw new Error(`Timed out waiting for ${filePath}`);
}

function isPidAlive(pid) {
  try {
    process.kill(pid, 0);
  } catch (error) {
    if (error?.code === "ESRCH") {
      return false;
    }
  }
  if (process.platform === "linux") {
    try {
      const stat = readFileSync(`/proc/${pid}/stat`, "utf8");
      const closeParen = stat.lastIndexOf(")");
      const state = closeParen >= 0 ? (stat.slice(closeParen + 2).trimStart()[0] ?? "") : "";
      if (state === "Z" || state === "X" || state === "x") {
        return false;
      }
      return true;
    } catch (error) {
      return error?.code !== "ENOENT" && error?.code !== "ESRCH";
    }
  }
  if (process.platform !== "win32") {
    const out = spawnSync("ps", ["-o", "stat=", "-p", String(pid)], {
      encoding: "utf8",
      env: { ...process.env, LC_ALL: "C" },
      timeout: 2_000,
    });
    if (out.status !== 0) {
      try {
        process.kill(pid, 0);
        return true;
      } catch (error) {
        return error?.code !== "ESRCH";
      }
    }
    return !out.stdout.trim().startsWith("Z");
  }
  return true;
}

async function waitForPidExit(pid, timeoutMs = 5_000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (!isPidAlive(pid)) {
      return;
    }
    await delay(20);
  }
  throw new Error(`Process ${pid} did not exit within ${timeoutMs}ms`);
}

test("runVerifyStatic stops scheduling queued gates, terminates active process trees, and exits nonzero on SIGTERM and SIGINT", async (t) => {
  const runnerModuleUrl = pathToFileURL(path.join(REPO_ROOT, "scripts/run-verify-static.mjs")).href;

  for (const signal of ["SIGTERM", "SIGINT"]) {
    const workspace = createTempWorkspace(t);
    const pidFile = path.join(workspace, "grandchild.pid");
    const readyFile = path.join(workspace, "gate-first.ready");
    const secondStartedFile = path.join(workspace, "gate-second.started");
    const grandchildScriptPath = path.join(workspace, "grandchild.cjs");
    const gateFirstScriptPath = path.join(workspace, "gate-first.cjs");
    const gateSecondScriptPath = path.join(workspace, "gate-second.cjs");

    writeFileSync(
      grandchildScriptPath,
      [
        'const fs = require("node:fs");',
        `fs.writeFileSync(${JSON.stringify(pidFile)}, String(process.pid));`,
        `fs.writeFileSync(${JSON.stringify(readyFile)}, "ready");`,
        "setInterval(() => {}, 1000);",
        "",
      ].join("\n"),
      "utf8",
    );
    writeFileSync(
      gateFirstScriptPath,
      [
        'const { spawn } = require("node:child_process");',
        `const child = spawn(process.execPath, [${JSON.stringify(grandchildScriptPath)}], { stdio: "inherit" });`,
        "child.on('exit', (code, sig) => process.exit(code ?? (sig ? 1 : 0)));",
        "",
      ].join("\n"),
      "utf8",
    );
    writeFileSync(
      gateSecondScriptPath,
      [
        'const fs = require("node:fs");',
        `fs.writeFileSync(${JSON.stringify(secondStartedFile)}, "started");`,
        "process.exit(0);",
        "",
      ].join("\n"),
      "utf8",
    );

    writeFileSync(
      path.join(workspace, "package.json"),
      `${JSON.stringify(
        {
          name: `verify-static-cancel-${signal.toLowerCase()}`,
          private: true,
          scripts: {
            "gate-first": `node ${JSON.stringify(gateFirstScriptPath)}`,
            "gate-second": `node ${JSON.stringify(gateSecondScriptPath)}`,
          },
        },
        null,
        2,
      )}\n`,
      "utf8",
    );

    const runnerCode = [
      `import { runVerifyStatic } from ${JSON.stringify(runnerModuleUrl)};`,
      `const result = await runVerifyStatic({ gates: ["gate-first", "gate-second"], cwd: ${JSON.stringify(workspace)}, concurrency: 1 });`,
      "process.exit(result.exitCode);",
    ].join("\n");

    const runner = spawn(process.execPath, ["--input-type=module", "-e", runnerCode], {
      cwd: workspace,
      env: sanitizedEnv(),
      stdio: ["ignore", "pipe", "pipe"],
    });
    let stderrText = "";
    runner.stderr.on("data", (chunk) => {
      stderrText += chunk.toString("utf8");
    });

    let grandchildPid = null;
    t.after(() => {
      if (grandchildPid && isPidAlive(grandchildPid)) {
        try {
          process.kill(grandchildPid, "SIGKILL");
        } catch {
          // Ignore already-exited process.
        }
      }
      if (runner.exitCode === null && runner.signalCode === null) {
        try {
          runner.kill("SIGKILL");
        } catch {
          // Ignore already-exited process.
        }
      }
    });

    await waitForFile(readyFile);
    grandchildPid = Number.parseInt(readFileSync(pidFile, "utf8").trim(), 10);
    assert.ok(Number.isInteger(grandchildPid) && grandchildPid > 0);
    assert.equal(isPidAlive(grandchildPid), true);

    const exitPromise = new Promise((resolve, reject) => {
      runner.once("error", reject);
      runner.once("close", (code, sig) => resolve({ code, sig }));
    });
    runner.kill(signal);

    const { code, sig } = await exitPromise;
    assert.equal(sig, null);
    assert.equal(code, signal === "SIGINT" ? 130 : 143, stderrText);
    assert.match(stderrText, new RegExp(`canceled by ${signal}`, "u"));
    assert.equal(
      existsSync(secondStartedFile),
      false,
      "queued gate must not start after cancellation",
    );
    await waitForPidExit(grandchildPid);
  }

  // Even if the active gate catches SIGTERM and exits 0, cancellation must still skip queued gates and exit nonzero.
  const trapWorkspace = createTempWorkspace(t);
  const trapReadyFile = path.join(trapWorkspace, "trap.ready");
  const neverStartedFile = path.join(trapWorkspace, "never.started");
  const trapScriptPath = path.join(trapWorkspace, "trap-zero.cjs");
  const neverScriptPath = path.join(trapWorkspace, "never.cjs");

  writeFileSync(
    trapScriptPath,
    [
      'const fs = require("node:fs");',
      'process.on("SIGTERM", () => process.exit(0));',
      `fs.writeFileSync(${JSON.stringify(trapReadyFile)}, "ready");`,
      "setInterval(() => {}, 1000);",
      "",
    ].join("\n"),
    "utf8",
  );
  writeFileSync(
    neverScriptPath,
    [
      'const fs = require("node:fs");',
      `fs.writeFileSync(${JSON.stringify(neverStartedFile)}, "started");`,
      "process.exit(0);",
      "",
    ].join("\n"),
    "utf8",
  );
  writeFileSync(
    path.join(trapWorkspace, "package.json"),
    `${JSON.stringify(
      {
        name: "verify-static-cancel-trap-zero",
        private: true,
        scripts: {
          "gate-trap-zero": `node ${JSON.stringify(trapScriptPath)}`,
          "gate-never": `node ${JSON.stringify(neverScriptPath)}`,
        },
      },
      null,
      2,
    )}\n`,
    "utf8",
  );

  const trapRunnerCode = [
    `import { runVerifyStatic } from ${JSON.stringify(runnerModuleUrl)};`,
    `const result = await runVerifyStatic({ gates: ["gate-trap-zero", "gate-never"], cwd: ${JSON.stringify(trapWorkspace)}, concurrency: 1 });`,
    "process.exit(result.exitCode);",
  ].join("\n");

  const trapRunner = spawn(process.execPath, ["--input-type=module", "-e", trapRunnerCode], {
    cwd: trapWorkspace,
    env: sanitizedEnv(),
    stdio: ["ignore", "pipe", "pipe"],
  });
  let trapStderr = "";
  trapRunner.stderr.on("data", (chunk) => {
    trapStderr += chunk.toString("utf8");
  });
  t.after(() => {
    if (trapRunner.exitCode === null && trapRunner.signalCode === null) {
      try {
        trapRunner.kill("SIGKILL");
      } catch {
        // Ignore already-exited process.
      }
    }
  });

  await waitForFile(trapReadyFile);
  const trapExitPromise = new Promise((resolve, reject) => {
    trapRunner.once("error", reject);
    trapRunner.once("close", (code, sig) => resolve({ code, sig }));
  });
  trapRunner.kill("SIGTERM");

  const trapOutcome = await trapExitPromise;
  assert.equal(trapOutcome.sig, null);
  assert.equal(trapOutcome.code, 143, trapStderr);
  assert.match(trapStderr, /canceled by SIGTERM/u);
  assert.equal(
    existsSync(neverStartedFile),
    false,
    "queued gate must not start even if active gate exits 0 on SIGTERM",
  );

  if (process.platform !== "win32") {
    // Even if the direct gate child exits immediately on SIGTERM while a descendant with closed stdio ignores SIGTERM,
    // runVerifyStatic must escalate to SIGKILL after killGraceMs before resolving.
    const stubbornWorkspace = createTempWorkspace(t);
    const stubbornPidFile = path.join(stubbornWorkspace, "stubborn.pid");
    const stubbornReadyFile = path.join(stubbornWorkspace, "stubborn.ready");
    const stubbornChildPath = path.join(stubbornWorkspace, "stubborn-child.cjs");
    const stubbornGatePath = path.join(stubbornWorkspace, "stubborn-gate.cjs");
    const queuedAfterStubbornFile = path.join(stubbornWorkspace, "queued.started");
    const queuedAfterStubbornPath = path.join(stubbornWorkspace, "queued.cjs");

    writeFileSync(
      stubbornChildPath,
      [
        'const fs = require("node:fs");',
        'process.on("SIGTERM", () => {});',
        'process.on("SIGINT", () => {});',
        `fs.writeFileSync(${JSON.stringify(stubbornPidFile)}, String(process.pid));`,
        `fs.writeFileSync(${JSON.stringify(stubbornReadyFile)}, "ready");`,
        "setInterval(() => {}, 1000);",
        "",
      ].join("\n"),
      "utf8",
    );
    writeFileSync(
      stubbornGatePath,
      [
        'const { spawn } = require("node:child_process");',
        `const child = spawn(process.execPath, [${JSON.stringify(stubbornChildPath)}], { stdio: "ignore" });`,
        "child.unref();",
        'process.on("SIGTERM", () => process.exit(0));',
        "setInterval(() => {}, 1000);",
        "",
      ].join("\n"),
      "utf8",
    );
    writeFileSync(
      queuedAfterStubbornPath,
      [
        'const fs = require("node:fs");',
        `fs.writeFileSync(${JSON.stringify(queuedAfterStubbornFile)}, "started");`,
        "process.exit(0);",
        "",
      ].join("\n"),
      "utf8",
    );
    writeFileSync(
      path.join(stubbornWorkspace, "package.json"),
      `${JSON.stringify(
        {
          name: "verify-static-cancel-stubborn-descendant",
          private: true,
          scripts: {
            "gate-stubborn": `node ${JSON.stringify(stubbornGatePath)}`,
            "gate-queued": `node ${JSON.stringify(queuedAfterStubbornPath)}`,
          },
        },
        null,
        2,
      )}\n`,
      "utf8",
    );

    const stubbornRunnerCode = [
      `import { runVerifyStatic } from ${JSON.stringify(runnerModuleUrl)};`,
      `const result = await runVerifyStatic({ gates: ["gate-stubborn", "gate-queued"], cwd: ${JSON.stringify(stubbornWorkspace)}, concurrency: 1, killGraceMs: 150 });`,
      "process.exit(result.exitCode);",
    ].join("\n");

    const stubbornRunner = spawn(
      process.execPath,
      ["--input-type=module", "-e", stubbornRunnerCode],
      {
        cwd: stubbornWorkspace,
        env: sanitizedEnv(),
        stdio: ["ignore", "pipe", "pipe"],
      },
    );
    let stubbornStderr = "";
    stubbornRunner.stderr.on("data", (chunk) => {
      stubbornStderr += chunk.toString("utf8");
    });

    let stubbornPid = null;
    t.after(() => {
      if (stubbornPid && isPidAlive(stubbornPid)) {
        try {
          process.kill(stubbornPid, "SIGKILL");
        } catch {
          // Ignore already-exited process.
        }
      }
      if (stubbornRunner.exitCode === null && stubbornRunner.signalCode === null) {
        try {
          stubbornRunner.kill("SIGKILL");
        } catch {
          // Ignore already-exited process.
        }
      }
    });

    await waitForFile(stubbornReadyFile);
    stubbornPid = Number.parseInt(readFileSync(stubbornPidFile, "utf8").trim(), 10);
    assert.ok(Number.isInteger(stubbornPid) && stubbornPid > 0);
    assert.equal(isPidAlive(stubbornPid), true);

    const stubbornExitPromise = new Promise((resolve, reject) => {
      stubbornRunner.once("error", reject);
      stubbornRunner.once("close", (code, sig) => resolve({ code, sig }));
    });
    stubbornRunner.kill("SIGTERM");

    const stubbornOutcome = await stubbornExitPromise;
    assert.equal(stubbornOutcome.sig, null);
    assert.equal(stubbornOutcome.code, 143, stubbornStderr);
    assert.equal(
      existsSync(queuedAfterStubbornFile),
      false,
      "queued gate must not start after cancellation",
    );
    assert.equal(
      isPidAlive(stubbornPid),
      false,
      "stubborn descendant must be killed via SIGKILL before runner exits",
    );
  }
});

test("runVerifyStatic overlaps independent gates concurrently and reports failures cleanly", async (t) => {
  const workspace = createTempWorkspace(t);
  const markerDir = path.join(workspace, "markers");
  mkdirSync(markerDir, { recursive: true });

  // Two gates that wait for each other's start marker can only finish if they overlap concurrently.
  const waitPeerScript = (selfName, peerName) =>
    `node -e 'const fs = require("node:fs"); const path = require("node:path"); const dir = ${JSON.stringify(markerDir)}; fs.writeFileSync(path.join(dir, ${JSON.stringify(selfName)}), "started"); const deadline = Date.now() + 5000; const poll = () => { if (fs.existsSync(path.join(dir, ${JSON.stringify(peerName)}))) process.exit(0); if (Date.now() > deadline) { console.error("did not overlap"); process.exit(2); } setTimeout(poll, 10); }; poll();'`;

  writeFileSync(
    path.join(workspace, "package.json"),
    `${JSON.stringify(
      {
        name: "verify-static-concurrency-fixture",
        private: true,
        scripts: {
          "gate-a": waitPeerScript("a", "b"),
          "gate-b": waitPeerScript("b", "a"),
          "gate-fail": "node -e 'console.error(\"boom-from-gate-fail\"); process.exit(1);'",
        },
      },
      null,
      2,
    )}\n`,
    "utf8",
  );

  const okLogs = [];
  const okErrors = [];
  const passRun = await runVerifyStatic({
    gates: ["gate-a", "gate-b"],
    cwd: workspace,
    env: sanitizedEnv(),
    concurrency: 2,
    stdout: (line) => okLogs.push(line),
    stderr: (line) => okErrors.push(line),
  });
  assert.equal(passRun.exitCode, 0, okErrors.join("\n"));
  assert.equal(passRun.results.length, 2);
  assert.equal(okErrors.length, 0);

  const failLogs = [];
  const failErrors = [];
  const failRun = await runVerifyStatic({
    gates: ["gate-a", "gate-b", "gate-fail"],
    cwd: workspace,
    env: sanitizedEnv(),
    concurrency: 2,
    stdout: (line) => failLogs.push(line),
    stderr: (line) => failErrors.push(line),
  });
  assert.equal(failRun.exitCode, 1);
  assert.match(failErrors.join("\n"), /FAIL gate-fail/u);
  assert.match(failErrors.join("\n"), /boom-from-gate-fail/u);
});

test("pre-commit enforces cross-file shared-ipc-contracts against Git index blobs in both directions", (t) => {
  const workspace = createTempWorkspace(t);
  const repoDir = path.join(workspace, "repo");
  mkdirSync(repoDir, { recursive: true });
  seedHookedRepo(repoDir);
  assert.equal(installGitHooks({ cwd: repoDir, env: sanitizedEnv() }).status, 0);

  mkdirSync(path.join(repoDir, "main/services"), { recursive: true });
  mkdirSync(path.join(repoDir, "renderer/shared"), { recursive: true });
  mkdirSync(path.join(repoDir, "renderer/lib"), { recursive: true });

  writeFileSync(
    path.join(repoDir, "renderer/ipc-shared-extra.ts"),
    "export interface TransitiveSharedType {\n  version: number;\n}\n",
    "utf8",
  );
  writeFileSync(
    path.join(repoDir, "renderer/shared/ipc-provider-contracts.ts"),
    [
      'export type * from "../ipc-shared-extra.js";',
      "export interface Provider {",
      "  id: string;",
      "}",
      "export interface StoredProvider extends Provider {",
      "  apiKey: string;",
      "}",
      "",
    ].join("\n"),
    "utf8",
  );
  writeFileSync(
    path.join(repoDir, "main/services/types.ts"),
    'export type { Provider, StoredProvider } from "../../renderer/shared/ipc-provider-contracts.js";\n',
    "utf8",
  );
  writeFileSync(
    path.join(repoDir, "renderer/lib/types.ts"),
    [
      'export type { Provider } from "../shared/ipc-provider-contracts.js";',
      "export interface RendererLocalType {",
      "  ok: boolean;",
      "}",
      "",
    ].join("\n"),
    "utf8",
  );
  assert.equal(
    runGit(repoDir, [
      "add",
      "renderer/ipc-shared-extra.ts",
      "renderer/shared/ipc-provider-contracts.ts",
      "main/services/types.ts",
      "renderer/lib/types.ts",
    ]).status,
    0,
  );
  assert.equal(runGit(repoDir, ["commit", "-m", "seed shared ipc baseline"]).status, 0);

  // Direction 1: Staging ONLY renderer/lib/types.ts redeclaring Provider must fail against index IPC contracts.
  writeFileSync(
    path.join(repoDir, "renderer/lib/types.ts"),
    "export interface Provider { id: string; }\nexport interface RendererLocalType { ok: boolean; }\n",
    "utf8",
  );
  assert.equal(runGit(repoDir, ["add", "renderer/lib/types.ts"]).status, 0);
  const dupRendererCommit = runGit(repoDir, [
    "commit",
    "-m",
    "redeclare Provider in renderer/lib/types.ts",
  ]);
  assert.equal(dupRendererCommit.status, 1);
  assert.match(dupRendererCommit.stderr, /renderer\/lib\/types\.ts:1 shared-ipc-contracts/u);
  assert.equal(runGit(repoDir, ["reset", "--hard", "HEAD"]).status, 0);

  // Direction 1b: Staging ONLY renderer/lib/types.ts redeclaring TransitiveSharedType (re-exported from outside renderer/shared) must also fail.
  writeFileSync(
    path.join(repoDir, "renderer/lib/types.ts"),
    "export interface TransitiveSharedType { version: number; }\nexport interface RendererLocalType { ok: boolean; }\n",
    "utf8",
  );
  assert.equal(runGit(repoDir, ["add", "renderer/lib/types.ts"]).status, 0);
  const dupTransitiveRendererCommit = runGit(repoDir, [
    "commit",
    "-m",
    "redeclare TransitiveSharedType in renderer/lib/types.ts",
  ]);
  assert.equal(dupTransitiveRendererCommit.status, 1);
  assert.match(
    dupTransitiveRendererCommit.stderr,
    /renderer\/lib\/types\.ts:1 shared-ipc-contracts/u,
  );
  assert.equal(runGit(repoDir, ["reset", "--hard", "HEAD"]).status, 0);

  // Direction 2: Staging ONLY main/services/types.ts declaring RendererLocalType must fail against index renderer/lib/types.ts.
  writeFileSync(
    path.join(repoDir, "main/services/types.ts"),
    [
      'export type { Provider, StoredProvider } from "../../renderer/shared/ipc-provider-contracts.js";',
      "export interface RendererLocalType { ok: boolean; }",
      "",
    ].join("\n"),
    "utf8",
  );
  assert.equal(runGit(repoDir, ["add", "main/services/types.ts"]).status, 0);
  const dupMainCommit = runGit(repoDir, [
    "commit",
    "-m",
    "collide with renderer/lib/types.ts from main/services/types.ts",
  ]);
  assert.equal(dupMainCommit.status, 1);
  assert.match(dupMainCommit.stderr, /renderer\/lib\/types\.ts:2 shared-ipc-contracts/u);
  assert.equal(runGit(repoDir, ["reset", "--hard", "HEAD"]).status, 0);

  // Direction 2b: Staging ONLY renderer/ipc-shared-extra.ts (transitively re-exported outside renderer/shared) colliding with renderer/lib/types.ts must also fail.
  writeFileSync(
    path.join(repoDir, "renderer/ipc-shared-extra.ts"),
    [
      "export interface TransitiveSharedType { version: number; }",
      "export interface RendererLocalType { ok: boolean; }",
      "",
    ].join("\n"),
    "utf8",
  );
  assert.equal(runGit(repoDir, ["add", "renderer/ipc-shared-extra.ts"]).status, 0);
  const dupTransitiveSourceCommit = runGit(repoDir, [
    "commit",
    "-m",
    "collide with renderer/lib/types.ts from transitive IPC module",
  ]);
  assert.equal(dupTransitiveSourceCommit.status, 1);
  assert.match(
    dupTransitiveSourceCommit.stderr,
    /renderer\/lib\/types\.ts:2 shared-ipc-contracts/u,
  );
});

test("runCliTypeCheck fails clearly without running npm ci when packages/cli/node_modules is missing", (t) => {
  const workspace = createTempWorkspace(t);
  const mainRoot = path.join(workspace, "main-checkout");
  const worktreeRoot = path.join(workspace, "linked-worktree");
  mkdirSync(path.join(mainRoot, "packages", "cli"), { recursive: true });
  mkdirSync(path.join(worktreeRoot, "packages", "cli"), { recursive: true });

  const calls = [];
  const errors = [];
  const status = runCliTypeCheck({
    cwd: worktreeRoot,
    env: { ...sanitizedEnv(), AIDEN_COMMON_ROOT: mainRoot },
    stderr: (line) => errors.push(line),
    spawnSync: (cmd, args, options) => {
      calls.push({ cmd, args, options });
      return { status: 0 };
    },
  });

  assert.equal(status, 1);
  assert.deepEqual(calls, [], "runCliTypeCheck must never invoke npm ci when deps are missing");
  assert.match(errors.join("\n"), /Missing packages\/cli\/node_modules/u);
  assert.match(errors.join("\n"), /npm --prefix packages\/cli ci/u);
  assert.equal(existsSync(path.join(mainRoot, "packages", "cli", "node_modules")), false);

  // When a linked worktree has its own root node_modules, do not mix it with commonRoot's packages/cli/node_modules.
  mkdirSync(path.join(worktreeRoot, "node_modules"), { recursive: true });
  mkdirSync(path.join(mainRoot, "packages", "cli", "node_modules", "typescript", "bin"), {
    recursive: true,
  });
  writeFileSync(
    path.join(mainRoot, "packages", "cli", "node_modules", "typescript", "bin", "tsc"),
    "#!/usr/bin/env node\n",
    "utf8",
  );
  const skewedErrors = [];
  const skewedStatus = runCliTypeCheck({
    cwd: worktreeRoot,
    env: { ...sanitizedEnv(), AIDEN_COMMON_ROOT: mainRoot },
    stderr: (line) => skewedErrors.push(line),
    spawnSync: (cmd, args, options) => {
      calls.push({ cmd, args, options });
      return { status: 0 };
    },
  });
  assert.equal(skewedStatus, 1);
  assert.deepEqual(calls, []);
  assert.match(skewedErrors.join("\n"), /Missing packages\/cli\/node_modules/u);

  // When local packages/cli/node_modules exists, tsc runs with the 4096 MB heap flag.
  const localTsc = path.join(
    worktreeRoot,
    "packages",
    "cli",
    "node_modules",
    "typescript",
    "bin",
    "tsc",
  );
  mkdirSync(path.dirname(localTsc), { recursive: true });
  writeFileSync(localTsc, "#!/usr/bin/env node\n", "utf8");
  const okStatus = runCliTypeCheck({
    cwd: worktreeRoot,
    env: { ...sanitizedEnv(), AIDEN_COMMON_ROOT: mainRoot },
    stderr: (line) => errors.push(line),
    spawnSync: (cmd, args, options) => {
      calls.push({ cmd, args, options });
      return { status: 0 };
    },
  });
  assert.equal(okStatus, 0);
  assert.equal(calls.length, 1);
  assert.equal(calls[0].cmd, process.execPath);
  assert.deepEqual(calls[0].args, [
    realpathSync(localTsc),
    "--noEmit",
    "--project",
    "packages/cli/tsconfig.json",
  ]);
  assert.equal(calls[0].options.cwd, path.resolve(worktreeRoot));
  assert.ok(calls[0].options.env.NODE_OPTIONS.includes(CLI_HEAP_FLAG));
});

test("runCheckRustStatic executes cargo fmt and clippy inside each crate directory so rust-toolchain.toml applies", (t) => {
  const workspace = createTempWorkspace(t);
  const brokerDir = path.join(workspace, "native", "computer-use-broker");
  const payloadDir = path.join(workspace, "native", "linux-managed-payload");
  mkdirSync(brokerDir, { recursive: true });
  mkdirSync(payloadDir, { recursive: true });
  writeFileSync(path.join(brokerDir, "Cargo.toml"), '[package]\nname = "broker"\n', "utf8");
  writeFileSync(path.join(payloadDir, "Cargo.toml"), '[package]\nname = "payload"\n', "utf8");

  const darwinCalls = [];
  const darwinStatus = runCheckRustStatic({
    cwd: workspace,
    env: { ...sanitizedEnv(), CARGO: "cargo", AIDEN_COMMON_ROOT: workspace },
    platform: "darwin",
    spawnSync: (cmd, args, options) => {
      darwinCalls.push({ cmd, args, cwd: options.cwd, targetDir: options.env?.CARGO_TARGET_DIR });
      return { status: 0 };
    },
  });
  assert.equal(darwinStatus, 0);
  assert.deepEqual(
    darwinCalls.map((call) => [call.args[0], path.relative(workspace, call.cwd)]),
    [
      ["fmt", path.join("native", "computer-use-broker")],
      ["clippy", path.join("native", "computer-use-broker")],
      ["fmt", path.join("native", "linux-managed-payload")],
      ["clippy", path.join("native", "linux-managed-payload")],
    ],
  );

  const linuxCalls = [];
  const linuxStatus = runCheckRustStatic({
    cwd: workspace,
    env: { ...sanitizedEnv(), CARGO: "cargo", AIDEN_COMMON_ROOT: workspace },
    platform: "linux",
    spawnSync: (cmd, args, options) => {
      linuxCalls.push({ cmd, args, cwd: options.cwd });
      return { status: 0 };
    },
  });
  assert.equal(linuxStatus, 0);
  assert.deepEqual(
    linuxCalls.map((call) => [call.args[0], path.relative(workspace, call.cwd)]),
    [
      ["fmt", path.join("native", "computer-use-broker")],
      ["fmt", path.join("native", "linux-managed-payload")],
      ["clippy", path.join("native", "linux-managed-payload")],
    ],
  );
});
