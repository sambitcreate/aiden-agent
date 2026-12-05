// Byte goldens for aiden-generation-core's timeline port: `GenerationTimelineProjector` scripts
// (every published snapshot and every return value, as `JSON.stringify` bytes),
// `parseGenerationTimeline` accept/reject cases, `boundGenerationTimelineSteps` folds, and
// `safeToolDescriptor` / `safeToolIssueDetails` projections. Recaps that need parsers owned by
// other packages (ask_user_question, web_fetch extract, check_back time) are left out; the Rust
// parity tests cover their wiring with injected parsers.
// Read-only over the repo; writes rust/parity/fixtures/generation-core/timeline.json.
//
// Run from the repository root: node --import tsx rust/tools/ts-fixtures/generation-core/timeline.mjs

import { join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { generationCorePreflight } from "./lib/preflight.mjs";
import { repoRoot } from "../lib/preflight.mjs";
import { writeFixture } from "../lib/fixture.mjs";

generationCorePreflight();

const main = await import(pathToFileURL(join(repoRoot, "main/services/generation-timeline.ts")).href);
const shared = await import(pathToFileURL(join(repoRoot, "renderer/shared/generation-timeline.ts")).href);

/** At most this many published snapshots are stored whole; longer runs keep a sample. */
const MAX_PUBLISHED = 60;

function runScenario(scenario) {
  let now = scenario.clock.start;
  const published = [];
  const projector = new main.GenerationTimelineProjector(
    scenario.generationId,
    (timeline) => published.push(JSON.stringify(timeline)),
    () => (now += scenario.clock.step),
  );
  if (scenario.labels) projector.setToolLabels((name) => scenario.labels[name]);
  const results = [];
  for (const [op, ...args] of scenario.ops) {
    switch (op) {
      case "toolStarted":
        projector.toolStarted(args[0], args[1], args[2]);
        break;
      case "toolRunning":
        projector.toolRunning(args[0]);
        break;
      case "toolAwaitingApproval":
        projector.toolAwaitingApproval(args[0]);
        break;
      case "toolDetail":
        projector.toolDetail(args[0], args[1]);
        break;
      case "toolFinished":
        projector.toolFinished(args[0], args[1], args[2] ?? undefined, args[3] ?? undefined);
        break;
      case "thinkingStarted":
        projector.thinkingStarted();
        break;
      case "thinkingEnded":
        projector.thinkingEnded();
        break;
      case "beginAssistantMessage":
        results.push(JSON.stringify(projector.beginAssistantMessage()));
        break;
      case "stepCount":
        results.push(JSON.stringify(projector.stepCount()));
        break;
      case "reasoningDelta":
        projector.reasoningDelta(args[0], args[1]);
        break;
      case "reconcileReasoningSegments":
        projector.reconcileReasoningSegments(args[0], args[1], args[2]);
        break;
      case "rewindReasoningOffset":
        projector.rewindReasoningOffset(args[0]);
        break;
      case "compactionStarted":
        results.push(JSON.stringify(projector.compactionStarted()));
        break;
      case "compactionFinished":
        projector.compactionFinished(args[0], args[1], args[2] ?? undefined, args[3] ?? undefined);
        break;
      case "setContentOffset":
        projector.setContentOffset(args[0]);
        break;
      case "reconcileContentOffset": {
        const anchors = args[3]
          ? { ...args[3], toolOffsets: new Map(args[3].toolOffsets) }
          : undefined;
        projector.reconcileContentOffset(args[0], args[1], args[2], anchors);
        break;
      }
      case "rewindContentOffset":
        projector.rewindContentOffset(args[0]);
        break;
      case "publicToolCallId":
        results.push(JSON.stringify(projector.publicToolCallId(args[0]) ?? null));
        break;
      case "finish":
        results.push(JSON.stringify(projector.finish(args[0], args[1] ?? undefined)));
        break;
      case "snapshot":
        results.push(JSON.stringify(projector.snapshot()));
        break;
      default:
        throw new Error(`unknown op ${op}`);
    }
  }
  const whole = published.length <= MAX_PUBLISHED;
  // Long runs keep the byte length of every publish and the bytes of three of them.
  const sampleIndices = whole
    ? undefined
    : [...new Set([0, Math.floor(published.length / 2), published.length - 1])];
  return {
    name: scenario.name,
    generationId: scenario.generationId,
    clock: scenario.clock,
    ...(scenario.labels ? { labels: scenario.labels } : {}),
    ops: scenario.ops,
    publishedCount: published.length,
    ...(whole
      ? { published }
      : {
          publishedLengths: published.map((json) => json.length),
          publishedSample: sampleIndices.map((index) => ({ index, json: published[index] })),
        }),
    results,
  };
}

const lineChanges = (additions, deletions, extra = {}) => ({ kind: "file_line_changes", version: 1, additions, deletions, ...extra });

function longRun() {
  const ops = [];
  let reasoning = 0;
  const think = () => {
    ops.push(["thinkingStarted"]);
    const start = reasoning;
    reasoning += `thought ${start}. `.length;
    ops.push(["reasoningDelta", start, reasoning], ["thinkingEnded"]);
  };
  think();
  ops.push(["toolStarted", "edit", "edit_file", { path: "src/app.ts" }]);
  ops.push(["toolFinished", "edit", "completed", lineChanges(4, 1)]);
  think();
  ops.push(["toolStarted", "image", "display_image", { path: "previews/page.png" }], ["toolFinished", "image", "completed"]);
  think();
  ops.push(["toolStarted", "broken", "run_command", { description: "Run the tests" }], ["toolFinished", "broken", "failed"]);
  for (let round = 0; round < 150; round += 1) {
    think();
    ops.push(["toolStarted", `read-${round}`, "read_file", { path: `src/file-${round}.ts` }]);
    ops.push(["toolFinished", `read-${round}`, "completed"]);
  }
  think();
  ops.push(["toolStarted", "last", "grep", { pattern: "TODO" }], ["finish", "completed"]);
  return ops;
}

function writesBeforeEveryCall() {
  const ops = [];
  let content = "";
  for (let round = 0; round < 230; round += 1) {
    content += `Now reading file ${round}. `;
    ops.push(["setContentOffset", content.length]);
    ops.push(["toolStarted", `read-${round}`, "read_file", { path: `src/file-${round}.ts` }]);
    ops.push(["toolFinished", `read-${round}`, "completed"]);
  }
  ops.push(["finish", "completed"]);
  return ops;
}

function foldedNeverReturns() {
  const ops = [
    ["toolStarted", "slow", "read_file", { path: "src/slow.ts" }],
    ["toolRunning", "slow"],
    ["toolStarted", "write", "write_file", { path: "notes.md" }],
    ["toolFinished", "write", "completed"],
  ];
  for (let round = 0; round < 199; round += 1) {
    ops.push(["toolStarted", `edit-${round}`, "edit_file", { path: `src/file-${round}.ts` }]);
    ops.push(["toolFinished", `edit-${round}`, "completed"]);
  }
  ops.push(["toolFinished", "slow", "completed"], ["finish", "completed"]);
  return ops;
}

function mediaBoundaries() {
  const ops = [];
  for (const [id, name] of [["lead-one", "read_file"], ["first-image", "display_image"], ["lead-two", "read_file"], ["second-image", "share_image"]]) {
    ops.push(["toolStarted", id, name, {}], ["toolFinished", id, "completed"]);
  }
  for (let index = 0; index < 210; index += 1) {
    ops.push(["toolStarted", `failed-${index}`, "run_command", {}], ["toolFinished", `failed-${index}`, "failed"]);
  }
  ops.push(["finish", "completed"]);
  return ops;
}

const scenarios = [
  {
    name: "parallel calls finish out of order",
    generationId: "generation-1",
    clock: { start: 100, step: 1 },
    ops: [
      ["toolStarted", "call-a", "read_file", { path: "src/a.ts" }],
      ["toolStarted", "call-b", "grep", { path: "src", query: "secret-search-value" }],
      ["toolRunning", "call-a"],
      ["toolRunning", "call-b"],
      ["toolFinished", "call-b", "completed"],
      ["toolFinished", "call-a", "completed"],
      ["finish", "completed"],
    ],
  },
  {
    name: "approval and denial bind to the step",
    generationId: "generation-1",
    clock: { start: 1000, step: 7 },
    ops: [
      ["toolStarted", "call-a", "edit_file", { path: "renderer/app.tsx", old_string: "private-old-value", new_string: "private-new-value" }],
      ["toolAwaitingApproval", "call-a"],
      ["toolFinished", "call-a", "blocked"],
      ["snapshot"],
    ],
  },
  {
    name: "line changes, produced files and issues",
    generationId: "generation-lines",
    clock: { start: 5000, step: 3 },
    ops: [
      ["toolStarted", "edit", "edit_file", { path: "src/app.ts" }],
      ["toolFinished", "edit", "completed", lineChanges(12, 3)],
      ["toolStarted", "read", "read_file", { path: "src/app.ts" }],
      ["toolFinished", "read", "completed", lineChanges(99, 99)],
      ["toolStarted", "write", "write_file", { path: "out/report.txt" }],
      ["toolFinished", "write", "completed", lineChanges(1, 0, { producedFile: { relativePath: "out/report.txt", operation: "written", bytes: 12 } })],
      ["toolStarted", "mcp", "mcp_write", { path: "out/report.txt" }],
      ["toolFinished", "mcp", "completed", lineChanges(1, 0, { producedFile: { relativePath: "out/report.txt", operation: "written", bytes: 12 } })],
      ["toolStarted", "invalid", "write_file", { path: "invalid.ts" }],
      ["toolFinished", "invalid", "completed", { ...lineChanges(-1, 0), privateContent: "must not cross" }],
      ["toolStarted", "budget", "subagent", {}],
      ["toolFinished", "budget", "failed", { kind: "safe_tool_issue", version: 1, code: "subagent-budget-exhausted" }],
      ["toolStarted", "approval", "share_image", {}],
      ["toolFinished", "approval", "blocked", { kind: "safe_tool_issue", version: 1, code: "approval-background" }],
      ["toolStarted", "unknown-issue", "share_image", {}],
      ["toolFinished", "unknown-issue", "blocked", { kind: "safe_tool_issue", version: 1, code: "made-up" }],
      ["toolStarted", "form", "form_fill", { attachment_id: "private-document" }],
      ["toolFinished", "form", "completed", { filled: 3, alreadySatisfied: 2, needsReview: 1, failed: 2, notAttempted: 1, stoppedEarly: true }],
      ["toolStarted", "form-two", "form_fill", {}],
      ["toolFinished", "form-two", "completed", { filled: 1, needsReview: 2 }],
      ["toolStarted", "rec", "browser_recording_stop", {}],
      ["toolFinished", "rec", "completed", { recording: { id: "recording-0f1e2d3c-4b5a-4678-9abc-def012345678", mimeType: "video/mp4", durationMs: 12400, sizeBytes: 1048576 } }],
      ["toolStarted", "rec-path", "browser_recording_stop", {}],
      ["toolFinished", "rec-path", "completed", { recording: { id: "recording-0f1e2d3c-4b5a-4678-9abc-def012345678", mimeType: "video/mp4", durationMs: 12400, sizeBytes: 1048576, path: "/Users/me/rec.mp4" } }],
      ["toolStarted", "detail", "run_command", { description: "Install" }],
      ["toolRunning", "detail"],
      ["toolDetail", "detail", "3 of 9 packages"],
      ["toolRunning", "detail"],
      ["toolFinished", "detail", "completed"],
      ["finish", "completed"],
    ],
  },
  {
    name: "Stop marks exactly the steps it cancels",
    generationId: "generation-stop",
    clock: { start: 10, step: 10 },
    ops: [
      ["toolStarted", "done", "read_file", { path: "README.md" }],
      ["toolFinished", "done", "completed"],
      ["toolStarted", "earlier", "edit_file", { path: "a.ts" }],
      ["toolFinished", "earlier", "cancelled"],
      ["toolStarted", "ended", "run_command", { command: "private" }],
      ["toolRunning", "ended"],
      ["toolFinished", "ended", "cancelled", null, { stoppedByUser: true }],
      ["toolStarted", "swept", "grep", { pattern: "x" }],
      ["toolRunning", "swept"],
      ["toolStarted", "late", "list_dir", { path: "." }],
      ["toolFinished", "late", "completed", null, { stoppedByUser: true }],
      ["finish", "cancelled", "user_stop"],
      ["toolStarted", "after", "read_file", { path: "late.txt" }],
      ["finish", "completed"],
    ],
  },
  {
    name: "other cancellation origins never mark",
    generationId: "generation-other",
    clock: { start: 0, step: 0 },
    ops: [
      ["toolStarted", "swept", "grep", { pattern: "x" }],
      ["toolAwaitingApproval", "swept"],
      ["finish", "cancelled", "application_shutdown"],
    ],
  },
  {
    name: "failed generation sweeps live steps to failed",
    generationId: "generation-failed",
    clock: { start: 0, step: 2 },
    ops: [
      ["toolStarted", "swept", "grep", { pattern: "x" }],
      ["thinkingStarted"],
      ["finish", "failed"],
    ],
  },
  {
    name: "reasoning merges, spans and reconcile",
    generationId: "generation-1",
    clock: { start: 1000, step: 500 },
    ops: [
      ["stepCount"],
      ["thinkingStarted"],
      ["reasoningDelta", 0, 5],
      ["thinkingEnded"],
      ["thinkingStarted"],
      ["thinkingEnded"],
      ["toolStarted", "call-a", "read_file", {}],
      ["toolFinished", "call-a", "completed"],
      ["beginAssistantMessage"],
      ["thinkingStarted"],
      ["reasoningDelta", 7, 13],
      ["reasoningDelta", 13, 13],
      ["thinkingEnded"],
      ["reconcileReasoningSegments", 0, [{ start: 0, end: 5 }, { start: 7, end: 14 }], 14],
      ["thinkingStarted"],
      ["reasoningDelta", 14, 20],
      ["rewindReasoningOffset", 16],
      ["finish", "completed"],
    ],
  },
  {
    name: "ambiguous reconcile clears spans",
    generationId: "generation-1",
    clock: { start: 0, step: 1 },
    ops: [
      ["thinkingStarted"],
      ["reasoningDelta", 0, 5],
      ["thinkingEnded"],
      ["reconcileReasoningSegments", 0, [], 0],
      ["thinkingStarted"],
      ["reasoningDelta", 0, 3],
      ["rewindReasoningOffset", 0],
      ["snapshot"],
    ],
  },
  {
    name: "early toolcall_start upgrades and MCP labels",
    generationId: "generation-mcp",
    clock: { start: 100, step: 1 },
    labels: { github__create_issue: "GitHub/Create issue", noisy__tool: "  Line\none\u2028two\u0085  " },
    ops: [
      ["toolStarted", "call-a", "render_artifact", {}],
      ["toolStarted", "call-a", "render_artifact", { title: "Coverage", html: "<p>x</p>" }],
      ["toolStarted", "gh", "github__create_issue", {}],
      ["toolStarted", "gh", "github__create_issue", { title: "bug" }],
      ["toolStarted", "noisy", "noisy__tool", {}],
      ["toolStarted", "unknown", "other__unknown", {}],
      ["toolStarted", "weird", "weird name!!/with spaces", {}],
      ["toolRunning", "call-a"],
      ["toolFinished", "call-a", "completed"],
      ["toolStarted", "call-a", "render_artifact", { title: "Late" }],
      ["publicToolCallId", "gh"],
      ["publicToolCallId", "missing"],
      ["finish", "completed"],
    ],
  },
  {
    name: "content offsets anchor, reconcile and rewind",
    generationId: "generation-1",
    clock: { start: 0, step: 1 },
    ops: [
      ["setContentOffset", 7],
      ["toolStarted", "call-a", "read_file", { path: "a.ts" }],
      ["toolStarted", "call-b", "grep", { pattern: "export" }],
      ["setContentOffset", 15],
      ["thinkingStarted"],
      ["thinkingEnded"],
      ["toolStarted", "call-c", "subagent", {}],
      ["setContentOffset", 20],
      ["thinkingStarted"],
      ["thinkingEnded"],
      ["reconcileContentOffset", 10, "0123456789", "01234"],
      ["toolStarted", "after-terminal", "read_file", {}],
      ["setContentOffset", 30],
      ["toolStarted", "failed-attempt", "grep", {}],
      ["rewindContentOffset", 15],
      ["toolStarted", "retry", "edit_file", {}],
      ["setContentOffset", -1],
      ["setContentOffset", 1.5],
      ["snapshot"],
    ],
  },
  {
    name: "terminal Pi block order reanchors",
    generationId: "generation-1",
    clock: { start: 0, step: 1 },
    ops: [
      ["setContentOffset", 3],
      ["toolStarted", "call-a", "read_file", {}],
      ["setContentOffset", 6],
      ["thinkingStarted"],
      ["reconcileContentOffset", 0, "abcXYZ", "aXYZ", { stepStart: 0, textStart: 0, thinkingOffsets: [4], toolOffsets: [["call-a", 1]] }],
      ["snapshot"],
    ],
  },
  {
    name: "compaction milestones",
    generationId: "metrics",
    clock: { start: 100, step: 0 },
    ops: [
      ["compactionStarted"],
      ["compactionFinished", "pi-compaction-1", "completed", { engine: "vcc", durationMs: 400, tokensBefore: 25900, estimatedTokensAfter: 6758, summary: "PRIVATE" }],
      ["compactionStarted"],
      ["compactionFinished", "pi-compaction-2", "completed", { engine: "llm", durationMs: 1250, tokensBefore: 1000, estimatedTokensAfter: 10 }],
      ["compactionStarted"],
      ["compactionFinished", "pi-compaction-3", "completed", { engine: "other", durationMs: 1, tokensBefore: 1, estimatedTokensAfter: 1 }],
      ["compactionStarted"],
      ["compactionFinished", "pi-compaction-4", "failed"],
      ["compactionStarted"],
      ["compactionFinished", "pi-compaction-5", "cancelled", null, { stoppedByUser: true }],
      ["compactionStarted"],
      ["compactionFinished", "pi-compaction-6", "completed"],
      ["finish", "completed"],
    ],
  },
  { name: "long run with reasoning past the step limit", generationId: "generation-1", clock: { start: 0, step: 100 }, ops: longRun() },
  { name: "a line before every call past the step limit", generationId: "generation-1", clock: { start: 0, step: 1 }, ops: writesBeforeEveryCall() },
  { name: "a folded step never comes back", generationId: "generation-1", clock: { start: 0, step: 1 }, ops: foldedNeverReturns() },
  { name: "careful folding keeps media boundaries", generationId: "generation-images", clock: { start: 0, step: 1 }, ops: mediaBoundaries() },
];

const projections = scenarios.map(runScenario);

// parseGenerationTimeline: [input, contentLength, reasoningLength] -> JSON or null.
const base = JSON.parse(projections[0].results[projections[0].results.length - 1]);
const step0 = base.steps[0];
const thinking = { id: "think-1", order: 0, kind: "thinking", startedAt: 1, updatedAt: 2, finishedAt: 2, contentOffset: 0, reasoningStartOffset: 0, reasoningEndOffset: 4, durationMs: 1 };
const withSteps = (steps, extra = {}) => ({ ...base, steps, ...extra });
const parseInputs = [
  ["projected", base],
  ["unknown keys dropped", withSteps([{ ...step0, extraKey: 1, order: 0 }], { extra: "x" })],
  ["v1 legacy", { version: 1, generationId: "generation-1", status: "completed", startedAt: 100, finishedAt: 200, steps: [{ id: "tool-1", order: 0, kind: "tool", toolCallId: "call-1", toolName: "read_file", label: "Read file", status: "completed", startedAt: 100, updatedAt: 150, finishedAt: 150, target: "README.md" }] }],
  ["v1 thinking", { version: 1, generationId: "g", status: "completed", startedAt: 1, steps: [{ ...thinking, contentOffset: undefined, reasoningStartOffset: undefined, reasoningEndOffset: undefined }] }],
  ["v2 thinking", { version: 2, generationId: "g", status: "completed", startedAt: 1, steps: [{ id: "think-1", order: 0, kind: "thinking", startedAt: 100, updatedAt: 150, finishedAt: 150, durationMs: 50, contentOffset: 3 }] }],
  ["v2 reasoning offsets", { version: 2, generationId: "g", status: "completed", startedAt: 1, steps: [{ id: "think-1", order: 0, kind: "thinking", startedAt: 100, updatedAt: 150, reasoningStartOffset: 0, reasoningEndOffset: 2 }] }],
  ["v3 thinking", withSteps([thinking]), 0, 4],
  ["v3 thinking past reasoning", withSteps([thinking]), 0, 3],
  ["v3 thinking open with finish", withSteps([{ ...thinking, reasoningEndOffset: undefined }])],
  ["v3 thinking open running", withSteps([{ ...thinking, reasoningEndOffset: undefined, finishedAt: undefined }])],
  ["v3 thinking end without start", withSteps([{ ...thinking, reasoningStartOffset: undefined }])],
  ["v3 thinking end before start", withSteps([{ ...thinking, reasoningStartOffset: 3, reasoningEndOffset: 2 }])],
  ["v3 thinking negative duration", withSteps([{ ...thinking, durationMs: -1 }])],
  ["v3 thinking bad id", withSteps([{ ...thinking, id: "think-0" }])],
  ["v3 content past length", withSteps([{ ...step0, contentOffset: 5 }]), 4],
  ["v3 content within length", withSteps([{ ...step0, contentOffset: 4 }]), 4],
  ["v3 negative content", withSteps([{ ...step0, contentOffset: -1 }])],
  ["v3 missing content", withSteps([{ ...step0, contentOffset: undefined }])],
  ["v3 decreasing content", withSteps([{ ...step0, contentOffset: 5 }, { ...step0, id: "tool-2", toolCallId: "call-2", order: 1, contentOffset: 4 }])],
  ["absolute target", withSteps([{ ...step0, target: "/Users/person/private.txt" }])],
  ["home target", withSteps([{ ...step0, target: "~/x" }])],
  ["windows target", withSteps([{ ...step0, target: "C:\\x" }])],
  ["dotdot target", withSteps([{ ...step0, target: "a/../b" }])],
  ["long label", withSteps([{ ...step0, label: "x".repeat(121) }])],
  ["label 120", withSteps([{ ...step0, label: "x".repeat(120) }])],
  ["multi-line detail", withSteps([{ ...step0, detail: "multi\nline" }])],
  ["detail 121", withSteps([{ ...step0, detail: "y".repeat(121) }])],
  ["bad step id", withSteps([{ ...step0, id: "tool-01" }])],
  ["bad call id", withSteps([{ ...step0, toolCallId: "provider-call" }])],
  ["bad status", withSteps([{ ...step0, status: "done" }])],
  ["bad order", withSteps([{ ...step0, order: 1 }])],
  ["bad started", withSteps([{ ...step0, startedAt: -1 }])],
  ["edit line changes", withSteps([{ ...step0, toolName: "edit_file", label: "Edit file", lineChanges: { additions: 7, deletions: 2 } }])],
  ["line changes on read", withSteps([{ ...step0, lineChanges: { additions: 7, deletions: 2 } }])],
  ["negative line changes", withSteps([{ ...step0, toolName: "edit_file", lineChanges: { additions: -1, deletions: 2 } }])],
  ["line changes on failed", withSteps([{ ...step0, toolName: "edit_file", status: "failed", lineChanges: { additions: 1, deletions: 2 } }])],
  ["line changes on v2", withSteps([{ ...step0, toolName: "edit_file", contentOffset: undefined, lineChanges: { additions: 1, deletions: 2 } }], { version: 2 })],
  ["produced file", withSteps([{ ...step0, toolName: "write_file", producedFile: { relativePath: "out/report.txt", operation: "written", bytes: 12 } }])],
  ["produced file wrong op", withSteps([{ ...step0, toolName: "write_file", producedFile: { relativePath: "out/report.txt", operation: "edited", bytes: 12 } }])],
  ["produced file bad path", withSteps([{ ...step0, toolName: "write_file", producedFile: { relativePath: "a//b", operation: "written", bytes: 12 } }])],
  ["produced file failed", withSteps([{ ...step0, toolName: "write_file", status: "failed", producedFile: { relativePath: "a", operation: "written", bytes: 12 } }])],
  ["recording", withSteps([{ ...step0, toolName: "browser_recording_stop", recording: { id: "recording-0f1e2d3c-4b5a-4678-9abc-def012345678", mimeType: "video/webm", durationMs: 0, sizeBytes: 1 } }])],
  ["recording bad id", withSteps([{ ...step0, toolName: "browser_recording_stop", recording: { id: "../../etc/passwd", mimeType: "video/webm", durationMs: 0, sizeBytes: 1 } }])],
  ["recording wrong tool", withSteps([{ ...step0, recording: { id: "recording-0f1e2d3c-4b5a-4678-9abc-def012345678", mimeType: "video/webm", durationMs: 0, sizeBytes: 1 } }])],
  ["stopped by user", withSteps([{ ...step0, status: "cancelled", stoppedByUser: true }], { status: "cancelled", cancellationOrigin: "user_stop" })],
  ["stopped by user false", withSteps([{ ...step0, status: "cancelled", stoppedByUser: false }], { status: "cancelled" })],
  ["stopped by user on failed", withSteps([{ ...step0, status: "failed", stoppedByUser: true }])],
  ["bad cancellation origin", withSteps([step0], { status: "cancelled", cancellationOrigin: "renderer_lifecycle" })],
  ["origin on completed", withSteps([step0], { cancellationOrigin: "user_stop" })],
  ["claim check", withSteps([{ ...step0, status: "failed" }], { claimCheck: { kind: "unverified_success", stepIds: ["tool-1"] } })],
  ["claim check missing step", withSteps([step0], { claimCheck: { kind: "unverified_success", stepIds: ["tool-404"] } })],
  ["claim check duplicate", withSteps([{ ...step0, status: "blocked" }], { claimCheck: { kind: "unverified_success", stepIds: ["tool-1", "tool-1"] } })],
  ["claim check running", withSteps([{ ...step0, status: "failed" }], { status: "running", claimCheck: { kind: "unverified_success", stepIds: ["tool-1"] } })],
  ["generation id unsafe", withSteps([step0], { generationId: "a b" })],
  ["too many steps", withSteps(Array.from({ length: 201 }, (_, index) => ({ ...step0, id: `tool-${index + 1}`, toolCallId: `call-${index + 1}`, order: index })))],
  ["not an object", "timeline"],
  ["null", null],
];
const parses = parseInputs.map(([name, input, contentLength, reasoningLength]) => {
  const parsed = shared.parseGenerationTimeline(input, contentLength, reasoningLength);
  return {
    name,
    input: JSON.parse(JSON.stringify(input) ?? "null"),
    ...(contentLength === undefined ? {} : { contentLength }),
    ...(reasoningLength === undefined ? {} : { reasoningLength }),
    output: parsed === undefined ? null : JSON.stringify(parsed),
  };
});

// boundGenerationTimelineSteps with a small max, reusing one folds object across calls.
function boundCase(name, max, batches) {
  const folds = shared.emptyGenerationTimelineFolds();
  const outputs = batches.map((steps) => JSON.stringify(shared.boundGenerationTimelineSteps(steps, folds, max)));
  return { name, max, batches, outputs, dropped: [...folds.dropped], mergedInto: [...folds.mergedInto] };
}
const tool = (n, name, extra = {}) => ({ id: `tool-${n}`, order: 0, kind: "tool", toolCallId: `call-${n}`, toolName: name, label: name, status: "completed", startedAt: n, updatedAt: n, finishedAt: n, contentOffset: 0, ...extra });
const think = (n, extra = {}) => ({ id: `think-${n}`, order: 0, kind: "thinking", startedAt: n, updatedAt: n + 1, finishedAt: n + 1, contentOffset: 0, durationMs: 5, ...extra });
const ordered = (steps) => steps.map((step, order) => ({ ...step, order }));
const bounds = [
  boundCase("within limit", 5, [ordered([tool(1, "read_file"), think(1)])]),
  boundCase("routine first", 4, [ordered([tool(1, "edit_file"), tool(2, "read_file"), tool(3, "run_command", { status: "failed" }), tool(4, "grep"), tool(5, "display_image"), tool(6, "list_dir")])]),
  boundCase("thoughts join", 3, [ordered([think(1, { reasoningStartOffset: 0, reasoningEndOffset: 3 }), tool(1, "read_file"), think(2, { reasoningStartOffset: 3, reasoningEndOffset: 9 }), tool(2, "glob"), think(3), tool(3, "edit_file")])]),
  boundCase("running never folds", 2, [ordered([tool(1, "read_file", { status: "running", finishedAt: undefined }), tool(2, "read_file", { status: "pending", finishedAt: undefined }), tool(3, "read_file", { status: "awaiting_approval", finishedAt: undefined })])]),
  boundCase("folds remembered", 3, [
    ordered([tool(1, "read_file"), tool(2, "read_file"), tool(3, "edit_file"), tool(4, "edit_file")]),
    ordered([tool(1, "read_file"), tool(2, "read_file"), tool(3, "edit_file"), tool(4, "edit_file")]),
  ]),
  boundCase("open last thought keeps start", 2, [ordered([think(1, { reasoningStartOffset: 0, reasoningEndOffset: 2 }), tool(1, "read_file"), think(2, { reasoningStartOffset: 5, reasoningEndOffset: undefined, finishedAt: undefined })])]),
  boundCase("offsets keep text in place", 3, [ordered([tool(1, "read_file", { contentOffset: 0 }), tool(2, "read_file", { contentOffset: 5 }), tool(3, "render_ui", { contentOffset: 5 }), tool(4, "read_file", { contentOffset: 9 }), tool(5, "read_file", { contentOffset: 12 })])]),
  boundCase("subagent and recordings last", 1, [ordered([tool(1, "subagent"), tool(2, "browser_recording_stop", { recording: { id: "x" } }), tool(3, "read_file")])]),
];

// safeToolDescriptor over every case and a few argument shapes.
const descriptorCases = [
  ["read_file", { path: "src/index.ts" }], ["read_file", { filePath: "./a/./b//c.ts" }], ["read_file", { directory: "a\\b" }],
  ["read_file", { path: "/tmp/x" }], ["read_file", { path: "~/x" }], ["read_file", { path: "C:/x" }], ["read_file", { path: "../x" }],
  ["read_file", { path: `${"d/".repeat(200)}end` }], ["read_file", { path: " \u0001src\u007f/a.ts " }], ["read_file", null],
  ["list_dir", { path: "." }], ["glob", { pattern: "  src/**/*.ts\n\n" }], ["glob", { pattern: "x".repeat(400) }], ["glob", { pattern: 42 }],
  ["grep", { path: "services", pattern: "export (const|class)" }], ["write_file", { path: "out.txt", content: "SECRET" }],
  ["edit_file", { path: "a.ts" }], ["display_image", { path: "previews/page.png" }], ["render_artifact", { title: "Dependencies" }],
  ["render_ui", { title: "Q3 revenue", markup: "<Visual />" }], ["run_command", { command: "npm test" }],
  ["run_command", { command: "curl", description: "Fetch the release manifest" }],
  ["background_job", { action: "start", description: "Dev server", command: "npm run dev" }], ["background_job", { action: "stop" }],
  ["background_job", { action: "read" }], ["background_job", {}], ["follow_pull_request", { action: "stop" }],
  ["follow_pull_request", { action: "list" }], ["follow_pull_request", { action: "follow", url: "https://x" }],
  ["propose_goal", { objective: "Ship the release" }], ["check_back", { action: "list" }], ["check_back", { action: "cancel" }],
  ["check_back", { action: "set", note: "private" }], ["child_chats", { action: "start", chats: [{}] }],
  ["child_chats", { action: "start", chats: [{}, {}, {}] }], ["child_chats", { action: "send" }], ["child_chats", { action: "wait" }],
  ["child_chats", { action: "read" }], ["child_chats", { action: "stop" }], ["child_chats", {}], ["submit_result", { result: "x" }],
  ["share_image", { path: "/Users/person/Result.png" }], ["generate_image", { provider: "fal", model: "fal-ai/flux", prompt: "SECRET", aspectRatio: "16:9" }],
  ["generate_image", { prompt: "x", aspectRatio: "21:9" }], ["generate_image", { provider: "fal", model: "../secrets" }],
  ["generate_image", { provider: "fal", model: "a//b" }], ["generate_image", { provider: "fal", model: "a/" }],
  ["generate_image", { provider: "openrouter", model: "google/gemini-2.5-flash-image" }], ["generate_image", { provider: "replicate", model: "a".repeat(300) }],
  ["web_search", { query: "line one\nline two" }], ["schedule_task", { action: "create" }], ["computer_use", { action: "click" }],
  ["computer", { action: "type", text: "SECRET", intent: "Type the search terms" }], ["computer_shell", { command: "x", description: "Set up the project" }],
  ["form_fill", {}], ["vcc_recall", { query: "private" }], ["compact_context", {}], ["ask_user_question", {}], ["todo", {}],
  ["workspace_artifact", { operation: "create", title: "Plan" }], ["workspace_artifact", { operation: "list" }],
  ["workspace_artifact", { operation: "delete" }], ["workspace_artifact", { operation: "run", action: "build" }],
  ["workspace_artifact", { operation: "restore" }], ["workspace_artifact", { operation: "update", title: "Plan v2" }],
  ["device_list", {}], ["device_open", {}], ["device_screenshot", {}], ["device_close", {}], ["device_close", { shutdown: true }],
  ["delete_file", { path: "a.txt" }], ["move_file", { path: "b.txt" }], ["web_fetch", { url: "https://acme.example/pricing?token=secret" }],
  ["web_fetch", { url: "acme.example/docs" }], ["web_fetch", { url: "HTTP://User:Pass@Sub.Example.COM:8080/x" }], ["web_fetch", { url: "not a url" }],
  ["web_fetch", { url: "file:///etc/passwd" }], ["web_fetch", { url: "  https://xn--bcher-kva.example/  " }], ["web_fetch", { url: "https://bücher.example/" }],
  ["web_fetch", { url: "mailto:a@b.c" }], ["web_fetch", { url: "https://[::1]:8080/" }], ["web_fetch", { url: 7 }],
  ["agent_subagents", {}], ["agent_tool", {}], ["agent_context_rebuilt", {}], ["mcp__server.tool-name", {}], ["github__create_issue", {}],
  ["weird name!!/with spaces", {}], ["???", {}], ["", {}], ["Ünïcödé_tool", {}],
];
const descriptors = descriptorCases.map(([name, args]) => ({ name, args, output: JSON.stringify(main.safeToolDescriptor(name, args)) }));

const issueCases = [
  ["share_image", "blocked", { content: [{ type: "text", text: "Approval is unavailable while this response continues in the background. Return to the chat and retry the action." }] }],
  ["share_image", "blocked", { content: [{ type: "text", text: "Aiden could not present the approval request. Return to the chat and retry the action." }] }],
  ["run_command", "blocked", { content: [{ type: "image" }, { type: "text", text: "The action was cancelled before approval." }] }],
  ["run_command", "blocked", { content: [{ type: "text", text: "Something else" }] }],
  ["subagent", "failed", { content: [{ type: "text", text: "Subagent tree tokens budget exhausted (181,132 attempted; 128,000 allowed)." }] }],
  ["subagent", "failed", { content: [{ type: "text", text: "SUBAGENT GENERATION TREE x BUDGET EXHAUSTED" }] }],
  ["subagent", "failed", { content: [{ type: "text", text: "The subagent x capability request y cannot widen z" }] }],
  ["subagent", "failed", { content: [{ type: "text", text: "Invalid subagent capability request." }] }],
  ["subagent", "failed", { content: [{ type: "text", text: "Provider leaked /Users/alice/private" }] }],
  ["read_file", "failed", { content: [{ type: "text", text: "Subagent tree budget exhausted" }] }],
  ["subagent", "cancelled", { content: [{ type: "text", text: "Subagent tree budget exhausted" }] }],
  ["subagent", "failed", null],
  ["subagent", "failed", { content: "text" }],
];
const issues = issueCases.map(([name, status, result]) => ({
  name,
  status,
  result,
  output: JSON.stringify(main.safeToolIssueDetails(name, status, result) ?? null),
}));

const path = writeFixture("generation-core", "timeline.json", fileURLToPath(import.meta.url), {
  projections,
  parses,
  bounds,
  descriptors,
  issues,
});
console.log(`wrote ${path}`);
