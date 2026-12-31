import "../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { OutcomeShelf } from "./outcome-shelf";
import { MessageAttachmentPreviewProvider } from "./message-attachments";
import type { TurnOutcome } from "../lib/turn-outcomes";

afterEach(cleanup);

const PNG =
  "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScL2aQAAAABJRU5ErkJggg==";

const SAMPLE_OUTCOMES: TurnOutcome[] = [
  {
    id: "diff",
    kind: "diff",
    files: [
      { path: "renderer/components/message-bubble.tsx", additions: 64, deletions: 18 },
      { path: "renderer/styles.css", additions: 20, deletions: 6 },
    ],
    totalAdditions: 84,
    totalDeletions: 24,
  },
  {
    id: "check",
    kind: "check",
    count: 2,
    title: "2 checks passed",
    durationMs: 3200,
  },
  {
    id: "subagent",
    kind: "subagent",
    count: 2,
    needsAttention: 0,
    runIds: ["run-1", "run-2"],
    label: "2 scouts",
  },
];

test("OutcomeShelf starts minimized with bare-minimum pills and expands/collapses on user choice", () => {
  let inspectCount = 0;
  let openedSubagent: string | null = null;

  render(
    <OutcomeShelf
      outcomes={SAMPLE_OUTCOMES}
      expandedSummary="Edited 2 files · 2 checks passed"
      onInspectWork={() => {
        inspectCount += 1;
      }}
      onOpenSubagent={(runId) => {
        openedSubagent = runId;
      }}
    />,
  );

  // Minimized default shows compact pills without verbose line counts or filenames.
  assert.ok(document.querySelector('[data-outcome-shelf="minimized"]'));
  assert.ok(screen.getByRole("button", { name: "2 files" }));
  assert.ok(screen.getByRole("button", { name: "Checks" }));
  assert.ok(screen.getByRole("button", { name: "2 scouts" }));
  assert.equal(screen.queryByText("+84"), null);

  fireEvent.click(screen.getByRole("button", { name: "Checks" }));
  assert.equal(inspectCount, 1);

  fireEvent.click(screen.getByRole("button", { name: "2 scouts" }));
  assert.equal(openedSubagent, "run-1");

  // User chooses to expand Details -> reveals rich cards and Less collapse button.
  fireEvent.click(screen.getByRole("button", { name: "Details" }));
  assert.ok(document.querySelector('[data-outcome-shelf="expanded"]'));
  assert.ok(screen.getByText("2 files changed"));
  assert.ok(screen.getByText("+84"));
  assert.ok(screen.getByText("−24"));
  assert.ok(screen.getByText("2 checks passed"));

  // Collapsing returns to minimized pills.
  fireEvent.click(screen.getByRole("button", { name: "Less" }));
  assert.ok(document.querySelector('[data-outcome-shelf="minimized"]'));
  assert.equal(screen.queryByText("+84"), null);
});

test("clicking an image thumbnail in OutcomeShelf opens the carousel lightbox", async () => {
  const imageOutcomes: TurnOutcome[] = [
    {
      id: "image:img-1",
      kind: "image",
      index: 0,
      attachment: {
        id: "img-1",
        name: "concept-1.png",
        mimeType: "image/png",
        kind: "image",
        size: 68,
        data: PNG,
      },
    },
    {
      id: "image:img-2",
      kind: "image",
      index: 1,
      attachment: {
        id: "img-2",
        name: "concept-2.png",
        mimeType: "image/png",
        kind: "image",
        size: 68,
        data: PNG,
      },
    },
  ];

  render(
    <MessageAttachmentPreviewProvider>
      <OutcomeShelf outcomes={imageOutcomes} />
    </MessageAttachmentPreviewProvider>,
  );

  fireEvent.click(screen.getByRole("button", { name: "Open concept-1.png preview" }));
  const dialog = await screen.findByRole("dialog");
  assert.ok(dialog.textContent?.includes("1 of 2"));

  fireEvent.click(screen.getByRole("button", { name: "Next image" }));
  assert.ok(dialog.textContent?.includes("2 of 2"));
});

test("OutcomeShelf preserves non-image file attachments and falls back when image decode fails", () => {
  const outcomes: TurnOutcome[] = [
    {
      id: "file:doc-1",
      kind: "file",
      attachment: {
        id: "doc-1",
        name: "report.pdf",
        mimeType: "application/pdf",
        kind: "text",
        size: 2048,
      },
    },
    {
      id: "image:bad-img",
      kind: "image",
      index: 0,
      attachment: {
        id: "bad-img",
        name: "broken.png",
        mimeType: "image/png",
        kind: "image",
        size: 512,
        data: PNG,
      },
    },
  ];

  render(
    <MessageAttachmentPreviewProvider>
      <OutcomeShelf outcomes={outcomes} />
    </MessageAttachmentPreviewProvider>,
  );

  assert.ok(screen.getByText("report.pdf"));
  const img = screen.getByAltText("broken.png");
  fireEvent.error(img);

  // Decode failure falls back to a visible attachment pill rather than disappearing.
  assert.ok(screen.getByText("broken.png"));
  assert.equal(screen.queryByAltText("broken.png"), null);
});
