import assert from "node:assert/strict";
import test from "node:test";
import { SAVE_ALL_MAX_IMAGES } from "../../../renderer/shared/images/ipc-types.js";
import {
  parseCleanupRequest,
  parseConsentRequest,
  parseCreateRequest,
  parseDirectRunRequest,
  parseEmptyRequest,
  parseExportArchiveRequest,
  parseGalleryRequest,
  parseGetRunRequest,
  parseImageActionRequest,
  parseImportRequest,
  parseListRunsRequest,
  parseMutateRequest,
  parsePrepareRequest,
  parseRunRequest,
  parseRunScope,
  parseSaveRequest,
  parseWorkflowRequest,
} from "./parse.js";

const INVALID = { message: "Invalid Create Images request." };
const ID = "3f2b8c1e-9d4a-4b6f-8e2c-1a7d5b9c0e4f";

function refuses(parse: (value: unknown) => unknown, cases: readonly unknown[]): void {
  for (const value of cases) assert.throws(() => parse(value), INVALID, JSON.stringify(value));
}

test("ids refuse Object.prototype names, blanks and whitespace, and accept generated ids", () => {
  const reserved = Object.getOwnPropertyNames(Object.prototype);
  // Uppercase is refused: on a case-insensitive volume it would name the same file as the lowercase id.
  refuses((value) => parseWorkflowRequest({ workflowId: value }), [...reserved, "", " ", " \t ", ` ${ID}`, "../wf", "a".repeat(129), 7, ID.toUpperCase()]);
  refuses((value) => parseRunRequest({ runId: value }), [ID.toUpperCase()]);
  refuses((value) => parseRunRequest({ runId: value }), reserved);
  refuses((nodeId) => parsePrepareRequest({ workflowId: ID, revision: 1, scope: { kind: "node-only", nodeId } }), reserved);
  assert.deepEqual(parseWorkflowRequest({ workflowId: ID }), { workflowId: ID });
  assert.deepEqual(parseWorkflowRequest({ workflowId: "constructor-2" }), { workflowId: "constructor-2" });
});

test("requests must be plain objects that own exactly their keys", () => {
  const inherited = Object.create({ workflowId: ID }) as object;
  const map = Object.assign(new Map(), { workflowId: ID });
  refuses(parseWorkflowRequest, [inherited, map, [ID], null, ID, { workflowId: ID, extra: 1 }]);
  refuses(parseEmptyRequest, [new Map(), new Date(0), [], null, { stray: 1 }]);
  assert.equal(parseEmptyRequest(undefined), undefined);
  assert.equal(parseEmptyRequest({}), undefined);
  assert.equal(parseEmptyRequest(Object.create(null)), undefined);
});

test("revisions, limits and consent ids are bounded", () => {
  refuses((revision) => parseSaveRequest({ workflowId: ID, baseRevision: revision, document: {} }), [0, -1, 1.5, "1", Number.NaN, 2 ** 53]);
  assert.equal(parseSaveRequest({ workflowId: ID, baseRevision: 1, document: {} }).baseRevision, 1);
  refuses((limit) => parseListRunsRequest({ workflowId: ID, limit }), [0, 51, 1.5, Number.NaN, "5"]);
  assert.deepEqual([1, 50].map((limit) => parseListRunsRequest({ workflowId: ID, limit }).limit), [1, 50]);
  refuses((consentId) => parseConsentRequest({ consentId }), ["a".repeat(15), "a".repeat(65), "a".repeat(20) + "!", 16]);
  assert.deepEqual(["a".repeat(16), "b".repeat(64)].map((consentId) => parseConsentRequest({ consentId }).consentId), ["a".repeat(16), "b".repeat(64)]);
});

test("get-run takes a run id or a workflow id, never both", () => {
  assert.deepEqual(parseGetRunRequest({ runId: ID }), { runId: ID });
  assert.deepEqual(parseGetRunRequest({ workflowId: ID }), { workflowId: ID });
  refuses(parseGetRunRequest, [{ runId: ID, workflowId: ID }, {}, { runId: "toString" }]);
});

test("titles follow the schema rule: single line, not blank, trimmed in main", () => {
  const titles = ["a\u0000b", "Bikes\u0007", "x\u001b[31m", "y\u007f", "   ", "", "t".repeat(121), 3];
  refuses((title) => parseCreateRequest({ template: "blank", title }), titles);
  refuses((title) => parseMutateRequest({ op: "rename", workflowId: ID, title }), titles);
  assert.deepEqual(parseCreateRequest({ template: "starter", title: "  Bikes  " }), { template: "starter", title: "Bikes" });
  assert.deepEqual(parseMutateRequest({ op: "rename", workflowId: ID, title: `\t${"t".repeat(120)} ` }), {
    op: "rename", workflowId: ID, title: "t".repeat(120),
  });
  refuses(parseCreateRequest, [{ template: "gallery" }, { template: "blank", title: "x", extra: 1 }]);
  refuses(parseMutateRequest, [{ op: "archive", workflowId: ID }, { op: "delete", workflowId: ID, title: "x" }]);
});

test("imports take the dialog or bounded bytes of a supported type", () => {
  const png = new Uint8Array([1, 2, 3]);
  assert.deepEqual(parseImportRequest({ source: "dialog" }), { source: "dialog" });
  refuses(parseImportRequest, [
    { source: "dialog", name: "x.png" },
    { source: "bytes", name: "x.gif", mimeType: "image/gif", data: png },
    { source: "bytes", name: "x.png", mimeType: "image/png", data: [1, 2, 3] },
    { source: "bytes", name: "x.png", mimeType: "image/png", data: new Uint8Array(0) },
    { source: "bytes", name: "n".repeat(256), mimeType: "image/png", data: png },
    { source: "url", url: "https://example.com/x.png" },
  ]);
  assert.equal(parseImportRequest({ source: "bytes", name: "x.webp", mimeType: "image/webp", data: png }).source, "bytes");
});

test("the gallery takes nothing or one workflow id", () => {
  assert.deepEqual(parseGalleryRequest(undefined), {});
  assert.deepEqual(parseGalleryRequest({}), {});
  assert.deepEqual(parseGalleryRequest({ workflowId: ID }), { workflowId: ID });
  refuses(parseGalleryRequest, [{ workflowId: "" }, { workflowId: "toString" }, { workflowId: ID, limit: 5 }, { all: true }, [], null, ID]);
});

test("image actions name images by asset id only, with exact keys per op", () => {
  const ASSET = "a".repeat(64);
  for (const op of ["view", "save-as", "copy", "reveal", "drag", "delete"] as const) {
    assert.deepEqual(parseImageActionRequest({ op, assetId: ASSET }), { op, assetId: ASSET });
    refuses(parseImageActionRequest, [
      { op },
      { op, assetId: ASSET, path: "/tmp/x.png" },
      { op, assetId: ASSET.toUpperCase() },
      { op, assetId: "a".repeat(63) },
      { op, assetId: `../${"a".repeat(61)}` },
      { op, assetIds: [ASSET] },
    ]);
  }
  assert.deepEqual(parseImageActionRequest({ op: "reveal-folder" }), { op: "reveal-folder" });
  const savedId = "0f8b1c2d-3e4f-4a5b-8c6d-7e8f9a0b1c2d";
  assert.deepEqual(parseImageActionRequest({ op: "reveal-saved", savedId }), { op: "reveal-saved", savedId });
  const many = Array.from({ length: SAVE_ALL_MAX_IMAGES }, (_, index) => index.toString(16).padStart(64, "0"));
  assert.deepEqual(parseImageActionRequest({ op: "save-all", assetIds: many }), { op: "save-all", assetIds: many });
  // eslint-disable-next-line no-sparse-arrays
  const sparse = [ASSET, , ASSET];
  refuses(parseImageActionRequest, [
    { op: "reveal-folder", assetId: ASSET },
    { op: "reveal-saved" },
    { op: "reveal-saved", savedId: "/Users/me/Downloads/a.png" },
    { op: "reveal-saved", savedId, assetId: ASSET },
    { op: "save-all", assetIds: [] },
    { op: "save-all", assetIds: [...many, ASSET] },
    { op: "save-all", assetIds: [ASSET, "nope"] },
    { op: "save-all", assetIds: sparse },
    { op: "save-all", assetIds: ASSET },
    { op: "save-all", assetIds: [ASSET], folder: "/tmp" },
    { op: "purge", assetId: ASSET },
    { assetId: ASSET },
    Object.assign(Object.create({ op: "view" }) as object, { assetId: ASSET }),
  ]);
});

test("direct run, cleanup, and workflow-scoped import requests validate strictly", () => {
  assert.deepEqual(parseDirectRunRequest({ workflowId: ID, scope: { kind: "all" } }), {
    workflowId: ID,
    scope: { kind: "all" },
  });
  assert.deepEqual(parseDirectRunRequest({ workflowId: ID, revision: 2, scope: { kind: "node-only", nodeId: "g1" }, skipUnchanged: true }), {
    workflowId: ID,
    revision: 2,
    scope: { kind: "node-only", nodeId: "g1" },
    skipUnchanged: true,
  });
  refuses(parseDirectRunRequest, [
    { workflowId: ID },
    { workflowId: ID, scope: { kind: "all" }, revision: 0 },
    { workflowId: ID, scope: { kind: "all" }, skipUnchanged: "yes" },
    { workflowId: ID, scope: { kind: "all" }, extra: true },
  ]);
  assert.deepEqual(parsePrepareRequest({ workflowId: ID, revision: 1, scope: { kind: "all" }, skipUnchanged: true }), {
    workflowId: ID,
    revision: 1,
    scope: { kind: "all" },
    skipUnchanged: true,
  });
  refuses(parsePrepareRequest, [{ workflowId: ID, revision: 1, scope: { kind: "all" }, skipUnchanged: 1 }]);

  assert.deepEqual(parseCleanupRequest({ op: "clear-recovered" }), { op: "clear-recovered" });
  assert.deepEqual(parseCleanupRequest({ op: "prune-runs" }), { op: "prune-runs" });
  assert.deepEqual(parseCleanupRequest({ op: "prune-runs", keep: 10 }), { op: "prune-runs", keep: 10 });
  refuses(parseCleanupRequest, [
    { op: "clear-recovered", keep: 0 },
    { op: "prune-runs", keep: -1 },
    { op: "prune-runs", keep: 1_001 },
    { op: "unknown" },
  ]);

  assert.deepEqual(parseImportRequest({ source: "dialog", workflowId: ID }), { source: "dialog", workflowId: ID });
  refuses(parseImportRequest, [{ source: "dialog", workflowId: "BAD/ID" }]);

  for (const template of [
    "blank",
    "starter",
    "img2img-edit",
    "prompt-enhancer",
    "ab-model-compare",
    "prompt-batch-sweep",
    "annotate-and-edit",
  ] as const) {
    assert.deepEqual(parseCreateRequest({ template }), { template });
  }
  refuses(parseCreateRequest, [{ template: "nonexistent" }]);

  assert.deepEqual(parseRunScope({ kind: "group", groupId: "grp-1" }), { kind: "group", groupId: "grp-1" });
  refuses(parseRunScope, [
    { kind: "group" },
    { kind: "group", nodeId: "grp-1" },
    { kind: "group", groupId: "grp-1", extra: true },
    { kind: "group", groupId: "BAD" },
  ]);

  assert.deepEqual(parseExportArchiveRequest({ workflowId: ID }), { workflowId: ID });
  assert.deepEqual(parseExportArchiveRequest({ workflowId: ID, includeOutputs: true, format: "archive" }), {
    workflowId: ID,
    includeOutputs: true,
    format: "archive",
  });
  assert.deepEqual(parseExportArchiveRequest({ workflowId: ID, format: "json" }), {
    workflowId: ID,
    format: "json",
  });
  refuses(parseExportArchiveRequest, [
    {},
    { workflowId: ID, includeOutputs: "yes" },
    { workflowId: ID, format: "yaml" },
    { workflowId: ID, extra: 1 },
  ]);

  const ASSET = "a".repeat(64);
  assert.deepEqual(parseImageActionRequest({ op: "read-bytes", assetId: ASSET }), {
    op: "read-bytes",
    assetId: ASSET,
  });
  refuses(parseImageActionRequest, [
    { op: "read-bytes" },
    { op: "read-bytes", assetId: "not-a-sha256" },
    { op: "read-bytes", assetId: ASSET, extra: true },
  ]);
});
