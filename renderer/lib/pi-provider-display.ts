import { availableChatModel } from "./provider-chat-readiness";
import type { AppSettings } from "./types";

/**
 * The compact first view of Pi-native connections. Keep this deliberately
 * small: providers Pi adds in the future remain available under More without
 * a renderer release, while the product-selected connections retain a stable
 * order.
 */
export const FEATURED_PI_PROVIDER_IDS = [
  "openai",
  "anthropic",
  "google",
  "xai",
  "concentrate",
  "openrouter",
  "deepseek",
  "vercel-ai-gateway",
  "opencode",
  "opencode-go",
  "zai-coding-cn",
  "kimi-coding",
] as const;

const featuredProviderIds = new Set<string>(FEATURED_PI_PROVIDER_IDS);

const ONBOARDING_PRIMARY_PROVIDER_IDS = new Set(["openai", "openai-codex", "anthropic"]);

export const PROVIDER_ICON_SLUGS = [
  "amazon-bedrock",
  "ant-ling",
  "anthropic",
  "antigravity",
  "apple-foundation-models",
  "azure-openai-responses",
  "cerebras",
  "claude",
  "cloudflare-ai-gateway",
  "cloudflare-workers-ai",
  "concentrate",
  "deepseek",
  "fireworks",
  "github-copilot",
  "google",
  "google-vertex",
  "grok",
  "groq",
  "huggingface",
  "kimi-coding",
  "lmstudio",
  "minimax",
  "minimax-cn",
  "mistral",
  "moonshotai",
  "moonshotai-cn",
  "nvidia",
  "ollama",
  "openai",
  "openai-codex",
  "opencode",
  "opencode-go",
  "openrouter",
  "tailscale",
  "together",
  "vercel-ai-gateway",
  "xai",
  "xiaomi",
  "xiaomi-token-plan-ams",
  "xiaomi-token-plan-cn",
  "xiaomi-token-plan-sgp",
  "zai",
  "zai-coding-cn",
] as const;

export type ProviderIconSlug = (typeof PROVIDER_ICON_SLUGS)[number];

const providerIconSlugs = new Set<string>(PROVIDER_ICON_SLUGS);

const CUSTOM_LM_STUDIO_PROVIDER_ID = /^custom:lmstudio(?:-(?:[2-9]|[1-9]\d+))?$/u;
const CUSTOM_OLLAMA_PROVIDER_ID = /^custom:ollama(?:-(?:[2-9]|[1-9]\d+))?$/u;

const PROVIDER_ICON_ALIASES: Readonly<Record<string, ProviderIconSlug>> = {
  gemini: "google",
  azure: "azure-openai-responses",
  "lm-studio": "lmstudio",
  moonshot: "moonshotai",
};

export function resolveProviderIconSlug(
  providerId: string,
  modelId?: string,
): ProviderIconSlug | undefined {
  const normalizedProviderId = providerId.trim().toLocaleLowerCase();
  const normalizedModelId = modelId?.trim().toLocaleLowerCase() ?? "";

  if (normalizedProviderId === "anthropic" && normalizedModelId.includes("claude")) {
    return "claude";
  }
  if (normalizedProviderId === "xai" && normalizedModelId.includes("grok")) {
    return "grok";
  }
  if (CUSTOM_LM_STUDIO_PROVIDER_ID.test(normalizedProviderId)) return "lmstudio";
  if (CUSTOM_OLLAMA_PROVIDER_ID.test(normalizedProviderId)) return "ollama";

  const alias = PROVIDER_ICON_ALIASES[normalizedProviderId];
  if (alias) return alias;
  return providerIconSlugs.has(normalizedProviderId)
    ? (normalizedProviderId as ProviderIconSlug)
    : undefined;
}

/** Split Pi's changing catalog into a product-curated first view and the rest. */
export function splitPiBuiltinProviders<T extends { id: string }>(
  providers: readonly T[],
): {
  featured: T[];
  more: T[];
} {
  const providersById = new Map(providers.map((provider) => [provider.id, provider]));
  const featured = FEATURED_PI_PROVIDER_IDS.flatMap((id) => {
    const provider = providersById.get(id);
    return provider ? [provider] : [];
  });

  return {
    featured,
    more: providers.filter((provider) => !featuredProviderIds.has(provider.id)),
  };
}

/**
 * Every Pi-native option that is not already represented in onboarding's
 * compact first view. Product-curated providers stay first, while newly added
 * Pi providers remain discoverable without a renderer update.
 */
export function getOnboardingMoreProviders<T extends { id: string; isBuiltin?: boolean }>(
  providers: readonly T[],
): T[] {
  const additionalBuiltins = providers.filter(
    (provider) => provider.isBuiltin === true && !ONBOARDING_PRIMARY_PROVIDER_IDS.has(provider.id),
  );
  const { featured, more } = splitPiBuiltinProviders(additionalBuiltins);
  return [...featured, ...more];
}

type OnboardingBuiltinProvider = {
  id?: string;
  defaultModel?: string;
  needsKey?: boolean;
  hasKey: boolean;
  models: readonly string[];
  authMethods?: ReadonlyArray<{
    type: "api_key" | "oauth";
    canLogin: boolean;
  }>;
};

type ChatReadinessSettings = Pick<AppSettings, "hiddenModelsByProvider" | "geminiUsageScope">;

export function isOnboardingBuiltinProviderReady(
  provider: OnboardingBuiltinProvider,
  settings?: ChatReadinessSettings,
): boolean {
  if (settings && provider.id) {
    return (
      availableChatModel(
        {
          id: provider.id,
          models: [...provider.models],
          defaultModel: provider.defaultModel,
          needsKey: provider.needsKey ?? true,
          hasKey: provider.hasKey,
        },
        settings,
      ) !== undefined
    );
  }
  // Pi projects ambient and stored credentials alike through hasKey, while
  // builtinProviderRecord marks every provider in this catalog as needsKey.
  return provider.models.length > 0 && provider.hasKey;
}

/** Prefer current OpenAI sign-in while retaining an already connected legacy Codex account. */
export function onboardingChatGptSelection(
  openai: (OnboardingBuiltinProvider & { defaultModel?: string }) | undefined,
  codex:
    | { configured: boolean; needsAttention?: boolean; models: readonly { id: string }[] }
    | undefined,
  settings?: ChatReadinessSettings,
): { providerId: string; model: string } | undefined {
  if (openai) {
    const model = settings
      ? availableChatModel(
          {
            id: openai.id ?? "openai",
            models: [...openai.models],
            defaultModel: openai.defaultModel,
            needsKey: openai.needsKey ?? true,
            hasKey: openai.hasKey,
          },
          settings,
        )
      : isOnboardingBuiltinProviderReady(openai)
        ? openai.defaultModel && openai.models.includes(openai.defaultModel)
          ? openai.defaultModel
          : openai.models[0]
        : undefined;
    if (model) {
      return { providerId: "openai", model };
    }
  }
  if (codex?.configured && codex.needsAttention === false && codex.models.length > 0) {
    const model = settings
      ? availableChatModel(
          {
            id: "openai-codex",
            models: codex.models.map((item) => item.id),
            needsKey: true,
            hasKey: true,
          },
          settings,
        )
      : codex.models[0]?.id;
    if (model) {
      return { providerId: "openai-codex", model };
    }
  }
  return undefined;
}

/**
 * First-run setup can use every built-in interactive credential flow. Providers
 * that resolve credentials from the system remain selectable once they are
 * actually ready, without presenting a credential form Aiden cannot fulfill.
 */
export function canConfigureOnboardingBuiltinProvider(
  provider: OnboardingBuiltinProvider,
  settings?: ChatReadinessSettings,
): boolean {
  return (
    isOnboardingBuiltinProviderReady(provider, settings) ||
    provider.authMethods?.some((method) => method.canLogin) === true
  );
}

export function onboardingBuiltinProviderSetupLabel(
  provider: OnboardingBuiltinProvider,
  settings?: ChatReadinessSettings,
): string {
  if (isOnboardingBuiltinProviderReady(provider, settings)) return "Ready to use";
  if (
    provider.id === "google" &&
    provider.hasKey &&
    settings?.geminiUsageScope === "transcription_only"
  ) {
    return "Voice transcription only — review chat access";
  }

  const methods = (provider.authMethods ?? []).filter((method) => method.canLogin);
  const supportsApiKey = methods.some((method) => method.type === "api_key");
  const supportsOAuth = methods.some((method) => method.type === "oauth");
  if (supportsApiKey && supportsOAuth) return "Add an API key or sign in";
  if (supportsApiKey) return "Add your API key";
  if (supportsOAuth) return "Sign in to connect";
  return provider.hasKey
    ? "Configured; refresh in Settings"
    : "Available in Settings after onboarding";
}
