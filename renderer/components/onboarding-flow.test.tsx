import "../main/bots/test-dom.js";

import assert from "node:assert/strict";
import { registerHooks } from "node:module";
import { afterEach, mock, test } from "node:test";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { renderToStaticMarkup } from "react-dom/server";
import {
  emitBotTestNotification,
  installBotTestIpc,
  type BotTestIpcCall,
} from "../main/bots/test-dom.js";
import {
  markOnboardingCheckPending,
  OnboardingGate,
  seedInitialOnboardingNeeded,
  waitForOnboardingActiveCheck,
} from "./onboarding-gate.js";
import { hasOpenLayer } from "../lib/layer-stack.js";
import {
  discoveredDefaultModel,
  fieldsAfterProviderChoiceChange,
  localProviderDraft,
  makeOnboardingProvider,
  visibleOnboardingFeatures,
  type OnboardingProviderChoice,
} from "../lib/onboarding-provider.js";
import { AppCapabilitiesProvider, DISABLED_APP_CAPABILITIES } from "../lib/app-capabilities.js";
import { NewChatActionsProvider } from "../lib/new-chat-actions.js";
import { queryKeys } from "../lib/queries.js";
import { setWindowControlsWidth } from "../lib/window-chrome.js";
import { WorkspaceProvider } from "../lib/workspace-context.js";
import type { AppSettings, Provider, Workspace } from "../lib/types.js";
import type { NativeThemeInfo } from "../preload.js";
import { createDefaultAppearanceConfig } from "../shared/appearance.js";
import { BOT_AVATAR_COLORS } from "../shared/bots.js";
import type { OnboardingSnapshot } from "../shared/onboarding.js";
import { toast } from "./ui.js";
import { FEATURE_ART } from "./onboarding-art/feature-art.js";
import { hostPlatformCapabilities } from "../../main/services/host-platform-capabilities.js";

registerHooks({
  resolve(specifier, context, next) {
    if (specifier.endsWith(".css"))
      return { url: "data:text/javascript,export%20default%20%7B%7D", shortCircuit: true };
    return next(specifier, context);
  },
});

const { OnboardingFlow, OnboardingOpenAiLogin, starterWorkspaceApprovalPatch } =
  await import("./onboarding-flow.js");
const { OnboardingFeatureGallery, onboardingFeatures } =
  await import("./onboarding-feature-gallery.js");

afterEach(() => {
  cleanup();
  localStorage.clear();
  setWindowControlsWidth(0);
  markOnboardingCheckPending();
});

function flush(): Promise<void> {
  return act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 0));
  });
}

function channelCalls(calls: readonly BotTestIpcCall[], channel: string): unknown[][] {
  return calls.filter((call) => call.channel === channel).map((call) => call.args);
}

function makeSnapshot(overrides: Partial<OnboardingSnapshot> = {}): OnboardingSnapshot {
  return {
    version: 2,
    outcome: "incomplete",
    lastSatisfiedStep: "none",
    profileReady: false,
    providerReady: false,
    ...overrides,
  };
}

const DEFAULT_ANALYTICS_STATUS = {
  enabled: true,
  envDisabled: false,
  hasKey: false,
  noticePending: true,
};

const BUILTIN_PROVIDERS: Provider[] = [
  {
    id: "openai",
    kind: "openai",
    label: "OpenAI",
    baseUrl: "https://api.openai.com/v1",
    models: [],
    needsKey: true,
    hasKey: false,
    isBuiltin: true,
    deployment: "hosted",
    authMethods: [
      { type: "oauth", label: "Sign in with OpenAI", canLogin: true },
      { type: "api_key", label: "Use API key", canLogin: true },
    ],
  },
  {
    id: "anthropic",
    kind: "anthropic",
    label: "Anthropic",
    baseUrl: "https://api.anthropic.com/v1",
    models: [],
    needsKey: true,
    hasKey: false,
    isBuiltin: true,
    deployment: "hosted",
    authMethods: [{ type: "api_key", label: "Use API key", canLogin: true }],
  },
  {
    id: "google",
    kind: "openai",
    label: "Google Gemini",
    baseUrl: "https://generativelanguage.googleapis.com",
    models: [],
    needsKey: true,
    hasKey: false,
    isBuiltin: true,
    deployment: "hosted",
    authMethods: [{ type: "api_key", label: "Paste Gemini API key", canLogin: true }],
  },
  {
    id: "openrouter",
    kind: "openai",
    label: "OpenRouter",
    baseUrl: "https://openrouter.ai/api/v1",
    models: [],
    needsKey: true,
    hasKey: false,
    isBuiltin: true,
    deployment: "hosted",
    authMethods: [{ type: "api_key", label: "Paste OpenRouter key", canLogin: true }],
  },
  {
    id: "antigravity",
    kind: "openai",
    label: "Google Antigravity",
    baseUrl: "https://antigravity.local",
    models: [],
    needsKey: true,
    hasKey: false,
    isBuiltin: true,
    deployment: "local",
    authMethods: [{ type: "oauth", label: "Sign in with Google", canLogin: true }],
  },
  {
    id: "deepseek",
    kind: "openai",
    label: "DeepSeek",
    baseUrl: "https://api.deepseek.com",
    models: [],
    needsKey: true,
    hasKey: false,
    isBuiltin: true,
    deployment: "hosted",
    authMethods: [{ type: "api_key", label: "Paste DeepSeek key", canLogin: true }],
  },
];

function renderGate(
  handlers: Record<string, (...args: unknown[]) => unknown> = {},
  options: {
    platform?: "darwin" | "linux";
    bots?: boolean;
    withWorkspaceProvider?: boolean;
    /** Render the root-view gate (main check, then the lazy flow) instead of the flow. */
    gate?: boolean;
    windowChrome?: "mac" | "aiden" | "system";
    onOpenNewChatIn?: (workspaceId: string) => Promise<void>;
    nativeTheme?: {
      getInfo: () => Promise<NativeThemeInfo>;
      setThemeSource: (mode: "system" | "light" | "dark") => Promise<NativeThemeInfo>;
      onChanged: (cb: (info: NativeThemeInfo) => void) => () => void;
    };
  } = {},
) {
  let state = makeSnapshot();
  const baseHandlers: Record<string, (...args: unknown[]) => unknown> = {
    "app:getOnboardingState": () => state,
    "app:setOnboardingProgress": (step, selectedProviderId) => {
      if (step === "profile") {
        state = { ...state, lastSatisfiedStep: "profile", profileReady: true };
      } else if (step === "provider") {
        state = {
          ...state,
          lastSatisfiedStep: "provider",
          profileReady: true,
          providerReady: true,
          selectedProviderId:
            typeof selectedProviderId === "string" ? selectedProviderId : undefined,
        };
      }
      return state;
    },
    "app:setOnboardingOutcome": (outcome, selectedProviderId) => {
      state = {
        ...state,
        outcome: outcome as OnboardingSnapshot["outcome"],
        selectedProviderId:
          typeof selectedProviderId === "string" ? selectedProviderId : state.selectedProviderId,
      };
      return state;
    },
    "profile:get": () => ({ name: "Ada" }),
    "profile:setName": (nextName) => ({ name: String(nextName).trim() }),
    "providers:list": () => BUILTIN_PROVIDERS,
    "codexProvider:status": () => ({
      configured: false,
      needsAttention: false,
      models: [],
    }),
    "analytics:status": () => DEFAULT_ANALYTICS_STATUS,
    "analytics:markNoticeShown": () => ({ ...DEFAULT_ANALYTICS_STATUS, noticePending: false }),
    "settings:get": () => ({
      onboarding: {
        version: state.version,
        outcome: state.outcome,
        lastSatisfiedStep: state.lastSatisfiedStep,
        ...(state.selectedProviderId ? { selectedProviderId: state.selectedProviderId } : {}),
      },
    }),
    "settings:getAppearanceState": () => ({
      appearance: createDefaultAppearanceConfig(),
      pending: false,
    }),
    "settings:previewAppearance": () => undefined,
    "settings:set": () => ({}),
    "workspaces:list": () => [],
    "bots:getAccessNotice": () => ({
      version: "bot-full-access-v1",
      requiresAcknowledgement: true,
    }),
    "bots:acceptFirstBotAccess": () => ({
      requiresAcknowledgement: false,
      acceptedDecision: "continue_full",
    }),
    ...handlers,
  };

  const calls = installBotTestIpc(baseHandlers);
  if (options.windowChrome) {
    (window.aidenAPI as unknown as { window?: { chrome: string } }).window = {
      chrome: options.windowChrome,
    };
  }
  if (options.nativeTheme) {
    (window.aidenAPI as unknown as { nativeTheme: unknown }).nativeTheme = options.nativeTheme;
  }

  const client = new QueryClient({
    defaultOptions: { queries: { retry: false, gcTime: Infinity } },
  });

  let tree: React.ReactElement = options.gate ? <OnboardingGate /> : <OnboardingFlow />;
  if (options.onOpenNewChatIn) {
    const onOpenNewChatIn = options.onOpenNewChatIn;
    tree = (
      <NewChatActionsProvider
        value={{
          openNewChatIn: async (workspaceId) => {
            await onOpenNewChatIn(workspaceId);
            return undefined;
          },
          openFolderForNewChat: async () => undefined,
          cloneRepositoryForNewChat: async () => undefined,
        }}
      >
        {tree}
      </NewChatActionsProvider>
    );
  }
  if (options.withWorkspaceProvider) {
    tree = <WorkspaceProvider>{tree}</WorkspaceProvider>;
  }
  const platform = options.platform ?? "darwin";
  tree = (
    <AppCapabilitiesProvider
      capabilities={{
        ...DISABLED_APP_CAPABILITIES,
        platform,
        bots: options.bots ?? true,
        computerUse: platform === "darwin",
        botComputers: platform === "darwin",
      }}
    >
      {tree}
    </AppCapabilitiesProvider>
  );

  render(<QueryClientProvider client={client}>{tree}</QueryClientProvider>);
  return { calls, client };
}

test("OpenAI onboarding discloses login identity and waits for an available auth method", () => {
  let calls = 0;
  const enabled = renderToStaticMarkup(
    <OnboardingOpenAiLogin
      available
      disabled={false}
      onConnect={() => {
        calls++;
      }}
    />,
  );
  assert.match(enabled, /Sign in with OpenAI/u);
  assert.match(enabled, /random installation/u);
  assert.doesNotMatch(enabled, /disabled=""/u);
  for (const props of [
    { available: false, disabled: false },
    { available: true, disabled: true },
  ]) {
    const markup = renderToStaticMarkup(
      <OnboardingOpenAiLogin
        {...props}
        onConnect={() => {
          calls++;
        }}
      />,
    );
    assert.match(markup, /disabled=""/u);
  }
  assert.equal(calls, 0, "rendering onboarding must never start login");
});

test("local onboarding reuses canonical intent and overrides URL only when edited", () => {
  const existing: Provider = {
    id: "custom:lmstudio",
    kind: "anthropic",
    label: "Studio over Tailnet",
    baseUrl: "https://studio.example.ts.net/custom-api",
    models: ["kept-model"],
    modelMetadata: { "kept-model": { source: "provider", reasoning: true } },
    defaultModel: "kept-model",
    needsKey: true,
    deployment: "hosted",
    isPreset: false,
    isBuiltin: false,
    hasKey: true,
    legacyIds: ["old-studio"],
  };

  const expectedIntent = {
    id: existing.id,
    kind: existing.kind,
    label: existing.label,
    baseUrl: existing.baseUrl,
    models: existing.models,
    modelMetadata: existing.modelMetadata,
    defaultModel: existing.defaultModel,
    needsKey: existing.needsKey,
    deployment: existing.deployment,
    isPreset: existing.isPreset,
    isBuiltin: existing.isBuiltin,
  };
  assert.deepEqual(localProviderDraft("lmstudio", [existing]), expectedIntent);
  assert.deepEqual(makeOnboardingProvider("lmstudio", "", [existing]), expectedIntent);
  assert.equal(
    makeOnboardingProvider("lmstudio", "  http://192.168.1.25:1234/v1  ", [existing])?.baseUrl,
    "http://192.168.1.25:1234/v1",
  );
  assert.equal(localProviderDraft("lmstudio").baseUrl, "http://127.0.0.1:1234/v1");
  assert.equal(localProviderDraft("ollama").baseUrl, "http://127.0.0.1:11434/v1");
  assert.equal(makeOnboardingProvider("lmstudio", "")?.baseUrl, "http://127.0.0.1:1234/v1");
  assert.equal(makeOnboardingProvider("ollama", "")?.baseUrl, "http://127.0.0.1:11434/v1");
  assert.equal(
    makeOnboardingProvider("ollama", "http://127.0.0.1:11435/v1")?.baseUrl,
    "http://127.0.0.1:11435/v1",
  );
});

test("switching provider choices clears API-key and URL drafts before they become hidden", () => {
  const populated = { apiKey: "secret", baseUrl: "https://gateway.example/v1" };
  const choices: OnboardingProviderChoice[] = [
    "openai-key",
    "openai-signin",
    "anthropic",
    "lmstudio",
    "ollama",
    "tailscale",
  ];
  for (const current of choices) {
    for (const next of choices) {
      assert.deepEqual(
        fieldsAfterProviderChoiceChange(current, next, populated),
        current === next ? populated : { apiKey: "", baseUrl: "" },
        `${current} -> ${next}`,
      );
    }
  }
  assert.deepEqual(fieldsAfterProviderChoiceChange("anthropic", null, populated), {
    apiKey: "",
    baseUrl: "",
  });
});

test("local discovery preserves a still-usable default before transient recommendations", () => {
  const provider = localProviderDraft("lmstudio");
  provider.defaultModel = "already-selected";
  assert.equal(
    discoveredDefaultModel(provider, {
      models: ["recommended", "already-selected"],
      recommendedModel: "recommended",
    }),
    "already-selected",
  );
  provider.defaultModel = "gone";
  assert.equal(
    discoveredDefaultModel(provider, {
      models: ["recommended", "fallback"],
      recommendedModel: "recommended",
    }),
    "recommended",
  );
});

test("3-step centered gate advances from Identity & Theme to Connect AI, guards Aiden Live, and blocks Escape dismissal", async () => {
  const { calls } = renderGate({}, { platform: "linux" });
  await flush();
  await flush();

  const dialog = document.querySelector(
    '[data-slot="dialog-content"][data-onboarding-active="true"]',
  );
  assert.ok(dialog);
  assert.equal(dialog.getAttribute("data-live-guard"), "you");
  assert.ok(screen.getByRole("region", { name: "Set up Aiden" }));

  const stepsList = screen.getByRole("list", { name: "Setup steps" });
  const items = within(stepsList).getAllByRole("listitem");
  assert.equal(items.length, 3);
  assert.equal(items[0]?.getAttribute("aria-current"), "step");
  assert.match(items[0]?.textContent ?? "", /Identity & Theme/u);
  assert.match(items[1]?.textContent ?? "", /Connect AI/u);
  assert.match(items[2]?.textContent ?? "", /Project & Safety/u);

  assert.ok(screen.getByRole("heading", { name: "Welcome to Aiden" }));
  assert.ok(screen.getByText("Stored locally on this computer"));

  // Escape must not close onboarding.
  fireEvent.keyDown(dialog, { key: "Escape" });
  assert.ok(screen.getByRole("heading", { name: "Welcome to Aiden" }));

  const continueBtn = screen.getByRole("button", { name: /Continue/u });
  assert.equal(continueBtn.hasAttribute("disabled"), true);

  const nameInput = screen.getByPlaceholderText("Your name");
  fireEvent.change(nameInput, { target: { value: "Ada Lovelace" } });
  assert.equal(continueBtn.hasAttribute("disabled"), false);

  fireEvent.keyDown(nameInput, { key: "Enter" });
  await flush();
  await flush();

  assert.deepEqual(channelCalls(calls, "profile:setName"), [["Ada Lovelace"]]);
  assert.deepEqual(channelCalls(calls, "app:setOnboardingProgress"), [["profile", undefined]]);
  assert.ok(screen.getByRole("heading", { name: "Connect your AI" }));
  assert.equal(
    within(screen.getByRole("list", { name: "Setup steps" }))
      .getAllByRole("listitem")[1]
      ?.getAttribute("aria-current"),
    "step",
  );
});

test("Step 1 live appearance mode and theme presets update the live window and persist settings without network calls", async () => {
  const themeSources: string[] = [];
  let darkSystem = false;
  const { calls } = renderGate(
    {},
    {
      nativeTheme: {
        getInfo: async () => ({
          themeSource:
            (themeSources[themeSources.length - 1] as "system" | "light" | "dark" | undefined) ??
            "system",
          shouldUseDarkColors: darkSystem,
          shouldUseHighContrastColors: false,
        }),
        setThemeSource: async (mode) => {
          themeSources.push(mode);
          darkSystem = mode === "dark";
          return {
            themeSource: mode,
            shouldUseDarkColors: darkSystem,
            shouldUseHighContrastColors: false,
          };
        },
        onChanged: () => () => undefined,
      },
    },
  );
  await flush();
  await flush();

  assert.ok(screen.getByText("Stored locally on this Mac"));

  const modeGroup = screen.getByRole("radiogroup", { name: "Appearance mode" });
  const modeRadios = within(modeGroup).getAllByRole("radio");
  assert.equal(modeRadios.length, 3);

  const darkRadio = within(modeGroup).getByRole("radio", { name: "Dark" });
  fireEvent.click(darkRadio);
  await flush();
  await flush();

  assert.equal(darkRadio.getAttribute("aria-checked"), "true");
  assert.equal(document.documentElement.classList.contains("dark"), true);
  assert.deepEqual(themeSources, ["dark"]);

  const themeGroup = screen.getByRole("radiogroup", { name: "Themes" });
  const presetRadios = within(themeGroup).getAllByRole("radio");
  assert.equal(presetRadios.length, 10);

  const mossTile = within(themeGroup).getByRole("radio", { name: "Moss" });
  fireEvent.click(mossTile);
  await flush();
  await flush();

  assert.equal(mossTile.getAttribute("aria-checked"), "true");
  const savedAppearances = channelCalls(calls, "settings:set").map(
    (args) =>
      (
        args[0] as {
          appearance: { mode: string; light: { preset: string }; dark: { preset: string } };
        }
      ).appearance,
  );
  assert.ok(savedAppearances.some((entry) => entry.mode === "dark"));
  assert.ok(
    savedAppearances.some((entry) => entry.light.preset === "moss" && entry.dark.preset === "moss"),
  );
  assert.equal(channelCalls(calls, "providers:test").length, 0);
  assert.equal(channelCalls(calls, "providers:auth:start").length, 0);
});

test("Step 1 usage-data row acknowledgement survives step transitions until Start using Aiden", async () => {
  const { calls } = renderGate();
  await flush();
  await flush();

  const usageSwitch = screen.getByRole("switch", { name: "Share anonymous usage and crash data" });
  assert.equal(usageSwitch.getAttribute("aria-checked"), "true");
  assert.equal(usageSwitch.getAttribute("data-live-guard"), "you");

  fireEvent.change(screen.getByPlaceholderText("Your name"), { target: { value: "Ada" } });
  fireEvent.click(screen.getByRole("button", { name: /Continue/u }));
  await flush();
  await flush();

  fireEvent.click(screen.getByRole("button", { name: "Skip provider" }));
  await flush();
  await flush();

  assert.ok(screen.getByRole("heading", { name: "Project folder & safety" }));
  fireEvent.click(screen.getByRole("button", { name: /Start using Aiden/u }));
  await flush();
  await flush();

  assert.deepEqual(channelCalls(calls, "analytics:markNoticeShown"), [["ok"]]);
});

test("Step 2 discloses 17-page Settings privacy notes, validates hosted API keys inline, cancels inline auth sessions on switch, and keeps Antigravity manual-only", async () => {
  const cancelledSessions: Array<{ flowId: string; providerId: string }> = [];
  const startedFlows: Array<{ flowId: string; providerId: string; authType?: string }> = [];
  const { calls } = renderGate({
    "app:getOnboardingState": () =>
      makeSnapshot({ lastSatisfiedStep: "profile", profileReady: true }),
    "providers:harness:status": (providerId) => ({
      providerId: String(providerId),
      publisher: "Google",
      runtime: {
        status: "not_installed",
        version: "1.0.0",
        downloadBytes: 10_000_000,
        downloadHost: "dl.google.com",
      },
      signedIn: false,
      busy: false,
    }),
    "providers:auth:start": (request) => {
      startedFlows.push(request as { flowId: string; providerId: string; authType?: string });
      return { started: true };
    },
    "providers:auth:cancel": (request) => {
      cancelledSessions.push(request as { flowId: string; providerId: string });
      return { cancelled: true };
    },
    "providers:validateOnboardingApiKey": (providerId, key) => ({
      provider: {
        id: String(providerId),
        kind: providerId === "anthropic" ? "anthropic" : "openai",
        label: providerId === "anthropic" ? "Anthropic" : "OpenAI",
        baseUrl: "https://api.anthropic.com/v1",
        models: ["claude-sonnet-4-5", "claude-haiku-4-5"],
        defaultModel: "claude-sonnet-4-5",
        needsKey: true,
        hasKey: Boolean(key),
        isBuiltin: true,
        deployment: "hosted",
      },
    }),
  });
  await flush();
  await flush();

  // Step 2 starts unexpanded with Continue disabled until a connection is chosen
  const continueBtn = screen.getByRole("button", { name: /Continue/u });
  assert.equal(continueBtn.hasAttribute("disabled"), true);
  assert.equal(continueBtn.getAttribute("aria-describedby"), "onboarding-next-blocked-reason");
  assert.equal(
    document.getElementById("onboarding-next-blocked-reason")?.textContent,
    "Choose a model connection to continue.",
  );
  assert.equal(document.querySelectorAll('button[aria-pressed="true"]').length, 0);
  assert.equal(screen.queryByRole("button", { name: "Sign in with OpenAI" }), null);

  // Clicking ChatGPT expands OpenAI + Codex sign-in inline; clicking again collapses it
  const chatGptBtn = screen.getByRole("button", { name: /^ChatGPT /u });
  fireEvent.click(chatGptBtn);
  assert.equal(chatGptBtn.getAttribute("aria-pressed"), "true");
  assert.ok(screen.getByRole("button", { name: "Sign in with OpenAI" }));
  assert.equal(
    document.getElementById("onboarding-next-blocked-reason")?.textContent,
    "Sign in with ChatGPT to continue, or choose another connection.",
  );
  fireEvent.click(chatGptBtn);
  assert.equal(chatGptBtn.getAttribute("aria-pressed"), "false");
  assert.equal(screen.queryByRole("button", { name: "Sign in with OpenAI" }), null);

  // Privacy & billing notes disclosure with updated Settings paths & computer noun
  const privacyBtn = screen.getByRole("button", { name: "Privacy & billing notes" });
  assert.equal(privacyBtn.getAttribute("aria-expanded"), "false");
  assert.equal(document.querySelector("[data-onboarding-tts-privacy]"), null);
  fireEvent.click(privacyBtn);
  assert.equal(privacyBtn.getAttribute("aria-expanded"), "true");
  const ttsNote = document.querySelector("[data-onboarding-tts-privacy]");
  assert.ok(ttsNote);
  assert.match(
    ttsNote.textContent ?? "",
    /Configure it later in Settings → Voice & Speech → Text to Speech\./u,
  );
  assert.match(ttsNote.textContent ?? "", /Google charges may apply/u);
  assert.match(ttsNote.textContent ?? "", /this Mac’s setup/u);
  assert.ok(
    screen.getByText(
      /Settings → Models & Providers → Context & Limits offers optional prompt cache warming/u,
    ),
  );

  // Antigravity never auto-installs; sign-in button stays disabled while runtime is not_installed
  assert.equal(channelCalls(calls, "providers:harness:install").length, 0);
  fireEvent.click(screen.getByRole("button", { name: /Google Antigravity/u }));
  await flush();
  await flush();
  assert.equal(channelCalls(calls, "providers:harness:install").length, 0);
  assert.ok(screen.getByRole("button", { name: "Install Google Antigravity" }));
  const googleSignInBtn = screen.getByRole("button", { name: "Sign in with Google" });
  assert.equal(googleSignInBtn.hasAttribute("disabled"), true);

  // Inline Gemini setup uses createProviderAuthSession without modal dialogs or Pi jargon
  fireEvent.click(screen.getByRole("button", { name: /Google Gemini/u }));
  await flush();
  const geminiMethodBtn = screen.getByRole("button", { name: "Paste Gemini API key" });
  assert.equal(document.body.textContent?.includes("Pi owns"), false);
  fireEvent.click(geminiMethodBtn);
  await flush();
  const activeFlow = startedFlows[0];
  assert.ok(activeFlow);
  assert.equal(activeFlow.providerId, "google");
  assert.equal(activeFlow.authType, "api_key");
  act(() => {
    emitBotTestNotification("providers:auth:prompt", {
      flowId: activeFlow.flowId,
      providerId: "google",
      promptId: "p-1",
      type: "secret",
      message: "Enter your Gemini key",
    });
  });
  await flush();
  assert.ok(screen.getByLabelText("Enter your Gemini key"));

  // Switching to Anthropic cancels the active Gemini auth session and clears fields
  fireEvent.click(screen.getByRole("button", { name: /Anthropic API key/u }));
  await flush();
  assert.deepEqual(cancelledSessions, [{ flowId: activeFlow.flowId, providerId: "google" }]);

  assert.equal(continueBtn.hasAttribute("disabled"), true);
  assert.equal(continueBtn.getAttribute("aria-describedby"), "onboarding-next-blocked-reason");

  const keyInput = screen.getByLabelText("API key");
  fireEvent.change(keyInput, { target: { value: "  sk-ant-test-key  " } });
  fireEvent.click(screen.getByRole("button", { name: "Validate key" }));
  await flush();
  await flush();

  assert.deepEqual(channelCalls(calls, "providers:validateOnboardingApiKey"), [
    ["anthropic", "sk-ant-test-key"],
  ]);
  assert.ok(screen.getByText(/Key verified — 2 models available\./u));

  fireEvent.click(screen.getByRole("button", { name: /Continue/u }));
  await flush();
  await flush();
  assert.ok(screen.getByRole("heading", { name: "Project folder & safety" }));
});

test("Step 2 reuses ready saved connections respecting hidden models and repairs transcription_only Gemini via GeminiVoiceSetupDialog", async () => {
  let currentSettings: Partial<AppSettings> = {
    geminiUsageScope: "transcription_only",
    hiddenModelsByProvider: { anthropic: ["claude-sonnet-4-5"] },
  };
  const savedProviders: Provider[] = BUILTIN_PROVIDERS.map((provider) => {
    if (provider.id === "google") {
      return {
        ...provider,
        hasKey: true,
        models: ["gemini-2.5-pro", "gemini-2.5-flash"],
        defaultModel: "gemini-2.5-pro",
      };
    }
    if (provider.id === "anthropic") {
      return {
        ...provider,
        hasKey: true,
        models: ["claude-sonnet-4-5", "claude-haiku-4-5"],
        defaultModel: "claude-sonnet-4-5",
      };
    }
    if (provider.id === "deepseek") {
      return {
        ...provider,
        hasKey: true,
        models: [],
      };
    }
    return provider;
  });

  const { calls } = renderGate({
    "app:getOnboardingState": () =>
      makeSnapshot({ lastSatisfiedStep: "profile", profileReady: true }),
    "providers:list": () => savedProviders,
    "settings:get": () => currentSettings,
    "settings:setGeminiUsageScope": (scope) => {
      currentSettings = {
        ...currentSettings,
        geminiUsageScope: scope as AppSettings["geminiUsageScope"],
      };
      return currentSettings;
    },
  });
  await flush();
  await flush();

  // Anthropic has a non-hidden fallback model, so it offers Use this connection;
  // Google is transcription_only, so it offers Review chat access instead of claiming readiness;
  // DeepSeek has a saved key without chat models, so its chip offers Finish connection.
  const useAnthropic = screen.getByRole("button", { name: "Use this connection: Anthropic" });
  assert.equal(useAnthropic.textContent?.trim(), "Anthropic");
  const finishDeepSeek = screen.getByRole("button", { name: "Finish connection: DeepSeek" });
  assert.equal(finishDeepSeek.textContent?.trim(), "DeepSeek · Finish");
  const reviewGoogle = screen.getByRole("button", { name: "Review chat access: Google Gemini" });
  assert.equal(reviewGoogle.textContent?.trim(), "Google Gemini · Review");
  fireEvent.click(reviewGoogle);
  await flush();

  const geminiDialog = await screen.findByRole("dialog", { name: "Set up Google Gemini access?" });
  fireEvent.click(within(geminiDialog).getByRole("radio", { name: /Models \+ transcription/u }));
  fireEvent.click(within(geminiDialog).getByRole("button", { name: "Save Gemini access" }));
  await flush();
  await flush();

  assert.deepEqual(channelCalls(calls, "settings:setGeminiUsageScope"), [
    ["models_and_transcription"],
  ]);
  assert.ok(channelCalls(calls, "app:setOnboardingProgress").some((args) => args[1] === "google"));
  assert.ok(screen.getByRole("heading", { name: "Project folder & safety" }));
});

test("Step 2 LM Studio keeps blank URL canonical on Continue, supports Check server, and More providers filters by search", async () => {
  let savedDraft: unknown = null;
  const { calls } = renderGate({
    "app:getOnboardingState": () =>
      makeSnapshot({ lastSatisfiedStep: "profile", profileReady: true }),
    "providers:test": () => ({
      models: ["qwen2.5-coder-7b", "llama-3.2-3b"],
      recommendedModel: "qwen2.5-coder-7b",
    }),
    "providers:save": (provider) => {
      savedDraft = provider;
      return { ...(provider as Provider), hasKey: false };
    },
  });
  await flush();
  await flush();

  const moreBtn = screen.getByRole("button", { name: /More providers & custom endpoints/u });
  fireEvent.click(moreBtn);
  const moreContainer = document.getElementById("onboarding-more-providers");
  assert.ok(moreContainer);
  assert.ok(within(moreContainer).getByRole("button", { name: /DeepSeek/u }));
  assert.equal(within(moreContainer).queryByRole("button", { name: /OpenRouter/u }), null);

  const searchInput = within(moreContainer).getByPlaceholderText("Search providers…");
  fireEvent.change(searchInput, { target: { value: "openrouter" } });
  assert.ok(within(moreContainer).getByRole("button", { name: /OpenRouter/u }));

  fireEvent.click(screen.getByRole("button", { name: /LM Studio/u }));
  const urlInput = screen.getByLabelText("Server URL") as HTMLInputElement;
  assert.equal(urlInput.value, "");
  assert.equal(urlInput.placeholder, "http://127.0.0.1:1234/v1");

  fireEvent.click(screen.getByRole("button", { name: "Check server" }));
  await flush();
  await flush();
  assert.ok(screen.getByText(/Server reachable — 2 models found\./u));

  fireEvent.click(screen.getByRole("button", { name: /Continue/u }));
  await flush();
  await flush();

  assert.equal((savedDraft as { id: string; baseUrl: string })?.id, "custom:lmstudio");
  assert.equal(
    (savedDraft as { id: string; baseUrl: string })?.baseUrl,
    "http://127.0.0.1:1234/v1",
  );
  assert.ok(
    channelCalls(calls, "app:setOnboardingProgress").some((args) => args[1] === "custom:lmstudio"),
  );
  assert.ok(screen.getByRole("heading", { name: "Project folder & safety" }));
});

test("Skip provider displays skipped banner on Step 3 and persists deferred outcome only on finish", async () => {
  const { calls } = renderGate({
    "app:getOnboardingState": () =>
      makeSnapshot({ lastSatisfiedStep: "profile", profileReady: true }),
  });
  await flush();
  await flush();

  fireEvent.click(screen.getByRole("button", { name: "Skip provider" }));
  await flush();
  await flush();

  assert.deepEqual(channelCalls(calls, "app:setOnboardingOutcome"), []);
  assert.ok(
    screen.getByText(
      "Provider setup skipped — connect a provider anytime in Settings → Models & Providers → Providers.",
    ),
  );

  fireEvent.click(screen.getByRole("button", { name: /Start using Aiden/u }));
  await flush();
  await flush();

  assert.deepEqual(channelCalls(calls, "app:setOnboardingOutcome"), [["deferred", undefined]]);
});

test("switching provider cards cancels in-flight server checks so stale errors never bleed across providers", async () => {
  const rejectRef: { current: ((reason: Error) => void) | null } = { current: null };
  renderGate({
    "app:getOnboardingState": () =>
      makeSnapshot({ lastSatisfiedStep: "profile", profileReady: true }),
    "providers:test": () =>
      new Promise((_resolve, reject) => {
        rejectRef.current = reject;
      }),
  });
  await flush();
  await flush();

  fireEvent.click(screen.getByRole("button", { name: /^LM Studio /u }));
  fireEvent.click(screen.getByRole("button", { name: "Check server" }));
  await flush();

  fireEvent.click(screen.getByRole("button", { name: /^Ollama /u }));
  await flush();

  rejectRef.current?.(new Error("LM Studio unreachable"));
  await flush();
  await flush();

  assert.equal(screen.queryByText(/LM Studio unreachable/u), null);
});

test("starterWorkspaceApprovalPatch maps Auto, Ask, Never ask, and Chat only to canonical workspace approval patches without legacy permission: full", () => {
  assert.deepEqual(starterWorkspaceApprovalPatch("auto"), {
    approvalMode: "auto",
    permission: "ask",
  });
  assert.deepEqual(starterWorkspaceApprovalPatch("ask"), {
    approvalMode: "ask",
    permission: "ask",
  });
  assert.deepEqual(starterWorkspaceApprovalPatch("never"), {
    approvalMode: "never",
    permission: "ask",
  });
  assert.deepEqual(starterWorkspaceApprovalPatch("chat-only"), {
    approvalMode: null,
    permission: "none",
  });
});

test("Step 3 chooses optional folder, defaults to Auto (Recommended), scopes Never ask to picked workspace with semantic warning, and supports Cmd+Enter", async () => {
  const picked: Workspace = {
    id: "ws-picked",
    name: "aiden-demo",
    folderPath: "/Users/ada/aiden-demo",
    permission: "ask",
    createdAt: 1,
    updatedAt: 1,
  };
  const openedWorkspaceIds: string[] = [];

  const { calls } = renderGate(
    {
      "app:getOnboardingState": () =>
        makeSnapshot({
          lastSatisfiedStep: "provider",
          profileReady: true,
          providerReady: true,
          selectedProviderId: "anthropic",
        }),
      "workspaces:createFromFolder": () => picked,
      "workspaces:update": (id, patch) => ({
        ...picked,
        id: String(id),
        ...(patch as Partial<Workspace>),
      }),
    },
    {
      platform: "darwin",
      withWorkspaceProvider: true,
      onOpenNewChatIn: async (workspaceId) => {
        openedWorkspaceIds.push(workspaceId);
      },
    },
  );
  await flush();
  await flush();

  assert.ok(screen.getByRole("heading", { name: "Project folder & safety" }));
  assert.ok(screen.getByText("No folder selected (general chat)"));

  fireEvent.click(screen.getByRole("button", { name: "Choose folder…" }));
  await flush();
  await flush();

  assert.ok(screen.getByText("aiden-demo"));
  assert.ok(screen.getByText("/Users/ada/aiden-demo"));

  fireEvent.click(screen.getByRole("button", { name: "Clear" }));
  assert.ok(screen.getByText("No folder selected (general chat)"));
  fireEvent.click(screen.getByRole("button", { name: "Choose folder…" }));
  await flush();

  const approvalsGroup = screen.getByRole("radiogroup", { name: "Starter workspace approvals" });
  const radios = within(approvalsGroup).getAllByRole("radio");
  assert.equal(radios.length, 4);
  const autoRadio = within(approvalsGroup).getByRole("radio", { name: /^Auto Recommended/u });
  const askRadio = within(approvalsGroup).getByRole("radio", { name: /^Ask Asks before/u });
  const neverRadio = within(approvalsGroup).getByRole("radio", {
    name: /^Never ask Runs commands on your Mac, changes files, uses Computer Use and goes ahead with purchases without asking\. Passwords and codes still come to you/u,
  });
  const chatOnlyRadio = within(approvalsGroup).getByRole("radio", { name: /^Chat only/u });
  assert.equal(autoRadio.getAttribute("aria-checked"), "true");
  assert.ok(askRadio);
  assert.ok(chatOnlyRadio);
  assert.equal(screen.queryByRole("note"), null);

  fireEvent.click(neverRadio);
  assert.equal(neverRadio.getAttribute("aria-checked"), "true");
  assert.ok(
    screen.getByText(
      /In this starter workspace Aiden won’t ask first, even before a purchase or the first use of your Mac\. Your other workspaces and your Bots follow Settings → Approvals & Automation → Approvals\./u,
    ),
  );

  fireEvent.keyDown(window, { key: "Enter", metaKey: true });
  await flush();
  await flush();

  assert.deepEqual(channelCalls(calls, "workspaces:update"), [
    ["ws-picked", { approvalMode: "never", permission: "ask" }],
  ]);
  assert.equal(channelCalls(calls, "settings:set").length, 0);
  assert.deepEqual(openedWorkspaceIds, ["ws-picked"]);
  assert.deepEqual(channelCalls(calls, "app:setOnboardingOutcome"), [["completed", "anthropic"]]);
  assert.equal(screen.queryByRole("region", { name: "Set up Aiden" }), null);
});

// A fake of this Mac's notice store with its keepReviewFirst contract: Full
// access is accepted unless the person already chose to review access first.
function noticeStore(initial: "none" | "continue_full" | "customize_first") {
  let decision = initial;
  const status = () =>
    decision === "none"
      ? { version: "bot-full-access-v1", requiresAcknowledgement: true }
      : {
          version: "bot-full-access-v1",
          requiresAcknowledgement: false,
          acceptedAt: "2026-12-01T00:00:00.000Z",
          acceptedDecision: decision,
        };
  return {
    decision: () => decision,
    /** Another device or window settles the choice after Step 3 read it. */
    set: (next: typeof decision) => {
      decision = next;
    },
    handlers: {
      "bots:getAccessNotice": status,
      "bots:acceptFirstBotAccess": () => {
        if (decision !== "customize_first") decision = "continue_full";
        return status();
      },
    } satisfies Record<string, (...args: unknown[]) => unknown>,
  };
}

const RESUMED_AT_STEP_3 = {
  "app:getOnboardingState": () =>
    makeSnapshot({
      lastSatisfiedStep: "provider",
      profileReady: true,
      providerReady: true,
      selectedProviderId: "anthropic",
    }),
};

// Settings → About → Show onboarding reopens setup without clearing the notice.
test("reopened setup keeps an earlier review-first Bot choice: Step 3 says so and finishing accepts nothing", async () => {
  const store = noticeStore("customize_first");
  const { calls } = renderGate({ ...RESUMED_AT_STEP_3, ...store.handlers });
  await flush();
  await flush();

  assert.ok(
    screen.getByText(
      "You chose earlier to review a Bot’s access first, and Start using Aiden keeps that choice. You can give a Bot more access any time in its Settings tab.",
    ),
  );
  assert.equal(screen.queryByText(/Bots you make start with Full access/u), null);
  assert.equal(channelCalls(calls, "bots:getAccessNotice").length, 1);

  fireEvent.click(screen.getByRole("button", { name: /Start using Aiden/u }));
  await flush();
  await flush();

  assert.equal(screen.queryByRole("region", { name: "Set up Aiden" }), null);
  assert.deepEqual(channelCalls(calls, "bots:acceptFirstBotAccess"), []);
  assert.equal(store.decision(), "customize_first");
});

test("a review-first choice made after Step 3 read the notice is kept and said, not reported as Full access", async () => {
  const store = noticeStore("none");
  const info = mock.method(toast, "info", () => "toast-id");
  try {
    const { calls } = renderGate({ ...RESUMED_AT_STEP_3, ...store.handlers });
    await flush();
    await flush();
    assert.ok(screen.getByText(/Bots you make start with Full access/u));

    store.set("customize_first");
    fireEvent.click(screen.getByRole("button", { name: /Start using Aiden/u }));
    await flush();
    await flush();

    assert.equal(channelCalls(calls, "bots:acceptFirstBotAccess").length, 1);
    assert.equal(store.decision(), "customize_first");
    assert.deepEqual(
      info.mock.calls.map((call) => call.arguments[0]),
      [
        "You chose earlier to review a Bot’s access first, and Start using Aiden keeps that choice. You can give a Bot more access any time in its Settings tab.",
      ],
    );
  } finally {
    info.mock.restore();
  }
});

test("Step 3 names no Bot access until the notice is read, and finishing before then accepts nothing", async () => {
  const { calls } = renderGate({
    ...RESUMED_AT_STEP_3,
    "bots:getAccessNotice": () => new Promise(() => undefined),
  });
  await flush();
  await flush();

  assert.ok(screen.getByRole("button", { name: /Start using Aiden/u }));
  assert.equal(screen.queryByText(/Bots you make start with Full access/u), null);
  assert.equal(screen.queryByText(/review a Bot’s access first/u), null);

  fireEvent.click(screen.getByRole("button", { name: /Start using Aiden/u }));
  await flush();
  await flush();
  assert.equal(screen.queryByRole("region", { name: "Set up Aiden" }), null);
  assert.deepEqual(channelCalls(calls, "bots:acceptFirstBotAccess"), []);
});

test("a failed Bot notice read fails closed: no Full access claim, a neutral line, and finishing accepts nothing", async () => {
  const store = noticeStore("customize_first");
  const { calls } = renderGate({
    ...RESUMED_AT_STEP_3,
    ...store.handlers,
    "bots:getAccessNotice": () => {
      throw new Error("store unavailable");
    },
  });
  await flush();
  await flush();

  assert.equal(channelCalls(calls, "bots:getAccessNotice").length, 1);
  assert.equal(screen.queryByText(/Full access/u), null);
  assert.equal(screen.queryByText(/review a Bot’s access first/u), null);
  assert.ok(screen.getByText("You can choose what a Bot may reach any time in its Settings tab."));

  fireEvent.click(screen.getByRole("button", { name: /Start using Aiden/u }));
  await flush();
  await flush();
  assert.equal(screen.queryByRole("region", { name: "Set up Aiden" }), null);
  assert.deepEqual(channelCalls(calls, "bots:acceptFirstBotAccess"), []);
  assert.equal(store.decision(), "customize_first");
});

// Step 3 shown again in the same session: React Query keeps the first visit's
// answer through the refetch and after a failed one, and neither may stand in.
async function revisitStep3(): Promise<void> {
  fireEvent.click(screen.getByRole("button", { name: /Back/u }));
  await flush();
  await flush();
  fireEvent.click(screen.getByRole("button", { name: "Skip provider" }));
  await flush();
  await flush();
}

test("a failed notice reread on a second visit to Step 3 fails closed instead of reusing the earlier Full access answer", async () => {
  let reads = 0;
  const { calls } = renderGate({
    ...RESUMED_AT_STEP_3,
    "bots:getAccessNotice": () => {
      reads += 1;
      if (reads === 1) return { version: "bot-full-access-v1", requiresAcknowledgement: true };
      throw new Error("store unavailable");
    },
  });
  await flush();
  await flush();
  assert.ok(screen.getByText(/Bots you make start with Full access/u));

  await revisitStep3();

  assert.equal(reads, 2);
  assert.equal(screen.queryByText(/Full access/u), null);
  assert.ok(screen.getByText("You can choose what a Bot may reach any time in its Settings tab."));

  fireEvent.click(screen.getByRole("button", { name: /Start using Aiden/u }));
  await flush();
  await flush();
  assert.equal(screen.queryByRole("region", { name: "Set up Aiden" }), null);
  assert.deepEqual(channelCalls(calls, "bots:acceptFirstBotAccess"), []);
});

test("while a second visit's notice reread is pending, Step 3 names no Bot access and finishing accepts nothing", async () => {
  let reads = 0;
  const { calls } = renderGate({
    ...RESUMED_AT_STEP_3,
    "bots:getAccessNotice": () => {
      reads += 1;
      if (reads === 1) return { version: "bot-full-access-v1", requiresAcknowledgement: true };
      return new Promise(() => undefined);
    },
  });
  await flush();
  await flush();
  assert.ok(screen.getByText(/Bots you make start with Full access/u));

  await revisitStep3();

  assert.equal(reads, 2);
  assert.equal(screen.queryByText(/Full access/u), null);
  assert.equal(screen.queryByText(/review a Bot’s access first/u), null);
  assert.equal(screen.queryByText(/You can choose what a Bot may reach/u), null);

  fireEvent.click(screen.getByRole("button", { name: /Start using Aiden/u }));
  await flush();
  await flush();
  assert.equal(screen.queryByRole("region", { name: "Set up Aiden" }), null);
  assert.deepEqual(channelCalls(calls, "bots:acceptFirstBotAccess"), []);
});

// Every launch and reload: the gate checks main behind the blocking shell, as
// the first-chunk flow did, and a finished setup never puts that shell back
// while the lazy flow loads and rechecks. A shell held up there kept the
// workbench modal, dropping shortcut keys pressed right after a reload.
test("the gate opens the workbench as soon as main says setup is finished, without waiting for the flow", async () => {
  let reads = 0;
  renderGate(
    {
      "app:getOnboardingState": () => {
        reads += 1;
        // The flow's own recheck never answers: nothing may wait on it.
        if (reads > 1) return new Promise(() => undefined);
        return makeSnapshot({
          outcome: "completed",
          lastSatisfiedStep: "provider",
          profileReady: true,
          providerReady: true,
          selectedProviderId: "anthropic",
        });
      },
    },
    { gate: true },
  );
  assert.ok(
    document.querySelector("[data-onboarding-active='true'][data-onboarding-checking='true']"),
  );
  assert.equal(hasOpenLayer(), true);

  await flush();
  await flush();
  await flush();

  assert.equal(reads, 1, "the flow never mounted for a finished setup");
  assert.equal(document.querySelector("[data-onboarding-active='true']"), null);
  assert.equal(hasOpenLayer(), false);
});

test("a navigation that waits on the gate's shell goes ahead once main says setup is finished, even if the flow's recheck never answers", async () => {
  // A fresh window: nothing has checked onboarding yet.
  markOnboardingCheckPending();
  let reads = 0;
  renderGate(
    {
      "app:getOnboardingState": () => {
        reads += 1;
        if (reads > 1) return new Promise(() => undefined);
        return makeSnapshot({
          outcome: "completed",
          lastSatisfiedStep: "provider",
          profileReady: true,
          providerReady: true,
          selectedProviderId: "anthropic",
        });
      },
    },
    { gate: true },
  );
  // As root-view's app:navigate does while the checking shell is up. The
  // timeout's fallback would answer with the stale default (blocked).
  assert.ok(document.querySelector("[data-onboarding-checking='true']"));
  const waited = waitForOnboardingActiveCheck(2000);

  await flush();
  await flush();
  await flush();

  assert.equal(await waited, false);
  assert.equal(reads, 1, "the flow never mounted for a finished setup");
  // The pending recheck didn't put the check back: a later navigation isn't held either.
  assert.equal(await waitForOnboardingActiveCheck(50), false);
});

// The gate's finished read is enough: a pending usage notice must not wait on
// a mounted flow chunk, and nothing is sent before an answer.
for (const [label, reread] of [
  ["never answers", () => new Promise(() => undefined)],
  ["fails", () => Promise.reject(new Error("main is busy"))],
] as const) {
  test(`after the gate reads a finished setup the pending usage notice shows even when a flow recheck ${label}, and nothing is sent before an answer`, async () => {
    let reads = 0;
    const { calls } = renderGate(
      {
        "app:getOnboardingState": () => {
          reads += 1;
          if (reads > 1) return reread();
          return makeSnapshot({
            outcome: "completed",
            lastSatisfiedStep: "provider",
            profileReady: true,
            providerReady: true,
            selectedProviderId: "anthropic",
          });
        },
        "analytics:status": () => ({ ...DEFAULT_ANALYTICS_STATUS, noticePending: true }),
      },
      { gate: true },
    );
    await flush();
    await flush();
    await flush();

    assert.equal(reads, 1, "the flow never mounted for a finished setup");
    assert.equal(document.querySelector("[data-onboarding-active='true']"), null);
    const notice = screen.getByRole("region", { name: "Aiden now shares anonymous usage data" });
    assert.deepEqual(channelCalls(calls, "analytics:markNoticeShown"), []);
    assert.deepEqual(channelCalls(calls, "analytics:setEnabled"), []);

    fireEvent.click(within(notice).getByRole("button", { name: "OK" }));
    await flush();

    assert.deepEqual(channelCalls(calls, "analytics:markNoticeShown"), [["ok"]]);
    assert.equal(
      screen.queryByRole("region", { name: "Aiden now shares anonymous usage data" }),
      null,
    );
  });
}

test("the gate keeps setup blocking when main says it is unfinished, then shows the flow", async () => {
  renderGate(
    {
      "app:getOnboardingState": () =>
        makeSnapshot({ lastSatisfiedStep: "profile", profileReady: true }),
    },
    { gate: true },
  );
  assert.ok(document.querySelector("[data-onboarding-active='true']"));
  await flush();
  await flush();
  await flush();
  assert.ok(document.querySelector("[data-onboarding-active='true']"));
  assert.ok(screen.getByRole("heading", { name: "Connect your AI" }));
});

test("seeded returning-user bootstrap skips onboarding IPC and mounts the flow only on reopen", async () => {
  seedInitialOnboardingNeeded(false);
  const { calls } = renderGate(
    {
      "analytics:status": () => ({ ...DEFAULT_ANALYTICS_STATUS, noticePending: true }),
      "app:setOnboardingOutcome": () =>
        makeSnapshot({
          outcome: "incomplete",
          lastSatisfiedStep: "profile",
          profileReady: true,
        }),
    },
    { gate: true },
  );

  // Immediately settled with zero checking shell and zero app:getOnboardingState read.
  assert.equal(document.querySelector("[data-onboarding-active='true']"), null);
  assert.equal(document.querySelector("[data-onboarding-checking='true']"), null);
  assert.equal(hasOpenLayer(), false);
  assert.equal(await waitForOnboardingActiveCheck(50), false);
  await flush();
  assert.deepEqual(channelCalls(calls, "app:getOnboardingState"), []);
  assert.deepEqual(channelCalls(calls, "providers:codex:status"), []);
  assert.ok(screen.getByRole("region", { name: "Aiden now shares anonymous usage data" }));

  // Triggering aiden:show-onboarding mounts the flow on demand with reopen=true.
  await act(async () => {
    window.dispatchEvent(new Event("aiden:show-onboarding"));
  });
  await flush();
  await flush();
  assert.deepEqual(channelCalls(calls, "app:setOnboardingOutcome"), [["incomplete", undefined]]);
  assert.ok(document.querySelector("[data-onboarding-active='true']"));
});

// Every Bot turn, a paired phone's included, is admitted under this Mac's Full
// access notice, and a phone can't accept it: a Bot made from a phone's
// Templates right after setup could not act unless finishing setup accepted it.
test("Start using Aiden names and accepts Bot Full access for this Mac", async () => {
  const store = noticeStore("none");
  const { calls } = renderGate({ ...RESUMED_AT_STEP_3, ...store.handlers });
  await flush();
  await flush();

  assert.ok(
    screen.getByText(
      /Bots you make start with Full access: they can use your files, apps and the web as you can\. Start using Aiden accepts this/u,
    ),
  );
  assert.deepEqual(channelCalls(calls, "bots:acceptFirstBotAccess"), []);

  fireEvent.click(screen.getByRole("button", { name: /Start using Aiden/u }));
  await flush();
  await flush();

  assert.deepEqual(channelCalls(calls, "bots:acceptFirstBotAccess"), [
    [{ version: "bot-full-access-v1", decision: "continue_full", confirmedForeground: true }],
  ]);
  assert.equal(store.decision(), "continue_full");
  assert.equal(screen.queryByRole("region", { name: "Set up Aiden" }), null);
});

test("finishing setup still closes when Bot access can't be saved, and a host without Bots accepts nothing", async () => {
  const failing = renderGate({
    "app:getOnboardingState": () =>
      makeSnapshot({
        lastSatisfiedStep: "provider",
        profileReady: true,
        providerReady: true,
        selectedProviderId: "anthropic",
      }),
    "bots:acceptFirstBotAccess": () => {
      throw new Error("store unavailable");
    },
  });
  await flush();
  await flush();
  fireEvent.click(screen.getByRole("button", { name: /Start using Aiden/u }));
  await flush();
  await flush();
  assert.equal(channelCalls(failing.calls, "bots:acceptFirstBotAccess").length, 1);
  assert.deepEqual(channelCalls(failing.calls, "app:setOnboardingOutcome"), [
    ["completed", "anthropic"],
  ]);
  assert.equal(screen.queryByRole("region", { name: "Set up Aiden" }), null);
  cleanup();

  const noBots = renderGate(
    {
      "app:getOnboardingState": () =>
        makeSnapshot({
          lastSatisfiedStep: "provider",
          profileReady: true,
          providerReady: true,
          selectedProviderId: "anthropic",
        }),
    },
    { bots: false },
  );
  await flush();
  await flush();
  assert.equal(screen.queryByText(/Bots you make start with Full access/u), null);
  fireEvent.click(screen.getByRole("button", { name: /Start using Aiden/u }));
  await flush();
  await flush();
  assert.equal(screen.queryByRole("region", { name: "Set up Aiden" }), null);
  assert.deepEqual(channelCalls(noBots.calls, "bots:acceptFirstBotAccess"), []);
});

test("Step 3 updates active workspace to Chat only when chosen, uses Linux computer noun, and keeps untouched legacy Full workspaces intact", async () => {
  const starterWs: Workspace = {
    id: "ws-starter",
    name: "Starter",
    permission: "ask",
    createdAt: 1,
    updatedAt: 1,
  };
  setWindowControlsWidth(96);

  const { calls, client } = renderGate(
    {
      "app:getOnboardingState": () =>
        makeSnapshot({
          lastSatisfiedStep: "provider",
          profileReady: true,
          providerReady: true,
          selectedProviderId: "openai",
        }),
      "workspaces:list": () => [starterWs],
      "workspaces:update": (id, patch) => ({
        ...starterWs,
        id: String(id),
        ...(patch as Partial<Workspace>),
      }),
    },
    { platform: "linux", withWorkspaceProvider: true, windowChrome: "aiden" },
  );
  client.setQueryData<AppSettings>(queryKeys.settings, {
    onboarding: { version: 2, outcome: "incomplete", lastSatisfiedStep: "provider" },
  });
  await flush();
  await flush();

  const header = screen.getByRole("region", { name: "Set up Aiden" }).querySelector("header");
  assert.equal(header?.style.paddingRight, "108px");

  const approvalsGroup = screen.getByRole("radiogroup", { name: "Starter workspace approvals" });
  assert.ok(
    within(approvalsGroup).getByRole("radio", {
      name: /^Never ask Runs commands on your computer/u,
    }),
  );
  fireEvent.click(within(approvalsGroup).getByRole("radio", { name: /^Chat only/u }));
  fireEvent.click(screen.getByRole("button", { name: /Start using Aiden/u }));
  await flush();
  await flush();

  assert.deepEqual(channelCalls(calls, "workspaces:update"), [
    ["ws-starter", { approvalMode: null, permission: "none" }],
  ]);
  assert.deepEqual(channelCalls(calls, "app:setOnboardingOutcome"), [["completed", "openai"]]);
  assert.equal(
    client.getQueryData<AppSettings>(queryKeys.settings)?.onboarding?.outcome,
    "completed",
  );
  cleanup();

  // An already-seeded Full workspace stays untouched if the user finishes Step 3 without changing radios.
  const seededFullWs: Workspace = {
    id: "ws-seeded-full",
    name: "Seeded Full",
    permission: "full",
    createdAt: 1,
    updatedAt: 1,
  };
  const seededRun = renderGate(
    {
      "app:getOnboardingState": () =>
        makeSnapshot({
          lastSatisfiedStep: "provider",
          profileReady: true,
          providerReady: true,
          selectedProviderId: "openai",
        }),
      "workspaces:list": () => [seededFullWs],
    },
    { withWorkspaceProvider: true },
  );
  await flush();
  await flush();
  fireEvent.click(screen.getByRole("button", { name: /Start using Aiden/u }));
  await flush();
  await flush();
  assert.equal(channelCalls(seededRun.calls, "workspaces:update").length, 0);
});

/** Rendered markup as the reader sees its text. */
function markupText(markup: string): string {
  return markup
    .replace(/<[^>]+>/gu, " ")
    .replace(/&amp;/gu, "&")
    .replace(/&quot;/gu, '"')
    .replace(/&#x27;/gu, "'")
    .replace(/\s+/gu, " ");
}
const galleryMarkup = renderToStaticMarkup(
  <OnboardingFeatureGallery features={onboardingFeatures} platform="darwin" />,
);
const featurePresentation = markupText(galleryMarkup);
const galleryTiles = galleryMarkup.match(/<article\b[\s\S]*?<\/article>/gu) ?? [];
function tileMarkup(id: string): string {
  const tile = galleryTiles.find((markup) => markup.includes(`data-onboarding-feature="${id}"`));
  assert.ok(tile, `missing tour tile ${id}`);
  return tile;
}

test("the capability bento gallery renders grouped shipped capabilities with always-visible descriptions", () => {
  assert.match(featurePresentation, /Queue follow-ups, edit them, or steer the next response/u);
  assert.match(
    galleryMarkup,
    new RegExp(`data-onboarding-feature-count="${onboardingFeatures.length}"`, "u"),
  );
  for (const hero of onboardingFeatures.filter((feature) => feature.size === "hero")) {
    assert.match(tileMarkup(hero.id), /^<article [^>]*class="[^"]*col-span-4 row-span-2/u, hero.id);
  }
  assert.equal(
    (galleryMarkup.match(/data-onboarding-feature-description=/gu) ?? []).length,
    onboardingFeatures.length,
  );
  assert.doesNotMatch(galleryMarkup, /opacity-0[^\n"]*data-onboarding-feature-description/u);
  assert.doesNotMatch(galleryMarkup, /data-onboarding-feature="formFill"/u);
  assert.doesNotMatch(featurePresentation, /form fill/iu);
  assert.match(
    featurePresentation,
    /Use Command-K or \/ for app commands, and \$ to attach a reusable skill\./u,
  );
  assert.match(
    featurePresentation,
    /Use your local skill folders and enabled installed Claude Code plugin skills\. Skills can allow automatic use, explicit attachment with \$, or both\. Turn all skills off anytime in Settings → Skills & Connectors → Skills\./u,
  );
  assert.match(
    featurePresentation,
    /Start a chat in any folder, clone a repository, use a scratch space, or just chat with no workspace while Aiden keeps a private folder for files and Git\. Chats stay grouped with isolated worktrees in one workspace outline\./u,
  );
  assert.match(
    featurePresentation,
    /Search the live web when needed—on by default with anonymous Exa, with a reviewed provider zoo in Settings\./u,
  );
  assert.doesNotMatch(featurePresentation, /choose to connect it/u);
  for (const group of [
    "Build in your workspace",
    "Choose and extend",
    "Automate and stay in control",
  ]) {
    assert.match(featurePresentation, new RegExp(group, "u"));
  }
  for (const title of [
    "Workspace Agent",
    "Computer Use",
    "Helpers",
    "Design Mode",
    "Files & Text Editor",
    "Review & Diffs",
    "Integrated Terminal",
    "Git Workflows",
    "Workspaces & Worktrees",
    "Model Freedom",
    "Agent Slider",
    "Attachments & Vision",
    "Web Search",
    "Reusable Skills",
    "Connectors",
    "Aiden Live",
    "Meet your Bots",
    "Bot computers",
    "Connected-app watches",
    "Open work",
    "Models for each routine",
    "Bot messaging",
    "Scheduled Automations",
    "Keep Going Until Done",
    "Voice & Dictation",
    "Command Palette",
    "Private Usage Profile",
    "Permissioned by Default",
    "Themes & Accessibility",
    "Aiden On The Go",
  ]) {
    assert.match(featurePresentation, new RegExp(title, "u"));
  }
  assert.match(featurePresentation, /reopen it with sanitized local history/u);
  assert.match(featurePresentation, /explicitly choose an image-understanding companion/u);
  assert.match(featurePresentation, /workspace agent show raster images inline/u);
  assert.match(featurePresentation, /Your first Bot asks what you need and sets itself up\./u);
  assert.match(
    featurePresentation,
    /Set it up in Settings → Devices & Bots → Bot computers; nothing downloads until you choose Set up\./u,
  );
  assert.match(
    featurePresentation,
    /Choose Auto, Ask, or Never ask, per workspace if you like; keys stay encrypted\./u,
  );
  assert.match(
    featurePresentation,
    /Ask Aiden in any chat to schedule recurring work, review its unattended access/u,
  );
  assert.match(featurePresentation, /Live catalog checks happen only when you choose/u);
  assert.match(featurePresentation, /ordinary browsing stays offline/u);
  assert.match(featurePresentation, /On-device models keep audio on this Mac/u);
  assert.match(featurePresentation, /explicitly connect cloud transcription/u);
  assert.match(featurePresentation, /Browser & Annotations/u);
  assert.match(featurePresentation, /Browser profiles keep their own local sign-ins/u);
  assert.match(featurePresentation, /Incognito is temporary/u);
  assert.doesNotMatch(featurePresentation, /Designer Mode|Image Generation|Proactive nudges/u);
});

test("every tour tile draws its own themed illustration without raster assets", () => {
  const ids = onboardingFeatures.map((feature) => feature.id);
  assert.equal(new Set(ids).size, ids.length);
  assert.deepEqual(
    new Set(Object.keys(FEATURE_ART)),
    new Set(ids),
    "every tile has art and no art is orphaned",
  );
  assert.equal(galleryTiles.length, onboardingFeatures.length);
  for (const feature of onboardingFeatures) {
    const tile = tileMarkup(feature.id);
    assert.match(
      tile,
      new RegExp(`<div aria-hidden="true" class="oa-art" data-onboarding-art="${feature.id}"`, "u"),
    );
    assert.doesNotMatch(
      tile,
      /<img\b|<picture\b|url\([^)]*\.(?:png|jpe?g|webp|gif|avif)\b|data:image\/(?!svg)/iu,
      `${feature.id} must not load raster art`,
    );
  }
  for (const [name, host] of [
    ["Apple silicon Mac", hostPlatformCapabilities("darwin", "arm64")],
    ["Intel Mac", hostPlatformCapabilities("darwin", "x64")],
    ["Linux", hostPlatformCapabilities("linux", "x64")],
  ] as const) {
    const shown = visibleOnboardingFeatures(onboardingFeatures, host);
    const markup = renderToStaticMarkup(
      <OnboardingFeatureGallery features={shown} platform="darwin" />,
    );
    const tiles = markup.match(/<article\b[\s\S]*?<\/article>/gu) ?? [];
    assert.equal(tiles.length, shown.length, name);
    for (const group of ["create", "extend", "control"] as const) {
      let previousTint: string | undefined;
      for (const feature of shown.filter((item) => item.group === group)) {
        const tile = tiles.find((item) => item.includes(`data-onboarding-feature="${feature.id}"`));
        const tint = tile ? /--oa-tint:var\(--bot-avatar-([a-z]+)\)/u.exec(tile)?.[1] : undefined;
        assert.ok(
          tint && (BOT_AVATAR_COLORS as readonly string[]).includes(tint),
          `${name}: ${feature.id} tint ${tint}`,
        );
        assert.notEqual(tint, previousTint, `${name}: ${feature.id} repeats its neighbour's tint`);
        previousTint = tint;
      }
    }
  }
});

test("the command palette tile draws the shortcuts of the platform it runs on", () => {
  const paletteText = (platform: "darwin" | "linux") =>
    markupText(
      renderToStaticMarkup(
        <OnboardingFeatureGallery
          features={onboardingFeatures.filter(({ id }) => id === "commands")}
          platform={platform}
        />,
      ),
    );
  const mac = paletteText("darwin");
  for (const label of ["⌘K", "⌘N", "⌘⇧F", "⌘J", "⌘,"])
    assert.ok(mac.includes(label), `macOS ${label}`);
  const linux = paletteText("linux");
  for (const label of ["Ctrl+K", "Ctrl+N", "Ctrl+Shift+F", "Ctrl+J", "Ctrl+,"]) {
    assert.ok(linux.includes(label), `Linux ${label}`);
  }
  assert.doesNotMatch(linux, /[⌘⇧⌥]/u);
});

test("platform feature filtering preserves classifier consent and unavailable-feature boundaries", () => {
  const features = [
    { id: "models", description: "Platform model choices" },
    { id: "commands", description: "Use Command-K to open commands." },
    { id: "computerUse", description: "Control the desktop." },
    { id: "designMode", description: "Open a design canvas." },
    { id: "bots", description: "Configure a Bot." },
    { id: "botComputers", description: "Give a Bot a computer." },
    { id: "botWatches", description: "Watch a supported connector." },
    { id: "botOpenWork", description: "Track accepted Bot tasks." },
    { id: "botRoutineModels", description: "Choose a routine model." },
    { id: "botPeers", description: "Approve named Bot pairs." },
  ];
  const linux = visibleOnboardingFeatures(features, {
    platform: "linux",
    computerUse: false,
    bots: false,
    botComputers: false,
    designMode: false,
  });
  assert.deepEqual(
    linux.map(({ id }) => id),
    ["models", "commands"],
  );
  assert.match(linux[0]!.description, /classifiers.*approve sending it; provider charges/u);
  assert.match(
    linux[0]!.description,
    /Enable local llama.cpp classification.*Advanced panel under Model options/u,
  );
  assert.doesNotMatch(linux[0]!.description, /Apple/u);
  assert.match(linux[1]!.description, /Ctrl-K/u);
  assert.equal(features[1]!.description, "Use Command-K to open commands.");
  const mac = visibleOnboardingFeatures(features, {
    platform: "darwin",
    computerUse: true,
    bots: true,
    botComputers: true,
    designMode: true,
  });
  assert.equal(mac.length, 10);
  assert.match(mac[0]!.description, /Apple models/u);
  assert.match(mac[0]!.description, /classifiers.*approve sending it; provider charges/u);
  assert.match(
    mac[0]!.description,
    /Enable local llama.cpp classification.*Advanced panel under Model options/u,
  );
});

test("the Bot computers tile shows only where a Bot can have its own Linux computer", () => {
  const tiles = (host: Parameters<typeof visibleOnboardingFeatures>[1]) =>
    visibleOnboardingFeatures(onboardingFeatures, host).map(({ id }) => id);
  const appleSilicon = tiles(hostPlatformCapabilities("darwin", "arm64"));
  assert.ok(appleSilicon.includes("botComputers"));
  assert.equal(
    appleSilicon.indexOf("botComputers"),
    appleSilicon.indexOf("bots") + 1,
    "it follows Meet your Bots",
  );
  const tile = onboardingFeatures.find((feature) => feature.id === "botComputers");
  assert.ok(tile && typeof tile.description === "string");
  assert.match(tile.description, /Linux virtual machine \(Debian with XFCE\)/u);
  assert.doesNotMatch(tile.description, /macOS virtual machine/u);
  for (const [name, host] of [
    ["Intel Mac", hostPlatformCapabilities("darwin", "x64")],
    ["Linux", hostPlatformCapabilities("linux", "arm64")],
    ["a Mac with Bots turned off", { ...hostPlatformCapabilities("darwin", "arm64"), bots: false }],
  ] as const) {
    assert.equal(tiles(host).includes("botComputers"), false, name);
  }
  assert.ok(
    tiles(hostPlatformCapabilities("linux", "x64")).includes("bots"),
    "Linux still meets its Bots",
  );
});
