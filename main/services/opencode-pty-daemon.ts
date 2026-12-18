// Client for the bundled MIT-licensed opencode-pty v0.6.1 process daemon
// (protocol v9). Isolates PTY shells in a detached daemon so they survive
// renderer reloads, crashes, and Aiden auto-update restarts via 120-second
// prepare_handoff tickets.

import { execFile, spawn } from "node:child_process";
import { createHash, randomUUID } from "node:crypto";
import { closeSync, openSync, readSync } from "node:fs";
import * as fs from "node:fs/promises";
import net from "node:net";
import path from "node:path";
import { promisify } from "node:util";

const executeFile = promisify(execFile);

export const OPENCODE_PTY_PROTOCOL_VERSION = 9;
export const OPENCODE_PTY_EXECUTABLE = "opencode-pty";
export const OPENCODE_PTY_HANDOFF_TTL_MS = 120_000;
export const OPENCODE_PTY_MACOS_SIGNING_TEAM_ID = "5WP229CBB8";
export const OPENCODE_PTY_MACOS_SIGNING_REQUIREMENT = `anchor apple generic and identifier "${OPENCODE_PTY_EXECUTABLE}" and certificate leaf[subject.OU] = "${OPENCODE_PTY_MACOS_SIGNING_TEAM_ID}"`;
const MAX_FRAME_BYTES = 8 * 1024 * 1024;
const REQUEST_TIMEOUT_MS = 5_000;
const STARTUP_TIMEOUT_MS = 5_000;
const SHUTDOWN_TIMEOUT_MS = 5_000;
const REAP_PING_TIMEOUT_MS = 500;
const REAP_SHUTDOWN_TIMEOUT_MS = 1_500;
const REAP_KILL_GRACE_MS = 500;
const ADOPTION_RETRY_DELAYS_MS = [100, 250] as const;
const HANDOFF_FILENAME = "handoff.json";

const ELF_MACHINE: Readonly<Record<string, number>> = {
  x64: 0x3e,
  arm64: 0xb7,
};
const MACHO_CPU: Readonly<Record<string, number>> = {
  x64: 0x01000007,
  arm64: 0x0100000c,
};
const MACHO_MAGIC_64_LE = 0xfeedfacf;
const FAT_MAGIC = 0xcafebabe;
const FAT_MAGIC_64 = 0xcafebabf;

/** Pinned SHA-256 digests and sizes for opencode-pty v0.6.1 extracted binaries. */
export const OPENCODE_PTY_BINARY_PINS: Readonly<
  Record<string, { readonly sha256: string; readonly bytes: number }>
> = {
  "darwin-arm64": {
    sha256: "b1d093db7b4673a33c2e4e1c4887ea6559c86111033522ffec53620a2452ee09",
    bytes: 2_714_368,
  },
  "darwin-x64": {
    sha256: "22d34498dd74d5eaec9e6bc4a20d17938fefaabb2442a91fe859872c58038ef4",
    bytes: 2_984_556,
  },
  "linux-x64": {
    sha256: "601fc891dd061e8737b2c1f23904db2f3648d8b245b5b5d01b19f6a158f0fd73",
    bytes: 3_652_928,
  },
  "linux-arm64": {
    sha256: "65ea4185d320d0be77ee86cb5e78e0c3351d6b9affee9929b027b5de94f23966",
    bytes: 3_217_200,
  },
};

export type OpencodePtyDaemonErrorKind =
  | "binary"
  | "spawn"
  | "connect"
  | "protocol"
  | "registration"
  | "response"
  | "request";

export class OpencodePtyDaemonError extends Error {
  constructor(
    readonly kind: OpencodePtyDaemonErrorKind,
    message: string,
    readonly pid?: number,
  ) {
    super(message);
    this.name = "OpencodePtyDaemonError";
  }
}

export type DaemonProcessLifecycle =
  | { readonly status: "running" }
  | {
      readonly status: "exited";
      readonly exit_code: number | null;
      readonly signal?: string | null;
    }
  | { readonly status: "failed"; readonly message: string };

export interface DaemonPtyDetails {
  readonly title: string;
  readonly user_title: string | null;
  readonly foreground_process: string | null;
  readonly cols: number;
  readonly rows: number;
}

export interface DaemonProcessInfo {
  readonly id: number;
  readonly mode: "pty" | "pipe";
  readonly pid: number | null;
  readonly command: readonly string[];
  readonly cwd: string;
  readonly group_id: string;
  readonly lifecycle: DaemonProcessLifecycle;
  readonly output_head: number;
  readonly output_tail: number;
  readonly started_at: number;
  readonly exited_at?: number | null;
  readonly pty?: DaemonPtyDetails | null;
}

export interface DaemonSnapshotResult {
  readonly process: DaemonProcessInfo;
  readonly text: string;
  readonly checkpoint: Buffer;
  readonly cursorX: number;
  readonly cursorY: number;
}

export type DaemonRole = "controller" | "observer";

export type DaemonStreamEvent =
  | {
      readonly type: "output";
      readonly start: number;
      readonly end: number;
      readonly data: Buffer;
    }
  | {
      readonly type: "resized";
      readonly cols: number;
      readonly rows: number;
      readonly generation: number;
      readonly checkpoint: Buffer;
    }
  | {
      readonly type: "exited";
      readonly exitCode: number | null;
      readonly signal: string | null;
      readonly finalOffset: number;
    }
  | {
      readonly type: "controller_changed";
      readonly attachmentId: string | null;
      readonly generation: number;
    }
  | { readonly type: "title_changed"; readonly title: string }
  | {
      readonly type: "foreground_process_changed";
      readonly process: string | null;
    };

export interface DaemonSubscribeInput {
  readonly cursor: number;
  readonly attachmentId: string;
  readonly role: DaemonRole;
  readonly takeover?: boolean;
  readonly onEvent: (event: DaemonStreamEvent) => void;
  readonly onEnd: () => void;
}

export interface DaemonAttachment {
  readonly process: DaemonProcessInfo;
  readonly role: DaemonRole;
  readonly generation: number;
  readonly replay: {
    readonly requestedOffset: number;
    readonly availableOffset: number;
    readonly endOffset: number;
    readonly truncated: boolean;
    readonly data: Buffer;
  };
  readonly activate: () => void;
  readonly detach: () => void;
}

export interface DaemonHandoffDescriptor {
  readonly version: 1;
  readonly directory: string;
  readonly instanceId: string;
  readonly ticket: string;
  readonly expiresAt: number;
}

export interface CreateDaemonPtyInput {
  readonly program: string;
  readonly args: readonly string[];
  readonly cwd: string;
  readonly env: Readonly<Record<string, string>>;
  readonly groupId: string;
  readonly title: string;
  readonly cols: number;
  readonly rows: number;
}

export interface OpencodePtyDaemonClient {
  getInstanceId(): string | null;
  adoptHandoffIfPresent(): Promise<boolean>;
  createPty(input: CreateDaemonPtyInput): Promise<DaemonProcessInfo>;
  listPtys(groupId?: string): Promise<DaemonProcessInfo[]>;
  getPty(id: number): Promise<DaemonProcessInfo | null>;
  input(id: number, attachmentId: string, cols: number, rows: number, data: Buffer): Promise<void>;
  resize(id: number, cols: number, rows: number, attachmentId?: string): Promise<void>;
  snapshot(id: number): Promise<DaemonSnapshotResult>;
  subscribe(id: number, input: DaemonSubscribeInput): Promise<DaemonAttachment>;
  terminate(id: number): Promise<void>;
  prepareHandoff(): Promise<DaemonHandoffDescriptor | null>;
  shutdown(): Promise<void>;
}

interface DaemonRegistration {
  readonly instance_id: string;
  readonly pid: number;
  readonly protocol: number;
  readonly socket: string;
  readonly token: string;
  readonly features: readonly string[];
}

interface OwnerConnection {
  readonly socket: net.Socket;
  exchange(request: Record<string, unknown>, timeoutMs?: number): Promise<Record<string, unknown>>;
}

export interface OpencodePtyDaemonLogger {
  info(message: string, details?: unknown): void;
  warn(message: string, details?: unknown): void;
}

export interface OpencodePtyDaemonOptions {
  /** Root runtime & handoff directory; defaults to `<userData>/pty`. */
  readonly runtimeRoot?: string;
  /** Explicit binary path (for tests or custom installations). */
  readonly binaryPath?: string;
  /** Skip pinned SHA-256 verification (only for unit tests using a fake binary). */
  readonly skipBinaryChecksum?: boolean;
  /** Platform override for testing binary verification. */
  readonly platform?: NodeJS.Platform;
  /** Arch override for testing binary verification. */
  readonly arch?: string;
  /** Packaged-runtime flag for macOS signed-binary verification and default path resolution. */
  readonly isPackaged?: boolean;
  /** Optional diagnostic logger. */
  readonly log?: OpencodePtyDaemonLogger;
  /** Test seam for spawning a fake protocol-faithful daemon process. */
  readonly spawnDaemonProcess?: (
    executable: string,
    args: readonly string[],
    options: { detached: boolean; windowsHide: boolean; stdio: "ignore" },
  ) => ReturnType<typeof spawn>;
  /** Test seam for process liveness probes during shutdown/reaping. */
  readonly isProcessAlive?: (pid: number) => boolean;
  /** Test seam for process termination signals during shutdown/reaping. */
  readonly signalProcess?: (pid: number, signal: NodeJS.Signals) => void;
  /** Test seam for verifying a PID belongs to this daemon's runtime directory. */
  readonly verifyDaemonProcess?: (pid: number, runtimeDir: string) => Promise<boolean>;
  /** Override shutdown exit-wait timeout (ms) for tests. */
  readonly shutdownTimeoutMs?: number;
  /** Override SIGTERM -> SIGKILL escalation grace (ms) for tests. */
  readonly reapKillGraceMs?: number;
  /** Override transient handoff adoption retry delays (ms) for tests. */
  readonly adoptionRetryDelaysMs?: readonly number[];
}

function readHeaderBytes(file: string, length: number): Buffer {
  const fd = openSync(file, "r");
  try {
    const buffer = Buffer.alloc(length);
    readSync(fd, buffer, 0, length, 0);
    return buffer;
  } finally {
    closeSync(fd);
  }
}

function isElfForArch(file: string, arch: string): boolean {
  const expected = ELF_MACHINE[arch];
  if (expected === undefined) return false;
  const bytes = readHeaderBytes(file, 20);
  if (bytes.readUInt32BE(0) !== 0x7f454c46) return false;
  return bytes.readUInt16LE(18) === expected;
}

function isMachOForHost(file: string, arch: string): boolean {
  const expected = MACHO_CPU[arch];
  if (expected === undefined) return false;
  const bytes = readHeaderBytes(file, 8);
  const magicBE = bytes.readUInt32BE(0);
  if (magicBE === FAT_MAGIC || magicBE === FAT_MAGIC_64) {
    const entrySize = magicBE === FAT_MAGIC_64 ? 32 : 20;
    const count = Math.min(bytes.readUInt32BE(4), 64);
    const sliceBytes = readHeaderBytes(file, 8 + count * entrySize);
    for (let index = 0; index < count; index += 1) {
      if (sliceBytes.readUInt32BE(8 + index * entrySize) === expected) return true;
    }
    return false;
  }
  if (bytes.readUInt32LE(0) !== MACHO_MAGIC_64_LE) return false;
  return bytes.readUInt32LE(4) === expected;
}

/** Verify the binary header matches the host platform and CPU architecture. */
export function verifyOpencodePtyHostArch(
  file: string,
  platform: NodeJS.Platform = process.platform,
  arch: string = process.arch,
): boolean {
  try {
    if (platform === "darwin") return isMachOForHost(file, arch);
    if (platform === "linux") return isElfForArch(file, arch);
    return false;
  } catch {
    return false;
  }
}

export function defaultOpencodePtyRuntimeRoot(): string {
  return path.join(process.cwd(), ".aiden-pty");
}

export function defaultOpencodePtyHandoffPath(
  runtimeRoot: string = defaultOpencodePtyRuntimeRoot(),
): string {
  return path.join(runtimeRoot, HANDOFF_FILENAME);
}

export function resolveDefaultOpencodePtyBinaryPath(packaged = false): string {
  if (packaged && typeof process.resourcesPath === "string") {
    return path.resolve(process.resourcesPath, "..", "Helpers", OPENCODE_PTY_EXECUTABLE);
  }
  return path.resolve(process.cwd(), "build", "native", OPENCODE_PTY_EXECUTABLE);
}

async function sha256File(file: string): Promise<string> {
  const contents = await fs.readFile(file);
  return createHash("sha256").update(contents).digest("hex");
}

/**
 * Resolve and verify the bundled `opencode-pty` binary before launch:
 * checks regular non-symlink file, execute bit, host ELF/Mach-O architecture,
 * and pinned SHA-256 checksum (or valid Apple codesign on packaged macOS builds
 * where Aiden's signing pipeline adds LC_CODE_SIGNATURE).
 */
export async function verifyOpencodePtyBinary(
  binaryPath: string,
  options: {
    readonly platform?: NodeJS.Platform;
    readonly arch?: string;
    readonly skipChecksum?: boolean;
    readonly isPackaged?: boolean;
    readonly executeCodesign?: (
      file: string,
      args: readonly string[],
      execOptions: { encoding: "utf8"; timeout: number },
    ) => Promise<unknown>;
  } = {},
): Promise<string> {
  const platform = options.platform ?? process.platform;
  const arch = options.arch ?? process.arch;
  const packaged = options.isPackaged ?? false;

  let info;
  try {
    info = await fs.lstat(binaryPath);
  } catch (error) {
    throw new OpencodePtyDaemonError(
      "binary",
      `opencode-pty binary not found at ${binaryPath}: ${error instanceof Error ? error.message : String(error)}`,
    );
  }
  if (!info.isFile() || info.isSymbolicLink()) {
    throw new OpencodePtyDaemonError(
      "binary",
      `opencode-pty binary must be a regular, non-symlinked file: ${binaryPath}`,
    );
  }
  if ((info.mode & 0o111) === 0) {
    throw new OpencodePtyDaemonError(
      "binary",
      `opencode-pty binary is not executable: ${binaryPath}`,
    );
  }
  if (!verifyOpencodePtyHostArch(binaryPath, platform, arch)) {
    throw new OpencodePtyDaemonError(
      "binary",
      `opencode-pty binary does not match host architecture (${platform}-${arch}): ${binaryPath}`,
    );
  }
  if (options.skipChecksum) return binaryPath;

  const pinKey = `${platform}-${arch}`;
  const pin = OPENCODE_PTY_BINARY_PINS[pinKey];
  if (!pin) {
    throw new OpencodePtyDaemonError(
      "binary",
      `No pinned opencode-pty checksum for target ${pinKey}.`,
    );
  }
  const actualHash = await sha256File(binaryPath);
  if (actualHash === pin.sha256) return binaryPath;

  // Packaged macOS builds sign Contents/Helpers/opencode-pty with Aiden's
  // Developer ID and hardened runtime, which modifies Mach-O LC_CODE_SIGNATURE.
  // Require both Aiden's Team ID and the exact `opencode-pty` identifier.
  if (packaged && platform === "darwin") {
    try {
      const runCodesign = options.executeCodesign ?? executeFile;
      await runCodesign(
        "/usr/bin/codesign",
        [
          "--verify",
          "--strict",
          "--verbose=2",
          `-R=${OPENCODE_PTY_MACOS_SIGNING_REQUIREMENT}`,
          binaryPath,
        ],
        {
          encoding: "utf8",
          timeout: 5_000,
        },
      );
      return binaryPath;
    } catch (error) {
      throw new OpencodePtyDaemonError(
        "binary",
        `Packaged opencode-pty failed macOS codesign verification: ${error instanceof Error ? error.message : String(error)}`,
      );
    }
  }

  throw new OpencodePtyDaemonError(
    "binary",
    `opencode-pty SHA-256 checksum mismatch for ${pinKey}: expected ${pin.sha256}, received ${actualHash}`,
  );
}

function encodeFrame(value: unknown): Buffer {
  const payload = Buffer.from(JSON.stringify(value), "utf8");
  if (payload.length > MAX_FRAME_BYTES) {
    throw new OpencodePtyDaemonError("protocol", "opencode-pty frame exceeds 8 MiB limit");
  }
  const output = Buffer.allocUnsafe(payload.length + 4);
  output.writeUInt32BE(payload.length, 0);
  payload.copy(output, 4);
  return output;
}

async function* decodeFrames(socket: net.Socket): AsyncGenerator<Buffer> {
  let pending: Buffer = Buffer.alloc(0);
  for await (const value of socket) {
    const chunk = Buffer.isBuffer(value) ? value : Buffer.from(value as Uint8Array);
    pending = pending.length === 0 ? chunk : Buffer.concat([pending, chunk]);
    while (pending.length >= 4) {
      const length = pending.readUInt32BE(0);
      if (length > MAX_FRAME_BYTES) {
        throw new OpencodePtyDaemonError("protocol", "opencode-pty frame exceeds 8 MiB limit");
      }
      if (pending.length < length + 4) break;
      const frame = pending.subarray(4, length + 4);
      pending = pending.subarray(length + 4);
      yield frame;
    }
  }
  if (pending.length !== 0) {
    throw new OpencodePtyDaemonError("response", "opencode-pty closed with a truncated frame");
  }
}

function decodeJsonFrame(frame: Buffer): Record<string, unknown> {
  try {
    const parsed = JSON.parse(frame.toString("utf8")) as unknown;
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
      throw new Error("expected JSON object");
    }
    return parsed as Record<string, unknown>;
  } catch (error) {
    throw new OpencodePtyDaemonError(
      "protocol",
      `Invalid opencode-pty JSON response: ${error instanceof Error ? error.message : String(error)}`,
    );
  }
}

function asDaemonError(
  kind: OpencodePtyDaemonErrorKind,
  cause: unknown,
  pid?: number,
): OpencodePtyDaemonError {
  if (cause instanceof OpencodePtyDaemonError) return cause;
  return new OpencodePtyDaemonError(
    kind,
    cause instanceof Error ? cause.message : String(cause),
    pid,
  );
}

function responseError(message: string): OpencodePtyDaemonError {
  return new OpencodePtyDaemonError(
    message === "authentication failed" ? "registration" : "request",
    message,
  );
}

function parseRegistration(raw: string): DaemonRegistration {
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch (error) {
    throw new OpencodePtyDaemonError(
      "protocol",
      `Invalid opencode-pty registration JSON: ${error instanceof Error ? error.message : String(error)}`,
    );
  }
  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
    throw new OpencodePtyDaemonError("protocol", "Invalid opencode-pty registration object.");
  }
  const value = parsed as Record<string, unknown>;
  if (
    typeof value.instance_id !== "string" ||
    typeof value.pid !== "number" ||
    typeof value.protocol !== "number" ||
    typeof value.socket !== "string" ||
    typeof value.token !== "string" ||
    !Array.isArray(value.features)
  ) {
    throw new OpencodePtyDaemonError("protocol", "Incomplete opencode-pty registration fields.");
  }
  return {
    instance_id: value.instance_id,
    pid: value.pid,
    protocol: value.protocol,
    socket: value.socket,
    token: value.token,
    features: value.features.filter((entry): entry is string => typeof entry === "string"),
  };
}

function parseHandoffDescriptor(raw: string): DaemonHandoffDescriptor | null {
  try {
    const parsed = JSON.parse(raw) as Record<string, unknown>;
    if (
      !parsed ||
      typeof parsed !== "object" ||
      parsed.version !== 1 ||
      typeof parsed.directory !== "string" ||
      parsed.directory.length === 0 ||
      typeof parsed.instanceId !== "string" ||
      parsed.instanceId.length === 0 ||
      typeof parsed.ticket !== "string" ||
      parsed.ticket.length === 0 ||
      typeof parsed.expiresAt !== "number" ||
      !Number.isFinite(parsed.expiresAt)
    ) {
      return null;
    }
    return {
      version: 1,
      directory: parsed.directory,
      instanceId: parsed.instanceId,
      ticket: parsed.ticket,
      expiresAt: parsed.expiresAt,
    };
  } catch {
    return null;
  }
}

async function sleep(ms: number): Promise<void> {
  await new Promise<void>((resolve) => {
    setTimeout(resolve, ms);
  });
}

async function ensurePrivateDir(dir: string): Promise<void> {
  await fs.mkdir(dir, { recursive: true, mode: 0o700 });
  if (process.platform !== "win32") {
    await fs.chmod(dir, 0o700);
  }
}

async function assertPrivatePath(
  targetPath: string,
  expectedKind: "dir" | "file" | "socket",
  label: string,
): Promise<void> {
  let stat;
  try {
    stat = await fs.lstat(targetPath);
  } catch (error) {
    throw asDaemonError("connect", error);
  }
  if (stat.isSymbolicLink()) {
    throw new OpencodePtyDaemonError(
      "registration",
      `${label} must not be a symlink: ${targetPath}`,
    );
  }
  const kindMatches =
    expectedKind === "dir"
      ? stat.isDirectory()
      : expectedKind === "file"
        ? stat.isFile()
        : stat.isSocket();
  if (!kindMatches) {
    throw new OpencodePtyDaemonError(
      "registration",
      `${label} is not a ${expectedKind}: ${targetPath}`,
    );
  }
  if (process.platform !== "win32") {
    if (typeof process.getuid === "function" && stat.uid !== process.getuid()) {
      throw new OpencodePtyDaemonError(
        "registration",
        `${label} is not owned by the current user: ${targetPath}`,
      );
    }
    if ((stat.mode & 0o077) !== 0) {
      throw new OpencodePtyDaemonError(
        "registration",
        `${label} has insecure permissions (${(stat.mode & 0o777).toString(8)}): ${targetPath}`,
      );
    }
  }
}

async function isContainedPrivateDir(rootDir: string, candidateDir: string): Promise<boolean> {
  const resolvedRoot = path.resolve(rootDir);
  const resolvedCandidate = path.resolve(candidateDir);
  if (!resolvedCandidate.startsWith(`${resolvedRoot}${path.sep}`)) return false;
  try {
    const stat = await fs.lstat(resolvedCandidate);
    if (!stat.isDirectory() || stat.isSymbolicLink()) return false;
    const [realRoot, realCandidate] = await Promise.all([
      fs.realpath(resolvedRoot),
      fs.realpath(resolvedCandidate),
    ]);
    return realCandidate.startsWith(`${realRoot}${path.sep}`);
  } catch {
    return false;
  }
}

function defaultIsProcessAlive(pid: number): boolean {
  if (!Number.isSafeInteger(pid) || pid <= 0) return false;
  try {
    process.kill(pid, 0);
    return true;
  } catch (error) {
    return (error as NodeJS.ErrnoException).code === "EPERM";
  }
}

function defaultSignalProcess(pid: number, signal: NodeJS.Signals): void {
  if (!Number.isSafeInteger(pid) || pid <= 0) return;
  try {
    process.kill(pid, signal);
  } catch {
    // Process already exited.
  }
}

async function defaultVerifyDaemonProcess(pid: number, runtimeDir: string): Promise<boolean> {
  if (!Number.isSafeInteger(pid) || pid <= 0 || process.platform === "win32") return false;
  try {
    const { stdout } = await executeFile("ps", ["-p", String(pid), "-o", "command="], {
      encoding: "utf8",
      timeout: 1_000,
    });
    const command = stdout.trim();
    if (!command) return false;
    const runtimeName = path.basename(runtimeDir);
    return (
      command.includes(runtimeName) &&
      (command.includes(OPENCODE_PTY_EXECUTABLE) || command.includes("--runtime-dir"))
    );
  } catch {
    return false;
  }
}

async function writePrivateJsonAtomic(filePath: string, payload: unknown): Promise<void> {
  const dir = path.dirname(filePath);
  await ensurePrivateDir(dir);
  const tempPath = `${filePath}.${process.pid}.${randomUUID()}.tmp`;
  await fs.writeFile(tempPath, `${JSON.stringify(payload, null, 2)}\n`, {
    encoding: "utf8",
    mode: 0o600,
  });
  if (process.platform !== "win32") {
    await fs.chmod(tempPath, 0o600);
  }
  await fs.rename(tempPath, filePath);
}

async function oneShotRequest(
  registration: DaemonRegistration,
  request: Record<string, unknown>,
  timeoutMs = REQUEST_TIMEOUT_MS,
): Promise<Record<string, unknown>> {
  const payload = encodeFrame({ token: registration.token, request });
  const socket = net.createConnection({ path: registration.socket });
  let dispatched = false;
  let timer: ReturnType<typeof setTimeout> | undefined;
  try {
    const response = await Promise.race([
      (async () => {
        await new Promise<void>((resolve, reject) => {
          socket.once("connect", resolve);
          socket.once("error", reject);
        });
        dispatched = true;
        socket.write(payload);
        const frames = decodeFrames(socket);
        const first = await frames.next();
        if (first.done) {
          throw new OpencodePtyDaemonError("response", "opencode-pty closed without response");
        }
        const decoded = decodeJsonFrame(first.value);
        if (decoded.type === "error") {
          throw responseError(
            typeof decoded.message === "string" ? decoded.message : "unknown error",
          );
        }
        return decoded;
      })(),
      new Promise<never>((_, reject) => {
        timer = setTimeout(() => {
          socket.destroy();
          reject(
            new OpencodePtyDaemonError(
              dispatched ? "response" : "connect",
              "opencode-pty request timed out",
            ),
          );
        }, timeoutMs);
        timer.unref?.();
      }),
    ]);
    return response;
  } catch (error) {
    throw asDaemonError(dispatched ? "response" : "connect", error);
  } finally {
    if (timer) clearTimeout(timer);
    socket.destroy();
  }
}

async function openOwnerConnection(
  registration: DaemonRegistration,
  ticket: string | undefined,
  timeoutMs = REQUEST_TIMEOUT_MS,
): Promise<OwnerConnection> {
  const socket = net.createConnection({ path: registration.socket });
  const frames = decodeFrames(socket);

  const exchange = async (
    request: Record<string, unknown>,
    exchangeTimeoutMs = REQUEST_TIMEOUT_MS,
  ): Promise<Record<string, unknown>> => {
    let timer: ReturnType<typeof setTimeout> | undefined;
    socket.ref();
    try {
      return await Promise.race([
        (async () => {
          socket.write(encodeFrame({ token: registration.token, request }));
          const frame = await frames.next();
          if (frame.done) {
            throw new OpencodePtyDaemonError(
              "response",
              "opencode-pty closed its ownership connection",
            );
          }
          const decoded = decodeJsonFrame(frame.value);
          if (decoded.type === "error") {
            throw responseError(
              typeof decoded.message === "string" ? decoded.message : "unknown error",
            );
          }
          return decoded;
        })(),
        new Promise<never>((_, reject) => {
          timer = setTimeout(() => {
            socket.destroy();
            reject(
              new OpencodePtyDaemonError("response", "opencode-pty ownership request timed out"),
            );
          }, exchangeTimeoutMs);
          timer.unref?.();
        }),
      ]);
    } finally {
      if (timer) clearTimeout(timer);
      socket.unref();
    }
  };

  let connectTimer: ReturnType<typeof setTimeout> | undefined;
  try {
    await Promise.race([
      new Promise<void>((resolve, reject) => {
        socket.once("connect", resolve);
        socket.once("error", reject);
        socket.once("close", () => reject(new Error("opencode-pty ownership connection closed")));
      }),
      new Promise<never>((_, reject) => {
        connectTimer = setTimeout(() => {
          socket.destroy();
          reject(new OpencodePtyDaemonError("connect", "opencode-pty ownership claim timed out"));
        }, timeoutMs);
        connectTimer.unref?.();
      }),
    ]);
    if (connectTimer) clearTimeout(connectTimer);
    connectTimer = undefined;

    const ownReq: Record<string, unknown> = {
      op: "own",
      instance_id: registration.instance_id,
    };
    if (ticket !== undefined) ownReq.ticket = ticket;
    const response = await exchange(ownReq, timeoutMs);
    if (response.type !== "owned") {
      throw new OpencodePtyDaemonError("protocol", "opencode-pty did not confirm server ownership");
    }
    socket.unref();
    return { socket, exchange };
  } catch (error) {
    if (connectTimer) clearTimeout(connectTimer);
    socket.destroy();
    throw asDaemonError("connect", error);
  }
}

async function subscribeOnSocket(
  registration: DaemonRegistration,
  id: number,
  input: DaemonSubscribeInput,
): Promise<DaemonAttachment> {
  const socket = net.createConnection({ path: registration.socket });
  const frames = decodeFrames(socket);
  try {
    await new Promise<void>((resolve, reject) => {
      socket.once("connect", resolve);
      socket.once("error", reject);
    });
    socket.write(
      encodeFrame({
        token: registration.token,
        request: {
          op: "subscribe",
          id,
          offset: input.cursor,
          attachment_id: input.attachmentId,
          role: input.role,
          takeover: input.takeover ?? false,
        },
      }),
    );
    const initial = await frames.next();
    if (initial.done) {
      throw new OpencodePtyDaemonError("response", "opencode-pty closed before attachment");
    }
    const response = decodeJsonFrame(initial.value);
    if (response.type === "error") {
      throw responseError(
        typeof response.message === "string" ? response.message : "unknown error",
      );
    }
    if (response.type !== "attached") {
      throw new OpencodePtyDaemonError(
        "protocol",
        `Unexpected opencode-pty subscribe response: ${String(response.type)}`,
      );
    }

    let detached = false;
    let activated = false;

    const pump = async () => {
      try {
        for await (const frame of frames) {
          if (detached) return;
          if (frame[0] === 0) {
            if (frame.length < 17) {
              throw new OpencodePtyDaemonError(
                "protocol",
                "Invalid opencode-pty binary output frame",
              );
            }
            input.onEvent({
              type: "output",
              start: Number(frame.readBigUInt64BE(1)),
              end: Number(frame.readBigUInt64BE(9)),
              data: Buffer.from(frame.subarray(17)),
            });
            continue;
          }
          const event = decodeJsonFrame(frame);
          if (event.type === "resized") {
            input.onEvent({
              type: "resized",
              cols: Number(event.cols),
              rows: Number(event.rows),
              generation: Number(event.generation),
              checkpoint: Buffer.from(String(event.checkpoint_base64 ?? ""), "base64"),
            });
          } else if (event.type === "controller_changed") {
            input.onEvent({
              type: "controller_changed",
              attachmentId: typeof event.attachment_id === "string" ? event.attachment_id : null,
              generation: Number(event.generation),
            });
          } else if (event.type === "title_changed") {
            input.onEvent({
              type: "title_changed",
              title: String(event.title ?? ""),
            });
          } else if (event.type === "foreground_process_changed") {
            input.onEvent({
              type: "foreground_process_changed",
              process: typeof event.process === "string" ? event.process : null,
            });
          } else if (event.type === "exited") {
            input.onEvent({
              type: "exited",
              exitCode: typeof event.exit_code === "number" ? event.exit_code : null,
              signal: typeof event.signal === "string" ? event.signal : null,
              finalOffset: Number(event.final_offset ?? 0),
            });
            return;
          }
        }
      } finally {
        if (!detached) input.onEnd();
      }
    };

    return {
      process: response.process as DaemonProcessInfo,
      role: (response.role === "observer" ? "observer" : "controller") as DaemonRole,
      generation: Number(response.generation ?? 0),
      replay: {
        requestedOffset: Number(response.requested_offset ?? 0),
        availableOffset: Number(response.available_offset ?? 0),
        endOffset: Number(response.end_offset ?? 0),
        truncated: Boolean(response.truncated),
        data: Buffer.from(String(response.replay_base64 ?? ""), "base64"),
      },
      activate() {
        if (activated || detached) return;
        activated = true;
        void pump().catch(() => undefined);
      },
      detach() {
        if (detached) return;
        detached = true;
        socket.destroy();
      },
    };
  } catch (error) {
    socket.destroy();
    throw asDaemonError("connect", error);
  }
}

interface KnownDaemonRecord {
  readonly directory: string;
  readonly registration?: DaemonRegistration;
  readonly pid?: number;
  readonly pidTrusted: boolean;
}

export class OpencodePtyDaemon implements OpencodePtyDaemonClient {
  private readonly runtimeRoot: string;
  private runtimeId: string = randomUUID();
  private registration: DaemonRegistration | undefined;
  private lastKnownDaemon: KnownDaemonRecord | undefined;
  private owner: OwnerConnection | undefined;
  private startupPromise: Promise<DaemonRegistration> | undefined;
  private adoptionPromise: Promise<boolean> | undefined;
  private adopted = false;
  private incompatibleError: OpencodePtyDaemonError | undefined;
  private verifiedBinaryPromise: Promise<string> | undefined;
  private closed = false;

  constructor(private readonly options: OpencodePtyDaemonOptions = {}) {
    this.runtimeRoot = options.runtimeRoot ?? defaultOpencodePtyRuntimeRoot();
  }

  getRuntimeRoot(): string {
    return this.runtimeRoot;
  }

  getHandoffPath(): string {
    return defaultOpencodePtyHandoffPath(this.runtimeRoot);
  }

  getInstanceId(): string | null {
    return this.registration?.instance_id ?? null;
  }

  /**
   * If a private handoff descriptor exists under `<userData>/pty/handoff.json`,
   * attempt to claim the handed-off daemon before its 120-second ticket expires.
   * Terminal failures (expired, malformed, unsafe permissions, rejected ticket)
   * delete the descriptor and reap the stale daemon; transient failures leave
   * an unexpired descriptor intact so a retry can still adopt it.
   */
  adoptHandoffIfPresent(): Promise<boolean> {
    if (this.closed) return Promise.resolve(false);
    if (this.owner && this.registration) return Promise.resolve(this.adopted);
    if (this.adoptionPromise) return this.adoptionPromise;
    const pending = this.performAdoptHandoff().finally(() => {
      if (this.adoptionPromise === pending) this.adoptionPromise = undefined;
    });
    this.adoptionPromise = pending;
    return pending;
  }

  private async performAdoptHandoff(): Promise<boolean> {
    const handoffPath = this.getHandoffPath();
    try {
      await assertPrivatePath(this.runtimeRoot, "dir", "opencode-pty runtime root");
      await assertPrivatePath(handoffPath, "file", "opencode-pty handoff descriptor");
    } catch (error) {
      const daemonErr = asDaemonError("connect", error);
      if (daemonErr.kind === "connect") {
        await this.reapStaleRuntimeDirs();
        return false;
      }
      this.options.log?.warn("Refusing unsafe opencode-pty handoff descriptor.", daemonErr);
      await fs.unlink(handoffPath).catch(() => undefined);
      return false;
    }

    let raw: string;
    try {
      raw = await fs.readFile(handoffPath, "utf8");
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") {
        await this.reapStaleRuntimeDirs();
        return false;
      }
      this.options.log?.warn("Could not read opencode-pty handoff descriptor.", error);
      return false;
    }

    const descriptor = parseHandoffDescriptor(raw);
    if (!descriptor) {
      this.options.log?.warn("Discarding malformed opencode-pty handoff descriptor.");
      await fs.unlink(handoffPath).catch(() => undefined);
      await this.reapStaleRuntimeDirs();
      return false;
    }

    const resolvedRoot = path.resolve(this.runtimeRoot);
    const resolvedDir = path.resolve(descriptor.directory);
    if (!resolvedDir.startsWith(`${resolvedRoot}${path.sep}`)) {
      this.options.log?.warn("Refusing opencode-pty handoff outside runtime directory.");
      await fs.unlink(handoffPath).catch(() => undefined);
      await this.reapStaleRuntimeDirs();
      return false;
    }

    if (descriptor.expiresAt <= Date.now()) {
      this.options.log?.info("Discarding expired opencode-pty restart handoff.");
      await fs.unlink(handoffPath).catch(() => undefined);
      await this.reapRuntimeDirectory(resolvedDir);
      await this.reapStaleRuntimeDirs();
      return false;
    }

    if (!(await isContainedPrivateDir(this.runtimeRoot, resolvedDir))) {
      this.options.log?.warn("Discarding opencode-pty handoff with missing or invalid directory.");
      await fs.unlink(handoffPath).catch(() => undefined);
      await this.reapStaleRuntimeDirs();
      return false;
    }

    const retryDelays = [0, ...(this.options.adoptionRetryDelaysMs ?? ADOPTION_RETRY_DELAYS_MS)];
    let found: DaemonRegistration | undefined;
    let lastError: OpencodePtyDaemonError | undefined;

    for (let attempt = 0; attempt < retryDelays.length; attempt += 1) {
      const delayMs = retryDelays[attempt] ?? 0;
      if (delayMs > 0) await sleep(delayMs);
      if (this.closed) return false;
      if (descriptor.expiresAt <= Date.now()) {
        this.options.log?.info("opencode-pty restart handoff expired during adoption.");
        await fs.unlink(handoffPath).catch(() => undefined);
        await this.reapRuntimeDirectory(resolvedDir);
        await this.reapStaleRuntimeDirs();
        return false;
      }

      try {
        found = await this.discover(resolvedDir);
        if (found.instance_id !== descriptor.instanceId) {
          throw new OpencodePtyDaemonError(
            "registration",
            "opencode-pty restart daemon instance changed",
            found.pid,
          );
        }
        await this.claim(found, descriptor.ticket, resolvedDir);
        this.runtimeId = path.basename(resolvedDir);
        this.adopted = true;
        await fs.unlink(handoffPath).catch(() => undefined);
        await this.reapStaleRuntimeDirs(new Set([this.runtimeId]));
        this.options.log?.info("Adopted opencode-pty daemon from restart handoff.", {
          pid: found.pid,
          instanceId: found.instance_id,
        });
        return true;
      } catch (error) {
        const daemonErr = asDaemonError("connect", error);
        lastError = daemonErr;
        const isTerminal =
          daemonErr.kind === "protocol" ||
          daemonErr.kind === "registration" ||
          daemonErr.kind === "request";
        if (isTerminal) {
          this.options.log?.warn(
            "Discarding rejected opencode-pty restart handoff; terminals will start fresh.",
            daemonErr,
          );
          await fs.unlink(handoffPath).catch(() => undefined);
          if (found) {
            await this.stopDaemonProcess({
              directory: resolvedDir,
              registration: found,
              pid: found.pid,
              pidTrusted: true,
              timeoutMs: REAP_SHUTDOWN_TIMEOUT_MS,
            });
          } else {
            await this.reapRuntimeDirectory(resolvedDir);
          }
          await this.reapStaleRuntimeDirs();
          return false;
        }
      }
    }

    if (descriptor.expiresAt <= Date.now()) {
      await fs.unlink(handoffPath).catch(() => undefined);
      await this.reapRuntimeDirectory(resolvedDir);
      await this.reapStaleRuntimeDirs();
      return false;
    }

    // Transient connect/response failure before expiry: preserve handoff.json
    // and keep the handed-off daemon alive so a subsequent call can retry.
    this.options.log?.warn(
      "Could not reach opencode-pty restart handoff yet; preserving handoff descriptor for retry.",
      lastError,
    );
    return false;
  }

  private async resolveVerifiedBinary(): Promise<string> {
    if (!this.verifiedBinaryPromise) {
      const candidate =
        this.options.binaryPath ?? resolveDefaultOpencodePtyBinaryPath(this.options.isPackaged);
      this.verifiedBinaryPromise = verifyOpencodePtyBinary(candidate, {
        platform: this.options.platform,
        arch: this.options.arch,
        skipChecksum: this.options.skipBinaryChecksum,
        isPackaged: this.options.isPackaged,
      }).catch((error) => {
        this.verifiedBinaryPromise = undefined;
        throw error;
      });
    }
    return this.verifiedBinaryPromise;
  }

  private async readValidatedRegistration(directory: string): Promise<DaemonRegistration> {
    await assertPrivatePath(directory, "dir", "opencode-pty runtime directory");
    const servicePath = path.join(directory, "service.json");
    await assertPrivatePath(servicePath, "file", "opencode-pty service.json");
    let raw: string;
    try {
      raw = await fs.readFile(servicePath, "utf8");
    } catch (error) {
      throw asDaemonError("connect", error);
    }
    const decoded = parseRegistration(raw);
    if (!path.isAbsolute(decoded.socket)) {
      throw new OpencodePtyDaemonError(
        "registration",
        `opencode-pty socket path must be absolute: ${decoded.socket}`,
      );
    }
    await assertPrivatePath(path.dirname(decoded.socket), "dir", "opencode-pty socket directory");
    await assertPrivatePath(decoded.socket, "socket", "opencode-pty socket");
    return decoded;
  }

  private async discover(
    directory = path.join(this.runtimeRoot, this.runtimeId),
    timeoutMs = REQUEST_TIMEOUT_MS,
  ): Promise<DaemonRegistration> {
    const decoded = await this.readValidatedRegistration(directory);
    if (decoded.protocol !== OPENCODE_PTY_PROTOCOL_VERSION) {
      throw new OpencodePtyDaemonError(
        "protocol",
        `opencode-pty protocol mismatch: daemon=${decoded.protocol}, client=${OPENCODE_PTY_PROTOCOL_VERSION}`,
        decoded.pid,
      );
    }
    const pong = await oneShotRequest(decoded, { op: "ping" }, timeoutMs);
    if (
      pong.type !== "pong" ||
      pong.instance_id !== decoded.instance_id ||
      pong.pid !== decoded.pid ||
      pong.protocol !== OPENCODE_PTY_PROTOCOL_VERSION
    ) {
      throw new OpencodePtyDaemonError("protocol", "opencode-pty registration verification failed");
    }
    return decoded;
  }

  private async claim(
    current: DaemonRegistration,
    ticket?: string,
    directory = path.join(this.runtimeRoot, this.runtimeId),
  ): Promise<void> {
    const connection = await openOwnerConnection(current, ticket);
    if (this.closed) {
      connection.socket.destroy();
      throw new OpencodePtyDaemonError("connect", "opencode-pty daemon client is closed");
    }
    this.owner = connection;
    this.registration = current;
    this.lastKnownDaemon = {
      directory,
      registration: current,
      pid: current.pid,
      pidTrusted: true,
    };
    connection.socket.once("close", () => {
      if (this.owner !== connection) return;
      this.owner = undefined;
      this.registration = undefined;
    });
  }

  private async abandon(): Promise<void> {
    const previous = this.lastKnownDaemon ?? {
      directory: path.join(this.runtimeRoot, this.runtimeId),
      registration: this.registration,
      pid: this.registration?.pid,
      pidTrusted: Boolean(this.registration),
    };
    this.owner?.socket.destroy();
    this.owner = undefined;
    this.registration = undefined;
    this.lastKnownDaemon = undefined;
    this.adopted = false;
    this.runtimeId = randomUUID();
    if (await isContainedPrivateDir(this.runtimeRoot, previous.directory)) {
      await this.stopDaemonProcess({
        directory: previous.directory,
        registration: previous.registration,
        pid: previous.pid,
        pidTrusted: previous.pidTrusted,
        timeoutMs: REAP_SHUTDOWN_TIMEOUT_MS,
      });
    }
  }

  private isPidAlive(pid: number | undefined): boolean {
    if (pid === undefined || !Number.isSafeInteger(pid) || pid <= 0) return false;
    return (this.options.isProcessAlive ?? defaultIsProcessAlive)(pid);
  }

  private signalPid(pid: number, signal: NodeJS.Signals): void {
    (this.options.signalProcess ?? defaultSignalProcess)(pid, signal);
  }

  private async verifyPidForDir(pid: number, directory: string): Promise<boolean> {
    return await (this.options.verifyDaemonProcess ?? defaultVerifyDaemonProcess)(pid, directory);
  }

  private async waitForPidExit(pid: number, waitMs: number): Promise<boolean> {
    const deadline = Date.now() + waitMs;
    while (Date.now() < deadline) {
      if (!this.isPidAlive(pid)) return true;
      await sleep(25);
    }
    return !this.isPidAlive(pid);
  }

  private async stopDaemonProcess(params: {
    readonly directory: string;
    readonly registration?: DaemonRegistration;
    readonly pid?: number;
    readonly pidTrusted: boolean;
    readonly timeoutMs: number;
    readonly onAfterShutdownRequest?: () => void;
  }): Promise<void> {
    const { directory, timeoutMs } = params;
    let registration = params.registration;
    if (!registration) {
      try {
        registration = await this.readValidatedRegistration(directory);
      } catch {
        registration = undefined;
      }
    }

    const targetPid = registration?.pid ?? params.pid;
    let pidTrusted = params.pidTrusted;

    if (registration) {
      try {
        const pong = await oneShotRequest(registration, { op: "ping" }, REAP_PING_TIMEOUT_MS);
        if (
          pong.type === "pong" &&
          pong.instance_id === registration.instance_id &&
          pong.pid === registration.pid
        ) {
          pidTrusted = true;
        }
      } catch {
        // Ping failed; still attempt shutdown if socket responds.
      }
      try {
        await oneShotRequest(
          registration,
          { op: "shutdown" },
          Math.min(timeoutMs, REAP_SHUTDOWN_TIMEOUT_MS),
        );
      } catch {
        // Best-effort protocol shutdown; escalate below if still alive.
      }
      params.onAfterShutdownRequest?.();
      const deadline = Date.now() + Math.min(timeoutMs, REAP_SHUTDOWN_TIMEOUT_MS);
      while (Date.now() < deadline) {
        if (targetPid !== undefined && !this.isPidAlive(targetPid)) break;
        try {
          await oneShotRequest(registration, { op: "ping" }, REAP_PING_TIMEOUT_MS);
        } catch {
          if (targetPid === undefined || !this.isPidAlive(targetPid)) break;
        }
        await sleep(50);
      }
    } else {
      params.onAfterShutdownRequest?.();
    }

    const killGraceMs = this.options.reapKillGraceMs ?? REAP_KILL_GRACE_MS;
    if (targetPid !== undefined && this.isPidAlive(targetPid)) {
      const canSignal = pidTrusted || (await this.verifyPidForDir(targetPid, directory));
      if (canSignal) {
        this.signalPid(targetPid, "SIGTERM");
        const exitedAfterTerm = await this.waitForPidExit(targetPid, killGraceMs);
        if (!exitedAfterTerm) {
          this.signalPid(targetPid, "SIGKILL");
          await this.waitForPidExit(targetPid, killGraceMs);
        }
      }
    }

    if (targetPid === undefined || !this.isPidAlive(targetPid)) {
      if (await isContainedPrivateDir(this.runtimeRoot, directory)) {
        await fs.rm(directory, { recursive: true, force: true }).catch(() => undefined);
      }
    }
  }

  private async reapRuntimeDirectory(directory: string): Promise<void> {
    if (!(await isContainedPrivateDir(this.runtimeRoot, directory))) return;
    await this.stopDaemonProcess({
      directory,
      pidTrusted: false,
      timeoutMs: REAP_SHUTDOWN_TIMEOUT_MS,
    });
  }

  /**
   * Reap orphaned daemon processes and stale runtime directories left behind
   * by crashes, SIGKILL, shutdown ceilings, timed-out owner exchanges, or
   * expired handoffs under `runtimeRoot`.
   */
  async reapStaleRuntimeDirs(keepRuntimeIds: ReadonlySet<string> = new Set()): Promise<void> {
    try {
      await assertPrivatePath(this.runtimeRoot, "dir", "opencode-pty runtime root");
    } catch {
      return;
    }

    const keep = new Set(keepRuntimeIds);
    // Never reap a directory referenced by a still-unexpired handoff descriptor.
    try {
      await assertPrivatePath(this.getHandoffPath(), "file", "opencode-pty handoff descriptor");
      const raw = await fs.readFile(this.getHandoffPath(), "utf8");
      const descriptor = parseHandoffDescriptor(raw);
      if (
        descriptor &&
        descriptor.expiresAt > Date.now() &&
        (await isContainedPrivateDir(this.runtimeRoot, descriptor.directory))
      ) {
        keep.add(path.basename(path.resolve(descriptor.directory)));
      }
    } catch {
      // No valid pending handoff descriptor.
    }

    let entries;
    try {
      entries = await fs.readdir(this.runtimeRoot, { withFileTypes: true });
    } catch {
      return;
    }
    for (const entry of entries) {
      if (entry.name === HANDOFF_FILENAME) continue;
      if (keep.has(entry.name)) continue;
      if (!entry.isDirectory() || entry.isSymbolicLink()) continue;
      await this.reapRuntimeDirectory(path.join(this.runtimeRoot, entry.name));
    }
  }

  private async spawnDaemon(): Promise<DaemonRegistration> {
    const executable = await this.resolveVerifiedBinary();
    await ensurePrivateDir(this.runtimeRoot);
    const daemonDir = path.join(this.runtimeRoot, this.runtimeId);
    const spawnFn = this.options.spawnDaemonProcess ?? spawn;

    let childExited = false;
    const child = await new Promise<ReturnType<typeof spawn>>((resolve, reject) => {
      const spawned = spawnFn(
        executable,
        ["daemon", "--runtime-dir", this.runtimeRoot, "--name", this.runtimeId],
        {
          detached: true,
          windowsHide: true,
          stdio: "ignore",
        },
      );
      spawned.once("exit", () => {
        childExited = true;
      });
      spawned.once("spawn", () => {
        spawned.unref();
        resolve(spawned);
      });
      spawned.once("error", (error) => reject(asDaemonError("spawn", error)));
    });

    if (typeof child.pid === "number" && child.pid > 0) {
      this.lastKnownDaemon = {
        directory: daemonDir,
        pid: child.pid,
        pidTrusted: true,
      };
    }

    const deadline = Date.now() + STARTUP_TIMEOUT_MS;
    let lastError: OpencodePtyDaemonError | undefined;
    try {
      while (Date.now() < deadline && child.exitCode === null && child.signalCode === null) {
        try {
          const found = await this.discover(daemonDir);
          await this.claim(found, undefined, daemonDir);
          return found;
        } catch (error) {
          const daemonErr = asDaemonError("connect", error);
          if (
            daemonErr.kind === "protocol" &&
            daemonErr.pid !== undefined &&
            daemonErr.pid === child.pid
          ) {
            this.incompatibleError = daemonErr;
            throw daemonErr;
          }
          lastError = daemonErr;
        }
        await sleep(50);
      }
      throw (
        lastError ??
        new OpencodePtyDaemonError("connect", "opencode-pty daemon did not become ready in time")
      );
    } catch (error) {
      if (!childExited && typeof child.pid === "number" && child.pid > 0) {
        const killGraceMs = this.options.reapKillGraceMs ?? REAP_KILL_GRACE_MS;
        this.signalPid(child.pid, "SIGTERM");
        const exitedAfterTerm = await this.waitForPidExit(child.pid, killGraceMs);
        if (!exitedAfterTerm) {
          this.signalPid(child.pid, "SIGKILL");
          await this.waitForPidExit(child.pid, killGraceMs);
        }
      }
      await fs.rm(daemonDir, { recursive: true, force: true }).catch(() => undefined);
      if (this.lastKnownDaemon?.directory === daemonDir) {
        this.lastKnownDaemon = undefined;
      }
      throw error;
    }
  }

  private async startDaemon(): Promise<DaemonRegistration> {
    try {
      return await this.spawnDaemon();
    } catch (error) {
      const daemonErr = asDaemonError("spawn", error);
      if (
        daemonErr.kind === "binary" ||
        daemonErr.kind === "spawn" ||
        daemonErr === this.incompatibleError
      ) {
        throw daemonErr;
      }
      this.options.log?.warn("Starting opencode-pty in a fresh runtime directory.", daemonErr);
      await this.abandon();
      return await this.spawnDaemon();
    }
  }

  private async connect(shouldStart: boolean): Promise<DaemonRegistration> {
    if (this.closed) {
      throw new OpencodePtyDaemonError("connect", "opencode-pty daemon client is closed");
    }
    await this.adoptHandoffIfPresent();
    if (this.registration) return this.registration;
    if (this.startupPromise) return await this.startupPromise;

    const pending = (async (): Promise<DaemonRegistration> => {
      if (this.registration) return this.registration;
      try {
        const found = await this.discover();
        if (!this.owner) await this.claim(found);
        this.registration = found;
        return found;
      } catch (error) {
        const daemonErr = asDaemonError("connect", error);
        if (shouldStart && daemonErr.kind === "connect") {
          if (this.incompatibleError) throw this.incompatibleError;
          return await this.startDaemon();
        }
        throw daemonErr;
      }
    })();

    this.startupPromise = pending;
    try {
      return await pending;
    } finally {
      if (this.startupPromise === pending) this.startupPromise = undefined;
    }
  }

  private async request(
    value: Record<string, unknown>,
    shouldStart = false,
  ): Promise<Record<string, unknown>> {
    const attempt = async (start: boolean) => {
      const current = await this.connect(start);
      try {
        return await oneShotRequest(current, value);
      } catch (error) {
        const daemonErr = asDaemonError("response", error);
        if (daemonErr.kind === "registration" && this.registration === current) {
          this.registration = undefined;
        }
        throw daemonErr;
      }
    };

    try {
      return await attempt(shouldStart);
    } catch (error) {
      const daemonErr = asDaemonError("connect", error);
      if (daemonErr.kind === "registration") {
        return await attempt(shouldStart);
      }
      if (daemonErr.kind === "connect" && shouldStart) {
        this.registration = undefined;
        return await attempt(true);
      }
      throw daemonErr;
    }
  }

  private async requestIfRunning(
    value: Record<string, unknown>,
  ): Promise<Record<string, unknown> | undefined> {
    try {
      return await this.request(value, false);
    } catch (error) {
      const daemonErr = asDaemonError("connect", error);
      if (daemonErr.kind === "connect") return undefined;
      throw daemonErr;
    }
  }

  async createPty(input: CreateDaemonPtyInput): Promise<DaemonProcessInfo> {
    const response = await this.request(
      {
        op: "create_pty",
        program: input.program,
        args: [...input.args],
        cwd: input.cwd,
        env: { ...input.env },
        group_id: input.groupId,
        title: input.title,
        cols: input.cols,
        rows: input.rows,
      },
      true,
    );
    if (response.type !== "created" || !response.process) {
      throw new OpencodePtyDaemonError(
        "protocol",
        `Unexpected opencode-pty create_pty response: ${String(response.type)}`,
      );
    }
    return response.process as DaemonProcessInfo;
  }

  async listPtys(groupId?: string): Promise<DaemonProcessInfo[]> {
    const response = await this.requestIfRunning({ op: "list", mode: "pty" });
    if (!response) return [];
    if (response.type !== "processes" || !Array.isArray(response.processes)) {
      throw new OpencodePtyDaemonError(
        "protocol",
        `Unexpected opencode-pty list response: ${String(response.type)}`,
      );
    }
    const processes = response.processes as DaemonProcessInfo[];
    if (groupId === undefined) return processes;
    return processes.filter((proc) => proc.group_id === groupId);
  }

  async getPty(id: number): Promise<DaemonProcessInfo | null> {
    try {
      const response = await this.requestIfRunning({ op: "get", id });
      if (!response) return null;
      if (response.type !== "process" || !response.process) {
        throw new OpencodePtyDaemonError(
          "protocol",
          `Unexpected opencode-pty get response: ${String(response.type)}`,
        );
      }
      const proc = response.process as DaemonProcessInfo;
      return proc.mode === "pty" ? proc : null;
    } catch (error) {
      if (error instanceof OpencodePtyDaemonError && error.kind === "request") {
        return null;
      }
      throw error;
    }
  }

  async input(
    id: number,
    attachmentId: string,
    cols: number,
    rows: number,
    data: Buffer,
  ): Promise<void> {
    const response = await this.request({
      op: "input",
      id,
      attachment_id: attachmentId,
      cols,
      rows,
      data_base64: data.toString("base64"),
    });
    if (response.type !== "ok") {
      throw new OpencodePtyDaemonError(
        "protocol",
        `Unexpected opencode-pty input response: ${String(response.type)}`,
      );
    }
  }

  async resize(id: number, cols: number, rows: number, attachmentId?: string): Promise<void> {
    const response = await this.request({
      op: "resize",
      id,
      attachment_id: attachmentId ?? null,
      cols,
      rows,
    });
    if (response.type !== "ok") {
      throw new OpencodePtyDaemonError(
        "protocol",
        `Unexpected opencode-pty resize response: ${String(response.type)}`,
      );
    }
  }

  async snapshot(id: number): Promise<DaemonSnapshotResult> {
    const response = await this.request({ op: "snapshot", id });
    if (response.type !== "snapshot" || !response.process) {
      throw new OpencodePtyDaemonError(
        "protocol",
        `Unexpected opencode-pty snapshot response: ${String(response.type)}`,
      );
    }
    return {
      process: response.process as DaemonProcessInfo,
      text: String(response.text ?? ""),
      checkpoint: Buffer.from(String(response.checkpoint_base64 ?? ""), "base64"),
      cursorX: Number(response.cursor_x ?? 0),
      cursorY: Number(response.cursor_y ?? 0),
    };
  }

  async subscribe(id: number, input: DaemonSubscribeInput): Promise<DaemonAttachment> {
    const attempt = async () => {
      const current = await this.connect(false);
      try {
        return await subscribeOnSocket(current, id, input);
      } catch (error) {
        const daemonErr = asDaemonError("connect", error);
        if (daemonErr.kind === "registration" && this.registration === current) {
          this.registration = undefined;
        }
        throw daemonErr;
      }
    };
    try {
      return await attempt();
    } catch (error) {
      const daemonErr = asDaemonError("connect", error);
      if (daemonErr.kind === "registration") return await attempt();
      throw daemonErr;
    }
  }

  async terminate(id: number): Promise<void> {
    const response = await this.requestIfRunning({ op: "terminate", id });
    if (!response) return;
    if (response.type !== "ok") {
      throw new OpencodePtyDaemonError(
        "protocol",
        `Unexpected opencode-pty terminate response: ${String(response.type)}`,
      );
    }
  }

  /**
   * Request a 120-second restart handoff ticket from the daemon and persist it
   * to `<userData>/pty/handoff.json` (`0600`) inside `<userData>/pty/` (`0700`).
   */
  async prepareHandoff(): Promise<DaemonHandoffDescriptor | null> {
    if (!this.owner || !this.registration) return null;
    const response = await this.owner.exchange({ op: "prepare_handoff" });
    if (
      response.type !== "handoff" ||
      typeof response.ticket !== "string" ||
      typeof response.expires_at !== "number"
    ) {
      throw new OpencodePtyDaemonError("protocol", "Expected opencode-pty handoff ticket");
    }
    const maxExpiresAt = Date.now() + OPENCODE_PTY_HANDOFF_TTL_MS;
    const descriptor: DaemonHandoffDescriptor = {
      version: 1,
      directory: path.join(this.runtimeRoot, this.runtimeId),
      instanceId: this.registration.instance_id,
      ticket: response.ticket,
      expiresAt: Math.min(response.expires_at, maxExpiresAt),
    };
    await writePrivateJsonAtomic(this.getHandoffPath(), descriptor);
    return descriptor;
  }

  /**
   * Full user quit: remove any pending handoff file, send `shutdown` to the
   * daemon (even if the owner socket already dropped), escalate to verified
   * SIGTERM/SIGKILL if it refuses to exit, and reap all runtime directories.
   */
  async shutdown(): Promise<void> {
    this.closed = true;
    await fs.unlink(this.getHandoffPath()).catch(() => undefined);
    const current = this.registration ?? this.lastKnownDaemon?.registration;
    const activeDir =
      this.lastKnownDaemon?.directory ?? path.join(this.runtimeRoot, this.runtimeId);
    const knownPid = current?.pid ?? this.lastKnownDaemon?.pid;
    const pidTrusted = Boolean(current || this.lastKnownDaemon?.pidTrusted);
    this.registration = undefined;
    this.lastKnownDaemon = undefined;
    const ownerConnection = this.owner;
    this.owner = undefined;

    if (current || knownPid !== undefined) {
      await this.stopDaemonProcess({
        directory: activeDir,
        registration: current,
        pid: knownPid,
        pidTrusted,
        timeoutMs: this.options.shutdownTimeoutMs ?? SHUTDOWN_TIMEOUT_MS,
        onAfterShutdownRequest: () => ownerConnection?.socket.destroy(),
      });
    } else {
      ownerConnection?.socket.destroy();
    }
    await this.reapStaleRuntimeDirs();
  }
}
