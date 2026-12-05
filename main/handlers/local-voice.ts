// IPC handlers for on-device voice: sherpa-onnx engine status, model download
// management, and local transcription. Thin — logic lives in
// services/local-speech.ts and services/local-speech-models.ts.

import { ipcMain, logger } from "../platform.js";
import {
  deleteLocalSpeechModel,
  engineStatus,
  onLocalSpeechState,
  transcribeLocalPcm16,
  warmLocalVoice,
} from "../services/local-speech.js";
import {
  listModels,
  downloadModel,
  cancelDownload,
  isModelInstalled,
} from "../services/local-speech-models.js";
import { configStore } from "../services/config-store.js";
import { preloadLocalVoice } from "../services/local-voice-preload.js";
import { resolveVoiceProviderNow } from "../services/voice-provider-resolution.js";
import { unreportedUsageRecord } from "../services/usage-accounting.js";
import { usageStore } from "../services/usage-store.js";
import { asString } from "../shared/guards.js";
import { pcm16FromIpc } from "./voice-codec.js";
import { rendererDocumentOwner } from "../services/renderer-document-owner.js";
import { localLivePreviews } from "../services/local-speech-live.js";
import {
  finishStreamOrBatch,
  MAX_LIVE_PREVIEW_PUSH_SAMPLES,
} from "../services/local-speech-live-core.js";

const activeLocalTranscriptions = new Map<
  string,
  { controller: AbortController; removeOwnerInvalidation: () => void }
>();

function localOperationKey(ownerId: number, documentId: string, value: unknown): string {
  const operationId = asString(value, "operationId");
  if (operationId.length > 128 || !/^[A-Za-z0-9._:-]+$/u.test(operationId)) {
    throw new Error("Invalid on-device transcription operation.");
  }
  return `${ownerId}:${documentId}:${operationId}`;
}

// Re-exported so the IPC contract surface stays queryable from one module.
export { asString, pcm16FromIpc };

export function registerLocalVoiceHandlers(): void {
  // ── Engine ───────────────────────────────────────────────────────────
  ipcMain.handle("localVoice:status", async () => engineStatus());
  // Model lifecycle for the pill and composer "Loading model…" notice.
  onLocalSpeechState((state) => ipcMain.broadcast("localVoice:state", state));
  // Preload the recognizer when the composer mic starts. Best effort: a failed
  // warm-up is reported by the transcription that follows, not here.
  ipcMain.handle("localVoice:warm", async (_event, id: unknown) => {
    const modelId = asString(id, "id");
    try {
      await warmLocalVoice(modelId);
    } catch {
      // Ignored: transcription surfaces the actionable error.
    }
  });

  // Local-first provider resolution for the composer, pill and Settings.
  ipcMain.handle("voice:resolveProvider", async () => resolveVoiceProviderNow());

  // ── Model management ─────────────────────────────────────────────────
  ipcMain.handle("localModels:list", async () => listModels());
  ipcMain.handle("localModels:download", async (_event, id: unknown) => {
    const modelId = asString(id, "id");
    // Already installed: nothing to fetch, and replacing it would swap files
    // under a recognizer that may have them loaded. Settings only offers
    // Download for missing models, and Aiden Remote skips installed ones too.
    if (isModelInstalled(modelId)) return;
    await downloadModel(modelId);
    // A first download can make it the model dictation uses; load it now.
    void preloadLocalVoice();
  });
  ipcMain.handle("localModels:cancel", async (_event, id: unknown) => {
    return cancelDownload(asString(id, "id"));
  });
  ipcMain.handle("localModels:delete", async (_event, id: unknown) => {
    const modelId = asString(id, "id");
    await deleteLocalSpeechModel(modelId);
    const settings = await configStore.getSettings();
    if (settings.localVoiceModel === modelId)
      await configStore.setSettings({ localVoiceModel: "" });
  });

  // ── Local transcription ──────────────────────────────────────────────
  ipcMain.handle(
    "voice:transcribeLocal",
    async (event, pcm: unknown, modelId: unknown, operationId: unknown) => {
      const owner = rendererDocumentOwner(
        event,
        () => new Error("On-device transcription must come from the active application document."),
      );
      const key = localOperationKey(owner.id, owner.documentId, operationId);
      const parsedModelId = asString(modelId, "modelId");
      const samples = pcm16FromIpc(pcm);
      // A streaming model's live stream becomes the final text (fed the audio it
      // has not seen yet). Any other live preview stops, so no preview decode
      // queues behind the final one.
      const stream = localLivePreviews.takeStream(owner, parsedModelId);
      const previous = activeLocalTranscriptions.get(key);
      previous?.controller.abort();
      previous?.removeOwnerInvalidation();
      const controller = new AbortController();
      const removeOwnerInvalidation = owner.onInvalidated(() => {
        controller.abort();
      });
      activeLocalTranscriptions.set(key, { controller, removeOwnerInvalidation });
      // The usage write must not hold the transcript back from the paste.
      const recordUsage = (status: "completed" | "failed") => {
        void usageStore
          .record(
            unreportedUsageRecord({
              source: "voice-transcription",
              providerId: "local-voice",
              providerLabel: "On-device voice",
              modelId: parsedModelId,
              local: true,
              status,
            }),
          )
          .catch((error: unknown) =>
            logger.warn("local-speech", "Could not record voice usage.", error),
          );
      };
      try {
        const transcript = await finishStreamOrBatch(
          stream,
          samples,
          () => transcribeLocalPcm16(samples, parsedModelId, controller.signal),
          {
            signal: controller.signal,
            onFallback: () =>
              logger.info(
                "local-speech",
                "The live stream had no result; decoding the dictation in batch.",
              ),
          },
        );
        recordUsage("completed");
        return transcript;
      } catch (error) {
        recordUsage("failed");
        throw error;
      } finally {
        removeOwnerInvalidation();
        if (activeLocalTranscriptions.get(key)?.controller === controller) {
          activeLocalTranscriptions.delete(key);
        }
      }
    },
  );
  // ── Live dictation text (models fast enough to decode while you speak) ──
  ipcMain.handle("voice:localLiveStart", (event, modelId: unknown) => {
    const owner = rendererDocumentOwner(
      event,
      () => new Error("Live dictation text must come from the active application document."),
    );
    return localLivePreviews.start(owner, asString(modelId, "modelId"));
  });
  ipcMain.handle("voice:localLivePush", (event, sessionId: unknown, pcm: unknown) => {
    const owner = rendererDocumentOwner(
      event,
      () => new Error("Live dictation text must come from the active application document."),
    );
    localLivePreviews.push(
      owner,
      asString(sessionId, "sessionId"),
      pcm16FromIpc(pcm, MAX_LIVE_PREVIEW_PUSH_SAMPLES),
    );
  });
  ipcMain.handle("voice:localLiveStop", (event, sessionId: unknown) => {
    const owner = rendererDocumentOwner(
      event,
      () => new Error("Live dictation text must come from the active application document."),
    );
    localLivePreviews.stop(owner, asString(sessionId, "sessionId"));
  });
  ipcMain.handle("voice:transcribeLocalCancel", (event, operationId: unknown) => {
    const owner = rendererDocumentOwner(
      event,
      () => new Error("On-device transcription must come from the active application document."),
    );
    const active = activeLocalTranscriptions.get(
      localOperationKey(owner.id, owner.documentId, operationId),
    );
    if (!active) return;
    active.controller.abort();
  });
}
