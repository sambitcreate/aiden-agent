import { randomBytes } from "node:crypto";
import type { ServerResponse } from "node:http";
import { openCursorSse, sseFrame, type CursorSseHandle } from "./aiden-remote-sse.js";
import { AidenRemoteServiceError } from "./aiden-remote-errors.js";
import {
  AIDEN_REMOTE_LIVE_VOICE_CHUNK_BYTES,
  AIDEN_REMOTE_LIVE_VOICE_CHUNK_MS,
  AIDEN_REMOTE_LIVE_VOICE_INPUT_SAMPLE_RATE,
  AIDEN_REMOTE_LIVE_VOICE_MAX_AUDIO_EVENT_BYTES,
  AIDEN_REMOTE_LIVE_VOICE_MAX_AUDIO_POST_BYTES,
  AIDEN_REMOTE_LIVE_VOICE_MAX_CAPTION_CHARACTERS,
  AIDEN_REMOTE_LIVE_VOICE_MAX_DURATION_SECONDS,
  AIDEN_REMOTE_LIVE_VOICE_MAX_FRAME_BYTES,
  AIDEN_REMOTE_LIVE_VOICE_OUTPUT_SAMPLE_RATE,
  isAidenRemoteLiveVoiceSessionId,
  parseAidenRemoteLiveVoiceStartRequest,
  type AidenRemoteLiveVoiceEndReason,
  type AidenRemoteLiveVoiceEvent,
  type AidenRemoteLiveVoiceStartResponse,
  type AidenRemoteLiveVoiceStatus,
  type AidenRemoteLiveVoiceUnavailableReason,
} from "./aiden-remote-live-voice-protocol.js";
import type { GeminiLiveProtocolEvent } from "./gemini-live/protocol.js";

/** Who asked. `current()` is false once the device's pairing is revoked. */
export interface AidenRemoteLiveVoiceAuthority {
  deviceId: string;
  current(): boolean;
}

/** The part of the host's Live protocol this relay drives. */
export interface AidenRemoteLiveVoiceProtocolPort {
  start(history: readonly []): Promise<void>;
  sendAudio(pcm: Uint8Array): void;
  sendJpeg(frame: Uint8Array): unknown;
  stop(reason?: "cancelled" | "user"): void;
}

export type AidenRemoteLiveVoiceCredential =
  | { apiKey: string }
  | { reason: Exclude<AidenRemoteLiveVoiceUnavailableReason, "disabled"> };

export interface AidenRemoteLiveVoiceScheduler {
  every(intervalMs: number, callback: () => void): () => void;
}

export interface AidenRemoteLiveVoiceOptions {
  /** The Live kill switch, the approved model and the person's Aiden Live setting together. */
  enabled(): boolean | Promise<boolean>;
  /** A local read of the computer's Google credential; never a network call. */
  credential(): Promise<AidenRemoteLiveVoiceCredential>;
  /** Whether camera stills may reach the session on this computer. */
  camera?(): boolean;
  /** Opens nothing until `start` is called on the result. */
  createProtocol(input: {
    apiKey: string;
    signal: AbortSignal;
    onEvent(event: GeminiLiveProtocolEvent): void;
  }): AidenRemoteLiveVoiceProtocolPort | Promise<AidenRemoteLiveVoiceProtocolPort>;
  /** A fixed, safe sentence for a failed start; never a provider's own text. */
  describeStartError?(error: unknown): string;
  now?(): number;
  scheduler?: AidenRemoteLiveVoiceScheduler;
  createSessionId?(): string;
  maxSessions?: number;
  idleMs?: number;
  maxDurationMs?: number;
}

export interface AidenRemoteLiveVoiceSubscription {
  /** Everything queued since the last pull. `end` is true after the `ended` event. */
  pull(): { events: AidenRemoteLiveVoiceEvent[]; end: boolean };
  close(): void;
}

/** Microphone audio is fed to the provider on this tick, one chunk at a time while it keeps up. */
export const AIDEN_REMOTE_LIVE_VOICE_PACE_MS = 36;
/** Admitted chunks in any rolling second stay under the provider's input ceiling. */
const MAX_CHUNKS_PER_SECOND = 29;
/**
 * At most 240 ms of microphone audio may wait; older chunks are dropped
 * first. The pace only smooths jitter between posts, so the provider always
 * hears the call close to live, even after audio held while connecting or a
 * network stall that bunches posts.
 */
const MAX_BACKLOG_CHUNKS = 6;
/** Past this many waiting chunks, a tick sends a second one so a late timer still catches up. */
const CATCH_UP_BACKLOG_CHUNKS = 2;
const MAX_QUEUED_EVENTS = 512;
const ENDED_RETENTION_MS = 30_000;
const DEFAULT_MAX_SESSIONS = 4;
const DEFAULT_IDLE_MS = 60_000;
/**
 * While a call runs, the Aiden Live switch and the Google key are read again
 * this often (local reads only), so turning Live off or removing the key on
 * the computer ends calls already running instead of only refusing new ones.
 */
const AVAILABILITY_RECHECK_MS = 5_000;
const UNAVAILABLE_MESSAGES: Record<AidenRemoteLiveVoiceUnavailableReason, string> = {
  disabled: "Aiden Live is turned off on your computer.",
  missing_google_credential:
    "Connect Google with an API key in Aiden Agent on your computer first.",
  google_oauth_unsupported:
    "Live needs a Google API key on your computer; a Google sign-in cannot start Live.",
  google_api_key_invalid: "The Google API key on your computer is not valid for Live.",
  unavailable: "Live is unavailable on your computer right now.",
};

interface CaptionLine {
  line: number;
  role: "user" | "model";
  text: string;
  /** The last fragment Google marked final; the next one is appended. */
  settled: boolean;
}

interface Session {
  readonly id: string;
  readonly authority: AidenRemoteLiveVoiceAuthority;
  readonly abort: AbortController;
  readonly startedAt: number;
  protocol: AidenRemoteLiveVoiceProtocolPort | null;
  open: boolean;
  ended: boolean;
  endedAt: number;
  lastAudioAt: number;
  backlog: Uint8Array[];
  sentAt: number[];
  events: AidenRemoteLiveVoiceEvent[];
  delivered: boolean;
  caption: CaptionLine | null;
  lines: number;
  wake: (() => void) | null;
}

const defaultScheduler: AidenRemoteLiveVoiceScheduler = {
  every(intervalMs, callback) {
    const timer = setInterval(callback, intervalMs);
    timer.unref?.();
    return () => clearInterval(timer);
  },
};

function joinFragments(current: string, next: string): string {
  const left = current.trim();
  const right = next.trim();
  if (!left) return right;
  if (!right || left === right) return left;
  if (right.startsWith(left)) return right;
  if (left.endsWith(right)) return left;
  const separator = /^[,.;:!?)]/u.test(right) || /[([]$/u.test(left) ? "" : " ";
  return `${left}${separator}${right}`;
}

function boundCaption(text: string): string {
  if (text.length <= AIDEN_REMOTE_LIVE_VOICE_MAX_CAPTION_CHARACTERS) return text;
  return `…${text.slice(text.length - AIDEN_REMOTE_LIVE_VOICE_MAX_CAPTION_CHARACTERS + 1)}`;
}

function validJpeg(bytes: Uint8Array): boolean {
  return (
    bytes.byteLength >= 4 &&
    bytes.byteLength <= AIDEN_REMOTE_LIVE_VOICE_MAX_FRAME_BYTES &&
    bytes[0] === 0xff &&
    bytes[1] === 0xd8 &&
    bytes[bytes.byteLength - 2] === 0xff &&
    bytes[bytes.byteLength - 1] === 0xd9
  );
}

function sessionGone(): AidenRemoteServiceError {
  return new AidenRemoteServiceError("stream_gone", "This Live call has ended.", 410);
}

/**
 * Relays a Live voice call between a paired phone and the computer's own Live
 * session. Each phone holds at most one call; a call ends when the person ends
 * it, when the phone starts another, after the time limit, after a minute with
 * no microphone audio, when the pairing is revoked, or when the host stops.
 * Nothing is written to disk: audio, frames and captions live only in memory
 * for the length of the call.
 */
export class AidenRemoteLiveVoiceService {
  private readonly sessions = new Map<string, Session>();
  private readonly byDevice = new Map<string, Session>();
  private cancelTimer: (() => void) | null = null;
  private closed = false;
  private recheckedAt = 0;
  private recheckInFlight: Promise<void> | null = null;
  private readonly now: () => number;
  private readonly maxSessions: number;
  private readonly idleMs: number;
  private readonly maxDurationMs: number;

  constructor(private readonly options: AidenRemoteLiveVoiceOptions) {
    this.now = options.now ?? Date.now;
    this.maxSessions = options.maxSessions ?? DEFAULT_MAX_SESSIONS;
    this.idleMs = options.idleMs ?? DEFAULT_IDLE_MS;
    this.maxDurationMs =
      options.maxDurationMs ?? AIDEN_REMOTE_LIVE_VOICE_MAX_DURATION_SECONDS * 1_000;
  }

  async status(): Promise<AidenRemoteLiveVoiceStatus> {
    const credential = await this.availability();
    if ("reason" in credential) {
      return {
        available: false,
        reason: credential.reason,
        message: UNAVAILABLE_MESSAGES[credential.reason],
      };
    }
    return {
      available: true,
      camera: this.cameraAllowed(),
      maxDurationSeconds: Math.floor(this.maxDurationMs / 1_000),
    };
  }

  /** Admits a call and connects in the background; `ready` or `ended` follows on the event stream. */
  async start(
    authority: AidenRemoteLiveVoiceAuthority,
    body: unknown,
  ): Promise<AidenRemoteLiveVoiceStartResponse> {
    try {
      parseAidenRemoteLiveVoiceStartRequest(body);
    } catch {
      throw new AidenRemoteServiceError(
        "invalid_request",
        "A Live call starts with an empty request.",
        400,
      );
    }
    if (this.closed)
      throw new AidenRemoteServiceError(
        "server_interrupted",
        "Aiden is stopping on your computer.",
        503,
        true,
      );
    if (!authority.current())
      throw new AidenRemoteServiceError(
        "credential_revoked",
        "This device is no longer paired.",
        403,
      );
    const credential = await this.availability();
    if ("reason" in credential) {
      throw new AidenRemoteServiceError(
        "capability_denied",
        UNAVAILABLE_MESSAGES[credential.reason],
        403,
      );
    }
    if (this.closed || !authority.current())
      throw new AidenRemoteServiceError(
        "credential_revoked",
        "This device is no longer paired.",
        403,
      );
    const previous = this.byDevice.get(authority.deviceId);
    if (previous) this.end(previous, "replaced");
    if (this.byDevice.size >= this.maxSessions) {
      throw new AidenRemoteServiceError(
        "rate_limited",
        "Your computer is already holding as many Live calls as it can.",
        429,
        true,
        { retryAfterSeconds: 30 },
      );
    }
    const now = this.now();
    const session: Session = {
      id: this.options.createSessionId?.() ?? `live_${randomBytes(18).toString("base64url")}`,
      authority,
      abort: new AbortController(),
      startedAt: now,
      protocol: null,
      open: false,
      ended: false,
      endedAt: 0,
      lastAudioAt: now,
      backlog: [],
      sentAt: [],
      events: [],
      delivered: false,
      caption: null,
      lines: 0,
      wake: null,
    };
    this.sessions.set(session.id, session);
    this.byDevice.set(authority.deviceId, session);
    // This start just read the switch and the key; the timer's next read follows the usual interval.
    this.recheckedAt = now;
    this.ensureTimer();
    void this.connect(session, credential.apiKey);
    return {
      sessionId: session.id,
      input: {
        encoding: "pcm_s16le",
        sampleRate: AIDEN_REMOTE_LIVE_VOICE_INPUT_SAMPLE_RATE,
        channels: 1,
        chunkMs: AIDEN_REMOTE_LIVE_VOICE_CHUNK_MS,
        maxBytesPerPost: AIDEN_REMOTE_LIVE_VOICE_MAX_AUDIO_POST_BYTES,
      },
      output: {
        encoding: "pcm_s16le",
        sampleRate: AIDEN_REMOTE_LIVE_VOICE_OUTPUT_SAMPLE_RATE,
        channels: 1,
      },
      camera: this.cameraAllowed(),
      maxDurationSeconds: Math.floor(this.maxDurationMs / 1_000),
    };
  }

  /** Queues one post of microphone audio: whole 40 ms chunks of 16 kHz mono PCM. */
  sendAudio(authority: AidenRemoteLiveVoiceAuthority, sessionId: string, pcm: Uint8Array): void {
    const session = this.activeSession(authority, sessionId);
    if (
      pcm.byteLength === 0 ||
      pcm.byteLength > AIDEN_REMOTE_LIVE_VOICE_MAX_AUDIO_POST_BYTES ||
      pcm.byteLength % AIDEN_REMOTE_LIVE_VOICE_CHUNK_BYTES !== 0
    ) {
      throw new AidenRemoteServiceError(
        "invalid_request",
        "Live audio is posted in whole 40 ms chunks of 16 kHz mono PCM.",
        400,
      );
    }
    session.lastAudioAt = this.now();
    for (let offset = 0; offset < pcm.byteLength; offset += AIDEN_REMOTE_LIVE_VOICE_CHUNK_BYTES) {
      session.backlog.push(pcm.slice(offset, offset + AIDEN_REMOTE_LIVE_VOICE_CHUNK_BYTES));
    }
    if (session.backlog.length > MAX_BACKLOG_CHUNKS)
      session.backlog.splice(0, session.backlog.length - MAX_BACKLOG_CHUNKS);
  }

  /** Hands one camera still to the session. Stills sent faster than once a second replace each other. */
  sendFrame(authority: AidenRemoteLiveVoiceAuthority, sessionId: string, jpeg: Uint8Array): void {
    const session = this.activeSession(authority, sessionId);
    if (!this.cameraAllowed())
      throw new AidenRemoteServiceError(
        "capability_denied",
        "The camera is not available for Live on your computer.",
        403,
      );
    if (!validJpeg(jpeg))
      throw new AidenRemoteServiceError(
        "invalid_request",
        "A Live camera still is one JPEG image.",
        400,
      );
    if (!session.open || !session.protocol) return;
    try {
      session.protocol.sendJpeg(jpeg);
    } catch {
      // The protocol already failed its own transport; the event stream says so.
    }
  }

  /** Ends the call. Ending a call that already ended is not an error. */
  stop(authority: AidenRemoteLiveVoiceAuthority, sessionId: string): void {
    if (!authority.current())
      throw new AidenRemoteServiceError(
        "credential_revoked",
        "This device is no longer paired.",
        403,
      );
    const session = this.sessions.get(sessionId);
    if (!session || session.authority.deviceId !== authority.deviceId) return;
    this.end(session, "user");
  }

  /** The single reader of a call's events. A new reader takes over from the last one. */
  subscribe(
    authority: AidenRemoteLiveVoiceAuthority,
    sessionId: string,
    wake: () => void,
  ): AidenRemoteLiveVoiceSubscription {
    if (!authority.current())
      throw new AidenRemoteServiceError(
        "credential_revoked",
        "This device is no longer paired.",
        403,
      );
    const session = isAidenRemoteLiveVoiceSessionId(sessionId)
      ? this.sessions.get(sessionId)
      : undefined;
    if (!session || session.authority.deviceId !== authority.deviceId || session.delivered)
      throw sessionGone();
    const previous = session.wake;
    session.wake = wake;
    previous?.();
    let closed = false;
    return {
      pull: () => {
        if (closed || session.wake !== wake) return { events: [], end: true };
        const events = session.events.splice(0, 64);
        const end = session.ended && session.events.length === 0;
        if (end) {
          session.delivered = true;
          this.sessions.delete(session.id);
        }
        return { events, end };
      },
      close: () => {
        closed = true;
        if (session.wake === wake) session.wake = null;
      },
    };
  }

  /**
   * Serves a call's events over SSE: one `data` frame per event, finishing
   * after `ended`. The connection drops when the device loses its pairing.
   */
  serveEvents(
    authority: AidenRemoteLiveVoiceAuthority,
    sessionId: string,
    response: ServerResponse,
  ): void {
    let handle: CursorSseHandle | null = null;
    const subscription = this.subscribe(authority, sessionId, () => handle?.wake());
    handle = openCursorSse(response, {
      pull: () => {
        if (!authority.current()) return { abort: true };
        const { events, end } = subscription.pull();
        return { frames: events.map((event) => sseFrame(undefined, event.type, event)), end };
      },
      onClose: () => subscription.close(),
    });
    if (!handle.closed) handle.wake();
  }

  revokeDevice(deviceId: string): void {
    const session = this.byDevice.get(deviceId);
    if (session) this.end(session, "revoked");
  }

  /** Ends every call because the Remote server is stopping; later calls may still start. */
  endAll(): void {
    for (const session of [...this.sessions.values()]) this.end(session, "host_stopped");
  }

  /**
   * Reads the Aiden Live switch and the Google credential again and ends every
   * running call when Live is no longer available on this computer. The
   * settings effects call it as soon as Live is turned off; the pacing timer
   * calls it every few seconds while a call runs.
   */
  recheckAvailability(): Promise<void> {
    if (this.recheckInFlight) return this.recheckInFlight;
    const running = [...this.sessions.values()].filter((session) => !session.ended);
    if (running.length === 0) return Promise.resolve();
    this.recheckedAt = this.now();
    const check = (async () => {
      const credential = await this.availability();
      if (!("reason" in credential)) return;
      // Only the calls that were running when the check began: a call admitted
      // since passed its own, newer check.
      for (const session of running)
        this.end(session, "host_stopped", UNAVAILABLE_MESSAGES[credential.reason]);
    })().finally(() => {
      this.recheckInFlight = null;
    });
    this.recheckInFlight = check;
    return check;
  }

  close(): void {
    if (this.closed) return;
    this.closed = true;
    for (const session of [...this.sessions.values()]) this.end(session, "host_stopped");
    this.cancelTimer?.();
    this.cancelTimer = null;
  }

  /** Live calls now held, for tests and diagnostics. */
  get activeCount(): number {
    return this.byDevice.size;
  }

  private async availability(): Promise<AidenRemoteLiveVoiceCredential | { reason: "disabled" }> {
    try {
      if (!(await this.options.enabled())) return { reason: "disabled" };
      return await this.options.credential();
    } catch {
      return { reason: "unavailable" };
    }
  }

  private cameraAllowed(): boolean {
    try {
      return this.options.camera?.() === true;
    } catch {
      return false;
    }
  }

  private activeSession(authority: AidenRemoteLiveVoiceAuthority, sessionId: string): Session {
    if (!authority.current())
      throw new AidenRemoteServiceError(
        "credential_revoked",
        "This device is no longer paired.",
        403,
      );
    const session = this.sessions.get(sessionId);
    if (!session || session.authority.deviceId !== authority.deviceId || session.ended)
      throw sessionGone();
    return session;
  }

  private async connect(session: Session, apiKey: string): Promise<void> {
    try {
      const protocol = await this.options.createProtocol({
        apiKey,
        signal: session.abort.signal,
        onEvent: (event) => this.onProtocolEvent(session, event),
      });
      if (session.ended) {
        protocol.stop("cancelled");
        return;
      }
      session.protocol = protocol;
      await protocol.start([]);
      if (session.ended) {
        protocol.stop("cancelled");
        return;
      }
      session.open = true;
    } catch (error) {
      if (session.ended) return;
      const message = this.options.describeStartError?.(error) ?? "The Live call could not start.";
      this.end(session, "failed", message);
    }
  }

  private onProtocolEvent(session: Session, event: GeminiLiveProtocolEvent): void {
    if (session.ended) return;
    switch (event.type) {
      case "ready":
        this.push(session, { type: "ready" });
        return;
      case "audio":
        for (
          let offset = 0;
          offset < event.pcm.byteLength;
          offset += AIDEN_REMOTE_LIVE_VOICE_MAX_AUDIO_EVENT_BYTES
        ) {
          const part = event.pcm.subarray(
            offset,
            Math.min(event.pcm.byteLength, offset + AIDEN_REMOTE_LIVE_VOICE_MAX_AUDIO_EVENT_BYTES),
          );
          this.push(session, { type: "audio", data: Buffer.from(part).toString("base64") });
        }
        return;
      case "playback_flush":
        this.sealCaption(session, "model");
        this.dropQueuedAudio(session);
        this.push(session, { type: "interrupted" });
        return;
      case "caption":
        this.caption(
          session,
          event.direction === "input" ? "user" : "model",
          event.text,
          event.final,
        );
        return;
      case "turn":
        if (event.state === "turn_complete") {
          this.sealCaption(session);
          this.push(session, { type: "turn_complete" });
        }
        return;
      case "error":
        // The provider's own wording never reaches the phone.
        this.end(session, "failed", "The Live call stopped on your computer.");
        return;
      case "reconnect_required":
        this.end(session, "failed", "The Live connection closed.");
        return;
      case "state":
        if (
          event.state === "failed" ||
          event.state === "disconnected" ||
          event.state === "closed"
        ) {
          this.end(session, "failed", "The Live connection closed.");
        }
        return;
      default:
        return;
    }
  }

  private caption(session: Session, role: "user" | "model", text: string, final: boolean): void {
    const current = session.caption;
    if (current && current.role === role) {
      current.text = boundCaption(
        current.settled ? joinFragments(current.text, text) : text.trim(),
      );
      current.settled = final;
    } else {
      this.sealCaption(session);
      session.lines += 1;
      session.caption = {
        line: session.lines,
        role,
        text: boundCaption(text.trim()),
        settled: final,
      };
    }
    const line = session.caption!;
    if (line.text.length === 0) return;
    this.push(session, {
      type: "caption",
      line: line.line,
      role: line.role,
      text: line.text,
      final: false,
    });
  }

  private sealCaption(session: Session, role?: "user" | "model"): void {
    const current = session.caption;
    if (!current || (role !== undefined && current.role !== role)) return;
    session.caption = null;
    if (current.text.length === 0) return;
    this.push(session, {
      type: "caption",
      line: current.line,
      role: current.role,
      text: current.text,
      final: true,
    });
  }

  private dropQueuedAudio(session: Session): void {
    session.events = session.events.filter((event) => event.type !== "audio");
  }

  private push(session: Session, event: AidenRemoteLiveVoiceEvent): void {
    session.events.push(event);
    if (session.events.length > MAX_QUEUED_EVENTS) {
      // A reader that fell behind loses the oldest reply audio first, never the call's end.
      const index = session.events.findIndex((queued) => queued.type === "audio");
      session.events.splice(index >= 0 ? index : 0, 1);
    }
    session.wake?.();
  }

  private end(session: Session, reason: AidenRemoteLiveVoiceEndReason, message?: string): void {
    if (session.ended) return;
    session.ended = true;
    session.open = false;
    session.endedAt = this.now();
    session.backlog = [];
    session.abort.abort();
    try {
      session.protocol?.stop(reason === "user" ? "user" : "cancelled");
    } catch {
      // Local close is best-effort; authority is already gone.
    }
    session.protocol = null;
    if (this.byDevice.get(session.authority.deviceId) === session)
      this.byDevice.delete(session.authority.deviceId);
    this.sealCaption(session);
    if (reason === "revoked") session.events = [];
    this.push(
      session,
      message === undefined ? { type: "ended", reason } : { type: "ended", reason, message },
    );
  }

  private ensureTimer(): void {
    if (this.cancelTimer || this.closed) return;
    const scheduler = this.options.scheduler ?? defaultScheduler;
    this.cancelTimer = scheduler.every(AIDEN_REMOTE_LIVE_VOICE_PACE_MS, () => this.tick());
  }

  /** One pacing tick: a chunk per open call (two while it is behind), after the time limits. */
  private tick(): void {
    const now = this.now();
    if (now - this.recheckedAt >= AVAILABILITY_RECHECK_MS) void this.recheckAvailability();
    for (const session of [...this.sessions.values()]) {
      if (session.ended) {
        if (now - session.endedAt > ENDED_RETENTION_MS || session.delivered)
          this.sessions.delete(session.id);
        continue;
      }
      if (!session.authority.current()) {
        this.end(session, "revoked");
        continue;
      }
      if (now - session.startedAt >= this.maxDurationMs) {
        this.end(session, "time_limit");
        continue;
      }
      if (now - session.lastAudioAt >= this.idleMs) {
        this.end(session, "idle");
        continue;
      }
      if (!session.open || !session.protocol || session.backlog.length === 0) continue;
      session.sentAt = session.sentAt.filter((time) => time > now - 1_000);
      const quota = session.backlog.length > CATCH_UP_BACKLOG_CHUNKS ? 2 : 1;
      for (
        let sent = 0;
        sent < quota && session.backlog.length > 0 && session.sentAt.length < MAX_CHUNKS_PER_SECOND;
        sent += 1
      ) {
        const chunk = session.backlog.shift()!;
        try {
          session.protocol.sendAudio(chunk);
          session.sentAt.push(now);
        } catch {
          // A chunk the protocol refuses is dropped; a failed transport ends the call by event.
        }
      }
    }
    if (this.sessions.size === 0) {
      this.cancelTimer?.();
      this.cancelTimer = null;
    }
  }
}
