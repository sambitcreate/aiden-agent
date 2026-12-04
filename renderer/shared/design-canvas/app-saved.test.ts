// designCanvas:appSaved as the renderer reads it (design mode v2 Phase 4b,
// S152): no paths, a bounded look-back, and an own-write name that is one
// short line.

import assert from "node:assert/strict";
import test from "node:test";

import { parseDesignAppSaved, parseDesignAppSaveWatchOff } from "./app-saved.ts";

const base = { workspaceId: "ws-1", appRoot: "apps/web", elapsedMs: 300 };

test("parseDesignAppSaved keeps elapsedMs 0–2300 and a single-line own name of at most 120 characters", () => {
  assert.deepEqual(parseDesignAppSaved(base), base);
  assert.deepEqual(parseDesignAppSaved({ ...base, appRoot: ".", elapsedMs: 0 }), {
    ...base,
    appRoot: ".",
    elapsedMs: 0,
  });
  assert.deepEqual(parseDesignAppSaved({ ...base, elapsedMs: 2300 }), { ...base, elapsedMs: 2300 });
  for (const elapsedMs of [-1, 2301, 1.5, "300", undefined])
    assert.equal(parseDesignAppSaved({ ...base, elapsedMs }), null, String(elapsedMs));
  assert.deepEqual(parseDesignAppSaved({ ...base, own: { name: "Header‮.tsx\n", count: 1 } }), {
    ...base,
    own: { name: "Header.tsx", count: 1 },
  });
  assert.deepEqual(parseDesignAppSaved({ ...base, own: { name: "a".repeat(120), count: 2 } }), {
    ...base,
    own: { name: "a".repeat(120), count: 2 },
  });
  assert.equal(parseDesignAppSaved({ ...base, own: { name: "a".repeat(121), count: 1 } }), null);
  assert.equal(parseDesignAppSaved({ ...base, own: { name: "", count: 1 } }), null);
  assert.equal(parseDesignAppSaved({ ...base, workspaceId: "" }), null);
  assert.equal(parseDesignAppSaved({ ...base, appRoot: "../x" }), null);
  assert.equal(parseDesignAppSaved(null), null);
});

test("an appSaved with paths or a negative count is null", () => {
  assert.equal(parseDesignAppSaved({ ...base, own: { name: "src/Header.tsx", count: 1 } }), null);
  assert.equal(parseDesignAppSaved({ ...base, own: { name: "src\\Header.tsx", count: 1 } }), null);
  assert.equal(parseDesignAppSaved({ ...base, paths: ["src/Header.tsx"] }), null);
  assert.equal(parseDesignAppSaved({ ...base, own: { name: "Header.tsx", count: -1 } }), null);
  assert.equal(parseDesignAppSaved({ ...base, own: { name: "Header.tsx", count: 0 } }), null);
  assert.equal(parseDesignAppSaved({ ...base, own: { name: "Header.tsx", count: 1.5 } }), null);
});

test("parseDesignAppSaveWatchOff keeps a workspace, an app root and the run's since, and nothing else (S312, S314, S325)", () => {
  assert.deepEqual(
    parseDesignAppSaveWatchOff({ workspaceId: "ws-1", appRoot: "apps/web", since: 3 }),
    { workspaceId: "ws-1", appRoot: "apps/web", since: 3 },
  );
  assert.deepEqual(parseDesignAppSaveWatchOff({ workspaceId: "ws-1", appRoot: ".", since: 0 }), {
    workspaceId: "ws-1",
    appRoot: ".",
    since: 0,
  });
  for (const value of [
    null,
    {},
    { workspaceId: "ws-1", appRoot: "." },
    { workspaceId: "", appRoot: ".", since: 1 },
    { workspaceId: "ws-1", appRoot: "../x", since: 1 },
    { workspaceId: "ws-1", appRoot: ".", since: -1 },
    { workspaceId: "ws-1", appRoot: ".", since: 1.5 },
    { workspaceId: "ws-1", appRoot: ".", since: 1, code: "EMFILE" },
  ]) {
    assert.equal(parseDesignAppSaveWatchOff(value), null, JSON.stringify(value));
  }
});
