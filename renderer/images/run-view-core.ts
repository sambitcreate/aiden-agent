// Every user-facing run string lives here so its honesty rules are tested once.
import type {
  AttemptSnapshot,
  ImageRunConsentPlan,
  ImageRunConsentRequest,
  OutputRef,
  RunScope,
  RunSnapshot,
  RunSummary,
} from "../shared/images/run-types";
import type { GraphIssue } from "../shared/images/ipc-types";
import type { WorkflowDocV1 } from "../shared/images/schema";

export function acceptSnapshot(current: RunSnapshot | null, next: RunSnapshot): RunSnapshot {
  if (!current) return next;
  if (current.run.runId !== next.run.runId) return next.run.createdAt >= current.run.createdAt ? next : current;
  return next.version >= current.version ? next : current;
}

export function attemptStatus(attempt: AttemptSnapshot): { label: string; tone: "gray" | "blue" | "green" | "red" | "warning" } {
  switch (attempt.state) {
    case "queued":
      return { label: "Waiting", tone: "gray" };
    case "running":
      return { label: attempt.submittedAt ? "Generating" : "Starting", tone: "blue" };
    case "succeeded":
      return { label: "Done", tone: "green" };
    case "failed":
      return { label: "Failed", tone: "red" };
    case "skipped":
      return { label: "Skipped", tone: "gray" };
    case "cancelled":
      return { label: "Stopped", tone: "warning" };
    case "interrupted":
      return { label: "Interrupted", tone: "warning" };
  }
}

export function attemptDetail(attempt: AttemptSnapshot): string | null {
  switch (attempt.state) {
    case "failed":
      return attempt.errorMessage ?? null;
    case "skipped":
      return "An earlier step failed.";
    case "cancelled":
      return attempt.mayHaveBeenBilled ? "Sent before Stop. It may have been billed." : null;
    case "interrupted":
      return attempt.mayHaveBeenBilled
        ? "Sent before Aiden quit. It may have been billed."
        : "Aiden quit before this was sent.";
    case "succeeded":
      if (attempt.cancelRequested) return "Finished before Stop took effect.";
      return attempt.truncated ? "Some returned images were not kept." : null;
    default:
      return null;
  }
}

export interface NodeAttemptSummary {
  status: { label: string; tone: "gray" | "blue" | "green" | "red" | "warning" };
  detail: string | null;
  representative: AttemptSnapshot;
}

/** Groups all snapshot attempts for each node in variant order so multi-variant fan-out is preserved. */
export function groupAttemptsByNode(
  attempts: readonly AttemptSnapshot[],
): Map<string, readonly AttemptSnapshot[]> {
  const grouped = new Map<string, AttemptSnapshot[]>();
  for (const attempt of attempts) {
    const bucket = grouped.get(attempt.nodeId);
    if (bucket) bucket.push(attempt);
    else grouped.set(attempt.nodeId, [attempt]);
  }
  for (const bucket of grouped.values()) {
    if (bucket.length > 1) {
      bucket.sort((left, right) => left.variant - right.variant);
    }
  }
  return grouped;
}

/**
 * Summarizes one or more variant attempts for a single node (e.g. Prompt List fan-out).
 * Single-variant nodes match `attemptStatus`/`attemptDetail` directly; multi-variant nodes
 * prioritize active progress (`running`), then errors (`failed`), then stops/interruptions,
 * then completed counts (`2/4 done`).
 */
export function summarizeNodeAttempts(
  attempts: readonly AttemptSnapshot[],
): NodeAttemptSummary | null {
  if (attempts.length === 0) return null;
  if (attempts.length === 1) {
    const only = attempts[0]!;
    return {
      status: attemptStatus(only),
      detail: attemptDetail(only),
      representative: only,
    };
  }

  const total = attempts.length;
  const running: AttemptSnapshot[] = [];
  const failed: AttemptSnapshot[] = [];
  const interrupted: AttemptSnapshot[] = [];
  const cancelled: AttemptSnapshot[] = [];
  const succeeded: AttemptSnapshot[] = [];
  const queued: AttemptSnapshot[] = [];
  const skipped: AttemptSnapshot[] = [];

  for (const attempt of attempts) {
    switch (attempt.state) {
      case "running":
        running.push(attempt);
        break;
      case "failed":
        failed.push(attempt);
        break;
      case "interrupted":
        interrupted.push(attempt);
        break;
      case "cancelled":
        cancelled.push(attempt);
        break;
      case "succeeded":
        succeeded.push(attempt);
        break;
      case "queued":
        queued.push(attempt);
        break;
      case "skipped":
        skipped.push(attempt);
        break;
    }
  }

  const doneCount = succeeded.length;
  const pickBilledFirst = (list: readonly AttemptSnapshot[]) =>
    list.find((entry) => entry.mayHaveBeenBilled) ?? list[0]!;

  if (running.length > 0) {
    const submitted = running.find((entry) => entry.submittedAt !== undefined);
    const representative = submitted ?? running[0]!;
    const verb = submitted ? "Generating" : "Starting";
    return {
      status: { label: `${verb} · ${doneCount}/${total} done`, tone: "blue" },
      detail: failed.length > 0 ? attemptDetail(failed[0]!) : null,
      representative,
    };
  }

  if (failed.length > 0) {
    const representative = failed.find((entry) => entry.errorMessage) ?? failed[0]!;
    const label =
      doneCount > 0
        ? `${doneCount}/${total} done · ${failed.length} failed`
        : `${failed.length}/${total} failed`;
    return {
      status: { label, tone: "red" },
      detail: attemptDetail(representative),
      representative,
    };
  }

  if (interrupted.length > 0) {
    const representative = pickBilledFirst(interrupted);
    const label =
      doneCount > 0
        ? `${doneCount}/${total} done · Interrupted`
        : `Interrupted · ${doneCount}/${total} done`;
    return {
      status: { label, tone: "warning" },
      detail: attemptDetail(representative),
      representative,
    };
  }

  if (cancelled.length > 0) {
    const representative = pickBilledFirst(cancelled);
    const label =
      doneCount > 0
        ? `${doneCount}/${total} done · Stopped`
        : `Stopped · ${doneCount}/${total} done`;
    return {
      status: { label, tone: "warning" },
      detail: attemptDetail(representative),
      representative,
    };
  }

  if (queued.length > 0 && doneCount > 0) {
    return {
      status: { label: `Waiting · ${doneCount}/${total} done`, tone: "blue" },
      detail: null,
      representative: queued[0]!,
    };
  }

  if (doneCount > 0) {
    const notable = succeeded.find((entry) => entry.cancelRequested || entry.truncated) ?? succeeded[succeeded.length - 1]!;
    return {
      status: { label: `${doneCount}/${total} done`, tone: "green" },
      detail: attemptDetail(notable),
      representative: notable,
    };
  }

  if (queued.length > 0) {
    return {
      status: { label: `Waiting · 0/${total}`, tone: "gray" },
      detail: null,
      representative: queued[0]!,
    };
  }

  const firstSkipped = skipped[0]!;
  return {
    status: { label: `Skipped · 0/${total}`, tone: "gray" },
    detail: attemptDetail(firstSkipped),
    representative: firstSkipped,
  };
}

export function requestCountLabel(count: number): string {
  return `${count} image request${count === 1 ? "" : "s"}`;
}

export function runHeadline(run: RunSummary): string {
  switch (run.state) {
    case "running":
      return `Running · ${run.requestsSent} of ${run.requestLimit} request${run.requestLimit === 1 ? "" : "s"} sent`;
    case "succeeded":
      return "Finished";
    case "partial":
      return "Finished with errors";
    case "failed":
      return "Failed";
    case "cancelled":
      return run.endReason === "app-quit" ? "Stopped when Aiden quit" : "Stopped";
    case "interrupted":
      return "Interrupted when Aiden quit";
  }
}

export function costLabel(attempt: AttemptSnapshot): string | null {
  if (attempt.submittedAt === undefined && attempt.costStatus === undefined) return null;
  if (attempt.costStatus === "reported" && attempt.costUsd !== undefined) return `$${attempt.costUsd.toFixed(4)} reported`;
  return "Cost not reported";
}

export function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${Math.round(bytes / 1024)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

export function referenceSummary(request: ImageRunConsentRequest): string | null {
  if (request.referenceCount === 0) return null;
  const known = request.referenceCount - request.pendingReferenceCount;
  const parts: string[] = [];
  if (known > 0) parts.push(`${known} reference image${known === 1 ? "" : "s"} (${formatBytes(request.referenceBytes)})`);
  if (request.pendingReferenceCount > 0) {
    // pendingReferenceCount is the worst case (each earlier Generate can return several images).
    const steps = request.pendingReferenceSteps ?? 1;
    const most = request.pendingReferenceCount;
    parts.push(`up to ${most} image${most === 1 ? "" : "s"} from ${steps} earlier step${steps === 1 ? "" : "s"} in this run`);
  }
  return parts.join(" + ");
}

export function consentTitle(plan: Pick<ImageRunConsentPlan, "totalRequests">): string {
  return `Send ${requestCountLabel(plan.totalRequests)}?`;
}

export type RetryScopeKind = "from-node" | "node-only";

/** The two choices after a Generate node fails (owner decision 1). Each opens its own consent. */
export const RETRY_OPTIONS: readonly { kind: RetryScopeKind; label: string; hint: string }[] = [
  { kind: "from-node", label: "Retry from here", hint: "Runs this node and everything after it again. Earlier results are reused." },
  { kind: "node-only", label: "Retry this node only", hint: "Runs just this node. Nodes after it keep their images and show Out of date until you run them." },
];

export const STALE_LABEL = "Out of date";

/** One sentence in the consent sheet saying which nodes the approved requests belong to. */
export function scopeNote(scope: RunScope): string | null {
  switch (scope.kind) {
    case "all":
      return null;
    case "from-node":
      return "This node and everything after it will run. Earlier nodes reuse their images.";
    case "node-only":
      return `Only this node will run. Nodes after it keep their previous images and show ${STALE_LABEL} until you run them.`;
    case "group":
      return "Only the nodes inside this group will run. Earlier nodes outside it reuse their images.";
  }
}

/** The count covers generated and imported images alike (ruling P2): deleting the workflow releases both. */
export function deleteWorkflowDescription(imageCount: number): string {
  const images = imageCount > 0 ? `, and ${imageCount} image${imageCount === 1 ? "" : "s"}` : "";
  return `This permanently deletes the workflow and its run history${images}. This cannot be undone. A workflow with a run in progress cannot be deleted.`;
}

/**
 * Reads a record keyed by ids that came from a document. A node may be named `constructor`, so only
 * the record's own keys count; inherited `Object.prototype` members are never a value.
 */
export function ownValue<T>(record: Readonly<Record<string, T>>, key: string): T | undefined {
  return Object.prototype.hasOwnProperty.call(record, key) ? record[key] : undefined;
}

export function outputsForNode(
  snapshot: RunSnapshot | null,
  latest: Readonly<Record<string, readonly OutputRef[]>>,
  nodeId: string,
): readonly OutputRef[] {
  if (snapshot) {
    const succeeded = snapshot.attempts
      .filter((attempt) => attempt.nodeId === nodeId && attempt.state === "succeeded" && attempt.output.length > 0)
      .sort((left, right) => left.variant - right.variant);
    if (succeeded.length > 0) {
      return succeeded.length === 1 ? succeeded[0]!.output : succeeded.flatMap((attempt) => attempt.output);
    }
  }
  return ownValue(latest, nodeId) ?? [];
}

export interface ResolvedInputImage {
  assetId: string;
  url?: string;
  width?: number;
  height?: number;
}

/**
 * Resolves the latest available image connected into `nodeId`'s `portId` (e.g. `imageA` / `imageB`
 * on Image Compare, or `source` on Annotation), traversing Image Input, Annotation, and Generate Image nodes.
 */
export function resolveInputImageForPort(
  doc: Pick<WorkflowDocV1, "nodes" | "edges">,
  nodeId: string,
  portId: string,
  outputsFor: (sourceNodeId: string) => readonly OutputRef[],
  assetUrls: Readonly<Record<string, string>>,
  visited: Set<string> = new Set(),
): ResolvedInputImage | null {
  const visitKey = `${nodeId}\u0000${portId}`;
  if (visited.has(visitKey)) return null;
  visited.add(visitKey);

  const edge = doc.edges.find((candidate) => candidate.target === nodeId && candidate.targetPort === portId);
  if (!edge) return null;
  const source = doc.nodes.find((candidate) => candidate.id === edge.source);
  if (!source) return null;

  if (source.type === "image-input") {
    if (!source.data.assetId) return null;
    return { assetId: source.data.assetId, url: ownValue(assetUrls, source.data.assetId) };
  }
  if (source.type === "annotation") {
    if (source.data.annotatedAssetId) {
      return { assetId: source.data.annotatedAssetId, url: ownValue(assetUrls, source.data.annotatedAssetId) };
    }
    return resolveInputImageForPort(doc, source.id, "source", outputsFor, assetUrls, visited);
  }
  const outputs = outputsFor(source.id);
  const first = outputs[0];
  if (!first) return null;
  return {
    assetId: first.assetId,
    url: ownValue(assetUrls, first.assetId),
    width: first.width,
    height: first.height,
  };
}

export const RUN_CONFIRMATION_STORAGE_KEY = "aiden.createImages.runConfirmation";
export const LARGE_BATCH_CONFIRM_THRESHOLD = 8;

export type RunConfirmationMode = "instant" | "large-batch" | "always";

export function parseRunConfirmationMode(value: unknown): RunConfirmationMode {
  if (value === "large-batches") return "large-batch";
  if (value === "always" || value === "large-batch" || value === "instant") return value;
  return "instant";
}

export function readRunConfirmationMode(storage?: Pick<Storage, "getItem"> | null): RunConfirmationMode {
  const source = storage !== undefined ? storage : typeof localStorage !== "undefined" ? localStorage : null;
  if (!source) return "instant";
  try {
    return parseRunConfirmationMode(source.getItem(RUN_CONFIRMATION_STORAGE_KEY));
  } catch {
    return "instant";
  }
}

export function shouldConfirmRun(mode: RunConfirmationMode, totalRequests: number): boolean {
  if (mode === "always") return true;
  if (mode === "large-batch") return totalRequests > LARGE_BATCH_CONFIRM_THRESHOLD;
  return false;
}

export const START_ERROR_MESSAGES: Record<"expired" | "stale" | "model-unavailable" | "too-many-runs", string> = {
  expired: "That approval expired. Choose Run again to review it.",
  "too-many-runs": "Aiden is already running 4 image runs. Wait for one to finish or stop one, then try again.",
  stale: "The workflow changed after you reviewed it. Choose Run again to review the new plan.",
  "model-unavailable": "The chosen image model is no longer available. Choose another model.",
};

/**
 * Notices for a run's graph issues. Several nodes can share a message (each missing its prompt),
 * so each notice is keyed by its position and target and names the node it is about.
 */
export function issueNotices(
  issues: readonly GraphIssue[],
  nodeTitles: ReadonlyMap<string, string>,
): { key: string; text: string }[] {
  return issues.map((issue, index) => {
    const title = issue.nodeId === undefined ? undefined : nodeTitles.get(issue.nodeId);
    return {
      key: `issue:${index}:${issue.nodeId ?? issue.edgeId ?? issue.code}`,
      text: title ? `${title}: ${issue.message}` : issue.message,
    };
  });
}
