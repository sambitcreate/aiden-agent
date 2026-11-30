// Direct Google Gemini & Imagen image generation as a Pi `ProviderImages`
// implementation for the Aiden-owned image API "google-images". Never rejects.

import type { ImageContent, ProviderImages, Usage } from "@earendil-works/pi-ai";
import {
  MAX_IMAGE_REFERENCES,
  type ImageModelAdapter,
} from "../../../renderer/shared/image-generation/types.js";
import { MAX_GENERATED_IMAGES } from "../pi-model-image-output.js";
import {
  addTokenUsage,
  clampReferenceLimit,
  emptyResult,
  estimateImageRequestUsd,
  extractReportedCostUsd,
  failureResult,
  httpFailure,
  imageBatchResponseBytes,
  imageFromBase64,
  ImageAdapterError,
  isSimpleModelId,
  NO_REFERENCES,
  parseResolutionTier,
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

export const GOOGLE_IMAGES_API = "google-images";
export const GOOGLE_API_BASE = "https://generativelanguage.googleapis.com/v1beta";
const PROVIDER = "Google Gemini";

type GoogleAdapter = Extract<ImageModelAdapter, { kind: "google" }>;

export interface GoogleImagesDeps extends AdapterDeps {
  metadata(modelId: string): GoogleAdapter | undefined;
}

export function isGoogleModelId(value: string): boolean {
  return isSimpleModelId(value);
}

function addGoogleUsage(current: Usage | undefined, raw: unknown): Usage | undefined {
  const usage = record(raw);
  if (!usage) return current;
  return addTokenUsage(current, {
    input: usage.promptTokenCount,
    output: usage.candidatesTokenCount,
    total: usage.totalTokenCount,
  });
}

function parseGeminiImages(payload: unknown): { images: ImageContent[]; text?: string; blockReason?: string } {
  const body = record(payload);
  if (!body) throw new ImageAdapterError("Google Gemini returned output Aiden can't read.");
  const promptFeedback = record(body.promptFeedback);
  const blockReason = typeof promptFeedback?.blockReason === "string" ? promptFeedback.blockReason : undefined;
  const candidates = Array.isArray(body.candidates) ? body.candidates : [];
  const images: ImageContent[] = [];
  const texts: string[] = [];
  let finishReason: string | undefined;

  for (const candidateRaw of candidates) {
    const candidate = record(candidateRaw);
    if (!finishReason && typeof candidate?.finishReason === "string") finishReason = candidate.finishReason;
    const parts = Array.isArray(record(candidate?.content)?.parts)
      ? (record(candidate?.content)!.parts as unknown[])
      : [];
    for (const partRaw of parts) {
      const part = record(partRaw);
      if (!part) continue;
      if (typeof part.text === "string" && part.text.trim()) texts.push(part.text.trim());
      const inline = record(part.inlineData ?? part.inline_data);
      if (inline && typeof inline.data === "string") {
        const mime =
          typeof inline.mimeType === "string"
            ? inline.mimeType
            : typeof inline.mime_type === "string"
              ? inline.mime_type
              : undefined;
        images.push(imageFromBase64(inline.data, mime, PROVIDER));
      }
    }
  }

  return {
    images,
    ...(texts.length > 0 ? { text: texts.join(" ") } : {}),
    ...(blockReason
      ? { blockReason }
      : finishReason && finishReason !== "STOP"
        ? { blockReason: finishReason }
        : {}),
  };
}

function parseImagenImages(payload: unknown): ImageContent[] {
  const body = record(payload);
  const predictions = body?.predictions;
  if (!Array.isArray(predictions)) throw new ImageAdapterError("Google Gemini returned output Aiden can't read.");
  const images: ImageContent[] = [];
  for (const entryRaw of predictions.slice(0, MAX_GENERATED_IMAGES)) {
    const entry = record(entryRaw);
    const data = entry?.bytesBase64Encoded;
    if (typeof data !== "string") continue;
    const mime = typeof entry?.mimeType === "string" ? entry.mimeType : undefined;
    images.push(imageFromBase64(data, mime, PROVIDER));
  }
  return images;
}

export function googleImagesApi(deps: GoogleImagesDeps): ProviderImages {
  return {
    async generateImages(model, context, options) {
      const result = emptyResult(model);
      let scope: RequestScope | undefined;
      let key: string | undefined;
      try {
        scope = requestScope(options, deps);
        key = options?.apiKey?.trim();
        if (!key) throw new ImageAdapterError("Add a Google Gemini key in Settings → Image Generation.");
        if (!isGoogleModelId(model.id)) throw new ImageAdapterError("This Google Gemini model id isn't valid.");
        const meta = deps.metadata(model.id);
        if (!meta) throw new ImageAdapterError("This Google Gemini model isn't set up in Aiden.");
        const prompt = promptFromContext(context);
        if (!prompt) throw new ImageAdapterError("Describe the image to generate.");

        const references = referencesFromContext(context);
        const params = requestedImageParams(options);
        const count = params.count ?? 1;
        const headers = {
          "x-goog-api-key": key,
          "content-type": "application/json",
        };

        if (meta.mode === "imagen") {
          if (references.length > 0) throw new ImageAdapterError(NO_REFERENCES);
          const parameters: Record<string, unknown> = { sampleCount: count };
          if (params.aspectRatio && (!meta.aspectRatios || meta.aspectRatios.includes(params.aspectRatio))) {
            parameters.aspectRatio = params.aspectRatio;
          }
          if (params.seed !== undefined) parameters.seed = params.seed;
          if (params.negativePrompt) parameters.negativePrompt = params.negativePrompt;
          if (params.outputFormat) {
            parameters.outputOptions = { mimeType: `image/${params.outputFormat}` };
          }
          const response = await scope.fetch(`${GOOGLE_API_BASE}/models/${encodeURIComponent(model.id)}:predict`, {
            method: "POST",
            headers,
            body: JSON.stringify({ instances: [{ prompt }], parameters }),
            redirect: "error",
            signal: scope.signal,
          });
          if (!response.ok) throw await httpFailure(response, PROVIDER, scope.signal);
          const payload = await readJson(response, PROVIDER, scope.signal, imageBatchResponseBytes(count));
          result.output = validatedOutput(parseImagenImages(payload), PROVIDER);
          const usage = withUsageCost(
            undefined,
            extractReportedCostUsd(payload),
            estimateImageRequestUsd({
              provider: "google",
              model: model.id,
              count: result.output.length,
              resolution: params.resolution ?? params.size,
              quality: params.quality,
            }),
          );
          if (usage) result.usage = usage;
          return result;
        }

        // Gemini `:generateContent` mode.
        if (references.length > 0) {
          if (!model.input.includes("image")) throw new ImageAdapterError(NO_REFERENCES);
          const max = clampReferenceLimit(meta.maxReferences, MAX_IMAGE_REFERENCES);
          if (references.length > max) throw referenceLimitError(max);
        }

        const parts: Record<string, unknown>[] = [
          { text: prompt },
          ...references.map((image) => ({
            inlineData: { mimeType: image.mimeType, data: image.data },
          })),
        ];

        const imageConfig: Record<string, unknown> = {};
        if (params.aspectRatio && (!meta.aspectRatios || meta.aspectRatios.includes(params.aspectRatio))) {
          imageConfig.aspectRatio = params.aspectRatio;
        }
        const imageSize = meta.supportsResolution ? parseResolutionTier(params.resolution ?? params.size) : undefined;
        if (imageSize) imageConfig.imageSize = imageSize;

        const collected: ImageContent[] = [];
        let lastCaption: string | undefined;
        let lastBlockReason: string | undefined;
        let usage: Usage | undefined;
        let reportedCost: number | undefined;

        for (let attempt = 0; attempt < count && collected.length < count; attempt += 1) {
          const generationConfig: Record<string, unknown> = {
            responseModalities: ["TEXT", "IMAGE"],
            ...(Object.keys(imageConfig).length > 0 ? { imageConfig } : {}),
            ...(params.seed !== undefined ? { seed: params.seed + attempt } : {}),
          };
          const response = await scope.fetch(
            `${GOOGLE_API_BASE}/models/${encodeURIComponent(model.id)}:generateContent`,
            {
              method: "POST",
              headers,
              body: JSON.stringify({ contents: [{ role: "user", parts }], generationConfig }),
              redirect: "error",
              signal: scope.signal,
            },
          );
          if (!response.ok) throw await httpFailure(response, PROVIDER, scope.signal);
          const payload = await readJson(response, PROVIDER, scope.signal, SINGLE_IMAGE_RESPONSE_BYTES);
          const body = record(payload);
          if (typeof body?.responseId === "string" && !result.responseId) {
            result.responseId = body.responseId.slice(0, 128);
          }
          usage = addGoogleUsage(usage, body?.usageMetadata);
          const attemptCost = extractReportedCostUsd(payload);
          if (attemptCost !== undefined) reportedCost = (reportedCost ?? 0) + attemptCost;
          const parsed = parseGeminiImages(payload);
          if (parsed.text) lastCaption = parsed.text;
          if (parsed.blockReason) lastBlockReason = parsed.blockReason;
          for (const image of parsed.images) {
            if (collected.length < count) collected.push(image);
          }
          if (parsed.images.length === 0 && attempt === 0) break;
        }

        if (usage) result.usage = usage;
        if (collected.length === 0) {
          if (lastBlockReason) {
            throw new ImageAdapterError(`${PROVIDER} blocked this request (${lastBlockReason}).`);
          }
          throw new ImageAdapterError(
            lastCaption ? `${PROVIDER} returned no images: ${lastCaption}` : `${PROVIDER} returned no images.`,
          );
        }
        result.output = validatedOutput(collected, PROVIDER);
        const accounted = withUsageCost(
          usage,
          reportedCost,
          estimateImageRequestUsd({
            provider: "google",
            model: model.id,
            count: result.output.length,
            resolution: imageSize ?? params.resolution ?? params.size,
            quality: params.quality,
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
