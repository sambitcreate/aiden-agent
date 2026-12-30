import assert from "node:assert/strict";
import { Buffer } from "node:buffer";
import { randomBytes } from "node:crypto";
import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import {
  MAIN_WINDOW_INITIAL_JS_BUDGET,
  budgetViolations,
  collectStaticValueImportPaths,
  measureInitialJavaScript,
} from "./check-renderer-bundle-budget.mjs";

async function fixture(t) {
  const root = await mkdtemp(path.join(os.tmpdir(), "aiden-bundle-budget-"));
  t.after(() => rm(root, { recursive: true, force: true }));
  await mkdir(path.join(root, "assets"));
  const files = {
    "entry.js": [
      'const __vite__mapDeps=(i,m=__vite__mapDeps,d=(m.f||(m.f=["./app.js","./preloaded-shared.js","./styles.css","./lazy-dialog.js","./lazy-dep.js"])))=>i.map(i=>d[i]);',
      'import { preload } from "./preload-helper.js";',
      'import "./static-dep.js";',
      'preload(async () => { const { startApp } = await import("./app.js"); return { startApp }; }, __vite__mapDeps([0, 1, 2]), import.meta.url);',
      'export const openDialog = () => preload(() => import("./lazy-dialog.js"), __vite__mapDeps([3, 4]), import.meta.url);\n',
      "export const value = 1;\n".repeat(400),
    ].join("\n"),
    "preload-helper.js": "export function preload(fn) { return fn(); }\n",
    "static-dep.js": 'export { helper } from "./transitive-dep.js";\n',
    "transitive-dep.js": "export const helper = () => 42;\n",
    "app.js": [
      'const __vite__mapDeps=(i,m=__vite__mapDeps,d=(m.f||(m.f=["./lazy-panel.js","./lazy-dep.js"])))=>i.map(i=>d[i]);',
      'import { preload } from "./preload-helper.js";',
      'import "./static-dep.js";',
      'const LazyPanel = () => preload(() => import("./lazy-panel.js"), __vite__mapDeps([0, 1]), import.meta.url);',
      "export function startApp() { return LazyPanel; }\n",
    ].join("\n"),
    "preloaded-shared.js": "export const shared = true;\n",
    "runtime.js": "export {};\n",
    "vendor.js": randomBytes(2048).toString("base64"),
    "lazy-settings.js": "x".repeat(50_000),
    "lazy-dialog.js": "y".repeat(40_000),
    "lazy-panel.js": "z".repeat(30_000),
    "lazy-dep.js": "w".repeat(20_000),
    "styles.css": "body { color: red; }\n",
  };
  for (const [name, contents] of Object.entries(files))
    await writeFile(path.join(root, "assets", name), contents);
  const html = path.join(root, "main-window.html");
  await writeFile(
    html,
    `<!doctype html><html><head>
    <script type="module" crossorigin src="./assets/entry.js"></script>
    <link rel="modulepreload" crossorigin href="./assets/runtime.js">
    <link rel="modulepreload" href="./assets/vendor.js">
    <link rel="modulepreload" href="./assets/vendor.js">
    <link rel="prefetch" href="./assets/lazy-settings.js">
    <link rel="stylesheet" href="./assets/styles.css">
    <script src="https://cdn.example.test/remote.js"></script>
  </head></html>`,
  );
  return { html, files };
}

test("initial JS counts entry tags, transitive static imports, and unconditional Vite preloads once, ignoring lazy chunks, styles, and remote URLs", async (t) => {
  const { html, files } = await fixture(t);
  const measurement = await measureInitialJavaScript(html);
  const eager = [
    "entry.js",
    "runtime.js",
    "vendor.js",
    "preload-helper.js",
    "static-dep.js",
    "app.js",
    "preloaded-shared.js",
    "transitive-dep.js",
  ];
  assert.deepEqual(
    measurement.files.map((file) => path.basename(file.source)),
    eager,
  );
  assert.equal(
    measurement.raw,
    eager.reduce((total, name) => total + Buffer.byteLength(files[name]), 0),
  );
  assert.ok(
    measurement.gzip > 0 && measurement.gzip < measurement.raw,
    "repetitive code compresses",
  );
});

test("the budget fails on either raw or gzip growth and passes at the limit", async (t) => {
  const measurement = await measureInitialJavaScript((await fixture(t)).html);
  const exact = { raw: measurement.raw, gzip: measurement.gzip };
  assert.deepEqual(budgetViolations(measurement, exact), []);
  assert.equal(budgetViolations(measurement, { ...exact, raw: exact.raw - 1 }).length, 1);
  assert.match(budgetViolations(measurement, { ...exact, gzip: exact.gzip - 1 })[0], /^gzip /u);
  assert.deepEqual(budgetViolations(MAIN_WINDOW_INITIAL_JS_BUDGET), []);
  assert.equal(
    budgetViolations({
      raw: MAIN_WINDOW_INITIAL_JS_BUDGET.raw + 1,
      gzip: MAIN_WINDOW_INITIAL_JS_BUDGET.gzip + 1,
    }).length,
    2,
  );
});

test("fails when a forbidden lazy chunk enters the initial closure and passes while it stays lazy", async (t) => {
  const { html } = await fixture(t);
  const assetsDir = path.join(path.dirname(html), "assets");
  await writeFile(
    path.join(assetsDir, "workspace-artifacts-view-abc123.js"),
    "export const view = 1;\n",
  );

  // Lazy dynamic import does not enter the initial closure.
  await writeFile(
    path.join(assetsDir, "static-dep.js"),
    [
      'export { helper } from "./transitive-dep.js";',
      'export const loadLazy = () => import("./workspace-artifacts-view-abc123.js");\n',
    ].join("\n"),
  );
  const lazyMeasurement = await measureInitialJavaScript(html);
  assert.deepEqual(budgetViolations(lazyMeasurement, { raw: Infinity, gzip: Infinity }), []);

  // Static import pulls the forbidden lazy chunk into the initial closure.
  await writeFile(
    path.join(assetsDir, "static-dep.js"),
    [
      'export { helper } from "./transitive-dep.js";',
      'export { view } from "./workspace-artifacts-view-abc123.js";\n',
    ].join("\n"),
  );
  const eagerMeasurement = await measureInitialJavaScript(html);
  const violations = budgetViolations(eagerMeasurement, { raw: Infinity, gzip: Infinity });
  assert.equal(violations.length, 1);
  assert.match(violations[0], /workspace-artifacts-view-abc123\.js/u);
});

test("collectStaticValueImportPaths follows static value imports/re-exports and ignores type-only or lazy imports", async (t) => {
  const root = await mkdtemp(path.join(os.tmpdir(), "aiden-static-imports-"));
  t.after(() => rm(root, { recursive: true, force: true }));
  await writeFile(
    path.join(root, "entry.tsx"),
    [
      'import type { TypeOnly } from "./type-only";',
      'import { type InlineType } from "./inline-type";',
      'import { value } from "./barrel";',
      'export const loadLazy = () => import("./lazy-only");',
      "export const used = value;",
    ].join("\n"),
  );
  await writeFile(
    path.join(root, "barrel.ts"),
    [
      'export type { TypeOnly } from "./type-only";',
      'export { type InlineType } from "./inline-type";',
      'export { value } from "./leaf";',
    ].join("\n"),
  );
  await writeFile(path.join(root, "leaf.ts"), "export const value = 50;\n");
  await writeFile(path.join(root, "type-only.ts"), "export type TypeOnly = string;\n");
  await writeFile(path.join(root, "inline-type.ts"), "export type InlineType = number;\n");
  await writeFile(path.join(root, "lazy-only.ts"), "export const lazy = true;\n");

  const chains = await collectStaticValueImportPaths(["entry.tsx"], root);
  assert.deepEqual([...chains.keys()].sort(), ["barrel.ts", "entry.tsx", "leaf.ts"]);
  assert.deepEqual(chains.get("leaf.ts"), ["entry.tsx", "barrel.ts", "leaf.ts"]);
});

test("main-window startup entrypoints do not statically import lazy remote host or voice capture modules", async () => {
  const chains = await collectStaticValueImportPaths([
    "renderer/main/index.tsx",
    "renderer/main/app.tsx",
  ]);
  assert.ok(
    chains.has("renderer/lib/chat-window.ts"),
    "expected startup import walk to reach renderer/lib/chat-window.ts",
  );
  const forbidden = [
    "renderer/lib/hosts/remote-host-adapter.ts",
    "renderer/lib/hosts/remote-images.ts",
    "renderer/lib/hosts/host-resources.ts",
    "renderer/lib/live-pcm-capture.ts",
  ];
  for (const target of forbidden) {
    assert.equal(
      chains.has(target),
      false,
      `${target} must stay behind a dynamic import boundary, but was reached via: ${(chains.get(target) ?? []).join(" -> ")}`,
    );
  }
});
