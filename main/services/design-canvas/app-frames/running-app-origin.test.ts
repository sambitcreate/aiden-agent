// Which origin a live app frame or design_inspect may load (design mode v2
// Phase 4a, S147): the chat's own workspace's running app, tied back to its
// app root by the servers' exact-address lookup.

import assert from "node:assert/strict";
import test from "node:test";
import type { DesignAppsSnapshot } from "../../../../renderer/shared/design-app.ts";
import { runningAppOrigin } from "./running-app-origin.ts";

const ORIGIN = "http://127.0.0.1:5173";
function servers(app: Partial<DesignAppsSnapshot["apps"][number]> | null, owner: { workspaceId: string; appRoot: string } | undefined) {
  const snapshot: DesignAppsSnapshot = {
    workspaceId: "ws-1",
    target: "single",
    apps: app
      ? [{ workspaceId: "ws-1", appRoot: "web", source: "started", frameworkLabel: "Vite", phase: "running", since: 1, revision: 1, origin: ORIGIN, port: 5173, ...app }]
      : [],
    candidates: [],
    chosen: [],
  };
  return { apps: { snapshot: async () => snapshot, appForOrigin: (origin: string) => (origin === ORIGIN ? owner : undefined) } };
}

test("the running app's origin, when its holder ties it back to the same workspace and app root", async () => {
  assert.equal(await runningAppOrigin(servers({}, { workspaceId: "ws-1", appRoot: "web" }), "ws-1", "web"), ORIGIN);
});

test("an origin whose holder is gone, or whose app root or workspace differs, isn't running", async () => {
  assert.equal(await runningAppOrigin(servers({}, undefined), "ws-1", "web"), null, "the holder was lost");
  assert.equal(await runningAppOrigin(servers({}, { workspaceId: "ws-1", appRoot: "docs" }), "ws-1", "web"), null);
  assert.equal(await runningAppOrigin(servers({}, { workspaceId: "ws-2", appRoot: "web" }), "ws-1", "web"), null);
});

test("a stopped app, another app root, or an origin that isn't loopback isn't running", async () => {
  const owner = { workspaceId: "ws-1", appRoot: "web" };
  assert.equal(await runningAppOrigin(servers({ phase: "stopped" }, owner), "ws-1", "web"), null);
  assert.equal(await runningAppOrigin(servers({ appRoot: "docs" }, owner), "ws-1", "web"), null);
  assert.equal(await runningAppOrigin(servers({ origin: "http://example.com:5173" }, owner), "ws-1", "web"), null);
  assert.equal(await runningAppOrigin(servers(null, owner), "ws-1", "web"), null);
});
