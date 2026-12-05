import test from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { existsSync, readFileSync } from "node:fs";
import { fileURLToPath, URL } from "node:url";
import process from "node:process";

const manifest = fileURLToPath(
  new URL("../native/linux-managed-payload/Cargo.toml", import.meta.url),
);

function parseOsRelease(text) {
  const fields = {};
  for (const rawLine of String(text ?? "").split(/\r?\n/u)) {
    const line = rawLine.trim();
    if (!line || line.startsWith("#")) continue;
    const eq = line.indexOf("=");
    if (eq <= 0) continue;
    const key = line.slice(0, eq).trim();
    const rawValue = line.slice(eq + 1).trim();
    fields[key] = rawValue.replace(/^["']|["']$/gu, "");
  }
  return fields;
}

function isArchLikeOsRelease(osReleaseText) {
  const fields = parseOsRelease(osReleaseText);
  const id = (fields.ID ?? "").toLowerCase();
  const idLike = (fields.ID_LIKE ?? "").toLowerCase().split(/\s+/u).filter(Boolean);
  return id === "arch" || idLike.includes("arch");
}

function isSelinuxDistroRequiredInCi(osReleaseText) {
  const fields = parseOsRelease(osReleaseText);
  const id = (fields.ID ?? "").toLowerCase();
  const idLike = (fields.ID_LIKE ?? "").toLowerCase().split(/\s+/u).filter(Boolean);
  const requiredIds = new Set([
    "ubuntu",
    "debian",
    "fedora",
    "rhel",
    "centos",
    "rocky",
    "almalinux",
  ]);
  return requiredIds.has(id) || idLike.some((entry) => requiredIds.has(entry));
}

export function evaluateManagedPayloadSkipReason({
  platform = process.platform,
  osReleaseText = "",
  hasLibselinuxDev = false,
  selinuxEnforcing = false,
  isCi = false,
  requireManagedPayload = false,
} = {}) {
  if (platform !== "linux") {
    return "managed payload native contracts require Linux";
  }
  if (requireManagedPayload || hasLibselinuxDev || selinuxEnforcing) {
    return null;
  }
  // Ubuntu/Debian and Fedora/RHEL ship official libselinux development packages
  // and must never silently skip.
  if (isSelinuxDistroRequiredInCi(osReleaseText)) {
    return null;
  }
  // Arch Linux (and derivatives such as Omarchy) do not ship libselinux in
  // official repositories and do not run enforcing SELinux by default.
  if (isArchLikeOsRelease(osReleaseText)) {
    return "Skipping native/linux-managed-payload contracts: libselinux development headers and enforcing SELinux are absent on this Arch Linux host (run on Fedora or Ubuntu to verify SELinux managed-payload contracts).";
  }
  if (!isCi) {
    return "Skipping native/linux-managed-payload contracts: libselinux development headers and enforcing SELinux are absent on this non-SELinux Linux host.";
  }
  return null;
}

function detectLibselinuxDev() {
  const pkg = spawnSync("pkg-config", ["--exists", "libselinux"], {
    encoding: "utf8",
    shell: false,
  });
  if (!pkg.error && pkg.status === 0) return true;
  return existsSync("/usr/include/selinux/selinux.h");
}

function detectSelinuxEnforcing() {
  try {
    return readFileSync("/sys/fs/selinux/enforce", "utf8").trim() === "1";
  } catch {
    return false;
  }
}

function readOsRelease() {
  try {
    return readFileSync("/etc/os-release", "utf8");
  } catch {
    return "";
  }
}

test("managed payload non-SELinux host guard skips cleanly on Arch without weakening Ubuntu/Fedora CI", () => {
  const archSkip = evaluateManagedPayloadSkipReason({
    platform: "linux",
    osReleaseText: 'ID=arch\nNAME="Arch Linux"\n',
    hasLibselinuxDev: false,
    selinuxEnforcing: false,
    isCi: true,
  });
  assert.match(archSkip ?? "", /libselinux.*Arch Linux/u);

  const omarchySkip = evaluateManagedPayloadSkipReason({
    platform: "linux",
    osReleaseText: 'ID=omarchy\nID_LIKE="arch"\n',
    hasLibselinuxDev: false,
    selinuxEnforcing: false,
    isCi: false,
  });
  assert.match(omarchySkip ?? "", /libselinux.*Arch Linux/u);

  // If libselinux headers are installed or SELinux is enforcing, always run even on Arch.
  assert.equal(
    evaluateManagedPayloadSkipReason({
      platform: "linux",
      osReleaseText: "ID=arch\n",
      hasLibselinuxDev: true,
      selinuxEnforcing: false,
      isCi: true,
    }),
    null,
  );
  assert.equal(
    evaluateManagedPayloadSkipReason({
      platform: "linux",
      osReleaseText: "ID=arch\n",
      hasLibselinuxDev: false,
      selinuxEnforcing: true,
      isCi: false,
    }),
    null,
  );
  assert.equal(
    evaluateManagedPayloadSkipReason({
      platform: "linux",
      osReleaseText: "ID=arch\n",
      hasLibselinuxDev: false,
      selinuxEnforcing: false,
      requireManagedPayload: true,
    }),
    null,
  );

  // Ubuntu and Fedora never skip when libselinux headers are missing.
  for (const osReleaseText of [
    "ID=ubuntu\nID_LIKE=debian\n",
    "ID=fedora\n",
    "ID=debian\n",
    "ID=rhel\n",
  ]) {
    assert.equal(
      evaluateManagedPayloadSkipReason({
        platform: "linux",
        osReleaseText,
        hasLibselinuxDev: false,
        selinuxEnforcing: false,
        isCi: true,
      }),
      null,
      osReleaseText,
    );
  }
});

const hostSkipReason =
  process.platform !== "linux"
    ? "managed payload native contracts require Linux"
    : evaluateManagedPayloadSkipReason({
        platform: process.platform,
        osReleaseText: readOsRelease(),
        hasLibselinuxDev: detectLibselinuxDev(),
        selinuxEnforcing: detectSelinuxEnforcing(),
        isCi: Boolean(process.env.CI),
        requireManagedPayload: process.env.AIDEN_REQUIRE_LINUX_MANAGED_PAYLOAD === "1",
      });

test(
  "managed payload native schema and unprivileged contracts",
  { skip: hostSkipReason || false, timeout: 180_000 },
  () => {
    // No sudo and no silent missing-toolchain success. Root acceptance is explicit.
    const deadline = Date.now() + 175_000;
    for (const args of [
      ["fmt", "--manifest-path", manifest, "--", "--check"],
      ["test", "--locked", "--manifest-path", manifest],
      ["clippy", "--locked", "--all-targets", "--manifest-path", manifest, "--", "-D", "warnings"],
    ]) {
      const result = spawnSync("cargo", args, {
        encoding: "utf8",
        timeout: Math.max(1_000, deadline - Date.now()),
      });
      assert.ifError(result.error);
      assert.equal(
        result.status,
        0,
        `cargo ${args.join(" ")}:\n${result.stdout}\n${result.stderr}`,
      );
    }
  },
);
