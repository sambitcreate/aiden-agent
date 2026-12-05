import { createHash } from "node:crypto";
import { constants, createReadStream, type Stats } from "node:fs";
import { access, lstat, open, realpath } from "node:fs/promises";
import path from "node:path";
import {
  CUA_DRIVER_BROKER_BUNDLE_ID,
  CUA_DRIVER_BROKER_EXECUTABLE,
  CUA_DRIVER_HOST_BUNDLE_ID,
  CUA_DRIVER_VERSION,
  CuaDriverError,
  type CuaDriverInvocation,
  buildCuaDriverEnvironment,
} from "./contract.js";
import { runCuaDriverCommand } from "./process.js";

// Security pins are compiled into Aiden. The packaged artifact JSON is release
// provenance for humans/build tooling, never runtime security authority.
const CUA_DRIVER_BINARY_SHA256 = "92067848d0eeb9de76929fbd06a137af801b0ff6caedbb3109bd7a6cc84a1f9f";
const CUA_DRIVER_BINARY_BYTES = 80_571_376;
const CUA_DRIVER_UPSTREAM_SIGNING_IDENTIFIER = "cua-driver";
const CUA_DRIVER_UPSTREAM_SIGNING_TEAM_ID = "YCK386LBJ7";

/**
 * The pinned upstream macOS driver's identity, for a copy Aiden checks
 * somewhere other than this Mac: a Bot computer's guest verifies the copied
 * executable against these before it is put in place (docs/bot-computers.md).
 */
export const CUA_DRIVER_UPSTREAM_PIN = Object.freeze({
  version: CUA_DRIVER_VERSION,
  binaryBytes: CUA_DRIVER_BINARY_BYTES,
  binarySha256: CUA_DRIVER_BINARY_SHA256,
  signingRequirement: `anchor apple generic and identifier "${CUA_DRIVER_UPSTREAM_SIGNING_IDENTIFIER}" and certificate leaf[subject.OU] = "${CUA_DRIVER_UPSTREAM_SIGNING_TEAM_ID}"`,
});

/**
 * The pinned upstream Linux arm64 driver's identity, from the same
 * `cua-driver-rs-v0.38.0` release tag, for Linux Bot computers running in Lume
 * on Apple silicon Macs. Verified by exact archive/binary byte length and
 * SHA-256 (no macOS codesign).
 */
export const CUA_DRIVER_LINUX_ARM64_UPSTREAM_PIN = Object.freeze({
  version: CUA_DRIVER_VERSION,
  tag: "cua-driver-rs-v0.38.0",
  url: "https://github.com/trycua/cua/releases/download/cua-driver-rs-v0.38.0/cua-driver-rs-0.38.0-linux-arm64-binary.tar.gz",
  archiveBytes: 36_674_648,
  archiveSha256: "80c9ae66bc7322052dd426c6133c96086b33894bf06c972bca8215384400b33d",
  binaryBytes: 56_512_184,
  binarySha256: "26e9eee8165e9ce7b614b5e3d68e5d963231385a82b65236406718b5ce1ff936",
});

export interface CuaDriverPathOptions {
  appPath: string;
  isPackaged: boolean;
  platform: NodeJS.Platform;
  resourcesPath: string;
}

export interface CuaDriverInstallation {
  brokerAppPath: string;
  invocation: CuaDriverInvocation;
}

interface CodeSigningDescription {
  executable?: string;
  identifier?: string;
  teamIdentifier?: string;
}

function throwIfAborted(signal?: AbortSignal): void {
  if (signal?.aborted) {
    throw new CuaDriverError("cancelled", "Computer Use verification was cancelled.");
  }
}

function preserveCancellation(error: unknown): never {
  if (error instanceof CuaDriverError && error.code === "cancelled") throw error;
  throw new CuaDriverError("identity_verification_failed", "A code signature is unavailable.");
}

async function hashFile(filePath: string, signal?: AbortSignal): Promise<string> {
  const hash = createHash("sha256");
  for await (const chunk of createReadStream(filePath)) {
    throwIfAborted(signal);
    hash.update(chunk);
  }
  throwIfAborted(signal);
  return hash.digest("hex");
}

async function verifyRegularExecutable(
  candidate: string,
  message: string,
  signal?: AbortSignal,
): Promise<Stats> {
  throwIfAborted(signal);
  try {
    const info = await lstat(candidate);
    throwIfAborted(signal);
    if (!info.isFile() || info.isSymbolicLink()) throw new Error("not a regular file");
    await access(candidate, constants.R_OK | constants.X_OK);
    throwIfAborted(signal);
    return info;
  } catch {
    throwIfAborted(signal);
    throw new CuaDriverError("driver_missing", message);
  }
}

function signingRequirement(identifier: string, teamIdentifier: string): string {
  return `anchor apple generic and identifier "${identifier}" and certificate leaf[subject.OU] = "${teamIdentifier}"`;
}

function parseCodeSigningDescription(output: string): CodeSigningDescription {
  const result: CodeSigningDescription = {};
  for (const line of output.split(/\r?\n/)) {
    if (line.startsWith("Executable=")) result.executable = line.slice("Executable=".length);
    else if (line.startsWith("Identifier=")) result.identifier = line.slice("Identifier=".length);
    else if (line.startsWith("TeamIdentifier=")) {
      const value = line.slice("TeamIdentifier=".length);
      if (value !== "not set") result.teamIdentifier = value;
    }
  }
  return result;
}

async function describeCode(target: string, signal?: AbortSignal): Promise<CodeSigningDescription> {
  const result = await runCuaDriverCommand(
    { command: "/usr/bin/codesign" },
    ["--display", "--verbose=4", target],
    { env: buildCuaDriverEnvironment(process.env), signal, timeoutMs: 6_000 },
  ).catch(preserveCancellation);
  return parseCodeSigningDescription(`${result.stdout}\n${result.stderr}`);
}

export function codesignVerifyArguments(target: string, requirement?: string): string[] {
  if (/^\+[1-9]\d*$/.test(target)) {
    // macOS 27 rejects --strict/--verbose and explicit requirements for live
    // process disk representations. Callers separately compare the displayed
    // identifier, Team ID, and executable before requesting dynamic validity.
    return ["--verify", target];
  }
  const args = ["--verify", "--strict", "--verbose=2"];
  if (requirement) args.push(`-R=${requirement}`);
  args.push(target);
  return args;
}

async function verifyCode(
  target: string,
  requirement?: string,
  signal?: AbortSignal,
): Promise<void> {
  await runCuaDriverCommand(
    { command: "/usr/bin/codesign" },
    codesignVerifyArguments(target, requirement),
    {
      env: buildCuaDriverEnvironment(process.env),
      signal,
      timeoutMs: 6_000,
    },
  );
}

async function currentAidenSigningTeam(signal?: AbortSignal): Promise<string> {
  const target = `+${process.pid}`;
  const description = await describeCode(target, signal);
  if (
    description.identifier !== CUA_DRIVER_HOST_BUNDLE_ID ||
    !description.teamIdentifier ||
    !/^[A-Z0-9]{10}$/.test(description.teamIdentifier)
  ) {
    throw new CuaDriverError(
      "host_identity_invalid",
      "Computer Use requires a signed packaged build of Aiden.",
    );
  }
  await verifyCode(target, undefined, signal).catch((error: unknown) => {
    if (error instanceof CuaDriverError && error.code === "cancelled") throw error;
    throw new CuaDriverError(
      "host_identity_invalid",
      "Aiden's running code signature could not be verified.",
    );
  });
  return description.teamIdentifier;
}

/** Verify the exact, already-spawned bridge process before accepting readiness. */
export async function verifyCuaDriverBridgeProcess(
  pid: number,
  expectedExecutable: string,
  signal?: AbortSignal,
): Promise<void> {
  throwIfAborted(signal);
  if (!Number.isSafeInteger(pid) || pid <= 1) {
    throw new CuaDriverError("bridge_identity_invalid", "Computer Use started an invalid bridge.");
  }
  const expectedPath = await realpath(expectedExecutable).catch(() => {
    throw new CuaDriverError("bridge_identity_invalid", "The Computer Use bridge disappeared.");
  });
  throwIfAborted(signal);
  const teamIdentifier = await currentAidenSigningTeam(signal);
  const target = `+${pid}`;
  const description = await describeCode(target, signal);
  const actualPath = description.executable
    ? await realpath(description.executable).catch(() => "")
    : "";
  throwIfAborted(signal);
  if (
    actualPath !== expectedPath ||
    description.identifier !== CUA_DRIVER_BROKER_BUNDLE_ID ||
    description.teamIdentifier !== teamIdentifier
  ) {
    throw new CuaDriverError(
      "bridge_identity_invalid",
      "The running Computer Use bridge did not match Aiden's signed helper.",
    );
  }
  await verifyCode(target, undefined, signal).catch((error: unknown) => {
    if (error instanceof CuaDriverError && error.code === "cancelled") throw error;
    throw new CuaDriverError(
      "bridge_identity_invalid",
      "The running Computer Use bridge signature could not be verified.",
    );
  });
}

function vendoredHelperAppPath(options: CuaDriverPathOptions): string {
  return options.isPackaged
    ? path.resolve(options.resourcesPath, "..", "Helpers", "CuaDriver.app")
    : path.join(options.appPath, "build", "computer-use", "CuaDriver.app");
}

/**
 * The cua-driver licence notice the vendor step puts inside the helper
 * bundle (`Contents/Resources/LICENSE.cua-driver.md`, which the package
 * verifier requires). A copy of the driver made elsewhere, such as in a Bot
 * computer's guest, carries this notice beside it.
 */
export function vendoredCuaDriverNoticePath(options: CuaDriverPathOptions): string {
  return path.join(
    vendoredHelperAppPath(options),
    "Contents",
    "Resources",
    "LICENSE.cua-driver.md",
  );
}

/**
 * The vendored, untouched upstream `cua-driver` executable inside Aiden's
 * helper bundle, after the same hash and signing-requirement checks the
 * helper gets. Bot computers copy this one file into a guest; the broker is
 * never copied, since it authenticates the Aiden process it runs under.
 */
export async function resolveVendoredCuaDriverExecutable(
  options: CuaDriverPathOptions,
  signal?: AbortSignal,
): Promise<string> {
  throwIfAborted(signal);
  if (options.platform !== "darwin") {
    throw new CuaDriverError("unsupported_platform", "The guest driver is copied only from a Mac.");
  }
  const brokerAppPath = vendoredHelperAppPath(options);
  const driverPath = path.join(brokerAppPath, "Contents", "MacOS", "cua-driver");
  const missing = options.isPackaged
    ? "The packaged cua-driver executable is missing or invalid."
    : "The pinned cua-driver has not been vendored. Run npm run computer-use:vendor.";
  // As for the helper itself: a symlinked bundle is never the vendored one.
  try {
    const appInfo = await lstat(brokerAppPath);
    throwIfAborted(signal);
    if (!appInfo.isDirectory() || appInfo.isSymbolicLink()) throw new Error("invalid app");
  } catch {
    throwIfAborted(signal);
    throw new CuaDriverError("driver_missing", missing);
  }
  const driverInfo = await verifyRegularExecutable(driverPath, missing, signal);
  const resolvedApp = await realpath(brokerAppPath);
  const resolvedDriver = await realpath(driverPath);
  if (!resolvedDriver.startsWith(`${resolvedApp}${path.sep}Contents${path.sep}MacOS${path.sep}`)) {
    throw new CuaDriverError(
      "invalid_driver_path",
      "The cua-driver executable escaped its helper bundle.",
    );
  }
  if (
    driverInfo.size !== CUA_DRIVER_BINARY_BYTES ||
    (await hashFile(resolvedDriver, signal)) !== CUA_DRIVER_BINARY_SHA256
  ) {
    throw new CuaDriverError(
      "driver_integrity_failed",
      `The cua-driver executable does not match Aiden's pinned ${CUA_DRIVER_VERSION} release.`,
    );
  }
  await verifyCode(resolvedDriver, CUA_DRIVER_UPSTREAM_PIN.signingRequirement, signal).catch(
    (error: unknown) => {
      if (error instanceof CuaDriverError && error.code === "cancelled") throw error;
      throw new CuaDriverError(
        "driver_integrity_failed",
        "The cua-driver executable failed its pinned signing requirement.",
      );
    },
  );
  return resolvedDriver;
}

function vendoredLinuxDriverDir(options: CuaDriverPathOptions): string {
  return options.isPackaged
    ? path.join(options.resourcesPath, "bot-computers", "cua-driver-linux-arm64")
    : path.join(options.appPath, "build", "computer-use", "cua-driver-linux-arm64");
}

function isElfAarch64Header(header: Buffer): boolean {
  return (
    header.length >= 20 &&
    header[0] === 0x7f &&
    header[1] === 0x45 &&
    header[2] === 0x4c &&
    header[3] === 0x46 &&
    header[4] === 2 &&
    header[5] === 1 &&
    header.readUInt16LE(18) === 183
  );
}

/**
 * The vendored Linux arm64 `cua-driver` binary for Linux Bot computers,
 * verified against Aiden's compiled `CUA_DRIVER_LINUX_ARM64_UPSTREAM_PIN`
 * (regular non-symlink ELF aarch64 file, exact byte length, exact SHA-256).
 */
export async function resolveVendoredLinuxCuaDriverExecutable(
  options: CuaDriverPathOptions,
  signal?: AbortSignal,
): Promise<string> {
  throwIfAborted(signal);
  if (options.platform !== "darwin") {
    throw new CuaDriverError("unsupported_platform", "The guest driver is copied only from a Mac.");
  }
  const driverDir = vendoredLinuxDriverDir(options);
  const driverPath = path.join(driverDir, "cua-driver");
  const missing = options.isPackaged
    ? "The packaged Linux arm64 cua-driver executable is missing or invalid."
    : "The pinned Linux arm64 cua-driver has not been vendored. Run npm run computer-use:vendor.";
  try {
    const dirInfo = await lstat(driverDir);
    throwIfAborted(signal);
    if (!dirInfo.isDirectory() || dirInfo.isSymbolicLink()) throw new Error("invalid directory");
    const fileInfo = await lstat(driverPath);
    throwIfAborted(signal);
    if (!fileInfo.isFile() || fileInfo.isSymbolicLink()) throw new Error("not a regular file");
    await access(driverPath, constants.R_OK);
    throwIfAborted(signal);
    if (fileInfo.size !== CUA_DRIVER_LINUX_ARM64_UPSTREAM_PIN.binaryBytes) {
      throw new CuaDriverError(
        "driver_integrity_failed",
        `The Linux arm64 cua-driver size does not match Aiden's pinned ${CUA_DRIVER_VERSION} release.`,
      );
    }
  } catch (error) {
    throwIfAborted(signal);
    if (error instanceof CuaDriverError) throw error;
    throw new CuaDriverError("driver_missing", missing);
  }
  const resolvedDir = await realpath(driverDir);
  const resolvedDriver = await realpath(driverPath);
  if (!resolvedDriver.startsWith(`${resolvedDir}${path.sep}`)) {
    throw new CuaDriverError(
      "invalid_driver_path",
      "The Linux arm64 cua-driver escaped its directory.",
    );
  }
  const handle = await open(resolvedDriver, "r");
  try {
    const header = Buffer.alloc(20);
    const { bytesRead } = await handle.read(header, 0, header.length, 0);
    if (!isElfAarch64Header(header.subarray(0, bytesRead))) {
      throw new CuaDriverError(
        "driver_integrity_failed",
        "The vendored Linux arm64 cua-driver is not an aarch64 ELF binary.",
      );
    }
  } finally {
    await handle.close();
  }
  if (
    (await hashFile(resolvedDriver, signal)) !== CUA_DRIVER_LINUX_ARM64_UPSTREAM_PIN.binarySha256
  ) {
    throw new CuaDriverError(
      "driver_integrity_failed",
      `The Linux arm64 cua-driver does not match Aiden's pinned ${CUA_DRIVER_VERSION} release.`,
    );
  }
  return resolvedDriver;
}

export async function resolveCuaDriverInstallation(
  options: CuaDriverPathOptions,
  signal?: AbortSignal,
): Promise<CuaDriverInstallation> {
  throwIfAborted(signal);
  if (options.platform !== "darwin") {
    throw new CuaDriverError(
      "unsupported_platform",
      "Aiden Computer Use is not available on this platform.",
    );
  }
  const brokerAppPath = options.isPackaged
    ? path.resolve(options.resourcesPath, "..", "Helpers", "CuaDriver.app")
    : path.join(options.appPath, "build", "computer-use", "CuaDriver.app");
  const executableDirectory = path.join(brokerAppPath, "Contents", "MacOS");
  const driverPath = path.join(executableDirectory, "cua-driver");
  const brokerPath = path.join(executableDirectory, CUA_DRIVER_BROKER_EXECUTABLE);
  const infoPlistPath = path.join(brokerAppPath, "Contents", "Info.plist");
  try {
    const appInfo = await lstat(brokerAppPath);
    throwIfAborted(signal);
    if (!appInfo.isDirectory() || appInfo.isSymbolicLink()) throw new Error("invalid app");
  } catch {
    throwIfAborted(signal);
    throw new CuaDriverError(
      "driver_missing",
      options.isPackaged
        ? "The packaged Aiden Computer Use helper is missing or invalid."
        : "The pinned Computer Use helper has not been built. Run npm run computer-use:vendor.",
    );
  }
  await verifyRegularExecutable(
    brokerPath,
    "The Aiden Computer Use broker executable is missing or invalid.",
    signal,
  );
  const driverInfo = await verifyRegularExecutable(
    driverPath,
    "The pinned cua-driver executable is missing or invalid.",
    signal,
  );
  const resolvedApp = await realpath(brokerAppPath);
  const resolvedDriver = await realpath(driverPath);
  const resolvedBroker = await realpath(brokerPath);
  throwIfAborted(signal);
  for (const executable of [resolvedDriver, resolvedBroker]) {
    if (!executable.startsWith(`${resolvedApp}${path.sep}Contents${path.sep}MacOS${path.sep}`)) {
      throw new CuaDriverError(
        "invalid_driver_path",
        "The Computer Use executable escaped its signed helper bundle.",
      );
    }
  }
  if (driverInfo.size !== CUA_DRIVER_BINARY_BYTES) {
    throw new CuaDriverError(
      "driver_integrity_failed",
      `The cua-driver executable does not match Aiden's pinned ${CUA_DRIVER_VERSION} release.`,
    );
  }

  const plist = await runCuaDriverCommand(
    { command: "/usr/bin/plutil" },
    ["-extract", "CFBundleIdentifier", "raw", "-o", "-", infoPlistPath],
    { env: buildCuaDriverEnvironment(process.env), signal, timeoutMs: 6_000 },
  ).catch((error: unknown) => {
    if (error instanceof CuaDriverError && error.code === "cancelled") throw error;
    throw new CuaDriverError("driver_integrity_failed", "The helper bundle metadata is invalid.");
  });
  if (plist.stdout.trim() !== CUA_DRIVER_BROKER_BUNDLE_ID) {
    throw new CuaDriverError(
      "driver_integrity_failed",
      "The Computer Use helper has an unexpected bundle identity.",
    );
  }

  if ((await hashFile(resolvedDriver, signal)) !== CUA_DRIVER_BINARY_SHA256) {
    throw new CuaDriverError(
      "driver_integrity_failed",
      `The cua-driver executable does not match Aiden's pinned ${CUA_DRIVER_VERSION} release.`,
    );
  }
  await verifyCode(
    resolvedDriver,
    signingRequirement(CUA_DRIVER_UPSTREAM_SIGNING_IDENTIFIER, CUA_DRIVER_UPSTREAM_SIGNING_TEAM_ID),
    signal,
  ).catch((error: unknown) => {
    if (error instanceof CuaDriverError && error.code === "cancelled") throw error;
    throw new CuaDriverError(
      "driver_integrity_failed",
      "The cua-driver executable failed its pinned signing requirement.",
    );
  });

  if (options.isPackaged) {
    const teamIdentifier = await currentAidenSigningTeam(signal);
    const helperRequirement = signingRequirement(CUA_DRIVER_BROKER_BUNDLE_ID, teamIdentifier);
    await Promise.all([
      verifyCode(resolvedApp, helperRequirement, signal),
      verifyCode(resolvedBroker, helperRequirement, signal),
    ]).catch(() => {
      throwIfAborted(signal);
      throw new CuaDriverError(
        "driver_integrity_failed",
        "The Aiden Computer Use helper did not match Aiden's signing identity.",
      );
    });
  } else {
    // Development helpers may be ad-hoc signed so packaging can be exercised.
    // The runtime bridge check still fails closed outside a signed production app.
    await Promise.all([
      verifyCode(resolvedApp, undefined, signal),
      verifyCode(resolvedBroker, undefined, signal),
    ]).catch(() => {
      throwIfAborted(signal);
      throw new CuaDriverError(
        "driver_integrity_failed",
        "The Aiden Computer Use helper signature is invalid.",
      );
    });
  }

  return { brokerAppPath: resolvedApp, invocation: { command: resolvedBroker } };
}
