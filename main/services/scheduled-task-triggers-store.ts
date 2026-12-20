// Bookkeeping for chat tasks that run when something happens, in
// `<userData>/scheduled-task-triggers.json`: seen event ids, the last run and
// today's count, one held event, receipts of accepted events not yet recorded
// (replayed after a restart) and a watch's check state. The task itself (its
// trigger, prompt and on/off state) lives in the schedule store; this file
// only keeps what the shared event core needs to apply its limits.
//
// Each trigger task is one routine for the shared event core
// (bot-routine-events/dispatcher.ts, watch.ts), keyed by the task's id. Its
// revision (`updatedAt` for the core) moves only when the trigger, the prompt
// or the on/off state changes, so a run being recorded never retires a
// change a watch already saw.

import { createHash, timingSafeEqual } from "node:crypto";
import { isDeepStrictEqual } from "node:util";
import type { BotRoutineTrigger } from "../../renderer/shared/bot-routine-trigger.js";
import {
  BOT_ROUTINE_EVENT_LIMITS,
  BOT_WATCH_LIMITS,
} from "../../renderer/shared/bot-routine-trigger.js";
import {
  SCHEDULED_TASK_CODEMODE_LIMITS,
  SCHEDULED_TASK_LINK_LIMITS,
  SCHEDULED_TASK_TRIGGER_LIMITS,
  type ScheduledTaskTrigger,
} from "../../renderer/shared/scheduled-task-trigger.js";
import type { EventRoutine, EventRoutineStore } from "./bot-routine-events/dispatcher.js";
import {
  BOT_EVENT_RUNNING_MAX,
  BOT_WATCH_SNAPSHOT_CHARS,
  type BotEventDropNotice,
  type BotEventDropPart,
  type BotEventPublicationGuard,
  type BotEventReceipt,
  type BotWatchState,
} from "./bot-routine-events/store.js";
import {
  parseConnectorBaseline,
  parseConnectorPrivate,
} from "./bot-routine-events/connector-types.js";
import type { TaskConnectorSource } from "./scheduled-task-connector-trigger.js";
import type { ScheduledTask } from "./types.js";

export const SCHEDULED_TASK_TRIGGERS_FILE = "scheduled-task-triggers.json";

/** One event's payload bound: a link batch holds up to 20 calls. */
export const TASK_TRIGGER_PAYLOAD_CHARS = SCHEDULED_TASK_TRIGGER_LIMITS.eventTextChars;

/** Maximum UTF-8 bytes persisted for a task's most recent codemode logs. */
export const CODEMODE_LAST_LOGS_MAX_BYTES = 4 * 1024;
const EVENT_CURSOR_MAX_CHARS = 512;

export interface CodemodeStateSnapshot {
  state: unknown;
  runs: number;
  lastLogs?: string;
  eventCursor?: string | null;
}

export interface CodemodeStateCommitPatch {
  /** JSON-serializable state (<= 32 KiB). Applied when `hasState` is true or `state` is present and `hasState !== false`. */
  state?: unknown;
  hasState?: boolean;
  /** Increment `codemodeRuns` by 1 when true (ignored if `runs` is explicitly provided). */
  incrementRuns?: boolean;
  /** Explicitly set `codemodeRuns`. */
  runs?: number;
  /** Logs from the run (capped to 4 KiB UTF-8). */
  lastLogs?: string | readonly string[];
  /** Update the persisted `mcp_event` resumption cursor (`null` clears it). */
  eventCursor?: string | null;
  /** Optional revision guard: skip the commit if the task book's revision moved. */
  expectedRevision?: number;
}

/** What happened to one call of a task's link (newest last, 50 kept). */
export interface TaskLinkLogEntry {
  at: number;
  outcome:
    | "ran"
    | "batched"
    | "duplicate"
    | "daily_limit"
    | "dropped"
    | "filtered"
    | "bad_signature"
    | "invalid"
    | "off";
  /** The body, credentials withheld, cut to 2 KB. */
  preview: string;
  /** Refused calls within a minute share one entry: how many more came after the first. */
  repeats?: number;
}

/** Drop cards waiting to be shown, per task. */
const DROP_NOTICES_MAX = 8;
/** Keyed log lines remembered per task (`appliedLogKeys`). */
export const APPLIED_LOG_KEYS_MAX = 32;

function appliedLogKeysOf(value: unknown): Pick<TaskTriggerBook, "appliedLogKeys"> {
  const keys = Array.isArray(value)
    ? [
        ...new Set(
          value.filter(
            (key): key is string => typeof key === "string" && key.length > 0 && key.length <= 300,
          ),
        ),
      ].slice(-APPLIED_LOG_KEYS_MAX)
    : [];
  return keys.length ? { appliedLogKeys: keys } : {};
}

/** A drop notice's log line is keyed `<notice id>:log`; its key is kept while the notice is. */
const logKeyOf = (notice: BotEventDropNotice) => `${notice.id}:log`;
const LOG_OUTCOMES = new Set<TaskLinkLogEntry["outcome"]>([
  "ran",
  "batched",
  "duplicate",
  "daily_limit",
  "dropped",
  "filtered",
  "bad_signature",
  "invalid",
  "off",
]);

export function hashTaskLinkToken(token: string): string {
  return createHash("sha256").update(token, "utf8").digest("hex");
}

function sameHash(a: string, b: string): boolean {
  const left = Buffer.from(a, "hex");
  const right = Buffer.from(b, "hex");
  return left.length === right.length && left.length > 0 && timingSafeEqual(left, right);
}

/** A trigger task as the shared event core sees it. */
export interface TaskTriggerRoutine extends EventRoutine {
  /** The saved task this routine stands for. */
  task: ScheduledTask & { trigger: ScheduledTaskTrigger };
  /** Script checks that finished so far (`AIDEN_CHECK_RUNS`). */
  checkRuns: number;
  /** A connected-app task's exact source; until one is bound the routine stays off. */
  connectorSource?: TaskConnectorSource;
  /** Persisted JSON state for codemode watches and MCP event filter scripts. */
  codemodeState?: unknown;
  /** Completed codemode executions for this trigger. */
  codemodeRuns?: number;
  /** Bounded logs from the most recent codemode execution (<= 4 KiB). */
  codemodeLastLogs?: string;
  /** Persisted resumption cursor for an `mcp_event` trigger. */
  eventCursor?: string | null;
}

interface TaskTriggerBook {
  /** What the revision was taken for: the trigger, prompt and on/off state. */
  fingerprint: string;
  revision: number;
  seenEventIds: string[];
  lastRunAt?: number;
  day?: { key: string; count: number };
  held?: BotEventReceipt;
  running?: BotEventReceipt[];
  /** Retry drops whose card isn't shown yet (`requeue`). */
  dropNotices?: BotEventDropNotice[];
  watch?: BotWatchState;
  checkRuns: number;
  /** A link task's token, by hash; the token itself is never stored. */
  tokenHash?: string;
  log?: TaskLinkLogEntry[];
  /** A connected-app task's exact source, set only by a save after Find sources. */
  connector?: TaskConnectorSource;
  /** A save added or changed the link's signature header: the link needs rotating to get a secret. */
  needsNewLink?: true;
  /**
   * Keys of log lines already written by a write that may be retried (a drop
   * notice's line), kept apart from the visible log so new calls can't push
   * one out. A key goes in the write that clears its notice. Never shown.
   */
  appliedLogKeys?: string[];
  /** Transactional JSON state persisted across codemode watch and MCP event runs (<= 32 KiB). */
  codemodeState?: unknown;
  /** Completed codemode run count. */
  codemodeRuns?: number;
  /** Bounded logs from the most recent codemode run (<= 4 KiB UTF-8). */
  codemodeLastLogs?: string;
  /** Persisted resumption cursor for an `mcp_event` subscription. */
  eventCursor?: string | null;
}

interface Persistence<T> {
  load(): Promise<T>;
  update<R>(mutation: (draft: T) => R | Promise<R>): Promise<R>;
}

export interface ScheduledTaskTriggerStoreDependencies {
  persistence: Persistence<unknown>;
  /** Every saved task; trigger tasks of the person's own (no Bot) become routines. */
  tasks(): Promise<ScheduledTask[]>;
  /**
   * The event core turned a routine off: the task pauses. `afterFailures` is
   * false when one check paused it at once (a connected app that was removed).
   */
  pauseTask(taskId: string, reason: string, afterFailures: boolean): Promise<void>;
  /**
   * A task stopped being a link or script task, or lost its trigger: its
   * link secret and script state file can go. Called once, after the change is saved.
   */
  released?(taskId: string): void;
  now(): number;
}

type TriggerTask = ScheduledTask & { trigger: ScheduledTaskTrigger };

function isTriggerTask(task: ScheduledTask): task is TriggerTask {
  return task.trigger !== undefined && task.botId === undefined && task.mode === "llm";
}

export function triggerFingerprint(task: TriggerTask): string {
  return JSON.stringify({
    trigger: task.trigger,
    prompt: task.prompt ?? "",
    enabled: task.enabled,
    ...(task.scriptBinding ? { scriptBinding: task.scriptBinding } : {}),
    ...(task.codemodeBinding ? { codemodeBinding: task.codemodeBinding } : {}),
    ...(task.expiresAt !== undefined ? { expiresAt: task.expiresAt } : {}),
  });
}

function parseFingerprint(value: string): {
  trigger?: ScheduledTaskTrigger;
  prompt?: string;
  enabled?: boolean;
} {
  try {
    const parsed = JSON.parse(value) as unknown;
    return parsed && typeof parsed === "object"
      ? (parsed as { trigger?: ScheduledTaskTrigger; prompt?: string; enabled?: boolean })
      : {};
  } catch {
    return {};
  }
}

const sourceKey = (trigger: ScheduledTaskTrigger | undefined) =>
  JSON.stringify(
    trigger
      ? trigger.kind === "watch"
        ? [trigger.kind, trigger.source]
        : trigger.kind === "connector"
          ? [trigger.kind, trigger.condition, trigger.source]
          : trigger.kind === "mcp_event"
            ? [
                trigger.kind,
                trigger.serverId,
                trigger.event,
                trigger.resourceUri ?? null,
                trigger.args ?? null,
                trigger.code ?? null,
              ]
            : [trigger.kind]
      : null,
  );

function watchIntervalMs(trigger: ScheduledTaskTrigger | undefined): number | undefined {
  if (!trigger) return undefined;
  if (trigger.kind === "watch") {
    return trigger.everySeconds !== undefined
      ? trigger.everySeconds * 1_000
      : trigger.everyMinutes * 60_000;
  }
  if (trigger.kind === "connector") return trigger.everyMinutes * 60_000;
  return undefined;
}

/** The shared core's trigger shape: a task's watch has the same fields as a Bot watch. */
function coreTrigger(trigger: ScheduledTaskTrigger, taskId: string): BotRoutineTrigger {
  if (trigger.kind === "webhook") return { kind: "webhook" } as BotRoutineTrigger;
  if (trigger.kind === "connector")
    return {
      kind: "watch",
      source: { type: "connector", watchId: taskId },
      everyMinutes: trigger.everyMinutes,
    };
  if (trigger.kind === "mcp_event")
    return {
      kind: "mcp_event",
      serverId: trigger.serverId,
      event: trigger.event,
    } as unknown as BotRoutineTrigger;
  if (trigger.source.type === "codemode")
    return {
      kind: "codemode_watch",
      everyMinutes: trigger.everyMinutes,
      ...(trigger.everySeconds !== undefined ? { everySeconds: trigger.everySeconds } : {}),
    } as unknown as BotRoutineTrigger;
  return {
    kind: "watch",
    source: { ...trigger.source },
    everyMinutes: trigger.everyMinutes,
  } as BotRoutineTrigger;
}

function capUtf8Bytes(text: string, maxBytes: number): string {
  if (maxBytes <= 0) return "";
  if (Buffer.byteLength(text, "utf8") <= maxBytes) return text;
  let end = Math.min(text.length, maxBytes);
  while (end > 0 && Buffer.byteLength(text.slice(0, end), "utf8") > maxBytes) {
    end = Math.floor(end * 0.85);
  }
  while (end < text.length) {
    const code = text.charCodeAt(end);
    const step = code >= 0xd800 && code <= 0xdbff && end + 1 < text.length ? 2 : 1;
    if (Buffer.byteLength(text.slice(0, end + step), "utf8") > maxBytes) break;
    end += step;
  }
  return text.slice(0, end);
}

function normalizeCodemodeState(value: unknown): { ok: true; value: unknown } | { ok: false } {
  if (value === undefined) return { ok: true, value: undefined };
  let encoded: string | undefined;
  try {
    encoded = JSON.stringify(value);
  } catch {
    return { ok: false };
  }
  if (
    encoded === undefined ||
    Buffer.byteLength(encoded, "utf8") > SCHEDULED_TASK_CODEMODE_LIMITS.maxStateBytes
  ) {
    return { ok: false };
  }
  return { ok: true, value: JSON.parse(encoded) };
}

function normalizeEventCursor(value: unknown): string | null | undefined {
  if (value === null) return null;
  if (typeof value === "string" && value.length > 0 && value.length <= EVENT_CURSOR_MAX_CHARS) {
    return value;
  }
  return undefined;
}

const finite = (value: unknown): value is number =>
  typeof value === "number" && Number.isSafeInteger(value) && value >= 0;

/** A held or pending payload within the event bound, counted in code points as the dispatcher cuts it. */
const payloadFits = (text: string) =>
  text.length <= TASK_TRIGGER_PAYLOAD_CHARS * 2 && [...text].length <= TASK_TRIGGER_PAYLOAD_CHARS;

function parseReceipt(value: unknown): BotEventReceipt | undefined {
  if (!value || typeof value !== "object" || Array.isArray(value)) return undefined;
  const row = value as Record<string, unknown>;
  if (
    typeof row.eventId !== "string" ||
    row.eventId.length > 200 ||
    typeof row.payload !== "string" ||
    !finite(row.at)
  )
    return undefined;
  if (!payloadFits(row.payload)) return undefined;
  return {
    eventId: row.eventId,
    payload: row.payload,
    at: row.at,
    ...(finite(row.watchRevision) ? { watchRevision: row.watchRevision } : {}),
    ...(finite(row.retries) && row.retries > 0 && row.retries <= 100
      ? { retries: row.retries }
      : {}),
  };
}

function parseWatch(value: unknown): BotWatchState | undefined {
  if (!value || typeof value !== "object" || Array.isArray(value)) return undefined;
  const row = value as Record<string, unknown>;
  const pending =
    row.pending && typeof row.pending === "object"
      ? (row.pending as Record<string, unknown>)
      : undefined;
  const results = new Set(["baseline", "no_change", "changed", "error"]);
  return {
    failures: finite(row.failures) ? row.failures : 0,
    ...(pending &&
    typeof pending.eventId === "string" &&
    typeof pending.payload === "string" &&
    payloadFits(pending.payload) &&
    finite(pending.revision) &&
    finite(pending.nextAttemptAt)
      ? {
          pending: {
            eventId: pending.eventId,
            payload: pending.payload,
            revision: pending.revision,
            nextAttemptAt: pending.nextAttemptAt,
          },
        }
      : {}),
    ...(typeof row.hash === "string" && /^[a-f0-9]{64}$/u.test(row.hash) ? { hash: row.hash } : {}),
    ...(typeof row.snapshot === "string"
      ? { snapshot: row.snapshot.slice(0, BOT_WATCH_SNAPSHOT_CHARS) }
      : {}),
    ...(finite(row.sameSince) ? { sameSince: row.sameSince } : {}),
    ...(finite(row.lastCheckAt) ? { lastCheckAt: row.lastCheckAt } : {}),
    ...(finite(row.nextCheckAt) ? { nextCheckAt: row.nextCheckAt } : {}),
    ...(typeof row.lastResult === "string" && results.has(row.lastResult)
      ? { lastResult: row.lastResult as BotWatchState["lastResult"] }
      : {}),
    ...(typeof row.lastError === "string" ? { lastError: row.lastError.slice(0, 200) } : {}),
    ...(row.unsettledFailure === true ? { unsettledFailure: true as const } : {}),
    ...connectorWatchFields(row),
  };
}

/** A connected-app check's saved comparison state; anything unreadable starts a new baseline. */
function connectorWatchFields(
  row: Record<string, unknown>,
): Pick<BotWatchState, "connectorBaseline" | "connectorItemCount"> {
  let baseline: BotWatchState["connectorBaseline"];
  try {
    baseline =
      row.connectorBaseline === undefined
        ? undefined
        : parseConnectorBaseline(row.connectorBaseline);
  } catch {
    baseline = undefined;
  }
  return {
    ...(baseline ? { connectorBaseline: baseline } : {}),
    ...(finite(row.connectorItemCount) ? { connectorItemCount: row.connectorItemCount } : {}),
  };
}

function parseConnectorSource(value: unknown): TaskConnectorSource | undefined {
  if (!value || typeof value !== "object" || Array.isArray(value)) return undefined;
  const row = value as Record<string, unknown>;
  if (typeof row.serverFingerprint !== "string" || !/^[a-f0-9]{64}$/u.test(row.serverFingerprint))
    return undefined;
  const binding = row.binding as TaskConnectorSource["binding"] | undefined;
  if (!binding || typeof binding !== "object") return undefined;
  // The Bot watch validator checks the binding with a matching condition.
  const condition =
    binding.adapter === "imcp-mail-v1"
      ? { kind: "email" as const, unreadOnly: false }
      : { kind: "calendar" as const, lookAheadMinutes: 60, timezone: "UTC" };
  const parsed = parseConnectorPrivate({ binding, condition, createDigest: "task", mutations: [] });
  return parsed ? { binding: parsed.binding, serverFingerprint: row.serverFingerprint } : undefined;
}

function parseBook(value: unknown): TaskTriggerBook | undefined {
  if (!value || typeof value !== "object" || Array.isArray(value)) return undefined;
  const row = value as Record<string, unknown>;
  if (typeof row.fingerprint !== "string" || !finite(row.revision)) return undefined;
  const day =
    row.day && typeof row.day === "object" ? (row.day as Record<string, unknown>) : undefined;
  const held = parseReceipt(row.held);
  const running = Array.isArray(row.running)
    ? row.running
        .map(parseReceipt)
        .filter((receipt): receipt is BotEventReceipt => receipt !== undefined)
        .slice(-BOT_EVENT_RUNNING_MAX)
    : [];
  const watch = parseWatch(row.watch);
  const dropNotices = Array.isArray(row.dropNotices)
    ? row.dropNotices
        .flatMap((entry): BotEventDropNotice[] => {
          if (!entry || typeof entry !== "object") return [];
          const item = entry as Record<string, unknown>;
          const held = parseReceipt(item.held);
          if (
            typeof item.id !== "string" ||
            item.id.length > 300 ||
            item.reason !== "retries" ||
            !held
          )
            return [];
          const done = Array.isArray(item.done)
            ? [
                ...new Set(
                  item.done.filter(
                    (part): part is BotEventDropPart => part === "card" || part === "log",
                  ),
                ),
              ]
            : [];
          return [
            {
              id: item.id,
              reason: "retries",
              held,
              ...(done.length ? { done } : {}),
              ...(finite(item.failures) && item.failures > 0 && item.failures <= 100
                ? { failures: item.failures }
                : {}),
            },
          ];
        })
        .slice(-DROP_NOTICES_MAX)
    : [];
  const log = Array.isArray(row.log)
    ? row.log
        .flatMap((entry): TaskLinkLogEntry[] => {
          if (!entry || typeof entry !== "object") return [];
          const item = entry as Record<string, unknown>;
          return finite(item.at) &&
            typeof item.outcome === "string" &&
            LOG_OUTCOMES.has(item.outcome as TaskLinkLogEntry["outcome"]) &&
            typeof item.preview === "string"
            ? [
                {
                  at: item.at,
                  outcome: item.outcome as TaskLinkLogEntry["outcome"],
                  preview: item.preview.slice(0, SCHEDULED_TASK_LINK_LIMITS.previewBytes),
                  ...(finite(item.repeats) && item.repeats > 0 ? { repeats: item.repeats } : {}),
                },
              ]
            : [];
        })
        .slice(-SCHEDULED_TASK_LINK_LIMITS.log)
    : [];
  const parsedCodemodeState = normalizeCodemodeState(row.codemodeState);
  const eventCursor = normalizeEventCursor(row.eventCursor);
  return {
    fingerprint: row.fingerprint,
    revision: row.revision,
    seenEventIds: Array.isArray(row.seenEventIds)
      ? row.seenEventIds
          .filter((id): id is string => typeof id === "string")
          .slice(-BOT_ROUTINE_EVENT_LIMITS.seenIds)
      : [],
    ...(finite(row.lastRunAt) ? { lastRunAt: row.lastRunAt } : {}),
    ...(day && typeof day.key === "string" && finite(day.count)
      ? { day: { key: day.key, count: day.count } }
      : {}),
    ...(held ? { held } : {}),
    ...(running.length ? { running } : {}),
    ...(dropNotices.length ? { dropNotices } : {}),
    ...(watch ? { watch } : {}),
    checkRuns: finite(row.checkRuns) ? row.checkRuns : 0,
    ...(typeof row.tokenHash === "string" && /^[a-f0-9]{64}$/u.test(row.tokenHash)
      ? { tokenHash: row.tokenHash }
      : {}),
    ...(log.length ? { log } : {}),
    ...(parseConnectorSource(row.connector)
      ? { connector: parseConnectorSource(row.connector)! }
      : {}),
    ...(row.needsNewLink === true && typeof row.tokenHash === "string"
      ? { needsNewLink: true as const }
      : {}),
    ...appliedLogKeysOf(row.appliedLogKeys),
    ...(parsedCodemodeState.ok && parsedCodemodeState.value !== undefined
      ? { codemodeState: parsedCodemodeState.value }
      : {}),
    ...(finite(row.codemodeRuns) ? { codemodeRuns: row.codemodeRuns } : {}),
    ...(typeof row.codemodeLastLogs === "string"
      ? { codemodeLastLogs: capUtf8Bytes(row.codemodeLastLogs, CODEMODE_LAST_LOGS_MAX_BYTES) }
      : {}),
    ...(eventCursor !== undefined ? { eventCursor } : {}),
  };
}

function books(draft: unknown): Record<string, unknown> {
  if (!draft || typeof draft !== "object" || Array.isArray(draft)) return {};
  const tasks = (draft as Record<string, unknown>).tasks;
  return tasks && typeof tasks === "object" && !Array.isArray(tasks)
    ? (tasks as Record<string, unknown>)
    : {};
}

/**
 * The bookkeeping for a task as saved now. A new trigger task starts with a
 * check due right away. A changed source starts over with a fresh baseline; a
 * changed prompt retires what was queued for the old one; turning the task
 * back on clears the failure count and checks soon; any other change keeps
 * queued work, re-stamped with the new revision.
 */
export function reconcileTaskTriggerBook(
  book: TaskTriggerBook | undefined,
  task: TriggerTask,
  now: number,
): TaskTriggerBook {
  const fingerprint = triggerFingerprint(task);
  if (!book) {
    return {
      fingerprint,
      revision: now,
      seenEventIds: [],
      watch: { failures: 0, nextCheckAt: now },
      checkRuns: 0,
    };
  }
  if (book.fingerprint === fingerprint) return book;
  const before = parseFingerprint(book.fingerprint);
  const revision = Math.max(now, book.revision + 1);
  const next: TaskTriggerBook = { ...book, fingerprint, revision };
  let watch: BotWatchState = book.watch ?? { failures: 0 };
  if (
    before.trigger?.kind === "webhook" &&
    task.trigger.kind === "webhook" &&
    book.tokenHash !== undefined &&
    task.trigger.signatureHeader !== undefined &&
    task.trigger.signatureHeader !== before.trigger.signatureHeader
  ) {
    next.needsNewLink = true;
  }
  if (sourceKey(before.trigger) !== sourceKey(task.trigger)) {
    const unsettled = watch.unsettledFailure || watch.failures > 0 || watch.lastResult === "error";
    next.watch = {
      failures: 0,
      nextCheckAt: now,
      ...(unsettled ? { unsettledFailure: true as const } : {}),
    };
    next.checkRuns = 0;
    delete next.held;
    delete next.running;
    if (task.trigger.kind !== "webhook") {
      delete next.tokenHash;
      delete next.log;
      delete next.appliedLogKeys;
      delete next.needsNewLink;
    }
    // A connected-app source stays bound through filter edits; switching
    // between Mail and Calendar needs a new one from Find sources.
    if (
      task.trigger.kind !== "connector" ||
      before.trigger?.kind !== "connector" ||
      before.trigger.condition.kind !== task.trigger.condition.kind
    )
      delete next.connector;
    const sameMcpTarget =
      before.trigger?.kind === "mcp_event" &&
      task.trigger.kind === "mcp_event" &&
      before.trigger.serverId === task.trigger.serverId &&
      before.trigger.event === task.trigger.event &&
      before.trigger.resourceUri === task.trigger.resourceUri;
    if (!sameMcpTarget) {
      delete next.eventCursor;
    }
    const sameCodemodeKind =
      sameMcpTarget ||
      (before.trigger?.kind === "watch" &&
        before.trigger.source.type === "codemode" &&
        task.trigger.kind === "watch" &&
        task.trigger.source.type === "codemode");
    if (!sameCodemodeKind) {
      delete next.codemodeState;
      delete next.codemodeRuns;
      delete next.codemodeLastLogs;
    }
    return next;
  }
  const beforeInterval = watchIntervalMs(before.trigger);
  const nextInterval = watchIntervalMs(task.trigger);
  if (
    beforeInterval !== undefined &&
    nextInterval !== undefined &&
    beforeInterval !== nextInterval
  ) {
    watch = {
      ...watch,
      nextCheckAt: (watch.lastCheckAt ?? now) + nextInterval,
    };
  }
  if (before.enabled === false && task.enabled) watch = { ...watch, failures: 0, nextCheckAt: now };
  if ((before.prompt ?? "") !== (task.prompt ?? "")) {
    const { pending: _retired, ...kept } = watch;
    watch = kept;
    delete next.held;
    delete next.running;
  } else {
    if (watch.pending?.revision === book.revision)
      watch = { ...watch, pending: { ...watch.pending, revision } };
    if (next.held?.watchRevision === book.revision)
      next.held = { ...next.held, watchRevision: revision };
    if (next.running) {
      next.running = next.running.map((receipt) =>
        receipt.watchRevision === book.revision ? { ...receipt, watchRevision: revision } : receipt,
      );
    }
  }
  next.watch = watch;
  return next;
}

function routineOf(task: TriggerTask, book: TaskTriggerBook): TaskTriggerRoutine {
  return {
    id: task.id,
    name: task.name,
    prompt: task.prompt ?? "",
    trigger: coreTrigger(task.trigger, task.id),
    // A connected-app task does nothing until a save binds its source.
    enabled: task.enabled && (task.trigger.kind !== "connector" || book.connector !== undefined),
    createdAt: task.createdAt,
    updatedAt: book.revision,
    seenEventIds: [...book.seenEventIds],
    ...(book.lastRunAt !== undefined ? { lastRunAt: book.lastRunAt } : {}),
    ...(book.day ? { day: { ...book.day } } : {}),
    ...(book.held ? { held: structuredClone(book.held) } : {}),
    ...(book.running ? { running: structuredClone(book.running) } : {}),
    ...(book.dropNotices ? { dropNotices: structuredClone(book.dropNotices) } : {}),
    ...(book.watch ? { watch: structuredClone(book.watch) } : {}),
    ...(book.tokenHash ? { tokenHash: book.tokenHash } : {}),
    task,
    checkRuns: book.checkRuns,
    ...(book.connector ? { connectorSource: structuredClone(book.connector) } : {}),
    ...(book.codemodeState !== undefined
      ? { codemodeState: structuredClone(book.codemodeState) }
      : {}),
    ...(book.codemodeRuns !== undefined ? { codemodeRuns: book.codemodeRuns } : {}),
    ...(book.codemodeLastLogs !== undefined ? { codemodeLastLogs: book.codemodeLastLogs } : {}),
    ...(book.eventCursor !== undefined ? { eventCursor: book.eventCursor } : {}),
  };
}

function bookOf(routine: TaskTriggerRoutine, base: TaskTriggerBook): TaskTriggerBook {
  return {
    fingerprint: base.fingerprint,
    revision: base.revision,
    seenEventIds: routine.seenEventIds.slice(-BOT_ROUTINE_EVENT_LIMITS.seenIds),
    ...(routine.lastRunAt !== undefined ? { lastRunAt: routine.lastRunAt } : {}),
    ...(routine.day ? { day: routine.day } : {}),
    ...(routine.held ? { held: routine.held } : {}),
    ...(routine.running?.length ? { running: routine.running.slice(-BOT_EVENT_RUNNING_MAX) } : {}),
    ...(routine.dropNotices?.length
      ? { dropNotices: routine.dropNotices.slice(-DROP_NOTICES_MAX) }
      : {}),
    ...(routine.watch ? { watch: routine.watch } : {}),
    checkRuns: routine.checkRuns,
    // The token, call log, connector, and codemode state/cursor change only through their own methods.
    ...(base.tokenHash ? { tokenHash: base.tokenHash } : {}),
    ...(base.log ? { log: base.log } : {}),
    ...(base.connector ? { connector: base.connector } : {}),
    ...(base.needsNewLink ? { needsNewLink: true as const } : {}),
    ...(base.codemodeState !== undefined ? { codemodeState: base.codemodeState } : {}),
    ...(base.codemodeRuns !== undefined ? { codemodeRuns: base.codemodeRuns } : {}),
    ...(base.codemodeLastLogs !== undefined ? { codemodeLastLogs: base.codemodeLastLogs } : {}),
    ...(base.eventCursor !== undefined ? { eventCursor: base.eventCursor } : {}),
    // A key leaves with its notice: once the notice is cleared, nothing retries its line.
    ...appliedLogKeysOf(
      base.appliedLogKeys?.filter((key) =>
        routine.dropNotices?.some((notice) => logKeyOf(notice) === key),
      ),
    ),
  };
}

export function createScheduledTaskTriggerStore(
  dependencies: ScheduledTaskTriggerStoreDependencies,
) {
  let tail: Promise<unknown> = Promise.resolve();
  /** One change at a time across the file; every routine shares it. */
  function serial<T>(action: () => Promise<T>): Promise<T> {
    const run = tail.then(action, action);
    tail = run.then(
      () => undefined,
      () => undefined,
    );
    return run;
  }

  /**
   * Link token hashes to task ids, kept from the saved bookkeeping so an
   * unknown token is answered without reading the tasks or writing the file.
   * Stale entries are harmless: a hit is checked again under `load()`.
   */
  let tokenIndex: Map<string, string> | undefined;
  const indexFrom = (stored: Record<string, unknown>) => {
    const index = new Map<string, string>();
    for (const [id, value] of Object.entries(stored)) {
      const book = parseBook(value);
      if (book?.tokenHash) index.set(book.tokenHash, id);
    }
    return index;
  };

  async function tokenTask(token: string): Promise<string | undefined> {
    if (!/^[A-Za-z0-9_-]{20,100}$/u.test(token)) return undefined;
    const hash = hashTaskLinkToken(token);
    tokenIndex ??= indexFrom(books(await dependencies.persistence.load()));
    let id: string | undefined;
    for (const [known, taskId] of tokenIndex) if (sameHash(known, hash)) id = taskId;
    return id;
  }

  /** Whether a saved trigger kept something that outlives it: a link secret or a script state file. */
  const leavesSomething = (trigger: ScheduledTaskTrigger | undefined) =>
    trigger?.kind === "webhook" || (trigger?.kind === "watch" && trigger.source.type === "script");

  /** Reconcile every trigger task's bookkeeping with the saved tasks; drop what belongs to no task. */
  const WATCH_HEARTBEAT_PERSIST_INTERVAL_MS = 5 * 60_000;
  const watchPersistedAt = new Map<string, number>();
  const ephemeralWatchChecks = new Map<
    string,
    {
      fingerprint: string;
      baseLastCheckAt?: number;
      baseNextCheckAt?: number;
      lastCheckAt?: number;
      nextCheckAt?: number;
    }
  >();

  function isWatchHeartbeatOnlyChange(before: TaskTriggerBook, after: TaskTriggerBook): boolean {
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
    const stripTimestamps = (book: TaskTriggerBook) => {
      if (!book.watch) return book;
      const { lastCheckAt: _last, nextCheckAt: _next, ...restWatch } = book.watch;
      return { ...book, watch: restWatch };
    };
    return isDeepStrictEqual(stripTimestamps(before), stripTimestamps(after));
  }

  function applyEphemeralWatchCheck(id: string, book: TaskTriggerBook): TaskTriggerBook {
    const cached = ephemeralWatchChecks.get(id);
    if (!cached) return book;
    if (
      !book.watch ||
      cached.fingerprint !== book.fingerprint ||
      book.watch.lastResult !== "no_change" ||
      book.watch.lastCheckAt !== cached.baseLastCheckAt ||
      book.watch.nextCheckAt !== cached.baseNextCheckAt ||
      (book.watch.lastCheckAt !== undefined &&
        cached.lastCheckAt !== undefined &&
        book.watch.lastCheckAt > cached.lastCheckAt)
    ) {
      ephemeralWatchChecks.delete(id);
      return book;
    }
    return {
      ...book,
      watch: {
        ...book.watch,
        ...(cached.lastCheckAt !== undefined ? { lastCheckAt: cached.lastCheckAt } : {}),
        ...(cached.nextCheckAt !== undefined ? { nextCheckAt: cached.nextCheckAt } : {}),
      },
    };
  }

  function reconcileBooks(
    stored: Record<string, unknown>,
    tasks: readonly TriggerTask[],
    now: number,
  ): {
    next: Record<string, TaskTriggerBook>;
    routines: Map<string, TaskTriggerRoutine>;
    released: string[];
    clearedEphemeralIds: string[];
    changed: boolean;
  } {
    const next: Record<string, TaskTriggerBook> = {};
    const routines = new Map<string, TaskTriggerRoutine>();
    const released: string[] = [];
    const clearedEphemeralIds: string[] = [];
    let changed = false;
    for (const task of tasks) {
      const parsed = parseBook(stored[task.id]);
      const previous = parsed ? applyEphemeralWatchCheck(task.id, parsed) : undefined;
      const book = reconcileTaskTriggerBook(previous, task, now);
      if (!parsed || parsed.fingerprint !== book.fingerprint) {
        changed = true;
      }
      if (parsed && parsed.fingerprint !== book.fingerprint) {
        clearedEphemeralIds.push(task.id);
        const before = parseFingerprint(parsed.fingerprint).trigger;
        const linkGone = before?.kind === "webhook" && task.trigger.kind !== "webhook";
        const scriptGone =
          before?.kind === "watch" &&
          before.source.type === "script" &&
          !(task.trigger.kind === "watch" && task.trigger.source.type === "script");
        if (linkGone || scriptGone) released.push(task.id);
      }
      // Keep the disk book unchanged when only in-memory watch timestamps were overlaid.
      const persistedBook = parsed && parsed.fingerprint === book.fingerprint ? parsed : book;
      next[task.id] = persistedBook;
      routines.set(task.id, routineOf(task, book));
    }
    for (const [id, value] of Object.entries(stored)) {
      const book = parseBook(value);
      if (!next[id]) {
        changed = true;
        clearedEphemeralIds.push(id);
        if (book && leavesSomething(parseFingerprint(book.fingerprint).trigger)) released.push(id);
      }
    }
    return { next, routines, released, clearedEphemeralIds, changed };
  }

  async function load(): Promise<Map<string, TaskTriggerRoutine>> {
    const tasks = (await dependencies.tasks()).filter(isTriggerTask);
    const existing = await dependencies.persistence.load();
    const record =
      existing && typeof existing === "object" && !Array.isArray(existing)
        ? (existing as Record<string, unknown>)
        : {};
    const stored = books(record);
    const now = dependencies.now();
    const { next, routines, released, clearedEphemeralIds, changed } = reconcileBooks(
      stored,
      tasks,
      now,
    );
    const needsWrite = record.version !== 1 || changed;
    if (needsWrite) {
      await dependencies.persistence.update((draft) => {
        const draftRecord =
          draft && typeof draft === "object" && !Array.isArray(draft)
            ? (draft as Record<string, unknown>)
            : {};
        draftRecord.version = 1;
        draftRecord.tasks = next;
      });
    }
    for (const id of clearedEphemeralIds) {
      ephemeralWatchChecks.delete(id);
      watchPersistedAt.delete(id);
    }
    for (const id of [...ephemeralWatchChecks.keys()]) {
      if (!next[id]) ephemeralWatchChecks.delete(id);
    }
    for (const id of [...watchPersistedAt.keys()]) {
      if (!next[id]) watchPersistedAt.delete(id);
    }
    tokenIndex = indexFrom(next);
    for (const id of released) dependencies.released?.(id);
    return routines;
  }

  return {
    /** The routine for one task (the owner key is the task id). */
    list(ownerKey: string): Promise<TaskTriggerRoutine[]> {
      return serial(async () => {
        const routine = (await load()).get(ownerKey);
        return routine ? [routine] : [];
      });
    },

    /** Every trigger task, for the watches and replay. */
    all(): Promise<TaskTriggerRoutine[]> {
      return serial(async () => [...(await load()).values()]);
    },

    /**
     * Read-modify-write one task's bookkeeping. A change that turns the
     * routine off (three failed checks) pauses the task itself, since its
     * trigger is the only thing that runs it.
     */
    mutate<T>(
      _ownerKey: string,
      id: string,
      change: (
        routine: TaskTriggerRoutine,
        routines: readonly TaskTriggerRoutine[],
      ) =>
        | { next?: TaskTriggerRoutine; result: T }
        | Promise<{ next?: TaskTriggerRoutine; result: T }>,
      guard?: BotEventPublicationGuard,
    ): Promise<T | undefined> {
      return serial(async () => {
        const routines = await load();
        const current = routines.get(id);
        if (!current) return undefined;
        guard?.assertCurrent();
        const { next, result } = await change(
          structuredClone(current),
          structuredClone([...routines.values()]),
        );
        if (!next) return result;
        guard?.assertCurrent();
        await guard?.beforePublish?.();
        guard?.assertCurrent();
        let fingerprint: string | undefined;
        if (!next.enabled && current.enabled) {
          await dependencies.pauseTask(
            id,
            next.watch?.lastError ?? "",
            (next.watch?.failures ?? 0) >= BOT_WATCH_LIMITS.failuresBeforePause,
          );
          // The pause is part of this change: same revision, so the work it
          // held stays tied to it until the person turns the task back on.
          fingerprint = triggerFingerprint({ ...current.task, enabled: false });
        }
        const now = dependencies.now();
        const existing = await dependencies.persistence.load();
        const existingRecord =
          existing && typeof existing === "object" && !Array.isArray(existing)
            ? (existing as Record<string, unknown>)
            : {};
        const existingBase = parseBook(books(existingRecord)[id]);
        if (existingBase) {
          const candidate = bookOf(
            next,
            fingerprint ? { ...existingBase, fingerprint } : existingBase,
          );
          const lastPersistedAt = watchPersistedAt.get(id) ?? existingBase.watch?.lastCheckAt ?? 0;
          if (
            !fingerprint &&
            isWatchHeartbeatOnlyChange(existingBase, candidate) &&
            now >= lastPersistedAt &&
            now - lastPersistedAt < WATCH_HEARTBEAT_PERSIST_INTERVAL_MS
          ) {
            ephemeralWatchChecks.set(id, {
              fingerprint: candidate.fingerprint,
              baseLastCheckAt: existingBase.watch?.lastCheckAt,
              baseNextCheckAt: existingBase.watch?.nextCheckAt,
              lastCheckAt: candidate.watch?.lastCheckAt,
              nextCheckAt: candidate.watch?.nextCheckAt,
            });
            return result;
          }
        }
        let persistedWatch = false;
        await dependencies.persistence.update((draft) => {
          const record =
            draft && typeof draft === "object" && !Array.isArray(draft)
              ? (draft as Record<string, unknown>)
              : {};
          const stored = books(record);
          const base = parseBook(stored[id]);
          if (!base) return;
          const updated = bookOf(next, fingerprint ? { ...base, fingerprint } : base);
          stored[id] = updated;
          record.version = 1;
          record.tasks = stored;
          persistedWatch = updated.watch !== undefined;
        });
        ephemeralWatchChecks.delete(id);
        if (persistedWatch) {
          watchPersistedAt.set(id, now);
        } else {
          watchPersistedAt.delete(id);
        }
        return result;
      });
    },

    /**
     * The task id a link token belongs to, from the in-memory index only (the
     * file is read once, read-only, to build it); compared by hash in constant
     * time. Never reads the tasks, never writes. Stale entries are possible
     * until the next `load()`, so a hit is checked again by `findByToken`.
     */
    tokenTask,

    /**
     * The link task a token opens, disabled tasks too. Read-only: the routine
     * is built from the saved task and its book as `load()` would reconcile
     * it, without writing, so calls to a known link (even a leaked token of a
     * task that is off) never write the file before the link's own limits.
     */
    async findByToken(token: string): Promise<TaskTriggerRoutine | undefined> {
      const id = await tokenTask(token);
      if (id === undefined) return undefined;
      const hash = hashTaskLinkToken(token);
      const task = (await dependencies.tasks()).find((candidate) => candidate.id === id);
      if (!task || !isTriggerTask(task) || task.trigger.kind !== "webhook") return undefined;
      const book = reconcileTaskTriggerBook(
        parseBook(books(await dependencies.persistence.load())[id]),
        task,
        dependencies.now(),
      );
      return book.tokenHash !== undefined && sameHash(book.tokenHash, hash)
        ? routineOf(task, book)
        : undefined;
    },

    /** A new link replaces the old one at once; undefined leaves the task with no link. */
    setTokenHash(id: string, tokenHash: string | undefined): Promise<boolean> {
      return serial(async () => {
        const routine = (await load()).get(id);
        if (!routine || routine.task.trigger.kind !== "webhook") return false;
        await dependencies.persistence.update((draft) => {
          const stored = books(draft);
          const base = parseBook(stored[id]);
          if (!base) return;
          const { tokenHash: _old, needsNewLink: _rotated, ...rest } = base;
          stored[id] = tokenHash ? { ...rest, tokenHash } : rest;
          tokenIndex = indexFrom(stored);
        });
        return true;
      });
    },

    /**
     * One call in the link's log. With `coalesce`, a call refused the same way
     * as the newest entry within a minute only counts on that entry, so a
     * flood of bad calls can't push real ones out.
     */
    /**
     * Adds a line to the link's recent calls. With `key`, a line already
     * written under that key (a retry after a write that landed and then
     * reported failure) adds nothing; the keys are kept apart from the
     * visible log (`appliedLogKeys`), so new calls never push one out. With
     * every key slot held by a pending notice, it refuses (throws) rather
     * than forget one, and the caller tries again later.
     */
    appendLog(
      id: string,
      entry: TaskLinkLogEntry,
      options: { coalesce?: boolean; key?: string } = {},
    ): Promise<void> {
      return serial(async () => {
        await dependencies.persistence.update((draft) => {
          const stored = books(draft);
          const base = parseBook(stored[id]);
          if (!base) return;
          const keys = base.appliedLogKeys ?? [];
          if (options.key !== undefined && keys.includes(options.key)) return;
          if (options.key !== undefined && keys.length >= APPLIED_LOG_KEYS_MAX) {
            throw new Error(
              "Too many log lines are waiting to be confirmed; this one is tried again later.",
            );
          }
          const log = [...(base.log ?? [])];
          const last = log.length ? log[log.length - 1] : undefined;
          if (
            options.coalesce &&
            last &&
            last.outcome === entry.outcome &&
            entry.at - last.at < 60_000
          ) {
            log[log.length - 1] = { ...last, repeats: (last.repeats ?? 0) + 1 };
          } else {
            log.push(entry);
          }
          stored[id] = {
            ...base,
            log: log.slice(-SCHEDULED_TASK_LINK_LIMITS.log),
            ...(options.key !== undefined ? { appliedLogKeys: [...keys, options.key] } : {}),
          };
        });
      });
    },

    /**
     * The link's recent calls, newest first, whether it has a link at all and
     * whether it needs a new one. Read-only: an open task panel polls it.
     */
    async linkState(
      id: string,
    ): Promise<{ hasLink: boolean; needsNewLink: boolean; log: TaskLinkLogEntry[] } | undefined> {
      const task = (await dependencies.tasks()).find((candidate) => candidate.id === id);
      if (!task || !isTriggerTask(task)) return undefined;
      const book = parseBook(books(await dependencies.persistence.load())[id]);
      const link = task.trigger.kind === "webhook" && book?.tokenHash !== undefined;
      return {
        hasLink: link,
        needsNewLink: link && book?.needsNewLink === true,
        log: [...(book?.log ?? [])].reverse(),
      };
    },

    /**
     * A save after Find sources binds the task's exact source. A new source
     * starts over: a fresh baseline, checked right away.
     */
    setConnectorSource(id: string, source: TaskConnectorSource): Promise<boolean> {
      return serial(async () => {
        const routine = (await load()).get(id);
        if (!routine || routine.task.trigger.kind !== "connector") return false;
        await dependencies.persistence.update((draft) => {
          const stored = books(draft);
          const base = parseBook(stored[id]);
          if (!base) return;
          const { held: _held, running: _running, ...rest } = base;
          stored[id] = {
            ...rest,
            connector: structuredClone(source),
            watch: { failures: 0, nextCheckAt: dependencies.now() },
          };
        });
        ephemeralWatchChecks.delete(id);
        watchPersistedAt.delete(id);
        return true;
      });
    },

    /** Persist any unpersisted in-memory heartbeat watch timestamps on shutdown. */
    flush(): Promise<void> {
      return serial(async () => {
        if (ephemeralWatchChecks.size === 0) return;
        await load();
        if (ephemeralWatchChecks.size === 0) return;
        const now = dependencies.now();
        const flushedIds: string[] = [];
        await dependencies.persistence.update((draft) => {
          const record =
            draft && typeof draft === "object" && !Array.isArray(draft)
              ? (draft as Record<string, unknown>)
              : {};
          const stored = books(record);
          let changed = false;
          for (const [id, cached] of ephemeralWatchChecks) {
            const base = parseBook(stored[id]);
            if (
              !base ||
              !base.watch ||
              base.fingerprint !== cached.fingerprint ||
              base.watch.lastResult !== "no_change" ||
              base.watch.lastCheckAt !== cached.baseLastCheckAt ||
              base.watch.nextCheckAt !== cached.baseNextCheckAt
            ) {
              continue;
            }
            stored[id] = {
              ...base,
              watch: {
                ...base.watch,
                ...(cached.lastCheckAt !== undefined ? { lastCheckAt: cached.lastCheckAt } : {}),
                ...(cached.nextCheckAt !== undefined ? { nextCheckAt: cached.nextCheckAt } : {}),
              },
            };
            flushedIds.push(id);
            changed = true;
          }
          if (changed) {
            record.version = 1;
            record.tasks = stored;
          }
        });
        ephemeralWatchChecks.clear();
        for (const id of flushedIds) watchPersistedAt.set(id, now);
      });
    },

    /** One more finished script check, for `AIDEN_CHECK_RUNS`. */
    countCheckRun(id: string): Promise<void> {
      return serial(async () => {
        await dependencies.persistence.update((draft) => {
          const stored = books(draft);
          const base = parseBook(stored[id]);
          if (base) stored[id] = { ...base, checkRuns: base.checkRuns + 1 };
        });
      });
    },

    /** Persisted codemode JSON state, run count, bounded last logs, and MCP event cursor for one task. */
    getCodemodeState(taskId: string): Promise<CodemodeStateSnapshot | undefined> {
      return serial(async () => {
        const routine = (await load()).get(taskId);
        if (!routine) return undefined;
        return {
          state:
            routine.codemodeState !== undefined
              ? structuredClone(routine.codemodeState)
              : undefined,
          runs: routine.codemodeRuns ?? 0,
          ...(routine.codemodeLastLogs !== undefined ? { lastLogs: routine.codemodeLastLogs } : {}),
          ...(routine.eventCursor !== undefined ? { eventCursor: routine.eventCursor } : {}),
        };
      });
    },

    /**
     * Transactionally commits codemode JSON state (<= 32 KiB), run count, bounded
     * logs (<= 4 KiB), and/or MCP event cursor for a task.
     */
    commitCodemodeState(taskId: string, patch: CodemodeStateCommitPatch): Promise<boolean> {
      return serial(async () => {
        const routine = (await load()).get(taskId);
        if (!routine) return false;
        const shouldUpdateState =
          patch.hasState === true || (patch.hasState === undefined && "state" in patch);
        let nextState: unknown;
        if (shouldUpdateState) {
          const normalized = normalizeCodemodeState(patch.state);
          if (!normalized.ok) {
            throw new Error("Codemode state must be JSON under 32 KB.");
          }
          nextState = normalized.value;
        }
        const nextLogs =
          patch.lastLogs !== undefined
            ? capUtf8Bytes(
                typeof patch.lastLogs === "string" ? patch.lastLogs : patch.lastLogs.join("\n"),
                CODEMODE_LAST_LOGS_MAX_BYTES,
              )
            : undefined;
        const hasCursor = "eventCursor" in patch && patch.eventCursor !== undefined;
        const nextCursor = hasCursor ? normalizeEventCursor(patch.eventCursor) : undefined;
        if (hasCursor && nextCursor === undefined) {
          throw new Error("Invalid MCP event cursor.");
        }

        let committed = false;
        await dependencies.persistence.update((draft) => {
          const record =
            draft && typeof draft === "object" && !Array.isArray(draft)
              ? (draft as Record<string, unknown>)
              : {};
          const stored = books(record);
          const base = parseBook(stored[taskId]);
          if (!base) return;
          if (patch.expectedRevision !== undefined && base.revision !== patch.expectedRevision) {
            return;
          }
          const nextBook: TaskTriggerBook = { ...base };
          if (shouldUpdateState) {
            if (nextState === undefined) delete nextBook.codemodeState;
            else nextBook.codemodeState = nextState;
          }
          if (patch.runs !== undefined) {
            if (!finite(patch.runs)) throw new Error("Invalid codemode run count.");
            nextBook.codemodeRuns = patch.runs;
          } else if (patch.incrementRuns) {
            nextBook.codemodeRuns = (base.codemodeRuns ?? 0) + 1;
          }
          if (nextLogs !== undefined) {
            nextBook.codemodeLastLogs = nextLogs;
          }
          if (hasCursor) {
            nextBook.eventCursor = nextCursor ?? null;
          }
          stored[taskId] = nextBook;
          record.version = 1;
          record.tasks = stored;
          committed = true;
        });
        return committed;
      });
    },

    /** Every enabled `mcp_event` trigger routine, reconciled with saved tasks. */
    listActiveMcpEvents(): Promise<TaskTriggerRoutine[]> {
      return serial(async () =>
        [...(await load()).values()].filter(
          (routine) => routine.enabled && routine.task.trigger.kind === "mcp_event",
        ),
      );
    },

    /** Every enabled codemode watch trigger routine, reconciled with saved tasks. */
    listActiveCodemodeWatches(): Promise<TaskTriggerRoutine[]> {
      return serial(async () =>
        [...(await load()).values()].filter(
          (routine) =>
            routine.enabled &&
            routine.task.trigger.kind === "watch" &&
            routine.task.trigger.source.type === "codemode",
        ),
      );
    },
  } satisfies EventRoutineStore<TaskTriggerRoutine> & Record<string, unknown>;
}

export type ScheduledTaskTriggerStore = ReturnType<typeof createScheduledTaskTriggerStore>;
