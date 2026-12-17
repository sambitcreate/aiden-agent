import { randomUUID } from "node:crypto";
import { hostIdentifier } from "../../renderer/shared/peer-host.js";
import type {
  PeerBotSessionMessage,
  PeerBotSessionStreamState,
  PeerBotSessionSubscription,
} from "../../renderer/shared/peer-bot-session.js";
import { parseAidenRemoteJson } from "./aiden-remote-protocol.js";
import { parsePeerBotSessionEvent } from "./peer-bot-session-compat.js";
import type { PeerRequestPartition } from "./peer-host-registry.js";
import type { PeerRunTimers } from "./peer-run-subscriptions.js";
import { parsePeerSseFrame } from "./peer-sse.js";
import type { PeerStreamLiveness } from "./peer-stream-liveness.js";
import { PeerTransportError, type PeerRequest, type PeerStreamEnd } from "./peer-transport.js";

export const PEER_BOT_SESSION_CHANNEL = "remote:peer-bot-session";

/** The connected generation of one host, as the supervisor sees it. */
export interface PeerBotSessionConnection {
  /** Aborted when this connection ends. */
  readonly signal: AbortSignal;
  /** False once the host reconnected or went away after this was read. */
  current(): boolean;
  /**
   * Reports a failure. Returns true when no retry can fix it (re-pairing,
   * protocol), which blocks the host; the stream then waits for a reconnect.
   */
  fail(error: unknown): boolean;
}

export interface PeerBotSessionStreamsOptions {
  /** The host's connection while it is connected and shares Bot sessions; otherwise undefined. */
  connection(hostId: string): PeerBotSessionConnection | undefined;
  /** Why `connection(hostId)` is unavailable (e.g. blocked or offline backoff), if already known. */
  unavailableReason?(hostId: string): string | undefined;
  request(
    hostId: string,
    input: Omit<PeerRequest, "credential">,
    onFrame: (frame: string) => void,
    options: { partition: PeerRequestPartition },
  ): Promise<unknown>;
  broadcast(channel: string, payload: PeerBotSessionMessage): void;
  backoff(failures: number): number;
  /** Jittered delay before reopening a stream recycled by wake liveness. */
  recycleDelay?(): number;
  timers: PeerRunTimers;
  liveness?: PeerStreamLiveness;
}

interface Stream {
  readonly key: string;
  readonly hostId: string;
  readonly botId: string;
  readonly holders: Set<string>;
  state: PeerBotSessionStreamState;
  stopped: boolean;
  lastEventId?: string;
  lastFailure?: string;
  controller?: AbortController;
  waiter?: () => void;
}

const VALID_CURSOR_RE = /^[\x21-\x7e]{1,128}$/u;

function cursorForFrame(
  frameId: string | undefined,
  epoch: string,
  seq: number,
): string | undefined {
  if (frameId !== undefined && VALID_CURSOR_RE.test(frameId)) return frameId;
  const fallback = `${epoch}:${seq}`;
  return VALID_CURSOR_RE.test(fallback) ? fallback : undefined;
}

/** Bounds what one window can hold open. */
const MAX_SUBSCRIPTIONS_PER_OWNER = 32;

function refused(error: unknown, status: number): boolean {
  return (
    error instanceof PeerTransportError &&
    error.code === "request_failed" &&
    error.status === status
  );
}

function streamFailureMessage(error: unknown): string {
  if (error instanceof PeerTransportError) return error.message;
  return "The other device could not complete this request.";
}

/**
 * Live Bot conversations on paired hosts. One stream per host and Bot is
 * shared by every window that follows it, and closes with its last holder.
 * Each stream tracks its latest `(epoch, seq)` cursor and sends `Last-Event-ID`
 * on reconnects (such as the 5-minute session cap) so the host can replay
 * lightweight `state` or delta frames instead of a full snapshot.
 */
export class PeerBotSessionStreams {
  private readonly streams = new Map<string, Stream>();
  private readonly subscriptions = new Map<string, { owner: string; key: string }>();
  private closed = false;

  constructor(private readonly options: PeerBotSessionStreamsOptions) {}

  subscribe(hostId: unknown, botId: unknown, owner: string): PeerBotSessionSubscription {
    if (this.closed) throw new Error("Device connections are closed.");
    const host = hostIdentifier(hostId);
    const bot = hostIdentifier(botId);
    let held = 0;
    for (const entry of this.subscriptions.values()) if (entry.owner === owner) held += 1;
    if (held >= MAX_SUBSCRIPTIONS_PER_OWNER) throw new Error("Too many Bot chats are open.");
    const key = `${host}\u0000${bot}`;
    let stream = this.streams.get(key);
    const created = !stream;
    if (!stream) {
      stream = {
        key,
        hostId: host,
        botId: bot,
        holders: new Set(),
        state: "waiting",
        stopped: false,
      };
      this.streams.set(key, stream);
    }
    const subscriptionId = `bot_${randomUUID()}`;
    stream.holders.add(subscriptionId);
    this.subscriptions.set(subscriptionId, { owner, key });
    if (created) void this.run(stream);
    const failed =
      stream.lastFailure ??
      (stream.state === "waiting" && !this.options.connection(host)
        ? this.options.unavailableReason?.(host)
        : undefined);
    return {
      subscriptionId,
      state: stream.state,
      ...(failed === undefined ? {} : { failed }),
    };
  }

  unsubscribe(subscriptionId: unknown, owner: string): boolean {
    if (typeof subscriptionId !== "string" || subscriptionId.length > 64) return false;
    const entry = this.subscriptions.get(subscriptionId);
    if (!entry || entry.owner !== owner) return false;
    this.subscriptions.delete(subscriptionId);
    const stream = this.streams.get(entry.key);
    if (!stream) return true;
    stream.holders.delete(subscriptionId);
    if (stream.holders.size === 0) this.stop(stream);
    return true;
  }

  releaseOwner(owner: string): void {
    for (const [subscriptionId, entry] of [...this.subscriptions])
      if (entry.owner === owner) this.unsubscribe(subscriptionId, owner);
  }

  /** The host connected, reconnected or failed: streams waiting on it look again. */
  wakeHost(hostId: string): void {
    for (const stream of this.streams.values()) {
      if (stream.hostId !== hostId) continue;
      stream.lastEventId = undefined;
      stream.lastFailure = undefined;
      stream.waiter?.();
    }
  }

  /** The host was disabled or removed: its streams end for good. */
  dropHost(hostId: string): void {
    for (const stream of [...this.streams.values()]) {
      if (stream.hostId !== hostId) continue;
      this.setState(stream, "gone");
      this.forget(stream);
    }
  }

  close(): void {
    if (this.closed) return;
    this.closed = true;
    for (const stream of [...this.streams.values()]) this.forget(stream);
  }

  private forget(stream: Stream): void {
    for (const subscriptionId of stream.holders) this.subscriptions.delete(subscriptionId);
    stream.holders.clear();
    this.stop(stream);
  }

  private stop(stream: Stream): void {
    stream.stopped = true;
    if (this.streams.get(stream.key) === stream) this.streams.delete(stream.key);
    stream.controller?.abort();
    stream.waiter?.();
  }

  private setState(stream: Stream, state: PeerBotSessionStreamState): void {
    if (stream.state === state) return;
    stream.state = state;
    this.options.broadcast(PEER_BOT_SESSION_CHANNEL, {
      kind: "state",
      hostId: stream.hostId,
      botId: stream.botId,
      state,
    });
  }

  private setFailed(stream: Stream, message: string): void {
    stream.lastFailure = message;
    this.options.broadcast(PEER_BOT_SESSION_CHANNEL, {
      kind: "failed",
      hostId: stream.hostId,
      botId: stream.botId,
      message,
    });
  }

  private wait(stream: Stream, ms?: number): Promise<void> {
    return new Promise((resolve) => {
      let timer: unknown;
      const done = () => {
        if (stream.waiter === done) stream.waiter = undefined;
        if (timer !== undefined) this.options.timers.clear(timer);
        resolve();
      };
      stream.waiter = done;
      if (ms !== undefined) timer = this.options.timers.set(done, ms);
    });
  }

  private async run(stream: Stream): Promise<void> {
    const alive = () => !this.closed && !stream.stopped;
    let failures = 0;
    // Clean closes reopened at once with nothing in between; a host that keeps
    // closing falls back to the backoff.
    let reopened = 0;
    while (alive()) {
      const connection = this.options.connection(stream.hostId);
      if (!connection) {
        stream.lastEventId = undefined;
        this.setState(stream, "waiting");
        const reason = this.options.unavailableReason?.(stream.hostId);
        if (reason !== undefined && stream.lastFailure !== reason) {
          this.setFailed(stream, reason);
        }
        await this.wait(stream);
        continue;
      }
      const controller = new AbortController();
      const abort = () => controller.abort();
      if (connection.signal.aborted) abort();
      else connection.signal.addEventListener("abort", abort, { once: true });
      stream.controller = controller;
      let failure: unknown;
      let closed = false;
      let recycled = false;
      const liveness = this.options.liveness?.register(stream.hostId, () => {
        recycled = true;
        controller.abort();
      });
      try {
        const end = (await this.options.request(
          stream.hostId,
          {
            path: `/bots/${encodeURIComponent(stream.botId)}/session/events`,
            signal: controller.signal,
            ...(stream.lastEventId === undefined ? {} : { lastEventId: stream.lastEventId }),
            onOpen: () => {
              liveness?.recordActivity();
              if (alive() && connection.current()) {
                stream.lastFailure = undefined;
                this.setState(stream, "streaming");
              }
            },
            onActivity: () => {
              liveness?.recordActivity();
            },
          },
          (frame) => {
            liveness?.recordActivity();
            if (failure !== undefined || !alive() || !connection.current()) return;
            try {
              const parsedFrame = parsePeerSseFrame(frame);
              const event = parsePeerBotSessionEvent(
                parseAidenRemoteJson(parsedFrame.data, "Bot session event"),
              );
              if (event.botId !== stream.botId) throw new PeerTransportError("invalid_response");
              // Every fresh connection opens with a snapshot; later or replayed frames prove it stays up.
              if (event.type !== "snapshot") failures = 0;
              if (event.type === "closed") {
                closed = true;
                stream.lastEventId = undefined;
              } else {
                if (event.type !== "snapshot") reopened = 0;
                stream.lastEventId = cursorForFrame(parsedFrame.id, event.epoch, event.seq);
              }
              if (event.type === "resync") {
                // Newer than this Mac understands: read the whole session again.
                this.options.broadcast(PEER_BOT_SESSION_CHANNEL, {
                  kind: "resync",
                  hostId: stream.hostId,
                  botId: stream.botId,
                });
                return;
              }
              this.options.broadcast(PEER_BOT_SESSION_CHANNEL, {
                kind: "event",
                hostId: stream.hostId,
                botId: stream.botId,
                event,
              });
            } catch (error) {
              failure =
                error instanceof PeerTransportError
                  ? error
                  : new PeerTransportError("invalid_response");
              controller.abort();
            }
          },
          { partition: "stream" },
        )) as PeerStreamEnd;
        if (failure !== undefined) throw failure;
        if (end.reason === "capped") continue;
        // The host ended the stream: the session closed (a reset or a reopen)
        // or the connection dropped. A new connection starts from a snapshot
        // after a close, or resumes from its cursor after a transient drop.
        if (closed && reopened++ < 2) continue;
        this.setState(stream, "waiting");
        if (!closed) {
          this.setFailed(stream, "The other device could not complete this request.");
        }
        failures += 1;
        await this.wait(stream, this.options.backoff(failures));
      } catch (error) {
        const cause = failure ?? error;
        if (!alive()) return;
        if (!connection.current()) {
          stream.lastEventId = undefined;
          continue;
        }
        if (recycled && failure === undefined) {
          failures = 0;
          await this.wait(stream, this.options.recycleDelay?.() ?? 0);
          continue;
        }
        if (connection.fail(cause)) {
          stream.lastEventId = undefined;
          this.setState(stream, "waiting");
          this.setFailed(stream, streamFailureMessage(cause));
          continue;
        }
        if (refused(cause, 409)) {
          // The session was closing while this attached: try again shortly.
          stream.lastEventId = undefined;
          this.setState(stream, "waiting");
          this.setFailed(stream, streamFailureMessage(cause));
          failures += 1;
          await this.wait(stream, this.options.backoff(failures));
          continue;
        }
        if (refused(cause, 404) || refused(cause, 403)) {
          // Deleted, or this Mac may no longer read it. Any other refusal (a
          // busy host's 429, a request it could not take just now) is retried.
          this.setState(stream, "gone");
          this.forget(stream);
          return;
        }
        this.setState(stream, "waiting");
        this.setFailed(stream, streamFailureMessage(cause));
        failures += 1;
        await this.wait(stream, this.options.backoff(failures));
      } finally {
        liveness?.unregister();
        connection.signal.removeEventListener("abort", abort);
        if (stream.controller === controller) stream.controller = undefined;
      }
    }
  }
}
