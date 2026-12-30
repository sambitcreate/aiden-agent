import { PeerTransportError } from "./peer-transport.js";
import { clipPendingAttentionSummary } from "../../renderer/shared/chat-pending-attention.js";
import type {
  PeerFeedRow,
  PeerHostFeedChange,
  PeerHostFeedSnapshot,
  PeerRunEvent,
  PeerRunState,
} from "../../renderer/shared/peer-host.js";

/** At most this many chats are kept per host; the oldest by `updatedAt` go first. */
export const PEER_FEED_MAX_CHATS = 2_000;
export const PEER_FEED_MAX_WORKSPACES = 500;
export const PEER_FEED_MAX_BOTS = 500;
export const PEER_FEED_MAX_RUNS = 2_000;

const ROW_ID = /^[A-Za-z0-9._:-]{1,160}$/u;
const EPOCH = /^[A-Za-z0-9_-]{1,64}$/u;
const RUN_STATE = /^[a-z_]{1,32}$/u;

function malformed(): never {
  throw new PeerTransportError("invalid_response");
}

function row(value: unknown): PeerFeedRow {
  if (!value || typeof value !== "object" || Array.isArray(value)) malformed();
  const id = (value as { id?: unknown }).id;
  if (typeof id !== "string" || !ROW_ID.test(id)) malformed();
  return value as PeerFeedRow;
}

function rows(value: unknown): PeerFeedRow[] {
  if (!Array.isArray(value)) malformed();
  return value.map(row);
}

function runState(value: unknown): PeerRunState {
  if (!value || typeof value !== "object" || Array.isArray(value)) malformed();
  const { chatId, runId, state, unread, attentionSummary } = value as Record<string, unknown>;
  if (
    typeof chatId !== "string" ||
    !ROW_ID.test(chatId) ||
    typeof runId !== "string" ||
    !ROW_ID.test(runId) ||
    typeof state !== "string" ||
    !RUN_STATE.test(state) ||
    typeof unread !== "boolean"
  )
    malformed();
  // Revision 50: a summary that is not bounded text is left out rather than refusing the frame.
  const summary =
    typeof attentionSummary === "string" ? clipPendingAttentionSummary(attentionSummary) : "";
  return { chatId, runId, state, unread, ...(summary ? { attentionSummary: summary } : {}) };
}

function updatedAt(item: PeerFeedRow): number {
  const value = Date.parse(String(item.updatedAt ?? ""));
  return Number.isFinite(value) ? value : 0;
}

interface EvictionEntry {
  id: string;
  ts: number;
}

/** True when `left` is older than `right` and should be evicted first. */
function isOlderEntry(left: EvictionEntry, right: EvictionEntry): boolean {
  return left.ts < right.ts || (left.ts === right.ts && left.id > right.id);
}

/** Indexed binary min-heap keyed by chat id for O(log N) oldest-chat eviction. */
class ChatEvictionHeap {
  private readonly entries: EvictionEntry[] = [];
  private readonly indexById = new Map<string, number>();

  static fromMap(summaries: ReadonlyMap<string, PeerFeedRow>): ChatEvictionHeap {
    const heap = new ChatEvictionHeap();
    let index = 0;
    for (const [id, item] of summaries) {
      heap.entries.push({ id, ts: updatedAt(item) });
      heap.indexById.set(id, index);
      index += 1;
    }
    heap.heapify();
    return heap;
  }

  static fromTimestamps(timestamps: ReadonlyMap<string, number>): ChatEvictionHeap {
    const heap = new ChatEvictionHeap();
    let index = 0;
    for (const [id, ts] of timestamps) {
      heap.entries.push({ id, ts });
      heap.indexById.set(id, index);
      index += 1;
    }
    heap.heapify();
    return heap;
  }

  upsert(id: string, ts: number): void {
    const existing = this.indexById.get(id);
    if (existing !== undefined) {
      const prevTs = this.entries[existing].ts;
      if (prevTs === ts) return;
      this.entries[existing].ts = ts;
      if (ts < prevTs) this.siftUp(existing);
      else this.siftDown(existing);
      return;
    }
    const index = this.entries.length;
    this.entries.push({ id, ts });
    this.indexById.set(id, index);
    this.siftUp(index);
  }

  delete(id: string): void {
    const index = this.indexById.get(id);
    if (index === undefined) return;
    this.indexById.delete(id);
    const last = this.entries.pop()!;
    if (index < this.entries.length) {
      this.entries[index] = last;
      this.indexById.set(last.id, index);
      if (!this.siftUp(index)) this.siftDown(index);
    }
  }

  popOldest(): EvictionEntry | undefined {
    const oldest = this.entries[0];
    if (!oldest) return undefined;
    this.indexById.delete(oldest.id);
    const last = this.entries.pop()!;
    if (this.entries.length > 0) {
      this.entries[0] = last;
      this.indexById.set(last.id, 0);
      this.siftDown(0);
    }
    return oldest;
  }

  private heapify(): void {
    for (let i = (this.entries.length >> 1) - 1; i >= 0; i -= 1) {
      this.siftDown(i);
    }
  }

  private siftUp(start: number): boolean {
    let index = start;
    const entry = this.entries[index];
    while (index > 0) {
      const parentIndex = (index - 1) >> 1;
      const parent = this.entries[parentIndex];
      if (!isOlderEntry(entry, parent)) break;
      this.entries[index] = parent;
      this.indexById.set(parent.id, index);
      index = parentIndex;
    }
    if (index !== start) {
      this.entries[index] = entry;
      this.indexById.set(entry.id, index);
      return true;
    }
    return false;
  }

  private siftDown(start: number): void {
    let index = start;
    const length = this.entries.length;
    const entry = this.entries[index];
    while (true) {
      const left = index * 2 + 1;
      if (left >= length) break;
      const right = left + 1;
      let smallest = left;
      if (right < length && isOlderEntry(this.entries[right], this.entries[left])) {
        smallest = right;
      }
      if (!isOlderEntry(this.entries[smallest], entry)) break;
      const child = this.entries[smallest];
      this.entries[index] = child;
      this.indexById.set(child.id, index);
      index = smallest;
    }
    if (index !== start) {
      this.entries[index] = entry;
      this.indexById.set(entry.id, index);
    }
  }
}

interface DecoratedChat {
  item: PeerFeedRow;
  ts: number;
}

/** Newest-first ordering by `updatedAt`, ties by id so eviction is deterministic. */
function compareDecoratedNewestFirst(left: DecoratedChat, right: DecoratedChat): number {
  return (
    right.ts - left.ts || (left.item.id < right.item.id ? -1 : left.item.id > right.item.id ? 1 : 0)
  );
}

function capChatsWithTimestamps(items: PeerFeedRow[]): DecoratedChat[] {
  const decorated: DecoratedChat[] = items.map((item) => ({ item, ts: updatedAt(item) }));
  decorated.sort(compareDecoratedNewestFirst);
  return decorated.slice(0, PEER_FEED_MAX_CHATS);
}

interface PendingSnapshot {
  epoch: string;
  sequence: number;
  summaries: PeerFeedRow[];
  workspaces: PeerFeedRow[];
  bots: PeerFeedRow[];
}

/**
 * The bounded, last-known projection of one host's `/host/events` feed.
 * Pure: it consumes validated envelopes and returns the changes to broadcast.
 */
export class PeerHostFeedCache {
  epoch: string | null = null;
  sequence = 0;
  stale = false;
  private summaries = new Map<string, PeerFeedRow>();
  private chatEviction: ChatEvictionHeap | null = null;
  private workspaces = new Map<string, PeerFeedRow>();
  private bots = new Map<string, PeerFeedRow>();
  /** Insertion-ordered so the least recently updated run is evicted first. */
  private runs = new Map<string, PeerRunState>();
  private pending: PendingSnapshot | undefined;

  constructor(readonly hostId: string) {}

  /** `Last-Event-ID` for the next connection, once a snapshot has completed. */
  cursor(): string | undefined {
    return this.epoch === null ? undefined : `${this.epoch}:${this.sequence}`;
  }

  /** A reconnect restarts any snapshot that was mid-delivery. */
  abandonPartial(): void {
    this.pending = undefined;
  }

  snapshot(): PeerHostFeedSnapshot {
    return {
      hostId: this.hostId,
      epoch: this.epoch,
      sequence: this.sequence,
      stale: this.stale,
      summaries: [...this.summaries.values()],
      workspaces: [...this.workspaces.values()],
      bots: [...this.bots.values()],
      runs: [...this.runs.values()],
    };
  }

  run(runId: string): PeerRunState | undefined {
    return this.runs.get(runId);
  }

  runForChat(chatId: string): PeerRunState | undefined {
    let latest: PeerRunState | undefined;
    for (const run of this.runs.values()) if (run.chatId === chatId) latest = run;
    return latest;
  }

  markStale(stale: boolean): PeerHostFeedChange[] {
    if (this.stale === stale) return [];
    this.stale = stale;
    return [{ type: "stale", stale }];
  }

  apply(event: PeerRunEvent): PeerHostFeedChange[] {
    if (event.streamId !== "host") malformed();
    if (event.type === "snapshot") return this.applySnapshot(event);
    // Nothing is incremental before the first complete snapshot.
    if (this.epoch === null || this.pending) malformed();
    // Replays and Bot-only entries this device cannot see make sequences
    // repeat or jump; only strictly newer entries apply.
    if (event.sequence <= this.sequence) return [];
    this.sequence = event.sequence;
    const payload = event.payload;
    switch (event.type) {
      case "chat.upsert":
        return this.upsertChat(row(payload));
      case "workspace.upsert":
        return this.upsertBounded(
          this.workspaces,
          row(payload),
          PEER_FEED_MAX_WORKSPACES,
          "workspace.upsert",
        );
      case "bot.upsert":
        return this.upsertBounded(this.bots, row(payload), PEER_FEED_MAX_BOTS, "bot.upsert");
      case "chat.remove": {
        const id = row(payload).id;
        // A chat beyond the cap has no summary here but may still have runs;
        // the removal is published whenever either goes.
        const forgotRuns = this.forgetRuns(id);
        const removedSummary = this.summaries.delete(id);
        if (removedSummary) this.chatEviction?.delete(id);
        return removedSummary || forgotRuns ? [{ type: "chat.remove", id }] : [];
      }
      case "workspace.remove":
        return this.remove(this.workspaces, row(payload).id, "workspace.remove");
      case "bot.remove":
        return this.remove(this.bots, row(payload).id, "bot.remove");
      case "run.state": {
        const run = runState(payload);
        this.runs.delete(run.runId);
        this.runs.set(run.runId, run);
        if (this.runs.size > PEER_FEED_MAX_RUNS) this.runs.delete(this.runs.keys().next().value!);
        return [{ type: "run.state", run }];
      }
      default:
        // A newer host may add feed vocabulary; skip it without losing position.
        return [];
    }
  }

  private applySnapshot(event: PeerRunEvent): PeerHostFeedChange[] {
    const payload = event.payload;
    const epoch = payload.epoch;
    if (
      typeof epoch !== "string" ||
      !EPOCH.test(epoch) ||
      payload.sequence !== event.sequence ||
      (payload.partial !== undefined && payload.partial !== true)
    )
      malformed();
    if (this.pending && (this.pending.epoch !== epoch || this.pending.sequence !== event.sequence))
      this.pending = undefined;
    const pending = (this.pending ??= {
      epoch,
      sequence: event.sequence,
      summaries: [],
      workspaces: [],
      bots: [],
    });
    pending.summaries.push(...rows(payload.summaries));
    // Hold at most twice the cap while chunks stream in, trimming to the newest.
    if (pending.summaries.length > 2 * PEER_FEED_MAX_CHATS)
      pending.summaries = capChatsWithTimestamps(pending.summaries).map((entry) => entry.item);
    pending.workspaces.push(...rows(payload.workspaces));
    pending.workspaces.length = Math.min(pending.workspaces.length, PEER_FEED_MAX_WORKSPACES);
    pending.bots.push(...rows(payload.bots));
    pending.bots.length = Math.min(pending.bots.length, PEER_FEED_MAX_BOTS);
    // A partial chunk never moves the cursor; a reconnect replays the snapshot whole.
    if (payload.partial === true) return [];
    this.pending = undefined;
    // Run states are not in snapshots: a new epoch is a new host process whose
    // runs are unknown, while a same-epoch resync keeps what it already learned.
    if (epoch !== this.epoch) this.runs.clear();
    this.epoch = epoch;
    this.sequence = event.sequence;
    if (pending.summaries.length > PEER_FEED_MAX_CHATS) {
      const kept = capChatsWithTimestamps(pending.summaries);
      const summaries = new Map<string, PeerFeedRow>();
      const timestamps = new Map<string, number>();
      for (const entry of kept) {
        summaries.set(entry.item.id, entry.item);
        timestamps.set(entry.item.id, entry.ts);
      }
      this.summaries = summaries;
      this.chatEviction = ChatEvictionHeap.fromTimestamps(timestamps);
    } else {
      this.summaries = new Map(pending.summaries.map((item) => [item.id, item]));
      this.chatEviction = null;
    }
    this.workspaces = new Map(pending.workspaces.map((item) => [item.id, item]));
    this.bots = new Map(pending.bots.map((item) => [item.id, item]));
    const snapshot = this.snapshot();
    return [
      {
        type: "reset",
        summaries: snapshot.summaries,
        workspaces: snapshot.workspaces,
        bots: snapshot.bots,
        runs: snapshot.runs,
      },
    ];
  }

  private upsertChat(item: PeerFeedRow): PeerHostFeedChange[] {
    this.summaries.set(item.id, item);
    if (this.chatEviction) {
      this.chatEviction.upsert(item.id, updatedAt(item));
    }
    if (this.summaries.size <= PEER_FEED_MAX_CHATS) return [{ type: "chat.upsert", row: item }];
    if (!this.chatEviction) {
      this.chatEviction = ChatEvictionHeap.fromMap(this.summaries);
    }
    const oldest = this.chatEviction.popOldest()!;
    this.summaries.delete(oldest.id);
    const forgotRuns = this.forgetRuns(oldest.id);
    // The upsert itself may be the oldest chat; then only its runs, if any, left the cache.
    if (oldest.id === item.id) return forgotRuns ? [{ type: "chat.remove", id: item.id }] : [];
    return [
      { type: "chat.upsert", row: item },
      { type: "chat.remove", id: oldest.id },
    ];
  }

  /**
   * A chat that leaves the cache takes its run states with it. The feed has no
   * run removal, so callers publish `chat.remove`, which renderers cascade to runs.
   */
  private forgetRuns(chatId: string): boolean {
    let forgot = false;
    for (const [runId, run] of this.runs)
      if (run.chatId === chatId) forgot = this.runs.delete(runId) || forgot;
    return forgot;
  }

  private upsertBounded(
    target: Map<string, PeerFeedRow>,
    item: PeerFeedRow,
    max: number,
    type: "workspace.upsert" | "bot.upsert",
  ): PeerHostFeedChange[] {
    if (!target.has(item.id) && target.size >= max) return [];
    target.set(item.id, item);
    return [{ type, row: item }];
  }

  private remove(
    target: Map<string, PeerFeedRow>,
    id: string,
    type: "chat.remove" | "workspace.remove" | "bot.remove",
  ): PeerHostFeedChange[] {
    return target.delete(id) ? [{ type, id }] : [];
  }
}
