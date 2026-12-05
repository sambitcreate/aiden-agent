// Save toasts, error frames and text edits end to end (design mode v2 Phase
// 4b, Task 12). The workspace is a copy of tests/fixtures/design-live-app:
// its shared footer (src/App.tsx) is on every route, `/probe?throw=render`
// throws from a known line, `/probe?forge=errors` floods the canvas with
// forged messages, `/broken-500` answers 500 while `broken-500.flag` exists,
// and `/crash-server` stops the dev server with a last line of output.

import { readFile, rm, writeFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";
import type { Locator, Page, TestInfo } from "@playwright/test";
import { auditAccessibility } from "./axe-gate";
import {
  frameGroup,
  inside,
  LIVE_OFF,
  openLiveChat,
  over,
  placeFrames,
  press,
  rootApp,
  seedFixture,
  shoot,
} from "./design-live-helpers";
import {
  designCanvas,
  previewAppearance,
  setDisplayWidth,
  setWindowWidth,
} from "./design-mode-helpers";
import { expect, test, waitForToastsToClear, type AidenE2e } from "./fixtures";

const FIXTURE = fileURLToPath(new URL("../fixtures/design-live-app/", import.meta.url));

const live = test.extend({
  appArgs: async ({ workspaceSeed: _seed }, use) => {
    // gVisor (the Cua Space) kills Chromium's seccomp-filtered renderer as soon
    // as a Vite + React page runs (3a's environment note). Test-only.
    await use(process.platform === "linux" ? ["--disable-seccomp-filter-sandbox"] : []);
  },
});

live.use({ workspaceSeed: true });

const toastWith = (page: Page, text: string | RegExp) =>
  page.locator("[data-sonner-toast]").filter({ hasText: text });
const errorCard = (page: Page, title: string, heading: string) =>
  frameGroup(page, title).getByRole("group", { name: heading });
const chipList = (page: Page) => page.getByRole("list", { name: "Design elements for Aiden" });
const inspectButton = (page: Page) =>
  designCanvas(page).getByRole("button", { name: "Inspect", exact: true });
const popover = (page: Page) => page.getByRole("dialog", { name: /^Inspector, / });
const statusChip = (page: Page) => page.getByRole("button", { name: /^Live app:/u });

function modelSaw(requests: Array<{ body: unknown }>, text: string): boolean {
  return requests.some((request) => JSON.stringify(request.body ?? "").includes(text));
}

/** Aiden's canvas_read answer, as text. */
async function canvasRead(aiden: AidenE2e, prompt: string): Promise<string> {
  const composer = aiden.page.locator("textarea").first();
  const scenario = aiden.lmStudio.enqueueToolScenario!({
    prompt,
    calls: [{ name: "canvas_read", arguments: {} }],
    finalText: "Read the canvas.",
  });
  await composer.fill(prompt);
  await composer.press("Enter");
  await expect.poll(() => scenario.completed, { timeout: 30_000 }).toBe(true);
  expect(scenario.error).toBeUndefined();
  const content = scenario.results[0]?.content;
  return typeof content === "string" ? content : JSON.stringify(content);
}

/** One fake-model turn that runs these tool calls. */
async function turn(
  aiden: AidenE2e,
  prompt: string,
  calls: Array<{ name: string; arguments: Record<string, unknown> }>,
): Promise<void> {
  const composer = aiden.page.locator("textarea").first();
  const scenario = aiden.lmStudio.enqueueToolScenario!({ prompt, calls, finalText: "Done." });
  await composer.fill(prompt);
  await composer.press("Enter");
  await expect.poll(() => scenario.completed, { timeout: 30_000 }).toBe(true);
  expect(scenario.error).toBeUndefined();
}

async function enter(page: Page, title: string): Promise<void> {
  await frameGroup(page, title).dblclick();
  await expect(frameGroup(page, title).locator("iframe[data-app-frame-id]")).not.toHaveAttribute(
    "inert",
    /.*/u,
  );
}

async function clickAt(
  page: Page,
  point: { x: number; y: number },
  modifiers: Array<"Shift"> = [],
): Promise<void> {
  await page.mouse.move(point.x, point.y);
  for (const key of modifiers) await page.keyboard.down(key);
  await page.mouse.click(point.x, point.y);
  for (const key of modifiers) await page.keyboard.up(key);
}

/** Inspect on, then a click on the element opens its popover. */
async function inspectAt(page: Page, title: string, selector: string): Promise<Locator> {
  if ((await inspectButton(page).getAttribute("aria-pressed")) !== "true")
    await inspectButton(page).click();
  await expect(inspectButton(page)).toHaveAttribute("aria-pressed", "true");
  await clickAt(page, await over(page, title, selector));
  const dialog = popover(page);
  await expect(dialog).toBeVisible({ timeout: 10_000 });
  return dialog;
}

/** The fixture's line that throws on Break (1-based). */
async function throwLine(): Promise<number> {
  const lines = (
    await readFile(new URL("../fixtures/design-live-app/src/Probe.tsx", import.meta.url), "utf8")
  ).split("\n");
  const index = lines.findIndex((line) => line.includes("// probe-throw-line"));
  expect(index).toBeGreaterThan(0);
  return index + 1;
}

/** The window at 1440 (`shoot`), plus a close-up of one frame, in light and dark: the canvas is zoomed out. */
async function shootWithFrame(
  page: Page,
  testInfo: TestInfo,
  name: string,
  title: string,
): Promise<void> {
  await shoot(page, testInfo, name);
  for (const scheme of ["light", "dark"] as const) {
    await previewAppearance(page, scheme);
    await expect(page.locator("html")).toHaveAttribute("data-appearance-scheme", scheme);
    await frameGroup(page, title).screenshot({
      path: testInfo.outputPath(`frame-${name}-${scheme}.png`),
      animations: "disabled",
    });
  }
  await previewAppearance(page, null);
}

/** Holds the window "unfocused" for the dots' clear, so they stay until let go. */
async function holdDots(page: Page, held: boolean): Promise<void> {
  await page.evaluate((hold) => {
    const doc = document as Document & { __realHasFocus?: () => boolean };
    doc.__realHasFocus ??= doc.hasFocus.bind(doc);
    doc.hasFocus = hold ? () => false : doc.__realHasFocus;
  }, held);
}

live(
  "saves say which frames updated: Aiden's edit names its file, the person's counts frames, Show fits them, and dots clear once seen; off with live apps off",
  async ({ aiden }, testInfo) => {
    live.slow();
    const { page, workspaceDir } = aiden;
    await seedFixture(workspaceDir, FIXTURE);
    await openLiveChat(aiden);
    await placeFrames(
      aiden,
      [
        { title: "Home", route: "/" },
        { title: "Pricing", route: "/pricing" },
      ],
      "Feedback test: put home and pricing on the canvas.",
      0.5,
    );
    await expect(inside(page, "Home").locator("#site-footer")).toHaveText("Made with the fixture", {
      timeout: 30_000,
    });
    await expect(inside(page, "Pricing").locator("#site-footer")).toHaveText(
      "Made with the fixture",
      { timeout: 30_000 },
    );
    await waitForToastsToClear(page);

    // A. Aiden edits the shared footer: its file name, both frames, and a dot on each.
    await holdDots(page, true);
    // The toast is on screen for a few seconds from the save, so it is watched for from before the turn and
    // Show is pressed as soon as it is seen: on a loaded machine the turn's end, the page's update or the
    // screenshots can each outlast it.
    const ownToast = toastWith(page, "App.tsx saved · 2 frames updated");
    const toastSeen = expect(ownToast).toBeVisible({ timeout: 45_000 });
    void toastSeen.catch(() => undefined);
    await turn(aiden, "Feedback test: warm up the footer.", [
      {
        name: "edit_file",
        arguments: {
          path: "src/App.tsx",
          old_string: "Made with the fixture",
          new_string: "Made with care",
        },
      },
    ]);
    await toastSeen;
    await ownToast.getByRole("button", { name: "Show" }).click();
    await expect(inside(page, "Home").locator("#site-footer")).toHaveText("Made with care", {
      timeout: 15_000,
    });
    await expect(designCanvas(page).locator("[data-updated-dot]")).toHaveCount(2);
    for (const title of ["Home", "Pricing"])
      await expect(frameGroup(page, title)).toBeInViewport({ ratio: 0.5 });
    await shootWithFrame(page, testInfo, "feedback-save-toast-dots", "Home");
    // Seen: once the window has focus, both dots go.
    await holdDots(page, false);
    await expect(designCanvas(page).locator("[data-updated-dot]")).toHaveCount(0, {
      timeout: 5_000,
    });
    await waitForToastsToClear(page);

    // B. The person's own save: both frames load the stylesheet, and the toast names no file.
    const css = path.join(workspaceDir, "src", "pricing.css");
    await writeFile(css, `${await readFile(css, "utf8")}\n#site-footer { color: #3b6cf6; }\n`);
    const personToast = toastWith(page, "Updated 2 frames");
    await expect(personToast).toBeVisible({ timeout: 10_000 });
    await expect(personToast).not.toContainText(".css");
    await waitForToastsToClear(page);

    // J. With live apps off: a save shows no toast, and there's no Inspect (so no Edit text).
    const offPage = await aiden.relaunch(undefined, LIVE_OFF);
    await setDisplayWidth(aiden.app, 1440);
    await setWindowWidth(aiden.app, offPage, 1440);
    await expect(frameGroup(offPage, "Home").getByText("Live apps are off")).toBeVisible({
      timeout: 20_000,
    });
    await expect(inspectButton(offPage)).toHaveCount(0);
    await writeFile(css, `${await readFile(css, "utf8")}\n#site-footer { color: #1a1c1e; }\n`);
    await offPage.waitForTimeout(3_000);
    await expect(toastWith(offPage, /frames? updated|Updated \d/u)).toHaveCount(0);
  },
);

live(
  "a thrown error shows its card and source; Fix with Aiden, Edit text and Inspect hand Aiden all three kinds; the fix clears it",
  async ({ aiden }, testInfo) => {
    live.slow();
    const { page, workspaceDir, lmStudio } = aiden;
    const line = await throwLine();
    await seedFixture(workspaceDir, FIXTURE);
    await openLiveChat(aiden);
    await placeFrames(
      aiden,
      [
        { title: "Home", route: "/" },
        { title: "Probe", route: "/probe?throw=render" },
      ],
      "Feedback test: put home and the probe on the canvas.",
      0.5,
    );
    await expect(inside(page, "Probe").locator("#break")).toBeVisible({ timeout: 30_000 });
    await expect(inside(page, "Home").locator("#tagline")).toBeVisible({ timeout: 30_000 });
    await waitForToastsToClear(page);

    // C. Break throws while rendering: the card shows the message and the mapped line.
    await enter(page, "Probe");
    await press(inside(page, "Probe").locator("#break"));
    const card = errorCard(page, "Probe", "Error in this page");
    await expect(card).toBeVisible({ timeout: 10_000 });
    await expect(card).toContainText("Probe render failed");
    await expect(card).toContainText(`src/Probe.tsx:${line}`, { timeout: 10_000 });
    await expect(card).toContainText("Reported by the page.");
    await shootWithFrame(page, testInfo, "feedback-page-error-card", "Probe");
    // K. The card passes axe.
    expect(
      await auditAccessibility(page, {
        surface: "App frame error card",
        include: "[data-app-frame-error]",
      }),
    ).toEqual([]);

    // canvas_read lists the error, with the data note.
    const withError = await canvasRead(aiden, "Feedback test: read the canvas with the error.");
    expect(withError).toContain("Probe render failed");
    expect(withError).toContain(`src/Probe.tsx:${line}`);
    expect(withError).toContain("aboutErrors");

    // I. The minimap tints the erroring frame only.
    await page.locator(".studio-canvas").focus();
    await page.keyboard.press("m");
    const minimap = page.locator(".react-flow__minimap");
    await expect(minimap).toBeVisible();
    await expect(minimap.locator(".design-minimap-error")).toHaveCount(1);
    await shoot(page, testInfo, "feedback-minimap-tint");
    await page.keyboard.press("m");
    await expect(minimap).toHaveCount(0);

    // Fix with Aiden adds an error chip.
    await card.getByRole("button", { name: "Fix with Aiden" }).click();
    await expect(chipList(page).getByRole("listitem")).toHaveCount(1);
    await expect(chipList(page).getByRole("listitem").first()).toContainText(/^Error on /u);

    // H. Edit text on the tagline: Enter commits, the chip names the route, and the page shows its own words again.
    const dialog = await inspectAt(page, "Home", "#tagline");
    await dialog.getByRole("button", { name: "Edit text" }).click();
    await expect(dialog).toHaveCount(0);
    await expect(inspectButton(page)).toHaveAttribute("aria-pressed", "false");
    await expect
      .poll(
        () =>
          inside(page, "Home")
            .locator("#tagline")
            .evaluate((element) => (element as HTMLElement).isContentEditable),
        { timeout: 10_000 },
      )
      .toBe(true);
    await page.keyboard.press("ControlOrMeta+a");
    await page.keyboard.type("Ship sooner with the fixture");
    await expect(inside(page, "Home").locator("#tagline")).toHaveText(
      "Ship sooner with the fixture",
    );
    await shootWithFrame(page, testInfo, "feedback-edit-text", "Home");
    await page.keyboard.press("Enter");
    await expect(chipList(page).getByRole("listitem").filter({ hasText: "Text on /" })).toHaveCount(
      1,
      { timeout: 10_000 },
    );
    await expect(inside(page, "Home").locator("#tagline")).toHaveText(
      "Ship faster with the fixture",
    );
    await expect(inside(page, "Home").locator("#tagline")).not.toHaveAttribute(
      "contenteditable",
      /.*/u,
    );

    // An element chip too: the row has all three kinds.
    await (
      await inspectAt(page, "Home", "#home-title")
    )
      .getByRole("button", { name: "Ask Aiden" })
      .click();
    await expect(chipList(page).getByRole("listitem")).toHaveCount(3);
    await page.keyboard.press("Escape");
    if ((await inspectButton(page).getAttribute("aria-pressed")) === "true")
      await inspectButton(page).click();
    await waitForToastsToClear(page);
    await shoot(page, testInfo, "feedback-chips-three-kinds");
    expect(
      await auditAccessibility(page, {
        surface: "Element chips, three kinds",
        include: '[aria-label="Design elements for Aiden"]',
      }),
    ).toEqual([]);

    // Sending gives Aiden the error with its source and the text change.
    const composer = page.locator("textarea").first();
    await composer.fill("fix it");
    await composer.press("Enter");
    await expect
      .poll(() => modelSaw(lmStudio.requests, "attached-design-elements"), { timeout: 30_000 })
      .toBe(true);
    expect(modelSaw(lmStudio.requests, "Probe render failed")).toBe(true);
    expect(modelSaw(lmStudio.requests, `src/Probe.tsx:${line}`)).toBe(true);
    expect(modelSaw(lmStudio.requests, "Ship sooner with the fixture")).toBe(true);
    await expect(chipList(page)).toHaveCount(0);

    // D. The fix: after HMR the card clears, and canvas_read lists no error.
    const probe = path.join(workspaceDir, "src", "Probe.tsx");
    const source = await readFile(probe, "utf8");
    await writeFile(
      probe,
      source.replace(
        'throw new Error("Probe render failed"); // probe-throw-line',
        'return <p id="fixed">Fixed</p>;',
      ),
    );
    await expect(card).toHaveCount(0, { timeout: 15_000 });
    await page.waitForTimeout(1_000);
    const fixed = await canvasRead(aiden, "Feedback test: read the canvas after the fix.");
    expect(fixed).not.toContain("Probe render failed");
    expect(fixed).not.toContain("aboutErrors");

    // An HMR after the text edit still updates the tagline: React's nodes are the page's own again.
    const home = path.join(workspaceDir, "src", "Home.tsx");
    await writeFile(
      home,
      (await readFile(home, "utf8")).replace(
        "Ship faster with the fixture",
        "Ship calmer with the fixture",
      ),
    );
    await expect(inside(page, "Home").locator("#tagline")).toHaveText(
      "Ship calmer with the fixture",
      { timeout: 15_000 },
    );

    // A text edit on the counter (`Count {count}`) leaves it counting.
    const counterDialog = await inspectAt(page, "Home", "#counter");
    await counterDialog.getByRole("button", { name: "Edit text" }).click();
    await expect
      .poll(
        () =>
          inside(page, "Home")
            .locator("#counter")
            .evaluate((element) => (element as HTMLElement).isContentEditable),
        { timeout: 10_000 },
      )
      .toBe(true);
    await page.keyboard.press("ControlOrMeta+a");
    await page.keyboard.type("Total 0");
    await page.keyboard.press("Enter");
    await expect(chipList(page).getByRole("listitem").filter({ hasText: "Text on /" })).toHaveCount(
      1,
      { timeout: 10_000 },
    );
    await expect(inside(page, "Home").locator("#counter")).toHaveText("Count 0");
    await enter(page, "Home");
    await press(inside(page, "Home").locator("#counter"));
    await expect(inside(page, "Home").locator("#counter")).toHaveText("Count 1");
  },
);

live(
  "a crashed dev server shows its last output; the status chip's Fix with Aiden adds one server chip; Retry clears the cards",
  async ({ aiden }, testInfo) => {
    live.slow();
    const { page, workspaceDir } = aiden;
    await seedFixture(workspaceDir, FIXTURE);
    const { chatId, app } = await openLiveChat(aiden);
    await placeFrames(
      aiden,
      [
        { title: "Home", route: "/" },
        { title: "Pricing", route: "/pricing" },
      ],
      "Feedback test: put home and pricing on the canvas.",
      0.5,
    );
    await expect(inside(page, "Home").locator("#home-title")).toBeVisible({ timeout: 30_000 });
    await waitForToastsToClear(page);

    // E. The server stops itself after two lines of output.
    await fetch(`${app.origin}/crash-server`).catch(() => undefined);
    await expect
      .poll(async () => (await rootApp(page, chatId))?.phase, { timeout: 20_000 })
      .toBe("crashed");
    for (const title of ["Home", "Pricing"])
      await expect(errorCard(page, title, "The app's dev server stopped")).toBeVisible({
        timeout: 10_000,
      });
    const output = errorCard(page, "Home", "The app's dev server stopped").getByRole("region", {
      name: "Last output",
    });
    await expect(output).toContainText("the fixture server stopped on purpose", {
      timeout: 10_000,
    });
    await waitForToastsToClear(page);
    await shootWithFrame(page, testInfo, "feedback-server-card", "Home");

    await statusChip(page).click();
    const menu = page.getByRole("menu");
    await menu.getByRole("menuitem", { name: "Fix with Aiden" }).click();
    await expect(chipList(page).getByRole("listitem")).toHaveCount(1);
    await expect(chipList(page).getByRole("listitem").first()).toContainText("App server stopped");

    await errorCard(page, "Home", "The app's dev server stopped")
      .getByRole("button", { name: "Retry" })
      .click();
    await expect
      .poll(async () => (await rootApp(page, chatId))?.phase, { timeout: 90_000 })
      .toBe("running");
    for (const title of ["Home", "Pricing"])
      await expect(errorCard(page, title, "The app's dev server stopped")).toHaveCount(0, {
        timeout: 30_000,
      });
    await expect(inside(page, "Home").locator("#home-title")).toBeVisible({ timeout: 30_000 });
  },
);

live(
  "a hostile page's flood shows one clean line, no source, no forged load card or chip, and the canvas keeps answering",
  async ({ aiden }) => {
    live.slow();
    const { page, workspaceDir } = aiden;
    await seedFixture(workspaceDir, FIXTURE);
    await openLiveChat(aiden);
    await placeFrames(
      aiden,
      [{ title: "Forge", route: "/probe?forge=errors" }],
      "Feedback test: put the forging probe on the canvas.",
      0.5,
    );
    await expect(inside(page, "Forge").getByRole("heading", { name: "Probe" })).toBeVisible({
      timeout: 30_000,
    });

    // F. The short message, as one line of text with its bidi controls gone; the 1 MB one never shows.
    const card = errorCard(page, "Forge", "Error in this page");
    await expect(card).toBeVisible({ timeout: 10_000 });
    const message = card.getByText(/Forged.*failure/u);
    await expect(message).toBeVisible();
    const text = (await message.textContent()) ?? "";
    expect(text).not.toContain("\n");
    expect(text).not.toMatch(/[‪-‮⁦-⁩]/u);
    expect(text.length).toBeLessThanOrEqual(500);
    await page.waitForTimeout(1_000);
    await expect(card).not.toContainText(".env");
    await expect(card).not.toContainText("EEEE");
    // The forged load-failed and the unasked edit-end do nothing.
    await expect(errorCard(page, "Forge", "The page didn't load")).toHaveCount(0);
    await expect(chipList(page)).toHaveCount(0);

    // Still answering: the canvas fits, and canvas_read gives the message under aboutErrors.
    await designCanvas(page).getByRole("button", { name: "Fit to screen" }).click();
    await expect(frameGroup(page, "Forge")).toBeInViewport();
    const read = await canvasRead(aiden, "Feedback test: read the forged canvas.");
    expect(read).toContain("aboutErrors");
    expect(read).toContain("failure");
    expect(read).not.toContain(".env");
  },
);

live(
  "a route that answers 500 shows the load card past its error page; Reload after the fix clears it",
  async ({ aiden }, testInfo) => {
    live.slow();
    const { page, workspaceDir } = aiden;
    await seedFixture(workspaceDir, FIXTURE);
    const flag = path.join(workspaceDir, "broken-500.flag");
    await writeFile(flag, "");
    await openLiveChat(aiden);
    await placeFrames(
      aiden,
      [{ title: "Broken", route: "/broken-500" }],
      "Feedback test: put the broken route on the canvas.",
      0.5,
    );

    // G. The card says what main saw, and the error document's own load doesn't clear it.
    const card = errorCard(page, "Broken", "The page didn't load");
    await expect(card).toBeVisible({ timeout: 30_000 });
    await expect(card).toContainText("The app answered 500 for /broken-500.");
    await page.waitForTimeout(2_000);
    await expect(card).toBeVisible();
    await waitForToastsToClear(page);
    await shootWithFrame(page, testInfo, "feedback-load-card", "Broken");

    await rm(flag);
    await card.getByRole("button", { name: "Reload" }).click();
    await expect(card).toHaveCount(0, { timeout: 15_000 });
    // Without the flag the SPA fallback serves the app, which draws home for an unknown path.
    await expect(inside(page, "Broken").locator("#home-title")).toBeVisible({ timeout: 15_000 });
  },
);
