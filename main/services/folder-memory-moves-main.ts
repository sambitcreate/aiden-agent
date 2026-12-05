import * as fs from "node:fs/promises";
import * as path from "node:path";
import { logger } from "../platform.js";
import { configStore } from "./config-store.js";
import { ensureUserDataDir } from "./data-store.js";
import { writeJsonAtomic } from "./durable-fs.js";
import { createFolderMemoryMoves, parseFolderMemoryMoves } from "./folder-memory-moves.js";
import { sharedWorkspaceScopeId } from "./memory-shared.js";

const FILE_NAME = "memory-folder-moves.json";

/** Pending workspace memory moves, kept in Aiden's app data until they land. */
export const folderMemoryMoves = createFolderMemoryMoves({
  read: async () => {
    const file = path.join(await ensureUserDataDir(), FILE_NAME);
    const text = await fs.readFile(file, "utf8").catch((error: NodeJS.ErrnoException) => {
      if (error.code === "ENOENT") return undefined;
      throw error;
    });
    if (text === undefined) return [];
    try {
      return parseFolderMemoryMoves(JSON.parse(text));
    } catch {
      return [];
    }
  },
  write: async (moves) => {
    const file = path.join(await ensureUserDataDir(), FILE_NAME);
    if (moves.length === 0) {
      await fs.rm(file, { force: true });
      return;
    }
    await writeJsonAtomic(file, { version: 1, moves }, { space: 2, trailingNewline: true });
  },
  moveScope: async (from, to) => {
    // Loaded late: the memory database opens only when a move needs it.
    const { memoryStore } = await import("./memory-store-main.js");
    await memoryStore.moveScope({ kind: "workspace", id: from }, { kind: "workspace", id: to });
  },
  currentScope: async (workspaceId) => {
    const workspace = (await configStore.listWorkspaces()).find(
      (candidate) => candidate.id === workspaceId,
    );
    return workspace?.folderPath && !workspace.noWorkspace
      ? sharedWorkspaceScopeId(workspace.folderPath)
      : undefined;
  },
  logError: (message, error) => logger.error("memory", message, error),
});

/** Record a workspace's folder change before its record is saved. */
export function beginFolderMemoryMove(
  workspaceId: string,
  previousFolderPath: string,
  nextFolderPath: string,
) {
  return folderMemoryMoves.begin({
    workspaceId,
    from: sharedWorkspaceScopeId(previousFolderPath),
    to: sharedWorkspaceScopeId(nextFolderPath),
  });
}
