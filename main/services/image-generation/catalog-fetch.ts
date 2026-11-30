// User-initiated "Fetch latest models" for the five image providers. Fixed
// endpoints, no redirects, bounded bytes and pages, strict parsing. Nothing
// here runs on startup, in the background, or during onboarding.

import { readBoundedBody } from "../../shared/bounded-body.js";
import {
  CURATED_FAL_IMAGE_MODELS,
  inferImageModelMaker,
  openRouterImageModelDisplayName,
} from "../../../renderer/shared/image-generation/catalog.js";
import {
  IMAGE_GENERATION_LIMITS,
  MAX_IMAGE_REFERENCES,
  REPLICATE_REFERENCE_FIELDS,
  type FalReferenceField,
  type ImageCatalogEntry,
  type ImageGenerationErrorCode,
  type ImageGenerationProviderId,
  type ReplicateReferenceField,
  type ReplicateReferenceMode,
} from "../../../renderer/shared/image-generation/types.js";
import {
  IMAGE_ASPECT_RATIOS,
  supportedImageAspectRatios,
  type FalAspectRatioSupport,
  type ImageAspectRatio,
} from "../../../renderer/shared/image-generation/aspect-ratio.js";
import { isFalEndpointId } from "./fal-images.js";
import { isGoogleModelId } from "./google-images.js";
import { isOpenAIModelId } from "./openai-images.js";
import { REPLICATE_VERSION_ID } from "./settings-store.js";

type Fetch = typeof fetch;

export const OPENROUTER_IMAGE_MODELS_URL = "https://openrouter.ai/api/v1/models?output_modalities=image";
export const FAL_MODELS_URL = "https://api.fal.ai/v1/models";
export const REPLICATE_TEXT_TO_IMAGE_COLLECTION_URL = "https://api.replicate.com/v1/collections/text-to-image";
export const GOOGLE_MODELS_URL = "https://generativelanguage.googleapis.com/v1beta/models";
export const OPENAI_MODELS_URL = "https://api.openai.com/v1/models";

const MAX_CATALOG_BYTES = 4 * 1024 * 1024;
const MAX_PAGES_PER_CATEGORY = 5;
const MAX_MODELS = IMAGE_GENERATION_LIMITS.maxFetchedModelsPerProvider;
const MAX_ID = IMAGE_GENERATION_LIMITS.maxModelIdLength;
const MAX_NAME = IMAGE_GENERATION_LIMITS.maxModelNameLength;
const SLASH_ID = /^[a-z0-9][a-z0-9._:-]*\/[a-z0-9][a-z0-9._:-]*$/iu;
const REPLICATE_SEGMENT = /^[a-z0-9][a-z0-9._-]{0,99}$/iu;
const FAL_CURSOR = /^[A-Za-z0-9+/=_-]{1,128}$/u;

export class CatalogFetchError extends Error {
  constructor(
    readonly code: Extract<ImageGenerationErrorCode, "network_error" | "rejected_key" | "invalid_catalog" | "key_required">,
    message: string,
  ) {
    super(message);
    this.name = "CatalogFetchError";
  }
}

function record(value: unknown): Record<string, unknown> | undefined {
  return value !== null && typeof value === "object" && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : undefined;
}

function stringArray(value: unknown): string[] {
  return Array.isArray(value) ? value.filter((entry): entry is string => typeof entry === "string") : [];
}

function cleanName(value: unknown, fallback: string): string {
  if (typeof value !== "string") return fallback;
  // eslint-disable-next-line no-control-regex
  const name = value.replace(/[\u0000-\u001f\u007f]+/gu, " ").replace(/\s+/gu, " ").trim();
  return name && name.length <= MAX_NAME ? name : fallback;
}

function humanize(slug: string): string {
  return slug
    .split(/[-_]+/u)
    .filter(Boolean)
    .map((word) => (/^\d/u.test(word) ? word : word[0]!.toUpperCase() + word.slice(1)))
    .join(" ")
    .slice(0, MAX_NAME);
}

/** The whole user-pressed fetch (every page) must finish within this. */
export const IMAGE_CATALOG_FETCH_TIMEOUT_MS = 30_000;

function stopped(provider: string, signal: AbortSignal | undefined): CatalogFetchError {
  const reason: unknown = signal?.reason;
  const timedOut = reason instanceof Error && reason.name === "TimeoutError";
  return new CatalogFetchError(
    "network_error",
    timedOut ? `${provider} took too long to list its models. Try again.` : "Fetching models was cancelled.",
  );
}

function invalid(provider: string): CatalogFetchError {
  return new CatalogFetchError("invalid_catalog", `${provider} returned a model list Aiden can't read.`);
}

async function getJson(
  fetchImpl: Fetch,
  url: string,
  provider: string,
  headers: Record<string, string>,
  signal: AbortSignal | undefined,
): Promise<unknown> {
  let response: Response;
  try {
    response = await fetchImpl(url, {
      method: "GET",
      headers: { accept: "application/json", ...headers },
      redirect: "error",
      signal,
    });
  } catch {
    if (signal?.aborted) throw stopped(provider, signal);
    throw new CatalogFetchError("network_error", `Aiden couldn't reach ${provider}.`);
  }
  if (response.status === 401 || response.status === 403) {
    await response.body?.cancel().catch(() => undefined);
    throw new CatalogFetchError("rejected_key", `The ${provider} image key was rejected.`);
  }
  if (!response.ok) {
    await response.body?.cancel().catch(() => undefined);
    throw new CatalogFetchError("network_error", `${provider} couldn't list models (${response.status}).`);
  }
  const bytes = await readBoundedBody(response, {
    maxBytes: MAX_CATALOG_BYTES,
    signal,
    errors: {
      tooLarge: () => new CatalogFetchError("invalid_catalog", `${provider} returned an oversized model list.`),
      missingBody: () => invalid(provider),
      invalidChunk: () => invalid(provider),
      aborted: () => stopped(provider, signal),
    },
  }).catch((error: unknown) => {
    if (error instanceof CatalogFetchError) throw error;
    if (signal?.aborted) throw stopped(provider, signal);
    throw new CatalogFetchError("network_error", `Aiden couldn't reach ${provider}.`);
  });
  try {
    return JSON.parse(new TextDecoder("utf-8", { fatal: true }).decode(bytes)) as unknown;
  } catch {
    throw invalid(provider);
  }
}

// ---- OpenRouter ----

export function parseOpenRouterImageModels(value: unknown): ImageCatalogEntry[] {
  const data = record(value)?.data;
  if (!Array.isArray(data)) throw invalid("OpenRouter");
  const models: ImageCatalogEntry[] = [];
  const seen = new Set<string>();
  for (const raw of data) {
    if (models.length >= MAX_MODELS) break;
    const entry = record(raw);
    const id = typeof entry?.id === "string" ? entry.id.trim() : "";
    if (!id || id.length > MAX_ID || !SLASH_ID.test(id) || seen.has(id)) continue;
    if (/^openrouter\/auto(?:[-/]|$)/u.test(id)) continue;
    const architecture = record(entry?.architecture);
    const output = stringArray(architecture?.output_modalities);
    if (!output.includes("image")) continue;
    const input = stringArray(architecture?.input_modalities);
    seen.add(id);
    const maker = inferImageModelMaker("openrouter", id);
    models.push({
      provider: "openrouter",
      id,
      name: openRouterImageModelDisplayName(cleanName(entry?.name, id)),
      ...(maker ? { maker } : {}),
      acceptsReferenceImages: input.includes("image"),
      adapter: { kind: "openrouter", textOutput: output.includes("text") },
    });
  }
  return models;
}

export async function fetchOpenRouterImageModels(fetchImpl: Fetch, signal?: AbortSignal): Promise<ImageCatalogEntry[]> {
  return parseOpenRouterImageModels(await getJson(fetchImpl, OPENROUTER_IMAGE_MODELS_URL, "OpenRouter", {}, signal));
}

// ---- fal ----

export interface FalModelSummary {
  endpoint: string;
  name: string;
  group?: string;
  groupLabel?: string;
  referenceField?: FalReferenceField;
  maxReferences?: number;
  hasSchema?: boolean;
  aspectRatio?: FalAspectRatioSupport;
}

const CURATED_FAL_EDIT_META = new Map<string, { field: FalReferenceField; max: number }>(
  CURATED_FAL_IMAGE_MODELS.flatMap((entry) => {
    if (entry.adapter.kind !== "fal" || !entry.adapter.editEndpoint) return [];
    const field = entry.adapter.referenceField ?? "image_urls";
    const max = field === "image_url" ? 1 : (entry.adapter.maxReferences ?? 4);
    return [[entry.adapter.editEndpoint, { field, max }] as const];
  }),
);

function schemaEnumValues(
  value: unknown,
  schemas: Record<string, unknown> | undefined,
  depth = 0,
): unknown[] | undefined {
  const node = record(value);
  if (!node || depth > 4) return undefined;
  if (Array.isArray(node.enum)) return node.enum;
  const ref = node.$ref;
  if (typeof ref === "string" && ref.startsWith("#/components/schemas/")) {
    const name = ref.slice("#/components/schemas/".length);
    return Object.prototype.hasOwnProperty.call(schemas ?? {}, name)
      ? schemaEnumValues(schemas![name], schemas, depth + 1)
      : undefined;
  }
  for (const key of ["allOf", "anyOf", "oneOf"] as const) {
    const list = node[key];
    if (!Array.isArray(list)) continue;
    for (const item of list) {
      const found = schemaEnumValues(item, schemas, depth + 1);
      if (found) return found;
    }
  }
  return undefined;
}

function hasCustomSizeObject(
  value: unknown,
  schemas: Record<string, unknown> | undefined,
  depth = 0,
): boolean {
  const node = record(value);
  if (!node || depth > 4) return false;
  const ref = node.$ref;
  if (typeof ref === "string" && ref.startsWith("#/components/schemas/")) {
    const name = ref.slice("#/components/schemas/".length);
    return Object.prototype.hasOwnProperty.call(schemas ?? {}, name)
      ? hasCustomSizeObject(schemas![name], schemas, depth + 1)
      : false;
  }
  const properties = record(node.properties);
  if (properties && Object.prototype.hasOwnProperty.call(properties, "width") && Object.prototype.hasOwnProperty.call(properties, "height")) {
    return true;
  }
  for (const key of ["allOf", "anyOf", "oneOf"] as const) {
    const list = node[key];
    if (!Array.isArray(list)) continue;
    if (list.some((item) => hasCustomSizeObject(item, schemas, depth + 1))) return true;
  }
  return false;
}

function extractFalInputSchema(
  entry: Record<string, unknown>,
  metadata: Record<string, unknown> | undefined,
): { properties: Record<string, unknown>; schemas?: Record<string, unknown> } | undefined {
  const openapi = record(entry.openapi);
  if (openapi) {
    const schemas = record(record(openapi.components)?.schemas);
    const paths = record(openapi.paths);
    if (paths) {
      for (const pathValue of Object.values(paths)) {
        const post = record(record(pathValue)?.post);
        const schema = record(record(record(record(post?.requestBody)?.content)?.["application/json"])?.schema);
        const resolved = resolvedSchemaNode(schema, schemas);
        const props = record(resolved?.properties ?? schema?.properties);
        if (props) return { properties: props, schemas };
      }
    }
    if (schemas) {
      const directInput = record(record(schemas.Input)?.properties);
      if (directInput) return { properties: directInput, schemas };
      for (const [key, value] of Object.entries(schemas)) {
        if (!key.endsWith("Input")) continue;
        const props = record(record(value)?.properties);
        if (props) return { properties: props, schemas };
      }
    }
  }
  const inputSchema = record(entry.input_schema ?? metadata?.input_schema);
  const directProps = record(inputSchema?.properties);
  if (directProps) return { properties: directProps };
  return undefined;
}

function falSchemaCapabilities(
  entry: Record<string, unknown>,
  metadata: Record<string, unknown> | undefined,
): Pick<FalModelSummary, "referenceField" | "maxReferences" | "hasSchema" | "aspectRatio"> {
  const extracted = extractFalInputSchema(entry, metadata);
  if (!extracted) return {};
  const { properties, schemas } = extracted;

  let referenceField: FalReferenceField | undefined;
  let maxReferences: number | undefined;
  const multi = resolvedSchemaNode(properties.image_urls, schemas);
  if (multi && (multi.type === "array" || Object.prototype.hasOwnProperty.call(properties, "image_urls"))) {
    referenceField = "image_urls";
    const max = multi.maxItems;
    maxReferences =
      typeof max === "number" && Number.isSafeInteger(max) && max >= 1 ? Math.min(max, MAX_IMAGE_REFERENCES) : 4;
  } else {
    const single = resolvedSchemaNode(properties.image_url, schemas);
    if (single && (single.type === "string" || Object.prototype.hasOwnProperty.call(properties, "image_url"))) {
      referenceField = "image_url";
      maxReferences = 1;
    }
  }

  let aspectRatio: FalAspectRatioSupport | undefined;
  if (Object.prototype.hasOwnProperty.call(properties, "aspect_ratio")) {
    const values = schemaEnumValues(properties.aspect_ratio, schemas);
    const supported = values ? supportedImageAspectRatios(values) : [];
    if (supported.length > 0) aspectRatio = { field: "aspect_ratio", values: supported };
  }
  if (!aspectRatio && Object.prototype.hasOwnProperty.call(properties, "image_size")) {
    aspectRatio = hasCustomSizeObject(properties.image_size, schemas)
      ? { field: "image_size", customSizes: true }
      : { field: "image_size" };
  }

  return {
    hasSchema: true,
    ...(referenceField ? { referenceField, maxReferences } : {}),
    ...(aspectRatio ? { aspectRatio } : {}),
  };
}

/** Parse one page of `GET /v1/models`. */
export function parseFalModelsPage(value: unknown): { models: FalModelSummary[]; nextCursor?: string } {
  const body = record(value);
  const list = body?.models;
  if (!Array.isArray(list)) throw invalid("fal");
  const models: FalModelSummary[] = [];
  for (const raw of list) {
    const entry = record(raw);
    const endpoint = typeof entry?.endpoint_id === "string" ? entry.endpoint_id.trim() : "";
    if (!endpoint || endpoint.length > MAX_ID || !isFalEndpointId(endpoint)) continue;
    const metadata = record(entry?.metadata);
    if (metadata?.status !== undefined && metadata.status !== "active") continue;
    if (metadata?.kind !== undefined && metadata.kind !== "inference") continue;
    const group = record(metadata?.group);
    const capabilities = falSchemaCapabilities(entry!, metadata);
    models.push({
      endpoint,
      name: cleanName(metadata?.display_name, endpoint),
      ...(typeof group?.key === "string" ? { group: group.key } : {}),
      ...(typeof group?.label === "string" ? { groupLabel: group.label } : {}),
      ...capabilities,
    });
  }
  const cursor = body?.next_cursor;
  const nextCursor =
    body?.has_more === true && typeof cursor === "string" && FAL_CURSOR.test(cursor) ? cursor : undefined;
  return { models, ...(nextCursor ? { nextCursor } : {}) };
}

function editCandidates(endpoint: string): string[] {
  const segments = endpoint.split("/");
  const last = segments[segments.length - 1];
  const parent = segments.slice(0, -1).join("/");
  const candidates = [`${endpoint}/edit`];
  if (last === "text-to-image" || last === "generate") {
    candidates.push(`${parent}/edit`, `${parent}/edit-image`, `${parent}/image-to-image`);
  }
  return candidates;
}

function falEditReferenceSpec(
  editModel: FalModelSummary,
): { field: FalReferenceField; max: number } | undefined {
  if (editModel.referenceField) {
    return {
      field: editModel.referenceField,
      max: editModel.referenceField === "image_url" ? 1 : (editModel.maxReferences ?? 4),
    };
  }
  // If we inspected the edit model's OpenAPI schema and it had neither `image_url` nor `image_urls`,
  // do not blindly force an unsupported reference field.
  if (editModel.hasSchema) return undefined;
  const curated = CURATED_FAL_EDIT_META.get(editModel.endpoint);
  if (curated) return curated;
  if (/\bkontext\b/iu.test(editModel.endpoint) && !/\bmulti\b/iu.test(editModel.endpoint)) {
    return { field: "image_url", max: 1 };
  }
  return { field: "image_urls", max: 4 };
}

/**
 * Pair text-to-image endpoints with their edit siblings (by path pattern, then
 * same model group + namespace) and keep unpaired standalone image-to-image
 * models. Reference-image fields and aspect-ratio support come from the model's
 * OpenAPI schema whenever present, instead of assuming `image_urls`.
 */
export function pairFalModels(
  textModels: readonly FalModelSummary[],
  editModels: readonly FalModelSummary[],
): ImageCatalogEntry[] {
  const editByEndpoint = new Map(editModels.map((model) => [model.endpoint, model]));
  const pairedEdits = new Set<string>();
  const entries: ImageCatalogEntry[] = [];
  const seen = new Set<string>();
  for (const model of textModels) {
    if (entries.length >= MAX_MODELS) break;
    if (seen.has(model.endpoint)) continue;
    seen.add(model.endpoint);
    const matchedEndpoint = editCandidates(model.endpoint).find((candidate) => editByEndpoint.has(candidate));
    let editModel = matchedEndpoint ? editByEndpoint.get(matchedEndpoint) : undefined;
    if (!editModel && model.group) {
      const namespace = model.endpoint.split("/", 1)[0];
      editModel = editModels.find(
        (candidate) =>
          candidate.group === model.group &&
          /\bedit/iu.test(candidate.groupLabel ?? "") &&
          candidate.endpoint.split("/", 1)[0] === namespace,
      );
    }
    const refSpec = editModel ? falEditReferenceSpec(editModel) : undefined;
    if (editModel && refSpec) pairedEdits.add(editModel.endpoint);
    const aspectRatio = model.aspectRatio ?? editModel?.aspectRatio;
    const maker = inferImageModelMaker("fal", model.endpoint);
    entries.push({
      provider: "fal",
      id: model.endpoint,
      name: model.name,
      ...(maker ? { maker } : {}),
      acceptsReferenceImages: editModel !== undefined && refSpec !== undefined,
      adapter: {
        kind: "fal",
        textEndpoint: model.endpoint,
        ...(editModel && refSpec
          ? { editEndpoint: editModel.endpoint, referenceField: refSpec.field, maxReferences: refSpec.max }
          : {}),
        ...(aspectRatio ? { aspectRatio } : {}),
      },
    });
  }

  // Keep standalone image-to-image endpoints that have no text-to-image sibling.
  for (const editModel of editModels) {
    if (entries.length >= MAX_MODELS) break;
    if (pairedEdits.has(editModel.endpoint) || seen.has(editModel.endpoint)) continue;
    const refSpec = falEditReferenceSpec(editModel);
    if (!refSpec) continue;
    seen.add(editModel.endpoint);
    const maker = inferImageModelMaker("fal", editModel.endpoint);
    entries.push({
      provider: "fal",
      id: editModel.endpoint,
      name: editModel.name,
      ...(maker ? { maker } : {}),
      acceptsReferenceImages: true,
      adapter: {
        kind: "fal",
        textEndpoint: editModel.endpoint,
        editEndpoint: editModel.endpoint,
        referenceField: refSpec.field,
        maxReferences: refSpec.max,
        ...(editModel.aspectRatio ? { aspectRatio: editModel.aspectRatio } : {}),
      },
    });
  }

  return entries;
}

async function fetchFalCategory(
  fetchImpl: Fetch,
  category: "text-to-image" | "image-to-image",
  key: string | undefined,
  signal: AbortSignal | undefined,
): Promise<FalModelSummary[]> {
  const headers: Record<string, string> = key ? { authorization: `Key ${key}` } : {};
  const models: FalModelSummary[] = [];
  let cursor: string | undefined;
  for (let page = 0; page < MAX_PAGES_PER_CATEGORY; page += 1) {
    const url = new URL(FAL_MODELS_URL);
    url.searchParams.set("category", category);
    url.searchParams.set("status", "active");
    url.searchParams.set("expand", "openapi-3.0");
    if (cursor) url.searchParams.set("cursor", cursor);
    const parsed = parseFalModelsPage(await getJson(fetchImpl, url.href, "fal", headers, signal));
    models.push(...parsed.models);
    if (!parsed.nextCursor || parsed.nextCursor === cursor || models.length >= MAX_MODELS) break;
    cursor = parsed.nextCursor;
  }
  return models;
}

export async function fetchFalImageModels(
  fetchImpl: Fetch,
  key: string | undefined,
  signal?: AbortSignal,
): Promise<ImageCatalogEntry[]> {
  const textModels = await fetchFalCategory(fetchImpl, "text-to-image", key, signal);
  const editModels = await fetchFalCategory(fetchImpl, "image-to-image", key, signal);
  return pairFalModels(textModels, editModels);
}

// ---- Replicate ----

const REFERENCE_FIELD_PREFERENCE: readonly ReplicateReferenceField[] = [
  "image_input",
  "input_images",
  "images",
  "image",
  "input_image",
  "subject_reference",
];

/**
 * The schema node for an Input property with `$ref` and `allOf`/`anyOf`/`oneOf`
 * wrappers followed, skipping `{ type: "null" }` branches so nullable schemas
 * resolve to their non-null type.
 */
function resolvedSchemaNode(
  value: unknown,
  schemas: Record<string, unknown> | undefined,
  depth = 0,
): Record<string, unknown> | undefined {
  const node = record(value);
  if (!node || depth > 4) return undefined;
  if (node.type === "null") return undefined;
  if (Array.isArray(node.type)) {
    const nonNull = node.type.find((entry): entry is string => typeof entry === "string" && entry !== "null");
    return nonNull ? { ...node, type: nonNull } : undefined;
  }
  if (typeof node.type === "string") return node;
  const ref = node.$ref;
  if (typeof ref === "string" && ref.startsWith("#/components/schemas/")) {
    const name = ref.slice("#/components/schemas/".length);
    return Object.prototype.hasOwnProperty.call(schemas ?? {}, name)
      ? resolvedSchemaNode(schemas![name], schemas, depth + 1)
      : undefined;
  }
  for (const key of ["allOf", "anyOf", "oneOf"] as const) {
    const list = node[key];
    if (!Array.isArray(list)) continue;
    for (const item of list) {
      const found = resolvedSchemaNode(item, schemas, depth + 1);
      if (found) return found;
    }
  }
  return undefined;
}

/**
 * Read the reference-image field from a Replicate OpenAPI Input schema. The
 * property's own type decides whether it takes a list or one image, so a
 * model whose `image` input is an array is sent an array.
 */
export function replicateReferenceField(
  schema: unknown,
): { field: ReplicateReferenceField; max: number; mode: ReplicateReferenceMode } | undefined {
  const schemas = record(record(record(schema)?.components)?.schemas);
  const properties = record(record(schemas?.Input)?.properties);
  if (!properties) return undefined;
  for (const field of REFERENCE_FIELD_PREFERENCE) {
    const property = resolvedSchemaNode(properties[field], schemas);
    if (!property) continue;
    if (property.type === "array") {
      const max = property.maxItems;
      return {
        field,
        mode: "array",
        max: typeof max === "number" && Number.isSafeInteger(max) && max >= 1 ? Math.min(max, MAX_IMAGE_REFERENCES) : 4,
      };
    }
    if (property.type === "string") return { field, mode: "single", max: 1 };
  }
  return undefined;
}

/**
 * The ratios a Replicate model accepts on its `aspect_ratio` input, read from
 * the OpenAPI Input schema: an inline `enum`, or Cog's usual
 * `allOf: [{ $ref: "#/components/schemas/aspect_ratio" }]`. Undefined when the
 * model has no such enum or it holds none of Aiden's ratios.
 */
export function replicateAspectRatios(schema: unknown): ImageAspectRatio[] | undefined {
  const schemas = record(record(record(schema)?.components)?.schemas);
  const property = record(record(schemas?.Input)?.properties)?.aspect_ratio;
  const enumOf = (value: unknown, depth: number): unknown[] | undefined => {
    const node = record(value);
    if (!node || depth > 3) return undefined;
    if (Array.isArray(node.enum)) return node.enum;
    const ref = node.$ref;
    if (typeof ref === "string" && ref.startsWith("#/components/schemas/")) {
      const name = ref.slice("#/components/schemas/".length);
      return Object.prototype.hasOwnProperty.call(schemas ?? {}, name) ? enumOf(schemas![name], depth + 1) : undefined;
    }
    for (const key of ["allOf", "anyOf", "oneOf"] as const) {
      const list = node[key];
      if (!Array.isArray(list)) continue;
      for (const item of list) {
        const found = enumOf(item, depth + 1);
        if (found) return found;
      }
    }
    return undefined;
  };
  const values = enumOf(property, 0);
  if (!values) return undefined;
  const ratios = supportedImageAspectRatios(values);
  return ratios.length > 0 ? ratios : undefined;
}

export function parseReplicateCollection(value: unknown): ImageCatalogEntry[] {
  const list = record(value)?.models;
  if (!Array.isArray(list)) throw invalid("Replicate");
  const entries: ImageCatalogEntry[] = [];
  const seen = new Set<string>();
  for (const raw of list) {
    if (entries.length >= MAX_MODELS) break;
    const model = record(raw);
    const owner = typeof model?.owner === "string" ? model.owner : "";
    const name = typeof model?.name === "string" ? model.name : "";
    if (!REPLICATE_SEGMENT.test(owner) || !REPLICATE_SEGMENT.test(name)) continue;
    const id = `${owner}/${name}`;
    if (id.length > MAX_ID || seen.has(id)) continue;
    const latest = record(model?.latest_version);
    const version = typeof latest?.id === "string" && REPLICATE_VERSION_ID.test(latest.id) ? latest.id : undefined;
    const reference = replicateReferenceField(latest?.openapi_schema);
    const aspectRatios = replicateAspectRatios(latest?.openapi_schema);
    seen.add(id);
    const maker = inferImageModelMaker("replicate", id);
    entries.push({
      provider: "replicate",
      id,
      name: humanize(name),
      ...(maker ? { maker } : {}),
      acceptsReferenceImages: reference !== undefined,
      adapter: {
        kind: "replicate",
        ...(reference
          ? {
              referenceField: reference.field,
              // Stored only when the schema disagrees with the field name's usual shape.
              ...(reference.mode !== REPLICATE_REFERENCE_FIELDS[reference.field] ? { referenceMode: reference.mode } : {}),
              maxReferences: reference.max,
            }
          : {}),
        // Community models only run by version, so keep the one the schema came from.
        ...(version ? { version } : {}),
        ...(aspectRatios ? { aspectRatios } : {}),
      },
    });
  }
  return entries;
}

export async function fetchReplicateImageModels(
  fetchImpl: Fetch,
  key: string | undefined,
  signal?: AbortSignal,
): Promise<ImageCatalogEntry[]> {
  if (!key) throw new CatalogFetchError("key_required", "Add a Replicate key to fetch its model list.");
  return parseReplicateCollection(
    await getJson(fetchImpl, REPLICATE_TEXT_TO_IMAGE_COLLECTION_URL, "Replicate", { authorization: `Bearer ${key}` }, signal),
  );
}

// ---- Google Gemini ----

const GOOGLE_PAGE_TOKEN = /^[A-Za-z0-9+/=_-]{1,256}$/u;
const IMAGEN_ASPECT_RATIOS: readonly ImageAspectRatio[] = ["1:1", "16:9", "9:16", "4:3", "3:4"];

export function parseGoogleImageModelsPage(value: unknown): {
  models: ImageCatalogEntry[];
  nextPageToken?: string;
} {
  const body = record(value);
  const list = body?.models;
  if (!Array.isArray(list)) throw invalid("Google Gemini");
  const models: ImageCatalogEntry[] = [];
  const seen = new Set<string>();
  for (const raw of list) {
    if (models.length >= MAX_MODELS) break;
    const entry = record(raw);
    const rawName = typeof entry?.name === "string" ? entry.name.trim() : "";
    const id = rawName.startsWith("models/") ? rawName.slice("models/".length) : rawName;
    if (!id || id.length > MAX_ID || !isGoogleModelId(id) || seen.has(id)) continue;
    const methods = stringArray(entry?.supportedGenerationMethods);
    const lower = id.toLowerCase();
    const isImagen = lower.startsWith("imagen-");
    const isGeminiImage = lower.startsWith("gemini-") && lower.includes("image");
    if (!isImagen && !isGeminiImage) continue;
    if (isImagen && methods.length > 0 && !methods.includes("predict")) continue;
    if (isGeminiImage && methods.length > 0 && !methods.includes("generateContent")) continue;
    seen.add(id);
    const displayName = cleanName(entry?.displayName, humanize(id));
    if (isImagen) {
      models.push({
        provider: "google",
        id,
        name: displayName,
        maker: "google",
        acceptsReferenceImages: false,
        adapter: {
          kind: "google",
          mode: "imagen",
          aspectRatios: IMAGEN_ASPECT_RATIOS,
        },
      });
    } else {
      models.push({
        provider: "google",
        id,
        name: displayName,
        maker: "google",
        acceptsReferenceImages: true,
        adapter: {
          kind: "google",
          mode: "gemini",
          maxReferences: MAX_IMAGE_REFERENCES,
          aspectRatios: IMAGE_ASPECT_RATIOS,
          ...(/gemini-3/iu.test(lower) ? { supportsResolution: true } : {}),
        },
      });
    }
  }
  const token = body?.nextPageToken;
  const nextPageToken = typeof token === "string" && GOOGLE_PAGE_TOKEN.test(token) ? token : undefined;
  return { models, ...(nextPageToken ? { nextPageToken } : {}) };
}

export async function fetchGoogleImageModels(
  fetchImpl: Fetch,
  key: string | undefined,
  signal?: AbortSignal,
): Promise<ImageCatalogEntry[]> {
  if (!key) throw new CatalogFetchError("key_required", "Add a Google Gemini key to fetch its model list.");
  const models: ImageCatalogEntry[] = [];
  const seen = new Set<string>();
  let pageToken: string | undefined;
  for (let page = 0; page < MAX_PAGES_PER_CATEGORY; page += 1) {
    const url = new URL(GOOGLE_MODELS_URL);
    url.searchParams.set("pageSize", "100");
    if (pageToken) url.searchParams.set("pageToken", pageToken);
    const parsed = parseGoogleImageModelsPage(
      await getJson(fetchImpl, url.href, "Google Gemini", { "x-goog-api-key": key }, signal),
    );
    for (const model of parsed.models) {
      if (models.length >= MAX_MODELS) break;
      if (seen.has(model.id)) continue;
      seen.add(model.id);
      models.push(model);
    }
    if (!parsed.nextPageToken || parsed.nextPageToken === pageToken || models.length >= MAX_MODELS) break;
    pageToken = parsed.nextPageToken;
  }
  return models;
}

// ---- OpenAI ----

function openAIModelDisplayName(id: string): string {
  const lower = id.toLowerCase();
  if (lower.startsWith("dall-e-")) return `DALL·E ${id.slice("dall-e-".length)}`.slice(0, MAX_NAME);
  if (lower.startsWith("gpt-image-")) {
    return `GPT Image ${humanize(id.slice("gpt-image-".length))}`.trim().slice(0, MAX_NAME);
  }
  return humanize(id);
}

export function parseOpenAIImageModels(value: unknown): ImageCatalogEntry[] {
  const list = record(value)?.data;
  if (!Array.isArray(list)) throw invalid("OpenAI");
  const models: ImageCatalogEntry[] = [];
  const seen = new Set<string>();
  for (const raw of list) {
    if (models.length >= MAX_MODELS) break;
    const entry = record(raw);
    const id = typeof entry?.id === "string" ? entry.id.trim() : "";
    if (!id || id.length > MAX_ID || !isOpenAIModelId(id) || seen.has(id)) continue;
    const lower = id.toLowerCase();
    const isGptImage = lower.startsWith("gpt-image-");
    const isDalle = lower.startsWith("dall-e-");
    if (!isGptImage && !isDalle) continue;
    seen.add(id);
    if (isGptImage) {
      models.push({
        provider: "openai",
        id,
        name: openAIModelDisplayName(id),
        maker: "openai",
        acceptsReferenceImages: true,
        adapter: {
          kind: "openai",
          family: "gpt-image",
          maxReferences: MAX_IMAGE_REFERENCES,
        },
      });
    } else {
      models.push({
        provider: "openai",
        id,
        name: openAIModelDisplayName(id),
        maker: "openai",
        acceptsReferenceImages: false,
        adapter: {
          kind: "openai",
          family: "dall-e-3",
        },
      });
    }
  }
  return models;
}

export async function fetchOpenAIImageModels(
  fetchImpl: Fetch,
  key: string | undefined,
  signal?: AbortSignal,
): Promise<ImageCatalogEntry[]> {
  if (!key) throw new CatalogFetchError("key_required", "Add an OpenAI key to fetch its model list.");
  return parseOpenAIImageModels(
    await getJson(fetchImpl, OPENAI_MODELS_URL, "OpenAI", { authorization: `Bearer ${key}` }, signal),
  );
}

export function fetchImageModels(
  provider: ImageGenerationProviderId,
  options: { fetch: Fetch; key: string | undefined; signal?: AbortSignal },
): Promise<ImageCatalogEntry[]> {
  if (provider === "openrouter") return fetchOpenRouterImageModels(options.fetch, options.signal);
  if (provider === "fal") return fetchFalImageModels(options.fetch, options.key, options.signal);
  if (provider === "google") return fetchGoogleImageModels(options.fetch, options.key, options.signal);
  if (provider === "openai") return fetchOpenAIImageModels(options.fetch, options.key, options.signal);
  return fetchReplicateImageModels(options.fetch, options.key, options.signal);
}
