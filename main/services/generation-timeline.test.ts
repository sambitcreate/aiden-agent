import assert from "node:assert/strict";
import test from "node:test";
import {
  GenerationTimelineProjector,
  safeToolDescriptor,
  safeToolIssueDetails,
} from "./generation-timeline.js";
import { terminalAssistantThinkingSegments } from "./generation-runtime.js";
import { markMcpAgentTool, mcpToolActivityLabel } from "./mcp-tool-identity.js";
import { mcpAgentToolPresentation } from "./mcp-tool-result.js";
import { assistantPresentationRows } from "../../renderer/lib/assistant-message-presentation.js";
import { activityLineText } from "../../renderer/lib/agent-steps.js";
import {
  applyGenerationTimelineStep,
  isToolStep,
  parseGenerationTimeline,
  type AgentStep,
  type AgentToolStep,
  type GenerationTimeline,
} from "../../renderer/shared/generation-timeline.js";

function toolSteps(timeline: GenerationTimeline): AgentToolStep[] {
  return timeline.steps.filter(isToolStep);
}

test("codemode and nested raw call IDs project to distinct renderer-safe activity identities", () => {
  const projector = new GenerationTimelineProjector("generation-codemode", () => {});
  projector.toolStarted("private-script", "codemode", { code: "private script source" });
  projector.toolStarted("private-script/1", "read_file", { path: "README.md" });
  projector.toolFinished("private-script/1", "completed");
  projector.toolFinished("private-script", "completed");
  const timeline = projector.finish("completed");
  assert.deepEqual(
    toolSteps(timeline).map((step) => [step.id, step.toolCallId, step.toolName]),
    [
      ["tool-1", "call-1", "codemode"],
      ["tool-2", "call-2", "read_file"],
    ],
  );
  assert.ok(parseGenerationTimeline(timeline));
  assert.doesNotMatch(JSON.stringify(timeline), /private-script|private script source/u);
});

test("MCP tool steps carry the server/tool label while toolName and the wire shape stay unchanged", () => {
  const mcpTool = (serverName: string, tool: { name: string; title?: string }, name: string) =>
    markMcpAgentTool(
      { name, ...mcpAgentToolPresentation(serverName, tool) },
      { serverId: serverName, toolName: tool.name },
    );
  const tools = [
    mcpTool("GitHub", { name: "create_issue", title: "Create issue" }, "github__create_issue"),
    mcpTool("S".repeat(64), { name: "t".repeat(64) }, "long__tool"),
    // A host tool that happens to carry a label is not relabelled.
    { name: "read_file", label: "Raw host label" },
  ];
  const projector = new GenerationTimelineProjector("generation-mcp", () => {});
  projector.setToolLabels((toolName) => mcpToolActivityLabel(tools, toolName));
  // Early pending step (toolcall_start) and its later adoption both keep the label.
  projector.toolStarted("a", "github__create_issue", {});
  projector.toolStarted("a", "github__create_issue", { title: "bug" });
  projector.toolStarted("b", "long__tool", {});
  projector.toolStarted("c", "read_file", { path: "README.md" });
  projector.toolStarted("d", "other__unknown", {});
  for (const id of ["a", "b", "c", "d"]) projector.toolFinished(id, "completed");
  const timeline = projector.finish("completed");
  const steps = toolSteps(timeline);
  assert.deepEqual(
    steps.map((step) => [step.toolName, step.label]),
    [
      ["github__create_issue", "GitHub/Create issue"],
      ["long__tool", steps[1]!.label],
      ["read_file", "Read file"],
      ["other__unknown", "Other Unknown"],
    ],
  );
  assert.ok(steps[1]!.label.startsWith(`${"S".repeat(64)}/t`), steps[1]!.label);
  assert.ok(steps[1]!.label.length <= 120, "labels stay within the native clients' 120-unit limit");
  assert.ok(
    parseGenerationTimeline(timeline),
    "the relabelled timeline still parses on the shared contract",
  );
});

test("keeps tool order stable when parallel calls finish out of order", () => {
  let now = 100;
  const snapshots: GenerationTimeline[] = [];
  const projector = new GenerationTimelineProjector(
    "generation-1",
    (timeline) => snapshots.push(timeline),
    () => ++now,
  );

  projector.toolStarted("call-a", "read_file", { path: "src/a.ts" });
  projector.toolStarted("call-b", "grep", {
    path: "src",
    query: "secret-search-value",
  });
  projector.toolRunning("call-a");
  projector.toolRunning("call-b");
  projector.toolFinished("call-b", "completed");
  projector.toolFinished("call-a", "completed");

  const final = projector.finish("completed");
  assert.deepEqual(
    toolSteps(final).map((step) => [step.toolCallId, step.order, step.status]),
    [
      ["call-1", 0, "completed"],
      ["call-2", 1, "completed"],
    ],
  );
  assert.equal(snapshots[snapshots.length - 1]?.status, "completed");
});

test("binds approval and denial to the existing tool step", () => {
  const projector = new GenerationTimelineProjector("generation-1", () => {});
  projector.toolStarted("call-a", "edit_file", {
    path: "renderer/app.tsx",
    old_string: "private-old-value",
    new_string: "private-new-value",
  });
  projector.toolAwaitingApproval("call-a");
  projector.toolFinished("call-a", "blocked");

  assert.deepEqual(projector.snapshot().steps[0], {
    id: "tool-1",
    order: 0,
    kind: "tool",
    toolCallId: "call-1",
    toolName: "edit_file",
    label: "Edit file",
    status: "blocked",
    startedAt: projector.snapshot().steps[0]?.startedAt,
    updatedAt: projector.snapshot().steps[0]?.updatedAt,
    finishedAt: projector.snapshot().steps[0]?.finishedAt,
    contentOffset: 0,
    target: "renderer/app.tsx",
  });
});

test("projects only safe completed file line changes", () => {
  const projector = new GenerationTimelineProjector("generation-1", () => {});
  projector.toolStarted("edit", "edit_file", { path: "src/app.ts" });
  projector.toolFinished("edit", "completed", {
    kind: "file_line_changes",
    version: 1,
    additions: 12,
    deletions: 3,
  });
  projector.toolStarted("read", "read_file", { path: "src/app.ts" });
  projector.toolFinished("read", "completed", {
    kind: "file_line_changes",
    version: 1,
    additions: 99,
    deletions: 99,
  });
  projector.toolStarted("failed", "write_file", { path: "failed.ts" });
  projector.toolFinished("failed", "failed", {
    kind: "file_line_changes",
    version: 1,
    additions: 2,
    deletions: 1,
  });
  projector.toolStarted("invalid", "write_file", { path: "invalid.ts" });
  projector.toolFinished("invalid", "completed", {
    kind: "file_line_changes",
    version: 1,
    additions: -1,
    deletions: 0,
    privateContent: "must not cross the renderer boundary",
  });

  const [edit, read, failed, invalid] = toolSteps(projector.snapshot());
  assert.deepEqual(edit?.lineChanges, { additions: 12, deletions: 3 });
  assert.equal(read?.lineChanges, undefined);
  assert.equal(failed?.lineChanges, undefined);
  assert.equal(invalid?.lineChanges, undefined);
  assert.doesNotMatch(JSON.stringify(projector.snapshot()), /privateContent|must not cross/u);
});

test("projects only allowlisted actionable terminal tool issues", () => {
  const projector = new GenerationTimelineProjector("generation-1", () => {});
  projector.toolStarted("budget", "subagent", {});
  projector.toolFinished(
    "budget",
    "failed",
    safeToolIssueDetails("subagent", "failed", {
      content: [
        {
          type: "text",
          text: "Subagent tree tokens budget exhausted (181,132 attempted; 128,000 allowed). Start a new parent turn with narrower tasks.",
        },
      ],
    }),
  );
  projector.toolStarted("approval", "share_image", {});
  projector.toolFinished(
    "approval",
    "blocked",
    safeToolIssueDetails("share_image", "blocked", {
      content: [
        {
          type: "text",
          text: "Approval is unavailable while this response continues in the background. Return to the chat and retry the action.",
        },
      ],
    }),
  );
  projector.toolStarted("private", "subagent", {});
  projector.toolFinished(
    "private",
    "failed",
    safeToolIssueDetails("subagent", "failed", {
      content: [{ type: "text", text: "Provider leaked /Users/alice/private and secret-token" }],
    }),
  );

  const [budget, approval, privateFailure] = toolSteps(projector.snapshot());
  assert.equal(budget?.detail, "budget exhausted; start a new parent turn with narrower tasks");
  assert.equal(
    approval?.detail,
    "approval unavailable while the response continues in the background",
  );
  assert.equal(privateFailure?.detail, undefined);
  assert.doesNotMatch(JSON.stringify(projector.snapshot()), /alice|secret-token/u);
});

test("does not expose raw command, search, content, or absolute path arguments", () => {
  const snapshots: GenerationTimeline[] = [];
  const projector = new GenerationTimelineProjector("generation-1", (timeline) =>
    snapshots.push(timeline),
  );

  projector.toolStarted("command", "run_command", {
    command: "echo SUPER_SECRET_TOKEN",
  });
  projector.toolStarted("search", "grep", {
    path: "/Users/person/private",
    query: "SUPER_SECRET_QUERY",
  });
  projector.toolStarted("write", "write_file", {
    path: "../outside.txt",
    content: "SUPER_SECRET_CONTENT",
  });

  const serialized = JSON.stringify(snapshots);
  assert.equal(serialized.includes("SUPER_SECRET"), false);
  assert.equal(serialized.includes("/Users/person"), false);
  assert.equal(serialized.includes("../outside"), false);
});

test("labels a workspace artifact restore as a restore, not an update", () => {
  assert.deepEqual(
    safeToolDescriptor("workspace_artifact", { operation: "restore", id: "art1", revision: 2 }),
    {
      label: "Restore artifact",
    },
  );
  assert.equal(
    safeToolDescriptor("workspace_artifact", { operation: "update", id: "art1" }).label,
    "Update artifact",
  );
});

test("projects display_image as a safe relative GUI artifact action", () => {
  assert.deepEqual(safeToolDescriptor("display_image", { path: "previews/page.png" }), {
    label: "Display image",
    target: "previews/page.png",
  });
  assert.deepEqual(safeToolDescriptor("render_artifact", { title: "Dependencies" }), {
    label: "Render artifact",
    detail: "Dependencies",
  });
  assert.deepEqual(safeToolDescriptor("render_ui", { title: "Q3 revenue", markup: "<Visual />" }), {
    label: "Draw visual",
    detail: "Q3 revenue",
  });
  assert.deepEqual(safeToolDescriptor("display_image", { path: "/private/page.png" }), {
    label: "Display image",
    target: undefined,
  });
});

test("projects a Bot computer step with its intent, never typed text or the command", () => {
  assert.deepEqual(
    safeToolDescriptor("computer", {
      action: "type",
      text: "SECRET TEXT",
      intent: "Type the search terms",
    }),
    {
      label: "Use its computer",
      detail: "Type the search terms",
    },
  );
  assert.deepEqual(
    safeToolDescriptor("computer_shell", {
      command: "export TOKEN=SECRET",
      description: "Set up the project",
    }),
    {
      label: "Run command in its computer",
      detail: "Set up the project",
    },
  );
});

test("projects generate_image with only its model and a known aspect ratio, never the prompt", () => {
  const descriptor = safeToolDescriptor("generate_image", {
    provider: "fal",
    model: "fal-ai/flux",
    prompt: "SECRET PROMPT",
    aspectRatio: "16:9",
  });
  assert.deepEqual(descriptor, {
    label: "Generate image",
    target: "fal/fal-ai/flux",
    detail: "16:9",
  });
  assert.equal(JSON.stringify(descriptor).includes("SECRET"), false);
  assert.deepEqual(safeToolDescriptor("generate_image", { prompt: "x", aspectRatio: "21:9" }), {
    label: "Generate image",
    target: undefined,
    detail: undefined,
  });
  // Only known providers and plain model ids become targets.
  for (const [provider, model] of [
    ["openai", "dall-e-3"],
    ["fal", "../secrets"],
    ["fal", "fal-ai/flux prompt text"],
    ["fal", "/abs"],
    ["replicate", "a".repeat(300)],
    ["openrouter", 42],
  ]) {
    assert.equal(
      safeToolDescriptor("generate_image", { provider, model }).target,
      undefined,
      `${provider}/${model}`,
    );
  }
  assert.equal(
    safeToolDescriptor("generate_image", {
      provider: "openrouter",
      model: "google/gemini-2.5-flash-image",
    }).target,
    "openrouter/google/gemini-2.5-flash-image",
  );
});

test("terminal cancellation settles active steps", () => {
  const projector = new GenerationTimelineProjector("generation-1", () => {});
  projector.toolStarted("call-a", "read_file", { path: "README.md" });
  projector.toolRunning("call-a");

  const final = projector.finish("cancelled", "user_stop");
  assert.equal(final.status, "cancelled");
  assert.equal(final.cancellationOrigin, "user_stop");
  assert.deepEqual(parseGenerationTimeline(JSON.parse(JSON.stringify(final))), final);
  assert.equal(
    parseGenerationTimeline({
      ...final,
      cancellationOrigin: "renderer_lifecycle",
    }),
    undefined,
  );
  assert.equal(parseGenerationTimeline({ ...final, status: "completed" }), undefined);
  assert.equal(toolSteps(final)[0]?.status, "cancelled");
  assert.equal(typeof final.finishedAt, "number");
  assert.equal(typeof final.steps[0]?.finishedAt, "number");
});

test("explicit tool cancellation remains cancelled at generation settlement", () => {
  const projector = new GenerationTimelineProjector("generation-1", () => {});
  projector.toolStarted("provider-call-id", "run_command", {
    command: "long private command",
  });
  projector.toolRunning("provider-call-id");
  projector.toolFinished("provider-call-id", "cancelled");

  const final = projector.finish("cancelled");
  assert.equal(toolSteps(final)[0]?.status, "cancelled");
});

test("Stop marks exactly the steps it cancels, and the mark survives a reload", () => {
  const projector = new GenerationTimelineProjector("generation-stop", () => {});
  projector.toolStarted("done", "read_file", { path: "README.md" });
  projector.toolFinished("done", "completed");
  // Cancelled earlier for another reason: no mark, even after a later Stop.
  projector.toolStarted("earlier", "edit_file", { path: "a.ts" });
  projector.toolFinished("earlier", "cancelled");
  // The tool that ended after the person pressed Stop.
  projector.toolStarted("ended", "run_command", { command: "private" });
  projector.toolRunning("ended");
  projector.toolFinished("ended", "cancelled", undefined, { stoppedByUser: true });
  // Still running when the generation settles: swept by the Stop.
  projector.toolStarted("swept", "grep", { pattern: "x" });
  projector.toolRunning("swept");
  // A completed call is never marked, whatever the caller says.
  projector.toolStarted("late", "list_dir", { path: "." });
  projector.toolFinished("late", "completed", undefined, { stoppedByUser: true });

  const final = projector.finish("cancelled", "user_stop");
  const marks = toolSteps(final).map((step) => [step.toolName, step.status, step.stoppedByUser]);
  assert.deepEqual(marks, [
    ["read_file", "completed", undefined],
    ["edit_file", "cancelled", undefined],
    ["run_command", "cancelled", true],
    ["grep", "cancelled", true],
    ["list_dir", "completed", undefined],
  ]);
  const reloaded = parseGenerationTimeline(JSON.parse(JSON.stringify(final)));
  assert.deepEqual(reloaded, final);
});

test("cancellations from any other origin, or none, never carry the Stop mark", () => {
  for (const origin of [
    undefined,
    "application_shutdown",
    "chat_deletion",
    "scheduled_task_cancel",
  ] as const) {
    const projector = new GenerationTimelineProjector("generation-other", () => {});
    projector.toolStarted("swept", "grep", { pattern: "x" });
    projector.toolRunning("swept");
    const final = projector.finish("cancelled", origin);
    assert.equal(toolSteps(final)[0]?.status, "cancelled", String(origin));
    assert.equal(toolSteps(final)[0]?.stoppedByUser, undefined, String(origin));
  }
  const failed = new GenerationTimelineProjector("generation-failed", () => {});
  failed.toolStarted("swept", "grep", { pattern: "x" });
  assert.equal(toolSteps(failed.finish("failed"))[0]?.stoppedByUser, undefined);
});

test("a stored Stop mark is accepted only on a cancelled current-version step", () => {
  const projector = new GenerationTimelineProjector("generation-stored", () => {});
  projector.toolStarted("swept", "grep", { pattern: "x" });
  const final = JSON.parse(JSON.stringify(projector.finish("cancelled", "user_stop")));
  const parsed = parseGenerationTimeline(final);
  assert.ok(parsed);
  assert.equal(toolSteps(parsed)[0]?.stoppedByUser, true);
  const withStep = (patch: Record<string, unknown>, version = final.version) => ({
    ...final,
    version,
    steps: [{ ...final.steps[0], ...patch }],
  });
  assert.equal(parseGenerationTimeline(withStep({ status: "failed" })), undefined);
  assert.equal(parseGenerationTimeline(withStep({ stoppedByUser: false })), undefined);
  assert.equal(parseGenerationTimeline(withStep({ stoppedByUser: "yes" })), undefined);
  assert.equal(parseGenerationTimeline(withStep({}, 2)), undefined);
  const unmarked = parseGenerationTimeline(withStep({ stoppedByUser: undefined }));
  assert.equal(unmarked && toolSteps(unmarked)[0]?.stoppedByUser, undefined);
});

test("terminal steps and timelines ignore replayed lifecycle events", () => {
  const projector = new GenerationTimelineProjector("generation-1", () => {});
  projector.toolStarted("provider-call-id", "read_file", { path: "README.md" });
  projector.toolRunning("provider-call-id");
  projector.toolFinished("provider-call-id", "completed");
  projector.toolRunning("provider-call-id");
  projector.toolFinished("provider-call-id", "failed");
  projector.finish("completed");
  projector.toolStarted("late-call-id", "read_file", { path: "late.txt" });

  const final = projector.snapshot();
  assert.equal(final.steps.length, 1);
  assert.equal(toolSteps(final)[0]?.status, "completed");
});

test("provider call ids never cross the safe timeline boundary", () => {
  const projector = new GenerationTimelineProjector("generation-1", () => {});
  const hostileId = `provider-private-${"x".repeat(1_000)}`;
  projector.toolStarted(hostileId, "read_file", { path: "README.md" });

  const serialized = JSON.stringify(projector.snapshot());
  assert.equal(serialized.includes("provider-private"), false);
  assert.equal(projector.publicToolCallId(hostileId), "call-1");
});

test("safe tool descriptors retain only relative targets", () => {
  assert.deepEqual(safeToolDescriptor("read_file", { path: "src/index.ts" }), {
    label: "Read file",
    target: "src/index.ts",
  });
  assert.deepEqual(safeToolDescriptor("run_command", { command: "npm test" }), {
    label: "Run command",
    detail: undefined,
  });
  assert.deepEqual(safeToolDescriptor("share_image", { path: "/Users/person/Result.png" }), {
    label: "Share image",
    target: undefined,
  });
  assert.deepEqual(safeToolDescriptor("read_file", { path: "/tmp/private.txt" }), {
    label: "Read file",
    target: undefined,
  });
});

test("device tool rows name the simulator action and never keep the device ids", () => {
  const args = { hostId: "local", deviceId: "5A1E2E00-0000-4000-8000-00000000E2E0" };
  assert.deepEqual(safeToolDescriptor("device_list", {}), { label: "List simulators" });
  assert.deepEqual(safeToolDescriptor("device_open", args), { label: "Open simulator" });
  assert.deepEqual(safeToolDescriptor("device_screenshot", args), {
    label: "Screenshot simulator",
  });
  assert.deepEqual(safeToolDescriptor("device_close", args), { label: "Close simulator" });
  assert.deepEqual(safeToolDescriptor("device_close", { ...args, shutdown: true }), {
    label: "Shut down simulator",
  });
});

test("a command's detail is the model's description, never the command", () => {
  assert.deepEqual(
    safeToolDescriptor("run_command", {
      command: "curl -H 'Authorization: SUPER_SECRET' https://example.com",
      description: "Fetch the release manifest",
    }),
    { label: "Run command", detail: "Fetch the release manifest" },
  );
});

test("displayable details survive while unsafe ones are collapsed or dropped", () => {
  assert.equal(
    safeToolDescriptor("grep", {
      path: "services",
      pattern: "export (const|class)",
    }).detail,
    "export (const|class)",
  );
  assert.equal(safeToolDescriptor("glob", { pattern: "  src/**/*.ts\n\n" }).detail, "src/**/*.ts");
  assert.equal(
    safeToolDescriptor("web_search", { query: "line one\nline two" }).detail,
    "line one line two",
  );
  assert.equal(safeToolDescriptor("glob", { pattern: "   " }).detail, undefined);
  assert.equal(safeToolDescriptor("glob", { pattern: 42 }).detail, undefined);
  assert.equal(safeToolDescriptor("glob", { pattern: "x".repeat(400) }).detail?.length, 120);
});

test("consecutive reasoning blocks merge into one timed stretch", () => {
  let now = 1_000;
  const projector = new GenerationTimelineProjector(
    "generation-1",
    () => {},
    () => (now += 500),
  );

  projector.thinkingStarted();
  projector.thinkingEnded();
  projector.thinkingStarted();
  projector.thinkingEnded();
  projector.toolStarted("call-a", "read_file", { path: "README.md" });
  projector.toolFinished("call-a", "completed");
  projector.thinkingStarted();

  const final = projector.finish("completed");
  assert.deepEqual(
    final.steps.map((step) => [step.id, step.kind]),
    [
      ["think-1", "thinking"],
      ["tool-1", "tool"],
      ["think-2", "thinking"],
    ],
  );
  const [merged, , trailing] = final.steps;
  assert.equal(merged?.kind === "thinking" && merged.durationMs, 1_000);
  // finish() settles reasoning that was still open when the turn ended.
  assert.equal(trailing?.kind === "thinking" && trailing.durationMs, 500);
  assert.equal(typeof trailing?.finishedAt, "number");
});

test("readable reasoning spans remain ordered across tools and reconcile to terminal content", () => {
  const snapshots: GenerationTimeline[] = [];
  const projector = new GenerationTimelineProjector("generation-1", (value) =>
    snapshots.push(value),
  );
  const firstStep = projector.stepCount();
  projector.thinkingStarted();
  projector.reasoningDelta(0, 5);
  projector.thinkingEnded();
  projector.toolStarted("call-a", "read_file", {});
  projector.toolFinished("call-a", "completed");
  projector.thinkingStarted();
  projector.reasoningDelta(7, 13);
  projector.thinkingEnded();
  projector.reconcileReasoningSegments(
    firstStep,
    [
      { start: 0, end: 5 },
      { start: 7, end: 14 },
    ],
    14,
  );
  const final = projector.finish("completed");
  const thoughts = final.steps.filter((step) => step.kind === "thinking");
  assert.deepEqual(
    thoughts.map((step) => [step.reasoningStartOffset, step.reasoningEndOffset]),
    [
      [0, 5],
      [7, 14],
    ],
  );
  assert.deepEqual(parseGenerationTimeline(final, 0, 14), final);
  assert.equal(parseGenerationTimeline(final, 0, 13), undefined);
  assert.ok(
    snapshots.some(
      (snapshot) =>
        snapshot.steps[2]?.kind === "thinking" && snapshot.steps[2].reasoningEndOffset === 14,
    ),
  );
});

test("redacted Pi thinking between readable blocks keeps one chronological span", () => {
  const projector = new GenerationTimelineProjector("generation-1", () => {});
  const firstStep = projector.stepCount();
  projector.thinkingStarted();
  projector.reasoningDelta(0, 13);
  projector.thinkingEnded();
  projector.thinkingStarted();
  projector.reasoningDelta(15, 29);
  projector.thinkingEnded();
  const segments = terminalAssistantThinkingSegments({
    role: "assistant",
    content: [
      { type: "thinking", thinking: "visible first" },
      { type: "thinking", thinking: "private", redacted: true },
      { type: "thinking", thinking: "visible second" },
    ],
  });
  assert.ok(segments);
  projector.reconcileReasoningSegments(firstStep, segments, 29);
  const thought = projector.finish("completed").steps[0];
  assert.equal(thought?.kind === "thinking" && thought.reasoningStartOffset, 0);
  assert.equal(thought?.kind === "thinking" && thought.reasoningEndOffset, 29);
});

test("ambiguous terminal thinking and retry remove stale public spans", () => {
  const projector = new GenerationTimelineProjector("generation-1", () => {});
  projector.thinkingStarted();
  projector.reasoningDelta(0, 5);
  projector.thinkingEnded();
  projector.reconcileReasoningSegments(0, [], 0);
  assert.equal(
    projector.snapshot().steps.find((step) => step.kind === "thinking")?.reasoningStartOffset,
    undefined,
  );
  projector.thinkingStarted();
  projector.reasoningDelta(0, 3);
  projector.rewindReasoningOffset(0);
  assert.equal(
    projector.snapshot().steps.find((step) => step.kind === "thinking")?.reasoningStartOffset,
    undefined,
  );
});

test("a reopened merged thinking step reads open again on the live timeline", () => {
  let now = 1_000;
  const snapshots: GenerationTimeline[] = [];
  const projector = new GenerationTimelineProjector(
    "generation-1",
    (timeline) => snapshots.push(timeline),
    () => (now += 500),
  );

  projector.thinkingStarted();
  projector.thinkingEnded();
  const settled = snapshots[snapshots.length - 1];
  const settledStep = settled?.steps[0];
  assert.equal(settledStep?.kind === "thinking" && settledStep.finishedAt, 2_500);
  assert.equal(settledStep?.kind === "thinking" && settledStep.durationMs, 500);

  projector.thinkingStarted();
  const reopened = snapshots[snapshots.length - 1];
  assert.equal(reopened?.steps.length, 1);
  assert.equal(reopened?.steps[0]?.finishedAt, undefined);

  projector.thinkingEnded();
  const final = projector.finish("completed");
  const finalStep = final.steps[0];
  assert.equal(finalStep?.kind === "thinking" && finalStep.finishedAt, 3_500);
  assert.equal(finalStep?.kind === "thinking" && finalStep.durationMs, 1_000);
});

test("an early toolcall_start step upgrades instead of duplicating", () => {
  let now = 100;
  const projector = new GenerationTimelineProjector(
    "generation-1",
    () => {},
    () => ++now,
  );

  // toolcall_start fires before arguments resolve, so args are empty.
  projector.toolStarted("call-a", "render_artifact", {});
  const early = projector.snapshot();
  assert.equal(early.steps.length, 1);
  assert.equal(toolSteps(early)[0]?.status, "pending");
  assert.equal(toolSteps(early)[0]?.detail, undefined);

  // beforeToolCall / tool_execution_start repeat the id with real args.
  projector.toolStarted("call-a", "render_artifact", { title: "Coverage", html: "<p>x</p>" });
  projector.toolRunning("call-a");
  projector.toolFinished("call-a", "completed");

  const final = projector.finish("completed");
  const steps = toolSteps(final);
  assert.equal(steps.length, 1);
  assert.equal(steps[0]?.status, "completed");
  assert.equal(steps[0]?.label, "Render artifact");
  assert.equal(steps[0]?.detail, "Coverage");
  // The raw HTML argument never crosses the timeline boundary.
  assert.equal(JSON.stringify(final).includes("<p>x</p>"), false);
});

test("terminal tool steps ignore late repeated toolStarted calls", () => {
  const projector = new GenerationTimelineProjector("generation-1", () => {});
  projector.toolStarted("call-a", "read_file", { path: "README.md" });
  projector.toolFinished("call-a", "failed");
  projector.toolStarted("call-a", "read_file", { path: "secret-path" });

  const final = projector.finish("completed");
  const steps = toolSteps(final);
  assert.equal(steps.length, 1);
  assert.equal(steps[0]?.status, "failed");
  assert.equal(steps[0]?.target, "README.md");
});

test("reasoning steps replay only from the current version", () => {
  const projector = new GenerationTimelineProjector(
    "generation-1",
    () => {},
    () => 100,
  );
  projector.thinkingStarted();
  projector.thinkingEnded();
  projector.toolStarted("call-a", "grep", { path: "src", pattern: "export" });
  projector.toolFinished("call-a", "completed");
  const final = projector.finish("completed");
  const stored = JSON.parse(JSON.stringify(final)) as Record<string, unknown>;

  assert.deepEqual(parseGenerationTimeline(stored), final);
  // Version 1 predates reasoning steps, so one appearing there is untrusted data.
  assert.equal(parseGenerationTimeline({ ...stored, version: 1 }), undefined);
  assert.equal(
    parseGenerationTimeline({
      ...final,
      steps: [{ ...final.steps[1], order: 0, detail: "multi\nline" }],
    }),
    undefined,
  );
});

test("anchors activity to assistant text and groups parallel calls at one boundary", () => {
  const projector = new GenerationTimelineProjector("generation-1", () => {});
  projector.setContentOffset(7);
  projector.toolStarted("call-a", "read_file", { path: "a.ts" });
  projector.toolStarted("call-b", "grep", { pattern: "export" });
  projector.setContentOffset(15);
  projector.thinkingStarted();
  projector.thinkingEnded();
  projector.toolStarted("call-c", "subagent", {});

  assert.deepEqual(
    projector.snapshot().steps.map((step) => step.contentOffset),
    [7, 7, 15, 15],
  );
});

test("terminal reconciliation and retry rewind keep future offsets monotonic", () => {
  const snapshots: GenerationTimeline[] = [];
  const projector = new GenerationTimelineProjector("generation-1", (timeline) =>
    snapshots.push(timeline),
  );
  projector.setContentOffset(20);
  projector.thinkingStarted();
  projector.thinkingEnded();
  projector.reconcileContentOffset(10, "0123456789", "01234");
  projector.toolStarted("after-terminal", "read_file", {});
  projector.setContentOffset(30);
  projector.toolStarted("failed-attempt", "grep", {});
  projector.rewindContentOffset(15);
  projector.toolStarted("retry", "edit_file", {});

  assert.deepEqual(
    projector.snapshot().steps.map((step) => step.contentOffset),
    [15, 15, 15, 15],
  );
  assert.ok(snapshots.length > 0);
});

test("terminal Pi block order reanchors tools after rewritten text", () => {
  const projector = new GenerationTimelineProjector("generation-1", () => {});
  projector.setContentOffset(3);
  projector.toolStarted("call-a", "read_file", {});
  projector.setContentOffset(6);
  projector.thinkingStarted();
  projector.reconcileContentOffset(0, "abcXYZ", "aXYZ", {
    stepStart: 0,
    textStart: 0,
    thinkingOffsets: [4],
    toolOffsets: new Map([["call-a", 1]]),
  });
  assert.deepEqual(
    projector.snapshot().steps.map((step) => step.contentOffset),
    [1, 4],
  );
});

test("version 1 timelines replay without pretending to have presentation offsets", () => {
  const legacy = {
    version: 1,
    generationId: "generation-1",
    status: "completed",
    startedAt: 100,
    finishedAt: 200,
    steps: [
      {
        id: "tool-1",
        order: 0,
        kind: "tool",
        toolCallId: "call-1",
        toolName: "read_file",
        label: "Read file",
        status: "completed",
        startedAt: 100,
        updatedAt: 150,
        finishedAt: 150,
        target: "README.md",
      },
    ],
  };

  const parsed = parseGenerationTimeline(legacy);
  assert.equal(parsed?.version, 1);
  assert.equal(parsed?.steps.length, 1);
  assert.equal(toolSteps(parsed as GenerationTimeline)[0]?.target, "README.md");
});

test("version 2 reasoning timelines replay without presentation offsets", () => {
  const legacy = {
    version: 2,
    generationId: "generation-1",
    status: "completed",
    startedAt: 100,
    finishedAt: 200,
    steps: [
      {
        id: "think-1",
        order: 0,
        kind: "thinking",
        startedAt: 100,
        updatedAt: 150,
        finishedAt: 150,
        durationMs: 50,
      },
    ],
  };
  const parsed = parseGenerationTimeline(legacy);
  assert.equal(parsed?.version, 2);
  assert.equal(parsed?.steps[0]?.contentOffset, undefined);
  assert.equal(
    parseGenerationTimeline({
      ...legacy,
      steps: [{ ...legacy.steps[0], reasoningStartOffset: 0, reasoningEndOffset: 2 }],
    }),
    undefined,
  );
});

test("compaction is a renderer-safe bounded activity milestone", () => {
  let now = 100;
  const projector = new GenerationTimelineProjector(
    "generation-1",
    () => {},
    () => now,
  );

  const id = projector.compactionStarted();
  now = 180;
  projector.compactionFinished(id, "completed");

  const [step] = toolSteps(projector.snapshot());
  assert.equal(step?.toolName, "compact_context");
  assert.equal(step?.label, "Compact context");
  assert.equal(step?.status, "completed");
  assert.equal(step?.detail, undefined);
  assert.equal(step?.target, undefined);
});

test("validates persisted timelines and rejects unsafe replay data", () => {
  const projector = new GenerationTimelineProjector(
    "generation-1",
    () => {},
    () => 100,
  );
  projector.toolStarted("provider-call", "read_file", { path: "src/index.ts" });
  projector.toolFinished("provider-call", "completed");
  const final = projector.finish("completed");

  assert.deepEqual(parseGenerationTimeline(JSON.parse(JSON.stringify(final))), final);
  const editable = {
    ...final,
    steps: [
      {
        ...final.steps[0],
        toolName: "edit_file",
        label: "Edit file",
        lineChanges: { additions: 7, deletions: 2 },
      },
    ],
  };
  assert.deepEqual(parseGenerationTimeline(editable), editable);
  assert.equal(
    parseGenerationTimeline({
      ...final,
      steps: [{ ...final.steps[0], target: "/Users/person/private.txt" }],
    }),
    undefined,
  );
  assert.equal(
    parseGenerationTimeline({
      ...final,
      steps: [{ ...final.steps[0], label: "x".repeat(121) }],
    }),
    undefined,
  );
  assert.equal(
    parseGenerationTimeline({
      ...editable,
      steps: [{ ...editable.steps[0], lineChanges: { additions: -1, deletions: 2 } }],
    }),
    undefined,
  );
  assert.equal(
    parseGenerationTimeline({
      ...editable,
      steps: [{ ...editable.steps[0], status: "failed" }],
    }),
    undefined,
  );
  assert.deepEqual(
    parseGenerationTimeline({
      ...final,
      steps: [{ ...final.steps[0], status: "failed" }],
      claimCheck: { kind: "unverified_success", stepIds: ["tool-1"] },
    })?.claimCheck,
    { kind: "unverified_success", stepIds: ["tool-1"] },
  );
  assert.equal(
    parseGenerationTimeline({
      ...final,
      claimCheck: { kind: "unverified_success", stepIds: ["tool-404"] },
    }),
    undefined,
  );
  assert.equal(
    parseGenerationTimeline({
      ...final,
      steps: [{ ...final.steps[0], contentOffset: -1 }],
    }),
    undefined,
  );
});

test("streaming tool updates do not republish a timeline whose visible status is unchanged", () => {
  const snapshots: GenerationTimeline[] = [];
  const projector = new GenerationTimelineProjector("generation-1", (timeline) =>
    snapshots.push(timeline),
  );
  projector.toolStarted("call-a", "run_command", { description: "install deps" });
  const afterStart = snapshots.length;
  projector.toolRunning("call-a");
  const afterFirstRunning = snapshots.length;
  assert.equal(afterFirstRunning, afterStart + 1);
  assert.equal(toolSteps(snapshots[afterFirstRunning - 1]!)[0]?.status, "running");

  for (let index = 0; index < 2_000; index += 1) {
    projector.toolRunning("call-a");
  }
  assert.equal(snapshots.length, afterFirstRunning);

  const serialized = JSON.stringify(projector.snapshot());
  const budgetBytes = 4_096;
  assert.ok(
    Buffer.byteLength(serialized, "utf8") < budgetBytes,
    `one-line tool timeline exceeded ${budgetBytes} bytes: ${Buffer.byteLength(serialized, "utf8")}`,
  );

  projector.toolFinished("call-a", "completed");
  assert.equal(snapshots.length, afterFirstRunning + 1);
  assert.equal(toolSteps(snapshots[snapshots.length - 1]!)[0]?.status, "completed");
});

test("history recall activity never projects queries or recalled excerpts", () => {
  assert.deepEqual(
    safeToolDescriptor("vcc_recall", { query: "private query", reference: "private-entry" }),
    {
      label: "Recall chat history",
    },
  );
});

test("automatic compaction publishes bounded engine metrics without summary content", () => {
  const projector = new GenerationTimelineProjector(
    "metrics",
    () => {},
    () => 100,
  );
  const id = projector.compactionStarted();
  const result = {
    engine: "vcc" as const,
    durationMs: 400,
    tokensBefore: 25900,
    estimatedTokensAfter: 6758,
    summary: "PRIVATE SUMMARY",
    retainedTail: [{ content: "PRIVATE TOOL OUTPUT" }],
  };
  projector.compactionFinished(id, "completed", result);
  const snapshot = projector.snapshot();
  assert.equal(toolSteps(snapshot)[0].detail, "pi-vcc · 0.4s · ~25900 → 6758 tokens");
  assert.deepEqual(parseGenerationTimeline(JSON.parse(JSON.stringify(snapshot))), snapshot);
  assert.doesNotMatch(JSON.stringify(snapshot), /PRIVATE/);
});

test("produced files require completed host mutation provenance and survive timeline replay", () => {
  const file = { relativePath: "out/report.txt", operation: "written" as const, bytes: 12 };
  const details = {
    kind: "file_line_changes",
    version: 1,
    additions: 1,
    deletions: 0,
    producedFile: file,
  };
  const projector = new GenerationTimelineProjector("generation-1", () => {});
  for (const [id, tool, status] of [
    ["good", "write_file", "completed"],
    ["mcp", "mcp_write", "completed"],
    ["failed", "write_file", "failed"],
  ] as const) {
    projector.toolStarted(id, tool, { path: "out/report.txt" });
    projector.toolFinished(id, status, details);
  }
  const snapshot = projector.snapshot();
  assert.deepEqual(
    toolSteps(snapshot).map((step) => step.producedFile),
    [file, undefined, undefined],
  );
  assert.deepEqual(toolSteps(parseGenerationTimeline(snapshot)!)[0]?.producedFile, file);
  for (const relativePath of [
    "/Users/private.txt",
    "../secret",
    "out/../secret",
    "a\\b",
    "bad\nname",
    "a//b",
  ]) {
    const invalid = structuredClone(snapshot);
    (invalid.steps[0] as AgentToolStep).producedFile = { ...file, relativePath };
    assert.equal(parseGenerationTimeline(invalid), undefined);
  }
});

test("an answered questionnaire keeps its recap through timeline replay, and only there", () => {
  const recap = {
    version: 1,
    outcome: "answered",
    items: [
      { question: "Which database?", header: "Database", kind: "option", answers: ["Postgres"] },
    ],
  };
  const projector = new GenerationTimelineProjector("generation-1", () => {});
  for (const [id, tool, status, details] of [
    ["asked", "ask_user_question", "completed", recap],
    ["other", "read_file", "completed", recap],
    ["failed", "ask_user_question", "failed", recap],
    ["forged", "ask_user_question", "completed", { ...recap, outcome: "dismissed" }],
  ] as const) {
    projector.toolStarted(id, tool, {});
    projector.toolFinished(id, status, details);
  }
  const snapshot = projector.finish("completed");
  assert.deepEqual(
    toolSteps(snapshot).map((step) => step.questionnaire),
    [recap, undefined, undefined, undefined],
  );
  assert.deepEqual(parseGenerationTimeline(JSON.parse(JSON.stringify(snapshot))), snapshot);

  // One malformed recap rejects the stored timeline rather than rendering it.
  const tampered = structuredClone(snapshot);
  toolSteps(tampered)[0]!.questionnaire!.items[0]!.answers = [];
  assert.equal(parseGenerationTimeline(tampered), undefined);
  const misplaced = structuredClone(snapshot);
  toolSteps(misplaced)[1]!.questionnaire = toolSteps(snapshot)[0]!.questionnaire;
  assert.equal(parseGenerationTimeline(misplaced), undefined);
});

test("a web page step shows only the host, and an extract recap survives replay", () => {
  const recap = {
    version: 1,
    host: "acme.example",
    cut: false,
    fields: [
      {
        name: "price",
        status: "extracted",
        value: "20",
        confidence: 0.97,
        sourceLine: "Pro is $20 per month.",
      },
    ],
  };
  const projector = new GenerationTimelineProjector("generation-1", () => {});
  for (const [id, tool, status, details, url] of [
    ["read", "web_fetch", "completed", recap, "https://acme.example/pricing?token=secret"],
    ["bare", "web_fetch", "completed", null, "acme.example/docs"],
    ["other", "read_file", "completed", recap, undefined],
    ["failed", "web_fetch", "failed", recap, "https://acme.example"],
  ] as const) {
    projector.toolStarted(id, tool, url === undefined ? {} : { url });
    projector.toolFinished(id, status, details);
  }
  const snapshot = projector.finish("completed");
  const steps = toolSteps(snapshot);
  assert.deepEqual(
    steps.map((step) => step.detail),
    ["acme.example", "acme.example", undefined, "acme.example"],
  );
  assert.doesNotMatch(JSON.stringify(snapshot), /token|secret|pricing/u);
  assert.deepEqual(
    steps.map((step) => step.extraction),
    [recap, undefined, undefined, undefined],
  );
  assert.deepEqual(parseGenerationTimeline(JSON.parse(JSON.stringify(snapshot))), snapshot);

  const tampered = structuredClone(snapshot);
  delete (toolSteps(tampered)[0]!.extraction!.fields[0] as { sourceLine?: string }).sourceLine;
  assert.equal(parseGenerationTimeline(tampered), undefined);
  const misplaced = structuredClone(snapshot);
  toolSteps(misplaced)[2]!.extraction = toolSteps(snapshot)[0]!.extraction;
  assert.equal(parseGenerationTimeline(misplaced), undefined);
});

test("a recording stop step carries only the video's id, type, length and size, and survives replay", () => {
  const recording = {
    id: "recording-0f1e2d3c-4b5a-4678-9abc-def012345678",
    mimeType: "video/mp4",
    durationMs: 12_400,
    sizeBytes: 1_048_576,
  };
  const projector = new GenerationTimelineProjector("generation-1", () => {});
  for (const [id, tool, status, details] of [
    // What the browser tool returns: the path and tab stay in the model's text, not the step.
    ["stop", "browser_recording_stop", "completed", { recording }],
    [
      "path",
      "browser_recording_stop",
      "completed",
      { recording: { ...recording, path: "/Users/me/Library/rec.mp4" } },
    ],
    [
      "gif",
      "browser_recording_stop",
      "completed",
      { recording: { ...recording, mimeType: "image/gif" } },
    ],
    ["other", "browser_snapshot", "completed", { recording }],
    ["failed", "browser_recording_stop", "failed", { recording }],
  ] as const) {
    projector.toolStarted(id, tool, {});
    projector.toolFinished(id, status, details);
  }
  const snapshot = projector.finish("completed");
  assert.deepEqual(
    toolSteps(snapshot).map((step) => step.recording),
    [recording, undefined, undefined, undefined, undefined],
  );
  assert.doesNotMatch(JSON.stringify(snapshot), /Users|rec\.mp4/u);
  assert.deepEqual(parseGenerationTimeline(JSON.parse(JSON.stringify(snapshot))), snapshot);

  const tampered = structuredClone(snapshot);
  (toolSteps(tampered)[0]!.recording as { id: string }).id = "../../etc/passwd";
  assert.equal(parseGenerationTimeline(tampered), undefined);
  const misplaced = structuredClone(snapshot);
  toolSteps(misplaced)[3]!.recording = toolSteps(snapshot)[0]!.recording;
  assert.equal(parseGenerationTimeline(misplaced), undefined);
});

test("form fill activity persists counts without source or field values", () => {
  const projector = new GenerationTimelineProjector("generation-1", () => {});
  projector.toolStarted("call-a", "form_fill", {
    attachment_id: "private-document",
    pid: 42,
    window_id: 7,
  });
  projector.toolFinished("call-a", "completed", {
    filled: 1,
    notAttempted: 1,
    stoppedEarly: true,
    sourceDocument: "private-document",
    rows: [{ label: "Secret field", value: "secret-value" }],
  });
  const timeline = projector.finish("completed");
  assert.equal(toolSteps(timeline)[0].detail, "1 filled · 1 not attempted · stopped early");
  assert.doesNotMatch(JSON.stringify(timeline), /private-document|Secret field|secret-value/);
});

test("a long run's saved timeline stays readable past the step limit", () => {
  let now = 0;
  const published: GenerationTimeline[] = [];
  const projector = new GenerationTimelineProjector(
    "generation-1",
    (value) => published.push(value),
    () => (now += 100),
  );
  let reasoning = "";
  const think = () => {
    projector.thinkingStarted();
    const start = reasoning.length;
    reasoning += `thought ${start}. `;
    projector.reasoningDelta(start, reasoning.length);
    projector.thinkingEnded();
  };
  think();
  projector.toolStarted("edit", "edit_file", { path: "src/app.ts" });
  projector.toolFinished("edit", "completed", {
    kind: "file_line_changes",
    version: 1,
    additions: 4,
    deletions: 1,
  });
  think();
  projector.toolStarted("image", "display_image", { path: "previews/page.png" });
  projector.toolFinished("image", "completed");
  think();
  projector.toolStarted("broken", "run_command", { description: "Run the tests" });
  projector.toolFinished("broken", "failed");
  for (let round = 0; round < 150; round += 1) {
    think();
    projector.toolStarted(`read-${round}`, "read_file", { path: `src/file-${round}.ts` });
    projector.toolFinished(`read-${round}`, "completed");
  }
  think();
  projector.toolStarted("last", "grep", { pattern: "TODO" });

  assert.ok(published.every((snapshot) => snapshot.steps.length <= 200));
  const live = published[published.length - 1]!;
  const newest = live.steps[live.steps.length - 1];
  assert.equal(newest && isToolStep(newest) && newest.status, "pending");

  const final = projector.finish("completed");
  // 306 steps were recorded; the reader that used to drop the whole timeline now accepts it.
  assert.ok(final.steps.length <= 200);
  assert.deepEqual(parseGenerationTimeline(final, 0, reasoning.length), final);
  // Every thought is still shown, in order, and keeps its time.
  const rows = assistantPresentationRows("", final, reasoning);
  assert.ok(rows);
  assert.equal(
    rows
      .filter((row) => row.kind === "reasoning")
      .map((row) => row.content)
      .join(""),
    reasoning,
  );
  const thinkingMs = final.steps.reduce(
    (total, step) => total + (isToolStep(step) ? 0 : (step.durationMs ?? 0)),
    0,
  );
  assert.equal(thinkingMs, 154 * 100);
  // Steps that carry something are kept: the edit's line counts, the image's anchor, the failure.
  const kept = toolSteps(final);
  assert.deepEqual(kept.find((step) => step.toolName === "edit_file")?.lineChanges, {
    additions: 4,
    deletions: 1,
  });
  assert.ok(kept.some((step) => step.toolName === "display_image"));
  assert.ok(kept.some((step) => step.status === "failed"));
  // Thoughts stay where they happened: none sits above a call that started before it ended.
  final.steps.forEach((step, index) => {
    const next = final.steps[index + 1];
    if (!isToolStep(step) && next)
      assert.ok((step.finishedAt ?? 0) <= next.startedAt, `${step.id} before ${next.id}`);
  });
  // The oldest plain reads made the room; the reads still listed are the newest ones.
  const reads = kept.filter((step) => step.toolName === "read_file").map((step) => step.target);
  assert.ok(reads.length < 150);
  assert.deepEqual(
    reads,
    Array.from({ length: reads.length }, (_, index) => `src/file-${150 - reads.length + index}.ts`),
  );
});

test("a run of more tool calls than the step limit drops the oldest plain reads first", () => {
  const projector = new GenerationTimelineProjector("generation-1", () => {});
  projector.toolStarted("edit", "edit_file", { path: "src/app.ts" });
  projector.toolFinished("edit", "completed", {
    kind: "file_line_changes",
    version: 1,
    additions: 4,
    deletions: 1,
  });
  projector.toolStarted("image", "display_image", { path: "previews/page.png" });
  projector.toolFinished("image", "completed");
  projector.toolStarted("broken", "run_command", { description: "Run the tests" });
  projector.toolFinished("broken", "failed");
  for (let round = 0; round < 250; round += 1) {
    projector.toolStarted(`read-${round}`, "read_file", { path: `src/file-${round}.ts` });
    projector.toolFinished(`read-${round}`, "completed");
  }
  const final = projector.finish("completed");
  assert.equal(final.steps.length, 200);
  assert.deepEqual(parseGenerationTimeline(final), final);
  const kept = toolSteps(final);
  assert.deepEqual(
    kept.slice(0, 3).map((step) => step.toolName),
    ["edit_file", "display_image", "run_command"],
  );
  assert.equal(kept[2]?.status, "failed");
  // The newest 197 reads remain; the 53 oldest went.
  assert.equal(kept[3]?.target, "src/file-53.ts");
  assert.equal(kept[kept.length - 1]?.target, "src/file-249.ts");
  // Public call ids still name the original calls, so anything placed after them stays put.
  assert.equal(kept[1]?.toolCallId, "call-2");
});

test("a step folded out of a long run never comes back while the run goes on", () => {
  const published: GenerationTimeline[] = [];
  const projector = new GenerationTimelineProjector("generation-1", (value) =>
    published.push(value),
  );
  projector.toolStarted("slow", "read_file", { path: "src/slow.ts" });
  projector.toolRunning("slow");
  projector.toolStarted("write", "write_file", { path: "notes.md" });
  projector.toolFinished("write", "completed");
  for (let round = 0; round < 199; round += 1) {
    projector.toolStarted(`edit-${round}`, "edit_file", { path: `src/file-${round}.ts` });
    projector.toolFinished(`edit-${round}`, "completed");
  }
  // The slow read settles after the limit was reached, becoming the cheapest step to fold.
  projector.toolFinished("slow", "completed");
  projector.finish("completed");

  const seen = new Set<string>();
  const gone = new Set<string>();
  for (const snapshot of published) {
    assert.ok(snapshot.steps.length <= 200);
    const ids = new Set(snapshot.steps.map((step) => step.id));
    for (const id of gone) assert.ok(!ids.has(id), `${id} came back`);
    for (const id of seen) if (!ids.has(id)) gone.add(id);
    for (const id of ids) seen.add(id);
  }
  assert.ok(gone.size > 0);
});

test("folding keeps a later image row's first step after an earlier media boundary", () => {
  const projector = new GenerationTimelineProjector("generation-images", () => {});
  for (const [id, name] of [
    ["first-image", "display_image"],
    ["lead", "read_file"],
    ["second-image", "share_image"],
  ] as const) {
    projector.toolStarted(id, name, {});
    projector.toolFinished(id, "completed");
  }
  const rowForSecondImage = (value: GenerationTimeline) =>
    assistantPresentationRows("", value)?.find(
      (row) =>
        row.kind === "activity" &&
        row.steps.some((step) => isToolStep(step) && step.toolCallId === "call-3"),
    );
  const before = rowForSecondImage(projector.snapshot());
  assert.ok(before);
  for (let index = 0; index < 210; index += 1) {
    projector.toolStarted(`read-${index}`, "read_file", { path: `file-${index}.ts` });
    projector.toolFinished(`read-${index}`, "completed");
  }
  const final = projector.finish("completed");
  assert.equal(final.steps.length, 200);
  assert.equal(
    rowForSecondImage(final)?.key,
    before.key,
    "folding must not remount the later image's activity row",
  );
});

test("careful folding keeps a closing media boundary ahead of a retained image row", () => {
  const projector = new GenerationTimelineProjector("generation-images", () => {});
  for (const [id, name] of [
    ["lead-one", "read_file"],
    ["first-image", "display_image"],
    ["lead-two", "read_file"],
    ["second-image", "share_image"],
  ] as const) {
    projector.toolStarted(id, name, {});
    projector.toolFinished(id, "completed");
  }
  const imageRow = (value: GenerationTimeline) =>
    assistantPresentationRows("", value)?.find(
      (row) =>
        row.kind === "activity" &&
        row.steps.some((step) => isToolStep(step) && step.toolCallId === "call-4"),
    );
  const before = imageRow(projector.snapshot());
  assert.ok(before);
  // Failed plain calls rank after media calls, but they can make room without
  // merging rows. A closing image call must not be chosen merely by rank.
  for (let index = 0; index < 210; index += 1) {
    projector.toolStarted(`failed-${index}`, "run_command", {});
    projector.toolFinished(`failed-${index}`, "failed");
  }
  const final = projector.finish("completed");
  assert.equal(final.steps.length, 200);
  assert.equal(imageRow(final)?.key, before.key);
  assert.ok(
    toolSteps(final).some((step) => step.toolCallId === "call-2"),
    "the preceding boundary stays while less disruptive folds exist",
  );
});

test("folding a long run never moves its reply text or an image's row", () => {
  const projector = new GenerationTimelineProjector("generation-1", () => {});
  let content = "";
  const say = (text: string) => {
    content += text;
    projector.setContentOffset(content.length);
  };
  // A lone read between two paragraphs, then a row that opens with a read and shows a visual.
  projector.toolStarted("between", "read_file", { path: "src/between.ts" });
  projector.toolFinished("between", "completed");
  say("First paragraph. ");
  projector.toolStarted("lead", "read_file", { path: "src/lead.ts" });
  projector.toolFinished("lead", "completed");
  projector.toolStarted("visual", "render_ui", { title: "Chart" });
  projector.toolFinished("visual", "completed");
  say("Second paragraph. ");
  for (let round = 0; round < 260; round += 1) {
    projector.toolStarted(`read-${round}`, "read_file", { path: `src/file-${round}.ts` });
    projector.toolFinished(`read-${round}`, "completed");
  }
  const full = projector.finish("completed");
  assert.equal(full.steps.length, 200);

  const rows = assistantPresentationRows(content, full)!;
  const texts = rows.filter((row) => row.kind === "text").map((row) => row.content);
  assert.deepEqual(texts, ["First paragraph. ", "Second paragraph. "]);
  const visualRow = rows.find(
    (row) =>
      row.kind === "activity" &&
      row.steps.some((step) => isToolStep(step) && step.toolName === "render_ui"),
  );
  assert.ok(visualRow && visualRow.kind === "activity");
  assert.equal((visualRow.steps[0] as AgentToolStep).target, "src/lead.ts");
});

test("a run that writes a line before every call still keeps a timeline past the step limit", () => {
  const projector = new GenerationTimelineProjector("generation-1", () => {});
  let content = "";
  for (let round = 0; round < 230; round += 1) {
    content += `Now reading file ${round}. `;
    projector.setContentOffset(content.length);
    projector.toolStarted(`read-${round}`, "read_file", { path: `src/file-${round}.ts` });
    projector.toolFinished(`read-${round}`, "completed");
  }
  const final = projector.finish("completed");
  assert.equal(final.steps.length, 200);
  assert.deepEqual(parseGenerationTimeline(final, content.length), final);
  // The reply's words all survive; only where some calls sat between them is lost.
  const rows = assistantPresentationRows(content, final)!;
  assert.equal(
    rows
      .filter((row) => row.kind === "text")
      .map((row) => row.content)
      .join(""),
    content,
  );
  assert.equal(toolSteps(final)[0]?.target, "src/file-30.ts");
});

test("a started-chats row names the action and how many chats, never a task or message", () => {
  const projector = new GenerationTimelineProjector(
    "generation-child-chats",
    () => {},
    () => Date.UTC(2026, 10, 22, 14, 50),
  );
  projector.toolStarted("start", "child_chats", {
    action: "start",
    chats: [
      { title: "Docs", task: "private task about the release" },
      { title: "Tests", task: "another private task" },
    ],
  });
  projector.toolStarted("send", "child_chats", {
    action: "send",
    chat_id: "c1",
    text: "private follow-up",
  });
  projector.toolStarted("wait", "child_chats", { action: "wait", chat_ids: ["c1"] });
  projector.toolStarted("result", "submit_result", { result: { summary: "private result" } });
  const [start, send, wait, result] = toolSteps(projector.snapshot());
  assert.equal(result!.label, "Submit result");
  assert.equal(start!.label, "Start chats");
  assert.equal(start!.detail, "2 chats");
  assert.equal(send!.label, "Send to a started chat");
  assert.equal(wait!.label, "Wait for started chats");
  assert.doesNotMatch(JSON.stringify(projector.snapshot()), /private/u);
});

test("a check-back row names its time once set, and never the note", () => {
  const projector = new GenerationTimelineProjector(
    "generation-check-back",
    () => {},
    () => Date.UTC(2026, 10, 22, 14, 50),
  );
  projector.toolStarted("set", "check_back", {
    action: "set",
    in_minutes: 20,
    note: "private note about the deploy",
  });
  projector.toolStarted("list", "check_back", { action: "list" });
  projector.toolFinished("set", "completed", {
    checkBack: { fireAt: Date.UTC(2026, 10, 22, 15, 10) },
  });
  projector.toolFinished("list", "completed", {});
  const [set, list] = toolSteps(projector.snapshot());
  assert.equal(activityLineText(set!), `Will check back ${set!.detail}`);
  assert.match(set!.detail ?? "", /^(at|tomorrow at) \d{1,2}:\d{2} [AP]M$/u);
  assert.equal(activityLineText(list!), "List check-backs");
  assert.doesNotMatch(JSON.stringify(projector.snapshot()), /private note/u);
});

test("toolDetail throttles rapid burst emissions while preserving latest detail and immediate finish flush", async () => {
  let now = 1_000;
  const snapshots: GenerationTimeline[] = [];
  const projector = new GenerationTimelineProjector(
    "generation-detail-throttle",
    (timeline) => snapshots.push(timeline),
    () => now,
  );

  projector.toolStarted("cmd-1", "run_command", { command: "ls" });
  projector.toolRunning("cmd-1");
  const baselineCount = snapshots.length;

  for (let index = 0; index < 20; index++) {
    now += 1;
    projector.toolDetail("cmd-1", `step-${index}`);
  }

  assert.ok(snapshots.length - baselineCount <= 2, "burst should be throttled");
  assert.equal(toolSteps(projector.snapshot())[0]?.detail, "step-19");

  await new Promise((resolve) => setTimeout(resolve, 110));
  assert.equal(toolSteps(snapshots[snapshots.length - 1]!)[0]?.detail, "step-19");

  const preFinishCount = snapshots.length;
  projector.toolDetail("cmd-1", "step-final");
  const completed = projector.finish("completed");
  assert.equal(snapshots.length, preFinishCount + 1);
  assert.equal(toolSteps(completed)[0]?.detail, "step-final");
});

test("tool status transitions on a 50-step timeline emit single-step deltas that reconstruct the snapshot without rewriting untouched steps", () => {
  let now = 1_000;
  const snapshots: Array<{ revision: number; timeline: GenerationTimeline }> = [];
  const deltas: Array<{ revision: number; step: AgentStep }> = [];
  const projector = new GenerationTimelineProjector(
    "generation-50-steps",
    (timeline, revision) => snapshots.push({ revision, timeline }),
    () => now,
    (delta) => deltas.push({ revision: delta.revision, step: delta.step }),
  );

  for (let i = 1; i <= 50; i += 1) {
    now += 10;
    projector.toolStarted(`raw-${i}`, i === 50 ? "run_command" : "read_file", {
      path: `src/file-${i}.ts`,
    });
  }
  const snapshotCountBeforeUpdate = snapshots.length;
  const revisionBeforeUpdate = projector.currentRevision();
  let reconstructed = snapshots[snapshots.length - 1]!.timeline;
  const untouchedStepsBefore = reconstructed.steps.slice(0, 49);

  now += 10;
  projector.toolRunning("raw-50");
  now += 10;
  projector.toolFinished("raw-50", "completed");

  assert.equal(snapshots.length, snapshotCountBeforeUpdate, "no full snapshot emitted");
  assert.equal(deltas.length, 2);
  assert.equal(deltas[0]!.revision, revisionBeforeUpdate + 1);
  assert.equal(deltas[0]!.step.kind, "tool");
  assert.equal((deltas[0]!.step as AgentToolStep).status, "running");
  assert.equal(deltas[1]!.revision, revisionBeforeUpdate + 2);
  assert.equal((deltas[1]!.step as AgentToolStep).status, "completed");

  for (const delta of deltas) {
    const next = applyGenerationTimelineStep(reconstructed, delta.step);
    assert.ok(next, "step delta must apply onto the current timeline");
    reconstructed = next;
  }
  assert.deepEqual(reconstructed, projector.snapshot());
  for (let i = 0; i < 49; i += 1) {
    assert.equal(
      reconstructed.steps[i],
      untouchedStepsBefore[i],
      "untouched steps retain object identity across delta application",
    );
  }

  // Terminal finish still emits a full snapshot with the next monotonic revision.
  now += 10;
  projector.finish("completed");
  assert.equal(snapshots.length, snapshotCountBeforeUpdate + 1);
  assert.equal(snapshots[snapshots.length - 1]!.revision, revisionBeforeUpdate + 3);
});
