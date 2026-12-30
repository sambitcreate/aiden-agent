import { existsSync, readFileSync } from "node:fs";
import { rm, writeFile } from "node:fs/promises";
import { createServer } from "node:http";
import path from "node:path";
import type { AddressInfo } from "node:net";
import type { Page } from "@playwright/test";
import {
  E2E_WORKSPACE_ID,
  expect,
  finishLmStudioOnboarding,
  test,
  waitForToastsToClear,
} from "./fixtures";

import { observeNextBrowserMenu } from "./browser-native-menu";
import { probeDividerEdge } from "./panel-divider-edge";

test.use({ workspaceSeed: true });

test("switching chats restores each Environment browser and shows the launcher for an empty chat", async ({
  aiden,
}) => {
  const { app, lmStudio, page } = aiden;
  const server = createServer((request, response) => {
    const title =
      request.url === "/background"
        ? "First chat background page"
        : request.url === "/first"
          ? "First chat page"
          : "Second chat page";
    response.writeHead(200, { "content-type": "text/html" });
    response.end(`<title>${title}</title><h1>${title}</h1>`);
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const baseUrl = `http://127.0.0.1:${(server.address() as AddressInfo).port}`;
  const firstUrl = `${baseUrl}/first`;
  const secondUrl = `${baseUrl}/second`;
  try {
    await finishLmStudioOnboarding(page);
    await app.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows()[0].setSize(1600, 900));
    const composer = page.locator("textarea");
    const sidebar = page.locator("[data-sidebar]");
    const titleMenu = page.locator("[data-chat-title-menu]");
    const chatButton = (title: string) =>
      sidebar.getByRole("button", { name: new RegExp(`^${title}(?:,|$)`, "u") });
    const createChat = async (title: string) => {
      const prompt = `Create ${title} for the Environment test`;
      const reply = `Ready in ${title}.`;
      lmStudio.enqueueToolScenario!({ prompt, calls: [], finalText: reply });
      await composer.fill(prompt);
      await composer.press("Enter");
      await expect(page.getByText(reply, { exact: true })).toBeVisible();
      await titleMenu.click();
      await page.getByRole("menuitem", { name: "Rename…" }).click();
      const dialog = page.getByRole("dialog", { name: "Rename chat" });
      await dialog.getByRole("textbox", { name: "Chat name" }).fill(title);
      await dialog.getByRole("button", { name: "Save" }).click();
      await expect(dialog).toBeHidden();
      await expect(chatButton(title)).toBeVisible();
    };
    await createChat("First Environment chat");
    await page.getByRole("button", { name: "New Agent", exact: true }).click();
    await createChat("Second Environment chat");
    await waitForToastsToClear(page);

    const switchTo = async (title: string) => {
      await chatButton(title).click();
      await expect(titleMenu).toContainText(title);
    };
    const panel = page.getByRole("complementary", { name: "Environment work surface" });
    const launcher = panel.getByRole("tabpanel", { name: "New tab" });
    const address = launcher.getByRole("textbox", { name: "Open a URL" });
    const visibleFixturePages = () =>
      app.evaluate(
        ({ BrowserWindow }, origin) =>
          BrowserWindow.getAllWindows().flatMap((window) =>
            window.contentView.children.flatMap((child) => {
              if (!("webContents" in child) || !child.getVisible()) return [];
              const url = (child as Electron.WebContentsView).webContents.getURL();
              return url.startsWith(origin) ? [url] : [];
            }),
          ),
        baseUrl,
      );
    const openPage = async (url: string) => {
      await address.fill(url);
      await address.press("Enter");
    };
    const expectPage = async (title: string, url: string, otherTitle: string) => {
      await expect(panel.getByRole("tab", { name: title, exact: true })).toHaveAttribute(
        "aria-selected",
        "true",
      );
      await expect(panel.getByRole("tab", { name: otherTitle, exact: true })).toHaveCount(0);
      await expect.poll(visibleFixturePages).toEqual([url]);
    };

    await switchTo("First Environment chat");
    await page.locator("[data-environment-toggle]").click();
    await openPage(firstUrl);
    await expectPage("First chat page", firstUrl, "Second chat page");

    await switchTo("Second Environment chat");
    await expect(launcher).toBeVisible();
    await expect(panel.getByRole("tab")).toHaveCount(1);
    await expect.poll(visibleFixturePages).toEqual([]);
    await openPage(secondUrl);
    await expectPage("Second chat page", secondUrl, "First chat page");

    await switchTo("First Environment chat");
    await expectPage("First chat page", firstUrl, "Second chat page");
    await switchTo("Second Environment chat");
    await expectPage("Second chat page", secondUrl, "First chat page");

    const chats = JSON.parse(
      readFileSync(path.join(aiden.userDataDir, "chats", "index.json"), "utf8"),
    ) as Array<{
      id: string;
      title: string;
      workspaceId: string;
    }>;
    const firstChat = chats.find((chat) => chat.title === "First Environment chat");
    expect(firstChat?.workspaceId).toBe(E2E_WORKSPACE_ID);
    expect(chats.find((chat) => chat.title === "Second Environment chat")?.workspaceId).toBe(
      E2E_WORKSPACE_ID,
    );
    const backgroundUrl = `${baseUrl}/background`;
    await page.evaluate(
      async ({ workspaceId, chatId, url }) => {
        const ipc = (
          window as unknown as {
            aidenAPI: { ipc: { invoke(channel: string, ...args: unknown[]): Promise<unknown> } };
          }
        ).aidenAPI.ipc;
        await ipc.invoke(
          "browser:command",
          workspaceId,
          { action: "create", url, show: true },
          chatId,
        );
      },
      { workspaceId: E2E_WORKSPACE_ID, chatId: firstChat!.id, url: backgroundUrl },
    );
    await expectPage("Second chat page", secondUrl, "First chat background page");
    await switchTo("First Environment chat");
    await expectPage("First chat background page", backgroundUrl, "Second chat page");
    await expect(panel.getByRole("tab", { name: "First chat page", exact: true })).toBeVisible();
  } finally {
    server.closeAllConnections();
    await new Promise<void>((resolve) => server.close(() => resolve()));
  }
});

test("workspace launcher opens tools on demand and returns after closing the last tab", async ({
  aiden,
}) => {
  const { page } = aiden;
  await finishLmStudioOnboarding(page);
  const panel = page.getByRole("complementary", {
    name: "Environment work surface",
  });
  await page.locator("[data-environment-toggle]").click();
  await expect(panel.getByRole("tabpanel", { name: "New tab" })).toBeVisible();
  await panel.getByRole("button", { name: "Files", exact: true }).click();
  await expect(panel.getByRole("tab", { name: "Files", exact: true })).toHaveAttribute(
    "aria-selected",
    "true",
  );
  await panel.getByRole("button", { name: "New workspace tab" }).click();
  await panel.getByRole("button", { name: "Context", exact: true }).click();
  await expect(panel.getByRole("tabpanel", { name: "Context" })).toContainText("Send a message");
  await panel.getByRole("button", { name: "New workspace tab" }).click();
  await panel.getByRole("button", { name: "Files", exact: true }).click();
  await expect(panel.getByRole("tab", { name: "Files", exact: true })).toHaveCount(1);
  await panel.getByRole("button", { name: "Close environment panel" }).click();
  await page.locator("[data-environment-toggle]").click();
  await expect(panel.getByRole("tabpanel", { name: "New tab" })).toBeVisible();
  for (const width of [900, 1600]) {
    await aiden.app.evaluate(
      ({ BrowserWindow }, width) => BrowserWindow.getAllWindows()[0].setSize(width, 900),
      width,
    );
    await expect(panel).toBeVisible();
    expect(await panel.evaluate((element) => element.scrollWidth <= element.clientWidth)).toBe(
      true,
    );
  }
  await expect(page.locator("[data-environment-surface-mode]")).toHaveAttribute(
    "data-environment-surface-mode",
    "tools-pinned",
  );
  await expect
    .poll(async () => {
      const composer = await page.locator("textarea").boundingBox();
      const tools = await panel.boundingBox();
      return Boolean(composer && tools && composer.x + composer.width <= tools.x);
    })
    .toBe(true);
  await page.screenshot({ path: "/tmp/aiden-workspace-launcher.png", animations: "disabled" });
  await panel.getByRole("button", { name: "Close Files tab" }).click();
  await panel.getByRole("button", { name: "Close Context tab" }).click();
  await expect(panel.getByRole("tab")).toHaveCount(1);
  await expect(panel.getByRole("tabpanel", { name: "New tab" })).toBeVisible();
});

test("the Files panel shows the agent's edits and new files while it is open", async ({
  aiden,
}) => {
  const { page, lmStudio, workspaceDir } = aiden;
  await writeFile(path.join(workspaceDir, "notes.md"), "first draft\n");
  await finishLmStudioOnboarding(page);
  await aiden.app.evaluate(({ BrowserWindow }) =>
    BrowserWindow.getAllWindows()[0].setSize(1600, 900),
  );
  const panel = page.getByRole("complementary", { name: "Environment work surface" });
  await page.locator("[data-environment-toggle]").click();
  await panel.getByRole("button", { name: "Files", exact: true }).click();
  const tree = panel.getByRole("region", { name: "Workspace files" });
  await tree
    .getByRole("button", { name: /notes\.md/u })
    .first()
    .click();
  const editor = panel.getByRole("textbox", { name: "Edit notes.md" });
  await expect(editor).toHaveValue("first draft\n");
  const prompt = "Files panel test: update my notes and add a list.";
  const scenario = lmStudio.enqueueToolScenario!({
    prompt,
    calls: [
      {
        name: "edit_file",
        arguments: { path: "notes.md", old_string: "first draft", new_string: "second draft" },
      },
      { name: "write_file", arguments: { path: "added.md", content: "- one\n" } },
    ],
    finalText: "Updated notes.md and added added.md.",
  });
  await page.locator("textarea").first().fill(prompt);
  await page.getByRole("button", { name: "Send message" }).click();
  await expect.poll(() => scenario.completed).toBe(true);
  expect(scenario.error).toBeUndefined();
  // No refresh, reopen or tab switch: the open editor and the tree follow the agent.
  await expect(editor).toHaveValue("second draft\n");
  await expect(tree.getByRole("button", { name: /added\.md/u }).first()).toBeVisible();
});

test("a file the Files panel couldn't open opens once the agent writes it", async ({ aiden }) => {
  const { page, lmStudio, workspaceDir } = aiden;
  await writeFile(path.join(workspaceDir, "notes.md"), "first draft\n");
  await writeFile(path.join(workspaceDir, "plan.md"), "the plan\n");
  await finishLmStudioOnboarding(page);
  await aiden.app.evaluate(({ BrowserWindow }) =>
    BrowserWindow.getAllWindows()[0].setSize(1600, 900),
  );
  const panel = page.getByRole("complementary", { name: "Environment work surface" });
  await page.locator("[data-environment-toggle]").click();
  await panel.getByRole("button", { name: "Files", exact: true }).click();
  const tree = panel.getByRole("region", { name: "Workspace files" });
  await tree
    .getByRole("button", { name: /plan\.md/u })
    .first()
    .click();
  await expect(panel.getByRole("textbox", { name: "Edit plan.md" })).toHaveValue("the plan\n");
  // The tree still lists notes.md, but it is gone from disk when it is opened.
  await rm(path.join(workspaceDir, "notes.md"));
  await tree
    .getByRole("button", { name: /notes\.md/u })
    .first()
    .click();
  await expect(panel.getByRole("button", { name: "Try again" })).toBeVisible();
  const prompt = "Files panel test: write my notes again.";
  const scenario = lmStudio.enqueueToolScenario!({
    prompt,
    calls: [{ name: "write_file", arguments: { path: "notes.md", content: "rewritten\n" } }],
    finalText: "Wrote notes.md.",
  });
  await page.locator("textarea").first().fill(prompt);
  await page.getByRole("button", { name: "Send message" }).click();
  await expect.poll(() => scenario.completed).toBe(true);
  expect(scenario.error).toBeUndefined();
  await expect(panel.getByRole("textbox", { name: "Edit notes.md" })).toHaveValue("rewritten\n");
});

test("Never ask writes and edits files on first use without saving a grant", async ({ aiden }) => {
  const { page, lmStudio, workspaceDir } = aiden;
  await finishLmStudioOnboarding(page);
  await page.evaluate(async (workspaceId) => {
    const { ipc } = (
      window as unknown as {
        aidenAPI: { ipc: { invoke(channel: string, ...args: unknown[]): Promise<unknown> } };
      }
    ).aidenAPI;
    await ipc.invoke("workspaces:update", workspaceId, {
      approvalMode: "never",
      clearMacGrants: true,
    });
    await ipc.invoke("chat:approvalRules:add", {
      target: { kind: "tool", tool: "write_file" },
      decision: "ask",
    });
  }, E2E_WORKSPACE_ID);
  const mode = page.getByRole("button", { name: /^Approvals: Never ask/u });
  const card = page.getByRole("region", { name: "Change files on your Mac?" });
  await expect(mode).toBeVisible();
  const send = async (prompt: string) => {
    await page.locator("textarea").first().fill(prompt);
    await page.getByRole("button", { name: "Send message" }).click();
  };
  const created = lmStudio.enqueueToolScenario!({
    prompt: "Create hello.txt with a greeting.",
    calls: [{ name: "write_file", arguments: { path: "hello.txt", content: "Hello\n" } }],
    finalText: "The file is ready.",
  });
  await send("Create hello.txt with a greeting.");
  await expect(page.getByText("The file is ready.").first()).toBeVisible();
  expect(created.error).toBeUndefined();
  expect(readFileSync(path.join(workspaceDir, "hello.txt"), "utf8")).toBe("Hello\n");
  await expect(card).toHaveCount(0);

  const edited = lmStudio.enqueueToolScenario!({
    prompt: "Change the greeting in hello.txt.",
    calls: [
      {
        name: "edit_file",
        arguments: { path: "hello.txt", old_string: "Hello", new_string: "Hi" },
      },
    ],
    finalText: "The greeting is updated.",
  });
  await send("Change the greeting in hello.txt.");
  await expect(page.getByText("The greeting is updated.").first()).toBeVisible();
  expect(edited.error).toBeUndefined();
  expect(readFileSync(path.join(workspaceDir, "hello.txt"), "utf8")).toBe("Hi\n");
  await expect(card).toHaveCount(0);

  await mode.click();
  await page.getByRole("radio", { name: "Approvals: Ask", exact: true }).click();
  await expect(page.getByRole("button", { name: /^Approvals: Ask\./u })).toBeVisible();
  const declined = lmStudio.enqueueToolScenario!({
    prompt: "Change the greeting again.",
    calls: [
      {
        name: "edit_file",
        arguments: { path: "hello.txt", old_string: "Hi", new_string: "Hello again" },
      },
    ],
    finalText: "Handled the decision.",
  });
  await send("Change the greeting again.");
  await expect(card.getByRole("button", { name: /Allow once/u })).toBeVisible();
  await card.getByRole("button", { name: /Deny/u }).click();
  await expect.poll(() => declined.completed).toBe(true);
  expect(declined.error).toBeUndefined();
  expect(readFileSync(path.join(workspaceDir, "hello.txt"), "utf8")).toBe("Hi\n");
});

test("Environment keeps its tabs, width and open state across a relaunch and answers its toggle command", async ({
  aiden,
}) => {
  let page = aiden.page;
  await finishLmStudioOnboarding(page);
  const composer = page.locator("textarea");
  await composer.fill("Remember the Environment tools in this saved chat.");
  await composer.press("Enter");
  await expect(page.locator("[data-chat-title-menu]")).toBeVisible();
  await expect(page.getByRole("button", { name: "Stop generating" })).toBeHidden();
  const setWindowWidth = (width: number) =>
    aiden.app.evaluate(
      ({ BrowserWindow }, width) => BrowserWindow.getAllWindows()[0].setSize(width, 900),
      width,
    );
  const sendToggle = () =>
    aiden.app.evaluate(({ BrowserWindow }) => {
      for (const window of BrowserWindow.getAllWindows()) {
        window.webContents.send("app:command", { commandId: "environment.toggle" });
      }
    });
  await setWindowWidth(1600);
  let panel = page.getByRole("complementary", { name: "Environment work surface" });
  const tabNames = () => panel.getByRole("tab").allTextContents();
  await page.locator("[data-environment-toggle]").click();
  await expect(panel).toBeVisible();
  await expect.poll(async () => (await panel.boundingBox())?.width ?? 0).toBeGreaterThan(0);
  await panel.getByRole("button", { name: "Files", exact: true }).click();
  await panel.getByRole("button", { name: "New workspace tab" }).click();
  await panel.getByRole("button", { name: "Context", exact: true }).click();
  let separator = panel.getByRole("separator", { name: "Resize environment panel" });
  await expect(separator).toHaveAttribute("aria-valuenow", "560");
  await expect.poll(tabNames).toEqual(["Files", "Context"]);
  await separator.focus();
  await page.keyboard.press("ArrowRight");
  await expect(separator).toHaveAttribute("aria-valuenow", "544");

  page = await aiden.relaunch();
  await setWindowWidth(1600);
  panel = page.getByRole("complementary", { name: "Environment work surface" });
  separator = panel.getByRole("separator", { name: "Resize environment panel" });
  await expect(page.locator("#environment-panel")).toHaveAttribute("data-state", "open");
  await expect(panel.getByRole("tab", { name: "Files", exact: true })).toHaveCount(1);
  await expect(panel.getByRole("tab", { name: "Context", exact: true })).toHaveCount(1);
  await expect(panel.getByRole("tabpanel", { name: "Context" })).toBeVisible();
  await expect(separator).toHaveAttribute("aria-valuenow", "544");
  await expect.poll(tabNames).toEqual(["Files", "Context"]);

  // Select a real tab so reopening on the launcher is a real oracle.
  await panel.getByRole("tab", { name: "Files", exact: true }).click();
  await expect(panel.getByRole("tab", { name: "Files", exact: true })).toHaveAttribute(
    "aria-selected",
    "true",
  );
  await sendToggle();
  await expect(page.locator("#environment-panel")).toHaveAttribute("data-state", "closed");
  await sendToggle();
  await expect(page.locator("#environment-panel")).toHaveAttribute("data-state", "open");
  await expect(panel.getByRole("tabpanel", { name: "New tab" })).toBeVisible();
  await expect(panel.getByRole("tab", { name: "Files", exact: true })).toHaveCount(1);
  await expect(panel.getByRole("tab", { name: "Context", exact: true })).toHaveCount(1);
});

test.describe("Subagents capability", () => {
  test.use({ appEnvironment: { AIDEN_SUBAGENTS_ENABLED: "0" } });

  test("the Environment panel mounts no Subagents panel when the capability is off", async ({
    aiden,
  }) => {
    await finishLmStudioOnboarding(aiden.page);
    await aiden.page.locator("[data-environment-toggle]").click();
    const panel = aiden.page.getByRole("complementary", { name: "Environment work surface" });
    await expect(panel.getByRole("tabpanel", { name: "New tab" })).toBeVisible();
    await expect(aiden.page.locator("#environment-subagents-panel")).toHaveCount(0);
  });
});

test("the Environment panel mounts the Subagents panel when the capability is on", async ({
  aiden,
}) => {
  await finishLmStudioOnboarding(aiden.page);
  await aiden.page.locator("[data-environment-toggle]").click();
  const panel = aiden.page.getByRole("complementary", { name: "Environment work surface" });
  await expect(panel.getByRole("tabpanel", { name: "New tab" })).toBeVisible();
  await expect(aiden.page.locator("#environment-subagents-panel")).toHaveCount(1);
});

test("Quick View docks beside the chat on a narrower window and floats over it when there is no room", async ({
  aiden,
}) => {
  const { page, app } = aiden;
  await finishLmStudioOnboarding(page);
  const card = page.locator("#quick-view-card");
  const composer = page.locator("textarea").first();
  const resize = (width: number) =>
    app.evaluate(
      ({ BrowserWindow }, width) => BrowserWindow.getAllWindows()[0].setSize(width, 900),
      width,
    );
  // Room between the composer's content and the card's left edge; negative means covered.
  const clearance = async () => {
    const field = await composer.boundingBox();
    const quickView = await card.boundingBox();
    return field && quickView ? Math.round(quickView.x - (field.x + field.width)) : Number.NaN;
  };

  await resize(1400);
  const centered = await composer.boundingBox();
  await page.locator("[data-quick-view-toggle]").click();
  await expect(card).toHaveAttribute("data-state", "open");
  // The chat moves left just enough for the card to sit beside it.
  await expect.poll(clearance).toBeGreaterThanOrEqual(0);
  const docked = await composer.boundingBox();
  expect(docked!.x).toBeLessThan(centered!.x);

  // Too narrow to dock without crushing the chat: the card floats over it as before.
  await resize(1000);
  await expect.poll(clearance).toBeLessThan(0);

  // Closing Quick View centers the chat again.
  await resize(1400);
  await page.locator("[data-quick-view-toggle]").click();
  await expect
    .poll(async () => Math.round((await composer.boundingBox())!.x))
    .toBe(Math.round(centered!.x));
});

test("terminal docking retains the same live surface, screen state and shell", async ({
  aiden,
}) => {
  const { page } = aiden;
  await finishLmStudioOnboarding(page);
  await page.getByRole("button", { name: "Show terminal", exact: true }).click();
  const drawer = page.locator(".terminal-drawer");
  const output = drawer.getByRole("log", { name: "Terminal output" });
  await expect(output).toHaveText(/\S/u);
  await expect(drawer.locator(".ghostty-input")).toBeFocused();
  await page.keyboard.type("export AIDEN_DOCK_CHECK=314159; echo ready-$AIDEN_DOCK_CHECK");
  await page.keyboard.press("Enter");
  await expect(output).toContainText("ready-314159");
  const canvas = await drawer.locator("canvas").elementHandle();
  await drawer.getByRole("button", { name: "Move terminal to side panel" }).click();
  await expect(drawer).toHaveAttribute("data-placement", "side");
  const panel = page.getByRole("complementary", {
    name: "Environment work surface",
  });
  await expect(panel.locator(".terminal-drawer")).toBeVisible();
  expect(
    await drawer.locator("canvas").evaluate((node, original) => node === original, canvas),
  ).toBe(true);
  await panel.getByRole("button", { name: "New workspace tab" }).click();
  await expect(drawer).toBeHidden();
  await panel.getByRole("button", { name: /^Terminal/ }).click();
  await expect(drawer).toBeVisible();
  await drawer.getByRole("button", { name: "Move terminal to bottom" }).click();
  await expect(drawer).toHaveAttribute("data-placement", "bottom");
  expect(
    await drawer.locator("canvas").evaluate((node, original) => node === original, canvas),
  ).toBe(true);
  await drawer.locator(".ghostty-input").focus();
  await page.keyboard.type("echo still-$AIDEN_DOCK_CHECK");
  await page.keyboard.press("Enter");
  await expect(output).toContainText("still-314159");
  await drawer.getByRole("button", { name: "Split terminal horizontally" }).click();
  await expect(drawer.locator("canvas")).toHaveCount(2);
  await drawer.getByRole("button", { name: "Move terminal to side panel" }).click();
  await expect(panel.locator(".terminal-drawer canvas")).toHaveCount(2);
  await panel.getByRole("button", { name: "Close Terminal tab" }).click();
  await expect(drawer).toBeHidden();
  await panel.getByRole("button", { name: "New workspace tab" }).click();
  await panel.getByRole("button", { name: /^Terminal/ }).click();
  await expect(drawer.locator("canvas")).toHaveCount(2);
});

test("terminal screen reaches every edge of its area in both placements", async ({ aiden }) => {
  const { page } = aiden;
  await finishLmStudioOnboarding(page);
  await page.getByRole("button", { name: "Show terminal", exact: true }).click();
  const drawer = page.locator(".terminal-drawer");
  await expect(drawer.getByRole("log", { name: "Terminal output" })).toHaveText(/\S/u);
  // A short canvas leaves an empty band below it, and a tall one hides its last
  // rows past the drawer edge: either way the shell's grid is not what's visible.
  const edgeGaps = () =>
    drawer.evaluate((surface) => {
      const area = surface.getBoundingClientRect();
      const header = surface.querySelector("header")!.getBoundingClientRect();
      const screen = surface.querySelector("canvas")!.getBoundingClientRect();
      return {
        top: Math.round(screen.top - header.bottom),
        right: Math.round(area.right - screen.right),
        bottom: Math.round(area.bottom - screen.bottom),
        left: Math.round(screen.left - area.left),
      };
    });
  const flush = { top: 0, right: 0, bottom: 0, left: 0 };
  await expect.poll(edgeGaps).toEqual(flush);
  // With no saved height, the first open uses the default, not the minimum.
  await expect
    .poll(() => drawer.evaluate((surface) => surface.getBoundingClientRect().height))
    .toBe(232);
  await drawer.getByRole("button", { name: "Move terminal to side panel" }).click();
  await expect(drawer).toHaveAttribute("data-placement", "side");
  await expect.poll(edgeGaps).toEqual(flush);
});

async function openTerminal(page: Page) {
  await finishLmStudioOnboarding(page);
  await page.getByRole("button", { name: "Show terminal", exact: true }).click();
  const drawer = page.locator(".terminal-drawer");
  const output = drawer.getByRole("log", { name: "Terminal output" });
  await expect(output).toHaveText(/\S/u);
  await expect(drawer.locator(".ghostty-input")).toBeFocused();
  const run = async (command: string) => {
    await page.keyboard.type(command);
    await page.keyboard.press("Enter");
  };
  return { drawer, output, run };
}

test("a program's synchronized redraw appears whole, and an unfinished one still appears", async ({
  aiden,
}) => {
  const { page } = aiden;
  const { output, run } = await openTerminal(page);
  // The transcript follows every painted frame, so it records any half-drawn one.
  await output.evaluate((log) => {
    const frames: string[] = [];
    (window as unknown as { terminalFrames: string[] }).terminalFrames = frames;
    new MutationObserver(() => frames.push(log.textContent ?? "")).observe(log, {
      childList: true,
      characterData: true,
      subtree: true,
    });
  });
  // Built at runtime so the typed command line cannot satisfy the checks below.
  await run(
    `M=frame; printf "\\033[?2026h$M-begun"; sleep 0.25; printf " $M-finished\\033[?2026l\\n"`,
  );
  await expect(output).toContainText("frame-begun frame-finished");
  const frames = await page.evaluate(
    () => (window as unknown as { terminalFrames: string[] }).terminalFrames,
  );
  expect(
    frames.filter((frame) => frame.includes("frame-begun") && !frame.includes("frame-finished")),
  ).toEqual([]);

  await run(`M=stuck; printf "\\033[?2026h$M-output\\n"`);
  await expect(output).toContainText("stuck-output");
});

test("back-to-back synchronized redraws still reach the screen", async ({ aiden }) => {
  const { page } = aiden;
  const { output, run } = await openTerminal(page);
  // Every chunk closes one group and opens the next, so no frame lands between groups.
  await run(
    `M=tick; printf "\\033[?2026h"; for i in $(seq 1 40); do sleep 0.05; printf "$M-$i\\n\\033[?2026l\\033[?2026h"; done`,
  );
  await expect(output).toContainText("tick-3", { timeout: 1_900 });
});

test("a hidden terminal keeps its output and shows it when revealed", async ({ aiden }) => {
  const { page } = aiden;
  const { drawer, output, run } = await openTerminal(page);
  await run(`M=caught; sleep 0.8; echo "$M-up"`);
  await drawer.getByRole("button", { name: "Hide terminal" }).click();
  await expect(drawer).toBeHidden();
  await page.waitForTimeout(1_200);
  await page.getByRole("button", { name: "Show terminal", exact: true }).click();
  await expect(output).toContainText("caught-up");
});

test("scrollback keys move through history without reaching the shell", async ({ aiden }) => {
  const { page } = aiden;
  const { output, run } = await openTerminal(page);
  // The echoed command line already holds "300", so wait for a line only the command's output prints before paging:
  // with no scrollback yet there is nothing to page through. The sleep keeps the prompt from printing afterwards.
  await run(`M=lines; seq 1 300; echo "$M-done"; sleep 60`);
  await expect(output).toContainText("lines-done");
  await page.keyboard.press("Shift+PageUp");
  await expect(output).not.toContainText(/\b300\b/u);
  await page.keyboard.press("Shift+PageDown");
  await expect(output).toContainText(/\b300\b/u);
  const jump = process.platform === "darwin" ? "Meta" : "Control";
  await page.keyboard.press(`${jump}+Shift+Home`);
  await expect(output).toContainText("seq 1 300");
  await page.keyboard.press(`${jump}+Shift+End`);
  await expect(output).toContainText(/\b300\b/u);
});

test("selected terminal output reaches the composer as an attachment", async ({ aiden }) => {
  const { page } = aiden;
  const { drawer, output, run } = await openTerminal(page);
  await run(`M=build; echo "$M-failed"`);
  await expect(output).toContainText("build-failed");
  const action = drawer.getByRole("button", { name: "Add to chat" });
  await expect(action).toHaveCount(0);

  // The prompt can still print after the echo, and new output retires the action.
  const attachment = page.getByText(/^Terminal 1 lines? \d+(-\d+)?\.txt$/u);
  await expect(async () => {
    await page.keyboard.press(process.platform === "darwin" ? "Meta+A" : "Control+Shift+A");
    await action.click({ timeout: 1_000 });
  }).toPass();
  await expect(attachment).toBeVisible();
  await expect(page.locator("textarea").first()).toBeFocused();
  await expect(action).toHaveCount(0);

  // The menu offers the same action, and only once there is a selection to add.
  const canvas = drawer.locator("canvas");
  await canvas.click({ button: "right" });
  const menu = page.getByRole("menu");
  await expect(menu.getByRole("menuitem", { name: "Add to chat" })).toBeDisabled();
  await menu.getByRole("menuitem", { name: "Select all" }).click();
  await canvas.click({ button: "right" });
  await page.getByRole("menu").getByRole("menuitem", { name: "Add to chat" }).click();
  await expect(attachment).toHaveCount(2);
  await expect(page.locator("textarea").first()).toBeFocused();
});

test("a terminal program that reports the mouse keeps right-click", async ({ aiden }) => {
  const { page } = aiden;
  const { drawer, output, run } = await openTerminal(page);
  await run(`M=mouse; printf "\\033[?1000h$M-on\\n"`);
  await expect(output).toContainText("mouse-on");
  await drawer.locator("canvas").click({ button: "right" });
  await page.waitForTimeout(200);
  await expect(page.getByRole("menu")).toHaveCount(0);
});

test("the selection action leaves when its text moves or goes away", async ({ aiden }) => {
  const { page } = aiden;
  const { drawer, output, run } = await openTerminal(page);
  const selectAll = process.platform === "darwin" ? "Meta+A" : "Control+Shift+A";
  const action = drawer.getByRole("button", { name: "Add to chat" });
  // New output retires the action, so the selection waits for the last line the command prints: the echoed command
  // line never contains "lines-done", and the sleep holds back the prompt that would otherwise follow it.
  await run(`M=lines; seq 1 300; echo "$M-done"; sleep 60`);
  await expect(output).toContainText("lines-done");

  await page.keyboard.press(selectAll);
  await expect(action).toBeVisible();
  await page.keyboard.press("Shift+PageUp");
  await expect(action).toHaveCount(0);

  await page.keyboard.press(selectAll);
  await expect(action).toBeVisible();
  await drawer.getByRole("button", { name: "Clear terminal view" }).click();
  await expect(action).toHaveCount(0);
});

test("closing a terminal asks first only while a program is running", async ({ aiden }) => {
  // Cua Spaces run on gVisor, whose TTYs never report a foreground process group.
  test.skip(
    existsSync("/proc/version") && readFileSync("/proc/version", "utf8").includes("gvisor"),
    "gVisor has no terminal foreground process group",
  );
  const { page } = aiden;
  const { drawer, run } = await openTerminal(page);
  const tab = drawer.getByRole("button", { name: /^Terminal 1/u });
  const closeTab = drawer.getByRole("button", { name: "Close Terminal 1" });
  await run("sleep 60");
  await expect(tab).toContainText("sleep");

  await closeTab.click();
  const dialog = page.getByRole("alertdialog", { name: "Close Terminal 1?" });
  await expect(dialog).toContainText("sleep is still running");
  await dialog.getByRole("button", { name: "Cancel" }).click();
  await expect(tab).toContainText("sleep");

  await drawer.locator("canvas").click();
  await page.keyboard.press("Control+C");
  await expect(tab).not.toContainText("sleep");
  await run("sleep 60");
  await expect(tab).toContainText("sleep");
  await closeTab.click();
  await page.getByRole("alertdialog").getByRole("button", { name: "Close terminal" }).click();
  await expect(tab).toHaveCount(0);

  await drawer.getByRole("button", { name: "New terminal" }).first().click();
  await expect(tab).toBeVisible();
  await expect(drawer.locator("canvas")).toHaveCount(1);
  // Closed at once, while its shell may still be running its startup files:
  // nobody has typed into it, so nothing of theirs is running and it closes
  // without a question. The restored scrollback says nothing about this shell,
  // so nothing here waits for output.
  await closeTab.click();
  // An open question hides the drawer from the accessibility tree, so the tab
  // would read as gone either way. Its close button leaving the DOM proves the
  // terminal closed, and only then does no dialog prove there was no question.
  await expect(drawer.locator('[aria-label="Close Terminal 1"]')).toHaveCount(0);
  await expect(page.getByRole("alertdialog")).toHaveCount(0);
});

test("context is available with the composer meter hidden and preference survives restart", async ({
  aiden,
}) => {
  let page = aiden.page;
  await finishLmStudioOnboarding(page);
  await page.locator("textarea").fill("Context inspector test");
  await page.locator("textarea").press("Enter");
  await expect(page.getByRole("button", { name: /^Context usage,/ })).toBeVisible();
  await page.getByRole("button", { name: "Settings", exact: true }).click();
  await page
    .getByRole("navigation", { name: "Settings" })
    .getByRole("button", { name: "Preferences", exact: true })
    .click();
  await page.getByRole("button", { name: /^Chat details\b/u }).click();
  const preference = page.getByRole("switch", {
    name: "Show context usage in composer",
  });
  await expect(preference).toBeChecked();
  await preference.click();
  await expect(preference).not.toBeChecked();
  await page.getByRole("button", { name: "Back to app" }).click();
  await expect(page.getByRole("button", { name: /^Context usage,/ })).toHaveCount(0);
  await page.locator("[data-environment-toggle]").click();
  await page.getByRole("button", { name: "Context", exact: true }).click();
  const contextTab = page.getByRole("tabpanel", { name: "Context" });
  await expect(contextTab).toContainText("Recorded usage");
  const tileGrid = contextTab.getByRole("img", { name: /Free space/u });
  const categoryList = contextTab.getByRole("list", {
    name: "Context by category",
  });
  await expect(tileGrid).toBeVisible();
  await expect(categoryList).toBeVisible();
  const [gridBox, listBox] = await Promise.all([
    tileGrid.boundingBox(),
    categoryList.boundingBox(),
  ]);
  expect(gridBox).not.toBeNull();
  expect(listBox).not.toBeNull();
  expect(Math.abs(gridBox!.width - listBox!.width)).toBeLessThanOrEqual(2);
  page = await aiden.relaunch();
  await expect(page.getByRole("button", { name: /^Context usage,/ })).toHaveCount(0);
  await page.getByRole("button", { name: "Settings", exact: true }).click();
  await page
    .getByRole("navigation", { name: "Settings" })
    .getByRole("button", { name: "Preferences", exact: true })
    .click();
  await page.getByRole("button", { name: /^Chat details\b/u }).click();
  await expect(
    page.getByRole("switch", { name: "Show context usage in composer" }),
  ).not.toBeChecked();
});

test("browser pages share the tool tab strip and the launcher hides the native page", async ({
  aiden,
}) => {
  const server = createServer((_request, response) => {
    response.writeHead(200, { "content-type": "text/html" });
    response.end("<title>Panel fixture</title><h1>Local browser page</h1>");
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  try {
    const { page } = aiden;
    await finishLmStudioOnboarding(page);
    await page.locator("[data-environment-toggle]").click();
    const panel = page.getByRole("complementary", {
      name: "Environment work surface",
    });
    await aiden.app.evaluate(({ ipcMain }) => {
      const handlers = (
        ipcMain as unknown as {
          _invokeHandlers: Map<
            string,
            (event: Electron.IpcMainInvokeEvent, ...args: unknown[]) => unknown
          >;
        }
      )._invokeHandlers;
      const original = handlers.get("browser:command")!;
      let failNextCreate = true;
      ipcMain.removeHandler("browser:command");
      ipcMain.handle("browser:command", (event, ...args) => {
        if (failNextCreate && (args[1] as { action: string }).action === "create") {
          failNextCreate = false;
          throw new Error("Browser creation unavailable");
        }
        return original(event, ...args);
      });
    });
    await panel
      .getByRole("textbox", { name: "Open a URL" })
      .fill(`http://127.0.0.1:${(server.address() as AddressInfo).port}`);
    await panel.getByRole("textbox", { name: "Open a URL" }).press("Enter");
    await expect(panel.getByRole("alert")).toHaveText("Could not open this address. Try again.");
    await expect(panel.getByRole("textbox", { name: "Open a URL" })).toHaveValue(
      `http://127.0.0.1:${(server.address() as AddressInfo).port}`,
    );
    await panel.getByRole("textbox", { name: "Open a URL" }).press("Enter");
    await expect(panel.getByRole("tab", { name: "Panel fixture", exact: true })).toBeVisible();
    await expect(panel.getByRole("tablist", { name: "Browser tabs" })).toBeHidden();
    await panel.getByRole("button", { name: "New workspace tab" }).click();
    await expect(panel.getByRole("textbox", { name: "Open a URL" })).toBeVisible();
    await expect(panel.getByRole("textbox", { name: "Open a URL" })).toHaveValue("");
    await expect(panel.getByRole("alert")).toHaveCount(0);
    await expect(panel.locator("#environment-browser-panel")).toBeHidden();
    await expect
      .poll(() =>
        page.evaluate(async (workspaceId) => {
          const api = (
            window as unknown as {
              aidenAPI: {
                ipc: {
                  invoke: (
                    channel: string,
                    id: string,
                  ) => Promise<{ tabs: Array<{ visible?: boolean }> }>;
                };
              };
            }
          ).aidenAPI;
          return (await api.ipc.invoke("browser:get-state", workspaceId)).tabs.some(
            (tab) => tab.visible,
          );
        }, E2E_WORKSPACE_ID),
      )
      .toBe(false);
    await panel.getByRole("button", { name: "Context", exact: true }).click();
    await panel.getByRole("tab", { name: "Panel fixture", exact: true }).click();
    await expect(panel.locator("#environment-browser-panel")).toBeVisible();
    await panel.getByRole("button", { name: "Close Panel fixture tab" }).click();
    await expect(panel.getByRole("tab", { name: "Panel fixture", exact: true })).toHaveCount(0);
  } finally {
    server.closeAllConnections();
    await new Promise<void>((resolve) => server.close(() => resolve()));
  }
});

test("the Environment panel resizes from anywhere along its edge, beside a browser page too", async ({
  aiden,
}) => {
  const server = createServer((_request, response) => {
    response.writeHead(200, { "content-type": "text/html" });
    response.end("<title>Edge fixture</title><h1>Edge fixture page</h1>");
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  try {
    const { app, page } = aiden;
    await finishLmStudioOnboarding(page);
    const resize = (width: number) =>
      app.evaluate(
        ({ BrowserWindow }, width) => BrowserWindow.getAllWindows()[0].setSize(width, 900),
        width,
      );
    await resize(1600);
    await page.locator("[data-environment-toggle]").click();
    const aside = page.locator("#environment-panel");
    const panel = page.getByRole("complementary", { name: "Environment work surface" });
    const separator = panel.getByRole("separator", { name: "Resize environment panel" });
    await expect(aside).toHaveAttribute("data-state", "open");
    await expect(aside).toHaveAttribute("data-surface-mode", "tools-pinned");
    const address = panel.getByRole("textbox", { name: "Open a URL" });
    await address.fill(`http://127.0.0.1:${(server.address() as AddressInfo).port}`);
    await address.press("Enter");
    await expect(panel.getByRole("tab", { name: "Edge fixture", exact: true })).toBeVisible();
    await expect(panel.locator("#environment-browser-panel")).toBeVisible();

    const edge = () => probeDividerEdge(page, "#environment-panel");
    const pinned = await edge();
    // The target straddles the edge, so part of it is over the chat, clear of
    // the native browser page, which covers only the panel's content.
    expect(pinned.left).toBeLessThanOrEqual(pinned.panelLeft - 3);
    expect(pinned.pageLeft).not.toBeNull();
    expect(pinned.pageLeft!).toBeGreaterThanOrEqual(pinned.panelLeft);
    expect(pinned.misses).toEqual([]);
    expect(pinned.narrowestRow).toBeGreaterThanOrEqual(4);

    // A drag that starts over the chat, beside the tab strip and beside the page, resizes.
    await expect(separator).toHaveAttribute("aria-valuenow", "560");
    const outside = pinned.panelLeft - 2;
    const [top, middle] = pinned.rows;
    await page.mouse.move(outside, top);
    await page.mouse.down();
    await page.mouse.move(outside - 30, top, { steps: 4 });
    await page.mouse.move(outside - 40, top, { steps: 2 });
    await page.mouse.up();
    await expect(separator).toHaveAttribute("aria-valuenow", "600");
    const moved = (await edge()).panelLeft - 2;
    await page.mouse.move(moved, middle);
    await page.mouse.down();
    await page.mouse.move(moved + 30, middle, { steps: 4 });
    await page.mouse.move(moved + 40, middle, { steps: 2 });
    await page.mouse.up();
    await expect(separator).toHaveAttribute("aria-valuenow", "560");

    // Floating over a narrow window, the whole rounded edge still takes a press.
    await resize(1000);
    await expect(aside).toHaveAttribute("data-surface-mode", "tools-floating");
    await expect
      .poll(async () => {
        const floating = await edge();
        return floating.misses.length === 0 && floating.narrowestRow >= 4;
      })
      .toBe(true);
  } finally {
    server.closeAllConnections();
    await new Promise<void>((resolve) => server.close(() => resolve()));
  }
});

test("browser creation and background selection preserve address focus while strip navigation moves it", async ({
  aiden,
}) => {
  const { page } = aiden;
  await finishLmStudioOnboarding(page);
  // The onboarding toast sits over the floating panel's New browser tab button.
  await waitForToastsToClear(page);
  await page.locator("[data-environment-toggle]").click();
  const panel = page.getByRole("complementary", { name: "Environment work surface" });
  await panel.getByRole("button", { name: "Browser", exact: true }).click();
  const address = panel.getByRole("textbox", { name: "Search or enter URL" });
  const tabs = panel.getByRole("tablist", { name: "Environment views" }).getByRole("tab");
  await panel.getByRole("button", { name: "New browser tab" }).click();
  await expect(address).toBeFocused();
  await panel.getByRole("button", { name: "New browser tab" }).click();
  await expect(tabs).toHaveCount(2);
  await expect(address).toBeFocused();
  await tabs.first().click();
  await expect(tabs.first()).toBeFocused();
  await page.keyboard.press("ArrowRight");
  await expect(tabs.last()).toBeFocused();
  await page.keyboard.press("Home");
  await expect(tabs.first()).toBeFocused();
  await page.keyboard.press("End");
  await expect(tabs.last()).toBeFocused();
  const tabMenu = await observeNextBrowserMenu(aiden.app);
  const firstTitle = (await tabs.first().innerText()).trim();
  await panel.getByRole("button", { name: "Open tabs", exact: true }).click();
  await tabMenu.waitForOpen();
  await tabMenu.close(firstTitle);
  await expect(tabs.first()).toBeFocused();
  await address.focus();
  await page.evaluate(async (workspaceId) => {
    const ipc = (
      window as unknown as {
        aidenAPI: { ipc: { invoke<T>(channel: string, ...args: unknown[]): Promise<T> } };
      }
    ).aidenAPI.ipc;
    const state = await ipc.invoke<{ tabs: { id: string }[] }>("browser:get-state", workspaceId);
    await ipc.invoke("browser:command", workspaceId, { action: "select", tabId: state.tabs[1].id });
  }, E2E_WORKSPACE_ID);
  await expect(tabs.last()).toHaveAttribute("aria-selected", "true");
  await expect(address).toBeFocused();
});

test("the shared browser strip ignores a delayed command snapshot after a newer close event", async ({
  aiden,
}) => {
  const { page, app } = aiden;
  await finishLmStudioOnboarding(page);
  // The onboarding toast sits over the floating panel's New browser tab button.
  await waitForToastsToClear(page);
  await page.locator("[data-environment-toggle]").click();
  const panel = page.getByRole("complementary", { name: "Environment work surface" });
  await panel.getByRole("button", { name: "Browser", exact: true }).click();
  await panel.getByRole("button", { name: "New browser tab" }).click();
  await panel.getByRole("button", { name: "New browser tab" }).click();
  const tabs = panel.getByRole("tablist", { name: "Environment views" }).getByRole("tab");
  await expect(tabs).toHaveCount(2);
  const closingId = await page.evaluate(async (workspaceId) => {
    const ipc = (
      window as unknown as {
        aidenAPI: { ipc: { invoke<T>(channel: string, ...args: unknown[]): Promise<T> } };
      }
    ).aidenAPI.ipc;
    const state = await ipc.invoke<{ tabs: { id: string }[] }>("browser:get-state", workspaceId);
    return state.tabs[0].id;
  }, E2E_WORKSPACE_ID);
  await app.evaluate(({ ipcMain }) => {
    const control = globalThis as unknown as {
      heldBrowserSelect?: boolean;
      releaseBrowserSelect?: () => void;
    };
    const handlers = (
      ipcMain as unknown as {
        _invokeHandlers: Map<
          string,
          (event: Electron.IpcMainInvokeEvent, ...args: unknown[]) => unknown
        >;
      }
    )._invokeHandlers;
    const original = handlers.get("browser:command")!;
    let holdNextSelect = true;
    ipcMain.removeHandler("browser:command");
    ipcMain.handle("browser:command", async (event, ...args) => {
      const hold = holdNextSelect && (args[1] as { action: string }).action === "select";
      if (hold) holdNextSelect = false;
      const result = await original(event, ...args);
      if (hold)
        await new Promise<void>((resolve) => {
          control.releaseBrowserSelect = resolve;
          control.heldBrowserSelect = true;
        });
      return result;
    });
  });
  await tabs.first().click();
  await expect
    .poll(() =>
      app.evaluate(
        () => (globalThis as unknown as { heldBrowserSelect?: boolean }).heldBrowserSelect,
      ),
    )
    .toBe(true);
  await page.evaluate(
    async ({ workspaceId, tabId }) => {
      const ipc = (
        window as unknown as {
          aidenAPI: { ipc: { invoke(channel: string, ...args: unknown[]): Promise<unknown> } };
        }
      ).aidenAPI.ipc;
      await ipc.invoke("browser:command", workspaceId, { action: "close", tabId });
    },
    { workspaceId: E2E_WORKSPACE_ID, tabId: closingId },
  );
  await expect(tabs).toHaveCount(1);
  // Choose another tool before the stale select returns: it must not reveal Browser.
  await panel.getByRole("button", { name: "New workspace tab" }).click();
  await panel.getByRole("button", { name: "Context", exact: true }).click();
  await app.evaluate(() =>
    (globalThis as unknown as { releaseBrowserSelect?: () => void }).releaseBrowserSelect?.(),
  );
  await page.evaluate(async (workspaceId) => {
    const ipc = (
      window as unknown as {
        aidenAPI: { ipc: { invoke(channel: string, ...args: unknown[]): Promise<unknown> } };
      }
    ).aidenAPI.ipc;
    await ipc.invoke("browser:get-state", workspaceId);
    await new Promise<void>((resolve) =>
      requestAnimationFrame(() => requestAnimationFrame(() => resolve())),
    );
  }, E2E_WORKSPACE_ID);
  await expect(tabs).toHaveCount(2); // One surviving browser page plus Context.
  await expect(panel.getByRole("tab", { name: "Context", exact: true })).toHaveAttribute(
    "aria-selected",
    "true",
  );
  await expect(panel.locator("#environment-browser-panel")).toBeHidden();
});

for (const scenario of ["create", "select", "superseded select", "superseded create"] as const) {
  test(`browser ${scenario} distinguishes newer metadata from superseding navigation`, async ({
    aiden,
  }) => {
    const { page, app } = aiden;
    const creating = scenario.endsWith("create");
    const superseded = scenario.startsWith("superseded");
    await finishLmStudioOnboarding(page);
    await page.locator("[data-environment-toggle]").click();
    const panel = page.getByRole("complementary", { name: "Environment work surface" });
    if (!creating) {
      await panel.getByRole("button", { name: "Browser", exact: true }).click();
      await panel.getByRole("button", { name: "New browser tab" }).click();
      await expect(panel.getByRole("textbox", { name: "Search or enter URL" })).toBeFocused();
      await panel.getByRole("button", { name: "New workspace tab" }).click();
      await panel.getByRole("button", { name: "Context", exact: true }).click();
    }
    await app.evaluate(
      ({ ipcMain }, action) => {
        const control = globalThis as unknown as {
          heldMetadataTab?: string;
          releaseMetadataResponse?: () => void;
        };
        const handlers = (
          ipcMain as unknown as {
            _invokeHandlers: Map<
              string,
              (event: Electron.IpcMainInvokeEvent, ...args: unknown[]) => unknown
            >;
          }
        )._invokeHandlers;
        const original = handlers.get("browser:command")!;
        let holdNext = true;
        ipcMain.removeHandler("browser:command");
        ipcMain.handle("browser:command", async (event, ...args) => {
          const command = args[1] as { action: string; tabId?: string };
          const hold = holdNext && command.action === action;
          if (hold) holdNext = false;
          const result = (await original(event, ...args)) as { tabId?: string };
          if (hold)
            await new Promise<void>((resolve) => {
              control.heldMetadataTab = result.tabId ?? command.tabId;
              control.releaseMetadataResponse = resolve;
            });
          return result;
        });
      },
      creating ? "create" : "select",
    );
    if (creating) {
      await panel.getByRole("textbox", { name: "Open a URL" }).fill("about:blank");
      await panel.getByRole("textbox", { name: "Open a URL" }).press("Enter");
    } else {
      await panel
        .getByRole("tablist", { name: "Environment views" })
        .getByRole("tab")
        .first()
        .click();
    }
    await expect
      .poll(() =>
        app.evaluate(() =>
          Boolean((globalThis as unknown as { heldMetadataTab?: string }).heldMetadataTab),
        ),
      )
      .toBe(true);
    const tabId = await app.evaluate(
      () => (globalThis as unknown as { heldMetadataTab: string }).heldMetadataTab,
    );
    await page.evaluate(
      async ({ workspaceId, tabId }) => {
        const ipc = (
          window as unknown as {
            aidenAPI: { ipc: { invoke(channel: string, ...args: unknown[]): Promise<unknown> } };
          }
        ).aidenAPI.ipc;
        await ipc.invoke("browser:command", workspaceId, { action: "mute", tabId, muted: true });
      },
      { workspaceId: E2E_WORKSPACE_ID, tabId },
    );
    // Metadata does not reveal the presenter. Hidden creates intentionally leave
    // the active page unchanged until their navigation intent is revalidated.
    if (!creating)
      await expect(
        panel.locator('#environment-browser-panel .browser-chrome button[aria-label="Unmute tab"]'),
      ).toHaveCount(1);
    await expect(panel.locator("#environment-browser-panel")).toBeHidden();
    if (superseded) {
      await panel.getByRole("button", { name: "New workspace tab" }).click();
      await panel.getByRole("button", { name: "Files", exact: true }).click();
    }
    await app.evaluate(() =>
      (
        globalThis as unknown as { releaseMetadataResponse?: () => void }
      ).releaseMetadataResponse?.(),
    );
    await page.evaluate(async (workspaceId) => {
      const ipc = (
        window as unknown as {
          aidenAPI: { ipc: { invoke(channel: string, ...args: unknown[]): Promise<unknown> } };
        }
      ).aidenAPI.ipc;
      await ipc.invoke("browser:get-state", workspaceId);
      await new Promise<void>((resolve) =>
        requestAnimationFrame(() => requestAnimationFrame(() => resolve())),
      );
    }, E2E_WORKSPACE_ID);
    if (superseded) {
      await expect(panel.getByRole("tab", { name: "Files", exact: true })).toHaveAttribute(
        "aria-selected",
        "true",
      );
      await expect(panel.locator("#environment-browser-panel")).toBeHidden();
    } else {
      await expect(panel.locator("#environment-browser-panel")).toBeVisible();
      await expect(panel.getByRole("button", { name: "Unmute tab", exact: true })).toBeVisible();
    }
  });
}
