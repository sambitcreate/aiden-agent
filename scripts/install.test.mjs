import assert from "node:assert/strict";
import { Buffer } from "node:buffer";
import { execFile } from "node:child_process";
import { createHash } from "node:crypto";
import {
  chmod,
  lstat,
  mkdir,
  mkdtemp,
  readFile,
  readlink,
  symlink,
  writeFile,
} from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import process from "node:process";
import { fileURLToPath, URL } from "node:url";
import { promisify } from "node:util";
import test from "node:test";

const execFileAsync = promisify(execFile);
const installer = fileURLToPath(new URL("../install.sh", import.meta.url));
const shell = "/bin/sh";

async function installerFunctionHarness(body) {
  const root = await mkdtemp(path.join(os.tmpdir(), "aiden-install-functions-"));
  const source = await readFile(installer, "utf8");
  const end = source.indexOf('\nwhile [ "$#" -gt 0 ]');
  assert.notEqual(end, -1);
  const harness = path.join(root, "harness.sh");
  await writeFile(harness, `${source.slice(0, end)}\n${body}\n`);
  return { harness, root };
}

async function plan({ system, machine, format = "auto", translated = "0", user = false }) {
  const root = await mkdtemp(path.join(os.tmpdir(), "aiden-install-plan-"));
  const uname = path.join(root, "uname");
  const curl = path.join(root, "curl");
  const sysctl = path.join(root, "sysctl");
  await Promise.all([
    writeFile(
      uname,
      `#!/bin/sh\n[ "$1" = "-s" ] && printf '%s\\n' '${system}' || printf '%s\\n' '${machine}'\n`,
    ),
    writeFile(curl, "#!/bin/sh\nexit 99\n"),
    writeFile(sysctl, `#!/bin/sh\nprintf '%s\\n' '${translated}'\n`),
  ]);
  await Promise.all([chmod(uname, 0o755), chmod(curl, 0o755), chmod(sysctl, 0o755)]);
  const args = [installer, "--plan", "--version", "1.2.3", "--format", format];
  if (user) args.push("--user");
  const { stdout } = await execFileAsync(shell, args, {
    env: { ...process.env, PATH: `${root}:${process.env.PATH ?? ""}` },
  });
  return Object.fromEntries(
    stdout
      .trim()
      .split("\n")
      .map((line) => line.split("=", 2)),
  );
}

test("selects exact package architecture aliases", async () => {
  assert.equal(
    (await plan({ system: "Linux", machine: "x86_64", format: "deb" })).asset,
    "Aiden-Agent-1.2.3-amd64-linux.deb",
  );
  assert.equal(
    (await plan({ system: "Linux", machine: "aarch64", format: "rpm" })).asset,
    "Aiden-Agent-1.2.3-aarch64-linux.rpm",
  );
  assert.equal(
    (await plan({ system: "Linux", machine: "x86_64", format: "appimage" })).asset,
    "Aiden-Agent-1.2.3-x86_64-linux.AppImage",
  );
  assert.equal(
    (await plan({ system: "Linux", machine: "arm64", format: "deb", user: true })).asset,
    "Aiden-Agent-1.2.3-arm64-linux.AppImage",
  );
});

test("selects Mac DMGs and recognizes Rosetta", async () => {
  assert.equal(
    (await plan({ system: "Darwin", machine: "arm64" })).asset,
    "Aiden-Agent-Beta-1.2.3-arm64.dmg",
  );
  assert.equal(
    (await plan({ system: "Darwin", machine: "x86_64", translated: "0" })).asset,
    "Aiden-Agent-Beta-1.2.3-x64.dmg",
  );
  assert.equal(
    (await plan({ system: "Darwin", machine: "x86_64", translated: "1" })).asset,
    "Aiden-Agent-Beta-1.2.3-arm64.dmg",
  );
});

test("rejects unsupported options, versions, systems, architectures, and formats", async () => {
  const cases = [
    ["--unknown"],
    ["--plan", "--version", "../latest"],
    ["--plan", "--version", "1.2.3", "--format", "pkg"],
  ];
  for (const args of cases) {
    await assert.rejects(execFileAsync(shell, [installer, ...args]), /Aiden installer:/u);
  }
  const root = await mkdtemp(path.join(os.tmpdir(), "aiden-install-reject-"));
  await writeFile(
    path.join(root, "uname"),
    '#!/bin/sh\n[ "$1" = -s ] && echo FreeBSD || echo sparc\n',
  );
  await writeFile(path.join(root, "curl"), "#!/bin/sh\nexit 99\n");
  await Promise.all([
    chmod(path.join(root, "uname"), 0o755),
    chmod(path.join(root, "curl"), 0o755),
  ]);
  await assert.rejects(
    execFileAsync(shell, [installer, "--plan", "--version", "1.2.3"], {
      env: { ...process.env, PATH: `${root}:${process.env.PATH ?? ""}` },
    }),
    /unsupported operating system/u,
  );
});

async function downloadFixture({
  system = "Linux",
  machine = system === "Darwin" ? "arm64" : "x86_64",
  version = "1.2.3",
  latestVersion = version,
  asset = system === "Darwin"
    ? `Aiden-Agent-Beta-${version}-arm64.dmg`
    : `Aiden-Agent-${version}-amd64-linux.deb`,
  checksum = "valid",
  checksumsContent = undefined,
  attestedCommit = "0123456789abcdef0123456789abcdef01234567",
  attestChecksums = true,
  attestPackage = true,
  includeGh = true,
  ghVersion = "2.68.0",
  payloadContent = "verified package fixture",
} = {}) {
  const root = await mkdtemp(path.join(os.tmpdir(), "aiden-install-download-"));
  const bin = path.join(root, "bin");
  const output = path.join(root, "output");
  const home = path.join(root, "home");
  await Promise.all([mkdir(bin), mkdir(output), mkdir(home)]);
  const payload = Buffer.isBuffer(payloadContent) ? payloadContent : Buffer.from(payloadContent);
  const digest = createHash("sha256").update(payload).digest("hex");
  const validChecksums = `${digest}  ${asset}\n`;
  const writtenChecksums =
    checksumsContent ?? `${checksum === "valid" ? digest : "0".repeat(64)}  ${asset}\n`;
  const attestedChecksumsDigest = attestChecksums
    ? createHash("sha256").update(validChecksums).digest("hex")
    : "f".repeat(64);
  const attestedPackageDigest = attestPackage ? digest : "e".repeat(64);
  const packagePath = path.join(root, asset);
  const checksumPath = path.join(root, "SHA256SUMS");
  const ghLog = path.join(root, "gh.log");
  const eventsLog = path.join(root, "events.log");
  const requiredTools = [
    "awk",
    "cat",
    "chmod",
    "cp",
    "grep",
    "mkdir",
    "mktemp",
    "rm",
    "rmdir",
    "sed",
  ];
  await Promise.all([
    writeFile(packagePath, payload),
    writeFile(checksumPath, writtenChecksums),
    writeFile(
      path.join(bin, "uname"),
      `#!/bin/sh\n[ "$1" = -s ] && echo ${system} || echo ${machine}\n`,
    ),
    writeFile(path.join(bin, "mv"), '#!/bin/sh\n[ "$1" = -fT ] && shift\nexec /bin/mv -f "$@"\n'),
    writeFile(
      path.join(bin, "ln"),
      '#!/bin/sh\n[ "$1" = -sfnT ] && shift\nexec /bin/ln -sfn "$@"\n',
    ),
    writeFile(
      path.join(bin, "curl"),
      String.raw`#!/bin/sh
output=""
url=""
while [ "$#" -gt 0 ]; do
  case "$1" in
    --output) output=$2; shift 2 ;;
    http*) url=$1; shift ;;
    *) shift ;;
  esac
done
case "$url" in
  */releases/latest)
    printf 'https://github.com/sambitcreate/aiden-agent/releases/tag/v%s' "$FIXTURE_LATEST_VERSION"
    ;;
  */SHA256SUMS) cp "$FIXTURE_CHECKSUMS" "$output" ;;
  *) cp "$FIXTURE_PACKAGE" "$output" ;;
esac
`,
    ),
  ]);
  if (includeGh) {
    await writeFile(
      path.join(bin, "gh"),
      String.raw`#!/bin/sh
printf '%s\n' "$*" >> "$FIXTURE_GH_LOG"
if [ "$1" = --version ]; then
  printf 'gh version %s (fixture)\n' "$FIXTURE_GH_VERSION"
  exit 0
fi
if [ "$1" = api ]; then
  printf '%s\n' "$FIXTURE_RELEASE_COMMIT"
  exit 0
fi
if [ "$FIXTURE_GH_VERSION" = 2.46.0 ]; then
  printf 'unknown command "%s" for "gh"\n' "$1" >&2
  exit 1
fi
case " $* " in
  *" --help "*) printf '%s\n' '--cert-identity --signer-digest --source-digest --source-ref'; exit 0 ;;
esac
# Real gh rejects these identity flags when they are combined.
identities=0
source_digest=""
signer_digest=""
subject="$3"
while [ "$#" -gt 0 ]; do
  case "$1" in
    --cert-identity|--cert-identity-regex|--signer-repo|--signer-workflow)
      identities=$((identities + 1))
      shift
      ;;
    --source-digest)
      source_digest=$2
      shift 2
      ;;
    --signer-digest)
      signer_digest=$2
      shift 2
      ;;
    *)
      shift
      ;;
  esac
done
[ "$identities" -le 1 ] || exit 1
[ -f "$subject" ] || exit 1
if command -v sha256sum >/dev/null 2>&1; then
  subject_digest=$(sha256sum "$subject" | awk '{print $1}')
else
  subject_digest=$(shasum -a 256 "$subject" | awk '{print $1}')
fi
printf 'gh:attest:%s\n' "$(basename "$subject")" >> "$FIXTURE_EVENTS_LOG"
[ "$source_digest" = "$FIXTURE_ATTESTED_COMMIT" ] || exit 1
[ "$signer_digest" = "$FIXTURE_ATTESTED_COMMIT" ] || exit 1
if [ "$subject_digest" != "$FIXTURE_ATTESTED_CHECKSUMS_DIGEST" ] && [ "$subject_digest" != "$FIXTURE_ATTESTED_PACKAGE_DIGEST" ]; then
  exit 1
fi
`,
    );
  }
  for (const name of requiredTools) {
    const { stdout } = await execFileAsync(shell, ["-c", 'command -v "$1"', "sh", name]);
    await symlink(stdout.trim(), path.join(bin, name));
  }
  const { stdout: basenameTarget } = await execFileAsync(shell, ["-c", "command -v basename"]);
  await symlink(basenameTarget.trim(), path.join(bin, "basename"));
  let checksumTool;
  for (const name of ["sha256sum", "shasum"]) {
    try {
      const { stdout } = await execFileAsync(shell, ["-c", 'command -v "$1"', "sh", name]);
      checksumTool = { name, target: stdout.trim() };
      break;
    } catch {
      // Try the installer's native macOS fallback.
    }
  }
  assert.ok(checksumTool, "sha256sum or shasum is required by the fixture");
  await symlink(checksumTool.target, path.join(bin, checksumTool.name));
  const executables = ["uname", "curl", "mv", "ln", ...(includeGh ? ["gh"] : [])];
  await Promise.all(executables.map((name) => chmod(path.join(bin, name), 0o755)));
  return {
    root,
    bin,
    asset,
    digest,
    output,
    ghLog,
    eventsLog,
    env: {
      ...process.env,
      HOME: home,
      PATH: bin,
      XDG_DATA_HOME: undefined,
      FIXTURE_VERSION: version,
      FIXTURE_LATEST_VERSION: latestVersion,
      FIXTURE_PACKAGE: packagePath,
      FIXTURE_CHECKSUMS: checksumPath,
      FIXTURE_GH_LOG: ghLog,
      FIXTURE_EVENTS_LOG: eventsLog,
      FIXTURE_GH_VERSION: ghVersion,
      FIXTURE_RELEASE_COMMIT: "0123456789abcdef0123456789abcdef01234567",
      FIXTURE_ATTESTED_COMMIT: attestedCommit,
      FIXTURE_ATTESTED_CHECKSUMS_DIGEST: attestedChecksumsDigest,
      FIXTURE_ATTESTED_PACKAGE_DIGEST: attestedPackageDigest,
    },
  };
}

async function linuxDownloadFixture(options = {}) {
  return downloadFixture({ system: "Linux", ...options });
}

async function macosInstallerHarness(fixtureOptions = {}) {
  const fixture = await downloadFixture({ system: "Darwin", ...fixtureOptions });
  const usrBin = path.join(fixture.root, "usr/bin");
  const usrSbin = path.join(fixture.root, "usr/sbin");
  const usrLibexec = path.join(fixture.root, "usr/libexec");
  await Promise.all([
    mkdir(usrBin, { recursive: true }),
    mkdir(usrSbin, { recursive: true }),
    mkdir(usrLibexec, { recursive: true }),
  ]);

  const diskutilScript = String.raw`#!/bin/sh
printf 'diskutil:attach\n' >> "$FIXTURE_EVENTS_LOG"
mountpoint=""
while [ "$#" -gt 0 ]; do
  case "$1" in
    --mountPoint) mountpoint=$2; shift 2 ;;
    *) shift ;;
  esac
done
mkdir -p "$mountpoint/Aiden Agent.app/Contents/MacOS"
printf 'plist' > "$mountpoint/Aiden Agent.app/Contents/Info.plist"
printf 'macho' > "$mountpoint/Aiden Agent.app/Contents/MacOS/Aiden Agent"
`;
  const codesignScript = String.raw`#!/bin/sh
if [ "$1" = "--verify" ]; then
  printf 'codesign:verify\n' >> "$FIXTURE_EVENTS_LOG"
  exit 0
fi
printf 'codesign:team\n' >> "$FIXTURE_EVENTS_LOG"
printf 'TeamIdentifier=5WP229CBB8\n' >&2
`;
  const spctlScript = String.raw`#!/bin/sh
printf 'spctl:assess\n' >> "$FIXTURE_EVENTS_LOG"
`;
  const plistBuddyScript = String.raw`#!/bin/sh
case "$2" in
  *CFBundleIdentifier*) printf 'com.sambitcreate.aiden-agent\n' ;;
  *CFBundleShortVersionString*) printf '%s\n' "$FIXTURE_VERSION" ;;
esac
`;
  const lipoScript = String.raw`#!/bin/sh
printf 'arm64\n'
`;
  const hdiutilScript = String.raw`#!/bin/sh
printf 'hdiutil:detach\n' >> "$FIXTURE_EVENTS_LOG"
`;

  const toolEntries = [
    [path.join(usrSbin, "diskutil"), diskutilScript, "diskutil"],
    [path.join(usrBin, "codesign"), codesignScript, "codesign"],
    [path.join(usrSbin, "spctl"), spctlScript, "spctl"],
    [path.join(usrLibexec, "PlistBuddy"), plistBuddyScript, null],
    [path.join(usrBin, "lipo"), lipoScript, null],
    [path.join(usrBin, "hdiutil"), hdiutilScript, "hdiutil"],
  ];
  for (const [toolPath, content, binLink] of toolEntries) {
    await writeFile(toolPath, content);
    await chmod(toolPath, 0o755);
    if (binLink) {
      await symlink(toolPath, path.join(fixture.bin, binLink));
    }
  }

  const source = await readFile(installer, "utf8");
  const harnessPath = path.join(fixture.root, "install-macos-harness.sh");
  await writeFile(
    harnessPath,
    source
      .replaceAll("/usr/bin/codesign", path.join(usrBin, "codesign"))
      .replaceAll("/usr/sbin/spctl", path.join(usrSbin, "spctl"))
      .replaceAll("/usr/libexec/PlistBuddy", path.join(usrLibexec, "PlistBuddy"))
      .replaceAll("/usr/bin/lipo", path.join(usrBin, "lipo"))
      .replaceAll("/usr/sbin/diskutil", path.join(usrSbin, "diskutil"))
      .replaceAll("/usr/bin/hdiutil", path.join(usrBin, "hdiutil")),
  );
  await chmod(harnessPath, 0o755);
  return { ...fixture, harnessPath };
}

test("downloads one fixed Linux asset and requires its pinned release attestation", async () => {
  const fixture = await linuxDownloadFixture();
  await execFileAsync(
    shell,
    [installer, "--version", "1.2.3", "--format", "deb", "--download-only", fixture.output],
    { env: fixture.env },
  );
  assert.equal(
    await readFile(path.join(fixture.output, fixture.asset), "utf8"),
    "verified package fixture",
  );
  const ghLog = await readFile(fixture.ghLog, "utf8");
  assert.match(ghLog, /releases\/tags\/v1\.2\.3 --jq \.target_commitish/u);
  assert.match(
    ghLog,
    /attestation verify .*\/SHA256SUMS .* --source-digest 0123456789abcdef0123456789abcdef01234567/u,
  );
  assert.match(
    ghLog,
    /attestation verify .*\/Aiden-Agent-1\.2\.3-amd64-linux\.deb .* --source-digest 0123456789abcdef0123456789abcdef01234567/u,
  );
  assert.match(ghLog, /--signer-digest 0123456789abcdef0123456789abcdef01234567/u);
});

test("verifies SHA256SUMS and DMG provenance on Darwin before mounting and running codesign/spctl", async () => {
  const commit = "fedcba9876543210fedcba9876543210fedcba98";
  const fixture = await macosInstallerHarness({ attestedCommit: commit });
  await execFileAsync(
    shell,
    [
      fixture.harnessPath,
      "--version",
      "1.2.3",
      "--expected-commit",
      commit,
      "--download-only",
      fixture.output,
    ],
    { env: fixture.env },
  );
  assert.equal(
    await readFile(path.join(fixture.output, fixture.asset), "utf8"),
    "verified package fixture",
  );
  const events = (await readFile(fixture.eventsLog, "utf8")).trim().split("\n");
  assert.deepEqual(events, [
    "gh:attest:SHA256SUMS",
    "gh:attest:Aiden-Agent-Beta-1.2.3-arm64.dmg",
    "diskutil:attach",
    "codesign:verify",
    "spctl:assess",
    "codesign:team",
    "hdiutil:detach",
  ]);
});

test("rejects missing gh, outdated gh, tampered SHA256SUMS, and mismatched --expected-commit on Darwin and Linux before mounting any DMG", async () => {
  for (const system of ["Linux", "Darwin"]) {
    const formatArgs = system === "Darwin" ? [] : ["--format", "deb"];
    const installHint = system === "Darwin" ? /brew install gh/u : /install_linux\.md/u;
    const upgradeHint = system === "Darwin" ? /brew upgrade gh/u : /install_linux\.md/u;

    const badChecksum = await (system === "Darwin"
      ? macosInstallerHarness({ checksum: "bad" })
      : linuxDownloadFixture({ checksum: "bad" }));
    const badChecksumScript = system === "Darwin" ? badChecksum.harnessPath : installer;
    await assert.rejects(
      execFileAsync(
        shell,
        [
          badChecksumScript,
          "--version",
          "1.2.3",
          ...formatArgs,
          "--download-only",
          badChecksum.output,
        ],
        { env: badChecksum.env },
      ),
      /checksum verification failed/u,
    );
    await assert.rejects(lstat(badChecksum.eventsLog));

    const tamperedManifest = await (system === "Darwin"
      ? macosInstallerHarness({ attestChecksums: false })
      : linuxDownloadFixture({ attestChecksums: false }));
    const tamperedScript = system === "Darwin" ? tamperedManifest.harnessPath : installer;
    await assert.rejects(
      execFileAsync(
        shell,
        [
          tamperedScript,
          "--version",
          "1.2.3",
          ...formatArgs,
          "--download-only",
          tamperedManifest.output,
        ],
        { env: tamperedManifest.env },
      ),
      /release provenance verification failed for SHA256SUMS/u,
    );
    const tamperedEvents = await readFile(tamperedManifest.eventsLog, "utf8");
    assert.doesNotMatch(tamperedEvents, /diskutil/u);

    const noGh = await (system === "Darwin"
      ? macosInstallerHarness({ includeGh: false })
      : linuxDownloadFixture({ includeGh: false }));
    await assert.rejects(
      execFileAsync(
        shell,
        [installer, "--version", "1.2.3", ...formatArgs, "--download-only", noGh.output],
        { env: noGh.env },
      ),
      installHint,
    );
    await assert.rejects(lstat(noGh.eventsLog));

    const outdatedGh = await (system === "Darwin"
      ? macosInstallerHarness({ ghVersion: "2.46.0" })
      : linuxDownloadFixture({ ghVersion: "2.46.0" }));
    await assert.rejects(
      execFileAsync(
        shell,
        [installer, "--version", "1.2.3", ...formatArgs, "--download-only", outdatedGh.output],
        { env: outdatedGh.env },
      ),
      upgradeHint,
    );
    await assert.rejects(lstat(outdatedGh.eventsLog));

    const wrongCommit = await (system === "Darwin"
      ? macosInstallerHarness()
      : linuxDownloadFixture());
    const wrongCommitScript = system === "Darwin" ? wrongCommit.harnessPath : installer;
    await assert.rejects(
      execFileAsync(
        shell,
        [
          wrongCommitScript,
          "--version",
          "1.2.3",
          ...formatArgs,
          "--expected-commit",
          "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
          "--download-only",
          wrongCommit.output,
        ],
        { env: wrongCommit.env },
      ),
      /release provenance verification failed for SHA256SUMS/u,
    );
    const wrongCommitEvents = await readFile(wrongCommit.eventsLog, "utf8");
    assert.doesNotMatch(wrongCommitEvents, /diskutil/u);
    await assert.rejects(lstat(path.join(wrongCommit.output, wrongCommit.asset)));
  }

  const helpOutput = (await execFileAsync(shell, [installer, "--help"])).stdout;
  assert.match(helpOutput, /--expected-commit SHA\s+Require this reviewed release commit\./u);
  assert.doesNotMatch(helpOutput, /Require this reviewed release commit on Linux/u);
});

test("keeps pre-provenance macOS releases (<= v0.70.0) usable while failing closed on bad checksums and --expected-commit", async () => {
  // Default `latest` resolving to v0.70.0 without gh or attestations (live rollout state).
  const latestLegacy = await macosInstallerHarness({
    version: "0.70.0",
    latestVersion: "0.70.0",
    includeGh: false,
    attestChecksums: false,
    attestPackage: false,
  });
  const latestResult = await execFileAsync(
    shell,
    [latestLegacy.harnessPath, "--download-only", latestLegacy.output],
    { env: latestLegacy.env },
  );
  assert.match(
    latestResult.stdout,
    /Release v0\.70\.0 predates macOS SLSA provenance \(enforced after v0\.70\.0\)/u,
  );
  assert.equal(
    await readFile(path.join(latestLegacy.output, latestLegacy.asset), "utf8"),
    "verified package fixture",
  );
  assert.deepEqual((await readFile(latestLegacy.eventsLog, "utf8")).trim().split("\n"), [
    "diskutil:attach",
    "codesign:verify",
    "spctl:assess",
    "codesign:team",
    "hdiutil:detach",
  ]);

  // Explicit historical --version works without gh and verifies checksum + Apple codesign/Gatekeeper.
  const explicitOlder = await macosInstallerHarness({
    version: "0.69.0",
    includeGh: false,
    attestChecksums: false,
    attestPackage: false,
  });
  await execFileAsync(
    shell,
    [explicitOlder.harnessPath, "--version", "0.69.0", "--download-only", explicitOlder.output],
    { env: explicitOlder.env },
  );
  assert.equal(
    await readFile(path.join(explicitOlder.output, explicitOlder.asset), "utf8"),
    "verified package fixture",
  );

  // Bad checksum on pre-provenance macOS release still fails closed before mounting.
  const badLegacyChecksum = await macosInstallerHarness({
    version: "0.70.0",
    checksum: "bad",
    includeGh: false,
  });
  await assert.rejects(
    execFileAsync(
      shell,
      [
        badLegacyChecksum.harnessPath,
        "--version",
        "0.70.0",
        "--download-only",
        badLegacyChecksum.output,
      ],
      { env: badLegacyChecksum.env },
    ),
    /checksum verification failed/u,
  );
  await assert.rejects(lstat(badLegacyChecksum.eventsLog));

  // Passing --expected-commit (or AIDEN_EXPECTED_COMMIT) for a pre-provenance macOS release fails closed.
  const pinnedLegacy = await macosInstallerHarness({ version: "0.70.0", includeGh: true });
  await assert.rejects(
    execFileAsync(
      shell,
      [
        pinnedLegacy.harnessPath,
        "--version",
        "0.70.0",
        "--expected-commit",
        "0123456789abcdef0123456789abcdef01234567",
        "--download-only",
        pinnedLegacy.output,
      ],
      { env: pinnedLegacy.env },
    ),
    /macOS release v0\.70\.0 predates SLSA provenance .* cannot verify --expected-commit/u,
  );
  await assert.rejects(lstat(pinnedLegacy.eventsLog));
  await assert.rejects(lstat(path.join(pinnedLegacy.output, pinnedLegacy.asset)));
});

test("enforces full SLSA provenance strictly after v0.70.0 on macOS and Linux, while keeping v0.70.0 Linux package verification working", async () => {
  // Boundary versions strictly after 0.70.0 fail closed on macOS when attestations are missing.
  for (const version of ["0.70.1", "0.71.0"]) {
    const missingDmgAttestation = await macosInstallerHarness({
      version,
      attestChecksums: true,
      attestPackage: false,
    });
    await assert.rejects(
      execFileAsync(
        shell,
        [
          missingDmgAttestation.harnessPath,
          "--version",
          version,
          "--download-only",
          missingDmgAttestation.output,
        ],
        { env: missingDmgAttestation.env },
      ),
      new RegExp(
        `release provenance verification failed for Aiden-Agent-Beta-${version.replaceAll(".", "\\.")}-arm64\\.dmg`,
        "u",
      ),
    );
    const events = (await readFile(missingDmgAttestation.eventsLog, "utf8")).trim().split("\n");
    assert.deepEqual(events, [
      "gh:attest:SHA256SUMS",
      `gh:attest:Aiden-Agent-Beta-${version}-arm64.dmg`,
    ]);
  }

  // Default `latest` resolving to v0.71.0 on macOS requires gh and verifies both subjects before mounting.
  const latestAttested = await macosInstallerHarness({
    version: "0.71.0",
    latestVersion: "0.71.0",
    includeGh: false,
  });
  await assert.rejects(
    execFileAsync(shell, [latestAttested.harnessPath, "--download-only", latestAttested.output], {
      env: latestAttested.env,
    }),
    /brew install gh/u,
  );
  await assert.rejects(lstat(latestAttested.eventsLog));

  // Linux on v0.70.0 (live latest during rollout) skips unattested SHA256SUMS but still enforces package provenance.
  const linuxLegacy = await linuxDownloadFixture({
    version: "0.70.0",
    latestVersion: "0.70.0",
    attestChecksums: false,
    attestPackage: true,
  });
  await execFileAsync(
    shell,
    [installer, "--format", "deb", "--download-only", linuxLegacy.output],
    { env: linuxLegacy.env },
  );
  assert.deepEqual((await readFile(linuxLegacy.eventsLog, "utf8")).trim().split("\n"), [
    "gh:attest:Aiden-Agent-0.70.0-amd64-linux.deb",
  ]);

  const linuxLegacyTamperedPkg = await linuxDownloadFixture({
    version: "0.70.0",
    attestChecksums: false,
    attestPackage: false,
  });
  await assert.rejects(
    execFileAsync(
      shell,
      [
        installer,
        "--version",
        "0.70.0",
        "--format",
        "deb",
        "--download-only",
        linuxLegacyTamperedPkg.output,
      ],
      { env: linuxLegacyTamperedPkg.env },
    ),
    /release provenance verification failed for Aiden-Agent-0\.70\.0-amd64-linux\.deb/u,
  );

  // Linux after v0.70.0 (0.70.1+) enforces SHA256SUMS attestation as well as package attestation.
  const linuxNextUnattestedManifest = await linuxDownloadFixture({
    version: "0.70.1",
    attestChecksums: false,
    attestPackage: true,
  });
  await assert.rejects(
    execFileAsync(
      shell,
      [
        installer,
        "--version",
        "0.70.1",
        "--format",
        "deb",
        "--download-only",
        linuxNextUnattestedManifest.output,
      ],
      { env: linuxNextUnattestedManifest.env },
    ),
    /release provenance verification failed for SHA256SUMS/u,
  );
});

test("release_requires_full_provenance classifies versions across the v0.70.0 cutoff without octal bugs", async () => {
  const { harness } = await installerFunctionHarness(String.raw`
for v in 0.41.0 0.08.0 0.69.9 0.70.0 0.070.0 0.70.0-rc.1 0.70.1 0.70.1-rc.1 0.71.0 0.100.0 1.0.0; do
  if release_requires_full_provenance "$v"; then
    printf '%s=true\n' "$v"
  else
    printf '%s=false\n' "$v"
  fi
done
`);
  const { stdout } = await execFileAsync(shell, [harness]);
  assert.deepEqual(
    Object.fromEntries(
      stdout
        .trim()
        .split("\n")
        .map((line) => line.split("=", 2)),
    ),
    {
      "0.41.0": "false",
      "0.08.0": "false",
      "0.69.9": "false",
      "0.70.0": "false",
      "0.070.0": "false",
      "0.70.0-rc.1": "false",
      "0.70.1": "true",
      "0.70.1-rc.1": "true",
      "0.71.0": "true",
      "0.100.0": "true",
      "1.0.0": "true",
    },
  );
});

test("rejects a bad checksum and the absence of GitHub provenance verification", async () => {
  const badChecksum = await linuxDownloadFixture({ checksum: "bad" });
  await assert.rejects(
    execFileAsync(
      shell,
      [installer, "--version", "1.2.3", "--format", "deb", "--download-only", badChecksum.output],
      { env: badChecksum.env },
    ),
    /checksum verification failed/u,
  );

  const noGh = await linuxDownloadFixture({ includeGh: false });
  await assert.rejects(
    execFileAsync(
      shell,
      [installer, "--version", "1.2.3", "--format", "deb", "--download-only", noGh.output],
      { env: noGh.env },
    ),
    /GitHub CLI is required/u,
  );

  const outdatedGh = await linuxDownloadFixture({ ghVersion: "2.46.0" });
  await assert.rejects(
    execFileAsync(
      shell,
      [installer, "--version", "1.2.3", "--format", "deb", "--download-only", outdatedGh.output],
      { env: outdatedGh.env },
    ),
    /installed GitHub CLI \(gh version 2\.46\.0 \(fixture\)\) is too old/u,
  );
  await assert.rejects(lstat(path.join(outdatedGh.output, outdatedGh.asset)));
});

test("AppImage install uses private staging and produces one regular payload plus launcher", async () => {
  const asset = "Aiden-Agent-1.2.3-x86_64-linux.AppImage";
  const fixture = await linuxDownloadFixture({ asset });
  await execFileAsync(shell, [installer, "--version", "1.2.3", "--format", "appimage"], {
    env: fixture.env,
  });
  const installed = path.join(fixture.env.HOME, ".local/share/aiden-agent/Aiden-Agent.AppImage");
  const launcher = path.join(fixture.env.HOME, ".local/bin/aiden-agent");
  assert.equal((await lstat(installed)).isFile(), true);
  assert.equal(await readFile(installed, "utf8"), "verified package fixture");
  assert.equal((await lstat(launcher)).isSymbolicLink(), true);
  assert.equal(await readlink(launcher), installed);
});

test("AppImage install rejects symlink and directory destinations without changing them", async () => {
  const asset = "Aiden-Agent-1.2.3-x86_64-linux.AppImage";
  const linked = await linuxDownloadFixture({ asset });
  const linkedDir = path.join(linked.env.HOME, ".local/share/aiden-agent");
  const unrelated = path.join(linked.env.HOME, "unrelated");
  await mkdir(linkedDir, { recursive: true });
  await writeFile(unrelated, "keep");
  await symlink(unrelated, path.join(linkedDir, "Aiden-Agent.AppImage"));
  await assert.rejects(
    execFileAsync(shell, [installer, "--version", "1.2.3", "--format", "appimage"], {
      env: linked.env,
    }),
    /destination is not a regular file/u,
  );
  assert.equal(await readFile(unrelated, "utf8"), "keep");

  const directory = await linuxDownloadFixture({ asset });
  const destination = path.join(
    directory.env.HOME,
    ".local/share/aiden-agent/Aiden-Agent.AppImage",
  );
  await mkdir(destination, { recursive: true });
  await assert.rejects(
    execFileAsync(shell, [installer, "--version", "1.2.3", "--format", "appimage"], {
      env: directory.env,
    }),
    /destination is not a regular file/u,
  );
  assert.equal((await lstat(destination)).isDirectory(), true);
});

async function linuxInstallerHarness({ osReleaseContent, ...fixtureOptions } = {}) {
  const fixture = await linuxDownloadFixture(fixtureOptions);
  const osReleasePath = path.join(fixture.root, "os-release");
  await writeFile(osReleasePath, osReleaseContent ?? "ID=ubuntu\nID_LIKE=debian\n");
  const source = await readFile(installer, "utf8");
  const harnessPath = path.join(fixture.root, "install-linux-harness.sh");
  await writeFile(harnessPath, source.replaceAll("/etc/os-release", osReleasePath));
  await chmod(harnessPath, 0o755);
  return { ...fixture, harnessPath, osReleasePath };
}

// Decodes a desktop-entry Exec value the way the spec orders it: string-value
// unescaping first, then Exec argument unquoting, then %% field-code collapse.
function decodeDesktopExec(value) {
  let unescaped = "";
  for (let index = 0; index < value.length; index += 1) {
    const char = value[index];
    if (char !== "\\") {
      unescaped += char;
      continue;
    }
    const next = value[++index];
    const mapped = { s: " ", n: "\n", t: "\t", r: "\r", "\\": "\\" }[next];
    if (mapped === undefined) throw new Error(`invalid string escape \\${next}`);
    unescaped += mapped;
  }
  const args = [];
  let current = "";
  let quoted = false;
  let started = false;
  for (let index = 0; index < unescaped.length; index += 1) {
    const char = unescaped[index];
    if (quoted) {
      if (char === "\\") {
        const next = unescaped[++index];
        if (!['"', "`", "$", "\\"].includes(next)) throw new Error(`invalid quoted escape ${next}`);
        current += next;
      } else if (char === '"') {
        quoted = false;
      } else {
        current += char;
      }
    } else if (char === '"') {
      quoted = true;
      started = true;
    } else if (char === " ") {
      if (started) args.push(current);
      current = "";
      started = false;
    } else {
      if (/[\\"'`$]/u.test(char)) throw new Error(`reserved character ${char} outside quotes`);
      current += char;
      started = true;
    }
  }
  if (quoted) throw new Error("unterminated quote");
  if (started) args.push(current);
  return args.map((arg) => arg.replace(/%(.)/gu, (_, code) => (code === "%" ? "%" : `%${code}`)));
}

test("format_desktop_exec emits Exec values that decode to the exact launcher path", async () => {
  const paths = [
    "/home/aiden/.local/bin/aiden-agent",
    "/home/My Name/.local/bin/aiden-agent",
    "/home/back\\slash/.local/bin/aiden-agent",
    "/home/dollar$HOME/.local/bin/aiden-agent",
    "/home/tick`id`/.local/bin/aiden-agent",
    '/home/quote"d/.local/bin/aiden-agent',
    "/home/single'quote/.local/bin/aiden-agent",
    "/home/100%/.local/bin/aiden-agent",
  ];
  const { harness } = await installerFunctionHarness(String.raw`
for candidate in "$@"; do
  format_desktop_exec "$candidate"
  printf '\n'
done
if format_desktop_exec "/home/a=b/.local/bin/aiden-agent" >/dev/null; then
  printf 'equals=accepted\n'
else
  printf 'equals=rejected\n'
fi
for control in tab cr; do
  if [ "$control" = tab ]; then candidate=$(printf '/home/a\tb/.local/bin/aiden-agent'); else candidate=$(printf '/home/a\rb/.local/bin/aiden-agent'); fi
  if format_desktop_exec "$candidate" >/dev/null; then
    printf '%s=accepted\n' "$control"
  else
    printf '%s=rejected\n' "$control"
  fi
done
`);
  const { stdout } = await execFileAsync(shell, [harness, ...paths]);
  const lines = stdout.split("\n");
  for (const [index, candidate] of paths.entries()) {
    assert.deepEqual(decodeDesktopExec(lines[index]), [candidate, "%U"], lines[index]);
  }
  assert.equal(lines[paths.length], "equals=rejected");
  assert.equal(lines[paths.length + 1], "tab=rejected");
  assert.equal(lines[paths.length + 2], "cr=rejected");
});

test("is_arch_linux recognizes Arch and Omarchy derivatives without false positives", async () => {
  const { harness } = await installerFunctionHarness(String.raw`
check_case() {
  label=$1
  content=$2
  if is_arch_linux "$content"; then
    printf '%s=true\n' "$label"
  else
    printf '%s=false\n' "$label"
  fi
}
check_case arch 'ID=arch'
check_case arch_quoted 'ID="arch"'
check_case omarchy 'ID=omarchy
ID_LIKE=arch'
check_case multi_like 'ID=endeavouros
ID_LIKE="arch linux"'
check_case ubuntu 'ID=ubuntu
ID_LIKE=debian'
check_case fedora 'ID=fedora'
check_case monarch 'ID=monarch
NAME="Arch Rival"'
check_case comment 'ID=debian # arch'
`);
  const { stdout } = await execFileAsync(shell, [harness]);
  assert.deepEqual(
    Object.fromEntries(
      stdout
        .trim()
        .split("\n")
        .map((line) => line.split("=", 2)),
    ),
    {
      arch: "true",
      arch_quoted: "true",
      omarchy: "true",
      multi_like: "true",
      ubuntu: "false",
      fedora: "false",
      monarch: "false",
      comment: "false",
    },
  );
});

test("Arch and Omarchy installs show pacman hints for missing or outdated gh and missing FUSE", async () => {
  const omarchyRelease = 'NAME="Omarchy"\nID=omarchy\nID_LIKE=arch\n';
  const asset = "Aiden-Agent-1.2.3-x86_64-linux.AppImage";

  const missingGh = await linuxInstallerHarness({
    asset,
    osReleaseContent: omarchyRelease,
    includeGh: false,
  });
  await assert.rejects(
    execFileAsync(
      shell,
      [
        missingGh.harnessPath,
        "--version",
        "1.2.3",
        "--format",
        "appimage",
        "--download-only",
        missingGh.output,
      ],
      { env: missingGh.env },
    ),
    /sudo pacman -S github-cli/u,
  );

  const outdatedGh = await linuxInstallerHarness({
    asset,
    osReleaseContent: "ID=arch\n",
    ghVersion: "2.46.0",
  });
  await assert.rejects(
    execFileAsync(
      shell,
      [
        outdatedGh.harnessPath,
        "--version",
        "1.2.3",
        "--format",
        "appimage",
        "--download-only",
        outdatedGh.output,
      ],
      { env: outdatedGh.env },
    ),
    /sudo pacman -Syu github-cli/u,
  );

  const withoutFuse = await linuxInstallerHarness({
    asset,
    osReleaseContent: omarchyRelease,
  });
  const noFuseOut = await execFileAsync(
    shell,
    [withoutFuse.harnessPath, "--version", "1.2.3", "--format", "appimage"],
    { env: withoutFuse.env },
  );
  assert.match(noFuseOut.stdout, /sudo pacman -S fuse3/u);
  assert.match(noFuseOut.stdout, /--appimage-extract-and-run/u);

  const withFuse = await linuxInstallerHarness({
    asset,
    osReleaseContent: omarchyRelease,
  });
  await writeFile(path.join(withFuse.bin, "fusermount3"), "#!/bin/sh\nexit 0\n");
  await chmod(path.join(withFuse.bin, "fusermount3"), 0o755);
  const fuseOut = await execFileAsync(
    shell,
    [withFuse.harnessPath, "--version", "1.2.3", "--format", "appimage"],
    { env: withFuse.env },
  );
  assert.doesNotMatch(fuseOut.stdout, /fusermount3\/fusermount/u);
});

test("AppImage install creates desktop entry, extracts icon, updates desktop caches, and guards symlink targets", async () => {
  const asset = "Aiden-Agent-1.2.3-x86_64-linux.AppImage";
  const fakePng = "PNG-ICON-FIXTURE-512";
  const appImageStub = String.raw`#!/bin/sh
if [ "$1" = "--appimage-extract" ] && [ "$2" = "usr/share/icons/hicolor/512x512/apps/aiden-agent.png" ]; then
  mkdir -p squashfs-root/usr/share/icons/hicolor/512x512/apps
  printf '%s' 'PNG-ICON-FIXTURE-512' > squashfs-root/usr/share/icons/hicolor/512x512/apps/aiden-agent.png
  exit 0
fi
exit 1
`;
  const fixture = await linuxDownloadFixture({ asset, payloadContent: appImageStub });
  const cacheLog = path.join(fixture.root, "desktop-caches.log");
  await Promise.all([
    writeFile(
      path.join(fixture.bin, "update-desktop-database"),
      `#!/bin/sh\nprintf 'update-desktop-database %s\\n' "$*" >> '${cacheLog}'\n`,
    ),
    writeFile(
      path.join(fixture.bin, "gtk-update-icon-cache"),
      `#!/bin/sh\nprintf 'gtk-update-icon-cache %s\\n' "$*" >> '${cacheLog}'\n`,
    ),
  ]);
  await Promise.all([
    chmod(path.join(fixture.bin, "update-desktop-database"), 0o755),
    chmod(path.join(fixture.bin, "gtk-update-icon-cache"), 0o755),
  ]);

  await execFileAsync(shell, [installer, "--version", "1.2.3", "--format", "appimage"], {
    env: fixture.env,
  });

  const launcher = path.join(fixture.env.HOME, ".local/bin/aiden-agent");
  const desktopFile = path.join(
    fixture.env.HOME,
    ".local/share/applications/com.sambitcreate.aiden-agent.desktop",
  );
  const iconFile = path.join(
    fixture.env.HOME,
    ".local/share/icons/hicolor/512x512/apps/aiden-agent.png",
  );

  const desktopContent = await readFile(desktopFile, "utf8");
  assert.match(desktopContent, /^\[Desktop Entry\]$/mu);
  assert.match(
    desktopContent,
    new RegExp(`^Exec=${launcher.replace(/[.*+?^${}()|[\]\\]/gu, "\\$&")} %U$`, "mu"),
  );
  assert.match(desktopContent, /^StartupWMClass=com\.sambitcreate\.aiden-agent$/mu);
  assert.match(desktopContent, /^MimeType=x-scheme-handler\/aiden;$/mu);
  assert.match(desktopContent, /^Icon=aiden-agent$/mu);
  assert.equal(await readFile(iconFile, "utf8"), fakePng);

  const cacheCalls = (await readFile(cacheLog, "utf8")).trim().split("\n");
  assert.deepEqual(cacheCalls, [
    `update-desktop-database ${path.join(fixture.env.HOME, ".local/share/applications")}`,
    `gtk-update-icon-cache -f -t ${path.join(fixture.env.HOME, ".local/share/icons/hicolor")}`,
  ]);

  // An absolute XDG_DATA_HOME is where desktop lookup and the portal search.
  const customData = await linuxDownloadFixture({ asset, payloadContent: appImageStub });
  const dataHome = path.join(customData.root, "xdg-data");
  await execFileAsync(shell, [installer, "--version", "1.2.3", "--format", "appimage"], {
    env: { ...customData.env, XDG_DATA_HOME: dataHome },
  });
  assert.match(
    await readFile(
      path.join(dataHome, "applications/com.sambitcreate.aiden-agent.desktop"),
      "utf8",
    ),
    /^Icon=aiden-agent$/mu,
  );
  assert.equal(
    await readFile(path.join(dataHome, "icons/hicolor/512x512/apps/aiden-agent.png"), "utf8"),
    fakePng,
  );

  // --download-only must not create desktop entry or icon files in HOME.
  const downloadOnly = await linuxDownloadFixture({ asset, payloadContent: appImageStub });
  await execFileAsync(
    shell,
    [
      installer,
      "--version",
      "1.2.3",
      "--format",
      "appimage",
      "--download-only",
      downloadOnly.output,
    ],
    { env: downloadOnly.env },
  );
  await assert.rejects(
    lstat(
      path.join(
        downloadOnly.env.HOME,
        ".local/share/applications/com.sambitcreate.aiden-agent.desktop",
      ),
    ),
  );
  await assert.rejects(
    lstat(
      path.join(downloadOnly.env.HOME, ".local/share/icons/hicolor/512x512/apps/aiden-agent.png"),
    ),
  );

  // Symlink at desktop entry destination must fail closed without touching target.
  const linkedDesktop = await linuxDownloadFixture({ asset, payloadContent: appImageStub });
  const applicationsDir = path.join(linkedDesktop.env.HOME, ".local/share/applications");
  const unrelated = path.join(linkedDesktop.env.HOME, "unrelated-desktop");
  await mkdir(applicationsDir, { recursive: true });
  await writeFile(unrelated, "preserve");
  await symlink(unrelated, path.join(applicationsDir, "com.sambitcreate.aiden-agent.desktop"));
  await assert.rejects(
    execFileAsync(shell, [installer, "--version", "1.2.3", "--format", "appimage"], {
      env: linkedDesktop.env,
    }),
    /desktop entry destination is not a regular file/u,
  );
  assert.equal(await readFile(unrelated, "utf8"), "preserve");

  // Symlink at icon destination must fail closed without touching target.
  const linkedIcon = await linuxDownloadFixture({ asset, payloadContent: appImageStub });
  const iconDir = path.join(linkedIcon.env.HOME, ".local/share/icons/hicolor/512x512/apps");
  const unrelatedIcon = path.join(linkedIcon.env.HOME, "unrelated-icon");
  await mkdir(iconDir, { recursive: true });
  await writeFile(unrelatedIcon, "preserve-icon");
  await symlink(unrelatedIcon, path.join(iconDir, "aiden-agent.png"));
  await assert.rejects(
    execFileAsync(shell, [installer, "--version", "1.2.3", "--format", "appimage"], {
      env: linkedIcon.env,
    }),
    /icon destination is not a regular file/u,
  );
  assert.equal(await readFile(unrelatedIcon, "utf8"), "preserve-icon");
});

test("macOS cleanup preserves the only backup and reports its path when restore fails", async () => {
  const { harness, root } = await installerFunctionHarness(String.raw`
trap - EXIT HUP INT TERM
mac_stage_parent=$HARNESS_ROOT/transaction
mac_backup=$mac_stage_parent/previous.app
mac_destination=$HARNESS_ROOT/Aiden\ Agent.app
mac_transaction=true
mac_had_existing=true
mac_promoted=true
mkdir -p "$mac_backup" "$mac_destination"
printf old > "$mac_backup/version"
privilege() {
  if [ "$1" = /bin/mv ]; then return 1; fi
  "$@"
}
cleanup
`);
  const result = await execFileAsync(shell, [harness], {
    env: { ...process.env, HARNESS_ROOT: root },
  });
  assert.match(result.stderr, /rollback failed; preserved recovery files at/u);
  assert.equal(await readFile(path.join(root, "transaction/previous.app/version"), "utf8"), "old");
  await assert.rejects(lstat(path.join(root, "Aiden Agent.app")));
});

test("macOS backup recovery is armed before an interrupted move", async () => {
  const { harness, root } = await installerFunctionHarness(String.raw`
mac_stage_parent=$HARNESS_ROOT/transaction
mac_backup=$mac_stage_parent/previous.app
mac_destination=$HARNESS_ROOT/Aiden\ Agent.app
mac_transaction=true
mkdir -p "$mac_stage_parent" "$mac_destination"
printf old > "$mac_destination/version"
privilege() {
  "$@"
  if [ ! -e "$HARNESS_ROOT/signalled" ]; then
    : > "$HARNESS_ROOT/signalled"
    kill -TERM $$
  fi
}
backup_existing_macos_app
`);
  await assert.rejects(
    execFileAsync(shell, [harness], { env: { ...process.env, HARNESS_ROOT: root } }),
  );
  assert.equal(await readFile(path.join(root, "Aiden Agent.app/version"), "utf8"), "old");
  await assert.rejects(lstat(path.join(root, "transaction")));
});

test("macOS fresh promotion rollback is armed before an interrupted move", async () => {
  const { harness, root } = await installerFunctionHarness(String.raw`
mac_stage_parent=$HARNESS_ROOT/transaction
staged_app=$mac_stage_parent/new.app
mac_backup=$mac_stage_parent/previous.app
mac_destination=$HARNESS_ROOT/Aiden\ Agent.app
mac_transaction=true
mkdir -p "$staged_app"
printf new > "$staged_app/version"
privilege() {
  "$@"
  if [ ! -e "$HARNESS_ROOT/signalled" ]; then
    : > "$HARNESS_ROOT/signalled"
    kill -TERM $$
  fi
}
promote_macos_app
`);
  await assert.rejects(
    execFileAsync(shell, [harness], { env: { ...process.env, HARNESS_ROOT: root } }),
  );
  await assert.rejects(lstat(path.join(root, "Aiden Agent.app")));
  await assert.rejects(lstat(path.join(root, "transaction")));
});

test("installer and standalone Linux workflow preserve verification boundaries", async () => {
  const [source, workflow] = await Promise.all([
    import("node:fs/promises").then(({ readFile }) => readFile(installer, "utf8")),
    import("node:fs/promises").then(({ readFile }) =>
      readFile(new URL("../.github/workflows/linux-installers.yml", import.meta.url), "utf8"),
    ),
  ]);
  assert.match(source, /gh attestation verify/u);
  assert.match(
    source,
    /--cert-identity "https:\/\/github\.com\/\$\{repository\}\/\.github\/workflows\/release\.yml@refs\/heads\/main"/u,
  );
  assert.doesNotMatch(
    source,
    /--signer-(?:repo|workflow)/u,
    "gh rejects these alongside --cert-identity",
  );
  assert.match(source, /--source-digest "\$expected_commit"/u);
  assert.match(source, /--deny-self-hosted-runners/u);
  assert.match(source, /codesign --verify --strict/u);
  assert.match(source, /spctl --assess --type execute/u);
  assert.match(source, /mac_stage_parent=.*mktemp -d/u);
  assert.match(
    source,
    /chmod 0711 "\$mac_stage_parent"[\s\S]*mac_backup="\$mac_stage_parent\/previous\.app"/u,
  );
  assert.match(
    source,
    /promote_macos_app\(\) \{[\s\S]*mac_promoted=true[\s\S]*privilege \/bin\/mv/u,
  );
  assert.match(
    source,
    /promote_macos_app[\s\S]*verify_macos_app "\$mac_destination"[\s\S]*mac_transaction=false/u,
  );
  assert.match(source, /mv -fT "\$staged" "\$app_destination"/u);
  assert.doesNotMatch(source, /--no-sandbox|xattr -[cdr]|spctl --master-disable/u);
  assert.match(workflow, /workflow_dispatch:/u);
  assert.match(workflow, /ubuntu-24\.04-arm/u);
  assert.match(workflow, /npm run dist:linux/u);
  assert.match(workflow, /verify-linux-package\.mjs/u);
  assert.match(
    workflow,
    /sha256sum -- \*\.AppImage \*\.deb \*\.rpm latest-linux\*\.yml install\.sh/u,
  );
  assert.match(workflow, /actions\/upload-artifact@ea165f8d65b6e75b540449e92b4886f43607fa02/u);
  assert.doesNotMatch(workflow, /gh release|contents: write/u);
});
