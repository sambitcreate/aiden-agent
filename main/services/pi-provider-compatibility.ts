import type {
  Api,
  Model,
  Provider,
  ProviderStreams,
  SimpleStreamOptions,
} from "@earendil-works/pi-ai";
import { lookupPdfFilename } from "./generation-messages.js";

const PDF_DATA_URL_PREFIX = "data:application/pdf;base64,";
const OPENAI_RESPONSES_PDF_APIS = new Set<string>([
  "openai-responses",
  "openai-codex-responses",
  "azure-openai-responses",
]);

/**
 * Rewrite Pi's generic image-content wire blocks carrying `application/pdf` into
 * each provider's native PDF document block:
 * - Anthropic (`anthropic-messages`): `type: "document"` with base64 `application/pdf` source.
 * - OpenAI Responses (`openai-responses`, `openai-codex-responses`, `azure-openai-responses`):
 *   `type: "input_file"` with `filename` and `file_data`.
 * - Google (`google-generative-ai`, `google-vertex`): already emitted natively as
 *   `inlineData: { mimeType: "application/pdf", data }` by Pi.
 */
export function transformNativePdfPayload(
  payload: unknown,
  model: Pick<Model<Api>, "api">,
): unknown {
  if (!payload || typeof payload !== "object") return payload;
  const record = payload as Record<string, unknown>;

  if (model.api === "anthropic-messages" && Array.isArray(record.messages)) {
    let changed = false;
    const messages = record.messages.map((message) => {
      if (!message || typeof message !== "object") return message;
      const msg = message as Record<string, unknown>;
      if (!Array.isArray(msg.content)) return message;
      let msgChanged = false;
      const content = msg.content.map((part) => {
        if (!part || typeof part !== "object") return part;
        const block = part as Record<string, unknown>;
        const source =
          block.source && typeof block.source === "object"
            ? (block.source as Record<string, unknown>)
            : undefined;
        if (
          block.type === "image" &&
          source?.type === "base64" &&
          source.media_type === "application/pdf"
        ) {
          msgChanged = true;
          changed = true;
          return { ...block, type: "document" };
        }
        return part;
      });
      return msgChanged ? { ...msg, content } : message;
    });
    return changed ? { ...record, messages } : payload;
  }

  if (OPENAI_RESPONSES_PDF_APIS.has(model.api) && Array.isArray(record.input)) {
    let changed = false;
    const input = record.input.map((item) => {
      if (!item || typeof item !== "object") return item;
      const entry = item as Record<string, unknown>;
      if (!Array.isArray(entry.content)) return item;
      let entryChanged = false;
      const content = entry.content.map((part) => {
        if (!part || typeof part !== "object") return part;
        const block = part as Record<string, unknown>;
        if (
          block.type === "input_image" &&
          typeof block.image_url === "string" &&
          block.image_url.startsWith(PDF_DATA_URL_PREFIX)
        ) {
          entryChanged = true;
          changed = true;
          const base64 = block.image_url.slice(PDF_DATA_URL_PREFIX.length);
          const filename = lookupPdfFilename(base64) ?? "document.pdf";
          return {
            type: "input_file",
            filename,
            file_data: block.image_url,
          };
        }
        return part;
      });
      return entryChanged ? { ...entry, content } : item;
    });
    return changed ? { ...record, input } : payload;
  }

  return payload;
}

/** Wrap a `streamSimple` transport so native PDF blocks are rewritten via `onPayload`. */
export function withNativePdfDocumentStreams(
  streamSimple: ProviderStreams["streamSimple"],
): ProviderStreams["streamSimple"] {
  return (model, context, options) => {
    if (model.api !== "anthropic-messages" && !OPENAI_RESPONSES_PDF_APIS.has(model.api)) {
      return streamSimple(model, context, options);
    }
    const upstreamOnPayload = options?.onPayload;
    return streamSimple(model, context, {
      ...options,
      onPayload: async (payload, payloadModel) => {
        const transformed = transformNativePdfPayload(payload, payloadModel);
        if (!upstreamOnPayload) return transformed;
        const next = await upstreamOnPayload(transformed, payloadModel);
        return next === undefined ? transformed : next;
      },
    });
  };
}

/** Add reviewed transports to a pinned Pi provider without rebuilding its auth contract. */
export function withProviderStreamOverrides(
  provider: Provider,
  overrides: Partial<Record<Api, ProviderStreams>>,
): Provider {
  const streamsFor = (model: Model<Api>) => overrides[model.api];
  return {
    ...provider,
    stream: (model, context, options) =>
      streamsFor(model)?.stream(model, context, options) ??
      provider.stream(model, context, options),
    streamSimple: (model, context, options) =>
      streamsFor(model)?.streamSimple(model, context, options) ??
      provider.streamSimple(model, context, options),
  };
}

/**
 * Pi 1.8.0 natively maps Google `xhigh` to `GoogleSdkThinkingLevel.XHIGH` on
 * both `google-generative-ai` and `google-vertex` (and falls back to `high`
 * for budget-based Gemini 2.5 models). Retained as a pass-through hook for
 * existing desktop and CLI call sites.
 */
export function adaptGoogleXHighStreamOptions(
  _model: Model<Api>,
  options: SimpleStreamOptions | undefined,
): SimpleStreamOptions | undefined {
  return options;
}

/**
 * Keep pinned Pi providers compatible with newer reviewed transports and capabilities.
 * Pi 1.8.0 natively ships `opencode-go` `openai-responses` (with its
 * `x-opencode-session` header wrapper) and Google `xhigh` thinking, so no
 * provider overrides are needed on the 1.8.0 line.
 */
export function withAidenPiCompatibility(provider: Provider): Provider {
  return provider;
}

export function additionalAidenPiApis(_providerId: string): readonly string[] {
  return [];
}
