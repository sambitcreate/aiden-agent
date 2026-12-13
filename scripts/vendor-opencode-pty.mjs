/* global AbortController, clearTimeout, console, fetch, process, setTimeout */
/**
 * Vendors the pinned MIT-licensed opencode-pty v0.6.1 binary into
 * build/native/opencode-pty for packaging and local development
 * (npm run terminal:vendor). No Rust toolchain is required.
 */

import { createHash } from "node:crypto";
import { execFile } from "node:child_process";
import { createReadStream, createWriteStream } from "node:fs";
import {
  chmod,
  copyFile,
  lstat,
  mkdir,
  mkdtemp,
  readFile,
  realpath,
  rename,
  rm,
} from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { Readable } from "node:stream";
import { pipeline } from "node:stream/promises";
import { promisify } from "node:util";
import { fileURLToPath } from "node:url";
import { verifyNativeHelper } from "./native-helpers.mjs";
import {
  OPENCODE_PTY_EXECUTABLE,
  OPENCODE_PTY_VERSION,
  assertOpencodePtyArtifactManifest,
  opencodePtyDownloadUrl,
  opencodePtyTargetKey,
  opencodePtyTargetSpec,
} from "./opencode-pty-pins.mjs";

const executeFile = promisify(execFile);
const modulePath = fileURLToPath(import.meta.url);
const repositoryRoot = path.resolve(path.dirname(modulePath), "..");
const manifestPath = path.join(
  repositoryRoot,
  "resources",
  "terminal",
  "opencode-pty-artifact.json",
);
export const VENDORED_OPENCODE_PTY_BINARY = path.join(
  repositoryRoot,
  "build",
  "native",
  OPENCODE_PTY_EXECUTABLE,
);
const DOWNLOAD_TIMEOUT_MS = 120_000;

export async function sha256File(file) {
  const hash = createHash("sha256");
  for await (const chunk of createReadStream(file)) hash.update(chunk);
  return hash.digest("hex");
}

export function assertSafeOpencodePtyArchiveListing(listing, spec) {
  const entries = listing.split(/\r?\n/u).filter((entry) => entry.length > 0);
  if (entries.length === 0) {
    throw new Error("The opencode-pty archive listing is empty.");
  }
  const prefix = `opencode-pty-${OPENCODE_PTY_VERSION}-${spec.triple}/`;
  let sawBinary = false;
  for (const entry of entries) {
    const segments = entry.split("/");
    if (
      entry.startsWith("/") ||
      entry.includes("\\") ||
      entry.includes("\0") ||
      segments.some((segment) => segment === ".." || segment === ".")
    ) {
      throw new Error(`Refusing unsafe path in opencode-pty archive: ${JSON.stringify(entry)}`);
    }
    if (entry !== prefix && !entry.startsWith(prefix)) {
      throw new Error(
        `Unexpected entry outside ${prefix} in opencode-pty archive: ${JSON.stringify(entry)}`,
      );
    }
    if (entry === spec.binaryPath) sawBinary = true;
  }
  if (!sawBinary) {
    throw new Error(`opencode-pty archive does not contain ${spec.binaryPath}.`);
  }
  return entries;
}

export async function verifyVendoredOpencodePty(
  binaryPath,
  platform = process.platform,
  arch = process.arch,
) {
  const spec = opencodePtyTargetSpec(platform, arch);
  if (!spec) {
    throw new Error(`Unsupported opencode-pty target: ${platform}-${arch}`);
  }
  let info;
  try {
    info = await lstat(binaryPath);
  } catch (error) {
    if (error?.code === "ENOENT") return false;
    throw error;
  }
  if (!info.isFile() || info.isSymbolicLink()) return false;
  if (info.size !== spec.binaryBytes) return false;
  if (!verifyNativeHelper(binaryPath, platform, arch)) return false;
  const actualHash = await sha256File(binaryPath);
  return actualHash === spec.binarySha256;
}

async function downloadToFile(url, destination) {
  const controller = new AbortController();
  const timeout = setTimeout(() => controller.abort(), DOWNLOAD_TIMEOUT_MS);
  try {
    const response = await fetch(url, {
      redirect: "follow",
      signal: controller.signal,
      headers: { "user-agent": "aiden-agent-vendor-opencode-pty" },
    });
    if (!response.ok || !response.body) {
      throw new Error(`Failed to download ${url}: HTTP ${response.status}`);
    }
    await pipeline(Readable.fromWeb(response.body), createWriteStream(destination));
  } finally {
    clearTimeout(timeout);
  }
}

export async function vendorOpencodePty({
  platform = process.platform,
  arch = process.arch,
  destination = VENDORED_OPENCODE_PTY_BINARY,
  force = false,
  download = downloadToFile,
} = {}) {
  const manifest = JSON.parse(await readFile(manifestPath, "utf8"));
  assertOpencodePtyArtifactManifest(manifest);

  const key = opencodePtyTargetKey(platform, arch);
  const spec = opencodePtyTargetSpec(platform, arch);
  if (!key || !spec) {
    throw new Error(`Unsupported opencode-pty target: ${platform}-${arch}`);
  }

  if (!force && (await verifyVendoredOpencodePty(destination, platform, arch))) {
    await chmod(destination, 0o755);
    return { target: key, destination, downloaded: false };
  }

  const staging = await mkdtemp(path.join(os.tmpdir(), "aiden-opencode-pty-"));
  try {
    const archivePath = path.join(staging, spec.archive);
    const extractDir = path.join(staging, "extract");
    await mkdir(extractDir, { recursive: true, mode: 0o700 });

    const url = opencodePtyDownloadUrl(spec);
    await download(url, archivePath);

    const archiveStat = await lstat(archivePath);
    if (!archiveStat.isFile() || archiveStat.size !== spec.archiveBytes) {
      throw new Error(
        `Downloaded ${spec.archive} size mismatch: expected ${spec.archiveBytes}, received ${archiveStat.size}`,
      );
    }
    const archiveHash = await sha256File(archivePath);
    if (archiveHash !== spec.archiveSha256) {
      throw new Error(
        `Downloaded ${spec.archive} SHA-256 mismatch: expected ${spec.archiveSha256}, received ${archiveHash}`,
      );
    }

    const { stdout: listing } = await executeFile("tar", ["-tzf", archivePath], {
      encoding: "utf8",
      maxBuffer: 1024 * 1024,
    });
    assertSafeOpencodePtyArchiveListing(listing, spec);

    await executeFile("tar", ["-xzf", archivePath, "-C", extractDir, spec.binaryPath], {
      encoding: "utf8",
      maxBuffer: 1024 * 1024,
    });

    const extractedBinary = path.join(extractDir, spec.binaryPath);
    const extractedStat = await lstat(extractedBinary);
    if (!extractedStat.isFile() || extractedStat.isSymbolicLink()) {
      throw new Error(`Extracted opencode-pty is not a regular file: ${extractedBinary}`);
    }
    const resolvedExtractDir = await realpath(extractDir);
    const resolvedBinary = await realpath(extractedBinary);
    if (!resolvedBinary.startsWith(`${resolvedExtractDir}${path.sep}`)) {
      throw new Error("Extracted opencode-pty escaped its staging directory.");
    }
    if (extractedStat.size !== spec.binaryBytes) {
      throw new Error(
        `Extracted opencode-pty size mismatch: expected ${spec.binaryBytes}, received ${extractedStat.size}`,
      );
    }
    if (!verifyNativeHelper(extractedBinary, platform, arch)) {
      throw new Error(`Extracted opencode-pty failed host architecture verification for ${key}.`);
    }
    const binaryHash = await sha256File(extractedBinary);
    if (binaryHash !== spec.binarySha256) {
      throw new Error(
        `Extracted opencode-pty SHA-256 mismatch: expected ${spec.binarySha256}, received ${binaryHash}`,
      );
    }

    await mkdir(path.dirname(destination), { recursive: true });
    const tempDest = `${destination}.${process.pid}.tmp`;
    await copyFile(extractedBinary, tempDest);
    await chmod(tempDest, 0o755);
    await rename(tempDest, destination);

    return { target: key, destination, downloaded: true };
  } finally {
    await rm(staging, { recursive: true, force: true });
  }
}

function parseArgs(argv) {
  let platform = process.platform;
  let arch = process.arch;
  let force = false;
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === "--platform" && argv[i + 1]) {
      platform = argv[i + 1];
      i += 1;
    } else if (arg === "--arch" && argv[i + 1]) {
      arch = argv[i + 1];
      i += 1;
    } else if (arg === "--force") {
      force = true;
    }
  }
  return { platform, arch, force };
}

if (process.argv[1] && path.resolve(process.argv[1]) === modulePath) {
  const { platform, arch, force } = parseArgs(process.argv.slice(2));
  const result = await vendorOpencodePty({ platform, arch, force });
  console.log(
    `${result.downloaded ? "Vendored" : "Verified"} opencode-pty v${OPENCODE_PTY_VERSION} (${result.target}) at ${result.destination}`,
  );
}
