import { hostResourceKey } from "../../shared/peer-host";

/** The composer draft for a host's new chat, kept apart from every other host's. */
export function remoteNewChatDraftKey(hostId: string): string {
  return hostResourceKey({ hostId, resourceId: "draft:new-chat" });
}
