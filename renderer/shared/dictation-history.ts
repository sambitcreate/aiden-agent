// Dictation history settings and record shapes, shared by the main-process
// history store, the dictation coordinator, the settings parser, the pill and
// Settings → Voice. Pure and Electron-free.

/** How long finished and failed dictations stay in History. `off` keeps nothing. */
export type DictationHistoryRetention = "off" | "1d" | "7d" | "30d" | "90d";

/** Which recordings History keeps beside their text. */
export type DictationHistoryAudioPolicy = "none" | "failed" | "all";

export const DICTATION_HISTORY_RETENTIONS: readonly DictationHistoryRetention[] = [
  "off",
  "1d",
  "7d",
  "30d",
  "90d",
];

export const DICTATION_HISTORY_AUDIO_POLICIES: readonly DictationHistoryAudioPolicy[] = [
  "none",
  "failed",
  "all",
];

export const DEFAULT_DICTATION_HISTORY_RETENTION: DictationHistoryRetention = "7d";
export const DEFAULT_DICTATION_HISTORY_AUDIO: DictationHistoryAudioPolicy = "failed";

/** Hard caps that hold whatever the retention window says. */
export const DICTATION_HISTORY_MAX_ENTRIES = 500;
export const DICTATION_HISTORY_MAX_AUDIO_BYTES = 1024 * 1024 * 1024;

/**
 * The largest recording the pill may hand to main: a 30-minute 16 kHz mono
 * PCM16 WAV is about 57.6 MB, so 64 MiB leaves room for its header and for a
 * cloud recording of the same length.
 */
export const DICTATION_HISTORY_MAX_AUDIO_UPLOAD_BYTES = 64 * 1024 * 1024;

const DAY_MS = 24 * 60 * 60 * 1000;
const RETENTION_DAYS: Record<Exclude<DictationHistoryRetention, "off">, number> = {
  "1d": 1,
  "7d": 7,
  "30d": 30,
  "90d": 90,
};

export function isDictationHistoryRetention(value: unknown): value is DictationHistoryRetention {
  return (
    typeof value === "string" && (DICTATION_HISTORY_RETENTIONS as readonly string[]).includes(value)
  );
}

export function isDictationHistoryAudioPolicy(
  value: unknown,
): value is DictationHistoryAudioPolicy {
  return (
    typeof value === "string" &&
    (DICTATION_HISTORY_AUDIO_POLICIES as readonly string[]).includes(value)
  );
}

/** How long an unstarred entry may stay, or null when History is off. */
export function dictationHistoryRetentionMs(retention: DictationHistoryRetention): number | null {
  return retention === "off" ? null : RETENTION_DAYS[retention] * DAY_MS;
}

export interface DictationHistoryPolicy {
  retention: DictationHistoryRetention;
  audio: DictationHistoryAudioPolicy;
}

/** Stored settings with unknown or missing values read as the defaults. */
export function resolveDictationHistoryPolicy(settings: {
  dictationHistoryRetention?: unknown;
  dictationHistoryAudio?: unknown;
}): DictationHistoryPolicy {
  return {
    retention: isDictationHistoryRetention(settings.dictationHistoryRetention)
      ? settings.dictationHistoryRetention
      : DEFAULT_DICTATION_HISTORY_RETENTION,
    audio: isDictationHistoryAudioPolicy(settings.dictationHistoryAudio)
      ? settings.dictationHistoryAudio
      : DEFAULT_DICTATION_HISTORY_AUDIO,
  };
}

/**
 * What the pill should hand to main for this policy, or undefined when History
 * is off (then results go without a capture report and no audio is sent). The
 * audio policy says which recordings travel: `none` never, `failed` only with
 * an error, `all` with every result.
 */
export function dictationHistoryCapture(
  policy: DictationHistoryPolicy,
): DictationHistoryAudioPolicy | undefined {
  return policy.retention === "off" ? undefined : policy.audio;
}

/** Whether the pill should attach the recording to this report. */
export function shouldSendDictationAudio(
  capture: DictationHistoryAudioPolicy | undefined,
  outcome: "result" | "error",
): boolean {
  return capture === "all" || (capture === "failed" && outcome === "error");
}

export interface DictationHistoryPatch {
  dictationHistoryRetention?: DictationHistoryRetention;
  dictationHistoryAudio?: DictationHistoryAudioPolicy;
}

/** Validate the History fields of an untrusted settings patch. Invalid values throw. */
export function parseDictationHistoryPatch(patch: Record<string, unknown>): DictationHistoryPatch {
  const next: DictationHistoryPatch = {};
  if (patch.dictationHistoryRetention !== undefined) {
    if (!isDictationHistoryRetention(patch.dictationHistoryRetention)) {
      throw new Error("Invalid dictation history retention.");
    }
    next.dictationHistoryRetention = patch.dictationHistoryRetention;
  }
  if (patch.dictationHistoryAudio !== undefined) {
    if (!isDictationHistoryAudioPolicy(patch.dictationHistoryAudio)) {
      throw new Error("Invalid dictation history audio setting.");
    }
    next.dictationHistoryAudio = patch.dictationHistoryAudio;
  }
  return next;
}

export type DictationHistoryStatus = "completed" | "failed";
export type DictationHistoryProvider = "local" | "openai" | "gemini";
export type DictationHistoryOutcome = "pasted" | "copied";
export type DictationHistoryAudioMime = "audio/wav" | "audio/webm";

/** One History row as Settings sees it. The audio file name stays in main. */
export interface DictationHistoryItem {
  id: string;
  /** Epoch milliseconds. */
  createdAt: number;
  status: DictationHistoryStatus;
  /** The text that was pasted or copied; empty for a failure. */
  text: string;
  /** The recognizer's words before cleanup and the dictionary, when they differ. */
  rawText?: string;
  /** Why a failed dictation failed. */
  error?: string;
  provider: DictationHistoryProvider;
  modelId?: string;
  durationSeconds: number;
  /** Present when the recording was kept. */
  audio?: { mimeType: DictationHistoryAudioMime; bytes: number };
  starred: boolean;
  outcome?: DictationHistoryOutcome;
}

/**
 * What the pill sends with a result or an error. `durationSeconds` is 0 when
 * nothing was captured; `audio` is present only when the policy wants it.
 */
export interface DictationCaptureReport {
  durationSeconds: number;
  /** The cloud transcription model the pill used (on-device models are known to main). */
  modelId?: string;
  audio?: ArrayBuffer;
  mimeType?: string;
}
