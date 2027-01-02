import { isCompactionEngine } from "../../renderer/shared/compaction.js";
// Chat history CRUD IPC handlers.

import { peekLoadedSubsystem } from "../loaded-subsystems.js";
import { BrowserWindow, createTrustedIpc, dialog, ipcMain } from "../platform.js";
import { quadArgs, singleArg, tripleArgs, tupleArgs } from "../trusted-ipc-core.js";
import { CHAT_HISTORY_IPC_GROUP } from "./core-lazy-groups.js";
import { bindTrustedIpcGroup } from "./define-ipc-group.js";
import { chatStore } from "../services/chat-store.js";
import { chatApplicationService } from "../services/chat-application-service-main.js";
import { designCanvasLoader } from "../services/design-canvas/lazy-main.js";
import { configStore } from "../services/config-store.js";
import { lazyLlmLifecycleClient as llmClient } from "../services/llm-turn-gates-main.js";
import { releaseChatCacheWarmer } from "../services/pi-cache-warming.js";
import { rendererDocumentOwner } from "../services/renderer-document-owner.js";
import { persistedChatWorkspaceId } from "../../renderer/shared/chat-workspace.js";
import {
  NO_WORKSPACE_MOVE_TARGET,
  parseAttachToWorkspaceRequest,
} from "../../renderer/shared/chat-attach-workspace.js";
import { isSafeSubagentIdentifier } from "../../renderer/shared/subagent-runs.js";
import {
  artifactRecoveryMessage,
  exportStoredHtmlArtifact,
  rememberStoredHtmlArtifactHeight,
  unresolvedGuiArtifactMessage,
  wrapStoredHtmlArtifact,
} from "../services/gui-artifact-recovery.js";
import { discoverSkillCandidatesWithCachedGlobals } from "../services/skills-discovery.js";
import { workspaceMutationGate } from "../services/workspace-mutation-gate.js";
import {
  admitRendererOwnedWorkspaceOperation,
  workspaceOperationRegistry,
} from "../services/workspace-operation-registry.js";
import { asString } from "../shared/guards.js";
import { createRendererChatMutationHandlers } from "./chat-renderer-mutations.js";
import { parseUiVisualStateUpdate } from "./chat-ui-visual-state.js";
import { parseChatFirstMessage } from "./chat-first-message-params.js";
import {
  createFirstMessageCommitter,
  createWorktreeFirstMessageCommitter,
} from "../services/chat-first-message-commit.js";
import { firstMessageWorktrees } from "../services/first-message-worktree-main.js";
import type { Chat } from "../services/types.js";
import { appendReconciliationFailureMessage } from "../../renderer/shared/chat-message-contract.js";
import { ASSISTANT_WORKSPACE_ID } from "../../renderer/shared/assistant.js";
import { parseChatCreate } from "./chat-create-params.js";
import { isChatCreateReconciliationRequiredError } from "../services/chat-store-core.js";
import { designLiveEnabled, designModeEnabled } from "../services/studio/feature-flags.js";
import {
  parseChatContextPressureRequest,
  parseChatCopyRequest,
  parseChatOnlyRequest,
} from "./chat-session-params.js";
import { safeExportFileName, writeAidenChatExportForRenderer } from "../services/chat-export.js";
import { chatForRenderer } from "../services/visible-chat-projection.js";
import { chatActivityRegistry } from "../services/chat-activity.js";
import { markChatRead } from "../services/chat-read-markers-main.js";
import { chatTriage } from "../services/chat-triage-main.js";
import { setChatTriageFromRenderer } from "./chat-triage-params.js";
import { botApplicationService } from "../services/bot-application-service-main.js";
import { hostPlatformCapabilities } from "../services/host-platform-capabilities.js";
import { piCompactionSessionStore } from "../services/pi-compaction-session-store.js";
import { piRuntimeEffectStore } from "../services/pi-runtime-effect-store.js";
import { chatReplyInterrupted, latestInterruptedRun } from "../services/interrupted-reply.js";
import { interruptedWaits } from "../services/interrupted-waits-main.js";
import { loadDurableTodoSnapshot } from "../services/rpiv-todo/snapshot.js";
import { todoSnapshotDiagnostic } from "../services/rpiv-todo/diagnostics.js";
import { writeDiagnosticEvent } from "../services/diagnostic-journal.js";

const assertQuickChatConversationAccess = (event: Electron.IpcMainInvokeEvent, chatId: string) => {
  peekLoadedSubsystem("quickChatWindow")?.assertQuickChatConversationAccess(event, chatId);
};
const isCurrentQuickChatEvent = (event: Electron.IpcMainInvokeEvent): boolean =>
  peekLoadedSubsystem("quickChatWindow")?.isCurrentQuickChatEvent(event) ?? false;
const authorizeQuickChatConversation = (chatId: string) => {
  peekLoadedSubsystem("quickChatWindow")?.authorizeQuickChatConversation(chatId);
};
const revokeQuickChatConversation = (chatId: string) => {
  peekLoadedSubsystem("quickChatWindow")?.revokeQuickChatConversation(chatId);
};

export function registerChatHistoryHandlers(): void {
  const lazySkillRegistry = {
    resolveFresh: async (
      ...args: Parameters<
        (typeof import("../services/skill-registry-main.js"))["skillRegistry"]["resolveFresh"]
      >
    ) => (await import("../services/skill-registry-main.js")).skillRegistry.resolveFresh(...args),
  };
  const rendererChats = createRendererChatMutationHandlers({
    chatStore,
    chatApplicationService,
    chatTitleService: {
      renameWithFoundationModels: async (chatId, options) =>
        (await import("../services/chat-title.js")).chatTitleService.renameWithFoundationModels(
          chatId,
          options,
        ),
    },
    botApplicationService: {
      deleteChat: (input) => botApplicationService.deleteChat(input),
    },
    hostPlatformCapabilities,
    closeDeviceSessionsForChat: (chatId) => {
      peekLoadedSubsystem("devices")?.closeDeviceSessionsForChat(chatId);
    },
    chatTriage,
    rendererDocumentOwner,
    llmClient,
    unresolvedGuiArtifactMessage,
    artifactRecoveryMessage,
    workspaceMutationGate,
    skillRegistry: lazySkillRegistry,
    designModeEnabled: () => designModeEnabled(),
    broadcastDesignModeChanged: (change) => ipcMain.broadcast("chats:design-mode-changed", change),
    designApp: {
      enabled: () => designLiveEnabled(),
      entered: (input) => {
        void designCanvasLoader
          .run(async ({ designAppServers }) => void designAppServers.designModeEntered(input))
          .catch(() => undefined);
      },
    },
    assertChatAccess: assertQuickChatConversationAccess,
    onChatRemoved: (event, chatId) => {
      if (isCurrentQuickChatEvent(event)) revokeQuickChatConversation(chatId);
    },
  });
  const commitFirstMessage = createFirstMessageCommitter({
    store: chatStore,
    beginTurn: (chatId, turnId, ownerId) => llmClient.beginChatTurn(chatId, turnId, ownerId),
    requiresReconciliation: (ownerId) => llmClient.requiresAppendReconciliation(ownerId),
    markReconciliation: (ownerId) => llmClient.markAppendReconciliationRequired(ownerId),
    clearReconciliation: (ownerId) => llmClient.clearAppendReconciliationRequired(ownerId),
    admitWorkspace: (workspaceId, owner) => {
      const mutation = workspaceMutationGate.admit(workspaceId);
      try {
        const operation = admitRendererOwnedWorkspaceOperation(
          workspaceOperationRegistry,
          owner,
          workspaceId,
        );
        const abort = () => operation.cancel();
        mutation.signal.addEventListener("abort", abort, { once: true });
        if (mutation.signal.aborted) abort();
        return {
          signal: operation.signal,
          cancel: operation.cancel,
          release: () => {
            mutation.signal.removeEventListener("abort", abort);
            operation.release();
            mutation.release();
          },
        };
      } catch (error) {
        mutation.release();
        throw error;
      }
    },
    getWorkspace: (workspaceId) => configStore.getWorkspace(workspaceId),
    resolveSkill: (workspaceId, invocationId) =>
      lazySkillRegistry.resolveFresh(workspaceId, invocationId),
    prepareWorkspace: async (workspaceId) => {
      // Resolve after startup: the workspace service also depends on chat/LLM services.
      const { workspaceApplicationService } =
        await import("../services/workspace-application-service-main.js");
      const target = await workspaceApplicationService.reserveNoWorkspaceChat(workspaceId);
      if (target.workspaceId !== workspaceId) ipcMain.broadcast("workspaces:changed", {});
      return target;
    },
    releaseUnusedWorkspace: async (workspaceId) => {
      const { workspaceApplicationService } =
        await import("../services/workspace-application-service-main.js");
      await workspaceApplicationService.releaseNoWorkspaceAfterChat(workspaceId);
      ipcMain.broadcast("workspaces:changed", {});
    },
  });
  const commitFirstMessageInWorktree = createWorktreeFirstMessageCommitter({
    commit: commitFirstMessage,
    ensureWorktree: (request, seed, owner, onProgress) =>
      firstMessageWorktrees.ensure(request, seed, owner, onProgress),
    resolveSkill: (workspaceId, invocationId) =>
      lazySkillRegistry.resolveFresh(workspaceId, invocationId),
  });
  const announceFirstMessage = (chat: Chat) => {
    if (chat.ephemeral === true) return;
    ipcMain.broadcast("chats:metadata-updated", {
      chatId: chat.id,
      title: chat.title,
      workspaceId: persistedChatWorkspaceId(chat.workspaceId),
      updatedAt: chat.updatedAt,
    });
  };
  let chatExportActive = false;
  // Saved waits too old to offer leave the disk at launch.
  void interruptedWaits.prune().catch(() => undefined);

  bindTrustedIpcGroup(CHAT_HISTORY_IPC_GROUP, createTrustedIpc(), {
    "chats:createWithFirstMessage": {
      decode: singleArg((input) => input),
      handle: (event, input) => {
        const parsed = parseChatFirstMessage(input);
        const owner = rendererDocumentOwner(
          event,
          () => new Error("Chats require the active application document."),
        );
        const fromQuickChat = isCurrentQuickChatEvent(event);
        if (parsed.worktree) {
          // Warm global skill discovery (read-only, 5 s TTL) in parallel with worktree
          // creation when skills are enabled, without reading any workspace folder
          // (honoring No Access boundaries and avoiding source-local plugin config drift).
          void configStore
            .getSettings()
            .then((settings) => {
              if (settings.skillsEnabled !== false) {
                return discoverSkillCandidatesWithCachedGlobals(undefined);
              }
              return undefined;
            })
            .catch(() => undefined);
          // New worktree: the result is a FirstMessageWorktreeResult, and progress
          // goes only to this document.
          return commitFirstMessageInWorktree(parsed, owner, (progress) => {
            if (!owner.isDestroyed()) owner.send("chats:first-message-worktree-progress", progress);
          }).then(async (result) => {
            if (!result.ok) return result;
            if (fromQuickChat) authorizeQuickChatConversation(result.chat.id);
            announceFirstMessage(result.chat);
            const workspace = await configStore
              .getWorkspace(result.worktree.workspaceId)
              .catch(() => undefined);
            return {
              ...result,
              chat: chatForRenderer(result.chat),
              ...(workspace ? { workspace } : {}),
            };
          });
        }
        return commitFirstMessage(parsed, owner).then((chat) => {
          if (fromQuickChat) authorizeQuickChatConversation(chat.id);
          announceFirstMessage(chat);
          return chatForRenderer(chat);
        });
      },
    },
    "chats:setTriage": {
      decode: tripleArgs(
        (id) => id,
        (patch) => patch,
        (ifRevision) => ifRevision,
      ),
      handle: async (_event, id, patch, ifRevision) =>
        setChatTriageFromRenderer(
          // The reconciled list the Remote triage route classifies chats from.
          { chats: () => chatApplicationService.list(), triage: chatTriage },
          id,
          patch,
          ifRevision,
        ),
    },
    "chats:markRead": {
      decode: tupleArgs(
        (id) => asString(id, "id"),
        (throughMessageId) => {
          if (
            throughMessageId !== undefined &&
            (typeof throughMessageId !== "string" || !throughMessageId)
          ) {
            throw new Error('Expected a message id for "throughMessageId".');
          }
          return throughMessageId as string | undefined;
        },
      ),
      handle: async (_event, chatId, throughMessageId) => markChatRead(chatId, throughMessageId),
    },
    // True when the chat's last reply was cut short by a quit or crash.
    "chats:replyInterrupted": {
      decode: singleArg((id) => asString(id, "id")),
      handle: async (_event, chatId) => {
        try {
          await piRuntimeEffectStore.initialize();
          return await chatReplyInterrupted(piRuntimeEffectStore, chatId);
        } catch {
          // Unreadable run history only hides the Resume offer.
          return false;
        }
      },
    },
    // The questions or approvals the interrupted reply was waiting on, questions first.
    "chats:interruptedWaits": {
      decode: singleArg((id) => asString(id, "id")),
      handle: async (_event, chatId) => {
        try {
          await piRuntimeEffectStore.initialize();
          const run = await latestInterruptedRun(piRuntimeEffectStore, chatId);
          return run ? await interruptedWaits.forRun(chatId, run.startedAt) : [];
        } catch {
          // Unreadable history only leaves the plain Resume card.
          return [];
        }
      },
    },
    "chats:dismissInterruptedWait": {
      decode: tupleArgs(
        (id) => asString(id, "id"),
        (waitId) => asString(waitId, "waitId"),
      ),
      handle: async (_event, id, waitId) => {
        // The Inbox's Interrupted row and the Dock badge recount on a new activity revision.
        if (await interruptedWaits.forget(waitId, id)) chatActivityRegistry.touch();
      },
    },
    "chats:todoSnapshot": {
      decode: singleArg((id) => asString(id, "id")),
      handle: async (event, chatId) => {
        const owner = rendererDocumentOwner(
          event,
          () => new Error("Todo state requires the active application document."),
        );
        const chat = await chatStore.getWithImageReferences(chatId);
        if (!chat || persistedChatWorkspaceId(chat.workspaceId) === ASSISTANT_WORKSPACE_ID) {
          return null;
        }
        if (owner.isDestroyed()) throw new Error("The renderer document is no longer active.");
        const opened = await piCompactionSessionStore.openChatIfEligible(chatId, chat);
        const { snapshot } = await loadDurableTodoSnapshot(chatId, opened.session);
        if (owner.isDestroyed()) throw new Error("The renderer document is no longer active.");
        const diagnostic = todoSnapshotDiagnostic(snapshot);
        if (diagnostic) writeDiagnosticEvent(diagnostic);
        return snapshot;
      },
    },
    "chats:waitUntilIdle": {
      decode: singleArg((id) => asString(id, "id")),
      handle: async (_event, id) => chatApplicationService.waitUntilIdle(id),
    },
    // Next-request context projection for the composer meter. Read-only; returns
    // null when the chat has no model or its journal cannot be opened.
    "chats:contextPressure": {
      decode: singleArg((input) => input),
      handle: async (event, input) => {
        const owner = rendererDocumentOwner(
          event,
          () => new Error("Context pressure requires the active application document."),
        );
        const parsed = parseChatContextPressureRequest(input);
        if (owner.isDestroyed()) throw new Error("The renderer document is no longer active.");
        const { chatContextPressure } = await import("../services/context-pressure.js");
        return chatContextPressure(parsed.chatId, {
          draftText: parsed.draftText,
          providerId: parsed.providerId,
          modelId: parsed.modelId,
          attachments: parsed.attachments,
        });
      },
    },
    "chats:compact": {
      decode: tupleArgs(
        (id) => asString(id, "id"),
        (engine) => {
          if (engine !== undefined && !isCompactionEngine(engine))
            throw new Error("Invalid compaction engine.");
          return engine;
        },
      ),
      handle: async (event, chatId, engine) => {
        const owner = rendererDocumentOwner(
          event,
          () => new Error("Compaction requires the active application document."),
        );
        const [{ contextLifecycleService }, { compactDesktopChat }] = await Promise.all([
          import("../services/context-lifecycle-service-main.js"),
          import("../services/context-lifecycle-adapters.js"),
        ]);
        const result = await compactDesktopChat(
          contextLifecycleService,
          chatId,
          owner.documentId,
          engine as Parameters<typeof compactDesktopChat>[3],
        );
        if (result.compacted) {
          // The meter must reflect the compaction immediately: drop the journaled
          // snapshot and push a fresh next-request projection to the requester.
          const { chatContextPressure, invalidateChatContextJournal } =
            await import("../services/context-pressure.js");
          invalidateChatContextJournal(chatId);
          try {
            const pressure = await chatContextPressure(chatId);
            if (!owner.isDestroyed()) {
              owner.send("chat:context-pressure", { chatId, pressure });
            }
          } catch {
            // A stale or unreadable journal never turns compaction into an error.
          }
        }
        return result;
      },
    },
    "chats:cancelCompact": {
      decode: singleArg((id) => asString(id, "id")),
      handle: async (event, id) => {
        const owner = rendererDocumentOwner(
          event,
          () => new Error("Compaction cancellation requires the active application document."),
        );
        const [{ contextLifecycleService }, { cancelDesktopCompaction }] = await Promise.all([
          import("../services/context-lifecycle-service-main.js"),
          import("../services/context-lifecycle-adapters.js"),
        ]);
        return cancelDesktopCompaction(contextLifecycleService, id, owner.documentId);
      },
    },
    // The window moved away from a chat or closed it; a reply it left warming stops.
    "chats:releaseCacheWarming": {
      decode: singleArg((id) => asString(id, "id")),
      handle: (event, id) => {
        const owner = rendererDocumentOwner(
          event,
          () => new Error("Cache warming requires the active application document."),
        );
        return releaseChatCacheWarmer(id, owner.documentId);
      },
    },
    "chats:create": {
      decode: singleArg((input) => input),
      handle: async (event, input) => {
        const owner = rendererDocumentOwner(
          event,
          () => new Error("Chats require the active application document."),
        );
        const parsed = parseChatCreate(input);
        return chatApplicationService.create(parsed, owner);
      },
    },
    "chats:rename": {
      decode: tupleArgs(
        (id) => id,
        (title) => title,
      ),
      handle: rendererChats.rename,
    },
    "chats:renameWithFoundationModels": {
      decode: tupleArgs(
        (id) => id,
        (options) => options,
      ),
      handle: rendererChats.renameWithFoundationModels,
    },
    "chats:setModel": {
      decode: quadArgs(
        (id) => id,
        (providerId) => providerId,
        (model) => model,
        (thinkingLevel) => thinkingLevel,
      ),
      handle: rendererChats.setModel,
    },
    "chats:setDesignMode": {
      decode: tripleArgs(
        (id) => id,
        (enabled) => enabled,
        (source) => source,
      ),
      handle: rendererChats.setDesignMode,
    },
    "chats:retryForkSummary": {
      decode: singleArg((input) => input),
      handle: async (_event, input) => {
        const { forkSummaryService } = await import("../services/fork-summary-service-main.js");
        return chatForRenderer(await forkSummaryService.retry(parseChatOnlyRequest(input).chatId));
      },
    },
    "chats:cancelForkSummary": {
      decode: singleArg((input) => input),
      handle: async (_event, input) => {
        const { forkSummaryService } = await import("../services/fork-summary-service-main.js");
        return forkSummaryService.cancel(parseChatOnlyRequest(input).chatId);
      },
    },
    "chats:skipForkSummary": {
      decode: singleArg((input) => input),
      handle: async (_event, input) => {
        const { forkSummaryService } = await import("../services/fork-summary-service-main.js");
        return chatForRenderer(await forkSummaryService.skip(parseChatOnlyRequest(input).chatId));
      },
    },
    "chats:copyVisibleHistory": {
      decode: singleArg((input) => input),
      handle: async (event, input) => {
        const owner = rendererDocumentOwner(
          event,
          () => new Error("Chat copying requires the active application document."),
        );
        if (llmClient.requiresAppendReconciliation(owner.documentId)) {
          throw new Error(appendReconciliationFailureMessage("blocked"));
        }
        const parsed = parseChatCopyRequest(input);
        const assertOwnerCurrent = (message: string) => () => {
          if (owner.isDestroyed()) throw new Error(message);
          if (llmClient.requiresAppendReconciliation(owner.documentId)) {
            throw new Error(appendReconciliationFailureMessage("blocked"));
          }
        };
        try {
          const { chatForkService } = await import("../services/chat-fork-service-main.js");
          const copied = await chatForkService.fork(
            {
              chatId: parsed.chatId,
              forkAt: parsed.forkAt,
              summary: parsed.summary,
              continueIn: parsed.continueIn,
            },
            {
              admitWorkspace: (workspaceId) => {
                const mutationAdmission = workspaceMutationGate.admit(workspaceId);
                try {
                  const workspaceOperation = admitRendererOwnedWorkspaceOperation(
                    workspaceOperationRegistry,
                    owner,
                    workspaceId,
                  );
                  return {
                    isAborted: () =>
                      mutationAdmission.signal.aborted || workspaceOperation.signal.aborted,
                    release: () => {
                      workspaceOperation.release();
                      mutationAdmission.release();
                    },
                  };
                } catch (error) {
                  mutationAdmission.release();
                  throw error;
                }
              },
              assertCurrent: assertOwnerCurrent(
                "The workspace changed before the chat was copied.",
              ),
              copyBotChat: async (source) => {
                if (!hostPlatformCapabilities().bots) {
                  throw new Error("Bot chats are not available on this platform.");
                }
                if (parsed.forkAt?.position === "before") {
                  throw new Error("Bot chats can only be forked after a reply.");
                }
                if (parsed.summary) {
                  throw new Error("Bot chat forks cannot carry a summary.");
                }
                return botApplicationService.copyChat({
                  botId: source.botId!,
                  sourceChatId: parsed.chatId,
                  throughAssistantMessageId: parsed.forkAt?.messageId,
                  assertCurrent: assertOwnerCurrent(
                    "The application changed before the Bot chat was copied.",
                  ),
                });
              },
            },
          );
          return chatForRenderer(copied);
        } catch (error) {
          if (isChatCreateReconciliationRequiredError(error)) {
            llmClient.markAppendReconciliationRequired(owner.documentId);
            owner.onInvalidated(() => {
              llmClient.clearAppendReconciliationRequired(owner.documentId);
            });
            throw new Error(appendReconciliationFailureMessage("blocked"));
          }
          throw error;
        }
      },
    },
    "chats:export": {
      decode: singleArg((input) => input),
      handle: async (event, input) => {
        const owner = rendererDocumentOwner(
          event,
          () => new Error("Chat export requires the active application document."),
        );
        const { chatId } = parseChatOnlyRequest(input);
        if (chatExportActive) {
          throw new Error("Another chat export is already in progress.");
        }
        chatExportActive = true;
        let finishExport: (() => void) | null = null;
        try {
          finishExport = llmClient.beginChatExport(chatId);
          if (!finishExport) {
            throw new Error("Finish the current response or approval before exporting this chat.");
          }
          const chat = await chatStore.getMeta(chatId);
          if (!chat) throw new Error("The chat is no longer available.");
          const unresolvedExport = await unresolvedGuiArtifactMessage(chatId);
          if (unresolvedExport) {
            throw new Error(
              artifactRecoveryMessage(
                unresolvedExport,
                "A previous visual artifact could not be recovered. Delete this chat to discard it before exporting.",
              ),
            );
          }
          if (owner.isDestroyed()) {
            throw new Error("The renderer document is no longer active.");
          }
          const parent = BrowserWindow.fromWebContents(event.sender);
          if (!parent || parent.isDestroyed()) {
            throw new Error("The export window is unavailable.");
          }
          const result = await dialog.showSaveDialog(parent, {
            title: "Export Aiden chat",
            defaultPath: safeExportFileName(chat.title),
            filters: [{ name: "Aiden chat", extensions: ["json"] }],
            properties: ["createDirectory", "showOverwriteConfirmation"],
          });
          if (result.canceled || !result.filePath) return { status: "cancelled" as const };
          if (owner.isDestroyed()) {
            throw new Error("The renderer document is no longer active.");
          }
          const latestChat = await chatStore.get(chatId);
          if (!latestChat) throw new Error("The chat is no longer available.");
          const unresolvedExportAfterDialog = await unresolvedGuiArtifactMessage(chatId);
          if (unresolvedExportAfterDialog) {
            throw new Error(
              artifactRecoveryMessage(
                unresolvedExportAfterDialog,
                "A previous visual artifact could not be recovered. Delete this chat to discard it before exporting.",
              ),
            );
          }
          if (owner.isDestroyed()) {
            throw new Error("The renderer document is no longer active.");
          }
          await writeAidenChatExportForRenderer(result.filePath, latestChat);
          return { status: "saved" as const };
        } finally {
          finishExport?.();
          chatExportActive = false;
        }
      },
    },
    "chats:moveEmptyToWorkspace": {
      decode: tupleArgs(
        (id) => asString(id, "id"),
        (workspaceId) => asString(workspaceId, "workspaceId"),
      ),
      handle: async (_event, id, workspaceId) =>
        chatApplicationService.moveEmptyToWorkspace(id, workspaceId),
    },
    "chats:promoteEphemeral": {
      decode: singleArg((id) => asString(id, "id")),
      handle: async (event, chatId) => {
        rendererDocumentOwner(
          event,
          () => new Error("Saving temporary chats requires the active application document."),
        );
        assertQuickChatConversationAccess(event, chatId);
        const promoted = await chatApplicationService.promoteEphemeral(chatId, {
          rejectFeatureOwned: true,
        });
        ipcMain.broadcast("chats:metadata-updated", {
          chatId: promoted.id,
          title: promoted.title,
          workspaceId: persistedChatWorkspaceId(promoted.workspaceId),
          updatedAt: promoted.updatedAt,
          ephemeral: false,
        });
        ipcMain.broadcast("workspaces:changed", {});
        return promoted;
      },
    },
    "chats:inspectAttachFiles": {
      decode: singleArg((id) => asString(id, "id")),
      handle: async (event, chatId) => {
        rendererDocumentOwner(
          event,
          () => new Error("Inspecting chat files requires the active application document."),
        );
        assertQuickChatConversationAccess(event, chatId);
        return chatApplicationService.inspectAttachFiles(chatId);
      },
    },
    "chats:attachToWorkspace": {
      decode: singleArg((input) => input),
      handle: async (event, input) => {
        const owner = rendererDocumentOwner(
          event,
          () =>
            new Error("Attaching a chat to a workspace requires the active application document."),
        );
        const parsed = parseAttachToWorkspaceRequest(input);
        assertQuickChatConversationAccess(event, parsed.chatId);
        const result = await chatApplicationService.attachToWorkspace(
          parsed.chatId,
          parsed.toNoWorkspace ? NO_WORKSPACE_MOVE_TARGET : parsed.targetWorkspaceId,
          {
            fileAction: parsed.fileAction,
            owner,
            rejectFeatureOwned: true,
          },
        );
        ipcMain.broadcast("chats:metadata-updated", {
          chatId: result.chat.id,
          title: result.chat.title,
          workspaceId: persistedChatWorkspaceId(result.chat.workspaceId),
          updatedAt: result.chat.updatedAt,
          ephemeral: false,
        });
        ipcMain.broadcast("workspaces:changed", {});
        return result;
      },
    },
    "chats:dismissComputerUseContinue": {
      decode: tupleArgs(
        (id) => id,
        (messageId) => messageId,
      ),
      handle: rendererChats.dismissComputerUseContinue,
    },
    "chats:remove": {
      decode: singleArg((id) => id),
      handle: (event, id) => designCanvasLoader.track(() => rendererChats.remove(event, id)),
    },
    "chats:appendMessage": {
      decode: tripleArgs(
        (id) => id,
        (message) => message,
        (meta) => meta,
      ),
      handle: rendererChats.appendMessage,
    },
    "chats:takeBackUserMessage": {
      decode: tupleArgs(
        (id) => id,
        (messageId) => messageId,
      ),
      handle: rendererChats.takeBackUserMessage,
    },
    "chats:htmlArtifactSrcdoc": {
      decode: singleArg((input) => input),
      handle: async (event, input) => {
        rendererDocumentOwner(
          event,
          () => new Error("HTML artifact preview requires the active application document."),
        );
        if (!input || typeof input !== "object" || Array.isArray(input)) {
          throw new Error("Invalid HTML artifact request.");
        }
        const record = input as Record<string, unknown>;
        const chatId = asString(record.chatId, "chatId");
        const mediaId = asString(record.mediaId, "mediaId");
        return wrapStoredHtmlArtifact({ chatId, mediaId, theme: record.theme });
      },
    },
    "chats:rememberHtmlArtifactHeight": {
      decode: singleArg((input) => input),
      handle: async (event, input) => {
        rendererDocumentOwner(
          event,
          () => new Error("Saving a visual's height requires the active application document."),
        );
        if (!input || typeof input !== "object" || Array.isArray(input)) {
          throw new Error("Invalid HTML artifact height.");
        }
        const record = input as Record<string, unknown>;
        const chatId = asString(record.chatId, "chatId");
        const mediaId = asString(record.mediaId, "mediaId");
        return rememberStoredHtmlArtifactHeight({ chatId, mediaId, height: record.height });
      },
    },
    "chats:updateUiVisualState": {
      decode: singleArg((input) => input),
      handle: async (event, input) => {
        rendererDocumentOwner(
          event,
          () => new Error("Saving a visual's state requires the active application document."),
        );
        const update = parseUiVisualStateUpdate(input);
        return chatStore.updateUiVisualState(
          update.chatId,
          update.messageId,
          update.visualId,
          update.state,
        );
      },
    },
    "chats:exportHtmlArtifact": {
      decode: singleArg((input) => input),
      handle: async (event, input) => {
        const owner = rendererDocumentOwner(
          event,
          () => new Error("HTML artifact export requires the active application document."),
        );
        if (!input || typeof input !== "object" || Array.isArray(input)) {
          throw new Error("Invalid HTML artifact export request.");
        }
        const record = input as Record<string, unknown>;
        const chatId = asString(record.chatId, "chatId");
        const mediaId = asString(record.mediaId, "mediaId");
        const unresolved = await unresolvedGuiArtifactMessage(chatId);
        if (unresolved) {
          throw new Error(
            unresolved.includes("could not be recovered")
              ? "A previous visual artifact could not be recovered. Delete this chat to discard it before exporting."
              : unresolved,
          );
        }
        if (owner.isDestroyed()) {
          throw new Error("The renderer document is no longer active.");
        }
        const parent = BrowserWindow.fromWebContents(event.sender);
        if (!parent || parent.isDestroyed()) {
          throw new Error("The export window is unavailable.");
        }
        return exportStoredHtmlArtifact({ chatId, mediaId, parent });
      },
    },
    "chats:abandonTurn": {
      decode: tupleArgs(
        (id) => asString(id, "id"),
        (turnId) => {
          const parsedTurnId = asString(turnId, "turnId");
          if (!isSafeSubagentIdentifier(parsedTurnId)) {
            throw new Error("Invalid chat message turn identifier.");
          }
          return parsedTurnId;
        },
      ),
      handle: (event, id, parsedTurnId) => {
        const owner = rendererDocumentOwner(
          event,
          () => new Error("Chat turns require the active application document."),
        );
        return llmClient.abandonChatTurn(id, parsedTurnId, owner.documentId);
      },
    },
  });
}
