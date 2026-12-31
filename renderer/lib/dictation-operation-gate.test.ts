import assert from "node:assert/strict";
import test from "node:test";
import {
  DictationOperationGate,
  DictationDeadline,
  recoverCommittedLiveTranscript,
  transcriptionBudgetMs,
  voiceErrorMessage,
  withDictationTimeout,
} from "./dictation-operation-gate.js";

test("duplicate starts are rejected while microphone permission is pending", () => {
  const gate = new DictationOperationGate();
  const first = gate.beginStart();
  assert.equal(typeof first, "number");
  assert.equal(gate.beginStart(), null);
  gate.finishStart(first!);
  assert.equal(typeof gate.beginStart(), "number");
});

test("cancel invalidates a pending microphone start and any late completion", () => {
  const gate = new DictationOperationGate();
  const token = gate.beginStart()!;
  gate.cancel();
  assert.equal(gate.isCurrent(token), false);
  assert.equal(typeof gate.beginStart(), "number");
});

test("transcription timeout recovers instead of waiting forever", async () => {
  await assert.rejects(
    withDictationTimeout(new Promise<string>(() => {}), 1),
    /Transcription timed out/,
  );
});

test("one deadline budget is shared across sequential operations", async () => {
  let now = 100;
  const deadline = new DictationDeadline(50, () => now);
  assert.equal(await deadline.run(Promise.resolve("live")), "live");
  now = 149;
  assert.equal(deadline.remaining(), 1);
  now = 151;
  await assert.rejects(deadline.run(Promise.resolve("late")), /took too long/u);
});

test("on-device transcription covers a supervised load, a retry and the transcribe deadline", () => {
  assert.equal(transcriptionBudgetMs("gemini"), 45_000);
  assert.equal(transcriptionBudgetMs("openai"), 45_000);
  // Three seconds: 2 × (180 s load + 120 s transcribe) + 15 s headroom.
  assert.equal(transcriptionBudgetMs("local"), 615_000);
  assert.equal(transcriptionBudgetMs("local", 3), 615_000);
});

test("a budget beyond the timer range still waits instead of expiring at once", async () => {
  const deadline = new DictationDeadline(transcriptionBudgetMs("local", 10_000_000));
  const settled = await deadline.run(
    new Promise<string>((resolve) => setTimeout(() => resolve("done"), 20)),
  );
  assert.equal(settled, "done");
});

test("on-device budgets scale with the recording length; cloud budgets grow once a recording is chunked", () => {
  // Six hundred seconds: 2 × (180 s load + 12,000 s transcribe) + 15 s headroom.
  assert.equal(transcriptionBudgetMs("local", 600), 24_375_000);
  // A minute or less is one request with the fixed budget.
  assert.equal(transcriptionBudgetMs("openai", 60), 45_000);
  // Past it, half a second per extra second of audio, capped at ten minutes.
  assert.equal(transcriptionBudgetMs("openai", 600), 315_000);
  assert.equal(transcriptionBudgetMs("gemini", 600), 315_000);
  assert.equal(transcriptionBudgetMs("gemini", 1_800), 600_000);
});

test("a stuck cancellation request cannot extend the transcription deadline", async () => {
  const deadline = new DictationDeadline(1);
  await assert.rejects(
    deadline.run(new Promise<string>(() => {}), () => new Promise<void>(() => {})),
    /took too long/u,
  );
});

test("an already-expired deadline does not await a stuck cancellation request", async () => {
  let now = 10;
  const deadline = new DictationDeadline(1, () => now);
  now = 12;
  await assert.rejects(
    deadline.run(Promise.resolve("late"), () => new Promise<void>(() => {})),
    /took too long/u,
  );
});

test("voice errors hide Electron wrappers and provide actionable setup copy", () => {
  assert.equal(
    voiceErrorMessage(
      new Error(
        "Error invoking remote method 'voice:streamStart': Error: Set up Google Gemini in Settings → Providers to use voice input.",
      ),
    ),
    "Gemini needs an API key. Add it in Settings → Models & Providers → Providers, then try again.",
  );
  assert.equal(
    voiceErrorMessage(
      new Error(
        "Error invoking remote method 'voice:transcribe': Error: Set up OpenAI in Settings → Providers to use voice input.",
      ),
    ),
    "OpenAI needs an API key for voice input. Add it in Settings → Models & Providers → Providers, then try again.",
  );
  assert.equal(
    voiceErrorMessage(new Error("Gemini Live transcription timed out while finalizing.")),
    "Transcription took too long. Try again with a shorter recording.",
  );
});

test("an on-device worker that crashed twice asks for a retry, not a model download", () => {
  const message = voiceErrorMessage(
    new Error(
      "Error invoking remote method 'voice:transcribeLocal': Error: On-device transcription couldn't finish (decode-failed). Try again.",
    ),
  );
  assert.doesNotMatch(message, /Download/u);
  assert.match(message, /couldn.t finish/u);
  assert.match(
    voiceErrorMessage(
      new Error(
        "The selected voice model isn't downloaded. Download it in Settings → Voice & Speech → Voice.",
      ),
    ),
    /Download/u,
  );
});

test("committed live text survives an empty or failed final handshake", () => {
  assert.equal(recoverCommittedLiveTranscript("", " already visible "), "already visible");
  assert.equal(recoverCommittedLiveTranscript(" final ", "older"), "final");
});

test("an on-device engine that can't start advises a restart, not a model download", () => {
  const message = voiceErrorMessage(
    new Error(
      "Error invoking remote method 'voice:transcribeLocal': Error: On-device voice couldn't start. Restart Aiden, or choose a cloud provider in Settings → Voice & Speech → Voice.",
    ),
  );
  assert.match(message, /couldn.t start/u);
  assert.match(message, /Restart Aiden/u);
  assert.doesNotMatch(message, /Download/u);
});
