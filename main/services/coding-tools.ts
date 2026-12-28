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
import { mapWithConcurrency } from "../shared/concurrency.js";
import { processGroupStillRuns } from "../shared/process-group.js";
import { execFile } from "node:child_process";
import { setImmediate as yieldToEventLoop } from "node:timers/promises";
import { createHash } from "node:crypto";
import type { Readable } from "node:stream";
import {
  ForegroundReadOperations,
  ForegroundReadCleanupError,
  READ_FILE_TIMEOUT_MS,
  closeForegroundResource,
  sharedForegroundReads,
} from "./foreground-read-scope.js";
import {
  CodingToolMatchTimeout,
  withCodingToolGlob,
  withCodingToolMatcher,
  type CodingGrepHit,
} from "./coding-tool-matcher.js";
import {
  applyEditHunks,
  compactEditDiffSnippet,
  normalizeEditHunks,
  withCanonicalFileMutationQueue,
} from "./coding-tool-edit.js";
import { describeTruncatedRead, readLineRange, type LineRange } from "./coding-tool-line-range.js";
import { literalPrefilter } from "./coding-tool-literals.js";
import { agentShellCommandEnvironment } from "./agent-command-environment.js";
import {
  formatHeadTailShellOutput,
  runBoundedShellCommand,
  spillShellOutputToTempFile,
} from "./bounded-shell-command.js";
import { CommandOutputRedactor } from "../shared/command-output-redaction.js";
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
import {
  compactToolOutputChunks,
  MAX_TOOL_OUTPUT_DELTA_CHARS,
  type ShellOutputDeltaDetails,
  type ToolOutputChunk,
} from "../../renderer/shared/tool-output.js";
import { MAX_PDF_BYTES } from "./attachments.js";
import { formatExtractedPdfForPrompt, isPdfMagicBytes } from "./pdf-extract-core.js";
import { extractPdfTextIsolated } from "./pdf-extract.js";
import { parseProducedFile, type ProducedFile } from "../../renderer/shared/produced-file.js";
import { resolveSubagentFileMutatorBinary } from "./subagents/subagent-file-mutator-io.js";
import { assertAgentMayWriteConfigPath } from "./protected-agent-config-paths.js";

const MAX_READ_BYTES = 200_000;
/** How far into a file a line range can reach. */
const MAX_RANGED_READ_BYTES = 16 * 1024 * 1024;
const MAX_READ_DIR_ENTRIES = 200;
const MAX_OUTPUT_CHARS = 20_000;
const MAX_COMMAND_OUTPUT_BYTES = 10 * 1024 * 1024;
const COMMAND_TIMEOUT_MS = 120_000;
/** Coalescing window for live `run_command` stdout/stderr updates sent over IPC. */
const LIVE_OUTPUT_THROTTLE_MS = 120;
// run_command stops the command's process group if anything still holds its
// output a second after the shell exits; say so, so the model does not assume
// a server is running. A job that left the group (setsid, a daemon) is not
// reached, so the note does not promise it stopped.
const BACKGROUND_STOPPED_NOTE =
  "Note: background processes from this command that still held the output were stopped 1 s after the command exited. A job started with setsid or as a daemon leaves the command's process group and may still be running. Use background_job to keep something running, or redirect its output (`> file 2>&1 &`).";
const MAX_LIST_ENTRIES = 500;
const MAX_LIST_SCAN_ENTRIES = 10_000;
const MAX_GLOB_MATCHES = 500;
const MAX_SEARCH_ENTRIES = 50_000;
const MAX_GREP_MATCHES = 200;
/** Bytes read over a whole search; only one batch is ever held in memory. */
const MAX_GREP_BYTES = 256 * 1024 * 1024;
const MAX_GREP_FILE_BYTES = 2 * 1024 * 1024;
/** Text sent to the matcher at once, well inside its worker's heap. */
const MAX_GREP_STEP_CHARS = 4 * 1024 * 1024;
/** A search stops itself here and keeps what it found. */
const SEARCH_BUDGET_MS = 4_500;
/** Backstop for a stalled filesystem call, which cannot return partial results. */
const SEARCH_DEADLINE_MS = 5_000;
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

async function compileSafeRegex(
  pattern: string,
  flags: "u" | "um",
  signal?: AbortSignal,
): Promise<RE2Matcher> {
  throwIfAborted(signal, "File search cancelled.");
  re2Constructor ??= (await import("re2-wasm")).RE2;
  throwIfAborted(signal, "File search cancelled.");
  return new re2Constructor(pattern, flags);
}

/**
 * re2-wasm never frees a pattern by itself, and its fixed 16 MB heap aborts for
 * good once full, so every compiled pattern must be released after use.
 */
function releaseSafeRegex(regex: RE2Matcher): void {
  (regex as unknown as { wrapper: { delete(): void } }).wrapper.delete();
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
  return compileSafeRegex(restrictedGlobToRegex(pattern), "u", signal);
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
const GREP_BATCH_RESERVATION_BYTES = MAX_GREP_FILE_BYTES + 1;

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
    const chunkSize = Math.min(FILE_READ_CHUNK_BYTES, buffer.length - bytesRead);
    const result = await handle.read(buffer, bytesRead, chunkSize, bytesRead);
    onRead?.(result.bytesRead);
    if (result.bytesRead === 0) break;
    bytesRead += result.bytesRead;
    // Asked for more than the size the file reported and got exactly that size: this is the end.
    if (result.bytesRead < chunkSize && bytesRead === expectedSize) break;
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
  /** Set by `withSharedRootChecks`. */
  sharedChecks?: SharedRootChecks;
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
    /** Smaller search limits, so tests can reach them without huge fixtures. */
    maxSearchEntries?: number;
    maxGrepBytes?: number;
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

/** Lets the concurrent file reads of one search share their root checks. */
class SharedRootChecks {
  private running: Promise<unknown> = Promise.resolve();
  private waiting: Promise<string> | undefined;

  /**
   * Joins only a check that has not started, so every caller still gets one
   * made wholly after its previous step and before its next one.
   */
  verify(workspace: WorkspaceRootGuard): Promise<string> {
    return (this.waiting ??= this.running.then(() => {
      this.waiting = undefined;
      const check = checkWorkspaceRoot(workspace);
      this.running = check.catch(() => undefined);
      return check;
    }));
  }
}

/** A copy for one search, so a stalled check never holds up another tool call. */
function withSharedRootChecks(workspace: WorkspaceRootGuard): WorkspaceRootGuard {
  return { ...workspace, sharedChecks: new SharedRootChecks() };
}

async function verifyWorkspaceRoot(
  workspace: WorkspaceRootGuard,
  signal?: AbortSignal,
): Promise<string> {
  throwIfAborted(signal, "Filesystem operation cancelled.");
  try {
    return await (workspace.sharedChecks?.verify(workspace) ?? checkWorkspaceRoot(workspace));
  } finally {
    // Cancellation outranks whatever the check found.
    throwIfAborted(signal, "Filesystem operation cancelled.");
  }
}

async function checkWorkspaceRoot(workspace: WorkspaceRootGuard): Promise<string> {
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
    throw new Error("The authorized workspace root changed during this generation.");
  }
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

/** The caller must pass what it shows the model to `rejectPrivateKeyMaterial`. */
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
    throwIfAborted(signal, "File read cancelled.");
    await verifyWorkspaceRoot(workspace, signal);
    const verifiedRealPath = await fs.realpath(lexicalPath);
    // The same path was already accepted above.
    if (verifiedRealPath !== initialRealPath) {
      assertRealPathInRoot(realRoot, verifiedRealPath, suppliedPath);
      rejectProtectedCredential(realRoot, verifiedRealPath, suppliedPath, "file");
    }
    const [openedStat, verifiedStat] = await Promise.all([
      handle.stat(),
      fs.stat(verifiedRealPath),
    ]);
    throwIfAborted(signal, "File read cancelled.");
    if (!openedStat.isFile() || !verifiedStat.isFile()) {
      throw new Error(`Path "${suppliedPath}" is not a regular file.`);
    }
    if (!sameFile(openedStat, verifiedStat)) {
      throw new Error(`Path "${suppliedPath}" changed while it was being opened.`);
    }
    const { buffer, truncated } = await readHandleBounded(
      handle,
      openedStat.size,
      maxBytes,
      signal,
    );
    throwIfAborted(signal, "File read cancelled.");
    await verifyWorkspaceRoot(workspace, signal);
    return { buffer, truncated };
  } finally {
    await closeForegroundResource(handle);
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

/** `stopped`: part of the tree was never looked at, so finding nothing proves nothing. */
function noMatches(stopped: boolean): string {
  return stopped ? "[no matches in the part searched]" : "[no matches]";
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

/** Every encoding below contains one of these; testing bytes avoids decoding ordinary files. */
const PRIVATE_KEY_MARKERS = ["PRIVATE KEY", '"private_key"', "PuTTY-User-Key-File-"].map((marker) =>
  Buffer.from(marker),
);

function containsPrivateKeyMaterial(buffer: Buffer): boolean {
  // Keep this check limited to unambiguous key encodings; ordinary source and
  // documentation may contain credential-shaped prose that must remain readable.
  if (!PRIVATE_KEY_MARKERS.some((marker) => buffer.includes(marker))) return false;
  const sample = buffer.toString("utf8");
  return (
    /-----BEGIN (?:[A-Z0-9]+ )*PRIVATE KEY-----/u.test(sample) ||
    /"private_key"\s*:\s*"-----BEGIN/u.test(sample) ||
    /-----BEGIN PGP PRIVATE KEY BLOCK-----/u.test(sample) ||
    /^PuTTY-User-Key-File-[123]:/mu.test(sample) ||
    /---- BEGIN SSH2 (?:ENCRYPTED )?PRIVATE KEY ----/u.test(sample)
  );
}

function rejectPrivateKeyMaterial(buffer: Buffer): void {
  if (containsPrivateKeyMaterial(buffer)) {
    throw new Error(
      "Reading credential files is disabled to keep workspace secrets out of model context.",
    );
  }
}

function rejectProtectedCredential(
  root: string,
  fullPath: string,
  suppliedPath: string,
  finalKind: ProtectedPathFinalKind = "unknown",
): void {
  const relative = path.relative(root, fullPath);
  if (
    isProtectedCredentialPath(relative, finalKind) ||
    (suppliedPath !== relative && isProtectedCredentialPath(suppliedPath, finalKind))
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
    case "terminal_panel":
      if (a.action === "open") {
        return "Open a new interactive shell session in the workspace terminal panel";
      }
      if (a.action === "read") {
        return `Read output from workspace terminal${typeof a.sessionId === "string" ? ` (${a.sessionId})` : ""}`;
      }
      if (a.action === "close") {
        return `Close workspace terminal (${String(a.sessionId ?? "?")}) and stop what runs in it`;
      }
      return `Send input to workspace terminal (${String(a.sessionId ?? "?")}): ${JSON.stringify(String(a.input ?? ""))}`;
    case "create_images_studio":
      return `Run Create Images Studio workflow ${String(a.workflowId ?? "?")} (may incur provider charges)`;
    case "aiden_manage_mcp":
      if (a.action === "test") {
        return `Test/reconnect MCP server ${String(a.serverId ?? "?")} (uses stored server credentials)`;
      }
      return `Manage MCP (${String(a.action ?? "?")})`;
    case "aiden_voice":
      if (a.action === "search_dictation_history") {
        const q =
          typeof a.query === "string" && a.query.trim()
            ? ` for ${JSON.stringify(a.query.trim())}`
            : "";
        return `Search global dictation history${q} (limit ${String(a.limit ?? 10)})`;
      }
      return `Voice control (${String(a.action ?? "?")})`;
    case "aiden_manage_chats": {
      const act = String(a.action ?? "?");
      if (act === "configure") {
        const parts = [
          typeof a.providerId === "string" && typeof a.model === "string"
            ? `model ${a.providerId}/${a.model}`
            : "",
          typeof a.thinkingLevel === "string" ? `thinking ${a.thinkingLevel}` : "",
        ].filter(Boolean);
        return `Configure chat ${typeof a.chatId === "string" ? a.chatId : "current"} (${parts.join(", ") || "settings"})`;
      }
      if (act === "rename") {
        return `Rename chat ${typeof a.chatId === "string" ? a.chatId : "current"} to ${JSON.stringify(String(a.title ?? ""))}`;
      }
      if (act === "fork") return `Fork chat ${String(a.chatId ?? "?")}`;
      if (act === "create") {
        return `Create new chat in current workspace${typeof a.title === "string" ? `: ${JSON.stringify(a.title)}` : ""}`;
      }
      return `Manage chats (${act})`;
    }
    case "aiden_git": {
      const act = String(a.action ?? "?");
      if (act === "push") {
        const details = [
          typeof a.branch === "string" && a.branch ? `branch ${a.branch}` : "",
          typeof a.remote === "string" && a.remote ? `remote ${a.remote}` : "",
          typeof a.expectedHead === "string" && a.expectedHead
            ? `head ${a.expectedHead.slice(0, 12)}`
            : "",
          a.setUpstream === true ? "set upstream" : "existing upstream only",
        ].filter(Boolean);
        return `Push git branch to remote (${details.join(", ")})`;
      }
      if (act === "commit") {
        const details = [
          a.stageAll === true ? "staging all changes" : "staged changes only",
          typeof a.branch === "string" && a.branch ? `branch ${a.branch}` : "",
        ].filter(Boolean);
        return `Commit git changes (${details.join(", ")}; runs repository hooks). Complete message (JSON-quoted): ${JSON.stringify(String(a.message ?? ""))}`;
      }
      if (act === "create_branch" || act === "checkout") {
        return `Git ${act.replace("_", " ")} (may run repository hooks): ${String(a.branch ?? "?")}`;
      }
      return `Git ${act}`;
    }
    case "pull_request": {
      const act = String(a.action ?? "?");
      if (act === "merge" || act === "enable_auto_merge") {
        return `${act === "enable_auto_merge" ? "Enable auto-merge" : "Merge"} PR #${String(a.pullNumber ?? "?")} (${String(a.method ?? "squash")}, head ${String(a.expectedHeadSha ?? "?")})`;
      }
      if (act === "create") {
        const flags = [
          typeof a.base === "string" ? `base ${a.base}` : "",
          a.draft === true ? "draft" : "",
        ]
          .filter(Boolean)
          .join(", ");
        return `Create pull request${flags ? ` (${flags})` : ""}: ${String(a.title ?? "?")}`;
      }
      if (act === "rerun_failed") return `Rerun failed CI jobs for run ${String(a.runId ?? "?")}`;
      if (act === "reply_thread") {
        return `Reply to ${a.isHumanThread ? "human " : ""}PR review thread ${String(a.threadId ?? "?")}: ${JSON.stringify(String(a.body ?? "").slice(0, 500))}`;
      }
      if (act === "resolve_thread") {
        return `Resolve ${a.isHumanThread ? "human " : ""}PR review thread ${String(a.threadId ?? "?")}`;
      }
      return `Pull request ${act}`;
    }
    case "aiden_bots": {
      const act = String(a.action ?? "?");
      if (act === "message") {
        return `Send message to Bot ${String(a.botId ?? "?")}. Complete text (JSON-quoted): ${JSON.stringify(String(a.text ?? ""))}`;
      }
      if (act === "resume") return `Unpause / resume Bot ${String(a.botId ?? "?")}`;
      return `Bot ${act}`;
    }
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

async function formatWorkspacePdfReadResult(
  filePath: string,
  buffer: Buffer,
  truncated: boolean,
): Promise<AgentToolResult<null>> {
  const name = path.basename(filePath);
  if (truncated) {
    throw new Error(
      `${name} is too large to read as a PDF (max ${MAX_PDF_BYTES / 1024 / 1024} MB).`,
    );
  }
  const extracted = await extractPdfTextIsolated(buffer);
  return textResult(formatExtractedPdfForPrompt(name, extracted));
}

const READ_FILE_DESCRIPTION =
  "Read a UTF-8 text file or extract text from a PDF file in the workspace folder. Paths are relative to the folder root. For part of a large file, pass offset and limit; those lines come back as `<line number><tab><text>`.";
const READ_FILE_PARAMETERS = Type.Object({
  path: Type.String({ description: "File path relative to the workspace folder." }),
  offset: Type.Optional(
    Type.Integer({ minimum: 1, description: "First line to read, counted from 1." }),
  ),
  limit: Type.Optional(Type.Integer({ minimum: 1, description: "Number of lines to read." })),
});

function requestedLineRange(params: unknown): LineRange | undefined {
  const { offset, limit } = params as { offset?: number; limit?: number };
  return offset === undefined && limit === undefined ? undefined : { offset: offset ?? 1, limit };
}

function renderFileRead(buffer: Buffer, truncated: boolean, range: LineRange | undefined): string {
  if (range) return readLineRange(buffer, truncated, range, MAX_READ_BYTES);
  if (truncated) return describeTruncatedRead(buffer);
  return buffer.toString("utf8") || "[empty file]";
}

function makeSubagentReadFile(workspace: WorkspaceRootGuard): AgentTool {
  return {
    name: "read_file",
    label: "Read File",
    description: READ_FILE_DESCRIPTION,
    parameters: READ_FILE_PARAMETERS,
    execute: async (_id, params, signal): Promise<AgentToolResult<null>> => {
      const { path: p } = params as { path: string };
      const range = requestedLineRange(params);
      const lexical = resolveInRoot(workspace.lexical, p);
      const realRoot = await verifyWorkspaceRoot(workspace, signal);
      rejectProtectedCredential(realRoot, lexical, p, "file");
      const isPdfPath = path.extname(p).toLowerCase() === ".pdf";
      const { buffer, truncated } = await readBoundedVerifiedFile(
        workspace,
        realRoot,
        lexical,
        p,
        isPdfPath ? MAX_PDF_BYTES : range ? MAX_RANGED_READ_BYTES : MAX_READ_BYTES,
        signal,
      );
      if (isPdfPath || isPdfMagicBytes(buffer)) {
        if (!isPdfPath && truncated) {
          const fullPdf = await readBoundedVerifiedFile(
            workspace,
            realRoot,
            lexical,
            p,
            MAX_PDF_BYTES,
            signal,
          );
          return formatWorkspacePdfReadResult(p, fullPdf.buffer, fullPdf.truncated);
        }
        if (!isPdfPath && buffer.length > MAX_PDF_BYTES) {
          return formatWorkspacePdfReadResult(p, buffer, true);
        }
        return formatWorkspacePdfReadResult(p, buffer, truncated);
      }
      rejectPrivateKeyMaterial(buffer);
      return textResult(renderFileRead(buffer, truncated, range));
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
    const verified = await fs.realpath(full);
    throwIfAborted(signal, "File read cancelled.");
    // The same path was already accepted above; the read fence may look at the file, so it runs again.
    if (verified !== canonical) {
      assertRealPathInRoot(root, verified, full);
      rejectEnvironmentSecret(root, verified);
    }
    await workspace.assertReadPath?.(verified);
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

function searchEntryLimit(workspace: WorkspaceRootGuard): number {
  return workspace.testObserver?.maxSearchEntries ?? MAX_SEARCH_ENTRIES;
}

function grepByteLimit(workspace: WorkspaceRootGuard): number {
  return workspace.testObserver?.maxGrepBytes ?? MAX_GREP_BYTES;
}

function parentScanBudget(): ParentScanBudget {
  return {
    entries: 0,
    bytes: 0,
    deadline: Date.now() + SEARCH_BUDGET_MS,
    stopped: false,
    warnings: new Set(),
  };
}

function parentScanStopped(budget: ParentScanBudget, signal?: AbortSignal): boolean {
  throwIfAborted(signal, "File search cancelled.");
  if (Date.now() >= budget.deadline) {
    budget.stopped = true;
    budget.warnings.add(`… [search stopped after ${SEARCH_BUDGET_MS} ms]`);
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
  const maxEntries = searchEntryLimit(workspace);
  const remainingBudget = Math.max(0, maxEntries - budget.entries);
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
      if (budget.entries >= maxEntries) {
        budget.stopped = true;
        budget.warnings.add(`… [scan stopped after ${maxEntries} entries]`);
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

function validateSearchPattern(pattern: string): void {
  if (typeof pattern !== "string" || pattern.length > MAX_SEARCH_PATTERN_CHARS) {
    throw new Error(`Search pattern must be at most ${MAX_SEARCH_PATTERN_CHARS} characters.`);
  }
}

function makeParentReadFile(workspace: WorkspaceRootGuard): AgentTool {
  return {
    name: "read_file",
    label: "Read File",
    description: "Read a file (optional offset/limit) or list a directory.",
    parameters: Type.Object({
      path: Type.String(),
      offset: Type.Optional(Type.Integer({ minimum: 1, description: "1-based start line." })),
      limit: Type.Optional(Type.Integer({ minimum: 1, description: "Max lines to read." })),
    }),
    execute: async (_id, params, signal): Promise<AgentToolResult<null>> => {
      const { path: p } = params as { path: string };
      const range = requestedLineRange(params);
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
      const isPdfPath = path.extname(p).toLowerCase() === ".pdf";
      const { buffer, truncated } = await readParentFile(
        workspace,
        realRoot,
        full,
        isPdfPath ? MAX_PDF_BYTES : range ? MAX_RANGED_READ_BYTES : MAX_READ_BYTES,
        signal,
      );
      if (isPdfPath || isPdfMagicBytes(buffer)) {
        if (!isPdfPath && truncated) {
          const fullPdf = await readParentFile(workspace, realRoot, full, MAX_PDF_BYTES, signal);
          return formatWorkspacePdfReadResult(p, fullPdf.buffer, fullPdf.truncated);
        }
        if (!isPdfPath && buffer.length > MAX_PDF_BYTES) {
          return formatWorkspacePdfReadResult(p, buffer, true);
        }
        return formatWorkspacePdfReadResult(p, buffer, truncated);
      }
      return textResult(renderFileRead(buffer, truncated, range));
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
      const { root, full } = await resolveExistingInRoot(workspace, p, signal);
      assertAgentMayWriteConfigPath(p, full);
      const hunks = normalizeEditHunks(params);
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
        const suppressDiff =
          isEnvironmentSecretPath(relativePath) ||
          isEnvironmentSecretPath(p) ||
          isProtectedCredentialPath(relativePath, "file") ||
          isProtectedCredentialPath(p, "file") ||
          containsPrivateKeyMaterial(source) ||
          containsPrivateKeyMaterial(updatedBytes) ||
          (workspace.assertReadPath
            ? await Promise.resolve()
                .then(() => workspace.assertReadPath!(full))
                .then(
                  () => false,
                  () => true,
                )
            : false);
        const diff = suppressDiff ? "" : compactEditDiffSnippet(original, updated);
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

function makeSubagentGlob(guard: WorkspaceRootGuard): AgentTool {
  const root = guard.lexical;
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
      const workspace = withSharedRootChecks(guard);
      try {
        const matches: string[] = [];
        let matchTruncated = false;
        let traversalTruncated = false;
        let skippedInputs = false;
        let visited = 0;
        let timedOut = false;
        const maxEntries = searchEntryLimit(workspace);
        const deadline = Date.now() + SEARCH_BUDGET_MS;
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
          const remainingEntryBudget = maxEntries - visited;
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
            if (Date.now() >= deadline) {
              timedOut = true;
              break traversal;
            }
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
          warnings.push(`… [truncated after ${maxEntries} entries]`);
        }
        if (timedOut) warnings.push(`… [truncated after ${SEARCH_BUDGET_MS} ms]`);
        if (skippedInputs) {
          warnings.push(
            "… [search incomplete: linked, protected, ignored, unreadable, or non-regular paths skipped]",
          );
        }
        return textResult(
          formatBoundedSearchResult(matches, noMatches(traversalTruncated || timedOut), warnings),
        );
      } finally {
        releaseSafeRegex(matcher);
      }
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
      validateSearchPattern(pattern);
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
              if (budget.entries >= searchEntryLimit(workspace)) {
                budget.stopped = true;
                budget.warnings.add(
                  `… [scan stopped after ${searchEntryLimit(workspace)} entries]`,
                );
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
        budget.stopped = true;
        budget.warnings.add(`… [search stopped after ${SEARCH_BUDGET_MS} ms]`);
      }
      await verifyWorkspaceRoot(workspace, signal);
      return textResult(
        formatBoundedSearchResult([...matches].sort(), noMatches(budget.stopped), [
          ...budget.warnings,
        ]),
      );
    },
  };
}

interface PendingGrepItem {
  full: string;
  kind: "dir" | "file" | "unknown";
}

const MAX_UNSEARCHED_NAMES = 8;
const SEARCH_THE_REST = "… [set path to a subdirectory to search the rest]";

/** Names what a stopped search did not finish, so the next one can go there. */
function describeUnsearched(
  root: string,
  start: string,
  pending: readonly PendingGrepItem[],
): string {
  const depth = (relative: string) => relative.split(path.sep).length;
  const places = new Set<string>();
  for (const { full, kind } of pending) {
    if (full === start) continue;
    const folder = kind === "dir" ? full : path.dirname(full);
    // Naming the folder just searched would not narrow the next search.
    places.add(
      folder === start ? path.relative(root, full) : `${path.relative(root, folder)}${path.sep}`,
    );
  }
  if (places.size === 0) return SEARCH_THE_REST;
  const sorted = [...places].sort(
    (left, right) => depth(left) - depth(right) || (left < right ? -1 : 1),
  );
  const more = sorted.length - MAX_UNSEARCHED_NAMES;
  return `… [not fully searched: ${sorted.slice(0, MAX_UNSEARCHED_NAMES).join(", ")}${more > 0 ? ` and ${more} more` : ""}; set path to search one]`;
}

/** Files to read at once: as many as could all be full size without passing the byte limit. */
function grepBatchSize(remainingBytes: number): number {
  return Math.min(
    READ_BATCH_CONCURRENCY,
    Math.max(1, Math.floor(remainingBytes / GREP_BATCH_RESERVATION_BYTES)),
  );
}

/** Text tested with one RE2 call, and the most done between two checks of the clock. */
const RE2_BLOCK_CHARS = 16 * 1024;
/** RE2 runs on the main thread, so a search hands it back this often. */
const MAIN_THREAD_SLICE_MS = 10;

/**
 * Whether a pattern that matches one line also matches any text containing that
 * line. In multiline mode only absolute anchors and inline flags can break that.
 */
function canTestWholeBlocks(pattern: string): boolean {
  return !/\\[Az]|\(\?(?!:|P?<)/.test(pattern);
}

async function grepSubagentTree(
  workspace: WorkspaceRootGuard,
  root: string,
  start: PendingGrepItem,
  pattern: string,
  re: RE2Matcher,
  signal?: AbortSignal,
): Promise<string> {
  const mayMatch = literalPrefilter(pattern);
  const testBlocks = canTestWholeBlocks(pattern);
  const entryLimit = searchEntryLimit(workspace);
  const byteLimit = grepByteLimit(workspace);
  const deadline = Date.now() + SEARCH_BUDGET_MS;
  const out: string[] = [];
  const warnings: string[] = [];
  let visited = 0;
  let bytesRead = 0;
  let stopped = false;
  let matchLimited = false;
  let skippedInputs = false;
  let sliceStart = performance.now();

  const stop = (reason: string) => {
    stopped = true;
    warnings.push(`… [truncated ${reason}]`);
  };
  const timedOut = (): boolean => {
    throwIfAborted(signal, "File search cancelled.");
    if (!stopped && Date.now() >= deadline) stop(`after ${SEARCH_BUDGET_MS} ms`);
    return stopped;
  };
  /** A path that cannot be read is skipped, but only while the root itself is unchanged. */
  const skipUnreadable = async () => {
    throwIfAborted(signal, "File search cancelled.");
    await verifyWorkspaceRoot(workspace, signal);
    skippedInputs = true;
  };

  /** Sorted entries; undefined when the folder does not fit in the entry limit. */
  const readFolder = async (full: string): Promise<Dirent[] | undefined> => {
    const entries: Dirent[] = [];
    try {
      for await (const entry of await openVerifiedDirectory(workspace, full, signal)) {
        if (timedOut()) return undefined;
        // Preserve prior deterministic results instead of retaining whichever
        // names the filesystem happened to enumerate first.
        if (visited + entries.length >= entryLimit) return undefined;
        entries.push(entry);
      }
    } catch {
      await skipUnreadable();
      return [];
    }
    visited += entries.length;
    return entries.sort(compareEntryNames);
  };

  const classify = (folder: string, entry: Dirent): PendingGrepItem | undefined => {
    const kind = entry.isDirectory() ? "dir" : entry.isFile() ? "file" : undefined;
    const full = path.join(folder, entry.name);
    const skipped =
      kind === undefined ||
      (kind === "dir" && SKIP_DIRS.has(entry.name)) ||
      isProtectedCredentialPath(path.relative(root, full), kind === "dir" ? "directory" : "file");
    if (skipped) skippedInputs = true;
    return skipped ? undefined : { full, kind };
  };

  const readCandidate = async (full: string) => {
    try {
      await workspace.testObserver?.beforeEntryAccess?.(full);
      const limit = Math.min(MAX_GREP_FILE_BYTES, byteLimit - bytesRead);
      const relative = path.relative(root, full);
      const read = await readBoundedVerifiedFile(workspace, root, full, relative, limit, signal);
      const { buffer, truncated } = read;
      let text: string | undefined;
      if (!truncated && !isBinarySample(buffer) && mayMatch(buffer)) {
        rejectPrivateKeyMaterial(buffer);
        text = buffer.toString("utf8");
      }
      return { bytes: buffer.length, relative, truncated, text };
    } catch {
      await skipUnreadable();
      return undefined;
    }
  };

  /** False when the search has to stop inside this text. */
  const matchText = async (relative: string, text: string): Promise<boolean> => {
    let lineNumber = 0;
    for (let from = 0; from < text.length; ) {
      if (performance.now() - sliceStart > MAIN_THREAD_SLICE_MS) {
        await yieldToEventLoop();
        sliceStart = performance.now();
      }
      if (timedOut()) return false;
      const newline = text.indexOf("\n", from + RE2_BLOCK_CHARS);
      const to = newline === -1 ? text.length : newline + 1;
      const block = text.slice(from, to);
      const lines = textLines(block);
      if (!testBlocks || re.test(block)) {
        for (const [index, line] of lines.entries()) {
          if (!re.test(line)) continue;
          if (out.length >= MAX_GREP_MATCHES) {
            matchLimited = true;
            stop(`at ${MAX_GREP_MATCHES} matches`);
            return false;
          }
          out.push(`${relative}:${lineNumber + index + 1}: ${line.trim().slice(0, 200)}`);
        }
      }
      lineNumber += lines.length;
      from = to;
    }
    return true;
  };

  // A stack: the end is searched next, and whatever is left was never searched.
  const pending: PendingGrepItem[] = [start];
  let entriesExhausted = false;
  while (pending.length > 0 && !entriesExhausted && !timedOut()) {
    const remainingBytes = byteLimit - bytesRead;
    if (remainingBytes <= 0) {
      stop(`after ${byteLimit} bytes`);
      break;
    }
    // Opening folders until a batch is full keeps reads parallel across small folders.
    const batch: PendingGrepItem[] = [];
    while (pending.length > 0 && batch.length < grepBatchSize(remainingBytes) && !timedOut()) {
      const item = pending.pop()!;
      if (item.kind === "file") {
        batch.push(item);
        continue;
      }
      const entries = await readFolder(item.full);
      if (!entries) {
        pending.push(item);
        entriesExhausted = !stopped;
        break;
      }
      // Reverse push preserves the sorted depth-first order.
      for (const entry of entries.reverse()) {
        const child = classify(item.full, entry);
        if (child) pending.push(child);
      }
    }
    if (timedOut()) {
      pending.push(...batch);
      break;
    }
    const reads = await Promise.all(batch.map(({ full }) => readCandidate(full)));
    for (const [index, read] of reads.entries()) {
      if (!read) continue;
      bytesRead += read.bytes;
      if (read.truncated && remainingBytes < MAX_GREP_FILE_BYTES) stop(`after ${byteLimit} bytes`);
      else if (read.truncated) skippedInputs = true;
      if (timedOut() || (read.text && !(await matchText(read.relative, read.text)))) {
        pending.push(...batch.slice(index));
        break;
      }
    }
  }
  if (entriesExhausted && !stopped) stop(`after ${entryLimit} entries`);
  if (stopped && !matchLimited) warnings.push(describeUnsearched(root, start.full, pending));
  if (skippedInputs) {
    warnings.push(
      "… [search incomplete: hidden, linked, oversized, unreadable, or non-regular paths skipped]",
    );
  }
  return formatBoundedSearchResult(out, noMatches(stopped), warnings);
}

const GREP_PATH_PARAMETER = Type.Optional(
  Type.String({ description: "Folder or file to limit the search to (default root)." }),
);

function makeSubagentGrep(workspace: WorkspaceRootGuard): AgentTool {
  return {
    name: "grep",
    label: "Search Files",
    description:
      "Search the workspace folder for lines matching a regular expression. Returns file:line: match, capped at 200 hits. A search that stops early says what it did not reach.",
    parameters: Type.Object({
      pattern: Type.String({
        maxLength: MAX_SEARCH_PATTERN_CHARS,
        description: "RE2 regular expression to search for.",
      }),
      path: GREP_PATH_PARAMETER,
    }),
    execute: async (_id, params, signal): Promise<AgentToolResult<null>> => {
      const { pattern, path: p } = params as { pattern: string; path?: string };
      throwIfAborted(signal, "File search cancelled.");
      validateSearchPattern(pattern);
      let re: RE2Matcher;
      try {
        re = await compileSafeRegex(pattern, "um", signal);
      } catch (e) {
        throwIfAborted(signal, "File search cancelled.");
        throw new Error(
          `Invalid RE2 regular expression: ${e instanceof Error ? e.message : String(e)}`,
        );
      }
      try {
        const search = withSharedRootChecks(workspace);
        const { root, full } = await resolveExistingInRoot(search, p ?? ".", signal);
        const isFile = (await fs.stat(full)).isFile();
        rejectProtectedCredential(root, full, p ?? ".", isFile ? "file" : "directory");
        const start: PendingGrepItem = { full, kind: isFile ? "file" : "dir" };
        return textResult(await grepSubagentTree(search, root, start, pattern, re, signal));
      } finally {
        releaseSafeRegex(re);
      }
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
      "Search the workspace folder for lines matching a JavaScript regular expression. Returns file:line: match, capped at 200 hits. Skips hidden, dependency and build folders unless path names one. A search that stops early says what it did not reach.",
    parameters: Type.Object({
      pattern: Type.String({
        maxLength: MAX_SEARCH_PATTERN_CHARS,
        description: "Regular expression to search for (supports leading (?i)/(?m)/(?s)).",
      }),
      path: GREP_PATH_PARAMETER,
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
      validateSearchPattern(pattern);
      if (glob !== undefined) validateSearchPattern(glob);
      const { source: regexSource, flags: regexFlags } = parseGrepPattern(pattern, ignore_case);
      const matchesGlob = glob && glob.trim() ? compileParentGrepGlob(glob.trim()) : undefined;
      const contextLines =
        typeof context === "number" && Number.isInteger(context) && context > 0
          ? Math.min(context, 10)
          : 0;
      const budget = parentScanBudget();
      const search = withSharedRootChecks(workspace);
      const { root, full: start } = await resolveExistingInRoot(search, p ?? ".", signal);
      const out: string[] = [];
      const byteLimit = grepByteLimit(search);
      const mayMatch = regexFlags.includes("i") ? () => true : literalPrefilter(regexSource);
      let matchCount = 0;
      let matchLimited = false;
      // A stack: the end is searched next, and whatever is left was never searched.
      const pending: PendingGrepItem[] = [{ full: start, kind: "unknown" }];
      /** Files taken off the stack but not known to be searched yet. */
      let batch: PendingGrepItem[] = [];
      const searchedThrough = (full: string) => {
        batch = batch.slice(batch.findIndex((file) => file.full === full) + 1);
      };

      const skipUnreadable = async (error: unknown) => {
        if (error instanceof ForegroundReadCleanupError) throw error;
        throwIfAborted(signal, "File search cancelled.");
        await verifyWorkspaceRoot(search, signal);
        budget.warnings.add("… [search incomplete: unreadable or changed paths skipped]");
      };

      /** Replaces a folder, or an entry of unknown type, with what it holds. */
      const expand = async ({ full, kind }: PendingGrepItem): Promise<void> => {
        try {
          if (kind === "unknown") {
            const stat = await fs.lstat(full);
            if (stat.isFile()) pending.push({ full, kind: "file" });
            if (!stat.isDirectory()) return;
          }
          const entries = await parentDirectoryEntries(search, full, budget, signal);
          if (budget.stopped) {
            pending.push({ full, kind: "dir" });
            return;
          }
          // Reverse push preserves the sorted depth-first order.
          for (const entry of entries.reverse()) {
            if (entry.name.startsWith(".") || entry.isSymbolicLink()) continue;
            if (entry.isDirectory() && SKIP_DIRS.has(entry.name)) continue;
            pending.push({
              full: path.join(full, entry.name),
              kind: entry.isDirectory() ? "dir" : entry.isFile() ? "file" : "unknown",
            });
          }
        } catch (error) {
          await skipUnreadable(error);
        }
      };

      /** The file's text when it can hold a match; undefined when there is nothing to test. */
      const readCandidate = async (full: string, remaining: number) => {
        try {
          const stat = await fs.lstat(full);
          if (!stat.isFile()) return undefined;
          const limit = Math.min(MAX_GREP_FILE_BYTES, remaining - 1);
          const read =
            stat.size > MAX_GREP_FILE_BYTES
              ? undefined
              : await readParentFile(search, root, full, limit, signal, (bytes) => {
                  budget.bytes += bytes;
                });
          if (read?.truncated && limit < MAX_GREP_FILE_BYTES) {
            budget.stopped = true;
            budget.warnings.add(`… [scan stopped after ${byteLimit} bytes]`);
          } else if (!read || read.truncated) {
            budget.warnings.add("… [search incomplete: oversized files skipped]");
          } else if (!isBinarySample(read.buffer) && mayMatch(read.buffer)) {
            return { full, text: read.buffer.toString("utf8") };
          }
        } catch (error) {
          await skipUnreadable(error);
        }
        return undefined;
      };

      try {
        await withCodingToolMatcher(
          "grep",
          regexSource,
          budget.deadline,
          signal,
          async (match) => {
            let entriesExhausted = false;
            while (pending.length > 0 && !entriesExhausted && !parentScanStopped(budget, signal)) {
              const remaining = byteLimit - budget.bytes;
              if (remaining <= 1) {
                budget.stopped = true;
                budget.warnings.add(`… [scan stopped after ${byteLimit} bytes]`);
                break;
              }
              // Opening folders until a batch is full keeps reads parallel across small folders.
              batch = [];
              let globChecks = 0;
              while (
                pending.length > 0 &&
                batch.length < grepBatchSize(remaining) &&
                !parentScanStopped(budget, signal)
              ) {
                if (++globChecks % 64 === 0 && parentScanStopped(budget, signal)) break;
                const item = pending.pop()!;
                if (item.kind === "file") {
                  if (matchesGlob) {
                    const relPosix = path.relative(root, item.full).split(path.sep).join("/");
                    if (!matchesGlob(relPosix)) continue;
                  }
                  batch.push(item);
                } else await expand(item);
              }
              // The entry limit ends the walk, but files already found are still searched.
              if (budget.stopped && Date.now() < budget.deadline) {
                entriesExhausted = true;
                budget.stopped = false;
              }
              const files = budget.stopped
                ? []
                : await Promise.all(batch.map(({ full }) => readCandidate(full, remaining)));
              if (parentScanStopped(budget, signal)) {
                pending.push(...batch);
                break;
              }
              const candidates = files.filter((file) => file !== undefined);
              for (let from = 0, to = 0; from < candidates.length && !matchLimited; from = to) {
                let size = 0;
                do size += candidates[to++]!.text.length;
                while (
                  to < candidates.length &&
                  size + candidates[to]!.text.length <= MAX_GREP_STEP_CHARS
                );
                const step = candidates.slice(from, to);
                const hits: CodingGrepHit[] = [];
                try {
                  await match(
                    step.map(({ text }) => text),
                    MAX_GREP_MATCHES + 1 - matchCount,
                    hits,
                  );
                  searchedThrough(step[step.length - 1]!.full);
                } finally {
                  const usable = hits.slice(0, Math.max(0, MAX_GREP_MATCHES - matchCount));
                  if (hits.length > usable.length) {
                    matchLimited = true;
                    budget.stopped = true;
                    budget.warnings.add(`… [truncated at ${MAX_GREP_MATCHES} matches]`);
                  }
                  matchCount += usable.length;
                  if (contextLines === 0) {
                    for (const { text, line, preview } of usable) {
                      out.push(`${path.relative(root, step[text]!.full)}:${line}: ${preview}`);
                    }
                  } else if (usable.length > 0) {
                    const perFile = new Map<number, number[]>();
                    for (const { text, line } of usable) {
                      const list = perFile.get(text) ?? [];
                      list.push(line - 1);
                      perFile.set(text, list);
                    }
                    for (const [textIdx, matchedLines] of perFile) {
                      const candidate = step[textIdx]!;
                      const relPath = path.relative(root, candidate.full);
                      const fileLines = textLines(candidate.text);
                      const matchSet = new Set(matchedLines);
                      const included = new Set<number>();
                      for (const lineIndex of matchedLines) {
                        const lo = Math.max(0, lineIndex - contextLines);
                        const hi = Math.min(fileLines.length - 1, lineIndex + contextLines);
                        for (let idx = lo; idx <= hi; idx++) included.add(idx);
                      }
                      const sorted = [...included].sort((a, b) => a - b);
                      let prevLine: number | undefined;
                      for (const lineIndex of sorted) {
                        if (prevLine !== undefined && lineIndex > prevLine + 1) out.push("--");
                        const trimmed = fileLines[lineIndex]!.trim().slice(0, 200);
                        out.push(
                          matchSet.has(lineIndex)
                            ? `${relPath}:${lineIndex + 1}: ${trimmed}`
                            : `${relPath}-${lineIndex + 1}- ${trimmed}`,
                        );
                        prevLine = lineIndex;
                      }
                    }
                  }
                  if (hits.length > 0) searchedThrough(step[hits[hits.length - 1]!.text]!.full);
                }
              }
            }
            if (entriesExhausted) budget.stopped = true;
          },
          regexFlags,
        );
      } catch (error) {
        if (!(error instanceof CodingToolMatchTimeout)) throw error;
        budget.stopped = true;
        budget.warnings.add(`… [search stopped after ${SEARCH_BUDGET_MS} ms]`);
        pending.push(...batch);
      }
      if (budget.stopped && !matchLimited)
        budget.warnings.add(describeUnsearched(root, start, pending));
      await verifyWorkspaceRoot(search, signal);
      return textResult(
        formatBoundedSearchResult(out, noMatches(budget.stopped), [...budget.warnings]),
      );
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
  /** `run_command`'s limit when a host sets its own; the model is then told it. Unset, the fixed limit applies. */
  commandTimeoutMs?: number;
  /** Kill a command still running when this process exits, for a host that can be made to exit at once. */
  killCommandsOnExit?: boolean;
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
  /** Stable owner key for per-owner stuck-read fencing in ForegroundReadOperations. */
  ownerKey?: string;
  /** Optional test seam to inject an isolated ForegroundReadOperations instance. */
  foregroundReads?: ForegroundReadOperations;
  /** Optional test seam to shorten the 60-second read timeout. */
  readTimeoutMs?: number;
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

function commandLimitNote(timeoutMs: number | undefined): string {
  if (timeoutMs === undefined) return "";
  const seconds = Math.round(timeoutMs / 1000);
  return ` A command is stopped after ${seconds} second${seconds === 1 ? "" : "s"}.`;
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
    description:
      "Run a shell command in the workspace folder." + commandLimitNote(options.commandTimeoutMs),
    parameters,
    execute: async (_id, params, signal, onUpdate): Promise<AgentToolResult<null>> => {
      const { command, description } = params as { command: string; description?: string };
      if (signal?.aborted) {
        throw signal.reason instanceof Error ? signal.reason : new Error("Command cancelled.");
      }
      await verifyWorkspaceRoot(workspace, signal);
      const leftovers = options.leftovers?.begin();
      let pendingChunks: ToolOutputChunk[] = [];
      let flushTimer: ReturnType<typeof setTimeout> | undefined;
      let lastEmitAt = 0;
      const emitPendingOutput = () => {
        if (flushTimer !== undefined) {
          clearTimeout(flushTimer);
          flushTimer = undefined;
        }
        if (!onUpdate || pendingChunks.length === 0 || signal?.aborted) {
          pendingChunks = [];
          return;
        }
        const chunks = compactToolOutputChunks(pendingChunks, MAX_TOOL_OUTPUT_DELTA_CHARS);
        pendingChunks = [];
        if (chunks.length === 0) return;
        lastEmitAt = Date.now();
        const details: ShellOutputDeltaDetails = { kind: "shell_output_delta", chunks };
        const text = chunks.map((chunk) => chunk.text).join("");
        onUpdate({
          content: [{ type: "text", text }],
          details: details as unknown as null,
        });
      };
      const handleLiveOutput = onUpdate
        ? (chunk: ToolOutputChunk) => {
            if (!chunk.text || signal?.aborted) return;
            pendingChunks.push(chunk);
            if (pendingChunks.length > 32) {
              pendingChunks = compactToolOutputChunks(pendingChunks, MAX_TOOL_OUTPUT_DELTA_CHARS);
            }
            const elapsed = Date.now() - lastEmitAt;
            if (flushTimer === undefined && elapsed >= LIVE_OUTPUT_THROTTLE_MS) {
              emitPendingOutput();
              return;
            }
            if (flushTimer === undefined) {
              flushTimer = setTimeout(
                emitPendingOutput,
                Math.max(0, LIVE_OUTPUT_THROTTLE_MS - elapsed),
              );
              flushTimer.unref?.();
            }
          }
        : undefined;
      try {
        if (leftovers?.signal)
          signal = signal ? AbortSignal.any([signal, leftovers.signal]) : leftovers.signal;
        const streamRedactors = onUpdate
          ? {
              stdout: new CommandOutputRedactor(),
              stderr: new CommandOutputRedactor(),
            }
          : null;
        const result = await runBoundedShellCommand({
          command,
          cwd: root,
          env: { ...runCommandEnv(options, agentShellCommandEnvironment()), ...leftovers?.env },
          timeoutMs: options.commandTimeoutMs ?? COMMAND_TIMEOUT_MS,
          maxOutputBytes: MAX_COMMAND_OUTPUT_BYTES,
          signal,
          ...(onUpdate && streamRedactors
            ? {
                onChunk: ({ stream, text }) => {
                  const redacted = streamRedactors[stream].push(text);
                  if (redacted.kind === "noop") return;
                  handleLiveOutput?.({ stream, text: redacted.text });
                  onUpdate({
                    content: [{ type: "text", text: redacted.text }],
                    details: {
                      kind: "command_output_chunk",
                      stream,
                      text: redacted.text,
                      redacted: true,
                      ...(redacted.kind === "rewrite_suffix"
                        ? { replaceTailChars: redacted.removeChars }
                        : {}),
                    },
                  });
                },
              }
            : {}),
          ...(leftovers ? { releaseLeftoversAfterMs: LEFTOVER_RELEASE_MS } : {}),
          killOnExit: options.killCommandsOnExit,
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
        if (flushTimer !== undefined) {
          clearTimeout(flushTimer);
          flushTimer = undefined;
        }
        pendingChunks = [];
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

type ForegroundReadScopeOptions = Pick<
  CodingToolOptions,
  "ownerKey" | "foregroundReads" | "readTimeoutMs"
>;

function withForegroundReadScope(
  tool: AgentTool,
  options: ForegroundReadScopeOptions = {},
): AgentTool {
  const scope = options.foregroundReads ?? sharedForegroundReads;
  const isReadFile = tool.name === "read_file";
  const readTimeoutMs = options.readTimeoutMs ?? READ_FILE_TIMEOUT_MS;
  return {
    ...tool,
    execute: (id, params, signal, onUpdate) =>
      scope.run(
        signal,
        isReadFile ? readTimeoutMs : SEARCH_DEADLINE_MS,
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
        isReadFile
          ? () => {
              throw new Error(
                `Timed out reading file after ${Math.round(readTimeoutMs / 1000)} seconds; the file did not open in time.`,
              );
            }
          : () => textResult(`… [search stopped after ${SEARCH_DEADLINE_MS} ms]`),
        { ownerKey: options.ownerKey },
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
          declarePiRuntimeReplay(
            withForegroundReadScope(makeParentListDir(workspace), options),
            "safe",
          ),
          declarePiRuntimeReplay(
            withForegroundReadScope(makeParentGlob(workspace), options),
            "safe",
          ),
          declarePiRuntimeReplay(
            withForegroundReadScope(makeParentGrep(workspace), options),
            "safe",
          ),
        ];
  return [
    declarePiRuntimeReplay(withForegroundReadScope(makeParentReadFile(workspace), options), "safe"),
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
  options: ForegroundReadScopeOptions = {},
): AgentTool[] {
  const workspace = pinWorkspaceRoot(root, testObserver);
  const permitted = new Set(allowed);
  const tools: AgentTool[] = [];
  if (permitted.has("read_file")) {
    tools.push(withForegroundReadScope(makeSubagentReadFile(workspace), options));
  }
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
