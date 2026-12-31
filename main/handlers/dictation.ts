// IPC handlers bridging the dictation pill renderer to the main-process
// dictation coordinator.

import { createTrustedIpc } from "../platform.js";
import { noArgs, rejectExtraArgs, singleArg, tripleArgs } from "../trusted-ipc-core.js";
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
import { bindTrustedIpcGroup } from "./define-ipc-group.js";
import { DICTATION_IPC_GROUP } from "./core-lazy-groups.js";

const identity = (value: unknown) => value;

export function registerDictationHandlers(): void {
  // `capture` (duration, model, and audio when History keeps it) is validated
  // and size-bounded by the coordinator before anything is stored.
  bindTrustedIpcGroup(DICTATION_IPC_GROUP, createTrustedIpc(), {
    "dictation:result": {
      decode: tripleArgs(identity, identity, identity),
      handle: (_event, operationId, text, capture) =>
        handleDictationResult(text, operationId, capture),
    },
    "dictation:error": {
      decode: tripleArgs(identity, identity, identity),
      handle: (_event, operationId, message, capture) =>
        handleDictationError(message, operationId, capture),
    },
    "dictation:retry": {
      decode: singleArg(identity),
      handle: (_event, operationId) => retryDictation(operationId),
    },
    "dictation:progress": {
      decode: tripleArgs(identity, identity, identity),
      handle: (_event, operationId, progress, audioSeconds) =>
        handleDictationProgress(progress, operationId, audioSeconds),
    },
    "dictation:cancel": {
      decode: noArgs,
      handle: () => cancelDictation(),
    },
    "dictation:ready": {
      decode: noArgs,
      handle: () => handlePillReady(),
    },
    "dictation:stop": {
      decode: noArgs,
      handle: () => stopDictationRecording(),
    },
    // Settings reads which Linux paste tool dictation will use. Null off Linux.
    "dictation:linuxPasteStatus": {
      decode: rejectExtraArgs("dictation:linuxPasteStatus takes no arguments."),
      handle: () => linuxPasteStatus(),
    },
  });
}
