import assert from "node:assert/strict";
import test from "node:test";
import { parseSettingsPatch } from "./settings-patch.js";

const parse = (patch: unknown, platform: NodeJS.Platform = "darwin") =>
  parseSettingsPatch(patch, platform);

test("rejects a patch that is not an object", () => {
  for (const patch of [null, undefined, "x", 1, true]) {
    assert.throws(() => parse(patch), { message: "Invalid settings patch." });
  }
});

test("an empty patch changes nothing", () => {
  assert.deepEqual(parse({}), { settings: {}, approvalModeChanged: false });
});

test("copies valid simple fields", () => {
  const { settings } = parse({
    remoteAppControlsEnabled: true,
    appControlPolicy: "ask",
    lastProviderId: "openai",
    lastModel: "gpt-x",
    exaEnabled: false,
    voiceModel: "voice-a",
    localVoiceModel: "local-a",
    shortcutEnabled: true,
    shortcutAccelerator: "Alt+Space",
    dictationEnabled: true,
    dictationSilenceStop: false,
    dictationCleanup: true,
    dictationSounds: false,
    showLocalModelReasoning: true,
    compactionEngine: "vcc",
    longPromptCacheRetention: true,
    cacheWarmingEnabled: false,
    usageLimitWaitHours: 12,
    botMessaging: true,
    childChats: false,
    spendingLimits: { chatUsd: 2.5 },
    memoryEnabled: false,
    computerUseAlwaysAllow: true,
    aidenLiveEnabled: true,
    aidenLiveButtonVisible: false,
    quickChatDefaultPersistence: "ephemeral",
    quickChatKeepOpenOnBlur: true,
    botBubblesEnabled: false,
    botBubblesFloatOverApps: true,
    notificationPreviews: false,
    skillsEnabled: true,
    dictationAccelerator: "F5",
    chatTitleProviderId: "chat-model",
  });
  assert.deepEqual(settings, {
    remoteAppControlsEnabled: true,
    appControlPolicy: "ask",
    lastProviderId: "openai",
    lastModel: "gpt-x",
    exaEnabled: false,
    voiceModel: "voice-a",
    localVoiceModel: "local-a",
    shortcutEnabled: true,
    shortcutAccelerator: "Alt+Space",
    dictationEnabled: true,
    dictationSilenceStop: false,
    dictationCleanup: true,
    dictationSounds: false,
    showLocalModelReasoning: true,
    compactionEngine: "vcc",
    longPromptCacheRetention: true,
    cacheWarmingEnabled: false,
    usageLimitWaitHours: 12,
    botMessaging: true,
    childChats: false,
    spendingLimits: { chatUsd: 2.5 },
    memoryEnabled: false,
    computerUseAlwaysAllow: true,
    aidenLiveEnabled: true,
    aidenLiveButtonVisible: false,
    quickChatDefaultPersistence: "ephemeral",
    quickChatKeepOpenOnBlur: true,
    botBubblesEnabled: false,
    botBubblesFloatOverApps: true,
    notificationPreviews: false,
    skillsEnabled: true,
    dictationAccelerator: "F5",
    chatTitleProviderId: "chat-model",
  });
});

test("silently ignores a wrong type on lenient fields", () => {
  const { settings } = parse({
    lastProviderId: 1,
    lastModel: null,
    lastWorkspaceId: 7,
    exaEnabled: "yes",
    voiceModel: false,
    localVoiceModel: 2,
    shortcutEnabled: "on",
    shortcutAccelerator: true,
    dictationEnabled: 0,
    dictationSilenceStop: "no",
    dictationCleanup: 1,
    dictationSounds: [],
    showLocalModelReasoning: {},
    memoryEnabled: "true",
    dictationAccelerator: false,
    chatTitleProviderId: "someone-else",
  });
  assert.deepEqual(settings, {});
});

test("throws a field-specific error on a wrong type for strict fields", () => {
  const cases: Array<[string, unknown, string]> = [
    ["remoteAppControlsEnabled", "yes", "Invalid paired controls setting."],
    ["appControlPolicy", "always", "Invalid app controls policy."],
    ["compactionEngine", "other", "Invalid compaction engine."],
    ["longPromptCacheRetention", 1, "Invalid prompt cache lifetime setting."],
    ["cacheWarmingEnabled", "no", "Invalid cache warming setting."],
    ["usageLimitWaitHours", 5, "Invalid usage limit wait setting."],
    ["botRoutinesGoAhead", true, "Invalid Bot routines setting."],
    ["approvalMode", "sometimes", "Invalid approval mode."],
    ["botMessaging", "on", "Invalid Bot messaging setting."],
    ["childChats", 0, "Invalid started chats setting."],
    ["spendingLimits", { chatUsd: -1 }, "Invalid spending limits."],
    ["computerUseAlwaysAllow", null, "Invalid Computer Use setting."],
    ["aidenLiveEnabled", "x", "Invalid Aiden Live setting."],
    ["aidenLiveButtonVisible", 1, "Invalid Aiden Live setting."],
    ["quickChatDefaultPersistence", "forever", "Invalid Quick Chat default mode."],
    ["quickChatKeepOpenOnBlur", "x", "Invalid Quick Chat blur setting."],
    ["botBubblesEnabled", 1, "Invalid Bot bubbles setting."],
    ["botBubblesFloatOverApps", "x", "Invalid Bot bubbles setting."],
    ["notificationPreviews", "no", "Invalid notification previews setting."],
    ["skillsEnabled", "x", "Invalid skills enabled setting."],
  ];
  for (const [key, value, message] of cases) {
    assert.throws(() => parse({ [key]: value }), { message }, key);
  }
});

test("with several invalid fields the first one checked is reported", () => {
  assert.throws(() => parse({ skillsEnabled: "x", remoteAppControlsEnabled: "x" }), {
    message: "Invalid paired controls setting.",
  });
  assert.throws(() => parse({ childChats: 1, botMessaging: 1, cacheWarmingEnabled: 1 }), {
    message: "Invalid cache warming setting.",
  });
  assert.throws(() => parse({ childChats: 1, botMessaging: 1 }), {
    message: "Invalid Bot messaging setting.",
  });
  assert.throws(
    () => parse({ botBubblesEnabled: 1, quickChatKeepOpenOnBlur: 1, aidenLiveEnabled: 1 }),
    {
      message: "Invalid Aiden Live setting.",
    },
  );
  assert.throws(() => parse({ computerUseAlwaysAllow: 1, spendingLimits: "x" }), {
    message: "Invalid spending limits.",
  });
  assert.throws(() => parse({ skillsEnabled: 1, botBubblesFloatOverApps: 1 }), {
    message: "Invalid Bot bubbles setting.",
  });
});

test("lastWorkspaceId is kept only when short and free of NUL", () => {
  const ok = "w".repeat(256);
  assert.deepEqual(parse({ lastWorkspaceId: ok }).settings, { lastWorkspaceId: ok });
  assert.deepEqual(parse({ lastWorkspaceId: "w".repeat(257) }).settings, {});
  assert.deepEqual(parse({ lastWorkspaceId: "a\0b" }).settings, {});
});

test("the legacy Bot routines switch can only be turned off", () => {
  assert.deepEqual(parse({ botRoutinesGoAhead: false }).settings, { botRoutinesGoAhead: false });
  assert.throws(() => parse({ botRoutinesGoAhead: "false" }), {
    message: "Invalid Bot routines setting.",
  });
});

test("Apple Foundation Models titles are accepted only on macOS", () => {
  assert.deepEqual(parse({ chatTitleProviderId: "apple-foundation-models" }, "darwin").settings, {
    chatTitleProviderId: "apple-foundation-models",
  });
  assert.deepEqual(parse({ chatTitleProviderId: "apple-foundation-models" }, "linux").settings, {});
  assert.deepEqual(parse({ chatTitleProviderId: "automatic" }, "linux").settings, {
    chatTitleProviderId: "automatic",
  });
});

test("dictation History settings accept only the offered choices", () => {
  assert.deepEqual(
    parse({ dictationHistoryRetention: "30d", dictationHistoryAudio: "all" }).settings,
    {
      dictationHistoryRetention: "30d",
      dictationHistoryAudio: "all",
    },
  );
  assert.deepEqual(parse({ dictationHistoryRetention: "off" }).settings, {
    dictationHistoryRetention: "off",
  });
  assert.throws(() => parse({ dictationHistoryRetention: "365d" }), /retention/u);
  assert.throws(() => parse({ dictationHistoryRetention: 7 }), /retention/u);
  assert.throws(() => parse({ dictationHistoryAudio: "some" }), /audio/u);
});

test("reports whether the approval mode is being changed", () => {
  const parsed = parse({ approvalMode: "never" });
  assert.equal(parsed.approvalModeChanged, true);
  assert.equal(parsed.settings.approvalMode, "never");
  assert.equal(parse({ approvalChangesSeen: true }).approvalModeChanged, false);
});

test("the dictation vocabulary is cleaned into a bounded list of unique words", () => {
  const { settings } = parse({ dictationVocabulary: [" Aiden ", "aiden", 3, "", "Kubernetes"] });
  assert.deepEqual(settings.dictationVocabulary, ["Aiden", "Kubernetes"]);
  assert.deepEqual(parse({ dictationVocabulary: "Aiden" }).settings.dictationVocabulary, []);
});
