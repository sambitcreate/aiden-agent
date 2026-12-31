import console from "node:console";
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import path from "node:path";
import process from "node:process";
import { fileURLToPath } from "node:url";

const modulePath = fileURLToPath(import.meta.url);
const repositoryRoot = path.resolve(path.dirname(modulePath), "..");

export const DEFAULT_PKGBUILD_PATH = path.join(
  repositoryRoot,
  "packaging",
  "aur",
  "aiden-agent-bin",
  "PKGBUILD",
);

export const REQUIRED_ARCH_DEPENDS = Object.freeze([
  "gtk3",
  "libnotify",
  "nss",
  "libxss",
  "libxtst",
  "xdg-utils",
  "at-spi2-core",
  "util-linux-libs",
  "libsecret",
  "alsa-lib",
  "glib2",
  "tar",
  "bzip2",
  "openssl",
  "iproute2",
]);

export const REQUIRED_ARCH_OPTDEPENDS = Object.freeze([
  "vulkan-icd-loader",
  "wtype",
  "ydotool",
  "avahi",
  "tailscale",
  "gnome-keyring",
]);

const SHA256_HEX = /^[0-9a-f]{64}$/u;

function parseNulRecord(stdout) {
  const fields = new Map();
  const tokens = stdout.split("\0");
  let index = 0;
  while (index < tokens.length) {
    const key = tokens[index];
    if (!key) break;
    index += 1;
    const kind = tokens[index];
    index += 1;
    if (kind === "scalar") {
      fields.set(key, tokens[index] ?? "");
      index += 1;
    } else if (kind === "array") {
      const count = Number.parseInt(tokens[index] ?? "0", 10);
      index += 1;
      fields.set(key, tokens.slice(index, index + count));
      index += count;
    } else {
      throw new Error(`Unexpected PKGBUILD metadata kind: ${kind}`);
    }
  }
  return fields;
}

export function inspectPkgbuild(pkgbuildPath = DEFAULT_PKGBUILD_PATH) {
  const resolved = path.resolve(pkgbuildPath);
  const syntaxCheck = spawnSync("bash", ["-n", resolved], {
    encoding: "utf8",
    shell: false,
  });
  if (syntaxCheck.error) {
    throw new Error(`Failed to execute bash -n on ${resolved}: ${syntaxCheck.error.message}`);
  }
  if (syntaxCheck.status !== 0) {
    throw new Error(
      `PKGBUILD syntax check (bash -n) failed for ${resolved}:\n${syntaxCheck.stderr || syntaxCheck.stdout}`,
    );
  }

  const extractor = [
    "set -euo pipefail",
    'source "$1"',
    'emit_scalar() { printf "%s\\0scalar\\0%s\\0" "$1" "$2"; }',
    'emit_array() { local name="$1"; shift; printf "%s\\0array\\0%d\\0" "$name" "$#"; local item; for item in "$@"; do printf "%s\\0" "$item"; done; }',
    'emit_scalar pkgname "${pkgname:-}"',
    'emit_scalar _pkgname "${_pkgname:-}"',
    'emit_scalar pkgver "${pkgver:-}"',
    'emit_scalar pkgrel "${pkgrel:-}"',
    'emit_scalar pkgdesc "${pkgdesc:-}"',
    'emit_scalar url "${url:-}"',
    'emit_array arch ${arch[@]+"${arch[@]}"}',
    'emit_array license ${license[@]+"${license[@]}"}',
    'emit_array depends ${depends[@]+"${depends[@]}"}',
    'emit_array optdepends ${optdepends[@]+"${optdepends[@]}"}',
    'emit_array provides ${provides[@]+"${provides[@]}"}',
    'emit_array conflicts ${conflicts[@]+"${conflicts[@]}"}',
    'emit_array options ${options[@]+"${options[@]}"}',
    'emit_array noextract ${noextract[@]+"${noextract[@]}"}',
    'emit_array source ${source[@]+"${source[@]}"}',
    'emit_array sha256sums ${sha256sums[@]+"${sha256sums[@]}"}',
    'emit_array source_x86_64 ${source_x86_64[@]+"${source_x86_64[@]}"}',
    'emit_array source_aarch64 ${source_aarch64[@]+"${source_aarch64[@]}"}',
    'emit_array sha256sums_x86_64 ${sha256sums_x86_64[@]+"${sha256sums_x86_64[@]}"}',
    'emit_array sha256sums_aarch64 ${sha256sums_aarch64[@]+"${sha256sums_aarch64[@]}"}',
    'package_body="$(declare -f package || true)"',
    'emit_scalar package_body "${package_body}"',
  ].join("\n");

  const inspected = spawnSync("bash", ["-c", extractor, "--", resolved], {
    encoding: "utf8",
    shell: false,
    env: {
      PATH: "/usr/bin:/bin",
      LC_ALL: "C",
    },
  });
  if (inspected.error) {
    throw new Error(`Failed to inspect ${resolved}: ${inspected.error.message}`);
  }
  if (inspected.status !== 0) {
    throw new Error(
      `Failed to evaluate PKGBUILD metadata for ${resolved}:\n${inspected.stderr || inspected.stdout}`,
    );
  }

  const fields = parseNulRecord(inspected.stdout);
  return {
    pkgname: fields.get("pkgname") ?? "",
    _pkgname: fields.get("_pkgname") ?? "",
    pkgver: fields.get("pkgver") ?? "",
    pkgrel: fields.get("pkgrel") ?? "",
    pkgdesc: fields.get("pkgdesc") ?? "",
    url: fields.get("url") ?? "",
    arch: fields.get("arch") ?? [],
    license: fields.get("license") ?? [],
    depends: fields.get("depends") ?? [],
    optdepends: fields.get("optdepends") ?? [],
    provides: fields.get("provides") ?? [],
    conflicts: fields.get("conflicts") ?? [],
    options: fields.get("options") ?? [],
    noextract: fields.get("noextract") ?? [],
    source: fields.get("source") ?? [],
    sha256sums: fields.get("sha256sums") ?? [],
    source_x86_64: fields.get("source_x86_64") ?? [],
    source_aarch64: fields.get("source_aarch64") ?? [],
    sha256sums_x86_64: fields.get("sha256sums_x86_64") ?? [],
    sha256sums_aarch64: fields.get("sha256sums_aarch64") ?? [],
    packageBody: fields.get("package_body") ?? "",
  };
}

function assertChecksums(label, sums, { requireChecksums }) {
  if (sums.length !== 1) {
    throw new Error(`PKGBUILD ${label} must contain exactly one entry, found ${sums.length}.`);
  }
  const value = sums[0];
  if (requireChecksums) {
    if (!SHA256_HEX.test(value)) {
      throw new Error(
        `PKGBUILD ${label} must be a 64-character lowercase SHA-256 hex digest before AUR publication (got ${JSON.stringify(value)}).`,
      );
    }
    return;
  }
  if (value !== "SKIP" && !SHA256_HEX.test(value)) {
    throw new Error(
      `PKGBUILD ${label} must be 'SKIP' (pre-release template) or a 64-character lowercase SHA-256 hex digest (got ${JSON.stringify(value)}).`,
    );
  }
}

export function verifyAurPkgbuild({
  pkgbuildPath = DEFAULT_PKGBUILD_PATH,
  expectedVersion = JSON.parse(readFileSync(path.join(repositoryRoot, "package.json"), "utf8"))
    .version,
  requireChecksums = false,
  licensePath = path.join(repositoryRoot, "LICENSE"),
} = {}) {
  const metadata = inspectPkgbuild(pkgbuildPath);

  if (metadata.pkgname !== "aiden-agent-bin") {
    throw new Error(`PKGBUILD pkgname must be 'aiden-agent-bin', got '${metadata.pkgname}'.`);
  }
  if (metadata.pkgver !== expectedVersion) {
    throw new Error(
      `PKGBUILD pkgver '${metadata.pkgver}' does not match package.json version '${expectedVersion}'.`,
    );
  }
  if (!/^[1-9]\d*$/u.test(metadata.pkgrel)) {
    throw new Error(`PKGBUILD pkgrel must be a positive integer, got '${metadata.pkgrel}'.`);
  }
  if (metadata.url !== "https://github.com/sambitcreate/aiden-agent") {
    throw new Error(`PKGBUILD url must point to the canonical repository, got '${metadata.url}'.`);
  }
  for (const requiredArch of ["x86_64", "aarch64"]) {
    if (!metadata.arch.includes(requiredArch)) {
      throw new Error(`PKGBUILD arch is missing '${requiredArch}'.`);
    }
  }
  if (!metadata.license.includes("MIT")) {
    throw new Error("PKGBUILD license must include 'MIT'.");
  }
  if (!metadata.provides.includes(`aiden-agent=${expectedVersion}`)) {
    throw new Error(`PKGBUILD provides must include 'aiden-agent=${expectedVersion}'.`);
  }
  if (!metadata.conflicts.includes("aiden-agent")) {
    throw new Error("PKGBUILD conflicts must include 'aiden-agent'.");
  }
  if (!metadata.options.includes("!strip")) {
    throw new Error(
      "PKGBUILD options must include '!strip' to preserve Electron fuses and ASAR integrity.",
    );
  }

  const expectedX64Url = `https://github.com/sambitcreate/aiden-agent/releases/download/v${expectedVersion}/Aiden-Agent-${expectedVersion}-amd64-linux.deb`;
  const expectedArm64Url = `https://github.com/sambitcreate/aiden-agent/releases/download/v${expectedVersion}/Aiden-Agent-${expectedVersion}-arm64-linux.deb`;
  if (
    !metadata.source_x86_64.some(
      (entry) => entry === expectedX64Url || entry.endsWith(`::${expectedX64Url}`),
    )
  ) {
    throw new Error(`PKGBUILD source_x86_64 must reference ${expectedX64Url}.`);
  }
  if (
    !metadata.source_aarch64.some(
      (entry) => entry === expectedArm64Url || entry.endsWith(`::${expectedArm64Url}`),
    )
  ) {
    throw new Error(`PKGBUILD source_aarch64 must reference ${expectedArm64Url}.`);
  }

  // Aiden's own MIT license is a checksum-pinned common source: the release DEB
  // carries only Electron/Chromium notices.
  const expectedLicenseUrl = `https://raw.githubusercontent.com/sambitcreate/aiden-agent/v${expectedVersion}/LICENSE`;
  const licenseIndex = metadata.source.findIndex(
    (entry) => entry === expectedLicenseUrl || entry.endsWith(`::${expectedLicenseUrl}`),
  );
  if (licenseIndex === -1) {
    throw new Error(`PKGBUILD source must reference Aiden's license at ${expectedLicenseUrl}.`);
  }
  if (metadata.sha256sums.length !== metadata.source.length) {
    throw new Error(
      `PKGBUILD sha256sums must have one entry per source (${metadata.source.length}), found ${metadata.sha256sums.length}.`,
    );
  }
  const expectedLicenseDigest = createHash("sha256")
    .update(readFileSync(licensePath))
    .digest("hex");
  if (metadata.sha256sums[licenseIndex] !== expectedLicenseDigest) {
    throw new Error(
      `PKGBUILD sha256sums for the license must be the repository LICENSE digest ${expectedLicenseDigest} (got ${JSON.stringify(metadata.sha256sums[licenseIndex])}).`,
    );
  }

  assertChecksums("sha256sums_x86_64", metadata.sha256sums_x86_64, { requireChecksums });
  assertChecksums("sha256sums_aarch64", metadata.sha256sums_aarch64, { requireChecksums });

  const declaredDepends = new Set(metadata.depends);
  const missingDepends = REQUIRED_ARCH_DEPENDS.filter((dep) => !declaredDepends.has(dep));
  if (missingDepends.length > 0) {
    throw new Error(
      `PKGBUILD depends is missing required Arch packages: ${missingDepends.join(", ")}.`,
    );
  }

  const declaredOptdepends = new Set(
    metadata.optdepends.map((entry) => entry.split(":")[0]?.trim() ?? "").filter(Boolean),
  );
  const missingOptdepends = REQUIRED_ARCH_OPTDEPENDS.filter((dep) => !declaredOptdepends.has(dep));
  if (missingOptdepends.length > 0) {
    throw new Error(
      `PKGBUILD optdepends is missing required Arch packages: ${missingOptdepends.join(", ")}.`,
    );
  }

  const body = metadata.packageBody;
  if (!body) {
    throw new Error("PKGBUILD must define a package() function.");
  }
  if (!/resources\/package-type/u.test(body) || !/\bpacman\b/u.test(body)) {
    throw new Error(
      "PKGBUILD package() must overwrite resources/package-type with 'pacman' to disable in-app DEB/RPM updates.",
    );
  }
  if (!/rm\s+-[^\n]*f[^\n]*Helpers\/aiden-package-install/u.test(body)) {
    throw new Error(
      "PKGBUILD package() must remove Helpers/aiden-package-install so the root DEB/RPM updater helper is not shipped.",
    );
  }
  if (!/chmod[^\n]*go-w/u.test(body)) {
    throw new Error("PKGBUILD package() must strip group/other write permissions (go-w).");
  }
  if (!/usr\/share\/licenses\/\$\{pkgname\}\/LICENSE"/u.test(body)) {
    throw new Error(
      "PKGBUILD package() must install Aiden's license as /usr/share/licenses/${pkgname}/LICENSE.",
    );
  }
  if (!/usr\/bin\/aiden-agent/u.test(body)) {
    throw new Error("PKGBUILD package() must install the /usr/bin/aiden-agent launcher symlink.");
  }

  return metadata;
}

if (process.argv[1] && path.resolve(process.argv[1]) === modulePath) {
  let pkgbuildPath = DEFAULT_PKGBUILD_PATH;
  let requireChecksums = false;
  for (const arg of process.argv.slice(2)) {
    if (arg === "--require-checksums") {
      requireChecksums = true;
    } else if (arg.startsWith("--")) {
      throw new Error(`Unknown option: ${arg}`);
    } else {
      pkgbuildPath = arg;
    }
  }
  const metadata = verifyAurPkgbuild({ pkgbuildPath, requireChecksums });
  console.log(
    `Verified AUR PKGBUILD ${metadata.pkgname} ${metadata.pkgver}-${metadata.pkgrel}: ${path.resolve(pkgbuildPath)}`,
  );
}
