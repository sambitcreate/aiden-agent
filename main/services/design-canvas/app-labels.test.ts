// 5b (S241): the app's label, which Add ▸ Page from app… lists and a Styles frame is titled with.

import assert from "node:assert/strict";
import test from "node:test";
import type { DesignAppsSnapshot } from "../../../renderer/shared/design-app.js";
import { designAppLabel, designPickerApps } from "./app-labels.js";

function snapshot(overrides: Partial<DesignAppsSnapshot> = {}): DesignAppsSnapshot {
  return {
    workspaceId: "w",
    target: "single",
    apps: [],
    candidates: [],
    chosen: [],
    ...overrides,
  } as DesignAppsSnapshot;
}

test("designAppLabel gives a candidate's name, a started app's framework label for ., and the appRoot itself when it's not in the snapshot", () => {
  const named = snapshot({
    candidates: [
      { appRoot: "apps/web", name: "Storefront", framework: "next", frameworkLabel: "Next.js" },
      { appRoot: "apps/docs", framework: "vite", frameworkLabel: "Vite" },
    ] as DesignAppsSnapshot["candidates"],
    apps: [
      {
        workspaceId: "w",
        appRoot: ".",
        source: "started",
        frameworkLabel: "Vite",
        phase: "running",
        since: 0,
        revision: 1,
      },
    ] as DesignAppsSnapshot["apps"],
    chosen: ["apps/kept"],
  });
  assert.equal(designAppLabel(named, "apps/web"), "Storefront");
  assert.equal(
    designAppLabel(named, "apps/docs"),
    "apps/docs",
    "a nameless candidate other than . goes by its folder",
  );
  assert.equal(designAppLabel(named, "."), "Vite");
  assert.equal(designAppLabel(named, "apps/kept"), "apps/kept");
  assert.equal(designAppLabel(named, "apps/gone"), "apps/gone");
  assert.equal(designAppLabel(snapshot(), "."), ".", "never empty");
  assert.deepEqual(
    designPickerApps(named).map((app) => app.appRoot),
    ["apps/web", "apps/docs", ".", "apps/kept"],
    "candidates, then started or attached apps, then canvas.json's choices",
  );
});
