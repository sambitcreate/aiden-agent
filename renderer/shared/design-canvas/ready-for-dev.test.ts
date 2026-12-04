import assert from "node:assert/strict";
import test from "node:test";
import {
  canMarkReadyForDev,
  createReadyForDev,
  DESIGN_READY_FOR_DEV_LIMITS,
  parseReadyForDev,
  readyForDevFingerprint,
  readyForDevStaleSummary,
  readyForDevStatus,
} from "./ready-for-dev.js";
import type { DesignFrame } from "./schema.js";

function appFrame(overrides: Partial<DesignFrame> = {}): DesignFrame {
  return {
    id: "app-1",
    kind: "app",
    title: "Pricing",
    pageId: "page-1",
    x: 100,
    y: 200,
    w: 640,
    h: 436,
    createdBy: "aiden",
    appRoot: "web",
    route: "/pricing",
    viewport: { width: 1280, height: 800 },
    scale: 0.5,
    colorScheme: "light",
    ...overrides,
  };
}

function componentFrame(overrides: Partial<DesignFrame> = {}): DesignFrame {
  return {
    id: "comp-1",
    kind: "component",
    title: "Primary",
    pageId: "page-1",
    x: 0,
    y: 0,
    w: 400,
    h: 276,
    createdBy: "person",
    appRoot: ".",
    componentFile: "src/Button.canvas.tsx",
    exportName: "Primary",
    viewport: { width: 400, height: 240 },
    scale: 1,
    ...overrides,
  };
}

function fileFrame(overrides: Partial<DesignFrame> = {}): DesignFrame {
  return {
    id: "file-1",
    kind: "file",
    title: "Landing",
    pageId: "page-1",
    x: 0,
    y: 0,
    w: 640,
    h: 480,
    createdBy: "person",
    path: "design/landing.html",
    designWidth: 1280,
    tweaks: { accent: "blue", density: "compact" },
    ...overrides,
  };
}

test("canMarkReadyForDev allows only app, component, and file frames", () => {
  assert.equal(canMarkReadyForDev("app"), true);
  assert.equal(canMarkReadyForDev("component"), true);
  assert.equal(canMarkReadyForDev("file"), true);
  for (const kind of ["note", "shape", "group", "styles", "artifact", "image", "connector", "stroke", "text", "frame"] as const) {
    assert.equal(canMarkReadyForDev(kind), false, kind);
  }
});

test("readyForDevFingerprint ignores canvas position, scale, and title, but tracks rendered settings", () => {
  const base = appFrame();
  const moved: DesignFrame = { ...base, x: 999, y: -400, w: 320, h: 236, scale: 0.25, title: "Renamed", label: "v2" };
  assert.equal(readyForDevFingerprint(base), readyForDevFingerprint(moved));
  assert.notEqual(readyForDevFingerprint(base), readyForDevFingerprint({ ...base, route: "/billing" }));
  assert.notEqual(readyForDevFingerprint(base), readyForDevFingerprint({ ...base, viewport: { width: 390, height: 844 } }));
  assert.notEqual(readyForDevFingerprint(base), readyForDevFingerprint({ ...base, colorScheme: "dark" }));
  assert.notEqual(readyForDevFingerprint(base), readyForDevFingerprint({ ...base, appRoot: "admin" }));

  const comp = componentFrame();
  assert.notEqual(readyForDevFingerprint(comp), readyForDevFingerprint({ ...comp, exportName: "Secondary" }));
  assert.notEqual(readyForDevFingerprint(comp), readyForDevFingerprint({ ...comp, componentFile: "src/Other.canvas.tsx" }));
  assert.notEqual(readyForDevFingerprint(comp), readyForDevFingerprint({ ...comp, colorScheme: "dark" }));

  const file = fileFrame();
  assert.equal(
    readyForDevFingerprint(file),
    readyForDevFingerprint({ ...file, tweaks: { density: "compact", accent: "blue" } }),
    "tweak key order does not change fingerprint",
  );
  assert.notEqual(readyForDevFingerprint(file), readyForDevFingerprint({ ...file, designWidth: 390 }));
  assert.notEqual(readyForDevFingerprint(file), readyForDevFingerprint({ ...file, dark: true }));
  assert.notEqual(readyForDevFingerprint(file), readyForDevFingerprint({ ...file, tweaks: { accent: "red", density: "compact" } }));
});

test("parseReadyForDev validates fields and drops malformed payloads", () => {
  const valid = parseReadyForDev({ markedAt: "2026-12-04T12:00:00.000Z", markedBy: "person", fingerprint: "app|.|/|1280x800|light" });
  assert.deepEqual(valid, { markedAt: "2026-12-04T12:00:00.000Z", markedBy: "person", fingerprint: "app|.|/|1280x800|light" });
  assert.deepEqual(parseReadyForDev({ markedAt: "2026-12-04T12:00:00.000Z", markedBy: "aiden" }), {
    markedAt: "2026-12-04T12:00:00.000Z",
    markedBy: "aiden",
  });
  const longFp = "x".repeat(DESIGN_READY_FOR_DEV_LIMITS.fingerprintChars + 50);
  assert.equal(
    parseReadyForDev({ markedAt: "2026-12-04T12:00:00.000Z", markedBy: "person", fingerprint: longFp })?.fingerprint?.length,
    DESIGN_READY_FOR_DEV_LIMITS.fingerprintChars,
  );
  for (const bad of [
    null,
    "ready",
    {},
    { markedAt: "not-a-date", markedBy: "person" },
    { markedAt: "2026-12-04T12:00:00.000Z", markedBy: "bot" },
    { markedAt: "2026-12-04T12:00:00.000Z", markedBy: "person", fingerprint: "bad\nline" },
    { markedAt: "2026-12-04T12:00:00.000Z", markedBy: "person", fingerprint: 42 },
  ]) {
    assert.equal(parseReadyForDev(bad), undefined, JSON.stringify(bad));
  }
});

test("readyForDevStatus detects clean ready, config-changed, code-saved, and open-comments staleness", () => {
  const unmarked = appFrame();
  assert.deepEqual(readyForDevStatus(unmarked), { state: "none" });

  const approvedAt = new Date("2026-12-04T12:00:00.000Z");
  const stamped = appFrame({ readyForDev: createReadyForDev(unmarked, "person", approvedAt) });
  assert.deepEqual(readyForDevStatus(stamped, { lastSavedAtMs: approvedAt.getTime() - 1000, openComments: 0 }), {
    state: "ready",
    markedAt: "2026-12-04T12:00:00.000Z",
    markedBy: "person",
    reasons: [],
  });

  const moved = { ...stamped, x: 500, y: 500, title: "Still Ready" };
  assert.equal(readyForDevStatus(moved).state, "ready");

  const resizedViewport = { ...stamped, viewport: { width: 390, height: 844 } };
  const staleAll = readyForDevStatus(resizedViewport, {
    lastSavedAtMs: approvedAt.getTime() + 5000,
    openComments: 2,
  });
  assert.deepEqual(staleAll, {
    state: "stale",
    markedAt: "2026-12-04T12:00:00.000Z",
    markedBy: "person",
    reasons: ["config-changed", "code-saved", "open-comments"],
  });
  assert.equal(
    readyForDevStaleSummary(staleAll.reasons, 2),
    "code updated since approval, frame settings changed, 2 unresolved comments",
  );
  assert.equal(readyForDevStaleSummary(["open-comments"], 1), "1 unresolved comment");
});
