import assert from "node:assert/strict";
import test from "node:test";
import { captureAnalyticsEvents } from "./analytics/test-support.js";
import {
  AIDEN_REMOTE_MAX_PCM16_BASE64_LENGTH,
  AIDEN_REMOTE_MAX_PCM16_BYTES,
  AIDEN_REMOTE_MAX_SPEECH_SECONDS,
  AIDEN_REMOTE_MAX_SPEECH_REQUEST_BYTES,
  AIDEN_REMOTE_SPEECH_SAMPLE_RATE,
  decodeAidenRemotePcm16ToInt16,
} from "./aiden-remote-speech-codec.js";
import { AidenRemoteSpeechLane } from "./aiden-remote-speech-lane.js";
import { completeAidenRemoteSpeechTranscription } from "./aiden-remote-speech-transcription.js";
import { AidenRemoteSpeechServiceCore } from "./aiden-remote-speech-core.js";

test("speech service DI preserves selection, wire bounds and serialized model lifecycle", async () => {
  let installed = false,
    selected = "",
    calls = 0,
    released = false;
  const service = new AidenRemoteSpeechServiceCore({
    configStore: {
      getSettings: async () => ({ localVoiceModel: selected }),
      setSettings: async (patch) => {
        selected = patch.localVoiceModel ?? "";
      },
    },
    listModels: () => [
      {
        id: "parakeet-v3",
        name: "Parakeet",
        description: "",
        sizeLabel: "",
        quant: "int8",
        languagesLabel: "",
        accuracy: 1,
        speed: 1,
        recommended: true,
        installed,
        languages: ["en"],
        capabilities: {
          autoDetect: true,
          languageHint: false,
          translateToEnglish: false,
          maxWindowSeconds: null,
        },
        license: { name: "CC-BY-4.0", url: "https://creativecommons.org/licenses/by/4.0/" },
      },
    ],
    localModelDownloadStates: () => [],
    downloadModel: async () => {
      installed = true;
    },
    cancelDownload: () => false,
    deleteModel: async () => {
      assert.equal(released, true);
      installed = false;
    },
    releaseRecognizer: async () => {
      released = true;
    },
    engineStatus: async () => ({ ready: true, error: null }),
    transcribePcm16Base64: async () => {
      calls++;
      return "Hello";
    },
    recordUsage: async () => {},
  });
  await assert.rejects(service.select({ modelId: "parakeet-v3" }), /Download/);
  await service.startDownload("parakeet-v3");
  const status = await service.select({ modelId: "parakeet-v3" });
  assert.deepEqual(status.input, {
    encoding: "pcm_s16le",
    sampleRate: 16000,
    channels: 1,
    maximumSeconds: 60,
    partialResults: false,
  });
  const request = {
    encoding: "pcm_s16le",
    sampleRate: 16000,
    channels: 1,
    modelId: "parakeet-v3",
    pcmBase64: "AAA=",
  };
  await assert.rejects(service.transcribe({ ...request, sampleRate: 8000 }), /16 kHz/);
  await assert.rejects(service.transcribe({ ...request, pcmBase64: "invalid" }), /base64/);
  assert.equal(calls, 0);
  assert.deepEqual(await service.transcribe(request), { text: "Hello", modelId: "parakeet-v3" });
  assert.equal(calls, 1);
  await service.deleteModel("parakeet-v3");
  assert.equal(selected, "");
  await assert.rejects(service.transcribe(request), /not installed/);
});

test("remote speech PCM codec validates base64 and converts signed little-endian samples", () => {
  const bytes = Buffer.alloc(6);
  bytes.writeInt16LE(-32_768, 0);
  bytes.writeInt16LE(0, 2);
  bytes.writeInt16LE(32_767, 4);
  const samples = decodeAidenRemotePcm16ToInt16(bytes.toString("base64"));
  assert.ok(samples instanceof Int16Array);
  assert.deepEqual(Array.from(samples), [-32_768, 0, 32_767]);
  assert.throws(() => decodeAidenRemotePcm16ToInt16("not base64"), /valid base64/u);
  assert.throws(
    () => decodeAidenRemotePcm16ToInt16(Buffer.from([1]).toString("base64")),
    /16-bit mono/u,
  );
});

test("remote speech accepts the advertised 60-second PCM limit and rejects the next sample", () => {
  const maximumPcm = Buffer.alloc(AIDEN_REMOTE_MAX_PCM16_BYTES);
  const maximumBase64 = maximumPcm.toString("base64");
  assert.equal(
    AIDEN_REMOTE_MAX_PCM16_BYTES,
    AIDEN_REMOTE_SPEECH_SAMPLE_RATE * 2 * AIDEN_REMOTE_MAX_SPEECH_SECONDS,
  );
  assert.equal(maximumBase64.length, AIDEN_REMOTE_MAX_PCM16_BASE64_LENGTH);
  assert.equal(
    decodeAidenRemotePcm16ToInt16(maximumBase64).length,
    AIDEN_REMOTE_MAX_PCM16_BYTES / 2,
  );
  assert.throws(
    () =>
      decodeAidenRemotePcm16ToInt16(
        Buffer.alloc(AIDEN_REMOTE_MAX_PCM16_BYTES + 2).toString("base64"),
      ),
    (error: unknown) =>
      typeof error === "object" &&
      error !== null &&
      "code" in error &&
      error.code === "payload_too_large",
  );

  const maximumRequest = JSON.stringify({
    encoding: "pcm_s16le",
    sampleRate: AIDEN_REMOTE_SPEECH_SAMPLE_RATE,
    channels: 1,
    pcmBase64: maximumBase64,
    modelId: "parakeet-v3",
  });
  assert.ok(Buffer.byteLength(maximumRequest, "utf8") <= AIDEN_REMOTE_MAX_SPEECH_REQUEST_BYTES);
});

test("remote speech lane serializes work, bounds admission, and recovers after failure", async () => {
  const lane = new AidenRemoteSpeechLane(2);
  let releaseFirst!: () => void;
  const firstGate = new Promise<void>((resolve) => {
    releaseFirst = resolve;
  });
  const order: string[] = [];
  const first = lane.run(async () => {
    order.push("first:start");
    await firstGate;
    order.push("first:fail");
    throw new Error("expected failure");
  });
  const second = lane.run(async () => {
    order.push("second:start");
    return "second result";
  });
  await assert.rejects(
    lane.run(() => "must not start"),
    (error: unknown) =>
      typeof error === "object" &&
      error !== null &&
      "code" in error &&
      error.code === "rate_limited",
  );
  assert.deepEqual(order, ["first:start"]);
  releaseFirst();
  await assert.rejects(first, /expected failure/u);
  assert.equal(await second, "second result");
  assert.deepEqual(order, ["first:start", "first:fail", "second:start"]);
  assert.equal(await lane.run(() => "recovered"), "recovered");
});

test("a successful Mac transcript survives local usage-store failure", async () => {
  let usageWrites = 0;
  const transcript = await completeAidenRemoteSpeechTranscription(
    new Float32Array([0]),
    "parakeet-v3",
    {
      transcribe: async () => "Keep this transcript",
      recordUsage: async () => {
        usageWrites += 1;
        throw new Error("usage store unavailable");
      },
    },
  );

  assert.deepEqual(transcript, { text: "Keep this transcript", modelId: "parakeet-v3" });
  assert.equal(usageWrites, 1);
});

test("a failed asynchronous Mac transcript preserves its original error when usage fails", async () => {
  const inferenceError = new Error("recognizer failed");
  let usageWrites = 0;
  await assert.rejects(
    completeAidenRemoteSpeechTranscription("bounded-pcm", "parakeet-v3", {
      transcribe: async () => {
        throw inferenceError;
      },
      recordUsage: async () => {
        usageWrites += 1;
        throw new Error("usage store unavailable");
      },
    }),
    (error: unknown) => error === inferenceError,
  );
  assert.equal(usageWrites, 1);
});

test("remote speech status lists the pinned catalog with capabilities and passes a verify phase through", async (t) => {
  const { mkdtempSync, rmSync } = await import("node:fs");
  const { tmpdir } = await import("node:os");
  const path = await import("node:path");
  const { createSpeechModelManager } = await import("./local-speech-downloads.js");
  const root = mkdtempSync(path.join(tmpdir(), "aiden-remote-speech-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  // The real catalog manager, so the projection is checked against what the
  // desktop actually lists; nothing is downloaded.
  const manager = createSpeechModelManager({
    root: () => root,
    fetchImpl: () => Promise.reject(new Error("no network in tests")),
  });
  const service = new AidenRemoteSpeechServiceCore({
    configStore: {
      getSettings: async () => ({ localVoiceModel: "" }),
      setSettings: async () => {},
    },
    listModels: manager.listModels,
    localModelDownloadStates: () => [
      { id: "whisper-turbo", percentage: 100, phase: "verify", status: "downloading" },
    ],
    downloadModel: async () => {},
    cancelDownload: () => false,
    deleteModel: async () => {},
    releaseRecognizer: async () => {},
    engineStatus: async () => ({ ready: true, error: null }),
    transcribePcm16Base64: async () => "",
    recordUsage: async () => {},
  });

  const status = await service.status();
  assert.deepEqual(
    status.models.map((model) => model.id),
    [
      "parakeet-v3",
      "parakeet-v2",
      "canary-180m-flash",
      "whisper-turbo",
      "sense-voice",
      "moonshine-base-en",
    ],
  );
  for (const model of status.models) {
    assert.ok(model.languages.length > 0, `${model.id} languages`);
    assert.equal(
      typeof model.capabilities.translateToEnglish,
      "boolean",
      `${model.id} capabilities`,
    );
    assert.match(model.license.url, /^https:\/\//u, `${model.id} license`);
    assert.equal(model.installed, false);
  }
  assert.equal(status.models[0]!.sizeLabel, "487 MB");
  assert.deepEqual(status.models.find((model) => model.id === "canary-180m-flash")!.capabilities, {
    autoDetect: false,
    languageHint: true,
    translateToEnglish: true,
    maxWindowSeconds: null,
  });
  assert.deepEqual(status.models.find((model) => model.id === "whisper-turbo")!.download, {
    id: "whisper-turbo",
    percentage: 100,
    phase: "verify",
    status: "downloading",
  });
  assert.equal(status.models.find((model) => model.id === "parakeet-v3")!.download, undefined);

  // The normative contract must accept what the desktop actually serves, and
  // the shared fixture the native clients decode.
  const { readFile } = await import("node:fs/promises");
  const { default: Ajv2020 } = await import("ajv/dist/2020.js");
  const protocolDir = new URL("../../protocol/aiden-remote/v1/", import.meta.url);
  const spec = JSON.parse(await readFile(new URL("openapi.json", protocolDir), "utf8")) as {
    components: object;
  };
  const fixture = JSON.parse(
    await readFile(new URL("fixtures/contract.json", protocolDir), "utf8"),
  ) as { speechStatus: unknown };
  const validate = new Ajv2020({ strict: false }).compile({
    $ref: "#/components/schemas/SpeechStatus",
    components: spec.components,
  });
  assert.equal(validate(status), true, JSON.stringify(validate.errors));
  assert.equal(validate(fixture.speechStatus), true, JSON.stringify(validate.errors));

  // On Apple silicon the desktop also lists Parakeet on Metal and the two
  // streaming models, and recommends Parakeet on Metal instead.
  const { speechModelsForHost } = await import("./local-speech-catalog.js");
  const appleSilicon = createSpeechModelManager({
    root: () => root,
    catalog: speechModelsForHost({ platform: "darwin", arch: "arm64" }),
    fetchImpl: () => Promise.reject(new Error("no network in tests")),
  });
  const appleStatus = await new AidenRemoteSpeechServiceCore({
    configStore: {
      getSettings: async () => ({ localVoiceModel: "" }),
      setSettings: async () => {},
    },
    listModels: appleSilicon.listModels,
    localModelDownloadStates: () => [],
    downloadModel: async () => {},
    cancelDownload: () => false,
    deleteModel: async () => {},
    releaseRecognizer: async () => {},
    engineStatus: async () => ({ ready: true, error: null }),
    transcribePcm16Base64: async () => "",
    recordUsage: async () => {},
  }).status();
  assert.deepEqual(
    appleStatus.models.filter((model) => model.recommended).map((model) => [model.id, model.quant]),
    [["parakeet-v3-metal", "Q8_0"]],
  );
  assert.equal(appleStatus.models.length, status.models.length + 3);
  assert.equal(validate(appleStatus), true, JSON.stringify(validate.errors));
});

test("remote speech status reports the model Automatic actually uses", async () => {
  const model = (id: string, installed: boolean) => ({
    id,
    name: id,
    description: "",
    sizeLabel: "",
    quant: "int8",
    languagesLabel: "",
    accuracy: 1,
    speed: 1,
    recommended: false,
    installed,
    languages: ["en"],
    capabilities: {
      autoDetect: true,
      languageHint: false,
      translateToEnglish: false,
      maxWindowSeconds: null,
    },
    license: { name: "CC-BY-4.0", url: "https://creativecommons.org/licenses/by/4.0/" },
  });
  let selected = "";
  let models = [model("parakeet-v3", false), model("whisper-turbo", true)];
  const service = new AidenRemoteSpeechServiceCore({
    configStore: {
      getSettings: async () => ({ localVoiceModel: selected }),
      setSettings: async () => {},
    },
    listModels: () => models,
    localModelDownloadStates: () => [],
    downloadModel: async () => {},
    cancelDownload: () => false,
    deleteModel: async () => {},
    releaseRecognizer: async () => {},
    engineStatus: async () => ({ ready: true, error: null }),
    transcribePcm16Base64: async () => "",
    recordUsage: async () => {},
  });

  // No explicit choice: dictation falls back to the installed model.
  assert.equal((await service.status()).selectedModelId, "whisper-turbo");
  // A stale choice that is no longer installed is not what dictation uses.
  selected = "parakeet-v3";
  assert.equal((await service.status()).selectedModelId, "whisper-turbo");
  // An installed explicit choice wins.
  models = [model("parakeet-v3", true), model("whisper-turbo", true)];
  assert.equal((await service.status()).selectedModelId, "parakeet-v3");
  // Nothing installed: nothing selected.
  models = [model("parakeet-v3", false)];
  assert.equal((await service.status()).selectedModelId, null);
});

test("a phone transcription counts once as local dictation; a failed or silent one counts nothing", async (t) => {
  const sent = captureAnalyticsEvents(t);
  let failing = true;
  let spoken = "   ";
  const service = new AidenRemoteSpeechServiceCore({
    configStore: {
      getSettings: async () => ({ localVoiceModel: "parakeet-v3" }),
      setSettings: async () => {},
    },
    listModels: () => [
      {
        id: "parakeet-v3",
        name: "Parakeet",
        description: "",
        sizeLabel: "",
        quant: "int8",
        languagesLabel: "",
        accuracy: 1,
        speed: 1,
        recommended: true,
        installed: true,
        languages: ["en"],
        capabilities: {
          autoDetect: true,
          languageHint: false,
          translateToEnglish: false,
          maxWindowSeconds: null,
        },
        license: { name: "CC-BY-4.0", url: "https://creativecommons.org/licenses/by/4.0/" },
      },
    ],
    localModelDownloadStates: () => [],
    downloadModel: async () => {},
    cancelDownload: () => false,
    deleteModel: async () => {},
    releaseRecognizer: async () => {},
    engineStatus: async () => ({ ready: true, error: null }),
    transcribePcm16Base64: async () => {
      if (failing) throw new Error("recognizer failed");
      return spoken;
    },
    recordUsage: async () => {},
  });
  const request = {
    encoding: "pcm_s16le",
    sampleRate: 16000,
    channels: 1,
    modelId: "parakeet-v3",
    pcmBase64: "AAA=",
  };
  await assert.rejects(service.transcribe(request), /recognizer failed/u);
  assert.deepEqual(sent, []);
  failing = false;
  await service.transcribe(request);
  assert.deepEqual(sent, [], "silence is not a dictation");
  spoken = "Hello";
  await service.transcribe(request);
  assert.deepEqual(sent, [{ event: "voice_used", props: { mode: "dictation", engine: "local" } }]);
});
