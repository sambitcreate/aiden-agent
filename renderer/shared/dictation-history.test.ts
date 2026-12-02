import assert from "node:assert/strict";
import test from "node:test";
import {
  dictationHistoryCapture,
  dictationHistoryRetentionMs,
  resolveDictationHistoryPolicy,
  shouldSendDictationAudio,
} from "./dictation-history.js";

test("History defaults to seven days with recordings kept only for failures", () => {
  assert.deepEqual(resolveDictationHistoryPolicy({}), { retention: "7d", audio: "failed" });
  assert.deepEqual(
    resolveDictationHistoryPolicy({
      dictationHistoryRetention: "forever",
      dictationHistoryAudio: null,
    }),
    { retention: "7d", audio: "failed" },
  );
  assert.deepEqual(
    resolveDictationHistoryPolicy({
      dictationHistoryRetention: "off",
      dictationHistoryAudio: "all",
    }),
    { retention: "off", audio: "all" },
  );
});

test("retention windows are whole days and off has none", () => {
  assert.equal(dictationHistoryRetentionMs("off"), null);
  assert.equal(dictationHistoryRetentionMs("1d"), 86_400_000);
  assert.equal(dictationHistoryRetentionMs("90d"), 90 * 86_400_000);
});

test("the pill sends a recording only when History is on and keeps that kind", () => {
  const send = (
    retention: "off" | "7d",
    audio: "none" | "failed" | "all",
    outcome: "result" | "error",
  ) => shouldSendDictationAudio(dictationHistoryCapture({ retention, audio }), outcome);
  assert.equal(send("off", "all", "error"), false);
  assert.equal(send("off", "all", "result"), false);
  assert.equal(send("7d", "none", "error"), false);
  assert.equal(send("7d", "failed", "error"), true);
  assert.equal(send("7d", "failed", "result"), false);
  assert.equal(send("7d", "all", "result"), true);
  // History on reports captures (for the entry's length) even when it keeps no audio.
  assert.equal(dictationHistoryCapture({ retention: "7d", audio: "none" }), "none");
  assert.equal(dictationHistoryCapture({ retention: "off", audio: "none" }), undefined);
});
