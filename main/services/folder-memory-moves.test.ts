import assert from "node:assert/strict";
import test from "node:test";
import {
  createFolderMemoryMoves,
  parseFolderMemoryMoves,
  type FolderMemoryMove,
} from "./folder-memory-moves.js";

/**
 * One app-data file and one memory database shared by every "launch": each
 * createFolderMemoryMoves call is a fresh process reading what the last one
 * left on disk.
 */
function world(initialScopes: Record<string, string>) {
  let file: FolderMemoryMove[] = [];
  // Which scope each workspace's record points at.
  const records = new Map(Object.entries(initialScopes));
  // Facts by scope id.
  const memory = new Map<string, string[]>();
  const failingMoves = new Set<string>();
  const errors: string[] = [];
  const launch = () =>
    createFolderMemoryMoves({
      read: async () => structuredClone(file),
      write: async (moves) => {
        file = structuredClone([...moves]);
      },
      moveScope: async (from, to) => {
        if (failingMoves.has(`${from}->${to}`)) throw new Error("database is locked");
        memory.set(to, [...(memory.get(to) ?? []), ...(memory.get(from) ?? [])]);
        memory.delete(from);
      },
      currentScope: async (workspaceId) => records.get(workspaceId),
      logError: (message) => errors.push(message),
    });
  return { launch, records, memory, failingMoves, errors, pending: () => file };
}

test("a saved folder change moves the workspace's memory and leaves nothing pending", async () => {
  const w = world({ ws: "scope-old" });
  w.memory.set("scope-old", ["ships on Fridays"]);
  const moves = w.launch();

  const intent = await moves.begin({ workspaceId: "ws", from: "scope-old", to: "scope-new" });
  assert.equal(w.pending().length, 1, "the intent is on disk before the record is saved");
  w.records.set("ws", "scope-new");
  await intent.finish(true);

  assert.deepEqual(w.memory.get("scope-new"), ["ships on Fridays"]);
  assert.deepEqual(w.pending(), []);
});

test("a change whose save failed forgets its intent and leaves memory where it was", async () => {
  const w = world({ ws: "scope-old" });
  w.memory.set("scope-old", ["ships on Fridays"]);
  const intent = await w.launch().begin({ workspaceId: "ws", from: "scope-old", to: "scope-new" });

  await intent.finish(false);

  assert.deepEqual(w.memory.get("scope-old"), ["ships on Fridays"]);
  assert.deepEqual(w.pending(), []);
});

test("a move that fails stays pending and lands on the next launch", async () => {
  const w = world({ ws: "scope-old" });
  w.memory.set("scope-old", ["ships on Fridays"]);
  w.failingMoves.add("scope-old->scope-new");
  const intent = await w.launch().begin({ workspaceId: "ws", from: "scope-old", to: "scope-new" });
  w.records.set("ws", "scope-new");

  await intent.finish(true);
  assert.equal(w.memory.get("scope-new"), undefined);
  assert.equal(w.pending().length, 1);
  assert.equal(w.errors.length, 1);

  w.failingMoves.clear();
  await w.launch().settle();
  assert.deepEqual(w.memory.get("scope-new"), ["ships on Fridays"]);
  assert.deepEqual(w.pending(), []);
});

test("after a crash, the next launch moves memory only if the record was saved", async () => {
  // Crashed after the save, before the move.
  const saved = world({ ws: "scope-old" });
  saved.memory.set("scope-old", ["fact"]);
  await saved.launch().begin({ workspaceId: "ws", from: "scope-old", to: "scope-new" });
  saved.records.set("ws", "scope-new");
  await saved.launch().settle();
  assert.deepEqual(saved.memory.get("scope-new"), ["fact"]);
  assert.deepEqual(saved.pending(), []);

  // Crashed before the save: the workspace still uses its old folder.
  const unsaved = world({ ws: "scope-old" });
  unsaved.memory.set("scope-old", ["fact"]);
  await unsaved.launch().begin({ workspaceId: "ws", from: "scope-old", to: "scope-new" });
  await unsaved.launch().settle();
  assert.deepEqual(unsaved.memory.get("scope-old"), ["fact"]);
  assert.deepEqual(unsaved.pending(), []);

  // The workspace was removed since.
  const removed = world({});
  removed.memory.set("scope-old", ["fact"]);
  await removed.launch().begin({ workspaceId: "ws", from: "scope-old", to: "scope-new" });
  await removed.launch().settle();
  assert.deepEqual(removed.pending(), []);
});

test("a settle while a change is saving leaves that change's intent alone", async () => {
  const w = world({ ws: "scope-old" });
  w.memory.set("scope-old", ["fact"]);
  const moves = w.launch();
  const intent = await moves.begin({ workspaceId: "ws", from: "scope-old", to: "scope-new" });

  // Launch-time settle runs before the record is saved.
  await moves.settle();
  assert.equal(w.pending().length, 1);

  w.records.set("ws", "scope-new");
  await intent.finish(true);
  assert.deepEqual(w.memory.get("scope-new"), ["fact"]);
  assert.deepEqual(w.pending(), []);
});

test("chained folder changes land in order, and a stuck earlier move holds back the later one", async () => {
  const w = world({ ws: "scope-a" });
  w.memory.set("scope-a", ["from a"]);
  w.failingMoves.add("scope-a->scope-b");
  const moves = w.launch();
  const first = await moves.begin({ workspaceId: "ws", from: "scope-a", to: "scope-b" });
  w.records.set("ws", "scope-b");
  await first.finish(true);
  w.memory.set("scope-b", ["from b"]);
  const second = await moves.begin({ workspaceId: "ws", from: "scope-b", to: "scope-c" });
  w.records.set("ws", "scope-c");
  await second.finish(true);

  // Neither moved: b -> c waits for a -> b.
  assert.deepEqual(w.memory.get("scope-a"), ["from a"]);
  assert.equal(w.memory.get("scope-c"), undefined);
  assert.equal(w.pending().length, 2);

  w.failingMoves.clear();
  await w.launch().settle();
  assert.deepEqual(w.memory.get("scope-c")?.sort(), ["from a", "from b"]);
  assert.deepEqual(w.pending(), []);
});

test("an intent that never landed is dropped even when a later change of the workspace succeeds", async () => {
  const w = world({ ws: "scope-a" });
  w.memory.set("scope-a", ["fact"]);
  // Crashed before saving a -> b: the record still points at a.
  await w.launch().begin({ workspaceId: "ws", from: "scope-a", to: "scope-b" });

  // Next launch, before anything settled the stale intent, a -> c is saved.
  const moves = w.launch();
  const intent = await moves.begin({ workspaceId: "ws", from: "scope-a", to: "scope-c" });
  w.records.set("ws", "scope-c");
  await intent.finish(true);

  assert.deepEqual(w.memory.get("scope-c"), ["fact"]);
  assert.equal(w.memory.get("scope-b"), undefined);
  assert.deepEqual(w.pending(), []);
});

test("a folder change stops when its intent cannot be written", async () => {
  const moves = createFolderMemoryMoves({
    read: async () => [],
    write: async () => {
      throw new Error("disk full");
    },
    moveScope: async () => undefined,
    currentScope: async () => undefined,
    logError: () => undefined,
  });
  await assert.rejects(() => moves.begin({ workspaceId: "ws", from: "a", to: "b" }), /disk full/u);
});

test("a malformed pending-moves file is read as nothing pending", () => {
  assert.deepEqual(parseFolderMemoryMoves(null), []);
  assert.deepEqual(parseFolderMemoryMoves({ moves: "x" }), []);
  assert.deepEqual(
    parseFolderMemoryMoves({
      moves: [
        { workspaceId: "ws", from: "a", to: "b" },
        { workspaceId: "ws", from: "a", to: "a" },
        { workspaceId: "", from: "a", to: "b" },
        { workspaceId: "ws", from: 1, to: "b" },
      ],
    }),
    [{ workspaceId: "ws", from: "a", to: "b" }],
  );
});
