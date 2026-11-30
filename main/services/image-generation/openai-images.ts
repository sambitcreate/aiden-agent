// Direct OpenAI image generation (gpt-image-1, gpt-image-1-mini, dall-e-3) as
// a Pi `ProviderImages` implementation for the Aiden-owned image API
// "openai-images". Never rejects.

import type { ImageContent, ProviderImages, Usage } from "@earendil-works/pi-ai";
import {
  imageAspectRatioValue,
  type ImageAspectRatio,
} from "../../../renderer/shared/image-generation/aspect-ratio.js";
import {
  MAX_IMAGE_REFERENCES,
  type ImageModelAdapter,
} from "../../../renderer/shared/image-generation/types.js";
import { MAX_GENERATED_IMAGES } from "../pi-model-image-output.js";
import {
  addTokenUsage,
  clampReferenceLimit,
  downloadImage,
  emptyResult,
  estimateImageRequestUsd,
  extensionForMime,
  extractReportedCostUsd,
  failureResult,
  httpFailure,
  imageBatchResponseBytes,
  imageBlob,
  imageFromBase64,
  ImageAdapterError,
  isSimpleModelId,
  NO_REFERENCES,
  promptFromContext,
  readJson,
  record,
  referenceLimitError,
  referencesFromContext,
  requestedImageParams,
  requestScope,
  SINGLE_IMAGE_RESPONSE_BYTES,
  validatedOutput,
  withUsageCost,
  type AdapterDeps,
  type RequestScope,
} from "./adapter-core.js";

export const OPENAI_IMAGES_API = "openai-images";
export const OPENAI_API_BASE = "https://api.openai.com/v1";
const PROVIDER = "OpenAI";
const GPT_IMAGE_SIZES = new Set(["1024x1024", "1536x1024", "1024x1536", "auto"]);
const DALLE3_SIZES = new Set(["1024x1024", "1792x1024", "1024x1792"]);
const OPENAI_IMAGE_HOST = "oaidalleapiprodscus.blob.core.windows.net";

type OpenAIAdapter = Extract<ImageModelAdapter, { kind: "openai" }>;

export interface OpenAIImagesDeps extends AdapterDeps {
  metadata(modelId: string): OpenAIAdapter | undefined;
}

export function isOpenAIModelId(value: string): boolean {
  return isSimpleModelId(value);
}

function resolveOpenAISize(
  explicit: string | undefined,
  aspectRatio: ImageAspectRatio | undefined,
  allowed: ReadonlySet<string>,
  landscape: string,
  portrait: string,
): string | undefined {
  if (explicit) {
    const normalized = explicit.trim().toLowerCase();
    if (allowed.has(normalized)) return normalized;
  }
  if (!aspectRatio) return undefined;
  const ratio = imageAspectRatioValue(aspectRatio);
  if (ratio === 1) return "1024x1024";
  return ratio > 1 ? landscape : portrait;
}

function gptImageQuality(value: string | undefined): string | undefined {
  if (!value) return undefined;
  const normalized = value.trim().toLowerCase();
  if (normalized === "low" || normalized === "medium" || normalized === "high" || normalized === "auto") {
    return normalized;
  }
  if (normalized === "standard") return "medium";
  if (normalized === "hd") return "high";
  return undefined;
}

function dalle3Quality(value: string | undefined): string | undefined {
  if (!value) return undefined;
  const normalized = value.trim().toLowerCase();
  if (normalized === "standard" || normalized === "hd") return normalized;
  if (normalized === "low" || normalized === "medium") return "standard";
  if (normalized === "high") return "hd";
  return undefined;
}

function addOpenAIUsage(current: Usage | undefined, raw: unknown): Usage | undefined {
  const usage = record(raw);
  if (!usage) return current;
  return addTokenUsage(current, {
    input: usage.input_tokens,
    output: usage.output_tokens,
    total: usage.total_tokens,
  });
}

async function parseOpenAIImages(
  payload: unknown,
  fallbackMime: string | undefined,
  scope: RequestScope,
): Promise<ImageContent[]> {
  const body = record(payload);
  const data = body?.data;
  if (!Array.isArray(data)) throw new ImageAdapterError("OpenAI returned output Aiden can't read.");
  const images: ImageContent[] = [];
  for (const itemRaw of data.slice(0, MAX_GENERATED_IMAGES)) {
    const item = record(itemRaw);
    if (!item) continue;
    if (typeof item.b64_json === "string") {
      images.push(imageFromBase64(item.b64_json, fallbackMime, PROVIDER));
    } else if (typeof item.url === "string") {
      images.push(
        await downloadImage(item.url, {
          provider: PROVIDER,
          allowHost: (host) => host === OPENAI_IMAGE_HOST,
          fetch: scope.fetch,
          signal: scope.signal,
        }),
      );
    }
  }
  return images;
}

export function openaiImagesApi(deps: OpenAIImagesDeps): ProviderImages {
  return {
    async generateImages(model, context, options) {
      const result = emptyResult(model);
      let scope: RequestScope | undefined;
      let key: string | undefined;
      try {
        scope = requestScope(options, deps);
        key = options?.apiKey?.trim();
        if (!key) throw new ImageAdapterError("Add an OpenAI key in Settings → Image Generation.");
        if (!isOpenAIModelId(model.id)) throw new ImageAdapterError("This OpenAI model id isn't valid.");
        const meta = deps.metadata(model.id);
        if (!meta) throw new ImageAdapterError("This OpenAI model isn't set up in Aiden.");
        const prompt = promptFromContext(context);
        if (!prompt) throw new ImageAdapterError("Describe the image to generate.");

        const references = referencesFromContext(context);
        const params = requestedImageParams(options);
        const count = params.count ?? 1;
        const auth = { authorization: `Bearer ${key}` };

        if (meta.family === "dall-e-3") {
          if (references.length > 0) throw new ImageAdapterError(NO_REFERENCES);
          const size = resolveOpenAISize(params.size ?? params.resolution, params.aspectRatio, DALLE3_SIZES, "1792x1024", "1024x1792");
          const quality = dalle3Quality(params.quality);
          const collected: ImageContent[] = [];
          let usage: Usage | undefined;
          let reportedCost: number | undefined;

          for (let index = 0; index < count && collected.length < count; index += 1) {
            const response = await scope.fetch(`${OPENAI_API_BASE}/images/generations`, {
              method: "POST",
              headers: { ...auth, "content-type": "application/json" },
              body: JSON.stringify({
                model: model.id,
                prompt,
                n: 1,
                response_format: "b64_json",
                ...(size ? { size } : {}),
                ...(quality ? { quality } : {}),
              }),
              redirect: "error",
              signal: scope.signal,
            });
            if (!response.ok) throw await httpFailure(response, PROVIDER, scope.signal);
            const payload = await readJson(response, PROVIDER, scope.signal, SINGLE_IMAGE_RESPONSE_BYTES);
            usage = addOpenAIUsage(usage, record(payload)?.usage);
            const attemptCost = extractReportedCostUsd(payload);
            if (attemptCost !== undefined) reportedCost = (reportedCost ?? 0) + attemptCost;
            const parsed = await parseOpenAIImages(payload, "image/png", scope);
            for (const image of parsed) {
              if (collected.length < count) collected.push(image);
            }
          }
          result.output = validatedOutput(collected, PROVIDER);
          const accounted = withUsageCost(
            usage,
            reportedCost,
            estimateImageRequestUsd({
              provider: "openai",
              model: model.id,
              count: result.output.length,
              size,
              resolution: params.resolution,
              quality,
            }),
          );
          if (accounted) result.usage = accounted;
          return result;
        }

        // `gpt-image` family (`gpt-image-1`, `gpt-image-1-mini`, etc.).
        const size = resolveOpenAISize(params.size ?? params.resolution, params.aspectRatio, GPT_IMAGE_SIZES, "1536x1024", "1024x1536");
        const quality = gptImageQuality(params.quality);
        const outputFormat = params.outputFormat;
        const fallbackMime = outputFormat ? `image/${outputFormat}` : "image/png";
        const maxResponseBytes = imageBatchResponseBytes(count);

        let response: Response;
        if (references.length > 0) {
          if (!model.input.includes("image")) throw new ImageAdapterError(NO_REFERENCES);
          const max = clampReferenceLimit(meta.maxReferences, MAX_IMAGE_REFERENCES);
          if (references.length > max) throw referenceLimitError(max);
          const form = new FormData();
          form.append("model", model.id);
          form.append("prompt", prompt);
          form.append("n", String(count));
          if (size) form.append("size", size);
          if (quality) form.append("quality", quality);
          if (outputFormat) form.append("output_format", outputFormat);
          const fieldName = references.length > 1 ? "image[]" : "image";
          references.forEach((image, index) => {
            form.append(fieldName, imageBlob(image), `reference-${index + 1}.${extensionForMime(image.mimeType)}`);
          });
          response = await scope.fetch(`${OPENAI_API_BASE}/images/edits`, {
            method: "POST",
            headers: auth,
            body: form,
            redirect: "error",
            signal: scope.signal,
          });
        } else {
          response = await scope.fetch(`${OPENAI_API_BASE}/images/generations`, {
            method: "POST",
            headers: { ...auth, "content-type": "application/json" },
            body: JSON.stringify({
              model: model.id,
              prompt,
              n: count,
              ...(size ? { size } : {}),
              ...(quality ? { quality } : {}),
              ...(outputFormat ? { output_format: outputFormat } : {}),
            }),
            redirect: "error",
            signal: scope.signal,
          });
        }

        if (!response.ok) throw await httpFailure(response, PROVIDER, scope.signal);
        const payload = await readJson(response, PROVIDER, scope.signal, maxResponseBytes);
        const usage = addOpenAIUsage(undefined, record(payload)?.usage);
        const images = await parseOpenAIImages(payload, fallbackMime, scope);
        result.output = validatedOutput(images, PROVIDER);
        const accounted = withUsageCost(
          usage,
          extractReportedCostUsd(payload),
          estimateImageRequestUsd({
            provider: "openai",
            model: model.id,
            count: result.output.length,
            size,
            resolution: params.resolution,
            quality,
          }),
        );
        if (accounted) result.usage = accounted;
        return result;
      } catch (error) {
        return failureResult(result, error, PROVIDER, scope, key);
      }
    },
  };
}
