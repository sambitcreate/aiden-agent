// Shared request handler for the on-device speech worker. The Electron
// utility process and the CLI worker thread both route protocol frames here.

import { effectiveTask } from "../../renderer/shared/voice-language.js";
import {
  speechEngine,
  type EngineTranscribeRequest,
  type EngineTranscribeResult,
} from "./local-speech-engine.js";
import type { SpeechModelFamily, SpeechModelSpec } from "./local-speech-catalog.js";
import { decodeOggOpusToPcm16k, OggOpusTooLongError } from "./local-speech-opus.js";
import {
  EngineUnavailableError,
  type EngineStreamRequest,
  type EngineStreamSnapshot,
} from "./local-speech-transcribe-cpp.js";
import {
  isLocalSpeechParentMessage,
  LOCAL_SPEECH_PROTOCOL_VERSION,
  MAX_PCM_SAMPLES,
  type LocalSpeechAudio,
  type LocalSpeechFailureCode,
  type LocalSpeechParentMessage,
  type LocalSpeechWorkerMessage,
} from "./local-speech-protocol.js";

type MaybePromise<T> = T | Promise<T>;

export interface LocalSpeechWorkerEngine {
  /** Whether the engine that runs `family` (or the sherpa-onnx engine) can load. */
  status(family?: SpeechModelFamily): MaybePromise<{ ready: boolean; error: string | null }>;
  load(
    spec: SpeechModelSpec,
    dir: string,
    language?: string | null,
  ): MaybePromise<{ loadMs: number }>;
  transcribe(request: EngineTranscribeRequest): MaybePromise<EngineTranscribeResult>;
  release(): void;
  /** Live streams, on engines with streaming models (transcribe.cpp). */
  streamStart?(request: EngineStreamRequest): Promise<void>;
  streamFeed?(streamId: string, samples: Float32Array): Promise<EngineStreamSnapshot>;
  streamFinalize?(streamId: string): Promise<EngineTranscribeResult>;
  streamCancel?(streamId: string): void;
}

/** A live stream was asked of an engine or model that cannot stream. */
class StreamingUnsupportedError extends Error {
  override name = "StreamingUnsupportedError";
}

/**
 * Routes each model to the engine that runs it: GGUF models to transcribe.cpp
 * (when this worker has it), everything else to sherpa-onnx. Loading a model
 * on one engine releases the other, so one model is held at a time.
 */
export function createRoutedSpeechEngine(
  sherpa: LocalSpeechWorkerEngine,
  gguf: LocalSpeechWorkerEngine | null,
): LocalSpeechWorkerEngine {
  const missingGguf = (name: string) =>
    `${name} needs the transcribe.cpp voice engine, which this build doesn't include.`;
  const pick = (spec: SpeechModelSpec): LocalSpeechWorkerEngine => {
    if (spec.family !== "parakeet-gguf") {
      gguf?.release();
      return sherpa;
    }
    if (!gguf) throw new EngineUnavailableError(missingGguf(spec.name));
    sherpa.release();
    return gguf;
  };
  return {
    status: (family) => {
      if (family !== "parakeet-gguf") return sherpa.status();
      return gguf ? gguf.status(family) : { ready: false, error: missingGguf("This model") };
    },
    load: (spec, dir, language) => pick(spec).load(spec, dir, language),
    transcribe: (request) => pick(request.spec).transcribe(request),
    release: () => {
      sherpa.release();
      gguf?.release();
    },
    streamStart: async (request) => {
      const engine = pick(request.spec);
      if (!request.spec.streaming || !engine.streamStart) {
        throw new StreamingUnsupportedError(`${request.spec.name} can't stream.`);
      }
      await engine.streamStart(request);
    },
    streamFeed: async (streamId, samples) => {
      if (!gguf?.streamFeed) throw new StreamingUnsupportedError("This build can't stream.");
      return gguf.streamFeed(streamId, samples);
    },
    streamFinalize: async (streamId) => {
      if (!gguf?.streamFinalize) throw new StreamingUnsupportedError("This build can't stream.");
      return gguf.streamFinalize(streamId);
    },
    streamCancel: (streamId) => gguf?.streamCancel?.(streamId),
  };
}

export interface LocalSpeechWorkerOptions {
  /** Ogg/Opus → 16 kHz mono float samples. Without one, Ogg/Opus is unsupported audio. */
  decodeOggOpus?: (bytes: Uint8Array, options: { maxSamples: number }) => Promise<Float32Array>;
}

class UnsupportedAudioError extends Error {
  override name = "UnsupportedAudioError";
}

function pcm16ToFloat32(pcm: Int16Array): Float32Array {
  const samples = new Float32Array(pcm.length);
  for (let index = 0; index < pcm.length; index += 1) samples[index] = pcm[index]! / 32_768;
  return samples;
}

async function decodeAudio(
  audio: LocalSpeechAudio,
  options: LocalSpeechWorkerOptions,
): Promise<Float32Array> {
  if (audio.kind === "pcm16") return pcm16ToFloat32(audio.pcm);
  if (!options.decodeOggOpus)
    throw new UnsupportedAudioError("On-device voice can't decode Ogg/Opus audio yet.");
  let samples: Float32Array;
  try {
    // The decoder stops at the cap while decoding, so an over-long note never
    // holds its full PCM. The check below still guards any injected decoder.
    samples = await options.decodeOggOpus(audio.bytes, { maxSamples: MAX_PCM_SAMPLES });
  } catch (error) {
    if (error instanceof OggOpusTooLongError) throw new UnsupportedAudioError(error.message);
    throw error;
  }
  // PCM frames are bounded by the protocol guard; compressed notes are bounded
  // by the decoder, and the trimmed length is checked here as well.
  if (samples.length > MAX_PCM_SAMPLES) {
    throw new UnsupportedAudioError("This voice note is too long for on-device transcription.");
  }
  return samples;
}

async function failureCode(
  error: unknown,
  engine: LocalSpeechWorkerEngine,
  kind: LocalSpeechParentMessage["kind"],
  family: SpeechModelFamily | undefined,
): Promise<LocalSpeechFailureCode | undefined> {
  if (error instanceof Error && error.name === "ModelMissingError") return "model-missing";
  if (error instanceof UnsupportedAudioError) return "unsupported-audio";
  if (error instanceof Error && error.name === "EngineUnavailableError")
    return "engine-unavailable";
  if (error instanceof Error && error.name === "StreamingUnsupportedError")
    return "invalid-request";
  if (!(await engine.status(family)).ready) return "engine-unavailable";
  return kind === "transcribe" || kind.startsWith("stream") ? "decode-failed" : undefined;
}

export function createLocalSpeechMessageHandler(
  engine: LocalSpeechWorkerEngine,
  options: LocalSpeechWorkerOptions = {},
): (message: LocalSpeechParentMessage) => Promise<LocalSpeechWorkerMessage> {
  return async (message) => {
    const base = { version: LOCAL_SPEECH_PROTOCOL_VERSION, requestId: message.requestId } as const;
    try {
      switch (message.kind) {
        case "status":
          return { ...base, kind: "result", ...(await engine.status(message.family)) };
        case "load":
          return {
            ...base,
            kind: "result",
            loadMs: (
              await engine.load(message.spec, message.modelDirectory, message.language ?? null)
            ).loadMs,
          };
        case "release":
          engine.release();
          return { ...base, kind: "result" };
        case "transcribe": {
          const samples = await decodeAudio(message.audio, options);
          const result = await engine.transcribe({
            spec: message.spec,
            modelDirectory: message.modelDirectory,
            samples,
            language: message.language,
            task: effectiveTask(message.spec, message.translate, message.language),
            trimSilence: message.trimSilence,
            vadModelPath: message.vadModelPath,
            ...(message.vocabulary ? { vocabulary: message.vocabulary } : {}),
          });
          return {
            ...base,
            kind: "result",
            text: result.text,
            language: result.language,
            decodeMs: result.decodeMs,
          };
        }
        case "streamStart":
          if (!engine.streamStart)
            throw new StreamingUnsupportedError(`${message.spec.name} can't stream here.`);
          await engine.streamStart({
            streamId: message.streamId,
            spec: message.spec,
            modelDirectory: message.modelDirectory,
            language: message.language,
            ...(message.vocabulary ? { vocabulary: message.vocabulary } : {}),
          });
          return { ...base, kind: "result" };
        case "streamFeed": {
          if (!engine.streamFeed) throw new StreamingUnsupportedError("This engine can't stream.");
          const snapshot = await engine.streamFeed(message.streamId, pcm16ToFloat32(message.pcm));
          return {
            ...base,
            kind: "result",
            committed: snapshot.committed,
            tentative: snapshot.tentative,
          };
        }
        case "streamFinalize": {
          if (!engine.streamFinalize)
            throw new StreamingUnsupportedError("This engine can't stream.");
          const result = await engine.streamFinalize(message.streamId);
          return {
            ...base,
            kind: "result",
            text: result.text,
            language: result.language,
            decodeMs: result.decodeMs,
          };
        }
        case "streamCancel":
          engine.streamCancel?.(message.streamId);
          return { ...base, kind: "result" };
      }
    } catch (error) {
      const family =
        message.kind === "load" || message.kind === "transcribe" || message.kind === "streamStart"
          ? message.spec.family
          : message.kind.startsWith("stream")
            ? "parakeet-gguf"
            : undefined;
      const code = await failureCode(error, engine, message.kind, family);
      return {
        ...base,
        kind: "failure",
        message: error instanceof Error ? error.message : String(error),
        ...(code ? { code } : {}),
      };
    }
  };
}

export const handleLocalSpeechMessage = createLocalSpeechMessageHandler(speechEngine, {
  decodeOggOpus: decodeOggOpusToPcm16k,
});

const INVALID_REQUEST_MESSAGE = "Invalid on-device transcription request.";

/**
 * Entry-point adapter for raw frames from the parent. Valid frames go to the
 * handler. An invalid frame that still names a request gets an immediate
 * failure so the parent does not wait out its hang deadlines; anything else
 * yields null and is dropped.
 */
export async function replyToWorkerFrame(
  frame: unknown,
  handle: (
    message: LocalSpeechParentMessage,
  ) => Promise<LocalSpeechWorkerMessage> = handleLocalSpeechMessage,
): Promise<LocalSpeechWorkerMessage | null> {
  if (isLocalSpeechParentMessage(frame)) return handle(frame);
  const requestId =
    typeof frame === "object" && frame !== null
      ? (frame as { requestId?: unknown }).requestId
      : undefined;
  if (typeof requestId !== "string" || requestId.length === 0) return null;
  return {
    version: LOCAL_SPEECH_PROTOCOL_VERSION,
    kind: "failure",
    requestId,
    message: INVALID_REQUEST_MESSAGE,
    code: "invalid-request",
  };
}
