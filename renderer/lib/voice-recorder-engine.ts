import { toast } from "../components/ui-toast";
import { shouldUseGeminiLiveTranscription } from "../shared/voice-models";
import { voiceSetupMessage } from "../shared/voice-provider";
import {
  DictationDeadline,
  DictationOperationGate,
  recoverCommittedLiveTranscript,
  transcriptionBudgetMs,
  voiceErrorMessage,
} from "./dictation-operation-gate";
import { GeminiRecordedRetryConsent, needsGeminiRecordedRetry } from "./gemini-recorded-retry";
import { localVoiceApi, voiceApi } from "./ipc-voice";
import { GeminiLiveCapture, type LiveTranscriptSnapshot } from "./live-pcm-capture";
import { LocalLivePreview } from "./local-live-preview";
import { scheduleRecorderStopWithTail, startChunkedMediaRecorder } from "./media-recorder-stop";
import { createVoiceRecorder, PcmRecorder, recorderStopTailMs } from "./pcm-recorder";
import type { SlowModelLoadNotice } from "./slow-model-load";
import {
  MICROPHONE_PERMISSION_OFF_MESSAGE,
  cancelTranscription,
  ensureMicrophoneAccess,
  microphoneCaptureErrorMessage,
  transcribeBlob,
  transcribePcm16,
  type TranscribeOptions,
} from "./voice-recorder-core";

type RecorderOptions = TranscribeOptions;

export interface VoiceRecorderEngineOptions {
  model?: string;
  maxRecordingSamples?: number;
}

export interface VoiceRecorderEngineCallbacks {
  getOptions(): VoiceRecorderEngineOptions;
  onTranscript(text: string): void;
  setLastError(message: string | null): void;
  setRecording(recording: boolean): void;
  setTranscribing(transcribing: boolean): void;
  setAwaitingRecordedRetryConsent(awaiting: boolean): void;
  setLiveTranscript(snapshot: LiveTranscriptSnapshot): void;
  beginSlowLoad(modelId: string): SlowModelLoadNotice;
  endSlowLoad(notice?: SlowModelLoadNotice): void;
}

export class VoiceRecorderEngine {
  /** On-device capture records raw 16 kHz PCM; cloud providers take a MediaRecorder file. */
  private recorder: MediaRecorder | PcmRecorder | null = null;
  private chunks: Blob[] = [];
  private stream: MediaStream | null = null;
  private live: GeminiLiveCapture | null = null;
  private liveStart: Promise<GeminiLiveCapture | null> | null = null;
  /** Live words from an on-device model fast enough to decode while you speak. */
  private localPreview: LocalLivePreview | null = null;
  private pendingStop = false;
  private batchOperationId: string | null = null;
  private batchProvider: RecorderOptions["provider"] | null = null;
  private transcriptionController: AbortController | null = null;
  private readonly operationGate = new DictationOperationGate();
  private readonly recordedRetryConsent = new GeminiRecordedRetryConsent();

  constructor(private readonly callbacks: VoiceRecorderEngineCallbacks) {}

  private reportError(message: string): void {
    this.callbacks.setLastError(message);
    toast.error(message);
  }

  private stopTracks(): void {
    this.stream?.getTracks().forEach((track) => track.stop());
    this.stream = null;
  }

  markPendingStop(): void {
    this.pendingStop = true;
  }

  resolveRecordedRetryConsent(approved: boolean): void {
    this.callbacks.setAwaitingRecordedRetryConsent(false);
    this.recordedRetryConsent.resolve(approved);
  }

  async start(): Promise<void> {
    if (this.recorder) return;
    const token = this.operationGate.beginStart();
    if (token === null) return;
    this.pendingStop = false;
    this.callbacks.setLastError(null);
    // Resolve the provider (on-device first) before opening the microphone.
    let selected: RecorderOptions;
    try {
      const resolution = await voiceApi.resolveProvider();
      if (!this.operationGate.isCurrent(token)) return;
      if (resolution.kind === "needs-setup") {
        this.operationGate.finishStart(token);
        this.reportError(voiceSetupMessage(resolution.reason));
        return;
      }
      selected = {
        provider: resolution.provider,
        localModel: resolution.provider === "local" ? resolution.modelId : undefined,
        model: this.callbacks.getOptions().model,
      };
    } catch (error) {
      if (!this.operationGate.isCurrent(token)) return;
      this.operationGate.finishStart(token);
      this.reportError(voiceErrorMessage(error));
      return;
    }
    // Load the on-device model while the microphone opens so the first
    // transcription does not pay the cold-start cost. Best effort.
    if (selected.provider === "local" && selected.localModel) {
      void localVoiceApi.warm(selected.localModel).catch(() => {});
    }
    try {
      // Native permission gate before capture.
      const status = await window.aidenAPI.systemPreferences.getMediaAccessStatus("microphone");
      const allowed = await ensureMicrophoneAccess();
      if (!this.operationGate.isCurrent(token)) return;
      if (!allowed) {
        this.operationGate.finishStart(token);
        this.reportError(
          status === "not-determined"
            ? "Microphone permission was not granted. Enable it in System Settings, then restart Aiden."
            : MICROPHONE_PERMISSION_OFF_MESSAGE,
        );
        return;
      }

      const stream = await navigator.mediaDevices.getUserMedia({ audio: true });
      if (!this.operationGate.isCurrent(token)) {
        stream.getTracks().forEach((track) => track.stop());
        return;
      }
      this.stream = stream;
      this.chunks = [];
      this.callbacks.setLiveTranscript({ committed: "", tentative: "" });
      const recorder = await createVoiceRecorder(
        stream,
        selected.provider,
        this.callbacks.getOptions().maxRecordingSamples,
      );
      if (!this.operationGate.isCurrent(token)) {
        if (recorder instanceof PcmRecorder) recorder.dispose();
        this.stopTracks();
        return;
      }
      const liveEnabled = shouldUseGeminiLiveTranscription(selected.provider, selected.model);
      const operationId = crypto.randomUUID();
      this.batchOperationId = operationId;
      this.batchProvider = selected.provider;
      const transcriptionController = new AbortController();
      this.transcriptionController = transcriptionController;
      let startedAt = performance.now();
      if (!(recorder instanceof PcmRecorder)) {
        recorder.ondataavailable = (e) => {
          if (e.data.size > 0) this.chunks.push(e.data);
        };
      }
      let localPreview: LocalLivePreview | null = null;
      recorder.onstop = async () => {
        const liveStart = this.liveStart;
        this.live = null;
        const isCurrent = this.operationGate.isCurrent(token);
        // The preview's last words stay on screen until the final text replaces
        // them. A streaming model's session becomes the final transcription.
        if (isCurrent) localPreview?.handOff();
        else localPreview?.stop();
        if (this.localPreview === localPreview) this.localPreview = null;
        this.stopTracks();
        if (!isCurrent) {
          void liveStart?.then((live) => live?.cancel()).catch(() => {});
          return;
        }
        this.callbacks.setRecording(false);
        const pcm = recorder instanceof PcmRecorder ? recorder.takePcm() : null;
        const blob = new Blob(this.chunks, {
          type: recorder instanceof PcmRecorder ? "" : recorder.mimeType || "audio/webm",
        });
        const hasAudio = pcm ? pcm.length > 0 : blob.size > 0;
        if (!hasAudio && !liveEnabled) {
          if (this.batchOperationId === operationId) this.batchOperationId = null;
          if (this.batchProvider === selected.provider) this.batchProvider = null;
          if (this.transcriptionController === transcriptionController) {
            this.transcriptionController = null;
          }
          if (this.recorder === recorder) this.recorder = null;
          return;
        }
        this.callbacks.setTranscribing(true);
        const audioSeconds = Math.max(0, (performance.now() - startedAt) / 1_000);
        const slowLoad: SlowModelLoadNotice | undefined =
          selected.provider === "local" && selected.localModel
            ? this.callbacks.beginSlowLoad(selected.localModel)
            : undefined;
        const deadline = new DictationDeadline(
          transcriptionBudgetMs(selected.provider, audioSeconds),
        );
        try {
          let text = "";
          let live: GeminiLiveCapture | null = null;
          if (liveStart) {
            try {
              live = await deadline.run(liveStart, () => {
                void liveStart.then((capture) => capture?.cancel()).catch(() => {});
              });
            } catch {
              live = null;
            }
          }
          if (live) {
            if (!this.operationGate.isCurrent(token)) {
              await live.cancel();
              return;
            }
            this.live = live;
            try {
              text = recoverCommittedLiveTranscript(
                await deadline.run(live.finish(), () => live?.cancel()),
                live.snapshot().committed,
              );
            } catch {
              // A committed Live segment is safer than discarding text the
              // user already saw just because the closing handshake failed.
              text = recoverCommittedLiveTranscript("", live.snapshot().committed);
            }
          }
          if (needsGeminiRecordedRetry(liveEnabled, text, hasAudio)) {
            this.callbacks.setAwaitingRecordedRetryConsent(true);
            const approved = await this.recordedRetryConsent.request();
            this.callbacks.setAwaitingRecordedRetryConsent(false);
            if (!approved || !this.operationGate.isCurrent(token)) return;
          }
          if (liveEnabled && !text && !hasAudio) {
            this.reportError("No speech detected.");
            return;
          }
          if (!text) {
            text =
              pcm && selected.provider === "local"
                ? await transcribePcm16(pcm, {
                    localModel: selected.localModel,
                    operationId,
                    signal: transcriptionController.signal,
                    audioSeconds,
                  })
                : await transcribeBlob(blob, {
                    ...selected,
                    operationId,
                    signal: transcriptionController.signal,
                    audioSeconds,
                  });
          }
          if (!this.operationGate.isCurrent(token)) return;
          if (text) this.callbacks.onTranscript(text);
          else this.reportError("No speech detected.");
        } catch (error) {
          if (!this.operationGate.isCurrent(token)) return;
          this.reportError(voiceErrorMessage(error));
        } finally {
          this.callbacks.endSlowLoad(slowLoad);
          if (this.liveStart === liveStart) this.liveStart = null;
          if (this.batchOperationId === operationId) this.batchOperationId = null;
          if (this.batchProvider === selected.provider) this.batchProvider = null;
          if (this.transcriptionController === transcriptionController) {
            this.transcriptionController = null;
          }
          if (this.recorder === recorder) this.recorder = null;
          if (this.operationGate.isCurrent(token)) this.callbacks.setTranscribing(false);
          if (this.operationGate.isCurrent(token)) {
            this.callbacks.setLiveTranscript({ committed: "", tentative: "" });
          }
        }
      };
      this.recorder = recorder;
      if (recorder instanceof PcmRecorder) {
        // At the on-device limit the recorder drops further audio: stop and
        // transcribe what was kept instead of looking like it still records.
        // The limit can arrive before capture starts; the pending stop then
        // ends it as soon as it does.
        recorder.onlimit = () => {
          if (!this.operationGate.isCurrent(token)) return;
          this.pendingStop = true;
          if (recorder.state === "recording") recorder.stop();
        };
      }
      if (recorder instanceof PcmRecorder && selected.provider === "local" && selected.localModel) {
        const preview = LocalLivePreview.start(
          selected.localModel,
          this.callbacks.setLiveTranscript,
        );
        localPreview = preview;
        this.localPreview = preview;
        recorder.onchunk = (chunk) => preview.push(chunk);
      }
      if (liveEnabled) {
        this.liveStart = GeminiLiveCapture.start(stream, this.callbacks.setLiveTranscript).catch(
          () => null,
        );
      } else {
        this.liveStart = Promise.resolve(null);
      }
      if (!this.operationGate.isCurrent(token)) {
        transcriptionController.abort();
        this.localPreview?.stop();
        this.localPreview = null;
        void this.liveStart?.then((live) => live?.cancel()).catch(() => {});
        this.liveStart = null;
        this.live = null;
        if (this.recorder === recorder) this.recorder = null;
        if (recorder instanceof PcmRecorder) recorder.dispose();
        else {
          recorder.ondataavailable = null;
          recorder.onstop = null;
        }
        stream.getTracks().forEach((track) => track.stop());
        return;
      }
      startChunkedMediaRecorder(recorder);
      startedAt = performance.now();
      this.operationGate.finishStart(token);
      this.callbacks.setRecording(true);
      if (this.pendingStop && recorder.state !== "inactive") {
        scheduleRecorderStopWithTail(recorder, setTimeout, recorderStopTailMs(recorder));
      }
    } catch (error) {
      this.localPreview?.stop();
      this.localPreview = null;
      const live = this.live;
      this.live = null;
      const liveStart = this.liveStart;
      this.liveStart = null;
      await live?.cancel().catch(() => {});
      void liveStart?.then((capture) => capture?.cancel()).catch(() => {});
      this.transcriptionController?.abort();
      this.transcriptionController = null;
      this.batchOperationId = null;
      this.batchProvider = null;
      const recorder = this.recorder;
      if (recorder instanceof PcmRecorder) recorder.dispose();
      if (!this.operationGate.isCurrent(token)) return;
      this.operationGate.finishStart(token);
      this.recorder = null;
      this.stopTracks();
      this.reportError(microphoneCaptureErrorMessage(error));
    }
  }

  stop(): void {
    this.pendingStop = true;
    const recorder = this.recorder;
    if (recorder && recorder.state !== "inactive") {
      scheduleRecorderStopWithTail(recorder, setTimeout, recorderStopTailMs(recorder));
    }
  }

  async releaseMicrophone(timeoutMs = 2_000): Promise<void> {
    if (this.operationGate.isStarting() && !this.recorder) this.operationGate.cancel();
    else this.stop();
    const deadline = Date.now() + timeoutMs;
    while (this.stream && Date.now() < deadline) {
      await new Promise((resolve) => setTimeout(resolve, 20));
    }
  }

  dispose(): void {
    this.operationGate.cancel();
    this.recordedRetryConsent.resolve(false);
    const recorder = this.recorder;
    this.recorder = null;
    if (recorder instanceof PcmRecorder) recorder.dispose();
    else if (recorder) {
      recorder.ondataavailable = null;
      recorder.onstop = null;
      if (recorder.state !== "inactive") recorder.stop();
    }
    this.chunks = [];
    this.localPreview?.stop();
    this.localPreview = null;
    void this.live?.cancel();
    this.live = null;
    void this.liveStart?.then((live) => live?.cancel()).catch(() => {});
    this.liveStart = null;
    const operationId = this.batchOperationId;
    this.batchOperationId = null;
    const batchProvider = this.batchProvider;
    this.batchProvider = null;
    this.transcriptionController?.abort();
    this.transcriptionController = null;
    if (operationId && batchProvider) void cancelTranscription(batchProvider, operationId);
    this.pendingStop = false;
    this.callbacks.endSlowLoad();
    this.callbacks.setAwaitingRecordedRetryConsent(false);
    this.callbacks.setRecording(false);
    this.callbacks.setTranscribing(false);
    this.callbacks.setLastError(null);
    this.callbacks.setLiveTranscript({ committed: "", tentative: "" });
    this.stopTracks();
  }
}
