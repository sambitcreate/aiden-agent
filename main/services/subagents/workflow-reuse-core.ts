// Electron-free Content-Addressed Step Reuse, V2 Workflow Store Records & Drift Guards
// (Track D, Slice D3, Decisions D6 & D12).
//
// Shared by Desktop (Electron main) and `aiden serve` (`packages/cli`):
// - Strict `hasExactKeys` + `assertUniqueJsonObjectKeys` parsers for `WorkflowRunRecordV2`,
//   `WorkflowLaunchDescriptorV2`, `WorkflowStepJournalEntryV2`, and `WorkflowActiveClaimV2`.
// - `WorkflowLaunchDescriptorV2` ALWAYS persists `reusableAuthority: false` (never persists
//   live grants, credentials, or raw unredacted secrets).
// - Caps: <= 64 stored workflows, <= 64 steps/workflow, `resumeChainDepth` in `0..16`,
//   redacted replay summary / structured JSON strictly <= 16 KiB UTF-8 each.
// - Step reuse requires ALL of: exact `(chatId, workspaceId)`, `outcome === "completed"`,
//   Track B acceptance `"passed"` (when required), exact SHA-256 fingerprint match,
//   live authority permitting required capabilities, and clean worktree at recorded
//   `worktreeHeadSha` (failing closed with `WORKTREE_DRIFT_DETECTED` otherwise).

import { createHash } from "node:crypto";
import { hasExactKeys, isRecord } from "../../shared/guards.js";
import { redactCredentialTokens } from "../../shared/redaction.js";
import {
  isSafeSubagentIdentifier,
  isSubagentWorkflowIsolation,
  MAX_SUBAGENT_WORKFLOW_LABEL_CHARS,
  type SubagentSnapshotRole,
  type SubagentWorkflowIsolation,
} from "../../../renderer/shared/subagent-runs.js";
import { assertUniqueJsonObjectKeys } from "./subagent-run-store-core.js";
import { sanitizeWorkflowHandoffText } from "./workflow-lanes-core.js";
import { isValidWorkflowResourceName } from "./workflow-resources.js";

export const WORKFLOW_RECORD_VERSION_V2 = 2 as const;
export const MAX_STORED_WORKFLOW_RUNS_V2 = 64;
export const MAX_WORKFLOW_STEPS_PER_RUN_V2 = 64;
export const MAX_WORKFLOW_RESUME_CHAIN_DEPTH = 16;
export const MAX_WORKFLOW_REPLAY_BYTES = 16_384;
export const MAX_WORKFLOW_DESCRIPTOR_PAYLOAD_BYTES = 65_536;
export const WORKFLOW_AUTO_RESUME_MAX_AGE_MS = 24 * 60 * 60 * 1_000;
export const WORKFLOW_AUTO_RESUME_SCAN_LIMIT = 50;
export const DEFAULT_WORKFLOW_CLAIM_TTL_MS = 30 * 60 * 1_000;

export const WORKFLOW_RESUME_ERROR_CODES = {
  PRIOR_PROCESS_STILL_ALIVE: "PRIOR_PROCESS_STILL_ALIVE",
  WORKFLOW_RESUME_BUSY: "WORKFLOW_RESUME_BUSY",
  AUTHORITY_DENIED_ON_RESUME: "AUTHORITY_DENIED_ON_RESUME",
  WORKTREE_DRIFT_DETECTED: "WORKTREE_DRIFT_DETECTED",
  RESUME_CHAIN_LIMIT_EXCEEDED: "RESUME_CHAIN_LIMIT_EXCEEDED",
  CROSS_SCOPE_REUSE_FORBIDDEN: "CROSS_SCOPE_REUSE_FORBIDDEN",
  WORKFLOW_NOT_FOUND: "WORKFLOW_NOT_FOUND",
  WORKFLOW_RESUME_DISABLED: "WORKFLOW_RESUME_DISABLED",
} as const;

export type WorkflowResumeErrorCode =
  (typeof WORKFLOW_RESUME_ERROR_CODES)[keyof typeof WORKFLOW_RESUME_ERROR_CODES];

export class WorkflowResumeError extends Error {
  readonly code: WorkflowResumeErrorCode;

  constructor(code: WorkflowResumeErrorCode, message: string) {
    super(message);
    this.name = "WorkflowResumeError";
    this.code = code;
  }
}

export const WORKFLOW_RUN_STATES_V2 = [
  "running",
  "completed",
  "partial",
  "failed",
  "interrupted",
  "stopped",
] as const;
export type WorkflowRunStateV2 = (typeof WORKFLOW_RUN_STATES_V2)[number];
const WORKFLOW_RUN_STATE_SET = new Set<string>(WORKFLOW_RUN_STATES_V2);

export const WORKFLOW_STEP_OUTCOMES_V2 = [
  "completed",
  "failed",
  "blocked",
  "interrupted",
  "skipped",
] as const;
export type WorkflowStepOutcomeV2 = (typeof WORKFLOW_STEP_OUTCOMES_V2)[number];
const WORKFLOW_STEP_OUTCOME_SET = new Set<string>(WORKFLOW_STEP_OUTCOMES_V2);

export const WORKFLOW_STEP_ACCEPTANCE_OUTCOMES_V2 = [
  "not_required",
  "passed",
  "rejected",
  "pending",
] as const;
export type WorkflowStepAcceptanceOutcomeV2 = (typeof WORKFLOW_STEP_ACCEPTANCE_OUTCOMES_V2)[number];
const WORKFLOW_STEP_ACCEPTANCE_OUTCOME_SET = new Set<string>(WORKFLOW_STEP_ACCEPTANCE_OUTCOMES_V2);

const SNAPSHOT_ROLE_SET = new Set<string>(["scout", "planner", "reviewer", "implementer"]);
const SHA256_HEX_PATTERN = /^[a-f0-9]{64}$/u;
const GIT_SHA_PATTERN = /^[a-f0-9]{7,64}$/u;
const SAFE_STEP_KEY_PATTERN = /^[A-Za-z0-9][A-Za-z0-9._:-]{0,127}$/u;

export interface WorkflowActiveClaimV2 {
  readonly claimId: string;
  readonly ownerId: string;
  readonly claimedAt: number;
  readonly expiresAt: number;
}

export interface WorkflowLaunchDescriptorV2 {
  readonly version: typeof WORKFLOW_RECORD_VERSION_V2;
  readonly kind: "pipeline" | "script" | "resource";
  readonly definitionDigest: string;
  readonly resourceName?: string;
  readonly label?: string;
  readonly isolation: SubagentWorkflowIsolation;
  readonly sanitizedPayloadJson: string;
  /** Non-negotiable invariant: persisted descriptors NEVER carry reusable grants. */
  readonly reusableAuthority: false;
}

export interface WorkflowStepCapabilitiesV2 {
  readonly workspaceRead: boolean;
  readonly workspaceWrite: boolean;
  readonly shell: boolean;
  readonly web: boolean;
  readonly delegation: boolean;
}

export interface WorkflowStepJournalEntryV2 {
  readonly stepKey: string;
  readonly laneId: string;
  readonly stageIndex: number;
  readonly role: SubagentSnapshotRole;
  readonly fingerprint: string;
  readonly outcome: WorkflowStepOutcomeV2;
  readonly acceptanceOutcome: WorkflowStepAcceptanceOutcomeV2;
  readonly acceptanceRequired: boolean;
  readonly requiredCapabilities: WorkflowStepCapabilitiesV2;
  readonly baseGitHeadSha?: string;
  readonly worktreeHeadSha?: string;
  readonly runId?: string;
  readonly replaySummary?: string;
  readonly replayStructuredOutputJson?: string;
  readonly recordedAt: number;
}

export interface WorkflowRunRecordV2 {
  readonly version: typeof WORKFLOW_RECORD_VERSION_V2;
  readonly workflowId: string;
  readonly chatId: string;
  readonly workspaceId: string;
  readonly state: WorkflowRunStateV2;
  readonly createdAt: number;
  readonly updatedAt: number;
  readonly finishedAt?: number;
  readonly resumedFromWorkflowId?: string;
  readonly resumeChainDepth: number;
  /** True only for top-level interrupted workflows eligible for 24h auto-resume on reopen. */
  readonly autoResumeEligible: boolean;
  readonly descriptor: WorkflowLaunchDescriptorV2;
  readonly steps: readonly WorkflowStepJournalEntryV2[];
  readonly activeClaim?: WorkflowActiveClaimV2;
}

function finiteNonNegativeTimestamp(value: unknown): value is number {
  return typeof value === "number" && Number.isFinite(value) && value >= 0;
}

function utf8ByteLength(value: string): number {
  return Buffer.byteLength(value, "utf8");
}

function truncateUtf8ToBytes(value: string, maxBytes: number): string {
  if (utf8ByteLength(value) <= maxBytes) return value;
  const buf = Buffer.from(value, "utf8");
  let end = maxBytes;
  // Back off any incomplete UTF-8 continuation bytes.
  while (end > 0 && (buf[end]! & 0xc0) === 0x80) end -= 1;
  return buf.subarray(0, end).toString("utf8");
}

function sanitizeJsonRecursively(value: unknown, depth = 0): unknown {
  if (depth > 8) return "[truncated]";
  if (typeof value === "string") return sanitizeWorkflowHandoffText(value);
  if (Array.isArray(value)) return value.map((item) => sanitizeJsonRecursively(item, depth + 1));
  if (value && typeof value === "object") {
    const out: Record<string, unknown> = {};
    for (const [k, v] of Object.entries(value as Record<string, unknown>)) {
      out[k] = sanitizeJsonRecursively(v, depth + 1);
    }
    return out;
  }
  return value;
}

function stripReuseFromPayload(payload: unknown): unknown {
  if (!payload || typeof payload !== "object" || Array.isArray(payload)) return payload;
  const copy: Record<string, unknown> = {};
  for (const [k, v] of Object.entries(payload as Record<string, unknown>)) {
    if (k === "reuseFrom" || v === undefined) continue;
    copy[k] = v;
  }
  return copy;
}

function redactPayloadRecursively(value: unknown, depth = 0): unknown {
  if (depth > 16) return "[truncated]";
  if (typeof value === "string") return redactCredentialTokens(value, "[REDACTED]");
  if (Array.isArray(value)) return value.map((item) => redactPayloadRecursively(item, depth + 1));
  if (value && typeof value === "object") {
    const out: Record<string, unknown> = {};
    for (const [k, v] of Object.entries(value as Record<string, unknown>)) {
      if (v === undefined) continue;
      out[k] = redactPayloadRecursively(v, depth + 1);
    }
    return out;
  }
  return value;
}

/**
 * Strip `reuseFrom` and redact credential tokens before persisting a workflow launch
 * descriptor payload (`WorkflowLaunchDescriptorV2.sanitizedPayloadJson`).
 */
export function sanitizeWorkflowDescriptorPayloadJson(payload: unknown): string {
  const sanitized = redactPayloadRecursively(stripReuseFromPayload(payload));
  return JSON.stringify(sanitized);
}

/** Deterministic canonical JSON serialization with sorted object keys for SHA-256 hashing. */
export function canonicalizeJsonForFingerprint(value: unknown): string {
  if (value === null || value === undefined) return "null";
  if (typeof value === "boolean" || typeof value === "number") {
    return Number.isFinite(value as number) || typeof value === "boolean"
      ? JSON.stringify(value)
      : "null";
  }
  if (typeof value === "string") return JSON.stringify(value);
  if (Array.isArray(value)) {
    return `[${value.map((item) => canonicalizeJsonForFingerprint(item)).join(",")}]`;
  }
  if (typeof value === "object") {
    const entries = Object.entries(value as Record<string, unknown>)
      .filter(([, v]) => v !== undefined)
      .sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0));
    return `{${entries
      .map(([k, v]) => `${JSON.stringify(k)}:${canonicalizeJsonForFingerprint(v)}`)
      .join(",")}}`;
  }
  return "null";
}

export function computeWorkflowDefinitionDigest(
  input:
    | {
        readonly kind: "pipeline" | "script" | "resource";
        readonly canonicalSpec: string;
        readonly resourceFileDigest?: string;
      }
    | {
        readonly kind: "pipeline" | "script" | "resource";
        readonly payload: unknown;
        readonly resourceFileDigest?: string;
      },
): string {
  const canonicalSpec =
    "canonicalSpec" in input
      ? input.canonicalSpec
      : canonicalizeJsonForFingerprint(stripReuseFromPayload(input.payload));
  const hash = createHash("sha256")
    .update("aiden-workflow-def-v2\0")
    .update(input.kind)
    .update("\0")
    .update(canonicalSpec);
  if (input.resourceFileDigest !== undefined) {
    hash.update("\0resource-digest\0").update(input.resourceFileDigest);
  }
  return hash.digest("hex");
}

export function computeWorkflowStepFingerprint(input: {
  readonly definitionDigest: string;
  readonly laneId?: string;
  readonly stepKey: string;
  readonly canonicalParams: unknown;
  readonly baseGitHeadSha?: string;
}): string {
  const paramsText =
    typeof input.canonicalParams === "string"
      ? input.canonicalParams
      : canonicalizeJsonForFingerprint(input.canonicalParams);
  return createHash("sha256")
    .update("aiden-workflow-step-v2\0")
    .update(input.definitionDigest)
    .update("\0")
    .update(input.laneId ?? "")
    .update("\0")
    .update(input.stepKey)
    .update("\0")
    .update(paramsText)
    .update("\0")
    .update(input.baseGitHeadSha ?? "")
    .digest("hex");
}

/** Credential-redacted, XML/bidi-neutralized replay summary strictly <= 16 KiB UTF-8. */
export function sanitizeWorkflowReplaySummary(raw: string | undefined): string | undefined {
  if (typeof raw !== "string") return undefined;
  const cleaned = sanitizeWorkflowHandoffText(raw).trim();
  if (!cleaned) return undefined;
  return truncateUtf8ToBytes(cleaned, MAX_WORKFLOW_REPLAY_BYTES);
}

/**
 * Redacted structured JSON replay payload strictly <= 16 KiB UTF-8.
 * Returns `undefined` rather than clipping JSON mid-object if over 16 KiB.
 */
export function sanitizeWorkflowReplayStructuredJson(raw: unknown): string | undefined {
  if (raw === undefined) return undefined;
  let json: string;
  try {
    json = JSON.stringify(sanitizeJsonRecursively(raw));
  } catch {
    return undefined;
  }
  if (typeof json !== "string" || utf8ByteLength(json) > MAX_WORKFLOW_REPLAY_BYTES) {
    return undefined;
  }
  return json;
}

export function parseWorkflowActiveClaimV2(value: unknown): WorkflowActiveClaimV2 | undefined {
  if (
    !isRecord(value) ||
    !hasExactKeys(value, ["claimId", "ownerId", "claimedAt", "expiresAt"]) ||
    !isSafeSubagentIdentifier(value.claimId) ||
    !isSafeSubagentIdentifier(value.ownerId) ||
    !finiteNonNegativeTimestamp(value.claimedAt) ||
    !finiteNonNegativeTimestamp(value.expiresAt) ||
    value.expiresAt < value.claimedAt
  ) {
    return undefined;
  }
  return {
    claimId: value.claimId,
    ownerId: value.ownerId,
    claimedAt: value.claimedAt,
    expiresAt: value.expiresAt,
  };
}

export function parseWorkflowLaunchDescriptorV2(
  value: unknown,
): WorkflowLaunchDescriptorV2 | undefined {
  if (
    !isRecord(value) ||
    !hasExactKeys(
      value,
      [
        "version",
        "kind",
        "definitionDigest",
        "isolation",
        "sanitizedPayloadJson",
        "reusableAuthority",
      ],
      ["resourceName", "label"],
    ) ||
    value.version !== WORKFLOW_RECORD_VERSION_V2 ||
    (value.kind !== "pipeline" && value.kind !== "script" && value.kind !== "resource") ||
    typeof value.definitionDigest !== "string" ||
    !SHA256_HEX_PATTERN.test(value.definitionDigest) ||
    !isSubagentWorkflowIsolation(value.isolation) ||
    typeof value.sanitizedPayloadJson !== "string" ||
    value.sanitizedPayloadJson.length === 0 ||
    utf8ByteLength(value.sanitizedPayloadJson) > MAX_WORKFLOW_DESCRIPTOR_PAYLOAD_BYTES ||
    value.reusableAuthority !== false
  ) {
    return undefined;
  }
  try {
    assertUniqueJsonObjectKeys(value.sanitizedPayloadJson);
    JSON.parse(value.sanitizedPayloadJson);
  } catch {
    return undefined;
  }
  let resourceName: string | undefined;
  if (value.resourceName !== undefined) {
    if (!isValidWorkflowResourceName(value.resourceName)) return undefined;
    resourceName = value.resourceName;
  }
  let label: string | undefined;
  if (value.label !== undefined) {
    if (
      typeof value.label !== "string" ||
      value.label.trim().length === 0 ||
      value.label.length > MAX_SUBAGENT_WORKFLOW_LABEL_CHARS ||
      /[\r\n\0]/u.test(value.label)
    ) {
      return undefined;
    }
    label = value.label;
  }
  return {
    version: WORKFLOW_RECORD_VERSION_V2,
    kind: value.kind,
    definitionDigest: value.definitionDigest,
    ...(resourceName !== undefined ? { resourceName } : {}),
    ...(label !== undefined ? { label } : {}),
    isolation: value.isolation,
    sanitizedPayloadJson: value.sanitizedPayloadJson,
    reusableAuthority: false,
  };
}

function parseWorkflowStepCapabilitiesV2(value: unknown): WorkflowStepCapabilitiesV2 | undefined {
  if (
    !isRecord(value) ||
    !hasExactKeys(value, ["workspaceRead", "workspaceWrite", "shell", "web", "delegation"]) ||
    typeof value.workspaceRead !== "boolean" ||
    typeof value.workspaceWrite !== "boolean" ||
    typeof value.shell !== "boolean" ||
    typeof value.web !== "boolean" ||
    typeof value.delegation !== "boolean"
  ) {
    return undefined;
  }
  return {
    workspaceRead: value.workspaceRead,
    workspaceWrite: value.workspaceWrite,
    shell: value.shell,
    web: value.web,
    delegation: value.delegation,
  };
}

export function parseWorkflowStepJournalEntryV2(
  value: unknown,
): WorkflowStepJournalEntryV2 | undefined {
  if (
    !isRecord(value) ||
    !hasExactKeys(
      value,
      [
        "stepKey",
        "laneId",
        "stageIndex",
        "role",
        "fingerprint",
        "outcome",
        "acceptanceOutcome",
        "acceptanceRequired",
        "requiredCapabilities",
        "recordedAt",
      ],
      ["baseGitHeadSha", "worktreeHeadSha", "runId", "replaySummary", "replayStructuredOutputJson"],
    ) ||
    typeof value.stepKey !== "string" ||
    !SAFE_STEP_KEY_PATTERN.test(value.stepKey) ||
    typeof value.laneId !== "string" ||
    !SAFE_STEP_KEY_PATTERN.test(value.laneId) ||
    typeof value.stageIndex !== "number" ||
    !Number.isSafeInteger(value.stageIndex) ||
    value.stageIndex < 0 ||
    value.stageIndex >= MAX_WORKFLOW_STEPS_PER_RUN_V2 ||
    typeof value.role !== "string" ||
    !SNAPSHOT_ROLE_SET.has(value.role) ||
    typeof value.fingerprint !== "string" ||
    !SHA256_HEX_PATTERN.test(value.fingerprint) ||
    typeof value.outcome !== "string" ||
    !WORKFLOW_STEP_OUTCOME_SET.has(value.outcome) ||
    typeof value.acceptanceOutcome !== "string" ||
    !WORKFLOW_STEP_ACCEPTANCE_OUTCOME_SET.has(value.acceptanceOutcome) ||
    typeof value.acceptanceRequired !== "boolean" ||
    !finiteNonNegativeTimestamp(value.recordedAt)
  ) {
    return undefined;
  }
  const requiredCapabilities = parseWorkflowStepCapabilitiesV2(value.requiredCapabilities);
  if (!requiredCapabilities) return undefined;
  if (
    value.baseGitHeadSha !== undefined &&
    (typeof value.baseGitHeadSha !== "string" || !GIT_SHA_PATTERN.test(value.baseGitHeadSha))
  ) {
    return undefined;
  }
  if (
    value.worktreeHeadSha !== undefined &&
    (typeof value.worktreeHeadSha !== "string" || !GIT_SHA_PATTERN.test(value.worktreeHeadSha))
  ) {
    return undefined;
  }
  if (value.runId !== undefined && !isSafeSubagentIdentifier(value.runId)) {
    return undefined;
  }
  if (
    value.replaySummary !== undefined &&
    (typeof value.replaySummary !== "string" ||
      utf8ByteLength(value.replaySummary) > MAX_WORKFLOW_REPLAY_BYTES)
  ) {
    return undefined;
  }
  if (value.replayStructuredOutputJson !== undefined) {
    if (
      typeof value.replayStructuredOutputJson !== "string" ||
      utf8ByteLength(value.replayStructuredOutputJson) > MAX_WORKFLOW_REPLAY_BYTES
    ) {
      return undefined;
    }
    try {
      assertUniqueJsonObjectKeys(value.replayStructuredOutputJson);
      JSON.parse(value.replayStructuredOutputJson);
    } catch {
      return undefined;
    }
  }
  return {
    stepKey: value.stepKey,
    laneId: value.laneId,
    stageIndex: value.stageIndex,
    role: value.role as SubagentSnapshotRole,
    fingerprint: value.fingerprint,
    outcome: value.outcome as WorkflowStepOutcomeV2,
    acceptanceOutcome: value.acceptanceOutcome as WorkflowStepAcceptanceOutcomeV2,
    acceptanceRequired: value.acceptanceRequired,
    requiredCapabilities,
    ...(value.baseGitHeadSha !== undefined ? { baseGitHeadSha: value.baseGitHeadSha } : {}),
    ...(value.worktreeHeadSha !== undefined ? { worktreeHeadSha: value.worktreeHeadSha } : {}),
    ...(value.runId !== undefined ? { runId: value.runId } : {}),
    ...(value.replaySummary !== undefined ? { replaySummary: value.replaySummary } : {}),
    ...(value.replayStructuredOutputJson !== undefined
      ? { replayStructuredOutputJson: value.replayStructuredOutputJson }
      : {}),
    recordedAt: value.recordedAt,
  };
}

export function parseWorkflowRunRecordV2(value: unknown): WorkflowRunRecordV2 | undefined {
  if (
    !isRecord(value) ||
    !hasExactKeys(
      value,
      [
        "version",
        "workflowId",
        "chatId",
        "workspaceId",
        "state",
        "createdAt",
        "updatedAt",
        "resumeChainDepth",
        "autoResumeEligible",
        "descriptor",
        "steps",
      ],
      ["finishedAt", "resumedFromWorkflowId", "activeClaim"],
    ) ||
    value.version !== WORKFLOW_RECORD_VERSION_V2 ||
    !isSafeSubagentIdentifier(value.workflowId) ||
    !isSafeSubagentIdentifier(value.chatId) ||
    !isSafeSubagentIdentifier(value.workspaceId) ||
    typeof value.state !== "string" ||
    !WORKFLOW_RUN_STATE_SET.has(value.state) ||
    !finiteNonNegativeTimestamp(value.createdAt) ||
    !finiteNonNegativeTimestamp(value.updatedAt) ||
    value.updatedAt < value.createdAt ||
    typeof value.resumeChainDepth !== "number" ||
    !Number.isSafeInteger(value.resumeChainDepth) ||
    value.resumeChainDepth < 0 ||
    value.resumeChainDepth > MAX_WORKFLOW_RESUME_CHAIN_DEPTH ||
    typeof value.autoResumeEligible !== "boolean" ||
    !Array.isArray(value.steps) ||
    value.steps.length > MAX_WORKFLOW_STEPS_PER_RUN_V2
  ) {
    return undefined;
  }
  if (
    value.finishedAt !== undefined &&
    (!finiteNonNegativeTimestamp(value.finishedAt) || value.finishedAt < value.createdAt)
  ) {
    return undefined;
  }
  if (
    value.resumedFromWorkflowId !== undefined &&
    (!isSafeSubagentIdentifier(value.resumedFromWorkflowId) ||
      value.resumedFromWorkflowId === value.workflowId)
  ) {
    return undefined;
  }
  const descriptor = parseWorkflowLaunchDescriptorV2(value.descriptor);
  if (!descriptor) return undefined;
  const parsedSteps = value.steps.map(parseWorkflowStepJournalEntryV2);
  if (parsedSteps.some((step) => step === undefined)) return undefined;
  const steps = parsedSteps as WorkflowStepJournalEntryV2[];
  if (new Set(steps.map((s) => `${s.laneId}\0${s.stepKey}`)).size !== steps.length) {
    return undefined;
  }
  let activeClaim: WorkflowActiveClaimV2 | undefined;
  if (value.activeClaim !== undefined) {
    activeClaim = parseWorkflowActiveClaimV2(value.activeClaim);
    if (!activeClaim) return undefined;
  }
  return {
    version: WORKFLOW_RECORD_VERSION_V2,
    workflowId: value.workflowId,
    chatId: value.chatId,
    workspaceId: value.workspaceId,
    state: value.state as WorkflowRunStateV2,
    createdAt: value.createdAt,
    updatedAt: value.updatedAt,
    ...(value.finishedAt !== undefined ? { finishedAt: value.finishedAt } : {}),
    ...(value.resumedFromWorkflowId !== undefined
      ? { resumedFromWorkflowId: value.resumedFromWorkflowId }
      : {}),
    resumeChainDepth: value.resumeChainDepth,
    autoResumeEligible: value.autoResumeEligible,
    descriptor,
    steps,
    ...(activeClaim !== undefined ? { activeClaim } : {}),
  };
}

/**
 * Reconcile a persisted workflow record after an app/daemon restart:
 * - Any `running` workflow transitions to `interrupted` while PRESERVING its last real
 *   activity `updatedAt` so the 24h auto-resume TTL is measured from the last real
 *   progress rather than the reopen timestamp.
 * - Any stale `activeClaim` from the dead process is cleared cleanly.
 */
export function reconcileWorkflowRunAfterRestart(
  record: WorkflowRunRecordV2,
  restartTime: number,
): WorkflowRunRecordV2 {
  const needsInterrupt = record.state === "running";
  const hasStaleClaim = record.activeClaim !== undefined;
  if (!needsInterrupt && !hasStaleClaim) return record;
  const finishedAt = Math.max(record.updatedAt, restartTime);
  const { activeClaim: _cleared, ...rest } = record;
  return {
    ...rest,
    ...(needsInterrupt
      ? {
          state: "interrupted" as const,
          finishedAt,
        }
      : {}),
  };
}

function capabilitiesMayMutateOrReachOutside(caps: unknown): boolean {
  if (!caps || typeof caps !== "object" || Array.isArray(caps)) return false;
  const capRec = caps as Record<string, unknown>;
  if (capRec.workspaceWrite === true || capRec.shell === true || capRec.web === true) {
    return true;
  }
  if (Array.isArray(capRec.mcp) && capRec.mcp.length > 0) return true;
  if (Array.isArray(capRec.mcpMutations) && capRec.mcpMutations.length > 0) return true;
  return false;
}

function stepMayMutateFromSpec(stage: Record<string, unknown>, rootCapabilities: unknown): boolean {
  if (stage.role === "implementer") return true;
  const stageCaps = stage.capabilities;
  if (stageCaps === undefined) {
    return capabilitiesMayMutateOrReachOutside(rootCapabilities);
  }
  if (capabilitiesMayMutateOrReachOutside(stageCaps)) return true;
  // `effectiveWorkflowStageCapabilities` inherits root `web`/`mcp`/`mcpMutations`
  // when a per-stage capabilities object omits those keys.
  if (
    stageCaps &&
    typeof stageCaps === "object" &&
    !Array.isArray(stageCaps) &&
    rootCapabilities &&
    typeof rootCapabilities === "object" &&
    !Array.isArray(rootCapabilities)
  ) {
    const s = stageCaps as Record<string, unknown>;
    const r = rootCapabilities as Record<string, unknown>;
    if (s.web === undefined && r.web === true) return true;
    if (s.mcp === undefined && Array.isArray(r.mcp) && r.mcp.length > 0) return true;
    if (
      s.mcpMutations === undefined &&
      Array.isArray(r.mcpMutations) &&
      r.mcpMutations.length > 0
    ) {
      return true;
    }
  }
  return false;
}

/**
 * Determine whether ANY remaining uncompleted step in a persisted workflow (including
 * unstarted downstream stages declared in `descriptor.sanitizedPayloadJson`) may perform
 * mutating or external side effects (`workspaceWrite`, `shell`, `web`, `mcp`, `mcpMutations`,
 * `implementer`, or `runs.host`). Fails closed (`true`) if the descriptor cannot be parsed cleanly.
 */
export function workflowHasUncompletedMutatingSteps(
  workflow: WorkflowRunRecordV2,
  reusedSteps?: ReadonlyMap<string, WorkflowStepJournalEntryV2>,
): boolean {
  // Always inspect recorded uncompleted steps first.
  const hasRecordedUncompletedMutation = workflow.steps.some(
    (step) =>
      step.outcome !== "completed" &&
      (step.requiredCapabilities.workspaceWrite ||
        step.requiredCapabilities.shell ||
        step.requiredCapabilities.web),
  );
  if (hasRecordedUncompletedMutation) return true;

  let payload: unknown;
  try {
    payload = JSON.parse(workflow.descriptor.sanitizedPayloadJson) as unknown;
  } catch {
    return true;
  }
  if (!payload || typeof payload !== "object" || Array.isArray(payload)) {
    return true;
  }
  const payloadRec = payload as Record<string, unknown>;

  if (workflow.descriptor.kind === "pipeline") {
    const lanes = payloadRec.lanes;
    if (!Array.isArray(lanes)) return true;
    const completedStepKeys = new Set<string>();
    if (reusedSteps) {
      for (const key of reusedSteps.keys()) completedStepKeys.add(key);
    } else {
      for (const step of workflow.steps) {
        if (
          step.outcome === "completed" &&
          (!step.acceptanceRequired || step.acceptanceOutcome === "passed")
        ) {
          completedStepKeys.add(`${step.laneId}::${step.stepKey}`);
        }
      }
    }
    for (const rawLane of lanes) {
      if (!rawLane || typeof rawLane !== "object" || Array.isArray(rawLane)) return true;
      const laneRec = rawLane as Record<string, unknown>;
      const laneId = typeof laneRec.laneId === "string" ? laneRec.laneId : "";
      const stages = laneRec.stages;
      if (!Array.isArray(stages)) return true;
      for (const rawStage of stages) {
        if (!rawStage || typeof rawStage !== "object" || Array.isArray(rawStage)) return true;
        const stageRec = rawStage as Record<string, unknown>;
        const stepKey = typeof stageRec.key === "string" ? stageRec.key : "";
        if (completedStepKeys.has(`${laneId}::${stepKey}`)) continue;
        if (stepMayMutateFromSpec(stageRec, payloadRec.capabilities)) return true;
      }
    }
    return false;
  }

  // Scripted or named-resource workflow: check root capabilities and fail closed for
  // resources or scripts that can invoke implementers / shell / write / web / mcp / runs.host.
  if (workflow.descriptor.kind === "resource") {
    return true;
  }
  if (capabilitiesMayMutateOrReachOutside(payloadRec.capabilities)) {
    return true;
  }
  const scriptText = typeof payloadRec.script === "string" ? payloadRec.script : "";
  if (
    /\b(?:implementer|workspaceWrite|shell|web|mcp|mcpMutations|runs\.host)\b/u.test(scriptText)
  ) {
    return true;
  }
  return false;
}

/**
 * True ONLY when a workflow may be auto-resumed within 24 hours on an interactive
 * attended desktop reopen (D6). Manually stopped, completed, failed, or >24h
 * workflows are NEVER auto-resumed.
 */
export function isWorkflowEligibleForAutoResume(record: WorkflowRunRecordV2, now: number): boolean {
  if (record.state !== "interrupted") return false;
  if (!record.autoResumeEligible) return false;
  if (record.resumeChainDepth >= MAX_WORKFLOW_RESUME_CHAIN_DEPTH) return false;
  if (record.activeClaim !== undefined && record.activeClaim.expiresAt > now) return false;
  const ageMs = now - record.updatedAt;
  return Number.isFinite(ageMs) && ageMs >= 0 && ageMs <= WORKFLOW_AUTO_RESUME_MAX_AGE_MS;
}

/**
 * True when an explicit user/Remote/LLM Resume action may target this workflow.
 */
export function isWorkflowExplicitlyResumable(record: WorkflowRunRecordV2): boolean {
  if (record.resumeChainDepth >= MAX_WORKFLOW_RESUME_CHAIN_DEPTH) return false;
  return (
    record.state === "interrupted" ||
    record.state === "failed" ||
    record.state === "partial" ||
    record.state === "stopped"
  );
}

export interface EvaluateStepReuseInput {
  readonly sourceWorkflow: WorkflowRunRecordV2;
  readonly targetChatId: string;
  readonly targetWorkspaceId: string;
  readonly stepKey: string;
  readonly laneId: string;
  readonly expectedFingerprint: string;
  readonly liveCapabilities: WorkflowStepCapabilitiesV2;
  /** Required when the prior step recorded `worktreeHeadSha` (or ran in a lane worktree). */
  readonly worktreeStatus?: {
    readonly clean: boolean;
    readonly currentHeadSha?: string;
  };
}

export type StepReuseEvaluationResult =
  | {
      readonly reusable: true;
      readonly entry: WorkflowStepJournalEntryV2;
    }
  | {
      readonly reusable: false;
      readonly reason:
        | "cross_scope_forbidden"
        | "missing_step"
        | "not_completed"
        | "acceptance_not_passed"
        | "fingerprint_mismatch"
        | "capability_denied"
        | "worktree_drift";
      readonly errorCode?: WorkflowResumeErrorCode;
      readonly detail: string;
    };

/**
 * Strict fail-closed step cache-hit validator (Slice D3):
 * Reuses a prior step ONLY when ALL 6 security & correctness invariants hold.
 */
export function evaluateWorkflowStepReuseEligibility(
  input: EvaluateStepReuseInput,
): StepReuseEvaluationResult {
  if (
    input.sourceWorkflow.chatId !== input.targetChatId ||
    input.sourceWorkflow.workspaceId !== input.targetWorkspaceId
  ) {
    return {
      reusable: false,
      reason: "cross_scope_forbidden",
      errorCode: WORKFLOW_RESUME_ERROR_CODES.CROSS_SCOPE_REUSE_FORBIDDEN,
      detail: "Workflow step reuse is forbidden across different chats or workspaces.",
    };
  }
  const entry = input.sourceWorkflow.steps.find(
    (s) => s.laneId === input.laneId && s.stepKey === input.stepKey,
  );
  if (!entry) {
    return {
      reusable: false,
      reason: "missing_step",
      detail: `Prior workflow has no journal entry for ${input.laneId}/${input.stepKey}.`,
    };
  }
  if (entry.outcome !== "completed") {
    return {
      reusable: false,
      reason: "not_completed",
      detail: `Step ${input.laneId}/${input.stepKey} ended with outcome "${entry.outcome}" and cannot be reused.`,
    };
  }
  if (entry.acceptanceRequired && entry.acceptanceOutcome !== "passed") {
    return {
      reusable: false,
      reason: "acceptance_not_passed",
      detail: `Step ${input.laneId}/${input.stepKey} requires Track B acceptance "passed" (observed "${entry.acceptanceOutcome}").`,
    };
  }
  if (entry.fingerprint !== input.expectedFingerprint) {
    return {
      reusable: false,
      reason: "fingerprint_mismatch",
      detail: `Step ${input.laneId}/${input.stepKey} fingerprint changed; re-executing.`,
    };
  }
  const req = entry.requiredCapabilities;
  const live = input.liveCapabilities;
  if (
    (req.workspaceRead && !live.workspaceRead) ||
    (req.workspaceWrite && !live.workspaceWrite) ||
    (req.shell && !live.shell) ||
    (req.web && !live.web) ||
    (req.delegation && !live.delegation)
  ) {
    return {
      reusable: false,
      reason: "capability_denied",
      errorCode: WORKFLOW_RESUME_ERROR_CODES.AUTHORITY_DENIED_ON_RESUME,
      detail: `Current live authority no longer permits the capabilities required by step ${input.laneId}/${input.stepKey}.`,
    };
  }
  if (entry.worktreeHeadSha !== undefined) {
    if (
      !input.worktreeStatus ||
      !input.worktreeStatus.clean ||
      input.worktreeStatus.currentHeadSha !== entry.worktreeHeadSha
    ) {
      return {
        reusable: false,
        reason: "worktree_drift",
        errorCode: WORKFLOW_RESUME_ERROR_CODES.WORKTREE_DRIFT_DETECTED,
        detail: `Worktree drifted from recorded HEAD ${entry.worktreeHeadSha} (clean=${String(input.worktreeStatus?.clean ?? false)}, current=${input.worktreeStatus?.currentHeadSha ?? "unknown"}).`,
      };
    }
  }
  return { reusable: true, entry };
}
