// Production wiring of the per-Bot workspace list (docs/bots-start-chats.md).

import { app, logger } from "../../platform.js";
import { DataStore } from "../data-store.js";
import { configStore } from "../config-store.js";
import { childChatsEnabled } from "../../../renderer/shared/child-chats.js";
import type {
  BotChatPlacesView,
  BotChatPlaceView,
} from "../../../renderer/shared/bot-workspace-chats.js";
import { hostPlatformCapabilities } from "../host-platform-capabilities.js";
import type { Workspace } from "../types.js";
import {
  BotChatPlaceStore,
  botChatPlaceApproval,
  emptyBotChatPlacesDocument,
  parseBotChatPlacesDocument,
  type BotChatPlacesDocument,
} from "./places.js";

const storage = new DataStore<BotChatPlacesDocument>(
  "bot-chat-places.json",
  emptyBotChatPlacesDocument(),
  () => app.getPath("userData"),
  {
    maxBytes: 1024 * 1024,
    fileMode: 0o600,
    normalize: (value) => parseBotChatPlacesDocument(value),
  },
);

export const botChatPlaces = new BotChatPlaceStore(
  { load: () => storage.load(), save: (document) => storage.save(document) },
  (message, error) => logger.warn("bots", message, error),
);

/** Whether Bots may start chats at all: "Chats can start other chats" and the host. */
export async function botWorkspaceChatsEnabled(): Promise<boolean> {
  return (
    hostPlatformCapabilities().childChats && childChatsEnabled(await configStore.getSettings())
  );
}

/** A workspace a chat can be started in: a project folder, never a scratch or No workspace chat's. */
export function isProjectWorkspace(workspace: Workspace): boolean {
  return (
    workspace.scratch !== true &&
    workspace.noWorkspace !== true &&
    typeof workspace.folderPath === "string" &&
    workspace.folderPath.length > 0
  );
}

/** The approval this Bot's list gives a workspace now, its repository's for a managed worktree. */
export async function botChatPlaceApprovalFor(botId: string, workspace: Workspace) {
  const [places, workspaces] = await Promise.all([
    botChatPlaces.list(botId),
    configStore.listWorkspaces(),
  ]);
  return botChatPlaceApproval(places, workspace, workspaces);
}

function viewOf(workspace: Workspace, approval?: BotChatPlaceView["approval"]): BotChatPlaceView {
  return {
    workspaceId: workspace.id,
    name: workspace.name,
    folderPath: workspace.folderPath ?? "",
    ...(approval ? { approval } : {}),
  };
}

/** What the Bot's Profile shows: its list and the project workspaces it could add (worktrees come with their repository). */
export async function botChatPlacesView(botId: string): Promise<BotChatPlacesView> {
  const [places, workspaces, enabled] = await Promise.all([
    botChatPlaces.list(botId),
    configStore.listWorkspaces(),
    botWorkspaceChatsEnabled(),
  ]);
  const projects = workspaces.filter(
    (workspace) => isProjectWorkspace(workspace) && workspace.managedWorktree === undefined,
  );
  const byId = new Map(projects.map((workspace) => [workspace.id, workspace]));
  const listed = places.flatMap((place) => {
    const workspace = byId.get(place.workspaceId);
    return workspace ? [viewOf(workspace, place.approval)] : [];
  });
  const onList = new Set(places.map((place) => place.workspaceId));
  return {
    places: listed,
    available: projects
      .filter((workspace) => !onList.has(workspace.id))
      .map((workspace) => viewOf(workspace)),
    enabled,
  };
}
