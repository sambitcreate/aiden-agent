// Bounded, workspace-confined file operations for the user-facing Files panel.
// Renderer paths are always resolved against the persisted workspace root and
// existing symlinks are followed only when their canonical target stays inside it.

import { createHash, randomUUID } from "node:crypto";
import { execFile } from "node:child_process";
import { constants, type BigIntStats } from "node:fs";
import * as fs from "node:fs/promises";
import * as path from "node:path";
import { assertPathInside } from "../shared/path-containment.js";
import type {
  WorkspaceFileDocument,
  WorkspaceFileEntry as SharedWorkspaceFileEntry,
  WorkspaceFileIndex as SharedWorkspaceFileIndex,
  WorkspaceFileKind,
  WorkspaceImageDocument,
  WorkspaceImageMimeType,
} from "../../renderer/shared/ipc-workspace-git-contracts.js";
import { imageBytesMatchMime, MAX_IMAGE_BYTES } from "./attachments.js";
import {
  listConfinedWorkspaceDirectory,
  type WorkspaceDirectoryIdentities,
} from "./managed-worktree-file-io.js";
import { mapWorkspaceMetadata, WORKSPACE_METADATA_CONCURRENCY } from "./workspace-metadata.js";
import { desktopLeaseHelperPath } from "./process-lifetime-lock.js";
import { readRegularFile, type RegularFileIdentity } from "./regular-file-read.js";

const MAX_INDEX_ENTRIES = 4_000;
export const MAX_INDEX_DEPTH = 20;
const MAX_EDITOR_BYTES = 1_500_000;
export const MAX_EDITOR_LINES = 50_000;
export const SKIP_DIRECTORIES: ReadonlySet<string> = new Set([
  ".git",
  ".cache",
  ".build",
  ".next",
  ".turbo",
  "build",
  "coverage",
  "dist",
  "node_modules",
  "release",
]);

export type {
  WorkspaceFileDocument,
  WorkspaceFileKind,
  WorkspaceImageDocument,
  WorkspaceImageMimeType,
};

export interface WorkspaceFileEntry extends SharedWorkspaceFileEntry {
  filesystemDevice?: string;
  filesystemInode?: string;
}

export type WorkspaceFileIndex = SharedWorkspaceFileIndex<WorkspaceFileEntry>;

export function decodeWorkspaceFileText(buffer: Buffer, suppliedPath: string): string {
  return decodeText(buffer, suppliedPath);
}

export type WorkspaceFileErrorCode =
  | "changed_on_disk"
  | "identity_changed"
  | "target_denied"
  | "io_error";

export class WorkspaceFileError extends Error {
  readonly cause: unknown;

  constructor(
    readonly code: WorkspaceFileErrorCode,
    message: string,
    options?: { cause?: unknown },
  ) {
    super(message);
    this.name = "WorkspaceFileError";
    this.cause = options?.cause;
  }
}

export interface WorkspaceFileWriteTarget {
  /** Authorized canonical workspace root path from handle resolution. */
  canonicalRootPath: string;
  /** Authorized canonical target file path from handle resolution. */
  canonicalPath: string;
  /** Verified exclusive (single-link) device and inode of the authorized target file. */
  exclusiveIdentity: RegularFileIdentity;
  /**
   * Optional policy predicate re-evaluated against lexical and canonical
   * target paths before any disk mutation.
   */
  isTargetAllowed?: (...candidates: readonly string[]) => boolean;
}

export interface WorkspaceFileWriteOptions {
  authorizedTarget?: WorkspaceFileWriteTarget;
}

export interface WorkspaceFileWriteHooks {
  /** Test-only interleaving point before the writer resolves the target path. */
  beforeResolve?: () => Promise<void>;
  /** Test-only interleaving point after the optimistic read and before staging the temp file. */
  beforeStage?: () => Promise<void>;
  /** Test-only interleaving point after staging and before displacement. */
  beforeDisplace?: () => Promise<void>;
  /** Test-only interleaving point after displacement and before linking the new file. */
  beforeInstall?: () => Promise<void>;
  /** Test-only interleaving point after verification, before recovery cleanup. */
  beforeRecoveryCleanup?: (recoveryPath: string) => Promise<void>;
  /** Test-only override for the open-descriptor safety probe. */
  recoveryUse?: (recoveryPath: string) => Promise<"clear" | "open" | "unknown">;
}

const LINUX_RECOVERY_SCAN_CONCURRENCY = 16;

export async function linuxRecoveryUse(
  recoveryPath: string,
  procRoot = "/proc",
): Promise<"clear" | "open" | "unknown"> {
  let target: { dev: number; ino: number };
  try {
    const stats = await fs.stat(recoveryPath);
    target = { dev: stats.dev, ino: stats.ino };
  } catch {
    return "unknown";
  }

  let processEntries: string[];
  try {
    processEntries = (await fs.readdir(procRoot)).filter((entry) => /^\d+$/u.test(entry));
  } catch {
    return "unknown";
  }

  const currentUid = process.getuid?.();
  let complete = true;
  const fdBatches: Array<{ fdDir: string; descriptors: string[] }> = [];

  let nextProcessIndex = 0;
  const processWorkerCount = Math.min(LINUX_RECOVERY_SCAN_CONCURRENCY, processEntries.length);
  await Promise.all(
    Array.from({ length: processWorkerCount }, async () => {
      for (;;) {
        const index = nextProcessIndex;
        nextProcessIndex += 1;
        if (index >= processEntries.length) return;
        const processPath = path.join(procRoot, processEntries[index]);
        try {
          const processStats = await fs.stat(processPath);
          if (currentUid !== undefined && processStats.uid !== currentUid) continue;
          const fdDir = path.join(processPath, "fd");
          const descriptors = await fs.readdir(fdDir);
          if (descriptors.length > 0) fdBatches.push({ fdDir, descriptors });
        } catch (error) {
          const code = (error as NodeJS.ErrnoException).code;
          // A same-user /proc entry that cannot be inspected must fail closed so
          // recovery data is never removed while a descriptor may still be open.
          if (code !== "ENOENT") complete = false;
        }
      }
    }),
  );

  let foundOpen = false;
  let batchIndex = 0;
  let descriptorIndex = 0;
  const nextDescriptorPath = (): string | undefined => {
    while (batchIndex < fdBatches.length) {
      const batch = fdBatches[batchIndex];
      if (descriptorIndex < batch.descriptors.length) {
        const name = batch.descriptors[descriptorIndex];
        descriptorIndex += 1;
        return path.join(batch.fdDir, name);
      }
      batchIndex += 1;
      descriptorIndex = 0;
    }
    return undefined;
  };

  if (fdBatches.length > 0) {
    await Promise.all(
      Array.from({ length: LINUX_RECOVERY_SCAN_CONCURRENCY }, async () => {
        while (!foundOpen) {
          const fdPath = nextDescriptorPath();
          if (!fdPath) return;
          try {
            const stats = await fs.stat(fdPath);
            if (stats.dev === target.dev && stats.ino === target.ino) {
              foundOpen = true;
              return;
            }
          } catch (error) {
            if ((error as NodeJS.ErrnoException).code !== "ENOENT") complete = false;
          }
        }
      }),
    );
  }

  if (foundOpen) return "open";
  return complete ? "clear" : "unknown";
}

function nativeRecoveryUse(
  recoveryPath: string,
  helperPath: string,
): Promise<"clear" | "open" | "unknown" | "fallback"> {
  return new Promise((resolve) => {
    execFile(
      helperPath,
      ["--check-open", recoveryPath],
      { maxBuffer: 64 * 1024, timeout: 2_000 },
      (error) => {
        if (!error) {
          resolve("clear");
          return;
        }
        if ((error as NodeJS.ErrnoException).code === "ENOENT") {
          resolve("fallback");
          return;
        }
        const exitCode = typeof error.code === "number" ? error.code : undefined;
        if (exitCode === 10) {
          resolve("open");
          return;
        }
        if (exitCode === 12) {
          resolve("fallback");
          return;
        }
        resolve("unknown");
      },
    );
  });
}

function macosLsofRecoveryUse(recoveryPath: string): Promise<"clear" | "open" | "unknown"> {
  return new Promise((resolve) => {
    execFile(
      "/usr/sbin/lsof",
      ["-F", "p", "--", recoveryPath],
      { maxBuffer: 64 * 1024, timeout: 2_000 },
      (error, stdout) => {
        if (!error) {
          resolve(stdout.split(/\r?\n/).some((line) => /^p\d+$/.test(line)) ? "open" : "clear");
          return;
        }
        const exitCode = typeof error.code === "number" ? error.code : undefined;
        resolve(exitCode === 1 && !stdout.trim() ? "clear" : "unknown");
      },
    );
  });
}

export async function recoveryUse(
  recoveryPath: string,
  options?: { helperPath?: string; procRoot?: string },
): Promise<"clear" | "open" | "unknown"> {
  if (process.platform !== "linux" && process.platform !== "darwin") return "unknown";
  const nativeResult = await nativeRecoveryUse(
    recoveryPath,
    options?.helperPath ?? desktopLeaseHelperPath(),
  );
  if (nativeResult !== "fallback") return nativeResult;
  if (process.platform === "linux") return linuxRecoveryUse(recoveryPath, options?.procRoot);
  return macosLsofRecoveryUse(recoveryPath);
}

function throwIfAborted(signal?: AbortSignal): void {
  if (signal?.aborted) throw new Error("The workspace operation was cancelled.");
}

function toPortablePath(value: string): string {
  return value.split(path.sep).join("/");
}

const NUMERIC_NAME_COLLATOR = new Intl.Collator(undefined, { numeric: true });

function sortWorkspaceEntries(entries: WorkspaceFileEntry[]): void {
  if (entries.length <= 1) return;
  const isDirectoryByPath = new Map<string, boolean>();
  for (const entry of entries) {
    isDirectoryByPath.set(entry.path, entry.kind === "directory");
  }
  const decorated = entries.map((entry) => {
    const parts = entry.path.split("/");
    const dirFlags = new Array<boolean>(parts.length);
    let prefix = "";
    for (let index = 0; index < parts.length; index += 1) {
      prefix = index === 0 ? parts[0]! : `${prefix}/${parts[index]!}`;
      dirFlags[index] = isDirectoryByPath.get(prefix) === true;
    }
    return { entry, parts, dirFlags };
  });
  decorated.sort((left, right) => {
    const leftParts = left.parts;
    const rightParts = right.parts;
    const sharedLength = Math.min(leftParts.length, rightParts.length);
    for (let index = 0; index < sharedLength; index += 1) {
      if (leftParts[index] === rightParts[index]) continue;
      const leftDirectory = left.dirFlags[index];
      const rightDirectory = right.dirFlags[index];
      if (leftDirectory !== rightDirectory) return leftDirectory ? -1 : 1;
      return NUMERIC_NAME_COLLATOR.compare(leftParts[index]!, rightParts[index]!);
    }
    return leftParts.length - rightParts.length;
  });
  for (let index = 0; index < decorated.length; index += 1) {
    entries[index] = decorated[index]!.entry;
  }
}

function foldWorkspaceSegment(segment: string): string {
  return segment
    .normalize("NFKC")
    .replace(/\p{Default_Ignorable_Code_Point}/gu, "")
    .toLocaleLowerCase("en-US");
}

function isGitSegment(segment: string): boolean {
  return foldWorkspaceSegment(segment) === ".git";
}

export function hasWorkspaceGitSegment(candidate: string): boolean {
  return candidate.split(/[\\/]+/u).some((segment) => segment !== "" && isGitSegment(segment));
}

function assertNoGitSegment(...candidates: readonly string[]): void {
  if (candidates.some(hasWorkspaceGitSegment)) {
    throw new WorkspaceFileError(
      "target_denied",
      "Git metadata paths cannot be accessed as workspace files.",
    );
  }
}

function assertRelativePath(value: string): string {
  if (!value || value.includes("\u0000") || path.isAbsolute(value)) {
    throw new Error("Choose a file inside the workspace.");
  }
  const normalized = path.normalize(value);
  if (normalized === ".." || normalized.startsWith(`..${path.sep}`)) {
    throw new Error(`Path "${value}" is outside the workspace folder.`);
  }
  return normalized;
}

function assertInRoot(root: string, candidate: string, suppliedPath: string): string {
  assertPathInside(
    root,
    candidate,
    `Path "${suppliedPath}" resolves outside the workspace folder.`,
  );
  return candidate;
}

async function canonicalRoot(root: string): Promise<string> {
  const realRoot = await fs.realpath(root);
  if (!(await fs.stat(realRoot)).isDirectory())
    throw new Error("The workspace folder is unavailable.");
  return realRoot;
}

async function resolveExistingPath(
  root: string,
  suppliedPath: string,
): Promise<{ root: string; fullPath: string; relativePath: string }> {
  const realRoot = await canonicalRoot(root);
  const relativePath = assertRelativePath(suppliedPath);
  assertNoGitSegment(suppliedPath, relativePath);
  const lexicalPath = path.resolve(realRoot, relativePath);
  assertInRoot(realRoot, lexicalPath, suppliedPath);
  const fullPath = assertInRoot(realRoot, await fs.realpath(lexicalPath), suppliedPath);
  assertNoGitSegment(path.relative(realRoot, fullPath), fullPath);
  return { root: realRoot, fullPath, relativePath: toPortablePath(relativePath) };
}

function contentVersion(content: Uint8Array): string {
  return createHash("sha256").update(content).digest("hex");
}

function decodeText(buffer: Buffer, suppliedPath: string): string {
  if (buffer.subarray(0, 8_192).includes(0)) {
    throw new Error(`${suppliedPath} is binary and cannot be edited as text.`);
  }
  try {
    const content = new TextDecoder("utf-8", { fatal: true }).decode(buffer);
    if (content.split("\n", MAX_EDITOR_LINES + 1).length > MAX_EDITOR_LINES) {
      throw new Error(`${suppliedPath} has too many lines to edit safely in Aiden.`);
    }
    return content;
  } catch {
    if (buffer.toString("utf8").split("\n", MAX_EDITOR_LINES + 1).length > MAX_EDITOR_LINES) {
      throw new Error(`${suppliedPath} has too many lines to edit safely in Aiden.`);
    }
    throw new Error(`${suppliedPath} is not valid UTF-8 text.`);
  }
}

/** One bounded directory scan; never descends or follows directory symlinks. */
export async function listWorkspaceDirectory(
  root: string,
  directory: string,
  signal?: AbortSignal,
  identities?: WorkspaceDirectoryIdentities,
): Promise<WorkspaceFileIndex> {
  const realRoot = await canonicalRoot(root);
  if (directory) await resolveExistingPath(realRoot, directory);
  if (directory.split("/").filter(Boolean).length > MAX_INDEX_DEPTH) {
    return { entries: [], truncated: true, skippedDirectories: 0 };
  }
  // The native helper opens each component with openat(O_NOFOLLOW), then
  // enumerates the held descriptor. Path swaps cannot redirect enumeration.
  const result = await listConfinedWorkspaceDirectory(realRoot, directory, signal, identities);
  const entries: WorkspaceFileEntry[] = result.entries.map((child) => ({
    path: toPortablePath(path.join(directory, child.name)),
    name: child.name,
    parentPath: directory,
    depth: directory.split("/").filter(Boolean).length,
    kind: child.kind,
    filesystemDevice: child.device,
    filesystemInode: child.inode,
  }));
  sortWorkspaceEntries(entries);
  return { entries, truncated: result.truncated, skippedDirectories: 0 };
}

export async function listWorkspaceFiles(
  root: string,
  signal?: AbortSignal,
): Promise<WorkspaceFileIndex> {
  throwIfAborted(signal);
  const realRoot = await canonicalRoot(root);
  const entries: WorkspaceFileEntry[] = [];
  let truncated = false;
  let skippedDirectories = 0;

  const directories: Array<{ relativeDirectory: string; depth: number }> = [
    { relativeDirectory: "", depth: 0 },
  ];
  for (let directoryIndex = 0; directoryIndex < directories.length; directoryIndex += 1) {
    throwIfAborted(signal);
    const { relativeDirectory, depth } = directories[directoryIndex];
    if (depth > MAX_INDEX_DEPTH) {
      truncated = true;
      break;
    }

    const directoryPath = path.join(realRoot, relativeDirectory);
    const children = await fs.readdir(directoryPath, { withFileTypes: true });
    children.sort((left, right) => {
      const leftDirectory = left.isDirectory() ? 0 : 1;
      const rightDirectory = right.isDirectory() ? 0 : 1;
      return leftDirectory - rightDirectory || NUMERIC_NAME_COLLATOR.compare(left.name, right.name);
    });

    for (let childIndex = 0; childIndex < children.length; ) {
      throwIfAborted(signal);
      if (entries.length >= MAX_INDEX_ENTRIES) {
        truncated = true;
        break;
      }
      // Never inspect beyond the remaining output budget. Commit each small
      // batch in enumeration order so breadth-first selection stays unchanged.
      const batch = children.slice(
        childIndex,
        childIndex + Math.min(WORKSPACE_METADATA_CONCURRENCY, MAX_INDEX_ENTRIES - entries.length),
      );
      childIndex += batch.length;
      const inspected = await mapWorkspaceMetadata(
        batch,
        async (child): Promise<WorkspaceFileEntry | undefined> => {
          if (isGitSegment(child.name)) {
            if (child.isDirectory()) skippedDirectories += 1;
            return undefined;
          }
          if (child.isDirectory() && SKIP_DIRECTORIES.has(child.name)) {
            skippedDirectories += 1;
            return undefined;
          }

          const relativePath = path.join(relativeDirectory, child.name);
          const portablePath = toPortablePath(relativePath);
          const parentPath = toPortablePath(relativeDirectory);
          const lexicalPath = path.join(realRoot, relativePath);

          if (child.isSymbolicLink()) {
            try {
              const target = assertInRoot(realRoot, await fs.realpath(lexicalPath), portablePath);
              assertNoGitSegment(path.relative(realRoot, target), target);
              const targetStats = await fs.stat(target);
              return {
                path: portablePath,
                name: child.name,
                parentPath,
                depth,
                kind: targetStats.isFile() ? "file" : "symlink",
                symbolic: true,
                size: targetStats.isFile() ? targetStats.size : undefined,
                modifiedAt: targetStats.mtimeMs,
              };
            } catch {
              return {
                path: portablePath,
                name: child.name,
                parentPath,
                depth,
                kind: "symlink",
                symbolic: true,
              };
            }
          }

          if (child.isDirectory()) {
            return { path: portablePath, name: child.name, parentPath, depth, kind: "directory" };
          }

          if (child.isFile()) {
            const stats = await fs.stat(lexicalPath);
            return {
              path: portablePath,
              name: child.name,
              parentPath,
              depth,
              kind: "file",
              size: stats.size,
              modifiedAt: stats.mtimeMs,
            };
          }
        },
        signal,
      );
      for (const entry of inspected) {
        if (!entry) continue;
        entries.push(entry);
        if (entry.kind === "directory") {
          directories.push({ relativeDirectory: entry.path, depth: depth + 1 });
        }
      }
    }
    if (truncated) break;
  }

  sortWorkspaceEntries(entries);
  return { entries, truncated, skippedDirectories };
}

export async function readWorkspaceFile(
  root: string,
  suppliedPath: string,
  signal?: AbortSignal,
  options: {
    exclusiveIdentity?: RegularFileIdentity;
    /** A tighter byte limit than the editor's, enforced on the opened file too. */
    maxBytes?: number;
  } = {},
): Promise<WorkspaceFileDocument> {
  throwIfAborted(signal);
  const limit = Math.min(options.maxBytes ?? MAX_EDITOR_BYTES, MAX_EDITOR_BYTES);
  const { fullPath, relativePath } = await resolveExistingPath(root, suppliedPath);
  const stats = await fs.stat(fullPath);
  if (!stats.isFile()) throw new Error(`${relativePath} is not a file.`);
  if (stats.size > limit) {
    throw new Error(
      `${relativePath} is too large to edit in Aiden (${Math.ceil(stats.size / 1_000_000)} MB).`,
    );
  }
  // A pathname stat is only a snapshot: another app can grow or replace the
  // file before it is read. Enforce the byte limit on the opened descriptor.
  // Remote handles also bind the descriptor to the issued single-link inode.
  const buffer = await readRegularFile(fullPath, limit, {
    exclusiveIdentity: options.exclusiveIdentity,
  }).catch((error: unknown) => {
    if ((error as NodeJS.ErrnoException).code === "EFBIG") {
      throw new Error(`${relativePath} is too large to edit in Aiden.`);
    }
    throw error;
  });
  throwIfAborted(signal);
  return {
    path: relativePath,
    content: decodeText(buffer, relativePath),
    size: buffer.byteLength,
    modifiedAt: stats.mtimeMs,
    version: contentVersion(buffer),
  };
}

const PREVIEWABLE_IMAGE_MIMES: readonly WorkspaceImageMimeType[] = [
  "image/png",
  "image/jpeg",
  "image/gif",
  "image/webp",
  "image/bmp",
];

function detectPreviewImageMime(buffer: Buffer): WorkspaceImageMimeType | null {
  for (const mimeType of PREVIEWABLE_IMAGE_MIMES) {
    if (imageBytesMatchMime(buffer, mimeType)) return mimeType;
  }
  return null;
}

export async function readWorkspaceImage(
  root: string,
  suppliedPath: string,
  signal?: AbortSignal,
  options: { maxBytes?: number } = {},
): Promise<WorkspaceImageDocument> {
  throwIfAborted(signal);
  const limit = Math.min(options.maxBytes ?? MAX_IMAGE_BYTES, MAX_IMAGE_BYTES);
  const { fullPath, relativePath } = await resolveExistingPath(root, suppliedPath);
  const stats = await fs.stat(fullPath);
  if (!stats.isFile()) throw new Error(`${relativePath} is not a file.`);
  if (stats.size === 0) throw new Error(`${relativePath} is empty and cannot be previewed.`);
  if (stats.size > limit) {
    throw new Error(
      `${relativePath} is too large to preview in Aiden (${Math.ceil(stats.size / 1_000_000)} MB).`,
    );
  }
  const buffer = await readRegularFile(fullPath, limit).catch((error: unknown) => {
    if ((error as NodeJS.ErrnoException).code === "EFBIG") {
      throw new Error(`${relativePath} is too large to preview in Aiden.`);
    }
    throw error;
  });
  throwIfAborted(signal);
  const mimeType = detectPreviewImageMime(buffer);
  if (!mimeType) {
    throw new Error(`${relativePath} is not a supported image.`);
  }
  return {
    path: relativePath,
    mimeType,
    data: new Uint8Array(buffer.buffer, buffer.byteOffset, buffer.byteLength),
    size: buffer.byteLength,
    modifiedAt: stats.mtimeMs,
  };
}

export async function resolveWorkspaceFileForReveal(
  root: string,
  suppliedPath: string,
  signal?: AbortSignal,
): Promise<string> {
  throwIfAborted(signal);
  const { fullPath, relativePath } = await resolveExistingPath(root, suppliedPath);
  const stats = await fs.stat(fullPath);
  if (!stats.isFile()) throw new Error(`${relativePath} is not a file.`);
  throwIfAborted(signal);
  return fullPath;
}

export async function writeWorkspaceFile(
  root: string,
  suppliedPath: string,
  content: string,
  expectedVersion: string,
  signal?: AbortSignal,
  hooks?: WorkspaceFileWriteHooks,
): Promise<WorkspaceFileDocument> {
  return (
    await writeWorkspaceFileInstalling(root, suppliedPath, content, expectedVersion, signal, hooks)
  ).document;
}

/** The inode a save installed, so a handle is rebound to it and never to a later replacement. */
export interface InstalledWorkspaceFileIdentity {
  device: string;
  inode: string;
}

interface VerifiedFileIdentity {
  device: string;
  inode: string;
  /** Require nlink === 1 (used for authorized remote targets and displaced originals). */
  exclusive: boolean;
}

interface ParentDirectoryIdentity {
  path: string;
  dev: bigint;
  ino: bigint;
}

async function readRegularFileForWrite(
  filePath: string,
  relativePath: string,
  maxBytes: number,
  expectedIdentity?: VerifiedFileIdentity,
): Promise<{ buffer: Buffer; stats: BigIntStats }> {
  let handle: fs.FileHandle;
  try {
    handle = await fs.open(
      filePath,
      constants.O_RDONLY | constants.O_NOFOLLOW | constants.O_NONBLOCK,
    );
  } catch (error) {
    if (expectedIdentity && (error as NodeJS.ErrnoException).code === "ELOOP") {
      throw new WorkspaceFileError(
        "identity_changed",
        `${relativePath} changed while Aiden verified the save.`,
        { cause: error },
      );
    }
    throw error;
  }
  const verify = async (): Promise<BigIntStats> => {
    const info = await handle.stat({ bigint: true });
    if (!info.isFile()) {
      if (expectedIdentity) {
        throw new WorkspaceFileError(
          "identity_changed",
          `${relativePath} changed while Aiden verified the save.`,
        );
      }
      throw new Error(`${relativePath} is not a file.`);
    }
    if (
      expectedIdentity &&
      (info.dev.toString() !== expectedIdentity.device ||
        info.ino.toString() !== expectedIdentity.inode ||
        (expectedIdentity.exclusive && info.nlink !== 1n))
    ) {
      throw new WorkspaceFileError(
        "identity_changed",
        `${relativePath} changed while Aiden verified the save.`,
      );
    }
    return info;
  };
  try {
    const before = await verify();
    if (before.size > BigInt(maxBytes)) {
      throw new WorkspaceFileError(
        "changed_on_disk",
        `${relativePath} changed on disk. Reload it before saving so newer work is not overwritten.`,
      );
    }
    const chunks: Buffer[] = [];
    let total = 0;
    while (total <= maxBytes) {
      const chunk = Buffer.allocUnsafe(Math.min(64 * 1024, maxBytes + 1 - total));
      const { bytesRead } = await handle.read(chunk, 0, chunk.byteLength, total);
      if (bytesRead === 0) break;
      chunks.push(chunk.subarray(0, bytesRead));
      total += bytesRead;
    }
    if (total > maxBytes) {
      throw new WorkspaceFileError(
        "changed_on_disk",
        `${relativePath} changed on disk. Reload it before saving so newer work is not overwritten.`,
      );
    }
    const after = await verify();
    if (after.dev !== before.dev || after.ino !== before.ino) {
      throw new WorkspaceFileError(
        "identity_changed",
        `${relativePath} changed while Aiden verified the save.`,
      );
    }
    return { buffer: Buffer.concat(chunks, total), stats: after };
  } finally {
    await handle.close();
  }
}

async function matchesParentDirectory(
  parentDir: string,
  expected: ParentDirectoryIdentity,
): Promise<boolean> {
  if (parentDir !== expected.path) return false;
  try {
    const [canonicalParent, parentStat] = await Promise.all([
      fs.realpath(parentDir),
      fs.lstat(parentDir, { bigint: true }),
    ]);
    return (
      canonicalParent === expected.path &&
      parentStat.isDirectory() &&
      !parentStat.isSymbolicLink() &&
      parentStat.dev === expected.dev &&
      parentStat.ino === expected.ino
    );
  } catch {
    return false;
  }
}

async function verifyAuthorizedTarget(
  root: string,
  suppliedPath: string,
  authorizedTarget: WorkspaceFileWriteTarget,
  expectedParent?: ParentDirectoryIdentity,
): Promise<{
  root: string;
  fullPath: string;
  relativePath: string;
  parentIdentity: ParentDirectoryIdentity;
}> {
  const resolved = await resolveExistingPath(root, suppliedPath);
  const lexicalTargetPath = path.join(resolved.root, resolved.relativePath);
  if (
    authorizedTarget.isTargetAllowed &&
    !authorizedTarget.isTargetAllowed(
      suppliedPath,
      lexicalTargetPath,
      resolved.fullPath,
      authorizedTarget.canonicalPath,
    )
  ) {
    throw new WorkspaceFileError(
      "target_denied",
      "The target file cannot be written through this surface.",
    );
  }
  if (
    resolved.root !== authorizedTarget.canonicalRootPath ||
    resolved.fullPath !== authorizedTarget.canonicalPath
  ) {
    throw new WorkspaceFileError(
      "identity_changed",
      `${resolved.relativePath} changed before Aiden could save it.`,
    );
  }
  const parentDir = path.dirname(resolved.fullPath);
  const [canonicalParent, parentStat, leafStat] = await Promise.all([
    fs.realpath(parentDir),
    fs.lstat(parentDir, { bigint: true }),
    fs.lstat(resolved.fullPath, { bigint: true }),
  ]);
  if (
    authorizedTarget.isTargetAllowed &&
    !authorizedTarget.isTargetAllowed(path.join(canonicalParent, path.basename(resolved.fullPath)))
  ) {
    throw new WorkspaceFileError(
      "target_denied",
      "The target file cannot be written through this surface.",
    );
  }
  if (
    canonicalParent !== parentDir ||
    !parentStat.isDirectory() ||
    parentStat.isSymbolicLink() ||
    (expectedParent &&
      (parentStat.dev !== expectedParent.dev || parentStat.ino !== expectedParent.ino)) ||
    !leafStat.isFile() ||
    leafStat.isSymbolicLink() ||
    leafStat.nlink !== 1n ||
    leafStat.dev.toString() !== authorizedTarget.exclusiveIdentity.device ||
    leafStat.ino.toString() !== authorizedTarget.exclusiveIdentity.inode
  ) {
    throw new WorkspaceFileError(
      "identity_changed",
      `${resolved.relativePath} changed before Aiden could save it.`,
    );
  }
  return {
    ...resolved,
    parentIdentity: { path: parentDir, dev: parentStat.dev, ino: parentStat.ino },
  };
}

async function verifyBeforeInstall(
  root: string,
  suppliedPath: string,
  fullPath: string,
  temporaryPath: string,
  tempStats: BigIntStats,
  authorizedTarget: WorkspaceFileWriteTarget,
  expectedParent: ParentDirectoryIdentity,
): Promise<void> {
  const realRoot = await canonicalRoot(root);
  if (realRoot !== authorizedTarget.canonicalRootPath) {
    throw new WorkspaceFileError("identity_changed", "The workspace folder changed while saving.");
  }
  const parentDir = path.dirname(fullPath);
  const [canonicalParent, parentStat] = await Promise.all([
    fs.realpath(parentDir),
    fs.lstat(parentDir, { bigint: true }),
  ]);
  const targetCandidate = path.join(canonicalParent, path.basename(fullPath));
  if (
    hasWorkspaceGitSegment(targetCandidate) ||
    (authorizedTarget.isTargetAllowed && !authorizedTarget.isTargetAllowed(targetCandidate))
  ) {
    throw new WorkspaceFileError(
      "target_denied",
      "The target file cannot be written through this surface.",
    );
  }
  if (
    canonicalParent !== expectedParent.path ||
    !parentStat.isDirectory() ||
    parentStat.isSymbolicLink() ||
    parentStat.dev !== expectedParent.dev ||
    parentStat.ino !== expectedParent.ino
  ) {
    throw new WorkspaceFileError("identity_changed", "The target folder changed while saving.");
  }
  const lexicalParent = path.dirname(path.resolve(realRoot, assertRelativePath(suppliedPath)));
  const canonicalLexicalParent = await fs.realpath(lexicalParent);
  const lexicalCandidate = path.join(canonicalLexicalParent, path.basename(suppliedPath));
  if (
    hasWorkspaceGitSegment(lexicalCandidate) ||
    (authorizedTarget.isTargetAllowed && !authorizedTarget.isTargetAllowed(lexicalCandidate))
  ) {
    throw new WorkspaceFileError(
      "target_denied",
      "The target file cannot be written through this surface.",
    );
  }
  const stagedStat = await fs.lstat(temporaryPath, { bigint: true });
  if (
    !stagedStat.isFile() ||
    stagedStat.isSymbolicLink() ||
    stagedStat.nlink !== 1n ||
    stagedStat.dev !== tempStats.dev ||
    stagedStat.ino !== tempStats.ino
  ) {
    throw new WorkspaceFileError(
      "identity_changed",
      "The staged save file changed before install.",
    );
  }
}

export async function writeWorkspaceFileInstalling(
  root: string,
  suppliedPath: string,
  content: string,
  expectedVersion: string,
  signal?: AbortSignal,
  hooks?: WorkspaceFileWriteHooks,
  options?: WorkspaceFileWriteOptions,
): Promise<{ document: WorkspaceFileDocument; installed: InstalledWorkspaceFileIdentity }> {
  throwIfAborted(signal);
  const nextBuffer = Buffer.from(content, "utf8");
  if (nextBuffer.byteLength > MAX_EDITOR_BYTES) {
    throw new Error(`${suppliedPath} is too large to save in Aiden.`);
  }
  if (content.split("\n", MAX_EDITOR_LINES + 1).length > MAX_EDITOR_LINES) {
    throw new Error(`${suppliedPath} has too many lines to save safely in Aiden.`);
  }

  await hooks?.beforeResolve?.();
  throwIfAborted(signal);
  const authorizedTarget = options?.authorizedTarget;
  const resolved = authorizedTarget
    ? await verifyAuthorizedTarget(root, suppliedPath, authorizedTarget)
    : { ...(await resolveExistingPath(root, suppliedPath)), parentIdentity: undefined };
  const { fullPath, relativePath, parentIdentity: initialParentIdentity } = resolved;
  const exclusiveTargetIdentity: VerifiedFileIdentity | undefined = authorizedTarget
    ? { ...authorizedTarget.exclusiveIdentity, exclusive: true }
    : undefined;
  const { buffer: currentBuffer, stats } = await readRegularFileForWrite(
    fullPath,
    relativePath,
    MAX_EDITOR_BYTES,
    exclusiveTargetIdentity,
  );
  if (contentVersion(currentBuffer) !== expectedVersion) {
    throw new WorkspaceFileError(
      "changed_on_disk",
      `${relativePath} changed on disk. Reload it before saving so newer work is not overwritten.`,
    );
  }

  const parentDir = path.dirname(fullPath);
  const temporaryPath = path.join(
    parentDir,
    `.${path.basename(fullPath)}.aiden-${randomUUID()}.tmp`,
  );
  const recoveryPath = path.join(
    parentDir,
    `.${path.basename(fullPath)}.aiden-recovery-${randomUUID()}`,
  );
  let displaced = false;
  let installed = false;
  let installedIdentity: InstalledWorkspaceFileIdentity | undefined;
  let savedModifiedAt = 0;
  let warning: string | undefined;
  try {
    await hooks?.beforeStage?.();
    throwIfAborted(signal);
    if (authorizedTarget) {
      await verifyAuthorizedTarget(root, suppliedPath, authorizedTarget, initialParentIdentity);
    }
    const tempMode = Number(stats.mode & 0o7777n);
    const tempHandle = await fs.open(
      temporaryPath,
      constants.O_WRONLY | constants.O_CREAT | constants.O_EXCL | constants.O_NOFOLLOW,
      tempMode,
    );
    let tempStats: BigIntStats;
    try {
      await tempHandle.writeFile(nextBuffer);
      // Creation mode is filtered through the process umask. Restore the exact
      // permission and special bits on the open descriptor before installation.
      await tempHandle.chmod(tempMode);
      tempStats = await tempHandle.stat({ bigint: true });
    } finally {
      await tempHandle.close();
    }
    await hooks?.beforeDisplace?.();
    throwIfAborted(signal);
    if (authorizedTarget) {
      await verifyAuthorizedTarget(root, suppliedPath, authorizedTarget, initialParentIdentity);
    }
    await fs.rename(fullPath, recoveryPath);
    displaced = true;
    const { buffer: displacedBuffer } = await readRegularFileForWrite(
      recoveryPath,
      relativePath,
      MAX_EDITOR_BYTES,
      exclusiveTargetIdentity,
    );
    if (contentVersion(displacedBuffer) !== expectedVersion) {
      throw new WorkspaceFileError(
        "changed_on_disk",
        `${relativePath} changed while Aiden prepared the save. The newer on-disk file was not overwritten.`,
      );
    }
    await hooks?.beforeInstall?.();
    throwIfAborted(signal);
    if (authorizedTarget && initialParentIdentity) {
      await verifyBeforeInstall(
        root,
        suppliedPath,
        fullPath,
        temporaryPath,
        tempStats,
        authorizedTarget,
        initialParentIdentity,
      );
    }
    try {
      // A hard link is an atomic create-if-absent. Unlike rename, it refuses
      // to overwrite a file recreated by an external editor after displacement.
      await fs.link(temporaryPath, fullPath);
      installed = true;
      installedIdentity = { device: tempStats.dev.toString(), inode: tempStats.ino.toString() };
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "EEXIST") {
        throw new WorkspaceFileError(
          "changed_on_disk",
          `${relativePath} changed while Aiden prepared the save. The newer on-disk file was not overwritten.`,
          { cause: error },
        );
      }
      throw error;
    }
    const [{ buffer: savedBuffer, stats: savedFileStats }, { buffer: verifiedDisplaced }] =
      await Promise.all([
        readRegularFileForWrite(fullPath, relativePath, MAX_EDITOR_BYTES, {
          device: tempStats.dev.toString(),
          inode: tempStats.ino.toString(),
          exclusive: false,
        }),
        readRegularFileForWrite(
          recoveryPath,
          relativePath,
          MAX_EDITOR_BYTES,
          exclusiveTargetIdentity,
        ),
      ]);
    savedModifiedAt = Number(savedFileStats.mtimeMs);
    if (
      contentVersion(savedBuffer) !== contentVersion(nextBuffer) ||
      contentVersion(verifiedDisplaced) !== expectedVersion
    ) {
      throw new WorkspaceFileError(
        "changed_on_disk",
        `${relativePath} changed during the save. Aiden preserved the displaced file for recovery.`,
      );
    }
    await hooks?.beforeRecoveryCleanup?.(recoveryPath);
    const use = hooks?.recoveryUse
      ? await hooks.recoveryUse(recoveryPath)
      : await recoveryUse(recoveryPath);
    let recoveryMatches: boolean | undefined;
    try {
      const { buffer: finalRecovery } = await readRegularFileForWrite(
        recoveryPath,
        relativePath,
        MAX_EDITOR_BYTES,
        exclusiveTargetIdentity,
      );
      recoveryMatches = contentVersion(finalRecovery) === expectedVersion;
    } catch {
      recoveryMatches = undefined;
    }
    const parentStable =
      !authorizedTarget ||
      !initialParentIdentity ||
      (await matchesParentDirectory(parentDir, initialParentIdentity));
    if (use === "clear" && recoveryMatches && parentStable) {
      await fs.rm(recoveryPath);
      displaced = false;
    } else if (recoveryMatches === false) {
      warning = `Another app wrote to the previous file during Aiden's save. Your draft was saved, and that app's version remains at ${path.basename(recoveryPath)}.`;
    } else {
      warning =
        use === "open"
          ? `Another app still had the previous file open. Aiden saved your draft and kept that app's in-flight copy at ${path.basename(recoveryPath)}.`
          : recoveryMatches
            ? `Aiden could not verify that the previous file was closed. Your draft was saved, and a recovery copy remains at ${path.basename(recoveryPath)}.`
            : "Aiden saved your draft but could not verify the previous file's recovery copy. Review the workspace before making another save.";
    }
  } catch (error) {
    if (displaced && !installed) {
      try {
        // Restore without replacing anything an external editor may have
        // recreated at the destination in the meantime.
        await fs.link(recoveryPath, fullPath);
        await fs.rm(recoveryPath);
        displaced = false;
      } catch {
        // Both paths are preserved. The surfaced recovery name lets the user
        // reconcile the extremely narrow external-write race without loss.
      }
    }
    const detail =
      error instanceof WorkspaceFileError
        ? error
        : new WorkspaceFileError(
            "io_error",
            error instanceof Error ? error.message : `Aiden could not save ${relativePath}.`,
            { cause: error },
          );
    if (displaced) {
      throw new WorkspaceFileError(
        detail.code,
        `${detail.message} A recovery copy remains at ${path.basename(recoveryPath)}.`,
        { cause: detail },
      );
    }
    throw detail;
  } finally {
    await fs.rm(temporaryPath, { force: true }).catch(() => undefined);
  }

  return {
    document: {
      path: relativePath,
      content,
      size: nextBuffer.byteLength,
      modifiedAt: savedModifiedAt,
      version: contentVersion(nextBuffer),
      ...(warning ? { warning } : {}),
    },
    installed: installedIdentity!,
  };
}
