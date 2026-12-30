// Structured Git operations for workspace-backed repositories. Commands always
// use argv execution (never a shell), run in an isolated process group with
// bounded output/time, and serialize mutations by Git's canonical common dir.

import { pullRequestRepositoryFromPushEndpoint } from "../../renderer/shared/chat-pull-requests.js";
import {
  canonicalRepositoryKey,
  primaryRemoteUrl,
  repositoryRelativePath,
  type RepositoryIdentity,
} from "./repository-identity.js";
import { createProcessGroupTerminator, decodeCappedUtf8 } from "../shared/process-group.js";
import { redactUrlCredentials } from "../shared/redaction.js";
import { execFile, spawn, type ChildProcess } from "child_process";
import { createHash, randomUUID } from "crypto";
import { constants as fsConstants, watch as watchFs, type BigIntStats, type FSWatcher } from "fs";
import * as fs from "fs/promises";
import * as os from "os";
import * as path from "path";
import { checkWorktreeAllocation } from "./managed-worktree-capacity.js";
import {
  managedWorktreeRemovalPhaseAllowed,
  type ManagedWorktreeRemovalPhase,
} from "./managed-worktree-removal-core.js";
import type { GitBranches, GitInfo, GitWorktree } from "./types.js";
import type {
  GitCommitCapability,
  GitCommitInput,
  GitCommitMode,
  GitCommitResult,
  GitComparison,
  GitComparisonDiffInput,
  GitDiffInput,
  GitFileDiff,
  GitPushCapability,
  GitPushInput,
  GitPushResult,
  GitReview,
  GitReviewFile,
  GitReviewFileStatus,
  GitReviewSummary,
  GitTurnDiffResult,
} from "../../renderer/shared/ipc-workspace-git-contracts.js";
import {
  DEFAULT_TURN_CHECKPOINT_RETENTION,
  MAX_TURN_DIFF_BYTES,
} from "../../renderer/shared/turn-checkpoints.js";
import { reportAnalyticsEvent } from "./analytics/analytics-report.js";
import { AIDEN_REMOTE_WORKSPACE_GIT_READ_TIMEOUT_MS } from "./aiden-remote-workspace-git-cache.js";
import { resolveGitExecutable, resolveGitExecutableMemoized } from "./git-executable.js";
import { agentCommandEnvironment } from "./agent-command-environment.js";
import {
  finalizeManagedWorktreeRemovalManifest,
  managedWorktreeRemovalManifestPresent,
  ManagedWorktreeRemoverError,
  removeManagedWorktreeDirectory,
  type ManagedWorktreeDirectoryIdentity,
} from "./managed-worktree-remover.js";

const DEFAULT_READ_TIMEOUT_MS = 4_000;
const DEFAULT_MUTATION_TIMEOUT_MS = 20_000;
const DEFAULT_PUSH_TIMEOUT_MS = 120_000;
const DEFAULT_PRE_PUSH_HOOK_TIMEOUT_MS = 300_000;
const DEFAULT_MAX_BUFFER_BYTES = 1024 * 1024;
const DEFAULT_SNAPSHOT_MAX_BYTES = 64 * 1024 * 1024;
const DEFAULT_CACHE_TTL_MS = 1_000;
const DEFAULT_REVIEW_STATS_MAX_BYTES = 8 * 1024 * 1024;
const DEFAULT_CACHE_ENTRIES = 64;
const SNAPSHOT_CACHE_ENTRIES = 4_096;
const KILL_GRACE_MS = 750;
const MANAGED_STATUS_PATH_LIMIT = 4_096;
const MANAGED_STATUS_ARGS = [
  "status",
  "--porcelain=v2",
  "--branch",
  "-z",
  "--untracked-files=all",
  "--ignored=matching",
] as const;
const STORAGE_WORKTREE_STATUS_ARGS = [
  "status",
  "--porcelain=v2",
  "--branch",
  "-z",
  "--untracked-files=all",
] as const;
const DEFAULT_WORKTREE_STATE_CONCURRENCY = 6;
const WORKTREE_OWNER_MARKER = "aiden-owner";
const WORKTREE_OWNER_TOKEN =
  /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/u;
const GIT_ROUTING_ENV = [
  "GIT_ALTERNATE_OBJECT_DIRECTORIES",
  "GIT_CEILING_DIRECTORIES",
  "GIT_COMMON_DIR",
  "GIT_DIR",
  "GIT_INDEX_FILE",
  "GIT_OBJECT_DIRECTORY",
  "GIT_WORK_TREE",
] as const;
const NO_FOLLOW_READ_FLAGS =
  fsConstants.O_RDONLY | (fsConstants.O_NOFOLLOW ?? 0) | (fsConstants.O_NONBLOCK ?? 0);
const MAX_SEED_INDEX_BYTES = 64 * 1024 * 1024;
const TURN_CHECKPOINT_PRUNE_BATCH_SIZE = 500;

export type GitErrorCode =
  | "aborted"
  | "command_failed"
  | "conflicted"
  | "dirty_worktree"
  | "invalid_input"
  | "invalid_ref"
  | "not_repo"
  | "output_limit"
  | "stale_snapshot"
  | "timeout"
  | "unsupported_scope"
  | "unborn";

export class GitServiceError extends Error {
  constructor(
    readonly code: GitErrorCode,
    message: string,
    readonly cause?: unknown,
  ) {
    super(message);
    this.name = "GitServiceError";
  }
}

/** Whether `folder` or any folder above it holds a `.git` file or directory. */
async function hasGitEntryAtOrAbove(folder: string): Promise<boolean> {
  for (let current = folder; ; current = path.dirname(current)) {
    try {
      await fs.lstat(path.join(current, ".git"));
      return true;
    } catch (error) {
      // An entry Aiden cannot inspect might be a repository; never call it absent.
      const code = (error as NodeJS.ErrnoException)?.code;
      if (code !== "ENOENT" && code !== "ENOTDIR") return true;
    }
    if (path.dirname(current) === current) return false;
  }
}

/**
 * Rollback deliberately kept a partially created worktree because it changed
 * (files, HEAD, ownership or checkout identity) or has no ownership identity.
 * Retrying cannot remove it. Operational failures use a plain `GitServiceError`.
 */
export class GitPreservedWorktreeError extends GitServiceError {
  constructor(code: GitErrorCode, message: string, cause?: unknown) {
    super(code, message, cause);
    this.name = "GitPreservedWorktreeError";
  }
}

/** Waits for a queued mutation, but lets a cancelled read leave the queue at once. */
function waitUnlessAborted(pending: Promise<void>, signal: AbortSignal | undefined): Promise<void> {
  if (!signal) return pending;
  const cancelled = () => new GitServiceError("aborted", "Git operation was cancelled.");
  if (signal.aborted) return Promise.reject(cancelled());
  return new Promise<void>((resolve, reject) => {
    const onAbort = () => reject(cancelled());
    signal.addEventListener("abort", onAbort, { once: true });
    pending.then(
      () => {
        signal.removeEventListener("abort", onAbort);
        resolve();
      },
      () => {
        signal.removeEventListener("abort", onAbort);
        resolve();
      },
    );
  });
}

function trimBounded<K, V>(map: Map<K, V>, limit: number, keep?: (key: K) => boolean): void {
  while (map.size > limit) {
    const oldest = map.keys().next();
    if (oldest.done || keep?.(oldest.value)) break;
    map.delete(oldest.value);
  }
}

export class GitManagedWorktreeDeleteError extends GitServiceError {
  constructor(
    error: GitServiceError,
    readonly destructiveMutationAttempted: boolean,
  ) {
    super(error.code, error.message, error);
    this.name = "GitManagedWorktreeDeleteError";
  }
}

const MAX_REPOSITORY_IDENTITIES = 1_000;

interface GitRepository {
  cwd: string;
  topLevel: string;
  commonDir: string;
  readIdentity?: { paths: string[]; signature: string };
}

interface GitCommandResult {
  stdout: string;
  stderr: string;
  exitCode: number;
  truncated?: boolean;
}

interface GitRunOptions {
  allowExitCodes?: number[];
  allowTruncatedOutput?: boolean;
  gitIndexFile?: string;
  frozenRemoteAlias?: string;
  frozenRemote?: GitPushTransport;
  prePushProxy?: GitPrePushProxy;
  prePushHookTimeoutMs?: number;
  /** Per-command config entries applied via GIT_CONFIG_* for this invocation only. */
  extraConfig?: ReadonlyArray<readonly [string, string]>;
  /** Point core.hooksPath at the null device so no repository hook can run. */
  hooksDisabled?: boolean;
  mutation?: boolean;
  nonInteractiveCommit?: boolean;
  /** Optional raw data written to the child's stdin, which is then closed. */
  stdin?: string | Buffer;
  /**
   * Stream raw stdout chunks directly to a callback instead of buffering stdout
   * in memory. Throwing inside this callback terminates the child cleanly and
   * rejects the command with that error.
   */
  onStdoutChunk?: (chunk: Buffer) => void;
  signal?: AbortSignal;
  timeoutMs?: number;
}

interface GitPushTransport {
  endpoint: string;
  proxy?: string;
  proxyAuthMethod?: string;
  receivePack?: string;
}

interface GitPrePushProxy {
  completedPath: string;
  frozenEndpoint: string;
  hooksPath: string;
  originalHookPath?: string;
  remote: string;
  tempDir: string;
}

interface GitTrackingRefSnapshot {
  ref: string;
  expectedOld: string;
}

interface CacheEntry<T> {
  commonDir: string;
  identity?: string;
  expiresAt: number;
  value: T;
}

export interface GitServiceOptions {
  cacheEntries?: number;
  cacheTtlMs?: number;
  gitBinary?: string;
  maxBufferBytes?: number;
  mutationTimeoutMs?: number;
  pushTimeoutMs?: number;
  prePushHookTimeoutMs?: number;
  readTimeoutMs?: number;
  snapshotMaxBytes?: number;
  reviewStatsMaxBytes?: number;
  worktreeDirectoryRemover?: (identity: ManagedWorktreeDirectoryIdentity) => Promise<void>;
  worktreeRemovalManifestFinalizer?: (targetPath: string, expectedDigest: string) => Promise<void>;
  worktreeRemovalManifestInspector?: (targetPath: string) => Promise<boolean>;
}

interface ParsedStatus {
  branch?: string;
  detached: boolean;
  unborn: boolean;
  uncommitted: number;
  ignored: number;
  /** Ignored worktree-relative paths, capped at MANAGED_STATUS_PATH_LIMIT records. */
  ignoredPaths: string[];
  upstream?: string;
  ahead: number;
  behind: number;
}

interface ParsedStatusDetails {
  status: ParsedStatus;
  headOid?: string;
}

interface RootReadIdentity {
  paths: string[];
  configFiles: string[];
  signature: string;
  commonDir: string;
}

interface RemoteRefs {
  branches: string[];
  defaultBranch?: string;
}

interface ReviewSnapshot {
  complete: boolean;
  value?: string;
  symlinkStats?: Map<string, { signature: string; additions: number }>;
}

interface SnapshotFileCacheEntry {
  digest: string;
  signature: string;
}

interface GitIndexTransaction {
  indexPath: string;
  lockHandle: fs.FileHandle | null;
  lockPath: string;
  messagePath: string;
  tempDir: string;
  tempIndexPath: string;
}

interface GitHeadGuard {
  headHandle: fs.FileHandle;
  headLockPath: string;
  refHandle: fs.FileHandle;
  refLockPath: string;
}

interface GitWorktreeAdminIdentity {
  device: number;
  gitdirContents: string;
  inode: number;
}

interface GitWorktreeRemovalJournal {
  version: 3 | 4;
  phase: ManagedWorktreeRemovalPhase;
  adminDevice: number;
  adminGitdirContents: string;
  adminInode: number;
  adminManifestDigest: string | null;
  branch: string;
  checkoutDevice: number;
  checkoutInode: number;
  checkoutManifestDigest: string | null;
  checkoutPath: string;
  checkoutAuthorization: string;
  checkoutQuarantine: string;
  createdFromHead: string;
  gitDir: string;
  gitDirAuthorization: string;
  gitDirQuarantine: string;
  ownershipToken: string;
  repositoryPath: string;
  /** Version 4: "force" still verifies identity but skips dirty/archival-snapshot guards. */
  deletionMode?: "safe" | "force";
  /** Version 4: durable snapshot persisted before quarantine begins. */
  snapshotId?: string | null;
  snapshotRef?: string | null;
  snapshotCommit?: string | null;
  snapshotTree?: string | null;
  /** Version 4: worktree-relative ignored paths Aiden itself provisioned. */
  provisionedIgnored?: string[];
}

/** Worktree state visible to the service layer when deciding deletion policy. */
export interface ManagedWorktreeDirtyState {
  head: string;
  uncommitted: number;
  ignored: number;
  ignoredPaths: string[];
}

/** One worktree target for a batched Settings → Storage Git probe. */
export interface ManagedWorktreeStateTarget {
  repositoryPath: string;
  worktreePath: string;
  branch: string;
}

/** Uncommitted and unpushed counts for Settings → Storage protection checks. */
export interface ManagedWorktreeState {
  uncommitted: number;
  unpushed: number;
}

/** A durable Git-side snapshot of a managed worktree. */
export interface ManagedWorktreeSnapshotCapture {
  ref: string;
  commit: string;
  tree: string;
  head: string;
}

/** Caller-supplied lifecycle context for a managed-worktree deletion. */
export interface ManagedWorktreeDeletionLifecycle {
  /** Skip dirty/archival-snapshot guards only; ownership and identity checks still apply. */
  force?: boolean;
  snapshot?: {
    id: string;
    ref: string;
    commit: string;
    tree: string;
  };
  /** Ignored worktree-relative paths Aiden provisioned and may remove. */
  provisionedIgnored?: readonly string[];
}

interface ManagedWorktreeDeletionPolicy {
  mode: "safe" | "force";
  snapshotId: string | null;
  snapshotRef: string | null;
  snapshotCommit: string | null;
  snapshotTree: string | null;
  allowedIgnored: ReadonlySet<string>;
}

const MANAGED_WORKTREE_SNAPSHOT_REF_PREFIX = "refs/aiden/snapshots/";
const MANAGED_WORKTREE_SNAPSHOT_ID =
  /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/u;
const TURN_CHECKPOINT_REF_PREFIX = "refs/aiden/checkpoints/";
const TURN_CHECKPOINT_SEGMENT = /^[A-Za-z0-9._:-]+$/u;
const GIT_OBJECT_ID = /^[0-9a-f]{40}$/u;

function encodeTurnCheckpointSegment(segment: string, label: string): string {
  if (
    segment.length === 0 ||
    segment.length > 160 ||
    !TURN_CHECKPOINT_SEGMENT.test(segment) ||
    segment.includes("..") ||
    segment.startsWith(".") ||
    segment.endsWith(".")
  ) {
    throw new GitServiceError("invalid_input", `The turn checkpoint ${label} is invalid.`);
  }
  return segment.replace(/_/gu, "_u").replace(/:/gu, "_c");
}

export function turnCheckpointChatRefPrefix(chatId: string): string {
  return `${TURN_CHECKPOINT_REF_PREFIX}${encodeTurnCheckpointSegment(chatId, "chatId")}/`;
}

export function turnCheckpointRef(chatId: string, turnId: string, stage: "pre" | "post"): string {
  return `${turnCheckpointChatRefPrefix(chatId)}${encodeTurnCheckpointSegment(turnId, "turnId")}/${stage}`;
}

export interface TurnCheckpointCapture {
  ref: string;
  commit: string;
  tree: string;
  head?: string;
  usedCleanHeadFastPath: boolean;
}

export interface TurnCheckpointDiffOptions {
  chatId: string;
  turnId: string;
  preRef: string;
  postRef: string;
  preHead?: string;
  postHead?: string;
  path?: string;
  reverse?: boolean;
  maxBytes?: number;
}

export interface PruneTurnCheckpointsOptions {
  removeAll?: boolean;
  keepTurnIds?: ReadonlySet<string>;
  retentionCount?: number;
}

export interface RestoreTurnCheckpointOptions {
  expectedPostRef?: string;
  expectedPostHead?: string;
  signal?: AbortSignal;
}

export type RestoreTurnCheckpointResult =
  | { restored: true; restoredTree: string }
  | { restored: false; reason: "worktree_diverged" };

function managedWorktreeSnapshotRef(snapshotId: string): string {
  if (!MANAGED_WORKTREE_SNAPSHOT_ID.test(snapshotId)) {
    throw new GitServiceError("invalid_input", "The managed worktree snapshot id is invalid.");
  }
  return `${MANAGED_WORKTREE_SNAPSHOT_REF_PREFIX}${snapshotId}`;
}

function normalizedRelativeWorktreePath(candidate: string): string | undefined {
  if (
    candidate.length === 0 ||
    candidate.length > 512 ||
    candidate.includes("\\") ||
    candidate.includes("\u0000") ||
    candidate.startsWith("/") ||
    path.isAbsolute(candidate)
  ) {
    return undefined;
  }
  const normalized = path.posix.normalize(candidate);
  if (
    normalized === "." ||
    normalized === ".." ||
    normalized.startsWith("../") ||
    normalized !== candidate.replace(/\/+$/u, "")
  ) {
    return undefined;
  }
  return normalized;
}

function normalizedDeletionPolicy(
  lifecycle: ManagedWorktreeDeletionLifecycle | undefined,
): ManagedWorktreeDeletionPolicy {
  const snapshot = lifecycle?.snapshot;
  if (snapshot !== undefined) {
    if (
      !MANAGED_WORKTREE_SNAPSHOT_ID.test(snapshot.id) ||
      snapshot.ref !== managedWorktreeSnapshotRef(snapshot.id) ||
      !GIT_OBJECT_ID.test(snapshot.commit) ||
      !GIT_OBJECT_ID.test(snapshot.tree)
    ) {
      throw new GitServiceError(
        "invalid_input",
        "The managed worktree snapshot reference is invalid.",
      );
    }
  }
  const allowedIgnored = new Set<string>();
  for (const entry of lifecycle?.provisionedIgnored ?? []) {
    const normalized = normalizedRelativeWorktreePath(entry);
    if (normalized === undefined) {
      throw new GitServiceError(
        "invalid_input",
        "A provisioned ignored path could not be verified.",
      );
    }
    allowedIgnored.add(normalized);
  }
  return {
    mode: lifecycle?.force === true ? "force" : "safe",
    snapshotId: snapshot?.id ?? null,
    snapshotRef: snapshot?.ref ?? null,
    snapshotCommit: snapshot?.commit ?? null,
    snapshotTree: snapshot?.tree ?? null,
    allowedIgnored,
  };
}

function deletionPolicyFromJournal(
  journal: GitWorktreeRemovalJournal,
): ManagedWorktreeDeletionPolicy {
  return {
    mode: journal.deletionMode === "force" ? "force" : "safe",
    snapshotId: journal.snapshotId ?? null,
    snapshotRef: journal.snapshotRef ?? null,
    snapshotCommit: journal.snapshotCommit ?? null,
    snapshotTree: journal.snapshotTree ?? null,
    allowedIgnored: new Set(journal.provisionedIgnored ?? []),
  };
}

export interface GitCreatedWorktree extends GitWorktree {
  branch: string;
  /** The path Aiden should authorize; preserves a nested source-workspace scope. */
  workspacePath: string;
  repositoryPath: string;
  worktreeGitDir: string;
  ownershipToken: string;
  worktreeDevice: number;
  worktreeInode: number;
  createdFromHead: string;
}

/** A remote branch a worktree base can be fetched from. */
export interface GitWorktreeBaseUpstream {
  remote: string;
  /** Branch name on the remote, without `refs/heads/`. */
  branch: string;
  /** Local remote-tracking ref Git updates on fetch, e.g. `refs/remotes/origin/main`. */
  trackingRef: string;
}

/** A validated, existing base for a new managed worktree. */
export interface GitWorktreeBase {
  /** Fully qualified ref (`refs/heads/main`, `refs/remotes/origin/main`) or `HEAD`. */
  ref: string;
  /** The name as the user chose it. */
  name: string;
  commit: string;
  upstream?: GitWorktreeBaseUpstream;
}

export interface GitCreateWorktreeOptions {
  provisionedIgnored?: readonly string[];
  /**
   * Extra bytes (for example `.worktreeinclude` reserve) added to the checkout
   * estimate for the atomic free-space admission inside the mutation queue.
   */
  additionalAllocationBytes?: number;
  /**
   * Fully qualified ref or full commit to start from. Resolved to a commit
   * inside the repository's mutation queue. Defaults to `HEAD`.
   */
  startPoint?: string;
  /**
   * Ownership token (a v4 UUID) to write into the new registration, so a
   * caller that recorded it first can find a worktree whose creation was
   * interrupted. Defaults to a fresh token.
   */
  ownershipToken?: string;
}

/** What became of a worktree an interrupted attempt may have left behind. */
export type GitOwnedWorktreeRecovery = "absent" | "rolled-back";

type GitWorktreeRollbackIdentity = Pick<
  GitCreatedWorktree,
  "worktreeGitDir" | "ownershipToken" | "worktreeDevice" | "worktreeInode"
>;

export interface GitDeleteWorktreeResult {
  branchDeleted: boolean;
}

export type {
  GitCommitCapability,
  GitCommitInput,
  GitCommitMode,
  GitCommitResult,
  GitComparison,
  GitComparisonDiffInput,
  GitDiffInput,
  GitFileDiff,
  GitPushCapability,
  GitPushInput,
  GitPushResult,
  GitReview,
  GitReviewFile,
  GitReviewFileStatus,
  GitReviewSummary,
};

type CommitRefReconciliation = "absent" | "advanced" | "exact" | "unknown";

type IndexFinalization = "branch_moved" | "failed" | "finalized" | "head_locked" | "head_moved";

type TerminationReason = "aborted" | "callback_error" | "output_limit" | "timeout";

function parallelCheckoutConfig(): ReadonlyArray<readonly [string, string]> {
  // Controlled A/B benchmarks on APFS show 4 workers cuts worktree checkout time
  // ~46–48% with tight variance, while higher counts regress from directory lock contention.
  const workers = Math.max(1, Math.min(4, os.cpus().length));
  return [
    ["checkout.workers", String(workers)],
    ["checkout.thresholdForParallelism", "50"],
  ];
}

function replaceAllLiteral(value: string, search: string, replacement: string): string {
  return search ? value.split(search).join(replacement) : value;
}

function publicGitMessage(value: unknown, cwd: string): string {
  const raw = replaceAllLiteral(String(value || "Git command failed."), "\u0000", "").trim();
  const withoutWorkspace = replaceAllLiteral(raw, cwd, "the workspace");
  const withoutHome = replaceAllLiteral(withoutWorkspace, os.homedir(), "~");
  return (redactUrlCredentials(withoutHome) || "Git command failed.").slice(0, 1_200);
}

function gitEnvironment(mutation: boolean): NodeJS.ProcessEnv {
  const env = agentCommandEnvironment();
  for (const key of GIT_ROUTING_ENV) delete env[key];
  delete env.GIT_CONFIG_COUNT;
  delete env.GIT_CONFIG_PARAMETERS;
  for (const key of Object.keys(env)) {
    if (/^GIT_CONFIG_(?:KEY|VALUE)_\d+$/.test(key)) delete env[key];
  }
  return {
    ...env,
    GIT_OPTIONAL_LOCKS: mutation ? "1" : "0",
    GIT_TERMINAL_PROMPT: "0",
    LANG: "C",
    LC_ALL: "C",
  };
}

function gitCommandConfigEnvironment(options: GitRunOptions): NodeJS.ProcessEnv {
  const entries: Array<[string, string]> = [];
  if (options.frozenRemoteAlias && options.frozenRemote) {
    const placeholder = `aiden-frozen://${options.frozenRemoteAlias}`;
    entries.push(
      [`remote.${options.frozenRemoteAlias}.url`, placeholder],
      [`remote.${options.frozenRemoteAlias}.pushurl`, placeholder],
      [`url.${options.frozenRemote.endpoint}.insteadOf`, placeholder],
      [`url.${options.frozenRemote.endpoint}.pushInsteadOf`, placeholder],
    );
    if (options.frozenRemote.receivePack !== undefined) {
      entries.push([
        `remote.${options.frozenRemoteAlias}.receivepack`,
        options.frozenRemote.receivePack,
      ]);
    }
    if (options.frozenRemote.proxy !== undefined) {
      entries.push([`remote.${options.frozenRemoteAlias}.proxy`, options.frozenRemote.proxy]);
    }
    if (options.frozenRemote.proxyAuthMethod !== undefined) {
      entries.push([
        `remote.${options.frozenRemoteAlias}.proxyAuthMethod`,
        options.frozenRemote.proxyAuthMethod,
      ]);
    }
  }
  if (options.prePushProxy) entries.push(["core.hooksPath", options.prePushProxy.hooksPath]);
  if (options.hooksDisabled === true) {
    if (options.prePushProxy) {
      throw new GitServiceError(
        "invalid_input",
        "A Git command cannot combine proxied and disabled hooks.",
      );
    }
    entries.push(["core.hooksPath", os.devNull]);
  }
  for (const entry of options.extraConfig ?? []) {
    if (
      !/^[A-Za-z][A-Za-z0-9-]*(?:\.[A-Za-z0-9-]+)+$/u.test(entry[0]) ||
      entry[1].includes("\u0000") ||
      entry[1].includes("\n")
    ) {
      throw new GitServiceError("invalid_input", "A per-command Git config entry is invalid.");
    }
    entries.push([entry[0], entry[1]]);
  }
  if (entries.length === 0) return {};
  if (entries.length > 32) {
    throw new GitServiceError("invalid_input", "Too many per-command Git config entries.");
  }
  const env: NodeJS.ProcessEnv = { GIT_CONFIG_COUNT: String(entries.length) };
  entries.forEach(([key, value], index) => {
    env[`GIT_CONFIG_KEY_${index}`] = key;
    env[`GIT_CONFIG_VALUE_${index}`] = value;
  });
  return env;
}

function parseStatusDetails(raw: string): ParsedStatusDetails {
  const records = raw.split("\u0000");
  let branch: string | undefined;
  let headOid: string | undefined;
  let detached = false;
  let unborn = false;
  let upstream: string | undefined;
  let ahead = 0;
  let behind = 0;
  let uncommitted = 0;
  let ignored = 0;
  const ignoredPaths: string[] = [];

  for (let index = 0; index < records.length; index += 1) {
    const record = records[index];
    if (!record) continue;
    if (record.startsWith("# branch.head ")) {
      const head = record.slice("# branch.head ".length);
      detached = head === "(detached)";
      if (!detached && head !== "(unknown)") branch = head;
      continue;
    }
    if (record.startsWith("# branch.oid ")) {
      const oid = record.slice("# branch.oid ".length);
      headOid = oid;
      unborn = oid === "(initial)";
      if (!unborn && !branch) branch = oid.slice(0, 8);
      continue;
    }
    if (record.startsWith("# branch.upstream ")) {
      upstream = record.slice("# branch.upstream ".length) || undefined;
      continue;
    }
    if (record.startsWith("# branch.ab ")) {
      const match = /^# branch\.ab \+(\d+) -(\d+)$/.exec(record);
      if (match) {
        ahead = Number(match[1]);
        behind = Number(match[2]);
      }
      continue;
    }
    if (record.startsWith("1 ") || record.startsWith("u ") || record.startsWith("? ")) {
      uncommitted += 1;
      continue;
    }
    if (record.startsWith("! ")) {
      ignored += 1;
      if (ignoredPaths.length < MANAGED_STATUS_PATH_LIMIT) ignoredPaths.push(record.slice(2));
      continue;
    }
    if (record.startsWith("2 ")) {
      // Rename/copy records carry their original path as the next NUL record.
      uncommitted += 1;
      index += 1;
    }
  }

  return {
    status: {
      branch,
      detached,
      unborn,
      uncommitted,
      ignored,
      ignoredPaths,
      upstream,
      ahead,
      behind,
    },
    headOid,
  };
}

/** Parse `git status --porcelain=v2 --branch -z` without line/path splitting. */
export function parseGitStatus(raw: string): ParsedStatus {
  return parseStatusDetails(raw).status;
}

function parseNullConfig(raw: string): Array<{ key: string; value: string | null }> {
  const records = raw.split("\u0000");
  const entries: Array<{ key: string; value: string | null }> = [];
  for (let index = 0; index < records.length; index += 1) {
    const record = records[index];
    if (!record) continue;
    const newline = record.indexOf("\n");
    if (newline === -1) {
      entries.push({ key: record, value: null });
    } else {
      entries.push({ key: record.slice(0, newline), value: record.slice(newline + 1) });
    }
  }
  return entries;
}

function escapePosixEre(value: string): string {
  return value.replace(/[.*+?^${}()|[\]\\]/gu, "\\$&");
}

function valueAfterFields(record: string, fieldCount: number): string {
  let cursor = 0;
  for (let field = 0; field < fieldCount; field += 1) {
    cursor = record.indexOf(" ", cursor);
    if (cursor === -1) return "";
    cursor += 1;
  }
  return record.slice(cursor);
}

function reviewStatus(xy: string, recordType: string): GitReviewFileStatus {
  if (recordType === "u" || xy.includes("U")) return "conflicted";
  if (xy.includes("R")) return "renamed";
  if (xy.includes("C")) return "copied";
  if (xy.includes("A")) return "added";
  if (xy.includes("D")) return "deleted";
  return "modified";
}

function compareReviewFilePath(left: GitReviewFile, right: GitReviewFile): number {
  return left.path.localeCompare(right.path, undefined, { numeric: true });
}

function reviewSummary(
  files: readonly GitReviewFile[],
  counts: Pick<GitReviewSummary, "stagedFiles" | "unstagedFiles" | "conflictedFiles">,
): GitReviewSummary {
  return {
    fileCount: files.length,
    additions: files.reduce((total, file) => total + (file.additions ?? 0), 0),
    deletions: files.reduce((total, file) => total + (file.deletions ?? 0), 0),
    unavailableStats: files.filter(
      (file) => file.additions === undefined || file.deletions === undefined,
    ).length,
    ...counts,
  };
}

/** Parse workspace-relative `git status --porcelain=v2 -z` entries for Review. */
export function parseGitReviewStatus(raw: string): GitReviewFile[] {
  const records = raw.split("\u0000");
  const files: GitReviewFile[] = [];
  for (let index = 0; index < records.length; index += 1) {
    const record = records[index];
    if (!record || record.startsWith("# ") || record.startsWith("! ")) continue;
    if (record.startsWith("? ")) {
      files.push({
        path: record.slice(2),
        status: "untracked",
        staged: false,
        unstaged: true,
      });
      continue;
    }

    const recordType = record[0];
    if (recordType !== "1" && recordType !== "2" && recordType !== "u") continue;
    const xy = record.slice(2, 4);
    const pathFieldCount = recordType === "1" ? 8 : recordType === "2" ? 9 : 10;
    const filePath = valueAfterFields(record, pathFieldCount);
    if (!filePath) continue;
    const previousPath = recordType === "2" ? records[index + 1] || undefined : undefined;
    if (recordType === "2") index += 1;
    files.push({
      path: filePath,
      ...(previousPath ? { previousPath } : {}),
      status: reviewStatus(xy, recordType),
      staged: xy[0] !== ".",
      unstaged: xy[1] !== ".",
    });
  }
  return files.sort(compareReviewFilePath);
}

interface GitNumstat {
  path: string;
  additions?: number;
  deletions?: number;
  binary: boolean;
}

/** Parse `git diff --numstat -z`, including its three-record rename form. */
export function parseGitNumstat(raw: string): GitNumstat[] {
  const records = raw.split("\u0000");
  const stats: GitNumstat[] = [];
  for (let index = 0; index < records.length; index += 1) {
    const record = records[index];
    if (!record) continue;
    const firstTab = record.indexOf("\t");
    const secondTab = firstTab === -1 ? -1 : record.indexOf("\t", firstTab + 1);
    if (firstTab === -1 || secondTab === -1) continue;
    const added = record.slice(0, firstTab);
    const deleted = record.slice(firstTab + 1, secondTab);
    let filePath = record.slice(secondTab + 1);
    if (!filePath) {
      index += 1;
      const previousPath = records[index];
      index += 1;
      filePath = records[index] || previousPath;
    }
    if (!filePath) continue;
    const binary = added === "-" || deleted === "-";
    stats.push({
      path: filePath,
      additions: binary ? undefined : Number(added),
      deletions: binary ? undefined : Number(deleted),
      binary,
    });
  }
  return stats;
}

/** Parse NUL-delimited `git diff --name-status -z --find-renames`. */
export function parseGitNameStatus(raw: string): GitReviewFile[] {
  const records = raw.split("\u0000");
  const files: GitReviewFile[] = [];
  for (let index = 0; index < records.length; index += 1) {
    const statusCode = records[index];
    if (!statusCode) continue;
    const kind = statusCode[0];
    const firstPath = records[index + 1];
    if (!firstPath) break;
    index += 1;
    let filePath = firstPath;
    let previousPath: string | undefined;
    if (kind === "R" || kind === "C") {
      previousPath = firstPath;
      filePath = records[index + 1] || firstPath;
      index += 1;
    }
    files.push({
      path: filePath,
      ...(previousPath ? { previousPath } : {}),
      status: reviewStatus(kind, "1"),
      staged: false,
      unstaged: false,
    });
  }
  return files.sort(compareReviewFilePath);
}

function lexicalWorkspacePath(root: string, relativePath: string): string {
  if (!relativePath || relativePath.includes("\u0000") || path.isAbsolute(relativePath)) {
    throw new GitServiceError("command_failed", "Choose a changed file inside the workspace.");
  }
  const fullPath = path.resolve(root, relativePath);
  const relative = path.relative(root, fullPath);
  if (relative === ".." || relative.startsWith(`..${path.sep}`) || path.isAbsolute(relative)) {
    throw new GitServiceError("command_failed", "Choose a changed file inside the workspace.");
  }
  return fullPath;
}

function countTextLines(value: string): number {
  if (!value) return 0;
  const lines = value.split("\n");
  return lines.length - (lines[lines.length - 1] === "" ? 1 : 0);
}

function gitDiffHeaderPath(prefix: "a" | "b", value: string): string {
  const fullPath = `${prefix}/${value}`;
  const needsQuotes = [...fullPath].some((character) => {
    const code = character.codePointAt(0) ?? 0;
    return (
      /\s/u.test(character) || character === '"' || character === "\\" || code < 32 || code === 127
    );
  });
  if (!needsQuotes) return fullPath;
  let escaped = "";
  for (const character of fullPath) {
    if (character === "\\") escaped += "\\\\";
    else if (character === '"') escaped += '\\"';
    else if (character === "\n") escaped += "\\n";
    else if (character === "\r") escaped += "\\r";
    else if (character === "\t") escaped += "\\t";
    else {
      const code = character.codePointAt(0) ?? 0;
      escaped += code < 32 || code === 127 ? `\\${code.toString(8).padStart(3, "0")}` : character;
    }
  }
  return `"${escaped}"`;
}

function workspaceRelativeStatusPath(repo: GitRepository, gitPath: string): string {
  const prefix = path.relative(repo.topLevel, repo.cwd).split(path.sep).join("/");
  if (!prefix) return gitPath;
  return gitPath.startsWith(`${prefix}/`) ? gitPath.slice(prefix.length + 1) : gitPath;
}

function accumulateRemoteRef(
  ref: string,
  symbolicTarget: string | undefined,
  branches: string[],
  defaults: Array<{ branch: string; remote: string }>,
): void {
  const short = ref.slice("refs/remotes/".length);
  if (!symbolicTarget) {
    branches.push(short);
    return;
  }
  if (!ref.endsWith("/HEAD")) return;
  const prefix = ref.slice(0, -"/HEAD".length);
  if (!symbolicTarget.startsWith(`${prefix}/`)) return;
  defaults.push({
    branch: symbolicTarget.slice(prefix.length + 1),
    remote: prefix.slice("refs/remotes/".length),
  });
}

function selectPreferredRemoteBranch(
  defaults: readonly { branch: string; remote: string }[],
): string | undefined {
  const preferred =
    defaults.find((entry) => entry.remote === "origin") ??
    defaults.find((entry) => entry.remote === "upstream") ??
    defaults[0];
  return preferred?.branch;
}

export function parseRemoteRefs(raw: string): RemoteRefs {
  const fields = raw.split("\u0000").map((value) => value.replace(/^\n+|\n+$/g, ""));
  const branches: string[] = [];
  const defaults: Array<{ branch: string; remote: string }> = [];
  for (let index = 0; index + 1 < fields.length; index += 2) {
    const ref = fields[index];
    if (!ref.startsWith("refs/remotes/")) continue;
    accumulateRemoteRef(ref, fields[index + 1], branches, defaults);
  }
  return { branches, defaultBranch: selectPreferredRemoteBranch(defaults) };
}

function parseCombinedBranchAndRemoteRefs(raw: string): {
  localBranches: string[];
  remoteRefs: RemoteRefs;
} {
  const fields = raw.split("\u0000").map((value) => value.replace(/^\n+|\n+$/g, ""));
  const localBranches: string[] = [];
  const remoteBranches: string[] = [];
  const defaults: Array<{ branch: string; remote: string }> = [];
  for (let index = 0; index + 1 < fields.length; index += 2) {
    const ref = fields[index];
    const symbolicTarget = fields[index + 1];
    if (ref.startsWith("refs/heads/")) {
      if (!symbolicTarget) {
        localBranches.push(ref.slice("refs/heads/".length));
      }
      continue;
    }
    if (ref.startsWith("refs/remotes/")) {
      accumulateRemoteRef(ref, symbolicTarget, remoteBranches, defaults);
    }
  }
  return {
    localBranches,
    remoteRefs: {
      branches: remoteBranches,
      defaultBranch: selectPreferredRemoteBranch(defaults),
    },
  };
}

function parseGitWorktrees(raw: string, currentPath: string): GitWorktree[] {
  const worktrees: GitWorktree[] = [];
  let next: Partial<GitWorktree> = {};
  const finish = () => {
    if (!next.path || !next.head) return;
    worktrees.push({
      path: next.path,
      head: next.head,
      branch: next.branch,
      bare: next.bare ?? false,
      detached: next.detached ?? false,
      current: path.resolve(next.path) === path.resolve(currentPath),
    });
    next = {};
  };
  for (const record of raw.split("\u0000")) {
    if (!record) {
      finish();
      continue;
    }
    const separator = record.indexOf(" ");
    const key = separator === -1 ? record : record.slice(0, separator);
    const value = separator === -1 ? "" : record.slice(separator + 1);
    if (key === "worktree") next.path = value;
    else if (key === "HEAD") next.head = value;
    else if (key === "branch") next.branch = value.replace(/^refs\/heads\//, "");
    else if (key === "bare") next.bare = true;
    else if (key === "detached") next.detached = true;
  }
  finish();
  return worktrees;
}

function reviewFileSignature(stats: BigIntStats): string {
  return `${stats.dev}:${stats.ino}:${stats.mode}:${stats.size}:${stats.mtimeNs}:${stats.ctimeNs}`;
}

interface VerifiedRepoIdentityProof {
  commonDir: string;
  identityPaths: string[];
  systemConfigKey: string;
  systemConfigPaths: string[];
  resolvedExecutable: string;
  viaDarwinShim: boolean;
  execSignature: string;
  paths: string[];
  signature: string;
}

const MAX_DIRECT_GIT_BINARY_HASH_BYTES = 64 * 1024 * 1024;
const APPLE_CODESIGN_GIT_REQUIREMENT = '=anchor apple and identifier "com.apple.git"';

/**
 * Only OS-managed Git installation paths are eligible for the 0-spawn pure-FS
 * admission proof:
 * - macOS: Apple CLT or Xcode `git` (additionally verified cryptographically
 *   against Apple Root CA with identifier `com.apple.git` via `/usr/bin/codesign`).
 * - Linux: root-owned, non-group/world-writable `/usr/bin/git` (with root-owned
 *   ancestors).
 * User-writable package-manager paths, tool-manager shims, scripts, and
 * arbitrary executables fail closed to Git-backed admission.
 */
function isTrustedDirectGitInstallPath(realPath: string): boolean {
  if (process.platform === "darwin") {
    return (
      realPath === "/Library/Developer/CommandLineTools/usr/bin/git" ||
      /^\/Applications\/Xcode[^/]*\.app\/Contents\/Developer\/usr\/bin\/git$/u.test(realPath)
    );
  }
  if (process.platform === "linux") {
    return realPath === "/usr/bin/git";
  }
  return false;
}

/**
 * Verifies every path component from `targetPath` up to `/` is a non-symlink
 * owned by root (`uid === 0`) and neither group- nor world-writable.
 */
async function isRootOwnedNonWritableChain(targetPath: string): Promise<boolean> {
  if (!path.isAbsolute(targetPath)) return false;
  let current = targetPath;
  for (;;) {
    try {
      const st = await fs.lstat(current, { bigint: true });
      if (st.isSymbolicLink()) return false;
      if (st.uid !== 0n || (st.mode & 0o022n) !== 0n) return false;
    } catch {
      return false;
    }
    const parent = path.dirname(current);
    if (parent === current) return true;
    current = parent;
  }
}

/**
 * Cryptographically verifies that `realPath` on macOS is an unmodified Apple
 * `com.apple.git` binary signed by Apple Root CA (excluding `/usr/bin/git`
 * xcrun shims and any user-compiled or modified executable).
 */
async function verifyAppleSignedGitBinary(
  realPath: string,
  signal?: AbortSignal,
): Promise<boolean> {
  if (process.platform !== "darwin") return false;
  if (signal?.aborted) {
    throw new GitServiceError("aborted", "Git operation was cancelled.");
  }
  return new Promise<boolean>((resolve, reject) => {
    execFile(
      "/usr/bin/codesign",
      ["--verify", "--strict", "-R", APPLE_CODESIGN_GIT_REQUIREMENT, "--", realPath],
      {
        env: { PATH: "/usr/bin:/bin", LANG: "C", LC_ALL: "C" },
        signal,
        timeout: 2_000,
        maxBuffer: 16_384,
      },
      (error) => {
        if (signal?.aborted) {
          reject(new GitServiceError("aborted", "Git operation was cancelled."));
          return;
        }
        resolve(!error);
      },
    );
  });
}

async function sha256BoundedNoFollowFile(
  filePath: string,
  maxBytes: number,
): Promise<string | undefined> {
  let handle: fs.FileHandle | undefined;
  try {
    handle = await fs.open(filePath, NO_FOLLOW_READ_FLAGS);
    const stat = await handle.stat();
    if (!stat.isFile() || stat.size <= 0 || stat.size > maxBytes) {
      return undefined;
    }
    const hash = createHash("sha256");
    const chunk = Buffer.allocUnsafe(64 * 1024);
    let totalRead = 0;
    while (totalRead < stat.size) {
      const { bytesRead } = await handle.read(chunk, 0, chunk.length, totalRead);
      if (bytesRead === 0) return undefined;
      totalRead += bytesRead;
      if (totalRead > stat.size) return undefined;
      hash.update(chunk.subarray(0, bytesRead));
    }
    const { bytesRead: trailing } = await handle.read(chunk, 0, 1, totalRead);
    if (trailing !== 0) return undefined;
    return hash.digest("hex");
  } catch {
    return undefined;
  } finally {
    await handle?.close().catch(() => undefined);
  }
}

/**
 * Verify that `buf` is an intact SHA-1 Git index (v2/v3/v4) with no unmerged
 * conflict stages, `assume-unchanged`, `skip-worktree`, `intent-to-add`, or
 * mandatory extensions (`link` split-index, `sdir` sparse-directory index, etc.)
 * that could make a copied temporary index diverge from `git read-tree HEAD`.
 */
function isSafeReusableSha1GitIndex(buf: Buffer): boolean {
  if (buf.length < 32) return false;
  if (buf[0] !== 0x44 || buf[1] !== 0x49 || buf[2] !== 0x52 || buf[3] !== 0x43) {
    return false;
  }
  const version = buf.readUInt32BE(4);
  if (version !== 2 && version !== 3 && version !== 4) return false;
  const count = buf.readUInt32BE(8);
  const endLimit = buf.length - 20;
  const expectedChecksum = createHash("sha1").update(buf.subarray(0, endLimit)).digest();
  if (!expectedChecksum.equals(buf.subarray(endLimit))) return false;

  let offset = 12;
  for (let i = 0; i < count; i += 1) {
    if (offset + 62 > endLimit) return false;
    const entryStart = offset;
    const flags = buf.readUInt16BE(offset + 60);
    // Reject unmerged conflict stages (bits 12-13) and assume-unchanged (bit 15).
    if ((flags & 0xb000) !== 0) return false;
    offset += 62;
    if ((flags & 0x4000) !== 0) {
      if (version < 3 || offset + 2 > endLimit) return false;
      const extFlags = buf.readUInt16BE(offset);
      // Reject skip-worktree (0x4000) and intent-to-add (0x2000).
      if ((extFlags & 0x6000) !== 0) return false;
      offset += 2;
    }
    if (version === 4) {
      while (offset < endLimit && (buf[offset]! & 0x80) !== 0) {
        offset += 1;
      }
      if (offset >= endLimit) return false;
      offset += 1;
      const nul = buf.indexOf(0, offset);
      if (nul < 0 || nul >= endLimit) return false;
      offset = nul + 1;
    } else {
      const nul = buf.indexOf(0, offset);
      if (nul < 0 || nul >= endLimit) return false;
      const entryLen = nul - entryStart + 1;
      offset = entryStart + Math.ceil(entryLen / 8) * 8;
    }
    if (offset > endLimit) return false;
  }

  while (offset < endLimit) {
    if (offset + 8 > endLimit) return false;
    const sig0 = buf[offset]!;
    // Mandatory Git index extensions begin with a lowercase ASCII letter
    // (including `link` for split-index and `sdir` for sparse-directory index).
    if (sig0 >= 0x61 && sig0 <= 0x7a) return false;
    const extSize = buf.readUInt32BE(offset + 4);
    offset += 8 + extSize;
    if (offset > endLimit) return false;
  }

  return offset === endLimit;
}

/**
 * Verifies that `realPath` is a native Mach-O (macOS) or ELF (Linux) regular
 * executable file rather than a shebang/interpreted script or text wrapper.
 * Unsupported platforms fail closed so pure-FS admission falls back to Git.
 */
async function isNativeExecutableBinary(realPath: string): Promise<boolean> {
  if (process.platform !== "darwin" && process.platform !== "linux") {
    return false;
  }
  let handle: fs.FileHandle | undefined;
  try {
    handle = await fs.open(realPath, NO_FOLLOW_READ_FLAGS);
    const stat = await handle.stat();
    if (!stat.isFile() || stat.size < 64) return false;
    const header = Buffer.alloc(8);
    const { bytesRead } = await handle.read(header, 0, header.length, 0);
    if (bytesRead < 8) return false;
    if (process.platform === "darwin") {
      const magic = header.readUInt32BE(0);
      if (
        magic === 0xfeedface ||
        magic === 0xcefaedfe ||
        magic === 0xfeedfacf ||
        magic === 0xcffaedfe
      ) {
        return true;
      }
      if (magic === 0xcafebabe || magic === 0xcafebabf) {
        const archCount = header.readUInt32BE(4);
        return archCount >= 1 && archCount <= 32;
      }
      if (magic === 0xbebafeca || magic === 0xbfbafeca) {
        const archCount = header.readUInt32LE(4);
        return archCount >= 1 && archCount <= 32;
      }
      return false;
    }
    return (
      header[0] === 0x7f &&
      header[1] === 0x45 &&
      header[2] === 0x4c &&
      header[3] === 0x46 &&
      (header[4] === 1 || header[4] === 2) &&
      (header[5] === 1 || header[5] === 2)
    );
  } catch {
    return false;
  } finally {
    await handle?.close().catch(() => undefined);
  }
}

export class GitService {
  private readonly gitBinary: string;
  private readonly maxBufferBytes: number;
  private readonly snapshotMaxBytes: number;
  private readonly reviewStatsMaxBytes: number;
  private readonly readTimeoutMs: number;
  private readonly mutationTimeoutMs: number;
  private readonly pushTimeoutMs: number;
  private readonly prePushHookTimeoutMs: number;
  private readonly cacheTtlMs: number;
  private readonly cacheEntries: number;
  private readonly worktreeDirectoryRemover: (
    identity: ManagedWorktreeDirectoryIdentity,
  ) => Promise<void>;
  private readonly worktreeRemovalManifestFinalizer: (
    targetPath: string,
    expectedDigest: string,
  ) => Promise<void>;
  private readonly worktreeRemovalManifestInspector: (targetPath: string) => Promise<boolean>;
  private readonly repositoryCache = new Map<string, CacheEntry<GitRepository>>();
  private readonly readFlights = new Map<
    string,
    {
      controller: AbortController;
      promise: Promise<unknown>;
      consumers: number;
    }
  >();
  private readonly reviewStatsCache = new Map<
    string,
    {
      signature: string;
      additions?: number;
      deletions?: number;
      binary?: boolean;
    }
  >();
  private readonly infoCache = new Map<string, CacheEntry<GitInfo>>();
  /**
   * Config-signature-validated display metadata (`hasRemote`, `defaultBranch`)
   * learned from ordinary status reads, used only to seed display-only `infoCache`
   * immediately after `createWorktree`.
   */
  private readonly repoRemoteHints = new Map<
    string,
    {
      configSignature: string;
      hasRemote: boolean;
      defaultBranch?: string;
      canonicalKey?: string;
    }
  >();
  /**
   * Git-verified repository routing & config signatures keyed by canonical root
   * path. Used to gate the 0-spawn pure-FS `managedWorktreeUsable` fast path so
   * any external config change (including `core.bare=true` or included config
   * files) immediately falls back to Git discovery and fails closed.
   */
  private readonly verifiedRepoIdentities = new Map<string, VerifiedRepoIdentityProof>();
  /**
   * Credential-free remote identity learned by ordinary status reads, keyed by
   * repository working directory. Raw remote URLs are never retained.
   */
  private readonly repositoryIdentities = new Map<
    string,
    { topLevel: string; canonicalKey: string }
  >();
  private readonly branchCache = new Map<string, CacheEntry<GitBranches>>();
  private readonly mutations = new Map<string, Promise<void>>();
  private readonly mutationEpochs = new Map<string, number>();
  private readonly snapshotFileCache = new Map<string, SnapshotFileCacheEntry>();

  constructor(options: GitServiceOptions = {}) {
    this.gitBinary = options.gitBinary ?? "git";
    this.maxBufferBytes = options.maxBufferBytes ?? DEFAULT_MAX_BUFFER_BYTES;
    this.snapshotMaxBytes = options.snapshotMaxBytes ?? DEFAULT_SNAPSHOT_MAX_BYTES;
    this.reviewStatsMaxBytes = options.reviewStatsMaxBytes ?? DEFAULT_REVIEW_STATS_MAX_BYTES;
    this.readTimeoutMs = options.readTimeoutMs ?? DEFAULT_READ_TIMEOUT_MS;
    this.mutationTimeoutMs = options.mutationTimeoutMs ?? DEFAULT_MUTATION_TIMEOUT_MS;
    this.pushTimeoutMs = options.pushTimeoutMs ?? DEFAULT_PUSH_TIMEOUT_MS;
    this.prePushHookTimeoutMs =
      options.prePushHookTimeoutMs ??
      (options.pushTimeoutMs !== undefined
        ? options.pushTimeoutMs
        : DEFAULT_PRE_PUSH_HOOK_TIMEOUT_MS);
    this.cacheTtlMs = options.cacheTtlMs ?? DEFAULT_CACHE_TTL_MS;
    this.cacheEntries = options.cacheEntries ?? DEFAULT_CACHE_ENTRIES;
    this.worktreeDirectoryRemover =
      options.worktreeDirectoryRemover ?? removeManagedWorktreeDirectory;
    this.worktreeRemovalManifestFinalizer =
      options.worktreeRemovalManifestFinalizer ?? finalizeManagedWorktreeRemovalManifest;
    this.worktreeRemovalManifestInspector =
      options.worktreeRemovalManifestInspector ?? managedWorktreeRemovalManifestPresent;
  }

  private async run(
    cwd: string,
    args: string[],
    options: GitRunOptions = {},
  ): Promise<GitCommandResult> {
    if (options.signal?.aborted) {
      return Promise.reject(new GitServiceError("aborted", "Git operation was cancelled."));
    }
    const timeoutMs =
      options.timeoutMs ?? (options.mutation ? this.mutationTimeoutMs : this.readTimeoutMs);
    const env = gitEnvironment(options.mutation === true);
    let binary: string;
    try {
      binary = await resolveGitExecutableMemoized(this.gitBinary, cwd, env, options.signal);
    } catch (error) {
      if (options.signal?.aborted) {
        throw new GitServiceError("aborted", "Git operation was cancelled.");
      }
      throw new GitServiceError("command_failed", publicGitMessage(error, cwd), error);
    }
    if (options.signal?.aborted) {
      throw new GitServiceError("aborted", "Git operation was cancelled.");
    }
    return new Promise((resolve, reject) => {
      let child: ChildProcess;
      try {
        const commandConfigEnvironment = gitCommandConfigEnvironment(options);
        child = spawn(binary, args, {
          cwd,
          detached: process.platform !== "win32",
          env: {
            ...env,
            ...commandConfigEnvironment,
            ...(options.prePushProxy
              ? {
                  AIDEN_GIT_CONFIG_COUNT: commandConfigEnvironment.GIT_CONFIG_COUNT ?? "0",
                  AIDEN_PRE_PUSH_COMPLETED_PATH: options.prePushProxy.completedPath,
                  AIDEN_PRE_PUSH_FROZEN_URL: options.prePushProxy.frozenEndpoint,
                  AIDEN_PRE_PUSH_HOOK_PATH: options.prePushProxy.originalHookPath ?? "",
                  AIDEN_PRE_PUSH_REMOTE: options.prePushProxy.remote,
                }
              : {}),
            ...(options.gitIndexFile ? { GIT_INDEX_FILE: options.gitIndexFile } : {}),
            ...(options.nonInteractiveCommit ? { GIT_EDITOR: ":" } : {}),
          },
          stdio: [options.stdin !== undefined ? "pipe" : "ignore", "pipe", "pipe"],
          windowsHide: true,
        });
      } catch (error) {
        reject(new GitServiceError("command_failed", publicGitMessage(error, cwd), error));
        return;
      }

      const stdout: Buffer[] = [];
      const stderr: Buffer[] = [];
      let stdoutBytes = 0;
      let stderrBytes = 0;
      let termination: TerminationReason | undefined;
      let callbackError: unknown;
      let settled = false;
      const terminator = createProcessGroupTerminator(child, { killGraceMs: KILL_GRACE_MS });

      const terminate = (reason: TerminationReason) => {
        if (termination || settled) return;
        termination = reason;
        terminator.terminate();
      };
      if (options.stdin !== undefined && child.stdin) {
        child.stdin.on("error", (error: NodeJS.ErrnoException) => {
          // A child that exits early (for example on error, abort, or early
          // streaming rejection) closes its read end and raises EPIPE/ERR_STREAM_DESTROYED.
          if (error.code === "EPIPE" || error.code === "ERR_STREAM_DESTROYED") return;
          callbackError ??= new GitServiceError(
            "command_failed",
            publicGitMessage(error, cwd),
            error,
          );
          terminate("callback_error");
        });
        child.stdin.end(options.stdin);
      }
      const append = (target: Buffer[], chunk: Buffer, stream: "stdout" | "stderr") => {
        const currentBytes = stream === "stdout" ? stdoutBytes : stderrBytes;
        const nextBytes = currentBytes + chunk.byteLength;
        if (nextBytes > this.maxBufferBytes) {
          const remaining = Math.max(0, this.maxBufferBytes - currentBytes);
          if (remaining > 0) target.push(chunk.subarray(0, remaining));
          if (stream === "stdout") stdoutBytes += remaining;
          else stderrBytes += remaining;
          terminate("output_limit");
          return;
        }
        target.push(chunk);
        if (stream === "stdout") stdoutBytes = nextBytes;
        else stderrBytes = nextBytes;
      };
      if (options.onStdoutChunk) {
        const onChunk = options.onStdoutChunk;
        child.stdout?.on("data", (chunk: Buffer) => {
          if (termination || settled) return;
          try {
            onChunk(chunk);
          } catch (error) {
            callbackError = error;
            terminate("callback_error");
          }
        });
      } else {
        child.stdout?.on("data", (chunk: Buffer) => append(stdout, chunk, "stdout"));
      }
      child.stderr?.on("data", (chunk: Buffer) => append(stderr, chunk, "stderr"));

      const abort = () => terminate("aborted");
      options.signal?.addEventListener("abort", abort, { once: true });

      let activeTimeoutMs = timeoutMs;
      let timeout: NodeJS.Timeout | undefined;
      let hookWatcher: FSWatcher | undefined;
      let hookPollTimer: NodeJS.Timeout | undefined;
      let hookPhaseComplete = false;

      const armTimeout = (durationMs: number) => {
        if (timeout) clearTimeout(timeout);
        activeTimeoutMs = durationMs;
        timeout = setTimeout(() => terminate("timeout"), durationMs);
        timeout.unref();
      };

      const stopHookMonitor = () => {
        if (hookWatcher) {
          try {
            hookWatcher.close();
          } catch {
            // Ignore watcher close errors during teardown.
          }
          hookWatcher = undefined;
        }
        if (hookPollTimer) {
          clearInterval(hookPollTimer);
          hookPollTimer = undefined;
        }
      };

      const prePushProxy = options.prePushProxy;
      const hookTimeoutMs = options.prePushHookTimeoutMs;
      if (prePushProxy?.originalHookPath && hookTimeoutMs !== undefined) {
        armTimeout(hookTimeoutMs);
        const checkHookCompleted = () => {
          if (hookPhaseComplete || settled || termination) return;
          void fs.access(prePushProxy.completedPath).then(
            () => {
              if (hookPhaseComplete || settled || termination) return;
              hookPhaseComplete = true;
              stopHookMonitor();
              armTimeout(timeoutMs);
            },
            () => undefined,
          );
        };
        try {
          hookWatcher = watchFs(prePushProxy.tempDir, () => checkHookCompleted());
          hookWatcher.on("error", () => {
            // Fallback polling continues if fs.watch fails on this filesystem.
          });
          hookWatcher.unref();
        } catch {
          // Fallback polling handles environments where fs.watch is unavailable.
        }
        const pollMs = Math.max(
          10,
          Math.min(250, Math.floor(Math.min(hookTimeoutMs, timeoutMs) / 4)),
        );
        hookPollTimer = setInterval(checkHookCompleted, pollMs);
        hookPollTimer.unref();
        checkHookCompleted();
      } else {
        armTimeout(timeoutMs);
      }

      const cleanup = () => {
        if (timeout) {
          clearTimeout(timeout);
          timeout = undefined;
        }
        stopHookMonitor();
        options.signal?.removeEventListener("abort", abort);
      };
      const finishError = (error: GitServiceError) => {
        if (settled) return;
        settled = true;
        cleanup();
        void terminator.finished().then(() => reject(error));
      };

      child.once("error", (error) => {
        finishError(new GitServiceError("command_failed", publicGitMessage(error, cwd), error));
      });
      child.once("close", (code, signal) => {
        if (settled) return;
        settled = true;
        cleanup();
        // Escalation is not cancelled by Git closing: helpers it started can
        // ignore SIGTERM and outlive it. Settle once the group is gone.
        void terminator.finished().then(() => settleClosed(code, signal));
      });
      const settleClosed = (code: number | null, signal: NodeJS.Signals | null) => {
        const truncated = termination === "output_limit";
        const stdoutText = decodeCappedUtf8(Buffer.concat(stdout), truncated);
        const stderrText = decodeCappedUtf8(Buffer.concat(stderr), truncated);
        if (termination === "aborted") {
          reject(new GitServiceError("aborted", "Git operation was cancelled."));
          return;
        }
        if (termination === "callback_error") {
          reject(
            callbackError instanceof Error
              ? callbackError
              : new GitServiceError(
                  "command_failed",
                  publicGitMessage(callbackError, cwd),
                  callbackError,
                ),
          );
          return;
        }
        if (termination === "timeout") {
          reject(
            new GitServiceError(
              "timeout",
              `Git did not finish within ${Math.ceil(activeTimeoutMs / 1_000)} seconds.`,
            ),
          );
          return;
        }
        if (termination === "output_limit") {
          if (options.allowTruncatedOutput) {
            resolve({
              stdout: stdoutText,
              stderr: stderrText,
              exitCode: 0,
              truncated: true,
            });
            return;
          }
          reject(
            new GitServiceError(
              "output_limit",
              "Git produced more output than Aiden can safely process.",
            ),
          );
          return;
        }
        const exitCode = code ?? 1;
        if (exitCode === 0 || options.allowExitCodes?.includes(exitCode)) {
          resolve({ stdout: stdoutText, stderr: stderrText, exitCode });
          return;
        }
        const detail =
          stderrText ||
          stdoutText ||
          `Git exited with code ${exitCode}${signal ? ` (${signal})` : ""}.`;
        reject(new GitServiceError("command_failed", publicGitMessage(detail, cwd)));
      };
    });
  }

  private systemConfigEnvKey(env: NodeJS.ProcessEnv): string {
    return JSON.stringify([
      this.gitBinary,
      env.GIT_CONFIG_NOSYSTEM ?? null,
      env.GIT_CONFIG_SYSTEM ?? null,
      env.GIT_CONFIG_GLOBAL ?? null,
      env.HOME ?? null,
      env.XDG_CONFIG_HOME ?? null,
      env.PATH ?? null,
      env.DEVELOPER_DIR ?? null,
      env.GIT_EXEC_PATH ?? null,
      env.LD_PRELOAD ?? null,
      env.DYLD_INSERT_LIBRARIES ?? null,
    ]);
  }

  private async signExecutablePathChain(candidate: string): Promise<
    | {
        real: string;
        realStat: BigIntStats;
        signature: string;
      }
    | undefined
  > {
    try {
      const hops: string[] = [];
      let current = candidate;
      const MAX_SYMLINK_HOPS = 40;
      for (let hop = 0; hop <= MAX_SYMLINK_HOPS; hop += 1) {
        const st = await fs.lstat(current, { bigint: true });
        if (st.isDirectory()) return undefined;
        if (st.isSymbolicLink()) {
          if (hop === MAX_SYMLINK_HOPS) return undefined;
          const target = await fs.readlink(current);
          hops.push(
            `link:${current}:${st.dev}:${st.ino}:${st.mode}:${st.size}:${st.mtimeNs}:${st.ctimeNs}->${target}`,
          );
          current = path.resolve(path.dirname(current), target);
          continue;
        }
        if (!st.isFile()) return undefined;
        hops.push(
          `file:${current}:${st.dev}:${st.ino}:${st.mode}:${st.size}:${st.mtimeNs}:${st.ctimeNs}`,
        );
        break;
      }
      await fs.access(candidate, fsConstants.X_OK);
      const real = await fs.realpath(candidate);
      const realStat = await fs.stat(real, { bigint: true });
      if (!realStat.isFile()) return undefined;
      return {
        real,
        realStat,
        signature: [
          ...hops,
          `real:${real}:${realStat.dev}:${realStat.ino}:${realStat.mode}:${realStat.size}:${realStat.mtimeNs}:${realStat.ctimeNs}`,
        ].join("|"),
      };
    } catch {
      return undefined;
    }
  }

  private async signOptionalRoutingPath(filePath: string): Promise<string | undefined> {
    try {
      const st = await fs.lstat(filePath, { bigint: true });
      if (st.isSymbolicLink()) {
        const target = await fs.readlink(filePath);
        return `link:${filePath}:${st.dev}:${st.ino}:${st.mode}:${st.mtimeNs}:${st.ctimeNs}->${target}`;
      }
      if (st.isFile()) {
        return `file:${filePath}:${st.dev}:${st.ino}:${st.mode}:${st.size}:${st.mtimeNs}:${st.ctimeNs}`;
      }
      if (st.isDirectory()) {
        return `dir:${filePath}:${st.dev}:${st.ino}:${st.mode}:${st.mtimeNs}:${st.ctimeNs}`;
      }
      return undefined;
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") {
        return `missing:${filePath}`;
      }
      return undefined;
    }
  }

  private async signDarwinShimRouting(env: NodeJS.ProcessEnv): Promise<string | undefined> {
    const routingPaths = [
      "/var/db/xcode_select_link",
      "/usr/share/xcode-select/xcode_dir_path",
      "/Applications/Xcode.app/Contents/Developer/usr/bin/git",
      "/Library/Developer/CommandLineTools/usr/bin/git",
    ];
    if (env.DEVELOPER_DIR && path.isAbsolute(env.DEVELOPER_DIR)) {
      routingPaths.push(path.join(env.DEVELOPER_DIR, "usr/bin/git"));
    }
    const entries = await Promise.all(
      routingPaths.map((filePath) => this.signOptionalRoutingPath(filePath)),
    );
    if (entries.some((entry) => entry === undefined)) return undefined;
    return `darwin-routing[${entries.join(",")}]`;
  }

  private async executableIdentitySignature(
    canonicalCwd: string,
    env: NodeJS.ProcessEnv,
    expectedResolved: string,
    viaDarwinShim: boolean,
  ): Promise<{ real: string; realStat: BigIntStats; signature: string } | undefined> {
    if (process.platform !== "darwin" && process.platform !== "linux") {
      return undefined;
    }
    if (!isTrustedDirectGitInstallPath(expectedResolved)) {
      return undefined;
    }
    const candidates = this.gitBinary.includes("/")
      ? [path.resolve(canonicalCwd, this.gitBinary)]
      : (env.PATH ?? "/usr/bin:/bin")
          .split(":")
          .filter((dir) => path.isAbsolute(dir))
          .map((dir) => path.join(dir, this.gitBinary));

    const parts: string[] = [];
    for (const candidate of candidates) {
      const matched = await this.signExecutablePathChain(candidate);
      if (matched) {
        if (process.platform === "darwin" && matched.real === "/usr/bin/git") {
          const darwinRouting = await this.signDarwinShimRouting(env);
          if (!darwinRouting) return undefined;
          parts.push(`darwin-shim:${matched.signature}`);
          parts.push(darwinRouting);
          if (viaDarwinShim) {
            const resolvedChain = await this.signExecutablePathChain(expectedResolved);
            if (!resolvedChain || resolvedChain.real !== expectedResolved) {
              return undefined;
            }
            parts.push(`resolved:${resolvedChain.signature}`);
            return {
              real: resolvedChain.real,
              realStat: resolvedChain.realStat,
              signature: parts.join(";"),
            };
          }
          continue;
        }
        if (viaDarwinShim || matched.real !== expectedResolved) {
          return undefined;
        }
        parts.push(matched.signature);
        return {
          real: matched.real,
          realStat: matched.realStat,
          signature: parts.join(";"),
        };
      }
      try {
        const lstat = await fs.lstat(candidate, { bigint: true });
        parts.push(
          `skip:${candidate}:${lstat.dev}:${lstat.ino}:${lstat.mode}:${lstat.mtimeNs}:${lstat.ctimeNs}`,
        );
      } catch (error) {
        if ((error as NodeJS.ErrnoException).code === "ENOENT") {
          parts.push(`missing:${candidate}`);
        } else {
          return undefined;
        }
      }
    }
    return undefined;
  }

  /**
   * Proves that the resolved native binary is the actual Git executable itself
   * (its own `<exec-path>/git` resolves to the exact same binary or inode) and
   * not a compiled wrapper or dynamic shim delegating to a separate Git binary.
   */
  private async verifyDirectGitExecPath(
    canonicalCwd: string,
    resolvedRealPath: string,
    resolvedRealStat: BigIntStats,
    signal?: AbortSignal,
  ): Promise<boolean> {
    let probe: GitCommandResult;
    try {
      probe = await this.run(canonicalCwd, ["--exec-path"], { signal });
    } catch (error) {
      if (signal?.aborted) throw error;
      return false;
    }
    const execPath = probe.stdout.replace(/\r?\n$/u, "");
    if (
      !execPath ||
      execPath.includes("\r") ||
      execPath.includes("\n") ||
      execPath.includes("\u0000") ||
      !path.isAbsolute(execPath)
    ) {
      return false;
    }
    try {
      const execPathReal = await fs.realpath(execPath);
      const installPrefix = path.dirname(path.dirname(resolvedRealPath));
      if (
        execPathReal !== installPrefix &&
        !execPathReal.startsWith(`${installPrefix}${path.sep}`)
      ) {
        return false;
      }
      const execGitReal = await fs.realpath(path.join(execPathReal, "git"));
      const execGitStat = await fs.stat(execGitReal, { bigint: true });
      if (!execGitStat.isFile()) return false;
      if (process.platform === "linux") {
        const [execDirTrusted, execGitTrusted] = await Promise.all([
          isRootOwnedNonWritableChain(execPathReal),
          isRootOwnedNonWritableChain(execGitReal),
        ]);
        if (!execDirTrusted || !execGitTrusted) return false;
      }
      if (
        execGitReal === resolvedRealPath ||
        (execGitStat.dev === resolvedRealStat.dev && execGitStat.ino === resolvedRealStat.ino)
      ) {
        return true;
      }
      // Stock Debian/Ubuntu installs `/usr/lib/git-core/git` as a distinct-inode
      // byte-identical copy of `/usr/bin/git`. Verify identical size and SHA-256.
      if (execGitStat.size !== resolvedRealStat.size) return false;
      const [resolvedHash, execGitHash] = await Promise.all([
        sha256BoundedNoFollowFile(resolvedRealPath, MAX_DIRECT_GIT_BINARY_HASH_BYTES),
        sha256BoundedNoFollowFile(execGitReal, MAX_DIRECT_GIT_BINARY_HASH_BYTES),
      ]);
      return Boolean(resolvedHash && resolvedHash === execGitHash);
    } catch {
      return false;
    }
  }

  /**
   * Identify the exact system Git config path(s) used by `this.gitBinary`
   * instead of guessing hardcoded platform defaults. Reprobes on every fresh
   * proof construction so an updated Git binary never republishes a stale
   * system-config origin. Returns `undefined` when the system config origin
   * cannot be proven (for example, an existing empty system config file or an
   * unrecognized error) so pure-FS admission fails closed and falls back to
   * Git discovery.
   */
  private async resolveSystemConfigPaths(
    canonicalCwd: string,
    env: NodeJS.ProcessEnv,
    signal?: AbortSignal,
  ): Promise<readonly string[] | undefined> {
    if (env.GIT_CONFIG_NOSYSTEM !== undefined) {
      const normalized = env.GIT_CONFIG_NOSYSTEM.trim().toLowerCase();
      if (
        normalized === "1" ||
        normalized === "true" ||
        normalized === "yes" ||
        normalized === "on"
      ) {
        return [];
      }
      if (
        normalized !== "" &&
        normalized !== "0" &&
        normalized !== "false" &&
        normalized !== "no" &&
        normalized !== "off"
      ) {
        return undefined;
      }
    }
    if (env.GIT_CONFIG_SYSTEM !== undefined) {
      if (!env.GIT_CONFIG_SYSTEM || env.GIT_CONFIG_SYSTEM === "/dev/null") return [];
      return [path.resolve(canonicalCwd, env.GIT_CONFIG_SYSTEM)];
    }
    let probe: Awaited<ReturnType<GitService["run"]>>;
    try {
      probe = await this.run(
        canonicalCwd,
        ["config", "--system", "--list", "--show-origin", "-z"],
        { allowExitCodes: [128], signal },
      );
    } catch (error) {
      if (signal?.aborted) throw error;
      return undefined;
    }
    if (probe.exitCode === 0) {
      if (!probe.stdout) {
        // An existing empty/comment-only system config emits no origin record;
        // fail closed because its path cannot be proven from `--list`.
        return undefined;
      }
      const tokens = probe.stdout.split("\0");
      if (tokens.length < 3 || tokens[tokens.length - 1] !== "" || (tokens.length - 1) % 2 !== 0) {
        return undefined;
      }
      const origins = new Set<string>();
      for (let i = 0; i + 1 < tokens.length - 1; i += 2) {
        const origin = tokens[i];
        if (!origin.startsWith("file:")) {
          return undefined;
        }
        const filePath = origin.slice(5);
        if (!filePath) {
          return undefined;
        }
        origins.add(filePath);
      }
      if (origins.size === 0) {
        return undefined;
      }
      return [...origins].map((filePath) => path.resolve(canonicalCwd, filePath));
    }
    if (probe.exitCode === 128) {
      const missingMatch = probe.stderr.match(
        /unable to read config file '(.+)': No such file or directory/u,
      );
      if (missingMatch?.[1]) {
        return [path.resolve(canonicalCwd, missingMatch[1])];
      }
    }
    return undefined;
  }

  private admissionConfigPaths(
    canonicalCwd: string,
    env: NodeJS.ProcessEnv,
    identityPaths: readonly string[],
    repoConfigFiles: readonly string[],
    systemConfigPaths: readonly string[],
  ): { allPaths: string[]; configFiles: string[] } {
    const allPaths = new Set<string>(identityPaths);
    const configFiles = new Set<string>(repoConfigFiles);
    const addConfigFile = (filePath: string) => {
      allPaths.add(filePath);
      configFiles.add(filePath);
    };
    if (env.GIT_CONFIG_GLOBAL !== undefined) {
      if (env.GIT_CONFIG_GLOBAL && env.GIT_CONFIG_GLOBAL !== "/dev/null") {
        addConfigFile(path.resolve(canonicalCwd, env.GIT_CONFIG_GLOBAL));
      }
    } else {
      const home = env.HOME || os.homedir();
      if (home) {
        addConfigFile(path.join(home, ".gitconfig"));
        const xdg = env.XDG_CONFIG_HOME || path.join(home, ".config");
        addConfigFile(path.join(xdg, "git", "config"));
      }
    }
    for (const filePath of systemConfigPaths) {
      addConfigFile(filePath);
    }
    return { allPaths: [...allPaths], configFiles: [...configFiles] };
  }

  /**
   * Prove that the active Git executable is a directly-invoked native Git
   * binary (not a script, wrapper, or dynamic shim), that every Git config
   * file in scope (repo-local, global, system) is a plain bounded file without
   * `[include]` / `[includeIf]` directives, and return a signature across all
   * routing, executable, and config paths. Returns `undefined` when any
   * wrapper/shim, include directive, unknown system config origin, or
   * unreadable/symlinked config is present so pure-FS admission always fails
   * closed to Git discovery.
   */
  private async pureFsAdmissionProof(
    canonicalCwd: string,
    signal?: AbortSignal,
  ): Promise<VerifiedRepoIdentityProof | undefined> {
    const identity = await this.rootReadIdentity(canonicalCwd);
    if (!identity) return undefined;
    const env = gitEnvironment(false);
    if (env.GIT_EXEC_PATH || env.LD_PRELOAD || env.DYLD_INSERT_LIBRARIES) {
      return undefined;
    }
    const systemConfigKey = this.systemConfigEnvKey(env);
    let freshExecutable: string;
    let memoizedExecutable: string;
    try {
      [freshExecutable, memoizedExecutable] = await Promise.all([
        resolveGitExecutable(this.gitBinary, canonicalCwd, env, signal),
        resolveGitExecutableMemoized(this.gitBinary, canonicalCwd, env, signal),
      ]);
    } catch (error) {
      if (signal?.aborted) throw error;
      return undefined;
    }
    if (freshExecutable !== memoizedExecutable) return undefined;

    let viaDarwinShim = false;
    let execBefore = await this.executableIdentitySignature(
      canonicalCwd,
      env,
      freshExecutable,
      false,
    );
    if (!execBefore && process.platform === "darwin") {
      viaDarwinShim = true;
      execBefore = await this.executableIdentitySignature(canonicalCwd, env, freshExecutable, true);
    }
    if (!execBefore) return undefined;
    if (!(await isNativeExecutableBinary(execBefore.real))) {
      return undefined;
    }
    if (process.platform === "linux" && !(await isRootOwnedNonWritableChain(execBefore.real))) {
      return undefined;
    }

    const [binaryProven, directGitBinary, systemConfigPaths] = await Promise.all([
      process.platform === "darwin"
        ? verifyAppleSignedGitBinary(execBefore.real, signal)
        : Promise.resolve(true),
      this.verifyDirectGitExecPath(canonicalCwd, execBefore.real, execBefore.realStat, signal),
      this.resolveSystemConfigPaths(canonicalCwd, env, signal),
    ]);
    if (!binaryProven || !directGitBinary || !systemConfigPaths) return undefined;

    const { allPaths, configFiles } = this.admissionConfigPaths(
      canonicalCwd,
      env,
      identity.paths,
      identity.configFiles,
      systemConfigPaths,
    );
    const beforeSig = await this.repositorySignature(allPaths);
    if (!beforeSig) return undefined;
    for (const filePath of configFiles) {
      const read = await this.readBoundedNoFollowFile(filePath, 256 * 1024);
      if (!read.ok) {
        if (read.code === "ENOENT") continue;
        return undefined;
      }
      if (/^\uFEFF?\s*\[\s*include(?:if)?(?:\s|"|\])/im.test(read.text)) {
        return undefined;
      }
    }
    const [afterSig, execAfter] = await Promise.all([
      this.repositorySignature(allPaths),
      this.executableIdentitySignature(canonicalCwd, env, freshExecutable, viaDarwinShim),
    ]);
    if (
      !afterSig ||
      afterSig !== beforeSig ||
      !execAfter ||
      execAfter.signature !== execBefore.signature
    ) {
      return undefined;
    }
    return {
      commonDir: identity.commonDir,
      identityPaths: identity.paths,
      systemConfigKey,
      systemConfigPaths: [...systemConfigPaths],
      resolvedExecutable: execAfter.real,
      viaDarwinShim,
      execSignature: execAfter.signature,
      paths: allPaths,
      signature: afterSig,
    };
  }

  private async isVerifiedRepoIdentityCurrent(
    canonicalCwd: string,
    verified: VerifiedRepoIdentityProof,
  ): Promise<boolean> {
    const env = gitEnvironment(false);
    if (env.GIT_EXEC_PATH || env.LD_PRELOAD || env.DYLD_INSERT_LIBRARIES) {
      return false;
    }
    if (this.systemConfigEnvKey(env) !== verified.systemConfigKey) return false;
    const { allPaths } = this.admissionConfigPaths(
      canonicalCwd,
      env,
      verified.identityPaths,
      [],
      verified.systemConfigPaths,
    );
    if (
      allPaths.length !== verified.paths.length ||
      !allPaths.every((filePath, index) => filePath === verified.paths[index])
    ) {
      return false;
    }
    const [currentSig, currentExec] = await Promise.all([
      this.repositorySignature(verified.paths),
      this.executableIdentitySignature(
        canonicalCwd,
        env,
        verified.resolvedExecutable,
        verified.viaDarwinShim,
      ),
    ]);
    return (
      currentSig === verified.signature &&
      currentExec !== undefined &&
      currentExec.signature === verified.execSignature
    );
  }

  private async verifyAdmissionRepository(
    cwd: string,
    signal?: AbortSignal,
  ): Promise<GitRepository | null> {
    const canonicalCwd = await fs.realpath(cwd).catch(() => undefined);
    const beforeProof = canonicalCwd
      ? await this.pureFsAdmissionProof(canonicalCwd, signal)
      : undefined;
    const repo = await this.repository(cwd, signal);
    if (
      repo &&
      canonicalCwd &&
      beforeProof &&
      repo.cwd === canonicalCwd &&
      canonicalCwd === repo.topLevel &&
      beforeProof.commonDir === repo.commonDir &&
      (await this.isVerifiedRepoIdentityCurrent(canonicalCwd, beforeProof))
    ) {
      this.verifiedRepoIdentities.delete(canonicalCwd);
      this.verifiedRepoIdentities.set(canonicalCwd, beforeProof);
      trimBounded(this.verifiedRepoIdentities, this.cacheEntries);
    } else if (canonicalCwd) {
      this.verifiedRepoIdentities.delete(canonicalCwd);
    }
    return repo;
  }

  private async repository(cwd: string, signal?: AbortSignal): Promise<GitRepository | null> {
    if (signal?.aborted) {
      throw new GitServiceError("aborted", "Git operation was cancelled.");
    }
    let canonicalCwd: string;
    try {
      canonicalCwd = await fs.realpath(cwd);
    } catch {
      return null;
    }
    const probe = await this.run(
      canonicalCwd,
      ["rev-parse", "--is-inside-work-tree", "--show-toplevel", "--git-common-dir"],
      { allowExitCodes: [128], signal },
    );
    if (probe.exitCode !== 0) {
      this.verifiedRepoIdentities.delete(canonicalCwd);
      return null;
    }
    const raw = probe.stdout.replace(/\r?\n$/u, "");
    const lines = raw.split(/\r?\n/u);
    let topLevelPath: string;
    let commonPath: string;
    if (lines.length === 3) {
      if (lines[0].trim() !== "true") {
        this.verifiedRepoIdentities.delete(canonicalCwd);
        return null;
      }
      topLevelPath = lines[1];
      commonPath = lines[2];
    } else {
      // Fallback for unusual paths containing embedded newlines.
      const inside = await this.run(canonicalCwd, ["rev-parse", "--is-inside-work-tree"], {
        allowExitCodes: [128],
        signal,
      });
      if (inside.exitCode !== 0 || inside.stdout.trim() !== "true") {
        this.verifiedRepoIdentities.delete(canonicalCwd);
        return null;
      }
      const [topLevelResult, commonDirResult] = await Promise.all([
        this.run(canonicalCwd, ["rev-parse", "--show-toplevel"], { signal }),
        this.run(canonicalCwd, ["rev-parse", "--git-common-dir"], { signal }),
      ]);
      topLevelPath = topLevelResult.stdout.trimEnd();
      commonPath = commonDirResult.stdout.trimEnd();
    }
    if (signal?.aborted) {
      throw new GitServiceError("aborted", "Git operation was cancelled.");
    }
    const [topLevel, commonDir] = await Promise.all([
      fs.realpath(topLevelPath),
      fs.realpath(
        path.isAbsolute(commonPath) ? commonPath : path.resolve(canonicalCwd, commonPath),
      ),
    ]);
    return { cwd: canonicalCwd, topLevel, commonDir };
  }

  // Only display reads share work. Each caller owns cancellation independently;
  // the last departing caller cancels the subprocesses and prevents cache writes.
  private sharedRead<T>(
    key: string,
    signal: AbortSignal | undefined,
    operation: (signal: AbortSignal) => Promise<T>,
  ): Promise<T> {
    if (signal?.aborted)
      return Promise.reject(new GitServiceError("aborted", "Git operation was cancelled."));
    let flight = this.readFlights.get(key);
    if (!flight) {
      const controller = new AbortController();
      flight = {
        controller,
        consumers: 0,
        promise: Promise.resolve().then(() => operation(controller.signal)),
      };
      this.readFlights.set(key, flight);
      const owned = flight;
      const cleanup = () => {
        if (this.readFlights.get(key) === owned) this.readFlights.delete(key);
      };
      void flight.promise.then(cleanup, cleanup);
    }
    const owned = flight;
    owned.consumers++;
    return new Promise<T>((resolve, reject) => {
      let settled = false;
      const finish = (error: unknown, value?: T) => {
        if (settled) return;
        settled = true;
        signal?.removeEventListener("abort", abort);
        if (--owned.consumers === 0) {
          if (this.readFlights.get(key) === owned) this.readFlights.delete(key);
          owned.controller.abort();
        }
        if (error) reject(error);
        else resolve(value as T);
      };
      const abort = () => finish(new GitServiceError("aborted", "Git operation was cancelled."));
      signal?.addEventListener("abort", abort, { once: true });
      void owned.promise.then(
        (value) => finish(null, value as T),
        (error) => finish(error),
      );
    });
  }

  private async repositorySignature(paths: string[]): Promise<string | undefined> {
    try {
      const signatures = await Promise.all(
        paths.map(async (filePath) => {
          try {
            const stat = await fs.lstat(filePath, { bigint: true });
            // Directory contents change during ordinary Git operations; identity
            // is sufficient here. Pointer/config files also need content metadata.
            if (stat.isSymbolicLink()) throw new Error("Uncached symbolic metadata path");
            return stat.isDirectory()
              ? `${await fs.realpath(filePath)}:${stat.dev}:${stat.ino}:${stat.mode}`
              : `${stat.dev}:${stat.ino}:${stat.mode}:${stat.size}:${stat.mtimeNs}:${stat.ctimeNs}`;
          } catch (error) {
            if ((error as NodeJS.ErrnoException).code === "ENOENT") return "missing";
            throw error;
          }
        }),
      );
      return signatures.join("|");
    } catch {
      return undefined;
    }
  }

  private async rootReadIdentity(cwd: string): Promise<RootReadIdentity | undefined> {
    try {
      const marker = path.join(cwd, ".git");
      const basePaths = [cwd, marker];
      const baseSignature = await this.repositorySignature(basePaths);
      const markerStat = await fs.lstat(marker);
      const readPointer = async (filePath: string): Promise<string> => {
        const handle = await fs.open(
          filePath,
          fsConstants.O_RDONLY | fsConstants.O_NOFOLLOW | fsConstants.O_NONBLOCK,
        );
        try {
          const stat = await handle.stat();
          if (!stat.isFile() || stat.size > 4096) throw new Error("Unsupported Git pointer");
          const buffer = Buffer.alloc(4097);
          const { bytesRead } = await handle.read(buffer, 0, buffer.length, 0);
          if (bytesRead !== stat.size) throw new Error("Changed Git pointer");
          return buffer.subarray(0, bytesRead).toString("utf8");
        } finally {
          await handle.close();
        }
      };
      let gitDir = marker;
      if (markerStat.isFile()) {
        const pointer = await readPointer(marker);
        if (!pointer.startsWith("gitdir: ")) return undefined;
        gitDir = path.resolve(cwd, pointer.slice(8).trim());
      } else if (!markerStat.isDirectory()) return undefined;
      const commonPointer = path.join(gitDir, "commondir");
      const adminPaths = [gitDir, commonPointer];
      const adminSignature = await this.repositorySignature(adminPaths);
      let commonPath = gitDir;
      try {
        commonPath = path.resolve(gitDir, (await readPointer(commonPointer)).trim());
      } catch (error) {
        if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
      }
      const commonDir = await fs.realpath(commonPath);
      const configFiles = [
        path.join(gitDir, "config"),
        path.join(gitDir, "config.worktree"),
        path.join(commonDir, "config"),
      ];
      const paths = [...basePaths, ...adminPaths, commonPath, commonDir, ...configFiles];
      const signature = await this.repositorySignature(paths);
      // Pointer parsing must describe the same routing files as the proof.
      if (
        !signature ||
        !baseSignature ||
        !adminSignature ||
        baseSignature !== (await this.repositorySignature(basePaths)) ||
        adminSignature !== (await this.repositorySignature(adminPaths))
      )
        return undefined;
      return { paths, configFiles, signature, commonDir };
    } catch {
      return undefined;
    }
  }

  private async readRepository(
    cwd: string,
    signal: AbortSignal,
    share = true,
    precomputed?: { canonical: string; identity?: RootReadIdentity },
  ): Promise<GitRepository | null> {
    if (!share) return this.repository(cwd, signal);
    // Resolve aliases on every read, including after a workspace symlink swaps.
    let canonical: string;
    if (precomputed) {
      canonical = precomputed.canonical;
    } else {
      try {
        canonical = await fs.realpath(cwd);
      } catch {
        return null;
      }
    }
    const discovered = await this.sharedRead(`repository:${canonical}`, signal, async (owner) => {
      // Match the existing display TTL: included/global Git configuration can
      // affect discovery without touching the local config files below.
      const cached = this.getCached(this.repositoryCache, canonical);
      if (
        cached?.readIdentity &&
        (await this.repositorySignature(cached.readIdentity.paths)) ===
          cached.readIdentity.signature
      )
        return cached;
      this.repositoryCache.delete(canonical);
      this.infoCache.delete(canonical);
      this.branchCache.delete(canonical);
      for (let attempt = 0; attempt < 3; attempt++) {
        const identity =
          attempt === 0 && precomputed?.identity !== undefined
            ? precomputed.identity
            : await this.rootReadIdentity(canonical);
        let repo: GitRepository | null;
        try {
          repo = await this.repository(canonical, owner);
        } catch (error) {
          if (
            !owner.aborted &&
            identity &&
            (await this.repositorySignature(identity.paths)) !== identity.signature
          )
            continue;
          throw error;
        }
        if (identity && (await this.repositorySignature(identity.paths)) !== identity.signature)
          continue;
        // Nested/unusual layouts remain uncached. The filesystem proof only
        // qualifies reuse of Git's result; it never replaces Git discovery.
        if (
          repo &&
          identity &&
          repo.cwd === repo.topLevel &&
          repo.commonDir === identity.commonDir &&
          !owner.aborted
        ) {
          repo.readIdentity = identity;
          this.setCached(this.repositoryCache, canonical, repo.commonDir, repo);
        }
        return repo;
      }
      throw new GitServiceError(
        "stale_snapshot",
        "The repository changed during discovery. Refresh and try again.",
      );
    });
    // Unsupported discovery is only a hint; admit an independent current tuple.
    return discovered?.readIdentity ? discovered : this.repository(cwd, signal);
  }

  private async resolveRepositoryForRead(
    cwd: string,
    signal: AbortSignal,
  ): Promise<GitRepository | null> {
    const canonical = await fs.realpath(cwd).catch(() => undefined);
    const candidateIdentity = canonical ? await this.rootReadIdentity(canonical) : undefined;
    return this.readRepository(
      cwd,
      signal,
      Boolean(candidateIdentity),
      canonical ? { canonical, identity: candidateIdentity } : undefined,
    );
  }

  private async displayRead<T>(
    cwd: string,
    key: string,
    signal: AbortSignal | undefined,
    operation: (repo: GitRepository | null, signal: AbortSignal) => Promise<T>,
  ): Promise<T> {
    if (signal?.aborted) throw new GitServiceError("aborted", "Git operation was cancelled.");
    const callerSignal = signal ?? new AbortController().signal;
    // Discovery must confirm root identity before a query may join a flight.
    // Nested and indirect core.worktree layouts keep independent query owners.
    const admitted = await this.resolveRepositoryForRead(cwd, callerSignal);
    const read = async (owner: AbortSignal) => {
      let current = admitted;
      for (;;) {
        if (owner.aborted) throw new GitServiceError("aborted", "Git operation was cancelled.");
        const repo = current;
        let result: { value: T } | { error: unknown };
        try {
          result = {
            value: repo
              ? await this.stableRead(repo, () => operation(repo, owner), owner)
              : await operation(null, owner),
          };
        } catch (error) {
          result = { error };
        }
        if (owner.aborted) throw new GitServiceError("aborted", "Git operation was cancelled.");
        if (
          !repo?.readIdentity ||
          ((await fs.realpath(cwd).catch(() => undefined)) === repo.cwd &&
            (await this.repositorySignature(repo.readIdentity.paths)) ===
              repo.readIdentity.signature)
        ) {
          if ("error" in result) throw result.error;
          return result.value;
        }
        // A disappearing/replaced root can fail a subprocess as well as return
        // stale data. Retry either outcome only when its routing proof changed.
        this.invalidate(repo.commonDir);
        this.repositoryCache.delete(repo.cwd);
        current = await this.readRepository(cwd, owner);
      }
    };
    return admitted?.readIdentity
      ? this.sharedRead(
          JSON.stringify([key, path.resolve(cwd), admitted.readIdentity.signature]),
          signal,
          read,
        )
      : read(callerSignal);
  }

  private requireRepository(repo: GitRepository | null): GitRepository {
    if (!repo) throw new GitServiceError("not_repo", "This workspace is not a Git repository.");
    return repo;
  }

  private getCached<T>(
    cache: Map<string, CacheEntry<T>>,
    key: string,
    identity?: string,
  ): T | undefined {
    const entry = cache.get(key);
    if (!entry) return undefined;
    if (entry.expiresAt <= Date.now() || (identity !== undefined && entry.identity !== identity)) {
      cache.delete(key);
      return undefined;
    }
    cache.delete(key);
    cache.set(key, entry);
    return entry.value;
  }

  private setCached<T>(
    cache: Map<string, CacheEntry<T>>,
    key: string,
    commonDir: string,
    value: T,
    identity?: string,
  ): void {
    cache.set(key, {
      commonDir,
      identity,
      expiresAt: Date.now() + this.cacheTtlMs,
      value,
    });
    trimBounded(cache, this.cacheEntries);
  }

  private invalidate(commonDir: string): void {
    for (const [key, entry] of this.infoCache)
      if (entry.commonDir === commonDir) this.infoCache.delete(key);
    for (const [key, entry] of this.branchCache)
      if (entry.commonDir === commonDir) this.branchCache.delete(key);
  }

  private bumpEpoch(commonDir: string): void {
    const next = (this.mutationEpochs.get(commonDir) ?? 0) + 1;
    this.mutationEpochs.delete(commonDir);
    this.mutationEpochs.set(commonDir, next);
    trimBounded(this.mutationEpochs, this.cacheEntries, (key) => this.mutations.has(key));
  }

  private enqueueMutation<T>(commonDir: string, operation: () => Promise<T>): Promise<T> {
    this.bumpEpoch(commonDir);
    this.invalidate(commonDir);
    const previous = this.mutations.get(commonDir) ?? Promise.resolve();
    const result = previous.catch(() => undefined).then(operation);
    const tail = result.then(
      () => undefined,
      () => undefined,
    );
    this.mutations.set(commonDir, tail);
    void tail.finally(() => {
      if (this.mutations.get(commonDir) === tail) this.mutations.delete(commonDir);
      this.bumpEpoch(commonDir);
      this.invalidate(commonDir);
    });
    return result;
  }

  private async stableRead<T>(
    repo: GitRepository,
    operation: () => Promise<T>,
    signal?: AbortSignal,
  ): Promise<T> {
    for (;;) {
      if (signal?.aborted) {
        throw new GitServiceError("aborted", "Git operation was cancelled.");
      }
      const active = this.mutations.get(repo.commonDir);
      if (active) await waitUnlessAborted(active, signal);
      const epoch = this.mutationEpochs.get(repo.commonDir) ?? 0;
      const value = await operation();
      if (signal?.aborted) {
        throw new GitServiceError("aborted", "Git operation was cancelled.");
      }
      if (
        epoch === (this.mutationEpochs.get(repo.commonDir) ?? 0) &&
        !this.mutations.has(repo.commonDir)
      ) {
        return value;
      }
      // A read can finish after the mutation's final invalidation and populate
      // the cache with its pre-mutation snapshot. Drop that value before the
      // retry so both the caller and subsequent readers observe the new state.
      this.invalidate(repo.commonDir);
    }
  }

  private async readRemoteRefs(repo: GitRepository, signal?: AbortSignal): Promise<RemoteRefs> {
    const result = await this.run(
      repo.cwd,
      [
        "for-each-ref",
        "--sort=-committerdate",
        "--format=%(refname)%00%(symref)%00",
        "refs/remotes",
      ],
      { signal },
    );
    return parseRemoteRefs(result.stdout);
  }

  private async status(repo: GitRepository, signal?: AbortSignal): Promise<GitInfo> {
    const beforeHintSignature = await this.repoRemoteHintSignature(repo.commonDir);
    const cachedHint = beforeHintSignature ? this.repoRemoteHints.get(repo.commonDir) : undefined;
    if (cachedHint && cachedHint.configSignature === beforeHintSignature) {
      const raw = await this.run(
        repo.cwd,
        ["status", "--porcelain=v2", "--branch", "-z", "--untracked-files=normal"],
        { signal },
      );
      const parsed = parseGitStatus(raw.stdout);
      this.setRepositoryIdentity(repo, cachedHint.canonicalKey);
      return {
        isRepo: true,
        branch: parsed.branch,
        detached: parsed.detached,
        unborn: parsed.unborn,
        uncommitted: parsed.uncommitted,
        upstream: parsed.upstream,
        ahead: parsed.ahead,
        behind: parsed.behind,
        defaultBranch: cachedHint.defaultBranch,
        hasRemote: cachedHint.hasRemote,
        remoteState: parsed.upstream ? "local-ref" : undefined,
      };
    }
    const [raw, remotesResult, remoteRefs] = await Promise.all([
      this.run(
        repo.cwd,
        ["status", "--porcelain=v2", "--branch", "-z", "--untracked-files=normal"],
        { signal },
      ),
      this.run(repo.cwd, ["remote", "-v"], { signal }),
      this.readRemoteRefs(repo, signal),
    ]);
    const parsed = parseGitStatus(raw.stdout);
    const canonicalKey = this.rememberRepositoryIdentity(repo, remotesResult.stdout);
    const hasRemote = remotesResult.stdout.trim().length > 0;
    if (beforeHintSignature) {
      await this.rememberRepoRemoteHint(
        repo.commonDir,
        beforeHintSignature,
        hasRemote,
        remoteRefs.defaultBranch,
        canonicalKey,
        remotesResult.stdout,
      );
    }
    return {
      isRepo: true,
      branch: parsed.branch,
      detached: parsed.detached,
      unborn: parsed.unborn,
      uncommitted: parsed.uncommitted,
      upstream: parsed.upstream,
      ahead: parsed.ahead,
      behind: parsed.behind,
      defaultBranch: remoteRefs.defaultBranch,
      hasRemote,
      remoteState: parsed.upstream ? "local-ref" : undefined,
    };
  }

  private remoteHintConfigFiles(commonDir: string): {
    configFiles: string[];
    signaturePaths: string[];
    envKey: string;
  } {
    const env = gitEnvironment(false);
    const globalAndSystem = this.admissionConfigPaths(
      commonDir,
      env,
      [],
      [],
      env.GIT_CONFIG_SYSTEM && env.GIT_CONFIG_SYSTEM !== "/dev/null"
        ? [path.resolve(commonDir, env.GIT_CONFIG_SYSTEM)]
        : [],
    ).configFiles;
    const configFiles = [
      path.join(commonDir, "config"),
      path.join(commonDir, "config.worktree"),
      ...globalAndSystem,
    ];
    return {
      configFiles,
      signaturePaths: [...configFiles, path.join(commonDir, "packed-refs")],
      envKey: this.systemConfigEnvKey(env),
    };
  }

  private async repoRemoteHintSignature(commonDir: string): Promise<string | undefined> {
    const { signaturePaths, envKey } = this.remoteHintConfigFiles(commonDir);
    const [baseSignature, remotesPresent, refsRemotesSignature] = await Promise.all([
      this.repositorySignature(signaturePaths),
      (async () => {
        try {
          await fs.lstat(path.join(commonDir, "remotes"));
          return true;
        } catch (error) {
          return (error as NodeJS.ErrnoException).code !== "ENOENT";
        }
      })(),
      (async (): Promise<string | undefined> => {
        const refsRemotesDir = path.join(commonDir, "refs", "remotes");
        try {
          const dirStat = await fs.lstat(refsRemotesDir, { bigint: true });
          if (dirStat.isSymbolicLink() || !dirStat.isDirectory()) return undefined;
          const entries = await fs.readdir(refsRemotesDir, { withFileTypes: true });
          if (entries.length > 32) return undefined;
          entries.sort((left, right) =>
            left.name < right.name ? -1 : left.name > right.name ? 1 : 0,
          );
          const childSignatures = await Promise.all(
            entries.map(async (entry) => {
              if (entry.isSymbolicLink() || !entry.isDirectory()) return undefined;
              const childDir = path.join(refsRemotesDir, entry.name);
              const headPath = path.join(childDir, "HEAD");
              try {
                const headStat = await fs.lstat(headPath, { bigint: true });
                if (headStat.isSymbolicLink() || !headStat.isFile()) return undefined;
                return `${entry.name}:${reviewFileSignature(headStat)}`;
              } catch (error) {
                if ((error as NodeJS.ErrnoException).code === "ENOENT") {
                  return `${entry.name}:missing`;
                }
                return undefined;
              }
            }),
          );
          if (childSignatures.some((entry) => entry === undefined)) return undefined;
          return `${dirStat.dev}:${dirStat.ino}:${dirStat.mode}:${childSignatures.join(",")}`;
        } catch (error) {
          if ((error as NodeJS.ErrnoException).code === "ENOENT") return "missing";
          return undefined;
        }
      })(),
    ]);
    if (!baseSignature || remotesPresent || !refsRemotesSignature) return undefined;
    return `${baseSignature}#${envKey}#${refsRemotesSignature}`;
  }

  private async rememberRepoRemoteHint(
    commonDir: string,
    expectedSignature: string,
    hasRemote: boolean,
    defaultBranch: string | undefined,
    canonicalKey: string | undefined,
    remoteVerbose?: string,
  ): Promise<void> {
    if (remoteVerbose) {
      for (const line of remoteVerbose.split(/\r?\n/u)) {
        const remoteName = line.split(/\s/u, 1)[0];
        if (remoteName?.includes("/")) {
          this.repoRemoteHints.delete(commonDir);
          return;
        }
      }
    }
    const { configFiles } = this.remoteHintConfigFiles(commonDir);
    for (const filePath of configFiles) {
      const read = await this.readBoundedNoFollowFile(filePath, 256 * 1024);
      if (!read.ok) {
        if (read.code === "ENOENT") continue;
        this.repoRemoteHints.delete(commonDir);
        return;
      }
      if (/^\uFEFF?\s*\[\s*include(?:if)?(?:\s|"|\])/im.test(read.text)) {
        this.repoRemoteHints.delete(commonDir);
        return;
      }
    }
    const afterSignature = await this.repoRemoteHintSignature(commonDir);
    if (!afterSignature || afterSignature !== expectedSignature) return;
    this.repoRemoteHints.delete(commonDir);
    this.repoRemoteHints.set(commonDir, {
      configSignature: afterSignature,
      hasRemote,
      defaultBranch,
      canonicalKey,
    });
    trimBounded(this.repoRemoteHints, this.cacheEntries);
  }

  private async seedCreatedWorktreeDisplayCache(
    sourceRepo: GitRepository,
    created: GitCreatedWorktree,
    branch: string,
  ): Promise<void> {
    if (this.cacheTtlMs <= 0) return;
    // Only seed root-level checkouts matching `readRepository`'s own caching boundary.
    if (created.workspacePath !== created.path) return;
    try {
      // Wait for our own enqueueMutation `tail.finally` invalidation to settle,
      // then fence the seed against any concurrent mutation epoch.
      await Promise.resolve();
      if (this.mutations.has(sourceRepo.commonDir)) return;
      const epoch = this.mutationEpochs.get(sourceRepo.commonDir) ?? 0;
      const canonical = await fs.realpath(created.path);
      const identity = await this.rootReadIdentity(canonical);
      if (!identity || identity.commonDir !== sourceRepo.commonDir) return;
      if (
        this.mutations.has(sourceRepo.commonDir) ||
        (this.mutationEpochs.get(sourceRepo.commonDir) ?? 0) !== epoch
      ) {
        return;
      }
      const seededRepo: GitRepository = {
        cwd: canonical,
        topLevel: canonical,
        commonDir: sourceRepo.commonDir,
        readIdentity: identity,
      };
      this.setCached(this.repositoryCache, canonical, sourceRepo.commonDir, seededRepo);
      const sourceIdentity =
        this.repositoryIdentities.get(sourceRepo.topLevel) ??
        this.repositoryIdentities.get(sourceRepo.cwd);
      if (sourceIdentity) {
        this.repositoryIdentities.delete(canonical);
        this.repositoryIdentities.set(canonical, {
          topLevel: canonical,
          canonicalKey: sourceIdentity.canonicalKey,
        });
      }
      const hint = this.repoRemoteHints.get(sourceRepo.commonDir);
      if (hint) {
        const currentSignature = await this.repoRemoteHintSignature(sourceRepo.commonDir);
        if (
          currentSignature &&
          currentSignature === hint.configSignature &&
          !this.mutations.has(sourceRepo.commonDir) &&
          (this.mutationEpochs.get(sourceRepo.commonDir) ?? 0) === epoch
        ) {
          const info: GitInfo = {
            isRepo: true,
            branch,
            detached: false,
            unborn: false,
            uncommitted: 0,
            ahead: 0,
            behind: 0,
            defaultBranch: hint.defaultBranch,
            hasRemote: hint.hasRemote,
          };
          this.setCached(this.infoCache, canonical, sourceRepo.commonDir, info, identity.signature);
        }
      }
    } catch {
      // Display cache seeding is best-effort; a cold read will succeed normally.
    }
  }

  /**
   * Drop any pre-hook cached status/branch entries for `worktreePath` (for
   * example after a synchronous `WorktreeSetup` hook modifies the checkout).
   */
  async invalidateWorktreeDisplayCache(worktreePath: string): Promise<void> {
    const candidates = new Set<string>([worktreePath, path.resolve(worktreePath)]);
    const canonical = await fs.realpath(worktreePath).catch(() => undefined);
    if (canonical) candidates.add(canonical);
    for (const key of candidates) {
      this.infoCache.delete(key);
      this.branchCache.delete(key);
    }
  }

  private async repositoryInfo(repo: GitRepository, signal: AbortSignal): Promise<GitInfo> {
    const read = (owner: AbortSignal) =>
      this.stableRead(
        repo,
        async () => {
          const cached = repo.readIdentity
            ? this.getCached(this.infoCache, repo.cwd, repo.readIdentity.signature)
            : undefined;
          if (cached) return cached;
          const value = await this.status(repo, owner);
          if (owner.aborted) throw new GitServiceError("aborted", "Git operation was cancelled.");
          if (repo.readIdentity)
            this.setCached(
              this.infoCache,
              repo.cwd,
              repo.commonDir,
              value,
              repo.readIdentity.signature,
            );
          return value;
        },
        owner,
      );
    // Raw status work has its own key. Every display owner must still perform
    // its own routing validation after receiving a shared result.
    return repo.readIdentity
      ? this.sharedRead(
          JSON.stringify(["repository-info", repo.cwd, repo.readIdentity.signature]),
          signal,
          read,
        )
      : read(signal);
  }

  private setRepositoryIdentity(repo: GitRepository, canonicalKey: string | undefined): void {
    this.repositoryIdentities.delete(repo.cwd);
    if (!canonicalKey) return;
    this.repositoryIdentities.set(repo.cwd, { topLevel: repo.topLevel, canonicalKey });
    trimBounded(this.repositoryIdentities, MAX_REPOSITORY_IDENTITIES);
  }

  private rememberRepositoryIdentity(
    repo: GitRepository,
    remoteVerbose: string,
  ): string | undefined {
    const remote = primaryRemoteUrl(remoteVerbose);
    const canonicalKey = remote === undefined ? undefined : canonicalRepositoryKey(remote);
    this.setRepositoryIdentity(repo, canonicalKey);
    return canonicalKey;
  }

  /**
   * Repository identity for a folder whose status was read earlier. Never runs
   * Git and never walks the filesystem: an unread folder has no identity yet.
   */
  cachedRepositoryIdentity(folderPath: string): RepositoryIdentity | undefined {
    const entry = this.repositoryIdentities.get(folderPath);
    if (!entry) return undefined;
    const relativePath = repositoryRelativePath(entry.topLevel, folderPath);
    return relativePath === undefined
      ? undefined
      : { canonicalKey: entry.canonicalKey, relativePath };
  }

  async info(cwd: string, signal?: AbortSignal): Promise<GitInfo> {
    return this.displayRead(cwd, "info", signal, (repo, owner) =>
      repo ? this.repositoryInfo(repo, owner) : Promise.resolve({ isRepo: false }),
    );
  }

  /**
   * The status of a workspace folder together with the repository root it
   * belongs to, so callers can share one read between folders of the same
   * repository. Unlike `info`, it reports `isRepo: false` only for a folder Git
   * says is outside any repository and that has no `.git` entry at or above
   * it; a missing folder, an unreadable or corrupt repository, or any other
   * failure throws instead.
   */
  async workspaceSummary(
    cwd: string,
    signal?: AbortSignal,
  ): Promise<{ root: string; info: GitInfo }> {
    if (signal?.aborted) throw new GitServiceError("aborted", "Git operation was cancelled.");
    const canonical = await fs.realpath(cwd);
    const result = await this.displayRead(
      canonical,
      "workspaceSummary",
      signal,
      async (repo, owner) => {
        if (!repo) return null;
        return { root: repo.topLevel, info: await this.repositoryInfo(repo, owner) };
      },
    );
    if (result) {
      if (!result.info.isRepo) {
        throw new GitServiceError("command_failed", "Git could not read this folder.");
      }
      return result;
    }
    const probe = await this.run(canonical, ["rev-parse", "--show-toplevel"], {
      allowExitCodes: [128],
      signal,
    });
    if (probe.exitCode === 0) {
      const root = probe.stdout.replace(/\r?\n$/u, "");
      if (!root) throw new GitServiceError("command_failed", "Git could not read this folder.");
      const info = await this.info(canonical, signal);
      if (!info.isRepo) {
        throw new GitServiceError("command_failed", "Git could not read this folder.");
      }
      return { root, info };
    }
    if (/not a git repository/iu.test(probe.stderr) && !(await hasGitEntryAtOrAbove(canonical))) {
      return { root: canonical, info: { isRepo: false } };
    }
    throw new GitServiceError("command_failed", "Git could not read this folder.");
  }

  async branches(cwd: string, signal?: AbortSignal): Promise<GitBranches> {
    return this.displayRead(cwd, "branches", signal, async (repo, signal) => {
      if (!repo)
        return {
          isRepo: false,
          branches: [],
          remoteBranches: [],
          uncommitted: 0,
        };
      return this.stableRead(
        repo,
        async () => {
          const cached = repo.readIdentity
            ? this.getCached(this.branchCache, repo.cwd, repo.readIdentity.signature)
            : undefined;
          if (cached) return cached;
          const [info, refsResult] = await Promise.all([
            // Reuse admission and share raw status; outer reads each validate
            // routing after completion, including when the display TTL is zero.
            this.repositoryInfo(repo, signal),
            this.run(
              repo.cwd,
              [
                "for-each-ref",
                "--sort=-committerdate",
                "--format=%(refname)%00%(symref)%00",
                "refs/heads",
                "refs/remotes",
              ],
              { signal },
            ),
          ]);
          const { localBranches: local, remoteRefs } = parseCombinedBranchAndRemoteRefs(
            refsResult.stdout,
          );
          if (info.unborn && info.branch && !local.includes(info.branch))
            local.unshift(info.branch);
          const value: GitBranches = {
            ...info,
            current: info.branch,
            branches: local,
            remoteBranches: remoteRefs.branches,
            uncommitted: info.uncommitted ?? 0,
          };
          if (signal.aborted) throw new GitServiceError("aborted", "Git operation was cancelled.");
          if (repo.readIdentity)
            this.setCached(
              this.branchCache,
              repo.cwd,
              repo.commonDir,
              value,
              repo.readIdentity.signature,
            );
          return value;
        },
        signal,
      );
    });
  }

  private async reviewSnapshot(
    repo: GitRepository,
    rawStatus: string,
    files: GitReviewFile[],
    coreFileMode: boolean,
    signal?: AbortSignal,
  ): Promise<ReviewSnapshot> {
    const symlinkStats = new Map<string, { signature: string; additions: number }>();
    const hash = createHash("sha256");
    hash.update("aiden-git-review-v1\u0000");
    hash.update(rawStatus);
    hash.update(`\u0000core.fileMode:${coreFileMode}\u0000`);
    let totalBytes = Buffer.byteLength(rawStatus);
    const SNAPSHOT_BATCH_CONCURRENCY = 16;
    type PreparedEntry =
      | { kind: "missing"; file: GitReviewFile }
      | { kind: "abort"; file: GitReviewFile; mode?: number }
      | {
          kind: "symlink";
          file: GitReviewFile;
          lexicalPath: string;
          mode: number;
          stats: BigIntStats;
        }
      | {
          kind: "file";
          file: GitReviewFile;
          lexicalPath: string;
          mode: number;
          size: number;
          signature: string;
          cacheKey: string;
          digest?: string;
        };

    for (let start = 0; start < files.length; start += SNAPSHOT_BATCH_CONCURRENCY) {
      if (signal?.aborted) throw new GitServiceError("aborted", "Git operation was cancelled.");
      const batch = files.slice(start, start + SNAPSHOT_BATCH_CONCURRENCY);
      const prepared = await Promise.all(
        batch.map(async (file): Promise<PreparedEntry> => {
          const lexicalPath = lexicalWorkspacePath(repo.cwd, file.path);
          try {
            const stats = await fs.lstat(lexicalPath, { bigint: true });
            const mode = Number(stats.mode);
            if (stats.isSymbolicLink()) {
              return { kind: "symlink", file, lexicalPath, mode, stats };
            }
            if (!stats.isFile()) return { kind: "abort", file, mode };
            if (stats.size > BigInt(this.snapshotMaxBytes)) {
              return { kind: "abort", file, mode };
            }
            const size = Number(stats.size);
            const cacheKey = `${repo.cwd}\u0000${file.path}`;
            const signature = reviewFileSignature(stats);
            const cached = this.snapshotFileCache.get(cacheKey);
            const digest = cached?.signature === signature ? cached.digest : undefined;
            return { kind: "file", file, lexicalPath, mode, size, signature, cacheKey, digest };
          } catch (error) {
            if ((error as NodeJS.ErrnoException).code === "ENOENT") {
              return { kind: "missing", file };
            }
            return { kind: "abort", file };
          }
        }),
      );

      let simulatedTotalBytes = totalBytes;
      let stoppedAt = prepared.length;
      const toReadIndices: number[] = [];
      const symlinkIndices: number[] = [];
      for (let index = 0; index < prepared.length; index += 1) {
        const entry = prepared[index]!;
        if (entry.kind === "abort") {
          stoppedAt = index;
          break;
        }
        if (entry.kind === "missing") continue;
        if (entry.kind === "symlink") {
          if (BigInt(simulatedTotalBytes) + entry.stats.size > BigInt(this.snapshotMaxBytes)) {
            stoppedAt = index;
            break;
          }
          simulatedTotalBytes += Number(entry.stats.size);
          symlinkIndices.push(index);
          continue;
        }
        if (simulatedTotalBytes + entry.size > this.snapshotMaxBytes) {
          stoppedAt = index;
          break;
        }
        simulatedTotalBytes += entry.size;
        if (entry.digest === undefined) toReadIndices.push(index);
      }

      const symlinkResults = new Map<
        number,
        { ok: true; target: string; verifiedSignature?: string } | { ok: false }
      >();
      const fileReadResults = new Map<
        number,
        { ok: true; digest: string; byteLength: number } | { ok: false }
      >();

      await Promise.all([
        ...symlinkIndices.map(async (index) => {
          const entry = prepared[index]!;
          if (entry.kind !== "symlink") return;
          try {
            const target = await fs.readlink(entry.lexicalPath);
            const signature = reviewFileSignature(entry.stats);
            let verifiedSignature: string | undefined;
            if (
              Buffer.byteLength(target) === Number(entry.stats.size) &&
              reviewFileSignature(await fs.lstat(entry.lexicalPath, { bigint: true })) === signature
            ) {
              verifiedSignature = signature;
            }
            symlinkResults.set(index, { ok: true, target, verifiedSignature });
          } catch {
            symlinkResults.set(index, { ok: false });
          }
        }),
        ...toReadIndices.map(async (index) => {
          const entry = prepared[index]!;
          if (entry.kind !== "file") return;
          try {
            const contents = await fs.readFile(entry.lexicalPath);
            if (contents.byteLength !== entry.size) {
              fileReadResults.set(index, { ok: false });
              return;
            }
            const digest = createHash("sha256").update(contents).digest("hex");
            fileReadResults.set(index, { ok: true, digest, byteLength: contents.byteLength });
          } catch {
            fileReadResults.set(index, { ok: false });
          }
        }),
      ]);

      for (let index = 0; index < prepared.length; index += 1) {
        if (signal?.aborted) throw new GitServiceError("aborted", "Git operation was cancelled.");
        const entry = prepared[index]!;
        hash.update("\u0000path\u0000");
        hash.update(entry.file.path);
        if (entry.kind === "abort") {
          if (entry.mode !== undefined) {
            hash.update(`\u0000mode:${entry.mode.toString(8)}\u0000`);
          }
          return { complete: false, symlinkStats };
        }
        if (entry.kind === "missing") {
          hash.update("missing\u0000");
          continue;
        }
        hash.update(`\u0000mode:${entry.mode.toString(8)}\u0000`);
        if (entry.kind === "symlink") {
          if (index >= stoppedAt) return { complete: false, symlinkStats };
          const symlinkOutcome = symlinkResults.get(index);
          if (!symlinkOutcome || !symlinkOutcome.ok) return { complete: false, symlinkStats };
          if (symlinkOutcome.verifiedSignature) {
            symlinkStats.set(entry.file.path, {
              signature: symlinkOutcome.verifiedSignature,
              additions: countTextLines(symlinkOutcome.target),
            });
          }
          totalBytes += Buffer.byteLength(symlinkOutcome.target);
          if (totalBytes > this.snapshotMaxBytes) return { complete: false, symlinkStats };
          hash.update("symlink\u0000");
          hash.update(symlinkOutcome.target);
          continue;
        }
        if (index >= stoppedAt || totalBytes + entry.size > this.snapshotMaxBytes) {
          return { complete: false, symlinkStats };
        }
        totalBytes += entry.size;
        let digest = entry.digest;
        if (!digest) {
          const readOutcome = fileReadResults.get(index);
          if (!readOutcome || !readOutcome.ok) return { complete: false, symlinkStats };
          digest = readOutcome.digest;
          this.snapshotFileCache.delete(entry.cacheKey);
          this.snapshotFileCache.set(entry.cacheKey, { digest, signature: entry.signature });
          trimBounded(this.snapshotFileCache, SNAPSHOT_CACHE_ENTRIES);
        }
        hash.update("file\u0000");
        hash.update(digest);
      }
    }
    return { complete: true, value: hash.digest("hex"), symlinkStats };
  }

  private async coreFileMode(repo: GitRepository, signal?: AbortSignal): Promise<boolean> {
    const result = await this.run(repo.cwd, ["config", "--bool", "--get", "core.fileMode"], {
      allowExitCodes: [1],
      signal,
    });
    return result.exitCode !== 0 || result.stdout.trim() !== "false";
  }

  private async reviewSnapshotOnly(
    repo: GitRepository,
    signal?: AbortSignal,
  ): Promise<{
    snapshot: ReviewSnapshot;
    files: GitReviewFile[];
    hasHead: boolean;
    coreFileMode: boolean;
  }> {
    const [statusResult, coreFileMode] = await Promise.all([
      this.run(
        repo.cwd,
        [
          "-c",
          "status.relativePaths=true",
          "status",
          "--porcelain=v2",
          "--branch",
          "-z",
          "--untracked-files=all",
          "--",
          ".",
        ],
        { signal },
      ),
      this.coreFileMode(repo, signal),
    ]);
    const statusDetails = parseStatusDetails(statusResult.stdout);
    const hasHead =
      !statusDetails.status.unborn &&
      statusDetails.headOid !== undefined &&
      statusDetails.headOid !== "(initial)";
    const files = parseGitReviewStatus(statusResult.stdout).map((file) => ({
      ...file,
      path: workspaceRelativeStatusPath(repo, file.path),
      ...(file.previousPath
        ? { previousPath: workspaceRelativeStatusPath(repo, file.previousPath) }
        : {}),
    }));
    const snapshot = await this.reviewSnapshot(
      repo,
      statusResult.stdout,
      files,
      coreFileMode,
      signal,
    );
    return { snapshot, files, hasHead, coreFileMode };
  }

  private async inspectReview(repo: GitRepository, signal?: AbortSignal): Promise<GitReview> {
    const [statusResult, coreFileMode] = await Promise.all([
      this.run(
        repo.cwd,
        [
          "-c",
          "status.relativePaths=true",
          "status",
          "--porcelain=v2",
          "--branch",
          "-z",
          "--untracked-files=all",
          "--",
          ".",
        ],
        { signal },
      ),
      this.coreFileMode(repo, signal),
    ]);
    const statusDetails = parseStatusDetails(statusResult.stdout);
    const parsedStatus = statusDetails.status;
    const hasHead =
      !parsedStatus.unborn &&
      statusDetails.headOid !== undefined &&
      statusDetails.headOid !== "(initial)";
    const files = parseGitReviewStatus(statusResult.stdout).map((file) => ({
      ...file,
      path: workspaceRelativeStatusPath(repo, file.path),
      ...(file.previousPath
        ? { previousPath: workspaceRelativeStatusPath(repo, file.previousPath) }
        : {}),
    }));
    const stagedFiles = files.filter((file) => file.staged).length;
    const unstagedFiles = files.filter((file) => file.unstaged).length;
    const conflictedFiles = files.filter((file) => file.status === "conflicted").length;
    const repositoryRoot = path.resolve(repo.cwd) === path.resolve(repo.topLevel);
    const needsCommitChecks =
      repositoryRoot &&
      !parsedStatus.detached &&
      conflictedFiles === 0 &&
      files.length > 0 &&
      Boolean(parsedStatus.branch);

    const [numstat, commitBlocker, authorIdent, snapshot] = await Promise.all([
      hasHead && files.length > 0
        ? this.run(
            repo.cwd,
            [
              "diff",
              "--no-ext-diff",
              "--no-textconv",
              "--numstat",
              "-z",
              "--relative",
              "HEAD",
              "--",
              ".",
            ],
            { signal },
          )
        : Promise.resolve(null),
      needsCommitChecks ? this.commitStateBlocker(repo, signal) : Promise.resolve(undefined),
      needsCommitChecks
        ? this.run(repo.cwd, ["var", "GIT_AUTHOR_IDENT"], {
            allowExitCodes: [1, 128],
            signal,
          })
        : Promise.resolve(null),
      (async (): Promise<ReviewSnapshot> => {
        // Serial single-pass fallback bounds active descriptors/buffers
        // independently of file count and seeds snapshotFileCache for regular
        // cold untracked files so reviewSnapshot avoids re-reading them.
        let remainingStatsBytes = this.reviewStatsMaxBytes;
        for (const file of files) {
          if (signal?.aborted) {
            throw new GitServiceError("aborted", "Git operation was cancelled.");
          }
          // With no HEAD, report the working copy rather than an older staged blob.
          if (hasHead && file.status !== "untracked") continue;
          let handle: fs.FileHandle | undefined;
          try {
            const lexicalPath = lexicalWorkspacePath(repo.cwd, file.path);
            const lexicalStats = await fs.lstat(lexicalPath, { bigint: true });
            if (lexicalStats.isSymbolicLink()) {
              // Symlink target counts reuse reviewSnapshot output in Phase C.
              continue;
            }
            const canonicalPath = await fs.realpath(lexicalPath);
            const relative = path.relative(repo.cwd, canonicalPath);
            if (
              relative === ".." ||
              relative.startsWith(`..${path.sep}`) ||
              path.isAbsolute(relative)
            )
              continue;
            if (!lexicalStats.isFile() || lexicalStats.size > BigInt(this.maxBufferBytes)) continue;
            const before = reviewFileSignature(lexicalStats);
            const cacheKey = `${repo.cwd}\u0000${file.path}`;
            const cached = this.reviewStatsCache.get(cacheKey);
            const capacity = Number(lexicalStats.size) + 1;
            if (cached?.signature !== before && capacity > remainingStatsBytes) continue;
            handle = await fs.open(
              canonicalPath,
              fsConstants.O_RDONLY | fsConstants.O_NOFOLLOW | fsConstants.O_NONBLOCK,
            );
            if (reviewFileSignature(await handle.stat({ bigint: true })) !== before) continue;
            if (cached?.signature === before) {
              if (reviewFileSignature(await fs.lstat(lexicalPath, { bigint: true })) !== before) {
                continue;
              }
              file.additions = cached.additions;
              file.deletions = cached.deletions;
              file.binary = cached.binary;
              continue;
            }
            // Reserve the EOF probe as well; post-stat growth never expands a read.
            remainingStatsBytes -= capacity;
            const buffer = Buffer.allocUnsafe(capacity);
            let length = 0;
            while (length < capacity) {
              if (signal?.aborted) {
                throw new GitServiceError("aborted", "Git operation was cancelled.");
              }
              const { bytesRead } = await handle.read(
                buffer,
                length,
                Math.min(64 * 1024, capacity - length),
                length,
              );
              if (!bytesRead) break;
              length += bytesRead;
            }
            if (signal?.aborted) {
              throw new GitServiceError("aborted", "Git operation was cancelled.");
            }
            if (
              length !== Number(lexicalStats.size) ||
              reviewFileSignature(await handle.stat({ bigint: true })) !== before ||
              reviewFileSignature(await fs.lstat(lexicalPath, { bigint: true })) !== before
            )
              continue;
            const contents = buffer.subarray(0, length);
            const binary = contents.subarray(0, 8_192).includes(0);
            const additions = binary ? undefined : countTextLines(contents.toString("utf8"));
            file.binary = binary;
            file.additions = additions;
            file.deletions = binary ? undefined : 0;
            this.reviewStatsCache.delete(cacheKey);
            this.reviewStatsCache.set(cacheKey, {
              signature: before,
              additions,
              deletions: file.deletions,
              binary,
            });
            trimBounded(this.reviewStatsCache, SNAPSHOT_CACHE_ENTRIES);
            if (length <= this.snapshotMaxBytes) {
              const digest = createHash("sha256").update(contents).digest("hex");
              this.snapshotFileCache.delete(cacheKey);
              this.snapshotFileCache.set(cacheKey, { digest, signature: before });
              trimBounded(this.snapshotFileCache, SNAPSHOT_CACHE_ENTRIES);
            }
          } catch (error) {
            if (signal?.aborted || (error instanceof GitServiceError && error.code === "aborted")) {
              throw new GitServiceError("aborted", "Git operation was cancelled.");
            }
            // Changed, unsupported or over-budget files retain unavailable counts.
          } finally {
            await handle?.close();
          }
        }
        const computedSnapshot = await this.reviewSnapshot(
          repo,
          statusResult.stdout,
          files,
          coreFileMode,
          signal,
        );
        for (const file of files) {
          if (signal?.aborted) {
            throw new GitServiceError("aborted", "Git operation was cancelled.");
          }
          if (hasHead && file.status !== "untracked") continue;
          const captured = computedSnapshot.symlinkStats?.get(file.path);
          if (!captured) continue;
          try {
            const lexicalPath = lexicalWorkspacePath(repo.cwd, file.path);
            const lexicalStats = await fs.lstat(lexicalPath, { bigint: true });
            if (!lexicalStats.isSymbolicLink()) continue;
            if (
              captured.signature === reviewFileSignature(lexicalStats) &&
              reviewFileSignature(await fs.lstat(lexicalPath, { bigint: true })) ===
                captured.signature
            ) {
              file.additions = captured.additions;
              file.deletions = 0;
              file.binary = false;
            }
          } catch {
            // Changed symlinks retain unavailable counts.
          }
        }
        return computedSnapshot;
      })(),
    ]);

    const stats = new Map(
      parseGitNumstat(numstat?.stdout ?? "").map((entry) => [entry.path, entry] as const),
    );
    for (const file of files) {
      const stat = stats.get(file.path);
      if (!stat) continue;
      file.additions = stat.additions;
      file.deletions = stat.deletions;
      file.binary = stat.binary;
    }

    const summary = reviewSummary(files, {
      stagedFiles,
      unstagedFiles,
      conflictedFiles,
    });
    let reason: string | undefined;
    if (!repositoryRoot) {
      reason = "Commit from Aiden is available only when the workspace is the repository root.";
    } else if (parsedStatus.detached) {
      reason = "Switch to a local branch before committing from Aiden.";
    } else if (summary.conflictedFiles > 0) {
      reason = "Resolve conflicted files before committing.";
    } else if (summary.fileCount === 0) {
      reason = "The working tree is clean.";
    } else if (!snapshot.complete || !snapshot.value) {
      reason =
        "These changes are too large or contain an unsupported path for a safe Aiden commit.";
    } else if (!parsedStatus.branch) {
      reason = "Aiden could not determine the current branch.";
    } else {
      reason = commitBlocker;
      if (!reason && authorIdent && authorIdent.exitCode !== 0) {
        reason = "Configure Git user.name and user.email before committing.";
      }
    }
    return {
      isRepo: true,
      branch: parsedStatus.branch,
      files,
      summary,
      commit: {
        allowed: !reason,
        reason,
        snapshot: snapshot.value,
        snapshotComplete: snapshot.complete,
        repositoryRoot,
      },
    };
  }

  async review(cwd: string, signal?: AbortSignal): Promise<GitReview> {
    return this.displayRead(cwd, "review", signal, async (repo, signal) => {
      if (!repo) {
        return {
          isRepo: false,
          files: [],
          summary: {
            fileCount: 0,
            additions: 0,
            deletions: 0,
            unavailableStats: 0,
            stagedFiles: 0,
            unstagedFiles: 0,
            conflictedFiles: 0,
          },
          commit: {
            allowed: false,
            reason: "This workspace is not a Git repository.",
            snapshotComplete: false,
            repositoryRoot: false,
          },
        };
      }
      return this.stableRead(repo, () => this.inspectReview(repo, signal), signal);
    });
  }

  private async currentFilePatch(
    repo: GitRepository,
    relativePath: string,
    signal?: AbortSignal,
    knownCoreFileMode?: boolean,
  ): Promise<GitFileDiff> {
    const lexicalPath = lexicalWorkspacePath(repo.cwd, relativePath);
    const lexicalStats = await fs.lstat(lexicalPath);
    const symbolic = lexicalStats.isSymbolicLink();
    const executable = !symbolic && (lexicalStats.mode & 0o111) !== 0;
    const coreFileMode =
      knownCoreFileMode !== undefined ? knownCoreFileMode : await this.coreFileMode(repo, signal);
    const gitMode = symbolic ? "120000" : executable && coreFileMode ? "100755" : "100644";
    let buffer: Buffer;
    if (symbolic) {
      buffer = Buffer.from(await fs.readlink(lexicalPath), "utf8");
    } else {
      const canonicalPath = await fs.realpath(lexicalPath);
      const relative = path.relative(repo.cwd, canonicalPath);
      if (relative === ".." || relative.startsWith(`..${path.sep}`) || path.isAbsolute(relative)) {
        throw new GitServiceError(
          "command_failed",
          "The changed file resolves outside the workspace.",
        );
      }
      const stats = await fs.stat(canonicalPath);
      if (!stats.isFile())
        throw new GitServiceError("command_failed", "The changed path is not a file.");
      buffer = await fs.readFile(canonicalPath);
    }
    if (signal?.aborted) throw new GitServiceError("aborted", "Git operation was cancelled.");
    const limited = buffer.subarray(0, this.maxBufferBytes);
    const fromPath = gitDiffHeaderPath("a", relativePath);
    const toPath = gitDiffHeaderPath("b", relativePath);
    const binary = !symbolic && limited.subarray(0, 8_192).includes(0);
    if (binary) {
      return {
        path: relativePath,
        patch: `diff --git ${fromPath} ${toPath}\nnew file mode ${gitMode}\nBinary file ${toPath} is not shown.\n`,
        binary: true,
        truncated: buffer.byteLength > limited.byteLength,
      };
    }
    const text = limited.toString("utf8");
    const lines = text.split("\n");
    if (lines[lines.length - 1] === "") lines.pop();
    const patch = [
      `diff --git ${fromPath} ${toPath}`,
      `new file mode ${gitMode}`,
      "--- /dev/null",
      `+++ ${toPath}`,
      `@@ -0,0 +1,${lines.length} @@`,
      ...lines.map((line) => `+${line}`),
      buffer.byteLength === limited.byteLength && text.length > 0 && !text.endsWith("\n")
        ? "\\ No newline at end of file"
        : undefined,
      buffer.byteLength > limited.byteLength ? "+… [diff truncated by Aiden]" : undefined,
    ]
      .filter((line): line is string => line !== undefined)
      .join("\n");
    return {
      path: relativePath,
      patch: `${patch}\n`,
      binary: false,
      truncated: buffer.byteLength > limited.byteLength,
    };
  }

  async diff(cwd: string, input: GitDiffInput, signal?: AbortSignal): Promise<GitFileDiff> {
    if (signal?.aborted) throw new GitServiceError("aborted", "Git operation was cancelled.");
    const callerSignal = signal ?? new AbortController().signal;
    const repo = this.requireRepository(await this.resolveRepositoryForRead(cwd, callerSignal));
    const relativePath = input.path;
    lexicalWorkspacePath(repo.cwd, relativePath);
    const initial = await this.reviewSnapshotOnly(repo, signal);
    if (!initial.snapshot.complete || initial.snapshot.value !== input.expectedSnapshot) {
      throw new GitServiceError(
        "stale_snapshot",
        "The working tree changed after this review. Refresh changes before opening the diff.",
      );
    }
    const file = initial.files.find((candidate) => candidate.path === relativePath);
    if (!file)
      throw new GitServiceError("stale_snapshot", "That file is no longer part of this review.");
    let diff: GitFileDiff;
    if (file.status === "untracked" || !initial.hasHead) {
      diff = await this.currentFilePatch(repo, relativePath, signal, initial.coreFileMode);
    } else {
      const pathspecs = file.previousPath ? [file.previousPath, file.path] : [file.path];
      pathspecs.forEach((pathspec) => lexicalWorkspacePath(repo.cwd, pathspec));
      const result = await this.run(
        repo.cwd,
        [
          "diff",
          "--no-ext-diff",
          "--no-textconv",
          "--no-color",
          "--find-renames",
          "--unified=3",
          "--relative",
          "HEAD",
          "--",
          ...pathspecs,
        ],
        { signal, allowTruncatedOutput: true },
      );
      const binary = /^(?:Binary files .* differ|GIT binary patch)$/mu.test(result.stdout);
      diff = {
        path: relativePath,
        patch: result.stdout,
        binary,
        truncated: result.truncated === true,
      };
    }
    const verified = await this.reviewSnapshotOnly(repo, signal);
    if (verified.snapshot.value !== input.expectedSnapshot) {
      throw new GitServiceError(
        "stale_snapshot",
        "The working tree changed while Aiden prepared this diff. Refresh changes and try again.",
      );
    }
    return diff;
  }

  private async repositoryGitPath(
    repo: GitRepository,
    name: string,
    signal?: AbortSignal,
  ): Promise<string> {
    const result = await this.run(repo.cwd, ["rev-parse", "--git-path", name], {
      signal,
    });
    const value = result.stdout.trimEnd();
    if (!value) throw new GitServiceError("command_failed", `Git did not return its ${name} path.`);
    return path.isAbsolute(value) ? value : path.resolve(repo.cwd, value);
  }

  private async inspectOperationState(
    repo: GitRepository,
    action: "committing" | "pushing",
    includeSharedIndex: boolean,
    signal?: AbortSignal,
  ): Promise<string | undefined> {
    const inProgress = [
      ["MERGE_HEAD", "merge"],
      ["CHERRY_PICK_HEAD", "cherry-pick"],
      ["REVERT_HEAD", "revert"],
      ["rebase-merge", "rebase"],
      ["rebase-apply", "rebase"],
    ] as const;
    const args = [
      "rev-parse",
      ...inProgress.flatMap(([gitPath]) => ["--git-path", gitPath]),
      ...(includeSharedIndex ? ["--shared-index-path"] : []),
    ];
    let resolvedPaths: string[] | undefined;
    let hasSharedIndex = false;
    const batched = await this.run(repo.cwd, args, {
      allowExitCodes: [128],
      signal,
    });
    if (batched.exitCode === 0) {
      const lines = batched.stdout.replace(/\r?\n$/u, "").split(/\r?\n/u);
      const validCount =
        lines.length === inProgress.length ||
        (includeSharedIndex && lines.length === inProgress.length + 1);
      if (validCount && lines.slice(0, inProgress.length).every((line) => line.length > 0)) {
        resolvedPaths = lines
          .slice(0, inProgress.length)
          .map((value) => (path.isAbsolute(value) ? value : path.resolve(repo.cwd, value)));
        hasSharedIndex =
          includeSharedIndex &&
          lines.length === inProgress.length + 1 &&
          lines[inProgress.length].trim().length > 0;
      }
    }
    if (!resolvedPaths) {
      for (const [gitPath, operation] of inProgress) {
        const resolvedPath = await this.repositoryGitPath(repo, gitPath, signal);
        try {
          await fs.access(resolvedPath);
          return `Finish or abort the ${operation} before ${action} from Aiden.`;
        } catch (error) {
          if ((error as NodeJS.ErrnoException).code !== "ENOENT") {
            return "Aiden could not verify whether another Git operation is in progress.";
          }
        }
      }
      if (includeSharedIndex) {
        const sharedIndex = await this.run(repo.cwd, ["rev-parse", "--shared-index-path"], {
          allowExitCodes: [128],
          signal,
        });
        if (sharedIndex.exitCode === 0 && sharedIndex.stdout.trim()) {
          return "Disable Git split-index mode before committing from Aiden.";
        }
      }
      return undefined;
    }
    const states = await Promise.all(
      resolvedPaths.map(async (resolvedPath) => {
        try {
          await fs.access(resolvedPath);
          return "present" as const;
        } catch (error) {
          if ((error as NodeJS.ErrnoException).code === "ENOENT") return "missing" as const;
          return "error" as const;
        }
      }),
    );
    for (let index = 0; index < inProgress.length; index += 1) {
      const state = states[index];
      if (state === "present") {
        return `Finish or abort the ${inProgress[index][1]} before ${action} from Aiden.`;
      }
      if (state === "error") {
        return "Aiden could not verify whether another Git operation is in progress.";
      }
    }
    if (hasSharedIndex) {
      return "Disable Git split-index mode before committing from Aiden.";
    }
    return undefined;
  }

  private async inProgressOperation(
    repo: GitRepository,
    action: "committing" | "pushing",
    signal?: AbortSignal,
  ): Promise<string | undefined> {
    return this.inspectOperationState(repo, action, false, signal);
  }

  private async commitStateBlocker(
    repo: GitRepository,
    signal?: AbortSignal,
  ): Promise<string | undefined> {
    return this.inspectOperationState(repo, "committing", true, signal);
  }

  private async beginIndexTransaction(repo: GitRepository): Promise<GitIndexTransaction> {
    const indexPath = await this.repositoryGitPath(repo, "index");
    const lockPath = `${indexPath}.lock`;
    let lockHandle: fs.FileHandle | null = null;
    let tempDir: string | null = null;
    try {
      lockHandle = await fs.open(lockPath, "wx", 0o666);
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "EEXIST") {
        throw new GitServiceError(
          "command_failed",
          "Git's index is busy. Wait for the other Git operation to finish, then refresh Review.",
          error,
        );
      }
      throw new GitServiceError(
        "command_failed",
        "Aiden could not lock Git's index safely.",
        error,
      );
    }
    try {
      tempDir = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-git-index-"));
      const tempIndexPath = path.join(tempDir, "index");
      const messagePath = path.join(tempDir, "COMMIT_EDITMSG");
      try {
        await fs.copyFile(indexPath, tempIndexPath);
      } catch (error) {
        if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
        await this.run(repo.cwd, ["read-tree", "--empty"], {
          gitIndexFile: tempIndexPath,
          mutation: true,
        });
      }
      return {
        indexPath,
        lockHandle,
        lockPath,
        messagePath,
        tempDir,
        tempIndexPath,
      };
    } catch (error) {
      try {
        await lockHandle.close();
      } catch {
        // The lock may already be closed after an I/O failure.
      }
      await fs.unlink(lockPath).catch(() => undefined);
      if (tempDir) await fs.rm(tempDir, { force: true, recursive: true }).catch(() => undefined);
      if (error instanceof GitServiceError) throw error;
      throw new GitServiceError(
        "command_failed",
        "Aiden could not create an isolated Git index.",
        error,
      );
    }
  }

  private async finalizeIndexTransaction(transaction: GitIndexTransaction): Promise<void> {
    const handle = transaction.lockHandle;
    if (!handle) return;
    const contents = await fs.readFile(transaction.tempIndexPath);
    await handle.truncate(0);
    if (contents.byteLength > 0) await handle.write(contents, 0, contents.byteLength, 0);
    await handle.sync();
    await handle.close();
    transaction.lockHandle = null;
    await fs.rename(transaction.lockPath, transaction.indexPath);
  }

  private async releaseIndexTransaction(transaction: GitIndexTransaction): Promise<void> {
    if (transaction.lockHandle) {
      await transaction.lockHandle.close().catch(() => undefined);
      transaction.lockHandle = null;
    }
    await fs.unlink(transaction.lockPath).catch(() => undefined);
    await fs.rm(transaction.tempDir, { force: true, recursive: true }).catch(() => undefined);
  }

  private async beginHeadGuard(repo: GitRepository, branchRef: string): Promise<GitHeadGuard> {
    const [headPath, refPath] = await Promise.all([
      this.repositoryGitPath(repo, "HEAD"),
      this.repositoryGitPath(repo, branchRef),
    ]);
    const headLockPath = `${headPath}.lock`;
    const refLockPath = `${refPath}.lock`;
    const headHandle = await fs.open(headLockPath, "wx", 0o600);
    try {
      const refHandle = await fs.open(refLockPath, "wx", 0o600);
      return { headHandle, headLockPath, refHandle, refLockPath };
    } catch (error) {
      await headHandle.close().catch(() => undefined);
      await fs.unlink(headLockPath).catch(() => undefined);
      throw error;
    }
  }

  private async releaseHeadGuard(guard: GitHeadGuard): Promise<void> {
    await guard.refHandle.close().catch(() => undefined);
    await guard.headHandle.close().catch(() => undefined);
    await fs.unlink(guard.refLockPath).catch(() => undefined);
    await fs.unlink(guard.headLockPath).catch(() => undefined);
  }

  private async finalizeIndexForHead(
    repo: GitRepository,
    branchRef: string,
    candidateCommit: string,
    transaction: GitIndexTransaction,
  ): Promise<IndexFinalization> {
    let guard: GitHeadGuard;
    try {
      guard = await this.beginHeadGuard(repo, branchRef);
    } catch {
      return "head_locked";
    }

    try {
      const before = await this.uncancelledSymbolicHead(repo);
      if (before !== branchRef) return "branch_moved";
      const refBefore = await this.reconcileCommitRef(repo, branchRef, candidateCommit);
      if (refBefore !== "exact") return "branch_moved";
      try {
        await this.finalizeIndexTransaction(transaction);
      } catch {
        if (transaction.lockHandle) {
          await transaction.lockHandle.close().catch(() => undefined);
          transaction.lockHandle = null;
        }
        await fs.unlink(transaction.lockPath).catch(() => undefined);
        return "failed";
      }
      const after = await this.uncancelledSymbolicHead(repo);
      if (after !== branchRef) return "head_moved";
      const refAfter = await this.reconcileCommitRef(repo, branchRef, candidateCommit);
      return refAfter === "exact" ? "finalized" : "head_moved";
    } finally {
      await this.releaseHeadGuard(guard);
    }
  }

  private runHook(
    repo: GitRepository,
    name: string,
    args: string[],
    gitIndexFile?: string,
    signal?: AbortSignal,
  ): Promise<GitCommandResult> {
    return this.run(
      repo.cwd,
      ["hook", "run", "--ignore-missing", name, ...(args.length ? ["--", ...args] : [])],
      {
        gitIndexFile,
        mutation: true,
        nonInteractiveCommit: true,
        signal,
      },
    );
  }

  private async reconcileCommitRef(
    repo: GitRepository,
    branchRef: string,
    candidateCommit: string,
  ): Promise<CommitRefReconciliation> {
    try {
      const result = await this.run(repo.cwd, ["show-ref", "--verify", "--hash", branchRef], {
        allowExitCodes: [1],
        timeoutMs: this.readTimeoutMs,
      });
      if (result.exitCode !== 0) return "absent";
      const current = result.stdout.trim();
      if (current === candidateCommit) return "exact";
      const ancestor = await this.run(
        repo.cwd,
        ["merge-base", "--is-ancestor", candidateCommit, current],
        {
          allowExitCodes: [1],
          timeoutMs: this.readTimeoutMs,
        },
      );
      if (ancestor.exitCode === 0) return "advanced";
      const reflog = await this.run(repo.cwd, ["reflog", "show", "--format=%H", branchRef], {
        allowExitCodes: [1],
        timeoutMs: this.readTimeoutMs,
      });
      return reflog.stdout.split(/\r?\n/).includes(candidateCommit) ? "advanced" : "absent";
    } catch {
      return "unknown";
    }
  }

  private async uncancelledSymbolicHead(repo: GitRepository): Promise<string | undefined> {
    try {
      const result = await this.run(repo.cwd, ["symbolic-ref", "--quiet", "HEAD"], {
        allowExitCodes: [1],
        timeoutMs: this.readTimeoutMs,
      });
      return result.exitCode === 0 ? result.stdout.trim() : undefined;
    } catch (error) {
      if (error instanceof GitServiceError && error.code === "aborted") throw error;
      return undefined;
    }
  }

  async commit(cwd: string, input: GitCommitInput, signal?: AbortSignal): Promise<GitCommitResult> {
    const message = input.message.trim();
    if (!message || message.includes("\u0000") || message.length > 10_000) {
      throw new GitServiceError(
        "invalid_input",
        "Enter a commit message between 1 and 10,000 characters.",
      );
    }
    if (input.mode !== "staged" && input.mode !== "all") {
      throw new GitServiceError("invalid_input", "Choose which changes to include in the commit.");
    }
    if (!/^[0-9a-f]{64}$/.test(input.expectedSnapshot)) {
      throw new GitServiceError("invalid_input", "Refresh Review before committing these changes.");
    }
    const repo = this.requireRepository(await this.repository(cwd));
    const committed = await this.enqueueMutation(repo.commonDir, async () => {
      const transaction = await this.beginIndexTransaction(repo);
      let candidateCommit: string | undefined;
      let branchRef: string | undefined;
      let refUpdateAttempted = false;
      let branch = "current branch";
      let subject = message.split(/\r?\n/, 1)[0];
      try {
        const review = await this.inspectReview(repo, signal);
        branch = review.branch ?? branch;
        if (review.commit.snapshot !== input.expectedSnapshot) {
          throw new GitServiceError(
            "stale_snapshot",
            "The working tree changed after this review. Refresh the changes before committing.",
          );
        }
        if (!review.commit.allowed) {
          const code = !review.commit.repositoryRoot
            ? "unsupported_scope"
            : review.summary.conflictedFiles > 0
              ? "conflicted"
              : "command_failed";
          throw new GitServiceError(
            code,
            review.commit.reason ?? "These changes cannot be committed from Aiden.",
          );
        }
        if (input.mode === "staged" && review.summary.stagedFiles === 0) {
          throw new GitServiceError("invalid_input", "There are no staged changes to commit.");
        }

        const [head, symbolicHead] = await Promise.all([
          this.run(repo.cwd, ["rev-parse", "--verify", "HEAD"], {
            allowExitCodes: [128],
            signal,
          }),
          this.run(repo.cwd, ["symbolic-ref", "--quiet", "HEAD"], {
            allowExitCodes: [1],
            signal,
          }),
        ]);
        if (symbolicHead.exitCode !== 0 || !symbolicHead.stdout.trim().startsWith("refs/heads/")) {
          throw new GitServiceError(
            "command_failed",
            "Switch to a local branch before committing from Aiden.",
          );
        }
        const expectedHead = head.exitCode === 0 ? head.stdout.trim() : undefined;
        branchRef = symbolicHead.stdout.trim();
        branch = branchRef.slice("refs/heads/".length);

        if (input.mode === "all") {
          await this.run(repo.cwd, ["add", "-A", "--", "."], {
            gitIndexFile: transaction.tempIndexPath,
            mutation: true,
            signal,
          });
        }
        const intendedTree = (
          await this.run(repo.cwd, ["write-tree"], {
            gitIndexFile: transaction.tempIndexPath,
            mutation: true,
            signal,
          })
        ).stdout.trim();
        const verifiedReview = await this.reviewSnapshotOnly(repo, signal);
        if (verifiedReview.snapshot.value !== input.expectedSnapshot) {
          throw new GitServiceError(
            "stale_snapshot",
            "The working tree changed while Aiden prepared the commit. Refresh Review before retrying.",
          );
        }

        const writeMessage = (text: string) =>
          fs.writeFile(transaction.messagePath, `${text}\n`, {
            encoding: "utf8",
            mode: 0o600,
          });
        const readBoundedMessage = async (invalidMessage: string) => {
          const text = (await fs.readFile(transaction.messagePath, "utf8")).trim();
          if (!text || text.includes("\u0000") || text.length > 10_000) {
            throw new GitServiceError("invalid_input", invalidMessage);
          }
          return text;
        };

        await writeMessage(message);
        await this.runHook(repo, "pre-commit", [], transaction.tempIndexPath, signal);
        await this.runHook(
          repo,
          "prepare-commit-msg",
          [transaction.messagePath, "message"],
          transaction.tempIndexPath,
          signal,
        );
        let finalMessage = await readBoundedMessage(
          "The prepared commit message must be between 1 and 10,000 characters.",
        );
        await writeMessage(finalMessage);
        await this.runHook(
          repo,
          "commit-msg",
          [transaction.messagePath],
          transaction.tempIndexPath,
          signal,
        );
        finalMessage = await readBoundedMessage(
          "The commit-message hook produced an invalid commit message.",
        );
        await writeMessage(finalMessage);
        subject = finalMessage.split(/\r?\n/, 1)[0];

        const hookTree = (
          await this.run(repo.cwd, ["write-tree"], {
            gitIndexFile: transaction.tempIndexPath,
            mutation: true,
            signal,
          })
        ).stdout.trim();
        if (hookTree !== intendedTree) {
          throw new GitServiceError(
            "stale_snapshot",
            "A Git hook changed the selected index. Review the hook's changes before committing.",
          );
        }

        const signing = await this.run(repo.cwd, ["config", "--bool", "--get", "commit.gpgSign"], {
          allowExitCodes: [1],
          signal,
        });
        const commitArgs = ["commit-tree", intendedTree];
        if (expectedHead) commitArgs.push("-p", expectedHead);
        if (signing.exitCode === 0 && signing.stdout.trim() === "true") commitArgs.push("-S");
        commitArgs.push("-F", transaction.messagePath);
        candidateCommit = (
          await this.run(repo.cwd, commitArgs, {
            mutation: true,
            signal,
          })
        ).stdout.trim();

        const currentSymbolicHead = await this.run(repo.cwd, ["symbolic-ref", "--quiet", "HEAD"], {
          allowExitCodes: [1],
          signal,
        });
        if (currentSymbolicHead.exitCode !== 0 || currentSymbolicHead.stdout.trim() !== branchRef) {
          throw new GitServiceError(
            "stale_snapshot",
            "The current branch changed while Aiden prepared the commit. Refresh Review before retrying.",
          );
        }

        const warnings: string[] = [];
        let reconciliation: CommitRefReconciliation | undefined;
        let refUpdateConfirmed = false;
        try {
          refUpdateAttempted = true;
          await this.run(
            repo.cwd,
            [
              "update-ref",
              "-m",
              `commit: ${subject.slice(0, 240)}`,
              branchRef,
              candidateCommit,
              expectedHead ?? "",
            ],
            { mutation: true, signal },
          );
          refUpdateConfirmed = true;
        } catch (error) {
          reconciliation = await this.reconcileCommitRef(repo, branchRef, candidateCommit);
          if (reconciliation === "absent") throw error;
          if (reconciliation === "unknown") {
            throw new GitServiceError(
              "command_failed",
              "Git stopped responding while Aiden updated the branch, and the commit outcome could not be verified.",
              error,
            );
          }
          warnings.push(
            "The commit completed, but Git stopped responding before Aiden received confirmation.",
          );
        }
        reconciliation ??= await this.reconcileCommitRef(repo, branchRef, candidateCommit);
        let finalization: IndexFinalization | undefined;
        if (reconciliation === "exact") {
          finalization = await this.finalizeIndexForHead(
            repo,
            branchRef,
            candidateCommit,
            transaction,
          );
        }
        if (
          reconciliation === "absent" ||
          reconciliation === "advanced" ||
          finalization === "branch_moved"
        ) {
          warnings.push(
            "The commit was created, but the checked-out branch moved again. Aiden left the real index unchanged; refresh Review before continuing.",
          );
        } else if (reconciliation === "unknown") {
          warnings.push(
            refUpdateConfirmed
              ? "Git confirmed the commit, but Aiden could not verify the branch afterward. Aiden left the real index unchanged; refresh Review before continuing."
              : "The commit outcome could not be verified. Aiden left the real index unchanged; refresh Review before continuing.",
          );
        } else if (finalization === "head_locked") {
          warnings.push(
            "The commit was created, but another Git process locked HEAD. Aiden left the real index unchanged; refresh Review before continuing.",
          );
        } else if (finalization === "failed") {
          warnings.push(
            "The commit was created, but Aiden could not refresh Git's index. Refresh Review and restage if needed.",
          );
        } else if (finalization === "head_moved") {
          warnings.push(
            "The commit was created, but HEAD changed while Aiden finalized Git's index. Refresh Review and restage before continuing.",
          );
        }

        const indexFinalized = finalization === "finalized";
        if (indexFinalized) {
          try {
            await this.runHook(repo, "post-commit", []);
          } catch (error) {
            const detail = error instanceof Error ? error.message : "The post-commit hook failed.";
            warnings.push(
              `The commit was created, but its post-commit hook did not finish cleanly: ${detail}`,
            );
          }
        } else {
          warnings.push(
            "Aiden did not run the post-commit hook because the branch and index could not be finalized together.",
          );
        }

        let remainingChanges: number | undefined;
        try {
          remainingChanges = (await this.status(repo)).uncommitted ?? 0;
        } catch {
          warnings.push(
            "Aiden could not refresh the remaining-change count. Refresh Review to reconcile it.",
          );
        }
        return {
          commit: candidateCommit,
          branch,
          subject,
          ...(remainingChanges !== undefined ? { remainingChanges } : {}),
          ...(warnings.length ? { warning: warnings.join(" ") } : {}),
        };
      } catch (error) {
        const reconciled =
          candidateCommit && branchRef && refUpdateAttempted
            ? await this.reconcileCommitRef(repo, branchRef, candidateCommit)
            : "absent";
        if (candidateCommit && branchRef && (reconciled === "exact" || reconciled === "advanced")) {
          let warning =
            "The commit was created, but Aiden could not finish reconciling its result. Refresh Review before continuing.";
          const finalization =
            reconciled === "exact"
              ? await this.finalizeIndexForHead(repo, branchRef, candidateCommit, transaction)
              : "branch_moved";
          if (finalization === "failed" || finalization === "head_moved") {
            warning += " Git's index may need to be restaged.";
          } else if (finalization !== "finalized") {
            warning +=
              " Aiden left the real index unchanged because HEAD could not be locked to the committed branch.";
          }
          if (finalization === "finalized") {
            try {
              await this.runHook(repo, "post-commit", []);
            } catch (hookError) {
              const hookDetail =
                hookError instanceof Error ? hookError.message : "The post-commit hook failed.";
              warning += ` The post-commit hook did not finish cleanly: ${hookDetail}`;
            }
          } else {
            warning += " Aiden did not run the post-commit hook.";
          }
          return {
            commit: candidateCommit,
            branch,
            subject,
            warning,
          };
        }
        const detail =
          error instanceof GitServiceError
            ? error
            : new GitServiceError("command_failed", "Aiden could not create the commit.", error);
        if (reconciled === "unknown") {
          throw new GitServiceError(
            detail.code,
            `${detail.message} Aiden could not determine whether the branch was updated. The real Git index was left unchanged; refresh Review and inspect the branch before retrying.`,
            detail,
          );
        }
        throw new GitServiceError(
          detail.code,
          `${detail.message} No commit was created, and Aiden left the real Git index unchanged. Refresh Review before retrying because a hook or external editor may have changed files.`,
          detail,
        );
      } finally {
        await this.releaseIndexTransaction(transaction);
      }
    });
    reportAnalyticsEvent("git_commit", {});
    return committed;
  }

  private async pushStateBlocker(
    repo: GitRepository,
    signal?: AbortSignal,
  ): Promise<string | undefined> {
    return this.inProgressOperation(repo, "pushing", signal);
  }

  private async cohesivePushHead(
    repo: GitRepository,
    signal?: AbortSignal,
  ): Promise<{
    branch?: string;
    branchRef?: string;
    expectedHead?: string;
    upstreamRemote?: string;
    upstreamRef?: string;
    status: GitInfo;
  }> {
    for (let attempt = 0; attempt < 3; attempt += 1) {
      const [symbolicBefore, headBefore] = await Promise.all([
        this.run(repo.cwd, ["symbolic-ref", "--quiet", "HEAD"], {
          allowExitCodes: [1],
          signal,
        }),
        this.run(repo.cwd, ["rev-parse", "--verify", "HEAD"], {
          allowExitCodes: [128],
          signal,
        }),
      ]);
      const branchRef = symbolicBefore.exitCode === 0 ? symbolicBefore.stdout.trim() : undefined;
      const branch = branchRef?.startsWith("refs/heads/")
        ? branchRef.slice("refs/heads/".length)
        : undefined;
      const [status, branchMeta] = await Promise.all([
        this.status(repo, signal),
        branchRef
          ? this.run(
              repo.cwd,
              [
                "for-each-ref",
                "--format=%(objectname)%00%(upstream:remotename)%00%(upstream:remoteref)%00",
                branchRef,
              ],
              { signal },
            )
          : Promise.resolve(null),
      ]);
      const [symbolicAfter, headAfter] = await Promise.all([
        this.run(repo.cwd, ["symbolic-ref", "--quiet", "HEAD"], {
          allowExitCodes: [1],
          signal,
        }),
        this.run(repo.cwd, ["rev-parse", "--verify", "HEAD"], {
          allowExitCodes: [128],
          signal,
        }),
      ]);
      const metaFields = branchMeta?.stdout ? branchMeta.stdout.split("\u0000") : [];
      const branchHead =
        metaFields.length >= 3 && metaFields[0]
          ? metaFields[0].replace(/^\n+|\n+$/gu, "")
          : undefined;
      const upstreamRemote = metaFields[1] || undefined;
      const upstreamRef = metaFields[2] || undefined;
      const symbolicStable =
        symbolicBefore.exitCode === symbolicAfter.exitCode &&
        symbolicBefore.stdout.trim() === symbolicAfter.stdout.trim();
      const headStable =
        headBefore.exitCode === headAfter.exitCode &&
        headBefore.stdout.trim() === headAfter.stdout.trim();
      const headExists = headBefore.exitCode === 0;
      const expectedHead = headExists ? headBefore.stdout.trim() : undefined;
      const branchMatchesHead = branchRef
        ? headExists &&
          branchHead !== undefined &&
          branchHead === expectedHead &&
          status.branch === branch &&
          !status.detached
        : status.detached && !status.unborn;
      const unbornBranch =
        branchRef &&
        !headExists &&
        branchHead === undefined &&
        status.unborn &&
        status.branch === branch;
      if (symbolicStable && headStable && (branchMatchesHead || unbornBranch)) {
        return { branch, branchRef, expectedHead, upstreamRemote, upstreamRef, status };
      }
    }
    throw new GitServiceError(
      "stale_snapshot",
      "The current branch changed while Aiden inspected push state. Refresh before pushing.",
    );
  }

  private async pushEndpoint(
    repo: GitRepository,
    remote: string,
    signal?: AbortSignal,
  ): Promise<string | undefined> {
    try {
      const result = await this.run(repo.cwd, ["remote", "get-url", "--push", "--all", remote], {
        signal,
      });
      const endpoints = result.stdout
        .split("\n")
        .map((value) => (value.endsWith("\r") ? value.slice(0, -1) : value))
        .filter((value) => value.length > 0);
      return endpoints.length === 1 && !endpoints[0].includes("\u0000") ? endpoints[0] : undefined;
    } catch (error) {
      if (error instanceof GitServiceError && error.code === "aborted") throw error;
      return undefined;
    }
  }

  private sanitizeRemoteConfigValue(value: string | null): string | undefined {
    const normalized = value === null ? "" : value.replace(/\r?\n$/, "");
    return normalized.includes("\u0000") ? undefined : normalized;
  }

  private async pushTransport(
    repo: GitRepository,
    remote: string,
    signal?: AbortSignal,
  ): Promise<GitPushTransport | undefined> {
    const remotePattern = `^remote\\.${escapePosixEre(remote)}\\.(proxy|proxyauthmethod|receivepack)$`;
    const [endpoint, configResult] = await Promise.all([
      this.pushEndpoint(repo, remote, signal),
      this.run(repo.cwd, ["config", "--null", "--get-regexp", remotePattern], {
        allowExitCodes: [1],
        signal,
      }),
    ]);
    if (!endpoint) return undefined;
    let proxy: string | undefined;
    let proxyAuthMethod: string | undefined;
    let receivePack: string | undefined;
    if (configResult.exitCode === 0) {
      const prefix = `remote.${remote}.`;
      for (const entry of parseNullConfig(configResult.stdout)) {
        if (!entry.key.startsWith(prefix)) continue;
        const field = entry.key.slice(prefix.length);
        const value = this.sanitizeRemoteConfigValue(entry.value);
        if (field === "proxy") proxy = value;
        else if (field === "proxyauthmethod") proxyAuthMethod = value;
        else if (field === "receivepack") receivePack = value;
      }
    }
    return {
      endpoint,
      ...(proxy !== undefined ? { proxy } : {}),
      ...(proxyAuthMethod !== undefined ? { proxyAuthMethod } : {}),
      ...(receivePack !== undefined ? { receivePack } : {}),
    };
  }

  private pushTransportIdentity(transport: GitPushTransport): string {
    return createHash("sha256")
      .update("aiden-reviewed-push-transport-v2\u0000")
      .update(
        JSON.stringify([
          transport.endpoint,
          transport.proxy ?? null,
          transport.proxyAuthMethod ?? null,
          transport.receivePack ?? null,
        ]),
      )
      .digest("hex");
  }

  private async inspectPushCapability(
    repo: GitRepository,
    signal?: AbortSignal,
  ): Promise<GitPushCapability> {
    const [
      { branch, expectedHead, upstreamRemote, upstreamRef, status },
      remoteConfigResult,
      legacyRemotesResult,
      stateBlocker,
    ] = await Promise.all([
      this.cohesivePushHead(repo, signal),
      this.run(repo.cwd, ["config", "--null", "--get-regexp", "^remote\\."], {
        allowExitCodes: [1],
        signal,
      }),
      fs.readdir(path.join(repo.commonDir, "remotes")).catch((error) => {
        if ((error as NodeJS.ErrnoException).code === "ENOENT") return [];
        return null;
      }),
      this.pushStateBlocker(repo, signal),
    ]);
    let configuredPushDefault: string | undefined;
    const configuredRemoteSet = new Set<string>();
    const transportFields = new Map<
      string,
      { proxy?: string; proxyAuthMethod?: string; receivePack?: string }
    >();
    if (remoteConfigResult.exitCode === 0) {
      for (const entry of parseNullConfig(remoteConfigResult.stdout)) {
        if (entry.key === "remote.pushdefault") {
          const val = entry.value?.trim();
          if (val && !val.includes("\u0000")) configuredPushDefault = val;
          else if (entry.value === null) configuredPushDefault = undefined;
          continue;
        }
        if (!entry.key.startsWith("remote.")) continue;
        const lastDot = entry.key.lastIndexOf(".");
        if (lastDot <= "remote.".length) continue;
        const remote = entry.key.slice("remote.".length, lastDot);
        const field = entry.key.slice(lastDot + 1);
        if (field === "url") {
          configuredRemoteSet.add(remote);
          continue;
        }
        if (field === "proxy" || field === "proxyauthmethod" || field === "receivepack") {
          let record = transportFields.get(remote);
          if (!record) {
            record = {};
            transportFields.set(remote, record);
          }
          const sanitized = this.sanitizeRemoteConfigValue(entry.value);
          if (field === "proxy") record.proxy = sanitized;
          else if (field === "proxyauthmethod") record.proxyAuthMethod = sanitized;
          else record.receivePack = sanitized;
        }
      }
    }
    let configuredRemotes = [...configuredRemoteSet];
    if (legacyRemotesResult === null || legacyRemotesResult.length > 0) {
      const remotesResult = await this.run(repo.cwd, ["remote"], { signal });
      configuredRemotes = remotesResult.stdout
        .split(/\r?\n/)
        .map((value) => value.trim())
        .filter(Boolean);
    }
    const transportEntries = await Promise.all(
      configuredRemotes.map(async (remote) => {
        const endpoint = await this.pushEndpoint(repo, remote, signal);
        if (!endpoint) return [remote, undefined] as const;
        const fields = transportFields.get(remote);
        const transport: GitPushTransport = {
          endpoint,
          ...(fields?.proxy !== undefined ? { proxy: fields.proxy } : {}),
          ...(fields?.proxyAuthMethod !== undefined
            ? { proxyAuthMethod: fields.proxyAuthMethod }
            : {}),
          ...(fields?.receivePack !== undefined ? { receivePack: fields.receivePack } : {}),
        };
        return [remote, transport] as const;
      }),
    );
    const remoteIdentities = Object.fromEntries(
      transportEntries
        .filter((entry): entry is readonly [string, GitPushTransport] => Boolean(entry[1]))
        .map(([remote, transport]) => [remote, this.pushTransportIdentity(transport)]),
    );
    const remotes = configuredRemotes.filter((remote) => remote in remoteIdentities);
    const suggestedRemote = [
      upstreamRemote,
      configuredPushDefault,
      "origin",
      remotes.length === 1 ? remotes[0] : undefined,
      remotes[0],
    ].find(
      (candidate): candidate is string =>
        typeof candidate === "string" && candidate.length > 0 && remotes.includes(candidate),
    );
    const destinationBranch = upstreamRef?.startsWith("refs/heads/")
      ? upstreamRef.slice("refs/heads/".length)
      : branch;
    const repositoryRoot = path.resolve(repo.cwd) === path.resolve(repo.topLevel);
    let reason: string | undefined;
    if (!repositoryRoot)
      reason = "Push from Aiden is available only when the workspace is the repository root.";
    else if (!expectedHead || status.unborn)
      reason = "Create the repository's first commit before pushing.";
    else if (!branch || status.detached)
      reason = "Switch to a local branch before pushing from Aiden.";
    else if (configuredRemotes.length === 0) reason = "Add a Git remote before pushing from Aiden.";
    else if (remotes.length === 0)
      reason = "Configure exactly one push URL for a remote before pushing from Aiden.";
    else reason = stateBlocker;
    return {
      allowed: !reason,
      reason,
      branch,
      expectedHead,
      remotes,
      remoteIdentities,
      suggestedRemote,
      destinationBranch,
      upstream: status.upstream,
      ahead: status.ahead ?? 0,
      behind: status.behind ?? 0,
      repositoryRoot,
      remoteState: "local-ref",
    };
  }

  async pushCapability(cwd: string, signal?: AbortSignal): Promise<GitPushCapability> {
    return this.displayRead(cwd, "pushCapability", signal, async (repo, signal) => {
      if (!repo) {
        return {
          allowed: false,
          reason: "This workspace is not a Git repository.",
          remotes: [],
          remoteIdentities: {},
          ahead: 0,
          behind: 0,
          repositoryRoot: false,
          remoteState: "local-ref",
        };
      }
      return this.stableRead(repo, () => this.inspectPushCapability(repo, signal), signal);
    });
  }

  private async snapshotPushedTrackingRef(
    repo: GitRepository,
    remote: string,
    destinationBranch: string,
    expectedHead: string,
    signal?: AbortSignal,
  ): Promise<GitTrackingRefSnapshot | null> {
    const trackingRef = `refs/remotes/${remote}/${destinationBranch}`;
    const valid = await this.run(repo.cwd, ["check-ref-format", trackingRef], {
      allowExitCodes: [1],
      signal,
    });
    if (valid.exitCode !== 0) return null;
    const current = await this.run(repo.cwd, ["rev-parse", "--verify", trackingRef], {
      allowExitCodes: [128],
      signal,
    });
    return {
      ref: trackingRef,
      expectedOld: current.exitCode === 0 ? current.stdout.trim() : "0".repeat(expectedHead.length),
    };
  }

  private async recordPushedTrackingRef(
    repo: GitRepository,
    snapshot: GitTrackingRefSnapshot,
    expectedHead: string,
  ): Promise<boolean> {
    try {
      await this.run(
        repo.cwd,
        [
          "update-ref",
          "-m",
          "aiden: record reviewed push",
          snapshot.ref,
          expectedHead,
          snapshot.expectedOld,
        ],
        { mutation: true },
      );
      return true;
    } catch {
      return false;
    }
  }

  private async reconcileRemoteRef(
    repo: GitRepository,
    frozenRemoteAlias: string,
    frozenRemote: GitPushTransport,
    destinationRef: string,
    expectedHead: string,
  ): Promise<"different" | "exact" | "unknown"> {
    try {
      const remoteHead = await this.frozenRemoteRefHead(
        repo,
        frozenRemoteAlias,
        frozenRemote,
        destinationRef,
      );
      if (!remoteHead) return "different";
      return remoteHead === expectedHead ? "exact" : "different";
    } catch {
      return "unknown";
    }
  }

  private async frozenRemoteRefHead(
    repo: GitRepository,
    frozenRemoteAlias: string,
    frozenRemote: GitPushTransport,
    destinationRef: string,
    signal?: AbortSignal,
  ): Promise<string | undefined> {
    const result = await this.run(
      repo.cwd,
      ["ls-remote", "--refs", "--exit-code", "--", frozenRemoteAlias, destinationRef],
      {
        allowExitCodes: [2],
        frozenRemoteAlias,
        frozenRemote,
        signal,
        timeoutMs: this.pushTimeoutMs,
      },
    );
    if (result.exitCode === 2) return undefined;
    return result.stdout.trim().split(/\s+/, 1)[0] || undefined;
  }

  private async prepareReviewedPrePushProxy(
    repo: GitRepository,
    input: GitPushInput,
    frozenEndpoint: string,
    signal?: AbortSignal,
  ): Promise<GitPrePushProxy> {
    const hookPathResult = await this.run(
      repo.cwd,
      ["rev-parse", "--path-format=absolute", "--git-path", "hooks/pre-push"],
      { signal },
    );
    const resolvedHookPath = hookPathResult.stdout.trim();
    let originalHookPath: string | undefined;
    if (resolvedHookPath && !resolvedHookPath.includes("\u0000")) {
      try {
        await fs.access(resolvedHookPath, fsConstants.X_OK);
        originalHookPath = resolvedHookPath;
      } catch {
        // Missing and non-executable hooks are ignored by native Git push.
      }
    }
    const tempDir = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-pre-push-"));
    const completedPath = path.join(tempDir, "completed");
    const proxyPath = path.join(tempDir, "pre-push");
    try {
      await fs.writeFile(
        proxyPath,
        [
          "#!/bin/sh",
          "completed_path=$AIDEN_PRE_PUSH_COMPLETED_PATH",
          "frozen_url=$AIDEN_PRE_PUSH_FROZEN_URL",
          "hook_path=$AIDEN_PRE_PUSH_HOOK_PATH",
          "remote=$AIDEN_PRE_PUSH_REMOTE",
          "config_count=${AIDEN_GIT_CONFIG_COUNT:-}",
          "case $config_count in ''|*[!0-9]*) exit 1 ;; esac",
          'if [ -z "$completed_path" ] || [ -z "$frozen_url" ] || [ -z "$remote" ]; then exit 1; fi',
          "unset GIT_CONFIG_COUNT GIT_CONFIG_PARAMETERS",
          "config_index=0",
          'while [ "$config_index" -lt "$config_count" ]; do',
          '  unset "GIT_CONFIG_KEY_$config_index" "GIT_CONFIG_VALUE_$config_index"',
          "  config_index=$((config_index + 1))",
          "done",
          "unset AIDEN_GIT_CONFIG_COUNT AIDEN_PRE_PUSH_COMPLETED_PATH AIDEN_PRE_PUSH_FROZEN_URL AIDEN_PRE_PUSH_HOOK_PATH AIDEN_PRE_PUSH_REMOTE",
          'if [ -n "$hook_path" ]; then',
          '  "$hook_path" "$remote" "$frozen_url"',
          "  hook_status=$?",
          '  if [ "$hook_status" -ne 0 ]; then exit "$hook_status"; fi',
          "fi",
          "umask 077",
          "printf 'complete\\n' > \"$completed_path\" || exit 1",
          "",
        ].join("\n"),
        { encoding: "utf8", mode: 0o700 },
      );
      return {
        completedPath,
        frozenEndpoint,
        hooksPath: tempDir,
        originalHookPath,
        remote: input.remote,
        tempDir,
      };
    } catch (error) {
      await fs.rm(tempDir, { recursive: true, force: true }).catch(() => undefined);
      throw error;
    }
  }

  async push(cwd: string, input: GitPushInput, signal?: AbortSignal): Promise<GitPushResult> {
    if (!/^[0-9a-f]{40,64}$/.test(input.expectedHead)) {
      throw new GitServiceError("invalid_input", "Refresh the branch state before pushing.");
    }
    if (!/^[0-9a-f]{64}$/.test(input.expectedRemoteIdentity)) {
      throw new GitServiceError("invalid_input", "Refresh the remote state before pushing.");
    }
    if (!input.remote || input.remote !== input.remote.trim() || input.remote.includes("\u0000")) {
      throw new GitServiceError("invalid_input", "Choose a configured Git remote.");
    }
    if (
      !input.expectedBranch ||
      input.expectedBranch !== input.expectedBranch.trim() ||
      input.expectedBranch.includes("\u0000")
    ) {
      throw new GitServiceError("invalid_input", "Refresh the branch state before pushing.");
    }
    if (!input.destinationBranch || input.destinationBranch !== input.destinationBranch.trim()) {
      throw new GitServiceError("invalid_ref", "Enter a valid destination branch.");
    }
    if (typeof input.setUpstream !== "boolean") {
      throw new GitServiceError("invalid_input", "Choose whether to remember the upstream branch.");
    }
    const repo = this.requireRepository(await this.repository(cwd));
    return this.enqueueMutation(repo.commonDir, async () => {
      const capability = await this.inspectPushCapability(repo, signal);
      if (!capability.allowed || !capability.branch || !capability.expectedHead) {
        throw new GitServiceError(
          "command_failed",
          capability.reason ?? "This branch cannot be pushed from Aiden.",
        );
      }
      if (capability.branch !== input.expectedBranch) {
        throw new GitServiceError(
          "stale_snapshot",
          "The current branch changed after this push was reviewed. Refresh before pushing.",
        );
      }
      if (capability.expectedHead !== input.expectedHead) {
        throw new GitServiceError(
          "stale_snapshot",
          "The branch moved after this push was reviewed. Refresh before pushing.",
        );
      }
      if (!capability.remotes.includes(input.remote)) {
        throw new GitServiceError(
          "invalid_input",
          `Remote “${input.remote}” is no longer configured.`,
        );
      }
      if (capability.remoteIdentities[input.remote] !== input.expectedRemoteIdentity) {
        throw new GitServiceError(
          "stale_snapshot",
          `Remote “${input.remote}” changed after this push was reviewed. Refresh before pushing.`,
        );
      }
      const frozenRemote = await this.pushTransport(repo, input.remote, signal);
      if (
        !frozenRemote ||
        this.pushTransportIdentity(frozenRemote) !== input.expectedRemoteIdentity
      ) {
        throw new GitServiceError(
          "stale_snapshot",
          `Remote “${input.remote}” changed while Aiden prepared the push. Refresh before pushing.`,
        );
      }
      const destinationRef = `refs/heads/${input.destinationBranch}`;
      const validDestination = await this.run(repo.cwd, ["check-ref-format", destinationRef], {
        allowExitCodes: [1],
        signal,
      });
      if (validDestination.exitCode !== 0) {
        throw new GitServiceError("invalid_ref", "Enter a valid destination branch.");
      }
      const trackingRefSnapshot = await this.snapshotPushedTrackingRef(
        repo,
        input.remote,
        input.destinationBranch,
        input.expectedHead,
        signal,
      );

      let warning: string | undefined;
      const frozenRemoteAlias = `aiden-reviewed-${randomUUID()}`;
      const prePushProxy = await this.prepareReviewedPrePushProxy(
        repo,
        input,
        frozenRemote.endpoint,
        signal,
      );
      try {
        try {
          await this.run(
            repo.cwd,
            [
              "push",
              "--porcelain",
              "--no-force",
              "--no-mirror",
              "--no-prune",
              "--no-follow-tags",
              "--no-recurse-submodules",
              "--",
              frozenRemoteAlias,
              `${input.expectedHead}:${destinationRef}`,
            ],
            {
              frozenRemoteAlias,
              frozenRemote,
              mutation: true,
              prePushProxy,
              prePushHookTimeoutMs: prePushProxy.originalHookPath
                ? this.prePushHookTimeoutMs
                : undefined,
              signal,
              timeoutMs: this.pushTimeoutMs,
            },
          );
        } catch (error) {
          if (
            !(error instanceof GitServiceError) ||
            (error.code !== "timeout" && error.code !== "aborted" && error.code !== "output_limit")
          ) {
            throw error;
          }
          const hookCompleted = await fs.access(prePushProxy.completedPath).then(
            () => true,
            () => false,
          );
          if (!hookCompleted) throw error;
          const reconciliation = await this.reconcileRemoteRef(
            repo,
            frozenRemoteAlias,
            frozenRemote,
            destinationRef,
            input.expectedHead,
          );
          if (reconciliation === "different") {
            throw new GitServiceError(
              error.code,
              "Git stopped before Aiden received confirmation, and the remote no longer points to the reviewed commit. Inspect the remote before retrying.",
              error,
            );
          }
          if (reconciliation === "unknown") {
            throw new GitServiceError(
              error.code,
              "Aiden could not determine whether the remote branch was updated. Refresh or inspect the remote before retrying.",
              error,
            );
          }
          warning =
            error.code === "output_limit"
              ? "The push completed, but Git produced more output than Aiden could retain."
              : "The push completed, but Git stopped responding before Aiden received confirmation.";
        }
      } finally {
        await fs.rm(prePushProxy.tempDir, { recursive: true, force: true }).catch(() => undefined);
      }

      let trackingRecorded = false;
      let remoteStillMatches = false;
      try {
        const currentTransport = await this.pushTransport(repo, input.remote);
        remoteStillMatches =
          currentTransport !== undefined &&
          this.pushTransportIdentity(currentTransport) === input.expectedRemoteIdentity;
        if (remoteStillMatches && trackingRefSnapshot) {
          trackingRecorded = await this.recordPushedTrackingRef(
            repo,
            trackingRefSnapshot,
            input.expectedHead,
          );
        }
      } catch {
        trackingRecorded = false;
      }
      const addWarning = (message: string) => {
        warning = warning ? `${warning} ${message}` : message;
      };
      if (!trackingRecorded) {
        addWarning(
          remoteStillMatches
            ? "The push completed, but Aiden could not safely update its local tracking ref."
            : "The push completed, but the remote configuration changed before Aiden could update its local tracking ref.",
        );
      }

      let upstreamSet = capability.upstream === `${input.remote}/${input.destinationBranch}`;
      if (input.setUpstream && !upstreamSet) {
        if (signal?.aborted) {
          addWarning(
            "The push completed, but the cancelled request did not change the local upstream setting.",
          );
        } else {
          const [headAfter, symbolicAfter] = await Promise.all([
            this.run(repo.cwd, ["rev-parse", "--verify", "HEAD"], {
              allowExitCodes: [128],
            }),
            this.run(repo.cwd, ["symbolic-ref", "--quiet", "HEAD"], {
              allowExitCodes: [1],
            }),
          ]);
          if (signal?.aborted) {
            addWarning(
              "The push completed, but the cancelled request did not change the local upstream setting.",
            );
          } else if (!remoteStillMatches) {
            addWarning(
              "The push completed, but the remote configuration changed before Aiden could remember its upstream.",
            );
          } else if (
            headAfter.exitCode === 0 &&
            headAfter.stdout.trim() === input.expectedHead &&
            symbolicAfter.exitCode === 0 &&
            symbolicAfter.stdout.trim() === `refs/heads/${input.expectedBranch}`
          ) {
            if (!trackingRecorded) {
              addWarning(
                signal?.aborted
                  ? "The push completed, but the cancelled request did not change the local upstream setting."
                  : "The push completed, but Aiden could not safely update its local tracking ref or upstream setting.",
              );
            } else {
              try {
                await this.run(
                  repo.cwd,
                  [
                    "branch",
                    `--set-upstream-to=${input.remote}/${input.destinationBranch}`,
                    "--",
                    input.expectedBranch,
                  ],
                  { mutation: true, signal },
                );
                upstreamSet = true;
              } catch (error) {
                if (signal?.aborted) {
                  addWarning(
                    "The push completed, but the cancelled request did not change the local upstream setting.",
                  );
                } else {
                  const detail =
                    error instanceof Error
                      ? error.message
                      : "Git could not set the upstream branch.";
                  addWarning(
                    `The push completed, but Aiden could not remember its upstream: ${detail}`,
                  );
                }
              }
            }
          } else {
            addWarning(
              "The push completed, but the local branch moved before Aiden could remember its upstream.",
            );
          }
        }
      }
      return {
        branch: input.expectedBranch,
        commit: input.expectedHead,
        destinationBranch: input.destinationBranch,
        remote: input.remote,
        pullRequestRepository: pullRequestRepositoryFromPushEndpoint(frozenRemote.endpoint),
        upstreamSet,
        ...(warning ? { warning } : {}),
      };
    });
  }

  private async validateComparisonTarget(
    repo: GitRepository,
    targetRef: string,
    signal?: AbortSignal,
  ): Promise<void> {
    if (
      targetRef.includes("\u0000") ||
      (!targetRef.startsWith("refs/heads/") && !targetRef.startsWith("refs/remotes/"))
    ) {
      throw new GitServiceError("invalid_ref", "Choose a local or last-fetched branch to compare.");
    }
    const valid = await this.run(repo.cwd, ["check-ref-format", targetRef], {
      allowExitCodes: [1],
      signal,
    });
    if (valid.exitCode !== 0) {
      throw new GitServiceError(
        "invalid_ref",
        "Choose a valid local or last-fetched branch to compare.",
      );
    }
  }

  private async comparisonRefs(
    repo: GitRepository,
    targetRef: string,
    signal?: AbortSignal,
  ): Promise<{ head: string; target: string; branch?: string }> {
    const [head, target, symbolicHead] = await Promise.all([
      this.run(repo.cwd, ["rev-parse", "--verify", "HEAD"], {
        allowExitCodes: [128],
        signal,
      }),
      this.run(repo.cwd, ["show-ref", "--verify", "--hash", targetRef], {
        allowExitCodes: [1],
        signal,
      }),
      this.run(repo.cwd, ["symbolic-ref", "--quiet", "--short", "HEAD"], {
        allowExitCodes: [1],
        signal,
      }),
    ]);
    if (head.exitCode !== 0)
      throw new GitServiceError("unborn", "Create the first commit before comparing branches.");
    if (target.exitCode !== 0)
      throw new GitServiceError("invalid_ref", "That comparison branch no longer exists locally.");
    return {
      head: head.stdout.trim(),
      target: target.stdout.trim(),
      branch: symbolicHead.exitCode === 0 ? symbolicHead.stdout.trim() : undefined,
    };
  }

  private async inspectComparison(
    repo: GitRepository,
    targetRef: string,
    signal?: AbortSignal,
  ): Promise<GitComparison> {
    await this.validateComparisonTarget(repo, targetRef, signal);
    for (let attempt = 0; attempt < 2; attempt += 1) {
      const before = await this.comparisonRefs(repo, targetRef, signal);
      const mergeBaseResult = await this.run(repo.cwd, ["merge-base", before.target, before.head], {
        allowExitCodes: [1],
        signal,
      });
      if (mergeBaseResult.exitCode !== 0) {
        throw new GitServiceError("invalid_ref", "These branches do not share a common commit.");
      }
      const mergeBase = mergeBaseResult.stdout.trim();
      const [counts, names, numstat] = await Promise.all([
        this.run(
          repo.cwd,
          ["rev-list", "--left-right", "--count", `${before.target}...${before.head}`],
          { signal },
        ),
        this.run(
          repo.cwd,
          [
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--name-status",
            "-z",
            "--find-renames",
            "--relative",
            `${mergeBase}..${before.head}`,
            "--",
            ".",
          ],
          { signal },
        ),
        this.run(
          repo.cwd,
          [
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--numstat",
            "-z",
            "--find-renames",
            "--relative",
            `${mergeBase}..${before.head}`,
            "--",
            ".",
          ],
          { signal },
        ),
      ]);
      const after = await this.comparisonRefs(repo, targetRef, signal);
      if (before.head !== after.head || before.target !== after.target) continue;
      const files = parseGitNameStatus(names.stdout);
      const stats = new Map(
        parseGitNumstat(numstat.stdout).map((entry) => [entry.path, entry] as const),
      );
      files.forEach((file) => {
        const stat = stats.get(file.path);
        if (!stat) return;
        file.additions = stat.additions;
        file.deletions = stat.deletions;
        file.binary = stat.binary;
      });
      const [behindText = "0", aheadText = "0"] = counts.stdout.trim().split(/\s+/);
      const summary = reviewSummary(files, {
        stagedFiles: 0,
        unstagedFiles: 0,
        conflictedFiles: 0,
      });
      const targetLabel = targetRef.replace(/^refs\/heads\//, "").replace(/^refs\/remotes\//, "");
      const snapshot = createHash("sha256")
        .update(
          [before.head, before.target, targetRef, mergeBase, JSON.stringify(files)].join("\u0000"),
        )
        .digest("hex");
      return {
        currentBranch: before.branch,
        expectedHead: before.head,
        expectedTarget: before.target,
        targetRef,
        targetLabel,
        mergeBase,
        ahead: Number(aheadText) || 0,
        behind: Number(behindText) || 0,
        files,
        summary,
        snapshot,
        remoteState: "local-ref",
      };
    }
    throw new GitServiceError(
      "stale_snapshot",
      "The branch moved while Aiden prepared this comparison. Refresh and try again.",
    );
  }

  async compare(cwd: string, targetRef: string, signal?: AbortSignal): Promise<GitComparison> {
    return this.displayRead(
      cwd,
      JSON.stringify(["compare", targetRef]),
      signal,
      async (discovered, signal) => {
        const repo = this.requireRepository(discovered);
        return this.stableRead(repo, () => this.inspectComparison(repo, targetRef, signal), signal);
      },
    );
  }

  async comparisonDiff(
    cwd: string,
    input: GitComparisonDiffInput,
    signal?: AbortSignal,
  ): Promise<GitFileDiff> {
    for (const value of [input.expectedHead, input.expectedTarget, input.mergeBase]) {
      if (!/^[0-9a-f]{40,64}$/.test(value)) {
        throw new GitServiceError(
          "invalid_input",
          "Refresh the branch comparison before opening this diff.",
        );
      }
    }
    if (
      input.targetRef.includes("\u0000") ||
      (!input.targetRef.startsWith("refs/heads/") && !input.targetRef.startsWith("refs/remotes/"))
    ) {
      throw new GitServiceError("invalid_ref", "Choose a local or last-fetched branch to compare.");
    }
    if (signal?.aborted) throw new GitServiceError("aborted", "Git operation was cancelled.");
    const callerSignal = signal ?? new AbortController().signal;
    const repo = this.requireRepository(await this.resolveRepositoryForRead(cwd, callerSignal));
    lexicalWorkspacePath(repo.cwd, input.path);
    const file = await this.stableRead(
      repo,
      async () => {
        const [valid, head, target, mergeBaseResult, names] = await Promise.all([
          this.run(repo.cwd, ["check-ref-format", input.targetRef], {
            allowExitCodes: [1],
            signal,
          }),
          this.run(repo.cwd, ["rev-parse", "--verify", "HEAD"], {
            allowExitCodes: [128],
            signal,
          }),
          this.run(repo.cwd, ["show-ref", "--verify", "--hash", input.targetRef], {
            allowExitCodes: [1],
            signal,
          }),
          this.run(repo.cwd, ["merge-base", input.expectedTarget, input.expectedHead], {
            allowExitCodes: [1, 128],
            signal,
          }),
          this.run(
            repo.cwd,
            [
              "diff",
              "--no-ext-diff",
              "--no-textconv",
              "--name-status",
              "-z",
              "--find-renames",
              "--relative",
              `${input.mergeBase}..${input.expectedHead}`,
              "--",
              ".",
            ],
            { allowExitCodes: [128], signal },
          ),
        ]);
        if (valid.exitCode !== 0) {
          throw new GitServiceError(
            "invalid_ref",
            "Choose a valid local or last-fetched branch to compare.",
          );
        }
        if (head.exitCode !== 0) {
          throw new GitServiceError("unborn", "Create the first commit before comparing branches.");
        }
        if (target.exitCode !== 0) {
          throw new GitServiceError(
            "invalid_ref",
            "That comparison branch no longer exists locally.",
          );
        }
        const currentHead = head.stdout.trim();
        const currentTarget = target.stdout.trim();
        if (currentHead !== input.expectedHead || currentTarget !== input.expectedTarget) {
          throw new GitServiceError(
            "stale_snapshot",
            "The comparison changed. Refresh before opening this diff.",
          );
        }
        if (mergeBaseResult.exitCode !== 0) {
          throw new GitServiceError("invalid_ref", "These branches do not share a common commit.");
        }
        if (mergeBaseResult.stdout.trim() !== input.mergeBase) {
          throw new GitServiceError(
            "stale_snapshot",
            "The comparison changed. Refresh before opening this diff.",
          );
        }
        if (names.exitCode !== 0) {
          throw new GitServiceError("command_failed", publicGitMessage(names.stderr, repo.cwd));
        }
        const files = parseGitNameStatus(names.stdout);
        const matched = files.find((candidate) => candidate.path === input.path);
        if (!matched) {
          throw new GitServiceError(
            "stale_snapshot",
            "That file is no longer part of this comparison.",
          );
        }
        return matched;
      },
      signal,
    );
    const pathspecs = file.previousPath ? [file.previousPath, file.path] : [file.path];
    pathspecs.forEach((pathspec) => lexicalWorkspacePath(repo.cwd, pathspec));
    const result = await this.run(
      repo.cwd,
      [
        "diff",
        "--no-ext-diff",
        "--no-textconv",
        "--no-color",
        "--find-renames",
        "--unified=3",
        "--relative",
        `${input.mergeBase}..${input.expectedHead}`,
        "--",
        ...pathspecs,
      ],
      { signal, allowTruncatedOutput: true },
    );
    const binary = /^(?:Binary files .* differ|GIT binary patch)$/mu.test(result.stdout);
    return {
      path: input.path,
      patch: result.stdout,
      binary,
      truncated: result.truncated === true,
    };
  }

  private async validateBranchName(repo: GitRepository, name: string): Promise<void> {
    const result = await this.run(repo.cwd, ["check-ref-format", "--branch", name], {
      allowExitCodes: [1, 128],
    });
    if (result.exitCode !== 0)
      throw new GitServiceError("invalid_ref", "Enter a valid Git branch name.");
  }

  private async requireHead(repo: GitRepository): Promise<string> {
    const head = await this.run(repo.cwd, ["rev-parse", "--verify", "HEAD"], {
      allowExitCodes: [128],
    });
    if (head.exitCode !== 0) {
      throw new GitServiceError(
        "unborn",
        "Create the repository's first commit before creating another branch or worktree.",
      );
    }
    return head.stdout.trim();
  }

  /** Resolve a fully qualified ref (or full commit) to the commit a worktree starts at. */
  private async requireStartCommit(
    repo: GitRepository,
    startPoint: string,
    signal?: AbortSignal,
  ): Promise<string> {
    if (startPoint === "HEAD") return this.requireHead(repo);
    if (!/^(?:refs\/(?:heads|remotes)\/\S+|[0-9a-f]{40}|[0-9a-f]{64})$/u.test(startPoint)) {
      throw new GitServiceError("invalid_ref", "The worktree base is not a branch or commit.");
    }
    const resolved = await this.run(
      repo.cwd,
      ["rev-parse", "--verify", "--quiet", `${startPoint}^{commit}`],
      { allowExitCodes: [1, 128], signal },
    );
    const commit = resolved.stdout.trim();
    if (resolved.exitCode !== 0 || !/^[0-9a-f]{40}(?:[0-9a-f]{24})?$/u.test(commit)) {
      throw new GitServiceError("invalid_ref", "The worktree base no longer exists.");
    }
    return commit;
  }

  private async optionalCommit(
    repo: GitRepository,
    ref: string,
    signal?: AbortSignal,
  ): Promise<string | undefined> {
    const result = await this.run(
      repo.cwd,
      ["rev-parse", "--verify", "--quiet", `${ref}^{commit}`],
      {
        allowExitCodes: [1, 128],
        signal,
      },
    );
    const commit = result.stdout.trim();
    return result.exitCode === 0 && commit ? commit : undefined;
  }

  private async configuredRemotes(repo: GitRepository, signal?: AbortSignal): Promise<string[]> {
    const result = await this.run(repo.cwd, ["remote"], { signal });
    return result.stdout
      .split(/\r?\n/u)
      .map((value) => value.trim())
      .filter(Boolean);
  }

  /**
   * Validate a base the user chose for a new worktree: a local branch, a
   * remote-tracking branch (`origin/main`), or `HEAD`. Also reports the remote
   * branch it can be fetched from: the local branch's upstream, else
   * `origin/<branch>` when that tracking branch exists.
   */
  async resolveWorktreeBase(
    cwd: string,
    baseRef: string,
    signal?: AbortSignal,
  ): Promise<GitWorktreeBase> {
    const repo = this.requireRepository(await this.repository(cwd, signal));
    if (baseRef === "HEAD") {
      return { ref: "HEAD", name: "HEAD", commit: await this.requireHead(repo) };
    }
    // Reject obvious invalid/glob/empty/slash-terminated refs before passing
    // patterns to `for-each-ref`.
    const hasControlOrGlob = (value: string): boolean => {
      for (let i = 0; i < value.length; i += 1) {
        const code = value.charCodeAt(i);
        if (code <= 0x1f || code === 0x7f) return true;
      }
      return /[*?[\]\\]/u.test(value);
    };
    if (!baseRef || baseRef.endsWith("/") || hasControlOrGlob(baseRef)) {
      await this.validateBranchName(repo, baseRef);
    }
    const localRef = `refs/heads/${baseRef}`;
    const remoteRef = `refs/remotes/${baseRef}`;
    const originRef = `refs/remotes/origin/${baseRef}`;
    interface ResolvedRefEntry {
      commit: string;
      objectType: string;
      remote: string;
      remoteRef: string;
      trackingRef: string;
    }
    const exactRefs = new Map<string, ResolvedRefEntry>();
    const streamExactRefs = async (): Promise<void> => {
      // `for-each-ref` treats arguments as path-component prefixes (e.g.
      // `baseRef = "origin"` matches all `refs/remotes/origin/*`). Streaming
      // line-by-line prevents large prefix matches from hitting `maxBufferBytes`.
      let carry: Buffer = Buffer.alloc(0);
      const parseLine = (line: string) => {
        const trimmed = line.endsWith("\r") ? line.slice(0, -1) : line;
        if (!trimmed) return;
        const [
          refname = "",
          commit = "",
          objectType = "",
          remote = "",
          upstreamRemoteRef = "",
          trackingRef = "",
        ] = trimmed.split("\u0000");
        if (refname === localRef || refname === remoteRef || refname === originRef) {
          exactRefs.set(refname, {
            commit,
            objectType,
            remote,
            remoteRef: upstreamRemoteRef,
            trackingRef,
          });
        }
      };
      await this.run(
        repo.cwd,
        [
          "for-each-ref",
          "--format=%(refname)%00%(objectname)%00%(objecttype)%00%(upstream:remotename)%00%(upstream:remoteref)%00%(upstream)",
          localRef,
          remoteRef,
          originRef,
        ],
        {
          signal,
          onStdoutChunk: (chunk) => {
            const buf = carry.length > 0 ? Buffer.concat([carry, chunk]) : chunk;
            let start = 0;
            while (start < buf.length) {
              const nl = buf.indexOf(0x0a, start);
              if (nl === -1) break;
              parseLine(buf.subarray(start, nl).toString("utf8"));
              start = nl + 1;
            }
            carry = start < buf.length ? Buffer.from(buf.subarray(start)) : Buffer.alloc(0);
            if (carry.length > this.maxBufferBytes) {
              throw new GitServiceError(
                "output_limit",
                "Git produced more output than Aiden can safely process.",
              );
            }
          },
        },
      );
      if (carry.length > 0) parseLine(carry.toString("utf8"));
    };
    const [validResult, remotesResult, refsResult] = await Promise.allSettled([
      this.validateBranchName(repo, baseRef),
      this.configuredRemotes(repo, signal),
      streamExactRefs(),
    ]);
    // Always preserve `invalid_ref` precedence from `validateBranchName`.
    if (validResult.status === "rejected") throw validResult.reason;
    if (remotesResult.status === "rejected") throw remotesResult.reason;
    if (refsResult.status === "rejected") throw refsResult.reason;
    const remotes = remotesResult.value;
    const resolveCommit = async (ref: string): Promise<string | undefined> => {
      const entry = exactRefs.get(ref);
      if (!entry) return undefined;
      if (entry.objectType === "commit" && GIT_OBJECT_ID.test(entry.commit)) {
        return entry.commit;
      }
      return this.optionalCommit(repo, ref, signal);
    };

    const localEntry = exactRefs.get(localRef);
    const localCommit = await resolveCommit(localRef);
    if (localCommit) {
      let resolvedUpstream: GitWorktreeBaseUpstream | undefined;
      if (
        localEntry &&
        remotes.includes(localEntry.remote) &&
        localEntry.remoteRef.startsWith("refs/heads/") &&
        localEntry.trackingRef.startsWith("refs/remotes/")
      ) {
        resolvedUpstream = {
          remote: localEntry.remote,
          branch: localEntry.remoteRef.slice("refs/heads/".length),
          trackingRef: localEntry.trackingRef,
        };
      } else if (remotes.includes("origin") && (await resolveCommit(originRef))) {
        resolvedUpstream = {
          remote: "origin",
          branch: baseRef,
          trackingRef: originRef,
        };
      }
      return {
        ref: localRef,
        name: baseRef,
        commit: localCommit,
        ...(resolvedUpstream ? { upstream: resolvedUpstream } : {}),
      };
    }
    const remoteCommit = await resolveCommit(remoteRef);
    if (!remoteCommit) {
      throw new GitServiceError("invalid_ref", `Branch “${baseRef}” does not exist.`);
    }
    const remote = remotes
      .filter((name) => baseRef.startsWith(`${name}/`) && baseRef.length > name.length + 1)
      .sort((left, right) => right.length - left.length)[0];
    return {
      ref: remoteRef,
      name: baseRef,
      commit: remoteCommit,
      ...(remote
        ? { upstream: { remote, branch: baseRef.slice(remote.length + 1), trackingRef: remoteRef } }
        : {}),
    };
  }

  /**
   * Fetch one branch from its remote (no tags, submodules, hooks, or
   * background maintenance) and return the updated tracking commit. A
   * deliberate network action, run only for an explicit "from origin" send.
   */
  async fetchWorktreeBase(
    cwd: string,
    upstream: GitWorktreeBaseUpstream,
    signal?: AbortSignal,
  ): Promise<string> {
    const repo = this.requireRepository(await this.repository(cwd, signal));
    const [remotes] = await Promise.all([
      this.configuredRemotes(repo, signal),
      this.validateBranchName(repo, upstream.branch),
    ]);
    if (!remotes.includes(upstream.remote)) {
      throw new GitServiceError("invalid_ref", `Remote “${upstream.remote}” is not configured.`);
    }
    if (!upstream.trackingRef.startsWith("refs/remotes/")) {
      throw new GitServiceError("invalid_ref", "The remote-tracking branch is invalid.");
    }
    try {
      await this.run(
        repo.cwd,
        [
          "fetch",
          "--no-tags",
          "--no-recurse-submodules",
          "--no-write-fetch-head",
          "--",
          upstream.remote,
          `refs/heads/${upstream.branch}`,
        ],
        {
          hooksDisabled: true,
          mutation: true,
          signal,
          timeoutMs: this.pushTimeoutMs,
          extraConfig: [
            ["protocol.ext.allow", "never"],
            ["maintenance.auto", "false"],
            ["gc.auto", "0"],
          ],
        },
      );
    } finally {
      // The fetch may have moved remote-tracking refs other reads cached.
      this.invalidate(repo.commonDir);
    }
    const commit = await this.optionalCommit(repo, upstream.trackingRef, signal);
    if (!commit) {
      throw new GitServiceError(
        "invalid_ref",
        `Fetched ${upstream.remote}/${upstream.branch}, but its remote-tracking branch is missing.`,
      );
    }
    return commit;
  }

  /**
   * Roll back a managed worktree that an interrupted creation left registered
   * but never saved as a workspace. Only a registration on `branch` carrying
   * `ownershipToken`, still at `createdFromHead` and clean, is removed (with its
   * unchanged branch); anything else is left alone. A partially provisioned
   * checkout is preserved and reported as an error.
   */
  async rollbackOwnedWorktree(
    cwd: string,
    branch: string,
    ownershipToken: string,
    createdFromHead: string,
  ): Promise<GitOwnedWorktreeRecovery> {
    const repo = this.requireRepository(await this.repository(cwd));
    await this.validateBranchName(repo, branch);
    const token = this.validatedWorktreeOwnershipToken(ownershipToken);
    return this.enqueueMutation(repo.commonDir, async () => {
      const candidates = (await this.inspectWorktrees(repo, repo.cwd)).filter(
        (worktree) => worktree.branch === branch && !worktree.bare,
      );
      for (const candidate of candidates) {
        let worktreeGitDir: string;
        try {
          const gitDir = await this.run(candidate.path, [
            "rev-parse",
            "--path-format=absolute",
            "--git-dir",
          ]);
          worktreeGitDir = this.validatedWorktreeGitDir(
            repo,
            await fs.realpath(gitDir.stdout.trim()),
          );
          const marker = await fs.readFile(
            path.join(worktreeGitDir, WORKTREE_OWNER_MARKER),
            "utf8",
          );
          if (marker.trim() !== token) continue;
        } catch {
          continue;
        }
        const checkout = await fs.lstat(candidate.path);
        const rollbackError = await this.rollbackCreatedWorktree(
          repo,
          candidate.path,
          branch,
          createdFromHead,
          true,
          {
            worktreeGitDir,
            ownershipToken: token,
            worktreeDevice: checkout.dev,
            worktreeInode: checkout.ino,
          },
        );
        if (rollbackError instanceof GitPreservedWorktreeError) throw rollbackError;
        if (rollbackError) {
          throw new GitServiceError(
            "command_failed",
            "An interrupted worktree from an earlier attempt could not be rolled back.",
            rollbackError,
          );
        }
        return "rolled-back";
      }
      return "absent";
    });
  }

  /** Every local branch name, for picking a free worktree branch name. */
  async localBranchNames(cwd: string, signal?: AbortSignal): Promise<string[]> {
    const repo = this.requireRepository(await this.repository(cwd, signal));
    const result = await this.run(
      repo.cwd,
      ["for-each-ref", "--format=%(refname:strip=2)%00", "refs/heads"],
      { signal },
    );
    return result.stdout
      .split("\u0000")
      .map((value) => value.trim())
      .filter(Boolean);
  }

  async checkout(cwd: string, name: string, signal?: AbortSignal): Promise<void> {
    const repo = this.requireRepository(await this.repository(cwd));
    await this.validateBranchName(repo, name);
    await this.enqueueMutation(repo.commonDir, async () => {
      const exists = await this.run(
        repo.cwd,
        ["show-ref", "--verify", "--quiet", `refs/heads/${name}`],
        {
          allowExitCodes: [1],
        },
      );
      if (exists.exitCode !== 0)
        throw new GitServiceError("invalid_ref", `Local branch “${name}” no longer exists.`);
      await this.run(repo.cwd, ["switch", "--no-guess", "--", name], {
        mutation: true,
        signal,
      });
    });
  }

  async createBranch(cwd: string, name: string, signal?: AbortSignal): Promise<void> {
    const repo = this.requireRepository(await this.repository(cwd));
    await this.validateBranchName(repo, name);
    await this.enqueueMutation(repo.commonDir, async () => {
      await this.requireHead(repo);
      await this.run(repo.cwd, ["switch", "-c", name, "--"], {
        mutation: true,
        signal,
      });
    });
  }

  private async inspectWorktrees(
    repo: GitRepository,
    currentPath: string,
    signal?: AbortSignal,
  ): Promise<GitWorktree[]> {
    const result = await this.run(repo.cwd, ["worktree", "list", "--porcelain", "-z"], {
      signal,
    });
    return parseGitWorktrees(result.stdout, currentPath);
  }

  async worktrees(cwd: string, signal?: AbortSignal): Promise<GitWorktree[]> {
    const repo = this.requireRepository(await this.repository(cwd, signal));
    return this.stableRead(repo, () => this.inspectWorktrees(repo, repo.topLevel, signal), signal);
  }

  private validatedWorktreeGitDir(repo: GitRepository, value: string): string {
    const candidate = path.resolve(value);
    const registrationsRoot = path.resolve(repo.commonDir, "worktrees");
    if (path.dirname(candidate) !== registrationsRoot || path.basename(candidate).length === 0) {
      throw new GitServiceError("command_failed", "The managed worktree identity is invalid.");
    }
    return candidate;
  }

  private validatedWorktreeOwnershipToken(value: string): string {
    if (!WORKTREE_OWNER_TOKEN.test(value)) {
      throw new GitServiceError("command_failed", "The managed worktree ownership is invalid.");
    }
    return value;
  }

  private async persistWorktreeOwnership(
    worktreeGitDir: string,
    ownershipToken: string,
  ): Promise<void> {
    const token = this.validatedWorktreeOwnershipToken(ownershipToken);
    const markerPath = path.join(worktreeGitDir, WORKTREE_OWNER_MARKER);
    const handle = await fs.open(markerPath, "wx", 0o600);
    try {
      await handle.writeFile(`${token}\n`, "utf8");
      await handle.sync();
    } finally {
      await handle.close();
    }
    const directory = await fs.open(worktreeGitDir, "r");
    try {
      await directory.sync();
    } finally {
      await directory.close();
    }
  }

  private async managedWorktreeRegistration(
    repo: GitRepository,
    worktrees: readonly GitWorktree[],
    worktreePath: string,
    branch: string,
    worktreeGitDir?: string,
    ownershipToken?: string,
  ): Promise<GitWorktree | undefined> {
    // New records carry a marker inside Git's administrative directory. The
    // directory survives a legitimate move, while Git removes the marker when
    // the original registration is removed—even if it later reuses the same
    // administrative path for a replacement checkout.
    if (worktreeGitDir || ownershipToken) {
      if (!worktreeGitDir || !ownershipToken) {
        throw new GitServiceError(
          "command_failed",
          "The managed worktree ownership could not be verified.",
        );
      }
      const candidate = this.validatedWorktreeGitDir(repo, worktreeGitDir);
      const expectedToken = this.validatedWorktreeOwnershipToken(ownershipToken);
      try {
        const ownerPath = path.join(candidate, WORKTREE_OWNER_MARKER);
        const [directory, gitMarker, ownerMarker] = await Promise.all([
          fs.lstat(candidate),
          fs.lstat(path.join(candidate, "gitdir")),
          fs.lstat(ownerPath),
        ]);
        if (
          !directory.isDirectory() ||
          directory.isSymbolicLink() ||
          !gitMarker.isFile() ||
          gitMarker.isSymbolicLink() ||
          gitMarker.size <= 0 ||
          gitMarker.size > 4_096 ||
          !ownerMarker.isFile() ||
          ownerMarker.isSymbolicLink() ||
          ownerMarker.size <= 0 ||
          ownerMarker.size > 128
        ) {
          throw new GitServiceError(
            "command_failed",
            "The managed worktree identity could not be verified.",
          );
        }
        const [gitFileContents, actualToken] = await Promise.all([
          fs.readFile(path.join(candidate, "gitdir"), "utf8"),
          fs.readFile(ownerPath, "utf8"),
        ]);
        if (actualToken.trim() !== expectedToken) {
          throw new GitServiceError(
            "command_failed",
            "The managed worktree ownership could not be verified.",
          );
        }
        const gitFile = gitFileContents.trim();
        if (path.basename(gitFile) !== ".git") {
          throw new GitServiceError(
            "command_failed",
            "The managed worktree identity could not be verified.",
          );
        }
        const absoluteGitFile = path.isAbsolute(gitFile)
          ? path.resolve(gitFile)
          : path.resolve(candidate, gitFile);
        const registeredPath = path.dirname(absoluteGitFile);
        return worktrees.find(
          (worktree) => path.resolve(worktree.path) === path.resolve(registeredPath),
        );
      } catch (error) {
        if ((error as NodeJS.ErrnoException).code === "ENOENT") return undefined;
        throw error;
      }
    }

    const staleIdentityMatch = worktrees.find(
      (worktree) =>
        path.resolve(worktree.path) === path.resolve(worktreePath) || worktree.branch === branch,
    );
    if (staleIdentityMatch) return staleIdentityMatch;

    // Legacy records predate the stable Git administrative identity. When any
    // linked checkout remains after both stale hints changed, preserve ownership
    // rather than guessing that an irreversible deletion completed.
    return worktrees.find(
      (worktree) => !worktree.bare && path.resolve(worktree.path) !== path.resolve(repo.topLevel),
    );
  }

  private async worktreeAdministrativeRegistrationExists(
    repo: GitRepository,
    worktrees: readonly GitWorktree[],
    worktreeGitDir: string,
  ): Promise<boolean> {
    const candidate = this.validatedWorktreeGitDir(repo, worktreeGitDir);
    try {
      const directory = await fs.lstat(candidate);
      const gitMarkerPath = path.join(candidate, "gitdir");
      const gitMarker = await fs.lstat(gitMarkerPath);
      if (
        !directory.isDirectory() ||
        directory.isSymbolicLink() ||
        !gitMarker.isFile() ||
        gitMarker.isSymbolicLink() ||
        gitMarker.size <= 0 ||
        gitMarker.size > 4_096
      ) {
        throw new GitServiceError(
          "command_failed",
          "The managed worktree administrative identity could not be verified.",
        );
      }
      const gitFile = (await fs.readFile(gitMarkerPath, "utf8")).trim();
      if (path.basename(gitFile) !== ".git") {
        throw new GitServiceError(
          "command_failed",
          "The managed worktree administrative identity could not be verified.",
        );
      }
      const absoluteGitFile = path.isAbsolute(gitFile)
        ? path.resolve(gitFile)
        : path.resolve(candidate, gitFile);
      const registeredPath = path.dirname(absoluteGitFile);
      return worktrees.some(
        (worktree) => path.resolve(worktree.path) === path.resolve(registeredPath),
      );
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") return false;
      throw error;
    }
  }

  async managedWorktreeRegistered(
    cwd: string,
    worktreePath: string,
    branch: string,
    worktreeGitDir?: string,
    ownershipToken?: string,
  ): Promise<boolean> {
    const repo = this.requireRepository(await this.repository(cwd));
    return this.stableRead(repo, async () => {
      const worktrees = await this.inspectWorktrees(repo, repo.cwd);
      const registered = await this.managedWorktreeRegistration(
        repo,
        worktrees,
        worktreePath,
        branch,
        worktreeGitDir,
        ownershipToken,
      );
      if (registered) return true;
      if (
        worktreeGitDir &&
        ownershipToken &&
        ((await this.worktreeAdministrativeRegistrationExists(repo, worktrees, worktreeGitDir)) ||
          worktrees.some(
            (worktree) =>
              path.resolve(worktree.path) === path.resolve(worktreePath) ||
              worktree.branch === branch,
          ))
      ) {
        throw new GitServiceError(
          "command_failed",
          "The managed worktree remains registered, but Aiden ownership could not be verified.",
        );
      }
      return false;
    });
  }

  private async readBoundedNoFollowFile(
    filePath: string,
    maxBytes: number,
  ): Promise<{ ok: true; text: string } | { ok: false; code?: string }> {
    let handle: fs.FileHandle | undefined;
    try {
      handle = await fs.open(filePath, NO_FOLLOW_READ_FLAGS);
      const stat = await handle.stat();
      if (!stat.isFile() || stat.size <= 0 || stat.size > maxBytes) {
        return { ok: false };
      }
      const buffer = Buffer.alloc(stat.size + 1);
      const { bytesRead } = await handle.read(buffer, 0, buffer.length, 0);
      if (bytesRead !== stat.size) return { ok: false };
      return { ok: true, text: buffer.subarray(0, bytesRead).toString("utf8") };
    } catch (error) {
      return { ok: false, code: (error as NodeJS.ErrnoException).code };
    } finally {
      await handle?.close().catch(() => undefined);
    }
  }

  private async resolveCommonDirPureFs(cwd: string): Promise<string | undefined> {
    try {
      const canonicalCwd = await fs.realpath(cwd);
      const dotGit = path.join(canonicalCwd, ".git");
      const dotGitStat = await fs.lstat(dotGit);
      let gitDir: string;
      if (dotGitStat.isDirectory() && !dotGitStat.isSymbolicLink()) {
        gitDir = dotGit;
      } else if (dotGitStat.isFile() && !dotGitStat.isSymbolicLink()) {
        const read = await this.readBoundedNoFollowFile(dotGit, 4_096);
        if (!read.ok) return undefined;
        const match = /^gitdir:\s*(.+)$/u.exec(read.text.trim());
        if (!match) return undefined;
        gitDir = path.isAbsolute(match[1]!)
          ? path.resolve(match[1]!)
          : path.resolve(canonicalCwd, match[1]!);
      } else {
        return undefined;
      }
      const canonicalGitDir = await fs.realpath(gitDir);
      const commondirPath = path.join(canonicalGitDir, "commondir");
      const commondirRead = await this.readBoundedNoFollowFile(commondirPath, 4_096);
      if (commondirRead.ok) {
        const rawCommon = commondirRead.text.trim();
        if (!rawCommon) return undefined;
        const resolvedCommon = path.isAbsolute(rawCommon)
          ? rawCommon
          : path.resolve(canonicalGitDir, rawCommon);
        return await fs.realpath(resolvedCommon);
      }
      if (commondirRead.code === "ENOENT") {
        const headStat = await fs.lstat(path.join(canonicalGitDir, "HEAD"));
        if (!headStat.isFile() || headStat.isSymbolicLink()) return undefined;
        return canonicalGitDir;
      }
      return undefined;
    } catch {
      return undefined;
    }
  }

  private async branchRefExistsPureFs(
    commonDir: string,
    branch: string,
  ): Promise<boolean | "fallback"> {
    if (
      !branch ||
      branch.includes("\u0000") ||
      branch.includes("..") ||
      branch.startsWith("/") ||
      branch.endsWith("/")
    ) {
      return false;
    }
    // Reftable repositories do not store branches under `refs/heads` or `packed-refs`.
    try {
      const reftableStat = await fs.lstat(path.join(commonDir, "reftable"));
      if (reftableStat.isDirectory()) return "fallback";
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== "ENOENT") return "fallback";
    }
    const refParts = branch.split("/");
    if (refParts.some((part) => !part || part === "." || part === "..")) return false;
    const looseRefPath = path.join(commonDir, "refs", "heads", ...refParts);
    const looseRead = await this.readBoundedNoFollowFile(looseRefPath, 512);
    if (looseRead.ok && looseRead.text.trim().length > 0) return true;
    if (!looseRead.ok && looseRead.code !== "ENOENT") return false;

    const packedRefsPath = path.join(commonDir, "packed-refs");
    const packedRead = await this.readBoundedNoFollowFile(packedRefsPath, 16 * 1024 * 1024);
    if (!packedRead.ok) {
      return packedRead.code === "ENOENT" ? false : "fallback";
    }
    const targetSuffix = ` refs/heads/${branch}`;
    for (const line of packedRead.text.split(/\r?\n/u)) {
      if (!line || line.startsWith("#") || line.startsWith("^")) continue;
      if (line.endsWith(targetSuffix)) {
        const spaceIndex = line.indexOf(" ");
        if (spaceIndex >= 40 && line.slice(spaceIndex) === targetSuffix) return true;
      }
    }
    return false;
  }

  private async managedWorktreeUsablePureFs(
    commonDir: string,
    worktreePath: string,
    branch: string,
    worktreeGitDir: string,
    ownershipToken: string,
    worktreeDevice: number,
    worktreeInode: number,
  ): Promise<boolean | "fallback"> {
    while (this.mutations.has(commonDir)) {
      await this.mutations.get(commonDir);
    }
    const epoch = this.mutationEpochs.get(commonDir) ?? 0;
    const epochChanged = () =>
      this.mutations.has(commonDir) || (this.mutationEpochs.get(commonDir) ?? 0) !== epoch;

    const registrationsRoot = path.resolve(commonDir, "worktrees");
    const resolvedGitDir = path.resolve(worktreeGitDir);
    let canonicalAdminDir: string;
    try {
      const adminStat = await fs.lstat(resolvedGitDir);
      if (!adminStat.isDirectory() || adminStat.isSymbolicLink()) {
        return epochChanged() ? "fallback" : false;
      }
      canonicalAdminDir = await fs.realpath(resolvedGitDir);
    } catch {
      return epochChanged() ? "fallback" : false;
    }
    if (
      path.dirname(canonicalAdminDir) !== registrationsRoot ||
      path.basename(canonicalAdminDir).length === 0
    ) {
      return epochChanged() ? "fallback" : false;
    }

    const ownerPath = path.join(canonicalAdminDir, WORKTREE_OWNER_MARKER);
    const gitdirPath = path.join(canonicalAdminDir, "gitdir");
    const commondirPath = path.join(canonicalAdminDir, "commondir");
    const headPath = path.join(canonicalAdminDir, "HEAD");
    // Per-worktree config (e.g. `core.bare`, `core.worktree`) must be evaluated by Git.
    try {
      await fs.lstat(path.join(canonicalAdminDir, "config.worktree"));
      return "fallback";
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== "ENOENT") return "fallback";
    }
    try {
      const [ownerRead, gitdirRead, commondirRead, headRead] = await Promise.all([
        this.readBoundedNoFollowFile(ownerPath, 128),
        this.readBoundedNoFollowFile(gitdirPath, 4_096),
        this.readBoundedNoFollowFile(commondirPath, 4_096),
        this.readBoundedNoFollowFile(headPath, 4_096),
      ]);
      if (!ownerRead.ok || !gitdirRead.ok || !commondirRead.ok || !headRead.ok) {
        return epochChanged() ? "fallback" : false;
      }
      if (ownerRead.text.trim() !== ownershipToken) return epochChanged() ? "fallback" : false;
      if (headRead.text.trim() !== `ref: refs/heads/${branch}`) {
        return epochChanged() ? "fallback" : false;
      }

      const commonTarget = commondirRead.text.trim();
      const resolvedCommon = path.isAbsolute(commonTarget)
        ? commonTarget
        : path.resolve(canonicalAdminDir, commonTarget);
      if ((await fs.realpath(resolvedCommon)) !== commonDir) {
        return epochChanged() ? "fallback" : false;
      }

      const gitFile = gitdirRead.text.trim();
      if (path.basename(gitFile) !== ".git") return epochChanged() ? "fallback" : false;
      const absoluteGitFile = path.isAbsolute(gitFile)
        ? path.resolve(gitFile)
        : path.resolve(canonicalAdminDir, gitFile);
      const registeredPath = path.dirname(absoluteGitFile);
      if (path.resolve(registeredPath) !== path.resolve(worktreePath)) {
        return epochChanged() ? "fallback" : false;
      }

      const refExists = await this.branchRefExistsPureFs(commonDir, branch);
      if (refExists === "fallback") return "fallback";
      if (!refExists) return epochChanged() ? "fallback" : false;

      const checkoutOk = await this.managedWorktreeCheckoutMatches(
        worktreePath,
        canonicalAdminDir,
        worktreeDevice,
        worktreeInode,
      );
      if (epochChanged()) return "fallback";
      return checkoutOk;
    } catch {
      return epochChanged() ? "fallback" : false;
    }
  }

  async managedWorktreeUsable(
    cwd: string,
    worktreePath: string,
    branch: string,
    worktreeGitDir?: string,
    ownershipToken?: string,
    worktreeDevice?: number,
    worktreeInode?: number,
  ): Promise<boolean> {
    // Capability admission is deliberately stricter than deletion recovery:
    // no legacy inference, moved checkout, or branch drift may inherit a
    // persisted workspace's file, terminal, or generation authority.
    if (
      !worktreeGitDir ||
      !ownershipToken ||
      !WORKTREE_OWNER_TOKEN.test(ownershipToken) ||
      !Number.isSafeInteger(worktreeDevice) ||
      !Number.isSafeInteger(worktreeInode)
    ) {
      return false;
    }
    // Use the 0-spawn pure-FS fast path only while Git's verified routing &
    // include-free config proof (repo-local, global, and system) for `cwd` is
    // still current. Any external config edit or `[include]` / `[includeIf]`
    // directive falls back to Git discovery and fails closed.
    const canonicalCwd = await fs.realpath(cwd).catch(() => undefined);
    const verified = canonicalCwd ? this.verifiedRepoIdentities.get(canonicalCwd) : undefined;
    if (
      canonicalCwd &&
      verified &&
      (await this.isVerifiedRepoIdentityCurrent(canonicalCwd, verified))
    ) {
      const commonDir = await this.resolveCommonDirPureFs(canonicalCwd);
      if (commonDir && commonDir === verified.commonDir) {
        const direct = await this.managedWorktreeUsablePureFs(
          commonDir,
          worktreePath,
          branch,
          worktreeGitDir,
          ownershipToken,
          worktreeDevice!,
          worktreeInode!,
        );
        if (
          direct !== "fallback" &&
          (await this.isVerifiedRepoIdentityCurrent(canonicalCwd, verified))
        ) {
          return direct;
        }
      }
    }
    const repo = this.requireRepository(await this.verifyAdmissionRepository(cwd));
    return this.stableRead(repo, async () => {
      const registered = await this.managedWorktreeRegistration(
        repo,
        await this.inspectWorktrees(repo, repo.cwd),
        worktreePath,
        branch,
        worktreeGitDir,
        ownershipToken,
      );
      if (
        registered === undefined ||
        path.resolve(registered.path) !== path.resolve(worktreePath) ||
        registered.branch !== branch
      ) {
        return false;
      }
      return this.managedWorktreeCheckoutMatches(
        worktreePath,
        worktreeGitDir,
        worktreeDevice!,
        worktreeInode!,
      );
    });
  }

  private async managedWorktreeCheckoutMatches(
    worktreePath: string,
    worktreeGitDir: string,
    worktreeDevice: number,
    worktreeInode: number,
  ): Promise<boolean> {
    try {
      const checkoutGitDir = await this.managedWorktreeCheckoutGitDir(
        worktreePath,
        worktreeDevice,
        worktreeInode,
      );
      if (!checkoutGitDir || checkoutGitDir !== path.resolve(worktreeGitDir)) return false;
      const [canonicalCheckoutGitDir, canonicalRecordedGitDir] = await Promise.all([
        fs.realpath(checkoutGitDir),
        fs.realpath(worktreeGitDir),
      ]);
      return canonicalCheckoutGitDir === canonicalRecordedGitDir;
    } catch {
      return false;
    }
  }

  private async managedWorktreeCheckoutGitDir(
    worktreePath: string,
    worktreeDevice: number,
    worktreeInode: number,
  ): Promise<string | undefined> {
    try {
      const checkout = await fs.lstat(worktreePath);
      const checkoutGitFile = path.join(worktreePath, ".git");
      const gitFileStat = await fs.lstat(checkoutGitFile);
      if (
        !checkout.isDirectory() ||
        checkout.isSymbolicLink() ||
        checkout.dev !== worktreeDevice ||
        checkout.ino !== worktreeInode ||
        !gitFileStat.isFile() ||
        gitFileStat.isSymbolicLink() ||
        gitFileStat.size <= 0 ||
        gitFileStat.size > 4_096
      ) {
        return undefined;
      }
      const contents = (await fs.readFile(checkoutGitFile, "utf8")).trim();
      const match = /^gitdir:\s*(.+)$/u.exec(contents);
      if (!match) return undefined;
      return path.isAbsolute(match[1]!)
        ? path.resolve(match[1]!)
        : path.resolve(worktreePath, match[1]!);
    } catch {
      return undefined;
    }
  }

  private async managedWorktreeCheckoutRootMatches(
    worktreePath: string,
    worktreeDevice: number,
    worktreeInode: number,
  ): Promise<boolean> {
    try {
      const checkout = await fs.lstat(worktreePath);
      return (
        checkout.isDirectory() &&
        !checkout.isSymbolicLink() &&
        checkout.dev === worktreeDevice &&
        checkout.ino === worktreeInode
      );
    } catch {
      return false;
    }
  }

  private managedWorktreeRemovalPaths(
    worktreePath: string,
    worktreeGitDir: string,
    ownershipToken: string,
  ): {
    checkout: string;
    checkoutAuthorization: string;
    gitDir: string;
    gitDirAuthorization: string;
    journal: string;
  } {
    const token = this.validatedWorktreeOwnershipToken(ownershipToken);
    return {
      checkout: path.join(path.dirname(worktreePath), `.aiden-removing-${token}`),
      checkoutAuthorization: path.join(path.dirname(worktreePath), `.aiden-authorizing-${token}`),
      gitDir: path.join(path.dirname(worktreeGitDir), `.aiden-removing-${token}`),
      gitDirAuthorization: path.join(path.dirname(worktreeGitDir), `.aiden-authorizing-${token}`),
      journal: path.join(path.dirname(worktreePath), `.aiden-removing-${token}.json`),
    };
  }

  private async syncDirectory(directoryPath: string): Promise<void> {
    const directory = await fs.open(directoryPath, "r");
    try {
      await directory.sync();
    } finally {
      await directory.close();
    }
  }

  private parsedWorktreeRemovalJournal(value: unknown): GitWorktreeRemovalJournal {
    if (!value || typeof value !== "object" || Array.isArray(value)) {
      throw new GitServiceError(
        "command_failed",
        "The managed worktree deletion journal could not be verified.",
      );
    }
    const journal = value as Partial<GitWorktreeRemovalJournal>;
    const keys = Object.keys(journal).sort();
    const baseKeys = [
      "adminDevice",
      "adminGitdirContents",
      "adminInode",
      "adminManifestDigest",
      "branch",
      "checkoutDevice",
      "checkoutInode",
      "checkoutManifestDigest",
      "checkoutPath",
      "checkoutAuthorization",
      "checkoutQuarantine",
      "createdFromHead",
      "gitDir",
      "gitDirAuthorization",
      "gitDirQuarantine",
      "ownershipToken",
      "phase",
      "repositoryPath",
      "version",
    ].sort();
    const legacyLifecycleKeys = [
      ...baseKeys,
      "deletionMode",
      "provisionedIgnored",
      "snapshotId",
      "snapshotRef",
      "snapshotTree",
    ].sort();
    const lifecycleKeys = [...legacyLifecycleKeys, "snapshotCommit"].sort();
    const keyShape =
      JSON.stringify(keys) === JSON.stringify(baseKeys) && journal.version === 3
        ? 3
        : (JSON.stringify(keys) === JSON.stringify(lifecycleKeys) ||
              JSON.stringify(keys) === JSON.stringify(legacyLifecycleKeys)) &&
            journal.version === 4
          ? 4
          : 0;
    if (
      keyShape === 0 ||
      (journal.phase !== "prepared" &&
        journal.phase !== "quarantined" &&
        journal.phase !== "checkout_cleanup_started" &&
        journal.phase !== "checkout_complete" &&
        journal.phase !== "admin_cleanup_started" &&
        journal.phase !== "needs_review" &&
        journal.phase !== "filesystem_complete") ||
      !Number.isSafeInteger(journal.adminDevice) ||
      !Number.isSafeInteger(journal.adminInode) ||
      !Number.isSafeInteger(journal.checkoutDevice) ||
      !Number.isSafeInteger(journal.checkoutInode) ||
      journal.adminDevice! < 0 ||
      journal.adminInode! < 0 ||
      journal.checkoutDevice! < 0 ||
      journal.checkoutInode! < 0 ||
      typeof journal.adminGitdirContents !== "string" ||
      (journal.adminManifestDigest !== null &&
        (typeof journal.adminManifestDigest !== "string" ||
          !/^[0-9a-f]{64}$/u.test(journal.adminManifestDigest))) ||
      typeof journal.branch !== "string" ||
      (journal.checkoutManifestDigest !== null &&
        (typeof journal.checkoutManifestDigest !== "string" ||
          !/^[0-9a-f]{64}$/u.test(journal.checkoutManifestDigest))) ||
      typeof journal.checkoutPath !== "string" ||
      typeof journal.checkoutAuthorization !== "string" ||
      typeof journal.checkoutQuarantine !== "string" ||
      typeof journal.createdFromHead !== "string" ||
      typeof journal.gitDir !== "string" ||
      typeof journal.gitDirAuthorization !== "string" ||
      typeof journal.gitDirQuarantine !== "string" ||
      typeof journal.ownershipToken !== "string" ||
      typeof journal.repositoryPath !== "string" ||
      !path.isAbsolute(journal.checkoutPath) ||
      !path.isAbsolute(journal.checkoutAuthorization) ||
      !path.isAbsolute(journal.checkoutQuarantine) ||
      !path.isAbsolute(journal.gitDir) ||
      !path.isAbsolute(journal.gitDirAuthorization) ||
      !path.isAbsolute(journal.gitDirQuarantine) ||
      !path.isAbsolute(journal.repositoryPath)
    ) {
      throw new GitServiceError(
        "command_failed",
        "The managed worktree deletion journal could not be verified.",
      );
    }
    if (keyShape === 4) {
      const snapshotConsistent =
        (journal.snapshotId === null) === (journal.snapshotRef === null) &&
        (journal.snapshotId === null) === (journal.snapshotCommit == null) &&
        (journal.snapshotId === null) === (journal.snapshotTree === null);
      if (
        !snapshotConsistent ||
        (journal.deletionMode !== "safe" && journal.deletionMode !== "force") ||
        !Array.isArray(journal.provisionedIgnored) ||
        journal.provisionedIgnored.length > MANAGED_STATUS_PATH_LIMIT ||
        journal.provisionedIgnored.some(
          (entry) => typeof entry !== "string" || normalizedRelativeWorktreePath(entry) !== entry,
        ) ||
        (journal.snapshotId !== null &&
          (typeof journal.snapshotId !== "string" ||
            !MANAGED_WORKTREE_SNAPSHOT_ID.test(journal.snapshotId) ||
            typeof journal.snapshotRef !== "string" ||
            journal.snapshotRef !== managedWorktreeSnapshotRef(journal.snapshotId) ||
            typeof journal.snapshotCommit !== "string" ||
            !GIT_OBJECT_ID.test(journal.snapshotCommit) ||
            typeof journal.snapshotTree !== "string" ||
            !GIT_OBJECT_ID.test(journal.snapshotTree)))
      ) {
        throw new GitServiceError(
          "command_failed",
          "The managed worktree deletion journal could not be verified.",
        );
      }
    }
    this.validatedWorktreeOwnershipToken(journal.ownershipToken);
    return journal as GitWorktreeRemovalJournal;
  }

  private async readWorktreeRemovalJournal(
    journalPath: string,
    expected?: GitWorktreeRemovalJournal,
  ): Promise<GitWorktreeRemovalJournal | undefined> {
    try {
      const stat = await fs.lstat(journalPath);
      if (
        !stat.isFile() ||
        stat.isSymbolicLink() ||
        stat.size <= 0 ||
        stat.size > 64 * 1024 ||
        (stat.mode & 0o077) !== 0
      ) {
        throw new GitServiceError(
          "command_failed",
          "The managed worktree deletion journal could not be verified.",
        );
      }
      const journal = this.parsedWorktreeRemovalJournal(
        JSON.parse(await fs.readFile(journalPath, "utf8")),
      );
      if (expected && JSON.stringify(journal) !== JSON.stringify(expected)) {
        throw new GitServiceError(
          "command_failed",
          "The managed worktree deletion journal could not be verified.",
        );
      }
      return journal;
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") return undefined;
      if (error instanceof GitServiceError) throw error;
      throw new GitServiceError(
        "command_failed",
        "The managed worktree deletion journal could not be verified.",
        error,
      );
    }
  }

  private async persistWorktreeRemovalJournal(
    journalPath: string,
    journal: GitWorktreeRemovalJournal,
  ): Promise<void> {
    let handle: fs.FileHandle;
    try {
      handle = await fs.open(journalPath, "wx", 0o600);
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "EEXIST") {
        await this.readWorktreeRemovalJournal(journalPath, journal);
        await this.syncDirectory(path.dirname(journalPath));
        return;
      }
      throw error;
    }
    try {
      await handle.writeFile(`${JSON.stringify(journal)}\n`, "utf8");
      await handle.sync();
    } finally {
      await handle.close();
    }
    await this.syncDirectory(path.dirname(journalPath));
  }

  private async replaceWorktreeRemovalJournal(
    journalPath: string,
    expected: GitWorktreeRemovalJournal,
    phase: GitWorktreeRemovalJournal["phase"],
    updates: Partial<
      Pick<GitWorktreeRemovalJournal, "adminManifestDigest" | "checkoutManifestDigest">
    > = {},
  ): Promise<GitWorktreeRemovalJournal> {
    await this.readWorktreeRemovalJournal(journalPath, expected);
    if (!managedWorktreeRemovalPhaseAllowed(expected.phase, phase)) {
      throw new GitServiceError(
        "command_failed",
        "The managed worktree deletion journal cannot move to that phase.",
      );
    }
    const next = { ...expected, ...updates, phase };
    const temporaryPath = `${journalPath}.tmp-${randomUUID()}`;
    let handle: fs.FileHandle | undefined;
    try {
      handle = await fs.open(temporaryPath, "wx", 0o600);
      await handle.writeFile(`${JSON.stringify(next)}\n`, "utf8");
      await handle.sync();
      await handle.close();
      handle = undefined;
      await fs.rename(temporaryPath, journalPath);
      await this.syncDirectory(path.dirname(journalPath));
      return next;
    } catch (error) {
      await handle?.close().catch(() => undefined);
      await fs.unlink(temporaryPath).catch(() => undefined);
      throw error;
    }
  }

  private async clearWorktreeRemovalJournal(
    worktreePath: string,
    worktreeGitDir: string,
    ownershipToken: string,
    journal: GitWorktreeRemovalJournal,
  ): Promise<void> {
    const journalPath = this.managedWorktreeRemovalPaths(
      worktreePath,
      worktreeGitDir,
      ownershipToken,
    ).journal;
    const persisted = await this.readWorktreeRemovalJournal(journalPath, journal);
    if (persisted) await fs.unlink(journalPath);
    await this.syncDirectory(path.dirname(journalPath));
  }

  private async worktreeAdminIdentity(
    candidate: string,
    originalGitDir: string,
    worktreePath: string,
    ownershipToken: string,
    expected?: GitWorktreeAdminIdentity,
  ): Promise<GitWorktreeAdminIdentity> {
    const expectedToken = this.validatedWorktreeOwnershipToken(ownershipToken);
    const ownerPath = path.join(candidate, WORKTREE_OWNER_MARKER);
    const gitdirPath = path.join(candidate, "gitdir");
    const [directory, gitMarker, ownerMarker] = await Promise.all([
      fs.lstat(candidate),
      fs.lstat(gitdirPath),
      fs.lstat(ownerPath),
    ]);
    if (
      !directory.isDirectory() ||
      directory.isSymbolicLink() ||
      !gitMarker.isFile() ||
      gitMarker.isSymbolicLink() ||
      gitMarker.size <= 0 ||
      gitMarker.size > 4_096 ||
      !ownerMarker.isFile() ||
      ownerMarker.isSymbolicLink() ||
      ownerMarker.size <= 0 ||
      ownerMarker.size > 128
    ) {
      throw new GitServiceError(
        "command_failed",
        "The managed worktree administrative identity could not be verified.",
      );
    }
    const [gitdirContents, actualToken] = await Promise.all([
      fs.readFile(gitdirPath, "utf8"),
      fs.readFile(ownerPath, "utf8"),
    ]);
    if (actualToken.trim() !== expectedToken) {
      throw new GitServiceError(
        "command_failed",
        "The managed worktree ownership could not be verified.",
      );
    }
    const gitFile = gitdirContents.trim();
    if (path.basename(gitFile) !== ".git") {
      throw new GitServiceError(
        "command_failed",
        "The managed worktree administrative identity could not be verified.",
      );
    }
    const registeredGitFile = path.isAbsolute(gitFile)
      ? path.resolve(gitFile)
      : path.resolve(originalGitDir, gitFile);
    if (registeredGitFile !== path.resolve(worktreePath, ".git")) {
      throw new GitServiceError(
        "command_failed",
        "The managed worktree administrative identity could not be verified.",
      );
    }
    const identity = {
      device: directory.dev,
      gitdirContents,
      inode: directory.ino,
    };
    if (
      expected &&
      (identity.device !== expected.device ||
        identity.inode !== expected.inode ||
        identity.gitdirContents !== expected.gitdirContents)
    ) {
      throw new GitServiceError(
        "command_failed",
        "The managed worktree administrative identity changed during deletion.",
      );
    }
    return identity;
  }

  private async pathExists(candidate: string): Promise<boolean> {
    try {
      await fs.lstat(candidate);
      return true;
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") return false;
      throw error;
    }
  }

  private async finalizeMissingWorktreeRemovalRoot(
    targetPath: string,
    manifestDigest: string | null,
    journalPath: string,
    journal: GitWorktreeRemovalJournal,
  ): Promise<GitWorktreeRemovalJournal> {
    try {
      if (manifestDigest === null) {
        if (await this.worktreeRemovalManifestInspector(targetPath)) {
          await this.replaceWorktreeRemovalJournal(journalPath, journal, "needs_review");
          throw new GitServiceError(
            "command_failed",
            "An unjournaled managed worktree removal manifest was preserved for review.",
          );
        }
      } else {
        await this.worktreeRemovalManifestFinalizer(targetPath, manifestDigest);
      }
      return journal;
    } catch (error) {
      if (error instanceof GitServiceError) throw error;
      if (
        error instanceof ManagedWorktreeRemoverError &&
        (error.failure === "identity_changed" || error.failure === "mutation_detected")
      ) {
        await this.replaceWorktreeRemovalJournal(journalPath, journal, "needs_review");
      }
      if (error instanceof ManagedWorktreeRemoverError) {
        throw new GitServiceError("command_failed", error.message, error);
      }
      throw error;
    }
  }

  /**
   * Undo a failed restore's own removal: move its checkout and Git record
   * back from wherever the removal set them aside and drop that removal's
   * journal. True when both are back in place.
   */
  private async returnSetAsideRestore(
    target: string,
    gitDir: string,
    token: string,
    checkout: { dev: number; ino: number },
  ): Promise<boolean> {
    const removal = this.managedWorktreeRemovalPaths(target, gitDir, token);
    // Something set aside goes back only to a free path; with nothing set
    // aside, what is at the path must be the original (for the checkout, the
    // very directory this restore made). Anything else keeps the journal.
    const putBack = async (
      original: string,
      setAside: string[],
      isOriginal: () => Promise<boolean>,
    ) => {
      const moved = [];
      for (const candidate of setAside) if (await this.pathExists(candidate)) moved.push(candidate);
      if (moved.length > 1) return false;
      if (moved.length === 1) return this.restoreQuarantinedPath(moved[0]!, original);
      return isOriginal();
    };
    const checkoutBack = await putBack(
      target,
      [removal.checkout, removal.checkoutAuthorization],
      async () => {
        const now = await fs.lstat(target).catch(() => undefined);
        return (
          now !== undefined &&
          now.isDirectory() &&
          now.dev === checkout.dev &&
          now.ino === checkout.ino
        );
      },
    );
    // A checkout that cannot go back leaves its Git record set aside too, as
    // the removal's journal describes it.
    if (!checkoutBack) return false;
    const recordBack = await putBack(gitDir, [removal.gitDir, removal.gitDirAuthorization], () =>
      this.pathExists(gitDir),
    );
    if (!recordBack) return false;
    await fs.rm(removal.journal, { force: true });
    return true;
  }

  /**
   * Take a worktree's record out of Git's list in one rename, without touching
   * any file at its checkout path: Git no longer sees the worktree, and a
   * folder that comes back at that path keeps everything in it. Returns where
   * the record went, outside `worktrees/` so Git does not list it there.
   */
  private async setAsideWorktreeRecord(repo: GitRepository, gitDir: string): Promise<string> {
    const record = this.validatedWorktreeGitDir(repo, gitDir);
    const setAside = path.join(repo.commonDir, `aiden-discarding-${randomUUID()}`);
    await fs.rename(record, setAside);
    await this.syncDirectory(path.dirname(record));
    await this.syncDirectory(repo.commonDir);
    return setAside;
  }

  /** Delete a worktree record already moved out of Git's list. */
  private async discardSetAsideRecord(setAside: string): Promise<void> {
    await fs.rm(setAside, { recursive: true, force: true });
  }

  /**
   * After a failed restore that kept its folder, make the checkout's Git
   * record match the workspace's record again, so "delete the folder, then
   * Restore again" works. The record the restore added usually reuses the
   * workspace's recorded Git directory: it gets the recorded ownership back,
   * and the kept folder stays a working checkout. Under any other name it is
   * dropped instead (only Git's bookkeeping goes; the folder's files stay).
   * A record that carries another owner's marker is left alone.
   */
  private async settleKeptRestoreRecord(
    repo: GitRepository,
    targets: readonly string[],
    owned: { gitDir: string; token: string } | undefined,
    recorded: { gitDir: string; token: string },
  ): Promise<void> {
    const registrations = path.join(repo.commonDir, "worktrees");
    const recordedGitDir = this.validatedWorktreeGitDir(repo, recorded.gitDir);
    const candidates = owned
      ? [owned.gitDir]
      : (await fs.readdir(registrations).catch(() => [] as string[])).map((name) =>
          path.join(registrations, name),
        );
    for (const candidate of candidates) {
      let gitFile: string;
      try {
        gitFile = (await fs.readFile(path.join(candidate, "gitdir"), "utf8")).trim();
      } catch {
        continue;
      }
      const checkout = path.dirname(
        path.isAbsolute(gitFile) ? path.resolve(gitFile) : path.resolve(candidate, gitFile),
      );
      if (!targets.includes(checkout)) continue;
      const markerPath = path.join(candidate, WORKTREE_OWNER_MARKER);
      const marker = await fs.readFile(markerPath, "utf8").then(
        (value) => value.trim(),
        () => undefined,
      );
      if (marker !== undefined && marker !== owned?.token) continue;
      if (path.resolve(candidate) === recordedGitDir) {
        await fs.rm(markerPath, { force: true });
        await this.persistWorktreeOwnership(candidate, recorded.token);
      } else if (await this.moveKeptRecordToRecordedName(candidate, recordedGitDir, checkout)) {
        // Restore made the checkout under a fresh name (see the placeholder in
        // restoreDeletedManagedWorktreeCheckout); back under its recorded name
        // it is the checkout the workspace record expects, so Restore can be
        // tried again once the folder is deleted.
        await fs.rm(path.join(recordedGitDir, WORKTREE_OWNER_MARKER), { force: true });
        await this.persistWorktreeOwnership(recordedGitDir, recorded.token);
      } else {
        const setAside = await this.setAsideWorktreeRecord(repo, candidate);
        await fs.rm(setAside, { recursive: true, force: true });
      }
    }
  }

  /** Renames a kept checkout's Git record to `recordedGitDir` and points the checkout at it. */
  private async moveKeptRecordToRecordedName(
    candidate: string,
    recordedGitDir: string,
    checkout: string,
  ): Promise<boolean> {
    const dotGit = path.join(checkout, ".git");
    const pointer = await fs.lstat(dotGit).catch(() => undefined);
    if (!pointer?.isFile() || (await this.pathExists(recordedGitDir))) return false;
    await fs.rename(candidate, recordedGitDir);
    try {
      await fs.writeFile(dotGit, `gitdir: ${recordedGitDir}\n`);
    } catch (error) {
      await fs.rename(recordedGitDir, candidate).catch(() => undefined);
      throw error;
    }
    await this.syncDirectory(path.dirname(recordedGitDir));
    return true;
  }

  private async restoreQuarantinedPath(quarantine: string, original: string): Promise<boolean> {
    try {
      if (await this.pathExists(original)) return false;
      await fs.rename(quarantine, original);
      await this.syncDirectory(path.dirname(original));
      return true;
    } catch {
      return false;
    }
  }

  /**
   * Expand ignored status entries to file granularity. `--ignored=matching`
   * collapses an ignored directory to its `dir/` record, while the provisioned
   * allowlist names files — coverage is decided by enumerating ignored files
   * under each directory record. Returns undefined when the expansion exceeds
   * the status cap (treated as unknown).
   */
  private async expandIgnoredStatusPaths(
    scan: { cwd: string; args?: string[] },
    ignoredPaths: readonly string[],
  ): Promise<string[] | undefined> {
    const expanded: string[] = [];
    for (const entry of ignoredPaths) {
      if (!entry.endsWith("/")) {
        expanded.push(entry);
        continue;
      }
      const result = await this.run(scan.cwd, [
        ...(scan.args ?? []),
        "ls-files",
        "-z",
        "-o",
        "-i",
        "--exclude-standard",
        "--",
        entry,
      ]);
      const files = result.stdout.split("\u0000").filter((file) => file.length > 0);
      if (files.length + expanded.length > MANAGED_STATUS_PATH_LIMIT) return undefined;
      expanded.push(...files);
    }
    return expanded;
  }

  /**
   * Classify a quarantine-boundary status read against the deletion policy.
   * "strict" keeps legacy behavior: any dirt blocks. A snapshot policy admits
   * snapshotted dirt but still blocks ignored files Aiden never provisioned;
   * force skips dirty/archival-snapshot guards entirely.
   */
  private async managedWorktreeDeletionBlocked(
    policy: ManagedWorktreeDeletionPolicy,
    status: ParsedStatus,
    scan: { cwd: string; args?: string[] },
  ): Promise<"strict_dirty" | "unknown_ignored" | "unsnapshotted_dirty" | undefined> {
    if (policy.mode === "force") return undefined;
    let unknownIgnored = status.ignored > status.ignoredPaths.length;
    if (!unknownIgnored) {
      const expanded = await this.expandIgnoredStatusPaths(scan, status.ignoredPaths);
      unknownIgnored =
        expanded === undefined || expanded.some((entry) => !policy.allowedIgnored.has(entry));
    }
    if (policy.snapshotTree === null && policy.allowedIgnored.size === 0) {
      return status.uncommitted > 0 || status.ignored > 0 ? "strict_dirty" : undefined;
    }
    if (unknownIgnored) return "unknown_ignored";
    if (status.uncommitted > 0 && policy.snapshotTree === null) return "unsnapshotted_dirty";
    return undefined;
  }

  /**
   * Attempt to seed an isolated temporary index file with a read-only copy of
   * the worktree's real Git index so `git add -A -- .` reuses Git's stat cache
   * instead of re-hashing every tracked file in the repository. Returns `false`
   * (causing a clean fallback to `git read-tree HEAD`) whenever the real index
   * is missing, symlinked, split, sparse, unmerged, corrupt, unborn, or differs
   * from `HEAD` in ways that could change ignore/submodule semantics.
   */
  private async trySeedTempIndexFromWorktree(
    cwd: string,
    indexPath: string,
    signal?: AbortSignal,
  ): Promise<boolean> {
    try {
      const [pathsResult, diffResult] = await Promise.all([
        this.run(cwd, ["rev-parse", "--git-path", "index", "--git-path", "info/sparse-checkout"], {
          allowExitCodes: [128],
          signal,
        }),
        this.run(cwd, ["diff-index", "--cached", "--diff-filter=ADTU", "--raw", "-z", "HEAD"], {
          allowExitCodes: [1, 128],
          signal,
        }),
      ]);
      if (pathsResult.exitCode !== 0 || diffResult.exitCode !== 0) {
        return false;
      }
      const rawPaths = pathsResult.stdout.replace(/\r?\n$/u, "").split(/\r?\n/u);
      if (rawPaths.length !== 2 || !rawPaths[0] || !rawPaths[1]) {
        return false;
      }
      const realIndexPath = path.resolve(cwd, rawPaths[0]);
      const sparseCheckoutPath = path.resolve(cwd, rawPaths[1]);

      const hasSparseCheckout = await fs.lstat(sparseCheckoutPath).then(
        () => true,
        () => false,
      );
      if (hasSparseCheckout) return false;

      const candidatePaths: string[] = [];
      if (diffResult.stdout.length > 0) {
        const rawTokens = diffResult.stdout.split("\u0000");
        if (
          rawTokens.length < 3 ||
          rawTokens[rawTokens.length - 1] !== "" ||
          rawTokens.length % 2 !== 1
        ) {
          return false;
        }
        for (let i = 0; i + 1 < rawTokens.length - 1; i += 2) {
          const meta = rawTokens[i]!;
          const filePath = rawTokens[i + 1]!;
          if (!meta.startsWith(":") || !filePath) return false;
          const parts = meta.slice(1).split(" ");
          if (parts.length < 5) return false;
          const [oldMode, newMode, , , status] = parts;
          if (status !== "A" && status !== "D") return false;
          if (oldMode === "160000" || newMode === "160000") return false;
          candidatePaths.push(filePath);
        }
      }

      if (candidatePaths.length > 0) {
        const ignoreCheck = await this.run(cwd, ["check-ignore", "--no-index", "--stdin", "-z"], {
          stdin: `${candidatePaths.join("\u0000")}\u0000`,
          allowExitCodes: [0, 1],
          signal,
        });
        // Exit code 1 means none of the staged A/D paths are gitignored.
        if (ignoreCheck.exitCode !== 1) return false;
      }

      const lstat = await fs.lstat(realIndexPath);
      if (!lstat.isFile()) return false;

      let handle: fs.FileHandle | undefined;
      let buffer: Buffer;
      let atime: Date;
      let mtimeMs: number;
      try {
        handle = await fs.open(realIndexPath, NO_FOLLOW_READ_FLAGS);
        const stat = await handle.stat();
        if (!stat.isFile() || stat.size < 32 || stat.size > MAX_SEED_INDEX_BYTES) {
          return false;
        }
        buffer = Buffer.allocUnsafe(stat.size);
        let totalRead = 0;
        while (totalRead < stat.size) {
          const { bytesRead } = await handle.read(
            buffer,
            totalRead,
            stat.size - totalRead,
            totalRead,
          );
          if (bytesRead === 0) return false;
          totalRead += bytesRead;
        }
        const trailingProbe = Buffer.allocUnsafe(1);
        const { bytesRead: trailing } = await handle.read(trailingProbe, 0, 1, totalRead);
        if (trailing !== 0) return false;
        atime = stat.atime;
        mtimeMs = stat.mtimeMs;
      } finally {
        await handle?.close().catch(() => undefined);
      }

      if (!isSafeReusableSha1GitIndex(buffer)) return false;

      await fs.writeFile(indexPath, buffer, { mode: 0o600 });
      // Preserve a mtime <= the real index's mtime so Git's racy-git check
      // re-hashes any file modified within the same timestamp quantum.
      const conservativeMtime = new Date(Math.max(0, Math.floor(mtimeMs) - 1));
      await fs.utimes(indexPath, atime, conservativeMtime);
      return true;
    } catch (error) {
      await fs.unlink(indexPath).catch(() => undefined);
      if (signal?.aborted || (error instanceof GitServiceError && error.code === "aborted")) {
        throw error;
      }
      return false;
    }
  }

  /**
   * Rebuild a checkout's complete non-ignored tree through an isolated index
   * without mutating the worktree's real index. When explicit `gitDir` or
   * `workTree` overrides are supplied (quarantined snapshot verification),
   * always rebuild from `HEAD` without reading the worktree's real index.
   */
  private async captureWorktreeTreeOid(
    cwd: string,
    options: {
      gitDir?: string;
      workTree?: string;
      indexPath: string;
      signal?: AbortSignal;
    },
  ): Promise<string> {
    if (!options.gitDir && !options.workTree) {
      const seeded = await this.trySeedTempIndexFromWorktree(
        cwd,
        options.indexPath,
        options.signal,
      );
      if (seeded) {
        try {
          await this.run(cwd, ["add", "-A", "--", "."], {
            gitIndexFile: options.indexPath,
            mutation: true,
            signal: options.signal,
          });
          const tree = await this.run(cwd, ["write-tree"], {
            gitIndexFile: options.indexPath,
            signal: options.signal,
          });
          const oid = tree.stdout.trim();
          if (GIT_OBJECT_ID.test(oid)) {
            return oid;
          }
        } catch (error) {
          if (
            options.signal?.aborted ||
            (error instanceof GitServiceError && error.code === "aborted")
          ) {
            throw error;
          }
          // Fall through to clean read-tree HEAD rebuild below.
        }
        await fs.unlink(options.indexPath).catch(() => undefined);
      }
    }

    const prefix = [
      ...(options.gitDir ? [`--git-dir=${options.gitDir}`] : []),
      ...(options.workTree ? [`--work-tree=${options.workTree}`] : []),
    ];
    const head = await this.run(cwd, [...prefix, "rev-parse", "--verify", "HEAD"], {
      allowExitCodes: [1, 128],
      signal: options.signal,
    });
    if (head.exitCode === 0) {
      await this.run(cwd, [...prefix, "read-tree", head.stdout.trim()], {
        gitIndexFile: options.indexPath,
        mutation: true,
        signal: options.signal,
      });
    } else {
      await this.run(cwd, [...prefix, "read-tree", "--empty"], {
        gitIndexFile: options.indexPath,
        mutation: true,
        signal: options.signal,
      });
    }
    await this.run(cwd, [...prefix, "add", "-A", "--", "."], {
      gitIndexFile: options.indexPath,
      mutation: true,
      signal: options.signal,
    });
    const tree = await this.run(cwd, [...prefix, "write-tree"], {
      gitIndexFile: options.indexPath,
      signal: options.signal,
    });
    return tree.stdout.trim();
  }

  private async temporaryIndexPath<T>(work: (indexPath: string) => Promise<T>): Promise<T> {
    const indexPath = path.join(os.tmpdir(), `aiden-wt-index-${randomUUID()}`);
    try {
      return await work(indexPath);
    } finally {
      await fs.unlink(indexPath).catch(() => undefined);
    }
  }

  /**
   * Capture the exact owned checkout before removing it. A path-bearing
   * `git worktree remove` command leaves a check-to-exec window in which an
   * unrelated replacement can be moved into the registered pathname and
   * deleted by Git. Renaming first is atomic; the post-rename inode/admin
   * checks make the captured directory, rather than its former name, the
   * deletion authority.
   */
  private async quarantineAndRemoveManagedWorktree(
    repo: GitRepository,
    worktreePath: string,
    worktreeGitDir: string,
    ownershipToken: string,
    worktreeDevice: number,
    worktreeInode: number,
    branch: string,
    createdFromHead: string,
    policy: ManagedWorktreeDeletionPolicy,
    signal: AbortSignal | undefined,
    onDestructiveMutation: () => void,
  ): Promise<GitWorktreeRemovalJournal> {
    const originalGitDir = this.validatedWorktreeGitDir(repo, worktreeGitDir);
    const removal = this.managedWorktreeRemovalPaths(worktreePath, originalGitDir, ownershipToken);
    let checkoutMovedThisCall = false;
    let adminMovedThisCall = false;
    const [checkoutQuarantineExists, checkoutAuthorizationExists] = await Promise.all([
      this.pathExists(removal.checkout),
      this.pathExists(removal.checkoutAuthorization),
    ]);
    const [adminQuarantineExists, adminAuthorizationExists] = await Promise.all([
      this.pathExists(removal.gitDir),
      this.pathExists(removal.gitDirAuthorization),
    ]);
    if (
      (checkoutQuarantineExists && checkoutAuthorizationExists) ||
      (adminQuarantineExists && adminAuthorizationExists)
    ) {
      throw new GitServiceError(
        "command_failed",
        "Conflicting managed worktree recovery paths were preserved for review.",
      );
    }
    let checkoutRemovalPath = checkoutAuthorizationExists
      ? removal.checkoutAuthorization
      : checkoutQuarantineExists
        ? removal.checkout
        : undefined;
    let adminRemovalPath = adminAuthorizationExists
      ? removal.gitDirAuthorization
      : adminQuarantineExists
        ? removal.gitDir
        : undefined;
    let checkoutQuarantined = checkoutRemovalPath !== undefined;
    let adminQuarantined = adminRemovalPath !== undefined;
    if (signal?.aborted) {
      throw new GitServiceError("aborted", "Git operation was cancelled.");
    }
    let journal = await this.readWorktreeRemovalJournal(removal.journal);
    const recoveringFromJournal = journal !== undefined;
    // Once a journal exists it is the authority on why this deletion was
    // approved; a recovered attempt must not be widened or narrowed by the
    // caller's fresh arguments.
    const activePolicy = journal ? deletionPolicyFromJournal(journal) : policy;
    if (journal) {
      const matchesRecord =
        journal.repositoryPath === repo.topLevel &&
        journal.checkoutPath === worktreePath &&
        journal.checkoutAuthorization === removal.checkoutAuthorization &&
        journal.checkoutQuarantine === removal.checkout &&
        journal.gitDir === originalGitDir &&
        journal.gitDirAuthorization === removal.gitDirAuthorization &&
        journal.gitDirQuarantine === removal.gitDir &&
        journal.ownershipToken === ownershipToken &&
        journal.checkoutDevice === worktreeDevice &&
        journal.checkoutInode === worktreeInode &&
        journal.branch === branch &&
        journal.createdFromHead === createdFromHead;
      if (!matchesRecord) {
        throw new GitServiceError(
          "command_failed",
          "The managed worktree deletion journal does not match this workspace.",
        );
      }
      if (journal.phase === "needs_review") {
        throw new GitServiceError(
          "command_failed",
          "The managed worktree changed during deletion and was preserved for review.",
        );
      }
      if (journal.phase === "filesystem_complete") {
        if (checkoutQuarantined || adminQuarantined) {
          journal = await this.replaceWorktreeRemovalJournal(
            removal.journal,
            journal,
            "needs_review",
          );
          throw new GitServiceError(
            "command_failed",
            "A completed managed worktree deletion still has recovery paths and was preserved for review.",
          );
        }
        return journal;
      }
      if (journal.phase === "quarantined" && (!checkoutQuarantined || !adminQuarantined)) {
        journal = await this.replaceWorktreeRemovalJournal(
          removal.journal,
          journal,
          "needs_review",
        );
        throw new GitServiceError(
          "command_failed",
          "A managed worktree recovery phase did not match its filesystem paths and was preserved for review.",
        );
      }
      if (journal.phase === "checkout_cleanup_started" && !checkoutQuarantined) {
        journal = await this.finalizeMissingWorktreeRemovalRoot(
          removal.checkout,
          journal.checkoutManifestDigest,
          removal.journal,
          journal,
        );
        journal = await this.replaceWorktreeRemovalJournal(
          removal.journal,
          journal,
          "checkout_complete",
        );
      }
      if (journal.phase === "checkout_complete" && checkoutQuarantined) {
        journal = await this.replaceWorktreeRemovalJournal(
          removal.journal,
          journal,
          "needs_review",
        );
        throw new GitServiceError(
          "command_failed",
          "A completed checkout cleanup still has a recovery path and was preserved for review.",
        );
      }
      if (journal.phase === "checkout_complete" && !checkoutQuarantined && !adminQuarantined) {
        journal = await this.replaceWorktreeRemovalJournal(
          removal.journal,
          journal,
          "needs_review",
        );
        throw new GitServiceError(
          "command_failed",
          "The managed worktree administrative recovery path disappeared before cleanup was authorized.",
        );
      }
      if (journal.phase === "admin_cleanup_started") {
        if (checkoutQuarantined) {
          journal = await this.replaceWorktreeRemovalJournal(
            removal.journal,
            journal,
            "needs_review",
          );
          throw new GitServiceError(
            "command_failed",
            "Administrative cleanup started while a checkout recovery path remained.",
          );
        }
        if (!adminQuarantined) {
          journal = await this.finalizeMissingWorktreeRemovalRoot(
            removal.gitDir,
            journal.adminManifestDigest,
            removal.journal,
            journal,
          );
          return this.replaceWorktreeRemovalJournal(
            removal.journal,
            journal,
            "filesystem_complete",
          );
        }
      }
    } else {
      if (checkoutQuarantined || adminQuarantined) {
        throw new GitServiceError(
          "command_failed",
          "An unjournaled managed worktree recovery path was preserved.",
        );
      }
      if (
        !(await this.managedWorktreeCheckoutMatches(
          worktreePath,
          originalGitDir,
          worktreeDevice,
          worktreeInode,
        ))
      ) {
        throw new GitServiceError(
          "command_failed",
          "This managed worktree moved or changed identity outside Aiden. Restore its original path and branch before deleting it from Aiden.",
        );
      }
      const initialAdminIdentity = await this.worktreeAdminIdentity(
        originalGitDir,
        originalGitDir,
        worktreePath,
        ownershipToken,
      );
      journal = {
        version: 4,
        phase: "prepared",
        adminDevice: initialAdminIdentity.device,
        adminGitdirContents: initialAdminIdentity.gitdirContents,
        adminInode: initialAdminIdentity.inode,
        adminManifestDigest: null,
        branch,
        checkoutDevice: worktreeDevice,
        checkoutInode: worktreeInode,
        checkoutManifestDigest: null,
        checkoutPath: worktreePath,
        checkoutAuthorization: removal.checkoutAuthorization,
        checkoutQuarantine: removal.checkout,
        createdFromHead,
        gitDir: originalGitDir,
        gitDirAuthorization: removal.gitDirAuthorization,
        gitDirQuarantine: removal.gitDir,
        ownershipToken,
        repositoryPath: repo.topLevel,
        deletionMode: activePolicy.mode,
        snapshotId: activePolicy.snapshotId,
        snapshotRef: activePolicy.snapshotRef,
        snapshotCommit: activePolicy.snapshotCommit,
        snapshotTree: activePolicy.snapshotTree,
        provisionedIgnored: [...activePolicy.allowedIgnored].sort(),
      };
      await this.persistWorktreeRemovalJournal(removal.journal, journal);
    }
    const journalAdminIdentity: GitWorktreeAdminIdentity = {
      device: journal.adminDevice,
      gitdirContents: journal.adminGitdirContents,
      inode: journal.adminInode,
    };

    if (checkoutQuarantined) {
      if (
        !(await this.managedWorktreeCheckoutRootMatches(
          checkoutRemovalPath!,
          worktreeDevice,
          worktreeInode,
        ))
      ) {
        throw new GitServiceError(
          "command_failed",
          "A managed worktree recovery path contains an unrelated checkout and was preserved.",
        );
      }
      onDestructiveMutation();
    } else if (adminQuarantined) {
      if (
        await this.managedWorktreeCheckoutRootMatches(worktreePath, worktreeDevice, worktreeInode)
      ) {
        throw new GitServiceError(
          "command_failed",
          "A managed worktree recovery path conflicts with the live checkout. Both were preserved.",
        );
      }
      // The exact checkout was already removed before an earlier attempt
      // stopped. The ownership marker in the quarantined administrative
      // directory is the durable authority for finishing that attempt.
      onDestructiveMutation();
    } else {
      if (
        !(await this.managedWorktreeCheckoutMatches(
          worktreePath,
          originalGitDir,
          worktreeDevice,
          worktreeInode,
        ))
      ) {
        throw new GitServiceError(
          "command_failed",
          "This managed worktree moved or changed identity outside Aiden. Restore its original path and branch before deleting it from Aiden.",
        );
      }
      await this.worktreeAdminIdentity(
        originalGitDir,
        originalGitDir,
        worktreePath,
        ownershipToken,
        journalAdminIdentity,
      );
      await fs.rename(worktreePath, removal.checkout);
      checkoutMovedThisCall = true;
      checkoutQuarantined = true;
      checkoutRemovalPath = removal.checkout;
      onDestructiveMutation();
      await this.syncDirectory(path.dirname(worktreePath));
      const checkoutGitDir = await this.managedWorktreeCheckoutGitDir(
        checkoutRemovalPath,
        worktreeDevice,
        worktreeInode,
      );
      if (checkoutGitDir !== originalGitDir) {
        await this.restoreQuarantinedPath(removal.checkout, worktreePath);
        throw new GitServiceError(
          "command_failed",
          "This managed worktree changed identity at the deletion boundary and was preserved.",
        );
      }
    }

    if (
      (await this.managedWorktreeCheckoutMatches(
        worktreePath,
        originalGitDir,
        worktreeDevice,
        worktreeInode,
      )) &&
      checkoutQuarantined
    ) {
      throw new GitServiceError(
        "command_failed",
        "A managed worktree recovery path conflicts with the live checkout. Both were preserved.",
      );
    }

    let adminIdentity: GitWorktreeAdminIdentity;
    let activeGitDir: string;
    if (adminQuarantined) {
      if (await this.pathExists(originalGitDir)) {
        throw new GitServiceError(
          "command_failed",
          "A managed worktree recovery path conflicts with its Git registration. Both were preserved.",
        );
      }
      if (
        journal.phase === "admin_cleanup_started" &&
        adminRemovalPath === removal.gitDirAuthorization
      ) {
        if (
          !(await this.managedWorktreeCheckoutRootMatches(
            adminRemovalPath,
            journalAdminIdentity.device,
            journalAdminIdentity.inode,
          ))
        ) {
          throw new GitServiceError(
            "command_failed",
            "The isolated managed worktree administrative identity changed during recovery.",
          );
        }
        adminIdentity = journalAdminIdentity;
      } else {
        adminIdentity = await this.worktreeAdminIdentity(
          adminRemovalPath!,
          originalGitDir,
          worktreePath,
          ownershipToken,
          journalAdminIdentity,
        );
      }
      activeGitDir = adminRemovalPath!;
      onDestructiveMutation();
    } else {
      adminIdentity = await this.worktreeAdminIdentity(
        originalGitDir,
        originalGitDir,
        worktreePath,
        ownershipToken,
        journalAdminIdentity,
      );
      activeGitDir = originalGitDir;
    }

    // Re-run the clean-tree guard against the captured inode. This preserves a
    // file that appeared after the first status read but before the atomic
    // rename, while the old registered pathname is no longer a deletion target.
    const checkoutCleanupHasDurableManifest =
      recoveringFromJournal &&
      journal.phase === "checkout_cleanup_started" &&
      journal.checkoutManifestDigest !== null;
    if (checkoutQuarantined && !checkoutCleanupHasDurableManifest) {
      const status = parseGitStatus(
        (
          await this.run(repo.cwd, [
            `--git-dir=${activeGitDir}`,
            `--work-tree=${checkoutRemovalPath!}`,
            ...MANAGED_STATUS_ARGS,
          ])
        ).stdout,
      );
      if (
        (await this.managedWorktreeDeletionBlocked(activePolicy, status, {
          cwd: repo.cwd,
          args: [`--git-dir=${activeGitDir}`, `--work-tree=${checkoutRemovalPath!}`],
        })) !== undefined
      ) {
        if (!adminQuarantined && checkoutMovedThisCall) {
          await this.restoreQuarantinedPath(removal.checkout, worktreePath);
        }
        if (recoveringFromJournal && journal.phase === "checkout_cleanup_started") {
          journal = await this.replaceWorktreeRemovalJournal(
            removal.journal,
            journal,
            "needs_review",
          );
        }
        throw new GitServiceError(
          "dirty_worktree",
          "The managed worktree contains uncommitted, untracked, or ignored files and was preserved.",
        );
      }
    }
    if (
      checkoutQuarantined &&
      !(await this.managedWorktreeCheckoutRootMatches(
        checkoutRemovalPath!,
        worktreeDevice,
        worktreeInode,
      ))
    ) {
      if (!adminQuarantined && checkoutMovedThisCall) {
        await this.restoreQuarantinedPath(removal.checkout, worktreePath);
      }
      if (recoveringFromJournal && journal.phase === "checkout_cleanup_started") {
        journal = await this.replaceWorktreeRemovalJournal(
          removal.journal,
          journal,
          "needs_review",
        );
      }
      throw new GitServiceError(
        "command_failed",
        "This managed worktree changed identity at the deletion boundary and was preserved.",
      );
    }

    if (!adminQuarantined) {
      await fs.rename(originalGitDir, removal.gitDir);
      adminMovedThisCall = true;
      adminQuarantined = true;
      adminRemovalPath = removal.gitDir;
      onDestructiveMutation();
      await this.syncDirectory(path.dirname(originalGitDir));
      try {
        await this.worktreeAdminIdentity(
          removal.gitDir,
          originalGitDir,
          worktreePath,
          ownershipToken,
          adminIdentity,
        );
      } catch (error) {
        if (adminMovedThisCall) {
          await this.restoreQuarantinedPath(removal.gitDir, originalGitDir);
        }
        if (checkoutMovedThisCall) {
          await this.restoreQuarantinedPath(removal.checkout, worktreePath);
        }
        throw error;
      }
    }

    if (
      !(
        journal.phase === "admin_cleanup_started" &&
        adminRemovalPath === removal.gitDirAuthorization
      )
    ) {
      await this.worktreeAdminIdentity(
        adminRemovalPath!,
        originalGitDir,
        worktreePath,
        ownershipToken,
        adminIdentity,
      );
    }
    if (journal.phase === "prepared") {
      journal = await this.replaceWorktreeRemovalJournal(removal.journal, journal, "quarantined");
    }
    try {
      if (checkoutQuarantined) {
        if (journal.phase === "quarantined") {
          journal = await this.replaceWorktreeRemovalJournal(
            removal.journal,
            journal,
            "checkout_cleanup_started",
          );
        }
        if (journal.phase !== "checkout_cleanup_started") {
          throw new GitServiceError(
            "command_failed",
            "The managed checkout cleanup phase could not be verified.",
          );
        }
        if (
          !(await this.managedWorktreeCheckoutRootMatches(
            checkoutRemovalPath!,
            worktreeDevice,
            worktreeInode,
          ))
        ) {
          throw new ManagedWorktreeRemoverError("identity_changed");
        }
        await this.worktreeDirectoryRemover({
          path: checkoutRemovalPath!,
          device: worktreeDevice,
          inode: worktreeInode,
          authorizedManifestDigest: journal.checkoutManifestDigest ?? undefined,
          authorize: async (scannedPath, manifestDigest) => {
            const status = parseGitStatus(
              (
                await this.run(repo.cwd, [
                  `--git-dir=${adminRemovalPath!}`,
                  `--work-tree=${scannedPath}`,
                  ...MANAGED_STATUS_ARGS,
                ])
              ).stdout,
            );
            if (
              (await this.managedWorktreeDeletionBlocked(activePolicy, status, {
                cwd: repo.cwd,
                args: [`--git-dir=${adminRemovalPath!}`, `--work-tree=${scannedPath}`],
              })) !== undefined
            ) {
              throw new GitServiceError(
                "dirty_worktree",
                "The managed worktree changed after its deletion scan and was preserved for review.",
              );
            }
            // The durable snapshot tree is the archival-capture boundary:
            // recompute the captured checkout and require equality so content
            // changed after the snapshot can never be silently discarded.
            if (activePolicy.mode === "safe" && activePolicy.snapshotTree !== null) {
              // The snapshot ref is the durable Git anchor that keeps the
              // captured commit reachable for manual inspection or recovery. If
              // another Git process removed or moved it after capture, this
              // deletion would still pass the tree comparison below without an
              // intact Git anchor, so verify the anchor before removing the
              // checkout.
              if (
                activePolicy.snapshotId !== null &&
                (await this.managedWorktreeSnapshotAnchorTree(
                  repo.cwd,
                  activePolicy.snapshotId,
                  activePolicy.snapshotCommit,
                )) !== activePolicy.snapshotTree
              ) {
                throw new GitServiceError(
                  "dirty_worktree",
                  "The managed worktree's snapshot anchor no longer describes its captured tree. Keep the worktree or confirm a force deletion.",
                );
              }
              await this.temporaryIndexPath(async (indexPath) => {
                const currentTree = await this.captureWorktreeTreeOid(repo.cwd, {
                  gitDir: adminRemovalPath!,
                  workTree: scannedPath,
                  indexPath,
                  signal,
                });
                if (currentTree !== activePolicy.snapshotTree) {
                  throw new GitServiceError(
                    "dirty_worktree",
                    "The managed worktree changed after its snapshot was captured and was preserved for review.",
                  );
                }
              });
            }
            journal = await this.replaceWorktreeRemovalJournal(
              removal.journal,
              journal!,
              journal!.phase,
              { checkoutManifestDigest: manifestDigest },
            );
          },
        });
        checkoutQuarantined = false;
        checkoutRemovalPath = undefined;
      }
      if (journal.phase === "checkout_cleanup_started") {
        journal = await this.replaceWorktreeRemovalJournal(
          removal.journal,
          journal,
          "checkout_complete",
        );
      }
      if (journal.phase === "checkout_complete") {
        journal = await this.replaceWorktreeRemovalJournal(
          removal.journal,
          journal,
          "admin_cleanup_started",
        );
      }
      if (journal.phase !== "admin_cleanup_started") {
        throw new GitServiceError(
          "command_failed",
          "The managed worktree administrative cleanup phase could not be verified.",
        );
      }
      if (adminQuarantined) {
        if (adminRemovalPath === removal.gitDir) {
          await this.worktreeAdminIdentity(
            adminRemovalPath,
            originalGitDir,
            worktreePath,
            ownershipToken,
            adminIdentity,
          );
        } else if (
          !(await this.managedWorktreeCheckoutRootMatches(
            adminRemovalPath!,
            adminIdentity.device,
            adminIdentity.inode,
          ))
        ) {
          throw new ManagedWorktreeRemoverError("identity_changed");
        }
        await this.worktreeDirectoryRemover({
          path: adminRemovalPath!,
          device: adminIdentity.device,
          inode: adminIdentity.inode,
          authorizedManifestDigest: journal.adminManifestDigest ?? undefined,
          authorize: async (scannedPath, manifestDigest) => {
            await this.worktreeAdminIdentity(
              scannedPath,
              originalGitDir,
              worktreePath,
              ownershipToken,
              adminIdentity,
            );
            journal = await this.replaceWorktreeRemovalJournal(
              removal.journal,
              journal!,
              journal!.phase,
              { adminManifestDigest: manifestDigest },
            );
          },
        });
        adminQuarantined = false;
        adminRemovalPath = undefined;
      }
    } catch (error) {
      const requiresReview =
        (error instanceof ManagedWorktreeRemoverError &&
          (error.failure === "identity_changed" || error.failure === "mutation_detected")) ||
        (error instanceof GitServiceError &&
          (error.code === "dirty_worktree" ||
            /changed|conflict|identity|preserved|could not be verified/u.test(error.message)));
      if (requiresReview) {
        await this.replaceWorktreeRemovalJournal(removal.journal, journal, "needs_review").catch(
          () => undefined,
        );
      }
      if (error instanceof ManagedWorktreeRemoverError) {
        throw new GitServiceError("command_failed", error.message, error);
      }
      throw error;
    }
    return this.replaceWorktreeRemovalJournal(removal.journal, journal, "filesystem_complete");
  }

  private async rollbackCreatedWorktree(
    repo: GitRepository,
    worktreePath: string,
    branch: string,
    createdFromHead: string,
    createdByCommand: boolean,
    identity?: GitWorktreeRollbackIdentity,
    provisionedIgnored?: readonly string[],
  ): Promise<unknown | undefined> {
    const rollbackPolicy = normalizedDeletionPolicy({ provisionedIgnored });
    let rollbackError: unknown;
    let removalJournal: GitWorktreeRemovalJournal | undefined;
    let worktrees: GitWorktree[];
    try {
      worktrees = await this.inspectWorktrees(repo, repo.cwd);
    } catch (error) {
      return error;
    }
    const registrationHint = worktrees.find(
      (worktree) =>
        worktree.branch === branch && path.resolve(worktree.path) === path.resolve(worktreePath),
    );

    if (!registrationHint) {
      // A failed command may leave an unrelated directory at the randomized
      // target. With no exact Git registration, Aiden has no filesystem
      // deletion authority. A command that definitely returned success still
      // owns its unchanged branch ref, which can be removed atomically.
      if (createdByCommand) {
        try {
          await this.deleteBranchRefIfMatches(repo, branch, createdFromHead);
        } catch (error) {
          return error;
        }
      }
      return undefined;
    }
    if (!identity) {
      return new GitPreservedWorktreeError(
        "command_failed",
        "The partially created worktree has no stable ownership identity and was preserved.",
      );
    }

    let registration: GitWorktree | undefined;
    try {
      registration = await this.managedWorktreeRegistration(
        repo,
        worktrees,
        worktreePath,
        branch,
        identity.worktreeGitDir,
        identity.ownershipToken,
      );
    } catch (error) {
      return error;
    }
    if (
      !registration ||
      registration.branch !== branch ||
      path.resolve(registration.path) !== path.resolve(worktreePath)
    ) {
      return new GitPreservedWorktreeError(
        "command_failed",
        "The partially created worktree changed ownership before rollback.",
      );
    }
    if (registration.head !== createdFromHead) {
      return new GitPreservedWorktreeError(
        "command_failed",
        "The partially created worktree changed identity before rollback.",
      );
    }

    if (
      !(await this.managedWorktreeCheckoutMatches(
        worktreePath,
        identity.worktreeGitDir,
        identity.worktreeDevice,
        identity.worktreeInode,
      ))
    ) {
      return new GitPreservedWorktreeError(
        "command_failed",
        "The partially created worktree checkout identity could not be verified.",
      );
    }

    try {
      const status = parseGitStatus(
        (await this.run(worktreePath, [...MANAGED_STATUS_ARGS])).stdout,
      );
      let unknownIgnored = status.ignored > status.ignoredPaths.length;
      if (!unknownIgnored) {
        const expanded = await this.expandIgnoredStatusPaths(
          { cwd: worktreePath },
          status.ignoredPaths,
        );
        unknownIgnored =
          expanded === undefined ||
          expanded.some((entry) => !rollbackPolicy.allowedIgnored.has(entry));
      }
      if (status.uncommitted > 0 || unknownIgnored) {
        return new GitPreservedWorktreeError(
          "dirty_worktree",
          "The partially created worktree contains uncommitted, untracked, or ignored files and was preserved for inspection.",
        );
      }
      if (
        !(await this.managedWorktreeCheckoutMatches(
          worktreePath,
          identity.worktreeGitDir,
          identity.worktreeDevice,
          identity.worktreeInode,
        ))
      ) {
        return new GitPreservedWorktreeError(
          "command_failed",
          "The partially created worktree changed identity at the rollback boundary.",
        );
      }
      removalJournal = await this.quarantineAndRemoveManagedWorktree(
        repo,
        worktreePath,
        identity.worktreeGitDir,
        identity.ownershipToken,
        identity.worktreeDevice,
        identity.worktreeInode,
        branch,
        createdFromHead,
        rollbackPolicy,
        undefined,
        () => undefined,
      );
    } catch (error) {
      rollbackError ??= error;
    }
    try {
      const remaining = await this.inspectWorktrees(repo, repo.cwd);
      const registrationRemains = remaining.some(
        (worktree) =>
          worktree.branch === branch && path.resolve(worktree.path) === path.resolve(worktreePath),
      );
      const branchInUse = remaining.some((worktree) => worktree.branch === branch);
      if (!rollbackError && !registrationRemains && !branchInUse) {
        await this.deleteBranchRefIfMatches(repo, branch, createdFromHead);
      } else if (!rollbackError) {
        rollbackError = new GitServiceError(
          "command_failed",
          "The partially created worktree remained registered after rollback.",
        );
      }
    } catch (error) {
      rollbackError ??= error;
    }
    if (!rollbackError && removalJournal) {
      try {
        await this.clearWorktreeRemovalJournal(
          worktreePath,
          identity!.worktreeGitDir,
          identity!.ownershipToken,
          removalJournal,
        );
      } catch (error) {
        rollbackError = error;
      }
    }
    return rollbackError;
  }

  private async deleteBranchRefIfMatches(
    repo: GitRepository,
    branch: string,
    expectedHead: string,
    signal?: AbortSignal,
  ): Promise<boolean> {
    const refName = `refs/heads/${branch}`;
    try {
      // The expected old object makes deletion one compare-and-swap operation.
      // A preceding show-ref cannot provide this authority because an external
      // Git process may advance or recreate the branch before deletion.
      await this.run(repo.cwd, ["update-ref", "-d", refName, expectedHead], {
        mutation: true,
        signal,
      });
      return true;
    } catch (error) {
      if (
        error instanceof GitServiceError &&
        (error.code === "aborted" || error.code === "output_limit" || error.code === "timeout")
      ) {
        throw error;
      }
      const current = await this.run(repo.cwd, ["show-ref", "--verify", "--hash", refName], {
        allowExitCodes: [1],
        signal,
      });
      if (current.exitCode !== 0 || current.stdout.trim() !== expectedHead) return false;
      throw error;
    }
  }

  private async inspectNewlyCreatedWorktree(
    repo: GitRepository,
    worktreePath: string,
    branch: string,
    expectedHead: string,
  ): Promise<{ created: GitWorktree; worktreeGitDir: string }> {
    try {
      const canonicalPath = await fs.realpath(worktreePath);
      const dotGitPath = path.join(canonicalPath, ".git");
      const dotGitStat = await fs.lstat(dotGitPath);
      if (dotGitStat.isFile() && !dotGitStat.isSymbolicLink()) {
        const dotGitRaw = await fs.readFile(dotGitPath, "utf8");
        const match = /^gitdir:\s*(.+?)\r?\n?$/u.exec(dotGitRaw);
        if (match) {
          const rawGitDir = path.isAbsolute(match[1])
            ? match[1]
            : path.resolve(canonicalPath, match[1]);
          const worktreeGitDir = this.validatedWorktreeGitDir(repo, await fs.realpath(rawGitDir));
          const [backlinkRaw, headRaw, commondirRaw] = await Promise.all([
            fs.readFile(path.join(worktreeGitDir, "gitdir"), "utf8"),
            fs.readFile(path.join(worktreeGitDir, "HEAD"), "utf8"),
            fs.readFile(path.join(worktreeGitDir, "commondir"), "utf8"),
          ]);
          const backlinkTrimmed = backlinkRaw.trim();
          const backlinkPath = path.isAbsolute(backlinkTrimmed)
            ? backlinkTrimmed
            : path.resolve(worktreeGitDir, backlinkTrimmed);
          const commondirTrimmed = commondirRaw.trim();
          const commondirPath = path.isAbsolute(commondirTrimmed)
            ? commondirTrimmed
            : path.resolve(worktreeGitDir, commondirTrimmed);
          const [resolvedBacklink, resolvedCommondir] = await Promise.all([
            fs.realpath(backlinkPath),
            fs.realpath(commondirPath),
          ]);
          if (
            resolvedBacklink === dotGitPath &&
            resolvedCommondir === repo.commonDir &&
            headRaw.trim() === `ref: refs/heads/${branch}`
          ) {
            return {
              created: {
                path: canonicalPath,
                head: expectedHead,
                branch,
                bare: false,
                detached: false,
                current: true,
              },
              worktreeGitDir,
            };
          }
        }
      }
    } catch {
      // Fall back to Git's porcelain inspection on any unexpected layout.
    }
    const created = (await this.inspectWorktrees(repo, worktreePath)).find(
      (worktree) => worktree.branch === branch,
    );
    if (!created)
      throw new GitServiceError(
        "command_failed",
        "Git created the worktree but Aiden could not inspect it.",
      );
    const gitDirResult = await this.run(created.path, [
      "rev-parse",
      "--path-format=absolute",
      "--git-dir",
    ]);
    const worktreeGitDir = this.validatedWorktreeGitDir(
      repo,
      await fs.realpath(gitDirResult.stdout.trim()),
    );
    return { created, worktreeGitDir };
  }

  async createWorktree(
    cwd: string,
    root: string,
    branch: string,
    signal?: AbortSignal,
    options?: GitCreateWorktreeOptions,
  ): Promise<GitCreatedWorktree> {
    const repo = this.requireRepository(await this.verifyAdmissionRepository(cwd));
    await this.validateBranchName(repo, branch);
    const requestedOwnershipToken =
      options?.ownershipToken === undefined
        ? undefined
        : this.validatedWorktreeOwnershipToken(options.ownershipToken);
    const additionalAllocationBytes = options?.additionalAllocationBytes ?? 0;
    if (!Number.isSafeInteger(additionalAllocationBytes) || additionalAllocationBytes < 0) {
      throw new GitServiceError("invalid_input", "The worktree capacity reserve is invalid.");
    }
    const createdWorktree = await this.enqueueMutation(repo.commonDir, async () => {
      const [createdFromHead, exists] = await Promise.all([
        options?.startPoint === undefined
          ? this.requireHead(repo)
          : this.requireStartCommit(repo, options.startPoint, signal),
        this.run(repo.cwd, ["show-ref", "--verify", "--quiet", `refs/heads/${branch}`], {
          allowExitCodes: [1],
          signal,
        }),
      ]);
      if (exists.exitCode === 0)
        throw new GitServiceError("invalid_ref", `Branch “${branch}” already exists.`);
      const checkoutBytes = await this.managedWorktreeCheckoutBytesForRepo(repo, createdFromHead);
      const totalAllocationBytes = checkoutBytes + additionalAllocationBytes;
      if (!Number.isSafeInteger(totalAllocationBytes)) {
        throw new GitServiceError(
          "unsupported_scope",
          "The checkout is too large to estimate safely.",
        );
      }
      await checkWorktreeAllocation(root, repo.commonDir, totalAllocationBytes);

      const repositoryId = createHash("sha256").update(repo.commonDir).digest("hex").slice(0, 12);
      const repositoryName =
        path.basename(repo.topLevel).replace(/[^a-zA-Z0-9._-]+/g, "-") || "repository";
      const branchSlug =
        branch.replace(/[^a-zA-Z0-9._-]+/g, "-").replace(/^-+|-+$/g, "") || "branch";
      await fs.mkdir(root, { recursive: true, mode: 0o700 });
      const managedRoot = await fs.realpath(root);
      const repositoryRoot = path.join(managedRoot, `${repositoryName}-${repositoryId}`);
      await fs.mkdir(repositoryRoot, { recursive: true, mode: 0o700 });
      const worktreePath = path.join(repositoryRoot, `${branchSlug}-${randomUUID().slice(0, 8)}`);
      let createdByCommand = false;
      let rollbackIdentity: GitWorktreeRollbackIdentity | undefined;
      try {
        // Other Git clients do not share our mutation queue. Use the captured
        // commit so the checkout and its rollback identity cannot diverge when
        // the source HEAD moves while creation is in progress.
        await this.run(
          repo.cwd,
          ["worktree", "add", "-b", branch, "--", worktreePath, createdFromHead],
          {
            hooksDisabled: true,
            mutation: true,
            signal,
            extraConfig: parallelCheckoutConfig(),
          },
        );
        createdByCommand = true;
        const { created, worktreeGitDir } = await this.inspectNewlyCreatedWorktree(
          repo,
          worktreePath,
          branch,
          createdFromHead,
        );
        const ownershipToken = requestedOwnershipToken ?? randomUUID();
        await this.persistWorktreeOwnership(worktreeGitDir, ownershipToken);
        const checkoutIdentity = await fs.lstat(created.path);
        if (!checkoutIdentity.isDirectory() || checkoutIdentity.isSymbolicLink()) {
          throw new GitServiceError(
            "command_failed",
            "The managed worktree checkout identity could not be verified.",
          );
        }
        rollbackIdentity = {
          worktreeGitDir,
          ownershipToken,
          worktreeDevice: checkoutIdentity.dev,
          worktreeInode: checkoutIdentity.ino,
        };
        const relativeWorkspacePath = path.relative(repo.topLevel, repo.cwd);
        const workspacePath = path.join(created.path, relativeWorkspacePath);
        if (!(await fs.stat(workspacePath)).isDirectory()) {
          throw new GitServiceError(
            "command_failed",
            "The workspace subfolder is not present in HEAD, so Aiden did not widen access to the repository root.",
          );
        }
        return {
          ...created,
          branch,
          workspacePath,
          repositoryPath: repo.topLevel,
          worktreeGitDir,
          ownershipToken,
          worktreeDevice: checkoutIdentity.dev,
          worktreeInode: checkoutIdentity.ino,
          createdFromHead,
        };
      } catch (error) {
        const rollbackError = await this.rollbackCreatedWorktree(
          repo,
          worktreePath,
          branch,
          createdFromHead,
          createdByCommand,
          rollbackIdentity,
          options?.provisionedIgnored,
        );
        if (rollbackError) {
          throw new GitServiceError(
            "command_failed",
            "Git worktree creation failed, and Aiden could not fully roll it back. Inspect `git worktree list` before retrying.",
            { operationError: error, rollbackError },
          );
        }
        throw error;
      }
    });
    // Seed display-only `repositoryCache` / `infoCache` after `enqueueMutation`
    // settles its post-mutation invalidation so immediate display reads
    // (`workspaces:gitInfo`, `generationGitContext`) avoid redundant cold spawns.
    await this.seedCreatedWorktreeDisplayCache(repo, createdWorktree, branch);
    return createdWorktree;
  }

  async rollbackWorktree(
    cwd: string,
    created: GitCreatedWorktree,
    options?: { provisionedIgnored?: readonly string[] },
  ): Promise<void> {
    const repo = this.requireRepository(await this.repository(cwd));
    await this.enqueueMutation(repo.commonDir, async () => {
      const rollbackError = await this.rollbackCreatedWorktree(
        repo,
        created.path,
        created.branch,
        created.createdFromHead,
        true,
        {
          worktreeGitDir: created.worktreeGitDir,
          ownershipToken: created.ownershipToken,
          worktreeDevice: created.worktreeDevice,
          worktreeInode: created.worktreeInode,
        },
        options?.provisionedIgnored,
      );
      if (rollbackError) {
        throw new GitServiceError(
          "command_failed",
          "Aiden could not fully roll back the managed worktree.",
          rollbackError,
        );
      }
    });
  }

  async deleteManagedWorktree(
    cwd: string,
    worktreePath: string,
    branch: string,
    createdFromHead: string,
    signal?: AbortSignal,
    worktreeGitDir?: string,
    ownershipToken?: string,
    worktreeDevice?: number,
    worktreeInode?: number,
    retainRemovalJournal = false,
    lifecycle?: ManagedWorktreeDeletionLifecycle,
  ): Promise<GitDeleteWorktreeResult> {
    const lifecyclePolicy = normalizedDeletionPolicy(lifecycle);
    let destructiveMutationAttempted = false;
    try {
      const repo = this.requireRepository(await this.repository(cwd));
      return await this.enqueueMutation(repo.commonDir, async () => {
        if (!worktreeGitDir || !ownershipToken) {
          throw new GitServiceError(
            "command_failed",
            "This legacy managed worktree has no verifiable Aiden ownership marker and cannot be deleted automatically.",
          );
        }
        if (
          !Number.isSafeInteger(worktreeDevice) ||
          !Number.isSafeInteger(worktreeInode) ||
          worktreeDevice! < 0 ||
          worktreeInode! < 0
        ) {
          throw new GitServiceError(
            "command_failed",
            "This legacy managed worktree has no verifiable checkout identity and cannot be deleted automatically.",
          );
        }
        const removal = this.managedWorktreeRemovalPaths(
          worktreePath,
          this.validatedWorktreeGitDir(repo, worktreeGitDir),
          ownershipToken,
        );
        const journalPending = await this.pathExists(removal.journal);
        const recoveryPending =
          (await this.pathExists(removal.checkout)) ||
          (await this.pathExists(removal.checkoutAuthorization)) ||
          (await this.pathExists(removal.gitDir)) ||
          (await this.pathExists(removal.gitDirAuthorization)) ||
          journalPending;
        if (journalPending) destructiveMutationAttempted = true;
        if (!recoveryPending) {
          const worktrees = await this.inspectWorktrees(repo, repo.cwd);
          const registered = await this.managedWorktreeRegistration(
            repo,
            worktrees,
            worktreePath,
            branch,
            worktreeGitDir,
            ownershipToken,
          );
          if (!registered) {
            throw new GitServiceError(
              "command_failed",
              "This managed worktree is no longer registered.",
            );
          }
          if (path.resolve(registered.path) !== path.resolve(worktreePath)) {
            throw new GitServiceError(
              "command_failed",
              "This managed worktree moved or changed identity outside Aiden. Restore its original path and branch before deleting it from Aiden.",
            );
          }
          if (registered.branch !== branch) {
            throw new GitServiceError(
              "command_failed",
              "This managed worktree changed branches or became detached. Restore its original branch before deleting it from Aiden.",
            );
          }
          const status = parseGitStatus(
            (await this.run(worktreePath, [...MANAGED_STATUS_ARGS])).stdout,
          );
          const blocked = await this.managedWorktreeDeletionBlocked(lifecyclePolicy, status, {
            cwd: worktreePath,
          });
          if (blocked === "unknown_ignored") {
            throw new GitServiceError(
              "dirty_worktree",
              "This managed worktree contains ignored files Aiden did not provision. Remove them or confirm a force deletion.",
            );
          }
          if (blocked !== undefined) {
            throw new GitServiceError(
              "dirty_worktree",
              "Remove, commit, stash, or discard every uncommitted, untracked, and ignored file before deleting this worktree.",
            );
          }
          // A safe deletion requires a durable archival snapshot before
          // removal, so prove the Git anchor that keeps the captured commit
          // reachable for manual recovery still describes the captured tree
          // before anything is quarantined or removed.
          if (
            lifecyclePolicy.mode === "safe" &&
            lifecyclePolicy.snapshotId !== null &&
            lifecyclePolicy.snapshotTree !== null &&
            (await this.managedWorktreeSnapshotAnchorTree(
              repo.cwd,
              lifecyclePolicy.snapshotId,
              lifecyclePolicy.snapshotCommit,
            )) !== lifecyclePolicy.snapshotTree
          ) {
            throw new GitServiceError(
              "dirty_worktree",
              "This managed worktree's snapshot anchor no longer describes its captured tree. Keep this worktree or confirm a force deletion.",
            );
          }
          // Re-check the checkout itself at the destructive boundary. Git's
          // registration and Aiden's administrative marker can both remain valid
          // after the original directory is renamed and an unrelated replacement
          // copies its checkout-side .git pointer into the stale path.
          if (
            !(await this.managedWorktreeCheckoutMatches(
              worktreePath,
              worktreeGitDir,
              worktreeDevice!,
              worktreeInode!,
            ))
          ) {
            throw new GitServiceError(
              "command_failed",
              "This managed worktree moved or changed identity outside Aiden. Restore its original path and branch before deleting it from Aiden.",
            );
          }
        }
        const removalJournal = await this.quarantineAndRemoveManagedWorktree(
          repo,
          worktreePath,
          worktreeGitDir,
          ownershipToken,
          worktreeDevice!,
          worktreeInode!,
          branch,
          createdFromHead,
          lifecyclePolicy,
          signal,
          () => {
            destructiveMutationAttempted = true;
          },
        );
        const branchDeleted = await this.deleteBranchRefIfMatches(
          repo,
          branch,
          createdFromHead,
          signal,
        );
        if (!retainRemovalJournal) {
          await this.clearWorktreeRemovalJournal(
            worktreePath,
            worktreeGitDir,
            ownershipToken,
            removalJournal,
          );
        }
        return { branchDeleted };
      });
    } catch (error) {
      if (error instanceof GitManagedWorktreeDeleteError) throw error;
      if (error instanceof GitServiceError) {
        throw new GitManagedWorktreeDeleteError(error, destructiveMutationAttempted);
      }
      throw new GitManagedWorktreeDeleteError(
        new GitServiceError(
          "command_failed",
          "Aiden could not delete the managed worktree.",
          error,
        ),
        destructiveMutationAttempted,
      );
    }
  }

  private assertJournalMatchesRemoval(
    removal: ReturnType<GitService["managedWorktreeRemovalPaths"]>,
    journal: GitWorktreeRemovalJournal,
    worktreePath: string,
    worktreeGitDir: string,
    ownershipToken: string,
  ): void {
    if (
      journal.checkoutPath !== worktreePath ||
      journal.checkoutAuthorization !== removal.checkoutAuthorization ||
      journal.checkoutQuarantine !== removal.checkout ||
      journal.gitDir !== worktreeGitDir ||
      journal.gitDirAuthorization !== removal.gitDirAuthorization ||
      journal.gitDirQuarantine !== removal.gitDir ||
      journal.ownershipToken !== ownershipToken
    ) {
      throw new GitServiceError(
        "command_failed",
        "The managed worktree deletion journal does not match this workspace.",
      );
    }
  }

  async finalizeManagedWorktreeDeletion(
    worktreePath: string,
    worktreeGitDir: string,
    ownershipToken: string,
  ): Promise<void> {
    const removal = this.managedWorktreeRemovalPaths(worktreePath, worktreeGitDir, ownershipToken);
    const journal = await this.readWorktreeRemovalJournal(removal.journal);
    if (!journal) return;
    this.assertJournalMatchesRemoval(
      removal,
      journal,
      worktreePath,
      worktreeGitDir,
      ownershipToken,
    );
    if (journal.phase !== "filesystem_complete") {
      throw new GitServiceError(
        "command_failed",
        "The managed worktree deletion has not completed its filesystem transaction.",
      );
    }
    if (
      (await this.pathExists(removal.checkout)) ||
      (await this.pathExists(removal.checkoutAuthorization)) ||
      (await this.pathExists(removal.gitDir)) ||
      (await this.pathExists(removal.gitDirAuthorization))
    ) {
      throw new GitServiceError(
        "command_failed",
        "The managed worktree deletion is not ready to finalize.",
      );
    }
    await this.clearWorktreeRemovalJournal(worktreePath, worktreeGitDir, ownershipToken, journal);
  }

  async finalizeOrphanedManagedWorktreeDeletionJournals(
    worktreeRoot: string,
    referencedOwnershipTokens: ReadonlySet<string> = new Set(),
    onError: (error: unknown) => void = () => undefined,
  ): Promise<number> {
    const canonicalRoot = await fs.realpath(worktreeRoot);
    const rootStat = await fs.lstat(canonicalRoot);
    if (!rootStat.isDirectory() || rootStat.isSymbolicLink()) {
      throw new GitServiceError(
        "command_failed",
        "Aiden's managed worktree root could not be verified.",
      );
    }

    const repositoryEntries = await fs.readdir(canonicalRoot, { withFileTypes: true });
    if (repositoryEntries.length > 4_096) {
      throw new GitServiceError(
        "command_failed",
        "Aiden's managed worktree root contains too many entries to reconcile safely.",
      );
    }

    let finalized = 0;
    for (const repositoryEntry of repositoryEntries) {
      if (!repositoryEntry.isDirectory() || repositoryEntry.isSymbolicLink()) continue;
      const repositoryRoot = path.join(canonicalRoot, repositoryEntry.name);
      try {
        const [repositoryStat, canonicalRepositoryRoot] = await Promise.all([
          fs.lstat(repositoryRoot),
          fs.realpath(repositoryRoot),
        ]);
        if (
          !repositoryStat.isDirectory() ||
          repositoryStat.isSymbolicLink() ||
          canonicalRepositoryRoot !== repositoryRoot
        ) {
          continue;
        }
        const entries = await fs.readdir(repositoryRoot, { withFileTypes: true });
        if (entries.length > 4_096) {
          throw new GitServiceError(
            "command_failed",
            "A managed worktree repository contains too many entries to reconcile safely.",
          );
        }
        for (const entry of entries) {
          const match =
            entry.isFile() &&
            !entry.isSymbolicLink() &&
            /^\.aiden-removing-([0-9a-f-]+)\.json$/u.exec(entry.name);
          if (!match) continue;
          const journalPath = path.join(repositoryRoot, entry.name);
          try {
            const ownershipToken = this.validatedWorktreeOwnershipToken(match[1]!);
            if (referencedOwnershipTokens.has(ownershipToken)) continue;
            const journal = await this.readWorktreeRemovalJournal(journalPath);
            if (!journal) continue;
            const removal = this.managedWorktreeRemovalPaths(
              journal.checkoutPath,
              journal.gitDir,
              ownershipToken,
            );
            if (
              journalPath !== removal.journal ||
              journal.ownershipToken !== ownershipToken ||
              journal.checkoutAuthorization !== removal.checkoutAuthorization ||
              journal.checkoutQuarantine !== removal.checkout ||
              journal.gitDirAuthorization !== removal.gitDirAuthorization ||
              journal.gitDirQuarantine !== removal.gitDir
            ) {
              throw new GitServiceError(
                "command_failed",
                "The orphaned managed worktree deletion journal could not be verified.",
              );
            }
            if (journal.phase !== "filesystem_complete") continue;
            const remainingPath = await Promise.all([
              this.pathExists(journal.checkoutPath),
              this.pathExists(journal.checkoutAuthorization),
              this.pathExists(journal.checkoutQuarantine),
              this.pathExists(journal.gitDir),
              this.pathExists(journal.gitDirAuthorization),
              this.pathExists(journal.gitDirQuarantine),
            ]);
            if (remainingPath.some(Boolean)) continue;
            await this.clearWorktreeRemovalJournal(
              journal.checkoutPath,
              journal.gitDir,
              ownershipToken,
              journal,
            );
            finalized += 1;
          } catch (error) {
            onError(error);
          }
        }
      } catch (error) {
        onError(error);
      }
    }
    return finalized;
  }

  async managedWorktreeDeletionPending(
    worktreePath: string,
    worktreeGitDir: string,
    ownershipToken: string,
  ): Promise<boolean> {
    const removal = this.managedWorktreeRemovalPaths(worktreePath, worktreeGitDir, ownershipToken);
    const journal = await this.readWorktreeRemovalJournal(removal.journal);
    if (!journal) return false;
    this.assertJournalMatchesRemoval(
      removal,
      journal,
      worktreePath,
      worktreeGitDir,
      ownershipToken,
    );
    return true;
  }

  /** Resolve the canonical Git paths the lifecycle layer needs. */
  async repositoryPaths(cwd: string): Promise<{ topLevel: string; commonDir: string }> {
    const repo = this.requireRepository(await this.repository(cwd));
    return { topLevel: repo.topLevel, commonDir: repo.commonDir };
  }

  /** Raw `git` output for narrow service-layer primitives (e.g. ls-files). */
  async listFiles(cwd: string, args: readonly string[]): Promise<string> {
    await this.requireRepository(await this.repository(cwd));
    return (await this.run(cwd, [...args])).stdout;
  }

  /**
   * Filter repository-root-relative `paths` to those ignored by Git's standard
   * ignore rules (`.gitignore`, `.git/info/exclude`, and global excludes).
   */
  async checkIgnoredPaths(
    cwd: string,
    paths: readonly string[],
    signal?: AbortSignal,
  ): Promise<string[]> {
    if (paths.length === 0) return [];
    const repo = this.requireRepository(await this.repository(cwd, signal));
    // `git check-ignore --stdin` interprets leading `:` as pathspec magic
    // (e.g. `:/b.log`, `:!c.log`, `:(icase).env`) and refuses `--literal-pathspecs`.
    // Prefixing every path with `./` forces literal matching at `repo.topLevel`.
    const originalByPrefixed = new Map<string, string>();
    const prefixed: string[] = [];
    for (const entry of paths) {
      if (entry.includes("\u0000")) {
        throw new GitServiceError("invalid_input", "Ignored path contains an invalid character.");
      }
      const literal = `./${entry}`;
      if (!originalByPrefixed.has(literal)) {
        originalByPrefixed.set(literal, entry);
        prefixed.push(literal);
      }
    }
    const stdin = `${prefixed.join("\u0000")}\u0000`;
    // `git check-ignore` exits with 1 when none of the candidate paths are ignored.
    const result = await this.run(repo.topLevel, ["check-ignore", "-z", "--stdin"], {
      allowExitCodes: [1],
      stdin,
      signal,
    });
    const matched: string[] = [];
    for (const record of result.stdout.split("\u0000")) {
      if (!record) continue;
      const original = originalByPrefixed.get(record);
      if (original !== undefined) matched.push(original);
    }
    return matched;
  }

  /** Bound a complete immutable checkout, including EOL expansion and file overhead.
   * Attribute inspection uses an isolated index, never the user's index or filters.
   */
  async managedWorktreeCheckoutBytes(cwd: string, commit?: string): Promise<number> {
    const repo = this.requireRepository(await this.repository(cwd));
    return this.managedWorktreeCheckoutBytesForRepo(repo, commit);
  }

  private async managedWorktreeCheckoutBytesForRepo(
    repo: GitRepository,
    commit?: string,
  ): Promise<number> {
    const head = commit ?? (await this.requireHead(repo));
    if (!GIT_OBJECT_ID.test(head)) {
      throw new GitServiceError(
        "invalid_input",
        "The checkout estimate requires a commit identity.",
      );
    }
    const result = await this.run(repo.topLevel, ["ls-tree", "--full-tree", "-rlz", head, "--"]);
    if (Buffer.byteLength(result.stdout) > DEFAULT_MAX_BUFFER_BYTES) {
      throw new GitServiceError(
        "output_limit",
        "The checkout listing exceeds the safe admission limit.",
      );
    }
    let bytes = 0;
    const paths: string[] = [];
    for (const record of result.stdout.split("\u0000").filter(Boolean)) {
      const match = /^(\d{6}) (blob|commit) [0-9a-f]{40} +([0-9]+|-)\t([\s\S]+)$/u.exec(record);
      if (!match)
        throw new GitServiceError(
          "unsupported_scope",
          "The checkout size could not be determined safely.",
        );
      // Submodules are not recursively initialized by worktree add.
      bytes += match[2] === "blob" ? Number(match[3]) * 2 + 4096 : 4096;
      if (!Number.isSafeInteger(bytes))
        throw new GitServiceError(
          "unsupported_scope",
          "The checkout is too large to estimate safely.",
        );
      paths.push(match[4]);
    }
    if (paths.length === 0) return bytes;
    const temporary = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-checkout-estimate-"));
    try {
      const gitIndexFile = path.join(temporary, "index");
      await this.run(repo.topLevel, ["read-tree", head], { gitIndexFile, hooksDisabled: true });
      // Stream NUL-delimited (path, attribute, value) triples from a single
      // `check-attr --cached -z --all --stdin` invocation so repositories with
      // thousands of attributed files never overflow `maxBufferBytes` while still
      // evaluating `.gitattributes`, `info/attributes`, global attributes, and `includeIf`.
      let carry: Buffer = Buffer.alloc(0);
      let fieldIndex = 0;
      let currentAttr = "";
      const stdin = `${paths.join("\u0000")}\u0000`;
      await this.run(repo.topLevel, ["check-attr", "--cached", "-z", "--all", "--stdin"], {
        gitIndexFile,
        stdin,
        onStdoutChunk: (chunk) => {
          const buf = carry.length > 0 ? Buffer.concat([carry, chunk]) : chunk;
          let start = 0;
          while (start < buf.length) {
            const nul = buf.indexOf(0, start);
            if (nul === -1) break;
            if (fieldIndex === 1) {
              currentAttr = buf.subarray(start, nul).toString("utf8");
            } else if (fieldIndex === 2) {
              // Git cannot distinguish -filter from filter=unset here. A driver
              // can also activate only in the new worktree via includeIf, so the
              // source's filter config cannot safely resolve that ambiguity.
              // Disabled ident is safe: its false/sentinel values do not expand.
              const value = buf.subarray(start, nul).toString("utf8");
              if (
                currentAttr === "filter" ||
                currentAttr === "working-tree-encoding" ||
                (currentAttr === "ident" && value !== "unset" && value !== "unspecified")
              ) {
                throw new GitServiceError(
                  "unsupported_scope",
                  "Managed worktrees cannot safely estimate checkout filters, ident expansion or working-tree encodings. Use a checkout without these transformations.",
                );
              }
            }
            fieldIndex = (fieldIndex + 1) % 3;
            start = nul + 1;
          }
          carry = start < buf.length ? Buffer.from(buf.subarray(start)) : Buffer.alloc(0);
          if (carry.length > this.maxBufferBytes) {
            throw new GitServiceError(
              "output_limit",
              "Git produced more output than Aiden can safely process.",
            );
          }
        },
      });
      if (carry.length !== 0 || fieldIndex !== 0) {
        throw new GitServiceError(
          "unsupported_scope",
          "The checkout attributes could not be verified safely.",
        );
      }
    } finally {
      await fs.rm(temporary, { recursive: true, force: true });
    }
    return bytes;
  }

  /** Read the worktree's visible state for the service-layer deletion policy. */
  async managedWorktreeDirtyState(
    cwd: string,
    worktreePath: string,
    signal?: AbortSignal,
  ): Promise<ManagedWorktreeDirtyState> {
    await this.requireRepository(await this.repository(cwd, signal));
    const [head, status] = await Promise.all([
      this.run(worktreePath, ["rev-parse", "--verify", "HEAD"], { signal }),
      this.run(worktreePath, [...MANAGED_STATUS_ARGS], { signal }),
    ]);
    const parsed = parseGitStatus(status.stdout);
    return {
      head: head.stdout.trim(),
      uncommitted: parsed.uncommitted,
      ignored: parsed.ignored,
      ignoredPaths: parsed.ignoredPaths,
    };
  }

  /**
   * Commits on the branch that no remote holds, for Settings → Storage's
   * "safe to remove" check. A branch with no upstream counts every commit it
   * has that no remote-tracking ref contains; a branch with an upstream counts
   * only what it is ahead by.
   */
  async managedWorktreeUnpushedCommits(
    cwd: string,
    branch: string,
    signal?: AbortSignal,
  ): Promise<number> {
    await this.requireRepository(await this.repository(cwd, signal));
    const branchRef = `refs/heads/${branch}`;
    const upstream = await this.run(
      cwd,
      ["rev-parse", "--abbrev-ref", "--symbolic-full-name", `${branch}@{upstream}`],
      { allowExitCodes: [128], signal },
    ).catch(() => undefined);
    if (upstream && upstream.exitCode === 0) {
      const tracking = upstream.stdout.trim();
      if (tracking) {
        const counts = await this.run(cwd, ["rev-list", "--count", `${tracking}..${branchRef}`], {
          signal,
        });
        const ahead = Number(counts.stdout.trim());
        return Number.isSafeInteger(ahead) && ahead > 0 ? ahead : 0;
      }
    }
    // No upstream: any commit not reachable from a remote-tracking ref is local only.
    const remotes = await this.run(cwd, ["for-each-ref", "--format=%(refname)", "refs/remotes"], {
      signal,
    });
    const remoteRefs = remotes.stdout
      .split("\n")
      .map((line) => line.trim())
      .filter((line) => line.length > 0 && !line.endsWith("/HEAD"));
    // A failed count rejects: "nothing unpushed" is what lets a worktree be removed.
    const count = await this.run(
      cwd,
      remoteRefs.length > 0
        ? ["rev-list", "--count", branchRef, "--not", ...remoteRefs]
        : ["rev-list", "--count", branchRef],
      { signal },
    );
    const ahead = Number(count.stdout.trim());
    return Number.isSafeInteger(ahead) && ahead > 0 ? ahead : 0;
  }

  /**
   * Batched uncommitted/unpushed probe for Settings → Storage. Groups targets
   * by `repositoryPath` so repository discovery and `for-each-ref` run once per
   * repository instead of per worktree, then probes worktrees at bounded
   * concurrency. If a repository's shared read fails or overflows its output
   * cap, its targets fall back to per-worktree probes so one bad listing does
   * not null every worktree in that repository. Any failed, missing-branch, or
   * aborted target resolves to `null` so callers fail closed.
   */
  async managedWorktreeStates(
    targets: readonly ManagedWorktreeStateTarget[],
    options: { signal?: AbortSignal; concurrency?: number } = {},
  ): Promise<Array<ManagedWorktreeState | null>> {
    const results = new Array<ManagedWorktreeState | null>(targets.length).fill(null);
    if (targets.length === 0 || options.signal?.aborted) return results;

    const signal = options.signal;
    const rawConcurrency = options.concurrency;
    const concurrency =
      typeof rawConcurrency === "number" && Number.isFinite(rawConcurrency)
        ? Math.max(1, Math.floor(rawConcurrency))
        : DEFAULT_WORKTREE_STATE_CONCURRENCY;

    const groupsByRepo = new Map<
      string,
      Array<{ index: number; target: ManagedWorktreeStateTarget }>
    >();
    for (let index = 0; index < targets.length; index += 1) {
      const target = targets[index]!;
      const group = groupsByRepo.get(target.repositoryPath);
      if (group) group.push({ index, target });
      else groupsByRepo.set(target.repositoryPath, [{ index, target }]);
    }

    interface PreparedRepoGroup {
      repoTopLevel: string;
      refOids: Map<string, string>;
      branchUpstreams: Map<string, string>;
      remoteRefs: string[];
      remoteOids: Set<string>;
      items: Array<{ index: number; target: ManagedWorktreeStateTarget }>;
    }

    const repoEntries = [...groupsByRepo.entries()];
    const preparedGroups: PreparedRepoGroup[] = [];
    const fallbackItems: Array<{ index: number; target: ManagedWorktreeStateTarget }> = [];
    let nextRepoIndex = 0;
    const repoLimit = Math.min(concurrency, repoEntries.length);

    await Promise.all(
      Array.from({ length: repoLimit }, async () => {
        while (true) {
          if (signal?.aborted) return;
          const groupIndex = nextRepoIndex;
          if (groupIndex >= repoEntries.length) return;
          nextRepoIndex = groupIndex + 1;
          const [repositoryPath, items] = repoEntries[groupIndex]!;
          try {
            const repo = await this.repository(repositoryPath, signal);
            if (signal?.aborted) return;
            if (!repo) {
              fallbackItems.push(...items);
              continue;
            }
            const refsResult = await this.run(
              repo.topLevel,
              [
                "for-each-ref",
                "--format=%(refname)%09%(upstream)%09%(objectname)",
                "refs/heads",
                "refs/remotes",
              ],
              { signal },
            );
            const refOids = new Map<string, string>();
            const branchUpstreams = new Map<string, string>();
            const remoteRefs: string[] = [];
            const remoteOids = new Set<string>();
            for (const line of refsResult.stdout.split("\n")) {
              if (!line) continue;
              const [refname, upstream, oid] = line.split("\t");
              if (!refname || !oid) continue;
              refOids.set(refname, oid);
              if (refname.startsWith("refs/heads/")) {
                if (upstream) branchUpstreams.set(refname, upstream);
              } else if (refname.startsWith("refs/remotes/") && !refname.endsWith("/HEAD")) {
                remoteRefs.push(refname);
                remoteOids.add(oid);
              }
            }
            preparedGroups.push({
              repoTopLevel: repo.topLevel,
              refOids,
              branchUpstreams,
              remoteRefs,
              remoteOids,
              items,
            });
          } catch {
            if (signal?.aborted) return;
            // A failed or oversized shared listing falls back to per-worktree
            // probes rather than nulling every worktree in this repository.
            fallbackItems.push(...items);
          }
        }
      }),
    );

    if (signal?.aborted || (preparedGroups.length === 0 && fallbackItems.length === 0)) {
      return results;
    }

    type WorkItem =
      | {
          kind: "prepared";
          group: PreparedRepoGroup;
          index: number;
          target: ManagedWorktreeStateTarget;
        }
      | { kind: "fallback"; index: number; target: ManagedWorktreeStateTarget };
    const workItems: WorkItem[] = [];
    for (const group of preparedGroups) {
      for (const item of group.items) {
        workItems.push({
          kind: "prepared",
          group,
          index: item.index,
          target: item.target,
        });
      }
    }
    for (const item of fallbackItems) {
      workItems.push({ kind: "fallback", index: item.index, target: item.target });
    }

    let nextWorkIndex = 0;
    const workLimit = Math.min(concurrency, workItems.length);
    await Promise.all(
      Array.from({ length: workLimit }, async () => {
        while (true) {
          if (signal?.aborted) return;
          const workIndex = nextWorkIndex;
          if (workIndex >= workItems.length) return;
          nextWorkIndex = workIndex + 1;
          const workItem = workItems[workIndex]!;
          const { index, target } = workItem;
          if (workItem.kind === "fallback") {
            try {
              const [dirty, unpushed] = await Promise.all([
                this.managedWorktreeDirtyState(target.repositoryPath, target.worktreePath, signal),
                this.managedWorktreeUnpushedCommits(target.repositoryPath, target.branch, signal),
              ]);
              if (signal?.aborted) return;
              results[index] = { uncommitted: dirty.uncommitted, unpushed };
            } catch {
              // Individual failures stay null without affecting neighbouring targets.
            }
            continue;
          }
          const { group } = workItem;
          const branchRef = `refs/heads/${target.branch}`;
          const branchOid = group.refOids.get(branchRef);
          if (!branchOid) continue;

          const configuredUpstream = group.branchUpstreams.get(branchRef);
          const resolvedUpstream =
            configuredUpstream && group.refOids.has(configuredUpstream)
              ? configuredUpstream
              : undefined;

          const unpushedPromise = (async (): Promise<number> => {
            if (resolvedUpstream) {
              if (group.refOids.get(resolvedUpstream) === branchOid) return 0;
              const counts = await this.run(
                group.repoTopLevel,
                ["rev-list", "--count", `${resolvedUpstream}..${branchRef}`],
                { signal },
              );
              const ahead = Number(counts.stdout.trim());
              return Number.isSafeInteger(ahead) && ahead > 0 ? ahead : 0;
            }
            if (group.remoteOids.has(branchOid)) return 0;
            const counts = await this.run(
              group.repoTopLevel,
              group.remoteRefs.length > 0
                ? ["rev-list", "--count", branchRef, "--not", ...group.remoteRefs]
                : ["rev-list", "--count", branchRef],
              { signal },
            );
            const ahead = Number(counts.stdout.trim());
            return Number.isSafeInteger(ahead) && ahead > 0 ? ahead : 0;
          })();

          const statusPromise = this.run(target.worktreePath, [...STORAGE_WORKTREE_STATUS_ARGS], {
            signal,
          });

          try {
            const [unpushed, status] = await Promise.all([unpushedPromise, statusPromise]);
            if (signal?.aborted) continue;
            const parsed = parseGitStatus(status.stdout);
            results[index] = { uncommitted: parsed.uncommitted, unpushed };
          } catch {
            // Any failed or aborted worktree probe leaves results[index] = null.
          }
        }
      }),
    );

    return results;
  }

  /**
   * Expand `--ignored=matching` status records to file granularity for the
   * service layer's advisory deletion-policy check. Returns undefined when the
   * expansion exceeds the status path cap.
   */
  async expandManagedWorktreeIgnored(
    cwd: string,
    worktreePath: string,
    ignoredPaths: readonly string[],
  ): Promise<string[] | undefined> {
    await this.requireRepository(await this.repository(cwd));
    return this.expandIgnoredStatusPaths({ cwd: worktreePath }, ignoredPaths);
  }

  /**
   * Approximate bytes a snapshot adds to the object database: the content of
   * modified and non-ignored untracked files (staged blobs already exist, and
   * the object store dedupes identical content).
   */
  async managedWorktreeDirtyBytes(cwd: string, worktreePath: string): Promise<number> {
    await this.requireRepository(await this.repository(cwd));
    const result = await this.run(worktreePath, [
      "ls-files",
      "-z",
      "-m",
      "-o",
      "--exclude-standard",
    ]);
    let bytes = 0;
    for (const entry of result.stdout.split("\u0000")) {
      if (entry.length === 0) continue;
      try {
        const stat = await fs.lstat(path.join(worktreePath, entry));
        if (stat.isFile() && !stat.isSymbolicLink()) bytes += stat.size;
      } catch {
        // Content vanishing mid-estimate is fine; the boundary re-scans anyway.
      }
    }
    return bytes;
  }

  /** Resolve a branch's commit, or undefined when the branch does not exist. */
  async managedWorktreeBranchHead(cwd: string, branch: string): Promise<string | undefined> {
    const repo = this.requireRepository(await this.repository(cwd));
    await this.validateBranchName(repo, branch);
    // An exact ref lookup: for-each-ref patterns also match nested branches
    // (`refs/heads/<branch>/...`), which would report another branch's commit.
    const head = await this.optionalCommit(repo, `refs/heads/${branch}`);
    return head !== undefined && GIT_OBJECT_ID.test(head) ? head : undefined;
  }

  /**
   * Publish the worktree's complete non-ignored state as a synthetic commit at
   * refs/aiden/snapshots/<id>. The commit parents the worktree HEAD so every
   * local commit stays reachable, but it is never placed on a user branch.
   * The capture index is isolated, so a crashed write cannot corrupt the
   * worktree's real index.
   */
  async captureManagedWorktreeSnapshot(
    cwd: string,
    worktreePath: string,
    snapshotId: string,
    signal?: AbortSignal,
  ): Promise<ManagedWorktreeSnapshotCapture> {
    const ref = managedWorktreeSnapshotRef(snapshotId);
    const repo = this.requireRepository(await this.repository(cwd));
    return this.enqueueMutation(repo.commonDir, async () => {
      const head = (
        await this.run(worktreePath, ["rev-parse", "--verify", "HEAD"], { signal })
      ).stdout.trim();
      const tree = await this.temporaryIndexPath((indexPath) =>
        this.captureWorktreeTreeOid(worktreePath, { indexPath, signal }),
      );
      const commit = (
        await this.run(
          repo.cwd,
          ["commit-tree", tree, "-p", head, "-m", `aiden snapshot ${snapshotId}`],
          {
            mutation: true,
            signal,
            extraConfig: [
              ["user.name", "Aiden"],
              ["user.email", "aiden@localhost.invalid"],
            ],
          },
        )
      ).stdout.trim();
      // CAS against the zero object id so a snapshot ref is created exactly once.
      await this.run(repo.cwd, ["update-ref", ref, commit, "0".repeat(40)], {
        mutation: true,
        signal,
      });
      return { ref, commit, tree, head };
    });
  }

  /** Verify a snapshot ref exists and return its commit, else undefined. */
  async managedWorktreeSnapshotCommit(
    cwd: string,
    snapshotId: string,
  ): Promise<string | undefined> {
    const ref = managedWorktreeSnapshotRef(snapshotId);
    const repo = this.requireRepository(await this.repository(cwd));
    const result = await this.run(repo.cwd, [
      "for-each-ref",
      "--count=1",
      "--format=%(objectname)",
      ref,
    ]);
    const commit = result.stdout.trim();
    return GIT_OBJECT_ID.test(commit) ? commit : undefined;
  }

  /**
   * The captured tree the snapshot ref still anchors, or undefined when the ref
   * no longer resolves. Used to prove a safe deletion's archival snapshot ref
   * is still intact before the checkout is removed.
   */
  private async managedWorktreeSnapshotAnchorTree(
    cwd: string,
    snapshotId: string,
    expectedCommit: string | null,
  ): Promise<string | undefined> {
    if (expectedCommit === null) return undefined;
    const commit = await this.managedWorktreeSnapshotCommit(cwd, snapshotId);
    if (commit !== expectedCommit) return undefined;
    const repo = this.requireRepository(await this.repository(cwd));
    const result = await this.run(repo.cwd, ["rev-parse", "--verify", `${commit}^{tree}`]);
    const tree = result.stdout.trim();
    return GIT_OBJECT_ID.test(tree) ? tree : undefined;
  }

  /** CAS-delete a snapshot ref; a mismatched commit fails closed. */
  async deleteManagedWorktreeSnapshotRef(
    cwd: string,
    snapshotId: string,
    expectedCommit: string,
  ): Promise<boolean> {
    const ref = managedWorktreeSnapshotRef(snapshotId);
    const repo = this.requireRepository(await this.repository(cwd));
    return this.enqueueMutation(repo.commonDir, async () => {
      try {
        await this.run(repo.cwd, ["update-ref", "-d", ref, expectedCommit], {
          mutation: true,
        });
        return true;
      } catch {
        return false;
      }
    });
  }

  /**
   * Capture a per-turn checkpoint under `refs/aiden/checkpoints/<chatId>/<turnId>/<stage>`.
   * Never mutates the user's real Git index, staged changes, or active branch ref.
   * Uses a clean-HEAD fast path so clean worktrees skip full index staging.
   */
  async captureTurnCheckpoint(
    cwd: string,
    chatId: string,
    turnId: string,
    stage: "pre" | "post",
    signal?: AbortSignal,
  ): Promise<TurnCheckpointCapture> {
    const ref = turnCheckpointRef(chatId, turnId, stage);
    const repo = this.requireRepository(await this.repository(cwd));
    return this.enqueueMutation(repo.commonDir, async () => {
      const headResult = await this.run(repo.topLevel, ["rev-parse", "--verify", "HEAD"], {
        allowExitCodes: [1, 128],
        signal,
      });
      const head = headResult.exitCode === 0 ? headResult.stdout.trim() : "";
      if (GIT_OBJECT_ID.test(head)) {
        // Clean-HEAD fast path: if there are no tracked modifications and no
        // untracked non-ignored files, point the checkpoint ref directly at HEAD.
        const statusResult = await this.run(
          repo.topLevel,
          ["status", "--porcelain=v1", "--untracked-files=normal"],
          { signal },
        );
        if (statusResult.stdout.trim().length === 0) {
          const treeResult = await this.run(
            repo.topLevel,
            ["rev-parse", "--verify", `${head}^{tree}`],
            { signal },
          );
          const tree = treeResult.stdout.trim();
          await this.run(repo.cwd, ["update-ref", ref, head], {
            mutation: true,
            signal,
          });
          return { ref, commit: head, tree, head, usedCleanHeadFastPath: true };
        }
      }

      const tree = await this.temporaryIndexPath((indexPath) =>
        this.captureWorktreeTreeOid(repo.topLevel, { indexPath, signal }),
      );
      const commitArgs = GIT_OBJECT_ID.test(head)
        ? ["commit-tree", tree, "-p", head, "-m", `aiden checkpoint ${chatId} ${turnId} ${stage}`]
        : ["commit-tree", tree, "-m", `aiden checkpoint ${chatId} ${turnId} ${stage}`];
      const commit = (
        await this.run(repo.cwd, commitArgs, {
          mutation: true,
          signal,
          extraConfig: [
            ["user.name", "Aiden"],
            ["user.email", "aiden@localhost.invalid"],
          ],
        })
      ).stdout.trim();
      await this.run(repo.cwd, ["update-ref", ref, commit], {
        mutation: true,
        signal,
      });
      return {
        ref,
        commit,
        tree,
        ...(GIT_OBJECT_ID.test(head) ? { head } : {}),
        usedCleanHeadFastPath: false,
      };
    });
  }

  private async listTreeBlobs(
    cwd: string,
    treeish: string,
    signal?: AbortSignal,
  ): Promise<Map<string, string>> {
    const result = await this.run(cwd, ["ls-tree", "-r", "-z", treeish], {
      signal,
    });
    const blobs = new Map<string, string>();
    for (const entry of result.stdout.split("\u0000")) {
      if (!entry) continue;
      const tabIndex = entry.indexOf("\t");
      if (tabIndex < 0) continue;
      const meta = entry.slice(0, tabIndex).split(" ");
      if (meta[1] !== "blob") continue;
      const oid = meta[2];
      const filePath = entry.slice(tabIndex + 1);
      if (oid && filePath) blobs.set(filePath, oid);
    }
    return blobs;
  }

  /**
   * List existing checkpoint refs under `refs/aiden/checkpoints/<chatId>/`.
   */
  async listTurnCheckpointRefs(
    cwd: string,
    chatId: string,
    signal?: AbortSignal,
  ): Promise<Set<string>> {
    const prefix = turnCheckpointChatRefPrefix(chatId);
    const repo = await this.repository(cwd);
    if (!repo) return new Set();
    const list = await this.run(repo.cwd, ["for-each-ref", "--format=%(refname)", prefix], {
      signal,
    });
    const refs = new Set<string>();
    for (const line of list.stdout.split("\n")) {
      const trimmed = line.trim();
      if (trimmed.startsWith(prefix)) refs.add(trimmed);
    }
    return refs;
  }

  /**
   * Compute a bounded turn-scoped diff between `preRef` and `postRef`.
   * Excludes unrelated Git-imported files when `HEAD` shifted to a non-descendant
   * commit during the turn, and enforces a strict byte cap on patch output.
   */
  async diffTurnCheckpoints(
    cwd: string,
    options: TurnCheckpointDiffOptions,
    signal?: AbortSignal,
  ): Promise<GitTurnDiffResult> {
    const repo = this.requireRepository(await this.repository(cwd));
    const cappedMaxBytes = Math.min(
      Math.max(1_024, Math.floor(options.maxBytes ?? MAX_TURN_DIFF_BYTES)),
      MAX_TURN_DIFF_BYTES,
    );
    const verifyPre = await this.run(repo.cwd, ["rev-parse", "--verify", options.preRef], {
      allowExitCodes: [1, 128],
      signal,
    });
    const verifyPost = await this.run(repo.cwd, ["rev-parse", "--verify", options.postRef], {
      allowExitCodes: [1, 128],
      signal,
    });
    if (verifyPre.exitCode !== 0 || verifyPost.exitCode !== 0) {
      throw new GitServiceError(
        "invalid_ref",
        "The checkpoint references for this turn are no longer available.",
      );
    }

    const headChanged = Boolean(
      options.preHead && options.postHead && options.preHead !== options.postHead,
    );
    const excludedImportPaths = new Set<string>();
    if (headChanged && options.preHead && options.postHead) {
      const ancestorCheck = await this.run(
        repo.cwd,
        ["merge-base", "--is-ancestor", options.preHead, options.postHead],
        { allowExitCodes: [1, 128], signal },
      );
      if (ancestorCheck.exitCode !== 0) {
        const [preHeadBlobs, postHeadBlobs, preRefBlobs, postRefBlobs] = await Promise.all([
          this.listTreeBlobs(repo.cwd, options.preHead, signal),
          this.listTreeBlobs(repo.cwd, options.postHead, signal),
          this.listTreeBlobs(repo.cwd, options.preRef, signal),
          this.listTreeBlobs(repo.cwd, options.postRef, signal),
        ]);
        const headDiffPaths = new Set<string>([...preHeadBlobs.keys(), ...postHeadBlobs.keys()]);
        for (const candidate of headDiffPaths) {
          const preHeadOid = preHeadBlobs.get(candidate);
          const postHeadOid = postHeadBlobs.get(candidate);
          if (preHeadOid === postHeadOid) continue;
          if (
            preRefBlobs.get(candidate) === preHeadOid &&
            postRefBlobs.get(candidate) === postHeadOid
          ) {
            excludedImportPaths.add(candidate);
          }
        }
      }
    }

    const [nameStatusResult, numstatResult] = await Promise.all([
      this.run(
        repo.cwd,
        ["diff", "--no-renames", "--name-status", "-z", options.preRef, options.postRef],
        { signal },
      ),
      this.run(
        repo.cwd,
        ["diff", "--no-renames", "--numstat", "-z", options.preRef, options.postRef],
        { signal },
      ),
    ]);

    const statsByPath = new Map<
      string,
      { additions?: number; deletions?: number; binary: boolean }
    >();
    for (const entry of numstatResult.stdout.split("\u0000")) {
      if (!entry) continue;
      const parts = entry.split("\t");
      if (parts.length < 3) continue;
      const [addedRaw, deletedRaw, filePath] = parts;
      if (!filePath) continue;
      if (addedRaw === "-" || deletedRaw === "-") {
        statsByPath.set(filePath, { binary: true });
      } else {
        const additions = Number.parseInt(addedRaw, 10);
        const deletions = Number.parseInt(deletedRaw, 10);
        statsByPath.set(filePath, {
          additions: Number.isFinite(additions) ? additions : undefined,
          deletions: Number.isFinite(deletions) ? deletions : undefined,
          binary: false,
        });
      }
    }

    const rawTokens = nameStatusResult.stdout.split("\u0000");
    const files: GitReviewFile[] = [];
    let excludedImportFileCount = 0;
    for (let i = 0; i + 1 < rawTokens.length; i += 2) {
      const statusCode = rawTokens[i];
      const filePath = rawTokens[i + 1];
      if (!statusCode || !filePath) continue;
      if (excludedImportPaths.has(filePath)) {
        excludedImportFileCount += 1;
        continue;
      }
      const status: GitReviewFileStatus = statusCode.startsWith("A")
        ? "added"
        : statusCode.startsWith("D")
          ? "deleted"
          : statusCode.startsWith("R")
            ? "renamed"
            : statusCode.startsWith("C")
              ? "copied"
              : statusCode.startsWith("U")
                ? "conflicted"
                : "modified";
      const stat = statsByPath.get(filePath);
      files.push({
        path: filePath,
        status,
        staged: false,
        unstaged: true,
        ...(stat?.additions !== undefined ? { additions: stat.additions } : {}),
        ...(stat?.deletions !== undefined ? { deletions: stat.deletions } : {}),
        ...(stat?.binary ? { binary: true } : {}),
      });
    }

    let totalAdditions = 0;
    let totalDeletions = 0;
    let unavailableStats = 0;
    for (const file of files) {
      if (file.additions === undefined || file.deletions === undefined) {
        unavailableStats += 1;
      } else {
        totalAdditions += file.additions;
        totalDeletions += file.deletions;
      }
    }
    const summary: GitReviewSummary = {
      fileCount: files.length,
      additions: totalAdditions,
      deletions: totalDeletions,
      unavailableStats,
      stagedFiles: 0,
      unstagedFiles: files.length,
      conflictedFiles: 0,
    };

    const fromRef = options.reverse ? options.postRef : options.preRef;
    const toRef = options.reverse ? options.preRef : options.postRef;

    let patch = "";
    let binary = false;
    let truncated = false;

    const requestedPath =
      options.path !== undefined ? normalizedRelativeWorktreePath(options.path) : undefined;
    if (options.path !== undefined && !requestedPath) {
      throw new GitServiceError("invalid_input", "The requested diff path is invalid.");
    }

    const shouldDiffPaths =
      requestedPath !== undefined
        ? excludedImportPaths.has(requestedPath)
          ? []
          : [requestedPath]
        : excludedImportPaths.size > 0
          ? files.map((file) => file.path)
          : undefined;

    if (shouldDiffPaths === undefined || shouldDiffPaths.length > 0) {
      const diffArgs = [
        "diff",
        "--no-renames",
        "--no-color",
        fromRef,
        toRef,
        ...(shouldDiffPaths ? ["--", ...shouldDiffPaths] : []),
      ];
      const diffResult = await this.run(repo.cwd, diffArgs, {
        allowTruncatedOutput: true,
        signal,
      });
      const rawBytes = Buffer.byteLength(diffResult.stdout, "utf8");
      if (diffResult.truncated || rawBytes > cappedMaxBytes) {
        truncated = true;
        patch = decodeCappedUtf8(
          Buffer.from(diffResult.stdout, "utf8").subarray(0, cappedMaxBytes),
          true,
        );
      } else {
        patch = diffResult.stdout;
      }
      if (requestedPath) {
        binary =
          Boolean(statsByPath.get(requestedPath)?.binary) ||
          /^Binary files .+ differ$/mu.test(patch);
      } else {
        binary =
          files.length > 0 &&
          files.every((file) => file.binary === true) &&
          /^Binary files .+ differ$/mu.test(patch);
      }
    }

    return {
      chatId: options.chatId,
      turnId: options.turnId,
      preRef: options.preRef,
      postRef: options.postRef,
      files,
      summary,
      patch,
      binary,
      truncated,
      headChanged,
      excludedImportFileCount,
    };
  }

  /**
   * Restore tracked and untracked non-ignored files in the worktree to the
   * tree recorded at `preRef`, without mutating `HEAD`, user branches, the
   * user's real Git index, or ignored files. When `expectedPostRef` or
   * `expectedPostHead` is supplied, refuses to overwrite if the worktree or
   * `HEAD` has diverged since the turn completed.
   */
  async restoreTurnCheckpoint(
    cwd: string,
    preRef: string,
    optionsOrSignal?: AbortSignal | RestoreTurnCheckpointOptions,
  ): Promise<RestoreTurnCheckpointResult> {
    const options: RestoreTurnCheckpointOptions =
      optionsOrSignal && "aborted" in optionsOrSignal
        ? { signal: optionsOrSignal }
        : (optionsOrSignal ?? {});
    const { expectedPostRef, expectedPostHead, signal } = options;
    if (!preRef.startsWith(TURN_CHECKPOINT_REF_PREFIX)) {
      throw new GitServiceError("invalid_input", "The checkpoint reference is invalid.");
    }
    if (expectedPostRef && !expectedPostRef.startsWith(TURN_CHECKPOINT_REF_PREFIX)) {
      throw new GitServiceError("invalid_input", "The post-turn checkpoint reference is invalid.");
    }
    const repo = this.requireRepository(await this.repository(cwd));
    return this.enqueueMutation(repo.commonDir, async () => {
      const treeResult = await this.run(repo.cwd, ["rev-parse", "--verify", `${preRef}^{tree}`], {
        allowExitCodes: [1, 128],
        signal,
      });
      const targetTree = treeResult.stdout.trim();
      if (treeResult.exitCode !== 0 || !GIT_OBJECT_ID.test(targetTree)) {
        throw new GitServiceError("invalid_ref", "The checkpoint target tree no longer exists.");
      }

      if (expectedPostHead) {
        const headResult = await this.run(repo.topLevel, ["rev-parse", "--verify", "HEAD"], {
          allowExitCodes: [1, 128],
          signal,
        });
        const currentHead = headResult.exitCode === 0 ? headResult.stdout.trim() : "";
        if (currentHead !== expectedPostHead) {
          return { restored: false, reason: "worktree_diverged" };
        }
      }

      const [currentTree, targetFiles] = await Promise.all([
        this.temporaryIndexPath((indexPath) =>
          this.captureWorktreeTreeOid(repo.topLevel, { indexPath, signal }),
        ),
        this.listTreeBlobs(repo.cwd, targetTree, signal),
      ]);

      if (expectedPostRef) {
        const postTreeResult = await this.run(
          repo.cwd,
          ["rev-parse", "--verify", `${expectedPostRef}^{tree}`],
          {
            allowExitCodes: [1, 128],
            signal,
          },
        );
        const expectedPostTree = postTreeResult.stdout.trim();
        if (postTreeResult.exitCode !== 0 || !GIT_OBJECT_ID.test(expectedPostTree)) {
          throw new GitServiceError(
            "invalid_ref",
            "The post-turn checkpoint tree no longer exists.",
          );
        }
        if (currentTree !== expectedPostTree && currentTree !== targetTree) {
          return { restored: false, reason: "worktree_diverged" };
        }
      }

      const currentFiles = await this.listTreeBlobs(repo.cwd, currentTree, signal);

      for (const filePath of currentFiles.keys()) {
        if (targetFiles.has(filePath)) continue;
        const normalized = normalizedRelativeWorktreePath(filePath);
        if (!normalized) continue;
        const absolute = path.join(repo.topLevel, normalized);
        await fs.rm(absolute, { force: true, recursive: true });
        // Prune now-empty parent directories within the worktree root.
        let parent = path.dirname(absolute);
        while (parent !== repo.topLevel && parent.startsWith(`${repo.topLevel}${path.sep}`)) {
          try {
            await fs.rmdir(parent);
          } catch {
            break;
          }
          parent = path.dirname(parent);
        }
      }

      await this.temporaryIndexPath(async (indexPath) => {
        await this.run(repo.topLevel, ["read-tree", targetTree], {
          gitIndexFile: indexPath,
          mutation: true,
          signal,
        });
        await this.run(repo.topLevel, ["checkout-index", "-a", "-f"], {
          gitIndexFile: indexPath,
          mutation: true,
          signal,
        });
      });

      this.invalidateWorktreeDisplayCache(repo.topLevel);
      return { restored: true, restoredTree: targetTree };
    });
  }

  /**
   * Prune `refs/aiden/checkpoints/<chatId>/` refs when a chat is deleted or
   * when the number of checkpointed turns exceeds the retention count.
   */
  async pruneTurnCheckpoints(
    cwd: string,
    chatId: string,
    options: PruneTurnCheckpointsOptions = {},
    signal?: AbortSignal,
  ): Promise<{ deletedRefs: number }> {
    const prefix = turnCheckpointChatRefPrefix(chatId);
    const repo = await this.repository(cwd);
    if (!repo) return { deletedRefs: 0 };
    return this.enqueueMutation(repo.commonDir, async () => {
      const list = await this.run(
        repo.cwd,
        ["for-each-ref", "--sort=-committerdate", "--format=%(refname)", prefix],
        { signal },
      );
      const refs = list.stdout
        .split("\n")
        .map((line) => line.trim())
        .filter((line) => line.startsWith(prefix));
      if (refs.length === 0) return { deletedRefs: 0 };

      let refsToDelete: string[];
      if (options.removeAll) {
        refsToDelete = refs;
      } else {
        const retentionCount = Math.max(
          0,
          Math.floor(options.retentionCount ?? DEFAULT_TURN_CHECKPOINT_RETENTION),
        );
        const retainedTurns = new Set<string>();
        const encodedKeep = new Set<string>();
        if (options.keepTurnIds) {
          for (const turnId of options.keepTurnIds) {
            try {
              encodedKeep.add(encodeTurnCheckpointSegment(turnId, "turnId"));
            } catch {
              // Ignore invalid segments in caller hints.
            }
          }
        }
        refsToDelete = [];
        for (const ref of refs) {
          const remainder = ref.slice(prefix.length);
          const slashIndex = remainder.indexOf("/");
          const encodedTurnId = slashIndex >= 0 ? remainder.slice(0, slashIndex) : remainder;
          if (!encodedTurnId) continue;
          if (encodedKeep.has(encodedTurnId) || retainedTurns.has(encodedTurnId)) {
            continue;
          }
          if (retainedTurns.size < retentionCount) {
            retainedTurns.add(encodedTurnId);
            continue;
          }
          refsToDelete.push(ref);
        }
      }

      if (refsToDelete.length === 0) return { deletedRefs: 0 };

      const deleteIndividually = async (batch: readonly string[]): Promise<number> => {
        let count = 0;
        for (const ref of batch) {
          const del = await this.run(repo.cwd, ["update-ref", "-d", ref], {
            allowExitCodes: [0, 1],
            mutation: true,
            signal,
          });
          if (del.exitCode === 0) count += 1;
        }
        return count;
      };

      if (refsToDelete.length === 1) {
        return { deletedRefs: await deleteIndividually(refsToDelete) };
      }

      let deletedRefs = 0;
      for (let start = 0; start < refsToDelete.length; start += TURN_CHECKPOINT_PRUNE_BATCH_SIZE) {
        const batch = refsToDelete.slice(start, start + TURN_CHECKPOINT_PRUNE_BATCH_SIZE);
        const canBatch =
          batch.length > 1 &&
          batch.every(
            (ref) =>
              ref.length > 0 &&
              !ref.includes("\u0000") &&
              !ref.includes("\n") &&
              !ref.includes("\r"),
          );
        if (!canBatch) {
          deletedRefs += await deleteIndividually(batch);
          continue;
        }
        const stdin = batch.map((ref) => `delete ${ref}\u0000\u0000`).join("");
        let batchSucceeded = false;
        try {
          const del = await this.run(repo.cwd, ["update-ref", "--stdin", "-z"], {
            stdin,
            allowExitCodes: [0, 1, 128],
            mutation: true,
            signal,
          });
          batchSucceeded = del.exitCode === 0;
        } catch (error) {
          if (signal?.aborted || (error instanceof GitServiceError && error.code === "aborted")) {
            throw error;
          }
          batchSucceeded = false;
        }
        if (batchSucceeded) {
          deletedRefs += batch.length;
        } else {
          // Fall back to per-ref deletion so a single locked or invalid ref
          // never prevents deleting the remaining refs in this chunk.
          deletedRefs += await deleteIndividually(batch);
        }
      }
      return { deletedRefs };
    });
  }

  /**
   * Put back the checkout of a managed worktree whose folder was deleted
   * outside Aiden, at the same path and on its branch as the branch stands
   * now. Git's stale registration is cleared only when it is the one Aiden
   * recorded (its administrative directory and ownership marker) and still
   * points at this path. A new ownership marker is written for the new
   * registration. The branch is never created, moved or deleted: a branch
   * that is gone, or checked out in another worktree, is refused, and so is a
   * worktree Aiden was in the middle of removing.
   *
   * `commit` records the restored checkout (the workspace save) while the
   * repository's mutation lock is still held. If anything after `worktree
   * add` fails, `commit` included, the new checkout is removed again so the
   * folder stays missing and Restore can be retried.
   */
  async restoreDeletedManagedWorktreeCheckout(
    cwd: string,
    root: string,
    worktreePath: string,
    branch: string,
    worktreeGitDir: string,
    ownershipToken: string,
    workspaceSubpath: string,
    commit: (restored: GitCreatedWorktree) => Promise<void>,
    signal?: AbortSignal,
  ): Promise<GitCreatedWorktree> {
    const repo = this.requireRepository(await this.repository(cwd));
    await this.validateBranchName(repo, branch);
    if (
      workspaceSubpath !== "" &&
      normalizedRelativeWorktreePath(workspaceSubpath) !== workspaceSubpath
    ) {
      throw new GitServiceError("invalid_input", "The managed worktree workspace path is invalid.");
    }
    return this.enqueueMutation(repo.commonDir, async () => {
      const managedRoot = await fs.realpath(root);
      const requestedTarget = path.resolve(worktreePath);
      let canonicalParent: string;
      try {
        const parent = path.dirname(requestedTarget);
        const parentStat = await fs.lstat(parent);
        if (!parentStat.isDirectory() || parentStat.isSymbolicLink())
          throw new Error("not a directory");
        canonicalParent = await fs.realpath(parent);
      } catch (cause) {
        throw new GitServiceError(
          "command_failed",
          "Aiden's worktree folder could not be verified.",
          cause,
        );
      }
      const target = path.join(canonicalParent, path.basename(requestedTarget));
      const relativeTarget = path.relative(managedRoot, target);
      if (
        relativeTarget.length === 0 ||
        relativeTarget.startsWith("..") ||
        path.isAbsolute(relativeTarget)
      ) {
        throw new GitServiceError(
          "invalid_input",
          "The worktree must be restored inside Aiden's worktree folder.",
        );
      }
      if (await this.pathExists(target)) {
        throw new GitServiceError("command_failed", "The worktree folder is already there.");
      }
      let removing: boolean;
      try {
        removing = await this.managedWorktreeDeletionPending(
          worktreePath,
          worktreeGitDir,
          ownershipToken,
        );
      } catch {
        removing = true;
      }
      if (removing) {
        // Its files may sit in Aiden's quarantine, waiting for the removal to
        // finish; a new checkout here would strand them.
        throw new GitServiceError(
          "command_failed",
          "Aiden was removing this worktree when it stopped, so it can't be restored.",
        );
      }
      const worktrees = await this.inspectWorktrees(repo, repo.cwd);
      const stale = await this.managedWorktreeRegistration(
        repo,
        worktrees,
        worktreePath,
        branch,
        worktreeGitDir,
        ownershipToken,
      );
      if (
        stale &&
        path.resolve(stale.path) !== requestedTarget &&
        path.resolve(stale.path) !== target
      ) {
        throw new GitServiceError(
          "command_failed",
          "This worktree was moved, so Aiden can't restore it in its old place.",
        );
      }
      const others = worktrees.filter((worktree) => worktree !== stale);
      if (others.some((worktree) => worktree.branch === branch)) {
        throw new GitServiceError(
          "invalid_ref",
          `The branch “${branch}” is checked out in another worktree, so this one can't be restored.`,
        );
      }
      if (
        others.some((worktree) => [requestedTarget, target].includes(path.resolve(worktree.path)))
      ) {
        throw new GitServiceError(
          "command_failed",
          "Another worktree is registered at this folder.",
        );
      }
      const head = await this.managedWorktreeBranchHead(repo.cwd, branch);
      if (head === undefined) {
        throw new GitServiceError(
          "invalid_ref",
          `The branch “${branch}” no longer exists, so the worktree can't be restored.`,
        );
      }
      // The branch may have changed since its first checkout: admit it the way
      // creation does (no checkout filters, room on both volumes) before Git's
      // record is touched or any file is written.
      const checkoutBytes = await this.managedWorktreeCheckoutBytes(repo.topLevel, head);
      await checkWorktreeAllocation(root, repo.commonDir, checkoutBytes);
      let staleRecord: { setAside: string; gitDir: string } | undefined;
      if (stale) {
        // Checked again here, after the slow size and space checks: a folder
        // put back from the Trash meanwhile holds work (ignored files too)
        // that a plain `worktree remove` of a clean checkout would delete.
        if ((await this.pathExists(stale.path)) || (await this.pathExists(target))) {
          throw new GitServiceError("command_failed", "The worktree folder is already there.");
        }
        const staleGitDir = this.validatedWorktreeGitDir(repo, worktreeGitDir);
        if (await this.pathExists(path.join(staleGitDir, "locked"))) {
          throw new GitServiceError(
            "command_failed",
            "Git has this worktree locked, so Aiden can't restore it.",
          );
        }
        // Only Git's record is cleared, never with `worktree remove`: that
        // deletes a clean checkout's folder, ignored files and all, if one
        // came back after the check above. Moving the record aside touches
        // nothing at the checkout path, and the path is checked once more
        // before the record is gone for good.
        staleRecord = {
          setAside: await this.setAsideWorktreeRecord(repo, staleGitDir),
          gitDir: staleGitDir,
        };
        if ((await this.pathExists(stale.path)) || (await this.pathExists(target))) {
          await this.restoreQuarantinedPath(staleRecord.setAside, staleRecord.gitDir);
          throw new GitServiceError("command_failed", "The worktree folder is already there.");
        }
      }
      // A folder that was moved rather than deleted (to the Trash, say) still
      // points at the old record's name. An empty placeholder holds that name
      // while Git makes the new checkout, so Git picks a fresh one and the
      // moved copy can never share the new checkout's index and HEAD.
      let placeholder: string | undefined;
      if (staleRecord) {
        try {
          await fs.mkdir(staleRecord.gitDir);
          placeholder = staleRecord.gitDir;
        } catch (error) {
          await this.restoreQuarantinedPath(staleRecord.setAside, staleRecord.gitDir);
          throw error;
        }
      }
      try {
        await this.run(repo.cwd, ["worktree", "add", "--", target, branch], {
          hooksDisabled: true,
          mutation: true,
          signal,
          extraConfig: parallelCheckoutConfig(),
        });
      } catch (error) {
        // A folder put back from the Trash after the last look gets its Git
        // record back: the old record is kept until the new checkout exists.
        if (placeholder) await fs.rmdir(placeholder).catch(() => undefined);
        if (staleRecord)
          await this.restoreQuarantinedPath(staleRecord.setAside, staleRecord.gitDir);
        throw error;
      }
      if (placeholder) await fs.rmdir(placeholder).catch(() => undefined);
      // The old record is out of Git's list already; failing to delete it only
      // leaves a stray folder in the Git directory, never a stranded checkout.
      if (staleRecord)
        await this.discardSetAsideRecord(staleRecord.setAside).catch(() => undefined);
      // The folder this call made, so a rollback never touches a replacement.
      const added = await fs.lstat(target).catch(() => undefined);
      let owned: { gitDir: string; token: string } | undefined;
      try {
        const registered = (await this.inspectWorktrees(repo, target)).find(
          (worktree) => worktree.branch === branch && path.resolve(worktree.path) === target,
        );
        if (!registered) {
          throw new GitServiceError(
            "command_failed",
            "The restored worktree could not be verified.",
          );
        }
        const gitDirResult = await this.run(registered.path, [
          "rev-parse",
          "--path-format=absolute",
          "--git-dir",
        ]);
        const newGitDir = this.validatedWorktreeGitDir(
          repo,
          await fs.realpath(gitDirResult.stdout.trim()),
        );
        const newToken = randomUUID();
        await this.persistWorktreeOwnership(newGitDir, newToken);
        owned = { gitDir: newGitDir, token: newToken };
        const checkout = await fs.lstat(registered.path);
        if (!checkout.isDirectory() || checkout.isSymbolicLink()) {
          throw new GitServiceError(
            "command_failed",
            "The restored worktree could not be verified.",
          );
        }
        // A workspace in a subfolder needs that subfolder on the branch as it
        // stands now; otherwise the record would point at a missing folder
        // that no notice offers to restore.
        if (workspaceSubpath !== "") {
          const workspaceFolder = await fs
            .lstat(path.join(registered.path, workspaceSubpath))
            .catch(() => undefined);
          if (!workspaceFolder?.isDirectory() || workspaceFolder.isSymbolicLink()) {
            throw new GitServiceError(
              "command_failed",
              "The branch no longer has this workspace's folder, so the worktree can't be restored for it.",
            );
          }
        }
        const restored: GitCreatedWorktree = {
          ...registered,
          branch,
          workspacePath: path.join(registered.path, workspaceSubpath),
          repositoryPath: repo.topLevel,
          worktreeGitDir: newGitDir,
          ownershipToken: newToken,
          worktreeDevice: checkout.dev,
          worktreeInode: checkout.ino,
          createdFromHead: head,
        };
        await commit(restored);
        return restored;
      } catch (error) {
        // Remove only the checkout this call just added, and only while it
        // still holds nothing but the branch's committed files: the folder is
        // visible at once, so an editor may already have written into it.
        // The folder is moved aside before it is checked, so nothing written
        // after the check can be deleted with it. Anything changed, new or
        // ignored keeps the folder in place. The branch always stays.
        let kept: GitServiceError | undefined;
        try {
          const now = await fs.lstat(target).catch(() => undefined);
          const same =
            added !== undefined &&
            now !== undefined &&
            now.dev === added.dev &&
            now.ino === added.ino;
          if (now !== undefined && (!same || owned === undefined)) {
            kept = new GitServiceError(
              "dirty_worktree",
              "Restoring the worktree failed, and Aiden kept the folder it had made. Delete the folder, then choose Restore again.",
              error,
            );
          } else if (now !== undefined && added !== undefined && owned !== undefined) {
            try {
              await this.quarantineAndRemoveManagedWorktree(
                repo,
                target,
                owned.gitDir,
                owned.token,
                added.dev,
                added.ino,
                branch,
                head,
                normalizedDeletionPolicy(undefined),
                undefined,
                () => undefined,
              );
            } catch (removalError) {
              // The removal may stop after setting the folder and its Git
              // record aside (a write landed late): put both back first, so
              // "kept" means the folder is where it was.
              if (!(await this.returnSetAsideRestore(target, owned.gitDir, owned.token, added)))
                throw removalError;
              kept = new GitServiceError(
                "dirty_worktree",
                "Restoring the worktree failed after something changed in its folder, so Aiden kept the folder. Copy out what you need, then delete the folder and choose Restore again.",
                error,
              );
            }
          }
          // The workspace still names its old Git record, so a kept folder's
          // new record must match it, or the next Restore would refuse even
          // after the folder is deleted.
          if (kept) {
            await this.settleKeptRestoreRecord(repo, [target, requestedTarget], owned, {
              gitDir: worktreeGitDir,
              token: ownershipToken,
            });
          }
        } catch (rollbackError) {
          throw new GitServiceError(
            "command_failed",
            "Restoring the worktree failed, and Aiden could not undo it.",
            { operationError: error, rollbackError },
          );
        }
        if (kept) throw kept;
        throw error;
      }
    });
  }
}

const gitService = new GitService();

export const gitCachedRepositoryIdentity = (folderPath: string) =>
  gitService.cachedRepositoryIdentity(folderPath);
export const gitInfo = (folderPath: string, signal?: AbortSignal) =>
  gitService.info(folderPath, signal);
/**
 * The Remote workspace Git summary reader. It runs on its own GitService so its
 * per-command budget is the summary cache's read deadline, not the short
 * default every interactive read keeps: a large repository whose `git status`
 * takes longer than that default still gets a summary, and the cache's
 * deadline signal still stops the whole read.
 */
export function createGitWorkspaceSummaryReader(
  options: Pick<GitServiceOptions, "gitBinary"> = {},
): (folderPath: string, signal?: AbortSignal) => Promise<{ root: string; info: GitInfo }> {
  const service = new GitService({
    ...options,
    readTimeoutMs: AIDEN_REMOTE_WORKSPACE_GIT_READ_TIMEOUT_MS,
  });
  return (folderPath, signal) => service.workspaceSummary(folderPath, signal);
}

export const gitWorkspaceSummary = createGitWorkspaceSummaryReader();
export const gitBranches = (folderPath: string, signal?: AbortSignal) =>
  gitService.branches(folderPath, signal);
export const gitReview = (folderPath: string, signal?: AbortSignal) =>
  gitService.review(folderPath, signal);
export const gitDiff = (folderPath: string, input: GitDiffInput, signal?: AbortSignal) =>
  gitService.diff(folderPath, input, signal);
export const gitCommit = (folderPath: string, input: GitCommitInput, signal?: AbortSignal) =>
  gitService.commit(folderPath, input, signal);
export const gitPushCapability = (folderPath: string, signal?: AbortSignal) =>
  gitService.pushCapability(folderPath, signal);
export const gitPush = (folderPath: string, input: GitPushInput, signal?: AbortSignal) =>
  gitService.push(folderPath, input, signal);
export const gitCompare = (folderPath: string, targetRef: string, signal?: AbortSignal) =>
  gitService.compare(folderPath, targetRef, signal);
export const gitComparisonDiff = (
  folderPath: string,
  input: GitComparisonDiffInput,
  signal?: AbortSignal,
) => gitService.comparisonDiff(folderPath, input, signal);
export const gitCheckout = (folderPath: string, name: string, signal?: AbortSignal) =>
  gitService.checkout(folderPath, name, signal);
export const gitCreateBranch = (folderPath: string, name: string, signal?: AbortSignal) =>
  gitService.createBranch(folderPath, name, signal);
export const gitWorktrees = (folderPath: string, signal?: AbortSignal) =>
  gitService.worktrees(folderPath, signal);
export const gitManagedWorktreeRegistered = (
  folderPath: string,
  worktreePath: string,
  branch: string,
  worktreeGitDir?: string,
  ownershipToken?: string,
) =>
  gitService.managedWorktreeRegistered(
    folderPath,
    worktreePath,
    branch,
    worktreeGitDir,
    ownershipToken,
  );
export const gitManagedWorktreeUsable = (
  folderPath: string,
  worktreePath: string,
  branch: string,
  worktreeGitDir?: string,
  ownershipToken?: string,
  worktreeDevice?: number,
  worktreeInode?: number,
) =>
  gitService.managedWorktreeUsable(
    folderPath,
    worktreePath,
    branch,
    worktreeGitDir,
    ownershipToken,
    worktreeDevice,
    worktreeInode,
  );
export const gitFinalizeManagedWorktreeDeletion = (
  worktreePath: string,
  worktreeGitDir: string,
  ownershipToken: string,
) => gitService.finalizeManagedWorktreeDeletion(worktreePath, worktreeGitDir, ownershipToken);
export const gitFinalizeOrphanedManagedWorktreeDeletionJournals = (
  worktreeRoot: string,
  referencedOwnershipTokens?: ReadonlySet<string>,
  onError?: (error: unknown) => void,
) =>
  gitService.finalizeOrphanedManagedWorktreeDeletionJournals(
    worktreeRoot,
    referencedOwnershipTokens,
    onError,
  );
export const gitManagedWorktreeDeletionPending = (
  worktreePath: string,
  worktreeGitDir: string,
  ownershipToken: string,
) => gitService.managedWorktreeDeletionPending(worktreePath, worktreeGitDir, ownershipToken);
export const gitManagedWorktreeDirtyState = (folderPath: string, worktreePath: string) =>
  gitService.managedWorktreeDirtyState(folderPath, worktreePath);
export const gitManagedWorktreeUnpushedCommits = (
  folderPath: string,
  branch: string,
  signal?: AbortSignal,
) => gitService.managedWorktreeUnpushedCommits(folderPath, branch, signal);
export const gitManagedWorktreeStates = (
  targets: readonly ManagedWorktreeStateTarget[],
  options?: { signal?: AbortSignal; concurrency?: number },
) => gitService.managedWorktreeStates(targets, options);
export const gitCaptureManagedWorktreeSnapshot = (
  folderPath: string,
  worktreePath: string,
  snapshotId: string,
  signal?: AbortSignal,
) => gitService.captureManagedWorktreeSnapshot(folderPath, worktreePath, snapshotId, signal);
export const gitDeleteManagedWorktreeSnapshotRef = (
  folderPath: string,
  snapshotId: string,
  expectedCommit: string,
) => gitService.deleteManagedWorktreeSnapshotRef(folderPath, snapshotId, expectedCommit);
export const gitCaptureTurnCheckpoint = (
  folderPath: string,
  chatId: string,
  turnId: string,
  stage: "pre" | "post",
  signal?: AbortSignal,
) => gitService.captureTurnCheckpoint(folderPath, chatId, turnId, stage, signal);
export const gitDiffTurnCheckpoints = (
  folderPath: string,
  options: TurnCheckpointDiffOptions,
  signal?: AbortSignal,
) => gitService.diffTurnCheckpoints(folderPath, options, signal);
export const gitListTurnCheckpointRefs = (
  folderPath: string,
  chatId: string,
  signal?: AbortSignal,
) => gitService.listTurnCheckpointRefs(folderPath, chatId, signal);
export const gitRestoreTurnCheckpoint = (
  folderPath: string,
  preRef: string,
  optionsOrSignal?: AbortSignal | RestoreTurnCheckpointOptions,
) => gitService.restoreTurnCheckpoint(folderPath, preRef, optionsOrSignal);
export const gitPruneTurnCheckpoints = (
  folderPath: string,
  chatId: string,
  options?: PruneTurnCheckpointsOptions,
  signal?: AbortSignal,
) => gitService.pruneTurnCheckpoints(folderPath, chatId, options, signal);
export const gitRestoreDeletedManagedWorktreeCheckout = (
  folderPath: string,
  root: string,
  worktreePath: string,
  branch: string,
  worktreeGitDir: string,
  ownershipToken: string,
  workspaceSubpath: string,
  commit: (restored: GitCreatedWorktree) => Promise<void>,
  signal?: AbortSignal,
) =>
  gitService.restoreDeletedManagedWorktreeCheckout(
    folderPath,
    root,
    worktreePath,
    branch,
    worktreeGitDir,
    ownershipToken,
    workspaceSubpath,
    commit,
    signal,
  );
export const gitManagedWorktreeBranchHead = (folderPath: string, branch: string) =>
  gitService.managedWorktreeBranchHead(folderPath, branch);
export const gitExpandManagedWorktreeIgnored = (
  folderPath: string,
  worktreePath: string,
  ignoredPaths: readonly string[],
) => gitService.expandManagedWorktreeIgnored(folderPath, worktreePath, ignoredPaths);
export const gitManagedWorktreeDirtyBytes = (folderPath: string, worktreePath: string) =>
  gitService.managedWorktreeDirtyBytes(folderPath, worktreePath);
export const gitRepositoryPaths = (folderPath: string) => gitService.repositoryPaths(folderPath);
export const gitListFiles = (folderPath: string, args: readonly string[]) =>
  gitService.listFiles(folderPath, args);
export const gitCheckIgnoredPaths = (
  folderPath: string,
  paths: readonly string[],
  signal?: AbortSignal,
) => gitService.checkIgnoredPaths(folderPath, paths, signal);
export const gitManagedWorktreeCheckoutBytes = (folderPath: string, commit?: string) =>
  gitService.managedWorktreeCheckoutBytes(folderPath, commit);
export const gitCreateWorktree = (
  folderPath: string,
  root: string,
  branch: string,
  signal?: AbortSignal,
  options?: GitCreateWorktreeOptions,
) => gitService.createWorktree(folderPath, root, branch, signal, options);
export const gitInvalidateWorktreeDisplayCache = (worktreePath: string) =>
  gitService.invalidateWorktreeDisplayCache(worktreePath);
export const gitResolveWorktreeBase = (folderPath: string, baseRef: string, signal?: AbortSignal) =>
  gitService.resolveWorktreeBase(folderPath, baseRef, signal);
export const gitFetchWorktreeBase = (
  folderPath: string,
  upstream: GitWorktreeBaseUpstream,
  signal?: AbortSignal,
) => gitService.fetchWorktreeBase(folderPath, upstream, signal);
export const gitLocalBranchNames = (folderPath: string, signal?: AbortSignal) =>
  gitService.localBranchNames(folderPath, signal);
export const gitRollbackOwnedWorktree = (
  folderPath: string,
  branch: string,
  ownershipToken: string,
  createdFromHead: string,
) => gitService.rollbackOwnedWorktree(folderPath, branch, ownershipToken, createdFromHead);
export const gitRollbackWorktree = (
  folderPath: string,
  created: GitCreatedWorktree,
  options?: { provisionedIgnored?: readonly string[] },
) => gitService.rollbackWorktree(folderPath, created, options);
export const gitDeleteManagedWorktree = (
  folderPath: string,
  worktreePath: string,
  branch: string,
  createdFromHead: string,
  signal?: AbortSignal,
  worktreeGitDir?: string,
  ownershipToken?: string,
  worktreeDevice?: number,
  worktreeInode?: number,
  lifecycle?: ManagedWorktreeDeletionLifecycle,
) =>
  gitService.deleteManagedWorktree(
    folderPath,
    worktreePath,
    branch,
    createdFromHead,
    signal,
    worktreeGitDir,
    ownershipToken,
    worktreeDevice,
    worktreeInode,
    true,
    lifecycle,
  );
