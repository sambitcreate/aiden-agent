// Page-reported sources resolved in main (design mode v2 Phase 4a, S120,
// S143), on a real temp workspace: only a non-hidden source file under the
// app root (or the workspace, for a ws: stamp), reached with no link, is named.

import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";

import { resolveElementSource } from "./element-source.js";

function workspace(files: Record<string, string>): string {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "aiden-element-source-"));
  for (const [file, text] of Object.entries(files)) {
    fs.mkdirSync(path.dirname(path.join(root, file)), { recursive: true });
    fs.writeFileSync(path.join(root, file), text);
  }
  return root;
}
const lines = (count: number) =>
  Array.from({ length: count }, (_, index) => `// line ${index + 1}`).join("\n");

test("an app-relative path resolves inside the app root to a workspace-relative path", async () => {
  const root = workspace({ "web/src/Header.tsx": lines(20) });
  assert.deepEqual(
    await resolveElementSource(root, { appRoot: "web", path: "src/Header.tsx", line: 12 }),
    { path: "web/src/Header.tsx", line: 12 },
  );
  assert.deepEqual(await resolveElementSource(root, { appRoot: "web", path: "src/Header.tsx" }), {
    path: "web/src/Header.tsx",
  });
});

const DESIGN_APP_PACKAGE = JSON.stringify({
  name: "design-app",
  private: true,
  aiden: { designApp: 1 },
});

test("a design app's workspace-based stamp resolves inside the workspace", async () => {
  const root = workspace({
    "src/renderer/Hero.tsx": lines(10),
    "design-app/src/App.tsx": lines(3),
    "design-app/package.json": DESIGN_APP_PACKAGE,
  });
  assert.deepEqual(
    await resolveElementSource(root, {
      appRoot: "design-app",
      path: "src/renderer/Hero.tsx",
      line: 4,
      base: "workspace",
    }),
    { path: "src/renderer/Hero.tsx", line: 4 },
  );
});

test("an ordinary app that claims a workspace base stays inside its own root", async () => {
  // The page says what base its source has; only main's own look at the app root decides.
  const root = workspace({
    "src/renderer/Hero.tsx": lines(10),
    "web/package.json": JSON.stringify({ name: "web" }),
    "web/src/App.tsx": lines(3),
    // A design-app folder name with no marker isn't a design app either.
    "design-app/package.json": JSON.stringify({ name: "design-app" }),
  });
  for (const appRoot of ["web", "design-app"]) {
    assert.equal(
      await resolveElementSource(root, {
        appRoot,
        path: "src/renderer/Hero.tsx",
        line: 4,
        base: "workspace",
      }),
      null,
      appRoot,
    );
  }
  assert.deepEqual(
    await resolveElementSource(root, { appRoot: "web", path: "src/App.tsx", line: 2 }),
    { path: "web/src/App.tsx", line: 2 },
    "its own files still resolve",
  );
});

test("a folder swapped for a link to outside the workspace after the request arrives is never read", async () => {
  const root = workspace({ "web/src/App.tsx": lines(3) });
  const outside = workspace({ "src/App.tsx": lines(50) });
  const swap = async () => {
    fs.renameSync(path.join(root, "web", "src"), path.join(root, "web", "src-real"));
    fs.symlinkSync(path.join(outside, "src"), path.join(root, "web", "src"));
  };
  // Line 40 exists only in the outside file.
  assert.equal(
    await resolveElementSource(
      root,
      { appRoot: "web", path: "src/App.tsx", line: 40 },
      { beforeOpen: swap },
    ),
    null,
  );
});

test("a link anywhere on the path refuses", async () => {
  const root = workspace({ "web/real/App.tsx": lines(3), "outside/App.tsx": lines(3) });
  fs.symlinkSync(path.join(root, "web", "real"), path.join(root, "web", "linked"));
  fs.symlinkSync(path.join(root, "web", "real", "App.tsx"), path.join(root, "web", "Alias.tsx"));
  assert.equal(
    await resolveElementSource(root, { appRoot: "web", path: "linked/App.tsx" }),
    null,
    "a linked folder",
  );
  assert.equal(
    await resolveElementSource(root, { appRoot: "web", path: "Alias.tsx" }),
    null,
    "a linked file",
  );
  assert.deepEqual(await resolveElementSource(root, { appRoot: "web", path: "real/App.tsx" }), {
    path: "web/real/App.tsx",
  });
});

test("a path outside the root, a folder, a missing file or a 5 MiB file refuses", async () => {
  const root = workspace({
    "web/src/App.tsx": lines(3),
    "other/Secret.tsx": lines(3),
    "web/src/big.js": "x".repeat(5 * 1024 * 1024),
  });
  for (const request of [
    { appRoot: "web", path: "../other/Secret.tsx" },
    { appRoot: "web", path: "/etc/passwd.js" },
    { appRoot: "web", path: "src" },
    { appRoot: "web", path: "src/Missing.tsx" },
    { appRoot: "web", path: "src/big.js" },
    { appRoot: "../web", path: "src/App.tsx" },
  ])
    assert.equal(await resolveElementSource(root, request), null, JSON.stringify(request));
});

test("hidden segments, node_modules and credential paths refuse even when the file exists", async () => {
  const root = workspace({
    ".env.js": "x",
    ".git/config.js": "x",
    "src/.private/a.tsx": lines(2),
    "node_modules/x/index.js": lines(2),
    "web/node_modules/y/index.js": lines(2),
    "src/secrets/token.ts": lines(2),
  });
  for (const file of [
    ".env.js",
    ".git/config.js",
    "src/.private/a.tsx",
    "node_modules/x/index.js",
    "web/node_modules/y/index.js",
  ]) {
    assert.equal(await resolveElementSource(root, { appRoot: ".", path: file }), null, file);
  }
  // macOS and Windows folders ignore case, so an upper-cased spelling reaches the same folder.
  for (const file of ["NODE_MODULES/x/index.js", "web/Node_Modules/y/index.js"]) {
    assert.equal(await resolveElementSource(root, { appRoot: ".", path: file }), null, file);
    assert.equal(
      await resolveElementSource(root, { appRoot: ".", path: file, base: "workspace" }),
      null,
      file,
    );
  }
  // Whatever isProtectedCredentialPath matches is refused: a secrets folder is on its list.
  for (const file of ["src/secrets/token.ts"]) {
    assert.equal(
      await resolveElementSource(root, { appRoot: ".", path: file, base: "workspace" }),
      null,
      file,
    );
  }
});

test("a file that isn't a source or style file refuses", async () => {
  const root = workspace({
    "src/data.json": "{}",
    "src/key.pem": "x",
    "src/App.tsx": lines(2),
    "src/app.css": "a{}",
  });
  assert.equal(await resolveElementSource(root, { appRoot: ".", path: "src/data.json" }), null);
  assert.equal(await resolveElementSource(root, { appRoot: ".", path: "src/key.pem" }), null);
  assert.deepEqual(await resolveElementSource(root, { appRoot: ".", path: "src/app.css" }), {
    path: "src/app.css",
  });
});

test("a symlinked app root refuses", async () => {
  const root = workspace({ "elsewhere/src/App.tsx": lines(3) });
  fs.symlinkSync(path.join(root, "elsewhere"), path.join(root, "web"));
  assert.equal(await resolveElementSource(root, { appRoot: "web", path: "src/App.tsx" }), null);
});

test("an app at the workspace root (appRoot '.') resolves src/App.tsx", async () => {
  const root = workspace({ "src/App.tsx": lines(5) });
  assert.deepEqual(
    await resolveElementSource(root, { appRoot: ".", path: "src/App.tsx", line: 5 }),
    { path: "src/App.tsx", line: 5 },
  );
});

test("extensions are matched lower-cased: src/App.TSX resolves, src/KEY.PEM doesn't", async () => {
  const root = workspace({ "src/App.TSX": lines(2), "src/KEY.PEM": "x" });
  assert.deepEqual(await resolveElementSource(root, { appRoot: ".", path: "src/App.TSX" }), {
    path: "src/App.TSX",
  });
  assert.equal(await resolveElementSource(root, { appRoot: ".", path: "src/KEY.PEM" }), null);
});

test("a line past the file's end keeps the path and drops the line", async () => {
  const root = workspace({ "src/App.tsx": lines(7), "src/Trailing.tsx": `${lines(3)}\n` });
  assert.deepEqual(
    await resolveElementSource(root, { appRoot: ".", path: "src/App.tsx", line: 7 }),
    { path: "src/App.tsx", line: 7 },
  );
  assert.deepEqual(
    await resolveElementSource(root, { appRoot: ".", path: "src/App.tsx", line: 8 }),
    { path: "src/App.tsx" },
  );
  assert.deepEqual(
    await resolveElementSource(root, { appRoot: ".", path: "src/Trailing.tsx", line: 3 }),
    { path: "src/Trailing.tsx", line: 3 },
  );
  assert.deepEqual(
    await resolveElementSource(root, { appRoot: ".", path: "src/App.tsx", line: 0 }),
    { path: "src/App.tsx" },
  );
});

test("a symlinked workspace path is read through its real path", async () => {
  const real = workspace({ "src/App.tsx": lines(3) });
  const link = path.join(fs.mkdtempSync(path.join(os.tmpdir(), "aiden-element-link-")), "ws");
  fs.symlinkSync(real, link);
  assert.deepEqual(
    await resolveElementSource(link, { appRoot: ".", path: "src/App.tsx", line: 2 }),
    { path: "src/App.tsx", line: 2 },
  );
});
