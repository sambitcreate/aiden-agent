// Electron wiring for dictation history: the store lives under userData, reads
// its policy from settings, and broadcasts changes so an open History page
// refreshes. Logic lives in dictation-history-core.ts.

import * as path from "node:path";
import { app, clipboard, ipcMain, logger } from "../platform.js";
import { configStore } from "./config-store.js";
import {
  createDictationHistoryRetry,
  DictationHistoryStore,
  type DictationHistoryRecord,
} from "./dictation-history-core.js";
import { resolveDictationHistoryPolicy } from "../../renderer/shared/dictation-history.js";
import {
  applyDictationDictionary,
  parseDictationDictionary,
} from "../../renderer/shared/dictation-dictionary.js";
import { voiceSetupMessage } from "../../renderer/shared/voice-provider.js";
import {
  GEMINI_TRANSCRIPTION_MODEL,
  resolveCloudVoiceModel,
} from "../../renderer/shared/voice-models.js";

export const DICTATION_HISTORY_CHANGED_CHANNEL = "dictation:history-changed";

let store: DictationHistoryStore | null = null;

export function dictationHistory(): DictationHistoryStore {
  store ??= new DictationHistoryStore({
    directory: path.join(app.getPath("userData"), "dictation-history"),
    now: () => Date.now(),
    policy: async () => resolveDictationHistoryPolicy(await configStore.getSettings()),
    onChange: () => ipcMain.broadcast(DICTATION_HISTORY_CHANGED_CHANNEL, {}),
    log: (message, error) => logger.warn("dictation-history", message, error),
  });
  return store;
}

/**
 * Never rejects: a History write must not fail a paste. Resolves whether the
 * entry was written, so a failure can say "Saved to History" only when true.
 */
export function recordDictationHistory(record: DictationHistoryRecord): Promise<boolean> {
  return dictationHistory()
    .record(record)
    .catch((error: unknown) => {
      logger.warn("dictation-history", "Could not save a dictation to History.", error);
      return false;
    });
}

/** Settings changed: apply the new window or audio policy now (off deletes everything). */
export function applyDictationHistorySettings(): void {
  void dictationHistory()
    .prune()
    .catch((error: unknown) =>
      logger.warn("dictation-history", "Could not apply dictation history settings.", error),
    );
}

export const retryDictationHistoryEntry = createDictationHistoryRetry({
  store: {
    get: (id) => dictationHistory().get(id),
    readAudio: (id) => dictationHistory().readAudio(id),
    completeRetry: (id, result) => dictationHistory().completeRetry(id, result),
    failRetry: (id, error) => dictationHistory().failRetry(id, error),
  },
  resolveVoice: async () => {
    const { resolveVoiceProviderNow } = await import("./voice-provider-resolution.js");
    const resolution = await resolveVoiceProviderNow();
    return resolution.kind === "ready"
      ? resolution.provider === "local"
        ? { kind: "ready", provider: "local", modelId: resolution.modelId }
        : { kind: "ready", provider: resolution.provider }
      : { kind: "needs-setup", message: voiceSetupMessage(resolution.reason) };
  },
  transcribeLocal: async (pcm, modelId) => {
    const [{ transcribeLocalPcm16 }, { usageStore }, { unreportedUsageRecord }] = await Promise.all(
      [import("./local-speech.js"), import("./usage-store.js"), import("./usage-accounting.js")],
    );
    // Counted like every other on-device transcription, without holding the result back.
    const recordUsage = (status: "completed" | "failed") => {
      void usageStore
        .record(
          unreportedUsageRecord({
            source: "voice-transcription",
            providerId: "local-voice",
            providerLabel: "On-device voice",
            modelId,
            local: true,
            status,
          }),
        )
        .catch((error: unknown) =>
          logger.warn("dictation-history", "Could not record voice usage.", error),
        );
    };
    try {
      const text = await transcribeLocalPcm16(pcm, modelId, AbortSignal.timeout(10 * 60_000));
      recordUsage("completed");
      return text;
    } catch (error) {
      recordUsage("failed");
      throw error;
    }
  },
  // transcribeCloud sets each request's size-scaled deadline itself; `signal`
  // only carries a chunked retry's overall budget and cancellation.
  transcribeCloud: async (input, provider, signal) => {
    const { transcribeCloud } = await import("./transcription.js");
    return transcribeCloud({ ...input, ...(signal ? { signal } : {}) }, provider);
  },
  applyDictionary: async (text) =>
    applyDictationDictionary(
      text,
      parseDictationDictionary((await configStore.getSettings()).dictationDictionary),
    ),
  writeClipboard: (text) => clipboard.writeText(text),
  cloudModelId: async (provider) =>
    provider === "gemini"
      ? GEMINI_TRANSCRIPTION_MODEL
      : resolveCloudVoiceModel("openai", (await configStore.getSettings()).voiceModel),
});
