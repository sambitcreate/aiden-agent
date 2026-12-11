import { installBotTestIpc } from "../../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { ExperimentsSettings } from "./experiments-settings";
import { createDefaultAppearanceConfig, type AppearanceConfig } from "../../shared/appearance";

afterEach(() => {
  cleanup();
  localStorage.clear();
});

test("Chat bubbles experiment defaults off and toggles chatViewStyle between cards and classic", async () => {
  const saved: AppearanceConfig[] = [];
  const defaults = createDefaultAppearanceConfig();
  installBotTestIpc({
    "settings:get": () => ({ appearance: defaults }),
    "settings:previewAppearance": (appearance: unknown) => appearance,
    "settings:set": (patch: unknown) => {
      const appearance = (patch as { appearance?: AppearanceConfig }).appearance;
      if (appearance) saved.push(appearance);
      return { appearance: appearance ?? defaults };
    },
  });

  render(<ExperimentsSettings />);

  const toggle = await screen.findByRole("switch", { name: "Chat bubbles" });
  assert.equal(toggle.getAttribute("aria-checked"), "false");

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

test("Chat bubbles experiment preserves native dark mode and high contrast when toggled", async () => {
  const defaults = createDefaultAppearanceConfig();
  installBotTestIpc({
    "settings:get": () => ({ appearance: defaults }),
    "settings:previewAppearance": (appearance: unknown) => appearance,
    "settings:set": (patch: unknown) => {
      const appearance = (patch as { appearance?: AppearanceConfig }).appearance;
      return { appearance: appearance ?? defaults };
    },
  });
  const api = window.aidenAPI as unknown as Record<string, unknown>;
  api.nativeTheme = {
    getInfo: async () => ({
      themeSource: "system",
      shouldUseDarkColors: true,
      shouldUseHighContrastColors: true,
    }),
    onChanged: () => () => undefined,
  };

  const events: Array<{ scheme?: string; systemHighContrast?: boolean }> = [];
  const onAppearanceChange = (event: Event) => {
    const detail = (event as CustomEvent<{ scheme?: string; systemHighContrast?: boolean }>).detail;
    if (detail) events.push(detail);
  };
  window.addEventListener("aiden:appearance-changed", onAppearanceChange);

  try {
    render(<ExperimentsSettings />);
    const toggle = await screen.findByRole("switch", { name: "Chat bubbles" });
    // Wait a tick for nativeTheme.getInfo hydration before toggling.
    await new Promise((resolve) => setTimeout(resolve, 10));

    fireEvent.click(toggle);
    await waitFor(() => {
      assert.ok(events.length > 0);
      const last = events[events.length - 1];
      assert.equal(last?.scheme, "dark");
      assert.equal(last?.systemHighContrast, true);
    });
  } finally {
    window.removeEventListener("aiden:appearance-changed", onAppearanceChange);
  }
});
