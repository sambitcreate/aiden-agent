import "../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { AssistantBubble, extractFinalAnswer } from "./assistant-bubble";
import type { GenerationTimeline } from "../shared/generation-timeline";

afterEach(cleanup);

function codingTimeline(): GenerationTimeline {
  return {
    version: 3,
    generationId: "gen-bubble",
    status: "completed",
    startedAt: 1000,
    finishedAt: 4000,
    steps: [
      {
        id: "tool-1",
        order: 0,
        kind: "tool",
        toolCallId: "call-1",
        toolName: "edit_file",
        label: "Edited file",
        target: "renderer/styles.css",
        lineChanges: { additions: 12, deletions: 4 },
        status: "completed",
        startedAt: 1000,
        updatedAt: 2000,
        finishedAt: 2000,
        contentOffset: 24,
      },
    ],
  };
}

test("extractFinalAnswer suppresses pre-tool narration and keeps final synthesized prose", () => {
  const full = "Let me check styles.css.Updated the bubble spacing cleanly.";
  const extracted = extractFinalAnswer(full, codingTimeline(), "", false);
  assert.equal(extracted.finalContent, "Updated the bubble spacing cleanly.");
  assert.deepEqual(extracted.suppressedNarration, ["Let me check styles.css."]);
  assert.equal(extracted.workingBeforeFinalAnswer, false);
});

test("AssistantBubble shows one calm working bubble while tools run without leaking raw paths", () => {
  const runningTimeline: GenerationTimeline = {
    version: 3,
    generationId: "gen-live",
    status: "running",
    startedAt: 1000,
    steps: [
      {
        id: "tool-1",
        order: 0,
        kind: "tool",
        toolCallId: "call-1",
        toolName: "edit_file",
        label: "Editing file",
        target: "secret/internal/file.ts",
        status: "running",
        startedAt: 1000,
        updatedAt: 1200,
        contentOffset: 0,
      },
    ],
  };

  render(
    <AssistantBubble content="" timeline={runningTimeline} streaming streamComplete={false} />,
  );

  const bubble = document.querySelector("[data-working-bubble]") as HTMLButtonElement | null;
  assert.ok(bubble);
  assert.equal(bubble.getAttribute("aria-haspopup"), "dialog");
  assert.equal(screen.getByRole("status").textContent, "Making changes…");
  assert.equal(screen.queryByText(/secret\/internal\/file\.ts/u), null);
});

test("prose-less completed streaming turn fires onStreamHandoffComplete", () => {
  let completed = 0;
  render(
    <AssistantBubble
      content=""
      timeline={codingTimeline()}
      streaming
      streamComplete
      onStreamHandoffComplete={() => {
        completed += 1;
      }}
    />,
  );
  assert.equal(completed, 1);
});

test("settled AssistantBubble renders pure answer prose, minimized outcome pills, and opt-in Work Trace", async () => {
  const full = "Let me check styles.css.Updated the bubble spacing cleanly.";
  render(
    <AssistantBubble
      content={full}
      timeline={codingTimeline()}
      reasoning="Decided to keep bubble padding tight."
    />,
  );

  // Bubble contains only final synthesized prose, not pre-tool filler or raw reasoning.
  assert.ok(screen.getByText("Updated the bubble spacing cleanly."));
  assert.equal(screen.queryByText("Let me check styles.css."), null);
  assert.equal(screen.queryByText("Decided to keep bubble padding tight."), null);

  // Minimized diff pill sits below the bubble.
  assert.ok(screen.getByRole("button", { name: "styles.css" }));

  // Clicking Inspect work reveals hidden Work Trace on demand.
  fireEvent.click(screen.getByRole("button", { name: "Inspect work" }));
  assert.ok(await screen.findByText("Work trace"));
  assert.ok(screen.getByText("Let me check styles.css."));
});
