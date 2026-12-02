// On-device speech-to-text via transcribe.cpp (ggml) for GGUF models. On
// Apple silicon it runs on the GPU through Metal; on Linux through Vulkan when
// the host has a Vulkan loader, else on the CPU. Streaming models also decode
// while the user speaks, through one `Session.stream()`. Electron-free and
// free of any static import of `transcribe-cpp`: the desktop speech worker
// injects the loader, so the CLI bundle never reaches the native package.

import { existsSync } from "node:fs";
import * as path from "node:path";
import { engineLanguageCode, type SpeechModelSpec } from "./local-speech-catalog.js";
import {
  atLeastOneSecond,
  decodeRanges,
  joinSegmentTexts,
  ModelMissingError,
  warnToStderr,
  type EngineTranscribeRequest,
  type EngineTranscribeResult,
  type SpeechRegionDetector,
} from "./local-speech-engine.js";

const SAMPLE_RATE = 16_000;
/** One second of silence: the first decode after a load compiles the GPU pipelines. */
const WARM_UP_SAMPLES = SAMPLE_RATE;

type Backend = "auto" | "cpu";

/** Recognizer options this engine passes to a run or a stream (a subset of transcribe-cpp 0.5's). */
export interface TranscribeCppDecodeOptions {
  timestamps?: "none";
  language?: string;
  vocabulary?: readonly string[];
  prompt?: string;
}

export interface TranscribeCppStreamText {
  committed: string;
  tentative: string;
  full: string;
}

// The slice of the transcribe-cpp 0.5 API this engine uses.
export interface TranscribeCppStream {
  feed(pcm: Float32Array): Promise<unknown>;
  finalize(): Promise<unknown>;
  readonly text: TranscribeCppStreamText;
  readonly state: string;
  readonly lastStatus?: Error | null;
  readonly snapshot?: { language?: string };
  reset(): void;
}
export interface TranscribeCppSession {
  run(
    pcm: Float32Array,
    options: TranscribeCppDecodeOptions,
  ): Promise<{ text: string; language?: string }>;
  stream(options?: Omit<TranscribeCppDecodeOptions, "timestamps">): Promise<TranscribeCppStream>;
  dispose(): void;
}
export interface TranscribeCppModel {
  createSession(options?: { nThreads?: number }): TranscribeCppSession;
  supports?(feature: string): boolean;
  /** The backend the model loaded on, such as `metal`, `vulkan` or `cpu`. */
  readonly backend?: string;
  dispose(): void;
}
export interface TranscribeCppModule {
  initialize(): Promise<void>;
  TranscribeModel: {
    load(file: string, options?: { backend?: Backend }): Promise<TranscribeCppModel>;
  };
}

/** The model needs transcribe.cpp, which this host or build cannot load. */
export class EngineUnavailableError extends Error {
  override name = "EngineUnavailableError";
}

/** A stream request named a stream this engine no longer holds (replaced, reset or failed). */
export class StreamLostError extends Error {
  override name = "StreamLostError";
  constructor() {
    super("The live transcription stream ended early.");
  }
}

export interface TranscribeCppEngineDeps {
  /** Loads the native module once; a rejection means the engine is unavailable here. */
  load: () => Promise<TranscribeCppModule>;
  /** Shared Silero VAD (sherpa-onnx), so trimming silence works the same on every engine. */
  detectRegions: SpeechRegionDetector;
  exists?: (filePath: string) => boolean;
  /** Diagnostics; never given transcript text. Defaults to the worker's stderr. */
  warn?: (message: string) => void;
}

/** What a stream starts with: the model, its directory, and the language and words to bias toward. */
export interface EngineStreamRequest {
  streamId: string;
  spec: SpeechModelSpec;
  modelDirectory: string;
  language: string | null;
  vocabulary?: readonly string[];
}
export interface EngineStreamSnapshot {
  committed: string;
  tentative: string;
}

interface Slot {
  id: string;
  directory: string;
  backend: Backend;
  model: TranscribeCppModel;
  session: TranscribeCppSession;
}
interface ActiveStream {
  id: string;
  slot: Slot;
  stream: TranscribeCppStream;
}

const LANGUAGE = /^[a-z]{2,3}$/;

/** A language the model reported (`en`, `en-US`, `<lang-en>`), as a base code. */
function baseLanguage(language: string | undefined): string | null {
  if (!language) return null;
  const base = language
    .trim()
    .replace(/^<lang-|>$/gu, "")
    .split(/[-_]/u)[0]!
    .toLowerCase();
  return LANGUAGE.test(base) ? base : null;
}

// Failures that say nothing about the GPU: a retry on the CPU would fail the same way.
const NOT_A_BACKEND_FAILURE = new Set([
  "ModelMissingError",
  "EngineUnavailableError",
  "StreamLostError",
  "Aborted",
  "AbortError",
  "Busy",
  "InvalidArgument",
  "InputTooLong",
  "InputTooShort",
  "UnsupportedRequest",
  "UnsupportedRole",
  "NotImplementedByModel",
  "ModelFileNotFound",
]);

function errorText(error: unknown): string {
  if (!(error instanceof Error)) return String(error);
  return `${error.name}: ${error.message}`;
}

/** The native package for this host, and its library's file name. Null where transcribe.cpp does not ship. */
export function transcribeCppPackage(
  platform: NodeJS.Platform,
  arch: string,
): { name: string; library: string } | null {
  if (platform === "darwin" && arch === "arm64")
    return { name: "@transcribe-cpp/darwin-arm64-metal", library: "libtranscribe.dylib" };
  if (platform === "linux" && (arch === "x64" || arch === "arm64")) {
    return { name: `@transcribe-cpp/linux-${arch}-cpu-vulkan`, library: "libtranscribe.so" };
  }
  return null;
}

/**
 * transcribe-cpp finds its native library through `require.resolve`, which in
 * a packaged app answers with a path inside app.asar that dlopen cannot read.
 * The library is unpacked next to it (package.json `asarUnpack`); this is that
 * path, or null outside a packaged Apple silicon or Linux build. ggml loads
 * its backends (Metal, Vulkan, the CPU variants) from the same directory.
 */
export function unpackedTranscribeLibrary(
  resolvePackageJson: () => string,
  platform: NodeJS.Platform,
  arch: string,
  separator: string = path.sep,
): string | null {
  const nativePackage = transcribeCppPackage(platform, arch);
  if (!nativePackage) return null;
  let file: string;
  try {
    file = resolvePackageJson();
  } catch {
    return null;
  }
  const marker = `${separator}app.asar${separator}`;
  const at = file.indexOf(marker);
  if (at === -1) return null;
  const unpacked = `${file.slice(0, at)}${separator}app.asar.unpacked${separator}${file.slice(at + marker.length)}`;
  return `${unpacked.slice(0, unpacked.lastIndexOf(separator))}${separator}${nativePackage.library}`;
}

export function createTranscribeCppEngine(deps: TranscribeCppEngineDeps) {
  const exists = deps.exists ?? existsSync;
  const warn = deps.warn ?? warnToStderr;
  let module: Promise<TranscribeCppModule> | null = null;
  let slot: Slot | null = null;
  let active: ActiveStream | null = null;
  /** After a GPU failure this engine (one worker's life) stays on the CPU. */
  let backend: Backend = "auto";

  function engineModule(): Promise<TranscribeCppModule> {
    module ??= (async () => {
      try {
        const loaded = await deps.load();
        await loaded.initialize();
        return loaded;
      } catch (error) {
        throw new EngineUnavailableError(
          `The transcribe.cpp voice engine failed to load: ${error instanceof Error ? error.message : String(error)}`,
        );
      }
    })();
    return module;
  }

  function endStream(): void {
    const held = active;
    active = null;
    if (!held) return;
    try {
      held.stream.reset();
    } catch {
      // Already ended.
    }
  }

  function dropSlot(): void {
    endStream();
    const held = slot;
    slot = null;
    if (!held) return;
    // Production frees GPU memory by retiring the worker process; disposing
    // here covers the in-process path, a switch between GGUF models and a
    // reload on the CPU.
    try {
      held.session.dispose();
      held.model.dispose();
    } catch {
      // Already gone.
    }
  }

  /** Whether `slot` ran on a GPU, so a failure there is worth retrying on the CPU. */
  function onGpu(held: Slot | null): boolean {
    if (backend === "cpu") return false;
    if (!held) return true;
    return held.backend !== "cpu" && !(held.model.backend ?? "").toLowerCase().startsWith("cpu");
  }

  function fallsBackToCpu(error: unknown, held: Slot | null): boolean {
    if (error instanceof Error && NOT_A_BACKEND_FAILURE.has(error.name)) return false;
    return onGpu(held);
  }

  function switchToCpu(what: string, error: unknown): void {
    // Never the transcript: only what failed and the engine's error.
    warn(`transcribe.cpp ${what} failed on the GPU; reloading on the CPU: ${errorText(error)}`);
    backend = "cpu";
    dropSlot();
  }

  async function loadSlot(
    spec: SpeechModelSpec,
    dir: string,
    modelPath: string,
    on: Backend,
  ): Promise<Slot> {
    const engine = await engineModule();
    const model = await engine.TranscribeModel.load(modelPath, { backend: on });
    let session: TranscribeCppSession | null = null;
    try {
      session = model.createSession({});
      // A cold Metal shader cache makes the first decode slow (about 0.5 s on an
      // M1 Max), so loading pays it instead of the first dictation.
      await session.run(new Float32Array(WARM_UP_SAMPLES), { timestamps: "none" });
    } catch (error) {
      try {
        session?.dispose();
        model.dispose();
      } catch {
        // Already gone.
      }
      throw error;
    }
    return { id: spec.id, directory: dir, backend: on, model, session };
  }

  async function ensure(spec: SpeechModelSpec, dir: string): Promise<Slot> {
    if (slot && slot.id === spec.id && slot.directory === dir) return slot;
    dropSlot();
    const file = spec.files.model;
    if (!file) throw new Error(`${spec.id} has no model file.`);
    const modelPath = path.join(dir, file);
    if (!exists(modelPath)) throw new ModelMissingError();
    try {
      slot = await loadSlot(spec, dir, modelPath, backend);
    } catch (error) {
      if (!fallsBackToCpu(error, null)) throw error;
      switchToCpu("loading the model", error);
      slot = await loadSlot(spec, dir, modelPath, backend);
    }
    return slot;
  }

  /** Recognizer options: the language hint where the model takes one, and words to bias toward. */
  function decodeOptions(
    held: Slot,
    spec: SpeechModelSpec,
    language: string | null,
    vocabulary: readonly string[] | undefined,
  ): Omit<TranscribeCppDecodeOptions, "timestamps"> {
    const options: Omit<TranscribeCppDecodeOptions, "timestamps"> = {};
    if (language && spec.capabilities.languageHint)
      options.language = engineLanguageCode(spec, language);
    const words = vocabulary?.filter((word) => word.trim().length > 0) ?? [];
    if (words.length > 0) {
      if (held.model.supports?.("vocabulary")) options.vocabulary = words;
      else if (held.model.supports?.("context_prompt")) options.prompt = words.join(", ");
    }
    return options;
  }

  async function decode(
    request: EngineTranscribeRequest,
    held: Slot,
  ): Promise<EngineTranscribeResult> {
    const started = performance.now();
    const samples = atLeastOneSecond(request.samples);
    const options = {
      timestamps: "none" as const,
      ...decodeOptions(held, request.spec, request.language, request.vocabulary),
    };
    const texts: string[] = [];
    let detected: string | null = null;
    for (const range of decodeRanges(samples, request.spec, request, deps.detectRegions)) {
      const result = await held.session.run(
        atLeastOneSecond(samples.subarray(range.start, range.end)),
        options,
      );
      texts.push(result.text);
      detected ??= baseLanguage(result.language);
    }
    return {
      text: joinSegmentTexts(texts),
      language: detected,
      decodeMs: performance.now() - started,
    };
  }

  function heldStream(streamId: string): ActiveStream {
    if (!active || active.id !== streamId || active.slot !== slot) throw new StreamLostError();
    return active;
  }

  function snapshotOf(stream: TranscribeCppStream): EngineStreamSnapshot {
    const { committed, tentative } = stream.text;
    return { committed: committed.trim(), tentative: tentative.trim() };
  }

  /** A stream that failed is over; on the GPU the engine moves to the CPU for the batch decode that follows. */
  function failStream(held: ActiveStream, what: string, error: unknown): never {
    if (active === held) endStream();
    if (fallsBackToCpu(error, held.slot)) switchToCpu(what, error);
    throw error;
  }

  return {
    async status(): Promise<{ ready: boolean; error: string | null }> {
      try {
        await engineModule();
        return { ready: true, error: null };
      } catch (error) {
        return { ready: false, error: error instanceof Error ? error.message : String(error) };
      }
    },

    async load(spec: SpeechModelSpec, dir: string): Promise<{ loadMs: number }> {
      const started = performance.now();
      await ensure(spec, dir);
      return { loadMs: performance.now() - started };
    },

    async transcribe(request: EngineTranscribeRequest): Promise<EngineTranscribeResult> {
      if (request.samples.length === 0) return { text: "", language: null, decodeMs: 0 };
      // transcribe.cpp runs one decode per model at a time, and a whole-clip
      // decode supersedes a live stream (its owner falls back to this path).
      endStream();
      const held = await ensure(request.spec, request.modelDirectory);
      try {
        return await decode(request, held);
      } catch (error) {
        if (!fallsBackToCpu(error, held)) throw error;
        switchToCpu("a decode", error);
        return decode(request, await ensure(request.spec, request.modelDirectory));
      }
    },

    /** Opens a stream for `request.streamId`, replacing any other. */
    async streamStart(request: EngineStreamRequest): Promise<void> {
      endStream();
      const open = async () => {
        const held = await ensure(request.spec, request.modelDirectory);
        const stream = await held.session.stream(
          decodeOptions(held, request.spec, request.language, request.vocabulary),
        );
        active = { id: request.streamId, slot: held, stream };
      };
      try {
        await open();
      } catch (error) {
        if (!fallsBackToCpu(error, slot)) throw error;
        switchToCpu("starting a stream", error);
        await open();
      }
    },

    async streamFeed(streamId: string, samples: Float32Array): Promise<EngineStreamSnapshot> {
      const held = heldStream(streamId);
      try {
        // transcribe.cpp reads the chunk on a worker thread; `samples` is this call's own copy.
        await held.stream.feed(samples);
        if (held.stream.state === "failed")
          throw held.stream.lastStatus ?? new Error("The stream failed.");
      } catch (error) {
        failStream(held, "a stream decode", error);
      }
      if (active !== held) throw new StreamLostError();
      return snapshotOf(held.stream);
    },

    async streamFinalize(streamId: string): Promise<EngineTranscribeResult> {
      const held = heldStream(streamId);
      const started = performance.now();
      try {
        await held.stream.finalize();
        if (held.stream.state === "failed")
          throw held.stream.lastStatus ?? new Error("The stream failed.");
      } catch (error) {
        failStream(held, "finishing a stream", error);
      }
      if (active !== held) throw new StreamLostError();
      const text = held.stream.text.full.trim();
      let language: string | null = null;
      try {
        language = baseLanguage(held.stream.snapshot?.language);
      } catch {
        // The language is a hint; the text stands without it.
      }
      endStream();
      return { text, language, decodeMs: performance.now() - started };
    },

    streamCancel(streamId: string): void {
      if (active?.id === streamId) endStream();
    },

    release(): void {
      dropSlot();
    },

    loadedModelId(): string | null {
      return slot?.id ?? null;
    },

    /** The backend this engine now loads models on: `auto` until a GPU failure, then `cpu`. */
    backend(): Backend {
      return backend;
    },
  };
}

export type TranscribeCppEngine = ReturnType<typeof createTranscribeCppEngine>;
