import "../../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { QueryClientProvider } from "@tanstack/react-query";
import { installBotTestIpc } from "../../main/bots/test-dom";
import { createBotTestQueryClient } from "../../main/bots/test-providers";
import { manualFrames } from "../../lib/frames-test-support";
import {
  createDefaultAppearanceConfig,
  type AppearanceConfig,
  type AppearanceMode,
} from "../../shared/appearance";
import {
  applyKeybindingMutation,
  effectiveBindings,
  prettyAccelerator,
} from "../../shared/keybindings";
import { TooltipProvider } from "../ui";
import { AppearanceSettings } from "./appearance-settings";
import { SettingsAnchorContext } from "./settings-page";

afterEach(cleanup);

type HeldMode = { mode: AppearanceMode; finish(): void; fail(): void };

/** The native theme bridge, with every mode change held open until the test finishes or fails it. */
async function mount() {
  const held: HeldMode[] = [];
  let themeSource: AppearanceMode = "system";
  installBotTestIpc({
    "settings:getAppearanceState": () => ({
      appearance: { ...createDefaultAppearanceConfig(), mode: "system" },
      pending: false,
    }),
    "settings:previewAppearance": (appearance: unknown) => appearance,
    "settings:set": (patch: unknown) => patch,
    "bots:list": () => [],
  });
  const api = window.aidenAPI as unknown as Record<string, unknown>;
  api.nativeTheme = {
    getInfo: async () => ({
      themeSource,
      shouldUseDarkColors: themeSource === "dark",
    }),
    onChanged: () => () => undefined,
    setThemeSource: (mode: AppearanceMode) =>
      new Promise<void>((resolve, reject) => {
        held.push({
          mode,
          finish() {
            themeSource = mode;
            resolve();
          },
          fail: () => reject(new Error("The system refused the theme.")),
        });
      }),
  };
  render(
    <TooltipProvider>
      <QueryClientProvider client={createBotTestQueryClient()}>
        <AppearanceSettings />
      </QueryClientProvider>
    </TooltipProvider>,
  );
  const group = await screen.findByRole("radiogroup", { name: "Theme mode" });
  await waitFor(() =>
    assert.equal(
      within(group)
        .getByRole("radio", { name: /System/u })
        .getAttribute("aria-checked"),
      "true",
    ),
  );
  return { group, held };
}

const radio = (group: HTMLElement, name: string) =>
  within(group).getByRole("radio", { name: new RegExp(name, "u") });
const checkedMode = (group: HTMLElement) =>
  within(group)
    .getAllByRole("radio")
    .find((option) => option.getAttribute("aria-checked") === "true")?.textContent;

test("arrowing through theme modes keeps focus on the radios while each change is pending, and the last one wins", async () => {
  const { group, held } = await mount();
  radio(group, "System").focus();
  fireEvent.keyDown(document.activeElement!, { key: "ArrowRight" });
  await waitFor(() => assert.equal(held.length, 1));
  const light = radio(group, "Light");
  assert.equal(document.activeElement, light);
  assert.equal(light.hasAttribute("disabled"), false);
  assert.equal(checkedMode(group), "Light");

  // The next arrow still moves while Light is pending, and supersedes it.
  fireEvent.keyDown(document.activeElement!, { key: "ArrowRight" });
  const dark = radio(group, "Dark");
  assert.equal(document.activeElement, dark);
  assert.equal(dark.hasAttribute("disabled"), false);
  assert.equal(checkedMode(group), "Dark");

  // Let every native change land, including the superseded Light putting the system back before Dark runs.
  for (let index = 0; index < held.length; index += 1) {
    await act(async () => held[index]!.finish());
    await act(async () => new Promise((resolve) => setTimeout(resolve, 0)));
  }
  assert.equal(held[held.length - 1]?.mode, "dark");
  assert.equal(checkedMode(group), "Dark");
  assert.equal(document.activeElement, dark);
});

test("a theme mode the system refuses puts the previous mode back", async () => {
  const { group, held } = await mount();
  fireEvent.click(radio(group, "Dark"));
  await waitFor(() => assert.equal(held.length, 1));
  assert.equal(checkedMode(group), "Dark");
  await act(async () => held[0]!.fail());
  await waitFor(() => assert.equal(checkedMode(group), "System"));
  assert.equal(radio(group, "Dark").hasAttribute("disabled"), false);
});

/** Relative luminance (0 black to 1 white) of a CSS hex or rgb() color. */
function luminance(color: string): number {
  const hex = /^#([0-9a-f]{2})([0-9a-f]{2})([0-9a-f]{2})$/iu.exec(color);
  const rgb = /^rgba?\((\d+),\s*(\d+),\s*(\d+)/u.exec(color);
  const channels =
    (hex ? hex.slice(1).map((part) => Number.parseInt(part, 16)) : rgb?.slice(1).map(Number)) ?? [];
  assert.equal(channels.length, 3, `unreadable color ${color}`);
  const [r, g, b] = channels.map((value) => {
    const unit = value / 255;
    return unit <= 0.03928 ? unit / 12.92 : ((unit + 0.055) / 1.055) ** 2.4;
  }) as [number, number, number];
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

/** Each theme tile's name and how bright its preview is. */
function tileBrightness(): Array<{ name: string; luminance: number }> {
  const themes = screen.getByRole("radiogroup", { name: "Themes" });
  return within(themes)
    .getAllByRole("radio")
    .map((tile) => ({
      name: tile.textContent ?? "",
      luminance: luminance(
        (tile.querySelector(".appearance-tile-swatch") as HTMLElement).style.backgroundColor,
      ),
    }));
}

test("every theme tile previews the light or dark look the chosen mode gives it", async () => {
  const { group, held } = await mount();
  // System on a computer in light mode: every tile, Graphite, Dusk and Midnight included, shows its light look.
  for (const tile of tileBrightness())
    assert.ok(tile.luminance > 0.5, `${tile.name} should preview light`);

  fireEvent.click(radio(group, "Dark"));
  await waitFor(() => assert.equal(held.length, 1));
  // The tiles follow the choice at once, before the system confirms it.
  for (const tile of tileBrightness())
    assert.ok(tile.luminance < 0.1, `${tile.name} should preview dark`);
  await act(async () => held[0]!.finish());
  await act(async () => new Promise((resolve) => setTimeout(resolve, 0)));
  for (const tile of tileBrightness())
    assert.ok(tile.luminance < 0.1, `${tile.name} should stay dark`);

  fireEvent.click(radio(group, "Light"));
  await waitFor(() => assert.equal(held.length, 2));
  await act(async () => held[1]!.finish());
  await act(async () => new Promise((resolve) => setTimeout(resolve, 0)));
  for (const tile of tileBrightness())
    assert.ok(tile.luminance > 0.5, `${tile.name} should preview light again`);
});

test("ChatPreferenceField renders accessible InfoHint triggers for secondary caveats", async () => {
  await mount();
  const chatDetailsSummary = screen.getByText("Chat details").closest("summary");
  assert.ok(chatDetailsSummary);
  fireEvent.click(chatDetailsSummary);
  const hints: Array<[string, RegExp]> = [
    ["About work details", /Verbose keeps tool activity open in history/u],
    ["About collapsing work details", /manual choices always take priority/u],
    ["About send behavior while busy", /Steer accepts text only/u],
    ["About Chat bubbles", /left scrubber rail, calm working bubble/u],
  ];
  for (const [name, expected] of hints) {
    const trigger = screen.getByRole("button", { name });
    fireEvent.click(trigger);
    assert.match((await screen.findByRole("tooltip")).textContent ?? "", expected);
    fireEvent.keyDown(trigger, { key: "Escape" });
  }
});

test("secondary chat tuning and Quick Chat fold into SettingsDisclosure cards with live summaries", async () => {
  await mount();
  const chatDetailsSummary = screen.getByText("Chat details").closest("summary");
  assert.ok(chatDetailsSummary);
  const chatDetails = chatDetailsSummary.closest("details") as HTMLDetailsElement | null;
  assert.ok(chatDetails);
  assert.equal(chatDetails.open, false);
  assert.match(
    chatDetailsSummary.textContent ?? "",
    /On completion · Tool activity off · Context usage shown/u,
  );

  // Primary Chat controls remain outside the fold.
  const workDetails = screen.getByRole("combobox", { name: "Work details" });
  assert.equal(chatDetails.contains(workDetails), false);

  const quickChatSummary = screen.getByText("Quick Chat").closest("summary");
  assert.ok(quickChatSummary);
  const quickChatDetails = quickChatSummary.closest("details") as HTMLDetailsElement | null;
  assert.ok(quickChatDetails);
  assert.equal(quickChatDetails.open, false);
  assert.match(quickChatSummary.textContent ?? "", /Temporary · Stays open/u);
});

async function mountForDebouncedSave(waitForSave?: Promise<void>) {
  const patches: unknown[] = [];
  installBotTestIpc({
    "settings:getAppearanceState": () => ({
      appearance: { ...createDefaultAppearanceConfig(), mode: "system" },
      pending: false,
    }),
    "settings:previewAppearance": (appearance: unknown) => appearance,
    "settings:set": async (patch: unknown) => {
      patches.push(patch);
      await waitForSave;
      return patch;
    },
    "bots:list": () => [],
  });
  const api = window.aidenAPI as unknown as Record<string, unknown>;
  api.nativeTheme = {
    getInfo: async () => ({
      themeSource: "system",
      shouldUseDarkColors: false,
    }),
    onChanged: () => () => undefined,
    setThemeSource: async () => undefined,
  };
  render(
    <TooltipProvider>
      <QueryClientProvider client={createBotTestQueryClient()}>
        <AppearanceSettings />
      </QueryClientProvider>
    </TooltipProvider>,
  );
  const toggle = await screen.findByRole("switch", {
    name: "Show tool activity",
  });
  await waitFor(() => assert.equal(toggle.hasAttribute("aria-busy"), false));
  return { patches, toggle };
}

test("unmounting while the debounce is still scheduled flushes the pending appearance save once", async () => {
  const { patches, toggle } = await mountForDebouncedSave();
  fireEvent.click(toggle);
  cleanup();
  await waitFor(() => assert.equal(patches.length, 1));
  await new Promise((resolve) => setTimeout(resolve, 260));
  assert.equal(patches.length, 1, "the unmount flush must not duplicate a scheduled write");
});

test("unmounting after the timer fired does not enqueue a duplicate in-flight appearance write", async () => {
  let releaseSave!: () => void;
  const gate = new Promise<void>((resolve) => {
    releaseSave = resolve;
  });
  const { patches, toggle } = await mountForDebouncedSave(gate);
  fireEvent.click(toggle);
  await waitFor(() => assert.equal(patches.length, 1));
  cleanup();
  releaseSave();
  await new Promise((resolve) => setTimeout(resolve, 30));
  assert.equal(patches.length, 1, "an already-enqueued write must not be flushed twice on unmount");
});

function installChatBubblesAppearanceIpc(options?: {
  getAppearanceState?: () =>
    | { appearance: AppearanceConfig; pending: boolean }
    | Promise<{ appearance: AppearanceConfig; pending: boolean }>;
  onSet?: (patch: unknown) => unknown;
  nativeTheme?: Record<string, unknown>;
}) {
  const defaults = createDefaultAppearanceConfig();
  installBotTestIpc({
    "settings:getAppearanceState":
      options?.getAppearanceState ?? (() => ({ appearance: defaults, pending: false })),
    "settings:previewAppearance": (appearance: unknown) => appearance,
    "settings:set": options?.onSet ?? ((patch: unknown) => patch),
    "bots:list": () => [],
  });
  const api = window.aidenAPI as unknown as Record<string, unknown>;
  api.nativeTheme = options?.nativeTheme ?? {
    getInfo: async () => ({
      themeSource: "system",
      shouldUseDarkColors: false,
      shouldUseHighContrastColors: false,
    }),
    onChanged: () => () => undefined,
    setThemeSource: async () => undefined,
  };
}

function renderAppearance(anchor: { section: "experiments"; request: number } | null = null) {
  return render(
    <TooltipProvider>
      <QueryClientProvider client={createBotTestQueryClient()}>
        <SettingsAnchorContext.Provider value={anchor}>
          <AppearanceSettings />
        </SettingsAnchorContext.Provider>
      </QueryClientProvider>
    </TooltipProvider>,
  );
}

test("Chat bubbles renders with Experimental badge in Chat group and toggles chatViewStyle between cards and classic", async () => {
  const saved: AppearanceConfig[] = [];
  installChatBubblesAppearanceIpc({
    onSet: (patch) => {
      const appearance = (patch as { appearance?: AppearanceConfig }).appearance;
      if (appearance) saved.push(appearance);
      return patch;
    },
  });

  renderAppearance();

  const toggle = (await screen.findByRole("switch", { name: "Chat bubbles" })) as HTMLButtonElement;
  await waitFor(() => assert.equal(toggle.disabled, false));
  assert.equal(toggle.getAttribute("aria-checked"), "false");
  assert.ok(screen.getByText("Experimental"));

  fireEvent.click(toggle);
  await waitFor(() => {
    assert.equal(toggle.getAttribute("aria-checked"), "true");
    assert.equal(saved[saved.length - 1]?.chatViewStyle, "cards");
  });

  fireEvent.click(toggle);
  await waitFor(() => {
    assert.equal(toggle.getAttribute("aria-checked"), "false");
    assert.equal(saved[saved.length - 1]?.chatViewStyle, "classic");
  });
});

test("Chat bubbles blocks toggles until hydrated so persisted AppearanceConfig is never clobbered", async () => {
  const saved: AppearanceConfig[] = [];
  let resolveHydration!: (value: { appearance: AppearanceConfig; pending: boolean }) => void;
  const customAppearance: AppearanceConfig = {
    ...createDefaultAppearanceConfig(),
    mode: "dark",
    uiFontSize: 16,
    chatWidth: "wide",
  };
  installChatBubblesAppearanceIpc({
    getAppearanceState: () =>
      new Promise<{ appearance: AppearanceConfig; pending: boolean }>((resolve) => {
        resolveHydration = resolve;
      }),
    onSet: (patch) => {
      const appearance = (patch as { appearance?: AppearanceConfig }).appearance;
      if (appearance) saved.push(appearance);
      return patch;
    },
  });

  renderAppearance();
  const toggle = (await screen.findByRole("switch", { name: "Chat bubbles" })) as HTMLButtonElement;
  assert.equal(toggle.disabled, true, "disabled before hydration completes");
  fireEvent.click(toggle);
  assert.equal(saved.length, 0, "clicking before hydration must not save defaults");

  resolveHydration({ appearance: customAppearance, pending: false });
  await waitFor(() => assert.equal(toggle.disabled, false));

  fireEvent.click(toggle);
  await waitFor(() => {
    assert.equal(saved.length, 1);
    assert.equal(saved[0]?.chatViewStyle, "cards");
    assert.equal(saved[0]?.mode, "dark");
    assert.equal(saved[0]?.uiFontSize, 16);
    assert.equal(saved[0]?.chatWidth, "wide");
  });
});

test("Chat bubbles save failures surface in SettingsSaveBanner with Retry and Dismiss", async () => {
  const saved: AppearanceConfig[] = [];
  let attempts = 0;
  installChatBubblesAppearanceIpc({
    onSet: (patch) => {
      attempts += 1;
      if (attempts === 1) return Promise.reject(new Error("Disk full"));
      const appearance = (patch as { appearance?: AppearanceConfig }).appearance;
      if (appearance) saved.push(appearance);
      return patch;
    },
  });

  renderAppearance();
  const toggle = (await screen.findByRole("switch", { name: "Chat bubbles" })) as HTMLButtonElement;
  await waitFor(() => assert.equal(toggle.disabled, false));

  fireEvent.click(toggle);
  await waitFor(() => assert.ok(document.querySelector('[role="alert"]')));
  const banner = screen.getByRole("alert");
  assert.match(banner.textContent ?? "", /Appearance changes are not saved/u);
  assert.match(banner.textContent ?? "", /Disk full/u);
  assert.ok(within(banner).getByRole("button", { name: "Dismiss" }));

  const retryButton = within(banner).getByRole("button", { name: "Retry" }) as HTMLButtonElement;
  await waitFor(() => assert.equal(retryButton.disabled, false));
  fireEvent.click(retryButton);
  await waitFor(() => {
    assert.equal(document.querySelector('[role="alert"]') === null, true);
    assert.equal(saved[saved.length - 1]?.chatViewStyle, "cards");
  });
});

test("Chat bubbles preserves native dark mode and high contrast when toggled", async () => {
  type NativeThemePayload = {
    themeSource: "system" | "light" | "dark";
    shouldUseDarkColors: boolean;
    shouldUseHighContrastColors?: boolean;
  };
  const nativeListener: { current: ((info: NativeThemePayload) => void) | null } = {
    current: null,
  };
  installChatBubblesAppearanceIpc({
    nativeTheme: {
      getInfo: async () => ({
        themeSource: "system",
        shouldUseDarkColors: true,
        shouldUseHighContrastColors: true,
      }),
      onChanged: (listener: (info: NativeThemePayload) => void) => {
        nativeListener.current = listener;
        return () => {
          nativeListener.current = null;
        };
      },
      setThemeSource: async () => undefined,
    },
  });

  const events: Array<{ scheme?: string; systemHighContrast?: boolean }> = [];
  const onAppearanceChange = (event: Event) => {
    const detail = (event as CustomEvent<{ scheme?: string; systemHighContrast?: boolean }>).detail;
    if (detail) events.push(detail);
  };
  window.addEventListener("aiden:appearance-changed", onAppearanceChange);

  try {
    renderAppearance();
    const toggle = (await screen.findByRole("switch", {
      name: "Chat bubbles",
    })) as HTMLButtonElement;
    await waitFor(() => assert.equal(toggle.disabled, false));

    fireEvent.click(toggle);
    await waitFor(() => {
      assert.ok(events.length > 0);
      const last = events[events.length - 1];
      assert.equal(last?.scheme, "dark");
      assert.equal(last?.systemHighContrast, true);
    });

    nativeListener.current?.({
      themeSource: "system",
      shouldUseDarkColors: false,
      shouldUseHighContrastColors: false,
    });
    await waitFor(() => {
      const last = events[events.length - 1];
      assert.equal(last?.scheme, "light");
      assert.equal(last?.systemHighContrast, false);
    });
  } finally {
    window.removeEventListener("aiden:appearance-changed", onAppearanceChange);
  }
});

function anchorScrollport(middle: number) {
  const port = document.createElement("div");
  port.style.overflowY = "auto";
  document.body.append(port);
  const original = HTMLElement.prototype.scrollIntoView;
  HTMLElement.prototype.scrollIntoView = function () {
    port.scrollTop = middle;
  };
  return {
    port,
    restore: () => {
      HTMLElement.prototype.scrollIntoView = original;
    },
  };
}

test("opening the experiments anchor glides the Chat bubbles row into view, or jumps under Reduce Motion", async () => {
  installChatBubblesAppearanceIpc();
  const frames = manualFrames();
  const { port, restore } = anchorScrollport(520);
  const anchored = (
    <TooltipProvider>
      <QueryClientProvider client={createBotTestQueryClient()}>
        <SettingsAnchorContext.Provider value={{ section: "experiments", request: 1 }}>
          <AppearanceSettings />
        </SettingsAnchorContext.Provider>
      </QueryClientProvider>
    </TooltipProvider>
  );
  try {
    render(anchored, { container: port });
    await act(async () => new Promise((resolve) => setTimeout(resolve, 0)));
    assert.equal(port.scrollTop, 0);
    for (let frame = 0; frame < 10 && frames.pending() > 0; frame += 1) frames.advance(60);
    assert.equal(port.scrollTop, 520);
    cleanup();

    port.scrollTop = 0;
    document.documentElement.dataset.reduceMotion = "true";
    render(anchored, { container: port });
    await act(async () => new Promise((resolve) => setTimeout(resolve, 0)));
    assert.equal(port.scrollTop, 520);
    assert.equal(frames.pending(), 0);
  } finally {
    delete document.documentElement.dataset.reduceMotion;
    frames.restore();
    restore();
    port.remove();
  }
});

test("Send behavior while busy shows the active submit and alternate busy-send shortcuts", async () => {
  let overrides = applyKeybindingMutation(undefined, {
    commandId: "composer.submitAlternate",
    binding: "Command+Shift+Return",
  });
  overrides = applyKeybindingMutation(overrides, {
    commandId: "composer.submit",
    binding: "Command+Return",
  });
  installBotTestIpc({
    "settings:getAppearanceState": () => ({
      appearance: { ...createDefaultAppearanceConfig(), mode: "system" },
      pending: false,
    }),
    "settings:previewAppearance": (appearance: unknown) => appearance,
    "settings:set": (patch: unknown) => patch,
    "bots:list": () => [],
    "shortcut:get": () => ({ overrides, effective: effectiveBindings(overrides), global: [] }),
  });
  const api = window.aidenAPI as unknown as Record<string, unknown>;
  api.nativeTheme = {
    getInfo: async () => ({ themeSource: "system", shouldUseDarkColors: false }),
    onChanged: () => () => undefined,
    setThemeSource: async () => undefined,
  };
  render(
    <TooltipProvider>
      <QueryClientProvider client={createBotTestQueryClient()}>
        <AppearanceSettings />
      </QueryClientProvider>
    </TooltipProvider>,
  );

  const submitLabel = prettyAccelerator("Command+Return");
  const alternateLabel = prettyAccelerator("Command+Shift+Return");
  await screen.findByText(
    `${submitLabel} and the Send button use this default while a response runs.`,
  );
  const infoTrigger = screen.getByRole("button", { name: "About send behavior while busy" });
  fireEvent.click(infoTrigger);
  await screen.findByText(`${alternateLabel} uses the other action. Steer accepts text only.`);
});

test("embedded LinksSettings failures route into AppearanceSettings sticky SettingsSaveBanner with Retry and Dismiss", async () => {
  let shouldFail = true;
  installBotTestIpc({
    "settings:getAppearanceState": () => ({
      appearance: { ...createDefaultAppearanceConfig(), mode: "system" },
      pending: false,
    }),
    "settings:previewAppearance": (appearance: unknown) => appearance,
    "settings:set": (patch: unknown) => patch,
    "bots:list": () => [],
    "browser:link-preference": () => "browser",
    "browser:set-link-preference": (value: unknown) => {
      if (shouldFail) throw new Error("IPC channel closed");
      return value;
    },
  });
  const api = window.aidenAPI as unknown as Record<string, unknown>;
  api.nativeTheme = {
    getInfo: async () => ({
      themeSource: "system",
      shouldUseDarkColors: false,
      shouldUseHighContrastColors: false,
    }),
    onChanged: () => () => undefined,
    setThemeSource: async () => undefined,
  };
  render(
    <TooltipProvider>
      <QueryClientProvider client={createBotTestQueryClient()}>
        <AppearanceSettings />
      </QueryClientProvider>
    </TooltipProvider>,
  );
  const trigger = await screen.findByRole("combobox", {
    name: "Open chat links in",
  });
  await waitFor(() => assert.match(trigger.textContent ?? "", /Aiden browser/u));

  fireEvent.click(trigger);
  fireEvent.click(await screen.findByRole("option", { name: "System browser" }));

  const alert = await screen.findByRole("alert");
  assert.match(alert.textContent ?? "", /Could not save Open chat links in\./u);
  assert.match(alert.textContent ?? "", /IPC channel closed/u);
  assert.ok(alert.closest("[data-settings-save-banner]"));
  assert.equal((trigger as HTMLButtonElement).disabled, false);

  shouldFail = false;
  fireEvent.click(screen.getByRole("button", { name: "Retry" }));
  await waitFor(() => assert.ok(screen.queryByRole("alert") === null));
  await waitFor(() => assert.match(trigger.textContent ?? "", /System browser/u));
});
