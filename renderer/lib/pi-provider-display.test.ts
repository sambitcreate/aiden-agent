import assert from "node:assert/strict";
import { existsSync, readFileSync, readdirSync } from "node:fs";
import test from "node:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { ProviderIcon } from "../components/provider-icon.js";
import {
  FEATURED_PI_PROVIDER_IDS,
  PROVIDER_ICON_SLUGS,
  canConfigureOnboardingBuiltinProvider,
  getOnboardingMoreProviders,
  isOnboardingBuiltinProviderReady,
  onboardingBuiltinProviderSetupLabel,
  onboardingChatGptSelection,
  resolveProviderIconSlug,
  splitPiBuiltinProviders,
} from "./pi-provider-display.js";

test("ChatGPT onboarding resumes current OpenAI without reconnecting or switching to legacy, and respects hidden models", () => {
  const openai = {
    id: "openai",
    hasKey: true,
    models: ["current", "preferred"],
    defaultModel: "preferred",
  };
  const legacy = { configured: true, needsAttention: false, models: [{ id: "legacy" }] };
  assert.deepEqual(onboardingChatGptSelection(openai, undefined), {
    providerId: "openai",
    model: "preferred",
  });
  assert.deepEqual(onboardingChatGptSelection(openai, legacy), {
    providerId: "openai",
    model: "preferred",
  });
  assert.deepEqual(
    onboardingChatGptSelection({ ...openai, defaultModel: "removed" }, legacy),
    { providerId: "openai", model: "current" },
  );
  assert.deepEqual(
    onboardingChatGptSelection(openai, legacy, {
      hiddenModelsByProvider: { openai: ["preferred"] },
    }),
    { providerId: "openai", model: "current" },
  );
  assert.deepEqual(
    onboardingChatGptSelection(openai, legacy, {
      hiddenModelsByProvider: { openai: ["current", "preferred"] },
    }),
    { providerId: "openai-codex", model: "legacy" },
  );
  assert.deepEqual(onboardingChatGptSelection({ ...openai, hasKey: false }, legacy), {
    providerId: "openai-codex",
    model: "legacy",
  });
  assert.equal(onboardingChatGptSelection({ ...openai, models: [] }, undefined), undefined);
  assert.equal(
    onboardingChatGptSelection(undefined, { ...legacy, needsAttention: true }),
    undefined,
  );
});

test("onboarding reveals every other Pi provider in stable product order and respects Gemini chat scope", () => {
  const providers = [
    { id: "custom:ollama", isBuiltin: false },
    { id: "groq", isBuiltin: true },
    { id: "openai-codex", isBuiltin: true },
    { id: "google", isBuiltin: true },
    { id: "future-pi-provider", isBuiltin: true },
    { id: "anthropic", isBuiltin: true },
    { id: "openai", isBuiltin: true },
    { id: "deepseek", isBuiltin: true },
  ];

  assert.deepEqual(
    getOnboardingMoreProviders(providers).map((provider) => provider.id),
    ["google", "deepseek", "groq", "future-pi-provider"],
  );

  const google = {
    id: "google",
    hasKey: true,
    models: ["gemini-2.5-pro"],
    authMethods: [{ type: "api_key" as const, canLogin: true }],
  };
  assert.equal(
    isOnboardingBuiltinProviderReady(google, { geminiUsageScope: "transcription_only" }),
    false,
  );
  assert.equal(
    onboardingBuiltinProviderSetupLabel(google, { geminiUsageScope: "transcription_only" }),
    "Voice transcription only — review chat access",
  );
  assert.equal(
    isOnboardingBuiltinProviderReady(google, { geminiUsageScope: "models_and_transcription" }),
    true,
  );
  assert.equal(
    canConfigureOnboardingBuiltinProvider({
      hasKey: false,
      models: ["chat-model"],
      authMethods: [{ type: "api_key", canLogin: false }],
    }),
    false,
  );
});

test("keeps the selected Pi providers first in product order and puts every other provider under More", () => {
  const providers = [
    { id: "cloudflare-workers-ai" },
    { id: "concentrate" },
    { id: "opencode-go" },
    { id: "groq" },
    { id: "openai" },
    { id: "mistral" },
    { id: "zai-coding-cn" },
    { id: "amazon-bedrock" },
    { id: "opencode" },
    { id: "kimi-coding" },
    { id: "anthropic" },
  ];

  const { featured, more } = splitPiBuiltinProviders(providers);

  assert.deepEqual(
    featured.map((provider) => provider.id),
    [
      "openai",
      "anthropic",
      "concentrate",
      "opencode",
      "opencode-go",
      "zai-coding-cn",
      "kimi-coding",
    ],
  );
  assert.deepEqual(
    more.map((provider) => provider.id),
    ["cloudflare-workers-ai", "groq", "mistral", "amazon-bedrock"],
  );
});

test("safely places a Pi provider added after this release under More", () => {
  const { featured, more } = splitPiBuiltinProviders([
    { id: FEATURED_PI_PROVIDER_IDS[0] },
    { id: "future-pi-provider" },
  ]);

  assert.deepEqual(
    featured.map((provider) => provider.id),
    ["openai"],
  );
  assert.deepEqual(
    more.map((provider) => provider.id),
    ["future-pi-provider"],
  );
});

test("resolves provider logos without branding unknown custom or future providers", () => {
  assert.equal(resolveProviderIconSlug("openai"), "openai");
  // Agent-backed providers get their own mark, not the generic Google one.
  assert.equal(resolveProviderIconSlug("antigravity"), "antigravity");
  assert.equal(resolveProviderIconSlug("concentrate"), "concentrate");
  assert.equal(resolveProviderIconSlug("together"), "together");
  assert.equal(resolveProviderIconSlug("custom:lmstudio"), "lmstudio");
  assert.equal(resolveProviderIconSlug("custom:ollama"), "ollama");
  assert.equal(resolveProviderIconSlug("gemini"), "google");
  assert.equal(resolveProviderIconSlug("moonshot"), "moonshotai");
  assert.equal(resolveProviderIconSlug("radius"), undefined);
  assert.equal(resolveProviderIconSlug("custom:connection-abc"), undefined);
  assert.equal(resolveProviderIconSlug("future-pi-provider"), undefined);
});

test("numeric local-provider collision siblings retain their product logos", () => {
  assert.equal(resolveProviderIconSlug("custom:lmstudio-2"), "lmstudio");
  assert.equal(resolveProviderIconSlug("custom:lmstudio-10"), "lmstudio");
  assert.equal(resolveProviderIconSlug("custom:ollama-2"), "ollama");
  assert.equal(resolveProviderIconSlug("custom:ollama-42"), "ollama");

  assert.equal(resolveProviderIconSlug("custom:lmstudio-1"), undefined);
  assert.equal(resolveProviderIconSlug("custom:lmstudio-02"), undefined);
  assert.equal(resolveProviderIconSlug("custom:ollama-copy"), undefined);
});

test("uses product marks for Claude and Grok models while keeping provider marks elsewhere", () => {
  assert.equal(resolveProviderIconSlug("anthropic"), "anthropic");
  assert.equal(resolveProviderIconSlug("anthropic", "claude-sonnet-4"), "claude");
  assert.equal(resolveProviderIconSlug("xai"), "xai");
  assert.equal(resolveProviderIconSlug("xai", "grok-4-fast"), "grok");
  assert.equal(resolveProviderIconSlug("tailscale"), "tailscale");
  assert.equal(resolveProviderIconSlug("openrouter", "anthropic/claude-sonnet-4"), "openrouter");
  assert.equal(resolveProviderIconSlug("opencode", "anthropic/claude-sonnet-4"), "opencode");
  assert.equal(
    resolveProviderIconSlug("custom:connection-abc", "anthropic/claude-sonnet-4"),
    undefined,
  );
});

test("bundled provider icons stay compact, vector-only, and complete for mapped slugs", () => {
  const assetDirectory = new URL("../assets/provider-logos/", import.meta.url);
  const svgNames = readdirSync(assetDirectory).filter((name) => name.endsWith(".svg"));

  for (const slug of PROVIDER_ICON_SLUGS) {
    assert.equal(existsSync(new URL(`${slug}.svg`, assetDirectory)), true, `${slug} asset`);
  }

  for (const svgName of svgNames) {
    const source = readFileSync(new URL(svgName, assetDirectory), "utf8");
    assert.doesNotMatch(
      source,
      /<(?:foreignObject|image|script)\b|\bon\w+\s*=|data:image/iu,
      `${svgName} must remain an isolated vector asset`,
    );
    const viewBox = source
      .match(/\bviewBox=["']\s*([^"']+)/iu)?.[1]
      ?.trim()
      .split(/\s+/u)
      .map(Number);
    assert.equal(viewBox?.length, 4, `${svgName} needs a viewBox`);
    const [, , width = 0, height = 0] = viewBox ?? [];
    assert.ok(width > 0 && height > 0, `${svgName} needs positive dimensions`);
    assert.ok(
      Math.max(width / height, height / width) <= 2,
      `${svgName} must use a compact logomark viewBox`,
    );
  }
});

test("provider marks and icon wells remain theme-aware in both appearances", () => {
  const providerIconSource = readFileSync(
    new URL("../components/provider-icon.tsx", import.meta.url),
    "utf8",
  );
  const multicolorProviderSlugs = providerIconSource.match(
    /const MULTICOLOR_PROVIDER_ICON_SLUGS[\s\S]*?\]\);/u,
  )?.[0];

  assert.ok(multicolorProviderSlugs);
  assert.doesNotMatch(multicolorProviderSlugs, /"ant-ling"/u);
  assert.match(multicolorProviderSlugs, /"fireworks"/u);
  const monoMark = renderToStaticMarkup(
    createElement(ProviderIcon, { providerId: "openai", providerLabel: "OpenAI" }),
  );
  assert.match(monoMark, /data-provider-icon="openai"/u);
  assert.match(monoMark, /background-color:currentColor/u);
  assert.match(monoMark, /mask-image:url\(&quot;[^"]*openai\.svg&quot;\)/u);
  assert.match(providerIconSource, /if \(!slug \|\| !iconUrl\) \{/u);
  assert.match(
    providerIconSource,
    /if \(artwork\) \{\s*return \(\s*<img[\s\S]*data-provider-icon="custom"[\s\S]*src=\{providerArtworkDataUrl\(artwork\)\}/u,
  );
  assert.doesNotMatch(
    providerIconSource,
    /<ThemedProviderMark[\s\S]*mark="custom"/u,
  );

});

 test("Azure retains its provider artwork after the Pi identity rename", () => {
  assert.equal(resolveProviderIconSlug("azure"), "azure-openai-responses");
  assert.equal(resolveProviderIconSlug("azure-openai-responses"), "azure-openai-responses");
});
