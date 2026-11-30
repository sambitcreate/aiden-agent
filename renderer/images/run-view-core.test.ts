import assert from "node:assert/strict";
import test from "node:test";
import type { AttemptSnapshot, ImageRunConsentRequest, OutputRef, RunSnapshot } from "../shared/images/run-types";
import {
  LARGE_BATCH_CONFIRM_THRESHOLD,
  RUN_CONFIRMATION_STORAGE_KEY,
  acceptSnapshot,
  attemptDetail,
  attemptStatus,
  consentTitle,
  costLabel,
  deleteWorkflowDescription,
  formatBytes,
  groupAttemptsByNode,
  issueNotices,
  outputsForNode,
  parseRunConfirmationMode,
  readRunConfirmationMode,
  referenceSummary,
  resolveInputImageForPort,
  runHeadline,
  scopeNote,
  shouldConfirmRun,
  summarizeNodeAttempts,
} from "./run-view-core";

const attempt = (patch: Partial<AttemptSnapshot>): AttemptSnapshot => ({
  nodeId: "g", variant: 0, state: "queued", cancelRequested: false, truncated: false, output: [], mayHaveBeenBilled: false, ...patch,
});
const snapshot = (runId: string, version: number, createdAt = 1, attempts: AttemptSnapshot[] = []): RunSnapshot => ({
  version,
  run: { runId, workflowId: "wf", workflowRevision: 1, scope: { kind: "all" }, state: "running", requestLimit: 2, requestsSent: 1, createdAt },
  attempts,
});
const ref = { assetId: "a".repeat(64), width: 8, height: 8, mediaType: "image/png" as const };

test("snapshots replace wholesale, older versions of the same run are dropped, and a newer run wins", () => {
  const v2 = snapshot("r1", 2);
  assert.equal(acceptSnapshot(v2, snapshot("r1", 1)), v2);
  assert.equal(acceptSnapshot(v2, snapshot("r1", 3)).version, 3);
  assert.equal(acceptSnapshot(v2, snapshot("r2", 1, 5)).run.runId, "r2");
  assert.equal(acceptSnapshot(snapshot("r2", 1, 5), snapshot("r1", 9, 1)).run.runId, "r2");
  assert.equal(acceptSnapshot(null, snapshot("r1", 0)).version, 0);
});

test("stopped and interrupted requests that were sent say they may have been billed", () => {
  assert.deepEqual(attemptStatus(attempt({ state: "cancelled", mayHaveBeenBilled: true })), { label: "Stopped", tone: "warning" });
  assert.match(attemptDetail(attempt({ state: "cancelled", submittedAt: 5, mayHaveBeenBilled: true })) ?? "", /may have been billed/u);
  assert.equal(attemptDetail(attempt({ state: "cancelled" })), null);
  assert.match(attemptDetail(attempt({ state: "interrupted", submittedAt: 5, mayHaveBeenBilled: true })) ?? "", /quit.*may have been billed/u);
  assert.equal(attemptDetail(attempt({ state: "failed", errorMessage: "Rate limited" })), "Rate limited");
  assert.deepEqual(attemptStatus(attempt({ state: "running", submittedAt: 1 })), { label: "Generating", tone: "blue" });
  assert.match(attemptDetail(attempt({ state: "succeeded", cancelRequested: true })) ?? "", /before Stop/u);
  // Truncated covers images skipped as malformed or oversized, not only extras past the count.
  const truncated = attemptDetail(attempt({ state: "succeeded", truncated: true })) ?? "";
  assert.match(truncated, /not kept/u);
  assert.doesNotMatch(truncated, /extra/iu);
});

test("headlines, costs and consent copy are honest about counts and unknown prices", () => {
  assert.equal(runHeadline(snapshot("r", 1).run), "Running · 1 of 2 requests sent");
  assert.equal(runHeadline({ ...snapshot("r", 1).run, state: "cancelled", endReason: "app-quit" }), "Stopped when Aiden quit");
  assert.equal(costLabel(attempt({ state: "succeeded", submittedAt: 1, costUsd: 0.039, costStatus: "reported" })), "$0.0390 reported");
  assert.equal(costLabel(attempt({ state: "succeeded", submittedAt: 1, costStatus: "unavailable" })), "Cost not reported");
  assert.equal(costLabel(attempt({ state: "skipped" })), null);
  const request: ImageRunConsentRequest = {
    nodeId: "g", variant: 0, provider: "openrouter", providerLabel: "OpenRouter", model: "m", modelLabel: "M",
    referenceCount: 6, referenceBytes: 1_572_864, pendingReferenceCount: 4, pendingReferenceSteps: 1,
  };
  assert.equal(referenceSummary(request), "2 reference images (1.5 MB) + up to 4 images from 1 earlier step in this run");
  assert.equal(referenceSummary({ ...request, referenceCount: 0, pendingReferenceCount: 0 }), null);
  assert.equal(formatBytes(900), "900 B");
  assert.equal(consentTitle({ totalRequests: 1 } as Parameters<typeof consentTitle>[0]), "Send 1 image request?");
  assert.equal(consentTitle({ totalRequests: 3 } as Parameters<typeof consentTitle>[0]), "Send 3 image requests?");
});

test("an Output node shows this run's images, falling back to the latest saved output", () => {
  const latest = { o: [ref] };
  assert.deepEqual(outputsForNode(null, latest, "o"), [ref]);
  const other = { ...ref, assetId: "b".repeat(64) };
  const run = snapshot("r", 1, 1, [attempt({ nodeId: "o", state: "succeeded", output: [other] })]);
  assert.deepEqual(outputsForNode(run, latest, "o"), [other]);
  assert.deepEqual(outputsForNode(run, latest, "missing"), []);

  // Multi-variant Prompt List fan-out aggregates all succeeded variants in variant order.
  const ref2 = { ...ref, assetId: "c".repeat(64) };
  const ref3 = { ...ref, assetId: "d".repeat(64) };
  const fanout = snapshot("r2", 1, 2, [
    attempt({ nodeId: "g", variant: 2, state: "succeeded", output: [ref3] }),
    attempt({ nodeId: "g", variant: 0, state: "succeeded", output: [ref] }),
    attempt({ nodeId: "g", variant: 1, state: "failed" }),
    attempt({ nodeId: "g", variant: 3, state: "succeeded", output: [ref2] }),
  ]);
  assert.deepEqual(outputsForNode(fanout, latest, "g"), [ref, ref3, ref2]);
});

test("a node named like an Object.prototype member has no saved output", () => {
  // Latest outputs arrive as a plain object over IPC; a crafted node id must not read inherited members.
  const latest = JSON.parse("{}") as Record<string, readonly OutputRef[]>;
  for (const nodeId of ["constructor", "toString", "valueOf", "hasOwnProperty"]) {
    assert.deepEqual(outputsForNode(null, latest, nodeId), []);
  }
  assert.deepEqual(outputsForNode(null, { constructor: [ref] }, "constructor"), [ref]);
});

test("every scope's consent says which nodes will run, and node-only says what happens downstream", () => {
  assert.equal(scopeNote({ kind: "all" }), null);
  assert.match(scopeNote({ kind: "from-node", nodeId: "g" }) ?? "", /everything after it will run.*reuse their images/u);
  assert.match(scopeNote({ kind: "node-only", nodeId: "g" }) ?? "", /Only this node will run.*keep their previous images.*Out of date/u);
  assert.match(scopeNote({ kind: "group", groupId: "grp" }) ?? "", /inside this group will run.*reuse their images/u);
});

test("the delete confirmation names the image count and says it cannot be undone", () => {
  assert.doesNotMatch(deleteWorkflowDescription(0), /image\b/u);
  assert.match(deleteWorkflowDescription(1), /and 1 image\./u);
  // The count includes imported Image Input pictures, so the copy must not call them all generated.
  assert.match(deleteWorkflowDescription(2), /and 2 images\./u);
  for (const count of [0, 1, 2]) assert.doesNotMatch(deleteWorkflowDescription(count), /generated/u);
  for (const count of [0, 1, 12]) {
    assert.match(deleteWorkflowDescription(count), /permanently deletes the workflow and its run history.*cannot be undone/u);
  }
});

test("graph issues that repeat a message stay separate notices, each naming its node", () => {
  const notices = issueNotices(
    [
      { code: "missing-prompt", message: "Connect a prompt.", nodeId: "g1" },
      { code: "missing-prompt", message: "Connect a prompt.", nodeId: "g2" },
      { code: "cycle", message: "The workflow has a loop." },
    ],
    new Map([["g1", "Hero image"], ["g2", "Banner"]]),
  );
  assert.deepEqual(notices.map((notice) => notice.text), [
    "Hero image: Connect a prompt.",
    "Banner: Connect a prompt.",
    "The workflow has a loop.",
  ]);
  assert.equal(new Set(notices.map((notice) => notice.key)).size, notices.length);
});

test("run confirmation mode defaults to instant, respects storage values, and gates large batches above 8 requests", () => {
  assert.equal(parseRunConfirmationMode(null), "instant");
  assert.equal(parseRunConfirmationMode("unknown"), "instant");
  assert.equal(parseRunConfirmationMode("large-batch"), "large-batch");
  assert.equal(parseRunConfirmationMode("large-batches"), "large-batch");
  assert.equal(parseRunConfirmationMode("always"), "always");

  const values = new Map<string, string>();
  const fakeStorage = { getItem: (key: string) => values.get(key) ?? null };
  assert.equal(readRunConfirmationMode(fakeStorage), "instant");
  values.set(RUN_CONFIRMATION_STORAGE_KEY, "large-batch");
  assert.equal(readRunConfirmationMode(fakeStorage), "large-batch");
  values.set(RUN_CONFIRMATION_STORAGE_KEY, "always");
  assert.equal(readRunConfirmationMode(fakeStorage), "always");

  assert.equal(shouldConfirmRun("instant", 32), false);
  assert.equal(shouldConfirmRun("large-batch", LARGE_BATCH_CONFIRM_THRESHOLD), false);
  assert.equal(shouldConfirmRun("large-batch", LARGE_BATCH_CONFIRM_THRESHOLD + 1), true);
  assert.equal(shouldConfirmRun("always", 1), true);
});

test("resolveInputImageForPort resolves upstream Image Input, Annotation (saved or pass-through), and Generate Image outputs", () => {
  const assetA = "a".repeat(64);
  const assetB = "b".repeat(64);
  const assetAnn = "c".repeat(64);
  const urls = { [assetA]: "url-a", [assetB]: "url-b", [assetAnn]: "url-ann" };
  const doc = {
    nodes: [
      { id: "img", type: "image-input" as const, position: { x: 0, y: 0 }, data: { assetId: assetA } },
      { id: "ann1", type: "annotation" as const, position: { x: 100, y: 0 }, data: { mode: "annotate" as const } },
      { id: "ann2", type: "annotation" as const, position: { x: 100, y: 100 }, data: { mode: "mask" as const, annotatedAssetId: assetAnn } },
      { id: "gen", type: "generate-image" as const, position: { x: 200, y: 0 }, data: { count: 1 as const } },
      { id: "cmp", type: "image-compare" as const, position: { x: 300, y: 0 }, data: { mode: "slider" as const } },
    ],
    edges: [
      { id: "e1", source: "img", sourcePort: "image", target: "ann1", targetPort: "source" },
      { id: "e2", source: "ann1", sourcePort: "image", target: "cmp", targetPort: "imageA" },
      { id: "e3", source: "gen", sourcePort: "images", target: "cmp", targetPort: "imageB" },
      { id: "e4", source: "ann2", sourcePort: "image", target: "gen", targetPort: "references" },
    ],
  };
  const outputs = (id: string) => (id === "gen" ? [{ assetId: assetB, width: 512, height: 512, mediaType: "image/png" as const }] : []);
  // Annotation without annotatedAssetId passes through its upstream source image.
  assert.deepEqual(resolveInputImageForPort(doc, "cmp", "imageA", outputs, urls), { assetId: assetA, url: "url-a" });
  // Generate Image resolves its first output image.
  assert.deepEqual(resolveInputImageForPort(doc, "cmp", "imageB", outputs, urls), {
    assetId: assetB,
    url: "url-b",
    width: 512,
    height: 512,
  });
  // Annotation with annotatedAssetId resolves directly to its saved asset.
  assert.deepEqual(resolveInputImageForPort(doc, "gen", "references", outputs, urls), {
    assetId: assetAnn,
    url: "url-ann",
  });
  assert.equal(resolveInputImageForPort(doc, "cmp", "unconnected", outputs, urls), null);
});

test("groupAttemptsByNode and summarizeNodeAttempts prioritize running, then failed, then done for multi-variant fan-out", () => {
  const grouped = groupAttemptsByNode([
    attempt({ nodeId: "g1", variant: 2, state: "running", submittedAt: 5 }),
    attempt({ nodeId: "g1", variant: 0, state: "succeeded", output: [ref] }),
    attempt({ nodeId: "g1", variant: 3, state: "queued" }),
    attempt({ nodeId: "g1", variant: 1, state: "succeeded", output: [ref] }),
    attempt({ nodeId: "g2", variant: 0, state: "failed", errorMessage: "Rate limited" }),
  ]);
  assert.deepEqual(grouped.get("g1")?.map((a) => a.variant), [0, 1, 2, 3]);
  assert.equal(grouped.get("g2")?.length, 1);

  // Single variant matches single-attempt status and detail directly.
  const single = summarizeNodeAttempts(grouped.get("g2")!);
  assert.deepEqual(single?.status, { label: "Failed", tone: "red" });
  assert.equal(single?.detail, "Rate limited");

  // Multi-variant with active running variant shows Generating + completed count.
  const inProgress = summarizeNodeAttempts(grouped.get("g1")!);
  assert.deepEqual(inProgress?.status, { label: "Generating · 2/4 done", tone: "blue" });

  // Multi-variant with failure and no running variant prioritizes failed and keeps done count + error detail.
  const partialFailure = summarizeNodeAttempts([
    attempt({ nodeId: "g1", variant: 0, state: "succeeded", output: [ref] }),
    attempt({ nodeId: "g1", variant: 1, state: "failed", errorMessage: "Safety filter" }),
    attempt({ nodeId: "g1", variant: 2, state: "succeeded", output: [ref] }),
    attempt({ nodeId: "g1", variant: 3, state: "succeeded", output: [ref] }),
  ]);
  assert.deepEqual(partialFailure?.status, { label: "3/4 done · 1 failed", tone: "red" });
  assert.equal(partialFailure?.detail, "Safety filter");

  // Multi-variant all done shows N/N done in green.
  const allDone = summarizeNodeAttempts([
    attempt({ nodeId: "g1", variant: 0, state: "succeeded", output: [ref] }),
    attempt({ nodeId: "g1", variant: 1, state: "succeeded", output: [ref] }),
  ]);
  assert.deepEqual(allDone?.status, { label: "2/2 done", tone: "green" });

  // Multi-variant stopped preserves billing warning from any variant that was submitted.
  const stopped = summarizeNodeAttempts([
    attempt({ nodeId: "g1", variant: 0, state: "succeeded", output: [ref] }),
    attempt({ nodeId: "g1", variant: 1, state: "cancelled", mayHaveBeenBilled: false }),
    attempt({ nodeId: "g1", variant: 2, state: "cancelled", submittedAt: 10, mayHaveBeenBilled: true }),
  ]);
  assert.deepEqual(stopped?.status, { label: "1/3 done · Stopped", tone: "warning" });
  assert.match(stopped?.detail ?? "", /may have been billed/u);
});
