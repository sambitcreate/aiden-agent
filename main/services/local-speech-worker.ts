// Electron utility-process entry for on-device speech recognition. Unlike the
// CLI worker, it can also run GGUF models on transcribe.cpp (Metal on Apple
// silicon; Vulkan, else the CPU, on Linux), streaming models included.

import { createRequire } from "node:module";
import { createSileroRegionDetector, loadSherpa, speechEngine } from "./local-speech-engine.js";
import { decodeOggOpusToPcm16k } from "./local-speech-opus.js";
import {
  createTranscribeCppEngine,
  transcribeCppPackage,
  unpackedTranscribeLibrary,
  type TranscribeCppModule,
} from "./local-speech-transcribe-cpp.js";
import {
  createLocalSpeechMessageHandler,
  createRoutedSpeechEngine,
  replyToWorkerFrame,
} from "./local-speech-worker-core.js";

async function loadTranscribeCpp(): Promise<TranscribeCppModule> {
  // In a packaged app the binding would resolve its library inside app.asar,
  // which dlopen cannot read, so point it at the unpacked copy.
  const require = createRequire(import.meta.url);
  const nativePackage = transcribeCppPackage(process.platform, process.arch);
  const library = nativePackage
    ? unpackedTranscribeLibrary(
        () => require.resolve(`${nativePackage.name}/package.json`),
        process.platform,
        process.arch,
      )
    : null;
  if (library && !process.env.TRANSCRIBE_LIBRARY) process.env.TRANSCRIBE_LIBRARY = library;
  // Typed against the engine's slice, so an API change in transcribe-cpp fails type-checking here.
  const loaded: TranscribeCppModule = await import("transcribe-cpp");
  return loaded;
}

const handle = createLocalSpeechMessageHandler(
  createRoutedSpeechEngine(
    speechEngine,
    createTranscribeCppEngine({
      load: loadTranscribeCpp,
      detectRegions: createSileroRegionDetector(loadSherpa),
    }),
  ),
  { decodeOggOpus: decodeOggOpusToPcm16k },
);

const parentPort = (
  process as NodeJS.Process & {
    parentPort?: {
      postMessage: (message: unknown) => void;
      on: (event: "message", listener: (event: { data: unknown }) => void) => void;
    };
  }
).parentPort;
if (!parentPort)
  throw new Error("On-device transcription worker requires an Electron parent port.");

parentPort.on("message", (event) => {
  void replyToWorkerFrame(event.data, handle).then((reply) => {
    if (reply) parentPort.postMessage(reply);
  });
});
