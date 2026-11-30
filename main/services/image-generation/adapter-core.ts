// Shared plumbing for Aiden's image-generation adapters (Replicate, fal,
// Google Gemini, OpenAI): bounded reads, host-allowlisted downloads, redacted
// errors, and the never-reject result contract Pi expects from `ProviderImages`.

import type {
  AssistantImages,
  ImageApi,
  ImageContent,
  ImageModel,
  ImagesContext,
  ImagesOptions,
  ImagesOutputContent,
  Usage,
} from "@earendil-works/pi-ai";
import { readBoundedBody } from "../../shared/bounded-body.js";
import {
  isImageAspectRatio,
  type ImageAspectRatio,
} from "../../../renderer/shared/image-generation/aspect-ratio.js";
import {
  IMAGE_GENERATION_COUNT_RANGE,
  isImageOutputFormat,
  MAX_IMAGE_REFERENCES,
  type ImageGenerationParams,
} from "../../../renderer/shared/image-generation/types.js";
import {
  MAX_GENERATED_IMAGE_BYTES,
  MAX_GENERATED_IMAGES,
  parseGeneratedImages,
} from "../pi-model-image-output.js";
import { estimateImageRequestUsd, type EstimateImageRequestUsdInput } from "./pricing.js";

export { estimateImageRequestUsd, type EstimateImageRequestUsdInput };

export type Fetch = typeof fetch;

export const IMAGE_REQUEST_TIMEOUT_MS = 5 * 60_000;
export const SINGLE_IMAGE_RESPONSE_BYTES = 16 * 1024 * 1024;
export const MAX_PROVIDER_JSON_BYTES = 1024 * 1024;
export const IMAGE_RESOLUTION_TIERS = ["1K", "2K", "4K"] as const;
export type ImageResolutionTier = (typeof IMAGE_RESOLUTION_TIERS)[number];
const IMAGE_RESOLUTION_TIER_SET = new Set<string>(IMAGE_RESOLUTION_TIERS);
const SIMPLE_MODEL_ID = /^[a-z0-9][a-z0-9._-]{0,199}$/iu;
const EXPLICIT_DIMENSIONS = /^(\d{3,4})x(\d{3,4})$/iu;
/** Longest error message shown to the user, applied only after credentials are redacted. */
export const MAX_ERROR_MESSAGE = 360;
/** Shortest trailing credential fragment a truncated message may not end with. */
const MIN_SECRET_FRAGMENT = 4;
const REDACTED = "[redacted]";

/**
 * An adapter error. Its message may carry untruncated provider text and is
 * shown only through `failureResult`, which redacts credentials and then bounds it.
 */
export class ImageAdapterError extends Error {
  constructor(
    message: string,
    /** A retry of the same idempotent read may succeed (429, 5xx, garbled body). */
    readonly transient = false,
  ) {
    super(message);
    this.name = "ImageAdapterError";
  }
}

export interface AdapterDeps {
  fetch?: Fetch;
  /** Poll interval for queued work. Default 1500 ms. */
  pollIntervalMs?: number;
}

export interface RequestScope {
  signal: AbortSignal;
  /** The overall time limit in milliseconds. */
  limitMs: number;
  /** True when the caller aborted (as opposed to the overall time limit). */
  callerAborted(): boolean;
  fetch: Fetch;
}

export function resolveTimeoutMs(options: ImagesOptions | undefined): number {
  return typeof options?.timeoutMs === "number" && options.timeoutMs > 0
    ? Math.min(options.timeoutMs, IMAGE_REQUEST_TIMEOUT_MS)
    : IMAGE_REQUEST_TIMEOUT_MS;
}

export function requestScope(options: ImagesOptions | undefined, deps: AdapterDeps): RequestScope {
  const limit = resolveTimeoutMs(options);
  const timeout = AbortSignal.timeout(limit);
  const signal = options?.signal ? AbortSignal.any([options.signal, timeout]) : timeout;
  return {
    signal,
    limitMs: limit,
    callerAborted: () => options?.signal?.aborted === true,
    fetch: options?.fetch ?? deps.fetch ?? globalThis.fetch,
  };
}

export function imageBatchResponseBytes(count: number): number {
  return Math.max(1, Math.min(MAX_GENERATED_IMAGES, count)) * 12 * 1024 * 1024;
}

export function parseResolutionTier(value: string | undefined): ImageResolutionTier | undefined {
  if (!value) return undefined;
  const upper = value.trim().toUpperCase();
  return IMAGE_RESOLUTION_TIER_SET.has(upper) ? (upper as ImageResolutionTier) : undefined;
}

export function parseExplicitDimensions(
  value: string | undefined,
  min = 256,
  max = 4096,
): { width: number; height: number } | undefined {
  if (!value) return undefined;
  const match = EXPLICIT_DIMENSIONS.exec(value.trim());
  if (!match) return undefined;
  const width = Number(match[1]);
  const height = Number(match[2]);
  return width >= min && width <= max && height >= min && height <= max ? { width, height } : undefined;
}

export function isSimpleModelId(value: string): boolean {
  return SIMPLE_MODEL_ID.test(value) && !value.includes("..");
}

export function clampReferenceLimit(metaMax: number | undefined, fallback: number): number {
  return Math.max(1, Math.min(MAX_IMAGE_REFERENCES, metaMax ?? fallback));
}

export function extensionForMime(mimeType: string, fallback = "png"): string {
  const subtype = mimeType.toLowerCase().split("/")[1];
  if (subtype === "jpeg" || subtype === "jpg") return "jpg";
  if (subtype === "webp") return "webp";
  if (subtype === "png") return "png";
  if (subtype === "gif") return "gif";
  return fallback;
}

export function imageBlob(image: ImageContent): Blob {
  return new Blob([Buffer.from(image.data, "base64")], { type: image.mimeType });
}

export function assertOriginUrl(value: unknown, expectedOrigin: string, errorMessage: string): string {
  if (typeof value !== "string") throw new ImageAdapterError(errorMessage);
  let parsed: URL;
  try {
    parsed = new URL(value);
  } catch {
    throw new ImageAdapterError(errorMessage);
  }
  if (parsed.origin !== expectedOrigin || parsed.username || parsed.password) {
    throw new ImageAdapterError(errorMessage);
  }
  return parsed.href;
}

export async function bestEffortCancel(
  fetchImpl: Fetch,
  url: string,
  options: { method: "POST" | "PUT"; headers: Record<string, string>; timeoutMs?: number },
): Promise<void> {
  try {
    const response = await fetchImpl(url, {
      method: options.method,
      headers: options.headers,
      redirect: "error",
      signal: AbortSignal.timeout(options.timeoutMs ?? 10_000),
    });
    await response.body?.cancel().catch(() => undefined);
  } catch {
    // Cancellation is best effort.
  }
}

/**
 * The aspect ratio a caller asked for, carried as `options.metadata.aspectRatio`
 * (see `imageRequestOptions`). Anything other than a known ratio is ignored.
 */
export function requestedAspectRatio(options: ImagesOptions | undefined): ImageAspectRatio | undefined {
  const value = options?.metadata?.aspectRatio;
  return isImageAspectRatio(value) ? value : undefined;
}

// eslint-disable-next-line no-control-regex
const CONTROL_CHARS = /[\u0000-\u001f\u007f]/u;

function cleanOptionString(value: unknown, maxLength: number): string | undefined {
  if (typeof value !== "string") return undefined;
  const trimmed = value.trim();
  if (!trimmed || trimmed.length > maxLength || CONTROL_CHARS.test(trimmed)) return undefined;
  return trimmed;
}

/**
 * Extract validated, provider-neutral generation parameters from
 * `options.metadata`. Unknown or out-of-range fields are silently ignored so
 * unsupported params never break a call.
 */
export function requestedImageParams(options: ImagesOptions | undefined): ImageGenerationParams {
  const meta = options?.metadata;
  if (!meta) return {};
  const params: ImageGenerationParams = {};

  if (isImageAspectRatio(meta.aspectRatio)) params.aspectRatio = meta.aspectRatio;

  if (
    typeof meta.count === "number" &&
    Number.isSafeInteger(meta.count) &&
    meta.count >= IMAGE_GENERATION_COUNT_RANGE.min &&
    meta.count <= IMAGE_GENERATION_COUNT_RANGE.max
  ) {
    params.count = meta.count;
  }

  const resolution = cleanOptionString(meta.resolution, 64);
  if (resolution) params.resolution = resolution;

  const size = cleanOptionString(meta.size, 64);
  if (size) params.size = size;

  if (
    typeof meta.seed === "number" &&
    Number.isSafeInteger(meta.seed) &&
    meta.seed >= 0 &&
    meta.seed <= 0xffffffff
  ) {
    params.seed = meta.seed;
  }

  if (typeof meta.negativePrompt === "string") {
    const trimmed = meta.negativePrompt.trim();
    if (trimmed && trimmed.length <= 4_000) params.negativePrompt = trimmed;
  }

  if (
    typeof meta.guidanceScale === "number" &&
    Number.isFinite(meta.guidanceScale) &&
    meta.guidanceScale >= 0 &&
    meta.guidanceScale <= 50
  ) {
    params.guidanceScale = meta.guidanceScale;
  }

  if (
    typeof meta.steps === "number" &&
    Number.isSafeInteger(meta.steps) &&
    meta.steps >= 1 &&
    meta.steps <= 150
  ) {
    params.steps = meta.steps;
  }

  if (isImageOutputFormat(meta.outputFormat)) params.outputFormat = meta.outputFormat;

  const quality = cleanOptionString(meta.quality, 32);
  if (quality) params.quality = quality;

  return params;
}

export function sleep(ms: number, signal: AbortSignal): Promise<void> {
  return new Promise((resolve, reject) => {
    if (signal.aborted) {
      reject(signal.reason);
      return;
    }
    const timer = setTimeout(() => {
      signal.removeEventListener("abort", onAbort);
      resolve();
    }, ms);
    const onAbort = () => {
      clearTimeout(timer);
      reject(signal.reason);
    };
    signal.addEventListener("abort", onAbort, { once: true });
  });
}

export function promptFromContext(context: ImagesContext): string {
  return context.input
    .filter((item) => item.type === "text")
    .map((item) => item.text)
    .join("\n\n")
    .trim();
}

export function referencesFromContext(context: ImagesContext): ImageContent[] {
  return context.input.filter((item): item is ImageContent => item.type === "image");
}

export function base64ByteLength(data: string): number {
  const padding = data.endsWith("==") ? 2 : data.endsWith("=") ? 1 : 0;
  return Math.floor((data.length * 3) / 4) - padding;
}

export function dataUri(image: ImageContent): string {
  return `data:${image.mimeType};base64,${image.data}`;
}

/** Recognize the four output formats Aiden accepts from their magic bytes. */
export function sniffImageMime(bytes: Uint8Array): string | undefined {
  const starts = (...prefix: number[]) => prefix.every((byte, index) => bytes[index] === byte);
  if (starts(0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a)) return "image/png";
  if (starts(0xff, 0xd8, 0xff)) return "image/jpeg";
  if (starts(0x47, 0x49, 0x46, 0x38)) return "image/gif";
  if (
    starts(0x52, 0x49, 0x46, 0x46) &&
    bytes[8] === 0x57 &&
    bytes[9] === 0x45 &&
    bytes[10] === 0x42 &&
    bytes[11] === 0x50
  ) {
    return "image/webp";
  }
  return undefined;
}

const DATA_URI = /^data:([a-z0-9.+/-]+)(?:;[a-z0-9=._-]+)*;base64,([A-Za-z0-9+/]+={0,2})$/iu;

const BASE64_PATTERN = /^[A-Za-z0-9+/]+={0,2}$/u;

export function imageFromBase64(data: string, fallbackMime: string | undefined, provider: string): ImageContent {
  const clean = data.trim();
  if (clean.length > Math.ceil(MAX_GENERATED_IMAGE_BYTES / 3) * 4 + 16) {
    throw new ImageAdapterError(`${provider} returned an image larger than 8 MiB.`);
  }
  if (!clean || !BASE64_PATTERN.test(clean) || base64ByteLength(clean) > MAX_GENERATED_IMAGE_BYTES) {
    throw new ImageAdapterError(`${provider} returned an image Aiden can't read.`);
  }
  const mimeType =
    sniffImageMime(Buffer.from(clean.slice(0, 24), "base64")) ??
    (fallbackMime && /^image\/[a-z0-9.+-]+$/iu.test(fallbackMime) ? fallbackMime.toLowerCase() : undefined);
  if (!mimeType) {
    throw new ImageAdapterError(`${provider} returned an image format Aiden can't use.`);
  }
  return { type: "image", data: clean, mimeType };
}

export function imageFromDataUri(value: string, provider: string): ImageContent {
  if (value.length > Math.ceil(MAX_GENERATED_IMAGE_BYTES / 3) * 4 + 256) {
    throw new ImageAdapterError(`${provider} returned an image larger than 8 MiB.`);
  }
  const match = DATA_URI.exec(value);
  if (!match) throw new ImageAdapterError(`${provider} returned an image Aiden can't read.`);
  const data = match[2]!;
  const mimeType = sniffImageMime(Buffer.from(data.slice(0, 24), "base64")) ?? match[1]!.toLowerCase();
  return { type: "image", data, mimeType };
}

export async function readJson(
  response: Response,
  provider: string,
  signal: AbortSignal,
  maxBytes = MAX_PROVIDER_JSON_BYTES,
): Promise<unknown> {
  const bytes = await readBoundedBody(response, {
    maxBytes,
    signal,
    errors: {
      tooLarge: () => new ImageAdapterError(`${provider} returned an oversized response.`),
      missingBody: () => new ImageAdapterError(`${provider} returned an empty response.`, true),
      invalidChunk: () => new ImageAdapterError(`${provider} returned an unreadable response.`, true),
    },
  });
  try {
    return JSON.parse(new TextDecoder("utf-8", { fatal: true }).decode(bytes)) as unknown;
  } catch {
    throw new ImageAdapterError(`${provider} returned an unreadable response.`, true);
  }
}

export function record(value: unknown): Record<string, unknown> | undefined {
  return value !== null && typeof value === "object" && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : undefined;
}

/**
 * A single-line provider detail. It is deliberately not truncated here: a cut
 * before redaction could split a credential, so `failureResult` redacts the
 * whole text first and only then bounds its length.
 */
export function providerDetail(value: unknown): string | undefined {
  let text: string | undefined;
  if (typeof value === "string") text = value;
  else {
    const body = record(value);
    const detail = body?.detail ?? body?.error ?? body?.message;
    if (typeof detail === "string") text = detail;
    else if (Array.isArray(detail)) {
      const first = record(detail[0]);
      if (typeof first?.msg === "string") text = first.msg;
    } else if (typeof record(detail)?.message === "string") {
      text = record(detail)!.message as string;
    }
  }
  if (!text) return undefined;
  // eslint-disable-next-line no-control-regex
  const clean = text.replace(/[\u0000-\u001f\u007f]+/gu, " ").replace(/\s+/gu, " ").trim();
  return clean || undefined;
}

/** Friendly status mapping; never includes request headers or keys. */
export async function httpFailure(response: Response, provider: string, signal: AbortSignal): Promise<ImageAdapterError> {
  let detail: string | undefined;
  try {
    detail = providerDetail(await readJson(response, provider, signal, 64 * 1024));
  } catch {
    await response.body?.cancel().catch(() => undefined);
  }
  const status = response.status;
  if (status === 401 || status === 403) return new ImageAdapterError(`The ${provider} image key was rejected.`);
  if (status === 402) {
    return new ImageAdapterError(`${provider} needs billing set up or more credit on this account.`);
  }
  if (status === 429) return new ImageAdapterError(`${provider} is rate limiting requests. Try again shortly.`, true);
  if (status === 404) return new ImageAdapterError(`${provider} doesn't have this model.`);
  const suffix = detail ? `: ${detail}` : ".";
  if (status >= 400 && status < 500) return new ImageAdapterError(`${provider} rejected the request${suffix}`);
  return new ImageAdapterError(`${provider} had a problem (${status})${suffix}`, status >= 500);
}

/** Consecutive transient failures tolerated while polling one queued job. */
export const MAX_POLL_RETRIES = 6;
const MAX_POLL_BACKOFF_MS = 15_000;

/**
 * Run one idempotent poll read, retrying transient failures (429, 5xx,
 * network errors, unreadable bodies) with exponential backoff inside the
 * request's overall time budget.
 */
export async function withPollRetries<T>(
  scope: RequestScope,
  baseDelayMs: number,
  attempt: () => Promise<T>,
): Promise<T> {
  for (let failures = 0; ; failures += 1) {
    try {
      return await attempt();
    } catch (error) {
      const transient = error instanceof ImageAdapterError ? error.transient : true;
      if (scope.signal.aborted || !transient || failures >= MAX_POLL_RETRIES) throw error;
      await sleep(Math.min(Math.max(1, baseDelayMs) * 2 ** failures, MAX_POLL_BACKOFF_MS), scope.signal);
    }
  }
}

/**
 * Download one generated image from an allowlisted HTTPS host, without
 * credentials and without following redirects.
 */
export async function downloadImage(
  rawUrl: string,
  options: { provider: string; allowHost(host: string): boolean; fetch: Fetch; signal: AbortSignal },
): Promise<ImageContent> {
  let url: URL;
  try {
    url = new URL(rawUrl);
  } catch {
    throw new ImageAdapterError(`${options.provider} returned an invalid image address.`);
  }
  if (url.protocol !== "https:" || url.username || url.password || !options.allowHost(url.hostname.toLowerCase())) {
    throw new ImageAdapterError(`${options.provider} returned an image from an unexpected address.`);
  }
  const response = await options.fetch(url.href, {
    method: "GET",
    redirect: "error",
    signal: options.signal,
    headers: { accept: "image/*" },
  });
  if (!response.ok) {
    await response.body?.cancel().catch(() => undefined);
    throw new ImageAdapterError(`${options.provider} image download failed (${response.status}).`);
  }
  const bytes = await readBoundedBody(response, {
    maxBytes: MAX_GENERATED_IMAGE_BYTES,
    signal: options.signal,
    errors: {
      tooLarge: () => new ImageAdapterError(`${options.provider} returned an image larger than 8 MiB.`),
      missingBody: () => new ImageAdapterError(`${options.provider} returned an empty image.`),
    },
  });
  const mimeType = sniffImageMime(bytes);
  if (!mimeType) {
    throw new ImageAdapterError(`${options.provider} returned an image format Aiden can't use.`);
  }
  return { type: "image", data: Buffer.from(bytes).toString("base64"), mimeType };
}

export function hostIs(domain: string): (host: string) => boolean {
  return (host) => host === domain || host.endsWith(`.${domain}`);
}

/** Collect at most MAX_GENERATED_IMAGES images from provider output entries. */
export async function collectImages(
  sources: readonly string[],
  load: (source: string) => Promise<ImageContent>,
): Promise<ImageContent[]> {
  const images: ImageContent[] = [];
  for (const source of sources.slice(0, MAX_GENERATED_IMAGES)) images.push(await load(source));
  return images;
}

/** Collect output images that are either inline data URIs or allowlisted HTTPS URLs. */
export function collectDataOrHostedImages(
  sources: readonly string[],
  options: { provider: string; allowHost(host: string): boolean; scope: RequestScope },
): Promise<ImageContent[]> {
  return collectImages(sources, (source) =>
    source.startsWith("data:")
      ? Promise.resolve(imageFromDataUri(source, options.provider))
      : downloadImage(source, {
          provider: options.provider,
          allowHost: options.allowHost,
          fetch: options.scope.fetch,
          signal: options.scope.signal,
        }),
  );
}

function positiveFinite(value: unknown): number | undefined {
  return typeof value === "number" && Number.isFinite(value) && value > 0 ? value : undefined;
}

/** Accumulate provider-reported token counts into a Pi `Usage` object. */
export function addTokenUsage(
  current: Usage | undefined,
  counts: { input?: unknown; output?: unknown; total?: unknown },
): Usage | undefined {
  const input = positiveFinite(counts.input) ?? 0;
  const output = positiveFinite(counts.output) ?? 0;
  const totalTokens = positiveFinite(counts.total) ?? input + output;
  if (input === 0 && output === 0 && totalTokens === 0) return current;
  return {
    input: (current?.input ?? 0) + input,
    output: (current?.output ?? 0) + output,
    cacheRead: current?.cacheRead ?? 0,
    cacheWrite: current?.cacheWrite ?? 0,
    totalTokens: (current?.totalTokens ?? 0) + totalTokens,
    cost: current?.cost ?? { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, total: 0 },
  };
}

/** Extract an explicit provider-reported USD cost from a JSON response when present. */
export function extractReportedCostUsd(payload: unknown): number | undefined {
  const body = record(payload);
  if (!body) return undefined;
  const usage = record(body.usage);
  const usageCost = record(usage?.cost);
  const metrics = record(body.metrics);
  return (
    positiveFinite(body.cost_usd) ??
    positiveFinite(body.total_cost_usd) ??
    positiveFinite(usage?.cost) ??
    positiveFinite(usageCost?.total) ??
    positiveFinite(metrics?.cost_usd) ??
    positiveFinite(metrics?.total_cost_usd)
  );
}

/**
 * Populate `usage.cost.total` on a succeeded result, honoring any positive
 * provider-reported USD cost first and falling back to the curated estimate.
 */
export function withUsageCost(
  usage: Usage | undefined,
  reportedUsd: number | undefined,
  estimatedUsd: number | undefined,
): Usage | undefined {
  if (usage && positiveFinite(usage.cost.total) !== undefined) return usage;
  const cost = positiveFinite(reportedUsd) ?? positiveFinite(estimatedUsd);
  if (cost === undefined) return usage;
  if (usage) {
    return { ...usage, cost: { ...usage.cost, total: cost } };
  }
  return {
    input: 0,
    output: 0,
    cacheRead: 0,
    cacheWrite: 0,
    totalTokens: 0,
    cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, total: cost },
  };
}

export function emptyResult(model: ImageModel<ImageApi>): AssistantImages {
  return {
    api: model.api,
    provider: model.provider,
    model: model.id,
    output: [],
    stopReason: "stop",
    timestamp: Date.now(),
  };
}

/** Validate decoded output with the shared image-output rules. */
export function validatedOutput(images: ImageContent[], provider: string): ImagesOutputContent[] {
  if (images.length === 0) throw new ImageAdapterError(`${provider} returned no images.`);
  try {
    return parseGeneratedImages(images, { overflow: "truncate" }).images;
  } catch (error) {
    throw new ImageAdapterError(error instanceof Error ? error.message : `${provider} returned unusable images.`);
  }
}

export function durationLabel(ms: number): string {
  if (ms >= 60_000 && ms % 60_000 === 0) {
    const minutes = ms / 60_000;
    return minutes === 1 ? "1 minute" : `${minutes} minutes`;
  }
  const seconds = Math.max(1, Math.round(ms / 1000));
  return seconds === 1 ? "1 second" : `${seconds} seconds`;
}

/**
 * Redact every occurrence of each secret (and its URL-encoded form) from the
 * full text, then bound it to `max` characters. The cut can never leave a
 * partial secret behind: a trailing fragment that starts a secret is dropped.
 */
export function redactAndTruncate(
  text: string,
  secrets: readonly (string | undefined)[],
  max = MAX_ERROR_MESSAGE,
): string {
  const forms = new Set<string>();
  for (const secret of secrets) {
    if (!secret || secret.length < MIN_SECRET_FRAGMENT) continue;
    forms.add(secret);
    forms.add(encodeURIComponent(secret));
  }
  const ordered = [...forms].sort((a, b) => b.length - a.length);
  let out = text;
  for (const secret of ordered) out = out.split(secret).join(REDACTED);
  if (out.length <= max) return out;
  out = out.slice(0, max);
  for (let changed = true; changed; ) {
    changed = false;
    for (const secret of ordered) {
      for (let length = Math.min(secret.length - 1, out.length); length >= MIN_SECRET_FRAGMENT; length -= 1) {
        if (out.endsWith(secret.slice(0, length))) {
          out = out.slice(0, out.length - length);
          changed = true;
          break;
        }
      }
    }
  }
  return `${out.trimEnd()}…`;
}

/** Turn any failure into the never-reject error shape. */
export function failureResult(
  result: AssistantImages,
  error: unknown,
  provider: string,
  scope: RequestScope | undefined,
  key?: string,
): AssistantImages {
  result.output = [];
  if (scope?.callerAborted()) {
    result.stopReason = "aborted";
    result.errorMessage = "Image generation was cancelled.";
    return result;
  }
  result.stopReason = "error";
  if (scope?.signal.aborted) {
    result.errorMessage = `${provider} took longer than ${durationLabel(scope.limitMs)}.`;
  } else if (error instanceof ImageAdapterError) {
    // Provider details are echoed only after the key is scrubbed from the full text.
    result.errorMessage = redactAndTruncate(error.message, [key]);
  } else {
    result.errorMessage = `Aiden couldn't reach ${provider}.`;
  }
  return result;
}

export function referenceLimitError(max: number): ImageAdapterError {
  return new ImageAdapterError(
    max === 1 ? "This model accepts one reference image." : `This model accepts at most ${max} reference images.`,
  );
}

export const NO_REFERENCES = "This model doesn't accept reference images.";
