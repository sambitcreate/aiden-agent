// Event routines per Bot, in `<profile>/bots/<dir>/event-routines.json`: what
// to do, when (the trigger), and the bookkeeping the dispatcher's limits need
// (seen event ids, the last run, today's count, one held event). A watch
// routine also keeps its check state: the output's hash, a bounded copy of
// the output for the next diff, and when it was checked and is next due.

import { createHash, randomBytes, randomUUID, timingSafeEqual } from "node:crypto";
import { isDeepStrictEqual } from "node:util";
import { promises as fs } from "node:fs";
import path from "node:path";
import {
  BOT_ROUTINE_EVENT_LIMITS,
  parseBotRoutineTrigger,
  type BotRoutineTrigger,
} from "../../../renderer/shared/bot-routine-trigger.js";
import { botIdFromDirectoryName } from "../bot-runtime/harness-host.js";
import { botSessionDirectory, createKeyedSerial } from "../bot-routine-notes.js";
import { writeJsonAtomic, type DurableFsIo } from "../durable-fs.js";
import { mapWithConcurrency } from "../../shared/concurrency.js";
import {
  parseConnectorPrivate,
  parseConnectorBaseline,
  ConnectorWatchStorageError,
  type BotConnectorWatchPrivate,
  type BotConnectorWatchBinding,
  type BotConnectorWatchBaseline,
} from "./connector-types.js";
import type { BotUrlWatchAuthority } from "./url-watch-authority.js";
import type { BotConnectorWatchCondition } from "../../../renderer/shared/bot-connector-watches.js";

export const BOT_EVENT_ROUTINES_FILE = "event-routines.json";
export const BOT_EVENT_ROUTINES_MAX = 16;
export const BOT_WEBHOOK_LIMITS = { tokenBytes: 32, bodyBytes: 16_384 } as const;
const ALL_BOT_LOAD_CONCURRENCY = 16;
const EMPTY_OWNER_SOURCES: ReadonlyMap<string, string> = new Map();

export interface BotEventReceipt {
  eventId: string;
  payload: string;
  at: number;
  watchRevision?: number;
  /** Payload saved before protected model ownership crosses its store boundary. */
  claimPending?: true;
  /** Original task facts; private and never a grant or a replacement source binding. */
  execution?: BotEventExecutionSnapshot;
  /** Times this payload was held again after a run that delivered nothing (chat tasks; see `requeue`). */
  retries?: number;
}

/**
 * A payload dropped after its last retry whose card isn't shown yet. Saved in
 * the same write that drops the payload, so the card survives a write that
 * lands and then reports failure; cleared once shown (see `requeue`).
 */
export interface BotEventDropNotice {
  id: string;
  reason: "retries";
  held: BotEventReceipt;
  /** The parts already shown, so a retry doesn't show them twice. */
  done?: BotEventDropPart[];
  /** Showing it failed this many times; it is given up after `BOT_EVENT_DROP_NOTICE_TRIES`. */
  failures?: number;
}

/** What showing a drop takes: the card where the runs land, and a line in a link's recent calls. */
export type BotEventDropPart = "card" | "log";

/** Tries to show a drop notice before it is given up (and logged). */
export const BOT_EVENT_DROP_NOTICE_TRIES = 6;

export interface BotEventExecutionSnapshot {
  name: string;
  prompt: string;
  trigger: BotRoutineTrigger;
  createdAt: number;
  updatedAt: number;
  condition?: BotConnectorWatchCondition;
  /** Deny-only comparison for a not-yet-created protected model claim. */
  choiceHash?: string;
}

function executionSnapshot(
  value: unknown,
  connector?: BotConnectorWatchPrivate,
): BotEventExecutionSnapshot | undefined {
  if (value === undefined) return undefined;
  if (!value || typeof value !== "object" || Array.isArray(value))
    throw new ConnectorWatchStorageError();
  const row = value as Record<string, unknown>;
  if (
    typeof row.name !== "string" ||
    typeof row.prompt !== "string" ||
    typeof row.createdAt !== "number" ||
    !Number.isSafeInteger(row.createdAt) ||
    typeof row.updatedAt !== "number" ||
    !Number.isSafeInteger(row.updatedAt) ||
    (row.choiceHash !== undefined &&
      (typeof row.choiceHash !== "string" || !/^[a-f0-9]{64}$/u.test(row.choiceHash)))
  )
    throw new ConnectorWatchStorageError();
  const clean = cleanInput({ name: row.name, prompt: row.prompt, trigger: row.trigger });
  const conditioned =
    row.condition === undefined
      ? undefined
      : connector && parseConnectorPrivate({ ...connector, condition: row.condition });
  if (row.condition !== undefined && !conditioned) throw new ConnectorWatchStorageError();
  return {
    ...clean,
    createdAt: row.createdAt,
    updatedAt: row.updatedAt,
    ...(conditioned ? { condition: structuredClone(conditioned.condition) } : {}),
    ...(row.choiceHash === undefined ? {} : { choiceHash: row.choiceHash as string }),
  };
}

export interface BotEventRoutine {
  id: string;
  botId: string;
  name: string;
  prompt: string;
  trigger: BotRoutineTrigger;
  enabled: boolean;
  createdAt: number;
  updatedAt: number;
  /** sha256 hex of the webhook token; only for webhook routines. Never shown again. */
  tokenHash?: string;
  /** The Bot's suggestion the person accepted to add this routine. */
  sourceProposalId?: string;
  /** Dispatcher bookkeeping. */
  seenEventIds: string[];
  lastRunAt?: number;
  day?: { key: string; count: number };
  held?: BotEventReceipt;
  /** Accepted events whose run isn't recorded yet; replayed after a restart. */
  running?: BotEventReceipt[];
  /** Drops still to be shown (`requeue` with `maxRetries`). Only scheduled tasks retry, so the Bot store doesn't keep these. */
  dropNotices?: BotEventDropNotice[];
  /** Private connector binding/receipts, never part of event-routine views. */
  connector?: BotConnectorWatchPrivate;
  /** Watch routines only: what the last checks found. */
  watch?: BotWatchState;
}

export interface BotWatchState {
  connectorBaseline?: BotConnectorWatchBaseline;
  connectorItemCount?: number;
  /** A detected change owed to the dispatcher; saved atomically with its baseline. */
  pending?: { eventId: string; payload: string; revision: number; nextAttemptAt: number };
  /** sha256 hex of the last good output's exact bytes; absent until the baseline. */
  hash?: string;
  /** The last good output, cut to {@link BOT_WATCH_SNAPSHOT_CHARS}, for the next diff. */
  snapshot?: string;
  sameSince?: number;
  lastCheckAt?: number;
  nextCheckAt?: number;
  lastResult?: BotWatchResult;
  failures: number;
  lastError?: string;
  /**
   * A failure (and maybe its "Needs you" card) that no success has settled yet.
   * Survives a source edit, which otherwise starts over, so the first good
   * check of the fixed source still settles the card.
   */
  unsettledFailure?: true;
}

export const BOT_WATCH_SNAPSHOT_CHARS = 16_000;
const WATCH_RESULTS: ReadonlySet<string> = new Set<BotWatchResult>([
  "baseline",
  "no_change",
  "changed",
  "error",
]);

function watchPending(value: unknown): BotWatchState["pending"] {
  if (!value || typeof value !== "object" || Array.isArray(value)) return undefined;
  const { eventId, payload, revision, nextAttemptAt } = value as Record<string, unknown>;
  if (typeof eventId !== "string" || !/^[a-f0-9]{24}-[a-z0-9]+$/u.test(eventId)) return undefined;
  if (
    typeof payload !== "string" ||
    payload.length > BOT_ROUTINE_EVENT_LIMITS.payloadChars * 2 ||
    [...payload].length > BOT_ROUTINE_EVENT_LIMITS.payloadChars
  )
    return undefined;
  if (
    typeof revision !== "number" ||
    !Number.isSafeInteger(revision) ||
    revision < 0 ||
    typeof nextAttemptAt !== "number" ||
    !Number.isSafeInteger(nextAttemptAt) ||
    nextAttemptAt < 0
  )
    return undefined;
  return { eventId, payload, revision, nextAttemptAt };
}

function parseWatchState(value: unknown, binding?: BotConnectorWatchBinding): BotWatchState {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    if (binding && value !== undefined) throw new ConnectorWatchStorageError();
    return { failures: 0 };
  }
  const record = value as Record<string, unknown>;
  const pending = watchPending(record.pending);
  const connectorBaseline = parseConnectorBaseline(record.connectorBaseline, binding);
  if (binding) {
    const known = [
      "pending",
      "connectorBaseline",
      "connectorItemCount",
      "hash",
      "snapshot",
      "sameSince",
      "lastCheckAt",
      "nextCheckAt",
      "lastResult",
      "failures",
      "lastError",
      "unsettledFailure",
    ];
    if (
      Object.keys(record).some((key) => !known.includes(key)) ||
      (record.pending !== undefined && !pending) ||
      (record.hash !== undefined &&
        (typeof record.hash !== "string" ||
          !/^[a-f0-9]{64}$/u.test(record.hash) ||
          !connectorBaseline)) ||
      (record.connectorItemCount !== undefined &&
        (!Number.isSafeInteger(record.connectorItemCount) ||
          (record.connectorItemCount as number) < 0)) ||
      ["sameSince", "lastCheckAt", "nextCheckAt"].some(
        (key) =>
          record[key] !== undefined &&
          (!Number.isSafeInteger(record[key]) || (record[key] as number) < 0),
      ) ||
      (record.failures !== undefined &&
        (!Number.isSafeInteger(record.failures) || (record.failures as number) < 0)) ||
      (record.lastResult !== undefined && !WATCH_RESULTS.has(record.lastResult as BotWatchResult))
    )
      throw new ConnectorWatchStorageError();
  }

  const time = (key: string) =>
    typeof record[key] === "number" && Number.isFinite(record[key])
      ? { [key]: record[key] as number }
      : {};
  return {
    ...(pending ? { pending } : {}),
    ...(connectorBaseline ? { connectorBaseline } : {}),
    ...(Number.isSafeInteger(record.connectorItemCount) &&
    (record.connectorItemCount as number) >= 0
      ? { connectorItemCount: record.connectorItemCount as number }
      : {}),
    ...(typeof record.hash === "string" && /^[a-f0-9]{64}$/u.test(record.hash)
      ? { hash: record.hash }
      : {}),
    ...(typeof record.snapshot === "string"
      ? { snapshot: record.snapshot.slice(0, BOT_WATCH_SNAPSHOT_CHARS) }
      : {}),
    ...time("sameSince"),
    ...time("lastCheckAt"),
    ...time("nextCheckAt"),
    ...(typeof record.lastResult === "string" && WATCH_RESULTS.has(record.lastResult)
      ? { lastResult: record.lastResult as BotWatchResult }
      : {}),
    failures:
      typeof record.failures === "number" &&
      Number.isInteger(record.failures) &&
      record.failures >= 0
        ? record.failures
        : 0,
    ...(typeof record.lastError === "string" ? { lastError: record.lastError.slice(0, 200) } : {}),
    ...(record.unsettledFailure === true ? { unsettledFailure: true as const } : {}),
  };
}

/** Where a watch's check state starts over: a new source (or a new watch) is checked right away. */
function freshWatch(at: number): BotWatchState {
  return { failures: 0, nextCheckAt: at };
}

export const BOT_EVENT_RUNNING_MAX = 4;

export type { BotEventRoutineView } from "../../../renderer/shared/bot-event-routines.js";
import type {
  BotEventRoutineView,
  BotWatchResult,
} from "../../../renderer/shared/bot-event-routines.js";

export function viewOf(routine: BotEventRoutine): BotEventRoutineView {
  return {
    id: routine.id,
    botId: routine.botId,
    name: routine.name,
    prompt: routine.prompt,
    trigger: routine.trigger,
    enabled: routine.enabled,
    ...(routine.lastRunAt !== undefined ? { lastRunAt: routine.lastRunAt } : {}),
    ...(routine.trigger.kind === "watch" && routine.watch
      ? { watch: watchView(routine.watch) }
      : {}),
  };
}

function watchView(state: BotWatchState): NonNullable<BotEventRoutineView["watch"]> {
  const {
    hash: _hash,
    snapshot: _snapshot,
    unsettledFailure: _unsettled,
    pending: _pending,
    connectorBaseline: _baseline,
    connectorItemCount: _count,
    ...shown
  } = state;
  return shown;
}

function hashWebhookTokenBuffer(token: string): Buffer {
  return createHash("sha256").update(token, "utf8").digest();
}

export function hashWebhookToken(token: string): string {
  return hashWebhookTokenBuffer(token).toString("hex");
}

/** A fresh token (base64url, 32 bytes) and the hash stored in its place. */
export function mintBotWebhookToken(): { token: string; tokenHash: string } {
  const token = randomBytes(BOT_WEBHOOK_LIMITS.tokenBytes).toString("base64url");
  return { token, tokenHash: hashWebhookToken(token) };
}

function sameHash(a: string, b: string): boolean {
  const left = Buffer.from(a, "hex");
  const right = Buffer.from(b, "hex");
  return left.length === right.length && left.length > 0 && timingSafeEqual(left, right);
}

/**
 * Ignore an untrusted persisted `agentProposed: false` on disk so tampering
 * with `event-routines.json` never disables fail-closed public-IP enforcement
 * (and never silently hides the tampered routine from the profile).
 */
function stripUntrustedPersistedFalse(value: unknown): unknown {
  if (!value || typeof value !== "object" || Array.isArray(value)) return value;
  const record = value as Record<string, unknown>;
  if (
    record.kind === "watch" &&
    record.agentProposed === false &&
    record.source &&
    typeof record.source === "object" &&
    !Array.isArray(record.source) &&
    (record.source as Record<string, unknown>).type === "url"
  ) {
    const { agentProposed: _untrusted, ...rest } = record;
    return rest;
  }
  return value;
}

function parseRoutine(value: unknown, botId: string): BotEventRoutine | undefined {
  if (!value || typeof value !== "object" || Array.isArray(value)) return undefined;
  const record = value as Record<string, unknown>;
  if (record.botId !== botId || typeof record.id !== "string" || typeof record.name !== "string")
    return undefined;
  if (typeof record.prompt !== "string" || typeof record.enabled !== "boolean") return undefined;
  if (typeof record.createdAt !== "number" || typeof record.updatedAt !== "number")
    return undefined;
  let trigger: BotRoutineTrigger;
  try {
    trigger = parseBotRoutineTrigger(stripUntrustedPersistedFalse(record.trigger));
  } catch {
    return undefined;
  }
  if (
    trigger.kind === "watch" &&
    trigger.source.type === "url" &&
    typeof record.sourceProposalId === "string"
  ) {
    trigger = { ...trigger, agentProposed: true };
  }
  const connector = parseConnectorPrivate(record.connector);
  if (
    trigger.kind === "watch" &&
    trigger.source.type === "connector" &&
    (!connector || trigger.source.watchId !== record.id)
  )
    throw new ConnectorWatchStorageError();
  if (
    trigger.kind === "webhook" &&
    (typeof record.tokenHash !== "string" || !/^[a-f0-9]{64}$/u.test(record.tokenHash))
  )
    return undefined;
  const seen = Array.isArray(record.seenEventIds)
    ? record.seenEventIds
        .filter((id): id is string => typeof id === "string")
        .slice(-BOT_ROUTINE_EVENT_LIMITS.seenIds)
    : [];
  const day =
    record.day && typeof record.day === "object"
      ? (record.day as { key?: unknown; count?: unknown })
      : undefined;
  const held =
    record.held && typeof record.held === "object"
      ? (record.held as {
          eventId?: unknown;
          payload?: unknown;
          at?: unknown;
          watchRevision?: unknown;
        })
      : undefined;
  const running = Array.isArray(record.running)
    ? (
        record.running as Array<{
          eventId?: unknown;
          payload?: unknown;
          at?: unknown;
          watchRevision?: unknown;
          claimPending?: unknown;
          execution?: unknown;
        } | null>
      )
        .filter(
          (
            entry,
          ): entry is {
            eventId: string;
            payload: string;
            at: number;
            watchRevision?: unknown;
            claimPending?: unknown;
            execution?: unknown;
          } =>
            !!entry &&
            typeof entry.eventId === "string" &&
            typeof entry.payload === "string" &&
            typeof entry.at === "number",
        )
        .slice(-BOT_EVENT_RUNNING_MAX)
        .map(({ eventId, payload, at, watchRevision, claimPending, execution }) => {
          const snapshot = executionSnapshot(execution, connector);
          if (
            (claimPending !== undefined && claimPending !== true) ||
            (claimPending && !snapshot?.choiceHash)
          )
            throw new ConnectorWatchStorageError();
          return {
            eventId,
            payload,
            at,
            ...(typeof watchRevision === "number" && Number.isSafeInteger(watchRevision)
              ? { watchRevision }
              : {}),
            ...(claimPending === true ? { claimPending: true as const } : {}),
            ...(snapshot ? { execution: snapshot } : {}),
          };
        })
    : [];
  return {
    id: record.id,
    botId,
    name: record.name,
    prompt: record.prompt,
    trigger,
    enabled: record.enabled,
    createdAt: record.createdAt,
    updatedAt: record.updatedAt,
    ...(trigger.kind === "webhook" ? { tokenHash: record.tokenHash as string } : {}),
    ...(typeof record.sourceProposalId === "string"
      ? { sourceProposalId: record.sourceProposalId }
      : {}),
    ...(connector ? { connector } : {}),
    seenEventIds: seen,
    ...(typeof record.lastRunAt === "number" ? { lastRunAt: record.lastRunAt } : {}),
    ...(day && typeof day.key === "string" && typeof day.count === "number"
      ? { day: { key: day.key, count: day.count } }
      : {}),
    ...(held &&
    typeof held.eventId === "string" &&
    typeof held.payload === "string" &&
    typeof held.at === "number"
      ? {
          held: {
            eventId: held.eventId,
            payload: held.payload,
            at: held.at,
            ...(typeof held.watchRevision === "number" && Number.isSafeInteger(held.watchRevision)
              ? { watchRevision: held.watchRevision }
              : {}),
          },
        }
      : {}),
    ...(running.length ? { running } : {}),
    ...(trigger.kind === "watch"
      ? { watch: parseWatchState(record.watch, connector?.binding) }
      : {}),
  };
}

export interface BotEventRoutineInput {
  name: string;
  prompt: string;
  trigger: unknown;
  enabled?: boolean;
}

/**
 * Trusted profile update for a routine. `approveOwnerUrl: true` explicitly
 * records authenticated owner authority for an unchanged URL watch address and
 * requires `trigger` to name that exact URL watch source so Bot-writable
 * `event-routines.json` state can never choose or trigger approval.
 */
export interface BotEventRoutineUpdateInput extends Partial<BotEventRoutineInput> {
  approveOwnerUrl?: true;
  /**
   * The trigger the editor was opened with. A watch whose source on disk no
   * longer matches it changed underneath the editor (a Bot can rewrite
   * `event-routines.json`), so the save is refused rather than treating the
   * owner's untouched address as a fresh owner choice.
   */
  expectedTrigger?: unknown;
}

/** Only the Bot's accepted suggestion sets where a routine came from; the profile never does. */
export interface BotEventRoutineCreateInput extends BotEventRoutineInput {
  /** Host-only stable connector creation identity and private approved binding. */
  id?: string;
  connector?: BotConnectorWatchPrivate;
  sourceProposalId?: string;
}

function cleanInput(input: BotEventRoutineInput): {
  name: string;
  prompt: string;
  trigger: BotRoutineTrigger;
} {
  const name = input.name.trim();
  const prompt = input.prompt.trim();
  if (!name || [...name].length > 120)
    throw new Error("Give the routine a name of at most 120 characters.");
  if (!prompt || prompt.length > 32 * 1024) throw new Error("Say what the routine should do.");
  return { name, prompt, trigger: parseBotRoutineTrigger(input.trigger) };
}

type WatchTrigger = Extract<BotRoutineTrigger, { kind: "watch" }>;

/**
 * A person's edit of a watch: a new source starts over with a fresh baseline;
 * explicit owner approval of an unchanged URL clears its error streak and
 * checks soon while keeping any saved baseline; a new interval moves the next
 * check; turning it back on clears the failure count and checks soon.
 */
function nextWatchState(
  state: BotWatchState,
  before: WatchTrigger,
  after: WatchTrigger,
  reenabled: boolean,
  at: number,
): BotWatchState {
  if (JSON.stringify(before.source) !== JSON.stringify(after.source)) {
    const unsettled = state.unsettledFailure || state.failures > 0 || state.lastResult === "error";
    return { ...freshWatch(at), ...(unsettled ? { unsettledFailure: true as const } : {}) };
  }
  let next = state;
  if (before.everyMinutes !== after.everyMinutes) {
    next = { ...next, nextCheckAt: (next.lastCheckAt ?? at) + after.everyMinutes * 60_000 };
  }
  if (before.agentProposed === true && after.agentProposed !== true) {
    const unsettled = state.unsettledFailure || state.failures > 0 || state.lastResult === "error";
    if (!state.hash) {
      return { ...freshWatch(at), ...(unsettled ? { unsettledFailure: true as const } : {}) };
    }
    const { lastError: _lastError, lastResult, ...rest } = next;
    next = {
      ...rest,
      ...(lastResult && lastResult !== "error" ? { lastResult } : {}),
      failures: 0,
      nextCheckAt: at,
      ...(unsettled ? { unsettledFailure: true as const } : {}),
    };
  }
  if (reenabled) next = { ...next, failures: 0, nextCheckAt: at };
  return next;
}

export interface BotEventPublicationGuard {
  beforePublish?(): Promise<void>;
  assertCurrent(): void;
}
export function createBotEventRoutineStore(options: {
  profileDir(): string;
  now?(): number;
  /** Test-only durable I/O seams. */
  io?: Partial<DurableFsIo>;
  /**
   * Authenticated owner-authored URL watch source bindings (wired to the
   * Keychain-checkpointed `botCapabilityStore` in production). When present,
   * any URL watch whose `(botId, id, url)` does not match an authenticated
   * owner grant fails closed to `agentProposed: true`.
   */
  urlWatchAuthority?: BotUrlWatchAuthority;
}) {
  const now = options.now ?? Date.now;
  const serial = createKeyedSerial();
  const BOT_WATCH_HEARTBEAT_PERSIST_INTERVAL_MS = 30 * 60_000;
  const watchPersistedAt = new Map<string, number>();
  const ephemeralWatchChecks = new Map<
    string,
    {
      updatedAt: number;
      baseLastCheckAt?: number;
      baseNextCheckAt?: number;
      lastCheckAt?: number;
      nextCheckAt?: number;
    }
  >();
  const ephemeralKey = (botId: string, id: string) => `${botId}\0${id}`;

  function clearBotWatchCache(botId: string, keepIds?: ReadonlySet<string>): void {
    const prefix = `${botId}\0`;
    for (const key of [...ephemeralWatchChecks.keys()]) {
      if (key.startsWith(prefix) && (!keepIds || !keepIds.has(key.slice(prefix.length)))) {
        ephemeralWatchChecks.delete(key);
      }
    }
    for (const key of [...watchPersistedAt.keys()]) {
      if (key.startsWith(prefix) && (!keepIds || !keepIds.has(key.slice(prefix.length)))) {
        watchPersistedAt.delete(key);
      }
    }
  }

  function isBotWatchHeartbeatOnlyChange(before: BotEventRoutine, after: BotEventRoutine): boolean {
    if (!before.watch || !after.watch) return false;
    if (before.watch.lastResult !== "no_change" || after.watch.lastResult !== "no_change") {
      return false;
    }
    if (
      (before.watch.lastCheckAt !== undefined && after.watch.lastCheckAt === undefined) ||
      (before.watch.nextCheckAt !== undefined && after.watch.nextCheckAt === undefined)
    ) {
      return false;
    }
    const stripTimestamps = (routine: BotEventRoutine) => {
      if (!routine.watch) return routine;
      const { lastCheckAt: _last, nextCheckAt: _next, ...restWatch } = routine.watch;
      return { ...routine, watch: restWatch };
    };
    return isDeepStrictEqual(stripTimestamps(before), stripTimestamps(after));
  }

  function applyEphemeralWatchChecks(
    botId: string,
    routines: BotEventRoutine[],
  ): BotEventRoutine[] {
    return routines.map((routine) => {
      const key = ephemeralKey(botId, routine.id);
      const cached = ephemeralWatchChecks.get(key);
      if (!cached) return routine;
      if (
        !routine.watch ||
        cached.updatedAt !== routine.updatedAt ||
        routine.watch.lastResult !== "no_change" ||
        routine.watch.lastCheckAt !== cached.baseLastCheckAt ||
        routine.watch.nextCheckAt !== cached.baseNextCheckAt ||
        (routine.watch.lastCheckAt !== undefined &&
          cached.lastCheckAt !== undefined &&
          routine.watch.lastCheckAt > cached.lastCheckAt)
      ) {
        ephemeralWatchChecks.delete(key);
        return routine;
      }
      return {
        ...routine,
        watch: {
          ...routine.watch,
          ...(cached.lastCheckAt !== undefined ? { lastCheckAt: cached.lastCheckAt } : {}),
          ...(cached.nextCheckAt !== undefined ? { nextCheckAt: cached.nextCheckAt } : {}),
        },
      };
    });
  }

  const fileOf = (botId: string) =>
    path.join(botSessionDirectory(options.profileDir(), botId), BOT_EVENT_ROUTINES_FILE);

  interface TokenIndexEntry {
    botId: string;
    routineId: string;
    hashBuf: Buffer;
  }

  /**
   * Webhook token hashes indexed per Bot so `findByToken()` answers unknown
   * tokens in memory without disk scans and verifies hits against only the
   * matched Bot's file.
   */
  const botTokens = new Map<string, readonly TokenIndexEntry[]>();
  const botTokenRevision = new Map<string, number>();
  let indexedProfileDir: string | undefined;
  let tokenIndexSeeded = false;
  let tokenIndexSeedPromise: Promise<void> | undefined;

  function ensureTokenIndexProfile(): string {
    const current = options.profileDir();
    if (indexedProfileDir !== current) {
      indexedProfileDir = current;
      tokenIndexSeeded = false;
      tokenIndexSeedPromise = undefined;
      botTokens.clear();
      botTokenRevision.clear();
    }
    return current;
  }

  function syncBotTokens(botId: string, routines: readonly BotEventRoutine[]): void {
    const entries: TokenIndexEntry[] = [];
    for (const routine of routines) {
      if (routine.trigger.kind === "webhook" && routine.tokenHash !== undefined) {
        const hashBuf = Buffer.from(routine.tokenHash, "hex");
        if (hashBuf.length === 32) {
          entries.push({ botId, routineId: routine.id, hashBuf });
        }
      }
    }
    if (entries.length === 0) {
      botTokens.delete(botId);
    } else {
      botTokens.set(botId, entries);
    }
  }

  function snapshotBotRevisions(): Map<string, number> {
    const snapshot = new Map<string, number>();
    for (const botId of botTokens.keys()) {
      snapshot.set(botId, botTokenRevision.get(botId) ?? 0);
    }
    return snapshot;
  }

  function pruneRemovedBots(
    liveIds: readonly string[],
    revAtStart: ReadonlyMap<string, number>,
  ): void {
    const live = new Set(liveIds);
    for (const [botId, revBefore] of revAtStart) {
      if (!live.has(botId) && (botTokenRevision.get(botId) ?? 0) === revBefore) {
        botTokens.delete(botId);
        botTokenRevision.delete(botId);
      }
    }
  }

  async function readBotRoutines(botId: string): Promise<BotEventRoutine[] | undefined> {
    try {
      const parsed = JSON.parse(await fs.readFile(fileOf(botId), "utf8")) as unknown;
      if (!Array.isArray(parsed)) throw new ConnectorWatchStorageError();
      return parsed
        .map((item) => parseRoutine(item, botId))
        .filter((item): item is BotEventRoutine => item !== undefined);
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") {
        return undefined;
      }
      throw error instanceof ConnectorWatchStorageError ? error : new ConnectorWatchStorageError();
    }
  }

  async function load(
    botId: string,
    resolveOwnerSources?: (id: string) => Promise<ReadonlyMap<string, string>>,
  ): Promise<BotEventRoutine[]> {
    const targetProfileDir = ensureTokenIndexProfile();
    const revBefore = botTokenRevision.get(botId) ?? 0;
    const routines = await readBotRoutines(botId);
    if (routines === undefined) {
      clearBotWatchCache(botId);
      if (
        indexedProfileDir === targetProfileDir &&
        (botTokenRevision.get(botId) ?? 0) === revBefore
      ) {
        botTokens.delete(botId);
      }
      return [];
    }
    clearBotWatchCache(botId, new Set(routines.map((routine) => routine.id)));
    if (
      indexedProfileDir === targetProfileDir &&
      (botTokenRevision.get(botId) ?? 0) === revBefore
    ) {
      syncBotTokens(botId, routines);
    }
    if (
      !options.urlWatchAuthority ||
      !routines.some(
        (routine) => routine.trigger.kind === "watch" && routine.trigger.source.type === "url",
      )
    ) {
      return applyEphemeralWatchChecks(botId, routines);
    }
    const ownerSources = resolveOwnerSources
      ? await resolveOwnerSources(botId)
      : await options.urlWatchAuthority.ownerSourcesForBot(botId);
    return applyEphemeralWatchChecks(
      botId,
      routines.map((routine) => {
        if (routine.trigger.kind !== "watch" || routine.trigger.source.type !== "url")
          return routine;
        if (ownerSources.get(routine.id) === routine.trigger.source.url) {
          if (routine.trigger.agentProposed === undefined) return routine;
          const { agentProposed: _omitted, ...rest } = routine.trigger;
          return { ...routine, trigger: rest };
        }
        if (routine.trigger.agentProposed === true) return routine;
        return { ...routine, trigger: { ...routine.trigger, agentProposed: true } };
      }),
    );
  }

  async function save(
    botId: string,
    routines: BotEventRoutine[],
    guard?: BotEventPublicationGuard,
  ): Promise<void> {
    guard?.assertCurrent();
    await writeJsonAtomic(fileOf(botId), routines, {
      mode: 0o600,
      mkdirMode: 0o700,
      ...guard,
      io: options.io,
    });
    ensureTokenIndexProfile();
    botTokenRevision.set(botId, (botTokenRevision.get(botId) ?? 0) + 1);
    syncBotTokens(botId, routines);
    const at = now();
    const keepIds = new Set(routines.map((routine) => routine.id));
    clearBotWatchCache(botId, keepIds);
    for (const routine of routines) {
      const key = ephemeralKey(botId, routine.id);
      ephemeralWatchChecks.delete(key);
      if (routine.watch) {
        watchPersistedAt.set(key, at);
      } else {
        watchPersistedAt.delete(key);
      }
    }
  }

  async function botIds(): Promise<string[]> {
    const root = path.join(options.profileDir(), "bots");
    const names = await fs.readdir(root).catch(() => [] as string[]);
    const ids: string[] = [];
    for (const name of names) {
      if (name.startsWith(".")) continue;
      const botId = botIdFromDirectoryName(name);
      if (botId !== null) ids.push(botId);
    }
    return ids;
  }

  async function ensureTokenIndexSeeded(): Promise<void> {
    const targetProfileDir = ensureTokenIndexProfile();
    if (tokenIndexSeeded) return;
    if (tokenIndexSeedPromise) {
      await tokenIndexSeedPromise;
      if (indexedProfileDir === targetProfileDir && tokenIndexSeeded) return;
    }
    const run = (async () => {
      const revAtStart = snapshotBotRevisions();
      const ids = await botIds();
      await mapWithConcurrency(ids, ALL_BOT_LOAD_CONCURRENCY, async (botId) => {
        const revBefore = botTokenRevision.get(botId) ?? 0;
        const routines = await readBotRoutines(botId);
        if (indexedProfileDir !== targetProfileDir) return;
        if ((botTokenRevision.get(botId) ?? 0) !== revBefore) return;
        if (routines === undefined) {
          botTokens.delete(botId);
        } else {
          syncBotTokens(botId, routines);
        }
      });
      if (indexedProfileDir === targetProfileDir) {
        pruneRemovedBots(ids, revAtStart);
        tokenIndexSeeded = true;
      }
    })();
    tokenIndexSeedPromise = run;
    try {
      await run;
    } finally {
      if (tokenIndexSeedPromise === run) {
        tokenIndexSeedPromise = undefined;
      }
    }
  }

  return {
    list: (botId: string) => load(botId),

    /** Every Bot's event routines, for the sources that watch for events. */
    async all(): Promise<BotEventRoutine[]> {
      const targetProfileDir = ensureTokenIndexProfile();
      const revAtStart = snapshotBotRevisions();
      const ids = await botIds();
      let allOwnerSourcesPromise:
        | Promise<ReadonlyMap<string, ReadonlyMap<string, string>>>
        | undefined;
      const resolveOwnerSources = (botId: string): Promise<ReadonlyMap<string, string>> => {
        if (!options.urlWatchAuthority) return Promise.resolve(EMPTY_OWNER_SOURCES);
        if (options.urlWatchAuthority.allOwnerSources) {
          allOwnerSourcesPromise ??= options.urlWatchAuthority.allOwnerSources();
          return allOwnerSourcesPromise.then(
            (allSources) => allSources.get(botId) ?? EMPTY_OWNER_SOURCES,
          );
        }
        return options.urlWatchAuthority.ownerSourcesForBot(botId);
      };
      const perBot = await mapWithConcurrency(ids, ALL_BOT_LOAD_CONCURRENCY, (botId) =>
        load(botId, resolveOwnerSources),
      );
      if (indexedProfileDir === targetProfileDir) {
        pruneRemovedBots(ids, revAtStart);
        tokenIndexSeeded = true;
      }
      const routines: BotEventRoutine[] = [];
      for (const list of perBot) routines.push(...list);
      return routines;
    },

    /**
     * Creates a routine. A webhook routine's token is returned once and only
     * its hash is stored. Creating from a suggestion that already made one
     * returns that routine, with no new token.
     */
    create(
      botId: string,
      input: BotEventRoutineCreateInput,
      validate?: (routines: readonly BotEventRoutine[]) => void,
      guard?: BotEventPublicationGuard,
    ): Promise<{ routine: BotEventRoutine; token?: string }> {
      return serial(botId, async () => {
        const clean = cleanInput(input);
        const isBotProposedUrl =
          clean.trigger.kind === "watch" &&
          clean.trigger.source.type === "url" &&
          (input.sourceProposalId !== undefined || clean.trigger.agentProposed === true);
        const trigger: BotRoutineTrigger = isBotProposedUrl
          ? { ...(clean.trigger as WatchTrigger), agentProposed: true }
          : clean.trigger;
        if (
          trigger.kind === "watch" &&
          trigger.source.type === "connector" &&
          (!input.connector || input.id !== trigger.source.watchId)
        )
          throw new Error("A connector watch requires an approved host binding.");
        const routines = (await load(botId)).filter(
          (routine) =>
            routine.connector?.deletedAt === undefined ||
            routine.connector.deletedAt >= now() - 86_400_000,
        );
        if (routines.filter((routine) => routine.connector?.deletedAt !== undefined).length >= 128)
          throw new Error("Too many recent deleted connector watches. Try again tomorrow.");
        const identified = input.id
          ? routines.find((routine) => routine.id === input.id)
          : undefined;
        if (identified) return { routine: identified };
        const existing =
          input.sourceProposalId !== undefined
            ? routines.find((routine) => routine.sourceProposalId === input.sourceProposalId)
            : undefined;
        if (existing) return { routine: existing };
        if (
          routines.filter((routine) => routine.connector?.deletedAt === undefined).length >=
          BOT_EVENT_ROUTINES_MAX
        )
          throw new Error("This Bot has as many event routines as it can keep.");
        const at = now();
        const minted = trigger.kind === "webhook" ? mintBotWebhookToken() : undefined;
        const routine: BotEventRoutine = {
          id: input.id ?? randomUUID(),
          ...(input.connector ? { connector: input.connector } : {}),
          botId,
          ...clean,
          trigger,
          enabled: input.enabled ?? true,
          createdAt: at,
          updatedAt: at,
          ...(minted ? { tokenHash: minted.tokenHash } : {}),
          ...(input.sourceProposalId !== undefined
            ? { sourceProposalId: input.sourceProposalId }
            : {}),
          seenEventIds: [],
          // The first check takes the baseline soon after the person adds it.
          ...(trigger.kind === "watch" ? { watch: freshWatch(at) } : {}),
        };
        const next = [...routines, routine];
        guard?.assertCurrent();
        validate?.(next);
        if (
          options.urlWatchAuthority &&
          !isBotProposedUrl &&
          trigger.kind === "watch" &&
          trigger.source.type === "url"
        ) {
          await options.urlWatchAuthority.approveOwnerSource(botId, routine.id, trigger.source.url);
          try {
            await save(botId, next, guard);
          } catch (error) {
            await options.urlWatchAuthority.revoke(botId, routine.id).catch(() => undefined);
            throw error;
          }
        } else {
          await save(botId, next, guard);
        }
        return { routine, ...(minted ? { token: minted.token } : {}) };
      });
    },

    /** The routine an accepted suggestion added, if any. */
    async findBySourceProposal(
      botId: string,
      proposalId: string,
    ): Promise<BotEventRoutine | undefined> {
      return (await load(botId)).find((routine) => routine.sourceProposalId === proposalId);
    },

    update(botId: string, id: string, input: BotEventRoutineUpdateInput): Promise<BotEventRoutine> {
      return serial(botId, async () => {
        if (input.approveOwnerUrl !== undefined && input.approveOwnerUrl !== true) {
          throw new Error("Invalid event routine update.");
        }
        const approveOwnerUrl = input.approveOwnerUrl === true;
        if (approveOwnerUrl && input.trigger === undefined) {
          throw new Error("Approving a watch address requires a web address watch trigger.");
        }
        const routines = await load(botId);
        const index = routines.findIndex((routine) => routine.id === id);
        if (index < 0) throw new Error("This routine no longer exists.");
        const current = routines[index]!;
        if (current.connector)
          throw new Error("Use the connector watch controls to edit this watch.");
        const clean = cleanInput({
          name: input.name ?? current.name,
          prompt: input.prompt ?? current.prompt,
          trigger: input.trigger ?? current.trigger,
        });
        if (clean.trigger.kind !== current.trigger.kind)
          throw new Error("Make a new routine to change what starts it.");
        if (input.expectedTrigger !== undefined && current.trigger.kind === "watch") {
          const expected = parseBotRoutineTrigger(input.expectedTrigger);
          if (
            expected.kind !== "watch" ||
            JSON.stringify(expected.source) !== JSON.stringify(current.trigger.source)
          ) {
            throw new Error(
              "What this routine watches changed while you were editing it. Close it and open it again to see the change.",
            );
          }
        }
        if (
          approveOwnerUrl &&
          (clean.trigger.kind !== "watch" || clean.trigger.source.type !== "url")
        ) {
          throw new Error("Approving a watch address requires a web address watch trigger.");
        }
        let trigger = clean.trigger;
        let authorityAction:
          | { kind: "approve"; url: string; previousUrl?: string }
          | { kind: "revoke"; previousUrl?: string }
          | undefined;
        if (trigger.kind === "watch" && current.trigger.kind === "watch") {
          const sourceChanged =
            JSON.stringify(trigger.source) !== JSON.stringify(current.trigger.source);
          const previousOwnerUrl =
            current.trigger.source.type === "url" && current.trigger.agentProposed !== true
              ? current.trigger.source.url
              : undefined;
          if (trigger.source.type === "url") {
            const nextUrl = trigger.source.url;
            const { agentProposed: _ignored, ...rest } = trigger;
            if (sourceChanged || approveOwnerUrl) {
              trigger = rest;
              authorityAction = {
                kind: "approve",
                url: nextUrl,
                ...(previousOwnerUrl !== undefined ? { previousUrl: previousOwnerUrl } : {}),
              };
            } else {
              trigger =
                current.trigger.agentProposed === true ? { ...rest, agentProposed: true } : rest;
            }
          } else if (current.trigger.source.type === "url") {
            authorityAction = {
              kind: "revoke",
              ...(previousOwnerUrl !== undefined ? { previousUrl: previousOwnerUrl } : {}),
            };
          }
        }
        const at = now();
        const revision = Math.max(at, current.updatedAt + 1);
        const enabled = input.enabled ?? current.enabled;
        const next: BotEventRoutine = {
          ...current,
          ...clean,
          trigger,
          enabled,
          updatedAt: revision,
        };
        if (
          trigger.kind === "file_change" &&
          JSON.stringify(trigger) !== JSON.stringify(current.trigger)
        ) {
          delete next.held;
          delete next.running;
        }
        if (trigger.kind === "watch" && current.trigger.kind === "watch") {
          next.watch = nextWatchState(
            current.watch ?? { failures: 0 },
            current.trigger,
            trigger,
            !current.enabled && enabled,
            at,
          );
          if (next.watch.pending) {
            if (clean.prompt !== current.prompt) delete next.watch.pending;
            else next.watch = { ...next.watch, pending: { ...next.watch.pending, revision } };
          }
          if (
            clean.prompt === current.prompt &&
            JSON.stringify(trigger.source) === JSON.stringify(current.trigger.source)
          ) {
            if (next.held?.watchRevision === current.updatedAt)
              next.held = { ...next.held, watchRevision: revision };
            if (next.running)
              next.running = next.running.map((event) =>
                event.watchRevision === current.updatedAt
                  ? { ...event, watchRevision: revision }
                  : event,
              );
          } else {
            // Retire queued output of the old source/task, including legacy
            // receipts with no revision. A later harmless edit cannot revive it.
            delete next.held;
            delete next.running;
          }
        }
        routines[index] = next;
        if (options.urlWatchAuthority && authorityAction) {
          if (authorityAction.kind === "approve") {
            await options.urlWatchAuthority.approveOwnerSource(botId, id, authorityAction.url);
          } else {
            await options.urlWatchAuthority.revoke(botId, id);
          }
          try {
            await save(botId, routines);
          } catch (error) {
            if (authorityAction.previousUrl !== undefined) {
              await options.urlWatchAuthority
                .approveOwnerSource(botId, id, authorityAction.previousUrl)
                .catch(() => undefined);
            } else if (authorityAction.kind === "approve") {
              await options.urlWatchAuthority.revoke(botId, id).catch(() => undefined);
            }
            throw error;
          }
        } else {
          await save(botId, routines);
        }
        return next;
      });
    },

    /** Internal activity reduction only; legacy external CRUD cannot edit connector watches. */
    pause(botId: string, id: string): Promise<BotEventRoutine> {
      return serial(botId, async () => {
        const routines = await load(botId);
        const index = routines.findIndex(
          (routine) => routine.id === id && routine.connector?.deletedAt === undefined,
        );
        if (index < 0) throw new Error("This routine no longer exists.");
        const current = routines[index]!;
        if (!current.enabled) return current;
        const revision = Math.max(now(), current.updatedAt + 1);
        const next: BotEventRoutine = { ...current, enabled: false, updatedAt: revision };
        if (current.watch) {
          next.watch = {
            ...current.watch,
            ...(current.watch.pending ? { pending: { ...current.watch.pending, revision } } : {}),
          };
          if (current.held?.watchRevision === current.updatedAt)
            next.held = { ...current.held, watchRevision: revision };
          next.running = current.running
            ?.filter((event) => event.watchRevision === current.updatedAt)
            .map((event) => ({ ...event, watchRevision: revision }));
        }
        routines[index] = next;
        await save(botId, routines);
        return next;
      });
    },

    /** A new link for a webhook routine; the old one stops working. */
    rotateToken(botId: string, id: string): Promise<string> {
      return serial(botId, async () => {
        const routines = await load(botId);
        const index = routines.findIndex((routine) => routine.id === id);
        if (index < 0 || routines[index]!.trigger.kind !== "webhook")
          throw new Error("This routine has no link.");
        const minted = mintBotWebhookToken();
        routines[index] = { ...routines[index]!, tokenHash: minted.tokenHash, updatedAt: now() };
        await save(botId, routines);
        return minted.token;
      });
    },

    remove(botId: string, id: string): Promise<boolean> {
      return serial(botId, async () => {
        const routines = await load(botId);
        if (routines.some((routine) => routine.id === id && routine.connector))
          throw new Error("Use the connector watch controls to delete this watch.");
        const removed = routines.find((routine) => routine.id === id);
        if (!removed) return false;
        const kept = routines.filter((routine) => routine.id !== id);
        const previousOwnerUrl =
          removed.trigger.kind === "watch" &&
          removed.trigger.source.type === "url" &&
          removed.trigger.agentProposed !== true
            ? removed.trigger.source.url
            : undefined;
        if (options.urlWatchAuthority) {
          await options.urlWatchAuthority.revoke(botId, id);
          try {
            await save(botId, kept);
          } catch (error) {
            if (previousOwnerUrl !== undefined) {
              await options.urlWatchAuthority
                .approveOwnerSource(botId, id, previousOwnerUrl)
                .catch(() => undefined);
            }
            throw error;
          }
        } else {
          await save(botId, kept);
        }
        return true;
      });
    },

    /** The webhook routine a token opens, compared by hash in constant time. */
    async findByToken(token: string): Promise<BotEventRoutine | undefined> {
      if (!/^[A-Za-z0-9_-]{20,100}$/u.test(token)) return undefined;
      const hashBuf = hashWebhookTokenBuffer(token);
      const targetProfileDir = ensureTokenIndexProfile();
      await ensureTokenIndexSeeded();
      let matched: TokenIndexEntry | undefined;
      for (const entries of botTokens.values()) {
        for (const entry of entries) {
          if (timingSafeEqual(entry.hashBuf, hashBuf)) {
            matched = entry;
          }
        }
      }
      // The seeded index is authoritative for misses between refreshes so unknown
      // probes never scan disk: in-process writes update the index immediately,
      // while tokens written externally to event-routines.json become visible on
      // the next periodic refresh (5 minutes) or app restart.
      if (!matched) return undefined;
      const botId = matched.botId;
      const revBefore = botTokenRevision.get(botId) ?? 0;
      const routines = await readBotRoutines(botId);
      if (routines === undefined) {
        clearBotWatchCache(botId);
        if (
          indexedProfileDir === targetProfileDir &&
          (botTokenRevision.get(botId) ?? 0) === revBefore
        ) {
          botTokens.delete(botId);
        }
        return undefined;
      }
      if (
        indexedProfileDir === targetProfileDir &&
        (botTokenRevision.get(botId) ?? 0) === revBefore
      ) {
        syncBotTokens(botId, routines);
      }
      const hash = hashBuf.toString("hex");
      return routines.find(
        (routine) =>
          routine.trigger.kind === "webhook" &&
          routine.tokenHash !== undefined &&
          sameHash(routine.tokenHash, hash),
      );
    },

    /** Read-modify-write one routine's bookkeeping under the Bot's lock. */
    mutate<T>(
      botId: string,
      id: string,
      change: (
        routine: BotEventRoutine,
        routines: readonly BotEventRoutine[],
      ) => { next?: BotEventRoutine; result: T } | Promise<{ next?: BotEventRoutine; result: T }>,
      guard?: BotEventPublicationGuard,
    ): Promise<T | undefined> {
      return serial(botId, async () => {
        const routines = await load(botId);
        const index = routines.findIndex((routine) => routine.id === id);
        if (index < 0) return undefined;
        guard?.assertCurrent();
        const { next, result } = await change(
          structuredClone(routines[index]!),
          structuredClone(routines),
        );
        if (next) {
          const previous = routines[index]!;
          const key = ephemeralKey(botId, id);
          const existingOverlay = ephemeralWatchChecks.get(key);
          const at = now();
          const lastPersistedAt = watchPersistedAt.get(key) ?? previous.watch?.lastCheckAt ?? 0;
          if (
            isBotWatchHeartbeatOnlyChange(previous, next) &&
            at >= lastPersistedAt &&
            at - lastPersistedAt < BOT_WATCH_HEARTBEAT_PERSIST_INTERVAL_MS
          ) {
            guard?.assertCurrent();
            await guard?.beforePublish?.();
            guard?.assertCurrent();
            ephemeralWatchChecks.set(key, {
              updatedAt: next.updatedAt,
              baseLastCheckAt: existingOverlay
                ? existingOverlay.baseLastCheckAt
                : previous.watch?.lastCheckAt,
              baseNextCheckAt: existingOverlay
                ? existingOverlay.baseNextCheckAt
                : previous.watch?.nextCheckAt,
              lastCheckAt: next.watch?.lastCheckAt,
              nextCheckAt: next.watch?.nextCheckAt,
            });
            return result;
          }
          routines[index] = next;
          await save(botId, routines, guard);
        }
        return result;
      });
    },

    /** Persist any unpersisted in-memory heartbeat watch timestamps on shutdown. */
    async flush(): Promise<void> {
      const dirtyBots = new Set<string>();
      for (const key of ephemeralWatchChecks.keys()) {
        const sep = key.indexOf("\0");
        if (sep > 0) dirtyBots.add(key.slice(0, sep));
      }
      for (const botId of dirtyBots) {
        await serial(botId, async () => {
          const prefix = `${botId}\0`;
          if (![...ephemeralWatchChecks.keys()].some((key) => key.startsWith(prefix))) return;
          const routines = await load(botId);
          if (
            routines.length === 0 ||
            ![...ephemeralWatchChecks.keys()].some((key) => key.startsWith(prefix))
          ) {
            return;
          }
          await save(botId, routines);
        });
      }
    },
  };
}

export type BotEventRoutineStore = ReturnType<typeof createBotEventRoutineStore>;
