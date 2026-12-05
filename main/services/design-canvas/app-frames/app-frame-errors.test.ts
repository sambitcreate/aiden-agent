// Main's store of live app frames' errors for canvas_read (design mode v2
// Phase 4b, S162, S181): bounded per workspace, cleared by a run's edges, a
// stale route and a null.

import assert from "node:assert/strict";
import test from "node:test";
import type { DesignAppStatus } from "../../../../renderer/shared/design-app.ts";
import { DesignAppFrameErrors, type StoredFrameError } from "./app-frame-errors.ts";

function app(
  appRoot: string,
  phase: DesignAppStatus["phase"],
  revision = 1,
): Pick<DesignAppStatus, "appRoot" | "phase"> & DesignAppStatus {
  return {
    workspaceId: "ws",
    appRoot,
    source: "started",
    frameworkLabel: "Vite",
    phase,
    since: 1,
    revision,
  } as DesignAppStatus;
}

const error = (appRoot: string, message = "Boom"): StoredFrameError => ({
  origin: "page",
  message,
  appRoot,
});

function running(errors: DesignAppFrameErrors, ...roots: string[]) {
  errors.syncStatus({ workspaceId: "ws", apps: roots.map((root) => app(root, "running")) });
}

test("a report is read back for its frame and route, and null clears it", () => {
  const errors = new DesignAppFrameErrors();
  running(errors, ".");
  errors.report("ws", "app-1", { route: "/", server: "app", error: error(".") });
  assert.deepEqual(errors.errorFor("ws", { id: "app-1", route: "/" }), error("."));
  assert.equal(
    errors.errorFor("other", { id: "app-1", route: "/" }),
    undefined,
    "another workspace's store",
  );
  errors.report("ws", "app-1", { route: "/", server: "app", error: null });
  assert.equal(errors.errorFor("ws", { id: "app-1", route: "/" }), undefined);
});

test("at most 200 per workspace, oldest out", () => {
  const errors = new DesignAppFrameErrors();
  running(errors, ".");
  for (let index = 0; index < 201; index += 1)
    errors.report("ws", `app-${index}`, {
      route: "/",
      server: "app",
      error: error(".", `E${index}`),
    });
  errors.syncStatus({ workspaceId: "other", apps: [app(".", "running")] });
  errors.report("other", "app-x", { route: "/", server: "app", error: error(".") });
  assert.equal(errors.errorFor("ws", { id: "app-0", route: "/" }), undefined);
  assert.equal(errors.errorFor("ws", { id: "app-1", route: "/" })?.message, "E1");
  assert.equal(errors.errorFor("ws", { id: "app-200", route: "/" })?.message, "E200");
  assert.ok(errors.errorFor("other", { id: "app-x", route: "/" }));
});

test("a new run, or the app leaving running, drops that root's entries and no other root's", () => {
  const errors = new DesignAppFrameErrors();
  running(errors, ".", "web");
  errors.report("ws", "a", { route: "/", server: "app", error: error(".") });
  errors.report("ws", "b", { route: "/", server: "app", error: error("web") });
  errors.syncStatus({ workspaceId: "ws", apps: [app(".", "crashed"), app("web", "running")] });
  assert.equal(errors.errorFor("ws", { id: "a", route: "/" }), undefined);
  assert.ok(errors.errorFor("ws", { id: "b", route: "/" }));
  // A new run of `.`: its first sight running.
  const before = errors.runOf("ws", ".");
  assert.equal(before, null);
  running(errors, ".", "web");
  assert.notEqual(errors.runOf("ws", "."), null);
  errors.report("ws", "a", { route: "/", server: "app", error: error(".") });
  // An app gone from the snapshot ended its run.
  errors.syncStatus({ workspaceId: "ws", apps: [app(".", "running")] });
  assert.equal(errors.errorFor("ws", { id: "b", route: "/" }), undefined);
  assert.ok(errors.errorFor("ws", { id: "a", route: "/" }));
});

test("a broadcast about another app, or a revision bump while running, keeps the entries and the run", () => {
  const errors = new DesignAppFrameErrors();
  running(errors, ".");
  const run = errors.runOf("ws", ".");
  errors.report("ws", "a", { route: "/", server: "app", error: error(".") });
  errors.syncStatus({ workspaceId: "ws", apps: [app(".", "running", 7), app("web", "starting")] });
  errors.syncStatus({ workspaceId: "other", apps: [] });
  assert.ok(errors.errorFor("ws", { id: "a", route: "/" }));
  assert.equal(errors.runOf("ws", "."), run);
});

test("a report while the app isn't running is dropped", () => {
  const errors = new DesignAppFrameErrors();
  errors.report("ws", "a", { route: "/", server: "app", error: error(".") });
  assert.equal(errors.errorFor("ws", { id: "a", route: "/" }), undefined);
});

test("a read with the frame's route changed, or the frame gone, drops the entry", () => {
  const errors = new DesignAppFrameErrors();
  running(errors, ".");
  errors.report("ws", "a", { route: "/", server: "app", error: error(".") });
  errors.report("ws", "b", { route: "/", server: "app", error: error(".") });
  assert.equal(errors.errorFor("ws", { id: "a", route: "/about" }), undefined);
  assert.equal(
    errors.errorFor("ws", { id: "a", route: "/" }),
    undefined,
    "dropped, not just hidden",
  );
  errors.retain("ws", new Set(["a"]));
  assert.equal(errors.errorFor("ws", { id: "b", route: "/" }), undefined);
});

test("forgetting a workspace drops its entries and runs", () => {
  const errors = new DesignAppFrameErrors();
  running(errors, ".");
  errors.report("ws", "a", { route: "/", server: "app", error: error(".") });
  errors.forgetWorkspace("ws");
  assert.equal(errors.errorFor("ws", { id: "a", route: "/" }), undefined);
  assert.equal(errors.runOf("ws", "."), null);
});

test("Main n4: board and app errors clear independently by stored server kind regardless of route prefix", () => {
  const errors = new DesignAppFrameErrors();
  running(errors, ".");
  errors.syncBoardStatus({
    workspaceId: "ws",
    boards: [
      {
        workspaceId: "ws",
        appRoot: ".",
        phase: "running",
        since: 1,
        runtime: "app-vite",
        revision: 1,
      },
    ],
  });
  errors.report("ws", "app-frame", {
    route: "/__aiden/card?fake=1",
    server: "app",
    error: error("."),
  });
  errors.report("ws", "board-frame", {
    route: "/custom-board-route",
    server: "board",
    error: error("."),
  });
  // Stopping the board clears ONLY board-frame, leaving app-frame intact
  errors.syncBoardStatus({ workspaceId: "ws", boards: [] });
  assert.equal(
    errors.errorFor("ws", { id: "board-frame", route: "/custom-board-route" }),
    undefined,
  );
  assert.ok(errors.errorFor("ws", { id: "app-frame", route: "/__aiden/card?fake=1" }));
});
