import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { createHash } from "node:crypto";
import { chmod, mkdir, mkdtemp, readFile, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import process from "node:process";
import { URL } from "node:url";
import { promisify } from "node:util";
import test from "node:test";

import { prepareLinuxUpdateFeed } from "./prepare-linux-update-feed.mjs";

const execFileAsync = promisify(execFile);
const publisher = new URL("./publish-github-release.sh", import.meta.url);

const fakeGhSource = String.raw`#!/usr/bin/env node
const fs = require("node:fs");
const path = require("node:path");
const statePath = process.env.FAKE_GH_STATE;
const state = JSON.parse(fs.readFileSync(statePath, "utf8"));
const save = () => fs.writeFileSync(statePath, JSON.stringify(state));
const args = process.argv.slice(2);
const fail = (message) => { save(); process.stderr.write(message + "\n"); process.exit(1); };
const releaseJson = () => JSON.stringify({
  tagName: process.env.RELEASE_TAG,
  targetCommitish: state.target,
  isDraft: state.draft,
  assets: state.assets,
});

if (args[0] === "release" && args[1] === "view") {
  const isLatestLookup = !args[2] || args[2].startsWith("--");
  if (isLatestLookup) {
    state.latestViewCalls += 1;
    if (state.transientLatestLookups > 0) {
      state.transientLatestLookups -= 1;
      fail("gh: service unavailable (HTTP 503)");
    }
    if (!state.latestTag) fail("release not found");
    save();
    process.stdout.write(JSON.stringify({ tagName: state.latestTag }));
    process.exit(0);
  }
  state.viewCalls += 1;
  if (state.transientLookups > 0) {
    state.transientLookups -= 1;
    fail("gh: service unavailable (HTTP 503)");
  }
  if (!state.exists) fail("release not found");
  save();
  process.stdout.write(releaseJson());
  process.exit(0);
}

if (args[0] === "release" && args[1] === "list") {
  state.listCalls += 1;
  if (state.transientListLookups > 0) {
    state.transientListLookups -= 1;
    fail("gh: service unavailable (HTTP 503)");
  }
  save();
  process.stdout.write(JSON.stringify(state.releaseList));
  process.exit(0);
}

if (args[0] === "release" && args[1] === "create") {
  state.createCalls += 1;
  state.notes = args[args.indexOf("--notes") + 1];
  state.exists = true;
  state.target = state.createTarget || process.env.GITHUB_SHA;
  state.draft = state.createDraft ?? true;
  state.assets = [{ name: "partial.asset", size: 1 }];
  fail("gh: service unavailable after create (HTTP 503)");
}

if (args[0] === "release" && args[1] === "upload") {
  state.uploadCalls += 1;
  const separator = args.indexOf("--");
  const files = args.slice(separator + 1);
  state.assets = files.map((file) => ({ name: path.basename(file), size: 1 }));
  save();
  process.exit(0);
}

if (args[0] === "release" && args[1] === "edit") {
  state.editCalls += 1;
  state.latestFlag = args.find((arg) => arg === "--latest" || arg.startsWith("--latest=")) ?? null;
  state.draft = false;
  if (state.latestFlag === "--latest") {
    state.latestTag = process.env.RELEASE_TAG;
  }
  if (state.edit503) {
    state.edit503 = false;
    fail("gh: service unavailable after publish (HTTP 503)");
  }
  save();
  process.exit(0);
}

fail("unexpected fake gh invocation: " + args.join(" "));
`;

async function fixture(initialState, version = "0.30.1") {
  const root = await mkdtemp(path.join(os.tmpdir(), "aiden-release-publish-"));
  const bin = path.join(root, "bin");
  const distribution = path.join(root, "distribution");
  const runnerTemp = path.join(root, "runner");
  const releaseNotes = path.join(root, "release-notes");
  await Promise.all([mkdir(bin), mkdir(distribution), mkdir(runnerTemp), mkdir(releaseNotes)]);
  await Promise.all([
    writeFile(path.join(distribution, `Aiden-Agent-Beta-${version}-arm64.dmg`), "dmg"),
    writeFile(path.join(distribution, `Aiden-Agent-${version}-arm64-mac.zip`), "zip"),
    writeFile(path.join(distribution, `Aiden-Agent-${version}-x86_64-linux.AppImage`), "appimage"),
    writeFile(path.join(distribution, `Aiden-Agent-${version}-arm64-linux.AppImage`), "appimage"),
    writeFile(path.join(distribution, `Aiden-Agent-${version}-amd64-linux.deb`), "deb"),
    writeFile(path.join(distribution, `Aiden-Agent-${version}-arm64-linux.deb`), "deb"),
    writeFile(path.join(distribution, `Aiden-Agent-${version}-x86_64-linux.rpm`), "rpm"),
    writeFile(path.join(distribution, `Aiden-Agent-${version}-aarch64-linux.rpm`), "rpm"),
    writeFile(path.join(distribution, "latest-mac.yml"), `version: ${version}\n`),
  ]);
  await prepareLinuxUpdateFeed(distribution, "x64", version);
  await prepareLinuxUpdateFeed(distribution, "arm64", version);
  const ghPath = path.join(bin, "gh");
  const statePath = path.join(root, "state.json");
  await writeFile(ghPath, fakeGhSource, "utf8");
  await chmod(ghPath, 0o755);
  await writeFile(
    statePath,
    JSON.stringify({
      viewCalls: 0,
      latestViewCalls: 0,
      listCalls: 0,
      createCalls: 0,
      uploadCalls: 0,
      editCalls: 0,
      transientLookups: 0,
      transientLatestLookups: 0,
      transientListLookups: 0,
      releaseList: [],
      exists: false,
      draft: true,
      target: "",
      createTarget: "",
      createDraft: true,
      assets: [],
      edit503: false,
      latestTag: "",
      latestFlag: null,
      ...initialState,
    }),
  );
  return {
    bin,
    distribution,
    releaseNotes,
    runnerTemp,
    statePath,
    env: {
      ...process.env,
      PATH: `${bin}:${process.env.PATH ?? ""}`,
      FAKE_GH_STATE: statePath,
      GH_TOKEN: "test-token",
      GITHUB_REPOSITORY: "owner/repo",
      GITHUB_SHA: "0123456789abcdef",
      RELEASE_TAG: `v${version}`,
      RELEASE_VERSION: version,
      RUNNER_TEMP: runnerTemp,
      AIDEN_RELEASE_RETRY_BASE_SECONDS: "0",
      AIDEN_RELEASE_NOTES_DIR: releaseNotes,
    },
  };
}

test("reconciles transient lookup, create, and publish failures without replacing another release", async () => {
  const setup = await fixture({ transientLookups: 1, edit503: true });
  await execFileAsync("bash", [publisher.pathname, setup.distribution], { env: setup.env });
  const state = JSON.parse(await readFile(setup.statePath, "utf8"));
  assert.equal(state.exists, true);
  assert.equal(state.draft, false);
  assert.equal(state.target, setup.env.GITHUB_SHA);
  assert.equal(state.createCalls, 1);
  assert.equal(state.uploadCalls, 1);
  assert.equal(state.editCalls, 1);
  assert.deepEqual(
    state.assets.map((asset) => asset.name).sort(),
    [
      "Aiden-Agent-0.30.1-arm64-mac.zip",
      "Aiden-Agent-Beta-0.30.1-arm64.dmg",
      "Aiden-Agent-Beta-arm64.dmg",
      "Aiden-Agent-0.30.1-x86_64-linux.AppImage",
      "Aiden-Agent-0.30.1-arm64-linux.AppImage",
      "Aiden-Agent-0.30.1-amd64-linux.deb",
      "Aiden-Agent-0.30.1-arm64-linux.deb",
      "Aiden-Agent-0.30.1-x86_64-linux.rpm",
      "Aiden-Agent-0.30.1-aarch64-linux.rpm",
      "SHA256SUMS",
      "install.sh",
      "latest-mac.yml",
      "latest-linux.yml",
      "latest-linux-arm64.yml",
    ].sort(),
  );
});

test("release notes name the Beta channel and lead the generated changelog", async () => {
  const plain = await fixture({});
  await execFileAsync("bash", [publisher.pathname, plain.distribution], { env: plain.env });
  const plainState = JSON.parse(await readFile(plain.statePath, "utf8"));
  assert.equal(plainState.notes, "Aiden Agent beta release. Changes since the previous release:");

  const noted = await fixture({});
  const warning = "**Bot databases migrate one way.** Older versions can't open them afterwards.";
  await writeFile(path.join(noted.releaseNotes, "v0.30.1.md"), `${warning}\n`);
  await writeFile(path.join(noted.releaseNotes, "v0.30.0.md"), "Notes for another release.\n");
  await execFileAsync("bash", [publisher.pathname, noted.distribution], { env: noted.env });
  const notedState = JSON.parse(await readFile(noted.statePath, "utf8"));
  assert.equal(
    notedState.notes,
    `Aiden Agent beta release.\n\n${warning}\n\nChanges since the previous release:`,
  );
});

test("the workflow's relative invocation reads the release's checked-in notes", async () => {
  const setup = await fixture({}, "0.62.0");
  const repoRoot = new URL("..", import.meta.url).pathname;
  const env = { ...setup.env };
  delete env.AIDEN_RELEASE_NOTES_DIR;
  await execFileAsync("bash", ["scripts/publish-github-release.sh", setup.distribution], {
    cwd: repoRoot,
    env,
  });
  const state = JSON.parse(await readFile(setup.statePath, "utf8"));
  const checkedIn = (
    await readFile(new URL("../docs/release-notes/v0.62.0.md", import.meta.url), "utf8")
  ).trim();
  assert.equal(state.createCalls, 1);
  assert.equal(
    state.notes,
    `Aiden Agent beta release.\n\n${checkedIn}\n\nChanges since the previous release:`,
  );
});

test("fails closed before upload when the release tag already exists", async () => {
  const setup = await fixture({
    exists: true,
    draft: true,
    target: "another-sha",
    assets: [{ name: "foreign.asset", size: 1 }],
  });
  await assert.rejects(
    execFileAsync("bash", [publisher.pathname, setup.distribution], { env: setup.env }),
    /already exists/u,
  );
  const state = JSON.parse(await readFile(setup.statePath, "utf8"));
  assert.equal(state.createCalls, 0);
  assert.equal(state.uploadCalls, 0);
  assert.equal(state.editCalls, 0);
});

test("fails closed before creation when release lookup remains unavailable", async () => {
  const setup = await fixture({ transientLookups: 10 });
  await assert.rejects(
    execFileAsync("bash", [publisher.pathname, setup.distribution], {
      env: {
        ...setup.env,
        AIDEN_RELEASE_RETRY_ATTEMPTS: "3",
      },
    }),
    /release lookup did not settle after 3 attempts/iu,
  );
  const state = JSON.parse(await readFile(setup.statePath, "utf8"));
  assert.equal(state.viewCalls, 3);
  assert.equal(state.createCalls, 0);
  assert.equal(state.uploadCalls, 0);
  assert.equal(state.editCalls, 0);
});

test("fails closed when an ambiguous create resolves to a foreign release", async () => {
  const setup = await fixture({ createTarget: "foreign-sha" });
  await assert.rejects(
    execFileAsync("bash", [publisher.pathname, setup.distribution], { env: setup.env }),
    /collided with a release not owned by this workflow/iu,
  );
  const state = JSON.parse(await readFile(setup.statePath, "utf8"));
  assert.equal(state.createCalls, 1);
  assert.equal(state.uploadCalls, 0);
  assert.equal(state.editCalls, 0);
});

test("rejects mismatched Linux update feeds before creating a release", async () => {
  const setup = await fixture({});
  await writeFile(path.join(setup.distribution, "latest-linux-arm64.yml"), "version: 0.30.1\n");
  await assert.rejects(
    execFileAsync("bash", [publisher.pathname, setup.distribution], { env: setup.env }),
    /does not match/u,
  );
  const state = JSON.parse(await readFile(setup.statePath, "utf8"));
  assert.equal(state.createCalls, 0);
  assert.equal(state.uploadCalls, 0);
});

const expectedReleaseAssetNames = [
  "Aiden-Agent-0.30.1-arm64-mac.zip",
  "Aiden-Agent-Beta-0.30.1-arm64.dmg",
  "Aiden-Agent-Beta-arm64.dmg",
  "Aiden-Agent-0.30.1-x86_64-linux.AppImage",
  "Aiden-Agent-0.30.1-arm64-linux.AppImage",
  "Aiden-Agent-0.30.1-amd64-linux.deb",
  "Aiden-Agent-0.30.1-arm64-linux.deb",
  "Aiden-Agent-0.30.1-x86_64-linux.rpm",
  "Aiden-Agent-0.30.1-aarch64-linux.rpm",
  "SHA256SUMS",
  "install.sh",
  "latest-mac.yml",
  "latest-linux.yml",
  "latest-linux-arm64.yml",
].toSorted();

test("split --prepare and --publish stages SHA256SUMS and byte-identical DMGs before release creation", async () => {
  const setup = await fixture({});
  await execFileAsync("bash", [publisher.pathname, setup.distribution, "--prepare"], {
    env: setup.env,
  });

  const preparedState = JSON.parse(await readFile(setup.statePath, "utf8"));
  assert.equal(preparedState.createCalls, 0);
  assert.equal(preparedState.uploadCalls, 0);
  assert.equal(preparedState.editCalls, 0);

  const versionedDmgBytes = await readFile(
    path.join(setup.distribution, "Aiden-Agent-Beta-0.30.1-arm64.dmg"),
  );
  const websiteDmgBytes = await readFile(path.join(setup.runnerTemp, "Aiden-Agent-Beta-arm64.dmg"));
  const versionedDmgDigest = createHash("sha256").update(versionedDmgBytes).digest("hex");
  const websiteDmgDigest = createHash("sha256").update(websiteDmgBytes).digest("hex");
  assert.equal(websiteDmgDigest, versionedDmgDigest);

  const checksumsRaw = await readFile(path.join(setup.distribution, "SHA256SUMS"), "utf8");
  const checksumEntries = checksumsRaw
    .trim()
    .split("\n")
    .map((line) => line.trim().split(/\s+/u));
  assert.equal(checksumEntries.length, 13);
  const checksumMap = new Map(checksumEntries.map(([digest, name]) => [name, digest]));
  assert.deepEqual([...checksumMap.keys(), "SHA256SUMS"].toSorted(), expectedReleaseAssetNames);
  assert.equal(checksumMap.get("Aiden-Agent-Beta-0.30.1-arm64.dmg"), versionedDmgDigest);
  assert.equal(checksumMap.get("Aiden-Agent-Beta-arm64.dmg"), websiteDmgDigest);

  for (const [name, recordedDigest] of checksumMap.entries()) {
    const filePath =
      name === "Aiden-Agent-Beta-arm64.dmg"
        ? path.join(setup.runnerTemp, name)
        : path.join(setup.distribution, name);
    const actualDigest = createHash("sha256")
      .update(await readFile(filePath))
      .digest("hex");
    assert.equal(recordedDigest, actualDigest, `Digest mismatch for ${name}`);
  }

  await execFileAsync("bash", [publisher.pathname, setup.distribution, "--publish"], {
    env: setup.env,
  });
  const publishedState = JSON.parse(await readFile(setup.statePath, "utf8"));
  assert.equal(publishedState.exists, true);
  assert.equal(publishedState.draft, false);
  assert.equal(publishedState.createCalls, 1);
  assert.equal(publishedState.uploadCalls, 1);
  assert.equal(publishedState.editCalls, 1);
  assert.deepEqual(
    publishedState.assets.map((asset) => asset.name).toSorted(),
    expectedReleaseAssetNames,
  );
});

test("--prepare rejects corrupted website DMG copies and --publish rejects unverified or tampered staging", async () => {
  const uncopied = await fixture({});
  await assert.rejects(
    execFileAsync("bash", [publisher.pathname, uncopied.distribution, "--publish"], {
      env: uncopied.env,
    }),
    /run --prepare first/u,
  );
  assert.equal(JSON.parse(await readFile(uncopied.statePath, "utf8")).createCalls, 0);

  const corruptCopy = await fixture({});
  const realCp = (await execFileAsync("bash", ["-c", "command -v cp"])).stdout.trim();
  const fakeCp = path.join(corruptCopy.bin, "cp");
  await writeFile(
    fakeCp,
    `#!/usr/bin/env bash\n"${realCp}" "$@"\nlast="\${!#}"\nif [[ "$last" == *Aiden-Agent-Beta-arm64.dmg ]]; then printf corrupt >> "$last"; fi\n`,
    "utf8",
  );
  await chmod(fakeCp, 0o755);
  await assert.rejects(
    execFileAsync("bash", [publisher.pathname, corruptCopy.distribution, "--prepare"], {
      env: corruptCopy.env,
    }),
    /Website DMG alias digest does not match versioned DMG/u,
  );
  assert.equal(JSON.parse(await readFile(corruptCopy.statePath, "utf8")).createCalls, 0);

  const tamperedAlias = await fixture({});
  await execFileAsync("bash", [publisher.pathname, tamperedAlias.distribution, "--prepare"], {
    env: tamperedAlias.env,
  });
  await writeFile(path.join(tamperedAlias.runnerTemp, "Aiden-Agent-Beta-arm64.dmg"), "tampered");
  await assert.rejects(
    execFileAsync("bash", [publisher.pathname, tamperedAlias.distribution, "--publish"], {
      env: tamperedAlias.env,
    }),
    /Website DMG alias digest does not match versioned DMG/u,
  );
  assert.equal(JSON.parse(await readFile(tamperedAlias.statePath, "utf8")).createCalls, 0);

  const tamperedInstaller = await fixture({});
  await execFileAsync("bash", [publisher.pathname, tamperedInstaller.distribution, "--prepare"], {
    env: tamperedInstaller.env,
  });
  await writeFile(path.join(tamperedInstaller.distribution, "install.sh"), "#!/bin/sh\nexit 1\n");
  await chmod(path.join(tamperedInstaller.distribution, "install.sh"), 0o755);
  await assert.rejects(
    execFileAsync("bash", [publisher.pathname, tamperedInstaller.distribution, "--publish"], {
      env: tamperedInstaller.env,
    }),
    /createCalls|FAILED|shasum/iu,
  );
  assert.equal(JSON.parse(await readFile(tamperedInstaller.statePath, "utf8")).createCalls, 0);
});

test("split --prepare and --publish recover an owned same-commit draft without calling gh release create", async () => {
  const setup = await fixture({
    exists: true,
    draft: true,
    target: "0123456789abcdef",
    assets: [{ name: "stale-partial.asset", size: 1 }],
  });

  await execFileAsync("bash", [publisher.pathname, setup.distribution, "--prepare"], {
    env: setup.env,
  });
  const preparedState = JSON.parse(await readFile(setup.statePath, "utf8"));
  assert.equal(preparedState.createCalls, 0);
  assert.equal(preparedState.uploadCalls, 0);
  assert.equal(preparedState.editCalls, 0);

  await execFileAsync("bash", [publisher.pathname, setup.distribution, "--publish"], {
    env: setup.env,
  });
  const publishedState = JSON.parse(await readFile(setup.statePath, "utf8"));
  assert.equal(publishedState.exists, true);
  assert.equal(publishedState.draft, false);
  assert.equal(publishedState.createCalls, 0);
  assert.equal(publishedState.uploadCalls, 1);
  assert.equal(publishedState.editCalls, 1);
  assert.equal(publishedState.latestFlag, "--latest");
  assert.deepEqual(
    publishedState.assets.map((asset) => asset.name).toSorted(),
    expectedReleaseAssetNames,
  );
});

test("rejects a foreign draft and an already-published release in both --prepare and --publish", async () => {
  const foreignDraft = await fixture({
    exists: true,
    draft: true,
    target: "other-commit-sha",
    assets: [{ name: "foreign.asset", size: 1 }],
  });
  await assert.rejects(
    execFileAsync("bash", [publisher.pathname, foreignDraft.distribution, "--prepare"], {
      env: foreignDraft.env,
    }),
    /already exists/u,
  );
  await assert.rejects(
    execFileAsync("bash", [publisher.pathname, foreignDraft.distribution, "--publish"], {
      env: foreignDraft.env,
    }),
    /already exists/u,
  );

  const publishedRelease = await fixture({
    exists: true,
    draft: false,
    target: "0123456789abcdef",
    assets: [{ name: "published.asset", size: 1 }],
  });
  await assert.rejects(
    execFileAsync("bash", [publisher.pathname, publishedRelease.distribution, "--prepare"], {
      env: publishedRelease.env,
    }),
    /already exists/u,
  );
  await assert.rejects(
    execFileAsync("bash", [publisher.pathname, publishedRelease.distribution, "--publish"], {
      env: publishedRelease.env,
    }),
    /already exists/u,
  );
});

test("guards --latest by SemVer so maintenance releases pass --latest=false and newer or equal releases pass --latest", async () => {
  const maintenance = await fixture({
    latestTag: "v0.71.0",
    transientLatestLookups: 1,
  });
  await execFileAsync("bash", [publisher.pathname, maintenance.distribution], {
    env: maintenance.env,
  });
  const maintenanceState = JSON.parse(await readFile(maintenance.statePath, "utf8"));
  assert.equal(maintenanceState.latestFlag, "--latest=false");
  assert.equal(maintenanceState.latestTag, "v0.71.0");
  assert.equal(maintenanceState.latestViewCalls, 2);

  const equalRetry = await fixture({
    latestTag: "v0.30.1",
  });
  await execFileAsync("bash", [publisher.pathname, equalRetry.distribution], {
    env: equalRetry.env,
  });
  const equalState = JSON.parse(await readFile(equalRetry.statePath, "utf8"));
  assert.equal(equalState.latestFlag, "--latest");

  const newer = await fixture({
    latestTag: "v0.30.0",
  });
  await execFileAsync("bash", [publisher.pathname, newer.distribution], {
    env: newer.env,
  });
  const newerState = JSON.parse(await readFile(newer.statePath, "utf8"));
  assert.equal(newerState.latestFlag, "--latest");
  assert.equal(newerState.latestTag, "v0.30.1");

  const stableOverPrerelease = await fixture({ latestTag: "v0.30.1-rc.1" });
  await execFileAsync("bash", [publisher.pathname, stableOverPrerelease.distribution], {
    env: stableOverPrerelease.env,
  });
  const stableOverPrereleaseState = JSON.parse(
    await readFile(stableOverPrerelease.statePath, "utf8"),
  );
  assert.equal(stableOverPrereleaseState.latestFlag, "--latest");

  const olderThanPrerelease = await fixture({ latestTag: "v0.30.2-rc.1" });
  await execFileAsync("bash", [publisher.pathname, olderThanPrerelease.distribution], {
    env: olderThanPrerelease.env,
  });
  const olderThanPrereleaseState = JSON.parse(
    await readFile(olderThanPrerelease.statePath, "utf8"),
  );
  assert.equal(olderThanPrereleaseState.latestFlag, "--latest=false");
  assert.equal(olderThanPrereleaseState.latestTag, "v0.30.2-rc.1");
  // Verify invalid SemVer latest tag fails closed before calling gh release edit.
  const invalidLatest = await fixture({
    latestTag: "not-a-semver",
  });
  await assert.rejects(
    execFileAsync("bash", [publisher.pathname, invalidLatest.distribution], {
      env: invalidLatest.env,
    }),
    /Unable to compare release version/u,
  );
  const invalidState = JSON.parse(await readFile(invalidLatest.statePath, "utf8"));
  assert.equal(invalidState.editCalls, 0);

  const unavailableLatest = await fixture({
    transientLatestLookups: 10,
  });
  await assert.rejects(
    execFileAsync("bash", [publisher.pathname, unavailableLatest.distribution], {
      env: {
        ...unavailableLatest.env,
        AIDEN_RELEASE_RETRY_ATTEMPTS: "2",
      },
    }),
    /latest release lookup did not settle after 2 attempts/iu,
  );
  const unavailableState = JSON.parse(await readFile(unavailableLatest.statePath, "utf8"));
  assert.equal(unavailableState.latestViewCalls, 2);
  assert.equal(unavailableState.editCalls, 0);
});

test("falls back to the highest published release when no release is marked latest", async () => {
  const downgrade = await fixture({
    latestTag: "",
    transientListLookups: 1,
    releaseList: [
      { tagName: "v0.71.0", isPrerelease: false },
      { tagName: "v0.72.0-rc.1", isPrerelease: true },
    ],
  });
  await execFileAsync("bash", [publisher.pathname, downgrade.distribution], {
    env: downgrade.env,
  });
  const downgradeState = JSON.parse(await readFile(downgrade.statePath, "utf8"));
  assert.equal(downgradeState.latestFlag, "--latest=false");
  assert.equal(downgradeState.latestTag, "");
  assert.equal(downgradeState.listCalls, 2);

  const newer = await fixture({
    latestTag: "",
    releaseList: [
      { tagName: "v0.30.0", isPrerelease: false },
      { tagName: "v0.30.1-rc.1", isPrerelease: true },
    ],
  });
  await execFileAsync("bash", [publisher.pathname, newer.distribution], { env: newer.env });
  const newerState = JSON.parse(await readFile(newer.statePath, "utf8"));
  assert.equal(newerState.latestFlag, "--latest");
  assert.equal(newerState.latestTag, "v0.30.1");

  const listUnavailable = await fixture({
    latestTag: "",
    transientListLookups: 10,
  });
  await assert.rejects(
    execFileAsync("bash", [publisher.pathname, listUnavailable.distribution], {
      env: { ...listUnavailable.env, AIDEN_RELEASE_RETRY_ATTEMPTS: "2" },
    }),
    /release list lookup did not settle after 2 attempts/iu,
  );
  const listUnavailableState = JSON.parse(await readFile(listUnavailable.statePath, "utf8"));
  assert.equal(listUnavailableState.listCalls, 2);
  assert.equal(listUnavailableState.editCalls, 0);
});

test("requires RELEASE_TAG and RELEASE_VERSION to describe the same release", async () => {
  const setup = await fixture({});
  await assert.rejects(
    execFileAsync("bash", [publisher.pathname, setup.distribution], {
      env: { ...setup.env, RELEASE_TAG: "v0.30.2" },
    }),
    /RELEASE_TAG \(v0\.30\.2\) must match v\$RELEASE_VERSION \(v0\.30\.1\)/u,
  );
  const state = JSON.parse(await readFile(setup.statePath, "utf8"));
  assert.equal(state.viewCalls, 0);
  assert.equal(state.createCalls, 0);
  assert.equal(state.uploadCalls, 0);
  assert.equal(state.editCalls, 0);
});
