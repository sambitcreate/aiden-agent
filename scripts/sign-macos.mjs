import { createHash } from "node:crypto";
import { execFile } from "node:child_process";
import { createReadStream } from "node:fs";
import { lstat, open, readFile, realpath } from "node:fs/promises";
import path from "node:path";
import { promisify } from "node:util";
import { fileURLToPath } from "node:url";
import { signAsync } from "@electron/osx-sign";
import {
  CUA_DRIVER_LINUX_ARM64_ARTIFACT_PROVENANCE,
  CUA_DRIVER_LINUX_ARM64_SHA256,
  CUA_DRIVER_SHA256,
  CUA_DRIVER_SIGNING_IDENTIFIER,
  CUA_DRIVER_SIGNING_TEAM_ID,
  appleRequirement,
  packagedComputerUsePaths,
  packagedLinuxGuestDriverPaths,
} from "./computer-use-signing-pins.mjs";
import {
  LUME_ARTIFACT_PROVENANCE,
  isPackagedLumePath,
  lumeRequirement,
  packagedLumePaths,
} from "./bot-computers-lume-pins.mjs";
import {
  OPENCODE_PTY_EXECUTABLE,
  assertOpencodePtyArtifactManifest,
  opencodePtyTargetSpec,
} from "./opencode-pty-pins.mjs";

const executeFile = promisify(execFile);
const moduleDirectory = path.dirname(fileURLToPath(import.meta.url));
export const COMPUTER_USE_ENTITLEMENTS = path.resolve(
  moduleDirectory,
  "..",
  "resources",
  "entitlements.computer-use.plist",
);

const MINIMAL_ENTITLEMENT_HELPERS = Object.freeze([
  "aiden-imcp-launcher",
  "aiden-lease-flock",
  "aiden-subagent-file-mutator",
  "aiden-subagent-shell-runner",
  "aiden-subagent-run-store",
  "aiden-worktree-remover",
  "aiden-worktree-file-io",
  "opencode-pty",
]);

function minimalEntitlementHelperPaths(app) {
  return new Set(
    MINIMAL_ENTITLEMENT_HELPERS.map((name) => path.resolve(app, "Contents", "Helpers", name)),
  );
}

async function sha256(file) {
  const hash = createHash("sha256");
  for await (const chunk of createReadStream(file)) hash.update(chunk);
  return hash.digest("hex");
}

async function verifyPinnedDriver(driver) {
  const info = await lstat(driver);
  if (!info.isFile() || info.isSymbolicLink() || (await realpath(driver)) !== driver) {
    throw new Error(`The packaged cua-driver is not a regular, non-symlinked file: ${driver}`);
  }
  const actualHash = await sha256(driver);
  if (actualHash !== CUA_DRIVER_SHA256) {
    throw new Error(
      `Packaging changed the pinned cua-driver: expected ${CUA_DRIVER_SHA256}, received ${actualHash}`,
    );
  }
  await executeFile(
    "/usr/bin/codesign",
    [
      "--verify",
      "--strict",
      "--verbose=2",
      `-R=${appleRequirement({
        identifier: CUA_DRIVER_SIGNING_IDENTIFIER,
        teamId: CUA_DRIVER_SIGNING_TEAM_ID,
      })}`,
      driver,
    ],
    { encoding: "utf8", maxBuffer: 1024 * 1024 },
  );
}

/**
 * Lume ships with its upstream Developer ID signature, which carries the
 * virtualization entitlement and the provisioning profile for vm.networking.
 * Check the exact pinned binary and the deep bundle signature before and after
 * Aiden signs everything else, so a re-sign can never slip through.
 */
export async function verifyPinnedLume(appPath, { hash = sha256, execute = executeFile } = {}) {
  const { lumeApp, binary } = packagedLumePaths(appPath);
  const bundle = await lstat(lumeApp);
  if (!bundle.isDirectory() || bundle.isSymbolicLink() || (await realpath(lumeApp)) !== lumeApp) {
    throw new Error(`The packaged lume.app is not a regular, non-symlinked bundle: ${lumeApp}`);
  }
  const info = await lstat(binary);
  if (!info.isFile() || info.isSymbolicLink() || (await realpath(binary)) !== binary) {
    throw new Error(`The packaged Lume binary is not a regular, non-symlinked file: ${binary}`);
  }
  const actualHash = await hash(binary);
  if (
    info.size !== LUME_ARTIFACT_PROVENANCE.binaryBytes ||
    actualHash !== LUME_ARTIFACT_PROVENANCE.binarySha256
  ) {
    throw new Error(
      `Packaging changed the pinned Lume binary: expected ${LUME_ARTIFACT_PROVENANCE.binarySha256}, received ${actualHash}`,
    );
  }
  await execute(
    "/usr/bin/codesign",
    ["--verify", "--deep", "--strict", "--verbose=2", `-R=${lumeRequirement()}`, lumeApp],
    { encoding: "utf8", maxBuffer: 1024 * 1024 },
  );
}

/**
 * Bot computers ship the pinned Linux arm64 cua-driver ELF binary as a
 * non-executable resource copied into Debian Linux guests over SSH. It must
 * never be Mach-O signed by `@electron/osx-sign`, so verify its exact size,
 * ELF64 aarch64 header, and SHA-256 before and after signing everything else.
 */
export async function verifyPinnedLinuxGuestDriver(appPath, { hash = sha256 } = {}) {
  const { driver } = packagedLinuxGuestDriverPaths(appPath);
  const info = await lstat(driver);
  if (!info.isFile() || info.isSymbolicLink() || (await realpath(driver)) !== driver) {
    throw new Error(
      `The packaged Linux guest cua-driver is not a regular, non-symlinked file: ${driver}`,
    );
  }
  if (info.size !== CUA_DRIVER_LINUX_ARM64_ARTIFACT_PROVENANCE.binaryBytes) {
    throw new Error(
      `Packaging changed the pinned Linux guest cua-driver size: expected ${CUA_DRIVER_LINUX_ARM64_ARTIFACT_PROVENANCE.binaryBytes}, received ${info.size}`,
    );
  }
  const handle = await open(driver, "r");
  try {
    const header = Buffer.alloc(20);
    const { bytesRead } = await handle.read(header, 0, header.length, 0);
    const validElfAarch64 =
      bytesRead === 20 &&
      header[0] === 0x7f &&
      header[1] === 0x45 &&
      header[2] === 0x4c &&
      header[3] === 0x46 &&
      header[4] === 2 &&
      header[5] === 1 &&
      header.readUInt16LE(18) === 183;
    if (!validElfAarch64) {
      throw new Error(
        `The packaged Linux guest cua-driver is not a valid ELF64 aarch64 binary: ${driver}`,
      );
    }
  } finally {
    await handle.close();
  }
  const actualHash = await hash(driver);
  if (actualHash !== CUA_DRIVER_LINUX_ARM64_SHA256) {
    throw new Error(
      `Packaging changed the pinned Linux guest cua-driver: expected ${CUA_DRIVER_LINUX_ARM64_SHA256}, received ${actualHash}`,
    );
  }
}

function ignoredBy(originalIgnore, file) {
  const matchers = Array.isArray(originalIgnore)
    ? originalIgnore
    : originalIgnore
      ? [originalIgnore]
      : [];
  return matchers.some((matcher) => {
    if (typeof matcher === "function") return matcher(file);
    const expression = matcher instanceof RegExp ? matcher : new RegExp(matcher);
    expression.lastIndex = 0;
    return expression.test(file);
  });
}

export function createAidenMacSignOptions(options) {
  const paths = packagedComputerUsePaths(options.app);
  const linuxGuestDriver = packagedLinuxGuestDriverPaths(options.app);
  const minimalHelpers = minimalEntitlementHelperPaths(options.app);
  const originalIgnore = options.ignore;
  const originalOptionsForFile = options.optionsForFile;
  return {
    ...options,
    ignore(file) {
      const resolved = path.resolve(file);
      if (resolved === paths.driver) return true;
      if (resolved === linuxGuestDriver.driver) return true;
      if (isPackagedLumePath(options.app, file)) return true;
      return ignoredBy(originalIgnore, file);
    },
    optionsForFile(file) {
      const resolved = path.resolve(file);
      const inherited = originalOptionsForFile?.(file) ?? {};
      if (
        resolved === paths.helperApp ||
        resolved.startsWith(`${paths.helperApp}${path.sep}`) ||
        minimalHelpers.has(resolved)
      ) {
        return {
          ...inherited,
          entitlements: COMPUTER_USE_ENTITLEMENTS,
          hardenedRuntime: true,
        };
      }
      return inherited;
    },
  };
}

export function packagedOpencodePtyPaths(appPath) {
  const resolvedApp = path.resolve(appPath);
  return Object.freeze({
    binary: path.join(resolvedApp, "Contents", "Helpers", OPENCODE_PTY_EXECUTABLE),
    provenance: path.join(
      resolvedApp,
      "Contents",
      "Resources",
      "terminal",
      "opencode-pty-artifact.json",
    ),
  });
}

/**
 * `opencode-pty` is re-signed with Aiden's Developer ID and minimal hardened-
 * runtime entitlements during `signAsync`, which modifies Mach-O
 * `LC_CODE_SIGNATURE`. Verify its exact upstream size, SHA-256, and checked-in
 * provenance manifest right BEFORE signing so tampered bytes can never be signed.
 */
export async function verifyPinnedOpencodePtyBeforeSigning(
  appPath,
  { arch = process.arch, hash = sha256 } = {},
) {
  const spec = opencodePtyTargetSpec("darwin", arch);
  if (!spec) {
    throw new Error(`Unsupported macOS opencode-pty target architecture: darwin-${arch}`);
  }
  const { binary, provenance } = packagedOpencodePtyPaths(appPath);
  const info = await lstat(binary);
  if (!info.isFile() || info.isSymbolicLink() || (await realpath(binary)) !== binary) {
    throw new Error(
      `The packaged opencode-pty helper is not a regular, non-symlinked file: ${binary}`,
    );
  }
  if (info.size !== spec.binaryBytes) {
    throw new Error(
      `Packaging changed the pinned opencode-pty size: expected ${spec.binaryBytes}, received ${info.size}`,
    );
  }
  const actualHash = await hash(binary);
  if (actualHash !== spec.binarySha256) {
    throw new Error(
      `Packaging changed the pinned opencode-pty binary: expected ${spec.binarySha256}, received ${actualHash}`,
    );
  }
  const provenanceInfo = await lstat(provenance);
  if (
    !provenanceInfo.isFile() ||
    provenanceInfo.isSymbolicLink() ||
    (await realpath(provenance)) !== provenance
  ) {
    throw new Error(
      `The packaged opencode-pty provenance manifest is not a regular, non-symlinked file: ${provenance}`,
    );
  }
  const manifest = JSON.parse(await readFile(provenance, "utf8"));
  assertOpencodePtyArtifactManifest(manifest);
}

export async function sign(options) {
  if (process.platform !== "darwin") {
    throw new Error("The Aiden macOS signing hook can only run on macOS.");
  }
  const { driver } = packagedComputerUsePaths(options.app);
  await verifyPinnedDriver(driver);
  await verifyPinnedLume(options.app);
  await verifyPinnedLinuxGuestDriver(options.app);
  await verifyPinnedOpencodePtyBeforeSigning(options.app);
  await signAsync(createAidenMacSignOptions(options));
  await verifyPinnedDriver(driver);
  await verifyPinnedLume(options.app);
  await verifyPinnedLinuxGuestDriver(options.app);
}

export default sign;
