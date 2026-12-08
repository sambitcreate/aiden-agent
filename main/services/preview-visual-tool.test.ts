import assert from "node:assert/strict";
import { test } from "node:test";
import type { AgentTool, AgentToolResult } from "@earendil-works/pi-agent-core";
import {
  createGenerativeUiExtension,
  GENERATIVE_UI_TOOL_NAME,
  PREVIEW_VISUAL_TOOL_NAME,
  type GenerativeUiExtensionOptions,
} from "./generative-ui-extension.js";
import { RENDER_UI_TOOL_NAME } from "../../renderer/shared/generative-ui.js";
import type { SnapshotVisual, VisualPreviewOutcome } from "./visual-snapshot-core.js";
import { previewVisualSnapshot } from "./visual-snapshot-service.js";
import { workspaceToolApproval } from "./approval-gate/workspace-tool-approval.js";
import { bringsOutsideContent } from "./approval-gate/tool-classes.js";
import { deferred } from "../shared/async-test-support.js";

const PNG = Buffer.from(
  "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==",
  "base64",
);

function captured(overrides: { height?: number; errors?: string[] } = {}): VisualPreviewOutcome {
  return {
    status: "captured",
    image: { bytes: PNG, mimeType: "image/png", height: 420, ...overrides },
  };
}

function build(options: Partial<GenerativeUiExtensionOptions> = {}) {
  const captures: SnapshotVisual[] = [];
  let next: () => VisualPreviewOutcome | Promise<VisualPreviewOutcome> = () => captured();
  const extension = createGenerativeUiExtension({
    workspaceRoot: undefined,
    onArtifact: () => undefined,
    onUiVisual: () => undefined,
    supportsImages: true,
    capturePreview: async (visual) => {
      captures.push(visual);
      return next();
    },
    ...options,
  });
  const tool = (name: string): AgentTool => {
    const found = extension.tools?.find((candidate) => candidate.name === name);
    assert.ok(found, `${name} is declared`);
    return found;
  };
  return {
    captures,
    respond(outcome: () => VisualPreviewOutcome | Promise<VisualPreviewOutcome>) {
      next = outcome;
    },
    draw: (title: string, layout?: "wide") =>
      tool(GENERATIVE_UI_TOOL_NAME).execute(`call-${title}`, {
        title,
        html: `<p>${title}</p>`,
        ...(layout ? { layout } : {}),
      }),
    drawUi: (title: string) =>
      tool(RENDER_UI_TOOL_NAME).execute(`ui-${title}`, {
        title,
        markup: `<Visual><Text>${title}</Text></Visual>`,
      }),
    preview: (title: string, signal?: AbortSignal) =>
      tool(PREVIEW_VISUAL_TOOL_NAME).execute("preview", { title }, signal),
  };
}

function texts(result: AgentToolResult<unknown>): string {
  return result.content.flatMap((part) => (part.type === "text" ? [part.text] : [])).join("\n");
}

function images(result: AgentToolResult<unknown>) {
  return result.content.filter((part) => part.type === "image");
}

test("preview_visual returns the picture, height and page errors of an HTML visual drawn in this reply", async () => {
  const host = build();
  await host.draw("Revenue", "wide");
  host.respond(() => captured({ height: 512, errors: ["Uncaught TypeError: x is undefined"] }));
  const result = await host.preview("Revenue");

  assert.equal(host.captures.length, 1);
  const visual = host.captures[0]!;
  assert.equal(visual.kind, "html");
  assert.equal(visual.title, "Revenue");
  assert.equal(visual.layout, "wide");
  // The capture reads the staged HTML by the same media id the chat placed.
  assert.match(visual.visualId, /^[a-f0-9]{64}$/u);

  const summary = texts(result);
  assert.match(summary, /"Revenue".*wide layout.*1024px wide.*512px tall/su);
  assert.match(summary, /Uncaught TypeError: x is undefined/u);
  assert.deepEqual(images(result), [
    { type: "image", data: PNG.toString("base64"), mimeType: "image/png" },
  ]);
});

test("preview_visual draws a native visual from the tree render_ui presented", async () => {
  const host = build();
  await host.drawUi("Board");
  const result = await host.preview("Board");
  const visual = host.captures[0]!;
  assert.equal(visual.kind, "ui");
  assert.equal(visual.kind === "ui" ? visual.visual.title : "", "Board");
  assert.match(texts(result), /render_ui, column layout.*720px wide.*420px tall/su);
  assert.doesNotMatch(texts(result), /logged no errors/u, "native visuals report in render_ui");
  assert.equal(images(result).length, 1);
});

test("a model without image input gets the measurements only", async () => {
  const host = build({ supportsImages: false });
  await host.draw("Chart");
  const result = await host.preview("Chart");
  assert.equal(images(result).length, 0);
  assert.match(texts(result), /420px tall/u);
  assert.match(texts(result), /cannot view images/u);
});

test("a visual at the height limit, or at the least height, is called out", async () => {
  const host = build();
  await host.draw("Tall");
  host.respond(() => captured({ height: 1600 }));
  assert.match(texts(await host.preview("Tall")), /1600px limit/u);
  await host.draw("Empty");
  host.respond(() => captured({ height: 64 }));
  assert.match(texts(await host.preview("Empty")), /not empty or collapsed/u);
});

test("an unknown title names the visuals this reply drew", async () => {
  const host = build();
  await assert.rejects(host.preview("Nope"), /No visual titled "Nope".*None has been drawn yet/su);
  await host.draw("Plan");
  await host.drawUi("Steps");
  await assert.rejects(host.preview("Nope"), /Drawn so far: "Plan", "Steps"\./u);
  assert.equal(host.captures.length, 0);
});

test("a visual whose draw the host did not show cannot be previewed", async () => {
  const host = build({ onArtifact: () => false });
  await host.draw("Hidden");
  await assert.rejects(host.preview("Hidden"), /No visual titled "Hidden"/u);
});

test("each version is previewed once; a redraw under the same title allows another look", async () => {
  const host = build();
  await host.draw("Plan");
  await host.preview("Plan");
  const again = await host.preview("Plan");
  assert.match(texts(again), /already previewed this version/u);
  assert.equal(images(again).length, 0);
  assert.equal(host.captures.length, 1);

  await host.draw("Plan");
  await host.preview("Plan");
  assert.equal(host.captures.length, 2);
});

test("a preview waits for a draw still running in the same step", async () => {
  const shown = deferred();
  const host = build({
    onUiVisual: async () => {
      await shown.promise;
    },
  });
  const drawing = host.drawUi("Late");
  const previewing = host.preview("Late");
  shown.resolve();
  await drawing;
  const result = await previewing;
  assert.equal(host.captures[0]?.title, "Late");
  assert.equal(images(result).length, 1);
});

test("a preview listed before the draw it checks, in one parallel step, still sees it", async () => {
  const host = build();
  // Both calls start in the same tick, the preview first.
  const previewing = host.preview("First");
  const drawing = host.draw("First");
  await drawing;
  const result = await previewing;
  assert.equal(host.captures[0]?.title, "First");
  assert.equal(images(result).length, 1);
});

test("failed previews answer in text, and a version that fails twice is not tried again", async () => {
  const host = build();
  await host.draw("Spinner");
  host.respond(() => ({ status: "timeout", timeoutMs: 8000 }));
  assert.match(texts(await host.preview("Spinner")), /could not capture "Spinner" within 8 s/u);
  host.respond(() => ({ status: "failed", message: "The visual drew nothing to capture." }));
  assert.match(
    texts(await host.preview("Spinner")),
    /drew nothing to capture.*will not be previewed again/su,
  );
  host.respond(() => captured());
  assert.match(texts(await host.preview("Spinner")), /already tried.*2 times/u);
  assert.equal(host.captures.length, 2, "a third try draws nothing");

  // A redraw is a new version with its own tries.
  await host.draw("Spinner");
  host.respond(() => ({ status: "timeout", timeoutMs: 14000, queued: true }));
  assert.match(texts(await host.preview("Spinner")), /stayed busy for 14 s/u);
  host.respond(() => ({ status: "unavailable" }));
  assert.match(texts(await host.preview("Spinner")), /cannot draw previews right now/u);

  await host.draw("Spinner");
  host.respond(() => ({ status: "cancelled" }));
  await assert.rejects(host.preview("Spinner"), /cancelled/u);
  // A cancelled call is not a try.
  host.respond(() => captured());
  assert.equal(images(await host.preview("Spinner")).length, 1);
});

test("without a capture window the tool is still declared and says so", async () => {
  const extension = createGenerativeUiExtension({
    workspaceRoot: undefined,
    onArtifact: () => undefined,
  });
  const tool = extension.tools?.find((candidate) => candidate.name === PREVIEW_VISUAL_TOOL_NAME);
  await extension.tools
    ?.find((candidate) => candidate.name === GENERATIVE_UI_TOOL_NAME)!
    .execute("c1", { title: "Map", html: "<p>map</p>" });
  assert.match(texts(await tool!.execute("p1", { title: "Map" })), /cannot draw previews/u);
  // In a process with no installed queue, the service answers unavailable too.
  assert.deepEqual(
    await previewVisualSnapshot({
      chatId: "chat",
      visual: { kind: "html", visualId: "m", title: "Map" },
    }),
    { status: "unavailable" },
  );
});

test("preview_visual is read-only: it runs without a card and brings no outside content", () => {
  for (const mode of ["ask", "auto", "never"] as const) {
    const decision = workspaceToolApproval({
      toolName: PREVIEW_VISUAL_TOOL_NAME,
      args: { title: "Plan" },
      permission: "ask",
      workspaceId: "w1",
      approval: { mode, macGrants: new Set() },
      judgeAvailable: true,
    });
    assert.deepEqual(decision, { decision: { outcome: "allow" } }, mode);
  }
  assert.equal(bringsOutsideContent(PREVIEW_VISUAL_TOOL_NAME), false);
});

test("parallel preview_visual calls for the same version capture once and do not race", async () => {
  const host = build();
  await host.draw("Parallel Chart");
  const gate = deferred<VisualPreviewOutcome>();
  host.respond(() => gate.promise);

  const first = host.preview("Parallel Chart");
  await new Promise((resolve) => setTimeout(resolve, 10));
  const second = await host.preview("Parallel Chart");
  assert.equal(host.captures.length, 1);
  assert.match(texts(second), /already running/u);

  gate.resolve(captured());
  assert.equal(images(await first).length, 1);
});
