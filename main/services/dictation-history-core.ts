// Device-local dictation history: an index of recent dictations plus the
// recordings the audio policy keeps. Electron-free; the Electron wrapper in
// dictation-history.ts supplies the userData directory, the settings, and the
// change broadcast.
//
// Layout: <directory>/index.json and <directory>/audio/<id>.<wav|webm>. The
// directory is 0700 and every file 0600. Every write is atomic (stage, fsync,
// rename). Audio is written before the index entry that names it and removed
// after the index entry that named it is gone, so a crash can only leave an
// unreferenced file, which the next open deletes.

import * as fs from "node:fs/promises";
import * as path from "node:path";
import { writeFileAtomic, writeJsonAtomic } from "./durable-fs.js";
import { isRecord } from "../shared/guards.js";
import {
  CLOUD_CHUNK_SAMPLE_RATE,
  CLOUD_CHUNK_THRESHOLD_SECONDS,
  cloudTranscriptionBudgetMs,
  planCloudChunks,
  transcribeCloudChunks,
} from "../../renderer/lib/cloud-transcription-chunks.js";
import { encodeMonoInt16Wav } from "../../renderer/lib/wav-audio.js";
import {
  DICTATION_HISTORY_MAX_AUDIO_BYTES,
  DICTATION_HISTORY_MAX_AUDIO_UPLOAD_BYTES,
  DICTATION_HISTORY_MAX_ENTRIES,
  dictationHistoryRetentionMs,
  type DictationHistoryAudioMime,
  type DictationHistoryItem,
  type DictationHistoryOutcome,
  type DictationHistoryPolicy,
  type DictationHistoryProvider,
  type DictationHistoryStatus,
} from "../../renderer/shared/dictation-history.js";

const INDEX_FILE = "index.json";
const AUDIO_DIRECTORY = "audio";
const INDEX_VERSION = 1;
const DIRECTORY_MODE = 0o700;
const FILE_MODE = 0o600;
const MAX_TEXT_LENGTH = 100_000;
const MAX_ERROR_LENGTH = 1_000;
const MAX_MODEL_ID_LENGTH = 128;
const MAX_DURATION_SECONDS = 4 * 60 * 60;
const ID_PATTERN = /^[A-Za-z0-9-]{1,64}$/u;

export interface StoredAudio {
  file: string;
  mimeType: DictationHistoryAudioMime;
  bytes: number;
}

export interface DictationHistoryEntry extends Omit<DictationHistoryItem, "audio"> {
  audio?: StoredAudio;
}

export interface DictationAudio {
  bytes: Uint8Array;
  mimeType: DictationHistoryAudioMime;
}

export interface DictationHistoryRecord {
  id: string;
  status: DictationHistoryStatus;
  text: string;
  rawText?: string;
  error?: string;
  provider: DictationHistoryProvider;
  modelId?: string;
  durationSeconds: number;
  outcome?: DictationHistoryOutcome;
  audio?: DictationAudio;
}

export interface DictationHistoryStoreDeps {
  directory: string;
  now: () => number;
  policy: () => Promise<DictationHistoryPolicy> | DictationHistoryPolicy;
  /** Called after every change that a History page would show. */
  onChange?: () => void;
  log?: (message: string, error?: unknown) => void;
  maxEntries?: number;
  maxAudioBytes?: number;
}

export function isDictationHistoryId(value: unknown): value is string {
  return typeof value === "string" && ID_PATTERN.test(value);
}

function boundedText(value: unknown, max: number): string | undefined {
  return typeof value === "string" ? value.slice(0, max) : undefined;
}

function audioExtension(mimeType: DictationHistoryAudioMime): "wav" | "webm" {
  return mimeType === "audio/wav" ? "wav" : "webm";
}

function startsWith(bytes: Uint8Array, prefix: readonly number[], offset = 0): boolean {
  if (bytes.byteLength < offset + prefix.length) return false;
  return prefix.every((value, index) => bytes[offset + index] === value);
}

const RIFF = [0x52, 0x49, 0x46, 0x46];
const WAVE = [0x57, 0x41, 0x56, 0x45];
const EBML = [0x1a, 0x45, 0xdf, 0xa3];

/** Recognize the two container formats dictation produces from their bytes, not a claimed type. */
export function sniffDictationAudio(bytes: Uint8Array): DictationHistoryAudioMime | null {
  if (startsWith(bytes, RIFF) && startsWith(bytes, WAVE, 8)) return "audio/wav";
  if (startsWith(bytes, EBML)) return "audio/webm";
  return null;
}

export interface ParsedDictationCapture {
  durationSeconds: number;
  modelId?: string;
  audio?: DictationAudio;
}

/**
 * Validate the capture report an untrusted pill sends with a result or an
 * error. Audio that is too large, not a WAV/WebM container, or of the wrong
 * shape is dropped; the rest of the report still counts.
 */
export function parseDictationCapture(value: unknown): ParsedDictationCapture | undefined {
  if (!isRecord(value)) return undefined;
  const duration = value.durationSeconds;
  if (typeof duration !== "number" || !Number.isFinite(duration) || duration < 0) return undefined;
  const parsed: ParsedDictationCapture = {
    durationSeconds: Math.min(duration, MAX_DURATION_SECONDS),
  };
  if (typeof value.modelId === "string" && value.modelId.trim()) {
    parsed.modelId = value.modelId.trim().slice(0, MAX_MODEL_ID_LENGTH);
  }
  const raw = value.audio;
  const bytes =
    raw instanceof ArrayBuffer ? new Uint8Array(raw) : raw instanceof Uint8Array ? raw : null;
  if (
    bytes &&
    bytes.byteLength > 0 &&
    bytes.byteLength <= DICTATION_HISTORY_MAX_AUDIO_UPLOAD_BYTES
  ) {
    const mimeType = sniffDictationAudio(bytes);
    if (mimeType) parsed.audio = { bytes: new Uint8Array(bytes), mimeType };
  }
  return parsed;
}

/**
 * 16 kHz mono PCM16 samples from a WAV the pill (or History) encoded. Any other
 * layout is refused, because on-device models take exactly that format.
 */
export function pcm16FromDictationWav(bytes: Uint8Array): Int16Array {
  if (sniffDictationAudio(bytes) !== "audio/wav")
    throw new Error("The saved recording isn't a WAV file.");
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  let offset = 12;
  let format: { channels: number; sampleRate: number; bits: number; codec: number } | null = null;
  while (offset + 8 <= bytes.byteLength) {
    const id = String.fromCharCode(...bytes.subarray(offset, offset + 4));
    const size = view.getUint32(offset + 4, true);
    const body = offset + 8;
    if (id === "fmt " && size >= 16 && body + 16 <= bytes.byteLength) {
      format = {
        codec: view.getUint16(body, true),
        channels: view.getUint16(body + 2, true),
        sampleRate: view.getUint32(body + 4, true),
        bits: view.getUint16(body + 14, true),
      };
    } else if (id === "data") {
      if (
        !format ||
        format.codec !== 1 ||
        format.channels !== 1 ||
        format.sampleRate !== 16_000 ||
        format.bits !== 16
      ) {
        throw new Error("The saved recording isn't 16 kHz mono audio.");
      }
      const length = Math.min(size, bytes.byteLength - body) & ~1;
      if (length <= 0) throw new Error("The saved recording is empty.");
      const samples = new Int16Array(length / 2);
      for (let index = 0; index < samples.length; index += 1) {
        samples[index] = view.getInt16(body + index * 2, true);
      }
      return samples;
    }
    offset = body + size + (size % 2);
  }
  throw new Error("The saved recording has no audio data.");
}

function parseStoredAudio(value: unknown, id: string): StoredAudio | undefined {
  if (!isRecord(value)) return undefined;
  const mimeType = value.mimeType;
  if (mimeType !== "audio/wav" && mimeType !== "audio/webm") return undefined;
  const file = `${id}.${audioExtension(mimeType)}`;
  if (value.file !== file) return undefined;
  const bytes = value.bytes;
  if (typeof bytes !== "number" || !Number.isSafeInteger(bytes) || bytes <= 0) return undefined;
  return { file, mimeType, bytes };
}

function parseEntry(value: unknown): DictationHistoryEntry | null {
  if (!isRecord(value) || !isDictationHistoryId(value.id)) return null;
  const { id } = value;
  if (typeof value.createdAt !== "number" || !Number.isFinite(value.createdAt)) return null;
  if (value.status !== "completed" && value.status !== "failed") return null;
  if (value.provider !== "local" && value.provider !== "openai" && value.provider !== "gemini")
    return null;
  const duration = value.durationSeconds;
  if (typeof duration !== "number" || !Number.isFinite(duration) || duration < 0) return null;
  const entry: DictationHistoryEntry = {
    id,
    createdAt: value.createdAt,
    status: value.status,
    text: boundedText(value.text, MAX_TEXT_LENGTH) ?? "",
    provider: value.provider,
    durationSeconds: Math.min(duration, MAX_DURATION_SECONDS),
    starred: value.starred === true,
  };
  const rawText = boundedText(value.rawText, MAX_TEXT_LENGTH);
  if (rawText) entry.rawText = rawText;
  const error = boundedText(value.error, MAX_ERROR_LENGTH);
  if (error && entry.status === "failed") entry.error = error;
  const modelId = boundedText(value.modelId, MAX_MODEL_ID_LENGTH);
  if (modelId) entry.modelId = modelId;
  if (value.outcome === "pasted" || value.outcome === "copied") entry.outcome = value.outcome;
  const audio = parseStoredAudio(value.audio, id);
  if (audio) entry.audio = audio;
  return entry;
}

function toItem(entry: DictationHistoryEntry): DictationHistoryItem {
  const { audio, ...rest } = entry;
  return audio ? { ...rest, audio: { mimeType: audio.mimeType, bytes: audio.bytes } } : rest;
}

function newestFirst(a: DictationHistoryEntry, b: DictationHistoryEntry): number {
  return b.createdAt - a.createdAt;
}

/** Entries kept and audio files to delete after applying the policy and caps. */
export function planDictationHistoryPrune(
  entries: readonly DictationHistoryEntry[],
  policy: DictationHistoryPolicy,
  now: number,
  limits: { maxEntries: number; maxAudioBytes: number } = {
    maxEntries: DICTATION_HISTORY_MAX_ENTRIES,
    maxAudioBytes: DICTATION_HISTORY_MAX_AUDIO_BYTES,
  },
): { entries: DictationHistoryEntry[]; removedFiles: string[] } {
  const removedFiles: string[] = [];
  const windowMs = dictationHistoryRetentionMs(policy.retention);
  if (windowMs === null) {
    for (const entry of entries) if (entry.audio) removedFiles.push(entry.audio.file);
    return { entries: [], removedFiles };
  }
  const dropAudio = (entry: DictationHistoryEntry): DictationHistoryEntry => {
    if (!entry.audio) return entry;
    removedFiles.push(entry.audio.file);
    const { audio: _audio, ...rest } = entry;
    return rest;
  };
  const cutoff = now - windowMs;
  let kept: DictationHistoryEntry[] = [];
  for (const entry of [...entries].sort(newestFirst)) {
    if (!entry.starred && entry.createdAt < cutoff) {
      dropAudio(entry);
      continue;
    }
    // "None" keeps no recordings at all. "Failed" keeps a finished dictation's
    // recording only while it is starred.
    if (
      policy.audio === "none" ||
      (policy.audio === "failed" && entry.status === "completed" && !entry.starred)
    ) {
      kept.push(dropAudio(entry));
    } else {
      kept.push(entry);
    }
  }
  // Entry cap: the oldest unstarred entries go first; starred ones only when
  // they alone exceed the cap.
  if (kept.length > limits.maxEntries) {
    let excess = kept.length - limits.maxEntries;
    const evicted = new Set<DictationHistoryEntry>();
    for (const starredPass of [false, true]) {
      for (let index = kept.length - 1; index >= 0 && excess > 0; index -= 1) {
        const entry = kept[index];
        if (entry.starred !== starredPass || evicted.has(entry)) continue;
        evicted.add(entry);
        dropAudio(entry);
        excess -= 1;
      }
    }
    kept = kept.filter((entry) => !evicted.has(entry));
  }
  // Audio cap: the oldest unstarred recordings go first, keeping their text.
  let audioBytes = kept.reduce((total, entry) => total + (entry.audio?.bytes ?? 0), 0);
  for (const starredPass of [false, true]) {
    for (let index = kept.length - 1; index >= 0 && audioBytes > limits.maxAudioBytes; index -= 1) {
      const entry = kept[index];
      if (entry.starred !== starredPass || !entry.audio) continue;
      audioBytes -= entry.audio.bytes;
      kept[index] = dropAudio(entry);
    }
  }
  return { entries: kept, removedFiles };
}

/** Index and audio for recent dictations. Every operation is serialized. */
export class DictationHistoryStore {
  private entries: DictationHistoryEntry[] | null = null;
  private queue: Promise<unknown> = Promise.resolve();

  constructor(private readonly deps: DictationHistoryStoreDeps) {}

  private get indexPath(): string {
    return path.join(this.deps.directory, INDEX_FILE);
  }

  private get audioDirectory(): string {
    return path.join(this.deps.directory, AUDIO_DIRECTORY);
  }

  private exclusive<T>(operation: () => Promise<T>): Promise<T> {
    const run = this.queue.then(operation, operation);
    this.queue = run.catch(() => undefined);
    return run;
  }

  private log(message: string, error?: unknown): void {
    this.deps.log?.(message, error);
  }

  private limits() {
    return {
      maxEntries: this.deps.maxEntries ?? DICTATION_HISTORY_MAX_ENTRIES,
      maxAudioBytes: this.deps.maxAudioBytes ?? DICTATION_HISTORY_MAX_AUDIO_BYTES,
    };
  }

  private async ensureDirectories(): Promise<void> {
    await fs.mkdir(this.audioDirectory, { recursive: true, mode: DIRECTORY_MODE });
    // mkdir's mode is filtered by the umask and ignored for existing folders.
    await fs.chmod(this.deps.directory, DIRECTORY_MODE);
    await fs.chmod(this.audioDirectory, DIRECTORY_MODE);
  }

  private async readIndex(): Promise<DictationHistoryEntry[]> {
    let text: string;
    try {
      text = await fs.readFile(this.indexPath, "utf8");
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") return [];
      throw error;
    }
    let parsed: unknown;
    try {
      parsed = JSON.parse(text);
    } catch (error) {
      await this.setAsideCorruptIndex(error);
      return [];
    }
    if (!isRecord(parsed) || !Array.isArray(parsed.entries)) {
      await this.setAsideCorruptIndex(new Error("Unexpected dictation history index shape."));
      return [];
    }
    const seen = new Set<string>();
    const entries: DictationHistoryEntry[] = [];
    for (const raw of parsed.entries) {
      const entry = parseEntry(raw);
      if (!entry || seen.has(entry.id)) continue;
      seen.add(entry.id);
      entries.push(entry);
    }
    return entries;
  }

  private async setAsideCorruptIndex(reason: unknown): Promise<void> {
    const aside = path.join(this.deps.directory, `index.corrupt-${this.deps.now()}.json`);
    this.log("Dictation history index was unreadable; starting fresh.", reason);
    await fs.rename(this.indexPath, aside).catch((error: unknown) => {
      this.log("Could not set aside the unreadable dictation history index.", error);
    });
  }

  /** Drop audio references whose file is missing and delete files nothing references. */
  private async reconcileAudio(entries: DictationHistoryEntry[]): Promise<DictationHistoryEntry[]> {
    let names: string[];
    try {
      names = await fs.readdir(this.audioDirectory);
    } catch {
      names = [];
    }
    const present = new Set(names);
    const referenced = new Set<string>();
    const result = await Promise.all(
      entries.map(async (entry) => {
        if (!entry.audio) return entry;
        if (present.has(entry.audio.file)) {
          const stat = await fs
            .stat(path.join(this.audioDirectory, entry.audio.file))
            .catch(() => null);
          if (stat?.isFile() && stat.size > 0) {
            referenced.add(entry.audio.file);
            return stat.size === entry.audio.bytes
              ? entry
              : { ...entry, audio: { ...entry.audio, bytes: stat.size } };
          }
        }
        const { audio: _audio, ...rest } = entry;
        return rest;
      }),
    );
    await Promise.all(
      names
        .filter((name) => !referenced.has(name))
        .map((name) =>
          fs
            .rm(path.join(this.audioDirectory, name), { force: true, recursive: true })
            .catch(() => undefined),
        ),
    );
    return result;
  }

  private async wipe(): Promise<void> {
    await fs.rm(this.deps.directory, { recursive: true, force: true });
  }

  /** Load on first use, then prune, so a lapsed window is applied before anything is shown. */
  private async open(): Promise<{
    entries: DictationHistoryEntry[];
    policy: DictationHistoryPolicy;
  }> {
    const policy = await this.deps.policy();
    if (this.entries) return { entries: this.entries, policy };
    if (policy.retention === "off") {
      await this.wipe();
      this.entries = [];
      return { entries: this.entries, policy };
    }
    await this.ensureDirectories();
    const loaded = await this.reconcileAudio(await this.readIndex());
    this.entries = loaded;
    await this.commit(loaded, policy, []);
    return { entries: this.entries, policy };
  }

  /** Prune `next`, write the index, then delete files no entry names any more. */
  private async commit(
    next: DictationHistoryEntry[],
    policy: DictationHistoryPolicy,
    removedFiles: string[],
  ): Promise<void> {
    if (policy.retention === "off") {
      this.entries = [];
      await this.wipe();
      return;
    }
    const plan = planDictationHistoryPrune(next, policy, this.deps.now(), this.limits());
    await this.ensureDirectories();
    await writeJsonAtomic(
      this.indexPath,
      { version: INDEX_VERSION, entries: plan.entries },
      { mode: FILE_MODE },
    );
    this.entries = plan.entries;
    const stillReferenced = new Set(
      plan.entries.flatMap((entry) => (entry.audio ? [entry.audio.file] : [])),
    );
    for (const file of new Set([...removedFiles, ...plan.removedFiles])) {
      if (stillReferenced.has(file)) continue;
      await fs.rm(path.join(this.audioDirectory, file), { force: true }).catch((error: unknown) => {
        this.log("Could not delete a dictation recording.", error);
      });
    }
  }

  private changed(): void {
    try {
      this.deps.onChange?.();
    } catch (error) {
      this.log("Dictation history change listener failed.", error);
    }
  }

  async list(): Promise<DictationHistoryItem[]> {
    return this.exclusive(async () => {
      const { entries } = await this.open();
      return [...entries].sort(newestFirst).map(toItem);
    });
  }

  async get(id: string): Promise<DictationHistoryEntry | undefined> {
    return this.exclusive(async () => {
      const { entries } = await this.open();
      return entries.find((entry) => entry.id === id);
    });
  }

  async readAudio(id: string): Promise<DictationAudio | null> {
    return this.exclusive(async () => {
      const { entries } = await this.open();
      const audio = entries.find((entry) => entry.id === id)?.audio;
      if (!audio) return null;
      const bytes = await fs.readFile(path.join(this.audioDirectory, audio.file)).catch(() => null);
      return bytes ? { bytes: new Uint8Array(bytes), mimeType: audio.mimeType } : null;
    });
  }

  /**
   * Insert or replace one dictation. Returns false when History is off. The
   * recording is kept only when the audio policy wants it for this status;
   * replacing an entry keeps its creation time and star.
   */
  async record(input: DictationHistoryRecord): Promise<boolean> {
    if (!isDictationHistoryId(input.id)) throw new Error("Invalid dictation history id.");
    return this.exclusive(async () => {
      const { entries, policy } = await this.open();
      if (policy.retention === "off") return false;
      const existing = entries.find((entry) => entry.id === input.id);
      const text = input.text.slice(0, MAX_TEXT_LENGTH);
      const entry: DictationHistoryEntry = {
        id: input.id,
        createdAt: existing?.createdAt ?? this.deps.now(),
        status: input.status,
        text,
        provider: input.provider,
        durationSeconds: Math.min(Math.max(0, input.durationSeconds), MAX_DURATION_SECONDS),
        starred: existing?.starred ?? false,
      };
      const rawText = input.rawText?.slice(0, MAX_TEXT_LENGTH);
      if (rawText && rawText !== text) entry.rawText = rawText;
      if (input.status === "failed")
        entry.error = (input.error ?? "Dictation failed.").slice(0, MAX_ERROR_LENGTH);
      if (input.status === "completed" && input.outcome) entry.outcome = input.outcome;
      const modelId = input.modelId?.slice(0, MAX_MODEL_ID_LENGTH);
      if (modelId) entry.modelId = modelId;
      const removedFiles: string[] = [];
      const wantsAudio =
        input.audio !== undefined &&
        (policy.audio === "all" || (policy.audio === "failed" && input.status === "failed"));
      if (wantsAudio && input.audio) {
        const file = `${input.id}.${audioExtension(input.audio.mimeType)}`;
        await this.ensureDirectories();
        await writeFileAtomic(path.join(this.audioDirectory, file), input.audio.bytes, {
          mode: FILE_MODE,
        });
        entry.audio = { file, mimeType: input.audio.mimeType, bytes: input.audio.bytes.byteLength };
        if (existing?.audio && existing.audio.file !== file) removedFiles.push(existing.audio.file);
      } else if (existing?.audio) {
        // No new recording: keep the one already saved (a retry that failed
        // again); pruning drops it when the policy no longer wants it.
        entry.audio = existing.audio;
      }
      const next = entries.filter((candidate) => candidate.id !== input.id);
      next.push(entry);
      await this.commit(next, policy, removedFiles);
      this.changed();
      return true;
    });
  }

  /** History's own retry finished: the entry becomes a completed, copied dictation. */
  async completeRetry(
    id: string,
    result: {
      text: string;
      rawText?: string;
      provider: DictationHistoryProvider;
      modelId?: string;
    },
  ): Promise<void> {
    await this.update(id, (entry) => {
      const text = result.text.slice(0, MAX_TEXT_LENGTH);
      const next: DictationHistoryEntry = {
        ...entry,
        status: "completed",
        text,
        outcome: "copied",
        provider: result.provider,
      };
      delete next.error;
      delete next.rawText;
      delete next.modelId;
      if (result.rawText && result.rawText !== result.text)
        next.rawText = result.rawText.slice(0, MAX_TEXT_LENGTH);
      if (result.modelId) next.modelId = result.modelId.slice(0, MAX_MODEL_ID_LENGTH);
      return next;
    });
  }

  /** History's own retry failed again: keep the entry and its recording with the new reason. */
  async failRetry(id: string, error: string): Promise<void> {
    await this.update(id, (entry) =>
      entry.status === "failed" ? { ...entry, error: error.slice(0, MAX_ERROR_LENGTH) } : entry,
    );
  }

  async setStarred(id: string, starred: boolean): Promise<boolean> {
    return this.update(id, (entry) => ({ ...entry, starred }));
  }

  private async update(
    id: string,
    change: (entry: DictationHistoryEntry) => DictationHistoryEntry,
  ): Promise<boolean> {
    return this.exclusive(async () => {
      const { entries, policy } = await this.open();
      const index = entries.findIndex((entry) => entry.id === id);
      if (index < 0) return false;
      const next = [...entries];
      next[index] = change(entries[index]);
      await this.commit(next, policy, []);
      this.changed();
      return true;
    });
  }

  async delete(id: string): Promise<boolean> {
    return this.exclusive(async () => {
      const { entries, policy } = await this.open();
      const target = entries.find((entry) => entry.id === id);
      if (!target) return false;
      await this.commit(
        entries.filter((entry) => entry !== target),
        policy,
        target.audio ? [target.audio.file] : [],
      );
      this.changed();
      return true;
    });
  }

  /** Remove every entry and recording, starred ones included. */
  async clear(): Promise<void> {
    await this.exclusive(async () => {
      const { entries, policy } = await this.open();
      await this.commit(
        [],
        policy,
        entries.flatMap((entry) => (entry.audio ? [entry.audio.file] : [])),
      );
      this.changed();
    });
  }

  /** Apply the current settings now (on open and when they change). Turning History off deletes everything. */
  async prune(): Promise<void> {
    await this.exclusive(async () => {
      const { entries, policy } = await this.open();
      await this.commit([...entries], policy, []);
      this.changed();
    });
  }
}

export type RetryVoice =
  | { kind: "ready"; provider: "local"; modelId: string }
  | { kind: "ready"; provider: "openai" | "gemini" }
  | { kind: "needs-setup"; message: string };

export interface DictationHistoryRetryDeps {
  store: Pick<DictationHistoryStore, "get" | "readAudio" | "completeRetry" | "failRetry">;
  /** The provider dictation would use now, not the one the entry was recorded with. */
  resolveVoice: () => Promise<RetryVoice>;
  transcribeLocal: (pcm: Int16Array, modelId: string) => Promise<string>;
  /** One cloud request; `signal` stops it when a chunked retry fails or runs out of time. */
  transcribeCloud: (
    input: { audioBase64: string; mimeType: string },
    provider: "openai" | "gemini",
    signal?: AbortSignal,
  ) => Promise<string>;
  /** The user dictionary only; History's retry never runs LLM cleanup. */
  applyDictionary: (text: string) => string | Promise<string>;
  writeClipboard: (text: string) => void;
  cloudModelId?: (
    provider: "openai" | "gemini",
  ) => Promise<string | undefined> | string | undefined;
}

/** Length of a 16 kHz mono PCM16 WAV from its size (header aside), without parsing it. */
function wavSeconds(wav: Uint8Array): number {
  return Math.max(0, wav.byteLength - 44) / 2 / CLOUD_CHUNK_SAMPLE_RATE;
}

/**
 * A long saved recording is retried the way a long dictation is sent: cut at
 * pauses, at most three requests in flight, one retry per chunk on a transient
 * failure, all inside the same length-scaled budget.
 */
async function transcribeLongCloudRecording(
  pcm: Int16Array,
  provider: "openai" | "gemini",
  transcribeCloud: DictationHistoryRetryDeps["transcribeCloud"],
): Promise<string> {
  const chunks = planCloudChunks(pcm, CLOUD_CHUNK_SAMPLE_RATE);
  const budget = AbortSignal.timeout(
    cloudTranscriptionBudgetMs(pcm.length / CLOUD_CHUNK_SAMPLE_RATE),
  );
  return transcribeCloudChunks(
    chunks.length,
    (index, _attempt, signal) => {
      const chunk = chunks[index]!;
      const wav = encodeMonoInt16Wav(pcm.subarray(chunk.start, chunk.end), CLOUD_CHUNK_SAMPLE_RATE);
      return transcribeCloud(
        { audioBase64: Buffer.from(wav).toString("base64"), mimeType: "audio/wav" },
        provider,
        signal,
      );
    },
    { signal: budget },
  );
}

export const NO_SAVED_RECORDING_MESSAGE = "This dictation has no saved recording to retry.";
export const NEEDS_DECODED_AUDIO_MESSAGE =
  "This recording has to be converted before it can be retried with the current voice provider.";

/**
 * Re-transcribe a saved recording with the provider resolved now, apply the
 * dictionary, and copy the result. Never pastes: focus has moved on.
 * `decodedWav` is a 16 kHz mono WAV the History page decoded from a WebM
 * recording, for providers that cannot take WebM (on-device and Gemini).
 */
export function createDictationHistoryRetry(deps: DictationHistoryRetryDeps) {
  const inFlight = new Set<string>();
  return async (id: unknown, decodedWav?: unknown): Promise<string> => {
    if (!isDictationHistoryId(id)) throw new Error("Invalid dictation history id.");
    if (inFlight.has(id)) throw new Error("This dictation is already being retried.");
    inFlight.add(id);
    try {
      const entry = await deps.store.get(id);
      if (!entry) throw new Error("This dictation is no longer in History.");
      const audio = await deps.store.readAudio(id);
      if (!audio) throw new Error(NO_SAVED_RECORDING_MESSAGE);
      const voice = await deps.resolveVoice();
      if (voice.kind !== "ready") throw new Error(voice.message);
      try {
        const decoded =
          decodedWav instanceof ArrayBuffer
            ? new Uint8Array(decodedWav)
            : decodedWav instanceof Uint8Array
              ? decodedWav
              : null;
        const wav =
          audio.mimeType === "audio/wav"
            ? audio.bytes
            : decoded &&
                decoded.byteLength <= DICTATION_HISTORY_MAX_AUDIO_UPLOAD_BYTES &&
                sniffDictationAudio(decoded) === "audio/wav"
              ? decoded
              : null;
        let raw: string;
        if (voice.provider === "local") {
          if (!wav) throw new Error(NEEDS_DECODED_AUDIO_MESSAGE);
          raw = await deps.transcribeLocal(pcm16FromDictationWav(wav), voice.modelId);
        } else if (wav && wavSeconds(wav) > CLOUD_CHUNK_THRESHOLD_SECONDS) {
          raw = await transcribeLongCloudRecording(
            pcm16FromDictationWav(wav),
            voice.provider,
            deps.transcribeCloud,
          );
        } else {
          // OpenAI takes the WebM as recorded; Gemini's one-shot model takes WAV.
          const upload =
            voice.provider === "openai"
              ? audio
              : wav
                ? { bytes: wav, mimeType: "audio/wav" }
                : null;
          if (!upload) throw new Error(NEEDS_DECODED_AUDIO_MESSAGE);
          raw = await deps.transcribeCloud(
            {
              audioBase64: Buffer.from(upload.bytes).toString("base64"),
              mimeType: upload.mimeType,
            },
            voice.provider,
          );
        }
        raw = raw.trim().slice(0, MAX_TEXT_LENGTH);
        if (!raw) throw new Error("No speech detected.");
        let text = raw;
        try {
          const corrected = (await deps.applyDictionary(raw)).trim();
          if (corrected) text = corrected.slice(0, MAX_TEXT_LENGTH);
        } catch {
          // The dictionary never blocks the transcript.
        }
        deps.writeClipboard(text);
        const modelId =
          voice.provider === "local" ? voice.modelId : await deps.cloudModelId?.(voice.provider);
        await deps.store.completeRetry(id, {
          text,
          rawText: raw,
          provider: voice.provider,
          modelId,
        });
        return text;
      } catch (error) {
        const message =
          error instanceof Error && error.message.trim() ? error.message.trim() : "Retry failed.";
        await deps.store.failRetry(id, message).catch(() => undefined);
        throw error;
      }
    } finally {
      inFlight.delete(id);
    }
  };
}
