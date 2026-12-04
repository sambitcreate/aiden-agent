/* global process, URL */
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { existsSync, readdirSync, readFileSync } from "node:fs";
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

test(".memory playbooks are exactly the set indexed by .memory/README.md", () => {
  const tracked = execFileSync("git", ["ls-files", "-z", "--", ".memory"], { cwd: root, encoding: "utf8" })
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
  for (const plan of plans) assert.ok(linked.has(plan), `${plan} is not linked from docs/plans/README.md`);
  for (const target of markdownTargets(read("docs/plans/README.md"))) {
    if (!target.endsWith(".md")) continue;
    const absolute = resolve(root, "docs/plans", target);
    assert.ok(existsSync(absolute), `docs/plans/README.md links missing ${target}`);
  }

  assert.equal(existsSync(join(plansDir, "completed")), false, "docs/plans/completed must not exist");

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
  assert.ok(Number.isInteger(documentedRevision), "docs/plans/README.md must state the Remote API revision");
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
  assert.equal(documentedRevision, Math.max(...revisions), "Remote API revision must equal the newest constant");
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

function globMatcher(glob) {
  const escaped = glob.replace(/[.+^${}()|[\]\\]/gu, "\\$&").replace(/\*/gu, "[^\\s`'\"()]*");
  return new RegExp(escaped, "u");
}

function fencedVerificationBlocks(text) {
  return [...text.matchAll(/```[^\n]*\n([\s\S]*?)```/gu)]
    .map((match) => match[1])
    .filter((block) => block.includes("gh attestation verify"));
}

function assertSubjectsDocumented(workflow, doc, subjects, { requireBlock = true } = {}) {
  const text = read(doc);
  assert.ok(text.includes("gh attestation verify"), `${doc} must contain its verification commands`);
  const blocks = fencedVerificationBlocks(text);
  if (requireBlock) {
    assert.ok(blocks.length > 0, `${doc} must keep a fenced gh attestation verify command block`);
  }
  // The command block is variable-driven ($checksums/$artifact); the asset
  // table elsewhere in the doc names each deliverable. Require the block and
  // the name, so a doc that only mentions the command in prose fails.
  const haystack = text;
  for (const subject of subjects) {
    const basename = subject.split("/").pop();
    assert.ok(basename && basename !== "*", `${workflow} has an unparseable subject-path: ${subject}`);
    assert.match(haystack, globMatcher(basename), `${doc} does not mention the attested ${basename}`);
  }
}

// The workflows currently publish 13 subject-path globs; the release contract's
// 16-deliverable count is enforced by scripts/check-ci-policy.test.mjs.
test("every attested workflow deliverable has a verification command in the owning docs", () => {
  const releaseSubjects = yamlBlockItems(read(".github/workflows/release.yml"), "subject-path");
  const serverSubjects = yamlBlockItems(read(".github/workflows/server-bundle.yml"), "subject-path");
  const androidSubjects = yamlBlockItems(read(".github/workflows/ci.yml"), "subject-path");

  assert.ok(releaseSubjects.length >= 9, "expected the release assets to be attested");
  assert.ok(serverSubjects.length >= 2, "expected the server bundle and its checksums to be attested");
  assert.ok(androidSubjects.length >= 2, "expected the Android APK and its checksum to be attested");

  assertSubjectsDocumented("release.yml", "docs/releasing.md", releaseSubjects);
  assertSubjectsDocumented("server-bundle.yml", "packages/cli/README.md", serverSubjects);
  assertSubjectsDocumented("ci.yml", "docs/development.md", androidSubjects);

  // Linux users read docs/linux.md, so its install section must name every
  // Linux release asset and the installer/checksum pair.
  const linuxSubjects = releaseSubjects.filter(
    (subject) => subject.includes("linux-distribution/") || /(?:^|\/)(?:install\.sh|SHA256SUMS)$/u.test(subject),
  );
  assert.ok(linuxSubjects.length >= 6, "expected Linux release assets");
  assert.match(
    read("docs/linux.md"),
    /\[Release artifact provenance\]\(releasing\.md#linux-package-provenance\)/u,
    "docs/linux.md must link the release provenance section",
  );
  assertSubjectsDocumented("release.yml", "docs/linux.md", linuxSubjects);
});
