/**
 * Pure request/response contract for Parallel's hosted Search MCP service.
 *
 * Transport and credentials stay in the main-process adapter registry.  This
 * module only validates the fixed JSON-RPC envelope and turns the untrusted
 * MCP result into the provider-independent search evidence shape.
 */

import {
  WEB_SEARCH_CORE_MAX_REQUEST_BYTES,
  WEB_SEARCH_CORE_MAX_RESPONSE_BYTES,
  WEB_SEARCH_RESULTS_MAX_COUNT,
  boundWebSearchText,
  buildWebSearchCorePostRequest,
  buildWebSearchMcpToolCallBody,
  isRecord,
  mapWebSearchCoreHttpError,
  mapWebSearchCoreTransportError,
  parseWebSearchCoreMcpResponse,
  parseWebSearchFormattedResults,
  resolveWebSearchCoreOptionalApiKey,
  validateWebSearchResultUrl,
  type WebSearchCoreErrorCategory,
  type WebSearchCoreErrorContract,
  type WebSearchCoreEvidence,
  type WebSearchCoreOptionalApiKeyCredential,
  type WebSearchCoreParseOutcome,
  type WebSearchCoreRequestContract,
  type WebSearchCoreResponseContract,
  type WebSearchCoreResult,
} from "./web-search-adapter-kit.js";

export const PARALLEL_MCP_ORIGIN = "https://search.parallel.ai";
export const PARALLEL_MCP_ENDPOINT = `${PARALLEL_MCP_ORIGIN}/mcp`;
export const PARALLEL_MCP_TOOL = "web_search";
export const MAX_PARALLEL_MCP_REQUEST_BYTES = WEB_SEARCH_CORE_MAX_REQUEST_BYTES;
export const MAX_PARALLEL_MCP_RESPONSE_BYTES = WEB_SEARCH_CORE_MAX_RESPONSE_BYTES;
export const MAX_PARALLEL_MCP_RESULT_TITLE_BYTES = 512;
export const MAX_PARALLEL_MCP_RESULT_URL_BYTES = 2_048;
export const MAX_PARALLEL_MCP_RESULT_TEXT_BYTES = 4_096;

const PARALLEL_MCP_LABEL = "Parallel MCP";

export type ParallelMcpCredential = WebSearchCoreOptionalApiKeyCredential;
export type ParallelMcpRequestContract = WebSearchCoreRequestContract<typeof PARALLEL_MCP_ENDPOINT>;
export type ParallelMcpErrorCategory = WebSearchCoreErrorCategory;
export type ParallelMcpErrorContract = WebSearchCoreErrorContract<"parallel-mcp">;
export type ParallelMcpResult = WebSearchCoreResult;
export type ParallelMcpEvidence = WebSearchCoreEvidence<"parallel-mcp">;
export type ParallelMcpParseOutcome = WebSearchCoreParseOutcome<"parallel-mcp">;
export type ParallelMcpResponseContract = WebSearchCoreResponseContract;

/** Build Parallel's fixed-origin JSON-RPC Search MCP request. */
export function buildParallelMcpRequest(
  queryValue: string,
  numResultsValue: number | undefined,
  credential: ParallelMcpCredential,
): ParallelMcpRequestContract {
  // The MCP tool does not expose a stable count field; validate the local
  // projection bound and cap the returned sources after parsing instead.
  return buildWebSearchCorePostRequest({
    providerId: "parallel-mcp",
    providerLabel: PARALLEL_MCP_LABEL,
    url: PARALLEL_MCP_ENDPOINT,
    query: queryValue,
    numResults: numResultsValue,
    buildHeaders: () => {
      const apiKey = resolveWebSearchCoreOptionalApiKey(
        credential,
        "parallel-mcp",
        PARALLEL_MCP_LABEL,
      );
      return {
        Accept: "application/json, text/event-stream",
        "Content-Type": "application/json",
        ...(apiKey ? { Authorization: `Bearer ${apiKey}` } : {}),
      };
    },
    buildBody: (query) =>
      buildWebSearchMcpToolCallBody(PARALLEL_MCP_TOOL, {
        objective: query,
        search_queries: [query],
      }),
  });
}

export function parallelMcpHttpError(status: unknown): ParallelMcpErrorContract {
  return mapWebSearchCoreHttpError("parallel-mcp", PARALLEL_MCP_LABEL, status);
}

export function parallelMcpTransportError(kind: unknown): ParallelMcpErrorContract {
  return mapWebSearchCoreTransportError("parallel-mcp", PARALLEL_MCP_LABEL, kind);
}

function resultFromRecord(value: unknown, index: number): ParallelMcpResult | undefined {
  if (!isRecord(value)) return undefined;
  const url = validateWebSearchResultUrl(value.url, MAX_PARALLEL_MCP_RESULT_URL_BYTES);
  if (!url) return undefined;
  const excerpts = Array.isArray(value.excerpts)
    ? value.excerpts.filter((entry): entry is string => typeof entry === "string").join(" ")
    : "";
  const textValue = value.text ?? value.snippet ?? value.content ?? excerpts;
  return {
    title:
      boundWebSearchText(value.title, MAX_PARALLEL_MCP_RESULT_TITLE_BYTES) || `Source ${index + 1}`,
    url,
    text: boundWebSearchText(textValue, MAX_PARALLEL_MCP_RESULT_TEXT_BYTES),
  };
}

function parseObjectResults(
  value: unknown,
  maximumResults: number,
): ParallelMcpResult[] | undefined {
  if (!isRecord(value)) return undefined;
  const nested = isRecord(value.data) ? value.data : value;
  const rawResults = nested.results;
  if (!Array.isArray(rawResults)) return undefined;
  const results: ParallelMcpResult[] = [];
  for (const [index, item] of rawResults.entries()) {
    const result = resultFromRecord(item, index);
    if (result) results.push(result);
    if (results.length >= maximumResults) break;
  }
  return results.length > 0 ? results : undefined;
}

function parsePayload(value: unknown, maximumResults: number): ParallelMcpResult[] | undefined {
  const objectResults = parseObjectResults(value, maximumResults);
  if (objectResults) return objectResults;
  if (typeof value !== "string") return undefined;
  try {
    const parsed = JSON.parse(value) as unknown;
    const parsedResults = parseObjectResults(parsed, maximumResults);
    if (parsedResults) return parsedResults;
  } catch {
    // Parallel MCP may return a human-readable result block in text content.
  }
  return parseWebSearchFormattedResults(value, {
    maximumResults,
    maxTitle: MAX_PARALLEL_MCP_RESULT_TITLE_BYTES,
    maxUrl: MAX_PARALLEL_MCP_RESULT_URL_BYTES,
    maxText: MAX_PARALLEL_MCP_RESULT_TEXT_BYTES,
    allowExcerptHeader: true,
  });
}

/** Parse one bounded Parallel Search MCP response without exposing raw data. */
export function parseParallelMcpResponse(
  response: ParallelMcpResponseContract,
  maximumResults = WEB_SEARCH_RESULTS_MAX_COUNT,
): ParallelMcpParseOutcome {
  return parseWebSearchCoreMcpResponse({
    providerId: "parallel-mcp",
    providerLabel: PARALLEL_MCP_LABEL,
    response,
    maximumResults,
    includeStructuredContent: true,
    rpcErrorCategory: "upstream",
    parsePayload,
  });
}
