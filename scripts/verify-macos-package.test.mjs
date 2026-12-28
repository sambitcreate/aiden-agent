import assert from "node:assert/strict";
import {
  chmod,
  cp,
  mkdir,
  mkdtemp,
  readFile,
  realpath,
  rename,
  rm,
  symlink,
  truncate,
  unlink,
  writeFile,
} from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { createPackage, createPackageWithOptions } from "@electron/asar";
import { build } from "esbuild";
import { electronBuildOptions } from "./build-electron.mjs";
import {
  compactModelCatalog,
  preparePackagedModelCatalog,
} from "./prepare-packaged-model-catalog.mjs";
import {
  assertByteForByteMatch,
  assertComputerUseBundleExecutable,
  assertComputerUseExecutableMode,
  assertComputerUseMachOMinimum,
  assertComputerUseMinimumSystemVersion,
  assertDeveloperIdSignature,
  assertElectronEntitlements,
  assertElectronHelperEntitlements,
  assertFormFillHelperEntitlements,
  assertExactUniversalArchitectures,
  assertMinimalComputerUseEntitlements,
  assertMacOSArchitectureMinimum,
  assertMatchingHostCodeHashes,
  assertPackagedMainBundleEntries,
  assertPackagedModelCatalogEntries,
  assertSlimPackagedEntries,
  assertPackagedSubagentInferenceWorkerEntries,
  assertPackagedLocalSpeechWorkerEntries,
  assertPackagedSqlitePreflightWorkerEntries,
  assertPackagedNodePtyHelperEntries,
  assertNodePtySpawnHelperMode,
  assertSamePackagedArtifactIdentity,
  assertHardenedRuntime,
  assertRegularFile,
  requiresReleaseVerification,
  verifyExactComputerUseHelperTree,
  verifyPackagedMainBundle,
  verifyPackagedModelCatalogResources,
  verifyPackagedSlimness,
  verifyPackagedSubagentInferenceWorker,
  verifyPackagedLocalSpeechWorker,
  verifyPackagedSqlitePreflightWorker,
  verifyPackagedMetalSpeechEngine,
  PACKAGED_METAL_SPEECH_ENTRIES,
  verifyPackagedSpeechResources,
  PACKAGED_DESIGN_BOARD_RUNNER_ENTRY,
  PACKAGED_DESIGN_BOARD_RUNNER_RESOURCE_FILES,
  verifyPackagedDesignAppTemplate,
  verifyPackagedDesignBoardRunner,
  verifyPackagedDesignBoardRunnerResources,
  PACKAGED_DESIGN_APP_TEMPLATE_FILES,
  verifyPackagedVccWorker,
  verifyPackagedNodePtyResources,
  verifyPackagedGenerativeUiLibraries,
  verifyReviewedComputerUseInfoPlist,
  assertLumeArchitecture,
  assertLumeEntitlements,
  verifyPackagedLume,
  verifyPackagedLinuxGuestDriver,
  verifyPackagedDesignMdLinter,
  PACKAGED_DESIGN_MD_ENTRIES,
  DESIGN_MD_ONLY_DEPENDENCIES,
} from "./verify-macos-package.mjs";
import { packagedLinuxGuestDriverPaths } from "./computer-use-signing-pins.mjs";
import {
  LUME_APP_TREE,
  LUME_ARTIFACT_PROVENANCE,
  lumeRequirement,
  packagedLumePaths,
} from "./bot-computers-lume-pins.mjs";

async function createComputerUseHelperTree(root) {
  const contents = path.join(root, "Contents");
  const macOS = path.join(contents, "MacOS");
  const resources = path.join(contents, "Resources");
  const signature = path.join(contents, "_CodeSignature");
  await Promise.all([
    mkdir(macOS, { recursive: true }),
    mkdir(resources, { recursive: true }),
    mkdir(signature, { recursive: true }),
  ]);
  await Promise.all([
    writeFile(path.join(contents, "Info.plist"), "reviewed plist", "utf8"),
    writeFile(path.join(macOS, "aiden-cua-broker"), "broker", "utf8"),
    writeFile(path.join(macOS, "cua-driver"), "driver", "utf8"),
    writeFile(path.join(resources, "LICENSE.cua-driver.md"), "license", "utf8"),
    writeFile(path.join(resources, "cua-driver-artifact.json"), "{}", "utf8"),
    writeFile(path.join(signature, "CodeResources"), "signature", "utf8"),
  ]);
}

function modelCatalogFixture() {
  return {
    openai: {
      models: {
        "openai/example": {
          name: "Example",
          modalities: { input: ["text"], output: ["text"] },
          limit: { context: 128_000, output: 16_000 },
        },
      },
    },
  };
}

test("package verifier rejects symlinked Computer Use resources", async () => {
  const temporaryRoot = await mkdtemp(path.join(os.tmpdir(), "aiden-cua-package-file-"));
  const root = await realpath(temporaryRoot);
  const reviewed = path.join(root, "reviewed");
  const substituted = path.join(root, "substituted");
  try {
    await writeFile(reviewed, "reviewed\n", "utf8");
    await symlink(reviewed, substituted);
    await assert.doesNotReject(assertRegularFile(reviewed));
    await assert.rejects(assertRegularFile(substituted), /regular non-symlinked package file/);
  } finally {
    await rm(temporaryRoot, { recursive: true, force: true });
  }
});

test("package verifier requires regular non-empty Generative UI host libraries", async () => {
  const temporaryRoot = await mkdtemp(path.join(os.tmpdir(), "aiden-generative-ui-package-"));
  const root = await realpath(temporaryRoot);
  const app = path.join(root, "Aiden Agent.app");
  const directory = path.join(app, "Contents", "Resources", "generative-ui");
  const filenames = ["chart.umd.min.js", "plotly.min.js", "katex.min.js", "katex.min.css"];
  try {
    await mkdir(directory, { recursive: true });
    await Promise.all(
      filenames.map((filename) => writeFile(path.join(directory, filename), filename)),
    );
    await assert.doesNotReject(verifyPackagedGenerativeUiLibraries(app));

    await writeFile(path.join(directory, "plotly.min.js"), "");
    await assert.rejects(verifyPackagedGenerativeUiLibraries(app), /library is empty/iu);
    await writeFile(path.join(directory, "plotly.min.js"), "plotly");

    await unlink(path.join(directory, "katex.min.js"));
    await symlink(path.join(directory, "plotly.min.js"), path.join(directory, "katex.min.js"));
    await assert.rejects(
      verifyPackagedGenerativeUiLibraries(app),
      /regular non-symlinked package file/iu,
    );
  } finally {
    await rm(temporaryRoot, { recursive: true, force: true });
  }
});

test("package verifier requires byte-identical Computer Use provenance and notice files", () => {
  assert.doesNotThrow(() =>
    assertByteForByteMatch(Buffer.from("reviewed\n"), Buffer.from("reviewed\n"), "notice"),
  );
  assert.throws(
    () => assertByteForByteMatch(Buffer.from("substituted\n"), Buffer.from("reviewed\n"), "notice"),
    /differs from the reviewed copy/,
  );
});

test("package verifier validates split main-process chunks, relative imports, and absence of source maps", async () => {
  assert.doesNotThrow(() =>
    assertPackagedMainBundleEntries(["/build/main/index.js", "/build/main/chunk-ABCD1234.js"]),
  );
  assert.throws(
    () => assertPackagedMainBundleEntries(["/build/main/chunk-ABCD1234.js"]),
    /missing \/build\/main\/index\.js/u,
  );
  assert.throws(
    () => assertPackagedMainBundleEntries(["/build/main/index.js"]),
    /missing split main-process chunks/u,
  );
  assert.throws(
    () =>
      assertPackagedMainBundleEntries([
        "/build/main/index.js",
        "/build/main/chunk-ABCD1234.js",
        "/build/main/chunk-ABCD1234.js.map",
      ]),
    /must not include main-process source maps/u,
  );

  const temporaryRoot = await mkdtemp(path.join(os.tmpdir(), "aiden-main-bundle-asar-"));
  const root = await realpath(temporaryRoot);
  try {
    const validSource = path.join(root, "valid");
    await mkdir(path.join(validSource, "build", "main"), { recursive: true });
    await Promise.all([
      writeFile(
        path.join(validSource, "build", "main", "index.js"),
        'import { boot } from "./chunk-BOOT1234.js";\nexport async function lazy() { return import("./chunk-LAZY5678.js"); }\nboot();\n',
        "utf8",
      ),
      writeFile(
        path.join(validSource, "build", "main", "chunk-BOOT1234.js"),
        "export const SOURCE_MAP_PATTERN = /\\/\\/[#@]\\s*sourceMappingURL=(\\S+)/gu;\nexport function boot() { return SOURCE_MAP_PATTERN; }\n",
        "utf8",
      ),
      writeFile(
        path.join(validSource, "build", "main", "chunk-LAZY5678.js"),
        "export const feature = 42;\n",
        "utf8",
      ),
    ]);
    const validAsar = path.join(root, "valid.asar");
    await createPackage(validSource, validAsar);
    await assert.doesNotReject(verifyPackagedMainBundle(validAsar));

    const brokenImportSource = path.join(root, "broken-import");
    await mkdir(path.join(brokenImportSource, "build", "main"), { recursive: true });
    await Promise.all([
      writeFile(
        path.join(brokenImportSource, "build", "main", "index.js"),
        'export const load = () => import("./chunk-MISSING.js");\n',
        "utf8",
      ),
      writeFile(
        path.join(brokenImportSource, "build", "main", "chunk-PRESENT1.js"),
        "export const ok = true;\n",
        "utf8",
      ),
    ]);
    const brokenImportAsar = path.join(root, "broken-import.asar");
    await createPackage(brokenImportSource, brokenImportAsar);
    await assert.rejects(
      verifyPackagedMainBundle(brokenImportAsar),
      /imports missing chunk \/build\/main\/chunk-MISSING\.js/u,
    );

    const referencedMapSource = path.join(root, "referenced-map");
    await mkdir(path.join(referencedMapSource, "build", "main"), { recursive: true });
    await Promise.all([
      writeFile(
        path.join(referencedMapSource, "build", "main", "index.js"),
        'import "./chunk-MAPPED12.js";\n',
        "utf8",
      ),
      writeFile(
        path.join(referencedMapSource, "build", "main", "chunk-MAPPED12.js"),
        "export const x = 1;\n//# sourceMappingURL=chunk-MAPPED12.js.map\n",
        "utf8",
      ),
    ]);
    const referencedMapAsar = path.join(root, "referenced-map.asar");
    await createPackage(referencedMapSource, referencedMapAsar);
    await assert.rejects(
      verifyPackagedMainBundle(referencedMapAsar),
      /must not reference a source map/u,
    );

    const unpackedChunkAsar = path.join(root, "unpacked-chunk.asar");
    await createPackageWithOptions(validSource, unpackedChunkAsar, {
      unpack: "**/chunk-LAZY5678.js",
    });
    await assert.rejects(
      verifyPackagedMainBundle(unpackedChunkAsar),
      /must be a bounded packed regular file: \/build\/main\/chunk-LAZY5678\.js/u,
    );
  } finally {
    await rm(temporaryRoot, { recursive: true, force: true });
  }
});

test("package verifier requires the models.dev snapshot", async () => {
  assert.doesNotThrow(() =>
    assertPackagedModelCatalogEntries(["/resources/model-capabilities.json"]),
  );
  assert.throws(() => assertPackagedModelCatalogEntries([]), /missing the models.dev/u);

  const temporaryRoot = await mkdtemp(path.join(os.tmpdir(), "aiden-model-catalog-asar-"));
  const root = await realpath(temporaryRoot);
  const source = path.join(root, "source");
  const resources = path.join(source, "resources");
  const acceptedAsar = path.join(root, "accepted.asar");
  const malformedAsar = path.join(root, "malformed.asar");
  try {
    await mkdir(resources, { recursive: true });
    await writeFile(
      path.join(resources, "model-capabilities.json"),
      JSON.stringify(modelCatalogFixture()),
      "utf8",
    );
    await createPackage(source, acceptedAsar);
    await assert.doesNotReject(verifyPackagedModelCatalogResources(acceptedAsar));

    const sourceCatalog = path.join(root, "committed-model-capabilities.json");
    await writeFile(sourceCatalog, `${JSON.stringify(modelCatalogFixture(), null, 2)}\n`, "utf8");
    await assert.doesNotReject(
      verifyPackagedModelCatalogResources(acceptedAsar, { expectedSourcePath: sourceCatalog }),
    );
    const driftedCatalog = modelCatalogFixture();
    driftedCatalog.openai.models["openai/example"].limit.context = 64_000;
    const driftedSource = path.join(root, "drifted-model-capabilities.json");
    await writeFile(driftedSource, `${JSON.stringify(driftedCatalog, null, 2)}\n`, "utf8");
    await assert.rejects(
      verifyPackagedModelCatalogResources(acceptedAsar, { expectedSourcePath: driftedSource }),
      /digest .* does not match the committed source snapshot/u,
    );

    await writeFile(
      path.join(resources, "model-capabilities.json"),
      `${JSON.stringify(modelCatalogFixture(), null, 2)}\n`,
      "utf8",
    );
    const uncompactAsar = path.join(root, "uncompact.asar");
    await createPackage(source, uncompactAsar);
    await assert.rejects(
      verifyPackagedModelCatalogResources(uncompactAsar),
      /must be compact JSON/u,
    );

    await writeFile(
      path.join(resources, "model-capabilities.json"),
      JSON.stringify({
        openai: { models: { broken: { name: "Broken", modalities: { input: { length: 1 } } } } },
      }),
      "utf8",
    );
    await createPackage(source, malformedAsar);
    await assert.rejects(
      verifyPackagedModelCatalogResources(malformedAsar),
      /modalities\.input must be a string array/u,
    );
  } finally {
    await rm(temporaryRoot, { recursive: true, force: true });
  }
});

test("packaging compacts the validated snapshot without changing its model data or source", async () => {
  const temporaryRoot = await mkdtemp(path.join(os.tmpdir(), "aiden-packaged-model-catalog-"));
  const root = await realpath(temporaryRoot);
  const source = path.join(root, "model-capabilities.json");
  const destination = path.join(root, "build", "model-capabilities.json");
  const pretty = `${JSON.stringify(modelCatalogFixture(), null, 2)}\n`;
  try {
    await writeFile(source, pretty, "utf8");
    const sizes = await preparePackagedModelCatalog({ source, destination });
    const compact = await readFile(destination, "utf8");
    assert.deepEqual(JSON.parse(compact), JSON.parse(pretty));
    assert.equal(compact, JSON.stringify(modelCatalogFixture()));
    assert.equal(await readFile(source, "utf8"), pretty);
    assert.equal(sizes.sourceBytes, Buffer.byteLength(pretty));
    assert.equal(sizes.packagedBytes, Buffer.byteLength(compact));

    await writeFile(source, "{}", "utf8");
    await assert.rejects(preparePackagedModelCatalog({ source, destination }), /empty catalog/u);
    assert.equal(await readFile(destination, "utf8"), compact);
    assert.throws(() => compactModelCatalog("not JSON"), SyntaxError);
  } finally {
    await rm(temporaryRoot, { recursive: true, force: true });
  }
});

test("package verifier rejects source maps, declarations, esbuild, and lockfile dev-only packages", async () => {
  const temporaryRoot = await mkdtemp(path.join(os.tmpdir(), "aiden-slim-asar-"));
  const root = await realpath(temporaryRoot);
  const source = path.join(root, "source");
  const lockfilePath = path.join(root, "package-lock.json");
  const lockfile = {
    lockfileVersion: 3,
    packages: {
      "": { name: "fixture" },
      "node_modules/yaml": { version: "2.0.0" },
      "node_modules/react": { version: "19.0.0", dev: true },
      // A dev-only top-level copy and a production nested copy of one name:
      // electron-builder may hoist the production copy to the top.
      "node_modules/semver": { version: "7.8.5", dev: true },
      "node_modules/electron-updater/node_modules/semver": { version: "7.7.4" },
    },
  };
  const manifest = (name, version) => `${JSON.stringify({ name, version })}\n`;
  const write = async (relative, contents = "{}\n") => {
    await mkdir(path.dirname(path.join(source, relative)), { recursive: true });
    await writeFile(path.join(source, relative), contents, "utf8");
  };
  try {
    await writeFile(lockfilePath, JSON.stringify(lockfile), "utf8");
    await write("build/main/index.js", "export {};\n");
    await write("node_modules/yaml/package.json", manifest("yaml", "2.0.0"));
    await write("node_modules/yaml/dist/esm/package.json", '{"type":"module"}\n');
    await write("node_modules/semver/package.json", manifest("semver", "7.7.4"));
    const accepted = path.join(root, "accepted.asar");
    await createPackage(source, accepted);
    await assert.doesNotReject(verifyPackagedSlimness(accepted, lockfilePath));

    const rejections = [
      ["build/main/index.js.map", "{}\n", /source map \/build\/main\/index\.js\.map/u],
      ["node_modules/yaml/dist/index.d.ts", "{}\n", /type declaration/u],
      ["node_modules/esbuild/package.json", manifest("esbuild", "0.28.2"), /esbuild toolchain/u],
      ["node_modules/@esbuild/darwin-arm64/bin/esbuild", "{}\n", /esbuild toolchain/u],
      [
        "node_modules/react/package.json",
        manifest("react", "19.0.0"),
        /development-only package react@19\.0\.0/u,
      ],
    ];
    for (const [index, [relative, contents, expected]] of rejections.entries()) {
      await write(relative, contents);
      const rejected = path.join(root, `rejected-${index}.asar`);
      await createPackage(source, rejected);
      await assert.rejects(verifyPackagedSlimness(rejected, lockfilePath), expected, relative);
      await rm(path.join(source, relative));
    }

    await write("node_modules/semver/package.json", manifest("semver", "7.8.5"));
    const devSemver = path.join(root, "dev-semver.asar");
    await createPackage(source, devSemver);
    await assert.rejects(verifyPackagedSlimness(devSemver, lockfilePath), /semver@7\.8\.5/u);
  } finally {
    await rm(temporaryRoot, { recursive: true, force: true });
  }

  const many = Array.from({ length: 8 }, (_, index) => `/build/renderer/chunk-${index}.js.map`);
  assert.throws(() => assertSlimPackagedEntries(many), /and 3 more/u);
});

function lockdownBootstrap({
  importRuntimeFirst = false,
  sync = true,
  freezePromises = true,
} = {}) {
  const runtime = 'await import("./subagent-inference-worker-runtime.js");\n';
  return [
    'import childProcess from "node:child_process";',
    'import { syncBuiltinESMExports } from "node:module";',
    importRuntimeFirst ? runtime : "",
    'const disabled = () => { throw new Error("Provider credential subprocesses are disabled."); };',
    'for (const name of ["exec", "execFile", "execFileSync", "execSync", "fork", "spawn", "spawnSync"]) {',
    "  Object.defineProperty(childProcess, name, { value: disabled, configurable: false, writable: false });",
    "}",
    `const promises = { exec: disabled, execFile: disabled, fork: disabled, spawn: disabled };`,
    `Object.defineProperty(childProcess, "promises", { value: ${freezePromises ? "Object.freeze(promises)" : "promises"}, configurable: false, writable: false });`,
    sync ? "syncBuiltinESMExports();" : "",
    importRuntimeFirst ? "" : runtime,
  ].join("\n");
}

async function buildSubagentBootstrap(production) {
  const options = electronBuildOptions({ production }).find(
    (candidate) => candidate.outfile === "build/main/subagent-inference-worker.js",
  );
  assert.ok(options, "subagent inference bootstrap bundle options exist");
  // write: false keeps the real option set (output name, maps) but returns the
  // bundle in memory instead of touching build/.
  const result = await build({ ...options, write: false, logLevel: "silent" });
  return result.outputFiles.find((file) => file.path.endsWith("subagent-inference-worker.js")).text;
}

test("package verifier requires a bounded packed subagent inference worker", async () => {
  assert.doesNotThrow(() =>
    assertPackagedSubagentInferenceWorkerEntries([
      "/build/main/subagent-inference-worker.js",
      "/build/main/subagent-inference-worker-runtime.js",
    ]),
  );
  assert.throws(
    () => assertPackagedSubagentInferenceWorkerEntries([]),
    /missing the subagent inference worker/u,
  );
  const temporaryRoot = await mkdtemp(path.join(os.tmpdir(), "aiden-inference-worker-asar-"));
  const root = await realpath(temporaryRoot);
  const source = path.join(root, "source");
  const workerDirectory = path.join(source, "build", "main");
  let fixture = 0;
  const packBootstrap = async (bootstrap, options) => {
    await writeFile(path.join(workerDirectory, "subagent-inference-worker.js"), bootstrap);
    const asar = path.join(root, `fixture-${(fixture += 1)}.asar`);
    await (options ? createPackageWithOptions(source, asar, options) : createPackage(source, asar));
    return asar;
  };
  try {
    await mkdir(workerDirectory, { recursive: true });
    await writeFile(
      path.join(workerDirectory, "subagent-inference-worker-runtime.js"),
      "export {};\n",
    );

    // The real bootstrap passes whether the build keeps it readable or minifies it.
    for (const production of [false, true]) {
      await assert.doesNotReject(
        verifyPackagedSubagentInferenceWorker(
          await packBootstrap(await buildSubagentBootstrap(production)),
        ),
        `${production ? "production" : "development"} bootstrap`,
      );
    }

    const rejections = [
      [
        lockdownBootstrap({ importRuntimeFirst: true }),
        /Reachable from the provider runtime: exec, execFile/u,
      ],
      [lockdownBootstrap({ sync: false }), /import \{ spawn \}/u],
      [lockdownBootstrap({ freezePromises: false }), /promises\.exec/u],
      [lockdownBootstrap().replace(/await import\(.*\n/u, ""), /never loaded the runtime/u],
      [
        `${lockdownBootstrap()}\nimport "@earendil-works/pi-ai/providers/all";\n`,
        /bundled provider modules/u,
      ],
    ];
    for (const [bootstrap, reason] of rejections) {
      const asar = await packBootstrap(bootstrap);
      await assert.rejects(verifyPackagedSubagentInferenceWorker(asar), (error) => {
        assert.match(error.message, /disable subprocesses before loading providers/u);
        assert.match(error.message, reason);
        return true;
      });
    }

    const unpackedAsar = await packBootstrap(lockdownBootstrap(), {
      unpack: "**/subagent-inference-worker-runtime.js",
    });
    await assert.rejects(
      verifyPackagedSubagentInferenceWorker(unpackedAsar),
      /bounded packed regular file/u,
    );
  } finally {
    await rm(temporaryRoot, { recursive: true, force: true });
  }
});

test("package verifier requires a packed on-device transcription worker", async () => {
  assert.doesNotThrow(() =>
    assertPackagedLocalSpeechWorkerEntries(["/build/main/local-speech-worker.js"]),
  );
  assert.throws(() => assertPackagedLocalSpeechWorkerEntries([]), /transcription worker/u);
  const temporaryRoot = await mkdtemp(path.join(os.tmpdir(), "aiden-local-speech-worker-asar-"));
  const root = await realpath(temporaryRoot);
  const source = path.join(root, "source");
  const workerDirectory = path.join(source, "build", "main");
  try {
    await mkdir(workerDirectory, { recursive: true });
    await writeFile(path.join(workerDirectory, "local-speech-worker.js"), "export {};\n");
    const packedAsar = path.join(root, "packed.asar");
    await createPackage(source, packedAsar);
    await assert.doesNotReject(verifyPackagedLocalSpeechWorker(packedAsar));
  } finally {
    await rm(temporaryRoot, { recursive: true, force: true });
  }
});

test("package verifier requires the Metal speech libraries to be ASAR-unpacked", async () => {
  const temporaryRoot = await mkdtemp(path.join(os.tmpdir(), "aiden-metal-speech-asar-"));
  const root = await realpath(temporaryRoot);
  const source = path.join(root, "source");
  try {
    for (const entry of PACKAGED_METAL_SPEECH_ENTRIES) {
      await mkdir(path.dirname(path.join(source, entry)), { recursive: true });
      await writeFile(path.join(source, entry), "mach-o");
    }
    const packed = path.join(root, "packed.asar");
    await createPackage(source, packed);
    await assert.rejects(verifyPackagedMetalSpeechEngine(packed), /ASAR-unpacked/u);

    const unpacked = path.join(root, "unpacked.asar");
    await createPackageWithOptions(source, unpacked, { unpack: "**/{*.dylib,*.node}" });
    await assert.doesNotReject(verifyPackagedMetalSpeechEngine(unpacked));

    await writeFile(path.join(`${unpacked}.unpacked`, PACKAGED_METAL_SPEECH_ENTRIES[0]), "");
    await assert.rejects(verifyPackagedMetalSpeechEngine(unpacked), /empty/u);
  } finally {
    await rm(temporaryRoot, { recursive: true, force: true });
  }
});

test("package verifier requires the bundled Silero VAD model", async () => {
  const temporaryRoot = await mkdtemp(path.join(os.tmpdir(), "aiden-speech-resources-"));
  const resources = await realpath(temporaryRoot);
  try {
    await assert.rejects(verifyPackagedSpeechResources(resources));
    await mkdir(path.join(resources, "speech"));
    await writeFile(path.join(resources, "speech", "silero_vad.onnx"), "");
    await assert.rejects(verifyPackagedSpeechResources(resources), /empty/u);
    await writeFile(path.join(resources, "speech", "silero_vad.onnx"), "onnx");
    await assert.doesNotReject(verifyPackagedSpeechResources(resources));
  } finally {
    await rm(temporaryRoot, { recursive: true, force: true });
  }
});

test("package verifier requires the design app template's files, its scripts-off .npmrc and its marker (3d)", async () => {
  const temporaryRoot = await mkdtemp(path.join(os.tmpdir(), "aiden-design-app-template-"));
  const resources = await realpath(temporaryRoot);
  const template = path.join(resources, "design-app-template");
  const source = fileURLToPath(new URL("../resources/design-app-template/", import.meta.url));
  try {
    await assert.rejects(
      verifyPackagedDesignAppTemplate(resources),
      /template file must be a regular non-symlinked file: package\.json/u,
      "a missing template",
    );
    await cp(source, template, {
      recursive: true,
      filter: (from) => !from.includes(`${path.sep}node_modules`),
    });
    await assert.doesNotReject(
      verifyPackagedDesignAppTemplate(resources),
      "the repo's own template passes",
    );
    for (const name of PACKAGED_DESIGN_APP_TEMPLATE_FILES) {
      const file = path.join(template, ...name.split("/"));
      const saved = await readFile(file);
      await rm(file);
      await assert.rejects(
        verifyPackagedDesignAppTemplate(resources),
        new RegExp(`regular non-symlinked file: ${name.replaceAll(".", "\\.")}$`, "u"),
        `without ${name}`,
      );
      await symlink(path.join(source, ...name.split("/")), file);
      await assert.rejects(
        verifyPackagedDesignAppTemplate(resources),
        /template file must be a regular non-symlinked/u,
        `${name} as a link`,
      );
      await rm(file);
      await writeFile(file, saved);
    }
    await writeFile(path.join(template, ".npmrc"), "# ignore-scripts=true\nfund=false\n");
    await assert.rejects(verifyPackagedDesignAppTemplate(resources), /ignore-scripts=true/u);
    await writeFile(path.join(template, ".npmrc"), "ignore-scripts=true\n");
    const pkg = JSON.parse(await readFile(path.join(template, "package.json"), "utf8"));
    await writeFile(
      path.join(template, "package.json"),
      JSON.stringify({ ...pkg, aiden: { designApp: true } }),
    );
    await assert.rejects(verifyPackagedDesignAppTemplate(resources), /designApp/u);
  } finally {
    await rm(temporaryRoot, { recursive: true, force: true });
  }
});

test("package verifier requires the design board runner resources, scripts-off .npmrc, exact pins without react, and valid shims (6b, S421, m3)", async () => {
  const temporaryRoot = await mkdtemp(path.join(os.tmpdir(), "aiden-design-board-runner-res-"));
  const resources = await realpath(temporaryRoot);
  const runnerDir = path.join(resources, "design-board-runner");
  const source = fileURLToPath(new URL("../resources/design-board-runner/", import.meta.url));
  try {
    await assert.rejects(
      verifyPackagedDesignBoardRunnerResources(resources),
      /runner resource file must be a regular non-symlinked file: package\.json/u,
      "missing runner resources",
    );
    await cp(source, runnerDir, {
      recursive: true,
      filter: (from) => !from.includes(`${path.sep}node_modules`),
    });
    await assert.doesNotReject(
      verifyPackagedDesignBoardRunnerResources(resources),
      "the repo's own runner resources pass",
    );

    for (const name of PACKAGED_DESIGN_BOARD_RUNNER_RESOURCE_FILES) {
      const file = path.join(runnerDir, ...name.split("/"));
      const saved = await readFile(file);
      await rm(file);
      await assert.rejects(
        verifyPackagedDesignBoardRunnerResources(resources),
        new RegExp(`regular non-symlinked file: ${name.replaceAll(".", "\\.")}$`, "u"),
        `without ${name}`,
      );
      await symlink(path.join(source, ...name.split("/")), file);
      await assert.rejects(
        verifyPackagedDesignBoardRunnerResources(resources),
        /runner resource file must be a regular non-symlinked/u,
        `${name} as symlink`,
      );
      await rm(file);
      await writeFile(file, saved);
    }

    await writeFile(path.join(runnerDir, ".npmrc"), "# ignore-scripts=true\nfund=false\n");
    await assert.rejects(
      verifyPackagedDesignBoardRunnerResources(resources),
      /ignore-scripts=true/u,
    );
    await writeFile(path.join(runnerDir, ".npmrc"), "ignore-scripts=true\n");

    const pkg = JSON.parse(await readFile(path.join(runnerDir, "package.json"), "utf8"));
    await writeFile(
      path.join(runnerDir, "package.json"),
      JSON.stringify({ ...pkg, dependencies: { ...pkg.dependencies, react: "19.2.7" } }),
    );
    await assert.rejects(
      verifyPackagedDesignBoardRunnerResources(resources),
      /must not pin react/u,
    );

    await writeFile(
      path.join(runnerDir, "package.json"),
      JSON.stringify({ ...pkg, dependencies: { ...pkg.dependencies, vite: "^8.3.5" } }),
    );
    await assert.rejects(
      verifyPackagedDesignBoardRunnerResources(resources),
      /exact vite 8\.3\.5/u,
    );
    await writeFile(path.join(runnerDir, "package.json"), JSON.stringify(pkg));

    const linkShim = path.join(runnerDir, "shims", "next", "link.mjs");
    const savedShim = await readFile(linkShim);
    await writeFile(linkShim, "export default function ( { broken syntax\n");
    await assert.rejects(
      verifyPackagedDesignBoardRunnerResources(resources),
      /failed node --check/u,
    );
    await writeFile(linkShim, savedShim);
  } finally {
    await rm(temporaryRoot, { recursive: true, force: true });
  }
});

test("package verifier rejects directory, symlink, and unpacked catalog entries", async () => {
  const temporaryRoot = await mkdtemp(path.join(os.tmpdir(), "aiden-model-catalog-entry-"));
  const root = await realpath(temporaryRoot);
  const source = path.join(root, "source");
  const resources = path.join(source, "resources");
  const catalog = path.join(resources, "model-capabilities.json");
  try {
    await mkdir(catalog, { recursive: true });
    const directoryAsar = path.join(root, "directory.asar");
    await createPackage(source, directoryAsar);
    await assert.rejects(
      verifyPackagedModelCatalogResources(directoryAsar),
      /packed regular file/u,
    );

    await rm(catalog, { recursive: true, force: true });
    const target = path.join(resources, "catalog-target.json");
    await writeFile(target, `${JSON.stringify(modelCatalogFixture())}\n`, "utf8");
    await symlink("catalog-target.json", catalog);
    const symlinkAsar = path.join(root, "symlink.asar");
    await createPackage(source, symlinkAsar);
    await assert.rejects(verifyPackagedModelCatalogResources(symlinkAsar), /packed regular file/u);

    await unlink(catalog);
    await writeFile(catalog, `${JSON.stringify(modelCatalogFixture())}\n`, "utf8");
    const unpackedAsar = path.join(root, "unpacked.asar");
    await createPackageWithOptions(source, unpackedAsar, {
      unpack: "**/model-capabilities.json",
    });
    await assert.rejects(verifyPackagedModelCatalogResources(unpackedAsar), /packed regular file/u);
  } finally {
    await rm(temporaryRoot, { recursive: true, force: true });
  }
});

test("package verifier requires unpacked executable node-pty helpers for both macOS architectures", async () => {
  const expectedEntries = [
    "/node_modules/node-pty/prebuilds/darwin-arm64/spawn-helper",
    "/node_modules/node-pty/prebuilds/darwin-x64/spawn-helper",
  ];
  assert.doesNotThrow(() => assertPackagedNodePtyHelperEntries(expectedEntries));
  assert.throws(
    () => assertPackagedNodePtyHelperEntries(expectedEntries.slice(0, 1)),
    /missing node-pty spawn-helper entries.*darwin-x64/u,
  );
  assert.doesNotThrow(() => assertNodePtySpawnHelperMode(0o100755, "spawn-helper"));
  assert.throws(
    () => assertNodePtySpawnHelperMode(0o100644, "spawn-helper"),
    /spawn-helper mode 0755/u,
  );

  const temporaryRoot = await mkdtemp(path.join(os.tmpdir(), "aiden-node-pty-asar-"));
  const root = await realpath(temporaryRoot);
  const source = path.join(root, "source");
  const armHelper = path.join(
    source,
    "node_modules",
    "node-pty",
    "prebuilds",
    "darwin-arm64",
    "spawn-helper",
  );
  const x64Helper = path.join(
    source,
    "node_modules",
    "node-pty",
    "prebuilds",
    "darwin-x64",
    "spawn-helper",
  );
  const unpackedAsar = path.join(root, "unpacked.asar");
  const packedAsar = path.join(root, "packed.asar");
  try {
    await Promise.all([
      mkdir(path.dirname(armHelper), { recursive: true }),
      mkdir(path.dirname(x64Helper), { recursive: true }),
    ]);
    await Promise.all([
      writeFile(armHelper, "arm helper", { mode: 0o755 }),
      writeFile(x64Helper, "x64 helper", { mode: 0o755 }),
    ]);
    await createPackageWithOptions(source, unpackedAsar, {
      unpack: "**/node-pty/prebuilds/**/spawn-helper",
    });
    await assert.doesNotReject(verifyPackagedNodePtyResources(unpackedAsar));

    const packagedX64Helper = path.join(
      `${unpackedAsar}.unpacked`,
      "node_modules",
      "node-pty",
      "prebuilds",
      "darwin-x64",
      "spawn-helper",
    );
    await chmod(packagedX64Helper, 0o644);
    await assert.rejects(verifyPackagedNodePtyResources(unpackedAsar), /spawn-helper mode 0755/u);

    await createPackage(source, packedAsar);
    await assert.rejects(
      verifyPackagedNodePtyResources(packedAsar),
      /must be an unpacked regular file/u,
    );
  } finally {
    await rm(temporaryRoot, { recursive: true, force: true });
  }
});

test("package verifier rejects additional helper Info.plist keys", async () => {
  const temporaryRoot = await mkdtemp(path.join(os.tmpdir(), "aiden-cua-package-plist-"));
  const root = await realpath(temporaryRoot);
  const reviewed = path.join(root, "reviewed.plist");
  const packaged = path.join(root, "packaged.plist");
  const reviewedContents =
    "<plist><dict><key>CFBundleExecutable</key><string>aiden-cua-broker</string></dict></plist>";
  try {
    await writeFile(reviewed, reviewedContents, "utf8");
    await writeFile(
      packaged,
      reviewedContents.replace(
        "</dict>",
        "<key>LSEnvironment</key><dict><key>UNEXPECTED</key><string>1</string></dict></dict>",
      ),
      "utf8",
    );
    await assert.rejects(
      verifyReviewedComputerUseInfoPlist(packaged, reviewed),
      /differs from the reviewed copy/,
    );
  } finally {
    await rm(temporaryRoot, { recursive: true, force: true });
  }
});

test("package verifier rejects files outside the exact reviewed helper tree", async () => {
  const temporaryRoot = await mkdtemp(path.join(os.tmpdir(), "aiden-cua-package-tree-"));
  const helper = await realpath(temporaryRoot);
  try {
    await createComputerUseHelperTree(helper);
    await assert.doesNotReject(verifyExactComputerUseHelperTree(helper));
    await writeFile(path.join(helper, "Contents", "MacOS", "unexpected-helper"), "extra", "utf8");
    await assert.rejects(
      verifyExactComputerUseHelperTree(helper),
      /tree differs from the reviewed payload/,
    );
  } finally {
    await rm(temporaryRoot, { recursive: true, force: true });
  }
});

test("package verifier requires the pinned broker executable and hardened executable modes", () => {
  assert.doesNotThrow(() => assertComputerUseBundleExecutable("aiden-cua-broker"));
  assert.throws(
    () => assertComputerUseBundleExecutable("cua-driver"),
    /Unexpected Computer Use CFBundleExecutable/,
  );
  assert.doesNotThrow(() => assertComputerUseExecutableMode(0o100755, "broker"));
  assert.throws(() => assertComputerUseExecutableMode(0o100644, "broker"), /executable mode 0755/);
  assert.throws(() => assertComputerUseExecutableMode(0o100777, "broker"), /executable mode 0755/);
});

test("package verifier pins the helper to the launch-requirement deployment floor", () => {
  assert.doesNotThrow(() => assertComputerUseMinimumSystemVersion("14.4"));
  assert.throws(() => assertComputerUseMinimumSystemVersion("13.0"), /minimum macOS version/);
});

test("package verifier requires the enclosing bundle and host process to share one CDHash", () => {
  const cdHash = "7c6eb54a898b9aab9b4aa7d525d14e02a36330b6";
  assert.doesNotThrow(() => assertMatchingHostCodeHashes(cdHash, cdHash));
  assert.throws(
    () => assertMatchingHostCodeHashes(cdHash, "29c2c0deb62a3d5223dec8fcc611a267a3077903"),
    /do not share one exact CDHash/,
  );
  assert.throws(() => assertMatchingHostCodeHashes("not-a-hash", "not-a-hash"), /CDHash/);
});

test("archive identity must match the verified staging app in every bound field", () => {
  const identity = {
    bundleIdentifier: "works.aiden.agent",
    bundleVersion: "42",
    shortVersion: "1.2.3",
    cdHash: "7c6eb54a898b9aab9b4aa7d525d14e02a36330b6",
    appAsarSha256: "a".repeat(64),
  };
  assert.doesNotThrow(() => assertSamePackagedArtifactIdentity(identity, { ...identity }, "ZIP"));
  assert.throws(
    () =>
      assertSamePackagedArtifactIdentity(
        identity,
        { ...identity, appAsarSha256: "b".repeat(64) },
        "DMG",
      ),
    /DMG.*appAsarSha256 mismatch/u,
  );
});

test("package verifier requires hardened runtime on every executable code object", () => {
  assert.doesNotThrow(() =>
    assertHardenedRuntime("CodeDirectory v=20500 size=900 flags=0x10000(runtime) hashes=20"),
  );
  assert.throws(
    () => assertHardenedRuntime("CodeDirectory v=20400 size=900 flags=0x0(none) hashes=20"),
    /Hardened runtime/,
  );
});

test("release verification requires Aiden's Developer ID identity, not development signing", () => {
  assert.doesNotThrow(() =>
    assertDeveloperIdSignature(
      "Authority=Developer ID Application: Sambit Biswas (5WP229CBB8)\nTeamIdentifier=5WP229CBB8",
    ),
  );
  assert.throws(
    () =>
      assertDeveloperIdSignature(
        "Authority=Apple Development: Sambit Biswas (7EK65FX44E)\nTeamIdentifier=5WP229CBB8",
      ),
    /Developer ID Application/,
  );
  assert.throws(
    () =>
      assertDeveloperIdSignature(
        "Authority=Developer ID Application: Other (WRONGTEAM1)\nTeamIdentifier=WRONGTEAM1",
      ),
    /Developer ID Application/,
  );
  assert.equal(requiresReleaseVerification("development"), false);
  assert.equal(requiresReleaseVerification("distribution"), true);
  assert.equal(requiresReleaseVerification(undefined), true);
});

test("package verifier checks the broker's Mach-O deployment target, not only Info.plist", () => {
  assert.doesNotThrow(() =>
    assertComputerUseMachOMinimum(
      "Load command 10\n      cmd LC_BUILD_VERSION\n platform MACOS\n    minos 14.4\n",
    ),
  );
  assert.throws(
    () => assertComputerUseMachOMinimum("platform MACOS\nminos 11.0\n"),
    /LC_BUILD_VERSION/,
  );
});

test("package verifier requires the exact universal architecture set for private helpers", () => {
  for (const target of ["Managed worktree remover", "Private subagent run store"]) {
    assert.doesNotThrow(() => assertExactUniversalArchitectures("x86_64 arm64\n", target));
    assert.doesNotThrow(() => assertExactUniversalArchitectures("arm64 x86_64\n", target));
    assert.throws(
      () => assertExactUniversalArchitectures("arm64\n", target),
      /exactly the arm64 and x86_64 architectures/u,
    );
    assert.throws(
      () => assertExactUniversalArchitectures("arm64 x86_64 arm64e\n", target),
      /exactly the arm64 and x86_64 architectures/u,
    );
    assert.throws(
      () => assertExactUniversalArchitectures("arm64 arm64\n", target),
      /exactly the arm64 and x86_64 architectures/u,
    );
    assert.throws(
      () => assertExactUniversalArchitectures("arm64 x86_64h\n", target),
      /exactly the arm64 and x86_64 architectures/u,
    );
  }
});

test("package verifier checks each architecture deployment floor independently", () => {
  for (const target of ["Managed worktree remover", "Private subagent run store"]) {
    for (const architecture of ["arm64", "x86_64"]) {
      assert.doesNotThrow(() =>
        assertMacOSArchitectureMinimum(
          "Load command 11\nplatform MACOS\nminos 14.4\n",
          target,
          architecture,
        ),
      );
      assert.throws(
        () => assertMacOSArchitectureMinimum("platform IOS\nminos 14.4\n", target, architecture),
        new RegExp(`${architecture} slice is not pinned to macOS 14\\.4`, "u"),
      );
      assert.throws(
        () => assertMacOSArchitectureMinimum("platform MACOS\nminos 13.0\n", target, architecture),
        new RegExp(`${architecture} slice is not pinned to macOS 14\\.4`, "u"),
      );
      assert.throws(
        () =>
          assertMacOSArchitectureMinimum(
            "platform MACOS\nminos 14.4\nplatform MACOS\nminos 14.4\n",
            target,
            architecture,
          ),
        new RegExp(`${architecture} slice is not pinned to macOS 14\\.4`, "u"),
      );
    }
  }
});

test("package verifier rejects privileged Computer Use broker entitlements", () => {
  assert.doesNotThrow(() =>
    assertMinimalComputerUseEntitlements(
      '<?xml version="1.0"?><plist version="1.0"><dict/></plist>',
    ),
  );
  assert.throws(
    () =>
      assertMinimalComputerUseEntitlements(
        "<plist><dict><key>com.apple.security.cs.allow-jit</key><true/></dict></plist>",
      ),
    /unexpected entitlements/,
  );
});

test("package verifier requires the normal Electron runtime entitlements", () => {
  const expected = [
    "com.apple.security.automation.apple-events",
    "com.apple.security.cs.allow-jit",
    "com.apple.security.cs.allow-unsigned-executable-memory",
    "com.apple.security.cs.disable-library-validation",
    "com.apple.security.device.audio-input",
  ]
    .map((key) => `<key>${key}</key><true/>`)
    .join("");
  assert.doesNotThrow(() => assertElectronEntitlements(`<plist><dict>${expected}</dict></plist>`));
  assert.throws(() => assertElectronEntitlements("<plist><dict/></plist>"), /pinned runtime set/);
  assert.throws(
    () =>
      assertElectronEntitlements(
        `<plist><dict>${expected.replace(
          "<key>com.apple.security.device.audio-input</key><true/>",
          "<key>com.apple.security.device.audio-input</key><false/>",
        )}</dict></plist>`,
      ),
    /pinned runtime set/u,
  );
  assert.throws(
    () =>
      assertElectronEntitlements(
        `<plist><dict>${expected}<key>com.apple.security.app-sandbox</key><true/></dict></plist>`,
      ),
    /pinned runtime set/,
  );
});

test("package verifier requires the pinned inherit entitlements on the CUA-S1 forms helper", () => {
  const expected = [
    "com.apple.security.cs.allow-jit",
    "com.apple.security.cs.allow-unsigned-executable-memory",
    "com.apple.security.cs.disable-library-validation",
    "com.apple.security.device.audio-input",
  ]
    .map((key) => `<key>${key}</key><true/>`)
    .join("");
  assert.doesNotThrow(() =>
    assertFormFillHelperEntitlements(`<plist><dict>${expected}</dict></plist>`),
  );
  assert.throws(
    () => assertFormFillHelperEntitlements("<plist><dict/></plist>"),
    /pinned inherit set/u,
  );
  // No AX or automation entitlements may leak onto the scorer helper.
  assert.throws(
    () =>
      assertFormFillHelperEntitlements(
        `<plist><dict>${expected}<key>com.apple.security.automation.apple-events</key><true/></dict></plist>`,
      ),
    /pinned inherit set/u,
  );
});

test("package verifier requires inherited microphone access on Electron helpers", () => {
  const expected = [
    "com.apple.security.cs.allow-jit",
    "com.apple.security.cs.allow-unsigned-executable-memory",
    "com.apple.security.cs.disable-library-validation",
    "com.apple.security.device.audio-input",
  ]
    .map((key) => `<key>${key}</key><true/>`)
    .join("");
  assert.doesNotThrow(() =>
    assertElectronHelperEntitlements(`<plist><dict>${expected}</dict></plist>`),
  );
  assert.throws(
    () => assertElectronHelperEntitlements("<plist><dict/></plist>"),
    /pinned inherited set/u,
  );
  assert.throws(
    () =>
      assertElectronHelperEntitlements(
        `<plist><dict>${expected.replace(
          "<key>com.apple.security.device.audio-input</key><true/>",
          "<key>com.apple.security.device.audio-input</key><false/>",
        )}</dict></plist>`,
      ),
    /pinned inherited set/u,
  );
  assert.throws(
    () =>
      assertElectronHelperEntitlements(
        `<plist><dict>${expected}<key>com.apple.security.automation.apple-events</key><true/></dict></plist>`,
      ),
    /pinned inherited set/u,
  );
});

test("package verifier requires the Bot SQLite preflight worker", async () => {
  assert.doesNotThrow(() =>
    assertPackagedSqlitePreflightWorkerEntries(["/build/main/sqlite-preflight-worker.js"]),
  );
  assert.throws(
    () => assertPackagedSqlitePreflightWorkerEntries([]),
    /missing the Bot SQLite preflight worker/u,
  );
  const temporaryRoot = await mkdtemp(
    path.join(os.tmpdir(), "aiden-sqlite-preflight-worker-asar-"),
  );
  const root = await realpath(temporaryRoot);
  const source = path.join(root, "source");
  const workerDirectory = path.join(source, "build", "main");
  try {
    await mkdir(workerDirectory, { recursive: true });
    await writeFile(path.join(workerDirectory, "sqlite-preflight-worker.js"), "export {};\n");
    const packedAsar = path.join(root, "packed.asar");
    await createPackage(source, packedAsar);
    await assert.doesNotReject(verifyPackagedSqlitePreflightWorker(packedAsar));
    const unpackedAsar = path.join(root, "unpacked.asar");
    await createPackageWithOptions(source, unpackedAsar, {
      unpack: "**/sqlite-preflight-worker.js",
    });
    await assert.rejects(
      verifyPackagedSqlitePreflightWorker(unpackedAsar),
      /bounded packed regular file/u,
    );
  } finally {
    await rm(temporaryRoot, { recursive: true, force: true });
  }
});

test("package verifier requires the local VCC worker and pinned attribution", async () => {
  const root = await realpath(await mkdtemp(path.join(os.tmpdir(), "aiden-vcc-worker-asar-")));
  const source = path.join(root, "source");
  try {
    await mkdir(path.join(source, "build/main"), { recursive: true });
    await writeFile(path.join(source, "build/main/pi-vcc-worker.js"), "export {};\n");
    await writeFile(
      path.join(source, "THIRD_PARTY_NOTICES.md"),
      "## pi-vcc\n1f1575b6e0a07df51e0a9ea8413394ccac3714ae\n",
    );
    const packed = path.join(root, "packed.asar");
    await createPackage(source, packed);
    await assert.doesNotReject(verifyPackagedVccWorker(packed));
    await writeFile(path.join(source, "THIRD_PARTY_NOTICES.md"), "Missing notice");
    await createPackage(source, path.join(root, "invalid.asar"));
    await assert.rejects(verifyPackagedVccWorker(path.join(root, "invalid.asar")), /attribution/);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

const LUME_ENTITLEMENTS_XML = `<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>com.apple.security.virtualization</key><true/>
<key>com.apple.vm.networking</key><true/>
</dict></plist>`;

/** A packaged app holding a stand-in Lume bundle with the pinned layout. */
async function createPackagedLumeFixture(t) {
  const root = await realpath(await mkdtemp(path.join(os.tmpdir(), "aiden-lume-package-")));
  t.after(() => rm(root, { recursive: true, force: true }));
  const app = path.join(root, "Aiden Agent.app");
  const paths = packagedLumePaths(app);
  for (const entry of LUME_APP_TREE) {
    const [type, relative] = entry.split(/:(.*)/su);
    const target = path.join(paths.lumeApp, relative);
    if (type === "directory") await mkdir(target, { recursive: true });
    else {
      await mkdir(path.dirname(target), { recursive: true });
      await writeFile(target, `stand-in ${relative}`);
    }
  }
  await chmod(paths.binary, 0o755);
  await truncate(paths.binary, LUME_ARTIFACT_PROVENANCE.binaryBytes);
  const reviewedProvenance = path.join(root, "reviewed-lume-artifact.json");
  const reviewedLicense = path.join(root, "reviewed-LICENSE.lume.md");
  await writeFile(reviewedProvenance, `${JSON.stringify(LUME_ARTIFACT_PROVENANCE, null, 2)}\n`);
  await writeFile(reviewedLicense, "MIT License\n");
  await mkdir(path.dirname(paths.outerProvenance), { recursive: true });
  await writeFile(paths.outerProvenance, await readFile(reviewedProvenance));
  await writeFile(paths.outerLicenseNotice, await readFile(reviewedLicense));
  return { root, app, paths, reviewedProvenance, reviewedLicense };
}

function lumeRunner({
  entitlements = LUME_ENTITLEMENTS_XML,
  archs = "arm64\n",
  bundleIdentifier,
} = {}) {
  const calls = [];
  const runCommand = async (command, args) => {
    calls.push({ command, args });
    if (command === "/usr/bin/plutil") {
      const value =
        args[1] === "CFBundleIdentifier"
          ? (bundleIdentifier ?? LUME_ARTIFACT_PROVENANCE.bundleIdentifier)
          : LUME_ARTIFACT_PROVENANCE.bundleVersion;
      return { stdout: `${value}\n`, stderr: "" };
    }
    if (command === "/usr/bin/codesign" && args[0] === "--display")
      return { stdout: entitlements, stderr: "" };
    if (command === "/usr/bin/lipo") return { stdout: archs, stderr: "" };
    return { stdout: "", stderr: "" };
  };
  return { runCommand, calls };
}

test("package verifier accepts the pinned Lume bundle with its upstream signature and entitlements", async (t) => {
  const fixture = await createPackagedLumeFixture(t);
  const { runCommand, calls } = lumeRunner();
  await verifyPackagedLume(fixture.app, {
    runCommand,
    hash: async () => LUME_ARTIFACT_PROVENANCE.binarySha256,
    reviewedProvenance: fixture.reviewedProvenance,
    reviewedLicense: fixture.reviewedLicense,
  });
  const deepVerify = calls.find(
    (call) => call.command === "/usr/bin/codesign" && call.args[0] === "--verify",
  );
  assert.deepEqual(deepVerify.args, [
    "--verify",
    "--deep",
    "--strict",
    "--verbose=2",
    `-R=${lumeRequirement()}`,
    fixture.paths.lumeApp,
  ]);
  assert.equal(
    calls.some((call) => call.command === "/usr/bin/vtool"),
    false,
    "no universal check for Lume",
  );
});

test("package verifier refuses a changed Lume binary before any tool reads it", async (t) => {
  const fixture = await createPackagedLumeFixture(t);
  const { runCommand, calls } = lumeRunner();
  await assert.rejects(
    verifyPackagedLume(fixture.app, {
      runCommand,
      hash: async () => "0".repeat(64),
      reviewedProvenance: fixture.reviewedProvenance,
      reviewedLicense: fixture.reviewedLicense,
    }),
    /Packaged Lume hash mismatch/,
  );
  assert.equal(calls.length, 0);
});

test("package verifier refuses extra files, symlinks and substituted Lume provenance", async (t) => {
  const options = (fixture, runCommand) => ({
    runCommand,
    hash: async () => LUME_ARTIFACT_PROVENANCE.binarySha256,
    reviewedProvenance: fixture.reviewedProvenance,
    reviewedLicense: fixture.reviewedLicense,
  });
  const extra = await createPackagedLumeFixture(t);
  await writeFile(path.join(extra.paths.lumeApp, "Contents", "MacOS", "extra-helper"), "x");
  await assert.rejects(
    verifyPackagedLume(extra.app, options(extra, lumeRunner().runCommand)),
    /tree differs/,
  );

  const linked = await createPackagedLumeFixture(t);
  const real = path.join(linked.root, "real-lume");
  await rename(linked.paths.binary, real);
  await symlink(real, linked.paths.binary);
  await assert.rejects(
    verifyPackagedLume(linked.app, options(linked, lumeRunner().runCommand)),
    /tree differs/,
  );

  const substituted = await createPackagedLumeFixture(t);
  await writeFile(substituted.paths.outerLicenseNotice, "Some other licence\n");
  await assert.rejects(
    verifyPackagedLume(substituted.app, options(substituted, lumeRunner().runCommand)),
    /differs from the reviewed copy/,
  );

  const otherBundle = await createPackagedLumeFixture(t);
  await assert.rejects(
    verifyPackagedLume(
      otherBundle.app,
      options(otherBundle, lumeRunner({ bundleIdentifier: "com.example.vm" }).runCommand),
    ),
    /Unexpected Lume bundle identifier/,
  );
});

test("package verifier requires Lume's virtualization entitlements and an arm64-only binary", () => {
  assert.doesNotThrow(() => assertLumeEntitlements(LUME_ENTITLEMENTS_XML));
  assert.throws(
    () =>
      assertLumeEntitlements(
        LUME_ENTITLEMENTS_XML.replace(
          /<key>com\.apple\.security\.virtualization<\/key><true\/>/u,
          "",
        ),
      ),
    /virtualization entitlements/,
  );
  assert.throws(
    () =>
      assertLumeEntitlements(
        LUME_ENTITLEMENTS_XML.replace(
          "</dict>",
          "<key>com.apple.security.cs.disable-library-validation</key><true/></dict>",
        ),
      ),
    /virtualization entitlements/,
  );
  assert.throws(
    () => assertLumeEntitlements("<plist><dict></dict></plist>"),
    /virtualization entitlements/,
  );
  assert.doesNotThrow(() => assertLumeArchitecture("arm64\n"));
  assert.throws(() => assertLumeArchitecture("x86_64 arm64\n"), /arm64-only/);
  assert.throws(() => assertLumeArchitecture(""), /arm64-only/);
});

test("package verifier validates packaged Linux arm64 guest cua-driver and rejects tampering", async (t) => {
  const { createHash } = await import("node:crypto");
  const root = await realpath(await mkdtemp(path.join(os.tmpdir(), "aiden-verify-linux-driver-")));
  t.after(() => rm(root, { recursive: true, force: true }));

  const elfAarch64 = Buffer.alloc(32);
  elfAarch64[0] = 0x7f;
  elfAarch64[1] = 0x45;
  elfAarch64[2] = 0x4c;
  elfAarch64[3] = 0x46;
  elfAarch64[4] = 2;
  elfAarch64[5] = 1;
  elfAarch64.writeUInt16LE(183, 18);
  const expectedSha256 = createHash("sha256").update(elfAarch64).digest("hex");
  const reviewedProvenance = path.resolve(
    new URL("../resources/computer-use/cua-driver-linux-arm64-artifact.json", import.meta.url)
      .pathname,
  );
  const provenanceBytes = await readFile(reviewedProvenance, "utf8");

  const makeFixture = async (name) => {
    const app = path.join(root, `${name}.app`);
    const paths = packagedLinuxGuestDriverPaths(app);
    await mkdir(paths.dir, { recursive: true });
    await writeFile(paths.driver, elfAarch64);
    await writeFile(paths.provenance, provenanceBytes, "utf8");
    return { app, paths };
  };

  const ok = await makeFixture("ok");
  await verifyPackagedLinuxGuestDriver(ok.app, {
    reviewedProvenance,
    expectedBytes: elfAarch64.length,
    expectedSha256,
  });

  // Wrong ELF architecture fails.
  const wrongArch = await makeFixture("wrong-arch");
  const elfX64 = Buffer.from(elfAarch64);
  elfX64.writeUInt16LE(62, 18);
  await writeFile(wrongArch.paths.driver, elfX64);
  await assert.rejects(
    verifyPackagedLinuxGuestDriver(wrongArch.app, {
      reviewedProvenance,
      expectedBytes: elfX64.length,
      expectedSha256: createHash("sha256").update(elfX64).digest("hex"),
    }),
    /not an ELF aarch64 binary/,
  );

  // Hash mismatch fails.
  const badHash = await makeFixture("bad-hash");
  await assert.rejects(
    verifyPackagedLinuxGuestDriver(badHash.app, {
      reviewedProvenance,
      expectedBytes: elfAarch64.length,
      expectedSha256: "0".repeat(64),
    }),
    /hash mismatch/,
  );

  // Symlinked driver fails.
  const linked = await makeFixture("linked");
  const outside = path.join(root, "outside-driver");
  await writeFile(outside, elfAarch64);
  await unlink(linked.paths.driver);
  await symlink(outside, linked.paths.driver);
  await assert.rejects(
    verifyPackagedLinuxGuestDriver(linked.app, {
      reviewedProvenance,
      expectedBytes: elfAarch64.length,
      expectedSha256,
    }),
    /regular non-symlinked/,
  );

  // Substituted provenance fails.
  const badProv = await makeFixture("bad-prov");
  await writeFile(badProv.paths.provenance, '{"schemaVersion":1}\n', "utf8");
  await assert.rejects(
    verifyPackagedLinuxGuestDriver(badProv.app, {
      reviewedProvenance,
      expectedBytes: elfAarch64.length,
      expectedSha256,
    }),
    /differs from the reviewed copy/,
  );
});

const DESIGN_MD_PACKAGE = "node_modules/@google/design.md";
const installedDesignMdLinter = new URL(
  "../node_modules/@google/design.md/dist/linter/",
  import.meta.url,
);

/**
 * A fake app.asar source holding the lint worker and the installed linter.
 * `linter` replaces the linter's index.js; `extra` adds files by path.
 */
async function designMdAsarSource(source, { linter, extra = {}, omit = [] } = {}) {
  const files = {
    "build/main/design-md-lint-worker.js": "export {};\n",
    [`${DESIGN_MD_PACKAGE}/package.json`]: JSON.stringify({
      name: "@google/design.md",
      type: "module",
    }),
    [`${DESIGN_MD_PACKAGE}/dist/linter/index.js`]:
      linter ?? (await readFile(new URL("index.js", installedDesignMdLinter), "utf8")),
    [`${DESIGN_MD_PACKAGE}/dist/linter/spec-config.yaml`]: await readFile(
      new URL("spec-config.yaml", installedDesignMdLinter),
      "utf8",
    ),
    ...extra,
  };
  for (const [name, text] of Object.entries(files)) {
    if (omit.includes(name)) continue;
    await mkdir(path.dirname(path.join(source, name)), { recursive: true });
    await writeFile(path.join(source, name), text);
  }
}

async function withDesignMdAsar(name, options, check) {
  const temporaryRoot = await mkdtemp(path.join(os.tmpdir(), `aiden-design-md-asar-${name}-`));
  const root = await realpath(temporaryRoot);
  try {
    const source = path.join(root, "source");
    await designMdAsarSource(source, options);
    const asar = path.join(root, "app.asar");
    await (options.unpack
      ? createPackageWithOptions(source, asar, { unpack: options.unpack })
      : createPackage(source, asar));
    await check(asar);
  } finally {
    await rm(temporaryRoot, { recursive: true, force: true });
  }
}

test("the packaged lint worker and linter must be packed", async () => {
  await withDesignMdAsar("ok", {}, (asar) =>
    assert.doesNotReject(verifyPackagedDesignMdLinter(asar)),
  );
  const required = [
    "build/main/design-md-lint-worker.js",
    `${DESIGN_MD_PACKAGE}/dist/linter/index.js`,
    `${DESIGN_MD_PACKAGE}/dist/linter/spec-config.yaml`,
  ];
  for (const entry of required)
    assert.ok(PACKAGED_DESIGN_MD_ENTRIES.includes(entry), `${entry} is required`);
  for (const entry of required) {
    const named = new RegExp(entry.replaceAll(".", "\\."), "u");
    await withDesignMdAsar("missing", { omit: [entry] }, (asar) =>
      assert.rejects(verifyPackagedDesignMdLinter(asar), named),
    );
    await withDesignMdAsar("empty", { extra: { [entry]: "" } }, (asar) =>
      assert.rejects(verifyPackagedDesignMdLinter(asar), named),
    );
    await withDesignMdAsar("unpacked", { unpack: `**/${path.basename(entry)}` }, (asar) =>
      assert.rejects(verifyPackagedDesignMdLinter(asar), named),
    );
  }
});

test("the packaged linter must lint a fixture", async () => {
  await withDesignMdAsar(
    "throws",
    { linter: 'export function lint() { throw new Error("broken"); }\n' },
    (asar) => assert.rejects(verifyPackagedDesignMdLinter(asar), /could not lint/u),
  );
  await withDesignMdAsar(
    "wrong",
    {
      linter:
        "export function lint() { return { summary: { errors: 0, warnings: 0, infos: 0 }, findings: [], sections: [] }; }\n",
    },
    (asar) => assert.rejects(verifyPackagedDesignMdLinter(asar), /could not lint/u),
  );
});

test("the trimmed files, and the packages only the DESIGN.md CLI needs, must be absent", async () => {
  for (const extra of [
    `${DESIGN_MD_PACKAGE}/dist/index.js`,
    `${DESIGN_MD_PACKAGE}/dist/spec-config.yaml`,
    `${DESIGN_MD_PACKAGE}/dist/spec.md`,
    `${DESIGN_MD_PACKAGE}/dist/linter/spec.md`,
    `${DESIGN_MD_PACKAGE}/node_modules/zod/index.js`,
    "node_modules/citty/dist/index.mjs",
    "node_modules/remark-mdx/lib/index.js",
    "node_modules/unified/node_modules/fault/index.js",
  ]) {
    await withDesignMdAsar("trimmed", { extra: { [extra]: "x" } }, (asar) =>
      assert.rejects(verifyPackagedDesignMdLinter(asar), /trimmed DESIGN\.md files/u),
    );
  }
});

/**
 * Where Node would resolve `name` from the lockfile package at `from`: its own
 * node_modules, then each one above it, then the top level.
 */
function resolveLocked(packages, from, name) {
  let base = from;
  for (;;) {
    const candidate = `${base ? `${base}/` : ""}node_modules/${name}`;
    if (packages[candidate]) return candidate;
    if (!base) return null;
    const index = base.lastIndexOf("/node_modules/");
    base = index < 0 ? "" : base.slice(0, index);
  }
}

test("each package build.files leaves out is reached in production only through @google/design.md", async () => {
  const lockfile = JSON.parse(
    await readFile(new URL("../package-lock.json", import.meta.url), "utf8"),
  );
  const packages = lockfile.packages;
  const designMd = "node_modules/@google/design.md";
  const reached = new Map();
  const walk = (start, skip) => {
    const seen = new Set();
    const queue = [start];
    while (queue.length > 0) {
      const at = queue.shift();
      const entry = packages[at];
      for (const name of Object.keys({
        ...entry.dependencies,
        ...entry.optionalDependencies,
        ...entry.peerDependencies,
      })) {
        const target = resolveLocked(packages, at, name);
        if (!target || target === skip || seen.has(target) || packages[target].dev === true)
          continue;
        seen.add(target);
        queue.push(target);
      }
    }
    return seen;
  };
  // Positive control: through @google/design.md, every excluded package is reached.
  const viaDesignMd = walk(designMd, null);
  for (const name of DESIGN_MD_ONLY_DEPENDENCIES) {
    assert.ok(
      viaDesignMd.has(`node_modules/${name}`),
      `${name} is no longer a @google/design.md dependency; drop it from the exclusion`,
    );
  }
  // Everything production reaches without going through @google/design.md.
  for (const target of walk("", designMd)) reached.set(target, true);
  const leaked = DESIGN_MD_ONLY_DEPENDENCIES.filter((name) =>
    [...reached.keys()].some(
      (target) => target === `node_modules/${name}` || target.endsWith(`/node_modules/${name}`),
    ),
  );
  assert.deepEqual(
    leaked,
    [],
    "another production dependency needs these, so build.files must ship them",
  );
});

test("6a (S395, m-F): packaged design board runner must ship ASAR-unpacked, syntax-valid, and bare-import-free", async () => {
  const withRunnerAsar = async (name, { content, unpack = true, omit = false }, check) => {
    const dir = await realpath(
      await mkdtemp(path.join(os.tmpdir(), `aiden-board-runner-asar-${name}-`)),
    );
    try {
      const stage = path.join(dir, "stage");
      await mkdir(path.join(stage, "build", "main"), { recursive: true });
      await writeFile(path.join(stage, "build", "main", "index.js"), "export {};\n");
      if (!omit) {
        await writeFile(path.join(stage, "build", "main", "design-board-runner.mjs"), content);
      }
      const asar = path.join(dir, "app.asar");
      await createPackageWithOptions(
        stage,
        asar,
        unpack ? { unpack: "**/design-board-runner.mjs" } : {},
      );
      await check(asar);
    } finally {
      await rm(dir, { recursive: true, force: true });
    }
  };

  assert.equal(PACKAGED_DESIGN_BOARD_RUNNER_ENTRY, "build/main/design-board-runner.mjs");
  await withRunnerAsar(
    "ok",
    { content: 'import fs from "node:fs";\nexport const ok = Boolean(fs);\n' },
    (asar) => assert.doesNotReject(verifyPackagedDesignBoardRunner(asar)),
  );
  await withRunnerAsar(
    "regex-and-nested-template",
    {
      content: [
        'import fs from "node:fs";',
        'const esc = (s) => s.replace(/"/gu, "&quot;");',
        'const tpl = (x) => `start ${x ? `import y from ${JSON.stringify("react")};` : ""} end`;',
        'export const check = (code, i) => Boolean(fs && esc && tpl && code.startsWith("import", i));',
        "",
      ].join("\n"),
    },
    (asar) => assert.doesNotReject(verifyPackagedDesignBoardRunner(asar)),
  );
  await withRunnerAsar("missing", { omit: true }, (asar) =>
    assert.rejects(verifyPackagedDesignBoardRunner(asar), /ASAR-unpacked regular file/u),
  );
  await withRunnerAsar("packed", { content: "export const x = 1;\n", unpack: false }, (asar) =>
    assert.rejects(verifyPackagedDesignBoardRunner(asar), /ASAR-unpacked regular file/u),
  );
  await withRunnerAsar(
    "bare-import",
    { content: 'import foo from "vite";\nexport default foo;\n' },
    (asar) =>
      assert.rejects(verifyPackagedDesignBoardRunner(asar), /bare external packages: vite/u),
  );
  await withRunnerAsar(
    "bare-import-after-template-regex",
    {
      content: [
        'export const t = (s) => `${s.replace(/`/g, "")}`;',
        'import y from "bare1";',
        "export default y;",
        "",
      ].join("\n"),
    },
    (asar) =>
      assert.rejects(verifyPackagedDesignBoardRunner(asar), /bare external packages: bare1/u),
  );
  await withRunnerAsar(
    "bare-import-after-if-paren-regex",
    {
      content: [
        'export const f = (a, s) => { if (a) /"/.test(s); };',
        'import y from "bare3";',
        "export default y;",
        "",
      ].join("\n"),
    },
    (asar) =>
      assert.rejects(verifyPackagedDesignBoardRunner(asar), /bare external packages: bare3/u),
  );
  await withRunnerAsar("syntax-error", { content: "export const = ;;\n" }, (asar) =>
    assert.rejects(verifyPackagedDesignBoardRunner(asar), /failed node --check/u),
  );
});
