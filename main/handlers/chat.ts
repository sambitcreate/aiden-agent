// Streaming generation handlers. start() returns a streamId; tokens arrive via
// "chat:delta" / "chat:done" / "chat:error" broadcasts (see llm-client).

import { createTrustedIpc, ipcMain, logger } from "../platform.js";
import { singleArg, tripleArgs, tupleArgs } from "../trusted-ipc-core.js";
import { CHAT_GENERATION_IPC_GROUP } from "./core-lazy-groups.js";
import { bindTrustedIpcGroup } from "./define-ipc-group.js";
import {
  reportChatMessageSent,
  reportDesignCommentsSent,
} from "../services/analytics/analytics-feature-reports.js";
import { analyticsWorkspaceKind } from "../services/analytics/analytics-ids.js";
import { configStore } from "../services/config-store.js";
import {
  desktopChatExecutionOptions,
  startGenerationAndMaybeTitle,
} from "../services/chat-generation-start.js";
import {
  isExplicitUserStop,
  parseChatCancelOptions,
  parseChatCancelOrigin,
} from "../services/chat-cancel.js";
import { chatTitleService } from "../services/chat-title.js";
import { llmClient, type TurnSettingsSnapshot } from "../services/llm-client.js";
import { chatGenerationOwner } from "../services/chat-generation-owner.js";
import { isSafeSubagentIdentifier } from "../../renderer/shared/subagent-runs.js";
import { parseChatRunInput } from "../../renderer/shared/chat-run-input.js";
import type { AskUserQuestionAnswerStatus } from "../../renderer/shared/ask-user-question.js";
import { parseParams } from "./chat-params.js";
import { parseToolApprovalScope } from "../../renderer/shared/tool-approval-scope.js";
import {
  parseClaimHandoffRequest,
  type ClaimedDesktopHandoff,
} from "../../renderer/shared/chat-handoff.js";
import { desktopHandoffTickets } from "../services/desktop-stream-handoff-main.js";
import { assertQuickChatConversationAccess } from "../windows/quick-chat-window.js";

// Re-exported so the IPC contract surface stays queryable from one module.
export { parseParams };

function newStreamId(): string {
  return `s-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 8)}`;
}

export function registerChatGenerationHandlers(): void {
  bindTrustedIpcGroup(CHAT_GENERATION_IPC_GROUP, createTrustedIpc(), {
    // The renderer supplies a streamId so it can subscribe to owner-bound deltas
    // before generation begins (no dropped opening tokens).
    "chat:start": {
      decode: tripleArgs(
        (streamId) => streamId,
        (params) => params,
        (messageTurnId) => messageTurnId,
      ),
      handle: async (event, streamId, params, messageTurnId) => {
        const owner = chatGenerationOwner(event);
        const id = streamId === undefined ? newStreamId() : streamId;
        if (!isSafeSubagentIdentifier(id)) {
          throw new Error("Invalid chat stream identifier.");
        }
        if (!isSafeSubagentIdentifier(messageTurnId)) {
          throw new Error("Invalid chat message turn identifier.");
        }
        const parsed = parseParams(params);
        assertQuickChatConversationAccess(event, parsed.chatId);
        let accepted = false;
        let turnSettings: TurnSettingsSnapshot | undefined;
        try {
          const started = await startGenerationAndMaybeTitle(
            {
              start: (streamId, params) =>
                llmClient.start(
                  streamId,
                  params,
                  owner,
                  desktopChatExecutionOptions(
                    messageTurnId,
                    () => {
                      accepted = true;
                    },
                    (snapshot) => {
                      turnSettings = snapshot;
                    },
                  ),
                ),
              startTitle: (input) => chatTitleService.startForFirstTurn(input),
              onStarted: ({ providerId, model, thinkingLevel, workspaceId }) => {
                const started = turnSettings;
                reportChatMessageSent({
                  providerId,
                  model,
                  thinkingLevel,
                  origin: "desktop",
                  inWorkspace: async () =>
                    Boolean(workspaceId) &&
                    analyticsWorkspaceKind(await configStore.getWorkspace(workspaceId!)) !== "none",
                  // The slider and level this turn started with. A Bot's chat has no
                  // slider; every other desktop chat sits on a stop or is custom.
                  agentSlider: async () =>
                    started && !started.botId
                      ? {
                          slider: started.agentSlider,
                          chatThinkingLevel: started.chatThinkingLevel,
                        }
                      : undefined,
                });
                reportDesignCommentsSent(parsed.messages);
              },
            },
            id,
            parsed,
          );
          return { streamId: id, accepted, started };
        } catch (error) {
          if (!accepted) throw error;
          return {
            streamId: id,
            accepted: true,
            started: false,
            error: error instanceof Error ? error.message : String(error),
          };
        }
      },
    },

    "chat:cancel": {
      decode: tripleArgs(
        (streamId) => streamId,
        (origin) => origin,
        (options) => options,
      ),
      handle: async (event, streamId, origin, options = undefined) => {
        if (!isSafeSubagentIdentifier(streamId)) {
          throw new Error("Invalid chat stream identifier.");
        }
        const parsedOrigin = parseChatCancelOrigin(origin);
        if (!parsedOrigin) {
          throw new Error("Invalid chat cancellation origin.");
        }
        const parsedOptions = parseChatCancelOptions(options);
        if (!parsedOptions) {
          throw new Error("Invalid chat cancellation options.");
        }
        const owner = chatGenerationOwner(event);
        if (parsedOrigin === "lifecycle") {
          if (llmClient.detachRenderer(streamId, owner.documentId)) {
            logger.info("chat", JSON.stringify({ event: "renderer_lifecycle_detached", streamId }));
          }
          return;
        }
        const cancelled = llmClient.cancel(streamId, "user_stop", owner.documentId, parsedOptions);
        if (cancelled && isExplicitUserStop(parsedOrigin)) {
          // This structured lifecycle event is intentionally content-free. Besides
          // normal diagnostics, packaged acceptance accepts it only when the
          // renderer identifies the visible Stop control as the cancellation origin.
          logger.info("chat", JSON.stringify({ event: "renderer_user_stop", streamId }));
        }
        return cancelled;
      },
    },

    // Shared foreground admission for mid-flight input (Remote Slice 2). The
    // Remote API inputs route reaches the same Mac-owned boundary; the renderer
    // document must own the generation just like chat:cancel.
    "chat:admitRunInput": {
      decode: tupleArgs(
        (streamId) => streamId,
        (input) => input,
      ),
      handle: async (event, streamId, input) => {
        if (!isSafeSubagentIdentifier(streamId)) {
          throw new Error("Invalid chat stream identifier.");
        }
        const parsed = parseChatRunInput(input);
        const owner = chatGenerationOwner(event);
        const result = await llmClient.admitChatRunInput({
          streamId,
          mode: parsed.mode,
          text: parsed.text,
          ...(parsed.inputSource ? { inputSource: parsed.inputSource } : {}),
          ownerDocumentId: owner.documentId,
        });
        // A committed input mutates the transcript for every observing document,
        // matching the remote path's chats:changed broadcast.
        if (result.committed) {
          ipcMain.broadcast("chats:changed", {});
        }
        return result;
      },
    },

    // Resolve a pending tool-approval request ("ask" mode).
    "chat:approve": {
      decode: tripleArgs(
        (approvalId) => approvalId,
        (decision) => decision,
        (options) => options,
      ),
      handle: async (event, approvalId, decision, options) => {
        if (typeof approvalId !== "string" || !approvalId) return;
        const owner = chatGenerationOwner(event);
        const allowed = decision === "allow";
        const formFillExcludedOrders = Array.isArray(
          (options as { formFillExcludedOrders?: unknown } | null)?.formFillExcludedOrders,
        )
          ? (options as { formFillExcludedOrders: unknown[] }).formFillExcludedOrders.filter(
              (order): order is number => Number.isSafeInteger(order),
            )
          : undefined;
        const scope = allowed
          ? parseToolApprovalScope((options as { scope?: unknown } | null)?.scope)
          : undefined;
        if (
          !llmClient.approve(approvalId, allowed ? "allow" : "deny", owner.documentId, {
            formFillExcludedOrders,
            ...(scope ? { scope } : {}),
          })
        ) {
          throw new Error("This renderer document does not own that approval.");
        }
      },
    },

    "chat:answerQuestionnaire": {
      decode: tupleArgs(
        (promptId) => promptId,
        (response) => response,
      ),
      handle: async (
        event,
        promptId,
        response,
      ): Promise<{ status: AskUserQuestionAnswerStatus } | undefined> => {
        if (typeof promptId !== "string" || !promptId) return undefined;
        const owner = chatGenerationOwner(event);
        const outcome = llmClient.answerQuestionnaireWithOutcome(
          promptId,
          response,
          owner.documentId,
        );
        if (outcome === "rejected") {
          throw new Error("This renderer document does not own that questionnaire.");
        }
        // "expired" tells the renderer the agent already moved on, so it can
        // offer the answer as a follow-up message instead of losing it.
        return { status: outcome };
      },
    },

    "chat:claimHandoff": {
      decode: singleArg((input) => input),
      handle: async (event, input): Promise<ClaimedDesktopHandoff | null> => {
        const owner = chatGenerationOwner(event);
        const parsed = parseClaimHandoffRequest(input);
        if (parsed.ticketId) {
          const draft = desktopHandoffTickets.claimDraft(parsed.ticketId);
          if (!draft) return null;
          try {
            draft.onClaimed?.();
          } catch {
            // Best-effort source window cleanup after draft handoff.
          }
          return {
            kind: "draft",
            ticketId: draft.ticketId,
            workspaceId: draft.workspaceId,
            text: draft.text,
            attachments: draft.attachments,
            ...(draft.providerId ? { providerId: draft.providerId } : {}),
            ...(draft.model ? { model: draft.model } : {}),
            ...(draft.ephemeral ? { ephemeral: true } : {}),
          };
        }
        if (parsed.chatId) {
          const chatTicket = desktopHandoffTickets.claimChat(parsed.chatId);
          if (!chatTicket) return null;
          const liveStream =
            chatTicket.fromDocumentId !== owner.documentId
              ? llmClient.transferGenerationOwner(
                  chatTicket.chatId,
                  chatTicket.fromDocumentId,
                  owner,
                )
              : null;
          try {
            chatTicket.onClaimed?.();
          } catch {
            // Ownership has already transferred; never reject the claim on source cleanup errors.
          }
          return {
            kind: "chat",
            chatId: chatTicket.chatId,
            liveStream,
            ...(chatTicket.draftText !== undefined ? { draftText: chatTicket.draftText } : {}),
            ...(chatTicket.draftAttachments !== undefined
              ? { draftAttachments: chatTicket.draftAttachments }
              : {}),
            ...(chatTicket.queuedMessages !== undefined
              ? { queuedMessages: chatTicket.queuedMessages }
              : {}),
          };
        }
        return null;
      },
    },

    "chat:command-output:subscribe": {
      decode: tripleArgs(
        (streamId) => streamId,
        (toolCallId) => toolCallId,
        (subscriptionId) => subscriptionId,
      ),
      handle: async (event, streamId, toolCallId, subscriptionId) => {
        if (!isSafeSubagentIdentifier(streamId)) {
          throw new Error("Invalid chat stream identifier.");
        }
        if (typeof toolCallId !== "string" || !/^call-[1-9]\d*$/u.test(toolCallId)) {
          throw new Error("Invalid command tool call identifier.");
        }
        if (!isSafeSubagentIdentifier(subscriptionId)) {
          throw new Error("Invalid command output subscription identifier.");
        }
        const owner = chatGenerationOwner(event);
        return llmClient.subscribeCommandOutput(streamId, toolCallId, owner, subscriptionId);
      },
    },

    "chat:command-output:unsubscribe": {
      decode: tripleArgs(
        (streamId) => streamId,
        (toolCallId) => toolCallId,
        (subscriptionId) => subscriptionId,
      ),
      handle: async (event, streamId, toolCallId, subscriptionId) => {
        if (!isSafeSubagentIdentifier(streamId)) {
          throw new Error("Invalid chat stream identifier.");
        }
        if (typeof toolCallId !== "string" || !/^call-[1-9]\d*$/u.test(toolCallId)) {
          throw new Error("Invalid command tool call identifier.");
        }
        if (!isSafeSubagentIdentifier(subscriptionId)) {
          throw new Error("Invalid command output subscription identifier.");
        }
        const owner = chatGenerationOwner(event);
        return llmClient.unsubscribeCommandOutput(
          streamId,
          toolCallId,
          owner.documentId,
          subscriptionId,
        );
      },
    },

    "chat:timeline:snapshot": {
      decode: singleArg((streamId) => streamId),
      handle: async (event, streamId) => {
        if (!isSafeSubagentIdentifier(streamId)) {
          throw new Error("Invalid chat stream identifier.");
        }
        const owner = chatGenerationOwner(event);
        return llmClient.timelineSnapshot(streamId, owner.documentId);
      },
    },
  });
}
