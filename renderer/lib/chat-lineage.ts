// Plain-language lineage for a chat another chat started (Phase 5, D7), or a
// Bot started (docs/bots-start-chats.md). The lead may have been deleted, so
// every label has a name-less form.

import type { ChatStartedByV1 } from "../shared/chat-started-by";

/** The header line and sidebar description of a started chat. */
export function startedByChatLabel(leadTitle: string | undefined): string {
  const title = leadTitle?.trim();
  return title ? `Started by “${title}”` : "Started by a deleted chat";
}

/** The label under a message the lead sent into a started chat. */
export function fromLeadChatLabel(leadTitle: string | undefined): string {
  const title = leadTitle?.trim();
  return title ? `From “${title}”` : "From the chat that started this one";
}

/** What names a lead: the lead chat's title, or the Bot's name. */
export interface ChatLeadNames {
  chatTitle(chatId: string): string | undefined;
  botName(botId: string): string | undefined;
}

/** The header line and sidebar description, for either kind of lead. */
export function startedByLabel(lineage: ChatStartedByV1, names: ChatLeadNames): string {
  if (lineage.kind === "bot") {
    const name = names.botName(lineage.botId)?.trim();
    return name ? `Started by ${name}` : "Started by a deleted Bot";
  }
  return startedByChatLabel(names.chatTitle(lineage.chatId));
}

/** The label under a message the lead sent, for either kind of lead. */
export function fromLeadLabel(lineage: ChatStartedByV1, names: ChatLeadNames): string {
  if (lineage.kind === "bot") {
    const name = names.botName(lineage.botId)?.trim();
    return name ? `From ${name}` : "From the Bot that started this one";
  }
  return fromLeadChatLabel(names.chatTitle(lineage.chatId));
}
