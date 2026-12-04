import assert from "node:assert/strict";
import test from "node:test";
import { builtinProviders } from "@earendil-works/pi-ai/providers/all";
import { MCP_PRESETS, presetServerId } from "../mcp-presets.js";
import type { StoredProvider } from "../types.js";
import {
  reportChatMessageSent,
  reportConnectorAdded,
  reportCustomProviderConnected,
  reportDesignCommentsSent,
} from "./analytics-feature-reports.js";
import {
  analyticsModelId,
  analyticsProviderId,
  analyticsRunTrigger,
  analyticsWorkspaceKind,
} from "./analytics-ids.js";
import { analyticsSettled, captureAnalyticsEvents } from "./test-support.js";
import { reportAnalyticsEvent, setAnalyticsReporter } from "./analytics-report.js";
import { goalRoundBucket } from "../../../renderer/shared/goal.js";

test("a built-in provider and its catalog model are sent, folded to the registry's lowercase", () => {
  assert.equal(analyticsProviderId("anthropic"), "anthropic");
  assert.equal(analyticsModelId("anthropic", "not-a-listed-model"), "custom");
  const listed = builtinProviders()
    .flatMap((provider) =>
      provider.getModels().map((model) => ({ provider: provider.id, id: model.id })),
    )
    .find((model) => /^[A-Z]/u.test(model.id) && model.id.length < 80);
  assert.ok(listed, "the bundled catalog carries a mixed-case model id");
  assert.equal(analyticsModelId(listed.provider, listed.id), listed.id.toLowerCase());
});

test("names and addresses a person chose never leave as an id", () => {
  for (const value of [
    "my-private-gateway",
    "https://llm.example.test/v1",
    "/Users/person/model",
    "",
    undefined,
  ]) {
    assert.equal(analyticsProviderId(value as string), "custom");
    assert.equal(analyticsModelId("anthropic", value as string), "custom");
    assert.equal(analyticsModelId(value as string, "gpt-5.4"), "custom");
  }
});

test("a workspace is named by its kind, and a hidden No workspace folder is not a workspace", () => {
  assert.equal(analyticsWorkspaceKind({}), "folder");
  assert.equal(analyticsWorkspaceKind({ scratch: true }), "scratch");
  assert.equal(analyticsWorkspaceKind({ noWorkspace: true, scratch: true }), "none");
  assert.equal(analyticsWorkspaceKind(undefined), "none");
});

test("an event-started run is named by its source", () => {
  assert.equal(analyticsRunTrigger({ kind: "manual", key: "k" }), "manual");
  assert.equal(analyticsRunTrigger({ kind: "automatic", fireTime: 1 }), "automatic");
});

test("a sent message reports registry-valid properties and never waits on the workspace lookup", async (t) => {
  const sent = captureAnalyticsEvents(t);
  let finishLookup!: (inWorkspace: boolean) => void;
  reportChatMessageSent({
    providerId: "my-private-gateway",
    model: "secret-model",
    thinkingLevel: "high",
    origin: "desktop",
    inWorkspace: () =>
      new Promise((resolve) => {
        finishLookup = resolve;
      }),
  });
  await analyticsSettled();
  assert.deepEqual(sent, [], "the send has already returned; the report follows the lookup");
  finishLookup(true);
  await analyticsSettled();
  assert.deepEqual(sent, [
    {
      event: "chat_message_sent",
      props: {
        provider_id: "custom",
        model_id: "custom",
        in_workspace: true,
        thinking: "high",
        origin: "desktop",
      },
    },
  ]);
});

test("a workspace lookup that fails still counts the message, as outside a workspace", async (t) => {
  const sent = captureAnalyticsEvents(t);
  reportChatMessageSent({
    providerId: "anthropic",
    model: "unlisted",
    origin: "phone",
    inWorkspace: async () => {
      throw new Error("config unreadable");
    },
  });
  await analyticsSettled();
  assert.deepEqual(sent, [
    {
      event: "chat_message_sent",
      props: {
        provider_id: "anthropic",
        model_id: "custom",
        in_workspace: false,
        thinking: "other",
        origin: "phone",
      },
    },
  ]);
});

test("a person's own provider is only ever custom, and a loopback or keyless one is local", (t) => {
  const sent = captureAnalyticsEvents(t);
  const provider = (fields: Partial<StoredProvider>) =>
    ({
      id: "p",
      kind: "openai",
      label: "Office gateway",
      baseUrl: "https://llm.example.test/v1",
      models: [],
      needsKey: true,
      ...fields,
    }) as StoredProvider;
  reportCustomProviderConnected(provider({}));
  reportCustomProviderConnected(provider({ baseUrl: "http://127.0.0.1:11434/v1" }));
  reportCustomProviderConnected(provider({ needsKey: false }));
  assert.deepEqual(
    sent.map((entry) => entry.props),
    [
      { provider_id: "custom", auth: "key" },
      { provider_id: "custom", auth: "local" },
      { provider_id: "custom", auth: "local" },
    ],
  );
  assert.doesNotMatch(JSON.stringify(sent), /Office gateway|example\.test/u);
});

test("a connector from the catalog sends its preset id, and a person's own sends custom", (t) => {
  const sent = captureAnalyticsEvents(t);
  const preset = MCP_PRESETS[0]!;
  reportConnectorAdded({ id: presetServerId(preset.id), transport: "http" });
  reportConnectorAdded({ id: "my-own-server", transport: "stdio" });
  assert.deepEqual(sent, [
    { event: "connector_added", props: { preset_id: preset.id.toLowerCase(), transport: "http" } },
    { event: "connector_added", props: { preset_id: "custom", transport: "stdio" } },
  ]);
});

/** Four stops: two efforts of one model, an unassigned stop and a second model. */
const FOUR_STOP_SLIDER = {
  version: 1,
  stops: [
    {
      id: "stop_00000001",
      label: "Quick",
      providerId: "anthropic",
      model: "claude-sonnet-4-5",
      thinkingLevel: "low",
    },
    {
      id: "stop_00000002",
      label: "Careful",
      providerId: "anthropic",
      model: "claude-sonnet-4-5",
      thinkingLevel: "high",
    },
    { id: "stop_00000003", label: "Later" },
    {
      id: "stop_00000004",
      label: "Private",
      providerId: "my-private-gateway",
      model: "secret-model",
    },
  ],
  homeStopId: "stop_00000002",
};

async function sliderProps(
  t: Parameters<typeof captureAnalyticsEvents>[0],
  sent: { providerId: string; model: string; thinkingLevel?: "low" | "high" },
  read:
    | Awaited<ReturnType<NonNullable<Parameters<typeof reportChatMessageSent>[0]["agentSlider"]>>>
    | Error,
) {
  const events = captureAnalyticsEvents(t);
  reportChatMessageSent({
    ...sent,
    origin: "desktop",
    inWorkspace: () => false,
    agentSlider: async () => {
      if (read instanceof Error) throw read;
      return read;
    },
  });
  await analyticsSettled();
  assert.equal(events.length, 1);
  return events[0]!.props;
}

test("a chat on a stop reports that stop, 1-based, and how many stops there are", async (t) => {
  const props = await sliderProps(
    t,
    { providerId: "anthropic", model: "claude-sonnet-4-5", thinkingLevel: "high" },
    { slider: FOUR_STOP_SLIDER, chatThinkingLevel: "high" },
  );
  assert.equal(props?.slider_stop, "2");
  assert.equal(props?.slider_stop_count, 4);
  assert.equal(props?.thinking, "high");
  assert.doesNotMatch(JSON.stringify(props), /Careful|stop_0/u);
});

test("the chat's own level picks the stop, and a private model's stop sends only its number", async (t) => {
  // Sent with the per-model level, but the chat itself has no level: no stop of this model matches.
  const custom = await sliderProps(
    t,
    { providerId: "anthropic", model: "claude-sonnet-4-5", thinkingLevel: "low" },
    { slider: FOUR_STOP_SLIDER },
  );
  assert.equal(custom?.slider_stop, "custom");
  assert.equal(custom?.slider_stop_count, 4);

  const privateStop = await sliderProps(
    t,
    { providerId: "my-private-gateway", model: "secret-model" },
    { slider: FOUR_STOP_SLIDER },
  );
  assert.equal(privateStop?.slider_stop, "4");
  assert.equal(privateStop?.provider_id, "custom");
  assert.doesNotMatch(JSON.stringify(privateStop), /my-private-gateway|secret-model|Private/u);
});

test("without a readable slider the message is still counted, with no slider properties", async (t) => {
  for (const read of [
    undefined,
    { slider: undefined },
    {
      slider: {
        version: 1,
        stops: [{ id: "stop_00000001", label: "Only one" }],
        homeStopId: "stop_00000001",
      },
    },
    new Error("config unreadable"),
  ]) {
    const props = await sliderProps(
      t,
      { providerId: "anthropic", model: "claude-sonnet-4-5" },
      read,
    );
    assert.equal(props?.origin, "desktop");
    assert.equal("slider_stop" in (props ?? {}), false);
    assert.equal("slider_stop_count" in (props ?? {}), false);
  }
});

test("a delayed message cannot move to a replacement analytics sender", async (t) => {
  const first = captureAnalyticsEvents(t);
  let finish!: (value: boolean) => void;
  const workspace = new Promise<boolean>((resolve) => {
    finish = resolve;
  });
  reportChatMessageSent({
    providerId: "anthropic",
    model: "unlisted",
    origin: "desktop",
    inWorkspace: () => workspace,
  });
  const replacement = captureAnalyticsEvents(t);
  finish(true);
  await analyticsSettled();
  assert.deepEqual(first, []);
  assert.deepEqual(replacement, []);
  reportChatMessageSent({
    providerId: "anthropic",
    model: "unlisted",
    origin: "desktop",
    inWorkspace: () => false,
  });
  await analyticsSettled();
  assert.equal(replacement.length, 1);
});

test("an action before any sender exists cannot be reported by a sender registered later", async (t) => {
  setAnalyticsReporter(undefined);
  let finish!: (value: boolean) => void;
  const workspace = new Promise<boolean>((resolve) => {
    finish = resolve;
  });
  reportChatMessageSent({
    providerId: "anthropic",
    model: "unlisted",
    origin: "desktop",
    inWorkspace: () => workspace,
  });
  const later = captureAnalyticsEvents(t);
  finish(true);
  await analyticsSettled();
  assert.deepEqual(later, []);
});

test("a message carrying design comments reports only how many, from the person's latest message", (t) => {
  const events = captureAnalyticsEvents(t);
  const block = (count: number) =>
    `<attached-design-comments>\nComments the person made.\n${JSON.stringify(
      Array.from({ length: count }, (_, index) => ({
        commentId: `c${index}`,
        note: "Make the button primary at /Users/person",
      })),
    )}\n</attached-design-comments>`;
  reportDesignCommentsSent([{ role: "user", content: `Fix these\n\n${block(3)}` }]);
  reportDesignCommentsSent([
    { role: "user", content: block(12) },
    { role: "assistant", content: "Done." },
    { role: "user", content: "Thanks, nothing attached this time" },
  ]);
  reportDesignCommentsSent([{ role: "user", content: block(1) }]);
  assert.deepEqual(events, [
    { event: "design_comments_sent", props: { count_bucket: "2-3" } },
    { event: "design_comments_sent", props: { count_bucket: "1" } },
  ]);
});

test("goal events carry only their source, outcome and round bucket", async (t) => {
  const events = captureAnalyticsEvents(t);
  reportAnalyticsEvent("goal_started", { source: "menu" });
  reportAnalyticsEvent("goal_settled", { outcome: "paused", rounds: goalRoundBucket(50) });
  reportAnalyticsEvent("goal_settled", { outcome: "done", rounds: goalRoundBucket(7) });
  // An objective or a raw count is never a property the registry keeps.
  reportAnalyticsEvent("goal_started", { source: "Ship the release" } as never);
  reportAnalyticsEvent("goal_settled", { outcome: "done", rounds: "37" } as never);
  await analyticsSettled();
  assert.deepEqual(events, [
    { event: "goal_started", props: { source: "menu" } },
    { event: "goal_settled", props: { outcome: "paused", rounds: "50" } },
    { event: "goal_settled", props: { outcome: "done", rounds: "6-10" } },
    { event: "goal_started", props: undefined },
    { event: "goal_settled", props: undefined },
  ]);
});

test("design_md_linted carries only its two count buckets", async (t) => {
  const events = captureAnalyticsEvents(t);
  reportAnalyticsEvent("design_md_linted", { errors_bucket: "0", warnings_bucket: "2-3" });
  // A raw count or a file path is never a value the registry keeps.
  reportAnalyticsEvent("design_md_linted", { errors_bucket: "7", warnings_bucket: "0" } as never);
  reportAnalyticsEvent("design_md_linted", {
    errors_bucket: "0",
    warnings_bucket: "0",
    path: "/Users/person/DESIGN.md",
  } as never);
  await analyticsSettled();
  assert.deepEqual(events, [
    { event: "design_md_linted", props: { errors_bucket: "0", warnings_bucket: "2-3" } },
    { event: "design_md_linted", props: undefined },
    { event: "design_md_linted", props: { errors_bucket: "0", warnings_bucket: "0" } },
  ]);
});

test("design_md_drafted carries only where the draft came from", async (t) => {
  const events = captureAnalyticsEvents(t);
  reportAnalyticsEvent("design_md_drafted", { source: "app" });
  // 3d: a design app's DESIGN.md drafted from the project it mocks.
  reportAnalyticsEvent("design_md_drafted", { source: "mock" });
  reportAnalyticsEvent("design_md_drafted", { source: "design-app/DESIGN.md" } as never);
  await analyticsSettled();
  assert.deepEqual(events, [
    { event: "design_md_drafted", props: { source: "app" } },
    { event: "design_md_drafted", props: { source: "mock" } },
    { event: "design_md_drafted", props: undefined },
  ]);
});

test("design_app_scaffolded carries only the kind and the outcome", async (t) => {
  const events = captureAnalyticsEvents(t);
  reportAnalyticsEvent("design_app_scaffolded", { kind: "react-nonweb", outcome: "added" });
  reportAnalyticsEvent("design_app_scaffolded", { kind: "starter", outcome: "declined" });
  // A folder is stripped, and an outcome the registry doesn't name drops the properties.
  reportAnalyticsEvent("design_app_scaffolded", {
    kind: "starter",
    outcome: "failed",
    folder: "design-app",
  } as never);
  reportAnalyticsEvent("design_app_scaffolded", { kind: "starter", outcome: "existing" } as never);
  await analyticsSettled();
  assert.deepEqual(events, [
    { event: "design_app_scaffolded", props: { kind: "react-nonweb", outcome: "added" } },
    { event: "design_app_scaffolded", props: { kind: "starter", outcome: "declined" } },
    { event: "design_app_scaffolded", props: { kind: "starter", outcome: "failed" } },
    { event: "design_app_scaffolded", props: undefined },
  ]);
});

test("design_point_used accepts inspect, ask and comment and drops anything else", async (t) => {
  const events = captureAnalyticsEvents(t);
  for (const action of ["inspect", "ask", "comment"] as const)
    reportAnalyticsEvent("design_point_used", { action });
  // A selector is stripped, and an action the registry doesn't name drops the properties.
  reportAnalyticsEvent("design_point_used", { action: "ask", selector: "main > h1" } as never);
  reportAnalyticsEvent("design_point_used", { action: "measure" } as never);
  await analyticsSettled();
  assert.deepEqual(events, [
    { event: "design_point_used", props: { action: "inspect" } },
    { event: "design_point_used", props: { action: "ask" } },
    { event: "design_point_used", props: { action: "comment" } },
    { event: "design_point_used", props: { action: "ask" } },
    { event: "design_point_used", props: undefined },
  ]);
});

test("design_drift_checked accepts only count_bucket from COUNT_BUCKETS", async (t) => {
  const events = captureAnalyticsEvents(t);
  for (const bucket of ["0", "1", "2-3", "4-10", "11+"] as const)
    reportAnalyticsEvent("design_drift_checked", { count_bucket: bucket });
  // A token name or route is stripped, and a raw count drops the properties.
  reportAnalyticsEvent("design_drift_checked", {
    count_bucket: "1",
    token: "colors.primary",
    route: "/pricing",
  } as never);
  reportAnalyticsEvent("design_drift_checked", { count_bucket: "7" } as never);
  await analyticsSettled();
  assert.deepEqual(events, [
    { event: "design_drift_checked", props: { count_bucket: "0" } },
    { event: "design_drift_checked", props: { count_bucket: "1" } },
    { event: "design_drift_checked", props: { count_bucket: "2-3" } },
    { event: "design_drift_checked", props: { count_bucket: "4-10" } },
    { event: "design_drift_checked", props: { count_bucket: "11+" } },
    { event: "design_drift_checked", props: { count_bucket: "1" } },
    { event: "design_drift_checked", props: undefined },
  ]);
});

test("design_direction_adopted carries no properties", async (t) => {
  const events = captureAnalyticsEvents(t);
  reportAnalyticsEvent("design_direction_adopted", {});
  // A route, a file count or the direction's number is stripped; the event is still kept.
  reportAnalyticsEvent("design_direction_adopted", { route: "/pricing", files: 2 } as never);
  reportAnalyticsEvent("design_direction_adopted", { n: 2 } as never);
  await analyticsSettled();
  assert.deepEqual(events, [
    { event: "design_direction_adopted", props: {} },
    { event: "design_direction_adopted", props: {} },
    { event: "design_direction_adopted", props: {} },
  ]);
});

test("design_app_started is sent with framework, manager and outcome", async (t) => {
  const events = captureAnalyticsEvents(t);
  reportAnalyticsEvent("design_app_started", {
    framework: "vite",
    manager: "pnpm",
    outcome: "running",
  });
  reportAnalyticsEvent("design_app_started", {
    framework: "next",
    manager: "npm",
    outcome: "crashed",
  });
  await analyticsSettled();
  assert.deepEqual(events, [
    {
      event: "design_app_started",
      props: { framework: "vite", manager: "pnpm", outcome: "running" },
    },
    {
      event: "design_app_started",
      props: { framework: "next", manager: "npm", outcome: "crashed" },
    },
  ]);
});

test("design_app_started is sent without manager", async (t) => {
  const events = captureAnalyticsEvents(t);
  reportAnalyticsEvent("design_app_started", { framework: "astro", outcome: "failed" });
  await analyticsSettled();
  assert.deepEqual(events, [
    { event: "design_app_started", props: { framework: "astro", outcome: "failed" } },
  ]);
});

test("design_app_frame_added is sent with its source and device bucket", async (t) => {
  const events = captureAnalyticsEvents(t);
  reportAnalyticsEvent("design_app_frame_added", { source: "person", device_bucket: "phone" });
  reportAnalyticsEvent("design_app_frame_added", { source: "aiden", device_bucket: "desktop" });
  await analyticsSettled();
  assert.deepEqual(events, [
    { event: "design_app_frame_added", props: { source: "person", device_bucket: "phone" } },
    { event: "design_app_frame_added", props: { source: "aiden", device_bucket: "desktop" } },
  ]);
});

test("design_app_frame_added drops the payload for a source or device outside its lists", async (t) => {
  const events = captureAnalyticsEvents(t);
  reportAnalyticsEvent("design_app_frame_added", {
    source: "bot",
    device_bucket: "phone",
  } as never);
  reportAnalyticsEvent("design_app_frame_added", {
    source: "person",
    device_bucket: "watch",
  } as never);
  await analyticsSettled();
  assert.deepEqual(events, [
    { event: "design_app_frame_added", props: undefined },
    { event: "design_app_frame_added", props: undefined },
  ]);
});

test("design_app_frame_added never carries the route, app or framework", async (t) => {
  const events = captureAnalyticsEvents(t);
  reportAnalyticsEvent("design_app_frame_added", {
    source: "aiden",
    device_bucket: "laptop",
    route: "/x",
    appRoot: "apps/web",
    framework: "next",
  } as never);
  await analyticsSettled();
  assert.deepEqual(events, [
    { event: "design_app_frame_added", props: { source: "aiden", device_bucket: "laptop" } },
  ]);
});

test("design_app_started drops an unknown framework, manager or outcome, and any other property", async (t) => {
  const events = captureAnalyticsEvents(t);
  // A framework, manager or outcome outside the registry's lists is never kept.
  reportAnalyticsEvent("design_app_started", {
    framework: "my-framework",
    outcome: "running",
  } as never);
  reportAnalyticsEvent("design_app_started", {
    framework: "vite",
    manager: "deno",
    outcome: "running",
  } as never);
  reportAnalyticsEvent("design_app_started", { framework: "vite", outcome: "stopped" } as never);
  // An app root, a script or a port is never sent.
  reportAnalyticsEvent("design_app_started", {
    framework: "vite",
    outcome: "running",
    appRoot: "apps/web",
    script: "dev",
    port: 5173,
  } as never);
  await analyticsSettled();
  assert.deepEqual(events, [
    // A required property out of its list drops the payload; an optional one drops only itself.
    { event: "design_app_started", props: undefined },
    { event: "design_app_started", props: { framework: "vite", outcome: "running" } },
    { event: "design_app_started", props: undefined },
    { event: "design_app_started", props: { framework: "vite", outcome: "running" } },
  ]);
});
