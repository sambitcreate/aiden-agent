// Plain-TypeScript on-demand command output hub.
//
// Buffers credential-redacted, bounded UTF-8 tails in memory keyed by
// (streamId, toolCallId) with LRU caps (64 live, 16 finished) and streams
// coalesced frames ONLY to active subscribers. Unsubscribed commands emit zero
// IPC or SSE notifications.

import {
  MAX_COMMAND_TAIL_BYTES,
  type CommandOutputFrame,
  type CommandOutputSnapshot,
} from "../../renderer/shared/command-output.js";
import { CommandOutputRedactor } from "../shared/command-output-redaction.js";

export { MAX_COMMAND_TAIL_BYTES };
export const MAX_LIVE_COMMANDS = 64;
export const MAX_FINISHED_COMMANDS = 16;
export const MAX_EVICTED_KEYS = 256;
export const COMMAND_OUTPUT_APPEND_INTERVAL_MS = 100;
export const MAX_PENDING_APPEND_BYTES = 16 * 1024;
export const COMMAND_OUTPUT_OVERFLOW_BACKOFF_MS = 500;

export interface CommandOutputSubscriber {
  /** Unique per-subscription identifier (multiple panels in one document may subscribe). */
  id: string;
  /** Owning renderer document id, used for window-close, detach, and handoff cleanup. */
  ownerDocumentId: string;
  /** Optional caller-visible subscription id stamped on emitted frames for per-panel demuxing. */
  subscriptionId?: string;
  send: (frame: CommandOutputFrame) => void;
  onInvalidated?: (listener: () => void) => () => void;
}

export interface CommandOutputSubscribeOptions {
  /**
   * When true (the generation stream is still active), subscribing to a command
   * that has not called `begin()` yet registers a waiting subscriber and reports
   * `status: "live"`. When false (default), unknown non-evicted commands return
   * `status: "unavailable"` without registering a subscriber.
   */
  allowWait?: boolean;
}

export interface CommandOutputAppendOptions {
  /**
   * Optional trailing character count to replace when an upstream streaming
   * redactor retroactively redacted an already-emitted partial-line prefix.
   */
  replaceTailChars?: number;
  /**
   * When true, the caller guarantees `text` has already been passed through
   * `CommandOutputRedactor` and hub-level redaction can be skipped.
   * Defaults to false so direct callers remain protected by defense-in-depth.
   */
  preRedacted?: boolean;
}

interface SubscriberState {
  id: string;
  ownerDocumentId: string;
  subscriptionId?: string;
  send: (frame: CommandOutputFrame) => void;
  pendingAppend: string;
  pendingAppendBytes: number;
  needsReplace: boolean;
  overflowed: boolean;
  backoff: boolean;
  timer: ReturnType<typeof setTimeout> | null;
  removeInvalidation: (() => void) | null;
}

interface TailChunk {
  text: string;
  bytes: number;
}

interface CommandEntry {
  key: string;
  streamId: string;
  toolCallId: string;
  ownerDocumentId?: string;
  redactor: CommandOutputRedactor | null;
  tailChunks: TailChunk[];
  tailHeadIndex: number;
  tailBytes: number;
  truncated: boolean;
  finished: boolean;
}

export interface CommandOutputHubOptions {
  maxLiveCommands?: number;
  maxFinishedCommands?: number;
  maxEvictedKeys?: number;
  maxTailBytes?: number;
  appendIntervalMs?: number;
  maxPendingAppendBytes?: number;
  overflowBackoffMs?: number;
}

function entryKey(streamId: string, toolCallId: string): string {
  return `${streamId}\0${toolCallId}`;
}

function parseEntryKey(key: string): { streamId: string; toolCallId: string } | null {
  const sep = key.indexOf("\0");
  if (sep <= 0 || sep === key.length - 1) return null;
  return {
    streamId: key.slice(0, sep),
    toolCallId: key.slice(sep + 1),
  };
}

/**
 * Trim a UTF-8 string from the front so its byte length is at most `maxBytes`,
 * avoiding split UTF-16 surrogate pairs or UTF-8 multi-byte sequences.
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

function compactTailQueueIfNeeded(entry: CommandEntry): void {
  if (entry.tailHeadIndex === 0) return;
  if (entry.tailHeadIndex >= entry.tailChunks.length) {
    entry.tailChunks = [];
    entry.tailHeadIndex = 0;
    return;
  }
  if (entry.tailHeadIndex * 2 >= entry.tailChunks.length && entry.tailHeadIndex >= 32) {
    entry.tailChunks = entry.tailChunks.slice(entry.tailHeadIndex);
    entry.tailHeadIndex = 0;
  }
}

function trimTailBackChars(entry: CommandEntry, removeChars: number): void {
  let remaining = removeChars;
  while (remaining > 0 && entry.tailChunks.length > entry.tailHeadIndex) {
    const last = entry.tailChunks[entry.tailChunks.length - 1]!;
    if (remaining >= last.text.length) {
      remaining -= last.text.length;
      entry.tailBytes -= last.bytes;
      entry.tailChunks.pop();
    } else {
      const keptText = last.text.slice(0, last.text.length - remaining);
      const keptBytes = Buffer.byteLength(keptText, "utf8");
      entry.tailBytes -= last.bytes - keptBytes;
      last.text = keptText;
      last.bytes = keptBytes;
      remaining = 0;
    }
  }
  if (entry.tailChunks.length <= entry.tailHeadIndex) {
    entry.tailChunks = [];
    entry.tailHeadIndex = 0;
    entry.tailBytes = 0;
  }
}

function readEntryTail(entry: CommandEntry): string {
  const activeCount = entry.tailChunks.length - entry.tailHeadIndex;
  if (activeCount <= 0) {
    if (entry.tailChunks.length > 0) {
      entry.tailChunks = [];
      entry.tailHeadIndex = 0;
    }
    return "";
  }
  if (activeCount === 1) {
    const only = entry.tailChunks[entry.tailHeadIndex]!;
    if (entry.tailHeadIndex > 0) {
      entry.tailChunks = [only];
      entry.tailHeadIndex = 0;
    }
    return only.text;
  }
  const parts: string[] = new Array(activeCount);
  for (let i = 0; i < activeCount; i += 1) {
    parts[i] = entry.tailChunks[entry.tailHeadIndex + i]!.text;
  }
  const joined = parts.join("");
  entry.tailChunks = [{ text: joined, bytes: entry.tailBytes }];
  entry.tailHeadIndex = 0;
  return joined;
}

export class CommandOutputHub {
  private readonly maxLive: number;
  private readonly maxFinished: number;
  private readonly maxEvicted: number;
  private readonly maxTailBytes: number;
  private readonly appendIntervalMs: number;
  private readonly maxPendingAppendBytes: number;
  private readonly overflowBackoffMs: number;

  private readonly live = new Map<string, CommandEntry>();
  private readonly finished = new Map<string, CommandEntry>();
  private readonly evictedKeys = new Set<string>();
  private readonly subscribersByKey = new Map<string, Map<string, SubscriberState>>();

  constructor(options: CommandOutputHubOptions = {}) {
    this.maxLive = options.maxLiveCommands ?? MAX_LIVE_COMMANDS;
    this.maxFinished = options.maxFinishedCommands ?? MAX_FINISHED_COMMANDS;
    this.maxEvicted = options.maxEvictedKeys ?? MAX_EVICTED_KEYS;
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
    this.evictedKeys.delete(key);
    const entry: CommandEntry = {
      key,
      streamId,
      toolCallId,
      ...(ownerDocumentId !== undefined ? { ownerDocumentId } : {}),
      redactor: null,
      tailChunks: [],
      tailHeadIndex: 0,
      tailBytes: 0,
      truncated: false,
      finished: false,
    };
    this.live.set(key, entry);
    this.evictLiveIfNeeded();
  }

  /**
   * Redact and append decoded output text to a live command, then coalesce
   * frames for active subscribers. Redaction always runs BEFORE tail trimming
   * so truncation can never strip a secret header/key prefix.
   */
  append(
    streamId: string,
    toolCallId: string,
    text: string,
    ownerDocumentId?: string,
    options?: CommandOutputAppendOptions,
  ): void {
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

    const upstreamRemoveChars =
      options?.replaceTailChars && options.replaceTailChars > 0 ? options.replaceTailChars : 0;

    let removeChars = upstreamRemoveChars;
    let redactedText = text;
    if (options?.preRedacted !== true) {
      // Redact BEFORE any truncation or subscriber queueing.
      entry.redactor ??= new CommandOutputRedactor();
      const redactionStep = entry.redactor.push(text);
      if (redactionStep.kind === "noop") return;
      removeChars += redactionStep.kind === "rewrite_suffix" ? redactionStep.removeChars : 0;
      redactedText = redactionStep.text;
    }

    const chunkBytes = Buffer.byteLength(redactedText, "utf8");
    if (removeChars > 0) {
      trimTailBackChars(entry, removeChars);
    }

    if (chunkBytes > this.maxTailBytes) {
      entry.truncated = true;
      entry.tailChunks = [];
      entry.tailHeadIndex = 0;
      entry.tailBytes = 0;
      if (this.maxTailBytes > 0) {
        const trimmed = trimFrontToUtf8Bytes(redactedText, this.maxTailBytes);
        if (trimmed.text.length > 0) {
          entry.tailChunks.push({ text: trimmed.text, bytes: trimmed.bytes });
          entry.tailBytes = trimmed.bytes;
        }
      }
    } else {
      if (redactedText.length > 0) {
        entry.tailChunks.push({ text: redactedText, bytes: chunkBytes });
        entry.tailBytes += chunkBytes;
      }
      if (entry.tailBytes > this.maxTailBytes) {
        entry.truncated = true;
        while (
          entry.tailHeadIndex < entry.tailChunks.length &&
          entry.tailBytes - entry.tailChunks[entry.tailHeadIndex]!.bytes >= this.maxTailBytes
        ) {
          entry.tailBytes -= entry.tailChunks[entry.tailHeadIndex]!.bytes;
          entry.tailHeadIndex += 1;
        }
        if (entry.tailBytes > this.maxTailBytes && entry.tailHeadIndex < entry.tailChunks.length) {
          const head = entry.tailChunks[entry.tailHeadIndex]!;
          const bytesAfterHead = entry.tailBytes - head.bytes;
          const allowedHeadBytes = this.maxTailBytes - bytesAfterHead;
          const trimmed = trimFrontToUtf8Bytes(head.text, allowedHeadBytes);
          if (trimmed.bytes === 0) {
            entry.tailHeadIndex += 1;
            entry.tailBytes = bytesAfterHead;
          } else {
            head.text = trimmed.text;
            head.bytes = trimmed.bytes;
            entry.tailBytes = bytesAfterHead + trimmed.bytes;
          }
        }
        compactTailQueueIfNeeded(entry);
      }
    }

    const subs = this.subscribersByKey.get(key);
    if (!subs || subs.size === 0) return;

    for (const sub of subs.values()) {
      if (removeChars > 0) {
        if (!sub.needsReplace && sub.pendingAppend.length >= removeChars) {
          // The rewritten fragment is still queued locally and has never left main.
          sub.pendingAppend =
            sub.pendingAppend.slice(0, sub.pendingAppend.length - removeChars) + redactedText;
          sub.pendingAppendBytes = Buffer.byteLength(sub.pendingAppend, "utf8");
          if (sub.pendingAppendBytes > this.maxPendingAppendBytes) {
            sub.needsReplace = true;
            sub.overflowed = true;
            sub.pendingAppend = "";
            sub.pendingAppendBytes = 0;
          }
        } else {
          sub.needsReplace = true;
          sub.pendingAppend = "";
          sub.pendingAppendBytes = 0;
        }
      } else if (!sub.needsReplace) {
        sub.pendingAppend += redactedText;
        sub.pendingAppendBytes += chunkBytes;
        if (sub.pendingAppendBytes > this.maxPendingAppendBytes) {
          sub.needsReplace = true;
          sub.overflowed = true;
          sub.pendingAppend = "";
          sub.pendingAppendBytes = 0;
        }
      }
      this.scheduleFlush(key, sub);
    }
  }

  /** Mark a command finished, flush a final settled frame to active subscribers, and move to LRU finished cache. */
  finish(streamId: string, toolCallId: string): void {
    const key = entryKey(streamId, toolCallId);
    const entry = this.live.get(key);
    if (!entry) {
      // If a subscriber was waiting for a command that produced zero output and never called begin(),
      // still settle and clean up any waiting subscribers.
      const waiting = this.subscribersByKey.get(key);
      if (waiting) {
        for (const sub of [...waiting.values()]) {
          this.clearSubscriberState(sub);
          this.safeSend(sub, {
            streamId,
            toolCallId,
            ...this.subscriptionIdField(sub),
            kind: "finished",
            text: "",
            truncated: false,
            finished: true,
          });
        }
        this.subscribersByKey.delete(key);
      }
      return;
    }

    this.live.delete(key);
    entry.finished = true;

    const subs = this.subscribersByKey.get(key);
    if (subs) {
      for (const sub of [...subs.values()]) {
        const needsReplace = sub.needsReplace;
        const overflowed = sub.overflowed;
        const pendingAppend = sub.pendingAppend;
        this.clearSubscriberState(sub);
        const frame: CommandOutputFrame = needsReplace
          ? {
              streamId,
              toolCallId,
              ...this.subscriptionIdField(sub),
              kind: "replace",
              text: readEntryTail(entry),
              truncated: entry.truncated || overflowed,
              finished: true,
            }
          : pendingAppend.length > 0
            ? {
                streamId,
                toolCallId,
                ...this.subscriptionIdField(sub),
                kind: "append",
                text: pendingAppend,
                truncated: entry.truncated,
                finished: true,
              }
            : {
                streamId,
                toolCallId,
                ...this.subscriptionIdField(sub),
                kind: "finished",
                text: "",
                truncated: entry.truncated,
                finished: true,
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
   * Subscribe a renderer panel to a specific `(streamId, toolCallId)`.
   *
   * Returns an explicit status snapshot (`live`, `finished`, `evicted`, or
   * `unavailable`) and pushes an initial `replace` frame when buffered output
   * exists. Unknown commands do not register dangling subscribers unless
   * `options.allowWait` is true (active generation race before `begin()`).
   */
  subscribe(
    streamId: string,
    toolCallId: string,
    subscriber: CommandOutputSubscriber,
    options: CommandOutputSubscribeOptions = {},
  ): CommandOutputSnapshot {
    const key = entryKey(streamId, toolCallId);
    const finishedEntry = this.finished.get(key);
    if (finishedEntry) {
      this.touchFinished(key, finishedEntry);
      this.safeSend(subscriber, {
        streamId,
        toolCallId,
        ...this.subscriptionIdField(subscriber),
        kind: "replace",
        text: readEntryTail(finishedEntry),
        truncated: finishedEntry.truncated,
        finished: true,
      });
      return this.snapshotOf(finishedEntry, "finished");
    }

    const liveEntry = this.live.get(key);
    if (!liveEntry) {
      if (this.evictedKeys.has(key)) {
        return {
          streamId,
          toolCallId,
          status: "evicted",
          text: "",
          truncated: false,
          finished: true,
        };
      }
      if (!options.allowWait) {
        return {
          streamId,
          toolCallId,
          status: "unavailable",
          text: "",
          truncated: false,
          finished: true,
        };
      }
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
      ownerDocumentId: subscriber.ownerDocumentId,
      ...(subscriber.subscriptionId !== undefined
        ? { subscriptionId: subscriber.subscriptionId }
        : {}),
      send: subscriber.send,
      pendingAppend: "",
      pendingAppendBytes: 0,
      needsReplace: false,
      overflowed: false,
      backoff: false,
      timer: null,
      removeInvalidation: null,
    };
    if (subscriber.onInvalidated) {
      state.removeInvalidation = subscriber.onInvalidated(() => {
        this.unsubscribe(streamId, toolCallId, subscriber.id, subscriber.ownerDocumentId);
      });
    }
    subs.set(subscriber.id, state);

    if (liveEntry) {
      this.touchLive(key, liveEntry);
      this.safeSend(state, {
        streamId,
        toolCallId,
        ...this.subscriptionIdField(state),
        kind: "replace",
        text: readEntryTail(liveEntry),
        truncated: liveEntry.truncated,
        finished: false,
      });
      return this.snapshotOf(liveEntry, "live");
    }
    return {
      streamId,
      toolCallId,
      status: "live",
      text: "",
      truncated: false,
      finished: false,
    };
  }

  /** Remove one subscription from `(streamId, toolCallId)` and clear its timer. */
  unsubscribe(
    streamId: string,
    toolCallId: string,
    subscriberId: string,
    ownerDocumentId?: string,
  ): boolean {
    const key = entryKey(streamId, toolCallId);
    const subs = this.subscribersByKey.get(key);
    if (!subs) return false;
    const sub = subs.get(subscriberId);
    if (!sub) return false;
    if (ownerDocumentId !== undefined && sub.ownerDocumentId !== ownerDocumentId) return false;
    this.clearSubscriberState(sub);
    subs.delete(subscriberId);
    if (subs.size === 0) this.subscribersByKey.delete(key);
    return true;
  }

  /** Remove all subscriptions for a closed window / invalidated document across all commands. */
  unsubscribeOwner(ownerDocumentId: string): void {
    for (const [key, subs] of this.subscribersByKey) {
      for (const [id, sub] of subs) {
        if (sub.ownerDocumentId !== ownerDocumentId) continue;
        this.clearSubscriberState(sub);
        subs.delete(id);
      }
      if (subs.size === 0) this.subscribersByKey.delete(key);
    }
  }

  /** Remove all subscriptions for a specific `(streamId, ownerDocumentId)` pair (e.g. renderer detach). */
  unsubscribeStreamOwner(streamId: string, ownerDocumentId: string): void {
    const prefix = `${streamId}\0`;
    for (const [key, subs] of this.subscribersByKey) {
      if (!key.startsWith(prefix)) continue;
      for (const [id, sub] of subs) {
        if (sub.ownerDocumentId !== ownerDocumentId) continue;
        this.clearSubscriberState(sub);
        subs.delete(id);
      }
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

  /** Settle any still-live or waiting commands for a stream when the generation ends and clear all subscriber timers. */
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
      const parsed = parseEntryKey(key);
      for (const sub of subs.values()) {
        this.clearSubscriberState(sub);
        if (parsed) {
          this.safeSend(sub, {
            streamId: parsed.streamId,
            toolCallId: parsed.toolCallId,
            ...this.subscriptionIdField(sub),
            kind: "finished",
            text: "",
            truncated: false,
            finished: true,
          });
        }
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
    this.evictedKeys.clear();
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
      const overflowed = sub.overflowed;
      sub.needsReplace = false;
      sub.overflowed = false;
      sub.pendingAppend = "";
      sub.pendingAppendBytes = 0;
      sub.backoff = overflowed;
      this.safeSend(sub, {
        streamId: entry.streamId,
        toolCallId: entry.toolCallId,
        ...this.subscriptionIdField(sub),
        kind: "replace",
        text: readEntryTail(entry),
        truncated: entry.truncated || overflowed,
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
      ...this.subscriptionIdField(sub),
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

  private recordEvicted(key: string): void {
    this.evictedKeys.delete(key);
    this.evictedKeys.add(key);
    while (this.evictedKeys.size > this.maxEvicted) {
      const oldest = this.evictedKeys.values().next().value;
      if (oldest === undefined) break;
      this.evictedKeys.delete(oldest);
    }
  }

  private evictLiveIfNeeded(): void {
    while (this.live.size > this.maxLive) {
      const oldestKey = this.live.keys().next().value;
      if (oldestKey === undefined) break;
      const evictedEntry = this.live.get(oldestKey);
      this.live.delete(oldestKey);
      this.recordEvicted(oldestKey);
      const subs = this.subscribersByKey.get(oldestKey);
      if (subs) {
        for (const sub of subs.values()) {
          this.clearSubscriberState(sub);
          if (evictedEntry) {
            this.safeSend(sub, {
              streamId: evictedEntry.streamId,
              toolCallId: evictedEntry.toolCallId,
              ...this.subscriptionIdField(sub),
              kind: "evicted",
              text: "",
              truncated: evictedEntry.truncated,
              finished: true,
            });
          }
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
      this.recordEvicted(oldestKey);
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
    sub.overflowed = false;
  }

  private subscriptionIdField(target: { subscriptionId?: string }): { subscriptionId?: string } {
    return target.subscriptionId !== undefined ? { subscriptionId: target.subscriptionId } : {};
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

  private snapshotOf(entry: CommandEntry, status: "live" | "finished"): CommandOutputSnapshot {
    return {
      streamId: entry.streamId,
      toolCallId: entry.toolCallId,
      status,
      text: readEntryTail(entry),
      truncated: entry.truncated,
      finished: entry.finished,
    };
  }
}

export const commandOutputHub = new CommandOutputHub();
