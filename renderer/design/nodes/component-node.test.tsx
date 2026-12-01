// Behavioral tests for ComponentNodeView and componentNodeOverlay (design mode
// v2 Phase 6a, S396, S408, S410, S413).

import "../../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import * as React from "react";
import { cleanup, render } from "@testing-library/react";
import type { DesignBoardSnapshot, DesignBoardStatus } from "../../shared/design-app";
import type { DesignFrame } from "../../shared/design-canvas/schema";
import { COMPONENT_SIZE_PRESETS, componentNodeOverlay, ComponentNodeView } from "./component-node";
import { DesignNodeContext, type DesignNodeContextValue } from "./design-node-context";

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
  assert.equal(componentNodeOverlay({ designLive: false, live: true, board: board(), mountResult: null })?.title, "Live apps are off");
  assert.deepEqual(componentNodeOverlay({ designLive: true, live: true, board: undefined, mountResult: null }), {
    title: "Not running",
    detail: "Start the component board to preview this card live.",
    action: "start",
  });
  assert.equal(componentNodeOverlay({ designLive: true, live: true, board: board({ phase: "consent" }), mountResult: null })?.title, "Waiting for approval");
  assert.equal(componentNodeOverlay({ designLive: true, live: true, board: board({ phase: "starting" }), mountResult: null })?.title, "Starting…");
  const crashed = componentNodeOverlay({
    designLive: true,
    live: true,
    board: board({ phase: "crashed", exitCode: 1 }),
    mountResult: null,
  });
  assert.equal(crashed?.title, "Crashed");
  assert.equal(crashed?.action, "retry");
  assert.equal(crashed?.fixWithAiden, true);
  assert.equal(componentNodeOverlay({ designLive: true, live: false, board: board(), mountResult: null })?.title, "Not live");
  assert.equal(componentNodeOverlay({ designLive: true, live: true, board: board(), mountResult: { origin: "http://127.0.0.1:5174", cardPath: "/__aiden/card?file=src%2FButton.canvas.tsx&export=Primary" } }), null);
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

  const crashedHtml = renderWith({ workspaceId: "ws-1", boards: [board({ phase: "crashed", exitCode: 1 })] }, true, true);
  assert.match(crashedHtml, /Crashed/);
  assert.match(crashedHtml, /Retry/);
  assert.match(crashedHtml, /Fix with Aiden/);

  const notLiveHtml = renderWith({ workspaceId: "ws-1", boards: [board()] }, true, false);
  assert.match(notLiveHtml, /Not live/);

  const liveOffHtml = renderWith({ workspaceId: "ws-1", boards: [board()] }, false, true);
  assert.match(liveOffHtml, /Live apps are off/);
});

test("COMPONENT_SIZE_PRESETS includes Compact, Card, Wide, and Mobile within component viewport limits", () => {
  assert.deepEqual(
    COMPONENT_SIZE_PRESETS.map((p) => p.label),
    ["Compact", "Card", "Wide", "Mobile"],
  );
  for (const preset of COMPONENT_SIZE_PRESETS) {
    assert.ok(preset.width >= 120 && preset.height >= 80, preset.label);
  }
});
