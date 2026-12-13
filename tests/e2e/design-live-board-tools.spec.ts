// Board tools end to end (design mode v2 Phase 4c, Task 13): Find a frame,
// Tidy up, Copy as image and kept measurements. The workspace is a copy of
// tests/fixtures/design-live-app, whose /pricing cards sit 24 px apart
// (src/pricing.css). Aiden places the frames through the fake model; the
// person keeps measurements from Inspect with ⌥S and Keep.

import { readdir, readFile, writeFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";
import type { Page } from "@playwright/test";
import { auditAccessibility } from "./axe-gate";
import {
  frameGroup,
  inside,
  LIVE_OFF,
  openLiveChat,
  over,
  savedCanvas,
  seedFixture,
  shoot,
} from "./design-live-helpers";
import { designCanvas, setDisplayWidth, setWindowWidth } from "./design-mode-helpers";
import {
  expect,
  finishLmStudioOnboarding,
  test,
  waitForToastsToClear,
  type AidenE2e,
} from "./fixtures";

const FIXTURE = fileURLToPath(new URL("../fixtures/design-live-app/", import.meta.url));
/** The fixture's Pricing page, which the seeded workspace starts as a copy of. */
const FIXTURE_PRICING = fileURLToPath(
  new URL("../fixtures/design-live-app/src/Pricing.tsx", import.meta.url),
);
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
type Doc = {
  revision: number;
  pages: Array<{ id: string; name: string }>;
  frames: Array<
    Record<string, unknown> & { id: string; title: string; pageId: string; x: number; y: number }
  >;
};

/** The canvas file's workspace id (one workspace per test). */
async function workspaceIdOf(userDataDir: string): Promise<string> {
  let name: string | undefined;
  await expect
    .poll(
      async () =>
        (name = (
          await readdir(path.join(userDataDir, "design-canvases")).catch(() => [] as string[])
        ).find((entry) => entry.endsWith(".json"))),
    )
    .toBeTruthy();
  return name!.replace(/\.json$/u, "");
}

/**
 * Waits until the open canvas has no edit waiting to save and no save in flight.
 * A seeded edit made while the canvas's own debounced save is pending conflicts
 * with it, and the canvas's retry then lands as one more revision later on.
 */
async function canvasSaved(page: Page): Promise<void> {
  const root = page.locator("html");
  await expect(root).toHaveAttribute("data-aiden-dirty", "0");
  await expect(root).toHaveAttribute("data-aiden-saving", "0");
}

/** Changes the saved canvas through the canvas's own save, once its own saves are done; the open canvas reloads it. */
async function editCanvas(aiden: AidenE2e, chatId: string, edit: (doc: Doc) => Doc): Promise<void> {
  await canvasSaved(aiden.page);
  const workspaceId = await workspaceIdOf(aiden.userDataDir);
  const doc = await aiden.page.evaluate(
    (id) => (window as unknown as Ipc).aidenAPI.ipc.invoke<Doc>("designCanvas:get", id),
    chatId,
  );
  const next = edit(structuredClone(doc));
  const result = await aiden.page.evaluate(
    ([id, value, base, workspace]) =>
      (window as unknown as Ipc).aidenAPI.ipc.invoke<{ ok: boolean }>(
        "designCanvas:save",
        id,
        value,
        base,
        { workspaceId: workspace },
      ),
    [chatId, next, doc.revision, workspaceId] as const,
  );
  expect(result.ok).toBe(true);
  await expect
    .poll(
      async () => ((await savedCanvas(aiden.userDataDir)) as unknown as Doc | undefined)?.revision,
    )
    .toBeGreaterThan(doc.revision);
}

/** Aiden places app frames for these routes at a quarter size, and the canvas fits them. */
async function placeApps(
  aiden: AidenE2e,
  frames: Array<{ title: string; route: string }>,
  prompt: string,
): Promise<void> {
  const composer = aiden.page.locator("textarea").first();
  const scenario = aiden.lmStudio.enqueueToolScenario!({
    prompt,
    calls: frames.map((frame) => ({
      name: "canvas_place_frame",
      arguments: { kind: "app", title: frame.title, route: frame.route, scale: 0.25 },
    })),
    finalText: "On the canvas.",
  });
  await composer.fill(prompt);
  await composer.press("Enter");
  await expect.poll(() => scenario.completed, { timeout: 30_000 }).toBe(true);
  expect(scenario.error).toBeUndefined();
  for (const frame of frames) await expect(frameGroup(aiden.page, frame.title)).toBeVisible();
  await designCanvas(aiden.page).getByRole("button", { name: "Fit to screen" }).click();
}

/** The saved canvas once the open canvas has nothing left to save and the revision has held still for a second. */
async function settledCanvas(aiden: AidenE2e): Promise<Doc> {
  await canvasSaved(aiden.page);
  let last = -1;
  let doc: Doc | undefined;
  await expect
    .poll(
      async () => {
        doc = (await savedCanvas(aiden.userDataDir)) as unknown as Doc | undefined;
        const same = doc !== undefined && doc.revision === last;
        last = doc?.revision ?? -1;
        return same;
      },
      { intervals: [1000], timeout: 15_000 },
    )
    .toBe(true);
  return doc!;
}

/** What a person sees saved: the pages and frames, without the revision. */
const content = (doc: Doc) => ({ pages: doc.pages, frames: doc.frames });

const nodeOf = (page: Page, id: string) =>
  designCanvas(page).locator(`.react-flow__node[data-id="${id}"]`);
const findDialog = (page: Page) => page.getByRole("dialog", { name: "Find a frame" });
const boxesOf = async (aiden: AidenE2e, ids: string[]) => {
  const doc = (await savedCanvas(aiden.userDataDir)) as unknown as Doc | undefined;
  return ids.map((id) => {
    const frame = doc?.frames.find((entry) => entry.id === id);
    return frame ? [frame.x, frame.y] : null;
  });
};

live(
  "Find a frame, Tidy up and Copy as image work from the keyboard and Properties",
  async ({ aiden }, testInfo) => {
    const { app, page } = aiden;
    await seedFixture(aiden.workspaceDir, FIXTURE);
    const { chatId } = await openLiveChat(aiden);
    await placeApps(
      aiden,
      [
        { title: "Home", route: "/" },
        { title: "Pricing", route: "/pricing" },
        { title: "Login", route: "/login" },
      ],
      "Board tools: put three routes on the canvas.",
    );
    await waitForToastsToClear(page);
    const ids = Object.fromEntries(
      ((await savedCanvas(aiden.userDataDir)) as unknown as Doc).frames.map((frame) => [
        frame.title,
        frame.id,
      ]),
    );

    // B. Tidy up: three scattered frames go into one row from the set's top-left, 64 apart.
    await editCanvas(aiden, chatId, (doc) => ({
      ...doc,
      frames: doc.frames.map((frame) => {
        if (frame.id === ids.Home) return { ...frame, x: 0, y: 0 };
        if (frame.id === ids.Pricing) return { ...frame, x: 700, y: 420 };
        if (frame.id === ids.Login) return { ...frame, x: 1500, y: 60 };
        return frame;
      }),
    }));
    await designCanvas(page).getByRole("button", { name: "Fit to screen" }).click();
    const before = await boxesOf(aiden, [ids.Home!, ids.Pricing!, ids.Login!]);
    expect(before).toEqual([
      [0, 0],
      [700, 420],
      [1500, 60],
    ]);
    await shoot(page, testInfo, "tidy-before");
    await designCanvas(page).focus();
    await page.keyboard.press("Shift+T");
    // Reading order: Home and Login share the first band, Pricing is the next.
    await expect
      .poll(async () =>
        (await boxesOf(aiden, [ids.Home!, ids.Login!, ids.Pricing!])).map((box) => box?.[1]),
      )
      .toEqual([0, 0, 0]);
    const tidied = await boxesOf(aiden, [ids.Home!, ids.Login!, ids.Pricing!]);
    const width = ((await savedCanvas(aiden.userDataDir)) as unknown as Doc).frames.find(
      (frame) => frame.id === ids.Home,
    )!.w as number;
    expect(tidied.map((box) => box?.[0])).toEqual([0, width + 64, 2 * (width + 64)]);
    await expect(page.getByRole("status").filter({ hasText: "Tidied up 2 frames" })).toHaveCount(1);
    await designCanvas(page).getByRole("button", { name: "Fit to screen" }).click();
    await shoot(page, testInfo, "tidy-after");
    await page.keyboard.press(`${mod}+z`);
    await expect.poll(() => boxesOf(aiden, [ids.Home!, ids.Pricing!, ids.Login!])).toEqual(before);

    // C. A locked frame stays, and the announcement says so.
    await editCanvas(aiden, chatId, (doc) => ({
      ...doc,
      frames: doc.frames.map((frame) =>
        frame.id === ids.Login ? { ...frame, locked: true } : frame,
      ),
    }));
    await designCanvas(page).focus();
    await page.keyboard.press("Shift+T");
    await expect(
      page.getByRole("status").filter({ hasText: "Tidied up 1 frame · 1 locked stayed" }),
    ).toHaveCount(1);
    expect((await boxesOf(aiden, [ids.Login!]))[0]).toEqual([1500, 60]);

    // A. Find a frame: Pricing moves to a second page; Find shows that page, selects it and saves nothing.
    await editCanvas(aiden, chatId, (doc) => ({
      ...doc,
      pages: [...doc.pages, { id: "checkout", name: "Checkout" }],
      frames: doc.frames.map((frame) =>
        frame.id === ids.Pricing ? { ...frame, pageId: "checkout", x: 0, y: 0 } : frame,
      ),
    }));
    const beforeFind = await settledCanvas(aiden);
    await designCanvas(page).focus();
    await page.keyboard.press(`${mod}+f`);
    const find = findDialog(page);
    await expect(find).toBeVisible();
    const field = find.getByRole("combobox", { name: "Find a frame" });
    await expect(field).toBeFocused();
    await field.fill("pric");
    await expect(find.getByRole("option")).toHaveCount(1);
    await expect(find.getByRole("option").first()).toContainText("Checkout");
    await shoot(page, testInfo, "find-popover");
    expect(
      await auditAccessibility(page, { surface: "Find a frame", include: "[data-design-find]" }),
    ).toEqual([]);
    await field.press("Enter");
    await expect(find).toHaveCount(0);
    await expect(nodeOf(page, ids.Pricing!)).toHaveClass(/\bselected\b/u);
    await expect(designCanvas(page)).toBeFocused();
    const afterFind = await settledCanvas(aiden);
    expect(content(afterFind), "Find saves nothing").toEqual(content(beforeFind));
    expect(afterFind.revision, "Find saves nothing").toBe(beforeFind.revision);
    // ⌘F in the composer is Find in chat.
    await page.locator("textarea").first().focus();
    await page.keyboard.press(`${mod}+f`);
    await expect(findDialog(page)).toHaveCount(0);
    await page.keyboard.press("Escape");

    // D. Copy as image: the selected frame, at the screen's scale, and no file is written.
    await app.evaluate(({ clipboard }) => clipboard.clear());
    const pngsBefore = await pngFiles([aiden.workspaceDir, aiden.userDataDir]);
    await nodeOf(page, ids.Pricing!).click();
    await designCanvas(page).focus();
    await page.keyboard.press(`${mod}+Shift+C`);
    await expect(page.getByText("Copied as an image.")).toBeVisible();
    await shoot(page, testInfo, "copy-toast");
    const size = await app.evaluate(({ clipboard }) => {
      const image = clipboard.readImage();
      return image.isEmpty() ? null : image.getSize();
    });
    const box = (await nodeOf(page, ids.Pricing!).boundingBox())!;
    const scale = await page.evaluate(() => window.devicePixelRatio);
    expect(size).not.toBeNull();
    // Main rounds the CSS box outward to whole window points (clampCaptureRect) and
    // captures at the screen's scale, so that is the size; 1 device px is left for
    // rounding at a fractional scale.
    const expected = {
      width: (Math.ceil(box.x + box.width) - Math.floor(box.x)) * scale,
      height: (Math.ceil(box.y + box.height) - Math.floor(box.y)) * scale,
    };
    expect(Math.abs(size!.width - expected.width)).toBeLessThanOrEqual(1);
    expect(Math.abs(size!.height - expected.height)).toBeLessThanOrEqual(1);
    expect(await pngFiles([aiden.workspaceDir, aiden.userDataDir])).toEqual(pngsBefore);
    // ⌥ too, for a desktop that keeps Ctrl+Shift+C.
    await app.evaluate(({ clipboard }) => clipboard.clear());
    await page.keyboard.press(`${mod}+Alt+Shift+C`);
    await expect
      .poll(() => app.evaluate(({ clipboard }) => !clipboard.readImage().isEmpty()))
      .toBe(true);

    // Properties' Arrange section.
    await page.keyboard.press("i");
    const panel = page.getByRole("complementary", { name: "Side panel" });
    await expect(panel.getByRole("button", { name: "Tidy up" })).toBeVisible();
    await expect(panel.getByRole("button", { name: /^Copy as image/u })).toBeVisible();
    await shoot(page, testInfo, "arrange-section");
  },
);

const TITLE_AFTER_TAG_EDIT = (source: string) =>
  source
    .replace('<section className="price-card">', '<article className="price-card">')
    .replace("</section>", "</article>");

live(
  "kept measurements are drawn, listed by canvas_read, go stale after an edit and come back; the label removes one and ⌘Z brings it back",
  async ({ aiden }, testInfo) => {
    const { page, lmStudio } = aiden;
    await seedFixture(aiden.workspaceDir, FIXTURE);
    const { chatId } = await openLiveChat(aiden);
    await placeApps(
      aiden,
      [{ title: "Pricing", route: "/pricing" }],
      "Board tools: put the pricing route on the canvas.",
    );
    await expect(inside(page, "Pricing").locator("#pricing-title")).toHaveText("Pricing", {
      timeout: 30_000,
    });
    await waitForToastsToClear(page);
    const frameId = ((await savedCanvas(aiden.userDataDir)) as unknown as Doc).frames.find(
      (frame) => frame.title === "Pricing",
    )!.id;

    // The two cards, as the page's bridge names them.
    const ends = await inside(page, "Pricing")
      .locator("main")
      .evaluate((main) => {
        const selectorOf = (element: Element): string => {
          const parts: string[] = [];
          let node: Element | null = element;
          while (node && node.tagName.toLowerCase() !== "html") {
            const tag = node.tagName.toLowerCase();
            const id = node.getAttribute("id");
            if (
              id &&
              /^[A-Za-z][\w-]*$/u.test(id) &&
              document.querySelectorAll(`#${id}`).length === 1
            ) {
              parts.unshift(`#${id}`);
              return parts.join(" > ");
            }
            if (tag === "body") {
              parts.unshift("body");
              break;
            }
            const parent: Element | null = node.parentElement;
            const same = parent
              ? [...parent.children].filter((child) => child.tagName.toLowerCase() === tag)
              : [];
            parts.unshift(same.length > 1 ? `${tag}:nth-of-type(${same.indexOf(node) + 1})` : tag);
            node = parent;
          }
          return parts.join(" > ");
        };
        return [...main.querySelectorAll("section")].slice(0, 2).map((card) => {
          const r = card.getBoundingClientRect();
          return {
            selector: selectorOf(card),
            tag: "section",
            text: card.textContent ?? "",
            rect: { x: r.x + scrollX, y: r.y + scrollY, w: r.width, h: r.height },
          };
        });
      });
    expect(ends[1]!.rect.y - (ends[0]!.rect.y + ends[0]!.rect.h)).toBe(24);

    // E. ⌥S keeps it: Inspect the first card, hold ⌥ over the second, press S.
    const inspectButton = designCanvas(page).getByRole("button", { name: "Inspect", exact: true });
    await inspectButton.click();
    const first = await over(page, "Pricing", ".price-card", { at: [0.5, 0.04] });
    await page.mouse.move(first.x, first.y);
    await page.mouse.click(first.x, first.y);
    const inspector = page.getByRole("dialog", { name: /^Inspector, / });
    await expect(inspector).toBeVisible({ timeout: 10_000 });
    const second = await over(page, "Pricing", ".price-card", { nth: 1, at: [0.5, 0.04] });
    await page.mouse.move(second.x, second.y);
    await page.keyboard.down("Alt");
    await page.mouse.move(second.x + 1, second.y);
    await expect(
      page.locator("[data-design-measure] [data-measure-label]").filter({ hasText: /^24$/u }),
    ).toHaveCount(1);
    await page.keyboard.press("s");
    await expect(page.locator('[role="status"]', { hasText: "Kept the measurement" })).toHaveCount(
      1,
    );
    await shoot(page, testInfo, "keep-alt-s");
    await page.keyboard.up("Alt");
    await expect
      .poll(
        async () =>
          ((await savedCanvas(aiden.userDataDir)) as unknown as Doc).frames.find(
            (frame) => frame.id === frameId,
          )?.measures,
      )
      .toMatchObject([
        {
          relation: "apart",
          state: "ok",
          gaps: { vertical: 24 },
          from: { selector: ends[0]!.selector, tag: "section" },
          to: { selector: ends[1]!.selector, tag: "section" },
        },
      ]);
    await page.keyboard.press("Escape");
    await expect(inspector).toHaveCount(0);
    // The popover hands focus back to the canvas before the second Esc leaves Inspect.
    await expect(page.locator(".studio-canvas")).toBeFocused();
    await page.keyboard.press("Escape");
    await expect(inspectButton).toHaveAttribute("aria-pressed", "false");
    const label = designCanvas(page).getByRole("button", {
      name: /^Measurement: 24 px apart vertically, from section "Starter/u,
    });
    await expect(label).toBeVisible();
    await expect(label).toHaveText("24 px");
    // The label button reads in the canvas's mini monospace type, not the button default.
    const type = await label.evaluate((element) => {
      const probe = document.createElement("span");
      probe.style.cssText = "font-family: var(--font-mono); font-size: var(--text-mini)";
      document.body.append(probe);
      const want = getComputedStyle(probe);
      const have = getComputedStyle(element);
      const result = {
        want: [want.fontFamily, want.fontSize],
        have: [have.fontFamily, have.fontSize],
      };
      probe.remove();
      return result;
    });
    expect(type.have).toEqual(type.want);

    // canvas_read lists it, with both selectors and the note.
    const composer = page.locator("textarea").first();
    const readPrompt = "Board tools: read the canvas.";
    const read = lmStudio.enqueueToolScenario!({
      prompt: readPrompt,
      calls: [{ name: "canvas_read", arguments: {} }],
      finalText: "Read it.",
    });
    await composer.fill(readPrompt);
    await composer.press("Enter");
    await expect.poll(() => read.completed, { timeout: 30_000 }).toBe(true);
    const answer = JSON.stringify(read.results[0]?.content ?? "");
    expect(answer).toContain(ends[0]!.selector.replace(/"/gu, '\\"'));
    expect(answer).toMatch(/\\"vertical\\":\s*24/u);
    expect(answer).toContain("Measurements the person kept on their app and design pages");

    // F. A tag change makes both ends stale; the numbers stay. Undoing it finds them; a class change keeps them.
    const pricingFile = path.join(aiden.workspaceDir, "src", "Pricing.tsx");
    const original = await readFile(FIXTURE_PRICING, "utf8");
    await writeFile(pricingFile, TITLE_AFTER_TAG_EDIT(original));
    const staleLabel = designCanvas(page).getByRole("button", {
      name: /^Measurement: 24 px apart vertically, .*, not found$/u,
    });
    await expect(staleLabel).toBeVisible({ timeout: 20_000 });
    // A stale label sits on an opaque surface, whatever the page under it shows.
    const background = await staleLabel.evaluate(
      (element) => getComputedStyle(element).backgroundColor,
    );
    const alpha = Number(
      (/\/\s*([\d.]+)\)$/u.exec(background) ?? /^rgba\(.*,\s*([\d.]+)\)$/u.exec(background))?.[1] ??
        1,
    );
    expect(alpha, background).toBe(1);
    await expect
      .poll(
        async () =>
          ((await savedCanvas(aiden.userDataDir)) as unknown as Doc).frames.find(
            (frame) => frame.id === frameId,
          )?.measures,
      )
      .toMatchObject([{ state: "stale", gaps: { vertical: 24 } }]);
    await designCanvas(page).getByRole("button", { name: "Fit to screen" }).click();
    await shoot(page, testInfo, "kept-stale");
    await writeFile(pricingFile, original);
    await expect(label).toBeVisible({ timeout: 20_000 });
    await expect(label).not.toHaveAccessibleName(/not found$/u);
    await shoot(page, testInfo, "kept-ok");
    await writeFile(
      pricingFile,
      original.replace(/className="price-card"/gu, 'className="price-card price-card-wide"'),
    );
    await page.waitForTimeout(2000);
    await expect(label).not.toHaveAccessibleName(/not found$/u);

    // G. From the keyboard: Tab to the label, Enter, Remove; ⌘Z brings it back.
    await label.focus();
    await page.keyboard.press("Enter");
    const popover = page.getByRole("dialog", { name: "Kept measurement" });
    await expect(popover).toBeVisible();
    await expect(popover).toContainText("24 px apart vertically");
    expect(
      await auditAccessibility(page, {
        surface: "Kept measurement",
        include: "[data-radix-popper-content-wrapper]",
      }),
    ).toEqual([]);
    await shoot(page, testInfo, "kept-popover");
    await popover.getByRole("button", { name: "Remove" }).focus();
    await page.keyboard.press("Enter");
    await expect(label).toHaveCount(0);
    await expect(designCanvas(page)).toBeFocused();
    await expect
      .poll(
        async () =>
          ((await savedCanvas(aiden.userDataDir)) as unknown as Doc).frames.find(
            (frame) => frame.id === frameId,
          )?.measures,
      )
      .toBeUndefined();
    await page.keyboard.press(`${mod}+z`);
    await expect(label).toBeVisible();

    // Keep on the inspector's To parent row keeps the card inside its parent, main.
    await inspectButton.click();
    await page.mouse.move(first.x, first.y);
    await page.mouse.click(first.x, first.y);
    await expect(inspector).toBeVisible({ timeout: 10_000 });
    const keep = inspector.getByRole("button", { name: "Keep this measurement" });
    await expect(keep).not.toHaveAttribute("aria-disabled", "true");
    await shoot(page, testInfo, "keep-button");
    await keep.focus();
    await page.keyboard.press("Enter");
    await expect(page.locator('[role="status"]', { hasText: "Kept the measurement" })).toHaveCount(
      1,
    );
    await expect
      .poll(async () => {
        const measures = ((await savedCanvas(aiden.userDataDir)) as unknown as Doc).frames.find(
          (frame) => frame.id === frameId,
        )?.measures as unknown[] | undefined;
        return measures?.[measures.length - 1];
      })
      .toMatchObject({
        relation: "inside",
        from: { selector: ends[0]!.selector },
        to: { tag: "main" },
        gaps: { kind: "inside" },
      });
    await page.keyboard.press("Escape");
    await expect(inspector).toHaveCount(0);
    await expect(page.locator(".studio-canvas")).toBeFocused();
    await page.keyboard.press("Escape");
    await expect(inspectButton).toHaveAttribute("aria-pressed", "false");

    // Two notes far apart, so Tidy up would have something to do if it ran with the flag off.
    await editCanvas(aiden, chatId, (doc) => ({
      ...doc,
      frames: [
        ...doc.frames,
        {
          id: "note-a",
          kind: "note",
          title: "Note A",
          text: "A",
          x: 2000,
          y: 900,
          w: 200,
          h: 120,
          pageId: doc.frames[0]!.pageId,
          createdBy: "person",
        },
        {
          id: "note-b",
          kind: "note",
          title: "Note B",
          text: "B",
          x: 2600,
          y: 1500,
          w: 200,
          h: 120,
          pageId: doc.frames[0]!.pageId,
          createdBy: "person",
        },
      ],
    }));

    // H. With live apps off: ⌘F is Find in chat, ⇧T and the copy keys do nothing, the measurement isn't drawn,
    // and Settings → Keyboard shortcuts has no Find a frame.
    const offPage = await aiden.relaunch(undefined, LIVE_OFF);
    await setDisplayWidth(aiden.app, 1440);
    await setWindowWidth(aiden.app, offPage, 1440);
    await expect(designCanvas(offPage)).toBeVisible({ timeout: 20_000 });
    await expect(designCanvas(offPage).getByRole("button", { name: "Find a frame" })).toHaveCount(
      0,
    );
    await expect(designCanvas(offPage).getByRole("button", { name: /^Measurement:/u })).toHaveCount(
      0,
    );
    const before = await settledCanvas(aiden);
    await designCanvas(offPage).focus();
    await offPage.keyboard.press(`${mod}+f`);
    await expect(findDialog(offPage)).toHaveCount(0);
    await expect(offPage.getByRole("searchbox", { name: "Find in chat" })).toBeVisible();
    await offPage.keyboard.press("Escape");
    await designCanvas(offPage).focus();
    await offPage.keyboard.press("Shift+T");
    await aiden.app.evaluate(({ clipboard }) => clipboard.clear());
    await offPage.keyboard.press(`${mod}+Shift+C`);
    const after = await settledCanvas(aiden);
    expect(content(after)).toEqual(content(before));
    expect(after.revision).toBe(before.revision);
    expect(await aiden.app.evaluate(({ clipboard }) => clipboard.readImage().isEmpty())).toBe(true);
    await expect(offPage.getByText("Copied as an image.")).toHaveCount(0);
    await offPage.getByRole("button", { name: "Settings", exact: true }).click();
    await offPage
      .getByRole("navigation", { name: "Settings" })
      .getByRole("button", { name: "Preferences", exact: true })
      .click();
    await offPage.getByRole("tab", { name: "Keyboard shortcuts", exact: true }).click();
    await expect(
      offPage.getByRole("heading", { level: 1, name: "Preferences", exact: true }),
    ).toBeVisible();
    await expect(offPage.getByText("Find a frame", { exact: true })).toHaveCount(0);
  },
);

live(
  "Settings → Keyboard shortcuts lists Find a frame and the canvas keys with live apps on",
  async ({ aiden }, testInfo) => {
    const { page } = aiden;
    await openLiveChatForSettings(aiden);
    await page.getByRole("button", { name: "Settings", exact: true }).click();
    await page
      .getByRole("navigation", { name: "Settings" })
      .getByRole("button", { name: "Preferences", exact: true })
      .click();
    await page.getByRole("tab", { name: "Keyboard shortcuts", exact: true }).click();
    await page.getByRole("searchbox", { name: "Search keyboard shortcuts" }).fill("frame");
    await expect(
      page.getByRole("button", { name: "Change shortcut for Find a frame" }),
    ).toBeVisible();
    await shoot(page, testInfo, "settings-find-a-frame");
    await page.getByRole("searchbox", { name: "Search keyboard shortcuts" }).fill("image");
    await expect(page.getByText("Copy as image", { exact: true })).toBeVisible();
  },
);

async function openLiveChatForSettings(aiden: AidenE2e): Promise<void> {
  await finishLmStudioOnboarding(aiden.page);
  await waitForToastsToClear(aiden.page);
  await setDisplayWidth(aiden.app, 1440);
  await setWindowWidth(aiden.app, aiden.page, 1440);
}

/** Every .png under these folders (node_modules left out), for "Copy as image writes no file". */
async function pngFiles(roots: string[]): Promise<string[]> {
  const found: string[] = [];
  const walk = async (dir: string, depth: number): Promise<void> => {
    if (depth > 6) return;
    const entries = await readdir(dir, { withFileTypes: true }).catch(() => []);
    for (const entry of entries) {
      if (entry.name === "node_modules" || entry.isSymbolicLink()) continue;
      const full = path.join(dir, entry.name);
      if (entry.isDirectory()) await walk(full, depth + 1);
      else if (entry.name.endsWith(".png")) found.push(full);
    }
  };
  for (const root of roots) await walk(root, 0);
  return found.sort();
}
