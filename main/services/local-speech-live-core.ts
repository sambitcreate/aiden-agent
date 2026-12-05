// Live dictation text for on-device models. The recorder streams 16 kHz PCM
// here as it captures.
//
// - Models fast enough to re-decode while the user speaks (Parakeet on Metal)
//   get a preview: each session re-decodes the audio since the last pause, one
//   decode at a time, and publishes the words so far. The text that is pasted
//   still comes from one full decode after the user stops, so a preview only
//   ever shows words early; it never decides them.
// - Streaming models (Parakeet Unified, Nemotron Streaming) get a stream: the
//   worker decodes each chunk as it arrives, and when the user stops, the
//   stream's final text is the dictation, with no second decode. When the
//   stream fails, its worker dies, or it ends empty although the user spoke,
//   the whole recording is decoded in batch instead.
//
// Electron-free for tests.

import { MAX_PCM_SAMPLES } from "./local-speech-protocol.js";

export interface LiveTranscriptSnapshot {
  /** Words that held across two decodes, or that ended before a pause. */
  committed: string;
  /** The newest words, which the next decode may still change. */
  tentative: string;
}

export interface LivePreviewSessionOptions {
  /** One decode of 16 kHz mono PCM16; rejections end the preview. */
  decode: (pcm: Int16Array) => Promise<string>;
  publish: (snapshot: LiveTranscriptSnapshot) => void;
  onFailure?: (error: unknown) => void;
  now?: () => number;
  /** Runs `callback` after `ms`; returns a cancel function. */
  schedule?: (callback: () => void, ms: number) => () => void;
}

const SAMPLE_RATE = 16_000;
const FRAME_SAMPLES = 320; // 20 ms
/** Ten minutes, the same cap as a Gemini Live session. */
export const MAX_LIVE_PREVIEW_SAMPLES = SAMPLE_RATE * 600;
/** One push carries a few hundred milliseconds; ten seconds is a generous ceiling. */
export const MAX_LIVE_PREVIEW_PUSH_SAMPLES = SAMPLE_RATE * 10;
/** A new decode waits for at least this much new audio. */
const MIN_NEW_SAMPLES = SAMPLE_RATE * 0.3;
/** Decodes start no closer together than this, or 1.5× the last decode. */
const MIN_DECODE_INTERVAL_MS = 400;
/** 600 ms of quiet after speech ends a phrase; its text then stays put. */
const PAUSE_FRAMES = 30;
/** A phrase needs 200 ms of speech before a pause can end it. */
const MIN_SPEECH_FRAMES = 10;
/** Past 20 s without a pause, a phrase ends at its quietest recent frame. */
const MAX_WINDOW_SAMPLES = SAMPLE_RATE * 20;
const FORCED_CUT_SEARCH_FRAMES = 75; // 1.5 s
/** Below this RMS (about -40 dBFS) a frame is never speech. */
const MIN_SPEECH_RMS = 300;
/** The noise floor is the 10th-percentile frame energy of the last 5 s. */
const FLOOR_WINDOW_FRAMES = 250;
const FLOOR_PERCENTILE = 0.1;

function defaultSchedule(callback: () => void, ms: number): () => void {
  const timer = setTimeout(callback, ms);
  return () => clearTimeout(timer);
}

function words(text: string): string[] {
  return text.trim().split(/\s+/u).filter(Boolean);
}

/** Case and punctuation do not make a word unstable; the newest spelling is shown. */
function sameWord(left: string, right: string): boolean {
  const normalize = (word: string) => word.toLocaleLowerCase().replace(/[^\p{L}\p{N}']/gu, "");
  return normalize(left) === normalize(right);
}

/** The first index whose value is not below `value`. */
function sortedIndex(sorted: readonly number[], value: number): number {
  let low = 0;
  let high = sorted.length;
  while (low < high) {
    const middle = (low + high) >>> 1;
    if (sorted[middle]! < value) low = middle + 1;
    else high = middle;
  }
  return low;
}

function frameRms(samples: Int16Array, start: number): number {
  let sum = 0;
  for (let index = start; index < start + FRAME_SAMPLES; index += 1)
    sum += samples[index]! * samples[index]!;
  return Math.sqrt(sum / FRAME_SAMPLES);
}

export class LivePreviewSession {
  private samples = new Int16Array(SAMPLE_RATE * 10);
  private length = 0;
  /** Where the phrase being decoded starts; earlier audio is already committed. */
  private windowStart = 0;
  private readonly phrases: string[] = [];
  private hypothesis: string[] = [];
  private stableCount = 0;
  private decoding = false;
  private lastDecodeStartedAt = Number.NEGATIVE_INFINITY;
  private lastDecodeMs = 0;
  private decodedUpTo = 0;
  private cancelTimer: (() => void) | null = null;
  private stopped = false;
  private published: LiveTranscriptSnapshot = { committed: "", tentative: "" };
  // Pause detection over 20 ms frames.
  private frameCursor = 0;
  private readonly recentEnergy: number[] = [];
  private readonly sortedEnergy: number[] = [];
  private quietRun = 0;
  private speechFrames = 0;
  private readonly frameEnergy: number[] = [];
  private pendingCut: number | null = null;
  private readonly now: () => number;
  private readonly schedule: (callback: () => void, ms: number) => () => void;

  constructor(private readonly options: LivePreviewSessionOptions) {
    this.now = options.now ?? (() => performance.now());
    this.schedule = options.schedule ?? defaultSchedule;
  }

  /** Appends captured audio; audio past ten minutes is not previewed. */
  push(pcm: Int16Array): void {
    if (this.stopped || pcm.length === 0) return;
    const accepted = Math.min(pcm.length, MAX_LIVE_PREVIEW_SAMPLES - this.length);
    if (accepted <= 0) return;
    if (this.length + accepted > this.samples.length) {
      const grown = new Int16Array(
        Math.min(
          MAX_LIVE_PREVIEW_SAMPLES,
          Math.max(this.samples.length * 2, this.length + accepted),
        ),
      );
      grown.set(this.samples.subarray(0, this.length));
      this.samples = grown;
    }
    this.samples.set(pcm.subarray(0, accepted), this.length);
    this.length += accepted;
    this.detectPauses();
    this.pump();
  }

  /** Ends the preview; a decode already running finishes but publishes nothing. */
  stop(): void {
    this.stopped = true;
    this.cancelTimer?.();
    this.cancelTimer = null;
  }

  get active(): boolean {
    return !this.stopped;
  }

  snapshot(): LiveTranscriptSnapshot {
    return { ...this.published };
  }

  private detectPauses(): void {
    while (this.frameCursor + FRAME_SAMPLES <= this.length) {
      const start = this.frameCursor;
      this.frameCursor += FRAME_SAMPLES;
      const rms = frameRms(this.samples, start);
      this.frameEnergy.push(rms);
      this.trackFloor(rms);
      const speech = this.isSpeech(rms);
      if (speech) {
        this.speechFrames += 1;
        this.quietRun = 0;
      } else {
        this.quietRun += 1;
      }
      if (this.pendingCut !== null) continue;
      if (this.quietRun === PAUSE_FRAMES && this.speechFrames >= MIN_SPEECH_FRAMES) {
        // End the phrase in the middle of the pause.
        this.cutAt(this.frameCursor - (PAUSE_FRAMES / 2) * FRAME_SAMPLES);
      } else if (this.frameCursor - this.windowStart >= MAX_WINDOW_SAMPLES) {
        this.cutAt(this.quietestRecentFrame());
      }
    }
  }

  /**
   * Speech always has quiet gaps between words, so a low percentile of recent
   * frame energy tracks the room's noise, steady fan noise included.
   */
  private trackFloor(rms: number): void {
    this.recentEnergy.push(rms);
    this.sortedEnergy.splice(sortedIndex(this.sortedEnergy, rms), 0, rms);
    if (this.recentEnergy.length > FLOOR_WINDOW_FRAMES) {
      const oldest = this.recentEnergy.shift()!;
      this.sortedEnergy.splice(sortedIndex(this.sortedEnergy, oldest), 1);
    }
  }

  private isSpeech(rms: number): boolean {
    const floor =
      this.sortedEnergy[Math.floor((this.sortedEnergy.length - 1) * FLOOR_PERCENTILE)] ?? 0;
    return rms > Math.max(MIN_SPEECH_RMS, floor * 3);
  }

  private cutAt(sample: number): void {
    this.pendingCut = Math.max(this.windowStart + FRAME_SAMPLES, sample);
    this.speechFrames = 0;
  }

  private quietestRecentFrame(): number {
    const last = this.frameEnergy.length - 1;
    const first = Math.max(0, last - FORCED_CUT_SEARCH_FRAMES);
    let quietest = last;
    for (let frame = last; frame >= first; frame -= 1) {
      if (this.frameEnergy[frame]! < this.frameEnergy[quietest]!) quietest = frame;
    }
    return quietest * FRAME_SAMPLES;
  }

  private pump(): void {
    if (this.stopped || this.decoding) return;
    if (this.pendingCut !== null) {
      this.decode(this.windowStart, this.pendingCut, true);
      return;
    }
    if (this.speechFrames === 0) return;
    if (this.length - this.decodedUpTo < MIN_NEW_SAMPLES) return;
    const wait =
      this.lastDecodeStartedAt +
      Math.max(MIN_DECODE_INTERVAL_MS, 1.5 * this.lastDecodeMs) -
      this.now();
    if (wait > 0) {
      this.cancelTimer ??= this.schedule(() => {
        this.cancelTimer = null;
        this.pump();
      }, wait);
      return;
    }
    this.decode(this.windowStart, this.length, false);
  }

  private decode(start: number, end: number, endsPhrase: boolean): void {
    this.decoding = true;
    const startedAt = this.now();
    this.lastDecodeStartedAt = startedAt;
    this.decodedUpTo = end;
    void this.options
      .decode(this.samples.slice(start, end))
      .then((text) => {
        if (this.stopped) return;
        this.lastDecodeMs = this.now() - startedAt;
        if (endsPhrase) this.endPhrase(end, text);
        else this.revise(text);
        this.publish();
      })
      .catch((error: unknown) => {
        if (this.stopped) return;
        this.stop();
        this.options.onFailure?.(error);
      })
      .finally(() => {
        this.decoding = false;
        this.pump();
      });
  }

  private revise(text: string): void {
    const next = words(text);
    let stable = 0;
    while (
      stable < next.length &&
      stable < this.hypothesis.length &&
      sameWord(next[stable]!, this.hypothesis[stable]!)
    ) {
      stable += 1;
    }
    this.hypothesis = next;
    this.stableCount = stable;
  }

  private endPhrase(end: number, text: string): void {
    const phrase = text.trim();
    if (phrase) this.phrases.push(phrase);
    this.windowStart = end;
    this.decodedUpTo = Math.max(this.decodedUpTo, end);
    this.pendingCut = null;
    this.hypothesis = [];
    this.stableCount = 0;
    // Speech already heard after the cut belongs to the next phrase.
    this.speechFrames = this.countSpeechSince(end);
  }

  private countSpeechSince(sample: number): number {
    let count = 0;
    for (
      let frame = Math.floor(sample / FRAME_SAMPLES);
      frame < this.frameEnergy.length;
      frame += 1
    ) {
      if (this.isSpeech(this.frameEnergy[frame]!)) count += 1;
    }
    return count;
  }

  private publish(): void {
    const committed = [...this.phrases, ...this.hypothesis.slice(0, this.stableCount)].join(" ");
    const tentative = this.hypothesis.slice(this.stableCount).join(" ");
    if (committed === this.published.committed && tentative === this.published.tentative) return;
    this.published = { committed, tentative };
    this.options.publish(this.snapshot());
  }
}

/** One live stream in the speech worker. Every call after a failure may reject. */
export interface LiveStreamDriver {
  /** Opens the stream (loading the model if needed); rejects when it cannot start. */
  start(): Promise<void>;
  /** Decodes the next audio; resolves the stream's text so far. */
  feed(pcm: Int16Array): Promise<LiveTranscriptSnapshot>;
  /** Flushes the stream and resolves its final text. The stream then ends. */
  finalize(): Promise<string>;
  /** Ends the stream without a result. Never throws; safe after finalize. */
  cancel(): void;
}

export interface StreamingSessionOptions {
  driver: LiveStreamDriver;
  publish: (snapshot: LiveTranscriptSnapshot) => void;
  /** The stream failed while recording; the final text will come from a batch decode. */
  onFailure?: (error: unknown) => void;
  /** No audio arrived for STREAM_IDLE_MS before the stream was finished: its owner is gone. */
  onIdle?: () => void;
  schedule?: (callback: () => void, ms: number) => () => void;
}

/** One feed carries at most this much queued audio (10 s). */
const MAX_STREAM_FEED_SAMPLES = SAMPLE_RATE * 10;
/**
 * A stream that gets no audio for this long was abandoned (its recording ended
 * without a final transcription), so it is cancelled and its model lease ends.
 */
export const STREAM_IDLE_MS = 15_000;

/** FNV-1a over PCM16 samples, so the final recording can be matched to the audio the stream saw. */
function hashSamples(hash: number, pcm: Int16Array): number {
  let value = hash;
  for (let index = 0; index < pcm.length; index += 1) {
    const sample = pcm[index]! & 0xffff;
    value = Math.imul(value ^ (sample & 0xff), 0x01000193);
    value = Math.imul(value ^ (sample >>> 8), 0x01000193);
  }
  return value >>> 0;
}
const HASH_SEED = 0x811c9dc5;

/** Speech needs at least 200 ms of frames clearly above the recording's own noise floor. */
export function containsSpeech(pcm: Int16Array): boolean {
  const frames = Math.floor(pcm.length / FRAME_SAMPLES);
  if (frames === 0) return false;
  const energy: number[] = [];
  for (let frame = 0; frame < frames; frame += 1) energy.push(frameRms(pcm, frame * FRAME_SAMPLES));
  const sorted = [...energy].sort((left, right) => left - right);
  const floor = sorted[Math.floor((sorted.length - 1) * FLOOR_PERCENTILE)] ?? 0;
  const threshold = Math.max(MIN_SPEECH_RMS, floor * 3);
  let speech = 0;
  for (const rms of energy) if (rms > threshold) speech += 1;
  return speech >= MIN_SPEECH_FRAMES;
}

function cancellationError(): Error {
  const error = new Error("On-device transcription was cancelled.");
  error.name = "AbortError";
  return error;
}

/** Resolves `promise`, or rejects as cancelled once `signal` aborts (calling `onAbort` first). */
function abortable<T>(
  promise: Promise<T>,
  signal: AbortSignal | undefined,
  onAbort: () => void,
): Promise<T> {
  if (!signal) return promise;
  if (signal.aborted) {
    onAbort();
    return Promise.reject(cancellationError());
  }
  return new Promise<T>((resolve, reject) => {
    const abort = () => {
      onAbort();
      reject(cancellationError());
    };
    signal.addEventListener("abort", abort, { once: true });
    promise.then(
      (value) => {
        signal.removeEventListener("abort", abort);
        resolve(value);
      },
      (error: unknown) => {
        signal.removeEventListener("abort", abort);
        reject(error);
      },
    );
  });
}

/**
 * A recording decoded by a streaming model as it is captured. Audio is fed
 * one chunk at a time (chunks that queue up meanwhile are joined), and each
 * feed publishes the stream's committed and tentative words.
 */
export class StreamingLiveSession {
  private queue: Int16Array[] = [];
  private queued = 0;
  /** Samples accepted so far, and their hash: the prefix of the recording the stream has. */
  private received = 0;
  private hash = HASH_SEED;
  private feeding = false;
  private failed = false;
  private stopped = false;
  private finishing = false;
  private opened = false;
  private readonly started: Promise<boolean>;
  private drained: Array<() => void> = [];
  private cancelIdle: (() => void) | null = null;
  private published: LiveTranscriptSnapshot = { committed: "", tentative: "" };
  private readonly schedule: (callback: () => void, ms: number) => () => void;

  constructor(private readonly options: StreamingSessionOptions) {
    this.schedule = options.schedule ?? defaultSchedule;
    this.started = options.driver.start().then(
      () => {
        this.opened = true;
        this.pump();
        return true;
      },
      (error: unknown) => {
        this.fail(error);
        return false;
      },
    );
    this.armIdle();
  }

  get active(): boolean {
    return !this.stopped && !this.failed;
  }

  snapshot(): LiveTranscriptSnapshot {
    return { ...this.published };
  }

  /** Appends captured audio; nothing past 30 minutes, or after the session ends or finishes. */
  push(pcm: Int16Array): void {
    if (!this.active || this.finishing || pcm.length === 0) return;
    this.armIdle();
    this.enqueue(pcm);
    this.pump();
  }

  /** Ends the stream without a result. */
  stop(): void {
    if (this.stopped) return;
    this.stopped = true;
    this.clearIdle();
    this.queue = [];
    this.queued = 0;
    // A failed stream was already cancelled.
    if (!this.failed) this.options.driver.cancel();
    this.release();
  }

  /**
   * The dictation's text from the stream, given the whole recording: the audio
   * the stream has not seen yet is fed first. Resolves null when the caller
   * must decode `pcm` in batch instead: the stream failed or ended, the
   * recording is not the audio it saw, or it found no words in speech.
   * Rejects as cancelled when `signal` aborts.
   */
  async finish(pcm: Int16Array, signal?: AbortSignal): Promise<string | null> {
    if (this.finishing || this.stopped) return null;
    this.finishing = true;
    this.clearIdle();
    const cancel = () => this.stop();
    try {
      if (this.failed) return this.giveUp();
      if (
        this.received > pcm.length ||
        hashSamples(HASH_SEED, pcm.subarray(0, this.received)) !== this.hash
      ) {
        return this.giveUp();
      }
      if (pcm.length > this.received) this.enqueue(pcm.subarray(this.received));
      if (!(await abortable(this.started, signal, cancel))) return this.giveUp();
      this.pump();
      await abortable(this.drain(), signal, cancel);
      if (this.failed || this.stopped) return this.giveUp();
      let text: string;
      try {
        text = (await abortable(this.options.driver.finalize(), signal, cancel)).trim();
      } catch (error) {
        if (signal?.aborted) throw error;
        return this.giveUp();
      }
      this.stopped = true;
      if (!text && containsSpeech(pcm)) return null;
      return text;
    } finally {
      this.release();
    }
  }

  private giveUp(): null {
    this.stop();
    return null;
  }

  private enqueue(pcm: Int16Array): void {
    const accepted = Math.min(pcm.length, MAX_PCM_SAMPLES - this.received);
    if (accepted <= 0) return;
    const part = pcm.subarray(0, accepted);
    this.hash = hashSamples(this.hash, part);
    this.received += accepted;
    // A copy: the caller may reuse its buffer before the feed reaches the worker.
    this.queue.push(part.slice());
    this.queued += accepted;
  }

  private pump(): void {
    if (!this.opened || this.feeding || this.failed || this.stopped) return;
    if (this.queued === 0) {
      this.release();
      return;
    }
    const size = Math.min(this.queued, MAX_STREAM_FEED_SAMPLES);
    const chunk = new Int16Array(size);
    let filled = 0;
    while (filled < size) {
      const head = this.queue[0]!;
      const take = Math.min(head.length, size - filled);
      chunk.set(head.subarray(0, take), filled);
      filled += take;
      if (take === head.length) this.queue.shift();
      else this.queue[0] = head.subarray(take);
    }
    this.queued -= size;
    this.feeding = true;
    void this.options.driver
      .feed(chunk)
      .then((snapshot) => {
        if (this.stopped || this.failed) return;
        if (
          snapshot.committed === this.published.committed &&
          snapshot.tentative === this.published.tentative
        )
          return;
        this.published = { committed: snapshot.committed, tentative: snapshot.tentative };
        if (!this.finishing) this.options.publish(this.snapshot());
      })
      .catch((error: unknown) => this.fail(error))
      .finally(() => {
        this.feeding = false;
        this.pump();
      });
  }

  private fail(error: unknown): void {
    if (this.failed || this.stopped) return;
    this.failed = true;
    this.queue = [];
    this.queued = 0;
    this.options.driver.cancel();
    this.release();
    if (!this.finishing) this.options.onFailure?.(error);
  }

  /** Resolves once every queued chunk has been fed, or the stream has ended. */
  private drain(): Promise<void> {
    if (this.failed || this.stopped || (!this.feeding && this.queued === 0))
      return Promise.resolve();
    return new Promise((resolve) => this.drained.push(resolve));
  }

  private release(): void {
    if (this.feeding && !this.failed && !this.stopped) return;
    if (!this.failed && !this.stopped && this.queued > 0) return;
    for (const resolve of this.drained.splice(0)) resolve();
  }

  private armIdle(): void {
    this.clearIdle();
    this.cancelIdle = this.schedule(() => {
      this.cancelIdle = null;
      if (this.finishing || this.stopped) return;
      this.stop();
      this.options.onIdle?.();
    }, STREAM_IDLE_MS);
  }

  private clearIdle(): void {
    this.cancelIdle?.();
    this.cancelIdle = null;
  }
}

/**
 * The dictation's final text: the stream's, when it has one, else one batch
 * decode of the whole recording. A cancel is never retried in batch.
 */
export async function finishStreamOrBatch(
  stream: StreamingLiveSession | null,
  pcm: Int16Array,
  batch: () => Promise<string>,
  options: { signal?: AbortSignal; onFallback?: () => void } = {},
): Promise<string> {
  if (stream) {
    const text = await stream.finish(pcm, options.signal);
    if (text !== null) return text;
    options.onFallback?.();
  }
  options.signal?.throwIfAborted();
  return batch();
}

/** The renderer document a preview belongs to and publishes to. */
export interface LivePreviewOwner {
  id: number;
  documentId: string;
  send(channel: "voice:stream-text", payload: { sessionId: string } & LiveTranscriptSnapshot): void;
  onInvalidated(listener: () => void): () => void;
}

export interface LivePreviewManagerDeps {
  /** True when `modelId` is installed and fast enough to preview. */
  supportsLivePreview: (modelId: string) => boolean;
  decode: (pcm: Int16Array, modelId: string) => Promise<string>;
  /** True when `modelId` is an installed streaming model. */
  supportsStreaming?: (modelId: string) => boolean;
  /** A new stream on `modelId`; required with `supportsStreaming`. */
  openStream?: (modelId: string) => LiveStreamDriver;
  newId: () => string;
  warn?: (message: string) => void;
  schedule?: LivePreviewSessionOptions["schedule"];
  now?: () => number;
}

interface ManagedSession {
  id: string;
  ownerKey: string;
  modelId: string;
  session: LivePreviewSession | StreamingLiveSession;
  removeInvalidation: () => void;
}

/** One live preview per renderer document: a new start or a final transcription ends the last one. */
export class LivePreviewManager {
  private readonly sessions = new Map<string, ManagedSession>();
  private readonly byOwner = new Map<string, string>();

  constructor(private readonly deps: LivePreviewManagerDeps) {}

  /**
   * Starts live text for `modelId`. `streaming` sessions decode the dictation
   * itself: the owner hands them to its final transcription (`takeStream`)
   * instead of stopping them.
   */
  start(
    owner: LivePreviewOwner,
    modelId: string,
  ): { sessionId: string; streaming: boolean } | null {
    this.stopOwner(owner);
    const streaming =
      this.deps.openStream !== undefined && this.deps.supportsStreaming?.(modelId) === true;
    if (!streaming && !this.deps.supportsLivePreview(modelId)) return null;
    const id = this.deps.newId();
    const ownerKey = `${owner.id}:${owner.documentId}`;
    const publish = (snapshot: LiveTranscriptSnapshot) =>
      owner.send("voice:stream-text", { sessionId: id, ...snapshot });
    const onFailure = (error: unknown) => {
      const reason = error instanceof Error ? error.message : String(error);
      this.deps.warn?.(
        streaming
          ? `Live transcription stopped; the dictation will be decoded when it ends: ${reason}`
          : `Live dictation text stopped: ${reason}`,
      );
      this.end(id);
    };
    const session = streaming
      ? new StreamingLiveSession({
          driver: this.deps.openStream!(modelId),
          publish,
          onFailure,
          onIdle: () => this.end(id),
          schedule: this.deps.schedule,
        })
      : new LivePreviewSession({
          decode: (pcm) => this.deps.decode(pcm, modelId),
          publish,
          onFailure,
          schedule: this.deps.schedule,
          now: this.deps.now,
        });
    const removeInvalidation = owner.onInvalidated(() => this.end(id));
    this.sessions.set(id, { id, ownerKey, modelId, session, removeInvalidation });
    this.byOwner.set(ownerKey, id);
    return { sessionId: id, streaming };
  }

  /**
   * The owner's final transcription is starting. Its live stream on `modelId`,
   * if any, now belongs to the caller, which must `finish` or `stop` it; any
   * other session of the owner ends, so no preview decode queues behind it.
   */
  takeStream(owner: LivePreviewOwner, modelId: string): StreamingLiveSession | null {
    const ownerKey = `${owner.id}:${owner.documentId}`;
    const id = this.byOwner.get(ownerKey);
    const record = id ? this.sessions.get(id) : undefined;
    if (
      !record ||
      !(record.session instanceof StreamingLiveSession) ||
      record.modelId !== modelId ||
      !record.session.active
    ) {
      this.stopOwner(owner);
      return null;
    }
    this.sessions.delete(record.id);
    this.byOwner.delete(ownerKey);
    record.removeInvalidation();
    return record.session;
  }

  /** Audio for a session this owner started; anything else is ignored. */
  push(owner: LivePreviewOwner, sessionId: string, pcm: Int16Array): void {
    const record = this.sessions.get(sessionId);
    if (!record || record.ownerKey !== `${owner.id}:${owner.documentId}`) return;
    record.session.push(pcm);
  }

  stop(owner: LivePreviewOwner, sessionId: string): void {
    const record = this.sessions.get(sessionId);
    if (record?.ownerKey === `${owner.id}:${owner.documentId}`) this.end(sessionId);
  }

  /** The owner's preview or stream must stop: a new start, a reload, or a final transcription without it. */
  stopOwner(owner: LivePreviewOwner): void {
    const id = this.byOwner.get(`${owner.id}:${owner.documentId}`);
    if (id) this.end(id);
  }

  get size(): number {
    return this.sessions.size;
  }

  private end(sessionId: string): void {
    const record = this.sessions.get(sessionId);
    if (!record) return;
    this.sessions.delete(sessionId);
    if (this.byOwner.get(record.ownerKey) === sessionId) this.byOwner.delete(record.ownerKey);
    record.session.stop();
    record.removeInvalidation();
  }
}
