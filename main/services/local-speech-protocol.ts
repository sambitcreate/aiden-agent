// Versioned message protocol between the parent process and the isolated
// on-device speech worker (Electron utility process or CLI worker thread).
// Audio crosses as binary PCM16 (or Ogg/Opus bytes) via structured clone.

import { isRecord } from "../shared/guards.js";
import type { SpeechModelFamily, SpeechModelSpec } from "./local-speech-catalog.js";

export const LOCAL_SPEECH_PROTOCOL_VERSION = 2 as const;
/** 30 minutes of 16 kHz mono audio. */
export const MAX_PCM_SAMPLES = 16_000 * 60 * 30;
/** Generous bound for 30 minutes of Opus even at high bitrates. */
export const MAX_OGG_OPUS_BYTES = 64 * 1024 * 1024;
/** The most audio one stream feed carries (30 s); the parent splits longer catch-up audio. */
export const MAX_STREAM_FEED_SAMPLES = 16_000 * 30;
/** Bias words per request, each up to 48 characters (the dictation vocabulary's own bounds). */
export const MAX_VOCABULARY_WORDS = 100;
export const MAX_VOCABULARY_WORD_LENGTH = 48;

export type LocalSpeechAudio =
  | { kind: "pcm16"; pcm: Int16Array }
  | { kind: "ogg-opus"; bytes: Uint8Array };

type V = typeof LOCAL_SPEECH_PROTOCOL_VERSION;

export type LocalSpeechParentMessage =
  /** Readiness of the engine that runs `family`; without one, the sherpa-onnx engine. */
  | { version: V; kind: "status"; requestId: string; family?: SpeechModelFamily }
  | {
      version: V;
      kind: "load";
      requestId: string;
      modelId: string;
      modelDirectory: string;
      spec: SpeechModelSpec;
      /** The language the recognizer is built for (SenseVoice); absent or null leaves it to the model. */
      language?: string | null;
    }
  | {
      version: V;
      kind: "transcribe";
      requestId: string;
      modelId: string;
      modelDirectory: string;
      spec: SpeechModelSpec;
      audio: LocalSpeechAudio;
      language: string | null;
      translate: boolean;
      trimSilence: boolean;
      vadModelPath: string;
      /** Words to bias recognition toward; only transcribe.cpp models use them. */
      vocabulary?: string[];
    }
  | { version: V; kind: "release"; requestId: string }
  /**
   * Opens a live stream on a streaming GGUF model (transcribe.cpp), replacing
   * any other. The worker holds one stream; later frames name it by `streamId`.
   */
  | {
      version: V;
      kind: "streamStart";
      requestId: string;
      streamId: string;
      modelId: string;
      modelDirectory: string;
      spec: SpeechModelSpec;
      language: string | null;
      vocabulary?: string[];
    }
  /** Decodes the next audio of a stream; the reply carries its committed and tentative text. */
  | { version: V; kind: "streamFeed"; requestId: string; streamId: string; pcm: Int16Array }
  /** Flushes a stream and replies with its final text. The stream then ends. */
  | { version: V; kind: "streamFinalize"; requestId: string; streamId: string }
  /** Ends a stream without a result. */
  | { version: V; kind: "streamCancel"; requestId: string; streamId: string };

export type LocalSpeechFailureCode =
  | "model-missing"
  | "engine-unavailable"
  | "decode-failed"
  | "unsupported-audio"
  /** The worker rejected a malformed frame; a parent bug, never retried. */
  | "invalid-request";

export type LocalSpeechWorkerMessage =
  | {
      version: V;
      kind: "result";
      requestId: string;
      ready?: boolean;
      error?: string | null;
      text?: string;
      language?: string | null;
      decodeMs?: number;
      loadMs?: number;
      /** A stream feed's text: words that will not change, then words that still may. */
      committed?: string;
      tentative?: string;
    }
  | {
      version: V;
      kind: "failure";
      requestId: string;
      message: string;
      code?: LocalSpeechFailureCode;
    };

const FAMILIES: readonly SpeechModelFamily[] = [
  "nemo-transducer",
  "nemo-canary",
  "whisper",
  "sense-voice",
  "moonshine-v2",
  "parakeet-gguf",
];
const FAILURE_CODES: readonly LocalSpeechFailureCode[] = [
  "model-missing",
  "engine-unavailable",
  "decode-failed",
  "unsupported-audio",
  "invalid-request",
];
const LANGUAGE = /^[a-z]{2,3}$/;

function isNonEmptyString(value: unknown): value is string {
  return typeof value === "string" && value.length > 0;
}

function isSpecFor(value: unknown, modelId: unknown): boolean {
  if (!isRecord(value) || value.id !== modelId || !isNonEmptyString(modelId)) return false;
  if (!FAMILIES.includes(value.family as SpeechModelFamily)) return false;
  if (!isRecord(value.files)) return false;
  return Object.values(value.files).every((file) => typeof file === "string");
}

/**
 * Structured clone across Electron hops can deliver PCM as a different
 * ArrayBuffer view (for example a Node Buffer). Rebuild any even-length view
 * as an Int16Array over the same bytes; returns null for anything else.
 */
export function normalizePcm16(value: unknown): Int16Array | null {
  if (value instanceof Int16Array) return value;
  if (value instanceof ArrayBuffer) {
    return value.byteLength % 2 === 0 ? new Int16Array(value) : null;
  }
  if (!ArrayBuffer.isView(value) || value.byteLength % 2 !== 0) return null;
  if (value.byteOffset % 2 === 0)
    return new Int16Array(value.buffer, value.byteOffset, value.byteLength / 2);
  // Unaligned views (possible for pooled Buffers) need a copy.
  const copy = new Uint8Array(value.byteLength);
  copy.set(new Uint8Array(value.buffer, value.byteOffset, value.byteLength));
  return new Int16Array(copy.buffer);
}

function isVocabulary(value: unknown): boolean {
  return (
    value === undefined ||
    (Array.isArray(value) &&
      value.length <= MAX_VOCABULARY_WORDS &&
      value.every(
        (word) =>
          typeof word === "string" && word.length > 0 && word.length <= MAX_VOCABULARY_WORD_LENGTH,
      ))
  );
}

const STREAM_ID = /^[A-Za-z0-9-]{1,64}$/;

function isStreamId(value: unknown): value is string {
  return typeof value === "string" && STREAM_ID.test(value);
}

/** Validates a stream feed's PCM, normalizing its typed array in place. */
function isStreamFeed(value: Record<string, unknown>): boolean {
  const pcm = normalizePcm16(value.pcm);
  if (!pcm || pcm.length === 0 || pcm.length > MAX_STREAM_FEED_SAMPLES) return false;
  value.pcm = pcm;
  return true;
}

function normalizeBytes(value: unknown): Uint8Array | null {
  if (value instanceof Uint8Array) return value;
  if (value instanceof ArrayBuffer) return new Uint8Array(value);
  if (ArrayBuffer.isView(value))
    return new Uint8Array(value.buffer, value.byteOffset, value.byteLength);
  return null;
}

/** Validates the audio payload, normalizing its typed array in place. */
function isAudio(value: unknown): value is LocalSpeechAudio {
  if (!isRecord(value)) return false;
  if (value.kind === "pcm16") {
    const pcm = normalizePcm16(value.pcm);
    if (!pcm || pcm.length > MAX_PCM_SAMPLES) return false;
    value.pcm = pcm;
    return true;
  }
  if (value.kind === "ogg-opus") {
    const bytes = normalizeBytes(value.bytes);
    if (!bytes || bytes.length === 0 || bytes.length > MAX_OGG_OPUS_BYTES) return false;
    value.bytes = bytes;
    return true;
  }
  return false;
}

/**
 * Validates a parent → worker frame. PCM delivered as a non-Int16Array view
 * is rewritten to an Int16Array on the message object so receivers can rely
 * on the declared type.
 */
export function isLocalSpeechParentMessage(value: unknown): value is LocalSpeechParentMessage {
  if (!isRecord(value) || value.version !== LOCAL_SPEECH_PROTOCOL_VERSION) return false;
  if (!isNonEmptyString(value.requestId)) return false;
  switch (value.kind) {
    case "status":
      return value.family === undefined || FAMILIES.includes(value.family as SpeechModelFamily);
    case "release":
      return true;
    case "load":
      return (
        isNonEmptyString(value.modelDirectory) &&
        isSpecFor(value.spec, value.modelId) &&
        (value.language === undefined ||
          value.language === null ||
          (typeof value.language === "string" && LANGUAGE.test(value.language)))
      );
    case "transcribe":
      return (
        isNonEmptyString(value.modelDirectory) &&
        isSpecFor(value.spec, value.modelId) &&
        (value.language === null ||
          (typeof value.language === "string" && LANGUAGE.test(value.language))) &&
        typeof value.translate === "boolean" &&
        typeof value.trimSilence === "boolean" &&
        typeof value.vadModelPath === "string" &&
        isVocabulary(value.vocabulary) &&
        isAudio(value.audio)
      );
    case "streamStart":
      return (
        isStreamId(value.streamId) &&
        isNonEmptyString(value.modelDirectory) &&
        isSpecFor(value.spec, value.modelId) &&
        (value.language === null ||
          (typeof value.language === "string" && LANGUAGE.test(value.language))) &&
        isVocabulary(value.vocabulary)
      );
    case "streamFeed":
      return isStreamId(value.streamId) && isStreamFeed(value);
    case "streamFinalize":
    case "streamCancel":
      return isStreamId(value.streamId);
    default:
      return false;
  }
}

export function isLocalSpeechWorkerMessage(value: unknown): value is LocalSpeechWorkerMessage {
  if (!isRecord(value) || value.version !== LOCAL_SPEECH_PROTOCOL_VERSION) return false;
  if (!isNonEmptyString(value.requestId)) return false;
  if (value.kind === "failure") {
    return (
      typeof value.message === "string" &&
      (value.code === undefined || FAILURE_CODES.includes(value.code as LocalSpeechFailureCode))
    );
  }
  if (value.kind !== "result") return false;
  if (value.ready !== undefined && typeof value.ready !== "boolean") return false;
  if (value.error !== undefined && value.error !== null && typeof value.error !== "string")
    return false;
  if (value.text !== undefined && typeof value.text !== "string") return false;
  if (value.language !== undefined && value.language !== null && typeof value.language !== "string")
    return false;
  if (value.decodeMs !== undefined && typeof value.decodeMs !== "number") return false;
  if (value.loadMs !== undefined && typeof value.loadMs !== "number") return false;
  if (value.committed !== undefined && typeof value.committed !== "string") return false;
  if (value.tentative !== undefined && typeof value.tentative !== "string") return false;
  return true;
}
