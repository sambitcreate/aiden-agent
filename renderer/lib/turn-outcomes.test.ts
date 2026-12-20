import assert from "node:assert/strict";
import { describe, it } from "node:test";
import {
  deriveTurnOutcomes,
  extractFinalAnswer,
  normalizeWorkspaceRelativePath,
  resolveWorkingBubblePhase,
} from "./turn-outcomes";
import type { AgentStep, GenerationTimeline } from "../shared/generation-timeline";
import type { Attachment } from "./types";

function makeTimeline(steps: AgentStep[], extra?: Partial<GenerationTimeline>): GenerationTimeline {
  return {
    version: 3,
    generationId: "gen-1",
    status: "completed",
    startedAt: 1000,
    finishedAt: 5000,
    steps,
    ...extra,
  };
}

function makeToolStep(
  id: string,
  toolName: string,
  overrides?: Partial<Extract<AgentStep, { kind: "tool" }>>,
): Extract<AgentStep, { kind: "tool" }> {
  return {
    id,
    order: 1,
    kind: "tool",
    toolCallId: `call-${id.replace(/\D/gu, "") || "1"}`,
    toolName,
    label: toolName,
    status: "completed",
    startedAt: 1000,
    updatedAt: 2000,
    finishedAt: 2000,
    ...overrides,
  };
}

describe("normalizeWorkspaceRelativePath", () => {
  it("normalizes leading ./, backslashes, duplicate slashes, and trailing slashes", () => {
    assert.equal(normalizeWorkspaceRelativePath("./src\\a//b.ts"), "src/a/b.ts");
    assert.equal(normalizeWorkspaceRelativePath("renderer/styles.css/"), "renderer/styles.css");
    assert.equal(normalizeWorkspaceRelativePath("   "), undefined);
    assert.equal(normalizeWorkspaceRelativePath("./"), undefined);
  });
});

describe("deriveTurnOutcomes", () => {
  it("suppresses read-only exploration, thinking steps, and non-verification commands", () => {
    const timeline = makeTimeline([
      {
        id: "think-1",
        order: 0,
        kind: "thinking",
        startedAt: 1000,
        updatedAt: 1500,
        finishedAt: 1500,
      },
      makeToolStep("tool-1", "read_file", { target: "renderer/styles.css" }),
      makeToolStep("tool-2", "grep", { detail: "composer" }),
      makeToolStep("tool-3", "glob", { detail: "**/*.tsx" }),
      makeToolStep("tool-4", "list_dir", { target: "renderer" }),
      makeToolStep("tool-5", "run_command", { label: "Ran command", detail: "Check git status" }),
      makeToolStep("tool-6", "background_job", {
        label: "Start background job",
        detail: "dev server",
      }),
    ]);

    assert.deepEqual(deriveTurnOutcomes({ timeline }), []);
  });

  it("consolidates multiple file edits across normalized paths and ignores running/failed edits", () => {
    const timeline = makeTimeline([
      makeToolStep("tool-1", "edit_file", {
        target: "./renderer\\components//message-bubble.tsx",
        lineChanges: { additions: 30, deletions: 10 },
        producedFile: {
          relativePath: "renderer/components/message-bubble.tsx",
          operation: "edited",
          bytes: 4000,
        },
      }),
      makeToolStep("tool-2", "edit_file", {
        target: "./renderer/components/message-bubble.tsx",
        lineChanges: { additions: 12, deletions: 4 },
      }),
      makeToolStep("tool-3", "write_file", {
        target: "renderer/components/outcome-shelf.tsx",
        lineChanges: { additions: 80, deletions: -5 },
        producedFile: {
          relativePath: "renderer/components/outcome-shelf.tsx",
          operation: "written",
          bytes: 2200,
        },
      }),
      makeToolStep("tool-4", "write_file", {
        target: "renderer/components/in-flight.tsx",
        status: "running",
        finishedAt: undefined,
      }),
    ]);

    const outcomes = deriveTurnOutcomes({ timeline });
    assert.equal(outcomes.length, 1);
    assert.equal(outcomes[0]?.kind, "diff");
    if (outcomes[0]?.kind === "diff") {
      assert.equal(outcomes[0].files.length, 2);
      assert.equal(outcomes[0].files[0]?.path, "renderer/components/message-bubble.tsx");
      assert.equal(outcomes[0].files[0]?.additions, 42);
      assert.equal(outcomes[0].files[0]?.deletions, 14);
      assert.equal(outcomes[0].totalAdditions, 122);
      assert.equal(outcomes[0].totalDeletions, 14);
    }
  });

  it("orders issues first, then diff, images, artifacts, subagents, and collapsed checks", () => {
    const timeline = makeTimeline(
      [
        makeToolStep("tool-1", "run_command", {
          label: "Ran command",
          detail: "Run unit tests",
          startedAt: 1000,
          finishedAt: 3200,
        }),
        makeToolStep("tool-2", "run_command", {
          label: "Ran command",
          detail: "Run lint",
          startedAt: 3200,
          finishedAt: 4000,
        }),
        makeToolStep("tool-3", "edit_file", {
          target: "renderer/styles.css",
          lineChanges: { additions: 5, deletions: 2 },
        }),
        makeToolStep("tool-4", "workspace_artifact", {
          label: "Restore artifact",
          detail: "Architecture Map",
        }),
        makeToolStep("tool-5", "run_command", {
          label: "Ran command",
          detail: "Run e2e smoke",
          status: "failed",
        }),
      ],
      {
        claimCheck: { kind: "unverified_success", stepIds: ["tool-5"] },
      },
    );

    const attachments: Attachment[] = [
      {
        id: "img-1",
        name: "hero.png",
        mimeType: "image/png",
        size: 12000,
        kind: "image",
        url: "aiden-attachment:img-1",
      },
      {
        id: "doc-1",
        name: "notes.txt",
        mimeType: "text/plain",
        size: 100,
        kind: "text",
      },
    ];

    const outcomes = deriveTurnOutcomes({
      timeline,
      attachments,
      subagentReference: {
        version: 1,
        generationId: "gen-1",
        runIds: ["run-1", "run-2"],
        total: 2,
        completed: 2,
        failed: 0,
        timedOut: 0,
        interrupted: 0,
      },
    });

    assert.deepEqual(
      outcomes.map((o) => o.kind),
      ["issue", "diff", "image", "file", "artifact", "subagent", "check"],
    );
    const check = outcomes.find((o) => o.kind === "check");
    assert.equal(check?.kind, "check");
    if (check?.kind === "check") {
      assert.equal(check.count, 2);
      assert.equal(check.durationMs, 3000);
    }
  });

  it("records unexpected cancellations in issue.stepIds while ignoring user-stopped runs", () => {
    const stoppedTimeline = makeTimeline(
      [
        makeToolStep("tool-1", "run_command", {
          status: "cancelled",
          stoppedByUser: true,
        }),
      ],
      { status: "cancelled", cancellationOrigin: "user_stop" },
    );
    assert.deepEqual(deriveTurnOutcomes({ timeline: stoppedTimeline }), []);

    const detachedTimeline = makeTimeline(
      [makeToolStep("tool-2", "run_command", { status: "cancelled" })],
      { status: "cancelled" },
    );
    const outcomes = deriveTurnOutcomes({ timeline: detachedTimeline });
    assert.equal(outcomes[0]?.kind, "issue");
    if (outcomes[0]?.kind === "issue") {
      assert.deepEqual(outcomes[0].stepIds, ["tool-2"]);
    }
  });
});

describe("resolveWorkingBubblePhase", () => {
  it("coalesces tool calls into calm coarse phases without leaking raw tool names or counting failed edits", () => {
    const readingTimeline = makeTimeline(
      [makeToolStep("tool-1", "read_file", { status: "running", finishedAt: undefined })],
      { status: "running", finishedAt: undefined },
    );
    assert.equal(resolveWorkingBubblePhase(null, readingTimeline).label, "Reading files…");

    const editingTimeline = makeTimeline(
      [
        makeToolStep("tool-1", "edit_file", {
          target: "renderer/denied.css",
          status: "blocked",
        }),
        makeToolStep("tool-2", "edit_file", {
          target: "renderer/styles.css",
          status: "running",
          finishedAt: undefined,
        }),
      ],
      { status: "running", finishedAt: undefined },
    );
    const editPhase = resolveWorkingBubblePhase(null, editingTimeline);
    assert.equal(editPhase.label, "Making changes…");
    assert.equal(editPhase.counter, "1 file");

    const deviceTimeline = makeTimeline(
      [makeToolStep("tool-1", "device_list", { status: "running", finishedAt: undefined })],
      { status: "running", finishedAt: undefined },
    );
    assert.equal(resolveWorkingBubblePhase(null, deviceTimeline).label, "Working on it…");
  });

  it("surfaces approval waits from either activity or awaiting_approval step", () => {
    const fromActivity = resolveWorkingBubblePhase(
      { phase: "waiting", label: "Waiting on you", mark: "glance" },
      null,
    );
    assert.equal(fromActivity.label, "Waiting on your approval");
    assert.equal(fromActivity.tone, "warning");

    const fromStep = resolveWorkingBubblePhase(
      null,
      makeTimeline(
        [
          makeToolStep("tool-1", "run_command", {
            status: "awaiting_approval",
            finishedAt: undefined,
          }),
        ],
        { status: "running", finishedAt: undefined },
      ),
    );
    assert.equal(fromStep.label, "Waiting on your approval");
    assert.equal(fromStep.tone, "warning");
  });
});

describe("extractFinalAnswer", () => {
  it("keeps substantive pre-tool/pre-visual prose visible while suppressing brief filler", () => {
    const intro = "Here is the breakdown:\n- Root cause in cache invalidation\n- Stale index leak";
    const tail = "Updated the chart below.";
    const timeline = makeTimeline([
      makeToolStep("tool-1", "render_artifact", { contentOffset: intro.length }),
    ]);

    const extracted = extractFinalAnswer(`${intro}\n\n${tail}`, timeline, "", false);
    assert.ok(extracted.finalContent.includes("Root cause in cache invalidation"));
    assert.ok(extracted.finalContent.includes(tail));
    assert.deepEqual(extracted.suppressedNarration, []);
  });

  it("keeps streaming prefix monotonic across tick 1 and tick 2 when tail begins with whitespace", () => {
    const filler = "Let me check styles.css.";
    const timeline = makeTimeline([
      makeToolStep("tool-1", "read_file", { contentOffset: filler.length }),
    ]);

    const tick1 = extractFinalAnswer(`${filler}\n\n  Hello`, timeline, "", true);
    const tick2 = extractFinalAnswer(`${filler}\n\n  Hello world`, timeline, "", true);
    assert.equal(tick1.finalContent, "Hello");
    assert.equal(tick2.finalContent, "Hello world");
    assert.ok(
      tick2.finalContent.startsWith(tick1.finalContent),
      "tick 2 must remain a strict extension of tick 1 so StreamingMarkdownReveal never flashes blank",
    );
  });
});
