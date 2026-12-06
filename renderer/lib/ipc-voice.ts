// Settings, voice and dictation IPC wrappers shared by the main window and the
// dictation pill. Type-only imports keep this module parser-free so the pill
// chunk does not pull in the rest of `ipc.ts`.

import type { AppSettings, EngineStatus, LocalVoiceModel, VoiceProvider } from "./types";
import type { VoiceProviderResolution } from "../shared/voice-provider";
import type { AnthropicThinkingLevel } from "../shared/anthropic-thinking";
import type { GoogleThinkingLevel } from "../shared/google-thinking";
import type { CodexThinkingLevel } from "../shared/codex-thinking";
import type { AppearanceConfig, AppearancePreviewSnapshot } from "../shared/appearance";
import type { LocalSpeechState } from "../shared/local-speech-state";
import type { DictationCaptureReport, DictationHistoryItem } from "../shared/dictation-history";
import { invoke, onNotification } from "./ipc-bridge";

export type SettingsPatch = Partial<
  Omit<
    AppSettings,
    "voiceProvider" | "agentSlider" | "subagentModels" | "subagentWatchdog" | "lastThinkingLevel"
  >
> & {
  voiceProvider?: VoiceProvider | null;
  /** `null` clears the new-chat model's level. */
  lastThinkingLevel?: AppSettings["lastThinkingLevel"] | null;
};

export const settingsApi = {
  get: () => invoke<AppSettings>("settings:get"),
  getAppearance: () => invoke<AppearanceConfig>("settings:getAppearance"),
  getAppearanceState: () => invoke<AppearancePreviewSnapshot>("settings:getAppearanceState"),
  previewAppearance: (appearance: AppearanceConfig) =>
    invoke<AppearanceConfig>("settings:previewAppearance", appearance),
  /** `voiceProvider: null` clears the explicit choice (Automatic). */
  set: (patch: SettingsPatch) => invoke<AppSettings>("settings:set", patch),
  /**
   * Replace the Agent Slider in the portable config (`null` removes it). It
   * never goes through `set`, which stores machine-local settings.
   */
  setAgentSlider: (slider: NonNullable<AppSettings["agentSlider"]> | null) =>
    invoke<AppSettings>("settings:setAgentSlider", slider),
  /**
   * Replace subagent model defaults, scope, and response-model verification
   * settings (`null` clears them). Validated strictly in main.
   */
  setSubagentModels: (value: NonNullable<AppSettings["subagentModels"]> | null) =>
    invoke<AppSettings>("settings:setSubagentModels", value),
  /**
   * Replace opt-in subagent watchdog and LSP pre-pass settings (`null` resets
   * to defaults). Validated strictly in main.
   */
  setSubagentWatchdog: (value: NonNullable<AppSettings["subagentWatchdog"]> | null) =>
    invoke<AppSettings>("settings:setSubagentWatchdog", value),
  /**
   * Save a first-run slider only while config.json holds none (a malformed
   * hand edit counts as one and is kept). Resolves to the current settings.
   */
  seedAgentSlider: (slider: NonNullable<AppSettings["agentSlider"]>) =>
    invoke<AppSettings>("settings:seedAgentSlider", slider),
  setGeminiVoiceSetup: (scope: NonNullable<AppSettings["geminiUsageScope"]>, model: string) =>
    invoke<AppSettings>("settings:setGeminiVoiceSetup", scope, model),
  setGeminiUsageScope: (scope: NonNullable<AppSettings["geminiUsageScope"]>) =>
    invoke<AppSettings>("settings:setGeminiUsageScope", scope),
  setGoogleThinking: (modelId: string, level: GoogleThinkingLevel) =>
    invoke<AppSettings>("settings:setGoogleThinking", modelId, level),
  setCodexThinking: (modelId: string, level: CodexThinkingLevel) =>
    invoke<AppSettings>("settings:setCodexThinking", modelId, level),
  setCompactionModelBudget: (
    modelKey: string,
    budget: import("../shared/compaction").CompactionModelBudget | null,
  ) => invoke<AppSettings>("settings:setCompactionModelBudget", modelKey, budget),
  setAnthropicThinking: (modelId: string, level: AnthropicThinkingLevel) =>
    invoke<AppSettings>("settings:setAnthropicThinking", modelId, level),
  setProviderThinking: (
    providerId: string,
    modelId: string,
    level: import("../shared/generation-thinking").GenerationThinkingLevel,
  ) => invoke<AppSettings>("settings:setProviderThinking", providerId, modelId, level),
  setModelVisibility: (providerId: string, modelId: string, hidden: boolean) =>
    invoke<AppSettings>("settings:setModelVisibility", providerId, modelId, hidden),
  showAllProviderModels: (providerId: string) =>
    invoke<AppSettings>("settings:showAllProviderModels", providerId),
  hideAllProviderModels: (providerId: string) =>
    invoke<AppSettings>("settings:hideAllProviderModels", providerId),
};

export const voiceApi = {
  /** Cloud transcription of recorded audio with the provider resolved at mic press. */
  transcribe: (
    audioBase64: string,
    mimeType: string,
    provider: "openai" | "gemini",
    model?: string,
    operationId?: string,
  ) => invoke<string>("voice:transcribe", audioBase64, mimeType, model, operationId, provider),
  /** Local-first provider resolution; main checks key presence and installed models. */
  resolveProvider: () => invoke<VoiceProviderResolution>("voice:resolveProvider"),
  cancelTranscription: (operationId: string) => invoke<void>("voice:transcribeCancel", operationId),
  /** On-device transcription: raw 16 kHz mono PCM16 samples + downloaded model id. */
  transcribeLocal: (pcm: ArrayBuffer, modelId: string, operationId: string) =>
    invoke<string>("voice:transcribeLocal", pcm, modelId, operationId),
  cancelLocalTranscription: (operationId: string) =>
    invoke<void>("voice:transcribeLocalCancel", operationId),
  /** Live text for an on-device model fast enough to decode while you speak; null otherwise. */
  /** `streaming`: the session decodes the dictation itself, so hand it off at stop instead of stopping it. */
  localLiveStart: (modelId: string) =>
    invoke<{ sessionId: string; streaming?: boolean } | null>("voice:localLiveStart", modelId),
  /** Native-order PCM16 samples captured since the last push. */
  localLivePush: (sessionId: string, pcm: ArrayBuffer) =>
    invoke<void>("voice:localLivePush", sessionId, pcm),
  localLiveStop: (sessionId: string) => invoke<void>("voice:localLiveStop", sessionId),
  streamStart: () => invoke<{ sessionId: string }>("voice:streamStart"),
  streamPush: (sessionId: string, pcmBase64: string) =>
    invoke<void>("voice:streamPush", sessionId, pcmBase64),
  streamFinish: (sessionId: string) => invoke<string>("voice:streamFinish", sessionId),
  streamCancel: (sessionId: string) => invoke<void>("voice:streamCancel", sessionId),
  /** On-device model lifecycle (loading → ready/failed, unloaded) from the speech host. */
  onState: (handler: (state: LocalSpeechState) => void) =>
    onNotification("localVoice:state", handler),
  onStreamText: (
    handler: (payload: { sessionId: string; committed: string; tentative: string }) => void,
  ) => onNotification("voice:stream-text", handler),
};

// ── Global dictation (pill + auto-paste) ──────────────────────────────
export const dictationApi = {
  /**
   * Pill reports the finished transcript to the main-process coordinator.
   * `capture` carries the recording length and, when History keeps it, the audio.
   */
  reportResult: (operationId: string, text: string, capture?: DictationCaptureReport) =>
    capture === undefined
      ? invoke<void>("dictation:result", operationId, text)
      : invoke<void>("dictation:result", operationId, text, capture),
  /** Pill reports a capture/transcription failure, with its capture report once audio exists. */
  reportError: (operationId: string, message: string, capture?: DictationCaptureReport) =>
    capture === undefined
      ? invoke<void>("dictation:error", operationId, message)
      : invoke<void>("dictation:error", operationId, message, capture),
  /** Pill Retry: a new operation id for re-transcribing the held audio, or null. */
  retry: (operationId: string) => invoke<string | null>("dictation:retry", operationId),
  /**
   * Pill reports finalization/consent/fallback progress for accurate UI and
   * diagnostics. `audioSeconds` (recording length) scales main's watchdog.
   */
  reportProgress: (
    operationId: string,
    progress: "finalizing" | "fallback-consent" | "fallback",
    audioSeconds?: number,
  ) =>
    audioSeconds === undefined
      ? invoke<void>("dictation:progress", operationId, progress)
      : invoke<void>("dictation:progress", operationId, progress, audioSeconds),
  /** Pill cancel button: discard the in-flight recording/transcription. */
  cancel: () => invoke<void>("dictation:cancel"),
  /** Pill renderer is mounted and subscribed to dictation state broadcasts. */
  ready: () => invoke<void>("dictation:ready"),
  /** Silence detector or UI asked to end capture without cancelling. */
  stopRecording: () => invoke<void>("dictation:stop"),
  /**
   * Settings: the Linux session and paste tools dictation will use, or null
   * off Linux. Untrusted shape: read it with `parseLinuxPasteStatus`.
   */
  linuxPasteStatus: () => invoke<unknown>("dictation:linuxPasteStatus"),
};

// ── Dictation History (Settings; main window only) ──────────────────────
export const dictationHistoryApi = {
  list: () => invoke<DictationHistoryItem[]>("dictation:historyList"),
  /** The saved recording for playback and conversion, or null when none was kept. */
  audio: (id: string) =>
    invoke<{ bytes: Uint8Array; mimeType: "audio/wav" | "audio/webm" } | null>(
      "dictation:historyAudio",
      id,
    ),
  /**
   * Re-transcribe with the provider resolved now and copy the text. A WebM
   * recording may come with a 16 kHz mono WAV decoded here for providers that
   * cannot take WebM.
   */
  retry: (id: string, decodedWav?: ArrayBuffer) =>
    decodedWav === undefined
      ? invoke<string>("dictation:historyRetry", id)
      : invoke<string>("dictation:historyRetry", id, decodedWav),
  star: (id: string, starred: boolean) => invoke<boolean>("dictation:historyStar", id, starred),
  remove: (id: string) => invoke<boolean>("dictation:historyDelete", id),
  clear: () => invoke<void>("dictation:historyClear"),
  onChanged: (handler: () => void) => onNotification("dictation:history-changed", handler),
};

/** On-device (sherpa-onnx / Parakeet) engine + model management. */
export const localVoiceApi = {
  status: () => invoke<EngineStatus>("localVoice:status"),
  /** Preload the on-device model so the first transcription starts faster. */
  warm: (modelId: string) => invoke<void>("localVoice:warm", modelId),
  listModels: () => invoke<LocalVoiceModel[]>("localModels:list"),
  downloadModel: (id: string) => invoke<void>("localModels:download", id),
  cancelDownload: (id: string) => invoke<boolean>("localModels:cancel", id),
  deleteModel: (id: string) => invoke<void>("localModels:delete", id),
};

export interface ModelDownloadProgress {
  id: string;
  downloaded: number;
  total: number;
  percentage: number;
  phase: "download" | "verify" | "extract";
}
