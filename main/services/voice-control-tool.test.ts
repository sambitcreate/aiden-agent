import assert from "node:assert/strict";
import test from "node:test";
import { createAidenVoiceTool } from "./voice-control-tool.js";

test("aiden_voice controls TTS/dictation safely, refuses silent opt-in, and taints dictation history", async () => {
  let stopped = false;
  let lastTtsPatch: unknown = null;
  let lastDictPatch: unknown = null;
  const tool = createAidenVoiceTool({
    assertVoiceControlAllowed: async () => undefined,
    assertAppControlEnabled: async () => undefined,
    getStatus: async () => ({
      tts: {
        enabled: true,
        model: "gemini-3.8-flash-tts",
        voiceId: "Kore",
        deliveryPreset: "neutral",
        credentialReady: true,
        synthesisReady: true,
        starterVoices: [{ id: "Kore", label: "Kore" }],
      },
      dictation: {
        enabled: true,
        cleanup: true,
        sounds: false,
        silenceStop: true,
        aidenLiveEnabled: true,
      },
    }),
    speakLatest: async () => ({ queued: true, message: "Queued read-aloud playback." }),
    previewVoice: async () => ({ triggered: true, message: "Started voice preview." }),
    stopSpeaking: async () => {
      stopped = true;
      return { stopped: true };
    },
    updateTtsPrefs: async (patch) => {
      lastTtsPatch = patch;
      return {
        updated: true,
        settings: {
          enabled: true,
          model: "gemini-3.8-flash-tts",
          voiceId: patch.voiceId ?? "Kore",
          deliveryPreset: patch.deliveryPreset ?? "calm",
          credentialReady: true,
          synthesisReady: true,
        },
      };
    },
    updateDictationPrefs: async (patch) => {
      lastDictPatch = patch;
      return {
        updated: true,
        dictation: {
          enabled: false,
          cleanup: false,
          sounds: false,
          silenceStop: true,
          aidenLiveEnabled: false,
        },
      };
    },
    searchDictationHistory: async () => [
      {
        id: "d1",
        createdAt: 1000,
        text: "Remind me to ship Wave 6 today",
        provider: "local",
        durationSeconds: 4,
      },
    ],
  });

  // Never silently enables cloud TTS or microphone dictation.
  await assert.rejects(
    tool.execute("v1", { action: "set_tts_prefs", enabled: true }, undefined, undefined),
    /explicit user confirmation/u,
  );
  await assert.rejects(
    tool.execute(
      "v2",
      { action: "set_dictation_prefs", dictationEnabled: true },
      undefined,
      undefined,
    ),
    /Settings → Voice/u,
  );

  // Rejects unknown TTS model.
  await assert.rejects(
    tool.execute("v3", { action: "set_tts_prefs", model: "bad-model" }, undefined, undefined),
    /Unknown TTS model/u,
  );

  // Updates safe preferences cleanly.
  await tool.execute(
    "v4",
    { action: "set_tts_prefs", deliveryPreset: "calm", voiceId: "Kore" },
    undefined,
    undefined,
  );
  assert.deepEqual(lastTtsPatch, { deliveryPreset: "calm", voiceId: "Kore" });

  await tool.execute(
    "v5",
    { action: "set_dictation_prefs", dictationCleanup: false },
    undefined,
    undefined,
  );
  assert.deepEqual(lastDictPatch, { dictationCleanup: false });

  await tool.execute("v6", { action: "stop_speaking" }, undefined, undefined);
  assert.equal(stopped, true);

  // Dictation history search marks details.outside = true for taint safety.
  const histRes = await tool.execute(
    "v7",
    { action: "search_dictation_history", query: "Wave 6", limit: 5 },
    undefined,
    undefined,
  );
  assert.deepEqual(histRes.details, { outside: true });
  const parsed = JSON.parse((histRes.content[0] as { text: string }).text);
  assert.equal(parsed.count, 1);

  // Dictation history search requires approval in "ask" workspaces and is blocked under permission: "none".
  const { AIDEN_VOICE_TOOL_NAME, voiceControlRequiresApproval } =
    await import("./voice-control-tool.js");
  assert.equal(
    voiceControlRequiresApproval(AIDEN_VOICE_TOOL_NAME, { action: "search_dictation_history" }),
    true,
  );
  assert.equal(voiceControlRequiresApproval(AIDEN_VOICE_TOOL_NAME, { action: "status" }), false);

  const blockedVoiceTool = createAidenVoiceTool({
    assertVoiceControlAllowed: async () => undefined,
    assertAppControlEnabled: async () => undefined,
    allowDictationHistory: false,
    getStatus: async () => {
      throw new Error("unused");
    },
    speakLatest: async () => ({ queued: false, message: "" }),
    previewVoice: async () => ({ triggered: false, message: "" }),
    stopSpeaking: async () => ({ stopped: true }),
    updateTtsPrefs: async () => {
      throw new Error("unused");
    },
    updateDictationPrefs: async () => {
      throw new Error("unused");
    },
    searchDictationHistory: async () => [],
  });
  await assert.rejects(
    blockedVoiceTool.execute("v8", { action: "search_dictation_history" }, undefined, undefined),
    /no-access chat/u,
  );
});
