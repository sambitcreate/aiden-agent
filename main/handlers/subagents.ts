import { isSafeSubagentIdentifier } from "../../renderer/shared/subagent-runs.js";
import { hasExactKeys, isRecord } from "../shared/guards.js";
import { createTrustedIpc, logger } from "../platform.js";
import { singleArg, tupleArgs } from "../trusted-ipc-core.js";
import { bindTrustedIpcGroup } from "./define-ipc-group.js";
import { SUBAGENT_IPC_GROUP } from "./feature-lazy-groups.js";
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
import {
  backgroundSubagentMain,
  subagentEscalationRegistryMain,
} from "../services/subagents/background-subagent-main.js";

export function registerSubagentHandlers(): void {
  bindTrustedIpcGroup(SUBAGENT_IPC_GROUP, createTrustedIpc(), {
    "subagents:get": {
      decode: tupleArgs(
        (chatIdValue) => chatIdValue,
        (runIdValue) => runIdValue,
      ),
      handle: async (event, chatIdValue, runIdValue) => {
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
      },
    },

    "subagents:manage": {
      decode: tupleArgs(
        (chatIdValue) => chatIdValue,
        (requestValue) => requestValue,
      ),
      handle: async (event, chatIdValue, requestValue) => {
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
      },
    },

    "subagents:list": {
      decode: singleArg((chatIdValue) => chatIdValue),
      handle: async (event, chatIdValue) => {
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
      },
    },

    "subagents:worktreeDiff": {
      decode: tupleArgs(
        (chatIdValue) => chatIdValue,
        (runIdValue) => runIdValue,
      ),
      handle: async (event, chatIdValue, runIdValue) => {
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
          const result = await backgroundSubagentMain.readWorktreeDiff(
            { chatId, workspaceId },
            runId,
          );
          if (owner.isDestroyed()) throw new Error("The renderer document is no longer active.");
          return result;
        } catch (error) {
          if (owner.isDestroyed()) throw new Error("The renderer document is no longer active.");
          logger.error("subagents", "Could not read subagent worktree diff.", error);
          throw new Error("Aiden could not load this worktree diff.");
        }
      },
    },

    "subagents:escalations": {
      decode: singleArg((chatIdValue) => chatIdValue),
      handle: async (event, chatIdValue) => {
        if (!subagentV2Enabled()) return [];
        const owner = rendererDocumentOwner(
          event,
          () => new Error("Subagent escalations require the active application document."),
        );
        if (!isSafeSubagentIdentifier(chatIdValue)) {
          throw new Error("Invalid subagent chat.");
        }
        try {
          const chat = await chatStore.getWithImageReferences(chatIdValue);
          if (owner.isDestroyed()) throw new Error("The renderer document is no longer active.");
          if (!chat || chat.id !== chatIdValue || chat.botId || chat.ephemeral || chat.owner) {
            return [];
          }
          const workspaceId = persistedChatWorkspaceId(chat.workspaceId);
          const workspace = await configStore.getWorkspace(workspaceId);
          if (owner.isDestroyed()) throw new Error("The renderer document is no longer active.");
          if (!workspace || workspace.permission === "none") return [];
          return subagentEscalationRegistryMain.listPendingForChat({
            chatId: chat.id,
            workspaceId,
          });
        } catch (error) {
          if (owner.isDestroyed()) throw new Error("The renderer document is no longer active.");
          logger.error("subagents", "Could not list subagent escalations.", error);
          throw new Error("Aiden could not load subagent questions.");
        }
      },
    },

    "subagents:answerEscalation": {
      decode: singleArg((requestValue) => requestValue),
      handle: async (event, requestValue) => {
        if (!subagentV2Enabled()) throw new Error("Subagent escalations are unavailable.");
        const owner = rendererDocumentOwner(
          event,
          () => new Error("Answering subagent questions requires the active application document."),
        );
        if (
          !isRecord(requestValue) ||
          !hasExactKeys(requestValue, ["chatId", "runId", "escalationId", "reply"]) ||
          !isSafeSubagentIdentifier(requestValue.chatId) ||
          !isSafeSubagentIdentifier(requestValue.runId) ||
          !isSafeSubagentIdentifier(requestValue.escalationId) ||
          typeof requestValue.reply !== "string"
        ) {
          throw new Error("Invalid subagent question reply.");
        }
        const { chatId, runId, escalationId, reply } = requestValue as {
          chatId: string;
          runId: string;
          escalationId: string;
          reply: string;
        };
        let chat: Awaited<ReturnType<typeof chatStore.getWithImageReferences>>;
        try {
          chat = await chatStore.getWithImageReferences(chatId);
        } catch (error) {
          if (owner.isDestroyed()) throw new Error("The renderer document is no longer active.");
          logger.error(
            "subagents",
            "Could not read chat while answering subagent escalation.",
            error,
          );
          throw new Error("Aiden could not deliver your reply to this helper.");
        }
        if (owner.isDestroyed()) throw new Error("The renderer document is no longer active.");
        if (!chat || chat.id !== chatId || chat.botId || chat.ephemeral || chat.owner) {
          throw new Error("Subagent chat is unavailable.");
        }
        const workspaceId = persistedChatWorkspaceId(chat.workspaceId);
        let workspace: Awaited<ReturnType<typeof configStore.getWorkspace>>;
        try {
          workspace = await configStore.getWorkspace(workspaceId);
        } catch (error) {
          if (owner.isDestroyed()) throw new Error("The renderer document is no longer active.");
          logger.error(
            "subagents",
            "Could not read workspace while answering subagent escalation.",
            error,
          );
          throw new Error("Aiden could not deliver your reply to this helper.");
        }
        if (owner.isDestroyed()) throw new Error("The renderer document is no longer active.");
        if (!workspace || workspace.permission === "none") {
          throw new Error("Workspace access is unavailable.");
        }
        const outcome = subagentEscalationRegistryMain.answerByHuman({
          chatId,
          workspaceId,
          runId,
          escalationId,
          reply,
        });
        if (!outcome.resolved) {
          if (outcome.reason === "invalid_reply") {
            throw new Error("Reply must be 1..8,000 non-empty characters.");
          }
          return { answered: false };
        }
        return { answered: true };
      },
    },
  });
}
