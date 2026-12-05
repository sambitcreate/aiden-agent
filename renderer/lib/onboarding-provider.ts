import type { Provider } from "./types";
import { localComputerNoun, type LocalComputerNoun } from "../shared/computer-noun";

export type LocalRuntime = "lmstudio" | "ollama";

export type OnboardingProviderChoice =
  | "openai-key"
  | "openai-signin"
  | "anthropic"
  | "lmstudio"
  | "ollama"
  | "tailscale"
  | "custom";

export type OnboardingProviderDraft = Omit<Provider, "hasKey" | "legacyIds" | "authMethods">;

export interface OnboardingProviderFields {
  apiKey: string;
  baseUrl: string;
}

export interface OnboardingDiscoveryResult {
  models: string[];
  recommendedModel?: string;
}

const LOCAL_RUNTIMES: Partial<Record<OnboardingProviderChoice, LocalRuntime>> = {
  lmstudio: "lmstudio",
  ollama: "ollama",
};

function providerIntent(provider: Provider): OnboardingProviderDraft {
  const {
    hasKey: _hasKey,
    legacyIds: _legacyIds,
    authMethods: _authMethods,
    ...intentAndCache
  } = provider;
  return intentAndCache;
}

export function localProviderDraft(
  runtime: LocalRuntime,
  providers: readonly Provider[] = [],
): OnboardingProviderDraft {
  const id = `custom:${runtime}`;
  const existing = providers.find((provider) => provider.id === id && provider.isBuiltin !== true);
  if (existing) return providerIntent(existing);
  return {
    id,
    kind: "openai",
    label: runtime === "lmstudio" ? "LM Studio (local)" : "Ollama (local)",
    baseUrl: runtime === "lmstudio" ? "http://127.0.0.1:1234/v1" : "http://127.0.0.1:11434/v1",
    models: [],
    needsKey: false,
    deployment: "local",
  };
}

/**
 * Build the connection onboarding will test and save. Reserved local identities
 * reuse the live provider intent exactly; onboarding may refresh their model
 * cache, but must never reset an edited endpoint, protocol, auth, or label.
 */
export function makeOnboardingProvider(
  choice: OnboardingProviderChoice,
  baseUrl: string,
  currentProviders: readonly Provider[] = [],
): OnboardingProviderDraft | null {
  if (choice === "openai-signin" || choice === "custom") return null;
  if (choice === "openai-key") {
    return {
      id: "custom:onboarding-openai",
      kind: "openai",
      label: "OpenAI",
      baseUrl: baseUrl || "https://api.openai.com/v1",
      models: ["gpt-4.1", "gpt-4.1-mini"],
      defaultModel: "gpt-4.1-mini",
      needsKey: true,
      deployment: "hosted",
    };
  }
  if (choice === "anthropic") {
    return {
      id: "custom:onboarding-anthropic",
      kind: "anthropic",
      label: "Anthropic",
      baseUrl: baseUrl || "https://api.anthropic.com/v1",
      models: ["claude-sonnet-4-5", "claude-haiku-4-5"],
      defaultModel: "claude-sonnet-4-5",
      needsKey: true,
      deployment: "hosted",
    };
  }

  const localRuntime = LOCAL_RUNTIMES[choice];
  if (localRuntime) {
    const trimmedUrl = baseUrl.trim();
    const draft = localProviderDraft(localRuntime, currentProviders);
    return trimmedUrl ? { ...draft, baseUrl: trimmedUrl } : draft;
  }

  return {
    id: "custom:onboarding-tailscale",
    kind: "openai",
    label: "Tailscale model",
    baseUrl,
    models: [],
    needsKey: false,
    deployment: "local",
  };
}

/** Preserve a visible draft only while its own choice stays selected. */
export function fieldsAfterProviderChoiceChange(
  currentChoice: OnboardingProviderChoice | null,
  nextChoice: OnboardingProviderChoice | null,
  fields: OnboardingProviderFields,
): OnboardingProviderFields {
  return currentChoice === nextChoice ? fields : { apiKey: "", baseUrl: "" };
}

/** Keep an existing usable default; otherwise prefer the runtime's transient recommendation. */
export function discoveredDefaultModel(
  provider: OnboardingProviderDraft,
  discovery: OnboardingDiscoveryResult,
): string | undefined {
  if (provider.defaultModel && discovery.models.includes(provider.defaultModel)) {
    return provider.defaultModel;
  }
  if (discovery.recommendedModel && discovery.models.includes(discovery.recommendedModel)) {
    return discovery.recommendedModel;
  }
  return discovery.models[0];
}

export function onboardingModelDescription(platform: string): string {
  const providers =
    platform === "darwin"
      ? "30+ Pi providers, ChatGPT sign-in, Apple models, or custom endpoints"
      : "30+ Pi providers, ChatGPT sign-in, or custom endpoints";
  return `Choose from ${providers}. Enable local llama.cpp classification in a custom provider’s Advanced panel under Model options. Configured classifiers evaluate structured data after you approve sending it; provider charges may apply.`;
}

/** Platform filtering must preserve setup and privacy disclosures for available features. */
export function visibleOnboardingFeatures<
  T extends { id: string; description: string | ((computer: LocalComputerNoun) => string) },
>(
  features: readonly T[],
  capabilities: {
    computerUse: boolean;
    bots: boolean;
    botComputers: boolean;
    platform: string;
    designMode?: boolean;
    designLive?: boolean;
    mcpServer?: boolean;
    childChats?: boolean;
  },
): (T & { description: string })[] {
  return features
    .filter(
      (feature) =>
        (capabilities.computerUse || feature.id !== "computerUse") &&
        // Only AIDEN_DESIGN_MODE=0 turns design mode off.
        (capabilities.designMode !== false || feature.id !== "designMode") &&
        // Apps using Aiden exists only where the desktop can host the MCP server.
        (capabilities.mcpServer === true || feature.id !== "otherApps") &&
        // Chats start other chats only where the desktop can run them (Mac and Linux).
        (capabilities.childChats === true || feature.id !== "chatsRunChats") &&
        (capabilities.bots || feature.id !== "bots") &&
        (capabilities.bots || feature.id !== "botOpenWork") &&
        (capabilities.bots || feature.id !== "botRoutineModels") &&
        (capabilities.bots || feature.id !== "botPeers") &&
        (capabilities.bots || feature.id !== "botWatches") &&
        // A Bot's own macOS VM needs Apple silicon, and a Bot to give it to.
        ((capabilities.botComputers && capabilities.bots) || feature.id !== "botComputers"),
    )
    .map((feature) =>
      feature.id === "models"
        ? { ...feature, description: onboardingModelDescription(capabilities.platform) }
        : feature.id === "commands" && capabilities.platform === "linux"
          ? {
              ...feature,
              description: "Use Ctrl-K or / for app commands, and $ to attach a reusable skill.",
            }
          : feature.id === "designMode" &&
              (capabilities.designLive === false || capabilities.platform === "other")
            ? {
                ...feature,
                description:
                  "Turn a chat into a design canvas with the Design button or /design. Arrange notes, shapes, flows, images, and static files beside your chat, and send comments back to Aiden.",
              }
            : {
                ...feature,
                description:
                  typeof feature.description === "function"
                    ? feature.description(localComputerNoun(capabilities.platform))
                    : feature.description,
              },
    );
}
