import { persistedChatWorkspaceId } from "../../renderer/shared/chat-workspace.js";
import type {
  ChatSearchResponse,
  ChatWindowRequest,
} from "../../renderer/shared/ipc-chat-schedule-contracts.js";
import type { chatStore } from "./chat-store.js";
import type { displayImageArtifactStore } from "./display-image-artifact-store.js";
import type { generativeUiArtifactStore } from "./generative-ui-artifact-store.js";
import type { llmClient } from "./llm-client.js";
import {
  chatForRenderer,
  chatWindowForRenderer,
  searchChatMessages,
} from "./visible-chat-projection.js";

export interface ChatReadDependencies {
  chatStore: Pick<typeof chatStore, "get"> &
    Partial<Pick<typeof chatStore, "getWithImageReferences" | "readWithImageReferencesReadOnly">>;
  llmClient: Pick<
    typeof llmClient,
    "isChatOwnedByInactiveRenderer" | "isChatBusy" | "waitForChatIdle" | "drainPostTurnSettlement"
  >;
  displayImageArtifactStore: Pick<typeof displayImageArtifactStore, "availability" | "hasPending">;
  generativeUiArtifactStore: Pick<typeof generativeUiArtifactStore, "availability" | "hasPending">;
}

/**
 * Loads one chat (without inlined stored-image bytes), settles or marks any
 * inactive-renderer reconciliation state, and checks staged artifact recovery.
 */
export async function readChatForRenderer(deps: ChatReadDependencies, chatId: string) {
  let reconciliationRequired = false;
  if (deps.llmClient.isChatOwnedByInactiveRenderer(chatId)) {
    reconciliationRequired = !(await deps.llmClient.waitForChatIdle(chatId));
  }
  const imageArtifactAvailability = deps.displayImageArtifactStore.availability();
  const htmlArtifactAvailability = deps.generativeUiArtifactStore.availability();
  const imageArtifactRecoveryUnavailable =
    !imageArtifactAvailability.available || !htmlArtifactAvailability.available;
  const getChatWithReferences = (id: string) =>
    deps.chatStore.getWithImageReferences
      ? deps.chatStore.getWithImageReferences(id)
      : deps.chatStore.get(id);
  const [chat, stagedImageArtifact, stagedHtmlArtifact] = await Promise.all([
    // The window loads stored images itself, so their bytes are not read here.
    getChatWithReferences(chatId),
    !imageArtifactAvailability.available
      ? Promise.resolve(false)
      : deps.displayImageArtifactStore.hasPending(chatId),
    !htmlArtifactAvailability.available
      ? Promise.resolve(false)
      : deps.generativeUiArtifactStore.hasPending(chatId),
  ]);
  reconciliationRequired ||= deps.llmClient.isChatOwnedByInactiveRenderer(chatId);
  let imageArtifactRecoveryPending = false;
  if ((stagedImageArtifact || stagedHtmlArtifact) && !deps.llmClient.isChatBusy(chatId)) {
    // Staged image/HTML cleanup runs asynchronously in the per-chat post-turn
    // queue after terminal IPC delivery; drain it before declaring recovery
    // pending so a resync read right after a completed turn does not surface a
    // spurious recovery banner.
    await deps.llmClient.drainPostTurnSettlement(chatId);
    imageArtifactRecoveryPending =
      ((stagedImageArtifact ? await deps.displayImageArtifactStore.hasPending(chatId) : false) ||
        (stagedHtmlArtifact ? await deps.generativeUiArtifactStore.hasPending(chatId) : false)) &&
      !deps.llmClient.isChatBusy(chatId);
  }
  return {
    chat: chatForRenderer(chat),
    imageArtifactRecoveryPending,
    imageArtifactRecoveryUnavailable,
    reconciliation: reconciliationRequired
      ? {
          chatId,
          workspaceId: persistedChatWorkspaceId(chat?.workspaceId),
        }
      : null,
  };
}

/**
 * Loads a bounded window of messages for one chat (without cloning cached chats
 * or projecting messages outside the requested slice), plus existing recovery
 * and reconciliation metadata.
 */
export async function readChatWindowForRenderer(
  deps: ChatReadDependencies,
  chatId: string,
  request?: ChatWindowRequest,
) {
  let reconciliationRequired = false;
  if (deps.llmClient.isChatOwnedByInactiveRenderer(chatId)) {
    reconciliationRequired = !(await deps.llmClient.waitForChatIdle(chatId));
  }
  const imageArtifactAvailability = deps.displayImageArtifactStore.availability();
  const htmlArtifactAvailability = deps.generativeUiArtifactStore.availability();
  const imageArtifactRecoveryUnavailable =
    !imageArtifactAvailability.available || !htmlArtifactAvailability.available;
  const readWindow = (id: string) =>
    deps.chatStore.readWithImageReferencesReadOnly
      ? deps.chatStore.readWithImageReferencesReadOnly(id, (chat) =>
          chatWindowForRenderer(chat, request),
        )
      : (deps.chatStore.getWithImageReferences
          ? deps.chatStore.getWithImageReferences(id)
          : deps.chatStore.get(id)
        ).then((chat) => chatWindowForRenderer(chat, request));
  const [windowed, stagedImageArtifact, stagedHtmlArtifact] = await Promise.all([
    readWindow(chatId),
    !imageArtifactAvailability.available
      ? Promise.resolve(false)
      : deps.displayImageArtifactStore.hasPending(chatId),
    !htmlArtifactAvailability.available
      ? Promise.resolve(false)
      : deps.generativeUiArtifactStore.hasPending(chatId),
  ]);
  reconciliationRequired ||= deps.llmClient.isChatOwnedByInactiveRenderer(chatId);
  let imageArtifactRecoveryPending = false;
  if ((stagedImageArtifact || stagedHtmlArtifact) && !deps.llmClient.isChatBusy(chatId)) {
    // Staged image/HTML cleanup runs asynchronously in the per-chat post-turn
    // queue after terminal IPC delivery; drain it before declaring recovery
    // pending so a resync read right after a completed turn does not surface a
    // spurious recovery banner.
    await deps.llmClient.drainPostTurnSettlement(chatId);
    imageArtifactRecoveryPending =
      ((stagedImageArtifact ? await deps.displayImageArtifactStore.hasPending(chatId) : false) ||
        (stagedHtmlArtifact ? await deps.generativeUiArtifactStore.hasPending(chatId) : false)) &&
      !deps.llmClient.isChatBusy(chatId);
  }
  return {
    chat: windowed.chat,
    hasOlder: windowed.hasOlder,
    hasNewer: windowed.hasNewer,
    totalMessageCount: windowed.totalMessageCount,
    windowStartIndex: windowed.windowStartIndex,
    revision: windowed.revision,
    cursorFound: windowed.cursorFound,
    imageArtifactRecoveryPending,
    imageArtifactRecoveryUnavailable,
    reconciliation: reconciliationRequired
      ? {
          chatId,
          workspaceId: persistedChatWorkspaceId(windowed.chat?.workspaceId),
        }
      : null,
  };
}

/**
 * Searches the full persisted transcript of one local chat in main without
 * cloning cached chats or mounting unloaded messages in the renderer.
 */
export async function searchChatForRenderer(
  deps: Pick<ChatReadDependencies, "chatStore">,
  chatId: string,
  query: string,
  limit?: number,
): Promise<ChatSearchResponse> {
  if (!query.trim()) {
    return { totalMatches: 0, truncated: false, matches: [] };
  }
  if (deps.chatStore.readWithImageReferencesReadOnly) {
    return deps.chatStore.readWithImageReferencesReadOnly(chatId, (chat) =>
      searchChatMessages(chat, query, limit),
    );
  }
  const chat = deps.chatStore.getWithImageReferences
    ? await deps.chatStore.getWithImageReferences(chatId)
    : await deps.chatStore.get(chatId);
  return searchChatMessages(chat, query, limit);
}
