import assert from "node:assert/strict";
import test from "node:test";
import { speechModel } from "./local-speech-catalog.js";
import { ModelMissingError, type EngineTranscribeRequest } from "./local-speech-engine.js";
import {
  createTranscribeCppEngine,
  EngineUnavailableError,
  transcribeCppPackage,
  unpackedTranscribeLibrary,
  type TranscribeCppModule,
} from "./local-speech-transcribe-cpp.js";

const metal = speechModel("parakeet-v3-metal")!;
const otherGguf = { ...metal, id: "other-gguf", files: { model: "other.gguf" } };

interface FakeOptions {
  text?: (run: number) => string;
  language?: string;
  /** Features the loaded model reports through `supports`. */
  features?: readonly string[];
  /** Fails a load on these backends. */
  failLoad?: (backend: string | undefined) => Error | null;
  /** Fails a decode (warm-ups included) on these backends. */
  failRun?: (backend: string | undefined, run: number) => Error | null;
  /** Fails a stream feed on these backends. */
  failFeed?: (backend: string | undefined) => Error | null;
  /** What the model says it loaded on for `auto`. */
  autoBackend?: string;
}

function fakeTranscribeCpp(options: FakeOptions = {}) {
  const loads: Array<{ file: string; backend: string | undefined }> = [];
  const runs: number[] = [];
  const runOptions: unknown[] = [];
  const streams: Array<{ options: unknown; fed: number[]; finalized: boolean; reset: boolean }> =
    [];
  const disposed: string[] = [];
  let initialized = 0;
  const module: TranscribeCppModule = {
    async initialize() {
      initialized += 1;
    },
    TranscribeModel: {
      async load(file, loadOptions) {
        const backend = loadOptions?.backend;
        loads.push({ file, backend });
        const loadError = options.failLoad?.(backend);
        if (loadError) throw loadError;
        return {
          backend: backend === "cpu" ? "cpu" : (options.autoBackend ?? "metal"),
          supports: (feature: string) => options.features?.includes(feature) ?? false,
          createSession: () => ({
            async run(pcm, runOpts) {
              runs.push(pcm.length);
              runOptions.push(runOpts);
              const runError = options.failRun?.(backend, runs.length);
              if (runError) throw runError;
              return {
                text: options.text?.(runs.length) ?? `part${runs.length}`,
                language: options.language,
              };
            },
            async stream(streamOpts) {
              const record = {
                options: streamOpts,
                fed: [] as number[],
                finalized: false,
                reset: false,
              };
              streams.push(record);
              let words: string[] = [];
              return {
                get state() {
                  return record.reset ? "idle" : record.finalized ? "finished" : "active";
                },
                lastStatus: null,
                get text() {
                  const committed = words.slice(0, -1).join(" ");
                  const tentative = words[words.length - 1] ?? "";
                  return record.finalized
                    ? { committed: words.join(" "), tentative: "", full: words.join(" ") }
                    : { committed, tentative, full: words.join(" ") };
                },
                snapshot: { language: options.language ?? "" },
                async feed(pcm: Float32Array) {
                  const feedError = options.failFeed?.(backend);
                  if (feedError) throw feedError;
                  record.fed.push(pcm.length);
                  words = [...words, `w${record.fed.length}`];
                },
                async finalize() {
                  record.finalized = true;
                },
                reset() {
                  record.reset = true;
                },
              };
            },
            dispose: () => disposed.push(`session:${file}`),
          }),
          dispose: () => disposed.push(`model:${file}`),
        };
      },
    },
  };
  return { module, loads, runs, runOptions, streams, disposed, initialized: () => initialized };
}

function request(extra: Partial<EngineTranscribeRequest> = {}): EngineTranscribeRequest {
  return {
    spec: metal,
    modelDirectory: "/models/metal",
    samples: new Float32Array(16_000 * 3),
    language: null,
    task: "transcribe",
    trimSilence: false,
    vadModelPath: "/res/silero_vad.onnx",
    ...extra,
  };
}

test("loading pays the GPU warm-up once and later dictations reuse the session", async () => {
  const fake = fakeTranscribeCpp({ language: "en" });
  const engine = createTranscribeCppEngine({
    load: async () => fake.module,
    detectRegions: () => null,
    exists: () => true,
  });

  await engine.load(metal, "/models/metal");
  assert.deepEqual(fake.loads, [
    { file: "/models/metal/parakeet-tdt-0.6b-v3-Q8_0.gguf", backend: "auto" },
  ]);
  assert.deepEqual(fake.runs, [16_000], "one second of silence compiles the GPU pipelines");
  assert.equal(engine.loadedModelId(), metal.id);

  const first = await engine.transcribe(request());
  const second = await engine.transcribe(request({ samples: new Float32Array(16_000 * 2) }));
  assert.equal(fake.loads.length, 1);
  assert.equal(fake.initialized(), 1);
  assert.deepEqual(fake.runs, [16_000, 48_000, 32_000]);
  assert.equal(first.text, "part2");
  assert.equal(second.text, "part3");
  assert.equal(first.language, "en");
});

test("trimming silence drops the quiet lead-in and tail before decoding", async () => {
  const fake = fakeTranscribeCpp({ text: (run) => (run === 2 ? "hello world" : "") });
  const engine = createTranscribeCppEngine({
    load: async () => fake.module,
    detectRegions: () => [
      { start: 32_000, end: 56_000 },
      { start: 96_000, end: 120_000 },
    ],
    exists: () => true,
  });
  const result = await engine.transcribe(
    request({ samples: new Float32Array(16_000 * 10), trimSilence: true }),
  );
  assert.equal(result.text, "hello world");
  // Warm-up, then one decode spanning the speech (plus padding), not all ten seconds.
  assert.equal(fake.runs.length, 2);
  const decoded = fake.runs[1]!;
  assert.ok(decoded >= 120_000 - 32_000 && decoded < 16_000 * 7, String(decoded));
});

test("a missing GGUF file is model-missing and nothing is loaded", async () => {
  const fake = fakeTranscribeCpp();
  const engine = createTranscribeCppEngine({
    load: async () => fake.module,
    detectRegions: () => null,
    exists: () => false,
  });
  await assert.rejects(
    engine.transcribe(request()),
    (error: unknown) => error instanceof ModelMissingError,
  );
  assert.equal(fake.loads.length, 0);
});

test("a native library that will not load makes the engine unavailable, with the reason", async () => {
  const engine = createTranscribeCppEngine({
    load: async () => {
      throw new Error("dlopen(libtranscribe.dylib): image not found");
    },
    detectRegions: () => null,
    exists: () => true,
  });
  await assert.rejects(engine.load(metal, "/models/metal"), (error: unknown) => {
    assert.ok(error instanceof EngineUnavailableError);
    assert.match(error.message, /image not found/);
    return true;
  });
  const status = await engine.status();
  assert.equal(status.ready, false);
  assert.match(status.error ?? "", /transcribe\.cpp voice engine failed to load/);
});

test("switching GGUF models or releasing frees the GPU session and model", async () => {
  const fake = fakeTranscribeCpp();
  const engine = createTranscribeCppEngine({
    load: async () => fake.module,
    detectRegions: () => null,
    exists: () => true,
  });
  await engine.load(metal, "/models/metal");
  await engine.load(otherGguf, "/models/other");
  assert.deepEqual(fake.disposed, [
    "session:/models/metal/parakeet-tdt-0.6b-v3-Q8_0.gguf",
    "model:/models/metal/parakeet-tdt-0.6b-v3-Q8_0.gguf",
  ]);
  engine.release();
  assert.equal(engine.loadedModelId(), null);
  assert.equal(fake.disposed.length, 4);
});

test("empty audio returns no text without loading the model", async () => {
  const fake = fakeTranscribeCpp();
  const engine = createTranscribeCppEngine({
    load: async () => fake.module,
    detectRegions: () => null,
    exists: () => true,
  });
  assert.deepEqual(await engine.transcribe(request({ samples: new Float32Array(0) })), {
    text: "",
    language: null,
    decodeMs: 0,
  });
  assert.equal(fake.loads.length, 0);
});

test("a packaged app loads the native library from app.asar.unpacked on Apple silicon and Linux", () => {
  const packaged =
    "/Applications/Aiden Agent.app/Contents/Resources/app.asar/node_modules/@transcribe-cpp/darwin-arm64-metal/package.json";
  assert.equal(
    unpackedTranscribeLibrary(() => packaged, "darwin", "arm64", "/"),
    "/Applications/Aiden Agent.app/Contents/Resources/app.asar.unpacked/node_modules/@transcribe-cpp/darwin-arm64-metal/libtranscribe.dylib",
  );
  for (const arch of ["x64", "arm64"]) {
    const linux = `/opt/Aiden Agent/resources/app.asar/node_modules/@transcribe-cpp/linux-${arch}-cpu-vulkan/package.json`;
    assert.equal(
      unpackedTranscribeLibrary(() => linux, "linux", arch, "/"),
      `/opt/Aiden Agent/resources/app.asar.unpacked/node_modules/@transcribe-cpp/linux-${arch}-cpu-vulkan/libtranscribe.so`,
    );
    assert.equal(
      transcribeCppPackage("linux", arch)?.name,
      `@transcribe-cpp/linux-${arch}-cpu-vulkan`,
    );
  }
  // A development checkout resolves real files, so the binding finds them itself.
  assert.equal(
    unpackedTranscribeLibrary(
      () => "/src/aiden/node_modules/@transcribe-cpp/darwin-arm64-metal/package.json",
      "darwin",
      "arm64",
      "/",
    ),
    null,
  );
  // No transcribe.cpp build ships for an Intel Mac or 32-bit Linux.
  assert.equal(
    unpackedTranscribeLibrary(() => packaged, "darwin", "x64", "/"),
    null,
  );
  assert.equal(
    unpackedTranscribeLibrary(() => packaged, "linux", "ia32", "/"),
    null,
  );
  assert.equal(
    unpackedTranscribeLibrary(
      () => {
        throw new Error("Cannot find module");
      },
      "darwin",
      "arm64",
      "/",
    ),
    null,
  );
});

const unified = speechModel("parakeet-unified-en-0.6b")!;
const nemotron = speechModel("nemotron-3.5-asr-streaming-0.6b")!;

function engineWith(fake: ReturnType<typeof fakeTranscribeCpp>, warnings: string[] = []) {
  return createTranscribeCppEngine({
    load: async () => fake.module,
    detectRegions: () => null,
    exists: () => true,
    warn: (message) => warnings.push(message),
  });
}

class BackendError extends Error {
  override name = "BackendError";
}

test("a model that fails to load on the GPU reloads on the CPU, and the engine stays there", async () => {
  const fake = fakeTranscribeCpp({
    failLoad: (backend) => (backend === "auto" ? new BackendError("Metal device lost") : null),
  });
  const warnings: string[] = [];
  const engine = engineWith(fake, warnings);

  await engine.load(metal, "/models/metal");
  assert.deepEqual(
    fake.loads.map((load) => load.backend),
    ["auto", "cpu"],
  );
  assert.equal(engine.backend(), "cpu");
  assert.match(
    warnings.join("\n"),
    /loading the model failed on the GPU; reloading on the CPU: BackendError: Metal device lost/,
  );

  // Another model later loads straight on the CPU.
  await engine.load(otherGguf, "/models/other");
  assert.deepEqual(
    fake.loads.map((load) => load.backend),
    ["auto", "cpu", "cpu"],
  );
});

test("a decode that fails on the GPU is retried once on the CPU, without the transcript in the log", async () => {
  const fake = fakeTranscribeCpp({
    text: () => "secret words",
    failRun: (backend, run) =>
      backend === "auto" && run > 1 ? new Error("ggml_metal: command buffer failed") : null,
  });
  const warnings: string[] = [];
  const engine = engineWith(fake, warnings);
  await engine.load(metal, "/models/metal");

  const result = await engine.transcribe(request());
  assert.equal(result.text, "secret words");
  assert.deepEqual(
    fake.loads.map((load) => load.backend),
    ["auto", "cpu"],
  );
  assert.equal(engine.backend(), "cpu");
  assert.ok(
    fake.disposed.includes("model:/models/metal/parakeet-tdt-0.6b-v3-Q8_0.gguf"),
    "the GPU model is freed first",
  );
  assert.equal(warnings.length, 1);
  assert.doesNotMatch(warnings[0]!, /secret/);
});

test("a CPU decode that fails is not retried, and neither is a cancelled one", async () => {
  const onCpu = fakeTranscribeCpp({
    autoBackend: "cpu",
    failRun: (_backend, run) => (run > 1 ? new Error("out of memory") : null),
  });
  const cpuEngine = engineWith(onCpu);
  await assert.rejects(cpuEngine.transcribe(request()), /out of memory/);
  assert.equal(
    onCpu.loads.length,
    1,
    "auto already ran on the CPU, so there is nothing to fall back to",
  );

  const aborted = Object.assign(new Error("aborted"), { name: "Aborted" });
  const cancelled = fakeTranscribeCpp({ failRun: (_backend, run) => (run > 1 ? aborted : null) });
  const cancelledEngine = engineWith(cancelled);
  await assert.rejects(cancelledEngine.transcribe(request()), /aborted/);
  assert.equal(cancelled.loads.length, 1);
  assert.equal(cancelledEngine.backend(), "auto");
});

test("a streaming model streams: each feed returns committed and tentative words, and finalize the whole text", async () => {
  const fake = fakeTranscribeCpp();
  const engine = engineWith(fake);
  await engine.streamStart({
    streamId: "s1",
    spec: unified,
    modelDirectory: "/models/unified",
    language: "en",
  });
  assert.deepEqual(await engine.streamFeed("s1", new Float32Array(1_600)), {
    committed: "",
    tentative: "w1",
  });
  assert.deepEqual(await engine.streamFeed("s1", new Float32Array(3_200)), {
    committed: "w1",
    tentative: "w2",
  });
  const final = await engine.streamFinalize("s1");
  assert.equal(final.text, "w1 w2");
  assert.deepEqual(fake.streams[0]!.fed, [1_600, 3_200]);
  // English-only Parakeet Unified takes no language hint.
  assert.deepEqual(fake.streams[0]!.options, {});
  assert.equal(fake.streams[0]!.reset, true, "a finished stream returns the session to idle");
  await assert.rejects(
    engine.streamFeed("s1", new Float32Array(1)),
    (error: unknown) => (error as Error).name === "StreamLostError",
  );
});

test("Nemotron is told the locale for the chosen language, and nothing when it should detect", async () => {
  const fake = fakeTranscribeCpp({ language: "de-DE" });
  const engine = engineWith(fake);
  await engine.streamStart({
    streamId: "s1",
    spec: nemotron,
    modelDirectory: "/models/nemotron",
    language: "pt",
  });
  assert.deepEqual(fake.streams[0]!.options, { language: "pt-BR" });
  await engine.streamStart({
    streamId: "s2",
    spec: nemotron,
    modelDirectory: "/models/nemotron",
    language: null,
  });
  assert.deepEqual(fake.streams[1]!.options, {});
  assert.equal(fake.streams[0]!.reset, true, "a new stream replaces the old one");
  const result = await engine.transcribe(
    request({ spec: nemotron, modelDirectory: "/models/nemotron", language: "no" }),
  );
  assert.equal((fake.runOptions.slice(-1)[0] as { language?: string }).language, "nb-NO");
  assert.equal(result.language, "de", "a detected locale is reported as its base language");
});

test("bias words go to models with vocabulary support, else as a context prompt, else nowhere", async () => {
  const words = ["Aiden", "transcribe.cpp"];
  const vocabulary = fakeTranscribeCpp({ features: ["vocabulary", "context_prompt"] });
  await engineWith(vocabulary).transcribe(request({ vocabulary: words }));
  assert.deepEqual(
    (vocabulary.runOptions.slice(-1)[0] as { vocabulary?: string[] }).vocabulary,
    words,
  );

  const prompt = fakeTranscribeCpp({ features: ["context_prompt"] });
  await engineWith(prompt).streamStart({
    streamId: "s",
    spec: unified,
    modelDirectory: "/m",
    language: null,
    vocabulary: words,
  });
  assert.deepEqual(prompt.streams[0]!.options, { prompt: "Aiden, transcribe.cpp" });

  const neither = fakeTranscribeCpp();
  await engineWith(neither).transcribe(request({ vocabulary: words }));
  assert.deepEqual(neither.runOptions.slice(-1)[0], { timestamps: "none" });
});

test("a stream that fails on the GPU ends, and the engine moves to the CPU for the batch decode that follows", async () => {
  const fake = fakeTranscribeCpp({
    failFeed: (backend) => (backend === "auto" ? new BackendError("vk::DeviceLostError") : null),
  });
  const warnings: string[] = [];
  const engine = engineWith(fake, warnings);
  await engine.streamStart({
    streamId: "s1",
    spec: unified,
    modelDirectory: "/models/unified",
    language: null,
  });
  await assert.rejects(engine.streamFeed("s1", new Float32Array(1_600)), /DeviceLost/);
  await assert.rejects(
    engine.streamFinalize("s1"),
    (error: unknown) => (error as Error).name === "StreamLostError",
  );
  assert.equal(engine.backend(), "cpu");

  const batch = await engine.transcribe(
    request({ spec: unified, modelDirectory: "/models/unified" }),
  );
  assert.ok(batch.text.length > 0);
  assert.deepEqual(
    fake.loads.map((load) => load.backend),
    ["auto", "cpu"],
  );
  assert.equal(warnings.length, 1);
});

test("a whole-clip decode ends a stream in progress, since the model runs one decode at a time", async () => {
  const fake = fakeTranscribeCpp();
  const engine = engineWith(fake);
  await engine.streamStart({
    streamId: "s1",
    spec: unified,
    modelDirectory: "/models/unified",
    language: null,
  });
  await engine.transcribe(request({ spec: unified, modelDirectory: "/models/unified" }));
  assert.equal(fake.streams[0]!.reset, true);
  await assert.rejects(
    engine.streamFeed("s1", new Float32Array(1_600)),
    (error: unknown) => (error as Error).name === "StreamLostError",
  );
});
