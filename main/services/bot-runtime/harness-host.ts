// One Pi Durable harness per Bot, hosted in Electron main.
//
// Each Bot owns `<profile>/bots/<botId>/session.sqlite`; its conversation is
// the harness's root conversation, so the storage path derived from the Bot
// id is the conversation's whole identity. Harnesses open lazily, close after
// an idle period with no live work, and are all owned under one exclusive
// profile lock (see profile-lock.ts).
//
// Recovery is explicit. Opening and inspecting a harness never starts its
// task scheduler: this module never calls `resume()`, `submit()`, `wait*()`
// or anything else that asks for progress, except `abort()` while destroying
// a Bot. Interrupted work stays paused until the user chooses Resume.

import * as fs from "node:fs/promises";
import * as path from "node:path";
import { BACKGROUND_CONTEXT, withCancel } from "@earendil-works/chord/context";
import type { Context } from "@earendil-works/chord/context";
import { cleanupSessionResources, type Models } from "@earendil-works/pi-ai";
import {
  Harness,
  ProviderDoc,
  type Conversation,
  type HarnessInspection,
  type HarnessSettings,
  type RegistryReader,
} from "@earendil-works/pi-durable";
import { SqliteStorage } from "@earendil-works/pi-durable/storage/sqlite";
import { openNodeSqliteDatabase } from "@earendil-works/pi-durable/storage/sqlite/node";
import { DatabaseSync } from "node:sqlite";
import { initializeSqliteReclamation, reclaimSqlitePages } from "../sqlite-reclamation.js";
import { runSessionCompaction, type SessionCompactionRunOptions } from "./session-compaction.js";
import {
  BOT_SQLITE_PREFLIGHT_CONCURRENCY,
  runSqlitePreflightCheck,
  runWithBoundedConcurrency,
  type SqlitePreflightOptions,
  type SqlitePreflightResult,
} from "./sqlite-preflight-client.js";
import {
  acquireBotProfileLock,
  BOT_PROFILE_LOCK_FILE,
  BOT_PROFILE_GUARD_FILE,
} from "./profile-lock.js";
import { AIDEN_PI_CLIENT_IDENTITY } from "../pi-client-identity.js";
import { MODEL_CALL_RETRY_POLICY } from "../model-call-retry.js";

export const BOT_SESSION_FILE = "session.sqlite";
export const BOT_ROUTINES_DIR = "routines";
/**
 * Recovered work never runs until the person chooses Resume, so the person
 * already decides whether a task a crash cut off runs again. Pi Durable's
 * crash-loop guard (default 5, counted at each open) would instead end the
 * task as `restart_limit` without asking. A failed model request retries as a
 * chat's does (Pi Durable's own default is three retries).
 */
export const BOT_HARNESS_SETTINGS: HarnessSettings = Object.freeze({
  restartLimit: Infinity,
  retry: { ...MODEL_CALL_RETRY_POLICY },
});
export const DEFAULT_BOT_IDLE_CLOSE_MS = 600_000;
/** Bound Bot SQLite growth (~1 GiB at the default 4 KiB page size). */
export const BOT_SQLITE_MAX_PAGE_COUNT = 262_144;
const SQLITE_OVER_LIMIT_HEADROOM_DIVISOR = 16;
const SQLITE_OVER_LIMIT_MIN_HEADROOM_PAGES = 256;
const DESTROY_ABORT_TIMEOUT_MS = 10_000;
/** How long `suspend` waits for a harness to close: the same budget as quit. */
export const DEFAULT_BOT_SUSPEND_TIMEOUT_MS = 5_000;
const MAX_BOT_ID_LENGTH = 200;
const PLAIN_DIRECTORY_CHARACTER = /^[A-Za-z0-9_-]$/u;
const ENCODED_DIRECTORY_NAME = /^(?:[A-Za-z0-9_-]|~[0-9a-f]{2})+$/u;

export interface BotHarnessHostOptions {
  /** Host-owned native helper; CLI bundles it beside its entry point. */
  leaseHelperPath?: string;
  /** The profile directory; Bot sessions live under `<profileDir>/bots/`. */
  profileDir: string;
  /**
   * Installed on every open, before anything can run (`createBotRegistry`).
   * A registry with `attachHarness` is bound to the harness it serves.
   */
  buildRegistry(
    botId: string,
    routineId?: string,
  ): RegistryReader & { attachHarness?(harness: Harness): void };
  /** pi-ai model access for generation: one view for every Bot, or each Bot's own. */
  models: Models | ((botId: string) => Models);
  settings?: HarnessSettings;
  idleCloseMs?: number;
  /**
   * Opt-in configuration for throttled idle `session.sqlite` compaction.
   * Disabled by default when omitted or `false`.
   */
  idleCompaction?: Omit<SessionCompactionRunOptions, "signal"> | boolean;
  now?: () => number;
  /** Receives extension failures that do not fail an operation. */
  onReport?(botId: string, error: unknown): void;
  /** Maximum page count enforced via `PRAGMA max_page_count` on opened Bot databases. */
  sqliteMaxPageCount?: number;
  /** Off-thread SQLite startup preflight worker configuration. */
  sqlitePreflight?: SqlitePreflightOptions;
}

export interface BotHarnessOpenResult {
  harness: Harness;
  /** The Bot's one conversation: the harness root. */
  conversation: Conversation;
  /**
   * Set once, on the open that replaced an unreadable `session.sqlite`: the
   * name it was moved aside to. The caller shows a one-time notice.
   */
  recoveredCorruptFile?: string;
}

export interface BotInterruption {
  botId: string;
  /** Unfinished input submission, as a decimal string. */
  submissionId: string;
}

export interface BotRoutineInterruption {
  botId: string;
  routineId: string;
  /** Unfinished input submission, as a decimal string. */
  submissionId: string;
}

export interface BotHarnessHost {
  open(botId: string): Promise<BotHarnessOpenResult>;
  /** Open a routine's isolated SQLite harness under `<profile>/bots/<botDir>/routines/<routineDir>/session.sqlite`. */
  openRoutine(botId: string, routineId: string): Promise<BotHarnessOpenResult>;
  /** Restart the idle timer, for example on every submit. */
  touch(botId: string): void;
  /** Restart a routine harness's idle timer. */
  touchRoutine(botId: string, routineId: string): void;
  /** Inspect an open (or openable) Bot without scheduling anything. */
  inspect(botId: string): Promise<HarnessInspection>;
  /** Inspect an open (or openable) routine harness without scheduling anything. */
  inspectRoutine(botId: string, routineId: string): Promise<HarnessInspection>;
  /** Whether a routine's `session.sqlite` exists on disk (without opening it). */
  hasRoutineSession(botId: string, routineId: string): Promise<boolean>;
  /** Startup scan: every Bot with unfinished work. Never resumes anything. */
  interruptedBots(): Promise<BotInterruption[]>;
  /** Scan routine harnesses for unfinished work without resuming anything. */
  interruptedRoutines(botId?: string): Promise<BotRoutineInterruption[]>;
  close(botId: string): Promise<void>;
  closeRoutine(botId: string, routineId: string): Promise<void>;
  /**
   * Pause support: close the Bot's harness (and every open routine harness for
   * that Bot) even while a turn is live, bounded like quit. Closing signals
   * every task and joins it without writing, so a running turn stays placed
   * and is reported `interrupted` once reopened; nothing is aborted or
   * dismissed. `timed_out`: a task ignored its signal; the close keeps
   * running, and later opens wait behind it. Unlike `destroy`, the Bot can be
   * reopened at once.
   */
  suspend(botId: string, timeoutMs?: number): Promise<"closed" | "timed_out" | "not_open">;
  /** Suspend one routine harness, leaving any running turn interrupted. */
  suspendRoutine(
    botId: string,
    routineId: string,
    timeoutMs?: number,
  ): Promise<"closed" | "timed_out" | "not_open">;
  /** Abort the live submission, close, and remove `bots/<id>/` (including all routine harnesses). */
  destroy(botId: string): Promise<void>;
  /** Abort any live run in this routine harness, close it, and remove `bots/<botDir>/routines/<routineDir>/`. */
  destroyRoutine(botId: string, routineId: string): Promise<void>;
  /** Remove Bot directories with no known Bot record. Returns the removed directory names. */
  sweepOrphans(knownBotIds: ReadonlySet<string>): Promise<string[]>;
  isOpen(botId: string): boolean;
  isRoutineOpen(botId: string, routineId: string): boolean;
  openRoutineIds(botId: string): string[];
  shutdown(): Promise<void>;
}

export type BotHarnessHostUnavailable = { unavailable: "held_by_live_process"; pid: number };

export class BotDeletedError extends Error {
  constructor(readonly botId: string) {
    super(`Bot ${botId} was deleted`);
    this.name = "BotDeletedError";
  }
}

export class BotHarnessHostClosedError extends Error {
  constructor() {
    super("The Bot runtime is shut down");
    this.name = "BotHarnessHostClosedError";
  }
}

export function isBotHarnessHostUnavailable(
  value: BotHarnessHost | BotHarnessHostUnavailable,
): value is BotHarnessHostUnavailable {
  return "unavailable" in value;
}

export function assertBotId(botId: string): void {
  // Bot ids look like `bot:<uuid>`; anything else must still be one printable token.
  const unsafe = [...botId].some((character) => {
    const code = character.codePointAt(0)!;
    return code < 0x20 || code === 0x7f || character === "/" || character === "\\";
  });
  if (botId.length === 0 || botId.length > MAX_BOT_ID_LENGTH || unsafe) {
    throw new Error(`Invalid Bot id: ${JSON.stringify(botId)}`);
  }
}

export function assertRoutineId(routineId: string): void {
  const unsafe = [...routineId].some((character) => {
    const code = character.codePointAt(0)!;
    return code < 0x20 || code === 0x7f || character === "/" || character === "\\";
  });
  if (routineId.length === 0 || routineId.length > MAX_BOT_ID_LENGTH || unsafe) {
    throw new Error(`Invalid routine id: ${JSON.stringify(routineId)}`);
  }
}

/**
 * The directory name of a Bot: its id with every character outside
 * `[A-Za-z0-9_-]` written as `~xx` UTF-8 bytes (`bot:1` -> `bot~3a1`). It is
 * a single safe path segment on every platform and never collides with the
 * lock file or hidden staging names, which contain a dot.
 */
export function botDirectoryName(botId: string): string {
  assertBotId(botId);
  return encodeDirectoryName(botId);
}

/** Directory name of a routine under `<profile>/bots/<botDir>/routines/`. */
export function routineDirectoryName(routineId: string): string {
  assertRoutineId(routineId);
  return encodeDirectoryName(routineId);
}

function encodeDirectoryName(value: string): string {
  let name = "";
  for (const character of value) {
    if (PLAIN_DIRECTORY_CHARACTER.test(character)) {
      name += character;
      continue;
    }
    for (const byte of Buffer.from(character, "utf8"))
      name += `~${byte.toString(16).padStart(2, "0")}`;
  }
  return name;
}

function decodeDirectoryName(name: string): string | null {
  if (!ENCODED_DIRECTORY_NAME.test(name)) return null;
  const bytes: number[] = [];
  for (let index = 0; index < name.length; ) {
    if (name[index] === "~") {
      bytes.push(Number.parseInt(name.slice(index + 1, index + 3), 16));
      index += 3;
    } else {
      bytes.push(name.charCodeAt(index));
      index += 1;
    }
  }
  return Buffer.from(bytes).toString("utf8");
}

/** Inverse of `botDirectoryName`, or `null` for a name it never produces. */
export function botIdFromDirectoryName(name: string): string | null {
  const botId = decodeDirectoryName(name);
  if (botId === null) return null;
  try {
    return botDirectoryName(botId) === name ? botId : null;
  } catch {
    return null;
  }
}

/** Inverse of `routineDirectoryName`, or `null` for a name it never produces. */
export function routineIdFromDirectoryName(name: string): string | null {
  const routineId = decodeDirectoryName(name);
  if (routineId === null) return null;
  try {
    return routineDirectoryName(routineId) === name ? routineId : null;
  } catch {
    return null;
  }
}

/** SQLite's own verdict that the file is not (or no longer) a database. */
function isCorruptDatabaseError(error: unknown): boolean {
  const candidate = error as { code?: unknown; errcode?: unknown; message?: unknown } | null;
  if (candidate === null || typeof candidate !== "object") return false;
  if (candidate.errcode === 26 || candidate.errcode === 11) {
    return true;
  }
  return (
    typeof candidate.message === "string" &&
    /file is not a database|database disk image is malformed/iu.test(candidate.message)
  );
}

interface OpenEntry {
  botId: string;
  routineId?: string;
  harness: Harness;
  conversation: Conversation;
  idleTimer: ReturnType<typeof setTimeout> | null;
  pendingNotice?: string;
}

interface HarnessTarget {
  key: string;
  botId: string;
  routineId?: string;
}

interface SessionFileIdentity {
  dev: bigint;
  ino: bigint;
  size: bigint;
  mtimeNs: bigint;
}

interface SessionPreflight {
  result: SqlitePreflightResult;
  identity?: SessionFileIdentity;
}

function sameSessionFileIdentity(left: SessionFileIdentity, right: SessionFileIdentity): boolean {
  return (
    left.dev === right.dev &&
    left.ino === right.ino &&
    left.size === right.size &&
    left.mtimeNs === right.mtimeNs
  );
}

/**
 * Keep an existing database that is already at or above the configured cap
 * writable. Applying a lower `max_page_count` leaves its size unchanged but
 * makes the next growth write fail with SQLITE_FULL ("database or disk is
 * full"), so give it its current size plus bounded headroom until it can be
 * reclaimed or deleted.
 */
function resolveSqliteMaxPageCount(database: DatabaseSync, configured: number): number {
  const target = Math.max(1, Math.trunc(configured));
  const row = database.prepare("PRAGMA page_count").get() as { page_count?: unknown } | undefined;
  const pageCount =
    typeof row?.page_count === "number" && Number.isFinite(row.page_count)
      ? Math.trunc(row.page_count)
      : 0;
  if (pageCount <= 0 || pageCount < target) return target;
  const headroom = Math.max(
    SQLITE_OVER_LIMIT_MIN_HEADROOM_PAGES,
    Math.ceil(target / SQLITE_OVER_LIMIT_HEADROOM_DIVISOR),
  );
  return pageCount + headroom;
}

export async function createBotHarnessHost(
  opts: BotHarnessHostOptions,
): Promise<BotHarnessHost | BotHarnessHostUnavailable> {
  const botsDir = path.join(opts.profileDir, "bots");
  const lock = await acquireBotProfileLock(botsDir, opts.leaseHelperPath);
  if (!lock.ok) return { unavailable: lock.reason, pid: lock.pid };

  const ctx: Context = BACKGROUND_CONTEXT;
  const idleCloseMs = opts.idleCloseMs ?? DEFAULT_BOT_IDLE_CLOSE_MS;
  const sqliteMaxPageCount =
    opts.sqliteMaxPageCount !== undefined &&
    Number.isInteger(opts.sqliteMaxPageCount) &&
    opts.sqliteMaxPageCount > 0
      ? opts.sqliteMaxPageCount
      : BOT_SQLITE_MAX_PAGE_COUNT;
  const now = opts.now ?? Date.now;
  const open = new Map<string, OpenEntry>();
  /** Keep failed teardowns out of the reusable-entry path. */
  const closing = new Set<string>();
  const deleted = new Set<string>();
  const deletedRoutines = new Set<string>();
  /** Per-slot serialization of open/close/destroy. */
  const lifecycle = new Map<string, Promise<unknown>>();
  const activeCompactions = new Map<
    string,
    { controller: AbortController; promise: Promise<void> }
  >();
  const admittedOperations = new Set<Promise<unknown>>();
  const shutdownController = new AbortController();
  let shutDown = false;
  let shutdownPromise: Promise<void> | null = null;

  const mainTarget = (botId: string): HarnessTarget => ({ key: `main:${botId}`, botId });
  const routineTarget = (botId: string, routineId: string): HarnessTarget => ({
    key: `routine:${botId}\0${routineId}`,
    botId,
    routineId,
  });

  function assertTargetIds(target: HarnessTarget): void {
    assertBotId(target.botId);
    if (target.routineId !== undefined) assertRoutineId(target.routineId);
  }

  const botDir = (botId: string) => path.join(botsDir, botDirectoryName(botId));
  const routinesRootDir = (botId: string) => path.join(botDir(botId), BOT_ROUTINES_DIR);
  const routineDir = (botId: string, routineId: string) =>
    path.join(routinesRootDir(botId), routineDirectoryName(routineId));
  const targetDir = (target: HarnessTarget) =>
    target.routineId === undefined
      ? botDir(target.botId)
      : routineDir(target.botId, target.routineId);
  const targetSessionFile = (target: HarnessTarget) =>
    path.join(targetDir(target), BOT_SESSION_FILE);

  function isTargetDeleted(target: HarnessTarget): boolean {
    return deleted.has(target.botId) || deletedRoutines.has(target.key);
  }

  async function stopCompaction(key: string): Promise<void> {
    const running = activeCompactions.get(key);
    if (!running) return;
    running.controller.abort();
    await running.promise.catch(() => undefined);
  }

  function startIdleCompaction(target: HarnessTarget): void {
    if (shutDown || isTargetDeleted(target) || open.has(target.key) || !opts.idleCompaction) return;
    if (activeCompactions.has(target.key)) return;
    const compactionOptions = opts.idleCompaction === true ? {} : opts.idleCompaction;
    const controller = new AbortController();
    const promise = runSessionCompaction(targetSessionFile(target), {
      ...compactionOptions,
      signal: controller.signal,
    })
      .then(() => undefined)
      .catch((error: unknown) => {
        if (!controller.signal.aborted) {
          opts.onReport?.(target.botId, error);
        }
      })
      .finally(() => {
        if (activeCompactions.get(target.key)?.controller === controller) {
          activeCompactions.delete(target.key);
        }
      });
    activeCompactions.set(target.key, { controller, promise });
  }

  function admit<T>(action: () => Promise<T>): Promise<T> {
    if (shutDown) return Promise.reject(new BotHarnessHostClosedError());
    const operation = action();
    admittedOperations.add(operation);
    void operation.finally(() => admittedOperations.delete(operation)).catch(() => undefined);
    return operation;
  }

  function serialize<T>(key: string, action: () => Promise<T>): Promise<T> {
    const previous = lifecycle.get(key) ?? Promise.resolve();
    const next = previous.catch(() => undefined).then(action);
    const tail = next.catch(() => undefined);
    lifecycle.set(key, tail);
    void tail.then(() => {
      if (lifecycle.get(key) === tail) lifecycle.delete(key);
    });
    return next;
  }

  const preflightSignal = (signal?: AbortSignal): AbortSignal =>
    signal ? AbortSignal.any([shutdownController.signal, signal]) : shutdownController.signal;

  async function identifySessionFile(
    target: HarnessTarget,
  ): Promise<SessionFileIdentity | undefined> {
    try {
      const stat = await fs.stat(targetSessionFile(target), { bigint: true });
      return { dev: stat.dev, ino: stat.ino, size: stat.size, mtimeNs: stat.mtimeNs };
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") return undefined;
      throw error;
    }
  }

  async function preflightSessionFile(
    target: HarnessTarget,
  ): Promise<SessionPreflight | undefined> {
    const identity = await identifySessionFile(target);
    if (identity === undefined) return undefined;
    const result = await runSqlitePreflightCheck(targetSessionFile(target), {
      ...opts.sqlitePreflight,
      signal: preflightSignal(opts.sqlitePreflight?.signal),
    });
    return { result, identity };
  }

  async function openHarness(
    target: HarnessTarget,
  ): Promise<{ harness: Harness; conversation: Conversation }> {
    const file = targetSessionFile(target);
    // Configure an empty file before Pi enables WAL, which materializes the
    // SQLite header. Existing files preserve their format and schema.
    const database = new DatabaseSync(file);
    let effectiveMaxPageCount = sqliteMaxPageCount;
    try {
      database.exec("PRAGMA busy_timeout=5000");
      database.exec("PRAGMA trusted_schema = OFF");
      effectiveMaxPageCount = resolveSqliteMaxPageCount(database, sqliteMaxPageCount);
      database.exec(`PRAGMA max_page_count = ${effectiveMaxPageCount}`);
      initializeSqliteReclamation(database);
      reclaimSqlitePages(database);
    } finally {
      database.close();
    }
    const sqliteDb = await openNodeSqliteDatabase(file);
    let storage: SqliteStorage;
    try {
      await sqliteDb.exec("PRAGMA trusted_schema = OFF");
      await sqliteDb.exec(`PRAGMA max_page_count = ${effectiveMaxPageCount}`);
      storage = await SqliteStorage.open(sqliteDb);
    } catch (error) {
      await sqliteDb.close().catch(() => undefined);
      throw error;
    }
    let harness: Harness | undefined;
    try {
      const registry = opts.buildRegistry(target.botId, target.routineId);
      harness = await Harness.open(
        storage,
        {
          models: typeof opts.models === "function" ? opts.models(target.botId) : opts.models,
          identity: AIDEN_PI_CLIENT_IDENTITY,
          registry,
          settings: { ...BOT_HARNESS_SETTINGS, ...opts.settings },
          now,
          onReport: (report) => opts.onReport?.(target.botId, report.error),
        },
        ctx,
      );
      registry.attachHarness?.(harness);
      const conversation = await harness.root(ctx);
      return { harness, conversation };
    } catch (error) {
      if (harness !== undefined) await harness.close(ctx).catch(() => undefined);
      else await storage.close(ctx).catch(() => undefined);
      throw error;
    }
  }

  async function moveCorruptAside(target: HarnessTarget): Promise<string> {
    const stamp = `${now()}`;
    const moved = `${BOT_SESSION_FILE}.corrupt-${stamp}`;
    const file = targetSessionFile(target);
    const dir = targetDir(target);
    for (const suffix of ["", "-wal", "-shm"]) {
      await fs
        .rename(`${file}${suffix}`, path.join(dir, `${moved}${suffix}`))
        .catch((error: NodeJS.ErrnoException) => {
          if (error.code !== "ENOENT") throw error;
        });
    }
    return moved;
  }

  async function quarantineCorruptSession(target: HarnessTarget): Promise<string> {
    const moved = await moveCorruptAside(target);
    opts.onReport?.(
      target.botId,
      new Error(`The Bot's session database was corrupt and was moved aside to ${moved}.`),
    );
    return moved;
  }

  async function quarantineConfirmedCorrupt(
    target: HarnessTarget,
    preflight: SessionPreflight,
  ): Promise<string | undefined> {
    if (preflight.identity === undefined) return undefined;
    const current = await identifySessionFile(target);
    if (current === undefined || !sameSessionFileIdentity(current, preflight.identity)) {
      return undefined;
    }
    return quarantineCorruptSession(target);
  }

  function scheduleIdle(target: HarnessTarget, entry: OpenEntry): void {
    if (entry.idleTimer !== null) clearTimeout(entry.idleTimer);
    entry.idleTimer = setTimeout(() => {
      entry.idleTimer = null;
      void admit(() => closeIfIdle(target, entry)).catch(() => undefined);
    }, idleCloseMs);
    entry.idleTimer.unref?.();
  }

  async function closeIfIdle(target: HarnessTarget, entry: OpenEntry): Promise<void> {
    if (shutDown) return;
    if (open.get(target.key) !== entry) return;
    try {
      const inspection = await entry.harness.inspect(ctx);
      if (inspection.tasks.length > 0 || inspection.submissions.length > 0) {
        scheduleIdle(target, entry);
        return;
      }
    } catch {
      // A harness that cannot be inspected is closed below.
    }
    if (!shutDown) {
      let closedIdle = false;
      await serialize(target.key, async () => {
        if (open.get(target.key) === entry) {
          await closeEntry(target.key);
          closedIdle = true;
        }
      }).catch(() => undefined);
      if (closedIdle && !shutDown && !isTargetDeleted(target) && !open.has(target.key)) {
        startIdleCompaction(target);
      }
    }
  }

  async function ensureOpen(
    target: HarnessTarget,
    precomputedPreflight?: SessionPreflight,
  ): Promise<OpenEntry> {
    assertTargetIds(target);
    if (shutDown) throw new BotHarnessHostClosedError();
    if (isTargetDeleted(target)) throw new BotDeletedError(target.botId);
    return serialize(target.key, async () => {
      if (shutDown) throw new BotHarnessHostClosedError();
      if (isTargetDeleted(target)) throw new BotDeletedError(target.botId);
      const already = open.get(target.key);
      if (already !== undefined) {
        if (closing.has(target.key)) await closeEntry(target.key);
        else {
          scheduleIdle(target, already);
          return already;
        }
      }
      await stopCompaction(target.key);
      await fs.mkdir(targetDir(target), { recursive: true, mode: 0o700 });
      let opened: { harness: Harness; conversation: Conversation };
      let notice: string | undefined;
      let preflight =
        precomputedPreflight !== undefined
          ? precomputedPreflight
          : await preflightSessionFile(target);
      if (preflight !== undefined && !preflight.result.ok) {
        if (preflight.result.kind === "corrupt") {
          notice = await quarantineConfirmedCorrupt(target, preflight);
          if (notice === undefined) {
            // The file changed after the scan-time verdict (for example a
            // concurrent open already recovered it): re-check the current file.
            preflight = await preflightSessionFile(target);
            if (preflight !== undefined && !preflight.result.ok) {
              if (preflight.result.kind === "corrupt") {
                notice = await quarantineConfirmedCorrupt(target, preflight);
              } else {
                opts.onReport?.(target.botId, preflight.result.error);
              }
            }
          }
        } else {
          // Only a definite corruption verdict may quarantine. A timeout,
          // worker crash, or missing worker bundle falls back to opening in
          // process (which still recovers a corrupt file if opening fails).
          opts.onReport?.(target.botId, preflight.result.error);
        }
      }
      if (shutDown) throw new BotHarnessHostClosedError();
      try {
        opened = await openHarness(target);
      } catch (error) {
        if (!isCorruptDatabaseError(error) || notice !== undefined) throw error;
        notice = await quarantineCorruptSession(target);
        opened = await openHarness(target);
      }
      const entry: OpenEntry = {
        botId: target.botId,
        ...(target.routineId === undefined ? {} : { routineId: target.routineId }),
        ...opened,
        idleTimer: null,
        ...(notice === undefined ? {} : { pendingNotice: notice }),
      };
      open.set(target.key, entry);
      closing.delete(target.key);
      scheduleIdle(target, entry);
      // pi-durable 1.2 closes a Session for good when any Storage call fails;
      // drop it so the next open reopens and recovers from what was committed.
      void entry.harness.closed.then((end) => {
        if (end.kind !== "failed" || open.get(target.key) !== entry) return;
        open.delete(target.key);
        if (entry.idleTimer !== null) clearTimeout(entry.idleTimer);
        opts.onReport?.(target.botId, end.error);
      });
      return entry;
    });
  }

  async function closeEntry(key: string): Promise<void> {
    const entry = open.get(key);
    if (entry === undefined) {
      closing.delete(key);
      return;
    }
    closing.add(key);
    if (entry.idleTimer !== null) clearTimeout(entry.idleTimer);
    // pi-ai keeps per-session provider state (Anthropic thread state, strict
    // tool limits) keyed by the conversation's provider session ID; release it
    // with the harness, as a deleted chat does.
    const provider = await entry.harness
      .snapshot(ProviderDoc, entry.conversation.id, ctx)
      .catch(() => undefined);
    await entry.harness.close(ctx);
    if (provider !== undefined) cleanupSessionResources(provider.sessionId);
    if (open.get(key) === entry) open.delete(key);
    closing.delete(key);
  }

  async function abortAndCloseTarget(target: HarnessTarget): Promise<void> {
    const entry = open.get(target.key);
    if (entry !== undefined) {
      // Abort the live run (provider stream, tools) before closing, bounded
      // so a tool that ignores its signal cannot block deletion.
      const { context: abortCtx, cancel } = withCancel(ctx);
      const timer = setTimeout(
        () => cancel(new Error("abort timed out")),
        DESTROY_ABORT_TIMEOUT_MS,
      );
      try {
        await entry.conversation.abort(abortCtx, { background: true });
      } catch {
        // Closing below still stops scheduling.
      } finally {
        clearTimeout(timer);
      }
      await closeEntry(target.key).catch(() => undefined);
    }
    await stopCompaction(target.key);
  }

  async function suspendTargets(
    botId: string,
    targets: readonly HarnessTarget[],
    timeoutMs: number,
  ): Promise<"closed" | "timed_out" | "not_open"> {
    const closingAll = Promise.all(
      targets.map((target) =>
        serialize(target.key, async () => {
          if (!open.has(target.key)) return "not_open" as const;
          await closeEntry(target.key);
          return "closed" as const;
        }),
      ),
    ).then((outcomes) =>
      outcomes.includes("closed") ? ("closed" as const) : ("not_open" as const),
    );
    let timer: ReturnType<typeof setTimeout> | undefined;
    const timedOut = new Promise<"timed_out">((resolve) => {
      timer = setTimeout(() => resolve("timed_out"), timeoutMs);
    });
    try {
      const outcome = await Promise.race([closingAll, timedOut]);
      if (outcome === "timed_out") {
        opts.onReport?.(
          botId,
          new Error(`The Bot's session did not close within ${timeoutMs} ms; it keeps closing.`),
        );
        void closingAll.catch((error: unknown) => opts.onReport?.(botId, error));
      }
      return outcome;
    } finally {
      clearTimeout(timer);
    }
  }

  function openRoutineTargets(botId: string): HarnessTarget[] {
    const targets: HarnessTarget[] = [];
    for (const [key, entry] of open) {
      if (entry.botId === botId && entry.routineId !== undefined) {
        targets.push({ key, botId, routineId: entry.routineId });
      }
    }
    return targets;
  }

  async function listRoutineDirectories(botId: string): Promise<string[]> {
    let names: string[];
    try {
      names = await fs.readdir(routinesRootDir(botId));
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") return [];
      throw error;
    }
    const result: string[] = [];
    for (const name of names) {
      if (name.startsWith(".")) continue;
      const stat = await fs.lstat(path.join(routinesRootDir(botId), name)).catch(() => null);
      if (stat?.isDirectory()) result.push(name);
    }
    return result;
  }

  async function listBotDirectories(): Promise<string[]> {
    let names: string[];
    try {
      names = await fs.readdir(botsDir);
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") return [];
      throw error;
    }
    const result: string[] = [];
    for (const name of names) {
      if (name === BOT_PROFILE_LOCK_FILE || name === BOT_PROFILE_GUARD_FILE || name.startsWith("."))
        continue;
      const stat = await fs.lstat(path.join(botsDir, name)).catch(() => null);
      if (stat?.isDirectory()) result.push(name);
    }
    return result;
  }

  const host: BotHarnessHost = {
    open(botId) {
      return admit(async () => {
        const entry = await ensureOpen(mainTarget(botId));
        const notice = entry.pendingNotice;
        delete entry.pendingNotice;
        return {
          harness: entry.harness,
          conversation: entry.conversation,
          ...(notice === undefined ? {} : { recoveredCorruptFile: notice }),
        };
      });
    },

    openRoutine(botId, routineId) {
      return admit(async () => {
        const entry = await ensureOpen(routineTarget(botId, routineId));
        const notice = entry.pendingNotice;
        delete entry.pendingNotice;
        return {
          harness: entry.harness,
          conversation: entry.conversation,
          ...(notice === undefined ? {} : { recoveredCorruptFile: notice }),
        };
      });
    },

    touch(botId) {
      if (shutDown) throw new BotHarnessHostClosedError();
      const target = mainTarget(botId);
      const entry = open.get(target.key);
      if (entry !== undefined) scheduleIdle(target, entry);
    },

    touchRoutine(botId, routineId) {
      if (shutDown) throw new BotHarnessHostClosedError();
      const target = routineTarget(botId, routineId);
      const entry = open.get(target.key);
      if (entry !== undefined) scheduleIdle(target, entry);
    },

    inspect(botId) {
      return admit(async () => {
        const entry = await ensureOpen(mainTarget(botId));
        return entry.harness.inspect(ctx);
      });
    },

    inspectRoutine(botId, routineId) {
      return admit(async () => {
        const entry = await ensureOpen(routineTarget(botId, routineId));
        return entry.harness.inspect(ctx);
      });
    },

    hasRoutineSession(botId, routineId) {
      return admit(async () => {
        assertBotId(botId);
        assertRoutineId(routineId);
        const target = routineTarget(botId, routineId);
        if (isTargetDeleted(target)) return false;
        if (open.has(target.key)) return true;
        return (await identifySessionFile(target)) !== undefined;
      });
    },

    interruptedBots() {
      return admit(async () => {
        const result: BotInterruption[] = [];
        const candidates: HarnessTarget[] = [];
        for (const name of await listBotDirectories()) {
          const botId = botIdFromDirectoryName(name);
          if (botId === null || deleted.has(botId)) continue;
          const target = mainTarget(botId);
          try {
            await fs.stat(targetSessionFile(target));
            candidates.push(target);
          } catch (error) {
            if ((error as NodeJS.ErrnoException).code === "ENOENT") continue;
            opts.onReport?.(botId, error);
          }
        }
        const preflightConcurrency =
          opts.sqlitePreflight?.maxConcurrency ?? BOT_SQLITE_PREFLIGHT_CONCURRENCY;
        const preflightByKey = new Map<string, SessionPreflight | undefined>();
        const needsPreflight = candidates.filter((target) => !open.has(target.key));
        if (needsPreflight.length > 0) {
          const checks = await runWithBoundedConcurrency(
            needsPreflight,
            preflightConcurrency,
            async (target): Promise<readonly [string, SessionPreflight | undefined]> => {
              try {
                return [target.key, await preflightSessionFile(target)] as const;
              } catch (error) {
                return [
                  target.key,
                  {
                    result: {
                      ok: false,
                      kind: "error",
                      error: error instanceof Error ? error : new Error(String(error)),
                    },
                  },
                ] as const;
              }
            },
          );
          for (const [key, check] of checks) {
            preflightByKey.set(key, check);
          }
        }
        for (const target of candidates) {
          if (shutDown) break;
          if (isTargetDeleted(target)) continue;
          try {
            const entry = await ensureOpen(target, preflightByKey.get(target.key));
            const inspection = await entry.harness.inspect(ctx);
            const unfinished = inspection.submissions.find(
              (submission) => submission.type === "input",
            );
            if (unfinished !== undefined) {
              result.push({ botId: target.botId, submissionId: String(unfinished.id) });
            } else if (inspection.tasks.length === 0 && inspection.submissions.length === 0) {
              // Nothing to recover: do not keep this Bot's database open.
              await serialize(target.key, () => closeEntry(target.key));
            }
          } catch (error) {
            if (error instanceof BotHarnessHostClosedError) throw error;
            if (error instanceof BotDeletedError) continue;
            opts.onReport?.(target.botId, error);
          }
        }
        return result;
      });
    },

    interruptedRoutines(filterBotId) {
      return admit(async () => {
        if (filterBotId !== undefined) assertBotId(filterBotId);
        const result: BotRoutineInterruption[] = [];
        const botIds: string[] = [];
        if (filterBotId !== undefined) {
          if (!deleted.has(filterBotId)) botIds.push(filterBotId);
        } else {
          for (const name of await listBotDirectories()) {
            const botId = botIdFromDirectoryName(name);
            if (botId !== null && !deleted.has(botId)) botIds.push(botId);
          }
        }
        for (const botId of botIds) {
          if (shutDown) break;
          for (const name of await listRoutineDirectories(botId)) {
            if (shutDown) break;
            const routineId = routineIdFromDirectoryName(name);
            if (routineId === null) continue;
            const target = routineTarget(botId, routineId);
            if (isTargetDeleted(target)) continue;
            try {
              await fs.stat(targetSessionFile(target));
            } catch (error) {
              if ((error as NodeJS.ErrnoException).code === "ENOENT") continue;
              opts.onReport?.(botId, error);
              continue;
            }
            try {
              const entry = await ensureOpen(target);
              const inspection = await entry.harness.inspect(ctx);
              const unfinished = inspection.submissions.find(
                (submission) => submission.type === "input",
              );
              if (unfinished !== undefined) {
                result.push({ botId, routineId, submissionId: String(unfinished.id) });
              } else if (inspection.tasks.length === 0 && inspection.submissions.length === 0) {
                await serialize(target.key, () => closeEntry(target.key));
              }
            } catch (error) {
              if (error instanceof BotHarnessHostClosedError) throw error;
              if (error instanceof BotDeletedError) continue;
              opts.onReport?.(botId, error);
            }
          }
        }
        return result;
      });
    },

    close(botId) {
      const target = mainTarget(botId);
      return admit(() => serialize(target.key, () => closeEntry(target.key)));
    },

    closeRoutine(botId, routineId) {
      const target = routineTarget(botId, routineId);
      return admit(() => serialize(target.key, () => closeEntry(target.key)));
    },

    suspend(botId, timeoutMs = DEFAULT_BOT_SUSPEND_TIMEOUT_MS) {
      return admit(async () => {
        assertBotId(botId);
        const targets = [mainTarget(botId), ...openRoutineTargets(botId)];
        return suspendTargets(botId, targets, timeoutMs);
      });
    },

    suspendRoutine(botId, routineId, timeoutMs = DEFAULT_BOT_SUSPEND_TIMEOUT_MS) {
      return admit(async () => {
        assertBotId(botId);
        assertRoutineId(routineId);
        return suspendTargets(botId, [routineTarget(botId, routineId)], timeoutMs);
      });
    },

    destroy(botId) {
      return admit(async () => {
        assertBotId(botId);
        deleted.add(botId);
        const main = mainTarget(botId);
        const routines = openRoutineTargets(botId);
        await Promise.all(
          routines.map((target) => serialize(target.key, () => abortAndCloseTarget(target))),
        );
        await serialize(main.key, async () => {
          await abortAndCloseTarget(main);
          for (const key of [...activeCompactions.keys()]) {
            if (key.startsWith(`routine:${botId}\0`)) await stopCompaction(key);
          }
          await fs.rm(botDir(botId), { recursive: true, force: true });
        });
      });
    },

    destroyRoutine(botId, routineId) {
      return admit(async () => {
        assertBotId(botId);
        assertRoutineId(routineId);
        const target = routineTarget(botId, routineId);
        deletedRoutines.add(target.key);
        await serialize(target.key, async () => {
          await abortAndCloseTarget(target);
          await fs.rm(routineDir(botId, routineId), { recursive: true, force: true });
        });
      });
    },

    sweepOrphans(knownBotIds) {
      return admit(async () => {
        const removed: string[] = [];
        for (const name of await listBotDirectories()) {
          const botId = botIdFromDirectoryName(name);
          if (botId !== null && knownBotIds.has(botId)) continue;
          if (botId !== null) {
            const main = mainTarget(botId);
            for (const target of openRoutineTargets(botId)) {
              await serialize(target.key, () => closeEntry(target.key)).catch(() => undefined);
              await stopCompaction(target.key);
            }
            await serialize(main.key, () => closeEntry(main.key)).catch(() => undefined);
            await stopCompaction(main.key);
          }
          await fs.rm(path.join(botsDir, name), { recursive: true, force: true });
          removed.push(name);
        }
        return removed;
      });
    },

    isOpen(botId) {
      return open.has(mainTarget(botId).key);
    },

    isRoutineOpen(botId, routineId) {
      return open.has(routineTarget(botId, routineId).key);
    },

    openRoutineIds(botId) {
      return openRoutineTargets(botId).map((target) => target.routineId!);
    },

    async shutdown() {
      if (shutdownPromise === null) {
        shutDown = true;
        shutdownController.abort();
        shutdownPromise = (async () => {
          await Promise.allSettled([...admittedOperations]);
          const closes = await Promise.allSettled(
            [...open.keys()].map((key) => serialize(key, () => closeEntry(key))),
          );
          const failed = closes.find(
            (result): result is PromiseRejectedResult => result.status === "rejected",
          );
          if (failed) throw failed.reason;
          await Promise.all([...lifecycle.values()]);
          for (const running of activeCompactions.values()) {
            running.controller.abort();
          }
          await Promise.allSettled([...activeCompactions.values()].map((entry) => entry.promise));
          await lock.release();
        })();
      }
      return shutdownPromise;
    },
  };
  return host;
}
