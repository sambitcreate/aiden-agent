import assert from "node:assert/strict";
import test from "node:test";

import { emptyDesignCanvas } from "../../../renderer/shared/design-canvas/schema.js";
import { createDesignChatCleanup, createDesignWorkspaceCleanup } from "./cleanup.js";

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
          throw new Error("an empty canvas has nothing of the chat's, so the updater refuses before this");
        },
      },
      views: { forget: async (chatId, workspaceId) => void forgotten.push([chatId, workspaceId]) },
      ...(cleared ? { stylesWatch: { clearChat: (chatId: string) => void cleared.push(chatId) } } : {}),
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
