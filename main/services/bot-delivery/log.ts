// The per-Bot delivery log: one durable row for every Bot message the person
// can hear about (routine results today; issues, proposals and digests next).
// The phone feed reads this log instead of projecting `schedule-runs.json`, so
// what the Mac got is what the phones see.
//
// Rows live beside the Bot's session in `<profile>/bots/<dir>/deliveries.json`,
// newest first, at most 200 per Bot. Writes are atomic and serialized per Bot,
// the same way the routine notes are kept. A row is stamped once it went out,
// so a retry never sends it twice; a suppressed row
// stays for the record but never reaches a person.

import { randomUUID } from "node:crypto";
import { promises as fs, type BigIntStats } from "node:fs";
import type { FileHandle } from "node:fs/promises";
import path from "node:path";
import { botSessionDirectory, createKeyedSerial } from "../bot-routine-notes.js";
import { botIdFromDirectoryName } from "../bot-runtime/harness-host.js";
import { writeFileAtomic } from "../durable-fs.js";
import { mapWithConcurrency } from "../../shared/concurrency.js";
import { isRecord } from "../../shared/guards.js";

export const BOT_DELIVERIES_FILE = "deliveries.json";
/** Newest rows kept per Bot; older rows fall off as new ones arrive. */
export const BOT_DELIVERIES_MAX = 200;
/** Bounded parallel fan-out across per-Bot delivery files. */
const BOT_DELIVERY_SCAN_CONCURRENCY = 16;
/** Hard ceiling on cached Bots in memory (also pruned to active Bots on sweeps). */
const BOT_DELIVERY_CACHE_MAX_BOTS = 512;
export class BotDeliveryHistoryFullError extends Error {
  constructor() {
    super(
      "Pending peer deliveries fill this Bot’s delivery history. No owed result was discarded.",
    );
    this.name = "BotDeliveryHistoryFullError";
  }
}
/** The most peer roots one stored row may carry; a row over this does not load. */
const BOT_DELIVERY_PEER_ROOTS_MAX = 200;
/** The phone feed serves at most this many due rows, newest first. */
export const BOT_DELIVERIES_DUE_MAX = 100;

export type BotDeliveryClass =
  | "bot_message"
  | "routine_result"
  | "peer_result"
  | "issue"
  | "proposal"
  | "digest";

export interface BotDeliveryRow {
  id: string;
  botId: string;
  class: BotDeliveryClass;
  /** Persisted phone audience gate; survives issue-store retention. */
  requiredCapability?: "bot:access-requests";
  /** Stable key one Bot delivers by; a repeat is the same message. */
  dedupeKey: string;
  title: string;
  body: string;
  routineId?: string;
  requestId?: string;
  /** What the phone feed shows. */
  status: "succeeded" | "failed" | "info";
  createdAt: number;
  /** The row may reach the person (and their phones) from this time on. */
  deliverAfter: number;
  /** When the flush actually released a held row for phone cursors. */
  releasedAt?: number;
  /** Kept for the record only: a suppressed row never reaches a person. */
  suppressed?: boolean;
  /** When the Mac banner went out; unset while it is still owed. */
  sentAt?: number;
  /** Sent inside one "While you were away" digest: the group counts as one notification. */
  coveredBy?: string;
  /**
   * Kept for the record, never a banner or phone alert: the routine's
   * notifications are off or the issue is only a heads-up.
   */
  quiet?: boolean;
  /**
   * The Bot's chat was focused on the desktop when the message arrived, so the
   * redundant desktop banner was skipped while keeping the row visible to
   * paired phone feeds.
   */
  bannerSuppressed?: boolean;
  /** Display-only roots whose original owner must still exist before delayed delivery. */
  peerRootIds?: string[];
  /** Protected publication proofs were settled before this log row may be pruned. */
  peerSettledAt?: number;
}

export interface BotDeliveryLog {
  /** Dedupes by `(botId, dedupeKey)`; a repeat returns the stored row. */
  /**
   * `stampNow`: an immediate row takes its time inside the write, so a phone
   * that read the feed while the gate was deciding can't step past it.
   */
  append(
    row: Omit<BotDeliveryRow, "id"> & { stampNow?: boolean },
    publication?: { assertCurrent(): Promise<void> },
  ): Promise<{ row: BotDeliveryRow; created: boolean }>;
  /** The row already stored under this key, if any. */
  find(botId: string, dedupeKey: string): Promise<BotDeliveryRow | undefined>;
  /** Rows due at `now`, newest first, at most 100. `since` is exclusive. */
  due(since: number | undefined, now: number): Promise<BotDeliveryRow[]>;
  /** Makes held rows visible, or stops them when the day's budget is spent. */
  releaseHeld(
    botId: string,
    ids: readonly string[],
    at: number,
    suppressed: ReadonlySet<string>,
    publication?: { assertCurrent(): Promise<void> },
  ): Promise<void>;
  /** Records that the row went out; keeps the first time. */
  markSent(
    botId: string,
    id: string,
    at: number,
    publication?: { assertCurrent(): Promise<void> },
  ): Promise<void>;
  /**
   * Ties more peer roots to a note that is still owed, so they wait for
   * it. A note that went out owes nothing and is left alone. Refuses a root the
   * stored row could not hold, since a row over the limit would not load back.
   */
  addPeerRoots(
    botId: string,
    id: string,
    roots: readonly string[],
    publication?: { assertCurrent(): Promise<void> },
  ): Promise<void>;
  settlePeerReferences(
    botId: string,
    id: string,
    apply: (facts: { settled: string[]; pending: string[] }) => Promise<void>,
    at: number,
  ): Promise<void>;
  forgetBot(botId: string): Promise<void>;
  /** Every row this Bot kept, newest first. */
  list(botId: string): Promise<BotDeliveryRow[]>;
  /**
   * Non-mutating read of this Bot's cached rows, newest first. Callers MUST NOT
   * mutate returned rows or arrays; prefer `list()` unless reading in a hot loop.
   */
  listReadonly?(botId: string): Promise<readonly BotDeliveryRow[]>;
  /** Bots that have a delivery log. */
  botIds(): Promise<string[]>;
  /** These rows went out inside one digest, sent at `at`. */
  markCovered(
    botId: string,
    ids: readonly string[],
    digestId: string,
    at: number,
    publication?: { assertCurrent(): Promise<void> },
  ): Promise<void>;
}

const CLASSES: ReadonlySet<string> = new Set<BotDeliveryClass>([
  "bot_message",
  "routine_result",
  "peer_result",
  "issue",
  "proposal",
  "digest",
]);
const STATUSES: ReadonlySet<string> = new Set<BotDeliveryRow["status"]>([
  "succeeded",
  "failed",
  "info",
]);

function timestamp(value: unknown): number | undefined {
  return typeof value === "number" && Number.isFinite(value) && value >= 0 ? value : undefined;
}

function optionalText(value: unknown, limit: number): string | undefined {
  return typeof value === "string" && value.length > 0 && value.length <= limit ? value : undefined;
}

/** An absent optional timestamp, or null when one is present but unusable. */
function optionalTimestamp(value: unknown): number | null | undefined {
  if (value === undefined) return undefined;
  return timestamp(value) ?? null;
}

/** One stored row, or undefined when it is not the current shape. */
function parseRow(value: unknown, botId: string): BotDeliveryRow | undefined {
  if (!isRecord(value)) return undefined;
  const id = optionalText(value.id, 160);
  const dedupeKey = optionalText(value.dedupeKey, 400);
  const title = optionalText(value.title, 200);
  const createdAt = timestamp(value.createdAt);
  const deliverAfter = timestamp(value.deliverAfter);
  if (value.botId !== botId || id === undefined || dedupeKey === undefined || title === undefined)
    return undefined;
  if (typeof value.class !== "string" || !CLASSES.has(value.class)) return undefined;
  if (typeof value.status !== "string" || !STATUSES.has(value.status)) return undefined;
  if (typeof value.body !== "string" || createdAt === undefined || deliverAfter === undefined)
    return undefined;
  if (
    value.requiredCapability !== undefined &&
    (value.requiredCapability !== "bot:access-requests" || value.class !== "issue")
  )
    return undefined;
  const routineId = optionalText(value.routineId, 160);
  const requestId = optionalText(value.requestId, 160);
  const suppressed = value.suppressed === true;
  // Older releases stamped the banner apart from `sentAt`; a shown banner is never owed again.
  const sentAt = optionalTimestamp(value.sentAt ?? value.macSentAt);
  const peerSettledAt = optionalTimestamp(value.peerSettledAt);
  if (sentAt === null || peerSettledAt === null) return undefined;
  const coveredBy = optionalText(value.coveredBy, 160);
  const quiet = value.quiet === true;
  const bannerSuppressed = value.bannerSuppressed === true;
  const peerRootIds = value.peerRootIds;
  if (
    peerRootIds !== undefined &&
    (!Array.isArray(peerRootIds) ||
      peerRootIds.length > BOT_DELIVERY_PEER_ROOTS_MAX ||
      peerRootIds.some((id) => typeof id !== "string" || !/^[-A-Za-z0-9._:]{1,160}$/u.test(id)))
  )
    return undefined;
  return {
    id,
    botId,
    class: value.class as BotDeliveryClass,
    ...(value.requiredCapability === "bot:access-requests"
      ? { requiredCapability: "bot:access-requests" as const }
      : {}),
    dedupeKey,
    title,
    body: value.body,
    ...(routineId !== undefined ? { routineId } : {}),
    ...(requestId !== undefined ? { requestId } : {}),
    status: value.status as BotDeliveryRow["status"],
    createdAt,
    deliverAfter,
    ...(suppressed ? { suppressed: true } : {}),
    ...(timestamp(value.releasedAt) !== undefined
      ? { releasedAt: value.releasedAt as number }
      : {}),
    ...(sentAt !== undefined ? { sentAt } : {}),
    ...(peerSettledAt !== undefined ? { peerSettledAt } : {}),
    ...(coveredBy !== undefined ? { coveredBy } : {}),
    ...(quiet ? { quiet: true } : {}),
    ...(bannerSuppressed ? { bannerSuppressed: true } : {}),
    ...(peerRootIds ? { peerRootIds: [...peerRootIds] as string[] } : {}),
  };
}

/** Every row this Bot kept; unreadable or malformed content reads as no rows. */
function parseFile(text: string, botId: string): BotDeliveryRow[] {
  let parsed: unknown;
  try {
    parsed = JSON.parse(text);
  } catch {
    return [];
  }
  if (!Array.isArray(parsed)) return [];
  return parsed
    .map((row) => parseRow(row, botId))
    .filter((row): row is BotDeliveryRow => row !== undefined)
    .slice(0, BOT_DELIVERIES_MAX);
}

/** Already delivered rows from older releases retain their original feed cursor. */
export function deliveryVisibleAt(row: BotDeliveryRow): number | undefined {
  if (row.releasedAt !== undefined) return row.releasedAt;
  if (row.deliverAfter <= row.createdAt || row.sentAt !== undefined) return row.deliverAfter;
  return undefined;
}

interface DeliveryFileStamp {
  dev: bigint;
  ino: bigint;
  size: bigint;
  mtimeNs: bigint;
  ctimeNs: bigint;
}

interface DeliveryCacheEntry {
  filePath: string;
  stamp: DeliveryFileStamp;
  rows: readonly BotDeliveryRow[];
}

function stampOf(stat: BigIntStats): DeliveryFileStamp {
  return {
    dev: stat.dev,
    ino: stat.ino,
    size: stat.size,
    mtimeNs: stat.mtimeNs,
    ctimeNs: stat.ctimeNs,
  };
}

function sameStamp(left: DeliveryFileStamp, right: BigIntStats): boolean {
  return (
    left.dev === right.dev &&
    left.ino === right.ino &&
    left.size === right.size &&
    left.mtimeNs === right.mtimeNs &&
    left.ctimeNs === right.ctimeNs
  );
}

function cloneRow(row: BotDeliveryRow): BotDeliveryRow {
  return row.peerRootIds ? { ...row, peerRootIds: [...row.peerRootIds] } : { ...row };
}

const compareDeliveryId = new Intl.Collator().compare;

export function createBotDeliveryLog(options: {
  profileDir(): string;
  now?(): number;
}): BotDeliveryLog {
  const now = options.now ?? Date.now;
  const serial = createKeyedSerial();
  /** Deleted Bots: a delivery still in flight must not bring their file back. */
  const forgotten = new Set<string>();
  /** Per-Bot `stat`-validated cache so phone polls and flushes skip disk reads when unchanged. */
  const cache = new Map<string, DeliveryCacheEntry>();
  /** Monotonic mutation counter so unserialized reads cannot overwrite a newer save or forget. */
  let mutationGeneration = 0;
  const fileOf = (botId: string) =>
    path.join(botSessionDirectory(options.profileDir(), botId), BOT_DELIVERIES_FILE);

  function setCached(botId: string, entry: DeliveryCacheEntry): void {
    if (cache.has(botId)) {
      cache.delete(botId);
    } else if (cache.size >= BOT_DELIVERY_CACHE_MAX_BOTS) {
      const oldest = cache.keys().next().value;
      if (oldest !== undefined) cache.delete(oldest);
    }
    cache.set(botId, entry);
  }

  async function loadReadonly(botId: string): Promise<readonly BotDeliveryRow[]> {
    const filePath = fileOf(botId);
    const cached = cache.get(botId);
    if (cached && cached.filePath === filePath) {
      try {
        const stat = await fs.stat(filePath, { bigint: true });
        if (sameStamp(cached.stamp, stat)) return cached.rows;
      } catch (error) {
        if ((error as NodeJS.ErrnoException).code === "ENOENT") {
          cache.delete(botId);
          return [];
        }
        throw error;
      }
    }
    const readGen = mutationGeneration;
    let handle: FileHandle;
    try {
      handle = await fs.open(filePath, "r");
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") {
        cache.delete(botId);
        return [];
      }
      throw error;
    }
    let stat: BigIntStats;
    let text: string;
    try {
      stat = await handle.stat({ bigint: true });
      text = await handle.readFile("utf8");
    } finally {
      await handle.close();
    }
    const rows = parseFile(text, botId);
    if (mutationGeneration === readGen && !forgotten.has(botId)) {
      setCached(botId, { filePath, stamp: stampOf(stat), rows });
    }
    return rows;
  }

  async function load(botId: string): Promise<BotDeliveryRow[]> {
    return (await loadReadonly(botId)).map(cloneRow);
  }

  async function save(
    botId: string,
    rows: BotDeliveryRow[],
    publication?: { assertCurrent(): Promise<void> },
  ): Promise<void> {
    await publication?.assertCurrent();
    const target = fileOf(botId);
    const serialized = JSON.stringify(rows);
    mutationGeneration += 1;
    try {
      await writeFileAtomic(target, serialized, {
        mode: 0o600,
        mkdirMode: 0o700,
        beforePublish: async () => {
          await publication?.assertCurrent();
        },
      });
    } catch (error) {
      cache.delete(botId);
      throw error;
    }
    mutationGeneration += 1;
    try {
      const stat = await fs.stat(target, { bigint: true });
      setCached(botId, {
        filePath: target,
        stamp: stampOf(stat),
        rows: parseFile(serialized, botId),
      });
    } catch {
      cache.delete(botId);
    }
  }

  return {
    append(input, publication) {
      return serial(input.botId, async () => {
        await publication?.assertCurrent();
        if (forgotten.has(input.botId)) {
          // Answered as already delivered, so nothing is sent or written.
          const { stampNow: _stamp, ...fields } = input;
          return { row: { ...fields, id: "forgotten", sentAt: now() }, created: false };
        }
        const rows = await load(input.botId);
        const existing = rows.find((row) => row.dedupeKey === input.dedupeKey);
        if (existing) return { row: existing, created: false };
        const { stampNow, ...fields } = input;
        const createdAt = stampNow || !Number.isFinite(fields.createdAt) ? now() : fields.createdAt;
        const row: BotDeliveryRow = {
          id: randomUUID(),
          ...fields,
          createdAt,
          deliverAfter:
            stampNow || !Number.isFinite(fields.deliverAfter) ? createdAt : fields.deliverAfter,
        };
        const next = [row, ...rows];
        while (next.length > BOT_DELIVERIES_MAX) {
          let index = next.length - 1;
          while (index > 0) {
            const candidate = next[index]!;
            if (
              !(
                (candidate.class === "peer_result" || (candidate.peerRootIds?.length ?? 0) > 0) &&
                (candidate.peerSettledAt === undefined ||
                  (candidate.sentAt === undefined &&
                    candidate.suppressed !== true &&
                    candidate.quiet !== true &&
                    candidate.bannerSuppressed !== true))
              )
            )
              break;
            index--;
          }
          if (index < 1) throw new BotDeliveryHistoryFullError();
          next.splice(index, 1);
        }
        await save(input.botId, next, publication);
        return { row: cloneRow(row), created: true };
      });
    },

    async find(botId, dedupeKey) {
      const found = (await loadReadonly(botId)).find((row) => row.dedupeKey === dedupeKey);
      return found ? cloneRow(found) : undefined;
    },

    async due(since, at) {
      const ids = await botIds();
      if (cache.size > 0) {
        const active = new Set(ids);
        for (const cachedBotId of cache.keys()) {
          if (!active.has(cachedBotId)) cache.delete(cachedBotId);
        }
      }
      const perBot = await mapWithConcurrency(ids, BOT_DELIVERY_SCAN_CONCURRENCY, async (botId) => {
        const rows = await serial(botId, () => loadReadonly(botId));
        const matched: BotDeliveryRow[] = [];
        for (const row of rows) {
          // A suppressed row is kept for the record, never for a person.
          if (row.suppressed === true) continue;
          const visibleAt = deliveryVisibleAt(row);
          if (visibleAt === undefined || visibleAt > at) continue;
          if (since !== undefined && visibleAt <= since) continue;
          matched.push(row);
        }
        return matched;
      });
      const due: BotDeliveryRow[] = [];
      for (const rows of perBot) {
        for (const row of rows) due.push(row);
      }
      if (due.length > BOT_DELIVERIES_DUE_MAX) {
        // Primary key is numeric `createdAt`; filter out rows strictly older
        // than the K-th timestamp before running locale collation on ties.
        due.sort((a, b) => b.createdAt - a.createdAt);
        const cutoff = due[BOT_DELIVERIES_DUE_MAX - 1]!.createdAt;
        let end = BOT_DELIVERIES_DUE_MAX;
        while (end < due.length && due[end]!.createdAt >= cutoff) end += 1;
        due.length = end;
      }
      due.sort((a, b) => b.createdAt - a.createdAt || compareDeliveryId(a.id, b.id));
      return due.slice(0, BOT_DELIVERIES_DUE_MAX).map(cloneRow);
    },

    releaseHeld(botId, ids, at, suppressed, publication) {
      return serial(botId, async () => {
        if (forgotten.has(botId)) return;
        const wanted = new Set(ids);
        const rows = await load(botId);
        const releasedAt = Math.max(at, now());
        await save(
          botId,
          rows.map((row) =>
            wanted.has(row.id) && deliveryVisibleAt(row) === undefined
              ? { ...row, releasedAt, ...(suppressed.has(row.id) && { suppressed: true }) }
              : row,
          ),
          publication,
        );
      });
    },

    markSent(botId, id, at, publication) {
      return serial(botId, async () => {
        if (forgotten.has(botId)) return;
        const rows = await load(botId);
        const index = rows.findIndex((row) => row.id === id);
        if (index < 0) return;
        const row = rows[index]!;
        if (row.sentAt !== undefined) return;
        const next = [...rows];
        next[index] = { ...row, sentAt: at };
        await save(botId, next, publication);
      });
    },

    addPeerRoots(botId, id, roots, publication) {
      return serial(botId, async () => {
        if (forgotten.has(botId)) return;
        const rows = await load(botId);
        const index = rows.findIndex((row) => row.id === id);
        if (index < 0) return;
        const row = rows[index]!;
        if (row.sentAt !== undefined) return;
        const known = row.peerRootIds ?? [];
        const merged = [...new Set([...known, ...roots])];
        if (merged.length === known.length) return;
        if (merged.length > BOT_DELIVERY_PEER_ROOTS_MAX) throw new BotDeliveryHistoryFullError();
        const next = [...rows];
        next[index] = { ...row, peerRootIds: merged };
        await save(botId, next, publication);
      });
    },

    settlePeerReferences(botId, id, apply, at) {
      return serial(botId, async () => {
        if (forgotten.has(botId)) return;
        const rows = await load(botId),
          target = rows.find((row) => row.id === id);
        if (!target || target.peerSettledAt !== undefined) return;
        const roots = (row: BotDeliveryRow) =>
            row.peerRootIds ??
            (row.class === "peer_result" && row.requestId ? [row.requestId] : []),
          targetRoots = roots(target);
        if (!targetRoots.length) return;
        const sentDigestKeys = new Set<string>();
        for (const row of rows) {
          if (row.sentAt !== undefined) sentDigestKeys.add(row.dedupeKey);
        }
        const complete = (row: BotDeliveryRow) =>
          row.peerSettledAt !== undefined ||
          row.quiet === true ||
          row.bannerSuppressed === true ||
          row.suppressed === true ||
          (row.sentAt !== undefined && (!row.coveredBy || sentDigestKeys.has(row.coveredBy)));
        const settled = targetRoots.filter((root) =>
            rows.filter((row) => roots(row).includes(root)).every(complete),
          ),
          pending = targetRoots.filter((root) => !settled.includes(root));
        // The protected status and row markers are one serialized decision about
        // the complete current reference set, not a count or a caller snapshot.
        await apply({ settled, pending });
        const eligible = new Set(settled);
        let changed = false;
        for (const row of rows) {
          const refs = roots(row);
          if (
            row.peerSettledAt === undefined &&
            refs.length &&
            refs.every((root) => eligible.has(root)) &&
            complete(row)
          ) {
            row.peerSettledAt = at;
            changed = true;
          }
        }
        if (changed) await save(botId, rows);
      });
    },

    forgetBot(botId) {
      forgotten.add(botId);
      mutationGeneration += 1;
      cache.delete(botId);
      return serial(botId, async () => {
        mutationGeneration += 1;
        cache.delete(botId);
        await fs.rm(fileOf(botId), { force: true });
        cache.delete(botId);
      });
    },

    list: (botId) => load(botId),
    listReadonly: (botId) => loadReadonly(botId),
    botIds,
    markCovered(botId, ids, digestId, at, publication) {
      return serial(botId, async () => {
        if (forgotten.has(botId)) return;
        const wanted = new Set(ids);
        const rows = await load(botId);
        await save(
          botId,
          rows.map((row) =>
            wanted.has(row.id)
              ? {
                  ...row,
                  sentAt: row.sentAt ?? at,
                  coveredBy: digestId,
                }
              : row,
          ),
          publication,
        );
      });
    },
  };

  async function botIds(): Promise<string[]> {
    const root = path.join(options.profileDir(), "bots");
    const entries = await fs.readdir(root, { withFileTypes: true }).catch((error: unknown) => {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") return undefined;
      throw error;
    });
    if (!entries) return [];
    const ids: string[] = [];
    const unknownType: Array<{ name: string; botId: string }> = [];
    for (const entry of entries) {
      const name = entry.name;
      // Locks and staging names contain a dot; only Bot directories count.
      if (name.startsWith(".")) continue;
      const botId = botIdFromDirectoryName(name);
      if (botId === null) continue;
      if (entry.isDirectory()) {
        ids.push(botId);
      } else if (
        !entry.isSymbolicLink() &&
        !entry.isFile() &&
        !entry.isFIFO() &&
        !entry.isSocket() &&
        !entry.isBlockDevice() &&
        !entry.isCharacterDevice()
      ) {
        // Fallback for filesystems where readdir returns DT_UNKNOWN.
        unknownType.push({ name, botId });
      }
    }
    if (unknownType.length > 0) {
      const resolved = await mapWithConcurrency(
        unknownType,
        BOT_DELIVERY_SCAN_CONCURRENCY,
        async (entry) => {
          const stat = await fs.lstat(path.join(root, entry.name)).catch(() => null);
          return stat?.isDirectory() ? entry.botId : null;
        },
      );
      for (const botId of resolved) {
        if (botId !== null) ids.push(botId);
      }
    }
    return ids;
  }
}
