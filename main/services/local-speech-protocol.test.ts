import assert from "node:assert/strict";
import test from "node:test";
import { SPEECH_MODELS, speechModel } from "./local-speech-catalog.js";
import {
  isLocalSpeechParentMessage,
  isLocalSpeechWorkerMessage,
  LOCAL_SPEECH_PROTOCOL_VERSION,
  MAX_PCM_SAMPLES,
  MAX_STREAM_FEED_SAMPLES,
} from "./local-speech-protocol.js";

const spec = speechModel("parakeet-v3")!;

function transcribe(overrides: Record<string, unknown> = {}): Record<string, unknown> {
  return {
    version: LOCAL_SPEECH_PROTOCOL_VERSION,
    kind: "transcribe",
    requestId: "r1",
    modelId: spec.id,
    modelDirectory: "/tmp/model",
    spec,
    audio: { kind: "pcm16", pcm: new Int16Array(10) },
    language: null,
    translate: false,
    trimSilence: true,
    vadModelPath: "/tmp/silero_vad.onnx",
    ...overrides,
  };
}

test("a v2 transcribe request carrying PCM16 validates", () => {
  assert.equal(isLocalSpeechParentMessage(transcribe()), true);
});

test("PCM longer than the sample cap is rejected", () => {
  assert.equal(
    isLocalSpeechParentMessage(
      transcribe({ audio: { kind: "pcm16", pcm: new Int16Array(MAX_PCM_SAMPLES + 1) } }),
    ),
    false,
  );
  assert.equal(
    isLocalSpeechParentMessage(
      transcribe({ audio: { kind: "pcm16", pcm: new Int16Array(MAX_PCM_SAMPLES) } }),
    ),
    true,
  );
});

test("PCM that is not a typed array is rejected", () => {
  assert.equal(
    isLocalSpeechParentMessage(transcribe({ audio: { kind: "pcm16", pcm: [1, 2, 3] } })),
    false,
  );
  assert.equal(
    isLocalSpeechParentMessage(transcribe({ audio: { kind: "pcm16", pcm: "AAA=" } })),
    false,
  );
});

test("PCM delivered as another typed-array view or Buffer is normalized to Int16Array", () => {
  const source = new Int16Array([1, -2, 3, 32767]);
  const asBuffer = Buffer.from(source.buffer, source.byteOffset, source.byteLength);
  const message = transcribe({ audio: { kind: "pcm16", pcm: asBuffer } });
  assert.equal(isLocalSpeechParentMessage(message), true);
  const pcm = (message.audio as { pcm: unknown }).pcm;
  assert.ok(pcm instanceof Int16Array);
  assert.deepEqual(Array.from(pcm), [1, -2, 3, 32767]);

  const odd = transcribe({ audio: { kind: "pcm16", pcm: new Uint8Array(3) } });
  assert.equal(isLocalSpeechParentMessage(odd), false);
});

test("ogg-opus audio needs non-empty bytes", () => {
  assert.equal(
    isLocalSpeechParentMessage(
      transcribe({ audio: { kind: "ogg-opus", bytes: new Uint8Array(8) } }),
    ),
    true,
  );
  assert.equal(
    isLocalSpeechParentMessage(
      transcribe({ audio: { kind: "ogg-opus", bytes: new Uint8Array(0) } }),
    ),
    false,
  );
  assert.equal(
    isLocalSpeechParentMessage(transcribe({ audio: { kind: "ogg-opus", bytes: "T2dnUw==" } })),
    false,
  );
});

test("language must be a short lowercase code or null", () => {
  assert.equal(isLocalSpeechParentMessage(transcribe({ language: "Deutsch" })), false);
  assert.equal(isLocalSpeechParentMessage(transcribe({ language: "de" })), true);
  assert.equal(isLocalSpeechParentMessage(transcribe({ language: null })), true);
  assert.equal(isLocalSpeechParentMessage(transcribe({ language: undefined })), false);
});

test("translate and trimSilence must be booleans", () => {
  assert.equal(isLocalSpeechParentMessage(transcribe({ translate: "yes" })), false);
  assert.equal(isLocalSpeechParentMessage(transcribe({ trimSilence: 1 })), false);
});

test("every catalog model, the Metal GGUF one included, is a valid request spec", () => {
  for (const model of SPEECH_MODELS) {
    assert.equal(
      isLocalSpeechParentMessage(transcribe({ modelId: model.id, spec: model })),
      true,
      model.id,
    );
  }
});

test("the spec must describe the requested model", () => {
  assert.equal(isLocalSpeechParentMessage(transcribe({ modelId: "whisper-turbo" })), false);
  assert.equal(
    isLocalSpeechParentMessage(transcribe({ spec: { ...spec, family: "kaldi" } })),
    false,
  );
  assert.equal(
    isLocalSpeechParentMessage(transcribe({ spec: { ...spec, files: { encoder: 3 } } })),
    false,
  );
  const load = {
    version: 2,
    kind: "load",
    requestId: "l1",
    modelId: spec.id,
    modelDirectory: "/tmp/model",
    spec,
  };
  assert.equal(isLocalSpeechParentMessage(load), true);
  assert.equal(isLocalSpeechParentMessage({ ...load, spec: { ...spec, id: "other" } }), false);
});

test("version 1 frames are rejected", () => {
  assert.equal(isLocalSpeechParentMessage({ version: 1, kind: "status", requestId: "s1" }), false);
  assert.equal(isLocalSpeechParentMessage(transcribe({ version: 1 })), false);
  assert.equal(
    isLocalSpeechWorkerMessage({ version: 1, kind: "result", requestId: "r1", text: "hi" }),
    false,
  );
  assert.equal(isLocalSpeechParentMessage({ version: 2, kind: "status", requestId: "s1" }), true);
  assert.equal(isLocalSpeechParentMessage({ version: 2, kind: "release", requestId: "x1" }), true);
});

test("a status frame may name the family whose engine to check, and only a known one", () => {
  assert.equal(
    isLocalSpeechParentMessage({
      version: 2,
      kind: "status",
      requestId: "s1",
      family: "parakeet-gguf",
    }),
    true,
  );
  assert.equal(
    isLocalSpeechParentMessage({ version: 2, kind: "status", requestId: "s1", family: "llama" }),
    false,
  );
});

test("worker results and failures are validated", () => {
  assert.equal(
    isLocalSpeechWorkerMessage({
      version: 2,
      kind: "result",
      requestId: "r1",
      text: "hello",
      language: "en",
      decodeMs: 12,
    }),
    true,
  );
  assert.equal(
    isLocalSpeechWorkerMessage({ version: 2, kind: "result", requestId: "r1", text: 12 }),
    false,
  );
  assert.equal(
    isLocalSpeechWorkerMessage({ version: 2, kind: "result", requestId: "r1", decodeMs: "fast" }),
    false,
  );
  assert.equal(
    isLocalSpeechWorkerMessage({
      version: 2,
      kind: "failure",
      requestId: "r1",
      message: "nope",
      code: "model-missing",
    }),
    true,
  );
  assert.equal(
    isLocalSpeechWorkerMessage({ version: 2, kind: "failure", requestId: "r1", message: "nope" }),
    true,
  );
  assert.equal(
    isLocalSpeechWorkerMessage({
      version: 2,
      kind: "failure",
      requestId: "r1",
      message: "bad frame",
      code: "invalid-request",
    }),
    true,
  );
  assert.equal(
    isLocalSpeechWorkerMessage({
      version: 2,
      kind: "failure",
      requestId: "r1",
      message: "nope",
      code: "exploded",
    }),
    false,
  );
});

const unified = speechModel("parakeet-unified-en-0.6b")!;
const frame = (fields: Record<string, unknown>) => ({
  version: LOCAL_SPEECH_PROTOCOL_VERSION,
  requestId: "r1",
  ...fields,
});

test("stream frames name a safe stream id, and feeds carry bounded PCM16", () => {
  const start = frame({
    kind: "streamStart",
    streamId: "4f1c-9",
    modelId: unified.id,
    modelDirectory: "/m",
    spec: unified,
    language: null,
  });
  assert.equal(isLocalSpeechParentMessage(start), true);
  assert.equal(isLocalSpeechParentMessage({ ...start, streamId: "../x" }), false);
  assert.equal(
    isLocalSpeechParentMessage({ ...start, language: "en-US" }),
    false,
    "the worker maps base codes to locales itself",
  );

  assert.equal(
    isLocalSpeechParentMessage(
      frame({ kind: "streamFeed", streamId: "s1", pcm: new Int16Array(1_600) }),
    ),
    true,
  );
  assert.equal(
    isLocalSpeechParentMessage(
      frame({ kind: "streamFeed", streamId: "s1", pcm: new Int16Array(0) }),
    ),
    false,
  );
  assert.equal(
    isLocalSpeechParentMessage(
      frame({
        kind: "streamFeed",
        streamId: "s1",
        pcm: new Int16Array(MAX_STREAM_FEED_SAMPLES + 1),
      }),
    ),
    false,
  );
  const buffered = frame({
    kind: "streamFeed",
    streamId: "s1",
    pcm: Buffer.from(new Int16Array([7, -7]).buffer),
  });
  assert.equal(isLocalSpeechParentMessage(buffered), true);
  assert.ok((buffered as { pcm?: unknown }).pcm instanceof Int16Array);

  assert.equal(isLocalSpeechParentMessage(frame({ kind: "streamFinalize", streamId: "s1" })), true);
  assert.equal(isLocalSpeechParentMessage(frame({ kind: "streamCancel" })), false);
});

test("bias words are optional, bounded in count and length", () => {
  assert.equal(
    isLocalSpeechParentMessage(transcribe({ vocabulary: ["Aiden", "Kubernetes"] })),
    true,
  );
  assert.equal(isLocalSpeechParentMessage(transcribe({ vocabulary: [""] })), false);
  assert.equal(isLocalSpeechParentMessage(transcribe({ vocabulary: ["x".repeat(49)] })), false);
  assert.equal(
    isLocalSpeechParentMessage(
      transcribe({ vocabulary: Array.from({ length: 101 }, (_, i) => `w${i}`) }),
    ),
    false,
  );
  assert.equal(isLocalSpeechParentMessage(transcribe({ vocabulary: "Aiden" })), false);
});

test("a stream feed's reply carries its committed and tentative text", () => {
  assert.equal(
    isLocalSpeechWorkerMessage(frame({ kind: "result", committed: "hello", tentative: "wor" })),
    true,
  );
  assert.equal(isLocalSpeechWorkerMessage(frame({ kind: "result", committed: 1 })), false);
});
