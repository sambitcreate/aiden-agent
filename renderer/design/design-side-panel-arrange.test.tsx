// The side panel's Arrange section (4c): Tidy up and Copy as image, with the live flag on.
import "../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { emptyDesignCanvas, type DesignFrame } from "../shared/design-canvas/schema";
import { createReadyForDev } from "../shared/design-canvas/ready-for-dev";
import { markFrameUpdated, resetFrameFeedbackForTests } from "./app-frame-feedback";
import {
  recordBoardSaveForTests,
  resetBoardSaveGenerationsForTests,
  useBoardSaveGenerations,
} from "./component-snapshots";
import { DesignSidePanel, type DesignSidePanelProps } from "./design-side-panel";
import type { DesignTweakOps } from "./design-tweaks-panel";

afterEach(() => cleanup());

const noTweaks = new Proxy({}, { get: () => () => false }) as DesignTweakOps;

function note(id: string): DesignFrame {
  return {
    id,
    kind: "note",
    title: id,
    x: 0,
    y: 0,
    w: 200,
    h: 120,
    text: id,
    pageId: "page-1",
    createdBy: "person",
  };
}

function panel(selection: string[], extra: Partial<DesignSidePanelProps> = {}) {
  render(
    <DesignSidePanel
      doc={{ ...emptyDesignCanvas(), frames: [note("One"), note("Two")] }}
      pageId="page-1"
      selection={new Set(selection)}
      tab="properties"
      tweaks={noTweaks}
      onTab={() => {}}
      onClose={() => {}}
      readSource={async () => ({ error: "unavailable" })}
      versionOf={() => 0}
      onSelect={() => {}}
      update={() => {}}
      moveTo={() => {}}
      resizeTo={() => {}}
      reorder={() => {}}
      step={() => {}}
      {...extra}
    />,
  );
}

test("4c: the Arrange section offers Tidy up and Copy as image with any selection count", () => {
  for (const selection of [[], ["One"], ["One", "Two"]]) {
    const pressed: string[] = [];
    panel(selection, {
      arrange: { onTidy: () => pressed.push("tidy"), onCopyImage: () => pressed.push("copy") },
    });
    const section = screen.getByRole("region", { name: "Arrange" });
    fireEvent.click(within(section).getByRole("button", { name: "Tidy up" }));
    fireEvent.click(within(section).getByRole("button", { name: "Copy as image" }));
    assert.deepEqual(pressed, ["tidy", "copy"], JSON.stringify(selection));
    cleanup();
  }
});

test("4c: flag off: no Arrange section", () => {
  panel([]);
  assert.equal(screen.queryByRole("region", { name: "Arrange" }), null);
  assert.equal(screen.queryByRole("button", { name: "Tidy up" }), null);
});

test("6a (m11): selecting a component card shows its Properties and loads its *.canvas.tsx file in Code", async () => {
  const card: DesignFrame = {
    id: "card-1",
    kind: "component",
    title: "Primary",
    x: 40,
    y: 80,
    w: 200,
    h: 176,
    appRoot: ".",
    componentFile: "src/components/Button.canvas.tsx",
    exportName: "Primary",
    viewport: { width: 400, height: 280 },
    scale: 0.5,
    pageId: "page-1",
    createdBy: "person",
  };
  const readIds: string[] = [];
  panel(["card-1"], {
    doc: { ...emptyDesignCanvas(), frames: [card] },
    tab: "properties",
  });
  assert.ok(screen.getByText("Primary"), "Properties shows component card title");
  assert.ok(screen.getByText("Component"), "Properties shows Component kind label");
  assert.equal((screen.getByLabelText("Width") as HTMLInputElement).value, "200");
  cleanup();

  panel(["card-1"], {
    doc: { ...emptyDesignCanvas(), frames: [card] },
    tab: "code",
    readSource: async (frameId) => {
      readIds.push(frameId);
      return {
        text: "export function Primary() { return <button>Go</button>; }",
        truncated: false,
      };
    },
  });
  await act(async () => {
    await new Promise((r) => setTimeout(r, 20));
  });
  assert.deepEqual(readIds, ["card-1"]);
  assert.ok(screen.getByText(/src\/components\/Button\.canvas\.tsx/));
  assert.match(screen.getByLabelText("Code").textContent ?? "", /export function Primary/);
});

test("H7 + H8: Properties Handoff section toggles Ready for Dev, detects live-save/config/comment staleness, and fires Implement & open PR", () => {
  resetFrameFeedbackForTests();
  const baseApp: DesignFrame = {
    id: "app-1",
    kind: "app",
    title: "Pricing",
    x: 0,
    y: 0,
    w: 640,
    h: 436,
    appRoot: ".",
    route: "/pricing",
    viewport: { width: 1280, height: 800 },
    scale: 0.5,
    pageId: "page-1",
    createdBy: "aiden",
  };
  const actions: string[] = [];
  const handoff = {
    onToggleReady: (id: string) => actions.push(`toggle:${id}`),
    onReconfirmReady: (id: string) => actions.push(`reconfirm:${id}`),
    onHandoffPr: (id: string) => actions.push(`pr:${id}`),
  };

  // Notes do not get a Handoff section.
  panel(["One"], { handoff });
  assert.equal(screen.queryByRole("region", { name: "Handoff" }), null);
  cleanup();

  // Draft app frame shows Mark ready for dev + Implement & open PR.
  panel(["app-1"], { doc: { ...emptyDesignCanvas(), frames: [baseApp] }, handoff });
  const draftSection = screen.getByRole("region", { name: "Handoff" });
  assert.ok(within(draftSection).getByText("Draft"));
  fireEvent.click(within(draftSection).getByRole("button", { name: "Mark ready for dev" }));
  fireEvent.click(within(draftSection).getByRole("button", { name: "Implement & open PR" }));
  assert.deepEqual(actions, ["toggle:app-1", "pr:app-1"]);
  cleanup();

  // Clean Ready app frame shows green badge + Clear ready.
  const readyApp: DesignFrame = {
    ...baseApp,
    readyForDev: createReadyForDev(baseApp, "person", new Date("2026-12-04T12:00:00.000Z")),
  };
  panel(["app-1"], { doc: { ...emptyDesignCanvas(), frames: [readyApp] }, handoff });
  const readySection = screen.getByRole("region", { name: "Handoff" });
  assert.ok(within(readySection).getByText("Ready for dev"));
  assert.ok(within(readySection).getByText("Marked by you"));
  assert.ok(within(readySection).getByRole("button", { name: "Clear ready" }));
  cleanup();

  // Live save after approval flips status to Needs re-review with Re-confirm ready button.
  markFrameUpdated("app-1");
  actions.length = 0;
  panel(["app-1"], { doc: { ...emptyDesignCanvas(), frames: [readyApp] }, handoff });
  const staleSection = screen.getByRole("region", { name: "Handoff" });
  assert.ok(within(staleSection).getByText("Needs re-review"));
  assert.match(staleSection.textContent ?? "", /code updated since approval/u);
  fireEvent.click(within(staleSection).getByRole("button", { name: "Re-confirm ready" }));
  assert.deepEqual(actions, ["reconfirm:app-1"]);
  resetFrameFeedbackForTests();
});

test("H7: live app saves occurring while the canvas is unmounted mark a Ready frame stale on remount", () => {
  resetFrameFeedbackForTests();
  resetBoardSaveGenerationsForTests();
  const approvedAt = new Date("2026-12-04T12:00:00.000Z");
  const baseApp: DesignFrame = {
    id: "app-unmount",
    kind: "app",
    title: "Pricing",
    x: 0,
    y: 0,
    w: 640,
    h: 436,
    appRoot: "web",
    route: "/pricing",
    viewport: { width: 1280, height: 800 },
    scale: 0.5,
    pageId: "page-1",
    createdBy: "aiden",
  };
  const readyApp: DesignFrame = {
    ...baseApp,
    readyForDev: createReadyForDev(baseApp, "person", approvedAt),
  };

  function Harness() {
    const boardSaves = useBoardSaveGenerations("ws-unmount", true);
    return (
      <DesignSidePanel
        doc={{ ...emptyDesignCanvas(), frames: [readyApp] }}
        pageId="page-1"
        selection={new Set(["app-unmount"])}
        tab="properties"
        tweaks={noTweaks}
        onTab={() => {}}
        onClose={() => {}}
        readSource={async () => ({ error: "unavailable" })}
        versionOf={() => 0}
        onSelect={() => {}}
        update={() => {}}
        moveTo={() => {}}
        resizeTo={() => {}}
        reorder={() => {}}
        step={() => {}}
        handoff={{
          onToggleReady: () => {},
          onReconfirmReady: () => {},
          onHandoffPr: () => {},
          lastSavedAtMs: (frame) => {
            const last = boardSaves.saveStateOf(frame.appRoot ?? ".").lastSavedAt;
            return last > 0 ? last : null;
          },
          unresolvedComments: () => 0,
        }}
      />
    );
  }

  // Initially cleanly Ready.
  const firstMount = render(<Harness />);
  assert.ok(within(screen.getByRole("region", { name: "Handoff" })).getByText("Ready for dev"));

  // Unmount (e.g., user switches to another chat), then a save lands in appRoot "web".
  firstMount.unmount();
  recordBoardSaveForTests(
    { workspaceId: "ws-unmount", appRoot: "web" },
    approvedAt.getTime() + 60_000,
  );

  // Remount: frame must show Needs re-review with code-saved reason.
  render(<Harness />);
  const afterRemount = screen.getByRole("region", { name: "Handoff" });
  assert.ok(within(afterRemount).getByText("Needs re-review"));
  assert.match(afterRemount.textContent ?? "", /code updated since approval/u);

  resetBoardSaveGenerationsForTests();
  resetFrameFeedbackForTests();
});
