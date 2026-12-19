/**
 * Pure request/response contract for Perplexity Sonar's API-key route.
 *
 * Only source citations cross this boundary.  Answer prose and provider
 * diagnostics remain untrusted input and are never used as an error message.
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

export const PERPLEXITY_ORIGIN = "https://api.perplexity.ai";
export const PERPLEXITY_ENDPOINT = `${PERPLEXITY_ORIGIN}/chat/completions`;
export const PERPLEXITY_MODEL = "sonar";
export const MAX_PERPLEXITY_REQUEST_BYTES = WEB_SEARCH_CORE_MAX_REQUEST_BYTES;
export const MAX_PERPLEXITY_RESPONSE_BYTES = WEB_SEARCH_CORE_MAX_RESPONSE_BYTES;
export const MAX_PERPLEXITY_RESULT_TITLE_BYTES = 512;
export const MAX_PERPLEXITY_RESULT_URL_BYTES = 2_048;
export const MAX_PERPLEXITY_RESULT_TEXT_BYTES = 4_096;

const PERPLEXITY_LABEL = "Perplexity";

export type PerplexityRequestContract = WebSearchCoreRequestContract<typeof PERPLEXITY_ENDPOINT>;
export type PerplexityApiKeyCredential = WebSearchCoreApiKeyCredential;
export type PerplexityErrorCategory = WebSearchCoreErrorCategory;
export type PerplexityErrorContract = WebSearchCoreErrorContract<"perplexity">;
export type PerplexityResult = WebSearchCoreResult;
export type PerplexityEvidence = WebSearchCoreEvidence<"perplexity">;
export type PerplexityParseOutcome = WebSearchCoreParseOutcome<"perplexity">;
export type PerplexityResponseContract = WebSearchCoreResponseContract;

type JsonRecord = Record<string, unknown>;

/** Build the fixed-origin Perplexity Sonar chat-completions request. */
export function buildPerplexityRequest(
  queryValue: string,
  numResultsValue: number | undefined,
  apiKeyValue: string | PerplexityApiKeyCredential,
): PerplexityRequestContract {
  // Validate the requested projection bound even though Sonar's chat
  // completions route does not expose a result-count field.
  return buildWebSearchCorePostRequest({
    providerId: "perplexity",
    providerLabel: PERPLEXITY_LABEL,
    url: PERPLEXITY_ENDPOINT,
    query: queryValue,
    numResults: numResultsValue,
    buildHeaders: () => ({
      Accept: "application/json",
      Authorization: `Bearer ${requireWebSearchCoreApiKeyCredential(
        apiKeyValue,
        "perplexity",
        PERPLEXITY_LABEL,
      )}`,
      "Content-Type": "application/json",
    }),
    buildBody: (query) =>
      JSON.stringify({
        model: PERPLEXITY_MODEL,
        messages: [{ role: "user", content: query }],
        max_tokens: 1_024,
        return_related_questions: false,
      }),
  });
}

export function perplexityHttpError(status: unknown): PerplexityErrorContract {
  return mapWebSearchCoreHttpError("perplexity", PERPLEXITY_LABEL, status);
}

export function perplexityTransportError(kind: unknown): PerplexityErrorContract {
  return mapWebSearchCoreTransportError("perplexity", PERPLEXITY_LABEL, kind);
}

function textValue(value: JsonRecord): string {
  for (const key of ["snippet", "description", "content", "text", "summary"]) {
    if (typeof value[key] === "string") return value[key] as string;
  }
  return "";
}

function titleValue(value: JsonRecord, index: number): string {
  for (const key of ["title", "name"]) {
    if (typeof value[key] === "string" && (value[key] as string).trim()) {
      return boundWebSearchText(value[key], MAX_PERPLEXITY_RESULT_TITLE_BYTES);
    }
  }
  return `Source ${index + 1}`;
}

function addResult(
  results: PerplexityResult[],
  seen: Set<string>,
  value: unknown,
  index: number,
  maximumResults: number,
): void {
  const record = typeof value === "string" ? { url: value } : isRecord(value) ? value : undefined;
  if (!record) return;
  const url = validateWebSearchResultUrl(
    record.url ?? record.link ?? record.source,
    MAX_PERPLEXITY_RESULT_URL_BYTES,
  );
  if (!url || seen.has(url) || results.length >= maximumResults) return;
  seen.add(url);
  results.push({
    title: titleValue(record, index),
    url,
    text: boundWebSearchText(textValue(record), MAX_PERPLEXITY_RESULT_TEXT_BYTES),
  });
}

function parsePayload(payload: unknown, maximumResults: number): PerplexityResult[] | undefined {
  if (!isRecord(payload)) return undefined;
  const results: PerplexityResult[] = [];
  const seen = new Set<string>();
  const searchResults = Array.isArray(payload.search_results)
    ? payload.search_results
    : Array.isArray(payload.results)
      ? payload.results
      : [];
  for (const [index, value] of searchResults.entries()) {
    addResult(results, seen, value, index, maximumResults);
    if (results.length >= maximumResults) break;
  }
  const citations = Array.isArray(payload.citations) ? payload.citations : [];
  for (const [index, value] of citations.entries()) {
    addResult(results, seen, value, results.length + index, maximumResults);
    if (results.length >= maximumResults) break;
  }
  return results.length > 0 ? results : undefined;
}

/** Parse one bounded Perplexity response into attributed source evidence. */
export function parsePerplexityResponse(
  response: PerplexityResponseContract,
  maximumResults = WEB_SEARCH_RESULTS_MAX_COUNT,
): PerplexityParseOutcome {
  return parseWebSearchCoreJsonResponse({
    providerId: "perplexity",
    providerLabel: PERPLEXITY_LABEL,
    response,
    maximumResults,
    parsePayload,
  });
}
