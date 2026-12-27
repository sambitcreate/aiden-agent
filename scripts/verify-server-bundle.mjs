#!/usr/bin/env node

/**
 * Isolated post-pack verification for attested Aiden server archives.
 *
 * Unpacks aiden-cli-<version>.tgz outside the repository workspace and verifies:
 * 1. SHA256SUMS matches the tarball.
 * 2. Direct extraction carries the synchronized version, rebrand piConfig,
 *    all 4 vendored generative-ui assets, zero .gitignore files, bundled
 *    runtime + host-specific optional node_modules, and zero devDependencies.
 * 3. From the isolated temp directory with AIDEN_ANALYTICS=0:
 *    - cli.js --version prints the expected root version
 *    - runtime externals (@silvia-odwyer/photon-node, quickjs-wasi/quickjs.wasm,
 *      minimatch, sherpa-onnx-node) resolve inside the unpacked archive
 *    - render_artifact executes cleanly against dist/app/generative-ui
 *    - keyed builds embed AIDEN_POSTHOG_PROJECT_KEY and load the PostHog chunk
 * 4. Offline npm install with an empty cache and unreachable registry exits 0
 *    and produces a working install.
 */

import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  readdirSync,
  rmSync,
  statSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const VISUAL_ASSETS = ["chart.umd.min.js", "plotly.min.js", "katex.min.js", "katex.min.css"];

const REQUIRED_BUNDLED_PACKAGES = [
  "@silvia-odwyer/photon-node",
  "minimatch",
  "quickjs-wasi",
  "sherpa-onnx-node",
];

const FORBIDDEN_DEV_PACKAGES = [
  "esbuild",
  "typescript",
  "@earendil-works/pi-coding-agent",
  "posthog-node",
  "typebox",
];

const HOST_SPEECH_PACKAGES = new Map([
  ["linux-x64", "sherpa-onnx-linux-x64"],
  ["linux-arm64", "sherpa-onnx-linux-arm64"],
  ["darwin-arm64", "sherpa-onnx-darwin-arm64"],
]);

function parseArgs(argv) {
  const args = {
    bundleDir: "",
    expectedVersion: "",
    platform: `${process.platform}-${process.arch}`,
    expectKey: false,
    parityApi: "",
  };
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === "--bundle-dir") {
      args.bundleDir = argv[++i] ?? "";
    } else if (arg === "--expected-version") {
      args.expectedVersion = argv[++i] ?? "";
    } else if (arg === "--platform") {
      args.platform = argv[++i] ?? "";
    } else if (arg === "--expect-key") {
      args.expectKey = true;
    } else if (arg === "--parity-api") {
      args.parityApi = argv[++i] ?? "";
    } else {
      throw new Error(`Unknown argument: ${arg}`);
    }
  }
  if (!args.bundleDir) {
    throw new Error("Missing required --bundle-dir <path>");
  }
  return args;
}

function sha256File(filePath) {
  return createHash("sha256").update(readFileSync(filePath)).digest("hex");
}

function runOrThrow(command, args, options) {
  const result = spawnSync(command, args, {
    encoding: "utf8",
    ...options,
  });
  if (result.error) {
    throw new Error(`Failed to execute ${command}: ${result.error.message}`);
  }
  if (result.status !== 0) {
    throw new Error(
      `${command} ${args.join(" ")} exited with status ${result.status}\nSTDOUT:\n${result.stdout}\nSTDERR:\n${result.stderr}`,
    );
  }
  return result;
}

function isolatedEnv(extra = {}) {
  const env = { ...process.env };
  delete env.NODE_PATH;
  delete env.AIDEN_CLI_ENTRY;
  return { ...env, AIDEN_ANALYTICS: "0", ...extra };
}

function assertNoIgnoreFiles(rootDir) {
  for (const entry of readdirSync(rootDir, { recursive: true, withFileTypes: true })) {
    if (!entry.isFile()) continue;
    if (entry.name === ".gitignore" || entry.name === ".npmignore") {
      throw new Error(
        `Unexpected ignore file inside packed app root: ${join(entry.parentPath, entry.name)}`,
      );
    }
  }
}

function verifyExtractedPackage(packageRoot, expectedVersion, platform) {
  const outerManifest = JSON.parse(readFileSync(join(packageRoot, "package.json"), "utf8"));
  assert.equal(outerManifest.name, "aiden-cli");
  assert.equal(outerManifest.version, expectedVersion);

  const appDir = join(packageRoot, "dist", "app");
  const appManifest = JSON.parse(readFileSync(join(appDir, "package.json"), "utf8"));
  assert.equal(appManifest.version, expectedVersion);
  assert.equal(appManifest.type, "module");
  assert.deepEqual(appManifest.piConfig, { name: "aiden", configDir: ".aiden" });

  assertNoIgnoreFiles(appDir);
  for (const asset of VISUAL_ASSETS) {
    const assetPath = join(appDir, "generative-ui", asset);
    assert.ok(existsSync(assetPath), `Missing visual asset in packed archive: ${asset}`);
    assert.ok(statSync(assetPath).size > 0, `Empty visual asset in packed archive: ${asset}`);
  }

  const nodeModulesDir = join(packageRoot, "node_modules");
  for (const dep of REQUIRED_BUNDLED_PACKAGES) {
    const depManifest = join(nodeModulesDir, dep, "package.json");
    assert.ok(existsSync(depManifest), `Missing bundled runtime dependency: ${dep}`);
  }
  const hostSpeechPkg = HOST_SPEECH_PACKAGES.get(platform);
  if (hostSpeechPkg) {
    const speechManifest = join(nodeModulesDir, hostSpeechPkg, "package.json");
    assert.ok(
      existsSync(speechManifest),
      `Missing host optional speech dependency for ${platform}: ${hostSpeechPkg}`,
    );
  }
  for (const devDep of FORBIDDEN_DEV_PACKAGES) {
    assert.equal(
      existsSync(join(nodeModulesDir, devDep)),
      false,
      `Dev dependency must not be bundled in server archive: ${devDep}`,
    );
  }
}

function verifyRuntimeFromIsolatedDir(packageRoot, workDir, expectedVersion) {
  const cliEntry = join(packageRoot, "dist", "app", "cli.js");
  const versionRun = runOrThrow(process.execPath, [cliEntry, "--version"], {
    cwd: workDir,
    env: isolatedEnv(),
  });
  assert.equal(
    versionRun.stdout.trim(),
    expectedVersion,
    `cli.js --version mismatch: expected ${expectedVersion}, got ${versionRun.stdout.trim()}`,
  );

  // Verify all runtime externals used by avatar-worker.ts, bot-durable.ts /
  // schedules.ts, coding-tool-matcher.ts, and local-speech-engine.ts resolve
  // inside the unpacked package without reaching back into the repository.
  const externalsScript = `
    import assert from "node:assert/strict";
    import { existsSync, realpathSync, statSync } from "node:fs";
    import { createRequire } from "node:module";
    import { sep } from "node:path";
    import { pathToFileURL } from "node:url";

    const cliEntry = process.argv[1];
    const packageRoot = realpathSync(process.argv[2]);
    const packagePrefix = packageRoot.endsWith(sep) ? packageRoot : packageRoot + sep;
    const req = createRequire(cliEntry);
    const assertInsideArchive = (resolvedPath, label) => {
      const canonicalPath = realpathSync(resolvedPath);
      assert.ok(
        canonicalPath.startsWith(packagePrefix),
        label + " resolved outside archive: " + canonicalPath + " (expected under " + packagePrefix + ")",
      );
    };

    const photonPath = req.resolve("@silvia-odwyer/photon-node");
    assertInsideArchive(photonPath, "photon-node");
    const photon = await import(pathToFileURL(photonPath).href);
    assert.equal(typeof photon.PhotonImage?.new_from_byteslice, "function");
    assert.equal(typeof photon.crop, "function");
    assert.equal(typeof photon.resize, "function");

    const quickjsWasm = req.resolve("quickjs-wasi/quickjs.wasm");
    assertInsideArchive(quickjsWasm, "quickjs.wasm");
    assert.ok(existsSync(quickjsWasm) && statSync(quickjsWasm).size > 0);

    const minimatchPath = req.resolve("minimatch");
    assertInsideArchive(minimatchPath, "minimatch");
    const { Minimatch } = req(minimatchPath);
    assert.equal(new Minimatch("**/*.ts").match("src/index.ts"), true);

    const sherpaPath = req.resolve("sherpa-onnx-node");
    assertInsideArchive(sherpaPath, "sherpa-onnx-node");
  `;
  runOrThrow(
    process.execPath,
    ["--input-type=module", "-e", externalsScript, cliEntry, packageRoot],
    {
      cwd: workDir,
      env: isolatedEnv(),
    },
  );
}

function verifyRenderArtifactInIsolation(packageRoot, workDir, parityApiPath) {
  if (!existsSync(parityApiPath)) {
    throw new Error(`Missing parity test API for render_artifact smoke check: ${parityApiPath}`);
  }
  const cliEntry = join(packageRoot, "dist", "app", "cli.js");
  const agentDir = mkdtempSync(join(workDir, "agent-"));
  const renderScript = `
    import assert from "node:assert/strict";
    import { readdirSync, readFileSync } from "node:fs";
    import { join } from "node:path";

    const api = await import(process.argv[1]);
    const agentDir = process.argv[2];
    const registered = {};
    api.createArtifactsExtension(agentDir, {
      findBrowser: () => ({ kind: "none" }),
    }).factory({
      on() {},
      registerTool(tool) {
        registered[tool.name] = tool;
      },
    });
    assert.ok(registered.render_artifact, "render_artifact tool was not registered");
    const result = await registered.render_artifact.execute(
      "smoke-call-1",
      {
        title: "Offline Chart Smoke",
        html: "<canvas id=\\"chart\\"></canvas><script>window.__ok = typeof Chart === 'function';</script>",
      },
      undefined,
      () => {},
      { sessionManager: { getSessionId: () => "smoke-session" } },
    );
    assert.ok(result?.content?.[0]?.text, "render_artifact returned no content");
    const artifactsDir = join(agentDir, "artifacts");
    const files = readdirSync(artifactsDir).filter((name) => name.endsWith(".html"));
    assert.equal(files.length, 1, "expected one rendered HTML artifact");
    const html = readFileSync(join(artifactsDir, files[0]), "utf8");
    assert.ok(html.includes("Offline Chart Smoke"), "rendered HTML missing title");
    assert.ok(html.length > 100_000, "rendered HTML missing vendored visualization libraries");
  `;
  runOrThrow(
    process.execPath,
    ["--input-type=module", "-e", renderScript, pathToFileURL(parityApiPath).href, agentDir],
    {
      cwd: workDir,
      env: isolatedEnv({ AIDEN_CLI_ENTRY: cliEntry }),
    },
  );
}

function verifyAnalyticsInIsolation(packageRoot, workDir, projectKey) {
  assert.ok(projectKey, "AIDEN_POSTHOG_PROJECT_KEY must be set when --expect-key is passed");
  const appDir = join(packageRoot, "dist", "app");
  const chunksDir = join(appDir, "chunks");
  const candidates = [
    join(appDir, "cli.js"),
    ...readdirSync(chunksDir)
      .filter((name) => name.endsWith(".js"))
      .map((name) => join(chunksDir, name)),
  ];
  const hasKey = candidates.some((file) => readFileSync(file, "utf8").includes(projectKey));
  assert.ok(hasKey, "Packed server archive does not carry the analytics project key");

  const posthogChunks = readdirSync(chunksDir)
    .filter((name) => name.endsWith(".js"))
    .map((name) => join(chunksDir, name))
    .filter((file) => readFileSync(file, "utf8").includes("us.i.posthog.com"));
  assert.equal(
    posthogChunks.length,
    1,
    `Expected exactly 1 PostHog client chunk, found ${posthogChunks.length}`,
  );
  runOrThrow(
    process.execPath,
    [
      "--input-type=module",
      "-e",
      "await import(process.argv[1])",
      pathToFileURL(posthogChunks[0]).href,
    ],
    {
      cwd: workDir,
      env: isolatedEnv(),
    },
  );
}

function main() {
  const repoRoot = resolve(dirname(fileURLToPath(import.meta.url)), "..");
  const args = parseArgs(process.argv.slice(2));
  const bundleDir = resolve(args.bundleDir);
  const expectedVersion =
    args.expectedVersion ||
    JSON.parse(readFileSync(join(repoRoot, "package.json"), "utf8")).version;
  const parityApiPath = args.parityApi
    ? resolve(args.parityApi)
    : join(repoRoot, "packages", "cli", "dist", "parity-test-api.js");

  const expectedTarballName = `aiden-cli-${expectedVersion}.tgz`;
  const tarballPath = join(bundleDir, expectedTarballName);
  const checksumsPath = join(bundleDir, "SHA256SUMS");
  assert.ok(existsSync(tarballPath), `Missing expected tarball: ${tarballPath}`);
  assert.ok(existsSync(checksumsPath), `Missing SHA256SUMS: ${checksumsPath}`);

  const checksumLines = readFileSync(checksumsPath, "utf8").trim().split(/\r?\n/u).filter(Boolean);
  assert.equal(
    checksumLines.length,
    1,
    `Expected 1 entry in SHA256SUMS, got ${checksumLines.length}`,
  );
  const match = checksumLines[0].match(/^([0-9a-f]{64}) {2}(\S+)$/u);
  assert.ok(match, `Invalid SHA256SUMS entry: ${checksumLines[0]}`);
  const [, recordedHash, recordedFile] = match;
  assert.equal(recordedFile, expectedTarballName, "SHA256SUMS filename mismatch");
  assert.equal(sha256File(tarballPath), recordedHash, "SHA256SUMS digest mismatch");

  const tempBase = process.env.RUNNER_TEMP || tmpdir();
  const sandbox = mkdtempSync(join(tempBase, "aiden-server-verify-"));
  try {
    // 1. Direct extraction verification in isolation.
    const extractDir = join(sandbox, "extracted");
    mkdirSync(extractDir, { recursive: true });
    runOrThrow("tar", ["-xzf", tarballPath, "-C", extractDir], {
      cwd: extractDir,
      env: isolatedEnv(),
    });
    const extractedPkg = join(extractDir, "package");
    verifyExtractedPackage(extractedPkg, expectedVersion, args.platform);
    verifyRuntimeFromIsolatedDir(extractedPkg, extractDir, expectedVersion);
    verifyRenderArtifactInIsolation(extractedPkg, extractDir, parityApiPath);
    if (args.expectKey) {
      verifyAnalyticsInIsolation(
        extractedPkg,
        extractDir,
        process.env.AIDEN_POSTHOG_PROJECT_KEY?.trim() ?? "",
      );
    }

    // 2. Offline npm install verification with an empty cache and unreachable registry.
    const offlineDir = join(sandbox, "offline-install");
    const emptyCacheDir = join(sandbox, "empty-npm-cache");
    mkdirSync(offlineDir, { recursive: true });
    mkdirSync(emptyCacheDir, { recursive: true });
    writeFileSync(
      join(offlineDir, "package.json"),
      `${JSON.stringify({ name: "aiden-offline-smoke", private: true })}\n`,
    );
    const npmCmd = process.platform === "win32" ? "npm.cmd" : "npm";
    runOrThrow(
      npmCmd,
      [
        "install",
        "--offline",
        "--ignore-scripts",
        "--omit=dev",
        "--cache",
        emptyCacheDir,
        tarballPath,
      ],
      {
        cwd: offlineDir,
        env: isolatedEnv({
          npm_config_cache: emptyCacheDir,
          npm_config_registry: "http://127.0.0.1:1",
        }),
      },
    );
    const installedPkg = join(offlineDir, "node_modules", "aiden-cli");
    verifyExtractedPackage(installedPkg, expectedVersion, args.platform);
    verifyRuntimeFromIsolatedDir(installedPkg, offlineDir, expectedVersion);

    console.log(
      `Verified ${expectedTarballName} (${args.platform}): checksums, direct extraction, visuals, externals, and offline install passed.`,
    );
  } finally {
    rmSync(sandbox, { recursive: true, force: true });
  }
}

main();
