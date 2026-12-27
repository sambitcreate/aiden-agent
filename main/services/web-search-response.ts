/** Shared bounded response reading and best-effort transport cleanup. */
import { readBoundedBody } from "../shared/bounded-body.js";
import { webSearchError } from "./web-search-core.js";
import type { WebSearchProviderId } from "./web-search-provider-registry-core.js";

export { cancelResponseBody as cancelWebSearchResponse } from "../shared/bounded-body.js";

/** Read an HTTP body before parsing it; declared and streamed bytes are bounded. */
export function readBoundedWebSearchResponse(
  response: Response,
  signal: AbortSignal,
  maximumBytes: number,
  providerId: WebSearchProviderId = "exa",
): Promise<Uint8Array> {
  const invalidResponse = () => webSearchError("invalid-response", providerId);
  return readBoundedBody(response, {
    maxBytes: maximumBytes,
    signal,
    contentLengthMode: "strict-digits",
    errors: {
      tooLarge: invalidResponse,
      missingBody: invalidResponse,
      invalidChunk: invalidResponse,
      aborted: () => new DOMException("The request was aborted.", "AbortError"),
    },
  });
}
