// Behavioral tests for ComponentNodeView and componentNodeOverlay (design mode
// v2 Phase 6a, S396, S408, S410, S413).

import "../../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import * as React from "react";
import { ReactFlowProvider } from "@xyflow/react";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { installBotTestIpc } from "../../main/bots/test-dom";
import type { DesignBoardSnapshot, DesignBoardStatus } from "../../shared/design-app";
import { COMPONENT_SIZE_PRESETS as SHARED_PRESETS } from "../../shared/design-canvas/component-frame";
import type { DesignFrame } from "../../shared/design-canvas/schema";
import { hideFrameError, noteFrameSignal, notePageError } from "../app-frame-feedback";
import { boardRunKeyFor } from "../component-snapshots";
import { componentSnapshotKey, designFrameSnapshots } from "../frame-snapshots";
import { COMPONENT_SIZE_PRESETS, componentNodeOverlay, ComponentNodeView } from "./component-node";
import { DesignNodeContext, type DesignNodeContextValue } from "./design-node-context";
import { useRetiringFrame } from "./frame-parts";

afterEach(() => cleanup());

function sampleFrame(overrides: Partial<DesignFrame> = {}): DesignFrame {
  return {
    id: "card-1",
    kind: "component",
    title: "Primary",
    x: 0,
    y: 0,
    w: 200,
    h: 176,
    appRoot: ".",
    componentFile: "src/Button.canvas.tsx",
    exportName: "Primary",
    viewport: { width: 400, height: 280 },
    scale: 0.5,
    pageId: "page-1",
    createdBy: "person",
    ...overrides,
  };
}

function board(overrides: Partial<DesignBoardStatus> = {}): DesignBoardStatus {
  return {
    workspaceId: "ws-1",
    appRoot: ".",
    frameworkLabel: "Vite",
    phase: "running",
    since: 1,
    origin: "http://127.0.0.1:5174",
    port: 5174,
    runtime: "app-vite",
    revision: 1,
    ...overrides,
  };
}

function stubContext(overrides: Partial<DesignNodeContextValue> = {}): DesignNodeContextValue {
  return {
    chatId: "chat-1",
    workspaceId: "ws-1",
    stylesWatchFailed: () => false,
    firstLiveAppFrame: () => null,
    grant: null,
    live: new Set(["card-1"]),
    visible: true,
    entered: null,
    versionOf: () => 0,
    frameVersionOf: () => 0,
    autoFocusId: null,
    enter: () => {},
    leave: () => {},
    openInBrowser: () => {},
    markMissing: () => {},
    remove: () => {},
    update: () => {},
    openFullWindow: () => {},
    download: () => {},
    comment: () => {},
    moveEnd: () => {},
    editing: null,
    edit: () => {},
    autoFocusDone: () => {},
    pageEditing: null,
    onPageEdit: () => {},
    pageEditCommand: () => {},
    pageEditFinish: () => {},
    pageEditComment: () => {},
    renaming: null,
    rename: () => {},
    resizeStart: () => {},
    activeResize: null,
    setViewport: () => {},
    addAppView: () => {},
    duplicateAppPage: () => {},
    trashAppPage: () => {},
    trashing: new Set(),
    flushCanvas: async () => true,
    ...overrides,
  };
}

test("componentNodeOverlay maps board phases, 6-live cap, and live-off flag accurately", () => {
  assert.equal(
    componentNodeOverlay({ designLive: false, live: true, board: board(), mountResult: null })
      ?.title,
    "Live apps are off",
  );
  assert.deepEqual(
    componentNodeOverlay({ designLive: true, live: true, board: undefined, mountResult: null }),
    {
      title: "Not running",
      detail: "Start the component board to preview this card live.",
      action: "start",
    },
  );
  assert.equal(
    componentNodeOverlay({
      designLive: true,
      live: true,
      board: board({ phase: "consent" }),
      mountResult: null,
    })?.title,
    "Waiting for approval",
  );
  assert.deepEqual(
    componentNodeOverlay({
      designLive: true,
      live: true,
      board: board({ phase: "installing", runtime: "bundled-vite" }),
      mountResult: null,
    }),
    {
      title: "Installing…",
      detail: "Installing the component board runtime.",
    },
  );
  assert.equal(
    componentNodeOverlay({
      designLive: true,
      live: true,
      board: board({ phase: "starting" }),
      mountResult: null,
    })?.title,
    "Starting…",
  );
  const crashed = componentNodeOverlay({
    designLive: true,
    live: true,
    board: board({ phase: "crashed", exitCode: 1 }),
    mountResult: null,
  });
  assert.equal(crashed?.title, "Crashed");
  assert.equal(crashed?.action, "retry");
  assert.equal(crashed?.fixWithAiden, true);
  assert.equal(
    componentNodeOverlay({ designLive: true, live: false, board: board(), mountResult: null })
      ?.title,
    "Not live",
  );
  assert.equal(
    componentNodeOverlay({
      designLive: true,
      live: true,
      board: board(),
      mountResult: {
        origin: "http://127.0.0.1:5174",
        cardPath: "/__aiden/card?file=src%2FButton.canvas.tsx&export=Primary",
      },
    }),
    null,
  );
});

test("ComponentNodeView renders Start board when stopped, Retry + Fix with Aiden when crashed, and Live apps are off when disabled", () => {
  const renderWith = (snapshot: DesignBoardSnapshot, designLive = true, live = true) => {
    cleanup();
    const { container } = render(
      React.createElement(
        DesignNodeContext.Provider,
        { value: stubContext({ live: live ? new Set(["card-1"]) : new Set() }) },
        React.createElement(ComponentNodeView, {
          frame: sampleFrame(),
          selected: false,
          deps: { snapshot, designLive },
        }),
      ),
    );
    return container.textContent ?? "";
  };

  const stoppedHtml = renderWith({ workspaceId: "ws-1", boards: [] }, true, true);
  assert.match(stoppedHtml, /Not running/);
  assert.match(stoppedHtml, /Start board/);
  assert.doesNotMatch(stoppedHtml, /Explore 3 directions|Adopt|Move page file to Trash/);

  const crashedHtml = renderWith(
    { workspaceId: "ws-1", boards: [board({ phase: "crashed", exitCode: 1 })] },
    true,
    true,
  );
  assert.match(crashedHtml, /Crashed/);
  assert.match(crashedHtml, /Retry/);
  assert.match(crashedHtml, /Fix with Aiden/);

  const installingHtml = renderWith(
    { workspaceId: "ws-1", boards: [board({ phase: "installing", runtime: "bundled-vite" })] },
    true,
    true,
  );
  assert.match(installingHtml, /Installing…/);
  assert.match(installingHtml, /Installing the component board runtime\./);
  assert.doesNotMatch(installingHtml, /Start board|Retry/);

  const notLiveHtml = renderWith({ workspaceId: "ws-1", boards: [board()] }, true, false);
  assert.match(notLiveHtml, /Not live/);

  const liveOffHtml = renderWith({ workspaceId: "ws-1", boards: [board()] }, false, true);
  assert.match(liveOffHtml, /Live apps are off/);
});

test("COMPONENT_SIZE_PRESETS matches shared canonical presets (UI m1)", () => {
  assert.deepEqual(COMPONENT_SIZE_PRESETS, SHARED_PRESETS);
  assert.deepEqual(
    COMPONENT_SIZE_PRESETS.map((p) => `${p.label}:${p.width}x${p.height}`),
    ["Compact:280x160", "Card:400x240", "Wide:640x320", "Mobile:390x600"],
  );
});

test("UI B1 + n8 + M2: mounted iframe has inert before entering, drops inert + sets data-app-frame-entered when entered, leaves on own escape or crash, and offers Dark + Download", async () => {
  installBotTestIpc();
  const left: string[] = [];
  const updated: Array<{ id: string; patch: Record<string, unknown> }> = [];
  const downloaded: Array<{ id: string; format: string }> = [];
  const snap: DesignBoardSnapshot = { workspaceId: "ws-1", boards: [board()] };
  const mountFrame = async () => ({
    origin: "http://127.0.0.1:5174",
    cardPath: "/__aiden/card?file=src%2FButton.canvas.tsx&export=Primary",
  });
  // Wide card (w: 640) renders Dark + Download directly in header
  const wideFrame = sampleFrame({
    w: 640,
    h: 356,
    viewport: { width: 640, height: 320 },
    scale: 1,
  });

  const baseCtx = stubContext({
    boardSnapshot: snap,
    leave: (id) => left.push(id),
    update: (id, patch) => updated.push({ id, patch }),
    download: (id, format) => downloaded.push({ id, format }),
  });

  const view = render(
    <ReactFlowProvider>
      <DesignNodeContext.Provider value={baseCtx}>
        <ComponentNodeView frame={wideFrame} selected deps={{ designLive: true, mountFrame }} />
      </DesignNodeContext.Provider>
    </ReactFlowProvider>,
  );

  const iframe = await waitFor(() => {
    const el = document.querySelector<HTMLIFrameElement>('iframe[data-app-frame-id="card-1"]');
    assert.ok(el, "mounted component iframe exists");
    return el;
  });

  // UI B1: React 19 boolean inert={!inside} MUST produce the inert attribute before entering!
  assert.equal(iframe.hasAttribute("inert"), true, "unentered component card iframe must be inert");
  assert.equal(iframe.hasAttribute("data-app-frame-entered"), false);

  // UI M2: Dark toggle button updates colorScheme
  const darkBtn = screen.getByRole("button", { name: "Show Primary dark" });
  fireEvent.click(darkBtn);
  assert.deepEqual(updated, [{ id: "card-1", patch: { colorScheme: "dark" } }]);

  // UI M2 + m2-R2: Download menu on wide card invokes ctx.download(id, "png")
  const downloadBtn = screen.getByRole("button", { name: "Download Primary" });
  await act(async () => {
    fireEvent.pointerDown(downloadBtn, { button: 0, ctrlKey: false });
    fireEvent.keyDown(downloadBtn, { key: "Enter" });
  });
  const pngItem = await waitFor(() => screen.getByRole("menuitem", { name: "PNG image" }));
  await act(async () => {
    fireEvent.click(pngItem);
  });
  assert.deepEqual(downloaded, [{ id: "card-1", format: "png" }]);

  // Enter the card -> inert disappears and data-app-frame-entered="true" appears
  view.rerender(
    <ReactFlowProvider>
      <DesignNodeContext.Provider value={{ ...baseCtx, entered: "card-1" }}>
        <ComponentNodeView frame={wideFrame} selected deps={{ designLive: true, mountFrame }} />
      </DesignNodeContext.Provider>
    </ReactFlowProvider>,
  );
  assert.equal(
    iframe.hasAttribute("inert"),
    false,
    "entered component card iframe must NOT be inert",
  );
  assert.equal(iframe.getAttribute("data-app-frame-entered"), "true");

  // Bridge escape message from another source is ignored; from iframe's own contentWindow leaves!
  const fakeFrameWin = { postMessage: () => {} } as unknown as Window;
  Object.defineProperty(iframe, "contentWindow", { value: fakeFrameWin, configurable: true });
  act(() => {
    window.dispatchEvent(
      new window.MessageEvent("message", {
        origin: "http://127.0.0.1:5174",
        source: window,
        data: { type: "aiden-app:escape" },
      }),
    );
  });
  assert.deepEqual(left, [], "escape from non-iframe source is ignored");
  act(() => {
    window.dispatchEvent(
      new window.MessageEvent("message", {
        origin: "http://127.0.0.1:5174",
        source: fakeFrameWin,
        data: { type: "aiden-app:escape" },
      }),
    );
  });
  assert.deepEqual(left, ["card-1"], "escape from card iframe calls ctx.leave");

  // UI n8: board crash while entered calls ctx.leave
  left.length = 0;
  view.rerender(
    <ReactFlowProvider>
      <DesignNodeContext.Provider
        value={{
          ...baseCtx,
          entered: "card-1",
          boardSnapshot: {
            workspaceId: "ws-1",
            boards: [board({ phase: "crashed", exitCode: 1 })],
          },
        }}
      >
        <ComponentNodeView frame={wideFrame} selected deps={{ designLive: true, mountFrame }} />
      </DesignNodeContext.Provider>
    </ReactFlowProvider>,
  );
  await waitFor(() => assert.deepEqual(left, ["card-1"], "board crash clears entered state"));
});

test("UI m2-R2: default compact (260px) card folds Dark and Download (PDF) into More menu", async () => {
  installBotTestIpc();
  const updated: Array<{ id: string; patch: Record<string, unknown> }> = [];
  const downloaded: Array<{ id: string; format: string }> = [];
  const snap: DesignBoardSnapshot = { workspaceId: "ws-1", boards: [board()] };
  const mountFrame = async () => ({
    origin: "http://127.0.0.1:5174",
    cardPath: "/__aiden/card?file=src%2FButton.canvas.tsx&export=Primary",
  });
  const compactFrame = sampleFrame({
    w: 260,
    h: 176,
    viewport: { width: 260, height: 140 },
    scale: 1,
  });
  const ctx = stubContext({
    boardSnapshot: snap,
    update: (id, patch) => updated.push({ id, patch }),
    download: (id, format) => downloaded.push({ id, format }),
  });

  render(
    <ReactFlowProvider>
      <DesignNodeContext.Provider value={ctx}>
        <ComponentNodeView frame={compactFrame} selected deps={{ designLive: true, mountFrame }} />
      </DesignNodeContext.Provider>
    </ReactFlowProvider>,
  );

  // Header must NOT show standalone Dark or Download buttons on a 260px card
  assert.equal(screen.queryByRole("button", { name: "Show Primary dark" }), null);
  assert.equal(screen.queryByRole("button", { name: "Download Primary" }), null);

  // Open More menu -> toggle Dark checkbox item
  const moreBtn = screen.getByRole("button", { name: "Component card options" });
  await act(async () => {
    fireEvent.pointerDown(moreBtn, { button: 0, ctrlKey: false });
    fireEvent.keyDown(moreBtn, { key: "Enter" });
  });
  const darkItem = await waitFor(() => screen.getByRole("menuitemcheckbox", { name: "Dark" }));
  await act(async () => {
    fireEvent.click(darkItem);
  });
  assert.deepEqual(updated, [{ id: "card-1", patch: { colorScheme: "dark" } }]);

  // Re-open More menu -> open Download submenu -> click PDF
  await act(async () => {
    fireEvent.pointerDown(moreBtn, { button: 0, ctrlKey: false });
    fireEvent.keyDown(moreBtn, { key: "Enter" });
  });
  const downloadSub = await waitFor(() => screen.getByRole("menuitem", { name: "Download" }));
  await act(async () => {
    fireEvent.pointerMove(downloadSub);
    fireEvent.keyDown(downloadSub, { key: "ArrowRight" });
  });
  const pdfItem = await waitFor(() => screen.getByRole("menuitem", { name: "PDF" }));
  await act(async () => {
    fireEvent.click(pdfItem);
  });
  assert.deepEqual(downloaded, [{ id: "card-1", format: "pdf" }]);
});

test("6c: off-live component card renders crisp snapshot without Not live, hides live-only chrome (m4), adds 0 tabbable elements (m5), and clears on board stop/restart (m6)", () => {
  installBotTestIpc();
  const running = board({ since: 10 });
  const runKey = boardRunKeyFor(running)!;
  const frame = sampleFrame({ id: "snap-card", viewport: { width: 400, height: 280 } });
  const key0 = componentSnapshotKey({
    boardRunKey: runKey,
    saveGen: 0,
    viewport: { width: 400, height: 280 },
    appScheme: "light",
    dark: false,
  });
  const key1 = componentSnapshotKey({
    boardRunKey: runKey,
    saveGen: 1,
    viewport: { width: 400, height: 280 },
    appScheme: "light",
    dark: false,
  });

  // Pure helper: hasSnapshot hides Not live
  assert.equal(
    componentNodeOverlay({
      designLive: true,
      live: false,
      board: running,
      mountResult: null,
      hasSnapshot: true,
    }),
    null,
  );
  assert.equal(
    componentNodeOverlay({
      designLive: true,
      live: false,
      board: running,
      mountResult: null,
      hasSnapshot: false,
    })?.title,
    "Not live",
  );

  // Populate snapshot cache and live-only feedback (error hidden + updated dot)
  designFrameSnapshots.set(
    "snap-card",
    key0,
    "data:image/png;base64,OFFSCREEN0",
    undefined,
    "offscreen",
  );
  notePageError("snap-card", { origin: "page", kind: "error", message: "boom", more: 0 }, 100);
  hideFrameError("snap-card");
  noteFrameSignal("snap-card", "hmr", 200);

  const renderCard = (opts: {
    boardStatus?: DesignBoardStatus[];
    saveGen?: number;
    skipped?: boolean;
  }) => {
    const snap: DesignBoardSnapshot = {
      workspaceId: "ws-1",
      boards: opts.boardStatus ?? [running],
    };
    return (
      <ReactFlowProvider>
        <DesignNodeContext.Provider
          value={stubContext({
            live: new Set(),
            boardSnapshot: snap,
            boardSaveGen: () => opts.saveGen ?? 0,
            appScheme: "light",
            componentSnapshotSkipped: (_id, k) => Boolean(opts.skipped && k === key1),
          })}
        >
          <ComponentNodeView frame={frame} selected={false} deps={{ designLive: true }} />
        </DesignNodeContext.Provider>
      </ReactFlowProvider>
    );
  };

  try {
    const view = render(renderCard({}));
    const img = view.container.querySelector<HTMLImageElement>(
      'img[data-component-snapshot="true"]',
    );
    assert.ok(img, "off-live snapshot img is rendered");
    assert.equal(img.getAttribute("src"), "data:image/png;base64,OFFSCREEN0");
    assert.equal(img.getAttribute("alt"), "");
    assert.doesNotMatch(view.container.textContent ?? "", /Not live/);
    assert.match(view.container.textContent ?? "", /Snapshot\. Select to load live\./);
    // m5: 0 tabbable elements inside the snapshot wrapper
    const snapWrapper = img.parentElement!;
    assert.equal(
      snapWrapper.querySelectorAll('a,button,input,select,textarea,[tabindex]:not([tabindex="-1"])')
        .length,
      0,
    );
    // m4: live-only Show error button and updated dot are suppressed while off-live
    assert.equal(view.container.querySelector("[data-updated-dot]"), null);
    assert.equal(screen.queryByRole("button", { name: "Show error" }), null);

    // Flicker-free save refresh: saveGen bumps 0 -> 1 before new PNG arrives -> keeps lastGood
    view.rerender(renderCard({ saveGen: 1, skipped: false }));
    const stillImg = view.container.querySelector<HTMLImageElement>(
      'img[data-component-snapshot="true"]',
    );
    assert.equal(stillImg?.getAttribute("src"), "data:image/png;base64,OFFSCREEN0");

    // If new saveGen is marked skipped (e.g. too-large), falls back cleanly to Not live
    view.rerender(renderCard({ saveGen: 1, skipped: true }));
    assert.equal(view.container.querySelector('img[data-component-snapshot="true"]'), null);
    assert.match(view.container.textContent ?? "", /Not live/);

    // Restore exact snapshot, then stop the board -> stale snapshot clears immediately (m6)
    view.rerender(renderCard({ saveGen: 0, skipped: false }));
    assert.ok(view.container.querySelector('img[data-component-snapshot="true"]'));
    view.rerender(renderCard({ boardStatus: [board({ phase: "stopped", origin: undefined })] }));
    assert.equal(view.container.querySelector('img[data-component-snapshot="true"]'), null);
    assert.match(view.container.textContent ?? "", /Not running/);
    // FrameSkeleton renders role="img" aria-label={frame.title} underneath the Not running overlay
    assert.ok(
      view.container.querySelector('[role="img"][aria-label="Primary"]'),
      "FrameSkeleton renders when board stops",
    );

    // Board restarts with new since (11) -> old since=10 snapshot does NOT show
    view.rerender(renderCard({ boardStatus: [board({ since: 11 })] }));
    assert.equal(view.container.querySelector('img[data-component-snapshot="true"]'), null);
    assert.match(view.container.textContent ?? "", /Not live/);

    // UI m2: cache eviction immediately drops the rendered image with zero data URL retained in React state
    view.rerender(renderCard({ boardStatus: [running], saveGen: 0, skipped: false }));
    assert.ok(
      view.container.querySelector('img[data-component-snapshot="true"]'),
      "snapshot visible while cached",
    );
    act(() => {
      designFrameSnapshots.forget("snap-card");
    });
    assert.equal(
      view.container.querySelector('img[data-component-snapshot="true"]'),
      null,
      "evicting/forgetting from FrameSnapshotCache clears rendered img immediately",
    );
    assert.match(view.container.textContent ?? "", /Not live/);
  } finally {
    designFrameSnapshots.forget("snap-card");
  }
});

test("6c (UI n2): off-live snapshot img renders at viewport × scale from top-left even when frame w/h differs", () => {
  installBotTestIpc();
  const running = board({ since: 20 });
  const runKey = boardRunKeyFor(running)!;
  // Custom frame w/h (320×260) larger than viewport × scale (400×280 @ 0.5 = 200×140)
  const customFrame = sampleFrame({
    id: "geom-card",
    w: 320,
    h: 260,
    viewport: { width: 400, height: 280 },
    scale: 0.5,
  });
  const key = componentSnapshotKey({
    boardRunKey: runKey,
    saveGen: 0,
    viewport: { width: 400, height: 280 },
    appScheme: "light",
    dark: false,
  });
  designFrameSnapshots.set("geom-card", key, "data:image/png;base64,GEOM", undefined, "offscreen");
  try {
    const view = render(
      <ReactFlowProvider>
        <DesignNodeContext.Provider
          value={stubContext({
            live: new Set(),
            boardSnapshot: { workspaceId: "ws-1", boards: [running] },
            boardSaveGen: () => 0,
            appScheme: "light",
          })}
        >
          <ComponentNodeView frame={customFrame} selected={false} deps={{ designLive: true }} />
        </DesignNodeContext.Provider>
      </ReactFlowProvider>,
    );
    const img = view.container.querySelector<HTMLImageElement>(
      'img[data-component-snapshot="true"]',
    );
    assert.ok(img, "off-live snapshot img rendered");
    assert.equal(img.style.width, "200px", "img width matches viewport.width * scale");
    assert.equal(img.style.height, "140px", "img height matches viewport.height * scale");
  } finally {
    designFrameSnapshots.forget("geom-card");
  }
});

test("6c (m6): useRetiringFrame with empty string version performs zero screen captures", async () => {
  const calls = installBotTestIpc({
    "designCanvas:capture": () => ({ dataUrl: "data:image/png;base64,SHOULD_NOT_HAPPEN" }),
  });
  function Probe({ live }: { live: boolean }) {
    const ref = React.useRef<HTMLDivElement | null>(null);
    const retiring = useRetiringFrame({
      frameId: "empty-ver-card",
      version: "",
      live,
      showing: true,
      content: ref,
    });
    return (
      <div ref={ref} data-retiring={String(retiring)}>
        probe
      </div>
    );
  }
  const view = render(<Probe live />);
  view.rerender(<Probe live={false} />);
  await act(async () => {
    await Promise.resolve();
  });
  assert.equal(view.container.querySelector('[data-retiring="true"]'), null);
  assert.equal(calls.filter((c) => c.channel === "designCanvas:capture").length, 0);
});
