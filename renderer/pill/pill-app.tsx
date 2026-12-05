// Floating dictation pill. While the global dictation hotkey is toggled on,
// this window records microphone audio, transcribes it through the shared
// voice pipeline (voice-recorder-core), and reports the transcript to the
// main-process coordinator — which pastes it into the focused app or leaves
// it on the clipboard.

import * as React from "react";
import { Check, X } from "lucide-react";
import { AidenActivityMark } from "../components/aiden-activity-mark";
import { Button, Text } from "../components/ui";
import { PillCopiedNotice, type PillCopiedNoticeProps } from "./pill-copied-notice";
import {
  APPEARANCE_CHANGE_EVENT,
  prefersReducedMotion,
  readCurrentAppearance,
} from "../lib/appearance-runtime";
import { PillErrorNotice } from "./pill-error-notice";
import { onNotification } from "../lib/ipc-bridge";
import { pauseWhenUnseen } from "../lib/offscreen-pause";
import { dictationApi, settingsApi, voiceApi } from "../lib/ipc-voice";
import type { SlowModelLoadNotice } from "../lib/slow-model-load";
import { useSlowModelLoad } from "../lib/use-slow-model-load";
import { voiceSetupMessage } from "../shared/voice-provider";
import type { DictationStatePayload, ReadyVoiceProvider } from "../shared/dictation";
import {
  ensureMicrophoneAccess,
  microphoneCaptureErrorMessage,
  MICROPHONE_PERMISSION_OFF_MESSAGE,
  cancelTranscription,
  transcribeBlob,
  transcribePcm16,
} from "../lib/voice-recorder-core";
import {
  DictationDeadline,
  DictationOperationGate,
  recoverCommittedLiveTranscript,
  transcriptionBudgetMs,
  voiceErrorMessage,
} from "../lib/dictation-operation-gate";
import { analyserRms, SilenceStopDetector } from "../lib/dictation-vad";
import { playDictationCue } from "../lib/dictation-sounds";
import {
  scheduleRecorderStopWithTail,
  startChunkedMediaRecorder,
} from "../lib/media-recorder-stop";
import { startPillAppearanceSync } from "../lib/pill-appearance";
import { createVoiceRecorder, PcmRecorder, recorderStopTailMs } from "../lib/pcm-recorder";
import { CLOUD_MAX_RECORDING_MS } from "../lib/cloud-transcription-chunks";
import { GeminiLiveCapture, type LiveTranscriptSnapshot } from "../lib/live-pcm-capture";
import { LocalLivePreview } from "../lib/local-live-preview";
import { LiveTranscriptTail } from "./live-transcript-tail";
import { resolveCloudVoiceModel, shouldUseGeminiLiveTranscription } from "../shared/voice-models";
import { GeminiRecordedRetryConsent, needsGeminiRecordedRetry } from "../lib/gemini-recorded-retry";
import {
  DICTATION_HISTORY_MAX_AUDIO_UPLOAD_BYTES,
  shouldSendDictationAudio,
  type DictationCaptureReport,
  type DictationHistoryAudioPolicy,
} from "../shared/dictation-history";
import { encodeMonoInt16Wav } from "../lib/wav-audio";

type Phase =
  | "idle"
  | "recording"
  | "finalizing"
  | "fallback-consent"
  | "fallback"
  | "delivering"
  | "pasted"
  | "copied"
  | "error";

const WAVEFORM_BARS = 9;
const WAVEFORM_MIN_PX = 4;
const WAVEFORM_MAX_PX = 22;
const WAVEFORM_MIN_SCALE = Number((WAVEFORM_MIN_PX / WAVEFORM_MAX_PX).toFixed(2));
const PILL_FONT_MIN_PX = 12;
const PILL_FONT_MAX_PX = 15;

function readClampedPillFontSize(): number {
  const configured = readCurrentAppearance()?.uiFontSize ?? 14;
  return Math.min(PILL_FONT_MAX_PX, Math.max(PILL_FONT_MIN_PX, configured));
}

function useClampedPillFontSize(): number {
  const [size, setSize] = React.useState(readClampedPillFontSize);
  React.useEffect(() => {
    const sync = () => setSize(readClampedPillFontSize());
    sync();
    window.addEventListener(APPEARANCE_CHANGE_EVENT, sync);
    return () => window.removeEventListener(APPEARANCE_CHANGE_EVENT, sync);
  }, []);
  return size;
}

interface ActiveRecording {
  operationId: string;
  /** On-device capture records raw 16 kHz PCM; cloud providers take a MediaRecorder file. */
  recorder: MediaRecorder | PcmRecorder;
  stream: MediaStream;
  chunks: Blob[];
  audioContext: AudioContext;
  analyser: AnalyserNode;
  cancelled: boolean;
  transcriptionController: AbortController;
  liveStart?: Promise<GeminiLiveCapture | undefined>;
  /** Live words from an on-device model fast enough to decode while you speak. */
  localPreview?: LocalLivePreview;
  batchOperationId?: string;
  batchProvider?: "openai" | "gemini" | "local";
  /** performance.now() when capture started; sizes the transcription budget. */
  startedAt: number;
  /** Shows "Loading model…" when an on-device load outlasts the grace period. */
  slowLoad?: SlowModelLoadNotice;
  /** Stops a cloud recording at the same 30-minute limit as on-device capture. */
  limitTimer?: ReturnType<typeof setTimeout>;
  /** History is on and keeps these recordings (from the coordinator's "recording"). */
  historyCapture?: DictationHistoryAudioPolicy;
}

/** A finished recording the pill keeps until the next press, so a failure can be retried. */
interface HeldAudio {
  operationId: string;
  voice: ReadyVoiceProvider;
  /** On-device capture; cloud capture keeps the MediaRecorder file instead. */
  pcm: Int16Array<ArrayBuffer> | null;
  blob: Blob;
  /** The raw Settings choice the first attempt transcribed with. */
  voiceModel: string | undefined;
  audioSeconds: number;
  historyCapture?: DictationHistoryAudioPolicy;
}

interface RetryAttempt {
  operationId: string;
  batchOperationId: string;
  provider: ReadyVoiceProvider["provider"];
  controller: AbortController;
}

/**
 * The capture report sent with a result or an error: the recording length, the
 * cloud model, and the recording itself when History keeps it (PCM as WAV,
 * cloud audio as recorded).
 */
async function captureReport(
  held: HeldAudio,
  outcome: "result" | "error",
): Promise<DictationCaptureReport> {
  const report: DictationCaptureReport = { durationSeconds: held.audioSeconds };
  if (held.voice.provider !== "local") {
    report.modelId = resolveCloudVoiceModel(held.voice.provider, held.voiceModel);
  }
  if (!shouldSendDictationAudio(held.historyCapture, outcome)) return report;
  try {
    if (held.pcm) {
      report.audio = encodeMonoInt16Wav(held.pcm, 16_000).buffer;
      report.mimeType = "audio/wav";
    } else if (held.blob.size > 0 && held.blob.size <= DICTATION_HISTORY_MAX_AUDIO_UPLOAD_BYTES) {
      report.audio = await held.blob.arrayBuffer();
      report.mimeType = held.blob.type || "audio/webm";
    }
  } catch {
    // History keeps the entry without its recording.
  }
  return report;
}

function formatElapsed(totalSeconds: number): string {
  const minutes = Math.floor(totalSeconds / 60);
  const seconds = totalSeconds % 60;
  return `${minutes}:${String(seconds).padStart(2, "0")}`;
}

export function PillApp() {
  const pillFontSize = useClampedPillFontSize();
  const [phase, setPhase] = React.useState<Phase>("idle");
  const [errorMessage, setErrorMessage] = React.useState("");
  const [recordingHint, setRecordingHint] = React.useState("");
  const [copiedNotice, setCopiedNotice] = React.useState<PillCopiedNoticeProps>({});
  const [retryable, setRetryable] = React.useState(false);
  const [savedToHistory, setSavedToHistory] = React.useState(false);
  const heldAudioRef = React.useRef<HeldAudio | null>(null);
  const retryRef = React.useRef<RetryAttempt | null>(null);
  const [elapsed, setElapsed] = React.useState(0);
  const { loadingModel, begin: beginSlowLoad, end: endSlowLoadWait } = useSlowModelLoad();
  const [liveTranscript, setLiveTranscript] = React.useState<LiveTranscriptSnapshot>({
    committed: "",
    tentative: "",
  });
  const recordingRef = React.useRef<ActiveRecording | null>(null);
  const transcriptionRef = React.useRef<ActiveRecording | null>(null);
  const operationIdRef = React.useRef<string | null>(null);
  const barRefs = React.useRef<Array<HTMLDivElement | null>>([]);
  const rafRef = React.useRef(0);
  const timerRef = React.useRef<ReturnType<typeof setInterval> | null>(null);
  const stopTimerRef = React.useRef<ReturnType<typeof setTimeout> | null>(null);
  const operationGateRef = React.useRef(new DictationOperationGate());
  const pendingStopRef = React.useRef(false);
  const liveTranscriptRef = React.useRef<LiveTranscriptSnapshot>({ committed: "", tentative: "" });
  const appearanceReadyRef = React.useRef<Promise<void>>(Promise.resolve());
  const silenceStopRef = React.useRef(false);
  const soundsEnabledRef = React.useRef(false);
  const silenceDetectorRef = React.useRef<SilenceStopDetector | null>(null);
  const recordedRetryConsentRef = React.useRef<GeminiRecordedRetryConsent | null>(null);
  if (recordedRetryConsentRef.current === null) {
    recordedRetryConsentRef.current = new GeminiRecordedRetryConsent();
  }
  const recordedRetryConsent = recordedRetryConsentRef.current;

  const endSlowLoad = React.useCallback(
    (active: ActiveRecording) => {
      const notice = active.slowLoad;
      if (!notice) return;
      active.slowLoad = undefined;
      endSlowLoadWait(notice);
    },
    [endSlowLoadWait],
  );

  React.useEffect(() => {
    const sync = startPillAppearanceSync();
    appearanceReadyRef.current = sync.ready;
    return sync.stop;
  }, []);

  const stopWaveform = React.useCallback(() => {
    cancelAnimationFrame(rafRef.current);
    if (timerRef.current) {
      clearInterval(timerRef.current);
      timerRef.current = null;
    }
  }, []);

  const clearStopTimer = React.useCallback(() => {
    if (!stopTimerRef.current) return;
    clearTimeout(stopTimerRef.current);
    stopTimerRef.current = null;
  }, []);

  const releaseRecording = React.useCallback(
    (active: ActiveRecording) => {
      stopWaveform();
      if (active.limitTimer) clearTimeout(active.limitTimer);
      active.limitTimer = undefined;
      active.localPreview?.stop();
      if (active.recorder instanceof PcmRecorder) active.recorder.dispose();
      active.stream.getTracks().forEach((track) => track.stop());
      void active.audioContext.close().catch(() => {});
      if (recordingRef.current === active) recordingRef.current = null;
    },
    [stopWaveform],
  );

  const startWaveform = React.useCallback((analyser: AnalyserNode) => {
    const bins = new Uint8Array(analyser.frequencyBinCount);
    const timeDomain = new Uint8Array(analyser.fftSize);
    // Compositor-only transform: scaleY keeps 60fps audio bars off the layout
    // path; Reduce Motion settles a still bar silhouette once and avoids
    // ticking rAF unless VAD silence-stop needs audio samples.
    const paint = () => {
      rafRef.current = 0;
      if (silenceStopRef.current) {
        analyser.getByteTimeDomainData(timeDomain);
        silenceDetectorRef.current?.sample(analyserRms(timeDomain));
      }
      if (prefersReducedMotion()) {
        const resting = `scaleY(${WAVEFORM_MIN_SCALE})`;
        for (let i = 0; i < WAVEFORM_BARS; i += 1) {
          const bar = barRefs.current[i];
          if (bar && bar.style.transform !== resting) bar.style.transform = resting;
        }
        if (silenceStopRef.current) rafRef.current = requestAnimationFrame(paint);
        return;
      }
      rafRef.current = requestAnimationFrame(paint);
      // The live transcript or a hint replaces the bars; then there is nothing to draw.
      if (!barRefs.current.some(Boolean)) return;
      analyser.getByteFrequencyData(bins);
      // Skip the DC/lowest bins and bucket the useful range into the bar count.
      const usable = Math.floor(bins.length * 0.7);
      for (let i = 0; i < WAVEFORM_BARS; i += 1) {
        const start = 1 + Math.floor((i * usable) / WAVEFORM_BARS);
        const end = 1 + Math.floor(((i + 1) * usable) / WAVEFORM_BARS);
        let sum = 0;
        for (let b = start; b < end; b += 1) sum += bins[b];
        const level = sum / Math.max(1, end - start) / 255;
        const height = WAVEFORM_MIN_PX + level * (WAVEFORM_MAX_PX - WAVEFORM_MIN_PX);
        const scale = Number(Math.min(1, height / WAVEFORM_MAX_PX).toFixed(2));
        const bar = barRefs.current[i];
        const next = `scaleY(${scale})`;
        if (bar && bar.style.transform !== next) bar.style.transform = next;
      }
    };
    rafRef.current = requestAnimationFrame(paint);
  }, []);

  const startRecording = React.useCallback(
    async (
      operationId: string,
      resolvedVoice?: ReadyVoiceProvider,
      historyCapture?: DictationHistoryAudioPolicy,
    ) => {
      if (recordingRef.current) return;
      const token = operationGateRef.current.beginStart();
      if (token === null) return;
      // A new press supersedes any failure the pill was holding for Retry.
      heldAudioRef.current = null;
      setRetryable(false);
      setSavedToHistory(false);
      setPhase("idle");
      setRecordingHint("");
      operationIdRef.current = operationId;
      pendingStopRef.current = false;
      let pendingStream: MediaStream | null = null;
      let pendingAudioContext: AudioContext | null = null;
      let pendingRecorder: PcmRecorder | null = null;
      // Settings load while the microphone opens instead of after it.
      const settingsLoad = settingsApi.get();
      settingsLoad.catch(() => {});
      try {
        // Main resolved the provider (on-device first) for this press; ask only
        // when it did not, before opening the microphone.
        const resolution = resolvedVoice ?? (await voiceApi.resolveProvider());
        if (!operationGateRef.current.isCurrent(token)) return;
        if (resolution.kind === "needs-setup") {
          operationGateRef.current.finishStart(token);
          await dictationApi.reportError(operationId, voiceSetupMessage(resolution.reason));
          return;
        }
        const voice: ReadyVoiceProvider = resolution;
        const allowed = await ensureMicrophoneAccess();
        if (!operationGateRef.current.isCurrent(token)) return;
        if (!allowed) {
          operationGateRef.current.finishStart(token);
          await dictationApi.reportError(operationId, MICROPHONE_PERMISSION_OFF_MESSAGE);
          return;
        }
        const stream = await navigator.mediaDevices.getUserMedia({ audio: true });
        pendingStream = stream;
        if (!operationGateRef.current.isCurrent(token)) {
          stream.getTracks().forEach((track) => track.stop());
          pendingStream = null;
          return;
        }
        const recorder = await createVoiceRecorder(stream, voice.provider);
        if (recorder instanceof PcmRecorder) pendingRecorder = recorder;
        const audioContext = new AudioContext();
        pendingAudioContext = audioContext;
        void audioContext.resume().catch(() => {});
        const analyser = audioContext.createAnalyser();
        analyser.fftSize = 256;
        audioContext.createMediaStreamSource(stream).connect(analyser);
        const settings = await settingsLoad;
        if (!operationGateRef.current.isCurrent(token)) {
          stream.getTracks().forEach((track) => track.stop());
          void audioContext.close().catch(() => {});
          pendingRecorder?.dispose();
          pendingStream = null;
          pendingAudioContext = null;
          pendingRecorder = null;
          return;
        }
        const active: ActiveRecording = {
          operationId,
          recorder,
          stream,
          chunks: [],
          audioContext,
          analyser,
          cancelled: false,
          transcriptionController: new AbortController(),
          startedAt: performance.now(),
          historyCapture,
        };
        const publishLiveTranscript = (snapshot: LiveTranscriptSnapshot) => {
          liveTranscriptRef.current = snapshot;
          setLiveTranscript(snapshot);
        };
        liveTranscriptRef.current = { committed: "", tentative: "" };
        setLiveTranscript(liveTranscriptRef.current);
        if (shouldUseGeminiLiveTranscription(voice.provider, settings.voiceModel)) {
          active.liveStart = GeminiLiveCapture.start(stream, publishLiveTranscript).catch(
            () => undefined,
          );
        }
        if (recorder instanceof PcmRecorder && voice.provider === "local") {
          const preview = LocalLivePreview.start(voice.modelId, publishLiveTranscript);
          active.localPreview = preview;
          recorder.onchunk = (chunk) => preview.push(chunk);
        }
        if (recorder instanceof PcmRecorder) {
          // At on-device's 30-minute limit, stop and transcribe what was kept
          // through the same path as the silence stop, rather than losing it all.
          recorder.onlimit = () => {
            void dictationApi.stopRecording();
          };
        }
        if (!(recorder instanceof PcmRecorder)) {
          recorder.ondataavailable = (event) => {
            if (event.data.size > 0) active.chunks.push(event.data);
          };
          active.limitTimer = setTimeout(() => {
            void dictationApi.stopRecording();
          }, CLOUD_MAX_RECORDING_MS);
        }
        recorder.onstop = () => {
          // A streaming model's session becomes the final transcription; a cancel ends it.
          if (active.cancelled) active.localPreview?.stop();
          else active.localPreview?.handOff();
          const pcm = recorder instanceof PcmRecorder ? recorder.takePcm() : null;
          const blob = new Blob(active.chunks, {
            type: recorder instanceof PcmRecorder ? "" : recorder.mimeType || "audio/webm",
          });
          const hasAudio = pcm ? pcm.length > 0 : blob.size > 0;
          releaseRecording(active);
          if (active.cancelled) return;
          if (!hasAudio && !active.liveStart) {
            // Nothing was captured: let the coordinator say so instead of waiting out its watchdog.
            if (operationGateRef.current.isCurrent(token)) {
              void dictationApi.reportResult(operationId, "").catch(() => {});
            }
            return;
          }
          transcriptionRef.current = active;
          setPhase("finalizing");
          const audioSeconds = Math.max(0, (performance.now() - active.startedAt) / 1_000);
          const held: HeldAudio | null = hasAudio
            ? {
                operationId,
                voice,
                pcm,
                blob,
                voiceModel: settings.voiceModel,
                audioSeconds,
                historyCapture: active.historyCapture,
              }
            : null;
          if (voice.provider === "local") active.slowLoad = beginSlowLoad(voice.modelId);
          void (async () => {
            const deadline = new DictationDeadline(
              transcriptionBudgetMs(voice.provider, audioSeconds),
            );
            try {
              let text = "";
              let live: GeminiLiveCapture | undefined;
              if (active.liveStart) {
                try {
                  live = await deadline.run(active.liveStart, () => {
                    void active.liveStart?.then((capture) => capture?.cancel()).catch(() => {});
                  });
                } catch {
                  live = undefined;
                }
              }
              if (live) {
                try {
                  await dictationApi.reportProgress(operationId, "finalizing");
                  text = recoverCommittedLiveTranscript(
                    await deadline.run(live.finish(), () => live?.cancel()),
                    live.snapshot().committed,
                  );
                } catch {
                  text = recoverCommittedLiveTranscript(
                    live.snapshot().committed,
                    liveTranscriptRef.current.committed,
                  );
                }
              }
              if (needsGeminiRecordedRetry(active.liveStart !== undefined, text, hasAudio)) {
                const consent = recordedRetryConsent.request();
                setPhase("fallback-consent");
                await dictationApi.reportProgress(operationId, "fallback-consent");
                const approved = await consent;
                if (!approved || active.cancelled || !operationGateRef.current.isCurrent(token)) {
                  return;
                }
              }
              if (active.liveStart && !text && !hasAudio) {
                await dictationApi.reportResult(operationId, "");
                return;
              }
              if (!text) {
                if (active.liveStart) {
                  setPhase("fallback");
                  await dictationApi.reportProgress(operationId, "fallback", audioSeconds);
                } else {
                  // Batch transcription is the first attempt, not a retry.
                  await dictationApi.reportProgress(operationId, "finalizing", audioSeconds);
                }
                active.batchOperationId = `${operationId}-batch`;
                active.batchProvider = voice.provider;
                text =
                  pcm && voice.provider === "local"
                    ? await transcribePcm16(pcm, {
                        localModel: voice.modelId,
                        operationId: active.batchOperationId,
                        signal: active.transcriptionController.signal,
                        audioSeconds,
                      })
                    : await transcribeBlob(blob, {
                        provider: active.batchProvider,
                        localModel: voice.provider === "local" ? voice.modelId : undefined,
                        model: settings.voiceModel,
                        operationId: active.batchOperationId,
                        signal: active.transcriptionController.signal,
                        audioSeconds,
                      });
              }
              if (!operationGateRef.current.isCurrent(token)) return;
              // History is on: the result carries its capture report (and the
              // recording when History keeps every one).
              const report =
                held && active.historyCapture !== undefined && text.trim()
                  ? await captureReport(held, "result")
                  : undefined;
              await dictationApi.reportResult(operationId, text, report);
            } catch (error) {
              if (!operationGateRef.current.isCurrent(token)) return;
              const message = voiceErrorMessage(error);
              heldAudioRef.current = held;
              setErrorMessage(message);
              setPhase("error");
              await dictationApi
                .reportError(
                  operationId,
                  message,
                  held ? await captureReport(held, "error") : undefined,
                )
                .catch(() => {});
            } finally {
              endSlowLoad(active);
              active.batchOperationId = undefined;
              active.batchProvider = undefined;
              if (transcriptionRef.current === active) transcriptionRef.current = null;
            }
          })();
        };
        recordingRef.current = active;
        pendingStream = null;
        pendingAudioContext = null;
        pendingRecorder = null;
        operationGateRef.current.finishStart(token);
        if (!operationGateRef.current.isCurrent(token)) {
          active.cancelled = true;
          active.transcriptionController.abort();
          void active.liveStart?.then((live) => live?.cancel()).catch(() => {});
          if (active.recorder.state !== "inactive") active.recorder.stop();
          else releaseRecording(active);
          return;
        }
        silenceStopRef.current = settings.dictationSilenceStop === true;
        soundsEnabledRef.current = settings.dictationSounds === true;
        if (silenceStopRef.current) {
          silenceDetectorRef.current = new SilenceStopDetector(() => {
            void dictationApi.stopRecording();
          });
          silenceDetectorRef.current.reset();
        } else {
          silenceDetectorRef.current = null;
        }
        startChunkedMediaRecorder(recorder);
        setElapsed(0);
        setPhase("recording");
        if (soundsEnabledRef.current) void playDictationCue("start");
        startWaveform(analyser);
        timerRef.current = setInterval(() => setElapsed((value) => value + 1), 1_000);
        if (pendingStopRef.current) {
          clearStopTimer();
          stopTimerRef.current = scheduleRecorderStopWithTail(
            active.recorder,
            setTimeout,
            recorderStopTailMs(active.recorder),
          );
        }
      } catch (error) {
        const active = recordingRef.current;
        if (active) {
          active.cancelled = true;
          active.transcriptionController.abort();
          await active.liveStart?.then((live) => live?.cancel()).catch(() => {});
          if (active.recorder.state !== "inactive") active.recorder.stop();
          releaseRecording(active);
        }
        pendingRecorder?.dispose();
        pendingStream?.getTracks().forEach((track) => track.stop());
        if (pendingAudioContext) void pendingAudioContext.close().catch(() => {});
        if (!operationGateRef.current.isCurrent(token)) return;
        operationGateRef.current.finishStart(token);
        await dictationApi
          .reportError(operationId, microphoneCaptureErrorMessage(error))
          .catch(() => {});
      }
    },
    [beginSlowLoad, endSlowLoad, recordedRetryConsent, releaseRecording, startWaveform],
  );

  const stopRecording = React.useCallback(() => {
    pendingStopRef.current = true;
    const active = recordingRef.current;
    if (!active || active.recorder.state === "inactive") return;
    clearStopTimer();
    stopTimerRef.current = scheduleRecorderStopWithTail(
      active.recorder,
      setTimeout,
      recorderStopTailMs(active.recorder),
    );
  }, [clearStopTimer]);

  const abortRetry = React.useCallback(() => {
    const attempt = retryRef.current;
    if (!attempt) return;
    retryRef.current = null;
    attempt.controller.abort();
    void cancelTranscription(attempt.provider, attempt.batchOperationId).catch(() => {});
  }, []);

  /**
   * Re-transcribe the recording this pill still holds after a failure, as a
   * new coordinator operation, so a success is pasted like any dictation.
   */
  const retryHeldAudio = React.useCallback(async () => {
    const held = heldAudioRef.current;
    if (!held || retryRef.current) return;
    setRetryable(false);
    setSavedToHistory(false);
    let operationId: string | null = null;
    try {
      operationId = await dictationApi.retry(held.operationId);
    } catch {
      operationId = null;
    }
    // Main no longer has that failure (a new press, or it was dismissed).
    if (!operationId || heldAudioRef.current !== held) return;
    held.operationId = operationId;
    operationIdRef.current = operationId;
    const attempt: RetryAttempt = {
      operationId,
      batchOperationId: `${operationId}-batch`,
      provider: held.voice.provider,
      controller: new AbortController(),
    };
    retryRef.current = attempt;
    setPhase("finalizing");
    const voice = held.voice;
    try {
      const text =
        held.pcm && voice.provider === "local"
          ? await transcribePcm16(held.pcm, {
              localModel: voice.modelId,
              operationId: attempt.batchOperationId,
              signal: attempt.controller.signal,
              audioSeconds: held.audioSeconds,
            })
          : await transcribeBlob(held.blob, {
              provider: voice.provider,
              localModel: voice.provider === "local" ? voice.modelId : undefined,
              model: held.voiceModel,
              operationId: attempt.batchOperationId,
              signal: attempt.controller.signal,
              audioSeconds: held.audioSeconds,
            });
      if (retryRef.current !== attempt) return;
      const report =
        held.historyCapture !== undefined && text.trim()
          ? await captureReport(held, "result")
          : undefined;
      await dictationApi.reportResult(operationId, text, report);
    } catch (error) {
      if (retryRef.current !== attempt) return;
      const message = voiceErrorMessage(error);
      setErrorMessage(message);
      setPhase("error");
      await dictationApi
        .reportError(operationId, message, await captureReport(held, "error"))
        .catch(() => {});
    } finally {
      if (retryRef.current === attempt) retryRef.current = null;
    }
  }, []);

  const discardRecording = React.useCallback(() => {
    operationGateRef.current.cancel();
    recordedRetryConsent.resolve(false);
    abortRetry();
    heldAudioRef.current = null;
    setRetryable(false);
    setSavedToHistory(false);
    clearStopTimer();
    const active = recordingRef.current;
    if (active) {
      active.cancelled = true;
      active.transcriptionController.abort();
      void active.liveStart?.then((live) => live?.cancel()).catch(() => {});
      if (active.batchOperationId && active.batchProvider) {
        void cancelTranscription(active.batchProvider, active.batchOperationId);
      }
      if (active.recorder.state !== "inactive") active.recorder.stop();
      else releaseRecording(active);
    }
    const transcribing = transcriptionRef.current;
    if (active) endSlowLoad(active);
    if (transcribing) endSlowLoad(transcribing);
    if (transcribing && transcribing !== active) {
      transcribing.cancelled = true;
      transcribing.transcriptionController.abort();
      void transcribing.liveStart?.then((live) => live?.cancel()).catch(() => {});
      if (transcribing.batchOperationId && transcribing.batchProvider) {
        void cancelTranscription(transcribing.batchProvider, transcribing.batchOperationId);
      }
      transcriptionRef.current = null;
    }
    operationIdRef.current = null;
    stopWaveform();
    setPhase("idle");
  }, [
    abortRetry,
    clearStopTimer,
    endSlowLoad,
    recordedRetryConsent,
    releaseRecording,
    stopWaveform,
  ]);

  React.useEffect(() => {
    let active = true;
    const unsubscribe = onNotification<DictationStatePayload>("dictation:state", (payload) => {
      switch (payload.state) {
        case "recording":
          if (payload.message) setRecordingHint(payload.message);
          if (payload.operationId && payload.operationId !== operationIdRef.current) {
            void startRecording(payload.operationId, payload.voice, payload.historyCapture);
          }
          break;
        case "stopping":
          if (soundsEnabledRef.current) void playDictationCue("stop");
          stopRecording();
          break;
        case "finalizing":
          setPhase("finalizing");
          break;
        case "fallback-consent":
          setPhase("fallback-consent");
          break;
        case "fallback":
          setPhase("fallback");
          break;
        case "delivering":
          setPhase("delivering");
          break;
        case "pasted":
          heldAudioRef.current = null;
          if (soundsEnabledRef.current) void playDictationCue("success");
          setPhase("pasted");
          break;
        case "copied":
          heldAudioRef.current = null;
          if (soundsEnabledRef.current) void playDictationCue("success");
          setCopiedNotice({ reason: payload.reason, message: payload.message });
          setPhase("copied");
          break;
        case "error": {
          recordedRetryConsent.resolve(false);
          // Main may give up first (its watchdog): stop any transcription still
          // running for this pill, so nothing keeps working with no consumer.
          // Aborting work that already finished is a no-op; held audio stays.
          abortRetry();
          const inflight = transcriptionRef.current;
          if (inflight) {
            inflight.transcriptionController.abort();
            if (inflight.batchOperationId && inflight.batchProvider) {
              void cancelTranscription(inflight.batchProvider, inflight.batchOperationId).catch(
                () => {},
              );
            }
          }
          stopWaveform();
          if (soundsEnabledRef.current) void playDictationCue("error");
          setErrorMessage(payload.message ?? "Dictation failed.");
          // Retry only re-runs audio this pill still holds for that same operation.
          setRetryable(
            payload.retryable === true &&
              payload.operationId !== undefined &&
              heldAudioRef.current?.operationId === payload.operationId,
          );
          setSavedToHistory(payload.savedToHistory === true);
          setPhase("error");
          break;
        }
        case "cancelled":
          discardRecording();
          break;
      }
    });
    // Signal the coordinator that the subscription is live (replays a missed
    // "recording" broadcast when the pill window was freshly created). Wait
    // for the authoritative appearance first so the first rendered pill frame
    // never exposes the entrypoint fallback palette.
    void appearanceReadyRef.current.then(() => {
      if (active) return dictationApi.ready();
      return undefined;
    });
    return () => {
      active = false;
      unsubscribe();
    };
  }, [
    abortRetry,
    discardRecording,
    recordedRetryConsent,
    startRecording,
    stopRecording,
    stopWaveform,
  ]);

  // Keyboard: Enter retries and Escape dismisses a retryable failure.
  React.useEffect(() => {
    if (phase !== "error" || !retryable) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.defaultPrevented || event.isComposing) return;
      if (event.key === "Escape") {
        event.preventDefault();
        void dictationApi.cancel();
      } else if (event.key === "Enter" && !(event.target instanceof HTMLButtonElement)) {
        event.preventDefault();
        void retryHeldAudio();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [phase, retryable, retryHeldAudio]);

  React.useEffect(
    () => () => {
      operationGateRef.current.cancel();
      recordedRetryConsent.resolve(false);
      abortRetry();
      if (stopTimerRef.current) clearTimeout(stopTimerRef.current);
      const active = recordingRef.current;
      if (active) {
        active.cancelled = true;
        active.transcriptionController.abort();
        void active.liveStart?.then((live) => live?.cancel()).catch(() => {});
        if (!(active.recorder instanceof PcmRecorder)) active.recorder.ondataavailable = null;
        active.recorder.onstop = null;
        if (active.recorder.state !== "inactive") active.recorder.stop();
        releaseRecording(active);
      }
      const transcribing = transcriptionRef.current;
      if (transcribing) {
        transcribing.cancelled = true;
        transcribing.transcriptionController.abort();
        void transcribing.liveStart?.then((live) => live?.cancel()).catch(() => {});
        if (transcribing.batchOperationId && transcribing.batchProvider) {
          void cancelTranscription(transcribing.batchProvider, transcribing.batchOperationId);
        }
      }
    },
    [abortRetry, recordedRetryConsent, releaseRecording],
  );

  return (
    <div
      className="flex h-full w-full items-center justify-center"
      style={{ "--ui-font-size": `${pillFontSize}px` } as React.CSSProperties}
      role="status"
      aria-live="polite"
    >
      {phase === "idle" ? null : (
        <div className="aiden-pill flex min-h-10 max-w-[272px] items-center gap-2.5 rounded-pill bg-popover px-3.5 py-2 shadow-popover">
          {phase === "recording" ? (
            <>
              <span
                ref={pauseWhenUnseen}
                className="size-2 shrink-0 motion-safe:animate-pulse rounded-pill bg-support-red"
                aria-hidden="true"
              />
              {recordingHint ? (
                <span
                  className="max-w-48 line-clamp-2 text-mini leading-tight text-secondary"
                  title={recordingHint}
                >
                  {recordingHint}
                </span>
              ) : liveTranscript.committed || liveTranscript.tentative ? (
                <LiveTranscriptTail transcript={liveTranscript} />
              ) : (
                <div className="flex h-[22px] items-center gap-[3px]" aria-hidden="true">
                  {Array.from({ length: WAVEFORM_BARS }, (_, i) => (
                    <div
                      key={i}
                      ref={(el) => {
                        barRefs.current[i] = el;
                      }}
                      className="h-[22px] w-[3px] origin-center rounded-full bg-accent"
                      style={{ transform: `scaleY(${WAVEFORM_MIN_SCALE})` }}
                    />
                  ))}
                </div>
              )}
              <span className="text-mini tabular-nums text-secondary">
                {formatElapsed(elapsed)}
              </span>
              <Button
                variant="transparent"
                size="small"
                iconOnly
                aria-label="Cancel dictation"
                onClick={() => void dictationApi.cancel()}
                className="shrink-0 text-tertiary hover:text-primary"
              >
                <X className="size-3.5" aria-hidden="true" />
              </Button>
            </>
          ) : phase === "fallback-consent" ? (
            <>
              <span className="max-w-36 line-clamp-2 text-mini leading-tight text-secondary">
                Retry saved audio? May cost more.
              </span>
              <Button
                variant="accent"
                size="small"
                onClick={() => recordedRetryConsent.resolve(true)}
              >
                Retry
              </Button>
              <Button
                variant="transparent"
                size="small"
                iconOnly
                aria-label="Cancel paid Gemini retry"
                onClick={() => void dictationApi.cancel()}
                className="shrink-0 text-tertiary hover:text-primary"
              >
                <X className="size-3.5" aria-hidden="true" />
              </Button>
            </>
          ) : phase === "finalizing" || phase === "fallback" || phase === "delivering" ? (
            <>
              <AidenActivityMark mark="helix-calm" size={16} className="shrink-0 text-secondary" />
              <span className="min-w-0 truncate text-small text-secondary">
                {loadingModel && phase !== "delivering"
                  ? "Loading model…"
                  : phase === "finalizing"
                    ? "Finishing transcript…"
                    : phase === "fallback"
                      ? "Retrying with recorded audio…"
                      : "Pasting…"}
              </span>
              <Button
                variant="transparent"
                size="small"
                iconOnly
                aria-label="Cancel dictation"
                onClick={() => void dictationApi.cancel()}
                className="shrink-0 text-tertiary hover:text-primary"
              >
                <X className="size-3.5" aria-hidden="true" />
              </Button>
            </>
          ) : phase === "pasted" ? (
            <>
              <Check className="size-4 shrink-0 text-support-green" aria-hidden="true" />
              <Text variant="small-strong">Pasted</Text>
            </>
          ) : phase === "copied" ? (
            <PillCopiedNotice {...copiedNotice} />
          ) : (
            <PillErrorNotice
              message={errorMessage}
              savedToHistory={savedToHistory}
              retryable={retryable}
              onRetry={() => void retryHeldAudio()}
              onDismiss={() => void dictationApi.cancel()}
            />
          )}
        </div>
      )}
    </div>
  );
}
