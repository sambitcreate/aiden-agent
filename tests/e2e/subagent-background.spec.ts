import type { Page } from "playwright";
import { expect, finishLmStudioOnboarding, test } from "./fixtures";

test.use({ workspaceSeed: true });

async function scrollTranscriptToTop(page: Page, inside: string) {
  await page
    .locator(inside)
    .first()
    .evaluate((element) => {
      let node: HTMLElement | null = element.parentElement;
      while (
        node &&
        !(
          node.scrollHeight > node.clientHeight &&
          /auto|scroll/u.test(getComputedStyle(node).overflowY)
        )
      ) {
        node = node.parentElement;
      }
      node?.scrollTo({ top: 0, behavior: "instant" as ScrollBehavior });
    });
}

test("background subagents stay live after parent turn settles with cross-turn pill, sidebar Working state, and Stop all", async ({
  aiden,
}) => {
  const { page, lmStudio } = aiden;
  await finishLmStudioOnboarding(page);
  const composer = page.locator("textarea").first();

  // Seed enough content so scrolling up moves the background card off screen and reveals the pill.
  const introPrompt = "Background E2E intro: write a long overview.";
  const intro = lmStudio.enqueueStreamedReply!(introPrompt);
  await composer.fill(introPrompt);
  await page.getByRole("button", { name: "Send message" }).click();
  for (let index = 1; index <= 40; index += 1) intro.push(`Intro paragraph ${index}.\n\n`);
  intro.finish();
  await expect(page.getByText("Intro paragraph 40.")).toBeVisible();

  // Launch a background scout (default execution: "background") whose stream stays open after parent settles.
  const bgChild = lmStudio.enqueueStreamedReply!("E2E background child alpha");
  const prompt = "Background E2E: kick off a scout in the background.";
  const scenario = lmStudio.enqueueToolScenario!({
    prompt,
    calls: [
      {
        name: "subagent",
        arguments: {
          tasks: [
            {
              role: "scout",
              label: "Audit logs in background",
              task: "E2E background child alpha",
            },
          ],
        },
      },
    ],
    finalText: "I started the background scout and will let you know when it finishes.",
  });
  await composer.fill(prompt);
  await page.getByRole("button", { name: "Send message" }).click();

  // Parent turn finishes immediately while the background scout is still working.
  await expect(
    page.getByText("I started the background scout and will let you know when it finishes."),
  ).toBeVisible();
  expect(scenario.error).toBeUndefined();

  // Post-turn transcript card shows "Working in the background".
  const backgroundCard = page.getByRole("button", {
    name: /^Working in the background:/u,
  });
  await expect(backgroundCard).toBeVisible();

  // Sidebar chat row reflects the active background helper while the parent chat is idle.
  const sidebar = page.locator("[data-sidebar]");
  await expect(sidebar.getByRole("img", { name: "Working" }).first()).toBeVisible();

  // Scroll away from the card to verify the latched floating pill + Hide + Stop all controls.
  await scrollTranscriptToTop(page, "[data-subagent-group]");
  const pill = page.locator("[data-subagent-pill]");
  await expect(pill).toHaveCount(1);
  await expect(pill.getByRole("button", { name: "Hide background subagents" })).toBeVisible();

  // Open the tray and verify Stop all is available while the parent turn is idle.
  await pill.getByRole("button", { name: /subagent details/u }).click();
  const tray = page.getByRole("dialog", { name: "Subagents" });
  await expect(tray).toBeVisible();
  const stopAll = tray.getByRole("button", { name: "Stop all" });
  await expect(stopAll).toBeVisible();

  // Stop the background helper from the tray and verify it settles cleanly.
  await stopAll.click();
  bgChild.finish();
  await expect(tray.getByRole("button", { name: "Stop all" })).toHaveCount(0);
  await expect(sidebar.getByRole("img", { name: "Working" })).toHaveCount(0);
  await expect(page.getByRole("button", { name: /^Ran 1 scout\./u })).toBeVisible();
});
