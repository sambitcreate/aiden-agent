import assert from "node:assert/strict";
import { access, copyFile, mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

import remarkGfm from "remark-gfm";
import remarkParse from "remark-parse";
import { unified } from "unified";

import {
  EXPECTED_VERSIONS,
  PATCH_TARGETS,
  patchMicromarkLinearTime,
  patchTargetSource,
} from "./patch-micromark-linear-time.mjs";

const repositoryRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");

function revertToUpstream(source, replacements) {
  let result = source;
  for (const [before, after] of replacements) {
    if (result.includes(after)) {
      result = result.replace(after, before);
    }
  }
  return result;
}

async function createUpstreamFixture(t) {
  const root = await mkdtemp(path.join(os.tmpdir(), "aiden-micromark-patch-"));
  t.after(() => rm(root, { recursive: true, force: true }));

  const snapshots = new Map();

  for (const target of PATCH_TARGETS) {
    const srcPkgRoot = path.join(repositoryRoot, "node_modules", target.pkg);
    const dstPkgRoot = path.join(root, "node_modules", target.pkg);
    await mkdir(dstPkgRoot, { recursive: true });
    await copyFile(path.join(srcPkgRoot, "package.json"), path.join(dstPkgRoot, "package.json"));

    for (const fileSpec of target.files) {
      const srcFile = path.join(srcPkgRoot, fileSpec.relativePath);
      const dstFile = path.join(dstPkgRoot, fileSpec.relativePath);
      await mkdir(path.dirname(dstFile), { recursive: true });
      const installed = await readFile(srcFile, "utf8");
      const upstream = revertToUpstream(installed, fileSpec.replacements);
      await writeFile(dstFile, upstream);
      snapshots.set(dstFile, upstream);
    }
  }

  return { root, snapshots };
}

async function assertUnchanged(snapshots) {
  for (const [filePath, expected] of snapshots) {
    assert.equal(
      await readFile(filePath, "utf8"),
      expected,
      `Expected ${filePath} to be untouched`,
    );
  }
}

test("patches all micromark and GFM entry points, clears Vite cache, and remains idempotent", async (t) => {
  const { root, snapshots } = await createUpstreamFixture(t);
  const viteCacheDir = path.join(root, "node_modules", ".vite");
  await mkdir(viteCacheDir, { recursive: true });
  await writeFile(path.join(viteCacheDir, "stale.json"), "{}");

  const first = await patchMicromarkLinearTime(root);
  assert.deepEqual(first, { changed: true, patchedFiles: 6 });

  await assert.rejects(access(viteCacheDir), { code: "ENOENT" });

  for (const target of PATCH_TARGETS) {
    for (const fileSpec of target.files) {
      const filePath = path.join(root, "node_modules", target.pkg, fileSpec.relativePath);
      const patched = await readFile(filePath, "utf8");
      assert.notEqual(patched, snapshots.get(filePath));
      assert.equal(patchTargetSource(patched, fileSpec.replacements), patched);
    }
  }

  await mkdir(viteCacheDir, { recursive: true });
  const second = await patchMicromarkLinearTime(root);
  assert.deepEqual(second, { changed: false, patchedFiles: 0 });
  await access(viteCacheDir);
});

test("rejects version mismatch on any pinned package without partial writes", async (t) => {
  for (const pkg of Object.keys(EXPECTED_VERSIONS)) {
    const { root, snapshots } = await createUpstreamFixture(t);
    const manifestPath = path.join(root, "node_modules", pkg, "package.json");
    const manifest = JSON.parse(await readFile(manifestPath, "utf8"));
    await writeFile(manifestPath, `${JSON.stringify({ ...manifest, version: "99.0.0" })}\n`);

    await assert.rejects(
      patchMicromarkLinearTime(root),
      new RegExp(`Expected ${pkg} ${EXPECTED_VERSIONS[pkg].replaceAll(".", "\\.")}`, "u"),
    );
    await assertUnchanged(snapshots);
  }
});

test("rejects upstream source drift without writing partial edits to earlier packages", async (t) => {
  const { root, snapshots } = await createUpstreamFixture(t);
  const lastTarget = PATCH_TARGETS[PATCH_TARGETS.length - 1];
  const lastFile = lastTarget.files[lastTarget.files.length - 1];
  const driftPath = path.join(root, "node_modules", lastTarget.pkg, lastFile.relativePath);
  const drifted = (await readFile(driftPath, "utf8")).replace(
    "function previousUnbalanced(events)",
    "function previousUnbalancedDrifted(events)",
  );
  await writeFile(driftPath, drifted);
  snapshots.set(driftPath, drifted);

  await assert.rejects(patchMicromarkLinearTime(root), /changed unexpectedly/u);
  await assertUnchanged(snapshots);
});

function createGfmParser() {
  return unified().use(remarkParse).use(remarkGfm);
}

function buildGfmTable(rows) {
  const lines = ["| Col A | Col B | Col C | Col D |", "| :--- | :---: | ---: | --- |"];
  for (let i = 0; i < rows; i++) {
    lines.push(`| row-${i} | **val-${i}** | item-${i} | https://example.com/${i} |`);
  }
  return lines.join("\n");
}

function buildUnclosedBracketProse(words) {
  const parts = ["[unclosed"];
  for (let i = 0; i < words; i++) {
    parts.push(`word${i}`);
  }
  parts.push("https://example.com/tail");
  return parts.join(" ");
}

function collectNodesByType(node, type, out = []) {
  if (node && typeof node === "object") {
    if (node.type === type) out.push(node);
    if (Array.isArray(node.children)) {
      for (const child of node.children) collectNodesByType(child, type, out);
    }
  }
  return out;
}

test("preserves standard GFM table, autolink, balanced bracket, and nested bracket AST semantics", () => {
  const parser = createGfmParser();

  const tableAst = parser.parse(buildGfmTable(3));
  assert.equal(tableAst.children.length, 1);
  const table = tableAst.children[0];
  assert.equal(table.type, "table");
  assert.deepEqual(table.align, ["left", "center", "right", null]);
  assert.equal(table.children.length, 4);
  assert.equal(collectNodesByType(table, "link").length, 3);

  const autolinkAst = parser.parse(
    "Visit https://example.org/a, www.example.org, or contact@example.org today.",
  );
  const autolinks = collectNodesByType(autolinkAst, "link");
  assert.deepEqual(
    autolinks.map((node) => node.url),
    ["https://example.org/a", "http://www.example.org", "mailto:contact@example.org"],
  );

  // Closing a link must re-enable autolinks afterward.
  const balancedAst = parser.parse(
    "[label](https://balanced.example.com) https://after.example.org",
  );
  assert.deepEqual(
    collectNodesByType(balancedAst, "link").map((node) => node.url),
    ["https://balanced.example.com", "https://after.example.org"],
  );

  // A URL inside a link label must not turn into a nested autolink and break the outer link.
  const labelUrlAst = parser.parse("[https://label.example.com](https://target.example.com)");
  assert.deepEqual(
    collectNodesByType(labelUrlAst, "link").map((node) => node.url),
    ["https://target.example.com"],
  );

  // Closing an inner link while an outer `[` remains unclosed still preserves both links.
  const nestedAst = parser.parse(
    "[outer [inner](https://inner.example.com) https://still-inside.example.org",
  );
  assert.deepEqual(
    collectNodesByType(nestedAst, "link").map((node) => node.url),
    ["https://inner.example.com", "https://still-inside.example.org"],
  );

  // Adjacent data runs must merge into a single text node with intact content.
  const textAst = parser.parse("alpha!beta?gamma:delta;epsilon");
  assert.equal(textAst.children[0].children.length, 1);
  assert.equal(textAst.children[0].children[0].type, "text");
  assert.equal(textAst.children[0].children[0].value, "alpha!beta?gamma:delta;epsilon");
});

test("parses large GFM tables and long unclosed-bracket prose in linear time without stalls", () => {
  const parser = createGfmParser();

  // Warm up JIT.
  parser.parse(buildGfmTable(50));
  parser.parse(buildUnclosedBracketProse(100));

  const table500 = buildGfmTable(500);
  const table2000 = buildGfmTable(2000);

  const tTable500Start = performance.now();
  const ast500 = parser.parse(table500);
  const table500Ms = performance.now() - tTable500Start;

  const tTable2000Start = performance.now();
  const ast2000 = parser.parse(table2000);
  const table2000Ms = performance.now() - tTable2000Start;

  assert.equal(ast500.children[0].type, "table");
  assert.equal(ast500.children[0].children.length, 501);
  assert.equal(ast2000.children[0].type, "table");
  assert.equal(ast2000.children[0].children.length, 2001);
  assert.equal(ast2000.children[0].children[2000].children.length, 4);
  assert.equal(collectNodesByType(ast2000.children[0].children[2000], "link").length, 1);
  assert.ok(
    table2000Ms < 5000,
    `Expected 2000-row GFM table to parse without stalling (took ${table2000Ms.toFixed(1)}ms; 500-row took ${table500Ms.toFixed(1)}ms)`,
  );
  assert.ok(
    table2000Ms / Math.max(table500Ms, 1) < 9,
    `Expected near-linear GFM table scaling for 4x rows (500=${table500Ms.toFixed(1)}ms, 2000=${table2000Ms.toFixed(1)}ms)`,
  );

  const bracket1000 = buildUnclosedBracketProse(1000);
  const bracket4000 = buildUnclosedBracketProse(4000);

  const tBracket1000Start = performance.now();
  const bracketAst1000 = parser.parse(bracket1000);
  const bracket1000Ms = performance.now() - tBracket1000Start;

  const tBracket4000Start = performance.now();
  const bracketAst4000 = parser.parse(bracket4000);
  const bracket4000Ms = performance.now() - tBracket4000Start;

  assert.deepEqual(
    collectNodesByType(bracketAst1000, "link").map((node) => node.url),
    ["https://example.com/tail"],
  );
  assert.deepEqual(
    collectNodesByType(bracketAst4000, "link").map((node) => node.url),
    ["https://example.com/tail"],
  );
  assert.ok(
    bracket4000Ms < 1500,
    `Expected 4000-word unclosed-bracket prose to parse without stalling (took ${bracket4000Ms.toFixed(1)}ms; 1000-word took ${bracket1000Ms.toFixed(1)}ms)`,
  );
  assert.ok(
    bracket4000Ms / Math.max(bracket1000Ms, 1) < 9,
    `Expected near-linear unclosed-bracket scaling for 4x words (1000=${bracket1000Ms.toFixed(1)}ms, 4000=${bracket4000Ms.toFixed(1)}ms)`,
  );
});
