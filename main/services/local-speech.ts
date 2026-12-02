// Isolated on-device transcription host. The recognizer runs in a utility
// process so decode work cannot stall Electron main; the parent supervises it
// with per-request deadlines and one retry in a fresh worker after a crash.

import { randomUUID } from "node:crypto";
import * as path from "node:path";
import { fileURLToPath } from "node:url";
import type { UtilityProcess } from "electron";
import { localVoiceIdleUnloadMs } from "../../renderer/shared/dictation-preferences.js";
import { effectiveLanguage } from "../../renderer/shared/voice-language.js";
import { effectiveLocalModelId } from "../../renderer/shared/voice-provider.js";
import { voiceTrimSilenceEnabled } from "../../renderer/shared/voice-preferences.js";
import { dictationVocabularyFromSettings } from "../../renderer/shared/dictation-vocabulary.js";
import { decodeAidenRemotePcm16ToInt16 } from "./aiden-remote-speech-codec.js";
import type { SpeechModelFamily, SpeechModelSpec } from "./local-speech-catalog.js";
import { speechEngine } from "./local-speech-engine.js";
import { LocalSpeechIdleUnloader } from "./local-speech-idle-unload.js";
import { LocalSpeechLane } from "./local-speech-lane.js";
import type { LiveStreamDriver } from "./local-speech-live-core.js";
import {
  deleteModel,
  isModelInstalled,
  listModels,
  modelDir,
  specFor,
} from "./local-speech-models.js";
import {
  LocalSpeechWorkerError,
  runWithCrashRetry,
  WorkerCrashError,
  type LocalSpeechProcessClient,
  type LocalSpeechTranscribeInput,
} from "./local-speech-process-core.js";
import { LOCAL_SPEECH_PROTOCOL_VERSION, type LocalSpeechAudio } from "./local-speech-protocol.js";
import { handleLocalSpeechMessage } from "./local-speech-worker-core.js";
import { LocalSpeechWorkerHost, type SpeechWorkerTarget } from "./local-speech-worker-host.js";
import type { LocalSpeechState } from "../../renderer/shared/local-speech-state.js";
import { LocalSpeechModelState } from "./local-speech-model-state.js";

const MODEL_MISSING_MESSAGE =
  "The selected voice model isn't downloaded. Download it in Settings → Voice & Speech.";

const lane = new LocalSpeechLane();
const stateListeners = new Set<(state: LocalSpeechState) => void>();
/** The model the worker (or the in-process fallback) currently holds. */
const modelState = new LocalSpeechModelState(emitState);

export function onLocalSpeechState(listener: (state: LocalSpeechState) => void): () => void {
  stateListeners.add(listener);
  return () => {
    stateListeners.delete(listener);
  };
}

function emitState(state: LocalSpeechState): void {
  for (const listener of stateListeners) {
    try {
      listener(state);
    } catch {
      // A listener failure must not break transcription.
    }
  }
}

function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

function markUnloaded(): void {
  modelState.markUnloaded();
}

// Terminating the utility process is the only way to return the native
// sherpa-onnx allocations to the OS, so every path that drops a model retires
// the worker and waits for it to exit (see local-speech-worker-host.ts).
const host = new LocalSpeechWorkerHost({
  fork: forkSpeechWorker,
  onUnloaded: () => {
    markUnloaded();
    if (idleUnloader.inFlight === 0) idleUnloader.forget();
  },
});
const idleUnloader = new LocalSpeechIdleUnloader({
  setTimer: (callback, delayMs) => {
    const timer = setTimeout(callback, delayMs);
    timer.unref?.();
    return timer;
  },
  clearTimer: (timer) => clearTimeout(timer),
  idleMs: async () => {
    const { configStore } = await import("./config-store.js");
    return localVoiceIdleUnloadMs((await configStore.getSettings()).localVoiceIdleUnloadMinutes);
  },
  unload: () => unloadIdleModel(),
});

function unloadIdleModel(): void {
  // Through the lane so a request queued behind the unload waits for the exit.
  void lane.run(async () => {
    await host.retire();
    speechEngine.release();
  });
}

/** Hold the model loaded for the duration of `operation`, then restart the idle countdown. */
async function withModelLease<T>(operation: () => Promise<T>): Promise<T> {
  const end = idleUnloader.begin();
  try {
    return await operation();
  } finally {
    end();
  }
}

async function warn(event: string, details: Record<string, unknown>): Promise<void> {
  try {
    const { logger } = await import("../platform.js");
    logger.warn("local-speech", event, details);
  } catch {
    process.stderr.write(`[local-speech] ${event} ${JSON.stringify(details)}\n`);
  }
}

async function forkSpeechWorker(): Promise<UtilityProcess> {
  const { utilityProcess } = await import("electron");
  if (typeof utilityProcess?.fork !== "function") {
    throw new Error("Cannot find package 'electron'");
  }
  const entry = fileURLToPath(new URL("./local-speech-worker.js", import.meta.url));
  return utilityProcess.fork(entry, [], {
    serviceName: "Aiden Voice Transcription",
    stdio: "pipe",
  });
}

function isolationUnavailable(error: unknown): boolean {
  return /Cannot find package 'electron'|Cannot find module ['"]electron['"]/i.test(
    errorMessage(error),
  );
}

async function vadModelPath(): Promise<string> {
  try {
    const { app } = await import("electron");
    if (app?.isPackaged) return path.join(process.resourcesPath, "speech", "silero_vad.onnx");
  } catch {
    // Not running under Electron: use the repository copy.
  }
  return fileURLToPath(new URL("../../resources/speech/silero_vad.onnx", import.meta.url));
}

/** Runs one protocol request on the in-process engine (non-Electron hosts). */
async function inProcess(
  message: Parameters<typeof handleLocalSpeechMessage>[0],
): Promise<{ text: string; language: string | null; decodeMs: number }> {
  const reply = await handleLocalSpeechMessage(message);
  if (reply.kind === "failure") throw new LocalSpeechWorkerError(reply.message, reply.code);
  return {
    text: reply.text ?? "",
    language: reply.language ?? null,
    decodeMs: reply.decodeMs ?? 0,
  };
}

type EngineStatus = { ready: boolean; error: string | null };

// Whether a native engine loads is fixed for the life of the app, so the
// first answer from each engine is reused. Settings polls this, and asking
// again would fork the speech worker (and hold a model lease) every time.
const knownEngineStatus = new Map<"gguf" | "sherpa", EngineStatus>();

/** The family of `modelId`, or of the model dictation would use now. */
async function statusFamily(modelId: string | undefined): Promise<SpeechModelFamily | undefined> {
  if (modelId) return specFor(modelId)?.family;
  const { configStore } = await import("./config-store.js");
  const installed = listModels()
    .filter((model) => model.installed)
    .map((model) => model.id);
  const effective = effectiveLocalModelId(
    (await configStore.getSettings()).localVoiceModel || undefined,
    installed,
  );
  return effective ? specFor(effective)?.family : undefined;
}

/**
 * Whether the engine that runs `modelId` can load; without one, the engine
 * for the model dictation would use now. The GGUF models (transcribe.cpp) and
 * the sherpa-onnx models load different native libraries, so one can fail
 * while the other works.
 */
export async function engineStatus(modelId?: string): Promise<EngineStatus> {
  const family = await statusFamily(modelId);
  const gguf = family === "parakeet-gguf";
  const key = gguf ? "gguf" : "sherpa";
  const known = knownEngineStatus.get(key);
  if (known) return known;
  return withModelLease(async () => {
    try {
      const reused = host.current();
      const worker = await host.acquire();
      const status = await worker.status(gguf ? family : undefined);
      knownEngineStatus.set(key, status);
      // A worker forked only for this probe holds no model. Retire it (through
      // the lane, so it cannot kill a request that adopted it) instead of
      // leaving a process resident until the idle unload, which may be off.
      if (!reused) {
        void lane.run(async () => {
          if (host.current() === worker && host.heldModelId() === null) await host.retire();
        });
      }
      return status;
    } catch (error) {
      if (isolationUnavailable(error)) {
        const status = gguf
          ? {
              ready: false,
              error: "The transcribe.cpp voice engine runs only in the speech worker.",
            }
          : speechEngine.status();
        knownEngineStatus.set(key, status);
        return status;
      }
      // A failed launch may be transient; do not remember it.
      return { ready: false, error: errorMessage(error) };
    }
  });
}

function installedModel(modelId: string): { spec: SpeechModelSpec; directory: string } | null {
  const spec = specFor(modelId);
  const directory = modelDir(modelId);
  if (!spec || !directory || !isModelInstalled(modelId)) return null;
  return { spec, directory };
}

/**
 * Preload the recognizer so the first transcription after a hotkey press or
 * microphone start does not pay the model-load cost. Best effort: a missing
 * model or failed load is reported to the caller, which should ignore it —
 * the real transcription reports the actionable error.
 */
export async function warmLocalVoice(modelId: string): Promise<void> {
  const model = installedModel(modelId);
  if (!model) return;
  await lane.run(() =>
    withModelLease(async () => {
      if (modelState.loaded === modelId && host.current()) return;
      const request = modelState.request(modelId);
      // The language a transcription would use, so the warm-up builds the same recognizer and the first dictation reuses it.
      const { configStore } = await import("./config-store.js");
      const language = effectiveLanguage(
        model.spec,
        (await configStore.getSettings()).voiceLanguage,
      ).language;
      try {
        try {
          // The worker is chosen before the load is announced, so a retired model reports unloaded first.
          const worker = await host.prepare({ modelId, family: model.spec.family, language });
          request.announceLoad();
          await worker.load(modelId, model.directory, model.spec, language);
        } catch (error) {
          if (!isolationUnavailable(error)) throw error;
          request.announceLoad();
          speechEngine.load(model.spec, model.directory, language);
        }
        request.succeed();
      } catch (error) {
        request.fail(error, { aborted: false });
        throw error;
      }
    }),
  );
}

/** Settings changed the idle period: restart the countdown with the new value. */
export function reconfigureLocalSpeechIdleUnload(): Promise<void> {
  return idleUnloader.reconfigure();
}

/** Must run inside the lane. Retires the worker when it holds `modelId`, including a load that failed part-way. */
async function releaseHeldModel(modelId: string): Promise<void> {
  if (modelState.loaded !== modelId && host.heldModelId() !== modelId) return;
  // Releasing the process frees the native recognizer; a release frame would keep it allocated.
  await host.retire();
  speechEngine.release();
  markUnloaded();
}

export async function releaseRecognizer(modelId: string): Promise<void> {
  await lane.run(() => releaseHeldModel(modelId));
}

/**
 * Releases `modelId` and removes its files inside the speech lane, so a queued
 * warm-up or live-preview decode cannot load the model between the release and
 * the delete.
 */
export async function deleteLocalSpeechModel(modelId: string): Promise<void> {
  await lane.run(async () => {
    await releaseHeldModel(modelId);
    await deleteModel(modelId);
  });
}

async function transcribeAudio(
  audio: LocalSpeechAudio,
  modelId: string,
  signal?: AbortSignal,
): Promise<string> {
  const model = installedModel(modelId);
  if (!model) throw new Error(MODEL_MISSING_MESSAGE);
  const { configStore } = await import("./config-store.js");
  const settings = await configStore.getSettings();
  const request: LocalSpeechTranscribeInput = {
    modelId,
    modelDirectory: model.directory,
    spec: model.spec,
    audio,
    language: effectiveLanguage(model.spec, settings.voiceLanguage).language,
    translate: settings.voiceTranslateToEnglish === true,
    trimSilence: voiceTrimSilenceEnabled(settings.voiceTrimSilence),
    vadModelPath: await vadModelPath(),
    vocabulary: dictationVocabularyFromSettings(settings),
  };

  const target: SpeechWorkerTarget = {
    modelId,
    family: model.spec.family,
    language: request.language,
  };
  let activeClient: LocalSpeechProcessClient | null = null;
  return lane.run(
    () =>
      withModelLease(async () => {
        const load = modelState.request(modelId);
        try {
          const result = await runWithCrashRetry(
            async () => {
              // Each attempt re-checks: a crash drops a loaded model, so the
              // retry's reload is announced too. A worker that holds another
              // model or language is retired first, so the announcement follows it.
              activeClient = await host.prepare(target);
              if (signal?.aborted) {
                host.disposeIfCurrent(activeClient);
                signal.throwIfAborted();
              }
              load.announceLoad();
              return activeClient.transcribe(request);
            },
            {
              isCancelled: () => signal?.aborted === true,
              isCrash: (error) => error instanceof WorkerCrashError,
              onCrash: (_error, attempt) => {
                const crashed = activeClient;
                void warn("worker crashed", {
                  attempt,
                  stderr: crashed?.stderrTail().join("\n") ?? "",
                });
                if (crashed) host.disposeIfCurrent(crashed);
              },
            },
          ).catch(async (error: unknown) => {
            if (!isolationUnavailable(error)) throw error;
            signal?.throwIfAborted();
            return inProcess({
              ...request,
              kind: "transcribe",
              version: LOCAL_SPEECH_PROTOCOL_VERSION,
              requestId: "in-process",
            });
          });
          load.succeed();
          return result.text;
        } catch (error) {
          // Only a pending load has a visible state to settle; a user cancel
          // settles it as unloaded, never as a failure.
          load.fail(error, { aborted: signal?.aborted === true });
          throw error;
        }
      }),
    {
      signal,
      onCancelActive: () => {
        if (activeClient) host.disposeIfCurrent(activeClient);
      },
    },
  );
}

/**
 * A live stream on the streaming model `modelId`, decoded in the speech worker
 * as the user speaks. Every step runs in the speech lane. The stream holds a
 * model lease from start until it is finalized or cancelled, so the idle
 * unload cannot retire its worker mid-dictation. Anything that replaces the
 * worker (another model, a crash, a hang, a delete) ends the stream, and the
 * next step rejects, so the dictation is decoded in batch instead.
 */
export function openLocalSpeechStream(modelId: string): LiveStreamDriver {
  const streamId = randomUUID();
  let client: LocalSpeechProcessClient | null = null;
  let endLease: (() => void) | null = null;
  let closed = false;
  const release = () => {
    endLease?.();
    endLease = null;
  };
  const current = (): LocalSpeechProcessClient => {
    if (closed || !client || host.current() !== client)
      throw new Error("The live transcription stream ended early.");
    return client;
  };
  return {
    async start() {
      const model = installedModel(modelId);
      if (!model?.spec.streaming) throw new Error(MODEL_MISSING_MESSAGE);
      endLease = idleUnloader.begin();
      try {
        const { configStore } = await import("./config-store.js");
        const settings = await configStore.getSettings();
        const language = effectiveLanguage(model.spec, settings.voiceLanguage).language;
        const vocabulary = dictationVocabularyFromSettings(settings);
        await lane.run(async () => {
          if (closed) throw new Error("The live transcription stream was cancelled.");
          const load = modelState.request(modelId);
          try {
            const worker = await host.prepare({ modelId, family: model.spec.family, language });
            load.announceLoad();
            await worker.streamStart({
              streamId,
              modelId,
              modelDirectory: model.directory,
              spec: model.spec,
              language,
              vocabulary,
            });
            client = worker;
            load.succeed();
          } catch (error) {
            load.fail(error, { aborted: closed });
            throw error;
          }
        });
        if (closed) throw new Error("The live transcription stream was cancelled.");
      } catch (error) {
        release();
        throw error;
      }
    },
    feed: (pcm) => lane.run(() => current().streamFeed(streamId, pcm)),
    finalize: () =>
      lane
        .run(async () => (await current().streamFinalize(streamId)).text)
        .finally(() => {
          closed = true;
          client = null;
          release();
        }),
    cancel() {
      if (closed) return;
      closed = true;
      const held = client;
      client = null;
      void lane
        .run(async () => {
          if (held && host.current() === held) await held.streamCancel(streamId);
        })
        .catch(() => {
          // The worker is gone or busy elsewhere; its stream ended with it.
        })
        .finally(release);
    },
  };
}

export function transcribeLocalPcm16(
  pcm: Int16Array,
  modelId: string,
  signal?: AbortSignal,
): Promise<string> {
  return transcribeAudio({ kind: "pcm16", pcm }, modelId, signal);
}

/** Ogg/Opus voice notes (Telegram). The worker decodes them to 16 kHz and rejects notes over 30 minutes. */
export function transcribeLocalOggOpus(
  bytes: Uint8Array,
  modelId: string,
  signal?: AbortSignal,
): Promise<string> {
  return transcribeAudio({ kind: "ogg-opus", bytes }, modelId, signal);
}

/** Aiden Remote sends base64 PCM16; decode it once and transcribe. */
export function transcribePcm16Base64(pcmBase64: string, modelId: string): Promise<string> {
  return transcribeLocalPcm16(decodeAidenRemotePcm16ToInt16(pcmBase64), modelId);
}

export function disposeLocalSpeech(): void {
  idleUnloader.forget();
  host.shutDown();
  markUnloaded();
}

import { registerLoadedSubsystem } from "../loaded-subsystems.js";
registerLoadedSubsystem("localSpeech", { disposeLocalSpeech });
