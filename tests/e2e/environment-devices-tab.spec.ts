import { expect, finishLmStudioOnboarding, test } from "./fixtures";

test.describe("Device tool", () => {
  test.use({ workspaceSeed: true, appEnvironment: { AIDEN_EXPERIMENTAL_DEVICES: "1" } });

  test("stays unavailable off macOS even when the flag is set", async ({ aiden }) => {
    test.skip(process.platform === "darwin", "covered by the macOS test below");
    await finishLmStudioOnboarding(aiden.page);
    await aiden.page.locator("[data-environment-toggle]").click();
    const tools = aiden.page.getByRole("complementary", { name: "Environment work surface" });
    await tools.getByRole("button", { name: "More tools…", exact: true }).click();
    await expect(tools.getByRole("button", { name: "Device", exact: true })).toHaveCount(0);
    await expect(aiden.page.locator("#environment-devices-panel")).toHaveCount(0);
  });

  test("opens from the launcher, supports keyboard tab navigation, and respects the kill switch", async ({
    aiden,
  }) => {
    test.skip(process.platform !== "darwin", "iOS Simulator devices are macOS-only");
    let page = aiden.page;
    await finishLmStudioOnboarding(page);
    // Commit a saved chat so relaunch reopens the same chat and restores its Environment tabs.
    const composer = page.locator("textarea");
    await composer.fill("Remember the Device tool in this saved chat.");
    await composer.press("Enter");
    await expect(page.locator("[data-chat-title-menu]")).toBeVisible();
    await expect(page.getByRole("button", { name: "Stop generating" })).toBeHidden();
    // The onboarding toast can cover the tab strip and pause on hover.
    await page.mouse.move(1, 1);
    await expect(page.locator("[data-sonner-toast]")).toHaveCount(0);
    const tools = () => page.getByRole("complementary", { name: "Environment work surface" });
    const tab = (name: string) =>
      tools()
        .getByRole("tablist", { name: "Environment views" })
        .getByRole("tab", { name, exact: true });
    await page.locator("[data-environment-toggle]").click();
    await tools().getByRole("button", { name: "More tools…", exact: true }).click();
    await tools().getByRole("button", { name: "Device", exact: true }).click();
    for (const width of [900, 560]) {
      await aiden.app.evaluate(
        ({ BrowserWindow }, width) => BrowserWindow.getAllWindows()[0].setSize(width, 800),
        width,
      );
      await tools().getByRole("button", { name: "New workspace tab" }).click();
      await expect(tab("New tab")).toBeFocused();
      await page.keyboard.press("ArrowLeft");
      await expect(tab("Device")).toBeFocused();
      const devicesPanel = page.locator("#environment-devices-panel");
      await expect(devicesPanel).toBeVisible();
      await expect(
        devicesPanel.getByRole("button", { name: "Set up simulator streaming" }),
      ).toBeEnabled();
      await expect(devicesPanel).toContainText("node-datachannel");
    }
    page = await aiden.relaunch();
    await expect(tools()).toBeVisible();
    await expect(tab("Device")).toHaveAttribute("aria-selected", "true");
    await expect(page.locator("#environment-devices-panel")).toBeVisible();

    page = await aiden.relaunch(undefined, { AIDEN_EXPERIMENTAL_DEVICES: "0" });
    await expect(tools()).toBeVisible();
    await expect(tab("Device")).toHaveCount(0);
    await expect(page.locator("#environment-devices-panel")).toHaveCount(0);
    await expect(tab("New tab")).toHaveAttribute("aria-selected", "true");
  });
});
