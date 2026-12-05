import assert from "node:assert/strict";
import test from "node:test";
import {
  activityPresentationDelay,
  livePresentationActivityVisibility,
  resolveAgentActivity,
  resolveVisibleAgentActivity,
  type ToolActivity,
} from "./agent-activity";
import { liveAssistantPresentationRows } from "./assistant-message-presentation";
import {
  hasActiveToolStep,
  latestActiveAgentStep,
  type AgentToolStep,
  type GenerationTimeline,
} from "../shared/generation-timeline";
import { RENDER_ARTIFACT_TOOL_NAME, RENDER_UI_TOOL_NAME } from "../shared/generative-ui";

const idle = {
  isStarting: false,
  isStopping: false,
  streamingText: null,
  pendingApproval: false,
  toolActivity: null,
};

test("maps each active generation phase to a purposeful activity mark", () => {
  assert.equal(resolveAgentActivity(idle), null);
  assert.deepEqual(resolveAgentActivity({ ...idle, isStarting: true }), {
    phase: "preparing",
    label: "Preparing…",
    mark: "bounce",
  });
  assert.deepEqual(resolveAgentActivity({ ...idle, streamingText: "" }), {
    phase: "thinking",
    label: "Thinking",
    mark: "tri-step",
  });
  assert.deepEqual(resolveAgentActivity({ ...idle, streamingText: "Hello", textStreaming: true }), {
    phase: "responding",
    label: "Responding…",
    mark: "compose",
  });
});

test("stale prose does not pin the row while the model works elsewhere", () => {
  assert.deepEqual(
    resolveAgentActivity({ ...idle, streamingText: "Hello", textStreaming: false }),
    {
      phase: "thinking",
      label: "Thinking",
      mark: "tri-step",
    },
  );
  assert.deepEqual(
    resolveAgentActivity({ ...idle, streamingText: "Hello", textStreaming: false }),
    resolveAgentActivity({ ...idle, streamingText: "", textStreaming: false }),
  );
});

test("shows model loading ahead of empty-stream thinking", () => {
  assert.deepEqual(
    resolveAgentActivity({
      ...idle,
      isModelLoading: true,
      streamingText: "",
    }),
    {
      phase: "loading",
      label: "Model loading…",
      mark: "bounce",
    },
  );
  assert.equal(
    resolveAgentActivity({
      ...idle,
      isStarting: true,
      isModelLoading: true,
      streamingText: "",
    })?.phase,
    "preparing",
  );
});

test("distinguishes discovery tools from other agent work", () => {
  const reading: ToolActivity = {
    state: "running",
    label: "Read file…",
    toolName: "read_file",
  };
  const editing: ToolActivity = {
    state: "running",
    label: "Edit file…",
    toolName: "edit_file",
  };

  assert.deepEqual(resolveAgentActivity({ ...idle, toolActivity: reading }), {
    phase: "searching",
    label: "Read file…",
    mark: "scan-grid",
  });
  assert.deepEqual(resolveAgentActivity({ ...idle, toolActivity: editing }), {
    phase: "working",
    label: "Edit file…",
    mark: "quad-shuffle",
  });
});

test("render_ui also surfaces the Visualizing phase", () => {
  assert.deepEqual(
    resolveAgentActivity({
      ...idle,
      toolActivity: { state: "running", label: "Draw visual", toolName: "render_ui" },
    }),
    { phase: "visualizing", label: "Visualizing", mark: "scan-grid" },
  );
});

test("render_artifact surfaces a Visualizing phase", () => {
  const rendering: ToolActivity = {
    state: "running",
    label: "Render artifact",
    toolName: "render_artifact",
  };

  assert.deepEqual(
    resolveAgentActivity({
      ...idle,
      streamingText: "Here is the chart.",
      textStreaming: true,
      toolActivity: rendering,
    }),
    {
      phase: "visualizing",
      label: "Visualizing",
      mark: "scan-grid",
    },
  );
  assert.equal(
    resolveAgentActivity({
      ...idle,
      isModelLoading: true,
      toolActivity: rendering,
    })?.phase,
    "visualizing",
  );
});

test("transcript-owned reasoning and visualization replace the generic activity row", () => {
  const thinking = resolveAgentActivity({ ...idle, streamingText: "" });
  assert.equal(
    resolveVisibleAgentActivity(thinking, {
      reasoningVisible: true,
      visualizingVisible: false,
    }),
    null,
  );

  const visualizing = resolveAgentActivity({
    ...idle,
    toolActivity: {
      state: "running",
      label: "Render artifact",
      toolName: "render_artifact",
    },
  });
  assert.equal(
    resolveVisibleAgentActivity(visualizing, {
      reasoningVisible: true,
      visualizingVisible: true,
    }),
    null,
  );
  assert.equal(
    resolveVisibleAgentActivity(visualizing, {
      reasoningVisible: true,
      visualizingVisible: false,
    }),
    visualizing,
  );
  const reading = resolveAgentActivity({
    ...idle,
    toolActivity: { state: "running", label: "Read file", toolName: "read_file" },
  });
  assert.equal(reading?.phase, "searching");
  assert.equal(
    resolveVisibleAgentActivity(reading, {
      reasoningVisible: false,
      visualizingVisible: false,
      toolVisible: true,
    }),
    null,
  );
  assert.equal(
    resolveVisibleAgentActivity(reading, {
      reasoningVisible: false,
      visualizingVisible: false,
      toolVisible: false,
    }),
    reading,
  );
});

test("stopping and approval take precedence over other live signals", () => {
  const running: ToolActivity = {
    state: "running",
    label: "Run command…",
    toolName: "run_command",
  };

  assert.equal(
    resolveAgentActivity({
      ...idle,
      streamingText: "Partial answer",
      textStreaming: true,
      pendingApproval: true,
      toolActivity: running,
    })?.phase,
    "waiting",
  );
  assert.equal(
    resolveAgentActivity({
      ...idle,
      isStopping: true,
      pendingApproval: true,
      toolActivity: running,
    })?.phase,
    "stopping",
  );
});

test("terminal tool states do not keep the activity animation running", () => {
  const finished: ToolActivity = {
    state: "finished",
    label: "Read file finished",
    toolName: "read_file",
  };

  assert.equal(resolveAgentActivity({ ...idle, toolActivity: finished }), null);
});

test("phase smoothing keeps first feedback and approval immediate", () => {
  const thinking = resolveAgentActivity({ ...idle, streamingText: "" })!;
  const working = resolveAgentActivity({
    ...idle,
    toolActivity: {
      state: "running",
      label: "Reading",
      toolName: "read_file",
    },
  })!;
  const waiting = resolveAgentActivity({ ...idle, pendingApproval: true })!;
  assert.equal(activityPresentationDelay(null, thinking), 0);
  assert.equal(activityPresentationDelay(thinking, working), 120);
  assert.equal(activityPresentationDelay(working, waiting), 0);
  assert.equal(activityPresentationDelay(working, null), 0);
  assert.equal(activityPresentationDelay(thinking, working, true), 0);
});

test("a retry wait counts down to the next try and yields to Stop and approvals", () => {
  const modelCallRetry = { attempt: 2, maxAttempts: 6, retryAt: 10_000 };
  assert.deepEqual(
    resolveAgentActivity({ ...idle, streamingText: "", modelCallRetry, now: 2_500 }),
    { phase: "retrying", label: "Trying again in 8s (2 of 6)", mark: "glance" },
  );
  assert.equal(
    resolveAgentActivity({ ...idle, streamingText: "", modelCallRetry, now: 10_000 })?.label,
    "Trying again (2 of 6)…",
  );
  assert.equal(
    resolveAgentActivity({ ...idle, isStopping: true, modelCallRetry, now: 2_500 })?.phase,
    "stopping",
  );
  assert.equal(
    resolveAgentActivity({ ...idle, pendingApproval: true, modelCallRetry, now: 2_500 })?.phase,
    "waiting",
  );
});

test("mixed-status parallel activity rows suppress duplicate live footers when a later sibling settles first", () => {
  const step = (
    order: number,
    fields: Pick<AgentToolStep, "id" | "toolName" | "label" | "status" | "startedAt"> &
      Partial<Pick<AgentToolStep, "finishedAt" | "contentOffset">>,
  ): AgentToolStep => ({
    kind: "tool",
    order,
    toolCallId: `tool-${fields.id}`,
    updatedAt: fields.finishedAt ?? fields.startedAt,
    contentOffset: 0,
    ...fields,
  });
  const timeline = (steps: AgentToolStep[]): GenerationTimeline => ({
    version: 1,
    generationId: "gen-1",
    status: "running",
    startedAt: 1,
    steps,
  });
  const resolveForTimeline = (steps: AgentToolStep[], text = "", reasoning = "") => {
    const current = timeline(steps);
    const activeStep = latestActiveAgentStep(current);
    const agentActivity = resolveAgentActivity({
      ...idle,
      streamingText: text,
      toolActivity: activeStep
        ? { state: "running", label: activeStep.label, toolName: activeStep.toolName }
        : null,
    });
    const visualizingLive =
      hasActiveToolStep(current, RENDER_ARTIFACT_TOOL_NAME) ||
      hasActiveToolStep(current, RENDER_UI_TOOL_NAME);
    const timelineActivity =
      visualizingLive && agentActivity?.phase !== "waiting" && agentActivity?.phase !== "stopping"
        ? { phase: "visualizing" as const, label: "Visualizing", mark: "scan-grid" as const }
        : agentActivity;
    const rows = liveAssistantPresentationRows(text, current, reasoning);
    return {
      rows,
      timelineActivity,
      visible: resolveVisibleAgentActivity(
        timelineActivity,
        livePresentationActivityVisibility(rows),
      ),
    };
  };

  // Earlier parallel call is still running after a later sibling at the same offset completes.
  const runningResult = resolveForTimeline([
    step(1, {
      id: "call-1",
      toolName: "read_file",
      label: "Read file",
      status: "running",
      startedAt: 1,
    }),
    step(2, {
      id: "call-2",
      toolName: "grep",
      label: "Search",
      status: "completed",
      startedAt: 2,
      finishedAt: 3,
    }),
  ]);
  assert.equal(runningResult.rows?.length, 1);
  assert.equal(runningResult.rows?.[0]?.kind, "activity");
  assert.equal(runningResult.timelineActivity?.phase, "searching");
  assert.equal(runningResult.visible, null);

  // Earlier parallel call is still pending after a later sibling completes.
  const pendingResult = resolveForTimeline([
    step(1, {
      id: "call-1",
      toolName: "edit_file",
      label: "Edit file",
      status: "pending",
      startedAt: 1,
    }),
    step(2, {
      id: "call-2",
      toolName: "read_file",
      label: "Read file",
      status: "completed",
      startedAt: 2,
      finishedAt: 3,
    }),
  ]);
  assert.equal(pendingResult.timelineActivity?.phase, "working");
  assert.equal(pendingResult.visible, null);

  // An anchor tool (render_artifact) ends its activity group; when it settles before an
  // earlier sibling in that same row, the earlier live tool still suppresses the footer.
  const anchorSettledResult = resolveForTimeline([
    step(1, {
      id: "call-1",
      toolName: "read_file",
      label: "Read file",
      status: "running",
      startedAt: 1,
    }),
    step(2, {
      id: "call-2",
      toolName: RENDER_ARTIFACT_TOOL_NAME,
      label: "Render artifact",
      status: "completed",
      startedAt: 2,
      finishedAt: 3,
    }),
  ]);
  assert.equal(anchorSettledResult.rows?.length, 1);
  assert.equal(anchorSettledResult.timelineActivity?.phase, "searching");
  assert.equal(anchorSettledResult.visible, null);

  // When a live render_artifact is in the final activity row, Visualizing is suppressed;
  // when a later call pushed it into an earlier row, Visualizing stays visible in the footer.
  assert.equal(
    resolveForTimeline([
      step(1, {
        id: "call-1",
        toolName: "read_file",
        label: "Read file",
        status: "completed",
        startedAt: 1,
        finishedAt: 2,
      }),
      step(2, {
        id: "call-2",
        toolName: RENDER_ARTIFACT_TOOL_NAME,
        label: "Render artifact",
        status: "running",
        startedAt: 2,
      }),
    ]).visible,
    null,
  );

  const splitVisualResult = resolveForTimeline([
    step(1, {
      id: "call-1",
      toolName: RENDER_ARTIFACT_TOOL_NAME,
      label: "Render artifact",
      status: "running",
      startedAt: 1,
    }),
    step(2, {
      id: "call-2",
      toolName: "read_file",
      label: "Read file",
      status: "completed",
      startedAt: 2,
      finishedAt: 3,
    }),
  ]);
  assert.equal(splitVisualResult.rows?.length, 2);
  assert.equal(splitVisualResult.visible?.phase, "visualizing");

  // Once every call in the activity row settles, the Thinking footer returns.
  const settledResult = resolveForTimeline([
    step(1, {
      id: "call-1",
      toolName: "read_file",
      label: "Read file",
      status: "completed",
      startedAt: 1,
      finishedAt: 4,
    }),
    step(2, {
      id: "call-2",
      toolName: "grep",
      label: "Search",
      status: "completed",
      startedAt: 2,
      finishedAt: 3,
    }),
  ]);
  assert.equal(settledResult.visible?.phase, "thinking");
});
