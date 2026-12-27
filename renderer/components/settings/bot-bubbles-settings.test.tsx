import "../../main/bots/test-dom";
import { installBotTestIpc } from "../../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { botBubbleStore } from "../../lib/bot-bubbles-api";
import { EMPTY_BOT_BUBBLE_STATE, type BotBubbleState } from "../../shared/bot-bubbles";
import type { SettingsSection } from "../../lib/settings-section";
import type { Provider } from "../../lib/types";
import { SettingsAnchorContext } from "./settings-page";
import { BotBubblesSettings } from "./bot-bubbles-settings";

afterEach(() => {
  cleanup();
  botBubbleStore.accept(EMPTY_BOT_BUBBLE_STATE);
});

const MODEL: Provider = {
  id: "openai",
  kind: "openai",
  label: "OpenAI",
  baseUrl: "https://api.openai.com/v1",
  models: ["gpt-5"],
  needsKey: true,
  hasKey: true,
} as Provider;

function mount(
  saved: Record<string, unknown>,
  bubbles: Partial<BotBubbleState> = { floatOverAppsAvailable: true, host: "overlay" },
  options: {
    providers?: Provider[];
    failSave?: boolean;
    anchor?: "botBubbles";
    onOpenSection?: (section: SettingsSection) => void;
  } = {},
) {
  let current: Record<string, unknown> = { ...saved };
  const calls = installBotTestIpc({
    "settings:get": () => current,
    "settings:set": (patch: unknown) => {
      if (options.failSave) throw new Error("disk full");
      current = { ...current, ...(patch as Record<string, unknown>) };
      return current;
    },
    "providers:list": () => options.providers ?? [MODEL],
    "bots:bubbles:state": () => ({ ...EMPTY_BOT_BUBBLE_STATE, host: "window", ...bubbles }),
  });
  const client = new QueryClient({
    defaultOptions: { queries: { retry: false, refetchOnWindowFocus: false, gcTime: 0 } },
  });
  render(
    <QueryClientProvider client={client}>
      <SettingsAnchorContext.Provider
        value={options.anchor ? { section: options.anchor, request: 1 } : null}
      >
        <BotBubblesSettings onOpenSection={options.onOpenSection} />
      </SettingsAnchorContext.Provider>
    </QueryClientProvider>,
  );
  return calls;
}

const saves = (calls: { channel: string; args: unknown[] }[]) =>
  calls.filter((call) => call.channel === "settings:set").map((call) => call.args[0]);

test("both bubble switches start on, and each saves its own setting", async () => {
  const calls = mount({}, { floatOverAppsAvailable: true, host: "overlay" });
  const allow = await screen.findByRole("switch", { name: "Allow bubbles" });
  const float = await screen.findByRole("switch", { name: "Float over other apps" });
  await waitFor(() => assert.equal((allow as HTMLButtonElement).disabled, false));
  assert.equal(allow.getAttribute("aria-checked"), "true");
  assert.equal(float.getAttribute("aria-checked"), "true");

  await act(async () => fireEvent.click(float));
  await waitFor(() => assert.deepEqual(saves(calls), [{ botBubblesFloatOverApps: false }]));
  await waitFor(() => assert.equal(float.getAttribute("aria-checked"), "false"));

  await act(async () => fireEvent.click(allow));
  await waitFor(() => assert.deepEqual(saves(calls)[1], { botBubblesEnabled: false }));
  await waitFor(() => assert.equal(allow.getAttribute("aria-checked"), "false"));
});

test("with bubbles off, Float over other apps can't be changed", async () => {
  mount({ botBubblesEnabled: false }, { floatOverAppsAvailable: true, host: "off" });
  const float = await screen.findByRole("switch", { name: "Float over other apps" });
  await waitFor(() =>
    assert.equal(
      screen.getByRole("switch", { name: "Allow bubbles" }).getAttribute("aria-checked"),
      "false",
    ),
  );
  assert.equal((float as HTMLButtonElement).disabled, true);
});

test("where heads can't float over other apps, the switch is replaced by a note", async () => {
  mount({}, { floatOverAppsAvailable: false });
  await screen.findByRole("switch", { name: "Allow bubbles" });
  // The bubble state arrives after the first paint; the switch must never show.
  await act(() => new Promise((resolve) => setTimeout(resolve, 10)));
  assert.equal(screen.queryByRole("switch", { name: "Float over other apps" }), null);
  assert.ok(screen.getByText("On this desktop, heads stay inside the Aiden window."));
});

test("Bot messaging starts on, saves botMessaging, and rolls back on failure", async () => {
  const calls = mount({});
  const toggle = await screen.findByRole("switch", { name: "Bot messaging" });
  await waitFor(() => assert.equal((toggle as HTMLButtonElement).disabled, false));
  assert.equal(toggle.getAttribute("aria-checked"), "true");

  await act(async () => fireEvent.click(toggle));
  await waitFor(() => assert.deepEqual(saves(calls), [{ botMessaging: false }]));
  await waitFor(() => assert.equal(toggle.getAttribute("aria-checked"), "false"));

  cleanup();
  const failedCalls = mount({}, undefined, { failSave: true });
  const retryToggle = await screen.findByRole("switch", { name: "Bot messaging" });
  await waitFor(() => assert.equal((retryToggle as HTMLButtonElement).disabled, false));
  await act(async () => fireEvent.click(retryToggle));
  await waitFor(() => assert.deepEqual(saves(failedCalls), [{ botMessaging: false }]));
  await waitFor(() => assert.equal((retryToggle as HTMLButtonElement).disabled, false));
  assert.equal(retryToggle.getAttribute("aria-checked"), "true");
});

test("Related settings shows live monthly Bot spending cap and active approval mode and links to both pages", async () => {
  const opened: SettingsSection[] = [];
  mount(
    { spendingLimits: { botMonthUsd: 25 }, approvalMode: "ask" },
    { floatOverAppsAvailable: true, host: "overlay" },
    { onOpenSection: (section) => opened.push(section) },
  );
  await screen.findByText("$25 / mo");
  screen.getByText("Ask");

  fireEvent.click(screen.getByRole("button", { name: /Bot spending limits/u }));
  fireEvent.click(screen.getByRole("button", { name: /Approvals/u }));
  assert.deepEqual(opened, ["limits", "approvals"]);

  cleanup();
  mount({ approvalMode: "auto" }, undefined, { providers: [MODEL] });
  await screen.findByText("No limit");
  screen.getByText("Auto");
});

test("Bot spending limits is hidden when nothing costs money and no limit is set", async () => {
  const opened: SettingsSection[] = [];
  const free: Provider[] = [
    { ...MODEL, id: "ollama", label: "Ollama", baseUrl: "http://127.0.0.1:11434/v1" },
    {
      ...MODEL,
      id: "anthropic",
      label: "Anthropic",
      baseUrl: "https://api.anthropic.com",
      credentialType: "oauth",
    },
  ];
  mount({}, undefined, { providers: free, onOpenSection: (section) => opened.push(section) });
  await screen.findByRole("button", { name: /Approvals/u });
  assert.equal(screen.queryByRole("button", { name: /Bot spending limits/u }), null);

  cleanup();
  mount({ spendingLimits: { botMonthUsd: 10 } }, undefined, {
    providers: free,
    onOpenSection: (section) => opened.push(section),
  });
  await screen.findByText("$10 / mo");
  fireEvent.click(screen.getByRole("button", { name: /Bot spending limits/u }));
  assert.deepEqual(opened, ["limits"]);
});

test("opening Settings at botBubbles glides the Bubbles card into view", async () => {
  const scrolled: Element[] = [];
  const original = HTMLElement.prototype.scrollIntoView;
  HTMLElement.prototype.scrollIntoView = function (this: HTMLElement) {
    scrolled.push(this);
  };
  try {
    mount({}, undefined, { anchor: "botBubbles" });
    const allow = await screen.findByRole("switch", { name: "Allow bubbles" });
    await waitFor(() => assert.equal(scrolled.length, 1));
    assert.ok(scrolled[0]!.contains(allow));

    cleanup();
    scrolled.length = 0;
    mount({});
    await screen.findByRole("switch", { name: "Allow bubbles" });
    assert.equal(scrolled.length, 0);
  } finally {
    HTMLElement.prototype.scrollIntoView = original;
  }
});
