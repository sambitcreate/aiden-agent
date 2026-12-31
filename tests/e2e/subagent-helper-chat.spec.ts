import { expect, finishLmStudioOnboarding, test } from "./fixtures";

test.use({ workspaceSeed: true });

test("a helper row in the chat card opens that helper's chat in the side panel", async ({
  aiden,
}) => {
  const { page, lmStudio } = aiden;
  await finishLmStudioOnboarding(page);
  const composer = page.locator("textarea").first();

  // One scout whose reply the test holds open, so it is still running when opened.
  const child = lmStudio.enqueueStreamedReply!("E2E helper chat child task");
  const prompt = "Helper chat test: ask one scout to look at the notes.";
  const scenario = lmStudio.enqueueToolScenario!({
    prompt,
    calls: [
      {
        name: "subagent",
        arguments: {
          execution: "foreground",
          tasks: [{ role: "scout", label: "Read the notes", task: "E2E helper chat child task" }],
        },
      },
    ],
    finalText: "The scout reported back.",
  });
  await composer.fill(prompt);
  await page.getByRole("button", { name: "Send message" }).click();
  child.push("Reading the notes folder now.");

  const row = page
    .locator("[data-subagent-group]")
    .getByRole("button", { name: /^Open Read the notes\./u });
  await expect(row).toBeVisible();
  await row.click();

  const panel = page.locator("#environment-subagents-panel");
  const helperChat = panel.getByRole("article", { name: "Read the notes" });
  await expect(helperChat).toBeVisible();
  await expect(helperChat).toContainText("E2E helper chat child task");
  // Streaming text shows as it arrives; the newest word may wait for the next chunk.
  await expect(helperChat).toContainText("Reading the notes folder");
  await expect(helperChat).toContainText(/Running/u);
  // A helper with no helpers of its own offers a plain Stop, not Stop all.
  await expect(helperChat.getByRole("button", { name: "Stop Read the notes" })).toBeVisible();

  // Expand fills the main pane and hides the composer; Esc returns to the main chat.
  await helperChat.getByRole("button", { name: "Expand" }).click();
  const expanded = page.locator(
    '[data-subagent-helper-chat][data-subagent-helper-expanded="true"]',
  );
  await expect(expanded).toBeVisible();
  await expect(page.getByRole("button", { name: "Send message" })).toHaveCount(0);
  // While the main pane shows the helper, the side panel says where it went,
  // with no second way back: the expanded chat's own footer is the only Back.
  await expect(panel.getByRole("heading", { name: "Showing in the main chat" })).toBeVisible();
  await expect(panel).toContainText("\u201cRead the notes\u201d is open in the main chat.");
  await expect(panel.getByRole("button", { name: "Back to main chat" })).toHaveCount(0);
  await expanded.getByRole("button", { name: "Back to main chat" }).click();
  await expect(expanded).toHaveCount(0);
  await expect(composer).toBeVisible();
  // Focus returns to the side panel's Expand button, which replaced the one that opened it.
  await expect(helperChat.getByRole("button", { name: "Expand" })).toBeFocused();

  // Esc also returns to the main chat. The pointer now rests over the chat
  // card's row, whose model card opens; it must not keep the Esc.
  await page.keyboard.press("Enter");
  await expect(expanded).toBeVisible();
  await expect(expanded.getByRole("heading", { name: "Read the notes" })).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(expanded).toHaveCount(0);
  await expect(composer).toBeVisible();
  await expect(helperChat.getByRole("button", { name: "Expand" })).toBeFocused();

  // When the scout finishes, its chat stays and says it is done.
  child.push(" The notes are fine.");
  child.finish();
  await expect(page.getByText("The scout reported back.")).toBeVisible();
  expect(scenario.error).toBeUndefined();
  await expect(helperChat).toContainText("The notes are fine.");
  await expect(helperChat).toContainText(/Done/u);
  await expect(helperChat.getByRole("button", { name: /^Stop / })).toHaveCount(0);
  await helperChat.getByRole("button", { name: "Follow up", exact: true }).click();
  await expect(composer).toHaveValue(/Follow up with Read the notes \(run-/u);
  await expect(composer).toBeFocused();
  await page.getByRole("button", { name: "Close environment panel" }).click();
  const savedFindings = page.locator("[data-subagent-group] details").first();
  await savedFindings.locator("summary").click();
  await expect(savedFindings).toContainText("The notes are fine.");
  const runId = await row.getAttribute("data-subagent-chip-run-id");
  expect(runId).toBeTruthy();
  const question = (await composer.inputValue()) + "Which notes did you inspect?";
  const nextTask = "E2E continue this scout with the earlier note";
  const nextChild = lmStudio.enqueueStreamedReply!(nextTask);
  const followUp = lmStudio.enqueueToolScenario!({
    prompt: question,
    calls: [
      {
        name: "subagent",
        arguments: {
          tasks: [{ role: "scout", label: "Read the notes", task: nextTask, previousRunId: runId }],
        },
      },
    ],
    finalText: "The same scout answered the follow-up.",
  });
  await composer.fill(question);
  await page.getByRole("button", { name: "Send message" }).click();
  nextChild.push("I inspected the earlier notes.");
  nextChild.finish();
  await expect(page.getByText("The same scout answered the follow-up.")).toBeVisible();
  expect(followUp.results).toHaveLength(1);
  expect(JSON.stringify(followUp.results)).toContain("I inspected the earlier notes.");
  expect(
    lmStudio.requests.some(({ body }) => {
      const messages = (body as { messages?: Array<{ role: string; content: unknown }> } | null)
        ?.messages;
      return (
        messages?.some((m) => m.role === "user" && JSON.stringify(m.content).includes(nextTask)) &&
        messages.some(
          (m) =>
            m.role === "assistant" && JSON.stringify(m.content).includes("The notes are fine."),
        )
      );
    }),
  ).toBe(true);
});

test("the parent answers a steer while a scout works, then receives the scout's actual report", async ({
  aiden,
}) => {
  const { page, lmStudio } = aiden;
  await finishLmStudioOnboarding(page);
  const composer = page.locator("textarea").first();
  const prompt = "Delegate a check of the build notes.";
  const task = "E2E hold scout while the main chat answers";
  const steer = "Show me a quick status while the scout works.";
  const child = lmStudio.enqueueStreamedReply!(task);
  const fastTask = "E2E check the notes index first";
  const fastScout = lmStudio.enqueueStreamedReply!(fastTask);
  lmStudio.enqueueToolScenario!({
    // Steering the parent while its scouts work needs a turn that waits on
    // them; workspace chats run new helpers in the background by default.
    prompt,
    calls: [
      {
        name: "subagent",
        arguments: {
          execution: "foreground",
          tasks: [
            { role: "scout", label: "Notes index", task: fastTask },
            { role: "scout", label: "Build notes", task },
          ],
        },
      },
    ],
    finalText: "The original turn settled.",
  });
  const status = lmStudio.enqueueStreamedReply!(steer);
  const finalText = "The build notes check is complete.";
  lmStudio.enqueueToolScenario!({ prompt: steer, calls: [], finalText });
  await composer.fill(prompt);
  await composer.press("Enter");
  fastScout.push("The notes index lists three appendices.");
  fastScout.finish();
  await expect
    .poll(() =>
      lmStudio.requests.some(
        ({ body }) =>
          JSON.stringify(body).includes(task) &&
          JSON.stringify(body).includes("read_file") &&
          !JSON.stringify(body).includes(prompt),
      ),
    )
    .toBe(true);
  const indexCard = page
    .locator("[data-subagent-group] li")
    .filter({ has: page.getByRole("button", { name: /^Open Notes index\./u }) });
  await indexCard.locator("summary").click();
  await expect(indexCard).toContainText("The notes index lists three appendices.");
  await expect(page.getByRole("button", { name: /^Open Build notes\./u })).toBeVisible();
  await expect(page.getByRole("button", { name: "Follow up with Build notes" })).toHaveCount(0);
  await composer.fill(steer);
  await page.getByRole("button", { name: "Choose message action" }).click();
  await page.getByRole("menuitemradio", { name: /^Steer/u }).click();
  status.push("I'm waiting for the build scout.");
  status.finish();
  await expect(page.getByText("I'm waiting for the build scout.")).toBeVisible();
  const finding = "The build notes cite appendix seven.";
  child.push(finding);
  child.finish();
  await expect(page.getByText(finalText)).toBeVisible();
  const guidedToolOutputs = lmStudio.requests.flatMap(({ body }) => {
    const messages =
      (body as { messages?: Array<{ role: string; content: unknown }> } | null)?.messages ?? [];
    if (!messages.some((m) => m.role === "user" && JSON.stringify(m.content).includes(steer)))
      return [];
    return messages.filter((m) => m.role === "tool").map((m) => m.content);
  });
  expect(JSON.stringify(guidedToolOutputs)).toContain(finding);
});
