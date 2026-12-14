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

test("AssistantBubble keeps stopping/retrying status and Retry now visible after prose starts", () => {
  document.documentElement.dataset.reduceMotion = "true";
  let retried = 0;
  try {
    render(
      <AssistantBubble
        content="Partial answer so far."
        streaming
        streamComplete={false}
        agentActivity={{
          phase: "retrying",
          label: "Rate limited · retrying in 5s",
          mark: "glance",
          canRetryNow: true,
        }}
        onRetryUsageLimit={() => {
          retried += 1;
        }}
      />,
    );

    assert.ok(screen.getByText("Partial answer so far."));
    assert.ok(document.querySelector("[data-working-bubble]"));
    const retryBtn = screen.getByRole("button", { name: "Retry now" });
    fireEvent.click(retryBtn);
    assert.equal(retried, 1);
  } finally {
    delete document.documentElement.dataset.reduceMotion;
  }
});

test("working->answer and prose->mixed transitions preserve extraContent DOM node and scrollTop", () => {
  const runningTimeline: GenerationTimeline = {
    version: 3,
    generationId: "gen-stable",
    status: "running",
    startedAt: 1000,
    steps: [
      {
        id: "tool-1",
        order: 0,
        kind: "tool",
        toolCallId: "call-1",
        toolName: "render_artifact",
        label: "Creating visual",
        status: "running",
        startedAt: 1000,
        updatedAt: 1200,
        contentOffset: 0,
      },
    ],
  };

  const extra = <div data-test-iframe="live-frame">Live artifact</div>;
  const view = render(
    <AssistantBubble
      content=""
      timeline={runningTimeline}
      streaming
      streamComplete={false}
      scrollableBody
      extraContent={extra}
    />,
  );

  const frameBefore = document.querySelector('[data-test-iframe="live-frame"]');
  const scrollBefore = document.querySelector("[data-bubble-scroll]") as HTMLElement;
  assert.ok(frameBefore && scrollBefore);
  scrollBefore.scrollTop = 120;

  // Transition working -> answer while keeping extraContent mounted.
  view.rerender(
    <AssistantBubble
      content="Here is your interactive chart."
      timeline={{ ...runningTimeline, status: "completed", finishedAt: 2000, steps: [] }}
      streaming
      streamComplete={false}
      scrollableBody
      extraContent={extra}
    />,
  );
  assert.equal(document.querySelector('[data-test-iframe="live-frame"]'), frameBefore);
  assert.equal(document.querySelector("[data-bubble-scroll]"), scrollBefore);
  assert.equal(scrollBefore.scrollTop, 120);

  // Transition prose-only -> mixed preserves scroll container and scrollTop.
  const view2 = render(
    <AssistantBubble
      content="Long prose answer."
      streaming
      streamComplete={false}
      scrollableBody
    />,
  );
  const proseScroll = view2.container.querySelector("[data-bubble-scroll]") as HTMLElement;
  assert.ok(proseScroll);
  proseScroll.scrollTop = 90;
  view2.rerender(
    <AssistantBubble
      content="Long prose answer."
      streaming
      streamComplete={false}
      scrollableBody
      extraContent={<div data-test-extra="visual-2">Visual</div>}
    />,
  );
  assert.equal(view2.container.querySelector("[data-bubble-scroll]"), proseScroll);
  assert.equal(proseScroll.scrollTop, 90);
});
