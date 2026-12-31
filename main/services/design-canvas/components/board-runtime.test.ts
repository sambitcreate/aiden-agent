// Board runtime checks: framework + vite.config.* eligibility, workspace-confined
// upward walk (with symlinked node_modules support), Vite 5-8, React >= 18,
// Node-only engines.node check, and unpacked runner path (6a, S407, S412, M-B, m-A, m-C).

import assert from "node:assert/strict";
import { existsSync } from "node:fs";
import {
  chmod,
  mkdir,
  mkdtemp,
  readdir,
  readFile,
  rm,
  symlink,
  utimes,
  writeFile,
} from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import type { DetectedApp } from "../app-server/app-server-core.js";
import {
  checkNodeSatisfiesViteEngines,
  isViteFamilyApp,
  resolveBoardAppSupport,
  resolveBoardRunnerPath,
  resolveBoardRuntime,
} from "./board-runtime.js";
import {
  bundledRuntimeDir,
  bundledRuntimeRoot,
  cancelAllRuntimeInstalls,
  defaultRunBundledNpmCi,
  e2eDesignBoardNodeModules,
  installBundledBoardRuntime,
  isBundledRuntimeReady,
  pruneBundledBoardRuntimes,
  readBundledRunnerSpec,
} from "./board-runtime-install.js";

const REPO_RUNNER_DIR = path.resolve(process.cwd(), "resources/design-board-runner");
const REPO_NODE_MODULES = path.resolve(process.cwd(), "node_modules");

async function tempDir(prefix: string): Promise<string> {
  return mkdtemp(path.join(os.tmpdir(), prefix));
}

function appStub(overrides: Partial<DetectedApp> = {}): DetectedApp {
  return {
    root: ".",
    kind: "web",
    reason: "ok",
    installRoot: ".",
    framework: "vite",
    script: "dev",
    scripts: ["dev"],
    usesReact: true,
    installed: true,
    packageManager: {
      name: "npm",
      source: "lockfile",
      lockfile: "package-lock.json",
      lockfileLevelsUp: 0,
    },
    ...overrides,
  };
}

test("isViteFamilyApp requires Vite-family framework + vite.config.* (or mock: true) + usesReact (M4, m-A)", async (t) => {
  const ws = await tempDir("aiden-br-elig-");
  t.after(async () => {
    await rm(ws, { recursive: true, force: true });
  });

  // Without vite.config.*, even remix / tanstack-start / vite are refused (classic remix / vinxi start)
  assert.equal(await isViteFamilyApp(ws, appStub({ framework: "remix" })), "not-supported");
  assert.equal(
    await isViteFamilyApp(ws, appStub({ framework: "tanstack-start" })),
    "not-supported",
  );
  assert.equal(await isViteFamilyApp(ws, appStub({ framework: "remix-3" })), "not-supported");
  assert.equal(await isViteFamilyApp(ws, appStub({ framework: "next" })), "not-supported");
  assert.equal(
    await isViteFamilyApp(ws, appStub({ framework: "create-react-app" })),
    "not-supported",
  );
  assert.equal(await isViteFamilyApp(ws, appStub({ framework: "gatsby" })), "not-supported");
  // Non-React app returns not-react
  assert.equal(await isViteFamilyApp(ws, appStub({ usesReact: false })), "not-react");
  // 3d mock app is eligible
  assert.equal(await isViteFamilyApp(ws, appStub({ mock: true })), "ok");

  // With vite.config.ts present, eligible frameworks pass while next/remix-3 stay refused
  await writeFile(path.join(ws, "vite.config.ts"), "export default {};\n");
  for (const fw of [
    "vite",
    "tanstack-router",
    "react-router",
    "remix",
    "tanstack-start",
  ] as const) {
    assert.equal(await isViteFamilyApp(ws, appStub({ framework: fw })), "ok", fw);
  }
  assert.equal(await isViteFamilyApp(ws, appStub({ framework: "next" })), "not-supported");
  assert.equal(await isViteFamilyApp(ws, appStub({ framework: "remix-3" })), "not-supported");
});

test("resolves vite & react upward stopping at workspaceReal; accepts symlinked node_modules inside workspace; refuses hoisted above workspace (M-B, S407)", async (t) => {
  const parent = await tempDir("aiden-br-hoist-");
  const external = await tempDir("aiden-br-ext-");
  t.after(async () => {
    await rm(parent, { recursive: true, force: true });
    await rm(external, { recursive: true, force: true });
  });

  const makePkgs = async (
    nmDir: string,
    viteVer = "8.3.5",
    reactVer = "19.2.7",
    enginesNode = "^20.19.0 || >=22.12.0",
  ) => {
    await mkdir(path.join(nmDir, "vite", "dist", "node"), { recursive: true });
    await mkdir(path.join(nmDir, "react"), { recursive: true });
    await writeFile(
      path.join(nmDir, "vite", "package.json"),
      JSON.stringify({
        name: "vite",
        version: viteVer,
        main: "dist/node/index.js",
        engines: { node: enginesNode },
      }),
    );
    await writeFile(path.join(nmDir, "vite", "dist", "node", "index.js"), "export {};\n");
    await writeFile(
      path.join(nmDir, "react", "package.json"),
      JSON.stringify({ name: "react", version: reactVer }),
    );
  };

  // Hoisted ONLY above workspace -> refused with not-installed + open-repo-root hint
  await makePkgs(path.join(parent, "node_modules"));
  const ws = path.join(parent, "apps", "web");
  await mkdir(ws, { recursive: true });
  await writeFile(path.join(ws, "vite.config.ts"), "export default {};\n");

  const nodeDeps = {
    resolveNode: async () => ({
      ok: true as const,
      node: "/usr/local/bin/node",
      version: "22.23.4",
    }),
  };

  const aboveRes = await resolveBoardRuntime(ws, appStub({ root: "." }), nodeDeps);
  assert.deepEqual(aboveRes, { ok: false, problem: "not-installed", hint: "open-repo-root" });

  // Symlinked node_modules INSIDE workspace pointing to external dir (E2E/pnpm) -> accepted!
  await makePkgs(path.join(external, "nm"));
  await symlink(path.join(external, "nm"), path.join(ws, "node_modules"));
  const linkRes = await resolveBoardRuntime(ws, appStub({ root: "." }), nodeDeps);
  assert.equal(linkRes.ok, true);
  if (linkRes.ok) {
    assert.equal(linkRes.viteMajor, 8);
    assert.equal(linkRes.reactMajor, 19);
    assert.equal(linkRes.node, "/usr/local/bin/node");
  }
});

test("enforces Vite 5-8, React >= 18, and Node engines.node without requiring a package manager (M4, M10, m-C)", async (t) => {
  const ws = await tempDir("aiden-br-ver-");
  t.after(async () => {
    await rm(ws, { recursive: true, force: true });
  });
  await writeFile(path.join(ws, "vite.config.ts"), "export default {};\n");
  await mkdir(path.join(ws, "node_modules", "vite", "dist", "node"), { recursive: true });
  await mkdir(path.join(ws, "node_modules", "react"), { recursive: true });
  await writeFile(
    path.join(ws, "node_modules", "vite", "dist", "node", "index.js"),
    "export {};\n",
  );

  const writeVers = async (
    viteVer: string,
    reactVer: string,
    enginesNode = "^20.19.0 || >=22.12.0",
  ) => {
    await writeFile(
      path.join(ws, "node_modules", "vite", "package.json"),
      JSON.stringify({
        name: "vite",
        version: viteVer,
        main: "dist/node/index.js",
        engines: { node: enginesNode },
      }),
    );
    await writeFile(
      path.join(ws, "node_modules", "react", "package.json"),
      JSON.stringify({ name: "react", version: reactVer }),
    );
  };

  const okNode = {
    resolveNode: async () => ({ ok: true as const, node: "/bin/node", version: "22.23.4" }),
  };
  // Even with a missing/conflicting package manager, board runtime uses Node alone (m-C)
  const pnpmApp = appStub({
    packageManager: { name: null, source: "none", lockfileLevelsUp: 0, conflict: ["npm", "pnpm"] },
  });

  await writeVers("4.5.3", "19.2.7");
  assert.deepEqual(await resolveBoardRuntime(ws, pnpmApp, okNode), {
    ok: false,
    problem: "board-vite-unsupported",
    found: "4.5.3",
  });

  await writeVers("9.0.0", "19.2.7");
  assert.deepEqual(await resolveBoardRuntime(ws, pnpmApp, okNode), {
    ok: false,
    problem: "board-vite-unsupported",
    found: "9.0.0",
  });

  await writeVers("8.3.5", "17.0.2");
  assert.deepEqual(await resolveBoardRuntime(ws, pnpmApp, okNode), {
    ok: false,
    problem: "board-react-unsupported",
    found: "17.0.2",
  });

  await writeVers("8.3.5", "19.2.7", "^20.19.0 || >=22.12.0");
  // Node 22.10.0 fails Vite 8's >=22.12.0 -> node-too-old
  const oldNode = {
    resolveNode: async () => ({ ok: true as const, node: "/bin/node", version: "22.10.0" }),
  };
  assert.deepEqual(await resolveBoardRuntime(ws, pnpmApp, oldNode), {
    ok: false,
    problem: "node-too-old",
    required: "^20.19.0 || >=22.12.0",
    found: "22.10.0",
  });

  // Missing node -> node-missing
  const noNode = {
    resolveNode: async () => ({ ok: false as const, problem: "node-missing" as const }),
  };
  assert.deepEqual(await resolveBoardRuntime(ws, pnpmApp, noNode), {
    ok: false,
    problem: "node-missing",
  });

  // Valid Vite 5..8 + React 18+ + Node 22.23.4 passes even on conflicting/pnpm workspace
  for (const v of ["5.4.19", "6.3.5", "7.0.6", "8.3.5"]) {
    await writeVers(v, "18.3.1");
    const ok = await resolveBoardRuntime(ws, pnpmApp, okNode);
    assert.equal(ok.ok, true, v);
  }

  assert.equal(checkNodeSatisfiesViteEngines("22.12.0", "^20.19.0 || >=22.12.0"), true);
  assert.equal(checkNodeSatisfiesViteEngines("22.11.9", "^20.19.0 || >=22.12.0"), false);
  assert.equal(checkNodeSatisfiesViteEngines("22.0.0", "^18.0.0 || >=20.0.0"), true);
});

test("resolveBoardRunnerPath picks app.asar.unpacked when packaged and build/main when unpackaged", () => {
  assert.equal(
    resolveBoardRunnerPath({
      isPackaged: true,
      resourcesPath: "/Applications/Aiden.app/Contents/Resources",
      appPath: "/ignored",
    }),
    path.join(
      "/Applications/Aiden.app/Contents/Resources",
      "app.asar.unpacked",
      "build",
      "main",
      "design-board-runner.mjs",
    ),
  );
  assert.equal(
    resolveBoardRunnerPath({ isPackaged: false, resourcesPath: "/ignored", appPath: "/repo" }),
    path.join("/repo", "build", "main", "design-board-runner.mjs"),
  );
});

test("Main m1: AIDEN_E2E_DESIGN_NODE_MISSING is honored unpackaged and ignored when isPackaged: true", async (t) => {
  const ws = await tempDir("aiden-br-pkg-");
  t.after(async () => {
    await rm(ws, { recursive: true, force: true });
  });
  await writeFile(path.join(ws, "vite.config.ts"), "export default {};\n");
  await mkdir(path.join(ws, "node_modules", "vite", "dist", "node"), { recursive: true });
  await mkdir(path.join(ws, "node_modules", "react"), { recursive: true });
  await writeFile(
    path.join(ws, "node_modules", "vite", "package.json"),
    JSON.stringify({
      name: "vite",
      version: "8.3.5",
      main: "dist/node/index.js",
      engines: { node: ">=20.0.0" },
    }),
  );
  await writeFile(
    path.join(ws, "node_modules", "vite", "dist", "node", "index.js"),
    "export {};\n",
  );
  await writeFile(
    path.join(ws, "node_modules", "react", "package.json"),
    JSON.stringify({ name: "react", version: "19.2.7" }),
  );

  const envWithHook = { ...process.env, AIDEN_E2E_DESIGN_NODE_MISSING: "1" };
  const unpackaged = await resolveBoardRuntime(ws, appStub(), {
    runtime: { isPackaged: false, env: envWithHook },
  });
  assert.deepEqual(unpackaged, { ok: false, problem: "node-missing" });

  const packaged = await resolveBoardRuntime(ws, appStub(), {
    runtime: { isPackaged: true, env: envWithHook },
  });
  assert.equal(packaged.ok, true, "packaged build must ignore AIDEN_E2E_DESIGN_NODE_MISSING");
});

test("6b resolveBoardAppSupport & resolveBoardRuntime support Next.js with confined react/react-dom, lockfile engines.node, and npm checks", async (t) => {
  const root = await tempDir("aiden-br-next-");
  t.after(async () => {
    await rm(root, { recursive: true, force: true });
  });
  const ws = path.join(root, "ws");
  const userData = path.join(root, "userData");
  await mkdir(ws, { recursive: true });
  await mkdir(userData, { recursive: true });

  assert.equal(await resolveBoardAppSupport(ws, appStub({ framework: "next" })), "bundled-vite");
  assert.equal(
    await resolveBoardAppSupport(ws, appStub({ framework: "create-react-app" })),
    "not-supported",
  );
  assert.equal(await resolveBoardAppSupport(ws, appStub({ framework: "gatsby" })), "not-supported");
  assert.equal(
    await resolveBoardAppSupport(ws, appStub({ framework: "remix-3" })),
    "not-supported",
  );
  assert.equal(
    await resolveBoardAppSupport(ws, appStub({ framework: "next", usesReact: false })),
    "not-react",
  );

  const missing = await resolveBoardRuntime(ws, appStub({ framework: "next" }), {
    userDataDir: userData,
    runnerDir: REPO_RUNNER_DIR,
    resolveNode: async () => ({ ok: true, node: process.execPath, version: "22.23.4" }),
  });
  assert.deepEqual(missing, { ok: false, problem: "not-installed" });

  await mkdir(path.join(ws, "node_modules", "react"), { recursive: true });
  await mkdir(path.join(ws, "node_modules", "react-dom"), { recursive: true });
  await writeFile(
    path.join(ws, "node_modules", "react", "package.json"),
    JSON.stringify({ name: "react", version: "17.0.2" }),
  );
  await writeFile(
    path.join(ws, "node_modules", "react-dom", "package.json"),
    JSON.stringify({ name: "react-dom", version: "17.0.2" }),
  );
  const oldReact = await resolveBoardRuntime(ws, appStub({ framework: "next" }), {
    userDataDir: userData,
    runnerDir: REPO_RUNNER_DIR,
    resolveNode: async () => ({ ok: true, node: process.execPath, version: "22.23.4" }),
  });
  assert.deepEqual(oldReact, { ok: false, problem: "board-react-unsupported", found: "17.0.2" });

  await writeFile(
    path.join(ws, "node_modules", "react", "package.json"),
    JSON.stringify({ name: "react", version: "19.0.0" }),
  );
  await writeFile(
    path.join(ws, "node_modules", "react-dom", "package.json"),
    JSON.stringify({ name: "react-dom", version: "19.0.0" }),
  );
  const oldNode = await resolveBoardRuntime(ws, appStub({ framework: "next" }), {
    userDataDir: userData,
    runnerDir: REPO_RUNNER_DIR,
    resolveNode: async () => ({ ok: true, node: process.execPath, version: "22.10.0" }),
  });
  assert.equal(oldNode.ok, false);
  if (!oldNode.ok) assert.equal(oldNode.problem, "node-too-old");

  const noNpm = await resolveBoardRuntime(ws, appStub({ framework: "next" }), {
    userDataDir: userData,
    runnerDir: REPO_RUNNER_DIR,
    runtime: { isPackaged: false, env: {} },
    resolveNode: async () => ({ ok: true, node: process.execPath, version: "22.23.4" }),
    resolveNpm: async () => null,
  });
  assert.deepEqual(noNpm, { ok: false, problem: "manager-missing", manager: "npm" });

  const ready = await resolveBoardRuntime(ws, appStub({ framework: "next" }), {
    userDataDir: userData,
    runnerDir: REPO_RUNNER_DIR,
    runtime: { isPackaged: false, env: {} },
    resolveNode: async () => ({ ok: true, node: process.execPath, version: "22.23.4" }),
    resolveNpm: async () => "/usr/local/bin/npm",
  });
  assert.equal(ready.ok, true);
  if (ready.ok && ready.runtime === "bundled-vite") {
    assert.equal(ready.needsInstall, true);
    assert.equal(ready.npm, "/usr/local/bin/npm");
    assert.equal(ready.spec.viteVersion, "8.3.5");
  } else {
    assert.fail("expected bundled-vite ready result");
  }
});

test("6b M3 & m10: e2eDesignBoardNodeModules ignored when packaged; isBundledRuntimeReady rejects symlinked node_modules, e2e stamps, and version mismatch when packaged", async (t) => {
  const root = await tempDir("aiden-br-m3-");
  t.after(async () => {
    await rm(root, { recursive: true, force: true });
  });
  const spec = await readBundledRunnerSpec(REPO_RUNNER_DIR);
  assert.equal(spec.viteVersion, "8.3.5");
  assert.equal(spec.pluginReactVersion, "6.0.3");
  assert.ok(spec.enginesNode && spec.enginesNode.includes("22.12.0"));

  assert.equal(
    e2eDesignBoardNodeModules({
      isPackaged: true,
      env: { AIDEN_E2E_DESIGN_BOARD_NODE_MODULES: REPO_NODE_MODULES },
    }),
    undefined,
  );
  assert.equal(
    e2eDesignBoardNodeModules({
      isPackaged: false,
      env: { AIDEN_E2E_DESIGN_BOARD_NODE_MODULES: REPO_NODE_MODULES },
    }),
    REPO_NODE_MODULES,
  );

  const userData = path.join(root, "userData");
  const e2eRes = await installBundledBoardRuntime({
    userDataDir: userData,
    spec,
    isPackaged: false,
    env: {},
    e2eNodeModules: REPO_NODE_MODULES,
  });
  assert.equal(e2eRes.ok, true);
  if (e2eRes.ok) {
    assert.equal(e2eRes.runtimeDir, bundledRuntimeDir(userData, spec.lockHash, { e2e: true }));
    const unpackagedCheck = await isBundledRuntimeReady(e2eRes.runtimeDir, spec, {
      isPackaged: false,
    });
    assert.equal(unpackagedCheck.ready, true);
    const packagedCheck = await isBundledRuntimeReady(e2eRes.runtimeDir, spec, {
      isPackaged: true,
    });
    assert.equal(
      packagedCheck.ready,
      false,
      "packaged build must refuse e2e stamp & symlinked node_modules",
    );
  }

  const realRt = bundledRuntimeDir(userData, spec.lockHash);
  await mkdir(path.join(realRt, "node_modules", "vite", "dist", "node"), { recursive: true });
  await mkdir(path.join(realRt, "node_modules", "@vitejs", "plugin-react", "dist"), {
    recursive: true,
  });
  await writeFile(
    path.join(realRt, "node_modules", "vite", "dist", "node", "index.js"),
    "export {};\n",
  );
  await writeFile(
    path.join(realRt, "node_modules", "@vitejs", "plugin-react", "dist", "index.js"),
    "export default () => [];\n",
  );
  await writeFile(
    path.join(realRt, "node_modules", "vite", "package.json"),
    JSON.stringify({ name: "vite", version: spec.viteVersion, main: "dist/node/index.js" }),
  );
  await writeFile(
    path.join(realRt, "node_modules", "@vitejs", "plugin-react", "package.json"),
    JSON.stringify({
      name: "@vitejs/plugin-react",
      version: spec.pluginReactVersion,
      main: "dist/index.js",
    }),
  );
  await writeFile(
    path.join(realRt, ".aiden-runtime-complete.json"),
    JSON.stringify({ version: 1, lockHash: spec.lockHash, source: "npm" }),
  );
  assert.equal((await isBundledRuntimeReady(realRt, spec, { isPackaged: true })).ready, true);

  await writeFile(
    path.join(realRt, "node_modules", "vite", "package.json"),
    JSON.stringify({ name: "vite", version: "7.0.0", main: "dist/node/index.js" }),
  );
  assert.equal((await isBundledRuntimeReady(realRt, spec, { isPackaged: true })).ready, false);
});

test("6b M4 & m-r2-3: shared install isolates waiter abort, kills child when all waiters abort, and starts fresh after failure", async (t) => {
  const root = await tempDir("aiden-br-m4-");
  t.after(async () => {
    cancelAllRuntimeInstalls();
    await rm(root, { recursive: true, force: true });
  });
  const spec = await readBundledRunnerSpec(REPO_RUNNER_DIR);

  const materializeFakePackages = async (cwd: string) => {
    await mkdir(path.join(cwd, "node_modules", "vite", "dist", "node"), { recursive: true });
    await mkdir(path.join(cwd, "node_modules", "@vitejs", "plugin-react", "dist"), {
      recursive: true,
    });
    await writeFile(
      path.join(cwd, "node_modules", "vite", "dist", "node", "index.js"),
      "export {};\n",
    );
    await writeFile(
      path.join(cwd, "node_modules", "@vitejs", "plugin-react", "dist", "index.js"),
      "export default () => [];\n",
    );
    await writeFile(
      path.join(cwd, "node_modules", "vite", "package.json"),
      JSON.stringify({ name: "vite", version: spec.viteVersion, main: "dist/node/index.js" }),
    );
    await writeFile(
      path.join(cwd, "node_modules", "@vitejs", "plugin-react", "package.json"),
      JSON.stringify({
        name: "@vitejs/plugin-react",
        version: spec.pluginReactVersion,
        main: "dist/index.js",
      }),
    );
  };

  const userData1 = path.join(root, "ud1");
  let runnerCalls = 0;
  let releaseInstall!: () => void;
  const installGate = new Promise<void>((r) => {
    releaseInstall = r;
  });
  let enteredRunner!: () => void;
  const runnerEntered = new Promise<void>((r) => {
    enteredRunner = r;
  });

  const c1 = new AbortController();
  const c2 = new AbortController();
  const mockRunner = async ({ cwd, signal }: { cwd: string; signal: AbortSignal }) => {
    runnerCalls += 1;
    enteredRunner();
    await installGate;
    if (signal.aborted) return { ok: false as const, problem: "interrupted" as const };
    await materializeFakePackages(cwd);
    return { ok: true as const };
  };

  const p1 = installBundledBoardRuntime({
    userDataDir: userData1,
    spec,
    isPackaged: true,
    npm: "/usr/local/bin/npm",
    env: {},
    signal: c1.signal,
    runNpmCi: mockRunner,
  });
  const p2 = installBundledBoardRuntime({
    userDataDir: userData1,
    spec,
    isPackaged: true,
    npm: "/usr/local/bin/npm",
    env: {},
    signal: c2.signal,
    runNpmCi: mockRunner,
  });

  await runnerEntered;
  c1.abort();
  const r1 = await p1;
  assert.deepEqual(r1, { ok: false, problem: "interrupted" });
  releaseInstall();
  const r2 = await p2;
  assert.equal(r2.ok, true, "second waiter still succeeds after first waiter aborts");
  assert.equal(runnerCalls, 1, "both waiters shared a single install run");

  const userData2 = path.join(root, "ud2");
  let abortedObserved = false;
  let startedAttempt2!: () => void;
  const attempt2Started = new Promise<void>((r) => {
    startedAttempt2 = r;
  });
  let attempt2TempDir = "";
  let markAttempt2Settled!: () => void;
  const attempt2Settled = new Promise<void>((r) => {
    markAttempt2Settled = r;
  });
  const cAll = new AbortController();
  const pAll = installBundledBoardRuntime({
    userDataDir: userData2,
    spec,
    isPackaged: true,
    npm: "/usr/local/bin/npm",
    env: {},
    signal: cAll.signal,
    onSettledForTest: markAttempt2Settled,
    runNpmCi: ({ cwd, signal }) =>
      new Promise((resolve) => {
        attempt2TempDir = cwd;
        startedAttempt2();
        signal.addEventListener("abort", () => {
          abortedObserved = true;
          resolve({ ok: false, problem: "interrupted" });
        });
      }),
  });
  await attempt2Started;
  cAll.abort();
  assert.deepEqual(await pAll, { ok: false, problem: "interrupted" });
  assert.equal(abortedObserved, true, "underlying install aborted when last waiter left");
  await attempt2Settled;
  assert.equal(existsSync(attempt2TempDir), false, "aborted temp dir cleaned up deterministically");

  // m-r2-3: retry after failure starts a fresh install instead of joining the failed promise
  const failThenPassUd = path.join(root, "ud3");
  let callCount = 0;
  const firstFail = await installBundledBoardRuntime({
    userDataDir: failThenPassUd,
    spec,
    isPackaged: true,
    npm: "/usr/local/bin/npm",
    env: {},
    runNpmCi: async () => {
      callCount += 1;
      return { ok: false, problem: "install-failed", exitCode: 1, tail: "transient error" };
    },
  });
  assert.equal(firstFail.ok, false);
  const secondPass = await installBundledBoardRuntime({
    userDataDir: failThenPassUd,
    spec,
    isPackaged: true,
    npm: "/usr/local/bin/npm",
    env: {},
    runNpmCi: async ({ cwd }) => {
      callCount += 1;
      await materializeFakePackages(cwd);
      return { ok: true };
    },
  });
  assert.equal(secondPass.ok, true);
  assert.equal(callCount, 2, "retry after failure launches a fresh install");
});

test("6b M5, n-r2-2, n-r2-4: safe no-follow pruning preserves symlink sentinels, inUseHashes, live-PID tmp, fresh unstamped dirs; refuses symlinked root", async (t) => {
  const root = await tempDir("aiden-br-m5-");
  t.after(async () => {
    await rm(root, { recursive: true, force: true });
  });
  const spec = await readBundledRunnerSpec(REPO_RUNNER_DIR);

  const udSymlink = path.join(root, "ud-symlink");
  const outsideTarget = path.join(root, "outside-target");
  await mkdir(udSymlink, { recursive: true });
  await mkdir(outsideTarget, { recursive: true });
  await symlink(outsideTarget, bundledRuntimeRoot(udSymlink));
  const symRes = await installBundledBoardRuntime({
    userDataDir: udSymlink,
    spec,
    isPackaged: false,
    env: {},
    e2eNodeModules: REPO_NODE_MODULES,
  });
  assert.equal(symRes.ok, false);
  if (!symRes.ok) assert.equal(symRes.problem, "install-failed");

  const udPrune = path.join(root, "ud-prune");
  const rtRoot = bundledRuntimeRoot(udPrune);
  const sentinelDir = path.join(root, "sentinel-node-modules");
  const sentinelFile = path.join(sentinelDir, "keep-me.txt");
  await mkdir(sentinelDir, { recursive: true });
  await writeFile(sentinelFile, "DO_NOT_DELETE\n");
  await mkdir(rtRoot, { recursive: true });

  const oldHash = "1111111111111111";
  const inUseHash = "2222222222222222";
  const oldE2eDir = path.join(rtRoot, `${oldHash}-e2e`);
  const inUseDir = path.join(rtRoot, inUseHash);
  const deadTmpDir = path.join(
    rtRoot,
    `.tmp-${oldHash}-999999-11111111-2222-3333-4444-555555555555`,
  );
  const liveTmpDir = path.join(
    rtRoot,
    `.tmp-${oldHash}-${process.pid}-11111111-2222-3333-4444-666666666666`,
  );
  const oldStaleDir = path.join(rtRoot, `.tmp-stale-11111111-2222-3333-4444-777777777777`);
  const oldPruneDir = path.join(rtRoot, `.tmp-prune-11111111-2222-3333-4444-888888888888`);
  const customKeep = path.join(rtRoot, "unrelated-user-folder");

  await mkdir(oldE2eDir, { recursive: true });
  await symlink(sentinelDir, path.join(oldE2eDir, "node_modules"));
  await mkdir(inUseDir, { recursive: true });
  await mkdir(deadTmpDir, { recursive: true });
  await mkdir(liveTmpDir, { recursive: true });
  await mkdir(oldStaleDir, { recursive: true });
  await mkdir(oldPruneDir, { recursive: true });
  await mkdir(customKeep, { recursive: true });

  const twoHoursAgo = new Date(Date.now() - 2 * 60 * 60_000);
  for (const d of [deadTmpDir, liveTmpDir, oldStaleDir, oldPruneDir]) {
    await utimes(d, twoHoursAgo, twoHoursAgo);
  }

  const installed = await installBundledBoardRuntime({
    userDataDir: udPrune,
    spec,
    isPackaged: false,
    env: {},
    e2eNodeModules: REPO_NODE_MODULES,
    getInUseHashes: () => new Set([inUseHash]),
    awaitPruneForTest: true,
  });
  assert.equal(installed.ok, true);

  assert.equal(existsSync(oldE2eDir), false, "superseded old runtime dir pruned");
  assert.equal(
    existsSync(sentinelFile),
    true,
    "sentinel file behind symlinked node_modules MUST survive intact",
  );
  assert.equal(existsSync(inUseDir), true, "inUseHash runtime dir preserved");
  assert.equal(existsSync(deadTmpDir), false, "old dead-PID .tmp-* pruned");
  assert.equal(existsSync(liveTmpDir), true, "live-PID .tmp-* preserved");
  assert.equal(existsSync(oldStaleDir), false, "old .tmp-stale-* pruned (n-r2-2)");
  assert.equal(existsSync(oldPruneDir), false, "old .tmp-prune-* pruned (n-r2-2)");
  assert.equal(existsSync(customKeep), true, "unmatched folder name never touched");

  const udFresh = path.join(root, "ud-fresh");
  const freshFinal = bundledRuntimeDir(udFresh, spec.lockHash, { e2e: true });
  await mkdir(freshFinal, { recursive: true });
  await writeFile(path.join(freshFinal, "in-progress.txt"), "busy");
  const collision = await installBundledBoardRuntime({
    userDataDir: udFresh,
    spec,
    isPackaged: false,
    env: {},
    e2eNodeModules: REPO_NODE_MODULES,
  });
  assert.equal(collision.ok, false, "fresh unstamped finalDir must not be clobbered");
  assert.equal(existsSync(path.join(freshFinal, "in-progress.txt")), true);
  const remaining = await readdir(bundledRuntimeRoot(udFresh));
  assert.equal(
    remaining.some((n) => n.startsWith(".tmp-")),
    false,
  );

  await symlink(sentinelDir, path.join(rtRoot, "3333333333333333"));
  await pruneBundledBoardRuntimes({ userDataDir: udPrune, keepDirName: `${spec.lockHash}-e2e` });
  assert.equal(existsSync(sentinelFile), true);
});

test(
  "6b (m3): defaultRunBundledNpmCi kills detached process group on abort, maps timeout, and captures exitCode + output tail",
  { skip: process.platform === "win32" },
  async (t) => {
    const root = await tempDir("aiden-npm-runner-");
    t.after(() => rm(root, { recursive: true, force: true }));

    const isPidAlive = (pid: number): boolean => {
      try {
        process.kill(pid, 0);
        return true;
      } catch (error) {
        return (error as NodeJS.ErrnoException).code === "EPERM";
      }
    };

    const waitForFile = async (file: string, timeoutMs = 5_000): Promise<string> => {
      const deadline = Date.now() + timeoutMs;
      while (Date.now() < deadline) {
        try {
          const text = (await readFile(file, "utf8")).trim();
          if (text.includes(" ")) return text;
        } catch {
          // wait
        }
        await new Promise((r) => setTimeout(r, 20));
      }
      throw new Error(`Timed out waiting for ${file}`);
    };

    const waitUntilDead = async (pid: number, timeoutMs = 5_000): Promise<void> => {
      const deadline = Date.now() + timeoutMs;
      while (Date.now() < deadline) {
        if (!isPidAlive(pid)) return;
        await new Promise((r) => setTimeout(r, 20));
      }
      assert.equal(isPidAlive(pid), false, `expected PID ${pid} to be terminated`);
    };

    // 1) Abort kills detached parent + background grandchild process group and returns interrupted.
    const pidFile = path.join(root, "pids.txt");
    const hangNpm = path.join(root, "fake-npm-hang.sh");
    await writeFile(
      hangNpm,
      `#!/bin/sh\nsleep 60 &\nchild=$!\nprintf "%s %s\\n" "$$" "$child" > "${pidFile}"\nwait "$child"\n`,
      "utf8",
    );
    await chmod(hangNpm, 0o755);

    const ac = new AbortController();
    const runAbort = defaultRunBundledNpmCi({
      npm: hangNpm,
      cwd: root,
      env: process.env,
      signal: ac.signal,
      timeoutMs: 30_000,
    });
    const [parentPidStr, childPidStr] = (await waitForFile(pidFile)).split(/\s+/u);
    const parentPid = Number(parentPidStr);
    const childPid = Number(childPidStr);
    assert.ok(parentPid > 0 && childPid > 0, "recorded parent and grandchild PIDs");
    assert.equal(isPidAlive(childPid), true, "grandchild running before abort");
    ac.abort();
    const abortRes = await runAbort;
    assert.deepEqual(abortRes, { ok: false, problem: "interrupted" });
    await waitUntilDead(parentPid);
    await waitUntilDead(childPid);

    // 2) Short timeout yields install-timeout and terminates the process group.
    const pidFileTimeout = path.join(root, "pids-timeout.txt");
    const slowNpm = path.join(root, "fake-npm-slow.sh");
    await writeFile(
      slowNpm,
      `#!/bin/sh\nsleep 60 &\nchild=$!\nprintf "%s %s\\n" "$$" "$child" > "${pidFileTimeout}"\nwait "$child"\n`,
      "utf8",
    );
    await chmod(slowNpm, 0o755);
    const timeoutRes = await defaultRunBundledNpmCi({
      npm: slowNpm,
      cwd: root,
      env: process.env,
      signal: new AbortController().signal,
      timeoutMs: 150,
    });
    assert.deepEqual(timeoutRes, { ok: false, problem: "install-timeout" });
    if (existsSync(pidFileTimeout)) {
      const parts = (await readFile(pidFileTimeout, "utf8")).trim().split(/\s+/u);
      for (const p of parts) {
        const num = Number(p);
        if (num > 0) await waitUntilDead(num);
      }
    }

    // 3) Non-zero exit returns install-failed with exact exitCode and bounded output tail.
    const failNpm = path.join(root, "fake-npm-fail.sh");
    await writeFile(failNpm, "#!/bin/sh\necho oops-from-fake-npm >&2\nexit 3\n", "utf8");
    await chmod(failNpm, 0o755);
    const failRes = await defaultRunBundledNpmCi({
      npm: failNpm,
      cwd: root,
      env: process.env,
      signal: new AbortController().signal,
      timeoutMs: 10_000,
    });
    assert.equal(failRes.ok, false);
    if (!failRes.ok && failRes.problem === "install-failed") {
      assert.equal(failRes.exitCode, 3);
      assert.match(failRes.tail, /oops-from-fake-npm/u);
    } else {
      assert.fail(`expected install-failed, got ${JSON.stringify(failRes)}`);
    }
  },
);
