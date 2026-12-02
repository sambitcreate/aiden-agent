import { expect, finishLmStudioOnboarding, test } from "./fixtures";

test.use({ workspaceSeed: true });

test("declarative multi-stage lane pipeline isolates blocked lane, skips downstream stage, completes sibling lane, and groups WorkflowNode -> LaneNode -> StageNode in Subagents tray", async ({
  aiden,
}) => {
  const { page, lmStudio } = aiden;
  await finishLmStudioOnboarding(page);
  const composer = page.locator("textarea").first();

  // Lane A stage 0 (reviewer): returns structured verdict "blocked" via submit_result -> blocks Lane A & skips stage 1 ("fix").
  lmStudio.enqueueToolScenario!({
    prompt: "WF_E2E_API_REVIEW",
    calls: [
      {
        name: "submit_result",
        arguments: {
          result: {
            verdict: "blocked",
            summary: "Missing input validation on API route",
          },
        },
      },
    ],
    finalText: "Blocked: missing input validation on API route.",
  });

  // Lane B stage 0 (scout) -> stage 1 (planner): completes sequentially in-process with zero parent LLM turns.
  const laneBStage0 = lmStudio.enqueueStreamedReply!("WF_E2E_UI_SCOUT");
  laneBStage0.push("UI scout findings: header tokens match design guide.");
  laneBStage0.finish();

  const laneBStage1 = lmStudio.enqueueStreamedReply!("WF_E2E_UI_PLAN");
  laneBStage1.push("UI plan: no layout changes needed.");
  laneBStage1.finish();

  const prompt = "Workflow E2E: run a two-lane declarative pipeline.";
  const scenario = lmStudio.enqueueToolScenario!({
    prompt,
    calls: [
      {
        name: "subagent",
        arguments: {
          action: "run_pipeline",
          pipeline: {
            label: "E2E Release Pipeline",
            concurrency: 2,
            failFast: false,
            lanes: [
              {
                laneId: "lane-api",
                label: "API Lane",
                stages: [
                  {
                    key: "review",
                    role: "reviewer",
                    label: "Review API",
                    task: "WF_E2E_API_REVIEW",
                    outputSchema: {
                      type: "object",
                      additionalProperties: false,
                      required: ["verdict", "summary"],
                      properties: {
                        verdict: { type: "string" },
                        summary: { type: "string" },
                      },
                    },
                    blockOnVerdicts: ["blocked"],
                  },
                  {
                    key: "fix",
                    role: "scout",
                    label: "Follow-up API",
                    task: "WF_E2E_API_FIX_MUST_NOT_RUN",
                    handoff: "previous_summary",
                  },
                ],
              },
              {
                laneId: "lane-ui",
                label: "UI Lane",
                stages: [
                  {
                    key: "scout",
                    role: "scout",
                    label: "Audit UI",
                    task: "WF_E2E_UI_SCOUT",
                  },
                  {
                    key: "plan",
                    role: "planner",
                    label: "Plan UI",
                    task: "WF_E2E_UI_PLAN",
                    handoff: "previous_summary",
                  },
                ],
              },
            ],
          },
        },
      },
    ],
    finalText: "Pipeline settled: UI lane completed while API lane blocked at review.",
  });

  await composer.fill(prompt);
  await page.getByRole("button", { name: "Send message" }).click();

  await expect(
    page.getByText("Pipeline settled: UI lane completed while API lane blocked at review."),
  ).toBeVisible();
  expect(scenario.error).toBeUndefined();

  // Verify the skipped stage ("WF_E2E_API_FIX_MUST_NOT_RUN") was NEVER sent to the model.
  const sentBodies = lmStudio.requests.map((entry) => JSON.stringify(entry.body));
  expect(sentBodies.some((body) => body.includes("WF_E2E_API_FIX_MUST_NOT_RUN"))).toBe(false);

  // Open the Subagents tray from the transcript group card.
  const summaryButton = page.locator("[data-subagent-group] button").first();
  await expect(summaryButton).toBeVisible();
  await summaryButton.click();

  const tray = page.getByRole("dialog", { name: "Subagents" });
  await expect(tray).toBeVisible();

  // Workflow section renders WorkflowNode -> LaneNode[] -> StageNode[] with semantic pills & steppers.
  const workflowSection = tray.locator("[data-subagent-workflow]").first();
  await expect(workflowSection).toBeVisible();
  await expect(workflowSection.getByText(/E2E Release Pipeline/u)).toBeVisible();

  const apiLane = workflowSection.locator('[data-subagent-workflow-lane="lane-api"]');
  await expect(apiLane).toHaveAttribute("data-subagent-workflow-lane-status", "blocked");
  await expect(apiLane.locator('[data-subagent-workflow-stepper="1/2"]')).toBeVisible();
  await expect(apiLane.locator('[data-subagent-workflow-pill="blocked"]')).toHaveText("Blocked");
  await expect(apiLane.locator('[data-subagent-workflow-stage="fix"]')).toContainText("Skipped");

  const uiLane = workflowSection.locator('[data-subagent-workflow-lane="lane-ui"]');
  await expect(uiLane).toHaveAttribute("data-subagent-workflow-lane-status", "completed");
  await expect(uiLane.locator('[data-subagent-workflow-stepper="2/2"]')).toBeVisible();
  await expect(uiLane.locator('[data-subagent-workflow-pill="completed"]')).toHaveText("Done");
});
