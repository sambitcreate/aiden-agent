/**
 * Pure request/response contract for Gemini API-key Google Search grounding.
 *
 * This Wave 1 adapter intentionally excludes ADC, gateways, browser cookies,
 * and model-provider auth.  The only credential accepted here is the
 * main-owned Gemini API key, sent in the reviewed header placement.
 */

import {
  WEB_SEARCH_CORE_MAX_REQUEST_BYTES,
  WEB_SEARCH_CORE_MAX_RESPONSE_BYTES,
  WEB_SEARCH_RESULTS_MAX_COUNT,
  boundWebSearchText,
  buildWebSearchCorePostRequest,
  isRecord,
  mapWebSearchCoreHttpError,
  mapWebSearchCoreTransportError,
  parseWebSearchCoreJsonResponse,
  requireWebSearchCoreApiKeyCredential,
  validateWebSearchResultUrl,
  type WebSearchCoreApiKeyCredential,
  type WebSearchCoreErrorCategory,
  type WebSearchCoreErrorContract,
  type WebSearchCoreEvidence,
  type WebSearchCoreParseOutcome,
  type WebSearchCoreRequestContract,
  type WebSearchCoreResponseContract,
  type WebSearchCoreResult,
} from "./web-search-adapter-kit.js";

export const GEMINI_ORIGIN = "https://generativelanguage.googleapis.com";
export const GEMINI_API_VERSION = "v1beta";
export const GEMINI_MODEL = "gemini-3.6-flash";
export const GEMINI_API_ENDPOINT = `${GEMINI_ORIGIN}/${GEMINI_API_VERSION}/models/${GEMINI_MODEL}:generateContent`;
export const MAX_GEMINI_REQUEST_BYTES = WEB_SEARCH_CORE_MAX_REQUEST_BYTES;
export const MAX_GEMINI_RESPONSE_BYTES = WEB_SEARCH_CORE_MAX_RESPONSE_BYTES;
export const MAX_GEMINI_RESULT_TITLE_BYTES = 512;
export const MAX_GEMINI_RESULT_URL_BYTES = 2_048;
export const MAX_GEMINI_RESULT_TEXT_BYTES = 4_096;

const GEMINI_LABEL = "Gemini";

export type GeminiRequestContract = WebSearchCoreRequestContract<typeof GEMINI_API_ENDPOINT>;
export type GeminiApiKeyCredential = WebSearchCoreApiKeyCredential;
export type GeminiErrorCategory = WebSearchCoreErrorCategory;
export type GeminiErrorContract = WebSearchCoreErrorContract<"gemini">;
export type GeminiResult = WebSearchCoreResult;
export type GeminiEvidence = WebSearchCoreEvidence<"gemini">;
export type GeminiParseOutcome = WebSearchCoreParseOutcome<"gemini">;
export type GeminiResponseContract = WebSearchCoreResponseContract;

/** Build Gemini's fixed-origin `generateContent` request with Google Search. */
export function buildGeminiRequest(
  queryValue: string,
  numResultsValue: number | undefined,
  apiKeyValue: string | GeminiApiKeyCredential,
): GeminiRequestContract {
  // Google Search grounding does not expose a result-count request field;
  // Aiden applies the common cap while mapping grounding chunks below.
  return buildWebSearchCorePostRequest({
    providerId: "gemini",
    providerLabel: GEMINI_LABEL,
    url: GEMINI_API_ENDPOINT,
    query: queryValue,
    numResults: numResultsValue,
    buildHeaders: () => ({
      Accept: "application/json",
      "Content-Type": "application/json",
      "x-goog-api-key": requireWebSearchCoreApiKeyCredential(apiKeyValue, "gemini", GEMINI_LABEL),
    }),
    buildBody: (query) =>
      JSON.stringify({
        contents: [{ role: "user", parts: [{ text: query }] }],
        // Keep this spelling aligned with the audited Pi Web Access integration.
        tools: [{ google_search: {} }],
      }),
  });
}

export function geminiHttpError(status: unknown): GeminiErrorContract {
  return mapWebSearchCoreHttpError("gemini", GEMINI_LABEL, status);
}

export function geminiTransportError(kind: unknown): GeminiErrorContract {
  return mapWebSearchCoreTransportError("gemini", GEMINI_LABEL, kind);
}

interface GroundingChunk {
  web?: { uri?: unknown; title?: unknown };
}

interface GroundingSupport {
  segment?: { text?: unknown };
  groundingChunkIndices?: unknown;
}

interface ParsedGroundingChunks {
  results: GeminiResult[];
  /** Map raw grounding-chunk indexes to the compact result array. */
  resultIndexByChunk: Map<number, number>;
}

function parseGroundingChunks(
  value: unknown,
  maximumResults: number,
): ParsedGroundingChunks | undefined {
  if (!Array.isArray(value)) return undefined;
  const chunks = value as unknown as GroundingChunk[];
  const results: GeminiResult[] = [];
  const resultIndexByChunk = new Map<number, number>();
  for (const [index, chunk] of chunks.entries()) {
    if (!isRecord(chunk) || !isRecord(chunk.web)) continue;
    const url = validateWebSearchResultUrl(chunk.web.uri, MAX_GEMINI_RESULT_URL_BYTES);
    if (!url) continue;
    const duplicateResultIndex = results.findIndex((result) => result.url === url);
    if (duplicateResultIndex >= 0) {
      resultIndexByChunk.set(index, duplicateResultIndex);
      continue;
    }
    const title =
      boundWebSearchText(chunk.web.title, MAX_GEMINI_RESULT_TITLE_BYTES) || `Source ${index + 1}`;
    resultIndexByChunk.set(index, results.length);
    results.push({ title, url, text: "" });
    if (results.length >= maximumResults) break;
  }
  return results.length > 0 ? { results, resultIndexByChunk } : undefined;
}

function applyGroundingSupports(
  results: GeminiResult[],
  resultIndexByChunk: ReadonlyMap<number, number>,
  value: unknown,
): void {
  if (!Array.isArray(value)) return;
  for (const support of value as unknown as GroundingSupport[]) {
    if (!isRecord(support)) continue;
    const text = boundWebSearchText(
      isRecord(support.segment) ? support.segment.text : undefined,
      MAX_GEMINI_RESULT_TEXT_BYTES,
    );
    if (!text || !Array.isArray(support.groundingChunkIndices)) continue;
    for (const index of support.groundingChunkIndices) {
      if (!Number.isSafeInteger(index) || index < 0) continue;
      const result = results[resultIndexByChunk.get(index) ?? -1];
      if (result && !result.text) result.text = text;
    }
  }
}

function parsePayload(payload: unknown, maximumResults: number): GeminiResult[] | undefined {
  if (!isRecord(payload) || !Array.isArray(payload.candidates) || !payload.candidates[0]) {
    return undefined;
  }
  const candidate = payload.candidates[0];
  if (!isRecord(candidate)) return undefined;
  const metadata = isRecord(candidate.groundingMetadata)
    ? candidate.groundingMetadata
    : isRecord(candidate.grounding_metadata)
      ? candidate.grounding_metadata
      : undefined;
  const parsedChunks = parseGroundingChunks(
    metadata?.groundingChunks ?? metadata?.grounding_chunks,
    maximumResults,
  );
  if (!parsedChunks) return undefined;
  applyGroundingSupports(
    parsedChunks.results,
    parsedChunks.resultIndexByChunk,
    metadata?.groundingSupports ?? metadata?.grounding_supports,
  );
  return parsedChunks.results;
}

/** Parse one bounded Gemini grounding response into attributed source evidence. */
export function parseGeminiResponse(
  response: GeminiResponseContract,
  maximumResults = WEB_SEARCH_RESULTS_MAX_COUNT,
): GeminiParseOutcome {
  return parseWebSearchCoreJsonResponse({
    providerId: "gemini",
    providerLabel: GEMINI_LABEL,
    response,
    maximumResults,
    parsePayload,
  });
}
