// The image-only Pi registry. It owns a dedicated `Models` instance whose
// credential store is the `aiden-internal:image-gen:*` view, so it can never
// see or use a chat provider key. Disabled models are never registered, which
// keeps them out of every consumer lookup.

import {
  createModels,
  createProvider,
  type ApiKeyAuth,
  type AssistantImages,
  type AuthContext,
  type CredentialStore,
  type ImageApi,
  type ImageModel,
  type ImagesOptions,
  type Models,
  type MutableModels,
  type Usage,
} from "@earendil-works/pi-ai";
import { openrouterImagesApi } from "@earendil-works/pi-ai/api/openrouter-images.lazy";
import {
  IMAGE_ASPECT_RATIOS,
  type ImageAspectRatio,
} from "../../../renderer/shared/image-generation/aspect-ratio.js";
import {
  curatedImageModels,
  inferImageModelMaker,
  openRouterImageModelDisplayName,
} from "../../../renderer/shared/image-generation/catalog.js";
import {
  IMAGE_GENERATION_LIMITS,
  IMAGE_GENERATION_PROVIDER_IDS,
  IMAGE_GENERATION_PROVIDER_NAMES,
  MAX_IMAGE_REFERENCES,
  REPLICATE_REFERENCE_FIELDS,
  type ImageCatalogEntry,
  type ImageGenerationAddCustomModelRequest,
  type ImageGenerationErrorCode,
  type ImageGenerationKeyStatus,
  type ImageGenerationModelView,
  type ImageGenerationProviderId,
  type ImageGenerationSnapshot,
  type ImageGenerationState,
  type ImageModelAdapter,
  type ImageModelOrigin,
  type ImageModelRef,
  type ReplicateReferenceField,
  replicateReferenceMode,
} from "../../../renderer/shared/image-generation/types.js";
import { DEFAULT_IMAGE_MODEL } from "../../../renderer/shared/images/schema.js";
import {
  parseResolutionTier,
  requestedAspectRatio,
  requestedImageParams,
  resolveTimeoutMs,
} from "./adapter-core.js";
import { createImageCredentialView } from "./credential-view.js";
import { CatalogFetchError, fetchImageModels, IMAGE_CATALOG_FETCH_TIMEOUT_MS } from "./catalog-fetch.js";
import { FAL_IMAGES_API, falImagesApi } from "./fal-images.js";
import { GOOGLE_API_BASE, GOOGLE_IMAGES_API, googleImagesApi } from "./google-images.js";
import { OPENAI_API_BASE, OPENAI_IMAGES_API, openaiImagesApi } from "./openai-images.js";
import { REPLICATE_API_BASE, REPLICATE_IMAGES_API, replicateImagesApi } from "./replicate-images.js";
import {
  isValidImageModelId,
  parseImageCatalogEntry,
  type ImageGenerationSettings,
  type ImageGenerationSettingsStore,
} from "./settings-store.js";

/** A repeat Fetch latest models for the same provider within this window reuses the last result. */
const IMAGE_CATALOG_FETCH_COOLDOWN_MS = 5_000;

type Fetch = typeof fetch;

/** The only ambient fallback for each image provider. Never the chat env vars. */
export const IMAGE_GENERATION_ENV_VARS: Readonly<Record<ImageGenerationProviderId, string>> = {
  openrouter: "AIDEN_IMAGE_OPENROUTER_API_KEY",
  replicate: "AIDEN_IMAGE_REPLICATE_API_TOKEN",
  fal: "AIDEN_IMAGE_FAL_KEY",
  google: "AIDEN_IMAGE_GEMINI_API_KEY",
  openai: "AIDEN_IMAGE_OPENAI_API_KEY",
};

const IMAGEN_ASPECT_RATIOS: readonly ImageAspectRatio[] = ["1:1", "16:9", "9:16", "4:3", "3:4"];

const OPENROUTER_BASE_URL = "https://openrouter.ai/api/v1";
const FAL_BASE_URL = "https://queue.fal.run";
const AUTO_ROUTER = /^openrouter\/auto(?:[-/]|$)/u;
const ZERO_COST = { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 };

/** What consumers (chat tools, Create Images) may call. */
export type ImageGenerationModels = Pick<
  Models,
  "getAvailableOfType" | "getModelOfType" | "getModelsOfType" | "generateImages"
>;

export class ImageGenerationError extends Error {
  constructor(
    readonly code: ImageGenerationErrorCode,
    message: string,
  ) {
    super(message);
    this.name = "ImageGenerationError";
  }
}

export interface ImageGenerationRuntimeDeps {
  /** The shared encrypted store; the runtime only ever sees its image namespace. */
  credentials: CredentialStore;
  settings: ImageGenerationSettingsStore;
  /** Pi's bundled OpenRouter image models (the offline curated list). */
  openRouterModels(): readonly ImageModel<ImageApi>[];
  authContext?: AuthContext;
  fetch?: Fetch;
  pollIntervalMs?: number;
  /** Overall limit for one Fetch latest models. Default IMAGE_CATALOG_FETCH_TIMEOUT_MS. */
  catalogFetchTimeoutMs?: number;
  /** After a successful Fetch latest models, a repeat for that provider within this window is answered from the result. Default 5 s. */
  catalogFetchCooldownMs?: number;
  onWarning?(message: string): void;
}

type KeyStatuses = Record<ImageGenerationProviderId, ImageGenerationKeyStatus>;

interface CatalogRow {
  entry: ImageCatalogEntry;
  origin: ImageModelOrigin;
  enabled: boolean;
  model: ImageModel<ImageApi>;
}

function defaultAuthContext(): AuthContext {
  return {
    env: async (name) => process.env[name],
    fileExists: async () => false,
  };
}

function storedKey(credential: { type: string; key?: unknown } | undefined): string | undefined {
  return credential?.type === "api_key" && typeof credential.key === "string" && credential.key.trim()
    ? credential.key.trim()
    : undefined;
}

function imageKeyAuth(provider: ImageGenerationProviderId): ApiKeyAuth {
  const envName = IMAGE_GENERATION_ENV_VARS[provider];
  const resolveKey = async (ctx: AuthContext, credential: { type: string; key?: unknown } | undefined) => {
    const stored = storedKey(credential);
    if (stored) return { key: stored, source: "stored" };
    const ambient = (await ctx.env(envName))?.trim();
    return ambient ? { key: ambient, source: envName } : undefined;
  };
  return {
    name: `${IMAGE_GENERATION_PROVIDER_NAMES[provider]} image key`,
    async check({ ctx, credential }) {
      const resolved = await resolveKey(ctx, credential);
      return resolved ? { type: "api_key", source: resolved.source } : undefined;
    },
    async resolve({ ctx, credential }) {
      const resolved = await resolveKey(ctx, credential);
      return resolved ? { auth: { apiKey: resolved.key }, source: resolved.source } : undefined;
    },
  };
}

export function openRouterEntry(model: ImageModel<ImageApi>): ImageCatalogEntry {
  const maker = inferImageModelMaker("openrouter", model.id);
  return {
    provider: "openrouter",
    id: model.id,
    name: openRouterImageModelDisplayName(model.name || model.id).slice(0, IMAGE_GENERATION_LIMITS.maxModelNameLength),
    ...(maker ? { maker } : {}),
    acceptsReferenceImages: model.input.includes("image"),
    adapter: { kind: "openrouter", ...(model.output.includes("text") ? { textOutput: true } : {}) },
  };
}

function maxReferences(entry: ImageCatalogEntry): number | undefined {
  const { adapter } = entry;
  if (adapter.kind === "replicate") {
    const mode = replicateReferenceMode(adapter);
    if (!mode) return undefined;
    return mode === "single" ? 1 : adapter.maxReferences ?? 4;
  }
  if (adapter.kind === "fal") {
    if (!adapter.editEndpoint) return undefined;
    return adapter.referenceField === "image_url" ? 1 : adapter.maxReferences ?? 4;
  }
  if (adapter.kind === "google") {
    if (!entry.acceptsReferenceImages || adapter.mode !== "gemini") return undefined;
    return adapter.maxReferences ?? MAX_IMAGE_REFERENCES;
  }
  if (adapter.kind === "openai") {
    if (!entry.acceptsReferenceImages || adapter.family !== "gpt-image") return undefined;
    return adapter.maxReferences ?? MAX_IMAGE_REFERENCES;
  }
  return undefined;
}

function piModel(entry: ImageCatalogEntry, bundled?: ImageModel<ImageApi>): ImageModel<ImageApi> {
  // Register the same display name Settings shows, so every surface agrees.
  if (bundled) return bundled.name === entry.name ? bundled : { ...bundled, name: entry.name };
  const max = maxReferences(entry);
  const base = {
    type: "image" as const,
    id: entry.id,
    name: entry.name,
    provider: entry.provider,
    input: entry.acceptsReferenceImages ? (["text", "image"] as ("text" | "image")[]) : (["text"] as ("text" | "image")[]),
    cost: ZERO_COST,
    ...(max ? { inputLimits: { images: { maxPerRequest: max } } } : {}),
  };
  if (entry.adapter.kind === "replicate") {
    return { ...base, api: REPLICATE_IMAGES_API, baseUrl: REPLICATE_API_BASE, output: ["image"] };
  }
  if (entry.adapter.kind === "fal") {
    return { ...base, api: FAL_IMAGES_API, baseUrl: FAL_BASE_URL, output: ["image"] };
  }
  if (entry.adapter.kind === "google") {
    return {
      ...base,
      api: GOOGLE_IMAGES_API,
      baseUrl: GOOGLE_API_BASE,
      output: entry.adapter.mode === "gemini" ? ["image", "text"] : ["image"],
    };
  }
  if (entry.adapter.kind === "openai") {
    return { ...base, api: OPENAI_IMAGES_API, baseUrl: OPENAI_API_BASE, output: ["image"] };
  }
  return {
    ...base,
    api: "openrouter-images",
    baseUrl: OPENROUTER_BASE_URL,
    output: entry.adapter.textOutput ? ["image", "text"] : ["image"],
  };
}

function isEnabled(settings: ImageGenerationSettings, provider: ImageGenerationProviderId, id: string, origin: ImageModelOrigin) {
  const choices = settings.enabled[provider];
  if (choices && Object.prototype.hasOwnProperty.call(choices, id)) return choices[id] === true;
  // A fetch can return hundreds of models; only curated and custom ones start on.
  return origin !== "fetched";
}

function invalidRequest(message = "Invalid Image Generation request."): ImageGenerationError {
  return new ImageGenerationError("invalid_request", message);
}

const KEY_CHARACTERS = /^[\x21-\x7e]+$/u;

/** Trim and bound a key; no network call is made to validate it. */
export function normalizeImageKey(value: unknown): string {
  if (typeof value !== "string") throw new ImageGenerationError("invalid_key", "Enter an API key.");
  const key = value.trim();
  if (key.length < IMAGE_GENERATION_LIMITS.minKeyLength || key.length > IMAGE_GENERATION_LIMITS.maxKeyLength) {
    throw new ImageGenerationError("invalid_key", "That key doesn't look right. Check its length and try again.");
  }
  if (!KEY_CHARACTERS.test(key)) {
    throw new ImageGenerationError("invalid_key", "Keys can't contain spaces or special characters.");
  }
  return key;
}

/** Build a custom catalog entry from a validated request. */
export function customEntry(request: ImageGenerationAddCustomModelRequest): ImageCatalogEntry {
  const { provider } = request;
  const id = request.id.trim();
  if (provider === "openrouter" && AUTO_ROUTER.test(id)) {
    // The auto router is never listed, so it could not be removed again.
    throw invalidRequest("OpenRouter's auto router can't be added as an image model.");
  }
  if (!isValidImageModelId(provider, id)) {
    throw invalidRequest(
      provider === "replicate"
        ? "Enter a Replicate model as owner/name."
        : provider === "fal"
          ? "Enter a fal endpoint id such as fal-ai/flux/schnell."
          : provider === "google"
            ? "Enter a Google Gemini or Imagen model id such as gemini-2.5-flash-image."
            : provider === "openai"
              ? "Enter an OpenAI image model id such as gpt-image-1."
              : "Enter an OpenRouter model id such as vendor/model.",
    );
  }
  const name = request.name?.trim() || id;
  if (name.length > IMAGE_GENERATION_LIMITS.maxModelNameLength) throw invalidRequest("That name is too long.");
  const maker = inferImageModelMaker(provider, id);
  let adapter: ImageModelAdapter;
  let acceptsReferenceImages = false;
  if (provider === "openrouter") {
    if (request.referenceField !== undefined || request.editEndpoint !== undefined) throw invalidRequest();
    adapter = { kind: "openrouter" };
    acceptsReferenceImages = request.acceptsReferenceImages === true;
  } else if (provider === "replicate") {
    if (request.editEndpoint !== undefined || request.acceptsReferenceImages !== undefined) throw invalidRequest();
    const field = request.referenceField;
    if (field !== undefined && !Object.prototype.hasOwnProperty.call(REPLICATE_REFERENCE_FIELDS, field)) {
      throw invalidRequest("Choose a supported reference image field.");
    }
    adapter = { kind: "replicate", ...(field ? { referenceField: field as ReplicateReferenceField } : {}) };
  } else if (provider === "google") {
    if (request.referenceField !== undefined || request.editEndpoint !== undefined) throw invalidRequest();
    const mode = /^imagen-/iu.test(id) ? "imagen" : "gemini";
    acceptsReferenceImages = mode === "gemini" && request.acceptsReferenceImages === true;
    adapter = {
      kind: "google",
      mode,
      ...(acceptsReferenceImages ? { maxReferences: MAX_IMAGE_REFERENCES } : {}),
      aspectRatios: mode === "imagen" ? IMAGEN_ASPECT_RATIOS : IMAGE_ASPECT_RATIOS,
    };
  } else if (provider === "openai") {
    if (request.referenceField !== undefined || request.editEndpoint !== undefined) throw invalidRequest();
    const family = /^dall-e-/iu.test(id) ? "dall-e-3" : "gpt-image";
    acceptsReferenceImages = family === "gpt-image" && request.acceptsReferenceImages === true;
    adapter = {
      kind: "openai",
      family,
      ...(acceptsReferenceImages ? { maxReferences: MAX_IMAGE_REFERENCES } : {}),
    };
  } else {
    if (request.acceptsReferenceImages !== undefined) throw invalidRequest();
    const edit = request.editEndpoint?.trim();
    if (edit !== undefined && !isValidImageModelId("fal", edit)) throw invalidRequest("Enter a valid fal edit endpoint.");
    const field = request.referenceField;
    if (field !== undefined && field !== "image_urls" && field !== "image_url") {
      throw invalidRequest("Choose a supported reference image field.");
    }
    if (field !== undefined && !edit) throw invalidRequest("Reference images need an edit endpoint.");
    adapter = {
      kind: "fal",
      textEndpoint: id,
      ...(edit ? { editEndpoint: edit, referenceField: field ?? "image_urls" } : {}),
    };
  }
  return parseImageCatalogEntry(provider, {
    provider,
    id,
    name,
    ...(maker ? { maker } : {}),
    acceptsReferenceImages,
    adapter,
  });
}

/**
 * OpenRouter documents `image_config.aspect_ratio` as a request-level option
 * and Aiden sends it for every model (accepted risk: there is no per-model
 * gate). If an upstream model rejects it, say so plainly instead of passing on
 * a raw 400, and suggest retrying without a ratio.
 */
export function explainAspectRatioRejection(
  provider: string,
  options: ImagesOptions | undefined,
  result: AssistantImages,
): AssistantImages {
  const aspectRatio = requestedAspectRatio(options);
  if (provider !== "openrouter" || !aspectRatio || result.stopReason !== "error") return result;
  if (!/aspect[\s_-]*ratio|image_config/iu.test(result.errorMessage ?? "")) return result;
  return {
    ...result,
    errorMessage: `This OpenRouter model doesn't accept the ${aspectRatio} aspect ratio. Try again without an aspect ratio, or pick another model.`,
  };
}

/**
 * Translate Aiden's provider-neutral `metadata` parameters for the provider.
 * Replicate, fal, Google Gemini and OpenAI adapters read the metadata
 * themselves. OpenRouter's Pi adapter has no options for them, so supported
 * parameters (`image_config.aspect_ratio`, `image_config.image_size`, `seed`)
 * are added to the outgoing body and an explicit timeout ceiling is applied.
 */
export function imageRequestOptions(
  provider: string,
  options: ImagesOptions | undefined,
  attemptIndex = 0,
): ImagesOptions | undefined {
  if (provider !== "openrouter") return options;
  const params = requestedImageParams(options);
  const timeoutMs = resolveTimeoutMs(options);
  const imageSize = parseResolutionTier(params.resolution);
  const seed = params.seed !== undefined ? params.seed + attemptIndex : undefined;
  const hasPayloadPatch = params.aspectRatio !== undefined || imageSize !== undefined || seed !== undefined;
  if (!hasPayloadPatch) {
    return options?.timeoutMs !== undefined ? options : { ...options, timeoutMs };
  }
  const callerOnPayload = options?.onPayload;
  return {
    ...options,
    timeoutMs,
    onPayload: async (payload, model) => {
      const replaced = await callerOnPayload?.(payload, model);
      const body = (replaced === undefined ? payload : replaced) as Record<string, unknown> | null;
      if (body === null || typeof body !== "object" || Array.isArray(body)) return replaced;
      const next: Record<string, unknown> = { ...body };
      if (params.aspectRatio !== undefined || imageSize !== undefined) {
        const imageConfig =
          body.image_config !== null && typeof body.image_config === "object" && !Array.isArray(body.image_config)
            ? (body.image_config as Record<string, unknown>)
            : {};
        next.image_config = {
          ...imageConfig,
          ...(params.aspectRatio !== undefined ? { aspect_ratio: params.aspectRatio } : {}),
          ...(imageSize !== undefined ? { image_size: imageSize } : {}),
        };
      }
      if (seed !== undefined) next.seed = seed;
      return next;
    },
  };
}

function mergeUsage(first: Usage | undefined, second: Usage | undefined): Usage | undefined {
  if (!first) return second;
  if (!second) return first;
  return {
    input: first.input + second.input,
    output: first.output + second.output,
    cacheRead: first.cacheRead + second.cacheRead,
    cacheWrite: first.cacheWrite + second.cacheWrite,
    totalTokens: first.totalTokens + second.totalTokens,
    cost: {
      input: first.cost.input + second.cost.input,
      output: first.cost.output + second.cost.output,
      cacheRead: first.cost.cacheRead + second.cost.cacheRead,
      cacheWrite: first.cost.cacheWrite + second.cost.cacheWrite,
      total: first.cost.total + second.cost.total,
    },
  };
}

export class ImageGenerationRuntime {
  readonly credentials: CredentialStore;
  private readonly native: MutableModels;
  private readonly authContext: AuthContext;
  private readonly fetchImpl: Fetch;
  private readonly metadata = new Map<ImageGenerationProviderId, Map<string, ImageModelAdapter>>();
  private rows: CatalogRow[] = [];
  private settingsSnapshot: ImageGenerationSettings | undefined;
  private readyPromise: Promise<void> | undefined;
  /** Per-provider key presence, computed lazily and dropped on every key change. */
  private keyCache: Promise<KeyStatuses> | undefined;
  private registration: Promise<void> = Promise.resolve();
  /** One Fetch latest models per provider at a time; a concurrent press joins it. */
  private readonly catalogFetches = new Map<ImageGenerationProviderId, Promise<ImageGenerationState>>();
  private readonly catalogFetchedAt = new Map<ImageGenerationProviderId, number>();
  readonly models: ImageGenerationModels;

  constructor(private readonly deps: ImageGenerationRuntimeDeps) {
    this.credentials = createImageCredentialView(deps.credentials);
    this.authContext = deps.authContext ?? defaultAuthContext();
    this.fetchImpl = deps.fetch ?? globalThis.fetch;
    this.native = createModels({ credentials: this.credentials, authContext: this.authContext });
    for (const provider of IMAGE_GENERATION_PROVIDER_IDS) this.metadata.set(provider, new Map());

    const native = this.native;
    const ready = () => this.ready();
    this.models = {
      getModelsOfType: ((type, provider) => native.getModelsOfType(type, provider)) as Models["getModelsOfType"],
      getModelOfType: ((type, provider, id) => native.getModelOfType(type, provider, id)) as Models["getModelOfType"],
      getAvailableOfType: (async (type, provider, options) => {
        await ready();
        return native.getAvailableOfType(type, provider, options);
      }) as Models["getAvailableOfType"],
      generateImages: async (model, context, options): Promise<AssistantImages> => {
        await ready();
        // Dispatch the registered model, never a caller-built one, so a
        // disabled or forged model (or a foreign baseUrl) cannot reach a provider.
        const registered = native.getModelOfType("image", model.provider, model.id);
        if (!registered) {
          return {
            api: model.api,
            provider: model.provider,
            model: model.id,
            output: [],
            stopReason: "error",
            errorMessage: "This image model is turned off or unavailable in Settings → Image Generation.",
            timestamp: Date.now(),
          };
        }
        const first = await native.generateImages(registered, context, imageRequestOptions(registered.provider, options, 0));
        const requestedCount = requestedImageParams(options).count ?? 1;
        if (registered.provider !== "openrouter" || requestedCount <= 1 || first.stopReason !== "stop") {
          return explainAspectRatioRejection(registered.provider, options, first);
        }
        const combinedOutput = [...first.output];
        let imageCount = combinedOutput.filter((item) => item.type === "image").length;
        let combinedUsage = first.usage;
        // Follow-up calls in a single OpenRouter multi-image batch omit
        // `transformHeaders` so single-request caller claims are not charged twice.
        const followUpOptions = options
          ? (() => {
              const { transformHeaders: _claimOnce, ...rest } = options;
              return rest;
            })()
          : undefined;
        for (let attempt = 1; attempt < requestedCount && imageCount < requestedCount; attempt += 1) {
          if (options?.signal?.aborted) {
            return {
              ...first,
              output: [],
              stopReason: "aborted",
              errorMessage: "Image generation was cancelled.",
              ...(combinedUsage ? { usage: combinedUsage } : {}),
            };
          }
          const next = await native.generateImages(
            registered,
            context,
            imageRequestOptions(registered.provider, followUpOptions, attempt),
          );
          combinedUsage = mergeUsage(combinedUsage, next.usage);
          if (next.stopReason === "aborted" || options?.signal?.aborted) {
            return {
              ...next,
              output: [],
              stopReason: "aborted",
              errorMessage: "Image generation was cancelled.",
              ...(combinedUsage ? { usage: combinedUsage } : {}),
            };
          }
          if (next.stopReason !== "stop") {
            if (imageCount > 0) break;
            return explainAspectRatioRejection(registered.provider, options, {
              ...next,
              ...(combinedUsage ? { usage: combinedUsage } : {}),
            });
          }
          for (const item of next.output) {
            if (item.type === "image" && imageCount < requestedCount) {
              combinedOutput.push(item);
              imageCount += 1;
            }
          }
        }
        return {
          ...first,
          output: combinedOutput,
          ...(combinedUsage ? { usage: combinedUsage } : {}),
        };
      },
    };
  }

  /** Load settings and register providers once. Offline; never touches the network. */
  ready(): Promise<void> {
    if (!this.readyPromise) {
      const pending = (async () => {
        if (await this.deps.settings.loadedFromCorruptFile()) {
          this.deps.onWarning?.("Image generation settings were unreadable and have been reset to defaults.");
        }
        await this.register();
      })();
      this.readyPromise = pending;
      // A failed load (for example a transient disk error) is retried by the next call.
      pending.catch(() => {
        if (this.readyPromise === pending) this.readyPromise = undefined;
      });
    }
    return this.readyPromise;
  }

  /** The maker logo slug for a listed model, or one inferred from its id. */
  imageModelMaker(provider: string, id: string): string | undefined {
    const row = this.rows.find((candidate) => candidate.entry.provider === provider && candidate.entry.id === id);
    return row ? row.entry.maker : inferImageModelMaker(provider, id);
  }

  private curatedIds(provider: ImageGenerationProviderId): string[] {
    if (provider !== "openrouter") return curatedImageModels(provider).map((entry) => entry.id);
    return this.deps
      .openRouterModels()
      .filter((model) => model.provider === "openrouter" && model.type === "image")
      .map((model) => model.id);
  }

  /** Drop enable choices for ids no longer in any list, so the choice cap can't fill with stale ids. */
  private pruneEnabled(draft: ImageGenerationSettings): void {
    for (const provider of IMAGE_GENERATION_PROVIDER_IDS) {
      const choices = draft.enabled[provider];
      if (!choices) continue;
      const known = new Set([
        ...this.curatedIds(provider),
        ...(draft.custom[provider] ?? []).map((entry) => entry.id),
        ...(draft.fetched[provider]?.models ?? []).map((entry) => entry.id),
      ]);
      const kept = Object.entries(choices).filter(([id]) => known.has(id));
      if (kept.length !== Object.keys(choices).length) draft.enabled[provider] = Object.fromEntries(kept);
    }
  }

  private adapterFor(provider: ImageGenerationProviderId, id: string): ImageModelAdapter | undefined {
    return this.metadata.get(provider)?.get(id);
  }

  private buildRows(provider: ImageGenerationProviderId, settings: ImageGenerationSettings): CatalogRow[] {
    const rows: CatalogRow[] = [];
    const seen = new Set<string>();
    const add = (entry: ImageCatalogEntry, origin: ImageModelOrigin, bundled?: ImageModel<ImageApi>) => {
      if (seen.has(entry.id) || (provider === "openrouter" && AUTO_ROUTER.test(entry.id))) return;
      seen.add(entry.id);
      rows.push({
        entry,
        origin,
        enabled: isEnabled(settings, provider, entry.id, origin),
        model: piModel(entry, bundled),
      });
    };
    if (provider === "openrouter") {
      for (const model of this.deps.openRouterModels()) {
        if (model.provider === "openrouter" && model.type === "image") add(openRouterEntry(model), "curated", model);
      }
    } else {
      for (const entry of curatedImageModels(provider)) add(entry, "curated");
    }
    // Curated wins, then the user's custom metadata, then fetched lists.
    for (const entry of settings.custom[provider] ?? []) add(entry, "custom");
    for (const entry of settings.fetched[provider]?.models ?? []) add(entry, "fetched");
    return rows;
  }

  /** What a provider would register under `settings`: its rows, their origin and enable state. */
  private providerSignature(provider: ImageGenerationProviderId, settings: ImageGenerationSettings): string {
    return JSON.stringify(
      this.buildRows(provider, settings).map(({ entry, origin, enabled }) => [entry, origin, enabled]),
    );
  }

  /** Providers whose registered rows differ between two committed settings documents. */
  private changedProviders(
    before: ImageGenerationSettings,
    after: ImageGenerationSettings,
  ): ImageGenerationProviderId[] {
    return IMAGE_GENERATION_PROVIDER_IDS.filter(
      (provider) => this.providerSignature(provider, before) !== this.providerSignature(provider, after),
    );
  }

  /**
   * Rebuild the rows of `providers` and re-register only those providers;
   * every other provider keeps its registration. Each run reads the latest
   * committed settings when it starts, so a registration that runs after a
   * later commit still applies that commit, and overlapping mutations can't
   * leave a provider registered from an older document.
   */
  private register(providers: readonly ImageGenerationProviderId[] = IMAGE_GENERATION_PROVIDER_IDS): Promise<void> {
    const run = this.registration.then(async () => {
      const settings = await this.deps.settings.read();
      const rows: CatalogRow[] = [];
      for (const provider of IMAGE_GENERATION_PROVIDER_IDS) {
        if (!providers.includes(provider)) {
          rows.push(...this.rows.filter((row) => row.entry.provider === provider));
          continue;
        }
        const providerRows = this.buildRows(provider, settings);
        const metadata = new Map<string, ImageModelAdapter>();
        const models: ImageModel<ImageApi>[] = [];
        for (const row of providerRows) {
          if (!row.enabled) continue;
          metadata.set(row.entry.id, row.entry.adapter);
          models.push(row.model);
        }
        this.metadata.set(provider, metadata);
        this.native.setProvider(this.buildProvider(provider, models));
        rows.push(...providerRows);
      }
      this.rows = rows;
      this.settingsSnapshot = settings;
    });
    this.registration = run.catch(() => undefined);
    return run;
  }

  private buildProvider(provider: ImageGenerationProviderId, models: ImageModel<ImageApi>[]) {
    const common = {
      id: provider,
      name: IMAGE_GENERATION_PROVIDER_NAMES[provider],
      auth: { apiKey: imageKeyAuth(provider) },
      models,
    };
    const adapterDeps = { fetch: this.fetchImpl, ...(this.deps.pollIntervalMs ? { pollIntervalMs: this.deps.pollIntervalMs } : {}) };
    if (provider === "replicate") {
      return createProvider({
        ...common,
        baseUrl: REPLICATE_API_BASE,
        images: {
          [REPLICATE_IMAGES_API]: replicateImagesApi({
            ...adapterDeps,
            metadata: (id) => {
              const adapter = this.adapterFor("replicate", id);
              return adapter?.kind === "replicate" ? adapter : undefined;
            },
          }),
        },
      });
    }
    if (provider === "fal") {
      return createProvider({
        ...common,
        baseUrl: FAL_BASE_URL,
        images: {
          [FAL_IMAGES_API]: falImagesApi({
            ...adapterDeps,
            metadata: (id) => {
              const adapter = this.adapterFor("fal", id);
              return adapter?.kind === "fal" ? adapter : undefined;
            },
          }),
        },
      });
    }
    if (provider === "google") {
      return createProvider({
        ...common,
        baseUrl: GOOGLE_API_BASE,
        images: {
          [GOOGLE_IMAGES_API]: googleImagesApi({
            ...adapterDeps,
            metadata: (id) => {
              const adapter = this.adapterFor("google", id);
              return adapter?.kind === "google" ? adapter : undefined;
            },
          }),
        },
      });
    }
    if (provider === "openai") {
      return createProvider({
        ...common,
        baseUrl: OPENAI_API_BASE,
        images: {
          [OPENAI_IMAGES_API]: openaiImagesApi({
            ...adapterDeps,
            metadata: (id) => {
              const adapter = this.adapterFor("openai", id);
              return adapter?.kind === "openai" ? adapter : undefined;
            },
          }),
        },
      });
    }
    return createProvider({ ...common, baseUrl: OPENROUTER_BASE_URL, images: { "openrouter-images": openrouterImagesApi() } });
  }

  private async keyStatus(provider: ImageGenerationProviderId): Promise<ImageGenerationKeyStatus> {
    if (storedKey(await this.credentials.read(provider))) return { connected: true, source: "stored" };
    const ambient = (await this.authContext.env(IMAGE_GENERATION_ENV_VARS[provider]))?.trim();
    return ambient ? { connected: true, source: "env" } : { connected: false, source: null };
  }

  /** Key presence for every provider, read once and cached until a key changes. */
  private keyStatuses(): Promise<KeyStatuses> {
    if (!this.keyCache) {
      const pending = (async () => {
        const entries = await Promise.all(
          IMAGE_GENERATION_PROVIDER_IDS.map(async (provider) => [provider, await this.keyStatus(provider)] as const),
        );
        return Object.fromEntries(entries) as KeyStatuses;
      })();
      this.keyCache = pending;
      pending.catch(() => {
        if (this.keyCache === pending) this.keyCache = undefined;
      });
    }
    return this.keyCache;
  }

  private invalidateKeys(): void {
    this.keyCache = undefined;
    // A new key may see a different catalog: the next Fetch latest models goes to the network.
    this.catalogFetchedAt.clear();
  }

  private async resolvedKey(provider: ImageGenerationProviderId): Promise<string | undefined> {
    const stored = storedKey(await this.credentials.read(provider));
    if (stored) return stored;
    return (await this.authContext.env(IMAGE_GENERATION_ENV_VARS[provider]))?.trim() || undefined;
  }

  /** Redacted renderer state. Offline. */
  async getState(): Promise<ImageGenerationState> {
    await this.ready();
    await this.registration;
    const settings = this.settingsSnapshot ?? (await this.deps.settings.read());
    const keys = await this.keyStatuses();
    const providers = await Promise.all(
      IMAGE_GENERATION_PROVIDER_IDS.map(async (id) => {
        const fetched = settings.fetched[id];
        return {
          id,
          name: IMAGE_GENERATION_PROVIDER_NAMES[id],
          key: { ...keys[id] },
          fetchedAt: fetched?.fetchedAt ?? null,
          fetchedCount: fetched?.models.length ?? 0,
          fetchRequiresKey: id === "replicate" || id === "google" || id === "openai",
        };
      }),
    );
    const models: ImageGenerationModelView[] = this.rows.map(({ entry, origin, enabled }) => ({
      provider: entry.provider,
      id: entry.id,
      name: entry.name,
      ...(entry.maker ? { maker: entry.maker } : {}),
      acceptsReferenceImages: entry.acceptsReferenceImages,
      enabled,
      origin,
    }));
    return { providers, models, defaultModel: settings.defaultModel };
  }

  /**
   * Apply a settings change, then re-register each provider whose rows the
   * committed change altered. Which providers changed is decided from the
   * document the serialized store actually held before and after this
   * mutation, never from rows cached before it, so overlapping mutations
   * can't skip a provider they changed.
   */
  private async mutate(mutation: (draft: ImageGenerationSettings) => void): Promise<ImageGenerationState> {
    await this.ready();
    let before: ImageGenerationSettings | undefined;
    const after = await this.deps.settings.update((draft) => {
      before = structuredClone(draft);
      mutation(draft);
      this.pruneEnabled(draft);
    });
    await this.register(before ? this.changedProviders(before, after) : IMAGE_GENERATION_PROVIDER_IDS);
    return this.getState();
  }

  private requireRow(provider: ImageGenerationProviderId, id: string): CatalogRow {
    const row = this.rows.find((candidate) => candidate.entry.provider === provider && candidate.entry.id === id);
    if (!row) throw new ImageGenerationError("unknown_model", "That model isn't in the list.");
    return row;
  }

  async setKey(provider: ImageGenerationProviderId, value: unknown): Promise<ImageGenerationState> {
    const key = normalizeImageKey(value);
    await this.ready();
    try {
      await this.credentials.modify(provider, async () => ({ type: "api_key", key }));
    } finally {
      this.invalidateKeys();
    }
    return this.getState();
  }

  async removeKey(provider: ImageGenerationProviderId): Promise<ImageGenerationState> {
    await this.ready();
    try {
      await this.credentials.delete(provider);
    } finally {
      this.invalidateKeys();
    }
    return this.getState();
  }

  async setModelEnabled(provider: ImageGenerationProviderId, id: string, enabled: boolean): Promise<ImageGenerationState> {
    await this.ready();
    this.requireRow(provider, id);
    return this.mutate((draft) => {
      draft.enabled[provider] = { ...(draft.enabled[provider] ?? {}), [id]: enabled };
    });
  }

  /**
   * Apply many enable choices in one settings write and re-register each
   * affected provider once. Every model must be listed, or nothing is written.
   * Like `setModelEnabled`, turning off the default keeps it stored.
   */
  async setModelsEnabled(
    changes: readonly { provider: ImageGenerationProviderId; id: string; enabled: boolean }[],
  ): Promise<ImageGenerationState> {
    await this.ready();
    if (changes.length > IMAGE_GENERATION_LIMITS.maxBulkModelChanges) throw invalidRequest();
    const seen = new Set<string>();
    for (const { provider, id } of changes) {
      const key = `${provider}\u0000${id}`;
      const listed = this.rows.some((row) => row.entry.provider === provider && row.entry.id === id);
      if (!listed || seen.has(key)) throw invalidRequest("One or more of those models aren't in the list.");
      seen.add(key);
    }
    if (changes.length === 0) return this.getState();
    const providers = IMAGE_GENERATION_PROVIDER_IDS.filter((provider) =>
      changes.some((change) => change.provider === provider),
    );
    return this.mutate((draft) => {
      for (const provider of providers) draft.enabled[provider] = { ...(draft.enabled[provider] ?? {}) };
      for (const { provider, id, enabled } of changes) draft.enabled[provider]![id] = enabled;
    });
  }

  async setDefaultModel(ref: ImageModelRef | null): Promise<ImageGenerationState> {
    await this.ready();
    if (ref) this.requireRow(ref.provider, ref.id);
    return this.mutate((draft) => {
      draft.defaultModel = ref ? { provider: ref.provider, id: ref.id } : null;
      // Choosing a default turns that model on.
      if (ref) draft.enabled[ref.provider] = { ...(draft.enabled[ref.provider] ?? {}), [ref.id]: true };
    });
  }

  async addCustomModel(request: ImageGenerationAddCustomModelRequest): Promise<ImageGenerationState> {
    const entry = customEntry(request);
    await this.ready();
    const existing = this.rows.find((row) => row.entry.provider === entry.provider && row.entry.id === entry.id);
    if (existing && existing.origin !== "fetched") {
      throw new ImageGenerationError("invalid_request", "That model is already in the list.");
    }
    return this.mutate((draft) => {
      const custom = draft.custom[entry.provider] ?? [];
      if (custom.length >= IMAGE_GENERATION_LIMITS.maxCustomModelsPerProvider) {
        throw new ImageGenerationError("invalid_request", "You've reached the limit of custom models for this provider.");
      }
      draft.custom[entry.provider] = [...custom, entry];
      draft.enabled[entry.provider] = { ...(draft.enabled[entry.provider] ?? {}), [entry.id]: true };
    });
  }

  async removeCustomModel(ref: ImageModelRef): Promise<ImageGenerationState> {
    await this.ready();
    const row = this.requireRow(ref.provider, ref.id);
    if (row.origin !== "custom") throw new ImageGenerationError("invalid_request", "Only models you added can be removed.");
    return this.mutate((draft) => {
      draft.custom[ref.provider] = (draft.custom[ref.provider] ?? []).filter((entry) => entry.id !== ref.id);
      const choices = { ...(draft.enabled[ref.provider] ?? {}) };
      delete choices[ref.id];
      draft.enabled[ref.provider] = choices;
      if (draft.defaultModel?.provider === ref.provider && draft.defaultModel.id === ref.id) draft.defaultModel = null;
    });
  }

  /**
   * The user-pressed Fetch latest models. The only network path in this runtime besides generation.
   * Single-flight per provider: a press while one is running joins it (the first press's signal
   * governs the request; a joiner's own signal only stops its wait). A repeat shortly after a
   * success is answered from that result without contacting the provider again.
   */
  async fetchModels(provider: ImageGenerationProviderId, signal?: AbortSignal): Promise<ImageGenerationState> {
    let pending = this.catalogFetches.get(provider);
    if (!pending) {
      const fetchedAt = this.catalogFetchedAt.get(provider);
      const cooldown = this.deps.catalogFetchCooldownMs ?? IMAGE_CATALOG_FETCH_COOLDOWN_MS;
      if (fetchedAt !== undefined && Date.now() - fetchedAt < cooldown) return this.getState();
      pending = this.fetchModelsOnce(provider, signal).then((state) => {
        this.catalogFetchedAt.set(provider, Date.now());
        return state;
      });
      const settled = pending.finally(() => {
        if (this.catalogFetches.get(provider) === settled) this.catalogFetches.delete(provider);
      });
      this.catalogFetches.set(provider, settled);
      settled.catch(() => undefined);
      return settled;
    }
    if (!signal) return pending;
    signal.throwIfAborted();
    return new Promise<ImageGenerationState>((resolve, reject) => {
      const stop = () => reject(signal.reason);
      signal.addEventListener("abort", stop, { once: true });
      pending.then(resolve, reject).finally(() => signal.removeEventListener("abort", stop));
    });
  }

  private async fetchModelsOnce(provider: ImageGenerationProviderId, signal?: AbortSignal): Promise<ImageGenerationState> {
    await this.ready();
    const key = provider === "openrouter" ? undefined : await this.resolvedKey(provider);
    // The whole fetch, every page included, has one deadline.
    const deadline = AbortSignal.timeout(this.deps.catalogFetchTimeoutMs ?? IMAGE_CATALOG_FETCH_TIMEOUT_MS);
    const bounded = signal ? AbortSignal.any([signal, deadline]) : deadline;
    let models: ImageCatalogEntry[];
    try {
      models = await fetchImageModels(provider, { fetch: this.fetchImpl, key, signal: bounded });
    } catch (error) {
      if (error instanceof CatalogFetchError) throw new ImageGenerationError(error.code, error.message);
      throw new ImageGenerationError("network_error", `Aiden couldn't fetch ${IMAGE_GENERATION_PROVIDER_NAMES[provider]} models.`);
    }
    return this.mutate((draft) => {
      draft.fetched[provider] = { fetchedAt: Date.now(), models };
    });
  }

  /**
   * The model to preselect: the stored default when it is enabled and its
   * provider has a key, otherwise Nano Banana 2 when usable, otherwise the
   * first available model.
   */
  async defaultModel(): Promise<ImageModel<ImageApi> | undefined> {
    const row = await this.defaultRow();
    return row ? this.native.getModelOfType("image", row.entry.provider, row.entry.id) : undefined;
  }

  /**
   * Whether any image model can run and the one to preselect, without
   * reading credentials beyond the cached key presence. The name is the
   * curated name, otherwise the model id (never a provider-supplied name).
   */
  async snapshot(): Promise<ImageGenerationSnapshot> {
    const row = await this.defaultRow();
    if (!row) return { available: false };
    const { provider, id, name } = row.entry;
    return { available: true, defaultModel: { provider, id, name: row.origin === "curated" ? name : id } };
  }

  private async defaultRow(): Promise<CatalogRow | undefined> {
    await this.ready();
    await this.registration;
    const keys = await this.keyStatuses();
    const usable = this.rows.filter((row) => row.enabled && keys[row.entry.provider].connected);
    const find = (ref: { readonly provider: string; readonly id: string } | null | undefined) =>
      ref ? usable.find((row) => row.entry.provider === ref.provider && row.entry.id === ref.id) : undefined;
    // Automatic: the owner's Nano Banana 2 preference (shared with Create Images), then the first available.
    return find(this.settingsSnapshot?.defaultModel) ?? find(DEFAULT_IMAGE_MODEL) ?? usable[0];
  }

  /** Onboarding reset: remove every image key and the settings file contents. */
  async clearAll(): Promise<void> {
    const failures: unknown[] = [];
    for (const provider of IMAGE_GENERATION_PROVIDER_IDS) {
      await this.credentials.delete(provider).catch((error: unknown) => failures.push(error));
    }
    this.invalidateKeys();
    await this.deps.settings.reset().catch((error: unknown) => failures.push(error));
    await this.register().catch((error: unknown) => failures.push(error));
    if (failures.length > 0) throw new Error("Image generation settings were not fully cleared.");
  }
}
