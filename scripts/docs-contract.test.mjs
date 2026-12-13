/* global process, URL */
import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { existsSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, relative, resolve, sep } from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const read = (path) => readFileSync(join(root, path), "utf8");
const manifest = JSON.parse(read("package.json"));

function markdownTargets(text) {
  return [...text.matchAll(/\[[^\]]*\]\(([^)\s]+)\)/gu)]
    .map((match) => match[1].split("#")[0])
    .filter((target) => target && !target.includes("://") && !target.startsWith("#"));
}

// Resolves linked markdown paths against a directory and keeps only files
// inside it, so ../docs/README.md and anchors cannot count as playbook links.
function linkedFiles(readmePath, fromDir) {
  const linked = new Set();
  for (const target of markdownTargets(read(readmePath))) {
    const absolute = resolve(root, fromDir, target);
    if (absolute.startsWith(join(root, fromDir) + sep) && absolute.endsWith(".md")) {
      linked.add(relative(root, absolute));
    }
  }
  return linked;
}

function validateBlameIgnoreRevs(content, repoDir) {
  const lines = content.split(/\r?\n/u);
  const shas = [];
  for (let index = 0; index < lines.length; index += 1) {
    const trimmed = lines[index].trim();
    if (!trimmed || trimmed.startsWith("#")) {
      continue;
    }
    assert.match(
      trimmed,
      /^[0-9a-f]{40}$/u,
      `.git-blame-ignore-revs:${index + 1} must be a 40-character lowercase hex commit SHA, got ${JSON.stringify(trimmed)}`,
    );
    const inspected = spawnSync("git", ["cat-file", "-p", trimmed], {
      cwd: repoDir,
      encoding: "utf8",
    });
    assert.ifError(inspected.error);
    assert.equal(
      inspected.status,
      0,
      `.git-blame-ignore-revs:${index + 1} commit ${trimmed} could not be resolved via git cat-file -p: ${inspected.stderr}`,
    );
    const headerLines = [];
    for (const headerLine of inspected.stdout.split("\n")) {
      if (headerLine === "") break;
      headerLines.push(headerLine);
    }
    assert.ok(
      headerLines.some((headerLine) => /^tree [0-9a-f]{40}$/u.test(headerLine)),
      `.git-blame-ignore-revs:${index + 1} object ${trimmed} is not a commit`,
    );
    const parentCount = headerLines.filter((headerLine) =>
      /^parent [0-9a-f]{40}$/u.test(headerLine),
    ).length;
    assert.ok(
      parentCount <= 1,
      `.git-blame-ignore-revs:${index + 1} commit ${trimmed} is a merge commit (${parentCount} parents) and must not be listed`,
    );
    shas.push(trimmed);
  }
  assert.ok(shas.length > 0, ".git-blame-ignore-revs must list at least one commit SHA");
  return shas;
}

test(".git-blame-ignore-revs lists only valid 40-hex non-merge commit SHAs", () => {
  validateBlameIgnoreRevs(read(".git-blame-ignore-revs"), root);
});

test(".git-blame-ignore-revs validator rejects abbreviated SHAs, missing objects, and merge commits", (t) => {
  const scratch = mkdtempSync(join(tmpdir(), "aiden-blame-ignore-"));
  t.after(() => rmSync(scratch, { recursive: true, force: true }));
  const gitEnv = {
    ...process.env,
    GIT_CONFIG_GLOBAL: "/dev/null",
    GIT_CONFIG_SYSTEM: "/dev/null",
    GIT_AUTHOR_NAME: "Test User",
    GIT_AUTHOR_EMAIL: "test@example.com",
    GIT_COMMITTER_NAME: "Test User",
    GIT_COMMITTER_EMAIL: "test@example.com",
  };
  for (const key of [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_COMMON_DIR",
    "GIT_PREFIX",
    "GIT_QUARANTINE_PATH",
  ]) {
    delete gitEnv[key];
  }
  const git = (args) =>
    execFileSync("git", args, { cwd: scratch, env: gitEnv, encoding: "utf8" }).trim();

  git(["init", "-b", "main"]);
  writeFileSync(join(scratch, "a.txt"), "base\n", "utf8");
  git(["add", "a.txt"]);
  git(["commit", "-m", "base"]);
  const baseSha = git(["rev-parse", "HEAD"]);

  git(["checkout", "-b", "side"]);
  writeFileSync(join(scratch, "b.txt"), "side\n", "utf8");
  git(["add", "b.txt"]);
  git(["commit", "-m", "side"]);

  git(["checkout", "main"]);
  writeFileSync(join(scratch, "c.txt"), "main\n", "utf8");
  git(["add", "c.txt"]);
  git(["commit", "-m", "main"]);
  git(["merge", "--no-ff", "side", "-m", "merge side"]);
  const mergeSha = git(["rev-parse", "HEAD"]);

  assert.deepEqual(validateBlameIgnoreRevs(`# comment\n${baseSha}\n`, scratch), [baseSha]);
  assert.throws(
    () => validateBlameIgnoreRevs(`${baseSha.slice(0, 12)}\n`, scratch),
    /40-character lowercase hex/u,
  );
  assert.throws(
    () => validateBlameIgnoreRevs(`${"f".repeat(40)}\n`, scratch),
    /could not be resolved/u,
  );
  assert.throws(() => validateBlameIgnoreRevs(`${mergeSha}\n`, scratch), /merge commit/u);
});

test(".memory playbooks are exactly the set indexed by .memory/README.md", () => {
  const tracked = execFileSync("git", ["ls-files", "-z", "--", ".memory"], {
    cwd: root,
    encoding: "utf8",
  })
    .split("\0")
    .filter((file) => file.endsWith(".md"))
    .sort();
  assert.ok(tracked.length > 1, "expected tracked .memory playbooks");
  const indexed = linkedFiles(".memory/README.md", ".memory");
  indexed.add(".memory/README.md");
  assert.deepEqual(tracked, [...indexed].sort());
});

test("docs/plans is fully indexed, unarchived, and its status line matches code", () => {
  const plansDir = join(root, "docs/plans");
  const plans = readdirSync(plansDir, { withFileTypes: true })
    .filter((entry) => entry.isFile() && entry.name.endsWith(".md") && entry.name !== "README.md")
    .map((entry) => `docs/plans/${entry.name}`)
    .sort();
  assert.ok(plans.length > 0, "expected plan files");

  const linked = linkedFiles("docs/plans/README.md", "docs/plans");
  for (const plan of plans)
    assert.ok(linked.has(plan), `${plan} is not linked from docs/plans/README.md`);
  for (const target of markdownTargets(read("docs/plans/README.md"))) {
    if (!target.endsWith(".md")) continue;
    const absolute = resolve(root, "docs/plans", target);
    assert.ok(existsSync(absolute), `docs/plans/README.md links missing ${target}`);
  }

  assert.equal(
    existsSync(join(plansDir, "completed")),
    false,
    "docs/plans/completed must not exist",
  );

  const status = read("docs/plans/README.md");
  const version = status.match(/Last refreshed[^\n]*`v(\d+\.\d+\.\d+)`/u)?.[1];
  assert.equal(version, manifest.version, "Last refreshed version must equal package.json version");

  const piPin = status.match(/Pi `(\d+\.\d+\.\d+)`/u)?.[1];
  assert.ok(piPin, "docs/plans/README.md must state the Pi pin");
  const rootPiPins = Object.entries({
    ...manifest.dependencies,
    ...manifest.devDependencies,
    ...manifest.optionalDependencies,
  }).filter(([name]) => name.startsWith("@earendil-works/pi-"));
  assert.ok(rootPiPins.length > 0);
  for (const [name, pin] of rootPiPins) {
    assert.match(pin, /^\d+\.\d+\.\d+$/u, `${name} must be an exact semver pin`);
    assert.equal(piPin, pin, `docs/plans/README.md Pi pin must match ${name}`);
  }

  const documentedRevision = Number(status.match(/Remote API revision (\d+)/u)?.[1]);
  assert.ok(
    Number.isInteger(documentedRevision),
    "docs/plans/README.md must state the Remote API revision",
  );
  const protocolUrl = new URL("../main/services/aiden-remote-protocol.ts", import.meta.url).href;
  const probe = `import * as protocol from ${JSON.stringify(protocolUrl)};
const revisions = Object.entries(protocol)
  .filter(([name, value]) => name.startsWith("AIDEN_REMOTE_") && name.endsWith("_CONTRACT_REVISION") && typeof value === "number")
  .map(([, value]) => value);
process.stdout.write(JSON.stringify(revisions));`;
  const revisions = JSON.parse(
    execFileSync(process.execPath, ["--import", "tsx", "--input-type=module", "-e", probe], {
      cwd: root,
      encoding: "utf8",
    }),
  );
  assert.ok(revisions.length > 0, "expected Remote contract revision constants");
  assert.equal(
    documentedRevision,
    Math.max(...revisions),
    "Remote API revision must equal the newest constant",
  );
});

function yamlBlockItems(text, key) {
  const lines = text.split("\n");
  const items = [];
  let keyIndent = null;
  for (const line of lines) {
    if (keyIndent !== null) {
      if (!line.trim()) continue;
      const indent = line.match(/^\s*/u)[0].length;
      if (indent > keyIndent) {
        items.push(line.trim());
        continue;
      }
      keyIndent = null;
    }
    const single = line.match(/^(\s*)[A-Za-z-]+:\s+(?!\|\s*$)(\S.*)$/u);
    if (single && line.trim().startsWith(`${key}:`)) items.push(single[2].trim());
    const match = line.match(/^(\s*)[A-Za-z-]+:\s*\|\s*$/u);
    if (match && line.trim().startsWith(`${key}:`)) keyIndent = match[1].length;
  }
  return items;
}

function fencedVerificationBlocks(text) {
  return [...text.matchAll(/```[^\n]*\n([\s\S]*?)```/gu)]
    .map((match) => match[1])
    .filter((block) => block.includes("gh attestation verify"));
}

function globMatcher(glob, { anchored = false } = {}) {
  const escaped = glob.replace(/[.+^${}()|[\]\\]/gu, "\\$&").replace(/\*/gu, "[^\\s`'\"()]*");
  return new RegExp(anchored ? `^${escaped}$` : escaped, "u");
}

// Resolves the `for subject in ...; do` list that feeds `gh attestation verify
// "$subject"` in each fenced block, substituting the block's `name=value`
// assignments, and returns the basename of every verified path.
function verifiedBasenames(block) {
  const vars = new Map(
    [...block.matchAll(/^\s*([A-Za-z_]\w*)=(\S+)\s*$/gmu)].map(([, name, value]) => [
      name,
      value.replace(/^["']|["']$/gu, ""),
    ]),
  );
  const loop = block.match(/for\s+subject\s+in\s+([^;\n]+);\s*do/u);
  if (!loop || !/gh attestation verify\s+"\$subject"/u.test(block)) return [];
  return loop[1]
    .trim()
    .split(/\s+/u)
    .map((token) =>
      token
        .replace(/"?\$\{?([A-Za-z_]\w*)\}?"?/gu, (_, name) => vars.get(name) ?? "")
        .replace(/["']/gu, ""),
    )
    .map((path) => path.split("/").pop())
    .filter(Boolean);
}

const isChecksum = (basename) => basename === "SHA256SUMS" || basename.endsWith(".sha256");

// `exampleArtifact` docs verify the checksum file plus one example asset held in
// a variable and name the remaining assets in prose; every other doc must loop
// over each attested deliverable explicitly.
function assertSubjectsDocumented(workflow, doc, subjects, { exampleArtifact = false } = {}) {
  const text = read(doc);
  const verified = fencedVerificationBlocks(text).flatMap(verifiedBasenames);
  assert.ok(
    verified.length > 0,
    `${doc} must keep a fenced "for subject in ...; do gh attestation verify "$subject"" block`,
  );
  const covered = (basename) =>
    verified.some((item) => globMatcher(basename, { anchored: true }).test(item));
  const basenames = subjects.map((subject) => {
    const basename = subject.split("/").pop();
    assert.ok(
      basename && basename !== "*",
      `${workflow} has an unparseable subject-path: ${subject}`,
    );
    return basename;
  });
  if (exampleArtifact) {
    assert.ok(
      basenames.some((b) => isChecksum(b) && covered(b)),
      `${doc} must verify the attested checksum file`,
    );
    assert.ok(
      basenames.some((b) => !isChecksum(b) && covered(b)),
      `${doc} must verify at least one attested release asset`,
    );
    for (const basename of basenames) {
      assert.ok(
        covered(basename) || globMatcher(basename).test(text),
        `${doc} does not name the attested ${basename}`,
      );
    }
    return;
  }
  for (const basename of basenames) {
    assert.ok(
      covered(basename),
      `${doc} does not verify the attested ${basename} in its gh attestation verify loop`,
    );
  }
}

// The workflows currently publish 13 subject-path globs; the release contract's
// 16-deliverable count is enforced by scripts/check-ci-policy.test.mjs.
test("every attested workflow deliverable has a verification command in the owning docs", () => {
  const releaseSubjects = yamlBlockItems(read(".github/workflows/release.yml"), "subject-path");
  const serverSubjects = yamlBlockItems(
    read(".github/workflows/server-bundle.yml"),
    "subject-path",
  );
  const androidSubjects = yamlBlockItems(read(".github/workflows/ci.yml"), "subject-path");

  assert.ok(releaseSubjects.length >= 9, "expected the release assets to be attested");
  assert.ok(
    serverSubjects.length >= 2,
    "expected the server bundle and its checksums to be attested",
  );
  assert.ok(
    androidSubjects.length >= 2,
    "expected the Android APK and its checksum to be attested",
  );

  assertSubjectsDocumented("release.yml", "docs/releasing.md", releaseSubjects, {
    exampleArtifact: true,
  });
  assertSubjectsDocumented("server-bundle.yml", "packages/cli/README.md", serverSubjects);
  assertSubjectsDocumented("ci.yml", "docs/development.md", androidSubjects);

  // Linux users read docs/linux.md, so its install section must name every
  // Linux release asset and the installer/checksum pair.
  const linuxSubjects = releaseSubjects.filter(
    (subject) =>
      subject.includes("linux-distribution/") ||
      /(?:^|\/)(?:install\.sh|SHA256SUMS)$/u.test(subject),
  );
  assert.ok(linuxSubjects.length >= 6, "expected Linux release assets");
  assert.match(
    read("docs/linux.md"),
    /\[Release artifact provenance\]\(releasing\.md#linux-package-provenance\)/u,
    "docs/linux.md must link the release provenance section",
  );
  assertSubjectsDocumented("release.yml", "docs/linux.md", linuxSubjects);
});
