import type { WorkspaceArtifactsChangedEvent } from "../shared/workspace-artifacts";

/** A chat that just created an artifact shows it beside that chat; other windows only update their list. */
export function revealsWorkspaceArtifact(
  event: WorkspaceArtifactsChangedEvent,
  activeChat: { chatId: string | null; workspaceId: string | null },
): boolean {
  return (
    event.reason === "created" &&
    Boolean(event.chatId) &&
    event.chatId === activeChat.chatId &&
    event.workspaceId === activeChat.workspaceId
  );
}
