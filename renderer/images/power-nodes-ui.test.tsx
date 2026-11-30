import "../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import { ReactFlowProvider } from "@xyflow/react";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import * as React from "react";
import { parseWorkflowDocV1 } from "../../main/services/create-images/workflow-schema";
import type { CanvasKeyEvent } from "../canvas/canvas-keymap-core";
import { openLayer } from "../lib/layer-stack";
import type { ImageModelOption, LlmModelOption } from "../shared/images/port";
import type { AttemptSnapshot, OutputRef } from "../shared/images/run-types";
import { IMAGE_NODE_TYPES, WORKFLOW_GROUP_COLORS, type WorkflowDocV1, type WorkflowNode } from "../shared/images/schema";
import { WORKFLOW_TEMPLATES, type ImageWorkflowTemplate } from "../shared/images/templates";
import { CanvasContextMenu, clampContextMenuPosition } from "./canvas-context-menu";
import {
  WorkflowEditorProviders,
  areFlowNodePropsEqual,
  type WorkflowEditorActionsValue,
  type WorkflowEditorCatalogValue,
  type WorkflowEditorRunValue,
  type WorkflowEditorUiValue,
} from "./editor-context";
import { computeMouseWheelViewport } from "./editor-core";
import { formatImportToast } from "./images-home";
import { ModelPicker } from "./model-picker";
import {
  fitAnnotationCanvasDimensions,
  parseAnnotationStrokes,
  renderAnnotationCanvas,
  serializeAnnotationStrokes,
  type AnnotationStroke,
} from "./nodes/annotation-canvas-core";
import { AnnotationEditorDialog, AnnotationNodeBody } from "./nodes/annotation-node";
import { GenerateImageNodeBody } from "./nodes/generate-image-node";
import { GroupNodeBody } from "./nodes/group-node";
import { ImageCompareNodeBody } from "./nodes/image-compare-node";
import { LlmPromptNodeBody } from "./nodes/llm-prompt-node";
import { EditableNodeTitle } from "./nodes/node-frame";
import {
  PromptListNodeBody,
  applyBulkPromptList,
  mergePastedPromptList,
} from "./nodes/prompt-list-node";
import { PromptNode, PromptNodeBody } from "./nodes/prompt-node";
import {
  MORE_ADDABLE_NODES,
  NODE_COMPONENTS,
  PRIMARY_ADDABLE_NODES,
  createWorkflowNode,
} from "./nodes/registry";
import {
  QUICK_ADD_NODE_ENTRIES,
  QuickAddMenu,
  filterQuickAddNodes,
  isEmptyCanvasPaneTarget,
} from "./quick-add-menu";
import { TemplatesExplorerGrid } from "./templates-dialog";
import { resolveQuickAddNodeKey, resolveRunWorkflowKey } from "./use-canvas-shortcuts";
import { formatExportToast } from "./workflow-editor";

afterEach(() => cleanup());

const noop = () => undefined;

test("registry registers all 9 node types, splits toolbar into primary + more, and creates schema-valid nodes", () => {
  for (const type of IMAGE_NODE_TYPES) {
    assert.ok(NODE_COMPONENTS[type], `Missing component for ${type}`);
  }
  assert.deepEqual(
    PRIMARY_ADDABLE_NODES.map((entry) => entry.type),
    ["prompt", "image-input", "generate-image", "output"],
  );
  assert.deepEqual(
    MORE_ADDABLE_NODES.map((entry) => entry.type),
    ["prompt-list", "llm-prompt", "annotation", "image-compare", "group"],
  );
  const doc: WorkflowDocV1 = {
    schemaVersion: 1,
    id: "wf-all",
    title: "All 9 Nodes",
    revision: 1,
    createdAt: 0,
    updatedAt: 0,
    settings: { concurrency: 2 },
    nodes: IMAGE_NODE_TYPES.map((type, index) =>
      createWorkflowNode(type, `node-${index}`, { x: index * 120, y: 0 }, { provider: "openrouter", id: "google/gemini-3.1-flash-image" }),
    ),
    edges: [],
  };
  const parsed = parseWorkflowDocV1(doc);
  assert.equal(parsed.ok, true);
});

test("ImageCompareNodeBody renders placeholders when unconnected, supports keyboard split slider, and switches to side-by-side", () => {
  const modes: string[] = [];
  const { rerender } = render(
    <ImageCompareNodeBody mode="slider" imageA={null} imageB={null} onModeChange={(mode) => modes.push(mode)} />,
  );
  assert.ok(screen.getByText(/Connect Image A and Image B to compare/u));

  const imgA = { assetId: "a".repeat(64), url: "aiden-asset://grant/a" };
  const imgB = { assetId: "b".repeat(64), url: "aiden-asset://grant/b" };
  rerender(
    <ImageCompareNodeBody mode="slider" imageA={imgA} imageB={imgB} onModeChange={(mode) => modes.push(mode)} />,
  );
  const slider = screen.getByRole("slider", { name: "Compare split position" });
  assert.equal(slider.getAttribute("aria-valuenow"), "50");
  fireEvent.keyDown(slider, { key: "ArrowRight", shiftKey: true });
  assert.equal(slider.getAttribute("aria-valuenow"), "60");
  fireEvent.keyDown(slider, { key: "Home" });
  assert.equal(slider.getAttribute("aria-valuenow"), "0");
  fireEvent.keyDown(slider, { key: "End" });
  assert.equal(slider.getAttribute("aria-valuenow"), "100");

  fireEvent.click(screen.getByRole("button", { name: "Side-by-Side" }));
  assert.deepEqual(modes, ["side-by-side"]);

  rerender(
    <ImageCompareNodeBody mode="side-by-side" imageA={imgA} imageB={null} onModeChange={(mode) => modes.push(mode)} />,
  );
  assert.equal(screen.getByAltText("Image A").getAttribute("src"), "aiden-asset://grant/a");
  assert.ok(screen.getByText("Image B"));
});

test("Annotation canvas core parses, serializes within bounds, fits dimensions, and draws all stroke types", () => {
  const strokes: AnnotationStroke[] = [
    { kind: "brush", color: "#ef4444", width: 6, points: [{ x: 10, y: 10 }, { x: 40, y: 30 }] },
    { kind: "arrow", color: "#2563eb", width: 4, start: { x: 10, y: 50 }, end: { x: 90, y: 50 } },
    { kind: "rect", color: "#16a34a", width: 4, start: { x: 20, y: 20 }, end: { x: 80, y: 70 } },
    { kind: "text", color: "#111827", width: 6, at: { x: 30, y: 30 }, text: "Make brighter" },
  ];
  const serialized = serializeAnnotationStrokes(strokes);
  assert.deepEqual(parseAnnotationStrokes(serialized), strokes);
  assert.deepEqual(parseAnnotationStrokes("not-json"), []);

  assert.deepEqual(fitAnnotationCanvasDimensions(2048, 1024, 1024), { width: 1024, height: 512 });
  assert.deepEqual(fitAnnotationCanvasDimensions(400, 300, 1024), { width: 400, height: 300 });

  const calls: string[] = [];
  const fakeCtx = {
    clearRect: () => calls.push("clearRect"),
    drawImage: () => calls.push("drawImage"),
    fillRect: () => calls.push("fillRect"),
    strokeRect: () => calls.push("strokeRect"),
    save: () => calls.push("save"),
    restore: () => calls.push("restore"),
    beginPath: () => calls.push("beginPath"),
    moveTo: () => calls.push("moveTo"),
    lineTo: () => calls.push("lineTo"),
    arc: () => calls.push("arc"),
    stroke: () => calls.push("stroke"),
    fill: () => calls.push("fill"),
    strokeText: () => calls.push("strokeText"),
    fillText: () => calls.push("fillText"),
    strokeStyle: "",
    fillStyle: "",
    lineWidth: 1,
    lineCap: "butt",
    lineJoin: "miter",
    font: "",
    textBaseline: "alphabetic",
  } as unknown as CanvasRenderingContext2D;

  renderAnnotationCanvas(fakeCtx, { width: 200, height: 150 }, strokes, "annotate", null);
  assert.ok(calls.includes("strokeRect"));
  assert.ok(calls.includes("fillText"));
  assert.ok(calls.includes("strokeText"));

  calls.length = 0;
  renderAnnotationCanvas(fakeCtx, { width: 200, height: 150 }, strokes, "mask", null);
  assert.ok(calls.includes("fillRect"));
  assert.ok(!calls.includes("strokeRect"));
});

test("AnnotationNodeBody and AnnotationEditorDialog support tools, mode switching, undo/clear, and saving PNG bytes", async () => {
  let opened = 0;
  let cleared = 0;
  const { rerender } = render(
    <AnnotationNodeBody
      mode="annotate"
      sourceImage={{ assetId: "a".repeat(64), url: "aiden-asset://grant/src" }}
      onAnnotate={() => { opened += 1; }}
    />,
  );
  assert.equal(screen.getByAltText("Source image").getAttribute("src"), "aiden-asset://grant/src");
  fireEvent.click(screen.getByRole("button", { name: "Annotate…" }));
  assert.equal(opened, 1);

  rerender(
    <AnnotationNodeBody
      mode="mask"
      annotatedAssetId={"b".repeat(64)}
      annotatedUrl="aiden-asset://grant/ann"
      sourceImage={null}
      onAnnotate={() => { opened += 1; }}
      onClear={() => { cleared += 1; }}
    />,
  );
  assert.equal(screen.getByAltText("Annotated image").getAttribute("src"), "aiden-asset://grant/ann");
  assert.ok(screen.getByText("Mask"));
  fireEvent.click(screen.getByRole("button", { name: "Clear" }));
  assert.equal(cleared, 1);
  cleanup();

  // Interactive AnnotationEditorDialog with mocked canvas toBlob on the rendered canvas element
  const saved: { pngBytes: Uint8Array; strokesJson: string; mode: string }[] = [];
  render(
    <AnnotationEditorDialog
      open
      onOpenChange={noop}
      initialMode="annotate"
      initialStrokesJson={JSON.stringify([
        { kind: "brush", color: "#ef4444", width: 6, points: [{ x: 1, y: 1 }, { x: 5, y: 5 }] },
      ])}
      onSave={async (payload) => {
        saved.push(payload);
      }}
    />,
  );
  const canvas = screen.getByLabelText("Annotation drawing canvas") as HTMLCanvasElement;
  canvas.toBlob = (callback: BlobCallback) => {
    callback(new Blob([new Uint8Array([137, 80, 78, 71])], { type: "image/png" }));
  };
  assert.ok(screen.getByRole("button", { name: "Brush" }));
  assert.ok(screen.getByRole("button", { name: "Arrow" }));
  assert.ok(screen.getByRole("button", { name: "Rectangle" }));
  assert.ok(screen.getByRole("button", { name: "Text" }));

  fireEvent.click(screen.getByRole("button", { name: "Mask" }));
  fireEvent.click(screen.getByRole("button", { name: "Save Annotation" }));

  await waitFor(() => assert.equal(saved.length, 1));
  assert.equal(saved[0]?.mode, "mask");
  assert.deepEqual([...(saved[0]?.pngBytes ?? [])], [137, 80, 78, 71]);
  assert.equal(parseAnnotationStrokes(saved[0]?.strokesJson).length, 1);
  cleanup();

  // When sourceAssetId is provided, AnnotationEditorDialog loads bytes via loadSourceBytes
  // into a same-origin blob URL (never setting crossOrigin on aiden-asset://) and revokes it on unmount.
  const requestedAssets: string[] = [];
  const createdUrls: string[] = [];
  const revokedUrls: string[] = [];
  const origCreateObjectURL = URL.createObjectURL;
  const origRevokeObjectURL = URL.revokeObjectURL;
  URL.createObjectURL = () => {
    const fakeUrl = `blob:aiden-test-${createdUrls.length + 1}`;
    createdUrls.push(fakeUrl);
    return fakeUrl;
  };
  URL.revokeObjectURL = (url: string) => {
    revokedUrls.push(url);
  };
  try {
    const assetId = "c".repeat(64);
    const { unmount } = render(
      <AnnotationEditorDialog
        open
        onOpenChange={noop}
        sourceAssetId={assetId}
        sourceUrl="aiden-asset://grant/ignored-when-asset-id-present"
        loadSourceBytes={async (id) => {
          requestedAssets.push(id);
          return { bytes: new Uint8Array([137, 80, 78, 71]), mimeType: "image/png" };
        }}
        initialMode="annotate"
        onSave={noop}
      />,
    );
    await waitFor(() => assert.equal(createdUrls.length, 1));
    assert.deepEqual(requestedAssets, [assetId]);
    unmount();
    assert.deepEqual(revokedUrls, createdUrls);
  } finally {
    URL.createObjectURL = origCreateObjectURL;
    URL.revokeObjectURL = origRevokeObjectURL;
  }
});

test("LlmPromptNodeBody shows presets, chat model picker, collapsible instructions, output preview, AttemptBadge, and LiveGuard Run from Here", () => {
  const patches: unknown[] = [];
  let ran = 0;
  const llmModels: LlmModelOption[] = [
    { provider: "openai", providerLabel: "OpenAI", model: "gpt-4o-mini", label: "GPT-4o Mini", supportsVision: true },
  ];
  const attempt: AttemptSnapshot = {
    nodeId: "llm-1",
    variant: 0,
    state: "succeeded",
    cancelRequested: false,
    truncated: false,
    output: [],
    mayHaveBeenBilled: false,
    textOutput: "A vivid cinematic greenhouse bathed in dawn light",
  };
  const { container } = render(
    <LlmPromptNodeBody
      preset="expand"
      llmModels={llmModels}
      lastOutput="Previous cached output"
      attempt={attempt}
      running={false}
      onPatch={(patch) => patches.push(patch)}
      onRunFromHere={() => { ran += 1; }}
    />,
  );

  assert.ok(screen.getByLabelText("Prompt preset"));
  assert.ok(screen.getByLabelText("Chat model"));
  // Live attempt textOutput takes precedence over lastOutput.
  assert.ok(screen.getByText("A vivid cinematic greenhouse bathed in dawn light"));
  assert.ok(screen.getByText("Done"));

  // Expand collapsible system instructions and type into textarea.
  const toggle = screen.getByRole("button", { name: /System instructions/u });
  assert.equal(toggle.getAttribute("aria-expanded"), "false");
  fireEvent.click(toggle);
  assert.equal(toggle.getAttribute("aria-expanded"), "true");
  const sysInput = screen.getByRole("textbox", { name: "System instructions" });
  fireEvent.change(sysInput, { target: { value: "Keep prompts concise" } });
  assert.deepEqual(patches, [{ systemPrompt: "Keep prompts concise" }]);

  // LiveGuard wraps Run from Here.
  const guarded = container.querySelector('[data-live-guard="you"]');
  assert.ok(guarded);
  const runBtn = screen.getByRole("button", { name: "Run from Here" });
  assert.ok(guarded.contains(runBtn));
  fireEvent.click(runBtn);
  assert.equal(ran, 1);
});

test("PromptListNodeBody manages 1-16 prompt items and displays variable badges, and PromptNodeBody shows ${var} badge", () => {
  const updates: { items: string[]; coalesce?: boolean }[] = [];
  const { rerender } = render(
    <PromptListNodeBody
      items={["A ${subject} in morning mist", "A ${subject} at ${time}"]}
      onChange={(items, coalesce) => updates.push({ items, coalesce })}
    />,
  );
  assert.ok(screen.getByText("2 prompts"));
  assert.ok(screen.getByText("${var} · 2"));

  fireEvent.change(screen.getByRole("textbox", { name: "Prompt 1" }), {
    target: { value: "A ceramic vase in morning mist" },
  });
  assert.deepEqual(updates[0], { items: ["A ceramic vase in morning mist", "A ${subject} at ${time}"], coalesce: true });

  fireEvent.click(screen.getByRole("button", { name: "Add prompt" }));
  assert.equal(updates[1]?.items.length, 3);
  assert.equal(updates[1]?.coalesce, false);

  fireEvent.click(screen.getByRole("button", { name: "Remove prompt 2" }));
  assert.deepEqual(updates[2], { items: ["A ${subject} in morning mist"], coalesce: false });

  // At 16 items, Add prompt is disabled.
  rerender(
    <PromptListNodeBody
      items={Array.from({ length: 16 }, (_, i) => `Prompt ${i + 1}`)}
      onChange={noop}
    />,
  );
  assert.equal(screen.getByRole("button", { name: "Add prompt" }).hasAttribute("disabled"), true);
  cleanup();

  // PromptNodeBody variable indicator pill
  const { rerender: rerenderPrompt } = render(<PromptNodeBody text="A plain sunset" onChange={noop} />);
  assert.equal(screen.queryByText(/\$\{/u), null);
  rerenderPrompt(<PromptNodeBody text="A ${style} portrait of ${subject}" onChange={noop} />);
  assert.ok(screen.getByText("${var} · 2"));
  rerenderPrompt(<PromptNodeBody text="A ${style} portrait" onChange={noop} />);
  assert.ok(screen.getByText("${style}"));
});

test("GroupNodeBody supports editable label, color attribute, collapse toggle, and LiveGuard Run Group button", () => {
  const patches: unknown[] = [];
  let ranGroup = 0;
  const { container, rerender } = render(
    <GroupNodeBody
      label="Lighting Pass"
      color="blue"
      collapsed={false}
      memberCount={3}
      selected
      running={false}
      onPatch={(patch) => patches.push(patch)}
      onRunGroup={() => { ranGroup += 1; }}
    />,
  );

  const frame = container.querySelector(".image-group-node");
  assert.equal(frame?.getAttribute("data-group-color"), "blue");
  assert.equal(frame?.getAttribute("data-collapsed"), "false");

  // LiveGuard wraps Run Group
  const guarded = container.querySelector('[data-live-guard="you"]');
  assert.ok(guarded);
  const runBtn = screen.getByRole("button", { name: "Run Group" });
  assert.ok(guarded.contains(runBtn));
  fireEvent.click(runBtn);
  assert.equal(ranGroup, 1);

  // Collapse toggle
  fireEvent.click(screen.getByRole("button", { name: "Collapse Lighting Pass" }));
  assert.deepEqual(patches[0], { collapsed: true });

  // Inline label editing
  fireEvent.click(screen.getByRole("button", { name: /Group label: Lighting Pass/u }));
  const input = screen.getByRole("textbox", { name: "Group label" });
  fireEvent.change(input, { target: { value: "Final Pass" } });
  fireEvent.keyDown(input, { key: "Enter" });
  assert.ok(patches.some((patch) => (patch as { label?: string }).label === "Final Pass"));

  // Collapsed state displays member count badge and disables Run Group while running.
  rerender(
    <GroupNodeBody
      label="Final Pass"
      color={WORKFLOW_GROUP_COLORS[4]}
      collapsed
      memberCount={3}
      selected={false}
      running
      onPatch={noop}
      onRunGroup={noop}
    />,
  );
  assert.ok(screen.getByText("3 nodes"));
  assert.equal(screen.getByRole("button", { name: "Run Group" }).hasAttribute("disabled"), true);
});

test("TemplatesExplorerGrid renders all 7 curated templates with metadata and fires onSelect", () => {
  const chosen: ImageWorkflowTemplate[] = [];
  render(<TemplatesExplorerGrid onSelect={(id) => chosen.push(id)} />);

  assert.equal(WORKFLOW_TEMPLATES.length, 7);
  for (const entry of WORKFLOW_TEMPLATES) {
    assert.ok(screen.getByText(entry.name), `Expected template "${entry.name}"`);
    assert.ok(screen.getByText(entry.description), `Expected description for "${entry.name}"`);
  }
  fireEvent.click(screen.getByText("A/B model compare"));
  fireEvent.click(screen.getByText("Annotate and edit"));
  assert.deepEqual(chosen, ["ab-model-compare", "annotate-and-edit"]);
});

test("Import/Export toast formatters and mouse-wheel zoom math behave cleanly", () => {
  const wf = {
    schemaVersion: 1 as const,
    id: "wf-1",
    title: "Studio Shoot",
    revision: 1,
    createdAt: 0,
    updatedAt: 0,
    nodes: [],
    edges: [],
    settings: { concurrency: 2 },
  };
  assert.deepEqual(formatImportToast({ ok: true, workflow: wf, warnings: [], source: "archive" }), {
    title: "Imported “Studio Shoot”",
  });
  assert.deepEqual(
    formatImportToast({ ok: true, workflow: wf, warnings: ["Skipped unknown node", "Fallback model"], source: "workflow-json" }),
    {
      title: "Imported “Studio Shoot” with 2 warnings",
      description: "Skipped unknown node (+1 more)",
    },
  );
  assert.equal(formatExportToast({ ok: true, assetCount: 0, savedId: "s1" }), "Exported workflow archive");
  assert.equal(formatExportToast({ ok: true, assetCount: 1, savedId: "s1" }), "Exported workflow archive with 1 image");
  assert.equal(formatExportToast({ ok: true, assetCount: 3, savedId: "s1" }), "Exported workflow archive with 3 images");

  // Mouse wheel zoom in (negative deltaY) keeps the cursor's flow coordinate fixed.
  const start = { x: 0, y: 0, zoom: 1 };
  const cursor = { x: 200, y: 100 };
  const zoomedIn = computeMouseWheelViewport(start, -120, cursor);
  assert.ok(zoomedIn.zoom > 1);
  const flowXAfter = (cursor.x - zoomedIn.x) / zoomedIn.zoom;
  const flowYAfter = (cursor.y - zoomedIn.y) / zoomedIn.zoom;
  assert.ok(Math.abs(flowXAfter - 200) < 1e-6);
  assert.ok(Math.abs(flowYAfter - 100) < 1e-6);
});

test("EditableNodeTitle activates inline editing on double-click, commits on Enter, and cancels on Escape", () => {
  const committed: string[] = [];
  let editing = false;
  const { rerender } = render(
    <EditableNodeTitle
      title="Prompt"
      defaultTitle="Prompt"
      editing={editing}
      onEditingChange={(next) => {
        editing = next;
      }}
      onCommit={(value) => committed.push(value)}
    />,
  );
  fireEvent.doubleClick(screen.getByText("Prompt"));
  assert.equal(editing, true);

  rerender(
    <EditableNodeTitle
      title="Prompt"
      defaultTitle="Prompt"
      editing
      onEditingChange={(next) => {
        editing = next;
      }}
      onCommit={(value) => committed.push(value)}
    />,
  );
  const input = screen.getByRole("textbox", { name: "Node title" });
  assert.ok(input.className.includes("nodrag") && input.className.includes("nopan"));
  fireEvent.change(input, { target: { value: "Hero Prompt" } });
  fireEvent.keyDown(input, { key: "Enter" });
  assert.deepEqual(committed, ["Hero Prompt"]);
  assert.equal(editing, false);

  // Escape discards draft without committing.
  editing = true;
  rerender(
    <EditableNodeTitle
      title="Hero Prompt"
      defaultTitle="Prompt"
      editing
      onEditingChange={(next) => {
        editing = next;
      }}
      onCommit={(value) => committed.push(value)}
    />,
  );
  const input2 = screen.getByRole("textbox", { name: "Node title" });
  fireEvent.change(input2, { target: { value: "Discarded" } });
  fireEvent.keyDown(input2, { key: "Escape" });
  assert.deepEqual(committed, ["Hero Prompt"]);
  assert.equal(editing, false);
});

test("CanvasContextMenu clamps positioning, supports pane/node/edge actions, keyboard Escape, and LiveGuard on Run triggers", () => {
  assert.deepEqual(clampContextMenuPosition({ x: 950, y: 610 }, { width: 1000, height: 640 }, { width: 220, height: 300 }), {
    x: 772,
    y: 332,
  });

  const events: string[] = [];
  const baseProps = {
    paneSize: { width: 1000, height: 700 },
    onClose: () => events.push("close"),
    canPaste: true,
    snapToGrid: true,
    hasNodes: true,
    onAddNode: (type: string) => events.push(`add:${type}`),
    onPasteAt: () => events.push("paste"),
    onSelectAll: () => events.push("select-all"),
    onAutoArrange: () => events.push("auto-arrange"),
    onFitView: () => events.push("fit-view"),
    onResetZoom: () => events.push("reset-zoom"),
    onToggleSnapToGrid: () => events.push("snap"),
    onRenameNode: (id: string) => events.push(`rename:${id}`),
    onRunFromHere: (id: string) => events.push(`run-from:${id}`),
    onRunNodeOnly: (id: string) => events.push(`run-only:${id}`),
    onRunGroup: (id: string) => events.push(`run-group:${id}`),
    onDuplicateNode: () => events.push("duplicate"),
    onCopyNode: () => events.push("copy"),
    onGroupSelected: () => events.push("group"),
    onUngroupNode: (id: string) => events.push(`ungroup:${id}`),
    onRemoveFromGroup: (id: string) => events.push(`unparent:${id}`),
    onDisconnectNode: (id: string) => events.push(`disconnect:${id}`),
    onResetNodeSize: (id: string) => events.push(`reset-size:${id}`),
    onDeleteNode: (id: string) => events.push(`delete-node:${id}`),
    onInsertOnEdge: (id: string, option: { nodeType: string }) => events.push(`insert:${id}:${option.nodeType}`),
    onDeleteEdge: (id: string) => events.push(`delete-edge:${id}`),
  };

  // Pane context menu shows all 9 addable node types + canvas actions.
  const { rerender, container } = render(
    <CanvasContextMenu
      {...baseProps}
      target={{ kind: "pane", x: 100, y: 100, flowPosition: { x: 40, y: 60 } }}
    />,
  );
  assert.ok(screen.getByRole("menuitem", { name: "Prompt" }));
  assert.ok(screen.getByRole("menuitem", { name: "Group" }));
  assert.ok(screen.getByRole("menuitem", { name: "Paste" }));
  assert.ok(screen.getByRole("menuitem", { name: "Auto-arrange" }));
  fireEvent.click(screen.getByRole("menuitem", { name: "LLM Prompt" }));
  assert.deepEqual(events, ["close", "add:llm-prompt"]);

  // Node context menu wraps Run triggers inside LiveGuard guard="you".
  events.length = 0;
  rerender(
    <CanvasContextMenu
      {...baseProps}
      target={{ kind: "node", x: 120, y: 120, nodeId: "g1" }}
      nodeInfo={{
        id: "g1",
        type: "generate-image",
        hasParent: true,
        hasDimensions: true,
        edgeCount: 2,
        canGroupSelected: true,
        running: false,
      }}
    />,
  );
  const runFromBtn = screen.getByRole("menuitem", { name: "Run from Here" });
  const runOnlyBtn = screen.getByRole("menuitem", { name: "Run this node only" });
  const guarded = container.querySelector('[data-live-guard="you"]');
  assert.ok(guarded && guarded.contains(runFromBtn) && guarded.contains(runOnlyBtn));
  assert.ok(screen.getByRole("menuitem", { name: "Rename node…" }));
  assert.ok(screen.getByRole("menuitem", { name: "Remove from group" }));
  assert.ok(screen.getByRole("menuitem", { name: "Disconnect all wires" }));
  assert.ok(screen.getByRole("menuitem", { name: "Reset size" }));
  fireEvent.click(screen.getByRole("menuitem", { name: "Reset size" }));
  assert.deepEqual(events, ["close", "reset-size:g1"]);

  // Edge context menu shows Insert option + Delete wire and dismisses on Escape.
  events.length = 0;
  rerender(
    <CanvasContextMenu
      {...baseProps}
      target={{ kind: "edge", x: 150, y: 150, edgeId: "e1", flowPosition: { x: 200, y: 100 } }}
      edgeInsertOptions={[{ nodeType: "llm-prompt", label: "Insert LLM Prompt", incomingPort: "prompt", outgoingPort: "text" }]}
    />,
  );
  assert.ok(screen.getByRole("menuitem", { name: "Insert LLM Prompt" }));
  assert.ok(screen.getByRole("menuitem", { name: "Delete wire" }));
  // Escape ignores the menu while a higher modal layer covers it, then closes once uncovered.
  const modalLayer = openLayer("modal");
  try {
    fireEvent.keyDown(document, { key: "Escape" });
    assert.deepEqual(events, []);
  } finally {
    modalLayer.close();
  }
  fireEvent.keyDown(document, { key: "Escape" });
  assert.deepEqual(events, ["close"]);
});

test("ModelPicker supports searchable listbox navigation, aria-activedescendant, and clear search", async () => {
  const picked: { provider: string; id: string }[] = [];
  const models: ImageModelOption[] = [
    { provider: "openrouter", providerLabel: "OpenRouter", model: "openai/gpt-image-1", label: "GPT Image 1", acceptsReferences: true, maxReferences: 4, textOutput: false },
    { provider: "openrouter", providerLabel: "OpenRouter", model: "google/gemini-3.1-flash-image", label: "Nano Banana 2", acceptsReferences: true, maxReferences: 4, textOutput: false },
  ];
  render(
    <ModelPicker
      value={{ provider: "openrouter", id: "openai/gpt-image-1" }}
      models={models}
      onChange={(next) => picked.push(next)}
    />,
  );
  fireEvent.click(screen.getByRole("button", { name: /Image model: GPT Image 1/u }));
  const search = await screen.findByRole("searchbox", { name: "Search image models" });
  const initialActive = search.getAttribute("aria-activedescendant");
  assert.ok(initialActive);

  fireEvent.keyDown(search, { key: "ArrowDown" });
  const nextActive = search.getAttribute("aria-activedescendant");
  assert.ok(nextActive && nextActive !== initialActive);

  fireEvent.change(search, { target: { value: "Nano" } });
  assert.equal(screen.getAllByRole("option").length, 1);
  fireEvent.click(screen.getByRole("button", { name: "Clear model search" }));
  assert.equal(screen.getAllByRole("option").length, 2);

  fireEvent.keyDown(search, { key: "ArrowDown" });
  fireEvent.keyDown(search, { key: "Enter" });
  assert.deepEqual(picked, [{ provider: "openrouter", id: "google/gemini-3.1-flash-image" }]);
});

test("GenerateImageNodeBody renders inline artwork preview, mini-carousel controls, viewer click, and multi-variant status", () => {
  const mkRef = (seed: string): OutputRef => ({
    assetId: seed.repeat(64),
    width: 1024,
    height: 1024,
    mediaType: "image/png",
  });
  const out1 = mkRef("a");
  const out2 = mkRef("b");
  const out3 = mkRef("c");
  const urls: Record<string, string> = {
    [out1.assetId]: "aiden-asset://grant/a",
    [out2.assetId]: "aiden-asset://grant/b",
    [out3.assetId]: "aiden-asset://grant/c",
  };
  const opened: number[] = [];

  // Single output renders inline image directly without carousel arrows.
  const { rerender } = render(
    <GenerateImageNodeBody
      model={undefined}
      models={[]}
      attempt={undefined}
      outputs={[out1]}
      assetUrls={urls}
      running={false}
      onModel={noop}
      onRunFromHere={noop}
      onOpenImage={(index) => opened.push(index)}
    />,
  );
  assert.equal(screen.getByAltText("Generated image 1").getAttribute("src"), "aiden-asset://grant/a");
  assert.equal(screen.queryByRole("button", { name: "Next generated image" }), null);
  fireEvent.click(screen.getByRole("button", { name: "Open generated image" }));
  assert.deepEqual(opened, [0]);

  // Multi-output fan-out shows 1 / 3 badge, prev/next wrap, viewer index, and aggregated variant status.
  const attempts: AttemptSnapshot[] = [
    { nodeId: "g1", variant: 0, state: "succeeded", cancelRequested: false, truncated: false, output: [out1], mayHaveBeenBilled: false },
    { nodeId: "g1", variant: 1, state: "succeeded", cancelRequested: false, truncated: false, output: [out2], mayHaveBeenBilled: false },
    { nodeId: "g1", variant: 2, state: "running", submittedAt: 5, cancelRequested: false, truncated: false, output: [], mayHaveBeenBilled: false },
    { nodeId: "g1", variant: 3, state: "queued", cancelRequested: false, truncated: false, output: [], mayHaveBeenBilled: false },
  ];
  rerender(
    <GenerateImageNodeBody
      model={undefined}
      models={[]}
      attempt={attempts[3]}
      attempts={attempts}
      outputs={[out1, out2, out3]}
      assetUrls={urls}
      running
      onModel={noop}
      onRunFromHere={noop}
      onOpenImage={(index) => opened.push(index)}
    />,
  );
  assert.ok(screen.getByText("1 / 3"));
  assert.ok(screen.getByText("Generating · 2/4 done"));

  fireEvent.click(screen.getByRole("button", { name: "Next generated image" }));
  assert.ok(screen.getByText("2 / 3"));
  assert.equal(screen.getByAltText("Generated image 2").getAttribute("src"), "aiden-asset://grant/b");
  fireEvent.click(screen.getByRole("button", { name: "Open generated image 2 of 3" }));
  assert.deepEqual(opened, [0, 1]);

  // Previous wraps around from 1 -> 3.
  fireEvent.click(screen.getByRole("button", { name: "Previous generated image" }));
  fireEvent.click(screen.getByRole("button", { name: "Previous generated image" }));
  assert.ok(screen.getByText("3 / 3"));

  // A new run replacing the first output resets the carousel cleanly back to 1 / 2.
  const outNew = mkRef("d");
  rerender(
    <GenerateImageNodeBody
      model={undefined}
      models={[]}
      attempt={undefined}
      outputs={[outNew, out3]}
      assetUrls={{ ...urls, [outNew.assetId]: "aiden-asset://grant/d" }}
      running={false}
      onModel={noop}
      onRunFromHere={noop}
    />,
  );
  assert.ok(screen.getByText("1 / 2"));
  assert.equal(screen.getByAltText("Generated image 1").getAttribute("src"), "aiden-asset://grant/d");
});

test("PromptListNodeBody splits multi-line row pastes and supports the inline Paste list panel up to 16 items", () => {
  // Single-line paste returns null so default inline editing continues untouched.
  assert.equal(mergePastedPromptList([""], 0, "single line prompt"), null);
  assert.deepEqual(
    mergePastedPromptList([""], 0, "sunset beach\n\nmountain cabin\ncity rain"),
    ["sunset beach", "mountain cabin", "city rain"],
  );
  // Pasting into a non-empty row without replaceTarget preserves the existing row and caps at 16.
  const twentyLines = Array.from({ length: 20 }, (_, i) => `Line ${i + 1}`).join("\n");
  const merged = mergePastedPromptList(["Existing"], 0, twentyLines, { replaceTarget: false });
  assert.equal(merged?.length, 16);
  assert.equal(merged?.[0], "Existing");
  assert.equal(merged?.[1], "Line 1");
  assert.deepEqual(applyBulkPromptList(["Old"], "A\nB", "append"), ["Old", "A", "B"]);
  assert.deepEqual(applyBulkPromptList(["Old"], "A\nB", "replace"), ["A", "B"]);

  const updates: { items: string[]; coalesce?: boolean }[] = [];
  const { rerender } = render(
    <PromptListNodeBody
      items={[""]}
      onChange={(items, coalesce) => updates.push({ items, coalesce })}
    />,
  );

  // Multi-line paste into Prompt 1 automatically splits rows.
  const row1 = screen.getByRole("textbox", { name: "Prompt 1" });
  fireEvent.paste(row1, {
    clipboardData: { getData: () => "Dawn forest\nNoon desert\nDusk ocean" },
  });
  assert.deepEqual(updates[0], {
    items: ["Dawn forest", "Noon desert", "Dusk ocean"],
    coalesce: false,
  });

  // Inline "Paste list" toggle opens textarea, previews parsed count, and appends or replaces.
  rerender(
    <PromptListNodeBody
      items={["Dawn forest"]}
      onChange={(items, coalesce) => updates.push({ items, coalesce })}
    />,
  );
  const toggleBtn = screen.getByRole("button", { name: "Paste list" });
  assert.equal(toggleBtn.getAttribute("aria-expanded"), "false");
  fireEvent.click(toggleBtn);
  assert.equal(toggleBtn.getAttribute("aria-expanded"), "true");

  const pasteArea = screen.getByRole("textbox", { name: "Paste prompt list" });
  fireEvent.change(pasteArea, { target: { value: "Midnight neon\nGolden temple" } });
  assert.ok(screen.getByText("2 prompts ready"));
  fireEvent.click(screen.getByRole("button", { name: "Append" }));
  assert.deepEqual(updates[1], {
    items: ["Dawn forest", "Midnight neon", "Golden temple"],
    coalesce: false,
  });
  // Panel closes after applying.
  assert.equal(screen.queryByRole("textbox", { name: "Paste prompt list" }), null);

  // Cmd/Ctrl+Enter inside the Paste list textarea applies and stops propagation.
  fireEvent.click(screen.getByRole("button", { name: "Paste list" }));
  const pasteArea2 = screen.getByRole("textbox", { name: "Paste prompt list" });
  fireEvent.change(pasteArea2, { target: { value: "Replaced one\nReplaced two" } });
  let bubbled = false;
  const listener = () => { bubbled = true; };
  document.addEventListener("keydown", listener);
  try {
    fireEvent.keyDown(pasteArea2, { key: "Enter", metaKey: true });
  } finally {
    document.removeEventListener("keydown", listener);
  }
  assert.equal(bubbled, false);
  assert.deepEqual(updates[2], {
    items: ["Dawn forest", "Replaced one", "Replaced two"],
    coalesce: false,
  });
});

test("GroupNodeBody supports the optional Lock/Skip toggle seam", () => {
  let toggled = 0;
  const { container } = render(
    <GroupNodeBody
      label="Draft Pass"
      color="amber"
      collapsed={false}
      locked
      memberCount={2}
      selected={false}
      running={false}
      onPatch={noop}
      onToggleLock={() => { toggled += 1; }}
      onRunGroup={noop}
    />,
  );
  assert.equal(container.querySelector(".image-group-node")?.getAttribute("data-locked"), "true");
  assert.ok(screen.getByText("Skipped"));
  const lockBtn = screen.getByRole("button", { name: "Unlock Draft Pass" });
  assert.equal(lockBtn.getAttribute("aria-pressed"), "true");
  fireEvent.click(lockBtn);
  assert.equal(toggled, 1);
});

test("QuickAddMenu filters all 9 node types, navigates by keyboard, spawns at cursor, and respects useLayer Escape", () => {
  assert.equal(QUICK_ADD_NODE_ENTRIES.length, 9);
  assert.deepEqual(filterQuickAddNodes("banana").map((entry) => entry.type), ["generate-image"]);
  assert.deepEqual(filterQuickAddNodes("a/b").map((entry) => entry.type), ["image-compare"]);
  assert.deepEqual(filterQuickAddNodes("mask").map((entry) => entry.type), ["annotation"]);

  // isEmptyCanvasPaneTarget accepts only bare .react-flow__pane clicks.
  const pane = document.createElement("div");
  pane.className = "react-flow__pane";
  const nodeEl = document.createElement("div");
  nodeEl.className = "react-flow__node";
  pane.appendChild(nodeEl);
  assert.equal(isEmptyCanvasPaneTarget(pane), true);
  assert.equal(isEmptyCanvasPaneTarget(nodeEl), false);

  const spawned: { type: string; x: number; y: number }[] = [];
  let closed = 0;
  render(
    <QuickAddMenu
      menu={{ x: 200, y: 150, flowPosition: { x: 420, y: 310 } }}
      paneSize={{ width: 1000, height: 700 }}
      onSelect={(type, pos) => spawned.push({ type, ...pos })}
      onClose={() => { closed += 1; }}
    />,
  );

  const search = screen.getByRole("searchbox", { name: "Search nodes" });
  assert.equal(screen.getAllByRole("option").length, 9);
  fireEvent.change(search, { target: { value: "prompt" } });
  const options = screen.getAllByRole("option");
  assert.ok(options.length >= 3);

  // ArrowDown moves to the second matching item and Enter spawns at flowPosition.
  fireEvent.keyDown(search, { key: "ArrowDown" });
  fireEvent.keyDown(search, { key: "Enter" });
  assert.equal(spawned.length, 1);
  assert.equal(spawned[0]?.x, 420);
  assert.equal(spawned[0]?.y, 310);
  assert.equal(closed, 1);
  cleanup();

  // Escape obeys useLayer("menu"): ignored while a modal layer covers it, closes once uncovered.
  closed = 0;
  render(
    <QuickAddMenu
      menu={{ x: 100, y: 100, flowPosition: { x: 0, y: 0 } }}
      paneSize={{ width: 800, height: 600 }}
      onSelect={noop}
      onClose={() => { closed += 1; }}
    />,
  );
  const modalLayer = openLayer("modal");
  try {
    fireEvent.keyDown(document, { key: "Escape" });
    assert.equal(closed, 0);
  } finally {
    modalLayer.close();
  }
  fireEvent.keyDown(document, { key: "Escape" });
  assert.equal(closed, 1);
});

test("resolveRunWorkflowKey and resolveQuickAddNodeKey handle Cmd/Ctrl+Enter and all 9 Shift+letter shortcuts", () => {
  const key = (patch: Partial<CanvasKeyEvent>): CanvasKeyEvent => ({
    key: "",
    code: "",
    metaKey: false,
    ctrlKey: false,
    altKey: false,
    shiftKey: false,
    repeat: false,
    isComposing: false,
    ...patch,
  });

  // Cmd/Ctrl+Enter runs workflow regardless of editable focus, blocked by disabled/shift/alt/repeat.
  assert.equal(resolveRunWorkflowKey(key({ key: "Enter", code: "Enter", metaKey: true }), {}), true);
  assert.equal(resolveRunWorkflowKey(key({ key: "Enter", code: "Enter", ctrlKey: true }), {}), true);
  assert.equal(resolveRunWorkflowKey(key({ key: "Enter", code: "Enter", metaKey: true }), { disabled: true }), false);
  assert.equal(resolveRunWorkflowKey(key({ key: "Enter", code: "Enter", metaKey: true, shiftKey: true }), {}), false);
  assert.equal(resolveRunWorkflowKey(key({ key: "Enter", code: "Enter", metaKey: true, repeat: true }), {}), false);
  assert.equal(resolveRunWorkflowKey(key({ key: "Enter", code: "Enter" }), {}), false);

  // All 9 quick-add Shift+letter hotkeys resolve outside editable inputs only.
  const expected: [string, string][] = [
    ["KeyP", "prompt"],
    ["KeyI", "image-input"],
    ["KeyG", "generate-image"],
    ["KeyO", "output"],
    ["KeyL", "llm-prompt"],
    ["KeyA", "annotation"],
    ["KeyB", "prompt-list"],
    ["KeyK", "image-compare"],
    ["KeyF", "group"],
  ];
  for (const [code, nodeType] of expected) {
    assert.equal(
      resolveQuickAddNodeKey(key({ code, key: code.slice(3), shiftKey: true }), { editable: false }),
      nodeType,
      `Shift+${code} should resolve to ${nodeType}`,
    );
    assert.equal(
      resolveQuickAddNodeKey(key({ code, key: code.slice(3), shiftKey: true }), { editable: true }),
      null,
      `Shift+${code} must not fire inside editable inputs`,
    );
    assert.equal(
      resolveQuickAddNodeKey(key({ code, key: code.slice(3), shiftKey: true, metaKey: true }), { editable: false }),
      null,
    );
  }
});

test("split EditorContext + React.memo comparator isolate PromptNode from unrelated run and catalog updates", () => {
  const promptNode: WorkflowNode = {
    id: "p1",
    type: "prompt",
    position: { x: 0, y: 0 },
    data: { text: "hello world" },
  };
  const propsA = { id: "p1", selected: false, dragging: false, data: { node: promptNode } } as Parameters<typeof areFlowNodePropsEqual>[0];
  const propsSameNodeNewShell = { id: "p1", selected: false, dragging: false, data: { node: promptNode } } as Parameters<typeof areFlowNodePropsEqual>[0];
  const propsChangedNode = {
    id: "p1",
    selected: false,
    dragging: false,
    data: { node: { ...promptNode, data: { text: "updated" } } },
  } as Parameters<typeof areFlowNodePropsEqual>[0];
  assert.equal(areFlowNodePropsEqual(propsA, propsSameNodeNewShell), true);
  assert.equal(areFlowNodePropsEqual(propsA, propsChangedNode), false);

  let renders = 0;
  const SpyPrompt = React.memo(
    function SpyPrompt(props: React.ComponentProps<typeof PromptNode>) {
      renders += 1;
      return <PromptNode {...props} />;
    },
    areFlowNodePropsEqual,
  );

  const actions: WorkflowEditorActionsValue = {
    workflowId: "wf",
    apply: noop,
    importImage: noop,
    importImageFile: noop,
    importAnnotationBytes: async () => null,
    runFromHere: noop,
    runGroup: noop,
    requestRenameNode: noop,
    openImage: noop,
    imageActions: { saveAs: noop, copy: noop, reveal: noop, revealLabel: "Reveal" },
  };
  const ui: WorkflowEditorUiValue = { renamingNodeId: null };
  const makeRun = (running: boolean): WorkflowEditorRunValue => ({
    assetUrls: {},
    attempts: new Map(),
    attemptsByNode: new Map(),
    outputsFor: () => [],
    inputImageFor: () => null,
    groupMemberCount: () => 0,
    running,
    stale: new Set(),
  });
  const catalog1: WorkflowEditorCatalogValue = { models: [], llmModels: [] };
  const catalog2: WorkflowEditorCatalogValue = {
    models: [{ provider: "fal", providerLabel: "fal", model: "m", label: "M", acceptsReferences: false, textOutput: false }],
    llmModels: [],
  };

  const nodeProps = {
    id: "p1",
    type: "prompt",
    data: { node: promptNode },
    selected: false,
    dragging: false,
    isConnectable: true,
    zIndex: 0,
    positionAbsoluteX: 0,
    positionAbsoluteY: 0,
    draggable: true,
    selectable: true,
    deletable: true,
  } as React.ComponentProps<typeof PromptNode>;

  const { rerender } = render(
    <ReactFlowProvider>
      <WorkflowEditorProviders actions={actions} catalog={catalog1} run={makeRun(false)} ui={ui}>
        <SpyPrompt {...nodeProps} />
      </WorkflowEditorProviders>
    </ReactFlowProvider>,
  );
  assert.equal(renders, 1);

  // Updating run state & catalog with a new { node } shell wrapping the same node reference must NOT re-render PromptNode.
  rerender(
    <ReactFlowProvider>
      <WorkflowEditorProviders actions={actions} catalog={catalog2} run={makeRun(true)} ui={ui}>
        <SpyPrompt {...nodeProps} data={{ node: promptNode }} />
      </WorkflowEditorProviders>
    </ReactFlowProvider>,
  );
  assert.equal(renders, 1);

  // Updating the prompt's own node reference DOES re-render it.
  rerender(
    <ReactFlowProvider>
      <WorkflowEditorProviders actions={actions} catalog={catalog2} run={makeRun(true)} ui={ui}>
        <SpyPrompt {...nodeProps} data={{ node: { ...promptNode, data: { text: "edited" } } }} />
      </WorkflowEditorProviders>
    </ReactFlowProvider>,
  );
  assert.equal(renders, 2);
});
