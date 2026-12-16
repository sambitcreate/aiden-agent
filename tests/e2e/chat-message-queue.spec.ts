import { readFile } from "node:fs/promises";
import path from "node:path";
import {
  composerPrimaryButton,
  expect,
  expectSquircleButtons,
  finishLmStudioOnboarding,
  REPOSITORY_ROOT,
  test,
  type CapturedLmStudioRequest,
} from "./fixtures";

function lastUserText(request: CapturedLmStudioRequest): string | undefined {
  const body = request.body as {
    messages?: Array<{ role: string; content: string | Array<{ type: string; text?: string }> }>;
  } | null;
  const user = body?.messages
    ?.slice()
    .reverse()
    .find((message) => message.role === "user");
  return typeof user?.content === "string"
    ? user.content
    : user?.content.map((part) => part.text ?? "").join("");
}

test("composer squircle follows resizing and draft growth without clipping access controls", async ({
  aiden,
}) => {
  const { page } = aiden;
  await expectSquircleButtons(page);
  await finishLmStudioOnboarding(page);
  await expectSquircleButtons(page);
  const shell = page.locator(".composer-shell");
  const composer = page.locator("textarea");
  expect(await page.evaluate(() => CSS.supports("corner-shape", "squircle"))).toBe(true);
  const assertShape = async () => {
    await expect(shell).toHaveCSS("corner-shape", "squircle");
    await expect(shell).toHaveCSS("border-top-left-radius", "40px");
    await expect(shell).toHaveCSS("overflow", "visible");
    await expect(shell).toHaveCSS("clip-path", "none");
    expect(await shell.evaluate((element) => getComputedStyle(element).boxShadow)).not.toBe("none");
  };
  await assertShape();
  const initial = await shell.boundingBox();
  await composer.fill(
    Array.from({ length: 8 }, (_, index) => `Draft line ${index + 1}`).join("\n"),
  );
  await expect
    .poll(async () => (await shell.boundingBox())!.height)
    .toBeGreaterThan(initial!.height);
  await aiden.app.evaluate(({ BrowserWindow }) =>
    BrowserWindow.getAllWindows()[0].setSize(900, 720),
  );
  await expect.poll(async () => (await shell.boundingBox())!.width).toBeLessThan(initial!.width);
  await assertShape();
  await composer.fill("");
  // A fresh install starts in No workspace, whose composer always shows the approvals chip.
  const approvals = page.getByRole("button", { name: /^Approvals: /u });
  await approvals.click();
  const options = page.getByRole("radiogroup", { name: "Approvals" });
  const chatOnly = options.getByRole("radio", { name: "Approvals: Chat only", exact: true });
  // Clicking a choice above the shell also verifies that overflow is hit-testable.
  await expect(options).toBeVisible();
  await expectSquircleButtons(page);
  expect((await options.boundingBox())!.y).toBeLessThan((await shell.boundingBox())!.y);
  await chatOnly.click();
  await expect(page.getByRole("button", { name: /^Approvals: Chat only\./u })).toBeVisible();
  await composer.fill("");
  await assertShape();
  await page.screenshot({ path: test.info().outputPath("squircle-composer.png") });
});

test("workspace bar auto-hides after sending and its appearance setting survives relaunch", async ({
  aiden,
}) => {
  let page = aiden.page;
  await finishLmStudioOnboarding(page);
  const persistedMessage = "Hide the bar after this persisted user message.";
  const composer = () => page.locator("textarea");
  const bar = () => page.locator(".composer-context-collapse");
  const transcriptMessage = (text: string) =>
    page.locator("[data-subagent-chip-focus-scope]").getByText(text, { exact: true });
  const sentChat = () =>
    page.locator("[data-sidebar]").getByRole("button", { name: /^Deterministic E2E response/u });
  await expect(bar()).toBeVisible();
  await composer().fill(persistedMessage);
  await expect(bar()).toHaveAttribute("data-collapsed", "false");
  await composer().press("Enter");
  await expect(bar()).toHaveAttribute("data-collapsed", "true");
  await expect(bar()).toHaveAttribute("inert", "");
  await expect(bar()).toHaveAttribute("aria-hidden", "true");
  await expect(bar()).toBeHidden();
  await expect(page.getByRole("button", { name: "Stop generating" })).toBeHidden();

  const openAppearance = async () => {
    await page.getByRole("button", { name: "Settings", exact: true }).click();
    await page
      .getByRole("navigation", { name: "Settings" })
      .getByRole("button", { name: "Preferences", exact: true })
      .click();
  };
  const openSentChat = async () => {
    const back = page.getByRole("button", { name: "Back to app", exact: true });
    if (await back.isVisible()) await back.click();
    // The app can still be resolving its startup/index route after the window
    // appears. Wait until that route has produced a usable composer before
    // sending a sidebar selection that could otherwise be superseded.
    await expect(composer()).toBeVisible();
    await expect(composer()).toBeEnabled();
    await expect(sentChat()).toBeVisible();
    if ((await sentChat().getAttribute("aria-current")) !== "page") {
      await sentChat().click();
    }
    await expect(sentChat()).toHaveAttribute("aria-current", "page");
    await expect(transcriptMessage(persistedMessage)).toBeVisible();
  };
  // The Appearance page no longer exposes these controls; drive the
  // underlying settings fields through settings:set instead. Live
  // application is only asserted after a relaunch, where bootstrapping
  // runs the real useTheme -> applyAppearanceConfig path.
  const readAppearance = () =>
    page.evaluate(async () => {
      const { ipc } = (
        window as unknown as {
          aidenAPI: {
            ipc: {
              invoke(channel: string): Promise<{
                autoHideComposerContext: boolean;
                reduceMotion: string;
              }>;
            };
          };
        }
      ).aidenAPI;
      return ipc.invoke("settings:getAppearance");
    });
  const patchAppearance = (patch: {
    autoHideComposerContext?: boolean;
    reduceMotion?: "system" | "on" | "off";
  }) =>
    page.evaluate(async (value) => {
      const { ipc } = (
        window as unknown as {
          aidenAPI: {
            ipc: { invoke(channel: string, patch?: unknown): Promise<unknown> };
          };
        }
      ).aidenAPI;
      const current = await ipc.invoke("settings:getAppearance");
      await ipc.invoke("settings:set", {
        appearance: { ...(current as object), ...value },
      });
    }, patch);
  const storedAppearance = async () => {
    try {
      return JSON.parse(await readFile(path.join(aiden.userDataDir, "settings.json"), "utf8"))
        .settings?.appearance;
    } catch (error) {
      // A fresh profile may not have written settings.json yet. Poll until
      // the patched value is durable, but surface any other read failure.
      if ((error as NodeJS.ErrnoException).code === "ENOENT") return undefined;
      throw error;
    }
  };
  await openAppearance();
  // The file only gains the field once persisted; the normalized read shows
  // the default until then.
  await expect(readAppearance()).resolves.toMatchObject({
    autoHideComposerContext: true,
  });
  await patchAppearance({ autoHideComposerContext: false });
  await expect.poll(async () => (await storedAppearance())?.autoHideComposerContext).toBe(false);

  page = await aiden.relaunch();
  await openSentChat();
  await expect(readAppearance()).resolves.toMatchObject({
    autoHideComposerContext: false,
  });
  await expect(bar()).toBeVisible();
  await expect(bar()).toHaveAttribute("data-collapsed", "false");

  await patchAppearance({ reduceMotion: "on", autoHideComposerContext: true });
  await expect.poll(async () => (await storedAppearance())?.autoHideComposerContext).toBe(true);
  await expect.poll(async () => (await storedAppearance())?.reduceMotion).toBe("on");

  page = await aiden.relaunch();
  await expect(page.locator("html")).toHaveAttribute("data-reduce-motion", "true");
  await openSentChat();
  await expect(bar()).toBeHidden();
  expect(
    await bar().evaluate((element) =>
      Number.parseFloat(getComputedStyle(element).transitionDuration),
    ),
  ).toBeLessThan(0.001);
  await page.getByRole("button", { name: "New Agent", exact: true }).click();
  await expect(bar()).toBeVisible();
});

test("an unsuccessful first message save keeps the workspace bar and draft visible", async ({
  aiden,
}) => {
  const { page } = aiden;
  await finishLmStudioOnboarding(page);
  await aiden.app.evaluate(({ ipcMain }) => {
    ipcMain.removeHandler("chats:createWithFirstMessage");
    ipcMain.handle("chats:createWithFirstMessage", () => {
      throw new Error("Queue test: message save rejected");
    });
  });
  await page.locator("textarea").fill("Keep this draft after a failed save.");
  await page.locator("textarea").press("Enter");
  await expect(page.getByText(/Queue test: message save rejected/u)).toBeVisible();
  await expect(page.locator("textarea")).toHaveValue("Keep this draft after a failed save.");
  await expect(page.locator(".composer-context-collapse")).toBeVisible();
  await expect(page.locator(".composer-context-collapse")).toHaveAttribute(
    "data-collapsed",
    "false",
  );
});

test("queued messages edit, reorder and delete without changing the composer draft", async ({
  aiden,
}) => {
  const { page, lmStudio } = aiden;
  await finishLmStudioOnboarding(page);
  lmStudio.holdCompletions!();
  const composer = page.locator("textarea");
  await composer.fill("First response held for queue controls.");
  await composer.press("Enter");
  await expect(page.getByRole("button", { name: "Stop generating" })).toBeVisible();
  await composer.fill("Queued first");
  await expect(page.getByRole("button", { name: "Queue message", exact: true })).toBeEnabled();
  await composer.press("Enter");
  await expect(composer).toHaveValue("");
  await composer.fill("Queued second");
  await page.getByRole("button", { name: "Queue message", exact: true }).click();
  const queue = page.getByRole("region", { name: "Queued messages", exact: true });
  await expect(queue.getByRole("listitem")).toHaveCount(2);
  await composer.fill("My separate unsent draft");
  await page.screenshot({ path: test.info().outputPath("queued-messages.png") });

  await queue.getByRole("button", { name: "Edit queued message 2", exact: true }).click();
  const editor = page.getByRole("dialog", { name: "Edit queued message", exact: true });
  const editText = editor.getByRole("textbox", { name: "Queued message text" });
  await expect(editText).toHaveValue("Queued second");
  await expectSquircleButtons(page);
  await page.screenshot({ path: test.info().outputPath("queued-message-editor.png") });
  await editText.fill("Discard this edit");
  await page.keyboard.press("Escape");
  await expect(editor).toBeHidden();
  await expect(
    queue.getByRole("button", { name: "Edit queued message 2", exact: true }),
  ).toBeFocused();
  await queue.getByRole("button", { name: "Edit queued message 2", exact: true }).click();
  await expect(editText).toHaveValue("Queued second");
  await editText.fill("Edited priority message");
  await editor.getByRole("button", { name: "Move up", exact: true }).click();
  await editor.getByRole("button", { name: "Save changes", exact: true }).click();
  await expect(queue.getByRole("listitem").first()).toContainText("Edited priority message");
  await expect(composer).toHaveValue("My separate unsent draft");

  // Keyboard ordering uses the same path as dragging and retains the focused row.
  const reorder = queue.getByRole("button", { name: "Reorder queued message 1", exact: true });
  await reorder.focus();
  await reorder.press("Alt+ArrowDown");
  await expect(queue.getByRole("listitem").last()).toContainText("Edited priority message");
  await expect(queue.getByRole("listitem")).toHaveCount(2);
  await expect(composer).toHaveValue("My separate unsent draft");
  await queue.getByRole("button", { name: "Delete queued message 2", exact: true }).click();
  await queue.getByRole("button", { name: "Delete queued message 1", exact: true }).click();
  await expect(queue).toBeHidden();
  await expect(composer).toBeFocused();
  lmStudio.releaseCompletions!();
  await expect(page.getByRole("button", { name: "Stop generating" })).toBeHidden();
  expect(
    lmStudio.requests.filter((request) => lastUserText(request) === "Queued first"),
  ).toHaveLength(0);
});

test("Stop pauses queued messages instead of erasing them, and Resume sends them", async ({
  aiden,
}) => {
  const { page, lmStudio } = aiden;
  await finishLmStudioOnboarding(page);
  lmStudio.holdCompletions!();
  const composer = page.locator("textarea");
  await composer.fill("Response that will be stopped");
  await composer.press("Enter");
  await expect(page.getByRole("button", { name: "Stop generating" })).toBeVisible();
  await composer.fill("Keep me after Stop");
  await expect(page.getByRole("button", { name: "Queue message", exact: true })).toBeEnabled();
  await composer.press("Enter");
  const queue = page.getByRole("region", { name: "Queued messages", exact: true });
  await expect(queue.getByRole("listitem")).toHaveCount(1);

  await page.getByRole("button", { name: "Stop generating" }).click();
  await expect(page.getByRole("button", { name: "Stop generating" })).toBeHidden();
  await expect(queue.getByRole("listitem")).toContainText("Keep me after Stop");
  await expect(queue.getByRole("status")).toContainText("Paused");
  expect(
    lmStudio.requests.filter((request) => lastUserText(request) === "Keep me after Stop"),
  ).toHaveLength(0);

  lmStudio.releaseCompletions!();
  await queue.getByRole("button", { name: "Resume queue", exact: true }).click();
  await expect
    .poll(
      () =>
        lmStudio.requests.filter((request) => lastUserText(request) === "Keep me after Stop")
          .length,
    )
    .toBe(1);
  await expect(queue).toBeHidden();
});

test("the busy send pill offers only Steer and Queue, and hold-drag-release sends in the chosen mode", async ({
  aiden,
}) => {
  const { page, lmStudio } = aiden;
  await finishLmStudioOnboarding(page);
  lmStudio.holdCompletions!();
  const composer = page.locator("textarea");
  await composer.fill("First response before choosing a mode");
  await composer.press("Enter");
  await expect(page.getByRole("button", { name: "Stop generating" })).toBeVisible();

  // With nothing to send, picking a mode only switches the pill.
  await page.getByRole("button", { name: "Choose message action" }).click();
  const modes = page.getByRole("menuitemradio");
  await expect(modes).toHaveCount(2);
  await expect(modes.nth(0)).toContainText("Steer");
  await expect(modes.nth(1)).toContainText("Queue");
  await page.getByRole("menuitemradio", { name: /^Steer/u }).click();
  await expect(page.getByRole("button", { name: "Steer response" })).toBeVisible();
  await expect(page.getByText(/Guidance sent/u)).toHaveCount(0);

  // Holding the label opens the menu; releasing on Queue sends the draft as a follow-up.
  await composer.fill("Queue me by holding");
  const pill = (await page.getByRole("button", { name: "Steer response" }).boundingBox())!;
  await page.mouse.move(pill.x + pill.width / 2, pill.y + pill.height / 2);
  await page.mouse.down();
  const queueMode = page.getByRole("menuitemradio", { name: /^Queue/u });
  await expect(queueMode).toBeVisible();
  const target = (await queueMode.boundingBox())!;
  await page.mouse.move(target.x + target.width / 2, target.y + target.height / 2, { steps: 4 });
  await page.mouse.up();
  const queue = page.getByRole("region", { name: "Queued messages", exact: true });
  await expect(queue.getByRole("listitem")).toContainText("Queue me by holding");
  await expect(composer).toHaveValue("");
  await expect(page.getByRole("button", { name: "Queue message", exact: true })).toBeVisible();
  expect(
    lmStudio.requests.filter((request) => lastUserText(request) === "Queue me by holding"),
  ).toHaveLength(0);
  lmStudio.releaseCompletions!();
  await expect
    .poll(
      () =>
        lmStudio.requests.filter((request) => lastUserText(request) === "Queue me by holding")
          .length,
    )
    .toBe(1);
});

test("Steer queues text guidance without stopping the active response", async ({ aiden }) => {
  const { page, lmStudio } = aiden;
  await finishLmStudioOnboarding(page);
  lmStudio.holdCompletions!();
  const composer = page.locator("textarea");
  await composer.fill("First response before guidance");
  await composer.press("Enter");
  await expect(page.getByRole("button", { name: "Stop generating" })).toBeVisible();
  await composer.fill("Use a shorter answer");
  // Picking Steer with a draft sends it as guidance right away.
  await page.getByRole("button", { name: "Choose message action" }).click();
  await page.getByRole("menuitemradio", { name: /^Steer/u }).click();
  await expect(page.getByRole("button", { name: "Steer response" })).toBeVisible();
  await expect(composer).toHaveValue("");
  // The receipt arrives only after main saved the guidance and Pi accepted it.
  await expect(page.getByText(/Guidance sent/u)).toBeVisible();
  await expect(page.getByText("Use a shorter answer", { exact: true })).toHaveCount(1);
  await expect(page.getByRole("button", { name: "Stop generating" })).toBeVisible();
  lmStudio.releaseCompletions!();
  await expect
    .poll(() =>
      lmStudio.requests.some((request) =>
        JSON.stringify(request.body).includes("Use a shorter answer"),
      ),
    )
    .toBe(true);
  await expect(composerPrimaryButton(page)).toBeVisible();
  await expect(page.getByText("Use a shorter answer", { exact: true })).toHaveCount(1);
});

test("Steer on a queued message adds it to the running response once", async ({ aiden }) => {
  const { page, lmStudio } = aiden;
  await finishLmStudioOnboarding(page);
  lmStudio.holdCompletions!();
  const composer = page.locator("textarea");
  await composer.fill("Response that takes queued guidance");
  await composer.press("Enter");
  await expect(page.getByRole("button", { name: "Stop generating" })).toBeVisible();
  const queueButton = page.getByRole("button", { name: "Queue message", exact: true });
  const queue = page.getByRole("region", { name: "Queued messages", exact: true });
  await composer.fill("Stay queued for later");
  await expect(queueButton).toBeEnabled();
  await composer.press("Enter");
  await expect(queue.getByRole("listitem")).toHaveCount(1);
  await composer.fill("Prefer bullet points");
  await expect(queueButton).toBeEnabled();
  await composer.press("Enter");
  await expect(queue.getByRole("listitem")).toHaveCount(2);
  await expectSquircleButtons(page);
  const steer = queue.getByRole("button", { name: "Steer with queued message 2", exact: true });
  await steer.focus();
  await steer.press("Enter");
  await expect(queue.getByRole("listitem")).toHaveCount(1);
  await expect(queue.getByRole("listitem")).toContainText("Stay queued for later");
  await expect(page.getByText("Prefer bullet points", { exact: true })).toHaveCount(1);
  await expect(composer).toBeFocused();
  await expect(page.getByRole("button", { name: "Stop generating" })).toBeVisible();
  lmStudio.releaseCompletions!();
  await expect
    .poll(() =>
      lmStudio.requests.some((request) => lastUserText(request) === "Prefer bullet points"),
    )
    .toBe(true);
  // The steered message is read by the same run; the other row runs as its own turn.
  await expect
    .poll(() =>
      lmStudio.requests.some((request) => lastUserText(request) === "Stay queued for later"),
    )
    .toBe(true);
  await expect(composerPrimaryButton(page)).toBeVisible();
  await expect(page.getByText("Prefer bullet points", { exact: true })).toHaveCount(1);
});

test("Stop before Aiden reads accepted Steer guidance keeps it once in the conversation", async ({
  aiden,
}) => {
  const { page, lmStudio } = aiden;
  await finishLmStudioOnboarding(page);
  lmStudio.holdCompletions!();
  const composer = page.locator("textarea");
  await composer.fill("Response that will be stopped");
  await composer.press("Enter");
  await expect(page.getByRole("button", { name: "Stop generating" })).toBeVisible();
  await composer.fill("Guidance that must not vanish");
  await page.getByRole("button", { name: "Choose message action" }).click();
  await page.getByRole("menuitemradio", { name: /^Steer/u }).click();
  await expect(composer).toHaveValue("");
  // Admission writes the guidance to the transcript before Pi reads it.
  await expect(page.getByText("Guidance that must not vanish", { exact: true })).toHaveCount(1);
  await page.getByRole("button", { name: "Stop generating" }).click();
  await expect(page.getByRole("button", { name: "Stop generating" })).toBeHidden();
  await expect(page.getByText("Guidance that must not vanish", { exact: true })).toHaveCount(1);
  // Durable history is not handed back as an unsent draft.
  await expect(composer).toHaveValue("");
  lmStudio.releaseCompletions!();
  expect(
    lmStudio.requests.some((request) =>
      JSON.stringify(request.body).includes("Guidance that must not vanish"),
    ),
  ).toBe(false);
});

test("rejected and unknown Steer receipts keep the draft without replaying it", async ({
  aiden,
}) => {
  const { page, lmStudio } = aiden;
  await finishLmStudioOnboarding(page);
  lmStudio.holdCompletions!();
  const composer = page.locator("textarea");
  await composer.fill("First response before uncertain guidance");
  await composer.press("Enter");
  await expect(page.getByRole("button", { name: "Stop generating" })).toBeVisible();
  await aiden.app.evaluate(({ ipcMain }) => {
    const handlers = (
      ipcMain as unknown as {
        _invokeHandlers: Map<
          string,
          (event: Electron.IpcMainInvokeEvent, ...args: unknown[]) => unknown
        >;
      }
    )._invokeHandlers;
    const original = handlers.get("chat:admitRunInput")!;
    let attempts = 0;
    handlers.set("chat:admitRunInput", async (event, ...args) => {
      attempts += 1;
      if (attempts === 1) return { admitted: false, reason: "capacity", committed: false };
      await original(event, ...args);
      throw new Error("Guidance acknowledgment was lost.");
    });
  });
  await composer.fill("Keep this guidance");
  await page.getByRole("button", { name: "Choose message action" }).click();
  await page.getByRole("menuitemradio", { name: /^Steer/u }).click();
  await expect(page.getByText(/maximum pending guidance/u)).toBeVisible();
  await expect(composer).toHaveValue("Keep this guidance");
  // The closing menu hands focus back to its trigger a task later; typing
  // before then can land on the trigger and reopen the menu instead.
  await expect(page.getByRole("button", { name: "Choose message action" })).toBeFocused();
  await composer.press("Enter");
  await expect(page.getByText(/couldn't confirm the guidance/u)).toBeVisible();
  await expect(composer).toHaveValue("Keep this guidance");
  lmStudio.releaseCompletions!();
  await expect
    .poll(
      () =>
        lmStudio.requests.filter((request) =>
          JSON.stringify(request.body).includes("Keep this guidance"),
        ).length,
    )
    .toBe(1);
  await expect(composer).toHaveValue("Keep this guidance");
});

test("a Steer that misses the finishing response is sent once as the next turn", async ({
  aiden,
}) => {
  const { page, lmStudio } = aiden;
  await finishLmStudioOnboarding(page);
  lmStudio.holdCompletions!();
  const composer = page.locator("textarea");
  await composer.fill("First response before late guidance");
  await composer.press("Enter");
  await expect(page.getByRole("button", { name: "Stop generating" })).toBeVisible();
  // The run is past taking input (finishing up after agent_end): main
  // refuses guidance as run_not_active and saves nothing.
  await aiden.app.evaluate(({ ipcMain }) => {
    const handlers = (
      ipcMain as unknown as {
        _invokeHandlers: Map<
          string,
          (event: Electron.IpcMainInvokeEvent, ...args: unknown[]) => unknown
        >;
      }
    )._invokeHandlers;
    handlers.set("chat:admitRunInput", async () => ({
      admitted: false,
      reason: "run_not_active",
      committed: false,
    }));
  });
  await composer.fill("Late guidance becomes the next turn");
  await page.getByRole("button", { name: "Choose message action" }).click();
  await page.getByRole("menuitemradio", { name: /^Steer/u }).click();
  lmStudio.releaseCompletions!();
  await expect(page.getByText(/It will send as your next message/u)).toBeVisible();
  await expect(composer).toHaveValue("");
  await expect
    .poll(
      () =>
        lmStudio.requests.filter((request) =>
          JSON.stringify(request.body).includes("Late guidance becomes the next turn"),
        ).length,
    )
    .toBe(1);
  await expect(page.getByRole("button", { name: "Stop generating" })).toHaveCount(0);
  await expect(page.getByText("Late guidance becomes the next turn", { exact: true })).toHaveCount(
    1,
  );
  await expect(page.getByRole("button", { name: /queued message/u })).toHaveCount(0);
  // Settled with an empty queue: still exactly one provider request carried it.
  expect(
    lmStudio.requests.filter((request) =>
      JSON.stringify(request.body).includes("Late guidance becomes the next turn"),
    ).length,
  ).toBe(1);
});

test("a response finishing while the queue editor is open waits for the saved edit", async ({
  aiden,
}) => {
  const { page, lmStudio } = aiden;
  await finishLmStudioOnboarding(page);
  lmStudio.holdCompletions!();
  const composer = page.locator("textarea");
  await composer.fill("Hold until the queued editor opens.");
  await composer.press("Enter");
  await expect(page.getByRole("button", { name: "Stop generating" })).toBeVisible();
  await composer.fill("Original queued text");
  await expect(page.getByRole("button", { name: "Queue message", exact: true })).toBeEnabled();
  await composer.press("Enter");
  await page.getByRole("button", { name: "Edit queued message 1", exact: true }).click();
  const editor = page.getByRole("dialog", { name: "Edit queued message", exact: true });
  await editor.getByRole("textbox", { name: "Queued message text" }).fill("Saved after completion");
  lmStudio.releaseCompletions!();
  await expect(
    page.getByRole("button", { name: "Stop generating", includeHidden: true }),
  ).toBeHidden();
  // The response finished and saved its reply; a failed one would pause the
  // queue instead, which is a different scenario from waiting for the edit.
  await expect(
    page.getByRole("button", { name: "Fork from here", includeHidden: true }),
  ).toHaveCount(1);
  await expect(
    page
      .getByRole("region", { name: "Queued messages", includeHidden: true })
      .getByRole("status", { includeHidden: true }),
  ).toHaveText("1 queued");
  expect(
    lmStudio.requests.filter((request) => lastUserText(request) === "Original queued text"),
  ).toHaveLength(0);
  await editor.getByRole("button", { name: "Save changes", exact: true }).click();
  await expect
    .poll(
      () =>
        lmStudio.requests.filter((request) => lastUserText(request) === "Saved after completion")
          .length,
    )
    .toBe(1);
  await expect(page.getByRole("region", { name: "Queued messages" })).toBeHidden();
});

test("switching chats retains the queue without delivering it into another conversation", async ({
  aiden,
}) => {
  const { page, lmStudio } = aiden;
  await finishLmStudioOnboarding(page);
  lmStudio.holdCompletions!();
  const composer = page.locator("textarea");
  await composer.fill("Original chat before navigating.");
  await composer.press("Enter");
  await expect(page.getByRole("button", { name: "Stop generating" })).toBeVisible();
  await composer.fill("Only send in the original chat");
  await expect(page.getByRole("button", { name: "Queue message", exact: true })).toBeEnabled();
  await composer.press("Enter");
  await page.getByRole("button", { name: "Pause queue", exact: true }).click();
  await page.getByRole("button", { name: "New Agent", exact: true }).click();
  await expect(page.getByRole("region", { name: "Queued messages" })).toBeHidden();
  await composer.fill("New chat draft");
  lmStudio.releaseCompletions!();
  await page
    .locator("[data-sidebar]")
    .getByRole("button", { name: /^Deterministic E2E response/u })
    .click();
  const queue = page.getByRole("region", { name: "Queued messages" });
  await expect(queue).toContainText("Only send in the original chat");
  expect(
    lmStudio.requests.filter(
      (request) => lastUserText(request) === "Only send in the original chat",
    ),
  ).toHaveLength(0);
  await queue.getByRole("button", { name: "Resume queue", exact: true }).click();
  await expect(queue).toBeHidden();
  // The queue clears after durable append; the provider request starts asynchronously.
  await expect
    .poll(() =>
      lmStudio.requests.some(
        (request) => lastUserText(request) === "Only send in the original chat",
      ),
    )
    .toBe(true);
  const request = lmStudio.requests.find(
    (request) => lastUserText(request) === "Only send in the original chat",
  );
  expect(JSON.stringify(request?.body)).toContain("Original chat before navigating.");
  expect(JSON.stringify(request?.body)).not.toContain("New chat draft");
});

test("revisiting a running chat can queue and stop its exact response", async ({ aiden }) => {
  const { page, lmStudio } = aiden;
  await finishLmStudioOnboarding(page);
  lmStudio.holdCompletions!();
  const composer = page.locator("textarea");
  await composer.fill("Revisited active response");
  await composer.press("Enter");
  await expect(page.getByRole("button", { name: "Stop generating" })).toBeEnabled();
  await page.getByRole("button", { name: "New Agent", exact: true }).click();
  await page
    .locator("[data-sidebar]")
    .getByRole("button", { name: /^Revisited active response/u })
    .click();
  await expect(page.getByRole("button", { name: "Stop generating" })).toBeEnabled();
  await composer.fill("Queue after revisiting");
  await composer.press("Enter");
  const queue = page.getByRole("region", { name: "Queued messages", exact: true });
  await expect(queue).toContainText("Queue after revisiting");
  expect(
    lmStudio.requests.filter((request) => lastUserText(request) === "Queue after revisiting"),
  ).toHaveLength(0);
  await expect(page.getByRole("button", { name: "Stop generating" })).toBeEnabled();
  await page.getByRole("button", { name: "Stop generating" }).click();
  await expect(page.getByRole("button", { name: "Stop generating" })).toBeHidden();
  await expect(queue.getByRole("status")).toContainText("Paused");
  await expect(queue.getByRole("listitem")).toContainText("Queue after revisiting");
  expect(
    lmStudio.requests.filter((request) => lastUserText(request) === "Queue after revisiting"),
  ).toHaveLength(0);
});

test("Stop after revisiting cancels the detached response and permits a new message", async ({
  aiden,
}) => {
  const { page, lmStudio } = aiden;
  await finishLmStudioOnboarding(page);
  lmStudio.holdCompletions!();
  const composer = page.locator("textarea");
  const originalMessage = "Stop after returning to this chat";
  const originalChat = () =>
    page
      .locator("[data-sidebar]")
      .getByRole("button", { name: /^Stop after returning to this chat/u });
  const transcriptMessage = () =>
    page.locator("[data-subagent-chip-focus-scope]").getByText(originalMessage, { exact: true });
  const stop = () => page.getByRole("button", { name: "Stop generating" });
  await composer.fill(originalMessage);
  await composer.press("Enter");
  await expect(stop()).toBeEnabled();
  await expect(originalChat()).toHaveAttribute("aria-current", "page");
  // Stop is enabled while provider initialization is still pending. This case
  // exercises a running, held response, so establish that phase before leaving.
  // The mock records the request and starts its held SSE response synchronously.
  await expect
    .poll(
      () => lmStudio.requests.filter((request) => lastUserText(request) === originalMessage).length,
    )
    .toBe(1);
  await page.getByRole("button", { name: "New Agent", exact: true }).click();
  // Wait for New Agent's draft route to replace the old chat selection before
  // navigating back; otherwise the two async route changes can overlap.
  await expect(originalChat()).not.toHaveAttribute("aria-current", "page");
  await expect(composer).toBeVisible();
  await expect(composer).toBeEnabled();
  await expect(originalChat()).toBeVisible();
  await originalChat().click();
  await expect(originalChat()).toHaveAttribute("aria-current", "page");
  await expect(transcriptMessage()).toBeVisible();
  await expect(stop()).toBeEnabled();
  await stop().click();
  await expect(stop()).toBeHidden();
  await composer.fill("Fresh turn after returning and stopping");
  await composer.press("Enter");
  await expect
    .poll(
      () =>
        lmStudio.requests.filter(
          (request) => lastUserText(request) === "Fresh turn after returning and stopping",
        ).length,
    )
    .toBe(1);
});

test("Stop pauses queued image and text follow-ups without sending them", async ({ aiden }) => {
  const { page, lmStudio } = aiden;
  await finishLmStudioOnboarding(page);
  lmStudio.holdCompletions!();
  await aiden.app.evaluate(({ ipcMain }) => {
    // Hold the saved first message's receipt, then the start receipt, so each
    // phase of a send that shows Stop early is observed deterministically.
    const handlers = (
      ipcMain as unknown as {
        _invokeHandlers: Map<
          string,
          (event: Electron.IpcMainInvokeEvent, ...args: unknown[]) => unknown
        >;
      }
    )._invokeHandlers;
    const hold = (channel: string, name: string) => {
      const original = handlers.get(channel)!;
      let release: () => void = () => {};
      const gate = new Promise<void>((resolve) => {
        release = resolve;
      });
      (globalThis as unknown as Record<string, () => void>)[name] = release;
      handlers.set(channel, async (event, ...args) => {
        const receipt = await original(event, ...args);
        await gate;
        return receipt;
      });
    };
    hold("chats:createWithFirstMessage", "releaseQueueSaveReceipt");
    hold("chat:start", "releaseQueueStartReceipt");
  });
  const release = (name: string) =>
    aiden.app.evaluate((_electron, key) => {
      (globalThis as unknown as Record<string, () => void>)[key]!();
    }, name);
  const composer = page.locator("textarea");
  await composer.fill("First response for stop and resume.");
  await composer.press("Enter");
  await expect(page.getByRole("button", { name: "Stop generating" })).toBeVisible();
  const attach = page.getByRole("button", { name: "Attach files or images", exact: true });
  // Until the message is saved, a failed send restores its own payload, so
  // attachment intake stays closed and cannot merge new files into it.
  await expect(attach).toBeDisabled();
  await release("releaseQueueSaveReceipt");
  // Once saved, the send is settled while the response is still starting:
  // intake reopens alongside Steer and Queue.
  await expect(attach).toBeEnabled();
  await expect(page.getByRole("button", { name: "Stop generating" })).toBeVisible();
  const image = (await readFile(path.join(REPOSITORY_ROOT, "resources/app-icon.png"))).toString(
    "base64",
  );
  await composer.evaluate((element, base64) => {
    const bytes = Uint8Array.from(atob(base64), (character) => character.charCodeAt(0));
    const data = new DataTransfer();
    data.items.add(new File([bytes], "clipboard.png", { type: "image/png" }));
    element.dispatchEvent(
      new ClipboardEvent("paste", { bubbles: true, cancelable: true, clipboardData: data }),
    );
  }, image);
  await expect(
    page.getByRole("button", { name: "Remove Pasted image.png", exact: true }),
  ).toBeVisible();
  await composer.fill("Queued image first");
  await expect(page.getByRole("button", { name: "Queue message", exact: true })).toBeEnabled();
  await composer.press("Enter");
  await composer.fill("Queued text second");
  await expect(page.getByRole("button", { name: "Queue message", exact: true })).toBeEnabled();
  await composer.press("Enter");
  const queue = page.getByRole("region", { name: "Queued messages", exact: true });
  await expect(queue.getByRole("img", { name: "Pasted image.png" })).toBeVisible();
  await release("releaseQueueStartReceipt");
  await page.getByRole("button", { name: "Stop generating" }).click();
  await expect(page.getByRole("button", { name: "Stop generating" })).toBeHidden();
  await expect(queue.getByRole("status")).toContainText("2 queued · Paused");
  await expect(queue.getByRole("img", { name: "Pasted image.png" })).toBeVisible();
  expect(
    lmStudio.requests.filter((request) => lastUserText(request)?.startsWith("Queued ")),
  ).toHaveLength(0);
  lmStudio.releaseCompletions!();
  await expect(page.getByRole("button", { name: "Stop generating" })).toBeHidden();
  const queued = lmStudio.requests.filter((request) =>
    lastUserText(request)?.startsWith("Queued "),
  );
  expect(queued).toHaveLength(0);
});

test("messages sent during compaction queue behind it and survive a failed compaction", async ({
  aiden,
}) => {
  const { app, page, lmStudio } = aiden;
  await finishLmStudioOnboarding(page);
  const composer = page.locator("textarea");
  await composer.fill("Create a chat before compaction queue testing.");
  await composer.press("Enter");
  await expect(page.getByRole("button", { name: "Copy message" })).toHaveCount(2);
  await expect(page.getByRole("button", { name: "Fork from here" })).toHaveCount(1);

  // Hold compaction open so the queue can be driven while it runs.
  await app.evaluate(({ ipcMain }) => {
    const state = { finish: (_result: unknown) => {}, starts: 0, active: false };
    Object.assign(globalThis, { compactionQueueTest: state });
    ipcMain.removeHandler("chats:compact");
    ipcMain.handle("chats:compact", () => {
      state.starts += 1;
      if (state.active) return { compacted: false, reason: "busy" };
      state.active = true;
      return new Promise((resolve) => {
        state.finish = (result) => {
          state.active = false;
          resolve(result);
        };
      });
    });
  });
  const finishCompaction = (result: unknown) =>
    app.evaluate((_electron, value) => {
      (
        globalThis as unknown as { compactionQueueTest: { finish: (result: unknown) => void } }
      ).compactionQueueTest.finish(value);
    }, result);
  const compactionStarts = () =>
    app.evaluate(
      () =>
        (globalThis as unknown as { compactionQueueTest: { starts: number } }).compactionQueueTest
          .starts,
    );
  const startCompaction = async () => {
    await composer.fill("/compact");
    await expect(page.getByRole("listbox", { name: "Slash commands" })).toBeVisible();
    await composer.press("Enter");
    await expect(page.getByRole("status").filter({ hasText: "Compacting chat…" })).toBeVisible();
    await expect(composer).toHaveValue("");
  };
  const sentTexts = () =>
    lmStudio.requests
      .map((request) => lastUserText(request))
      .filter((text) => text?.startsWith("During compaction"));
  const queue = page.getByRole("region", { name: "Queued messages", exact: true });

  // A failed compaction keeps the queued message and pauses delivery.
  await startCompaction();
  await expect.poll(compactionStarts).toBe(1);
  // Draft editing includes removing attachments while the local compaction
  // command is still pending, before a remount clears its local busy state.
  const image = (await readFile(path.join(REPOSITORY_ROOT, "resources/app-icon.png"))).toString(
    "base64",
  );
  await composer.evaluate((element, base64) => {
    const bytes = Uint8Array.from(atob(base64), (character) => character.charCodeAt(0));
    const data = new DataTransfer();
    data.items.add(new File([bytes], "clipboard.png", { type: "image/png" }));
    element.dispatchEvent(
      new ClipboardEvent("paste", { bubbles: true, cancelable: true, clipboardData: data }),
    );
  }, image);
  const removeAttachment = page.getByRole("button", {
    name: "Remove Pasted image.png",
    exact: true,
  });
  await expect(removeAttachment).toBeEnabled();
  await removeAttachment.click();
  await expect(removeAttachment).toBeHidden();
  await page.getByRole("button", { name: "New Agent", exact: true }).click();
  await page
    .locator("[data-sidebar]")
    .getByRole("button", { name: /^Deterministic E2E response/u })
    .click();
  await expect(page.getByRole("status").filter({ hasText: "Compacting chat…" })).toBeVisible();
  await expect(page.getByRole("button", { name: "Cancel", exact: true })).toBeVisible();
  await expect(composer).toBeEditable();
  await composer.fill("During compaction retry");
  await expect(page.getByRole("button", { name: "Queue message", exact: true })).toBeEnabled();
  await composer.press("Enter");
  await expect(composer).toHaveValue("");
  await expect(queue.getByRole("status")).toHaveText("1 queued · Sends after compaction");
  // The new Composer has no local busy ref; its queue-owned hold must still
  // block another `/compact`, which could otherwise return `busy` and release
  // the first operation's hold.
  await composer.fill("/compact");
  await expect(page.getByRole("listbox", { name: "Slash commands" })).toBeVisible();
  await composer.press("Enter");
  await expect(composer).toHaveValue("");
  await expect.poll(compactionStarts).toBe(1);
  await expect(queue.getByRole("status")).toHaveText("1 queued · Sends after compaction");
  expect(sentTexts()).toEqual([]);
  await finishCompaction({ compacted: false, reason: "compaction_failed" });
  await expect(queue.getByRole("status")).toHaveText("1 queued · Paused");
  await expect(queue.getByRole("listitem")).toContainText("During compaction retry");
  expect(sentTexts()).toEqual([]);
  await queue.getByRole("button", { name: "Resume queue", exact: true }).click();
  await expect.poll(sentTexts).toEqual(["During compaction retry"]);
  await expect(queue).toBeHidden();
  await expect(page.getByRole("button", { name: "Copy message" })).toHaveCount(4);
  await expect(page.getByRole("button", { name: "Fork from here" })).toHaveCount(2);

  // A completed compaction releases every queued message in order.
  await startCompaction();
  await expect.poll(compactionStarts).toBe(2);
  await composer.fill("During compaction first");
  await composer.press("Enter");
  await composer.fill("During compaction second");
  await page.getByRole("button", { name: "Queue message", exact: true }).click();
  await expect(queue.getByRole("listitem")).toHaveCount(2);
  expect(sentTexts()).toEqual(["During compaction retry"]);
  await finishCompaction({ compacted: true, engine: "llm" });
  await expect
    .poll(sentTexts)
    .toEqual(["During compaction retry", "During compaction first", "During compaction second"]);
  await expect(queue).toBeHidden();
});

test("dragging files over the composer shows a drop target that clears when the drag leaves", async ({
  aiden,
}) => {
  const { page } = aiden;
  await finishLmStudioOnboarding(page);
  const shell = page.locator(".composer-shell");
  const composer = page.locator("textarea");
  const dropHint = shell.getByText("Drop to attach", { exact: true });
  const files = await page.evaluateHandle(() => {
    const transfer = new DataTransfer();
    transfer.items.add(new File(["notes"], "notes.txt", { type: "text/plain" }));
    return transfer;
  });
  const text = await page.evaluateHandle(() => {
    const transfer = new DataTransfer();
    transfer.setData("text/plain", "just text");
    return transfer;
  });

  await composer.dispatchEvent("dragover", { dataTransfer: text });
  await expect(dropHint).toHaveCount(0);
  await composer.dispatchEvent("dragover", { dataTransfer: files });
  await expect(dropHint).toBeVisible();
  await shell.dispatchEvent("dragleave", { dataTransfer: files });
  await expect(dropHint).toHaveCount(0);
});

test("Escape in an empty composer stops the response, but not while a draft or menu owns it", async ({
  aiden,
}) => {
  const { page, lmStudio } = aiden;
  await finishLmStudioOnboarding(page);
  lmStudio.holdCompletions!();
  const composer = page.locator("textarea");
  const stop = page.getByRole("button", { name: "Stop generating" });
  await composer.fill("Response to stop from the keyboard");
  await composer.press("Enter");
  await expect(stop).toBeEnabled();
  // Escape from the empty message box, plus the Stop reply command's own key.
  await expect(stop).toHaveAttribute("aria-keyshortcuts", /^Escape (Meta|Control)\+\.$/u);

  // A draft keeps Escape harmless.
  await composer.fill("Half-written follow-up");
  await composer.press("Escape");
  await expect(composer).toHaveValue("Half-written follow-up");
  await expect(stop).toBeEnabled();

  // An open menu consumes Escape to close itself.
  await composer.fill("");
  await page.getByRole("button", { name: "Choose message action" }).click();
  await expect(page.getByRole("menu")).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(page.getByRole("menu")).toBeHidden();
  await expect(stop).toBeEnabled();

  await composer.focus();
  await composer.press("Escape");
  await expect(stop).toBeHidden();
  await expect(composerPrimaryButton(page)).toBeVisible();
});

test("a blocked send explains itself beside the composer and clears when the draft changes", async ({
  aiden,
}) => {
  const { page, lmStudio } = aiden;
  await finishLmStudioOnboarding(page);
  const composer = page.locator("textarea");
  const reason = "Message text exceeds the 1 MB limit.";
  await composer.fill("x".repeat(1024 * 1024 + 1));
  await composer.press("Enter");

  await expect(composer).toHaveAccessibleDescription(new RegExp(reason.replace(/\./gu, "\\.")));
  await expect(page.getByRole("status").filter({ hasText: reason })).toBeVisible();
  await expect(page.getByRole("region", { name: /Notifications/u }).getByText(reason)).toHaveCount(
    0,
  );
  expect(
    lmStudio.requests.filter((request) => (lastUserText(request)?.length ?? 0) > 1024 * 1024),
  ).toHaveLength(0);

  await composer.fill("A message that fits");
  await expect(page.getByText(reason)).toHaveCount(0);
});
