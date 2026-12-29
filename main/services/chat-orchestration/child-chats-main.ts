// Production wiring of `child_chats` (Phase 5, D3).

import { configStore } from "../config-store.js";
import { chatStore } from "../chat-store.js";
import { chatActivityRegistry } from "../chat-activity.js";
import { approvalCeilingOf, currentWorkspaceApproval } from "../approval-gate/run-approval.js";
import { ipcMain, logger } from "../../platform.js";
import { peekLoadedSubsystem } from "../../loaded-subsystems.js";
import { hostRunRegistry } from "../host-runs-main.js";
import { backgroundJobs, onBackgroundJobsChange } from "../follow-through/follow-through-main.js";
import { noticeDelivery } from "../follow-through/notice-delivery-main.js";
import {
  backgroundSubagentMain,
  backgroundSubagentNoticesMain,
} from "../subagents/background-subagent-main.js";
import { subagentRuntimeRegistry } from "../subagents/child-agent-runtime.js";
import { createChildChatWorkLedger } from "./child-chat-work-ledger.js";
import { ChildChatRefusal, ChildChats } from "./child-chats.js";
import { botLeadCeiling, botStartPlace } from "./bot-lead.js";
import { botStore } from "../bot-store.js";
import { effectiveApprovalMode } from "../../../renderer/shared/approval-mode.js";
import { ChildChatCompletions } from "./completion-delivery.js";
import { chatLinks, markPersonTookOver } from "./links-main.js";

async function remote() {
  return import("../aiden-remote-service-main.js");
}

export const childChatCompletions = new ChildChatCompletions({
  links: chatLinks,
  post: async (post) =>
    (await import("../follow-through/notice-delivery-main.js")).noticeDelivery.post(post),
  lastReply: async (chatId) => {
    const { chats } = await (await remote()).aidenChatOrchestrationServices();
    const window = await chats.messagesWindow(chatId, { limit: 5 });
    return [...window.messages].reverse().find((message) => message.role === "assistant")?.text;
  },
  // A Bot is told with a turn of its own (docs/bots-start-chats.md); a queued turn waits for the one running.
  toBot: async ({ botId, requestId, label, text }) => {
    if (!(await botStore.get(botId))) return { kind: "dropped", reason: "bot-gone", gone: true };
    const { botSessionRuntime } = await import("../bot-runtime/bot-session-main.js");
    try {
      const { submissionId } = await (
        await botSessionRuntime()
      ).send(botId, { text, requestId, label, ifNotInterrupted: true });
      return { kind: "queued", messageId: submissionId };
    } catch (error) {
      // Paused, interrupted, out of budget or without a model: it stays owed and goes with the next ending or start.
      return { kind: "dropped", reason: (error as { reason?: string }).reason ?? "unavailable" };
    }
  },
  setTimer: (run, ms) => {
    const timer = setTimeout(run, ms);
    timer.unref?.();
    return timer;
  },
  clearTimer: (handle) => clearTimeout(handle as ReturnType<typeof setTimeout>),
  now: () => Date.now(),
  onError: (error) =>
    logger.warn(
      "chat-orchestration",
      "Could not tell a lead chat that a started chat ended.",
      error,
    ),
});

export const childChatWorkLedger = createChildChatWorkLedger({
  hasActiveSubagentRuns: (chatId) => backgroundSubagentMain.hasActiveRunsForChat(chatId),
  listSubagentRunsForChat: (chatId) => backgroundSubagentMain.listRunsForChat(chatId),
  hasPendingSubagentNotice: (chatId) => backgroundSubagentNoticesMain.hasPending(chatId),
  hasPendingNoticeDelivery: (chatId) => noticeDelivery.hasPending(chatId),
  listBackgroundJobs: (chatId) => backgroundJobs.list(chatId),
  currentHostRunForChat: (chatId) => hostRunRegistry.currentRunForChat(chatId),
  hostRunSummary: (runId) => hostRunRegistry.summary(runId),
  onHostRunChange: (listener) => hostRunRegistry.onChange(listener),
  onSubagentSnapshot: (listener) => backgroundSubagentMain.onSnapshot(listener),
  onSubagentNoticeChange: (listener) => backgroundSubagentNoticesMain.onChange(listener),
  onNoticeDeliveryChange: (listener) => noticeDelivery.onChange(listener),
  onBackgroundJobsChange: (listener) => onBackgroundJobsChange(listener),
  cancelHostRun: (runId) => peekLoadedSubsystem("llmClient")?.cancel(runId, "user_stop") ?? false,
  stopSubagentRun: async (scope, runId) => {
    const result = await backgroundSubagentMain.stopForChat(scope, runId);
    return result?.changed === true;
  },
  markSubagentStoppedByCaller: (scope, runId) =>
    backgroundSubagentNoticesMain.markStoppedByCaller(scope, runId),
  abortChatSubagents: (chatId) => {
    chatActivityRegistry.settleBackgroundSubagentsForChat(chatId);
    subagentRuntimeRegistry.abortChat(chatId);
  },
  stopBackgroundJobsForChat: (chatId) => backgroundJobs.stopChat(chatId, "agent"),
});

export const childChats = new ChildChats({
  services: async () => (await remote()).aidenChatOrchestrationServices(),
  links: chatLinks,
  workLedger: childChatWorkLedger,
  onError: (error) =>
    logger.warn("chat-orchestration", "Could not check background work for a started chat.", error),
  lead: async (leadChatId) => {
    const meta = await chatStore.getMeta(leadChatId);
    if (meta?.botId) {
      // A Bot's own conversation: its home is private, so each start names a workspace.
      const bot = await botStore.get(meta.botId);
      if (!bot) throw new ChildChatRefusal("This Bot is gone.");
      return {
        title: bot.name,
        botId: meta.botId,
        ceiling: botLeadCeiling(effectiveApprovalMode(await configStore.getSettings(), true)),
      };
    }
    if (!meta?.workspaceId) throw new Error("This chat has no workspace to start chats in.");
    const policy = await currentWorkspaceApproval(configStore, meta.workspaceId);
    if (!policy) throw new Error("This chat's workspace is gone.");
    return { workspaceId: meta.workspaceId, title: meta.title, ceiling: approvalCeilingOf(policy) };
  },
  place: (lead, workspaceId) =>
    botStartPlace(
      {
        getWorkspace: (id) => configStore.getWorkspace(id),
        workspacePolicy: (id) => currentWorkspaceApproval(configStore, id),
        // The person's list for this Bot, in its Profile (docs/bots-start-chats.md).
        allowed: async (botId, workspace) =>
          (await import("../bot-workspace-chats/tool-main.js")).botMayStartChatsIn(
            botId,
            workspace,
          ),
      },
      lead,
      workspaceId,
    ),
  answerIn: async () => `Aiden on ${await (await remote()).aidenHostDisplayName()}`,
  discardWorktree: async (workspaceId) => {
    const { workspaceWorktreeApplicationService } =
      await import("../workspace-worktree-application-service-main.js");
    // Main itself removes it: no window or device owns this operation, so nothing invalidates it.
    await workspaceWorktreeApplicationService.remove(
      { isDestroyed: () => false, onInvalidated: () => () => undefined },
      workspaceId,
      undefined,
      { force: false },
    );
  },
  onRunEnded: (event) => void childChatCompletions.runEnded(event),
  onChanged: (leadChatId) => childChatsChanged(leadChatId),
});

/** Tells the desktop a lead's started chats changed: `{leadChatId}`. */
export function childChatsChanged(leadChatId: string): void {
  ipcMain.broadcast("chats:child-chats-changed", { leadChatId });
}

/** The person wrote in a started chat: it is theirs now. */
export async function personTookOverStartedChat(chatId: string): Promise<void> {
  await markPersonTookOver(chatId);
  childChats.personTookOver(chatId);
  const lead = chatLinks.get(chatId)?.leadChatId;
  if (lead) childChatsChanged(lead);
}

/**
 * The person pressed Stop in a chat. If it leads started chats, their running
 * turns stop too (except chats the person took over), and their endings stop
 * waking it until the person next sends there.
 */
export async function leadChatStopped(chatId: string): Promise<void> {
  await chatLinks.restore();
  if (chatLinks.childrenOf(chatId).length === 0) return;
  childChatCompletions.quietLead(chatId);
  await childChats.stopAll(chatId);
}

/** The person sent in a chat: endings of the chats it started may wake it again. */
export function leadChatResumed(chatId: string): void {
  childChatCompletions.resumeLead(chatId);
}

/** The Bot's own conversations that lead chats it started. */
async function botLeadChats(botId: string): Promise<string[]> {
  await chatLinks.restore();
  return [
    ...new Set(
      chatLinks
        .all()
        .filter((link) => link.leadBotId === botId)
        .map((link) => link.leadChatId),
    ),
  ];
}

/**
 * The person stopped or paused a Bot: the chats it started stop too (except
 * ones the person took over), and their endings aren't reported to it.
 */
export async function botStopped(botId: string): Promise<void> {
  for (const leadChatId of await botLeadChats(botId)) await leadChatStopped(leadChatId);
}

/** Every chat this Bot started, newest first, for its Profile. */
export async function botStartedChats(botId: string) {
  const views = (
    await Promise.all((await botLeadChats(botId)).map((leadChatId) => childChats.list(leadChatId)))
  ).flat();
  const created = new Map(chatLinks.all().map((link) => [link.childChatId, link.createdAt]));
  return views.sort((a, b) => (created.get(b.chatId) ?? 0) - (created.get(a.chatId) ?? 0));
}

/** The person's Stop on one chat a Bot started. */
export async function stopBotStartedChat(botId: string, chatId: string) {
  await chatLinks.restore();
  const link = chatLinks.get(chatId);
  if (link?.leadBotId !== botId) throw new Error("This Bot didn't start that chat.");
  const outcome = await childChats.stop(link.leadChatId, chatId);
  childChatsChanged(link.leadChatId);
  return outcome;
}

/**
 * A deleted Bot's chats stop; the chats stay. Their links stay too, so each
 * keeps the approval ceiling it started with (a lost link would drop it to
 * Ask with no Mac grants), and nothing can lead them any more: the Bot's
 * conversation is gone, and an ending owed to it is let go.
 */
export async function stopDeletedBotChats(botId: string): Promise<void> {
  let failure: unknown;
  for (const leadChatId of await botLeadChats(botId)) {
    // A stop that fails fails the delete step, so the pending delete stays and
    // is retried rather than finishing while a chat may still run.
    await childChats.stopAll(leadChatId, { strict: true }).catch((error: unknown) => {
      failure ??= error;
    });
    childChatsChanged(leadChatId);
  }
  if (failure !== undefined) throw failure;
}

/** A deleted chat's links go with it. */
export async function deleteChatLinks(chatId: string): Promise<void> {
  await chatLinks.restore();
  await chatLinks.deleteChat(chatId);
}
