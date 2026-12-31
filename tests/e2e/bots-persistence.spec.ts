import { E2E_ASSISTANT_RESPONSE, expect, finishLmStudioOnboarding, test } from "./fixtures";

// Unlike the other Bot specs, nothing here substitutes Bot IPC: the real Bot
// store, durable runtime and live projection answer the renderer. The fixture
// gives the isolated HOME its own default keychain so the store can write its
// rollback authority, and the deterministic LM Studio fixture answers each turn.
test.use({ isolatedKeychain: true });
test.skip(process.platform !== "darwin", "The isolated keychain fixture is macOS-only.");

test("Try a Bot creates a template Bot on its first message, and a Bot made with New bot answers through the real runtime and keeps its transcript across a relaunch", async ({
  aiden,
}) => {
  const question = "Which errand comes first on Saturday?";
  const answer = "Collect the dry cleaning before the farmers market.";
  const turn = aiden.lmStudio.enqueueToolScenario!({
    prompt: question,
    calls: [],
    finalText: answer,
  });

  let page = aiden.page;
  const transcript = () => page.getByRole("main");
  await finishLmStudioOnboarding(page);

  // Post-onboarding Get started -> Try a Bot opens Templates and introduces the created Bot.
  const getStarted = page.getByRole("region", { name: "Get started" });
  await expect(getStarted).toBeVisible();
  await getStarted.getByRole("button", { name: "Try a Bot" }).click();
  const templates = page.getByRole("dialog", { name: "Templates" });
  await templates.getByRole("button", { name: /^Meal Planner:/u }).click();
  await page
    .getByRole("dialog", { name: "Meal Planner" })
    .getByRole("button", { name: "Create bot", exact: true })
    .click();
  await expect(page.getByPlaceholder("Message Meal Planner")).toBeVisible();
  await expect(transcript().getByText(E2E_ASSISTANT_RESPONSE, { exact: true })).toBeVisible();

  // New bot takes only a name.
  await page.getByRole("button", { name: "Create", exact: true }).first().click();
  await page.getByRole("menuitem", { name: "New bot" }).click();
  const dialog = page.getByRole("dialog", { name: "New bot" });
  await dialog.getByRole("textbox", { name: "Name your Bot" }).fill("Errand Planner");
  await dialog.getByRole("button", { name: "Create", exact: true }).click();

  // The create flow's self-intro is the Bot's first real turn.
  const composer = page.getByPlaceholder("Message Errand Planner");
  await expect(composer).toBeVisible();
  await expect(transcript().getByText(E2E_ASSISTANT_RESPONSE, { exact: true })).toBeVisible();

  await composer.fill(question);
  await page.getByRole("button", { name: "Send message", exact: true }).click();
  await expect(transcript().getByText(answer, { exact: true })).toBeVisible();
  await expect(transcript().getByText(question, { exact: true })).toBeVisible();
  expect(turn.completed).toBe(true);
  const completions = () =>
    aiden.lmStudio.requests.filter(({ url }) => url === "/v1/chat/completions").length;
  const completionsBeforeRelaunch = completions();

  page = await aiden.relaunch();
  await page.getByRole("button", { name: "Bots", exact: true }).click();
  const bots = page.getByRole("navigation", { name: "Bots" });
  await bots.getByRole("button", { name: /^Errand Planner\b/u }).click();
  await expect(page.getByPlaceholder("Message Errand Planner")).toBeVisible();
  await expect(transcript().getByText(E2E_ASSISTANT_RESPONSE, { exact: true })).toBeVisible();
  await expect(transcript().getByText(question, { exact: true })).toBeVisible();
  await expect(transcript().getByText(answer, { exact: true })).toBeVisible();
  // The transcript is read back from the Bot's durable session, not re-asked.
  expect(completions()).toBe(completionsBeforeRelaunch);
});
