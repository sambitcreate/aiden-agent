// The renderer's chat mutations: rename, a model-titled rename, a chat's own
// model choice, design mode, delete, append, and dismissing a Computer Use
// continue callout.
// Each asks its service to refuse a chat another Aiden feature owns (a Design
// project's hidden chat). The handlers live here, apart from chats.ts, so they
// load without Electron and the refusal is pinned by invoking them; chats.ts
// registers them under the same channels.
import type { IpcMainInvokeEvent } from "electron";
import { randomUUID } from "node:crypto";
import { asString } from "../shared/guards.js";
import {
  appendReconciliationFailureMessage,
  MAX_MODEL_ID_BYTES,
  MAX_MODEL_ID_CHARS,
  MAX_PROVIDER_ID_BYTES,
  MAX_PROVIDER_ID_CHARS,
} from "../../renderer/shared/chat-message-contract.js";
import { persistedChatWorkspaceId } from "../../renderer/shared/chat-workspace.js";
import { chatRunsDesignApps } from "../../renderer/shared/design-app.js";
import {
  isGenerationThinkingLevel,
  type GenerationThinkingLevel,
} from "../../renderer/shared/generation-thinking.js";
import {
  appendChatMessageWithReconciliation,
  isAppendReconciliationRequiredError,
} from "../services/chat-append-commit.js";
import type { createChatApplicationService } from "../services/chat-application-service.js";
import type { createChatStore } from "../services/chat-store-core.js";
import type { ChatTurnLease } from "../services/chat-turn-admission.js";
import type { RendererDocumentOwner } from "../services/renderer-document-owner.js";
import {
  commitSkillInvocationForAppend,
  requireSkillInvocationWorkspace,
} from "../services/skill-invocation-turn.js";
import { reportAnalyticsEvent } from "../services/analytics/analytics-report.js";
import { countBucket } from "../services/analytics/analytics-sanitize.js";
import { chatForRenderer } from "../services/visible-chat-projection.js";
import type { WorkspaceMutationGate } from "../services/workspace-mutation-gate.js";
import { parseChatAppend } from "./chat-append-params.js";

function boundedId(value: unknown, name: string, maxChars: number, maxBytes: number): string {
  const text = asString(value, name);
  if (text.length > maxChars || Buffer.byteLength(text, "utf8") > maxBytes || !text.trim()) {
    throw new Error(`Invalid ${name}.`);
  }
  return text;
}

/** A level, `null` (clear) or absent (keep while the model stays); anything else is refused. */
function optionalThinkingLevel(value: unknown): GenerationThinkingLevel | null | undefined {
  if (value === undefined || value === null || isGenerationThinkingLevel(value)) return value;
  throw new Error("Invalid thinking level.");
}

/**
 * The `chats:design-mode-changed` payload. It has its own channel, apart from
 * `chats:metadata-updated`, so it never carries a title that could undo a
 * rename and never plays the sidebar's title reveal.
 */
export interface ChatDesignModeChange {
  chatId: string;
  designMode: boolean;
}

/** The app singletons these handlers use; chats.ts passes the real ones. */
/** How the person turned design mode on: the Design toggle, ⇧⌘L or `/design`. Anything else counts as the toggle. */
function designModeEntrySource(source: unknown): "toggle" | "shortcut" | "slash" {
  return source === "shortcut" || source === "slash" ? source : "toggle";
}

export interface RendererChatMutationDeps {
  chatStore: Pick<
    ReturnType<typeof createChatStore>,
    "get" | "appendMessage" | "setComputerUsePendingContinue"
  > &
    Partial<
      Pick<
        ReturnType<typeof createChatStore>,
        "getWithImageReferences" | "removeTrailingUserMessage"
      >
    >;
  chatApplicationService: Pick<
    ReturnType<typeof createChatApplicationService>,
    "rename" | "setModelSelection" | "setDesignMode" | "remove"
  >;
  /** Off only with AIDEN_DESIGN_MODE=0, when the design mode channel has no effect. */
  designModeEnabled(): boolean;
  /** Tells every window a chat's design mode changed (`chats:design-mode-changed`). */
  broadcastDesignModeChanged(change: ChatDesignModeChange): void;
  chatTitleService: {
    renameWithFoundationModels(
      chatId: string,
      options: { rejectFeatureOwned?: boolean },
    ): Promise<unknown>;
  };
  botApplicationService: { deleteChat(input: { botId: string; chatId: string }): Promise<unknown> };
  hostPlatformCapabilities(): { bots: boolean };
  closeDeviceSessionsForChat(chatId: string): void;
  /** Sending in a snoozed chat brings it back: `wake` clears only a snooze. */
  chatTriage?: { wake(chatId: string): Promise<unknown> };
  rendererDocumentOwner(
    event: IpcMainInvokeEvent,
    invalidRequest: () => Error,
  ): RendererDocumentOwner;
  llmClient: {
    requiresAppendReconciliation(ownerId: string): boolean;
    beginChatTurn(chatId: string, turnId: string, ownerId: string): ChatTurnLease | null;
    markAppendReconciliationRequired(ownerId: string): void;
    clearAppendReconciliationRequired(ownerId: string): void;
  };
  unresolvedGuiArtifactMessage(chatId: string): Promise<string | undefined>;
  artifactRecoveryMessage(unresolved: string, recoveredMessage: string): string;
  workspaceMutationGate: Pick<WorkspaceMutationGate, "admit">;
  skillRegistry: {
    resolveFresh: Parameters<typeof commitSkillInvocationForAppend>[1]["resolveFresh"];
  };
  assertChatAccess?: (event: IpcMainInvokeEvent, chatId: string) => void;
  onChatRemoved?: (event: IpcMainInvokeEvent, chatId: string) => void;
  /**
   * Design mode's live apps (2b, D4): turning design mode on starts the
   * workspace's app for the window that turned it on, which shows the run-app
   * card first. Only while live apps are enabled, and only from that window's
   * main frame; a failure here never fails the toggle.
   */
  designApp?: {
    enabled(): boolean;
    entered(input: { chatId: string; workspaceId: string; owner: RendererDocumentOwner }): void;
  };
}

export function createRendererChatMutationHandlers(deps: RendererChatMutationDeps) {
  const {
    chatStore,
    chatApplicationService,
    chatTitleService,
    botApplicationService,
    hostPlatformCapabilities,
    closeDeviceSessionsForChat,
    chatTriage,
    rendererDocumentOwner,
    llmClient,
    unresolvedGuiArtifactMessage,
    artifactRecoveryMessage,
    workspaceMutationGate,
    skillRegistry,
    designModeEnabled,
    broadcastDesignModeChanged,
  } = deps;
  const getChatWithReferences = (chatId: string) =>
    chatStore.getWithImageReferences
      ? chatStore.getWithImageReferences(chatId)
      : chatStore.get(chatId);
  return {
    rename: async (_event: IpcMainInvokeEvent, id: unknown, title: unknown) => {
      await chatApplicationService.rename(asString(id, "id"), asString(title, "title"), {
        rejectFeatureOwned: true,
      });
    },

    renameWithFoundationModels: async (_event: IpcMainInvokeEvent, id: unknown) =>
      chatTitleService.renameWithFoundationModels(asString(id, "id"), { rejectFeatureOwned: true }),

    /**
     * Pick the model this chat answers with; other chats keep theirs. A level
     * sets the chat's own effort, `null` clears it, and leaving it out keeps
     * it only while the model stays the same.
     */
    setModel: async (
      _event: IpcMainInvokeEvent,
      id: unknown,
      providerId: unknown,
      model: unknown,
      thinkingLevel?: unknown,
    ) =>
      chatApplicationService.setModelSelection(
        asString(id, "id"),
        boundedId(providerId, "providerId", MAX_PROVIDER_ID_CHARS, MAX_PROVIDER_ID_BYTES),
        boundedId(model, "model", MAX_MODEL_ID_CHARS, MAX_MODEL_ID_BYTES),
        { rejectFeatureOwned: true },
        optionalThinkingLevel(thinkingLevel),
      ),

    /** Turn design mode on or off for one chat, then tell every window. */
    setDesignMode: async (
      event: IpcMainInvokeEvent,
      id: unknown,
      enabled: unknown,
      source: unknown,
    ) => {
      const chatId = asString(id, "id");
      if (typeof enabled !== "boolean") throw new Error('Expected a boolean for "enabled".');
      if (!designModeEnabled()) throw new Error("Design mode is not available.");
      let wasOn: boolean | undefined;
      const chat = await chatApplicationService.setDesignMode(chatId, enabled, {
        rejectFeatureOwned: true,
        assertCurrent: (current) => {
          wasOn = current.designMode === true;
        },
      });
      // The store only resolves once the chat holds exactly this value.
      broadcastDesignModeChanged({ chatId, designMode: enabled });
      if (wasOn === false && enabled)
        reportAnalyticsEvent("design_mode_entered", { source: designModeEntrySource(source) });
      else if (wasOn === true && !enabled) reportAnalyticsEvent("design_mode_exited", {});
      // The designApp:* channels' guard: a Bot's or a feature-owned chat never starts an app.
      if (chatRunsDesignApps(chat) && wasOn === false && enabled && deps.designApp?.enabled()) {
        try {
          const owner = rendererDocumentOwner(event, () => new Error("Active renderer required."));
          deps.designApp.entered({
            chatId,
            workspaceId: persistedChatWorkspaceId(chat.workspaceId),
            owner,
          });
        } catch {
          // A subframe or a window already gone starts nothing; the toggle itself succeeded.
        }
      }
      return chat;
    },

    /** Clear the post-restart "continue Computer Use" marker without resuming. */
    dismissComputerUseContinue: async (_event: IpcMainInvokeEvent, id: unknown) =>
      chatForRenderer(await chatStore.setComputerUsePendingContinue(asString(id, "id"), false)),

    remove: async (event: IpcMainInvokeEvent, id: unknown) => {
      const chatId = asString(id, "id");
      deps.assertChatAccess?.(event, chatId);
      const chat = await getChatWithReferences(chatId);
      const result =
        chat?.botId && hostPlatformCapabilities().bots
          ? await botApplicationService.deleteChat({ botId: chat.botId, chatId })
          : await chatApplicationService.remove(chatId, { rejectFeatureOwned: true });
      // The chat's read marker and triage entry go in the deletion itself
      // (chatApplicationService.remove), shared with Remote and Bot deletes.
      closeDeviceSessionsForChat(chatId);
      deps.onChatRemoved?.(event, chatId);
      return result;
    },

    appendMessage: (event: IpcMainInvokeEvent, id: unknown, message: unknown, meta?: unknown) => {
      // Parse and project the entire renderer envelope synchronously. The raw
      // IPC objects are never captured by the asynchronous persistence frame.
      const parsed = parseChatAppend(id, message, meta);
      const {
        chatId,
        role,
        content,
        messageModel,
        attachments,
        grabbedElements,
        providerId,
        metaModel,
        autoTitle,
        turnId,
        skillReference,
        inputSource,
        retainedBytes,
      } = parsed;
      deps.assertChatAccess?.(event, chatId);
      const owner = rendererDocumentOwner(
        event,
        () => new Error("Chat messages require the active application document."),
      );
      if (llmClient.requiresAppendReconciliation(owner.documentId)) {
        throw new Error(appendReconciliationFailureMessage("blocked"));
      }
      const turn = llmClient.beginChatTurn(chatId, turnId, owner.documentId);
      if (!turn) {
        throw new Error("Wait for the previous response to finish saving before sending again.");
      }
      turn.onReleased(owner.onInvalidated(turn.release));
      try {
        if (skillReference) turn.reserveSkillPreparation();
        turn.reserveAppendPayload(retainedBytes);
      } catch (error) {
        turn.release();
        turn.settleAsyncWork();
        throw error;
      }

      return (async () => {
        let appended = false;
        try {
          const unresolvedSend = await unresolvedGuiArtifactMessage(chatId);
          if (unresolvedSend) {
            throw new Error(
              artifactRecoveryMessage(
                unresolvedSend,
                "A previous visual artifact could not be recovered. Delete this chat to discard it before sending another message.",
              ),
            );
          }
          const authoritativeChat = skillReference
            ? await getChatWithReferences(chatId)
            : undefined;
          if (skillReference && !authoritativeChat) {
            throw new Error("This chat is no longer available.");
          }
          if (!turn.isActive()) {
            throw new Error("This message turn expired before it could be saved.");
          }
          const workspaceId = authoritativeChat
            ? persistedChatWorkspaceId(authoritativeChat.workspaceId)
            : undefined;
          const skillWorkspaceId = skillReference
            ? requireSkillInvocationWorkspace(workspaceId)
            : undefined;
          const workspaceAdmission = skillWorkspaceId
            ? workspaceMutationGate.admit(skillWorkspaceId)
            : undefined;
          if (workspaceAdmission) {
            const abortTurn = () => turn.release();
            workspaceAdmission.signal.addEventListener("abort", abortTurn, {
              once: true,
            });
            turn.onReleased(() => {
              workspaceAdmission.signal.removeEventListener("abort", abortTurn);
              workspaceAdmission.release();
            });
          }
          const userMessageId = randomUUID();
          const isCurrent = () => turn.isActive() && workspaceAdmission?.signal.aborted !== true;
          const append = (skill?: {
            provenance: {
              version: 1;
              name: string;
              source: import("../../renderer/shared/slash-commands.js").SkillSource;
            };
          }) =>
            appendChatMessageWithReconciliation({
              messageId: userMessageId,
              append: () =>
                chatStore.appendMessage(
                  chatId,
                  {
                    id: userMessageId,
                    role,
                    content,
                    model: messageModel,
                    attachments,
                    ...(grabbedElements ? { grabbedElements } : {}),
                    skill: skill?.provenance,
                    ...(inputSource ? { inputSource } : {}),
                    // Reasoning and generation timelines are persisted by the trusted
                    // main-process generation owner, never accepted from renderer data.
                    reasoning: undefined,
                    timeline: undefined,
                    subagents: undefined,
                  },
                  {
                    providerId,
                    model: metaModel,
                    autoTitle,
                    expectedWorkspaceId: workspaceId,
                    isCurrent,
                    rejectFeatureOwned: true,
                  },
                ),
              recover: () => getChatWithReferences(chatId),
            });
          const chat = skillReference
            ? await commitSkillInvocationForAppend(
                {
                  invocationId: skillReference.invocationId,
                  role,
                  content,
                  attachments,
                  grabbedElements,
                  workspaceId: skillWorkspaceId!,
                  userMessageId,
                },
                {
                  resolveFresh: (resolvedWorkspaceId, invocationId) =>
                    skillRegistry.resolveFresh(resolvedWorkspaceId, invocationId),
                  isCurrent,
                  prepareLease: (prepared) => turn.prepareSkillInvocation(prepared),
                  append,
                },
              )
            : await append();
          appended = true;
          if (grabbedElements?.length) {
            reportAnalyticsEvent("browser_grab_sent", {
              count_bucket: countBucket(grabbedElements.length),
              with_screenshot: grabbedElements.some((element) =>
                Boolean(element.thumbnailAttachmentId),
              ),
            });
          }
          // The person wrote in it, so a snoozed chat is back. Never blocks
          // or fails the send; Pin and Done are left alone.
          if (role === "user") void chatTriage?.wake(chatId).catch(() => undefined);
          return chatForRenderer(chat);
        } catch (error) {
          if (isAppendReconciliationRequiredError(error)) {
            llmClient.markAppendReconciliationRequired(owner.documentId);
            owner.onInvalidated(() => {
              llmClient.clearAppendReconciliationRequired(owner.documentId);
            });
          }
          throw error;
        } finally {
          if (!appended) turn.release();
          turn.settleAsyncWork();
        }
      })();
    },

    takeBackUserMessage: async (event: IpcMainInvokeEvent, id: unknown, messageId: unknown) => {
      const chatId = asString(id, "id");
      const targetMessageId = asString(messageId, "messageId");
      deps.assertChatAccess?.(event, chatId);
      const owner = rendererDocumentOwner(
        event,
        () => new Error("Chat messages require the active application document."),
      );
      if (!chatStore.removeTrailingUserMessage) {
        throw new Error("Taking back messages is not supported by this chat store.");
      }
      const chat = await chatStore.removeTrailingUserMessage(chatId, targetMessageId, {
        rejectFeatureOwned: true,
        isCurrent: () => !owner.isDestroyed(),
      });
      return chat ? chatForRenderer(chat) : null;
    },
  };
}
