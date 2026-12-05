// The Styles frame end to end (design mode v2 Phase 5b, Task 13). The
// workspace is a copy of tests/fixtures/design-live-app. Where a case says so,
// the copy gets tests/fixtures/design-live-app/design-md/DESIGN.styles.md as
// its root DESIGN.md (light and dark primaries, an accent, a generic, a
// missing and a hostile font family, one radius, one spacing, a component
// with an unresolved reference, two prose sections and a `motion` key).
// Case C reads 5a's /tokens route's root CSS variables; case D seeds root CSS
// variables that only exist while the page runs (`seedRuntimeRootStyle`). Aiden's calls come from the fake model; the
// person's gestures are pressed from the keyboard where the frame needs it.
//
// Screenshots: set AIDEN_DESIGN_SCREENSHOTS to a folder, and each shot is
// saved there at 1440 wide in light and dark (`1440-styles-*-{light,dark}.png`,
// plus a close-up of the frame where it helps).

import { mkdir, readFile, symlink, writeFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";
import type { Locator, Page } from "@playwright/test";
import { auditAccessibility } from "./axe-gate";
import {
  appIframe,
  chatIdFor,
  editDesignMd,
  inside,
  LIVE_OFF,
  openLiveChat,
  placeFrames,
  removeDesignMd,
  rootApp,
  runCard,
  savedCanvas,
  seedDesignMd,
  seedFixture,
  seedRuntimeRootStyle,
  type SavedFrame,
} from "./design-live-helpers";
import {
  chooseWorkspace,
  designCanvas,
  previewAppearance,
  sendFirstMessage,
  setDisplayWidth,
  setWindowWidth,
  typeSlashCommand,
  WORKSPACE_NAME,
} from "./design-mode-helpers";
import {
  expect,
  finishLmStudioOnboarding,
  REPOSITORY_ROOT,
  test,
  waitForToastsToClear,
  type AidenE2e,
} from "./fixtures";

const FIXTURE = fileURLToPath(new URL("../fixtures/design-live-app/", import.meta.url));
const SHOTS = process.env.AIDEN_DESIGN_SCREENSHOTS?.trim();
const mod = process.platform === "darwin" ? "Meta" : "Control";

const live = test.extend({
  appArgs: async ({ workspaceSeed: _seed }, use) => {
    // gVisor (the Cua Space) kills Chromium's seccomp-filtered renderer as soon
    // as a Vite + React page runs (3a's environment note). Test-only.
    await use(process.platform === "linux" ? ["--disable-seccomp-filter-sandbox"] : []);
  },
});

live.use({ workspaceSeed: true });

type Ipc = { aidenAPI: { ipc: { invoke<T>(channel: string, ...args: unknown[]): Promise<T> } } };
type Frame = SavedFrame & { w?: number; h?: number };

const escapeRegExp = (text: string) => text.replace(/[.*+?^${}()|[\]\\]/gu, "\\$&");
const stylesRegion = (page: Page) =>
  designCanvas(page).getByRole("region", { name: /^Styles for /u });
const nodeOf = (page: Page, id: string) =>
  designCanvas(page).locator(`.react-flow__node[data-id="${id}"]`);
const addButton = (page: Page) =>
  designCanvas(page).getByRole("button", { name: "Add", exact: true });
const fit = (page: Page) =>
  designCanvas(page).getByRole("button", { name: "Fit to screen" }).click();
/** A token item in the frame: a button named "Change <token>, <value>" (S242). */
const item = (scope: Locator, token: string) =>
  scope.getByRole("button", { name: new RegExp(`^Change ${escapeRegExp(token)}(,|$)`, "u") });
const chipList = (page: Page) => page.getByRole("list", { name: "Design elements for Aiden" });
const chipOf = (page: Page, kind: "token" | "draft") =>
  chipList(page).locator(`[data-chip-kind="${kind}"]`);
const announced = (page: Page, text: string | RegExp) =>
  page.getByRole("status").filter({ hasText: text });
const draftButton = (page: Page) =>
  stylesRegion(page).getByRole("button", { name: "Draft DESIGN.md", exact: true });
/** Draft DESIGN.md as drawn: a button only inside the entered frame (S242), so outside it is checked by its text. */
const draftText = (scope: Locator) => scope.getByText("Draft DESIGN.md", { exact: true });
/** The alpha of a computed `rgb()`/`rgba()` colour (1 when it has none). */
const alphaOf = (colour: string) => {
  const parts =
    /rgba?\(([^)]*)\)/u
      .exec(colour)?.[1]
      ?.split(/[\s,/]+/u)
      .filter(Boolean) ?? [];
  return parts.length >= 4 ? Number(parts[3]) : 1;
};
const composer = (page: Page) => page.locator("textarea").first();

/** The Styles frames in the saved canvas, in document order. */
async function stylesFrames(userDataDir: string): Promise<Frame[]> {
  return ((await savedCanvas(userDataDir))?.frames ?? []).filter(
    (frame) => frame.kind === "styles",
  ) as Frame[];
}

/** Add ▸ Styles frame (or, with several apps, the submenu's item matching `choose`); resolves with the new frame's id, fitted. */
async function addStylesFrame(aiden: AidenE2e, choose?: RegExp): Promise<string> {
  const { page, userDataDir } = aiden;
  const before = new Set((await stylesFrames(userDataDir)).map((frame) => frame.id));
  await addButton(page).click();
  // One app: the item places at once. Several: the same name opens the submenu.
  await page.getByRole("menuitem", { name: "Styles frame", exact: true }).click();
  if (choose) await page.getByRole("menuitem", { name: choose }).click();
  let id: string | undefined;
  await expect
    .poll(
      async () =>
        (id = (await stylesFrames(userDataDir)).find((frame) => !before.has(frame.id))?.id),
      { timeout: 15_000 },
    )
    .toBeTruthy();
  await expect(nodeOf(page, id!)).toBeVisible();
  await fit(page);
  return id!;
}

/** Selects the frame, then Enter enters it: focus moves to its first section (S242). */
async function enterStyles(page: Page, id: string): Promise<void> {
  await nodeOf(page, id).click();
  await designCanvas(page).focus();
  await page.keyboard.press("Enter");
  await expect(stylesRegion(page).locator(":focus")).toHaveCount(1);
}

/** The accessible name of the focused element, as far as the page can say it. */
const focusedName = (page: Page) =>
  page.evaluate(() => {
    const element = document.activeElement;
    return element?.getAttribute("aria-label") ?? element?.textContent ?? "";
  });

/** Inside the entered frame, arrows through the focused section until the item for `token` has focus. */
async function arrowTo(page: Page, token: string): Promise<void> {
  const wanted = new RegExp(`^Change ${escapeRegExp(token)}(,|$)`, "u");
  for (let step = 0; step < 12 && !wanted.test(await focusedName(page)); step += 1) {
    const was = await focusedName(page);
    await page.keyboard.press("ArrowRight");
    // The Light and Dark columns may run down rather than across.
    if ((await focusedName(page)) === was) await page.keyboard.press("ArrowDown");
  }
  expect(await focusedName(page)).toMatch(wanted);
}

type RowFacts = {
  text: string;
  elements: Array<{
    tag: string;
    w: string;
    h: string;
    radius: string;
    background: string;
    family: string;
  }>;
};

/**
 * What one item's row draws: the largest box around the item that holds no
 * other item, with every element's computed size, radius, fill and family.
 */
function rowFacts(button: Locator): Promise<RowFacts> {
  return button.evaluate((element) => {
    const label = (node: Element) => node.getAttribute("aria-label") ?? node.textContent ?? "";
    const items = (node: Element) =>
      [...node.querySelectorAll("button")].filter((entry) => label(entry).startsWith("Change "))
        .length;
    let row: Element = element;
    while (row.parentElement && items(row.parentElement) <= 1) row = row.parentElement;
    const all = [row, ...row.querySelectorAll("*")];
    return {
      text: row.textContent ?? "",
      elements: all.map((node) => {
        const style = getComputedStyle(node);
        return {
          tag: node.tagName.toLowerCase(),
          w: style.width,
          h: style.height,
          radius: style.borderTopLeftRadius,
          background: style.backgroundColor,
          family: style.fontFamily,
        };
      }),
    };
  });
}

/** One fake-model turn that runs these tool calls; resolves with each call's result as text. */
async function turn(
  aiden: AidenE2e,
  prompt: string,
  calls: Array<{ name: string; arguments: Record<string, unknown> }>,
): Promise<string[]> {
  const scenario = aiden.lmStudio.enqueueToolScenario!({ prompt, calls, finalText: "Done." });
  await composer(aiden.page).fill(prompt);
  await composer(aiden.page).press("Enter");
  await expect.poll(() => scenario.completed, { timeout: 60_000 }).toBe(true);
  expect(scenario.error).toBeUndefined();
  return scenario.results.map((result) =>
    typeof result.content === "string" ? result.content : JSON.stringify(result.content),
  );
}

/** Every string in the model requests whose text holds `prompt`, joined: what the model was sent for that turn. */
function sentWith(requests: Array<{ body: unknown }>, prompt: string): string {
  const texts: string[] = [];
  const collect = (value: unknown, into: string[]) => {
    if (typeof value === "string") into.push(value);
    else if (Array.isArray(value)) for (const entry of value) collect(entry, into);
    else if (value && typeof value === "object")
      for (const entry of Object.values(value)) collect(entry, into);
  };
  for (const request of requests) {
    const strings: string[] = [];
    collect(request.body, strings);
    if (strings.some((text) => text.includes(prompt))) texts.push(...strings);
  }
  return texts.join("\n");
}

/** Stops or starts the root app through the run-app IPC, as the status chip's Stop and Start do. */
async function setRootApp(page: Page, chatId: string, running: boolean): Promise<void> {
  await page.evaluate(
    ([id, on]) =>
      (window as unknown as Ipc).aidenAPI.ipc.invoke(
        on ? "designApp:start" : "designApp:stop",
        id,
        ".",
      ),
    [chatId, running] as const,
  );
  if (running) {
    await expect
      .poll(
        async () =>
          (await runCard(page).isVisible()) || (await rootApp(page, chatId))?.phase === "running",
        { timeout: 30_000 },
      )
      .toBe(true);
    if (await runCard(page).isVisible())
      await runCard(page).getByRole("button", { name: "Allow" }).click();
  }
  await expect
    .poll(async () => (await rootApp(page, chatId))?.phase, { timeout: 90_000 })
    .toBe(running ? "running" : "stopped");
}

/** Aiden's canvas_read answer, as text. */
async function canvasRead(aiden: AidenE2e, prompt: string): Promise<string> {
  return (await turn(aiden, prompt, [{ name: "canvas_read", arguments: {} }]))[0] ?? "";
}

/**
 * With AIDEN_DESIGN_SCREENSHOTS set: the window at 1440 in light and dark,
 * and a close-up of `closeUp` when given. The pointer stays put, so an open
 * menu stays open.
 */
async function shot(page: Page, name: string, closeUp?: Locator): Promise<void> {
  if (!SHOTS) return;
  await mkdir(SHOTS, { recursive: true });
  for (const scheme of ["light", "dark"] as const) {
    await previewAppearance(page, scheme);
    await expect(page.locator("html")).toHaveAttribute("data-appearance-scheme", scheme);
    await page.screenshot({
      path: path.join(SHOTS, `1440-styles-${name}-${scheme}.png`),
      animations: "disabled",
    });
    if (closeUp)
      await closeUp.screenshot({
        path: path.join(SHOTS, `1440-styles-${name}-closeup-${scheme}.png`),
        animations: "disabled",
      });
  }
  await previewAppearance(page, null);
}

/** A seeded copy with DESIGN.styles.md as its DESIGN.md, the app running, and one Styles frame added and fitted. */
async function openWithStylesFrame(
  aiden: AidenE2e,
  title: string,
): Promise<{ chatId: string; id: string }> {
  await seedFixture(aiden.workspaceDir, FIXTURE);
  await seedDesignMd(aiden.workspaceDir);
  const { chatId } = await openLiveChat(aiden, title);
  await waitForToastsToClear(aiden.page);
  const id = await addStylesFrame(aiden);
  await expect(stylesRegion(aiden.page)).toBeVisible();
  return { chatId, id };
}

live(
  "A, F, G, J. Add ▸ Styles frame shows every section, keeps one per page, tells fonts apart, and passes the accessibility audit",
  async ({ aiden }) => {
    live.slow();
    const { page, userDataDir } = aiden;
    const { id } = await openWithStylesFrame(aiden, "Styles: add and show");
    const region = stylesRegion(page);
    const frame = (await stylesFrames(userDataDir)).find((entry) => entry.id === id)!;
    expect(frame).toMatchObject({ appRoot: ".", createdBy: "person" });
    await expect(region).toHaveAccessibleName(`Styles for ${frame.title}`);

    // A. The header names the file and its lint counts.
    await expect(nodeOf(page, id)).toContainText("DESIGN.md");
    await expect(nodeOf(page, id)).toContainText(/1 error/u);

    // Items are buttons only inside the entered frame (S242), so enter it first.
    await enterStyles(page, id);

    // Colours: Light and Dark side by side with primary in both; the accent in the base grid.
    await expect(region.getByText("Light", { exact: true })).toBeVisible();
    await expect(region.getByText("Dark", { exact: true })).toBeVisible();
    const lightPrimary = item(region, "colors.light.primary");
    const darkPrimary = item(region, "colors.dark.primary");
    await expect(lightPrimary).toHaveAccessibleName(/#1a1c1e/iu);
    await expect(darkPrimary).toHaveAccessibleName(/#f5f5f5/iu);
    const [lightHandle, darkHandle] = await Promise.all([
      lightPrimary.elementHandle(),
      darkPrimary.elementHandle(),
    ]);
    expect(lightHandle).not.toBeNull();
    expect(darkHandle).not.toBeNull();
    let lightBox: { x: number; y: number };
    let darkBox: { x: number; y: number };
    try {
      [lightBox, darkBox] = await page.evaluate(
        ([lightEl, darkEl]) => {
          const l = lightEl!.getBoundingClientRect();
          const d = darkEl!.getBoundingClientRect();
          return [
            { x: l.x, y: l.y },
            { x: d.x, y: d.y },
          ] as const;
        },
        [lightHandle, darkHandle],
      );
    } finally {
      await Promise.all([lightHandle!.dispose(), darkHandle!.dispose()]);
    }
    expect(Math.abs(lightBox.y - darkBox.y), "Light and Dark primary sit on one row").toBeLessThan(
      4,
    );
    expect(lightBox.x).toBeLessThan(darkBox.x);
    await expect(item(region, "colors.accent")).toHaveAccessibleName(/#3366ff/iu);
    await expect(region).toContainText(/#3366ff/iu);

    // Typography: body is set in sans-serif; the hostile family is refused and never applied.
    const body = await rowFacts(item(region, "typography.body"));
    expect(
      body.elements.some((element) => element.family === "sans-serif"),
      "the body sample is set in sans-serif",
    ).toBe(true);
    const hostile = await rowFacts(item(region, "typography.hostile"));
    expect(hostile.text).toMatch(/Can[’']t show this font family/u);
    expect(
      hostile.elements.some((element) => /color|^"?x"?(,|$)/u.test(element.family)),
      hostile.elements.map((element) => element.family).join(" | "),
    ).toBe(false);

    // Rounded: a 48 px box with the 8 px radius. Spacing: a bar 16 px wide.
    const rounded = await rowFacts(item(region, "rounded.md"));
    expect(
      rounded.elements.some(
        (element) => element.w === "48px" && element.h === "48px" && element.radius === "8px",
      ),
    ).toBe(true);
    expect(rounded.text).toContain("8px");
    const spacing = await rowFacts(item(region, "spacing.md"));
    expect(
      spacing.elements.some(
        (element) =>
          element.tag !== "svg" &&
          element.w === "16px" &&
          element.background !== "rgba(0, 0, 0, 0)",
      ),
    ).toBe(true);
    expect(spacing.text).toContain("16px");
    // The label sits in its column at the row's start and the bar starts right after it, with no gap across the row.
    const spacingLayout = await item(region, "spacing.md").evaluate((button) => {
      const spans = [...button.querySelectorAll("span")];
      const label = spans.find((span) => span.textContent === "spacing.md")!;
      const bar = spans.find((span) => {
        const style = getComputedStyle(span);
        return style.width === "16px" && style.backgroundColor !== "rgba(0, 0, 0, 0)";
      })!;
      return {
        row: button.getBoundingClientRect().left,
        label: label.getBoundingClientRect().left,
        bar: bar.getBoundingClientRect().left,
      };
    });
    expect(spacingLayout.label - spacingLayout.row, JSON.stringify(spacingLayout)).toBeLessThan(24);
    expect(spacingLayout.bar, JSON.stringify(spacingLayout)).toBeGreaterThan(spacingLayout.label);
    expect(
      spacingLayout.bar - spacingLayout.label,
      JSON.stringify(spacingLayout),
    ).toBeLessThanOrEqual(200);

    // Components: button-primary's background as a swatch, and the unresolved border as its reference text.
    await expect(item(region, "components.button-primary.backgroundColor")).toHaveAccessibleName(
      /#3366ff/iu,
    );
    await expect(region).toContainText("{colors.missing}");

    // Swatches: no border or outline; a colour with alpha is drawn over the checker (renderer/styles.css).
    const swatchFacts = await region.locator("[data-swatch]").evaluateAll((swatches) =>
      swatches.map((swatch) => {
        const style = getComputedStyle(swatch);
        return {
          border: style.borderTopWidth,
          borderStyle: style.borderTopStyle,
          outline: style.outlineStyle,
        };
      }),
    );
    expect(swatchFacts.length).toBeGreaterThan(0);
    for (const facts of swatchFacts) {
      expect(facts.border === "0px" || facts.borderStyle === "none", JSON.stringify(facts)).toBe(
        true,
      );
      expect(facts.outline, JSON.stringify(facts)).toBe("none");
    }
    const overlay = item(region, "colors.overlay");
    await expect(overlay).toHaveAccessibleName(/with alpha/u);
    const overlayChecker = await overlay
      .locator("*")
      .evaluateAll((elements) =>
        elements.some((element) =>
          getComputedStyle(element).backgroundImage.includes("conic-gradient"),
        ),
      );
    expect(overlayChecker, "the alpha colour sits on the checker").toBe(true);
    // The checker shows: an opaque card surface, and tiles of a fill strong enough to see (a well's ~3 % isn't).
    const checker = await overlay.locator("*").evaluateAll((elements) => {
      const found = elements.find((element) =>
        getComputedStyle(element).backgroundImage.includes("conic-gradient"),
      )!;
      const style = getComputedStyle(found);
      return {
        base: style.backgroundColor,
        tiles: style.backgroundImage.match(/rgba?\([^)]*\)/gu) ?? [],
      };
    });
    expect(alphaOf(checker.base), JSON.stringify(checker)).toBe(1);
    expect(Math.max(...checker.tiles.map(alphaOf)), JSON.stringify(checker)).toBeGreaterThanOrEqual(
      0.1,
    );
    const accentChecker = await item(region, "colors.accent")
      .locator("*")
      .evaluateAll((elements) =>
        elements.some((element) =>
          getComputedStyle(element).backgroundImage.includes("conic-gradient"),
        ),
      );
    expect(accentChecker, "an opaque colour has no checker").toBe(false);

    // Guidance: plain text, no link element, no markdown markers.
    await expect(region).toContainText("Read the link for more, and keep it bold but calm.");
    await expect(region).toContainText("Do use the accent for one action per screen.");
    await expect(region.locator("a")).toHaveCount(0);
    await expect(region).not.toContainText("**");
    await expect(region).not.toContainText("](");

    // Findings: the pinned linter reports the `motion` key (0.4.0 names the rule token-like-ignored).
    await expect(region).toContainText("token-like-ignored");
    await expect(region).toContainText('"motion" looks like a design-token map');

    // G. Fonts: the missing family says Not installed here; the generic body family and the refused one don't.
    const missing = await rowFacts(item(region, "typography.missing"));
    expect(missing.text).toContain("Not installed here");
    expect(body.text).not.toContain("Not installed here");
    expect(hostile.text).not.toContain("Not installed here");

    // J. Accessibility of the entered frame.
    expect(
      await auditAccessibility(page, {
        surface: "Styles frame",
        include: `.react-flow__node[data-id="${id}"]`,
      }),
    ).toEqual([]);
    // Esc leaves it and hands focus to the frame's node.
    await page.keyboard.press("Escape");
    await expect(region.locator(":focus")).toHaveCount(0);
    await expect(item(region, "colors.accent")).toHaveCount(0);
    await shot(page, "frame", nodeOf(page, id));

    // A. ⌘D on it says it's already here and copies nothing.
    await nodeOf(page, id).click();
    await expect(nodeOf(page, id)).toHaveClass(/\bselected\b/u);
    // Selected, the tint is the header's: the body keeps the card's own surface behind the swatches.
    const surfaces = await region.evaluate((element) => {
      const probe = document.createElement("div");
      probe.style.backgroundColor = "var(--surface-popover)";
      document.body.append(probe);
      const popover = getComputedStyle(probe).backgroundColor;
      probe.remove();
      let node: Element | null = element;
      while (node && getComputedStyle(node).backgroundColor === "rgba(0, 0, 0, 0)")
        node = node.parentElement;
      return { popover, body: node ? getComputedStyle(node).backgroundColor : null };
    });
    expect(surfaces.body, JSON.stringify(surfaces)).toBe(surfaces.popover);
    await designCanvas(page).focus();
    await page.keyboard.press(`${mod}+d`);
    await expect(announced(page, "Already on this page")).toHaveCount(1);
    // A copy would be in the document the resize below saves, so its single frame is the check.

    // A. The corner handle stops at 480 × 360.
    await nodeOf(page, id).click();
    const handle = nodeOf(page, id).locator(".react-flow__resize-control.handle.bottom.right");
    await expect(handle).toBeVisible();
    const box = (await nodeOf(page, id).boundingBox())!;
    const start = (await handle.boundingBox())!;
    const [x, y] = [start.x + start.width / 2, start.y + start.height / 2];
    await page.mouse.move(x, y);
    await page.mouse.down();
    await page.mouse.move(x - box.width, y - box.height, { steps: 12 });
    await page.mouse.up();
    await expect
      .poll(async () =>
        (await stylesFrames(userDataDir)).map((entry) => [entry.id, entry.w, entry.h]),
      )
      .toEqual([[id, 480, 360]]);
    await fit(page);

    // F. Add ▸ Styles frame again shows the one already here.
    await addButton(page).click();
    await page.getByRole("menuitem", { name: "Styles frame", exact: true }).click();
    // "Showing" is said only after main answered already, which saves nothing.
    await expect(announced(page, /Showing /u)).not.toHaveCount(0);
    expect((await stylesFrames(userDataDir)).map((entry) => entry.id)).toEqual([id]);

    // F. Aiden's canvas_place_frame answers already; canvas_read lists it with appRoot and nothing from the file.
    const [placed] = await turn(aiden, "Styles test: place the Styles frame again.", [
      { name: "canvas_place_frame", arguments: { kind: "styles", title: "Styles", appRoot: "." } },
    ]);
    expect(placed).toMatch(/already/u);
    expect(placed).toContain(id);
    expect((await stylesFrames(userDataDir)).map((entry) => entry.id)).toEqual([id]);
    const read = await canvasRead(aiden, "Styles test: read the canvas.");
    expect(read).toContain(id);
    expect(read).toMatch(/\\?"appRoot\\?":\s*\\?"\.\\?"/u);
    expect(read).not.toMatch(/#3366ff/iu);
    expect(read).not.toContain("token-like-ignored");
  },
);

live(
  "B. Watch: an editor's save redraws the Styles frame within 2 s without reloading the canvas; deleting DESIGN.md shows the missing state and writing it back returns",
  async ({ aiden }) => {
    const { page, workspaceDir } = aiden;
    await openWithStylesFrame(aiden, "Styles: watch");
    const region = stylesRegion(page);
    // Not entered, the frame draws its items as text.
    await expect(region).toContainText(/#3366ff/iu);
    // A canvas that reloaded would lose this mark.
    await designCanvas(page).evaluate(
      (element) => ((element as HTMLElement).dataset.e2eStylesWatch = "kept"),
    );

    await editDesignMd(workspaceDir, (text) =>
      text.replace('accent: "#3366FF"', 'accent: "#FF3366"'),
    );
    await expect(region).toContainText(/#ff3366/iu, { timeout: 2_000 });
    await expect(region).not.toContainText(/#3366ff/iu);
    await expect(designCanvas(page)).toHaveAttribute("data-e2e-styles-watch", "kept");

    await removeDesignMd(workspaceDir);
    await expect(draftText(region)).toBeVisible({ timeout: 2_000 });
    await expect(region).not.toContainText(/#ff3366/iu);
    await seedDesignMd(workspaceDir);
    await expect(region).toContainText(/#3366ff/iu, { timeout: 2_000 });
    await expect(draftText(region)).toHaveCount(0);
    await expect(designCanvas(page)).toHaveAttribute("data-e2e-styles-watch", "kept");
  },
);

live(
  "C. Without a DESIGN.md the frame lists the live page's CSS variables, says to start the app when it's stopped, and Draft DESIGN.md sends a draft entry",
  async ({ aiden }) => {
    live.slow();
    const { page, workspaceDir, lmStudio } = aiden;
    await seedFixture(workspaceDir, FIXTURE);
    const { chatId } = await openLiveChat(aiden, "Styles: no DESIGN.md");
    // 5a's /tokens route (D10): its tokens.css sets --color-primary, --spacing-md and --radius-md on :root.
    // It goes left of the page's home frame, top-aligned, so it's first in reading order (S239).
    const home = ((await savedCanvas(aiden.userDataDir))?.frames ?? []).find(
      (frame) => frame.kind === "app",
    );
    await turn(aiden, "Styles test: put the tokens route on the canvas.", [
      {
        name: "canvas_place_frame",
        arguments: {
          kind: "app",
          title: "/tokens",
          route: "/tokens",
          scale: 0.25,
          ...(home ? { nextTo: { frameId: home.id, side: "left" } } : {}),
        },
      },
    ]);
    await fit(page);
    await expect(inside(page, "/tokens").locator("#tokens-title")).toHaveText("Tokens", {
      timeout: 30_000,
    });
    await waitForToastsToClear(page);
    const stylesId = await addStylesFrame(aiden);
    const region = stylesRegion(page);

    // The header names the live frame the variables come from, by its title (S239).
    await expect(nodeOf(page, stylesId)).toContainText(
      /From the running app[’']s CSS variables \(\/tokens\)/u,
      { timeout: 15_000 },
    );
    await expect(region).toContainText("--color-primary");
    await expect(region).toContainText(/#1b1c1e/iu);
    await expect(region).toContainText("--spacing-md");
    await expect(region).toContainText(/16\s?px/u);
    // Drawn, but a button only once the frame is entered (S242).
    await expect(draftText(region)).toBeVisible();
    await expect(draftButton(page)).toHaveCount(0);
    await shot(page, "missing-css-vars", stylesRegion(page));

    // The app stopped: the start-the-app line instead.
    await setRootApp(page, chatId, false);
    await expect(region).toContainText(
      "Start the app and show one of its pages to see its CSS variables.",
      { timeout: 15_000 },
    );
    await expect(region).not.toContainText("--color-primary");

    // Entering puts focus on Draft DESIGN.md; it adds a draft chip and moves to the composer; the message carries the entry.
    await enterStyles(page, stylesId);
    await expect(draftButton(page)).toBeFocused();
    await page.keyboard.press("Enter");
    await expect(chipOf(page, "draft")).toHaveCount(1);
    await expect(chipOf(page, "draft")).toContainText("Draft DESIGN.md");
    await expect(composer(page)).toBeFocused();
    await expect(region.locator(":focus")).toHaveCount(0);
    const prompt = "Styles test: draft it from the chip.";
    const sent = lmStudio.enqueueToolScenario!({ prompt, calls: [], finalText: "Noted." });
    await composer(page).fill(prompt);
    await composer(page).press("Enter");
    await expect.poll(() => sent.completed, { timeout: 30_000 }).toBe(true);
    const text = sentWith(lmStudio.requests, prompt);
    expect(text).toContain("<attached-design-elements>");
    expect(text).toMatch(/"kind":\s*"draft"/u);
    expect(text).toMatch(/"target":\s*"DESIGN\.md"/u);
    await expect(chipOf(page, "draft")).toHaveCount(0);
  },
);

live(
  "D. A draft reads the running app's root variables, and the turn that writes it places one Styles frame on the chat's page",
  async ({ aiden }) => {
    live.slow();
    const { page, workspaceDir, userDataDir } = aiden;
    await seedFixture(workspaceDir, FIXTURE);
    await seedRuntimeRootStyle(workspaceDir);
    const { chatId } = await openLiveChat(aiden, "Styles: draft");
    await waitForToastsToClear(page);
    const draft = { name: "design_system", arguments: { action: "draft", appRoot: "." } };
    // Any written DESIGN.md counts (S43's lstat); the fake model can't echo the draft back, so it writes the fixture's.
    const write = {
      name: "write_file",
      arguments: {
        path: "DESIGN.md",
        content: await readFile(path.join(FIXTURE, "design-md", "DESIGN.styles.md"), "utf8"),
      },
    };
    /** Whether the draft has the three values only the running page holds. */
    const fromPage = (text: string) => ({
      rounded: /^rounded:\s*$\n\s+md:\s*"?8px"?/mu.test(text),
      spacing: /^spacing:\s*$(\n\s+.*)*?\n\s+md:\s*"?16px"?/mu.test(text),
      color: /live:\s*["']?#123456/iu.test(text),
    });

    // The app stopped: the same draft comes from the style files alone, and nothing is placed.
    await setRootApp(page, chatId, false);
    const [stopped] = await turn(aiden, "Styles test: draft with the app stopped.", [draft]);
    expect(fromPage(stopped!)).toEqual({ rounded: false, spacing: false, color: false });
    // A written draft's frame is placed at its turn's end (S241); a later turn on this chat is the
    // point by which that end has run, so its answer comes before the check.
    await canvasRead(aiden, "Styles test: read the canvas after the stopped draft.");
    expect(await stylesFrames(userDataDir)).toEqual([]);

    // Running: the draft has all three, and the written draft places one Styles frame on the chat's page.
    await setRootApp(page, chatId, true);
    const [running] = await turn(aiden, "Styles test: draft with the app running, then write it.", [
      draft,
      write,
    ]);
    expect(fromPage(running!)).toEqual({ rounded: true, spacing: true, color: true });
    await expect
      .poll(async () => (await stylesFrames(userDataDir)).length, { timeout: 15_000 })
      .toBe(1);
    const doc = (await savedCanvas(userDataDir))!;
    const [placed] = await stylesFrames(userDataDir);
    expect(placed).toMatchObject({
      appRoot: ".",
      createdBy: "aiden",
      pageId: doc.chatPages[chatId],
    });
    await expect(stylesRegion(page)).toBeVisible();

    // A second identical turn (the file removed so the draft runs again) adds none.
    await removeDesignMd(workspaceDir);
    await turn(aiden, "Styles test: draft and write it once more.", [draft, write]);
    // As above: by a later turn's answer, the second turn's end has run.
    const after = await canvasRead(aiden, "Styles test: read the canvas after the second draft.");
    expect(after).toContain(placed!.id);
    expect((await stylesFrames(userDataDir)).map((frame) => frame.id)).toEqual([placed!.id]);
  },
);

live(
  "E. Entering the frame and pressing a token adds a Change chip once; Draft DESIGN.md adds a draft chip beside it",
  async ({ aiden }) => {
    const { page, workspaceDir, lmStudio } = aiden;
    const { id } = await openWithStylesFrame(aiden, "Styles: token chip");
    const region = stylesRegion(page);

    await enterStyles(page, id);
    await arrowTo(page, "colors.accent");
    await page.keyboard.press("Enter");
    const token = chipOf(page, "token");
    await expect(token).toHaveCount(1);
    await expect(token).toContainText("Change colors.accent");
    await expect(token).toHaveAttribute(
      "title",
      /^Change colors\.accent · Now #3366ff · DESIGN\.md$/iu,
    );
    await expect(
      chipList(page).getByRole("button", { name: "Remove Change colors.accent" }),
    ).toBeVisible();

    // Again: it's already there.
    await item(region, "colors.accent").focus();
    await page.keyboard.press("Enter");
    await expect(announced(page, /already/iu)).not.toHaveCount(0);
    await expect(token).toHaveCount(1);

    // The file goes; the missing state's Draft DESIGN.md adds its chip beside the token chip.
    await page.keyboard.press("Escape");
    await removeDesignMd(workspaceDir);
    await expect(draftText(region)).toBeVisible({ timeout: 5_000 });
    // The home page defines no root variables, and the frame says so rather than drawing nothing.
    await expect(region).toContainText("No CSS variables on this page.");
    // Entering the missing-DESIGN.md frame puts focus on Draft DESIGN.md (S242).
    await enterStyles(page, id);
    await expect(draftButton(page)).toBeFocused();
    await page.keyboard.press("Enter");
    await expect(chipOf(page, "draft")).toHaveCount(1);
    await expect(chipOf(page, "draft")).toHaveAttribute(
      "title",
      "Draft DESIGN.md · Write DESIGN.md",
    );
    await expect(composer(page)).toBeFocused();
    await shot(page, "chips");

    const prompt = "Styles test: change the accent and draft.";
    const sent = lmStudio.enqueueToolScenario!({ prompt, calls: [], finalText: "Noted." });
    await composer(page).fill(prompt);
    await composer(page).press("Enter");
    await expect.poll(() => sent.completed, { timeout: 30_000 }).toBe(true);
    const text = sentWith(lmStudio.requests, prompt);
    expect(text).toMatch(/"kind":\s*"token"/u);
    expect(text).toMatch(/"token":\s*"colors\.accent"/u);
    expect(text).toMatch(/"kind":\s*"draft"/u);
  },
);

live(
  "H, I. A window reload keeps the watch and the live frames; with live apps off the stored frame is neither drawn, listed nor read, and comes back with them on",
  async ({ aiden }) => {
    live.slow();
    const { workspaceDir, userDataDir } = aiden;
    await seedFixture(workspaceDir, FIXTURE);
    await seedDesignMd(workspaceDir);
    await openLiveChat(aiden, "Styles: reload and flag");
    await placeFrames(
      aiden,
      [{ title: "Home", route: "/" }],
      "Styles test: put home on the canvas.",
    );
    await expect(inside(aiden.page, "Home").locator("#site-footer")).toHaveText(
      "Made with the fixture",
      { timeout: 30_000 },
    );
    await waitForToastsToClear(aiden.page);
    const id = await addStylesFrame(aiden);
    const title = (await stylesFrames(userDataDir))[0]!.title;

    // I. Reload the window: the canvas comes back with one live Home frame, and an edit still redraws the frame.
    await aiden.page.reload();
    let page = aiden.page;
    await expect(designCanvas(page)).toBeVisible({ timeout: 30_000 });
    await expect(stylesRegion(page)).toBeVisible({ timeout: 20_000 });
    await expect(stylesRegion(page)).toContainText(/#3366ff/iu);
    await expect(appIframe(page, "Home")).toHaveCount(1);
    await expect(inside(page, "Home").locator("#site-footer")).toHaveText("Made with the fixture", {
      timeout: 30_000,
    });
    await editDesignMd(workspaceDir, (text) =>
      text.replace('accent: "#3366FF"', 'accent: "#FF3366"'),
    );
    await expect(stylesRegion(page)).toContainText(/#ff3366/iu, { timeout: 5_000 });
    await expect(appIframe(page, "Home")).toHaveCount(1);

    // Layers lists it while live apps are on.
    const panel = page.getByRole("complementary", { name: "Side panel" });
    if (!(await panel.isVisible()))
      await designCanvas(page).getByRole("button", { name: "Show side panel" }).click();
    await panel.getByRole("radio", { name: "Layers" }).click();
    const layerNames = () =>
      panel.getByRole("list", { name: "Layers" }).locator("[data-layer-name]").allTextContents();
    await expect.poll(layerNames).toContain(title);

    // H. Live apps off: no Add item, the frame isn't drawn or in Layers, and canvas_read leaves it out.
    page = await aiden.relaunch(undefined, LIVE_OFF);
    await setDisplayWidth(aiden.app, 1440);
    await setWindowWidth(aiden.app, page, 1440);
    await expect(designCanvas(page)).toBeVisible({ timeout: 20_000 });
    await expect(nodeOf(page, id)).toHaveCount(0);
    await expect(stylesRegion(page)).toHaveCount(0);
    await addButton(page).click();
    await expect(page.getByRole("menuitem").first()).toBeVisible();
    await expect(page.getByRole("menuitem", { name: /Styles frame/u })).toHaveCount(0);
    await page.keyboard.press("Escape");
    const offPanel = page.getByRole("complementary", { name: "Side panel" });
    if (!(await offPanel.isVisible()))
      await designCanvas(page).getByRole("button", { name: "Show side panel" }).click();
    await offPanel.getByRole("radio", { name: "Layers" }).click();
    await expect
      .poll(() =>
        offPanel
          .getByRole("list", { name: "Layers" })
          .locator("[data-layer-name]")
          .allTextContents(),
      )
      .not.toContain(title);
    const doc = (await savedCanvas(userDataDir))!;
    expect(
      doc.frames.some((frame) => frame.id === id),
      "the stored frame is kept",
    ).toBe(true);
    const read = await canvasRead(aiden, "Styles test: read the canvas with live apps off.");
    expect(read).not.toContain(id);
    for (const frame of doc.frames.filter(
      (entry) =>
        entry.kind !== "styles" && entry.pageId === doc.frames.find((f) => f.id === id)!.pageId,
    )) {
      expect(read, `canvas_read still lists ${frame.title}`).toContain(frame.id);
    }

    // On again: the frame is back. `relaunch`'s env replaces the previous one
    // whenever it is given, so `{}` drops LIVE_OFF and restores default-on live apps.
    page = await aiden.relaunch(undefined, {});
    await setDisplayWidth(aiden.app, 1440);
    await setWindowWidth(aiden.app, page, 1440);
    await expect(designCanvas(page)).toBeVisible({ timeout: 20_000 });
    await expect(nodeOf(page, id)).toHaveCount(1);
    await fit(page);
    await expect(stylesRegion(page)).toBeVisible();
  },
);

live(
  "Add ▸ Styles frame lists each app of a two-app workspace and places one frame per app",
  async ({ aiden }) => {
    const { app, page, workspaceDir, userDataDir } = aiden;
    // Two copies of the fixture under apps/, installed at the root.
    await writeFile(
      path.join(workspaceDir, "package.json"),
      JSON.stringify({ name: "two-apps", private: true, workspaces: ["apps/*"] }, null, 2),
    );
    await seedFixture(workspaceDir, FIXTURE, "apps/web");
    await seedFixture(workspaceDir, FIXTURE, "apps/docs");
    await writeFile(
      path.join(workspaceDir, "apps/docs/package.json"),
      JSON.stringify(
        {
          name: "design-live-docs-fixture",
          private: true,
          type: "module",
          scripts: { dev: "vite" },
          devDependencies: {
            "@vitejs/plugin-react": "^6.0.1",
            react: "^19.1.1",
            "react-dom": "^19.1.1",
            vite: "^8.0.2",
          },
        },
        null,
        2,
      ),
    );
    await symlink(
      path.join(REPOSITORY_ROOT, "node_modules"),
      path.join(workspaceDir, "node_modules"),
      "dir",
    );
    await seedDesignMd(workspaceDir, "apps/web");
    await finishLmStudioOnboarding(page);
    await waitForToastsToClear(page);
    await setDisplayWidth(app, 1440);
    await setWindowWidth(app, page, 1440);
    await chooseWorkspace(page, new RegExp(`^${WORKSPACE_NAME}`, "u"));
    await sendFirstMessage(page, "Styles: two apps");
    await chatIdFor(page, "Styles: two apps");
    await typeSlashCommand(page, "/design");
    await expect(designCanvas(page)).toBeVisible();

    await addButton(page).click();
    await page.getByRole("menuitem", { name: "Styles frame", exact: true }).click();
    const web = page.getByRole("menuitem", { name: /apps\/web/u });
    const docs = page.getByRole("menuitem", { name: /apps\/docs/u });
    await expect(web).toBeVisible();
    await expect(docs).toBeVisible();
    await shot(page, "add-two-apps");
    await page.keyboard.press("Escape");
    await page.keyboard.press("Escape");

    const webId = await addStylesFrame(aiden, /apps\/web/u);
    const docsId = await addStylesFrame(aiden, /apps\/docs/u);
    expect((await stylesFrames(userDataDir)).map((frame) => [frame.id, frame.appRoot])).toEqual([
      [webId, "apps/web"],
      [docsId, "apps/docs"],
    ]);
    await expect(designCanvas(page).getByRole("region", { name: /^Styles for / })).toHaveCount(2);
    // apps/web has its DESIGN.md; apps/docs has none.
    await expect(nodeOf(page, webId)).toContainText(/#3366ff/iu);
    await expect(draftText(nodeOf(page, docsId))).toHaveCount(1);
    await expect(draftText(nodeOf(page, webId))).toHaveCount(0);
  },
);
