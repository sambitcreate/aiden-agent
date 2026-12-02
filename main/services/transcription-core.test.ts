import assert from "node:assert/strict";
import test from "node:test";
import { GEMINI_TRANSCRIPTION_MODEL } from "../../renderer/shared/voice-models.js";
import {
  buildGeminiTranscriptionRequest,
  buildOpenAITranscriptionForm,
  GEMINI_INTERACTIONS_ENDPOINT,
  parseGeminiTranscriptionResponse,
  startTranscriptionDeadline,
  transcriptionTimeoutMs,
} from "./transcription-core.js";

test("Gemini 3.5 transcription uses a non-stored verbatim Interactions request", () => {
  assert.equal(
    GEMINI_INTERACTIONS_ENDPOINT,
    "https://generativelanguage.googleapis.com/v1beta/interactions",
  );
  assert.deepEqual(
    buildGeminiTranscriptionRequest({
      audioBase64: "UklGRg==",
      mimeType: "audio/wav",
    }),
    {
      model: GEMINI_TRANSCRIPTION_MODEL,
      input: [
        {
          type: "audio",
          data: "UklGRg==",
          mime_type: "audio/wav",
        },
      ],
      generation_config: {
        transcription_config: {
          mode: { type: "verbatim" },
        },
      },
      store: false,
    },
  );
});

test("Gemini Interactions responses return only model transcript text and usage", () => {
  const usage = {
    total_input_tokens: 12,
    total_output_tokens: 4,
    total_tokens: 16,
  };
  assert.deepEqual(
    parseGeminiTranscriptionResponse({
      steps: [
        { type: "user_input", content: [{ type: "text", text: "private input" }] },
        {
          type: "model_output",
          content: [
            { type: "text", text: "Hello from" },
            { type: "audio", data: "ignored" },
            { type: "text", text: "Gemini." },
          ],
        },
      ],
      usage,
    }),
    { text: "Hello from Gemini.", usage },
  );
  assert.deepEqual(parseGeminiTranscriptionResponse(null), {
    text: "",
    usage: undefined,
  });
});

test("a transcription without a caller signal is still aborted at its deadline and reported as a timeout", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const deadline = startTranscriptionDeadline(64 * 1024);
  t.mock.timers.tick(transcriptionTimeoutMs(64 * 1024) - 1);
  assert.equal(deadline.signal.aborted, false);
  t.mock.timers.tick(1);
  assert.equal(deadline.signal.aborted, true);
  const failure = deadline.failure(deadline.signal.reason) as Error;
  assert.equal(failure.name, "TimeoutError");
  assert.match(failure.message, /timed out after \d+ s/u);
  deadline.dispose();
});

test("caller cancellation passes through unchanged and a disposed deadline never fires", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const caller = new AbortController();
  const cancelled = startTranscriptionDeadline(0, caller.signal);
  const reason = new Error("user stopped dictation");
  caller.abort(reason);
  assert.equal(cancelled.signal.reason, reason);
  assert.equal(cancelled.failure(reason), reason, "a user cancel is not a timeout");
  cancelled.dispose();

  const finished = startTranscriptionDeadline(0);
  finished.dispose();
  t.mock.timers.tick(10 * 60_000);
  assert.equal(finished.signal.aborted, false);
});

test("transcription deadlines grow with audio size up to a cap", () => {
  const short = transcriptionTimeoutMs(100 * 1024);
  const long = transcriptionTimeoutMs(10 * 1024 * 1024);
  assert.ok(short >= 120_000 && short < long);
  assert.equal(transcriptionTimeoutMs(1024 * 1024 * 1024), 5 * 60_000);
  assert.equal(transcriptionTimeoutMs(Number.NaN), transcriptionTimeoutMs(0));
});

test("Gemini batch requests carry a language hint only when one is chosen", () => {
  const hinted = buildGeminiTranscriptionRequest({
    audioBase64: "AA==",
    mimeType: "audio/wav",
    language: "de",
  });
  assert.deepEqual(hinted.generation_config.transcription_config, {
    mode: { type: "verbatim" },
    language_codes: ["de"],
  });
  const automatic = buildGeminiTranscriptionRequest({ audioBase64: "AA==", mimeType: "audio/wav" });
  assert.equal("language_codes" in automatic.generation_config.transcription_config, false);
});

test("OpenAI transcription forms send the language field only when one is chosen", async () => {
  const hinted = buildOpenAITranscriptionForm({
    bytes: new Uint8Array([1, 2, 3]),
    mimeType: "audio/ogg",
    model: "gpt-4o-transcribe",
    language: "fr",
  });
  assert.equal(hinted.get("model"), "gpt-4o-transcribe");
  assert.equal(hinted.get("language"), "fr");
  const file = hinted.get("file") as File;
  assert.equal(file.type, "audio/ogg");
  assert.deepEqual([...new Uint8Array(await file.arrayBuffer())], [1, 2, 3]);

  const automatic = buildOpenAITranscriptionForm({
    bytes: new Uint8Array([1]),
    mimeType: "",
    model: "whisper-1",
  });
  assert.equal(automatic.has("language"), false);
  assert.equal((automatic.get("file") as File).type, "audio/webm");
});

test("cloud requests carry the dictation vocabulary only when there is one", () => {
  const gemini = buildGeminiTranscriptionRequest({
    audioBase64: "AA==",
    mimeType: "audio/wav",
    vocabulary: ["Aiden", "Kubernetes"],
  });
  assert.deepEqual(gemini.generation_config.transcription_config.custom_vocabulary, [
    "Aiden",
    "Kubernetes",
  ]);
  const plain = buildGeminiTranscriptionRequest({
    audioBase64: "AA==",
    mimeType: "audio/wav",
    vocabulary: [],
  });
  assert.equal("custom_vocabulary" in plain.generation_config.transcription_config, false);

  const openai = buildOpenAITranscriptionForm({
    bytes: new Uint8Array([1]),
    mimeType: "audio/wav",
    model: "whisper-1",
    prompt: "Vocabulary: Aiden, Kubernetes.",
  });
  assert.equal(openai.get("prompt"), "Vocabulary: Aiden, Kubernetes.");
  const unprompted = buildOpenAITranscriptionForm({
    bytes: new Uint8Array([1]),
    mimeType: "audio/wav",
    model: "whisper-1",
    prompt: null,
  });
  assert.equal(unprompted.has("prompt"), false);
});

test("OpenAI uploads are named after their format, since the API infers it from the name", () => {
  const name = (mimeType: string) =>
    (
      buildOpenAITranscriptionForm({
        bytes: new Uint8Array([1]),
        mimeType,
        model: "whisper-1",
      }).get("file") as File
    ).name;
  assert.equal(name("audio/wav"), "audio.wav");
  assert.equal(name("audio/ogg; codecs=opus"), "audio.ogg");
  assert.equal(name("audio/webm;codecs=opus"), "audio.webm");
  assert.equal(name("audio/mp4"), "audio.m4a");
  assert.equal(name(""), "audio.webm");
});
