// Plain-TypeScript on-demand command output hub.
//
// Buffers bounded UTF-8 tails in memory keyed by (streamId, toolCallId) with
// LRU caps (64 live, 16 finished) and streams coalesced frames ONLY to active
// subscribers. Unsubscribed commands emit zero IPC or SSE notifications.

import type {
  CommandOutputFrame,
  CommandOutputSnapshot,
} from "../../renderer/shared/command-output.js";

export const MAX_LIVE_COMMANDS = 64;
export const MAX_FINISHED_COMMANDS = 16;
export const MAX_COMMAND_TAIL_BYTES = 64 * 1024;
export const COMMAND_OUTPUT_APPEND_INTERVAL_MS = 100;
export const MAX_PENDING_APPEND_BYTES = 16 * 1024;
export const COMMAND_OUTPUT_OVERFLOW_BACKOFF_MS = 500;

export interface CommandOutputSubscriber {
  id: string;
  send: (frame: CommandOutputFrame) => void;
  onInvalidated?: (listener: () => void) => () => void;
}

interface SubscriberState {
  id: string;
  send: (frame: CommandOutputFrame) => void;
  pendingAppend: string;
  pendingAppendBytes: number;
  needsReplace: boolean;
  backoff: boolean;
  timer: ReturnType<typeof setTimeout> | null;
  removeInvalidation: (() => void) | null;
}

interface CommandEntry {
  key: string;
  streamId: string;
  toolCallId: string;
  ownerDocumentId?: string;
  tail: string;
  tailBytes: number;
  truncated: boolean;
  finished: boolean;
  exitCode?: number | null;
}

export interface CommandOutputHubOptions {
  maxLiveCommands?: number;
  maxFinishedCommands?: number;
  maxTailBytes?: number;
  appendIntervalMs?: number;
  maxPendingAppendBytes?: number;
  overflowBackoffMs?: number;
}

function entryKey(streamId: string, toolCallId: string): string {
  return `${streamId}\0${toolCallId}`;
}

/**
 * Trim a UTF-8 string from the front so its byte length is at most `maxBytes`,
 * avoiding split UTF-16 surrogate pairs.
 */
function trimFrontToUtf8Bytes(text: string, maxBytes: number): { text: string; bytes: number } {
  const totalBytes = Buffer.byteLength(text, "utf8");
  if (totalBytes <= maxBytes) return { text, bytes: totalBytes };
  const buf = Buffer.from(text, "utf8");
  let start = buf.length - maxBytes;
  // Advance past any UTF-8 continuation bytes (10xxxxxx) to land on a code point boundary.
  while (start < buf.length && (buf[start]! & 0xc0) === 0x80) {
    start += 1;
  }
  const sliced = buf.subarray(start);
  return { text: sliced.toString("utf8"), bytes: sliced.length };
}

export class CommandOutputHub {
  private readonly maxLive: number;
  private readonly maxFinished: number;
  private readonly maxTailBytes: number;
  private readonly appendIntervalMs: number;
  private readonly maxPendingAppendBytes: number;
  private readonly overflowBackoffMs: number;

  private readonly live = new Map<string, CommandEntry>();
  private readonly finished = new Map<string, CommandEntry>();
  private readonly subscribersByKey = new Map<string, Map<string, SubscriberState>>();

  constructor(options: CommandOutputHubOptions = {}) {
    this.maxLive = options.maxLiveCommands ?? MAX_LIVE_COMMANDS;
    this.maxFinished = options.maxFinishedCommands ?? MAX_FINISHED_COMMANDS;
    this.maxTailBytes = options.maxTailBytes ?? MAX_COMMAND_TAIL_BYTES;
    this.appendIntervalMs = options.appendIntervalMs ?? COMMAND_OUTPUT_APPEND_INTERVAL_MS;
    this.maxPendingAppendBytes = options.maxPendingAppendBytes ?? MAX_PENDING_APPEND_BYTES;
    this.overflowBackoffMs = options.overflowBackoffMs ?? COMMAND_OUTPUT_OVERFLOW_BACKOFF_MS;
  }

  /** Register a live command entry when execution starts (before any output arrives). */
  begin(streamId: string, toolCallId: string, ownerDocumentId?: string): void {
    const key = entryKey(streamId, toolCallId);
    const existing = this.live.get(key);
    if (existing) {
      if (ownerDocumentId !== undefined) existing.ownerDocumentId = ownerDocumentId;
      this.touchLive(key, existing);
      return;
    }
    this.finished.delete(key);
    const entry: CommandEntry = {
      key,
      streamId,
      toolCallId,
      ...(ownerDocumentId !== undefined ? { ownerDocumentId } : {}),
      tail: "",
      tailBytes: 0,
      truncated: false,
      finished: false,
    };
    this.live.set(key, entry);
    this.evictLiveIfNeeded();
  }

  /** Append decoded output text to a live command and coalesce frames for active subscribers. */
  append(streamId: string, toolCallId: string, text: string, ownerDocumentId?: string): void {
    if (!text) return;
    const key = entryKey(streamId, toolCallId);
    let entry = this.live.get(key);
    if (!entry) {
      this.begin(streamId, toolCallId, ownerDocumentId);
      entry = this.live.get(key)!;
    } else {
      if (ownerDocumentId !== undefined && entry.ownerDocumentId === undefined) {
        entry.ownerDocumentId = ownerDocumentId;
      }
      this.touchLive(key, entry);
    }

    const chunkBytes = Buffer.byteLength(text, "utf8");
    if (entry.tailBytes + chunkBytes <= this.maxTailBytes) {
      entry.tail += text;
      entry.tailBytes += chunkBytes;
    } else {
      entry.truncated = true;
      const trimmed = trimFrontToUtf8Bytes(entry.tail + text, this.maxTailBytes);
      entry.tail = trimmed.text;
      entry.tailBytes = trimmed.bytes;
    }

    const subs = this.subscribersByKey.get(key);
    if (!subs || subs.size === 0) return;

    for (const sub of subs.values()) {
      if (!sub.needsReplace) {
        sub.pendingAppend += text;
        sub.pendingAppendBytes += chunkBytes;
        if (sub.pendingAppendBytes > this.maxPendingAppendBytes) {
          sub.needsReplace = true;
          sub.pendingAppend = "";
          sub.pendingAppendBytes = 0;
        }
      }
      this.scheduleFlush(key, sub);
    }
  }

  /** Mark a command finished, flush a final settled frame to active subscribers, and move to LRU finished cache. */
  finish(streamId: string, toolCallId: string, exitCode?: number | null): void {
    const key = entryKey(streamId, toolCallId);
    const entry = this.live.get(key);
    if (!entry) {
      // If a subscriber was waiting for a command that produced zero output and never called begin(),
      // still settle and clean up any waiting subscribers.
      const waiting = this.subscribersByKey.get(key);
      if (waiting) {
        const frame: CommandOutputFrame = {
          streamId,
          toolCallId,
          kind: "finished",
          text: "",
          truncated: false,
          finished: true,
          ...(exitCode !== undefined ? { exitCode } : {}),
        };
        for (const sub of [...waiting.values()]) {
          this.clearSubscriberState(sub);
          this.safeSend(sub, frame);
        }
        this.subscribersByKey.delete(key);
      }
      return;
    }

    this.live.delete(key);
    entry.finished = true;
    if (exitCode !== undefined) entry.exitCode = exitCode;

    const subs = this.subscribersByKey.get(key);
    if (subs) {
      for (const sub of [...subs.values()]) {
        const needsReplace = sub.needsReplace;
        const pendingAppend = sub.pendingAppend;
        this.clearSubscriberState(sub);
        const frame: CommandOutputFrame = needsReplace
          ? {
              streamId,
              toolCallId,
              kind: "replace",
              text: entry.tail,
              truncated: true,
              finished: true,
              ...(entry.exitCode !== undefined ? { exitCode: entry.exitCode } : {}),
            }
          : pendingAppend.length > 0
            ? {
                streamId,
                toolCallId,
                kind: "append",
                text: pendingAppend,
                truncated: entry.truncated,
                finished: true,
                ...(entry.exitCode !== undefined ? { exitCode: entry.exitCode } : {}),
              }
            : {
                streamId,
                toolCallId,
                kind: "finished",
                text: "",
                truncated: entry.truncated,
                finished: true,
                ...(entry.exitCode !== undefined ? { exitCode: entry.exitCode } : {}),
              };
        this.safeSend(sub, frame);
      }
      this.subscribersByKey.delete(key);
    }

    this.finished.delete(key);
    this.finished.set(key, entry);
    this.evictFinishedIfNeeded();
  }

  /**
   * Subscribe a renderer/owner to a specific `(streamId, toolCallId)`.
   * Immediately pushes an initial `replace` frame if an entry exists (live or finished)
   * and returns the current bounded snapshot.
   */
  subscribe(
    streamId: string,
    toolCallId: string,
    subscriber: CommandOutputSubscriber,
  ): CommandOutputSnapshot | null {
    const key = entryKey(streamId, toolCallId);
    const finishedEntry = this.finished.get(key);
    if (finishedEntry) {
      this.touchFinished(key, finishedEntry);
      const frame: CommandOutputFrame = {
        streamId,
        toolCallId,
        kind: "replace",
        text: finishedEntry.tail,
        truncated: finishedEntry.truncated,
        finished: true,
        ...(finishedEntry.exitCode !== undefined ? { exitCode: finishedEntry.exitCode } : {}),
      };
      this.safeSend(subscriber, frame);
      return this.snapshotOf(finishedEntry);
    }

    let subs = this.subscribersByKey.get(key);
    if (!subs) {
      subs = new Map();
      this.subscribersByKey.set(key, subs);
    }
    const existingSub = subs.get(subscriber.id);
    if (existingSub) {
      this.clearSubscriberState(existingSub);
      subs.delete(subscriber.id);
    }

    const state: SubscriberState = {
      id: subscriber.id,
      send: subscriber.send,
      pendingAppend: "",
      pendingAppendBytes: 0,
      needsReplace: false,
      backoff: false,
      timer: null,
      removeInvalidation: null,
    };
    if (subscriber.onInvalidated) {
      state.removeInvalidation = subscriber.onInvalidated(() => {
        this.unsubscribe(streamId, toolCallId, subscriber.id);
      });
    }
    subs.set(subscriber.id, state);

    const liveEntry = this.live.get(key);
    if (liveEntry) {
      this.touchLive(key, liveEntry);
      const frame: CommandOutputFrame = {
        streamId,
        toolCallId,
        kind: "replace",
        text: liveEntry.tail,
        truncated: liveEntry.truncated,
        finished: false,
      };
      this.safeSend(state, frame);
      return this.snapshotOf(liveEntry);
    }
    return null;
  }

  /** Remove one subscriber from `(streamId, toolCallId)` and clear its timer. */
  unsubscribe(streamId: string, toolCallId: string, subscriberId: string): boolean {
    const key = entryKey(streamId, toolCallId);
    const subs = this.subscribersByKey.get(key);
    if (!subs) return false;
    const sub = subs.get(subscriberId);
    if (!sub) return false;
    this.clearSubscriberState(sub);
    subs.delete(subscriberId);
    if (subs.size === 0) this.subscribersByKey.delete(key);
    return true;
  }

  /** Remove all subscriptions for a closed window / invalidated owner across all commands. */
  unsubscribeOwner(subscriberId: string): void {
    for (const [key, subs] of this.subscribersByKey) {
      const sub = subs.get(subscriberId);
      if (!sub) continue;
      this.clearSubscriberState(sub);
      subs.delete(subscriberId);
      if (subs.size === 0) this.subscribersByKey.delete(key);
    }
  }

  /** Remove all subscriptions for a specific `(streamId, subscriberId)` pair (e.g. renderer detach). */
  unsubscribeStreamOwner(streamId: string, subscriberId: string): void {
    const prefix = `${streamId}\0`;
    for (const [key, subs] of this.subscribersByKey) {
      if (!key.startsWith(prefix)) continue;
      const sub = subs.get(subscriberId);
      if (!sub) continue;
      this.clearSubscriberState(sub);
      subs.delete(subscriberId);
      if (subs.size === 0) this.subscribersByKey.delete(key);
    }
  }

  /** Update ownership on window handoff and release the previous window's subscribers/timers. */
  rebindOwner(streamId: string, fromDocumentId: string, toDocumentId: string): void {
    this.unsubscribeStreamOwner(streamId, fromDocumentId);
    const prefix = `${streamId}\0`;
    for (const entry of this.live.values()) {
      if (entry.key.startsWith(prefix) && entry.ownerDocumentId === fromDocumentId) {
        entry.ownerDocumentId = toDocumentId;
      }
    }
    for (const entry of this.finished.values()) {
      if (entry.key.startsWith(prefix) && entry.ownerDocumentId === fromDocumentId) {
        entry.ownerDocumentId = toDocumentId;
      }
    }
  }

  /** Check whether a document owns a known live or finished command entry for `(streamId, toolCallId)`. */
  ownerDocumentIdFor(streamId: string, toolCallId: string): string | undefined {
    const key = entryKey(streamId, toolCallId);
    return (this.live.get(key) ?? this.finished.get(key))?.ownerDocumentId;
  }

  /** Settle any still-live commands for a stream when the generation ends and clear all subscriber timers. */
  releaseStream(streamId: string): void {
    const prefix = `${streamId}\0`;
    const liveKeys: string[] = [];
    for (const key of this.live.keys()) {
      if (key.startsWith(prefix)) liveKeys.push(key);
    }
    for (const key of liveKeys) {
      const entry = this.live.get(key);
      if (entry) this.finish(entry.streamId, entry.toolCallId);
    }
    for (const [key, subs] of [...this.subscribersByKey.entries()]) {
      if (!key.startsWith(prefix)) continue;
      for (const sub of subs.values()) {
        this.clearSubscriberState(sub);
      }
      this.subscribersByKey.delete(key);
    }
  }

  /** Clear all timers and in-memory state (used on shutdown and in tests). */
  dispose(): void {
    for (const subs of this.subscribersByKey.values()) {
      for (const sub of subs.values()) {
        this.clearSubscriberState(sub);
      }
    }
    this.subscribersByKey.clear();
    this.live.clear();
    this.finished.clear();
  }

  /** Diagnostics/test inspection counts. */
  stats(): { liveCount: number; finishedCount: number; subscriberCount: number } {
    let subscriberCount = 0;
    for (const subs of this.subscribersByKey.values()) {
      subscriberCount += subs.size;
    }
    return {
      liveCount: this.live.size,
      finishedCount: this.finished.size,
      subscriberCount,
    };
  }

  private scheduleFlush(key: string, sub: SubscriberState): void {
    if (sub.timer !== null) return;
    const delayMs = sub.backoff ? this.overflowBackoffMs : this.appendIntervalMs;
    sub.timer = setTimeout(() => {
      sub.timer = null;
      this.flushSubscriber(key, sub);
    }, delayMs);
    sub.timer.unref?.();
  }

  private flushSubscriber(key: string, sub: SubscriberState): void {
    const entry = this.live.get(key);
    if (!entry) return;
    if (sub.needsReplace) {
      sub.needsReplace = false;
      sub.pendingAppend = "";
      sub.pendingAppendBytes = 0;
      sub.backoff = true;
      this.safeSend(sub, {
        streamId: entry.streamId,
        toolCallId: entry.toolCallId,
        kind: "replace",
        text: entry.tail,
        truncated: true,
        finished: false,
      });
      return;
    }
    if (sub.pendingAppend.length === 0) {
      sub.backoff = false;
      return;
    }
    const text = sub.pendingAppend;
    sub.pendingAppend = "";
    sub.pendingAppendBytes = 0;
    sub.backoff = false;
    this.safeSend(sub, {
      streamId: entry.streamId,
      toolCallId: entry.toolCallId,
      kind: "append",
      text,
      truncated: entry.truncated,
      finished: false,
    });
  }

  private touchLive(key: string, entry: CommandEntry): void {
    this.live.delete(key);
    this.live.set(key, entry);
  }

  private touchFinished(key: string, entry: CommandEntry): void {
    this.finished.delete(key);
    this.finished.set(key, entry);
  }

  private evictLiveIfNeeded(): void {
    while (this.live.size > this.maxLive) {
      const oldestKey = this.live.keys().next().value;
      if (oldestKey === undefined) break;
      this.live.delete(oldestKey);
      const subs = this.subscribersByKey.get(oldestKey);
      if (subs) {
        for (const sub of subs.values()) {
          this.clearSubscriberState(sub);
        }
        this.subscribersByKey.delete(oldestKey);
      }
    }
  }

  private evictFinishedIfNeeded(): void {
    while (this.finished.size > this.maxFinished) {
      const oldestKey = this.finished.keys().next().value;
      if (oldestKey === undefined) break;
      this.finished.delete(oldestKey);
    }
  }

  private clearSubscriberState(sub: SubscriberState): void {
    if (sub.timer !== null) {
      clearTimeout(sub.timer);
      sub.timer = null;
    }
    if (sub.removeInvalidation) {
      const remove = sub.removeInvalidation;
      sub.removeInvalidation = null;
      try {
        remove();
      } catch {
        // Ignore cleanup errors on already-disposed owners.
      }
    }
    sub.pendingAppend = "";
    sub.pendingAppendBytes = 0;
    sub.needsReplace = false;
  }

  private safeSend(
    target: { send: (frame: CommandOutputFrame) => void },
    frame: CommandOutputFrame,
  ): void {
    try {
      target.send(frame);
    } catch {
      // Closed or destroyed renderer windows must never crash command streaming.
    }
  }

  private snapshotOf(entry: CommandEntry): CommandOutputSnapshot {
    return {
      streamId: entry.streamId,
      toolCallId: entry.toolCallId,
      text: entry.tail,
      truncated: entry.truncated,
      finished: entry.finished,
      ...(entry.exitCode !== undefined ? { exitCode: entry.exitCode } : {}),
    };
  }
}

export const commandOutputHub = new CommandOutputHub();
