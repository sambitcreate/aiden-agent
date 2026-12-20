import { ChatDeletionGate } from "./chat-deletion-gate.js";
import { ChatTurnAdmission, type ChatTurnLease } from "./chat-turn-admission.js";
import { ChatWorkspaceMutationGate } from "./chat-workspace-mutation-gate.js";

export interface LoadedLlmLifecyclePort {
  isChatBusy(chatId: string): boolean;
  isChatOwnedByInactiveRenderer(chatId: string): boolean;
  waitForChatIdle(chatId: string): Promise<boolean>;
  cancelChat(chatId: string): Promise<void>;
  drainPostTurnSettlement(chatId: string): Promise<void>;
  cancelWorkspaceAndSettle(workspaceId: string): Promise<void>;
  forgetDeletedChat(chatId: string): Promise<void>;
  resetChatWorkspaceSession(chatId: string): Promise<void>;
  beginChatDeletion(chatId: string): () => void;
  beginChatWorkspaceChange(chatId: string): (() => void) | null;
  beginChatCopy(chatId: string): (() => void) | null;
  beginChatExport(chatId: string): (() => void) | null;
  beginChatTurn(chatId: string, turnId: string, ownerId: string): ChatTurnLease | null;
  abandonChatTurn(chatId: string, turnId: string, ownerId: string): boolean;
}

export interface LazyLlmLifecycleClientOptions {
  peekLlmClient: () => LoadedLlmLifecyclePort | undefined;
  forgetScratch: (chatId: string) => Promise<void>;
  gates?: {
    chatDeletionGate?: ChatDeletionGate;
    chatWorkspaceMutationGate?: ChatWorkspaceMutationGate;
    chatCopyGate?: ChatWorkspaceMutationGate;
    chatTurnAdmission?: ChatTurnAdmission;
  };
}

export function createLazyLlmLifecycleClient(options: LazyLlmLifecycleClientOptions) {
  const chatDeletionGate = options.gates?.chatDeletionGate ?? new ChatDeletionGate();
  const chatWorkspaceMutationGate =
    options.gates?.chatWorkspaceMutationGate ?? new ChatWorkspaceMutationGate();
  const chatCopyGate = options.gates?.chatCopyGate ?? new ChatWorkspaceMutationGate();
  const chatTurnAdmission = options.gates?.chatTurnAdmission ?? new ChatTurnAdmission();

  return {
    isChatBusy(chatId: string): boolean {
      const loaded = options.peekLlmClient();
      if (loaded) return loaded.isChatBusy(chatId);
      return chatTurnAdmission.isAdmitted(chatId);
    },

    isChatOwnedByInactiveRenderer(chatId: string): boolean {
      return options.peekLlmClient()?.isChatOwnedByInactiveRenderer(chatId) ?? false;
    },

    async waitForChatIdle(chatId: string): Promise<boolean> {
      const loaded = options.peekLlmClient();
      if (loaded) return loaded.waitForChatIdle(chatId);
      return !chatTurnAdmission.isAdmitted(chatId);
    },

    async cancelChat(chatId: string): Promise<void> {
      const loaded = options.peekLlmClient();
      if (loaded) {
        await loaded.cancelChat(chatId);
      }
    },

    async drainPostTurnSettlement(chatId: string): Promise<void> {
      const loaded = options.peekLlmClient();
      if (loaded) {
        await loaded.drainPostTurnSettlement(chatId);
      }
    },

    async cancelWorkspaceAndSettle(workspaceId: string): Promise<void> {
      const loaded = options.peekLlmClient();
      if (loaded) {
        await loaded.cancelWorkspaceAndSettle(workspaceId);
      }
    },

    forgetDeletedChat(chatId: string): Promise<void> {
      const loaded = options.peekLlmClient();
      if (loaded) return loaded.forgetDeletedChat(chatId);
      return options.forgetScratch(chatId);
    },

    resetChatWorkspaceSession(chatId: string): Promise<void> {
      const loaded = options.peekLlmClient();
      if (loaded) return loaded.resetChatWorkspaceSession(chatId);
      return options.forgetScratch(chatId);
    },

    beginChatDeletion(chatId: string): () => void {
      const loaded = options.peekLlmClient();
      if (loaded) return loaded.beginChatDeletion(chatId);
      const finish = chatDeletionGate.begin(chatId);
      chatTurnAdmission.releaseChat(chatId);
      return finish;
    },

    beginChatWorkspaceChange(chatId: string): (() => void) | null {
      const loaded = options.peekLlmClient();
      if (loaded) return loaded.beginChatWorkspaceChange(chatId);
      if (chatDeletionGate.isDeleting(chatId)) return null;
      return chatWorkspaceMutationGate.tryBegin(chatId, this.isChatBusy(chatId));
    },

    beginChatCopy(chatId: string): (() => void) | null {
      const loaded = options.peekLlmClient();
      if (loaded) return loaded.beginChatCopy(chatId);
      if (chatDeletionGate.isDeleting(chatId)) return null;
      return chatCopyGate.tryBegin(chatId, this.isChatBusy(chatId));
    },

    beginChatExport(chatId: string): (() => void) | null {
      const loaded = options.peekLlmClient();
      if (loaded) return loaded.beginChatExport(chatId);
      if (chatDeletionGate.isDeleting(chatId)) return null;
      return chatCopyGate.tryBegin(chatId, this.isChatBusy(chatId));
    },

    beginChatTurn(chatId: string, turnId: string, ownerId: string): ChatTurnLease | null {
      const loaded = options.peekLlmClient();
      if (loaded) return loaded.beginChatTurn(chatId, turnId, ownerId);
      if (
        !turnId ||
        !ownerId ||
        chatTurnAdmission.requiresAppendReconciliation(ownerId) ||
        chatDeletionGate.isDeleting(chatId) ||
        chatCopyGate.isChanging(chatId) ||
        chatWorkspaceMutationGate.isChanging(chatId)
      ) {
        return null;
      }
      return chatTurnAdmission.tryBegin(chatId, turnId, ownerId, false);
    },

    markAppendReconciliationRequired(ownerId: string): void {
      chatTurnAdmission.markAppendReconciliationRequired(ownerId);
    },

    requiresAppendReconciliation(ownerId: string): boolean {
      return chatTurnAdmission.requiresAppendReconciliation(ownerId);
    },

    clearAppendReconciliationRequired(ownerId: string): void {
      chatTurnAdmission.clearAppendReconciliationRequired(ownerId);
    },

    abandonChatTurn(chatId: string, turnId: string, ownerId: string): boolean {
      const loaded = options.peekLlmClient();
      if (loaded) return loaded.abandonChatTurn(chatId, turnId, ownerId);
      return chatTurnAdmission.releaseMatching(chatId, turnId, ownerId);
    },
  };
}
