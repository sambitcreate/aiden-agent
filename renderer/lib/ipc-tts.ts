import { invoke, onNotification } from "./ipc-bridge";
import type {
  TtsJobSnapshot,
  TtsSafeError,
  TtsServiceEvent,
  TtsSettingsV1,
  TtsSourceRef,
} from "../shared/tts";

type TtsSettings = TtsSettingsV1;

export interface TtsAudioReadResult {
  bytes: Uint8Array;
  mimeType: "audio/wav" | "audio/l16";
  sampleRate: number;
  channels: number;
  segmentBytes: number;
  nextOffset: number;
  complete: boolean;
}

export const ttsApi = {
  status: (chatId?: string) =>
    invoke<{
      settings: TtsSettings;
      settingsRevision: string;
      credentialReady: boolean;
      credentialSourceLabel: string;
      synthesisReady: boolean;
      latestSource: {
        source: TtsSourceRef | null;
        reason: string;
      };
      job: TtsJobSnapshot | null;
    }>("tts:status", chatId ? { chatId } : {}),
  updateSettings: (expectedRevision: string, patch: unknown) =>
    invoke<{ settings: TtsSettings; settingsRevision: string }>("tts:settings:update", {
      expectedRevision,
      patch,
    }),
  setDedicatedCredential: (apiKey: string) =>
    invoke<{ ok: true }>("tts:credential:set", { apiKey }),
  clearDedicatedCredential: () => invoke<{ ok: true }>("tts:credential:clear"),
  starterVoices: () =>
    invoke<Array<{ providerVoiceId: string; name: string; kind: "prebuilt" }>>(
      "tts:voices:starter",
    ),
  preview: () =>
    invoke<{ ok: true; snapshot: TtsJobSnapshot } | { ok: false; error: TtsSafeError }>(
      "tts:preview",
    ),
  start: (request: { requestId: string; source: TtsSourceRef; settingsRevision: string }) =>
    invoke<{ ok: true; snapshot: TtsJobSnapshot } | { ok: false; error: TtsSafeError }>(
      "tts:start",
      request,
    ),
  readAudio: (jobId: string, segment: number, offset: number, maxBytes: number) =>
    invoke<TtsAudioReadResult | null>("tts:audio:read", {
      jobId,
      segment,
      offset,
      maxBytes,
    }),
  pause: () => invoke<TtsJobSnapshot | null>("tts:pause"),
  resume: () => invoke<TtsJobSnapshot | null>("tts:resume"),
  stop: () => invoke<{ ok: true }>("tts:stop"),
  clearCache: () => invoke<{ ok: true }>("tts:cache:clear"),
  onEvent: (handler: (event: TtsServiceEvent) => void) =>
    onNotification<TtsServiceEvent>("tts:event", handler),
};
