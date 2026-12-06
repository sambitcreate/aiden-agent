// Microphone capture → transcription for the composer mic button. Thin React
// facade that dynamically loads voice-recorder-engine on first start().

import * as React from "react";
import type { LiveTranscriptSnapshot } from "./live-pcm-capture";
import { useSlowModelLoad } from "./use-slow-model-load";
import type { VoiceRecorderEngine } from "./voice-recorder-engine";

/** The provider is resolved at mic press; callers choose only the cloud model. */
export interface VoiceRecorderOptions {
  model?: string;
  /** The longest on-device recording kept, in 16 kHz samples. Defaults to main's on-device limit. */
  maxRecordingSamples?: number;
  /** Cancels in-flight recording/transcription when the owning chat changes without remounting. */
  resetKey?: string;
}

export function useVoiceRecorder(
  onTranscript: (text: string) => void,
  options: VoiceRecorderOptions,
) {
  const [lastError, setLastError] = React.useState<string | null>(null);
  const [recording, setRecording] = React.useState(false);
  const [transcribing, setTranscribing] = React.useState(false);
  /** An on-device model load outlasted the grace period while transcribing. */
  const { loadingModel, begin: beginSlowLoad, end: endSlowLoad } = useSlowModelLoad();
  const [awaitingRecordedRetryConsent, setAwaitingRecordedRetryConsent] = React.useState(false);
  const [liveTranscript, setLiveTranscript] = React.useState<LiveTranscriptSnapshot>({
    committed: "",
    tentative: "",
  });

  const engineRef = React.useRef<VoiceRecorderEngine | null>(null);
  const engineLoadRef = React.useRef<Promise<VoiceRecorderEngine> | null>(null);
  const generationRef = React.useRef(0);
  const startingWhileLoadingRef = React.useRef(false);
  const pendingStopRef = React.useRef(false);
  const onTranscriptRef = React.useRef(onTranscript);
  onTranscriptRef.current = onTranscript;
  const optionsRef = React.useRef(options);
  optionsRef.current = options;

  const ensureEngine = React.useCallback((): Promise<VoiceRecorderEngine> => {
    if (engineRef.current) return Promise.resolve(engineRef.current);
    if (!engineLoadRef.current) {
      const generation = generationRef.current;
      engineLoadRef.current = import("./voice-recorder-engine").then(({ VoiceRecorderEngine }) => {
        const engine = new VoiceRecorderEngine({
          getOptions: () => optionsRef.current,
          onTranscript: (text) => onTranscriptRef.current(text),
          setLastError,
          setRecording,
          setTranscribing,
          setAwaitingRecordedRetryConsent,
          setLiveTranscript,
          beginSlowLoad,
          endSlowLoad,
        });
        if (generation === generationRef.current && !engineRef.current) {
          engineRef.current = engine;
        }
        return engine;
      });
    }
    return engineLoadRef.current;
  }, [beginSlowLoad, endSlowLoad]);

  const resolveRecordedRetryConsent = React.useCallback((approved: boolean) => {
    setAwaitingRecordedRetryConsent(false);
    engineRef.current?.resolveRecordedRetryConsent(approved);
  }, []);

  const start = React.useCallback(async () => {
    const generation = generationRef.current;
    startingWhileLoadingRef.current = true;
    pendingStopRef.current = false;
    const engine = await ensureEngine();
    const shouldAbort = !startingWhileLoadingRef.current || generation !== generationRef.current;
    startingWhileLoadingRef.current = false;
    if (shouldAbort) {
      if (generation !== generationRef.current || engine !== engineRef.current) engine.dispose();
      return;
    }
    const startPromise = engine.start();
    if (pendingStopRef.current) {
      engine.markPendingStop();
      pendingStopRef.current = false;
    }
    await startPromise;
  }, [ensureEngine]);

  const stop = React.useCallback(() => {
    pendingStopRef.current = true;
    engineRef.current?.stop();
  }, []);

  /**
   * Lets go of the microphone for another capture (Aiden Live). A start still
   * opening the microphone is cancelled, since it has heard nothing yet; a
   * recording stops and is transcribed as usual. Resolves once the capture's
   * tracks have stopped, or after `timeoutMs`.
   */
  const releaseMicrophone = React.useCallback(async (timeoutMs = 2_000) => {
    startingWhileLoadingRef.current = false;
    if (!engineRef.current) return;
    await engineRef.current.releaseMicrophone(timeoutMs);
  }, []);

  React.useEffect(
    () => () => {
      generationRef.current += 1;
      startingWhileLoadingRef.current = false;
      pendingStopRef.current = false;
      engineLoadRef.current = null;
      const engine = engineRef.current;
      engineRef.current = null;
      engine?.dispose();
    },
    [options.resetKey],
  );

  return {
    lastError,
    dismissError: () => setLastError(null),
    recording,
    transcribing,
    loadingModel,
    liveTranscript,
    awaitingRecordedRetryConsent,
    resolveRecordedRetryConsent,
    start,
    stop,
    releaseMicrophone,
  };
}
