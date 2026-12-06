import { invoke, onNotification } from "./ipc-bridge";
import { createBotPeerApi } from "./bot-peers-api";
import { parseStartedChatViews, type StartedChatView } from "../shared/child-chats";
import { parseBotRoutineModelDirectory } from "../shared/bot-routine-model-directory";
import {
  parseBotChatPlacesView,
  type BotChatPlace,
  type BotChatPlacesView,
} from "../shared/bot-workspace-chats";
import { parseBotExecutionResumeStatus } from "../shared/bot-execution-resume";
import {
  parseBotRoutineModelSettings,
  parseBotRoutineModelCatalog,
  parseBotRoutineModelResult,
  parseBotRoutineModelRuns,
  type BotRoutineModelSave,
  type BotRoutineThinkingLevel,
} from "../shared/bot-routine-models";
import { BOT_CONNECTOR_WATCH_CHANNELS as watchChannels } from "../shared/bot-connector-watches";
import type * as ConnectorWatch from "../shared/bot-connector-watches";
import {
  BOT_OPEN_WORK_CHANNELS as openWorkChannels,
  parseBotOpenWorkSnapshot,
  parseBotOpenWorkResult,
  parseBotOpenWorkEvidence,
  type BotOpenWorkMutation,
} from "../shared/bot-open-work";
import { BOT_PLAN_CHANNELS, type BotPlanDecision } from "../shared/bot-plans.js";
import {
  BOT_COMPUTER_CHANNELS,
  BOT_COMPUTERS_CHANGED_CHANNEL,
  parseBotComputerPointer,
  parseBotComputerStatus,
  parseBotComputersStatus,
  parseBotComputerViewerGrant,
  parseBotComputerVmStatus,
  type BotComputerAssignTarget,
  type BotComputerPointer,
  type BotComputersSettings,
  type BotComputersStatus,
  type BotComputerStatus,
  type BotComputerViewerGrant,
  type BotComputerVmStatus,
} from "../shared/bot-computers.js";
import type { BotSessionState } from "../../main/services/bot-runtime/bot-session-service";
import type {
  BotCreateInput,
  BotDefinition,
  BotRendererCanonicalPhoto,
  BotUpdateInput,
} from "../shared/bots";
import type {
  BotAccessUpdate,
  BotAccessView,
  BotCapabilityCatalog,
  BotNoticeAcknowledgement,
  BotNoticeStatus,
} from "../shared/bot-capabilities";
import type {
  AssistantLiveRendererEvent,
  AssistantLiveSnapshot,
  AssistantLiveStartIntent,
  LiveDisplaySources,
} from "../shared/assistant-live";

/** Bot access plus its current model selection, mirrored from the bot detail. */
export interface BotAccessState {
  access: BotAccessView;
  modelSelection?: { providerId: string; modelId: string };
  visionModelSelection?: { providerId: string; modelId: string };
  /** Full Access Web Search grant; always false for Custom access. */
  webSearchEnabled?: boolean;
}

export const assistantLiveApi = {
  status: () => invoke<AssistantLiveSnapshot>("assistant-live:status"),
  authorizeComputerUse: () => invoke<string | null>("assistant-live:authorize-computer-use", {}),
  start: (intent: AssistantLiveStartIntent) =>
    invoke<AssistantLiveSnapshot>("assistant-live:start", intent),
  stop: () => invoke<AssistantLiveSnapshot>("assistant-live:stop", {}),
  sendAudio: (sessionId: string, pcm: Uint8Array) =>
    invoke<boolean>("assistant-live:audio", { sessionId, pcm }),
  displaySources: () => invoke<LiveDisplaySources>("assistant-live:display-sources", {}),
  bindDisplay: (sourceId?: string) =>
    invoke<string | null>("assistant-live:display-bind", sourceId ? { sourceId } : {}),
  releaseDisplay: (bindingId: string) =>
    invoke<boolean>("assistant-live:display-release", { bindingId }),
  sendFrame: (sessionId: string, frame: Uint8Array) =>
    invoke<boolean>("assistant-live:frame", { sessionId, frame }),
  toolResult: (sessionId: string, requestId: string, response: Record<string, unknown>) =>
    invoke<boolean>("assistant-live:tool-result", { sessionId, requestId, response }),
  note: (sessionId: string, text: string, options?: { awaitDelivery?: boolean }) =>
    invoke<boolean>(
      "assistant-live:note",
      options?.awaitDelivery ? { sessionId, text, awaitDelivery: true } : { sessionId, text },
    ),
  onEvent: (handler: (event: AssistantLiveRendererEvent) => void) =>
    onNotification<AssistantLiveRendererEvent>("assistant-live:event", handler),
};

async function botComputersStatus(channel: string): Promise<BotComputersStatus> {
  const status = parseBotComputersStatus(await invoke<unknown>(channel));
  if (!status) throw new Error("Aiden returned an invalid Bot computer status.");
  return status;
}

async function botComputer(channel: string, ...args: unknown[]): Promise<BotComputerStatus> {
  const computer = parseBotComputerStatus(await invoke<unknown>(channel, ...args));
  if (!computer) throw new Error("Aiden returned an invalid Bot computer.");
  return computer;
}

async function botComputerVm(channel: string, ...args: unknown[]): Promise<BotComputerVmStatus> {
  const vm = parseBotComputerVmStatus(await invoke<unknown>(channel, ...args));
  if (!vm) throw new Error("Aiden returned an invalid Linux computer.");
  return vm;
}

/** Settings → Computers & VMs → Bot computers and the profile's Computer section (Apple silicon only). */
export const botComputersApi = {
  status: () => botComputersStatus(BOT_COMPUTER_CHANNELS.status),
  setUp: () => botComputersStatus(BOT_COMPUTER_CHANNELS.setUp),
  cancelSetUp: () => invoke<void>(BOT_COMPUTER_CHANNELS.cancelSetUp),
  updateBase: () => botComputersStatus(BOT_COMPUTER_CHANNELS.updateBase),
  removeEverything: () => botComputersStatus(BOT_COMPUTER_CHANNELS.removeEverything),
  updateSettings: (patch: Partial<BotComputersSettings>) =>
    invoke<BotComputersSettings>(BOT_COMPUTER_CHANNELS.updateSettings, patch),
  dismissMigrationNotice: () => botComputersStatus(BOT_COMPUTER_CHANNELS.dismissMigrationNotice),
  give: (botId: string) => botComputer(BOT_COMPUTER_CHANNELS.give, botId),
  reset: (botId: string, options?: { force?: boolean }) =>
    botComputer(BOT_COMPUTER_CHANNELS.reset, botId, ...(options === undefined ? [] : [options])),
  remove: (botId: string) => invoke<void>(BOT_COMPUTER_CHANNELS.remove, botId),
  stop: (botId: string) => invoke<void>(BOT_COMPUTER_CHANNELS.stop, botId),
  assignComputer: (botId: string, target: BotComputerAssignTarget) =>
    botComputer(BOT_COMPUTER_CHANNELS.assignComputer, botId, target),
  createComputer: (name?: string) =>
    botComputerVm(BOT_COMPUTER_CHANNELS.createComputer, ...(name === undefined ? [] : [name])),
  renameComputer: (computerId: string, name: string) =>
    botComputerVm(BOT_COMPUTER_CHANNELS.renameComputer, computerId, name),
  deleteComputer: (computerId: string, options?: { force?: boolean }) =>
    invoke<void>(BOT_COMPUTER_CHANNELS.deleteComputer, computerId, options),
  resetComputer: (computerId: string, options?: { force?: boolean }) =>
    botComputerVm(
      BOT_COMPUTER_CHANNELS.resetComputer,
      computerId,
      ...(options === undefined ? [] : [options]),
    ),
  /** The Computer tab's stream target. `start` boots a stopped computer; only a person's switch to the tab passes it. */
  viewerGrant: async (
    botId: string,
    options: { start: boolean },
  ): Promise<BotComputerViewerGrant> => {
    const grant = parseBotComputerViewerGrant(
      await invoke<unknown>(BOT_COMPUTER_CHANNELS.viewerGrant, botId, options),
    );
    if (!grant) throw new Error("Aiden returned an invalid viewer grant.");
    return grant;
  },
  takeOver: (botId: string) => botComputer(BOT_COMPUTER_CHANNELS.takeOver, botId),
  giveBack: (botId: string) => botComputer(BOT_COMPUTER_CHANNELS.giveBack, botId),
  pointer: async (botId: string): Promise<BotComputerPointer | null> =>
    parseBotComputerPointer(await invoke<unknown>(BOT_COMPUTER_CHANNELS.pointer, botId)),
  onChanged: (handler: (status: BotComputersStatus) => void) =>
    onNotification<unknown>(BOT_COMPUTERS_CHANGED_CHANNEL, (payload) => {
      const status = parseBotComputersStatus(payload);
      if (status) handler(status);
    }),
};

export const botsApi = {
  // Profile → Permissions → Start chats in workspaces (docs/bots-start-chats.md).
  chatPlaces: async (botId: string): Promise<BotChatPlacesView> =>
    parseBotChatPlacesView(await invoke<unknown>("bots:chatPlaces", botId)),
  setChatPlaces: async (botId: string, places: BotChatPlace[]): Promise<BotChatPlacesView> =>
    parseBotChatPlacesView(await invoke<unknown>("bots:setChatPlaces", { botId, places })),
  startedChats: async (botId: string): Promise<StartedChatView[]> =>
    parseStartedChatViews(await invoke<unknown>("bots:startedChats", botId)),
  stopStartedChat: (botId: string, chatId: string) =>
    invoke<unknown>("bots:stopStartedChat", { botId, chatId }),
  /** This Mac's Bot Full access notice: unanswered, accepted, or a choice to review access first. */
  getAccessNotice: () => invoke<BotNoticeStatus>("bots:getAccessNotice"),
  acknowledgeAccessNotice: (acknowledgement: BotNoticeAcknowledgement) =>
    invoke<BotNoticeStatus>("bots:acknowledgeAccessNotice", acknowledgement),
  /** Accepts Full access unless the person chose to review it first, in one step in main. */
  acceptFirstBotAccess: (acknowledgement: BotNoticeAcknowledgement) =>
    invoke<BotNoticeStatus>("bots:acceptFirstBotAccess", acknowledgement),
  list: (includeArchived = false) => invoke<BotDefinition[]>("bots:list", includeArchived),
  get: (id: string) => invoke<BotDefinition | null>("bots:get", id),
  getCanonicalPhoto: (id: string) =>
    invoke<BotRendererCanonicalPhoto | null>("bots:getCanonicalPhoto", id),
  create: (input: { bot: BotCreateInput; access: BotAccessUpdate }) =>
    invoke<BotDefinition>("bots:create", input),
  update: (input: BotUpdateInput) => invoke<BotDefinition>("bots:update", input),
  getCapabilityCatalog: (botId?: string) =>
    invoke<BotCapabilityCatalog>("bots:getCapabilityCatalog", botId),
  /** The thinking levels one catalog model supports; null when unknown. */
  getModelThinkingLevels: (input: { botId?: string; providerId: string; modelId: string }) =>
    invoke<BotRoutineThinkingLevel[] | null>("bots:getModelThinkingLevels", input),
  getBotAccess: (id: string) => invoke<BotAccessState | null>("bots:getBotAccess", id),
  updateBotAccess: (input: { botId: string; expectedRevision: string; access: BotAccessUpdate }) =>
    invoke<BotAccessView>("bots:updateBotAccess", input),
  /** Permanently erases the Bot: chat, memory, routines, files, photo, Telegram link. */
  delete: (botId: string) => invoke<void>("bots:delete", botId),
  sessionState: (botId: string) => invoke<BotSessionState>("bots:sessionState", botId),
  /** Send to the Bot's one conversation. `requestId` is a fresh UUID per send, so a retry never doubles it. */
  send: (input: {
    botId: string;
    text: string;
    requestId: string;
    whenBusy?: "steer" | "followUp";
    attachments?: Array<{ type: "image"; mimeType: string; data: string }>;
  }) => invoke<{ submissionId: string; deduped: boolean }>("bots:send", input),
  resume: (
    botId: string,
    requestId: string,
    options?: {
      acknowledgeUnknownCost?: true;
      expectedSubmissionId?: string;
      expectedCostReceiptId?: string;
    },
  ) =>
    invoke<BotSessionState>("bots:resume", {
      botId,
      requestId,
      ...(options?.acknowledgeUnknownCost
        ? {
            acknowledgeUnknownCost: true,
            expectedSubmissionId: options.expectedSubmissionId,
            expectedCostReceiptId: options.expectedCostReceiptId,
          }
        : {}),
    }),
  dismiss: (botId: string, requestId: string) =>
    invoke<BotSessionState>("bots:dismiss", { botId, requestId }),
  /** Stop the reply that is running now. */
  stop: (botId: string) => invoke<BotSessionState>("bots:stop", botId),
  /** Pause the Bot (its turn, routines and replies) until `unpause`; the button reads Resume. */
  pause: (botId: string) => invoke<BotSessionState>("bots:pause", botId),
  /** Clear the pause. An interrupted turn then shows its Resume card again. */
  unpause: (botId: string) => invoke<BotSessionState>("bots:unpause", botId),
  /** Remove a queued message before its turn starts. */
  withdraw: (botId: string, submissionId: string) =>
    invoke<import("../../main/services/bot-runtime/bot-session-service").BotWithdrawResult>(
      "bots:withdraw",
      {
        botId,
        submissionId,
      },
    ),
  /** Answer a Bot tool approval by its wait id; the first answer wins. */
  approve: (waitId: string, decision: "allow" | "deny", scope?: "always") =>
    invoke<{ decided: boolean }>("bots:approve", {
      waitId,
      decision,
      ...(scope === undefined ? {} : { scope }),
    }),
  /**
   * Answer the Bot's A–E question by its wait id; `answered` is false once the
   * question is no longer waiting (answered elsewhere or withdrawn).
   */
  answerQuestion: (
    botId: string,
    waitId: string,
    answer: import("../shared/ask-user-question").AskUserQuestionResponseV1,
  ) => invoke<{ answered: boolean }>("bots:answerQuestion", { botId, waitId, answer }),
  /** Answer only the offered choice for this live authorization attempt. */
  answerAccessRequest: (
    botId: string,
    waitId: string,
    choice: import("../shared/bot-access-requests").BotAccessChoice,
  ) =>
    invoke<{ answered: boolean; savedForFuture?: true }>("bots:answerAccessRequest", {
      botId,
      waitId,
      choice,
    }),
  /** Answer or stop the exact plan shown by the host. */
  respondPlan: (input: { botId: string; planId: string; decision: BotPlanDecision }) =>
    invoke<{ result: "done" | "not_waiting" }>(BOT_PLAN_CHANNELS.respond, input),
  /**
   * Answer the Bot's hand-off card by its wait id with Done or Skip, and an
   * optional note; `answered` is false once the card is no longer waiting.
   */
  answerHandoff: (
    botId: string,
    waitId: string,
    outcome: import("../shared/bot-handoffs").BotHandoffOutcome,
    note?: string,
  ) =>
    invoke<{ answered: boolean }>("bots:answerHandoff", {
      botId,
      waitId,
      outcome,
      ...(note === undefined ? {} : { note }),
    }),
  /** Open on a hand-off card: its page in the Bot's browser or the system browser. */
  openHandoff: (botId: string, waitId: string) =>
    invoke<{ opened: import("../../main/services/bot-runtime/bot-handoff-open").BotHandoffOpened }>(
      "bots:openHandoff",
      {
        botId,
        waitId,
      },
    ),
  pendingApprovals: (botId: string) =>
    invoke<import("../../main/services/bot-runtime/bot-approvals").BotApprovalPrompt[]>(
      "bots:pendingApprovals",
      botId,
    ),
  onApproval: (
    handler: (
      prompt: import("../../main/services/bot-runtime/bot-approvals").BotApprovalPrompt,
    ) => void,
  ) => onNotification("bots:approval", handler),
  onApprovalSettled: (
    handler: (settled: { botId: string; waitId: string; outcome: string }) => void,
  ) => onNotification("bots:approval-settled", handler),
  liveSubscribe: (botId: string) =>
    invoke<import("../shared/bot-live").BotLiveSnapshot>("bots:live:subscribe", botId),
  liveUnsubscribe: (botId: string) => invoke<void>("bots:live:unsubscribe", botId),
  liveSummary: (botId: string) =>
    invoke<import("../shared/bot-live").BotLiveSummary>("bots:live:summary", botId),
  onLiveEvent: (handler: (event: import("../shared/bot-live").BotLiveEvent) => void) =>
    onNotification<import("../shared/bot-live").BotLiveEvent>("bots:live:event", handler),
  /** Start Chat on a starter Bot: the same Bot every time; only the first call reports `created`. */
  /** A Template's Create bot; `version` is the template version on screen, and another version is refused. */
  createFromPreset: (input: { presetId: string; version?: number; access?: BotAccessUpdate }) =>
    invoke<{ bot: BotDefinition; created: boolean }>("bots:createFromPreset", input),
  /** Template id → the Bot it already made, so Templates offers Open. */
  presetBots: () => invoke<Record<string, string>>("bots:presetBots"),
  /** The one-time self-intro of a Bot made with the create flow. */
  introduce: (botId: string) => invoke<boolean>("bots:introduce", botId),
  /** Read-only Files: the Bot's own folder. */
  files: {
    list: (botId: string) => invoke<import("./types").WorkspaceFileIndex>("bots:files:list", botId),
    read: (botId: string, path: string) =>
      invoke<import("./types").WorkspaceFileDocument>("bots:files:read", botId, path),
    readImage: (botId: string, path: string) =>
      invoke<import("./types").WorkspaceImageDocument>("bots:files:readImage", botId, path),
    reveal: (botId: string, path: string) => invoke<void>("bots:files:reveal", botId, path),
  },
  /** Connect on a connect card for an app already connected in Aiden: the app joins this Bot's Custom access. */
  grantConnection: (botId: string, pluginId: string) =>
    invoke<void>("bots:connections:grant", botId, pluginId),
  /** Not now on a connect card: this Bot won't suggest that connection again. */
  dismissConnection: (botId: string, pluginId: string) =>
    invoke<void>("bots:connections:dismiss", botId, pluginId),
  setPhoto: (botId: string, photo: { mimeType: "image/png" | "image/jpeg"; data: string }) =>
    invoke<void>("bots:photo:set", botId, photo),
  removePhoto: (botId: string) => invoke<void>("bots:photo:remove", botId),
  routines: {
    list: (botId: string) =>
      invoke<import("../../main/services/scheduled-bot-routines").BotRoutine[]>(
        "bots:routines:list",
        botId,
      ),
    create: (input: import("../../main/services/scheduled-bot-routines").BotRoutineCreateInput) =>
      invoke<import("../../main/services/scheduled-bot-routines").BotRoutine>(
        "bots:routines:create",
        input,
      ),
    update: (input: import("../../main/services/scheduled-bot-routines").BotRoutineUpdateInput) =>
      invoke<import("../../main/services/scheduled-bot-routines").BotRoutine>(
        "bots:routines:update",
        input,
      ),
    delete: (input: import("../../main/services/scheduled-bot-routines").BotRoutineDeleteInput) =>
      invoke<void>("bots:routines:delete", input),
    /** Start one run now (Run now on the "skipped while paused" notice). */
    runNow: (botId: string, routineId: string, expectedUpdatedAt?: number) =>
      invoke<{ runId: string }>("bots:routines:runNow", {
        botId,
        routineId,
        ...(expectedUpdatedAt === undefined ? {} : { expectedUpdatedAt }),
      }),
  },
  /** What a Bot remembers (USER.md and MEMORY.md), and the person's edits to it. */
  memory: {
    get: (botId: string) =>
      invoke<import("../shared/bot-memory").BotMemoryView>("bots:memory:get", botId),
    /** A replace, remove or clear; a stale entry id answers `entry_not_found` with the fresh view. */
    edit: (input: import("../shared/bot-memory").BotMemoryEditInput) =>
      invoke<import("../shared/bot-memory").BotMemoryEditResult>("bots:memory:edit", input),
  },
  /** A Bot's rules: what it must ask about first or hand to the person. */
  rules: {
    get: (botId: string) =>
      invoke<import("../shared/bot-rules").BotRulesView>("bots:rules:get", botId),
    /** One change against the view's revision; a refused change answers its reason with the fresh view. */
    update: (input: import("../shared/bot-rules").BotRulesUpdateInput) =>
      invoke<import("../shared/bot-rules").BotRulesUpdateResult>("bots:rules:update", input),
  },
  /** A Bot's own browser: its workspace for the `browser:*` channels, or null when the Bot is gone. */
  browser: {
    workspace: (botId: string) =>
      invoke<{ workspaceId: string } | null>("bots:browser:workspace", botId),
  },
  /** Any write to a Bot's memory: the person's, the Bot's own, a review or a compaction flush. */
  onMemoryChanged: (
    handler: (event: import("../shared/bot-memory").BotMemoryChangedEvent) => void,
  ) =>
    onNotification<import("../shared/bot-memory").BotMemoryChangedEvent>(
      "bots:memory:changed",
      handler,
    ),
  routineProposals: {
    /** Add routine or Not now on a Bot's proposal card; a repeated answer returns the settled status. */
    respond: (input: import("../shared/bot-routine-proposals").BotRoutineProposalRespondInput) =>
      invoke<import("../shared/bot-routine-proposals").BotRoutineProposalRespondResult>(
        "bots:routineProposals:respond",
        input,
      ),
  },
  /** Routines that run when something happens: a file change or the routine's link. */
  eventRoutines: {
    list: (botId: string) =>
      invoke<import("../shared/bot-event-routines").BotEventRoutineView[]>(
        "bots:eventRoutines:list",
        { botId },
      ),
    create: (input: {
      botId: string;
      name: string;
      prompt: string;
      trigger: import("../shared/bot-routine-trigger").BotRoutineTrigger;
    }) =>
      invoke<{
        routine: import("../shared/bot-event-routines").BotEventRoutineView;
        link?: string | null;
        token?: string;
      }>("bots:eventRoutines:create", input),
    update: (input: {
      botId: string;
      id: string;
      enabled?: boolean;
      name?: string;
      prompt?: string;
      trigger?: import("../shared/bot-routine-trigger").BotRoutineTrigger;
      approveOwnerUrl?: true;
      expectedTrigger?: import("../shared/bot-routine-trigger").BotRoutineTrigger;
    }) =>
      invoke<import("../shared/bot-event-routines").BotEventRoutineView>(
        "bots:eventRoutines:update",
        input,
      ),
    remove: (input: { botId: string; id: string }) =>
      invoke<{ removed: boolean }>("bots:eventRoutines:remove", input),
    rotateLink: (input: { botId: string; id: string }) =>
      invoke<{ link: string | null; token: string }>("bots:eventRoutines:rotateLink", input),
    /** Calls `listener` with the Bot's id when its routines change or a watch saves a check. */
    onChanged: (listener: (botId: string) => void) =>
      onNotification<{ botId?: unknown }>("bots:eventRoutines:changed", (payload) => {
        if (typeof payload?.botId === "string") listener(payload.botId);
      }),
  },
  confirmedRetiredPendingBots: async (ids: string[]) => {
    const result = await invoke<unknown>("bots:pendingChanges:retired", ids);
    if (
      !Array.isArray(result) ||
      result.some((id) => typeof id !== "string" || !ids.includes(id)) ||
      new Set(result).size !== result.length
    )
      throw new Error("Invalid saved-change retirement proof.");
    return result as string[];
  },
  peers: {
    ...createBotPeerApi(invoke),
    onChanged: (listener: (botId: string) => void) =>
      onNotification<{ botId?: unknown }>("bots:peers:changed", (payload) => {
        if (typeof payload?.botId === "string") listener(payload.botId);
      }),
  },
  routineModels: {
    directory: async (botId: string) =>
      parseBotRoutineModelDirectory(
        await invoke<unknown>("bots:routineModels:directory", { botId }),
      ),
    resumeStatus: async (botId: string) =>
      parseBotExecutionResumeStatus(
        await invoke<unknown>("bots:routineModels:resumeStatus", { botId }),
      ),
    read: async (botId: string, routineId: string) =>
      parseBotRoutineModelSettings(
        await invoke<unknown>("bots:routineModels:read", { botId, routineId }),
      ),
    catalog: async (botId: string, routineId: string) =>
      parseBotRoutineModelCatalog(
        await invoke<unknown>("bots:routineModels:catalog", { botId, routineId }),
      ),
    save: async (input: BotRoutineModelSave) =>
      parseBotRoutineModelResult(await invoke<unknown>("bots:routineModels:save", input)),
    readRuns: async (botId: string, routineId: string) =>
      parseBotRoutineModelRuns(
        await invoke<unknown>("bots:routineModels:runs", { botId, routineId }),
      ),
  },
  openWork: {
    snapshot: async (botId: string) =>
      parseBotOpenWorkSnapshot(await invoke<unknown>(openWorkChannels.snapshot, { botId })),
    mutate: async (botId: string, mutation: BotOpenWorkMutation) =>
      parseBotOpenWorkResult(await invoke<unknown>(openWorkChannels.mutate, { botId, mutation })),
    evidence: async (botId: string, id: string, kind: "source" | "result") => {
      const result = await invoke<unknown>(openWorkChannels.evidence, { botId, id, kind });
      return result === null ? null : parseBotOpenWorkEvidence(result);
    },
    onChanged: (listener: (botId: string) => void) =>
      onNotification<{ botId?: unknown }>(openWorkChannels.changed, (payload) => {
        if (typeof payload?.botId === "string") listener(payload.botId);
      }),
  },
  connectorWatches: {
    list: (botId: string) =>
      invoke<ConnectorWatch.BotConnectorWatchReply<ConnectorWatch.BotConnectorWatchList>>(
        watchChannels.list,
        { botId },
      ),
    discoverSources: (botId: string) =>
      invoke<ConnectorWatch.BotConnectorWatchReply<ConnectorWatch.BotConnectorWatchSourceList>>(
        watchChannels.discoverSources,
        { botId },
      ),
    create: (input: ConnectorWatch.BotConnectorWatchCreateInput) =>
      invoke<ConnectorWatch.BotConnectorWatchReply<ConnectorWatch.BotConnectorWatchView>>(
        watchChannels.create,
        input,
      ),
    update: (input: ConnectorWatch.BotConnectorWatchUpdateInput) =>
      invoke<ConnectorWatch.BotConnectorWatchReply<ConnectorWatch.BotConnectorWatchView>>(
        watchChannels.update,
        input,
      ),
    setEnabled: (input: ConnectorWatch.BotConnectorWatchEnableInput) =>
      invoke<ConnectorWatch.BotConnectorWatchReply<ConnectorWatch.BotConnectorWatchView>>(
        watchChannels.setEnabled,
        input,
      ),
    remove: (input: ConnectorWatch.BotConnectorWatchIdentityInput) =>
      invoke<ConnectorWatch.BotConnectorWatchReply<ConnectorWatch.BotConnectorWatchRemoval>>(
        watchChannels.remove,
        input,
      ),
    testCheck: (input: ConnectorWatch.BotConnectorWatchTestInput) =>
      invoke<ConnectorWatch.BotConnectorWatchReply<ConnectorWatch.BotConnectorWatchTestResult>>(
        watchChannels.testCheck,
        input,
      ),
    runNow: (input: ConnectorWatch.BotConnectorWatchIdentityInput) =>
      invoke<ConnectorWatch.BotConnectorWatchReply<ConnectorWatch.BotConnectorWatchRunResult>>(
        watchChannels.runNow,
        input,
      ),
    onChanged: (listener: (botId: string) => void) =>
      onNotification<{ botId?: unknown }>(watchChannels.changed, (payload) => {
        if (typeof payload?.botId === "string") listener(payload.botId);
      }),
  },
  /** What a Bot learned: the page's overview, Undo, and lesson answers. */
  learning: {
    get: (botId: string) =>
      invoke<import("../shared/bot-learning-overview").BotLearningOverview>("bots:learning:get", {
        botId,
      }),
    undo: (input: { botId: string; changeId: string }) =>
      invoke<{ ok: true } | { ok: false; code: string }>("bots:learning:undo", input),
    undoInChat: (input: {
      botId: string;
      target: { kind: "lesson"; lessonId: string } | { kind: "change"; changeId: string };
    }) => invoke<{ ok: true } | { ok: false; code: string }>("bots:learning:undoInChat", input),
    respondLesson: (input: { botId: string; lessonId: string; decision: "keep" | "dismiss" }) =>
      invoke<{ status: "active" | "dismissed" }>("bots:lessons:respond", input),
    removeLesson: (input: { botId: string; lessonId: string }) =>
      invoke<void>("bots:lessons:remove", input),
  },
  /** Skills a Bot proposed (or found in its folder) and the person's answer. */
  skillProposals: {
    respond: (input: { botId: string; proposalId: string; decision: "add" | "dismiss" }) =>
      invoke<{ status: "added" | "dismissed" }>("bots:skillProposals:respond", input),
  },
  /** Changes a Bot made to its own settings from chat, and the person's answer. */
  settingsChanges: {
    respond: (input: {
      botId: string;
      changeId: string;
      decision: import("../shared/bot-settings-changes").BotSettingsChangeDecision;
    }) =>
      invoke<
        | {
            ok: true;
            status: import("../shared/bot-settings-changes").BotSettingsChangeStatus;
            message?: string;
          }
        | { ok: false; message: string }
      >("bots:settingsChanges:respond", input),
  },
  /** A Bot's health checks: the newest report, and Check now. */
  health: {
    report: (botId: string) =>
      invoke<import("../shared/bot-health").BotHealthReport | null>("bots:health:report", {
        botId,
      }),
    check: (botId: string) =>
      invoke<import("../shared/bot-health").BotHealthReport>("bots:health:check", { botId }),
  },
  /** "Needs you" issues the host raised for a Bot, and the person's answers. */
  issues: {
    list: (input: { botId: string; open?: boolean }) =>
      invoke<import("../shared/bot-issues").BotIssue[]>("bots:issues:list", input),
    /** One of the card's actions; a settled issue answers `not_open`. */
    act: (input: {
      botId: string;
      issueId: string;
      action: import("../shared/bot-issues").BotIssueAction;
    }) => invoke<{ result: "done" | "not_open" }>("bots:issues:act", input),
  },
  getTelegramBinding: (id: string) =>
    invoke<import("../shared/bots").TelegramBotBindingView | null>("bots:getTelegramBinding", id),
  listTelegramTargets: () =>
    invoke<import("../shared/bots").TelegramBotTargetOption[]>("bots:listTelegramTargets"),
  bindTelegram: (input: { botId: string; profile: string; threadId?: number }) =>
    invoke<import("../shared/bots").TelegramBotBindingView>("bots:bindTelegram", input),
  unbindTelegram: (id: string) =>
    invoke<import("../shared/bots").TelegramBotBindingView>("bots:unbindTelegram", id),
};
