// Wave 6.1: On-demand Voice, TTS & Dictation History tool (`aiden_voice`).
//
// Lets attended desktop chats:
// - Inspect TTS & dictation status (`status`)
// - Queue read-aloud of the latest response once the turn settles, or trigger a renderer voice preview (`speak_latest`, `preview_voice`)
// - Stop active speech (`stop_speaking`)
// - Adjust safe TTS / dictation presentation preferences (`set_tts_prefs`, `set_dictation_prefs`)
//   without ever silently enabling cloud TTS or microphone capture
// - Search recent dictation history (`search_dictation_history`) with strict bounds & taint tagging

import type { AgentTool } from "@earendil-works/pi-agent-core";
import { Type } from "typebox";
import { declarePiRuntimeReplay } from "./pi-runtime-tool.js";
import { declareOnDemandSummary } from "./on-demand-tools.js";
import {
  TTS_LIMITS,
  TTS_MODEL_IDS,
  isTtsModelId,
  type TtsDeliveryPreset,
  type TtsModelId,
} from "../../renderer/shared/tts.js";
import { settingsPathLabel } from "../../renderer/shared/settings-section.js";

export const AIDEN_VOICE_TOOL_NAME = "aiden_voice";

export function voiceControlRequiresApproval(toolName: string, args: unknown): boolean {
  if (toolName !== AIDEN_VOICE_TOOL_NAME) return false;
  return (args as { action?: unknown } | undefined)?.action === "search_dictation_history";
}

const MAX_DICTATION_RESULTS = 20;
const MAX_DICTATION_SNIPPET_CHARS = 240;
const MAX_DICTATION_TOTAL_CHARS = 8 * 1024;

export interface VoiceStatusSnapshot {
  tts: {
    enabled: boolean;
    model: TtsModelId;
    voiceId: string | null;
    deliveryPreset: TtsDeliveryPreset;
    credentialReady: boolean;
    synthesisReady: boolean;
    starterVoices: Array<{ id: string; label: string }>;
  };
  dictation: {
    enabled: boolean;
    cleanup: boolean;
    sounds: boolean;
    silenceStop: boolean;
    aidenLiveEnabled: boolean;
  };
}

export interface DictationSearchItem {
  id: string;
  createdAt: number;
  text: string;
  provider: string;
  durationSeconds: number;
  starred?: boolean;
}

export interface VoiceControlPort {
  /** Enforces `appControlPolicy === "safe"` for autonomous mutations and paid TTS triggers. */
  assertVoiceControlAllowed(): Promise<void>;
  /** Enforces `appControlPolicy !== "disabled"` for sensitive local reads (dictation history). */
  assertAppControlEnabled(): Promise<void>;
  /** When false (e.g. `permission === "none"`), dictation history search is blocked entirely. */
  allowDictationHistory?: boolean;
  getStatus(): Promise<VoiceStatusSnapshot>;
  speakLatest(
    messageId?: string,
    signal?: AbortSignal,
  ): Promise<{ queued: boolean; message: string }>;
  previewVoice(signal?: AbortSignal): Promise<{ triggered: boolean; message: string }>;
  stopSpeaking(): Promise<{ stopped: boolean }>;
  updateTtsPrefs(patch: {
    enabled?: false;
    model?: TtsModelId;
    voiceId?: string | null;
    deliveryPreset?: TtsDeliveryPreset;
    deliveryNote?: string;
    inlineCode?: boolean;
    fencedCode?: boolean;
  }): Promise<{ updated: boolean; settings: Omit<VoiceStatusSnapshot["tts"], "starterVoices"> }>;
  updateDictationPrefs(patch: {
    dictationEnabled?: false;
    dictationCleanup?: boolean;
    dictationSounds?: boolean;
    dictationSilenceStop?: boolean;
    aidenLiveEnabled?: false;
  }): Promise<{ updated: boolean; dictation: VoiceStatusSnapshot["dictation"] }>;
  searchDictationHistory(
    query: string | undefined,
    limit: number,
    signal?: AbortSignal,
  ): Promise<DictationSearchItem[]>;
}

const VOICE_PARAMETERS = Type.Object(
  {
    action: Type.Union([
      Type.Literal("status"),
      Type.Literal("speak_latest"),
      Type.Literal("preview_voice"),
      Type.Literal("stop_speaking"),
      Type.Literal("set_tts_prefs"),
      Type.Literal("set_dictation_prefs"),
      Type.Literal("search_dictation_history"),
    ]),
    // speak_latest
    messageId: Type.Optional(Type.String({ minLength: 1, maxLength: 120 })),
    // set_tts_prefs
    enabled: Type.Optional(Type.Boolean()),
    model: Type.Optional(Type.String({ minLength: 1, maxLength: 80 })),
    voiceId: Type.Optional(Type.Union([Type.String({ minLength: 1, maxLength: 80 }), Type.Null()])),
    deliveryPreset: Type.Optional(
      Type.Union([Type.Literal("neutral"), Type.Literal("conversational"), Type.Literal("calm")]),
    ),
    deliveryNote: Type.Optional(Type.String({ maxLength: TTS_LIMITS.deliveryNoteMaxChars })),
    inlineCode: Type.Optional(Type.Boolean()),
    fencedCode: Type.Optional(Type.Boolean()),
    // set_dictation_prefs
    dictationEnabled: Type.Optional(Type.Boolean()),
    dictationCleanup: Type.Optional(Type.Boolean()),
    dictationSounds: Type.Optional(Type.Boolean()),
    dictationSilenceStop: Type.Optional(Type.Boolean()),
    aidenLiveEnabled: Type.Optional(Type.Boolean()),
    // search_dictation_history
    query: Type.Optional(Type.String({ maxLength: 200 })),
    limit: Type.Optional(Type.Integer({ minimum: 1, maximum: MAX_DICTATION_RESULTS })),
  },
  { additionalProperties: false },
);

function jsonResult(value: unknown, outside = false) {
  return {
    content: [{ type: "text" as const, text: JSON.stringify(value) }],
    details: outside ? { outside: true } : null,
  };
}

export function createAidenVoiceTool(port: VoiceControlPort): AgentTool {
  const tool: AgentTool = {
    name: AIDEN_VOICE_TOOL_NAME,
    label: "Voice & Read Aloud",
    description:
      "Control Aiden's Text-to-Speech (read aloud, voice preview, stop speaking, voice/delivery preferences), adjust safe dictation preferences, or search local dictation history.",
    parameters: VOICE_PARAMETERS,
    execute: async (_id, rawArgs, signal) => {
      if (signal?.aborted) throw new Error("Voice action was cancelled.");
      const args = rawArgs as {
        action: string;
        messageId?: string;
        enabled?: boolean;
        model?: string;
        voiceId?: string | null;
        deliveryPreset?: TtsDeliveryPreset;
        deliveryNote?: string;
        inlineCode?: boolean;
        fencedCode?: boolean;
        dictationEnabled?: boolean;
        dictationCleanup?: boolean;
        dictationSounds?: boolean;
        dictationSilenceStop?: boolean;
        aidenLiveEnabled?: boolean;
        query?: string;
        limit?: number;
      };

      switch (args.action) {
        case "status": {
          const status = await port.getStatus();
          if (signal?.aborted) throw new Error("Voice action was cancelled.");
          return jsonResult(status);
        }

        case "speak_latest": {
          await port.assertVoiceControlAllowed();
          if (signal?.aborted) throw new Error("Voice action was cancelled.");
          const res = await port.speakLatest(args.messageId, signal);
          return jsonResult(res);
        }

        case "preview_voice": {
          await port.assertVoiceControlAllowed();
          if (signal?.aborted) throw new Error("Voice action was cancelled.");
          const res = await port.previewVoice(signal);
          return jsonResult(res);
        }

        case "stop_speaking": {
          // Stopping active playback is always safe and immediate.
          const res = await port.stopSpeaking();
          return jsonResult(res);
        }

        case "set_tts_prefs": {
          if (args.enabled === true) {
            throw new Error(
              `Enabling cloud Text-to-Speech requires explicit user confirmation. Open ${settingsPathLabel("tts")} with aiden_open instead.`,
            );
          }
          if (args.model !== undefined && !isTtsModelId(args.model)) {
            throw new Error(
              `Unknown TTS model "${args.model}". Supported models: ${TTS_MODEL_IDS.join(", ")}.`,
            );
          }
          const patch: Parameters<VoiceControlPort["updateTtsPrefs"]>[0] = {};
          if (args.enabled === false) patch.enabled = false;
          if (args.model !== undefined) patch.model = args.model;
          if (args.voiceId !== undefined) patch.voiceId = args.voiceId;
          if (args.deliveryPreset !== undefined) patch.deliveryPreset = args.deliveryPreset;
          if (args.deliveryNote !== undefined) patch.deliveryNote = args.deliveryNote;
          if (args.inlineCode !== undefined) patch.inlineCode = args.inlineCode;
          if (args.fencedCode !== undefined) patch.fencedCode = args.fencedCode;
          if (Object.keys(patch).length === 0) {
            throw new Error("Provide at least one TTS preference to update.");
          }
          await port.assertVoiceControlAllowed();
          if (signal?.aborted) throw new Error("Voice action was cancelled.");
          const res = await port.updateTtsPrefs(patch);
          return jsonResult(res);
        }

        case "set_dictation_prefs": {
          if (args.dictationEnabled === true || args.aidenLiveEnabled === true) {
            throw new Error(
              `Enabling microphone dictation or Aiden Live requires explicit user confirmation. Open ${settingsPathLabel("voice")} with aiden_open instead.`,
            );
          }
          const patch: Parameters<VoiceControlPort["updateDictationPrefs"]>[0] = {};
          if (args.dictationEnabled === false) patch.dictationEnabled = false;
          if (args.dictationCleanup !== undefined) patch.dictationCleanup = args.dictationCleanup;
          if (args.dictationSounds !== undefined) patch.dictationSounds = args.dictationSounds;
          if (args.dictationSilenceStop !== undefined) {
            patch.dictationSilenceStop = args.dictationSilenceStop;
          }
          if (args.aidenLiveEnabled === false) patch.aidenLiveEnabled = false;
          if (Object.keys(patch).length === 0) {
            throw new Error("Provide at least one dictation preference to update.");
          }
          await port.assertVoiceControlAllowed();
          if (signal?.aborted) throw new Error("Voice action was cancelled.");
          const res = await port.updateDictationPrefs(patch);
          return jsonResult(res);
        }

        case "search_dictation_history": {
          if (port.allowDictationHistory === false) {
            throw new Error("Searching dictation history is unavailable in a no-access chat.");
          }
          await port.assertAppControlEnabled();
          if (signal?.aborted) throw new Error("Voice action was cancelled.");
          const limit = Math.min(Math.max(1, args.limit ?? 10), MAX_DICTATION_RESULTS);
          const raw = await port.searchDictationHistory(
            args.query?.trim() || undefined,
            limit,
            signal,
          );
          if (signal?.aborted) throw new Error("Voice action was cancelled.");
          let remaining = MAX_DICTATION_TOTAL_CHARS;
          const entries: DictationSearchItem[] = [];
          const cap = Math.min(raw.length, limit);
          for (let i = 0; i < cap && remaining > 0; i += 1) {
            const item = raw[i]!;
            const snippet = item.text.slice(0, Math.min(MAX_DICTATION_SNIPPET_CHARS, remaining));
            remaining -= snippet.length;
            entries.push({ ...item, text: snippet });
          }
          // Past dictations may contain untrusted text from other apps/windows.
          return jsonResult({ entries, count: entries.length }, true);
        }

        default:
          throw new Error("Unsupported aiden_voice action.");
      }
    },
  };

  return declareOnDemandSummary(
    declarePiRuntimeReplay(tool, "never"),
    "Read responses aloud with TTS, stop speech, adjust voice/dictation preferences, and search dictation history.",
  );
}
