import { readFile, writeFile } from "node:fs/promises";
import path from "node:path";
import { expect, test, finishLmStudioOnboarding, chooseFolderlessWorkspace } from "../../../../tests/e2e/fixtures";

// This is an opt-in capture, not part of ordinary E2E. Run only in this lane's Cua Space.
const fixture = JSON.parse(await readFile(new URL("./core.json", import.meta.url), "utf8"));
const reference = process.env.RUNE_UI_REFERENCE;
if (!reference || !/^[a-f0-9]{40}$/u.test(reference)) throw new Error("RUNE_UI_REFERENCE must be an exact source commit");

for (const theme of fixture.themes as Array<"light" | "dark">) {
  test(`Round 0 reference ${theme}`, async ({ aiden }, testInfo) => {
    const { page } = aiden;
    const capture = async (name: string) => {
      await page.evaluate(async () => { await document.fonts.ready; });
      if (name.startsWith("chat")) await page.locator("textarea").blur();
      const viewport = await page.evaluate(() => [innerWidth, innerHeight]);
      await page.mouse.move(viewport[0] - 8, viewport[1] / 2);
      // Animation settling has a declared fixed virtual comparison time. No caret/region masks.
      await page.waitForTimeout(fixture.settledSeconds * 1000);
      const stem = testInfo.outputPath(name);
      await page.screenshot({ path: `${stem}.png`, scale: "css" });
      const measurements = await page.evaluate(() => {
        const bounds = (e: Element) => {
          const r = e.getBoundingClientRect(), s = getComputedStyle(e);
          return { x: r.x, y: r.y, width: r.width, height: r.height,
            font: s.fontFamily, size: s.fontSize, lineHeight: s.lineHeight, weight: s.fontWeight,
            color: s.color, background: s.backgroundColor, radius: s.borderRadius };
        };
        const visible = (e: Element) => {
          const r = e.getBoundingClientRect();
          if (r.width <= 0 || r.height <= 0 || r.right <= 0 || r.bottom <= 0 || r.left >= innerWidth || r.top >= innerHeight) return false;
          if (e.closest('[hidden], [inert], [aria-hidden="true"]')) return false;
          for (let node: Element | null = e; node; node = node.parentElement) {
            const s = getComputedStyle(node);
            if (s.display === "none" || s.visibility === "hidden" || s.visibility === "collapse" || Number(s.opacity) === 0) return false;
          }
          return true;
        };
        return {
          viewport: [innerWidth, innerHeight], scale: devicePixelRatio,
          fonts: document.fonts.status,
          pointer: { state: "rest", x: innerWidth - 8, y: innerHeight / 2 },
          textEntryFocused: document.activeElement?.tagName === "TEXTAREA",
          textMetrics: Array.from(document.querySelectorAll('[data-user-message-bubble], [data-user-message-bubble] .user-message-fold, [role="region"][aria-label="Conversation"] p'))
            .filter(visible).map(e => ({ text: e.textContent, ...bounds(e) })),
          anchors: Array.from(document.querySelectorAll('textarea, aside, h1, h2, [role="dialog"], [role="navigation"], [data-sidebar], [class*="composer-shell"]'))
            .filter(visible).map(e => ({ tag: e.tagName, name: e.getAttribute("aria-label"), text: e.tagName === "TEXTAREA" ? null : e.textContent?.slice(0, 120), ...bounds(e) })),
          controls: Array.from(document.querySelectorAll('button, input, textarea, [role="button"], [role="radio"]'))
            .filter(visible).map(e => ({ role: e.getAttribute("role") ?? e.tagName.toLowerCase(), name: e.getAttribute("aria-label") ?? e.textContent?.trim(), disabled: e.hasAttribute("disabled"), ...bounds(e) })),
        };
      });
      if (name.startsWith("chat")) {
        // Independent fixture oracle: Environment was never opened in this journey.
        // Its closed offscreen aside appeared in the original broken metadata.
        expect(measurements.anchors.map(item => item.name)).not.toContain("Environment work surface");
        expect(measurements.anchors.map(item => item.text)).not.toContain("Tools");
        expect(measurements.controls.map(item => item.name)).toContain("Send message");
      }
      await writeFile(`${stem}.json`, JSON.stringify({ reference, fixture: fixture.id, theme, platform: process.platform,
        caveat: "Linux Electron; Mac font/chrome and motion acceptance remain open", ...measurements }, null, 2));
      await writeFile(`${stem}.aria.txt`, await page.locator("body").ariaSnapshot());
    };
    await aiden.app.evaluate(({ BrowserWindow }, size) => { BrowserWindow.getAllWindows()[0].setContentSize(size[0], size[1]); }, fixture.viewport);
    await page.evaluate(async (mode) => {
      const ipc = (window as unknown as { aidenAPI: { ipc: { invoke(c: string, a?: unknown): Promise<unknown> } } }).aidenAPI.ipc;
      const appearance = await ipc.invoke("settings:getAppearance") as Record<string, unknown>;
      await ipc.invoke("settings:set", { appearance: { ...appearance, mode, reduceMotion: "on" } });
    }, theme);
    await expect(page.locator('section[aria-label="Set up Aiden"]')).toBeVisible();
    await capture("onboarding");
    await finishLmStudioOnboarding(page);
    await chooseFolderlessWorkspace(page, fixture.workspace);
    const reply = aiden.lmStudio.enqueueStreamedReply!(fixture.prompt);
    reply.push(fixture.reply); reply.finish();
    const composer = page.locator("textarea");
    await composer.fill(fixture.prompt);
    await page.getByRole("button", { name: "Send message", exact: true }).click();
    await expect(page.getByText(fixture.reply, { exact: true })).toBeVisible();
    await composer.fill(fixture.draft);
    await capture("chat");
    await aiden.app.evaluate(({ BrowserWindow }, size) => { BrowserWindow.getAllWindows()[0].setContentSize(size[0], size[1]); }, fixture.minimum);
    await capture("chat-minimum");
    await aiden.app.evaluate(({ BrowserWindow }, size) => { BrowserWindow.getAllWindows()[0].setContentSize(size[0], size[1]); }, fixture.viewport);
    const showSidebar = page.getByRole("button", { name: "Show sidebar", exact: true });
    if (await showSidebar.isVisible()) await showSidebar.click();
    await page.getByRole("button", { name: "Settings", exact: true }).click();
    await expect(page.getByRole("navigation", { name: "Settings" })).toBeVisible();
    await page.getByRole("navigation", { name: "Settings" }).getByRole("button", { name: "Providers", exact: true }).click();
    await capture("providers");
    // Keep output paths in the test report for the Space artifact copy.
    await testInfo.attach("capture-index", { body: JSON.stringify({ reference, fixture: fixture.id, theme, directory: path.basename(testInfo.outputDir) }), contentType: "application/json" });
  });
}
