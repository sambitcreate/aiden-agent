import {
  isProtectedCredentialPath,
  isEnvironmentSecretPath,
  type ProtectedPathFinalKind,
} from "./model-file-policy.js";
export { isEnvironmentSecretPath } from "./model-file-policy.js";
import { markHostCommandObservation } from "./pi-host-command-observation.js";
// Filesystem + shell tools that let the Pi agent operate on a workspace folder.
// Every path is resolved against — and confined to — the workspace root, so the
// agent cannot read or write outside the folder the user opened. run_command
// executes with the root as its working directory.
//
// Tool inputs use typebox schemas (pi's AgentTool.parameters), matching tools.ts.

import { isImageAspectRatio } from "../../renderer/shared/image-generation/aspect-ratio.js";
import { describeImageSave } from "./pi-model-tools.js";
import { processGroupStillRuns } from "../shared/process-group.js";
import { execFile } from "node:child_process";
import { createHash } from "node:crypto";
import type { Readable } from "node:stream";
import {
  ForegroundReadOperations,
  ForegroundReadCleanupError,
  closeForegroundResource,
} from "./foreground-read-scope.js";
import { StringDecoder } from "node:string_decoder";
import {
  CodingToolMatchTimeout,
  withCodingToolGlob,
  withCodingToolMatcher,
} from "./coding-tool-matcher.js";
import {
  applyEditHunks,
  compactEditDiffSnippet,
  normalizeEditHunks,
  withCanonicalFileMutationQueue,
} from "./coding-tool-edit.js";
import { agentShellCommandEnvironment } from "./agent-command-environment.js";
import {
  formatHeadTailShellOutput,
  runBoundedShellCommand,
  spillShellOutputToTempFile,
} from "./bounded-shell-command.js";
import {
  constants as fsConstants,
  realpathSync,
  statSync,
  type BigIntStats,
  type Dir,
  type Dirent,
  type Stats,
} from "node:fs";
import * as fs from "fs/promises";
import * as path from "path";
import { assertPathInside } from "../shared/path-containment.js";
import { Type } from "typebox";
import type { AgentTool, AgentToolResult } from "@earendil-works/pi-agent-core";
import type { RE2 as RE2Matcher } from "re2-wasm";
import { declarePiRuntimeReplay } from "./pi-runtime-tool.js";
import { retainToolOutputInSink } from "./tool-output-context.js";
import { parseProducedFile, type ProducedFile } from "../../renderer/shared/produced-file.js";
import { resolveSubagentFileMutatorBinary } from "./subagents/subagent-file-mutator-io.js";
import { assertAgentMayWriteConfigPath } from "./protected-agent-config-paths.js";

const MAX_READ_BYTES = 200_000;
const MAX_PARENT_READ_BYTES = 2_000_000;
const DEFAULT_READ_LINE_LIMIT = 2_000;
const MAX_READ_OUTPUT_BYTES = 50_000;
const MAX_READ_DIR_ENTRIES = 200;
const MAX_OUTPUT_CHARS = 20_000;
const MAX_COMMAND_OUTPUT_BYTES = 10 * 1024 * 1024;
const COMMAND_TIMEOUT_MS = 120_000;
// run_command stops the command's process group if anything still holds its
// output a second after the shell exits; say so, so the model does not assume
// a server is running. A job that left the group (setsid, a daemon) is not
// reached, so the note does not promise it stopped.
const BACKGROUND_STOPPED_NOTE =
  "Note: background processes from this command that still held the output were stopped 1 s after the command exited. A job started with setsid or as a daemon leaves the command's process group and may still be running. Use background_job to keep something running, or redirect its output (`> file 2>&1 &`).";
const MAX_LIST_ENTRIES = 500;
const MAX_LIST_SCAN_ENTRIES = 10_000;
const MAX_GLOB_MATCHES = 500;
const MAX_GLOB_ENTRIES = 10_000;
const MAX_GREP_MATCHES = 200;
const MAX_GREP_ENTRIES = 10_000;
const MAX_GREP_BYTES = 10 * 1024 * 1024;
const MAX_GREP_DURATION_MS = 5_000;
const MAX_SEARCH_PATTERN_CHARS = 1_000;
const MAX_PARENT_EDIT_BYTES = 256 * 1024 * 1024;
/** write_file keeps an existing file's text for line counts only up to this size. */
const MAX_WRITE_PREIMAGE_TEXT_BYTES = 16 * 1024 * 1024;
/** edit_file holds the file as bytes and text at once, so it refuses larger files. */
const MAX_EDIT_SOURCE_BYTES = 64 * 1024 * 1024;
const FILE_READ_CHUNK_BYTES = 1024 * 1024;
const SKIP_DIRS = new Set([".git", "node_modules", "dist", "build", ".next", ".cache"]);
let re2Constructor: typeof import("re2-wasm").RE2 | undefined;

/** Tools whose effects mutate the folder or system — gated behind approval in "ask" mode. */
export const APPROVAL_TOOL_NAMES = new Set(["write_file", "edit_file", "run_command"]);
/** Outbound disclosure or paid model operations always need attended approval. */
export const DISCLOSURE_APPROVAL_TOOL_NAMES = new Set([
  "share_image",
  "generate_image",
  "classify",
]);

function textResult(text: string): AgentToolResult<null> {
  return { content: [{ type: "text", text }], details: null };
}

interface FileMutationDetailsV1 {
  kind: "file_line_changes";
  version: 1;
  additions: number;
  deletions: number;
  producedFile?: ProducedFile;
}

const MAX_EXACT_LINE_DIFF_DISTANCE = 2_048;
const MAX_EXACT_LINE_DIFF_LINES = 200_000;

function textLines(text: string): string[] {
  if (!text) return [];
  const lines = text.split("\n");
  if (lines[lines.length - 1] === "") lines.pop();
  return lines;
}

/** Count a shortest line edit script without exposing file contents in tool details. */
export function lineChangeCounts(
  before: string,
  after: string,
): Pick<FileMutationDetailsV1, "additions" | "deletions"> {
  const beforeLines = textLines(before);
  const afterLines = textLines(after);
  let prefix = 0;
  while (
    prefix < beforeLines.length &&
    prefix < afterLines.length &&
    beforeLines[prefix] === afterLines[prefix]
  ) {
    prefix += 1;
  }
  let beforeEnd = beforeLines.length;
  let afterEnd = afterLines.length;
  while (
    beforeEnd > prefix &&
    afterEnd > prefix &&
    beforeLines[beforeEnd - 1] === afterLines[afterEnd - 1]
  ) {
    beforeEnd -= 1;
    afterEnd -= 1;
  }

  const oldLines = beforeLines.slice(prefix, beforeEnd);
  const newLines = afterLines.slice(prefix, afterEnd);
  const oldCount = oldLines.length;
  const newCount = newLines.length;
  if (oldCount === 0 || newCount === 0) {
    return { additions: newCount, deletions: oldCount };
  }

  // Myers' shortest-edit-path algorithm gives D = additions + deletions.
  // Local edits normally finish in a handful of passes. Bound pathological
  // full-file rewrites, then conservatively count the unmatched middle.
  const maxDistance = oldCount + newCount;
  if (maxDistance > MAX_EXACT_LINE_DIFF_LINES) {
    return { additions: newCount, deletions: oldCount };
  }
  const offset = maxDistance;
  const furthest = new Int32Array(maxDistance * 2 + 1);
  for (
    let distance = 0;
    distance <= Math.min(maxDistance, MAX_EXACT_LINE_DIFF_DISTANCE);
    distance += 1
  ) {
    for (let diagonal = -distance; diagonal <= distance; diagonal += 2) {
      const index = offset + diagonal;
      let oldIndex: number;
      if (
        diagonal === -distance ||
        (diagonal !== distance && furthest[index - 1]! < furthest[index + 1]!)
      ) {
        oldIndex = furthest[index + 1]!;
      } else {
        oldIndex = furthest[index - 1]! + 1;
      }
      let newIndex = oldIndex - diagonal;
      while (
        oldIndex < oldCount &&
        newIndex < newCount &&
        oldLines[oldIndex] === newLines[newIndex]
      ) {
        oldIndex += 1;
        newIndex += 1;
      }
      furthest[index] = oldIndex;
      if (oldIndex >= oldCount && newIndex >= newCount) {
        return {
          additions: (distance - oldCount + newCount) / 2,
          deletions: (distance + oldCount - newCount) / 2,
        };
      }
    }
  }
  return { additions: newCount, deletions: oldCount };
}

function fileMutationDetails(before: string, after: string): FileMutationDetailsV1 {
  const changes = lineChangeCounts(before, after);
  return { kind: "file_line_changes", version: 1, ...changes };
}

/**
 * Reads an existing file in chunks for write_file: always its SHA-256 and line
 * count, and its text only when it is small enough to diff. A replaced log or
 * dataset is never held whole in memory or decoded into one string.
 */
async function readWritePreimage(
  handle: fs.FileHandle,
  signal: AbortSignal | undefined,
): Promise<{ sha256: string; lines: number; text?: string }> {
  const hash = createHash("sha256");
  const chunk = Buffer.allocUnsafe(FILE_READ_CHUNK_BYTES);
  const kept: Buffer[] = [];
  let keptBytes = 0;
  let keepText = true;
  let newlines = 0;
  let lastByte: number | undefined;
  for (;;) {
    throwIfAborted(signal, "File write cancelled.");
    const { bytesRead } = await handle.read(chunk, 0, chunk.length, null);
    if (bytesRead === 0) break;
    const view = chunk.subarray(0, bytesRead);
    hash.update(view);
    for (let at = view.indexOf(0x0a); at !== -1; at = view.indexOf(0x0a, at + 1)) newlines += 1;
    lastByte = view[bytesRead - 1];
    if (keepText && keptBytes + bytesRead <= MAX_WRITE_PREIMAGE_TEXT_BYTES) {
      kept.push(Buffer.from(view));
      keptBytes += bytesRead;
    } else {
      keepText = false;
      kept.length = 0;
    }
  }
  // Same line count as textLines(): a final line without a newline still counts.
  const lines = newlines + (lastByte !== undefined && lastByte !== 0x0a ? 1 : 0);
  return {
    sha256: hash.digest("hex"),
    lines,
    ...(keepText ? { text: Buffer.concat(kept).toString("utf8") } : {}),
  };
}

/**
 * Reads at most `limit` bytes; undefined when the file is larger. The buffer
 * starts at the size the file had when it was checked and grows only if the
 * file grew since, so a small edit never allocates the whole limit.
 */
async function readAtMost(
  handle: fs.FileHandle,
  limit: number,
  expectedSize: number,
): Promise<Buffer | undefined> {
  // One spare byte shows whether the file ends where stat said it would.
  let buffer = Buffer.allocUnsafe(Math.min(limit, expectedSize) + 1);
  let length = 0;
  for (;;) {
    if (length === buffer.length) {
      // The file grew while being read; length <= limit here.
      const grown = Buffer.allocUnsafe(
        Math.min(limit + 1, length + Math.max(length, FILE_READ_CHUNK_BYTES)),
      );
      buffer.copy(grown, 0, 0, length);
      buffer = grown;
    }
    const { bytesRead } = await handle.read(buffer, length, buffer.length - length, null);
    if (bytesRead === 0) return buffer.subarray(0, length);
    length += bytesRead;
    if (length > limit) return undefined;
  }
}

function fileMutationResult(
  text: string,
  details: FileMutationDetailsV1,
): AgentToolResult<FileMutationDetailsV1> {
  return {
    content: [{ type: "text", text }],
    details,
  };
}

function throwIfAborted(signal: AbortSignal | undefined, fallback: string): void {
  if (!signal?.aborted) return;
  throw signal.reason instanceof Error ? signal.reason : new Error(fallback);
}

async function compileSafeRegex(pattern: string, signal?: AbortSignal): Promise<RE2Matcher> {
  throwIfAborted(signal, "File search cancelled.");
  re2Constructor ??= (await import("re2-wasm")).RE2;
  throwIfAborted(signal, "File search cancelled.");
  return new re2Constructor(pattern, "u");
}

function restrictedGlobToRegex(pattern: string): string {
  let source = "^";
  for (let index = 0; index < pattern.length; index += 1) {
    const character = pattern[index];
    if (character === "*") {
      let end = index;
      while (pattern[end + 1] === "*") end += 1;
      const isGlobstar = end > index;
      index = end;
      if (isGlobstar && pattern[index + 1] === "/") {
        source += "(?:[^/]+/)*";
        index += 1;
      } else {
        source += isGlobstar ? "[^\\x00]*" : "[^/]*";
      }
      continue;
    }
    if (character === "?") {
      source += "[^/]";
      continue;
    }
    source += /[\\^$.*+?()[\]{}|]/.test(character) ? `\\${character}` : character;
  }
  return `${source}$`;
}

async function compileSafeGlob(pattern: string, signal?: AbortSignal): Promise<RE2Matcher> {
  return compileSafeRegex(restrictedGlobToRegex(pattern), signal);
}

/** Resolve a user/agent-supplied path within the root, rejecting lexical escapes. */
function resolveInRoot(root: string, p: string): string {
  const resolved = path.resolve(root, p ?? ".");
  if (path.relative(root, resolved) === "") return root;
  assertPathInside(root, resolved, `Path "${p}" is outside the workspace folder.`);
  return resolved;
}

function assertRealPathInRoot(root: string, resolved: string, suppliedPath: string): string {
  assertPathInside(root, resolved, `Path "${suppliedPath}" resolves outside the workspace folder.`);
  return resolved;
}

function sameFile(left: Stats, right: Stats): boolean {
  return left.dev === right.dev && left.ino === right.ino;
}

const READ_BATCH_CONCURRENCY = 16;
const GREP_BATCH_RESERVATION_BYTES = 512_001;

async function mapWithConcurrency<T, R>(
  items: readonly T[],
  concurrency: number,
  mapper: (item: T, index: number) => Promise<R>,
): Promise<R[]> {
  if (items.length === 0) return [];
  const limit = Math.max(1, Math.min(concurrency, items.length));
  const results = new Array<R>(items.length);
  let nextIndex = 0;
  await Promise.all(
    Array.from({ length: limit }, async () => {
      while (nextIndex < items.length) {
        const index = nextIndex++;
        results[index] = await mapper(items[index]!, index);
      }
    }),
  );
  return results;
}

/**
 * Reads at most `maxBytes` bytes from an open file handle, sizing the initial
 * buffer to `Math.min(statSize, maxBytes) + 1` and growing only if the file
 * expands concurrently.
 */
async function readHandleBounded(
  handle: fs.FileHandle,
  expectedSize: number,
  maxBytes: number,
  signal: AbortSignal | undefined,
  onRead?: (bytes: number) => void,
): Promise<{ buffer: Buffer; truncated: boolean; bytesRead: number }> {
  const targetLength = maxBytes + 1;
  const initialLength = Math.min(targetLength, Math.max(0, Math.floor(expectedSize)) + 1);
  let buffer = Buffer.allocUnsafe(initialLength);
  let bytesRead = 0;
  for (;;) {
    if (bytesRead === buffer.length) {
      if (bytesRead >= targetLength) break;
      const grown = Buffer.allocUnsafe(
        Math.min(targetLength, Math.max(bytesRead * 2, bytesRead + 64 * 1024)),
      );
      buffer.copy(grown, 0, 0, bytesRead);
      buffer = grown;
    }
    throwIfAborted(signal, "File read cancelled.");
    const chunkSize = Math.min(64 * 1024, buffer.length - bytesRead);
    const result = await handle.read(buffer, bytesRead, chunkSize, bytesRead);
    onRead?.(result.bytesRead);
    if (result.bytesRead === 0) break;
    bytesRead += result.bytesRead;
  }
  return {
    buffer: buffer.subarray(0, Math.min(bytesRead, maxBytes)),
    truncated: bytesRead > maxBytes,
    bytesRead,
  };
}

function isBinarySample(buffer: Buffer): boolean {
  return buffer.subarray(0, 8_192).includes(0);
}

function compareEntryNames(left: Dirent, right: Dirent): number {
  return left.name < right.name ? -1 : left.name > right.name ? 1 : 0;
}

function retainLexicographicallySmallest(entries: Dirent[], entry: Dirent, limit: number): void {
  let low = 0;
  let high = entries.length;
  while (low < high) {
    const middle = Math.floor((low + high) / 2);
    const candidate = entries[middle];
    if (candidate && compareEntryNames(candidate, entry) <= 0) low = middle + 1;
    else high = middle;
  }
  if (low >= limit) return;
  entries.splice(low, 0, entry);
  if (entries.length > limit) entries.pop();
}

interface WorkspaceRootGuard {
  lexical: string;
  canonical: string | null;
  identity: Stats | null;
  exactIdentity: PinnedWorkspaceRootIdentity | null;
  birthtime: string | null;
  assertReadPath?: CodingToolOptions["assertReadPath"];
  testObserver?: {
    beforeDirectoryOpen?(directoryPath: string): void | Promise<void>;
    afterDirectoryOpen?(directoryPath: string): void | Promise<void>;
    beforeEntryAccess?(entryPath: string): void | Promise<void>;
    afterFileStat?(entryPath: string): void | Promise<void>;
    onFileRead?(bytes: number): void;
    onDirectoryEntry?(entryPath: string): void;
    beforeWriteCommit?(entryPath: string): void | Promise<void>;
    beforeFileWrite?(entryPath: string): void | Promise<void>;
  };
}

export interface PinnedWorkspaceRootIdentity {
  /** Decimal strings preserve the platform's full stat width. */
  readonly device: string;
  readonly inode: string;
  /** Optional canonical path and creation time from an incarnation capture. */
  readonly canonical?: string;
  readonly birthtime?: string;
}

function createParentWorkspaceRoot(
  root: string,
  testObserver?: WorkspaceRootGuard["testObserver"],
): WorkspaceRootGuard {
  return {
    lexical: path.resolve(root),
    canonical: null,
    identity: null,
    exactIdentity: null,
    birthtime: null,
    testObserver,
  };
}

function pinWorkspaceRoot(
  root: string,
  testObserver?: WorkspaceRootGuard["testObserver"],
  expectedIdentity?: PinnedWorkspaceRootIdentity,
): WorkspaceRootGuard {
  const lexical = path.resolve(root);
  const canonical = realpathSync(lexical);
  const identity = statSync(canonical);
  const exactStat = statSync(canonical, { bigint: true });
  const exactIdentity = {
    device: exactStat.dev.toString(),
    inode: exactStat.ino.toString(),
  };
  const birthtime = exactStat.birthtimeNs.toString();
  if (!identity.isDirectory()) throw new Error("The workspace root is not a directory.");
  if (expectedIdentity) {
    if (
      exactIdentity.device !== expectedIdentity.device ||
      exactIdentity.inode !== expectedIdentity.inode ||
      (expectedIdentity.canonical !== undefined && canonical !== expectedIdentity.canonical) ||
      (expectedIdentity.birthtime !== undefined && birthtime !== expectedIdentity.birthtime)
    ) {
      throw new Error("The authorized workspace root changed before this generation started.");
    }
  }
  return { lexical, canonical, identity, exactIdentity, birthtime, testObserver };
}

async function verifyWorkspaceRoot(
  workspace: WorkspaceRootGuard,
  signal?: AbortSignal,
): Promise<string> {
  throwIfAborted(signal, "Filesystem operation cancelled.");
  let canonical: string;
  let identity: BigIntStats;
  try {
    const results = await Promise.allSettled([
      fs.realpath(workspace.lexical),
      fs.stat(workspace.lexical, { bigint: true }),
    ]);
    if (results[0].status === "rejected") throw results[0].reason;
    if (results[1].status === "rejected") throw results[1].reason;
    [canonical, identity] = [results[0].value, results[1].value];
  } catch {
    throwIfAborted(signal, "Filesystem operation cancelled.");
    throw new Error("The authorized workspace root changed during this generation.");
  }
  throwIfAborted(signal, "Filesystem operation cancelled.");
  if (workspace.canonical === null || workspace.exactIdentity === null) {
    if (!identity.isDirectory()) {
      throw new Error("The workspace root is not a directory.");
    }
    return canonical;
  }
  if (
    canonical !== workspace.canonical ||
    !identity.isDirectory() ||
    identity.dev.toString() !== workspace.exactIdentity.device ||
    identity.ino.toString() !== workspace.exactIdentity.inode ||
    (workspace.birthtime !== null && identity.birthtimeNs.toString() !== workspace.birthtime)
  ) {
    throw new Error("The authorized workspace root changed during this generation.");
  }
  return workspace.canonical;
}

async function readBoundedVerifiedFile(
  workspace: WorkspaceRootGuard,
  realRoot: string,
  lexicalPath: string,
  suppliedPath: string,
  maxBytes: number,
  signal?: AbortSignal,
): Promise<{ buffer: Buffer; truncated: boolean }> {
  throwIfAborted(signal, "File read cancelled.");
  await verifyWorkspaceRoot(workspace, signal);
  const initialRealPath = await fs.realpath(lexicalPath);
  assertRealPathInRoot(realRoot, initialRealPath, suppliedPath);
  rejectProtectedCredential(realRoot, initialRealPath, suppliedPath, "file");
  const handle = await fs.open(
    lexicalPath,
    fsConstants.O_RDONLY | (fsConstants.O_NOFOLLOW ?? 0) | (fsConstants.O_NONBLOCK ?? 0),
  );
  try {
    await verifyWorkspaceRoot(workspace, signal);
    const verifiedRealPath = await fs.realpath(lexicalPath);
    assertRealPathInRoot(realRoot, verifiedRealPath, suppliedPath);
    rejectProtectedCredential(realRoot, verifiedRealPath, suppliedPath, "file");
    const [openedStat, verifiedStat] = await Promise.all([
      handle.stat(),
      fs.stat(verifiedRealPath),
    ]);
    if (!openedStat.isFile() || !verifiedStat.isFile()) {
      throw new Error(`Path "${suppliedPath}" is not a regular file.`);
    }
    if (!sameFile(openedStat, verifiedStat)) {
      throw new Error(`Path "${suppliedPath}" changed while it was being opened.`);
    }
    const { buffer: bounded, truncated } = await readHandleBounded(
      handle,
      openedStat.size,
      maxBytes,
      signal,
    );
    throwIfAborted(signal, "File read cancelled.");
    await verifyWorkspaceRoot(workspace, signal);
    if (containsPrivateKeyMaterial(bounded)) {
      throw new Error(
        "Reading credential files is disabled to keep workspace secrets out of model context.",
      );
    }
    return {
      buffer: bounded,
      truncated,
    };
  } finally {
    await handle.close();
  }
}

async function openVerifiedDirectory(
  workspace: WorkspaceRootGuard,
  directoryPath: string,
  signal?: AbortSignal,
): Promise<Dir> {
  if (workspace.canonical === null || workspace.identity === null) {
    throw new Error("Verified directory traversal requires a pinned workspace.");
  }
  throwIfAborted(signal, "Directory traversal cancelled.");
  await verifyWorkspaceRoot(workspace, signal);
  await workspace.testObserver?.beforeDirectoryOpen?.(directoryPath);
  throwIfAborted(signal, "Directory traversal cancelled.");
  const lexicalStat = await fs.lstat(directoryPath);
  const isWorkspaceRoot = path.resolve(directoryPath) === workspace.lexical;
  if (lexicalStat.isSymbolicLink() && !isWorkspaceRoot) {
    throw new Error("A directory changed to a symbolic link before it could be opened.");
  }
  const beforeRealPath = await fs.realpath(directoryPath);
  assertRealPathInRoot(workspace.canonical, beforeRealPath, directoryPath);
  const beforeStat = await fs.stat(beforeRealPath);
  if (!beforeStat.isDirectory()) {
    throw new Error("The requested path is not a directory.");
  }
  const directory = await fs.opendir(directoryPath, { bufferSize: 128 });
  try {
    await workspace.testObserver?.afterDirectoryOpen?.(directoryPath);
    await verifyWorkspaceRoot(workspace, signal);
    const afterRealPath = await fs.realpath(directoryPath);
    assertRealPathInRoot(workspace.canonical, afterRealPath, directoryPath);
    const afterStat = await fs.stat(afterRealPath);
    if (
      beforeRealPath !== afterRealPath ||
      !afterStat.isDirectory() ||
      !sameFile(beforeStat, afterStat)
    ) {
      throw new Error("A directory changed while it was being opened.");
    }
    return directory;
  } catch (error) {
    await directory.close().catch(() => undefined);
    throw error;
  }
}

/** Resolve an existing path, following symlinks only after checking its target. */
async function resolveExistingInRoot(
  workspace: WorkspaceRootGuard,
  suppliedPath: string,
  signal?: AbortSignal,
): Promise<{ root: string; full: string }> {
  const realRoot = await verifyWorkspaceRoot(workspace, signal);
  const lexical = resolveInRoot(workspace.lexical, suppliedPath);
  const realPath = await fs.realpath(lexical);
  throwIfAborted(signal, "Filesystem operation cancelled.");
  return { root: realRoot, full: assertRealPathInRoot(realRoot, realPath, suppliedPath) };
}

async function nearestExistingAncestor(fullPath: string): Promise<string> {
  let current = fullPath;
  for (;;) {
    try {
      await fs.lstat(current);
      return current;
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
      const parent = path.dirname(current);
      if (parent === current) throw error;
      current = parent;
    }
  }
}

/**
 * Select a canonical in-root target. Native descriptor traversal creates any
 * missing parents later; pathname-based mkdir here would be raceable.
 */
async function resolveWritableInRoot(
  workspace: WorkspaceRootGuard,
  suppliedPath: string,
  signal?: AbortSignal,
): Promise<string> {
  const lexical = resolveInRoot(workspace.lexical, suppliedPath);
  const realRoot = await verifyWorkspaceRoot(workspace, signal);
  const parent = path.dirname(lexical);
  const ancestor = await nearestExistingAncestor(parent);
  throwIfAborted(signal, "File write cancelled.");
  const realAncestor = await fs.realpath(ancestor);
  assertRealPathInRoot(realRoot, realAncestor, suppliedPath);

  await workspace.testObserver?.beforeWriteCommit?.(lexical);
  throwIfAborted(signal, "File write cancelled.");
  const canonicalParent = path.join(realAncestor, path.relative(ancestor, parent));
  assertRealPathInRoot(realRoot, canonicalParent, suppliedPath);

  try {
    await fs.lstat(lexical);
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") {
      return path.join(canonicalParent, path.basename(lexical));
    }
    throw error;
  }

  try {
    const realPath = await fs.realpath(lexical);
    return assertRealPathInRoot(realRoot, realPath, suppliedPath);
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") {
      throw new Error(`Path "${suppliedPath}" is a dangling symbolic link.`);
    }
    throw error;
  }
}

function truncate(text: string, max: number): string {
  if (text.length <= max) return text;
  const marker = "\n… [truncated]";
  return `${text.slice(0, Math.max(0, max - marker.length))}${marker}`;
}

function formatBoundedSearchResult(
  lines: readonly string[],
  emptyText: string,
  warnings: readonly string[],
): string {
  const body = lines.length ? lines.join("\n") : emptyText;
  if (warnings.length === 0) return truncate(body, MAX_OUTPUT_CHARS);
  const suffix = `\n${warnings.join("\n")}`;
  if (body.length + suffix.length <= MAX_OUTPUT_CHARS) return `${body}${suffix}`;
  const marker = "\n… [output truncated]";
  const bodyLimit = Math.max(0, MAX_OUTPUT_CHARS - suffix.length - marker.length);
  return `${body.slice(0, bodyLimit)}${marker}${suffix}`;
}

function containsPrivateKeyMaterial(buffer: Buffer): boolean {
  // Keep this check limited to unambiguous key encodings; ordinary source and
  // documentation may contain credential-shaped prose that must remain readable.
  const sample = buffer.toString("utf8");
  return (
    /-----BEGIN (?:[A-Z0-9]+ )*PRIVATE KEY-----/u.test(sample) ||
    /"private_key"\s*:\s*"-----BEGIN/u.test(sample) ||
    /-----BEGIN PGP PRIVATE KEY BLOCK-----/u.test(sample) ||
    /^PuTTY-User-Key-File-[123]:/mu.test(sample) ||
    /---- BEGIN SSH2 (?:ENCRYPTED )?PRIVATE KEY ----/u.test(sample)
  );
}

function rejectProtectedCredential(
  root: string,
  fullPath: string,
  suppliedPath: string,
  finalKind: ProtectedPathFinalKind = "unknown",
): void {
  if (
    isProtectedCredentialPath(suppliedPath, finalKind) ||
    isProtectedCredentialPath(path.relative(root, fullPath), finalKind)
  ) {
    throw new Error(
      "Reading credential files is disabled to keep workspace secrets out of model context.",
    );
  }
}

function rejectEnvironmentSecret(root: string, fullPath: string): void {
  if (isEnvironmentSecretPath(path.relative(root, fullPath))) {
    throw new Error(
      "Reading .env files is disabled to keep workspace secrets out of model context.",
    );
  }
}

/** Build approval disclosure; image prompts must remain complete before provider dispatch. */
export function summarizeToolCall(toolName: string, args: unknown): string {
  const a = (args ?? {}) as Record<string, unknown>;
  switch (toolName) {
    case "write_file":
      return `Create or replace file: ${String(a.path ?? "?")}`;
    case "edit_file":
      return `Edit file: ${String(a.path ?? "?")}`;
    case "run_command":
      return `Run command: ${String(a.command ?? "?")}`;
    case "background_job":
      return `Run in the background: ${String(a.command ?? "?")}`;
    case "generate_image":
      return `Send an image prompt to ${String(a.provider ?? "?")}/${String(a.model ?? "?")}${isImageAspectRatio(a.aspectRatio) ? ` at ${a.aspectRatio}` : ""} (may incur charges).${
        typeof a.savePath === "string"
          ? ` ${describeImageSave(a.savePath)}${a.placeOnCanvas === true ? " Put the saved image on the design canvas." : ""}`
          : ""
      } Complete prompt (JSON-quoted): ${JSON.stringify(String(a.prompt ?? "?"))}`;
    case "classify":
      return `Send structured data and questions to ${String(a.provider ?? "?")}/${String(a.model ?? "?")} for classification (may incur charges)`;
    case "share_image":
      return `Share image in chat: ${String(a.path ?? "?")}`;
    default:
      return toolName;
  }
}

function makeSubagentReadFile(workspace: WorkspaceRootGuard): AgentTool {
  return {
    name: "read_file",
    label: "Read File",
    description:
      "Read a UTF-8 text file from the workspace folder. Paths are relative to the folder root.",
    parameters: Type.Object({
      path: Type.String({ description: "File path relative to the workspace folder." }),
    }),
    execute: async (_id, params, signal): Promise<AgentToolResult<null>> => {
      const { path: p } = params as { path: string };
      const lexical = resolveInRoot(workspace.lexical, p);
      const realRoot = await verifyWorkspaceRoot(workspace, signal);
      rejectProtectedCredential(realRoot, lexical, p, "file");
      const { buffer, truncated } = await readBoundedVerifiedFile(
        workspace,
        realRoot,
        lexical,
        p,
        MAX_READ_BYTES,
        signal,
      );
      const text = buffer.toString("utf-8");
      return textResult(truncated ? `${text}\n… [truncated]` : text || "[empty file]");
    },
  };
}

/** Parent policy deliberately permits metadata/credential names other than .env. */
async function readParentFile(
  workspace: WorkspaceRootGuard,
  root: string,
  full: string,
  maxBytes: number,
  signal?: AbortSignal,
  onRead?: (bytes: number) => void,
): Promise<{ buffer: Buffer; truncated: boolean; bytesRead: number }> {
  throwIfAborted(signal, "File read cancelled.");
  await workspace.testObserver?.beforeEntryAccess?.(full);
  await verifyWorkspaceRoot(workspace, signal);
  const canonical = assertRealPathInRoot(root, await fs.realpath(full), full);
  throwIfAborted(signal, "File read cancelled.");
  await workspace.assertReadPath?.(canonical);
  rejectEnvironmentSecret(root, canonical);
  const handle = await fs.open(
    canonical,
    fsConstants.O_RDONLY | (fsConstants.O_NOFOLLOW ?? 0) | (fsConstants.O_NONBLOCK ?? 0),
  );
  try {
    throwIfAborted(signal, "File read cancelled.");
    const stat = await handle.stat();
    throwIfAborted(signal, "File read cancelled.");
    if (!stat.isFile()) throw new Error("The requested path is not a regular file.");
    const verified = assertRealPathInRoot(root, await fs.realpath(full), full);
    throwIfAborted(signal, "File read cancelled.");
    await workspace.assertReadPath?.(verified);
    rejectEnvironmentSecret(root, verified);
    if (!sameFile(stat, await fs.stat(verified))) throw new Error("File changed while opening.");
    throwIfAborted(signal, "File read cancelled.");
    await workspace.testObserver?.afterFileStat?.(full);
    const readResult = await readHandleBounded(handle, stat.size, maxBytes, signal, (bytes) => {
      onRead?.(bytes);
      workspace.testObserver?.onFileRead?.(bytes);
    });
    await verifyWorkspaceRoot(workspace, signal);
    return readResult;
  } finally {
    await closeForegroundResource(handle);
  }
}

interface ParentScanBudget {
  entries: number;
  bytes: number;
  deadline: number;
  stopped: boolean;
  warnings: Set<string>;
}

function parentScanBudget(): ParentScanBudget {
  return {
    entries: 0,
    bytes: 0,
    deadline: Date.now() + MAX_GREP_DURATION_MS,
    stopped: false,
    warnings: new Set(),
  };
}

function parentScanStopped(budget: ParentScanBudget, signal?: AbortSignal): boolean {
  throwIfAborted(signal, "File search cancelled.");
  if (Date.now() >= budget.deadline) {
    budget.stopped = true;
    budget.warnings.add(`… [search stopped after ${MAX_GREP_DURATION_MS} ms]`);
  }
  return budget.stopped;
}

/** opendir bounds enumeration even when a directory has no matching entries. */
async function parentDirectoryEntries(
  workspace: WorkspaceRootGuard,
  full: string,
  budget: ParentScanBudget,
  signal?: AbortSignal,
): Promise<Dirent[]> {
  if (parentScanStopped(budget, signal)) return [];
  const root = await verifyWorkspaceRoot(workspace, signal);
  await workspace.testObserver?.beforeDirectoryOpen?.(full);
  throwIfAborted(signal, "Directory traversal cancelled.");
  const canonical = assertRealPathInRoot(root, await fs.realpath(full), full);
  throwIfAborted(signal, "Directory traversal cancelled.");
  await workspace.assertReadPath?.(canonical);
  const before = await fs.stat(canonical);
  throwIfAborted(signal, "Directory traversal cancelled.");
  const remainingBudget = Math.max(0, MAX_GLOB_ENTRIES - budget.entries);
  const directory = await fs.opendir(canonical, {
    bufferSize: Math.min(128, Math.max(16, remainingBudget + 1)),
  });
  try {
    throwIfAborted(signal, "Directory traversal cancelled.");
    await workspace.testObserver?.afterDirectoryOpen?.(full);
    await verifyWorkspaceRoot(workspace, signal);
    const after = assertRealPathInRoot(root, await fs.realpath(full), full);
    throwIfAborted(signal, "Directory traversal cancelled.");
    await workspace.assertReadPath?.(after);
    if (canonical !== after || !sameFile(before, await fs.stat(after)))
      throw new Error("Directory changed while opening.");
    const entries: Dirent[] = [];
    while (!parentScanStopped(budget, signal)) {
      // No lookahead beyond the work budget: reaching it is conservatively incomplete.
      if (budget.entries >= MAX_GLOB_ENTRIES) {
        budget.stopped = true;
        budget.warnings.add(`… [scan stopped after ${MAX_GLOB_ENTRIES} entries]`);
        break;
      }
      const entry = await directory.read();
      if (!entry) break;
      budget.entries++;
      workspace.testObserver?.onDirectoryEntry?.(path.join(full, entry.name));
      throwIfAborted(signal, "Directory traversal cancelled.");
      entries.push(entry);
    }
    // Omit an over-budget directory instead of allowing filesystem enumeration
    // order to select the returned subset. Earlier complete directories survive.
    if (budget.stopped) return [];
    let admitted = entries;
    if (workspace.assertReadPath && entries.length > 0) {
      const assertReadPath = workspace.assertReadPath;
      const checked = await mapWithConcurrency(entries, READ_BATCH_CONCURRENCY, async (entry) => {
        try {
          throwIfAborted(signal, "Directory traversal cancelled.");
          const entryPath = assertRealPathInRoot(
            root,
            await fs.realpath(path.join(full, entry.name)),
            entry.name,
          );
          await assertReadPath(entryPath);
          return entry;
        } catch {
          throwIfAborted(signal, "Directory traversal cancelled.");
          return undefined;
        }
      });
      admitted = checked.filter((entry): entry is Dirent => entry !== undefined);
    }
    return admitted.sort(compareEntryNames);
  } finally {
    await closeForegroundResource(directory);
  }
}

function validateParentPattern(pattern: string): void {
  if (typeof pattern !== "string" || pattern.length > MAX_SEARCH_PATTERN_CHARS) {
    throw new Error(`Search pattern must be at most ${MAX_SEARCH_PATTERN_CHARS} characters.`);
  }
}

function formatBoundedFileRead(
  text: string,
  rawTruncated: boolean,
  offset?: number,
  limit?: number,
): string {
  if (!text) return "[empty file]";
  const endedWithNewline = text.endsWith("\n");
  const lines = text.split("\n");
  if (lines.length > 1 && lines[lines.length - 1] === "") lines.pop();
  // When rawTruncated cut the byte stream mid-line after at least one complete line,
  // drop the incomplete trailing line so pagination resumes cleanly at its start.
  const hadPartialTrailingLine = rawTruncated && !endedWithNewline && lines.length > 1;
  if (hadPartialTrailingLine) lines.pop();
  const totalLines = lines.length;
  const startLine = offset !== undefined ? Math.max(1, Math.floor(offset)) : 1;
  const maxLines = limit !== undefined ? Math.max(1, Math.floor(limit)) : DEFAULT_READ_LINE_LIMIT;
  if (
    offset === undefined &&
    limit === undefined &&
    !rawTruncated &&
    totalLines <= DEFAULT_READ_LINE_LIMIT &&
    Buffer.byteLength(text, "utf8") <= MAX_READ_OUTPUT_BYTES
  ) {
    return text;
  }
  const startIndex = startLine - 1;
  if (startIndex >= totalLines) {
    if (rawTruncated) {
      return `[offset ${startLine} is past read_file's ${MAX_PARENT_READ_BYTES} byte read limit (first ${totalLines} lines loaded); use run_command to inspect further into this file]`;
    }
    return `[offset ${startLine} is past end of file (${totalLines} lines)]`;
  }
  const outLines: string[] = [];
  let bytes = 0;
  let byteCapped = false;
  let singleLineTruncated = false;
  const maxEnd = Math.min(totalLines, startIndex + maxLines);
  for (let i = startIndex; i < maxEnd; i++) {
    const line = lines[i]!;
    const lineBytes = Buffer.byteLength(line, "utf8") + (outLines.length > 0 ? 1 : 0);
    if (outLines.length === 0 && lineBytes > MAX_READ_OUTPUT_BYTES) {
      // Truncate an oversized single line cleanly on a UTF-8 codepoint boundary (no U+FFFD).
      const lineDecoder = new StringDecoder("utf8");
      const sliced = lineDecoder.write(
        Buffer.from(line, "utf8").subarray(0, MAX_READ_OUTPUT_BYTES),
      );
      outLines.push(sliced);
      byteCapped = true;
      singleLineTruncated = true;
      break;
    }
    if (bytes + lineBytes > MAX_READ_OUTPUT_BYTES) {
      byteCapped = true;
      break;
    }
    outLines.push(line);
    bytes += lineBytes;
  }
  // If rawTruncated stopped mid-line inside the only line read, that line was byte-truncated.
  if (rawTruncated && !endedWithNewline && !hadPartialTrailingLine && totalLines === 1) {
    singleLineTruncated = true;
    byteCapped = true;
  }
  const endLine = startIndex + outLines.length;
  const remaining = totalLines - endLine;
  const body = outLines.join("\n");
  if (singleLineTruncated) {
    const more =
      remaining > 0
        ? `; ${remaining}${rawTruncated ? "+" : ""} more lines — call read_file with offset=${endLine + 1} to continue`
        : "";
    return `${body}\n… [line ${startLine} truncated at ${MAX_READ_OUTPUT_BYTES} bytes${more}]`;
  }
  if (remaining > 0 || rawTruncated || byteCapped) {
    const more = remaining > 0 ? `${remaining}${rawTruncated ? "+" : ""} more lines` : "more lines";
    return `${body}\n… [showing lines ${startLine}-${endLine} of ${totalLines}${rawTruncated ? "+" : ""}; ${more} — call read_file with offset=${endLine + 1} to continue]`;
  }
  return body;
}

function makeParentReadFile(workspace: WorkspaceRootGuard): AgentTool {
  return {
    name: "read_file",
    label: "Read File",
    description: "Read a file (optional offset/limit) or list a directory.",
    parameters: Type.Object({
      path: Type.String(),
      offset: Type.Optional(Type.Integer({ minimum: 1, description: "1-based start line." })),
      limit: Type.Optional(Type.Integer({ minimum: 1, description: "Max lines (default 2000)." })),
    }),
    execute: async (_id, params, signal): Promise<AgentToolResult<null>> => {
      const {
        path: p,
        offset,
        limit,
      } = params as { path: string; offset?: number; limit?: number };
      const { root: realRoot, full } = await resolveExistingInRoot(workspace, p, signal);
      await workspace.assertReadPath?.(full);
      rejectEnvironmentSecret(realRoot, full);
      const entryStat = await fs.stat(full);
      if (entryStat.isDirectory()) {
        const budget = parentScanBudget();
        const entries = await parentDirectoryEntries(workspace, full, budget, signal);
        const truncated = entries.length > MAX_READ_DIR_ENTRIES;
        entries.sort(compareEntryNames);
        entries.length = Math.min(entries.length, MAX_READ_DIR_ENTRIES);
        const lines = entries.map((entry) => `${entry.name}${entry.isDirectory() ? "/" : ""}`);
        if (truncated) budget.warnings.add(`… [truncated at ${MAX_READ_DIR_ENTRIES} entries]`);
        await verifyWorkspaceRoot(workspace, signal);
        return textResult(
          formatBoundedSearchResult(
            lines,
            budget.stopped ? "[no entries returned]" : "[empty directory]",
            [...budget.warnings],
          ),
        );
      }
      const readByteBudget =
        offset !== undefined && Math.floor(offset) > 1
          ? MAX_PARENT_READ_BYTES
          : MAX_READ_OUTPUT_BYTES;
      const { buffer, truncated } = await readParentFile(
        workspace,
        realRoot,
        full,
        readByteBudget,
        signal,
      );
      const decoder = new StringDecoder("utf8");
      const text = decoder.write(buffer) + (truncated ? "" : decoder.end());
      return textResult(formatBoundedFileRead(text, truncated, offset, limit));
    },
  };
}

async function commitPinnedWrite(input: {
  binary?: string;
  root: string;
  rootIdentity: PinnedWorkspaceRootIdentity;
  relativePath: string;
  before?: { identity: PinnedWorkspaceRootIdentity; sha256: string };
  updated: Buffer;
}): Promise<void> {
  if (input.updated.length > MAX_PARENT_EDIT_BYTES) {
    throw new Error("The written file exceeds the safe write limit.");
  }
  const args = [
    "write-file",
    input.root,
    input.rootIdentity.device,
    input.rootIdentity.inode,
    input.relativePath,
    ...(input.before
      ? ["existing", input.before.identity.device, input.before.identity.inode, input.before.sha256]
      : ["new"]),
    String(input.updated.length),
  ];
  await new Promise<void>((resolve, reject) => {
    const child = execFile(
      input.binary ?? resolveSubagentFileMutatorBinary(),
      args,
      {
        encoding: "utf8",
        maxBuffer: 1024,
        timeout: 120_000,
      },
      (error, stdout, stderr) => {
        if (error || stdout !== "written\n") {
          reject(
            new Error(
              stderr.trim() === "conflict"
                ? "The workspace file changed before the write could be committed."
                : "The workspace write could not be completed safely; the target file may be incomplete.",
            ),
          );
        } else {
          resolve();
        }
      },
    );
    child.stdin?.on("error", () => undefined);
    child.stdin?.end(input.updated);
  });
}

/**
 * The file a write would replace, read without following a final symlink:
 * its preimage for the native writer's conflict check, or undefined when
 * nothing is there yet. Refuses hard-linked, non-regular or oversized files.
 */
async function readReplacedFile(
  full: string,
  suppliedPath: string,
  signal: AbortSignal | undefined,
): Promise<
  | {
      source: { sha256: string; lines: number; text?: string };
      preimage: { identity: PinnedWorkspaceRootIdentity; sha256: string };
    }
  | undefined
> {
  let handle: fs.FileHandle;
  try {
    handle = await fs.open(
      full,
      fsConstants.O_RDONLY | (fsConstants.O_NOFOLLOW ?? 0) | (fsConstants.O_NONBLOCK ?? 0),
    );
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return undefined;
    throw error;
  }
  try {
    const stat = await handle.stat({ bigint: true });
    if (!stat.isFile() || stat.nlink !== 1n) {
      throw new Error(`Path "${suppliedPath}" is not an exclusively linked regular file.`);
    }
    // The native writer refuses to replace anything larger; say why up front.
    if (stat.size > BigInt(MAX_PARENT_EDIT_BYTES)) {
      throw new Error(
        `${suppliedPath} is larger than write_file's ${MAX_PARENT_EDIT_BYTES / 1024 / 1024} MiB limit for replacing a file; remove or truncate it with run_command first.`,
      );
    }
    const source = await readWritePreimage(handle, signal);
    return {
      source,
      preimage: {
        identity: { device: stat.dev.toString(), inode: stat.ino.toString() },
        sha256: source.sha256,
      },
    };
  } finally {
    await handle.close();
  }
}

/**
 * Writes bytes (a generated image) to a path in the workspace with
 * write_file's protections: the path stays inside the folder, symlinks out of
 * it and dangling links are refused, Aiden's protected config paths are never
 * written, and an existing file is replaced only if it is an exclusively
 * linked regular file nobody changed meanwhile, and never with `replace: false`
 * (that refusal carries the code "EEXIST").
 * Stricter than write_file, since the approval names a picture's path: the
 * named file must not itself be a link (one to src/app.ts would turn source
 * into image bytes), and the folder it really lands in, after following any
 * linked folder, must not be or sit inside a hidden folder such as `.git`.
 * Returns the path relative to the folder, with forward slashes.
 */
export async function writeWorkspaceBinaryFile(
  root: string,
  suppliedPath: string,
  bytes: Buffer,
  options: { signal?: AbortSignal; fileMutatorBinary?: string; replace?: boolean } = {},
): Promise<string> {
  const { signal } = options;
  const workspace = pinWorkspaceRoot(root);
  const full = await resolveWritableInRoot(workspace, suppliedPath, signal);
  assertAgentMayWriteConfigPath(suppliedPath, full);
  // The named file itself is never followed. The native writer gets the real
  // path and refuses a link that appears there later.
  if (await isSymbolicLink(resolveInRoot(workspace.lexical, suppliedPath))) {
    throw new Error(
      `${suppliedPath} is a link, and a generated image is only written to a real file, never through a link.`,
    );
  }
  const existing = await readReplacedFile(full, suppliedPath, signal);
  // A create-only write never replaces a file; the native writer's "new" mode
  // also refuses one that appears after this check.
  if (existing && options.replace === false) {
    throw Object.assign(
      new Error(
        `${suppliedPath} already exists, and only the file the approval named may be replaced.`,
      ),
      { code: "EEXIST" },
    );
  }
  throwIfAborted(signal, "File write cancelled.");
  const realRoot = await verifyWorkspaceRoot(workspace, signal);
  const relativePath = path.relative(realRoot, full).split(path.sep).join("/");
  // A linked folder can lead into .git or .ssh even when the named path has no hidden folder.
  if (
    relativePath
      .split("/")
      .slice(0, -1)
      .some((segment) => segment.startsWith("."))
  ) {
    throw new Error(
      `${suppliedPath} leads into a hidden folder (one whose name starts with a dot), where a generated image is never written.`,
    );
  }
  await commitPinnedWrite({
    ...(options.fileMutatorBinary ? { binary: options.fileMutatorBinary } : {}),
    root: realRoot,
    rootIdentity: workspace.exactIdentity!,
    relativePath,
    ...(existing ? { before: existing.preimage } : {}),
    updated: bytes,
  });
  return relativePath;
}

/**
 * The target for a write that never follows a link: every component that
 * exists, from the root to the target, is checked with `lstat` and any
 * symbolic link refuses the write. The unresolved path goes to the native
 * writer, which creates folders and commits with `O_NOFOLLOW` at each step,
 * so a link swapped in after this check is refused there too.
 */
async function resolveWritableNoFollow(
  workspace: WorkspaceRootGuard,
  suppliedPath: string,
  signal?: AbortSignal,
): Promise<{ full: string; relativePath: string }> {
  const lexical = resolveInRoot(workspace.lexical, suppliedPath);
  const realRoot = await verifyWorkspaceRoot(workspace, signal);
  const segments = path.relative(workspace.lexical, lexical).split(path.sep).filter(Boolean);
  if (segments.length === 0)
    throw new Error(`Path "${suppliedPath}" is the workspace folder itself.`);
  let current = realRoot;
  for (const [index, segment] of segments.entries()) {
    current = path.join(current, segment);
    let info: Stats;
    try {
      info = await fs.lstat(current);
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") break;
      throw error;
    }
    if (info.isSymbolicLink())
      throw new Error(
        `Path "${suppliedPath}" goes through a link, and this file is only written to a real path.`,
      );
    if (index < segments.length - 1 && !info.isDirectory())
      throw new Error(`Path "${suppliedPath}" goes through a file that isn't a folder.`);
  }
  await workspace.testObserver?.beforeWriteCommit?.(lexical);
  throwIfAborted(signal, "File write cancelled.");
  return { full: path.join(realRoot, ...segments), relativePath: segments.join("/") };
}

/**
 * Writes Aiden's own text file into the workspace with write_file's
 * protections (pinned root, confined path, protected config paths, the native
 * writer's conflict check). `expectedSha256` is the content hash the file
 * must still have, or `null` when it must not exist yet. With
 * `followLinks: false` no link anywhere on the path is followed, even one
 * that stays inside the folder.
 */
export async function writeConfinedWorkspaceText(
  root: string,
  relativePath: string,
  text: string,
  options: {
    expectedSha256?: string | null;
    followLinks?: boolean;
    signal?: AbortSignal;
    fileMutatorBinary?: string;
    testObserver?: Pick<NonNullable<WorkspaceRootGuard["testObserver"]>, "beforeWriteCommit">;
  } = {},
): Promise<void> {
  const { signal } = options;
  const workspace = pinWorkspaceRoot(root, options.testObserver);
  let full: string;
  let committedPath: string | undefined;
  if (options.followLinks === false) {
    ({ full, relativePath: committedPath } = await resolveWritableNoFollow(
      workspace,
      relativePath,
      signal,
    ));
  } else {
    full = await resolveWritableInRoot(workspace, relativePath, signal);
  }
  assertAgentMayWriteConfigPath(relativePath, full);
  const existing = await readReplacedFile(full, relativePath, signal);
  if (options.expectedSha256 === null && existing) {
    throw new Error(`${relativePath} already exists, so it was not replaced.`);
  }
  if (
    typeof options.expectedSha256 === "string" &&
    existing?.preimage.sha256 !== options.expectedSha256
  ) {
    throw new Error(`${relativePath} changed since it was read, so it was not replaced.`);
  }
  throwIfAborted(signal, "File write cancelled.");
  const realRoot = await verifyWorkspaceRoot(workspace, signal);
  await commitPinnedWrite({
    ...(options.fileMutatorBinary ? { binary: options.fileMutatorBinary } : {}),
    root: realRoot,
    rootIdentity: workspace.exactIdentity!,
    relativePath: committedPath ?? path.relative(realRoot, full).split(path.sep).join("/"),
    ...(existing ? { before: existing.preimage } : {}),
    updated: Buffer.from(text, "utf8"),
  });
}

async function isSymbolicLink(fullPath: string): Promise<boolean> {
  try {
    return (await fs.lstat(fullPath)).isSymbolicLink();
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return false;
    throw error;
  }
}

function makeWriteFile(workspace: WorkspaceRootGuard, binary?: string): AgentTool {
  return {
    name: "write_file",
    label: "Write File",
    description: "Create or overwrite a file (creates parent dirs).",
    parameters: Type.Object({
      path: Type.String(),
      content: Type.String(),
    }),
    execute: async (_id, params, signal): Promise<AgentToolResult<FileMutationDetailsV1>> => {
      const activeWorkspace =
        workspace.exactIdentity === null
          ? pinWorkspaceRoot(workspace.lexical, workspace.testObserver)
          : workspace;
      const { path: p, content } = params as { path: string; content: string };
      const full = await resolveWritableInRoot(activeWorkspace, p, signal);
      assertAgentMayWriteConfigPath(p, full);
      return withCanonicalFileMutationQueue(full, signal, async () => {
        const existing = await readReplacedFile(full, p, signal);
        const before: { text?: string; lines: number } = existing?.source ?? { text: "", lines: 0 };
        const preimage = existing?.preimage;
        throwIfAborted(signal, "File write cancelled.");
        const details: FileMutationDetailsV1 =
          before.text === undefined
            ? // Too large to diff: count the replacement as whole-file.
              {
                kind: "file_line_changes",
                version: 1,
                additions: textLines(content).length,
                deletions: before.lines,
              }
            : fileMutationDetails(before.text, content);
        throwIfAborted(signal, "File write cancelled.");
        const root = await verifyWorkspaceRoot(activeWorkspace, signal);
        const relativePath = path.relative(root, full).split(path.sep).join("/");
        const updated = Buffer.from(content, "utf8");
        details.producedFile = parseProducedFile(
          { relativePath, operation: "written", bytes: updated.length },
          "write_file",
        );
        await activeWorkspace.testObserver?.beforeFileWrite?.(full);
        throwIfAborted(signal, "File write cancelled.");
        await commitPinnedWrite({
          binary,
          root,
          rootIdentity: activeWorkspace.exactIdentity!,
          relativePath,
          before: preimage,
          updated,
        });
        return fileMutationResult(`Wrote ${content.length} chars to ${p}.`, details);
      });
    },
  };
}

async function commitPinnedEdit(input: {
  binary?: string;
  root: string;
  rootIdentity: PinnedWorkspaceRootIdentity;
  relativePath: string;
  fileIdentity: PinnedWorkspaceRootIdentity;
  originalSha256: string;
  updated: Buffer;
}): Promise<void> {
  if (input.updated.length > MAX_PARENT_EDIT_BYTES) {
    throw new Error("The edited file exceeds the safe write limit.");
  }
  const args = [
    "edit-file",
    input.root,
    input.rootIdentity.device,
    input.rootIdentity.inode,
    input.relativePath,
    input.fileIdentity.device,
    input.fileIdentity.inode,
    input.originalSha256,
    String(input.updated.length),
  ];
  await new Promise<void>((resolve, reject) => {
    const child = execFile(
      input.binary ?? resolveSubagentFileMutatorBinary(),
      args,
      {
        encoding: "utf8",
        maxBuffer: 1024,
        timeout: 120_000,
      },
      (error, stdout, stderr) => {
        if (error || stdout !== "edited\n") {
          reject(
            new Error(
              stderr.trim() === "conflict"
                ? "The workspace file changed before the edit could be committed."
                : "The workspace edit could not be completed safely.",
            ),
          );
        } else {
          resolve();
        }
      },
    );
    // The callback owns child errors, including an early native rejection.
    child.stdin?.on("error", () => undefined);
    child.stdin?.end(input.updated);
  });
}

function makeEditFile(workspace: WorkspaceRootGuard, binary?: string): AgentTool {
  return {
    name: "edit_file",
    label: "Edit File",
    description: "Edit an existing file. Use old_string/new_string or batch edits[].",
    parameters: Type.Object({
      path: Type.String(),
      old_string: Type.Optional(Type.String()),
      new_string: Type.Optional(Type.String()),
      replace_all: Type.Optional(Type.Boolean()),
      edits: Type.Optional(
        Type.Array(
          Type.Object({
            old_string: Type.String(),
            new_string: Type.String(),
            replace_all: Type.Optional(Type.Boolean()),
          }),
          { description: "Batch multiple edits." },
        ),
      ),
    }),
    execute: async (_id, params, signal): Promise<AgentToolResult<FileMutationDetailsV1>> => {
      const { path: p } = params as { path: string };
      const hunks = normalizeEditHunks(params);
      const { root, full } = await resolveExistingInRoot(workspace, p, signal);
      assertAgentMayWriteConfigPath(p, full);
      return withCanonicalFileMutationQueue(full, signal, async () => {
        const handle = await fs.open(
          full,
          fsConstants.O_RDONLY | (fsConstants.O_NOFOLLOW ?? 0) | (fsConstants.O_NONBLOCK ?? 0),
        );
        let source: Buffer;
        let fileIdentity: PinnedWorkspaceRootIdentity;
        try {
          const stat = await handle.stat({ bigint: true });
          if (!stat.isFile() || stat.nlink !== 1n) {
            throw new Error(`Path "${p}" is not an exclusively linked regular file.`);
          }
          await workspace.testObserver?.afterFileStat?.(full);
          const bounded =
            stat.size > BigInt(MAX_EDIT_SOURCE_BYTES)
              ? undefined
              : await readAtMost(handle, MAX_EDIT_SOURCE_BYTES, Number(stat.size));
          if (!bounded) {
            throw new Error(
              `${p} is larger than edit_file's ${MAX_EDIT_SOURCE_BYTES / 1024 / 1024} MiB limit; use write_file or run_command for files this large.`,
            );
          }
          source = bounded;
          fileIdentity = { device: stat.dev.toString(), inode: stat.ino.toString() };
        } finally {
          await handle.close();
        }
        const original = source.toString("utf8");
        // Decoding is lossy for invalid sequences; never rewrite bytes we cannot round-trip.
        if (!Buffer.from(original, "utf8").equals(source)) {
          throw new Error(
            `edit_file only edits valid UTF-8 text files; ${p} contains bytes that are not UTF-8.`,
          );
        }
        throwIfAborted(signal, "File edit cancelled.");
        const { updated } = applyEditHunks(original, hunks, p);
        if (updated === original) {
          throw new Error(
            `No changes made to ${p}; old_string and new_string produced identical content.`,
          );
        }
        await workspace.testObserver?.beforeWriteCommit?.(full);
        throwIfAborted(signal, "File edit cancelled.");
        const details = fileMutationDetails(original, updated);
        throwIfAborted(signal, "File edit cancelled.");
        const relativePath = path.relative(root, full).split(path.sep).join("/");
        const updatedBytes = Buffer.from(updated, "utf8");
        details.producedFile = parseProducedFile(
          { relativePath, operation: "edited", bytes: updatedBytes.length },
          "edit_file",
        );
        const rootStat =
          workspace.exactIdentity === null ? await fs.stat(root, { bigint: true }) : null;
        await commitPinnedEdit({
          binary,
          root,
          rootIdentity: workspace.exactIdentity ?? {
            device: rootStat!.dev.toString(),
            inode: rootStat!.ino.toString(),
          },
          relativePath,
          fileIdentity,
          originalSha256: createHash("sha256").update(source).digest("hex"),
          updated: updatedBytes,
        });
        const diff = compactEditDiffSnippet(original, updated);
        return fileMutationResult(diff ? `Edited ${p}.\n${diff}` : `Edited ${p}.`, details);
      });
    },
  };
}

function makeSubagentListDir(workspace: WorkspaceRootGuard): AgentTool {
  return {
    name: "list_dir",
    label: "List Directory",
    description: "List the entries of a directory in the workspace folder.",
    parameters: Type.Object({
      path: Type.Optional(
        Type.String({ description: "Directory relative to the workspace folder (default root)." }),
      ),
    }),
    execute: async (_id, params, signal): Promise<AgentToolResult<null>> => {
      const { path: p } = params as { path?: string };
      const { root: realRoot, full } = await resolveExistingInRoot(workspace, p ?? ".", signal);
      rejectProtectedCredential(realRoot, full, p ?? ".", "directory");
      const entries: Dirent[] = [];
      let truncated = false;
      let scanTruncated = false;
      let skippedInputs = false;
      const directory = await openVerifiedDirectory(workspace, full, signal);
      try {
        let scanned = 0;
        for await (const entry of directory) {
          throwIfAborted(signal, "Directory listing cancelled.");
          scanned += 1;
          if (scanned > MAX_LIST_SCAN_ENTRIES) {
            scanTruncated = true;
            break;
          }
          if (scanned > MAX_LIST_ENTRIES) truncated = true;
          retainLexicographicallySmallest(entries, entry, MAX_LIST_ENTRIES);
        }
      } catch (error) {
        throwIfAborted(signal, "Directory listing cancelled.");
        throw error;
      }
      throwIfAborted(signal, "Directory listing cancelled.");
      const itemResults = await mapWithConcurrency(
        entries,
        READ_BATCH_CONCURRENCY,
        async (entry) => {
          throwIfAborted(signal, "Directory listing cancelled.");
          const suppliedEntryPath = path.join(p ?? ".", entry.name);
          const entryKind: ProtectedPathFinalKind = entry.isDirectory()
            ? "directory"
            : entry.isFile()
              ? "file"
              : "unknown";
          if (isProtectedCredentialPath(suppliedEntryPath, entryKind)) {
            return { skipped: true as const };
          }
          if (entry.isSymbolicLink()) {
            return { skipped: true as const };
          }
          const entryPath = path.join(full, entry.name);
          try {
            await verifyWorkspaceRoot(workspace, signal);
            const firstRealPath = await fs.realpath(entryPath);
            assertRealPathInRoot(realRoot, firstRealPath, suppliedEntryPath);
            const firstStat = await fs.stat(firstRealPath);
            const firstKind: ProtectedPathFinalKind = firstStat.isDirectory()
              ? "directory"
              : firstStat.isFile()
                ? "file"
                : "unknown";
            rejectProtectedCredential(realRoot, firstRealPath, suppliedEntryPath, firstKind);
            const secondRealPath = await fs.realpath(entryPath);
            assertRealPathInRoot(realRoot, secondRealPath, suppliedEntryPath);
            const secondStat = await fs.stat(secondRealPath);
            const secondKind: ProtectedPathFinalKind = secondStat.isDirectory()
              ? "directory"
              : secondStat.isFile()
                ? "file"
                : "unknown";
            rejectProtectedCredential(realRoot, secondRealPath, suppliedEntryPath, secondKind);
            await verifyWorkspaceRoot(workspace, signal);
            if (firstRealPath !== secondRealPath || !sameFile(firstStat, secondStat)) {
              return { skipped: true as const };
            }
            if (!secondStat.isDirectory() && !secondStat.isFile()) {
              return { skipped: true as const };
            }
            return {
              skipped: false as const,
              line: `${secondStat.isDirectory() ? "dir " : "file"}  ${entry.name}`,
            };
          } catch {
            throwIfAborted(signal, "Directory listing cancelled.");
            await verifyWorkspaceRoot(workspace, signal);
            return { skipped: true as const };
          }
        },
      );
      const lines: string[] = [];
      for (const item of itemResults) {
        if (item.skipped) skippedInputs = true;
        else lines.push(item.line);
      }
      lines.sort();
      const warnings: string[] = [];
      if (truncated) warnings.push(`… [truncated at ${MAX_LIST_ENTRIES} entries]`);
      if (scanTruncated) {
        warnings.push(`… [listing scan stopped after ${MAX_LIST_SCAN_ENTRIES} entries]`);
      }
      if (skippedInputs) {
        warnings.push(
          "… [listing incomplete: linked, changed, unreadable, or non-regular entries skipped]",
        );
      }
      return textResult(formatBoundedSearchResult(lines, "[empty directory]", warnings));
    },
  };
}

function makeParentListDir(workspace: WorkspaceRootGuard): AgentTool {
  return {
    name: "list_dir",
    label: "List Directory",
    description: "List the entries of a directory in the workspace folder.",
    parameters: Type.Object({
      path: Type.Optional(
        Type.String({ description: "Directory relative to the workspace folder (default root)." }),
      ),
    }),
    execute: async (_id, params, signal): Promise<AgentToolResult<null>> => {
      const { path: p } = params as { path?: string };
      const { full } = await resolveExistingInRoot(workspace, p ?? ".", signal);
      const budget = parentScanBudget();
      const entries = await parentDirectoryEntries(workspace, full, budget, signal);
      const truncated = entries.length > MAX_LIST_ENTRIES;
      entries.sort(compareEntryNames);
      entries.length = Math.min(entries.length, MAX_LIST_ENTRIES);
      const lines = entries.map(
        (entry) => `${entry.isDirectory() ? "dir " : "file"}  ${entry.name}`,
      );
      lines.sort();
      if (truncated) budget.warnings.add(`… [truncated at ${MAX_LIST_ENTRIES} entries]`);
      await verifyWorkspaceRoot(workspace, signal);
      return textResult(
        formatBoundedSearchResult(
          lines,
          budget.stopped ? "[no entries returned]" : "[empty directory]",
          [...budget.warnings],
        ),
      );
    },
  };
}

function makeSubagentGlob(workspace: WorkspaceRootGuard): AgentTool {
  const root = workspace.lexical;
  return {
    name: "glob",
    label: "Find Files",
    description: 'Find files in the workspace folder matching a glob pattern, e.g. "src/**/*.ts".',
    parameters: Type.Object({
      pattern: Type.String({
        maxLength: MAX_SEARCH_PATTERN_CHARS,
        description: "Glob pattern relative to the workspace folder.",
      }),
    }),
    execute: async (_id, params, signal): Promise<AgentToolResult<null>> => {
      const { pattern } = params as { pattern: string };
      if (typeof pattern !== "string" || pattern.length > MAX_SEARCH_PATTERN_CHARS) {
        throw new Error(`Glob pattern must be at most ${MAX_SEARCH_PATTERN_CHARS} characters.`);
      }
      const matcher = await compileSafeGlob(pattern, signal);
      const matches: string[] = [];
      let matchTruncated = false;
      let traversalTruncated = false;
      let skippedInputs = false;
      let visited = 0;
      throwIfAborted(signal, "File search cancelled.");
      const realRoot = await verifyWorkspaceRoot(workspace, signal);
      throwIfAborted(signal, "File search cancelled.");
      const pendingDirectories = [""];
      let pendingIndex = 0;

      traversal: while (pendingIndex < pendingDirectories.length) {
        const relativeDirectory = pendingDirectories[pendingIndex] ?? "";
        pendingIndex += 1;
        let directory: Dir;
        try {
          directory = await openVerifiedDirectory(
            workspace,
            path.join(root, relativeDirectory),
            signal,
          );
        } catch {
          throwIfAborted(signal, "File search cancelled.");
          await verifyWorkspaceRoot(workspace, signal);
          skippedInputs = true;
          continue;
        }
        const entries: Dirent[] = [];
        const remainingEntryBudget = MAX_GLOB_ENTRIES - visited;
        try {
          for await (const entry of directory) {
            throwIfAborted(signal, "File search cancelled.");
            entries.push(entry);
            if (entries.length > remainingEntryBudget) {
              // Never let filesystem enumeration order choose a bounded
              // subset. Preserve prior deterministic results and omit this
              // entire over-cap directory.
              entries.length = 0;
              traversalTruncated = true;
              break;
            }
          }
        } catch {
          throwIfAborted(signal, "File search cancelled.");
          await verifyWorkspaceRoot(workspace, signal);
          skippedInputs = true;
          continue;
        }
        entries.sort(compareEntryNames);
        for (let offset = 0; offset < entries.length; offset += READ_BATCH_CONCURRENCY) {
          throwIfAborted(signal, "File search cancelled.");
          const chunk = entries.slice(offset, offset + READ_BATCH_CONCURRENCY);
          const verifiedChunk = await Promise.all(
            chunk.map(async (entry) => {
              if (entry.isSymbolicLink()) return { kind: "skip" as const };
              const relativePath = path.join(relativeDirectory, entry.name);
              const globPath = relativePath.split(path.sep).join("/");
              const entryKind: ProtectedPathFinalKind = entry.isDirectory()
                ? "directory"
                : entry.isFile()
                  ? "file"
                  : "unknown";
              if (isProtectedCredentialPath(relativePath, entryKind)) {
                return { kind: "skip" as const };
              }
              const lexical = resolveInRoot(root, relativePath);
              try {
                await workspace.testObserver?.beforeEntryAccess?.(lexical);
                await verifyWorkspaceRoot(workspace, signal);
                const realPath = await fs.realpath(lexical);
                assertRealPathInRoot(realRoot, realPath, relativePath);
                const verifiedStat = await fs.stat(realPath);
                const verifiedKind: ProtectedPathFinalKind = verifiedStat.isDirectory()
                  ? "directory"
                  : verifiedStat.isFile()
                    ? "file"
                    : "unknown";
                rejectProtectedCredential(realRoot, realPath, relativePath, verifiedKind);
                await verifyWorkspaceRoot(workspace, signal);
                if (!verifiedStat.isDirectory() && !verifiedStat.isFile()) {
                  return { kind: "skip" as const };
                }
                return {
                  kind: "ok" as const,
                  entryName: entry.name,
                  relativePath,
                  globPath,
                  isDirectory: verifiedStat.isDirectory(),
                };
              } catch {
                throwIfAborted(signal, "File search cancelled.");
                await verifyWorkspaceRoot(workspace, signal);
                return { kind: "skip" as const };
              }
            }),
          );
          for (const item of verifiedChunk) {
            throwIfAborted(signal, "File search cancelled.");
            visited += 1;
            if (item.kind === "skip") {
              skippedInputs = true;
              continue;
            }
            if (matcher.test(item.globPath)) {
              matches.push(item.globPath);
              if (matches.length > MAX_GLOB_MATCHES) {
                matches.pop();
                matchTruncated = true;
                break traversal;
              }
            }
            if (item.isDirectory) {
              if (SKIP_DIRS.has(item.entryName)) {
                skippedInputs = true;
              } else {
                pendingDirectories.push(item.relativePath);
              }
            }
          }
        }
        if (traversalTruncated) break;
      }
      throwIfAborted(signal, "File search cancelled.");
      matches.sort();
      const warnings: string[] = [];
      if (matchTruncated) warnings.push(`… [truncated at ${MAX_GLOB_MATCHES} matches]`);
      if (traversalTruncated) {
        warnings.push(`… [truncated after ${MAX_GLOB_ENTRIES} entries]`);
      }
      if (skippedInputs) {
        warnings.push(
          "… [search incomplete: linked, protected, ignored, unreadable, or non-regular paths skipped]",
        );
      }
      return textResult(formatBoundedSearchResult(matches, "[no matches]", warnings));
    },
  };
}

function makeParentGlob(workspace: WorkspaceRootGuard): AgentTool {
  return {
    name: "glob",
    label: "Find Files",
    description:
      'Find files in the workspace folder matching a glob pattern, e.g. "src/**/*.ts". Large searches return an incomplete-result notice.',
    parameters: Type.Object({
      pattern: Type.String({
        maxLength: MAX_SEARCH_PATTERN_CHARS,
        description: "Glob pattern relative to the workspace folder.",
      }),
    }),
    execute: async (_id, params, signal): Promise<AgentToolResult<null>> => {
      const { pattern } = params as { pattern: string };
      throwIfAborted(signal, "File search cancelled.");
      validateParentPattern(pattern);
      const budget = parentScanBudget();
      const matches = new Set<string>();
      const root = await verifyWorkspaceRoot(workspace, signal);
      try {
        await withCodingToolGlob(pattern, budget.deadline, signal, async (seeds, step) => {
          const pending = [...seeds].reverse();
          const acceptMatches = async (candidates: string[]) => {
            if (candidates.length === 0 || parentScanStopped(budget, signal)) return;
            const freshCandidates = candidates.filter((candidate) => !matches.has(candidate));
            if (freshCandidates.length === 0) return;
            const verified = await mapWithConcurrency(
              freshCandidates,
              READ_BATCH_CONCURRENCY,
              async (candidate) => {
                if (parentScanStopped(budget, signal)) return false;
                try {
                  const canonical = assertRealPathInRoot(
                    root,
                    await fs.realpath(resolveInRoot(workspace.lexical, candidate)),
                    candidate,
                  );
                  await workspace.assertReadPath?.(canonical);
                  if (
                    isEnvironmentSecretPath(candidate) ||
                    isEnvironmentSecretPath(path.relative(root, canonical))
                  ) {
                    return false;
                  }
                  return true;
                } catch {
                  throwIfAborted(signal, "File search cancelled.");
                  return false;
                }
              },
            );
            for (let i = 0; i < freshCandidates.length; i++) {
              if (parentScanStopped(budget, signal)) break;
              if (!verified[i]) continue;
              if (matches.size === MAX_GLOB_MATCHES) {
                budget.warnings.add(`… [truncated at ${MAX_GLOB_MATCHES} matches]`);
                budget.stopped = true;
                break;
              }
              matches.add(freshCandidates[i]!);
            }
          };
          while (pending.length && !parentScanStopped(budget, signal)) {
            const task = pending.pop()!;
            let full: string;
            let directory: boolean;
            try {
              const resolved = await resolveExistingInRoot(workspace, task.path, signal);
              full = resolved.full;
              if (
                isEnvironmentSecretPath(task.path) ||
                isEnvironmentSecretPath(path.relative(root, full))
              )
                continue;
              throwIfAborted(signal, "File search cancelled.");
              directory = (await fs.stat(full)).isDirectory();
            } catch {
              throwIfAborted(signal, "File search cancelled.");
              await verifyWorkspaceRoot(workspace, signal);
              continue;
            }
            const prepared = await step({ task, directory });
            await acceptMatches(prepared.matches);
            if (prepared.done || parentScanStopped(budget, signal)) continue;
            let entries: { name: string; directory: boolean; link: boolean }[];
            if (prepared.literal !== undefined) {
              if (budget.entries >= MAX_GLOB_ENTRIES) {
                budget.stopped = true;
                budget.warnings.add(`… [scan stopped after ${MAX_GLOB_ENTRIES} entries]`);
                break;
              }
              budget.entries++;
              try {
                const lexical = resolveInRoot(
                  workspace.lexical,
                  path.join(task.path, prepared.literal),
                );
                await workspace.testObserver?.beforeEntryAccess?.(lexical);
                throwIfAborted(signal, "File search cancelled.");
                const stat = await fs.lstat(lexical);
                workspace.testObserver?.onDirectoryEntry?.(lexical);
                entries = [
                  {
                    name: prepared.literal,
                    directory: stat.isDirectory(),
                    link: stat.isSymbolicLink(),
                  },
                ];
              } catch {
                throwIfAborted(signal, "File search cancelled.");
                continue;
              }
            } else {
              try {
                entries = (await parentDirectoryEntries(workspace, full, budget, signal)).map(
                  (entry) => ({
                    name: entry.name,
                    directory: entry.isDirectory(),
                    link: entry.isSymbolicLink(),
                  }),
                );
              } catch (error) {
                if (error instanceof ForegroundReadCleanupError) throw error;
                throwIfAborted(signal, "File search cancelled.");
                await verifyWorkspaceRoot(workspace, signal);
                budget.warnings.add("… [search incomplete: unreadable or changed paths skipped]");
                continue;
              }
            }
            const next = await step({ task, directory, entries });
            await acceptMatches(next.matches);
            pending.push(...next.tasks.reverse());
          }
        });
      } catch (error) {
        if (!(error instanceof CodingToolMatchTimeout)) throw error;
        budget.warnings.add(`… [search stopped after ${MAX_GREP_DURATION_MS} ms]`);
      }
      await verifyWorkspaceRoot(workspace, signal);
      return textResult(
        formatBoundedSearchResult([...matches].sort(), "[no matches]", [...budget.warnings]),
      );
    },
  };
}

interface GrepBudget {
  visited: number;
  bytesRead: number;
  deadline: number;
  exhausted: boolean;
  matchTruncated: boolean;
  bytesExhausted: boolean;
  timedOut: boolean;
  skippedInputs: boolean;
}

function grepDeadlineReached(budget: GrepBudget, signal?: AbortSignal): boolean {
  throwIfAborted(signal, "File search cancelled.");
  if (Date.now() < budget.deadline) return false;
  budget.timedOut = true;
  return true;
}

async function grepSubagentDir(
  dir: string,
  workspace: WorkspaceRootGuard,
  root: string,
  re: RE2Matcher,
  out: string[],
  budget: GrepBudget,
  signal?: AbortSignal,
): Promise<void> {
  if (budget.matchTruncated || budget.exhausted || budget.bytesExhausted || budget.timedOut) {
    return;
  }
  throwIfAborted(signal, "File search cancelled.");
  const entries: Dirent[] = [];
  let directory: Dir;
  try {
    directory = await openVerifiedDirectory(workspace, dir, signal);
  } catch {
    throwIfAborted(signal, "File search cancelled.");
    await verifyWorkspaceRoot(workspace, signal);
    budget.skippedInputs = true;
    return;
  }
  try {
    const remainingEntryBudget = MAX_GREP_ENTRIES - budget.visited;
    for await (const entry of directory) {
      if (grepDeadlineReached(budget, signal)) break;
      entries.push(entry);
      if (entries.length > remainingEntryBudget) {
        // Preserve prior deterministic results instead of retaining whichever
        // names the filesystem happened to enumerate first.
        entries.length = 0;
        budget.exhausted = true;
        break;
      }
    }
  } catch {
    throwIfAborted(signal, "File search cancelled.");
    await verifyWorkspaceRoot(workspace, signal);
    budget.skippedInputs = true;
    return;
  }
  entries.sort(compareEntryNames);
  const flushSubagentBatch = async (
    batch: Array<{ full: string; rel: string }>,
  ): Promise<boolean> => {
    if (batch.length === 0) return true;
    const remainingBytes = MAX_GREP_BYTES - budget.bytesRead;
    if (remainingBytes <= 0) {
      budget.bytesExhausted = true;
      return false;
    }
    const perFileLimit = Math.min(512_000, remainingBytes);
    const reads = await Promise.all(
      batch.map(async (item) => {
        try {
          await workspace.testObserver?.beforeEntryAccess?.(item.full);
          const read = await readBoundedVerifiedFile(
            workspace,
            root,
            item.full,
            item.rel,
            perFileLimit,
            signal,
          );
          return { ok: true as const, rel: item.rel, read };
        } catch {
          throwIfAborted(signal, "File search cancelled.");
          await verifyWorkspaceRoot(workspace, signal);
          return { ok: false as const };
        }
      }),
    );
    for (const item of reads) {
      if (grepDeadlineReached(budget, signal)) return false;
      if (!item.ok) {
        budget.skippedInputs = true;
        continue;
      }
      budget.bytesRead += item.read.buffer.length;
      if (item.read.truncated) {
        if (perFileLimit < 512_000) {
          budget.bytesExhausted = true;
          return false;
        }
        budget.skippedInputs = true;
        continue;
      }
      if (isBinarySample(item.read.buffer)) continue;
      const lines = item.read.buffer.toString("utf-8").split("\n");
      for (let i = 0; i < lines.length; i++) {
        if (i % 128 === 0 && grepDeadlineReached(budget, signal)) return false;
        if (re.test(lines[i])) {
          if (out.length >= MAX_GREP_MATCHES) {
            budget.matchTruncated = true;
            return false;
          }
          const resultLine = `${item.rel}:${i + 1}: ${lines[i].trim().slice(0, 200)}`;
          out.push(resultLine);
        }
      }
    }
    return true;
  };
  let index = 0;
  while (index < entries.length) {
    if (grepDeadlineReached(budget, signal)) return;
    if (budget.matchTruncated || budget.bytesExhausted) return;
    const remainingBytes = MAX_GREP_BYTES - budget.bytesRead;
    if (remainingBytes <= 0) {
      budget.bytesExhausted = true;
      return;
    }
    const batchConcurrency =
      remainingBytes <= GREP_BATCH_RESERVATION_BYTES
        ? 1
        : Math.min(
            READ_BATCH_CONCURRENCY,
            Math.floor(remainingBytes / GREP_BATCH_RESERVATION_BYTES),
          );
    const batch: Array<{ full: string; rel: string }> = [];
    while (index < entries.length && batch.length < batchConcurrency) {
      const entry = entries[index]!;
      const full = path.join(dir, entry.name);
      const rel = path.relative(root, full);
      const entryKind: ProtectedPathFinalKind = entry.isDirectory()
        ? "directory"
        : entry.isFile()
          ? "file"
          : "unknown";
      if (
        entry.isSymbolicLink() ||
        entry.isDirectory() ||
        !entry.isFile() ||
        isProtectedCredentialPath(rel, entryKind)
      ) {
        break;
      }
      budget.visited += 1;
      batch.push({ full, rel });
      index += 1;
    }
    if (batch.length > 0) {
      if (!(await flushSubagentBatch(batch))) return;
      continue;
    }
    const entry = entries[index++]!;
    budget.visited += 1;
    if (entry.isSymbolicLink()) {
      budget.skippedInputs = true;
      continue;
    }
    const full = path.join(dir, entry.name);
    const rel = path.relative(root, full);
    const entryKind: ProtectedPathFinalKind = entry.isDirectory()
      ? "directory"
      : entry.isFile()
        ? "file"
        : "unknown";
    if (isProtectedCredentialPath(rel, entryKind)) {
      budget.skippedInputs = true;
      continue;
    }
    if (entry.isDirectory()) {
      if (SKIP_DIRS.has(entry.name)) {
        budget.skippedInputs = true;
        continue;
      }
      await grepSubagentDir(full, workspace, root, re, out, budget, signal);
      continue;
    }
    budget.skippedInputs = true;
  }
}

function makeSubagentGrep(workspace: WorkspaceRootGuard): AgentTool {
  return {
    name: "grep",
    label: "Search Files",
    description:
      "Search the workspace folder for lines matching a regular expression. Returns file:line: match, capped at 200 hits.",
    parameters: Type.Object({
      pattern: Type.String({
        maxLength: MAX_SEARCH_PATTERN_CHARS,
        description: "RE2 regular expression to search for.",
      }),
      path: Type.Optional(
        Type.String({ description: "Subdirectory to limit the search to (default root)." }),
      ),
    }),
    execute: async (_id, params, signal): Promise<AgentToolResult<null>> => {
      const { pattern, path: p } = params as { pattern: string; path?: string };
      throwIfAborted(signal, "File search cancelled.");
      if (typeof pattern !== "string" || pattern.length > MAX_SEARCH_PATTERN_CHARS) {
        throw new Error(`Search pattern must be at most ${MAX_SEARCH_PATTERN_CHARS} characters.`);
      }
      let re: RE2Matcher;
      try {
        re = await compileSafeRegex(pattern, signal);
      } catch (e) {
        throwIfAborted(signal, "File search cancelled.");
        throw new Error(
          `Invalid RE2 regular expression: ${e instanceof Error ? e.message : String(e)}`,
        );
      }
      const { root: realRoot, full: start } = await resolveExistingInRoot(
        workspace,
        p ?? ".",
        signal,
      );
      rejectProtectedCredential(realRoot, start, p ?? ".", "directory");
      const out: string[] = [];
      const budget: GrepBudget = {
        visited: 0,
        bytesRead: 0,
        deadline: Date.now() + MAX_GREP_DURATION_MS,
        exhausted: false,
        matchTruncated: false,
        bytesExhausted: false,
        timedOut: false,
        skippedInputs: false,
      };
      await grepSubagentDir(start, workspace, realRoot, re, out, budget, signal);
      throwIfAborted(signal, "File search cancelled.");
      const warnings: string[] = [];
      if (budget.matchTruncated) {
        warnings.push(`… [truncated at ${MAX_GREP_MATCHES} matches]`);
      }
      if (budget.exhausted) {
        warnings.push(`… [truncated after ${MAX_GREP_ENTRIES} entries]`);
      }
      if (budget.bytesExhausted) {
        warnings.push(`… [truncated after ${MAX_GREP_BYTES} bytes]`);
      }
      if (budget.timedOut) {
        warnings.push(`… [truncated after ${MAX_GREP_DURATION_MS} ms]`);
      }
      if (budget.skippedInputs) {
        warnings.push(
          "… [search incomplete: hidden, linked, oversized, unreadable, or non-regular paths skipped]",
        );
      }
      return textResult(formatBoundedSearchResult(out, "[no matches]", warnings));
    },
  };
}

/**
 * Translates leading PCRE/ripgrep inline flags such as `(?i)`, `(?m)`, `(?s)`
 * (and combinations like `(?im)`) into JavaScript RegExp flags so models using
 * ripgrep syntax do not crash with `Invalid group`.
 */
export function parseGrepPattern(
  pattern: string,
  ignoreCase?: boolean,
): { source: string; flags: string } {
  let source = pattern;
  const flagSet = new Set<string>();
  for (;;) {
    const match = /^\(\?([ims]+)\)/u.exec(source);
    if (!match) break;
    for (const ch of match[1]!) flagSet.add(ch);
    source = source.slice(match[0].length);
  }
  if (ignoreCase) flagSet.add("i");
  const flags = ["i", "m", "s"].filter((flag) => flagSet.has(flag)).join("");
  return { source, flags };
}

function expandSimpleBraces(pattern: string): string[] {
  const MAX_VARIANTS = 16;
  let variants = [pattern];
  for (;;) {
    let expandedAny = false;
    const next: string[] = [];
    for (const current of variants) {
      const open = current.indexOf("{");
      const close = open === -1 ? -1 : current.indexOf("}", open + 1);
      const body = open !== -1 && close !== -1 ? current.slice(open + 1, close) : "";
      if (open === -1 || close === -1 || !body.includes(",") || body.includes("{")) {
        next.push(current);
        continue;
      }
      expandedAny = true;
      const prefix = current.slice(0, open);
      const suffix = current.slice(close + 1);
      for (const part of body.split(",")) {
        if (next.length >= MAX_VARIANTS) break;
        next.push(`${prefix}${part}${suffix}`);
      }
      if (next.length >= MAX_VARIANTS) break;
    }
    variants = next;
    if (!expandedAny || variants.length >= MAX_VARIANTS) break;
  }
  return variants;
}

function matchGlobPatternLinear(pattern: string, text: string): boolean {
  const pLen = pattern.length;
  const tLen = text.length;
  // Two-row DP: O(pLen * tLen) worst-case, zero regex backtracking.
  let prev = new Uint8Array(tLen + 1);
  let curr = new Uint8Array(tLen + 1);
  prev[0] = 1;
  let pi = 0;
  while (pi < pLen) {
    curr.fill(0);
    const ch = pattern[pi]!;
    if (ch === "*") {
      let end = pi;
      while (end + 1 < pLen && pattern[end + 1] === "*") end++;
      const isGlobstar = end > pi;
      const skipSlash = isGlobstar && pattern[end + 1] === "/";
      if (skipSlash) {
        // `**/` matches zero or more whole directory segments.
        let seenStart = false;
        for (let ti = 0; ti <= tLen; ti++) {
          if (prev[ti]) {
            curr[ti] = 1;
            seenStart = true;
          } else if (seenStart && ti > 0 && text[ti - 1] === "/") {
            curr[ti] = 1;
          }
        }
        pi = end + 2;
      } else if (isGlobstar) {
        let matched = 0;
        for (let ti = 0; ti <= tLen; ti++) {
          if (prev[ti]) matched = 1;
          curr[ti] = matched;
        }
        pi = end + 1;
      } else {
        let matched = 0;
        for (let ti = 0; ti <= tLen; ti++) {
          if (ti > 0 && text[ti - 1] === "/") matched = 0;
          if (prev[ti]) matched = 1;
          curr[ti] = matched;
        }
        pi = end + 1;
      }
    } else if (ch === "?") {
      for (let ti = 1; ti <= tLen; ti++) {
        if (prev[ti - 1] && text[ti - 1] !== "/") curr[ti] = 1;
      }
      pi += 1;
    } else {
      for (let ti = 1; ti <= tLen; ti++) {
        if (prev[ti - 1] && text[ti - 1] === ch) curr[ti] = 1;
      }
      pi += 1;
    }
    const swap = prev;
    prev = curr;
    curr = swap;
  }
  return prev[tLen] === 1;
}

function compileParentGrepGlob(glob: string): (relPath: string) => boolean {
  const normalized = glob.replace(/\\/gu, "/").replace(/^\.\//u, "");
  const variants = expandSimpleBraces(normalized);
  const matchers = variants.map((variant) => {
    const matchPath = variant.includes("/");
    return (relPath: string) => {
      const target = matchPath ? relPath : (relPath.split("/").pop() ?? relPath);
      return matchGlobPatternLinear(variant, target);
    };
  });
  return (relPath: string) => matchers.some((fn) => fn(relPath));
}

function makeParentGrep(workspace: WorkspaceRootGuard): AgentTool {
  return {
    name: "grep",
    label: "Search Files",
    description:
      "Search the workspace folder for lines matching a regular expression. Returns file:line: match, capped at 200 hits. Large searches return an incomplete-result notice.",
    parameters: Type.Object({
      pattern: Type.String({
        maxLength: MAX_SEARCH_PATTERN_CHARS,
        description: "Regular expression to search for (supports leading (?i)/(?m)/(?s)).",
      }),
      path: Type.Optional(
        Type.String({ description: "Subdirectory or file to limit the search to (default root)." }),
      ),
      ignore_case: Type.Optional(Type.Boolean({ description: "Case-insensitive search." })),
      glob: Type.Optional(
        Type.String({
          maxLength: MAX_SEARCH_PATTERN_CHARS,
          description: 'Filter files by glob, e.g. "*.ts".',
        }),
      ),
      context: Type.Optional(
        Type.Integer({
          minimum: 0,
          maximum: 10,
          description: "Context lines before and after each match.",
        }),
      ),
    }),
    execute: async (_id, params, signal): Promise<AgentToolResult<null>> => {
      const {
        pattern,
        path: p,
        ignore_case,
        glob,
        context,
      } = params as {
        pattern: string;
        path?: string;
        ignore_case?: boolean;
        glob?: string;
        context?: number;
      };
      throwIfAborted(signal, "File search cancelled.");
      validateParentPattern(pattern);
      if (glob !== undefined) validateParentPattern(glob);
      const { source: regexSource, flags: regexFlags } = parseGrepPattern(pattern, ignore_case);
      const matchesGlob = glob && glob.trim() ? compileParentGrepGlob(glob.trim()) : undefined;
      const contextLines =
        typeof context === "number" && Number.isInteger(context) && context > 0
          ? Math.min(context, 10)
          : 0;
      const budget = parentScanBudget();
      const { root, full: start } = await resolveExistingInRoot(workspace, p ?? ".", signal);
      const out: string[] = [];
      let matchCount = 0;
      try {
        await withCodingToolMatcher(
          "grep",
          regexSource,
          budget.deadline,
          signal,
          async (match) => {
            type PendingGrepItem = { full: string; kind: "dir" | "file" | "unknown" };
            const pending: PendingGrepItem[] = [{ full: start, kind: "unknown" }];
            while (pending.length && !parentScanStopped(budget, signal)) {
              const top = pending[pending.length - 1]!;
              if (top.kind !== "file") {
                pending.pop();
                let kind = top.kind;
                if (kind === "unknown") {
                  const stat = await fs.lstat(top.full).catch(() => null);
                  if (!stat) {
                    budget.warnings.add("… [search incomplete: unreadable paths skipped]");
                    continue;
                  }
                  if (stat.isDirectory()) kind = "dir";
                  else if (stat.isFile()) {
                    pending.push({ full: top.full, kind: "file" });
                    continue;
                  } else continue;
                }
                let entries: Dirent[];
                try {
                  entries = await parentDirectoryEntries(workspace, top.full, budget, signal);
                } catch (error) {
                  if (error instanceof ForegroundReadCleanupError) throw error;
                  throwIfAborted(signal, "File search cancelled.");
                  await verifyWorkspaceRoot(workspace, signal);
                  budget.warnings.add("… [search incomplete: unreadable or changed paths skipped]");
                  continue;
                }
                // Reverse push preserves the original sorted depth-first order.
                for (const entry of entries.reverse()) {
                  if (entry.name.startsWith(".") || entry.isSymbolicLink()) continue;
                  if (entry.isDirectory() && SKIP_DIRS.has(entry.name)) continue;
                  if (entry.isDirectory()) {
                    pending.push({ full: path.join(top.full, entry.name), kind: "dir" });
                  } else if (entry.isFile()) {
                    pending.push({ full: path.join(top.full, entry.name), kind: "file" });
                  } else {
                    pending.push({ full: path.join(top.full, entry.name), kind: "unknown" });
                  }
                }
                continue;
              }
              const remaining = MAX_GREP_BYTES - budget.bytes;
              if (remaining <= 1) {
                budget.warnings.add(`… [scan stopped after ${MAX_GREP_BYTES} bytes]`);
                break;
              }
              const batchConcurrency =
                remaining <= GREP_BATCH_RESERVATION_BYTES
                  ? 1
                  : Math.min(
                      READ_BATCH_CONCURRENCY,
                      Math.floor(remaining / GREP_BATCH_RESERVATION_BYTES),
                    );
              const batch: string[] = [];
              let globChecks = 0;
              while (
                batch.length < batchConcurrency &&
                pending.length > 0 &&
                pending[pending.length - 1]!.kind === "file"
              ) {
                if (++globChecks % 64 === 0 && parentScanStopped(budget, signal)) break;
                const candidate = pending.pop()!.full;
                if (matchesGlob) {
                  const relPosix = path.relative(root, candidate).split(path.sep).join("/");
                  if (!matchesGlob(relPosix)) continue;
                }
                batch.push(candidate);
              }
              if (batch.length === 0 || budget.stopped) continue;
              const perFileLimit = Math.min(512_000, remaining - 1);
              const fileResults = await Promise.all(
                batch.map(async (full) => {
                  const stat = await fs.lstat(full).catch(() => null);
                  if (!stat) return { status: "missing" as const };
                  if (!stat.isFile()) return { status: "skip" as const };
                  if (stat.size > 512_000) return { status: "oversized" as const };
                  let read: Awaited<ReturnType<typeof readParentFile>>;
                  try {
                    read = await readParentFile(
                      workspace,
                      root,
                      full,
                      perFileLimit,
                      signal,
                      (bytes) => {
                        budget.bytes += bytes;
                      },
                    );
                  } catch (error) {
                    if (error instanceof ForegroundReadCleanupError) throw error;
                    throwIfAborted(signal, "File search cancelled.");
                    await verifyWorkspaceRoot(workspace, signal);
                    return { status: "unreadable" as const };
                  }
                  if (read.truncated) return { status: "truncated" as const };
                  if (isBinarySample(read.buffer)) return { status: "binary" as const };
                  return {
                    status: "text" as const,
                    relPath: path.relative(root, full),
                    lines: textLines(read.buffer.toString("utf8")),
                  };
                }),
              );
              const batchLines: string[] = [];
              const fileStarts: Array<{ start: number; end: number; relPath: string }> = [];
              for (const item of fileResults) {
                if (item.status === "missing") {
                  budget.warnings.add("… [search incomplete: unreadable paths skipped]");
                } else if (item.status === "unreadable") {
                  budget.warnings.add("… [search incomplete: unreadable or changed paths skipped]");
                } else if (item.status === "oversized") {
                  budget.warnings.add("… [search incomplete: oversized files skipped]");
                } else if (item.status === "truncated") {
                  budget.warnings.add(
                    remaining <= GREP_BATCH_RESERVATION_BYTES
                      ? `… [scan stopped after ${MAX_GREP_BYTES} bytes]`
                      : "… [search incomplete: oversized files skipped]",
                  );
                  if (remaining <= GREP_BATCH_RESERVATION_BYTES) {
                    budget.stopped = true;
                    break;
                  }
                } else if (item.status === "text") {
                  const startOffset = batchLines.length;
                  for (let i = 0; i < item.lines.length; i++) {
                    batchLines.push(item.lines[i]!);
                  }
                  fileStarts.push({
                    start: startOffset,
                    end: batchLines.length,
                    relPath: item.relPath,
                  });
                }
              }
              if (budget.stopped || parentScanStopped(budget, signal)) break;
              if (batchLines.length === 0) continue;
              const indices = await match(batchLines, MAX_GREP_MATCHES + 1 - matchCount);
              if (contextLines === 0) {
                let fileCursor = 0;
                for (const flatIndex of indices) {
                  while (
                    fileCursor < fileStarts.length &&
                    flatIndex >= fileStarts[fileCursor]!.end
                  ) {
                    fileCursor++;
                  }
                  const fileInfo = fileStarts[fileCursor];
                  if (!fileInfo) break;
                  if (matchCount === MAX_GREP_MATCHES) {
                    budget.warnings.add(`… [truncated at ${MAX_GREP_MATCHES} matches]`);
                    budget.stopped = true;
                    break;
                  }
                  matchCount++;
                  const lineIndex = flatIndex - fileInfo.start;
                  out.push(
                    `${fileInfo.relPath}:${lineIndex + 1}: ${batchLines[flatIndex]!.trim().slice(0, 200)}`,
                  );
                }
              } else {
                const perFileMatches = new Map<number, number[]>();
                let fileCursor = 0;
                for (const flatIndex of indices) {
                  while (
                    fileCursor < fileStarts.length &&
                    flatIndex >= fileStarts[fileCursor]!.end
                  ) {
                    fileCursor++;
                  }
                  const fileInfo = fileStarts[fileCursor];
                  if (!fileInfo) break;
                  if (matchCount === MAX_GREP_MATCHES) {
                    budget.warnings.add(`… [truncated at ${MAX_GREP_MATCHES} matches]`);
                    budget.stopped = true;
                    break;
                  }
                  matchCount++;
                  const list = perFileMatches.get(fileCursor) ?? [];
                  list.push(flatIndex - fileInfo.start);
                  perFileMatches.set(fileCursor, list);
                }
                for (const [cursor, matchedLines] of perFileMatches) {
                  const fileInfo = fileStarts[cursor]!;
                  const lineCount = fileInfo.end - fileInfo.start;
                  const matchSet = new Set(matchedLines);
                  const included = new Set<number>();
                  for (const lineIndex of matchedLines) {
                    const lo = Math.max(0, lineIndex - contextLines);
                    const hi = Math.min(lineCount - 1, lineIndex + contextLines);
                    for (let idx = lo; idx <= hi; idx++) included.add(idx);
                  }
                  const sorted = [...included].sort((a, b) => a - b);
                  let prevLine: number | undefined;
                  for (const lineIndex of sorted) {
                    if (prevLine !== undefined && lineIndex > prevLine + 1) out.push("--");
                    const text = batchLines[fileInfo.start + lineIndex]!.trim().slice(0, 200);
                    out.push(
                      matchSet.has(lineIndex)
                        ? `${fileInfo.relPath}:${lineIndex + 1}: ${text}`
                        : `${fileInfo.relPath}-${lineIndex + 1}- ${text}`,
                    );
                    prevLine = lineIndex;
                  }
                }
              }
            }
          },
          regexFlags,
        );
      } catch (error) {
        if (!(error instanceof CodingToolMatchTimeout)) throw error;
        budget.warnings.add(`… [search stopped after ${MAX_GREP_DURATION_MS} ms]`);
      }
      await verifyWorkspaceRoot(workspace, signal);
      return textResult(formatBoundedSearchResult(out, "[no matches]", [...budget.warnings]));
    },
  };
}

/**
 * Extra directories ahead of PATH for `run_command`, e.g. the pinned
 * `agent-device` shim. A getter is read on every command, so revoking access
 * mid-generation drops the directory from the next command.
 */
export interface CodingToolOptions {
  /** Main-owned canonical read fence, checked for direct reads and each search entry. */
  assertReadPath?: (canonicalPath: string) => void | Promise<void>;
  pathPrefix?: string | (() => string | null | undefined);
  /** A shorter deadline for process-lifecycle tests; production uses the fixed limit. */
  commandTimeoutMs?: number;
  /** Trusted native helper from the application installation, if packaged outside Electron. */
  fileMutatorBinary?: string;
  /** Tracks what a command leaves running; without it, leftovers run untracked as before. */
  leftovers?: RunCommandLeftovers;
  /**
   * Include the required plain-language `description` field on `run_command`.
   * Defaults to true (for Ask-mode approval cards); set false in Full-access/CLI
   * runs where no approval prompt is shown.
   */
  includeRunCommandDescription?: boolean;
  /**
   * Include dedicated search/listing tools (`list_dir`, `glob`, `grep`).
   * Defaults to true (preserving approval-free read-only search in Ask/Read-only
   * modes); set false in Full-access mode for the lean 4-tool coding core.
   */
  includeSearchTools?: boolean;
  /**
   * When true and no durable `ToolOutputStore` sink is active, oversized
   * `run_command` output spills its full untruncated text to a `0o600` temp
   * file under `os.tmpdir()` noted in the head+tail truncation banner.
   */
  spillCommandOutput?: boolean;
  /** Called with each spilled temp file path so callers can bound and clean them up. */
  onCommandOutputSpilled?: (filePath: string) => void;
  /** Optional per-file byte cap for spilled command output (default 2 MiB). */
  maxSpillBytes?: number;
}

/**
 * Lets `run_command` hand processes a command left running (a server started
 * with a trailing `&`) to the chat's background jobs.
 */
export interface RunCommandLeftovers {
  /** Called before each command: `env` marks its processes, `adopt` runs when the shell exits leaving some. */
  begin(): {
    signal?: AbortSignal;
    release?(): void;
    /** After each command, however it ended (a cancelled push may still have landed); e.g. to notice a push. */
    finished?(command: string): void;
    env: Record<string, string>;
    /**
     * Returns a line for the tool result, if any. `output` is what they still
     * write to when they kept the command's output open: it is drained here
     * unless `adopted` says a job now reads it.
     */
    adopt(
      processGroup: number,
      command: string,
      description?: string,
      output?: { stdout: Readable; stderr: Readable },
    ): Promise<{ note: string; adopted: boolean } | undefined>;
  };
}

export function runCommandEnv(
  options: CodingToolOptions = {},
  environment: NodeJS.ProcessEnv = process.env,
): NodeJS.ProcessEnv {
  const prefix =
    typeof options.pathPrefix === "function" ? options.pathPrefix() : options.pathPrefix;
  if (!prefix) return environment;
  const current = environment.PATH;
  return { ...environment, PATH: current ? `${prefix}${path.delimiter}${current}` : prefix };
}

/** How long after the shell exits a command whose leftovers hold its output returns. */
const LEFTOVER_RELEASE_MS = 1_500;

/**
 * Leftovers no job took (Aiden could not confirm they carry this command's
 * marker, or the look failed): they keep running, so the agent is told how
 * to stop them rather than hearing nothing.
 */
function untrackedLeftoversNote(group: number): string {
  return `[Aiden: this command left processes running that Aiden could not take over, so they are not tracked or shown to the person and keep running after this chat. If they should not keep running, stop them yourself with: kill -- -${group}]`;
}

/**
 * How `run_command` asks for its `description`: the plain-words line the
 * approval card shows a person who may not read shell, so it names what the
 * command touches. Aiden adds its own tags from the command text beside it.
 */
export const RUN_COMMAND_DESCRIPTION_GUIDANCE =
  "Short plain-English summary of what this command does for the approval prompt.";

async function formatRunCommandOutput(
  text: string,
  limit: number,
  options: {
    readonly spillToTempFile: boolean;
    readonly maxSpillBytes?: number;
    readonly onCommandOutputSpilled?: (filePath: string) => void;
  },
): Promise<string> {
  if (text.length <= limit) return text;
  let retained = await retainToolOutputInSink(text);
  if (!retained && options.spillToTempFile) {
    try {
      const spilledPath = await spillShellOutputToTempFile(text, {
        maxSpillBytes: options.maxSpillBytes,
      });
      try {
        options.onCommandOutputSpilled?.(spilledPath);
      } catch {
        // Tracking callback errors never fail a completed command.
      }
      retained = `full output saved to ${spilledPath} (outside workspace; inspect with run_command such as sed/rg, not read_file)`;
    } catch {
      // Spill errors never turn a completed command into a failure.
    }
  }
  const notice = retained ?? "no retained output available";
  return formatHeadTailShellOutput(text, {
    maxChars: limit,
    marker: (omitted) =>
      `\n[Output truncated: ${omitted} of ${text.length} characters omitted from the middle; ${notice}.]\n`,
  });
}

function makeRunCommand(workspace: WorkspaceRootGuard, options: CodingToolOptions = {}): AgentTool {
  const root = workspace.lexical;
  const parameters =
    options.includeRunCommandDescription === false
      ? Type.Object({
          command: Type.String(),
        })
      : Type.Object({
          command: Type.String(),
          // At least one visible character: a blank line would leave the card with nothing to say.
          description: Type.String({
            pattern: "\\S",
            description: RUN_COMMAND_DESCRIPTION_GUIDANCE,
          }),
        });
  return {
    name: "run_command",
    label: "Run Command",
    description: "Run a shell command in the workspace folder.",
    parameters,
    execute: async (_id, params, signal): Promise<AgentToolResult<null>> => {
      const { command, description } = params as { command: string; description?: string };
      if (signal?.aborted) {
        throw signal.reason instanceof Error ? signal.reason : new Error("Command cancelled.");
      }
      await verifyWorkspaceRoot(workspace, signal);
      const leftovers = options.leftovers?.begin();
      try {
        if (leftovers?.signal)
          signal = signal ? AbortSignal.any([signal, leftovers.signal]) : leftovers.signal;
        const result = await runBoundedShellCommand({
          command,
          cwd: root,
          env: { ...runCommandEnv(options, agentShellCommandEnvironment()), ...leftovers?.env },
          timeoutMs: options.commandTimeoutMs ?? COMMAND_TIMEOUT_MS,
          maxOutputBytes: MAX_COMMAND_OUTPUT_BYTES,
          signal,
          ...(leftovers ? { releaseLeftoversAfterMs: LEFTOVER_RELEASE_MS } : {}),
        });
        if (result.aborted) {
          throw signal?.reason instanceof Error ? signal.reason : new Error("Command cancelled.");
        }
        const handoff =
          leftovers && result.leftoverProcessGroup !== undefined
            ? await leftovers
                .adopt(result.leftoverProcessGroup, command, description, result.leftoverOutput)
                .catch(() => undefined)
            : undefined;
        if (!handoff?.adopted && result.leftoverOutput) {
          // Not tracked (a refused handoff too): keep their output flowing so a full pipe never stalls them.
          result.leftoverOutput.stdout.resume();
          result.leftoverOutput.stderr.resume();
        }
        // Leftovers no job took (refused, unconfirmed, or a failed look) still run: say how to stop them.
        const untracked =
          !handoff?.adopted &&
          result.leftoverProcessGroup !== undefined &&
          (await processGroupStillRuns(result.leftoverProcessGroup))
            ? handoff
              ? `[To stop them: kill -- -${result.leftoverProcessGroup}]`
              : untrackedLeftoversNote(result.leftoverProcessGroup)
            : undefined;
        const output = [result.stdout, result.stderr, handoff?.note, untracked]
          .filter(Boolean)
          .join("\n")
          .trim();
        const combined = result.backgroundStopped
          ? [output, BACKGROUND_STOPPED_NOTE].filter(Boolean).join("\n\n")
          : output;
        const spillOptions = {
          spillToTempFile: options.spillCommandOutput === true,
          maxSpillBytes: options.maxSpillBytes,
          onCommandOutputSpilled: options.onCommandOutputSpilled,
        };
        if (result.exitCode === 0 && !result.timedOut && !result.outputLimitExceeded) {
          return markHostCommandObservation(
            textResult(
              await formatRunCommandOutput(
                combined || "[no output]",
                MAX_OUTPUT_CHARS,
                spillOptions,
              ),
            ),
            result,
          );
        }
        const reason = result.timedOut
          ? "Command timed out."
          : result.outputLimitExceeded
            ? "Command exceeded the output limit."
            : `Command exited with error (code ${result.exitCode ?? "?"}).`;
        return markHostCommandObservation(
          {
            ...textResult(
              await formatRunCommandOutput(
                `${reason}${combined ? `\n${combined}` : ""}`,
                MAX_OUTPUT_CHARS,
                spillOptions,
              ),
            ),
            isError: true,
          },
          result,
        );
      } finally {
        leftovers?.release?.();
        try {
          leftovers?.finished?.(command);
        } catch {
          // Noticing what the command did never fails the command.
        }
      }
    },
  };
}

const foregroundReads = new ForegroundReadOperations();

function withForegroundReadScope(tool: AgentTool): AgentTool {
  return {
    ...tool,
    execute: (id, params, signal, onUpdate) =>
      foregroundReads.run(
        signal,
        tool.name === "read_file" ? undefined : MAX_GREP_DURATION_MS,
        (operationSignal) =>
          tool.execute(
            id,
            params,
            operationSignal,
            onUpdate
              ? (update) => {
                  if (!operationSignal.aborted) onUpdate(update);
                }
              : undefined,
          ),
        () => textResult(`… [search stopped after ${MAX_GREP_DURATION_MS} ms]`),
      ),
  };
}

function buildParentCodingToolSet(
  workspace: WorkspaceRootGuard,
  options: CodingToolOptions = {},
): AgentTool[] {
  workspace.assertReadPath = options.assertReadPath;
  const searchTools =
    options.includeSearchTools === false
      ? []
      : [
          declarePiRuntimeReplay(withForegroundReadScope(makeParentListDir(workspace)), "safe"),
          declarePiRuntimeReplay(withForegroundReadScope(makeParentGlob(workspace)), "safe"),
          declarePiRuntimeReplay(withForegroundReadScope(makeParentGrep(workspace)), "safe"),
        ];
  return [
    declarePiRuntimeReplay(withForegroundReadScope(makeParentReadFile(workspace)), "safe"),
    ...searchTools,
    declarePiRuntimeReplay(makeEditFile(workspace, options.fileMutatorBinary), "never"),
    declarePiRuntimeReplay(makeWriteFile(workspace, options.fileMutatorBinary), "never"),
    declarePiRuntimeReplay(makeRunCommand(workspace, options), "never"),
  ];
}

/** All folder-scoped tools for a workspace root, in a sensible ordering. */
export function buildCodingTools(
  root: string,
  /** Test-only scheduling seam for deterministic cancellation regressions. */
  testObserver?: WorkspaceRootGuard["testObserver"],
  options: CodingToolOptions = {},
): AgentTool[] {
  return buildParentCodingToolSet(createParentWorkspaceRoot(root, testObserver), options);
}

/**
 * The same parent tool surface with the root's path and inode fixed at build
 * time. Use when an authority lease grants one exact, already-existing root.
 */
export function buildPinnedCodingTools(
  root: string,
  /** Test-only scheduling seam for deterministic path-replacement regressions. */
  testObserver?: WorkspaceRootGuard["testObserver"],
  /** Optional authority-proven identity captured before the tool set is built. */
  expectedIdentity?: PinnedWorkspaceRootIdentity,
  options: CodingToolOptions = {},
): AgentTool[] {
  return buildParentCodingToolSet(pinWorkspaceRoot(root, testObserver, expectedIdentity), options);
}

/**
 * Positive V1 child builder. Only known read/search factories are reachable,
 * and excluded tool objects are never constructed.
 */
export function buildSubagentCodingTools(
  root: string,
  allowed: readonly ("read_file" | "list_dir" | "glob" | "grep")[],
  /** Test-only scheduling seam for deterministic path-replacement regressions. */
  testObserver?: WorkspaceRootGuard["testObserver"],
): AgentTool[] {
  const workspace = pinWorkspaceRoot(root, testObserver);
  const permitted = new Set(allowed);
  const tools: AgentTool[] = [];
  if (permitted.has("read_file")) tools.push(makeSubagentReadFile(workspace));
  if (permitted.has("list_dir")) tools.push(makeSubagentListDir(workspace));
  if (permitted.has("glob")) tools.push(makeSubagentGlob(workspace));
  if (permitted.has("grep")) tools.push(makeSubagentGrep(workspace));
  return tools.map((tool) => {
    const execute = tool.execute.bind(tool);
    return declarePiRuntimeReplay(
      {
        ...tool,
        execute: async (toolCallId, params, signal, onUpdate) => {
          try {
            return await execute(toolCallId, params, signal, onUpdate);
          } catch (error) {
            if (signal?.aborted) {
              throw signal.reason instanceof Error
                ? signal.reason
                : new Error("Subagent workspace operation cancelled.");
            }
            if (
              typeof (error as NodeJS.ErrnoException | undefined)?.code === "string" ||
              (error instanceof Error &&
                (error.message.includes(workspace.lexical) ||
                  (workspace.canonical !== null && error.message.includes(workspace.canonical))))
            ) {
              throw new Error("The requested workspace operation could not be completed safely.");
            }
            throw error;
          }
        },
      },
      "safe",
    );
  });
}
