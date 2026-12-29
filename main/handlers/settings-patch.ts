// Validates the renderer's settings:set patch into the AppSettings fields it may change.

import { parseAidenLiveSettingsPatch } from "../../renderer/shared/aiden-live-settings.js";
import { parseQuickChatDefaultPersistence } from "../../renderer/shared/quick-chat.js";
import {
  isCompactionEngine,
  parseCompactionModelOverrides,
} from "../../renderer/shared/compaction.js";
import { parseModelPreferencesPatch } from "../../renderer/shared/model-preferences.js";
import { parseAgentSliderSettingsPatch } from "../../renderer/shared/agent-slider.js";
import { parseDictationDictionary } from "../../renderer/shared/dictation-dictionary.js";
import { parseDictationVocabulary } from "../../renderer/shared/dictation-vocabulary.js";
import { parseDictationPreferencePatch } from "../../renderer/shared/dictation-preferences.js";
import { parseDictationHistoryPatch } from "../../renderer/shared/dictation-history.js";
import {
  parseVoicePreferencePatch,
  parseVoiceProviderPatch,
} from "../../renderer/shared/voice-preferences.js";
import { isUsageLimitWaitHours } from "../../renderer/shared/usage-limits.js";
import { parseSpendingLimitsSettings } from "../../renderer/shared/spending.js";
import { parseApprovalSettingsPatch } from "../../renderer/shared/approval-mode.js";
import { parseAppearanceConfig } from "../../renderer/shared/appearance.js";
import type { AppControlPolicy } from "../../renderer/shared/app-controls.js";
import type { AppSettings } from "../services/types.js";

export interface ParsedSettingsPatch {
  settings: Partial<AppSettings>;
  /** The patch asks to change the approval mode. */
  approvalModeChanged: boolean;
}

type SettingValue<K extends keyof AppSettings> = NonNullable<AppSettings[K]>;
/** Returns the accepted value, or undefined when the input is not valid. */
type ValueParser<K extends keyof AppSettings> = (value: unknown) => SettingValue<K> | undefined;

const asBoolean = (value: unknown): boolean | undefined =>
  typeof value === "boolean" ? value : undefined;
const asText = (value: unknown): string | undefined =>
  typeof value === "string" ? value : undefined;
const APP_CONTROL_POLICIES: readonly unknown[] = ["disabled", "ask", "safe"];

export function parseSettingsPatch(patch: unknown, platform: NodeJS.Platform): ParsedSettingsPatch {
  if (typeof patch !== "object" || patch === null) throw new Error("Invalid settings patch.");
  const p = patch as Record<string, unknown>;
  const next: Partial<AppSettings> = {};
  const set = <K extends keyof AppSettings>(key: K, value: AppSettings[K]) => {
    next[key] = value;
  };
  /** A present but invalid value throws `message`. */
  const strict = <K extends keyof AppSettings>(key: K, parse: ValueParser<K>, message: string) => {
    if (p[key] === undefined) return;
    const value = parse(p[key]);
    if (value === undefined) throw new Error(message);
    set(key, value);
  };
  /** An invalid value is ignored. */
  const lenient = <K extends keyof AppSettings>(key: K, parse: ValueParser<K>) => {
    const value = parse(p[key]);
    if (value !== undefined) set(key, value);
  };
  /** A present value goes through `parse`, which throws on its own. */
  const present = <K extends keyof AppSettings>(
    key: K,
    parse: (value: unknown) => AppSettings[K],
  ) => {
    if (p[key] !== undefined) set(key, parse(p[key]));
  };

  strict("remoteAppControlsEnabled", asBoolean, "Invalid paired controls setting.");
  strict(
    "appControlPolicy",
    (value) => (APP_CONTROL_POLICIES.includes(value) ? (value as AppControlPolicy) : undefined),
    "Invalid app controls policy.",
  );
  lenient("lastProviderId", asText);
  lenient("lastModel", asText);
  Object.assign(next, parseAgentSliderSettingsPatch(p));
  lenient("lastWorkspaceId", (value) =>
    typeof value === "string" && value.length <= 256 && !value.includes("\0") ? value : undefined,
  );
  lenient("exaEnabled", asBoolean);
  Object.assign(next, parseVoiceProviderPatch(p));
  lenient("voiceModel", asText);
  lenient("localVoiceModel", asText);
  lenient("shortcutEnabled", asBoolean);
  lenient("shortcutAccelerator", asText);
  lenient("dictationEnabled", asBoolean);
  Object.assign(next, parseDictationPreferencePatch(p));
  Object.assign(next, parseVoicePreferencePatch(p));
  present("dictationDictionary", parseDictationDictionary);
  present("dictationVocabulary", parseDictationVocabulary);
  lenient("dictationSilenceStop", asBoolean);
  lenient("dictationCleanup", asBoolean);
  lenient("dictationSounds", asBoolean);
  Object.assign(next, parseDictationHistoryPatch(p));
  lenient("showLocalModelReasoning", asBoolean);
  strict(
    "compactionEngine",
    (value) => (isCompactionEngine(value) ? value : undefined),
    "Invalid compaction engine.",
  );
  present("compactionModelOverrides", parseCompactionModelOverrides);
  strict("longPromptCacheRetention", asBoolean, "Invalid prompt cache lifetime setting.");
  strict("cacheWarmingEnabled", asBoolean, "Invalid cache warming setting.");
  strict(
    "usageLimitWaitHours",
    (value) => (isUsageLimitWaitHours(value) ? value : undefined),
    "Invalid usage limit wait setting.",
  );
  // The legacy switch is no longer offered; it can only be turned off.
  strict(
    "botRoutinesGoAhead",
    (value) => (value === false ? false : undefined),
    "Invalid Bot routines setting.",
  );
  const approval = parseApprovalSettingsPatch(p);
  Object.assign(next, approval);
  strict("botMessaging", asBoolean, "Invalid Bot messaging setting.");
  strict("childChats", asBoolean, "Invalid started chats setting.");
  strict("spendingLimits", parseSpendingLimitsSettings, "Invalid spending limits.");
  lenient("memoryEnabled", asBoolean);
  strict("computerUseAlwaysAllow", asBoolean, "Invalid Computer Use setting.");
  strict("aidenLiveEnabled", asBoolean, "Invalid Aiden Live setting.");
  strict("aidenLiveButtonVisible", asBoolean, "Invalid Aiden Live setting.");
  strict(
    "quickChatDefaultPersistence",
    parseQuickChatDefaultPersistence,
    "Invalid Quick Chat default mode.",
  );
  strict("quickChatKeepOpenOnBlur", asBoolean, "Invalid Quick Chat blur setting.");
  strict("botBubblesEnabled", asBoolean, "Invalid Bot bubbles setting.");
  strict("botBubblesFloatOverApps", asBoolean, "Invalid Bot bubbles setting.");
  strict("notificationPreviews", asBoolean, "Invalid notification previews setting.");
  Object.assign(next, parseAidenLiveSettingsPatch(p));
  strict("skillsEnabled", asBoolean, "Invalid skills enabled setting.");
  lenient("dictationAccelerator", asText);
  lenient("chatTitleProviderId", (value) =>
    value === "automatic" ||
    (value === "apple-foundation-models" && platform === "darwin") ||
    value === "chat-model"
      ? value
      : undefined,
  );
  present("appearance", parseAppearanceConfig);
  Object.assign(next, parseModelPreferencesPatch(p));
  return { settings: next, approvalModeChanged: approval.approvalMode !== undefined };
}
