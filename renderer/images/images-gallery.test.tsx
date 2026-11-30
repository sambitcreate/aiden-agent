import "../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import * as React from "react";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { emitBotTestNotification, installBotTestIpc } from "../main/bots/test-dom";
import type { CleanupRequest, GalleryItem } from "../shared/images/ipc-types";
import type { ImageRunConsentPlan, RunSnapshot } from "../shared/images/run-types";
import type { GenerateImageNodeData } from "../shared/images/schema";
import { ConsentSheet } from "./consent-sheet";
import { applyGenerateImageParamsPatch } from "./editor-core";
import { HistoryPanel } from "./history-panel";
import { ModelPicker } from "./model-picker";
import { GenerateImageNodeBody } from "./nodes/generate-image-node";
import { OutputNodeBody, type OutputImageActions } from "./nodes/output-node";
import { RunPanel } from "./run-panel";
import { RUN_CONFIRMATION_STORAGE_KEY } from "./run-view-core";
import { EditorSidePanel } from "./side-panel";
import { useGallery } from "./use-gallery";
import { useImageRun } from "./use-image-run";
import { ImageViewer } from "./viewer/image-viewer";
import { SEND_IMAGE_TO_CHAT_EVENT, type ImageActions } from "./viewer/use-image-actions";

afterEach(() => cleanup());

const item = (seed: string, runId: string, patch: Partial<GalleryItem> = {}): GalleryItem => ({
  assetId: seed.repeat(64), width: 1024, height: 1024, mediaType: "image/png", runId, runState: "succeeded", workflowId: "wf", nodeId: "g", variant: 0,
  index: 0, provider: "openrouter", model: "m", createdAt: 1_000, saved: true, thumbUrl: `thumb-${seed}`, ...patch,
});
const ITEMS = [item("a", "r2", { prompt: "A lighthouse at dusk" }), item("b", "r2"), item("c", "r1")];

function fakeActions(log: string[], originals: Record<string, string> = {}): ImageActions {
  return {
    saveAs: (assetId) => void log.push(`save-as:${assetId[0]}`),
    copy: (assetId) => void log.push(`copy:${assetId[0]}`),
    reveal: (assetId) => void log.push(`reveal:${assetId[0]}`),
    revealFolder: () => void log.push("reveal-folder"),
    saveAll: (assetIds) => void log.push(`save-all:${assetIds.map((id) => id[0]).join("")}`),
    drag: (assetId) => void log.push(`drag:${assetId[0]}`),
    view: async (assetId) => originals[assetId] ?? null,
  };
}

/** The viewer as a host mounts it: it owns the index and closes on request. */
function Host({ items, start, actions, onUse }: { items: GalleryItem[]; start: number; actions: ImageActions; onUse?: (item: GalleryItem) => void }) {
  const [index, setIndex] = React.useState<number | null>(start);
  return (
    <ImageViewer
      items={items}
      index={index}
      onIndexChange={setIndex}
      onClose={() => setIndex(null)}
      actions={actions}
      saveFolderLabel="Pictures › Aiden"
      extraActions={onUse ? [{ id: "use", label: "Use as Input", onSelect: onUse }] : []}
    />
  );
}

const stageImage = () => document.querySelector<HTMLImageElement>("[data-image-viewer-image]");

test("the viewer shows the thumbnail first, then the decoded original, and steps with the arrow keys", async () => {
  const log: string[] = [];
  render(<Host items={ITEMS} start={0} actions={fakeActions(log, { [ITEMS[0]!.assetId]: "original-a" })} />);
  const dialog = await screen.findByRole("dialog");
  assert.ok(within(dialog).getByText("1 of 3"));
  assert.ok(within(dialog).getByText("A lighthouse at dusk"));
  await waitFor(() => assert.equal(stageImage()?.getAttribute("src"), "original-a"));

  fireEvent.keyDown(document.body, { key: "ArrowRight" });
  await waitFor(() => assert.ok(within(dialog).getByText("2 of 3")));
  // No original for this one: the thumbnail stays rather than blanking.
  assert.equal(stageImage()?.getAttribute("src"), "thumb-b");
  fireEvent.keyDown(document.body, { key: "End" });
  await waitFor(() => assert.ok(within(dialog).getByText("3 of 3")));
  // The last image does not wrap around to the first.
  fireEvent.keyDown(document.body, { key: "ArrowRight" });
  assert.ok(within(dialog).getByText("3 of 3"));
  fireEvent.keyDown(document.body, { key: "Home" });
  await waitFor(() => assert.ok(within(dialog).getByText("1 of 3")));

  // The filmstrip marks the active image and is a single tab stop.
  const strip = within(dialog).getByRole("list", { name: "Images" });
  const current = within(strip).getAllByRole("button").filter((button) => button.getAttribute("aria-current") === "true");
  assert.deepEqual(current.map((button) => button.getAttribute("aria-label")), ["Image 1 of 3"]);
  assert.deepEqual(within(strip).getAllByRole("button").map((button) => button.tabIndex), [0, -1, -1]);
  fireEvent.click(within(strip).getByRole("button", { name: "Image 3 of 3" }));
  await waitFor(() => assert.ok(within(dialog).getByText("3 of 3")));
});

test("a filmstrip jump past the shown thumbnails keeps focus in the filmstrip, and never takes it from elsewhere", async () => {
  const many = Array.from({ length: 30 }, (_, index) => item(String.fromCharCode(97 + (index % 26)) + String(index), "r1", { assetId: index.toString(16).padStart(64, "0") }));
  render(<Host items={many} start={0} actions={fakeActions([])} />);
  const dialog = await screen.findByRole("dialog");
  const strip = within(dialog).getByRole("list", { name: "Images" });
  within(strip).getByRole("button", { name: "Image 1 of 30" }).focus();
  fireEvent.keyDown(document.activeElement!, { key: "End" });
  await waitFor(() => assert.ok(within(dialog).getByText("30 of 30")));
  assert.equal(document.activeElement?.getAttribute("aria-label"), "Image 30 of 30");
  fireEvent.keyDown(document.activeElement!, { key: "Home" });
  await waitFor(() => assert.ok(within(dialog).getByText("1 of 30")));
  assert.equal(document.activeElement?.getAttribute("aria-label"), "Image 1 of 30");

  const copy = within(dialog).getByRole("button", { name: "Copy Image" });
  copy.focus();
  fireEvent.keyDown(copy, { key: "End" });
  await waitFor(() => assert.ok(within(dialog).getByText("30 of 30")));
  assert.equal(document.activeElement, copy);
});

test("the viewer's actions act on the viewed image, a drag goes out natively, and Escape closes", async () => {
  const log: string[] = [];
  const used: string[] = [];
  render(<Host items={ITEMS} start={1} actions={fakeActions(log)} onUse={(picked) => used.push(picked.assetId[0]!)} />);
  const dialog = await screen.findByRole("dialog");
  fireEvent.click(within(dialog).getByRole("button", { name: "Save…" }));
  fireEvent.click(within(dialog).getByRole("button", { name: "Copy Image" }));
  fireEvent.click(within(dialog).getByRole("button", { name: /^Show in (Finder|folder)$/u }));
  fireEvent.click(within(dialog).getByRole("button", { name: "Use as Input" }));
  assert.deepEqual(log, ["save-as:b", "copy:b", "reveal:b"]);
  assert.deepEqual(used, ["b"]);
  assert.ok(within(dialog).getByText("Saved to Pictures › Aiden"));

  // The HTML drag would carry only a URL; the file leaves through the main process instead.
  const image = stageImage()!;
  const notPrevented = fireEvent.dragStart(image);
  assert.equal(notPrevented, false);
  assert.equal(log[log.length - 1], "drag:b");

  fireEvent.keyDown(document.activeElement ?? document.body, { key: "Escape" });
  await waitFor(() => assert.equal(screen.queryByRole("dialog"), null));
});

test("history groups images by run with each run's state and count, and Save All saves that run's images", () => {
  const log: string[] = [];
  const opened: number[] = [];
  render(
    <HistoryPanel
      status="ready"
      items={ITEMS.map((entry) => (entry.runId === "r2" ? { ...entry, runState: "partial" as const } : entry))}
      saveFolderLabel="Pictures › Aiden"
      now={1_000 + 5 * 60_000}
      onOpen={(index) => opened.push(index)}
      onSaveAll={(ids) => log.push(`save-all:${ids.map((id) => id[0]).join("")}`)}
      onRevealFolder={() => log.push("reveal-folder")}
      onRetry={() => undefined}
    />,
  );
  const headings = screen.getAllByRole("heading").map((heading) => heading.textContent);
  assert.deepEqual(headings, ["5 min ago · Finished with errors · 2 images", "5 min ago · Finished · 1 image"]);
  fireEvent.click(screen.getByRole("button", { name: "Save all 1 image from this run…" }));
  fireEvent.click(screen.getByRole("button", { name: "Save all 2 images from this run…" }));
  // Thumbnails open the viewer over the whole history, in its order.
  fireEvent.click(screen.getByRole("button", { name: "Open image 3 of 3" }));
  fireEvent.click(screen.getByRole("button", { name: "Show Folder" }));
  assert.deepEqual(log, ["save-all:c", "save-all:ab", "reveal-folder"]);
  assert.deepEqual(opened, [2]);
  assert.ok(screen.getByText("Saved to Pictures › Aiden"));
  // The run headline stays the editor's only live region.
  assert.equal(document.querySelectorAll('[role="status"]').length, 0);
});

test("an empty history explains where images will appear and that they are saved automatically", () => {
  render(
    <HistoryPanel status="ready" items={[]} saveFolderLabel="Pictures › Aiden" onOpen={() => undefined} onSaveAll={() => undefined} onRevealFolder={() => undefined} onRetry={() => undefined} />,
  );
  assert.ok(screen.getByText("No images yet"));
  assert.ok(screen.getByText(/saved to Pictures › Aiden/u));
});

test("the side panel switches between Run and History, and only the run headline is a status region", async () => {
  const snapshot: RunSnapshot = {
    version: 1,
    run: { runId: "r", workflowId: "wf", workflowRevision: 1, scope: { kind: "all" }, state: "succeeded", requestLimit: 1, requestsSent: 1, createdAt: 1 },
    attempts: [],
  };
  function Panel() {
    const [tab, setTab] = React.useState<"run" | "history">("run");
    return (
      <EditorSidePanel
        tab={tab}
        onTabChange={setTab}
        run={<RunPanel snapshot={snapshot} nodeTitles={new Map()} onStop={() => undefined} onRetry={() => undefined} />}
        history={<p>History body</p>}
      />
    );
  }
  render(<Panel />);
  assert.equal(screen.getByRole("tab", { name: "Run" }).getAttribute("aria-selected"), "true");
  assert.deepEqual(screen.getAllByRole("status").map((node) => node.textContent), ["Finished"]);
  const history = screen.getByRole("tab", { name: "History" });
  fireEvent.mouseDown(history, { button: 0 });
  fireEvent.click(history);
  await waitFor(() => assert.ok(screen.getByText("History body")));
  assert.equal(screen.queryAllByRole("status").length, 0);
  // The panel is the selected tab's: named by it, and the one it controls.
  const panel = screen.getByRole("tabpanel", { name: "History" });
  assert.ok(within(panel).getByText("History body"));
  assert.equal(history.getAttribute("aria-controls"), panel.id);
});

test("before any run, the Run tab says how to start one", () => {
  render(<EditorSidePanel tab="run" onTabChange={() => undefined} run={null} history={null} />);
  assert.ok(screen.getByText("No runs yet"));
});

test("Output thumbnails are buttons that open the viewer, with a +N tile past four", () => {
  const opened: number[] = [];
  const actions: OutputImageActions = {
    open: (index) => opened.push(index), saveAs: () => undefined, copy: () => undefined, reveal: () => undefined, revealLabel: "Show in Finder",
  };
  const refs = ["a", "b", "c", "d", "e", "f"].map((seed) => ({ assetId: seed.repeat(64), width: 8, height: 8, mediaType: "image/png" as const }));
  const urls = Object.fromEntries(refs.map((ref) => [ref.assetId, `thumb-${ref.assetId[0]}`]));
  render(<OutputNodeBody images={refs} urls={urls} actions={actions} />);
  const buttons = within(screen.getByRole("list", { name: "Generated images" })).getAllByRole("button");
  assert.deepEqual(buttons.map((button) => button.getAttribute("aria-label") ?? button.querySelector("img")?.getAttribute("alt")), [
    "Generated image 1", "Generated image 2", "Generated image 3", "Generated image 4 and 2 more",
  ]);
  assert.ok(screen.getByText("+2"));
  fireEvent.click(buttons[1]!);
  fireEvent.click(buttons[3]!);
  assert.deepEqual(opened, [1, 3]);
});

test("Shift+F10 on a focused Output thumbnail opens its menu from the keyboard", async () => {
  const saved: string[] = [];
  const actions: OutputImageActions = {
    open: () => undefined, saveAs: (assetId) => saved.push(assetId[0]!), copy: () => undefined, reveal: () => undefined, revealLabel: "Show in Finder",
  };
  const refs = ["a", "b"].map((seed) => ({ assetId: seed.repeat(64), width: 8, height: 8, mediaType: "image/png" as const }));
  render(<OutputNodeBody images={refs} urls={{}} actions={actions} />);
  const second = within(screen.getByRole("list", { name: "Generated images" })).getAllByRole("button")[1]!;
  second.focus();
  fireEvent.keyDown(second, { key: "F10", shiftKey: true });
  fireEvent.click(within(await screen.findByRole("menu")).getByRole("menuitem", { name: "Save…" }));
  assert.deepEqual(saved, ["b"]);
});

test("the gallery hook re-reads when a run of its workflow ends, and not while it is running", async () => {
  let reads = 0;
  installBotTestIpc({
    "imageWorkflows:gallery": () => {
      reads += 1;
      return { items: reads === 1 ? [] : [ITEMS[0]], saveFolderLabel: "Pictures › Aiden" };
    },
    "imageWorkflows:list-runs": () => ({ runs: [] }),
  });
  let latest: ReturnType<typeof useGallery> | null = null;
  function Probe() {
    latest = useGallery("wf");
    return null;
  }
  render(<Probe />);
  await waitFor(() => assert.equal(latest?.status, "ready"));
  assert.equal(latest!.items.length, 0);
  const snapshot = (state: RunSnapshot["run"]["state"], workflowId = "wf"): RunSnapshot => ({
    version: 2,
    run: { runId: "r9", workflowId, workflowRevision: 1, scope: { kind: "all" }, state, requestLimit: 1, requestsSent: 1, createdAt: 1 },
    attempts: [],
  });
  act(() => {
    emitBotTestNotification("imageWorkflows:run-changed", snapshot("running"));
    emitBotTestNotification("imageWorkflows:run-changed", snapshot("succeeded", "another"));
  });
  assert.equal(reads, 1);
  act(() => emitBotTestNotification("imageWorkflows:run-changed", snapshot("succeeded")));
  await waitFor(() => assert.equal(latest!.items.length, 1));
  assert.equal(latest!.saveFolderLabel, "Pictures › Aiden");
});

test("ConsentSheet stamps data-live-guard='you' on its portaled dialog", async () => {
  render(
    <ConsentSheet
      plan={{
        consentId: "c".repeat(32),
        workflowId: "wf",
        workflowRevision: 1,
        scope: { kind: "all" },
        totalRequests: 1,
        estimate: { kind: "unknown" },
        createdAt: 0,
        expiresAt: 300_000,
        requests: [{
          nodeId: "g",
          variant: 0,
          provider: "openrouter",
          providerLabel: "OpenRouter",
          model: "m",
          modelLabel: "M",
          referenceCount: 0,
          referenceBytes: 0,
          pendingReferenceCount: 0,
        }],
      }}
      busy={false}
      onCancel={() => undefined}
      onConfirm={() => undefined}
    />,
  );
  const dialog = await screen.findByRole("dialog");
  assert.equal(dialog.getAttribute("data-live-guard"), "you");
});

test("ModelPicker opens a searchable list and selects a filtered model", async () => {
  const chosen: Array<{ provider: string; id: string }> = [];
  const models = [
    {
      provider: "openrouter",
      providerLabel: "OpenRouter",
      model: "google/gemini-3.1-flash-image",
      label: "Nano Banana 2",
      acceptsReferences: true,
      maxReferences: 4,
      textOutput: false,
    },
    {
      provider: "fal",
      providerLabel: "fal",
      model: "fal-ai/flux-pro/kontext/max",
      label: "FLUX Kontext Max",
      acceptsReferences: true,
      maxReferences: 1,
      textOutput: false,
    },
  ];
  render(
    <ModelPicker
      value={{ provider: "openrouter", id: "google/gemini-3.1-flash-image" }}
      models={models}
      onChange={(next) => chosen.push(next)}
    />,
  );
  fireEvent.click(screen.getByRole("button", { name: "Image model: Nano Banana 2" }));
  const search = await screen.findByRole("searchbox", { name: "Search image models" });
  fireEvent.change(search, { target: { value: "kontext" } });
  const options = screen.getAllByRole("option");
  assert.equal(options.length, 1);
  assert.match(options[0]?.textContent ?? "", /FLUX Kontext Max/u);
  assert.match(options[0]?.textContent ?? "", /1 ref/u);
  fireEvent.click(options[0]!);
  assert.deepEqual(chosen, [{ provider: "fal", id: "fal-ai/flux-pro/kontext/max" }]);
});

test("viewer supports Copy Prompt, zoom percentage indicator, and stepping across duplicate assetIds", async () => {
  const copied: string[] = [];
  Object.defineProperty(navigator, "clipboard", {
    configurable: true,
    value: {
      writeText: async (text: string) => {
        copied.push(text);
      },
    },
  });
  const duplicateItems = [
    item("a", "r2", { prompt: "First run prompt" }),
    item("a", "r1", { prompt: "Second run prompt" }),
  ];
  render(<Host items={duplicateItems} start={0} actions={fakeActions([])} />);
  const dialog = await screen.findByRole("dialog");
  assert.ok(within(dialog).getByText("1 of 2"));
  assert.ok(within(dialog).getByText("100%"));
  fireEvent.click(within(dialog).getByRole("button", { name: "Copy Prompt" }));
  await waitFor(() => assert.deepEqual(copied, ["First run prompt"]));

  fireEvent.keyDown(document.body, { key: "ArrowRight" });
  await waitFor(() => assert.ok(within(dialog).getByText("2 of 2")));
  assert.ok(within(dialog).getByText("Second run prompt"));
});

test("HistoryPanel renders placeholders when thumbnails have empty URLs", () => {
  const { container } = render(
    <HistoryPanel
      status="ready"
      items={[item("a", "r1", { thumbUrl: "" })]}
      saveFolderLabel="Pictures › Aiden"
      onOpen={() => undefined}
      onSaveAll={() => undefined}
      onRevealFolder={() => undefined}
      onRetry={() => undefined}
    />,
  );
  assert.equal(container.querySelectorAll(".image-gallery-placeholder").length, 1);
});

test("GenerateImageNodeBody edits inline params and Advanced drawer controls and updates badge count", async () => {
  function Harness() {
    const [params, setParams] = React.useState<GenerateImageNodeData>({ count: 1 });
    return (
      <GenerateImageNodeBody
        model={undefined}
        models={[]}
        params={params}
        attempt={undefined}
        running={false}
        onModel={() => undefined}
        onParams={(patch) => setParams((current) => applyGenerateImageParamsPatch(current, patch))}
        onRunFromHere={() => undefined}
      />
    );
  }
  render(<Harness />);
  const toggle = screen.getByRole("button", { name: "Advanced" });
  assert.equal(toggle.getAttribute("aria-expanded"), "false");
  fireEvent.click(toggle);
  assert.equal(toggle.getAttribute("aria-expanded"), "true");

  fireEvent.click(screen.getByRole("button", { name: "Randomize seed" }));
  const seedInput = screen.getByLabelText("Seed") as HTMLInputElement;
  assert.ok(seedInput.value.length > 0);
  assert.equal(toggle.textContent, "Advanced · 1");

  fireEvent.change(screen.getByLabelText("Negative prompt"), { target: { value: "blurry, text" } });
  fireEvent.change(screen.getByLabelText("Guidance scale"), { target: { value: "8.5" } });
  fireEvent.change(screen.getByLabelText("Steps"), { target: { value: "25" } });
  assert.equal(toggle.textContent, "Advanced · 4");

  fireEvent.click(screen.getByRole("button", { name: "Clear seed" }));
  assert.equal((screen.getByLabelText("Seed") as HTMLInputElement).value, "");
  assert.equal(toggle.textContent, "Advanced · 3");
});

test("useImageRun defaults to instant direct run, respects large-batch threshold, and supports always-confirm mode", async () => {
  const calls: string[] = [];
  let plannedTotal = 1;
  const makePlan = (totalRequests: number): ImageRunConsentPlan => ({
    consentId: "c".repeat(32),
    workflowId: "wf",
    workflowRevision: 3,
    scope: { kind: "all" },
    totalRequests,
    estimate: { kind: "unknown" },
    createdAt: 0,
    expiresAt: 300_000,
    requests: [],
  });

  installBotTestIpc({
    "imageWorkflows:get-run": () => ({ snapshot: null, assetUrls: {} }),
    "imageWorkflows:list-runs": () => ({ runs: [] }),
    "imageWorkflows:run-direct": (req) => {
      calls.push(`direct:${(req as { scope: { kind: string } }).scope.kind}`);
      return { runId: "run-direct-1" };
    },
    "imageWorkflows:prepare-run": () => {
      calls.push(`prepare:${plannedTotal}`);
      return { plan: makePlan(plannedTotal) };
    },
    "imageWorkflows:start-run": () => {
      calls.push("start");
      return { runId: "run-started-1" };
    },
  });

  let latest: ReturnType<typeof useImageRun> | null = null;
  const current = () => latest!;
  const controller = {
    flush: async () => 3,
    addAssetUrls: () => undefined,
    assetUrls: {},
    refreshOutputs: async () => undefined,
  };
  function Probe() {
    latest = useImageRun("wf", controller);
    return null;
  }

  localStorage.removeItem(RUN_CONFIRMATION_STORAGE_KEY);
  render(<Probe />);
  await waitFor(() => assert.ok(latest));

  // Default "instant" calls runDirect directly without opening a consent plan.
  let started = false;
  await act(async () => {
    started = await current().prepareAsync({ kind: "all" });
  });
  assert.equal(started, true);
  assert.equal(current().plan, null);
  assert.deepEqual(calls, ["direct:all"]);

  // "large-batch" with <= 8 requests starts immediately without opening ConsentSheet.
  localStorage.setItem(RUN_CONFIRMATION_STORAGE_KEY, "large-batch");
  plannedTotal = 8;
  await act(async () => {
    started = await current().prepareAsync({ kind: "from-node", nodeId: "g" });
  });
  assert.equal(started, true);
  assert.equal(current().plan, null);
  assert.deepEqual(calls, ["direct:all", "prepare:8", "start"]);

  // "large-batch" with > 8 requests opens ConsentSheet (plan != null) instead of auto-starting.
  plannedTotal = 9;
  await act(async () => {
    started = await current().prepareAsync({ kind: "all" });
  });
  assert.equal(started, false);
  assert.equal(current().plan?.totalRequests, 9);
  act(() => current().dismiss());

  // "always" opens ConsentSheet even for 1 request.
  localStorage.setItem(RUN_CONFIRMATION_STORAGE_KEY, "always");
  plannedTotal = 1;
  await act(async () => {
    started = await current().prepareAsync({ kind: "all" });
  });
  assert.equal(started, false);
  assert.equal(current().plan?.totalRequests, 1);
  localStorage.removeItem(RUN_CONFIRMATION_STORAGE_KEY);
});

test("ImageViewer supports Compare mode (slider & side-by-side + filmstrip target), Send to Chat, and Delete advancing to adjacent image", async () => {
  const deleted: string[] = [];
  const sentToChat: string[] = [];
  const onSendEvent = (event: Event) => {
    sentToChat.push((event as CustomEvent<{ assetId: string }>).detail.assetId);
  };
  window.addEventListener(SEND_IMAGE_TO_CHAT_EVENT, onSendEvent);

  function DeleteHost() {
    const [list, setList] = React.useState(ITEMS);
    const [index, setIndex] = React.useState<number | null>(1);
    const actions: ImageActions = React.useMemo(
      () => ({
        ...fakeActions([]),
        deleteImage: async (assetId) => {
          deleted.push(assetId);
          setList((current) => current.filter((entry) => entry.assetId !== assetId));
          return true;
        },
      }),
      [],
    );
    return (
      <ImageViewer
        items={list}
        index={index}
        onIndexChange={setIndex}
        onClose={() => setIndex(null)}
        actions={actions}
        saveFolderLabel="Pictures › Aiden"
      />
    );
  }

  try {
    render(<DeleteHost />);
    const dialog = await screen.findByRole("dialog");
    assert.ok(within(dialog).getByText("2 of 3"));

    // Send to Chat dispatches aiden:send-image-to-chat with the active assetId.
    fireEvent.click(within(dialog).getByRole("button", { name: "Send to Chat" }));
    assert.deepEqual(sentToChat, [ITEMS[1]!.assetId]);

    // Compare mode defaults to comparing active (#2) against previous (#1).
    fireEvent.click(within(dialog).getByRole("button", { name: "Compare" }));
    const slider = within(dialog).getByRole("slider", { name: "Compare split position" });
    assert.equal(slider.getAttribute("aria-valuenow"), "50");
    assert.equal(dialog.querySelector('[data-compare-image="before"]')?.getAttribute("src"), "thumb-a");
    assert.equal(dialog.querySelector('[data-compare-image="after"]')?.getAttribute("src"), "thumb-b");

    // Keyboard arrow on the split slider moves the slider without stepping the active image.
    slider.focus();
    fireEvent.keyDown(slider, { key: "ArrowRight", shiftKey: true });
    assert.equal(slider.getAttribute("aria-valuenow"), "60");
    assert.ok(within(dialog).getByText("2 of 3"));

    // Clicking another filmstrip thumbnail swaps the compare target to #3.
    const strip = within(dialog).getByRole("list", { name: "Images" });
    fireEvent.click(within(strip).getByRole("button", { name: "Image 3 of 3" }));
    assert.equal(dialog.querySelector('[data-compare-image="before"]')?.getAttribute("src"), "thumb-c");

    // Switching to Side-by-Side shows both panes side-by-side.
    fireEvent.click(within(dialog).getByRole("button", { name: "Side-by-Side" }));
    assert.ok(dialog.querySelector('[data-compare-mode="side-by-side"]'));

    // Exit compare mode and delete the active image (#2 -> advances to remaining adjacent image).
    fireEvent.click(within(dialog).getByRole("button", { name: "Compare" }));
    fireEvent.click(within(dialog).getByRole("button", { name: "Delete image" }));
    const confirmDialog = await screen.findByRole("alertdialog");
    fireEvent.click(within(confirmDialog).getByRole("button", { name: "Delete" }));
    await waitFor(() => assert.deepEqual(deleted, [ITEMS[1]!.assetId]));
    await waitFor(() => assert.equal(screen.queryByRole("alertdialog"), null));
    // Viewer stays open on the adjacent image (now 2 of 2).
    await waitFor(() => assert.ok(within(screen.getByRole("dialog")).getByText("2 of 2")));
  } finally {
    window.removeEventListener(SEND_IMAGE_TO_CHAT_EVENT, onSendEvent);
  }
});

test("OutputNode context menu dispatches Send to Chat", async () => {
  const sent: string[] = [];
  const onSendEvent = (event: Event) => {
    sent.push((event as CustomEvent<{ assetId: string }>).detail.assetId);
  };
  window.addEventListener(SEND_IMAGE_TO_CHAT_EVENT, onSendEvent);
  try {
    const actions: OutputImageActions = {
      open: () => undefined,
      saveAs: () => undefined,
      copy: () => undefined,
      reveal: () => undefined,
      revealLabel: "Show in Finder",
    };
    const refs = ["a"].map((seed) => ({ assetId: seed.repeat(64), width: 8, height: 8, mediaType: "image/png" as const }));
    render(<OutputNodeBody images={refs} urls={{}} actions={actions} />);
    const button = within(screen.getByRole("list", { name: "Generated images" })).getByRole("button");
    button.focus();
    fireEvent.keyDown(button, { key: "F10", shiftKey: true });
    fireEvent.click(within(await screen.findByRole("menu")).getByRole("menuitem", { name: "Send to Chat" }));
    assert.deepEqual(sent, ["a".repeat(64)]);
  } finally {
    window.removeEventListener(SEND_IMAGE_TO_CHAT_EVENT, onSendEvent);
  }
});

test("HistoryPanel offers context-menu Delete Image and manual Prune old runs / Clear unused cache", async () => {
  const deleted: string[] = [];
  const cleanups: CleanupRequest[] = [];
  let retries = 0;
  render(
    <HistoryPanel
      status="ready"
      items={ITEMS}
      saveFolderLabel="Pictures › Aiden"
      onOpen={() => undefined}
      onSaveAll={() => undefined}
      onRevealFolder={() => undefined}
      onRetry={() => {
        retries += 1;
      }}
      onDeleteImage={async (assetId) => {
        deleted.push(assetId);
        return true;
      }}
      onCleanup={async (request) => {
        cleanups.push(request);
        return { ok: true, count: 2 };
      }}
    />,
  );
  // No role="status" inside HistoryPanel.
  assert.equal(document.querySelectorAll('[role="status"]').length, 0);

  // Context menu Delete Image confirms before deleting.
  const firstThumb = screen.getByRole("button", { name: "Open image 1 of 3" });
  fireEvent.contextMenu(firstThumb);
  const ctxMenu = await screen.findByRole("menu");
  fireEvent.click(within(ctxMenu).getByRole("menuitem", { name: "Delete Image" }));
  const delDialog = await screen.findByRole("alertdialog");
  fireEvent.click(within(delDialog).getByRole("button", { name: "Delete" }));
  await waitFor(() => assert.deepEqual(deleted, [ITEMS[0]!.assetId]));
  await waitFor(() => assert.equal(screen.queryByRole("alertdialog"), null));

  // History actions menu: Prune old runs…
  fireEvent.keyDown(screen.getByRole("button", { name: "History actions" }), { key: "Enter" });
  const actionsMenu = await screen.findByRole("menu");
  fireEvent.click(within(actionsMenu).getByRole("menuitem", { name: "Prune old runs…" }));
  const pruneDialog = await screen.findByRole("alertdialog");
  fireEvent.click(within(pruneDialog).getByRole("button", { name: "Prune Runs" }));
  await waitFor(() => assert.deepEqual(cleanups, [{ op: "prune-runs", keep: 20 }]));
  await waitFor(() => assert.equal(screen.queryByRole("alertdialog"), null));

  // History actions menu: Clear unused cache
  fireEvent.keyDown(screen.getByRole("button", { name: "History actions" }), { key: "Enter" });
  const actionsMenu2 = await screen.findByRole("menu");
  fireEvent.click(within(actionsMenu2).getByRole("menuitem", { name: "Clear unused cache" }));
  const cacheDialog = await screen.findByRole("alertdialog");
  fireEvent.click(within(cacheDialog).getByRole("button", { name: "Clear Cache" }));
  await waitFor(() =>
    assert.deepEqual(cleanups, [
      { op: "prune-runs", keep: 20 },
      { op: "clear-recovered" },
    ]),
  );
  assert.equal(retries, 2);
});
