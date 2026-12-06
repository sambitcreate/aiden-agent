// Voice transcription via OpenAI (Whisper / gpt-4o-transcribe) or Google Gemini.
// Reuses the API keys already configured for those providers.

import { GOOGLE_PROVIDER_ID } from "./google-provider.js";
import { configStore } from "./config-store.js";
import { providerRegistry } from "./provider-registry.js";
import {
  geminiTranscriptionTokens,
  isLocalModelProvider,
  openAITranscriptionTokens,
  unreportedUsageRecord,
} from "./usage-accounting.js";
import { usageStore } from "./usage-store.js";
import type { StoredProvider, UsageTokenBreakdown } from "./types.js";
import { listProvidersWithLegacyPiCredentialMigration } from "./legacy-pi-credential-migration.js";
import {
  buildGeminiTranscriptionRequest,
  buildOpenAITranscriptionForm,
  createCloudTranscriber,
  createTranscribeRouter,
  GEMINI_INTERACTIONS_ENDPOINT,
  parseGeminiTranscriptionResponse,
  startTranscriptionDeadline,
  type TranscribeInput,
} from "./transcription-core.js";
import { transcribeLocalOggOpus } from "./local-speech.js";
import { resolveVoiceProviderNow } from "./voice-provider-resolution.js";
import { cloudLanguageHint } from "../../renderer/shared/voice-language.js";
import {
  dictationVocabularyFromSettings,
  dictationVocabularyPrompt,
} from "../../renderer/shared/dictation-vocabulary.js";
import {
  GEMINI_TRANSCRIPTION_MODEL,
  resolveCloudVoiceModel,
} from "../../renderer/shared/voice-models.js";

export async function recordTranscription(input: {
  provider: StoredProvider;
  model: string;
  status: "completed" | "failed";
  tokens?: UsageTokenBreakdown | null;
}): Promise<void> {
  const local = isLocalModelProvider(input.provider);
  if (input.tokens) {
    await usageStore.record({
      source: "voice-transcription",
      providerId: input.provider.id,
      providerLabel: input.provider.label,
      modelId: input.model,
      modelLabel: input.model,
      local,
      status: input.status,
      tokens: input.tokens,
      costStatus: local ? "not-applicable" : "unavailable",
    });
    return;
  }
  await usageStore.record(
    unreportedUsageRecord({
      source: "voice-transcription",
      providerId: input.provider.id,
      providerLabel: input.provider.label,
      modelId: input.model,
      local,
      status: input.status,
    }),
  );
}

async function transcribeOpenAI(input: TranscribeInput): Promise<string> {
  await listProvidersWithLegacyPiCredentialMigration({ includeProviders: false });
  const auth = await providerRegistry.getBuiltinRequestAuth("openai");
  const key = auth?.auth.apiKey;
  if (!key) throw new Error("Set up OpenAI in Settings → Providers to use voice input.");
  const provider = await providerRegistry.selectionProvider("openai");
  if (!provider) throw new Error("OpenAI provider settings are unavailable.");
  const baseUrl = (auth.auth.baseUrl ?? provider.baseUrl ?? "https://api.openai.com/v1").replace(
    /\/$/,
    "",
  );
  const settings = await configStore.getSettings();
  const model = resolveCloudVoiceModel("openai", input.model ?? settings.voiceModel);

  const bytes = Buffer.from(input.audioBase64, "base64");
  const form = buildOpenAITranscriptionForm({
    bytes,
    mimeType: input.mimeType,
    model,
    language: cloudLanguageHint(settings.voiceLanguage),
    prompt: dictationVocabularyPrompt(dictationVocabularyFromSettings(settings)),
  });

  const deadline = startTranscriptionDeadline(bytes.byteLength, input.signal);
  try {
    let response: Response;
    try {
      response = await fetch(`${baseUrl}/audio/transcriptions`, {
        method: "POST",
        headers: { Authorization: `Bearer ${key}` },
        body: form,
        signal: deadline.signal,
      });
    } catch (error) {
      await recordTranscription({ provider, model, status: "failed" });
      throw error;
    }
    if (!response.ok) {
      const body = await response.text().catch(() => "");
      await recordTranscription({ provider, model, status: "failed" });
      throw new Error(
        `Transcription failed: ${response.status} ${response.statusText}${body ? ` — ${body.slice(0, 200)}` : ""}`,
      );
    }
    try {
      const decoded: unknown = await response.json();
      const data =
        decoded && typeof decoded === "object"
          ? (decoded as { text?: unknown; usage?: unknown })
          : {};
      const text = typeof data.text === "string" ? data.text.trim() : "";
      await recordTranscription({
        provider,
        model,
        status: "completed",
        tokens: openAITranscriptionTokens(data.usage),
      });
      return text;
    } catch (error) {
      await recordTranscription({ provider, model, status: "failed" });
      throw error;
    }
  } catch (error) {
    throw deadline.failure(error);
  } finally {
    deadline.dispose();
  }
}

async function transcribeGemini(input: TranscribeInput): Promise<string> {
  await listProvidersWithLegacyPiCredentialMigration({ includeProviders: false });
  const auth = await providerRegistry.getBuiltinRequestAuth(GOOGLE_PROVIDER_ID);
  const key = auth?.auth.apiKey;
  if (!key) throw new Error("Set up Google Gemini in Settings → Providers to use voice input.");
  // Recorded Gemini audio always uses the one-shot companion, even when Live is selected.
  const model = GEMINI_TRANSCRIPTION_MODEL;
  const provider = await providerRegistry.selectionProvider(GOOGLE_PROVIDER_ID);
  if (!provider) throw new Error("Google Gemini provider settings are unavailable.");
  const settings = await configStore.getSettings();
  const language = cloudLanguageHint(settings.voiceLanguage);
  const vocabulary = dictationVocabularyFromSettings(settings);

  const deadline = startTranscriptionDeadline(
    Math.floor((input.audioBase64.length * 3) / 4),
    input.signal,
  );
  try {
    let response: Response;
    try {
      response = await fetch(GEMINI_INTERACTIONS_ENDPOINT, {
        method: "POST",
        headers: {
          "content-type": "application/json",
          "x-goog-api-key": key,
        },
        body: JSON.stringify(
          buildGeminiTranscriptionRequest({
            audioBase64: input.audioBase64,
            mimeType: input.mimeType,
            model,
            language,
            vocabulary,
          }),
        ),
        signal: deadline.signal,
      });
    } catch (error) {
      await recordTranscription({ provider, model, status: "failed" });
      throw error;
    }
    if (!response.ok) {
      const body = await response.text().catch(() => "");
      await recordTranscription({ provider, model, status: "failed" });
      throw new Error(
        `Transcription failed: ${response.status} ${response.statusText}${body ? ` — ${body.slice(0, 200)}` : ""}`,
      );
    }
    try {
      const data = parseGeminiTranscriptionResponse(await response.json());
      await recordTranscription({
        provider,
        model,
        status: "completed",
        tokens: geminiTranscriptionTokens(data.usage),
      });
      return data.text;
    } catch (error) {
      await recordTranscription({ provider, model, status: "failed" });
      throw error;
    }
  } catch (error) {
    throw deadline.failure(error);
  } finally {
    deadline.dispose();
  }
}

/**
 * Cloud transcription of renderer-recorded audio. The renderer's provider must
 * match what main resolves now (see createCloudTranscriber).
 */
export const transcribeCloud = createCloudTranscriber({
  resolve: resolveVoiceProviderNow,
  openai: transcribeOpenAI,
  gemini: transcribeGemini,
});

async function transcribeLocalVoiceNote(
  bytes: Uint8Array,
  modelId: string,
  signal?: AbortSignal,
): Promise<string> {
  const record = (status: "completed" | "failed") =>
    usageStore.record(
      unreportedUsageRecord({
        source: "voice-transcription",
        providerId: "local-voice",
        providerLabel: "On-device voice",
        modelId,
        local: true,
        status,
      }),
    );
  try {
    const text = await transcribeLocalOggOpus(bytes, modelId, signal);
    await record("completed");
    return text;
  } catch (error) {
    await record("failed");
    throw error;
  }
}

/**
 * Transcribes encoded audio (Telegram voice notes) with the resolved voice
 * provider, on-device first.
 */
export const transcribe = createTranscribeRouter({
  resolve: resolveVoiceProviderNow,
  local: { oggOpus: transcribeLocalVoiceNote },
  openai: transcribeOpenAI,
  gemini: transcribeGemini,
});
