import { anthropicMessagesApi, openAICompletionsApi } from "@earendil-works/pi-ai/compat";
import {
  createModels,
  createProvider,
  lazyStream,
  type Api,
  type AuthResult,
  type Model,
  type Models,
  type ProviderHeaders,
  type ProviderStreams,
} from "@earendil-works/pi-ai";
import {
  OPENAI_CODEX_BASE_URL,
  OPENAI_CODEX_PROVIDER_ID,
  OPENAI_CODEX_PROVIDER_LABEL,
} from "./codex-provider.js";
import type { PreparedCodexIsolatedStream } from "./codex-provider.js";
import { customEndpointCacheAffinity } from "./custom-endpoint-cache-affinity.js";
import {
  resolveRuntimeApiKey,
  resolveRuntimeBaseUrl,
  resolveRuntimeHeaders,
} from "./generation-runtime.js";
import { withOpenCodeSessionAttribution } from "./opencode-session-attribution.js";
import { withoutMessageThreads } from "./pi-message-threads.js";
import { withNativePdfDocumentStreams } from "./pi-provider-compatibility.js";
import { withPromptCacheBreakpoints } from "./prompt-cache-breakpoints.js";
import type { RuntimeModelLimits } from "./models-catalog-core.js";
import type { StoredProvider } from "./types.js";
import { customModelThinkingLevels } from "../../renderer/shared/custom-model-options.js";
import { settingsPathLabel } from "../../renderer/shared/settings-section.js";

const ZERO_COST = { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 };
const openaiStreams = openAICompletionsApi();
const anthropicStreams = anthropicMessagesApi();

const codexRuntimeProvider: StoredProvider = {
  id: OPENAI_CODEX_PROVIDER_ID,
  kind: "openai",
  label: OPENAI_CODEX_PROVIDER_LABEL,
  baseUrl: OPENAI_CODEX_BASE_URL,
  models: [],
  needsKey: true,
  isPreset: true,
};

function streamsFor(api: Api): ProviderStreams {
  return api === "anthropic-messages" ? anthropicStreams : openaiStreams;
}

function apiFor(provider: StoredProvider): Api {
  return provider.kind === "anthropic" ? "anthropic-messages" : "openai-completions";
}

export function buildModel(
  provider: StoredProvider,
  modelId: string,
  limits: RuntimeModelLimits,
): Model<Api> {
  const options = provider.modelMetadata?.[modelId]?.overrides;
  const effortLevels =
    provider.kind === "openai" && limits.reasoning ? customModelThinkingLevels(options) : undefined;
  const customThinkingMap = effortLevels
    ? {
        off: effortLevels.includes("off") ? "none" : null,
        minimal: null,
        low: effortLevels.includes("low") ? "low" : null,
        medium: effortLevels.includes("medium") ? "medium" : null,
        high: effortLevels.includes("high") ? "high" : null,
        xhigh: effortLevels.includes("xhigh") ? "xhigh" : null,
        max: effortLevels.includes("max") ? "max" : null,
      }
    : undefined;
  const thinkingCompat =
    provider.kind === "anthropic" && limits.forceAdaptiveThinking
      ? { forceAdaptiveThinking: true }
      : effortLevels
        ? options?.effortControl === "glm"
          ? {
              thinkingFormat: "chat-template" as const,
              supportsReasoningEffort: false,
              chatTemplateKwargs: {
                enable_thinking: { $var: "thinking.enabled" },
                reasoning_effort: { $var: "thinking.effort", omitWhenOff: true },
              },
            }
          : { thinkingFormat: "openai" as const, supportsReasoningEffort: true }
        : undefined;
  // A listed custom endpoint routes the chat's requests by the chat id, as
  // api.openai.com does by default.
  const cacheAffinity =
    provider.kind === "openai"
      ? customEndpointCacheAffinity(resolveRuntimeBaseUrl(provider))
      : undefined;
  return {
    id: modelId,
    name: modelId,
    api: apiFor(provider),
    provider: provider.id,
    baseUrl: resolveRuntimeBaseUrl(provider),
    reasoning: limits.reasoning,
    input: limits.input as Model<Api>["input"],
    cost: ZERO_COST,
    contextWindow: limits.contextWindow,
    maxTokens: limits.maxTokens,
    thinkingLevelMap: customThinkingMap ?? limits.thinkingLevelMap,
    samplingParamsByThinkingLevel: limits.samplingParamsByThinkingLevel,
    compat: cacheAffinity ? { ...thinkingCompat, ...cacheAffinity } : thinkingCompat,
  };
}

export interface ResolvedModelRuntime {
  provider: StoredProvider;
  model: Model<Api>;
  /** Owning Pi collection for auth, streaming, and future native Harness operations. */
  models: Models;
  apiKey: string | undefined;
  headers: ProviderHeaders | undefined;
  streams: Pick<ProviderStreams, "streamSimple">;
  /** Main-owned guarded credential handoff for isolated provider dispatch. */
  prepareIsolatedStream?: (
    model: Model<Api>,
    options?: Parameters<ProviderStreams["streamSimple"]>[2],
  ) => Promise<PreparedCodexIsolatedStream>;
  /** One-shot host provenance from the most recently settled isolated request. */
  consumeIsolatedHostFailure?: () => "inference" | "policy" | undefined;
}

/**
 * Freeze one already-resolved Pi auth result into a Bot request. The wrapper
 * delegates directly to the owning provider so Models cannot re-read ambient
 * env/profile/ADC authority after the Bot admission fence has been checked.
 */
export function withPinnedBotProviderAuth(
  runtime: ResolvedModelRuntime,
  auth: AuthResult,
  providerStream: ProviderStreams["streamSimple"],
  deferred?: Pick<ProviderStreams, "fetchDeferred" | "cancelDeferred">,
): ResolvedModelRuntime {
  const pinnedOptions = <
    T extends { apiKey?: string; headers?: ProviderHeaders; env?: Record<string, string> },
  >(
    model: Model<Api>,
    options?: T,
  ) => {
    if (model.provider !== runtime.model.provider || model.id !== runtime.model.id)
      throw new Error("Pinned Bot provider auth cannot be reused for another model.");
    return {
      model: auth.auth.baseUrl ? { ...model, baseUrl: auth.auth.baseUrl } : model,
      options: {
        ...options,
        apiKey: auth.auth.apiKey,
        headers: { ...(options?.headers ?? {}), ...(auth.auth.headers ?? {}) },
        env: { ...(options?.env ?? {}), ...(auth.env ?? {}) },
      },
    };
  };
  const models = new Proxy(runtime.models, {
    get(target, property) {
      if (property === "getAuth")
        return (async (model) => {
          // Pi accepts either a provider id or a model. A provider lookup still
          // refers to this one admitted runtime; it cannot open ambient auth.
          if (typeof model === "string") {
            if (model !== runtime.model.provider)
              throw new Error("Pinned Bot provider auth cannot be reused for another provider.");
          } else if (
            model.provider !== runtime.model.provider ||
            model.id !== runtime.model.id ||
            !("contextWindow" in model)
          )
            throw new Error("Pinned Bot provider auth cannot be reused for another model.");
          return { ...auth, auth: { ...auth.auth }, ...(auth.env ? { env: { ...auth.env } } : {}) };
        }) as Models["getAuth"];
      if (property === "fetchDeferred")
        return (async (model, handle, options) => {
          if (!deferred?.fetchDeferred)
            throw new Error("This pinned Bot provider does not support deferred responses.");
          const pinned = pinnedOptions(model, options);
          return deferred.fetchDeferred(pinned.model, handle, pinned.options).result();
        }) as Models["fetchDeferred"];
      if (property === "cancelDeferred")
        return (async (model, handle, options) => {
          if (!deferred?.cancelDeferred)
            throw new Error("This pinned Bot provider does not support deferred cancellation.");
          const pinned = pinnedOptions(model, options);
          await deferred.cancelDeferred(pinned.model, handle, pinned.options);
        }) as Models["cancelDeferred"];
      const value = Reflect.get(target, property, target) as unknown;
      return typeof value === "function" ? value.bind(target) : value;
    },
  });
  return {
    ...runtime,
    models,
    streams: {
      // The bare provider stream skips the runtime's wrapper, so the pinned
      // stream adds the same breakpoints and native PDF transforms itself.
      streamSimple: withNativePdfDocumentStreams(
        withPromptCacheBreakpoints((model, context, options) =>
          lazyStream(model, async () => {
            if (model.provider !== runtime.model.provider || model.id !== runtime.model.id) {
              throw new Error("Pinned Bot provider auth cannot be reused for another model.");
            }
            const requestModel = auth.auth.baseUrl
              ? { ...model, baseUrl: auth.auth.baseUrl }
              : model;
            const headers =
              auth.auth.headers || options?.headers
                ? { ...(options?.headers ?? {}), ...(auth.auth.headers ?? {}) }
                : undefined;
            const env =
              auth.env || options?.env
                ? { ...(options?.env ?? {}), ...(auth.env ?? {}) }
                : undefined;
            return providerStream(requestModel, context, {
              ...options,
              apiKey: auth.auth.apiKey,
              headers,
              env,
            });
          }),
        ),
      ),
    },
  };
}

export interface ModelRuntimeDependencies {
  getProvider(providerId: string): Promise<StoredProvider | undefined>;
  getApiKey(provider: StoredProvider): Promise<string | null>;
  resolveRuntimeLimits(provider: StoredProvider, modelId: string): Promise<RuntimeModelLimits>;
  codex: {
    models: Models;
    prepareRuntimeModel(modelId: string, signal?: AbortSignal): Promise<Model<Api>>;
    streamSimple: ProviderStreams["streamSimple"];
    prepareIsolatedStream?: ResolvedModelRuntime["prepareIsolatedStream"];
  };
  native: {
    models: Models;
    getProvider(providerId: string): StoredProvider | undefined;
    getModel(providerId: string, modelId: string): Model<Api> | undefined;
    streamSimple: ProviderStreams["streamSimple"];
  };
}

/** Electron-free resolver so legacy and OAuth routing stay deterministic under test. */
export async function resolveModelRuntimeWith(
  dependencies: ModelRuntimeDependencies,
  providerId: string,
  modelId: string,
  signal?: AbortSignal,
  conversationId?: string,
): Promise<ResolvedModelRuntime> {
  if (providerId === OPENAI_CODEX_PROVIDER_ID) {
    const model = await dependencies.codex.prepareRuntimeModel(modelId, signal);
    return {
      provider: codexRuntimeProvider,
      model,
      models: dependencies.codex.models,
      apiKey: undefined,
      headers: undefined,
      streams: {
        streamSimple: dependencies.codex.streamSimple,
      },
      prepareIsolatedStream: dependencies.codex.prepareIsolatedStream,
    };
  }

  // Pi owns the model record, auth resolution, and stream dispatcher for
  // every built-in provider. Never reconstruct one through /compat or read a
  // legacy Aiden key for this path.
  const nativeProvider = dependencies.native.getProvider(providerId);
  if (nativeProvider) {
    const resolvedModel = dependencies.native.getModel(providerId, modelId);
    if (!resolvedModel) {
      throw new Error(
        `Model "${modelId}" is not available through Pi's ${nativeProvider.label} provider. Choose another model and try again.`,
      );
    }
    const model = withoutMessageThreads(
      withOpenCodeSessionAttribution(resolvedModel, conversationId),
    );
    return {
      provider: nativeProvider,
      model,
      models: dependencies.native.models,
      apiKey: undefined,
      headers: undefined,
      // The breakpoints Pi leaves unused, on every request this runtime sends.
      streams: {
        streamSimple: withNativePdfDocumentStreams(
          withPromptCacheBreakpoints(dependencies.native.streamSimple),
        ),
      },
    };
  }

  const provider = await dependencies.getProvider(providerId);
  if (!provider) throw new Error(`Provider "${providerId}" not found.`);
  if (!provider.models.includes(modelId)) {
    throw new Error(
      `Model "${modelId}" is no longer available for ${provider.label}. Choose another model and try again.`,
    );
  }

  const storedApiKey = provider.needsKey ? await dependencies.getApiKey(provider) : null;
  const apiKey = resolveRuntimeApiKey(provider, storedApiKey);
  if (provider.needsKey && !apiKey) {
    throw new Error(
      `No API key set for ${provider.label}. Add one in ${settingsPathLabel("providers")}.`,
    );
  }

  const limits = await dependencies.resolveRuntimeLimits(provider, modelId);
  const model = withoutMessageThreads(
    withOpenCodeSessionAttribution(buildModel(provider, modelId, limits), conversationId),
  );
  const headers = resolveRuntimeHeaders(provider);
  const models = createModels();
  models.setProvider(
    createProvider<Api>({
      id: provider.id,
      name: provider.label,
      baseUrl: model.baseUrl,
      headers,
      models: [model],
      auth: {
        apiKey: {
          name: `${provider.label} runtime key`,
          resolve: async () => ({
            auth: { apiKey, headers },
            source: "Aiden custom provider",
          }),
        },
      },
      api: streamsFor(model.api),
    }),
  );
  return {
    provider,
    model,
    models,
    apiKey,
    headers,
    // Custom endpoints now use the same Pi provider/auth/model composition as
    // built-ins; the compat adapter is only the provider's API implementation.
    streams: {
      streamSimple: withNativePdfDocumentStreams(
        withPromptCacheBreakpoints(models.streamSimple.bind(models)),
      ),
    },
  };
}
