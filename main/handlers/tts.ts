// TTS IPC handlers: strict payload parsing, document-owner validation, and
// delegation to the main-owned application service.

import { createTrustedIpc } from "../platform.js";
import { noArgs, singleArg } from "../trusted-ipc-core.js";
import { bindTrustedIpcGroup } from "./define-ipc-group.js";
import { TTS_IPC_GROUP } from "./feature-lazy-groups.js";
import { rendererDocumentOwner } from "../services/renderer-document-owner.js";
import {
  ttsService,
  setDedicatedTtsKey,
  clearDedicatedTtsKey,
} from "../services/tts/service-main.js";
import { parseTtsStartRequest, TTS_LIMITS } from "../../renderer/shared/tts.js";
import { TtsStartError } from "../services/tts/service.js";

function owner(event: Electron.IpcMainInvokeEvent) {
  return rendererDocumentOwner(
    event,
    () => new Error("Text to Speech must be controlled by the active application document."),
  );
}

function asRecord(value: unknown): Record<string, unknown> {
  if (typeof value !== "object" || value === null || Array.isArray(value)) {
    throw new Error("Invalid Text to Speech request.");
  }
  return value as Record<string, unknown>;
}

function optionalChatId(value: unknown): string | undefined {
  if (value === undefined || value === null) return undefined;
  if (typeof value !== "string" || value.length === 0 || value.length > 200) {
    throw new Error("Invalid chat reference.");
  }
  return value;
}

function asNonEmptyString(value: unknown, label: string, maxLength: number): string {
  if (typeof value !== "string" || value.length === 0 || value.length > maxLength) {
    throw new Error(`Invalid ${label}.`);
  }
  return value;
}

function boundedIndex(value: unknown, label: string, max: number): number {
  if (typeof value !== "number" || !Number.isSafeInteger(value) || value < 0 || value > max) {
    throw new Error(`Invalid ${label}.`);
  }
  return value;
}

export function registerTtsHandlers(): void {
  bindTrustedIpcGroup(TTS_IPC_GROUP, createTrustedIpc(), {
    "tts:status": {
      decode: singleArg((input) => input),
      handle: async (event, input) => {
        const request = input === undefined ? {} : asRecord(input);
        return ttsService.status(owner(event), optionalChatId(request.chatId));
      },
    },

    "tts:settings:update": {
      decode: singleArg((input) => input),
      handle: async (event, input) => {
        const request = asRecord(input);
        const expectedRevision = asNonEmptyString(
          request.expectedRevision,
          "settings revision",
          128,
        );
        // parseTtsSettingsPatch rejects unknown or secret-bearing fields.
        return ttsService.updateSettings(owner(event), expectedRevision, request.patch);
      },
    },

    "tts:credential:set": {
      decode: singleArg((input) => input),
      handle: async (event, input) => {
        const currentOwner = owner(event);
        const request = asRecord(input);
        ttsService.stop(currentOwner);
        await setDedicatedTtsKey(
          asNonEmptyString(request.apiKey, "Google API key", 512),
          () => !currentOwner.isDestroyed(),
        );
        return { ok: true };
      },
    },

    "tts:credential:clear": {
      decode: noArgs,
      handle: async (event) => {
        const currentOwner = owner(event);
        ttsService.stop(currentOwner);
        await clearDedicatedTtsKey(() => !currentOwner.isDestroyed());
        return { ok: true };
      },
    },

    "tts:voices:starter": {
      decode: noArgs,
      handle: async (event) => {
        owner(event);
        return ttsService.listStarterVoices();
      },
    },

    "tts:preview": {
      decode: noArgs,
      handle: async (event) => {
        try {
          return { ok: true as const, snapshot: await ttsService.startPreview(owner(event)) };
        } catch (error) {
          if (error instanceof TtsStartError) return { ok: false as const, error: error.safe };
          throw error;
        }
      },
    },

    "tts:start": {
      decode: singleArg((input) => input),
      handle: async (event, input) => {
        const request = parseTtsStartRequest(input);
        try {
          return { ok: true as const, snapshot: await ttsService.start(owner(event), request) };
        } catch (error) {
          if (error instanceof TtsStartError) return { ok: false as const, error: error.safe };
          throw error;
        }
      },
    },

    "tts:audio:read": {
      decode: singleArg((input) => input),
      handle: (event, input) => {
        const request = asRecord(input);
        const jobId = asNonEmptyString(request.jobId, "job reference", 128);
        const segment = boundedIndex(request.segment, "segment index", 10_000);
        const offset = boundedIndex(request.offset, "audio offset", 1 << 30);
        const maxBytes = boundedIndex(
          request.maxBytes,
          "audio read size",
          TTS_LIMITS.audioReadMaxBytes,
        );
        const result = ttsService.readAudio(owner(event), jobId, segment, offset, maxBytes);
        if (!result) return null;
        // Serialize as plain data: bytes become a transferable buffer.
        return {
          bytes: result.bytes,
          mimeType: result.mimeType,
          sampleRate: result.sampleRate,
          channels: result.channels,
          segmentBytes: result.segmentBytes,
          nextOffset: result.nextOffset,
          complete: result.complete,
        };
      },
    },

    "tts:pause": {
      decode: noArgs,
      handle: (event) => ttsService.pause(owner(event)),
    },
    "tts:resume": {
      decode: noArgs,
      handle: (event) => ttsService.resume(owner(event)),
    },
    "tts:stop": {
      decode: noArgs,
      handle: (event) => {
        ttsService.stop(owner(event));
        return { ok: true };
      },
    },

    "tts:cache:clear": {
      decode: noArgs,
      handle: (event) => {
        ttsService.clearCache(owner(event));
        return { ok: true };
      },
    },
  });
}
