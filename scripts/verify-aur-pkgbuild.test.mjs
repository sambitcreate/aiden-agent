import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { chmod, lstat, mkdir, mkdtemp, readFile, readlink, rm, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import process from "node:process";
import test from "node:test";
import { URL } from "node:url";

import {
  DEFAULT_PKGBUILD_PATH,
  REQUIRED_ARCH_DEPENDS,
  REQUIRED_ARCH_OPTDEPENDS,
  verifyAurPkgbuild,
} from "./verify-aur-pkgbuild.mjs";
import { findSharedWritableEntries } from "./verify-linux-package.mjs";

const packageJson = JSON.parse(readFileSync(new URL("../package.json", import.meta.url), "utf8"));
const checkedInPkgbuild = readFileSync(DEFAULT_PKGBUILD_PATH, "utf8");
const repositoryLicense = readFileSync(new URL("../LICENSE", import.meta.url), "utf8");

function runOrThrow(command, args, options = {}) {
  const result = spawnSync(command, args, {
    encoding: "utf8",
    shell: false,
    ...options,
  });
  assert.ifError(result.error);
  assert.equal(
    result.status,
    0,
    `${command} ${args.join(" ")} failed (exit ${result.status}):\n${result.stdout}\n${result.stderr}`,
  );
  return result;
}

async function withMutatedPkgbuild(mutator, fn) {
  const dir = await mkdtemp(path.join(os.tmpdir(), "aiden-aur-pkgbuild-test-"));
  try {
    const file = path.join(dir, "PKGBUILD");
    await writeFile(file, mutator(checkedInPkgbuild), "utf8");
    await fn(file);
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
}

test("checked-in AUR aiden-agent-bin PKGBUILD passes syntax, version, and dependency verification", () => {
  const metadata = verifyAurPkgbuild();
  assert.equal(metadata.pkgname, "aiden-agent-bin");
  assert.equal(metadata.pkgver, packageJson.version);
  assert.deepEqual(metadata.arch, ["x86_64", "aarch64"]);
  for (const dep of REQUIRED_ARCH_DEPENDS) {
    assert.ok(metadata.depends.includes(dep), `expected depends to include ${dep}`);
  }
  const optNames = metadata.optdepends.map((entry) => entry.split(":")[0].trim());
  for (const dep of REQUIRED_ARCH_OPTDEPENDS) {
    assert.ok(optNames.includes(dep), `expected optdepends to include ${dep}`);
  }
});

test("PKGBUILD verifier rejects syntax errors, version drift, missing pacman override, missing helper removal, and missing dependencies", async () => {
  await withMutatedPkgbuild(
    (source) => `${source}\nif true; then\n`,
    async (file) => {
      assert.throws(() => verifyAurPkgbuild({ pkgbuildPath: file }), /syntax check/u);
    },
  );

  await withMutatedPkgbuild(
    (source) => source.replace(`pkgver=${packageJson.version}`, "pkgver=0.0.1"),
    async (file) => {
      assert.throws(
        () => verifyAurPkgbuild({ pkgbuildPath: file }),
        /does not match package\.json version/u,
      );
    },
  );

  await withMutatedPkgbuild(
    (source) => source.replace("printf 'pacman\\n'", "printf 'deb\\n'"),
    async (file) => {
      assert.throws(() => verifyAurPkgbuild({ pkgbuildPath: file }), /resources\/package-type/u);
    },
  );

  await withMutatedPkgbuild(
    (source) =>
      source.replace(
        'rm -f "${pkgdir}/opt/Aiden Agent/Helpers/aiden-package-install"',
        "# kept helper",
      ),
    async (file) => {
      assert.throws(() => verifyAurPkgbuild({ pkgbuildPath: file }), /aiden-package-install/u);
    },
  );

  await withMutatedPkgbuild(
    (source) => source.replace("  'bzip2'\n", ""),
    async (file) => {
      assert.throws(
        () => verifyAurPkgbuild({ pkgbuildPath: file }),
        /missing required Arch packages: bzip2/u,
      );
    },
  );

  await withMutatedPkgbuild(
    (source) => source.replace(/depends=\([\s\S]*?\)/u, "depends=()"),
    async (file) => {
      assert.throws(
        () => verifyAurPkgbuild({ pkgbuildPath: file }),
        /missing required Arch packages:/u,
      );
    },
  );

  await withMutatedPkgbuild(
    (source) => source.replace(/ {2}'vulkan-icd-loader:[^\n]*\n/u, ""),
    async (file) => {
      assert.throws(
        () => verifyAurPkgbuild({ pkgbuildPath: file }),
        /optdepends.*vulkan-icd-loader/u,
      );
    },
  );

  await withMutatedPkgbuild(
    (source) => source.replaceAll("-amd64-linux.deb", "-x86_64-linux.deb"),
    async (file) => {
      assert.throws(() => verifyAurPkgbuild({ pkgbuildPath: file }), /source_x86_64/u);
    },
  );

  await withMutatedPkgbuild(
    (source) =>
      source.replace(/^sha256sums=\('[0-9a-f]{64}'\)$/mu, `sha256sums=('${"b".repeat(64)}')`),
    async (file) => {
      assert.throws(() => verifyAurPkgbuild({ pkgbuildPath: file }), /repository LICENSE digest/u);
    },
  );

  await withMutatedPkgbuild(
    (source) =>
      source
        .replace(/^source=\(.*\)$/mu, "source=()")
        .replace(/^sha256sums=\(.*\)$/mu, "sha256sums=()"),
    async (file) => {
      assert.throws(() => verifyAurPkgbuild({ pkgbuildPath: file }), /Aiden's license/u);
    },
  );

  assert.throws(
    () => verifyAurPkgbuild({ requireChecksums: true }),
    /64-character lowercase SHA-256 hex digest/u,
  );

  const validHash = "a".repeat(64);
  await withMutatedPkgbuild(
    (source) =>
      source
        .replace("sha256sums_x86_64=('SKIP')", `sha256sums_x86_64=('${validHash}')`)
        .replace("sha256sums_aarch64=('SKIP')", `sha256sums_aarch64=('${validHash}')`),
    async (file) => {
      assert.doesNotThrow(() => verifyAurPkgbuild({ pkgbuildPath: file, requireChecksums: true }));
    },
  );
});

async function ensureBsdtarBinDir(tempRoot) {
  const probe = spawnSync("bsdtar", ["--version"], { encoding: "utf8", shell: false });
  if (!probe.error && probe.status === 0) {
    return null;
  }
  // Ubuntu runners without libarchive-tools still have GNU ar + tar; shim bsdtar
  // so the behavioral package() test runs everywhere without skipping.
  const shimDir = path.join(tempRoot, "shim-bin");
  await mkdir(shimDir, { recursive: true });
  const shimPath = path.join(shimDir, "bsdtar");
  await writeFile(
    shimPath,
    [
      "#!/usr/bin/env bash",
      "set -euo pipefail",
      'if [[ "$1" == "-xf" && "$3" == "-C" ]]; then',
      '  archive="$2"',
      '  dest="$4"',
      '  if [[ "$archive" == *.deb ]]; then',
      '    (cd "$dest" && ar x "$archive")',
      "  else",
      '    tar -xf "$archive" -C "$dest"',
      "  fi",
      "  exit 0",
      "fi",
      'echo "unsupported bsdtar shim args: $*" >&2',
      "exit 1",
    ].join("\n") + "\n",
    { mode: 0o755 },
  );
  return shimDir;
}

test("PKGBUILD package() unpacks a .deb into /opt/Aiden Agent, forces pacman package-type, removes aiden-package-install, and strips go-w", async () => {
  const tempRoot = await mkdtemp(path.join(os.tmpdir(), "aiden-aur-package-fn-"));
  try {
    const shimDir = await ensureBsdtarBinDir(tempRoot);
    const debPayloadRoot = path.join(tempRoot, "deb-payload");
    const appDir = path.join(debPayloadRoot, "opt", "Aiden Agent");
    await mkdir(path.join(appDir, "resources"), { recursive: true });
    await mkdir(path.join(appDir, "Helpers"), { recursive: true });
    await mkdir(path.join(debPayloadRoot, "usr", "share", "applications"), { recursive: true });
    await mkdir(path.join(debPayloadRoot, "usr", "share", "icons", "hicolor", "512x512", "apps"), {
      recursive: true,
    });

    await writeFile(path.join(appDir, "aiden-agent"), "#!/bin/sh\necho aiden\n", { mode: 0o777 });
    await writeFile(path.join(appDir, "chrome-sandbox"), "sandbox", { mode: 0o4755 });
    await writeFile(path.join(appDir, "LICENSE.electron.txt"), "Electron notice\n", {
      mode: 0o666,
    });
    await writeFile(path.join(appDir, "resources", "package-type"), "deb\n", { mode: 0o666 });
    await writeFile(path.join(appDir, "Helpers", "aiden-package-install"), "#!/bin/sh\nexit 0\n", {
      mode: 0o755,
    });
    await writeFile(path.join(appDir, "Helpers", "aiden-global-shortcuts-portal"), "elf", {
      mode: 0o777,
    });
    await writeFile(
      path.join(
        debPayloadRoot,
        "usr",
        "share",
        "applications",
        "com.sambitcreate.aiden-agent.desktop",
      ),
      "[Desktop Entry]\nName=Aiden Agent\nStartupWMClass=com.sambitcreate.aiden-agent\n",
      { mode: 0o666 },
    );
    await writeFile(
      path.join(
        debPayloadRoot,
        "usr",
        "share",
        "icons",
        "hicolor",
        "512x512",
        "apps",
        "aiden-agent.png",
      ),
      "png",
      { mode: 0o666 },
    );
    // Explicitly chmod because process umask masks writeFile modes.
    await chmod(path.join(appDir, "aiden-agent"), 0o777);
    await chmod(path.join(appDir, "chrome-sandbox"), 0o4755);
    await chmod(path.join(appDir, "resources", "package-type"), 0o666);

    const debBuildDir = path.join(tempRoot, "deb-build");
    await mkdir(debBuildDir, { recursive: true });
    await writeFile(path.join(debBuildDir, "debian-binary"), "2.0\n", "utf8");
    const dataTar = path.join(debBuildDir, "data.tar.gz");
    runOrThrow("tar", ["-czf", dataTar, "-C", debPayloadRoot, "opt", "usr"]);

    const srcdir = path.join(tempRoot, "src");
    const pkgdir = path.join(tempRoot, "pkg");
    await mkdir(srcdir, { recursive: true });
    await mkdir(pkgdir, { recursive: true });
    const debName = `Aiden-Agent-${packageJson.version}-amd64-linux.deb`;
    const debPath = path.join(srcdir, debName);
    await writeFile(path.join(srcdir, `LICENSE-${packageJson.version}`), repositoryLicense);
    runOrThrow("ar", ["rcS", debPath, path.join(debBuildDir, "debian-binary"), dataTar]);

    const envPath = shimDir
      ? `${shimDir}:${process.env.PATH ?? "/usr/bin:/bin"}`
      : (process.env.PATH ?? "/usr/bin:/bin");
    runOrThrow(
      "bash",
      [
        "-euo",
        "pipefail",
        "-c",
        'source "$1"; CARCH="x86_64" srcdir="$2" pkgdir="$3" package',
        "--",
        DEFAULT_PKGBUILD_PATH,
        srcdir,
        pkgdir,
      ],
      { env: { ...process.env, PATH: envPath } },
    );

    const installedApp = path.join(pkgdir, "opt", "Aiden Agent");
    assert.equal(
      await readFile(path.join(installedApp, "resources", "package-type"), "utf8"),
      "pacman\n",
    );
    await assert.rejects(lstat(path.join(installedApp, "Helpers", "aiden-package-install")), {
      code: "ENOENT",
    });
    assert.equal(
      await readlink(path.join(pkgdir, "usr", "bin", "aiden-agent")),
      "/opt/Aiden Agent/aiden-agent",
    );
    assert.deepEqual(await findSharedWritableEntries(installedApp), []);

    const sandboxStat = await lstat(path.join(installedApp, "chrome-sandbox"));
    assert.equal(sandboxStat.mode & 0o7777, 0o755);

    const desktopStat = await lstat(
      path.join(pkgdir, "usr", "share", "applications", "com.sambitcreate.aiden-agent.desktop"),
    );
    assert.equal(desktopStat.mode & 0o777, 0o644);

    const iconStat = await lstat(
      path.join(pkgdir, "usr", "share", "icons", "hicolor", "512x512", "apps", "aiden-agent.png"),
    );
    assert.equal(iconStat.mode & 0o022, 0);

    const licenseDir = path.join(pkgdir, "usr", "share", "licenses", "aiden-agent-bin");
    assert.equal(await readFile(path.join(licenseDir, "LICENSE"), "utf8"), repositoryLicense);
    assert.equal(
      await readFile(path.join(licenseDir, "LICENSE.electron.txt"), "utf8"),
      "Electron notice\n",
    );
  } finally {
    await rm(tempRoot, { recursive: true, force: true });
  }
});
