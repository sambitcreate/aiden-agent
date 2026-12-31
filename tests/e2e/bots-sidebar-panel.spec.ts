import { botFixture } from "../../renderer/main/bots/test-fixtures";
import { expect, finishLmStudioOnboarding, test } from "./fixtures";
import { probeDividerEdge } from "./panel-divider-edge";

// The e2e profile cannot open the real Bot store (no Keychain authority), so
// only the Bot IPC is substituted, as in bots-starter.spec.ts. The sidebar,
// routing, panel and workspace panel are the shipped renderer.
test("the Bots page lists only Bots, opens the latest one, and its panel shows a file it made without touching the workspace panel", async ({
  aiden,
}) => {
  const { page } = aiden;
  const planner = botFixture({ id: "bot-planner", name: "Planner", description: "Plans meals" });
  const inbox = botFixture({ id: "bot-inbox", name: "Inbox Helper", description: "Email" });
  await finishLmStudioOnboarding(page);
  await page.locator("[data-environment-toggle]").click();
  await expect(page.locator("#environment-panel")).toHaveAttribute("data-state", "open");
  const workspaceTabs = await page.evaluate(() =>
    localStorage.getItem("aiden-agent.environment.open-tabs-v1"),
  );

  await aiden.app.evaluate(
    ({ ipcMain }, bots) => {
      const byId = new Map(bots.map((bot) => [bot.id, bot]));
      const [plannerBot] = bots;
      for (const channel of [
        "bots:list",
        "bots:get",
        "bots:live:subscribe",
        "bots:live:summary",
        "bots:getCanonicalPhoto",
        "bots:pendingApprovals",
        "bots:files:list",
        "bots:files:read",
      ])
        ipcMain.removeHandler(channel);
      ipcMain.handle("bots:list", () => bots);
      ipcMain.handle("bots:get", (_event, botId: string) => byId.get(botId) ?? null);
      const asking = new Set<string>();
      // A test seam: the next summary read for this Bot reports a pending question.
      (globalThis as { __aidenE2eAsk?: (botId: string) => void }).__aidenE2eAsk = (botId) =>
        asking.add(botId);
      ipcMain.handle("bots:live:summary", (_event, botId: string) => ({
        botId,
        preview: botId === plannerBot!.id ? "Here’s your week." : "Inbox is clear.",
        updatedAt: botId === plannerBot!.id ? 2_000 : 1_000,
        state: { kind: "idle" },
        needsYou: asking.has(botId),
        lastReplyAt: null,
      }));
      ipcMain.handle("bots:live:subscribe", (_event, botId: string) => ({
        botId,
        epoch: "e1",
        seq: 0,
        partial: null,
        state: { kind: "idle" },
        question: null,
        activity: null,
        queued: [],
        entries:
          botId === plannerBot!.id
            ? [
                { id: "u1", type: "user", text: "Plan dinners", imageCount: 0 },
                { id: "f1", type: "file", path: "lists/groceries.md", operation: "written" },
                {
                  id: "a1",
                  type: "assistant",
                  text: "Here’s your week.",
                  toolCalls: [],
                  stopReason: "stop",
                },
              ]
            : [],
      }));
      ipcMain.handle("bots:getCanonicalPhoto", () => null);
      ipcMain.handle("bots:pendingApprovals", () => []);
      ipcMain.handle("bots:files:list", () => ({
        entries: [
          { path: "lists", name: "lists", parentPath: "", depth: 0, kind: "directory" },
          {
            path: "lists/groceries.md",
            name: "groceries.md",
            parentPath: "lists",
            depth: 1,
            kind: "file",
          },
        ],
        truncated: false,
        skippedDirectories: 0,
      }));
      ipcMain.handle("bots:files:read", (_event, _botId: string, path: string) => ({
        path,
        content: "eggs\nmilk",
        size: 9,
        modifiedAt: 1,
        version: "v1",
      }));
    },
    [planner, inbox],
  );

  // The size the visual check found the panel covering the composer at.
  await aiden.app.evaluate(({ BrowserWindow }) =>
    BrowserWindow.getAllWindows()[0]!.setSize(1280, 800),
  );
  await page.getByRole("button", { name: "Bots", exact: true }).click();
  const botsNav = page.getByRole("navigation", { name: "Bots" });
  await expect(botsNav.getByRole("button", { name: /^Planner/u })).toBeVisible();
  await expect(botsNav.getByRole("button", { name: /^Inbox Helper/u })).toBeVisible();
  await expect(page.getByRole("navigation", { name: "Primary" })).toHaveCount(0);
  await expect(page.getByPlaceholder("Message Planner")).toBeVisible();
  // Still open, but out of reach: the workspace panel keeps its state while a Bots page is showing,
  // and nobody can see, read or tab into it.
  await expect(page.locator("#environment-panel")).toHaveAttribute("data-state", "covered");
  await expect(page.locator("#environment-panel")).toHaveAttribute("inert", "");
  await expect(page.getByRole("complementary", { name: "Environment work surface" })).toHaveCount(
    0,
  );

  // A question from a Bot reaches its row through the app's own notification sync.
  await aiden.app.evaluate(({ BrowserWindow }, botId) => {
    (globalThis as { __aidenE2eAsk?: (botId: string) => void }).__aidenE2eAsk?.(botId);
    for (const window of BrowserWindow.getAllWindows())
      window.webContents.send("bots:attention", { botId });
  }, inbox.id);
  await expect(
    botsNav.getByRole("button", { name: /^Inbox Helper/u }).getByText("Needs you"),
  ).toBeVisible();

  await page.getByRole("button", { name: "Open groceries.md" }).click();
  const panel = page.getByRole("complementary", { name: "Bot panel" });
  await expect(panel.getByRole("tab", { name: "Library" })).toHaveAttribute(
    "aria-selected",
    "true",
  );
  await expect(panel.getByLabel("Contents of lists/groceries.md")).toHaveText("eggs\nmilk");
  // At this width the panel sits beside the chat: the composer moves over rather than being covered.
  await expect
    .poll(async () => {
      const composer = await page.getByPlaceholder("Message Planner").boundingBox();
      const surface = await page.locator("#bot-panel").boundingBox();
      return Boolean(composer && surface && composer.x + composer.width <= surface.x);
    })
    .toBe(true);
  // Its divider takes a press down its whole height, beside the header too.
  await expect
    .poll(async () => {
      const edge = await probeDividerEdge(page, "#bot-panel");
      return edge.misses.length === 0 && edge.narrowestRow >= 4;
    })
    .toBe(true);

  const sendToggle = () =>
    aiden.app.evaluate(({ BrowserWindow }) => {
      for (const window of BrowserWindow.getAllWindows()) {
        window.webContents.send("app:command", { commandId: "environment.toggle" });
      }
    });
  await sendToggle();
  await expect(page.locator("#bot-panel")).toHaveAttribute("data-state", "closed");
  await sendToggle();
  await expect(page.locator("#bot-panel")).toHaveAttribute("data-state", "open");
  expect(
    await page.evaluate(() => localStorage.getItem("aiden-agent.environment.open-tabs-v1")),
  ).toBe(workspaceTabs);

  await page.getByRole("button", { name: "Back to Aiden" }).click();
  await expect(page.getByRole("navigation", { name: "Primary" })).toBeVisible();
  await expect(page.locator("#environment-panel")).toHaveAttribute("data-state", "open");
  expect(
    await page.evaluate(() => localStorage.getItem("aiden-agent.environment.open-tabs-v1")),
  ).toBe(workspaceTabs);
});
