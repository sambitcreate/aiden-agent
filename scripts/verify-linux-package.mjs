import { readFileSync } from "node:fs";
import { Buffer } from "node:buffer";
import { execFile } from "node:child_process";
import { access, lstat, open, readdir } from "node:fs/promises";
import path from "node:path";
import { promisify } from "node:util";
import { fileURLToPath } from "node:url";
import { statFile } from "@electron/asar";
import { verifyAidenFuses } from "./configure-electron-fuses.mjs";
import { verifyNativeHelper } from "./native-helpers.mjs";
import { OPENCODE_PTY_EXECUTABLE, opencodePtyTargetSpec } from "./opencode-pty-pins.mjs";
import { SOURCE_MODEL_CATALOG } from "./prepare-packaged-model-catalog.mjs";
import { sha256File } from "./vendor-opencode-pty.mjs";
import { verifyPackagedRendererCsp } from "./verify-renderer-csp.mjs";
import {
  DESIGN_MD_BUILD_FILE_RULES,
  PACKAGED_DESIGN_BOARD_RUNNER_ENTRY,
  assertPackagedMainBundleEntries,
  assertRegularFile,
  verifyPackagedDesignAppTemplate,
  verifyPackagedDesignBoardRunner,
  verifyPackagedDesignBoardRunnerResources,
  verifyPackagedDesignMdLinter,
  verifyPackagedMainBundle,
  verifyPackagedModelCatalogResources,
  verifyPackagedLocalSpeechWorker,
  verifyPackagedSqlitePreflightWorker,
  verifyPackagedSpeechResources,
  verifyPackagedSlimness,
  verifyPackagedSubagentInferenceWorker,
} from "./verify-macos-package.mjs";

export { assertPackagedMainBundleEntries, verifyPackagedMainBundle };

const modulePath = fileURLToPath(import.meta.url);
const repositoryRoot = path.resolve(path.dirname(modulePath), "..");
const execFileAsync = promisify(execFile);
const MAXIMUM_GLIBC_VERSION = Object.freeze([2, 34]);
export const REQUIRED_HELPERS = Object.freeze([
  "aiden-global-shortcuts-portal",
  "aiden-secret-service-authority",
  "aiden-worktree-remover",
  "aiden-lease-flock",
  "aiden-subagent-run-store",
  "aiden-subagent-file-mutator",
  "aiden-subagent-shell-runner",
  OPENCODE_PTY_EXECUTABLE,
]);
/** A root-run shell script, so it is outside the ELF/glibc checks of REQUIRED_HELPERS. */
const LINUX_PACKAGE_INSTALL_HELPER = "aiden-package-install";
const REQUIRED_GENERATIVE_UI_LIBRARY_FILES = Object.freeze([
  "chart.umd.min.js",
  "plotly.min.js",
  "katex.min.js",
  "katex.min.css",
]);

async function assertAbsent(
  file,
  message = `Linux package contains a macOS-only artifact: ${file}`,
) {
  try {
    await access(file);
  } catch (error) {
    if (error?.code === "ENOENT") return;
    throw error;
  }
  throw new Error(message);
}

export async function verifyLinuxPackageUpdateHelper(
  root,
  resources = path.join(root, "resources"),
) {
  let packageType = "";
  try {
    packageType = readFileSync(path.join(resources, "package-type"), "utf8").trim();
  } catch (error) {
    if (error?.code !== "ENOENT") throw error;
  }
  const helper = path.join(root, "Helpers", LINUX_PACKAGE_INSTALL_HELPER);
  if (packageType === "pacman") {
    await assertAbsent(
      helper,
      `Arch/pacman package must not ship ${LINUX_PACKAGE_INSTALL_HELPER}: ${helper}`,
    );
    return;
  }
  // Root runs this to install DEB/RPM updates; it must ship executable.
  await assertRegularFile(helper, { executable: true });
}

async function containsNativeModule(directory) {
  const pending = [directory];
  while (pending.length > 0) {
    const current = pending.pop();
    for (const entry of await readdir(current, { withFileTypes: true })) {
      const candidate = path.join(current, entry.name);
      if (entry.isDirectory()) pending.push(candidate);
      else if (entry.isFile() && entry.name.endsWith(".node")) return true;
    }
  }
  return false;
}

async function nativeModules(directory) {
  const result = [];
  const pending = [directory];
  while (pending.length > 0) {
    const current = pending.pop();
    for (const entry of await readdir(current, { withFileTypes: true })) {
      const candidate = path.join(current, entry.name);
      if (entry.isDirectory()) pending.push(candidate);
      else if (
        entry.isFile() &&
        (entry.name.endsWith(".node") || /\.so(?:\.[0-9]+)*$/u.test(entry.name)) &&
        (await isElfFile(candidate))
      ) {
        result.push(candidate);
      }
    }
  }
  return result;
}

export function isElfMagic(contents) {
  return (
    contents.length >= 4 &&
    contents[0] === 0x7f &&
    contents[1] === 0x45 &&
    contents[2] === 0x4c &&
    contents[3] === 0x46
  );
}

async function isElfFile(file) {
  const handle = await open(file, "r");
  try {
    const magic = Buffer.alloc(4);
    const { bytesRead } = await handle.read(magic, 0, magic.length, 0);
    return isElfMagic(magic.subarray(0, bytesRead));
  } finally {
    await handle.close();
  }
}

export function assertGlibcSymbolBaseline(file, symbolTable, maximum = MAXIMUM_GLIBC_VERSION) {
  for (const match of symbolTable.matchAll(/GLIBC_(\d+)\.(\d+)/gu)) {
    const version = [Number(match[1]), Number(match[2])];
    if (version[0] > maximum[0] || (version[0] === maximum[0] && version[1] > maximum[1])) {
      throw new Error(
        `${file} requires GLIBC_${version.join(".")}; Linux packages must remain compatible with GLIBC_${maximum.join(".")}.`,
      );
    }
  }
}

async function verifyGlibcCompatibility(files) {
  for (const file of files) {
    const { stdout } = await execFileAsync("/usr/bin/objdump", ["-T", file], {
      maxBuffer: 8 * 1024 * 1024,
    });
    assertGlibcSymbolBaseline(file, stdout);
  }
}

async function verifyActiveNodePty(resources, architecture) {
  const root = path.join(resources, "app.asar.unpacked", "node_modules", "node-pty");
  const candidates = [
    path.join(root, "build", "Release"),
    path.join(root, "prebuilds", `linux-${architecture}`),
  ];
  for (const directory of candidates) {
    try {
      await assertRegularFile(path.join(directory, "pty.node"));
      return;
    } catch (error) {
      if (error?.code !== "ENOENT") throw error;
    }
  }
  throw new Error(`No Linux ${architecture} node-pty native module was found under ${root}.`);
}

/**
 * transcribe.cpp runs the GGUF voice models (the streaming ones included). On
 * Linux its prebuild loads Vulkan's backend (`libggml-vulkan.so`) with dlopen,
 * and ggml falls back to the CPU libraries beside it when the host has no
 * Vulkan loader. dlopen cannot read inside app.asar, so the engine's libraries
 * and its FFI binding's native module must be unpacked regular files.
 */
export function linuxSpeechEngineEntries(architecture) {
  const engine = `node_modules/@transcribe-cpp/linux-${architecture}-cpu-vulkan`;
  return Object.freeze([
    `${engine}/contract.json`,
    `${engine}/libtranscribe.so`,
    `${engine}/libggml.so`,
    `${engine}/libggml-base.so`,
    `${engine}/libggml-vulkan.so`,
    `node_modules/@koromix/koffi-linux-${architecture}/linux_${architecture}/koffi.node`,
  ]);
}

export async function verifyLinuxSpeechEngine(appAsar, architecture) {
  for (const entryPath of linuxSpeechEngineEntries(architecture)) {
    const entry = statFile(appAsar, entryPath, false);
    if (!entry || entry.unpacked !== true || "files" in entry || "link" in entry) {
      throw new Error(`Packaged Linux speech engine file must be ASAR-unpacked: ${entryPath}`);
    }
    const info = await assertRegularFile(path.join(`${appAsar}.unpacked`, entryPath));
    if (info.size === 0) {
      throw new Error(`Packaged Linux speech engine file is empty: ${entryPath}`);
    }
  }
  const engine = path.join(
    `${appAsar}.unpacked`,
    "node_modules",
    "@transcribe-cpp",
    `linux-${architecture}-cpu-vulkan`,
  );
  const cpuBackends = (await readdir(engine)).filter((name) => /^libggml-cpu-.+\.so$/u.test(name));
  if (cpuBackends.length === 0) {
    throw new Error(`The Linux speech engine has no CPU backend under ${engine}.`);
  }
}

export function assertLinuxBuildConfiguration(packageJson) {
  const build = packageJson?.build;
  const linux = build?.linux;
  const targets = new Set(linux?.target ?? []);
  for (const target of ["AppImage", "deb", "rpm"]) {
    if (!targets.has(target)) throw new Error(`Linux target ${target} is missing.`);
  }
  if (linux.executableName !== "aiden-agent") {
    throw new Error("Linux executableName must remain aiden-agent.");
  }
  if (
    packageJson.desktopName !== "com.sambitcreate.aiden-agent.desktop" ||
    linux.syncDesktopName !== true
  ) {
    throw new Error(
      "Linux desktopName and syncDesktopName must keep launcher/window association stable.",
    );
  }
  if (typeof packageJson.license !== "string" || !packageJson.license.trim()) {
    throw new Error("Linux package metadata must declare the repository license.");
  }
  const files = new Set((build.files ?? []).filter((entry) => typeof entry === "string"));
  for (const rule of DESIGN_MD_BUILD_FILE_RULES) {
    if (!files.has(rule))
      throw new Error(`build.files must leave out the DESIGN.md CLI files: ${rule} is missing.`);
  }
  // Design mode's design app template (3d, S105): shared extraResources, with
  // its dotfiles named, because a packed template without .npmrc would run
  // its dependencies' install scripts.
  const template = (build.extraResources ?? []).find(
    (entry) => entry?.from === "resources/design-app-template",
  );
  if (!template || template.to !== "design-app-template") {
    throw new Error(
      "build.extraResources must copy resources/design-app-template to design-app-template.",
    );
  }
  for (const dotfile of [".npmrc", ".gitignore"]) {
    if (!(template.filter ?? []).includes(dotfile)) {
      throw new Error(`The design app template's extraResources filter must name ${dotfile}.`);
    }
  }
  // Design mode v2 Phase 6b (S421, m3): bundled Next.js board runner resources
  // must ship with `.npmrc` explicitly listed so install scripts stay off.
  const boardRunner = (build.extraResources ?? []).find(
    (entry) => entry?.from === "resources/design-board-runner",
  );
  if (!boardRunner || boardRunner.to !== "design-board-runner") {
    throw new Error(
      "build.extraResources must copy resources/design-board-runner to design-board-runner.",
    );
  }
  if (!(boardRunner.filter ?? []).includes(".npmrc")) {
    throw new Error("The design board runner's extraResources filter must name .npmrc.");
  }
  if (build.toolsets?.appimage !== "1.0.3") {
    throw new Error("Linux AppImage packages must use the pinned static runtime toolset.");
  }
  const debDependencies = new Set(build.deb?.depends ?? []);
  for (const dependency of [
    "libsecret-1-0",
    "libasound2t64 (>= 1.0.17) | libasound2 (>= 1.0.17)",
  ]) {
    if (!debDependencies.has(dependency)) {
      throw new Error(`Debian package dependency ${dependency} is missing.`);
    }
  }
  const rpmDependencies = (build.rpm?.depends ?? []).join(" ");
  for (const dependency of ["libsecret", "alsa-lib"]) {
    if (!rpmDependencies.includes(dependency)) {
      throw new Error(`RPM package dependency ${dependency} is missing.`);
    }
  }
  const helperDestinations = new Set((linux.extraFiles ?? []).map((entry) => entry.to));
  for (const helper of [...REQUIRED_HELPERS, LINUX_PACKAGE_INSTALL_HELPER]) {
    if (!helperDestinations.has(`Helpers/${helper}`)) {
      throw new Error(`Linux package config is missing ${helper}.`);
    }
  }
  if (
    (linux.extraFiles ?? []).some((entry) =>
      /(?:Foundation Models|CuaDriver|computer-use)/u.test(`${entry.from} ${entry.to}`),
    )
  ) {
    throw new Error("Linux extraFiles must not include Apple Foundation Models or Computer Use.");
  }
  for (const [prefix, label] of [
    ["sherpa-onnx-linux-", "sherpa-onnx"],
    ["@transcribe-cpp/linux-", "transcribe.cpp"],
    ["@koromix/koffi-linux-", "koffi"],
  ]) {
    if (!(build.asarUnpack ?? []).some((pattern) => pattern.includes(prefix))) {
      throw new Error(`Linux ${label} native packages are not unpacked.`);
    }
    const excluded = (build.files ?? []).find(
      (pattern) =>
        typeof pattern === "string" && pattern.startsWith("!") && pattern.includes(prefix),
    );
    if (excluded) {
      throw new Error(`Linux ${label} native packages are left out of the package: ${excluded}`);
    }
  }
  if (!(build.asarUnpack ?? []).includes(PACKAGED_DESIGN_BOARD_RUNNER_ENTRY)) {
    throw new Error(`build.asarUnpack must include ${PACKAGED_DESIGN_BOARD_RUNNER_ENTRY}.`);
  }
  if ((build.extraResources ?? []).some((entry) => String(entry.from).includes("computer-use"))) {
    throw new Error("Computer Use resources must not be global package resources.");
  }
  if (
    !(build.mac?.extraResources ?? []).some((entry) =>
      String(entry.from).includes("cua-driver-artifact.json"),
    )
  ) {
    throw new Error("Computer Use resources must remain in the macOS package.");
  }
  if (
    !(build.extraResources ?? []).some(
      (entry) => entry.from === "resources/generative-ui" && entry.to === "generative-ui",
    )
  ) {
    throw new Error("Generative UI libraries must be shared by desktop packages.");
  }
}

export async function discoverLinuxPackage(
  releaseDirectory = path.join(repositoryRoot, "release", "linux-development"),
) {
  const candidates = [];
  for (const entry of await readdir(releaseDirectory, {
    withFileTypes: true,
  })) {
    if (entry.isDirectory() && /^linux(?:-[a-z0-9]+)?-unpacked$/u.test(entry.name)) {
      candidates.push(path.join(releaseDirectory, entry.name));
    }
  }
  if (candidates.length !== 1) {
    throw new Error(
      `Expected exactly one unpacked Aiden Linux package, found ${candidates.length}. Pass an explicit package directory.`,
    );
  }
  return candidates[0];
}

/** Files a DEB or RPM would install writable by other users (symlinks excluded). */
export async function findSharedWritableEntries(root) {
  const found = [];
  const pending = [root];
  while (pending.length > 0) {
    const current = pending.pop();
    const info = await lstat(current);
    if (info.isSymbolicLink()) continue;
    if ((info.mode & 0o022) !== 0) found.push(path.relative(root, current) || ".");
    if (info.isDirectory()) {
      for (const entry of await readdir(current)) pending.push(path.join(current, entry));
    }
  }
  return found.sort();
}

export async function verifyLinuxPackage(appDirectory) {
  const root = path.resolve(appDirectory);
  const executable = path.join(root, "aiden-agent");
  const resources = path.join(root, "resources");
  const asar = path.join(resources, "app.asar");
  await assertRegularFile(executable, { executable: true });
  await assertRegularFile(asar);
  await verifyAidenFuses(executable);
  const sharedWritable = await findSharedWritableEntries(root);
  if (sharedWritable.length > 0) {
    throw new Error(
      `Linux package files are writable by other users: ${sharedWritable.slice(0, 10).join(", ")}${sharedWritable.length > 10 ? ", …" : ""}`,
    );
  }

  for (const helper of REQUIRED_HELPERS) {
    await assertRegularFile(path.join(root, "Helpers", helper), {
      executable: true,
    });
  }
  await verifyLinuxPackageUpdateHelper(root, resources);
  for (const forbidden of [
    path.join(root, "Helpers", "CuaDriver.app"),
    path.join(root, "Helpers", "Aiden Foundation Models Helper.app"),
    path.join(resources, "computer-use"),
  ]) {
    await assertAbsent(forbidden);
  }
  for (const library of REQUIRED_GENERATIVE_UI_LIBRARY_FILES) {
    const info = await assertRegularFile(path.join(resources, "generative-ui", library));
    if (info.size === 0) {
      throw new Error(`Packaged Generative UI library is empty: ${library}`);
    }
  }

  verifyPackagedRendererCsp(asar);
  await verifyPackagedMainBundle(asar);
  await verifyPackagedModelCatalogResources(asar, {
    expectedSourcePath: SOURCE_MODEL_CATALOG,
  });
  await verifyPackagedSlimness(asar);
  await verifyPackagedSubagentInferenceWorker(asar);
  await verifyPackagedLocalSpeechWorker(asar);
  await verifyPackagedSqlitePreflightWorker(asar);
  await verifyPackagedDesignMdLinter(asar);
  await verifyPackagedDesignBoardRunner(asar);
  await verifyPackagedSpeechResources(resources);
  await verifyPackagedDesignAppTemplate(resources);
  await verifyPackagedDesignBoardRunnerResources(resources);

  const architecture = process.arch === "arm64" ? "arm64" : "x64";
  const opencodePtyPath = path.join(root, "Helpers", OPENCODE_PTY_EXECUTABLE);
  const opencodeSpec = opencodePtyTargetSpec("linux", architecture);
  if (opencodeSpec) {
    if (!verifyNativeHelper(opencodePtyPath, "linux", architecture)) {
      throw new Error(
        `Packaged ${OPENCODE_PTY_EXECUTABLE} failed Linux ${architecture} ELF verification: ${opencodePtyPath}`,
      );
    }
    const actualHash = await sha256File(opencodePtyPath);
    if (actualHash !== opencodeSpec.binarySha256) {
      throw new Error(
        `Packaged ${OPENCODE_PTY_EXECUTABLE} SHA-256 mismatch: expected ${opencodeSpec.binarySha256}, received ${actualHash}`,
      );
    }
  }
  await assertRegularFile(path.join(resources, "terminal", "opencode-pty-artifact.json"));
  await assertRegularFile(path.join(resources, "terminal", "LICENSE.opencode-pty.md"));
  const unpackedModules = path.join(resources, "app.asar.unpacked", "node_modules");
  await verifyActiveNodePty(resources, architecture);
  const sherpa = path.join(unpackedModules, `sherpa-onnx-linux-${architecture}`);
  if (!(await containsNativeModule(sherpa))) {
    throw new Error(`No sherpa-onnx native module was found under ${sherpa}.`);
  }
  await verifyLinuxSpeechEngine(asar, architecture);
  await verifyGlibcCompatibility([
    executable,
    ...REQUIRED_HELPERS.map((helper) => path.join(root, "Helpers", helper)),
    ...(await nativeModules(root)),
  ]);
  console.log(`Verified hardened Linux package: ${root}`);
}

if (process.argv[1] && path.resolve(process.argv[1]) === modulePath) {
  const packageJson = JSON.parse(readFileSync(path.join(repositoryRoot, "package.json"), "utf8"));
  assertLinuxBuildConfiguration(packageJson);
  let appDirectory;
  if (process.argv[2]) {
    const requested = path.resolve(process.argv[2]);
    try {
      await access(path.join(requested, "aiden-agent"));
      appDirectory = requested;
    } catch (error) {
      if (error?.code !== "ENOENT") throw error;
      appDirectory = await discoverLinuxPackage(requested);
    }
  } else {
    appDirectory = await discoverLinuxPackage();
  }
  await verifyLinuxPackage(appDirectory);
}
