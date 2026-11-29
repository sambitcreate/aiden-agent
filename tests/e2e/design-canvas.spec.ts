import { mkdir, readdir, readFile, rm, writeFile } from "node:fs/promises";
import path from "node:path";
import { deflateSync } from "node:zlib";
import type { ElectronApplication, Locator, Page } from "@playwright/test";
import {
  canvasRegion,
  capture,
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
  test,
  waitForToastsToClear,
} from "./fixtures";

test.use({
  workspaceSeed: true,
});

const NOTE_TEXT = "Hero: a bigger headline and a softer call to action.";

function page_(title: string, headline: string, accent: string): string {
  return `<!doctype html>
<html>
  <head>
    <meta charset="utf-8" />
    <title>${title}</title>
    <style>
      body { margin: 0; font: 16px/1.5 system-ui, sans-serif; color: #1d1d1f; background: #fbfaf7; }
      header { display: flex; justify-content: space-between; padding: 20px 48px; }
      main { padding: 72px 48px; }
      h1 { margin: 0 0 16px; font-size: 56px; line-height: 1.05; letter-spacing: -0.02em; }
      p { max-width: 520px; color: #55555a; }
      a.cta { display: inline-block; margin-top: 24px; padding: 12px 22px; border-radius: 12px; background: ${accent}; color: white; text-decoration: none; }
    </style>
  </head>
  <body>
    <header><strong>Northwind</strong><span>Pricing · Docs · Sign in</span></header>
    <main>
      <h1>${headline}</h1>
      <p>Plan, build and ship with one calm workspace for the whole team.</p>
      <a class="cta" href="#">Get started</a>
    </main>
  </body>
</html>
`;
}

const CRC_TABLE = Array.from({ length: 256 }, (_, n) => {
  let c = n;
  for (let k = 0; k < 8; k += 1) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
  return c >>> 0;
});

function crc32(bytes: Buffer): number {
  let c = 0xffffffff;
  for (const byte of bytes) c = CRC_TABLE[(c ^ byte) & 0xff] ^ (c >>> 8);
  return (c ^ 0xffffffff) >>> 0;
}

function pngChunk(type: string, data: Buffer): Buffer {
  const length = Buffer.alloc(4);
  length.writeUInt32BE(data.length);
  const body = Buffer.concat([Buffer.from(type, "latin1"), data]);
  const crc = Buffer.alloc(4);
  crc.writeUInt32BE(crc32(body));
  return Buffer.concat([length, body, crc]);
}

/** A soft two-colour gradient as a real 320 × 240 RGB PNG. */
function gradientPng(): Buffer {
  const width = 320;
  const height = 240;
  const rows = Buffer.alloc((width * 3 + 1) * height);
  for (let y = 0; y < height; y += 1) {
    const row = y * (width * 3 + 1);
    rows[row] = 0; // No filter.
    for (let x = 0; x < width; x += 1) {
      const t = (x / width + y / height) / 2;
      const offset = row + 1 + x * 3;
      rows[offset] = Math.round(120 + 110 * t);
      rows[offset + 1] = Math.round(180 + 40 * t);
      rows[offset + 2] = Math.round(240 - 80 * t);
    }
  }
  const header = Buffer.alloc(13);
  header.writeUInt32BE(width, 0);
  header.writeUInt32BE(height, 4);
  header[8] = 8; // Bit depth.
  header[9] = 2; // Truecolour.
  return Buffer.concat([
    Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
    pngChunk("IHDR", header),
    pngChunk("IDAT", deflateSync(rows)),
    pngChunk("IEND", Buffer.alloc(0)),
  ]);
}

/** Answers the next Open dialog with this file, the way a person picking it would. */
async function answerNextPick(
  app: ElectronApplication,
  file: string,
): Promise<void> {
  await app.evaluate(({ dialog }, chosen) => {
    dialog.showOpenDialog = (async () => ({
      canceled: false,
      filePaths: [chosen],
    })) as unknown as typeof dialog.showOpenDialog;
  }, file);
}

async function addNote(page: Page): Promise<void> {
  await designCanvas(page).getByRole("button", { name: "Note", exact: true }).click();
}

async function addFromMenu(page: Page, item: string): Promise<void> {
  await designCanvas(page).getByRole("button", { name: "Add" }).click();
  const entry = page.getByRole("menuitem", { name: item });
  await expect(entry).toBeEnabled();
  await entry.click();
  await expect(entry).toHaveCount(0);
}

const frame = (page: Page, title: string) =>
  designCanvas(page).getByRole("group", { name: title, exact: true });
const pageInFrame = (page: Page, title: string) =>
  designCanvas(page).frameLocator(`iframe[title="${title}"]`);
const zoomToolbar = (page: Page) =>
  designCanvas(page).getByRole("toolbar", { name: "Zoom" });

/**
 * Brings one frame up close the way a person would: fit the whole canvas,
 * click the frame, then Fit selection (⇧2). A row of full-size pages is too
 * wide to run live once everything fits, so this is how a page goes live.
 */
async function zoomToFrame(page: Page, title: string): Promise<void> {
  await zoomToolbar(page)
    .getByRole("button", { name: "Fit to screen" })
    .click();
  await frame(page, title).click();
  await page.keyboard.press("Shift+Digit2");
  await expect.poll(() => zoomPercent(page)).toBeGreaterThanOrEqual(25);
}

/** Every frame's canvas position, by title. */
async function framePositions(page: Page): Promise<Record<string, string>> {
  return designCanvas(page)
    .locator(".react-flow__node")
    .evaluateAll((nodes) =>
      Object.fromEntries(
        nodes.map((node) => [
          node.querySelector('[role="group"]')?.getAttribute("aria-label") ??
            "",
          (node as HTMLElement).style.transform,
        ]),
      ),
    );
}

/** Clicks the canvas's own background, clear of its frames and controls. */
async function clickEmptyCanvas(page: Page): Promise<void> {
  const pane = designCanvas(page).locator(".react-flow__pane");
  const box = (await pane.boundingBox())!;
  await pane.click({ position: { x: box.width / 2, y: 6 } });
}

async function zoomPercent(page: Page): Promise<number> {
  const label = await zoomToolbar(page)
    .getByRole("button", { name: /^Zoom \d+%, reset to 100%$/u })
    .getAttribute("aria-label");
  return Number(/(\d+)%/u.exec(label ?? "")?.[1] ?? Number.NaN);
}

/** The saved canvas files, parsed. */
async function savedCanvases(userDataDir: string): Promise<
  Array<{
    version: number;
    frames: Array<{ kind: string; text?: string; title: string; pageId: string }>;
    pages: Array<{ id: string; name: string; namedFor?: string }>;
    chatPages: Record<string, string>;
  }>
> {
  const root = path.join(userDataDir, "design-canvases");
  let names: string[] = [];
  try {
    names = (await readdir(root)).filter((name) => name.endsWith(".json"));
  } catch {
    return [];
  }
  return Promise.all(
    names.map(async (name) =>
      JSON.parse(await readFile(path.join(root, name), "utf8")),
    ),
  );
}

/**
 * Each chat's view of the workspace canvas (the page it shows and where it
 * looks on each page), which main keeps apart from the shared document. Main
 * writes it at most once a second.
 */
async function savedViews(
  userDataDir: string,
): Promise<Array<{ pageId: string; viewports: Record<string, { x: number; y: number; zoom: number }> }>> {
  const root = path.join(userDataDir, "design-canvas-views");
  let names: string[] = [];
  try {
    names = (await readdir(root)).filter((name) => name.endsWith(".json"));
  } catch {
    return [];
  }
  const files = await Promise.all(names.map(async (name) => JSON.parse(await readFile(path.join(root, name), "utf8"))));
  return files.flatMap((file) => Object.values(file as Record<string, { pageId: string; viewports: Record<string, { x: number; y: number; zoom: number }> }>));
}

async function openDesignChat(
  app: ElectronApplication,
  page: Page,
): Promise<void> {
  await finishLmStudioOnboarding(page);
  await waitForToastsToClear(page);
  await setDisplayWidth(app, 1440);
  await setWindowWidth(app, page, 1440);
  await chooseWorkspace(page, new RegExp(`^${WORKSPACE_NAME}`, "u"));
  await sendFirstMessage(page, "Design the Northwind landing page");
  await typeSlashCommand(page, "/design");
  await expect(
    designCanvas(page).getByText(
      "Ask Aiden to design something, or add a note.",
    ),
  ).toBeVisible();
}

test("the design canvas keeps notes and workspace pages across a reload, follows edits on disk and stops live pages when zoomed out", async ({
  aiden,
}) => {
  const { app, workspaceDir, userDataDir } = aiden;
  let page = aiden.page;
  const designDir = path.join(workspaceDir, "design");
  await mkdir(designDir, { recursive: true });
  const hero = path.join(designDir, "hero.html");
  const pricing = path.join(designDir, "pricing.html");
  await writeFile(hero, page_("Hero", "Ship faster", "#3b6cf6"));
  await writeFile(
    pricing,
    page_("Pricing", "Simple pricing for every team", "#1f9d6b"),
  );
  await writeFile(path.join(designDir, "swatch.png"), gradientPng());

  await openDesignChat(app, page);
  await capture(page, "1440-canvas-empty");

  // A note takes the focus as soon as it is added, ready for typing.
  await addNote(page);
  const noteText = frame(page, "Note").getByRole("textbox", {
    name: "Note text",
  });
  await expect(noteText).toBeFocused();
  await page.keyboard.type(NOTE_TEXT);
  await expect(noteText).toHaveText(NOTE_TEXT);

  await addFromMenu(page, "Group");
  await expect(frame(page, "Group")).toBeVisible();

  // Workspace pages come in through the Open dialog and run live.
  await answerNextPick(app, hero);
  await addFromMenu(page, "File…");
  await expect(frame(page, "hero.html")).toBeVisible();
  await expect(pageInFrame(page, "hero.html").locator("h1")).toHaveText(
    "Ship faster",
  );
  await answerNextPick(app, pricing);
  await addFromMenu(page, "File…");
  await expect(pageInFrame(page, "pricing.html").locator("h1")).toHaveText(
    "Simple pricing for every team",
  );
  await answerNextPick(app, path.join(designDir, "swatch.png"));
  await addFromMenu(page, "Image…");
  await expect(
    frame(page, "swatch.png").getByRole("img", { name: "swatch.png" }),
  ).toHaveJSProperty("complete", true);

  // Frames added in a row sit side by side, so the whole canvas fits at a zoom
  // too small to run pages live.
  await zoomToolbar(page)
    .getByRole("button", { name: "Fit to screen" })
    .click();
  await capture(page, "1440-canvas-overview");

  // Fitting the selected page brings it up close, live, with its resize handles.
  await zoomToFrame(page, "hero.html");
  await expect(pageInFrame(page, "hero.html").locator("h1")).toBeVisible();
  await expect(
    designCanvas(page).locator(".react-flow__node.selected"),
  ).toHaveCount(1);
  await capture(page, "1440-canvas-frames-selected");

  await designCanvas(page).getByRole("button", { name: "Add" }).click();
  await expect(page.getByRole("menuitem", { name: "Group" })).toBeVisible();
  await capture(page, "1440-canvas-add-menu");
  await page.keyboard.press("Escape");
  await expect(page.getByRole("menuitem", { name: "Group" })).toHaveCount(0);

  // Everything is saved, then comes back where it was after a reload.
  await expect
    .poll(async () => {
      const [doc] = await savedCanvases(userDataDir);
      const [view] = await savedViews(userDataDir);
      if (!doc) return null;
      // Where the person looks is this chat's view, saved apart from the canvas.
      const viewport = view?.viewports[doc.pages[0]!.id];
      return {
        kinds: doc.frames.map((saved) => saved.kind).sort(),
        note: doc.frames.find((saved) => saved.kind === "note")?.text,
        zoomedIn: viewport !== undefined && viewport.zoom >= 0.25,
      };
    })
    .toEqual({
      kinds: ["file", "file", "group", "image", "note"],
      note: NOTE_TEXT,
      zoomedIn: true,
    });
  const before = await framePositions(page);
  expect(Object.keys(before).sort()).toEqual([
    "Group",
    "Note",
    "hero.html",
    "pricing.html",
    "swatch.png",
  ]);
  await reloadWhenSaved(page);
  page = aiden.page;
  await expect(frame(page, "hero.html")).toBeVisible();
  await expect.poll(() => framePositions(page)).toEqual(before);
  await expect(
    frame(page, "Note").getByRole("textbox", { name: "Note text" }),
  ).toHaveText(NOTE_TEXT);
  await expect(pageInFrame(page, "hero.html").locator("h1")).toHaveText(
    "Ship faster",
  );

  // An edit on disk reaches the live page within two seconds.
  await writeFile(hero, page_("Hero", "Ship calmer", "#3b6cf6"));
  await expect(pageInFrame(page, "hero.html").locator("h1")).toHaveText(
    "Ship calmer",
    { timeout: 2_000 },
  );

  // Double-clicking a page enters it; Escape leaves.
  await frame(page, "hero.html").dblclick();
  await expect(
    designCanvas(page).locator('iframe[title="hero.html"]'),
  ).toHaveAttribute("tabindex", "0");
  await capture(page, "1440-canvas-frame-entered");
  await clickEmptyCanvas(page);
  await expect(
    designCanvas(page).locator('iframe[title="hero.html"]'),
  ).toHaveAttribute("tabindex", "-1");

  // A page removed from disk says so and offers to remove its frame.
  await zoomToFrame(page, "pricing.html");
  await expect(pageInFrame(page, "pricing.html").locator("h1")).toBeVisible();
  await rm(pricing);
  await expect(
    frame(page, "pricing.html").getByText("File not found"),
  ).toBeVisible({
    timeout: 10_000,
  });
  await expect(
    frame(page, "pricing.html").getByRole("button", { name: "Remove frame" }),
  ).toBeVisible();
  await capture(page, "1440-canvas-file-not-found");

  // The same canvas at 1000 px, with the sidebar collapsed to give it room.
  await setWindowWidth(app, page, 1000);
  await page.getByRole("button", { name: "Hide sidebar" }).click();
  await zoomToolbar(page)
    .getByRole("button", { name: "Fit to screen" })
    .click();
  await capture(page, "1000-canvas-frames");
  await zoomToFrame(page, "hero.html");
  await frame(page, "hero.html").dblclick();
  await expect(
    designCanvas(page).locator('iframe[title="hero.html"]'),
  ).toHaveAttribute("tabindex", "0");
  await capture(page, "1000-canvas-frame-entered");
  await clickEmptyCanvas(page);
  await page.getByRole("button", { name: "Show sidebar" }).click();
  await setWindowWidth(app, page, 1440);

  // Zoomed out to 20 % or less, no page runs live: each shows its snapshot.
  while ((await zoomPercent(page)) > 20) {
    await zoomToolbar(page).getByRole("button", { name: "Zoom out" }).click();
  }
  await expect(designCanvas(page).locator("iframe")).toHaveCount(0);
  await expect(frame(page, "hero.html")).toBeVisible();
  await capture(page, "1440-canvas-zoomed-out");

  // A frame is renamed from its title: double-click, type, Return.
  // The note's body is its text field, so select it by its title before fitting it.
  const noteTitle = frame(page, "Note").getByText("Note", { exact: true });
  await noteTitle.click();
  await page.keyboard.press("Shift+Digit2");
  await expect.poll(() => zoomPercent(page)).toBeGreaterThanOrEqual(100);
  await noteTitle.dblclick();
  const nameField = designCanvas(page).getByRole("textbox", { name: "Frame name" });
  await expect(nameField).toBeFocused();
  await nameField.fill("Ideas");
  await capture(page, "1440-canvas-frame-rename");
  await nameField.press("Enter");
  await expect(frame(page, "Ideas")).toBeVisible();
  await expect(nameField).toHaveCount(0);
  await zoomToolbar(page).getByRole("button", { name: "Fit to screen" }).click();

  // Pages: the picker adds an empty page and shows it; each page keeps its own frames.
  const picker = designCanvas(page).getByRole("button", { name: /^Page: /u });
  await expect(picker).toHaveAccessibleName("Page: Page 1");
  await picker.click();
  await expect(page.getByRole("menuitem", { name: "New page" })).toBeVisible();
  await capture(page, "1440-canvas-page-menu");
  await page.getByRole("menuitem", { name: "New page" }).click();
  await expect(picker).toHaveAccessibleName("Page: Page 2");
  await expect(frame(page, "hero.html")).toHaveCount(0);
  await expect(designCanvas(page).getByText("Ask Aiden to design something, or add a note.")).toBeVisible();
  await addNote(page);
  await page.keyboard.type("Second page");
  await capture(page, "1440-canvas-second-page");

  await picker.click();
  await page.getByRole("menuitemradio", { name: "Page 1" }).click();
  await expect(picker).toHaveAccessibleName("Page: Page 1");
  await expect(frame(page, "hero.html")).toBeVisible();
  await expect(frame(page, "Note")).toHaveCount(0);
  await expect
    .poll(async () => {
      const [doc] = await savedCanvases(userDataDir);
      const [view] = await savedViews(userDataDir);
      if (!doc) return null;
      return {
        version: doc.version,
        pages: doc.pages.map((entry) => entry.name),
        // The page on screen is this chat's view, not part of the shared canvas.
        onScreen: doc.pages.find((entry) => entry.id === view?.pageId)?.name,
        renamed: doc.frames.some((saved) => saved.title === "Ideas"),
        secondPage: doc.frames.filter((saved) => saved.pageId === doc.pages[1]?.id).map((saved) => saved.text),
      };
    })
    .toEqual({
      version: 3,
      pages: ["Page 1", "Page 2"],
      onScreen: "Page 1",
      renamed: true,
      secondPage: ["Second page"],
    });
});

/** Whether the fake model was sent this text in any completion request. */
function modelSaw(requests: Array<{ body: unknown }>, text: string): boolean {
  return requests.some((request) => JSON.stringify(request.body ?? "").includes(text));
}

/** The saved comments of the first canvas. */
async function savedComments(userDataDir: string): Promise<Array<{ note: string; state: string; anchorState: string; queued?: boolean; anchor?: { tag: string; text: string } }>> {
  const [doc] = (await savedCanvases(userDataDir)) as unknown as Array<{ comments: Array<{ note: string; state: string; anchorState: string; queued?: boolean; anchor?: { tag: string; text: string } }> }>;
  return doc?.comments ?? [];
}

test("a comment on a page's element goes to Aiden with the next send and resolves after the page changes", async ({
  aiden,
}) => {
  const { app, page, workspaceDir, userDataDir, lmStudio } = aiden;
  const designDir = path.join(workspaceDir, "design");
  await mkdir(designDir, { recursive: true });
  const hero = path.join(designDir, "hero.html");
  await writeFile(hero, page_("Hero", "Ship faster", "#3b6cf6"));
  await openDesignChat(app, page);
  await answerNextPick(app, hero);
  await addFromMenu(page, "File…");
  await expect(pageInFrame(page, "hero.html").locator("h1")).toHaveText("Ship faster");
  await zoomToFrame(page, "hero.html");
  await clickEmptyCanvas(page);

  // C turns on the comment tool; a click on the headline picks it inside the live page.
  await designCanvas(page).getByRole("button", { name: "Comment", exact: true }).click();
  await expect(designCanvas(page).getByRole("button", { name: "Comment", exact: true })).toHaveAttribute("aria-pressed", "true");
  const iframe = (await designCanvas(page).locator('iframe[title="hero.html"]').boundingBox())!;
  const scale = iframe.width / 1280;
  // The headline sits about 160 px down a 1280 px wide page, 100 px in.
  await page.mouse.move(iframe.x + 140 * scale, iframe.y + 165 * scale);
  await page.mouse.click(iframe.x + 140 * scale, iframe.y + 165 * scale);
  const box = designCanvas(page).getByRole("dialog", { name: "New comment" });
  await expect(box).toContainText('hero.html › h1 "Ship faster"');
  await expect(box.getByRole("checkbox", { name: "Send to Aiden" })).toBeChecked();
  await box.getByRole("textbox", { name: "Comment" }).fill("Make the headline bigger and warmer");
  await capture(page, "1440-comment-box");
  await box.getByRole("textbox", { name: "Comment" }).press("Enter");
  await expect(box).toHaveCount(0);

  const pin = designCanvas(page).getByRole("button", { name: /^Comment 1 on hero\.html › h1 "Ship faster"$/u });
  await expect(pin).toBeVisible();
  const tray = page.getByRole("region", { name: "Design comments for Aiden" });
  await expect(tray).toContainText("1 comment for Aiden");
  await tray.getByRole("button", { name: "1 comment for Aiden" }).click();
  await expect(tray).toContainText("Make the headline bigger and warmer");
  await capture(page, "1440-comment-tray");

  await expect
    .poll(() => savedComments(userDataDir))
    .toEqual([
      expect.objectContaining({ note: "Make the headline bigger and warmer", state: "open", queued: true, anchor: expect.objectContaining({ tag: "h1", text: "Ship faster" }) }),
    ]);

  // Send gives Aiden the comments block; the comment turns sent and leaves the tray.
  await tray.getByRole("button", { name: "Send", exact: true }).click();
  await expect.poll(() => modelSaw(lmStudio.requests, "attached-design-comments")).toBe(true);
  expect(modelSaw(lmStudio.requests, "Make the headline bigger and warmer")).toBe(true);
  expect(modelSaw(lmStudio.requests, "Change only these elements unless told otherwise")).toBe(true);
  await expect(tray).toHaveCount(0);
  await expect(designCanvas(page).getByRole("button", { name: /^Comment 1 on .*, sent to Aiden$/u })).toBeVisible();
  await expect.poll(async () => (await savedComments(userDataDir))[0]?.state).toBe("sent");

  // Aiden's edit reloads the page; the headline is still there, so the comment resolves.
  await writeFile(hero, page_("Hero", "Ship faster", "#c2410c"));
  await expect.poll(async () => (await savedComments(userDataDir))[0]?.state, { timeout: 10_000 }).toBe("resolved");
  await expect(designCanvas(page).getByRole("button", { name: /^Comment 1 on / })).toHaveCount(0);

  // All comments lists it under Resolved, and it can be opened and reopened.
  await designCanvas(page).getByRole("button", { name: "All comments" }).click();
  const panel = page.getByRole("dialog", { name: "All comments" });
  await panel.getByRole("radio", { name: "Resolved" }).click();
  await expect(panel).toContainText("Make the headline bigger and warmer");
  await capture(page, "1440-comment-all-resolved");
  await panel.getByRole("button", { name: /Make the headline bigger and warmer/u }).click();
  const opened = designCanvas(page).getByRole("dialog", { name: "Comment" });
  await expect(opened).toContainText("Resolved");
  await opened.getByRole("button", { name: "Reopen" }).click();
  await expect.poll(async () => (await savedComments(userDataDir))[0]?.state).toBe("open");

  // A free pin on the canvas, with a mark drawn, kept as a plain comment.
  await page.keyboard.press("Escape");
  await expect(opened).toHaveCount(0);
  await zoomToolbar(page).getByRole("button", { name: "Fit to screen" }).click();
  await zoomToolbar(page).getByRole("button", { name: "Zoom out" }).click();
  await zoomToolbar(page).getByRole("button", { name: "Zoom out" }).click();
  const pane = designCanvas(page).locator(".react-flow__pane");
  const paneBox = (await pane.boundingBox())!;
  const spot = { x: paneBox.x + 90, y: paneBox.y + paneBox.height - 150 };
  await page.mouse.click(spot.x, spot.y);
  const free = designCanvas(page).getByRole("dialog", { name: "New comment" });
  await expect(free).toContainText("Canvas");
  await free.getByRole("button", { name: "Draw marks" }).click();
  await page.mouse.move(spot.x - 40, spot.y - 40);
  await page.mouse.down();
  await page.mouse.move(spot.x + 30, spot.y - 70, { steps: 4 });
  await page.mouse.move(spot.x + 100, spot.y - 40, { steps: 4 });
  await page.mouse.up();
  await free.getByRole("checkbox", { name: "Send to Aiden" }).click();
  await free.getByRole("textbox", { name: "Comment" }).fill("Room for a testimonial here");
  await capture(page, "1440-comment-free-pin-marks");
  await free.getByRole("button", { name: "Save" }).click();
  await expect.poll(async () => (await savedComments(userDataDir)).length).toBe(2);
  await expect(page.getByRole("region", { name: "Design comments for Aiden" })).toHaveCount(0);
  await capture(page, "1440-comment-pins");
});

/**
 * Reloads once the app holds no unsaved canvas work. The file on disk can
 * catch up a moment before the canvas clears its saving state, and a reload
 * in that gap is stopped by the unsaved-changes prompt, as it would be for a
 * person.
 */
async function reloadWhenSaved(page: Page): Promise<void> {
  const root = page.locator("html");
  await expect(root).toHaveAttribute("data-aiden-dirty", "0");
  await expect(root).toHaveAttribute("data-aiden-saving", "0");
  await page.reload();
}

type SavedFrame = {
  id: string;
  kind: string;
  title: string;
  text?: string;
  shape?: string;
  groupId?: string;
  x: number;
  y: number;
  w: number;
  h: number;
  ends?: Array<{ x: number; y: number; frameId?: string }>;
  points?: unknown[];
  handles?: unknown[];
  size?: string;
  color?: string;
  fill?: string;
  paper?: string;
  printMode?: string;
  radius?: number;
  guide?: string;
  hidden?: boolean;
  locked?: boolean;
  dark?: boolean;
  tweaks?: Record<string, string>;
  tweakVersions?: Array<{ id: string; name: string; tweaks?: Record<string, string>; dark?: boolean }>;
};

async function savedFrames(userDataDir: string): Promise<SavedFrame[]> {
  const [doc] = await savedCanvases(userDataDir);
  return ((doc?.frames ?? []) as unknown as SavedFrame[]);
}

/** Drags across the canvas pane from one point to another, in pixels from the pane's top left. */
async function dragOnCanvas(
  page: Page,
  from: { x: number; y: number },
  to: { x: number; y: number },
): Promise<void> {
  const pane = (await designCanvas(page).locator(".react-flow__pane").boundingBox())!;
  await page.mouse.move(pane.x + from.x, pane.y + from.y);
  await page.mouse.down();
  await page.mouse.move(pane.x + to.x, pane.y + to.y, { steps: 10 });
  await page.mouse.up();
}

/** Presses at the first point and drags through the rest, as a hand drawing would. */
async function dragThrough(page: Page, points: Array<{ x: number; y: number }>): Promise<void> {
  const pane = (await designCanvas(page).locator(".react-flow__pane").boundingBox())!;
  const [first, ...rest] = points;
  await page.mouse.move(pane.x + first!.x, pane.y + first!.y);
  await page.mouse.down();
  for (const point of rest) await page.mouse.move(pane.x + point.x, pane.y + point.y, { steps: 6 });
  await page.mouse.up();
}

async function clickOnCanvas(page: Page, at: { x: number; y: number }): Promise<void> {
  const pane = (await designCanvas(page).locator(".react-flow__pane").boundingBox())!;
  await page.mouse.click(pane.x + at.x, pane.y + at.y);
}

test("the drawing tools make text, an artboard, shapes, an arrow that follows its boxes, and pencil and pen lines", async ({
  aiden,
}) => {
  const { app, page, userDataDir } = aiden;
  await openDesignChat(app, page);
  const canvas = designCanvas(page);
  const tools = canvas.getByRole("toolbar", { name: "Canvas tools" });

  // Frame: drag out an artboard. The tool steps aside for Select once it has drawn.
  await tools.getByRole("button", { name: "Frame", exact: true }).click();
  await expect(tools.getByRole("button", { name: "Frame", exact: true })).toHaveAttribute("aria-pressed", "true");
  await dragOnCanvas(page, { x: 60, y: 120 }, { x: 640, y: 560 });
  await expect(tools.getByRole("button", { name: "Select", exact: true })).toHaveAttribute("aria-pressed", "true");
  await expect.poll(async () => (await savedFrames(userDataDir)).map((entry) => entry.kind)).toEqual(["frame"]);

  // R and O draw shapes inside it, so they belong to it.
  await page.keyboard.press("r");
  await dragOnCanvas(page, { x: 100, y: 200 }, { x: 260, y: 300 });
  await page.keyboard.press("o");
  await dragOnCanvas(page, { x: 420, y: 200 }, { x: 540, y: 320 });
  await expect.poll(async () => (await savedFrames(userDataDir)).map((entry) => entry.shape ?? entry.kind)).toEqual([
    "frame",
    "rect",
    "oval",
  ]);
  const [board, rect, oval] = await savedFrames(userDataDir);
  expect([rect!.groupId, oval!.groupId]).toEqual([board!.id, board!.id]);

  // Shift+L draws an arrow; its ends land on the two shapes and stay joined to them.
  await page.keyboard.press("Shift+L");
  await dragOnCanvas(page, { x: 180, y: 250 }, { x: 480, y: 260 });
  await expect
    .poll(async () => (await savedFrames(userDataDir)).find((entry) => entry.kind === "connector")?.ends?.map((end) => end.frameId))
    .toEqual([rect!.id, oval!.id]);

  // Text: click to place, type, Escape to finish.
  await page.keyboard.press("t");
  await clickOnCanvas(page, { x: 100, y: 160 });
  const textField = canvas.getByRole("textbox", { name: "Text", exact: true });
  await expect(textField).toBeFocused();
  await textField.pressSequentially("Sign-in flow");
  await capture(page, "1440-draw-text-editing");
  await textField.press("Escape");
  await expect.poll(async () => (await savedFrames(userDataDir)).find((entry) => entry.kind === "text")?.text).toBe("Sign-in flow");

  // A double-click on a shape edits its label.
  await canvas.getByRole("group", { name: "Rectangle", exact: true }).dblclick();
  const label = canvas.getByRole("textbox", { name: "Rectangle label" });
  await label.pressSequentially("Sign in");
  await label.press("Escape");
  await expect(canvas.getByRole("group", { name: "Rectangle: Sign in" })).toBeVisible();

  // The pencil draws freehand and stays on; the pen clicks corners and finishes with Return.
  await tools.getByRole("button", { name: "Draw" }).click();
  await page.getByRole("menuitem", { name: /^Pencil/u }).click();
  await dragThrough(page, [
    { x: 80, y: 660 },
    { x: 130, y: 610 },
    { x: 180, y: 680 },
    { x: 230, y: 615 },
    { x: 290, y: 670 },
  ]);
  await expect(tools.getByRole("button", { name: "Draw: Pencil" })).toHaveAttribute("aria-pressed", "true");
  await page.keyboard.press("Shift+P");
  await expect(tools.getByRole("button", { name: "Draw: Pen" })).toHaveAttribute("aria-pressed", "true");
  // Each press shows its point. The path stays within 640 px of the top, so a
  // window the screen keeps shorter than 900 px (a Mac runner) still holds it.
  const penPoints = page.locator(".design-draft-point");
  const pane = await canvas.locator(".react-flow__pane").boundingBox();
  const where = `canvas pane ${JSON.stringify(pane)}`;
  await clickOnCanvas(page, { x: 380, y: 560 });
  await expect(penPoints, where).toHaveCount(1);
  // A drag from the second point gives it a curve.
  await dragOnCanvas(page, { x: 480, y: 640 }, { x: 540, y: 640 });
  await expect(penPoints, where).toHaveCount(2);
  await clickOnCanvas(page, { x: 600, y: 570 });
  await expect(penPoints, where).toHaveCount(3);
  await page.keyboard.press("Enter");
  await expect
    .poll(async () =>
      (await savedFrames(userDataDir))
        .filter((entry) => entry.kind === "stroke")
        .map((entry) => (entry.handles ? `pen ${entry.points?.length}` : "pencil")),
    )
    .toEqual(["pencil", "pen 3"]);
  await clickEmptyCanvas(page);
  await capture(page, "1440-draw-diagram");

  // A selected arrow shows a handle at each end.
  await clickOnCanvas(page, { x: 340, y: 255 });
  await expect(canvas.locator("[data-design-end]")).toHaveCount(2);
  await capture(page, "1440-draw-arrow-selected");
  await clickEmptyCanvas(page);

  // Moving the oval brings the arrow along.
  const arrowBefore = (await savedFrames(userDataDir)).find((entry) => entry.kind === "connector")!.ends!;
  await page.keyboard.press("v");
  await dragOnCanvas(page, { x: 480, y: 290 }, { x: 480, y: 450 });
  await expect
    .poll(async () => (await savedFrames(userDataDir)).find((entry) => entry.kind === "connector")!.ends![1]!.y)
    .toBeGreaterThan(arrowBefore[1]!.y + 100);

  // The Shapes menu lists its tools with their keys.
  await tools.getByRole("button", { name: "Shapes" }).click();
  await expect(page.getByRole("menuitem", { name: /^Rectangle/u })).toBeVisible();
  await expect(page.getByRole("menuitem", { name: /^Arrow/u })).toBeVisible();
  await capture(page, "1440-draw-shapes-menu");
  await page.keyboard.press("Escape");

  // Deleting the rectangle leaves the arrow's end where it was; undo joins it again.
  await canvas.getByRole("group", { name: "Rectangle: Sign in" }).click();
  await page.keyboard.press("Backspace");
  await expect
    .poll(async () => (await savedFrames(userDataDir)).find((entry) => entry.kind === "connector")!.ends![0]!.frameId)
    .toBeUndefined();
  await page.keyboard.press(process.platform === "darwin" ? "Meta+z" : "Control+z");
  await expect
    .poll(async () => (await savedFrames(userDataDir)).find((entry) => entry.kind === "connector")!.ends![0]!.frameId)
    .toBe(rect!.id);
});


test("notes and text take formatting from the bar above them: marks, a link, a list, size and colours", async ({ aiden }) => {
  const { app, page, userDataDir } = aiden;
  const mac = process.platform === "darwin";
  const mod = mac ? "Meta" : "Control";
  // Chromium on a Mac moves by line with ⌘ and the arrows; Home and End do not move the caret there.
  const lineStart = mac ? "Meta+ArrowLeft" : "Home";
  const lineEnd = mac ? "Meta+ArrowRight" : "End";
  const textStart = mac ? "Meta+ArrowUp" : "Control+Home";
  await openDesignChat(app, page);
  const canvas = designCanvas(page);

  // A new note: type three lines, then format them.
  await addNote(page);
  const note = frame(page, "Note").getByRole("textbox", { name: "Note text" });
  await expect(note).toBeFocused();
  await page.keyboard.type("Launch plan");
  await page.keyboard.press("Enter");
  await page.keyboard.type("Draft pricing");
  await page.keyboard.press("Enter");
  await page.keyboard.type("Check brief");
  const bar = page.getByRole("toolbar", { name: "Note formatting" });
  await expect(bar).toBeVisible();

  // Link on the selected word opens the link field; a bare address gets https://.
  for (let index = 0; index < "brief".length; index += 1) await page.keyboard.press("Shift+ArrowLeft");
  await bar.getByRole("button", { name: "Link" }).click();
  const linkField = page.getByRole("textbox", { name: "Link address" });
  await expect(linkField).toBeFocused();
  await linkField.fill("example.com/brief");
  await capture(page, "1440-notes-link");
  await linkField.press("Enter");
  await expect(note).toBeFocused();

  // The second and third lines become a bulleted list from the bar.
  await page.keyboard.press("ArrowUp");
  await page.keyboard.press(lineStart);
  await page.keyboard.press("Shift+ArrowDown");
  await page.keyboard.press(`Shift+${lineEnd}`);
  await bar.getByRole("button", { name: "Bulleted list" }).click();

  // The first line goes bold with the keyboard, and the bar shows it.
  await page.keyboard.press(textStart);
  await page.keyboard.press(`Shift+${lineEnd}`);
  await page.keyboard.press(`${mod}+b`);
  await expect(bar.getByRole("button", { name: "Bold" })).toHaveAttribute("aria-pressed", "true");
  await expect
    .poll(async () => (await savedFrames(userDataDir)).find((entry) => entry.kind === "note")?.text)
    .toBe("**Launch plan**\n- Draft pricing\n- Check [brief](https://example.com/brief)");

  // Size and note colour apply to the whole note.
  await bar.getByRole("button", { name: /^Text size/u }).click();
  await page.getByRole("menuitemradio", { name: "Medium" }).click();
  await bar.getByRole("button", { name: /^Note colour/u }).click();
  await page.getByRole("menuitemradio", { name: "Yellow" }).click();
  await expect
    .poll(async () => {
      const saved = (await savedFrames(userDataDir)).find((entry) => entry.kind === "note");
      return [saved?.size, saved?.fill];
    })
    .toEqual(["medium", "yellow"]);
  await expect(note).toBeFocused();
  await expect(note.locator("b")).toHaveText("Launch plan");
  await expect(note.locator("ul li")).toHaveCount(2);
  await capture(page, "1440-notes-format-bar");
  await page.keyboard.press("Escape");

  // A text item: the bar works on all of it when nobody is editing it.
  await page.keyboard.press("t");
  await clickOnCanvas(page, { x: 60, y: 660 });
  const textField = canvas.getByRole("textbox", { name: "Text", exact: true });
  await expect(textField).toBeFocused();
  await textField.pressSequentially("Checkout");
  await textField.press("Escape");
  await canvas.getByRole("group", { name: "Text: Checkout" }).click();
  const textBar = page.getByRole("toolbar", { name: "Text formatting" });
  await textBar.getByRole("button", { name: "Italic" }).click();
  await textBar.getByRole("button", { name: /^Text colour/u }).click();
  await page.getByRole("menuitemradio", { name: "Blue" }).click();
  await expect
    .poll(async () => {
      const saved = (await savedFrames(userDataDir)).find((entry) => entry.kind === "text");
      return [saved?.text, saved?.color];
    })
    .toEqual(["*Checkout*", "blue"]);
  await page.keyboard.press(lineEnd);
  await capture(page, "1440-text-format-bar");
  await page.keyboard.press("Escape");

  // Comment opens a comment box on the text item.
  await canvas.getByRole("group", { name: "Text: Checkout" }).click();
  await textBar.getByRole("button", { name: "Comment on this text" }).click();
  const commentBox = canvas.getByRole("dialog", { name: "New comment" });
  await expect(commentBox).toContainText("Text");
  await commentBox.getByRole("textbox", { name: "Comment" }).press("Escape");
  await clickEmptyCanvas(page);

  // After a reload the note reads back formatted, link and all.
  await reloadWhenSaved(page);
  const reloaded = frame(aiden.page, "Note").getByRole("textbox", { name: "Note text" });
  await expect(reloaded.locator("b")).toHaveText("Launch plan");
  await expect(reloaded.locator('a[href="https://example.com/brief"]')).toHaveText("brief");
  await expect(designCanvas(aiden.page).getByRole("group", { name: "Text: Checkout" }).locator("i")).toHaveText("Checkout");
});

/** Answers the next Save dialog with this path, the way a person choosing it would. */
async function answerNextSave(app: ElectronApplication, file: string): Promise<void> {
  await app.evaluate(({ dialog }, chosen) => {
    dialog.showSaveDialog = (async () => ({ canceled: false, filePath: chosen })) as unknown as typeof dialog.showSaveDialog;
  }, file);
}

/**
 * The presented page fills the window along one side once its move settles,
 * and nothing else in the app (the sidebar, the Live control) draws over it.
 */
async function expectPresentedAlone(page: Page, title: string): Promise<void> {
  const frame = page.locator(`iframe[title="${title}"]`);
  await expect.poll(async () => {
    const first = await frame.boundingBox();
    await page.waitForTimeout(100);
    const second = await frame.boundingBox();
    if (!first || !second || first.x !== second.x || first.width !== second.width) return "moving";
    const [width, height] = await page.evaluate(() => [window.innerWidth, window.innerHeight]);
    const fits = second.x >= -1 && second.y >= -1 && second.x + second.width <= width + 1 && second.y + second.height <= height + 1;
    const fills = second.width >= width * 0.85 || second.height >= height * 0.85;
    return fits && fills ? "fitted" : `at ${JSON.stringify(second)}`;
  }, { timeout: 10_000 }).toBe("fitted");
  const covered = await page.evaluate(() => {
    const wrapper = document.querySelector("[data-presenting]");
    // Where the sidebar, the middle of the page and the Live control would be.
    const points = [[60, 400], [window.innerWidth / 2, window.innerHeight / 2], [window.innerWidth * 0.45, window.innerHeight - 32]];
    return points.filter(([x, y]) => !wrapper?.contains(document.elementFromPoint(x!, y!) ?? null)).length;
  });
  expect(covered).toBe(0);
}

test("a page downloads as a PNG, a PDF and its own file, and Present walks the page and comes back", async ({ aiden }) => {
  const { app, page, workspaceDir, userDataDir } = aiden;
  const designDir = path.join(workspaceDir, "design");
  const outDir = path.join(userDataDir, "downloads-test");
  await mkdir(designDir, { recursive: true });
  await mkdir(outDir, { recursive: true });
  const hero = path.join(designDir, "hero.html");
  await writeFile(hero, page_("Hero", "Ship faster", "#3b6cf6"));
  await writeFile(path.join(designDir, "pricing.html"), page_("Pricing", "Simple pricing", "#1f9d6b"));

  await openDesignChat(app, page);
  const canvas = designCanvas(page);
  await answerNextPick(app, hero);
  await addFromMenu(page, "File…");
  await answerNextPick(app, path.join(designDir, "pricing.html"));
  await addFromMenu(page, "File…");
  await addNote(page);
  await page.keyboard.type("Ship the pricing page next.");
  await clickEmptyCanvas(page);

  // Download: a 2× picture of the whole page, a PDF on A4, and the file itself.
  const heroFrame = frame(page, "hero.html");
  const pngPath = path.join(outDir, "hero.png");
  await answerNextSave(app, pngPath);
  await heroFrame.getByRole("button", { name: "Download hero.html" }).click();
  await capture(page, "1440-frame-download-menu");
  await page.getByRole("menuitem", { name: "PNG image" }).click();
  await expect.poll(async () => (await readFile(pngPath).catch(() => Buffer.alloc(0))).length, { timeout: 30_000 }).toBeGreaterThan(1000);
  const png = await readFile(pngPath);
  expect(png.subarray(1, 4).toString("latin1")).toBe("PNG");
  // A 1 280 px design width drawn at twice its pixels.
  expect(png.readUInt32BE(16)).toBe(2560);

  await heroFrame.getByRole("button", { name: "Download hero.html" }).click();
  await page.getByRole("menuitemradio", { name: "A4" }).click();
  await expect
    .poll(async () => (await savedFrames(userDataDir)).find((entry) => entry.title === "hero.html")?.paper)
    .toBe("a4");
  const pdfPath = path.join(outDir, "hero.pdf");
  await answerNextSave(app, pdfPath);
  await heroFrame.getByRole("button", { name: "Download hero.html" }).click();
  await page.getByRole("menuitem", { name: "PDF" }).click();
  await expect.poll(async () => (await readFile(pdfPath).catch(() => Buffer.alloc(0))).subarray(0, 5).toString("latin1")).toBe("%PDF-");
  // A4 is 595 × 842 points.
  expect((await readFile(pdfPath)).toString("latin1")).toMatch(/MediaBox\s*\[\s*0 0 595(?:\.\d+)? 842/u);

  const sourcePath = path.join(outDir, "hero-copy.html");
  await answerNextSave(app, sourcePath);
  await heroFrame.getByRole("button", { name: "Download hero.html" }).click();
  await page.getByRole("menuitem", { name: "Original file" }).click();
  await expect.poll(async () => readFile(sourcePath, "utf8").catch(() => "")).toBe(await readFile(hero, "utf8"));

  // Present fills the window and walks the page in reading order, then gives the canvas back.
  const firstPage = (await savedCanvases(userDataDir))[0]!.pages[0]!.id;
  const viewOf = async () => (await savedViews(userDataDir))[0]?.viewports[firstPage];
  // The view is reported 250 ms after the last move; wait until main has written it.
  await expect.poll(viewOf).toBeDefined();
  const before = await viewOf();
  await canvas.getByRole("button", { name: "Present this page" }).click();
  const bar = canvas.getByRole("toolbar", { name: "Presentation" });
  await expect(bar).toContainText("1 of 3 · hero.html");
  await expect(canvas.getByRole("toolbar", { name: "Canvas tools" })).toHaveCount(0);
  const wrapperBox = async () =>
    page.locator('[data-presenting="page"]').evaluate((element) => {
      const rect = element.getBoundingClientRect();
      return [rect.width, rect.height, window.innerWidth, window.innerHeight];
    });
  await expect.poll(async () => {
    const [w, h, iw, ih] = await wrapperBox();
    return w === iw && h === ih;
  }).toBe(true);
  await expect(pageInFrame(page, "hero.html").locator("h1")).toBeVisible();
  await expectPresentedAlone(page, "hero.html");
  // Only the presented frame is drawn, not its neighbours on the page.
  await expect(canvas.locator(".react-flow__node")).toHaveCount(1);
  await expect(page.locator('iframe[title="pricing.html"]')).toHaveCount(0);
  await capture(page, "1440-present");
  await page.keyboard.press("ArrowRight");
  await expect(bar).toContainText("2 of 3 · pricing.html");
  await page.keyboard.press("End");
  await expect(bar).toContainText("3 of 3 · Note");
  await expect(bar.getByRole("button", { name: "Next frame" })).toBeDisabled();
  await page.keyboard.press("Escape");
  await expect(bar).toHaveCount(0);
  await expect(canvas.getByRole("toolbar", { name: "Canvas tools" })).toBeVisible();
  // Views are written at most once a second, so a moved view would be on disk by now.
  await page.waitForTimeout(1_500);
  expect(await viewOf()).toEqual(before);

  // Open full window shows one page alone, taking input, until Close.
  await heroFrame.getByRole("button", { name: "Open hero.html in a full window" }).click();
  const single = canvas.getByRole("toolbar", { name: "Full window" });
  await expect(single).toContainText("hero.html");
  await expect(page.locator('[data-presenting="frame"]')).toBeVisible();
  await expect(pageInFrame(page, "hero.html").locator("h1")).toBeVisible();
  await expectPresentedAlone(page, "hero.html");
  await expect(canvas.locator(".react-flow__node")).toHaveCount(1);
  await capture(page, "1440-open-full-window");
  await single.getByRole("button", { name: "Close full window" }).click();
  await expect(single).toHaveCount(0);
  await expect(canvas.locator(".react-flow__node")).toHaveCount(3);
});

test("the side panel edits the selected item, lists the page's layers to hide, lock, rename and reorder, and shows a page's code", async ({
  aiden,
}) => {
  const { app, page, workspaceDir, userDataDir } = aiden;
  const designDir = path.join(workspaceDir, "design");
  await mkdir(designDir, { recursive: true });
  const hero = path.join(designDir, "hero.html");
  await writeFile(hero, page_("Hero", "Ship faster", "#3b6cf6"));

  await openDesignChat(app, page);
  const canvas = designCanvas(page);
  await answerNextPick(app, hero);
  await addFromMenu(page, "File…");
  await addNote(page);
  await page.keyboard.type("Launch plan");
  await clickEmptyCanvas(page);
  const tools = canvas.getByRole("toolbar", { name: "Canvas tools" });
  // Scroll the page up out of the way, so there is room below it however small the window is.
  const pane = (await canvas.locator(".react-flow__pane").boundingBox())!;
  const heroBottom = async () => {
    const box = (await frame(page, "hero.html").boundingBox())!;
    return box.y + box.height - pane.y;
  };
  const resting = await heroBottom();
  // With the hand, from beside the page.
  await tools.getByRole("button", { name: "Hand", exact: true }).click();
  await dragOnCanvas(page, { x: 20, y: pane.height - 20 }, { x: 20, y: pane.height - 420 });
  await expect.poll(heroBottom).toBeLessThan(resting - 300);
  const top = Math.round(await heroBottom()) + 24;
  expect(top + 170).toBeLessThan(pane.height);
  await tools.getByRole("button", { name: "Frame", exact: true }).click();
  await dragOnCanvas(page, { x: 60, y: top }, { x: 420, y: top + 160 });
  await page.keyboard.press("r");
  await dragOnCanvas(page, { x: 100, y: top + 30 }, { x: 240, y: top + 110 });
  await expect.poll(async () => (await savedFrames(userDataDir)).map((entry) => entry.shape ?? entry.kind)).toEqual([
    "file",
    "note",
    "frame",
    "rect",
  ]);

  // I opens the panel; Properties follows the selection.
  await canvas.focus();
  await page.keyboard.press("i");
  const panel = page.getByRole("complementary", { name: "Side panel" });
  await expect(panel).toBeVisible();
  await expect(canvas.getByRole("button", { name: "Hide side panel" })).toHaveAttribute("aria-pressed", "true");
  const rectangle = canvas.getByRole("group", { name: "Rectangle" });
  await rectangle.click();
  await expect(panel).toContainText("Rectangle");
  await panel.getByRole("textbox", { name: "Width", exact: true }).fill("300");
  await page.keyboard.press("Enter");
  await panel.getByRole("textbox", { name: "Radius" }).fill("24");
  await page.keyboard.press("Enter");
  await panel.getByRole("combobox", { name: "Fill" }).click();
  await page.getByRole("option", { name: "Green" }).click();
  await expect
    .poll(async () => {
      const rect = (await savedFrames(userDataDir)).find((entry) => entry.shape === "rect");
      return rect && { w: rect.w, radius: rect.radius, fill: rect.fill };
    })
    .toEqual({ w: 300, radius: 24, fill: "green" });
  await capture(page, "1440-side-panel-properties");

  // An artboard takes a background and a layout guide drawn over it.
  await canvas.getByRole("group", { name: "Frame", exact: true }).click({ position: { x: 320, y: 140 } });
  await expect(panel).toContainText("Artboard");
  await panel.getByRole("combobox", { name: "Layout guide" }).click();
  await page.getByRole("option", { name: "12 columns" }).click();
  await panel.getByRole("combobox", { name: "Background" }).click();
  await page.getByRole("option", { name: "Teal" }).click();
  await expect
    .poll(async () => {
      const board = (await savedFrames(userDataDir)).find((entry) => entry.kind === "frame");
      return board && { guide: board.guide, fill: board.fill };
    })
    .toEqual({ guide: "columns-12", fill: "teal" });
  await expect(canvas.locator('[data-design-guide="columns-12"] > *')).toHaveCount(12);

  // Layers: front-most first, the rectangle under its artboard.
  await panel.getByRole("radio", { name: "Layers" }).click();
  const layers = panel.getByRole("list", { name: "Layers" });
  const rows = async () => layers.locator("[data-layer-name]").allTextContents();
  await expect.poll(rows).toEqual(["Launch plan", "hero.html", "Frame", "Rectangle"]);
  await expect(panel.getByRole("list", { name: "In Frame" })).toContainText("Rectangle");
  await capture(page, "1440-side-panel-layers");

  // ⌥↓ sends the note behind the page; dragging it onto the page's top half brings it back in front.
  await layers.getByRole("button", { name: "Launch plan", exact: true }).focus();
  await page.keyboard.press("Alt+ArrowDown");
  await expect.poll(rows).toEqual(["hero.html", "Launch plan", "Frame", "Rectangle"]);
  await expect.poll(async () => (await savedFrames(userDataDir)).map((entry) => entry.kind).slice(0, 2)).toEqual(["note", "file"]);
  const heroRow = layers.locator("[data-layer-id]").filter({ hasText: "hero.html" });
  await layers.locator("[data-layer-id]").filter({ hasText: "Launch plan" }).dragTo(heroRow, { targetPosition: { x: 60, y: 4 } });
  await expect.poll(rows).toEqual(["Launch plan", "hero.html", "Frame", "Rectangle"]);
  // The grip: Space picks the note up, ↓ moves it in a draft, Escape puts it back, and Enter drops a move.
  const noteGrip = layers.getByRole("button", { name: "Move Launch plan" });
  await noteGrip.focus();
  await page.keyboard.press("Space");
  await page.keyboard.press("ArrowDown");
  await expect.poll(rows).toEqual(["hero.html", "Launch plan", "Frame", "Rectangle"]);
  await page.keyboard.press("Escape");
  await expect.poll(rows).toEqual(["Launch plan", "hero.html", "Frame", "Rectangle"]);
  await expect(noteGrip).toBeFocused();
  await expect(panel).toBeVisible();
  await page.keyboard.press("Space");
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("Enter");
  await expect.poll(async () => (await savedFrames(userDataDir)).map((entry) => entry.kind).slice(0, 2)).toEqual(["note", "file"]);
  await expect(noteGrip).toBeFocused();
  await page.keyboard.press("Space");
  await page.keyboard.press("Home");
  await page.keyboard.press("Space");
  await expect.poll(rows).toEqual(["Launch plan", "hero.html", "Frame", "Rectangle"]);

  // Hide takes a page off the canvas until Show; it stays in the list.
  await layers.getByRole("button", { name: "Hide hero.html" }).click();
  await expect(frame(page, "hero.html")).toHaveCount(0);
  await expect.poll(async () => (await savedFrames(userDataDir)).find((entry) => entry.kind === "file")?.hidden).toBe(true);
  await layers.getByRole("button", { name: "Show hero.html" }).click();
  await expect(frame(page, "hero.html")).toBeVisible();

  // A locked rectangle can still be selected, but stays where it is and survives Delete.
  await layers.getByRole("button", { name: "Lock Rectangle" }).click();
  await layers.getByRole("button", { name: "Rectangle", exact: true }).click();
  await expect.poll(async () => (await savedFrames(userDataDir)).find((entry) => entry.shape === "rect")?.locked).toBe(true);
  const before = (await savedFrames(userDataDir)).find((entry) => entry.shape === "rect")!;
  const box = (await rectangle.boundingBox())!;
  await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
  await page.mouse.down();
  await page.mouse.move(box.x + box.width / 2 + 120, box.y + box.height / 2 + 60, { steps: 8 });
  await page.mouse.up();
  await expect(rectangle).toHaveAttribute("data-selected", "true");
  await canvas.focus();
  await page.keyboard.press("Backspace");
  await page.waitForTimeout(1000);
  const after = (await savedFrames(userDataDir)).find((entry) => entry.shape === "rect");
  expect(after && { x: after.x, y: after.y }).toEqual({ x: before.x, y: before.y });

  // A double-click renames from the list.
  await layers.getByRole("button", { name: "Frame", exact: true }).dblclick();
  await panel.getByRole("textbox", { name: "Name" }).fill("Mobile home");
  await page.keyboard.press("Enter");
  await expect.poll(async () => (await savedFrames(userDataDir)).find((entry) => entry.kind === "frame")?.title).toBe("Mobile home");

  // Code: the selected page's file, read only, and Copy puts it on the clipboard.
  await layers.getByRole("button", { name: "hero.html", exact: true }).click();
  await panel.getByRole("radio", { name: "Code" }).click();
  const code = panel.getByRole("region", { name: "Code" }).or(panel.locator('pre[aria-label="Code"]'));
  await expect(code).toContainText("Ship faster");
  await capture(page, "1440-side-panel-code");
  await panel.getByRole("button", { name: "Copy code" }).click();
  await expect.poll(async () => app.evaluate(({ clipboard }) => clipboard.readText())).toBe(await readFile(hero, "utf8"));

  // I again closes it, and it comes back on the tab it was on.
  await canvas.focus();
  await page.keyboard.press("i");
  await expect(panel).toHaveCount(0);
  await canvas.getByRole("button", { name: "Show side panel" }).click();
  await expect(panel.getByRole("radio", { name: "Code" })).toHaveAttribute("aria-checked", "true");
});

function tweakablePage(headline: string): string {
  return `<!doctype html>
<html>
  <head>
    <meta charset="utf-8" />
    <title>Tweaks</title>
    <script type="application/aiden-tweaks">
    { "controls": [
      { "id": "accent", "label": "Accent", "type": "color", "default": "#3b6cf6", "var": "--accent" },
      { "id": "density", "label": "Density", "type": "choice", "options": ["compact", "cozy"], "default": "cozy", "attr": "data-density" },
      { "id": "promo", "label": "Promo banner", "type": "switch", "default": true, "attr": "data-promo" },
      { "id": "radius", "label": "Corners", "type": "number", "min": 0, "max": 24, "step": 2, "unit": "px", "default": 8, "var": "--radius" }
    ] }
    </script>
    <style>
      :root { --bg: #fbfaf7; --ink: #1d1d1f; --accent: #3b6cf6; --radius: 8px; }
      :root[data-theme="dark"] { --bg: #16171a; --ink: #f2f2f4; }
      body { margin: 0; font: 16px/1.5 system-ui, sans-serif; color: var(--ink); background: var(--bg); }
      .promo { padding: 10px 48px; background: color-mix(in srgb, var(--accent) 18%, transparent); }
      :root[data-promo="false"] .promo { display: none; }
      main { padding: 72px 48px; }
      :root[data-density="compact"] main { padding: 24px 48px; }
      h1 { margin: 0 0 16px; font-size: 56px; line-height: 1.05; }
      a.cta { display: inline-block; margin-top: 24px; padding: 12px 22px; border-radius: var(--radius); background: var(--accent); color: white; text-decoration: none; }
    </style>
  </head>
  <body>
    <div class="promo">Spring launch: 20% off this week</div>
    <main>
      <h1>${headline}</h1>
      <p>Plan, build and ship with one calm workspace for the whole team.</p>
      <a class="cta" href="#">Get started</a>
    </main>
  </body>
</html>
`;
}

test("the Tweaks tab shows a page dark and changes the page's own controls, kept on the frame and not in its file", async ({
  aiden,
}) => {
  const { app, page, workspaceDir, userDataDir } = aiden;
  const designDir = path.join(workspaceDir, "design");
  await mkdir(designDir, { recursive: true });
  const file = path.join(designDir, "tweaks.html");
  const original = tweakablePage("Ship faster");
  await writeFile(file, original);

  await openDesignChat(app, page);
  const canvas = designCanvas(page);
  await answerNextPick(app, file);
  await addFromMenu(page, "File…");
  const live = pageInFrame(page, "tweaks.html");
  await expect(live.getByRole("heading", { name: "Ship faster" })).toBeVisible();
  const root = live.locator("html");
  const styleOf = (selector: string, property: string) =>
    live.locator(selector).evaluate((element, name) => getComputedStyle(element).getPropertyValue(name), property);

  await frame(page, "tweaks.html").click({ position: { x: 200, y: 12 } });
  await canvas.focus();
  await page.keyboard.press("i");
  const panel = page.getByRole("complementary", { name: "Side panel" });
  await panel.getByRole("radio", { name: "Tweaks" }).click();
  await expect(panel.getByRole("switch", { name: "Promo banner" })).toBeVisible();

  // Dark: the page's own dark look, through data-theme on its root.
  await panel.getByRole("switch", { name: "Dark" }).click();
  await expect(root).toHaveAttribute("data-theme", "dark");
  await expect.poll(() => styleOf("body", "background-color")).toBe("rgb(22, 23, 26)");
  await expect.poll(async () => (await savedFrames(userDataDir))[0]?.dark).toBe(true);

  // The page's declared controls.
  await panel.getByRole("radio", { name: "compact" }).click();
  await expect(root).toHaveAttribute("data-density", "compact");
  await panel.getByRole("switch", { name: "Promo banner" }).click();
  await expect(live.locator(".promo")).toBeHidden();
  // A second pick lands too, after the first has redrawn the well.
  await panel.getByLabel("Accent").fill("#30a46c");
  await expect.poll(() => styleOf("a.cta", "background-color")).toBe("rgb(48, 164, 108)");
  await panel.getByLabel("Accent").fill("#e5484d");
  await expect.poll(() => styleOf("a.cta", "background-color")).toBe("rgb(229, 72, 77)");
  const corners = panel.getByRole("slider", { name: "Corners" });
  await corners.focus();
  await page.keyboard.press("ArrowRight");
  await page.keyboard.press("ArrowRight");
  await expect.poll(() => styleOf("a.cta", "border-top-left-radius")).toBe("12px");
  await expect
    .poll(async () => (await savedFrames(userDataDir))[0]?.tweaks)
    .toEqual({ "data-density": "compact", "data-promo": "false", "--accent": "#e5484d", "--radius": "12px" });
  await capture(page, "1440-tweaks");
  expect(await readFile(file, "utf8")).toBe(original);

  // A change on disk reloads the page, and it comes back dark and tweaked.
  await writeFile(file, tweakablePage("Ship sooner"));
  await expect(live.getByRole("heading", { name: "Ship sooner" })).toBeVisible();
  await expect(root).toHaveAttribute("data-theme", "dark");
  await expect(root).toHaveAttribute("data-density", "compact");
  await expect(live.locator(".promo")).toBeHidden();

  // Reset puts back what the file says; Dark stays until it is switched off.
  await panel.getByRole("button", { name: "Reset tweaks" }).click();
  await expect(root).not.toHaveAttribute("data-density", "compact");
  await expect(live.locator(".promo")).toBeVisible();
  await expect.poll(async () => (await savedFrames(userDataDir))[0]?.tweaks).toBeUndefined();
  await panel.getByRole("switch", { name: "Dark" }).click();
  await expect(root).not.toHaveAttribute("data-theme", "dark");
  await expect.poll(() => styleOf("body", "background-color")).toBe("rgb(251, 250, 247)");
});

function tunablePage(): string {
  return `<!doctype html>
<html lang="en">
  <head>
    <meta charset="utf-8" />
    <title>Picker</title>
    <script type="application/aiden-tweaks">
    { "controls": [
      { "id": "accent", "label": "Accent", "type": "color", "default": "#3b6cf6", "var": "--accent", "group": "Colour" },
      { "id": "radius", "label": "Corners", "type": "number", "min": 0, "max": 24, "step": 2, "unit": "px", "default": 8, "var": "--radius", "group": "Shape" },
      { "id": "shadow", "label": "Shadow", "type": "pad", "group": "Shape",
        "x": { "label": "Distance", "var": "--shadow-y", "min": 0, "max": 32, "step": 1, "unit": "px", "default": 8 },
        "y": { "label": "Blur", "var": "--shadow-blur", "min": 0, "max": 64, "step": 2, "unit": "px", "default": 24 } },
      { "id": "headline", "label": "Headline", "type": "text", "default": "Pick a time", "attr": "data-headline", "group": "Content" },
      { "id": "replay", "label": "Replay animation", "type": "action" }
    ] }
    </script>
    <style>
      :root { --bg: #fbfaf7; --ink: #1d1d1f; --accent: #3b6cf6; --radius: 8px; --shadow-y: 8px; --shadow-blur: 24px; }
      :root[data-theme="dark"] { --bg: #16171a; --ink: #f2f2f4; }
      body { margin: 0; font: 16px/1.5 system-ui, sans-serif; color: var(--ink); background: var(--bg); }
      main { padding: 64px 48px; }
      .card { padding: 32px; border-radius: var(--radius); background: color-mix(in srgb, var(--accent) 12%, var(--bg));
        box-shadow: 0 var(--shadow-y) var(--shadow-blur) rgb(0 0 0 / 0.18); }
      h1 { margin: 0 0 12px; font-size: 40px; }
      .time { display: inline-block; padding: 10px 18px; border-radius: var(--radius); background: var(--accent); color: white; }
    </style>
  </head>
  <body>
    <main>
      <div class="card">
        <h1 data-aiden-text="headline">Pick a time</h1>
        <span class="time">9:41</span>
      </div>
    </main>
    <script>
      let replays = 0;
      window.addEventListener("aiden-tweak-action", (event) => {
        if (event.detail.id === "replay") document.body.dataset.replays = String(++replays);
      });
    </script>
  </body>
</html>
`;
}

test("the Tweaks panel folds a component's controls, saves versions, makes them the page's defaults and floats over an entered page", async ({
  aiden,
}) => {
  const { app, page, workspaceDir, userDataDir } = aiden;
  const designDir = path.join(workspaceDir, "design");
  await mkdir(designDir, { recursive: true });
  const file = path.join(designDir, "picker.html");
  const original = tunablePage();
  await writeFile(file, original);

  await openDesignChat(app, page);
  const canvas = designCanvas(page);
  await answerNextPick(app, file);
  await addFromMenu(page, "File…");
  const live = pageInFrame(page, "picker.html");
  await expect(live.getByRole("heading", { name: "Pick a time" })).toBeVisible();
  const styleOf = (selector: string, property: string) =>
    live.locator(selector).evaluate((element, name) => getComputedStyle(element).getPropertyValue(name).trim(), property);

  await frame(page, "picker.html").click({ position: { x: 200, y: 12 } });
  await canvas.focus();
  await page.keyboard.press("i");
  const panel = page.getByRole("complementary", { name: "Side panel" });
  await panel.getByRole("radio", { name: "Tweaks" }).click();

  // A typed value, between the slider's steps.
  const corners = panel.getByRole("textbox", { name: "Corners value" });
  await corners.fill("14");
  await corners.press("Enter");
  await expect.poll(() => styleOf(".card", "border-top-left-radius")).toBe("14px");
  // The pad: two values at once, here from the keyboard.
  const shadow = panel.getByRole("slider", { name: "Shadow" });
  await shadow.focus();
  await page.keyboard.press("Shift+ArrowRight");
  await expect.poll(() => styleOf(".card", "--shadow-y")).toBe("18px");
  // Words, into the page's marked element.
  const headline = panel.getByRole("textbox", { name: "Headline" });
  await headline.fill("Pick a slot");
  await headline.press("Enter");
  await expect(live.getByRole("heading", { name: "Pick a slot" })).toBeVisible();
  // The page's own button.
  await panel.getByRole("button", { name: "Replay animation" }).click();
  await expect(live.locator("body")).toHaveAttribute("data-replays", "1");

  // A folder folds away.
  await panel.getByRole("button", { name: "Shape" }).click();
  await expect(panel.getByRole("slider", { name: "Corners" })).toHaveCount(0);
  await panel.getByRole("button", { name: "Shape" }).click();

  // Save this look as V2; V1 is the file as it is.
  await panel.getByRole("button", { name: "Save version" }).click();
  await expect
    .poll(async () => (await savedFrames(userDataDir))[0]?.tweakVersions?.map((version) => version.name))
    .toEqual(["V2"]);
  await expect(panel.getByRole("button", { name: "Save version" })).toBeDisabled();
  await capture(page, "1440-tweaks-panel");
  await panel.getByRole("button", { name: "V1", exact: true }).click();
  await expect(live.getByRole("heading", { name: "Pick a time" })).toBeVisible();
  await expect.poll(() => styleOf(".card", "border-top-left-radius")).toBe("8px");
  await panel.getByRole("button", { name: "V2", exact: true }).click();
  await expect(live.getByRole("heading", { name: "Pick a slot" })).toBeVisible();
  await expect.poll(() => styleOf(".card", "border-top-left-radius")).toBe("14px");
  expect(await readFile(file, "utf8")).toBe(original);

  // Make default writes the values into the file, and the frame lets them go.
  await panel.getByRole("button", { name: "Make default" }).click();
  await expect(page.getByText("Made these the page's defaults.")).toBeVisible();
  await expect.poll(async () => (await savedFrames(userDataDir))[0]?.tweaks).toBeUndefined();
  const baked = await readFile(file, "utf8");
  expect(baked).toContain("--radius: 14px;");
  expect(baked).toContain('<h1 data-aiden-text="headline">Pick a slot</h1>');
  await expect(live.getByRole("heading", { name: "Pick a slot" })).toBeVisible();
  await expect.poll(() => styleOf(".card", "border-top-left-radius")).toBe("14px");
  // Undo puts the file back, and the frame keeps the values again.
  await page.locator("[data-sonner-toast]").getByRole("button", { name: "Undo" }).click();
  await expect.poll(() => readFile(file, "utf8")).toBe(original);
  await expect
    .poll(async () => (await savedFrames(userDataDir))[0]?.tweaks)
    .toEqual({ "--radius": "14px", "--shadow-y": "18px", "data-headline": "Pick a slot" });
  await waitForToastsToClear(page);

  // Inside the page, its controls float over the canvas when the side panel isn't showing them.
  await panel.getByRole("button", { name: "Close side panel" }).click();
  await frame(page, "picker.html").dblclick();
  const float = canvas.getByRole("region", { name: "Tweaks" });
  await expect(float.getByRole("switch", { name: "Dark" })).toBeVisible();
  await float.getByRole("switch", { name: "Dark" }).click();
  await expect(live.locator("html")).toHaveAttribute("data-theme", "dark");
  await capture(page, "1440-tweaks-float");
  await float.getByRole("button", { name: /^Tweaks/u }).click();
  await expect(float.getByRole("switch", { name: "Dark" })).toBeHidden();
  await capture(page, "1440-tweaks-float-folded");
  await float.getByRole("button", { name: /^Tweaks/u }).click();
  await page.keyboard.press("Escape");
  await expect(float).toHaveCount(0);

  // Show all lays out each version as its own page, in a new group.
  await frame(page, "picker.html").click({ position: { x: 200, y: 12 } });
  await canvas.focus();
  await page.keyboard.press("i");
  await panel.getByRole("button", { name: "Show all" }).click();
  await expect.poll(async () => (await savedFrames(userDataDir)).filter((saved) => saved.kind === "group").length).toBe(1);
  const frames = await savedFrames(userDataDir);
  const group = frames.find((saved) => saved.kind === "group")!;
  expect(frames.filter((saved) => saved.groupId === group.id).map((saved) => saved.title)).toEqual([
    "picker.html · V1",
    "picker.html · V2",
  ]);
  // Zoomed out to show them all, each copy shows its picture once its page has drawn.
  for (const title of ["picker.html · V1", "picker.html · V2"]) {
    await expect(frame(page, title).getByRole("img", { name: title })).toBeVisible();
  }
  await capture(page, "1440-tweaks-show-all");
});

/**
 * Double-clicks an element inside a scaled page the way a person would, at
 * its centre on screen. (Playwright's own aim misses inside a CSS-scaled
 * iframe.)
 */
async function dblclickInPage(page: Page, title: string, target: Locator): Promise<void> {
  const iframe = designCanvas(page).locator(`iframe[title="${title}"]`);
  const box = (await iframe.boundingBox())!;
  const width = await iframe.evaluate((element) => (element as HTMLIFrameElement).offsetWidth);
  const scale = box.width / width;
  const rect = await target.evaluate((element) => {
    const r = element.getBoundingClientRect();
    return { x: r.left + r.width / 2, y: r.top + r.height / 2 };
  });
  await page.mouse.dblclick(box.x + rect.x * scale, box.y + rect.y * scale);
}

test("words edited inside a page are written into its file and ⌘Z puts them back; a formatting change goes to Aiden", async ({
  aiden,
}) => {
  const { app, page, workspaceDir, userDataDir } = aiden;
  const designDir = path.join(workspaceDir, "design");
  await mkdir(designDir, { recursive: true });
  const hero = path.join(designDir, "hero.html");
  const original = page_("Hero", "Ship faster", "#3b6cf6");
  await writeFile(hero, original);

  await openDesignChat(app, page);
  await answerNextPick(app, hero);
  await addFromMenu(page, "File…");
  const live = pageInFrame(page, "hero.html");
  await expect(live.getByRole("heading", { name: "Ship faster" })).toBeVisible();
  const iframe = designCanvas(page).locator('iframe[title="hero.html"]');
  await frame(page, "hero.html").dblclick();
  await expect(iframe).toHaveAttribute("tabindex", "0");

  // A double-click inside the entered page edits that heading's words.
  const heading = live.getByRole("heading", { name: "Ship faster" });
  await dblclickInPage(page, "hero.html", heading);
  await expect(heading).toHaveAttribute("contenteditable", "true");
  const bar = page.getByRole("toolbar", { name: "Page text formatting" });
  await expect(bar).toBeVisible();
  await expect(bar.getByRole("button", { name: "Text style: Heading 1" })).toBeVisible();
  await page.keyboard.press("ControlOrMeta+a");
  await page.keyboard.type("Ship sooner");
  await capture(page, "1440-page-text-editing");
  await page.keyboard.press("Enter");
  await expect.poll(async () => readFile(hero, "utf8")).toBe(original.replace("Ship faster", "Ship sooner"));
  await expect(live.getByRole("heading", { name: "Ship sooner" })).toBeVisible();
  await expect(bar).toHaveCount(0);

  // ⌘Z on the canvas writes the old words back.
  await clickEmptyCanvas(page);
  await page.keyboard.press(process.platform === "darwin" ? "Meta+z" : "Control+z");
  await expect.poll(async () => readFile(hero, "utf8")).toBe(original);
  await expect(live.getByRole("heading", { name: "Ship faster" })).toBeVisible();

  // Bold is formatting, so it is queued for Aiden as a comment on that element and the file stays as it is.
  await frame(page, "hero.html").dblclick();
  await expect(iframe).toHaveAttribute("tabindex", "0");
  const paragraph = live.locator("main p");
  await dblclickInPage(page, "hero.html", paragraph);
  await expect(paragraph).toHaveAttribute("contenteditable", "true");
  await page.keyboard.press("ControlOrMeta+a");
  await bar.getByRole("button", { name: "Bold" }).click();
  await expect(paragraph.locator("b, strong")).toHaveCount(1);
  await bar.getByRole("button", { name: "Done" }).click();
  await expect
    .poll(async () => (await savedComments(userDataDir)).map((comment) => ({ queued: comment.queued, tag: comment.anchor?.tag })))
    .toEqual([{ queued: true, tag: "p" }]);
  const [queued] = await savedComments(userDataDir);
  expect(queued!.note).toContain("Make it:");
  expect(queued!.note).toMatch(/<(b|strong)>Plan, build and ship/u);
  expect(await readFile(hero, "utf8")).toBe(original);

  // Esc throws an edit away.
  await dblclickInPage(page, "hero.html", live.getByRole("heading", { name: "Ship faster" }));
  await expect(live.getByRole("heading", { name: "Ship faster" })).toHaveAttribute("contenteditable", "true");
  await page.keyboard.press("ControlOrMeta+a");
  await page.keyboard.type("Never mind");
  await page.keyboard.press("Escape");
  await expect(live.getByRole("heading", { name: "Ship faster" })).toBeVisible();
  await page.waitForTimeout(500);
  expect(await readFile(hero, "utf8")).toBe(original);
});

test("pages Aiden writes land on the canvas by themselves and follow its edits, including pages it wrote before design mode opened", async ({
  aiden,
}) => {
  // With live apps on, Aiden designs in a design app and a design/ page no longer lands by itself (S114);
  // design-mock-app.spec.ts covers that side.
  test.skip(process.env.AIDEN_E2E_DESIGN_LIVE_ALL === "1", "design/ pages land by themselves only with live apps off (S114)");
  const { app, page, lmStudio, userDataDir } = aiden;
  await finishLmStudioOnboarding(page);
  await waitForToastsToClear(page);
  await setDisplayWidth(app, 1440);
  await setWindowWidth(app, page, 1440);
  await chooseWorkspace(page, new RegExp(`^${WORKSPACE_NAME}`, "u"));
  await sendFirstMessage(page, "Design the Northwind landing page");
  const composer = page.locator("textarea").first();

  // Before design mode is on, Aiden writes the first page.
  const firstPrompt = "Live canvas test: write the home page.";
  const first = lmStudio.enqueueToolScenario!({
    prompt: firstPrompt,
    calls: [{ name: "write_file", arguments: { path: "design/home.html", content: page_("Home", "Ship faster", "#3b6cf6") } }],
    finalText: "Wrote design/home.html.",
  });
  await composer.fill(firstPrompt);
  await composer.press("Enter");
  await expect.poll(() => first.completed).toBe(true);
  expect(first.error).toBeUndefined();

  // Opening design mode puts that page on the empty canvas.
  await typeSlashCommand(page, "/design");
  await expect(frame(page, "home.html")).toBeVisible();
  await expect(designCanvas(page).getByText("Ask Aiden to design something, or add a note.")).toHaveCount(0);
  // The canvas fits the page it was handed, so it is seen whole.
  await expect
    .poll(async () => {
      const [box, region] = await Promise.all([frame(page, "home.html").boundingBox(), canvasRegion(page).boundingBox()]);
      if (!box || !region) return false;
      return box.x >= region.x && box.x + box.width <= region.x + region.width;
    })
    .toBe(true);
  await waitForToastsToClear(page);
  await capture(page, "1440-canvas-earlier-page");

  // While design mode is on, a new page lands as it is written and an edit reloads the page already there.
  const secondPrompt = "Live canvas test: add a library page and soften the headline.";
  const second = lmStudio.enqueueToolScenario!({
    prompt: secondPrompt,
    calls: [
      { name: "write_file", arguments: { path: "design/library.html", content: page_("Library", "Every recipe in one place", "#1f9d6b") } },
      { name: "edit_file", arguments: { path: "design/home.html", old_string: "Ship faster", new_string: "Ship calmer" } },
    ],
    finalText: "Added design/library.html and changed the headline in design/home.html.",
  });
  await composer.fill(secondPrompt);
  await composer.press("Enter");
  await expect(frame(page, "library.html")).toBeVisible();
  await expect.poll(() => second.completed).toBe(true);
  expect(second.error).toBeUndefined();
  expect(JSON.stringify(second.results)).toContain("Edited design/home.html.");
  // The new frame is brought into view and runs live.
  await expect(pageInFrame(page, "library.html").locator("h1")).toHaveText("Every recipe in one place");
  await zoomToFrame(page, "home.html");
  await expect(pageInFrame(page, "home.html").locator("h1")).toHaveText("Ship calmer");

  // Each page is on the canvas once, as Aiden's.
  const [saved] = await savedCanvases(userDataDir);
  expect(saved?.frames.map((entry) => entry.title).sort()).toEqual(["home.html", "library.html"]);

  await zoomToolbar(page).getByRole("button", { name: "Fit to screen" }).click();
  await clickEmptyCanvas(page);
  await waitForToastsToClear(page);
  await capture(page, "1440-canvas-live-pages");
});

const sidebarChat = (page: Page, title: string) =>
  page.locator("[data-sidebar]").getByRole("button", { name: new RegExp(`^${title}`, "u") }).first();

/** Opens a sidebar chat row's menu from the keyboard, where the row is. */
async function openChatRowMenu(page: Page, title: string): Promise<void> {
  await sidebarChat(page, title).focus();
  await page.keyboard.press("Shift+F10");
}

/** Light and dark screenshots in the test's output folder, so a sandboxed run brings them back; also `capture`'s folder when set. */
async function captureToResults(page: Page, name: string): Promise<void> {
  await capture(page, name);
  for (const scheme of ["light", "dark"] as const) {
    await previewAppearance(page, scheme);
    await expect(page.locator("html")).toHaveAttribute("data-appearance-scheme", scheme);
    await page.screenshot({ path: test.info().outputPath(`${name}-${scheme}.png`), animations: "disabled" });
  }
  await previewAppearance(page, null);
}

test("two chats on one workspace each get their own page, keep it across switches, and a page another chat uses is not deleted without force", async ({
  aiden,
}) => {
  const { app, page, lmStudio, userDataDir } = aiden;
  const A_TITLE = "Design the Northwind landing page";
  const B_TITLE = "Sketch the pricing table";
  const B_RENAMED = "Pricing table for launch";
  const composer = page.locator("textarea").first();
  const pickerTrigger = () => designCanvas(page).getByRole("button", { name: /^Page: /u });
  const canvasDoc = async () => (await savedCanvases(userDataDir))[0];

  // 1. Chat A opens design mode on a fresh canvas and claims Page 1 as it is.
  await openDesignChat(app, page);
  await expect.poll(async () => Object.keys((await canvasDoc())?.chatPages ?? {}).length).toBe(1);
  const first = (await canvasDoc())!;
  const [chatA, aPage] = Object.entries(first.chatPages)[0]!;
  expect(aPage).toBe(first.pages[0]!.id);
  expect(first.pages.map((entry) => entry.name)).toEqual(["Page 1"]);

  // 2. A's turn places a note on its page.
  const aPrompt = "Two chats test: note the Northwind hero.";
  const aNote = lmStudio.enqueueToolScenario!({
    prompt: aPrompt,
    calls: [{ name: "canvas_place_frame", arguments: { kind: "note", title: "Northwind hero", text: "A bigger headline" } }],
    finalText: "Placed a note for the hero.",
  });
  await composer.fill(aPrompt);
  await composer.press("Enter");
  await expect.poll(() => aNote.completed).toBe(true);
  expect(aNote.error).toBeUndefined();
  await expect(frame(page, "Northwind hero")).toBeVisible();

  // 3. Chat B in the same workspace gets a page of its own, named after it (its title is set by hand, so it has settled).
  await page.getByRole("button", { name: "New Agent", exact: true }).click();
  await chooseWorkspace(page, new RegExp(`^${WORKSPACE_NAME}`, "u"));
  await sendFirstMessage(page, B_TITLE);
  await typeSlashCommand(page, "/design");
  await expect(pickerTrigger()).toHaveAccessibleName(`Page: ${B_TITLE}`);
  await expect(frame(page, "Northwind hero")).toHaveCount(0);
  await expect.poll(async () => Object.keys((await canvasDoc())?.chatPages ?? {}).length).toBe(2);
  const second = (await canvasDoc())!;
  const chatB = Object.keys(second.chatPages).find((id) => id !== chatA)!;
  const bPage = second.pages.find((entry) => entry.namedFor === chatB);
  expect(bPage?.name).toBe(B_TITLE);
  expect(second.chatPages[chatB]).toBe(bPage!.id);
  expect(second.chatPages[chatA]).toBe(aPage);

  // 4. B's turn places a note on B's page; each chat keeps its page across switches.
  const bPrompt = "Two chats test: note the pricing tiers.";
  const bNote = lmStudio.enqueueToolScenario!({
    prompt: bPrompt,
    calls: [{ name: "canvas_place_frame", arguments: { kind: "note", title: "Pricing tiers", text: "Three tiers" } }],
    finalText: "Placed a note for the tiers.",
  });
  await composer.fill(bPrompt);
  await composer.press("Enter");
  await expect.poll(() => bNote.completed).toBe(true);
  expect(bNote.error).toBeUndefined();
  await expect(frame(page, "Pricing tiers")).toBeVisible();
  expect((await canvasDoc())!.frames.find((entry) => entry.title === "Pricing tiers")?.pageId).toBe(bPage!.id);

  await sidebarChat(page, A_TITLE).click();
  await expect(pickerTrigger()).toHaveAccessibleName("Page: Page 1");
  await expect(frame(page, "Northwind hero")).toBeVisible();
  await expect(frame(page, "Pricing tiers")).toHaveCount(0);
  await sidebarChat(page, B_TITLE).click();
  await expect(pickerTrigger()).toHaveAccessibleName(`Page: ${B_TITLE}`);
  await expect(frame(page, "Pricing tiers")).toBeVisible();
  await expect(frame(page, "Northwind hero")).toHaveCount(0);

  // 5. B's picker marks its own page and counts A on Page 1, naming no chat.
  await pickerTrigger().click();
  await expect(page.getByRole("menuitemradio", { name: `${B_TITLE}, This chat`, exact: true })).toBeVisible();
  await expect(page.getByRole("menuitemradio", { name: "Page 1, 1 chat", exact: true })).toBeVisible();
  await waitForToastsToClear(page);
  await captureToResults(page, "1440-canvas-two-chats");
  await page.keyboard.press("Escape");
  await expect(page.getByRole("menuitemradio")).toHaveCount(0);

  // 6. Aiden in B won't delete A's page without force.
  const deletePrompt = "Two chats test: delete Page 1.";
  const refused = lmStudio.enqueueToolScenario!({
    prompt: deletePrompt,
    calls: [{ name: "canvas_page", arguments: { action: "delete", page: "Page 1" } }],
    finalText: "Page 1 is another chat's page, so I left it.",
  });
  await composer.fill(deletePrompt);
  await composer.press("Enter");
  await expect.poll(() => refused.completed).toBe(true);
  expect(JSON.stringify(refused.results)).toContain("1 other chat");
  expect((await canvasDoc())!.pages.some((entry) => entry.id === aPage)).toBe(true);

  // 7. Renaming B from the sidebar renames the page made for it.
  await openChatRowMenu(page, B_TITLE);
  await page.getByRole("menu").getByRole("menuitem", { name: "Rename", exact: true }).click();
  const rename = page.getByRole("dialog", { name: "Rename chat" });
  await rename.getByRole("textbox").fill(B_RENAMED);
  await rename.getByRole("button", { name: "Save" }).click();
  await expect(rename).toBeHidden();
  await expect(pickerTrigger()).toHaveAccessibleName(`Page: ${B_RENAMED}`);
  await expect.poll(async () => (await canvasDoc())!.pages.find((entry) => entry.id === bPage!.id)?.name).toBe(B_RENAMED);

  // 8. Deleting B takes its claim and mark off the canvas; its page and note stay.
  await openChatRowMenu(page, B_RENAMED);
  await page.getByRole("menu").getByRole("menuitem", { name: "Delete", exact: true }).click();
  await page.getByRole("alertdialog").getByRole("button", { name: "Delete", exact: true }).click();
  await expect(sidebarChat(page, B_RENAMED)).toHaveCount(0);
  await expect.poll(async () => Object.keys((await canvasDoc())!.chatPages)).toEqual([chatA]);
  const after = (await canvasDoc())!;
  const kept = after.pages.find((entry) => entry.id === bPage!.id);
  expect(kept?.name).toBe(B_RENAMED);
  expect(kept?.namedFor).toBeUndefined();
  expect(after.frames.find((entry) => entry.title === "Pricing tiers")?.pageId).toBe(bPage!.id);
});
