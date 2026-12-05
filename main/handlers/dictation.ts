// IPC handlers bridging the dictation pill renderer to the main-process
// dictation coordinator.

import { ipcMain } from "../platform.js";
import { isCurrentPillEvent } from "../windows/pill-window.js";
import {
  cancelDictation,
  handleDictationError,
  handleDictationProgress,
  handleDictationResult,
  handlePillReady,
  linuxPasteStatus,
  retryDictation,
  stopDictationRecording,
} from "../services/dictation.js";

export function registerDictationHandlers(): void {
  // `capture` (duration, model, and audio when History keeps it) is validated
  // and size-bounded by the coordinator before anything is stored.
  ipcMain.handle(
    "dictation:result",
    (event, operationId: unknown, text: unknown, capture: unknown) => {
      if (!isCurrentPillEvent(event)) throw new Error("Untrusted dictation result sender.");
      return handleDictationResult(text, operationId, capture);
    },
  );
  ipcMain.handle(
    "dictation:error",
    (event, operationId: unknown, message: unknown, capture: unknown) => {
      if (!isCurrentPillEvent(event)) throw new Error("Untrusted dictation error sender.");
      return handleDictationError(message, operationId, capture);
    },
  );
  ipcMain.handle("dictation:retry", (event, operationId: unknown) => {
    if (!isCurrentPillEvent(event)) throw new Error("Untrusted dictation retry sender.");
    return retryDictation(operationId);
  });
  ipcMain.handle(
    "dictation:progress",
    (event, operationId: unknown, progress: unknown, audioSeconds: unknown) => {
      if (!isCurrentPillEvent(event)) throw new Error("Untrusted dictation progress sender.");
      return handleDictationProgress(progress, operationId, audioSeconds);
    },
  );
  ipcMain.handle("dictation:cancel", (event) => {
    if (!isCurrentPillEvent(event)) throw new Error("Untrusted dictation cancel sender.");
    return cancelDictation();
  });
  ipcMain.handle("dictation:ready", (event) => {
    if (!isCurrentPillEvent(event)) throw new Error("Untrusted dictation ready sender.");
    return handlePillReady();
  });
  ipcMain.handle("dictation:stop", (event) => {
    if (!isCurrentPillEvent(event)) throw new Error("Untrusted dictation stop sender.");
    return stopDictationRecording();
  });
  // Settings reads which Linux paste tool dictation will use. Null off Linux.
  ipcMain.handle("dictation:linuxPasteStatus", (_event, ...args: unknown[]) => {
    if (args.length > 0) throw new Error("dictation:linuxPasteStatus takes no arguments.");
    return linuxPasteStatus();
  });
}
