// Electron-free shared contracts and strict storage parsers for per-turn Git
// checkpoints, bounded turn-scoped diffs, and isolation-guarded rollback.

import type { GitReviewFile, GitReviewSummary } from "./ipc-workspace-git-contracts.js";

export const TURN_CHECKPOINT_VERSION = 1 as const;
export const DEFAULT_TURN_CHECKPOINT_RETENTION = 20;
export const MAX_TURN_DIFF_BYTES = 256 * 1024;

const SAFE_CHECKPOINT_SEGMENT = /^[A-Za-z0-9._:-]+$/u;
const GIT_OBJECT_ID = /^[0-9a-f]{40}$/u;
const CHECKPOINT_REF_PREFIX = "refs/aiden/checkpoints/";

/**
 * Bounded per-turn Git checkpoint metadata persisted alongside an assistant
 * message in the chat store. Contains only Git ref names, object IDs, and
 * diff statistics—never file contents or secrets.
 */
export interface TurnCheckpointSummaryV1 {
  version: typeof TURN_CHECKPOINT_VERSION;
  turnId: string;
  preRef: string;
  postRef: string;
  preCommit: string;
  postCommit: string;
  /** Worktree HEAD commit at pre-turn capture, if HEAD was born. */
  preHead?: string;
  /** Worktree HEAD commit at post-turn capture, if HEAD was born. */
  postHead?: string;
  /** True when the clean-HEAD fast path skipped full index staging for pre or post. */
  usedCleanHeadFastPath?: boolean;
  fileCount: number;
  additions: number;
  deletions: number;
  hasChanges: boolean;
  /** Epoch ms when the post-turn checkpoint was captured. */
  capturedAt: number;
  /** Epoch ms when the user rolled back this turn, if ever. */
  rolledBackAt?: number;
}

export interface GitTurnCheckpointListItem {
  messageId: string;
  createdAt: number;
  checkpoint: TurnCheckpointSummaryV1;
}

export interface GitTurnCheckpointsResult {
  isRepo: boolean;
  chatId: string;
  checkpoints: GitTurnCheckpointListItem[];
}

export interface GitTurnDiffInput {
  chatId: string;
  turnId: string;
  /** Optional relative file path to scope the patch output to one file. */
  path?: string;
  /** When true, return the reverse patch (`postRef -> preRef`) for manual recovery. */
  reverse?: boolean;
  /** Optional byte cap override (clamped to MAX_TURN_DIFF_BYTES). */
  maxBytes?: number;
}

export interface GitTurnDiffResult {
  chatId: string;
  turnId: string;
  preRef: string;
  postRef: string;
  files: GitReviewFile[];
  summary: GitReviewSummary;
  /** Unified patch output bounded by `maxBytes`. */
  patch: string;
  binary: boolean;
  truncated: boolean;
  /** True when `HEAD` changed between pre-turn and post-turn checkpoints. */
  headChanged: boolean;
  /** Count of files excluded because they came purely from an unrelated HEAD shift. */
  excludedImportFileCount: number;
}

export type CheckpointRestoreBlockReason =
  | "active_generation"
  | "not_managed_worktree"
  | "unverifiable_isolation"
  | "shared_active_chat"
  | "child_chat_with_edits"
  | "running_subagent"
  | "worktree_diverged";

export type CheckpointRestoreAlternative = "view_diff" | "copy_reverse_patch";

export interface CheckpointRestoreSafetyResult {
  allowed: boolean;
  reason?: CheckpointRestoreBlockReason;
  message?: string;
  conflictingChatIds?: string[];
  conflictingSubagentRunIds?: string[];
  alternatives?: CheckpointRestoreAlternative[];
}

export interface GitTurnRollbackInput {
  chatId: string;
  turnId: string;
}

export interface GitTurnRollbackResult {
  ok: boolean;
  chatId: string;
  turnId: string;
  restoredRef?: string;
  rolledBackAt?: number;
  blocked?: CheckpointRestoreSafetyResult;
  error?: string;
}

function isNonNegativeInt(value: unknown): value is number {
  return typeof value === "number" && Number.isSafeInteger(value) && value >= 0;
}

function isSafeCheckpointSegment(value: unknown): value is string {
  return (
    typeof value === "string" &&
    value.length > 0 &&
    value.length <= 160 &&
    SAFE_CHECKPOINT_SEGMENT.test(value) &&
    !value.includes("..") &&
    !value.startsWith(".") &&
    !value.endsWith(".")
  );
}

function isCheckpointRef(value: unknown): value is string {
  return (
    typeof value === "string" &&
    value.startsWith(CHECKPOINT_REF_PREFIX) &&
    value.length <= 400 &&
    !value.includes("..") &&
    !value.includes(" ") &&
    !value.includes("\u0000")
  );
}

function isGitOid(value: unknown): value is string {
  return typeof value === "string" && GIT_OBJECT_ID.test(value);
}

/** Strict replay parser for persisted `TurnCheckpointSummaryV1`; drops malformed records. */
export function parseTurnCheckpointSummaryV1(value: unknown): TurnCheckpointSummaryV1 | undefined {
  if (!value || typeof value !== "object" || Array.isArray(value)) return undefined;
  const record = value as Record<string, unknown>;
  if (
    record.version !== TURN_CHECKPOINT_VERSION ||
    !isSafeCheckpointSegment(record.turnId) ||
    !isCheckpointRef(record.preRef) ||
    !isCheckpointRef(record.postRef) ||
    !isGitOid(record.preCommit) ||
    !isGitOid(record.postCommit) ||
    !isNonNegativeInt(record.fileCount) ||
    !isNonNegativeInt(record.additions) ||
    !isNonNegativeInt(record.deletions) ||
    typeof record.hasChanges !== "boolean" ||
    !isNonNegativeInt(record.capturedAt)
  ) {
    return undefined;
  }
  const preHead = record.preHead === undefined ? undefined : record.preHead;
  const postHead = record.postHead === undefined ? undefined : record.postHead;
  if (preHead !== undefined && !isGitOid(preHead)) return undefined;
  if (postHead !== undefined && !isGitOid(postHead)) return undefined;
  const rolledBackAt = record.rolledBackAt === undefined ? undefined : record.rolledBackAt;
  if (rolledBackAt !== undefined && !isNonNegativeInt(rolledBackAt)) return undefined;
  const usedCleanHeadFastPath =
    record.usedCleanHeadFastPath === undefined ? undefined : record.usedCleanHeadFastPath;
  if (usedCleanHeadFastPath !== undefined && typeof usedCleanHeadFastPath !== "boolean") {
    return undefined;
  }
  return {
    version: TURN_CHECKPOINT_VERSION,
    turnId: record.turnId,
    preRef: record.preRef,
    postRef: record.postRef,
    preCommit: record.preCommit,
    postCommit: record.postCommit,
    ...(preHead !== undefined ? { preHead } : {}),
    ...(postHead !== undefined ? { postHead } : {}),
    ...(usedCleanHeadFastPath !== undefined ? { usedCleanHeadFastPath } : {}),
    fileCount: record.fileCount,
    additions: record.additions,
    deletions: record.deletions,
    hasChanges: record.hasChanges,
    capturedAt: record.capturedAt,
    ...(rolledBackAt !== undefined ? { rolledBackAt } : {}),
  };
}
