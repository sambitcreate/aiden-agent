import { spawn } from "node:child_process";
import { createHash } from "node:crypto";
import { createReadStream } from "node:fs";
import { lstat, mkdir, mkdtemp, readFile, readdir, realpath, rm } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import {
  beginMacDistribution,
  discardMacDistributionStaging,
  promoteMacDistribution,
} from "./prepare-macos-package-output.mjs";
import {
  assertSamePackagedArtifactIdentity,
  discoverPackagedApp,
  packagedArtifactIdentity,
  verifyMacPackage,
  verifyNotarizedMacPackage,
} from "./verify-macos-package.mjs";

const modulePath = fileURLToPath(import.meta.url);
const repositoryRoot = path.resolve(path.dirname(modulePath), "..");

const ABORT_KILL_GRACE_MS = 5_000;

function signalChildTree(child, signalName) {
  if (!child.pid) return;
  if (process.platform !== "win32") {
    try {
      process.kill(-child.pid, signalName);
      return;
    } catch {
      // Fall back to direct child signaling if the process group already exited.
    }
  }
  try {
    child.kill(signalName);
  } catch {
    // Child already exited.
  }
}

export async function runCommand(command, args, { signal } = {}) {
  if (signal?.aborted) {
    throw signal.reason ?? new Error(`${path.basename(command)} aborted.`);
  }
  await new Promise((resolve, reject) => {
    const child = spawn(command, args, {
      cwd: repositoryRoot,
      env: process.env,
      stdio: "inherit",
      detached: process.platform !== "win32",
    });
    let settled = false;
    let killTimer = null;
    const cleanup = () => {
      if (killTimer !== null) {
        clearTimeout(killTimer);
        killTimer = null;
      }
      signal?.removeEventListener("abort", onAbort);
    };
    const onAbort = () => {
      if (settled) return;
      signalChildTree(child, "SIGTERM");
      killTimer = setTimeout(() => {
        if (!settled) signalChildTree(child, "SIGKILL");
      }, ABORT_KILL_GRACE_MS);
      killTimer.unref?.();
    };
    signal?.addEventListener("abort", onAbort, { once: true });
    child.once("error", (error) => {
      if (settled) return;
      settled = true;
      cleanup();
      reject(error);
    });
    child.once("exit", (code, exitSignal) => {
      if (settled) return;
      settled = true;
      cleanup();
      if (code === 0 && exitSignal === null) resolve();
      else if (signal?.aborted) {
        reject(signal.reason ?? new Error(`${path.basename(command)} aborted.`));
      } else {
        reject(new Error(`${path.basename(command)} failed (${code ?? exitSignal}).`));
      }
    });
  });
}

async function runJoinedParallel(factories) {
  const controller = new AbortController();
  let firstFailure = null;
  const settled = await Promise.allSettled(
    factories.map(async (factory) => {
      try {
        return await factory(controller.signal);
      } catch (error) {
        if (firstFailure === null) {
          firstFailure = error;
          controller.abort(error);
        }
        throw error;
      }
    }),
  );
  if (firstFailure !== null) {
    const secondaryFailures = settled
      .filter(
        (result) =>
          result.status === "rejected" &&
          result.reason !== firstFailure &&
          result.reason !== controller.signal.reason,
      )
      .map((result) => result.reason);
    if (secondaryFailures.length > 0) {
      throw new AggregateError(
        [firstFailure, ...secondaryFailures],
        firstFailure instanceof Error ? firstFailure.message : String(firstFailure),
      );
    }
    throw firstFailure;
  }
  return settled.map((result) => result.value);
}

export async function discoverMacDistributionArchives(staging) {
  const entries = await readdir(staging, { withFileTypes: true });
  const archive = (suffix) =>
    entries.filter((entry) => entry.isFile() && entry.name.endsWith(suffix));
  const dmgs = archive(".dmg");
  const zips = archive(".zip");
  if (dmgs.length !== 1 || zips.length !== 1) {
    throw new Error(
      `The current macOS distribution must contain exactly one DMG and ZIP (found ${dmgs.length}/${zips.length}).`,
    );
  }
  return {
    dmg: path.join(staging, dmgs[0].name),
    zip: path.join(staging, zips[0].name),
  };
}

export const AIDEN_UPDATE_FEED_URL =
  "https://github.com/sambitcreate/aiden-agent/releases/latest/download";

export function distributionElectronBuilderArguments(staging, { enableAutoUpdates = false } = {}) {
  const args = ["--mac", `--config.directories.output=${staging}`];
  if (enableAutoUpdates) {
    args.push(
      "--config.publish.provider=generic",
      `--config.publish.url=${AIDEN_UPDATE_FEED_URL}`,
      "--publish",
      "always",
    );
  }
  return args;
}

export async function verifyMacUpdateMetadata(staging, expectedVersion) {
  const metadataPath = path.join(staging, "latest-mac.yml");
  const metadata = await readFile(metadataPath, "utf8");
  const versions = [...metadata.matchAll(/^version:\s*(.+?)\s*$/gmu)].map((match) => match[1]);
  if (versions.length !== 1 || versions[0] !== expectedVersion) {
    throw new Error("macOS update metadata does not match the packaged application version.");
  }
  if (!/^files:\s*$/mu.test(metadata) || !/^\s+- url: .+\.zip\s*$/mu.test(metadata)) {
    throw new Error("macOS update metadata does not identify a ZIP update payload.");
  }
  const archives = await discoverMacDistributionArchives(staging);
  const zipName = path.basename(archives.zip);
  if (!/^[A-Za-z0-9._-]+$/u.test(zipName)) {
    throw new Error("macOS update ZIP name is not stable for GitHub release assets.");
  }
  const urls = [...metadata.matchAll(/^\s+- url:\s*(.+?)\s*$/gmu)].map((match) => match[1]);
  if (urls.length !== 1 || urls[0] !== zipName) {
    throw new Error("macOS update metadata does not name the exact ZIP release asset.");
  }
  const paths = [...metadata.matchAll(/^path:\s*(.+?)\s*$/gmu)].map((match) => match[1]);
  if (paths.length !== 1 || paths[0] !== zipName) {
    throw new Error("macOS update metadata path does not name the exact ZIP release asset.");
  }
  const fileDigests = [...metadata.matchAll(/^\s+sha512:\s*([A-Za-z0-9+/=]+)\s*$/gmu)].map(
    (match) => match[1],
  );
  const legacyDigests = [...metadata.matchAll(/^sha512:\s*([A-Za-z0-9+/=]+)\s*$/gmu)].map(
    (match) => match[1],
  );
  if (fileDigests.length !== 1 || legacyDigests.length !== 1) {
    throw new Error("macOS update metadata must contain both ZIP payload digests.");
  }
  const digest = createHash("sha512");
  for await (const chunk of createReadStream(archives.zip)) digest.update(chunk);
  const actualDigest = digest.digest("base64");
  if (fileDigests[0] !== actualDigest || legacyDigests[0] !== actualDigest) {
    throw new Error("macOS update metadata digest does not match the exact ZIP release asset.");
  }
  return metadataPath;
}

async function exactArchiveApp(root, source) {
  const appPath = path.join(root, "Aiden Agent.app");
  const info = await lstat(appPath);
  if (!info.isDirectory() || info.isSymbolicLink()) {
    throw new Error(`${source} does not contain a regular top-level Aiden Agent.app.`);
  }
  return appPath;
}

async function verifyEmbeddedApp(appPath, expectedIdentity, source) {
  await verifyMacPackage(appPath);
  await verifyNotarizedMacPackage(appPath);
  assertSamePackagedArtifactIdentity(
    expectedIdentity,
    await packagedArtifactIdentity(appPath),
    source,
  );
}

export async function verifyDmgContainsStagingApp(dmg, expectedIdentity, { signal } = {}) {
  const temporary = await mkdtemp(path.join(os.tmpdir(), "aiden-verify-dmg-"));
  const canonicalTemporary = await realpath(temporary);
  const mount = path.join(canonicalTemporary, "mount");
  let mounted = false;
  let failure = null;
  try {
    await mkdir(mount);
    await runCommand("/usr/bin/hdiutil", ["verify", dmg], { signal });
    await runCommand(
      "/usr/bin/hdiutil",
      ["attach", "-readonly", "-nobrowse", "-mountpoint", mount, dmg],
      { signal },
    );
    mounted = true;
    if (signal?.aborted) throw signal.reason ?? new Error("DMG verification aborted.");
    await verifyEmbeddedApp(await exactArchiveApp(mount, "DMG"), expectedIdentity, "DMG");
  } catch (error) {
    failure = error;
  } finally {
    const cleanupErrors = [];
    if (mounted) {
      try {
        await runCommand("/usr/bin/hdiutil", ["detach", mount]);
        mounted = false;
      } catch (error) {
        cleanupErrors.push(error);
        try {
          await runCommand("/usr/bin/hdiutil", ["detach", "-force", mount]);
          mounted = false;
        } catch (forceError) {
          cleanupErrors.push(forceError);
        }
      }
    }
    if (!mounted) {
      try {
        await rm(canonicalTemporary, { recursive: true, force: true });
      } catch (error) {
        cleanupErrors.push(error);
      }
    } else {
      cleanupErrors.push(
        new Error(
          `Mounted DMG cleanup is still attached at ${mount}; temporary files were retained.`,
        ),
      );
    }
    if (cleanupErrors.length > 0) {
      failure = new AggregateError(
        [failure, ...cleanupErrors].filter(Boolean),
        "DMG verification cleanup failed.",
      );
    }
  }
  if (failure) throw failure;
}

export async function verifyZipContainsStagingApp(zip, expectedIdentity, { signal } = {}) {
  const temporary = await mkdtemp(path.join(os.tmpdir(), "aiden-verify-zip-"));
  const canonicalTemporary = await realpath(temporary);
  const extracted = path.join(canonicalTemporary, "extracted");
  try {
    await mkdir(extracted);
    await runCommand("/usr/bin/ditto", ["-x", "-k", zip, extracted], { signal });
    if (signal?.aborted) throw signal.reason ?? new Error("ZIP verification aborted.");
    await verifyEmbeddedApp(await exactArchiveApp(extracted, "ZIP"), expectedIdentity, "ZIP");
  } finally {
    await rm(canonicalTemporary, { recursive: true, force: true });
  }
}

export async function verifyMacDistributionArchives(
  staging,
  expectedIdentity,
  { verifyDmg = verifyDmgContainsStagingApp, verifyZip = verifyZipContainsStagingApp } = {},
) {
  const archives = await discoverMacDistributionArchives(staging);
  await runJoinedParallel([
    (signal) => verifyDmg(archives.dmg, expectedIdentity, { signal }),
    (signal) => verifyZip(archives.zip, expectedIdentity, { signal }),
  ]);
  return archives;
}

export async function runDistributionTransaction({ prepare, build, verify, promote, discard }) {
  let prepared = false;
  try {
    const transaction = await prepare();
    prepared = true;
    await build(transaction);
    await verify(transaction);
    return await promote(transaction);
  } catch (error) {
    if (prepared) {
      try {
        await discard();
      } catch (cleanupError) {
        throw new AggregateError(
          [error, cleanupError],
          "Distribution failed and staging cleanup failed.",
        );
      }
    }
    throw error;
  }
}

/**
 * Independent pinned helper/library vendor steps that write to disjoint paths
 * and run concurrently after preflight succeeds.
 */
export const MAC_DISTRIBUTION_VENDOR_STEPS = Object.freeze([
  "computer-use:vendor",
  "bot-computers:vendor",
  "terminal:vendor",
  "generative-ui:vendor",
]);

/**
 * Prebuilt renderer and macOS native helper outputs required when packaging
 * with `--reuse-build` (`AIDEN_REUSE_DESKTOP_BUILD=1`).
 */
export const MAC_DISTRIBUTION_REUSED_BUILD_PATHS = Object.freeze([
  "build/renderer/main-window.html",
  "build/renderer/visual-viewer/viewer.js",
  "build/native/Aiden Foundation Models Helper.app",
  "build/native/Aiden CUA-S1 Forms Helper.app",
  "build/native/aiden-worktree-remover",
  "build/native/aiden-imcp-launcher",
  "build/native/aiden-worktree-file-io",
  "build/native/aiden-lease-flock",
  "build/native/aiden-subagent-run-store",
  "build/native/aiden-subagent-file-mutator",
  "build/native/aiden-subagent-shell-runner",
]);

export async function assertReusedMacBuildPresent(
  root = repositoryRoot,
  requiredPaths = MAC_DISTRIBUTION_REUSED_BUILD_PATHS,
) {
  const missing = [];
  await Promise.all(
    requiredPaths.map(async (relativePath) => {
      try {
        await lstat(path.join(root, relativePath));
      } catch {
        missing.push(relativePath);
      }
    }),
  );
  if (missing.length > 0) {
    throw new Error(
      `Cannot reuse prebuilt desktop output; missing required build path(s): ${missing.toSorted().join(", ")}`,
    );
  }
}

/**
 * The npm steps of a full release build, in order. Helpers are vendored and
 * verified against their pins (cua-driver, Lume, opencode-pty, Generative UI)
 * before anything is compiled or packaged.
 */
export const MAC_DISTRIBUTION_NPM_STEPS = Object.freeze([
  "release:preflight",
  ...MAC_DISTRIBUTION_VENDOR_STEPS,
  "build:native",
  "build",
  "package:model-catalog",
]);

export async function buildMacDistribution(
  staging,
  {
    npm = (script, options) => runCommand("/usr/bin/env", ["npm", "run", script], options),
    run = runCommand,
    enableAutoUpdates = false,
    reuseBuild = false,
    assertReusedBuild = assertReusedMacBuildPresent,
  } = {},
) {
  await npm("release:preflight");
  await runJoinedParallel(
    MAC_DISTRIBUTION_VENDOR_STEPS.map((script) => (signal) => npm(script, { signal })),
  );
  if (reuseBuild) {
    await assertReusedBuild();
    await npm("build:electron:production");
  } else {
    await npm("build:native");
    await npm("build");
  }
  await npm("package:model-catalog");
  await run(
    path.join(repositoryRoot, "node_modules", ".bin", "electron-builder"),
    distributionElectronBuilderArguments(staging, { enableAutoUpdates }),
  );
}

export async function runMacDistribution({ argv = process.argv.slice(2), env = process.env } = {}) {
  const enableAutoUpdates = env.AIDEN_ENABLE_AUTO_UPDATES === "1";
  const reuseBuild = argv.includes("--reuse-build") || env.AIDEN_REUSE_DESKTOP_BUILD === "1";
  // Lets the build embed the analytics project key (AIDEN_POSTHOG_PROJECT_KEY).
  process.env.AIDEN_DISTRIBUTION_BUILD = "1";
  return runDistributionTransaction({
    prepare: () => beginMacDistribution(repositoryRoot),
    build: ({ staging }) => buildMacDistribution(staging, { enableAutoUpdates, reuseBuild }),
    verify: async ({ staging }) => {
      const appPath = await discoverPackagedApp(staging);
      await verifyMacPackage(appPath);
      await verifyNotarizedMacPackage(appPath);
      const identity = await packagedArtifactIdentity(appPath);
      await verifyMacDistributionArchives(staging, identity);
      if (enableAutoUpdates) await verifyMacUpdateMetadata(staging, identity.shortVersion);
    },
    promote: () => promoteMacDistribution(repositoryRoot),
    discard: () => discardMacDistributionStaging(repositoryRoot),
  });
}

if (process.argv[1] && path.resolve(process.argv[1]) === modulePath) {
  const output = await runMacDistribution();
  console.log(`Published verified macOS distribution output: ${output}`);
}
