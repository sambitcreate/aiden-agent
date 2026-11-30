import type { Locator, Page } from "@playwright/test";
import type { WorkflowDocV1 } from "../../renderer/shared/images/schema";
import type { FakeOpenRouter } from "./fake-openrouter";
import { expect, finishLmStudioOnboarding, test } from "./fixtures";

const NANO_BANANA_LABEL = "OpenRouter · Nano Banana 2 (Gemini 3.1 Flash Image)";
const CONSENT_ONE_REQUEST = "Send 1 image request?";
const IMAGE_ONE = { name: "Generated image 1", exact: true };
const outputNode = (canvas: Locator) => canvas.locator(".react-flow__node-output");
const generateNode = (canvas: Locator) => canvas.locator(".react-flow__node-generate-image");

/** The image really decoded. A failed `aiden-asset:` load still renders a visible img role, just with no pixels. */
async function expectDecoded(image: Locator) {
  await expect.poll(() => image.evaluate((element: HTMLImageElement) => (element.complete ? element.naturalWidth : 0))).toBeGreaterThan(0);
}

async function openImages(page: Page) {
  await page.getByRole("navigation", { name: "Primary" }).getByRole("button", { name: "Images", exact: true }).click();
}

async function newStarter(page: Page, prompt: string) {
  await finishLmStudioOnboarding(page);
  await openImages(page);
  await page.getByRole("button", { name: "New from Starter" }).first().click();
  const canvas = page.getByRole("region", { name: "Images canvas" });
  await expect(canvas).toBeVisible();
  await canvas.getByRole("textbox", { name: "Prompt text" }).fill(prompt);
  await expect(canvas.getByRole("button", { name: /^Image model:/u })).toContainText("Nano Banana 2");
  return canvas;
}

/** Calls a Create Images channel from the editor's own document, as another surface would. */
async function invokeImages<T>(page: Page, channel: string, request: unknown): Promise<T> {
  return page.evaluate(
    ([name, payload]) =>
      (window as unknown as { aidenAPI: { ipc: { invoke(channel: string, ...args: unknown[]): Promise<unknown> } } }).aidenAPI.ipc.invoke(
        name,
        payload,
      ),
    [channel, request] as const,
  ) as Promise<T>;
}

/** Saves a new revision of the Starter workflow from outside the open editor. */
async function saveElsewhere(page: Page, change: (doc: WorkflowDocV1) => WorkflowDocV1) {
  const { workflows } = await invokeImages<{ workflows: { id: string; title: string }[] }>(page, "imageWorkflows:list", {});
  const workflowId = workflows.find((workflow) => workflow.title === "Prompt to image")!.id;
  const { workflow } = await invokeImages<{ workflow: WorkflowDocV1 }>(page, "imageWorkflows:get", { workflowId });
  const saved = await invokeImages<{ ok: boolean }>(page, "imageWorkflows:save", {
    workflowId,
    baseRevision: workflow.revision,
    document: change(workflow),
  });
  expect(saved.ok).toBe(true);
}

const withPrompt = (text: string) => (doc: WorkflowDocV1): WorkflowDocV1 => ({
  ...doc,
  nodes: doc.nodes.map((node) => (node.type === "prompt" ? { ...node, data: { text } } : node)),
});

async function openStarterFromList(page: Page) {
  await page.getByRole("list", { name: "Image workflows" }).getByRole("button", { name: "Prompt to image", exact: true }).click();
  const canvas = page.getByRole("region", { name: "Images canvas" });
  await expect(canvas).toBeVisible();
  return canvas;
}

/** Run All in "always" confirmation mode opens the consent sheet; nothing is sent until Generate is pressed. */
async function reviewRun(page: Page) {
  await page.getByRole("button", { name: "Run All" }).click();
  const sheet = page.getByRole("dialog", { name: CONSENT_ONE_REQUEST });
  await expect(sheet).toBeVisible();
  await expect(sheet).toContainText(NANO_BANANA_LABEL);
  await expect(sheet).toContainText(/Estimated ~\$0\.07/u);
  return sheet;
}

/** One successful direct run, then a second run whose request fails. The Output node still holds the first image. */
async function succeedThenFail(page: Page, openRouter: FakeOpenRouter, prompt: string) {
  const canvas = await newStarter(page, prompt);
  await page.getByRole("button", { name: "Run All" }).click();
  await expect(outputNode(canvas).getByRole("img", IMAGE_ONE)).toBeVisible();
  const panel = page.getByRole("region", { name: "Run" });
  await expect(panel).toContainText("Finished");
  openRouter.failNext();
  await page.getByRole("button", { name: "Run All" }).click();
  await expect(panel).toContainText("Failed");
  expect(openRouter.imageRequests).toHaveLength(2);
  await expect(outputNode(canvas).getByRole("img", IMAGE_ONE)).toBeVisible();
  return { canvas, panel };
}

test.describe("Create Images", () => {
  // Create Images is always-on by default; no experimental env flag is needed.
  test.use({
    workspaceSeed: true,
    fakeOpenRouter: true,
  });

  // Network posture: Create Images reaches OpenRouter only for user-initiated image requests.
  test.afterEach(async ({ aiden }) => {
    expect(aiden.openRouter!.otherRequests).toEqual([]);
  });

  test("a starter workflow runs directly on Run All, decodes the image, and reports cost", async ({ aiden }) => {
    const canvas = await newStarter(aiden.page, "A red bicycle at dawn");
    expect(aiden.openRouter!.imageRequests).toEqual([]);
    await aiden.page.getByRole("button", { name: "Run All" }).click();
    await expect(outputNode(canvas).getByRole("img", IMAGE_ONE)).toBeVisible();
    await expectDecoded(outputNode(canvas).getByRole("img", IMAGE_ONE));
    // Generate Image also renders an inline preview of its latest generated artwork.
    await expect(generateNode(canvas).getByRole("img", IMAGE_ONE)).toBeVisible();
    await expectDecoded(generateNode(canvas).getByRole("img", IMAGE_ONE));
    expect(aiden.openRouter!.imageRequests).toEqual([
      { model: "google/gemini-3.1-flash-image", prompt: "A red bicycle at dawn", references: 0 },
    ]);
    const panel = aiden.page.getByRole("region", { name: "Run" });
    await expect(panel).toContainText("Finished");
    // The fake reports token usage, which Aiden prices from the bundled catalog: exactly one cost line.
    await expect(panel).toContainText(/\$\d+\.\d{4} reported/u);
    // Focus stays on the run button across Run All -> Stop -> Run All.
    await expect(aiden.page.getByRole("button", { name: "Run All" })).toBeFocused();
  });

  test("explicit confirmation mode opens the consent sheet, Cancel sends nothing, and Generate runs", async ({ aiden }) => {
    const canvas = await newStarter(aiden.page, "A blue kite");
    await aiden.page.evaluate(() => {
      window.localStorage.setItem("aiden.createImages.runConfirmation", "always");
    });
    const cancelled = await reviewRun(aiden.page);
    expect(aiden.openRouter!.imageRequests).toEqual([]);
    await cancelled.getByRole("button", { name: "Cancel" }).click();
    await expect(cancelled).toBeHidden();
    await expect(aiden.page.getByRole("region", { name: "Run" })).toHaveCount(0);
    expect(aiden.openRouter!.imageRequests).toEqual([]);

    const confirmed = await reviewRun(aiden.page);
    await confirmed.getByRole("button", { name: "Generate" }).click();
    await expect(outputNode(canvas).getByRole("img", IMAGE_ONE)).toBeVisible();
    await expectDecoded(outputNode(canvas).getByRole("img", IMAGE_ONE));
    expect(aiden.openRouter!.imageRequests).toEqual([
      { model: "google/gemini-3.1-flash-image", prompt: "A blue kite", references: 0 },
    ]);
    await expect(aiden.page.getByRole("button", { name: "Run All" })).toBeFocused();
  });

  test("Stop aborts the request on the wire, records it may have been billed, and sends nothing after it", async ({ aiden }) => {
    const { page } = aiden;
    const openRouter = aiden.openRouter!;
    await newStarter(page, "A yellow balloon");
    await expect(page.getByText("Saved", { exact: true })).toBeVisible();
    await openImages(page);
    // A second Generate step that waits for the first one's image, so a request remains after Stop.
    await saveElsewhere(page, (doc) => {
      const prompt = doc.nodes.find((node) => node.type === "prompt")!;
      const first = doc.nodes.find((node) => node.type === "generate-image")!;
      const second = { ...first, id: "second-step", position: { x: first.position.x, y: first.position.y + 320 } };
      return {
        ...doc,
        nodes: [...doc.nodes, second],
        edges: [
          ...doc.edges,
          { id: "second-prompt", source: prompt.id, sourcePort: "text", target: second.id, targetPort: "prompt" },
          { id: "second-reference", source: first.id, sourcePort: "images", target: second.id, targetPort: "references" },
        ],
      };
    });
    await openStarterFromList(page);

    openRouter.hold();
    await page.getByRole("button", { name: "Run All" }).click();
    await expect.poll(() => openRouter.imageRequests.length).toBe(1);
    const panel = page.getByRole("region", { name: "Run" });
    await panel.getByRole("button", { name: "Stop" }).click();
    await expect.poll(() => openRouter.abortedRequests).toBe(1);
    // The headline reads Stopped only once the run has ended, so no request can follow it.
    await expect(panel.getByRole("status")).toHaveText("Stopped");
    openRouter.release();
    expect(openRouter.imageRequests).toHaveLength(1);

    const requests = panel.getByRole("list", { name: "Image requests in this run" }).getByRole("listitem");
    await expect(requests).toHaveCount(2);
    await expect(requests.nth(0)).toContainText("may have been billed");
    await expect(requests.nth(1)).toContainText("Stopped");
    await expect(requests.nth(1)).not.toContainText("billed");
  });

  test("Retry from here reruns the node and what follows it", async ({ aiden }) => {
    const openRouter = aiden.openRouter!;
    const { canvas, panel } = await succeedThenFail(aiden.page, openRouter, "A red kite");
    const firstImage = await outputNode(canvas).getByRole("img", IMAGE_ONE).getAttribute("src");
    await panel.getByRole("button", { name: "Retry from here" }).click();
    await expect(panel).toContainText("Finished");
    expect(openRouter.imageRequests).toHaveLength(3);
    // The Output node ran too: it now shows the retried request's image, not the first run's.
    await expect(outputNode(canvas).getByRole("img", IMAGE_ONE)).not.toHaveAttribute("src", firstImage!);
    await expect(canvas.getByText("Out of date")).toHaveCount(0);
  });

  test("Retry this node only keeps the previous output and marks it out of date", async ({ aiden }) => {
    const openRouter = aiden.openRouter!;
    const { canvas, panel } = await succeedThenFail(aiden.page, openRouter, "A blue kite");
    const firstImage = await outputNode(canvas).getByRole("img", IMAGE_ONE).getAttribute("src");
    await panel.getByRole("button", { name: "Retry this node only" }).click();
    await expect(panel).toContainText("Finished");
    expect(openRouter.imageRequests).toHaveLength(3);
    // The Output node keeps the first run's image and says it is out of date until it runs.
    await expect(canvas.getByText("Out of date")).toBeVisible();
    await expect(outputNode(canvas).getByRole("img", IMAGE_ONE)).toHaveAttribute("src", firstImage!);
  });

  test("a crash mid-run shows Interrupted, and a fresh run sends exactly one more request", async ({ aiden }) => {
    aiden.openRouter!.hold();
    await newStarter(aiden.page, "A green lantern");
    await aiden.page.getByRole("button", { name: "Run All" }).click();
    await expect.poll(() => aiden.openRouter!.imageRequests.length).toBe(1);

    // The process dies with the paid request on the wire: no quit path runs.
    process.kill(aiden.app.process().pid!, "SIGKILL");
    aiden.openRouter!.release();
    const page = await aiden.relaunch();

    await openImages(page);
    await page
      .getByRole("list", { name: "Image workflows" })
      .getByRole("button", { name: "Prompt to image", exact: true })
      .click();
    const panel = page.getByRole("region", { name: "Run" });
    await expect(panel).toContainText("Interrupted when Aiden quit");
    await expect(panel).toContainText("may have been billed");
    expect(aiden.openRouter!.imageRequests).toHaveLength(1);

    await page.getByRole("button", { name: "Run All" }).click();
    await expect(outputNode(page.getByRole("region", { name: "Images canvas" })).getByRole("img", IMAGE_ONE)).toBeVisible();
    expect(aiden.openRouter!.imageRequests).toHaveLength(2);
  });

  test("the home shows each workflow's newest image, and All Images opens an image's workflow and comes back to it", async ({ aiden }) => {
    const canvas = await newStarter(aiden.page, "A copper kettle");
    await aiden.page.getByRole("button", { name: "Run All" }).click();
    await expect(outputNode(canvas).getByRole("img", IMAGE_ONE)).toBeVisible();

    await openImages(aiden.page);
    const card = aiden.page.getByRole("list", { name: "Image workflows" }).getByRole("listitem").filter({ hasText: "Prompt to image" });
    await expect(card).toContainText("1 image");
    await expect(card.locator("img")).toHaveCount(1);
    await expectDecoded(card.locator("img"));

    await aiden.page.getByRole("tab", { name: "All Images" }).click();
    await expect(aiden.page.getByRole("heading", { name: "Today" })).toBeVisible();
    await aiden.page.getByRole("button", { name: "Image 1 of 1, Prompt to image: A copper kettle" }).click();
    const viewer = aiden.page.getByRole("dialog");
    await expect(viewer).toContainText("A copper kettle");
    await viewer.getByRole("button", { name: "Open Workflow" }).click();
    await expect(aiden.page.getByRole("region", { name: "Images canvas" })).toBeVisible();

    await aiden.page.getByRole("button", { name: "Go back" }).click();
    await expect(aiden.page.getByRole("tab", { name: "All Images" })).toHaveAttribute("aria-selected", "true");
    expect(aiden.openRouter!.imageRequests).toHaveLength(1);
  });

  test("deleting a workflow names its image count and removes it after confirmation", async ({ aiden }) => {
    const canvas = await newStarter(aiden.page, "A paper crane");
    await aiden.page.getByRole("button", { name: "Run All" }).click();
    await expect(outputNode(canvas).getByRole("img", IMAGE_ONE)).toBeVisible();

    await openImages(aiden.page);
    await aiden.page.getByRole("button", { name: "More actions for Prompt to image" }).click();
    await aiden.page.getByRole("menuitem", { name: "Delete…" }).click();
    const confirm = aiden.page.getByRole("alertdialog", { name: "Delete “Prompt to image”?" });
    await expect(confirm).toContainText("and 1 image.");
    await confirm.getByRole("button", { name: "Delete", exact: true }).click();

    await expect(aiden.page.getByText("No image workflows yet", { exact: true })).toBeVisible();
    expect(aiden.openRouter!.imageRequests).toHaveLength(1);
  });

  test("a delete while a run is in flight is refused and the workflow stays", async ({ aiden }) => {
    aiden.openRouter!.hold();
    await newStarter(aiden.page, "A glass fish");
    await aiden.page.getByRole("button", { name: "Run All" }).click();
    await expect.poll(() => aiden.openRouter!.imageRequests.length).toBe(1);

    await openImages(aiden.page);
    await aiden.page.getByRole("button", { name: "More actions for Prompt to image" }).click();
    await aiden.page.getByRole("menuitem", { name: "Delete…" }).click();
    try {
      await aiden.page.getByRole("alertdialog", { name: "Delete “Prompt to image”?" }).getByRole("button", { name: "Delete", exact: true }).click();
      await expect(aiden.page.getByRole("alert")).toContainText("Stop the run first, then delete this workflow.");
      await expect(aiden.page.getByRole("list", { name: "Image workflows" }).getByRole("button", { name: "Prompt to image", exact: true })).toBeVisible();
    } finally {
      // Let the held request finish so the app can quit without a native confirmation.
      aiden.openRouter!.release();
    }
    // The held run finished in the background; reopening the workflow shows its image.
    await aiden.page.getByRole("list", { name: "Image workflows" }).getByRole("button", { name: "Prompt to image", exact: true }).click();
    await expect(outputNode(aiden.page.getByRole("region", { name: "Images canvas" })).getByRole("img", IMAGE_ONE)).toBeVisible();
  });

  test("deleting a node is one undo step that restores it with its connections", async ({ aiden }) => {
    const canvas = await newStarter(aiden.page, "A copper kettle");
    const nodes = canvas.locator(".react-flow__node");
    const edges = canvas.locator(".react-flow__edge");
    await expect(nodes).toHaveCount(3);
    await expect(edges).toHaveCount(2);
    await canvas.getByText("Generate Image", { exact: true }).click();
    await aiden.page.keyboard.press("Backspace");
    await expect(nodes).toHaveCount(2);
    await expect(edges).toHaveCount(0);
    await aiden.page.getByRole("button", { name: "Undo" }).click();
    await expect(nodes).toHaveCount(3);
    await expect(edges).toHaveCount(2);
  });

  test("an edit that cannot be saved keeps the editor open until the user chooses", async ({ aiden }) => {
    const { page } = aiden;
    const canvas = await newStarter(page, "A red bicycle");
    await expect(page.getByText("Saved", { exact: true })).toBeVisible();
    await saveElsewhere(page, withPrompt("Saved elsewhere"));
    const prompt = canvas.getByRole("textbox", { name: "Prompt text" });
    await prompt.fill("My local edit");
    await expect(page.getByText("Changed elsewhere", { exact: true })).toBeVisible();

    // Leaving would lose the edit, so the editor asks; staying keeps it and quit stays guarded.
    await openImages(page);
    const leave = page.getByRole("alertdialog", { name: "Leave without saving?" });
    await expect(leave).toBeVisible();
    await leave.getByRole("button", { name: "Cancel" }).click();
    await expect(leave).toBeHidden();
    await expect(prompt).toHaveValue("My local edit");
    await expect(page.locator("html")).toHaveAttribute("data-aiden-dirty", "1");

    await page.getByRole("button", { name: "Keep My Version" }).click();
    await expect(page.getByText("Saved", { exact: true })).toBeVisible();
    await openImages(page);
    await expect(leave).toHaveCount(0);
    await expect(page.locator("html")).toHaveAttribute("data-aiden-dirty", "0");
    await expect((await openStarterFromList(page)).getByRole("textbox", { name: "Prompt text" })).toHaveValue("My local edit");
  });

  test("reloading after a conflict asks before it discards the local edit", async ({ aiden }) => {
    const { page } = aiden;
    const canvas = await newStarter(page, "A green bicycle");
    await expect(page.getByText("Saved", { exact: true })).toBeVisible();
    await saveElsewhere(page, withPrompt("Saved elsewhere"));
    const prompt = canvas.getByRole("textbox", { name: "Prompt text" });
    await prompt.fill("My local edit");
    await page.getByRole("button", { name: "Discard and Reload…" }).click();
    const discard = page.getByRole("alertdialog", { name: "Discard your changes?" });
    await discard.getByRole("button", { name: "Cancel" }).click();
    await expect(prompt).toHaveValue("My local edit");

    await page.getByRole("button", { name: "Discard and Reload…" }).click();
    await discard.getByRole("button", { name: "Discard and Reload" }).click();
    await expect(canvas.getByRole("textbox", { name: "Prompt text" })).toHaveValue("Saved elsewhere");
    await expect(page.locator("html")).toHaveAttribute("data-aiden-dirty", "0");
  });

  test("quitting right after an edit saves it instead of stopping on the unsaved prompt", async ({ aiden }) => {
    await newStarter(aiden.page, "A quick quit");
    await expect(aiden.page.getByText("Unsaved changes", { exact: true })).toBeVisible();
    const page = await aiden.relaunch();
    await openImages(page);
    await expect((await openStarterFromList(page)).getByRole("textbox", { name: "Prompt text" })).toHaveValue("A quick quit");
  });

  test("Templates Explorer creates Prompt batch sweep, fans out all prompts, and supports Viewer Compare & Delete", async ({ aiden }) => {
    const { page } = aiden;
    await finishLmStudioOnboarding(page);
    await openImages(page);
    await page.getByRole("button", { name: "Templates…" }).click();
    const dialog = page.getByRole("dialog", { name: "Workflow templates" });
    await expect(dialog).toBeVisible();
    await expect(dialog.getByRole("list", { name: "Workflow templates" }).getByRole("listitem")).toHaveCount(7);

    await dialog.getByRole("button", { name: /Prompt batch sweep/u }).click();
    const canvas = page.getByRole("region", { name: "Images canvas" });
    await expect(canvas).toBeVisible();
    await expect(canvas.getByText("4 prompts", { exact: true })).toBeVisible();

    await page.getByRole("button", { name: "Run All" }).click();
    const panel = page.getByRole("region", { name: "Run" });
    await expect(panel).toContainText("Finished");
    expect(aiden.openRouter!.imageRequests).toHaveLength(4);

    // Output holds all 4 batch images; Generate Image also shows an inline preview carousel.
    await expect(outputNode(canvas).getByRole("img", IMAGE_ONE)).toBeVisible();
    await expect(outputNode(canvas).getByRole("img", { name: "Generated image 4", exact: true })).toBeVisible();
    await expectDecoded(outputNode(canvas).getByRole("img", IMAGE_ONE));
    await expect(generateNode(canvas).getByRole("img", IMAGE_ONE)).toBeVisible();
    await expect(generateNode(canvas).getByText("1 / 4", { exact: true })).toBeVisible();

    // Switch to History tab and open the first image in the viewer to test Compare and Delete.
    await page.getByRole("tab", { name: "History", exact: true }).click();
    await page.getByRole("button", { name: "Open image 1 of 4", exact: true }).click();
    const viewer = page.getByRole("dialog");
    await expect(viewer).toBeVisible();
    await viewer.getByRole("button", { name: "Compare", exact: true }).click();
    await expect(viewer.getByRole("button", { name: "Slider", exact: true })).toHaveAttribute("aria-pressed", "true");
    await viewer.getByRole("button", { name: "Side-by-Side", exact: true }).click();
    await expect(viewer.getByRole("button", { name: "Side-by-Side", exact: true })).toHaveAttribute("aria-pressed", "true");
    await viewer.getByRole("button", { name: "Compare", exact: true }).click();

    await viewer.getByRole("button", { name: "Delete image", exact: true }).click();
    const confirm = page.getByRole("alertdialog", { name: "Delete image?" });
    await expect(confirm).toBeVisible();
    await confirm.getByRole("button", { name: "Delete", exact: true }).click();
    await expect(confirm).toBeHidden();
    // Viewer advances cleanly across the surviving 3 images.
    await expect(viewer).toContainText("of 3");
  });

  test("Generate Image parameters drawer and searchable ModelPicker update and save cleanly", async ({ aiden }) => {
    const { page } = aiden;
    const canvas = await newStarter(page, "A sunlit studio chair");
    await expect(page.getByText("Saved", { exact: true })).toBeVisible();

    // Inline aspect ratio and count selectors.
    await canvas.getByRole("combobox", { name: "Aspect ratio" }).click();
    await page.getByRole("option", { name: "16:9", exact: true }).click();
    await canvas.getByRole("combobox", { name: "Image count" }).click();
    await page.getByRole("option", { name: "2", exact: true }).click();

    // Collapsible Advanced drawer with seed input updates the badge count.
    await canvas.getByRole("button", { name: "Advanced", exact: true }).click();
    const seed = canvas.getByRole("spinbutton", { name: "Seed" });
    await expect(seed).toBeVisible();
    await seed.fill("42");
    await expect(canvas.getByRole("button", { name: "Advanced · 1" })).toBeVisible();

    // Searchable ModelPicker popover filters and keeps selection.
    await canvas.getByRole("button", { name: /^Image model:/u }).click();
    const search = page.getByRole("searchbox", { name: "Search image models" });
    await expect(search).toBeVisible();
    await search.fill("Gemini 3.1 Flash Image");
    await page.getByRole("listbox", { name: "Image models" }).getByRole("option", { name: /^Nano Banana 2 \(Gemini 3\.1 Flash Image\)/u }).click();
    await expect(search).toBeHidden();
    await expect(page.getByText("Saved", { exact: true })).toBeVisible();
  });

  test("Settings exposes all 5 image providers (including Google Gemini & OpenAI) and Create Images preferences", async ({ aiden }) => {
    const { page } = aiden;
    await finishLmStudioOnboarding(page);
    await page.getByRole("button", { name: "Settings" }).click();

    // Settings -> Image Generation lists all 5 providers.
    await page.getByRole("button", { name: "Image Generation", exact: true }).click();
    for (const provider of ["OpenRouter", "Replicate", "fal", "Google Gemini", "OpenAI"]) {
      await expect(page.getByText(provider, { exact: true }).first()).toBeVisible();
    }

    // Settings -> Create Images persists preferences and mirrors to localStorage.
    await page.getByRole("button", { name: "Create Images", exact: true }).click();
    await expect(page.getByRole("switch", { name: /Auto-save generated images/u })).toBeChecked();
    await page.getByRole("radio", { name: /Mouse/u }).click();
    await page.getByRole("radio", { name: /Always confirm before running/u }).click();
    await expect.poll(() => page.evaluate(() => window.localStorage.getItem("aiden.createImages.navPreset"))).toBe("mouse");
    await expect.poll(() => page.evaluate(() => window.localStorage.getItem("aiden.createImages.runConfirmation"))).toBe("always");
  });

  test("canvas supports node resize, inline rename, pane/node/edge right-click menus, and edge splitting", async ({ aiden }) => {
    const { page } = aiden;
    const canvas = await newStarter(page, "A sunlit glass pavilion");
    await expect(page.getByText("Saved", { exact: true })).toBeVisible();
    await page.getByRole("button", { name: "Fit to screen" }).click();

    // 1. Select Prompt node and drag its bottom-right NodeResizer handle; dimensions persist.
    const promptNode = canvas.locator(".react-flow__node-prompt").first();
    const promptTitle = promptNode.getByTitle("Double-click to rename");
    await promptTitle.click();
    const resizeHandle = promptNode.locator(".react-flow__resize-control.bottom.right").first();
    await expect(resizeHandle).toBeVisible();
    const beforeBox = await promptNode.boundingBox();
    const handleBox = await resizeHandle.boundingBox();
    expect(beforeBox).not.toBeNull();
    expect(handleBox).not.toBeNull();
    const startX = handleBox!.x + handleBox!.width / 2;
    const startY = handleBox!.y + handleBox!.height / 2;
    await page.mouse.move(startX, startY);
    await page.mouse.down();
    await page.mouse.move(startX + 110, startY + 80, { steps: 8 });
    await page.mouse.up();
    await expect(promptNode.locator(".image-node")).toHaveAttribute("data-sized", "true");
    const afterBox = await promptNode.boundingBox();
    expect(afterBox!.width).toBeGreaterThan(beforeBox!.width + 40);
    expect(afterBox!.height).toBeGreaterThan(beforeBox!.height + 30);
    await expect(page.getByText("Saved", { exact: true })).toBeVisible();
    const { workflows } = await invokeImages<{ workflows: { id: string; title: string }[] }>(page, "imageWorkflows:list", {});
    const starterId = workflows.find((wf) => wf.title === "Prompt to image")!.id;
    const { workflow: savedAfterResize } = await invokeImages<{ workflow: WorkflowDocV1 }>(page, "imageWorkflows:get", {
      workflowId: starterId,
    });
    const savedPrompt = savedAfterResize.nodes.find((node) => node.type === "prompt");
    expect(savedPrompt?.dimensions?.width).toBeGreaterThan(300);
    expect(savedPrompt?.dimensions?.height).toBeGreaterThan(180);

    // 2. Right-click Prompt node -> Rename node… inline edit + Reset size.
    await promptTitle.click({ button: "right" });
    const nodeMenu = page.getByRole("menu", { name: "Node actions" });
    await expect(nodeMenu).toBeVisible();
    await nodeMenu.getByRole("menuitem", { name: "Rename node…" }).click();
    const titleInput = promptNode.getByRole("textbox", { name: "Node title" });
    await expect(titleInput).toBeVisible();
    await titleInput.fill("Hero Concept");
    await titleInput.press("Enter");
    await expect(promptTitle).toHaveText("Hero Concept");

    await promptTitle.click({ button: "right" });
    await expect(nodeMenu).toBeVisible();
    await nodeMenu.getByRole("menuitem", { name: "Reset size" }).click();
    await expect(promptNode.locator(".image-node")).not.toHaveAttribute("data-sized", "true");

    // 3. Right-click empty canvas pane -> Snap to Grid, Auto-arrange, and Add Node.
    const pane = canvas.locator(".react-flow__pane");
    const paneBox = await pane.boundingBox();
    expect(paneBox).not.toBeNull();
    const emptyX = paneBox!.x + paneBox!.width * 0.85;
    const emptyY = paneBox!.y + paneBox!.height * 0.22;
    await page.mouse.click(emptyX, emptyY, { button: "right" });
    const paneMenu = page.getByRole("menu", { name: "Canvas actions" });
    await expect(paneMenu).toBeVisible();
    await paneMenu.getByRole("menuitem", { name: "Snap to Grid" }).click();
    await expect(page.getByRole("button", { name: "Snap to grid" })).toHaveAttribute("aria-pressed", "true");

    await page.mouse.click(emptyX, emptyY, { button: "right" });
    await expect(paneMenu).toBeVisible();
    await paneMenu.getByRole("menuitem", { name: "Auto-arrange" }).click();
    await expect(paneMenu).toBeHidden();

    await page.mouse.click(emptyX, emptyY, { button: "right" });
    await expect(paneMenu).toBeVisible();
    await paneMenu.getByRole("menuitem", { name: "Annotate", exact: true }).click();
    await expect(canvas.locator(".react-flow__node")).toHaveCount(4);

    // 4. Right-click the text wire between Prompt and Generate Image -> Insert LLM Prompt splits & rewires.
    await page.getByRole("button", { name: "Tidy layout" }).click();
    await page.getByRole("button", { name: "Fit to screen" }).click();
    const edgeMidpoint = await canvas.locator(".react-flow__edge-interaction").first().evaluate((el) => {
      const path = el as SVGPathElement;
      const pt = path.getPointAtLength(path.getTotalLength() / 2);
      const ctm = path.getScreenCTM();
      if (!ctm) return null;
      return { x: pt.x * ctm.a + pt.y * ctm.c + ctm.e, y: pt.x * ctm.b + pt.y * ctm.d + ctm.f };
    });
    expect(edgeMidpoint).not.toBeNull();
    await page.mouse.click(edgeMidpoint!.x, edgeMidpoint!.y, { button: "right" });
    const wireMenu = page.getByRole("menu", { name: "Wire actions" });
    await expect(wireMenu).toBeVisible();
    await wireMenu.getByRole("menuitem", { name: "Insert LLM Prompt" }).click();
    await expect(canvas.locator(".react-flow__node")).toHaveCount(5);
    await expect(canvas.locator(".react-flow__edge")).toHaveCount(3);
    await expect(canvas.locator(".react-flow__node-llm-prompt")).toHaveCount(1);
    await expect(page.getByText("Saved", { exact: true })).toBeVisible();
  });

  test("Cmd/Ctrl+Enter runs with inline preview, Skip unchanged reuses cache, Quick Add spawns nodes, and locked Group skips execution", async ({ aiden }) => {
    const { page } = aiden;
    const openRouter = aiden.openRouter!;
    const canvas = await newStarter(page, "A cobalt ceramic lantern");
    const promptBox = canvas.getByRole("textbox", { name: "Prompt text" });

    // 1. Cmd/Ctrl+Enter runs directly from inside the prompt textarea and shows inline preview on Generate Image.
    await promptBox.focus();
    await page.keyboard.press(process.platform === "darwin" ? "Meta+Enter" : "Control+Enter");
    const runPanel = page.getByRole("region", { name: "Run" });
    await expect(runPanel).toContainText("Finished");
    await expect(generateNode(canvas).getByRole("img", IMAGE_ONE)).toBeVisible();
    await expectDecoded(generateNode(canvas).getByRole("img", IMAGE_ONE));
    expect(openRouter.imageRequests).toHaveLength(1);

    // 2. Skip unchanged cache-skip: rerunning unchanged inputs sends 0 extra provider requests.
    const skipToggle = runPanel.getByRole("switch", { name: "Skip unchanged" });
    await expect(skipToggle).toBeVisible();
    await skipToggle.click();
    await expect(skipToggle).toBeChecked();
    await page.getByRole("button", { name: "Run All" }).click();
    await expect(runPanel).toContainText("Finished");
    expect(openRouter.imageRequests).toHaveLength(1);
    // Turn Skip unchanged back off for the locked-group check below.
    await skipToggle.click();
    await expect(skipToggle).not.toBeChecked();

    // 3. Double-clicking empty canvas opens searchable Quick Add and spawns a node.
    await page.getByRole("button", { name: "Fit to screen" }).click();
    const pane = canvas.locator(".react-flow__pane");
    const paneBox = await pane.boundingBox();
    expect(paneBox).not.toBeNull();
    await page.mouse.dblclick(paneBox!.x + paneBox!.width * 0.85, paneBox!.y + paneBox!.height * 0.22);
    const quickAdd = page.getByRole("dialog", { name: "Quick add node" });
    await expect(quickAdd).toBeVisible();
    const quickSearch = quickAdd.getByRole("searchbox", { name: "Search nodes" });
    await quickSearch.fill("Compare");
    await quickSearch.press("Enter");
    await expect(quickAdd).toBeHidden();
    await expect(canvas.locator(".react-flow__node-image-compare")).toHaveCount(1);

    // 4. Put Generate Image inside a Group, lock the Group, edit the prompt, and verify Run All skips it (0 extra requests).
    const genTitle = generateNode(canvas).getByTitle("Double-click to rename");
    await genTitle.click({ button: "right" });
    const nodeMenu = page.getByRole("menu", { name: "Node actions" });
    await expect(nodeMenu).toBeVisible();
    await nodeMenu.getByRole("menuitem", { name: "Group selected" }).click();
    await expect(canvas.locator(".react-flow__node-group")).toHaveCount(1);

    await canvas.getByRole("button", { name: /Lock Group \(skip on Run All\)/u }).click();
    await expect(canvas.getByText("Skipped", { exact: true })).toBeVisible();

    await promptBox.fill("A cobalt ceramic lantern with snow");
    await expect(page.getByText("Saved", { exact: true })).toBeVisible();
    await page.getByRole("button", { name: "Run All" }).click();
    await expect(runPanel).toContainText("Finished");
    expect(openRouter.imageRequests).toHaveLength(1);
  });
});
