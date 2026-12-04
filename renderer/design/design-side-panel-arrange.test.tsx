// The side panel's Arrange section (4c): Tidy up and Copy as image, with the live flag on.
import "../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { emptyDesignCanvas, type DesignFrame } from "../shared/design-canvas/schema";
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
