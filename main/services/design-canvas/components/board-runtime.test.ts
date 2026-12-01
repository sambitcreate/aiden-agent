// Board runtime checks: framework + vite.config.* eligibility, workspace-confined
// upward walk (with symlinked node_modules support), Vite 5-8, React >= 18,
// Node-only engines.node check, and unpacked runner path (6a, S407, S412, M-B, m-A, m-C).

import assert from "node:assert/strict";
import { mkdir, mkdtemp, rm, symlink, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import type { DetectedApp } from "../app-server/app-server-core.js";
import {
  checkNodeSatisfiesViteEngines,
  isViteFamilyApp,
  resolveBoardRunnerPath,
  resolveBoardRuntime,
} from "./board-runtime.js";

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
    packageManager: { name: "npm", source: "lockfile", lockfile: "package-lock.json", lockfileLevelsUp: 0 },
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
  assert.equal(await isViteFamilyApp(ws, appStub({ framework: "tanstack-start" })), "not-supported");
  assert.equal(await isViteFamilyApp(ws, appStub({ framework: "remix-3" })), "not-supported");
  assert.equal(await isViteFamilyApp(ws, appStub({ framework: "next" })), "not-supported");
  assert.equal(await isViteFamilyApp(ws, appStub({ framework: "create-react-app" })), "not-supported");
  assert.equal(await isViteFamilyApp(ws, appStub({ framework: "gatsby" })), "not-supported");
  // Non-React app returns not-react
  assert.equal(await isViteFamilyApp(ws, appStub({ usesReact: false })), "not-react");
  // 3d mock app is eligible
  assert.equal(await isViteFamilyApp(ws, appStub({ mock: true })), "ok");

  // With vite.config.ts present, eligible frameworks pass while next/remix-3 stay refused
  await writeFile(path.join(ws, "vite.config.ts"), "export default {};\n");
  for (const fw of ["vite", "tanstack-router", "react-router", "remix", "tanstack-start"] as const) {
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

  const makePkgs = async (nmDir: string, viteVer = "8.3.5", reactVer = "19.2.7", enginesNode = "^20.19.0 || >=22.12.0") => {
    await mkdir(path.join(nmDir, "vite", "dist", "node"), { recursive: true });
    await mkdir(path.join(nmDir, "react"), { recursive: true });
    await writeFile(
      path.join(nmDir, "vite", "package.json"),
      JSON.stringify({ name: "vite", version: viteVer, main: "dist/node/index.js", engines: { node: enginesNode } }),
    );
    await writeFile(path.join(nmDir, "vite", "dist", "node", "index.js"), "export {};\n");
    await writeFile(path.join(nmDir, "react", "package.json"), JSON.stringify({ name: "react", version: reactVer }));
  };

  // Hoisted ONLY above workspace -> refused with not-installed + open-repo-root hint
  await makePkgs(path.join(parent, "node_modules"));
  const ws = path.join(parent, "apps", "web");
  await mkdir(ws, { recursive: true });
  await writeFile(path.join(ws, "vite.config.ts"), "export default {};\n");

  const nodeDeps = {
    resolveNode: async () => ({ ok: true as const, node: "/usr/local/bin/node", version: "22.23.4" }),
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
  await writeFile(path.join(ws, "node_modules", "vite", "dist", "node", "index.js"), "export {};\n");

  const writeVers = async (viteVer: string, reactVer: string, enginesNode = "^20.19.0 || >=22.12.0") => {
    await writeFile(
      path.join(ws, "node_modules", "vite", "package.json"),
      JSON.stringify({ name: "vite", version: viteVer, main: "dist/node/index.js", engines: { node: enginesNode } }),
    );
    await writeFile(path.join(ws, "node_modules", "react", "package.json"), JSON.stringify({ name: "react", version: reactVer }));
  };

  const okNode = { resolveNode: async () => ({ ok: true as const, node: "/bin/node", version: "22.23.4" }) };
  // Even with a missing/conflicting package manager, board runtime uses Node alone (m-C)
  const pnpmApp = appStub({
    packageManager: { name: null, source: "none", lockfileLevelsUp: 0, conflict: ["npm", "pnpm"] },
  });

  await writeVers("4.5.3", "19.2.7");
  assert.deepEqual(await resolveBoardRuntime(ws, pnpmApp, okNode), { ok: false, problem: "board-vite-unsupported", found: "4.5.3" });

  await writeVers("9.0.0", "19.2.7");
  assert.deepEqual(await resolveBoardRuntime(ws, pnpmApp, okNode), { ok: false, problem: "board-vite-unsupported", found: "9.0.0" });

  await writeVers("8.3.5", "17.0.2");
  assert.deepEqual(await resolveBoardRuntime(ws, pnpmApp, okNode), { ok: false, problem: "board-react-unsupported", found: "17.0.2" });

  await writeVers("8.3.5", "19.2.7", "^20.19.0 || >=22.12.0");
  // Node 22.10.0 fails Vite 8's >=22.12.0 -> node-too-old
  const oldNode = { resolveNode: async () => ({ ok: true as const, node: "/bin/node", version: "22.10.0" }) };
  assert.deepEqual(await resolveBoardRuntime(ws, pnpmApp, oldNode), {
    ok: false,
    problem: "node-too-old",
    required: "^20.19.0 || >=22.12.0",
    found: "22.10.0",
  });

  // Missing node -> node-missing
  const noNode = { resolveNode: async () => ({ ok: false as const, problem: "node-missing" as const }) };
  assert.deepEqual(await resolveBoardRuntime(ws, pnpmApp, noNode), { ok: false, problem: "node-missing" });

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
    resolveBoardRunnerPath({ isPackaged: true, resourcesPath: "/Applications/Aiden.app/Contents/Resources", appPath: "/ignored" }),
    path.join("/Applications/Aiden.app/Contents/Resources", "app.asar.unpacked", "build", "main", "design-board-runner.mjs"),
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
    JSON.stringify({ name: "vite", version: "8.3.5", main: "dist/node/index.js", engines: { node: ">=20.0.0" } }),
  );
  await writeFile(path.join(ws, "node_modules", "vite", "dist", "node", "index.js"), "export {};\n");
  await writeFile(path.join(ws, "node_modules", "react", "package.json"), JSON.stringify({ name: "react", version: "19.2.7" }));

  const envWithHook = { ...process.env, AIDEN_E2E_DESIGN_NODE_MISSING: "1" };
  const unpackaged = await resolveBoardRuntime(ws, appStub(), { runtime: { isPackaged: false, env: envWithHook } });
  assert.deepEqual(unpackaged, { ok: false, problem: "node-missing" });

  const packaged = await resolveBoardRuntime(ws, appStub(), { runtime: { isPackaged: true, env: envWithHook } });
  assert.equal(packaged.ok, true, "packaged build must ignore AIDEN_E2E_DESIGN_NODE_MISSING");
});
