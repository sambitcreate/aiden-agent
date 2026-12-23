import assert from "node:assert/strict";
import { Buffer } from "node:buffer";
import { readFileSync } from "node:fs";
import { chmod, mkdir, mkdtemp, realpath, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import test from "node:test";
import { URL } from "node:url";
import { createPackage, createPackageWithOptions } from "@electron/asar";

import {
  assertGlibcSymbolBaseline,
  assertLinuxBuildConfiguration,
  assertPackagedMainBundleEntries,
  findSharedWritableEntries,
  isElfMagic,
  linuxSpeechEngineEntries,
  verifyLinuxPackageUpdateHelper,
  verifyLinuxSpeechEngine,
  verifyPackagedMainBundle,
} from "./verify-linux-package.mjs";
import { verifyPackagedModelCatalogResources } from "./verify-macos-package.mjs";

const packageJson = JSON.parse(readFileSync(new URL("../package.json", import.meta.url), "utf8"));
const releaseWorkflow = readFileSync(
  new URL("../.github/workflows/release.yml", import.meta.url),
  "utf8",
);
const linuxInstallersWorkflow = readFileSync(
  new URL("../.github/workflows/linux-installers.yml", import.meta.url),
  "utf8",
);

test("Linux package targets common distro formats and includes native helpers", () => {
  assert.doesNotThrow(() => assertLinuxBuildConfiguration(packageJson));
});

test("Linux package requires its native helpers and shared Generative UI libraries", () => {
  const missingLeaseHelper = JSON.parse(JSON.stringify(packageJson));
  missingLeaseHelper.build.linux.extraFiles = missingLeaseHelper.build.linux.extraFiles.filter(
    (entry) => !String(entry.to).includes("aiden-lease-flock"),
  );
  assert.throws(() => assertLinuxBuildConfiguration(missingLeaseHelper), /aiden-lease-flock/u);

  const missingUpdateHelper = JSON.parse(JSON.stringify(packageJson));
  missingUpdateHelper.build.linux.extraFiles = missingUpdateHelper.build.linux.extraFiles.filter(
    (entry) => !String(entry.to).includes("aiden-package-install"),
  );
  assert.throws(() => assertLinuxBuildConfiguration(missingUpdateHelper), /aiden-package-install/u);

  const missingLibraries = JSON.parse(JSON.stringify(packageJson));
  missingLibraries.build.extraResources = missingLibraries.build.extraResources.filter(
    (entry) => entry.from !== "resources/generative-ui",
  );
  assert.throws(() => assertLinuxBuildConfiguration(missingLibraries), /Generative UI libraries/u);
});

test("Linux package configuration rejects globally bundled Computer Use resources", () => {
  const invalid = JSON.parse(JSON.stringify(packageJson));
  invalid.build.extraResources.push({
    from: "resources/computer-use/cua-driver-artifact.json",
    to: "computer-use/cua-driver-artifact.json",
  });
  assert.throws(() => assertLinuxBuildConfiguration(invalid), /must not be global/u);

  for (const entry of [
    {
      from: "build/native/Aiden Foundation Models Helper.app",
      to: "Helpers/Aiden Foundation Models Helper.app",
    },
    {
      from: "build/computer-use/CuaDriver.app",
      to: "Helpers/CuaDriver.app",
    },
  ]) {
    const invalidExtraFile = JSON.parse(JSON.stringify(packageJson));
    invalidExtraFile.build.linux.extraFiles.push(entry);
    assert.throws(
      () => assertLinuxBuildConfiguration(invalidExtraFile),
      /must not include Apple Foundation Models or Computer Use/u,
    );
  }
});

test("Linux package configuration requires desktop association and runtime libraries", () => {
  for (const mutate of [
    (invalid) => {
      invalid.build.linux.syncDesktopName = false;
    },
    (invalid) => {
      invalid.build.deb.depends = invalid.build.deb.depends.filter(
        (dependency) => dependency !== "libasound2t64 (>= 1.0.17) | libasound2 (>= 1.0.17)",
      );
    },
    (invalid) => {
      invalid.build.rpm.depends = invalid.build.rpm.depends.filter(
        (dependency) => !dependency.includes("libsecret"),
      );
    },
    (invalid) => {
      invalid.build.toolsets.appimage = "0.0.0";
    },
  ]) {
    const invalid = JSON.parse(JSON.stringify(packageJson));
    mutate(invalid);
    assert.throws(() => assertLinuxBuildConfiguration(invalid));
  }
});

test("Linux distribution packages the committed model catalog offline without live models:refresh", () => {
  assert.doesNotMatch(packageJson.scripts["dist:linux"], /models:refresh/u);
  assert.match(packageJson.scripts["dist:linux"], /package:model-catalog/u);
  assert.doesNotMatch(releaseWorkflow, /models:refresh|release:update-model-capabilities/u);
  assert.doesNotMatch(linuxInstallersWorkflow, /models:refresh|release:update-model-capabilities/u);
});

test("Linux package verification rejects a packed model catalog whose digest drifts from the source snapshot", async () => {
  const root = await realpath(await mkdtemp(path.join(tmpdir(), "aiden-linux-catalog-digest-")));
  const source = path.join(root, "source");
  const resources = path.join(source, "resources");
  const committedSource = path.join(root, "committed-model-capabilities.json");
  const fixture = {
    openai: {
      models: {
        "gpt-6.2-sol": {
          name: "GPT-6.2 Sol",
          limit: { context: 1_050_000, output: 128_000 },
        },
      },
    },
  };
  try {
    await mkdir(resources, { recursive: true });
    await writeFile(committedSource, `${JSON.stringify(fixture, null, 2)}\n`, "utf8");
    await writeFile(
      path.join(resources, "model-capabilities.json"),
      JSON.stringify(fixture),
      "utf8",
    );
    const matchingAsar = path.join(root, "matching.asar");
    await createPackage(source, matchingAsar);
    await assert.doesNotReject(
      verifyPackagedModelCatalogResources(matchingAsar, { expectedSourcePath: committedSource }),
    );

    const drifted = structuredClone(fixture);
    drifted.openai.models["gpt-6.2-sol"].limit.context = 128_000;
    await writeFile(
      path.join(resources, "model-capabilities.json"),
      JSON.stringify(drifted),
      "utf8",
    );
    const driftedAsar = path.join(root, "drifted.asar");
    await createPackage(source, driftedAsar);
    await assert.rejects(
      verifyPackagedModelCatalogResources(driftedAsar, { expectedSourcePath: committedSource }),
      /digest .* does not match the committed source snapshot/u,
    );
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test("Linux releases preserve the exact declared desktop version", () => {
  assert.doesNotMatch(releaseWorkflow, /GITHUB_RUN_NUMBER|npm version/u);
  assert.match(
    releaseWorkflow,
    /node scripts\/prepare-ci-release\.mjs "\$base_tag_exists" --check-github-release/u,
  );
  assert.match(releaseWorkflow, /steps\.version\.outputs\.publish == 'true'/u);
});

test("Linux native binaries cannot silently raise the RHEL 9 glibc baseline", () => {
  assert.doesNotThrow(() => assertGlibcSymbolBaseline("helper", "UND (GLIBC_2.34) close_range"));
  assert.throws(
    () => assertGlibcSymbolBaseline("helper", "UND (GLIBC_2.38) __isoc23_strtoull"),
    /requires GLIBC_2\.38/u,
  );
});

test("Linux package verification ignores foreign native prebuilds", () => {
  assert.equal(isElfMagic(Buffer.from([0x7f, 0x45, 0x4c, 0x46])), true);
  assert.equal(isElfMagic(Buffer.from("MZ\u0090\u0000", "latin1")), false);
  assert.equal(isElfMagic(Buffer.from([0xcf, 0xfa, 0xed, 0xfe])), false);
  assert.equal(isElfMagic(Buffer.from([0x7f, 0x45, 0x4c])), false);
});

test("Linux packages ship the transcribe.cpp speech engine and its FFI binding unpacked", async () => {
  const root = await realpath(await mkdtemp(path.join(tmpdir(), "aiden-linux-speech-engine-")));
  const source = path.join(root, "source");
  try {
    const files = [
      ...linuxSpeechEngineEntries("x64"),
      "node_modules/@transcribe-cpp/linux-x64-cpu-vulkan/libggml-cpu-haswell.so",
    ];
    for (const entry of files) {
      await mkdir(path.dirname(path.join(source, entry)), { recursive: true });
      await writeFile(path.join(source, entry), "elf");
    }
    const packed = path.join(root, "packed.asar");
    await createPackage(source, packed);
    await assert.rejects(verifyLinuxSpeechEngine(packed, "x64"), /ASAR-unpacked/u);

    const unpacked = path.join(root, "unpacked.asar");
    await createPackageWithOptions(source, unpacked, { unpack: "**/{*.so,*.node,contract.json}" });
    await assert.doesNotReject(verifyLinuxSpeechEngine(unpacked, "x64"));
    // An arm64 package needs the arm64 engine, not this one.
    await assert.rejects(verifyLinuxSpeechEngine(unpacked, "arm64"), /linux-arm64/u);

    await rm(
      path.join(
        `${unpacked}.unpacked`,
        "node_modules/@transcribe-cpp/linux-x64-cpu-vulkan/libggml-cpu-haswell.so",
      ),
    );
    await assert.rejects(verifyLinuxSpeechEngine(unpacked, "x64"), /no CPU backend/u);
    await writeFile(path.join(`${unpacked}.unpacked`, linuxSpeechEngineEntries("x64")[1]), "");
    await assert.rejects(verifyLinuxSpeechEngine(unpacked, "x64"), /empty/u);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test("Linux build configuration must unpack, and never exclude, the speech engine's native packages", () => {
  const without = JSON.parse(JSON.stringify(packageJson));
  without.build.asarUnpack = without.build.asarUnpack.filter(
    (pattern) => !pattern.includes("@transcribe-cpp/linux-"),
  );
  assert.throws(
    () => assertLinuxBuildConfiguration(without),
    /transcribe\.cpp native packages are not unpacked/u,
  );
  const excluded = JSON.parse(JSON.stringify(packageJson));
  excluded.build.files = [...excluded.build.files, "!**/node_modules/@koromix/koffi-linux-*/**"];
  assert.throws(
    () => assertLinuxBuildConfiguration(excluded),
    /koffi native packages are left out/u,
  );
});

test("Linux package verification names every file other users could write", async () => {
  const root = await mkdtemp(path.join(tmpdir(), "aiden-linux-verify-modes-"));
  try {
    await chmod(root, 0o755);
    await mkdir(path.join(root, "locales"), { mode: 0o755 });
    await writeFile(path.join(root, "aiden-agent"), "elf", { mode: 0o755 });
    await writeFile(path.join(root, "locales", "en-US.pak"), "pak", { mode: 0o644 });
    assert.deepEqual(await findSharedWritableEntries(root), []);
    await chmod(path.join(root, "aiden-agent"), 0o777);
    await chmod(path.join(root, "locales", "en-US.pak"), 0o664);
    assert.deepEqual(await findSharedWritableEntries(root), [
      "aiden-agent",
      path.join("locales", "en-US.pak"),
    ]);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test("Linux package leaves out the DESIGN.md CLI, its top-level spec files, its nested node_modules and the packages only its CLI needs", () => {
  for (const rule of [
    "!**/node_modules/@google/design.md/dist/index.js",
    "!**/node_modules/@google/design.md/dist/spec.md",
    "!**/node_modules/@google/design.md/dist/spec-config.yaml",
    "!**/node_modules/@google/design.md/dist/linter/spec.md",
    "!**/node_modules/@google/design.md/node_modules/**",
    "!**/node_modules/{citty,consola,estree-util-visit,fault,format,mdast-util-frontmatter,mdast-util-mdx,micromark-extension-frontmatter,micromark-extension-mdx-expression,micromark-extension-mdx-jsx,micromark-extension-mdx-md,micromark-extension-mdxjs,micromark-extension-mdxjs-esm,micromark-factory-mdx-expression,micromark-util-events-to-acorn,remark-frontmatter,remark-mdx,unist-util-position-from-estree}/**",
  ]) {
    const untrimmed = JSON.parse(JSON.stringify(packageJson));
    untrimmed.build.files = untrimmed.build.files.filter((entry) => entry !== rule);
    assert.throws(
      () => assertLinuxBuildConfiguration(untrimmed),
      (error) => error.message.includes(rule),
      rule,
    );
  }
});

test("Linux package carries the design app template with its dotfiles", () => {
  const without = JSON.parse(JSON.stringify(packageJson));
  without.build.extraResources = without.build.extraResources.filter(
    (entry) => entry.from !== "resources/design-app-template",
  );
  assert.throws(() => assertLinuxBuildConfiguration(without), /design-app-template/u);
  for (const dotfile of [".npmrc", ".gitignore"]) {
    const missing = JSON.parse(JSON.stringify(packageJson));
    const entry = missing.build.extraResources.find(
      (candidate) => candidate.from === "resources/design-app-template",
    );
    entry.filter = entry.filter.filter((rule) => rule !== dotfile);
    assert.throws(
      () => assertLinuxBuildConfiguration(missing),
      (error) => error.message.includes(dotfile),
      dotfile,
    );
  }
});

test("Linux package unpacks the design board runner beside app.asar (6a, m-F)", () => {
  const without = JSON.parse(JSON.stringify(packageJson));
  without.build.asarUnpack = without.build.asarUnpack.filter(
    (entry) => entry !== "build/main/design-board-runner.mjs",
  );
  assert.throws(() => assertLinuxBuildConfiguration(without), /design-board-runner\.mjs/u);
});

test("Linux package carries the design board runner resources with .npmrc (6b, S421, m3)", () => {
  const without = JSON.parse(JSON.stringify(packageJson));
  without.build.extraResources = without.build.extraResources.filter(
    (entry) => entry.from !== "resources/design-board-runner",
  );
  assert.throws(() => assertLinuxBuildConfiguration(without), /design-board-runner/u);

  const missingNpmrc = JSON.parse(JSON.stringify(packageJson));
  const entry = missingNpmrc.build.extraResources.find(
    (candidate) => candidate.from === "resources/design-board-runner",
  );
  entry.filter = entry.filter.filter((rule) => rule !== ".npmrc");
  assert.throws(() => assertLinuxBuildConfiguration(missingNpmrc), /\.npmrc/u);
});

test("Linux package verification enforces split main-process chunks and excludes source maps", async () => {
  assert.throws(
    () => assertPackagedMainBundleEntries(["/build/main/index.js"]),
    /missing split main-process chunks/u,
  );
  assert.throws(
    () =>
      assertPackagedMainBundleEntries([
        "/build/main/index.js",
        "/build/main/chunk-ABCD1234.js",
        "/build/main/index.js.map",
      ]),
    /must not include main-process source maps/u,
  );

  const temporaryRoot = await mkdtemp(path.join(tmpdir(), "aiden-linux-main-bundle-"));
  const root = await realpath(temporaryRoot);
  try {
    const source = path.join(root, "source");
    await mkdir(path.join(source, "build", "main"), { recursive: true });
    await Promise.all([
      writeFile(
        path.join(source, "build", "main", "index.js"),
        'import { run } from "./chunk-LINUX123.js";\nrun();\n',
        "utf8",
      ),
      writeFile(
        path.join(source, "build", "main", "chunk-LINUX123.js"),
        "export function run() { return true; }\n",
        "utf8",
      ),
    ]);
    const validAsar = path.join(root, "valid.asar");
    await createPackage(source, validAsar);
    await assert.doesNotReject(verifyPackagedMainBundle(validAsar));

    await writeFile(
      path.join(source, "build", "main", "index.js"),
      'import { run } from "./chunk-DELETED9.js";\nrun();\n',
      "utf8",
    );
    const brokenAsar = path.join(root, "broken.asar");
    await createPackage(source, brokenAsar);
    await assert.rejects(
      verifyPackagedMainBundle(brokenAsar),
      /imports missing chunk \/build\/main\/chunk-DELETED9\.js/u,
    );
  } finally {
    await rm(temporaryRoot, { recursive: true, force: true });
  }
});

test("Linux package verification requires aiden-package-install for DEB/RPM and rejects it for pacman installs", async () => {
  const root = await realpath(await mkdtemp(path.join(tmpdir(), "aiden-linux-package-type-")));
  try {
    await mkdir(path.join(root, "resources"), { recursive: true });
    await mkdir(path.join(root, "Helpers"), { recursive: true });
    const helper = path.join(root, "Helpers", "aiden-package-install");

    // DEB/RPM/unpacked builds require an executable update helper.
    await writeFile(path.join(root, "resources", "package-type"), "deb\n", "utf8");
    await assert.rejects(verifyLinuxPackageUpdateHelper(root), { code: "ENOENT" });
    await writeFile(helper, "#!/bin/sh\nexit 0\n", { mode: 0o755 });
    await assert.doesNotReject(verifyLinuxPackageUpdateHelper(root));

    // pacman (AUR) builds must strip aiden-package-install.
    await writeFile(path.join(root, "resources", "package-type"), "pacman\n", "utf8");
    await assert.rejects(
      verifyLinuxPackageUpdateHelper(root),
      /must not ship aiden-package-install/u,
    );
    await rm(helper);
    await assert.doesNotReject(verifyLinuxPackageUpdateHelper(root));
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});
