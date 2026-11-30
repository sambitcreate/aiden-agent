// Provider-agnostic LLM Prompt enhancement port for Create Images `llm-prompt`
// nodes. Electron-free: main.ts wires it to Aiden's chat model registry and
// Pi completion runtime.
import { randomUUID } from "node:crypto";
import {
  normalizeContext,
  type AssistantMessage,
  type ImageContent,
  type TextContent,
  type Usage,
} from "@earendil-works/pi-ai";
import { isAcpHarnessProvider, unattendedFallbackProviderId } from "../../../renderer/shared/acp-harness.js";
import type { LlmModelOption } from "../../../renderer/shared/images/port.js";
import {
  IMAGE_WORKFLOW_LIMITS,
  type ImageModelRef,
  type LlmPromptPreset,
} from "../../../renderer/shared/images/schema.js";
import { redactAndTruncate } from "../image-generation/adapter-core.js";
import type { ResolvedModelRuntime } from "../model-runtime-core.js";
import { oneOffCallOptions } from "../side-call-prefix.js";
import type { StoredProvider } from "../types.js";
import { assistantUsageRecord, isLocalModelProvider, unreportedUsageRecord } from "../usage-accounting.js";
import type { UsageRequestRecord } from "../usage-store-core.js";

export const LLM_PROMPT_TIMEOUT_MS = 60_000;
const LLM_PROMPT_MAX_TOKENS = 1_024;

export const LLM_PROMPT_PRESET_PROMPTS: Readonly<Record<LlmPromptPreset, string>> = Object.freeze({
  expand:
    "You are an expert image-generation prompt engineer. Expand the user's idea into a vivid, detailed, cohesive image-generation prompt describing subject, composition, lighting, color palette, mood, and texture. Return only the enhanced prompt text with no preamble, quotes, or markdown.",
  "style-transfer":
    "You are an expert art director. Rewrite the prompt to faithfully capture the artistic style, brushwork, palette, and atmosphere described or shown in the reference images while preserving the user's core subject. Return only the final image prompt with no preamble, quotes, or markdown.",
  describe:
    "Describe the provided reference image(s) in rich, precise visual detail suitable as an image-generation prompt (subject, pose, framing, lighting, palette, materials, style). Incorporate any extra direction from the user. Return only the prompt text with no preamble, quotes, or markdown.",
  photorealistic:
    "Transform the user's idea into a crisp, photorealistic photography prompt specifying subject, camera lens, aperture, natural lighting, color grading, environment, and fine detail. Return only the prompt text with no preamble, quotes, or markdown.",
  custom:
    "Refine the user's image-generation prompt according to the instructions. Return only the final prompt text with no preamble, quotes, or markdown.",
});

export type LlmPromptErrorCode =
  | "no-model"
  | "model-unavailable"
  | "aborted"
  | "vision-unsupported"
  | "provider-error"
  | "empty-output";

export class LlmPromptError extends Error {
  constructor(
    readonly code: LlmPromptErrorCode,
    message: string,
  ) {
    super(message);
    this.name = "LlmPromptError";
  }
}

export interface LlmPromptRequest {
  prompt?: string;
  systemPrompt?: string;
  preset?: LlmPromptPreset;
  model?: ImageModelRef;
  references?: readonly { mimeType: string; bytes: Uint8Array }[];
  signal: AbortSignal;
}

export interface LlmPromptResult {
  text: string;
  model: ImageModelRef;
  usage?: Usage;
}

export interface LlmPromptPort {
  listModels(signal?: AbortSignal): Promise<readonly LlmModelOption[]>;
  enhance(request: LlmPromptRequest): Promise<LlmPromptResult>;
}

export interface PiLlmPromptPortOptions {
  /** Configured chat providers from Aiden's config store (offline, never contacts network). */
  listProviders(): Promise<readonly StoredProvider[]>;
  /** User's last selected chat model from settings, used when a node has no explicit model. */
  defaultModel(): Promise<ImageModelRef | undefined>;
  /** Optional check for whether a key-requiring provider currently has credentials configured. */
  hasCredentials?(provider: StoredProvider): Promise<boolean>;
  /** Resolves the Pi runtime for one chat provider + model. */
  resolveRuntime(
    providerId: string,
    modelId: string,
    signal: AbortSignal,
    requestId: string,
  ): Promise<Pick<ResolvedModelRuntime, "provider" | "model" | "apiKey" | "headers" | "streams">>;
  /** Best-effort local usage accounting. */
  onUsage?(record: UsageRequestRecord): Promise<void>;
  timeoutMs?: number;
  newId?: () => string;
}

function assistantText(content: AssistantMessage["content"]): string {
  return content
    .filter((item): item is TextContent => item.type === "text")
    .map((item) => item.text)
    .join("\n")
    .trim();
}

function stripWrappingFormatting(raw: string): string {
  let text = raw.trim();
  const fence = text.match(/^```(?:\w+)?\r?\n([\s\S]*?)\r?\n```$/u);
  if (fence) text = (fence[1] ?? "").trim();
  if (
    text.length >= 2 &&
    ((text.startsWith('"') && text.endsWith('"')) || (text.startsWith("“") && text.endsWith("”")))
  ) {
    text = text.slice(1, -1).trim();
  }
  return text;
}

function boundUtf8(text: string, maxBytes: number): string {
  if (Buffer.byteLength(text, "utf8") <= maxBytes) return text;
  let result = "";
  let bytes = 0;
  for (const ch of text) {
    const len = Buffer.byteLength(ch, "utf8");
    if (bytes + len > maxBytes) break;
    result += ch;
    bytes += len;
  }
  return result.trim();
}

export function resolveLlmSystemPrompt(preset: LlmPromptPreset | undefined, systemPrompt: string | undefined): string {
  const custom = systemPrompt?.trim() ?? "";
  const effectivePreset: LlmPromptPreset = preset ?? (custom ? "custom" : "expand");
  if (effectivePreset === "custom") {
    return custom || LLM_PROMPT_PRESET_PROMPTS.custom;
  }
  const base = LLM_PROMPT_PRESET_PROMPTS[effectivePreset];
  return custom ? `${base}\n\nAdditional instructions:\n${custom}` : base;
}

function modelSupportsVision(provider: StoredProvider, modelId: string): boolean {
  const meta = provider.modelMetadata?.[modelId];
  if (meta && typeof meta.vision === "boolean") return meta.vision;
  return true;
}

export function createPiLlmPromptPort(options: PiLlmPromptPortOptions): LlmPromptPort {
  const newId = options.newId ?? randomUUID;
  const timeoutMs = options.timeoutMs ?? LLM_PROMPT_TIMEOUT_MS;

  const account = async (record: UsageRequestRecord) => {
    try {
      await options.onUsage?.(record);
    } catch {
      // Usage accounting never masks a completion outcome.
    }
  };

  async function listModels(signal?: AbortSignal): Promise<readonly LlmModelOption[]> {
    if (signal?.aborted) throw new LlmPromptError("aborted", "Stopped before listing chat models.");
    let providers: readonly StoredProvider[];
    let preferred: ImageModelRef | undefined;
    try {
      [providers, preferred] = await Promise.all([options.listProviders(), options.defaultModel()]);
    } catch {
      return [];
    }
    const preferredProvider = preferred ? unattendedFallbackProviderId(preferred.provider) : undefined;
    const result: LlmModelOption[] = [];
    for (const provider of providers) {
      if (signal?.aborted) throw new LlmPromptError("aborted", "Stopped before listing chat models.");
      if (isAcpHarnessProvider(provider.id)) continue;
      if (provider.needsKey && options.hasCredentials) {
        let configured = false;
        try {
          configured = await options.hasCredentials(provider);
        } catch {
          configured = false;
        }
        if (!configured) continue;
      }
      const seen = new Set<string>();
      for (const modelId of provider.models) {
        const trimmed = modelId.trim();
        if (!trimmed || seen.has(trimmed)) continue;
        seen.add(trimmed);
        const label = provider.modelMetadata?.[trimmed]?.name?.trim() || trimmed;
        const isDefault = preferredProvider === provider.id && preferred?.id === trimmed;
        result.push({
          provider: provider.id,
          providerLabel: provider.label,
          model: trimmed,
          label,
          supportsVision: modelSupportsVision(provider, trimmed),
          ...(isDefault ? { isDefault: true } : {}),
        });
      }
    }
    return result;
  }

  async function selectModel(requested: ImageModelRef | undefined, signal: AbortSignal): Promise<ImageModelRef> {
    if (requested) {
      if (isAcpHarnessProvider(requested.provider)) {
        throw new LlmPromptError(
          "model-unavailable",
          "Agent harness providers cannot be used in LLM Prompt nodes. Choose a chat model instead.",
        );
      }
      return requested;
    }
    const preferred = await options.defaultModel().catch(() => undefined);
    const fallbackProvider = preferred ? unattendedFallbackProviderId(preferred.provider) : undefined;
    if (fallbackProvider && preferred?.id) {
      return { provider: fallbackProvider, id: preferred.id };
    }
    const available = await listModels(signal);
    const first = available.find((entry) => entry.isDefault) ?? available[0];
    if (!first) {
      throw new LlmPromptError(
        "no-model",
        "No chat model is configured. Add a provider in Settings → Providers to run LLM Prompt nodes.",
      );
    }
    return { provider: first.provider, id: first.model };
  }

  async function enhance(request: LlmPromptRequest): Promise<LlmPromptResult> {
    if (request.signal.aborted) {
      throw new LlmPromptError("aborted", "Stopped before sending.");
    }
    const chosen = await selectModel(request.model, request.signal);
    if (request.signal.aborted) {
      throw new LlmPromptError("aborted", "Stopped before sending.");
    }

    const controller = new AbortController();
    const relay = () => controller.abort(request.signal.reason);
    request.signal.addEventListener("abort", relay, { once: true });
    const timer = setTimeout(() => controller.abort("timeout"), timeoutMs);

    let runtime: Pick<ResolvedModelRuntime, "provider" | "model" | "apiKey" | "headers" | "streams"> | undefined;
    try {
      try {
        runtime = await options.resolveRuntime(chosen.provider, chosen.id, controller.signal, newId());
      } catch (error) {
        if (request.signal.aborted) throw new LlmPromptError("aborted", "Stopped before sending.");
        if (controller.signal.aborted) throw new LlmPromptError("provider-error", "Prompt enhancement timed out.");
        const message =
          error instanceof Error && error.message
            ? error.message
            : "The selected chat model is not configured. Check Settings → Providers.";
        throw new LlmPromptError("model-unavailable", message);
      }

      const references = request.references ?? [];
      const userPrompt = request.prompt?.trim() ?? "";
      const supportsVision = runtime.model.input.includes("image");
      if (references.length > 0 && !supportsVision && userPrompt.length === 0) {
        throw new LlmPromptError(
          "vision-unsupported",
          `Model "${runtime.model.name || chosen.id}" does not accept image inputs. Choose a vision-capable model or connect a text prompt.`,
        );
      }

      const content: (TextContent | ImageContent)[] = [];
      if (references.length > 0 && supportsVision) {
        for (const ref of references.slice(0, IMAGE_WORKFLOW_LIMITS.maxReferences)) {
          content.push({
            type: "image",
            mimeType: ref.mimeType,
            data: Buffer.from(ref.bytes).toString("base64"),
          });
        }
      }
      const textInstruction =
        userPrompt.length > 0
          ? userPrompt
          : references.length > 0
            ? "Create a detailed image-generation prompt based on the provided reference image(s)."
            : "Create a vivid, original image-generation prompt following the instructions.";
      content.push({ type: "text", text: textInstruction });

      const systemPrompt = resolveLlmSystemPrompt(request.preset, request.systemPrompt);
      const message = await runtime.streams
        .streamSimple(
          runtime.model,
          normalizeContext({
            systemPrompt,
            messages: [
              {
                role: "user",
                content,
                timestamp: Date.now(),
              },
            ],
          }),
          oneOffCallOptions({
            apiKey: runtime.apiKey,
            headers: runtime.headers,
            signal: controller.signal,
            temperature: 0.7,
            maxTokens: LLM_PROMPT_MAX_TOKENS,
            timeoutMs,
            maxRetries: 0,
          }),
        )
        .result();

      await account(
        assistantUsageRecord({
          message,
          provider: runtime.provider,
          model: runtime.model,
          source: "create-images",
        }),
      );

      if (request.signal.aborted) {
        throw new LlmPromptError("aborted", "Prompt enhancement was stopped.");
      }
      if (message.stopReason === "aborted") {
        if (controller.signal.aborted) {
          throw new LlmPromptError("provider-error", "Prompt enhancement timed out.");
        }
        throw new LlmPromptError("aborted", "Prompt enhancement was stopped.");
      }
      if (message.stopReason === "error") {
        throw new LlmPromptError(
          "provider-error",
          redactAndTruncate(message.errorMessage || "The chat model failed to enhance this prompt.", [runtime.apiKey], 1_024),
        );
      }
      const cleaned = boundUtf8(stripWrappingFormatting(assistantText(message.content)), IMAGE_WORKFLOW_LIMITS.maxPromptBytes);
      if (cleaned.length === 0) {
        throw new LlmPromptError("empty-output", "The chat model returned an empty prompt.");
      }
      return {
        text: cleaned,
        model: { provider: chosen.provider, id: chosen.id },
        usage: message.usage,
      };
    } catch (error) {
      if (error instanceof LlmPromptError) throw error;
      if (runtime) {
        await account(
          unreportedUsageRecord({
            source: "create-images",
            providerId: runtime.provider.id,
            providerLabel: runtime.provider.label,
            modelId: runtime.model.id,
            modelLabel: runtime.model.name,
            local: isLocalModelProvider(runtime.provider),
            status: request.signal.aborted ? "cancelled" : "failed",
          }),
        );
      }
      if (request.signal.aborted) {
        throw new LlmPromptError("aborted", "Prompt enhancement was stopped.");
      }
      if (controller.signal.aborted) {
        throw new LlmPromptError("provider-error", "Prompt enhancement timed out.");
      }
      throw new LlmPromptError(
        "provider-error",
        redactAndTruncate(
          error instanceof Error && error.message ? error.message : "The chat model failed to enhance this prompt.",
          [runtime?.apiKey],
          1_024,
        ),
      );
    } finally {
      clearTimeout(timer);
      request.signal.removeEventListener("abort", relay);
    }
  }

  return { listModels, enhance };
}
