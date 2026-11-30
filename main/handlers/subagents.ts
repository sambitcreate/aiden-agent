import { isSafeSubagentIdentifier } from "../../renderer/shared/subagent-runs.js";
import { ipcMain, logger } from "../platform.js";
import { chatStore } from "../services/chat-store.js";
import { configStore } from "../services/config-store.js";
import { persistedChatWorkspaceId } from "../services/chat-workspace-authority.js";
import { llmClient } from "../services/llm-client.js";
import { rendererDocumentOwner } from "../services/renderer-document-owner.js";
import {
  parseSubagentHistoryRequestIds,
  readSubagentHistoryDetailForOwner,
} from "../services/subagents/subagent-history-read-core.js";
import {
  assertSubagentHistoryEnabled,
  subagentV2Enabled,
} from "../services/subagents/feature-flag.js";
import {
  subagentRunStore,
  subagentTranscriptStore,
} from "../services/subagents/subagent-run-store.js";
import { manageSubagentForDocumentV2 } from "../services/subagents/subagent-control-ipc-core.js";
import { subagentControlMainV2 } from "../services/subagents/subagent-control-main.js";
import { backgroundSubagentMain } from "../services/subagents/background-subagent-main.js";

export function registerSubagentHandlers(): void {
  ipcMain.handle("subagents:get", async (event, chatIdValue: unknown, runIdValue: unknown) => {
    // This must precede owner/identifier resolution and every store read so a
    // disabled build cannot disclose whether any archived run exists.
    assertSubagentHistoryEnabled();
    const owner = rendererDocumentOwner(
      event,
      () => new Error("Subagent history requires the active application document."),
    );
    const { chatId, runId } = parseSubagentHistoryRequestIds(chatIdValue, runIdValue);
    try {
      return await readSubagentHistoryDetailForOwner(owner, chatId, runId, {
        getChat: (id) => chatStore.getWithImageReferences(id),
        getSnapshotWithEffects: (id, owningChatId) =>
          subagentRunStore.getWithEffectActivity(id, owningChatId),
        getTranscript: (id, owningChatId) => subagentTranscriptStore.read(owningChatId, id),
        // A helper still running, or one that finished while its turn runs on,
        // so a reloaded or second window can catch up before the turn ends.
        getTrackedRun: async (id) => {
          const tracked = subagentControlMainV2.trackedRun(id);
          if (tracked) {
            if (
              tracked.execution === "foreground" &&
              tracked.terminal &&
              !llmClient.isGenerationLive(tracked.generationId)
            ) {
              return null;
            }
            return {
              chatId: tracked.chatId,
              workspaceId: tracked.workspaceId,
              generationId: tracked.generationId,
            };
          }
          const background = await backgroundSubagentMain.getRun(id);
          if (!background) return null;
          return {
            chatId: background.snapshot.chatId,
            workspaceId: background.snapshot.workspaceId,
            generationId: background.snapshot.generationId,
          };
        },
      });
    } catch (error) {
      if (owner.isDestroyed()) throw new Error("The renderer document is no longer active.");
      logger.error("subagents", "Could not read private subagent history.", error);
      throw new Error("Aiden could not load subagent history.");
    }
  });

  ipcMain.handle("subagents:manage", async (event, chatIdValue: unknown, requestValue: unknown) => {
    if (!subagentV2Enabled()) throw new Error("Subagent controls are unavailable.");
    const owner = rendererDocumentOwner(
      event,
      () => new Error("Subagent controls require the active application document."),
    );
    try {
      return await manageSubagentForDocumentV2(owner, chatIdValue, requestValue, {
        getChat: (id) => chatStore.getWithImageReferences(id),
        execute: (scope, request) => subagentControlMainV2.executeForDocument(scope, request),
      });
    } catch (error) {
      if (owner.isDestroyed()) throw new Error("The renderer document is no longer active.");
      logger.error("subagents", "Could not manage private subagent control.", error);
      throw new Error("Aiden could not manage this subagent.");
    }
  });

  ipcMain.handle("subagents:list", async (event, chatIdValue: unknown) => {
    if (!subagentV2Enabled() || !backgroundSubagentMain.isAvailable()) return [];
    const owner = rendererDocumentOwner(
      event,
      () => new Error("Subagent list requires the active application document."),
    );
    if (!isSafeSubagentIdentifier(chatIdValue)) {
      throw new Error("Invalid subagent chat.");
    }
    try {
      const chat = await chatStore.getWithImageReferences(chatIdValue);
      if (owner.isDestroyed()) throw new Error("The renderer document is no longer active.");
      if (!chat || chat.id !== chatIdValue) return [];
      const workspaceId = persistedChatWorkspaceId(chat.workspaceId);
      const snapshots = await backgroundSubagentMain.listSnapshotsForChat({
        chatId: chat.id,
        workspaceId,
      });
      if (owner.isDestroyed()) throw new Error("The renderer document is no longer active.");
      return snapshots;
    } catch (error) {
      if (owner.isDestroyed()) throw new Error("The renderer document is no longer active.");
      logger.error("subagents", "Could not list background subagents.", error);
      throw new Error("Aiden could not load background subagents.");
    }
  });

  ipcMain.handle("subagents:worktreeDiff", async (event, chatIdValue: unknown, runIdValue: unknown) => {
    if (!subagentV2Enabled()) throw new Error("Subagent worktree diff is unavailable.");
    const owner = rendererDocumentOwner(
      event,
      () => new Error("Subagent worktree diff requires the active application document."),
    );
    const { chatId, runId } = parseSubagentHistoryRequestIds(chatIdValue, runIdValue);
    try {
      const chat = await chatStore.getWithImageReferences(chatId);
      if (owner.isDestroyed()) throw new Error("The renderer document is no longer active.");
      if (!chat || chat.id !== chatId) throw new Error("Subagent chat is unavailable.");
      const workspaceId = persistedChatWorkspaceId(chat.workspaceId);
      const workspace = await configStore.getWorkspace(workspaceId);
      if (owner.isDestroyed()) throw new Error("The renderer document is no longer active.");
      if (!workspace || workspace.permission === "none") {
        throw new Error("Subagent worktree diff is unavailable.");
      }
      const result = await backgroundSubagentMain.readWorktreeDiff({ chatId, workspaceId }, runId);
      if (owner.isDestroyed()) throw new Error("The renderer document is no longer active.");
      return result;
    } catch (error) {
      if (owner.isDestroyed()) throw new Error("The renderer document is no longer active.");
      logger.error("subagents", "Could not read subagent worktree diff.", error);
      throw new Error("Aiden could not load this worktree diff.");
    }
  });
}
