import type { ServerResponse } from "node:http";
import { AidenRemoteServiceError } from "./aiden-remote-errors.js";
import {
  AIDEN_REMOTE_INBOX_HINT_DOMAINS,
  AIDEN_REMOTE_PROTOCOL_VERSION,
  type AidenRemoteCapability,
  type AidenRemoteInboxHintDomain,
  type AidenRemoteInboxHintEvent,
} from "./aiden-remote-protocol.js";
import { openCursorSse, sseFrame, type CursorSseHandle } from "./aiden-remote-sse.js";

/** Keep-alive comment cadence for `GET /inbox/events` (revision 73). */
export const AIDEN_REMOTE_INBOX_HINT_HEARTBEAT_MS = 25_000;

/** Per-subscriber coalescing window for domain invalidation hints. */
export const AIDEN_REMOTE_INBOX_HINT_DEBOUNCE_MS = 150;

/** Bound on buffered SSE frames per slow subscriber before dropping the stream. */
export const AIDEN_REMOTE_INBOX_HINT_MAX_PENDING_FRAMES = 32;

export interface AidenRemoteInboxHintDevice {
  id: string;
  capabilities: ReadonlySet<AidenRemoteCapability>;
}

export interface AidenRemoteInboxHintServiceOptions {
  heartbeatMs?: number;
  debounceMs?: number;
  drainTimeoutMs?: number;
  maxPendingFrames?: number;
  /** Invoked synchronously when a subscriber registers (e.g. to seed a baseline). */
  onSubscribe?: () => void;
}

/**
 * Capability gate for each invalidation hint domain (contract revision 73).
 * A phone never hears hints for domains its own grants cannot read.
 */
export function canReceiveInboxHintDomain(
  capabilities: ReadonlySet<AidenRemoteCapability>,
  domain: AidenRemoteInboxHintDomain,
): boolean {
  switch (domain) {
    case "chats":
      return capabilities.has("chat:read");
    case "bots":
      return capabilities.has("bot:read");
    case "workspaces":
      return capabilities.has("workspace:read");
    case "runs":
      return capabilities.has("runs:observe") && capabilities.has("chat:read");
    case "models":
      return capabilities.has("chat:read");
    case "schedules":
    case "keep_awake":
      return capabilities.has("schedule:read");
    case "routine_feed":
      return capabilities.has("bot:read");
  }
}

interface InboxHintSubscriber {
  readonly deviceId: string;
  readonly capabilities: ReadonlySet<AidenRemoteCapability>;
  readonly frames: string[];
  readonly dirtyDomains: Set<AidenRemoteInboxHintDomain>;
  debounceTimer: ReturnType<typeof setTimeout> | undefined;
  overflowed: boolean;
  handle: CursorSseHandle | undefined;
}

/**
 * Phone-only lightweight invalidation hint feed (`GET /inbox/events`, contract
 * revision 73). Completely isolated from the desktop `AidenRemoteHostFeedService`
 * so phones never incur snapshot bloat, desktop journal churn, or Bot leaks.
 */
export class AidenRemoteInboxHintService {
  private readonly subscriptions = new Map<string, Set<InboxHintSubscriber>>();
  private readonly heartbeatMs: number;
  private readonly debounceMs: number;
  private readonly drainTimeoutMs: number | undefined;
  private readonly maxPendingFrames: number;
  private closed = false;

  constructor(private readonly options: AidenRemoteInboxHintServiceOptions = {}) {
    this.heartbeatMs = options.heartbeatMs ?? AIDEN_REMOTE_INBOX_HINT_HEARTBEAT_MS;
    this.debounceMs = options.debounceMs ?? AIDEN_REMOTE_INBOX_HINT_DEBOUNCE_MS;
    this.drainTimeoutMs = options.drainTimeoutMs;
    this.maxPendingFrames = Math.max(
      1,
      options.maxPendingFrames ?? AIDEN_REMOTE_INBOX_HINT_MAX_PENDING_FRAMES,
    );
  }

  /** True when at least one active subscriber is authorized for `domain`. */
  hasSubscribersFor(domain: AidenRemoteInboxHintDomain): boolean {
    for (const owned of this.subscriptions.values()) {
      for (const subscriber of owned) {
        if (canReceiveInboxHintDomain(subscriber.capabilities, domain)) return true;
      }
    }
    return false;
  }

  /**
   * Open `GET /inbox/events`. Immediately writes a `ready` frame and keeps the
   * stream alive with heartbeats. `admit` is the caller's synchronous
   * revocation fence run before anything is written or registered.
   */
  open(
    device: AidenRemoteInboxHintDevice,
    response: ServerResponse,
    admit: () => void = () => {},
  ): void {
    admit();
    if (this.closed) {
      throw new AidenRemoteServiceError(
        "server_interrupted",
        "Inbox hints are shutting down on this Aiden installation.",
        503,
        true,
      );
    }
    const readyEvent: AidenRemoteInboxHintEvent = {
      protocolVersion: AIDEN_REMOTE_PROTOCOL_VERSION,
      type: "ready",
    };
    const subscriber: InboxHintSubscriber = {
      deviceId: device.id,
      capabilities: new Set(device.capabilities),
      frames: [sseFrame(undefined, "ready", readyEvent)],
      dirtyDomains: new Set(),
      debounceTimer: undefined,
      overflowed: false,
      handle: undefined,
    };
    const handle = openCursorSse(response, {
      pull: () => {
        if (subscriber.overflowed) return { abort: true };
        const batch = subscriber.frames.splice(0, subscriber.frames.length);
        return { frames: batch };
      },
      heartbeatMs: this.heartbeatMs,
      drainTimeoutMs: this.drainTimeoutMs,
      onClose: () => {
        clearTimeout(subscriber.debounceTimer);
        subscriber.debounceTimer = undefined;
        subscriber.dirtyDomains.clear();
        const owned = this.subscriptions.get(device.id);
        owned?.delete(subscriber);
        if (owned?.size === 0) this.subscriptions.delete(device.id);
      },
    });
    subscriber.handle = handle;
    if (handle.closed) return;
    const owned = this.subscriptions.get(device.id) ?? new Set<InboxHintSubscriber>();
    owned.add(subscriber);
    this.subscriptions.set(device.id, owned);
    this.options.onSubscribe?.();
  }

  /**
   * Signal that `domain` changed on the host. Debounced per subscriber and
   * strictly filtered by each subscriber's granted capabilities.
   */
  notify(domain: AidenRemoteInboxHintDomain): void {
    if (this.closed || this.subscriptions.size === 0) return;
    for (const owned of this.subscriptions.values()) {
      for (const subscriber of owned) {
        if (subscriber.handle?.closed) continue;
        if (!canReceiveInboxHintDomain(subscriber.capabilities, domain)) continue;
        subscriber.dirtyDomains.add(domain);
        if (subscriber.debounceTimer === undefined) {
          subscriber.debounceTimer = setTimeout(() => {
            this.flushSubscriber(subscriber);
          }, this.debounceMs);
          subscriber.debounceTimer.unref?.();
        }
      }
    }
  }

  /** Close every hint stream a revoked device holds. */
  revokeDevice(deviceId: string): void {
    const owned = this.subscriptions.get(deviceId);
    if (!owned) return;
    this.subscriptions.delete(deviceId);
    for (const subscriber of [...owned]) {
      clearTimeout(subscriber.debounceTimer);
      subscriber.debounceTimer = undefined;
      subscriber.dirtyDomains.clear();
      subscriber.handle?.close();
    }
  }

  /** Disconnect all current subscribers without permanently closing the service. */
  disconnectAll(): void {
    for (const deviceId of [...this.subscriptions.keys()]) {
      this.revokeDevice(deviceId);
    }
  }

  /** Permanently close the service and drop all active subscribers. */
  close(): void {
    this.closed = true;
    this.disconnectAll();
  }

  private flushSubscriber(subscriber: InboxHintSubscriber): void {
    subscriber.debounceTimer = undefined;
    if (this.closed || subscriber.handle?.closed || subscriber.dirtyDomains.size === 0) {
      return;
    }
    const domains = AIDEN_REMOTE_INBOX_HINT_DOMAINS.filter((domain) =>
      subscriber.dirtyDomains.has(domain),
    );
    subscriber.dirtyDomains.clear();
    if (domains.length === 0) return;
    if (subscriber.frames.length >= this.maxPendingFrames) {
      subscriber.overflowed = true;
      subscriber.handle?.close();
      return;
    }
    const hintEvent: AidenRemoteInboxHintEvent = {
      protocolVersion: AIDEN_REMOTE_PROTOCOL_VERSION,
      type: "hint",
      domains,
    };
    subscriber.frames.push(sseFrame(undefined, "hint", hintEvent));
    subscriber.handle?.wake();
  }
}

export interface AidenRemoteInboxHintChatSource {
  hostFeedChats(): Promise<{
    summaries: readonly unknown[];
    botChatIds: ReadonlySet<string>;
  }>;
}

/** Default debounce window (ms) for coalescing burst chat/run tracker reads. */
export const AIDEN_REMOTE_INBOX_HINT_TRACKER_DEBOUNCE_MS = 50;

export interface AidenRemoteInboxHintTrackerOptions {
  /** Debounce window (ms) before reading `hostFeedChats()` for bursts of changes. */
  debounceMs?: number;
}

/**
 * Filters chat and run notifications against `hostFeedChats()` so Bot-only chat
 * or run changes never emit `chats` or `runs` hints to devices without `bot:read`.
 *
 * Burst notifications are coalesced behind a debounce window and at most one
 * in-flight `hostFeedChats()` read + one pending follow-up pass.
 */
function jsonEquivalent(left: unknown, right: unknown): boolean {
  if (left === right) return true;
  if (left === null || right === null || typeof left !== "object" || typeof right !== "object") {
    return false;
  }
  if (Array.isArray(left)) {
    if (!Array.isArray(right) || left.length !== right.length) return false;
    for (let i = 0; i < left.length; i += 1) {
      if (!jsonEquivalent(left[i], right[i])) return false;
    }
    return true;
  }
  if (Array.isArray(right)) return false;
  const leftObj = left as Record<string, unknown>;
  const rightObj = right as Record<string, unknown>;
  let leftDefinedKeys = 0;
  for (const key in leftObj) {
    if (!Object.prototype.hasOwnProperty.call(leftObj, key)) continue;
    const leftValue = leftObj[key];
    if (leftValue === undefined) continue;
    leftDefinedKeys += 1;
    if (!Object.prototype.hasOwnProperty.call(rightObj, key)) return false;
    if (!jsonEquivalent(leftValue, rightObj[key])) return false;
  }
  let rightDefinedKeys = 0;
  for (const key in rightObj) {
    if (!Object.prototype.hasOwnProperty.call(rightObj, key)) continue;
    if (rightObj[key] !== undefined) rightDefinedKeys += 1;
  }
  return leftDefinedKeys === rightDefinedKeys;
}

function summariesEqual(previous: readonly unknown[], next: readonly unknown[]): boolean {
  if (previous === next) return true;
  if (previous.length !== next.length) return false;
  for (let i = 0; i < previous.length; i += 1) {
    const prevRow = previous[i];
    const nextRow = next[i];
    if (prevRow === nextRow) continue;
    if (!jsonEquivalent(prevRow, nextRow)) return false;
  }
  return true;
}

function hasVisibleNonBotRunChat(
  summaries: readonly unknown[],
  botChatIds: ReadonlySet<string>,
  batchRunChatIds: readonly string[],
): boolean {
  let singleCandidate: string | undefined;
  let candidateSet: Set<string> | undefined;
  for (let i = 0; i < batchRunChatIds.length; i += 1) {
    const chatId = batchRunChatIds[i]!;
    if (botChatIds.has(chatId)) continue;
    if (singleCandidate === undefined) {
      singleCandidate = chatId;
    } else if (candidateSet === undefined) {
      if (chatId !== singleCandidate) {
        candidateSet = new Set([singleCandidate, chatId]);
      }
    } else {
      candidateSet.add(chatId);
    }
  }
  if (singleCandidate === undefined) return false;
  for (let i = 0; i < summaries.length; i += 1) {
    const row = summaries[i];
    if (typeof row !== "object" || row === null) continue;
    const id = (row as { id?: unknown }).id;
    if (typeof id !== "string") continue;
    if (candidateSet ? candidateSet.has(id) : id === singleCandidate) return true;
  }
  return false;
}

export function createAidenRemoteInboxHintTracker(
  hints: Pick<AidenRemoteInboxHintService, "notify" | "hasSubscribersFor">,
  chats: AidenRemoteInboxHintChatSource,
  options: AidenRemoteInboxHintTrackerOptions = {},
): {
  /** Seed the non-Bot chat baseline without notifying (called on subscribe). */
  seedBaseline(): Promise<void>;
  /** Notify `"chats"` only when visible non-Bot chat summaries actually changed. */
  noteChatsChanged(): Promise<void>;
  /** Notify `"runs"` only when `chatId` belongs to a visible non-Bot chat. */
  noteRunChanged(chatId: string, removed: boolean): Promise<void>;
} {
  const debounceMs = Math.max(0, options.debounceMs ?? AIDEN_REMOTE_INBOX_HINT_TRACKER_DEBOUNCE_MS);
  let lastNonBotSummaries: readonly unknown[] | undefined;
  let chatChangeGeneration = 0;
  let pendingSeed = false;
  let pendingChats = false;
  const pendingRunChatIds = new Set<string>();
  let pendingWaiters: Array<() => void> = [];
  let debounceTimer: ReturnType<typeof setTimeout> | undefined;
  let microtaskScheduled = false;
  let inFlight = false;

  const hasPendingWork = (): boolean => pendingSeed || pendingChats || pendingRunChatIds.size > 0;

  const flushBatch = async (): Promise<void> => {
    if (inFlight || !hasPendingWork()) return;
    inFlight = true;
    const batchSeed = pendingSeed;
    const batchChats = pendingChats;
    const batchRunChatIds = [...pendingRunChatIds];
    const batchWaiters = pendingWaiters;
    const startChatChangeGeneration = chatChangeGeneration;
    pendingSeed = false;
    pendingChats = false;
    pendingRunChatIds.clear();
    pendingWaiters = [];

    try {
      const needChats = (batchSeed || batchChats) && hints.hasSubscribersFor("chats");
      const needRuns = batchRunChatIds.length > 0 && hints.hasSubscribersFor("runs");
      if (!needChats && !needRuns) return;
      const { summaries, botChatIds } = await chats.hostFeedChats();
      if (needChats) {
        const racedByChatChange = batchChats || chatChangeGeneration !== startChatChangeGeneration;
        const changed =
          lastNonBotSummaries !== undefined
            ? !summariesEqual(lastNonBotSummaries, summaries)
            : racedByChatChange;
        lastNonBotSummaries = summaries.slice();
        if (changed) hints.notify("chats");
      }
      if (needRuns && hasVisibleNonBotRunChat(summaries, botChatIds, batchRunChatIds)) {
        hints.notify("runs");
      }
    } catch {
      // Transient chat store read failure; the next change or safety poll recovers.
    } finally {
      inFlight = false;
      for (const resolve of batchWaiters) resolve();
      if (hasPendingWork()) {
        schedule(pendingSeed);
      }
    }
  };

  const schedule = (immediate: boolean): void => {
    if (inFlight) return;
    if (immediate || debounceMs === 0) {
      if (debounceTimer !== undefined) {
        clearTimeout(debounceTimer);
        debounceTimer = undefined;
      }
      if (!microtaskScheduled) {
        microtaskScheduled = true;
        queueMicrotask(() => {
          microtaskScheduled = false;
          void flushBatch();
        });
      }
      return;
    }
    if (debounceTimer !== undefined || microtaskScheduled) return;
    debounceTimer = setTimeout(() => {
      debounceTimer = undefined;
      void flushBatch();
    }, debounceMs);
  };

  const enqueueWaiter = (immediate: boolean): Promise<void> =>
    new Promise<void>((resolve) => {
      pendingWaiters.push(resolve);
      schedule(immediate);
    });

  return {
    seedBaseline: () => {
      if (!hints.hasSubscribersFor("chats")) return Promise.resolve();
      pendingSeed = true;
      return enqueueWaiter(true);
    },
    noteChatsChanged: () => {
      if (!hints.hasSubscribersFor("chats")) return Promise.resolve();
      chatChangeGeneration += 1;
      pendingChats = true;
      return enqueueWaiter(false);
    },
    noteRunChanged: (chatId: string, removed: boolean) => {
      if (removed || !hints.hasSubscribersFor("runs")) return Promise.resolve();
      pendingRunChatIds.add(chatId);
      return enqueueWaiter(false);
    },
  };
}
