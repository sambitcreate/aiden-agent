import { writeFile } from "node:fs/promises";
import { expect, test, skipBotsOnboardingStep, type AidenE2e } from "../../../../tests/e2e/fixtures";

// Opt-in reference journey. Production renderer, isolated profile, synthetic loopback model.
// Fault injection is explicitly labelled and never presented as storage/network acceptance.
const reference = process.env.RUNE_UI_REFERENCE;
if (reference !== "f7dc35c01b4c1e3d88a878d4f099cebaa6aca4cc") throw new Error("Exact frozen f7 reference required");
test.use({ portableConfigSeed: "empty" });

async function intercept(aiden: AidenE2e, channel: string, mode: "hold-error" | "empty-models" | "restore") {
  await aiden.app.evaluate(({ ipcMain }, input) => {
    type Handler = (...args: unknown[]) => unknown;
    const main = ipcMain as unknown as { _invokeHandlers: Map<string, Handler> };
    const state = globalThis as unknown as { runeOnboardingOriginals?: Map<string, Handler>; runeOnboardingRelease?: () => void };
    const originals = state.runeOnboardingOriginals ??= new Map();
    if (!originals.has(input.channel)) {
      const original = main._invokeHandlers.get(input.channel);
      if (!original) throw new Error(`Missing handler ${input.channel}`);
      originals.set(input.channel, original);
    }
    ipcMain.removeHandler(input.channel);
    if (input.mode === "restore") {
      ipcMain.handle(input.channel, originals.get(input.channel)!);
    } else if (input.mode === "empty-models") {
      ipcMain.handle(input.channel, () => ({ ok: true, modelCount: 0, models: [], modelMetadata: {} }));
    } else {
      ipcMain.handle(input.channel, () => new Promise((_resolve, reject) => {
        state.runeOnboardingRelease = () => reject(new Error("Synthetic profile save failure"));
      }));
    }
  }, { channel, mode });
}

for (const theme of ["light", "dark"] as const) {
  test(`onboarding reference ${theme}`, async ({ aiden }, testInfo) => {
    let page = aiden.page;
    const onboarding = () => page.locator('section[aria-label="Set up Aiden"]');
    const next = () => onboarding().getByRole("button", { name: /^Next/u });
    const resize = async (size: number[]) => aiden.app.evaluate(({ BrowserWindow }, value) => {
      BrowserWindow.getAllWindows()[0].setContentSize(value[0], value[1]);
    }, size);
    await resize([1200, 800]);
    await page.evaluate(async mode => {
      const ipc = (window as unknown as { aidenAPI: { ipc: { invoke(c: string, a?: unknown): Promise<unknown> } } }).aidenAPI.ipc;
      const appearance = await ipc.invoke("settings:getAppearance") as Record<string, unknown>;
      await ipc.invoke("settings:set", { appearance: { ...appearance, mode, reduceMotion: "on" } });
    }, theme);
    await page.emulateMedia({ reducedMotion: "reduce" });
    const capture = async (state: string, fault: string | null = null) => {
      await page.evaluate(async () => { await document.fonts.ready; });
      await page.mouse.move(1192, 400);
      await page.waitForTimeout(300);
      const stem = testInfo.outputPath(state);
      await page.screenshot({ path: `${stem}.png`, scale: "css" });
      await writeFile(`${stem}.aria.txt`, await page.locator("body").ariaSnapshot());
      const measurements = await page.evaluate(() => {
        const visible = (e: Element) => {
          const r = e.getBoundingClientRect();
          return r.width > 0 && r.height > 0 && r.right > 0 && r.bottom > 0 && r.left < innerWidth && r.top < innerHeight && !e.closest('[hidden], [inert], [aria-hidden="true"]') && getComputedStyle(e).visibility !== "hidden";
        };
        const bounds = (e: Element) => {
          const r = e.getBoundingClientRect(), s = getComputedStyle(e);
          return { tag: e.tagName, label: e.getAttribute("aria-label"), text: e.textContent?.trim().slice(0, 140), x: r.x, y: r.y, width: r.width, height: r.height, font: s.fontFamily, size: s.fontSize, lineHeight: s.lineHeight, weight: s.fontWeight, color: s.color, background: s.backgroundColor, radius: s.borderRadius, disabled: e.hasAttribute("disabled") };
        };
        return { viewport: [innerWidth, innerHeight], scale: devicePixelRatio, fonts: document.fonts.status, focused: document.activeElement?.getAttribute("aria-label") ?? document.activeElement?.getAttribute("placeholder") ?? document.activeElement?.textContent?.trim(), anchors: Array.from(document.querySelectorAll('section[aria-label="Set up Aiden"], h2, header, footer, input, button, [role="dialog"], [role="alert"]')).filter(visible).map(bounds) };
      });
      await writeFile(`${stem}.json`, JSON.stringify({ reference, theme, state, fault, reducedMotion: true, platform: process.platform, caveat: "Linux Electron; normal motion, macOS chrome/font, VoiceOver and IME remain unmeasured", ...measurements }, null, 2));
    };
    await expect(onboarding()).toBeVisible();
    await expect(next()).toBeDisabled();
    await capture("profile-empty");
    const name = () => onboarding().getByPlaceholder("Your name");
    await name().fill("Avery");
    await name().focus();
    await capture("profile-filled-focus");
    await resize([720, 560]);
    await capture("profile-minimum");
    await resize([1200, 800]);
    await intercept(aiden, "profile:setName", "hold-error");
    await name().press("Enter");
    await expect(name()).toBeDisabled();
    await capture("profile-saving", "Held profile:setName response");
    await aiden.app.evaluate(() => (globalThis as unknown as { runeOnboardingRelease: () => void }).runeOnboardingRelease());
    await expect(page.getByText(/Synthetic profile save failure/u).first()).toBeVisible();
    await expect(onboarding().getByRole("heading", { name: "What should Aiden call you?" })).toBeVisible();
    await capture("profile-error", "Rejected profile:setName response");
    await intercept(aiden, "profile:setName", "restore");
    await name().press("Enter");
    await expect(onboarding().getByRole("heading", { name: "Connect your AI" })).toBeVisible();
    await expect(next()).toBeDisabled();
    await expect(next()).toHaveAccessibleDescription("Sign in with ChatGPT to continue, or choose another connection.");
    await expect(page.getByText(/Synthetic profile save failure/u).first()).toBeHidden();
    await capture("provider-unconnected");
    await onboarding().getByRole("button", { name: "Back", exact: true }).click();
    await expect(name()).toHaveValue("Avery");
    await capture("profile-back");
    await next().click();
    // Relaunch is real isolated persistence, before completion and before any provider was admitted.
    page = await aiden.relaunch();
    await resize([1200, 800]);
    await expect(onboarding().getByRole("heading", { name: "Connect your AI" })).toBeVisible();
    await capture("provider-resume");
    await onboarding().getByRole("button", { name: /^Other Custom Provider /u }).click();
    const custom = page.getByRole("dialog", { name: "Configure Custom Provider" });
    await expect(custom).toBeVisible();
    await custom.getByRole("button", { name: "Save", exact: true }).click();
    await expect(custom.getByText("Discover models and choose an available default before continuing.")).toBeVisible();
    await capture("provider-custom-error");
    await custom.getByRole("button", { name: "Cancel", exact: true }).click();
    await expect(custom).toBeHidden();
    await capture("provider-custom-cancel");
    await onboarding().getByRole("button", { name: /^Other ways/u }).click();
    await capture("provider-expanded");
    await onboarding().getByRole("button", { name: "Google Add your API key" }).click();
    const keySetup = page.getByRole("dialog", { name: "Set up Google" });
    await expect(keySetup).toBeVisible();
    await keySetup.getByRole("button", { name: "Gemini API key" }).click();
    await expect(keySetup.locator('input[type="password"]')).toBeVisible();
    await capture("provider-secret-prompt");
    await keySetup.getByRole("button", { name: "Cancel", exact: true }).click();
    await expect(keySetup).toBeHidden();
    await expect(onboarding().getByRole("heading", { name: "Connect your AI" })).toBeVisible();
    await capture("provider-auth-cancel");
    const local = onboarding().getByRole("button", { name: /LM Studio.*Use models running in LM Studio/u });
    await local.focus();
    await local.press("Space");
    await expect(local).toHaveAttribute("aria-pressed", "true");
    await intercept(aiden, "providers:test", "empty-models");
    await next().click();
    await expect(onboarding().getByText("Endpoint reached, but no chat models were found. Load one in the server, then try again.")).toBeVisible();
    await capture("provider-no-models", "Empty providers:test result");
    await intercept(aiden, "providers:test", "restore");
    await onboarding().getByRole("button", { name: "Skip provider" }).click();
    await skipBotsOnboardingStep(onboarding());
    await capture("tour-skipped");
    await resize([720, 560]);
    await capture("tour-minimum");
    await resize([1200, 800]);
    // A transient skip does not persist provider readiness or finish the wizard.
    page = await aiden.relaunch();
    await expect(onboarding().getByRole("heading", { name: "Connect your AI" })).toBeVisible();
    await capture("provider-resume-after-skip");
    await onboarding().getByRole("button", { name: /LM Studio.*Use models running in LM Studio/u }).click();
    await next().click();
    await skipBotsOnboardingStep(onboarding());
    await expect(page.getByText("LM Studio (local) added.", { exact: true })).toBeHidden();
    await capture("tour-ready");
    await onboarding().getByRole("button", { name: "Start using Aiden" }).click();
    await expect(onboarding()).toBeHidden();
    await expect(page.getByRole("button", { name: "Choose a workspace" })).toHaveText("No workspace");
    await capture("workspace-unselected");
    await page.getByRole("button", { name: "Choose a workspace" }).click();
    await capture("workspace-picker");
    await page.keyboard.press("Escape");
    await capture("workspace-cancel");
    page = await aiden.relaunch();
    await expect(onboarding()).toHaveCount(0);
    await expect(page.getByRole("button", { name: /^Selected model: .+\. Choose a model\.$/u })).toBeVisible();
    await capture("completed-resume");
  });
}
