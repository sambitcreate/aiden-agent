import { createBotPendingChangeCleanupHandlers } from "./bot-pending-changes.js";
import { createBotAccessRequestHandlers } from "./bot-access-requests.js";
import { createBotPlanHandlers } from "./bot-plans.js";
import { createBotApprovalDecisionHandlers } from "./bot-approvals.js";
import { botPlans } from "../services/bot-plans/plans-main.js";
import { answerBotAccessRequest } from "../services/bot-runtime/bot-access-requests-main.js";
import { publicBotApprovalPrompt } from "../services/bot-runtime/bot-approvals.js";
import { BrowserWindow, createTrustedIpc, ipcMain, logger, powerMonitor } from "../platform.js";
import { showItemInFolderWithFallback } from "../services/reveal-in-folder.js";
import { setBotChatInFrontProbe } from "../services/bot-delivery/in-front.js";
import { botApplicationService } from "../services/bot-application-service-main.js";
import { BOT_DESKTOP_AUDIENCE_ID } from "../services/bot-runtime-authority-main.js";
import { rendererDocumentOwner } from "../services/renderer-document-owner.js";
import { createBotAccessHandlers } from "./bot-access.js";
import { botLoadRendererError } from "./bot-renderer-errors.js";
import { createMainBotAvatarApplicationAdapter } from "../services/bot-avatar-store-main.js";
import { projectBotAvatarForRenderer } from "../services/bot-avatar-renderer-projection.js";
import {
  botLiveProjection,
  botSessionRuntime,
  dismissBotConnection,
  grantBotConnection,
} from "../services/bot-runtime/bot-session-main.js";
import { botStarter } from "../services/bot-runtime/bot-starter-main.js";
import { stopWithIntents } from "../services/bot-runtime/bot-turn-intents.js";
import { botTurnIntents } from "../services/bot-runtime/bot-turn-intents-main.js";
import {
  parseAidenRemoteBotAvatarUploadRequest,
  type AidenRemoteBotAvatarUploadRequest,
} from "../services/aiden-remote-protocol.js";
import { createBotLiveHandlers, isBotChatInFront } from "./bot-live.js";
import { botBubbleOpenBotId } from "../services/bot-bubbles/bot-bubbles-main.js";
import {
  botBubbleOverlayAccess,
  botBubbleOverlayDrawsBot,
  isBotBubbleOverlayWebContents,
} from "../windows/bot-bubbles-window.js";
import { createBotPauseHandlers } from "./bot-pause.js";
import { createBotQuestionHandlers } from "./bot-questions.js";
import { createBotHandoffHandlers } from "./bot-handoffs.js";
import { createBotIssueHandlers } from "./bot-issues.js";
import { createBotHealthHandlers } from "./bot-health.js";
import { createBotConnectorWatchHandlers } from "./bot-connector-watches.js";
import { createBotRoutineModelHandlers } from "./bot-routine-models.js";
import { createBotPeerHandlers } from "./bot-peers.js";
import { createBotOpenWorkHandlers } from "./bot-open-work.js";
import { createBotEventRoutineHandlers } from "./bot-event-routines.js";
import { createBotLearningHandlers } from "./bot-learning.js";
import { botHealthReports } from "../services/bot-health/health-main.js";
import { botExistsIn, createBotMemoryHandlers } from "./bot-memory.js";
import { createBotRuleHandlers } from "./bot-rules.js";
import { botRules } from "../services/bot-rules/store-main.js";
import { botMemoryService } from "../services/bot-memory/bot-memory-main.js";
import { createBotBrowserHandlers } from "./bot-browser.js";
import { createBotFileHandlers } from "./bot-files.js";
import {
  listWorkspaceFiles,
  readWorkspaceFile,
  readWorkspaceImage,
  resolveWorkspaceFileForReveal,
} from "../services/workspace-files.js";
import { botQuestions } from "../services/bot-runtime/bot-questions-main.js";
import { botHandoffs } from "../services/bot-runtime/bot-handoffs-main.js";
import { botIssues } from "../services/bot-issues/service-main.js";
import { botBrowserWorkspace } from "../services/bot-runtime/bot-browser-main.js";
import { openBotHandoffById } from "../services/bot-runtime/bot-handoff-open-main.js";
import { botApprovals } from "../services/bot-runtime/bot-approvals-main.js";
import {
  parseConnectionPluginId,
  parseBotId,
  parseBotSend,
  parseBotSessionAction,
  parseBotUpdate,
  parseBotWithdraw,
  parseBotSettingsChangeResponse,
} from "./bot-params.js";
import { singleArg, tupleArgs } from "../trusted-ipc-core.js";
import { BOT_IPC_GROUP } from "./bot-lazy-groups.js";
import { bindTrustedIpcGroup } from "./define-ipc-group.js";

/** Remote Access is loaded on first use so the bots IPC group stays light on a cold launch. */
async function desktopInstanceId(): Promise<string> {
  const { getAidenRemoteRuntime } = await import("../services/aiden-remote-service-main.js");
  return (await (await getAidenRemoteRuntime()).state.snapshot()).instanceId;
}

async function desktopAvatarAdapter() {
  const instanceId = await desktopInstanceId();
  return createMainBotAvatarApplicationAdapter(instanceId);
}

/** Choose photo: replaces the Bot's one canonical photo (the same store the phones use). */
async function setBotPhoto(
  botId: string,
  upload: AidenRemoteBotAvatarUploadRequest,
): Promise<void> {
  const avatar = await desktopAvatarAdapter();
  await botApplicationService.withBotMutation(botId, async () => {
    const bot = await botApplicationService.get(botId);
    if (!bot) throw new Error("This Bot no longer exists.");
    const current = await avatar.view(botId, bot.avatar);
    await avatar.put(
      {
        botId,
        expectedAssetRevision: current.asset?.assetRevision ?? null,
        operationId: `avatarop_desktop_${crypto.randomUUID().split("-").join("")}`,
      },
      upload,
    );
  });
}

/** Remove photo: back to the Bot's character. */
async function removeBotPhoto(botId: string): Promise<void> {
  const avatar = await desktopAvatarAdapter();
  await botApplicationService.withBotMutation(botId, async () => {
    const bot = await botApplicationService.get(botId);
    if (!bot) throw new Error("This Bot no longer exists.");
    const current = await avatar.view(botId, bot.avatar);
    if (!current.asset) return;
    await avatar.delete({
      botId,
      expectedAssetRevision: current.asset.assetRevision,
      operationId: `avatarop_desktop_${crypto.randomUUID().split("-").join("")}`,
    });
  });
}

/** Idle this long and the person counts as away, even with a Bot's chat focused. */
const BOT_CHAT_AWAY_IDLE_SECONDS = 120;

function decodeSkillProposalResponse(input: unknown): {
  botId: string;
  proposalId: string;
  decision: "add" | "dismiss";
} {
  if (!input || typeof input !== "object" || Array.isArray(input))
    throw new Error("Invalid skill response.");
  const fields = input as Record<string, unknown>;
  if (
    Object.keys(fields).some((key) => key !== "botId" && key !== "proposalId" && key !== "decision")
  )
    throw new Error("Invalid skill response.");
  if (fields.decision !== "add" && fields.decision !== "dismiss")
    throw new Error("Invalid skill response.");
  if (typeof fields.proposalId !== "string" || !/^[0-9a-f-]{36}$/iu.test(fields.proposalId))
    throw new Error("Invalid skill response.");
  return {
    botId: parseBotId(fields.botId),
    proposalId: fields.proposalId,
    decision: fields.decision,
  };
}

export function registerBotHandlers(): void {
  // A bubble overlay may reach only the Bots it has heads for; other windows are
  // validated by the centralized trusted IPC registrar's active main-window policy.
  const registrar = createTrustedIpc({
    bubbleOverlay: botBubbleOverlayAccess(
      (waitId) => botApprovals.pending().find((prompt) => prompt.waitId === waitId)?.botId ?? null,
    ),
  });
  const desktopAudienceId = BOT_DESKTOP_AUDIENCE_ID;
  const botLive = createBotLiveHandlers<Electron.IpcMainInvokeEvent>({
    owner: (event) => {
      const owner = rendererDocumentOwner(
        event,
        () => new Error("Bot chats require the active application document."),
      );
      return {
        key: `${owner.id}:${owner.documentId}`,
        isDestroyed: owner.isDestroyed,
        onInvalidated: owner.onInvalidated,
        send: (channel, payload) => owner.send(channel, payload),
        // Focused, on screen, and someone used the Mac in the last two minutes.
        // A bubble overlay counts only for the Bot whose mini chat is open.
        inFront: (botId) => {
          const focused = BrowserWindow.getFocusedWindow();
          if (!focused || focused.isDestroyed()) return false;
          return isBotChatInFront(botId, {
            focusedWebContentsId: focused.webContents.id,
            ownerWebContentsId: owner.id,
            visible: focused.isVisible(),
            minimized: focused.isMinimized(),
            idleState: powerMonitor.getSystemIdleState(BOT_CHAT_AWAY_IDLE_SECONDS),
            isBubbleOverlay: isBotBubbleOverlayWebContents(owner.id),
            openBubbleBotId: botBubbleOpenBotId(),
          });
        },
        // An overlay follows a Bot only while its head is on that overlay's display.
        mayFollow: (botId) =>
          !isBotBubbleOverlayWebContents(owner.id) || botBubbleOverlayDrawsBot(owner.id, botId),
      };
    },
    projection: botLiveProjection,
    parseBotId,
  });
  // A Bot message that arrives while its chat is in front of the person pings nothing.
  setBotChatInFrontProbe((botId) => botLive.shownInFront(botId));

  const learning = () => import("../services/bot-learning/learning-main.js");
  // The Bot store answers null for a Bot it doesn't have.
  const botExists = botExistsIn(botApplicationService);
  const decodeBotId = singleArg(parseBotId);

  bindTrustedIpcGroup(BOT_IPC_GROUP, registrar, {
    ...createBotAccessHandlers<Electron.IpcMainInvokeEvent>({
      service: botApplicationService,
      desktopAudienceId,
      documentOwner: (event) =>
        rendererDocumentOwner(
          event,
          () => new Error("Bot access notice requires the active application document."),
        ),
      starter: () => botStarter(),
      warn: (message, error) => logger.warn("bots", message, error),
    }),
    "bots:get": {
      decode: decodeBotId,
      handle: async (_event, botId) => {
        try {
          return await botApplicationService.get(botId);
        } catch (error) {
          throw botLoadRendererError(error);
        }
      },
    },
    "bots:getCanonicalPhoto": {
      decode: decodeBotId,
      handle: async (_event, botId) => {
        const instanceId = await desktopInstanceId();
        return projectBotAvatarForRenderer(botId, {
          bots: botApplicationService,
          avatar: createMainBotAvatarApplicationAdapter(instanceId),
        });
      },
    },
    "bots:sessionState": {
      decode: decodeBotId,
      handle: async (_event, botId) => (await botSessionRuntime()).state(botId),
    },
    "bots:send": {
      decode: singleArg(parseBotSend),
      handle: async (_event, { botId, ...message }) =>
        (await botSessionRuntime()).send(botId, message),
    },
    "bots:resume": {
      decode: singleArg((input) => parseBotSessionAction(input, "resume")),
      handle: async (
        _event,
        { botId, requestId, acknowledgeUnknownCost, expectedSubmissionId, expectedCostReceiptId },
      ) =>
        (await botSessionRuntime()).resume(botId, requestId, {
          acknowledgeUnknownCost,
          expectedSubmissionId,
          expectedCostReceiptId,
        }),
    },
    "bots:dismiss": {
      decode: singleArg((input) => parseBotSessionAction(input, "dismiss")),
      handle: async (_event, { botId, requestId }) =>
        (await botSessionRuntime()).dismiss(botId, requestId),
    },
    // Pause / Resume (plan §7): the pause is the Mac's, and survives a restart.
    ...createBotPauseHandlers<Electron.IpcMainInvokeEvent>({
      runtime: botSessionRuntime,
      getBot: (botId) => botApplicationService.get(botId),
    }),
    "bots:withdraw": {
      decode: singleArg(parseBotWithdraw),
      handle: async (_event, { botId, submissionId }) =>
        (await botSessionRuntime()).withdraw(botId, submissionId),
    },
    "bots:stop": {
      decode: decodeBotId,
      handle: async (_event, botId) =>
        // "Stopping" in every open chat, on the Mac and on phones; taken back if the Stop fails.
        stopWithIntents(botTurnIntents, botId, async () => (await botSessionRuntime()).stop(botId)),
    },
    // Templates: which ones already made a Bot, so their detail offers Open.
    "bots:presetBots": {
      handle: async () => botStarter().presetBots(),
    },
    "bots:introduce": {
      decode: decodeBotId,
      // The create flow's one-time self-intro; deduped per Bot by the runtime.
      handle: async (_event, botId) => botStarter().introduce(botId),
    },
    "bots:connections:grant": {
      decode: tupleArgs(parseBotId, parseConnectionPluginId),
      handle: async (_event, botId, pluginId) => {
        await grantBotConnection(botId, pluginId);
      },
    },
    "bots:connections:dismiss": {
      decode: tupleArgs(parseBotId, parseConnectionPluginId),
      handle: async (_event, botId, pluginId) => {
        await dismissBotConnection(botId, pluginId);
      },
    },
    "bots:photo:set": {
      decode: tupleArgs(parseBotId, parseAidenRemoteBotAvatarUploadRequest),
      handle: async (_event, botId, upload) => {
        await setBotPhoto(botId, upload);
        ipcMain.broadcast("bots:changed", { botId });
      },
    },
    "bots:photo:remove": {
      decode: decodeBotId,
      handle: async (_event, botId) => {
        await removeBotPhoto(botId);
        ipcMain.broadcast("bots:changed", { botId });
      },
    },
    ...botLive.handlers,
    // Bot tool approvals: any desktop window may answer; the first answer wins.
    ...createBotApprovalDecisionHandlers<Electron.IpcMainInvokeEvent>({
      approvals: botApprovals,
    }),
    "bots:pendingApprovals": {
      decode: decodeBotId,
      handle: async (_event, botId) => botApprovals.pending(botId).map(publicBotApprovalPrompt),
    },
    // Bot quick-reply questions: any desktop window may answer; the first answer wins.
    ...createBotQuestionHandlers<Electron.IpcMainInvokeEvent>({
      questions: botQuestions,
    }),
    // Access decisions go through the host authorizer; no renderer grants access.
    ...createBotAccessRequestHandlers<Electron.IpcMainInvokeEvent>({
      answer: answerBotAccessRequest,
    }),
    ...createBotPlanHandlers<Electron.IpcMainInvokeEvent>({
      plans: botPlans,
    }),
    // Bot hand-off cards: any desktop window may answer; the first answer wins. Open needs the app's own document.
    ...createBotHandoffHandlers<Electron.IpcMainInvokeEvent>({
      handoffs: botHandoffs,
      open: async (botId, waitId, event) => {
        const owner = rendererDocumentOwner(
          event,
          () => new Error("Opening a hand-off requires the active application document."),
        );
        // A link opens in the Bot's own browser, shown in this window.
        return openBotHandoffById(botId, waitId, "desktop", owner);
      },
    }),
    // "Needs you" issues: the card's actions and the Bot's open list.
    ...createBotIssueHandlers<Electron.IpcMainInvokeEvent>({
      issues: botIssues,
    }),
    ...createBotConnectorWatchHandlers<Electron.IpcMainInvokeEvent>({
      owner: (event) =>
        rendererDocumentOwner(
          event,
          () => new Error("This watch request came from an inactive renderer."),
        ),
      service: async () =>
        (await import("../services/bot-routine-events/sources-main.js")).botConnectorWatches,
    }),
    ...createBotOpenWorkHandlers<Electron.IpcMainInvokeEvent>({
      owner: (event) =>
        rendererDocumentOwner(
          event,
          () => new Error("This Open work request came from an inactive application document."),
        ),
      service: async () => (await import("../services/bot-open-work/service-main.js")).botOpenWork,
    }),
    ...createBotPendingChangeCleanupHandlers<Electron.IpcMainInvokeEvent>({
      owner: (event) =>
        rendererDocumentOwner(
          event,
          () => new Error("Saved changes belong to the active application document."),
        ),
      initialize: () => botApplicationService.initialize(),
      storedIds: async () => (await import("../services/bot-store.js")).botStore.storedIds(),
      absentAuthorities: async (ids) =>
        (
          await import("../services/bot-capability-services-main.js")
        ).botCapabilityStore.absentBotAuthorities(ids),
    }),
    ...createBotRoutineModelHandlers<Electron.IpcMainInvokeEvent>({
      owner: (event) =>
        rendererDocumentOwner(
          event,
          () => new Error("This model request came from an inactive application document."),
        ),
      service: async () => ({
        ...(await import("../services/bot-routine-models-main.js")).botRoutineModels,
        resumeStatus: async (botId: string) =>
          (await botSessionRuntime()).executionResumeStatus(botId),
      }),
    }),
    ...createBotPeerHandlers<Electron.IpcMainInvokeEvent>({
      owner: (event) =>
        rendererDocumentOwner(
          event,
          () => new Error("This Bot messaging request came from an inactive application document."),
        ),
      service: async () => (await import("../services/bot-peers/service-main.js")).botPeers,
    }),
    // Profile → When something happens: event routines and their links.
    ...createBotEventRoutineHandlers<Electron.IpcMainInvokeEvent>({
      store: {
        list: async (botId) =>
          (await import("../services/bot-routine-events/sources-main.js")).botEventRoutines
            .list(botId)
            .then((rows) => rows.filter((row) => !row.connector)),
        create: async (botId, input) =>
          (await import("../services/bot-routine-events/sources-main.js")).botEventRoutines.create(
            botId,
            input,
          ),
        update: async (botId, id, input) =>
          (await import("../services/bot-routine-events/sources-main.js")).botEventRoutines.update(
            botId,
            id,
            input,
          ),
        remove: async (botId, id) => {
          const sources = await import("../services/bot-routine-events/sources-main.js");
          const removed = await sources.botEventRoutines.remove(botId, id);
          if (removed) await sources.forgetBotEventRoutine(botId, id);
          return removed;
        },
        rotateToken: async (botId, id) =>
          (
            await import("../services/bot-routine-events/sources-main.js")
          ).botEventRoutines.rotateToken(botId, id),
      },
      linkFor: async (token) =>
        (await import("../services/bot-routine-events/sources-main.js")).botRoutineWebhookLink(
          token,
        ),
      changed: (botId) => {
        void import("../services/bot-routine-events/sources-main.js").then(
          ({ botEventRoutinesChanged }) => botEventRoutinesChanged(botId),
        );
      },
    }),
    // Skill cards: Add writes and approves the exact content; Not now leaves it unused.
    "bots:skillProposals:respond": {
      decode: singleArg(decodeSkillProposalResponse),
      handle: async (_event, { botId, proposalId, decision }) => {
        const { botSkillProposals } =
          await import("../services/bot-skills/skill-proposals-main.js");
        return botSkillProposals.respond({ botId, proposalId, decision });
      },
    },
    // Settings from chat (§4.6): Undo a receipt, or Apply / Edit / Dismiss a held change.
    "bots:settingsChanges:respond": {
      decode: singleArg(parseBotSettingsChangeResponse),
      handle: async (_event, { botId, changeId, decision }) => {
        const { botSettingsChanges } =
          await import("../services/bot-settings-changes/service-main.js");
        return botSettingsChanges.respond(botId, changeId, decision);
      },
    },
    // Profile → What I've learned, and the chat's lesson cards and Undo lines.
    ...createBotLearningHandlers<Electron.IpcMainInvokeEvent>({
      overview: async (botId) => (await learning()).botLearningOverview(botId),
      undo: async (botId, changeId) => (await learning()).undoBotLearning(botId, changeId),
      undoLesson: async (botId, lessonId) => {
        await (await learning()).removeLesson(botId, lessonId);
      },
      respondLesson: async (botId, lessonId, decision) =>
        (await learning()).respondToLesson(botId, lessonId, decision),
      removeLesson: async (botId, lessonId) => {
        await (await learning()).removeLesson(botId, lessonId);
      },
    }),
    // Profile → Health: the newest check, and Check now.
    ...createBotHealthHandlers<Electron.IpcMainInvokeEvent>({
      report: (botId) => botHealthReports.get(botId),
      check: async (botId) =>
        (await import("../services/bot-health/health-main.js")).checkBotHealth(botId, "manual"),
    }),
    // Profile → Memory: view, edit, delete and erase what the Bot remembers.
    ...createBotMemoryHandlers<Electron.IpcMainInvokeEvent>({
      memory: botMemoryService,
      botExists,
    }),
    // Profile → Rules: what the Bot must ask about or hand to the person.
    ...createBotRuleHandlers<Electron.IpcMainInvokeEvent>({
      rules: botRules,
      botExists,
    }),
    // Read-only Files: the Bot's own folder.
    ...createBotFileHandlers<Electron.IpcMainInvokeEvent>({
      homePath: async (botId) =>
        (await botApplicationService.resolveManagedWorkspace(botId)).homePath,
      list: listWorkspaceFiles,
      read: readWorkspaceFile,
      readImage: readWorkspaceImage,
      reveal: async (root, relative, signal) => {
        await showItemInFolderWithFallback(
          await resolveWorkspaceFileForReveal(root, relative, signal),
        );
      },
    }),
    // The Bot's own browser, watched and driven in its panel's Browser tab.
    ...createBotBrowserHandlers<Electron.IpcMainInvokeEvent>({
      workspace: botBrowserWorkspace,
    }),
    "bots:delete": {
      decode: decodeBotId,
      handle: async (_event, botId) => {
        await (await botSessionRuntime()).deleteBot(botId);
      },
    },
    "bots:update": {
      decode: singleArg(parseBotUpdate),
      handle: async (_event, input) => {
        const updated = await botApplicationService.updateBot(input);
        // Turning "Let <Bot> set its own wake-ups" off also cancels the ones still pending.
        if (input.selfWakeUps === false) {
          const { botWakeUps } = await import("../services/bot-wake-ups/wake-ups-main.js");
          await botWakeUps.cancelAll(updated.id);
        }
        return updated;
      },
    },
  });
}
