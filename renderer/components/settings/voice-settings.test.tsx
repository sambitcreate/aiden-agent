import "../../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import * as React from "react";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { QueryClientProvider } from "@tanstack/react-query";
import { emitBotTestNotification, installBotTestIpc } from "../../main/bots/test-dom";
import { createBotTestQueryClient } from "../../main/bots/test-providers";
import {
  createMemoryHistory,
  createRootRoute,
  createRouter,
  RouterProvider,
} from "@tanstack/react-router";
import { VoiceInputSettings, VoiceSettings } from "./voice-settings";
import { SettingsOpenContext, SettingsPage, SettingsPageTabs } from "./settings-page";
import { pageFor } from "../../lib/settings-section";
import { Toaster } from "../ui";
import { localModelsTestCatalog } from "./local-models-test-catalog";
import type { AppSettings } from "../../lib/types";
import type { VoiceProviderResolution } from "../../shared/voice-provider";

afterEach(cleanup);

function mount(
  settings: Partial<AppSettings>,
  resolution: VoiceProviderResolution,
  installed: string[],
  providers: unknown[] | (() => unknown[]) = [],
  options: { failSave?: boolean } = {},
) {
  let current: Partial<AppSettings> = { ...settings };
  const calls = installBotTestIpc({
    "settings:get": () => current,
    "settings:set": (patch: unknown) => {
      if (options.failSave) throw new Error("disk full");
      current = { ...current, ...(patch as Partial<AppSettings>) };
      return current;
    },
    "providers:list": () => (typeof providers === "function" ? providers() : providers),
    "providers:auth:start": () => ({ started: true }),
    "settings:setGeminiVoiceSetup": () => ({ ...current, voiceProvider: "gemini" }),
    "localModels:list": () => localModelsTestCatalog(installed),
    "voice:resolveProvider": () => resolution,
  });
  render(
    <QueryClientProvider client={createBotTestQueryClient()}>
      <VoiceInputSettings />
      <Toaster />
    </QueryClientProvider>,
  );
  const patches = () =>
    calls.filter((call) => call.channel === "settings:set").map((call) => call.args[0]);
  return { calls, patches };
}

const localReady = (modelId: string, automatic: boolean): VoiceProviderResolution => ({
  kind: "ready",
  provider: "local",
  modelId,
  automatic,
});

async function optionsOf(name: string): Promise<string[]> {
  const trigger = await screen.findByRole("combobox", { name });
  fireEvent.pointerDown(trigger, { button: 0, ctrlKey: false, pointerType: "mouse" });
  const listbox = await screen.findByRole("listbox");
  const labels = Array.from(listbox.querySelectorAll("[role=option]")).map(
    (option) => option.textContent ?? "",
  );
  fireEvent.keyDown(listbox, { key: "Escape" });
  return labels;
}

test("Automatic shows which provider dictation is using", async () => {
  mount({}, localReady("parakeet-v3", true), ["parakeet-v3"]);
  const provider = await screen.findByRole("combobox", { name: "Voice provider" });
  assert.match(provider.textContent ?? "", /Automatic/);
  await screen.findByText("Automatic — using On-device (Parakeet TDT 0.6B v3)");
});

test("a language the active model can't hear explains the fallback", async () => {
  mount(
    { voiceProvider: "local", localVoiceModel: "parakeet-v2", voiceLanguage: "de" },
    localReady("parakeet-v2", false),
    ["parakeet-v2"],
  );
  await screen.findByText("Parakeet TDT 0.6B v2 doesn't support German. Using English.");
});

test("the language list is Automatic then the active model's languages", async () => {
  mount({ localVoiceModel: "canary-180m-flash" }, localReady("canary-180m-flash", true), [
    "canary-180m-flash",
  ]);
  await screen.findByText("Automatic — using On-device (Canary 180M Flash)");
  assert.deepEqual(await optionsOf("Language"), [
    "Automatic",
    "English",
    "German",
    "Spanish",
    "French",
  ]);
});

test("a supported language choice has no fallback notice", async () => {
  mount(
    { localVoiceModel: "canary-180m-flash", voiceLanguage: "de" },
    localReady("canary-180m-flash", true),
    ["canary-180m-flash"],
  );
  await screen.findByText("Automatic — using On-device (Canary 180M Flash)");
  assert.equal(screen.queryByText(/doesn't support/), null);
});

test("cloud transcription offers the common cloud languages", async () => {
  mount({ voiceProvider: "openai" }, { kind: "ready", provider: "openai", automatic: false }, []);
  const options = await optionsOf("Language");
  assert.equal(options[0], "Automatic");
  for (const language of ["English", "German", "Japanese", "Chinese", "Ukrainian"]) {
    assert.ok(options.includes(language), language);
  }
  // On-device-only languages are not offered for cloud transcription.
  assert.ok(!options.includes("Cantonese"));
});

test("the cloud Model picker is named by its row and offers the provider's models", async () => {
  mount({ voiceProvider: "openai" }, { kind: "ready", provider: "openai", automatic: false }, []);
  assert.deepEqual(await optionsOf("Model"), [
    "Whisper",
    "GPT-4o Transcribe",
    "GPT-4o mini Transcribe",
  ]);
});

test("Translate to English appears only for a model that can translate", async () => {
  mount({ localVoiceModel: "parakeet-v3" }, localReady("parakeet-v3", true), [
    "parakeet-v3",
    "canary-180m-flash",
  ]);
  await screen.findByText("Automatic — using On-device (Parakeet TDT 0.6B v3)");
  assert.equal(screen.queryByRole("switch", { name: "Translate to English" }), null);
});

test("Automatic on a model that can't detect the language says it uses English", async () => {
  mount({ localVoiceModel: "canary-180m-flash" }, localReady("canary-180m-flash", true), [
    "canary-180m-flash",
  ]);
  await screen.findByText(
    "Canary 180M Flash can't detect the language, so Automatic uses English. Choose the language you speak.",
  );
  assert.equal(screen.queryByText(/Automatic lets Canary 180M Flash decide/), null);
});

test("Automatic on a model that detects the language lets the model decide", async () => {
  mount({ localVoiceModel: "parakeet-v3" }, localReady("parakeet-v3", true), ["parakeet-v3"]);
  await screen.findByText(/Automatic lets Parakeet TDT 0\.6B v3 decide/);
  assert.equal(screen.queryByText(/can't detect the language/), null);
});

test("Translate to English is unavailable until a non-English source language is chosen", async () => {
  mount({ localVoiceModel: "canary-180m-flash" }, localReady("canary-180m-flash", true), [
    "canary-180m-flash",
  ]);
  const automatic = await screen.findByRole("switch", { name: "Translate to English" });
  assert.equal((automatic as HTMLButtonElement).disabled, true);
  await screen.findByText("Choose a language other than English to translate.");
  cleanup();

  mount(
    { localVoiceModel: "canary-180m-flash", voiceLanguage: "en" },
    localReady("canary-180m-flash", true),
    ["canary-180m-flash"],
  );
  const english = await screen.findByRole("switch", { name: "Translate to English" });
  assert.equal((english as HTMLButtonElement).disabled, true);
  cleanup();

  mount(
    { localVoiceModel: "canary-180m-flash", voiceLanguage: "de" },
    localReady("canary-180m-flash", true),
    ["canary-180m-flash"],
  );
  const german = await screen.findByRole("switch", { name: "Translate to English" });
  assert.equal((german as HTMLButtonElement).disabled, false);
  assert.equal(screen.queryByText("Choose a language other than English to translate."), null);
});

test("turning on Translate to English saves the preference", async () => {
  const { patches } = mount(
    { localVoiceModel: "canary-180m-flash", voiceLanguage: "de" },
    localReady("canary-180m-flash", true),
    ["canary-180m-flash"],
  );
  const toggle = await screen.findByRole("switch", { name: "Translate to English" });
  assert.equal(toggle.getAttribute("aria-checked"), "false");
  fireEvent.click(toggle);
  await waitFor(() => assert.deepEqual(patches(), [{ voiceTranslateToEnglish: true }]));
});

async function choose(comboboxName: string, optionName: string | RegExp) {
  const trigger = await screen.findByRole("combobox", { name: comboboxName });
  fireEvent.pointerDown(trigger, { button: 0, ctrlKey: false, pointerType: "mouse" });
  const option = await screen.findByRole("option", { name: optionName });
  fireEvent.keyDown(option, { key: "Enter" });
}

test("choosing Gemini waits for the privacy disclosure before switching voice", async () => {
  const { calls, patches } = mount(
    {},
    localReady("parakeet-v3", true),
    ["parakeet-v3"],
    [{ id: "google", name: "Google", kind: "builtin", hasKey: true }],
  );
  await choose("Voice provider", "Online · Google Gemini");
  const dialog = await screen.findByRole("dialog", { name: "Use Google Gemini for voice?" });
  assert.deepEqual(patches(), []);
  fireEvent.click(within(dialog).getByRole("button", { name: "Use Gemini" }));
  await waitFor(() =>
    assert.ok(calls.some((call) => call.channel === "settings:setGeminiVoiceSetup")),
  );
  assert.deepEqual(patches(), []);
});

test("choosing the language saves the spoken-language preference", async () => {
  const { patches } = mount({}, localReady("canary-180m-flash", true), ["canary-180m-flash"]);
  await choose("Language", "German");
  await waitFor(() => assert.deepEqual(patches(), [{ voiceLanguage: "de" }]));
});

test("Gemini voice keeps its privacy and access choice reachable", async () => {
  mount(
    { voiceProvider: "gemini", geminiUsageScope: "transcription_only" },
    { kind: "ready", provider: "gemini", automatic: false },
    [],
    [{ id: "google", name: "Google", kind: "builtin", hasKey: true }],
  );
  fireEvent.click(await screen.findByRole("button", { name: "Privacy & access" }));
  await screen.findByRole("dialog", { name: "Use Google Gemini for voice?" });
});

test("with nothing set up, Automatic points at fixes on this page", async () => {
  mount({}, { kind: "needs-setup", reason: "no-provider" }, []);
  await screen.findByText(
    "No voice provider yet. Download an on-device model below or add an OpenAI or Gemini key.",
  );
  assert.equal(screen.queryByText(/in Settings → Voice & Speech/), null);
});

test("Gemini without a key collects one, then saves voice without needing a chat model", async () => {
  let providers: unknown[] = [
    {
      id: "google",
      kind: "builtin",
      label: "Google",
      baseUrl: "",
      models: [],
      needsKey: true,
      isBuiltin: true,
      hasKey: false,
      authMethods: [{ type: "api_key", label: "Enter API key", canLogin: true }],
    },
  ];
  const { calls, patches } = mount(
    {},
    { kind: "needs-setup", reason: "no-provider" },
    [],
    () => providers,
  );
  await choose("Voice provider", "Online · Google Gemini");
  const disclosure = await screen.findByRole("dialog", { name: "Use Google Gemini for voice?" });
  fireEvent.click(within(disclosure).getByRole("button", { name: "Continue to API key" }));

  const editor = await screen.findByRole("dialog", { name: "Set up Google" });
  // The editor's async setup session updates state after the click; let it settle inside act.
  await act(async () => {
    fireEvent.click(within(editor).getByRole("button", { name: "Enter API key" }));
  });
  await waitFor(() => assert.ok(calls.some((call) => call.channel === "providers:auth:start")));
  const start = calls.find((call) => call.channel === "providers:auth:start")!.args[0] as {
    flowId: string;
  };

  // Pi stores the key; Google still has no chat models, which voice-only setup accepts.
  providers = [{ ...(providers[0] as object), hasKey: true, models: [] }];
  assert.ok(!calls.some((call) => call.channel === "settings:setGeminiVoiceSetup"));
  await act(async () => {
    emitBotTestNotification("providers:auth:done", {
      flowId: start.flowId,
      providerId: "google",
      cancelled: false,
    });
  });

  await waitFor(() =>
    assert.ok(calls.some((call) => call.channel === "settings:setGeminiVoiceSetup")),
  );
  assert.equal(screen.queryByText(/no usable chat model/), null);
  assert.deepEqual(patches(), []);
});

test("a provider change that fails to save tells the user", async () => {
  for (const option of [/^On this (Mac|computer) · Private$/, "Automatic", "Online · OpenAI"]) {
    const start = option === "Automatic" ? { voiceProvider: "local" as const } : {};
    mount(start, localReady("parakeet-v3", option !== "Automatic"), ["parakeet-v3"], [], {
      failSave: true,
    });
    await choose("Voice provider", option);
    await screen.findByText(/Aiden couldn’t change where your voice is processed\./u);
    cleanup();
  }
});

test("VoiceSettings folds Vocabulary behind a SettingsDisclosure with saved counts and keeps Custom words InfoHint", async () => {
  const renderFull = async (settings: Partial<AppSettings>) => {
    installBotTestIpc({
      "settings:get": () => settings,
      "providers:list": () => [],
      "localModels:list": () => localModelsTestCatalog(["parakeet-v3"]),
      "localVoice:status": () => ({ ready: true, error: null }),
      "voice:resolveProvider": () => localReady("parakeet-v3", true),
      "shortcut:get": () => ({ effective: {}, global: [] }),
    });
    const root = createRootRoute({
      component: () => (
        <QueryClientProvider client={createBotTestQueryClient()}>
          <VoiceSettings />
        </QueryClientProvider>
      ),
    });
    const router = createRouter({
      routeTree: root,
      history: createMemoryHistory({ initialEntries: ["/"] }),
    });
    await router.load();
    render(<RouterProvider router={router} />);
  };

  await renderFull({});
  const zeroSummary = await screen.findByText("0 custom words · 0 replacements");
  const zeroDetails = zeroSummary.closest("details") as HTMLDetailsElement | null;
  assert.ok(zeroDetails);
  assert.equal(zeroDetails.open, false);
  fireEvent.click(zeroSummary);
  assert.equal(zeroDetails.open, true);
  screen.getByRole("button", { name: "About custom words" });
  cleanup();

  await renderFull({
    dictationVocabulary: ["Kubernetes"],
    dictationDictionary: [
      { from: "aiden", to: "Aiden" },
      { from: "k8s", to: "Kubernetes" },
    ],
  });
  const populatedSummary = await screen.findByText("1 custom word · 2 replacements");
  const populatedDetails = populatedSummary.closest("details") as HTMLDetailsElement | null;
  assert.ok(populatedDetails);
  assert.equal(populatedDetails.open, false);
});

test("opening Manage Models hides parent tabs and sibling Voice groups, focuses h1, restores focus on back, and resets on sidebar re-select", async () => {
  installBotTestIpc({
    "settings:get": () => ({}),
    "providers:list": () => [],
    "localModels:list": () => localModelsTestCatalog(["parakeet-v3"]),
    "localVoice:status": () => ({ ready: true, error: null }),
    "voice:resolveProvider": () => localReady("parakeet-v3", true),
    "shortcut:get": () => ({ effective: {}, global: [] }),
  });
  let triggerReopen = () => {};
  const root = createRootRoute({
    component: function VoiceShell() {
      const [request, setRequest] = React.useState(0);
      triggerReopen = () => setRequest((n) => n + 1);
      return (
        <QueryClientProvider client={createBotTestQueryClient()}>
          <SettingsOpenContext.Provider value={request}>
            <SettingsPage
              title={pageFor("voice").title}
              description="Set up voice input."
              section="voice"
            >
              <SettingsPageTabs page={pageFor("voice")} section="voice" onSelect={() => {}}>
                <VoiceSettings />
              </SettingsPageTabs>
            </SettingsPage>
          </SettingsOpenContext.Provider>
        </QueryClientProvider>
      );
    },
  });
  const router = createRouter({
    routeTree: root,
    history: createMemoryHistory({ initialEntries: ["/"] }),
  });
  await router.load();
  render(<RouterProvider router={router} />);

  assert.equal(screen.getAllByRole("heading", { level: 1 }).length, 1);
  assert.equal(screen.getByRole("heading", { level: 1 }).textContent, "Voice & Speech");
  assert.ok(screen.getByRole("tablist", { name: "Voice & Speech" }));
  await screen.findByText("Use your voice");
  assert.ok(screen.getByText("Dictation shortcut"));
  assert.ok(screen.getByText("Vocabulary"));
  assert.ok(screen.getByText("History"));

  fireEvent.click(await screen.findByRole("button", { name: /Manage Models/ }));

  const subpageHeading = await screen.findByRole("heading", {
    level: 1,
    name: "Transcription models",
  });
  assert.equal(screen.getAllByRole("heading", { level: 1 }).length, 1);
  assert.equal(screen.queryByRole("tablist"), null);
  assert.equal(document.activeElement, subpageHeading);
  assert.equal(screen.queryByText("Use your voice"), null);
  assert.equal(screen.queryByText("Dictation shortcut"), null);
  assert.equal(screen.queryByText("Vocabulary"), null);
  assert.equal(screen.queryByText("History"), null);

  fireEvent.click(screen.getByRole("button", { name: "Back to Voice" }));
  assert.equal(screen.getByRole("heading", { level: 1 }).textContent, "Voice & Speech");
  assert.ok(screen.getByRole("tablist", { name: "Voice & Speech" }));
  assert.ok(await screen.findByText("Use your voice"));
  assert.ok(screen.getByText("Dictation shortcut"));
  assert.ok(screen.getByText("Vocabulary"));
  assert.ok(screen.getByText("History"));
  await waitFor(() =>
    assert.equal(document.activeElement, screen.getByRole("button", { name: /Manage Models/ })),
  );

  fireEvent.click(screen.getByRole("button", { name: /Manage Models/ }));
  await screen.findByRole("heading", { level: 1, name: "Transcription models" });
  act(() => triggerReopen());
  assert.equal(screen.getByRole("heading", { level: 1 }).textContent, "Voice & Speech");
  assert.ok(screen.getByRole("tablist", { name: "Voice & Speech" }));
});
