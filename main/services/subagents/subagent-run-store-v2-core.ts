import { McpToolCallNotSentError } from "./subagent-effect-v2.js";
import { hasExactKeys, isRecord } from "../../shared/guards.js";
import { isDeepStrictEqual, TextDecoder } from "node:util";
import {
  isSafeSubagentIdentifier,
  isSubagentAcceptanceStatus,
  markTrustedSubagentRunSnapshotList,
  MAX_SUBAGENT_TASK_PREVIEW_CHARS,
  parseSubagentRunSnapshotV2,
  sameSubagentRunSnapshotIdentity,
  SUBAGENT_V2_ACTIVE_STATES,
  subagentAcceptanceStatusProgresses,
  subagentRunSnapshotProgresses,
  type SubagentAcceptanceStatus,
  type SubagentEffectActivityV1,
  type SubagentRunSnapshotV2,
} from "../../../renderer/shared/subagent-runs.js";
import {
  createSubagentAuthorityV2,
  subagentAuthorityDigestV2,
  type CreateSubagentAuthorityV2Input,
  type SubagentAuthorityV2,
} from "./authority-v2.js";
import {
  MAX_SUBAGENT_CHAT_TOMBSTONES,
  MAX_SUBAGENT_RUN_STORE_BYTES,
  MAX_STORED_SUBAGENT_RUNS,
  assertUniqueJsonObjectKeys,
} from "./subagent-run-store-core.js";
import {
  createNativeSubagentRunStoreStorage,
  isSubagentRunStoreGeneration as safeGeneration,
  SubagentRunStoreStorageError,
  type SubagentRunStoreGeneration,
  type SubagentRunStoreStatResult,
  type SubagentRunStoreStorage,
} from "./subagent-run-store-io.js";
import type {
  SubagentPrivateRunManifestV2 as ImportedSubagentPrivateRunManifestV2,
  SubagentRunMigrationV2,
} from "./subagent-run-store-v2-migration.js";
import {
  MAX_DURABLE_SUBAGENT_EFFECTS,
  durableSubagentEffectRecordsMatchV2,
  isDurableSubagentEffectTerminalV2,
  parseDurableSubagentApprovalV2,
  parseDurableSubagentEffectOwnerV2,
  parseDurableSubagentEffectV2,
  parseFinishDurableSubagentEffectV2Input,
  parsePrepareDurableSubagentEffectV2Input,
  projectDurableSubagentEffectActivityV1,
  subagentEffectEvidenceDigestV2,
  type DurableSubagentApprovalV2,
  type DurableSubagentEffectOwnerV2,
  type DurableSubagentEffectV2,
  type DurableSubagentEffectStateV2,
} from "./subagent-effect-v2.js";
import {
  MAX_BACKGROUND_EVENTS_V2,
  parseBackgroundSubagentRunV2,
  type BackgroundSubagentRunV2,
  type BackgroundSubagentStoreV2,
} from "./background-lifecycle-v2.js";
import {
  isSubagentOutputSchemaDigest,
  isSubagentStructuredOutputStatus,
  type SubagentStructuredOutputStatus,
} from "./subagent-structured-output.js";
import {
  isSubagentAcceptanceDigest,
  MAX_SUBAGENT_ACCEPTANCE_RECORDS,
  parseSubagentAcceptanceRecordV2,
  subagentAcceptanceRecordIsMonotonic,
  type SubagentAcceptanceRecordV2,
} from "./subagent-acceptance-core.js";
import {
  DEFAULT_WORKFLOW_CLAIM_TTL_MS,
  isWorkflowExplicitlyResumable,
  MAX_STORED_WORKFLOW_RUNS_V2,
  parseWorkflowRunRecordV2,
  reconcileWorkflowRunAfterRestart,
  WORKFLOW_AUTO_RESUME_SCAN_LIMIT,
  type WorkflowRunRecordV2,
} from "./workflow-reuse-core.js";
import { subagentWorkflowResumeEnabled } from "./feature-flag.js";

function projectWorkflowResumability(
  snapshot: SubagentRunSnapshotV2,
  workflowsById: ReadonlyMap<string, WorkflowRunRecordV2>,
): SubagentRunSnapshotV2 {
  const cloned = structuredClone(snapshot);
  if (!subagentWorkflowResumeEnabled()) {
    delete cloned.canResumeWorkflow;
    return cloned;
  }
  const workflowId = cloned.workflow?.workflowId;
  if (!workflowId) return cloned;
  const wf = workflowsById.get(workflowId);
  if (!wf || wf.chatId !== cloned.chatId) return cloned;
  if (isWorkflowExplicitlyResumable(wf)) {
    cloned.canResumeWorkflow = true;
  } else {
    delete cloned.canResumeWorkflow;
  }
  return cloned;
}

const STORE_VERSION = 2 as const;
const MIGRATION_ADAPTER_VERSION = 1 as const;
const MAX_NATIVE_GENERATION_CONFLICT_RETRIES = 1;
const THINKING_LEVELS = new Set(["off", "minimal", "low", "medium", "high", "xhigh", "max"]);
const STRICT_UTF8 = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true });

export interface NativeSubagentPrivateRunManifestV2 {
  version: typeof STORE_VERSION;
  provenance: "v2_native";
  runId: string;
  generationId: string;
  childId: string;
  chatId: string;
  workspaceId: string;
  task: string;
  /** Persisted for audit/drift checks only. Retry must always resolve a fresh grant. */
  reusableAuthority: false;
  authority: SubagentAuthorityV2;
  /** Canonical SHA-256 hex digest of the task's outputSchema; raw schema is never persisted. */
  outputSchemaDigest?: string;
  /** Terminal structured output compliance outcome; payloads are never persisted in manifests. */
  structuredOutputStatus?: SubagentStructuredOutputStatus;
  /** Canonical SHA-256 hex digest of the resolved acceptance policy; raw commands/schemas are never persisted. */
  acceptancePolicyDigest?: string;
  /** Closed acceptance outcome; updated monotonically. */
  acceptanceStatus?: SubagentAcceptanceStatus;
  /** Approved custom Markdown agent slug (never prompt body or host path). */
  customAgentName?: string;
  /** Canonical SHA-256 hex digest of the approved custom Markdown agent definition. */
  customAgentDigest?: string;
}

export type MutableSubagentPrivateRunManifestV2 =
  | ImportedSubagentPrivateRunManifestV2
  | NativeSubagentPrivateRunManifestV2;

export interface MutableSubagentRunDatabaseV2 {
  version: typeof STORE_VERSION;
  storeRevision: number;
  migration: SubagentRunMigrationV2;
  snapshots: SubagentRunSnapshotV2[];
  manifests: MutableSubagentPrivateRunManifestV2[];
  approvals: DurableSubagentApprovalV2[];
  effects: DurableSubagentEffectV2[];
  /** Private app-lifetime lifecycle evidence; never returned by renderer projections. */
  backgroundRuns: BackgroundSubagentRunV2[];
  /** Digest-only acceptance gate evidence; never returned by renderer projections. */
  acceptanceRecords: SubagentAcceptanceRecordV2[];
  /** Private content-addressed workflow step journals & resume descriptors (Slice D3). */
  workflows?: WorkflowRunRecordV2[];
  pendingChatDeletions: string[];
  deletionTransactions: [];
}

export interface SubagentRunStoreV2Options {
  now?: () => number;
  maxRuns?: number;
  storageFactory?: (directory: string) => SubagentRunStoreStorage;
}

export interface SubagentRunStoreV1CheckpointV2 {
  source: "missing" | "v1";
  sourceGeneration: SubagentRunStoreGeneration;
  sourceSha256: string;
}

function positiveInteger(value: unknown): value is number {
  return Number.isSafeInteger(value) && (value as number) >= 1;
}

function parseMigration(value: unknown): SubagentRunMigrationV2 | undefined {
  if (
    !isRecord(value) ||
    !hasExactKeys(value, [
      "status",
      "adapterVersion",
      "source",
      "sourceGeneration",
      "sourceSha256",
      "migratedAt",
    ]) ||
    (value.status !== "prepared" && value.status !== "committed") ||
    value.adapterVersion !== MIGRATION_ADAPTER_VERSION ||
    (value.source !== "missing" && value.source !== "v1") ||
    !safeGeneration(value.sourceGeneration) ||
    typeof value.sourceSha256 !== "string" ||
    !/^[a-f0-9]{64}$/u.test(value.sourceSha256) ||
    typeof value.migratedAt !== "number" ||
    !Number.isFinite(value.migratedAt) ||
    value.migratedAt < 0 ||
    (value.source === "missing" && value.sourceGeneration !== "missing") ||
    (value.source === "v1" && value.sourceGeneration === "missing")
  ) {
    return undefined;
  }
  return {
    status: value.status,
    adapterVersion: MIGRATION_ADAPTER_VERSION,
    source: value.source,
    sourceGeneration: value.sourceGeneration,
    sourceSha256: value.sourceSha256,
    migratedAt: value.migratedAt,
  };
}

function boundedPrivateString(value: unknown): value is string {
  return (
    typeof value === "string" && value.length > 0 && value.length <= 256 && !value.includes("\0")
  );
}

function parseAuthority(value: unknown): SubagentAuthorityV2 | undefined {
  if (
    !isRecord(value) ||
    !hasExactKeys(
      value,
      [
        "version",
        "grantId",
        "treeRootId",
        "runId",
        "depth",
        "authorityRevision",
        "generationId",
        "chatId",
        "workspaceId",
        "workspaceRevision",
        "ownerDocumentId",
        "providerFingerprint",
        "modelFingerprint",
        "contextRevision",
        "execution",
        "context",
        "thinkingLevel",
        "capabilities",
        "budgets",
        "expiresAt",
      ],
      ["parentRunId"],
    ) ||
    !THINKING_LEVELS.has(value.thinkingLevel as string) ||
    !boundedPrivateString(value.workspaceRevision) ||
    !boundedPrivateString(value.ownerDocumentId) ||
    !boundedPrivateString(value.providerFingerprint) ||
    !boundedPrivateString(value.modelFingerprint) ||
    !boundedPrivateString(value.contextRevision)
  ) {
    return undefined;
  }
  try {
    return createSubagentAuthorityV2(value as unknown as CreateSubagentAuthorityV2Input);
  } catch {
    return undefined;
  }
}

function parseImportedManifest(
  value: Record<string, unknown>,
): ImportedSubagentPrivateRunManifestV2 | undefined {
  if (
    !hasExactKeys(value, [
      "version",
      "provenance",
      "runId",
      "generationId",
      "childId",
      "chatId",
      "workspaceId",
      "task",
      "reusableAuthority",
    ]) ||
    value.version !== STORE_VERSION ||
    value.provenance !== "v1_import" ||
    value.reusableAuthority !== false ||
    ![value.runId, value.generationId, value.childId, value.chatId, value.workspaceId].every(
      isSafeSubagentIdentifier,
    ) ||
    typeof value.task !== "string" ||
    value.task.length === 0 ||
    value.task.length > MAX_SUBAGENT_TASK_PREVIEW_CHARS ||
    value.task.includes("\0")
  ) {
    return undefined;
  }
  return {
    version: STORE_VERSION,
    provenance: "v1_import",
    runId: value.runId as string,
    generationId: value.generationId as string,
    childId: value.childId as string,
    chatId: value.chatId as string,
    workspaceId: value.workspaceId as string,
    task: value.task,
    reusableAuthority: false,
  };
}

function parseNativeManifest(
  value: Record<string, unknown>,
): NativeSubagentPrivateRunManifestV2 | undefined {
  if (
    !hasExactKeys(
      value,
      [
        "version",
        "provenance",
        "runId",
        "generationId",
        "childId",
        "chatId",
        "workspaceId",
        "task",
        "reusableAuthority",
        "authority",
      ],
      [
        "outputSchemaDigest",
        "structuredOutputStatus",
        "acceptancePolicyDigest",
        "acceptanceStatus",
        "customAgentName",
        "customAgentDigest",
      ],
    ) ||
    value.version !== STORE_VERSION ||
    value.provenance !== "v2_native" ||
    value.reusableAuthority !== false ||
    ![value.runId, value.generationId, value.childId, value.chatId, value.workspaceId].every(
      isSafeSubagentIdentifier,
    ) ||
    typeof value.task !== "string" ||
    value.task.length === 0 ||
    value.task.length > MAX_SUBAGENT_TASK_PREVIEW_CHARS ||
    value.task.includes("\0") ||
    (value.outputSchemaDigest !== undefined &&
      !isSubagentOutputSchemaDigest(value.outputSchemaDigest)) ||
    (value.structuredOutputStatus !== undefined &&
      (!isSubagentStructuredOutputStatus(value.structuredOutputStatus) ||
        (value.outputSchemaDigest === undefined && value.acceptancePolicyDigest === undefined))) ||
    (value.acceptancePolicyDigest !== undefined &&
      !isSubagentAcceptanceDigest(value.acceptancePolicyDigest)) ||
    (value.acceptanceStatus !== undefined && !isSubagentAcceptanceStatus(value.acceptanceStatus)) ||
    (value.customAgentName !== undefined &&
      (typeof value.customAgentName !== "string" ||
        !/^[a-z0-9][a-z0-9_-]{0,63}$/u.test(value.customAgentName))) ||
    (value.customAgentDigest !== undefined &&
      !isSubagentAcceptanceDigest(value.customAgentDigest)) ||
    (value.customAgentName === undefined) !== (value.customAgentDigest === undefined)
  ) {
    return undefined;
  }
  const authority = parseAuthority(value.authority);
  if (!authority) return undefined;
  return {
    version: STORE_VERSION,
    provenance: "v2_native",
    runId: value.runId as string,
    generationId: value.generationId as string,
    childId: value.childId as string,
    chatId: value.chatId as string,
    workspaceId: value.workspaceId as string,
    task: value.task,
    reusableAuthority: false,
    authority,
    ...(value.outputSchemaDigest === undefined
      ? {}
      : { outputSchemaDigest: value.outputSchemaDigest }),
    ...(value.structuredOutputStatus === undefined
      ? {}
      : { structuredOutputStatus: value.structuredOutputStatus }),
    ...(value.acceptancePolicyDigest === undefined
      ? {}
      : { acceptancePolicyDigest: value.acceptancePolicyDigest }),
    ...(value.acceptanceStatus === undefined ? {} : { acceptanceStatus: value.acceptanceStatus }),
    ...(value.customAgentName === undefined ? {} : { customAgentName: value.customAgentName }),
    ...(value.customAgentDigest === undefined
      ? {}
      : { customAgentDigest: value.customAgentDigest }),
  };
}

function manifestProgressesValidly(
  existing: MutableSubagentPrivateRunManifestV2,
  next: MutableSubagentPrivateRunManifestV2,
  nextIsTerminal: boolean,
): boolean {
  if (existing.provenance !== "v2_native" || next.provenance !== "v2_native") {
    return isDeepStrictEqual(existing, next);
  }
  const {
    structuredOutputStatus: existingStatus,
    acceptanceStatus: existingAcceptanceStatus,
    ...existingImmutable
  } = existing;
  const {
    structuredOutputStatus: nextStatus,
    acceptanceStatus: nextAcceptanceStatus,
    ...nextImmutable
  } = next;
  if (!isDeepStrictEqual(existingImmutable, nextImmutable)) {
    return false;
  }
  if (!subagentAcceptanceStatusProgresses(existingAcceptanceStatus, nextAcceptanceStatus)) {
    return false;
  }
  if (existingStatus === nextStatus) return true;
  return (
    existingStatus === undefined &&
    nextStatus !== undefined &&
    (existing.outputSchemaDigest !== undefined || existing.acceptancePolicyDigest !== undefined) &&
    nextIsTerminal
  );
}

const NATIVE_MANIFEST_AUTHORITY_DIGESTS = new WeakMap<NativeSubagentPrivateRunManifestV2, string>();

function manifestAuthorityDigest(manifest: NativeSubagentPrivateRunManifestV2): string {
  const cached = NATIVE_MANIFEST_AUTHORITY_DIGESTS.get(manifest);
  if (cached !== undefined) return cached;
  const digest = subagentAuthorityDigestV2(manifest.authority);
  NATIVE_MANIFEST_AUTHORITY_DIGESTS.set(manifest, digest);
  return digest;
}

export function parseMutableSubagentPrivateRunManifestV2(
  value: unknown,
): MutableSubagentPrivateRunManifestV2 | undefined {
  if (!isRecord(value)) return undefined;
  return value.provenance === "v1_import"
    ? parseImportedManifest(value)
    : value.provenance === "v2_native"
      ? parseNativeManifest(value)
      : undefined;
}

function manifestMatchesSnapshot(
  manifest: MutableSubagentPrivateRunManifestV2,
  snapshot: SubagentRunSnapshotV2,
): boolean {
  if (
    manifest.runId !== snapshot.runId ||
    manifest.generationId !== snapshot.generationId ||
    manifest.childId !== snapshot.childId ||
    manifest.chatId !== snapshot.chatId ||
    manifest.workspaceId !== snapshot.workspaceId ||
    manifest.task !== snapshot.taskPreview
  ) {
    return false;
  }
  if (manifest.provenance === "v1_import") return snapshot.authorityRevision === 0;
  const authority = manifest.authority;
  return (
    snapshot.authorityRevision === authority.authorityRevision &&
    snapshot.runId === authority.runId &&
    snapshot.generationId === authority.generationId &&
    snapshot.chatId === authority.chatId &&
    snapshot.workspaceId === authority.workspaceId &&
    snapshot.depth === authority.depth &&
    snapshot.parentRunId === authority.parentRunId &&
    snapshot.execution === authority.execution &&
    snapshot.context === authority.context
  );
}

export function parseMutableSubagentRunDatabaseV2(
  value: unknown,
): MutableSubagentRunDatabaseV2 | undefined {
  if (
    !isRecord(value) ||
    !hasExactKeys(
      value,
      [
        "version",
        "storeRevision",
        "migration",
        "snapshots",
        "manifests",
        "approvals",
        "effects",
        "pendingChatDeletions",
        "deletionTransactions",
      ],
      ["backgroundRuns", "acceptanceRecords", "workflows"],
    ) ||
    value.version !== STORE_VERSION ||
    !positiveInteger(value.storeRevision) ||
    !Array.isArray(value.snapshots) ||
    !Array.isArray(value.manifests) ||
    value.snapshots.length > MAX_STORED_SUBAGENT_RUNS ||
    value.manifests.length !== value.snapshots.length ||
    !Array.isArray(value.approvals) ||
    value.approvals.length > MAX_DURABLE_SUBAGENT_EFFECTS ||
    !Array.isArray(value.effects) ||
    value.effects.length > MAX_DURABLE_SUBAGENT_EFFECTS ||
    value.effects.length !== value.approvals.length ||
    (value.backgroundRuns !== undefined && !Array.isArray(value.backgroundRuns)) ||
    (Array.isArray(value.backgroundRuns) &&
      value.backgroundRuns.length > MAX_STORED_SUBAGENT_RUNS) ||
    (value.acceptanceRecords !== undefined && !Array.isArray(value.acceptanceRecords)) ||
    (Array.isArray(value.acceptanceRecords) &&
      value.acceptanceRecords.length > MAX_SUBAGENT_ACCEPTANCE_RECORDS) ||
    (value.workflows !== undefined && !Array.isArray(value.workflows)) ||
    (Array.isArray(value.workflows) && value.workflows.length > MAX_STORED_WORKFLOW_RUNS_V2) ||
    !Array.isArray(value.pendingChatDeletions) ||
    value.pendingChatDeletions.length > MAX_SUBAGENT_CHAT_TOMBSTONES ||
    !Array.isArray(value.deletionTransactions) ||
    value.deletionTransactions.length !== 0
  ) {
    return undefined;
  }
  const migration = parseMigration(value.migration);
  const snapshots = value.snapshots.map(parseSubagentRunSnapshotV2);
  const manifests = value.manifests.map(parseMutableSubagentPrivateRunManifestV2);
  const approvals = value.approvals.map(parseDurableSubagentApprovalV2);
  const effects = value.effects.map(parseDurableSubagentEffectV2);
  const backgroundRuns = (value.backgroundRuns ?? []).map(parseBackgroundSubagentRunV2);
  const acceptanceRecords = (value.acceptanceRecords ?? []).map(parseSubagentAcceptanceRecordV2);
  const workflows = (value.workflows ?? []).map(parseWorkflowRunRecordV2);
  const pending = value.pendingChatDeletions;
  if (
    !migration ||
    snapshots.some((entry) => entry === undefined) ||
    manifests.some((entry) => entry === undefined) ||
    approvals.some((entry) => entry === undefined) ||
    effects.some((entry) => entry === undefined) ||
    backgroundRuns.some((entry) => entry === undefined) ||
    acceptanceRecords.some((entry) => entry === undefined) ||
    workflows.some((entry) => entry === undefined) ||
    pending.some((chatId) => !isSafeSubagentIdentifier(chatId)) ||
    new Set(pending).size !== pending.length
  ) {
    return undefined;
  }
  const parsedSnapshots = snapshots as SubagentRunSnapshotV2[];
  const parsedManifests = manifests as MutableSubagentPrivateRunManifestV2[];
  const parsedApprovals = approvals as DurableSubagentApprovalV2[];
  const parsedEffects = effects as DurableSubagentEffectV2[];
  const parsedBackgroundRuns = backgroundRuns as BackgroundSubagentRunV2[];
  const parsedAcceptanceRecords = acceptanceRecords as SubagentAcceptanceRecordV2[];
  const parsedWorkflows = workflows as WorkflowRunRecordV2[];
  const snapshotIds = new Set(parsedSnapshots.map(({ runId }) => runId));
  const manifestIds = new Set(parsedManifests.map(({ runId }) => runId));
  const pendingSet = new Set(pending as string[]);
  const snapshotsById = new Map(parsedSnapshots.map((snapshot) => [snapshot.runId, snapshot]));
  const manifestsById = new Map(parsedManifests.map((manifest) => [manifest.runId, manifest]));
  const approvalsById = new Map(parsedApprovals.map((approval) => [approval.approvalId, approval]));
  const effectsById = new Map(parsedEffects.map((effect) => [effect.effectId, effect]));
  const backgroundIds = new Set(parsedBackgroundRuns.map(({ snapshot }) => snapshot.runId));
  const acceptanceIds = new Set(parsedAcceptanceRecords.map(({ runId }) => runId));
  const workflowIds = new Set(parsedWorkflows.map(({ workflowId }) => workflowId));
  if (
    snapshotIds.size !== parsedSnapshots.length ||
    manifestIds.size !== parsedManifests.length ||
    snapshotIds.size !== manifestIds.size ||
    parsedManifests.some((manifest) => {
      const snapshot = snapshotsById.get(manifest.runId);
      return !snapshot || !manifestMatchesSnapshot(manifest, snapshot);
    }) ||
    parsedSnapshots.some(({ chatId }) => pendingSet.has(chatId)) ||
    approvalsById.size !== parsedApprovals.length ||
    effectsById.size !== parsedEffects.length ||
    parsedApprovals.some(({ approvalId }) => effectsById.has(approvalId)) ||
    new Set(parsedApprovals.map(({ effectId }) => effectId)).size !== parsedApprovals.length ||
    new Set(parsedEffects.map(({ approvalId }) => approvalId)).size !== parsedEffects.length ||
    new Set(parsedEffects.map(({ runId, toolCallId }) => `${runId}\0${toolCallId}`)).size !==
      parsedEffects.length ||
    backgroundIds.size !== parsedBackgroundRuns.length ||
    acceptanceIds.size !== parsedAcceptanceRecords.length ||
    workflowIds.size !== parsedWorkflows.length ||
    parsedWorkflows.some((wf) => pendingSet.has(wf.chatId)) ||
    parsedAcceptanceRecords.some((record) => {
      if (pendingSet.has(record.chatId)) return true;
      const snapshot = snapshotsById.get(record.runId);
      return (
        snapshot !== undefined &&
        (snapshot.chatId !== record.chatId || snapshot.workspaceId !== record.workspaceId)
      );
    }) ||
    parsedBackgroundRuns.some((run) => {
      const snapshot = snapshotsById.get(run.snapshot.runId);
      const manifest = manifestsById.get(run.snapshot.runId);
      return (
        !snapshot ||
        !manifest ||
        manifest.provenance !== "v2_native" ||
        !isDeepStrictEqual(snapshot, run.snapshot) ||
        !isDeepStrictEqual(manifest.authority, run.manifest.authority) ||
        manifest.task !== run.manifest.task ||
        pendingSet.has(run.snapshot.chatId)
      );
    }) ||
    parsedEffects.some((effect) => {
      const approval = approvalsById.get(effect.approvalId);
      const manifest = manifestsById.get(effect.runId);
      return (
        !approval ||
        !durableSubagentEffectRecordsMatchV2(approval, effect) ||
        !manifest ||
        manifest.provenance !== "v2_native" ||
        manifest.chatId !== effect.chatId ||
        manifest.childId !== effect.childId ||
        manifestAuthorityDigest(manifest) !== effect.authorityDigest ||
        pendingSet.has(effect.chatId)
      );
    })
  ) {
    return undefined;
  }
  return {
    version: STORE_VERSION,
    storeRevision: value.storeRevision,
    migration,
    snapshots: parsedSnapshots,
    manifests: parsedManifests,
    approvals: parsedApprovals,
    effects: parsedEffects,
    backgroundRuns: parsedBackgroundRuns,
    acceptanceRecords: parsedAcceptanceRecords,
    workflows: parsedWorkflows,
    pendingChatDeletions: [...(pending as string[])],
    deletionTransactions: [],
  };
}

function serializeValidatedDatabase(database: MutableSubagentRunDatabaseV2): string {
  if (
    database.version !== STORE_VERSION ||
    !positiveInteger(database.storeRevision) ||
    database.snapshots.length > MAX_STORED_SUBAGENT_RUNS ||
    database.manifests.length !== database.snapshots.length ||
    database.approvals.length > MAX_DURABLE_SUBAGENT_EFFECTS ||
    database.effects.length !== database.approvals.length ||
    database.backgroundRuns.length > MAX_STORED_SUBAGENT_RUNS ||
    database.acceptanceRecords.length > MAX_SUBAGENT_ACCEPTANCE_RECORDS ||
    (database.workflows !== undefined && database.workflows.length > MAX_STORED_WORKFLOW_RUNS_V2) ||
    database.pendingChatDeletions.length > MAX_SUBAGENT_CHAT_TOMBSTONES ||
    database.deletionTransactions.length !== 0
  ) {
    throw new Error("Invalid mutable subagent V2 database.");
  }
  const serialized = `${JSON.stringify(database)}\n`;
  if (Buffer.byteLength(serialized, "utf8") > MAX_SUBAGENT_RUN_STORE_BYTES) {
    throw new Error("Subagent V2 history exceeds the private store limit.");
  }
  return serialized;
}

function validateMutatedEffectPair(
  approval: DurableSubagentApprovalV2,
  effect: DurableSubagentEffectV2,
): void {
  const parsedApproval = parseDurableSubagentApprovalV2(approval);
  const parsedEffect = parseDurableSubagentEffectV2(effect);
  if (
    !parsedApproval ||
    !parsedEffect ||
    !durableSubagentEffectRecordsMatchV2(parsedApproval, parsedEffect)
  ) {
    throw new Error("Invalid mutable subagent V2 database.");
  }
}

interface SubagentRunStoreV2Indexes {
  snapshotsByRunId: Map<string, SubagentRunSnapshotV2>;
  manifestsByRunId: Map<string, MutableSubagentPrivateRunManifestV2>;
  snapshotsByChatId: Map<string, SubagentRunSnapshotV2[]>;
  backgroundByRunId: Map<string, BackgroundSubagentRunV2>;
  acceptanceByRunId: Map<string, SubagentAcceptanceRecordV2>;
  workflowsById: Map<string, WorkflowRunRecordV2>;
  approvalsById: Map<string, DurableSubagentApprovalV2>;
  effectsById: Map<string, DurableSubagentEffectV2>;
  effectsByApprovalId: Map<string, DurableSubagentEffectV2>;
  effectsByRunAndToolCall: Map<string, DurableSubagentEffectV2>;
  effectsByRunId: Map<string, DurableSubagentEffectV2[]>;
  effectsByChatId: Map<string, DurableSubagentEffectV2[]>;
  pendingDeletionSet: Set<string>;
}

interface CachedSubagentRunDatabaseV2 {
  database: MutableSubagentRunDatabaseV2;
  generation: SubagentRunStoreGeneration;
  rawBytes?: Buffer;
  indexes: SubagentRunStoreV2Indexes;
}

function effectToolCallKey(runId: string, toolCallId: string): string {
  return `${runId}\0${toolCallId}`;
}

function buildIndexes(database: MutableSubagentRunDatabaseV2): SubagentRunStoreV2Indexes {
  const snapshotsByRunId = new Map<string, SubagentRunSnapshotV2>();
  const manifestsByRunId = new Map<string, MutableSubagentPrivateRunManifestV2>();
  const snapshotsByChatId = new Map<string, SubagentRunSnapshotV2[]>();
  const backgroundByRunId = new Map<string, BackgroundSubagentRunV2>();
  const acceptanceByRunId = new Map<string, SubagentAcceptanceRecordV2>();
  const workflowsById = new Map<string, WorkflowRunRecordV2>();
  const approvalsById = new Map<string, DurableSubagentApprovalV2>();
  const effectsById = new Map<string, DurableSubagentEffectV2>();
  const effectsByApprovalId = new Map<string, DurableSubagentEffectV2>();
  const effectsByRunAndToolCall = new Map<string, DurableSubagentEffectV2>();
  const effectsByRunId = new Map<string, DurableSubagentEffectV2[]>();
  const effectsByChatId = new Map<string, DurableSubagentEffectV2[]>();

  for (const snapshot of database.snapshots) {
    snapshotsByRunId.set(snapshot.runId, snapshot);
    const byChat = snapshotsByChatId.get(snapshot.chatId);
    if (byChat) byChat.push(snapshot);
    else snapshotsByChatId.set(snapshot.chatId, [snapshot]);
  }
  for (const [chatId, chatSnapshots] of snapshotsByChatId) {
    if (chatSnapshots.length > 1) {
      snapshotsByChatId.set(chatId, newestFirst(chatSnapshots));
    }
  }
  for (const manifest of database.manifests) {
    manifestsByRunId.set(manifest.runId, manifest);
  }
  for (const run of database.backgroundRuns) {
    backgroundByRunId.set(run.snapshot.runId, run);
  }
  for (const record of database.acceptanceRecords) {
    acceptanceByRunId.set(record.runId, record);
  }
  for (const wf of database.workflows ?? []) {
    workflowsById.set(wf.workflowId, wf);
  }
  for (const approval of database.approvals) {
    approvalsById.set(approval.approvalId, approval);
  }
  for (const effect of database.effects) {
    effectsById.set(effect.effectId, effect);
    effectsByApprovalId.set(effect.approvalId, effect);
    effectsByRunAndToolCall.set(effectToolCallKey(effect.runId, effect.toolCallId), effect);
    const byRun = effectsByRunId.get(effect.runId);
    if (byRun) byRun.push(effect);
    else effectsByRunId.set(effect.runId, [effect]);
    const byChat = effectsByChatId.get(effect.chatId);
    if (byChat) byChat.push(effect);
    else effectsByChatId.set(effect.chatId, [effect]);
  }

  return {
    snapshotsByRunId,
    manifestsByRunId,
    snapshotsByChatId,
    backgroundByRunId,
    acceptanceByRunId,
    workflowsById,
    approvalsById,
    effectsById,
    effectsByApprovalId,
    effectsByRunAndToolCall,
    effectsByRunId,
    effectsByChatId,
    pendingDeletionSet: new Set(database.pendingChatDeletions),
  };
}

function patchSnapshotRunIndex(
  indexes: SubagentRunStoreV2Indexes,
  snapshot: SubagentRunSnapshotV2,
  manifest: MutableSubagentPrivateRunManifestV2,
): void {
  indexes.snapshotsByRunId.set(snapshot.runId, snapshot);
  indexes.manifestsByRunId.set(manifest.runId, manifest);
  const existingChat = indexes.snapshotsByChatId.get(snapshot.chatId);
  if (!existingChat) {
    indexes.snapshotsByChatId.set(snapshot.chatId, [snapshot]);
  } else {
    indexes.snapshotsByChatId.set(
      snapshot.chatId,
      newestFirst([snapshot, ...existingChat.filter((entry) => entry.runId !== snapshot.runId)]),
    );
  }
}

function upsertEffectInList(
  map: Map<string, DurableSubagentEffectV2[]>,
  key: string,
  effect: DurableSubagentEffectV2,
  replace: boolean,
): void {
  const existing = map.get(key);
  if (!existing) {
    map.set(key, [effect]);
    return;
  }
  if (!replace) {
    map.set(key, [...existing, effect]);
    return;
  }
  const idx = existing.findIndex((candidate) => candidate.effectId === effect.effectId);
  const next = [...existing];
  if (idx >= 0) next[idx] = effect;
  else next.push(effect);
  map.set(key, next);
}

function patchEffectPairIndex(
  indexes: SubagentRunStoreV2Indexes,
  approval: DurableSubagentApprovalV2,
  effect: DurableSubagentEffectV2,
  replace: boolean,
): void {
  indexes.approvalsById.set(approval.approvalId, approval);
  indexes.effectsById.set(effect.effectId, effect);
  indexes.effectsByApprovalId.set(effect.approvalId, effect);
  indexes.effectsByRunAndToolCall.set(effectToolCallKey(effect.runId, effect.toolCallId), effect);
  upsertEffectInList(indexes.effectsByRunId, effect.runId, effect, replace);
  upsertEffectInList(indexes.effectsByChatId, effect.chatId, effect, replace);
}

function decode(contents: Buffer): string {
  try {
    return STRICT_UTF8.decode(contents);
  } catch {
    throw new Error("Subagent V2 storage contains unreadable evidence and was preserved.");
  }
}

function parseDurableContents(contents: Buffer): MutableSubagentRunDatabaseV2 {
  if (contents.byteLength > MAX_SUBAGENT_RUN_STORE_BYTES) {
    throw new Error("Subagent V2 storage contains oversized evidence and was preserved.");
  }
  const serialized = decode(contents);
  let value: unknown;
  try {
    assertUniqueJsonObjectKeys(serialized);
    value = JSON.parse(serialized) as unknown;
  } catch {
    throw new Error("Subagent V2 storage contains unreadable evidence and was preserved.");
  }
  const database = parseMutableSubagentRunDatabaseV2(value);
  if (!database)
    throw new Error("Subagent V2 storage contains invalid evidence and was preserved.");
  return database;
}

function newestFirst(values: readonly SubagentRunSnapshotV2[]): SubagentRunSnapshotV2[] {
  return [...values].sort(
    (left, right) =>
      right.updatedAt - left.updatedAt ||
      right.revision - left.revision ||
      left.runId.localeCompare(right.runId),
  );
}

function interrupt(snapshot: SubagentRunSnapshotV2, now: number): SubagentRunSnapshotV2 {
  if (!SUBAGENT_V2_ACTIVE_STATES.has(snapshot.state)) return snapshot;
  if (snapshot.revision >= Number.MAX_SAFE_INTEGER) {
    throw new Error("Active subagent V2 evidence cannot be reconciled losslessly.");
  }
  const interrupted = parseSubagentRunSnapshotV2({
    ...snapshot,
    revision: snapshot.revision + 1,
    state: "interrupted",
    activity: "Interrupted after Aiden restarted.",
    updatedAt: Math.max(snapshot.updatedAt, now),
    finishedAt: Math.max(snapshot.updatedAt, now),
  });
  if (!interrupted) throw new Error("Active subagent V2 evidence cannot be reconciled losslessly.");
  return interrupted;
}

const STARTUP_CANCELLED_EFFECT_DIGEST = subagentEffectEvidenceDigestV2(
  "startup_cancelled_before_dispatch",
);
const STARTUP_UNKNOWN_EFFECT_DIGEST = subagentEffectEvidenceDigestV2(
  "startup_dispatch_outcome_unknown",
);
const EXPLICIT_CANCELLED_EFFECT_DIGEST = subagentEffectEvidenceDigestV2(
  "cancelled_before_dispatch",
);
const TERMINAL_WRITE_UNKNOWN_EFFECT_DIGEST = subagentEffectEvidenceDigestV2(
  "terminal_persistence_failed_outcome_unknown",
);

function effectOwnerMatches(
  effect: DurableSubagentEffectV2,
  owner: DurableSubagentEffectOwnerV2,
): boolean {
  return (
    effect.effectId === owner.effectId &&
    effect.approvalId === owner.approvalId &&
    effect.runId === owner.runId &&
    effect.chatId === owner.chatId
  );
}

function reconcileEffectsAfterRestart(
  database: MutableSubagentRunDatabaseV2,
  restartTime: number,
): Pick<MutableSubagentRunDatabaseV2, "approvals" | "effects"> | undefined {
  let changed = false;
  const effects = database.effects.map((effect) => {
    if (
      effect.state !== "prepared" &&
      effect.state !== "authorized" &&
      effect.state !== "dispatch_started"
    ) {
      return effect;
    }
    changed = true;
    const updatedAt = Math.max(effect.updatedAt, restartTime);
    return effect.state === "dispatch_started"
      ? {
          ...effect,
          state: "unknown" as const,
          updatedAt,
          terminalDigest: STARTUP_UNKNOWN_EFFECT_DIGEST,
        }
      : {
          ...effect,
          state: "cancelled_before_dispatch" as const,
          updatedAt,
          terminalDigest: STARTUP_CANCELLED_EFFECT_DIGEST,
        };
  });
  if (!changed) return undefined;
  const effectsByApproval = new Map(effects.map((effect) => [effect.approvalId, effect]));
  const approvals = database.approvals.map((approval) => {
    const effect = effectsByApproval.get(approval.approvalId)!;
    return {
      ...approval,
      state:
        effect.state === "cancelled_before_dispatch"
          ? ("cancelled" as const)
          : ("consumed" as const),
      updatedAt: effect.updatedAt,
    };
  });
  return { approvals, effects };
}

export function createSubagentRunStoreV2(
  resolveDirectory: () => Promise<string>,
  options: SubagentRunStoreV2Options = {},
) {
  const maxRuns = options.maxRuns ?? MAX_STORED_SUBAGENT_RUNS;
  if (!positiveInteger(maxRuns) || maxRuns > MAX_STORED_SUBAGENT_RUNS) {
    throw new Error("Invalid subagent V2 history limit.");
  }
  const now = options.now ?? Date.now;
  const storageFactory = options.storageFactory ?? createNativeSubagentRunStoreStorage;
  let storagePromise: Promise<SubagentRunStoreStorage> | undefined;
  let operationTail: Promise<void> = Promise.resolve();
  let initialized = false;
  let preparedAndCleanedUp = false;
  let cache: CachedSubagentRunDatabaseV2 | undefined;
  const deletedChats = new Set<string>();
  const localDeletionAttempts = new Set<string>();
  const runReservations = new Set<string>();
  const localUnknownEffects = new Map<string, DurableSubagentEffectV2>();

  function serialized<T>(operation: () => Promise<T>): Promise<T> {
    const result = operationTail.then(operation, operation);
    operationTail = result.then(
      () => undefined,
      () => undefined,
    );
    return result;
  }

  async function storage(): Promise<SubagentRunStoreStorage> {
    if (!storagePromise) {
      storagePromise = resolveDirectory().then((directory) => {
        if (!directory.startsWith("/"))
          throw new Error("Subagent V2 storage requires an absolute directory.");
        return storageFactory(directory);
      });
    }
    return storagePromise;
  }

  function requireInitialized(): void {
    if (!initialized) throw new Error("Subagent V2 storage is not initialized.");
  }

  function currentTime(): number {
    const value = now();
    if (!Number.isFinite(value) || value < 0) throw new Error("Invalid subagent V2 store clock.");
    return value;
  }

  function reconcileLocalState(cached: CachedSubagentRunDatabaseV2): void {
    for (const [effectId, local] of localUnknownEffects) {
      const persisted = cached.indexes.effectsById.get(effectId);
      if (persisted && isDurableSubagentEffectTerminalV2(persisted.state)) {
        localUnknownEffects.delete(effectId);
      } else if (!persisted || !effectOwnerMatches(persisted, local)) {
        localUnknownEffects.delete(effectId);
      }
    }
    const durableDeletions = cached.indexes.pendingDeletionSet;
    for (const chatId of durableDeletions) deletedChats.add(chatId);
    for (const chatId of deletedChats) {
      if (!durableDeletions.has(chatId) && !localDeletionAttempts.has(chatId)) {
        deletedChats.delete(chatId);
      }
    }
  }

  async function read(forceReload = false): Promise<CachedSubagentRunDatabaseV2> {
    const storeStorage = await storage();
    if (!forceReload && cache !== undefined && storeStorage.stat !== undefined) {
      let statResult: SubagentRunStoreStatResult | undefined;
      try {
        statResult = await storeStorage.stat();
      } catch (error) {
        cache = undefined;
        if (!(error instanceof SubagentRunStoreStorageError) || error.failure !== "invalid_mode") {
          throw error;
        }
      }
      if (statResult !== undefined) {
        if (statResult.status === "missing") {
          cache = undefined;
          throw new Error("Committed subagent V2 storage is missing.");
        }
        if (statResult.status === "oversized") {
          cache = undefined;
          throw new Error("Subagent V2 storage contains oversized evidence and was preserved.");
        }
        if (cache !== undefined && statResult.generation === cache.generation) {
          reconcileLocalState(cache);
          return cache;
        }
        cache = undefined;
      }
    }

    const previousCache = forceReload ? undefined : cache;
    cache = undefined;
    const durable = await storeStorage.read();
    if (durable.status === "missing") throw new Error("Committed subagent V2 storage is missing.");
    if (durable.status === "oversized")
      throw new Error("Subagent V2 storage contains oversized evidence and was preserved.");
    if (
      previousCache !== undefined &&
      storeStorage.stat === undefined &&
      durable.generation === previousCache.generation &&
      previousCache.rawBytes !== undefined &&
      durable.contents.equals(previousCache.rawBytes)
    ) {
      cache = previousCache;
      reconcileLocalState(cache);
      return cache;
    }
    const database = parseDurableContents(durable.contents);
    if (database.migration.status !== "committed") {
      throw new Error("Subagent V2 storage is not committed.");
    }
    const loaded: CachedSubagentRunDatabaseV2 = {
      database,
      generation: durable.generation,
      ...(storeStorage.stat === undefined ? { rawBytes: Buffer.from(durable.contents) } : {}),
      indexes: buildIndexes(database),
    };
    cache = loaded;
    reconcileLocalState(loaded);
    return loaded;
  }

  async function write(
    expected: SubagentRunStoreGeneration,
    database: MutableSubagentRunDatabaseV2,
    patchIndexes?: (indexes: SubagentRunStoreV2Indexes) => void,
  ): Promise<void> {
    const serializedJson = serializeValidatedDatabase(database);
    const storeStorage = await storage();
    const reusableIndexes =
      patchIndexes && cache?.generation === expected ? cache.indexes : undefined;
    cache = undefined;
    const nextGeneration = await storeStorage.write(expected, serializedJson);
    let indexes: SubagentRunStoreV2Indexes;
    if (patchIndexes && reusableIndexes) {
      patchIndexes(reusableIndexes);
      indexes = reusableIndexes;
    } else {
      indexes = buildIndexes(database);
    }
    cache = {
      database,
      generation: nextGeneration,
      ...(storeStorage.stat === undefined ? { rawBytes: Buffer.from(serializedJson, "utf8") } : {}),
      indexes,
    };
  }

  async function mutate(
    transform: (current: CachedSubagentRunDatabaseV2) => MutableSubagentRunDatabaseV2 | undefined,
    skipInitialRead = false,
    patchIndexes?: (indexes: SubagentRunStoreV2Indexes) => void,
  ): Promise<MutableSubagentRunDatabaseV2> {
    for (let attempt = 0; attempt <= MAX_NATIVE_GENERATION_CONFLICT_RETRIES; attempt += 1) {
      const current =
        attempt === 0 && skipInitialRead && cache !== undefined ? cache : await read(attempt > 0);
      const next = transform(current);
      if (!next) return current.database;
      try {
        await write(current.generation, next, patchIndexes);
        return next;
      } catch (error) {
        if (
          !(error instanceof SubagentRunStoreStorageError) ||
          error.failure !== "destination_changed" ||
          attempt >= MAX_NATIVE_GENERATION_CONFLICT_RETRIES
        ) {
          throw error;
        }
      }
    }
    throw new Error("Subagent V2 storage could not merge a newer generation.");
  }

  function projectRunEffectActivity(
    cached: CachedSubagentRunDatabaseV2,
    runId: string,
    chatId: string,
  ): SubagentEffectActivityV1[] {
    const effects = cached.indexes.effectsByRunId.get(runId);
    if (!effects || effects.length === 0) return [];
    return effects
      .filter((effect) => effect.chatId === chatId)
      .map((effect) => localUnknownEffects.get(effect.effectId) ?? effect)
      .sort(
        (left, right) =>
          left.updatedAt - right.updatedAt || left.effectId.localeCompare(right.effectId),
      )
      .map(projectDurableSubagentEffectActivityV1);
  }

  async function transitionEffect(
    value: unknown,
    expectedState: DurableSubagentEffectStateV2,
    nextState: DurableSubagentEffectStateV2,
    approvalState: DurableSubagentApprovalV2["state"],
  ): Promise<DurableSubagentEffectV2> {
    const owner = parseDurableSubagentEffectOwnerV2(value);
    if (!owner) throw new Error("Invalid durable subagent V2 effect owner.");
    return serialized(async () => {
      requireInitialized();
      const updatedAt = currentTime();
      let transitioned: DurableSubagentEffectV2 | undefined;
      let nextApproval: DurableSubagentApprovalV2 | undefined;
      let expiredBeforeDispatch = false;
      await mutate(
        ({ database, indexes }) => {
          const effect = indexes.effectsById.get(owner.effectId);
          if (!effect || !effectOwnerMatches(effect, owner)) {
            throw new Error("Durable subagent V2 effect ownership mismatch.");
          }
          if (effect.state !== expectedState) {
            throw new Error(
              `Durable subagent V2 effect cannot move from ${effect.state} to ${nextState}.`,
            );
          }
          if (indexes.pendingDeletionSet.has(effect.chatId)) {
            throw new Error("Invalid mutable subagent V2 database.");
          }
          const approval = indexes.approvalsById.get(owner.approvalId);
          if (!approval) {
            throw new Error("Invalid mutable subagent V2 database.");
          }
          const effectIndex = database.effects.findIndex(
            ({ effectId }) => effectId === owner.effectId,
          );
          const approvalIndex = database.approvals.findIndex(
            ({ approvalId }) => approvalId === owner.approvalId,
          );
          if (expectedState === "prepared" && approval.expiresAt <= updatedAt) {
            throw new Error("Durable subagent V2 approval expired before authorization.");
          }
          if (expectedState === "authorized" && approval.expiresAt <= updatedAt) {
            expiredBeforeDispatch = true;
            transitioned = {
              ...effect,
              state: "cancelled_before_dispatch",
              updatedAt: Math.max(effect.updatedAt, updatedAt),
              terminalDigest: EXPLICIT_CANCELLED_EFFECT_DIGEST,
            };
            nextApproval = {
              ...approval,
              state: "cancelled",
              updatedAt: transitioned.updatedAt,
            };
            validateMutatedEffectPair(nextApproval, transitioned);
            const approvals = [...database.approvals];
            approvals[approvalIndex] = nextApproval;
            const effects = [...database.effects];
            effects[effectIndex] = transitioned;
            return {
              ...database,
              storeRevision: database.storeRevision + 1,
              approvals,
              effects,
            };
          }
          transitioned = {
            ...effect,
            state: nextState,
            updatedAt: Math.max(effect.updatedAt, updatedAt),
          };
          nextApproval = {
            ...approval,
            state: approvalState,
            updatedAt: transitioned.updatedAt,
          };
          validateMutatedEffectPair(nextApproval, transitioned);
          const approvals = [...database.approvals];
          approvals[approvalIndex] = nextApproval;
          const effects = [...database.effects];
          effects[effectIndex] = transitioned;
          return { ...database, storeRevision: database.storeRevision + 1, approvals, effects };
        },
        false,
        (indexes) => {
          if (nextApproval && transitioned) {
            patchEffectPairIndex(indexes, nextApproval, transitioned, true);
          }
        },
      );
      if (expiredBeforeDispatch) {
        throw new Error("Durable subagent V2 approval expired before dispatch.");
      }
      return structuredClone(transitioned!);
    });
  }

  function isValidBackgroundTerminalNoticeDelivery(
    current: BackgroundSubagentRunV2,
    next: BackgroundSubagentRunV2,
  ): boolean {
    if (SUBAGENT_V2_ACTIVE_STATES.has(current.snapshot.state)) return false;
    if (current.noticeDelivered === true || next.noticeDelivered !== true) return false;
    if (next.snapshot.revision !== current.snapshot.revision + 1) return false;
    return (
      isDeepStrictEqual({ ...current.snapshot, revision: next.snapshot.revision }, next.snapshot) &&
      isDeepStrictEqual({ ...current, snapshot: next.snapshot, noticeDelivered: true }, next)
    );
  }

  function nativeManifestForBackground(
    run: BackgroundSubagentRunV2,
  ): NativeSubagentPrivateRunManifestV2 {
    return {
      version: STORE_VERSION,
      provenance: "v2_native",
      runId: run.snapshot.runId,
      generationId: run.snapshot.generationId,
      childId: run.snapshot.childId,
      chatId: run.snapshot.chatId,
      workspaceId: run.snapshot.workspaceId,
      task: run.manifest.task,
      reusableAuthority: false,
      authority: run.manifest.authority,
      ...(run.manifest.outputSchemaDigest === undefined
        ? {}
        : { outputSchemaDigest: run.manifest.outputSchemaDigest }),
      ...(run.structuredOutputStatus === undefined
        ? {}
        : { structuredOutputStatus: run.structuredOutputStatus }),
      ...(run.manifest.acceptancePolicyDigest === undefined
        ? {}
        : { acceptancePolicyDigest: run.manifest.acceptancePolicyDigest }),
      ...(run.acceptanceStatus === undefined ? {} : { acceptanceStatus: run.acceptanceStatus }),
      ...(run.manifest.customAgentName === undefined
        ? {}
        : { customAgentName: run.manifest.customAgentName }),
      ...(run.manifest.customAgentDigest === undefined
        ? {}
        : { customAgentDigest: run.manifest.customAgentDigest }),
    };
  }

  const background: BackgroundSubagentStoreV2 = {
    async get(runId) {
      if (!isSafeSubagentIdentifier(runId)) return null;
      return serialized(async () => {
        requireInitialized();
        const run = (await read()).indexes.backgroundByRunId.get(runId);
        return run && !deletedChats.has(run.snapshot.chatId) ? structuredClone(run) : null;
      });
    },

    async list() {
      return serialized(async () => {
        requireInitialized();
        return (await read()).database.backgroundRuns
          .filter((run) => !deletedChats.has(run.snapshot.chatId))
          .map((run) => structuredClone(run));
      });
    },

    async put(value, expectedRevision) {
      const run = parseBackgroundSubagentRunV2(value);
      if (!run || (expectedRevision !== null && !positiveInteger(expectedRevision))) {
        throw new Error("Invalid private background lifecycle record.");
      }
      return serialized(async () => {
        requireInitialized();
        if (deletedChats.has(run.snapshot.chatId)) {
          throw new Error("Background lifecycle is no longer available for this chat.");
        }
        let applied = false;
        let patchedManifest: MutableSubagentPrivateRunManifestV2 | undefined;
        await mutate(
          ({ database, indexes }) => {
            if (indexes.pendingDeletionSet.has(run.snapshot.chatId)) {
              deletedChats.add(run.snapshot.chatId);
              throw new Error("Background lifecycle is no longer available for this chat.");
            }
            const current = indexes.backgroundByRunId.get(run.snapshot.runId);
            if (
              expectedRevision === null
                ? current !== undefined || indexes.snapshotsByRunId.has(run.snapshot.runId)
                : !current || current.snapshot.revision !== expectedRevision
            ) {
              applied = false;
              return undefined;
            }
            const manifest = nativeManifestForBackground(run);
            if (!manifestMatchesSnapshot(manifest, run.snapshot)) {
              throw new Error("Invalid mutable subagent V2 database.");
            }
            if (current) {
              const existingSnapshot = indexes.snapshotsByRunId.get(run.snapshot.runId);
              const existingManifest = indexes.manifestsByRunId.get(run.snapshot.runId);
              const progresses =
                existingSnapshot !== undefined &&
                ((run.snapshot.revision > existingSnapshot.revision &&
                  subagentRunSnapshotProgresses(existingSnapshot, run.snapshot)) ||
                  isValidBackgroundTerminalNoticeDelivery(current, run));
              if (
                !existingSnapshot ||
                !existingManifest ||
                !sameSubagentRunSnapshotIdentity(existingSnapshot, run.snapshot) ||
                !manifestProgressesValidly(
                  existingManifest,
                  manifest,
                  !SUBAGENT_V2_ACTIVE_STATES.has(run.snapshot.state),
                ) ||
                !progresses
              ) {
                throw new Error("Background lifecycle identity or progression changed.");
              }
            } else if (database.snapshots.length >= maxRuns) {
              throw new Error("Subagent V2 history is at capacity.");
            }
            applied = true;
            patchedManifest = manifest;
            const snapshots = newestFirst([
              run.snapshot,
              ...database.snapshots.filter(({ runId }) => runId !== run.snapshot.runId),
            ]);
            const manifests = [
              manifest,
              ...database.manifests.filter(({ runId }) => runId !== run.snapshot.runId),
            ];
            const backgroundRuns = [
              run,
              ...database.backgroundRuns.filter(
                (candidate) => candidate.snapshot.runId !== run.snapshot.runId,
              ),
            ];
            return {
              ...database,
              storeRevision: database.storeRevision + 1,
              snapshots,
              manifests,
              backgroundRuns,
            };
          },
          false,
          (indexes) => {
            if (applied && patchedManifest) {
              patchSnapshotRunIndex(indexes, run.snapshot, patchedManifest);
              indexes.backgroundByRunId.set(run.snapshot.runId, run);
            }
          },
        );
        return applied;
      });
    },
  };

  return {
    background,
    async reserveRun(runId: string): Promise<void> {
      if (!isSafeSubagentIdentifier(runId)) {
        throw new Error("Invalid subagent V2 run reservation.");
      }
      await serialized(async () => {
        requireInitialized();
        if (runReservations.has(runId)) return;
        const { database, indexes } = await read();
        if (indexes.snapshotsByRunId.has(runId)) {
          throw new Error("Subagent V2 run identity was reused.");
        }
        if (database.snapshots.length + runReservations.size >= maxRuns) {
          throw new Error(
            "Subagent V2 history is at capacity. Delete an older chat before starting more delegated work.",
          );
        }
        runReservations.add(runId);
      });
    },

    releaseRunReservation(runId: string): void {
      runReservations.delete(runId);
    },

    /**
     * Run a startup preparation callback on this store's single storage handle
     * and prime its cache so `initialize()` avoids duplicate cleanup, read, and parse.
     */
    async prepareWithStorage<T>(
      fn: (storeStorage: SubagentRunStoreStorage) => Promise<{
        database:
          | MutableSubagentRunDatabaseV2
          | Omit<
              MutableSubagentRunDatabaseV2,
              "backgroundRuns" | "acceptanceRecords" | "workflows"
            >;
        generation: SubagentRunStoreGeneration;
        rawBytes?: Buffer;
        result?: T;
      }>,
    ): Promise<T | undefined> {
      return serialized(async () => {
        if (initialized) return undefined;
        const storeStorage = await storage();
        preparedAndCleanedUp = false;
        cache = undefined;
        const prepared = await fn(storeStorage);
        const normalized: MutableSubagentRunDatabaseV2 = {
          ...prepared.database,
          backgroundRuns:
            "backgroundRuns" in prepared.database ? [...prepared.database.backgroundRuns] : [],
          acceptanceRecords:
            "acceptanceRecords" in prepared.database
              ? [...prepared.database.acceptanceRecords]
              : [],
          workflows:
            "workflows" in prepared.database && prepared.database.workflows
              ? [...prepared.database.workflows]
              : [],
        };
        cache = {
          database: normalized,
          generation: prepared.generation,
          ...(storeStorage.stat === undefined && prepared.rawBytes
            ? { rawBytes: Buffer.from(prepared.rawBytes) }
            : {}),
          indexes: buildIndexes(normalized),
        };
        reconcileLocalState(cache);
        preparedAndCleanedUp = true;
        return prepared.result;
      });
    },

    async initialize(): Promise<void> {
      await serialized(async () => {
        if (initialized) return;
        const skipCleanupAndRead = preparedAndCleanedUp && cache !== undefined;
        preparedAndCleanedUp = false;
        if (!skipCleanupAndRead) {
          await (await storage()).cleanup();
        }
        const restartTime = currentTime();
        await mutate(({ database }) => {
          const snapshots = database.snapshots.map((snapshot) => interrupt(snapshot, restartTime));
          const snapshotsByRunId = new Map(snapshots.map((snapshot) => [snapshot.runId, snapshot]));
          const backgroundRuns = database.backgroundRuns.map((run) => {
            const snapshot = snapshotsByRunId.get(run.snapshot.runId)!;
            if (snapshot === run.snapshot) return run;
            const nextEvent = {
              sequence: (run.events[run.events.length - 1]?.sequence ?? 0) + 1,
              at: snapshot.updatedAt,
              kind: "reconciled" as const,
              state: snapshot.state,
            };
            const reconciledRun = parseBackgroundSubagentRunV2({
              ...run,
              snapshot,
              events:
                run.events.length >= MAX_BACKGROUND_EVENTS_V2
                  ? [...run.events.slice(1), nextEvent]
                  : [...run.events, nextEvent],
            });
            if (!reconciledRun) {
              throw new Error("Active subagent V2 evidence cannot be reconciled losslessly.");
            }
            return reconciledRun;
          });
          const reconciledEffects = reconcileEffectsAfterRestart(database, restartTime);
          if (reconciledEffects) {
            for (let index = 0; index < reconciledEffects.effects.length; index += 1) {
              if (reconciledEffects.effects[index] !== database.effects[index]) {
                validateMutatedEffectPair(
                  reconciledEffects.approvals[index]!,
                  reconciledEffects.effects[index]!,
                );
              }
            }
          }
          const workflows = (database.workflows ?? []).map((wf) =>
            reconcileWorkflowRunAfterRestart(wf, restartTime),
          );
          if (
            snapshots.every((snapshot, index) => snapshot === database.snapshots[index]) &&
            backgroundRuns.every((run, index) => run === database.backgroundRuns[index]) &&
            workflows.every((wf, index) => wf === (database.workflows ?? [])[index]) &&
            !reconciledEffects
          )
            return undefined;
          return {
            ...database,
            storeRevision: database.storeRevision + 1,
            snapshots,
            backgroundRuns,
            workflows,
            ...(reconciledEffects ?? {}),
          };
        }, skipCleanupAndRead);
        initialized = true;
      });
    },

    async upsert(value: unknown, manifestValue: unknown): Promise<SubagentRunSnapshotV2> {
      const snapshot = parseSubagentRunSnapshotV2(value);
      const manifest = parseMutableSubagentPrivateRunManifestV2(manifestValue);
      if (!snapshot || !manifest || !manifestMatchesSnapshot(manifest, snapshot)) {
        throw new Error("Invalid subagent V2 run and manifest.");
      }
      return serialized(async () => {
        requireInitialized();
        if (deletedChats.has(snapshot.chatId))
          throw new Error("Subagent history is no longer available for this chat.");
        await mutate(
          ({ database, indexes }) => {
            if (indexes.pendingDeletionSet.has(snapshot.chatId)) {
              deletedChats.add(snapshot.chatId);
              throw new Error("Subagent history is no longer available for this chat.");
            }
            const existing = indexes.snapshotsByRunId.get(snapshot.runId);
            if (existing) {
              const existingManifest = indexes.manifestsByRunId.get(snapshot.runId)!;
              if (
                !sameSubagentRunSnapshotIdentity(existing, snapshot) ||
                !manifestProgressesValidly(
                  existingManifest,
                  manifest,
                  !SUBAGENT_V2_ACTIVE_STATES.has(snapshot.state),
                )
              ) {
                throw new Error("Subagent V2 run identity or authority cannot change.");
              }
              if (snapshot.revision <= existing.revision) {
                if (isDeepStrictEqual(snapshot, existing)) return undefined;
                throw new Error("Subagent V2 run revisions must increase monotonically.");
              }
              if (!subagentRunSnapshotProgresses(existing, snapshot))
                throw new Error("Subagent V2 lifecycle cannot move backward.");
              const existingBackground = indexes.backgroundByRunId.get(snapshot.runId);
              if (existingBackground && !isDeepStrictEqual(existingBackground.snapshot, snapshot)) {
                throw new Error("Invalid mutable subagent V2 database.");
              }
            } else if (
              database.snapshots.length +
                runReservations.size -
                (runReservations.has(snapshot.runId) ? 1 : 0) >=
              maxRuns
            ) {
              throw new Error(
                "Subagent V2 history is at capacity. Delete an older chat before starting more delegated work.",
              );
            }
            const snapshots = newestFirst([
              snapshot,
              ...database.snapshots.filter(({ runId }) => runId !== snapshot.runId),
            ]);
            const manifests = [
              manifest,
              ...database.manifests.filter(({ runId }) => runId !== snapshot.runId),
            ];
            return { ...database, storeRevision: database.storeRevision + 1, snapshots, manifests };
          },
          false,
          (indexes) => {
            patchSnapshotRunIndex(indexes, snapshot, manifest);
          },
        );
        runReservations.delete(snapshot.runId);
        return structuredClone(snapshot);
      });
    },

    async get(runId: string): Promise<SubagentRunSnapshotV2 | null> {
      if (!isSafeSubagentIdentifier(runId)) return null;
      return serialized(async () => {
        requireInitialized();
        const { indexes } = await read();
        const snapshot = indexes.snapshotsByRunId.get(runId);
        return snapshot && !deletedChats.has(snapshot.chatId)
          ? projectWorkflowResumability(snapshot, indexes.workflowsById)
          : null;
      });
    },

    async listByChat(chatId: string): Promise<SubagentRunSnapshotV2[]> {
      if (!isSafeSubagentIdentifier(chatId)) return markTrustedSubagentRunSnapshotList([]);
      return serialized(async () => {
        requireInitialized();
        const { indexes } = await read();
        if (deletedChats.has(chatId)) return markTrustedSubagentRunSnapshotList([]);
        const chatSnapshots = indexes.snapshotsByChatId.get(chatId) ?? [];
        return markTrustedSubagentRunSnapshotList(
          chatSnapshots.map((snapshot) =>
            projectWorkflowResumability(snapshot, indexes.workflowsById),
          ),
        );
      });
    },

    async getWithEffectActivity(
      runId: string,
      chatId: string,
    ): Promise<{ snapshot: SubagentRunSnapshotV2; effects: SubagentEffectActivityV1[] } | null> {
      if (!isSafeSubagentIdentifier(runId) || !isSafeSubagentIdentifier(chatId)) return null;
      return serialized(async () => {
        requireInitialized();
        const cached = await read();
        const snapshot = cached.indexes.snapshotsByRunId.get(runId);
        if (!snapshot || snapshot.chatId !== chatId || deletedChats.has(chatId)) return null;
        return {
          snapshot: projectWorkflowResumability(snapshot, cached.indexes.workflowsById),
          effects: projectRunEffectActivity(cached, runId, chatId),
        };
      });
    },

    async prepareEffect(value: unknown): Promise<DurableSubagentEffectV2> {
      const input = parsePrepareDurableSubagentEffectV2Input(value);
      if (!input) throw new Error("Invalid durable subagent V2 effect preparation.");
      return serialized(async () => {
        requireInitialized();
        const preparedAt = currentTime();
        if (input.expiresAt <= preparedAt)
          throw new Error("Durable subagent V2 approval is already expired.");
        let prepared: DurableSubagentEffectV2 | undefined;
        let preparedApproval: DurableSubagentApprovalV2 | undefined;
        await mutate(
          ({ database, indexes }) => {
            if (indexes.pendingDeletionSet.has(input.chatId) || deletedChats.has(input.chatId)) {
              throw new Error("Subagent history is no longer available for this chat.");
            }
            const manifest = indexes.manifestsByRunId.get(input.runId);
            if (
              !manifest ||
              manifest.provenance !== "v2_native" ||
              manifest.chatId !== input.chatId ||
              manifest.childId !== input.childId ||
              manifestAuthorityDigest(manifest) !== input.authorityDigest
            ) {
              throw new Error("Durable subagent V2 effect ownership does not match its run.");
            }
            if (database.effects.length >= MAX_DURABLE_SUBAGENT_EFFECTS) {
              throw new Error("Durable subagent V2 effect history is at capacity.");
            }
            if (
              input.approvalId === input.effectId ||
              indexes.effectsById.has(input.effectId) ||
              indexes.effectsByApprovalId.has(input.approvalId) ||
              indexes.effectsById.has(input.approvalId) ||
              indexes.approvalsById.has(input.effectId) ||
              indexes.effectsByRunAndToolCall.has(effectToolCallKey(input.runId, input.toolCallId))
            ) {
              throw new Error("Durable subagent V2 effect identity was reused.");
            }
            preparedApproval = {
              version: 1,
              approvalId: input.approvalId,
              effectId: input.effectId,
              runId: input.runId,
              chatId: input.chatId,
              childId: input.childId,
              toolCallId: input.toolCallId,
              toolName: input.toolName,
              state: "prepared",
              argumentDigest: input.argumentDigest,
              effectDigest: input.effectDigest,
              authorityDigest: input.authorityDigest,
              createdAt: preparedAt,
              updatedAt: preparedAt,
              expiresAt: input.expiresAt,
            };
            prepared = {
              version: 1,
              effectId: input.effectId,
              approvalId: input.approvalId,
              runId: input.runId,
              chatId: input.chatId,
              childId: input.childId,
              toolCallId: input.toolCallId,
              toolName: input.toolName,
              effectKind: input.effectKind,
              state: "prepared",
              argumentDigest: input.argumentDigest,
              effectDigest: input.effectDigest,
              authorityDigest: input.authorityDigest,
              preparedAt,
              updatedAt: preparedAt,
            };
            validateMutatedEffectPair(preparedApproval, prepared);
            return {
              ...database,
              storeRevision: database.storeRevision + 1,
              approvals: [...database.approvals, preparedApproval],
              effects: [...database.effects, prepared],
            };
          },
          false,
          (indexes) => {
            if (preparedApproval && prepared) {
              patchEffectPairIndex(indexes, preparedApproval, prepared, false);
            }
          },
        );
        return structuredClone(prepared!);
      });
    },

    async authorizeEffect(value: unknown): Promise<DurableSubagentEffectV2> {
      return transitionEffect(value, "prepared", "authorized", "authorized");
    },

    async markEffectDispatchStarted(value: unknown): Promise<DurableSubagentEffectV2> {
      return transitionEffect(value, "authorized", "dispatch_started", "consumed");
    },

    async cancelEffectBeforeDispatch(
      value: unknown,
      unsent?: McpToolCallNotSentError,
    ): Promise<DurableSubagentEffectV2> {
      const owner = parseDurableSubagentEffectOwnerV2(value);
      if (!owner) throw new Error("Invalid durable subagent V2 effect owner.");
      return serialized(async () => {
        requireInitialized();
        const updatedAt = currentTime();
        let cancelled: DurableSubagentEffectV2 | undefined;
        let nextApproval: DurableSubagentApprovalV2 | undefined;
        await mutate(
          ({ database, indexes }) => {
            const effect = indexes.effectsById.get(owner.effectId);
            if (!effect || !effectOwnerMatches(effect, owner))
              throw new Error("Durable subagent V2 effect ownership mismatch.");
            const provenUnsent =
              effect.state === "dispatch_started" &&
              effect.effectKind === "mcp_mutation" &&
              unsent instanceof McpToolCallNotSentError;
            if (effect.state !== "prepared" && effect.state !== "authorized" && !provenUnsent) {
              throw new Error("Durable subagent V2 effect cannot be cancelled after dispatch.");
            }
            if (indexes.pendingDeletionSet.has(effect.chatId)) {
              throw new Error("Invalid mutable subagent V2 database.");
            }
            const approval = indexes.approvalsById.get(owner.approvalId);
            if (!approval) throw new Error("Invalid mutable subagent V2 database.");
            cancelled = {
              ...effect,
              state: "cancelled_before_dispatch",
              updatedAt: Math.max(effect.updatedAt, updatedAt),
              terminalDigest: EXPLICIT_CANCELLED_EFFECT_DIGEST,
            };
            nextApproval = {
              ...approval,
              state: "cancelled",
              updatedAt: cancelled.updatedAt,
            };
            validateMutatedEffectPair(nextApproval, cancelled);
            const effectIndex = database.effects.findIndex(
              ({ effectId }) => effectId === owner.effectId,
            );
            const approvalIndex = database.approvals.findIndex(
              ({ approvalId }) => approvalId === owner.approvalId,
            );
            const approvals = [...database.approvals];
            approvals[approvalIndex] = nextApproval;
            const effects = [...database.effects];
            effects[effectIndex] = cancelled;
            return { ...database, storeRevision: database.storeRevision + 1, approvals, effects };
          },
          false,
          (indexes) => {
            if (nextApproval && cancelled) {
              patchEffectPairIndex(indexes, nextApproval, cancelled, true);
            }
          },
        );
        return structuredClone(cancelled!);
      });
    },

    async finishEffect(value: unknown): Promise<DurableSubagentEffectV2> {
      const input = parseFinishDurableSubagentEffectV2Input(value);
      if (!input) throw new Error("Invalid durable subagent V2 effect completion.");
      let dispatched: DurableSubagentEffectV2 | undefined;
      try {
        return await serialized(async () => {
          requireInitialized();
          await read();
          const existingUnknown = localUnknownEffects.get(input.effectId);
          if (existingUnknown) {
            if (!effectOwnerMatches(existingUnknown, input)) {
              throw new Error("Durable subagent V2 effect ownership mismatch.");
            }
            return structuredClone(existingUnknown);
          }
          const updatedAt = currentTime();
          let finished: DurableSubagentEffectV2 | undefined;
          let nextApproval: DurableSubagentApprovalV2 | undefined;
          await mutate(
            ({ database, indexes }) => {
              const effect = indexes.effectsById.get(input.effectId);
              if (!effect || !effectOwnerMatches(effect, input))
                throw new Error("Durable subagent V2 effect ownership mismatch.");
              if (effect.state !== "dispatch_started") {
                throw new Error(
                  "Durable subagent V2 effect must be dispatch-started before completion.",
                );
              }
              if (indexes.pendingDeletionSet.has(effect.chatId)) {
                throw new Error("Invalid mutable subagent V2 database.");
              }
              const approval = indexes.approvalsById.get(input.approvalId);
              if (!approval) throw new Error("Invalid mutable subagent V2 database.");
              dispatched = structuredClone(effect);
              finished = {
                ...effect,
                state: input.state,
                updatedAt: Math.max(effect.updatedAt, updatedAt),
                terminalDigest: input.terminalDigest,
              };
              nextApproval = {
                ...approval,
                updatedAt: finished.updatedAt,
              };
              validateMutatedEffectPair(nextApproval, finished);
              const effectIndex = database.effects.findIndex(
                ({ effectId }) => effectId === input.effectId,
              );
              const approvalIndex = database.approvals.findIndex(
                ({ approvalId }) => approvalId === input.approvalId,
              );
              const approvals = [...database.approvals];
              approvals[approvalIndex] = nextApproval;
              const effects = [...database.effects];
              effects[effectIndex] = finished;
              return { ...database, storeRevision: database.storeRevision + 1, approvals, effects };
            },
            false,
            (indexes) => {
              if (nextApproval && finished) {
                patchEffectPairIndex(indexes, nextApproval, finished, true);
              }
            },
          );
          localUnknownEffects.delete(input.effectId);
          return structuredClone(finished!);
        });
      } catch (error) {
        if (dispatched) {
          const failureTime = currentTime();
          const unknown: DurableSubagentEffectV2 = {
            ...dispatched,
            state: "unknown",
            updatedAt: Math.max(dispatched.updatedAt, failureTime),
            terminalDigest: TERMINAL_WRITE_UNKNOWN_EFFECT_DIGEST,
          };
          try {
            await serialized(async () => {
              requireInitialized();
              const persisted = (await read()).indexes.effectsById.get(input.effectId);
              if (
                !persisted ||
                !effectOwnerMatches(persisted, input) ||
                !isDurableSubagentEffectTerminalV2(persisted.state)
              ) {
                localUnknownEffects.set(input.effectId, unknown);
              }
            });
          } catch {
            localUnknownEffects.set(input.effectId, unknown);
          }
        }
        throw error;
      }
    },

    async getEffect(value: unknown): Promise<DurableSubagentEffectV2 | null> {
      const owner = parseDurableSubagentEffectOwnerV2(value);
      if (!owner) return null;
      return serialized(async () => {
        requireInitialized();
        const { indexes } = await read();
        const local = localUnknownEffects.get(owner.effectId);
        if (local) return effectOwnerMatches(local, owner) ? structuredClone(local) : null;
        const effect = indexes.effectsById.get(owner.effectId);
        return effect && effectOwnerMatches(effect, owner) ? structuredClone(effect) : null;
      });
    },

    async listEffectsByChat(chatId: string): Promise<DurableSubagentEffectV2[]> {
      if (!isSafeSubagentIdentifier(chatId) || deletedChats.has(chatId)) return [];
      return serialized(async () => {
        requireInitialized();
        const durable = (await read()).indexes.effectsByChatId.get(chatId) ?? [];
        return durable.map((effect) =>
          structuredClone(localUnknownEffects.get(effect.effectId) ?? effect),
        );
      });
    },

    async listEffectActivityForRun(runId: string, chatId: string) {
      if (!isSafeSubagentIdentifier(runId) || !isSafeSubagentIdentifier(chatId)) return [];
      return serialized(async () => {
        requireInitialized();
        const cached = await read();
        const snapshot = cached.indexes.snapshotsByRunId.get(runId);
        if (!snapshot || snapshot.chatId !== chatId || deletedChats.has(chatId)) return [];
        return projectRunEffectActivity(cached, runId, chatId);
      });
    },

    async preflightChatDeletion(chatId: string): Promise<void> {
      if (!isSafeSubagentIdentifier(chatId)) {
        throw new Error("Invalid subagent V2 chat deletion.");
      }
      await serialized(async () => {
        requireInitialized();
        const chatEffects = (await read()).indexes.effectsByChatId.get(chatId) ?? [];
        if (
          chatEffects.some((effect) => {
            const local = localUnknownEffects.get(effect.effectId);
            return !local && !isDurableSubagentEffectTerminalV2(effect.state);
          })
        ) {
          throw new Error("Subagent V2 chat has active durable effects and cannot be deleted.");
        }
      });
    },

    async deleteChat(chatId: string): Promise<void> {
      if (!isSafeSubagentIdentifier(chatId)) return;
      deletedChats.add(chatId);
      localDeletionAttempts.add(chatId);
      try {
        await serialized(async () => {
          requireInitialized();
          await mutate(({ database, indexes }) => {
            const chatEffects = indexes.effectsByChatId.get(chatId) ?? [];
            if (
              chatEffects.some((effect) => {
                const local = localUnknownEffects.get(effect.effectId);
                return !local && !isDurableSubagentEffectTerminalV2(effect.state);
              })
            ) {
              throw new Error("Subagent V2 chat has active durable effects and cannot be deleted.");
            }
            const snapshots = database.snapshots.filter((snapshot) => snapshot.chatId !== chatId);
            const manifests = database.manifests.filter((manifest) => manifest.chatId !== chatId);
            const approvals = database.approvals.filter((approval) => approval.chatId !== chatId);
            const effects = database.effects.filter((effect) => effect.chatId !== chatId);
            const backgroundRuns = database.backgroundRuns.filter(
              (run) => run.snapshot.chatId !== chatId,
            );
            const acceptanceRecords = database.acceptanceRecords.filter(
              (record) => record.chatId !== chatId,
            );
            const workflows = (database.workflows ?? []).filter((wf) => wf.chatId !== chatId);
            const pendingChatDeletions = indexes.pendingDeletionSet.has(chatId)
              ? database.pendingChatDeletions
              : [...database.pendingChatDeletions, chatId];
            if (pendingChatDeletions.length > MAX_SUBAGENT_CHAT_TOMBSTONES)
              throw new Error("Too many subagent V2 history deletions are pending.");
            if (
              snapshots.length === database.snapshots.length &&
              acceptanceRecords.length === database.acceptanceRecords.length &&
              workflows.length === (database.workflows ?? []).length &&
              pendingChatDeletions === database.pendingChatDeletions
            )
              return undefined;
            return {
              ...database,
              storeRevision: database.storeRevision + 1,
              snapshots,
              manifests,
              approvals,
              effects,
              backgroundRuns,
              acceptanceRecords,
              workflows,
              pendingChatDeletions,
            };
          });
          for (const [effectId, effect] of localUnknownEffects) {
            if (effect.chatId === chatId) localUnknownEffects.delete(effectId);
          }
        });
      } catch (error) {
        if (error instanceof Error && error.message.includes("active durable effects")) {
          deletedChats.delete(chatId);
          localDeletionAttempts.delete(chatId);
        }
        throw error;
      }
      // A rejected write deliberately leaves the local tombstone installed:
      // its durable result may be indeterminate until restart or completion.
      localDeletionAttempts.delete(chatId);
    },

    async pendingChatDeletions(): Promise<string[]> {
      return serialized(async () => {
        requireInitialized();
        return [...(await read()).database.pendingChatDeletions];
      });
    },

    async completeChatDeletion(chatId: string): Promise<void> {
      if (!isSafeSubagentIdentifier(chatId)) return;
      await serialized(async () => {
        requireInitialized();
        await mutate(
          ({ database }) => {
            const pendingChatDeletions = database.pendingChatDeletions.filter(
              (pending) => pending !== chatId,
            );
            if (pendingChatDeletions.length === database.pendingChatDeletions.length)
              return undefined;
            return { ...database, storeRevision: database.storeRevision + 1, pendingChatDeletions };
          },
          false,
          (indexes) => {
            indexes.pendingDeletionSet.delete(chatId);
          },
        );
        deletedChats.delete(chatId);
        localDeletionAttempts.delete(chatId);
      });
    },

    /**
     * Advance the frozen V1 checkpoint after an intentional rollback-journal
     * mutation. The coordinator must obtain this from a fresh raw V1 read.
     */
    async updateV1Checkpoint(value: SubagentRunStoreV1CheckpointV2): Promise<void> {
      if (
        (value.source !== "missing" && value.source !== "v1") ||
        !safeGeneration(value.sourceGeneration) ||
        !/^[a-f0-9]{64}$/u.test(value.sourceSha256) ||
        (value.source === "missing" && value.sourceGeneration !== "missing") ||
        (value.source === "v1" && value.sourceGeneration === "missing")
      ) {
        throw new Error("Invalid subagent V1 checkpoint.");
      }
      await serialized(async () => {
        requireInitialized();
        await mutate(
          ({ database }) => {
            if (
              database.migration.source === value.source &&
              database.migration.sourceGeneration === value.sourceGeneration &&
              database.migration.sourceSha256 === value.sourceSha256
            ) {
              return undefined;
            }
            const nextMigration = parseMigration({
              ...database.migration,
              source: value.source,
              sourceGeneration: value.sourceGeneration,
              sourceSha256: value.sourceSha256,
            });
            if (!nextMigration) throw new Error("Invalid subagent V1 checkpoint.");
            return {
              ...database,
              storeRevision: database.storeRevision + 1,
              migration: nextMigration,
            };
          },
          false,
          () => {},
        );
      });
    },

    async flush(): Promise<void> {
      await operationTail;
    },

    async upsertAcceptanceRecord(
      rawRecord: SubagentAcceptanceRecordV2,
    ): Promise<SubagentAcceptanceRecordV2> {
      const record = parseSubagentAcceptanceRecordV2(rawRecord);
      if (!record) {
        throw new Error("Invalid subagent V2 acceptance record.");
      }
      if (deletedChats.has(record.chatId)) {
        throw new Error("Subagent V2 chat was deleted.");
      }
      return serialized(async () => {
        requireInitialized();
        let patchedRecords: SubagentAcceptanceRecordV2[] | undefined;
        await mutate(
          ({ database, indexes }) => {
            if (indexes.pendingDeletionSet.has(record.chatId) || deletedChats.has(record.chatId)) {
              throw new Error("Subagent V2 chat was deleted.");
            }
            const existing = indexes.acceptanceByRunId.get(record.runId);
            if (existing) {
              if (isDeepStrictEqual(existing, record)) return undefined;
              if (!subagentAcceptanceRecordIsMonotonic(existing, record)) {
                throw new Error(
                  "Subagent V2 acceptance record moved backward or changed identity.",
                );
              }
            }
            const snapshot = indexes.snapshotsByRunId.get(record.runId);
            if (
              snapshot &&
              (snapshot.chatId !== record.chatId || snapshot.workspaceId !== record.workspaceId)
            ) {
              throw new Error("Subagent V2 acceptance record does not match snapshot owner.");
            }
            patchedRecords = [
              record,
              ...database.acceptanceRecords.filter((candidate) => candidate.runId !== record.runId),
            ].slice(0, MAX_SUBAGENT_ACCEPTANCE_RECORDS);
            return {
              ...database,
              storeRevision: database.storeRevision + 1,
              acceptanceRecords: patchedRecords,
            };
          },
          false,
          (indexes) => {
            if (
              patchedRecords &&
              patchedRecords.length === MAX_SUBAGENT_ACCEPTANCE_RECORDS &&
              indexes.acceptanceByRunId.size >= MAX_SUBAGENT_ACCEPTANCE_RECORDS
            ) {
              indexes.acceptanceByRunId.clear();
              for (const candidate of patchedRecords) {
                indexes.acceptanceByRunId.set(candidate.runId, candidate);
              }
            } else {
              indexes.acceptanceByRunId.set(record.runId, record);
            }
          },
        );
        return structuredClone(record);
      });
    },

    async getAcceptanceRecord(runId: string): Promise<SubagentAcceptanceRecordV2 | null> {
      if (!isSafeSubagentIdentifier(runId)) return null;
      return serialized(async () => {
        requireInitialized();
        const found = (await read()).indexes.acceptanceByRunId.get(runId);
        return found && !deletedChats.has(found.chatId) ? structuredClone(found) : null;
      });
    },

    async listAcceptanceRecordsByChat(chatId: string): Promise<SubagentAcceptanceRecordV2[]> {
      if (!isSafeSubagentIdentifier(chatId) || deletedChats.has(chatId)) return [];
      return serialized(async () => {
        requireInitialized();
        return (await read()).database.acceptanceRecords
          .filter((record) => record.chatId === chatId)
          .map((record) => structuredClone(record));
      });
    },

    async upsertWorkflowRun(rawRecord: WorkflowRunRecordV2): Promise<WorkflowRunRecordV2> {
      const record = parseWorkflowRunRecordV2(rawRecord);
      if (!record) {
        throw new Error("Invalid subagent V2 workflow record.");
      }
      if (deletedChats.has(record.chatId)) {
        throw new Error("Subagent V2 chat was deleted.");
      }
      return serialized(async () => {
        requireInitialized();
        let persisted = record;
        let patchedWorkflows: WorkflowRunRecordV2[] | undefined;
        await mutate(
          ({ database, indexes }) => {
            if (indexes.pendingDeletionSet.has(record.chatId) || deletedChats.has(record.chatId)) {
              throw new Error("Subagent V2 chat was deleted.");
            }
            const existing = indexes.workflowsById.get(record.workflowId);
            let nextRecord = record;
            if (existing) {
              if (
                existing.chatId !== record.chatId ||
                existing.workspaceId !== record.workspaceId
              ) {
                throw new Error("Subagent V2 workflow record changed chat or workspace owner.");
              }
              const existingClaim = existing.activeClaim;
              if (existingClaim && existingClaim.expiresAt > currentTime()) {
                if (record.activeClaim === undefined) {
                  nextRecord = { ...record, activeClaim: existingClaim };
                } else if (record.activeClaim.claimId !== existingClaim.claimId) {
                  throw new Error(
                    "Subagent V2 workflow record cannot overwrite an active resume claim.",
                  );
                }
              }
              if (isDeepStrictEqual(existing, nextRecord)) {
                persisted = existing;
                return undefined;
              }
            }
            persisted = nextRecord;
            patchedWorkflows = [
              nextRecord,
              ...(database.workflows ?? []).filter(
                (candidate) => candidate.workflowId !== nextRecord.workflowId,
              ),
            ].slice(0, MAX_STORED_WORKFLOW_RUNS_V2);
            return {
              ...database,
              storeRevision: database.storeRevision + 1,
              workflows: patchedWorkflows,
            };
          },
          false,
          (indexes) => {
            if (
              patchedWorkflows &&
              patchedWorkflows.length === MAX_STORED_WORKFLOW_RUNS_V2 &&
              indexes.workflowsById.size >= MAX_STORED_WORKFLOW_RUNS_V2
            ) {
              indexes.workflowsById.clear();
              for (const candidate of patchedWorkflows) {
                indexes.workflowsById.set(candidate.workflowId, candidate);
              }
            } else {
              indexes.workflowsById.set(persisted.workflowId, persisted);
            }
          },
        );
        return structuredClone(persisted);
      });
    },

    async getWorkflowRun(workflowId: string): Promise<WorkflowRunRecordV2 | null> {
      if (!isSafeSubagentIdentifier(workflowId)) return null;
      return serialized(async () => {
        requireInitialized();
        const found = (await read()).indexes.workflowsById.get(workflowId);
        return found && !deletedChats.has(found.chatId) ? structuredClone(found) : null;
      });
    },

    async listWorkflowRunsByChat(chatId: string): Promise<WorkflowRunRecordV2[]> {
      if (!isSafeSubagentIdentifier(chatId) || deletedChats.has(chatId)) return [];
      return serialized(async () => {
        requireInitialized();
        return ((await read()).database.workflows ?? [])
          .filter((wf) => wf.chatId === chatId)
          .sort((a, b) => b.updatedAt - a.updatedAt || a.workflowId.localeCompare(b.workflowId))
          .map((wf) => structuredClone(wf));
      });
    },

    async listInterruptedWorkflowRuns(
      limit = WORKFLOW_AUTO_RESUME_SCAN_LIMIT,
    ): Promise<WorkflowRunRecordV2[]> {
      const capped = Math.max(1, Math.min(WORKFLOW_AUTO_RESUME_SCAN_LIMIT, Math.floor(limit)));
      return serialized(async () => {
        requireInitialized();
        return ((await read()).database.workflows ?? [])
          .filter((wf) => wf.state === "interrupted" && !deletedChats.has(wf.chatId))
          .sort((a, b) => b.updatedAt - a.updatedAt || a.workflowId.localeCompare(b.workflowId))
          .slice(0, capped)
          .map((wf) => structuredClone(wf));
      });
    },

    async claimWorkflowResume(input: {
      readonly workflowId: string;
      readonly chatId: string;
      readonly claimId: string;
      readonly ownerId: string;
      readonly ttlMs?: number;
    }): Promise<
      | { readonly claimed: true; readonly workflow: WorkflowRunRecordV2 }
      | { readonly claimed: false; readonly reason: "not_found" | "busy" | "deleted" }
    > {
      if (
        !isSafeSubagentIdentifier(input.workflowId) ||
        !isSafeSubagentIdentifier(input.chatId) ||
        !isSafeSubagentIdentifier(input.claimId) ||
        !isSafeSubagentIdentifier(input.ownerId)
      ) {
        return { claimed: false, reason: "not_found" };
      }
      if (deletedChats.has(input.chatId)) {
        return { claimed: false, reason: "deleted" };
      }
      return serialized(async () => {
        requireInitialized();
        let outcome:
          | { readonly claimed: true; readonly workflow: WorkflowRunRecordV2 }
          | { readonly claimed: false; readonly reason: "not_found" | "busy" | "deleted" } = {
          claimed: false,
          reason: "not_found",
        };
        let patchedWorkflow: WorkflowRunRecordV2 | undefined;
        await mutate(
          ({ database, indexes }) => {
            if (indexes.pendingDeletionSet.has(input.chatId) || deletedChats.has(input.chatId)) {
              outcome = { claimed: false, reason: "deleted" };
              return undefined;
            }
            const existing = indexes.workflowsById.get(input.workflowId);
            if (!existing || existing.chatId !== input.chatId) {
              outcome = { claimed: false, reason: "not_found" };
              return undefined;
            }
            const timestamp = currentTime();
            if (existing.activeClaim && existing.activeClaim.expiresAt > timestamp) {
              outcome = { claimed: false, reason: "busy" };
              return undefined;
            }
            const ttlMs = Math.max(
              1_000,
              Math.min(2 * 60 * 60 * 1_000, input.ttlMs ?? DEFAULT_WORKFLOW_CLAIM_TTL_MS),
            );
            const updated = parseWorkflowRunRecordV2({
              ...existing,
              activeClaim: {
                claimId: input.claimId,
                ownerId: input.ownerId,
                claimedAt: timestamp,
                expiresAt: timestamp + ttlMs,
              },
            });
            if (!updated) {
              throw new Error("Invalid workflow resume claim.");
            }
            patchedWorkflow = updated;
            outcome = { claimed: true, workflow: structuredClone(updated) };
            const workflows = (database.workflows ?? []).map((candidate) =>
              candidate.workflowId === updated.workflowId ? updated : candidate,
            );
            return {
              ...database,
              storeRevision: database.storeRevision + 1,
              workflows,
            };
          },
          false,
          (indexes) => {
            if (patchedWorkflow) {
              indexes.workflowsById.set(patchedWorkflow.workflowId, patchedWorkflow);
            }
          },
        );
        return outcome;
      });
    },

    async releaseWorkflowResumeClaim(workflowId: string, claimId: string): Promise<boolean> {
      if (!isSafeSubagentIdentifier(workflowId) || !isSafeSubagentIdentifier(claimId)) return false;
      return serialized(async () => {
        requireInitialized();
        let released = false;
        let patchedWorkflow: WorkflowRunRecordV2 | undefined;
        await mutate(
          ({ database, indexes }) => {
            const existing = indexes.workflowsById.get(workflowId);
            if (!existing?.activeClaim || existing.activeClaim.claimId !== claimId) {
              return undefined;
            }
            const { activeClaim: _removed, ...rest } = existing;
            const updated = parseWorkflowRunRecordV2(rest);
            if (!updated) return undefined;
            released = true;
            patchedWorkflow = updated;
            const workflows = (database.workflows ?? []).map((candidate) =>
              candidate.workflowId === updated.workflowId ? updated : candidate,
            );
            return {
              ...database,
              storeRevision: database.storeRevision + 1,
              workflows,
            };
          },
          false,
          (indexes) => {
            if (patchedWorkflow) {
              indexes.workflowsById.set(patchedWorkflow.workflowId, patchedWorkflow);
            }
          },
        );
        return released;
      });
    },

    async close(): Promise<void> {
      await operationTail;
      if (storagePromise) await (await storagePromise).close();
    },
  };
}

export type SubagentRunStoreV2 = ReturnType<typeof createSubagentRunStoreV2>;
