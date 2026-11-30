// fal queue image generation as a Pi `ProviderImages` implementation for the
// Aiden-owned image API "fal-images". Never rejects.

import type { ProviderImages } from "@earendil-works/pi-ai";
import { falAspectRatioInput } from "../../../renderer/shared/image-generation/aspect-ratio.js";
import type { ImageModelAdapter } from "../../../renderer/shared/image-generation/types.js";
import {
  assertOriginUrl,
  base64ByteLength,
  bestEffortCancel,
  clampReferenceLimit,
  collectDataOrHostedImages,
  dataUri,
  emptyResult,
  estimateImageRequestUsd,
  extractReportedCostUsd,
  failureResult,
  hostIs,
  httpFailure,
  imageBatchResponseBytes,
  ImageAdapterError,
  NO_REFERENCES,
  parseExplicitDimensions,
  parseResolutionTier,
  promptFromContext,
  readJson,
  record,
  referenceLimitError,
  referencesFromContext,
  requestedImageParams,
  requestScope,
  sleep,
  validatedOutput,
  withPollRetries,
  withUsageCost,
  type AdapterDeps,
  type RequestScope,
} from "./adapter-core.js";

export const FAL_IMAGES_API = "fal-images";
export const FAL_QUEUE_ORIGIN = "https://queue.fal.run";
const PROVIDER = "fal";
const ENDPOINT = /^[a-z0-9][a-z0-9._-]*(?:\/[a-z0-9][a-z0-9._-]*){1,5}$/iu;
const isFalMedia = hostIs("fal.media");
/** fal takes references inline as data URIs; their decoded total must stay within this. */
export const FAL_INLINE_REFERENCE_BYTES = 8 * 1024 * 1024;
export const FAL_REFERENCES_TOO_LARGE = "These reference images are too large for fal; use smaller images.";

type FalAdapter = Extract<ImageModelAdapter, { kind: "fal" }>;

export interface FalImagesDeps extends AdapterDeps {
  metadata(modelId: string): FalAdapter | undefined;
}

export function isFalEndpointId(value: string): boolean {
  return ENDPOINT.test(value) && !value.split("/").some((segment) => segment === "." || segment === "..");
}

function queueUrl(value: unknown): string {
  return assertOriginUrl(value, FAL_QUEUE_ORIGIN, "fal returned an unexpected queue address.");
}

function outputSources(value: unknown): string[] {
  const images = record(value)?.images;
  if (!Array.isArray(images)) throw new ImageAdapterError("fal returned output Aiden can't read.");
  return images.map((image) => {
    const url = record(image)?.url;
    if (typeof url !== "string") throw new ImageAdapterError("fal returned output Aiden can't read.");
    return url;
  });
}

const FAL_IMAGE_SIZE_PRESET_NAMES = new Set([
  "square_hd",
  "square",
  "portrait_4_3",
  "portrait_16_9",
  "landscape_4_3",
  "landscape_16_9",
]);

function parseFalExplicitSize(
  value: string | undefined,
  support: FalAdapter["aspectRatio"],
): string | { width: number; height: number } | undefined {
  if (!value || support?.field !== "image_size") return undefined;
  const trimmed = value.trim();
  if (FAL_IMAGE_SIZE_PRESET_NAMES.has(trimmed)) return trimmed;
  return support.customSizes ? parseExplicitDimensions(trimmed) : undefined;
}

export function falImagesApi(deps: FalImagesDeps): ProviderImages {
  const pollIntervalMs = deps.pollIntervalMs ?? 1500;
  return {
    async generateImages(model, context, options) {
      const result = emptyResult(model);
      let scope: RequestScope | undefined;
      let cancelUrl: string | undefined;
      let key: string | undefined;
      try {
        scope = requestScope(options, deps);
        key = options?.apiKey?.trim();
        if (!key) throw new ImageAdapterError("Add a fal key in Settings → Image Generation.");
        const meta = deps.metadata(model.id);
        if (!meta) throw new ImageAdapterError("This fal model isn't set up in Aiden.");
        const prompt = promptFromContext(context);
        if (!prompt) throw new ImageAdapterError("Describe the image to generate.");

        const references = referencesFromContext(context);
        const params = requestedImageParams(options);
        const count = params.count ?? 1;
        const body: Record<string, unknown> = { prompt, num_images: count, sync_mode: true };
        const shape = falAspectRatioInput(meta.aspectRatio, params.aspectRatio);
        if (shape) {
          body[shape.field] = shape.value;
        } else {
          const explicitSize = parseFalExplicitSize(params.size ?? params.resolution, meta.aspectRatio);
          if (explicitSize) body.image_size = explicitSize;
        }
        const resolutionTier = parseResolutionTier(params.resolution);
        if (resolutionTier && meta.aspectRatio?.field === "aspect_ratio") {
          body.resolution = resolutionTier;
        }
        if (params.seed !== undefined) body.seed = params.seed;
        if (params.negativePrompt) body.negative_prompt = params.negativePrompt;
        if (params.guidanceScale !== undefined) body.guidance_scale = params.guidanceScale;
        if (params.steps !== undefined) body.num_inference_steps = params.steps;
        if (params.outputFormat) body.output_format = params.outputFormat;

        let endpoint = meta.textEndpoint;
        if (references.length > 0) {
          if (!meta.editEndpoint) throw new ImageAdapterError(NO_REFERENCES);
          const field = meta.referenceField ?? "image_urls";
          const max = field === "image_url" ? 1 : clampReferenceLimit(meta.maxReferences, 4);
          if (references.length > max) throw referenceLimitError(max);
          const total = references.reduce((sum, image) => sum + base64ByteLength(image.data), 0);
          if (total > FAL_INLINE_REFERENCE_BYTES) throw new ImageAdapterError(FAL_REFERENCES_TOO_LARGE);
          endpoint = meta.editEndpoint;
          const values = references.map(dataUri);
          body[field] = field === "image_url" ? values[0] : values;
        }
        if (!isFalEndpointId(endpoint)) throw new ImageAdapterError("This fal model id isn't valid.");

        const auth = { authorization: `Key ${key}` };
        const submitted = await scope.fetch(`${FAL_QUEUE_ORIGIN}/${endpoint}`, {
          method: "POST",
          headers: { ...auth, "content-type": "application/json", "x-fal-store-io": "0" },
          body: JSON.stringify(body),
          redirect: "error",
          signal: scope.signal,
        });
        if (!submitted.ok) throw await httpFailure(submitted, PROVIDER, scope.signal);
        const queued = record(await readJson(submitted, PROVIDER, scope.signal));
        cancelUrl = queueUrl(queued?.cancel_url);
        const statusUrl = queueUrl(queued?.status_url);
        const responseUrl = queueUrl(queued?.response_url);
        if (typeof queued?.request_id === "string") result.responseId = queued.request_id.slice(0, 128);

        const activeScope = scope;
        for (;;) {
          const status = await withPollRetries(activeScope, pollIntervalMs, async () => {
            const polled = await activeScope.fetch(statusUrl, {
              method: "GET",
              headers: auth,
              redirect: "error",
              signal: activeScope.signal,
            });
            if (!polled.ok) throw await httpFailure(polled, PROVIDER, activeScope.signal);
            return record(await readJson(polled, PROVIDER, activeScope.signal))?.status;
          });
          if (status === "COMPLETED") break;
          if (status !== "IN_QUEUE" && status !== "IN_PROGRESS") {
            throw new ImageAdapterError("fal returned an unexpected status.");
          }
          await sleep(pollIntervalMs, scope.signal);
        }
        cancelUrl = undefined;

        const finished = await withPollRetries(activeScope, pollIntervalMs, async () => {
          const response = await activeScope.fetch(responseUrl, {
            method: "GET",
            headers: auth,
            redirect: "error",
            signal: activeScope.signal,
          });
          if (!response.ok) throw await httpFailure(response, PROVIDER, activeScope.signal);
          return response;
        });
        // sync_mode returns images inline, so allow the 8 MiB per-image budget plus base64 overhead.
        const payload = await readJson(finished, PROVIDER, scope.signal, imageBatchResponseBytes(count));

        const images = await collectDataOrHostedImages(outputSources(payload), {
          provider: PROVIDER,
          allowHost: isFalMedia,
          scope: activeScope,
        });
        result.output = validatedOutput(images, PROVIDER);
        const usage = withUsageCost(
          undefined,
          extractReportedCostUsd(payload),
          estimateImageRequestUsd({
            provider: "fal",
            model: model.id,
            count: result.output.length,
            resolution: resolutionTier ?? params.resolution,
            size: params.size,
            quality: params.quality,
          }),
        );
        if (usage) result.usage = usage;
        return result;
      } catch (error) {
        // A submitted, unfinished request keeps billing until cancelled.
        if (cancelUrl && key && scope) {
          await bestEffortCancel(scope.fetch, cancelUrl, {
            method: "PUT",
            headers: { authorization: `Key ${key}` },
          });
        }
        return failureResult(result, error, PROVIDER, scope, key);
      }
    },
  };
}
