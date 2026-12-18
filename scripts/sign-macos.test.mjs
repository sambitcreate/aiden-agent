import assert from "node:assert/strict";
import path from "node:path";
import test from "node:test";
import {
  COMPUTER_USE_ENTITLEMENTS,
  createAidenMacSignOptions,
  packagedOpencodePtyPaths,
  verifyPinnedLinuxGuestDriver,
  verifyPinnedLume,
  verifyPinnedOpencodePtyBeforeSigning,
} from "./sign-macos.mjs";
import { opencodePtyTargetSpec } from "./opencode-pty-pins.mjs";
import {
  CUA_DRIVER_LINUX_ARM64_ARTIFACT_PROVENANCE,
  CUA_DRIVER_LINUX_ARM64_SHA256,
  packagedComputerUsePaths,
  packagedLinuxGuestDriverPaths,
} from "./computer-use-signing-pins.mjs";
import {
  LUME_ARTIFACT_PROVENANCE,
  lumeRequirement,
  packagedLumePaths,
} from "./bot-computers-lume-pins.mjs";

test("mac signing hook ignores only the exact pinned driver and retains prior ignores", () => {
  const app = path.resolve("/tmp/Aiden Agent.app");
  const paths = packagedComputerUsePaths(app);
  const options = createAidenMacSignOptions({
    app,
    ignore: (file) => file.endsWith("already-ignored"),
    optionsForFile: () => ({ entitlements: "/tmp/electron.plist", hardenedRuntime: true }),
  });

  assert.equal(options.ignore(paths.driver), true);
  assert.equal(options.ignore(path.join(app, "Contents", "MacOS", "cua-driver")), false);
  assert.equal(options.ignore(path.join(app, "already-ignored")), true);
});

test("mac signing hook assigns minimal entitlements to privileged and standalone native helpers", () => {
  const app = path.resolve("/tmp/Aiden Agent.app");
  const paths = packagedComputerUsePaths(app);
  const electronEntitlements = "/tmp/electron.plist";
  const options = createAidenMacSignOptions({
    app,
    optionsForFile: () => ({
      entitlements: electronEntitlements,
      hardenedRuntime: true,
      timestamp: true,
    }),
  });

  assert.equal(options.optionsForFile(paths.helperApp).entitlements, COMPUTER_USE_ENTITLEMENTS);
  assert.equal(options.optionsForFile(paths.broker).entitlements, COMPUTER_USE_ENTITLEMENTS);
  assert.equal(options.optionsForFile(paths.broker).timestamp, true);
  assert.equal(
    options.optionsForFile(path.join(app, "Contents", "Helpers", "aiden-lease-flock")).entitlements,
    COMPUTER_USE_ENTITLEMENTS,
  );
  assert.equal(
    options.optionsForFile(path.join(app, "Contents", "Helpers", "aiden-subagent-run-store"))
      .entitlements,
    COMPUTER_USE_ENTITLEMENTS,
  );
  assert.equal(
    options.optionsForFile(path.join(app, "Contents", "Helpers", "aiden-subagent-file-mutator"))
      .entitlements,
    COMPUTER_USE_ENTITLEMENTS,
  );
  assert.equal(
    options.optionsForFile(path.join(app, "Contents", "Helpers", "aiden-subagent-shell-runner"))
      .entitlements,
    COMPUTER_USE_ENTITLEMENTS,
  );
  assert.equal(
    options.optionsForFile(path.join(app, "Contents", "Helpers", "aiden-worktree-remover"))
      .entitlements,
    COMPUTER_USE_ENTITLEMENTS,
  );
  assert.equal(
    options.optionsForFile(path.join(app, "Contents", "Helpers", "opencode-pty")).entitlements,
    COMPUTER_USE_ENTITLEMENTS,
  );
  assert.equal(
    options.optionsForFile(path.join(app, "Contents", "MacOS", "Aiden Agent")).entitlements,
    electronEntitlements,
  );
});

async function lumeFixtureApp(t) {
  const { mkdtemp, mkdir, realpath, rm, truncate, writeFile } = await import("node:fs/promises");
  const os = await import("node:os");
  const root = await realpath(await mkdtemp(path.join(os.tmpdir(), "aiden-sign-lume-")));
  t.after(() => rm(root, { recursive: true, force: true }));
  const app = path.join(root, "Aiden Agent.app");
  const paths = packagedLumePaths(app);
  await mkdir(path.dirname(paths.binary), { recursive: true });
  await writeFile(paths.binary, "stand-in");
  await truncate(paths.binary, LUME_ARTIFACT_PROVENANCE.binaryBytes);
  return { root, app, paths };
}

test("mac signing hook never re-signs the Lume bundle or anything inside it", () => {
  const app = path.resolve("/tmp/Aiden Agent.app");
  const lume = packagedLumePaths(app);
  const options = createAidenMacSignOptions({ app });
  for (const file of [lume.lumeApp, lume.binary, lume.infoPlist, lume.provisioningProfile]) {
    assert.equal(options.ignore(file), true, file);
  }
  for (const file of [
    path.join(app, "Contents", "Helpers", "lume.app-other", "Contents", "MacOS", "lume"),
    path.join(app, "Contents", "Helpers", "lume"),
    packagedComputerUsePaths(app).broker,
    path.join(app, "Contents", "MacOS", "Aiden Agent"),
  ]) {
    assert.equal(options.ignore(file), false, file);
  }
});

test("electron-builder's signIgnore covers the Lume bundle directory and its contents", async () => {
  const { readFile } = await import("node:fs/promises");
  const packageJson = JSON.parse(
    await readFile(new URL("../package.json", import.meta.url), "utf8"),
  );
  const patterns = [packageJson.build.mac.signIgnore].flat().map((pattern) => new RegExp(pattern));
  const ignored = (file) => patterns.some((pattern) => pattern.test(file));
  const app = "/Users/me/release/mac-arm64/Aiden Agent.app";
  const lume = packagedLumePaths(app);
  const cua = packagedComputerUsePaths(app);
  const linuxDriver = packagedLinuxGuestDriverPaths(app);
  // osx-sign signs every .app directory it walks, so the bundle path itself must match.
  for (const file of [lume.lumeApp, lume.binary, lume.infoPlist, cua.driver, linuxDriver.driver]) {
    assert.equal(ignored(file), true, file);
  }
  for (const file of [
    cua.broker,
    cua.helperApp,
    path.join(app, "Contents", "MacOS", "Aiden Agent"),
  ]) {
    assert.equal(ignored(file), false, file);
  }
  assert.equal(
    packageJson.build.mac.binaries.some((entry) => /lume/i.test(entry)),
    false,
    "Lume keeps its upstream signature, so it must never be listed for Aiden re-signing",
  );
});

test("electron-builder places Lume and its provenance where the hook and the verifier look", async () => {
  const { readFile } = await import("node:fs/promises");
  const packageJson = JSON.parse(
    await readFile(new URL("../package.json", import.meta.url), "utf8"),
  );
  const app = path.resolve("/tmp/Aiden Agent.app");
  const lume = packagedLumePaths(app);
  const contents = path.join(app, "Contents");
  const extraFile = packageJson.build.mac.extraFiles.find(
    (entry) => entry.from === "build/bot-computers/lume.app",
  );
  assert.ok(extraFile, "the vendored bundle is copied into the package");
  assert.equal(path.join(contents, extraFile.to), lume.lumeApp);
  const resources = new Map(
    packageJson.build.mac.extraResources.map((entry) => [entry.from, entry.to]),
  );
  assert.equal(
    path.join(contents, "Resources", resources.get("resources/bot-computers/lume-artifact.json")),
    lume.outerProvenance,
  );
  assert.equal(
    path.join(contents, "Resources", resources.get("resources/bot-computers/LICENSE.lume.md")),
    lume.outerLicenseNotice,
  );
  assert.match(packageJson.scripts["bot-computers:vendor"], /scripts\/vendor-lume\.mjs$/u);
  const order = packageJson.scripts.package.split("&&").map((step) => step.trim());
  const at = (script) => order.indexOf(`npm run ${script}`);
  assert.ok(at("bot-computers:vendor") > at("computer-use:vendor"));
  assert.ok(at("bot-computers:vendor") < at("build"));
});

test("pinned Lume verification refuses a changed binary before running codesign", async (t) => {
  const { app, paths } = await lumeFixtureApp(t);
  const calls = [];
  const execute = async (command, args) => {
    calls.push({ command, args });
    return { stdout: "", stderr: "" };
  };
  await assert.rejects(
    verifyPinnedLume(app, { hash: async () => "0".repeat(64), execute }),
    /Packaging changed the pinned Lume binary/,
  );
  assert.equal(calls.length, 0);

  await verifyPinnedLume(app, { hash: async () => LUME_ARTIFACT_PROVENANCE.binarySha256, execute });
  assert.deepEqual(calls, [
    {
      command: "/usr/bin/codesign",
      args: [
        "--verify",
        "--deep",
        "--strict",
        "--verbose=2",
        `-R=${lumeRequirement()}`,
        paths.lumeApp,
      ],
    },
  ]);
});

test("pinned Lume verification refuses a symlinked bundle", async (t) => {
  const { rename, symlink } = await import("node:fs/promises");
  const { root, app, paths } = await lumeFixtureApp(t);
  const elsewhere = path.join(root, "elsewhere.app");
  await rename(paths.lumeApp, elsewhere);
  await symlink(elsewhere, paths.lumeApp);
  await assert.rejects(
    verifyPinnedLume(app, {
      hash: async () => LUME_ARTIFACT_PROVENANCE.binarySha256,
      execute: async () => assert.fail("codesign must not run"),
    }),
    /not a regular, non-symlinked bundle/,
  );
});

test("mac signing hook ignores the Linux arm64 guest driver ELF and verifies its size, header, and hash", async (t) => {
  const { mkdtemp, mkdir, realpath, rm, truncate, writeFile } = await import("node:fs/promises");
  const os = await import("node:os");
  const root = await realpath(await mkdtemp(path.join(os.tmpdir(), "aiden-sign-linux-driver-")));
  t.after(() => rm(root, { recursive: true, force: true }));
  const app = path.join(root, "Aiden Agent.app");
  const linux = packagedLinuxGuestDriverPaths(app);

  const options = createAidenMacSignOptions({ app });
  assert.equal(options.ignore(linux.driver), true);
  assert.equal(options.ignore(linux.provenance), false);

  const elfAarch64 = Buffer.alloc(24);
  elfAarch64[0] = 0x7f;
  elfAarch64[1] = 0x45;
  elfAarch64[2] = 0x4c;
  elfAarch64[3] = 0x46;
  elfAarch64[4] = 2;
  elfAarch64[5] = 1;
  elfAarch64.writeUInt16LE(183, 18);

  await mkdir(path.dirname(linux.driver), { recursive: true });
  await writeFile(linux.driver, elfAarch64);
  await assert.rejects(
    verifyPinnedLinuxGuestDriver(app, { hash: async () => CUA_DRIVER_LINUX_ARM64_SHA256 }),
    /Linux guest cua-driver size/,
  );

  await truncate(linux.driver, CUA_DRIVER_LINUX_ARM64_ARTIFACT_PROVENANCE.binaryBytes);
  await verifyPinnedLinuxGuestDriver(app, { hash: async () => CUA_DRIVER_LINUX_ARM64_SHA256 });

  await assert.rejects(
    verifyPinnedLinuxGuestDriver(app, { hash: async () => "0".repeat(64) }),
    /Packaging changed the pinned Linux guest cua-driver/,
  );

  const elfX64 = Buffer.from(elfAarch64);
  elfX64.writeUInt16LE(62, 18);
  await writeFile(linux.driver, elfX64);
  await truncate(linux.driver, CUA_DRIVER_LINUX_ARM64_ARTIFACT_PROVENANCE.binaryBytes);
  await assert.rejects(
    verifyPinnedLinuxGuestDriver(app, { hash: async () => CUA_DRIVER_LINUX_ARM64_SHA256 }),
    /not a valid ELF64 aarch64 binary/,
  );
});

test("mac signing hook verifies opencode-pty size, SHA-256, and provenance manifest before signing", async (t) => {
  const { copyFile, mkdtemp, mkdir, realpath, rm, symlink, truncate, writeFile } =
    await import("node:fs/promises");
  const os = await import("node:os");
  const root = await realpath(await mkdtemp(path.join(os.tmpdir(), "aiden-sign-opencode-pty-")));
  t.after(() => rm(root, { recursive: true, force: true }));
  const app = path.join(root, "Aiden Agent.app");
  const paths = packagedOpencodePtyPaths(app);
  const spec = opencodePtyTargetSpec("darwin", "arm64");
  assert.ok(spec);

  await mkdir(path.dirname(paths.binary), { recursive: true });
  await mkdir(path.dirname(paths.provenance), { recursive: true });
  await copyFile(
    new URL("../resources/terminal/opencode-pty-artifact.json", import.meta.url),
    paths.provenance,
  );

  // Wrong size is rejected.
  await writeFile(paths.binary, "short");
  await assert.rejects(
    verifyPinnedOpencodePtyBeforeSigning(app, {
      arch: "arm64",
      hash: async () => spec.binarySha256,
    }),
    /opencode-pty size/u,
  );

  // Exact size + matching pinned SHA-256 + valid provenance passes.
  await truncate(paths.binary, spec.binaryBytes);
  await verifyPinnedOpencodePtyBeforeSigning(app, {
    arch: "arm64",
    hash: async () => spec.binarySha256,
  });

  // Tampered binary hash is rejected.
  await assert.rejects(
    verifyPinnedOpencodePtyBeforeSigning(app, {
      arch: "arm64",
      hash: async () => "0".repeat(64),
    }),
    /Packaging changed the pinned opencode-pty binary/u,
  );

  // Tampered provenance manifest is rejected.
  await writeFile(paths.provenance, JSON.stringify({ schema: 1, name: "wrong" }), "utf8");
  await assert.rejects(
    verifyPinnedOpencodePtyBeforeSigning(app, {
      arch: "arm64",
      hash: async () => spec.binarySha256,
    }),
    /does not match the pinned release/u,
  );

  // Symlinked helper is rejected.
  await rm(paths.binary);
  const target = path.join(root, "real-helper");
  await writeFile(target, "stand-in");
  await truncate(target, spec.binaryBytes);
  await symlink(target, paths.binary);
  await assert.rejects(
    verifyPinnedOpencodePtyBeforeSigning(app, {
      arch: "arm64",
      hash: async () => spec.binarySha256,
    }),
    /not a regular, non-symlinked file/u,
  );
});
