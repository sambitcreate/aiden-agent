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
    "settings:getAppearanceState": () => ({ appearance: defaults, pending: false }),
    "settings:previewAppearance": (appearance: unknown) => appearance,
    "settings:set": (patch: unknown) => {
      const appearance = (patch as { appearance?: AppearanceConfig }).appearance;
      if (appearance) saved.push(appearance);
      return { appearance: appearance ?? defaults };
    },
  });

  render(<ExperimentsSettings />);

  const toggle = await screen.findByRole("switch", { name: "Chat bubbles" });
  await waitFor(() => assert.equal((toggle as HTMLButtonElement).disabled, false));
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

test("Chat bubbles experiment blocks toggles until hydrated so persisted AppearanceConfig is never clobbered", async () => {
  const saved: AppearanceConfig[] = [];
  let resolveHydration!: (value: { appearance: AppearanceConfig; pending: boolean }) => void;
  const customAppearance: AppearanceConfig = {
    ...createDefaultAppearanceConfig(),
    mode: "dark",
    uiFontSize: 16,
    chatWidth: "wide",
  };
  installBotTestIpc({
    "settings:getAppearanceState": () =>
      new Promise<{ appearance: AppearanceConfig; pending: boolean }>((resolve) => {
        resolveHydration = resolve;
      }),
    "settings:previewAppearance": (appearance: unknown) => appearance,
    "settings:set": (patch: unknown) => {
      const appearance = (patch as { appearance?: AppearanceConfig }).appearance;
      if (appearance) saved.push(appearance);
      return { appearance: appearance ?? customAppearance };
    },
  });

  render(<ExperimentsSettings />);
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

test("Chat bubbles experiment preserves native dark mode and high contrast when toggled", async () => {
  const defaults = createDefaultAppearanceConfig();
  installBotTestIpc({
    "settings:getAppearanceState": () => ({ appearance: defaults, pending: false }),
    "settings:previewAppearance": (appearance: unknown) => appearance,
    "settings:set": (patch: unknown) => {
      const appearance = (patch as { appearance?: AppearanceConfig }).appearance;
      return { appearance: appearance ?? defaults };
    },
  });
  type NativeThemePayload = {
    themeSource: "system" | "light" | "dark";
    shouldUseDarkColors: boolean;
    shouldUseHighContrastColors?: boolean;
  };
  const nativeListener: { current: ((info: NativeThemePayload) => void) | null } = {
    current: null,
  };
  const api = window.aidenAPI as unknown as Record<string, unknown>;
  api.nativeTheme = {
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
  };

  const events: Array<{ scheme?: string; systemHighContrast?: boolean }> = [];
  const onAppearanceChange = (event: Event) => {
    const detail = (event as CustomEvent<{ scheme?: string; systemHighContrast?: boolean }>).detail;
    if (detail) events.push(detail);
  };
  window.addEventListener("aiden:appearance-changed", onAppearanceChange);

  try {
    render(<ExperimentsSettings />);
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

    // Native theme change reconciles and re-applies the active config.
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

test("Chat bubbles experiment recovers via Retry when initial appearance hydration rejects", async () => {
  const saved: AppearanceConfig[] = [];
  const persisted: AppearanceConfig = {
    ...createDefaultAppearanceConfig(),
    mode: "dark",
    uiFontSize: 16,
    chatWidth: "wide",
  };
  let attempts = 0;
  installBotTestIpc({
    "settings:getAppearanceState": () => {
      attempts += 1;
      if (attempts === 1) return Promise.reject(new Error("Transient IPC read failure"));
      return { appearance: persisted, pending: false };
    },
    "settings:previewAppearance": (appearance: unknown) => appearance,
    "settings:set": (patch: unknown) => {
      const appearance = (patch as { appearance?: AppearanceConfig }).appearance;
      if (appearance) saved.push(appearance);
      return { appearance: appearance ?? persisted };
    },
  });

  render(<ExperimentsSettings />);
  const toggle = (await screen.findByRole("switch", { name: "Chat bubbles" })) as HTMLButtonElement;
  const retryButton = await screen.findByRole("button", { name: "Retry" });
  assert.equal(toggle.disabled, true, "keeps switch disabled while hydration has failed");
  fireEvent.click(toggle);
  assert.equal(saved.length, 0, "does not overwrite persisted appearance from unhydrated state");

  fireEvent.click(retryButton);
  await waitFor(() => {
    assert.equal(toggle.disabled, false);
    assert.equal(screen.queryByRole("alert"), null);
  });

  fireEvent.click(toggle);
  await waitFor(() => {
    assert.equal(saved.length, 1);
    assert.equal(saved[0]?.chatViewStyle, "cards");
    assert.equal(saved[0]?.mode, "dark");
    assert.equal(saved[0]?.uiFontSize, 16);
    assert.equal(saved[0]?.chatWidth, "wide");
  });
});

test("Chat bubbles experiment falls back safely when nativeTheme.getInfo rejects during hydration", async () => {
  const saved: AppearanceConfig[] = [];
  const persisted: AppearanceConfig = {
    ...createDefaultAppearanceConfig(),
    mode: "light",
    uiFontSize: 15,
    chatWidth: "narrow",
  };
  installBotTestIpc({
    "settings:getAppearanceState": () => ({ appearance: persisted, pending: false }),
    "settings:previewAppearance": (appearance: unknown) => appearance,
    "settings:set": (patch: unknown) => {
      const appearance = (patch as { appearance?: AppearanceConfig }).appearance;
      if (appearance) saved.push(appearance);
      return { appearance: appearance ?? persisted };
    },
  });
  const api = window.aidenAPI as unknown as Record<string, unknown>;
  api.nativeTheme = {
    getInfo: async () => {
      throw new Error("nativeTheme unavailable");
    },
    onChanged: () => () => undefined,
  };

  render(<ExperimentsSettings />);
  const toggle = (await screen.findByRole("switch", { name: "Chat bubbles" })) as HTMLButtonElement;
  await waitFor(() => assert.equal(toggle.disabled, false));
  assert.equal(screen.queryByRole("alert"), null);

  fireEvent.click(toggle);
  await waitFor(() => {
    assert.equal(saved.length, 1);
    assert.equal(saved[0]?.chatViewStyle, "cards");
    assert.equal(saved[0]?.uiFontSize, 15);
    assert.equal(saved[0]?.chatWidth, "narrow");
  });
});
