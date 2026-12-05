import { execFile } from "node:child_process";
import { randomUUID } from "node:crypto";
import * as fs from "node:fs/promises";
import * as path from "node:path";
import { promisify } from "node:util";
import {
  isSafeSubagentIdentifier,
  MAX_SUBAGENT_WORKTREE_BRANCH_CHARS,
  MAX_SUBAGENT_WORKTREE_STAT_LINE_CHARS,
  MAX_SUBAGENT_WORKTREE_SUMMARY_FILES,
  parseSubagentWorktreeSummary,
  type SubagentWorktreeDisposition,
  type SubagentWorktreeSummary,
} from "../../../renderer/shared/subagent-runs.js";
import {
  collapseSubagentTextToSingleLine,
  sanitizeSubagentSnapshotText,
} from "../../../renderer/shared/subagent-safe-text.js";
import {
  gitCreateWorktree,
  gitDeleteManagedWorktree,
  gitFinalizeManagedWorktreeDeletion,
  gitListFiles,
  gitCheckIgnoredPaths,
  gitManagedWorktreeCheckoutBytes,
  gitManagedWorktreeDeletionPending,
  gitManagedWorktreeUsable,
  gitRepositoryPaths,
  gitRollbackWorktree,
  type GitCreatedWorktree,
} from "../git.js";
import {
  assertManagedWorktreeAdmission,
  type ManagedWorktreeDeletionPendingVerifier,
  type ManagedWorktreeVerifier,
} from "../managed-worktree-admission.js";
import {
  checkCreateCapacity,
  checkWorktreeAllocation,
} from "../managed-worktree-capacity.js";
import { provisionWorktreeIncludedFiles } from "../managed-worktree-provisioner.js";
import type { ManagedWorktree, Workspace } from "../types.js";
import type { SubagentRole } from "./capability-profile.js";
import type { SubagentWorktreeModeRequest } from "./contracts.js";
import { subagentWorktreeEnabled } from "./feature-flag.js";

const execFileAsync = promisify(execFile);
const GIT_SUMMARY_TIMEOUT_MS = 10_000;
const GIT_SUMMARY_MAX_BUFFER = 2 * 1024 * 1024;
const REGISTRY_FILE_NAME = "subagent-worktrees.json";

export interface SubagentWorktreeIsolationDecisionInput {
  readonly execution: "foreground" | "background";
  readonly role: SubagentRole;
  readonly capabilities: { readonly workspaceWrite: boolean; readonly shell?: boolean };
  readonly batchConcurrentWriters: number;
  readonly requestedMode?: SubagentWorktreeModeRequest;
  readonly isGitRepo: boolean;
  readonly worktreeEnabled?: boolean;
}

export interface SubagentWorktreeIsolationDecision {
  readonly mode: "isolated" | "shared";
  readonly warning?: string;
}

/**
 * Owner-locked D4 auto-isolation policy:
 * - Background writers (`workspaceWrite || role === "implementer"`) auto-isolate in Git repos
 *   unless caller explicitly asks for `worktree: { mode: "none" }`.
 * - Any batch with >= 2 concurrent writers auto-isolates in Git repos.
 * - A single foreground `implementer` stays in the current checkout unless `mode: "isolated"`.
 * - Non-Git folders fall back to shared checkout with an explicit collision warning when
 *   2+ writers run concurrently or a background writer runs without Git.
 */
export function decideSubagentWorktreeIsolation(
  input: SubagentWorktreeIsolationDecisionInput,
): SubagentWorktreeIsolationDecision {
  const enabled = input.worktreeEnabled ?? subagentWorktreeEnabled();
  const requested = input.requestedMode ?? "auto";
  if (!enabled) {
    if (requested === "isolated") {
      throw new Error("Subagent worktree isolation is disabled.");
    }
    return { mode: "shared" };
  }

  const isWriter =
    input.capabilities.workspaceWrite === true ||
    input.capabilities.shell === true ||
    input.role === "implementer";
  const concurrentWriters = Math.max(0, Math.floor(input.batchConcurrentWriters));

  if (requested === "none") {
    return {
      mode: "shared",
      ...(isWriter && concurrentWriters >= 2
        ? {
            warning:
              "Multiple subagents are writing to the same checkout without worktree isolation.",
          }
        : {}),
    };
  }

  if (requested === "isolated") {
    if (input.isGitRepo) return { mode: "isolated" };
    return {
      mode: "shared",
      warning:
        "This folder is not a Git repository; subagent worktree isolation is unavailable and this run will use the shared checkout.",
    };
  }

  if (!isWriter) {
    return { mode: "shared" };
  }

  const shouldIsolate = input.execution === "background" || concurrentWriters >= 2;
  if (!shouldIsolate) {
    return { mode: "shared" };
  }

  if (input.isGitRepo) {
    return { mode: "isolated" };
  }

  return {
    mode: "shared",
    warning:
      concurrentWriters >= 2
        ? "This folder is not a Git repository; concurrent writing subagents will share the same checkout."
        : "This folder is not a Git repository; background subagent writes will share the current checkout.",
  };
}

/** Build a flag-safe, bounded branch name for one subagent worktree. */
export function safeSubagentWorktreeBranch(runId: string): string {
  if (!isSafeSubagentIdentifier(runId)) {
    throw new Error("Invalid subagent run identifier for worktree branch.");
  }
  const slug = runId
    .replace(/[^A-Za-z0-9._-]+/gu, "-")
    .replace(/\.{2,}/gu, "-")
    .replace(/^[-./]+|[-./]+$/gu, "")
    .slice(0, 80);
  if (!slug) {
    throw new Error("Could not construct a safe subagent worktree branch name.");
  }
  const branch = `aiden/subagent-${slug}`;
  if (
    branch.length > MAX_SUBAGENT_WORKTREE_BRANCH_CHARS ||
    branch.startsWith("-") ||
    branch.includes("..") ||
    branch.includes("@{")
  ) {
    throw new Error("Invalid subagent worktree branch name.");
  }
  return branch;
}

export interface SubagentWorktreeRecord {
  version: 1;
  runId: string;
  chatId: string;
  workspaceId: string;
  managedWorktree: ManagedWorktree;
  baseCommitSha: string;
  createdAt: number;
  disposition: SubagentWorktreeDisposition;
  provisionedIgnored?: string[];
  deletionTombstone?: boolean;
  summary?: SubagentWorktreeSummary;
}

export interface SubagentWorktreeAllocationResult {
  readonly record: SubagentWorktreeRecord;
  readonly effectiveWorkspace: Workspace;
  readonly worktreeRoot: string;
  readonly summary: SubagentWorktreeSummary;
}

export interface SubagentWorktreeGitInspectResult {
  readonly changedFiles: readonly string[];
  readonly totalChangedFiles: number;
  readonly aheadCommitCount: number;
  readonly statLine?: string;
}

export interface SubagentWorktreeManagerDependencies {
  readonly resolveWorktreeRoot: () => Promise<string>;
  readonly resolveRegistryDirectory: () => Promise<string>;
  readonly now?: () => number;
  readonly randomUUID?: () => string;
  readonly repositoryPaths?: (
    folderPath: string,
  ) => Promise<{ topLevel: string; commonDir: string }>;
  readonly checkoutBytes?: (folderPath: string, commit?: string) => Promise<number>;
  readonly checkCreateCapacity?: (worktreeRoot: string, estimatedBytes: number) => Promise<unknown>;
  readonly checkWorktreeAllocation?: (
    worktreeRoot: string,
    commonDirectory: string,
    estimatedBytes: number,
  ) => Promise<void>;
  readonly createWorktree?: (
    folderPath: string,
    root: string,
    branch: string,
    signal?: AbortSignal,
    options?: { ownershipToken?: string },
  ) => Promise<GitCreatedWorktree>;
  readonly rollbackWorktree?: (
    folderPath: string,
    created: GitCreatedWorktree,
    options?: { provisionedIgnored?: readonly string[] },
  ) => Promise<void>;
  readonly deleteManagedWorktree?: (
    managed: ManagedWorktree,
    options: { force: boolean; provisionedIgnored?: readonly string[]; signal?: AbortSignal },
  ) => Promise<void>;
  readonly finalizeManagedWorktreeDeletion?: (managed: ManagedWorktree) => Promise<void>;
  readonly provisionIncludedFiles?: (options: {
    sourceRoot: string;
    worktreePath: string;
    signal?: AbortSignal;
  }) => Promise<string[]>;
  readonly runWorktreeSetupHooks?: (options: {
    workspace: Workspace;
    sourceFolderPath: string;
    sourceRoot: string;
    worktreePath: string;
    workspacePath: string;
    branch: string;
    signal?: AbortSignal;
  }) => Promise<void>;
  readonly verifyAdmission?: ManagedWorktreeVerifier;
  readonly deletionPending?: ManagedWorktreeDeletionPendingVerifier;
  readonly inspectWorktree?: (
    worktreePath: string,
    baseCommitSha: string,
  ) => Promise<SubagentWorktreeGitInspectResult>;
}

function isGitSha(value: string): boolean {
  return /^[0-9a-f]{7,64}$/iu.test(value);
}

function sanitizeRelativeGitPath(raw: string): string | undefined {
  const normalized = raw.replace(/\\/gu, "/").trim();
  if (
    !normalized ||
    normalized.startsWith("/") ||
    normalized.startsWith("~") ||
    /^[A-Za-z]:/u.test(normalized) ||
    normalized.includes("\0")
  ) {
    return undefined;
  }
  const segments = normalized.split("/");
  if (segments.some((segment) => segment.length === 0 || segment === "." || segment === "..")) {
    return undefined;
  }
  const safe = sanitizeSubagentSnapshotText(collapseSubagentTextToSingleLine(normalized)).trim();
  if (
    !safe ||
    safe.startsWith("~") ||
    safe.length > 240 ||
    sanitizeSubagentSnapshotText(safe) !== safe
  ) {
    return undefined;
  }
  return safe;
}

function sanitizeStatLine(raw: string | undefined): string | undefined {
  if (!raw) return undefined;
  const single = sanitizeSubagentSnapshotText(collapseSubagentTextToSingleLine(raw)).trim();
  if (!single) return undefined;
  const bounded =
    single.length > MAX_SUBAGENT_WORKTREE_STAT_LINE_CHARS
      ? `${single.slice(0, MAX_SUBAGENT_WORKTREE_STAT_LINE_CHARS - 3)}...`
      : single;
  return sanitizeSubagentSnapshotText(bounded) === bounded ? bounded : undefined;
}

const SAFE_GIT_INSPECT_CONFIG = [
  "-c",
  "core.fsmonitor=false",
  "-c",
  "core.hooksPath=/dev/null",
] as const;

async function defaultInspectWorktree(
  worktreePath: string,
  baseCommitSha: string,
): Promise<SubagentWorktreeGitInspectResult> {
  if (!path.isAbsolute(worktreePath) || !isGitSha(baseCommitSha)) {
    throw new Error("Invalid worktree inspection inputs.");
  }
  const env = {
    PATH: process.env.PATH ?? "/usr/bin:/bin:/usr/sbin:/sbin",
    LANG: "C",
    LC_ALL: "C",
    GIT_TERMINAL_PROMPT: "0",
    GIT_CONFIG_NOSYSTEM: "1",
  };
  const { stdout: statusStdout } = await execFileAsync(
    "git",
    [
      "-C",
      worktreePath,
      ...SAFE_GIT_INSPECT_CONFIG,
      "status",
      "--porcelain=v1",
      "-z",
      "--untracked-files=all",
    ],
    { timeout: GIT_SUMMARY_TIMEOUT_MS, maxBuffer: GIT_SUMMARY_MAX_BUFFER, env },
  );
  const tokens = statusStdout.split("\0");
  const changed = new Set<string>();
  let rawDirtyCount = 0;
  for (let index = 0; index < tokens.length; index += 1) {
    const entry = tokens[index];
    if (!entry || entry.length < 4) continue;
    rawDirtyCount += 1;
    const statusCode = entry.slice(0, 2);
    const filePath = entry.slice(3);
    const safePath = sanitizeRelativeGitPath(filePath);
    if (safePath) changed.add(safePath);
    // Porcelain v1 -z emits a second NUL-terminated original path for renames/copies.
    if (statusCode.includes("R") || statusCode.includes("C")) {
      index += 1;
    }
  }

  let aheadCommitCount = 0;
  try {
    const { stdout: revStdout } = await execFileAsync(
      "git",
      [
        "-C",
        worktreePath,
        ...SAFE_GIT_INSPECT_CONFIG,
        "rev-list",
        "--count",
        `${baseCommitSha}..HEAD`,
        "--",
      ],
      { timeout: GIT_SUMMARY_TIMEOUT_MS, maxBuffer: 65_536, env },
    );
    const parsed = Number.parseInt(revStdout.trim(), 10);
    if (Number.isSafeInteger(parsed) && parsed >= 0) aheadCommitCount = parsed;
  } catch {
    // Fail conservative: if commit count cannot be proven zero, treat as non-zero so we never delete user work.
    aheadCommitCount = 1;
  }

  let statLine: string | undefined;
  try {
    const { stdout: diffStdout } = await execFileAsync(
      "git",
      [
        "-C",
        worktreePath,
        ...SAFE_GIT_INSPECT_CONFIG,
        "diff",
        "--shortstat",
        baseCommitSha,
        "--",
      ],
      { timeout: GIT_SUMMARY_TIMEOUT_MS, maxBuffer: 65_536, env },
    );
    statLine = sanitizeStatLine(diffStdout);
  } catch {
    statLine = undefined;
  }

  const sorted = [...changed].sort((left, right) => left.localeCompare(right));
  return {
    changedFiles: sorted.slice(0, MAX_SUBAGENT_WORKTREE_SUMMARY_FILES),
    totalChangedFiles: Math.max(rawDirtyCount, sorted.length),
    aheadCommitCount,
    ...(statLine ? { statLine } : {}),
  };
}

function buildWorktreeSummary(
  branch: string,
  disposition: SubagentWorktreeDisposition,
  inspected?: SubagentWorktreeGitInspectResult,
): SubagentWorktreeSummary {
  const safeBranch = sanitizeSubagentSnapshotText(collapseSubagentTextToSingleLine(branch)).trim();
  const changedFiles = [
    ...new Set(
      (inspected?.changedFiles ?? [])
        .map(sanitizeRelativeGitPath)
        .filter((entry): entry is string => Boolean(entry)),
    ),
  ].slice(0, MAX_SUBAGENT_WORKTREE_SUMMARY_FILES);
  const changedFileCount = Math.max(changedFiles.length, inspected?.totalChangedFiles ?? 0);
  const aheadCommitCount = Math.max(0, inspected?.aheadCommitCount ?? 0);
  const statLine = sanitizeStatLine(inspected?.statLine);
  const parsed = parseSubagentWorktreeSummary({
    branch: safeBranch,
    disposition,
    changedFileCount,
    aheadCommitCount,
    changedFiles,
    ...(changedFileCount > changedFiles.length ? { truncated: true as const } : {}),
    ...(statLine ? { statLine } : {}),
  });
  if (!parsed) {
    throw new Error("Could not build a safe subagent worktree summary.");
  }
  return parsed;
}

async function atomicWriteRegistry(filePath: string, records: readonly SubagentWorktreeRecord[]): Promise<void> {
  const directory = path.dirname(filePath);
  await fs.mkdir(directory, { recursive: true, mode: 0o700 });
  const tempPath = `${filePath}.${randomUUID()}.tmp`;
  const payload = `${JSON.stringify({ version: 1, records }, null, 2)}\n`;
  try {
    const handle = await fs.open(tempPath, "wx", 0o600);
    try {
      await handle.writeFile(payload, "utf8");
      await handle.sync();
    } finally {
      await handle.close();
    }
    await fs.rename(tempPath, filePath);
  } catch (error) {
    await fs.rm(tempPath, { force: true }).catch(() => undefined);
    throw error;
  }
}

const VALID_DISPOSITIONS = new Set<string>([
  "active",
  "cleaned",
  "retained_dirty",
  "retained_commits",
  "discarded",
]);

function validatePersistedRecord(item: unknown): SubagentWorktreeRecord {
  if (!item || typeof item !== "object" || Array.isArray(item)) {
    throw new Error("Subagent worktree registry contains a non-object record.");
  }
  const rec = item as Partial<SubagentWorktreeRecord>;
  const managed = rec.managedWorktree;
  if (
    rec.version !== 1 ||
    !isSafeSubagentIdentifier(rec.runId) ||
    !isSafeSubagentIdentifier(rec.chatId) ||
    !isSafeSubagentIdentifier(rec.workspaceId) ||
    typeof rec.baseCommitSha !== "string" ||
    !isGitSha(rec.baseCommitSha) ||
    typeof rec.createdAt !== "number" ||
    !Number.isFinite(rec.createdAt) ||
    rec.createdAt < 0 ||
    typeof rec.disposition !== "string" ||
    !VALID_DISPOSITIONS.has(rec.disposition) ||
    (rec.deletionTombstone !== undefined && typeof rec.deletionTombstone !== "boolean") ||
    (rec.provisionedIgnored !== undefined &&
      (!Array.isArray(rec.provisionedIgnored) ||
        rec.provisionedIgnored.some((entry) => typeof entry !== "string" || entry.length === 0))) ||
    (rec.summary !== undefined && !parseSubagentWorktreeSummary(rec.summary)) ||
    !managed ||
    typeof managed !== "object" ||
    Array.isArray(managed) ||
    typeof managed.repositoryPath !== "string" ||
    !path.isAbsolute(managed.repositoryPath) ||
    typeof managed.worktreePath !== "string" ||
    !path.isAbsolute(managed.worktreePath) ||
    typeof managed.branch !== "string" ||
    managed.branch.length === 0 ||
    managed.branch.startsWith("-") ||
    typeof managed.createdFromHead !== "string" ||
    !isGitSha(managed.createdFromHead) ||
    typeof managed.worktreeGitDir !== "string" ||
    !path.isAbsolute(managed.worktreeGitDir) ||
    typeof managed.ownershipToken !== "string" ||
    managed.ownershipToken.length === 0 ||
    !Number.isSafeInteger(managed.worktreeDevice) ||
    managed.worktreeDevice! < 0 ||
    !Number.isSafeInteger(managed.worktreeInode) ||
    managed.worktreeInode! < 0
  ) {
    throw new Error("Subagent worktree registry contains a malformed record.");
  }
  return structuredClone(rec as SubagentWorktreeRecord);
}

async function readRegistry(filePath: string): Promise<SubagentWorktreeRecord[]> {
  try {
    const raw = await fs.readFile(filePath, "utf8");
    const parsed = JSON.parse(raw) as unknown;
    if (
      !parsed ||
      typeof parsed !== "object" ||
      Array.isArray(parsed) ||
      (parsed as { version?: unknown }).version !== 1 ||
      !Array.isArray((parsed as { records?: unknown }).records)
    ) {
      throw new Error("Subagent worktree registry is malformed.");
    }
    const records: SubagentWorktreeRecord[] = [];
    const seenRunIds = new Set<string>();
    for (const item of (parsed as { records: unknown[] }).records) {
      const record = validatePersistedRecord(item);
      if (seenRunIds.has(record.runId)) {
        throw new Error("Subagent worktree registry contains duplicate run records.");
      }
      seenRunIds.add(record.runId);
      records.push(record);
    }
    return records;
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return [];
    throw error;
  }
}

/**
 * Pure, Electron-free manager for per-subagent managed Git worktrees.
 * Reuses Aiden's managed worktree creation, `.worktreeinclude` provisioning,
 * `WorktreeSetup` hooks, `(dev, ino)` admission verification, safe clean-only
 * auto-removal (`force: false`), dirty retention across quit, explicit
 * confirmed Discard, and chat-deletion tombstones for startup recovery.
 */
export function createSubagentWorktreeManager(
  dependencies: SubagentWorktreeManagerDependencies,
) {
  const now = dependencies.now ?? Date.now;
  const allocateUuid = dependencies.randomUUID ?? randomUUID;
  const repositoryPaths = dependencies.repositoryPaths ?? gitRepositoryPaths;
  const checkoutBytes = dependencies.checkoutBytes ?? gitManagedWorktreeCheckoutBytes;
  const checkCapacity = dependencies.checkCreateCapacity ?? checkCreateCapacity;
  const checkAllocation = dependencies.checkWorktreeAllocation ?? checkWorktreeAllocation;
  const createWorktree = dependencies.createWorktree ?? gitCreateWorktree;
  const rollbackWorktree = dependencies.rollbackWorktree ?? gitRollbackWorktree;
  const deleteManagedWorktree =
    dependencies.deleteManagedWorktree ??
    (async (
      managed: ManagedWorktree,
      options: { force: boolean; provisionedIgnored?: readonly string[]; signal?: AbortSignal },
    ) => {
      await gitDeleteManagedWorktree(
        managed.repositoryPath,
        managed.worktreePath,
        managed.branch,
        managed.createdFromHead,
        options.signal ?? new AbortController().signal,
        managed.worktreeGitDir,
        managed.ownershipToken,
        managed.worktreeDevice,
        managed.worktreeInode,
        {
          force: options.force,
          ...(options.provisionedIgnored?.length
            ? { provisionedIgnored: options.provisionedIgnored }
            : {}),
        },
      );
    });
  const finalizeDeletion =
    dependencies.finalizeManagedWorktreeDeletion ??
    (async (managed: ManagedWorktree) => {
      if (managed.worktreeGitDir && managed.ownershipToken) {
        await gitFinalizeManagedWorktreeDeletion(
          managed.worktreePath,
          managed.worktreeGitDir,
          managed.ownershipToken,
        );
      }
    });
  const provisionIncludedFiles =
    dependencies.provisionIncludedFiles ??
    ((options: { sourceRoot: string; worktreePath: string; signal?: AbortSignal }) =>
      provisionWorktreeIncludedFiles(
        {
          listFiles: gitListFiles,
          checkIgnored: gitCheckIgnoredPaths,
        },
        options,
      ));
  const verifyAdmission = dependencies.verifyAdmission ?? gitManagedWorktreeUsable;
  const deletionPending = dependencies.deletionPending ?? gitManagedWorktreeDeletionPending;
  const inspectWorktree = dependencies.inspectWorktree ?? defaultInspectWorktree;

  let mutationTail: Promise<void> = Promise.resolve();
  const serialize = async <T>(work: () => Promise<T>): Promise<T> => {
    const next = mutationTail.then(work, work);
    mutationTail = next.then(
      () => undefined,
      () => undefined,
    );
    return next;
  };

  const registryPath = async (): Promise<string> =>
    path.join(await dependencies.resolveRegistryDirectory(), REGISTRY_FILE_NAME);

  const loadRecords = async (): Promise<Map<string, SubagentWorktreeRecord>> => {
    const list = await readRegistry(await registryPath());
    return new Map(list.map((record) => [record.runId, record]));
  };

  const saveRecords = async (records: ReadonlyMap<string, SubagentWorktreeRecord>): Promise<void> => {
    await atomicWriteRegistry(await registryPath(), [...records.values()]);
  };

  const buildEffectiveWorkspace = (
    parentWorkspace: Workspace,
    managed: ManagedWorktree,
    canonicalWorktreeRoot: string,
  ): Workspace => ({
    ...parentWorkspace,
    folderPath: canonicalWorktreeRoot,
    managedWorktree: { ...managed },
  });

  return {
    /** Check whether a workspace folder is inside a Git repository. */
    async isGitRepository(folderPath: string): Promise<boolean> {
      if (!folderPath || !path.isAbsolute(folderPath)) return false;
      try {
        await repositoryPaths(folderPath);
        return true;
      } catch {
        return false;
      }
    },

    /**
     * Allocate a dedicated managed Git worktree for one subagent run, provision
     * `.worktreeinclude`, run optional `WorktreeSetup` hooks, and verify strict
     * `(dev, ino)` + ownership-token admission via `assertManagedWorktreeAdmission`.
     */
    async allocateForRun(input: {
      readonly runId: string;
      readonly chatId: string;
      readonly workspace: Workspace;
      readonly signal?: AbortSignal;
    }): Promise<SubagentWorktreeAllocationResult> {
      if (
        !isSafeSubagentIdentifier(input.runId) ||
        !isSafeSubagentIdentifier(input.chatId) ||
        !isSafeSubagentIdentifier(input.workspace.id) ||
        !input.workspace.folderPath ||
        !path.isAbsolute(input.workspace.folderPath)
      ) {
        throw new Error("Invalid subagent worktree allocation inputs.");
      }
      const existing = await serialize(async () => (await loadRecords()).has(input.runId));
      if (existing) {
        throw new Error("A managed subagent worktree is already registered for this run.");
      }

      const sourceFolder = input.workspace.folderPath;
      const repo = await repositoryPaths(sourceFolder);
      const worktreeRootDir = await dependencies.resolveWorktreeRoot();
      await fs.mkdir(worktreeRootDir, { recursive: true, mode: 0o700 });
      const estimatedBytes = await checkoutBytes(sourceFolder).catch(() => 0);
      await checkCapacity(worktreeRootDir, estimatedBytes);
      await checkAllocation(worktreeRootDir, repo.commonDir, estimatedBytes);

      const branch = safeSubagentWorktreeBranch(input.runId);
      const ownershipToken = allocateUuid();
      const created = await createWorktree(sourceFolder, worktreeRootDir, branch, input.signal, {
        ownershipToken,
      });

      let provisionedIgnored: string[] = [];
      try {
        provisionedIgnored = await provisionIncludedFiles({
          sourceRoot: repo.topLevel,
          worktreePath: created.path,
          signal: input.signal,
        });
        const canonicalWorktreeRoot = await fs.realpath(created.path);
        const managedWorktree: ManagedWorktree = {
          repositoryPath: repo.topLevel,
          worktreePath: canonicalWorktreeRoot,
          branch: created.branch,
          createdFromHead: created.createdFromHead,
          worktreeGitDir: created.worktreeGitDir,
          ownershipToken: created.ownershipToken ?? ownershipToken,
          worktreeDevice: created.worktreeDevice,
          worktreeInode: created.worktreeInode,
        };
        const effectiveWorkspace = buildEffectiveWorkspace(
          input.workspace,
          managedWorktree,
          canonicalWorktreeRoot,
        );
        await assertManagedWorktreeAdmission(
          effectiveWorkspace,
          verifyAdmission,
          deletionPending,
        );
        if (dependencies.runWorktreeSetupHooks) {
          await dependencies.runWorktreeSetupHooks({
            workspace: effectiveWorkspace,
            sourceFolderPath: sourceFolder,
            sourceRoot: repo.topLevel,
            worktreePath: canonicalWorktreeRoot,
            workspacePath: canonicalWorktreeRoot,
            branch: managedWorktree.branch,
            signal: input.signal,
          });
        }
        const summary = buildWorktreeSummary(managedWorktree.branch, "active");
        const record: SubagentWorktreeRecord = {
          version: 1,
          runId: input.runId,
          chatId: input.chatId,
          workspaceId: input.workspace.id,
          managedWorktree,
          baseCommitSha: created.createdFromHead,
          createdAt: now(),
          disposition: "active",
          ...(provisionedIgnored.length > 0 ? { provisionedIgnored: [...provisionedIgnored] } : {}),
          summary,
        };
        await serialize(async () => {
          const records = await loadRecords();
          if (records.has(record.runId)) {
            throw new Error("A managed subagent worktree is already registered for this run.");
          }
          records.set(record.runId, record);
          await saveRecords(records);
        });
        return {
          record: structuredClone(record),
          effectiveWorkspace,
          worktreeRoot: canonicalWorktreeRoot,
          summary,
        };
      } catch (error) {
        await rollbackWorktree(sourceFolder, created, { provisionedIgnored }).catch(
          () => undefined,
        );
        throw error;
      }
    },

    /** Revalidate an allocated subagent worktree before privileged write/shell operations. */
    async validateAllocatedWorktree(workspace: Workspace): Promise<void> {
      await assertManagedWorktreeAdmission(workspace, verifyAdmission, deletionPending);
    },

    /** Remove an unused worktree immediately when pre-launch validation/start fails. */
    async rollbackPreLaunch(runId: string): Promise<boolean> {
      if (!isSafeSubagentIdentifier(runId)) return false;
      return serialize(async () => {
        const records = await loadRecords();
        const record = records.get(runId);
        if (!record) return false;
        await deleteManagedWorktree(record.managedWorktree, {
          force: false,
          provisionedIgnored: record.provisionedIgnored,
        });
        await finalizeDeletion(record.managedWorktree).catch(() => undefined);
        records.delete(runId);
        await saveRecords(records);
        return true;
      });
    },

    /**
     * Inspect the worktree upon child completion:
     * - Clean (0 working-tree changes AND 0 commits ahead of baseCommitSha):
     *   auto-removes with `force: false` and removes the registry entry.
     * - Dirty or committed: NEVER auto-deletes; retains across quit with a
     *   bounded, sanitized, zero-host-path `SubagentWorktreeSummary`.
     */
    async finalizeWorktree(runId: string): Promise<SubagentWorktreeSummary | undefined> {
      if (!isSafeSubagentIdentifier(runId)) return undefined;
      return serialize(async () => {
        const records = await loadRecords();
        const record = records.get(runId);
        if (!record) return undefined;
        let inspected: SubagentWorktreeGitInspectResult;
        try {
          const admissionWorkspace: Workspace = {
            id: record.workspaceId,
            name: record.managedWorktree.branch,
            folderPath: record.managedWorktree.worktreePath,
            permission: "full",
            createdAt: record.createdAt,
            updatedAt: record.createdAt,
            managedWorktree: { ...record.managedWorktree },
          };
          await assertManagedWorktreeAdmission(
            admissionWorkspace,
            verifyAdmission,
            deletionPending,
          );
          inspected = await inspectWorktree(
            record.managedWorktree.worktreePath,
            record.baseCommitSha,
          );
        } catch {
          // Conservative: if inspection fails, never auto-delete potential user work.
          const retainedSummary = buildWorktreeSummary(
            record.managedWorktree.branch,
            "retained_dirty",
            { changedFiles: [], totalChangedFiles: 0, aheadCommitCount: 0 },
          );
          record.disposition = "retained_dirty";
          record.summary = retainedSummary;
          records.set(runId, record);
          await saveRecords(records);
          return retainedSummary;
        }

        const isClean = inspected.totalChangedFiles === 0 && inspected.aheadCommitCount === 0;
        if (isClean) {
          try {
            await deleteManagedWorktree(record.managedWorktree, {
          force: false,
          provisionedIgnored: record.provisionedIgnored,
        });
            await finalizeDeletion(record.managedWorktree).catch(() => undefined);
            const cleanedSummary = buildWorktreeSummary(
              record.managedWorktree.branch,
              "cleaned",
              inspected,
            );
            records.delete(runId);
            await saveRecords(records);
            return cleanedSummary;
          } catch {
            // If force:false deletion fails (e.g. concurrent change), keep retained safely.
            const fallbackSummary = buildWorktreeSummary(
              record.managedWorktree.branch,
              "retained_dirty",
              inspected,
            );
            record.disposition = "retained_dirty";
            record.summary = fallbackSummary;
            records.set(runId, record);
            await saveRecords(records);
            return fallbackSummary;
          }
        }

        const disposition: SubagentWorktreeDisposition =
          inspected.totalChangedFiles > 0 ? "retained_dirty" : "retained_commits";
        const retainedSummary = buildWorktreeSummary(
          record.managedWorktree.branch,
          disposition,
          inspected,
        );
        record.disposition = disposition;
        record.summary = retainedSummary;
        records.set(runId, record);
        await saveRecords(records);
        return retainedSummary;
      });
    },

    /**
     * Explicit user-confirmed Discard of a retained subagent worktree.
     * Requires `confirmed === true` and exact `(chatId, workspaceId)` ownership match.
     */
    async discardWorktree(input: {
      readonly runId: string;
      readonly chatId: string;
      readonly workspaceId: string;
      readonly confirmed: boolean;
      readonly signal?: AbortSignal;
    }): Promise<SubagentWorktreeSummary> {
      if (input.confirmed !== true) {
        throw new Error("Discarding a subagent worktree requires explicit confirmation.");
      }
      if (
        !isSafeSubagentIdentifier(input.runId) ||
        !isSafeSubagentIdentifier(input.chatId) ||
        !isSafeSubagentIdentifier(input.workspaceId)
      ) {
        throw new Error("Invalid subagent worktree discard scope.");
      }
      return serialize(async () => {
        const records = await loadRecords();
        const record = records.get(input.runId);
        if (
          !record ||
          record.chatId !== input.chatId ||
          record.workspaceId !== input.workspaceId
        ) {
          throw new Error("Subagent worktree ownership does not match.");
        }
        // Durably tombstone before destructive removal so crash recovery completes it.
        record.deletionTombstone = true;
        records.set(input.runId, record);
        await saveRecords(records);

        await deleteManagedWorktree(record.managedWorktree, {
          force: true,
          provisionedIgnored: record.provisionedIgnored,
          signal: input.signal,
        });
        await finalizeDeletion(record.managedWorktree).catch(() => undefined);

        const summary = buildWorktreeSummary(record.managedWorktree.branch, "discarded");
        records.delete(input.runId);
        await saveRecords(records);
        return summary;
      });
    },

    /**
     * Durably tombstone all subagent worktrees for a deleted chat, then remove
     * them. Any removal failure retains the tombstone and rethrows so startup
     * recovery finishes cleanup.
     */
    async tombstoneChatWorktrees(chatId: string): Promise<number> {
      if (!isSafeSubagentIdentifier(chatId)) return 0;
      return serialize(async () => {
        const records = await loadRecords();
        const matching = [...records.values()].filter((record) => record.chatId === chatId);
        if (matching.length === 0) return 0;
        for (const record of matching) {
          record.deletionTombstone = true;
          records.set(record.runId, record);
        }
        await saveRecords(records);

        let firstError: unknown;
        let removed = 0;
        for (const record of matching) {
          try {
            await deleteManagedWorktree(record.managedWorktree, {
              force: true,
              provisionedIgnored: record.provisionedIgnored,
            });
            await finalizeDeletion(record.managedWorktree).catch(() => undefined);
            records.delete(record.runId);
            removed += 1;
          } catch (error) {
            firstError ??= error;
          }
        }
        await saveRecords(records);
        if (firstError) throw firstError;
        return removed;
      });
    },

    /**
     * Startup crash recovery: finish removing only tombstoned subagent worktrees.
     * Retained dirty/committed worktrees of live chats are NEVER deleted here.
     */
    async reconcileStartup(): Promise<number> {
      return serialize(async () => {
        const records = await loadRecords();
        const tombstoned = [...records.values()].filter(
          (record) => record.deletionTombstone === true,
        );
        if (tombstoned.length === 0) return 0;
        let removed = 0;
        for (const record of tombstoned) {
          try {
            await deleteManagedWorktree(record.managedWorktree, {
              force: true,
              provisionedIgnored: record.provisionedIgnored,
            });
            await finalizeDeletion(record.managedWorktree).catch(() => undefined);
            records.delete(record.runId);
            removed += 1;
          } catch {
            // Retain tombstone for the next startup retry.
          }
        }
        await saveRecords(records);
        return removed;
      });
    },

    async getRecord(runId: string): Promise<SubagentWorktreeRecord | undefined> {
      if (!isSafeSubagentIdentifier(runId)) return undefined;
      const records = await loadRecords();
      const found = records.get(runId);
      return found ? structuredClone(found) : undefined;
    },

    async listRetainedForChat(chatId: string): Promise<SubagentWorktreeRecord[]> {
      if (!isSafeSubagentIdentifier(chatId)) return [];
      const records = await loadRecords();
      return [...records.values()]
        .filter((record) => record.chatId === chatId && record.deletionTombstone !== true)
        .map((record) => structuredClone(record));
    },

    async readWorktreeDiff(input: {
      readonly runId: string;
      readonly chatId: string;
      readonly workspaceId: string;
    }): Promise<{
      readonly summary: SubagentWorktreeSummary;
      readonly diff: string;
      readonly truncated: boolean;
    }> {
      if (
        !isSafeSubagentIdentifier(input.runId) ||
        !isSafeSubagentIdentifier(input.chatId) ||
        !isSafeSubagentIdentifier(input.workspaceId)
      ) {
        throw new Error("Invalid subagent worktree diff scope.");
      }
      const records = await loadRecords();
      const record = records.get(input.runId);
      if (
        !record ||
        record.deletionTombstone === true ||
        record.disposition === "discarded" ||
        record.disposition === "cleaned" ||
        record.chatId !== input.chatId ||
        record.workspaceId !== input.workspaceId
      ) {
        throw new Error("Subagent worktree is unavailable.");
      }
      const admissionWorkspace: Workspace = {
        id: record.workspaceId,
        name: record.managedWorktree.branch,
        folderPath: record.managedWorktree.worktreePath,
        permission: "full",
        createdAt: record.createdAt,
        updatedAt: record.createdAt,
        managedWorktree: { ...record.managedWorktree },
      };
      await assertManagedWorktreeAdmission(
        admissionWorkspace,
        verifyAdmission,
        deletionPending,
      );
      const inspected = await inspectWorktree(
        record.managedWorktree.worktreePath,
        record.baseCommitSha,
      );
      const summary = buildWorktreeSummary(
        record.managedWorktree.branch,
        record.disposition,
        inspected,
      );
      const env = {
        PATH: process.env.PATH ?? "/usr/bin:/bin:/usr/sbin:/sbin",
        LANG: "C",
        LC_ALL: "C",
        GIT_TERMINAL_PROMPT: "0",
        GIT_CONFIG_NOSYSTEM: "1",
      };
      let rawDiff = "";
      try {
        const { stdout } = await execFileAsync(
          "git",
          [
            "-C",
            record.managedWorktree.worktreePath,
            ...SAFE_GIT_INSPECT_CONFIG,
            "diff",
            "--no-ext-diff",
            "--no-color",
            record.baseCommitSha,
            "--",
          ],
          { timeout: GIT_SUMMARY_TIMEOUT_MS, maxBuffer: GIT_SUMMARY_MAX_BUFFER, env },
        );
        rawDiff = stdout;
      } catch {
        rawDiff = "";
      }
      const MAX_DIFF_CHARS = 64_000;
      const cleaned = sanitizeSubagentSnapshotText(rawDiff.replace(/\0/gu, ""));
      const scalars = Array.from(cleaned);
      const truncated = scalars.length > MAX_DIFF_CHARS;
      const diff = truncated
        ? `${scalars.slice(0, MAX_DIFF_CHARS).join("")}\n... [diff truncated]`
        : cleaned;
      return { summary, diff, truncated };
    },
  };
}

export type SubagentWorktreeManager = ReturnType<typeof createSubagentWorktreeManager>;
