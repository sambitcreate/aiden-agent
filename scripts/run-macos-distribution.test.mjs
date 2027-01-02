import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { URL } from "node:url";
import {
  AIDEN_UPDATE_FEED_URL,
  MAC_DISTRIBUTION_REUSED_BUILD_PATHS,
  MAC_DISTRIBUTION_VENDOR_STEPS,
  assertReusedMacBuildPresent,
  buildMacDistribution,
  discoverMacDistributionArchives,
  distributionElectronBuilderArguments,
  runCommand,
  runDistributionTransaction,
  verifyMacDistributionArchives,
  verifyMacUpdateMetadata,
} from "./run-macos-distribution.mjs";
import { updateModelCapabilities } from "./update-model-capabilities.mjs";

test("distribution failures discard staging before anything is promoted", async () => {
  const events = [];
  await assert.rejects(
    runDistributionTransaction({
      prepare: async () => {
        events.push("prepare");
        return { staging: "/stage", distribution: "/distribution" };
      },
      build: async () => {
        events.push("preflight-or-build");
        throw new Error("missing notarization credentials");
      },
      verify: async () => events.push("verify"),
      promote: async () => events.push("promote"),
      discard: async () => events.push("discard"),
    }),
    /missing notarization credentials/u,
  );
  assert.deepEqual(events, ["prepare", "preflight-or-build", "discard"]);
});

test("a model refresh timeout preserves the snapshot and discards distribution staging", async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), "aiden-distribution-model-timeout-"));
  const destination = path.join(root, "model-capabilities.json");
  const events = [];
  try {
    await writeFile(destination, "prior snapshot\n", "utf8");
    await assert.rejects(
      runDistributionTransaction({
        prepare: async () => {
          events.push("prepare");
          return { staging: path.join(root, "stage"), distribution: path.join(root, "release") };
        },
        build: async () => {
          events.push("refresh");
          await updateModelCapabilities({
            destination,
            timeoutMs: 10,
            maxAttempts: 2,
            retryDelayMs: 0,
            fetch: async () => new Promise(() => undefined),
            log: () => undefined,
          });
        },
        verify: async () => events.push("verify"),
        promote: async () => events.push("promote"),
        discard: async () => events.push("discard"),
      }),
      /release refresh deadline/u,
    );
    assert.deepEqual(events, ["prepare", "refresh", "discard"]);
    assert.equal(await readFile(destination, "utf8"), "prior snapshot\n");
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test("distribution promotion happens only after build and verification", async () => {
  const events = [];
  const result = await runDistributionTransaction({
    prepare: async () => {
      events.push("prepare");
      return { staging: "/stage", distribution: "/distribution" };
    },
    build: async () => events.push("build"),
    verify: async () => events.push("verify"),
    promote: async () => {
      events.push("promote");
      return "/distribution";
    },
    discard: async () => events.push("discard"),
  });
  assert.equal(result, "/distribution");
  assert.deepEqual(events, ["prepare", "build", "verify", "promote"]);
});

test("development and release packaging vendor pinned helpers and Generative UI libraries before building", async () => {
  const packageJson = JSON.parse(
    await readFile(new URL("../package.json", import.meta.url), "utf8"),
  );
  assert.match(
    packageJson.scripts.package,
    /computer-use:vendor.+bot-computers:vendor.+generative-ui:vendor.+build:native.+npm run build/u,
  );

  const events = [];
  await buildMacDistribution("/stage", {
    npm: async (script) => events.push(`npm ${script}`),
    run: async (command, args) => events.push(`${path.basename(command)} ${args.join(" ")}`),
  });
  const at = (event) => events.indexOf(event);
  for (const script of ["computer-use:vendor", "bot-computers:vendor", "generative-ui:vendor"]) {
    assert.ok(at(`npm ${script}`) >= 0, script);
    assert.ok(at(`npm ${script}`) < at("npm build:native"), `${script} runs before native builds`);
  }
  assert.ok(at("npm computer-use:vendor") < at("npm bot-computers:vendor"));
  assert.ok(at("npm release:preflight") < at("npm bot-computers:vendor"));
  assert.ok(at("npm package:model-catalog") < events.length - 1);
  assert.equal(events.at(-1), "electron-builder --mac --config.directories.output=/stage");
});

test("a release build packages the committed model catalog offline without live refresh steps", async () => {
  const scripts = [];
  await buildMacDistribution("/stage", {
    npm: async (script) => scripts.push(script),
    run: async () => {},
  });
  assert.equal(scripts.includes("release:update-model-capabilities"), false);
  assert.equal(scripts.includes("models:refresh"), false);
  assert.equal(scripts.includes("release:update-model-snapshots"), false);
  const compact = scripts.indexOf("package:model-catalog");
  assert.ok(compact >= 0, "the release packages the committed compact models.dev snapshot");
  assert.ok(compact > scripts.indexOf("build"), "the catalog is compacted after the app build");
});

test("a failing Lume vendor step stops the build before anything is packaged", async () => {
  const events = [];
  await assert.rejects(
    buildMacDistribution("/stage", {
      npm: async (script) => {
        events.push(script);
        if (script === "bot-computers:vendor") throw new Error("Lume checksum mismatch");
      },
      run: async () => events.push("electron-builder"),
    }),
    /Lume checksum mismatch/u,
  );
  assert.equal(events.includes("build"), false);
  assert.equal(events.includes("electron-builder"), false);
});

test("distribution archive discovery requires exactly one current DMG and ZIP", async () => {
  const staging = await mkdtemp(path.join(os.tmpdir(), "aiden-distribution-artifacts-"));
  try {
    await writeFile(path.join(staging, "Aiden Agent.dmg"), "dmg", "utf8");
    await assert.rejects(discoverMacDistributionArchives(staging), /exactly one DMG and ZIP/u);
    await writeFile(path.join(staging, "Aiden Agent.zip"), "zip", "utf8");
    assert.deepEqual(await discoverMacDistributionArchives(staging), {
      dmg: path.join(staging, "Aiden Agent.dmg"),
      zip: path.join(staging, "Aiden Agent.zip"),
    });
    await writeFile(path.join(staging, "stale.zip"), "stale", "utf8");
    await assert.rejects(discoverMacDistributionArchives(staging), /found 1\/2/u);
  } finally {
    await rm(staging, { recursive: true, force: true });
  }
});

test("automatic-update distributions generate generic-feed metadata without changing local builds", () => {
  assert.equal(
    AIDEN_UPDATE_FEED_URL,
    "https://github.com/sambitcreate/aiden-agent/releases/latest/download",
  );
  assert.deepEqual(distributionElectronBuilderArguments("/stage"), [
    "--mac",
    "--config.directories.output=/stage",
  ]);
  assert.deepEqual(distributionElectronBuilderArguments("/stage", { enableAutoUpdates: true }), [
    "--mac",
    "--config.directories.output=/stage",
    "--config.publish.provider=generic",
    `--config.publish.url=${AIDEN_UPDATE_FEED_URL}`,
    "--publish",
    "always",
  ]);
});

test("release artifact configuration uses stable GitHub-safe names", async () => {
  const packageJson = JSON.parse(
    await readFile(new URL("../package.json", import.meta.url), "utf8"),
  );
  assert.equal(packageJson.build.mac.artifactName, "Aiden-Agent-${version}-${arch}-mac.${ext}");
  assert.equal(packageJson.build.dmg.artifactName, "Aiden-Agent-Beta-${version}-${arch}.${ext}");
  assert.equal(packageJson.build.linux.artifactName, "Aiden-Agent-${version}-${arch}-linux.${ext}");

  const macFiles = new Set(packageJson.build.mac.extraFiles.map((entry) => entry.to));
  const macBinaries = new Set(packageJson.build.mac.binaries);
  for (const helper of [
    "Aiden Foundation Models Helper.app",
    "aiden-worktree-remover",
    "aiden-imcp-launcher",
    "aiden-lease-flock",
    "aiden-subagent-run-store",
    "aiden-subagent-file-mutator",
    "aiden-subagent-shell-runner",
  ]) {
    assert.ok(macFiles.has(`Helpers/${helper}`), `macOS package is missing ${helper}`);
    assert.ok(
      macBinaries.has(`Contents/Helpers/${helper}`),
      `macOS signing configuration is missing ${helper}`,
    );
  }
});

test("release assets stay draft-only until the complete update set is uploaded", async () => {
  const workflow = await readFile(
    new URL("../.github/workflows/release.yml", import.meta.url),
    "utf8",
  );
  const publisher = await readFile(new URL("./publish-github-release.sh", import.meta.url), "utf8");
  assert.match(workflow, /bash scripts\/publish-github-release\.sh release\/distribution/u);
  assert.match(workflow, /ubuntu-24\.04-arm/u);
  assert.match(workflow, /needs:[\s\S]*?- release[\s\S]*?- linux-release/u);

  const ciWorkflow = await readFile(
    new URL("../.github/workflows/ci.yml", import.meta.url),
    "utf8",
  );
  assert.match(ciWorkflow, /container: fedora:44@sha256:[0-9a-f]{64}/u);
  assert.match(ciWorkflow, /dpkg --verify aiden-agent/u);
  assert.match(ciWorkflow, /rpm --verify aiden-agent/u);
  assert.match(
    ciWorkflow,
    /test "\$rpm_verify_output" = '\.M\.\.\.\.\.\.\. {4}\/opt\/Aiden Agent\/chrome-sandbox'/u,
  );
  assert.match(ciWorkflow, /4755:root:root/u);

  const existingReleaseGuard = publisher.indexOf("if lookup_release_with_retry");
  const draftAwareLookup = publisher.indexOf('gh release view "$RELEASE_TAG"');
  const websiteAlias = publisher.indexOf('website_dmg="$RUNNER_TEMP/Aiden-Agent-Beta-arm64.dmg"');
  const createDraft = publisher.indexOf('gh release create "$RELEASE_TAG"');
  const publishDraft = publisher.indexOf('gh release edit "$RELEASE_TAG"');

  assert.ok(existingReleaseGuard >= 0, "release reruns must reject an existing tag or draft");
  assert.ok(draftAwareLookup >= 0, "release lookup must include unpublished drafts");
  assert.ok(websiteAlias > existingReleaseGuard, "the website alias must follow the guard");
  assert.ok(
    createDraft > existingReleaseGuard,
    "draft creation must follow the immutability guard",
  );
  assert.ok(createDraft > websiteAlias, "the website alias must exist before draft upload");
  assert.ok(publishDraft > createDraft, "publication must happen only after draft asset upload");

  const preparation = publisher.slice(websiteAlias, createDraft);
  assert.match(preparation, /cp -- "\$\{dmg_assets\[0\]\}" "\$website_dmg"/u);
  assert.match(preparation, /website_sha256=.*printf '%s {2}%s\\n'/su);

  const upload = publisher.slice(createDraft, publishDraft);
  assert.match(upload, /--draft\s+\\\s+-- "\$\{release_assets\[@\]\}"/u);
  assert.match(upload, /gh release upload[\s\S]*--clobber/u);
  assert.match(upload, /release_matches_identity true/u);
  assert.match(upload, /release_has_expected_assets/u);
  assert.doesNotMatch(upload, /--latest/u);

  const publish = publisher.slice(publishDraft);
  assert.match(publish, /--draft=false\s+\\\s+"\$latest_flag"/u);
  assert.match(publish, /release_matches_identity false/u);
});

test("release publication checks deployed consumers before building", async () => {
  const workflow = await readFile(
    new URL("../.github/workflows/release.yml", import.meta.url),
    "utf8",
  );
  const consumerCheck = workflow.indexOf("npm run release:check-consumers");
  const distributionBuild = workflow.indexOf("npm run dist");
  const versionResolution = workflow.indexOf("Resolve the declared release version");
  const dependencyInstall = workflow.indexOf("Install locked dependencies");

  assert.match(workflow, /git ls-remote --tags origin/u);
  assert.doesNotMatch(workflow, /GITHUB_RUN_NUMBER|--allow-same-version/u);
  assert.match(
    workflow,
    /node scripts\/prepare-ci-release\.mjs "\$base_tag_exists" --check-github-release/u,
  );
  assert.match(workflow, /steps\.version\.outputs\.publish == 'true'/u);
  assert.ok(versionResolution >= 0 && versionResolution < dependencyInstall);
  for (const stepName of [
    "Install locked dependencies",
    "Build, sign, notarize, and verify distribution",
    "Verify reboot-safe subagent migration in the signed app",
    "Verify diagnostics in the signed packaged app",
    "Publish verified release assets",
  ]) {
    assert.match(
      workflow,
      new RegExp(
        `- name: ${stepName.replace(/[.*+?^${}()|[\]\\]/gu, "\\$&")}\\n` +
          " {8}if: \\$\\{\\{ steps\\.version\\.outputs\\.publish == 'true' \\}\\}",
        "u",
      ),
    );
  }
  assert.ok(consumerCheck >= 0, "the release workflow must check Homebrew and the website");
  assert.ok(
    distributionBuild > consumerCheck,
    "consumer drift must fail before signing and building",
  );
});

test("update metadata is version-bound and requires a hashed ZIP payload", async () => {
  const staging = await mkdtemp(path.join(os.tmpdir(), "aiden-update-metadata-"));
  try {
    const zipContents = "fixture";
    const zipDigest = createHash("sha512").update(zipContents).digest("base64");
    await Promise.all([
      writeFile(path.join(staging, "Aiden-Agent-Beta-1.0.9-arm64.dmg"), "fixture", "utf8"),
      writeFile(path.join(staging, "Aiden-Agent-1.0.9-arm64-mac.zip"), zipContents, "utf8"),
    ]);
    await writeFile(
      path.join(staging, "latest-mac.yml"),
      `version: 1.0.9\nfiles:\n  - url: Aiden-Agent-1.0.9-arm64-mac.zip\n    sha512: ${zipDigest}\npath: Aiden-Agent-1.0.9-arm64-mac.zip\nsha512: ${zipDigest}\n`,
      "utf8",
    );
    assert.equal(
      await verifyMacUpdateMetadata(staging, "1.0.9"),
      path.join(staging, "latest-mac.yml"),
    );
    await assert.rejects(verifyMacUpdateMetadata(staging, "1.0.10"), /does not match/u);
    await writeFile(
      path.join(staging, "latest-mac.yml"),
      `version: 1.0.9\nfiles:\n  - url: Aiden Agent-1.0.9-arm64-mac.zip\n    sha512: ${zipDigest}\npath: Aiden Agent-1.0.9-arm64-mac.zip\nsha512: ${zipDigest}\n`,
      "utf8",
    );
    await assert.rejects(verifyMacUpdateMetadata(staging, "1.0.9"), /exact ZIP release asset/u);
    await writeFile(
      path.join(staging, "latest-mac.yml"),
      `version: 1.0.9\nfiles:\n  - url: Aiden-Agent-1.0.9-arm64-mac.zip\n    sha512: ${zipDigest}\npath: Aiden-Agent-1.0.9-arm64-mac.zip\nsha512: YWlkZW4=\n`,
      "utf8",
    );
    await assert.rejects(verifyMacUpdateMetadata(staging, "1.0.9"), /digest does not match/u);
    await writeFile(
      path.join(staging, "latest-mac.yml"),
      `version: 1.0.9\nreleaseName: version: 1.0.10\nfiles:\n  - url: Aiden-Agent-1.0.9-arm64-mac.zip\n    sha512: ${zipDigest}\npath: Aiden-Agent-1.0.9-arm64-mac.zip\nsha512: ${zipDigest}\n`,
      "utf8",
    );
    await assert.rejects(verifyMacUpdateMetadata(staging, "1.0.10"), /does not match/u);
  } finally {
    await rm(staging, { recursive: true, force: true });
  }
});

test("distribution verification opens both archives and binds them to staging identity", async () => {
  const staging = await mkdtemp(path.join(os.tmpdir(), "aiden-distribution-verify-"));
  const identity = { cdHash: "verified" };
  const calls = [];
  try {
    await Promise.all([
      writeFile(path.join(staging, "Aiden Agent.dmg"), "fixture", "utf8"),
      writeFile(path.join(staging, "Aiden Agent.zip"), "fixture", "utf8"),
    ]);
    await verifyMacDistributionArchives(staging, identity, {
      verifyDmg: async (file, expected) => calls.push(["dmg", file, expected]),
      verifyZip: async (file, expected) => calls.push(["zip", file, expected]),
    });
    assert.deepEqual(calls, [
      ["dmg", path.join(staging, "Aiden Agent.dmg"), identity],
      ["zip", path.join(staging, "Aiden Agent.zip"), identity],
    ]);
  } finally {
    await rm(staging, { recursive: true, force: true });
  }
});

test(
  "literal text files named DMG and ZIP cannot pass production archive verification",
  { skip: process.platform !== "darwin" },
  async () => {
    const staging = await mkdtemp(path.join(os.tmpdir(), "aiden-distribution-invalid-"));
    try {
      await Promise.all([
        writeFile(path.join(staging, "Aiden Agent.dmg"), "not a disk image", "utf8"),
        writeFile(path.join(staging, "Aiden Agent.zip"), "not a zip archive", "utf8"),
      ]);
      // DMG and ZIP verification run concurrently, so whichever tool rejects
      // first fails the pair: a literal text DMG fails hdiutil and a literal
      // text ZIP fails ditto.
      await assert.rejects(verifyMacDistributionArchives(staging, {}), /(?:hdiutil|ditto) failed/u);
    } finally {
      await rm(staging, { recursive: true, force: true });
    }
  },
);

test("independent vendor steps overlap concurrently after release:preflight", async () => {
  let activeVendors = 0;
  let maxConcurrentVendors = 0;
  const vendorResolvers = [];

  const done = buildMacDistribution("/stage", {
    npm: async (script) => {
      if (!MAC_DISTRIBUTION_VENDOR_STEPS.includes(script)) return;
      activeVendors += 1;
      maxConcurrentVendors = Math.max(maxConcurrentVendors, activeVendors);
      await new Promise((resolve) => {
        vendorResolvers.push(resolve);
        if (vendorResolvers.length === MAC_DISTRIBUTION_VENDOR_STEPS.length) {
          for (const release of vendorResolvers) release();
        }
      });
      activeVendors -= 1;
    },
    run: async () => {},
  });

  await done;
  assert.equal(
    maxConcurrentVendors,
    MAC_DISTRIBUTION_VENDOR_STEPS.length,
    "all four vendor steps should run concurrently",
  );
});

test("distribution verification overlaps DMG and ZIP verification concurrently", async () => {
  const staging = await mkdtemp(path.join(os.tmpdir(), "aiden-distribution-parallel-verify-"));
  let active = 0;
  let maxActive = 0;
  const resolvers = [];
  const barrier = async () => {
    active += 1;
    maxActive = Math.max(maxActive, active);
    await new Promise((resolve) => {
      resolvers.push(resolve);
      if (resolvers.length === 2) {
        for (const release of resolvers) release();
      }
    });
    active -= 1;
  };
  try {
    await Promise.all([
      writeFile(path.join(staging, "Aiden Agent.dmg"), "fixture", "utf8"),
      writeFile(path.join(staging, "Aiden Agent.zip"), "fixture", "utf8"),
    ]);
    await verifyMacDistributionArchives(
      staging,
      { cdHash: "verified" },
      {
        verifyDmg: barrier,
        verifyZip: barrier,
      },
    );
    assert.equal(maxActive, 2, "DMG and ZIP verifiers should run concurrently");
  } finally {
    await rm(staging, { recursive: true, force: true });
  }
});

test("reuseBuild mode skips build:native and vite build while rebuilding keyed Electron production bundles", async () => {
  const events = [];
  await buildMacDistribution("/stage", {
    reuseBuild: true,
    assertReusedBuild: async () => events.push("assert-reused-build"),
    npm: async (script) => events.push(`npm ${script}`),
    run: async (command, args) => events.push(`${path.basename(command)} ${args.join(" ")}`),
  });
  assert.equal(events.includes("npm build:native"), false);
  assert.equal(events.includes("npm build"), false);
  assert.ok(events.includes("assert-reused-build"));
  assert.ok(events.includes("npm build:electron:production"));
  assert.ok(
    events.indexOf("assert-reused-build") < events.indexOf("npm build:electron:production"),
  );
  assert.ok(
    events.indexOf("npm build:electron:production") < events.indexOf("npm package:model-catalog"),
  );
  assert.equal(events.at(-1), "electron-builder --mac --config.directories.output=/stage");
});

test("assertReusedMacBuildPresent fails closed when any required prebuilt path is missing", async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), "aiden-reused-build-"));
  try {
    await assert.rejects(assertReusedMacBuildPresent(root), /missing required build path\(s\):/u);
    for (const relativePath of MAC_DISTRIBUTION_REUSED_BUILD_PATHS) {
      const target = path.join(root, relativePath);
      await mkdir(path.dirname(target), { recursive: true });
      await writeFile(target, "ok", "utf8");
    }
    await assert.doesNotReject(() => assertReusedMacBuildPresent(root));
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test("archive verification aborts and settles the sibling verifier before transaction discard runs", async () => {
  const staging = await mkdtemp(path.join(os.tmpdir(), "aiden-distribution-verify-settle-"));
  const events = [];
  try {
    await Promise.all([
      writeFile(path.join(staging, "Aiden Agent.dmg"), "fixture", "utf8"),
      writeFile(path.join(staging, "Aiden Agent.zip"), "fixture", "utf8"),
    ]);
    await assert.rejects(
      runDistributionTransaction({
        prepare: async () => ({ staging, distribution: "/distribution" }),
        build: async () => {},
        verify: async () =>
          verifyMacDistributionArchives(
            staging,
            { cdHash: "verified" },
            {
              verifyDmg: async () => {
                events.push("dmg-fail");
                throw new Error("DMG signature mismatch");
              },
              verifyZip: async (_file, _expected, { signal } = {}) => {
                events.push("zip-start");
                await new Promise((resolve) => {
                  if (signal?.aborted) {
                    events.push("zip-aborted");
                    setTimeout(resolve, 40);
                    return;
                  }
                  signal?.addEventListener(
                    "abort",
                    () => {
                      events.push("zip-aborted");
                      setTimeout(resolve, 40);
                    },
                    { once: true },
                  );
                });
                events.push("zip-cleanup-done");
              },
            },
          ),
        promote: async () => events.push("promote"),
        discard: async () => {
          events.push("discard");
          await rm(staging, { recursive: true, force: true });
        },
      }),
      /DMG signature mismatch/u,
    );
    assert.ok(events.includes("zip-aborted"), "sibling verifier must receive abort signal");
    assert.ok(
      events.indexOf("zip-cleanup-done") >= 0 &&
        events.indexOf("zip-cleanup-done") < events.indexOf("discard"),
      `sibling verifier must finish cleanup before discard runs (${events.join(" -> ")})`,
    );
  } finally {
    await rm(staging, { recursive: true, force: true });
  }
});

test("vendor failure signals and awaits sibling vendor child processes before rejecting", async () => {
  const events = [];
  const startedAt = Date.now();
  await assert.rejects(
    buildMacDistribution("/stage", {
      npm: async (script, options) => {
        if (script === "release:preflight") {
          events.push("preflight");
          return;
        }
        if (script === "computer-use:vendor") {
          events.push("child-start");
          try {
            await runCommand(process.execPath, ["-e", "setTimeout(() => {}, 30000)"], options);
          } finally {
            events.push("child-exited");
          }
          return;
        }
        if (script === "bot-computers:vendor") {
          await new Promise((resolve) => setTimeout(resolve, 50));
          events.push("lume-fail");
          throw new Error("Lume checksum mismatch");
        }
        await new Promise((resolve) => {
          if (options?.signal?.aborted) {
            setTimeout(resolve, 20);
            return;
          }
          options?.signal?.addEventListener("abort", () => setTimeout(resolve, 20), { once: true });
        });
        events.push(`${script}-settled`);
      },
      run: async () => events.push("electron-builder"),
    }),
    /Lume checksum mismatch/u,
  );
  const elapsedMs = Date.now() - startedAt;
  assert.ok(
    elapsedMs < 5_000,
    `sibling child process should be terminated promptly on abort, took ${elapsedMs}ms`,
  );
  assert.ok(
    events.includes("child-exited"),
    `real sibling child process must exit before buildMacDistribution rejects (${events.join(" -> ")})`,
  );
  assert.ok(events.includes("terminal:vendor-settled"));
  assert.ok(events.includes("generative-ui:vendor-settled"));
  assert.equal(events.includes("electron-builder"), false);
});
