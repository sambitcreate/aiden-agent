// Deterministic Workspace LSP Pre-Pass IO Runner (Track B, Slice B3).
//
// Electron-free stdio JSON-RPC 2.0 client for `typescript-language-server`.
// - ZERO auto-install, ZERO `npx`/`npm exec`, ZERO network access.
// - Resolves ONLY `<workspaceRoot>/node_modules/.bin/typescript-language-server`
//   (verified strictly inside `<realWorkspaceRoot>/node_modules/`) or an already
//   installed binary on FIXED_LSP_STANDARD_PATH.
// - Spawns with `shell: false`, `detached: true` (POSIX process group),
//   scrubbed minimal `env`, and an ephemeral `0o700` temp `HOME` cleaned up in `finally`.
// - Reads ONLY canonical committed `changedFiles` with `O_NOFOLLOW`, pinned
//   workspace containment, <= 32 files, and <= 200 KiB per file.
// - Enforces strict JSON-RPC framing DoS bounds and `SIGTERM` (250 ms) ->
//   `SIGKILL` (750 ms) process-group cleanup.

import { spawn, type ChildProcessWithoutNullStreams } from "node:child_process";
import { constants as fsConstants, promises as fs } from "node:fs";
import os from "node:os";
import path from "node:path";
import { pathToFileURL } from "node:url";
import { subagentLspPrepassEnabled } from "../feature-flag.js";
import {
  canonicalLspRelativePath,
  LSP_PREPASS_TIMEOUT_MS,
  lspLanguageIdForPath,
  MAX_LSP_FILE_BYTES,
  MAX_LSP_FILES,
  SubagentDiagnosticLedger,
  type RawLspDiagnostic,
  type SubagentLspFinding,
} from "./lsp-prepass-core.js";

export const FIXED_LSP_STANDARD_DIRS: readonly string[] = [
  "/opt/homebrew/bin",
  "/usr/local/bin",
  "/usr/bin",
  "/bin",
];
export const FIXED_LSP_STANDARD_PATH = FIXED_LSP_STANDARD_DIRS.join(":");

export const MAX_LSP_HEADER_BYTES = 8 * 1024;
export const MAX_LSP_MESSAGE_BYTES = 1 * 1024 * 1024;
export const MAX_LSP_TOTAL_STDOUT_BYTES = 4 * 1024 * 1024;
export const MAX_LSP_STDERR_BYTES = 8 * 1024;

const LSP_BINARY_NAME = "typescript-language-server";
const LSP_SHUTDOWN_RPC_GRACE_MS = 250;
const LSP_EXIT_GRACE_MS = 150;
const LSP_SIGTERM_GRACE_MS = 250;
const LSP_SIGKILL_GRACE_MS = 750;
const DEFAULT_LSP_SETTLE_MS = 150;
const HEADER_SEPARATOR = Buffer.from("\r\n\r\n", "ascii");

export type LspBaselineSnapshot =
  | { readonly status: "existed"; readonly content: string }
  | { readonly status: "missing" }
  | { readonly status: "unavailable" };

export interface ResolvedWorkspaceLspBinary {
  readonly binaryPath: string;
  readonly source: "workspace" | "standard_path";
}

export interface WorkspaceLspPrepassResult {
  readonly available: boolean;
  readonly findings: readonly SubagentLspFinding[];
  readonly blockers: readonly SubagentLspFinding[];
  readonly concerns: readonly SubagentLspFinding[];
  /** Formatted, redacted blocker lines for acceptance gate & parent handoff. */
  readonly blockerLines: readonly string[];
  readonly truncated?: boolean;
}

export interface RunWorkspaceLspPrepassInput {
  readonly workspaceRoot: string;
  readonly changedFiles: readonly string[];
  /** Pre-edit baseline file snapshots captured before the child's first write to each path. */
  readonly baselineSnapshots?: ReadonlyMap<string, LspBaselineSnapshot>;
  readonly signal?: AbortSignal;
  readonly timeoutMs?: number;
  readonly settleMs?: number;
  readonly isEnabled?: () => boolean;
  /** Internal test seam overriding the fixed standard PATH search list (never reads process.env.PATH). */
  readonly standardPathDirs?: readonly string[];
}

type ContainedFileRead =
  | { readonly kind: "ok"; readonly content: string; readonly realPath: string }
  | { readonly kind: "missing" }
  | {
      readonly kind: "skipped";
      readonly reason:
        | "invalid_path"
        | "escape"
        | "symlink"
        | "not_file"
        | "too_large"
        | "io_error";
    };

function hasOwn(value: object, key: string): boolean {
  return Object.prototype.hasOwnProperty.call(value, key);
}

function isPlainJsonObject(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function isPathInsideDir(rootDir: string, candidatePath: string): boolean {
  const normalizedRoot = rootDir.endsWith(path.sep) ? rootDir : `${rootDir}${path.sep}`;
  return candidatePath.startsWith(normalizedRoot);
}

function emptyPrepassResult(available: boolean, truncated = false): WorkspaceLspPrepassResult {
  return {
    available,
    findings: [],
    blockers: [],
    concerns: [],
    blockerLines: [],
    ...(truncated ? { truncated: true } : {}),
  };
}

async function isExecutableRegularFile(filePath: string): Promise<boolean> {
  try {
    const stat = await fs.stat(filePath);
    if (!stat.isFile()) return false;
    await fs.access(filePath, fsConstants.X_OK);
    return true;
  } catch {
    return false;
  }
}

/**
 * Resolve `typescript-language-server` without touching `process.env.PATH`,
 * `npx`, `npm exec`, or the network:
 * 1. `<workspaceRoot>/node_modules/.bin/typescript-language-server` ONLY if its
 *    resolved `realpath` remains strictly inside `<realWorkspaceRoot>/node_modules/`.
 * 2. Otherwise an already-installed executable inside `FIXED_LSP_STANDARD_DIRS`.
 */
export async function resolveWorkspaceLspBinary(
  workspaceRoot: string,
  options: { readonly standardPathDirs?: readonly string[] } = {},
): Promise<ResolvedWorkspaceLspBinary | undefined> {
  let realWorkspaceRoot: string;
  try {
    realWorkspaceRoot = await fs.realpath(workspaceRoot);
    const rootStat = await fs.stat(realWorkspaceRoot);
    if (!rootStat.isDirectory()) return undefined;
  } catch {
    return undefined;
  }

  // Candidate 1: workspace-local node_modules/.bin/typescript-language-server
  const nodeModulesPath = path.join(realWorkspaceRoot, "node_modules");
  try {
    const realNodeModules = await fs.realpath(nodeModulesPath);
    if (
      realNodeModules === nodeModulesPath &&
      isPathInsideDir(realWorkspaceRoot, realNodeModules)
    ) {
      const localBin = path.join(realNodeModules, ".bin", LSP_BINARY_NAME);
      const realBin = await fs.realpath(localBin);
      if (isPathInsideDir(realNodeModules, realBin) && (await isExecutableRegularFile(realBin))) {
        return { binaryPath: realBin, source: "workspace" };
      }
    }
  } catch {
    // Workspace-local binary absent or unresolvable; fall through to fixed standard PATH.
  }

  // Candidate 2: already-installed binary on fixed standard PATH only.
  const searchDirs = options.standardPathDirs ?? FIXED_LSP_STANDARD_DIRS;
  for (const dir of searchDirs) {
    if (typeof dir !== "string" || !path.isAbsolute(dir)) continue;
    const candidate = path.join(dir, LSP_BINARY_NAME);
    try {
      const realCandidate = await fs.realpath(candidate);
      if (await isExecutableRegularFile(realCandidate)) {
        return { binaryPath: realCandidate, source: "standard_path" };
      }
    } catch {
      // Not present in this standard directory.
    }
  }

  return undefined;
}

/**
 * Open and read one canonical workspace-relative file with `O_NOFOLLOW`,
 * pinned workspace parent containment, regular-file check, and bounded read size.
 */
async function readContainedLspFile(
  realWorkspaceRoot: string,
  rawRelativePath: string,
  maxBytes = MAX_LSP_FILE_BYTES,
): Promise<ContainedFileRead> {
  const relativePath = canonicalLspRelativePath(rawRelativePath);
  if (!relativePath) {
    return { kind: "skipped", reason: "invalid_path" };
  }

  const targetPath = path.resolve(realWorkspaceRoot, ...relativePath.split("/"));
  if (!isPathInsideDir(realWorkspaceRoot, targetPath)) {
    return { kind: "skipped", reason: "escape" };
  }

  const parentDir = path.dirname(targetPath);
  let realParent: string;
  try {
    realParent = await fs.realpath(parentDir);
  } catch (error) {
    const code = (error as NodeJS.ErrnoException | undefined)?.code;
    return code === "ENOENT" ? { kind: "missing" } : { kind: "skipped", reason: "io_error" };
  }

  if (realParent !== realWorkspaceRoot && !isPathInsideDir(realWorkspaceRoot, realParent)) {
    return { kind: "skipped", reason: "escape" };
  }

  const containedPath = path.join(realParent, path.basename(targetPath));
  if (!isPathInsideDir(realWorkspaceRoot, containedPath)) {
    return { kind: "skipped", reason: "escape" };
  }

  const openFlags = fsConstants.O_RDONLY | (fsConstants.O_NOFOLLOW ?? 0);
  let handle: fs.FileHandle | undefined;
  try {
    handle = await fs.open(containedPath, openFlags);
    const stat = await handle.stat();
    if (!stat.isFile()) {
      return { kind: "skipped", reason: "not_file" };
    }
    if (stat.size > maxBytes) {
      return { kind: "skipped", reason: "too_large" };
    }

    const chunks: Buffer[] = [];
    let totalBytes = 0;
    const scratch = Buffer.allocUnsafe(Math.min(16 * 1024, maxBytes + 1));
    while (true) {
      const remaining = maxBytes + 1 - totalBytes;
      if (remaining <= 0) break;
      const { bytesRead } = await handle.read(
        scratch,
        0,
        Math.min(scratch.length, remaining),
        null,
      );
      if (bytesRead === 0) break;
      totalBytes += bytesRead;
      if (totalBytes > maxBytes) {
        return { kind: "skipped", reason: "too_large" };
      }
      chunks.push(Buffer.from(scratch.subarray(0, bytesRead)));
    }
    return {
      kind: "ok",
      content: Buffer.concat(chunks, totalBytes).toString("utf8"),
      realPath: containedPath,
    };
  } catch (error) {
    const code = (error as NodeJS.ErrnoException | undefined)?.code;
    if (code === "ENOENT") return { kind: "missing" };
    if (code === "ELOOP" || code === "EMLINK") return { kind: "skipped", reason: "symlink" };
    return { kind: "skipped", reason: "io_error" };
  } finally {
    await handle?.close().catch(() => undefined);
  }
}

/**
 * Snapshot pre-edit file contents for one workspace-relative supported file
 * before the child's first write attempt. Safe, bounded, and never throws.
 */
export async function snapshotWorkspaceLspBaselineFile(
  workspaceRoot: string,
  rawRelativePath: string,
): Promise<LspBaselineSnapshot> {
  let realWorkspaceRoot: string;
  try {
    realWorkspaceRoot = await fs.realpath(workspaceRoot);
  } catch {
    return { status: "unavailable" };
  }
  const result = await readContainedLspFile(realWorkspaceRoot, rawRelativePath, MAX_LSP_FILE_BYTES);
  if (result.kind === "ok") {
    return { status: "existed", content: result.content };
  }
  if (result.kind === "missing") {
    return { status: "missing" };
  }
  return { status: "unavailable" };
}

export interface LspFrameDecoderCallbacks {
  readonly onMessage: (message: Record<string, unknown>) => void;
  readonly onProtocolError: (reason: string) => void;
}

export interface LspFrameDecoder {
  push(chunk: Buffer): void;
}

/**
 * Bounded JSON-RPC 2.0 `Content-Length` frame decoder.
 * Enforces header size (<= 8 KiB), message size (1..1 MiB validated BEFORE
 * buffering), and cumulative stdout bytes (<= 4 MiB).
 */
export function createLspJsonRpcFrameDecoder(
  callbacks: LspFrameDecoderCallbacks,
  limits: {
    readonly maxHeaderBytes?: number;
    readonly maxMessageBytes?: number;
    readonly maxTotalBytes?: number;
  } = {},
): LspFrameDecoder {
  const maxHeaderBytes = limits.maxHeaderBytes ?? MAX_LSP_HEADER_BYTES;
  const maxMessageBytes = limits.maxMessageBytes ?? MAX_LSP_MESSAGE_BYTES;
  const maxTotalBytes = limits.maxTotalBytes ?? MAX_LSP_TOTAL_STDOUT_BYTES;

  let buffer: Buffer = Buffer.alloc(0);
  let totalBytes = 0;
  let expectedBodyBytes: number | undefined;
  let failed = false;

  const fail = (reason: string): void => {
    if (failed) return;
    failed = true;
    buffer = Buffer.alloc(0);
    callbacks.onProtocolError(reason);
  };

  return {
    push(chunk: Buffer): void {
      if (failed || chunk.length === 0) return;
      totalBytes += chunk.length;
      if (totalBytes > maxTotalBytes) {
        fail("LSP stdout exceeded total byte budget.");
        return;
      }
      buffer = buffer.length === 0 ? Buffer.from(chunk) : Buffer.concat([buffer, chunk]);

      while (!failed) {
        if (expectedBodyBytes === undefined) {
          const separatorIndex = buffer.indexOf(HEADER_SEPARATOR);
          if (separatorIndex === -1) {
            if (buffer.length > maxHeaderBytes) {
              fail("LSP header exceeded maximum byte size.");
            }
            return;
          }
          if (separatorIndex > maxHeaderBytes) {
            fail("LSP header exceeded maximum byte size.");
            return;
          }
          const headerText = buffer.subarray(0, separatorIndex).toString("ascii");
          let contentLength: number | undefined;
          let duplicateLength = false;
          for (const rawLine of headerText.split("\r\n")) {
            const match = /^content-length\s*:\s*(\d+)\s*$/iu.exec(rawLine.trim());
            if (match) {
              if (contentLength !== undefined) {
                duplicateLength = true;
                break;
              }
              contentLength = Number.parseInt(match[1]!, 10);
            }
          }
          if (
            duplicateLength ||
            contentLength === undefined ||
            !Number.isSafeInteger(contentLength) ||
            contentLength <= 0 ||
            contentLength > maxMessageBytes
          ) {
            fail("LSP frame Content-Length is invalid or exceeds limit.");
            return;
          }
          buffer = buffer.subarray(separatorIndex + HEADER_SEPARATOR.length);
          expectedBodyBytes = contentLength;
        }

        if (buffer.length < expectedBodyBytes) {
          return;
        }

        const bodyBytes = buffer.subarray(0, expectedBodyBytes);
        buffer = buffer.subarray(expectedBodyBytes);
        expectedBodyBytes = undefined;

        let parsed: unknown;
        try {
          parsed = JSON.parse(bodyBytes.toString("utf8"));
        } catch {
          // Ignore malformed JSON payloads without crashing.
          continue;
        }
        if (!isPlainJsonObject(parsed)) continue;
        callbacks.onMessage(parsed);
      }
    },
  };
}

function encodeJsonRpcFrame(payload: Record<string, unknown>): Buffer {
  const body = Buffer.from(JSON.stringify(payload), "utf8");
  const header = Buffer.from(`Content-Length: ${body.length}\r\n\r\n`, "ascii");
  return Buffer.concat([header, body]);
}

function signalProcessGroup(child: ChildProcessWithoutNullStreams, signal: NodeJS.Signals): void {
  if (process.platform !== "win32" && typeof child.pid === "number" && child.pid > 0) {
    try {
      process.kill(-child.pid, signal);
    } catch {
      // Process group may already have exited; still try direct child kill below.
    }
  }
  try {
    child.kill(signal);
  } catch {
    // Already exited.
  }
}

async function waitWithTimeout(promise: Promise<void>, timeoutMs: number): Promise<boolean> {
  if (timeoutMs <= 0) return false;
  let timer: ReturnType<typeof setTimeout> | undefined;
  try {
    return await Promise.race([
      promise.then(() => true),
      new Promise<boolean>((resolve) => {
        timer = setTimeout(() => resolve(false), timeoutMs);
        timer.unref?.();
      }),
    ]);
  } finally {
    if (timer) clearTimeout(timer);
  }
}

interface SessionFile {
  readonly relativePath: string;
  readonly uri: string;
  readonly languageId: string;
  readonly baselineContent: string | null;
  readonly postEditContent: string;
}

/**
 * Run one deterministic workspace LSP pre-pass session over canonical committed
 * `changedFiles` (<= 32 files, <= 200 KiB each), diffing post-edit diagnostics
 * against pre-edit baselines in `SubagentDiagnosticLedger`.
 */
export async function runWorkspaceLspPrepass(
  input: RunWorkspaceLspPrepassInput,
): Promise<WorkspaceLspPrepassResult> {
  const isEnabled = input.isEnabled ?? subagentLspPrepassEnabled;
  if (!isEnabled()) {
    return emptyPrepassResult(false);
  }
  if (input.signal?.aborted) {
    return emptyPrepassResult(false, true);
  }

  // Deduplicate and cap canonical supported relative paths before touching disk.
  const canonicalFiles: string[] = [];
  const seenPaths = new Set<string>();
  for (const rawPath of input.changedFiles) {
    if (canonicalFiles.length >= MAX_LSP_FILES) break;
    const canonical = canonicalLspRelativePath(rawPath);
    if (!canonical || seenPaths.has(canonical)) continue;
    seenPaths.add(canonical);
    canonicalFiles.push(canonical);
  }
  if (canonicalFiles.length === 0) {
    return emptyPrepassResult(false);
  }

  let realWorkspaceRoot: string;
  try {
    realWorkspaceRoot = await fs.realpath(input.workspaceRoot);
    const rootStat = await fs.stat(realWorkspaceRoot);
    if (!rootStat.isDirectory()) return emptyPrepassResult(false);
  } catch {
    return emptyPrepassResult(false);
  }

  const resolvedBinary = await resolveWorkspaceLspBinary(realWorkspaceRoot, {
    standardPathDirs: input.standardPathDirs,
  });
  if (!resolvedBinary) {
    return emptyPrepassResult(false);
  }

  // Read post-edit contents safely with O_NOFOLLOW + pinned containment.
  const sessionFiles: SessionFile[] = [];
  for (const relativePath of canonicalFiles) {
    const baseline = input.baselineSnapshots?.get(relativePath);
    // If a pre-existing file was too large or unreadable before edits, skip it
    // so pre-existing diagnostics are never misclassified as newly introduced.
    if (baseline?.status === "unavailable") continue;
    const read = await readContainedLspFile(realWorkspaceRoot, relativePath, MAX_LSP_FILE_BYTES);
    if (read.kind !== "ok") continue;
    sessionFiles.push({
      relativePath,
      uri: pathToFileURL(read.realPath).href,
      languageId: lspLanguageIdForPath(relativePath),
      baselineContent: baseline?.status === "existed" ? baseline.content : null,
      postEditContent: read.content,
    });
  }
  if (sessionFiles.length === 0) {
    return emptyPrepassResult(true);
  }

  const timeoutMs = Math.max(
    50,
    Math.min(LSP_PREPASS_TIMEOUT_MS, Math.floor(input.timeoutMs ?? LSP_PREPASS_TIMEOUT_MS)),
  );
  const settleMs = Math.max(0, Math.min(500, Math.floor(input.settleMs ?? DEFAULT_LSP_SETTLE_MS)));
  const startedAt = Date.now();
  const remainingMs = (): number => Math.max(0, timeoutMs - (Date.now() - startedAt));

  const tempHome = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-lsp-home-"));
  await fs.chmod(tempHome, 0o700);

  let child: ChildProcessWithoutNullStreams | undefined;
  let childExited = false;
  let resolveExit: (() => void) | undefined;
  const exitPromise = new Promise<void>((resolve) => {
    resolveExit = resolve;
  });
  let abortedOrFailed = false;
  let truncated = false;

  const ledger = new SubagentDiagnosticLedger();
  const openedUris = new Set<string>();
  const uriToRelativePath = new Map<string, string>(
    sessionFiles.map((file) => [file.uri, file.relativePath]),
  );

  // Pending request waiters (`initialize`, `shutdown`).
  const pendingRequests = new Map<number, { resolve: () => void; reject: (err: Error) => void }>();

  // Active diagnostic phase collector.
  let activePhase:
    | {
        readonly expectedVersionByUri: ReadonlyMap<string, number>;
        readonly diagnosticsByUri: Map<string, RawLspDiagnostic[]>;
        readonly reportedUris: Set<string>;
        readonly onProgress: () => void;
      }
    | undefined;

  let abortPhase: ((reason: string) => void) | undefined;

  const onParentAbort = (): void => {
    abortedOrFailed = true;
    truncated = true;
    for (const pending of pendingRequests.values()) {
      pending.reject(new Error("LSP pre-pass aborted."));
    }
    pendingRequests.clear();
    abortPhase?.("aborted");
    if (child && !childExited) {
      signalProcessGroup(child, "SIGTERM");
    }
  };

  if (input.signal) {
    if (input.signal.aborted) {
      await fs.rm(tempHome, { recursive: true, force: true }).catch(() => undefined);
      return emptyPrepassResult(true, true);
    }
    input.signal.addEventListener("abort", onParentAbort, { once: true });
  }

  try {
    child = spawn(resolvedBinary.binaryPath, ["--stdio"], {
      cwd: realWorkspaceRoot,
      shell: false,
      detached: process.platform !== "win32",
      stdio: ["pipe", "pipe", "pipe"],
      env: {
        PATH: FIXED_LSP_STANDARD_PATH,
        HOME: tempHome,
        TMPDIR: tempHome,
        NODE_ENV: "production",
        LANG: "C",
      },
    });

    const sendMessage = (payload: Record<string, unknown>): boolean => {
      if (
        !child ||
        childExited ||
        abortedOrFailed ||
        child.stdin.destroyed ||
        !child.stdin.writable
      ) {
        return false;
      }
      try {
        child.stdin.write(encodeJsonRpcFrame(payload));
        return true;
      } catch {
        return false;
      }
    };

    const failProtocol = (reason: string): void => {
      abortedOrFailed = true;
      truncated = true;
      for (const pending of pendingRequests.values()) {
        pending.reject(new Error(reason));
      }
      pendingRequests.clear();
      abortPhase?.(reason);
      if (child && !childExited) {
        signalProcessGroup(child, "SIGTERM");
      }
    };

    const decoder = createLspJsonRpcFrameDecoder({
      onMessage(message) {
        // Response to our request (`initialize` / `shutdown`).
        if (hasOwn(message, "id") && !hasOwn(message, "method")) {
          const id = message.id;
          if (typeof id === "number") {
            const waiter = pendingRequests.get(id);
            if (waiter) {
              pendingRequests.delete(id);
              waiter.resolve();
            }
          }
          return;
        }

        // Server-to-client request: reply null so LSP servers never stall on
        // client/registerCapability or workspace/configuration.
        if (hasOwn(message, "id") && typeof message.method === "string") {
          const id = message.id;
          if (typeof id === "number" || typeof id === "string") {
            sendMessage({ jsonrpc: "2.0", id, result: null });
          }
          return;
        }

        // Notification: accept ONLY textDocument/publishDiagnostics for opened URIs.
        if (
          message.method === "textDocument/publishDiagnostics" &&
          isPlainJsonObject(message.params)
        ) {
          const params = message.params;
          const uri =
            hasOwn(params, "uri") && typeof params.uri === "string" ? params.uri : undefined;
          if (!uri || !openedUris.has(uri) || !uriToRelativePath.has(uri)) {
            return;
          }
          const rawDiags =
            hasOwn(params, "diagnostics") && Array.isArray(params.diagnostics)
              ? params.diagnostics
              : undefined;
          if (!rawDiags) return;

          if (!activePhase) return;
          const expectedVersion = activePhase.expectedVersionByUri.get(uri);
          if (expectedVersion === undefined) return;
          const version =
            hasOwn(params, "version") && typeof params.version === "number"
              ? params.version
              : undefined;
          if (version !== undefined && version < expectedVersion) {
            return;
          }

          const diagnostics: RawLspDiagnostic[] = [];
          for (const entry of rawDiags) {
            if (isPlainJsonObject(entry)) {
              diagnostics.push(entry as RawLspDiagnostic);
            }
          }
          activePhase.diagnosticsByUri.set(uri, diagnostics);
          activePhase.reportedUris.add(uri);
          activePhase.onProgress();
        }
      },
      onProtocolError(reason) {
        failProtocol(reason);
      },
    });

    // Always drain stderr (discarding beyond 8 KiB) so the child never deadlocks on a full pipe.
    let stderrBytes = 0;
    child.stderr.on("data", (chunk: Buffer) => {
      if (stderrBytes < MAX_LSP_STDERR_BYTES) {
        stderrBytes += chunk.length;
      }
    });

    child.stdout.on("data", (chunk: Buffer) => {
      decoder.push(chunk);
    });

    child.stdin.on("error", () => {
      // Ignore EPIPE when child exits early.
    });

    child.once("error", () => {
      childExited = true;
      abortedOrFailed = true;
      truncated = true;
      for (const pending of pendingRequests.values()) {
        pending.reject(new Error("LSP process failed to spawn."));
      }
      pendingRequests.clear();
      abortPhase?.("spawn_error");
      resolveExit?.();
    });

    child.once("exit", () => {
      childExited = true;
      for (const pending of pendingRequests.values()) {
        pending.reject(new Error("LSP process exited."));
      }
      pendingRequests.clear();
      abortPhase?.("exit");
      resolveExit?.();
    });

    const awaitRpc = (
      id: number,
      payload: Record<string, unknown>,
      maxWaitMs: number,
    ): Promise<boolean> => {
      if (abortedOrFailed || childExited || maxWaitMs <= 0) {
        return Promise.resolve(false);
      }
      return new Promise<boolean>((resolve) => {
        let settled = false;
        const finish = (ok: boolean): void => {
          if (settled) return;
          settled = true;
          clearTimeout(timer);
          pendingRequests.delete(id);
          resolve(ok);
        };
        const timer = setTimeout(() => {
          truncated = true;
          finish(false);
        }, maxWaitMs);
        timer.unref?.();
        pendingRequests.set(id, {
          resolve: () => finish(true),
          reject: () => finish(false),
        });
        if (!sendMessage(payload)) {
          finish(false);
        }
      });
    };

    const collectDiagnosticsPhase = async (
      expectedVersionByUri: ReadonlyMap<string, number>,
      phaseTimeoutMs: number,
    ): Promise<{
      readonly diagnosticsByUri: Map<string, RawLspDiagnostic[]>;
      readonly reportedUris: Set<string>;
      readonly completed: boolean;
    }> => {
      const diagnosticsByUri = new Map<string, RawLspDiagnostic[]>();
      const reportedUris = new Set<string>();
      if (
        expectedVersionByUri.size === 0 ||
        abortedOrFailed ||
        childExited ||
        phaseTimeoutMs <= 0
      ) {
        return { diagnosticsByUri, reportedUris, completed: expectedVersionByUri.size === 0 };
      }

      let completed = false;
      await new Promise<void>((resolve) => {
        let settled = false;
        let settleTimer: ReturnType<typeof setTimeout> | undefined;
        const finish = (allReported: boolean): void => {
          if (settled) return;
          settled = true;
          completed = allReported;
          clearTimeout(deadlineTimer);
          if (settleTimer) clearTimeout(settleTimer);
          activePhase = undefined;
          abortPhase = undefined;
          resolve();
        };

        const deadlineTimer = setTimeout(() => {
          truncated = true;
          finish(reportedUris.size >= expectedVersionByUri.size);
        }, phaseTimeoutMs);
        deadlineTimer.unref?.();

        abortPhase = () => {
          finish(false);
        };

        activePhase = {
          expectedVersionByUri,
          diagnosticsByUri,
          reportedUris,
          onProgress() {
            if (reportedUris.size < expectedVersionByUri.size) return;
            if (settleTimer) clearTimeout(settleTimer);
            if (settleMs === 0) {
              finish(true);
              return;
            }
            settleTimer = setTimeout(() => finish(true), settleMs);
            settleTimer.unref?.();
          },
        };
      });

      return { diagnosticsByUri, reportedUris, completed };
    };

    // 1. Initialize handshake.
    const rootUri = pathToFileURL(realWorkspaceRoot).href;
    const initOk = await awaitRpc(
      1,
      {
        jsonrpc: "2.0",
        id: 1,
        method: "initialize",
        params: {
          processId: null,
          rootUri,
          workspaceFolders: [{ uri: rootUri, name: "workspace" }],
          capabilities: {
            textDocument: {
              synchronization: { didSave: false, willSave: false },
              publishDiagnostics: { relatedInformation: false },
            },
          },
        },
      },
      remainingMs(),
    );

    if (!initOk || abortedOrFailed || childExited) {
      return emptyPrepassResult(true, true);
    }

    sendMessage({ jsonrpc: "2.0", method: "initialized", params: {} });

    // 2. Phase 1: Baseline pass for files that existed before child edits.
    const baselineFiles = sessionFiles.filter((file) => file.baselineContent !== null);
    const baselineVerifiedUris = new Set<string>();
    if (baselineFiles.length > 0) {
      const baselineExpected = new Map<string, number>();
      for (const file of baselineFiles) {
        openedUris.add(file.uri);
        baselineExpected.set(file.uri, 1);
      }
      const baselineWaitPromise = collectDiagnosticsPhase(
        baselineExpected,
        Math.min(remainingMs(), Math.max(100, Math.floor(timeoutMs * 0.45))),
      );
      for (const file of baselineFiles) {
        sendMessage({
          jsonrpc: "2.0",
          method: "textDocument/didOpen",
          params: {
            textDocument: {
              uri: file.uri,
              languageId: file.languageId,
              version: 1,
              text: file.baselineContent,
            },
          },
        });
      }
      const baselinePhase = await baselineWaitPromise;
      for (const uri of baselinePhase.reportedUris) {
        baselineVerifiedUris.add(uri);
        const relativePath = uriToRelativePath.get(uri);
        const diags = baselinePhase.diagnosticsByUri.get(uri);
        if (relativePath && diags) {
          ledger.recordBaseline(relativePath, diags);
        }
      }
    }

    // 3. Phase 2: Post-edit pass for newly created files + baseline-verified files.
    if (!abortedOrFailed && !childExited && remainingMs() > 0) {
      const postEditFiles = sessionFiles.filter(
        (file) => file.baselineContent === null || baselineVerifiedUris.has(file.uri),
      );
      if (postEditFiles.length > 0) {
        const postExpected = new Map<string, number>();
        for (const file of postEditFiles) {
          openedUris.add(file.uri);
          postExpected.set(file.uri, file.baselineContent !== null ? 2 : 1);
        }
        const postWaitPromise = collectDiagnosticsPhase(postExpected, remainingMs());
        for (const file of postEditFiles) {
          if (file.baselineContent !== null) {
            sendMessage({
              jsonrpc: "2.0",
              method: "textDocument/didChange",
              params: {
                textDocument: {
                  uri: file.uri,
                  version: 2,
                },
                contentChanges: [{ text: file.postEditContent }],
              },
            });
          } else {
            sendMessage({
              jsonrpc: "2.0",
              method: "textDocument/didOpen",
              params: {
                textDocument: {
                  uri: file.uri,
                  languageId: file.languageId,
                  version: 1,
                  text: file.postEditContent,
                },
              },
            });
          }
        }
        const postPhase = await postWaitPromise;
        for (const [uri, diags] of postPhase.diagnosticsByUri) {
          const relativePath = uriToRelativePath.get(uri);
          if (relativePath) {
            ledger.recordPostEdit(relativePath, diags);
          }
        }
      }
    }

    // 4. Graceful shutdown + exit handshake (bounded).
    if (!abortedOrFailed && !childExited) {
      await awaitRpc(
        2,
        { jsonrpc: "2.0", id: 2, method: "shutdown", params: null },
        LSP_SHUTDOWN_RPC_GRACE_MS,
      );
      sendMessage({ jsonrpc: "2.0", method: "exit", params: null });
      try {
        child.stdin.end();
      } catch {
        // Ignore stream close errors.
      }
      await waitWithTimeout(exitPromise, LSP_EXIT_GRACE_MS);
    }

    const findings = ledger.getFindings();
    const blockers = ledger.getBlockers();
    const concerns = ledger.getConcerns();
    const blockerLines = ledger.getBlockerLines();

    return {
      available: true,
      findings,
      blockers,
      concerns,
      blockerLines,
      ...(truncated ? { truncated: true } : {}),
    };
  } finally {
    if (input.signal) {
      input.signal.removeEventListener("abort", onParentAbort);
    }
    if (child) {
      if (!childExited) {
        signalProcessGroup(child, "SIGTERM");
        await waitWithTimeout(exitPromise, LSP_SIGTERM_GRACE_MS);
      }
      if (!childExited) {
        signalProcessGroup(child, "SIGKILL");
        await waitWithTimeout(exitPromise, LSP_SIGKILL_GRACE_MS);
      }
      child.stdin.destroy();
      child.stdout.destroy();
      child.stderr.destroy();
    }
    await fs.rm(tempHome, { recursive: true, force: true }).catch(() => undefined);
  }
}
