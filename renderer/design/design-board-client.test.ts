// Tests for design-board-client.ts: revision merge, cache-first read, broadcast
// updates, and boardStatusFor lookup (design mode v2 Phase 6a).

import assert from "node:assert/strict";
import test from "node:test";
import type { DesignBoardSnapshot, DesignBoardStatus } from "../shared/design-app";
import {
  boardStatusFor,
  mergeBoardSnapshotRead,
  resetDesignBoardClientForTests,
} from "./design-board-client";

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

test("mergeBoardSnapshotRead replaces whole when no broadcast arrived during read", () => {
  resetDesignBoardClientForTests();
  const known: DesignBoardSnapshot = { workspaceId: "ws-1", boards: [board({ revision: 2 })] };
  const read: DesignBoardSnapshot = { workspaceId: "ws-1", boards: [] };
  assert.deepEqual(mergeBoardSnapshotRead(read, known, false), read);
});

test("mergeBoardSnapshotRead keeps newer revision per appRoot when a broadcast overtook the read", () => {
  const known: DesignBoardSnapshot = {
    workspaceId: "ws-1",
    boards: [
      board({ appRoot: ".", phase: "running", revision: 5 }),
      board({ appRoot: "apps/web", phase: "starting", revision: 2 }),
    ],
  };
  const read: DesignBoardSnapshot = {
    workspaceId: "ws-1",
    boards: [
      board({ appRoot: ".", phase: "starting", revision: 3 }),
      board({ appRoot: "apps/web", phase: "running", revision: 4 }),
    ],
  };
  const merged = mergeBoardSnapshotRead(read, known, true);
  assert.equal(
    boardStatusFor(merged, ".")?.phase,
    "running",
    "broadcast revision 5 beats read revision 3",
  );
  assert.equal(
    boardStatusFor(merged, "apps/web")?.phase,
    "running",
    "read revision 4 beats broadcast revision 2",
  );
});

test("boardStatusFor defaults appRoot to '.' and returns undefined for missing snapshots", () => {
  const snap: DesignBoardSnapshot = { workspaceId: "ws-1", boards: [board({ appRoot: "." })] };
  assert.equal(boardStatusFor(snap, undefined)?.origin, "http://127.0.0.1:5174");
  assert.equal(boardStatusFor(snap, "other"), undefined);
  assert.equal(boardStatusFor(null, "."), undefined);
  assert.equal(boardStatusFor(undefined, "."), undefined);
});
