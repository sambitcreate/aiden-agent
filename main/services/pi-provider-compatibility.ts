import type {
  Api,
  Model,
  Provider,
  ProviderStreams,
  SimpleStreamOptions,
} from "@earendil-works/pi-ai";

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
