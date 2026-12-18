import assert from "node:assert/strict";
import { mkdir, mkdtemp, rm, symlink, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import test from "node:test";
import { pathToFileURL } from "node:url";
import {
  allowedLocalSourceMapFilePath,
  decodeSourceMapMappings,
  isAllowedSourceMapUrl,
  LocalGrabSourceMapResolver,
  lookupOriginalPosition,
  normalizeBundlerSourcePath,
  parseDebugStackFrames,
} from "./grab-source-map.js";

test("decodeSourceMapMappings and lookupOriginalPosition decode standard Source Map v3 VLQ segments", () => {
  // Line 1: genCol=0 -> src=0, origLine=10 (U = +10), origCol=4 (I = +4)
  // Line 2: genCol=2 (E) -> src=0 (A), origLine=12 (E = +2), origCol=8 (I = +4); genCol=10 (Q = +8) -> src=1 (C), origLine=0 (Z = -12), origCol=0 (R = -8)
  const indexed = decodeSourceMapMappings({
    version: 3,
    sourceRoot: "webpack-internal:///(app-pages-browser)/./",
    sources: ["src/components/Hero.tsx", "src/components/Button.tsx"],
    mappings: "AAUI;EAEI,QCZR",
  });

  const pos1 = lookupOriginalPosition(indexed, 1, 1);
  assert.deepEqual(pos1, {
    source: "webpack-internal:///(app-pages-browser)/./src/components/Hero.tsx",
    line: 11,
    column: 5,
  });

  const pos2 = lookupOriginalPosition(indexed, 2, 5);
  assert.deepEqual(pos2, {
    source: "webpack-internal:///(app-pages-browser)/./src/components/Hero.tsx",
    line: 13,
    column: 9,
  });

  const pos3 = lookupOriginalPosition(indexed, 2, 12);
  assert.deepEqual(pos3, {
    source: "webpack-internal:///(app-pages-browser)/./src/components/Button.tsx",
    line: 1,
    column: 1,
  });

  assert.equal(lookupOriginalPosition(indexed, 99, 1), null);
});

test("isAllowedSourceMapUrl strictly permits loopback and file URLs while rejecting remote/LAN/credentialed hosts", () => {
  assert.equal(isAllowedSourceMapUrl("http://localhost:3000/app.js.map"), true);
  assert.equal(isAllowedSourceMapUrl("https://127.0.0.1:8443/chunk.js"), true);
  assert.equal(isAllowedSourceMapUrl("http://[::1]:5173/src/main.tsx"), true);
  assert.equal(isAllowedSourceMapUrl("file:///Users/dev/app/dist/bundle.js"), true);

  assert.equal(isAllowedSourceMapUrl("https://example.com/app.js.map"), false);
  assert.equal(isAllowedSourceMapUrl("http://192.168.1.50:3000/app.js"), false);
  assert.equal(isAllowedSourceMapUrl("https://127.0.0.1.evil.test/app.js"), false);
  assert.equal(isAllowedSourceMapUrl("http://user:pass@localhost:3000/app.js"), false);
  assert.equal(isAllowedSourceMapUrl("javascript:alert(1)"), false);
});

test("normalizeBundlerSourcePath strips Webpack, Turbopack, Vite, RSC, and file:// prefixes and relativizes inside workspace", () => {
  const root = "/Users/dev/project";
  assert.equal(
    normalizeBundlerSourcePath("webpack-internal:///(app-pages-browser)/./src/Hero.tsx?v=12", root),
    "src/Hero.tsx",
  );
  assert.equal(
    normalizeBundlerSourcePath("turbopack:///[project]/app/page.tsx", root),
    "app/page.tsx",
  );
  assert.equal(
    normalizeBundlerSourcePath(
      "rsc://React/Server/webpack-internal:///(rsc)/./app/layout.tsx",
      root,
    ),
    "app/layout.tsx",
  );
  assert.equal(
    normalizeBundlerSourcePath(
      "http://localhost:5173/@fs/Users/dev/project/src/Button.tsx?t=999",
      root,
    ),
    "src/Button.tsx",
  );
  assert.equal(
    normalizeBundlerSourcePath("file:///Users/dev/project/src/Card.tsx", root),
    "src/Card.tsx",
  );
  // Path outside workspace stays clean without escaping with ..
  assert.equal(
    normalizeBundlerSourcePath("/tmp/external/Widget.tsx", root),
    "/tmp/external/Widget.tsx",
  );
});

test("LocalGrabSourceMapResolver symbolicates React 19 _debugStack via loopback inline/external source maps and never fetches remote URLs", async () => {
  const fetchedUrls: string[] = [];
  const fetchOptions: RequestInit[] = [];
  const sourceMapJson = JSON.stringify({
    version: 3,
    sources: ["turbopack:///[project]/src/components/LandingHeroClient.tsx"],
    mappings: "AAUI",
  });
  const inlineData = `data:application/json;base64,${Buffer.from(sourceMapJson, "utf8").toString("base64")}`;

  const resolver = new LocalGrabSourceMapResolver({
    fetchImpl: (async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      fetchedUrls.push(url);
      if (init) fetchOptions.push(init);
      if (url === "http://localhost:3000/chunks/hero.js") {
        return new Response(`console.log(1);\n//# sourceMappingURL=${inlineData}\n`, {
          status: 200,
        });
      }
      return new Response("Not Found", { status: 404 });
    }) as typeof fetch,
  });

  const debugStack = [
    "Error: react-stack-top-frame",
    "    at jsxDEV (http://localhost:3000/node_modules/react_jsx-dev-runtime.js:12:3)",
    "    at LandingHeroClient (http://localhost:3000/chunks/hero.js:1:1)",
  ].join("\n");

  const page = { pageUrl: "http://localhost:3000/dashboard" };
  const resolved = await resolver.resolveSourceHint({ debugStack }, "/Users/dev/app", page);
  assert.deepEqual(resolved, {
    filePath: "src/components/LandingHeroClient.tsx",
    line: 11,
    column: 5,
    symbolicated: true,
  });
  assert.deepEqual(fetchedUrls, ["http://localhost:3000/chunks/hero.js"]);
  assert.equal(fetchOptions[0]?.redirect, "error");

  // Second call hits LRU cache without re-fetching.
  const cached = await resolver.resolveSourceHint({ debugStack }, "/Users/dev/app", page);
  assert.deepEqual(cached, resolved);
  assert.equal(fetchedUrls.length, 1);

  // Remote URL must NEVER be fetched; gracefully returns un-symbolicated fallback.
  const remoteStack = "Error\n    at Widget (https://cdn.example.com/bundle.js:10:5)";
  const remote = await resolver.resolveSourceHint({ debugStack: remoteStack }, undefined, page);
  assert.equal(fetchedUrls.length, 1);
  assert.deepEqual(remote, {
    filePath: "https://cdn.example.com/bundle.js",
    line: 10,
    column: 5,
    symbolicated: false,
  });

  // A forged stack naming another loopback port (or the same port over another scheme) is never fetched.
  for (const forged of [
    "http://localhost:5173/admin.js",
    "https://localhost:3000/chunk.js",
    "http://127.0.0.1:3000/chunk.js",
  ]) {
    const crossOrigin = await resolver.resolveSourceHint(
      { debugStack: `Error\n    at Probe (${forged}:1:1)` },
      "/Users/dev/app",
      page,
    );
    assert.equal(crossOrigin?.symbolicated, false);
  }
  assert.deepEqual(fetchedUrls, ["http://localhost:3000/chunks/hero.js"]);

  // Without an authoritative page URL nothing local is fetched at all.
  const unbound = await new LocalGrabSourceMapResolver({
    fetchImpl: (async (input: RequestInfo | URL) => {
      fetchedUrls.push(String(input));
      return new Response("", { status: 404 });
    }) as typeof fetch,
  }).resolveSourceHint({ debugStack }, "/Users/dev/app");
  assert.equal(unbound?.symbolicated, false);
  assert.deepEqual(fetchedUrls, ["http://localhost:3000/chunks/hero.js"]);
});

test("LocalGrabSourceMapResolver reads an inline source map longer than a few kilobytes from the bundle's last pragma line", async () => {
  const sourceMapJson = JSON.stringify({
    version: 3,
    sources: ["src/components/BigWidget.tsx"],
    // Embedded sources push the base64 pragma line well past 4 KB.
    sourcesContent: ["export function BigWidget() {}\n".repeat(600)],
    mappings: "AAUI",
  });
  const inlineData = `data:application/json;base64,${Buffer.from(sourceMapJson, "utf8").toString("base64")}`;
  assert.ok(inlineData.length > 16_384);
  const decoy = `data:application/json;base64,${Buffer.from(JSON.stringify({ version: 3, sources: ["src/Decoy.tsx"], mappings: "AAAA" }), "utf8").toString("base64")}`;
  const bundle = [
    `const note = "//# sourceMappingURL=${decoy}";`,
    "console.log(note);",
    `//# sourceMappingURL=${inlineData}`,
    "",
  ].join("\n");
  const resolver = new LocalGrabSourceMapResolver({
    fetchImpl: (async (input: RequestInfo | URL) =>
      String(input) === "http://localhost:3000/chunks/big.js"
        ? new Response(bundle, { status: 200 })
        : new Response("Not Found", { status: 404 })) as typeof fetch,
  });
  const resolved = await resolver.resolveSourceHint(
    { debugStack: "Error\n    at BigWidget (http://localhost:3000/chunks/big.js:1:1)" },
    "/Users/dev/app",
    { pageUrl: "http://localhost:3000/" },
  );
  assert.deepEqual(resolved, {
    filePath: "src/components/BigWidget.tsx",
    line: 11,
    column: 5,
    symbolicated: true,
  });
});

test("parseDebugStackFrames skips react-dom and node_modules frames", () => {
  const stack = [
    "Error",
    "    at renderWithHooks (http://localhost:3000/node_modules/react-dom.js:100:5)",
    "    at MyCard (http://localhost:3000/src/MyCard.tsx:24:11)",
  ].join("\n");
  assert.deepEqual(parseDebugStackFrames(stack), [
    { url: "http://localhost:3000/src/MyCard.tsx", line: 24, column: 11 },
  ]);
});

test("LocalGrabSourceMapResolver restricts file:// reads to script/map extensions inside workspaceRoot", async () => {
  const readPaths: string[] = [];
  const sourceMapJson = JSON.stringify({
    version: 3,
    sources: ["src/Widget.tsx"],
    mappings: "AAUI",
  });
  const resolver = new LocalGrabSourceMapResolver({
    readFileImpl: async (filePath: string) => {
      readPaths.push(filePath);
      if (filePath.endsWith(".map")) return Buffer.from(sourceMapJson, "utf8");
      return Buffer.from("//# sourceMappingURL=bundle.js.map\n", "utf8");
    },
    realpathImpl: async (filePath: string) => filePath,
  });
  const page = { pageUrl: "file:///Users/dev/app/index.html" };

  // Non-script/map file extension is rejected before reading disk.
  assert.equal(allowedLocalSourceMapFilePath("file:///etc/passwd", "/Users/dev/app"), null);
  await resolver.resolveSourceHint(
    { debugStack: "Error\n    at Evil (file:///etc/passwd:1:1)" },
    "/Users/dev/app",
    page,
  );
  assert.deepEqual(readPaths, []);

  // Out-of-workspace script is rejected before reading disk.
  assert.equal(
    allowedLocalSourceMapFilePath("file:///Users/other/secret.js", "/Users/dev/app"),
    null,
  );
  assert.equal(
    allowedLocalSourceMapFilePath("file:///Users/dev/app/../other/secret.js", "/Users/dev/app"),
    null,
  );
  await resolver.resolveSourceHint(
    { debugStack: "Error\n    at Evil (file:///Users/other/secret.js:1:1)" },
    "/Users/dev/app",
    page,
  );
  assert.deepEqual(readPaths, []);

  // With no workspace root nothing bounds the read, so it is refused.
  assert.equal(allowedLocalSourceMapFilePath("file:///Users/dev/app/dist/bundle.js"), null);
  await resolver.resolveSourceHint(
    { debugStack: "Error\n    at Widget (file:///Users/dev/app/dist/bundle.js:1:1)" },
    undefined,
    page,
  );
  assert.deepEqual(readPaths, []);

  // A loopback page cannot reach workspace files through a forged file:// frame.
  await resolver.resolveSourceHint(
    { debugStack: "Error\n    at Widget (file:///Users/dev/app/dist/bundle.js:1:1)" },
    "/Users/dev/app",
    { pageUrl: "http://localhost:3000/" },
  );
  assert.deepEqual(readPaths, []);

  // In-workspace .js + .map succeeds.
  const resolved = await resolver.resolveSourceHint(
    { debugStack: "Error\n    at Widget (file:///Users/dev/app/dist/bundle.js:1:1)" },
    "/Users/dev/app",
    page,
  );
  assert.deepEqual(resolved, {
    filePath: "src/Widget.tsx",
    line: 11,
    column: 5,
    symbolicated: true,
  });
  assert.equal(readPaths.length, 2);
});

test("LocalGrabSourceMapResolver refuses an in-workspace symlink that points outside the workspace", async () => {
  const base = await mkdtemp(path.join(tmpdir(), "aiden-grab-map-"));
  try {
    const workspace = path.join(base, "app");
    const outside = path.join(base, "outside");
    await mkdir(path.join(workspace, "dist"), { recursive: true });
    await mkdir(outside, { recursive: true });
    const sourceMapJson = JSON.stringify({
      version: 3,
      sources: ["src/Secret.tsx"],
      mappings: "AAUI",
    });
    await writeFile(path.join(outside, "bundle.js"), "//# sourceMappingURL=bundle.js.map\n");
    await writeFile(path.join(outside, "bundle.js.map"), sourceMapJson);
    await writeFile(path.join(workspace, "dist", "own.js"), "//# sourceMappingURL=own.js.map\n");
    await writeFile(
      path.join(workspace, "dist", "own.js.map"),
      JSON.stringify({ version: 3, sources: ["src/Own.tsx"], mappings: "AAUI" }),
    );
    await symlink(path.join(outside, "bundle.js"), path.join(workspace, "dist", "linked.js"));
    await symlink(
      path.join(outside, "bundle.js.map"),
      path.join(workspace, "dist", "linked.js.map"),
    );

    const resolver = new LocalGrabSourceMapResolver();
    const page = { pageUrl: pathToFileURL(path.join(workspace, "index.html")).href };
    const linkedUrl = pathToFileURL(path.join(workspace, "dist", "linked.js")).href;
    const escaped = await resolver.resolveSourceHint(
      { debugStack: `Error\n    at Leak (${linkedUrl}:1:1)` },
      workspace,
      page,
    );
    assert.equal(escaped?.symbolicated, false);

    const ownUrl = pathToFileURL(path.join(workspace, "dist", "own.js")).href;
    const own = await resolver.resolveSourceHint(
      { debugStack: `Error\n    at Own (${ownUrl}:1:1)` },
      workspace,
      page,
    );
    assert.deepEqual(own, { filePath: "src/Own.tsx", line: 11, column: 5, symbolicated: true });
  } finally {
    await rm(base, { recursive: true, force: true });
  }
});

test("LocalGrabSourceMapResolver cancels non-OK, oversized, and stalled bodies without waiting on pending cleanup", async () => {
  const page = { pageUrl: "http://localhost:3000/app" };

  let finishNonOkCancel!: () => void;
  let nonOkCancelCalls = 0;
  const nonOkStream = new ReadableStream<Uint8Array>({
    pull: () => new Promise(() => undefined),
    cancel() {
      nonOkCancelCalls += 1;
      return new Promise<void>((resolve) => {
        finishNonOkCancel = resolve;
      });
    },
  });

  let finishOversizeCancel!: () => void;
  let oversizeCancelCalls = 0;
  const oversizeStream = new ReadableStream<Uint8Array>({
    pull: () => new Promise(() => undefined),
    cancel() {
      oversizeCancelCalls += 1;
      return new Promise<void>((resolve) => {
        finishOversizeCancel = resolve;
      });
    },
  });

  let finishStalledCancel!: () => void;
  let stalledCancelCalls = 0;
  const stalledStream = new ReadableStream<Uint8Array>({
    pull: () => new Promise(() => undefined),
    cancel() {
      stalledCancelCalls += 1;
      return new Promise<void>((resolve) => {
        finishStalledCancel = resolve;
      });
    },
  });

  const resolver = new LocalGrabSourceMapResolver({
    fetchImpl: (async (input: RequestInfo | URL) => {
      const url = String(input);
      if (url.endsWith("/missing.js")) return new Response(nonOkStream, { status: 404 });
      if (url.endsWith("/huge.js")) {
        return new Response(oversizeStream, {
          status: 200,
          headers: { "content-length": String(20 * 1024 * 1024) },
        });
      }
      if (url.endsWith("/stalled.js")) return new Response(stalledStream, { status: 200 });
      return new Response("Not Found", { status: 404 });
    }) as typeof fetch,
  });

  const nonOk = await resolver.resolveSourceHint(
    { debugStack: "Error\n    at Missing (http://localhost:3000/missing.js:4:2)" },
    "/Users/dev/app",
    page,
  );
  assert.deepEqual(nonOk, {
    filePath: "http://localhost:3000/missing.js",
    line: 4,
    column: 2,
    symbolicated: false,
  });
  assert.equal(nonOkCancelCalls, 1);
  assert.equal(nonOkStream.locked, false);
  finishNonOkCancel();

  const huge = await resolver.resolveSourceHint(
    { debugStack: "Error\n    at Huge (http://localhost:3000/huge.js:7:3)" },
    "/Users/dev/app",
    page,
  );
  assert.deepEqual(huge, {
    filePath: "http://localhost:3000/huge.js",
    line: 7,
    column: 3,
    symbolicated: false,
  });
  assert.equal(oversizeCancelCalls, 1);
  assert.equal(oversizeStream.locked, false);
  finishOversizeCancel();

  const startedAt = Date.now();
  // AbortSignal.timeout() uses an unref'd timer in Node, so keep the loop alive
  // the way a real HTTP socket would while the stalled stream waits for timeout.
  const keepAlive = setTimeout(() => undefined, 4_000);
  let stalled: Awaited<ReturnType<LocalGrabSourceMapResolver["resolveSourceHint"]>>;
  try {
    stalled = await resolver.resolveSourceHint(
      { debugStack: "Error\n    at Stalled (http://localhost:3000/stalled.js:9:5)" },
      "/Users/dev/app",
      page,
    );
  } finally {
    clearTimeout(keepAlive);
  }
  assert.ok(Date.now() - startedAt < 4_000, "stalled bundle settled via the 1500 ms timeout");
  assert.deepEqual(stalled, {
    filePath: "http://localhost:3000/stalled.js",
    line: 9,
    column: 5,
    symbolicated: false,
  });
  assert.equal(stalledCancelCalls, 1);
  assert.equal(stalledStream.locked, false);
  finishStalledCancel();
});
