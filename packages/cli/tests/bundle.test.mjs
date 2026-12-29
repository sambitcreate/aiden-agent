import assert from "node:assert/strict";
import { accessSync, constants, existsSync, readFileSync, readdirSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import test from "node:test";

const pkgDir = dirname(fileURLToPath(import.meta.url)) + "/..";
const appDir = join(pkgDir, "dist", "app");

/**
 * The rebrand rides on dist/app/package.json being the nearest package.json to
 * the bundle: pi's config resolution walks up from the bundle file and reads
 * its piConfig. These assertions pin that contract.
 */
test("pi packages are pinned exactly and match the desktop manifest", () => {
  const rootManifest = JSON.parse(readFileSync(join(pkgDir, "..", "..", "package.json"), "utf-8"));
  const cliManifest = JSON.parse(readFileSync(join(pkgDir, "package.json"), "utf-8"));
  const pins = (manifest) =>
    Object.entries({
      ...manifest.dependencies,
      ...manifest.devDependencies,
      ...manifest.optionalDependencies,
    }).filter(([name]) => name.startsWith("@earendil-works/pi-"));
  const rootPins = new Map(pins(rootManifest));
  const cliPins = new Map(pins(cliManifest));
  assert.ok(rootPins.size > 0 && cliPins.size > 0);
  for (const [name, pin] of [...rootPins, ...cliPins]) {
    assert.match(pin, /^\d+\.\d+\.\d+$/u, `${name} must be an exact semver pin`);
  }
  // The desktop manifest defines one Pi release line; every CLI Pi package,
  // including CLI-only ones such as pi-coding-agent, must sit on it.
  const desktopLine = new Set(rootPins.values());
  assert.equal(
    desktopLine.size,
    1,
    `desktop Pi packages must share one version, got ${[...desktopLine].join(", ")}`,
  );
  const [line] = desktopLine;
  for (const [name, pin] of cliPins) {
    assert.equal(pin, line, `${name} must be on the desktop Pi line ${line}`);
  }
});

test("the CLI imports shared sources instead of vendoring advisor copies", () => {
  const vendorDir = join(pkgDir, "src", "vendor");
  assert.equal(
    existsSync(join(vendorDir, "advisor")),
    false,
    "packages/cli/src/vendor/advisor must not exist",
  );
  // electron-stub.ts is the one build-time facade; anything else under vendor
  // would be a copy of main/ or renderer/ source.
  assert.deepEqual(readdirSync(vendorDir).sort(), ["electron-stub.ts"]);
});

test("bundled app package.json carries the Aiden rebrand and root release version", () => {
  const rootPackageJson = JSON.parse(
    readFileSync(join(pkgDir, "..", "..", "package.json"), "utf-8"),
  );
  const appPackageJson = JSON.parse(readFileSync(join(appDir, "package.json"), "utf-8"));
  const outerPackageJson = JSON.parse(readFileSync(join(pkgDir, "package.json"), "utf-8"));
  assert.deepEqual(appPackageJson.piConfig, { name: "aiden", configDir: ".aiden" });
  assert.equal(appPackageJson.type, "module");
  assert.equal(
    outerPackageJson.version,
    rootPackageJson.version,
    "packages/cli/package.json version must match root package.json",
  );
  assert.equal(
    appPackageJson.version,
    rootPackageJson.version,
    "dist/app/package.json version must match root package.json",
  );
});

test("runtime and optional dependencies are declared in bundleDependencies for offline archives", () => {
  const outerPackageJson = JSON.parse(readFileSync(join(pkgDir, "package.json"), "utf-8"));
  const expectedBundled = Object.keys({
    ...outerPackageJson.dependencies,
    ...outerPackageJson.optionalDependencies,
  }).sort();
  const actualBundled = [...(outerPackageJson.bundleDependencies ?? [])].sort();
  assert.deepEqual(
    actualBundled,
    expectedBundled,
    "bundleDependencies must include every runtime dependency and optionalDependency",
  );
});

test("dist/app retains all vendored visualization assets and zero ignore files", () => {
  for (const asset of ["chart.umd.min.js", "plotly.min.js", "katex.min.js", "katex.min.css"]) {
    assert.ok(
      existsSync(join(appDir, "generative-ui", asset)),
      `missing vendored visualization asset ${asset}`,
    );
  }
  const ignoreFiles = readdirSync(appDir, { recursive: true, withFileTypes: true })
    .filter(
      (entry) => entry.isFile() && (entry.name === ".gitignore" || entry.name === ".npmignore"),
    )
    .map((entry) => join(entry.parentPath, entry.name));
  assert.deepEqual(ignoreFiles, [], "dist/app must not ship .gitignore or .npmignore files");
});

test("bundle entry is executable and lazy loaders are emitted beside the shared chunks", () => {
  accessSync(join(appDir, "cli.js"), constants.X_OK);
  for (const lazy of [
    "anthropic.js",
    "bedrock-converse-stream.js",
    "github-copilot.js",
    "image-resize-worker.js",
    "codemode-worker.js",
    "meta.js",
    "openai-chatgpt.js",
    "kimi-coding.js",
    "openai-codex.js",
    "openrouter.js",
    "radius.js",
    "xai.js",
  ]) {
    // The resolving modules import these relative to their own chunk.
    assert.ok(existsSync(join(appDir, "chunks", lazy)), `missing lazy loader ${lazy}`);
  }
});

test("the bundle ships no part of Pi's interactive, print or RPC CLI", () => {
  // Aiden is serve-only. Pi's extension virtual-module map is stubbed at build
  // time because its namespace imports retained these modes.
  const js = readdirSync(appDir, { recursive: true })
    .filter((name) => name.endsWith(".js"))
    .map((name) => readFileSync(join(appDir, name), "utf-8"));
  assert.ok(js.length > 0);
  for (const marker of [
    "class _InteractiveMode",
    "function runPrintMode(",
    "function runRpcMode(",
    "var RpcClient",
  ]) {
    assert.equal(
      js.some((source) => source.includes(marker)),
      false,
      `bundle contains ${marker}`,
    );
  }
  // Nor Pi's terminal themes or HTML export templates.
  assert.equal(existsSync(join(appDir, "src")), false);
  assert.equal(existsSync(join(appDir, "themes")), false);
});

test("cli-runtime, daemon-control, and commands closures exclude SDK, HTTP client, schema, TUI, and scheduler bundles", () => {
  const chunksDir = join(appDir, "chunks");
  const chunkFiles = readdirSync(chunksDir);
  const findChunk = (prefix) => {
    const matches = chunkFiles.filter((name) => name.startsWith(prefix) && name.endsWith(".js"));
    assert.equal(
      matches.length,
      1,
      `expected one ${prefix}*.js in dist/app/chunks, found ${matches.join(", ") || "none"}`,
    );
    return join(chunksDir, matches[0]);
  };
  const collectStaticClosure = (entryFile) => {
    const visited = new Set();
    const stack = [entryFile];
    while (stack.length > 0) {
      const file = stack.pop();
      if (visited.has(file)) continue;
      visited.add(file);
      const source = readFileSync(file, "utf-8");
      for (const match of source.matchAll(
        /(?:import|export)\s*(?:[^"'`]*?\s+from\s*)?["'](\.[^"']+)["']/g,
      )) {
        const target = resolve(dirname(file), match[1]);
        if (target.endsWith(".js")) stack.push(target);
      }
    }
    return [...visited];
  };

  const schedulesChunk = findChunk("schedules-");
  const forbiddenMarkers = [
    ["pi-ai", /@earendil-works\/pi-ai|pi-ai\/dist/u],
    ["undici", /undici/u],
    ["typebox", /@sinclair\/typebox|Kind\s*=\s*Symbol\.for\(["']TypeBox/u],
    ["pi-tui", /@earendil-works\/pi-tui|pi-tui/u],
    ["schedules.ts", /function\s+scheduleCommand\b|scheduled-codemode/u],
  ];
  // Positive control: every forbidden marker must match something in the
  // shipped bundle, so a renamed/erased marker cannot make the exclusion checks
  // pass vacuously.
  const appSources = readdirSync(appDir, { recursive: true })
    .filter((name) => name.endsWith(".js"))
    .map((name) => readFileSync(join(appDir, name), "utf-8"));
  for (const [label, pattern] of forbiddenMarkers) {
    assert.ok(
      appSources.some((source) => pattern.test(source)),
      `forbidden marker ${label} matches no file in dist/app`,
    );
  }

  // The markers and scheduler-chunk identity are the contract. These closures
  // are small today (well under 100 KiB), but no byte ceiling is asserted
  // because shared sources such as private-storage.ts grow independently.
  for (const prefix of ["cli-runtime-", "daemon-control-", "commands-"]) {
    const entry = findChunk(prefix);
    const closure = collectStaticClosure(entry);
    assert.equal(
      closure.includes(schedulesChunk),
      false,
      `${prefix} static closure must not include schedules chunk`,
    );
    for (const file of closure) {
      const source = readFileSync(file, "utf-8");
      for (const [label, pattern] of forbiddenMarkers) {
        assert.doesNotMatch(
          source,
          pattern,
          `${prefix} closure file ${file} must not include ${label}`,
        );
      }
    }
  }
});

test("the Bot SQLite preflight worker ships beside the app bundle", () => {
  assert.ok(existsSync(join(appDir, "sqlite-preflight-worker.js")));
});

test("the memory FTS5 indexer worker ships beside the app bundle", () => {
  assert.ok(existsSync(join(appDir, "memory-fts-indexer-worker.js")));
});

test("the speech worker ships beside the Silero VAD model it trims silence with", () => {
  assert.ok(existsSync(join(appDir, "speech-worker.js")));
  const vad = readFileSync(join(appDir, "speech", "silero_vad.onnx"));
  assert.deepEqual(
    vad,
    readFileSync(join(pkgDir, "..", "..", "resources", "speech", "silero_vad.onnx")),
  );
});

test("pi's docs directory is vendored for auth/model guidance pointers", () => {
  assert.ok(existsSync(join(appDir, "docs", "providers.md")));
  assert.ok(existsSync(join(appDir, "docs", "models.md")));
});

/**
 * The branding patch rewrites pi's dist before bundling; these assertions pin
 * the user-visible outcome in the shipped artifact. If a pi upgrade changes
 * the anchors, scripts/patch-branding.mjs fails the build first — these catch
 * anything that slips past an anchor match.
 */
test("the system prompt presents as Aiden, not Pi", () => {
  const cliBundle = readFileSync(join(appDir, "cli.js"), "utf-8");
  const chunkFiles = readdirSync(join(appDir, "chunks"));
  const chunks = chunkFiles.map((name) => readFileSync(join(appDir, "chunks", name), "utf-8"));
  const everything = [cliBundle, ...chunks].join("\n");
  assert.ok(
    everything.includes("running inside Aiden, a coding agent harness"),
    "system prompt identity",
  );
  assert.ok(
    !everything.includes("inside pi, a coding agent harness"),
    "pi's identity must not ship",
  );
  assert.ok(!everything.includes("Pi documentation (read only"), "pi's docs heading must not ship");
});

test("pi telemetry and attribution are removed, not just disabled", () => {
  const cliBundle = readFileSync(join(appDir, "cli.js"), "utf-8");
  const chunkFiles = readdirSync(join(appDir, "chunks"));
  const chunks = chunkFiles.map((name) => readFileSync(join(appDir, "chunks", name), "utf-8"));
  const everything = [cliBundle, ...chunks].join("\n");
  // The entry forces PI_TELEMETRY=0 as defense-in-depth, and Pi 1.7.0 removed
  // install telemetry upstream while patch-branding.mjs clears client-identity
  // attribution so no Pi attribution headers or report-install pings ship.
  assert.match(
    cliBundle,
    /PI_TELEMETRY["']?\]?\s*=\s*["']0["']/,
    "entry must force PI_TELEMETRY=0",
  );
  assert.ok(
    !everything.includes("reportInstallTelemetry("),
    "install telemetry ping must not ship",
  );
  assert.ok(
    !everything.includes("pi.dev/api/report-install"),
    "the telemetry endpoint must not ship",
  );
  assert.match(
    everything,
    /function getClientIdentity\(\)\{return\{userAgent:"detailed",version:[A-Za-z0-9_$]+,attribution:null\}\}/u,
    "getClientIdentity must clear Pi attribution to null",
  );
  // minifySyntax rewrites `false` / `true` as `!1` / `!0`.
  assert.ok(everything.includes("enableAnalytics:!1"), "upstream analytics must default off");
  assert.ok(!everything.includes("enableAnalytics:!0"), "default-on analytics must not survive");
});

test("a local build carries no PostHog project key", () => {
  for (const entry of readdirSync(appDir, { recursive: true, withFileTypes: true })) {
    if (!entry.isFile() || !entry.name.endsWith(".js")) continue;
    assert.doesNotMatch(
      readFileSync(join(entry.parentPath, entry.name), "utf-8"),
      /phc_[A-Za-z0-9_-]{20,}/u,
      entry.name,
    );
  }
});

test("the bundled MCP docs the model reads describe Aiden's MCP configuration, not Pi's native one", () => {
  const mcp = readFileSync(join(appDir, "docs", "mcp.md"), "utf8");
  assert.match(mcp, /aiden-mcp\.json/);
  assert.match(mcp, /aiden mcp login <id>/);
  const cli = readFileSync(join(appDir, "docs", "cli.md"), "utf8");
  assert.doesNotMatch(cli, /pi mcp (add|login|list|remove|logout)|builtin:mcp/);
  assert.match(cli, /aiden mcp add <server\.json>/);
});
