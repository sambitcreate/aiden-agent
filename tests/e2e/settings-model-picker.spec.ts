import {
  E2E_MODEL_DISPLAY_NAME,
  expect,
  expectSquircleButtons,
  finishLmStudioOnboarding,
  test,
} from "./fixtures";

const SETTINGS_SECTIONS = [
  "Models & Providers",
  "Subagents",
  "Memory",
  "Skills & Connectors",
  "Web & Media",
  "Voice & Speech",
  "Approvals & Automation",
  ...(process.platform === "darwin" ? (["Devices & Bots"] as const) : (["Bots"] as const)),
  "Connections",
  "Preferences",
  "Experiments",
  "Storage & About",
] as const;

async function assertRenderedSettingsDestination(
  page: Parameters<typeof finishLmStudioOnboarding>[0],
  section: (typeof SETTINGS_SECTIONS)[number],
): Promise<void> {
  switch (section) {
    case "Models & Providers":
      await expect(
        page.getByRole("heading", { level: 1, name: "Models & Providers", exact: true }),
      ).toBeVisible();
      await expect(page.getByRole("button", { name: "Connect another AI" })).toBeVisible();
      await page.getByRole("tab", { name: "Agent Slider", exact: true }).click();
      // Onboarding seeded the slider, so the editor shows its preview.
      await expect(page.getByRole("slider", { name: "Agent Slider" })).toBeVisible();
      await page.getByRole("tab", { name: "Providers", exact: true }).click();
      return;
    case "Subagents":
      await expect(
        page.getByRole("heading", { level: 1, name: "Subagents", exact: true }),
      ).toBeVisible();
      return;
    case "Memory":
      await expect(
        page.getByRole("heading", { level: 1, name: "Memory", exact: true }),
      ).toBeVisible();
      return;
    case "Skills & Connectors":
      await expect(
        page.getByRole("heading", { level: 1, name: "Skills & Connectors", exact: true }),
      ).toBeVisible();
      await expect(
        page.getByRole("heading", { level: 2, name: "Skills", exact: true }),
      ).toBeVisible();
      await page.getByRole("tab", { name: "Connectors", exact: true }).click();
      await expect(
        page.getByRole("heading", { level: 2, name: "Connectors", exact: true }),
      ).toBeVisible();
      await expect(page.getByRole("searchbox", { name: "Search connectors" })).toBeVisible();
      return;
    case "Web & Media":
      await expect(
        page.getByRole("heading", { level: 1, name: "Web & Media", exact: true }),
      ).toBeVisible();
      await expect(
        page.getByRole("heading", { level: 2, name: "Web Search", exact: true }),
      ).toBeVisible();
      return;
    case "Connections":
      await expect(
        page.getByRole("heading", { level: 1, name: "Connections", exact: true }),
      ).toBeVisible();
      await expect(
        page.getByRole("button", { name: "Connect a device", exact: true }),
      ).toBeVisible();
      await expect(
        page.getByRole("heading", {
          level: 2,
          name: process.platform === "darwin" ? "This Mac" : "This computer",
          exact: true,
        }),
      ).toBeVisible();
      await expect(
        page.getByRole("switch", { name: "Enable Aiden Remote Access" }),
      ).toHaveAttribute("data-state", "unchecked");
      await expect(
        page
          .getByRole("group")
          .filter({ has: page.getByRole("switch", { name: "Enable Aiden Remote Access" }) })
          .getByText("Off", { exact: true }),
      ).toBeVisible();
      return;
    case "Approvals & Automation":
      await expect(
        page.getByRole("heading", { level: 1, name: "Approvals & Automation", exact: true }),
      ).toBeVisible();
      await page.getByRole("tab", { name: "Scheduled tasks", exact: true }).click();
      await expect(
        page.getByRole("heading", { level: 1, name: "Approvals & Automation", exact: true }),
      ).toBeVisible();
      return;
    case "Bots":
      await expect(
        page.getByRole("heading", { level: 1, name: "Bots", exact: true }),
      ).toBeVisible();
      await expect(page.getByRole("tablist", { name: "Bots" })).toHaveCount(0);
      return;
    case "Devices & Bots":
      await expect(
        page.getByRole("heading", { level: 1, name: "Devices & Bots", exact: true }),
      ).toBeVisible();
      await expect(page.getByRole("tab", { name: "Computer Use", exact: true })).toHaveAttribute(
        "aria-selected",
        "true",
      );
      await page.getByRole("tab", { name: "Bots", exact: true }).click();
      await expect(
        page.getByRole("heading", { level: 1, name: "Devices & Bots", exact: true }),
      ).toBeVisible();
      if (process.arch === "arm64") {
        await page.getByRole("tab", { name: "Bot computers", exact: true }).click();
        await expect(
          page.getByRole("heading", { level: 1, name: "Devices & Bots", exact: true }),
        ).toBeVisible();
      }
      return;
    case "Voice & Speech":
      await expect(
        page.getByRole("heading", { level: 2, name: "Use your voice", exact: true }),
      ).toBeVisible();
      await page.getByRole("tab", { name: "Aiden Live", exact: true }).click();
      await expect(
        page.getByRole("heading", { level: 1, name: "Voice & Speech", exact: true }),
      ).toBeVisible();
      await expect(page.getByText("Beta", { exact: true })).toBeVisible();
      return;
    case "Preferences":
      await expect(
        page.getByRole("heading", { level: 1, name: "Preferences", exact: true }),
      ).toBeVisible();
      await page.getByRole("tab", { name: "Keyboard shortcuts", exact: true }).click();
      await expect(
        page.getByRole("heading", { level: 1, name: "Preferences", exact: true }),
      ).toBeVisible();
      await page.getByRole("tab", { name: "Appearance", exact: true }).click();
      return;
    case "Experiments":
      await expect(
        page.getByRole("heading", { level: 1, name: "Experiments", exact: true }),
      ).toBeVisible();
      await expect(page.getByRole("switch", { name: "Chat bubbles" })).toBeVisible();
      return;
    case "Storage & About":
      await expect(
        page.getByRole("heading", { level: 1, name: "Storage & About", exact: true }),
      ).toBeVisible();
      await page.getByRole("tab", { name: "About", exact: true }).click();
      await expect(
        page.getByRole("heading", { level: 1, name: "Storage & About", exact: true }),
      ).toBeVisible();
  }
}

test("every Settings destination renders and a one-model local inventory stays usable", async ({
  aiden,
}) => {
  const { page } = aiden;
  await finishLmStudioOnboarding(page);

  if (process.platform === "linux") {
    await expect(page.getByRole("button", { name: "Bots", exact: true })).toBeVisible();
  }

  const modelTrigger = page.getByRole("button", { name: /^Selected model:/u });
  await page.getByRole("button", { name: "Settings", exact: true }).click();
  const settingsNavigation = page.getByRole("navigation", { name: "Settings" });
  const settingsSearch = page.getByRole("combobox", { name: "Search settings" });
  await expect(settingsSearch).toBeVisible();

  await settingsSearch.fill("not-a-real-settings-section");
  await expect(page.getByText(/No settings match “not-a-real-settings-section”/u)).toBeVisible();
  await settingsSearch.press("Escape");
  await expect(settingsSearch).toHaveValue("");
  await expect(
    settingsNavigation.getByRole("button", { name: "Models & Providers", exact: true }),
  ).toBeVisible();
  if (process.platform === "linux") {
    await expect(
      settingsNavigation.getByRole("button", { name: "Devices & Bots", exact: true }),
    ).toHaveCount(0);
  }

  for (const section of SETTINGS_SECTIONS) {
    const destination = settingsNavigation.getByRole("button", { name: section, exact: true });
    await destination.click();
    await expect(destination).toHaveAttribute("aria-current", "page");
    await assertRenderedSettingsDestination(page, section);
    await expectSquircleButtons(page);
    if (section === "Preferences") {
      const light = page.locator('.appearance-mode-preview-light [data-preview-scheme="light"]');
      const dark = page.locator('.appearance-mode-preview-dark [data-preview-scheme="dark"]');
      const colors = async () => [
        await light.evaluate((el) => getComputedStyle(el).backgroundColor),
        await dark.evaluate((el) => getComputedStyle(el).backgroundColor),
      ];
      const assertRestingPreviews = async () => {
        await page.getByRole("heading", { level: 1, name: "Preferences", exact: true }).click();
        for (const preview of await page
          .locator(".appearance-mode-preview, .appearance-mode-scene")
          .all()) {
          const bounds = await preview.boundingBox();
          expect(bounds?.width).toBeGreaterThan(40);
          expect(bounds?.height).toBeGreaterThan(40);
        }
        const selected = page.locator(
          '.appearance-mode-option[aria-checked="true"] .appearance-mode-option-label',
        );
        await expect(selected).toHaveCount(1);
        const selectedFill = await selected.evaluate((el) => getComputedStyle(el).backgroundColor);
        expect(selectedFill).not.toBe("rgba(0, 0, 0, 0)");
        for (const label of await page
          .locator('.appearance-mode-option[aria-checked="false"] .appearance-mode-option-label')
          .all()) {
          expect(await label.evaluate((el) => getComputedStyle(el).backgroundColor)).not.toBe(
            selectedFill,
          );
        }
      };
      await assertRestingPreviews();
      const before = await colors();
      expect(before[0]).not.toBe(before[1]);
      await page.locator(".appearance-mode-option").filter({ hasText: "Dark" }).click();
      await expect(page.locator("html")).toHaveClass(/dark/u);
      await expectSquircleButtons(page);
      expect(await colors()).toEqual(before);
      await assertRestingPreviews();
      await page.locator(".appearance-mode-option").filter({ hasText: "Light" }).click();
      await expect(page.locator("html")).not.toHaveClass(/dark/u);
      await expectSquircleButtons(page);
      expect(await colors()).toEqual(before);
      await assertRestingPreviews();
    }
    if (section === "Web & Media") {
      await expect(page.getByText("Current search setup", { exact: true })).toBeVisible();
      await expect(page.getByRole("radiogroup", { name: "Web Search routing policy" })).toHaveCount(
        0,
      );

      const routingOptions = page.getByRole("button", { name: /Routing options/u });
      await expect(routingOptions).toHaveAttribute("aria-expanded", "false");
      await routingOptions.click();
      await expect(
        page.getByRole("radiogroup", { name: "Web Search routing policy" }),
      ).toBeVisible();
      await routingOptions.click();
      await expect(page.getByRole("radiogroup", { name: "Web Search routing policy" })).toHaveCount(
        0,
      );

      const browseProviders = page.getByRole("button", { name: /Browse providers/u });
      await browseProviders.click();
      await expect(
        page.getByRole("heading", { level: 1, name: "Browse providers", exact: true }),
      ).toBeFocused();
      const exaProvider = page.getByRole("button", { name: /^Exa/u });
      await exaProvider.click();
      await expect(page.getByRole("heading", { level: 1, name: "Exa", exact: true })).toBeFocused();
      await page.getByRole("button", { name: "All providers", exact: true }).click();
      await expect(exaProvider).toBeFocused();
      await page.getByRole("button", { name: "Back to Web Search", exact: true }).click();
      await expect(browseProviders).toBeFocused();
    }
  }

  if (process.platform === "linux") {
    await settingsNavigation
      .getByRole("button", { name: "Models & Providers", exact: true })
      .click();
    await expect(
      page.getByRole("button", { name: "Refresh Apple Foundation Models status" }),
    ).toHaveCount(0);

    await settingsNavigation.getByRole("button", { name: "Preferences", exact: true }).click();
    await expect(page.getByText("Dock icon", { exact: true })).toHaveCount(0);

    await settingsNavigation.getByRole("button", { name: "Voice & Speech", exact: true }).click();
    await expect(page.getByText("Accessibility access", { exact: true })).toHaveCount(0);
    await page.getByRole("combobox", { name: "Voice provider" }).click();
    await page.getByRole("option", { name: "On this computer · Private", exact: true }).click();
    // Linux dictation pastes through a detected key tool, with a method the person can change.
    await expect(page.getByRole("combobox", { name: "Dictation paste method" })).toBeVisible();
    await expect(page.getByText("Paste tool", { exact: true })).toBeVisible();

    // The development fixture disables global shortcuts; setup must honor that policy.
    await expect(page.getByRole("combobox", { name: "Dictation shortcut behavior" })).toHaveCount(
      0,
    );
    await expect(
      page.getByText("Press the global dictation shortcut once to start and again to stop.", {
        exact: true,
      }),
    ).toBeVisible();

    await settingsNavigation.getByRole("button", { name: "Storage & About", exact: true }).click();
    await page.getByRole("tab", { name: "About", exact: true }).click();
    await expect(page.getByRole("link", { name: "Open releases", exact: true })).toBeVisible();
  }

  const providers = settingsNavigation.getByRole("button", {
    name: "Models & Providers",
    exact: true,
  });
  await providers.click();
  const lmStudioRow = page
    .getByText("LM Studio (local)", { exact: true })
    .locator("xpath=ancestor::div[.//button[normalize-space()='Manage']][1]");
  const configure = lmStudioRow.getByRole("button", {
    name: "Manage LM Studio (local)",
    exact: true,
  });
  await configure.click();
  const providerDialog = page.getByRole("dialog", { name: "Configure LM Studio (local)" });
  await expect(
    providerDialog.getByRole("group", { name: "Base URL" }).locator("input"),
  ).toHaveValue(aiden.lmStudio.baseUrl);
  await expect(providerDialog.getByText("No authentication", { exact: true })).toBeVisible();
  await expect(providerDialog.locator('input[type="password"]')).toHaveCount(0);
  await expect(providerDialog.getByRole("button", { name: "Discover models" })).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(providerDialog).toBeHidden();
  await expect(configure).toBeFocused();

  await page.getByRole("button", { name: "Back to app" }).click();
  await expect(modelTrigger).toBeVisible();

  await modelTrigger.click();
  const otherModels = page.getByRole("button", { name: /^Other models…/u });
  await otherModels.press("Enter");
  const filter = page.getByRole("combobox", { name: "Chat model" });
  await expect(filter).toBeFocused();
  await filter.fill("this-model-does-not-exist");
  await expect(page.getByText("No models found.", { exact: true })).toBeVisible();
  // Escape steps back to the slider, then closes the popover.
  await filter.press("Escape");
  await expect(filter).toBeHidden();
  await page.keyboard.press("Escape");
  await expect(modelTrigger).toBeFocused();

  await modelTrigger.click();
  await otherModels.press("Enter");
  const options = page.locator("[cmdk-item]");
  await expect(options).toHaveCount(1);
  await expect(options.first()).toContainText(E2E_MODEL_DISPLAY_NAME);
  await expect(filter).toBeFocused();
  await expect(options.first()).toHaveAttribute("data-selected", "true");
  await filter.press("Enter");
  await expect(modelTrigger).toHaveAttribute(
    "aria-label",
    new RegExp(
      `^Selected model: ${E2E_MODEL_DISPLAY_NAME}(, .+ on the Agent Slider)?\\. Choose a model\\.$`,
      "u",
    ),
  );

  await page.getByRole("button", { name: "Settings", exact: true }).click();
  const appearance = settingsNavigation.getByRole("button", { name: "Preferences", exact: true });
  await appearance.click();
  const dark = page.getByRole("radio", { name: "Dark", exact: true });
  await dark.click();
  await expect(dark).toHaveAttribute("aria-checked", "true");
  await providers.click();
  await appearance.click();
  await expect(page.getByRole("radio", { name: "Dark", exact: true })).toHaveAttribute(
    "aria-checked",
    "true",
  );
});
