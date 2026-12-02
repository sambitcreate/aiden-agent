import assert from "node:assert/strict";
import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import test from "node:test";
import {
  createDictationHistoryRetry,
  DictationHistoryStore,
  NEEDS_DECODED_AUDIO_MESSAGE,
  parseDictationCapture,
  pcm16FromDictationWav,
  type DictationHistoryRecord,
  type RetryVoice,
} from "./dictation-history-core.js";
import type { DictationHistoryPolicy } from "../../renderer/shared/dictation-history.js";
import type { DictationHistoryRetryDeps } from "./dictation-history-core.js";
import { encodeMonoInt16Wav } from "../../renderer/lib/wav-audio.js";

const DAY = 24 * 60 * 60 * 1000;
const WEBM = Uint8Array.from([0x1a, 0x45, 0xdf, 0xa3, 1, 2, 3, 4]);

function wav(samples: number[] = [1, -2, 3, -4]): Uint8Array {
  return encodeMonoInt16Wav(Int16Array.from(samples), 16_000);
}

async function tempDirectory(): Promise<string> {
  return fs.mkdtemp(path.join(os.tmpdir(), "dictation-history-"));
}

async function subject(
  options: {
    policy?: DictationHistoryPolicy;
    maxEntries?: number;
    maxAudioBytes?: number;
    directory?: string;
  } = {},
) {
  const root = options.directory ?? (await tempDirectory());
  const directory = path.join(root, "dictation-history");
  let now = 1_000 * DAY;
  let policy: DictationHistoryPolicy = options.policy ?? { retention: "7d", audio: "failed" };
  let changes = 0;
  const store = new DictationHistoryStore({
    directory,
    now: () => now,
    policy: () => policy,
    onChange: () => {
      changes += 1;
    },
    maxEntries: options.maxEntries,
    maxAudioBytes: options.maxAudioBytes,
  });
  return {
    store,
    root,
    directory,
    audioFiles: async () =>
      (await fs.readdir(path.join(directory, "audio")).catch(() => [])).sort(),
    advance: (ms: number) => {
      now += ms;
    },
    setPolicy: (next: DictationHistoryPolicy) => {
      policy = next;
    },
    changes: () => changes,
  };
}

function failed(id: string, audio: Uint8Array | undefined = wav()): DictationHistoryRecord {
  return {
    id,
    status: "failed",
    text: "",
    error: "Network down.",
    provider: "local",
    modelId: "parakeet-v3",
    durationSeconds: 2,
    ...(audio
      ? { audio: { bytes: audio, mimeType: audio === WEBM ? "audio/webm" : "audio/wav" } }
      : {}),
  };
}

function completed(id: string, text = "hello world", audio?: Uint8Array): DictationHistoryRecord {
  return {
    id,
    status: "completed",
    text,
    rawText: text.toLowerCase(),
    provider: "openai",
    modelId: "gpt-4o-transcribe",
    durationSeconds: 3,
    outcome: "pasted",
    ...(audio ? { audio: { bytes: audio, mimeType: "audio/wav" } } : {}),
  };
}

test("the default policy keeps a failure's recording and a success's text only", async () => {
  const { store, audioFiles, advance } = await subject();
  await store.record(failed("f1"));
  advance(1_000);
  await store.record(completed("c1", "Hello world", wav()));
  const items = await store.list();
  assert.deepEqual(
    items.map((item) => [item.id, item.status, item.audio?.mimeType ?? null]),
    [
      ["c1", "completed", null],
      ["f1", "failed", "audio/wav"],
    ],
  );
  assert.equal(items.find((item) => item.id === "c1")?.rawText, "hello world");
  assert.deepEqual(await audioFiles(), ["f1.wav"]);
  const audio = await store.readAudio("f1");
  assert.deepEqual(audio && Array.from(audio.bytes), Array.from(wav()));
});

test("entries are listed newest first", async () => {
  const { store, advance } = await subject();
  await store.record(completed("first"));
  advance(1_000);
  await store.record(completed("second"));
  advance(1_000);
  await store.record(failed("third"));
  assert.deepEqual(
    (await store.list()).map((item) => item.id),
    ["third", "second", "first"],
  );
});

test(
  "files are private: the folder is 0700 and the index and recordings 0600",
  { skip: process.platform === "win32" },
  async () => {
    const { store, directory } = await subject();
    await store.record(failed("f1"));
    assert.equal((await fs.stat(directory)).mode & 0o777, 0o700);
    assert.equal((await fs.stat(path.join(directory, "audio"))).mode & 0o777, 0o700);
    assert.equal((await fs.stat(path.join(directory, "index.json"))).mode & 0o777, 0o600);
    assert.equal((await fs.stat(path.join(directory, "audio", "f1.wav"))).mode & 0o777, 0o600);
  },
);

test("the index is replaced atomically and leaves no staging files behind", async () => {
  const { store, directory } = await subject();
  await store.record(failed("f1"));
  await store.record(completed("c1"));
  const names = await fs.readdir(directory);
  assert.deepEqual(
    names.filter((name) => name.endsWith(".tmp")),
    [],
  );
  const index = JSON.parse(await fs.readFile(path.join(directory, "index.json"), "utf8"));
  assert.equal(index.entries.length, 2);
});

test("unstarred entries expire after the retention window; starred ones never do", async () => {
  const { store, advance, audioFiles } = await subject({
    policy: { retention: "1d", audio: "failed" },
  });
  await store.record(failed("old"));
  await store.record(failed("kept"));
  await store.setStarred("kept", true);
  advance(DAY + 1);
  await store.record(completed("fresh"));
  assert.deepEqual((await store.list()).map((item) => item.id).sort(), ["fresh", "kept"]);
  assert.deepEqual(await audioFiles(), ["kept.wav"]);
});

test("a window that lapsed while Aiden was closed is applied when the store opens", async () => {
  const root = await tempDirectory();
  const first = await subject({ directory: root, policy: { retention: "7d", audio: "failed" } });
  await first.store.record(failed("stale"));
  const reopened = new DictationHistoryStore({
    directory: first.directory,
    now: () => 1_000 * DAY + 8 * DAY,
    policy: () => ({ retention: "7d", audio: "failed" }),
  });
  assert.deepEqual(await reopened.list(), []);
  assert.deepEqual(await fs.readdir(path.join(first.directory, "audio")), []);
});

test("shortening the window prunes at once when settings change", async () => {
  const { store, advance, setPolicy } = await subject({
    policy: { retention: "30d", audio: "failed" },
  });
  await store.record(completed("ten-days-old"));
  advance(10 * DAY);
  await store.record(completed("today"));
  setPolicy({ retention: "7d", audio: "failed" });
  await store.prune();
  assert.deepEqual(
    (await store.list()).map((item) => item.id),
    ["today"],
  );
});

test("turning History off deletes every entry and recording, starred included, and records nothing", async () => {
  const { store, directory, setPolicy } = await subject();
  await store.record(failed("f1"));
  await store.setStarred("f1", true);
  setPolicy({ retention: "off", audio: "failed" });
  await store.prune();
  await assert.rejects(fs.stat(directory), { code: "ENOENT" });
  assert.equal(await store.record(failed("f2")), false);
  assert.deepEqual(await store.list(), []);
  await assert.rejects(fs.stat(directory), { code: "ENOENT" });
});

test("audio set to None keeps no recordings at all, starred included", async () => {
  const { store, setPolicy, audioFiles } = await subject({
    policy: { retention: "7d", audio: "all" },
  });
  await store.record(completed("c1", "hi", wav()));
  await store.record(failed("f1"));
  await store.setStarred("f1", true);
  assert.deepEqual(await audioFiles(), ["c1.wav", "f1.wav"]);
  setPolicy({ retention: "7d", audio: "none" });
  await store.prune();
  assert.deepEqual(await audioFiles(), []);
  assert.deepEqual(
    (await store.list()).map((item) => item.audio),
    [undefined, undefined],
  );
});

test("the entry cap evicts the oldest unstarred entries first", async () => {
  const { store, advance } = await subject({ maxEntries: 3 });
  for (const id of ["a", "b", "c"]) {
    await store.record(completed(id));
    advance(1_000);
  }
  await store.setStarred("a", true);
  await store.record(completed("d"));
  advance(1_000);
  await store.record(completed("e"));
  assert.deepEqual(
    (await store.list()).map((item) => item.id),
    ["e", "d", "a"],
  );
});

test("the audio cap drops the oldest unstarred recordings first and keeps their text", async () => {
  const size = wav().byteLength;
  const { store, advance, audioFiles } = await subject({ maxAudioBytes: size * 2 });
  for (const id of ["a", "b", "c"]) {
    await store.record(failed(id));
    advance(1_000);
  }
  // a (oldest) loses its recording; b and c fit.
  assert.deepEqual(await audioFiles(), ["b.wav", "c.wav"]);
  await store.setStarred("b", true);
  await store.record(failed("d"));
  // c is now the oldest unstarred recording; starred b keeps its audio.
  assert.deepEqual(await audioFiles(), ["b.wav", "d.wav"]);
  assert.equal((await store.list()).length, 4);
});

test("a corrupt index is set aside and History starts fresh", async () => {
  const { store, directory, root } = await subject();
  await fs.mkdir(path.join(directory, "audio"), { recursive: true });
  await fs.writeFile(path.join(directory, "index.json"), "{ not json");
  await fs.writeFile(path.join(directory, "audio", "orphan.wav"), wav());
  assert.deepEqual(await store.list(), []);
  const names = await fs.readdir(directory);
  assert.equal(names.filter((name) => name.startsWith("index.corrupt-")).length, 1);
  // A recording nothing names any more is deleted.
  assert.deepEqual(await fs.readdir(path.join(directory, "audio")), []);
  await store.record(failed("f1"));
  assert.equal((await store.list()).length, 1);
  assert.ok(root);
});

test("an index with invalid entries keeps the valid ones and drops a missing recording", async () => {
  const { store, directory } = await subject();
  await fs.mkdir(path.join(directory, "audio"), { recursive: true });
  await fs.writeFile(
    path.join(directory, "index.json"),
    JSON.stringify({
      version: 1,
      entries: [
        {
          id: "ok",
          createdAt: 1_000 * DAY,
          status: "completed",
          text: "hi",
          provider: "local",
          durationSeconds: 1,
        },
        {
          id: "../escape",
          createdAt: 1_000 * DAY,
          status: "completed",
          text: "x",
          provider: "local",
          durationSeconds: 1,
        },
        {
          id: "bad-status",
          createdAt: 1_000 * DAY,
          status: "weird",
          text: "x",
          provider: "local",
          durationSeconds: 1,
        },
        {
          id: "lost",
          createdAt: 1_000 * DAY,
          status: "failed",
          text: "",
          error: "x",
          provider: "local",
          durationSeconds: 1,
          audio: { file: "lost.wav", mimeType: "audio/wav", bytes: 10 },
        },
      ],
    }),
  );
  const items = await store.list();
  assert.deepEqual(items.map((item) => item.id).sort(), ["lost", "ok"]);
  assert.equal(items.find((item) => item.id === "lost")?.audio, undefined);
});

test("concurrent writes are serialized and none is lost", async () => {
  const { store } = await subject();
  await Promise.all(Array.from({ length: 20 }, (_, index) => store.record(completed(`c${index}`))));
  assert.equal((await store.list()).length, 20);
});

test("re-recording an entry keeps its time and star, and a success drops a failure's recording", async () => {
  const { store, advance, audioFiles } = await subject();
  await store.record(failed("starred"));
  await store.setStarred("starred", true);
  await store.record(completed("starred", "Kept"));
  assert.equal((await store.list())[0]!.starred, true);
  await store.delete("starred");

  await store.record(failed("x"));
  const createdAt = (await store.list())[0]!.createdAt;
  advance(5_000);
  await store.record(failed("x", undefined));
  assert.deepEqual(
    await audioFiles(),
    ["x.wav"],
    "a repeated failure without new audio keeps the saved recording",
  );
  await store.record(completed("x", "Done"));
  const [item] = await store.list();
  assert.equal(item!.createdAt, createdAt);
  assert.equal(item!.status, "completed");
  assert.equal(item!.error, undefined);
  assert.deepEqual(await audioFiles(), []);
});

test("delete and clear remove entries and their recordings and announce the change", async () => {
  const { store, audioFiles, changes } = await subject();
  await store.record(failed("a"));
  await store.record(failed("b"));
  const before = changes();
  assert.equal(await store.delete("a"), true);
  assert.deepEqual(await audioFiles(), ["b.wav"]);
  await store.setStarred("b", true);
  await store.clear();
  assert.deepEqual(await store.list(), []);
  assert.deepEqual(await audioFiles(), []);
  assert.ok(changes() >= before + 3);
});

test("capture reports are validated: oversize, unknown containers and bad durations are dropped", () => {
  assert.equal(parseDictationCapture(null), undefined);
  assert.equal(parseDictationCapture({ durationSeconds: -1 }), undefined);
  assert.equal(parseDictationCapture({ durationSeconds: Number.NaN }), undefined);
  const wavReport = parseDictationCapture({
    durationSeconds: 2,
    audio: wav().buffer,
    mimeType: "audio/webm",
  });
  assert.equal(
    wavReport?.audio?.mimeType,
    "audio/wav",
    "the container is read from the bytes, not the claim",
  );
  assert.equal(
    parseDictationCapture({ durationSeconds: 2, audio: WEBM })?.audio?.mimeType,
    "audio/webm",
  );
  assert.equal(
    parseDictationCapture({ durationSeconds: 2, audio: Uint8Array.from([1, 2, 3, 4]) })?.audio,
    undefined,
  );
  const huge = new Uint8Array(64 * 1024 * 1024 + 1);
  huge.set(WEBM);
  const oversize = parseDictationCapture({ durationSeconds: 2, audio: huge });
  assert.equal(oversize?.audio, undefined);
  assert.equal(oversize?.durationSeconds, 2);
});

test("a saved WAV decodes back to the samples the pill recorded", () => {
  assert.deepEqual(Array.from(pcm16FromDictationWav(wav([5, -6, 7]))), [5, -6, 7]);
  assert.throws(() => pcm16FromDictationWav(WEBM), /isn't a WAV/u);
});

function retrySubject(
  voice: RetryVoice,
  audio: { bytes: Uint8Array; mimeType: "audio/wav" | "audio/webm" } | null,
  transcribeCloud?: DictationHistoryRetryDeps["transcribeCloud"],
) {
  const calls: string[] = [];
  const updates: unknown[] = [];
  let clipboard = "";
  const retry = createDictationHistoryRetry({
    store: {
      get: async (id) =>
        id === "known"
          ? {
              id,
              createdAt: 0,
              status: "failed",
              text: "",
              provider: "local",
              durationSeconds: 1,
              starred: false,
            }
          : undefined,
      readAudio: async () => audio,
      completeRetry: async (id, result) => {
        updates.push({ id, ...result });
      },
      failRetry: async (id, error) => {
        updates.push({ id, error });
      },
    },
    resolveVoice: async () => voice,
    transcribeLocal: async (pcm, modelId) => {
      calls.push(`local:${modelId}:${pcm.length}`);
      return "teh aiden app";
    },
    transcribeCloud:
      transcribeCloud ??
      (async (input, provider) => {
        calls.push(`${provider}:${input.mimeType}`);
        return "teh aiden app";
      }),
    applyDictionary: (text) => text.replace("aiden", "Aiden"),
    writeClipboard: (text) => {
      clipboard = text;
    },
    cloudModelId: () => "gpt-4o-transcribe",
  });
  return { retry, calls, updates, clipboard: () => clipboard };
}

test("History retry re-transcribes on-device with the dictionary, copies, and completes the entry", async () => {
  const subjectRetry = retrySubject(
    { kind: "ready", provider: "local", modelId: "parakeet-v3" },
    { bytes: wav(), mimeType: "audio/wav" },
  );
  assert.equal(await subjectRetry.retry("known"), "teh Aiden app");
  assert.deepEqual(subjectRetry.calls, ["local:parakeet-v3:4"]);
  assert.equal(subjectRetry.clipboard(), "teh Aiden app");
  assert.deepEqual(subjectRetry.updates, [
    {
      id: "known",
      text: "teh Aiden app",
      rawText: "teh aiden app",
      provider: "local",
      modelId: "parakeet-v3",
    },
  ]);
});

test("History retry sends WebM straight to OpenAI but needs a decoded WAV for on-device and Gemini", async () => {
  const openai = retrySubject(
    { kind: "ready", provider: "openai" },
    { bytes: WEBM, mimeType: "audio/webm" },
  );
  await openai.retry("known");
  assert.deepEqual(openai.calls, ["openai:audio/webm"]);

  const gemini = retrySubject(
    { kind: "ready", provider: "gemini" },
    { bytes: WEBM, mimeType: "audio/webm" },
  );
  await assert.rejects(gemini.retry("known"), { message: NEEDS_DECODED_AUDIO_MESSAGE });
  assert.deepEqual(gemini.updates, [{ id: "known", error: NEEDS_DECODED_AUDIO_MESSAGE }]);
  await gemini.retry("known", wav().buffer);
  assert.deepEqual(gemini.calls, ["gemini:audio/wav"]);

  const local = retrySubject(
    { kind: "ready", provider: "local", modelId: "m" },
    { bytes: WEBM, mimeType: "audio/webm" },
  );
  await local.retry("known", wav([1, 2]));
  assert.deepEqual(local.calls, ["local:m:2"]);
});

test("a long recording retried with cloud voice goes as pause-cut chunks, retrying a rate-limited one", async () => {
  // 150 s of tone with silent gaps at 70 s and 130 s, saved as WebM and decoded by the History page.
  const rate = 16_000;
  const samples = new Int16Array(150 * rate).fill(8_000);
  samples.fill(0, 70 * rate, 71 * rate);
  samples.fill(0, 130 * rate, 131 * rate);
  const decoded = encodeMonoInt16Wav(samples, rate);
  const seconds: number[] = [];
  let rateLimited = false;
  const subjectRetry = retrySubject(
    { kind: "ready", provider: "openai" },
    { bytes: WEBM, mimeType: "audio/webm" },
    async (input, provider, signal) => {
      assert.equal(provider, "openai");
      assert.equal(input.mimeType, "audio/wav");
      assert.ok(signal, "each chunk request can be stopped");
      const length = pcm16FromDictationWav(Buffer.from(input.audioBase64, "base64")).length / rate;
      const first = length < 75;
      if (first && !rateLimited) {
        rateLimited = true;
        throw new Error("Transcription failed: 429 Too Many Requests");
      }
      seconds.push(Math.round(length));
      return first ? "first part" : "second part";
    },
  );
  assert.equal(await subjectRetry.retry("known", decoded), "first part second part");
  assert.ok(rateLimited);
  // Cut inside the 70 s pause; no request carries the whole 150 s.
  assert.deepEqual(
    seconds.sort((a, b) => a - b),
    [70, 80],
  );
});

test("History retry refuses unknown ids, missing recordings and unready providers without transcribing", async () => {
  const noAudio = retrySubject({ kind: "ready", provider: "openai" }, null);
  await assert.rejects(noAudio.retry("known"), /no saved recording/u);
  await assert.rejects(noAudio.retry("missing"), /no longer in History/u);
  await assert.rejects(noAudio.retry("../bad"), /Invalid/u);
  const needsSetup = retrySubject(
    { kind: "needs-setup", message: "Set up voice." },
    { bytes: wav(), mimeType: "audio/wav" },
  );
  await assert.rejects(needsSetup.retry("known"), { message: "Set up voice." });
  assert.deepEqual([...noAudio.calls, ...needsSetup.calls], []);
});
