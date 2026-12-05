import assert from "node:assert/strict";
import test from "node:test";
import { speechModel, type SpeechModelSpec } from "./local-speech-catalog.js";
import { ModelMissingError, type EngineTranscribeRequest } from "./local-speech-engine.js";
import {
  LOCAL_SPEECH_PROTOCOL_VERSION,
  type LocalSpeechParentMessage,
} from "./local-speech-protocol.js";
import { readFile } from "node:fs/promises";
import { decodeOggOpusToPcm16k, OggOpusTooLongError } from "./local-speech-opus.js";
import { MAX_PCM_SAMPLES } from "./local-speech-protocol.js";
import {
  createLocalSpeechMessageHandler,
  createRoutedSpeechEngine,
  replyToWorkerFrame,
  type LocalSpeechWorkerEngine,
} from "./local-speech-worker-core.js";

const parakeet = speechModel("parakeet-v3")!;
const canary = speechModel("canary-180m-flash")!;
const metal = speechModel("parakeet-v3-metal")!;

function fakeEngine(overrides: Partial<LocalSpeechWorkerEngine> = {}) {
  const requests: EngineTranscribeRequest[] = [];
  const loads: Array<{ spec: SpeechModelSpec; dir: string; language: string | null | undefined }> =
    [];
  let releases = 0;
  const engine: LocalSpeechWorkerEngine = {
    status: () => ({ ready: true, error: null }),
    load: (spec, dir, language) => {
      loads.push({ spec, dir, language });
      return { loadMs: 42 };
    },
    transcribe: (request) => {
      requests.push(request);
      return { text: "hallo welt", language: "de", decodeMs: 7 };
    },
    release: () => {
      releases += 1;
    },
    ...overrides,
  };
  return { engine, requests, loads, releases: () => releases };
}

function transcribe(
  spec: SpeechModelSpec,
  extra: Partial<Extract<LocalSpeechParentMessage, { kind: "transcribe" }>> = {},
) {
  return {
    version: LOCAL_SPEECH_PROTOCOL_VERSION,
    kind: "transcribe",
    requestId: "t1",
    modelId: spec.id,
    modelDirectory: "/models/x",
    spec,
    audio: { kind: "pcm16", pcm: new Int16Array([0, 16_384, -32_768, 32_767]) },
    language: null,
    translate: false,
    trimSilence: true,
    vadModelPath: "/res/silero_vad.onnx",
    ...extra,
  } satisfies LocalSpeechParentMessage;
}

test("pcm16 audio reaches the engine as normalized float samples with request options", async () => {
  const fake = fakeEngine();
  const reply = await createLocalSpeechMessageHandler(fake.engine)(transcribe(parakeet));
  assert.deepEqual(reply, {
    version: 2,
    kind: "result",
    requestId: "t1",
    text: "hallo welt",
    language: "de",
    decodeMs: 7,
  });
  assert.equal(fake.requests.length, 1);
  const request = fake.requests[0]!;
  assert.deepEqual(Array.from(request.samples), [0, 0.5, -1, 32_767 / 32_768]);
  assert.equal(request.modelDirectory, "/models/x");
  assert.equal(request.trimSilence, true);
  assert.equal(request.vadModelPath, "/res/silero_vad.onnx");
  assert.equal(request.language, null);
  assert.equal(request.task, "transcribe");
});

test("translate turns into a translate task only for a capable model and a non-English source", async () => {
  const fake = fakeEngine();
  const handle = createLocalSpeechMessageHandler(fake.engine);
  await handle(transcribe(canary, { language: "de", translate: true }));
  await handle(transcribe(canary, { language: "en", translate: true }));
  await handle(transcribe(parakeet, { language: "de", translate: true }));
  await handle(transcribe(canary, { language: "de", translate: false }));
  assert.deepEqual(
    fake.requests.map((request) => request.task),
    ["translate", "transcribe", "transcribe", "transcribe"],
  );
});

test("missing model files reply with a model-missing failure", async () => {
  const fake = fakeEngine({
    transcribe: () => {
      throw new ModelMissingError();
    },
  });
  const reply = await createLocalSpeechMessageHandler(fake.engine)(transcribe(parakeet));
  assert.equal(reply.kind, "failure");
  assert.equal(reply.kind === "failure" && reply.code, "model-missing");
  assert.match(reply.kind === "failure" ? reply.message : "", /isn't downloaded/);
});

test("a load carries the requested language into the engine, so warm-up matches the transcription", async () => {
  const fake = fakeEngine();
  const handle = createLocalSpeechMessageHandler(fake.engine);
  const reply = await handle({
    version: 2,
    kind: "load",
    requestId: "l-de",
    modelId: parakeet.id,
    modelDirectory: "/models/x",
    spec: parakeet,
    language: "de",
  });
  assert.equal(reply.kind, "result");
  assert.equal(fake.loads[0]!.language, "de");
});

test("a load without a language builds the recognizer with no language, as before", async () => {
  const fake = fakeEngine();
  await createLocalSpeechMessageHandler(fake.engine)({
    version: 2,
    kind: "load",
    requestId: "l-none",
    modelId: parakeet.id,
    modelDirectory: "/models/x",
    spec: parakeet,
  });
  assert.equal(fake.loads[0]!.language, null);
});

test("a load with a malformed language is refused before reaching the engine", async () => {
  const fake = fakeEngine();
  const reply = await replyToWorkerFrame(
    {
      version: 2,
      kind: "load",
      requestId: "l-bad",
      modelId: parakeet.id,
      modelDirectory: "/models/x",
      spec: parakeet,
      language: "not a language!",
    },
    createLocalSpeechMessageHandler(fake.engine),
  );
  assert.equal(reply?.kind === "failure" && reply.code, "invalid-request");
  assert.equal(fake.loads.length, 0);
});

test("an engine that cannot load replies engine-unavailable", async () => {
  const fake = fakeEngine({
    status: () => ({ ready: false, error: "On-device engine failed to load: dlopen" }),
    load: () => {
      throw new Error("On-device engine failed to load: dlopen");
    },
  });
  const reply = await createLocalSpeechMessageHandler(fake.engine)({
    version: 2,
    kind: "load",
    requestId: "l1",
    modelId: parakeet.id,
    modelDirectory: "/models/x",
    spec: parakeet,
  });
  assert.equal(reply.kind === "failure" && reply.code, "engine-unavailable");
});

test("without a decoder, ogg-opus audio is reported as unsupported", async () => {
  const fake = fakeEngine();
  const reply = await createLocalSpeechMessageHandler(fake.engine)(
    transcribe(parakeet, {
      audio: { kind: "ogg-opus", bytes: new Uint8Array([79, 103, 103, 83]) },
    }),
  );
  assert.equal(reply.kind === "failure" && reply.code, "unsupported-audio");
  assert.equal(fake.requests.length, 0);
});

test("ogg-opus audio is decoded when a decoder is provided", async () => {
  const fake = fakeEngine();
  const decoded = new Float32Array([0.25, -0.25]);
  const reply = await createLocalSpeechMessageHandler(fake.engine, {
    decodeOggOpus: async () => decoded,
  })(transcribe(parakeet, { audio: { kind: "ogg-opus", bytes: new Uint8Array([1]) } }));
  assert.equal(reply.kind, "result");
  assert.equal(fake.requests[0]!.samples, decoded);
});

test("the decoder is given the 30-minute cap and its too-long rejection maps to unsupported audio", async () => {
  const fake = fakeEngine();
  const caps: Array<number | undefined> = [];
  const reply = await createLocalSpeechMessageHandler(fake.engine, {
    decodeOggOpus: async (_bytes, options) => {
      caps.push(options?.maxSamples);
      throw new OggOpusTooLongError();
    },
  })(transcribe(parakeet, { audio: { kind: "ogg-opus", bytes: new Uint8Array([1]) } }));
  assert.deepEqual(caps, [MAX_PCM_SAMPLES]);
  assert.equal(reply.kind === "failure" && reply.code, "unsupported-audio");
  assert.equal(
    reply.kind === "failure" && reply.message,
    "This voice note is too long for on-device transcription.",
  );
  assert.equal(fake.requests.length, 0);
});

test("an Ogg/Opus note that decodes past 30 minutes fails cleanly without reaching the engine", async () => {
  const fake = fakeEngine();
  const tooLong = new Float32Array(16_000 * 60 * 30 + 1);
  const reply = await createLocalSpeechMessageHandler(fake.engine, {
    decodeOggOpus: async () => tooLong,
  })(transcribe(parakeet, { audio: { kind: "ogg-opus", bytes: new Uint8Array([1]) } }));
  assert.equal(reply.kind, "failure");
  assert.equal(
    reply.kind === "failure" && reply.message,
    "This voice note is too long for on-device transcription.",
  );
  assert.equal(reply.kind === "failure" && reply.code, "unsupported-audio");
  assert.equal(fake.requests.length, 0);
});

test("an Ogg/Opus note of exactly 30 minutes is still transcribed", async () => {
  const fake = fakeEngine();
  const reply = await createLocalSpeechMessageHandler(fake.engine, {
    decodeOggOpus: async () => new Float32Array(16_000 * 60 * 30),
  })(transcribe(parakeet, { audio: { kind: "ogg-opus", bytes: new Uint8Array([1]) } }));
  assert.equal(reply.kind, "result");
});

test("status, load and release answer with engine results", async () => {
  const fake = fakeEngine();
  const handle = createLocalSpeechMessageHandler(fake.engine);
  assert.deepEqual(await handle({ version: 2, kind: "status", requestId: "s1" }), {
    version: 2,
    kind: "result",
    requestId: "s1",
    ready: true,
    error: null,
  });
  assert.deepEqual(
    await handle({
      version: 2,
      kind: "load",
      requestId: "l1",
      modelId: parakeet.id,
      modelDirectory: "/m",
      spec: parakeet,
    }),
    { version: 2, kind: "result", requestId: "l1", loadMs: 42 },
  );
  assert.equal(fake.loads[0]!.dir, "/m");
  assert.deepEqual(await handle({ version: 2, kind: "release", requestId: "r1" }), {
    version: 2,
    kind: "result",
    requestId: "r1",
  });
  assert.equal(fake.releases(), 1);
});

test("a Telegram-style Ogg/Opus note reaches the engine as 16 kHz samples", async () => {
  const fake = fakeEngine();
  const bytes = new Uint8Array(
    await readFile(new URL("./fixtures/voice-note-440hz-left.ogg", import.meta.url)),
  );
  const reply = await createLocalSpeechMessageHandler(fake.engine, {
    decodeOggOpus: decodeOggOpusToPcm16k,
  })(transcribe(parakeet, { audio: { kind: "ogg-opus", bytes } }));
  assert.equal(reply.kind, "result");
  assert.equal(fake.requests[0]!.samples.length, 16_000);
});

test("corrupt Ogg/Opus fails the request as decode-failed", async () => {
  const fake = fakeEngine();
  const reply = await createLocalSpeechMessageHandler(fake.engine, {
    decodeOggOpus: decodeOggOpusToPcm16k,
  })(transcribe(parakeet, { audio: { kind: "ogg-opus", bytes: new Uint8Array(512).fill(3) } }));
  assert.equal(reply.kind === "failure" && reply.code, "decode-failed");
  assert.equal(fake.requests.length, 0);
});

test("an invalid frame that names a request fails at once instead of timing out", async () => {
  const fake = fakeEngine();
  const handle = createLocalSpeechMessageHandler(fake.engine);
  const invalid = { ...transcribe(parakeet), requestId: "bad-1", language: "not a language" };
  assert.deepEqual(await replyToWorkerFrame(invalid, handle), {
    version: 2,
    kind: "failure",
    requestId: "bad-1",
    message: "Invalid on-device transcription request.",
    code: "invalid-request",
  });
  assert.equal(fake.requests.length, 0);
  assert.equal(await replyToWorkerFrame({ kind: "transcribe" }, handle), null);
  assert.equal(await replyToWorkerFrame({ requestId: "" }, handle), null);
  assert.equal(await replyToWorkerFrame("noise", handle), null);
  const valid = await replyToWorkerFrame({ version: 2, kind: "status", requestId: "s9" }, handle);
  assert.equal(valid?.kind, "result");
});

test("GGUF models run on transcribe.cpp and every other model on sherpa-onnx, one engine held at a time", async () => {
  const sherpa = fakeEngine();
  let gpuDecodes = 0;
  const gguf = fakeEngine({
    transcribe: () => {
      gpuDecodes += 1;
      return { text: "from metal", language: null, decodeMs: 3 };
    },
  });
  const handle = createLocalSpeechMessageHandler(
    createRoutedSpeechEngine(sherpa.engine, gguf.engine),
  );

  const metalReply = await handle(transcribe(metal));
  assert.equal(metalReply.kind === "result" && metalReply.text, "from metal");
  assert.equal(sherpa.requests.length, 0);
  assert.equal(sherpa.releases(), 1, "switching to the GPU engine frees the sherpa recognizer");

  const sherpaReply = await handle(transcribe(parakeet));
  assert.equal(sherpaReply.kind === "result" && sherpaReply.text, "hallo welt");
  assert.equal(gpuDecodes, 1);
  assert.equal(gguf.releases(), 1, "switching back frees the GPU model");
});

test("a GGUF model on a worker without transcribe.cpp fails as engine-unavailable", async () => {
  const sherpa = fakeEngine();
  const handle = createLocalSpeechMessageHandler(createRoutedSpeechEngine(sherpa.engine, null));
  const reply = await handle(transcribe(metal));
  assert.equal(reply.kind === "failure" && reply.code, "engine-unavailable");
  assert.equal(sherpa.requests.length, 0);
  const status = await handle({
    version: 2,
    kind: "status",
    requestId: "s3",
    family: "parakeet-gguf",
  });
  assert.equal(status.kind === "result" && status.ready, false);
});

test("a transcribe.cpp engine that fails to load reports unavailable for Metal models while sherpa stays ready", async () => {
  const sherpa = fakeEngine();
  const gguf = fakeEngine({
    status: () => ({ ready: false, error: "The Metal voice engine failed to load: dlopen" }),
    load: async () => {
      const error = new Error("The Metal voice engine failed to load: dlopen");
      error.name = "EngineUnavailableError";
      throw error;
    },
  });
  const handle = createLocalSpeechMessageHandler(
    createRoutedSpeechEngine(sherpa.engine, gguf.engine),
  );
  const reply = await handle({
    version: 2,
    kind: "load",
    requestId: "l2",
    modelId: metal.id,
    modelDirectory: "/models/metal",
    spec: metal,
  });
  assert.equal(reply.kind === "failure" && reply.code, "engine-unavailable");

  const metalStatus = await handle({
    version: 2,
    kind: "status",
    requestId: "s1",
    family: "parakeet-gguf",
  });
  assert.equal(metalStatus.kind === "result" && metalStatus.ready, false);
  assert.match(metalStatus.kind === "result" ? (metalStatus.error ?? "") : "", /dlopen/);
  const sherpaStatus = await handle({
    version: 2,
    kind: "status",
    requestId: "s2",
    family: "nemo-transducer",
  });
  assert.equal(sherpaStatus.kind === "result" && sherpaStatus.ready, true);
});

test("stream frames reach the transcribe.cpp engine as float samples, and only streaming models stream", async () => {
  const unified = speechModel("parakeet-unified-en-0.6b")!;
  const sherpa = fakeEngine();
  const gguf = fakeEngine();
  const started: string[] = [];
  const fed: number[][] = [];
  gguf.engine.streamStart = async (request) => {
    started.push(`${request.streamId}:${request.spec.id}:${request.language}`);
  };
  gguf.engine.streamFeed = async (_streamId, samples) => {
    fed.push(Array.from(samples));
    return { committed: "hello", tentative: "there" };
  };
  gguf.engine.streamFinalize = async () => ({ text: "hello there", language: null, decodeMs: 4 });
  const handle = createLocalSpeechMessageHandler(
    createRoutedSpeechEngine(sherpa.engine, gguf.engine),
  );
  const base = { version: LOCAL_SPEECH_PROTOCOL_VERSION, requestId: "q" } as const;

  const start = await handle({
    ...base,
    kind: "streamStart",
    streamId: "s1",
    modelId: unified.id,
    modelDirectory: "/m",
    spec: unified,
    language: "en",
  });
  assert.equal(start.kind, "result");
  assert.deepEqual(started, ["s1:parakeet-unified-en-0.6b:en"]);
  assert.equal(sherpa.releases(), 1, "streaming frees the sherpa recognizer like any GGUF load");

  const feed = await handle({
    ...base,
    kind: "streamFeed",
    streamId: "s1",
    pcm: new Int16Array([16_384, -32_768]),
  });
  assert.deepEqual(feed.kind === "result" && [feed.committed, feed.tentative], ["hello", "there"]);
  assert.deepEqual(fed, [[0.5, -1]]);
  const final = await handle({ ...base, kind: "streamFinalize", streamId: "s1" });
  assert.equal(final.kind === "result" && final.text, "hello there");

  // Parakeet v3 on Metal re-decodes instead; it has no stream.
  const refused = await handle({
    ...base,
    kind: "streamStart",
    streamId: "s2",
    modelId: metal.id,
    modelDirectory: "/m",
    spec: metal,
    language: null,
  });
  assert.equal(refused.kind === "failure" && refused.code, "invalid-request");
});

test("a stream that fails in the worker is a decode failure, which the parent answers with a batch decode", async () => {
  const unified = speechModel("parakeet-unified-en-0.6b")!;
  const gguf = fakeEngine({
    streamStart: async () => {},
    streamFeed: async () => {
      throw new Error("vk::DeviceLostError");
    },
  });
  const handle = createLocalSpeechMessageHandler(
    createRoutedSpeechEngine(fakeEngine().engine, gguf.engine),
  );
  const base = { version: LOCAL_SPEECH_PROTOCOL_VERSION, requestId: "q" } as const;
  await handle({
    ...base,
    kind: "streamStart",
    streamId: "s1",
    modelId: unified.id,
    modelDirectory: "/m",
    spec: unified,
    language: null,
  });
  const reply = await handle({
    ...base,
    kind: "streamFeed",
    streamId: "s1",
    pcm: new Int16Array(4),
  });
  assert.equal(reply.kind === "failure" && reply.code, "decode-failed");
});
