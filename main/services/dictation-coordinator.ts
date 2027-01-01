import type {
  DictationProgress,
  DictationStatePayload,
  ReadyVoiceProvider,
} from "../../renderer/shared/dictation.js";
import {
  HYBRID_TAP_THRESHOLD_MS,
  type DictationActivationMode,
} from "../../renderer/shared/dictation-preferences.js";
import {
  MAX_TIMER_DELAY_MS,
  transcriptionBudgetMs,
} from "../../renderer/lib/dictation-operation-gate.js";
import { randomUUID } from "node:crypto";
import { reportAnalyticsEvent } from "./analytics/analytics-report.js";
import type { PasteDeliveryResult, PasteOutcome } from "./dictation-paste.js";
import {
  dictationHistoryCapture,
  type DictationHistoryPolicy,
} from "../../renderer/shared/dictation-history.js";
import {
  parseDictationCapture,
  type DictationHistoryRecord,
  type ParsedDictationCapture,
} from "./dictation-history-core.js";
import { settingsPathLabel } from "../../renderer/shared/settings-section.js";

export type DictationStage = "idle" | "starting" | "recording" | "transcribing" | "delivering";

export interface DictationCoordinatorDeps {
  /** Resolves true when this show created a new renderer document. */
  showPill: () => Promise<boolean>;
  /** Loads the pill hidden ahead of the first press; resolves true when it created a new renderer document. */
  preparePill?: () => Promise<boolean>;
  hidePill: () => void;
  destroyPill: () => void;
  broadcast: (payload: DictationStatePayload) => void;
  paste: (text: string) => Promise<PasteOutcome | PasteDeliveryResult>;
  setTimer: (callback: () => void, delayMs: number) => NodeJS.Timeout;
  clearTimer: (timer: NodeJS.Timeout) => void;
  logError: (message: string, error: unknown) => void;
  now?: () => number;
  isHoldToTalk?: () => boolean | Promise<boolean>;
  /** Preferred over isHoldToTalk; `hybrid` treats a quick tap as toggle and a hold as push-to-talk. */
  getActivationMode?: () => DictationActivationMode | Promise<DictationActivationMode>;
  /**
   * Local-first provider check before the microphone opens. A failure shows its
   * setup message and never starts recording or warms a model.
   */
  resolveVoice?: () => Promise<VoiceResolutionCheck>;
  /** Best-effort preload of the transcription model when a recording starts. */
  warmUp?: () => void | Promise<void>;
  /**
   * Starts delivery checks (the macOS Secure Input probe) when capture stops,
   * so they finish while the audio is transcribed. Best effort, never awaited.
   */
  prepareDelivery?: () => void;
  /** One record per delivered dictation, for the latency log. */
  onTiming?: (timing: DictationTiming) => void;
  /** User dictionary applied to the final transcript before delivery. */
  applyDictionary?: (text: string) => string | Promise<string>;
  /** Optional polish after STT; must return the original text on failure. */
  cleanupTranscript?: (text: string) => Promise<string>;
  shouldCleanup?: () => boolean | Promise<boolean>;
  /** Desktop-owned release subscription; no global key polling. */
  startReleaseWatch?: (onRelease: () => void, onFailed: () => void) => (() => void) | null;
  getHoldKeyCode?: () => number | null | Promise<number | null>;
  startHoldWatch?: (
    keyCode: number,
    onRelease: () => void,
    onFailed?: () => void,
  ) => (() => void) | null | undefined;
  /** History settings, read once per press. Absent or failing: nothing is recorded. */
  getHistoryPolicy?: () => DictationHistoryPolicy | Promise<DictationHistoryPolicy>;
  /**
   * Saves one finished or failed dictation. Called after delivery and never
   * awaited, so a slow or failing write cannot hold back a paste.
   */
  /** Resolves false (or rejects) when the entry was not written, e.g. History is off. */
  recordHistory?: (record: DictationHistoryRecord) => boolean | void | Promise<boolean | void>;
  createHistoryId?: () => string;
}

export type VoiceResolutionCheck =
  | { ok: true; voice?: ReadyVoiceProvider }
  | { ok: false; message: string };

/** Milliseconds spent in each stage of one delivered dictation. */
export interface DictationTiming {
  operationId: string;
  /** Hotkey press until the pill was told to record (provider check, pill load). */
  startMs: number;
  /** Recording until the user stopped. */
  speechMs: number;
  /** Stop until the pill reported the transcript (stop tail, decode, IPC). */
  transcribeMs: number;
  /** Transcript until it was pasted or copied (cleanup, dictionary, paste). */
  deliverMs: number;
  outcome: PasteOutcome;
}

export const VOICE_CHECK_FAILED_MESSAGE = `Aiden couldn't check your voice setup. Open ${settingsPathLabel("voice")} and try again.`;

const RESULT_HIDE_DELAY_MS = 1_200;
// The pill window cannot take focus, so an error is readable only while it is
// on screen. Hold it long enough to read: a floor for short notices, plus
// roughly reading speed for longer guidance, capped so it never lingers.
const ERROR_HIDE_MIN_MS = 4_000;
const ERROR_HIDE_MAX_MS = 10_000;
const ERROR_HIDE_MS_PER_CHARACTER = 60;

export function errorHideDelayMs(message: string): number {
  return Math.min(
    ERROR_HIDE_MAX_MS,
    Math.max(ERROR_HIDE_MIN_MS, message.length * ERROR_HIDE_MS_PER_CHARACTER),
  );
}
export const WARNING_HIDE_DELAY_MS = 4_000;
/** A failure the pill can retry stays up long enough to reach the Retry button. */
export const RETRYABLE_ERROR_HIDE_MS = 10_000;
const MAX_TRANSCRIPT_LENGTH = 100_000;
export const HOLD_RELEASE_GRACE_MS = 50;
// Armed when recording stops, before the audio length is known. The audio-scaled
// fence replaces it at finalize, so a long on-device recording is not preempted.
export const TRANSCRIPTION_WATCHDOG_MS = 135_000;
const WATCHDOG_HEADROOM_MS = 10_000;
/** How long a failure waits for its History write before saying nothing was saved. */
export const HISTORY_ACK_TIMEOUT_MS = 3_000;

/**
 * The last-resort fence must outlast the renderer's own audio-scaled budget
 * for either provider, so it takes the longer of the on-device and cloud
 * budgets: long cloud recordings are chunked and may outrun the local floor.
 */
export function transcriptionWatchdogMs(audioSeconds?: number): number {
  const budget = Math.max(
    transcriptionBudgetMs("local", audioSeconds),
    transcriptionBudgetMs("cloud", audioSeconds),
  );
  return Math.min(MAX_TIMER_DELAY_MS, budget + WATCHDOG_HEADROOM_MS);
}

/**
 * Serialized dictation lifecycle. Every external event enters the same queue,
 * so cold-window startup, duplicate ready messages, delivery, and a new hotkey
 * can never overtake one another.
 */
export class DictationCoordinator {
  private stage: DictationStage = "idle";
  private pillReady = false;
  private hideTimer: NodeJS.Timeout | null = null;
  private releaseTimer: NodeJS.Timeout | null = null;
  private watchdogTimer: NodeJS.Timeout | null = null;
  private queue: Promise<void> = Promise.resolve();
  private disposed = false;
  /** Whether releasing the shortcut stops this operation (hold, or hybrid until a tap latches it). */
  private holdToTalk = false;
  private mode: DictationActivationMode = "toggle";
  private pressedAt = 0;
  private holdKeyCode: number | null = null;
  private holdWatchActive = false;
  private pendingRelease = false;
  private operationSequence = 0;
  private operationId: string | null = null;
  private stopHoldWatch: (() => void) | null = null;
  /** A setup error a freshly created pill missed because it was not subscribed yet. */
  private replayOnReady: DictationStatePayload | null = null;
  /** The provider this operation's press resolved, passed to the pill with "recording". */
  private voice: ReadyVoiceProvider | undefined;
  private recordingAt = 0;
  private stoppedAt = 0;
  /** History settings frozen at this operation's press; null records nothing. */
  private historyPolicy: DictationHistoryPolicy | null = null;
  /** The History entry this operation replaces (a pill retry of a saved failure). */
  private historyEntryId: string | null = null;
  /** The last failure the pill may retry with the audio it still holds. */
  private lastFailure: {
    operationId: string;
    entryId: string;
    voice: ReadyVoiceProvider | undefined;
    durationSeconds: number;
  } | null = null;

  constructor(private readonly deps: DictationCoordinatorDeps) {}

  get currentStage(): DictationStage {
    return this.stage;
  }

  get currentOperationId(): string | null {
    return this.operationId;
  }

  /** Activation mode frozen for the current (or most recent) operation. */
  get currentMode(): DictationActivationMode {
    return this.mode;
  }

  private now(): number {
    return (this.deps.now ?? Date.now)();
  }

  private broadcastRecording(message?: string): void {
    const historyCapture =
      this.historyEnabled() && this.historyPolicy
        ? dictationHistoryCapture(this.historyPolicy)
        : undefined;
    this.deps.broadcast({
      state: "recording",
      operationId: this.operationId ?? undefined,
      ...(message ? { message } : {}),
      ...(this.voice ? { voice: this.voice } : {}),
      ...(historyCapture ? { historyCapture } : {}),
    });
  }

  private async loadHistoryPolicy(): Promise<DictationHistoryPolicy | null> {
    if (!this.deps.getHistoryPolicy || !this.deps.recordHistory) return null;
    try {
      return await this.deps.getHistoryPolicy();
    } catch (error) {
      this.deps.logError("Could not read dictation history settings.", error);
      return null;
    }
  }

  /** Whether this operation's result or failure goes to History. */
  private historyEnabled(): boolean {
    return Boolean(
      this.deps.recordHistory &&
      this.voice &&
      this.historyPolicy &&
      this.historyPolicy.retention !== "off",
    );
  }

  /**
   * Hand one record to History. Returns the entry id and whether the write
   * committed (callers that must not wait, such as a paste, ignore it), or
   * null when History does not take this operation.
   */
  private saveHistory(
    entry: Omit<
      DictationHistoryRecord,
      "id" | "provider" | "modelId" | "durationSeconds" | "audio"
    >,
    capture: ParsedDictationCapture | undefined,
  ): { id: string; committed: Promise<boolean> } | null {
    const voice = this.voice;
    const entryId = this.historyEntryId;
    this.historyEntryId = null;
    const recordHistory = this.deps.recordHistory;
    if (!this.historyEnabled() || !voice || !recordHistory) return null;
    const id = entryId ?? this.newHistoryId();
    const record: DictationHistoryRecord = {
      ...entry,
      id,
      provider: voice.provider,
      durationSeconds: capture?.durationSeconds ?? 0,
      ...(voice.provider === "local"
        ? { modelId: voice.modelId }
        : capture?.modelId
          ? { modelId: capture.modelId }
          : {}),
      ...(capture?.audio ? { audio: capture.audio } : {}),
    };
    let committed: Promise<boolean>;
    try {
      committed = Promise.resolve(recordHistory(record)).then(
        (written) => written !== false,
        (error: unknown) => {
          this.deps.logError("Could not save the dictation to History.", error);
          return false;
        },
      );
    } catch (error) {
      this.deps.logError("Could not save the dictation to History.", error);
      return null;
    }
    return { id, committed };
  }

  /** A History write that has not settled in a few seconds counts as not saved. */
  private historyCommitted(committed: Promise<boolean>): Promise<boolean> {
    return new Promise((resolve) => {
      const timer = this.deps.setTimer(() => resolve(false), HISTORY_ACK_TIMEOUT_MS);
      void committed.then((written) => {
        this.deps.clearTimer(timer);
        resolve(written);
      });
    });
  }

  private newHistoryId(): string {
    try {
      return (this.deps.createHistoryId ?? randomUUID)();
    } catch {
      return randomUUID();
    }
  }

  /** Hybrid only: the shortcut stopped being watched, so behave as a latched toggle. */
  private latchHybridToggle(): boolean {
    if (this.mode !== "hybrid") return false;
    this.holdToTalk = false;
    if (this.stage === "recording") this.broadcastRecording("Press the shortcut again to stop.");
    return true;
  }

  private enqueue(operation: () => Promise<void> | void): Promise<void> {
    const pending = this.queue.then(async () => {
      if (!this.disposed) await operation();
    });
    this.queue = pending.catch((error) => {
      this.deps.logError("Dictation coordinator operation failed.", error);
    });
    return pending;
  }

  private clearHideTimer(): void {
    if (!this.hideTimer) return;
    this.deps.clearTimer(this.hideTimer);
    this.hideTimer = null;
  }

  private clearReleaseTimer(): void {
    if (!this.releaseTimer) return;
    this.deps.clearTimer(this.releaseTimer);
    this.releaseTimer = null;
  }

  private clearWatchdogTimer(): void {
    if (!this.watchdogTimer) return;
    this.deps.clearTimer(this.watchdogTimer);
    this.watchdogTimer = null;
  }

  private armWatchdog(delayMs: number = TRANSCRIPTION_WATCHDOG_MS): void {
    this.clearWatchdogTimer();
    const operationId = this.operationId;
    if (!operationId) return;
    this.watchdogTimer = this.deps.setTimer(() => {
      this.watchdogTimer = null;
      void this.enqueue(() => {
        if (this.stage !== "transcribing" || this.operationId !== operationId) return;
        this.stage = "idle";
        this.operationId = null;
        this.broadcastError(
          operationId,
          "Transcription took too long. Your recording was stopped safely; try again.",
        );
      });
    }, delayMs);
  }

  private endHoldWatch(): void {
    this.stopHoldWatch?.();
    this.stopHoldWatch = null;
    this.holdWatchActive = false;
  }

  private beginHoldWatch(): void {
    this.endHoldWatch();
    if (!this.holdToTalk) return;
    const operationId = this.operationId;
    if (this.deps.startReleaseWatch) {
      try {
        const stop = this.deps.startReleaseWatch(
          () => {
            void this.release(operationId);
          },
          () => {
            void this.release(operationId);
          },
        );
        this.stopHoldWatch = stop;
        this.holdWatchActive = typeof stop === "function";
      } catch (error) {
        this.deps.logError("Could not subscribe to desktop shortcut release.", error);
        this.holdWatchActive = false;
      }
      return;
    }
    if (this.holdKeyCode === null || !this.deps.startHoldWatch) {
      this.latchHybridToggle();
      return;
    }
    try {
      const stop = this.deps.startHoldWatch(
        this.holdKeyCode,
        () => {
          void this.release();
        },
        () => {
          this.holdWatchActive = false;
          this.stopHoldWatch = null;
          if (this.latchHybridToggle()) return;
          this.broadcastRecording("Release monitoring unavailable — press again to stop.");
        },
      );
      if (typeof stop !== "function") {
        if (this.latchHybridToggle()) return;
        this.broadcastRecording("Release monitoring unavailable — press again to stop.");
        return;
      }
      this.stopHoldWatch = stop;
      this.holdWatchActive = true;
    } catch (error) {
      this.holdWatchActive = false;
      this.deps.logError("Could not watch the dictation shortcut for release.", error);
      if (this.latchHybridToggle()) return;
      this.broadcastRecording("Release monitoring unavailable — press again to stop.");
    }
  }

  private watchesFromPress(): boolean {
    return Boolean(this.deps.startReleaseWatch) || this.mode === "hybrid";
  }

  private startWarmUp(): void {
    if (!this.deps.warmUp) return;
    try {
      void Promise.resolve(this.deps.warmUp()).catch((error: unknown) => {
        this.deps.logError("Could not warm up the transcription model.", error);
      });
    } catch (error) {
      this.deps.logError("Could not warm up the transcription model.", error);
    }
  }

  private broadcastError(operationId: DictationStatePayload["operationId"], message: string): void {
    this.deps.broadcast({ state: "error", operationId, message });
    this.scheduleHide(errorHideDelayMs(message));
  }

  private scheduleHide(delayMs: number): void {
    this.clearHideTimer();
    this.hideTimer = this.deps.setTimer(() => {
      this.hideTimer = null;
      if (this.stage === "idle") this.deps.hidePill();
    }, delayMs);
  }

  private async refreshHoldMode(): Promise<void> {
    if (this.deps.getActivationMode) {
      const mode = await this.deps.getActivationMode();
      this.mode = mode === "hold" || mode === "hybrid" ? mode : "toggle";
    } else {
      this.mode = (await this.deps.isHoldToTalk?.()) === true ? "hold" : "toggle";
    }
    this.holdToTalk = this.mode !== "toggle";
    const code = await this.deps.getHoldKeyCode?.();
    this.holdKeyCode = typeof code === "number" ? code : null;
  }

  private stopIfRecording(): void {
    if (this.stage !== "recording") return;
    this.endHoldWatch();
    this.stage = "transcribing";
    this.stoppedAt = this.now();
    this.deps.broadcast({ state: "stopping", operationId: this.operationId ?? undefined });
    this.armWatchdog();
    this.startDeliveryChecks();
  }

  private startDeliveryChecks(): void {
    try {
      this.deps.prepareDelivery?.();
    } catch (error) {
      this.deps.logError("Could not prepare dictation delivery.", error);
    }
  }

  private markRecording(): void {
    this.stage = "recording";
    this.recordingAt = this.now();
    this.broadcastRecording(
      this.mode === "hybrid" && !this.holdToTalk ? "Press the shortcut again to stop." : undefined,
    );
  }

  /** Hotkey press. Toggle mode starts/stops; hold mode starts, ignores down-repeats, and stops once release is in flight. */
  press(): Promise<void> {
    // Stamp the physical press now, not when the queue reaches it, so a
    // hybrid tap is measured from the user's key-down.
    const pressedAt = this.now();
    return this.enqueue(async () => {
      this.clearHideTimer();
      this.clearReleaseTimer();
      if (this.stage === "idle") {
        this.replayOnReady = null;
        this.voice = undefined;
        this.lastFailure = null;
        this.historyEntryId = null;
        // Freeze the activation behavior for this operation. A Settings edit
        // takes effect on the next recording, never halfway through this one.
        await this.refreshHoldMode();
        if (this.disposed) return;
        this.historyPolicy = await this.loadHistoryPolicy();
        if (this.disposed) return;
        this.pendingRelease = false;
        this.pressedAt = pressedAt;
        this.operationSequence += 1;
        this.operationId = `${this.now()}-${this.operationSequence}`;
        // Hybrid must observe the key-up from the start to tell a tap from a
        // hold; plain hold keeps watching only once capture is live. Start it
        // before the provider check so a slow check cannot delay the key-up.
        if (this.watchesFromPress()) this.beginHoldWatch();
        // No usable provider: explain the setup step instead of opening the
        // microphone or warming a model.
        const check = await this.checkVoice();
        if (this.disposed) {
          this.endHoldWatch();
          return;
        }
        if (!check.ok) {
          this.endHoldWatch();
          await this.showSetupError(check.message);
          return;
        }
        this.voice = check.voice;
        this.stage = "starting";
        this.startWarmUp();
        try {
          const created = await this.deps.showPill();
          if (created) this.pillReady = false;
        } catch (error) {
          this.endHoldWatch();
          this.stage = "idle";
          this.operationId = null;
          this.deps.logError("Could not show the dictation pill.", error);
          return;
        }
        if (this.stage === "starting" && this.pillReady) {
          this.markRecording();
          if (!this.watchesFromPress()) this.beginHoldWatch();
          if (this.pendingRelease) this.stopIfRecording();
        }
        return;
      }
      if (this.stage === "starting") {
        // Hybrid watches the key from the first press, so a press while it is
        // still held is an OS repeat, not a stop request.
        if (this.mode === "hybrid" && this.holdToTalk && this.holdWatchActive) return;
        // A toggle-mode second press and a hold-mode release can arrive while
        // permission/settings/microphone startup is still in flight. Latch it
        // so the first recorder frame cannot outlive the user's stop action.
        this.pendingRelease = true;
        return;
      }
      if (this.stage === "recording") {
        if (this.holdToTalk && this.holdWatchActive) return;
        this.stopIfRecording();
        return;
      }
      if (this.stage === "transcribing") {
        const operationId = this.operationId ?? undefined;
        this.stage = "idle";
        this.operationId = null;
        this.pendingRelease = false;
        this.clearWatchdogTimer();
        this.endHoldWatch();
        this.deps.broadcast({ state: "cancelled", operationId });
        this.deps.hidePill();
      }
      // Delivery is intentionally serialized. The queued press begins a new
      // recording only after the previous transcript has finished delivery.
    });
  }

  private async checkVoice(): Promise<VoiceResolutionCheck> {
    if (!this.deps.resolveVoice) return { ok: true };
    try {
      return await this.deps.resolveVoice();
    } catch (error) {
      this.deps.logError("Could not resolve the voice provider.", error);
      return { ok: false, message: VOICE_CHECK_FAILED_MESSAGE };
    }
  }

  private async showSetupError(message: string): Promise<void> {
    const operationId = this.operationId ?? undefined;
    try {
      const created = await this.deps.showPill();
      if (created) this.pillReady = false;
    } catch (error) {
      this.deps.logError("Could not show the dictation pill.", error);
    }
    this.stage = "idle";
    this.operationId = null;
    this.broadcastError(operationId, message);
    // A cold pill subscribes only after it loads; replay the message then.
    if (!this.pillReady) this.replayOnReady = { state: "error", operationId, message };
  }

  /** Hold-to-talk key-up, with a short grace so OS repeats do not cut capture. */
  release(expectedOperationId?: string | null): Promise<void> {
    const releasedAt = this.now();
    return this.enqueue(async () => {
      if (expectedOperationId !== undefined && expectedOperationId !== this.operationId) return;
      if (!this.holdToTalk) return;
      if (
        this.mode === "hybrid" &&
        (this.stage === "starting" || this.stage === "recording") &&
        releasedAt - this.pressedAt < HYBRID_TAP_THRESHOLD_MS
      ) {
        // A tap: keep recording until the next press, exactly like toggle.
        this.endHoldWatch();
        this.holdToTalk = false;
        return;
      }
      if (this.stage === "starting") {
        this.pendingRelease = true;
        return;
      }
      if (this.stage !== "recording") return;
      this.clearReleaseTimer();
      // End the key watch before the grace window so a re-press can still
      // stop recording. Leaving the watch "active" would ignore that press
      // after this timer is cancelled.
      this.endHoldWatch();
      this.releaseTimer = this.deps.setTimer(() => {
        this.releaseTimer = null;
        void this.enqueue(() => {
          if (this.holdToTalk) this.stopIfRecording();
        });
      }, HOLD_RELEASE_GRACE_MS);
    });
  }

  /** Silence detector or explicit stop while recording. */
  stopRecording(): Promise<void> {
    return this.enqueue(() => {
      this.clearReleaseTimer();
      this.stopIfRecording();
    });
  }

  /**
   * Load the hidden pill before the first press. Queued like every other event,
   * so the new renderer's ready signal always lands after this marks it unready.
   */
  prepare(): Promise<void> {
    return this.enqueue(async () => {
      if (this.stage !== "idle" || !this.deps.preparePill) return;
      try {
        if (await this.deps.preparePill()) this.pillReady = false;
      } catch (error) {
        this.deps.logError("Could not prepare the dictation pill.", error);
      }
    });
  }

  ready(): Promise<void> {
    return this.enqueue(() => {
      this.pillReady = true;
      const replay = this.replayOnReady;
      this.replayOnReady = null;
      if (replay && this.stage === "idle" && replay.message) {
        this.broadcastError(replay.operationId, replay.message);
        return;
      }
      if (this.stage === "starting") {
        this.markRecording();
        if (!this.watchesFromPress()) this.beginHoldWatch();
        if (this.pendingRelease) this.stopIfRecording();
      }
    });
  }

  /** `audioSeconds` (recording length) lets long on-device clips extend the watchdog. */
  progress(value: unknown, operationId?: unknown, audioSeconds?: unknown): Promise<void> {
    return this.enqueue(() => {
      if (
        this.stage !== "transcribing" ||
        typeof operationId !== "string" ||
        operationId !== this.operationId ||
        (value !== "finalizing" && value !== "fallback-consent" && value !== "fallback")
      ) {
        return;
      }
      if (typeof audioSeconds === "number" && Number.isFinite(audioSeconds) && audioSeconds >= 0) {
        this.armWatchdog(transcriptionWatchdogMs(audioSeconds));
      }
      this.deps.broadcast({ state: value as DictationProgress, operationId });
    });
  }

  /** `capture` is the pill's untrusted capture report (duration, model, and audio when History keeps it). */
  result(value: unknown, operationId?: unknown, capture?: unknown): Promise<void> {
    return this.enqueue(async () => {
      if (
        this.stage !== "transcribing" ||
        typeof operationId !== "string" ||
        operationId !== this.operationId
      )
        return;
      this.clearWatchdogTimer();
      this.stage = "delivering";
      const resultAt = this.now();
      this.deps.broadcast({ state: "delivering", operationId });
      this.endHoldWatch();
      this.pendingRelease = false;
      try {
        let transcript =
          typeof value === "string" ? value.trim().slice(0, MAX_TRANSCRIPT_LENGTH) : "";
        if (!transcript) {
          // Nothing was said: not a dictation worth keeping in History.
          this.historyEntryId = null;
          this.stage = "idle";
          this.operationId = null;
          this.broadcastError(operationId, "No speech detected.");
          return;
        }
        const rawTranscript = transcript;
        // A long transcription outlives the probe started at stop; refresh it
        // alongside cleanup instead of after it.
        this.startDeliveryChecks();
        try {
          if ((await this.deps.shouldCleanup?.()) === true && this.deps.cleanupTranscript) {
            const cleaned = (await this.deps.cleanupTranscript(transcript)).trim();
            if (cleaned) transcript = cleaned.slice(0, MAX_TRANSCRIPT_LENGTH);
          }
        } catch (error) {
          this.deps.logError("Dictation cleanup failed; using the original transcript.", error);
        }
        if (this.deps.applyDictionary) {
          try {
            const corrected = (await this.deps.applyDictionary(transcript)).trim();
            if (corrected) transcript = corrected.slice(0, MAX_TRANSCRIPT_LENGTH);
          } catch (error) {
            this.deps.logError(
              "Dictation dictionary failed; using the unmodified transcript.",
              error,
            );
          }
        }
        const pasteResult = await this.deps.paste(transcript);
        const outcome = typeof pasteResult === "string" ? pasteResult : pasteResult.outcome;
        const reason = typeof pasteResult === "string" ? undefined : pasteResult.reason;
        this.stage = "idle";
        this.operationId = null;
        if (this.voice) {
          reportAnalyticsEvent("voice_used", {
            mode: "dictation",
            engine: this.voice.provider === "local" ? "local" : "cloud",
          });
        }
        this.reportTiming(operationId, resultAt, outcome);
        this.deps.broadcast({
          state: outcome,
          operationId,
          reason,
          message: typeof pasteResult === "string" ? undefined : pasteResult.message,
        });
        // A Secure Input warning explains a manual next step; keep it readable.
        this.scheduleHide(reason === "secure-input" ? WARNING_HIDE_DELAY_MS : RESULT_HIDE_DELAY_MS);
        // Delivered first; History is written in the background afterwards.
        this.saveHistory(
          { status: "completed", text: transcript, rawText: rawTranscript, outcome },
          parseDictationCapture(capture),
        );
      } catch (error) {
        this.stage = "idle";
        this.operationId = null;
        this.deps.logError("Dictation delivery failed.", error);
        const message =
          error instanceof Error && error.message.trim()
            ? error.message.trim()
            : "Dictation failed.";
        this.broadcastError(operationId, message);
        const words = typeof value === "string" ? value.trim().slice(0, MAX_TRANSCRIPT_LENGTH) : "";
        this.saveHistory(
          { status: "failed", text: "", ...(words ? { rawText: words } : {}), error: message },
          parseDictationCapture(capture),
        );
      }
    });
  }

  private reportTiming(operationId: string, resultAt: number, outcome: PasteOutcome): void {
    if (!this.deps.onTiming) return;
    try {
      this.deps.onTiming({
        operationId,
        startMs: Math.max(0, this.recordingAt - this.pressedAt),
        speechMs: Math.max(0, this.stoppedAt - this.recordingAt),
        transcribeMs: Math.max(0, resultAt - this.stoppedAt),
        deliverMs: Math.max(0, this.now() - resultAt),
        outcome,
      });
    } catch (error) {
      this.deps.logError("Could not record dictation timing.", error);
    }
  }

  /**
   * `capture` is the pill's untrusted capture report. A failure with captured
   * audio is saved to History and may be retried from the pill; one before any
   * audio (no microphone, no provider) is neither.
   */
  error(value: unknown, operationId?: unknown, capture?: unknown): Promise<void> {
    return this.enqueue(async () => {
      if (
        this.stage === "idle" ||
        typeof operationId !== "string" ||
        operationId !== this.operationId
      )
        return;
      this.clearWatchdogTimer();
      this.stage = "idle";
      this.operationId = null;
      this.pendingRelease = false;
      this.endHoldWatch();
      const message =
        typeof value === "string" && value.trim() ? value.trim() : "Dictation failed.";
      const parsed = parseDictationCapture(capture);
      if (!parsed || parsed.durationSeconds <= 0) {
        this.historyEntryId = null;
        this.broadcastError(operationId, message);
        return;
      }
      const voice = this.voice;
      const saved = this.saveHistory({ status: "failed", text: "", error: message }, parsed);
      // Say "Saved to History" only once the entry is written; nothing is
      // pasted on this path, so waiting for the write holds nothing back.
      const savedToHistory = saved ? await this.historyCommitted(saved.committed) : false;
      this.lastFailure = {
        operationId,
        entryId: saved?.id ?? this.newHistoryId(),
        voice,
        durationSeconds: parsed.durationSeconds,
      };
      this.deps.broadcast({
        state: "error",
        operationId,
        message,
        retryable: true,
        ...(savedToHistory ? { savedToHistory: true } : {}),
      });
      this.scheduleHide(Math.max(RETRYABLE_ERROR_HIDE_MS, errorHideDelayMs(message)));
    });
  }

  /**
   * The pill's Retry after a failure it still holds audio for. Starts a new
   * operation in the transcribing stage, so the result is delivered (pasted)
   * like any dictation and updates the same History entry. Resolves the new
   * operation id, or null when that failure can no longer be retried.
   */
  retry(previousOperationId: unknown): Promise<string | null> {
    let started: string | null = null;
    return this.enqueue(() => {
      const failure = this.lastFailure;
      if (this.stage !== "idle" || !failure || failure.operationId !== previousOperationId) return;
      this.lastFailure = null;
      this.clearHideTimer();
      this.clearReleaseTimer();
      this.endHoldWatch();
      this.holdToTalk = false;
      this.pendingRelease = false;
      this.replayOnReady = null;
      this.voice = failure.voice;
      this.historyEntryId = failure.entryId;
      this.operationSequence += 1;
      this.operationId = `${this.now()}-${this.operationSequence}`;
      this.pressedAt = this.now();
      this.recordingAt = this.pressedAt;
      this.stoppedAt = this.pressedAt;
      this.stage = "transcribing";
      this.armWatchdog(transcriptionWatchdogMs(failure.durationSeconds));
      this.startDeliveryChecks();
      this.deps.broadcast({ state: "finalizing", operationId: this.operationId });
      started = this.operationId;
    }).then(() => started);
  }

  cancel(): Promise<void> {
    return this.enqueue(() => {
      if (this.stage === "idle") {
        // Dismissing a retryable error hides the pill now instead of waiting.
        if (!this.lastFailure) return;
        this.lastFailure = null;
        this.clearHideTimer();
        this.deps.hidePill();
        return;
      }
      const operationId = this.operationId ?? undefined;
      this.stage = "idle";
      this.operationId = null;
      this.pendingRelease = false;
      this.clearHideTimer();
      this.clearReleaseTimer();
      this.clearWatchdogTimer();
      this.endHoldWatch();
      this.deps.broadcast({ state: "cancelled", operationId });
      this.deps.hidePill();
    });
  }

  dispose(): void {
    this.disposed = true;
    this.clearHideTimer();
    this.clearReleaseTimer();
    this.clearWatchdogTimer();
    this.endHoldWatch();
    this.stage = "idle";
    this.deps.destroyPill();
  }
}
