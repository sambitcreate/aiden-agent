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

export const EXA_MCP_ORIGIN = "https://mcp.exa.ai";
export const EXA_MCP_ENDPOINT = `${EXA_MCP_ORIGIN}/mcp?tools=web_search_exa`;
export const EXA_MCP_TOOL = "web_search_exa";
export const MAX_EXA_MCP_REQUEST_BYTES = WEB_SEARCH_CORE_MAX_REQUEST_BYTES;
export const MAX_EXA_MCP_RESPONSE_BYTES = WEB_SEARCH_CORE_MAX_RESPONSE_BYTES;
export const MAX_EXA_RESULT_TITLE_CHARACTERS = 300;
export const MAX_EXA_RESULT_URL_CHARACTERS = 2_048;
export const MAX_EXA_RESULT_TEXT_CHARACTERS = 1_200;

const EXA_LABEL = "Exa";

export type ExaCredential = WebSearchCoreOptionalApiKeyCredential;
export type ExaMcpRequestContract = WebSearchCoreRequestContract<typeof EXA_MCP_ENDPOINT, false>;
export type ExaMcpErrorCategory = WebSearchCoreErrorCategory;
export type ExaMcpErrorContract = WebSearchCoreErrorContract<"exa">;
export type ExaMcpResult = WebSearchCoreResult;
export type ExaMcpEvidence = WebSearchCoreEvidence<"exa">;
export type ExaMcpParseOutcome = WebSearchCoreParseOutcome<"exa">;
export type ExaMcpResponseContract = WebSearchCoreResponseContract;

/**
 * Builds the reviewed hosted-Exa MCP request without performing I/O. The URL,
 * tool name, auth header, and redirect mode are adapter-owned constants.
 */
export function buildExaMcpRequest(
  queryValue: string,
  numResultsValue: number | undefined,
  credential: ExaCredential,
): ExaMcpRequestContract {
  return buildWebSearchCorePostRequest({
    providerId: "exa",
    providerLabel: EXA_LABEL,
    url: EXA_MCP_ENDPOINT,
    query: queryValue,
    numResults: numResultsValue,
    hardened: false,
    buildHeaders: () => {
      const apiKey = resolveWebSearchCoreOptionalApiKey(credential, "exa", EXA_LABEL);
      return {
        accept: "application/json, text/event-stream",
        "content-type": "application/json",
        ...(apiKey ? { "x-api-key": apiKey } : {}),
      };
    },
    buildBody: (query, numResults) =>
      buildWebSearchMcpToolCallBody(EXA_MCP_TOOL, { query, numResults }),
  });
}

export function exaMcpHttpError(status: unknown): ExaMcpErrorContract {
  return mapWebSearchCoreHttpError("exa", EXA_LABEL, status);
}

export function exaMcpTransportError(kind: unknown): ExaMcpErrorContract {
  return mapWebSearchCoreTransportError("exa", EXA_LABEL, kind);
}

function resultFromRecord(value: unknown, index: number): ExaMcpResult | undefined {
  if (!isRecord(value)) return undefined;
  const url = validateWebSearchResultUrl(value.url, MAX_EXA_RESULT_URL_CHARACTERS, "code-points");
  if (!url) return undefined;
  const highlights = Array.isArray(value.highlights)
    ? value.highlights.filter((entry): entry is string => typeof entry === "string").join(" ")
    : "";
  return {
    title:
      boundWebSearchText(value.title, MAX_EXA_RESULT_TITLE_CHARACTERS, "code-points") ||
      `Source ${index + 1}`,
    url,
    text: boundWebSearchText(
      value.text || highlights,
      MAX_EXA_RESULT_TEXT_CHARACTERS,
      "code-points",
    ),
  };
}

function parseJsonResults(content: string, maximumResults: number): ExaMcpResult[] | undefined {
  let parsed: unknown;
  try {
    parsed = JSON.parse(content);
  } catch {
    return undefined;
  }
  if (!isRecord(parsed) || !Array.isArray(parsed.results)) return undefined;
  const results: ExaMcpResult[] = [];
  for (const [index, value] of parsed.results.entries()) {
    const result = resultFromRecord(value, index);
    if (result) results.push(result);
    if (results.length >= maximumResults) break;
  }
  return results.length > 0 ? results : undefined;
}

function parseFormattedResults(
  content: string,
  maximumResults: number,
): ExaMcpResult[] | undefined {
  return parseWebSearchFormattedResults(content, {
    maximumResults,
    maxTitle: MAX_EXA_RESULT_TITLE_CHARACTERS,
    maxUrl: MAX_EXA_RESULT_URL_CHARACTERS,
    maxText: MAX_EXA_RESULT_TEXT_CHARACTERS,
    unit: "code-points",
  });
}

/**
 * Parses one already byte-bounded Exa MCP response contract. Raw provider error
 * bodies and JSON-RPC messages are never returned or incorporated into errors.
 */
export function parseExaMcpResponse(
  response: ExaMcpResponseContract,
  maximumResults = WEB_SEARCH_RESULTS_MAX_COUNT,
): ExaMcpParseOutcome {
  return parseWebSearchCoreMcpResponse({
    providerId: "exa",
    providerLabel: EXA_LABEL,
    response,
    maximumResults,
    parsePayload: (payload, limit) =>
      typeof payload === "string"
        ? (parseJsonResults(payload, limit) ?? parseFormattedResults(payload, limit))
        : undefined,
  });
}
