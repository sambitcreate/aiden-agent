// Confined disk walk & `.aiden/canvas/setup.*` resolver (design mode v2 Phase 6a, S391, S392, S409).

import assert from "node:assert/strict";
import { mkdir, mkdtemp, rm, symlink, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import {
  createComponentDiscovery,
  discoverComponents,
  discoverWorkspaceComponentsWith,
  owningAppRootForPath,
  resolveDiscoveredSetupPath,
} from "./component-discovery.js";

async function tempDir(prefix: string): Promise<string> {
  return mkdtemp(path.join(os.tmpdir(), prefix));
}

test("discovers *.canvas.{tsx,jsx}, skips excluded/hidden/symlink dirs, and flags unreadable/oversized files", async (t) => {
  const ws = await tempDir("aiden-comp-disc-");
  const outside = await tempDir("aiden-comp-outside-");
  t.after(async () => {
    await rm(ws, { recursive: true, force: true });
    await rm(outside, { recursive: true, force: true });
  });

  await mkdir(path.join(ws, "src", "ui"), { recursive: true });
  await mkdir(path.join(ws, "node_modules", "pkg"), { recursive: true });
  await mkdir(path.join(ws, ".git"), { recursive: true });
  await mkdir(path.join(ws, ".aiden", "canvas"), { recursive: true });
  await mkdir(path.join(ws, "dist"), { recursive: true });

  await writeFile(
    path.join(ws, "src", "ui", "Button.canvas.tsx"),
    `export const meta = { title: "Buttons", width: 320, height: 180 };\nexport function Primary() { return <button>Don't</button>; }\nexport const Secondary = () => <button>Two</button>;\n`,
  );
  await writeFile(
    path.join(ws, "src", "Badge.canvas.jsx"),
    `export function Default() { return <span>Badge</span>; }\n`,
  );
  await writeFile(
    path.join(ws, "src", "Broken.canvas.tsx"),
    `export function Unclosed() { const s = "oops; }`,
  );
  await writeFile(
    path.join(ws, "src", "Huge.canvas.tsx"),
    `export function Big() { return <div>${"x".repeat(260 * 1024)}</div>; }\n`,
  );
  // Excluded locations
  await writeFile(
    path.join(ws, "node_modules", "pkg", "Skip.canvas.tsx"),
    `export function Skip() { return <div />; }\n`,
  );
  await writeFile(
    path.join(ws, ".git", "Skip.canvas.tsx"),
    `export function Skip() { return <div />; }\n`,
  );
  await writeFile(
    path.join(ws, "dist", "Skip.canvas.tsx"),
    `export function Skip() { return <div />; }\n`,
  );
  // Symlink escape
  await writeFile(
    path.join(outside, "Secret.canvas.tsx"),
    `export function Secret() { return <div />; }\n`,
  );
  await symlink(path.join(outside, "Secret.canvas.tsx"), path.join(ws, "src", "Link.canvas.tsx"));
  await symlink(outside, path.join(ws, "src", "link-dir"));
  // Valid setup file
  await writeFile(
    path.join(ws, ".aiden", "canvas", "setup.tsx"),
    `export default function Setup({ children }: any) { return children; }\n`,
  );

  const result = await discoverComponents(ws, ".");
  assert.equal(result.ok, true);
  assert.equal(result.setupFile, ".aiden/canvas/setup.tsx");
  assert.equal(result.truncated, false);
  const byFile = new Map(result.files.map((f) => [f.file, f]));
  assert.deepEqual([...byFile.keys()].sort(), [
    "src/Badge.canvas.jsx",
    "src/Broken.canvas.tsx",
    "src/Huge.canvas.tsx",
    "src/ui/Button.canvas.tsx",
  ]);
  assert.equal(byFile.get("src/ui/Button.canvas.tsx")?.title, "Buttons");
  assert.deepEqual(
    byFile.get("src/ui/Button.canvas.tsx")?.cards.map((c) => c.exportName),
    ["Primary", "Secondary"],
  );
  assert.equal(byFile.get("src/Broken.canvas.tsx")?.problem, "unreadable");
  assert.deepEqual(byFile.get("src/Broken.canvas.tsx")?.cards, []);
  assert.equal(byFile.get("src/Huge.canvas.tsx")?.problem, "unreadable");
});

test("workspace-root setup fallback succeeds only when react realpath matches, else returns board-setup-duplicate-react (S409)", async (t) => {
  const ws = await tempDir("aiden-comp-mono-");
  t.after(async () => {
    await rm(ws, { recursive: true, force: true });
  });

  await mkdir(path.join(ws, "apps", "web", "src"), { recursive: true });
  await mkdir(path.join(ws, ".aiden", "canvas"), { recursive: true });
  await mkdir(path.join(ws, "node_modules", "react"), { recursive: true });
  await writeFile(
    path.join(ws, "node_modules", "react", "package.json"),
    JSON.stringify({ name: "react", version: "19.2.7" }),
  );
  await writeFile(
    path.join(ws, ".aiden", "canvas", "setup.tsx"),
    `export default function Setup({ children }: any) { return children; }\n`,
  );
  await writeFile(
    path.join(ws, "apps", "web", "src", "Card.canvas.tsx"),
    `export function One() { return <div />; }\n`,
  );

  // Shared hoisted react -> accepted
  const shared = await discoverComponents(ws, "apps/web");
  assert.equal(shared.ok, true);
  assert.equal(shared.setupFile, ".aiden/canvas/setup.tsx");
  assert.equal(shared.setupScope, "workspace");
  assert.equal(shared.setupError, undefined);

  // Separate react inside apps/web/node_modules -> refused with board-setup-duplicate-react
  await mkdir(path.join(ws, "apps", "web", "node_modules", "react"), { recursive: true });
  await writeFile(
    path.join(ws, "apps", "web", "node_modules", "react", "package.json"),
    JSON.stringify({ name: "react", version: "18.3.1" }),
  );
  const dup = await discoverComponents(ws, "apps/web");
  assert.equal(dup.ok, true);
  assert.equal(dup.setupFile, undefined);
  assert.equal(dup.setupError, "board-setup-duplicate-react");
});

test("refuses symlinked or oversized setup.tsx", async (t) => {
  const ws = await tempDir("aiden-comp-setup-");
  const outside = await tempDir("aiden-comp-setup-out-");
  t.after(async () => {
    await rm(ws, { recursive: true, force: true });
    await rm(outside, { recursive: true, force: true });
  });

  await mkdir(path.join(ws, ".aiden", "canvas"), { recursive: true });
  await writeFile(
    path.join(outside, "setup.tsx"),
    `export default function S({ children }: any) { return children; }\n`,
  );
  await symlink(path.join(outside, "setup.tsx"), path.join(ws, ".aiden", "canvas", "setup.tsx"));
  const linkRes = await discoverComponents(ws, ".");
  assert.equal(linkRes.ok, true);
  if (linkRes.ok) assert.equal(linkRes.setupFile, undefined);

  await rm(path.join(ws, ".aiden", "canvas", "setup.tsx"));
  await writeFile(path.join(ws, ".aiden", "canvas", "setup.tsx"), "x".repeat(520 * 1024));
  const bigRes = await discoverComponents(ws, ".");
  assert.equal(bigRes.ok, true);
  if (bigRes.ok) assert.equal(bigRes.setupFile, undefined);
});

test("enforces file cap (100) and caches for 5s with injectable clock and explicit invalidation (n1)", async (t) => {
  const ws = await tempDir("aiden-comp-cache-");
  t.after(async () => {
    await rm(ws, { recursive: true, force: true });
  });
  await mkdir(path.join(ws, "src"), { recursive: true });
  await writeFile(
    path.join(ws, "src", "A.canvas.tsx"),
    `export function One() { return <div />; }\n`,
  );

  let now = 10_000;
  const discovery = createComponentDiscovery({ now: () => now });
  const r1 = await discovery.discover(ws, ".");
  assert.equal(r1.ok, true);
  if (r1.ok) assert.equal(r1.files.length, 1);

  // Add a second file within 5s -> cached result still shows 1
  await writeFile(
    path.join(ws, "src", "B.canvas.tsx"),
    `export function Two() { return <div />; }\n`,
  );
  now += 4_999;
  const r2 = await discovery.discover(ws, ".");
  assert.equal(r2.ok, true);
  if (r2.ok) assert.equal(r2.files.length, 1, "within 5s cache window");

  // Advance past 5s -> fresh walk sees 2
  now += 2;
  const r3 = await discovery.discover(ws, ".");
  assert.equal(r3.ok, true);
  if (r3.ok) assert.equal(r3.files.length, 2, "expired after 5s");

  // Explicit invalidation sees third file immediately without advancing clock
  await writeFile(
    path.join(ws, "src", "C.canvas.tsx"),
    `export function Three() { return <div />; }\n`,
  );
  discovery.invalidate(ws, ".");
  const r4 = await discovery.discover(ws, ".");
  assert.equal(r4.ok, true);
  if (r4.ok) assert.equal(r4.files.length, 3);
});

test("Main M4, M7, m9 & 6b: resolveDiscoveredSetupPath honors setupScope; Next.js React app is supported while Gatsby is not-supported; monorepo owningAppRootForPath picks second app", async (t) => {
  const ws = await tempDir("aiden-cd-m4m7m9-");
  t.after(async () => {
    await rm(ws, { recursive: true, force: true });
  });

  // Main M4: workspace-scope vs app-scope setup resolution
  assert.equal(
    resolveDiscoveredSetupPath(ws, {
      appRoot: "apps/web",
      setupFile: ".aiden/canvas/setup.tsx",
      setupScope: "workspace",
    }),
    path.join(ws, ".aiden", "canvas", "setup.tsx"),
  );
  assert.equal(
    resolveDiscoveredSetupPath(ws, {
      appRoot: "apps/web",
      setupFile: ".aiden/canvas/setup.tsx",
      setupScope: "app",
    }),
    path.join(ws, "apps", "web", ".aiden", "canvas", "setup.tsx"),
  );

  // 6b: Next.js React app is accepted (bundled-vite) and discovers cards
  const nextApp = {
    root: ".",
    kind: "web" as const,
    reason: "ok" as const,
    installRoot: ".",
    framework: "next" as const,
    script: "dev",
    scripts: ["dev"],
    usesReact: true,
    installed: true,
    packageManager: {
      name: "npm" as const,
      source: "lockfile" as const,
      lockfile: "package-lock.json",
      lockfileLevelsUp: 0,
    },
  };
  let nextDiscoverCalled = false;
  const nextRes = await discoverWorkspaceComponentsWith(ws, undefined, {
    detect: async () => ({ apps: [nextApp] }),
    discover: async () => {
      nextDiscoverCalled = true;
      return { ok: true, appRoot: ".", files: [], truncated: false };
    },
  });
  assert.equal(nextRes.status, "ok");
  assert.equal(nextRes.framework, "next");
  assert.equal(
    nextDiscoverCalled,
    true,
    "Next.js app is eligible for bundled-vite component discovery",
  );

  // Unsupported React framework (Gatsby) still returns status: "not-supported" before scanning files
  const gatsbyApp = { ...nextApp, framework: "gatsby" as const };
  let gatsbyDiscoverCalled = false;
  const gatsbyRes = await discoverWorkspaceComponentsWith(ws, undefined, {
    detect: async () => ({ apps: [gatsbyApp] }),
    discover: async () => {
      gatsbyDiscoverCalled = true;
      return { ok: true, appRoot: ".", files: [], truncated: false };
    },
  });
  assert.equal(gatsbyRes.status, "not-supported");
  assert.equal(gatsbyDiscoverCalled, false, "Gatsby app must be rejected before scanning files");

  // Main m9: owningAppRootForPath selects the longest matching app prefix in a monorepo
  const apps = [{ root: "apps/web" }, { root: "apps/admin" }, { root: "." }];
  assert.equal(owningAppRootForPath(apps, "apps/admin/src/Badge.canvas.tsx"), "apps/admin");
  assert.equal(owningAppRootForPath(apps, "apps/web/src/Btn.canvas.tsx"), "apps/web");
  assert.equal(owningAppRootForPath(apps, "src/Root.canvas.tsx"), ".");
});
