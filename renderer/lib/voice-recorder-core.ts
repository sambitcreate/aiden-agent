// Shared microphone-capture → transcription helpers, consumed by both the
// composer mic button (use-voice-recorder) and the global dictation pill.
// Cloud recordings run through MediaRecorder and the blob is sent to the
// provider. On-device recordings are captured as 16 kHz mono PCM (pcm-recorder)
// and handed straight to the local model with no decode step.

import { voiceApi } from "./ipc-voice";
import type { VoiceProvider } from "./types";
import { bytesToBase64 } from "./live-pcm-capture";
import { encodeMonoPcm16Wav } from "./wav-audio";
import {
  DictationDeadline,
  transcriptionBudgetMs,
  transcriptionTimeoutError,
} from "./dictation-operation-gate";
import { GEMINI_TRANSCRIPTION_MODEL } from "../shared/voice-models";
import {
  CLOUD_CHUNK_SAMPLE_RATE,
  CLOUD_CHUNK_THRESHOLD_SECONDS,
  planCloudChunks,
  transcribeCloudChunks,
} from "./cloud-transcription-chunks";
import { settingsPathLabel } from "./settings-section";

export interface TranscribeOptions {
  provider: VoiceProvider;
  /** Selected on-device model id — required when provider === "local". */
  localModel?: string;
  /** Selected cloud transcription model. */
  model?: string;
  /** Renderer-generated identity used to cancel/fence a cloud request. */
  operationId?: string;
  /** Invalidates expensive conversion before an IPC request begins. */
  signal?: AbortSignal;
  /** Recording length (capture start to stop); scales the on-device budget. */
  audioSeconds?: number;
}

export const MICROPHONE_PERMISSION_OFF_MESSAGE =
  "Microphone access is off. Enable it in System Settings → Privacy & Security → Microphone, then restart Aiden.";

export function microphoneCaptureErrorMessage(error: unknown): string {
  let name = "";
  try {
    const candidate =
      typeof error === "object" && error !== null ? (error as { name?: unknown }).name : undefined;
    if (typeof candidate === "string") name = candidate;
  } catch {
    // A hostile or cross-realm error object must not break recovery messaging.
  }
  switch (name) {
    case "NotAllowedError":
    case "SecurityError":
      return MICROPHONE_PERMISSION_OFF_MESSAGE;
    case "NotFoundError":
      return "No microphone was found. Connect or enable an input device, then try again.";
    case "NotReadableError":
      return "Aiden could not read from the microphone. Close other apps using it, check the selected input device, and try again.";
    case "AbortError":
      return "Microphone capture was interrupted. Try again.";
    default:
      return "Aiden could not start microphone capture. Check the input device and microphone permission, then try again.";
  }
}

function blobToBase64(blob: Blob): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => {
      const result = reader.result as string;
      resolve(result.split(",")[1] ?? "");
    };
    reader.onerror = () => reject(reader.error);
    reader.readAsDataURL(blob);
  });
}

/** Float samples in [-1, 1] → signed 16-bit PCM (out-of-range samples clamp). */
export function float32ToPcm16(samples: Float32Array): Int16Array<ArrayBuffer> {
  const pcm = new Int16Array(samples.length);
  for (let index = 0; index < samples.length; index += 1) {
    const sample = Math.max(-1, Math.min(1, samples[index]!));
    pcm[index] = Math.round(sample * 32_767);
  }
  return pcm;
}

/** Decode recorded audio and resample to 16 kHz mono Float32 PCM. */
export async function blobToMono16k(blob: Blob): Promise<Float32Array> {
  const arrayBuf = await blob.arrayBuffer();
  const decodeCtx = new AudioContext();
  let decoded: AudioBuffer;
  try {
    decoded = await decodeCtx.decodeAudioData(arrayBuf);
  } finally {
    void decodeCtx.close();
  }
  const targetRate = 16000;
  const frames = Math.max(1, Math.ceil(decoded.duration * targetRate));
  const offline = new OfflineAudioContext(1, frames, targetRate);
  const source = offline.createBufferSource();
  source.buffer = decoded;
  source.connect(offline.destination);
  source.start();
  const rendered = await offline.startRendering();
  // Copy into a standalone Float32Array detached from the rendering context.
  return Float32Array.from(rendered.getChannelData(0));
}

/** Native mic-permission gate; resolves true when capture may start. */
export async function ensureMicrophoneAccess(): Promise<boolean> {
  const status = await window.aidenAPI.systemPreferences.getMediaAccessStatus("microphone");
  if (status === "denied" || status === "restricted") return false;
  if (status === "not-determined") {
    return window.aidenAPI.systemPreferences.askForMediaAccess("microphone");
  }
  return true;
}

/**
 * Transcribe a recorded blob through the selected provider.
 * Resolves the trimmed transcript ("" when no speech was detected).
 */
export function transcribeBlob(blob: Blob, options: TranscribeOptions): Promise<string> {
  return withTranscriptionDeadline(options, (scoped, beforeDispatch) =>
    convertAndTranscribeBlob(blob, scoped, beforeDispatch),
  );
}

/**
 * On-device transcription of audio already captured as 16 kHz mono PCM16.
 * Resolves the trimmed transcript ("" when no speech was detected).
 */
export function transcribePcm16(
  pcm: Int16Array<ArrayBuffer>,
  options: Omit<TranscribeOptions, "provider" | "model">,
): Promise<string> {
  return withTranscriptionDeadline(
    { ...options, provider: "local" },
    async (scoped, beforeDispatch) => {
      if (!scoped.localModel) {
        throw new Error(`Download and select an on-device model in ${settingsPathLabel("voice")}.`);
      }
      beforeDispatch();
      return (
        await voiceApi.transcribeLocal(pcm.buffer, scoped.localModel, scoped.operationId)
      ).trim();
    },
  );
}

function withTranscriptionDeadline(
  options: TranscribeOptions,
  transcribe: (
    options: TranscribeOptions & { operationId: string; signal: AbortSignal },
    beforeDispatch: () => void,
  ) => Promise<string>,
): Promise<string> {
  const operationId = options.operationId;
  if (!operationId) throw new Error("Voice transcription operation identity is missing.");
  options.signal?.throwIfAborted();
  const timeoutController = new AbortController();
  const signal = options.signal
    ? AbortSignal.any([options.signal, timeoutController.signal])
    : timeoutController.signal;
  const deadline = new DictationDeadline(
    transcriptionBudgetMs(options.provider, options.audioSeconds),
    () => performance.now(),
  );
  const onTimeout = () => {
    if (timeoutController.signal.aborted) return;
    // Main cannot cancel a request that conversion has not submitted yet.
    // Fence late browser callbacks before asking it to cancel active inference.
    timeoutController.abort(transcriptionTimeoutError());
    return Promise.resolve().then(() => cancelTranscription(options.provider, operationId));
  };
  const beforeDispatch = () => {
    // Encoding can block the event loop beyond the budget before the timer runs.
    if (deadline.remaining() <= 0) {
      void onTimeout()?.catch(() => {
        // Best-effort cancellation must not replace the terminal timeout error.
      });
    }
    signal.throwIfAborted();
  };
  return deadline.run(transcribe({ ...options, operationId, signal }, beforeDispatch), onTimeout);
}

async function convertAndTranscribeBlob(
  blob: Blob,
  options: TranscribeOptions & { operationId: string },
  beforeDispatch: () => void,
): Promise<string> {
  const operationId = options.operationId;
  if (options.provider === "local") {
    if (!options.localModel) {
      throw new Error(`Download and select an on-device model in ${settingsPathLabel("voice")}.`);
    }
    const pcm = float32ToPcm16(await blobToMono16k(blob));
    beforeDispatch();
    return (await voiceApi.transcribeLocal(pcm.buffer, options.localModel, operationId)).trim();
  }
  // A long cloud recording is cut at pauses and sent as several requests.
  if ((options.audioSeconds ?? 0) > CLOUD_CHUNK_THRESHOLD_SECONDS) {
    const samples = await blobToMono16k(blob);
    options.signal?.throwIfAborted();
    const chunks = planCloudChunks(samples, CLOUD_CHUNK_SAMPLE_RATE);
    if (chunks.length > 1) {
      beforeDispatch();
      return transcribeChunkedCloudAudio(samples, chunks, options);
    }
    if (options.provider === "gemini") {
      const wav = bytesToBase64(encodeMonoPcm16Wav(samples, CLOUD_CHUNK_SAMPLE_RATE));
      beforeDispatch();
      return (
        await voiceApi.transcribe(
          wav,
          "audio/wav",
          "gemini",
          GEMINI_TRANSCRIPTION_MODEL,
          operationId,
        )
      ).trim();
    }
  }
  if (options.provider === "gemini") {
    const samples = await blobToMono16k(blob);
    options.signal?.throwIfAborted();
    const wav = bytesToBase64(encodeMonoPcm16Wav(samples, 16_000));
    beforeDispatch();
    return (
      await voiceApi.transcribe(wav, "audio/wav", "gemini", GEMINI_TRANSCRIPTION_MODEL, operationId)
    ).trim();
  }
  const base64 = await blobToBase64(blob);
  beforeDispatch();
  return (
    await voiceApi.transcribe(base64, blob.type, "openai", options.model, operationId)
  ).trim();
}

async function transcribeChunkedCloudAudio(
  samples: Float32Array,
  chunks: ReadonlyArray<{ start: number; end: number }>,
  options: TranscribeOptions & { operationId: string },
): Promise<string> {
  const provider = options.provider === "gemini" ? "gemini" : "openai";
  const model = provider === "gemini" ? GEMINI_TRANSCRIPTION_MODEL : options.model;
  return transcribeCloudChunks(
    chunks.length,
    async (index, attempt, signal) => {
      const chunk = chunks[index]!;
      const wav = bytesToBase64(
        encodeMonoPcm16Wav(samples.subarray(chunk.start, chunk.end), CLOUD_CHUNK_SAMPLE_RATE),
      );
      signal.throwIfAborted();
      // Each request has its own identity, so a cancel or timeout reaches every one in flight.
      const chunkOperationId = `${options.operationId}-c${index}-${attempt}`;
      const cancel = () => void voiceApi.cancelTranscription(chunkOperationId).catch(() => {});
      signal.addEventListener("abort", cancel, { once: true });
      try {
        return await voiceApi.transcribe(wav, "audio/wav", provider, model, chunkOperationId);
      } finally {
        signal.removeEventListener("abort", cancel);
      }
    },
    { signal: options.signal },
  );
}

export function cancelTranscription(provider: VoiceProvider, operationId: string): Promise<void> {
  return provider === "local"
    ? voiceApi.cancelLocalTranscription(operationId)
    : voiceApi.cancelTranscription(operationId);
}
