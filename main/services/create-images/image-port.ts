import type { AssistantImages, ImageApi, ImageContent, ImageModel, Models, Usage } from "@earendil-works/pi-ai";
import { MAX_IMAGE_REFERENCES } from "../../../renderer/shared/image-generation/types.js";
import type {
  GeneratedImage,
  ImageGenerationFailureCode,
  ImageGenerationPort,
  ImageGenerationPreflight,
  ImageGenerationRequest,
  ImageGenerationResult,
} from "../../../renderer/shared/images/port.js";
import { estimateImageRequestUsd } from "../image-generation/pricing.js";
import { parseGeneratedImages, type ParsedGeneratedImages } from "../pi-model-image-output.js";
import type { PiModelToolsHost } from "../pi-model-tools.js";
import { isStudioAssetMediaType } from "../studio-assets/contract.js";

export type ImageOperationUsage = Parameters<NonNullable<PiModelToolsHost["onUsage"]>>[0];

export const OPENROUTER_IMAGE_TIMEOUT_MS = 5 * 60 * 1_000;
/** Combined decoded reference budget across up to MAX_IMAGE_REFERENCES (14) inputs. */
export const MAX_REFERENCE_TOTAL_BYTES = 24 * 1024 * 1024;
/** Combined decoded pixel budget across up to MAX_IMAGE_REFERENCES (14) inputs. */
export const MAX_REFERENCE_TOTAL_PIXELS = 100_000_000;

export interface ImageCostEstimate {
  usd: number;
  kind: "estimated";
}

export type ImageCostEstimateRequest = Pick<
  ImageGenerationRequest,
  "provider" | "model" | "count" | "resolution" | "quality"
>;

export type PiImageGenerationPort = ImageGenerationPort & {
  estimateCost(request: ImageCostEstimateRequest): ImageCostEstimate | undefined;
};

export interface PiImagePortOptions {
  models: Pick<Models, "getAvailableOfType" | "getModelOfType" | "generateImages">;
  providerLabel(providerId: string): string;
  /**
   * Offline registry hydration before any lookup (listing or a request), since
   * model lookups are synchronous. Never a network refresh.
   */
  prepare?(): Promise<void>;
  /** The Settings → Image Generation default, from the cached runtime snapshot. */
  defaultModel?(): Promise<{ provider: string; id: string } | undefined>;
  /** Maker slug for a model's logo. */
  maker?(providerId: string, modelId: string): string | undefined;
  onUsage?(record: ImageOperationUsage): Promise<void>;
  /** Explicit per-request timeout for OpenRouter calls (matching fal/Replicate's 5 min cap). */
  openRouterTimeoutMs?: number;
}

/** Consent must name the real model, so OpenRouter's routers are never offered. */
const AUTO_ROUTER = /^openrouter\/auto(?:[-/].*)?$/u;

function failed(code: ImageGenerationFailureCode, message: string, usage?: Usage): ImageGenerationResult & { kind: "failed" } {
  return { kind: "failed", code, message: message.slice(0, 1_024), ...(usage ? { usage } : {}) };
}

type ImageModelEntry = ImageModel<ImageApi>;

/** Most references one request may carry: the model's own per-request limit, never above Aiden's. */
export function modelReferenceLimit(model: Pick<ImageModelEntry, "input" | "inputLimits">): number {
  if (!model.input.includes("image")) return 0;
  const own = model.inputLimits?.images?.maxPerRequest;
  return typeof own === "number" && Number.isInteger(own) && own > 0
    ? Math.min(own, MAX_IMAGE_REFERENCES)
    : MAX_IMAGE_REFERENCES;
}

const MAX_REFUSAL_TEXT = 280;

/** A model's caption as one bounded line, so a refusal can be shown without trusting its layout. */
function oneLine(output: AssistantImages["output"]): string {
  const text = output
    .flatMap((item) => (item && typeof item === "object" && item.type === "text" && typeof item.text === "string" ? [item.text] : []))
    .join(" ")
    .replace(/[\p{Cc}\p{Cf}\s]+/gu, " ")
    .trim();
  return text.length > MAX_REFUSAL_TEXT ? `${text.slice(0, MAX_REFUSAL_TEXT - 1).trimEnd()}…` : text;
}

function generationMetadata(request: ImageGenerationRequest): Record<string, unknown> | undefined {
  const metadata: Record<string, unknown> = {};
  if (request.aspectRatio !== undefined) metadata.aspectRatio = request.aspectRatio;
  if (request.count !== undefined) metadata.count = request.count;
  if (request.resolution !== undefined) metadata.resolution = request.resolution;
  if (request.seed !== undefined) metadata.seed = request.seed;
  if (request.negativePrompt !== undefined) metadata.negativePrompt = request.negativePrompt;
  if (request.guidanceScale !== undefined) metadata.guidanceScale = request.guidanceScale;
  if (request.steps !== undefined) metadata.steps = request.steps;
  if (request.outputFormat !== undefined) metadata.outputFormat = request.outputFormat;
  if (request.quality !== undefined) metadata.quality = request.quality;
  return Object.keys(metadata).length > 0 ? metadata : undefined;
}

export function createPiImageGenerationPort(options: PiImagePortOptions): PiImageGenerationPort {
  const account = async (record: ImageOperationUsage) => {
    try {
      await options.onUsage?.(record);
    } catch {
      // Accounting must never hide a paid provider result.
    }
  };

  async function preflight(request: ImageGenerationRequest): Promise<ImageGenerationPreflight> {
    let model: ImageModelEntry | undefined;
    try {
      await options.prepare?.();
      const available = await options.models.getAvailableOfType("image", request.provider, { signal: request.signal });
      model = available.find((entry) => entry.provider === request.provider && entry.id === request.model);
    } catch {
      if (request.signal.aborted) return failed("aborted", "Stopped before sending.");
      return failed("unknown-model", "Image models could not be loaded. Check Settings → Image Generation.");
    }
    if (!model || AUTO_ROUTER.test(model.id)) {
      return failed("unknown-model", "This image model is not available. Choose another model.");
    }
    if (request.references.length > 0 && !model.input.includes("image")) {
      return failed("references-unsupported", "This image model does not accept reference images.");
    }
    if (request.references.length > MAX_IMAGE_REFERENCES) {
      return failed(
        "references-unsupported",
        `This image request has ${request.references.length} reference images. Aiden sends at most ${MAX_IMAGE_REFERENCES}.`,
      );
    }
    const limit = modelReferenceLimit(model);
    if (request.references.length > limit) {
      return failed(
        "references-unsupported",
        `This image request has ${request.references.length} reference images. This model accepts at most ${limit}.`,
      );
    }
    let references: ImageContent[] = [];
    if (request.references.length > 0) {
      try {
        request.signal.throwIfAborted();
        const contents: ImageContent[] = request.references.map((reference) => ({
          type: "image",
          mimeType: reference.mimeType,
          data: Buffer.from(reference.bytes).toString("base64"),
        }));
        const parsed = parseGeneratedImages(contents, {
          name: "Reference image",
          maxImages: MAX_IMAGE_REFERENCES,
          maxTotalBytes: MAX_REFERENCE_TOTAL_BYTES,
        });
        const pixels = parsed.sizes.reduce((sum, size) => sum + size.pixels, 0);
        if (pixels > MAX_REFERENCE_TOTAL_PIXELS) {
          throw new Error("Reference images exceed the 100-million decoded-pixel limit.");
        }
        references = parsed.images;
      } catch (error) {
        if (request.signal.aborted) return failed("aborted", "Stopped before sending.");
        return failed("references-unsupported", error instanceof Error ? error.message : "These reference images cannot be sent.");
      }
    }
    if (request.signal.aborted) return failed("aborted", "Stopped before sending.");
    return { kind: "ready", send: (claim) => send(model, request, references, claim) };
  }

  async function send(
    model: ImageModelEntry,
    request: ImageGenerationRequest,
    references: ImageContent[],
    claim?: () => boolean,
  ): Promise<ImageGenerationResult> {
    const identity = {
      provider: model.provider,
      providerLabel: options.providerLabel(model.provider),
      model: model.id,
      modelLabel: model.name || model.id,
    };
    let dispatched = false;
    let denied = false;
    let timedOut = false;
    let result: AssistantImages;
    const timeoutMs = model.provider === "openrouter" ? (options.openRouterTimeoutMs ?? OPENROUTER_IMAGE_TIMEOUT_MS) : undefined;
    const controller = timeoutMs !== undefined ? new AbortController() : undefined;
    const onCallerAbort = controller ? () => controller.abort(request.signal.reason) : undefined;
    let timer: ReturnType<typeof setTimeout> | undefined;
    if (controller && onCallerAbort) {
      if (request.signal.aborted) {
        controller.abort(request.signal.reason);
      } else {
        request.signal.addEventListener("abort", onCallerAbort, { once: true });
        timer = setTimeout(() => {
          timedOut = true;
          controller.abort("timeout");
        }, timeoutMs);
      }
    }
    const signal = controller ? controller.signal : request.signal;
    const metadata = generationMetadata(request);
    try {
      result = await options.models.generateImages(
        model,
        { input: [{ type: "text", text: request.prompt }, ...references] },
        {
          signal,
          maxRetries: 0,
          ...(timeoutMs !== undefined ? { timeoutMs } : {}),
          ...(metadata ? { metadata } : {}),
          // Pi calls this hook after resolving image auth, immediately before provider dispatch.
          transformHeaders: (headers) => {
            if (!options.models.getModelOfType("image", model.provider, model.id)) {
              throw new Error("Image model disabled before dispatch.");
            }
            if (signal.aborted || (claim && !claim())) {
              denied = true;
              throw new Error("Image request declined before dispatch.");
            }
            dispatched = true;
            return headers;
          },
        },
      );
    } catch (error) {
      // Models.generateImages never rejects; this guards a regression without hiding the outcome.
      if (dispatched) await account({ ...identity, status: request.signal.aborted ? "cancelled" : "failed" });
      if (timedOut && !request.signal.aborted) {
        return failed("provider-error", "The image request timed out.");
      }
      return failed(request.signal.aborted ? "aborted" : "provider-error", error instanceof Error ? error.message : "The image request failed.");
    } finally {
      if (timer !== undefined) clearTimeout(timer);
      if (onCallerAbort) request.signal.removeEventListener("abort", onCallerAbort);
    }
    if (!dispatched) {
      if (request.signal.aborted) return failed("aborted", "Stopped before sending.");
      if (timedOut) return failed("provider-error", "The image request timed out.");
      if (denied) return failed("request-limit", "This run already used every request it was approved for.");
      return failed("unknown-model", "This image model is unavailable. Check Settings → Image Generation.");
    }
    const stopped = !timedOut && (result.stopReason === "aborted" || (result.stopReason !== "stop" && request.signal.aborted));
    await account({
      ...identity,
      ...(result.usage ? { usage: result.usage } : {}),
      status: result.stopReason === "stop" ? "completed" : stopped ? "cancelled" : "failed",
    });
    if (result.stopReason !== "stop") {
      if (timedOut && !request.signal.aborted) {
        return failed("provider-error", "The image request timed out.", result.usage);
      }
      return stopped
        ? failed("aborted", "The image request was stopped.", result.usage)
        : failed("provider-error", result.errorMessage ?? "The provider returned an error.", result.usage);
    }

    // Only stored types count toward the 4-image cap, so an interim GIF cannot push out a valid image.
    const output = Array.isArray(result.output) ? result.output : [];
    const kept = output.filter((item) => !(item && typeof item === "object" && item.type === "image" && !isStudioAssetMediaType(item.mimeType)));
    const droppedType = kept.length < output.length;
    const caption = oneLine(output);
    if (!kept.some((item) => item && typeof item === "object" && item.type === "image")) {
      const none = droppedType ? "The model returned no PNG, JPEG or WebP images." : "The model returned no images.";
      return failed("output-invalid", caption ? `${none} It said: “${caption}”` : none, result.usage);
    }
    let parsed: ParsedGeneratedImages;
    try {
      parsed = parseGeneratedImages(kept, { overflow: "truncate" });
    } catch (error) {
      const message = error instanceof Error ? error.message : "The model returned no images.";
      return failed("output-invalid", caption ? `${message} It said: “${caption}”` : message, result.usage);
    }
    const images: GeneratedImage[] = parsed.images.map((image, index) => {
      const size = parsed.sizes[index]!;
      return { mimeType: image.mimeType, bytes: new Uint8Array(Buffer.from(image.data, "base64")), width: size.width, height: size.height };
    });
    return {
      kind: "images",
      images,
      truncated: parsed.truncated || droppedType,
      ...(parsed.description ? { text: parsed.description } : {}),
      ...(result.usage ? { usage: result.usage } : {}),
      ...(result.responseId ? { responseId: result.responseId } : {}),
    };
  }

  return {
    async listModels(signal) {
      try {
        await options.prepare?.();
      } catch {
        // An image-settings load failure must not block opening or creating a workflow.
        return [];
      }
      const available = await options.models.getAvailableOfType("image", undefined, { signal });
      // A missing default only loses the preselection; the list still loads.
      const preferred = await options.defaultModel?.().catch(() => undefined);
      return available
        .filter((model) => !AUTO_ROUTER.test(model.id))
        .map((model) => {
          const maker = options.maker?.(model.provider, model.id);
          const acceptsReferences = model.input.includes("image");
          return {
            provider: model.provider,
            providerLabel: options.providerLabel(model.provider),
            model: model.id,
            label: model.name || model.id,
            acceptsReferences,
            ...(acceptsReferences ? { maxReferences: modelReferenceLimit(model) } : {}),
            textOutput: model.output.includes("text"),
            ...(preferred?.provider === model.provider && preferred.id === model.id ? { isDefault: true } : {}),
            ...(maker ? { maker } : {}),
          };
        })
        .sort((left, right) => left.providerLabel.localeCompare(right.providerLabel) || left.label.localeCompare(right.label));
    },

    preflight,

    async generate(request) {
      const checked = await preflight(request);
      return checked.kind === "ready" ? checked.send() : checked;
    },

    estimateCost(request) {
      const usd = estimateImageRequestUsd({
        provider: request.provider,
        model: request.model,
        count: request.count,
        resolution: request.resolution,
        quality: request.quality,
      });
      return usd !== undefined ? { usd, kind: "estimated" } : undefined;
    },
  };
}
