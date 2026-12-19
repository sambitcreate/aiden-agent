import type { ElectronApplication, Page } from "@playwright/test";
import {
  BOT_FULL_ACCESS_NOTICE_VERSION,
  type BotCapabilityCatalog,
} from "../../renderer/shared/bot-capabilities";
import { botFixture } from "../../renderer/main/bots/test-fixtures";
import {
  E2E_PROFILE_NAME,
  expect,
  finishLmStudioOnboarding,
  openCapabilityStudio,
  test,
} from "./fixtures";

test("onboarding applies live theme on Step 1, organizes 4 provider groups on Step 2, and validates custom setup", async ({
  aiden,
}) => {
  const { page } = aiden;
  const onboarding = page.locator('section[aria-label="Set up Aiden"]');
  const steps = onboarding.getByRole("list", { name: "Setup steps" });
  await expect(steps.getByRole("listitem").nth(0)).toHaveAttribute("aria-current", "step");

  // Step 1 live appearance mode & theme preset update the live window immediately.
  const modeGroup = onboarding.getByRole("radiogroup", { name: "Appearance mode" });
  await modeGroup.getByRole("radio", { name: "Dark" }).click();
  await expect(page.locator("html")).toHaveAttribute("data-appearance-mode", "dark");
  await expect(page.locator("html")).toHaveAttribute("data-appearance-scheme", "dark");

  const themeGroup = onboarding.getByRole("radiogroup", { name: "Themes" });
  await themeGroup.getByRole("radio", { name: "Midnight" }).click();
  await expect(page.locator("html")).toHaveAttribute("data-theme", "midnight");

  await onboarding.getByPlaceholder("Your name").fill(E2E_PROFILE_NAME);
  await onboarding.getByRole("button", { name: /^Continue/u }).click();

  await expect(onboarding.getByRole("heading", { name: "Connect your AI" })).toBeVisible();
  await expect(steps.getByRole("listitem").nth(1)).toHaveAttribute("aria-current", "step");

  // Step 2 fits within the default desktop viewport at rest without scrolling.
  const scrollBody = onboarding.locator("[data-onboarding-scroll]");
  await expect
    .poll(() =>
      scrollBody.evaluate((el) => ({
        scrollTop: el.scrollTop,
        overflow: el.scrollHeight - el.clientHeight,
      })),
    )
    .toEqual({ scrollTop: 0, overflow: 0 });
  await expect(onboarding.getByRole("heading", { name: "Connect your AI" })).toBeInViewport({
    ratio: 1,
  });
  for (const heading of ["Sign in", "API keys", "Local & private models"]) {
    await expect(onboarding.getByRole("heading", { name: heading, level: 3 })).toBeInViewport({
      ratio: 1,
    });
  }
  await expect(onboarding.getByRole("button", { name: /^LM Studio /u })).toBeInViewport({
    ratio: 1,
  });
  await expect(onboarding.getByRole("button", { name: /^Continue/u })).toBeInViewport({
    ratio: 1,
  });

  for (const name of [
    /^ChatGPT /u,
    /^Google Antigravity /u,
    /^Anthropic API key /u,
    /^OpenAI API key /u,
    /^Google Add your API key/u,
    /^LM Studio /u,
    /^Ollama /u,
  ]) {
    await expect(onboarding.getByRole("button", { name })).toBeVisible();
  }

  const moreToggle = onboarding.getByRole("button", {
    name: /^More providers & custom endpoints/u,
  });
  await expect(moreToggle).toHaveAttribute("aria-expanded", "false");
  await moreToggle.click();
  await expect(moreToggle).toHaveAttribute("aria-expanded", "true");

  const providerSearch = onboarding.getByRole("textbox", { name: "Search providers" });
  await providerSearch.fill("tailscale");
  await expect(onboarding.getByRole("button", { name: /^Tailscale custom model /u })).toBeVisible();
  await expect(onboarding.getByRole("button", { name: /^Other Custom Provider /u })).toHaveCount(0);
  await providerSearch.fill("");

  await onboarding.getByRole("button", { name: /^Other Custom Provider /u }).click();
  const custom = page.getByRole("dialog", { name: "Configure Custom Provider" });
  await expect(custom).toBeVisible();
  await custom.getByRole("button", { name: "Save", exact: true }).click();
  await expect(
    custom.getByText("Discover models and choose an available default before continuing."),
  ).toBeVisible();
  await custom.getByRole("button", { name: "Cancel", exact: true }).click();
  await expect(onboarding.getByRole("heading", { name: "Connect your AI" })).toBeVisible();
});

test("skipping provider setup configures starter approvals, persists Get started dismissal, and leaves a route to Providers", async ({
  aiden,
}) => {
  const { page } = aiden;
  const onboarding = page.locator('section[aria-label="Set up Aiden"]');
  await onboarding.getByPlaceholder("Your name").fill(E2E_PROFILE_NAME);
  await onboarding.getByRole("button", { name: /^Continue/u }).click();
  await expect(onboarding.getByRole("heading", { name: "Connect your AI" })).toBeVisible();

  const continueButton = onboarding.getByRole("button", { name: /^Continue/u });
  await expect(continueButton).toBeDisabled();
  await expect(continueButton).toHaveAccessibleDescription(
    "Choose a model connection to continue.",
  );
  await expect(onboarding.locator('button[aria-pressed="true"]')).toHaveCount(0);
  await expect(onboarding.getByText(/setup required/u)).toHaveCount(0);

  await onboarding.getByRole("button", { name: "Skip provider" }).click();
  await expect(onboarding.getByRole("heading", { name: "Project folder & safety" })).toBeVisible();
  await expect(onboarding.getByText(/Provider setup skipped/u)).toBeVisible();

  const approvalsGroup = onboarding.getByRole("radiogroup", {
    name: "Starter workspace approvals",
  });
  const autoMode = approvalsGroup.getByRole("radio", { name: /^Auto Recommended/u });
  const askMode = approvalsGroup.getByRole("radio", { name: /^Ask Asks before/u });
  const neverMode = approvalsGroup.getByRole("radio", { name: /^Never ask/u });
  const chatOnly = approvalsGroup.getByRole("radio", { name: /^Chat only/u });
  await expect(autoMode).toHaveAttribute("aria-checked", "true");
  await expect(askMode).toBeVisible();
  await neverMode.click();
  await expect(neverMode).toHaveAttribute("aria-checked", "true");
  await expect(
    onboarding.getByText(
      `In this starter workspace Aiden won’t ask first, even before a purchase or the first use of your ${
        process.platform === "darwin" ? "Mac" : "computer"
      }. Your other workspaces and your Bots follow Settings → Approvals & Automation → Approvals.`,
      { exact: true },
    ),
  ).toBeVisible();
  await chatOnly.click();
  await expect(chatOnly).toHaveAttribute("aria-checked", "true");

  await onboarding.getByRole("button", { name: /^Start using Aiden/u }).click();
  await expect(onboarding).toBeHidden();

  // A new install starts in No workspace, so the headline names no folder.
  await expect(page.getByText("What’s on your mind?")).toBeVisible();
  await expect(page.getByRole("button", { name: "Choose a workspace" })).toHaveText("No workspace");

  // Dismissing the Get started strip hides it immediately and survives reload.
  const getStarted = page.getByRole("region", { name: "Get started" });
  await expect(getStarted).toBeVisible();
  await getStarted.getByRole("button", { name: "Dismiss get started" }).click();
  await expect(getStarted).toHaveCount(0);
  await page.reload();
  await expect(page.getByRole("region", { name: "Get started" })).toHaveCount(0);

  const connect = page.getByRole("button", { name: "Connect a provider", exact: true });
  await expect(connect.first()).toBeVisible();
  await connect.first().click();
  await expect(page.getByRole("button", { name: /Connect (?:another )?AI/u })).toBeVisible();
});

test("computer control respects platform support and explains access before enabling", async ({
  aiden,
}) => {
  const { page } = aiden;
  await finishLmStudioOnboarding(page);
  await page.getByRole("button", { name: "Settings", exact: true }).click();
  const computerUse = page
    .getByRole("navigation", { name: "Settings" })
    .getByRole("button", { name: "Devices & Bots", exact: true });
  if (process.platform !== "darwin") {
    await expect(computerUse).toHaveCount(0);
    await expect(page.getByRole("switch", { name: "Enable Computer Use beta" })).toHaveCount(0);
    return;
  }
  await computerUse.click();
  const toggle = page.getByRole("switch", { name: "Enable Computer Use beta" });
  await expect(toggle).toHaveAttribute("data-state", "unchecked");
  await toggle.click();
  const review = page.getByRole("dialog", { name: "Let Aiden help with apps?" });
  await expect(review.getByText(/selected AI provider may receive screenshots/u)).toBeVisible();
  await review.getByRole("button", { name: "Cancel", exact: true }).click();
  await expect(toggle).toHaveAttribute("data-state", "unchecked");
});

// The e2e profile has no macOS Keychain authority, so the real Bot store cannot
// open. Only the Bot IPC is substituted (as in bots-starter.spec.ts); the New
// bot dialog, the side panel's Advanced tab, and their renderer state are the
// shipped code.
async function substituteBotIpc(app: ElectronApplication, options: { failFirstCreate: boolean }) {
  const catalog: BotCapabilityCatalog = {
    revision: "catalog-editor-fixture",
    providers: [
      {
        id: "custom:lmstudio",
        label: "LM Studio",
        available: true,
        models: [
          {
            id: "aiden-e2e-vision",
            label: "Aiden E2E Vision",
            available: true,
            supportsImages: true,
          },
        ],
      },
    ],
    fileScopes: [],
    shellAvailable: true,
    connections: [],
    skills: [],
    otherCapabilities: [],
    notice: {
      version: BOT_FULL_ACCESS_NOTICE_VERSION,
      requiresAcknowledgement: false,
      acceptedAt: "2026-10-01T00:00:00.000Z",
      acceptedDecision: "continue_full",
    },
  };
  const bot = botFixture({
    id: "bot-meal",
    name: "Meal Planner",
    description: "Plan my meals and grocery list every week",
  });
  const idle = { botId: bot.id, preview: null, updatedAt: null, state: { kind: "idle" } };
  // Shape of the bots:getBotAccess result (BotAccessState) for a Full-access Bot.
  const access = {
    access: {
      botId: bot.id,
      revision: "access-1",
      policyEpoch: "policy-1",
      summary: "Everything",
      accessMode: "full",
    },
    modelSelection: { providerId: "custom:lmstudio", modelId: "aiden-e2e-vision" },
  };
  await app.evaluate(
    ({ ipcMain }, fixture) => {
      const state = {
        created: false,
        createCalls: 0,
        failFirstCreate: fixture.failFirstCreate,
        creates: [] as unknown[],
        accessUpdates: [] as unknown[],
      };
      (globalThis as unknown as { botCreateE2e: typeof state }).botCreateE2e = state;
      for (const channel of [
        "bots:list",
        "bots:get",
        "bots:create",
        "bots:introduce",
        "bots:getCapabilityCatalog",
        "bots:getBotAccess",
        "bots:updateBotAccess",
        "bots:live:subscribe",
        "bots:live:summary",
        "bots:getCanonicalPhoto",
        "bots:pendingApprovals",
      ])
        ipcMain.removeHandler(channel);
      ipcMain.handle("bots:list", () => (state.created ? [fixture.bot] : []));
      ipcMain.handle("bots:get", () => fixture.bot);
      ipcMain.handle("bots:getCapabilityCatalog", () => fixture.catalog);
      ipcMain.handle("bots:create", (_event, input: unknown) => {
        state.createCalls += 1;
        state.creates.push(input);
        if (state.failFirstCreate && state.createCalls === 1)
          throw new Error("The test storage is unavailable.");
        state.created = true;
        return fixture.bot;
      });
      ipcMain.handle("bots:introduce", () => false);
      ipcMain.handle("bots:getBotAccess", () => fixture.access);
      ipcMain.handle("bots:updateBotAccess", (_event, input: unknown) => {
        state.accessUpdates.push(input);
        return {
          ...fixture.access.access,
          revision: "access-2",
          accessMode: "custom",
          custom: {
            providerId: "custom:lmstudio",
            modelId: "aiden-e2e-vision",
            fileScopeIds: [],
            shellEnabled: false,
            connectionIds: [],
            skillIds: [],
            otherCapabilityIds: [],
          },
        };
      });
      ipcMain.handle("bots:live:subscribe", () => ({
        ...fixture.idle,
        epoch: "e1",
        seq: 0,
        entries: [],
        partial: null,
        activity: null,
        queued: [],
      }));
      ipcMain.handle("bots:live:summary", () => fixture.idle);
      ipcMain.handle("bots:getCanonicalPhoto", () => null);
      ipcMain.handle("bots:pendingApprovals", () => []);
    },
    { bot, catalog, access, idle, failFirstCreate: options.failFirstCreate },
  );
}

async function botCreateE2e(app: ElectronApplication) {
  return app.evaluate(
    () =>
      (
        globalThis as unknown as {
          botCreateE2e: {
            createCalls: number;
            creates: unknown[];
            accessUpdates: unknown[];
          };
        }
      ).botCreateE2e,
  );
}

/** Opens New bot from the Create (+) menu at the top of the Bots sidebar. */
async function openNewBot(page: Page) {
  await page.getByRole("button", { name: "Bots", exact: true }).click();
  await page.locator("[data-sidebar]").getByRole("button", { name: "Create", exact: true }).click();
  await page.getByRole("menuitem", { name: "New bot", exact: true }).click();
  return page.getByRole("dialog", { name: "New bot", exact: true });
}

test("New bot keeps the typed name after a failed create, then creates it with Full access", async ({
  aiden,
}) => {
  const { page } = aiden;
  await finishLmStudioOnboarding(page);
  await substituteBotIpc(aiden.app, { failFirstCreate: true });
  const dialog = await openNewBot(page);
  const name = dialog.getByRole("textbox", { name: "Name your Bot" });
  await name.fill("Meal Planner");
  await name.press("Enter");
  await expect(dialog.getByRole("alert")).toContainText("The test storage is unavailable.");
  await expect(name).toHaveValue("Meal Planner");
  await dialog.getByRole("button", { name: "Create", exact: true }).click();
  await expect(page.getByPlaceholder("Message Meal Planner")).toBeVisible();
  const { createCalls } = await botCreateE2e(aiden.app);
  expect(createCalls).toBe(2);
});

test("New bot from just a name, then disable a tool in the Advanced tab", async ({ aiden }) => {
  const { page } = aiden;
  await finishLmStudioOnboarding(page);
  await substituteBotIpc(aiden.app, { failFirstCreate: false });
  const dialog = await openNewBot(page);
  await dialog.getByRole("textbox", { name: "Name your Bot" }).fill("Meal Planner");
  await dialog.getByRole("button", { name: "Create", exact: true }).click();

  // Creating opens the Bot's chat; the request carries the name, the starter
  // instructions (it asks what it is for), no description yet, and Full access
  // by default (no custom selection).
  await expect(page.getByPlaceholder("Message Meal Planner")).toBeVisible();
  const { creates } = await botCreateE2e(aiden.app);
  expect(creates).toHaveLength(1);
  const created = creates[0];
  expect(created).toMatchObject({
    bot: { name: "Meal Planner" },
    access: {
      accessMode: "full",
      catalogRevision: "catalog-editor-fixture",
      providerId: "custom:lmstudio",
      modelId: "aiden-e2e-vision",
    },
  });
  expect(created).not.toHaveProperty("bot.description");
  expect(created).not.toHaveProperty("access.custom");

  // The Bot's name in its chat opens its settings in the side panel.
  await page.getByRole("button", { name: "Meal Planner settings", exact: true }).click();
  await expect(page.getByRole("tab", { name: "Settings", exact: true })).toHaveAttribute(
    "aria-selected",
    "true",
  );
  await expect(
    page.getByText(/^Everything Aiden can use on this (?:Mac|computer)\b/u),
  ).toBeVisible();
  await page.getByRole("button", { name: "Disable a tool", exact: true }).click();
  await page
    .getByRole("dialog", { name: "Disable a tool", exact: true })
    .getByRole("option", { name: /^Run commands/u })
    .click();
  await expect(
    page.getByRole("button", { name: "Turn on Run commands", exact: true }),
  ).toBeVisible();
  await page
    .getByRole("region", { name: "Unsaved changes" })
    .getByRole("button", { name: "Save", exact: true })
    .click();
  await expect(page.getByText("Saved", { exact: true })).toBeVisible();
  await expect(page.getByRole("region", { name: "Unsaved changes" })).toHaveCount(0);

  const { accessUpdates } = await botCreateE2e(aiden.app);
  expect(accessUpdates).toMatchObject([
    {
      botId: "bot-meal",
      expectedRevision: "access-1",
      access: {
        accessMode: "custom",
        custom: {
          providerId: "custom:lmstudio",
          modelId: "aiden-e2e-vision",
          shellEnabled: false,
          fileScopeIds: [],
          connectionIds: [],
          skillIds: [],
          otherCapabilityIds: [],
        },
      },
    },
  ]);
});

test("Capability Studio supports search, category filtering, and unclipped always-visible descriptions across widths", async ({
  aiden,
}) => {
  const { page } = aiden;
  const studio = await openCapabilityStudio(page);

  // Category filtering and search work before narrow-width layout checks.
  const extendCategory = studio.getByRole("button", { name: "Choose and extend" });
  await extendCategory.click();
  await expect(extendCategory).toHaveAttribute("aria-pressed", "true");
  await expect(studio.getByRole("heading", { name: "Build in your workspace" })).toHaveCount(0);

  const search = studio.getByRole("textbox", { name: "Search capabilities" });
  await search.fill("Exa");
  await expect(studio.getByRole("article", { name: /^Web Search\./u })).toBeVisible();
  await expect(studio.locator("[data-onboarding-feature]")).toHaveCount(1);

  await search.fill("");
  await studio.getByRole("button", { name: "All", exact: true }).click();
  await page.emulateMedia({ reducedMotion: "reduce" });

  for (const width of [1000, 780, 600, 390]) {
    await aiden.app.evaluate(({ BrowserWindow }, nextWidth) => {
      const window = BrowserWindow.getAllWindows()[0];
      window.setMinimumSize(320, 400);
      window.setSize(nextWidth, 800);
    }, width);
    const scripts = studio.getByRole("article", { name: /^Tool Scripts\./u });
    await scripts.focus();
    await page.keyboard.press("Shift+Tab");
    await page.keyboard.press("Tab");
    await expect(scripts).toBeFocused();
    await expect(studio.locator('[data-onboarding-feature="designMode"] img')).toHaveCount(0);
    const designTile = studio.locator('[data-onboarding-feature="designMode"]');
    await designTile.scrollIntoViewIfNeeded();
    const artBounds = await designTile.evaluate((card) => {
      const cardRect = card.getBoundingClientRect();
      const labels = [
        "Running app status",
        "Live direction frame /pricing-v2",
        "Element inspector popover",
      ];
      return labels.map((label) => {
        const el = card.querySelector(`[aria-label="${label}"]`)!;
        const rect = el.getBoundingClientRect();
        return { label, rightGap: cardRect.right - rect.right };
      });
    });
    for (const entry of artBounds) {
      expect(
        entry.rightGap,
        `${entry.label} fits inside Design Mode tile at ${width}px`,
      ).toBeGreaterThanOrEqual(0);
    }
    for (const name of [
      /^Tool Scripts\./u,
      /^Attachments & Vision\./u,
      /^Model Freedom\./u,
      /^Design Mode\./u,
    ]) {
      const tile = studio.getByRole("article", { name });
      await tile.scrollIntoViewIfNeeded();
      const description = tile.locator("[data-onboarding-feature-description]");
      // Descriptions stay visible at rest without requiring hover or focus.
      await expect
        .poll(() => description.evaluate((element) => getComputedStyle(element).opacity))
        .toBe("1");
      await tile.focus();
      const bounds = await description.evaluate((element) => {
        const text = element.getBoundingClientRect();
        const card = element.closest("article")!.getBoundingClientRect();
        return {
          top: text.top - card.top,
          bottom: card.bottom - text.bottom,
          left: text.left - card.left,
          right: card.right - text.right,
        };
      });
      expect(bounds.top).toBeGreaterThanOrEqual(-1);
      expect(bounds.bottom).toBeGreaterThanOrEqual(-1);
      expect(bounds.left).toBeGreaterThanOrEqual(-1);
      expect(bounds.right).toBeGreaterThanOrEqual(-1);
    }
  }
});

for (const platform of ["linux", "darwin"] as const) {
  test(`Model Freedom renders platform-accurate providers and classifier disclosures on ${platform}`, async ({
    aiden,
  }) => {
    // Only platform capability IPC is substituted: the real capability data,
    // filtering, gallery card and accessible description are rendered unchanged.
    await aiden.app.evaluate(({ ipcMain }, hostPlatform) => {
      ipcMain.removeHandler("app:getInfo");
      ipcMain.handle("app:getInfo", () => ({
        name: "Aiden",
        version: "e2e",
        environment: "test",
        capabilities: { platform: hostPlatform, appleFoundationModels: hostPlatform === "darwin" },
      }));
    }, platform);
    await aiden.page.reload();
    const studio = await openCapabilityStudio(aiden.page);
    const card = studio.getByRole("article", { name: /^Model Freedom\./u });
    await card.scrollIntoViewIfNeeded();
    const description = card.locator("[data-onboarding-feature-description]");
    await expect(description).toContainText("30+ Pi providers, ChatGPT sign-in");
    await expect(description).toContainText("custom endpoints");
    if (platform === "darwin") await expect(description).toContainText("Apple models");
    else {
      await expect(description).not.toContainText("Apple");
      await expect(card).not.toHaveAttribute("aria-label", /Apple/u);
    }
    await expect(description).toContainText(
      "Enable local llama.cpp classification in a custom provider’s Advanced panel under Model options",
    );
    await expect(description).toContainText("approve sending it; provider charges may apply");
  });
}

for (const [host, botComputers] of [
  ["an Apple silicon Mac", true],
  ["an Intel Mac", false],
] as const) {
  test(`Capability Studio ${botComputers ? "introduces" : "leaves out"} Bot computers on ${host}`, async ({
    aiden,
  }) => {
    // Only the platform capability IPC is substituted; the capability data, filter and tile render unchanged.
    await aiden.app.evaluate(({ ipcMain }, hasBotComputers) => {
      ipcMain.removeHandler("app:getInfo");
      ipcMain.handle("app:getInfo", () => ({
        name: "Aiden",
        version: "e2e",
        environment: "test",
        capabilities: {
          platform: "darwin",
          bots: true,
          computerUse: true,
          botComputers: hasBotComputers,
        },
      }));
    }, botComputers);
    await aiden.page.reload();
    const studio = await openCapabilityStudio(aiden.page);
    const tile = studio.getByRole("article", { name: /^Bot computers\./u });
    if (!botComputers) {
      await expect(studio.getByRole("article", { name: /^Meet your Bots\./u })).toBeVisible();
      await expect(tile).toHaveCount(0);
      return;
    }
    await aiden.page.emulateMedia({ reducedMotion: "reduce" });
    await tile.scrollIntoViewIfNeeded();
    // The still pose under Reduce Motion is the complete illustration: the Take over control and the Bot's pointer.
    const art = tile.locator('[data-onboarding-art="botComputers"]');
    await expect(art.getByText("Take over", { exact: true })).toBeVisible();
    await expect(art.locator(".oa-bc-pointer svg")).toBeVisible();
    const description = tile.locator("[data-onboarding-feature-description]");
    await expect(description).toBeVisible();
    await expect(description).toContainText(
      "Set it up in Settings → Devices & Bots → Bot computers; nothing downloads until you choose Set up.",
    );
  });
}

test("Capability Studio explains image and classifier disclosure on rendered cards at rest", async ({
  aiden,
}) => {
  const studio = await openCapabilityStudio(aiden.page);
  const images = studio.getByRole("article", { name: /Generate or edit attached images/u });
  await images.scrollIntoViewIfNeeded();
  await expect(
    images.getByText(/approving the prompt, reference images, and possible provider charges/u),
  ).toBeVisible();
  const models = studio.getByRole("article", { name: /^Model Freedom/u });
  await models.scrollIntoViewIfNeeded();
  await expect(
    models.getByText(/classifiers.*approve sending it.*provider charges/u),
  ).toBeVisible();
});

test("classifier approval lets users inspect late payload fields before denying", async ({
  aiden,
}) => {
  await finishLmStudioOnboarding(aiden.page);
  const state = JSON.stringify({ early: "x".repeat(20_000), late: "PRIVATE-LATE-FIELD" });
  const questions = JSON.stringify({
    verdict: {
      type: "bool",
      instructions: "Inspect every field",
      criteria: { true: "Accept", false: "Reject" },
    },
  });
  await aiden.app.evaluate(
    ({ ipcMain }, payload) => {
      ipcMain.removeHandler("chat:start");
      ipcMain.removeHandler("chat:approve");
      ipcMain.handle("chat:start", (event, streamId: string) => {
        (globalThis as unknown as { classifierStreamId: string }).classifierStreamId = streamId;
        event.sender.send("chat:approval", {
          streamId,
          approvalId: "classifier-inspection",
          toolCallId: "classify-1",
          toolName: "classify",
          summary: "Classify structured data",
          details: {
            kind: "model-classification",
            providerId: "research",
            providerLabel: "Research team",
            modelId: "judge",
            stateJson: payload.state,
            questionsJson: payload.questions,
            stateBytes: Buffer.byteLength(payload.state),
            questionsBytes: Buffer.byteLength(payload.questions),
            payloadComplete: true,
          },
        });
        return { streamId, accepted: true, started: true };
      });
      ipcMain.handle("chat:approve", (_event, _id: string, decision: string) => {
        (globalThis as unknown as { classifierDecision: string }).classifierDecision = decision;
      });
    },
    { state, questions },
  );
  const composer = aiden.page.locator("textarea").first();
  await composer.fill("Inspect classification inputs");
  await composer.press("Enter");
  await expect(
    aiden.page.getByText(/Send the state and questions below to Research team/u),
  ).toBeVisible();
  await aiden.page.getByText(/^State ·/u).click();
  const inspector = aiden.page.getByLabel("Complete classification state", { exact: true });
  await expect(inspector).toHaveText(state);
  await inspector.focus();
  await inspector.press("ControlOrMeta+End");
  await expect(inspector).toBeFocused();
  await aiden.page.getByText(/^Questions ·/u).click();
  await expect(
    aiden.page.getByLabel("Complete classification questions", { exact: true }),
  ).toHaveText(questions);
  await aiden.page.getByRole("button", { name: "Deny", exact: true }).click();
  expect(
    await aiden.app.evaluate(
      () => (globalThis as unknown as { classifierDecision: string }).classifierDecision,
    ),
  ).toBe("deny");
  await aiden.app.evaluate(({ BrowserWindow }) => {
    const streamId = (globalThis as unknown as { classifierStreamId: string }).classifierStreamId;
    BrowserWindow.getAllWindows()[0]!.webContents.send("chat:approval", {
      streamId,
      approvalId: "missing-classifier-inputs",
      toolCallId: "classify-2",
      toolName: "classify",
      summary: "Inputs omitted",
    });
  });
  await expect(
    aiden.page.getByText(
      "This malformed privileged action cannot be allowed. Deny it to continue.",
    ),
  ).toBeVisible();
  await expect(aiden.page.getByRole("button", { name: "Allow once", exact: true })).toHaveCount(0);
  await expect(aiden.page.getByRole("button", { name: "Deny", exact: true })).toBeEnabled();
});
