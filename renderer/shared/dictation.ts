// Global dictation state contract shared between the main-process coordinator
// (main/services/dictation.ts) and the transcribe pill renderer (renderer/pill/).

import type { VoiceProviderResolution } from "./voice-provider.js";

/** A provider resolution that is ready to record with. */
export type ReadyVoiceProvider = Extract<VoiceProviderResolution, { kind: "ready" }>;

/** States the coordinator broadcasts to the pill on "dictation:state". */
export type DictationState =
  /** Hotkey pressed while idle: pill should show and start recording. */
  | "recording"
  /** Hotkey pressed while recording: pill should stop, transcribe, then report. */
  | "stopping"
  /** Audio capture has stopped and the live stream is being finalized. */
  | "finalizing"
  /** Live returned no text; the user must approve a second paid Gemini request. */
  | "fallback-consent"
  /** Live finalization failed; the retained recording is being transcribed. */
  | "fallback"
  /** The transcript is complete and is being cleaned up or pasted. */
  | "delivering"
  /** Transcript was pasted into the focused text field. */
  | "pasted"
  /** Nothing editable was focused (or paste was unavailable): transcript is on the clipboard. */
  | "copied"
  /** Something failed (no speech, mic denied, transcription error). */
  | "error"
  /** Recording was cancelled: pill should discard and hide. */
  | "cancelled";

export interface DictationStatePayload {
  state: DictationState;
  /** Identifies one press/record/transcribe/deliver lifecycle. */
  operationId?: string;
  /** Human-readable detail for the "error" state. */
  message?: string;
  /** Why a completed transcript could not be pasted automatically. */
  reason?: DictationCopiedReason;
  /** "recording" only: the provider main resolved for this press, so the pill need not ask again. */
  voice?: ReadyVoiceProvider;
  /**
   * "recording" only: History is on and keeps these recordings, so the pill
   * reports the capture with every result and hands audio to main with an
   * error (`failed`) or with every result (`all`). Absent: History is off.
   */
  historyCapture?: "none" | "failed" | "all";
  /** "error" only: the failure was saved to History. */
  savedToHistory?: boolean;
  /** "error" only: the pill still holds this operation's audio and may offer Retry. */
  retryable?: boolean;
}

/**
 * Why a finished transcript was left on the clipboard. "secure-input" means
 * macOS Secure Event Input (a password field, a terminal's Secure Keyboard
 * Entry) would have swallowed the synthetic paste keystroke.
 */
export type DictationCopiedReason = "accessibility-required" | "paste-unavailable" | "secure-input";

export type DictationProgress = "finalizing" | "fallback-consent" | "fallback";
