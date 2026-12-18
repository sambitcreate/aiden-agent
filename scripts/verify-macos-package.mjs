import { createHash } from "node:crypto";
import { execFile } from "node:child_process";
import { createReadStream } from "node:fs";
import {
  lstat,
  mkdir,
  mkdtemp,
  open,
  readFile,
  readdir,
  realpath,
  rm,
  writeFile,
} from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { promisify } from "node:util";
import { fileURLToPath, pathToFileURL } from "node:url";
import { extractFile, listPackage, statFile } from "@electron/asar";
import { parse as parseAcorn } from "acorn";
import { verifyPackagedRendererCsp } from "./verify-renderer-csp.mjs";
import {
  SOURCE_MODEL_CATALOG,
  expectedPackagedModelCatalogDigest,
  modelCatalogDigest,
} from "./prepare-packaged-model-catalog.mjs";
import {
  AIDEN_APP_BUNDLE_ID,
  AIDEN_COMPUTER_USE_BUNDLE_ID,
  AIDEN_SIGNING_TEAM_ID,
  CUA_DRIVER_HELPER_EXECUTABLE,
  CUA_DRIVER_LINUX_ARM64_ARTIFACT_PROVENANCE,
  CUA_DRIVER_LINUX_ARM64_SHA256,
  CUA_DRIVER_SHA256,
  CUA_DRIVER_SIGNING_IDENTIFIER,
  CUA_DRIVER_SIGNING_TEAM_ID,
  appleRequirement,
  assertCuaDriverArtifactProvenance,
  assertCuaDriverLinuxArm64ArtifactProvenance,
  packagedComputerUsePaths,
  packagedLinuxGuestDriverPaths,
} from "./computer-use-signing-pins.mjs";
import {
  LUME_APP_TREE,
  LUME_ARTIFACT_PROVENANCE,
  LUME_ENTITLEMENTS,
  assertLumeArtifactProvenance,
  lumeRequirement,
  packagedLumePaths,
} from "./bot-computers-lume-pins.mjs";
import { verifyAidenFuses } from "./configure-electron-fuses.mjs";
import {
  MAX_MODELS_DEV_SNAPSHOT_BYTES,
  validateModelsDevSnapshot,
} from "./model-snapshot-core.mjs";

const executeFile = promisify(execFile);
const modulePath = fileURLToPath(import.meta.url);
const repositoryRoot = path.resolve(path.dirname(modulePath), "..");
const reviewedProvenancePath = path.join(
  repositoryRoot,
  "resources",
  "computer-use",
  "cua-driver-artifact.json",
);
const reviewedLinuxGuestDriverProvenancePath = path.join(
  repositoryRoot,
  "resources",
  "computer-use",
  "cua-driver-linux-arm64-artifact.json",
);
const reviewedLicenseNoticePath = path.join(
  repositoryRoot,
  "resources",
  "computer-use",
  "LICENSE.cua-driver.md",
);
const reviewedLumeProvenancePath = path.join(
  repositoryRoot,
  "resources",
  "bot-computers",
  "lume-artifact.json",
);
const reviewedLumeLicenseNoticePath = path.join(
  repositoryRoot,
  "resources",
  "bot-computers",
  "LICENSE.lume.md",
);
const reviewedHelperInfoPlistPath = path.join(
  repositoryRoot,
  "native",
  "computer-use-broker",
  "Info.plist",
);
const PACKAGED_MODELS_DEV_ENTRY = "resources/model-capabilities.json";
const PACKAGED_SUBAGENT_INFERENCE_WORKER_ENTRY = "build/main/subagent-inference-worker.js";
const PACKAGED_SUBAGENT_INFERENCE_RUNTIME_ENTRY = "build/main/subagent-inference-worker-runtime.js";
const PACKAGED_LOCAL_SPEECH_WORKER_ENTRY = "build/main/local-speech-worker.js";
export const PACKAGED_SQLITE_PREFLIGHT_WORKER_ENTRY = "build/main/sqlite-preflight-worker.js";
export const PACKAGED_DESIGN_BOARD_RUNNER_ENTRY = "build/main/design-board-runner.mjs";
const MAX_DESIGN_BOARD_RUNNER_BYTES = 4 * 1024 * 1024;
const PACKAGED_DESIGN_MD_PACKAGE = "node_modules/@google/design.md";
/** The DESIGN.md lint worker and the one linter entry it loads (spec S42). */
export const PACKAGED_DESIGN_MD_ENTRIES = Object.freeze([
  "build/main/design-md-lint-worker.js",
  `${PACKAGED_DESIGN_MD_PACKAGE}/package.json`,
  `${PACKAGED_DESIGN_MD_PACKAGE}/dist/linter/index.js`,
  `${PACKAGED_DESIGN_MD_PACKAGE}/dist/linter/spec-config.yaml`,
]);
/**
 * Packages only @google/design.md's CLI needs: its linter is one bundled
 * file, so none of them ships. unified, remark-parse, remark-stringify,
 * unist-util-visit, yaml and zod do ship, since other dependencies use them.
 */
export const DESIGN_MD_ONLY_DEPENDENCIES = Object.freeze([
  "citty",
  "consola",
  "estree-util-visit",
  "fault",
  "format",
  "mdast-util-frontmatter",
  "mdast-util-mdx",
  "micromark-extension-frontmatter",
  "micromark-extension-mdx-expression",
  "micromark-extension-mdx-jsx",
  "micromark-extension-mdx-md",
  "micromark-extension-mdxjs",
  "micromark-extension-mdxjs-esm",
  "micromark-factory-mdx-expression",
  "micromark-util-events-to-acorn",
  "remark-frontmatter",
  "remark-mdx",
  "unist-util-position-from-estree",
]);
/** What only the package's CLI reads; `build.files` leaves it out. */
export const DESIGN_MD_BUILD_FILE_RULES = Object.freeze([
  `!**/${PACKAGED_DESIGN_MD_PACKAGE}/dist/index.js`,
  `!**/${PACKAGED_DESIGN_MD_PACKAGE}/dist/spec.md`,
  `!**/${PACKAGED_DESIGN_MD_PACKAGE}/dist/spec-config.yaml`,
  `!**/${PACKAGED_DESIGN_MD_PACKAGE}/dist/linter/spec.md`,
  `!**/${PACKAGED_DESIGN_MD_PACKAGE}/node_modules/**`,
  `!**/node_modules/{${DESIGN_MD_ONLY_DEPENDENCIES.join(",")}}/**`,
]);
const TRIMMED_DESIGN_MD_ENTRIES = Object.freeze([
  `${PACKAGED_DESIGN_MD_PACKAGE}/dist/index.js`,
  `${PACKAGED_DESIGN_MD_PACKAGE}/dist/spec.md`,
  `${PACKAGED_DESIGN_MD_PACKAGE}/dist/spec-config.yaml`,
  `${PACKAGED_DESIGN_MD_PACKAGE}/dist/linter/spec.md`,
]);
const MAX_DESIGN_MD_ENTRY_BYTES = 8 * 1024 * 1024;
const PACKAGED_SILERO_VAD_RESOURCE = path.join("speech", "silero_vad.onnx");
// transcribe.cpp (Parakeet on Metal) loads these with dlopen, which cannot read
// inside app.asar, so each must be an unpacked regular file.
export const PACKAGED_METAL_SPEECH_ENTRIES = Object.freeze([
  "node_modules/@transcribe-cpp/darwin-arm64-metal/libtranscribe.dylib",
  "node_modules/@transcribe-cpp/darwin-arm64-metal/libggml.dylib",
  "node_modules/@transcribe-cpp/darwin-arm64-metal/libggml-base.dylib",
  "node_modules/@transcribe-cpp/darwin-arm64-metal/libggml-cpu.dylib",
  "node_modules/@transcribe-cpp/darwin-arm64-metal/libggml-metal.dylib",
  "node_modules/@koromix/koffi-darwin-arm64/darwin_arm64/koffi.node",
]);
const MAX_SUBAGENT_INFERENCE_WORKER_BYTES = 16 * 1024 * 1024;
const MAX_LOCAL_SPEECH_WORKER_BYTES = 4 * 1024 * 1024;
const MAX_SQLITE_PREFLIGHT_WORKER_BYTES = 4 * 1024 * 1024;
const REQUIRED_NODE_PTY_HELPER_ENTRIES = Object.freeze([
  "node_modules/node-pty/prebuilds/darwin-arm64/spawn-helper",
  "node_modules/node-pty/prebuilds/darwin-x64/spawn-helper",
]);
export const REQUIRED_GENERATIVE_UI_LIBRARY_FILES = Object.freeze([
  "chart.umd.min.js",
  "plotly.min.js",
  "katex.min.js",
  "katex.min.css",
]);
const EXPECTED_COMPUTER_USE_HELPER_TREE = Object.freeze(
  [
    ["Contents", "directory"],
    [path.join("Contents", "Info.plist"), "file"],
    [path.join("Contents", "MacOS"), "directory"],
    [path.join("Contents", "MacOS", "aiden-cua-broker"), "file"],
    [path.join("Contents", "MacOS", "cua-driver"), "file"],
    [path.join("Contents", "Resources"), "directory"],
    [path.join("Contents", "Resources", "LICENSE.cua-driver.md"), "file"],
    [path.join("Contents", "Resources", "cua-driver-artifact.json"), "file"],
    [path.join("Contents", "_CodeSignature"), "directory"],
    [path.join("Contents", "_CodeSignature", "CodeResources"), "file"],
  ]
    .map(([relativePath, type]) => `${type}:${relativePath}`)
    .sort(),
);
const WORKTREE_REMOVER_EXECUTABLE = "aiden-worktree-remover";
const FORM_FILL_HELPER_APP = "Aiden CUA-S1 Forms Helper.app";
const FORM_FILL_HELPER_BUNDLE_ID = "com.sambitcreate.aiden-agent.cua-s1-forms-helper";
const FORM_FILL_HELPER_EXECUTABLE = "aiden-cua-s1-forms-helper";
const WORKTREE_FILE_IO_EXECUTABLE = "aiden-worktree-file-io";
const IMCP_LAUNCHER_EXECUTABLE = "aiden-imcp-launcher";
const LEASE_FLOCK_EXECUTABLE = "aiden-lease-flock";
const SUBAGENT_RUN_STORE_EXECUTABLE = "aiden-subagent-run-store";
const SUBAGENT_FILE_MUTATOR_EXECUTABLE = "aiden-subagent-file-mutator";
const SUBAGENT_SHELL_RUNNER_EXECUTABLE = "aiden-subagent-shell-runner";
const OPENCODE_PTY_EXECUTABLE = "opencode-pty";
const FOUNDATION_MODELS_HELPER_APP = "Aiden Foundation Models Helper.app";
const FOUNDATION_MODELS_HELPER_EXECUTABLE = "aiden-foundation-models-helper";
const FOUNDATION_MODELS_HELPER_BUNDLE_ID = "com.sambitcreate.aiden-agent.foundation-models-helper";
const REQUIRED_UNIVERSAL_ARCHITECTURES = Object.freeze(["arm64", "x86_64"]);
const ELECTRON_HELPER_SUFFIXES = Object.freeze(["", " (GPU)", " (Plugin)", " (Renderer)"]);

async function run(command, args) {
  return executeFile(command, args, {
    encoding: "utf8",
    maxBuffer: 4 * 1024 * 1024,
    timeout: 30_000,
  });
}

async function sha256(file) {
  const hash = createHash("sha256");
  for await (const chunk of createReadStream(file)) hash.update(chunk);
  return hash.digest("hex");
}

/**
 * Throws unless `file` is a regular file reached without any symlink; with
 * `executable`, also unless some execute bit is set. Returns its lstat.
 */
export async function assertRegularFile(file, { executable = false } = {}) {
  const info = await lstat(file);
  if (!info.isFile() || info.isSymbolicLink() || (await realpath(file)) !== file) {
    throw new Error(`Expected a regular non-symlinked package file: ${file}`);
  }
  if (executable && (info.mode & 0o111) === 0) {
    throw new Error(`Expected an executable package file: ${file}`);
  }
  return info;
}

/** The design app template's files that must ship as regular files (design mode v2 Phase 3d, S105). */
export const PACKAGED_DESIGN_APP_TEMPLATE_FILES = Object.freeze([
  "package.json",
  "package-lock.json",
  ".npmrc",
  ".gitignore",
  "vite.config.js",
  "src/aiden/route-path.ts",
]);

/**
 * Design mode copies `<resources>/design-app-template` into a workspace. Its
 * dotfiles must ship (a template without `.npmrc` would run its dependencies'
 * install scripts), its `.npmrc` must turn install scripts off, and its
 * package.json must carry the design app marker.
 */
export async function verifyPackagedDesignAppTemplate(resourcesDirectory) {
  const template = path.join(resourcesDirectory, "design-app-template");
  for (const name of PACKAGED_DESIGN_APP_TEMPLATE_FILES) {
    const info = await assertRegularFile(path.join(template, ...name.split("/"))).catch(() => null);
    if (!info)
      throw new Error(
        `Packaged design app template file must be a regular non-symlinked file: ${name}`,
      );
    if (info.size === 0) throw new Error(`Packaged design app template file is empty: ${name}`);
  }
  const npmrc = await readFile(path.join(template, ".npmrc"), "utf8");
  if (!npmrc.split(/\r?\n/u).some((line) => line.trim() === "ignore-scripts=true")) {
    throw new Error("Packaged design app template .npmrc must set ignore-scripts=true.");
  }
  let marker;
  try {
    marker = JSON.parse(await readFile(path.join(template, "package.json"), "utf8"))?.aiden
      ?.designApp;
  } catch {
    throw new Error("Packaged design app template package.json must be valid JSON.");
  }
  if (marker !== 1)
    throw new Error(
      'Packaged design app template package.json must carry "aiden": {"designApp": 1}.',
    );
}

/** The bundled Next.js component board runner's zero-network shims (design mode v2 Phase 6b, S421). */
export const PACKAGED_DESIGN_BOARD_RUNNER_SHIMS = Object.freeze([
  "shims/next/link.mjs",
  "shims/next/image.mjs",
  "shims/next/navigation.mjs",
  "shims/next/router.mjs",
  "shims/next/head.mjs",
  "shims/next/dynamic.mjs",
  "shims/next/script.mjs",
  "shims/next/font.mjs",
]);

/** The bundled component board runner resource files that must ship as regular files (Phase 6b, S421, m3). */
export const PACKAGED_DESIGN_BOARD_RUNNER_RESOURCE_FILES = Object.freeze([
  "package.json",
  "package-lock.json",
  ".npmrc",
  ...PACKAGED_DESIGN_BOARD_RUNNER_SHIMS,
]);

/**
 * Design mode v2 Phase 6b (S421, m3): `<resources>/design-board-runner` holds
 * exact Vite + React plugin pins (never React itself), `.npmrc` with
 * `ignore-scripts=true`, committed `package-lock.json`, and zero-network
 * `shims/next/*.mjs`. Every file must ship as a regular non-symlinked file and
 * every shim must pass `node --check`.
 */
export async function verifyPackagedDesignBoardRunnerResources(resourcesDirectory) {
  const runnerDir = path.join(resourcesDirectory, "design-board-runner");
  for (const name of PACKAGED_DESIGN_BOARD_RUNNER_RESOURCE_FILES) {
    const info = await assertRegularFile(path.join(runnerDir, ...name.split("/"))).catch(
      () => null,
    );
    if (!info)
      throw new Error(
        `Packaged design board runner resource file must be a regular non-symlinked file: ${name}`,
      );
    if (info.size === 0)
      throw new Error(`Packaged design board runner resource file is empty: ${name}`);
  }
  const npmrc = await readFile(path.join(runnerDir, ".npmrc"), "utf8");
  if (!npmrc.split(/\r?\n/u).some((line) => line.trim() === "ignore-scripts=true")) {
    throw new Error("Packaged design board runner .npmrc must set ignore-scripts=true.");
  }
  let pkg;
  try {
    pkg = JSON.parse(await readFile(path.join(runnerDir, "package.json"), "utf8"));
  } catch {
    throw new Error("Packaged design board runner package.json must be valid JSON.");
  }
  if (pkg?.aiden?.designBoardRunner !== 1) {
    throw new Error(
      'Packaged design board runner package.json must carry "aiden": {"designBoardRunner": 1}.',
    );
  }
  if (pkg?.name !== "aiden-design-board-runner") {
    throw new Error(
      'Packaged design board runner package.json must set "name": "aiden-design-board-runner".',
    );
  }
  const deps = {
    ...(pkg?.dependencies ?? {}),
    ...(pkg?.devDependencies ?? {}),
  };
  if (deps.vite !== "8.3.5" || deps["@vitejs/plugin-react"] !== "6.0.3") {
    throw new Error(
      "Packaged design board runner package.json must pin exact vite 8.3.5 and @vitejs/plugin-react 6.0.3.",
    );
  }
  if ("react" in deps || "react-dom" in deps) {
    throw new Error("Packaged design board runner package.json must not pin react or react-dom.");
  }
  for (const shim of PACKAGED_DESIGN_BOARD_RUNNER_SHIMS) {
    const shimPath = path.join(runnerDir, ...shim.split("/"));
    try {
      await executeFile(process.execPath, ["--check", shimPath], {
        env: {},
        timeout: 30_000,
        maxBuffer: 256 * 1024,
      });
    } catch (error) {
      const detail =
        typeof error?.stderr === "string"
          ? error.stderr.trim().slice(-2_000)
          : String(error?.message ?? error);
      throw new Error(`Packaged design board runner shim failed node --check (${shim}): ${detail}`);
    }
  }
}

/** The Silero VAD model ships as an extra resource beside app.asar. */
export async function verifyPackagedSpeechResources(resourcesDirectory) {
  const file = path.join(resourcesDirectory, PACKAGED_SILERO_VAD_RESOURCE);
  const info = await assertRegularFile(file);
  if (info.size === 0) {
    throw new Error(`Packaged Silero VAD model is empty: ${file}`);
  }
}

export async function verifyPackagedGenerativeUiLibraries(appPath) {
  const directory = path.join(appPath, "Contents", "Resources", "generative-ui");
  for (const filename of REQUIRED_GENERATIVE_UI_LIBRARY_FILES) {
    const file = path.join(directory, filename);
    const info = await assertRegularFile(file);
    if (info.size === 0) {
      throw new Error(`Packaged Generative UI library is empty: ${file}`);
    }
  }
}

const PACKAGE_ROOT_MANIFEST = /\/node_modules\/((?:@[^/]+\/)?[^/]+)\/package\.json$/u;

/**
 * Returns `name@version` for every package the lockfile installs for
 * production. electron-builder may hoist a nested production copy to the top
 * of app.asar, so packages are compared by identity rather than install path.
 */
export function productionLockfilePackages(lockfile) {
  const packages = new Set();
  for (const [key, metadata] of Object.entries(lockfile?.packages ?? {})) {
    if (!key.includes("node_modules/") || metadata?.dev === true || metadata?.link === true)
      continue;
    const name =
      metadata.name ?? key.slice(key.lastIndexOf("node_modules/") + "node_modules/".length);
    packages.add(`${name}@${metadata.version}`);
  }
  return packages;
}

/**
 * Rejects app.asar entries that only help development: source maps (kept as
 * release symbols instead), type declarations, the esbuild toolchain that the
 * main process never loads, and any package the lockfile installs only for
 * development, such as renderer libraries that Vite already bundled.
 *
 * `manifests` lists each packaged package root as `{ entry, name, version }`.
 */
export function assertSlimPackagedEntries(entries, { manifests = [], productionPackages } = {}) {
  const problems = [];
  for (const raw of entries) {
    const entry = raw.replaceAll("\\", "/");
    if (entry.endsWith(".map")) problems.push(`source map ${entry}`);
    else if (/\.d\.[cm]?ts$/u.test(entry)) problems.push(`type declaration ${entry}`);
    else if (/\/node_modules\/(?:esbuild|@esbuild\/[^/]+)(?:\/|$)/u.test(entry))
      problems.push(`esbuild toolchain ${entry}`);
  }
  if (productionPackages) {
    for (const { entry, name, version } of manifests) {
      if (!productionPackages.has(`${name}@${version}`)) {
        problems.push(`development-only package ${name}@${version} at ${entry}`);
      }
    }
  }
  if (problems.length > 0) {
    const shown = problems.slice(0, 5).join("; ");
    const more = problems.length > 5 ? `; and ${problems.length - 5} more` : "";
    throw new Error(`Packaged app.asar ships development-only files: ${shown}${more}`);
  }
}

export async function verifyPackagedSlimness(
  appAsar,
  lockfilePath = path.join(repositoryRoot, "package-lock.json"),
) {
  await assertRegularFile(appAsar);
  const lockfile = JSON.parse(await readFile(lockfilePath, "utf8"));
  const entries = listPackage(appAsar, { isPack: false });
  const manifests = [];
  for (const raw of entries) {
    const entry = raw.replaceAll("\\", "/");
    if (!PACKAGE_ROOT_MANIFEST.test(entry)) continue;
    const manifest = JSON.parse(extractFile(appAsar, entry.slice(1)).toString("utf8"));
    if (typeof manifest.name === "string" && typeof manifest.version === "string") {
      manifests.push({ entry, name: manifest.name, version: manifest.version });
    }
  }
  assertSlimPackagedEntries(entries, {
    manifests,
    productionPackages: productionLockfilePackages(lockfile),
  });
}

export function assertPackagedMainBundleEntries(entries) {
  const normalized = entries.map((entry) => entry.replaceAll("\\", "/"));
  const entrySet = new Set(normalized);
  if (!entrySet.has("/build/main/index.js")) {
    throw new Error("Packaged app.asar is missing /build/main/index.js.");
  }
  const splitChunks = normalized.filter((entry) =>
    /^\/build\/main\/chunk-[A-Za-z0-9_-]+\.js$/u.test(entry),
  );
  if (splitChunks.length === 0) {
    throw new Error(
      "Packaged app.asar is missing split main-process chunks under /build/main/chunk-*.js.",
    );
  }
  const shippedMaps = normalized.filter((entry) => /^\/build\/main\/.*\.map$/u.test(entry));
  if (shippedMaps.length > 0) {
    throw new Error(
      `Packaged app.asar must not include main-process source maps: ${shippedMaps.slice(0, 5).join(", ")}`,
    );
  }
}

function walkAcornAst(node, visit) {
  if (!node || typeof node !== "object") return;
  if (Array.isArray(node)) {
    for (const child of node) walkAcornAst(child, visit);
    return;
  }
  if (typeof node.type === "string") visit(node);
  for (const value of Object.values(node)) {
    if (value && typeof value === "object") walkAcornAst(value, visit);
  }
}

function inspectPackagedMainModule(entryPath, source) {
  const comments = [];
  let ast;
  try {
    ast = parseAcorn(source, {
      ecmaVersion: "latest",
      sourceType: "module",
      onComment: comments,
    });
  } catch (error) {
    throw new Error(
      `Packaged main-process module is not valid ESM (${entryPath}): ${error instanceof Error ? error.message : String(error)}`,
    );
  }
  if (comments.some((comment) => /^[#@]\s*sourceMappingURL=/u.test(comment.value))) {
    throw new Error(`Packaged main-process module must not reference a source map: ${entryPath}`);
  }
  const relativeSpecifiers = new Set();
  walkAcornAst(ast, (node) => {
    const literal =
      (node.type === "ImportDeclaration" ||
        node.type === "ExportNamedDeclaration" ||
        node.type === "ExportAllDeclaration") &&
      node.source &&
      typeof node.source.value === "string"
        ? node.source.value
        : node.type === "ImportExpression" &&
            node.source?.type === "Literal" &&
            typeof node.source.value === "string"
          ? node.source.value
          : null;
    if (literal && (literal.startsWith("./") || literal.startsWith("../"))) {
      relativeSpecifiers.add(literal);
    }
  });
  return [...relativeSpecifiers];
}

const MAX_PACKAGED_MAIN_CHUNK_BYTES = 16 * 1024 * 1024;

export async function verifyPackagedMainBundle(appAsar) {
  await assertRegularFile(appAsar);
  const rawEntries = listPackage(appAsar, { isPack: false }).map((entry) =>
    entry.replaceAll("\\", "/"),
  );
  assertPackagedMainBundleEntries(rawEntries);

  const unpackedMainDir = path.join(`${appAsar}.unpacked`, "build", "main");
  try {
    const unpackedEntries = await readdir(unpackedMainDir);
    const unpackedMaps = unpackedEntries.filter((name) => name.endsWith(".map"));
    if (unpackedMaps.length > 0) {
      throw new Error(
        `Unpacked main-process directory must not include source maps: ${unpackedMaps.slice(0, 5).join(", ")}`,
      );
    }
  } catch (error) {
    if (error?.code !== "ENOENT") throw error;
  }

  const mainJsEntries = rawEntries.filter((entry) => /^\/build\/main\/[^/]+\.js$/u.test(entry));
  const mainJsSet = new Set(mainJsEntries);

  for (const normalizedEntry of mainJsEntries) {
    const asarRelative = normalizedEntry.slice(1);
    const info = statFile(appAsar, asarRelative, false);
    if (
      !info ||
      info.unpacked === true ||
      typeof info.size !== "number" ||
      !Number.isSafeInteger(info.size) ||
      info.size <= 0 ||
      info.size > MAX_PACKAGED_MAIN_CHUNK_BYTES ||
      typeof info.offset !== "string" ||
      "files" in info ||
      "link" in info
    ) {
      throw new Error(
        `Packaged main-process module must be a bounded packed regular file: ${normalizedEntry}`,
      );
    }
    const bytes = extractFile(appAsar, asarRelative, false);
    if (bytes.byteLength !== info.size) {
      throw new Error(
        `Packaged main-process module size does not match its ASAR entry: ${normalizedEntry}`,
      );
    }
    const relativeImports = inspectPackagedMainModule(normalizedEntry, bytes.toString("utf8"));
    for (const specifier of relativeImports) {
      const resolved = path.posix.normalize(
        path.posix.join(path.posix.dirname(normalizedEntry), specifier),
      );
      if (!mainJsSet.has(resolved)) {
        throw new Error(
          `Packaged main-process module ${normalizedEntry} imports missing chunk ${resolved}.`,
        );
      }
    }
  }
}

export function assertPackagedModelCatalogEntries(entries) {
  const normalized = new Set(entries.map((entry) => entry.replaceAll("\\", "/")));
  if (!normalized.has("/resources/model-capabilities.json")) {
    throw new Error("Packaged app.asar is missing the models.dev capability snapshot.");
  }
}

export async function verifyPackagedModelCatalogResources(
  appAsar,
  { expectedDigest, expectedSourcePath } = {},
) {
  await assertRegularFile(appAsar);
  assertPackagedModelCatalogEntries(listPackage(appAsar, { isPack: false }));
  const entry = statFile(appAsar, PACKAGED_MODELS_DEV_ENTRY, false);
  if (
    !entry ||
    typeof entry.size !== "number" ||
    !Number.isSafeInteger(entry.size) ||
    entry.size <= 0 ||
    entry.size > MAX_MODELS_DEV_SNAPSHOT_BYTES ||
    typeof entry.offset !== "string" ||
    entry.unpacked === true ||
    "files" in entry ||
    "link" in entry
  ) {
    throw new Error(
      "Packaged models.dev capability snapshot must be a bounded packed regular file.",
    );
  }
  const bytes = extractFile(appAsar, PACKAGED_MODELS_DEV_ENTRY, false);
  if (bytes.byteLength !== entry.size) {
    throw new Error("Packaged models.dev capability snapshot size does not match its ASAR entry.");
  }
  let snapshot;
  try {
    snapshot = JSON.parse(bytes.toString("utf8"));
  } catch {
    throw new Error("Packaged models.dev capability snapshot is not valid JSON.");
  }
  validateModelsDevSnapshot(snapshot);
  const compact = bytes.toString("utf8");
  if (compact !== JSON.stringify(snapshot)) {
    throw new Error("Packaged models.dev capability snapshot must be compact JSON.");
  }
  const resolvedExpectedDigest =
    expectedDigest ??
    (expectedSourcePath ? await expectedPackagedModelCatalogDigest(expectedSourcePath) : undefined);
  if (resolvedExpectedDigest !== undefined) {
    const actualDigest = modelCatalogDigest(compact);
    if (actualDigest !== resolvedExpectedDigest) {
      throw new Error(
        `Packaged models.dev capability snapshot digest (${actualDigest}) does not match the committed source snapshot (${resolvedExpectedDigest}).`,
      );
    }
  }
}

export function assertPackagedSubagentInferenceWorkerEntries(entries) {
  const normalized = new Set(entries.map((entry) => entry.replaceAll("\\", "/")));
  if (
    !normalized.has(`/${PACKAGED_SUBAGENT_INFERENCE_WORKER_ENTRY}`) ||
    !normalized.has(`/${PACKAGED_SUBAGENT_INFERENCE_RUNTIME_ENTRY}`)
  ) {
    throw new Error("Packaged app.asar is missing the subagent inference worker.");
  }
}

export async function verifyPackagedSubagentInferenceWorker(appAsar) {
  await assertRegularFile(appAsar);
  assertPackagedSubagentInferenceWorkerEntries(listPackage(appAsar, { isPack: false }));
  for (const workerEntry of [
    PACKAGED_SUBAGENT_INFERENCE_WORKER_ENTRY,
    PACKAGED_SUBAGENT_INFERENCE_RUNTIME_ENTRY,
  ]) {
    const entry = statFile(appAsar, workerEntry, false);
    if (
      !entry ||
      entry.unpacked === true ||
      typeof entry.size !== "number" ||
      !Number.isSafeInteger(entry.size) ||
      entry.size <= 0 ||
      entry.size > MAX_SUBAGENT_INFERENCE_WORKER_BYTES ||
      typeof entry.offset !== "string" ||
      "files" in entry ||
      "link" in entry
    ) {
      throw new Error("Packaged subagent inference worker must be a bounded packed regular file.");
    }
  }
  const bootstrap = extractFile(appAsar, PACKAGED_SUBAGENT_INFERENCE_WORKER_ENTRY, false).toString(
    "utf8",
  );
  const reachable = bootstrap.includes("@earendil-works/pi-ai/providers/all")
    ? ["bundled provider modules"]
    : await probeSubagentInferenceBootstrap(bootstrap);
  if (reachable.length > 0) {
    throw new Error(
      `Packaged subagent inference bootstrap must disable subprocesses before loading providers. Reachable from the provider runtime: ${reachable.join(", ")}.`,
    );
  }
}

const SUBAGENT_SUBPROCESS_ENTRY_POINTS = Object.freeze([
  "exec",
  "execFile",
  "execFileSync",
  "execSync",
  "fork",
  "spawn",
  "spawnSync",
]);
const SUBAGENT_PROMISE_ENTRY_POINTS = Object.freeze(["exec", "execFile", "fork", "spawn"]);

// Stands in for the provider runtime the bootstrap imports. It reports every
// child_process entry point it can still reach: one that is not a locked
// property, does not throw the lockdown error, or whose ESM named export still
// points at Node's original. Calls pass no arguments, so an unlocked original
// fails argument validation before it could start a process.
const SUBAGENT_BOOTSTRAP_PROBE = `import childProcess, * as namedExports from "node:child_process";
const trapped = (entry) => {
  if (typeof entry !== "function") return false;
  try {
    entry();
  } catch (error) {
    return error instanceof Error && /subprocesses are disabled/u.test(error.message);
  }
  return false;
};
const locked = (descriptor) =>
  descriptor !== undefined && descriptor.configurable === false && descriptor.writable === false;
const reachable = [];
for (const name of ${JSON.stringify(SUBAGENT_SUBPROCESS_ENTRY_POINTS)}) {
  const descriptor = Object.getOwnPropertyDescriptor(childProcess, name);
  if (!locked(descriptor) || !trapped(descriptor.value)) reachable.push(name);
  else if (namedExports[name] !== descriptor.value) reachable.push(\`import { \${name} }\`);
}
const promises = Object.getOwnPropertyDescriptor(childProcess, "promises");
for (const name of ${JSON.stringify(SUBAGENT_PROMISE_ENTRY_POINTS)}) {
  if (!locked(promises) || !Object.isFrozen(promises.value) || !trapped(promises.value[name])) {
    reachable.push(\`promises.\${name}\`);
  }
}
process.stdout.write(JSON.stringify({ reachable }));
`;

/**
 * Runs the packaged bootstrap under Node with a probe in place of the provider
 * runtime and returns the subprocess entry points the probe could reach. This
 * checks behavior rather than source text, so minified output is judged the
 * same as readable output.
 */
async function probeSubagentInferenceBootstrap(bootstrap) {
  const directory = await mkdtemp(path.join(os.tmpdir(), "aiden-subagent-bootstrap-probe-"));
  try {
    await Promise.all([
      writeFile(path.join(directory, "package.json"), '{"type":"module"}\n'),
      writeFile(path.join(directory, "subagent-inference-worker.js"), bootstrap),
      writeFile(
        path.join(directory, "subagent-inference-worker-runtime.js"),
        SUBAGENT_BOOTSTRAP_PROBE,
      ),
    ]);
    let stdout;
    try {
      ({ stdout } = await executeFile(
        process.execPath,
        [path.join(directory, "subagent-inference-worker.js")],
        { cwd: directory, env: {}, timeout: 30_000, maxBuffer: 64 * 1024 },
      ));
    } catch (error) {
      const detail = typeof error?.stderr === "string" ? error.stderr.trim().slice(-2_000) : "";
      return [`a bootstrap that failed to load the runtime${detail ? ` (${detail})` : ""}`];
    }
    try {
      const { reachable } = JSON.parse(stdout);
      if (Array.isArray(reachable) && reachable.every((entry) => typeof entry === "string")) {
        return reachable;
      }
    } catch {
      // Fall through: no report means the probe runtime never loaded.
    }
    return ["a bootstrap that never loaded the runtime"];
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
}

export function assertPackagedLocalSpeechWorkerEntries(entries) {
  const normalized = new Set(entries.map((entry) => entry.replaceAll("\\", "/")));
  if (!normalized.has(`/${PACKAGED_LOCAL_SPEECH_WORKER_ENTRY}`)) {
    throw new Error("Packaged app.asar is missing the on-device transcription worker.");
  }
}

export async function verifyPackagedLocalSpeechWorker(appAsar) {
  await assertRegularFile(appAsar);
  assertPackagedLocalSpeechWorkerEntries(listPackage(appAsar, { isPack: false }));
  const entry = statFile(appAsar, PACKAGED_LOCAL_SPEECH_WORKER_ENTRY, false);
  if (
    !entry ||
    entry.unpacked === true ||
    typeof entry.size !== "number" ||
    !Number.isSafeInteger(entry.size) ||
    entry.size <= 0 ||
    entry.size > MAX_LOCAL_SPEECH_WORKER_BYTES ||
    typeof entry.offset !== "string" ||
    "files" in entry ||
    "link" in entry
  ) {
    throw new Error(
      "Packaged on-device transcription worker must be a bounded packed regular file.",
    );
  }
}

export function assertPackagedSqlitePreflightWorkerEntries(entries) {
  const normalized = new Set(entries.map((entry) => entry.replaceAll("\\", "/")));
  if (!normalized.has(`/${PACKAGED_SQLITE_PREFLIGHT_WORKER_ENTRY}`)) {
    throw new Error("Packaged app.asar is missing the Bot SQLite preflight worker.");
  }
}

export async function verifyPackagedSqlitePreflightWorker(appAsar) {
  await assertRegularFile(appAsar);
  assertPackagedSqlitePreflightWorkerEntries(listPackage(appAsar, { isPack: false }));
  const entry = statFile(appAsar, PACKAGED_SQLITE_PREFLIGHT_WORKER_ENTRY, false);
  if (
    !entry ||
    entry.unpacked === true ||
    typeof entry.size !== "number" ||
    !Number.isSafeInteger(entry.size) ||
    entry.size <= 0 ||
    entry.size > MAX_SQLITE_PREFLIGHT_WORKER_BYTES ||
    typeof entry.offset !== "string" ||
    "files" in entry ||
    "link" in entry
  ) {
    throw new Error("Packaged Bot SQLite preflight worker must be a bounded packed regular file.");
  }
}

// Lints a fixed DESIGN.md with the extracted linter and prints what it found.
const DESIGN_MD_LINT_PROBE = `const { lint } = await import(process.argv[1]);
const report = lint("---\\nname: Probe\\ncolors:\\n  primary: \\"#1A1C1E\\"\\n  surface: \\"#FFFFFF\\"\\n---\\n\\n## Overview\\n\\nProbe.\\n");
process.stdout.write(JSON.stringify({
  summary: report.summary,
  sections: report.sections,
  rules: report.findings.map((finding) => finding.rule),
}));`;

/**
 * The DESIGN.md linter ships packed and trimmed (spec S42): the lint worker,
 * the linter entry and the spec config it reads are bounded packed regular
 * files; the package's CLI, its top-level spec files, its nested
 * node_modules and the packages only its CLI needs are absent; and the packed
 * linter, extracted and run under
 * Node, lints a fixed DESIGN.md with its rules.
 */
export async function verifyPackagedDesignMdLinter(appAsar) {
  await assertRegularFile(appAsar);
  for (const name of PACKAGED_DESIGN_MD_ENTRIES) {
    const entry = statFile(appAsar, name, false);
    if (
      !entry ||
      entry.unpacked === true ||
      !Number.isSafeInteger(entry.size) ||
      entry.size <= 0 ||
      entry.size > MAX_DESIGN_MD_ENTRY_BYTES ||
      typeof entry.offset !== "string" ||
      "files" in entry ||
      "link" in entry
    ) {
      throw new Error(
        `Packaged DESIGN.md linter entry must be a bounded packed regular file: ${name}`,
      );
    }
  }
  const entries = listPackage(appAsar, { isPack: false }).map((entry) =>
    entry.replaceAll("\\", "/").replace(/^\//u, ""),
  );
  const shipped = new Set(entries);
  const cliOnly = new Set(DESIGN_MD_ONLY_DEPENDENCIES);
  const trimmed = [
    ...TRIMMED_DESIGN_MD_ENTRIES.filter((entry) => shipped.has(entry)),
    ...entries
      .filter((entry) => entry.startsWith(`${PACKAGED_DESIGN_MD_PACKAGE}/node_modules/`))
      .slice(0, 5),
    ...entries
      .filter((entry) =>
        [...entry.matchAll(/(?:^|\/)node_modules\/([^/]+)(?=\/)/gu)].some((match) =>
          cliOnly.has(match[1]),
        ),
      )
      .slice(0, 5),
  ];
  if (trimmed.length > 0) {
    throw new Error(`Packaged app.asar ships trimmed DESIGN.md files: ${trimmed.join(", ")}`);
  }

  const directory = await mkdtemp(path.join(os.tmpdir(), "aiden-design-md-linter-probe-"));
  try {
    const linterPrefix = `${PACKAGED_DESIGN_MD_PACKAGE}/dist/linter/`;
    for (const name of [
      `${PACKAGED_DESIGN_MD_PACKAGE}/package.json`,
      ...entries.filter((entry) => entry.startsWith(linterPrefix)),
    ]) {
      const entry = statFile(appAsar, name, false);
      if (!entry || "files" in entry || "link" in entry) continue;
      const target = path.join(
        directory,
        ...name.slice(PACKAGED_DESIGN_MD_PACKAGE.length + 1).split("/"),
      );
      await mkdir(path.dirname(target), { recursive: true });
      await writeFile(target, extractFile(appAsar, name, false));
    }
    let report;
    try {
      const { stdout } = await executeFile(
        process.execPath,
        [
          "--input-type=module",
          "-e",
          DESIGN_MD_LINT_PROBE,
          pathToFileURL(path.join(directory, "dist", "linter", "index.js")).href,
        ],
        { cwd: directory, env: {}, timeout: 30_000, maxBuffer: 256 * 1024 },
      );
      report = JSON.parse(stdout);
    } catch (error) {
      const detail =
        typeof error?.stderr === "string" && error.stderr.trim()
          ? error.stderr.trim().slice(-2_000)
          : String(error?.message ?? error);
      throw new Error(`Packaged DESIGN.md linter could not lint a fixture: ${detail}`);
    }
    // The fixture has no typography, so the rules must warn about it, and nothing else.
    if (
      report?.summary?.errors !== 0 ||
      report?.summary?.warnings !== 1 ||
      !Array.isArray(report.rules) ||
      !report.rules.includes("missing-typography") ||
      JSON.stringify(report.sections) !== JSON.stringify(["Overview"])
    ) {
      throw new Error(
        `Packaged DESIGN.md linter could not lint a fixture: unexpected report ${JSON.stringify(report).slice(0, 500)}`,
      );
    }
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
}

/** Extracts real ESM static/dynamic import specifiers while ignoring string/template/comment contents. */
const REGEX_PRECEDING_WORDS = new Set([
  "return",
  "case",
  "throw",
  "in",
  "of",
  "typeof",
  "void",
  "delete",
  "new",
  "yield",
  "await",
  "else",
  "do",
]);

const PAREN_REGEX_KEYWORDS = new Set(["if", "while", "for", "with"]);

export function findBareExternalImports(source) {
  const bare = [];
  const len = source.length;
  let i = 0;
  let lastWord = "";
  let canStartRegex = true;
  const parenStack = [];
  const isWord = (c) =>
    (c >= 65 && c <= 90) || (c >= 97 && c <= 122) || (c >= 48 && c <= 57) || c === 95 || c === 36;
  const readString = (quote) => {
    const start = i + 1;
    i += 1;
    while (i < len) {
      const c = source.charCodeAt(i);
      if (c === 92) {
        i += 2;
        continue;
      }
      if (c === quote) {
        const val = source.slice(start, i);
        i += 1;
        return val;
      }
      i += 1;
    }
    return null;
  };
  const skipRegex = () => {
    i += 1;
    let inClass = false;
    while (i < len) {
      const rc = source.charCodeAt(i);
      if (rc === 92) {
        i += 2;
        continue;
      }
      if (rc === 10 || rc === 13) break;
      if (rc === 91) {
        inClass = true;
        i += 1;
        continue;
      }
      if (rc === 93) {
        inClass = false;
        i += 1;
        continue;
      }
      if (rc === 47 && !inClass) {
        i += 1;
        while (i < len && isWord(source.charCodeAt(i))) i += 1;
        break;
      }
      i += 1;
    }
  };
  const checkSpec = (spec) => {
    if (spec && !spec.startsWith("node:") && !spec.startsWith(".") && !spec.startsWith("/"))
      bare.push(spec);
  };
  while (i < len) {
    const c = source.charCodeAt(i);
    if (c === 32 || c === 9 || c === 10 || c === 13) {
      i += 1;
      continue;
    }
    if (c === 47 && i + 1 < len && source.charCodeAt(i + 1) === 47) {
      i += 2;
      while (i < len && source.charCodeAt(i) !== 10) i += 1;
      continue;
    }
    if (c === 47 && i + 1 < len && source.charCodeAt(i + 1) === 42) {
      const end = source.indexOf("*/", i + 2);
      i = end < 0 ? len : end + 2;
      continue;
    }
    if (c === 47 && canStartRegex) {
      skipRegex();
      lastWord = "";
      canStartRegex = false;
      continue;
    }
    if (c === 96) {
      // Skip template literal contents, tracking nested `${...}` brace depth, strings, regexes, comments, parens, and nested templates.
      const stack = [{ braceDepth: 0, canStartRegex: true, lastWord: "", parenStack: [] }];
      i += 1;
      while (i < len && stack.length > 0) {
        const frame = stack[stack.length - 1];
        const tc = source.charCodeAt(i);
        if (frame.braceDepth === 0) {
          if (tc === 92) {
            i += 2;
            continue;
          }
          if (tc === 36 && i + 1 < len && source.charCodeAt(i + 1) === 123) {
            frame.braceDepth = 1;
            frame.canStartRegex = true;
            frame.lastWord = "";
            frame.parenStack = [];
            i += 2;
            continue;
          }
          if (tc === 96) {
            stack.pop();
            i += 1;
            continue;
          }
          i += 1;
        } else {
          if (tc === 32 || tc === 9 || tc === 10 || tc === 13) {
            i += 1;
            continue;
          }
          if (tc === 34 || tc === 39) {
            readString(tc);
            frame.lastWord = "";
            frame.canStartRegex = false;
            continue;
          }
          if (tc === 96) {
            stack.push({
              braceDepth: 0,
              canStartRegex: true,
              lastWord: "",
              parenStack: [],
            });
            frame.lastWord = "";
            frame.canStartRegex = false;
            i += 1;
            continue;
          }
          if (tc === 47 && i + 1 < len && source.charCodeAt(i + 1) === 47) {
            i += 2;
            while (i < len && source.charCodeAt(i) !== 10) i += 1;
            continue;
          }
          if (tc === 47 && i + 1 < len && source.charCodeAt(i + 1) === 42) {
            const end = source.indexOf("*/", i + 2);
            i = end < 0 ? len : end + 2;
            continue;
          }
          if (tc === 47 && frame.canStartRegex) {
            skipRegex();
            frame.lastWord = "";
            frame.canStartRegex = false;
            continue;
          }
          if (isWord(tc)) {
            const s = i;
            while (i < len && isWord(source.charCodeAt(i))) i += 1;
            frame.lastWord = source.slice(s, i);
            frame.canStartRegex = REGEX_PRECEDING_WORDS.has(frame.lastWord);
            continue;
          }
          if (tc === 40) {
            frame.parenStack.push(PAREN_REGEX_KEYWORDS.has(frame.lastWord));
            frame.lastWord = "";
            frame.canStartRegex = true;
            i += 1;
            continue;
          }
          if (tc === 41) {
            frame.canStartRegex =
              frame.parenStack.length > 0 ? Boolean(frame.parenStack.pop()) : false;
            frame.lastWord = "";
            i += 1;
            continue;
          }
          if (tc === 123) {
            frame.braceDepth += 1;
            frame.lastWord = "";
            frame.canStartRegex = true;
            i += 1;
            continue;
          }
          if (tc === 125) {
            frame.braceDepth -= 1;
            frame.lastWord = "";
            frame.canStartRegex = false;
            i += 1;
            continue;
          }
          frame.lastWord = "";
          frame.canStartRegex = tc !== 93;
          i += 1;
        }
      }
      lastWord = "";
      canStartRegex = false;
      continue;
    }
    if (c === 34 || c === 39) {
      const val = readString(c);
      if (lastWord === "from" || lastWord === "import") checkSpec(val);
      lastWord = "";
      canStartRegex = false;
      continue;
    }
    if (isWord(c)) {
      const s = i;
      while (i < len && isWord(source.charCodeAt(i))) i += 1;
      lastWord = source.slice(s, i);
      canStartRegex = REGEX_PRECEDING_WORDS.has(lastWord);
      continue;
    }
    if (c === 40) {
      if (lastWord === "import") {
        // Dynamic import("...")
        parenStack.push(false);
        i += 1;
        while (
          i < len &&
          (source.charCodeAt(i) === 32 || source.charCodeAt(i) === 9 || source.charCodeAt(i) === 10)
        )
          i += 1;
        if (i < len && (source.charCodeAt(i) === 34 || source.charCodeAt(i) === 39)) {
          checkSpec(readString(source.charCodeAt(i)));
        }
        lastWord = "";
        canStartRegex = true;
        continue;
      }
      parenStack.push(PAREN_REGEX_KEYWORDS.has(lastWord));
      lastWord = "";
      canStartRegex = true;
      i += 1;
      continue;
    }
    if (c === 41) {
      canStartRegex = parenStack.length > 0 ? Boolean(parenStack.pop()) : false;
      lastWord = "";
      i += 1;
      continue;
    }
    lastWord = "";
    canStartRegex = c !== 93 && c !== 125;
    i += 1;
  }
  return bare;
}

/**
 * Design mode v2 Phase 6a (S395, m-E, m-F): the component board runner ships
 * ASAR-unpacked so the person's standalone `node` can execute it outside the
 * asar, must pass `node --check`, and must have zero bare imports outside `node:*`.
 */
export async function verifyPackagedDesignBoardRunner(appAsar) {
  await assertRegularFile(appAsar);
  let entry;
  try {
    entry = statFile(appAsar, PACKAGED_DESIGN_BOARD_RUNNER_ENTRY, false);
  } catch {
    entry = null;
  }
  if (
    !entry ||
    entry.unpacked !== true ||
    typeof entry.size !== "number" ||
    !Number.isSafeInteger(entry.size) ||
    entry.size <= 0 ||
    entry.size > MAX_DESIGN_BOARD_RUNNER_BYTES ||
    "files" in entry ||
    "link" in entry
  ) {
    throw new Error(
      `Packaged design board runner must be a bounded ASAR-unpacked regular file: ${PACKAGED_DESIGN_BOARD_RUNNER_ENTRY}`,
    );
  }
  const unpackedFile = path.join(`${appAsar}.unpacked`, PACKAGED_DESIGN_BOARD_RUNNER_ENTRY);
  const info = await assertRegularFile(unpackedFile);
  if (info.size <= 0 || info.size > MAX_DESIGN_BOARD_RUNNER_BYTES) {
    throw new Error(`Packaged design board runner size out of bounds: ${unpackedFile}`);
  }
  const source = await readFile(unpackedFile, "utf8");
  const bare = findBareExternalImports(source);
  if (bare.length > 0) {
    throw new Error(
      `Packaged design board runner must not import bare external packages: ${bare[0]}`,
    );
  }
  try {
    await executeFile(process.execPath, ["--check", unpackedFile], {
      env: {},
      timeout: 30_000,
      maxBuffer: 256 * 1024,
    });
  } catch (error) {
    const detail =
      typeof error?.stderr === "string"
        ? error.stderr.trim().slice(-2_000)
        : String(error?.message ?? error);
    throw new Error(`Packaged design board runner failed node --check: ${detail}`);
  }
}

/** The Metal speech engine's native libraries ship unpacked beside app.asar. */
export async function verifyPackagedMetalSpeechEngine(appAsar) {
  await assertRegularFile(appAsar);
  for (const entryPath of PACKAGED_METAL_SPEECH_ENTRIES) {
    const entry = statFile(appAsar, entryPath, false);
    if (!entry || entry.unpacked !== true || "files" in entry || "link" in entry) {
      throw new Error(`Packaged Metal speech library must be ASAR-unpacked: ${entryPath}`);
    }
    const file = path.join(`${appAsar}.unpacked`, entryPath);
    const info = await assertRegularFile(file);
    if (info.size === 0) {
      throw new Error(`Packaged Metal speech library is empty: ${file}`);
    }
  }
}

export async function verifyPackagedVccWorker(appAsar) {
  await assertRegularFile(appAsar);
  for (const name of ["build/main/pi-vcc-worker.js", "THIRD_PARTY_NOTICES.md"]) {
    const entry = statFile(appAsar, name, false);
    if (
      !entry ||
      entry.unpacked === true ||
      !Number.isSafeInteger(entry.size) ||
      entry.size <= 0 ||
      entry.size > 4 * 1024 * 1024 ||
      typeof entry.offset !== "string" ||
      "files" in entry ||
      "link" in entry
    ) {
      throw new Error("Packaged VCC worker and attribution must be bounded packed regular files.");
    }
  }
  const notices = extractFile(appAsar, "THIRD_PARTY_NOTICES.md").toString("utf8");
  if (
    !notices.includes("## pi-vcc") ||
    !notices.includes("1f1575b6e0a07df51e0a9ea8413394ccac3714ae")
  ) {
    throw new Error("Packaged VCC attribution is missing.");
  }
}

export function assertPackagedNodePtyHelperEntries(entries) {
  const normalized = new Set(
    entries.map((entry) => entry.replaceAll("\\", "/").replace(/^\//u, "")),
  );
  const missing = REQUIRED_NODE_PTY_HELPER_ENTRIES.filter((entry) => !normalized.has(entry));
  if (missing.length > 0) {
    throw new Error(
      `Packaged app.asar is missing node-pty spawn-helper entries: ${missing.join(", ")}`,
    );
  }
}

export function assertNodePtySpawnHelperMode(mode, file) {
  const permissions = mode & 0o777;
  if (permissions !== 0o755) {
    throw new Error(
      `Expected node-pty spawn-helper mode 0755 for ${file}, received 0${permissions.toString(8)}`,
    );
  }
}

/**
 * Verify the exact packaged runtime contract used by TerminalService: both
 * macOS helpers are ASAR-unpacked regular files with executable permissions.
 */
export async function verifyPackagedNodePtyResources(appAsar) {
  await assertRegularFile(appAsar);
  const packageEntries = listPackage(appAsar, { isPack: false });
  assertPackagedNodePtyHelperEntries(packageEntries);
  for (const entryPath of REQUIRED_NODE_PTY_HELPER_ENTRIES) {
    const entry = statFile(appAsar, entryPath, false);
    if (
      !entry ||
      entry.unpacked !== true ||
      typeof entry.size !== "number" ||
      entry.size <= 0 ||
      "files" in entry ||
      "link" in entry
    ) {
      throw new Error(
        `Packaged node-pty spawn-helper must be an unpacked regular file: ${entryPath}`,
      );
    }
    const helper = path.join(`${appAsar}.unpacked`, entryPath);
    const info = await assertRegularFile(helper);
    assertNodePtySpawnHelperMode(info.mode, helper);
  }
}

export function assertComputerUseExecutableMode(mode, file) {
  const permissions = mode & 0o777;
  if (permissions !== 0o755) {
    throw new Error(
      `Expected Computer Use executable mode 0755 for ${file}, received 0${permissions.toString(8)}`,
    );
  }
}

export function assertByteForByteMatch(actual, expected, file) {
  if (!Buffer.from(actual).equals(Buffer.from(expected))) {
    throw new Error(`Packaged Computer Use resource differs from the reviewed copy: ${file}`);
  }
}

export function assertComputerUseBundleExecutable(executable) {
  if (executable !== CUA_DRIVER_HELPER_EXECUTABLE) {
    throw new Error(
      `Unexpected Computer Use CFBundleExecutable: expected ${CUA_DRIVER_HELPER_EXECUTABLE}, received ${executable}`,
    );
  }
}

export function assertComputerUseMinimumSystemVersion(version) {
  if (version !== "14.4") {
    throw new Error(
      `Unexpected Computer Use minimum macOS version: expected 14.4, received ${version}`,
    );
  }
}

export function assertMatchingHostCodeHashes(bundleCdHash, executableCdHash) {
  const pattern = /^[0-9a-f]{40}$/;
  if (!pattern.test(bundleCdHash) || bundleCdHash !== executableCdHash) {
    throw new Error(
      "The signed Aiden bundle and its live host executable do not share one exact CDHash.",
    );
  }
}

export function assertHardenedRuntime(codeDisplay, target = "signed code") {
  if (!/^CodeDirectory .* flags=0x[0-9a-f]+\([^\n)]*\bruntime\b[^\n)]*\)/m.test(codeDisplay)) {
    throw new Error(`Hardened runtime is not enabled for ${target}`);
  }
}

export function assertDeveloperIdSignature(codeDisplay, target = "signed code") {
  if (
    !codeDisplay.includes("Authority=Developer ID Application:") ||
    !codeDisplay.includes(`TeamIdentifier=${AIDEN_SIGNING_TEAM_ID}`)
  ) {
    throw new Error(
      `Distribution code is not signed by Aiden's Developer ID Application identity: ${target}`,
    );
  }
}

export function assertComputerUseMachOMinimum(buildDisplay) {
  const platforms = [...buildDisplay.matchAll(/^\s*platform\s+(\S+)\s*$/gm)].map(
    (match) => match[1],
  );
  const minimums = [...buildDisplay.matchAll(/^\s*minos\s+(\S+)\s*$/gm)].map((match) => match[1]);
  if (
    platforms.length !== 1 ||
    platforms[0] !== "MACOS" ||
    minimums.length !== 1 ||
    minimums[0] !== "14.4"
  ) {
    throw new Error(
      `Computer Use broker LC_BUILD_VERSION is not pinned to macOS 14.4: ${platforms.join(",")}/${minimums.join(",")}`,
    );
  }
}

export function assertExactUniversalArchitectures(architectureDisplay, target = "native helper") {
  const architectures = architectureDisplay.trim().split(/\s+/u).filter(Boolean);
  const architectureSet = new Set(architectures);
  if (
    architectures.length !== REQUIRED_UNIVERSAL_ARCHITECTURES.length ||
    architectureSet.size !== REQUIRED_UNIVERSAL_ARCHITECTURES.length ||
    REQUIRED_UNIVERSAL_ARCHITECTURES.some((architecture) => !architectureSet.has(architecture))
  ) {
    throw new Error(
      `${target} must contain exactly the arm64 and x86_64 architectures: ${architectures.join(",") || "(none)"}`,
    );
  }
}

export function assertMacOSArchitectureMinimum(
  buildDisplay,
  target = "native helper",
  architecture = "unknown",
) {
  const platforms = [...buildDisplay.matchAll(/^\s*platform\s+(\S+)\s*$/gm)].map(
    (match) => match[1],
  );
  const minimums = [...buildDisplay.matchAll(/^\s*minos\s+(\S+)\s*$/gm)].map((match) => match[1]);
  if (
    platforms.length !== 1 ||
    platforms[0] !== "MACOS" ||
    minimums.length !== 1 ||
    minimums[0] !== "14.4"
  ) {
    throw new Error(
      `${target} ${architecture} slice is not pinned to macOS 14.4: ${platforms.join(",")}/${minimums.join(",")}`,
    );
  }
}

export async function verifyUniversalMacOSHelper(file, target = "native helper") {
  const { stdout: architectureDisplay } = await run("/usr/bin/lipo", ["-archs", file]);
  assertExactUniversalArchitectures(architectureDisplay, target);
  for (const architecture of REQUIRED_UNIVERSAL_ARCHITECTURES) {
    const { stdout, stderr } = await run("/usr/bin/vtool", [
      "-arch",
      architecture,
      "-show-build",
      file,
    ]);
    assertMacOSArchitectureMinimum(`${stdout}\n${stderr}`, target, architecture);
  }
}

async function verifySignature(target, { deep = false, identifier, teamId }) {
  const args = ["--verify"];
  if (deep) args.push("--deep");
  args.push("--strict", "--verbose=2", `-R=${appleRequirement({ identifier, teamId })}`, target);
  await run("/usr/bin/codesign", args);
}

async function readEntitlements(target) {
  const { stdout } = await run("/usr/bin/codesign", [
    "--display",
    "--xml",
    "--entitlements",
    "/dev/stdout",
    target,
  ]);
  return stdout;
}

async function readCodeDisplay(target) {
  const result = await run("/usr/bin/codesign", ["--display", "--verbose=4", target]);
  return `${result.stdout}\n${result.stderr}`;
}

function cdHashFromCodeDisplay(display, target) {
  const match = display.match(/^CDHash=([0-9a-f]{40})$/m);
  if (!match) throw new Error(`Signed code omitted an exact SHA-1 CDHash: ${target}`);
  return match[1];
}

export async function packagedArtifactIdentity(appPath) {
  const resolvedApp = path.resolve(appPath);
  const infoPlist = path.join(resolvedApp, "Contents", "Info.plist");
  return {
    bundleIdentifier: await readInfoPlistValue(infoPlist, "CFBundleIdentifier"),
    bundleVersion: await readInfoPlistValue(infoPlist, "CFBundleVersion"),
    shortVersion: await readInfoPlistValue(infoPlist, "CFBundleShortVersionString"),
    cdHash: cdHashFromCodeDisplay(await readCodeDisplay(resolvedApp), resolvedApp),
    appAsarSha256: await sha256(path.join(resolvedApp, "Contents", "Resources", "app.asar")),
  };
}

export function assertSamePackagedArtifactIdentity(expected, actual, source) {
  for (const field of [
    "bundleIdentifier",
    "bundleVersion",
    "shortVersion",
    "cdHash",
    "appAsarSha256",
  ]) {
    if (actual?.[field] !== expected?.[field]) {
      throw new Error(`${source} does not contain the verified staging app (${field} mismatch).`);
    }
  }
}

export function assertMinimalComputerUseEntitlements(entitlements) {
  const keys = [...entitlements.matchAll(/<key>([^<]+)<\/key>/g)].map((match) => match[1]);
  if (keys.length > 0) {
    throw new Error(`Computer Use broker has unexpected entitlements: ${keys.join(", ")}`);
  }
}

function assertExactTrueEntitlements(entitlements, expectedKeys, description) {
  const expected = [...expectedKeys].sort();
  const actual = [...entitlements.matchAll(/<key>([^<]+)<\/key>/g)].map((match) => match[1]).sort();
  const enabled = [...entitlements.matchAll(/<key>([^<]+)<\/key>\s*<true\s*\/>/g)]
    .map((match) => match[1])
    .sort();
  if (
    JSON.stringify(actual) !== JSON.stringify(expected) ||
    JSON.stringify(enabled) !== JSON.stringify(expected)
  ) {
    throw new Error(`${description}: ${actual.join(", ")}`);
  }
}

export function assertElectronEntitlements(entitlements) {
  assertExactTrueEntitlements(
    entitlements,
    [
      "com.apple.security.automation.apple-events",
      "com.apple.security.cs.allow-jit",
      "com.apple.security.cs.allow-unsigned-executable-memory",
      "com.apple.security.cs.disable-library-validation",
      "com.apple.security.device.audio-input",
    ],
    "Electron executable entitlements differ from the pinned runtime set",
  );
}

export function assertFormFillHelperEntitlements(entitlements) {
  assertExactTrueEntitlements(
    entitlements,
    [
      "com.apple.security.cs.allow-jit",
      "com.apple.security.cs.allow-unsigned-executable-memory",
      "com.apple.security.cs.disable-library-validation",
      "com.apple.security.device.audio-input",
    ],
    "CUA-S1 forms helper entitlements differ from the pinned inherit set",
  );
}

export function assertElectronHelperEntitlements(entitlements) {
  assertExactTrueEntitlements(
    entitlements,
    [
      "com.apple.security.cs.allow-jit",
      "com.apple.security.cs.allow-unsigned-executable-memory",
      "com.apple.security.cs.disable-library-validation",
      "com.apple.security.device.audio-input",
    ],
    "Electron helper entitlements differ from the pinned inherited set",
  );
}

async function readInfoPlistValue(infoPlist, key) {
  const { stdout } = await run("/usr/bin/plutil", ["-extract", key, "raw", "-o", "-", infoPlist]);
  return stdout.trim();
}

async function verifyReviewedResource(packagedFile, reviewedFile) {
  await Promise.all([assertRegularFile(packagedFile), assertRegularFile(reviewedFile)]);
  const [packagedBytes, reviewedBytes] = await Promise.all([
    readFile(packagedFile),
    readFile(reviewedFile),
  ]);
  assertByteForByteMatch(packagedBytes, reviewedBytes, packagedFile);
}

export async function verifyReviewedComputerUseInfoPlist(
  packagedFile,
  reviewedFile = reviewedHelperInfoPlistPath,
) {
  await verifyReviewedResource(packagedFile, reviewedFile);
}

async function collectComputerUseHelperTree(root, directory = root, entries = []) {
  for (const entry of await readdir(directory, { withFileTypes: true })) {
    const absolutePath = path.join(directory, entry.name);
    const info = await lstat(absolutePath);
    const relativePath = path.relative(root, absolutePath);
    const type = info.isSymbolicLink()
      ? "symlink"
      : info.isDirectory()
        ? "directory"
        : info.isFile()
          ? "file"
          : "other";
    entries.push(`${type}:${relativePath}`);
    if (info.isDirectory()) {
      await collectComputerUseHelperTree(root, absolutePath, entries);
    }
  }
  return entries;
}

export async function verifyExactComputerUseHelperTree(helperApp) {
  const rootInfo = await lstat(helperApp);
  if (
    !rootInfo.isDirectory() ||
    rootInfo.isSymbolicLink() ||
    (await realpath(helperApp)) !== helperApp
  ) {
    throw new Error(`Expected a regular non-symlinked Computer Use helper: ${helperApp}`);
  }
  const actual = (await collectComputerUseHelperTree(helperApp)).sort();
  if (JSON.stringify(actual) !== JSON.stringify(EXPECTED_COMPUTER_USE_HELPER_TREE)) {
    throw new Error(
      `Computer Use helper tree differs from the reviewed payload: ${actual.join(", ")}`,
    );
  }
}

/** Lume keeps exactly the two entitlements its upstream signature grants. */
export function assertLumeEntitlements(entitlements) {
  assertExactTrueEntitlements(
    entitlements,
    LUME_ENTITLEMENTS,
    "Lume must keep exactly its upstream virtualization entitlements",
  );
}

/** Lume ships for Apple silicon only; the universal-helper check does not apply. */
export function assertLumeArchitecture(architectureDisplay) {
  const architectures = architectureDisplay.trim().split(/\s+/u).filter(Boolean);
  if (architectures.length !== 1 || architectures[0] !== "arm64") {
    throw new Error(`Lume must be an arm64-only executable: ${architectures.join(",") || "none"}`);
  }
}

/**
 * The packaged Lume bundle must be the pinned upstream release, untouched:
 * reviewed provenance and notice, the exact bundle tree, the binary's size and
 * hash (checked before any tool reads it), bundle identity, the deep upstream
 * signature, its two entitlements, and the embedded provisioning profile.
 */
export async function verifyPackagedLume(
  appPath,
  {
    runCommand = run,
    hash = sha256,
    reviewedProvenance = reviewedLumeProvenancePath,
    reviewedLicense = reviewedLumeLicenseNoticePath,
  } = {},
) {
  const paths = packagedLumePaths(appPath);
  assertLumeArtifactProvenance(JSON.parse(await readFile(reviewedProvenance, "utf8")));
  await verifyReviewedResource(paths.outerProvenance, reviewedProvenance);
  await verifyReviewedResource(paths.outerLicenseNotice, reviewedLicense);

  const bundle = await lstat(paths.lumeApp);
  if (
    !bundle.isDirectory() ||
    bundle.isSymbolicLink() ||
    (await realpath(paths.lumeApp)) !== paths.lumeApp
  ) {
    throw new Error(`Expected a regular non-symlinked lume.app: ${paths.lumeApp}`);
  }
  const tree = (await collectComputerUseHelperTree(paths.lumeApp)).sort();
  if (JSON.stringify(tree) !== JSON.stringify([...LUME_APP_TREE])) {
    throw new Error(
      `The packaged lume.app tree differs from the pinned release: ${tree.join(", ")}`,
    );
  }
  const binary = await assertRegularFile(paths.binary);
  assertComputerUseExecutableMode(binary.mode, paths.binary);
  if (binary.size !== LUME_ARTIFACT_PROVENANCE.binaryBytes) {
    throw new Error(`Packaged Lume size mismatch: ${binary.size} bytes`);
  }
  const binaryHash = await hash(paths.binary);
  if (binaryHash !== LUME_ARTIFACT_PROVENANCE.binarySha256) {
    throw new Error(
      `Packaged Lume hash mismatch: expected ${LUME_ARTIFACT_PROVENANCE.binarySha256}, received ${binaryHash}`,
    );
  }
  const profile = await assertRegularFile(paths.provisioningProfile);
  if (profile.size === 0) throw new Error("The packaged Lume provisioning profile is empty.");

  const plistValue = async (key) =>
    (
      await runCommand("/usr/bin/plutil", ["-extract", key, "raw", "-o", "-", paths.infoPlist])
    ).stdout.trim();
  if ((await plistValue("CFBundleIdentifier")) !== LUME_ARTIFACT_PROVENANCE.bundleIdentifier) {
    throw new Error(`Unexpected Lume bundle identifier in ${paths.infoPlist}`);
  }
  if ((await plistValue("CFBundleVersion")) !== LUME_ARTIFACT_PROVENANCE.bundleVersion) {
    throw new Error(`Unexpected Lume bundle version in ${paths.infoPlist}`);
  }
  await runCommand("/usr/bin/codesign", [
    "--verify",
    "--deep",
    "--strict",
    "--verbose=2",
    `-R=${lumeRequirement()}`,
    paths.lumeApp,
  ]);
  const entitlements = await runCommand("/usr/bin/codesign", [
    "--display",
    "--xml",
    "--entitlements",
    "/dev/stdout",
    paths.binary,
  ]);
  assertLumeEntitlements(entitlements.stdout);
  assertLumeArchitecture((await runCommand("/usr/bin/lipo", ["-archs", paths.binary])).stdout);
}

function isElfAarch64Header(bytes) {
  return (
    bytes.length >= 20 &&
    bytes[0] === 0x7f &&
    bytes[1] === 0x45 &&
    bytes[2] === 0x4c &&
    bytes[3] === 0x46 &&
    bytes[4] === 2 &&
    bytes[5] === 1 &&
    bytes.readUInt16LE(18) === 183
  );
}

/**
 * Verifies the vendored Linux arm64 `cua-driver` binary and provenance packaged
 * for Bot computers under `Contents/Resources/bot-computers/`.
 */
export async function verifyPackagedLinuxGuestDriver(
  appPath,
  {
    reviewedProvenance = reviewedLinuxGuestDriverProvenancePath,
    expectedBytes = CUA_DRIVER_LINUX_ARM64_ARTIFACT_PROVENANCE.binaryBytes,
    expectedSha256 = CUA_DRIVER_LINUX_ARM64_SHA256,
  } = {},
) {
  const paths = packagedLinuxGuestDriverPaths(appPath);
  const dirInfo = await lstat(paths.dir);
  if (
    !dirInfo.isDirectory() ||
    dirInfo.isSymbolicLink() ||
    (await realpath(paths.dir)) !== paths.dir
  ) {
    throw new Error(`Expected a regular non-symlinked Linux guest driver directory: ${paths.dir}`);
  }
  const driverInfo = await assertRegularFile(paths.driver);
  await assertRegularFile(paths.provenance);

  assertCuaDriverLinuxArm64ArtifactProvenance(
    JSON.parse(await readFile(reviewedProvenance, "utf8")),
  );
  await verifyReviewedResource(paths.provenance, reviewedProvenance);

  if (driverInfo.size !== expectedBytes) {
    throw new Error(
      `Packaged Linux arm64 cua-driver size mismatch: expected ${expectedBytes}, received ${driverInfo.size}`,
    );
  }
  const handle = await open(paths.driver, "r");
  try {
    const header = Buffer.alloc(20);
    const { bytesRead } = await handle.read(header, 0, header.length, 0);
    if (!isElfAarch64Header(header.subarray(0, bytesRead))) {
      throw new Error(
        `Packaged Linux arm64 cua-driver is not an ELF aarch64 binary: ${paths.driver}`,
      );
    }
  } finally {
    await handle.close();
  }
  const actualSha256 = await sha256(paths.driver);
  if (actualSha256 !== expectedSha256) {
    throw new Error(
      `Packaged Linux arm64 cua-driver hash mismatch: expected ${expectedSha256}, received ${actualSha256}`,
    );
  }
}

export async function verifyMacPackage(appPath) {
  if (process.platform !== "darwin") {
    throw new Error("Packaged macOS verification can only run on macOS.");
  }
  const paths = packagedComputerUsePaths(appPath);
  const appAsar = path.join(paths.app, "Contents", "Resources", "app.asar");
  const foundationModelsHelper = path.join(
    paths.app,
    "Contents",
    "Helpers",
    FOUNDATION_MODELS_HELPER_APP,
  );
  const foundationModelsInfoPlist = path.join(foundationModelsHelper, "Contents", "Info.plist");
  const foundationModelsExecutable = path.join(
    foundationModelsHelper,
    "Contents",
    "MacOS",
    FOUNDATION_MODELS_HELPER_EXECUTABLE,
  );
  const worktreeRemover = path.join(paths.app, "Contents", "Helpers", WORKTREE_REMOVER_EXECUTABLE);
  const worktreeFileIo = path.join(paths.app, "Contents", "Helpers", WORKTREE_FILE_IO_EXECUTABLE);
  const imcpLauncher = path.join(paths.app, "Contents", "Helpers", IMCP_LAUNCHER_EXECUTABLE);
  const leaseFlock = path.join(paths.app, "Contents", "Helpers", LEASE_FLOCK_EXECUTABLE);
  const subagentRunStore = path.join(
    paths.app,
    "Contents",
    "Helpers",
    SUBAGENT_RUN_STORE_EXECUTABLE,
  );
  const subagentFileMutator = path.join(
    paths.app,
    "Contents",
    "Helpers",
    SUBAGENT_FILE_MUTATOR_EXECUTABLE,
  );
  const subagentShellRunner = path.join(
    paths.app,
    "Contents",
    "Helpers",
    SUBAGENT_SHELL_RUNNER_EXECUTABLE,
  );
  const opencodePty = path.join(paths.app, "Contents", "Helpers", OPENCODE_PTY_EXECUTABLE);
  const opencodePtyProvenance = path.join(
    paths.app,
    "Contents",
    "Resources",
    "terminal",
    "opencode-pty-artifact.json",
  );
  const opencodePtyLicense = path.join(
    paths.app,
    "Contents",
    "Resources",
    "terminal",
    "LICENSE.opencode-pty.md",
  );
  const electronHelpers = ELECTRON_HELPER_SUFFIXES.map((suffix) =>
    path.join(
      paths.app,
      "Contents",
      "Frameworks",
      `Aiden Agent Helper${suffix}.app`,
      "Contents",
      "MacOS",
      `Aiden Agent Helper${suffix}`,
    ),
  );
  const formFillHelperApp = path.join(paths.app, "Contents", "Helpers", FORM_FILL_HELPER_APP);
  const formFillHelperInfoPlist = path.join(formFillHelperApp, "Contents", "Info.plist");
  const formFillHelper = path.join(
    formFillHelperApp,
    "Contents",
    "MacOS",
    FORM_FILL_HELPER_EXECUTABLE,
  );
  for (const file of [
    paths.broker,
    paths.driver,
    paths.helperInfoPlist,
    paths.helperProvenance,
    paths.helperLicenseNotice,
    paths.outerProvenance,
    paths.outerLicenseNotice,
    paths.electronExecutable,
    ...electronHelpers,
    worktreeRemover,
    worktreeFileIo,
    imcpLauncher,
    leaseFlock,
    subagentRunStore,
    subagentFileMutator,
    subagentShellRunner,
    opencodePty,
    opencodePtyProvenance,
    opencodePtyLicense,
    foundationModelsInfoPlist,
    foundationModelsExecutable,
    appAsar,
    formFillHelperInfoPlist,
    formFillHelper,
  ]) {
    await assertRegularFile(file);
  }
  verifyPackagedRendererCsp(appAsar);
  await verifyPackagedMainBundle(appAsar);
  await verifyPackagedModelCatalogResources(appAsar, {
    expectedSourcePath: SOURCE_MODEL_CATALOG,
  });
  await verifyPackagedSlimness(appAsar);
  await verifyPackagedSubagentInferenceWorker(appAsar);
  await verifyPackagedLocalSpeechWorker(appAsar);
  await verifyPackagedSqlitePreflightWorker(appAsar);
  await verifyPackagedMetalSpeechEngine(appAsar);
  await verifyPackagedVccWorker(appAsar);
  await verifyPackagedDesignMdLinter(appAsar);
  await verifyPackagedDesignBoardRunner(appAsar);
  await verifyPackagedNodePtyResources(appAsar);
  await verifyPackagedGenerativeUiLibraries(paths.app);
  await verifyPackagedSpeechResources(path.join(paths.app, "Contents", "Resources"));
  await verifyPackagedDesignAppTemplate(path.join(paths.app, "Contents", "Resources"));
  await verifyPackagedDesignBoardRunnerResources(path.join(paths.app, "Contents", "Resources"));
  await verifyExactComputerUseHelperTree(paths.helperApp);
  assertComputerUseExecutableMode((await lstat(paths.broker)).mode, paths.broker);
  assertComputerUseExecutableMode((await lstat(paths.driver)).mode, paths.driver);
  assertComputerUseExecutableMode((await lstat(worktreeRemover)).mode, worktreeRemover);
  assertComputerUseExecutableMode((await lstat(worktreeFileIo)).mode, worktreeFileIo);
  assertComputerUseExecutableMode((await lstat(imcpLauncher)).mode, imcpLauncher);
  assertComputerUseExecutableMode((await lstat(leaseFlock)).mode, leaseFlock);
  assertComputerUseExecutableMode((await lstat(subagentRunStore)).mode, subagentRunStore);
  assertComputerUseExecutableMode((await lstat(subagentFileMutator)).mode, subagentFileMutator);
  assertComputerUseExecutableMode((await lstat(opencodePty)).mode, opencodePty);
  assertComputerUseExecutableMode((await lstat(subagentShellRunner)).mode, subagentShellRunner);
  assertComputerUseExecutableMode(
    (await lstat(foundationModelsExecutable)).mode,
    foundationModelsExecutable,
  );
  if (
    (await readInfoPlistValue(foundationModelsInfoPlist, "CFBundleIdentifier")) !==
    FOUNDATION_MODELS_HELPER_BUNDLE_ID
  ) {
    throw new Error(
      `Unexpected Foundation Models helper bundle identifier in ${foundationModelsInfoPlist}`,
    );
  }
  if (
    (await readInfoPlistValue(foundationModelsInfoPlist, "CFBundleExecutable")) !==
    FOUNDATION_MODELS_HELPER_EXECUTABLE
  ) {
    throw new Error(
      `Unexpected Foundation Models helper executable in ${foundationModelsInfoPlist}`,
    );
  }
  if ((await readInfoPlistValue(foundationModelsInfoPlist, "LSMinimumSystemVersion")) !== "26.0") {
    throw new Error(
      `Unexpected Foundation Models helper minimum system version in ${foundationModelsInfoPlist}`,
    );
  }
  assertComputerUseExecutableMode((await lstat(formFillHelper)).mode, formFillHelper);
  if (
    (await readInfoPlistValue(formFillHelperInfoPlist, "CFBundleIdentifier")) !==
    FORM_FILL_HELPER_BUNDLE_ID
  ) {
    throw new Error(
      `Unexpected CUA-S1 forms helper bundle identifier in ${formFillHelperInfoPlist}`,
    );
  }
  if (
    (await readInfoPlistValue(paths.helperInfoPlist, "CFBundleIdentifier")) !==
    AIDEN_COMPUTER_USE_BUNDLE_ID
  ) {
    throw new Error(`Unexpected Computer Use helper bundle identifier in ${paths.helperInfoPlist}`);
  }
  assertComputerUseBundleExecutable(
    await readInfoPlistValue(paths.helperInfoPlist, "CFBundleExecutable"),
  );
  assertComputerUseMinimumSystemVersion(
    await readInfoPlistValue(paths.helperInfoPlist, "LSMinimumSystemVersion"),
  );

  const reviewedProvenance = await readFile(reviewedProvenancePath, "utf8");
  assertCuaDriverArtifactProvenance(JSON.parse(reviewedProvenance));
  await Promise.all([
    verifyReviewedComputerUseInfoPlist(paths.helperInfoPlist),
    verifyReviewedResource(paths.helperProvenance, reviewedProvenancePath),
    verifyReviewedResource(paths.outerProvenance, reviewedProvenancePath),
    verifyReviewedResource(paths.helperLicenseNotice, reviewedLicenseNoticePath),
    verifyReviewedResource(paths.outerLicenseNotice, reviewedLicenseNoticePath),
  ]);

  await verifySignature(paths.app, {
    deep: true,
    identifier: AIDEN_APP_BUNDLE_ID,
    teamId: AIDEN_SIGNING_TEAM_ID,
  });
  await verifySignature(paths.helperApp, {
    deep: true,
    identifier: AIDEN_COMPUTER_USE_BUNDLE_ID,
    teamId: AIDEN_SIGNING_TEAM_ID,
  });
  await verifySignature(paths.broker, {
    identifier: AIDEN_COMPUTER_USE_BUNDLE_ID,
    teamId: AIDEN_SIGNING_TEAM_ID,
  });
  await verifySignature(worktreeRemover, {
    identifier: WORKTREE_REMOVER_EXECUTABLE,
    teamId: AIDEN_SIGNING_TEAM_ID,
  });
  await verifySignature(imcpLauncher, {
    identifier: IMCP_LAUNCHER_EXECUTABLE,
    teamId: AIDEN_SIGNING_TEAM_ID,
  });
  await verifySignature(worktreeFileIo, {
    identifier: WORKTREE_FILE_IO_EXECUTABLE,
    teamId: AIDEN_SIGNING_TEAM_ID,
  });
  await verifySignature(leaseFlock, {
    identifier: LEASE_FLOCK_EXECUTABLE,
    teamId: AIDEN_SIGNING_TEAM_ID,
  });
  await verifySignature(subagentRunStore, {
    identifier: SUBAGENT_RUN_STORE_EXECUTABLE,
    teamId: AIDEN_SIGNING_TEAM_ID,
  });
  await verifySignature(subagentFileMutator, {
    identifier: SUBAGENT_FILE_MUTATOR_EXECUTABLE,
    teamId: AIDEN_SIGNING_TEAM_ID,
  });
  await verifySignature(subagentShellRunner, {
    identifier: SUBAGENT_SHELL_RUNNER_EXECUTABLE,
    teamId: AIDEN_SIGNING_TEAM_ID,
  });
  await verifySignature(opencodePty, {
    identifier: OPENCODE_PTY_EXECUTABLE,
    teamId: AIDEN_SIGNING_TEAM_ID,
  });
  await verifySignature(foundationModelsHelper, {
    deep: true,
    identifier: FOUNDATION_MODELS_HELPER_BUNDLE_ID,
    teamId: AIDEN_SIGNING_TEAM_ID,
  });
  await verifySignature(formFillHelperApp, {
    deep: true,
    identifier: FORM_FILL_HELPER_BUNDLE_ID,
    teamId: AIDEN_SIGNING_TEAM_ID,
  });
  await verifySignature(formFillHelper, {
    identifier: FORM_FILL_HELPER_BUNDLE_ID,
    teamId: AIDEN_SIGNING_TEAM_ID,
  });
  const codeDisplays = new Map(
    await Promise.all(
      [
        paths.app,
        paths.helperApp,
        paths.broker,
        paths.driver,
        paths.electronExecutable,
        ...electronHelpers,
        worktreeRemover,
        worktreeFileIo,
        imcpLauncher,
        leaseFlock,
        subagentRunStore,
        subagentFileMutator,
        subagentShellRunner,
        foundationModelsHelper,
        formFillHelper,
      ].map(async (target) => [target, await readCodeDisplay(target)]),
    ),
  );
  for (const [target, display] of codeDisplays) assertHardenedRuntime(display, target);
  assertMatchingHostCodeHashes(
    cdHashFromCodeDisplay(codeDisplays.get(paths.app), paths.app),
    cdHashFromCodeDisplay(codeDisplays.get(paths.electronExecutable), paths.electronExecutable),
  );
  const { stdout: brokerBuild, stderr: brokerBuildErrors } = await run("/usr/bin/vtool", [
    "-show-build",
    paths.broker,
  ]);
  assertComputerUseMachOMinimum(`${brokerBuild}\n${brokerBuildErrors}`);
  await verifyUniversalMacOSHelper(worktreeRemover, "Managed worktree remover");
  await verifyUniversalMacOSHelper(worktreeFileIo, "Managed worktree file I/O");
  await verifyUniversalMacOSHelper(imcpLauncher, "iMCP launcher");
  await verifyUniversalMacOSHelper(leaseFlock, "Lease lock helper");
  await verifyUniversalMacOSHelper(subagentRunStore, "Private subagent run store");
  await verifyUniversalMacOSHelper(subagentFileMutator, "Subagent file mutator");
  await verifyUniversalMacOSHelper(subagentShellRunner, "Subagent shell runner");

  const driverHash = await sha256(paths.driver);
  if (driverHash !== CUA_DRIVER_SHA256) {
    throw new Error(
      `Packaged cua-driver hash mismatch: expected ${CUA_DRIVER_SHA256}, received ${driverHash}`,
    );
  }
  await verifySignature(paths.driver, {
    identifier: CUA_DRIVER_SIGNING_IDENTIFIER,
    teamId: CUA_DRIVER_SIGNING_TEAM_ID,
  });

  await verifyPackagedLume(paths.app);
  await verifyPackagedLinuxGuestDriver(paths.app);

  assertMinimalComputerUseEntitlements(await readEntitlements(paths.helperApp));
  assertMinimalComputerUseEntitlements(await readEntitlements(paths.broker));
  assertMinimalComputerUseEntitlements(await readEntitlements(worktreeRemover));
  assertMinimalComputerUseEntitlements(await readEntitlements(worktreeFileIo));
  assertMinimalComputerUseEntitlements(await readEntitlements(imcpLauncher));
  assertMinimalComputerUseEntitlements(await readEntitlements(leaseFlock));
  assertMinimalComputerUseEntitlements(await readEntitlements(subagentRunStore));
  assertMinimalComputerUseEntitlements(await readEntitlements(subagentFileMutator));
  assertMinimalComputerUseEntitlements(await readEntitlements(subagentShellRunner));
  assertFormFillHelperEntitlements(await readEntitlements(formFillHelper));
  assertElectronEntitlements(await readEntitlements(paths.electronExecutable));
  for (const electronHelper of electronHelpers) {
    assertElectronHelperEntitlements(await readEntitlements(electronHelper));
  }
  await verifyAidenFuses(paths.app);
  console.log(`Verified hardened macOS package: ${paths.app}`);
}

export async function verifyNotarizedMacPackage(appPath) {
  const resolvedApp = path.resolve(appPath);
  assertDeveloperIdSignature(await readCodeDisplay(resolvedApp), resolvedApp);
  await run("/usr/bin/xcrun", ["stapler", "validate", resolvedApp]);
  await run("/usr/sbin/spctl", ["--assess", "--type", "execute", "--verbose=4", resolvedApp]);
  console.log(`Verified notarized Developer ID package: ${resolvedApp}`);
}

export function requiresReleaseVerification(type) {
  return type !== "development";
}

export async function discoverPackagedApp(
  releaseDirectory = path.join(repositoryRoot, "release", "development"),
) {
  const candidates = [];
  for (const entry of await readdir(releaseDirectory, {
    withFileTypes: true,
  })) {
    if (!entry.isDirectory() || !entry.name.startsWith("mac")) continue;
    const candidate = path.join(releaseDirectory, entry.name, "Aiden Agent.app");
    try {
      if ((await lstat(candidate)).isDirectory()) candidates.push(candidate);
    } catch (error) {
      if (error?.code !== "ENOENT") throw error;
    }
  }
  if (candidates.length !== 1) {
    throw new Error(
      `Expected exactly one unpacked Aiden macOS package, found ${candidates.length}. Pass an explicit .app path.`,
    );
  }
  return candidates[0];
}

export async function verifyAfterSign(context) {
  if (context.electronPlatformName !== "darwin") return;
  const appPath = path.join(context.appOutDir, `${context.packager.appInfo.productFilename}.app`);
  await verifyMacPackage(appPath);
  if (requiresReleaseVerification(context.packager.platformSpecificBuildOptions.type)) {
    await verifyNotarizedMacPackage(appPath);
  }
}

export default verifyAfterSign;

if (process.argv[1] && path.resolve(process.argv[1]) === modulePath) {
  const mode = process.argv[2];
  const release = mode === "--release";
  const development = mode === "--development";
  const explicitPath = release || development ? process.argv[3] : process.argv[2];
  const output = release ? "distribution" : "development";
  const appPath = explicitPath
    ? path.resolve(explicitPath)
    : await discoverPackagedApp(path.join(repositoryRoot, "release", output));
  await verifyMacPackage(appPath);
  if (release) await verifyNotarizedMacPackage(appPath);
}
