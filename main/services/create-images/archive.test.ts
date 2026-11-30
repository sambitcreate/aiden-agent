import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { mkdtemp, rm } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import test, { type TestContext } from "node:test";
import type { WorkflowDocV1 } from "../../../renderer/shared/images/schema.js";
import { StudioAssetStore } from "../studio-assets/store.js";
import { fakeThumbnailer, pngBytes } from "../studio-assets/test-fixture.js";
import {
  ARCHIVE_LIMITS,
  ArchiveError,
  buildZipArchive,
  exportWorkflowArchive,
  importWorkflowArchive,
} from "./archive.js";

async function openAssets(t: TestContext): Promise<StudioAssetStore> {
  const dir = await mkdtemp(path.join(os.tmpdir(), "aiden-archive-test-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const store = new StudioAssetStore({ root: () => path.join(dir, "assets"), thumbnailer: fakeThumbnailer().thumbnailer });
  await store.initialize();
  t.after(() => store.close());
  return store;
}

function sampleWorkflow(inputAssetId: string, annotationAssetId: string): WorkflowDocV1 {
  return {
    schemaVersion: 1,
    id: "wf-archive",
    title: "Annotated Studio",
    revision: 3,
    createdAt: 1_000,
    updatedAt: 2_000,
    viewport: { x: 10, y: 20, zoom: 1 },
    settings: { concurrency: 2 },
    nodes: [
      { id: "grp", type: "group", position: { x: 0, y: 0 }, dimensions: { width: 800, height: 500 }, data: { label: "Edit", color: "blue" } },
      { id: "img", type: "image-input", parentId: "grp", position: { x: 40, y: 60 }, data: { assetId: inputAssetId, label: "Source" } },
      {
        id: "ann",
        type: "annotation",
        parentId: "grp",
        position: { x: 300, y: 60 },
        data: { annotatedAssetId: annotationAssetId, mode: "mask", strokesJson: '[{"tool":"brush"}]' },
      },
      { id: "p", type: "prompt", parentId: "grp", position: { x: 300, y: 260 }, data: { text: "Replace sky with aurora" } },
      {
        id: "g",
        type: "generate-image",
        position: { x: 600, y: 120 },
        data: { model: { provider: "openrouter", id: "google/gemini-3.1-flash-image" }, count: 1, aspectRatio: "16:9" },
      },
      { id: "o", type: "output", position: { x: 920, y: 120 }, data: {} },
    ],
    edges: [
      { id: "e1", source: "img", sourcePort: "image", target: "ann", targetPort: "source" },
      { id: "e2", source: "ann", sourcePort: "image", target: "g", targetPort: "references" },
      { id: "e3", source: "p", sourcePort: "text", target: "g", targetPort: "prompt" },
      { id: "e4", source: "g", sourcePort: "images", target: "o", targetPort: "images" },
    ],
  };
}

test("exportWorkflowArchive and importWorkflowArchive round-trip workflow, inputs, annotations, and optional outputs", async (t) => {
  const sourceAssets = await openAssets(t);
  const targetAssets = await openAssets(t);

  const inputRecord = await sourceAssets.put({ bytes: pngBytes(12, 12, 1), declaredMimeType: "image/png" });
  const annRecord = await sourceAssets.put({ bytes: pngBytes(16, 16, 2), declaredMimeType: "image/png" });
  const outRecord = await sourceAssets.put({ bytes: pngBytes(20, 20, 3), declaredMimeType: "image/png" });

  const workflow = sampleWorkflow(inputRecord.assetId, annRecord.assetId);
  const exported = await exportWorkflowArchive({
    workflow,
    assets: sourceAssets,
    includeOutputs: true,
    latestOutputs: {
      g: [{ assetId: outRecord.assetId, width: outRecord.width, height: outRecord.height, mediaType: outRecord.mediaType }],
    },
    now: () => 5_000,
  });

  assert.equal(exported.assetCount, 3);
  assert.equal(exported.manifest.format, "aiden-images");
  assert.equal(exported.manifest.version, 1);
  assert.deepEqual(
    exported.manifest.assets.map((entry) => entry.role).sort(),
    ["annotation", "input", "output"],
  );

  // Import into a completely empty StudioAssetStore.
  const imported = await importWorkflowArchive(exported.bytes, targetAssets);
  assert.deepEqual(imported.warnings, []);
  assert.equal(imported.document.title, "Annotated Studio");
  assert.equal(imported.document.nodes.length, workflow.nodes.length);
  assert.equal(imported.document.edges.length, workflow.edges.length);
  assert.equal(imported.importedAssetIds.length, 3);
  assert.ok(targetAssets.get(inputRecord.assetId));
  assert.ok(targetAssets.get(annRecord.assetId));
  assert.ok(targetAssets.get(outRecord.assetId));
});

test("hostile ZIP archives are rejected: path traversal, absolute paths, backslashes, symlinks, zip bombs, and corrupt images", async (t) => {
  const targetAssets = await openAssets(t);
  const validManifest = Buffer.from(
    JSON.stringify({ format: "aiden-images", version: 1, exportedAt: 1, workflowTitle: "T", assets: [] }),
    "utf8",
  );
  const validWorkflow = Buffer.from(
    JSON.stringify({
      schemaVersion: 1,
      id: "wf",
      title: "T",
      revision: 1,
      createdAt: 1,
      updatedAt: 1,
      nodes: [],
      edges: [],
      settings: { concurrency: 2 },
    }),
    "utf8",
  );

  // 1. Path traversal (`../`)
  const traversalZip = buildZipArchive([
    { name: "manifest.json", data: validManifest },
    { name: "workflow.json", data: validWorkflow },
    { name: "../evil.txt", data: Buffer.from("boom") },
  ]);
  await assert.rejects(
    () => importWorkflowArchive(traversalZip, targetAssets),
    (error: unknown) => error instanceof ArchiveError && (error.reason === "unsafe-archive" || error.reason === "invalid-zip"),
  );

  // 2. Absolute path (`/etc/passwd`)
  const absoluteZip = buildZipArchive([
    { name: "manifest.json", data: validManifest },
    { name: "workflow.json", data: validWorkflow },
    { name: "/etc/passwd", data: Buffer.from("root") },
  ]);
  await assert.rejects(
    () => importWorkflowArchive(absoluteZip, targetAssets),
    (error: unknown) => error instanceof ArchiveError && (error.reason === "unsafe-archive" || error.reason === "invalid-zip"),
  );

  // 3. Backslash traversal (`assets\\..\\evil.png`)
  const backslashZip = buildZipArchive([
    { name: "manifest.json", data: validManifest },
    { name: "workflow.json", data: validWorkflow },
    { name: "assets\\..\\evil.png", data: Buffer.from("x") },
  ]);
  await assert.rejects(
    () => importWorkflowArchive(backslashZip, targetAssets),
    (error: unknown) => error instanceof ArchiveError && (error.reason === "unsafe-archive" || error.reason === "invalid-zip"),
  );

  // 4. Symlink entry (set Unix S_IFLNK = 0o120000 in central directory externalFileAttributes)
  const symlinkZip = Buffer.from(
    buildZipArchive([
      { name: "manifest.json", data: validManifest },
      { name: "workflow.json", data: validWorkflow },
      { name: `assets/${"a".repeat(64)}.png`, data: pngBytes(8, 8, 1) },
    ]),
  );
  // Patch the last central directory header's externalFileAttributes from 0o100644<<16 to 0o120777<<16.
  const regularAttr = Buffer.alloc(4);
  regularAttr.writeUInt32LE((0o100644 << 16) >>> 0, 0);
  const lastAttrOffset = symlinkZip.lastIndexOf(regularAttr);
  assert.ok(lastAttrOffset > 0);
  symlinkZip.writeUInt32LE((0o120777 << 16) >>> 0, lastAttrOffset);
  await assert.rejects(
    () => importWorkflowArchive(symlinkZip, targetAssets),
    (error: unknown) => error instanceof ArchiveError && error.reason === "unsafe-archive",
  );

  // 5. Zip bomb: high compression ratio (2 MiB of zeros compresses to ~2 KiB -> ratio ~1000x > 100x)
  const bombData = Buffer.alloc(2 * 1024 * 1024, 0);
  const bombZip = buildZipArchive([
    { name: "manifest.json", data: validManifest },
    { name: "workflow.json", data: validWorkflow },
    { name: `assets/${"b".repeat(64)}.png`, data: bombData, compress: true },
  ]);
  await assert.rejects(
    () => importWorkflowArchive(bombZip, targetAssets),
    (error: unknown) => error instanceof ArchiveError && error.reason === "unsafe-archive",
  );

  // 6. Entry count cap (> 256 entries)
  const tooManyEntries = buildZipArchive([
    { name: "manifest.json", data: validManifest },
    { name: "workflow.json", data: validWorkflow },
    ...Array.from({ length: ARCHIVE_LIMITS.maxEntries }, (_, idx) => ({
      name: `assets/${idx.toString(16).padStart(64, "0")}.png`,
      data: pngBytes(4, 4, idx % 200),
    })),
  ]);
  await assert.rejects(
    () => importWorkflowArchive(tooManyEntries, targetAssets),
    (error: unknown) => error instanceof ArchiveError && error.reason === "unsafe-archive",
  );

  // 7. Corrupt image payload under a valid asset path
  const corruptImageZip = buildZipArchive([
    { name: "manifest.json", data: validManifest },
    { name: "workflow.json", data: validWorkflow },
    { name: `assets/${"c".repeat(64)}.png`, data: Buffer.from("not-a-real-png-at-all") },
  ]);
  await assert.rejects(
    () => importWorkflowArchive(corruptImageZip, targetAssets),
    (error: unknown) => error instanceof ArchiveError && error.reason === "invalid-asset",
  );

  // 8. Valid PNG whose SHA-256 does not match the filename hash
  const hashMismatchZip = buildZipArchive([
    { name: "manifest.json", data: validManifest },
    { name: "workflow.json", data: validWorkflow },
    { name: `assets/${"d".repeat(64)}.png`, data: pngBytes(8, 8, 9) },
  ]);
  await assert.rejects(
    () => importWorkflowArchive(hashMismatchZip, targetAssets),
    (error: unknown) => error instanceof ArchiveError && error.reason === "invalid-asset",
  );

  // 9. Invalid workflow JSON (unknown key rejected by strict v1 parser)
  const badWorkflowZip = buildZipArchive([
    { name: "manifest.json", data: validManifest },
    { name: "workflow.json", data: Buffer.from(JSON.stringify({ schemaVersion: 1, bogus: true }), "utf8") },
  ]);
  await assert.rejects(
    () => importWorkflowArchive(badWorkflowZip, targetAssets),
    (error: unknown) => error instanceof ArchiveError && error.reason === "invalid-workflow",
  );

  // 10. Asset file extension contradicts sniffed content (PNG bytes under .jpg name)
  const pngPayload = pngBytes(8, 8, 12);
  const pngHash = createHash("sha256").update(pngPayload).digest("hex");
  const wrongExtZip = buildZipArchive([
    { name: "manifest.json", data: validManifest },
    { name: "workflow.json", data: validWorkflow },
    { name: `assets/${pngHash}.jpg`, data: pngPayload },
  ]);
  await assert.rejects(
    () => importWorkflowArchive(wrongExtZip, targetAssets),
    (error: unknown) => error instanceof ArchiveError && error.reason === "invalid-asset",
  );

  // 11. Duplicate asset hash across two extensions (.png and .jpeg)
  const dupAssetZip = buildZipArchive([
    { name: "manifest.json", data: validManifest },
    { name: "workflow.json", data: validWorkflow },
    { name: `assets/${pngHash}.png`, data: pngPayload },
    { name: `assets/${pngHash}.jpeg`, data: pngPayload },
  ]);
  await assert.rejects(
    () => importWorkflowArchive(dupAssetZip, targetAssets),
    (error: unknown) => error instanceof ArchiveError && error.reason === "unsafe-archive",
  );
});
