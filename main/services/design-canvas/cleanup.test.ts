import assert from "node:assert/strict";
import * as fs from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import test from "node:test";

import { emptyDesignCanvas } from "../../../renderer/shared/design-canvas/schema.js";
import { createDesignChatCleanup, createDesignWorkspaceCleanup } from "./cleanup.js";
import { DesignCanvasStore } from "./store.js";

type Update = Parameters<Parameters<typeof createDesignChatCleanup>[0]["store"]["update"]>;

function deps(cleared?: string[]) {
  const forgotten: Array<[string, string]> = [];
  return {
    forgotten,
    cleanup: createDesignChatCleanup({
      // No canvas holds anything of the chat's: the updater is refused and nothing is written.
      store: {
        update: async (_workspaceId: Update[0], updater: Update[1]) => {
          await updater(emptyDesignCanvas());
          throw new Error(
            "an empty canvas has nothing of the chat's, so the updater refuses before this",
          );
        },
      },
      views: { forget: async (chatId, workspaceId) => void forgotten.push([chatId, workspaceId]) },
      ...(cleared
        ? { stylesWatch: { clearChat: (chatId: string) => void cleared.push(chatId) } }
        : {}),
    }),
  };
}

test("forgetChat for a move clears the chat's style watches", async () => {
  const cleared: string[] = [];
  const { cleanup, forgotten } = deps(cleared);
  await cleanup.forgetChat("chat-1", "workspace-1", "move");
  assert.deepEqual(cleared, ["chat-1"]);
  assert.deepEqual(forgotten, [["chat-1", "workspace-1"]]);
});

test("forgetChat without a stylesWatch dependency still forgets the view", async () => {
  const { cleanup, forgotten } = deps();
  await cleanup.forgetChat("chat-1", "workspace-1", "all");
  assert.deepEqual(forgotten, [["chat-1", "workspace-1"]]);
});

test("forgetWorkspaceApps stops workspace apps without deleting the canvas or views", async () => {
  const events: string[] = [];
  const cleanup = createDesignWorkspaceCleanup({
    store: { delete: async (workspaceId) => void events.push(`delete:${workspaceId}`) },
    views: { removeWorkspace: async (workspaceId) => void events.push(`views:${workspaceId}`) },
    apps: { forgetWorkspace: async (workspaceId) => void events.push(`apps:${workspaceId}`) },
  });
  await cleanup.forgetWorkspaceApps("workspace-1");
  assert.deepEqual(events, ["apps:workspace-1"]);
});

test("forgetChat against a pre-v3 store leaves legacy files untouched without migrating", async (t) => {
  const parent = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-design-cleanup-pre-v3-"));
  t.after(() => fs.rm(parent, { recursive: true, force: true }));
  const root = path.join(parent, "design-canvases");
  await fs.mkdir(root, { recursive: true });
  await fs.writeFile(path.join(root, "chat-1.json"), JSON.stringify({ version: 2, frames: [] }));
  const store = new DesignCanvasStore({ root: () => root });
  const forgotten: Array<[string, string]> = [];
  const broadcast: unknown[] = [];
  const cleanup = createDesignChatCleanup({
    store,
    views: { forget: async (chatId, workspaceId) => void forgotten.push([chatId, workspaceId]) },
    broadcast: (update) => void broadcast.push(update),
  });
  await cleanup.forgetChat("chat-1", "workspace-1", "all");
  assert.deepEqual(await fs.readdir(root), ["chat-1.json"]);
  await assert.rejects(fs.stat(`${root}-v2-backup`), { code: "ENOENT" });
  assert.deepEqual(broadcast, []);
  assert.deepEqual(forgotten, [["chat-1", "workspace-1"]]);
});
