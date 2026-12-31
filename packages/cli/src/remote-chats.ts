import { deleteCliBotSubagentHistory } from "./bot-subagents.ts";
import { join } from "node:path";
import { rm } from "node:fs/promises";
import { analyticsWorkspaceKind } from "../../../main/services/analytics/analytics-ids.js";
import { createChatApplicationService } from "../../../main/services/chat-application-service.js";
import { endWorkspaceChatSession } from "../../../main/services/workspace-chat-hooks.js";
import { AidenRemoteChatService } from "../../../main/services/aiden-remote-chats.js";
import { workspaceFolderRemoteRefusal } from "../../../main/services/workspace-folder-presence.js";
import { AidenRemoteModelService } from "../../../main/services/aiden-remote-models.js";
import {
  AidenRemoteStreamService,
  removeRevokedDeviceStreams,
} from "../../../main/services/aiden-remote-streams.js";
import { AidenRemoteStreamJournal } from "../../../main/services/aiden-remote-stream-journal.js";
import type {
  AidenIdempotencyLedger,
  AidenIdempotencySnapshot,
} from "../../../main/services/aiden-remote-operation-contract.js";
import type { AidenRemoteStateRegistry } from "../../../main/services/aiden-remote-state.js";
import type { createDaemonChats } from "./daemon-chats.ts";
import type { createCliWorkspaceApplication } from "./workspace-application.ts";
import { CLI_BOT_OWNER_AUDIENCE_ID, type createCliBots } from "./bots.ts";
import { listCliProviders } from "./providers.ts";
import { JsonStore, readJson } from "./state.ts";
import { createCliChatForks } from "./daemon-forks.ts";
import {
  ChatReadMarkerStore,
  markChatReadThrough,
} from "../../../main/services/chat-read-markers.js";
import { ChatTriageStore, wakeTriageOnAttention } from "../../../main/services/chat-triage.js";
import { liveRunAttention } from "../../../main/services/chat-pending-attention.js";

export async function createCliRemoteChats(
  agentDir: string,
  daemon: ReturnType<typeof createDaemonChats>,
  workspace: ReturnType<typeof createCliWorkspaceApplication>,
  state: AidenRemoteStateRegistry,
  idempotency: AidenIdempotencyLedger,
  persistIdempotency: (value: AidenIdempotencySnapshot) => Promise<void>,
  bots: Awaited<ReturnType<typeof createCliBots>>,
) {
  const deleting = new JsonStore<string[]>(join(agentDir, "daemon-chat-deletions.json"), []);
  // Remote must not serve a chat whose deletion could not finish.
  await daemon.recoverChatDeletions();
  const privateHistory = {
    async deleteChat(id: string) {
      await deleting.update((values) => {
        if (!values.includes(id)) values.push(id);
      });
      await deleteCliBotSubagentHistory(agentDir, id);
      await daemon.backgroundSubagents.deleteChat(id);
    },
    async completeChatDeletion(id: string) {
      await deleting.update((values) => {
        const index = values.indexOf(id);
        if (index >= 0) values.splice(index, 1);
      });
    },
    pendingChatDeletions: () => deleting.load(),
  };
  // The desktop's own Inbox stores, kept in this data dir: read markers and triage (Pin, Done, Snooze).
  const inboxListeners = new Set<() => void>();
  const inboxChanged = () => {
    for (const listener of inboxListeners) listener();
  };
  const readMarkers = new ChatReadMarkerStore(() => agentDir, { onChange: inboxChanged });
  // Stamp the unread baseline now, so only replies after this daemon first served the Inbox read as new.
  await readMarkers.snapshot().catch(() => undefined);
  const triage = new ChatTriageStore(() => agentDir, {
    onChange: inboxChanged,
    logError: (message, error) =>
      process.stderr.write(
        `aiden: ${message} ${error instanceof Error ? error.message : String(error)}\n`,
      ),
  });
  // The snooze timer and the early wake (a run that starts waiting on the person) run with the daemon.
  const stopWaking = wakeTriageOnAttention(daemon.runs, triage);
  await triage.start().catch(() => undefined);
  // This daemon's current tool profile cannot create staged image or HTML artifacts.
  const artifacts = {
    availability: () => ({ available: true as const }),
    hasPending: async () => false,
    deleteChat: async () => {},
  };
  const application = createChatApplicationService({
    chatStore: daemon.chatStore,
    configStore: workspace.configStore,
    llmClient: {
      isChatOwnedByInactiveRenderer: () => false,
      isChatBusy: daemon.llmClient.isChatBusy,
      waitForChatIdle: daemon.llmClient.waitForChatIdle,
      requiresAppendReconciliation: (id) => daemon.admission.requiresAppendReconciliation(id),
      markAppendReconciliationRequired: (id) =>
        daemon.admission.markAppendReconciliationRequired(id),
      clearAppendReconciliationRequired: (id) =>
        daemon.admission.clearAppendReconciliationRequired(id),
      beginChatWorkspaceChange: (id) =>
        daemon.llmClient.isChatBusy(id) ? null : daemon.deletion.begin(id),
      beginChatDeletion: (id) => daemon.deletion.begin(id),
      cancelChat: async (id) => {
        await daemon.llmClient.cancelChat(id);
        await daemon.llmClient.waitForChatIdle(id);
      },
      drainPostTurnSettlement: async () => {},
    },
    displayImageArtifactStore: artifacts,
    generativeUiArtifactStore: artifacts,
    subagentRunStore: privateHistory,
    // SessionEnd for a deleted chat whose hooks ran in this daemon, as on the desktop; never awaited.
    forgetDeletedChat: async (id) => {
      endWorkspaceChatSession(id, undefined, {
        onMessages: (lines) => {
          for (const line of lines) process.stderr.write(`aiden: hook: ${line}\n`);
        },
      });
    },
    piRuntimeEffectStore: {
      deleteChat: async (id) => {
        await rm(daemon.sessionPath(id), { force: true });
        daemon.forgetMemoryFactsTold(id);
      },
    },
    piCompactionSessionStore: { deleteChat: async () => {} }, // Compaction checkpoints are in that same pi journal.
    workspaceMutationGate: workspace.mutationGate,
    workspaceOperationRegistry: workspace.operationRegistry,
    logError: (area, message) => process.stderr.write(`aiden: ${area}: ${message}\n`),
    // A deleted chat's read marker and triage go with it.
    inboxState: { readMarkers, triage },
  });
  const modelService = new AidenRemoteModelService({
    listProviders: () => listCliProviders(agentDir),
    getSettings: async () => {
      const settings = readJson<{ defaultProvider?: string; defaultModel?: string }>(
        join(agentDir, "settings.json"),
        {},
      );
      return { lastProviderId: settings.defaultProvider, lastModel: settings.defaultModel };
    },
  });
  // Same policy as the desktop journal: an unreadable file is kept aside as a
  // rescue copy and replaced instead of failing startup and every persist.
  // Same two-file journal as the desktop: finished streams in remote-streams.json,
  // in-progress ones in remote-streams-live.json.
  const journal = new AidenRemoteStreamJournal("remote-streams.json", () => agentDir);
  const revoked = new Set(
    (await state.snapshot()).devices
      .filter((device) => device.revokedAt !== undefined)
      .map((device) => device.id),
  );
  const snapshot = removeRevokedDeviceStreams(await journal.load(), revoked);
  await journal.replace(snapshot);
  const streams = new AidenRemoteStreamService({
    now: Date.now,
    cancel: daemon.llmClient.cancel,
    approve: daemon.llmClient.approve,
    snapshot,
    persist: (write) => journal.save(write),
    idempotency,
    persistIdempotency,
    onPersistenceError: () => process.stderr.write("aiden: Remote stream persistence failed.\n"),
  });
  // Only while legacy Bot chats run: with durable sessions on, a Bot's workspace
  // chat is history only, as on the desktop, so a device keeps its own audience
  // (which has no notice record) and every write there is refused.
  const botAudience = (deviceId: string) =>
    bots.legacyChatsAllowed() ? CLI_BOT_OWNER_AUDIENCE_ID : deviceId;
  const chats = new AidenRemoteChatService({
    application,
    chatStore: {
      get: (id) => daemon.chatStore.getWithImageReferences(id),
      onChatRemoved: (listener) => daemon.chatStore.onChatRemoved(listener),
      readImage: (sha256, size) => daemon.chatStore.readImage(sha256, size),
      appendMessage: (id, message, meta) => daemon.chatStore.appendMessage(id, message, meta),
    },
    generation: daemon.llmClient,
    streams,
    models: modelService,
    bots: bots.botStore,
    botMutations: bots.legacyChatMutations,
    isFolderWorkspace: async (workspaceId) =>
      analyticsWorkspaceKind(await workspace.configStore.getWorkspace(workspaceId)) !== "none",
    // Refused before the message is kept, so the same key runs once the folder is back (desktop parity).
    workspaceFolderRefusal: async (workspaceId) => {
      const record = await workspace.configStore.getWorkspace(workspaceId);
      return record ? workspaceFolderRemoteRefusal(record, undefined, "server") : undefined;
    },
    // Revision 64: only a device that negotiated it hears why, and may continue elsewhere.
    deviceSupportsContinueInNewChat: async (deviceId) => {
      const device = await state.getDevice(deviceId);
      return (
        device !== null &&
        device.revokedAt === undefined &&
        device.capabilities.includes("chat:continue-in-new-chat")
      );
    },
    // Revision 70: `chat:agent-slider` is deliberately not wired. `aiden serve`
    // keeps no Agent Slider, so the capability is neither offered nor served.
    deviceIsPeer: async (deviceId) => {
      const device = await state.getDevice(deviceId);
      return device?.type === "mac" || device?.type === "linux";
    },
    // An outside MCP app's turns have no approval channel of their own.
    deviceIsOutsideApp: async (deviceId) => (await state.getDevice(deviceId))?.type === "agent",
    // An outside MCP app's chats and turns are never product analytics.
    deviceReportsAnalytics: async (deviceId) => (await state.getDevice(deviceId))?.type !== "agent",
    // Paired devices have no route to acknowledge the Bot access notice, so a
    // device's legacy Bot chat is admitted as the server's owner, whose notice
    // is acknowledged on the host (`aiden bots acknowledge`). With durable
    // sessions on, the old chat is history: reads only, and every write route
    // (turns, rename, triage, fork, attachments, stream answers) is refused.
    retainedBotChatAuthorizer: (input) =>
      input.access === "write" && !bots.legacyChatsAllowed()
        ? false
        : bots.application.authorizeRetainedChat({
            ...input,
            audienceId: botAudience(input.deviceId),
          }),
    botAudience,
    // A second guard: the authorizer above already refuses a turn on a durable
    // Bot's old chat (404) before the service runs. The service consults this
    // on every turn and checks the chat's botId only when it is true, so it
    // must stay cheap and never throw: a corrupt marker reads as durable,
    // which refuses Bot chats and leaves ordinary chats untouched.
    durableBotSessions: () => !bots.legacyChatsAllowed(),
    botTurnAuthorityPreflight: (input) => bots.preflight(input),
    // Refused before the ledger records anything, so the same key runs after `aiden bots unpause`.
    botPaused: (botId) => bots.isPaused(botId),
    idempotency,
    persistIdempotency,
    activeChatIds: () => daemon.activity.snapshot().activeChatIds,
    // Row state, unread, triage and live-run times: the summaries' `inbox-signals-v1` fields, as on the desktop.
    activitySnapshot: () => daemon.activity.snapshot(),
    readMarkers: {
      snapshot: () => readMarkers.snapshot(),
      markRead: async (chatId, throughMessageId) =>
        markChatReadThrough(
          readMarkers,
          await daemon.chatStore.getWithImageReferences(chatId),
          throughMessageId,
        ),
    },
    triage,
    runTimes: (chatId) => liveRunAttention(chatId, daemon.runs),
    // Plain forks only: the daemon has no summarizer, so it never advertises chat-fork-summary-v1.
    forks: createCliChatForks(daemon, workspace),
  });
  return {
    chats,
    streams,
    models: modelService,
    application,
    readMarkers,
    triage,
    /** A read marker or a triage entry changed. */
    onInboxChanged(listener: () => void) {
      inboxListeners.add(listener);
      return () => {
        inboxListeners.delete(listener);
      };
    },
    stopInbox() {
      stopWaking();
      triage.dispose();
    },
  };
}
