import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { builtinModules } from "node:module";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { build } from "esbuild";
import { electronBuildOptions } from "./build-electron.mjs";

const repositoryRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");

// Packages that main loads through createRequire at runtime, which esbuild's
// metafile cannot see. Each must still ship in app.asar.
const RUNTIME_LOADED = new Map([
  ["electron-updater", "app-updater.ts loads it on first update use via createRequire"],
  ["minimatch", "coding-tool-matcher resolves it for glob matching in a worker"],
  ["node-pty", "terminal.ts resolves its package directory for the spawn helper"],
  ["sherpa-onnx-node", "local-speech-engine.ts requires the native transcription addon"],
  ["ws", "gemini-live/owned-sdk-connector.ts requires its WebSocket client"],
]);

const BUILTINS = new Set([...builtinModules, "electron"]);

function packageName(specifier) {
  if (specifier.startsWith(".") || specifier.startsWith("/") || specifier.startsWith("node:"))
    return null;
  const segments = specifier.split("/");
  const name = specifier.startsWith("@") ? segments.slice(0, 2).join("/") : segments[0];
  return BUILTINS.has(name) || BUILTINS.has(specifier) ? null : name;
}

async function mainProcessGraph() {
  const externals = new Set();
  const bundled = new Set();
  let mainEntryMetafile;
  // Same entry points and options as `npm run build`, analysed in memory.
  for (const options of electronBuildOptions({ production: true })) {
    const result = await build({ ...options, metafile: true, write: false, logLevel: "silent" });
    if (options.entryPoints?.includes("main/bootstrap.ts")) {
      mainEntryMetafile = result.metafile;
    }
    for (const [file, input] of Object.entries(result.metafile.inputs)) {
      const installed = file.match(/(?:^|\/)node_modules\/((?:@[^/]+\/)?[^/]+)\//u);
      if (installed) bundled.add(installed[1]);
      for (const entry of input.imports) {
        const name = entry.external ? packageName(entry.path) : null;
        if (name) externals.add(name);
      }
    }
  }
  return { externals, bundled, mainEntryMetafile };
}

test("every package main and preload load at runtime is installed for production", async () => {
  const [{ externals }, lockfile] = await Promise.all([
    mainProcessGraph(),
    readFile(path.join(repositoryRoot, "package-lock.json"), "utf8").then(JSON.parse),
  ]);
  assert.ok(
    externals.has("@earendil-works/pi-agent-core"),
    "the analysis sees main's external imports",
  );

  const missing = [];
  for (const name of [...externals, ...RUNTIME_LOADED.keys()]) {
    const installed = lockfile.packages?.[`node_modules/${name}`];
    if (!installed || installed.dev === true) missing.push(name);
  }
  assert.deepEqual(
    missing,
    [],
    "packages main needs must not be dev-only, or app.asar will omit them",
  );
});

test("production dependencies hold only what the main process reaches", async () => {
  const [{ externals, bundled }, manifest] = await Promise.all([
    mainProcessGraph(),
    readFile(path.join(repositoryRoot, "package.json"), "utf8").then(JSON.parse),
  ]);
  const unused = Object.keys(manifest.dependencies ?? {}).filter(
    (name) => !externals.has(name) && !bundled.has(name) && !RUNTIME_LOADED.has(name),
  );
  assert.deepEqual(
    unused,
    [],
    "renderer-only packages are bundled by Vite and belong in devDependencies so they stay out of app.asar",
  );
});

test("main initial entry closure stays free of third-party packages and split parser dependencies", async () => {
  const { mainEntryMetafile } = await mainProcessGraph();
  assert.ok(mainEntryMetafile, "expected main/bootstrap.ts build metafile");

  const entryKey = Object.keys(mainEntryMetafile.outputs).find(
    (outputPath) => mainEntryMetafile.outputs[outputPath].entryPoint === "main/bootstrap.ts",
  );
  assert.ok(entryKey, "expected build/main/index.js output for main/bootstrap.ts");

  const collectStaticClosure = (startKeys) => {
    const visitedChunks = new Set();
    const packages = new Set();
    const inputFiles = new Set();
    const visit = (outputKey) => {
      if (visitedChunks.has(outputKey)) return;
      visitedChunks.add(outputKey);
      const output = mainEntryMetafile.outputs[outputKey];
      assert.ok(output, `missing metafile output ${outputKey}`);
      for (const inputPath of Object.keys(output.inputs)) {
        inputFiles.add(inputPath);
        const installed = inputPath.match(/(?:^|\/)node_modules\/((?:@[^/]+\/)?[^/]+)\//u);
        if (installed) packages.add(installed[1]);
      }
      for (const imp of output.imports) {
        if (imp.kind === "dynamic-import") continue;
        if (imp.external) {
          const name = packageName(imp.path);
          if (name) packages.add(name);
        } else if (mainEntryMetafile.outputs[imp.path]) {
          visit(imp.path);
        }
      }
    };
    for (const key of startKeys) visit(key);
    return { packages, inputFiles };
  };

  // 1. Walking non-dynamic imports from build/main/index.js reaches zero third-party packages.
  const bootstrapClosure = collectStaticClosure([entryKey]);
  assert.deepEqual(
    [...bootstrapClosure.packages].sort(),
    [],
    "expected build/main/index.js static closure to reach zero third-party packages",
  );

  // 2. Walking non-dynamic imports through bootstrap's dynamic main/index.ts import
  // stays free of parse5, heavy runtime SDKs, and the split watchdog/genui modules.
  const mainIndexChunkKeys = mainEntryMetafile.outputs[entryKey].imports
    .filter(
      (imp) =>
        imp.kind === "dynamic-import" && !imp.external && mainEntryMetafile.outputs[imp.path],
    )
    .map((imp) => imp.path);
  const startupClosure = collectStaticClosure([entryKey, ...mainIndexChunkKeys]);

  for (const forbidden of [
    "parse5",
    "node-pty",
    "acorn",
    "croner",
    "bonjour-service",
    "@google/genai",
    "@earendil-works/pi-agent-core",
    "@earendil-works/pi-ai",
  ]) {
    assert.equal(
      startupClosure.packages.has(forbidden),
      false,
      `expected ${forbidden} out of initial main entry closure, saw: ${[...startupClosure.packages].join(", ")}`,
    );
  }
  for (const splitOutModule of [
    "main/services/subagents/watchdog/subagent-watchdog-core.ts",
    "main/services/generative-ui-html.ts",
    "main/services/generative-ui-html-scan.ts",
  ]) {
    assert.equal(
      startupClosure.inputFiles.has(splitOutModule),
      false,
      `expected ${splitOutModule} to stay deferred out of initial main startup closure`,
    );
  }
});
