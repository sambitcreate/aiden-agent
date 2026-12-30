import assert from "node:assert/strict";
import { createHmac } from "node:crypto";
import { createTaskLinkWebhook } from "./scheduled-task-link-trigger.js";
import { readFileSync } from "node:fs";
import { createServer, request as httpRequest, type IncomingHttpHeaders } from "node:http";
import { gunzipSync, gzipSync } from "node:zlib";
import test from "node:test";
import { connect } from "node:net";
import {
  AIDEN_REMOTE_ROUTE_TEMPLATES,
  createAidenRemoteRequestHandler,
  createAidenRemoteUpgradeHandler,
  remoteRouteTemplate,
} from "./aiden-remote-router.js";
import {
  AidenRemoteSimulatorRelay,
  type AidenRemoteSimulatorHost,
} from "./aiden-remote-simulators.js";
import type {
  AidenRemoteRouteLabel,
  AidenRemoteRouterDependencies,
} from "./aiden-remote-router.js";
import type { AidenRemoteRetainedBotChatAuthorizationRequest } from "./aiden-remote-chats.js";
import {
  AIDEN_REMOTE_CONTRACT_REVISION,
  AIDEN_REMOTE_MAX_JSON_RESPONSE_BYTES,
  AIDEN_REMOTE_MAX_SERVER_FEATURES,
  parseAidenRemoteSpendingStatus,
  parseAidenRemoteBackgroundJobs,
  parseAidenRemoteChatNewWorktreeResponse,
  parseAidenRemoteBotCreateRequest,
  parseAidenRemoteBotList,
  parseAidenRemoteBotSpendingList,
  parseAidenRemoteKeepAwakeStatus,
  parseAidenRemoteServerHost,
  parseAidenRemoteWorkspaceArtifactList,
  parseAidenRemoteStreamEvent,
  type AidenRemoteCapability,
  type AidenRemoteStreamInputResult,
} from "./aiden-remote-protocol.js";
import { AidenRemoteStreamService } from "./aiden-remote-streams.js";
import { AidenRemoteServiceError } from "./aiden-remote-errors.js";
import { AidenOperationNotExecutedError } from "./aiden-remote-operation-contract.js";
import type { BackgroundJobView } from "../../renderer/shared/background-jobs.js";
import { VISUAL_VIEWER_CSP } from "../../renderer/shared/visual-viewer.js";
import { BOT_STARTER_INSTRUCTIONS } from "../../renderer/shared/bot-presets.js";
import { AidenRemoteBotSessionService } from "./aiden-remote-bot-session.js";
import { AidenRemoteBotService } from "./aiden-remote-bots.js";
import { BotSessionError, type BotSessionState } from "./bot-runtime/bot-session-service.js";
import { createBotTurnIntents } from "./bot-runtime/bot-turn-intents.js";
import { createBotHandoffs } from "./bot-runtime/bot-handoffs.js";
import {
  AidenRemoteHostFeedService,
  createHostFeedBotSignalsCache,
} from "./aiden-remote-host-feed.js";
import { AidenRemoteHostRunService } from "./aiden-remote-host-runs.js";
import { HostRunRegistry } from "./host-run-registry.js";
import {
  ASSISTANT_AUTOMATION_EDIT_TOOL_NAME,
  ASSISTANT_AUTOMATION_TOOL_NAME,
} from "../../renderer/shared/assistant.js";
import { AIDEN_REMOTE_MAX_SPEECH_REQUEST_BYTES } from "./aiden-remote-speech-codec.js";
import {
  parseAidenRemoteLiveVoiceEvent,
  parseAidenRemoteLiveVoiceStartResponse,
} from "./aiden-remote-live-voice-protocol.js";
import type { AidenRemoteApprovalSchedule } from "./aiden-remote-approval-schedule.js";

/** The card the stream service builds when the route asks for one. */
const SCHEDULE_CARD: AidenRemoteApprovalSchedule = {
  action: "create",
  name: "Morning briefing",
  cadence: "Weekdays at 9:00 AM",
  timezone: "America/Los_Angeles",
  nextRunAt: "2026-10-23T16:00:00.000Z",
  mode: "llm",
  permission: "read-only",
  workspaceName: "Aiden Agent",
  connectors: [],
  providerName: "OpenRouter",
  modelName: "Qwen3 Coder",
  notify: true,
  enabled: true,
  schedulerEnabled: true,
  prompt: "Summarize overnight commits.",
};

async function fixture(
  options: {
    appControls?: import("./aiden-remote-router.js").AidenRemoteRouterDependencies["appControls"];
    peerRoutes?: import("./aiden-remote-router.js").AidenRemoteRouterDependencies["peerRoutes"];
    providers?: import("./aiden-remote-router.js").AidenRemoteRouterDependencies["providers"];
    readAloud?: import("./aiden-remote-router.js").AidenRemoteRouterDependencies["readAloud"];
    authenticate?: "valid" | "revoked" | "denied" | "invalid";
    capabilities?: AidenRemoteCapability[];
    acceptsBotCapabilities?: boolean;
    /** A recording durable-session service for the Bot session, routine and preset routes. */
    botSessions?: import("./aiden-remote-router.js").AidenRemoteRouterDependencies["botSessions"];
    botAllowed?: import("./aiden-remote-router.js").AidenRemoteRouterDependencies["botAllowed"];
    /** Contract revision 61: the Mac's approval mode and rules page. */
    approvalSettings?: import("./aiden-remote-router.js").AidenRemoteRouterDependencies["approvalSettings"];
    acceptsProgressCapabilities?: boolean;
    progressAvailable?: boolean;
    authorizationBlocked?: () => boolean;
    botChat?: boolean;
    botChatAuthorization?: (
      request: Readonly<AidenRemoteRetainedBotChatAuthorizationRequest>,
    ) => boolean | Promise<boolean>;
    chatClassification?: "present" | "missing" | "error";
    chatPayloadError?: "reconciling";
    oversizedChatResponse?: boolean;
    /** A transcript comfortably above the compression threshold. */
    largeChatResponse?: boolean;
    approvalCanAllow?: boolean;
    approvalRequiredCapability?: AidenRemoteCapability;
    /** `false` leaves the chat stream service unwired. */
    streamsAvailable?: boolean;
    runInputAvailable?: boolean;
    questionsAvailable?: boolean;
    /**
     * `false` leaves skills out; `"unwired"` keeps the catalog method a real chat
     * service always has but reports `supportsSkills: false`, as on `aiden serve`.
     */
    skillsAvailable?: boolean | "unwired";
    agentInterruptAvailable?: boolean;
    deviceType?: "iphone" | "ipad" | "android" | "mac" | "linux" | "agent";
    /** The id the registry answers for the credential; a normal device id when absent. */
    deviceId?: string;
    simulators?: AidenRemoteSimulatorRelay;
    /** `true` installs a recording fake; an object installs that feed service. */
    hostFeed?:
      | boolean
      | NonNullable<Parameters<typeof createAidenRemoteRequestHandler>[0]["hostFeed"]>;
    /** `true` installs a recording fake; an object installs that run service. */
    hostRuns?:
      | boolean
      | NonNullable<Parameters<typeof createAidenRemoteRequestHandler>[0]["hostRuns"]>;
    messagesWindow?: boolean;
    /** "plain" forks; "summary" also forks with a summary. */
    forks?: "plain" | "summary";
    platform?: "mac" | "linux" | "windows";
    lastEventLoopStall?: AidenRemoteRouterDependencies["lastEventLoopStall"];
    /** The Bot service serves and accepts Chat activity (contract revision 30). */
    chatActivity?: boolean;
    botMessaging?: boolean;
    speechAvailable?: boolean;
    /** The host ships the phone visual viewer (contract revision 35). */
    visualViewer?: boolean;
    browserRecordings?: boolean;
    /** The person paused the Bot: the host's rows carry the `bot:handoffs` view (contract revision 37). */
    pausedBot?: boolean;
    /** Contract revision 42: the Bot service's holder view carries `issueCount`. */
    botIssueCount?: number;
    botRoutineWebhook?: import("./aiden-remote-router.js").AidenRemoteRouterDependencies["botRoutineWebhook"];
    taskTriggerWebhook?: import("./aiden-remote-router.js").AidenRemoteRouterDependencies["taskTriggerWebhook"];
    /** The host projects context pressure (contract revision 41): this is what the chat service answers. */
    contextPressure?: { chatId: string; pressure: Record<string, unknown> | null };
    /** The host's spending ledger (contract revision 47). */
    spending?: import("./aiden-remote-router.js").AidenRemoteRouterDependencies["spending"];
    /** The host keeps Inbox triage (`chat-triage-v1`, revision 50). */
    triage?: boolean;
    /** The host's background jobs (contract revision 49). */
    backgroundJobs?: import("./aiden-remote-router.js").AidenRemoteRouterDependencies["backgroundJobs"];
    /** The host makes worktrees for phones' first messages (contract revision 53). */
    newWorktrees?: boolean;
    /** With `forks`: the host can continue a chat whose folder is gone in a new chat (revision 64). */
    continueInNewChat?: boolean;
    agentSlider?: boolean;
    streamsOverride?: import("./aiden-remote-router.js").AidenRemoteRouterDependencies["streams"];
    /** Contract revision 68: which Bots wait on the person. */
    botNeedsYou?: import("./aiden-remote-router.js").AidenRemoteRouterDependencies["botNeedsYou"];
    /** Contract revision 71: when each Bot last worked, and how its last turn ended. */
    botRecency?: import("./aiden-remote-router.js").AidenRemoteRouterDependencies["botRecency"];
    /** Contract revision 71: a workspace's saved pages. */
    workspaceArtifacts?: import("./aiden-remote-router.js").AidenRemoteRouterDependencies["workspaceArtifacts"];
    /** Contract revision 71: what `/server` names as its host. */
    hostKind?: "desktop" | "server";
    hostOs?: NodeJS.Platform;
    /** Contract revision 71: keep-awake methods merged into the schedule service. */
    keepAwake?: Pick<
      NonNullable<import("./aiden-remote-router.js").AidenRemoteRouterDependencies["schedules"]>,
      "keepAwake" | "updateKeepAwake" | "supportsKeepAwake"
    >;
    /** Contract revision 72: the host relays Live voice calls for phones. */
    liveVoice?: import("./aiden-remote-router.js").AidenRemoteRouterDependencies["liveVoice"];
    /** Contract revision 73: phone-only invalidation hint stream. */
    inboxHints?: import("./aiden-remote-router.js").AidenRemoteRouterDependencies["inboxHints"];
    /** Contract revision 75: phone-only host-owned App Proposal cards. */
    appProposals?: import("./aiden-remote-router.js").AidenRemoteRouterDependencies["appProposals"];
    /** Custom messages for chat-1 in tests. */
    chatMessages?: import("./aiden-remote-chats.js").AidenRemoteMessageProjection[];
  } = {},
) {
  const logs: unknown[] = [];
  const calls: string[] = [];
  const createBodies: unknown[] = [];
  const workspace = {
    id: "workspace-1",
    name: "Project",
    permission: "ask" as const,
    memoryEnabled: true,
    hasFolder: false,
    isManagedWorktree: false,
    createdAt: new Date(1_000).toISOString(),
    updatedAt: new Date(2_000).toISOString(),
    revision: `rev_${"r".repeat(43)}`,
  };
  const chat = {
    id: "chat-1",
    workspaceId: "workspace-1",
    ...(options.botChat ? { botId: "bot-1" } : {}),
    title: "Chat",
    providerId: "provider-1",
    modelId: "model-1",
    messages: options.oversizedChatResponse
      ? Array.from({ length: 6 }, (_, index) => ({
          id: `message-${index}`,
          role: index % 2 === 0 ? ("user" as const) : ("assistant" as const),
          text: "x".repeat(190_000),
          createdAt: new Date(1_100 + index).toISOString(),
        }))
      : options.largeChatResponse
        ? Array.from({ length: 40 }, (_, index) => ({
            id: `message-${index}`,
            role: index % 2 === 0 ? ("user" as const) : ("assistant" as const),
            text: `Step ${index}: review the workspace changes and summarize them.`,
            createdAt: new Date(1_100 + index).toISOString(),
          }))
        : options.chatMessages
          ? options.chatMessages
          : [],
    createdAt: new Date(1_000).toISOString(),
    updatedAt: new Date(2_000).toISOString(),
    revision: `rev_${"c".repeat(43)}`,
  };
  const botAccess = {
    botId: "bot-1",
    accessMode: "full" as const,
    revision: "bot_policy_revision_1",
    policyEpoch: "bot_policy_epoch_1",
    summary: "Can use your Mac, shell, enabled connections, and skills.",
  };
  // A Mac wired for Chat activity returns the field on every Bot detail it serves.
  const detailChatActivity = options.chatActivity
    ? { chatActivity: { level: "summary" as const, wording: "follows" as const } }
    : {};
  const botDetail = {
    id: "bot-1",
    name: "Planner",
    purpose: "Keeps projects moving",
    instructions: "Help plan projects.",
    avatar: { semantic: { version: 1 as const, shape: "orb" as const, color: "sky" as const } },
    health: "ready" as const,
    ...(options.pausedBot ? { sessionState: "paused" as const, paused: true } : {}),
    ...(options.botMessaging ? { botMessaging: { receive: true, send: true } } : {}),
    ...(options.botIssueCount === undefined ? {} : { issueCount: options.botIssueCount }),
    access: botAccess,
    createdAt: new Date(1_000).toISOString(),
    updatedAt: new Date(2_000).toISOString(),
    revision: "bot_revision_1",
  };
  const speechStatus = {
    engine: { ready: true, error: null },
    selectedModelId: "parakeet-v3",
    models: [
      {
        id: "parakeet-v3",
        name: "Parakeet",
        description: "Local speech",
        sizeLabel: "620 MB",
        quant: "int8",
        languagesLabel: "25 languages",
        accuracy: 0.8,
        speed: 0.85,
        recommended: true,
        installed: true,
        languages: ["en"],
        capabilities: {
          autoDetect: true,
          languageHint: false,
          translateToEnglish: false,
          maxWindowSeconds: null,
        },
        license: { name: "CC-BY-4.0", url: "https://creativecommons.org/licenses/by/4.0/" },
      },
    ],
    input: {
      encoding: "pcm_s16le" as const,
      sampleRate: 16_000 as const,
      channels: 1 as const,
      maximumSeconds: 60 as const,
      partialResults: false as const,
    },
  };
  const authorizeRetainedBotChat = async (
    input: Readonly<AidenRemoteRetainedBotChatAuthorizationRequest>,
  ): Promise<boolean> => {
    calls.push(`bot-authorize:${input.access}:${input.deviceId}:${input.chatId}:${input.botId}`);
    try {
      return (await options.botChatAuthorization?.(input)) === true;
    } catch {
      return false;
    }
  };
  const dependencies: Parameters<typeof createAidenRemoteRequestHandler>[0] = {
    readAloud: options.readAloud,
    appControls: options.appControls,
    appProposals: options.appProposals,
    peerRoutes: options.peerRoutes,
    instanceId: "instance-1",
    displayName: () => "Studio Mac",
    appVersion: "0.30.0",
    devices: {
      acquireDeviceAuthorization: () => {
        if (options.authorizationBlocked?.()) {
          throw new AidenRemoteServiceError(
            "credential_revoked",
            "This device was revoked in Aiden Settings.",
            403,
          );
        }
        return () => undefined;
      },
      authenticate: async (credential) => {
        if (credential !== "a".repeat(43) || options.authenticate === "invalid") {
          return null;
        }
        return {
          id: options.deviceId ?? "device-authorized-12345678",
          name: "iPhone",
          revoked: options.authenticate === "revoked",
          acceptsBotCapabilities: options.acceptsBotCapabilities === true,
          acceptsProgressCapabilities: options.acceptsProgressCapabilities === true,
          ...(options.deviceType ? { type: options.deviceType } : {}),
          capabilities: new Set(
            options.authenticate === "denied"
              ? []
              : (options.capabilities ?? ["server:read" as const]),
          ),
        };
      },
      updateDeviceName: async (deviceId, name) => {
        calls.push(`device-identity:${deviceId}:${name}`);
        return {
          id: deviceId,
          name,
          type: "iphone" as const,
          clientVersion: "1.0",
          capabilities: options.capabilities ?? ["server:read" as const],
          createdAt: 500,
          lastSeenAt: 1_000,
        };
      },
      upgradeDeviceCapabilities: async (deviceId, accepts) => {
        calls.push(`device-capabilities:${deviceId}:${accepts.join(",")}`);
        if (options.authenticate === "revoked") return null;
        if (
          accepts.some(
            (capability) =>
              capability !== "tasks:read" &&
              capability !== "agents:read" &&
              capability !== "questions:respond" &&
              capability !== "simulators:control" &&
              capability !== "simulators:mobile" &&
              capability !== "host:events" &&
              capability !== "runs:observe" &&
              capability !== "runs:control" &&
              capability !== "bot:activity" &&
              capability !== "bot:cards" &&
              capability !== "bot:handoffs" &&
              capability !== "bot:handoff-notes" &&
              capability !== "bot:images" &&
              capability !== "bot:issues" &&
              capability !== "bot:access-requests" &&
              capability !== "bot:plans" &&
              capability !== "bot:allowed" &&
              capability !== "schedule:cards" &&
              capability !== "chat:jobs" &&
              capability !== "attachments:raw" &&
              capability !== "chat:new-worktree" &&
              capability !== "approval:cards" &&
              capability !== "approval:plain-words" &&
              capability !== "approvals:settings" &&
              capability !== "bot:settings-changes" &&
              capability !== "bot:suggestions" &&
              capability !== "bot:templates" &&
              capability !== "chat:continue-in-new-chat" &&
              capability !== "stream:snapshot-reasons" &&
              capability !== "bot:needs-you" &&
              capability !== "bot:last-active" &&
              capability !== "bot:memory-text" &&
              capability !== "bot:watches" &&
              capability !== "bot:open-work" &&
              capability !== "bot:routine-models" &&
              capability !== "bot:peers" &&
              capability !== "chat:agent-slider" &&
              capability !== "live:voice" &&
              capability !== "agents:worktrees" &&
              capability !== "agents:background-v1" &&
              capability !== "inbox:events" &&
              capability !== "runs:prompt-snapshot",
          )
        ) {
          return null;
        }
        return {
          id: deviceId,
          name: "iPhone",
          type: "iphone" as const,
          clientVersion: "1.0",
          capabilities: [
            ...(options.capabilities ?? ["server:read" as const]),
            ...accepts,
          ] as AidenRemoteCapability[],
          createdAt: 500,
          lastSeenAt: 1_000,
        };
      },
    },
    workspaces: {
      list: async () => ({ workspaces: [workspace] }),
      get: async (id) => {
        // A workspace this device can't read: its routes answer as missing.
        if (id === "workspace-hidden")
          throw new AidenRemoteServiceError("not_found", "This workspace is unavailable.", 404);
        return { ...workspace, id };
      },
      create: async (deviceId, key) => {
        calls.push(`create:${deviceId}:${key}`);
        return workspace;
      },
      update: async (id, revision) => {
        calls.push(`update:${id}:${revision}`);
        return { ...workspace, id };
      },
      remove: async (id, revision) => {
        calls.push(`remove:${id}:${revision}`);
      },
    },
    workspaceBrowser: {
      listRoots: async (deviceId) =>
        ({
          roots: [
            {
              id: "root-1",
              label: "Projects",
              location: `loc_${"l".repeat(43)}`,
              policyRevision: "policy-1",
            },
          ],
          deviceId,
        }) as never,
      listChildren: async (deviceId, location, cursor) => {
        calls.push(`children:${deviceId}:${location}:${cursor ?? ""}`);
        return { rootId: "root-1", label: "Projects", breadcrumbs: [], entries: [] };
      },
      createSelection: async (deviceId, location) => {
        calls.push(`selection:${deviceId}:${location}`);
        return {
          selection: `sel_${"s".repeat(43)}`,
          displayName: "Projects",
          expiresAt: new Date(60_000).toISOString(),
        };
      },
    },
    chats: {
      ...(options.agentSlider ? { supportsAgentSlider: true } : {}),
      ...(options.newWorktrees
        ? {
            supportsNewWorktrees: true,
            moveToNewWorktree: async (
              deviceId: string,
              id: string,
              revision: string,
              key: string,
              body: unknown,
            ) => {
              calls.push(
                `chat-new-worktree:${deviceId}:${id}:${revision}:${key}:${JSON.stringify(body)}`,
              );
              return {
                chat: { ...chat, id, workspaceId: "workspace-worktree" },
                branch: "aiden/fix-the-login-bug",
              };
            },
          }
        : {}),
      list: async (workspaceId) => {
        calls.push(`chat-list:${workspaceId ?? ""}`);
        return { chats: [chat] };
      },
      classify: async (id) => {
        calls.push(`chat-classify:${id}`);
        if (options.chatClassification === "missing") {
          throw new AidenRemoteServiceError("not_found", "This Aiden chat no longer exists.", 404);
        }
        if (options.chatClassification === "error") throw new Error("metadata unavailable");
        return options.botChat
          ? {
              botId: "bot-1",
            }
          : {};
      },
      authorizeRetainedBotChat,
      runMutation: async <T>(
        deviceId: string,
        id: string,
        classification: { botId?: string; botArchived?: true },
        action: () => Promise<T>,
      ): Promise<T> => {
        calls.push(`chat-mutation:${id}`);
        if (
          classification.botId &&
          !(await authorizeRetainedBotChat({
            deviceId,
            chatId: id,
            botId: classification.botId,
            access: "write",
          }))
        ) {
          throw new AidenRemoteServiceError("not_found", "This Aiden chat no longer exists.", 404);
        }
        return action();
      },
      get: async (id) => {
        calls.push(`chat-get:${id}`);
        if (options.chatPayloadError === "reconciling") {
          throw new AidenRemoteServiceError(
            "operation_in_progress",
            "This chat is still reconciling.",
            409,
            true,
          );
        }
        return { ...chat, id };
      },
      create: async (deviceId, key) => {
        calls.push(`chat-create:${deviceId}:${key}`);
        return chat;
      },
      rename: async (id, revision) => {
        calls.push(`chat-rename:${id}:${revision}`);
        return { ...chat, id, title: "Renamed" };
      },
      move: async (deviceId, id, revision, key) => {
        if (options.botChat) {
          throw new AidenRemoteServiceError("not_found", "This Aiden chat no longer exists.", 404);
        }
        calls.push(`chat-move:${deviceId}:${id}:${revision}:${key}`);
        return { ...chat, id, workspaceId: "workspace-2" };
      },
      remove: async (id, revision) => {
        calls.push(`chat-remove:${id}:${revision}`);
      },
      startTurn: async (deviceId, id, key) => {
        calls.push(`turn:${deviceId}:${id}:${key}`);
        return {
          turnId: "turn-1",
          streamId: "stream-1",
          status: "accepted" as const,
          message: {
            id: "message-1",
            role: "user" as const,
            text: "Hello",
            createdAt: new Date(3_000).toISOString(),
          },
        };
      },
      uploadAttachment: async (deviceId, id) => {
        calls.push(`attachment-upload:${deviceId}:${id}`);
        return {
          id: `att_${"a".repeat(43)}`,
          name: "fixture.png",
          mimeType: "image/png",
          kind: "image" as const,
          size: 12,
          expiresAt: new Date(60_000).toISOString(),
        };
      },
      removeAttachment: async (deviceId, id, attachmentId) => {
        calls.push(`attachment-remove:${deviceId}:${id}:${attachmentId}`);
      },
      attachmentContent: async (id, attachmentId) => {
        calls.push(`attachment-content:${id}:${attachmentId}`);
        return { bytes: Buffer.from("fixture"), mimeType: "image/png" };
      },
      ...(options.messagesWindow
        ? {
            messagesWindow: async (id: string, input: { before?: string; limit: number }) => {
              calls.push(`messages-window:${id}:${input.before ?? ""}:${input.limit}`);
              const { id: _id, messages: _messages, revision, ...metadata } = chat;
              return { chatId: id, revision, messages: [], hasOlder: false, ...metadata };
            },
          }
        : {}),
      ...(options.visualViewer
        ? {
            supportsVisualViewer: true,
            visualDocument: async (
              id: string,
              visualId: string,
              appearance: { scheme: string; preset: string },
            ) => {
              calls.push(
                `visual-document:${id}:${visualId}:${appearance.scheme}:${appearance.preset}`,
              );
              if (visualId === "missing")
                throw new AidenRemoteServiceError("not_found", "This visual is unavailable.", 404);
              return `<!DOCTYPE html><title>${visualId}</title>${"<p>chart</p>".repeat(400)}`;
            },
          }
        : {}),
      ...(options.browserRecordings
        ? {
            supportsBrowserRecordings: true,
            browserRecording: async (id: string, recordingId: string) => {
              calls.push(`browser-recording:${id}:${recordingId}`);
              if (!recordingId.startsWith("recording-"))
                throw new AidenRemoteServiceError(
                  "not_found",
                  "This recording is no longer on your computer.",
                  404,
                );
              return { bytes: Buffer.from("fake mp4"), mimeType: "video/mp4" };
            },
          }
        : {}),
      ...(options.forks
        ? {
            supportsForks: true,
            supportsForkSummaries: options.forks === "summary",
            supportsContinueInNewChat: options.continueInNewChat === true,
            fork: async (
              deviceId: string,
              id: string,
              revision: string,
              key: string,
              body: unknown,
            ) => {
              calls.push(`chat-fork:${deviceId}:${id}:${revision}:${key}:${JSON.stringify(body)}`);
              return { chat: { ...chat, id: "fork-1" } } as never;
            },
            retryForkSummary: async (id: string) => {
              calls.push(`fork-summary-retry:${id}`);
              return chat as never;
            },
            skipForkSummary: async (id: string) => {
              calls.push(`fork-summary-skip:${id}`);
              return chat as never;
            },
            cancelForkSummary: async (id: string) => {
              calls.push(`fork-summary-cancel:${id}`);
              return { cancelled: true };
            },
          }
        : {}),
      ...(options.triage
        ? {
            supportsTriage: true,
            setTriage: async (deviceId: string, id: string, key: string, body: unknown) => {
              calls.push(`chat-triage:${deviceId}:${id}:${key}:${JSON.stringify(body)}`);
              return {
                chatId: id,
                revision: 1,
                updatedAt: new Date(3_000).toISOString(),
                doneAt: new Date(3_000).toISOString(),
              };
            },
          }
        : {}),
      ...(options.contextPressure
        ? {
            supportsContextPressure: true,
            contextPressure: async (
              id: string,
              selection?: { providerId: string; modelId: string },
            ) => {
              calls.push(
                `context-pressure:${id}:${selection ? `${selection.providerId}/${selection.modelId}` : "chat-model"}`,
              );
              return options.contextPressure as never;
            },
          }
        : {}),
      ...(options.skillsAvailable === false
        ? {}
        : {
            supportsSkills: options.skillsAvailable !== "unwired",
            chatSkillCatalog: async (deviceId, id) => {
              calls.push(`skill-catalog:${deviceId}:${id}`);
              return {
                skills: [
                  {
                    invocationId: `sk1_${"a".repeat(43)}`,
                    name: "review-code",
                    description: "Review changes.",
                    source: "workspace" as const,
                    available: true,
                  },
                ],
              };
            },
          }),
    },
    chatProgress:
      options.progressAvailable === false
        ? undefined
        : {
            taskSnapshot: async (_deviceId, chatId) => {
              calls.push(`task-snapshot:${chatId}`);
              return {
                version: 1,
                chatId,
                availability: "ready" as const,
                epoch: "epoch_fixture_01",
                revision: 3,
                updatedAt: new Date(4_000).toISOString(),
                tasks: [],
              };
            },
            agentRoster: async (_deviceId, chatId, turnId) => {
              calls.push(`agent-roster:${chatId}:${turnId ?? ""}`);
              return {
                version: 1,
                chatId,
                ...(turnId === undefined ? {} : { turnId }),
                availability: "ready" as const,
                epoch: "epoch_fixture_01",
                revision: 2,
                updatedAt: new Date(4_000).toISOString(),
                agents: [],
              };
            },
            ...(options.agentInterruptAvailable === false
              ? {}
              : {
                  interruptAgent: async (deviceId: string, chatId: string, agentId: string) => {
                    calls.push(`agent-interrupt:${deviceId}:${chatId}:${agentId}`);
                    return {
                      version: 1 as const,
                      chatId,
                      availability: "ready" as const,
                      epoch: "epoch_fixture_01",
                      revision: 5,
                      updatedAt: new Date(4_000).toISOString(),
                      agents: [],
                    };
                  },
                  supportsAgentControl: true,
                  steerAgent: async (
                    deviceId: string,
                    chatId: string,
                    agentId: string,
                    instruction: string,
                  ) => {
                    calls.push(`agent-steer:${deviceId}:${chatId}:${agentId}:${instruction}`);
                    return {
                      version: 1 as const,
                      chatId,
                      availability: "ready" as const,
                      epoch: "epoch_fixture_01",
                      revision: 6,
                      updatedAt: new Date(4_000).toISOString(),
                      agents: [],
                    };
                  },
                  retryAgent: async (deviceId: string, chatId: string, agentId: string) => {
                    calls.push(`agent-retry:${deviceId}:${chatId}:${agentId}`);
                    return {
                      version: 1 as const,
                      chatId,
                      availability: "ready" as const,
                      epoch: "epoch_fixture_01",
                      revision: 7,
                      updatedAt: new Date(4_000).toISOString(),
                      agents: [],
                    };
                  },
                  detachAgent: async (deviceId: string, chatId: string, agentId: string) => {
                    calls.push(`agent-detach:${deviceId}:${chatId}:${agentId}`);
                    return {
                      version: 1 as const,
                      chatId,
                      availability: "ready" as const,
                      epoch: "epoch_fixture_01",
                      revision: 8,
                      updatedAt: new Date(4_000).toISOString(),
                      agents: [],
                    };
                  },
                  discardAgentWorktree: async (
                    deviceId: string,
                    chatId: string,
                    agentId: string,
                    confirmed: true,
                  ) => {
                    calls.push(
                      `agent-discard:${deviceId}:${chatId}:${agentId}:${String(confirmed)}`,
                    );
                    return {
                      version: 1 as const,
                      chatId,
                      availability: "ready" as const,
                      epoch: "epoch_fixture_01",
                      revision: 9,
                      updatedAt: new Date(4_000).toISOString(),
                      agents: [],
                    };
                  },
                  supportsAgentQuestions: true,
                  answerAgentQuestion: async (
                    deviceId: string,
                    chatId: string,
                    agentId: string,
                    questionId: string,
                    reply: string,
                  ) => {
                    calls.push(
                      `agent-question-answer:${deviceId}:${chatId}:${agentId}:${questionId}:${reply}`,
                    );
                    return {
                      version: 1 as const,
                      chatId,
                      availability: "ready" as const,
                      epoch: "epoch_fixture_01",
                      revision: 10,
                      updatedAt: new Date(4_000).toISOString(),
                      agents: [],
                    };
                  },
                  supportsWorkflowResume: true,
                  resumeWorkflow: async (deviceId: string, chatId: string, workflowId: string) => {
                    calls.push(`workflow-resume:${deviceId}:${chatId}:${workflowId}`);
                    return {
                      version: 1 as const,
                      chatId,
                      availability: "ready" as const,
                      epoch: "epoch_fixture_01",
                      revision: 11,
                      updatedAt: new Date(4_000).toISOString(),
                      agents: [],
                    };
                  },
                }),
            openEvents: async (_deviceId, chatId, grants, after, response) => {
              calls.push(`progress-events:${chatId}:${after}:${[...grants].join(",")}`);
              response.writeHead(200, { "content-type": "text/event-stream" });
              response.end();
            },
          },
    ...(options.providers ? { providers: options.providers } : {}),
    ...(options.spending ? { spending: options.spending } : {}),
    ...(options.backgroundJobs ? { backgroundJobs: options.backgroundJobs } : {}),
    ...(options.botNeedsYou ? { botNeedsYou: options.botNeedsYou } : {}),
    ...(options.botRecency ? { botRecency: options.botRecency } : {}),
    ...(options.workspaceArtifacts ? { workspaceArtifacts: options.workspaceArtifacts } : {}),
    ...(options.hostKind ? { hostKind: options.hostKind } : {}),
    ...(options.hostOs ? { hostOs: options.hostOs } : {}),
    ...(options.liveVoice ? { liveVoice: options.liveVoice } : {}),
    ...(options.inboxHints ? { inboxHints: options.inboxHints } : {}),
    models: {
      list: async () => ({
        providers: [
          {
            id: "provider-1",
            label: "Provider",
            models: [{ id: "model-1", label: "Model", supportsImages: true }],
          },
        ],
        defaults: { providerId: "provider-1", modelId: "model-1" },
      }),
    },
    usage: {
      summary: async (range) => ({
        range,
        startDate: "2026-07-21",
        endDate: "2026-08-19",
        totals: {
          requests: 12,
          completedRequests: 11,
          failedRequests: 1,
          cancelledRequests: 0,
          reportedTokenRequests: 10,
          unmeteredRequests: 2,
          localRequests: 3,
          costedRequests: 8,
          unpricedHostedRequests: 1,
          hostedCostUsd: 1.25,
          activeDays: 4,
          currentStreak: 2,
          longestStreak: 3,
          tokens: {
            input: 100,
            output: 50,
            cacheRead: 10,
            cacheWrite: 2,
            reasoning: 8,
            total: 170,
          },
        },
        days: [],
        models: [],
      }),
    },
    bots: {
      ...(options.botMessaging
        ? {
            supportsBotMessaging: true,
            updateMessaging: async (input: unknown) => {
              calls.push(`bots:messaging:${JSON.stringify(input)}`);
              return input as { enabled: boolean };
            },
          }
        : {}),
      ...(options.chatActivity ? { supportsChatActivity: true } : {}),
      list: async () => {
        calls.push("bots:list");
        const {
          instructions: _instructions,
          access: _access,
          botMessaging: _messaging,
          ...summary
        } = botDetail;
        return {
          bots: [summary],
          maxBots: 256,
          ...(options.botMessaging ? { messaging: { enabled: true } } : {}),
        };
      },
      get: async (botId) => {
        calls.push(`bots:get:${botId}`);
        return {
          ...botDetail,
          id: botId,
          access: { ...botAccess, botId },
          ...detailChatActivity,
        };
      },
      create: async (deviceId, key, body) => {
        calls.push(`bots:create:${deviceId}:${key}`);
        createBodies.push(body);
        return { ...botDetail, ...detailChatActivity };
      },
      updateIdentity: async (botId, revision) => {
        calls.push(`bots:update:${botId}:${revision}`);
        return { ...botDetail, id: botId, revision: "bot_revision_2", ...detailChatActivity };
      },
      delete: async (botId, revision) => {
        calls.push(`bots:delete:${botId}:${revision}`);
      },
      capabilityCatalog: async (deviceId, botId) => {
        calls.push(`bots:catalog:${deviceId}:${botId ?? "generic"}`);
        if (botId === "bot-missing") {
          throw new AidenRemoteServiceError("not_found", "This Bot no longer exists.", 404);
        }
        return {
          revision: "bot_catalog_revision_1",
          providers: [],
          fileScopes: [],
          shellAvailable: true,
          connections: [],
          skills:
            botId === undefined
              ? []
              : [{ id: `skill_saved_${botId}`, label: "Saved skill", available: false }],
          skillsEnabled: false,
          otherCapabilities: [],
        };
      },
      updateAccess: async (deviceId, botId, revision) => {
        calls.push(`bots:access:${deviceId}:${botId}:${revision}`);
        return { ...botAccess, botId, revision: "bot_policy_revision_2" };
      },
      createChat: async (deviceId, botId, key) => {
        calls.push(`bots:chat:${deviceId}:${botId}:${key}`);
        return { ...chat, botId };
      },
      listConversations: async (deviceId, input) => {
        calls.push(`bots:conversations:${deviceId}:${input.query ?? ""}`);
        return {
          conversations: [
            {
              chatId: "chat-1",
              botId: "bot-1",
              title: "Plan",
              activityState: "waiting_for_approval" as const,
              canRespondToApproval: true,
              createdAt: new Date(1_000).toISOString(),
              updatedAt: new Date(2_000).toISOString(),
              revision: "chat_revision_1",
            },
          ],
        };
      },
      putAvatar: async (deviceId, botId, revision, key) => {
        calls.push(`bots:avatar:put:${deviceId}:${botId}:${revision}:${key}`);
        return {
          assetRevision: `avatar_revision_${"a".repeat(32)}`,
          mimeType: "image/png" as const,
          width: 512 as const,
          height: 512 as const,
          byteSize: 7,
        };
      },
      deleteAvatar: async (botId, revision) => {
        calls.push(`bots:avatar:delete:${botId}:${revision}`);
        return { ...botDetail, id: botId, ...detailChatActivity };
      },
      avatarContent: async (botId, assetRevision) => {
        calls.push(`bots:avatar:content:${botId}:${assetRevision}`);
        return {
          metadata: {
            assetRevision,
            mimeType: "image/png" as const,
            width: 512 as const,
            height: 512 as const,
            byteSize: 7,
          },
          bytes: Buffer.from("pngdata"),
        };
      },
    },
    ...(options.botSessions ? { botSessions: options.botSessions } : {}),
    ...(options.botAllowed ? { botAllowed: options.botAllowed } : {}),
    ...(options.approvalSettings ? { approvalSettings: options.approvalSettings } : {}),
    ...(options.streamsOverride
      ? { streams: options.streamsOverride }
      : options.streamsAvailable === false
        ? {}
        : {
            streams: {
              streamChatId: () => "chat-1",
              status: (_deviceId, streamId) => ({
                streamId,
                chatId: "chat-1",
                turnId: "turn-1",
                state: "running" as const,
                lastSequence: 2,
                updatedAt: new Date(4_000).toISOString(),
              }),
              pendingApproval: (_deviceId, streamId, approvalOptions) => ({
                approvalId: "approval-1",
                streamId,
                chatId: "chat-1",
                summary: "Run a reviewed command",
                toolCallId: "tool-1",
                toolName: "bash",
                expiresAt: new Date(60_000).toISOString(),
                canAllow: options.approvalCanAllow ?? false,
                ...(approvalOptions?.scheduleCard ? { schedule: SCHEDULE_CARD } : {}),
              }),
              approvalRequiredCapability: () => options.approvalRequiredCapability,
              cancel: async (deviceId, streamId, _key) => {
                calls.push(`cancel:${deviceId}:${streamId}`);
                return {
                  streamId,
                  chatId: "chat-1",
                  turnId: "turn-1",
                  state: "running" as const,
                  lastSequence: 2,
                  updatedAt: new Date(4_000).toISOString(),
                };
              },
              ...(options.runInputAvailable === false
                ? {}
                : {
                    supportsRunInput: () => true,
                    submitInput: async (
                      deviceId: string,
                      streamId: string,
                      input: { mode: "steer" | "queue"; text: string },
                      _key: string,
                      runAccess?: (
                        chatId: string,
                        action: () => Promise<AidenRemoteStreamInputResult>,
                      ) => Promise<AidenRemoteStreamInputResult>,
                    ) => {
                      calls.push(`input:${deviceId}:${streamId}:${input.mode}`);
                      const result = {
                        streamId,
                        chatId: "chat-1",
                        turnId: "turn-1",
                        mode: input.mode,
                        status: "admitted" as const,
                        queue: input.mode === "steer" ? ("steer" as const) : ("follow-up" as const),
                        committed: true,
                        messageId: "message-remote-input-1",
                      };
                      if (runAccess) {
                        return runAccess("chat-1", async () => result);
                      }
                      return result;
                    },
                  }),
              ...(options.questionsAvailable === false || options.progressAvailable === false
                ? {}
                : {
                    supportsQuestionPrompts: () => true,
                    pendingQuestion: (_deviceId: string, streamId: string) => ({
                      promptId: "q-prompt-1",
                      streamId,
                      chatId: "chat-1",
                      toolCallId: "tool-2",
                      questions: [
                        {
                          question: "Which chamfer?",
                          header: "Chamfer",
                          multiSelect: false,
                          options: [
                            { label: "0.5 mm", description: "Standard." },
                            { label: "1.0 mm", description: "Heavy." },
                          ],
                        },
                      ],
                      expiresAt: new Date(60_000).toISOString(),
                    }),
                    respondQuestion: async (
                      deviceId: string,
                      promptId: string,
                      input: { cancelled: boolean },
                      _key: string,
                      runAccess?: (
                        chatId: string,
                        action: () => Promise<{ promptId: string; resolvedAt: string }>,
                      ) => Promise<{ promptId: string; resolvedAt: string }>,
                    ) => {
                      calls.push(`question:${deviceId}:${promptId}:${input.cancelled}`);
                      const result = { promptId, resolvedAt: new Date(6_000).toISOString() };
                      if (runAccess) {
                        return runAccess("chat-1", async () => result);
                      }
                      return result;
                    },
                  }),
              respondApproval: async (
                deviceId,
                approvalId,
                decision,
                _key,
                runAccess?: (
                  chatId: string,
                  action: () => Promise<{
                    approvalId: string;
                    decision: "allow" | "deny";
                    resolvedAt: string;
                  }>,
                ) => Promise<{
                  approvalId: string;
                  decision: "allow" | "deny";
                  resolvedAt: string;
                }>,
                scope?: "once" | "chat" | "always",
              ) => {
                const result = {
                  approvalId,
                  decision,
                  ...(scope ? { scope } : {}),
                  resolvedAt: new Date(5_000).toISOString(),
                };
                const action = async () => {
                  calls.push(
                    `approval:${deviceId}:${approvalId}:${decision}${scope ? `:${scope}` : ""}`,
                  );
                  return result;
                };
                if (runAccess) {
                  return runAccess("chat-1", action);
                }
                return action();
              },
              openEvents: (_deviceId, streamId, after, response) => {
                calls.push(`events:${streamId}:${after}`);
                const data = JSON.stringify({ streamId, sequence: after + 1 });
                response.writeHead(200, { "content-type": "text/event-stream" });
                response.end(`id: ${after + 1}\ndata: ${data}\n\n`);
              },
            },
          }),
    files: {
      children: async (deviceId, workspaceId, directoryId, cursor) => {
        calls.push(
          `file-page:${deviceId}:${workspaceId}:${directoryId ?? "root"}:${cursor ?? "first"}`,
        );
        return {
          snapshotId: "files-page",
          entries: [],
          truncated: false,
          maxEntries: 4_000 as const,
          maxDepth: 20 as const,
          directoryPath: "",
        };
      },
      list: async (deviceId, workspaceId) => {
        calls.push(`files:${deviceId}:${workspaceId}`);
        return {
          snapshotId: "files-snapshot-1",
          entries: [
            {
              id: `file_${"f".repeat(43)}`,
              displayPath: "Sources/App.swift",
              name: "App.swift",
              kind: "file" as const,
              size: 12,
              language: "Swift",
            },
          ],
          truncated: false,
          maxEntries: 4_000 as const,
          maxDepth: 20 as const,
        };
      },
      read: async (deviceId, workspaceId, fileId) => {
        calls.push(`file-read:${deviceId}:${workspaceId}:${fileId}`);
        return {
          id: fileId,
          displayPath: "Sources/App.swift",
          content: "let value = 1\n",
          version: "a".repeat(64),
          truncated: false as const,
        };
      },
      write: async (deviceId, workspaceId, fileId) => {
        calls.push(`file-write:${deviceId}:${workspaceId}:${fileId}`);
        return {
          id: fileId,
          displayPath: "Sources/App.swift",
          content: "let value = 2\n",
          version: "b".repeat(64),
          truncated: false as const,
        };
      },
    },
    git: {
      review: async (deviceId, workspaceId) => {
        calls.push(`git-review:${deviceId}:${workspaceId}`);
        return {
          operationId: "op-review",
          status: "snapshot",
          snapshotId: `snap_${"s".repeat(43)}`,
          result: { kind: "review", branch: "main", uncommitted: 0, files: [] },
        } as never;
      },
      diff: async () => ({}) as never,
      branches: async () => ({}) as never,
      checkout: async () => ({}) as never,
      createBranch: async () => ({}) as never,
      commit: async () => ({}) as never,
      pushCapability: async () => ({}) as never,
      push: async () => ({}) as never,
      compare: async () => ({}) as never,
      comparisonDiff: async () => ({}) as never,
      worktrees: async (deviceId, workspaceId) => {
        calls.push(`git-worktrees:${deviceId}:${workspaceId}`);
        return {
          operationId: "op-worktrees",
          status: "snapshot",
          result: { kind: "worktrees", worktrees: [] },
        } as never;
      },
      createWorktree: async (deviceId, workspaceId, key) => {
        calls.push(`git-worktree-create:${deviceId}:${workspaceId}:${key}`);
        return {
          operationId: "op-worktree-create",
          status: "succeeded",
          result: {
            kind: "mutation",
            message: "Created managed worktree.",
            workspaceId: "workspace-2",
          },
        } as never;
      },
      deleteManagedWorktree: async (deviceId, workspaceId, revision, key) => {
        calls.push(`git-worktree-delete:${deviceId}:${workspaceId}:${revision}:${key}`);
        return {
          operationId: "op-worktree-delete",
          status: "succeeded",
          result: { kind: "mutation", message: "Removed managed worktree.", workspaceId },
        } as never;
      },
    },
    schedules: {
      list: async (deviceId) => {
        calls.push(`schedule-list:${deviceId}`);
        return { tasks: [] };
      },
      get: async () => ({}) as never,
      create: async (deviceId, key) => {
        calls.push(`schedule-create:${deviceId}:${key}`);
        return { id: "task-1", revision: "rev-task-1" } as never;
      },
      update: async () => ({}) as never,
      remove: async (taskId, revision) => {
        calls.push(`schedule-remove:${taskId}:${revision}`);
      },
      pause: async (deviceId, taskId, revision, key) => {
        calls.push(`schedule-pause:${deviceId}:${taskId}:${revision}:${key}`);
        return { id: taskId, revision: "rev-task-2" } as never;
      },
      resume: async () => ({}) as never,
      run: async (deviceId, taskId, revision, key) => {
        calls.push(`schedule-run:${deviceId}:${taskId}:${revision}:${key}`);
        return {
          taskId,
          runId: "run-1",
          status: "accepted" as const,
          acceptedAt: new Date(1_000).toISOString(),
        };
      },
      runs: async (taskId) => {
        calls.push(`schedule-runs:${taskId}`);
        return { runs: [] };
      },
      notifications: async (since) => {
        calls.push(`schedule-notifications:${since ?? ""}`);
        return { notifications: [], now: 2_000 };
      },
      preview: () => ({ dates: [new Date(2_000).toISOString()] }),
      scripts: async (deviceId, workspaceId) => {
        calls.push(`schedule-scripts:${deviceId}:${workspaceId ?? ""}`);
        return { scripts: [{ id: `script_${"s".repeat(43)}`, name: "daily.sh" }] };
      },
      mcpServers: async () => ({ servers: [{ id: "mcp-1", name: "GitHub" }] }),
      settings: async () => ({
        revision: "rev-settings",
        enabled: true,
        defaultMode: "llm" as const,
        defaultPermission: "read-only" as const,
        defaultMcpEnabled: false,
        defaultNotify: true,
        defaultTimezone: "UTC",
      }),
      updateSettings: async () => ({}) as never,
      ...(options.keepAwake ?? {}),
    },
    pairing: {
      manualBootstrap: () => ({
        kind: "aiden-manual-pairing-v1",
        protocolVersion: 1,
        sessionId: `pairing_${"s".repeat(32)}`,
        expiresAt: new Date(301_000).toISOString(),
        salt: Buffer.alloc(16, 1).toString("base64url"),
        nonce: Buffer.alloc(12, 2).toString("base64url"),
        ciphertext: Buffer.from("sealed").toString("base64url"),
        tag: Buffer.alloc(16, 3).toString("base64url"),
      }),
      exchange: async () => ({
        protocolVersion: 1,
        instanceId: "instance-1",
        deviceId: "device-1",
        credential: "b".repeat(43),
        capabilities: ["server:read" as const],
        endpoint: "https://aiden.example.test/api/aiden/v1",
        serverSpkiSha256: `sha256/${Buffer.alloc(32).toString("base64")}`,
      }),
    },
    ...(options.speechAvailable === false
      ? {}
      : {
          speech: {
            status: async () => {
              calls.push("speech:status");
              return speechStatus;
            },
            select: async (body) => {
              calls.push(`speech:select:${JSON.stringify(body)}`);
              return speechStatus;
            },
            startDownload: async (modelId) => {
              calls.push(`speech:download:${modelId}`);
              return speechStatus;
            },
            cancelDownload: async (modelId) => {
              calls.push(`speech:cancel:${modelId}`);
              return speechStatus;
            },
            deleteModel: async (modelId) => {
              calls.push(`speech:delete:${modelId}`);
              return speechStatus;
            },
            transcribe: async (body) => {
              calls.push(`speech:transcribe:${typeof body}`);
              return { text: "Hello from the Mac", modelId: "parakeet-v3" };
            },
          },
        }),
    connectionMode: () => "lan",
    now: () => 1_000,
    log: (entry) => logs.push(entry),
    ...(options.simulators ? { simulators: options.simulators } : {}),
    ...(options.platform ? { platform: options.platform } : {}),
    ...(options.lastEventLoopStall ? { lastEventLoopStall: options.lastEventLoopStall } : {}),
    ...(typeof options.hostFeed === "object" ? { hostFeed: options.hostFeed } : {}),
    ...(options.hostFeed === true
      ? {
          hostFeed: {
            open: async (device, cursor, response) => {
              calls.push(`host-feed:${device.id}:${cursor ?? ""}`);
              response.writeHead(200, { "content-type": "text/event-stream" });
              response.end();
            },
          },
        }
      : {}),
    ...(typeof options.hostRuns === "object" ? { hostRuns: options.hostRuns } : {}),
    ...(options.hostRuns === true
      ? {
          hostRuns: {
            chatIdForRun: (runId) => {
              if (runId !== "run-1") {
                throw new AidenRemoteServiceError(
                  "run_gone",
                  "This run is no longer available.",
                  404,
                );
              }
              return "chat-1";
            },
            currentRunId: () => "run-1",
            currentPendingPrompt: (chatId) => {
              calls.push(`run-prompt:${chatId}`);
              return {
                protocolVersion: 1 as const,
                chatId,
                runId: "run-1",
                state: "needs_approval" as const,
                approvals: [
                  {
                    approvalId: "approval-1",
                    toolCallId: "tool-1",
                    toolName: "bash",
                    summary: "Run npm test",
                    canAllow: true,
                    scopes: ["once"],
                  },
                ],
                questions: [],
              };
            },
            openRunEvents: (device, runId, after, response, _admit, checkpoint) => {
              calls.push(
                `run-events:${device.id}:${runId}:${after}${checkpoint ? ":checkpoint" : ""}`,
              );
              response.writeHead(200, { "content-type": "text/event-stream" });
              response.end();
            },
            cancel: async (deviceId, runId, key, access) =>
              access("chat-1", async () => {
                calls.push(`run-cancel:${deviceId}:${runId}:${key}`);
                return {
                  runId,
                  chatId: "chat-1",
                  state: "cancelled" as const,
                  cancelRequested: true,
                };
              }),
            respondApproval: async (deviceId, runId, approvalId, _body, key, access) =>
              access("chat-1", async () => {
                calls.push(`run-approval:${deviceId}:${runId}:${approvalId}:${key}`);
                return {
                  runId,
                  approvalId,
                  decision: "deny" as const,
                  resolvedAt: new Date(1_000).toISOString(),
                };
              }),
            respondQuestion: async () => {
              throw new Error("unused");
            },
            submitInput: async () => {
              throw new Error("unused");
            },
          },
        }
      : {}),
    ...(options.botRoutineWebhook ? { botRoutineWebhook: options.botRoutineWebhook } : {}),
    ...(options.taskTriggerWebhook ? { taskTriggerWebhook: options.taskTriggerWebhook } : {}),
  };
  const handler = createAidenRemoteRequestHandler(dependencies);
  const server = createServer(handler);
  server.on("upgrade", createAidenRemoteUpgradeHandler(dependencies));
  await new Promise<void>((resolve, reject) => {
    server.once("error", reject);
    server.listen(0, "127.0.0.1", resolve);
  });
  const address = server.address();
  if (!address || typeof address === "string") throw new Error("test server did not bind");
  return {
    base: `http://127.0.0.1:${address.port}/api/aiden/v1`,
    logs,
    calls,
    createBodies,
    close: () =>
      new Promise<void>((resolve, reject) =>
        server.close((error) => (error ? reject(error) : resolve())),
      ),
  };
}

test("health is the only unauthenticated read and server projection requires both headers", async () => {
  const app = await fixture();
  try {
    const health = await fetch(`${app.base}/health`);
    assert.equal(health.status, 200);
    assert.deepEqual(await health.json(), { ok: true, protocolVersion: 1 });

    const unauthenticated = await fetch(`${app.base}/server`);
    assert.equal(unauthenticated.status, 400);
    assert.equal((await unauthenticated.json()).error.code, "invalid_request");

    const authenticated = await fetch(`${app.base}/server`, {
      headers: {
        authorization: `Bearer ${"a".repeat(43)}`,
        "aiden-protocol-version": "1",
      },
    });
    assert.equal(authenticated.status, 200);
    const server = await authenticated.json();
    assert.equal(server.instanceId, "instance-1");
    assert.equal(server.name, "Studio Mac");
    assert.equal(server.connectionMode, "lan");
    assert.deepEqual(server.capabilities, ["server:read"]);
    assert.equal(server.deviceName, "iPhone");
    assert.equal("serverCapabilities" in server, false);
    assert.equal(JSON.stringify(server).includes("credential"), false);
  } finally {
    await app.close();
  }
});

test("Bot-aware server projection separates supported capabilities from device grants", async () => {
  const app = await fixture({
    capabilities: ["server:read"],
    acceptsBotCapabilities: true,
  });
  try {
    const response = await fetch(`${app.base}/server`, {
      headers: {
        authorization: `Bearer ${"a".repeat(43)}`,
        "aiden-protocol-version": "1",
      },
    });
    assert.equal(response.status, 200);
    const server = await response.json();
    assert.deepEqual(server.capabilities, ["server:read"]);
    assert.equal(server.serverCapabilities.includes("bot:read"), true);
    assert.equal(server.serverCapabilities.includes("bot:write"), true);
    assert.equal(server.serverCapabilities.includes("tasks:read"), false);
    assert.equal(server.serverCapabilities.includes("agents:read"), false);
    assert.notDeepEqual(server.serverCapabilities, server.capabilities);
  } finally {
    await app.close();
  }
});

test("visual documents are served to chat readers as revalidatable, compressible HTML", async () => {
  const headers = {
    authorization: `Bearer ${"a".repeat(43)}`,
    "aiden-protocol-version": "1",
  };
  const app = await fixture({ capabilities: ["server:read", "chat:read"], visualViewer: true });
  try {
    const server = await (await fetch(`${app.base}/server`, { headers })).json();
    assert.equal(server.features.includes("chat-visual-viewer-v1"), true);

    const url = `${app.base}/chats/chat-1/visuals/html-1/document`;
    const response = await fetch(`${url}?scheme=dark&theme=moss`, {
      headers: { ...headers, "accept-encoding": "identity" },
    });
    assert.equal(response.status, 200);
    assert.equal(response.headers.get("content-type"), "text/html; charset=utf-8");
    assert.equal(response.headers.get("content-security-policy"), VISUAL_VIEWER_CSP);
    assert.equal(response.headers.get("cache-control"), "no-store");
    assert.equal(response.headers.get("content-encoding"), null);
    const body = await response.text();
    assert.match(body, /^<!DOCTYPE html><title>html-1<\/title>/u);
    assert.equal(Number(response.headers.get("content-length")), Buffer.byteLength(body));
    assert.ok(app.calls.includes("visual-document:chat-1:html-1:dark:moss"));

    const etag = response.headers.get("etag");
    assert.ok(etag);
    const unchanged = await fetch(`${url}?scheme=dark&theme=moss`, {
      headers: { ...headers, "if-none-match": etag },
    });
    assert.equal(unchanged.status, 304);
    assert.equal(await unchanged.text(), "");

    // Defaults: light Aiden; an unknown preset falls back the same way.
    await (await fetch(`${url}?theme=aurora`, { headers })).arrayBuffer();
    assert.ok(app.calls.includes("visual-document:chat-1:html-1:light:aiden"));

    const zipped = await new Promise<{ encoding: string | undefined; text: string }>(
      (resolve, reject) => {
        const target = new URL(url);
        const request = httpRequest(
          {
            hostname: target.hostname,
            port: target.port,
            path: target.pathname,
            headers: { ...headers, "accept-encoding": "gzip" },
          },
          (incoming) => {
            const chunks: Buffer[] = [];
            incoming.on("data", (chunk: Buffer) => chunks.push(chunk));
            incoming.on("end", () =>
              resolve({
                encoding: incoming.headers["content-encoding"],
                text: gunzipSync(Buffer.concat(chunks)).toString("utf8"),
              }),
            );
            incoming.on("error", reject);
          },
        );
        request.on("error", reject);
        request.end();
      },
    );
    assert.equal(zipped.encoding, "gzip");
    assert.equal(zipped.text, body);

    for (const query of [
      "scheme=sepia",
      "theme=Bad%20Theme",
      "scheme=dark&verbose=1",
      "scheme=dark&scheme=light",
    ]) {
      const invalid = await fetch(`${url}?${query}`, { headers });
      assert.equal(invalid.status, 400, query);
      assert.equal((await invalid.json()).error.code, "invalid_request", query);
    }
    const missing = await fetch(`${app.base}/chats/chat-1/visuals/missing/document`, { headers });
    assert.equal(missing.status, 404);
    assert.equal((await missing.json()).error.code, "not_found");
  } finally {
    await app.close();
  }

  const unreadable = await fixture({ capabilities: ["server:read"], visualViewer: true });
  try {
    const denied = await fetch(`${unreadable.base}/chats/chat-1/visuals/html-1/document`, {
      headers,
    });
    assert.equal(denied.status, 403);
    assert.equal(
      unreadable.calls.some((call) => call.startsWith("visual-document:")),
      false,
    );
  } finally {
    await unreadable.close();
  }

  const older = await fixture({ capabilities: ["server:read", "chat:read"] });
  try {
    const server = await (await fetch(`${older.base}/server`, { headers })).json();
    assert.equal(server.features.includes("chat-visual-viewer-v1"), false);
    const unavailable = await fetch(`${older.base}/chats/chat-1/visuals/html-1/document`, {
      headers,
    });
    assert.equal(unavailable.status, 404);
  } finally {
    await older.close();
  }
});

test("browser recordings are served to chat readers as no-store video", async () => {
  const headers = { authorization: `Bearer ${"a".repeat(43)}`, "aiden-protocol-version": "1" };
  const recording = "recording-0f1e2d3c-4b5a-4678-9abc-def012345678";
  const app = await fixture({
    capabilities: ["server:read", "chat:read"],
    browserRecordings: true,
  });
  try {
    const server = await (await fetch(`${app.base}/server`, { headers })).json();
    assert.equal(server.features.includes("chat-browser-recordings-v1"), true);
    const response = await fetch(`${app.base}/chats/chat-1/recordings/${recording}`, { headers });
    assert.equal(response.status, 200);
    assert.equal(response.headers.get("content-type"), "video/mp4");
    assert.equal(response.headers.get("cache-control"), "no-store");
    assert.equal(response.headers.get("x-content-type-options"), "nosniff");
    assert.equal(Buffer.from(await response.arrayBuffer()).toString(), "fake mp4");
    assert.ok(app.calls.includes(`browser-recording:chat-1:${recording}`));
    const missing = await fetch(`${app.base}/chats/chat-1/recordings/elsewhere`, { headers });
    assert.equal(missing.status, 404);
  } finally {
    await app.close();
  }

  const unreadable = await fixture({ capabilities: ["server:read"], browserRecordings: true });
  try {
    assert.equal(
      (await fetch(`${unreadable.base}/chats/chat-1/recordings/${recording}`, { headers })).status,
      403,
    );
    assert.equal(
      unreadable.calls.some((call) => call.startsWith("browser-recording:")),
      false,
    );
  } finally {
    await unreadable.close();
  }

  const cli = await fixture({ capabilities: ["server:read", "chat:read"] });
  try {
    const server = await (await fetch(`${cli.base}/server`, { headers })).json();
    assert.equal(server.features.includes("chat-browser-recordings-v1"), false);
    assert.equal(
      (await fetch(`${cli.base}/chats/chat-1/recordings/${recording}`, { headers })).status,
      404,
    );
  } finally {
    await cli.close();
  }
});

test("chat:jobs is offered while the host runs background jobs, and a holder lists a chat's jobs and stops one", async () => {
  const { AidenRemoteBackgroundJobService } = await import("./aiden-remote-background-jobs.js");
  const headers = { authorization: `Bearer ${"a".repeat(43)}`, "aiden-protocol-version": "1" };
  const now = Date.now();
  const views: BackgroundJobView[] = [
    {
      id: "job_00000001",
      chatId: "chat-1",
      workspaceId: "workspace-1",
      command: "npm run build",
      state: "failed",
      exitCode: 1,
      startedAt: now - 90_000,
      endedAt: now - 60_000,
      outputBytes: 10,
    },
    {
      id: "job_1a2b3c4d",
      chatId: "chat-1",
      workspaceId: "workspace-1",
      command: "npm run dev",
      description: "Run the dev server",
      state: "running",
      startedAt: now - 120_000,
      outputBytes: 10,
      ports: [5173],
    },
    {
      id: "job_5e6f7a8b",
      chatId: "chat-1",
      workspaceId: "workspace-1",
      command: "node api.js &",
      origin: "command",
      state: "running",
      startedAt: now - 5_000,
      outputBytes: 0,
      ports: [3000],
    },
  ];
  const stopped: string[] = [];
  const jobs = new AidenRemoteBackgroundJobService({
    list: (chatId) => (chatId === "chat-1" ? views.map((view) => ({ ...view })) : []),
    stop: async (chatId, jobId) => {
      stopped.push(`${chatId}:${jobId}`);
      const view = views.find((job) => job.id === jobId)!;
      Object.assign(view, {
        state: "stopped",
        endReason: "person",
        endedAt: Date.now(),
        ports: undefined,
      });
    },
  });
  const negotiate = {
    method: "POST",
    headers: { ...headers, "content-type": "application/json" },
    body: JSON.stringify({ accepts: ["chat:jobs"] }),
  };
  for (const wired of [true, false]) {
    const app = await fixture({
      capabilities: ["server:read", "chat:read", "chat:write"],
      acceptsProgressCapabilities: true,
      deviceType: "iphone",
      ...(wired ? { backgroundJobs: jobs } : {}),
    });
    try {
      const server = await (await fetch(`${app.base}/server`, { headers })).json();
      assert.equal(server.serverCapabilities.includes("chat:jobs"), wired);
      assert.equal(
        server.features.some((feature: string) => feature.includes("job")),
        false,
        "no feature token is spent on it",
      );
      const listed = await fetch(`${app.base}/chats/chat-1/jobs`, { headers });
      // Unwired hosts have no route; a wired host refuses a device that has not opted in.
      assert.equal(listed.status, wired ? 403 : 404);
      assert.equal(
        (await fetch(`${app.base}/device/capabilities`, negotiate)).status,
        wired ? 200 : 404,
      );
    } finally {
      await app.close();
    }
  }

  const reader = await fixture({
    capabilities: ["server:read", "chat:read", "chat:jobs"],
    deviceType: "android",
    backgroundJobs: jobs,
  });
  const holder = await fixture({
    capabilities: ["server:read", "chat:read", "chat:write", "chat:jobs"],
    deviceType: "iphone",
    backgroundJobs: jobs,
  });
  const stop = (base: string, jobId: string, body = "{}") =>
    fetch(`${base}/chats/chat-1/jobs/${jobId}/stop`, {
      method: "POST",
      headers: { ...headers, "content-type": "application/json" },
      body,
    });
  try {
    const list = parseAidenRemoteBackgroundJobs(
      await (await fetch(`${reader.base}/chats/chat-1/jobs`, { headers })).json(),
    );
    assert.deepEqual(
      list.jobs.map((job) => job.id),
      ["job_5e6f7a8b", "job_1a2b3c4d", "job_00000001"],
      "running first, newest first",
    );
    assert.deepEqual(
      list.jobs.map((job) => job.ports),
      [[3000], [5173], []],
    );
    assert.equal(list.jobs[0]!.fromCommand, true);
    assert.equal(list.jobs[1]!.label, "Run the dev server");
    assert.equal(list.jobs[2]!.exitCode, 1);

    assert.equal(
      (await stop(reader.base, "job_1a2b3c4d")).status,
      403,
      "stopping needs chat:write",
    );
    assert.equal(
      (await stop(holder.base, "job_1a2b3c4d", JSON.stringify({ force: true }))).status,
      400,
    );
    const unknown = await stop(holder.base, "job_99999999");
    assert.equal(unknown.status, 404);
    assert.equal((await unknown.json()).error.code, "not_found");
    assert.deepEqual(stopped, []);

    const after = parseAidenRemoteBackgroundJobs(
      await (await stop(holder.base, "job_1a2b3c4d")).json(),
    );
    assert.deepEqual(stopped, ["chat-1:job_1a2b3c4d"]);
    const job = after.jobs.find((entry) => entry.id === "job_1a2b3c4d")!;
    assert.deepEqual([job.state, job.endReason, job.ports], ["stopped", "person", []]);
  } finally {
    await reader.close();
    await holder.close();
  }
});

test("chat:new-worktree is offered while the host makes worktrees, and a holder with Git write moves an empty chat into one", async () => {
  const headers = { authorization: `Bearer ${"a".repeat(43)}`, "aiden-protocol-version": "1" };
  const negotiate = {
    method: "POST",
    headers: { ...headers, "content-type": "application/json" },
    body: JSON.stringify({ accepts: ["chat:new-worktree"] }),
  };
  const send = (
    base: string,
    extra: Record<string, string> = {},
    body = JSON.stringify({ text: "Fix the login bug" }),
  ) =>
    fetch(`${base}/chats/chat-1/worktree`, {
      method: "POST",
      headers: {
        ...headers,
        "content-type": "application/json",
        "if-match": "rev-1",
        "idempotency-key": "new-worktree-key-0001",
        ...extra,
      },
      body,
    });
  for (const wired of [true, false]) {
    const app = await fixture({
      capabilities: ["server:read", "chat:read", "chat:write", "git:write"],
      acceptsProgressCapabilities: true,
      deviceType: "iphone",
      newWorktrees: wired,
    });
    try {
      const server = await (await fetch(`${app.base}/server`, { headers })).json();
      assert.equal(server.serverCapabilities.includes("chat:new-worktree"), wired);
      assert.equal(
        server.features.some((feature: string) => feature.includes("worktree")),
        false,
        "no feature token is spent on it",
      );
      // Unwired hosts have no route; a wired host refuses a device that has not opted in.
      assert.equal((await send(app.base)).status, wired ? 403 : 404);
      assert.equal(
        (await fetch(`${app.base}/device/capabilities`, negotiate)).status,
        wired ? 200 : 404,
      );
      assert.ok(!app.calls.some((call) => call.startsWith("chat-new-worktree")));
    } finally {
      await app.close();
    }
  }

  const noGit = await fixture({
    capabilities: ["server:read", "chat:read", "chat:write", "chat:new-worktree"],
    deviceType: "android",
    newWorktrees: true,
  });
  const holder = await fixture({
    capabilities: ["server:read", "chat:read", "chat:write", "git:write", "chat:new-worktree"],
    deviceType: "iphone",
    newWorktrees: true,
  });
  try {
    assert.equal((await send(noGit.base)).status, 403, "making a worktree is a Git write");
    assert.equal(
      (await send(holder.base, { "if-match": "" })).status,
      400,
      "the chat's revision is required",
    );
    const moved = await send(holder.base);
    assert.equal(moved.status, 200);
    const body = parseAidenRemoteChatNewWorktreeResponse(await moved.json());
    assert.equal(body.chat.workspaceId, "workspace-worktree");
    assert.equal(body.branch, "aiden/fix-the-login-bug");
    assert.ok(
      holder.calls.includes(
        `chat-new-worktree:device-authorized-12345678:chat-1:rev-1:new-worktree-key-0001:{"text":"Fix the login bug"}`,
      ),
    );
  } finally {
    await noGit.close();
    await holder.close();
  }
});

test("phones read a chat's and a Bot's spending and allow more once per tap", async () => {
  const { AidenRemoteSpendingService } = await import("./aiden-remote-spending.js");
  const { SpendingService } = await import("./spending-service.js");
  const headers = { authorization: `Bearer ${"a".repeat(43)}`, "aiden-protocol-version": "1" };
  const ledger = new SpendingService({
    persistence: { load: async () => undefined, save: async () => {} },
    settings: async () => ({ chatUsd: 5, botMonthUsd: 20 }),
    broadcast: () => {},
  });
  await ledger.record({ kind: "chat", id: "chat-1" }, 5.37);
  const spending = new AidenRemoteSpendingService({
    spending: ledger,
    requireBot: async (botId) => {
      if (botId !== "bot-1")
        throw new AidenRemoteServiceError("not_found", "This Bot no longer exists.", 404);
    },
  });
  const app = await fixture({
    capabilities: ["server:read", "chat:read", "chat:write", "bot:read", "bot:write"],
    acceptsBotCapabilities: true,
    deviceType: "iphone",
    spending,
  });
  const allowMore = (path: string, revision: string, body: unknown = {}) =>
    fetch(`${app.base}${path}`, {
      method: "POST",
      headers: { ...headers, "content-type": "application/json", "if-match": revision },
      body: JSON.stringify(body),
    });
  try {
    const server = await (await fetch(`${app.base}/server`, { headers })).json();
    assert.equal(server.features.includes("spending-limits-v1"), true);

    const reached = parseAidenRemoteSpendingStatus(
      await (await fetch(`${app.base}/chats/chat-1/spending`, { headers })).json(),
    );
    assert.equal(reached.spending?.state, "reached");
    assert.equal(reached.spending?.spentUsd, 5.37);
    assert.equal(reached.spending?.allowMoreUsd, 5);

    const allowed = await allowMore(
      "/chats/chat-1/spending/allow-more",
      reached.spending!.revision,
    );
    assert.equal(allowed.status, 200);
    const after = parseAidenRemoteSpendingStatus(await allowed.json());
    assert.deepEqual([after.spending?.state, after.spending?.allowedUsd], ["under", 10]);
    assert.equal(
      await ledger.block({ kind: "chat", id: "chat-1" }),
      undefined,
      "the chat may send again",
    );

    // The same tap again (a retry, or a second phone) adds nothing.
    const repeated = await allowMore(
      "/chats/chat-1/spending/allow-more",
      reached.spending!.revision,
    );
    assert.equal(repeated.status, 409);
    const conflict = await repeated.json();
    assert.equal(conflict.error.code, "revision_conflict");
    assert.equal(conflict.error.details.currentRevision, after.spending?.revision);
    assert.equal((await ledger.status("chat", "chat-1"))?.extraUsd, 5);

    const badBody = await allowMore("/chats/chat-1/spending/allow-more", after.spending!.revision, {
      amountUsd: 100,
    });
    assert.equal(badBody.status, 400);
    const noRevision = await fetch(`${app.base}/chats/chat-1/spending/allow-more`, {
      method: "POST",
      headers: { ...headers, "content-type": "application/json" },
      body: "{}",
    });
    assert.equal(noRevision.status, 400);

    const bot = parseAidenRemoteSpendingStatus(
      await (await fetch(`${app.base}/bots/bot-1/spending`, { headers })).json(),
    );
    assert.deepEqual(
      [bot.spending?.period, bot.spending?.state, bot.spending?.limitUsd],
      ["month", "under", 20],
    );
    assert.ok(bot.spending?.periodStart && bot.spending.periodEnd);
    // Allow more acts only at or near the limit.
    const early = parseAidenRemoteSpendingStatus(
      await (await allowMore("/bots/bot-1/spending/allow-more", bot.spending!.revision)).json(),
    );
    assert.equal(early.spending?.allowedUsd, 20);
    const missing = await fetch(`${app.base}/bots/bot-gone/spending`, { headers });
    assert.equal(missing.status, 404);
  } finally {
    await app.close();
  }

  const readOnly = await fixture({
    capabilities: ["server:read", "chat:read"],
    deviceType: "iphone",
    spending,
  });
  try {
    assert.equal((await fetch(`${readOnly.base}/chats/chat-1/spending`, { headers })).status, 200);
    const denied = await fetch(`${readOnly.base}/chats/chat-1/spending/allow-more`, {
      method: "POST",
      headers: { ...headers, "content-type": "application/json", "if-match": "sp_any" },
      body: "{}",
    });
    assert.equal(denied.status, 403);
  } finally {
    await readOnly.close();
  }

  const unwired = await fixture({
    capabilities: ["server:read", "chat:read"],
    deviceType: "iphone",
  });
  try {
    const server = await (await fetch(`${unwired.base}/server`, { headers })).json();
    assert.equal(server.features.includes("spending-limits-v1"), false);
    assert.equal((await fetch(`${unwired.base}/chats/chat-1/spending`, { headers })).status, 404);
  } finally {
    await unwired.close();
  }
});

test("stream inputs advertise the run-input feature and gate on chat:write", async () => {
  const headers = {
    authorization: `Bearer ${"a".repeat(43)}`,
    "aiden-protocol-version": "1",
  };
  const app = await fixture({
    capabilities: ["server:read", "chat:read", "chat:write"],
  });
  try {
    const server = await (await fetch(`${app.base}/server`, { headers })).json();
    assert.equal(server.features.includes("chat-run-input-v1"), true);

    const missingKey = await fetch(`${app.base}/streams/stream-1/inputs`, {
      method: "POST",
      headers: { ...headers, "content-type": "application/json" },
      body: JSON.stringify({ mode: "steer", text: "Now." }),
    });
    assert.equal(missingKey.status, 400);
    assert.equal(
      app.calls.some((call) => call.startsWith("input:")),
      false,
    );

    const admitted = await fetch(`${app.base}/streams/stream-1/inputs`, {
      method: "POST",
      headers: {
        ...headers,
        "content-type": "application/json",
        "idempotency-key": "input-steer-key-0001",
      },
      body: JSON.stringify({ mode: "steer", text: "Prefer the cached path." }),
    });
    assert.equal(admitted.status, 200);
    const receipt = await admitted.json();
    assert.equal(receipt.status, "admitted");
    assert.equal(receipt.queue, "steer");
    assert.equal(receipt.committed, true);
    assert.equal(
      app.calls.some((call) => call === "input:device-authorized-12345678:stream-1:steer"),
      true,
    );
  } finally {
    await app.close();
  }

  const readOnly = await fixture({ capabilities: ["server:read", "chat:read"] });
  try {
    const denied = await fetch(`${readOnly.base}/streams/stream-1/inputs`, {
      method: "POST",
      headers: {
        ...headers,
        "content-type": "application/json",
        "idempotency-key": "input-readonly-key-01",
      },
      body: JSON.stringify({ mode: "steer", text: "Denied." }),
    });
    assert.equal(denied.status, 403);
    assert.equal(
      readOnly.calls.some((call) => call.startsWith("input:")),
      false,
    );
  } finally {
    await readOnly.close();
  }

  const unavailable = await fixture({
    capabilities: ["server:read", "chat:read", "chat:write"],
    runInputAvailable: false,
  });
  try {
    const server = await (await fetch(`${unavailable.base}/server`, { headers })).json();
    assert.equal(server.features.includes("chat-run-input-v1"), false);
    const missing = await fetch(`${unavailable.base}/streams/stream-1/inputs`, {
      method: "POST",
      headers: {
        ...headers,
        "content-type": "application/json",
        "idempotency-key": "input-absent-key-0001",
      },
      body: JSON.stringify({ mode: "queue", text: "Not wired." }),
    });
    assert.equal(missing.status, 404);
  } finally {
    await unavailable.close();
  }
});

test("chat progress reads and its dedicated stream require negotiated grants", async () => {
  const headers = {
    authorization: `Bearer ${"a".repeat(43)}`,
    "aiden-protocol-version": "1",
  };
  const legacy = await fixture({
    capabilities: ["server:read", "chat:read", "tasks:read"],
  });
  try {
    const serverResponse = await fetch(`${legacy.base}/server`, { headers });
    assert.equal(serverResponse.status, 200);
    const server = await serverResponse.json();
    assert.deepEqual(server.capabilities, ["server:read", "chat:read"]);
    assert.equal("serverCapabilities" in server, false);
    assert.equal(server.features.includes("chat-tasks-v1"), true);
    assert.equal(server.features.includes("chat-agents-v1"), true);

    const taskResponse = await fetch(`${legacy.base}/chats/chat-1/tasks`, { headers });
    assert.equal(taskResponse.status, 403);
    const eventsResponse = await fetch(`${legacy.base}/chats/chat-1/progress/events?after=0`, {
      headers,
    });
    assert.equal(eventsResponse.status, 403);
    assert.equal(
      legacy.calls.some((call) => call.startsWith("task-snapshot:")),
      false,
    );
    assert.equal(
      legacy.calls.some((call) => call.startsWith("progress-events:")),
      false,
    );
  } finally {
    await legacy.close();
  }

  const negotiated = await fixture({
    capabilities: ["server:read", "chat:read", "tasks:read", "agents:read"],
    acceptsProgressCapabilities: true,
  });
  try {
    const serverResponse = await fetch(`${negotiated.base}/server`, { headers });
    assert.equal(serverResponse.status, 200);
    const server = await serverResponse.json();
    assert.equal(server.serverCapabilities.includes("tasks:read"), true);
    assert.equal(server.serverCapabilities.includes("agents:read"), true);
    assert.equal(server.features.includes("chat-tasks-v1"), true);
    assert.equal(server.features.includes("chat-agents-v1"), true);

    const tasks = await fetch(`${negotiated.base}/chats/chat-1/tasks`, { headers });
    assert.equal(tasks.status, 200);
    assert.deepEqual(await tasks.json(), {
      version: 1,
      chatId: "chat-1",
      availability: "ready",
      epoch: "epoch_fixture_01",
      revision: 3,
      updatedAt: new Date(4_000).toISOString(),
      tasks: [],
    });

    const agents = await fetch(`${negotiated.base}/chats/chat-1/agents`, { headers });
    assert.equal(agents.status, 200);
    assert.deepEqual(await agents.json(), {
      version: 1,
      chatId: "chat-1",
      availability: "ready",
      epoch: "epoch_fixture_01",
      revision: 2,
      updatedAt: new Date(4_000).toISOString(),
      agents: [],
    });

    const historical = await fetch(`${negotiated.base}/chats/chat-1/agents?turnId=turn-archive`, {
      headers,
    });
    assert.equal(historical.status, 200);
    assert.equal((await historical.json()).turnId, "turn-archive");
    assert.equal(negotiated.calls.includes("agent-roster:chat-1:turn-archive"), true);

    const duplicateQuery = await fetch(
      `${negotiated.base}/chats/chat-1/agents?turnId=turn-1&turnId=turn-2`,
      { headers },
    );
    assert.equal(duplicateQuery.status, 400);

    const progressEvents = await fetch(`${negotiated.base}/chats/chat-1/progress/events?after=7`, {
      headers,
    });
    assert.equal(progressEvents.status, 200);
    await progressEvents.text();
    assert.equal(
      negotiated.calls.includes("progress-events:chat-1:7:tasks:read,agents:read"),
      true,
    );
  } finally {
    await negotiated.close();
  }
});

test("bot chats still require bot authority on progress reads and events", async () => {
  const headers = {
    authorization: `Bearer ${"a".repeat(43)}`,
    "aiden-protocol-version": "1",
  };
  // A device with negotiated progress grants but no bot:read can never reach
  // a retained bot chat's progress projections.
  const withoutBotRead = await fixture({
    botChat: true,
    capabilities: ["server:read", "chat:read", "tasks:read", "agents:read"],
    acceptsProgressCapabilities: true,
  });
  try {
    for (const path of [
      "/chats/chat-1/tasks",
      "/chats/chat-1/agents",
      "/chats/chat-1/progress/events?after=0",
    ]) {
      const denied = await fetch(`${withoutBotRead.base}${path}`, { headers });
      assert.equal(denied.status, 404, path);
      await denied.text();
    }
    assert.equal(
      withoutBotRead.calls.some(
        (call) =>
          call.startsWith("task-snapshot:") ||
          call.startsWith("agent-roster:") ||
          call.startsWith("progress-events:"),
      ),
      false,
    );
  } finally {
    await withoutBotRead.close();
  }

  // bot:read alone is not enough: the retained bot chat authorization must
  // also pass before any progress projection or stream opens.
  const unauthorized = await fixture({
    botChat: true,
    acceptsBotCapabilities: true,
    acceptsProgressCapabilities: true,
    capabilities: ["server:read", "chat:read", "bot:read", "tasks:read", "agents:read"],
    botChatAuthorization: () => false,
  });
  try {
    for (const path of [
      "/chats/chat-1/tasks",
      "/chats/chat-1/agents",
      "/chats/chat-1/progress/events?after=0",
    ]) {
      const denied = await fetch(`${unauthorized.base}${path}`, { headers });
      assert.equal(denied.status, 404, path);
      await denied.text();
    }
    assert.equal(
      unauthorized.calls.some(
        (call) =>
          call.startsWith("task-snapshot:") ||
          call.startsWith("agent-roster:") ||
          call.startsWith("progress-events:"),
      ),
      false,
    );
  } finally {
    await unauthorized.close();
  }

  // A fully authorized bot chat serves progress projections through the same
  // negotiated-grant path as a workspace chat.
  const authorized = await fixture({
    botChat: true,
    acceptsBotCapabilities: true,
    acceptsProgressCapabilities: true,
    appControls: {
      enabled: async () => true,
      get: async () => {
        throw new Error("Bot controls must not read");
      },
      apply: async () => {
        throw new Error("Bot controls must not write");
      },
    },
    capabilities: [
      "server:read",
      "chat:read",
      "bot:read",
      "tasks:read",
      "agents:read",
      "app-controls:read",
    ],
    botChatAuthorization: (request) => request.botId === "bot-1" && request.access === "read",
  });
  try {
    const tasks = await fetch(`${authorized.base}/chats/chat-1/tasks`, { headers });
    assert.equal(tasks.status, 200);
    await tasks.json();
    const agents = await fetch(`${authorized.base}/chats/chat-1/agents`, { headers });
    assert.equal(agents.status, 200);
    await agents.json();
    const events = await fetch(`${authorized.base}/chats/chat-1/progress/events?after=0`, {
      headers,
    });
    assert.equal(events.status, 200);
    await events.text();
    assert.equal(
      authorized.calls.includes("task-snapshot:chat-1") &&
        authorized.calls.includes("agent-roster:chat-1:") &&
        authorized.calls.includes("progress-events:chat-1:0:tasks:read,agents:read"),
      true,
    );
  } finally {
    await authorized.close();
  }
});

test("agent interrupt requires chat write, the negotiated agents grant, and a wired stop path", async () => {
  const headers = {
    authorization: `Bearer ${"a".repeat(43)}`,
    "aiden-protocol-version": "1",
  };
  const interruptPath = "/chats/chat-1/agents/agent_public_01/interrupt";
  const interruptCalls = (calls: string[]) =>
    calls.filter((call) => call.startsWith("agent-interrupt:"));

  const negotiated = await fixture({
    capabilities: ["server:read", "chat:read", "chat:write", "agents:read"],
    acceptsProgressCapabilities: true,
  });
  try {
    const server = await (await fetch(`${negotiated.base}/server`, { headers })).json();
    assert.equal(server.features.includes("chat-agent-interrupt-v1"), true);

    const stopped = await fetch(`${negotiated.base}${interruptPath}`, { method: "POST", headers });
    assert.equal(stopped.status, 200);
    const roster = await stopped.json();
    assert.equal(roster.chatId, "chat-1");
    assert.equal(roster.revision, 5);
    assert.deepEqual(interruptCalls(negotiated.calls), [
      "agent-interrupt:device-authorized-12345678:chat-1:agent_public_01",
    ]);
    // Bot-free chats still go through the chat mutation gate.
    assert.equal(negotiated.calls.includes("chat-classify:chat-1"), true);

    const wrongMethod = await fetch(`${negotiated.base}${interruptPath}`, { headers });
    assert.equal(wrongMethod.status, 404);
    await wrongMethod.text();
    const withQuery = await fetch(`${negotiated.base}${interruptPath}?force=1`, {
      method: "POST",
      headers,
    });
    assert.equal(withQuery.status, 400);
    await withQuery.text();
    assert.equal(interruptCalls(negotiated.calls).length, 1);
  } finally {
    await negotiated.close();
  }

  // A read-only device can watch agents but never stop them.
  const readOnly = await fixture({
    capabilities: ["server:read", "chat:read", "agents:read"],
    acceptsProgressCapabilities: true,
  });
  try {
    const denied = await fetch(`${readOnly.base}${interruptPath}`, { method: "POST", headers });
    assert.equal(denied.status, 403);
    assert.equal((await denied.json()).error.code, "capability_denied");
    assert.equal(interruptCalls(readOnly.calls).length, 0);
  } finally {
    await readOnly.close();
  }

  // chat:write alone cannot target an agent the device was never allowed to see.
  const writerWithoutRoster = await fixture({
    capabilities: ["server:read", "chat:read", "chat:write", "tasks:read"],
    acceptsProgressCapabilities: true,
  });
  try {
    const denied = await fetch(`${writerWithoutRoster.base}${interruptPath}`, {
      method: "POST",
      headers,
    });
    assert.equal(denied.status, 403);
    assert.equal((await denied.json()).error.code, "capability_denied");
    assert.equal(interruptCalls(writerWithoutRoster.calls).length, 0);
  } finally {
    await writerWithoutRoster.close();
  }

  // A Mac without the stop path neither advertises nor serves the route.
  const unwired = await fixture({
    capabilities: ["server:read", "chat:read", "chat:write", "agents:read"],
    acceptsProgressCapabilities: true,
    agentInterruptAvailable: false,
  });
  try {
    const server = await (await fetch(`${unwired.base}/server`, { headers })).json();
    assert.equal(server.features.includes("chat-agents-v1"), true);
    assert.equal(server.features.includes("chat-agent-interrupt-v1"), false);
    const missing = await fetch(`${unwired.base}${interruptPath}`, { method: "POST", headers });
    assert.equal(missing.status, 404);
    assert.equal((await missing.json()).error.code, "not_found");
  } finally {
    await unwired.close();
  }

  // Retained bot chats additionally require bot write authority.
  const botReader = await fixture({
    botChat: true,
    acceptsBotCapabilities: true,
    acceptsProgressCapabilities: true,
    capabilities: ["server:read", "chat:read", "chat:write", "bot:read", "agents:read"],
    botChatAuthorization: () => true,
  });
  try {
    const denied = await fetch(`${botReader.base}${interruptPath}`, { method: "POST", headers });
    assert.equal(denied.status, 404);
    await denied.text();
    assert.equal(interruptCalls(botReader.calls).length, 0);
  } finally {
    await botReader.close();
  }
});

test("progress stream forwards only the granted progress projections", async () => {
  const app = await fixture({
    capabilities: ["server:read", "chat:read", "tasks:read"],
    acceptsProgressCapabilities: true,
  });
  try {
    const response = await fetch(`${app.base}/chats/chat-1/progress/events`, {
      headers: {
        authorization: `Bearer ${"a".repeat(43)}`,
        "aiden-protocol-version": "1",
      },
    });
    assert.equal(response.status, 200);
    await response.text();
    assert.equal(app.calls.includes("progress-events:chat-1:0:tasks:read"), true);
  } finally {
    await app.close();
  }
});

test("progress support is advertised and upgraded only when the Mac can serve it", async () => {
  const headers = {
    authorization: `Bearer ${"a".repeat(43)}`,
    "aiden-protocol-version": "1",
    "content-type": "application/json",
  };
  const unsupported = await fixture({
    capabilities: ["server:read", "chat:read", "tasks:read", "agents:read"],
    acceptsProgressCapabilities: true,
    progressAvailable: false,
  });
  try {
    const serverResponse = await fetch(`${unsupported.base}/server`, { headers });
    assert.equal(serverResponse.status, 200);
    const server = await serverResponse.json();
    assert.deepEqual(server.serverCapabilities, [
      "server:read",
      "chat:read",
      "chat:write",
      "approval:respond",
      "workspace:read",
      "workspace:browse",
      "workspace:manage",
      "files:read",
      "files:write",
      "git:read",
      "git:write",
      "schedule:read",
      "schedule:write",
      "schedule:cards",
      "approval:cards",
      "approval:plain-words",
      "attachments:raw",
      "stream:snapshot-reasons",
      "skills:invoke",
    ]);
    assert.equal(server.features.includes("chat-tasks-v1"), false);
    assert.equal(server.features.includes("chat-agents-v1"), false);
    assert.equal(server.features.includes("chat-skills-v1"), true);

    const read = await fetch(`${unsupported.base}/chats/chat-1/tasks`, { headers });
    assert.equal(read.status, 404);
    const upgrade = await fetch(`${unsupported.base}/device/capabilities`, {
      method: "POST",
      headers,
      body: JSON.stringify({ accepts: ["tasks:read"] }),
    });
    assert.equal(upgrade.status, 404);
    assert.equal(
      unsupported.calls.some((call) => call.startsWith("device-capabilities:")),
      false,
    );
  } finally {
    await unsupported.close();
  }
});

test("an authenticated client can refresh only its own display identity", async () => {
  const app = await fixture();
  const headers = {
    authorization: `Bearer ${"a".repeat(43)}`,
    "aiden-protocol-version": "1",
    "content-type": "application/json",
  };
  try {
    const response = await fetch(`${app.base}/device/identity`, {
      method: "PATCH",
      headers,
      body: JSON.stringify({ name: "  Sambit’s   iPhone  " }),
    });
    assert.equal(response.status, 200);
    assert.deepEqual(await response.json(), { name: "Sambit’s iPhone" });
    assert.deepEqual(app.calls, ["device-identity:device-authorized-12345678:Sambit’s iPhone"]);

    const unexpectedField = await fetch(`${app.base}/device/identity`, {
      method: "PATCH",
      headers,
      body: JSON.stringify({ name: "Phone", cloudId: "not-accepted" }),
    });
    assert.equal(unexpectedField.status, 400);

    const controlCharacter = await fetch(`${app.base}/device/identity`, {
      method: "PATCH",
      headers,
      body: JSON.stringify({ name: "Bad\u0000Name" }),
    });
    assert.equal(controlCharacter.status, 400);
  } finally {
    await app.close();
  }
});

test("post-pairing capability upgrade accepts only the progress vocabulary", async () => {
  const app = await fixture();
  const headers = {
    authorization: `Bearer ${"a".repeat(43)}`,
    "aiden-protocol-version": "1",
    "content-type": "application/json",
  };
  try {
    const response = await fetch(`${app.base}/device/capabilities`, {
      method: "POST",
      headers,
      body: JSON.stringify({ accepts: ["tasks:read", "agents:read"] }),
    });
    assert.equal(response.status, 200);
    assert.deepEqual(await response.json(), {
      capabilities: ["server:read", "tasks:read", "agents:read"],
    });
    assert.deepEqual(app.calls, [
      "device-capabilities:device-authorized-12345678:tasks:read,agents:read",
    ]);

    for (const accepts of [
      ["bot:read"],
      ["chat:write"],
      ["server:read"],
      ["tasks:read", "tasks:read"],
      ["unknown:read"],
      [],
    ]) {
      const rejected = await fetch(`${app.base}/device/capabilities`, {
        method: "POST",
        headers,
        body: JSON.stringify({ accepts }),
      });
      assert.equal(rejected.status, 400, JSON.stringify(accepts));
    }

    const unexpectedField = await fetch(`${app.base}/device/capabilities`, {
      method: "POST",
      headers,
      body: JSON.stringify({ accepts: ["tasks:read"], deviceId: "other" }),
    });
    assert.equal(unexpectedField.status, 400);
    assert.deepEqual(app.calls, [
      "device-capabilities:device-authorized-12345678:tasks:read,agents:read",
    ]);
  } finally {
    await app.close();
  }
});

test("capability upgrade requires server:read and a live device", async () => {
  const denied = await fixture({ authenticate: "denied" });
  const headers = {
    authorization: `Bearer ${"a".repeat(43)}`,
    "aiden-protocol-version": "1",
    "content-type": "application/json",
  };
  try {
    const response = await fetch(`${denied.base}/device/capabilities`, {
      method: "POST",
      headers,
      body: JSON.stringify({ accepts: ["tasks:read"] }),
    });
    assert.equal(response.status, 403);
  } finally {
    await denied.close();
  }

  const revoked = await fixture({ authenticate: "revoked" });
  try {
    const response = await fetch(`${revoked.base}/device/capabilities`, {
      method: "POST",
      headers,
      body: JSON.stringify({ accepts: ["tasks:read"] }),
    });
    assert.equal(response.status, 403);
  } finally {
    await revoked.close();
  }
});

test("Bot grants do not imply support-vocabulary negotiation for a legacy device", async () => {
  const app = await fixture({ capabilities: ["server:read", "bot:read"] });
  try {
    const response = await fetch(`${app.base}/server`, {
      headers: {
        authorization: `Bearer ${"a".repeat(43)}`,
        "aiden-protocol-version": "1",
      },
    });
    assert.equal(response.status, 200);
    const server = await response.json();
    assert.deepEqual(server.capabilities, ["server:read"]);
    assert.equal("serverCapabilities" in server, false);
  } finally {
    await app.close();
  }
});

test("authenticated Bot routes enforce the frozen CRUD, access, chat, and delete contract", async () => {
  const app = await fixture({
    capabilities: ["bot:read", "bot:write", "chat:read", "chat:write"],
    acceptsBotCapabilities: true,
  });
  const headers = {
    authorization: `Bearer ${"a".repeat(43)}`,
    "aiden-protocol-version": "1",
  };
  const jsonHeaders = { ...headers, "content-type": "application/json" };
  try {
    assert.equal((await fetch(`${app.base}/bots`, { headers })).status, 200);
    // Retired surfaces are gone: archive/restore, favorites, chat capabilities and the archived list query.
    assert.equal((await fetch(`${app.base}/bots?includeArchived=true`, { headers })).status, 400);
    assert.equal((await fetch(`${app.base}/bot-capabilities`, { headers })).status, 200);
    assert.equal((await fetch(`${app.base}/bot-favorites`, { headers })).status, 404);
    assert.equal((await fetch(`${app.base}/chats/chat-1/capabilities`, { headers })).status, 404);
    assert.equal(
      (
        await fetch(`${app.base}/bots/bot-1/restore`, {
          method: "POST",
          headers: {
            ...headers,
            "if-match": "bot_revision_2",
            "idempotency-key": "bot-restore-key-001",
          },
        })
      ).status,
      404,
    );

    const created = await fetch(`${app.base}/bots`, {
      method: "POST",
      headers: { ...jsonHeaders, "idempotency-key": "bot-create-key-0001" },
      body: JSON.stringify({
        name: "Planner",
        purpose: "Plans",
        instructions: "Plan carefully.",
        avatar: { version: 1, shape: "orb", color: "sky" },
        access: {
          accessMode: "full",
          catalogRevision: "bot_catalog_revision_1",
          confirmedForeground: true,
        },
      }),
    });
    assert.equal(created.status, 201);

    assert.equal((await fetch(`${app.base}/bots/bot-1`, { headers })).status, 200);
    assert.equal(
      (
        await fetch(`${app.base}/bots/bot-1`, {
          method: "PATCH",
          headers: { ...jsonHeaders, "if-match": "bot_revision_1" },
          body: JSON.stringify({ name: "Updated" }),
        })
      ).status,
      200,
    );
    assert.equal(
      (
        await fetch(`${app.base}/bots/bot-1/capabilities`, {
          method: "PATCH",
          headers: { ...jsonHeaders, "if-match": "bot_policy_revision_1" },
          body: JSON.stringify({
            accessMode: "full",
            catalogRevision: "bot_catalog_revision_1",
            confirmedForeground: true,
          }),
        })
      ).status,
      200,
    );
    assert.equal(
      (
        await fetch(`${app.base}/bots/bot-1/chats`, {
          method: "POST",
          headers: { ...jsonHeaders, "idempotency-key": "bot-chat-key-00001" },
          body: JSON.stringify({}),
        })
      ).status,
      201,
    );
    const deleted = await fetch(`${app.base}/bots/bot-1`, {
      method: "DELETE",
      headers: { ...headers, "if-match": "bot_revision_2" },
    });
    assert.equal(deleted.status, 204);

    assert.deepEqual(
      app.calls.filter((call) => call.startsWith("bots:")),
      [
        "bots:list",
        "bots:catalog:device-authorized-12345678:generic",
        "bots:create:device-authorized-12345678:bot-create-key-0001",
        "bots:get:bot-1",
        "bots:update:bot-1:bot_revision_1",
        "bots:access:device-authorized-12345678:bot-1:bot_policy_revision_1",
        "bots:chat:device-authorized-12345678:bot-1:bot-chat-key-00001",
        "bots:delete:bot-1:bot_revision_2",
      ],
    );
  } finally {
    await app.close();
  }
});

test("Bot session routes pass their request keys through to the durable session service", async () => {
  const seen: string[] = [];
  const state = { state: "running" as const, interrupted: false };
  const session = {
    supportsRoutines: true,
    supportsPresets: true,
    supportsConnectionRequests: true,
    session: async (botId: string) => {
      seen.push(`session:${botId}`);
      return { botId, epoch: "epoch_1", seq: 0, ...state, entries: [], hasOlder: false };
    },
    openEvents: async () => {},
    send: async (deviceId: string, botId: string, key: string) => {
      seen.push(`send:${deviceId}:${botId}:${key}`);
      return { submissionId: "sub_1", deduped: false, ...state };
    },
    resume: async (_deviceId: string, botId: string, key: string) => {
      seen.push(`resume:${botId}:${key}`);
      return { state: "running" as const, interrupted: false };
    },
    dismiss: async (_deviceId: string, botId: string, key: string) => {
      seen.push(`dismiss:${botId}:${key}`);
      return { state: "idle" as const, interrupted: false };
    },
    stop: async (_deviceId: string, botId: string, key: string) => {
      seen.push(`stop:${botId}:${key}`);
      return { state: "idle" as const, interrupted: false };
    },
    listRoutines: async (botId: string) => {
      seen.push(`routines:${botId}`);
      return { routines: [] };
    },
    createRoutine: async () => {
      throw new Error("not used");
    },
    updateRoutine: async () => {
      throw new Error("not used");
    },
    deleteRoutine: async (botId: string, routineId: string, revision: string) => {
      seen.push(`routine-delete:${botId}:${routineId}:${revision}`);
    },
    requestConnection: async (_deviceId: string, botId: string, key: string, input: unknown) => {
      seen.push(`connection:${botId}:${key}:${JSON.stringify(input)}`);
      return { pluginId: "gmail", name: "Gmail", status: "sent" as const };
    },
    presets: () => ({ presets: [] }),
    createFromPreset: async () => {
      seen.push("preset");
      return { created: false, bot: { id: "bot-1" } as never };
    },
  } as unknown as NonNullable<
    import("./aiden-remote-router.js").AidenRemoteRouterDependencies["botSessions"]
  >;
  const app = await fixture({
    capabilities: ["bot:read", "bot:write", "chat:read", "chat:write"],
    acceptsBotCapabilities: true,
    botSessions: session,
  });
  const headers = { authorization: `Bearer ${"a".repeat(43)}`, "aiden-protocol-version": "1" };
  const jsonHeaders = { ...headers, "content-type": "application/json" };
  const key = "resume-request-0001";
  try {
    assert.equal((await fetch(`${app.base}/bots/bot-1/session`, { headers })).status, 200);
    assert.equal((await fetch(`${app.base}/bot-presets`, { headers })).status, 200);
    assert.equal(
      (
        await fetch(`${app.base}/bots/bot-1/resume`, {
          method: "POST",
          headers: { ...jsonHeaders, "idempotency-key": key },
          body: "{}",
        })
      ).status,
      200,
    );
    assert.equal(
      (
        await fetch(`${app.base}/bots/bot-1/dismiss`, {
          method: "POST",
          headers: { ...jsonHeaders, "idempotency-key": key },
          body: "{}",
        })
      ).status,
      200,
    );
    assert.equal(
      (
        await fetch(`${app.base}/bots/bot-1/routines/routine-1`, {
          method: "DELETE",
          headers: { ...headers, "if-match": "routine_revision_1" },
        })
      ).status,
      204,
    );
    assert.equal(
      (
        await fetch(`${app.base}/bots/bot-1/connection-requests`, {
          method: "POST",
          headers: { ...jsonHeaders, "idempotency-key": "connect-request-0001" },
          body: JSON.stringify({ pluginId: "gmail" }),
        })
      ).status,
      200,
    );
    // A resume without a request key is refused before the session service runs.
    assert.equal(
      (
        await fetch(`${app.base}/bots/bot-1/resume`, {
          method: "POST",
          headers: jsonHeaders,
          body: "{}",
        })
      ).status,
      400,
    );
    assert.deepEqual(seen, [
      "session:bot-1",
      "resume:bot-1:resume-request-0001",
      "dismiss:bot-1:resume-request-0001",
      "routine-delete:bot-1:routine-1:routine_revision_1",
      `connection:bot-1:connect-request-0001:{"pluginId":"gmail"}`,
    ]);
  } finally {
    await app.close();
  }
});

/** A durable-session service whose every route records that it ran. */
function recordingBotSessions(
  seen: string[],
  supports: { routines: boolean; presets: boolean; connections: boolean },
) {
  const state = { state: "idle" as const, interrupted: false };
  const record = (name: string) => async () => {
    seen.push(name);
    return name === "session"
      ? { botId: "bot-1", epoch: "epoch_1", seq: 0, ...state, entries: [], hasOlder: false }
      : name === "send"
        ? { submissionId: "sub_1", deduped: false, ...state }
        : state;
  };
  return {
    supportsRoutines: supports.routines,
    supportsPresets: supports.presets,
    supportsConnectionRequests: supports.connections,
    session: record("session"),
    openEvents: async () => {
      seen.push("events");
    },
    send: record("send"),
    resume: record("resume"),
    dismiss: record("dismiss"),
    stop: record("stop"),
    listRoutines: async () => {
      seen.push("routines");
      return { routines: [] };
    },
    createRoutine: record("routine-create"),
    updateRoutine: record("routine-update"),
    deleteRoutine: async () => {
      seen.push("routine-delete");
    },
    requestConnection: record("connection"),
    presets: () => {
      seen.push("presets");
      return { presets: [] };
    },
    createFromPreset: record("preset"),
  } as unknown as NonNullable<
    import("./aiden-remote-router.js").AidenRemoteRouterDependencies["botSessions"]
  >;
}

test("revision 25 Bot feature tokens are announced exactly when their routes are wired", async () => {
  const headers = { authorization: `Bearer ${"a".repeat(43)}`, "aiden-protocol-version": "1" };
  const botTokens = (features: string[]) =>
    features.filter((feature) => feature.startsWith("bot-")).sort();

  const wired = await fixture({
    capabilities: ["server:read", "bot:read", "bot:write", "chat:read", "chat:write"],
    acceptsBotCapabilities: true,
    botSessions: recordingBotSessions([], { routines: true, presets: true, connections: true }),
  });
  try {
    const server = await (await fetch(`${wired.base}/server`, { headers })).json();
    assert.deepEqual(botTokens(server.features), [
      "bot-connection-requests-v1",
      "bot-delete-v1",
      "bot-durable-session-v1",
      "bot-presets-v1",
      "bot-routines-v1",
    ]);
  } finally {
    await wired.close();
  }

  // A host whose routine/preset/connection services are absent only offers the session.
  const partial = await fixture({
    capabilities: ["server:read", "bot:read"],
    acceptsBotCapabilities: true,
    botSessions: recordingBotSessions([], { routines: false, presets: false, connections: false }),
  });
  try {
    const server = await (await fetch(`${partial.base}/server`, { headers })).json();
    assert.deepEqual(botTokens(server.features), ["bot-delete-v1", "bot-durable-session-v1"]);
  } finally {
    await partial.close();
  }

  // No durable sessions: none of the session tokens, and the routes are not found.
  const unwired = await fixture({
    capabilities: ["server:read", "bot:read", "chat:read"],
    acceptsBotCapabilities: true,
  });
  try {
    const server = await (await fetch(`${unwired.base}/server`, { headers })).json();
    assert.deepEqual(botTokens(server.features), ["bot-delete-v1"]);
    const session = await fetch(`${unwired.base}/bots/bot-1/session`, { headers });
    assert.equal(session.status, 404);
    assert.equal((await session.json()).error.code, "not_found");
  } finally {
    await unwired.close();
  }
});

test("Bot session routes refuse devices without the grants for transcripts and changes", async () => {
  const headers = { authorization: `Bearer ${"a".repeat(43)}`, "aiden-protocol-version": "1" };
  const post = (key: string, body = "{}") => ({
    method: "POST",
    headers: { ...headers, "content-type": "application/json", "idempotency-key": key },
    body,
  });

  // Bot metadata only: the transcript and its stream are chat reads.
  const metadataOnly: string[] = [];
  const reader = await fixture({
    capabilities: ["bot:read"],
    acceptsBotCapabilities: true,
    botSessions: recordingBotSessions(metadataOnly, {
      routines: true,
      presets: true,
      connections: true,
    }),
  });
  try {
    for (const path of ["/bots/bot-1/session", "/bots/bot-1/session/events"]) {
      const response = await fetch(`${reader.base}${path}`, { headers });
      assert.equal(response.status, 403, path);
      assert.equal((await response.json()).error.code, "capability_denied", path);
    }
    for (const [path, body] of [
      ["/bots/bot-1/resume", "{}"],
      ["/bots/bot-1/dismiss", "{}"],
      ["/bots/bot-1/stop", "{}"],
      ["/bots/bot-1/messages", JSON.stringify({ text: "hi" })],
      [
        "/bots/bot-1/routines",
        JSON.stringify({ name: "x", message: "y", schedule: { kind: "daily", time: "08:00" } }),
      ],
      ["/bots/bot-1/connection-requests", JSON.stringify({ pluginId: "gmail" })],
      ["/bots/from-preset", JSON.stringify({ presetId: "meal-planner" })],
    ] as const) {
      const response = await fetch(`${reader.base}${path}`, post("grant-request-00001", body));
      assert.equal(response.status, 403, path);
    }
    // Reading routines and presets is Bot metadata.
    assert.equal((await fetch(`${reader.base}/bots/bot-1/routines`, { headers })).status, 200);
    assert.equal((await fetch(`${reader.base}/bot-presets`, { headers })).status, 200);
    assert.deepEqual(metadataOnly, ["routines", "presets"]);
  } finally {
    await reader.close();
  }

  // Bot changes without chat writes may control the session but not speak in it.
  const controls: string[] = [];
  const writer = await fixture({
    capabilities: ["bot:read", "bot:write", "chat:read"],
    acceptsBotCapabilities: true,
    botSessions: recordingBotSessions(controls, {
      routines: true,
      presets: true,
      connections: true,
    }),
  });
  try {
    assert.equal((await fetch(`${writer.base}/bots/bot-1/session`, { headers })).status, 200);
    assert.equal(
      (await fetch(`${writer.base}/bots/bot-1/resume`, post("grant-request-00002"))).status,
      200,
    );
    const message = await fetch(
      `${writer.base}/bots/bot-1/messages`,
      post("grant-request-00003", JSON.stringify({ text: "hi" })),
    );
    assert.equal(message.status, 403);
    assert.deepEqual(controls, ["session", "resume"]);
  } finally {
    await writer.close();
  }
});

/** The revision-27 Bot routes over a recording session service. */
function recordingRevision27Sessions(
  seen: string[],
  supports: { memory: boolean; proactive: boolean },
) {
  const base = recordingBotSessions(seen, {
    routines: true,
    presets: true,
    connections: true,
  }) as unknown as Record<string, unknown>;
  return {
    ...base,
    session: async (botId: string, options: { cards?: boolean } = {}) => {
      seen.push(`session:${options.cards === true ? "cards" : "plain"}`);
      return {
        botId,
        epoch: "epoch_1",
        seq: 0,
        state: "idle",
        interrupted: false,
        entries: [],
        hasOlder: false,
      };
    },
    openEvents: async (
      _deviceId: string,
      _botId: string,
      response: import("node:http").ServerResponse,
      admit: () => void,
      options: { cards?: boolean } = {},
    ) => {
      seen.push(`events:${options.cards === true ? "cards" : "plain"}`);
      admit();
      response.writeHead(204);
      response.end();
    },
    supportsMemory: supports.memory,
    supportsProactive: supports.proactive,
    ...(supports.memory
      ? {
          memory: async (botId: string) => {
            seen.push(`memory:${botId}`);
            return {
              botId,
              revision: "0".repeat(16),
              readable: true,
              memory: {},
              user: {},
              updatedAt: null,
            };
          },
          editMemory: async (deviceId: string, botId: string, key: string, body: unknown) => {
            seen.push(`memory-edit:${deviceId}:${botId}:${key}:${JSON.stringify(body)}`);
            return { ok: true };
          },
        }
      : {}),
    ...(supports.proactive
      ? {
          respondRoutineProposal: async (
            deviceId: string,
            botId: string,
            proposalId: string,
            key: string,
          ) => {
            seen.push(`respond:${deviceId}:${botId}:${proposalId}:${key}`);
            return { status: "dismissed" };
          },
          routineSuggestions: async (botId: string) => {
            seen.push(`suggestions:${botId}`);
            return { suggestions: [] };
          },
          routineNotificationFeed: async (since: string | undefined) => {
            seen.push(`notifications:${since ?? "all"}`);
            return { notifications: [], now: "2026-08-19T15:01:00.000Z" };
          },
        }
      : {}),
  } as unknown as NonNullable<
    import("./aiden-remote-router.js").AidenRemoteRouterDependencies["botSessions"]
  >;
}

test("revision 27 Bot memory and proactivity tokens are announced only while their routes are wired", async () => {
  const headers = { authorization: `Bearer ${"a".repeat(43)}`, "aiden-protocol-version": "1" };
  const revision27 = (features: string[]) =>
    features
      .filter((feature) => feature === "bot-memory-v1" || feature === "bot-proactive-v1")
      .sort();
  for (const [supports, expected] of [
    [{ memory: true, proactive: true }, ["bot-memory-v1", "bot-proactive-v1"]],
    [{ memory: true, proactive: false }, ["bot-memory-v1"]],
    [{ memory: false, proactive: false }, []],
  ] as const) {
    const seen: string[] = [];
    const app = await fixture({
      capabilities: ["server:read", "bot:read", "bot:write", "chat:read"],
      acceptsBotCapabilities: true,
      botSessions: recordingRevision27Sessions(seen, supports),
    });
    try {
      const server = await (await fetch(`${app.base}/server`, { headers })).json();
      assert.deepEqual(revision27(server.features), expected);
      // An unannounced feature's routes are not found.
      if (!supports.memory) {
        const memory = await fetch(`${app.base}/bots/bot-1/memory`, { headers });
        assert.equal(memory.status, 404);
        assert.equal((await memory.json()).error.code, "not_found");
      }
      if (!supports.proactive) {
        assert.equal(
          (await fetch(`${app.base}/bots/bot-1/routine-suggestions`, { headers })).status,
          404,
        );
        assert.equal(
          (await fetch(`${app.base}/bots/routine-notifications`, { headers })).status,
          404,
        );
      }
    } finally {
      await app.close();
    }
  }
});

test("revision 27 Bot routes enforce their grants, keys and queries", async () => {
  const headers = { authorization: `Bearer ${"a".repeat(43)}`, "aiden-protocol-version": "1" };
  const post = (key: string | undefined, body: unknown) => ({
    method: "POST",
    headers: {
      ...headers,
      "content-type": "application/json",
      ...(key ? { "idempotency-key": key } : {}),
    },
    body: JSON.stringify(body),
  });
  const proposalId = "7d0c5c8e-2f0b-4c4e-9a59-3b6f1f0e9a11";
  const edit = { edit: { kind: "clear" } };

  // Bot metadata alone: suggestions only. Memory and the feed quote chats.
  const metadata: string[] = [];
  const reader = await fixture({
    capabilities: ["bot:read"],
    acceptsBotCapabilities: true,
    botSessions: recordingRevision27Sessions(metadata, { memory: true, proactive: true }),
  });
  try {
    assert.equal(
      (await fetch(`${reader.base}/bots/bot-1/routine-suggestions`, { headers })).status,
      200,
    );
    for (const path of ["/bots/bot-1/memory", "/bots/routine-notifications"]) {
      const response = await fetch(`${reader.base}${path}`, { headers });
      assert.equal(response.status, 403, path);
      assert.equal((await response.json()).error.code, "capability_denied", path);
    }
    for (const [path, body] of [
      ["/bots/bot-1/memory/edits", edit],
      [`/bots/bot-1/routine-proposals/${proposalId}/respond`, { decision: "dismiss" }],
    ] as const) {
      assert.equal(
        (await fetch(`${reader.base}${path}`, post("rev27-request-0001", body))).status,
        403,
        path,
      );
    }
    assert.deepEqual(metadata, ["suggestions:bot-1"]);
  } finally {
    await reader.close();
  }

  // Bot changes without chat reads may answer a proposal but not edit memory.
  const changes: string[] = [];
  const writer = await fixture({
    capabilities: ["bot:read", "bot:write"],
    acceptsBotCapabilities: true,
    botSessions: recordingRevision27Sessions(changes, { memory: true, proactive: true }),
  });
  try {
    assert.equal(
      (await fetch(`${writer.base}/bots/bot-1/memory/edits`, post("rev27-request-0002", edit)))
        .status,
      403,
    );
    const answered = await fetch(
      `${writer.base}/bots/bot-1/routine-proposals/${proposalId}/respond`,
      post("rev27-request-0003", { decision: "dismiss" }),
    );
    assert.equal(answered.status, 200);
    assert.deepEqual(await answered.json(), { status: "dismissed" });
    assert.deepEqual(changes, [
      `respond:device-authorized-12345678:bot-1:${proposalId}:rev27-request-0003`,
    ]);
  } finally {
    await writer.close();
  }

  const full: string[] = [];
  const app = await fixture({
    capabilities: ["bot:read", "bot:write", "chat:read"],
    acceptsBotCapabilities: true,
    botSessions: recordingRevision27Sessions(full, { memory: true, proactive: true }),
  });
  try {
    assert.equal((await fetch(`${app.base}/bots/bot-1/memory`, { headers })).status, 200);
    // Edits need an Idempotency-Key; the body reaches the service as sent.
    const missingKey = await fetch(`${app.base}/bots/bot-1/memory/edits`, post(undefined, edit));
    assert.equal(missingKey.status, 400);
    assert.equal(
      (await fetch(`${app.base}/bots/bot-1/memory/edits`, post("rev27-request-0004", edit))).status,
      200,
    );
    assert.equal(
      (
        await fetch(
          `${app.base}/bots/bot-1/routine-proposals/${proposalId}/respond`,
          post(undefined, { decision: "accept" }),
        )
      ).status,
      400,
    );

    const since = "2026-08-19T15:00:00.000Z";
    assert.equal(
      (await fetch(`${app.base}/bots/routine-notifications?since=${since}`, { headers })).status,
      200,
    );
    assert.equal((await fetch(`${app.base}/bots/routine-notifications`, { headers })).status, 200);
    for (const query of [
      "limit=5",
      `since=${since}&since=${since}`,
      `since=${since}&botId=bot-1`,
    ]) {
      const response = await fetch(`${app.base}/bots/routine-notifications?${query}`, { headers });
      assert.equal(response.status, 400, query);
    }
    assert.equal((await fetch(`${app.base}/bots/bot-1/memory?x=1`, { headers })).status, 400);
    assert.deepEqual(full, [
      "memory:bot-1",
      `memory-edit:device-authorized-12345678:bot-1:rev27-request-0004:${JSON.stringify(edit)}`,
      `notifications:${since}`,
      "notifications:all",
    ]);
  } finally {
    await app.close();
  }
});

test("a device opts into Bot session cards with bot:cards, and only then is served them", async () => {
  const headers = { authorization: `Bearer ${"a".repeat(43)}`, "aiden-protocol-version": "1" };
  const negotiate = {
    method: "POST",
    headers: { ...headers, "content-type": "application/json" },
    body: JSON.stringify({ accepts: ["bot:cards"] }),
  };

  const seen: string[] = [];
  const phone = await fixture({
    capabilities: ["server:read", "bot:read", "chat:read"],
    acceptsBotCapabilities: true,
    deviceType: "iphone",
    botSessions: recordingRevision27Sessions(seen, { memory: true, proactive: true }),
  });
  try {
    const accepted = await fetch(`${phone.base}/device/capabilities`, negotiate);
    assert.equal(accepted.status, 200);
    assert.ok((await accepted.json()).capabilities.includes("bot:cards"));
    // `/server` offers the grant, so a client can confirm and persist it.
    const server = await (await fetch(`${phone.base}/server`, { headers })).json();
    assert.ok(server.serverCapabilities.includes("bot:cards"));
    await fetch(`${phone.base}/bots/bot-1/session`, { headers });
    await fetch(`${phone.base}/bots/bot-1/session/events`, { headers });
  } finally {
    await phone.close();
  }
  const carded = await fixture({
    capabilities: ["server:read", "bot:read", "chat:read", "bot:cards"],
    acceptsBotCapabilities: true,
    deviceType: "mac",
    botSessions: recordingRevision27Sessions(seen, { memory: true, proactive: true }),
  });
  try {
    await fetch(`${carded.base}/bots/bot-1/session`, { headers });
    await fetch(`${carded.base}/bots/bot-1/session/events`, { headers });
  } finally {
    await carded.close();
  }
  assert.deepEqual(seen, ["session:plain", "events:plain", "session:cards", "events:cards"]);

  // A host without Bot sessions has no cards to offer.
  const unwired = await fixture({
    capabilities: ["server:read", "bot:read"],
    acceptsBotCapabilities: true,
    deviceType: "iphone",
  });
  try {
    const refused = await fetch(`${unwired.base}/device/capabilities`, negotiate);
    assert.equal(refused.status, 404);
    const server = await (await fetch(`${unwired.base}/server`, { headers })).json();
    assert.equal(server.serverCapabilities.includes("bot:cards"), false);
  } finally {
    await unwired.close();
  }
});

test("a Bot opt-in the host does not advertise is neither granted nor projected, so capabilities stay within serverCapabilities", async () => {
  const headers = { authorization: `Bearer ${"a".repeat(43)}`, "aiden-protocol-version": "1" };
  const negotiate = (accepts: string[]) => ({
    method: "POST",
    headers: { ...headers, "content-type": "application/json" },
    body: JSON.stringify({ accepts }),
  });
  // Chat progress is served, but no watch, open-work, routine-model or peer routes are wired.
  const host = await fixture({
    capabilities: ["server:read", "bot:read", "chat:read"],
    acceptsBotCapabilities: true,
    deviceType: "mac",
  });
  try {
    for (const capability of ["bot:watches", "bot:open-work", "bot:routine-models", "bot:peers"]) {
      assert.equal(
        (await fetch(`${host.base}/device/capabilities`, negotiate([capability]))).status,
        404,
        capability,
      );
    }
    assert.equal(
      host.calls.some((call) => call.startsWith("device-capabilities:")),
      false,
      "nothing was granted",
    );
  } finally {
    await host.close();
  }
  // A grant held from earlier is left out of `/server` where it is not advertised.
  const holder = await fixture({
    capabilities: ["server:read", "bot:read", "chat:read", "bot:watches"],
    acceptsBotCapabilities: true,
    deviceType: "mac",
  });
  try {
    const server = await (await fetch(`${holder.base}/server`, { headers })).json();
    assert.equal(server.capabilities.includes("bot:watches"), false);
    assert.ok(
      server.capabilities.every((capability: string) =>
        server.serverCapabilities.includes(capability),
      ),
      JSON.stringify(server),
    );
  } finally {
    await holder.close();
  }
  // A device paired without Bot capabilities is offered no Bot opt-in, even where Bot sessions are served.
  const plain = await fixture({
    capabilities: ["server:read", "tasks:read"],
    acceptsProgressCapabilities: true,
    deviceType: "iphone",
    botSessions: recordingRevision27Sessions([], { memory: true, proactive: true }),
  });
  try {
    assert.equal(
      (await fetch(`${plain.base}/device/capabilities`, negotiate(["bot:cards"]))).status,
      404,
    );
    const server = await (await fetch(`${plain.base}/server`, { headers })).json();
    assert.ok(
      server.capabilities.every((capability: string) =>
        server.serverCapabilities.includes(capability),
      ),
      JSON.stringify(server),
    );
  } finally {
    await plain.close();
  }
});

test("a negotiated grant the host stopped serving drops out of /server and returns once served again", async () => {
  const headers = { authorization: `Bearer ${"a".repeat(43)}`, "aiden-protocol-version": "1" };
  // A desktop that negotiated background jobs and simulator control while the host served both.
  const held: AidenRemoteCapability[] = [
    "server:read",
    "chat:read",
    "chat:write",
    "tasks:read",
    "chat:jobs",
    "simulators:control",
  ];
  const subset = (server: { capabilities: string[]; serverCapabilities: string[] }) =>
    server.capabilities.every((capability) => server.serverCapabilities.includes(capability));
  // The host has since turned off background jobs and has no simulators.
  const off = await fixture({
    capabilities: held,
    acceptsProgressCapabilities: true,
    deviceType: "mac",
  });
  try {
    const server = await (await fetch(`${off.base}/server`, { headers })).json();
    assert.ok(subset(server), JSON.stringify(server));
    assert.equal(server.capabilities.includes("chat:jobs"), false);
    assert.equal(server.capabilities.includes("simulators:control"), false);
    // Base grants are always offered, so they stay.
    assert.deepEqual(
      ["server:read", "chat:read", "chat:write", "tasks:read"].filter((capability) =>
        server.capabilities.includes(capability),
      ),
      ["server:read", "chat:read", "chat:write", "tasks:read"],
    );
    // Reading `/server` rewrites no grant.
    assert.equal(
      off.calls.some((call) => call.startsWith("device-capabilities:")),
      false,
    );
  } finally {
    await off.close();
  }
  // With jobs served again, the same stored grant is projected again.
  const on = await fixture({
    capabilities: held,
    acceptsProgressCapabilities: true,
    deviceType: "mac",
    backgroundJobs:
      {} as import("./aiden-remote-router.js").AidenRemoteRouterDependencies["backgroundJobs"],
  });
  try {
    const server = await (await fetch(`${on.base}/server`, { headers })).json();
    assert.ok(subset(server), JSON.stringify(server));
    assert.equal(server.capabilities.includes("chat:jobs"), true);
  } finally {
    await on.close();
  }
});

test("Bot capability catalogs strictly route optional authenticated Bot targets", async () => {
  const app = await fixture({
    capabilities: ["bot:read"],
    acceptsBotCapabilities: true,
  });
  const headers = {
    authorization: `Bearer ${"a".repeat(43)}`,
    "aiden-protocol-version": "1",
  };
  try {
    const generic = await fetch(`${app.base}/bot-capabilities`, { headers });
    assert.equal(generic.status, 200);
    const genericBody = await generic.json();
    assert.equal(genericBody.skillsEnabled, false);
    assert.deepEqual(genericBody.skills, []);

    const target = await fetch(`${app.base}/bot-capabilities?botId=bot-1`, { headers });
    assert.equal(target.status, 200);
    assert.deepEqual((await target.json()).skills, [
      { id: "skill_saved_bot-1", label: "Saved skill", available: false },
    ]);
    assert.ok(app.calls.includes("bots:catalog:device-authorized-12345678:bot-1"));

    const otherTarget = await fetch(`${app.base}/bot-capabilities?botId=bot-2`, { headers });
    assert.equal(otherTarget.status, 200);
    assert.deepEqual((await otherTarget.json()).skills, [
      { id: "skill_saved_bot-2", label: "Saved skill", available: false },
    ]);

    for (const query of [
      "botId=bot-1&botId=bot-2",
      "target=bot-1",
      "botId=",
      `botId=${"b".repeat(161)}`,
      "botId=bot/id",
      "botId=bot-1&",
    ]) {
      const response = await fetch(`${app.base}/bot-capabilities?${query}`, { headers });
      assert.equal(response.status, 400, query);
      assert.equal((await response.json()).error.code, "invalid_request", query);
    }

    const missing = await fetch(`${app.base}/bot-capabilities?botId=bot-missing`, { headers });
    assert.equal(missing.status, 404);
    assert.equal((await missing.json()).error.code, "not_found");
  } finally {
    await app.close();
  }
});

test("Bot inbox and avatar routes preserve device grants, approval ownership, and binary headers", async () => {
  const app = await fixture({
    capabilities: ["bot:read", "bot:write", "chat:read"],
    acceptsBotCapabilities: true,
  });
  const headers = {
    authorization: `Bearer ${"a".repeat(43)}`,
    "aiden-protocol-version": "1",
  };
  try {
    const inbox = await fetch(`${app.base}/bot-conversations?query=plan+week&limit=10`, {
      headers,
    });
    assert.equal(inbox.status, 200);
    assert.equal((await inbox.json()).conversations[0].canRespondToApproval, true);

    // A search reaches the Bot service as typed, whichever way the client encoded it.
    for (const [encoded, typed] of [
      ["plan%20week", "plan week"],
      ["caf%C3%A9%20%26%20bar", "café & bar"],
      ["100%25+done%2B", "100% done+"],
    ] as const) {
      const searched = await fetch(`${app.base}/bot-conversations?query=${encoded}`, { headers });
      assert.equal(searched.status, 200, encoded);
      await searched.arrayBuffer();
      assert.equal(
        app.calls[app.calls.length - 1],
        `bots:conversations:device-authorized-12345678:${typed}`,
        encoded,
      );
    }
    // Only query values are decoded: an encoded path, a broken escape, an
    // escape that isn't UTF-8 or one that decodes to a control is refused.
    for (const target of [
      "/bot%2Dconversations",
      "/bot-conversations?query=plan%2",
      "/bot-conversations?query=%FF",
      "/bot-conversations?query=a%00b",
      "/bot-conversations?query=a%0Ab",
    ]) {
      const refused = await fetch(`${app.base}${target}`, { headers });
      assert.equal(refused.status, 400, target);
      assert.equal((await refused.json()).error.code, "invalid_request", target);
    }

    const uploaded = await fetch(`${app.base}/bots/bot-1/avatar`, {
      method: "PUT",
      headers: {
        ...headers,
        "content-type": "application/json",
        "if-match": "bot_revision_1",
        "idempotency-key": "bot-avatar-put-key-0001",
      },
      body: JSON.stringify({ mimeType: "image/png", data: "aVZCTw==" }),
    });
    assert.equal(uploaded.status, 200);
    const metadata = await uploaded.json();
    assert.equal(metadata.mimeType, "image/png");

    const content = await fetch(`${app.base}/bots/bot-1/avatar/${metadata.assetRevision}`, {
      headers,
    });
    assert.equal(content.status, 200);
    assert.equal(content.headers.get("content-type"), "image/png");
    assert.equal(content.headers.get("cache-control"), "no-store");
    assert.equal(content.headers.get("x-content-type-options"), "nosniff");
    assert.equal(await content.text(), "pngdata");

    const deleted = await fetch(`${app.base}/bots/bot-1/avatar`, {
      method: "DELETE",
      headers: { ...headers, "if-match": metadata.assetRevision },
    });
    assert.equal(deleted.status, 200);
    assert.deepEqual(
      app.calls.filter(
        (call) => call.startsWith("bots:conversations:") || call.startsWith("bots:avatar:"),
      ),
      [
        "bots:conversations:device-authorized-12345678:plan week",
        "bots:conversations:device-authorized-12345678:plan week",
        "bots:conversations:device-authorized-12345678:café & bar",
        "bots:conversations:device-authorized-12345678:100% done+",
        "bots:avatar:put:device-authorized-12345678:bot-1:bot_revision_1:bot-avatar-put-key-0001",
        `bots:avatar:content:bot-1:${metadata.assetRevision}`,
        `bots:avatar:delete:bot-1:${metadata.assetRevision}`,
      ],
    );
  } finally {
    await app.close();
  }

  const denied = await fixture({
    capabilities: ["bot:read"],
    acceptsBotCapabilities: true,
  });
  try {
    const response = await fetch(`${denied.base}/bot-conversations`, {
      headers,
    });
    assert.equal(response.status, 403);
    assert.equal((await response.json()).error.code, "capability_denied");
    assert.equal(
      denied.calls.some((call) => call.startsWith("bots:conversations:")),
      false,
    );
  } finally {
    await denied.close();
  }
});

test("Bot mutations require every declared device grant before body effects", async () => {
  const app = await fixture({
    capabilities: ["bot:write", "chat:write"],
    acceptsBotCapabilities: true,
  });
  try {
    const response = await fetch(`${app.base}/bots`, {
      method: "POST",
      headers: {
        authorization: `Bearer ${"a".repeat(43)}`,
        "aiden-protocol-version": "1",
        "content-type": "application/json",
        "idempotency-key": "bot-create-key-0002",
      },
      body: JSON.stringify({ unexpected: true }),
    });
    assert.equal(response.status, 403);
    assert.equal((await response.json()).error.code, "capability_denied");
    assert.equal(
      app.calls.some((call) => call.startsWith("bots:create:")),
      false,
    );
  } finally {
    await app.close();
  }
});

test("authenticated workspace CRUD and browser routes preserve the frozen HTTP contract", async () => {
  const app = await fixture({
    capabilities: ["workspace:read", "workspace:manage", "workspace:browse"],
  });
  const headers = {
    authorization: `Bearer ${"a".repeat(43)}`,
    "aiden-protocol-version": "1",
  };
  try {
    const listed = await fetch(`${app.base}/workspaces`, { headers });
    assert.equal(listed.status, 200);
    assert.equal((await listed.json()).workspaces[0].id, "workspace-1");

    const created = await fetch(`${app.base}/workspaces`, {
      method: "POST",
      headers: {
        ...headers,
        "content-type": "application/json",
        "idempotency-key": "workspace-create-key-0001",
      },
      body: JSON.stringify({ mode: "folderless", name: "Project" }),
    });
    assert.equal(created.status, 201);

    const revision = `rev_${"r".repeat(43)}`;
    const updated = await fetch(`${app.base}/workspaces/workspace-1`, {
      method: "PATCH",
      headers: { ...headers, "content-type": "application/json", "if-match": revision },
      body: JSON.stringify({ confirmedForeground: true, name: "Renamed" }),
    });
    assert.equal(updated.status, 200);

    const location = `loc_${"l".repeat(43)}`;
    const cursor = `cur_${"c".repeat(43)}`;
    const children = await fetch(
      `${app.base}/workspace-browser/children?location=${location}&cursor=${cursor}`,
      { headers },
    );
    assert.equal(children.status, 200);
    const selection = await fetch(`${app.base}/workspace-browser/selections`, {
      method: "POST",
      headers: { ...headers, "content-type": "application/json" },
      body: JSON.stringify({ location }),
    });
    assert.equal(selection.status, 201);

    const removed = await fetch(`${app.base}/workspaces/workspace-1`, {
      method: "DELETE",
      headers: { ...headers, "if-match": revision },
    });
    assert.equal(removed.status, 204);
    assert.deepEqual(app.calls, [
      "create:device-authorized-12345678:workspace-create-key-0001",
      `update:workspace-1:${revision}`,
      `children:device-authorized-12345678:${location}:${cursor}`,
      `selection:device-authorized-12345678:${location}`,
      `remove:workspace-1:${revision}`,
    ]);
  } finally {
    await app.close();
  }
});

test("authenticated chat, model, turn, stream, cancel, and approval routes preserve the contract", async () => {
  const app = await fixture({
    capabilities: ["chat:read", "chat:write", "approval:respond"],
  });
  const headers = {
    authorization: `Bearer ${"a".repeat(43)}`,
    "aiden-protocol-version": "1",
  };
  const revision = `rev_${"c".repeat(43)}`;
  try {
    const models = await fetch(`${app.base}/models`, { headers });
    assert.equal(models.status, 200);
    assert.equal((await models.json()).defaults.modelId, "model-1");

    const chats = await fetch(`${app.base}/chats?workspaceId=workspace-1`, { headers });
    assert.equal(chats.status, 200);
    assert.equal((await chats.json()).chats[0].id, "chat-1");

    const created = await fetch(`${app.base}/chats`, {
      method: "POST",
      headers: {
        ...headers,
        "content-type": "application/json",
        "idempotency-key": "chat-create-key-00001",
      },
      body: JSON.stringify({ workspaceId: "workspace-1" }),
    });
    assert.equal(created.status, 201);

    const renamed = await fetch(`${app.base}/chats/chat-1`, {
      method: "PATCH",
      headers: { ...headers, "content-type": "application/json", "if-match": revision },
      body: JSON.stringify({ title: "Renamed" }),
    });
    assert.equal(renamed.status, 200);

    const turn = await fetch(`${app.base}/chats/chat-1/turns`, {
      method: "POST",
      headers: {
        ...headers,
        "content-type": "application/json",
        "idempotency-key": "turn-start-key-000001",
      },
      body: JSON.stringify({ text: "Hello" }),
    });
    assert.equal(turn.status, 202);
    assert.equal((await turn.json()).streamId, "stream-1");

    const status = await fetch(`${app.base}/streams/stream-1`, { headers });
    assert.equal(status.status, 200);
    assert.equal((await status.json()).state, "running");

    const approvalSnapshot = await fetch(`${app.base}/streams/stream-1/approval`, { headers });
    assert.equal(approvalSnapshot.status, 200);
    assert.deepEqual(await approvalSnapshot.json(), {
      approval: {
        approvalId: "approval-1",
        streamId: "stream-1",
        chatId: "chat-1",
        summary: "Run a reviewed command",
        toolCallId: "tool-1",
        toolName: "bash",
        expiresAt: new Date(60_000).toISOString(),
        canAllow: false,
      },
    });

    const events = await fetch(`${app.base}/streams/stream-1/events?after=1`, { headers });
    assert.equal(events.status, 200);
    assert.match(await events.text(), /id: 2/u);

    const cancelled = await fetch(`${app.base}/streams/stream-1/cancel`, {
      method: "POST",
      headers: { ...headers, "idempotency-key": "cancel-stream-key-0001" },
    });
    assert.equal(cancelled.status, 202);

    const input = await fetch(`${app.base}/streams/stream-1/inputs`, {
      method: "POST",
      headers: {
        ...headers,
        "content-type": "application/json",
        "idempotency-key": "input-stream-key-0001",
      },
      body: JSON.stringify({ mode: "queue", text: "Follow up with tests." }),
    });
    assert.equal(input.status, 200);
    assert.deepEqual(await input.json(), {
      streamId: "stream-1",
      chatId: "chat-1",
      turnId: "turn-1",
      mode: "queue",
      status: "admitted",
      queue: "follow-up",
      committed: true,
      messageId: "message-remote-input-1",
    });

    const approval = await fetch(`${app.base}/approvals/approval-1/respond`, {
      method: "POST",
      headers: {
        ...headers,
        "content-type": "application/json",
        "idempotency-key": "approval-key-0000001",
      },
      body: JSON.stringify({ decision: "deny" }),
    });
    assert.equal(approval.status, 200);
    assert.equal((await approval.json()).decision, "deny");
  } finally {
    await app.close();
  }
});

test("approval responses accept an allow scope and reject malformed scopes", async () => {
  const headers = {
    authorization: `Bearer ${"a".repeat(43)}`,
    "aiden-protocol-version": "1",
    "content-type": "application/json",
  };
  const app = await fixture({
    capabilities: ["chat:read", "chat:write", "approval:respond"],
    approvalCanAllow: true,
  });
  try {
    let key = 0;
    const respond = (body: unknown) =>
      fetch(`${app.base}/approvals/approval-1/respond`, {
        method: "POST",
        headers: {
          ...headers,
          "idempotency-key": `approval-scope-key-${String(++key).padStart(4, "0")}`,
        },
        body: JSON.stringify(body),
      });
    for (const invalid of [
      { decision: "deny", scope: "always" },
      { decision: "allow", scope: "forever" },
      { decision: "allow", scope: null },
      { decision: "allow", scope: "chat", remember: true },
    ]) {
      const rejected = await respond(invalid);
      assert.equal(rejected.status, 400, JSON.stringify(invalid));
      assert.equal((await rejected.json()).error.code, "invalid_request");
    }
    assert.equal(
      app.calls.some((call) => call.startsWith("approval:")),
      false,
    );

    const allowed = await respond({ decision: "allow", scope: "always" });
    assert.equal(allowed.status, 200);
    assert.deepEqual(await allowed.json(), {
      approvalId: "approval-1",
      decision: "allow",
      scope: "always",
      resolvedAt: new Date(5_000).toISOString(),
    });
    const plain = await respond({ decision: "allow" });
    assert.equal(plain.status, 200);
    assert.equal("scope" in (await plain.json()), false);
    assert.deepEqual(
      app.calls.filter((call) => call.startsWith("approval:")),
      [
        "approval:device-authorized-12345678:approval-1:allow:always",
        "approval:device-authorized-12345678:approval-1:allow",
      ],
    );
  } finally {
    await app.close();
  }
});

test("chat-created schedule approvals require both approval and schedule-write grants", async () => {
  const headers = {
    authorization: `Bearer ${"a".repeat(43)}`,
    "aiden-protocol-version": "1",
  };
  const withoutScheduleWrite = await fixture({
    capabilities: ["chat:read", "chat:write", "approval:respond"],
    approvalCanAllow: true,
    approvalRequiredCapability: "schedule:write",
  });
  try {
    const snapshot = await fetch(`${withoutScheduleWrite.base}/streams/stream-1/approval`, {
      headers,
    });
    assert.equal(snapshot.status, 200);
    assert.equal((await snapshot.json()).approval.canAllow, false);

    const blocked = await fetch(`${withoutScheduleWrite.base}/approvals/approval-1/respond`, {
      method: "POST",
      headers: {
        ...headers,
        "content-type": "application/json",
        "idempotency-key": "schedule-allow-blocked-01",
      },
      body: JSON.stringify({ decision: "allow" }),
    });
    assert.equal(blocked.status, 403);
    assert.equal((await blocked.json()).error.code, "capability_denied");
    assert.equal(
      withoutScheduleWrite.calls.some((call) => call.startsWith("approval:")),
      false,
    );

    const denied = await fetch(`${withoutScheduleWrite.base}/approvals/approval-1/respond`, {
      method: "POST",
      headers: {
        ...headers,
        "content-type": "application/json",
        "idempotency-key": "schedule-deny-allowed-01",
      },
      body: JSON.stringify({ decision: "deny" }),
    });
    assert.equal(denied.status, 200);
    assert.equal((await denied.json()).decision, "deny");
  } finally {
    await withoutScheduleWrite.close();
  }

  const withScheduleWrite = await fixture({
    capabilities: ["chat:read", "chat:write", "approval:respond", "schedule:write"],
    approvalCanAllow: true,
    approvalRequiredCapability: "schedule:write",
  });
  try {
    const snapshot = await fetch(`${withScheduleWrite.base}/streams/stream-1/approval`, {
      headers,
    });
    assert.equal(snapshot.status, 200);
    assert.equal((await snapshot.json()).approval.canAllow, true);

    const allowed = await fetch(`${withScheduleWrite.base}/approvals/approval-1/respond`, {
      method: "POST",
      headers: {
        ...headers,
        "content-type": "application/json",
        "idempotency-key": "schedule-allow-granted-01",
      },
      body: JSON.stringify({ decision: "allow" }),
    });
    assert.equal(allowed.status, 200);
    assert.equal((await allowed.json()).decision, "allow");
  } finally {
    await withScheduleWrite.close();
  }
});

test("Bot chat routes require both device grants and main-owned policy authority", async () => {
  const revision = `rev_${"c".repeat(43)}`;
  const attachmentId = `att_${"a".repeat(43)}`;
  const baseCapabilities: AidenRemoteCapability[] = ["chat:read", "chat:write", "approval:respond"];
  const headers = {
    authorization: `Bearer ${"a".repeat(43)}`,
    "aiden-protocol-version": "1",
  };

  const denied = await fixture({
    botChat: true,
    capabilities: baseCapabilities,
    botChatAuthorization: () => true,
    chatPayloadError: "reconciling",
  });
  try {
    const chat = await fetch(`${denied.base}/chats/chat-1`, { headers });
    assert.equal(chat.status, 404);
    assert.equal((await chat.json()).error.code, "not_found");

    const turn = await fetch(`${denied.base}/chats/chat-1/turns`, {
      method: "POST",
      headers: {
        ...headers,
        "content-type": "application/json",
        "idempotency-key": "bot-turn-denied-0001",
      },
      body: JSON.stringify({ text: "Hello" }),
    });
    assert.equal(turn.status, 404);

    const stream = await fetch(`${denied.base}/streams/stream-1`, { headers });
    assert.equal(stream.status, 404);

    const cancel = await fetch(`${denied.base}/streams/stream-1/cancel`, {
      method: "POST",
      headers: { ...headers, "idempotency-key": "bot-cancel-denied-01" },
    });
    assert.equal(cancel.status, 404);

    const approval = await fetch(`${denied.base}/approvals/approval-1/respond`, {
      method: "POST",
      headers: {
        ...headers,
        "content-type": "application/json",
        "idempotency-key": "bot-approval-denied-01",
      },
      body: JSON.stringify({ decision: "deny" }),
    });
    assert.equal(approval.status, 409);
    assert.equal((await approval.json()).error.code, "approval_expired");
    assert.deepEqual(
      denied.calls.filter((call) => /^(?:turn|cancel|approval):/u.test(call)),
      [],
    );
    assert.equal(
      denied.calls.some((call) => call.startsWith("chat-get:")),
      false,
      "Bot denial must happen from metadata before an effectful/reconciling payload read.",
    );
    assert.equal(
      denied.calls.some((call) => call.startsWith("bot-authorize:")),
      false,
      "The policy seam cannot substitute for missing device grants.",
    );
  } finally {
    await denied.close();
  }

  const noAuthority = await fixture({
    botChat: true,
    capabilities: [...baseCapabilities, "bot:read", "bot:write"],
    acceptsBotCapabilities: true,
  });
  try {
    const chat = await fetch(`${noAuthority.base}/chats/chat-1`, { headers });
    assert.equal(chat.status, 404);
    assert.equal((await chat.json()).error.code, "not_found");

    const turn = await fetch(`${noAuthority.base}/chats/chat-1/turns`, {
      method: "POST",
      headers: {
        ...headers,
        "content-type": "application/json",
        "idempotency-key": "bot-no-authority-0001",
      },
      body: JSON.stringify({ text: "Must not run" }),
    });
    assert.equal(turn.status, 404);
    assert.deepEqual(
      noAuthority.calls.filter((call) => /^(?:chat-get|chat-mutation|turn):/u.test(call)),
      [],
      "Bot device grants must remain insufficient without main-owned policy authority.",
    );
  } finally {
    await noAuthority.close();
  }

  const writeOnly = await fixture({
    botChat: true,
    capabilities: [...baseCapabilities, "bot:write"],
    acceptsBotCapabilities: true,
    botChatAuthorization: () => true,
  });
  try {
    const rename = await fetch(`${writeOnly.base}/chats/chat-1`, {
      method: "PATCH",
      headers: { ...headers, "content-type": "application/json", "if-match": revision },
      body: JSON.stringify({ title: "Must stay hidden" }),
    });
    assert.equal(rename.status, 404);
    assert.equal(
      writeOnly.calls.some((call) => call.startsWith("chat-rename:")),
      false,
    );
  } finally {
    await writeOnly.close();
  }

  const readOnly = await fixture({
    botChat: true,
    capabilities: [...baseCapabilities, "bot:read"],
    acceptsBotCapabilities: true,
    botChatAuthorization: () => true,
  });
  try {
    const chat = await fetch(`${readOnly.base}/chats/chat-1`, { headers });
    assert.equal(chat.status, 200);
    assert.equal((await chat.json()).botId, "bot-1");

    const content = await fetch(
      `${readOnly.base}/chats/chat-1/attachments/${attachmentId}/content`,
      { headers },
    );
    assert.equal(content.status, 200);

    const rename = await fetch(`${readOnly.base}/chats/chat-1`, {
      method: "PATCH",
      headers: { ...headers, "content-type": "application/json", "if-match": revision },
      body: JSON.stringify({ title: "Denied" }),
    });
    assert.equal(rename.status, 404);

    const upload = await fetch(`${readOnly.base}/chats/chat-1/attachments`, {
      method: "POST",
      headers: { ...headers, "content-type": "application/json" },
      body: "{}",
    });
    assert.equal(upload.status, 404);
    assert.equal(
      readOnly.calls.some((call) => call.startsWith("chat-rename:")),
      false,
    );
    assert.equal(
      readOnly.calls.some((call) => call.startsWith("attachment-upload:")),
      false,
    );
  } finally {
    await readOnly.close();
  }

  const allowed = await fixture({
    botChat: true,
    capabilities: [...baseCapabilities, "bot:read", "bot:write"],
    acceptsBotCapabilities: true,
    botChatAuthorization: () => true,
  });
  try {
    const rename = await fetch(`${allowed.base}/chats/chat-1`, {
      method: "PATCH",
      headers: { ...headers, "content-type": "application/json", "if-match": revision },
      body: JSON.stringify({ title: "Allowed" }),
    });
    assert.equal(rename.status, 200);

    const turn = await fetch(`${allowed.base}/chats/chat-1/turns`, {
      method: "POST",
      headers: {
        ...headers,
        "content-type": "application/json",
        "idempotency-key": "bot-turn-allowed-0001",
      },
      body: JSON.stringify({ text: "Hello" }),
    });
    assert.equal(turn.status, 202);

    const cancel = await fetch(`${allowed.base}/streams/stream-1/cancel`, {
      method: "POST",
      headers: { ...headers, "idempotency-key": "bot-cancel-allowed-01" },
    });
    assert.equal(cancel.status, 202);

    const approval = await fetch(`${allowed.base}/approvals/approval-1/respond`, {
      method: "POST",
      headers: {
        ...headers,
        "content-type": "application/json",
        "idempotency-key": "bot-approval-allowed-01",
      },
      body: JSON.stringify({ decision: "deny" }),
    });
    assert.equal(approval.status, 200);
    assert.equal(
      allowed.calls.some((call) => call.startsWith("chat-rename:")),
      true,
    );
    assert.equal(
      allowed.calls.some((call) => call.startsWith("turn:")),
      true,
    );
    assert.equal(
      allowed.calls.some((call) => call.startsWith("cancel:")),
      true,
    );
    assert.equal(
      allowed.calls.some((call) => call.startsWith("approval:")),
      true,
    );
  } finally {
    await allowed.close();
  }
});

test("Bot write authority is rechecked inside the mutation gate before effects", async () => {
  let writeChecks = 0;
  const app = await fixture({
    botChat: true,
    capabilities: ["chat:read", "chat:write", "bot:read", "bot:write"],
    acceptsBotCapabilities: true,
    botChatAuthorization: (request) => {
      if (request.access !== "write") return true;
      writeChecks += 1;
      return writeChecks === 1;
    },
  });
  try {
    const response = await fetch(`${app.base}/chats/chat-1/turns`, {
      method: "POST",
      headers: {
        authorization: `Bearer ${"a".repeat(43)}`,
        "aiden-protocol-version": "1",
        "content-type": "application/json",
        "idempotency-key": "bot-policy-race-0001",
      },
      body: JSON.stringify({ text: "Must not run after narrowing" }),
    });

    assert.equal(response.status, 404);
    assert.equal((await response.json()).error.code, "not_found");
    assert.equal(writeChecks, 2);
    assert.equal(app.calls.includes("chat-mutation:chat-1"), true);
    assert.equal(
      app.calls.some((call) => call.startsWith("turn:")),
      false,
    );
  } finally {
    await app.close();
  }
});

test("ordinary move-to-workspace rejects authorized Bot chats", async () => {
  const app = await fixture({
    botChat: true,
    capabilities: ["chat:read", "chat:write", "bot:read", "bot:write"],
    acceptsBotCapabilities: true,
    botChatAuthorization: () => true,
  });
  try {
    const response = await fetch(`${app.base}/chats/chat-1/move`, {
      method: "POST",
      headers: {
        authorization: `Bearer ${"a".repeat(43)}`,
        "aiden-protocol-version": "1",
        "content-type": "application/json",
        "if-match": `rev_${"c".repeat(43)}`,
        "idempotency-key": "bot-move-blocked-0001",
      },
      body: JSON.stringify({ workspaceId: "workspace-2", confirmedForeground: true }),
    });

    assert.equal(response.status, 404);
    assert.equal((await response.json()).error.code, "not_found");
    assert.equal(
      app.calls.some((call) => call.startsWith("chat-move:")),
      false,
    );
  } finally {
    await app.close();
  }
});

test("successful JSON reads negotiate gzip and revalidation only when the client opts in", async () => {
  const app = await fixture({ capabilities: ["chat:read", "chat:write"], largeChatResponse: true });
  const get = (path: string, headers: Record<string, string>, method = "GET") =>
    new Promise<{ status: number; headers: IncomingHttpHeaders; body: Buffer }>(
      (resolve, reject) => {
        const request = httpRequest(
          `${app.base}${path}`,
          {
            method,
            headers: {
              authorization: `Bearer ${"a".repeat(43)}`,
              "aiden-protocol-version": "1",
              ...headers,
            },
          },
          (response) => {
            const chunks: Buffer[] = [];
            response.on("data", (chunk: Buffer) => chunks.push(chunk));
            response.on("end", () =>
              resolve({
                status: response.statusCode!,
                headers: response.headers,
                body: Buffer.concat(chunks),
              }),
            );
          },
        );
        request.on("error", reject);
        request.end();
      },
    );
  try {
    // A client that advertises nothing receives the unchanged identity body.
    const plain = await get("/chats/chat-1", {});
    assert.equal(plain.status, 200);
    assert.equal(plain.headers["content-encoding"], undefined);
    assert.equal(plain.headers["content-length"], String(plain.body.length));
    const transcript = JSON.parse(plain.body.toString("utf8"));
    assert.equal(transcript.messages.length, 40);
    assert.ok(plain.body.length > 1024);
    const etag = plain.headers.etag;
    assert.ok(etag);

    // URLSession/OkHttp-style negotiation gets a smaller, equivalent body.
    const compressed = await get("/chats/chat-1", { "accept-encoding": "gzip, deflate, br" });
    assert.equal(compressed.status, 200);
    assert.equal(compressed.headers["content-encoding"], "gzip");
    assert.ok(compressed.body.length < plain.body.length / 2);
    assert.deepEqual(JSON.parse(gunzipSync(compressed.body).toString("utf8")), transcript);
    assert.equal(
      compressed.headers.etag,
      etag,
      "the ETag identifies the representation, not its coding",
    );

    // Peer transports that pin identity (or refuse gzip) are never encoded.
    for (const acceptEncoding of ["identity", "gzip;q=0, identity", "*;q=0"]) {
      const identity = await get("/chats/chat-1", { "accept-encoding": acceptEncoding });
      assert.equal(identity.headers["content-encoding"], undefined, acceptEncoding);
      assert.deepEqual(JSON.parse(identity.body.toString("utf8")), transcript);
    }

    // Revalidation with the current tag is a body-less 304; any other tag is a full read.
    const notModified = await get("/chats/chat-1", { "if-none-match": `"other", ${etag}` });
    assert.equal(notModified.status, 304);
    assert.equal(notModified.body.length, 0);
    assert.equal(notModified.headers.etag, etag);
    const stale = await get("/chats/chat-1", { "if-none-match": 'W/"stale"' });
    assert.equal(stale.status, 200);
    assert.deepEqual(JSON.parse(stale.body.toString("utf8")), transcript);

    // Errors are never revalidated or encoded.
    const missing = await get("/chats/chat-1/unknown-route", {
      "accept-encoding": "gzip",
      "if-none-match": "*",
    });
    assert.equal(missing.status, 404);
    assert.equal(missing.headers["content-encoding"], undefined);
    assert.equal(missing.headers.etag, undefined);
  } finally {
    await app.close();
  }
});

test("oversized JSON projections fail safely before success headers are committed", async () => {
  const app = await fixture({
    capabilities: ["chat:read"],
    oversizedChatResponse: true,
  });
  try {
    const response = await fetch(`${app.base}/chats/chat-1`, {
      headers: {
        authorization: `Bearer ${"a".repeat(43)}`,
        "aiden-protocol-version": "1",
      },
    });
    const body = await response.text();
    assert.equal(response.status, 413);
    assert.equal(JSON.parse(body).error.code, "payload_too_large");
    assert.ok(Buffer.byteLength(body, "utf8") < AIDEN_REMOTE_MAX_JSON_RESPONSE_BYTES);
    assert.equal(response.headers.get("content-length"), String(Buffer.byteLength(body, "utf8")));
    assert.equal(app.calls.includes("chat-get:chat-1"), true);
  } finally {
    await app.close();
  }
});

test("chat classification failures normalize retained chat, stream, SSE, and approval identifiers", async () => {
  const headers = {
    authorization: `Bearer ${"a".repeat(43)}`,
    "aiden-protocol-version": "1",
  };
  const capabilities: AidenRemoteCapability[] = ["chat:read", "chat:write", "approval:respond"];

  for (const chatClassification of ["missing", "error"] as const) {
    const app = await fixture({ capabilities, chatClassification });
    try {
      const chat = await fetch(`${app.base}/chats/chat-1`, { headers });
      assert.equal(chat.status, 404);
      assert.equal((await chat.json()).error.code, "not_found");

      const stream = await fetch(`${app.base}/streams/stream-1`, { headers });
      assert.equal(stream.status, 404);
      assert.equal((await stream.json()).error.code, "not_found");

      const events = await fetch(`${app.base}/streams/stream-1/events`, { headers });
      assert.equal(events.status, 404);
      assert.equal((await events.json()).error.code, "not_found");

      const approvalSnapshot = await fetch(`${app.base}/streams/stream-1/approval`, { headers });
      assert.equal(approvalSnapshot.status, 404);
      assert.equal((await approvalSnapshot.json()).error.code, "not_found");

      const cancel = await fetch(`${app.base}/streams/stream-1/cancel`, {
        method: "POST",
        headers: { ...headers, "idempotency-key": `classification-${chatClassification}-cancel` },
      });
      assert.equal(cancel.status, 404);
      assert.equal((await cancel.json()).error.code, "not_found");

      const approval = await fetch(`${app.base}/approvals/approval-1/respond`, {
        method: "POST",
        headers: {
          ...headers,
          "content-type": "application/json",
          "idempotency-key": `classification-${chatClassification}-approval`,
        },
        body: JSON.stringify({ decision: "deny" }),
      });
      assert.equal(approval.status, 409);
      assert.equal((await approval.json()).error.code, "approval_expired");

      assert.equal(
        app.calls.some((call) => call.startsWith("chat-get:")),
        false,
      );
      assert.equal(
        app.calls.some((call) => call.startsWith("events:")),
        false,
      );
      assert.equal(
        app.calls.some((call) => call.startsWith("cancel:")),
        false,
      );
      assert.equal(
        app.calls.some((call) => call.startsWith("approval:")),
        false,
      );
    } finally {
      await app.close();
    }
  }
});

test("authenticated usage returns privacy-safe Mac aggregates with a bounded range", async () => {
  const app = await fixture({ capabilities: ["server:read"] });
  const headers = {
    authorization: `Bearer ${"a".repeat(43)}`,
    "aiden-protocol-version": "1",
  };
  try {
    const response = await fetch(`${app.base}/usage?range=30d`, { headers });
    assert.equal(response.status, 200);
    const summary = await response.json();
    assert.equal(summary.range, "30d");
    assert.equal(summary.totals.requests, 12);
    assert.equal(JSON.stringify(summary).includes("chatId"), false);

    // Revision 71: the host-local calendar month so far.
    const month = await fetch(`${app.base}/usage?range=month`, { headers });
    assert.equal(month.status, 200);
    assert.equal((await month.json()).range, "month");

    const invalid = await fetch(`${app.base}/usage?range=forever`, { headers });
    assert.equal(invalid.status, 400);
  } finally {
    await app.close();
  }
});

test("paired clients can inspect and use bounded Mac transcription without exposing it to read-only devices", async () => {
  const app = await fixture({ capabilities: ["server:read", "chat:write"] });
  const headers = {
    authorization: `Bearer ${"a".repeat(43)}`,
    "aiden-protocol-version": "1",
  };
  try {
    const status = await fetch(`${app.base}/speech`, { headers });
    assert.equal(status.status, 200);
    assert.equal((await status.json()).input.partialResults, false);

    const transcription = await fetch(`${app.base}/speech/transcriptions`, {
      method: "POST",
      headers: { ...headers, "content-type": "application/json" },
      body: JSON.stringify({
        encoding: "pcm_s16le",
        sampleRate: 16_000,
        channels: 1,
        pcmBase64: Buffer.from([0, 0]).toString("base64"),
        modelId: "parakeet-v3",
      }),
    });
    assert.equal(transcription.status, 200);
    assert.deepEqual(await transcription.json(), {
      text: "Hello from the Mac",
      modelId: "parakeet-v3",
    });
    assert.equal(app.calls.includes("speech:status"), true);
    assert.equal(app.calls.includes("speech:transcribe:object"), true);

    const maximumPcm = Buffer.alloc(16_000 * 2 * 60).toString("base64");
    const maximumBody = JSON.stringify({
      encoding: "pcm_s16le",
      sampleRate: 16_000,
      channels: 1,
      pcmBase64: maximumPcm,
      modelId: "parakeet-v3",
    });
    assert.ok(Buffer.byteLength(maximumBody) <= AIDEN_REMOTE_MAX_SPEECH_REQUEST_BYTES);
    const maximum = await fetch(`${app.base}/speech/transcriptions`, {
      method: "POST",
      headers: { ...headers, "content-type": "application/json" },
      body: maximumBody,
    });
    assert.equal(maximum.status, 200);

    const oversized = await fetch(`${app.base}/speech/transcriptions`, {
      method: "POST",
      headers: { ...headers, "content-type": "application/json" },
      body: "x".repeat(AIDEN_REMOTE_MAX_SPEECH_REQUEST_BYTES + 1),
    });
    assert.equal(oversized.status, 413);
  } finally {
    await app.close();
  }

  const readOnly = await fixture({ capabilities: ["server:read"] });
  try {
    const denied = await fetch(`${readOnly.base}/speech/transcriptions`, {
      method: "POST",
      headers: { ...headers, "content-type": "application/json" },
      body: JSON.stringify({}),
    });
    assert.equal(denied.status, 403);
    assert.equal((await denied.json()).error.code, "capability_denied");
  } finally {
    await readOnly.close();
  }
});

test("speech request gzip is advertised and accepts only one bounded member", async () => {
  const app = await fixture({ capabilities: ["server:read", "chat:write"] });
  const headers = {
    authorization: `Bearer ${"a".repeat(43)}`,
    "aiden-protocol-version": "1",
    "content-type": "application/json",
  };
  const body = JSON.stringify({
    encoding: "pcm_s16le",
    sampleRate: 16_000,
    channels: 1,
    pcmBase64: Buffer.from([0, 0]).toString("base64"),
    modelId: "parakeet-v3",
  });
  const gzip = gzipSync(body);
  const send = async (payload: Buffer | string, encoding?: string) => {
    const response = await fetch(`${app.base}/speech/transcriptions`, {
      method: "POST",
      headers: { ...headers, ...(encoding === undefined ? {} : { "content-encoding": encoding }) },
      body: typeof payload === "string" ? payload : new Uint8Array(payload),
    });
    return {
      status: response.status,
      error: response.ok ? undefined : (await response.json()).error.code,
    };
  };
  try {
    const server = await fetch(`${app.base}/server`, { headers });
    assert.equal(server.status, 200);
    assert.equal((await server.json()).features.includes("speech-request-gzip-v1"), true);

    assert.deepEqual(await send(body), { status: 200, error: undefined });
    assert.deepEqual(await send(body, "identity"), { status: 200, error: undefined });
    assert.deepEqual(await send(gzip, "gzip"), { status: 200, error: undefined });
    const admitted = app.calls.filter((call) => call === "speech:transcribe:object").length;
    assert.equal(admitted, 3);

    const oversizedDecoded = gzipSync(
      Buffer.alloc(AIDEN_REMOTE_MAX_SPEECH_REQUEST_BYTES + 1, 0x20),
    );
    assert.ok(oversizedDecoded.length < AIDEN_REMOTE_MAX_SPEECH_REQUEST_BYTES);
    const rejected: Array<[Buffer | string, string, number, string]> = [
      ["{}", "br", 415, "invalid_request"],
      [gzip, "gzip, identity", 415, "invalid_request"],
      [Buffer.from("not gzip"), "gzip", 400, "invalid_request"],
      [Buffer.concat([gzip, Buffer.from("trailing")]), "gzip", 400, "invalid_request"],
      [Buffer.concat([gzip, gzipSync("{}")]), "gzip", 400, "invalid_request"],
      [Buffer.concat([gzip.subarray(0, -8), Buffer.alloc(8)]), "gzip", 400, "invalid_request"],
      [oversizedDecoded, "gzip", 413, "payload_too_large"],
      [
        Buffer.alloc(AIDEN_REMOTE_MAX_SPEECH_REQUEST_BYTES + 1, 0x41),
        "gzip",
        413,
        "payload_too_large",
      ],
    ];
    for (const [payload, encoding, status, error] of rejected) {
      assert.deepEqual(await send(payload, encoding), { status, error }, encoding);
    }
    assert.equal(app.calls.filter((call) => call === "speech:transcribe:object").length, admitted);
  } finally {
    await app.close();
  }
});

test("hosts without speech do not advertise gzip speech requests", async () => {
  const app = await fixture({ capabilities: ["server:read"], speechAvailable: false });
  try {
    const response = await fetch(`${app.base}/server`, {
      headers: {
        authorization: `Bearer ${"a".repeat(43)}`,
        "aiden-protocol-version": "1",
      },
    });
    assert.equal(response.status, 200);
    assert.equal((await response.json()).features.includes("speech-request-gzip-v1"), false);
  } finally {
    await app.close();
  }
});

test("speech transcription authenticates before buffering its larger request body", async () => {
  const app = await fixture({ capabilities: ["chat:write"] });
  try {
    const target = new URL(`${app.base}/speech/transcriptions`);
    const response = new Promise<{ status: number; body: string }>((resolve, reject) => {
      const request = httpRequest(
        {
          host: target.hostname,
          port: target.port,
          path: target.pathname,
          method: "POST",
          headers: {
            "aiden-protocol-version": "1",
            "content-type": "application/json",
            "content-length": String(AIDEN_REMOTE_MAX_SPEECH_REQUEST_BYTES + 1),
          },
        },
        (incoming) => {
          const chunks: Buffer[] = [];
          incoming.on("data", (chunk) => chunks.push(Buffer.from(chunk)));
          incoming.on("end", () =>
            resolve({
              status: incoming.statusCode ?? 0,
              body: Buffer.concat(chunks).toString("utf8"),
            }),
          );
        },
      );
      request.once("error", reject);
      // Do not send the declared body. The unauthenticated request must settle
      // without waiting for or allocating the large upload.
      request.end();
    });
    const result = await response;
    assert.equal(result.status, 401);
    assert.equal(JSON.parse(result.body).error.code, "authentication_required");
    assert.equal(
      app.calls.some((entry) => entry.startsWith("speech:transcribe")),
      false,
    );
  } finally {
    await app.close();
  }
});

test("authenticated file index, read, and versioned write routes preserve opaque identifiers", async () => {
  const app = await fixture({ capabilities: ["files:read", "files:write"] });
  const headers = {
    authorization: `Bearer ${"a".repeat(43)}`,
    "aiden-protocol-version": "1",
  };
  const fileId = `file_${"f".repeat(43)}`;
  try {
    const index = await fetch(`${app.base}/workspaces/workspace-1/files`, { headers });
    assert.equal(index.status, 200);
    assert.equal((await index.json()).entries[0].id, fileId);

    const document = await fetch(`${app.base}/workspaces/workspace-1/files/${fileId}`, { headers });
    assert.equal(document.status, 200);
    assert.equal((await document.json()).displayPath, "Sources/App.swift");

    const saved = await fetch(`${app.base}/workspaces/workspace-1/files/${fileId}`, {
      method: "PUT",
      headers: { ...headers, "content-type": "application/json" },
      body: JSON.stringify({ content: "let value = 2\n", expectedVersion: "a".repeat(64) }),
    });
    assert.equal(saved.status, 200);
    assert.equal((await saved.json()).version, "b".repeat(64));
    assert.deepEqual(app.calls, [
      "files:device-authorized-12345678:workspace-1",
      `file-read:device-authorized-12345678:workspace-1:${fileId}`,
      `file-write:device-authorized-12345678:workspace-1:${fileId}`,
    ]);
  } finally {
    await app.close();
  }
});

test("authenticated Git review and confirmed managed-worktree routes preserve mutation preconditions", async () => {
  const app = await fixture({ capabilities: ["git:read", "git:write"] });
  const headers = {
    authorization: `Bearer ${"a".repeat(43)}`,
    "aiden-protocol-version": "1",
  };
  const createKey = "git-worktree-create-key-0001";
  const deleteKey = "git-worktree-delete-key-0001";
  const revision = `rev_${"r".repeat(43)}`;
  try {
    const review = await fetch(`${app.base}/workspaces/workspace-1/git/review`, { headers });
    assert.equal(review.status, 200);
    assert.equal((await review.json()).result.kind, "review");

    const created = await fetch(`${app.base}/workspaces/workspace-1/git/worktrees`, {
      method: "POST",
      headers: { ...headers, "content-type": "application/json", "idempotency-key": createKey },
      body: JSON.stringify({ branch: "feature/mobile", name: "Mobile", confirmedForeground: true }),
    });
    assert.equal(created.status, 202);

    const missingRevision = await fetch(`${app.base}/workspaces/workspace-2/git/managed-worktree`, {
      method: "DELETE",
      headers: { ...headers, "content-type": "application/json", "idempotency-key": deleteKey },
      body: JSON.stringify({ confirmedForeground: true }),
    });
    assert.equal(missingRevision.status, 400);

    const removed = await fetch(`${app.base}/workspaces/workspace-2/git/managed-worktree`, {
      method: "DELETE",
      headers: {
        ...headers,
        "content-type": "application/json",
        "idempotency-key": deleteKey,
        "if-match": revision,
      },
      body: JSON.stringify({ confirmedForeground: true }),
    });
    assert.equal(removed.status, 202);
    assert.deepEqual(app.calls, [
      "git-review:device-authorized-12345678:workspace-1",
      `git-worktree-create:device-authorized-12345678:workspace-1:${createKey}`,
      `git-worktree-delete:device-authorized-12345678:workspace-2:${revision}:${deleteKey}`,
    ]);
  } finally {
    await app.close();
  }
});

test("authenticated scheduled-task routes enforce capability and mutation preconditions", async () => {
  const app = await fixture({ capabilities: ["schedule:read", "schedule:write"] });
  const headers = {
    authorization: `Bearer ${"a".repeat(43)}`,
    "aiden-protocol-version": "1",
  };
  const key = "schedule-action-key-0001";
  try {
    const listed = await fetch(`${app.base}/scheduled-tasks`, { headers });
    assert.equal(listed.status, 200);

    const scripts = await fetch(`${app.base}/scheduled-tasks/scripts?workspaceId=workspace-1`, {
      headers,
    });
    assert.equal(scripts.status, 200);
    assert.match((await scripts.json()).scripts[0].id, /^script_/u);

    const mcpServers = await fetch(`${app.base}/scheduled-tasks/mcp-servers`, { headers });
    assert.equal(mcpServers.status, 200);
    assert.deepEqual(await mcpServers.json(), { servers: [{ id: "mcp-1", name: "GitHub" }] });

    const created = await fetch(`${app.base}/scheduled-tasks`, {
      method: "POST",
      headers: { ...headers, "content-type": "application/json", "idempotency-key": key },
      body: JSON.stringify({
        name: "Daily",
        schedule: "0 8 * * *",
        timezone: "UTC",
        mode: "llm",
        permission: "read-only",
        prompt: "Summarize",
        confirmedForeground: true,
      }),
    });
    assert.equal(created.status, 201);

    const missingRevision = await fetch(`${app.base}/scheduled-tasks/task-1/pause`, {
      method: "POST",
      headers: { ...headers, "idempotency-key": key },
    });
    assert.equal(missingRevision.status, 400);

    const paused = await fetch(`${app.base}/scheduled-tasks/task-1/pause`, {
      method: "POST",
      headers: { ...headers, "idempotency-key": key, "if-match": "rev-task-1" },
    });
    assert.equal(paused.status, 202);

    const missingRunRevision = await fetch(`${app.base}/scheduled-tasks/task-1/run`, {
      method: "POST",
      headers: { ...headers, "idempotency-key": key },
    });
    assert.equal(missingRunRevision.status, 400);

    const run = await fetch(`${app.base}/scheduled-tasks/task-1/run`, {
      method: "POST",
      headers: { ...headers, "idempotency-key": key, "if-match": "rev-task-1" },
    });
    assert.equal(run.status, 202);
    assert.equal((await run.json()).runId, "run-1");

    const history = await fetch(`${app.base}/scheduled-tasks/task-1/runs`, { headers });
    assert.equal(history.status, 200);
    assert.deepEqual(app.calls, [
      "schedule-list:device-authorized-12345678",
      "schedule-scripts:device-authorized-12345678:workspace-1",
      `schedule-create:device-authorized-12345678:${key}`,
      `schedule-pause:device-authorized-12345678:task-1:rev-task-1:${key}`,
      `schedule-run:device-authorized-12345678:task-1:rev-task-1:${key}`,
      "schedule-runs:task-1",
    ]);
  } finally {
    await app.close();
  }
});

test("the scheduled-notifications feed enforces schedule:read and a strict since cursor", async () => {
  const app = await fixture({ capabilities: ["schedule:read"] });
  const headers = {
    authorization: `Bearer ${"a".repeat(43)}`,
    "aiden-protocol-version": "1",
  };
  try {
    const feed = await fetch(`${app.base}/scheduled-tasks/notifications`, { headers });
    assert.equal(feed.status, 200);
    assert.deepEqual(await feed.json(), { notifications: [], now: 2_000 });
    assert.deepEqual(app.calls, ["schedule-notifications:"]);

    const cursor = await fetch(`${app.base}/scheduled-tasks/notifications?since=1700000000000`, {
      headers,
    });
    assert.equal(cursor.status, 200);
    assert.deepEqual(app.calls[app.calls.length - 1], "schedule-notifications:1700000000000");

    // 9999999999999999 (16 digits) passes the regex but exceeds Number.MAX_SAFE_INTEGER;
    // 99999999999999999 (17 digits) is rejected by the regex itself — both must 400.
    for (const query of [
      "since=-1",
      "since=1.5",
      "since=1e5",
      "since=01",
      "since=",
      "since=1&since=2",
      "since=9999999999999999",
      "since=99999999999999999",
      "other=1",
    ]) {
      const rejected = await fetch(`${app.base}/scheduled-tasks/notifications?${query}`, {
        headers,
      });
      assert.equal(rejected.status, 400, query);
    }
  } finally {
    await app.close();
  }

  const unscoped = await fixture({ capabilities: ["schedule:write"] });
  try {
    const denied = await fetch(`${unscoped.base}/scheduled-tasks/notifications`, { headers });
    assert.equal(denied.status, 403);
  } finally {
    await unscoped.close();
  }
});

test("workspace routes reject query aliases, duplicate query keys, and missing mutation preconditions", async () => {
  const app = await fixture({
    capabilities: ["workspace:read", "workspace:manage", "workspace:browse"],
  });
  const headers = {
    authorization: `Bearer ${"a".repeat(43)}`,
    "aiden-protocol-version": "1",
  };
  try {
    const aliased = await fetch(`${app.base}/workspaces?workspaceId=secret`, { headers });
    assert.equal(aliased.status, 400);
    assert.equal((await aliased.json()).error.code, "invalid_request");

    const location = `loc_${"l".repeat(43)}`;
    const duplicate = await fetch(
      `${app.base}/workspace-browser/children?location=${location}&location=${location}`,
      { headers },
    );
    assert.equal(duplicate.status, 400);

    const missingRevision = await fetch(`${app.base}/workspaces/workspace-1`, {
      method: "DELETE",
      headers,
    });
    assert.equal(missingRevision.status, 400);

    const encodedAlias = await fetch(
      `${app.base}/workspace-browser/children?location=loc_%61${"a".repeat(42)}`,
      { headers },
    );
    assert.equal(encodedAlias.status, 400);
  } finally {
    await app.close();
  }
});

test("revoked and capability-limited credentials fail with stable classifications", async () => {
  for (const [mode, code] of [
    ["revoked", "credential_revoked"],
    ["denied", "capability_denied"],
    ["invalid", "authentication_required"],
  ] as const) {
    const app = await fixture({ authenticate: mode });
    try {
      const response = await fetch(`${app.base}/server`, {
        headers: {
          authorization: `Bearer ${"a".repeat(43)}`,
          "aiden-protocol-version": "1",
        },
      });
      assert.equal((await response.json()).error.code, code);
    } finally {
      await app.close();
    }
  }
});

test("a lead chat's internal chat audience is never reachable over HTTP", async () => {
  const app = await fixture({
    deviceId: "chat:lead-1",
    capabilities: ["server:read", "chat:read", "chat:write"],
  });
  try {
    const response = await fetch(`${app.base}/server`, {
      headers: { authorization: `Bearer ${"a".repeat(43)}`, "aiden-protocol-version": "1" },
    });
    assert.equal(response.status, 401);
    assert.equal((await response.json()).error.code, "authentication_required");
  } finally {
    await app.close();
  }
});

test("a body stalled across revocation cannot admit a turn after authorization is blocked", async () => {
  let blocked = false;
  const app = await fixture({
    capabilities: ["chat:write"],
    authorizationBlocked: () => blocked,
  });
  try {
    const target = new URL(`${app.base}/chats/chat-1/turns`);
    const response = new Promise<{ status: number; body: string }>((resolve, reject) => {
      const request = httpRequest(
        {
          host: target.hostname,
          port: target.port,
          path: target.pathname,
          method: "POST",
          headers: {
            authorization: `Bearer ${"a".repeat(43)}`,
            "aiden-protocol-version": "1",
            "content-type": "application/json",
            "idempotency-key": "turn-stalled-revocation-0001",
          },
        },
        (incoming) => {
          const chunks: Buffer[] = [];
          incoming.on("data", (chunk) => chunks.push(Buffer.from(chunk)));
          incoming.on("end", () =>
            resolve({
              status: incoming.statusCode ?? 0,
              body: Buffer.concat(chunks).toString("utf8"),
            }),
          );
        },
      );
      request.once("error", reject);
      request.write("{");
      blocked = true;
      request.end("}");
    });
    const result = await response;
    assert.equal(result.status, 403);
    assert.equal(JSON.parse(result.body).error.code, "credential_revoked");
    assert.equal(
      app.calls.some((entry) => entry.startsWith("turn:")),
      false,
    );
  } finally {
    await app.close();
  }
});

test("a stalled Bot mutation body is parsed before revocation admission", async () => {
  let blocked = false;
  const app = await fixture({
    capabilities: ["bot:read", "bot:write"],
    acceptsBotCapabilities: true,
    authorizationBlocked: () => blocked,
  });
  try {
    const target = new URL(`${app.base}/bots`);
    const response = new Promise<{ status: number; body: string }>((resolve, reject) => {
      const request = httpRequest(
        {
          host: target.hostname,
          port: target.port,
          path: target.pathname,
          method: "POST",
          headers: {
            authorization: `Bearer ${"a".repeat(43)}`,
            "aiden-protocol-version": "1",
            "content-type": "application/json",
            "idempotency-key": "bot-stalled-revocation-001",
          },
        },
        (incoming) => {
          const chunks: Buffer[] = [];
          incoming.on("data", (chunk) => chunks.push(Buffer.from(chunk)));
          incoming.on("end", () =>
            resolve({
              status: incoming.statusCode ?? 0,
              body: Buffer.concat(chunks).toString("utf8"),
            }),
          );
        },
      );
      request.once("error", reject);
      request.write("{");
      blocked = true;
      request.end("}");
    });
    const result = await response;
    assert.equal(result.status, 403);
    assert.equal(JSON.parse(result.body).error.code, "credential_revoked");
    assert.equal(
      app.calls.some((entry) => entry.startsWith("bots:create:")),
      false,
    );
  } finally {
    await app.close();
  }
});

test("pairing rejects duplicate JSON fields, browser origins, and oversized bodies", async () => {
  const app = await fixture();
  try {
    const duplicate = await fetch(`${app.base}/pairing/exchange`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: `{"secret":"${"x".repeat(43)}","secret":"${"y".repeat(43)}"}`,
    });
    assert.equal(duplicate.status, 400);
    assert.equal((await duplicate.json()).error.code, "invalid_request");

    const browser = await fetch(`${app.base}/health`, {
      headers: { origin: "https://attacker.example" },
    });
    assert.equal(browser.status, 403);

    const oversized = await fetch(`${app.base}/pairing/exchange`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ value: "x".repeat(1_048_576) }),
    });
    assert.equal(oversized.status, 413);
    assert.equal((await oversized.json()).error.code, "payload_too_large");
    await new Promise((resolve) => setImmediate(resolve));
    assert.equal(app.logs.length, 3);
  } finally {
    await app.close();
  }
});

test("manual pairing bootstrap is bounded, origin-rejecting, and does not accept input", async () => {
  const app = await fixture();
  try {
    const response = await fetch(`${app.base}/pairing/manual-bootstrap`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: "{}",
    });
    assert.equal(response.status, 200);
    const body = (await response.json()) as Record<string, unknown>;
    assert.equal(body.kind, "aiden-manual-pairing-v1");
    assert.equal("secret" in body, false);
    assert.equal("manualCode" in body, false);

    const withInput = await fetch(`${app.base}/pairing/manual-bootstrap`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: '{"code":"do-not-send-codes"}',
    });
    assert.equal(withInput.status, 400);
    assert.equal((await withInput.json()).error.code, "invalid_request");

    const browser = await fetch(`${app.base}/pairing/manual-bootstrap`, {
      method: "POST",
      headers: {
        "content-type": "application/json",
        origin: "https://attacker.example",
      },
      body: "{}",
    });
    assert.equal(browser.status, 403);
  } finally {
    await app.close();
  }
});

test("an outside app's MCP credential is refused by the Remote API like an unknown one", async () => {
  const headers = { authorization: `Bearer ${"a".repeat(43)}`, "aiden-protocol-version": "1" };
  const capabilities: AidenRemoteCapability[] = ["server:read", "chat:read", "chat:write"];
  const phone = await fixture({ deviceType: "iphone", capabilities });
  try {
    assert.equal((await fetch(`${phone.base}/chats`, { headers })).status, 200);
  } finally {
    await phone.close();
  }
  const app = await fixture({ deviceType: "agent", capabilities });
  try {
    const response = await fetch(`${app.base}/chats`, { headers });
    assert.equal(response.status, 401);
    assert.equal((await response.json()).error.code, "authentication_required");
    assert.equal(
      app.calls.some((entry) => entry.startsWith("chat-list:")),
      false,
    );
  } finally {
    await app.close();
  }
});

test("unknown routes and query aliases fail without reflecting untrusted input", async () => {
  const app = await fixture();
  try {
    const canary = "do-not-reflect-this-secret";
    const response = await fetch(`${app.base}/health?value=${canary}`);
    const body = await response.text();
    assert.equal(response.status, 400);
    assert.equal(body.includes(canary), false);
    const missing = await fetch(`${app.base}/missing`);
    assert.equal((await missing.json()).error.code, "not_found");
  } finally {
    await app.close();
  }
});

test("request logs carry the HTTP method and a query-free canonical route template", async () => {
  const app = await fixture({ capabilities: ["chat:read"] });
  const headers = {
    authorization: `Bearer ${"a".repeat(43)}`,
    "aiden-protocol-version": "1",
  };
  try {
    // A matched route failing after resolution still reports the concrete
    // method and canonical route template (never the literal chat id).
    const denied = await fetch(`${app.base}/chats/chat-1`, {
      headers: { "aiden-protocol-version": "1" },
    });
    assert.equal(denied.status, 401);
    let entry = app.logs[app.logs.length - 1] as Record<string, unknown>;
    assert.equal(entry.method, "GET");
    assert.equal(entry.route, "chat");
    assert.equal(entry.routePath, "/chats/:id");
    assert.equal(JSON.stringify(app.logs).includes("chat-1"), false);

    // Query strings are never reflected into the recorded route.
    const listed = await fetch(`${app.base}/chats?workspaceId=workspace-1`, { headers });
    assert.equal(listed.status, 200);
    entry = app.logs[app.logs.length - 1] as Record<string, unknown>;
    assert.equal(entry.method, "GET");
    assert.equal(entry.routePath, "/chats");
    assert.equal(JSON.stringify(app.logs).includes("workspaceId"), false);
    assert.equal(JSON.stringify(app.logs).includes("?"), false);

    // Unknown routes omit the canonical route and never echo the raw path.
    const missing = await fetch(`${app.base}/missing`);
    assert.equal(missing.status, 404);
    entry = app.logs[app.logs.length - 1] as Record<string, unknown>;
    assert.equal(entry.method, "GET");
    assert.equal(entry.route, "unknown");
    assert.equal("routePath" in entry, false);
    assert.equal(JSON.stringify(app.logs).includes("/missing"), false);
  } finally {
    await app.close();
  }
});

const ROUTE_METHOD_CANDIDATES = ["GET", "POST", "PUT", "PATCH", "DELETE"] as const;

/**
 * Instantiate a declared route template with one concrete request path. `:param`
 * segments receive tokens that satisfy the matching capture grammars in the
 * router (plain ids accept `x1`; `:fileId`, `:attachmentId`, and
 * `:avatarRevision` and `:jobId` carry required prefixes; the git/scheduled `:action`
 * families require one of their fixed action literals).
 */
function concreteRequestPath(template: string): string {
  let parameterIndex = 0;
  return template
    .split("/")
    .map((segment) => {
      if (!segment.startsWith(":")) return segment;
      parameterIndex += 1;
      if (template.startsWith("/live/sessions/"))
        return segment === ":id" ? `live_${"l".repeat(20)}` : "events";
      switch (segment) {
        case ":fileId":
          return `file_${"f".repeat(43)}`;
        case ":attachmentId":
          return `att_${"a".repeat(43)}`;
        case ":avatarRevision":
          return `avatar_revision_${"a".repeat(32)}`;
        case ":jobId":
          return template.includes("/jobs/") ? "job_0000000a" : `x${parameterIndex}`;
        case ":segment":
        case ":offset":
          return "0";
        case ":token":
          return "t".repeat(43);
        case ":attachmentName":
          return `x${parameterIndex}.png`;
        case ":kind":
          return template.includes("/open-work/") || template.includes("/peer-exchanges/")
            ? "source"
            : `x${parameterIndex}`;
        case ":action":
          if (template.includes("/git/")) return "review";
          return template.includes("/fork-summary/") ? "retry" : "run";
        default:
          return `x${parameterIndex}`;
      }
    })
    .join("/");
}

test("every declared remote route template resolves to its own label and exact routePath", async () => {
  const app = await fixture({
    capabilities: ["chat:read", "chat:write", "schedule:read", "schedule:write"],
  });
  const failures: string[] = [];
  try {
    for (const [label, templates] of Object.entries(AIDEN_REMOTE_ROUTE_TEMPLATES) as Array<
      [AidenRemoteRouteLabel, readonly string[]]
    >) {
      if (label === "unknown") continue;
      for (const template of templates) {
        const path = concreteRequestPath(template);
        let resolved = false;
        for (const method of ROUTE_METHOD_CANDIDATES) {
          const response = await fetch(`${app.base}${path}`, { method });
          await response.arrayBuffer();
          const entry = app.logs[app.logs.length - 1] as Record<string, unknown> | undefined;
          if (entry?.route === label && entry?.routePath === template) {
            assert.equal(
              remoteRouteTemplate(label, path),
              template,
              `${label} ${template} must derive its own canonical route`,
            );
            resolved = true;
            break;
          }
        }
        if (!resolved) {
          failures.push(`${label}: ${template} (instantiated as ${path})`);
        }
      }
    }
    assert.deepEqual(
      failures,
      [],
      "a declared template with no matching router route is a mistranscription",
    );
  } finally {
    await app.close();
  }
});

/** Split a template or matcher literal into per-segment route shapes (`:x` for params). */
function routeShapeSegments(literal: string): string[] {
  let body = literal;
  if (body.startsWith("^")) body = body.slice(1);
  if (body.endsWith("$")) body = body.slice(0, -1);
  body = body.replace(/\\/gu, "");
  const segments = body.split("/");
  if (segments[0] === "") segments.shift();
  return segments.map((segment) =>
    segment.includes("(") || segment.startsWith(":") ? ":x" : segment,
  );
}

/** True when every literal segment of the matcher shape matches the template. */
function matcherCoveredByTemplate(matcher: string[], template: string[]): boolean {
  if (matcher.length !== template.length) return false;
  return matcher.every((segment, index) => {
    const declared = template[index];
    return declared === ":x" || declared === segment;
  });
}

test("every matcher path pattern in the router source is declared as a route template", () => {
  const source = readFileSync(new URL("./aiden-remote-router.ts", import.meta.url), "utf8");
  // The template table above the handler duplicates these matcher shapes by
  // hand; this scan starts at the handler so table literals never satisfy it.
  const handler = source.slice(source.indexOf("export function createAidenRemoteRequestHandler("));
  const matcherShapes = new Set<string>();
  const recordShape = (literal: string) => {
    const segments = routeShapeSegments(literal);
    if (segments.length > 0) matcherShapes.add(segments.join("/"));
  };
  // String-literal matchers (`path === "/scheduled-tasks/scripts"` and friends).
  // The handler body's only leading-slash string literals are route equality
  // checks, so single-segment routes (`/health`, `/chats`) are scanned too.
  for (const match of handler.matchAll(/["']((?:[^"'\\]|\\.)*)["']/gu)) {
    const literal = match[1] ?? "";
    if (literal.startsWith("/")) {
      recordShape(literal);
    }
  }
  // Regex matcher literals bound to `.exec(path)` (the `const XxxMatch` family).
  for (const match of handler.matchAll(
    /\bconst\s+[A-Za-z0-9_]+Match\s*=\s*\/([^\n]*?)\/u\.exec\(path\);/gu,
  )) {
    recordShape(match[1] ?? "");
  }
  const declaredShapes = Object.values(AIDEN_REMOTE_ROUTE_TEMPLATES)
    .flat()
    .map((template) => routeShapeSegments(template));
  // No allowlist is needed: the scan is confined to the handler body, where
  // every leading-slash literal is a route matcher rather than a header name,
  // internal prefix, or `path.includes("//")` guard.
  const uncovered = [...matcherShapes].filter(
    (shape) =>
      !declaredShapes.some((declared) => matcherCoveredByTemplate(shape.split("/"), declared)),
  );
  assert.deepEqual(
    uncovered,
    [],
    "every router matcher path must have a declared route template for routePath evidence",
  );
});

test("question prompts negotiate, project, and respond under the device grant", async () => {
  const app = await fixture({
    capabilities: ["server:read", "chat:read", "chat:write", "questions:respond"],
    acceptsProgressCapabilities: true,
  });
  const headers = {
    authorization: `Bearer ${"a".repeat(43)}`,
    "aiden-protocol-version": "1",
  };
  try {
    const server = await (await fetch(`${app.base}/server`, { headers })).json();
    assert.equal(server.features.includes("chat-question-prompts-v1"), true);
    assert.equal(server.capabilities.includes("questions:respond"), true);

    const snapshot = await fetch(`${app.base}/streams/stream-1/question`, { headers });
    assert.equal(snapshot.status, 200);
    const { question } = await snapshot.json();
    assert.equal(question.promptId, "q-prompt-1");
    assert.equal(question.questions[0].options.length, 2);

    const resolved = await fetch(`${app.base}/questions/q-prompt-1/respond`, {
      method: "POST",
      headers: {
        ...headers,
        "content-type": "application/json",
        "idempotency-key": "question-answer-key-01",
      },
      body: JSON.stringify({
        cancelled: false,
        answers: [{ questionIndex: 0, kind: "option", answer: "0.5 mm" }],
      }),
    });
    assert.equal(resolved.status, 200);
    assert.deepEqual(await resolved.json(), {
      promptId: "q-prompt-1",
      resolvedAt: new Date(6_000).toISOString(),
    });
    assert.equal(
      app.calls.some((call) => call.startsWith("question:device-authorized-12345678:q-prompt-1")),
      true,
    );
  } finally {
    app.close();
  }
});

test("question routes fail closed without the grant or the host surface", async () => {
  const headers = {
    authorization: `Bearer ${"a".repeat(43)}`,
    "aiden-protocol-version": "1",
  };

  const noGrant = await fixture({ capabilities: ["server:read", "chat:read", "chat:write"] });
  try {
    const server = await (await fetch(`${noGrant.base}/server`, { headers })).json();
    assert.equal(server.features.includes("chat-question-prompts-v1"), true);
    const denied = await fetch(`${noGrant.base}/questions/q-prompt-1/respond`, {
      method: "POST",
      headers: {
        ...headers,
        "content-type": "application/json",
        "idempotency-key": "question-answer-key-02",
      },
      body: JSON.stringify({ cancelled: true, answers: [] }),
    });
    assert.equal(denied.status, 403);
  } finally {
    noGrant.close();
  }

  const noSurface = await fixture({
    capabilities: ["server:read", "chat:read", "chat:write", "questions:respond"],
    acceptsProgressCapabilities: true,
    questionsAvailable: false,
  });
  try {
    const server = await (await fetch(`${noSurface.base}/server`, { headers })).json();
    assert.equal(server.features.includes("chat-question-prompts-v1"), false);
    const missing = await fetch(`${noSurface.base}/streams/stream-1/question`, { headers });
    assert.equal(missing.status, 404);
    const respondMissing = await fetch(`${noSurface.base}/questions/q-prompt-1/respond`, {
      method: "POST",
      headers: {
        ...headers,
        "content-type": "application/json",
        "idempotency-key": "question-answer-key-03",
      },
      body: JSON.stringify({ cancelled: true, answers: [] }),
    });
    assert.equal(respondMissing.status, 404);
  } finally {
    noSurface.close();
  }
});

test("chat skills route gates on negotiated skills:invoke and advertises its feature", async () => {
  const headers = {
    authorization: `Bearer ${"a".repeat(43)}`,
    "aiden-protocol-version": "1",
  };

  const legacy = await fixture({ capabilities: ["server:read", "chat:read"] });
  try {
    const server = await (await fetch(`${legacy.base}/server`, { headers })).json();
    assert.equal(
      server.features.includes("chat-skills-v1"),
      true,
      "the feature advertises the host wiring even before a device negotiates the grant",
    );
    const denied = await fetch(`${legacy.base}/chats/chat-1/skills`, { headers });
    assert.equal(denied.status, 403);
    assert.equal(
      legacy.calls.some((call) => call.startsWith("skill-catalog:")),
      false,
    );
  } finally {
    legacy.close();
  }

  const negotiated = await fixture({
    capabilities: ["server:read", "chat:read", "chat:write", "skills:invoke"],
    acceptsProgressCapabilities: true,
  });
  try {
    const server = await (await fetch(`${negotiated.base}/server`, { headers })).json();
    assert.equal(server.features.includes("chat-skills-v1"), true);
    const skills = await fetch(`${negotiated.base}/chats/chat-1/skills`, { headers });
    assert.equal(skills.status, 200);
    assert.deepEqual(await skills.json(), {
      skills: [
        {
          invocationId: `sk1_${"a".repeat(43)}`,
          name: "review-code",
          description: "Review changes.",
          source: "workspace",
          available: true,
        },
      ],
    });
    assert.equal(
      negotiated.calls.includes("skill-catalog:device-authorized-12345678:chat-1"),
      true,
    );
  } finally {
    negotiated.close();
  }

  const noSurface = await fixture({
    capabilities: ["server:read", "chat:read", "skills:invoke"],
    acceptsProgressCapabilities: true,
    skillsAvailable: false,
  });
  try {
    const server = await (await fetch(`${noSurface.base}/server`, { headers })).json();
    assert.equal(server.features.includes("chat-skills-v1"), false);
    const missing = await fetch(`${noSurface.base}/chats/chat-1/skills`, { headers });
    assert.equal(missing.status, 404);
  } finally {
    noSurface.close();
  }

  // A chat service always has the catalog method; without the catalog, the
  // invocation resolver and the device gate (`aiden serve`) skills are neither
  // advertised, offered, granted on upgrade nor listed.
  const unwired = await fixture({
    capabilities: ["server:read", "chat:read", "chat:write", "skills:invoke"],
    acceptsProgressCapabilities: true,
    skillsAvailable: "unwired",
  });
  try {
    const server = await (await fetch(`${unwired.base}/server`, { headers })).json();
    assert.equal(server.features.includes("chat-skills-v1"), false);
    assert.equal(server.serverCapabilities.includes("skills:invoke"), false);
    // A device that negotiated skills while the host still offered them reads
    // grants within serverCapabilities, which iOS and Android reject otherwise.
    assert.deepEqual(
      server.capabilities.filter(
        (capability: string) => !server.serverCapabilities.includes(capability),
      ),
      [],
    );
    const missing = await fetch(`${unwired.base}/chats/chat-1/skills`, { headers });
    assert.equal(missing.status, 404);
    assert.equal(
      unwired.calls.some((call) => call.startsWith("skill-catalog:")),
      false,
    );
    const upgrade = await fetch(`${unwired.base}/device/capabilities`, {
      method: "POST",
      headers: { ...headers, "content-type": "application/json" },
      body: JSON.stringify({ accepts: ["skills:invoke"] }),
    });
    assert.equal(upgrade.status, 404);
    assert.equal(
      unwired.calls.some((call) => call.startsWith("device-capabilities:")),
      false,
    );
  } finally {
    unwired.close();
  }
});

test("Read Aloud authenticates before parsing, checks Bot access and never exposes setup writes", async () => {
  let called = 0;
  const readAloud: NonNullable<
    import("./aiden-remote-router.js").AidenRemoteRouterDependencies["readAloud"]
  > = {
    status: async () => {
      called++;
      return { enabled: true, ready: true, settingsRevision: "revision", source: null, job: null };
    },
    start: async () => {
      called++;
      throw new Error("should not reach synthesis");
    },
    read: async () => {
      called++;
      throw new Error("should not read audio");
    },
    stop: () => {
      called++;
      return { ok: true };
    },
  };
  const app = await fixture({
    readAloud,
    capabilities: ["server:read", "chat:read", "chat:write"],
  });
  const headers = {
    authorization: `Bearer ${"a".repeat(43)}`,
    "aiden-protocol-version": "1",
    "content-type": "application/json",
  };
  try {
    const unauthenticated = await fetch(`${app.base}/chats/chat-1/read-aloud`, {
      method: "POST",
      body: "bad-json",
    });
    assert.equal(unauthenticated.status, 400); // Missing protocol header, before JSON parsing or adapter.
    assert.equal(called, 0);
    const status = await fetch(`${app.base}/read-aloud`, { headers });
    assert.equal(status.status, 200);
    const server = (await (await fetch(`${app.base}/server`, { headers })).json()) as {
      features: string[];
    };
    assert.ok(server.features.includes("tts-v1"));
    const before = called;
    const patch = await fetch(`${app.base}/read-aloud`, {
      method: "PATCH",
      headers,
      body: JSON.stringify({ enabled: true }),
    });
    assert.equal(patch.status, 404);
    const chatPatch = await fetch(`${app.base}/chats/chat-1/read-aloud`, {
      method: "PATCH",
      headers,
      body: JSON.stringify({ enabled: true }),
    });
    assert.equal(chatPatch.status, 404);
    assert.equal(called, before);
  } finally {
    await app.close();
  }
  const bot = await fixture({
    readAloud,
    botChat: true,
    capabilities: ["chat:read", "chat:write"],
  });
  try {
    const before = called;
    for (const path of ["/chats/chat-1/read-aloud", "/chats/chat-1/read-aloud/audio/job-1/0/0"]) {
      assert.equal((await fetch(`${bot.base}${path}`, { headers })).status, 404);
    }
    assert.equal(called, before);
  } finally {
    await bot.close();
  }
});

test("workspace file pages keep authentication and reject path-shaped or ambiguous queries", async () => {
  const app = await fixture({ capabilities: ["files:read"] });
  const headers = { authorization: `Bearer ${"a".repeat(43)}`, "aiden-protocol-version": "1" };
  try {
    assert.equal(
      (await fetch(`${app.base}/workspaces/workspace-1/files?tree=1`, { headers })).status,
      200,
    );
    for (const query of [
      "tree=2",
      "tree=1&tree=1",
      "tree=1&directory=../secret",
      "tree=1&cursor=bad",
      "tree=1&path=src",
      "directory=file_x",
    ]) {
      assert.equal(
        (await fetch(`${app.base}/workspaces/workspace-1/files?${query}`, { headers })).status,
        400,
        query,
      );
    }
    assert.equal(app.calls.filter((value) => value.startsWith("file-page:")).length, 1);
  } finally {
    await app.close();
  }
});

function simulatorHost(sharing = true): AidenRemoteSimulatorHost {
  return {
    sharing: () => sharing,
    list: async () => ({ sharing, status: "ready", devices: [] }),
    open: async () => {
      throw new Error("unused");
    },
    shutdown: async () => undefined,
    settings: async () => ({}),
    action: async () => ({}),
    hubOrigin: () => null,
    isKnownDevice: () => false,
    onSharingChanged: () => () => undefined,
  };
}

const SIMULATOR_HEADERS = {
  authorization: `Bearer ${"a".repeat(43)}`,
  "aiden-protocol-version": "1",
  "content-type": "application/json",
};

test("only paired desktops negotiate simulator control, and only where it exists", async () => {
  const relay = new AidenRemoteSimulatorRelay(() => simulatorHost());
  const accepts = JSON.stringify({ accepts: ["simulators:control"] });
  const phone = await fixture({ simulators: relay, deviceType: "iphone" });
  try {
    const response = await fetch(`${phone.base}/device/capabilities`, {
      method: "POST",
      headers: SIMULATOR_HEADERS,
      body: accepts,
    });
    assert.equal(response.status, 403);
    assert.equal((await response.json()).error.code, "capability_denied");
    assert.equal(
      phone.calls.some((call) => call.startsWith("device-capabilities:")),
      false,
    );
  } finally {
    await phone.close();
  }
  const mac = await fixture({ simulators: relay, deviceType: "mac" });
  try {
    const response = await fetch(`${mac.base}/device/capabilities`, {
      method: "POST",
      headers: SIMULATOR_HEADERS,
      body: accepts,
    });
    assert.equal(response.status, 200);
    assert.deepEqual(mac.calls, [
      "device-capabilities:device-authorized-12345678:simulators:control",
    ]);
  } finally {
    await mac.close();
  }
  for (const simulators of [undefined, new AidenRemoteSimulatorRelay(() => null)]) {
    const off = await fixture({ ...(simulators ? { simulators } : {}), deviceType: "mac" });
    try {
      const response = await fetch(`${off.base}/device/capabilities`, {
        method: "POST",
        headers: SIMULATOR_HEADERS,
        body: accepts,
      });
      assert.equal(response.status, 404);
    } finally {
      await off.close();
    }
    // A phone gets the same refusal whether or not this Mac has simulators.
    const phoneOff = await fixture({ ...(simulators ? { simulators } : {}), deviceType: "iphone" });
    try {
      const response = await fetch(`${phoneOff.base}/device/capabilities`, {
        method: "POST",
        headers: SIMULATOR_HEADERS,
        body: accepts,
      });
      assert.equal(response.status, 403);
      assert.equal((await response.json()).error.code, "capability_denied");
    } finally {
      await phoneOff.close();
    }
  }
});

test("simulator routes require a desktop holding simulator control", async () => {
  const relay = new AidenRemoteSimulatorRelay(() => simulatorHost(false));
  const granted = ["server:read", "simulators:control"] as AidenRemoteCapability[];
  const phone = await fixture({ simulators: relay, deviceType: "iphone", capabilities: granted });
  try {
    const response = await fetch(`${phone.base}/simulators`, { headers: SIMULATOR_HEADERS });
    assert.equal(response.status, 403);
    assert.equal((await response.json()).error.code, "capability_denied");
  } finally {
    await phone.close();
  }
  const untyped = await fixture({ simulators: relay, capabilities: granted });
  try {
    assert.equal(
      (await fetch(`${untyped.base}/simulators`, { headers: SIMULATOR_HEADERS })).status,
      403,
    );
  } finally {
    await untyped.close();
  }
  const ungranted = await fixture({ simulators: relay, deviceType: "mac" });
  try {
    assert.equal(
      (await fetch(`${ungranted.base}/simulators`, { headers: SIMULATOR_HEADERS })).status,
      403,
    );
  } finally {
    await ungranted.close();
  }
  const mac = await fixture({ simulators: relay, deviceType: "linux", capabilities: granted });
  try {
    const response = await fetch(`${mac.base}/simulators`, { headers: SIMULATOR_HEADERS });
    assert.equal(response.status, 200);
    assert.deepEqual(await response.json(), { sharing: false, status: "ready", devices: [] });
    const opened = await fetch(`${mac.base}/simulators/open`, {
      method: "POST",
      headers: SIMULATOR_HEADERS,
      body: JSON.stringify({ deviceId: "UDID-1" }),
    });
    assert.equal(opened.status, 404);
    assert.ok(mac.logs.some((entry) => (entry as { route?: string }).route === "simulators"));
  } finally {
    await mac.close();
  }
});

test("hub WebSocket upgrades authenticate before reaching the relay", async () => {
  const relay = new AidenRemoteSimulatorRelay(() => simulatorHost());
  const granted = ["server:read", "simulators:control"] as AidenRemoteCapability[];
  const statusLine = (base: string, path: string, headers: Record<string, string>) =>
    new Promise<string>((resolve) => {
      const url = new URL(`${base}${path}`);
      const socket = connect({ host: url.hostname, port: Number(url.port) });
      let text = "";
      socket.on("data", (chunk: Buffer) => (text += chunk.toString("utf8")));
      socket.on("close", () => resolve(text.split("\r\n")[0] ?? ""));
      socket.on("error", () => undefined);
      const extra = Object.entries(headers)
        .map(([name, value]) => `${name}: ${value}\r\n`)
        .join("");
      socket.write(
        `GET ${url.pathname}${url.search} HTTP/1.1\r\nHost: ${url.host}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n` +
          `Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n${extra}\r\n`,
      );
    });
  const auth = { authorization: `Bearer ${"a".repeat(43)}`, "aiden-protocol-version": "1" };
  const path = "/simulators/hub/vendor/serve-sim/helper/ws?device=UDID-1";

  const phone = await fixture({ simulators: relay, deviceType: "iphone", capabilities: granted });
  try {
    assert.equal(await statusLine(phone.base, path, auth), "HTTP/1.1 403 Refused");
  } finally {
    await phone.close();
  }
  const mac = await fixture({ simulators: relay, deviceType: "mac", capabilities: granted });
  try {
    assert.equal(await statusLine(mac.base, path, {}), "HTTP/1.1 400 Refused");
    assert.equal(
      await statusLine(mac.base, path, { ...auth, origin: "https://evil.example" }),
      "HTTP/1.1 403 Refused",
    );
    assert.equal(await statusLine(mac.base, "/chats", auth), "HTTP/1.1 404 Not Found");
    // Authenticated, but the device is not in this Mac's listing.
    assert.equal(await statusLine(mac.base, path, auth), "HTTP/1.1 404 Not Found");
    const logged = mac.logs.filter(
      (entry) => (entry as { route?: string }).route === "simulatorHub",
    );
    assert.equal(logged.length, 4);
    // A relay refusal is logged with its real status, never as a switch.
    assert.deepEqual(
      logged.map((entry) => (entry as { status?: number }).status),
      [400, 403, 404, 404],
    );
    assert.ok(logged.every((entry) => !("routePath" in (entry as object))));
  } finally {
    await mac.close();
  }
  const blocked = await fixture({
    simulators: relay,
    deviceType: "mac",
    capabilities: granted,
    authorizationBlocked: () => true,
  });
  try {
    assert.equal(await statusLine(blocked.base, path, auth), "HTTP/1.1 403 Refused");
  } finally {
    await blocked.close();
  }
});

test("the simulator vocabulary is advertised only to paired desktops", async () => {
  const relay = new AidenRemoteSimulatorRelay(() => simulatorHost());
  for (const [deviceType, simulators, expected] of [
    ["mac", relay, true],
    ["linux", relay, true],
    ["iphone", relay, false],
    ["mac", new AidenRemoteSimulatorRelay(() => null), false],
  ] as const) {
    const server = await fixture({ simulators, deviceType, acceptsProgressCapabilities: true });
    try {
      const response = await fetch(`${server.base}/server`, { headers: SIMULATOR_HEADERS });
      assert.equal(response.status, 200);
      const body = (await response.json()) as { serverCapabilities?: string[] };
      assert.equal(body.serverCapabilities?.includes("simulators:control"), expected, deviceType);
    } finally {
      await server.close();
    }
  }
});

test("chat controls require both scoped grants and advertise owner-enabled negotiation separately", async () => {
  let reads = 0,
    writes = 0;
  const appControls = {
    enabled: async () => false,
    get: async () => {
      reads++;
      return {
        version: 1 as const,
        title: "Memory",
        target: "Paired computer",
        policy: "safe" as const,
        rows: [],
      };
    },
    apply: async () => {
      writes++;
      throw new Error("unexpected write");
    },
  };
  const app = await fixture({
    appControls,
    capabilities: ["server:read", "chat:read", "app-controls:read"],
    acceptsProgressCapabilities: true,
  });
  const headers = { authorization: `Bearer ${"a".repeat(43)}`, "aiden-protocol-version": "1" };
  try {
    const server = await (await fetch(`${app.base}/server`, { headers })).json();
    // Retired in revision 50: no shipped client read it, and phones needed the slot for chat-triage-v1.
    assert.equal(server.features.includes("chat-ui-panels-v1"), false);
    assert.equal(server.features.includes("chat-ui-panels-enabled-v1"), false);
    const denied = await fetch(`${app.base}/chats/chat-1/controls/panel-1`, {
      method: "POST",
      headers: { ...headers, "content-type": "application/json" },
      body: JSON.stringify({
        control: "memory.enabled",
        value: false,
        expectedRevision: "rev",
        operationId: "op",
      }),
    });
    assert.equal(denied.status, 403);
    assert.equal(writes, 0);
    const upgrade = await fetch(`${app.base}/device/capabilities`, {
      method: "POST",
      headers: { ...headers, "content-type": "application/json" },
      body: JSON.stringify({ accepts: ["app-controls:respond"] }),
    });
    assert.equal(upgrade.status, 403);
    assert.equal(reads, 0);
  } finally {
    await app.close();
  }
});

test("foreground invalidation stream admits control readers without task or agent authority", async () => {
  let enabled = true;
  const appControls = {
    enabled: async () => enabled,
    get: async () => ({
      version: 1 as const,
      title: "Memory",
      target: "Paired computer",
      policy: "safe" as const,
      rows: [],
    }),
    apply: async () => {
      throw new Error("unexpected write");
    },
  };
  const app = await fixture({
    appControls,
    capabilities: ["server:read", "chat:read", "app-controls:read"],
    acceptsProgressCapabilities: true,
  });
  const headers = { authorization: `Bearer ${"a".repeat(43)}`, "aiden-protocol-version": "1" };
  try {
    const stream = await fetch(`${app.base}/chats/chat-1/progress/events?after=0`, { headers });
    assert.equal(stream.status, 200);
    await stream.text();
    assert.ok(app.calls.includes("progress-events:chat-1:0:app-controls:read"));
    const tasks = await fetch(`${app.base}/chats/chat-1/tasks`, { headers });
    assert.equal(tasks.status, 403);
    enabled = false;
    const denied = await fetch(`${app.base}/chats/chat-1/progress/events?after=0`, { headers });
    assert.equal(denied.status, 404);
  } finally {
    await app.close();
  }
});

const HOST_HEADERS = {
  authorization: `Bearer ${"a".repeat(43)}`,
  "aiden-protocol-version": "1",
};
const HOST_GRANTS = [
  "server:read",
  "chat:read",
  "chat:write",
  "host:events",
  "runs:observe",
  "runs:control",
] as AidenRemoteCapability[];

async function errorCode(response: Response): Promise<string> {
  return ((await response.json()) as { error: { code: string } }).error.code;
}

test("the opt-in health descriptor identifies the host; the default body is unchanged", async () => {
  const app = await fixture({ platform: "mac" });
  try {
    assert.deepEqual(await (await fetch(`${app.base}/health`)).json(), {
      ok: true,
      protocolVersion: 1,
    });
    const detail = await fetch(`${app.base}/health?detail=host`);
    assert.equal(detail.status, 200);
    assert.deepEqual(await detail.json(), {
      ok: true,
      protocolVersion: 1,
      instanceId: "instance-1",
      displayName: "Studio Mac",
      platform: "mac",
      contractRevision: AIDEN_REMOTE_CONTRACT_REVISION,
      // No request service is wired in this fixture, so requests are off.
      pairingRequests: false,
    });
    for (const query of ["detail=full", "detail=host&x=1", "verbose"]) {
      const invalid = await fetch(`${app.base}/health?${query}`);
      assert.equal(invalid.status, 400, query);
    }
  } finally {
    await app.close();
  }
});

test("lastEventLoopStall is omitted from default GET /health but exposed in GET /health?detail=host and POST /device/capabilities", async () => {
  const stall = {
    detectedAt: "2026-12-19T21:05:00.000Z",
    durationMs: 5_500,
    loadAverage: 9.4,
    cpuCount: 8,
  };
  let currentStall: typeof stall | undefined = stall;
  const app = await fixture({
    platform: "mac",
    hostFeed: true,
    hostRuns: true,
    deviceType: "mac",
    capabilities: ["server:read", "chat:read"],
    lastEventLoopStall: () => currentStall,
  });
  try {
    // Default GET /health stays strictly { ok, protocolVersion }.
    assert.deepEqual(await (await fetch(`${app.base}/health`)).json(), {
      ok: true,
      protocolVersion: 1,
    });

    // Opt-in GET /health?detail=host includes lastEventLoopStall when present.
    const detail = (await (await fetch(`${app.base}/health?detail=host`)).json()) as Record<
      string,
      unknown
    >;
    assert.deepEqual(detail.lastEventLoopStall, stall);

    // Authenticated POST /device/capabilities includes lastEventLoopStall when present.
    const capRes = await fetch(`${app.base}/device/capabilities`, {
      method: "POST",
      headers: { ...HOST_HEADERS, "content-type": "application/json" },
      body: JSON.stringify({ accepts: ["host:events"] }),
    });
    assert.equal(capRes.status, 200);
    const capBody = (await capRes.json()) as Record<string, unknown>;
    assert.deepEqual(capBody.lastEventLoopStall, stall);

    // When no stall is retained, both endpoints omit lastEventLoopStall.
    currentStall = undefined;
    const cleanDetail = (await (await fetch(`${app.base}/health?detail=host`)).json()) as Record<
      string,
      unknown
    >;
    assert.equal("lastEventLoopStall" in cleanDetail, false);
  } finally {
    await app.close();
  }
});

test("phones never see, negotiate or use the host feed, even holding the grant", async () => {
  const phone = await fixture({
    hostFeed: true,
    hostRuns: true,
    deviceType: "iphone",
    acceptsProgressCapabilities: true,
    capabilities: HOST_GRANTS,
  });
  try {
    const server = await (await fetch(`${phone.base}/server`, { headers: HOST_HEADERS })).json();
    assert.equal(server.capabilities.includes("host:events"), false);
    assert.equal(server.serverCapabilities.includes("host:events"), false);
    for (const feature of ["host-events-v1", "run-streams-v1", "run-control-v1"]) {
      assert.equal(server.features.includes(feature), false, feature);
    }
    // What a phone holds is always something the server says it offers.
    for (const capability of server.capabilities) {
      assert.equal(server.serverCapabilities.includes(capability), true, capability);
    }

    const feed = await fetch(`${phone.base}/host/events`, { headers: HOST_HEADERS });
    assert.equal(feed.status, 403);
    assert.equal(await errorCode(feed), "capability_denied");

    const negotiate = await fetch(`${phone.base}/device/capabilities`, {
      method: "POST",
      headers: { ...HOST_HEADERS, "content-type": "application/json" },
      body: JSON.stringify({ accepts: ["host:events"] }),
    });
    assert.equal(negotiate.status, 403);
    assert.equal(await errorCode(negotiate), "capability_denied");
    assert.equal(
      phone.calls.some((call) => /^(host-feed|device-capabilities)/u.test(call)),
      false,
    );
  } finally {
    await phone.close();
  }
});

test("a phone negotiates the phone run subset only where the host advertises phone-run-control-v1", async () => {
  const older = await fixture({ deviceType: "iphone", acceptsProgressCapabilities: true });
  try {
    const server = await (await fetch(`${older.base}/server`, { headers: HOST_HEADERS })).json();
    assert.equal(server.features.includes("phone-run-control-v1"), false);
    assert.equal(server.serverCapabilities.includes("runs:observe"), false);
    const refused = await fetch(`${older.base}/device/capabilities`, {
      method: "POST",
      headers: { ...HOST_HEADERS, "content-type": "application/json" },
      body: JSON.stringify({ accepts: ["runs:observe", "runs:control"] }),
    });
    assert.equal(refused.status, 404);
  } finally {
    await older.close();
  }

  const phone = await fixture({
    hostRuns: true,
    deviceType: "iphone",
    acceptsProgressCapabilities: true,
  });
  try {
    const server = await (await fetch(`${phone.base}/server`, { headers: HOST_HEADERS })).json();
    assert.equal(server.features.includes("phone-run-control-v1"), true);
    assert.equal(server.serverCapabilities.includes("runs:observe"), true);
    assert.equal(server.serverCapabilities.includes("runs:control"), true);
    const negotiated = await fetch(`${phone.base}/device/capabilities`, {
      method: "POST",
      headers: { ...HOST_HEADERS, "content-type": "application/json" },
      body: JSON.stringify({ accepts: ["runs:observe", "runs:control"] }),
    });
    assert.equal(negotiated.status, 200);
    assert.deepEqual(
      ((await negotiated.json()) as { capabilities: string[] }).capabilities.filter((c) =>
        c.startsWith("runs:"),
      ),
      ["runs:observe", "runs:control"],
    );
  } finally {
    await phone.close();
  }

  const mac = await fixture({
    hostRuns: true,
    deviceType: "mac",
    acceptsProgressCapabilities: true,
  });
  try {
    const server = await (await fetch(`${mac.base}/server`, { headers: HOST_HEADERS })).json();
    assert.equal(server.features.includes("phone-run-control-v1"), false);
  } finally {
    await mac.close();
  }
});

test("a phone's run grants reach a foreign run only through its own per-chat grants", async () => {
  const PHONE_RUN_GRANTS = [
    "server:read",
    "chat:read",
    "chat:write",
    "approval:respond",
    "runs:observe",
    "runs:control",
  ] as AidenRemoteCapability[];
  const controlHeaders = (key: string) => ({
    ...HOST_HEADERS,
    "content-type": "application/json",
    "idempotency-key": key,
  });
  const phone = await fixture({
    hostRuns: true,
    deviceType: "iphone",
    capabilities: PHONE_RUN_GRANTS,
  });
  try {
    const current = await fetch(`${phone.base}/chats/chat-1/runs/current/events`, {
      headers: { ...HOST_HEADERS, "aiden-run-checkpoint": "1" },
    });
    assert.equal(current.status, 200);
    await current.text();
    const resumed = await fetch(`${phone.base}/runs/run-1/events`, {
      headers: { ...HOST_HEADERS, "last-event-id": "4", "aiden-run-checkpoint": "1" },
    });
    assert.equal(resumed.status, 200);
    await resumed.text();
    const cancelled = await fetch(`${phone.base}/runs/run-1/cancel`, {
      method: "POST",
      headers: controlHeaders("key-phone-cancel-01"),
      body: "{}",
    });
    assert.equal(cancelled.status, 202);
    const answered = await fetch(`${phone.base}/runs/run-1/approvals/approval-1/respond`, {
      method: "POST",
      headers: controlHeaders("key-phone-approve-1"),
      body: JSON.stringify({ decision: "deny" }),
    });
    assert.equal(answered.status, 200);
    assert.deepEqual(
      phone.calls.filter((call) => call.startsWith("run-")),
      [
        "run-events:device-authorized-12345678:run-1:0:checkpoint",
        "run-events:device-authorized-12345678:run-1:4:checkpoint",
        "run-cancel:device-authorized-12345678:run-1:key-phone-cancel-01",
        "run-approval:device-authorized-12345678:run-1:approval-1:key-phone-approve-1",
      ],
    );
  } finally {
    await phone.close();
  }

  // The run grants alone do not open a chat the phone could not read or write.
  const runOnly = await fixture({
    hostRuns: true,
    deviceType: "iphone",
    capabilities: ["server:read", "runs:observe", "runs:control"] as AidenRemoteCapability[],
  });
  try {
    for (const path of ["/runs/run-1/events", "/chats/chat-1/runs/current/events"]) {
      const response = await fetch(`${runOnly.base}${path}`, { headers: HOST_HEADERS });
      assert.equal(response.status, 403, path);
      assert.equal(await errorCode(response), "capability_denied", path);
    }
    for (const [path, body] of [
      ["/runs/run-1/cancel", "{}"],
      ["/runs/run-1/approvals/approval-1/respond", JSON.stringify({ decision: "deny" })],
      ["/runs/run-1/questions/prompt-1/respond", JSON.stringify({ outcome: "dismissed" })],
    ] as const) {
      const response = await fetch(`${runOnly.base}${path}`, {
        method: "POST",
        headers: controlHeaders("key-phone-denied-1"),
        body,
      });
      assert.equal(response.status, 403, path);
      assert.equal(await errorCode(response), "capability_denied", path);
    }
    assert.equal(
      runOnly.calls.some((call) => call.startsWith("run-")),
      false,
    );
  } finally {
    await runOnly.close();
  }
});

test("a phone allowing an automation approval on a foreign run needs schedule:write, as on its own approvals", async () => {
  const controlHeaders = (key: string) => ({
    ...HOST_HEADERS,
    "content-type": "application/json",
    "idempotency-key": key,
  });
  const PHONE_RUN_GRANTS = [
    "server:read",
    "chat:read",
    "chat:write",
    "approval:respond",
    "runs:observe",
    "runs:control",
  ] as AidenRemoteCapability[];
  const scenario = async (capabilities: AidenRemoteCapability[]) => {
    const registry = new HostRunRegistry({ now: () => 1_000, epoch: "epoch-router" });
    const approvals: string[] = [];
    const service = new AidenRemoteHostRunService({
      registry,
      now: () => 1_000,
      controls: {
        cancel: () => false,
        approve: ({ approvalId, decision }) => {
          if (!registry.pendingPrompt(approvalId)) return false;
          approvals.push(`${approvalId}:${decision}`);
          registry.resolveAttention(approvalId, { kind: "approval", decision });
          return true;
        },
        answer: () => "rejected",
        admitInput: async () => ({ admitted: false, reason: "unavailable" }) as never,
      },
    });
    registry.begin({ runId: "run-1", chatId: "chat-1", origin: "renderer" });
    for (const [approvalId, toolName] of [
      ["approval-create", ASSISTANT_AUTOMATION_TOOL_NAME],
      ["approval-edit", ASSISTANT_AUTOMATION_EDIT_TOOL_NAME],
    ] as const) {
      registry.publish("run-1", "chat:approval", {
        approvalId,
        summary: "Create a nightly automation",
        toolCallId: `call-${approvalId}`,
        toolName,
        scopes: ["once"],
      });
    }
    const phone = await fixture({ hostRuns: service, deviceType: "iphone", capabilities });
    const respond = (approvalId: string, decision: "allow" | "deny", key: string) =>
      fetch(`${phone.base}/runs/run-1/approvals/${approvalId}/respond`, {
        method: "POST",
        headers: controlHeaders(key),
        body: JSON.stringify({ decision }),
      });
    return { phone, approvals, respond };
  };

  const without = await scenario(PHONE_RUN_GRANTS);
  try {
    for (const approvalId of ["approval-create", "approval-edit"]) {
      const refused = await without.respond(approvalId, "allow", `key-allow-${approvalId}`);
      assert.equal(refused.status, 403, approvalId);
      assert.equal(await errorCode(refused), "capability_denied", approvalId);
    }
    assert.deepEqual(without.approvals, []);
    // Deny stays available without the automation grant.
    const denied = await without.respond("approval-create", "deny", "key-deny-approval-create");
    assert.equal(denied.status, 200);
    assert.deepEqual(without.approvals, ["approval-create:deny"]);
  } finally {
    await without.phone.close();
  }

  const granted = await scenario([...PHONE_RUN_GRANTS, "schedule:write"]);
  try {
    const allowed = await granted.respond("approval-edit", "allow", "key-allow-approval-edit");
    assert.equal(allowed.status, 200);
    assert.deepEqual(granted.approvals, ["approval-edit:allow"]);
  } finally {
    await granted.phone.close();
  }
});

test("a desktop without the grants is refused on every host route", async () => {
  const mac = await fixture({
    hostFeed: true,
    hostRuns: true,
    deviceType: "mac",
    acceptsProgressCapabilities: true,
  });
  try {
    for (const path of ["/host/events", "/runs/run-1/events"]) {
      const response = await fetch(`${mac.base}${path}`, { headers: HOST_HEADERS });
      assert.equal(response.status, 403, path);
    }
    const cancel = await fetch(`${mac.base}/runs/run-1/cancel`, {
      method: "POST",
      headers: {
        ...HOST_HEADERS,
        "content-type": "application/json",
        "idempotency-key": "k".repeat(16),
      },
      body: "{}",
    });
    assert.equal(cancel.status, 403);
    assert.equal(await errorCode(cancel), "capability_denied");
    assert.equal(
      mac.calls.some((call) => /^(host-feed|run-)/u.test(call)),
      false,
    );
  } finally {
    await mac.close();
  }
});

test("a desktop controller is told about, negotiates and reaches the host routes", async () => {
  const mac = await fixture({
    hostFeed: true,
    hostRuns: true,
    messagesWindow: true,
    deviceType: "linux",
    acceptsProgressCapabilities: true,
    capabilities: HOST_GRANTS,
  });
  try {
    const server = await (await fetch(`${mac.base}/server`, { headers: HOST_HEADERS })).json();
    for (const capability of ["host:events", "runs:observe", "runs:control"]) {
      assert.equal(server.capabilities.includes(capability), true, capability);
      assert.equal(server.serverCapabilities.includes(capability), true, capability);
    }
    for (const feature of [
      "host-events-v1",
      "run-streams-v1",
      "run-control-v1",
      "chat-messages-window-v1",
    ]) {
      assert.equal(server.features.includes(feature), true, feature);
    }

    const feed = await fetch(`${mac.base}/host/events`, {
      headers: { ...HOST_HEADERS, "last-event-id": "epoch_a:12" },
    });
    assert.equal(feed.status, 200);
    await feed.text();
    const disagreeing = await fetch(`${mac.base}/host/events?after=epoch_a:11`, {
      headers: { ...HOST_HEADERS, "last-event-id": "epoch_a:12" },
    });
    assert.equal(disagreeing.status, 400);

    const run = await fetch(`${mac.base}/runs/run-1/events`, {
      headers: { ...HOST_HEADERS, "last-event-id": "7" },
    });
    assert.equal(run.status, 200);
    await run.text();
    const gone = await fetch(`${mac.base}/runs/run-old/events`, { headers: HOST_HEADERS });
    assert.equal(gone.status, 404);
    assert.equal(await errorCode(gone), "run_gone");
    const resumedCurrent = await fetch(`${mac.base}/chats/chat-1/runs/current/events`, {
      headers: { ...HOST_HEADERS, "last-event-id": "3" },
    });
    assert.equal(resumedCurrent.status, 400);

    const keyless = await fetch(`${mac.base}/runs/run-1/cancel`, {
      method: "POST",
      headers: { ...HOST_HEADERS, "content-type": "application/json" },
      body: "{}",
    });
    assert.equal(keyless.status, 400);
    const cancelled = await fetch(`${mac.base}/runs/run-1/cancel`, {
      method: "POST",
      headers: {
        ...HOST_HEADERS,
        "content-type": "application/json",
        "idempotency-key": "key-cancel-000001",
      },
      body: "{}",
    });
    assert.equal(cancelled.status, 202);
    assert.equal((await cancelled.json()).cancelRequested, true);

    assert.deepEqual(
      mac.calls.filter((call) => /^(host-feed|run-)/u.test(call)),
      [
        "host-feed:device-authorized-12345678:epoch_a:12",
        "run-events:device-authorized-12345678:run-1:7",
        "run-cancel:device-authorized-12345678:run-1:key-cancel-000001",
      ],
    );

    const negotiate = await fetch(`${mac.base}/device/capabilities`, {
      method: "POST",
      headers: { ...HOST_HEADERS, "content-type": "application/json" },
      body: JSON.stringify({ accepts: ["runs:observe"] }),
    });
    assert.equal(negotiate.status, 200);
  } finally {
    await mac.close();
  }
});

test("a host without the services offers no grant and answers not_found", async () => {
  const mac = await fixture({
    deviceType: "mac",
    acceptsProgressCapabilities: true,
    capabilities: HOST_GRANTS,
  });
  try {
    const server = await (await fetch(`${mac.base}/server`, { headers: HOST_HEADERS })).json();
    assert.equal(server.serverCapabilities.includes("host:events"), false);
    assert.equal(server.features.includes("host-events-v1"), false);
    assert.equal(server.features.includes("chat-messages-window-v1"), false);
    assert.equal(server.features.includes("chat-messages-window-metadata-v1"), false);
    const feed = await fetch(`${mac.base}/host/events`, { headers: HOST_HEADERS });
    assert.equal(feed.status, 404);
    const negotiate = await fetch(`${mac.base}/device/capabilities`, {
      method: "POST",
      headers: { ...HOST_HEADERS, "content-type": "application/json" },
      body: JSON.stringify({ accepts: ["host:events"] }),
    });
    assert.equal(negotiate.status, 404);
  } finally {
    await mac.close();
  }
});

test("the messages window is offered to every device and validates its query", async () => {
  const phone = await fixture({ messagesWindow: true, capabilities: ["server:read", "chat:read"] });
  try {
    const server = await (await fetch(`${phone.base}/server`, { headers: HOST_HEADERS })).json();
    assert.equal(server.features.includes("chat-messages-window-v1"), true);
    assert.equal(server.features.includes("chat-messages-window-metadata-v1"), true);
    // Every host that serves chats projects their inline visuals.
    assert.equal(server.features.includes("chat-visuals-v1"), true);

    const page = await fetch(`${phone.base}/chats/chat-1/messages?before=message-9&limit=20`, {
      headers: HOST_HEADERS,
    });
    assert.equal(page.status, 200);
    assert.deepEqual(await page.json(), {
      chatId: "chat-1",
      revision: `rev_${"c".repeat(43)}`,
      messages: [],
      hasOlder: false,
      workspaceId: "workspace-1",
      title: "Chat",
      providerId: "provider-1",
      modelId: "model-1",
      createdAt: new Date(1_000).toISOString(),
      updatedAt: new Date(2_000).toISOString(),
    });
    const defaults = await fetch(`${phone.base}/chats/chat-1/messages`, { headers: HOST_HEADERS });
    assert.equal(defaults.status, 200);
    assert.deepEqual(
      phone.calls.filter((call) => call.startsWith("messages-window:")),
      ["messages-window:chat-1:message-9:20", "messages-window:chat-1::50"],
    );

    for (const query of [
      "limit=201",
      "limit=0",
      "limit=abc",
      "before=",
      "before=a%20b",
      "cursor=1",
      "limit=5&limit=6",
    ]) {
      const invalid = await fetch(`${phone.base}/chats/chat-1/messages?${query}`, {
        headers: HOST_HEADERS,
      });
      assert.equal(invalid.status, 400, query);
    }
  } finally {
    await phone.close();
  }
});

test("a revocation that wins while the host feed is opening refuses the subscription", async () => {
  let blocked = false;
  let release: (() => void) | undefined;
  let readStarted: (() => void) | undefined;
  const started = new Promise<void>((resolve) => {
    readStarted = resolve;
  });
  const hostFeed = new AidenRemoteHostFeedService({
    source: {
      read: async () => {
        readStarted?.();
        await new Promise<void>((resolve) => {
          release = resolve;
        });
        return { summaries: [], botChatIds: new Set<string>(), workspaces: [], bots: [] };
      },
    },
    now: () => 1_000,
    epoch: "epoch_router",
  });
  const mac = await fixture({
    hostFeed,
    deviceType: "mac",
    acceptsProgressCapabilities: true,
    capabilities: HOST_GRANTS,
    authorizationBlocked: () => blocked,
  });
  try {
    const pending = fetch(`${mac.base}/host/events`, { headers: HOST_HEADERS });
    await started;
    // Revocation blocks the device and runs its subscription cleanup while the feed is still reading.
    blocked = true;
    hostFeed.revokeDevice("device-authorized-12345678");
    release?.();
    const response = await pending;
    assert.equal(response.status, 403);
    assert.equal(await errorCode(response), "credential_revoked");
  } finally {
    hostFeed.close();
    await mac.close();
  }
});

test("provider creation is feature-gated, authorized, foreground-only, and exposes only its receipt", async () => {
  const requests: unknown[] = [];
  const providers = {
    create: async (_device: string, _key: string, body: unknown, current?: () => boolean) => {
      assert.equal(current?.(), true);
      requests.push(body);
      return { id: "custom:remote-test", label: "Private", models: ["vision"] };
    },
  };
  const headers = {
    authorization: `Bearer ${"a".repeat(43)}`,
    "aiden-protocol-version": "1",
    "content-type": "application/json",
    "idempotency-key": "fixture-provider-creation",
  };
  const input = {
    label: "Private",
    baseUrl: "https://private.example.test/v1",
    kind: "openai",
    deployment: "hosted",
    needsKey: false,
    models: [{ id: "vision", vision: true, reasoning: false, toolCall: true }],
    confirmedForeground: true,
  };
  for (const [grants, expected] of [
    [[], 403],
    [["server:read"], 403],
    [["server:read", "workspace:manage"], 201],
  ] as const) {
    const app = await fixture({ providers, capabilities: [...grants] });
    try {
      const response = await fetch(`${app.base}/providers`, {
        method: "POST",
        headers,
        body: JSON.stringify(input),
      });
      assert.equal(response.status, expected);
      if (expected === 201) {
        assert.deepEqual(await response.json(), {
          id: "custom:remote-test",
          label: "Private",
          models: ["vision"],
        });
        const info = (await (await fetch(`${app.base}/server`, { headers })).json()) as {
          features: string[];
        };
        assert.ok(info.features.includes("providers-create-v1"));
      }
    } finally {
      await app.close();
    }
  }
  assert.equal(requests.length, 1);
  const legacy = await fixture({ capabilities: ["workspace:manage", "server:read"] });
  try {
    assert.equal(
      (
        await fetch(`${legacy.base}/providers`, {
          method: "POST",
          headers,
          body: JSON.stringify(input),
        })
      ).status,
      404,
    );
  } finally {
    await legacy.close();
  }
});

test("forking is advertised with the host wiring and needs a revision and an idempotency key", async () => {
  const headers = { ...HOST_HEADERS, "content-type": "application/json" };
  const forkBody = JSON.stringify({ messageId: "message-1", position: "after" });
  const fork = (base: string, extra: Record<string, string> = {}) =>
    fetch(`${base}/chats/chat-1/fork`, {
      method: "POST",
      headers: { ...headers, ...extra },
      body: forkBody,
    });
  const keyed = { "if-match": `rev_${"c".repeat(43)}`, "idempotency-key": "fork-key-000000000001" };

  const none = await fixture({ capabilities: ["server:read", "chat:read", "chat:write"] });
  try {
    const server = await (await fetch(`${none.base}/server`, { headers: HOST_HEADERS })).json();
    assert.equal(server.features.includes("chat-fork-v1"), false);
    assert.equal(server.features.includes("chat-fork-summary-v1"), false);
    assert.equal((await fork(none.base, keyed)).status, 404);
  } finally {
    await none.close();
  }

  const plain = await fixture({
    forks: "plain",
    capabilities: ["server:read", "chat:read", "chat:write"],
  });
  try {
    const server = await (await fetch(`${plain.base}/server`, { headers: HOST_HEADERS })).json();
    assert.equal(server.features.includes("chat-fork-v1"), true);
    assert.equal(server.features.includes("chat-fork-summary-v1"), false);
    for (const missing of [
      { "if-match": keyed["if-match"] },
      { "idempotency-key": keyed["idempotency-key"] },
    ] as Record<string, string>[]) {
      assert.equal((await fork(plain.base, missing)).status, 400);
    }
    const created = await fork(plain.base, keyed);
    assert.equal(created.status, 201);
    assert.equal((await created.json()).chat.id, "fork-1");
    assert.deepEqual(
      plain.calls.filter((call) => call.startsWith("chat-fork:")),
      [
        `chat-fork:device-authorized-12345678:chat-1:${keyed["if-match"]}:${keyed["idempotency-key"]}:${forkBody}`,
      ],
    );
    // Summary actions exist only where summaries do.
    const retry = await fetch(`${plain.base}/chats/chat-1/fork-summary/retry`, {
      method: "POST",
      headers,
    });
    assert.equal(retry.status, 404);
  } finally {
    await plain.close();
  }

  const readOnly = await fixture({ forks: "summary", capabilities: ["server:read", "chat:read"] });
  try {
    assert.equal((await fork(readOnly.base, keyed)).status, 403);
    assert.equal(
      readOnly.calls.some((call) => call.startsWith("chat-fork:")),
      false,
    );
  } finally {
    await readOnly.close();
  }

  const summary = await fixture({
    forks: "summary",
    capabilities: ["server:read", "chat:read", "chat:write"],
  });
  try {
    const server = await (await fetch(`${summary.base}/server`, { headers: HOST_HEADERS })).json();
    assert.equal(server.features.includes("chat-fork-summary-v1"), true);
    for (const action of ["retry", "skip", "cancel"]) {
      const response = await fetch(`${summary.base}/chats/chat-1/fork-summary/${action}`, {
        method: "POST",
        headers,
      });
      assert.equal(response.status, 200, action);
    }
    assert.deepEqual(
      await (
        await fetch(`${summary.base}/chats/chat-1/fork-summary/cancel`, { method: "POST", headers })
      ).json(),
      { cancelled: true },
    );
    assert.equal(
      (
        await fetch(`${summary.base}/chats/chat-1/fork-summary/restart`, {
          method: "POST",
          headers,
        })
      ).status,
      404,
    );
    assert.deepEqual(
      summary.calls.filter((call) => call.startsWith("fork-summary-")),
      [
        "fork-summary-retry:chat-1",
        "fork-summary-skip:chat-1",
        "fork-summary-cancel:chat-1",
        "fork-summary-cancel:chat-1",
      ],
    );
  } finally {
    await summary.close();
  }
});

test("route trust is disclosed only after desktop authentication", async () => {
  for (const deviceType of ["mac", "linux", "iphone", "android"] as const) {
    let reads = 0;
    const route = {
      endpoint: "https://peer.fixture.ts.net/api/aiden/v1",
      serverSpkiSha256: `sha256/${Buffer.alloc(32).toString("base64")}`,
    };
    const app = await fixture({
      deviceType,
      peerRoutes: async () => {
        reads++;
        return [route];
      },
    });
    try {
      const publicResponse = await fetch(`${app.base}/health?detail=host`);
      assert.equal("peerRoutes" in (await publicResponse.json()), false);
      assert.equal(reads, 0, "discovery cannot read route trust");
      const rejected = await fetch(`${app.base}/server`);
      assert.notEqual(rejected.status, 200);
      assert.equal(reads, 0, "unauthenticated requests cannot read route trust");
      const response = await fetch(`${app.base}/server`, {
        headers: { authorization: `Bearer ${"a".repeat(43)}`, "aiden-protocol-version": "1" },
      });
      const server = await response.json();
      if (deviceType === "mac" || deviceType === "linux") {
        assert.deepEqual(server.peerRoutes, [route]);
        assert.ok(server.features.includes("peer-routes-v1"));
        assert.equal(reads, 1);
      } else {
        assert.equal("peerRoutes" in server, false);
        assert.equal(server.features.includes("peer-routes-v1"), false);
        assert.equal(reads, 0, "phone requests cannot trigger route discovery");
      }
    } finally {
      await app.close();
    }
  }
});

/** A phone-audience host that records calls; paired Macs get a separate host that is not sharing. */
function phoneSimulatorRelay(phoneSharing = true) {
  const calls: unknown[] = [];
  const phones: AidenRemoteSimulatorHost = {
    ...simulatorHost(phoneSharing),
    list: async (options) => {
      calls.push(["list", options ?? null]);
      return {
        sharing: phoneSharing,
        status: "ready",
        devices: [
          {
            id: "UDID-1",
            name: "iPhone 17",
            platform: "ios",
            version: "iOS 27.0",
            booted: true,
            kind: "iphone",
          },
        ],
        ...(options?.chatId ? { chatDeviceIds: ["UDID-1"] } : {}),
      };
    },
    open: async (deviceId) => {
      calls.push(["open", deviceId]);
      return {
        id: deviceId,
        name: "iPhone 17",
        platform: "ios",
        version: "iOS 27.0",
        booted: true,
        kind: "iphone",
      };
    },
    shutdown: async (deviceId) => {
      calls.push(["shutdown", deviceId]);
    },
    settings: async (deviceId) => {
      calls.push(["settings", deviceId]);
      return {};
    },
    isKnownDevice: (deviceId) => phoneSharing && deviceId === "UDID-1",
  };
  const relay = new AidenRemoteSimulatorRelay((audience) =>
    audience === "mobile" ? phones : simulatorHost(false),
  );
  return { relay, calls };
}

test("a phone learns of and negotiates the simulator viewer only where this Mac has simulators", async () => {
  const { relay } = phoneSimulatorRelay();
  const accepts = JSON.stringify({ accepts: ["simulators:mobile"] });
  for (const deviceType of ["iphone", "ipad"] as const) {
    const phone = await fixture({
      simulators: relay,
      deviceType,
      acceptsProgressCapabilities: true,
    });
    try {
      const server = (await (
        await fetch(`${phone.base}/server`, { headers: SIMULATOR_HEADERS })
      ).json()) as {
        features: string[];
        serverCapabilities?: string[];
      };
      assert.equal(server.features.includes("mobile-simulators-v1"), true, deviceType);
      assert.equal(server.serverCapabilities?.includes("simulators:mobile"), true, deviceType);
      assert.equal(server.serverCapabilities?.includes("simulators:control"), false, deviceType);
      const response = await fetch(`${phone.base}/device/capabilities`, {
        method: "POST",
        headers: SIMULATOR_HEADERS,
        body: accepts,
      });
      assert.equal(response.status, 200);
      assert.deepEqual(phone.calls, [
        "device-capabilities:device-authorized-12345678:simulators:mobile",
      ]);
    } finally {
      await phone.close();
    }
  }
  // Desktops control simulators with simulators:control and are refused the phone grant.
  const mac = await fixture({
    simulators: relay,
    deviceType: "mac",
    acceptsProgressCapabilities: true,
  });
  try {
    const server = (await (
      await fetch(`${mac.base}/server`, { headers: SIMULATOR_HEADERS })
    ).json()) as {
      features: string[];
      serverCapabilities?: string[];
    };
    assert.equal(server.features.includes("mobile-simulators-v1"), false);
    assert.equal(server.serverCapabilities?.includes("simulators:mobile"), false);
    const response = await fetch(`${mac.base}/device/capabilities`, {
      method: "POST",
      headers: SIMULATOR_HEADERS,
      body: accepts,
    });
    assert.equal(response.status, 403);
    assert.equal((await response.json()).error.code, "capability_denied");
    assert.equal(
      mac.calls.some((call) => call.startsWith("device-capabilities:")),
      false,
    );
  } finally {
    await mac.close();
  }
  for (const simulators of [undefined, new AidenRemoteSimulatorRelay(() => null)]) {
    const phone = await fixture({ ...(simulators ? { simulators } : {}), deviceType: "iphone" });
    try {
      const server = (await (
        await fetch(`${phone.base}/server`, { headers: SIMULATOR_HEADERS })
      ).json()) as {
        features: string[];
      };
      assert.equal(server.features.includes("mobile-simulators-v1"), false);
      const response = await fetch(`${phone.base}/device/capabilities`, {
        method: "POST",
        headers: SIMULATOR_HEADERS,
        body: accepts,
      });
      assert.equal(response.status, 404);
    } finally {
      await phone.close();
    }
  }
});

test("a phone holding the viewer grant lists, opens and shuts down under its own consent, and nothing else", async () => {
  const { relay, calls } = phoneSimulatorRelay();
  const phone = await fixture({
    simulators: relay,
    deviceType: "iphone",
    capabilities: ["server:read", "chat:read", "simulators:mobile"],
  });
  try {
    // Paired Macs are not shared with here; the phone's own consent lets it in.
    const listed = await fetch(`${phone.base}/simulators`, { headers: SIMULATOR_HEADERS });
    assert.equal(listed.status, 200);
    assert.equal(((await listed.json()) as { sharing: boolean }).sharing, true);
    const chatScoped = await fetch(`${phone.base}/simulators?chatId=chat-1`, {
      headers: SIMULATOR_HEADERS,
    });
    assert.equal(chatScoped.status, 200);
    assert.deepEqual(((await chatScoped.json()) as { chatDeviceIds?: string[] }).chatDeviceIds, [
      "UDID-1",
    ]);
    assert.equal(phone.calls.includes("chat-classify:chat-1"), true);
    for (const query of [
      "chatId=",
      "chatId=chat-1&chatId=chat-2",
      "chat=chat-1",
      "chatId=..%2Fsecret",
    ]) {
      assert.equal(
        (await fetch(`${phone.base}/simulators?${query}`, { headers: SIMULATOR_HEADERS })).status,
        400,
        query,
      );
    }
    for (const route of ["open", "shutdown"]) {
      const response = await fetch(`${phone.base}/simulators/${route}`, {
        method: "POST",
        headers: SIMULATOR_HEADERS,
        body: JSON.stringify({ deviceId: "UDID-1" }),
      });
      assert.equal(response.status, 200, route);
    }
    for (const route of ["settings", "action"]) {
      const response = await fetch(`${phone.base}/simulators/${route}`, {
        method: "POST",
        headers: SIMULATOR_HEADERS,
        body: JSON.stringify({ deviceId: "UDID-1", type: "setAppearance", value: "dark" }),
      });
      assert.equal(response.status, 403, route);
      assert.equal((await response.json()).error.code, "capability_denied");
    }
    assert.deepEqual(calls, [
      ["list", null],
      ["list", { chatId: "chat-1" }],
      ["open", "UDID-1"],
      ["shutdown", "UDID-1"],
    ]);
  } finally {
    await phone.close();
  }

  // Reading a chat's simulators needs chat:read and a chat the phone can see.
  const noChatRead = await fixture({
    simulators: relay,
    deviceType: "iphone",
    capabilities: ["server:read", "simulators:mobile"],
  });
  try {
    assert.equal(
      (await fetch(`${noChatRead.base}/simulators?chatId=chat-1`, { headers: SIMULATOR_HEADERS }))
        .status,
      403,
    );
    assert.equal(
      (await fetch(`${noChatRead.base}/simulators`, { headers: SIMULATOR_HEADERS })).status,
      200,
    );
  } finally {
    await noChatRead.close();
  }
  const missingChat = await fixture({
    simulators: relay,
    deviceType: "iphone",
    capabilities: ["server:read", "chat:read", "simulators:mobile"],
    chatClassification: "missing",
  });
  try {
    assert.equal(
      (await fetch(`${missingChat.base}/simulators?chatId=chat-1`, { headers: SIMULATOR_HEADERS }))
        .status,
      404,
    );
  } finally {
    await missingChat.close();
  }
  const otherBot = await fixture({
    simulators: relay,
    deviceType: "iphone",
    capabilities: ["server:read", "chat:read", "simulators:mobile"],
    botChat: true,
  });
  try {
    // A Bot chat outside the phone's Bot audience is as invisible as on every other chat route.
    assert.equal(
      (await fetch(`${otherBot.base}/simulators?chatId=chat-1`, { headers: SIMULATOR_HEADERS }))
        .status,
      404,
    );
  } finally {
    await otherBot.close();
  }

  // The phone grant never reaches a desktop, and simulator control never reaches a phone.
  for (const [deviceType, capability] of [
    ["mac", "simulators:mobile"],
    ["iphone", "simulators:control"],
  ] as const) {
    const forged = await fixture({
      simulators: relay,
      deviceType,
      capabilities: ["server:read", capability],
    });
    try {
      const response = await fetch(`${forged.base}/simulators`, { headers: SIMULATOR_HEADERS });
      assert.equal(response.status, 403, `${deviceType} holding ${capability}`);
    } finally {
      await forged.close();
    }
  }
});

test("a phone's consent is its own: Share with Aiden On The Go off keeps phones out while Macs stay in", async () => {
  const { relay, calls } = phoneSimulatorRelay(false);
  const phone = await fixture({
    simulators: relay,
    deviceType: "iphone",
    capabilities: ["server:read", "simulators:mobile"],
  });
  try {
    const listed = await fetch(`${phone.base}/simulators`, { headers: SIMULATOR_HEADERS });
    assert.deepEqual(await listed.json(), { sharing: false, status: "ready", devices: [] });
    const opened = await fetch(`${phone.base}/simulators/open`, {
      method: "POST",
      headers: SIMULATOR_HEADERS,
      body: JSON.stringify({ deviceId: "UDID-1" }),
    });
    assert.equal(opened.status, 404);
    assert.deepEqual(calls, [["list", null]]);
  } finally {
    await phone.close();
  }
});

test("a phone's hub WebSocket upgrade authenticates with the viewer grant and keeps the phone scope", async () => {
  const { relay } = phoneSimulatorRelay();
  const statusLine = (base: string, path: string) =>
    new Promise<string>((resolve) => {
      const url = new URL(`${base}${path}`);
      const socket = connect({ host: url.hostname, port: Number(url.port) });
      let text = "";
      socket.on("data", (chunk: Buffer) => (text += chunk.toString("utf8")));
      socket.on("close", () => resolve(text.split("\r\n")[0] ?? ""));
      socket.on("error", () => undefined);
      socket.write(
        `GET ${url.pathname}${url.search} HTTP/1.1\r\nHost: ${url.host}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n` +
          `Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n` +
          `authorization: Bearer ${"a".repeat(43)}\r\naiden-protocol-version: 1\r\n\r\n`,
      );
    });
  const phone = await fixture({
    simulators: relay,
    deviceType: "iphone",
    capabilities: ["server:read", "simulators:mobile"],
  });
  try {
    // Authenticated and in scope: the relay answers with its own refusal because no hub is running.
    assert.equal(
      await statusLine(phone.base, "/simulators/hub/vendor/serve-sim/helper/ws?device=UDID-1"),
      "HTTP/1.1 404 Not Found",
    );
    // The device list socket is a desktop route.
    assert.equal(
      await statusLine(phone.base, "/simulators/hub/api/devices/ws"),
      "HTTP/1.1 403 Refused",
    );
  } finally {
    await phone.close();
  }
  const ungranted = await fixture({
    simulators: relay,
    deviceType: "iphone",
    capabilities: ["server:read"],
  });
  try {
    assert.equal(
      await statusLine(ungranted.base, "/simulators/hub/vendor/serve-sim/helper/ws?device=UDID-1"),
      "HTTP/1.1 403 Refused",
    );
  } finally {
    await ungranted.close();
  }
});

test("the Bot question answer route passes its waitId, request key and answer through", async () => {
  const seen: string[] = [];
  const session = {
    supportsRoutines: true,
    supportsPresets: true,
    supportsConnectionRequests: true,
    answerQuestion: async (
      deviceId: string,
      botId: string,
      waitId: string,
      key: string,
      input: unknown,
    ) => {
      seen.push(`answer:${deviceId.length > 0}:${botId}:${waitId}:${key}:${JSON.stringify(input)}`);
      return { waitId };
    },
  } as unknown as NonNullable<
    import("./aiden-remote-router.js").AidenRemoteRouterDependencies["botSessions"]
  >;
  const app = await fixture({
    capabilities: ["bot:read", "bot:write"],
    acceptsBotCapabilities: true,
    botSessions: session,
  });
  const headers = { authorization: `Bearer ${"a".repeat(43)}`, "aiden-protocol-version": "1" };
  const jsonHeaders = { ...headers, "content-type": "application/json" };
  const waitId = "5f0c1a2e-7b3d-4e9a-8c61-0d2e3f4a5b6c";
  const answer = {
    cancelled: false,
    answers: [{ questionIndex: 0, kind: "option", answer: "Blue" }],
  };
  try {
    const response = await fetch(`${app.base}/bots/bot-1/questions/${waitId}/answer`, {
      method: "POST",
      headers: { ...jsonHeaders, "idempotency-key": "answer-request-0001" },
      body: JSON.stringify(answer),
    });
    assert.equal(response.status, 200);
    assert.deepEqual(await response.json(), { waitId });
    assert.deepEqual(seen, [
      `answer:true:bot-1:${waitId}:answer-request-0001:${JSON.stringify(answer)}`,
    ]);

    // Without an Idempotency-Key the answer is refused before the session service runs.
    assert.equal(
      (
        await fetch(`${app.base}/bots/bot-1/questions/${waitId}/answer`, {
          method: "POST",
          headers: jsonHeaders,
          body: JSON.stringify(answer),
        })
      ).status,
      400,
    );
    assert.equal(seen.length, 1);
  } finally {
    await app.close();
  }
});

test("the approval route answers a durable Bot's approval by waitId, and only for a device that may use Bots", async () => {
  const waitId = "8d1e2f3a-4b5c-4d6e-9f70-a1b2c3d4e5f6";
  const seen: string[] = [];
  const session = {
    supportsRoutines: true,
    supportsPresets: true,
    supportsConnectionRequests: true,
    ownsApproval: (id: string) => id === waitId,
    respondApproval: async (
      deviceId: string,
      id: string,
      decision: string,
      key: string,
      scope?: string,
    ) => {
      seen.push(`approve:${deviceId.length > 0}:${id}:${decision}:${key}:${scope ?? "-"}`);
      return { approvalId: id, decision, resolvedAt: "2026-10-08T00:00:00.000Z" };
    },
  } as unknown as NonNullable<
    import("./aiden-remote-router.js").AidenRemoteRouterDependencies["botSessions"]
  >;
  const respond = (base: string, id: string, key: string) =>
    fetch(`${base}/approvals/${id}/respond`, {
      method: "POST",
      headers: {
        authorization: `Bearer ${"a".repeat(43)}`,
        "aiden-protocol-version": "1",
        "content-type": "application/json",
        "idempotency-key": key,
      },
      body: JSON.stringify({ decision: "allow" }),
    });

  const app = await fixture({
    capabilities: ["approval:respond", "bot:read", "bot:write"],
    acceptsBotCapabilities: true,
    botSessions: session,
  });
  try {
    const response = await respond(app.base, waitId, "approve-request-0001");
    assert.equal(response.status, 200);
    assert.deepEqual(await response.json(), {
      approvalId: waitId,
      decision: "allow",
      resolvedAt: "2026-10-08T00:00:00.000Z",
    });
    assert.deepEqual(seen, [`approve:true:${waitId}:allow:approve-request-0001:-`]);
    // Any other id is still a workspace chat approval, never a Bot's.
    await respond(app.base, "approval-other", "approve-request-0002");
    assert.equal(seen.length, 1);
  } finally {
    await app.close();
  }

  const noBots = await fixture({
    capabilities: ["approval:respond", "bot:read"],
    acceptsBotCapabilities: true,
    botSessions: session,
  });
  try {
    assert.equal((await respond(noBots.base, waitId, "approve-request-0003")).status, 403);
    assert.equal(seen.length, 1, "a device without Bot write access never reaches the Bot");
  } finally {
    await noBots.close();
  }
});

test("the Bot question answer route needs Bot write access", async () => {
  let reached = 0;
  const session = {
    supportsRoutines: true,
    supportsPresets: true,
    supportsConnectionRequests: true,
    answerQuestion: async () => {
      reached += 1;
      return { waitId: "x" };
    },
  } as unknown as NonNullable<
    import("./aiden-remote-router.js").AidenRemoteRouterDependencies["botSessions"]
  >;
  const app = await fixture({
    capabilities: ["bot:read"],
    acceptsBotCapabilities: true,
    botSessions: session,
  });
  try {
    const response = await fetch(
      `${app.base}/bots/bot-1/questions/5f0c1a2e-7b3d-4e9a-8c61-0d2e3f4a5b6c/answer`,
      {
        method: "POST",
        headers: {
          authorization: `Bearer ${"a".repeat(43)}`,
          "aiden-protocol-version": "1",
          "content-type": "application/json",
          "idempotency-key": "answer-request-0009",
        },
        body: JSON.stringify({ cancelled: true, answers: [] }),
      },
    );
    assert.equal(response.status, 403);
    assert.equal(reached, 0, "a read-only device never reaches the Bot");
  } finally {
    await app.close();
  }
});

function recordingActivitySessions(seen: string[], supportsActivity: boolean) {
  const base = recordingRevision27Sessions([], {
    memory: false,
    proactive: false,
  }) as unknown as Record<string, unknown>;
  return {
    ...base,
    supportsActivity,
    session: async (botId: string, options: { activity?: boolean } = {}) => {
      seen.push(`session:${options.activity === true ? "activity" : "plain"}`);
      return {
        botId,
        epoch: "epoch_1",
        seq: 0,
        state: "idle",
        interrupted: false,
        entries: [],
        hasOlder: false,
      };
    },
    openEvents: async (
      _deviceId: string,
      _botId: string,
      response: import("node:http").ServerResponse,
      admit: () => void,
      options: { activity?: boolean } = {},
    ) => {
      seen.push(`events:${options.activity === true ? "activity" : "plain"}`);
      admit();
      response.writeHead(204);
      response.end();
    },
  } as unknown as NonNullable<
    import("./aiden-remote-router.js").AidenRemoteRouterDependencies["botSessions"]
  >;
}

test("bot-activity-v1 and bot:activity are offered only while activity frames and chatActivity are both wired", async () => {
  const headers = { authorization: `Bearer ${"a".repeat(43)}`, "aiden-protocol-version": "1" };
  const negotiate = {
    method: "POST",
    headers: { ...headers, "content-type": "application/json" },
    body: JSON.stringify({ accepts: ["bot:activity"] }),
  };
  for (const [sessionsActivity, chatActivity, wired] of [
    [true, true, true],
    [true, false, false],
    [false, true, false],
  ] as const) {
    const app = await fixture({
      capabilities: ["server:read", "bot:read", "chat:read"],
      acceptsBotCapabilities: true,
      deviceType: "iphone",
      botSessions: recordingActivitySessions([], sessionsActivity),
      chatActivity,
    });
    try {
      const server = await (await fetch(`${app.base}/server`, { headers })).json();
      assert.equal(
        server.features.includes("bot-activity-v1"),
        wired,
        `${sessionsActivity}/${chatActivity}`,
      );
      assert.equal(server.serverCapabilities.includes("bot:activity"), wired);
      const response = await fetch(`${app.base}/device/capabilities`, negotiate);
      assert.equal(response.status, wired ? 200 : 404);
      if (!wired) {
        assert.equal(
          (await response.json()).error?.code,
          "not_found",
          "never the misleading credential_revoked",
        );
      }
    } finally {
      await app.close();
    }

    // A phone that already holds the grant (paired while this Mac was fully wired) is
    // served activity on its session and stream only while both halves are wired now.
    const seen: string[] = [];
    const holder = await fixture({
      capabilities: ["server:read", "bot:read", "chat:read", "bot:activity"],
      acceptsBotCapabilities: true,
      deviceType: "iphone",
      botSessions: recordingActivitySessions(seen, sessionsActivity),
      chatActivity,
    });
    try {
      assert.equal((await fetch(`${holder.base}/bots/bot-1/session`, { headers })).status, 200);
      assert.equal(
        (await fetch(`${holder.base}/bots/bot-1/session/events`, { headers })).status,
        204,
      );
      const served = wired ? "activity" : "plain";
      assert.deepEqual(
        seen,
        [`session:${served}`, `events:${served}`],
        `${sessionsActivity}/${chatActivity}`,
      );
    } finally {
      await holder.close();
    }
  }
});

test("bot-attachments-v1 is offered only while Bot uploads are wired, and its routes reach the Bot session", async () => {
  const headers = { authorization: `Bearer ${"a".repeat(43)}`, "aiden-protocol-version": "1" };
  const attachmentId = `att_${"A".repeat(43)}`;
  for (const wired of [true, false]) {
    const seen: string[] = [];
    const base = recordingActivitySessions([], false) as unknown as Record<string, unknown>;
    const sessions = {
      ...base,
      supportsAttachments: wired,
      uploadAttachment: async (_deviceId: string, botId: string, body: { name: string }) => {
        seen.push(`upload:${botId}:${body.name}`);
        return {
          id: attachmentId,
          name: body.name,
          mimeType: "text/plain",
          kind: "text",
          size: 2,
          expiresAt: "2026-10-16T09:10:00.000Z",
        };
      },
      removeAttachment: async (_deviceId: string, botId: string, id: string) => {
        seen.push(`remove:${botId}:${id === attachmentId}`);
      },
    } as unknown as NonNullable<
      import("./aiden-remote-router.js").AidenRemoteRouterDependencies["botSessions"]
    >;
    const app = await fixture({
      capabilities: ["server:read", "bot:read", "bot:write", "chat:read", "chat:write"],
      acceptsBotCapabilities: true,
      deviceType: "iphone",
      botSessions: sessions,
    });
    try {
      const server = await (await fetch(`${app.base}/server`, { headers })).json();
      assert.equal(server.features.includes("bot-attachments-v1"), wired);
      const upload = await fetch(`${app.base}/bots/bot-1/attachments`, {
        method: "POST",
        headers: { ...headers, "content-type": "application/json" },
        body: JSON.stringify({ name: "a.txt", mimeType: "text/plain", kind: "text", text: "hi" }),
      });
      assert.equal(upload.status, wired ? 201 : 404);
      if (wired) assert.equal((await upload.json()).id, attachmentId);
      const removed = await fetch(`${app.base}/bots/bot-1/attachments/${attachmentId}`, {
        method: "DELETE",
        headers,
      });
      assert.equal(removed.status, wired ? 204 : 404);
      assert.deepEqual(seen, wired ? ["upload:bot-1:a.txt", "remove:bot-1:true"] : []);
    } finally {
      await app.close();
    }
  }
});

test("attachments:raw is offered with uploads, and a holder uploads a picture as raw bytes to chats and Bots", async () => {
  const { AidenRemoteAttachmentStore } = await import("./aiden-remote-attachments.js");
  const headers = { authorization: `Bearer ${"a".repeat(43)}`, "aiden-protocol-version": "1" };
  // A real 1x1 PNG, so the store's own checks decide what is accepted.
  const png = Buffer.from(
    "89504e470d0a1a0a0000000d49484452000000010000000108060000001f15c4890000000d49444154789c63f8cfc0f01f000502020150a5f5730000000049454e44ae426082",
    "hex",
  );
  const store = new AidenRemoteAttachmentStore();
  const staged: Array<{ name: string; bytes: number }> = [];
  const sessions = {
    ...(recordingActivitySessions([], false) as unknown as Record<string, unknown>),
    supportsAttachments: true,
    uploadAttachment: async (deviceId: string, botId: string, body: unknown) => {
      const projection = store.upload(deviceId, `bot:${botId}`, body);
      staged.push({ name: projection.name, bytes: projection.size });
      return projection;
    },
    removeAttachment: async () => {},
  } as unknown as NonNullable<
    import("./aiden-remote-router.js").AidenRemoteRouterDependencies["botSessions"]
  >;
  const grants: AidenRemoteCapability[] = [
    "server:read",
    "bot:read",
    "bot:write",
    "chat:read",
    "chat:write",
  ];
  const raw = (base: string, route: string, body: Buffer, extra: Record<string, string> = {}) =>
    fetch(`${base}${route}`, {
      method: "POST",
      headers: {
        ...headers,
        "content-type": "image/png",
        "aiden-attachment-name": encodeURIComponent("Café photo.png"),
        ...extra,
      },
      body: new Uint8Array(body),
    });

  const before = await fixture({
    capabilities: grants,
    acceptsBotCapabilities: true,
    deviceType: "iphone",
    botSessions: sessions,
  });
  try {
    const server = await (await fetch(`${before.base}/server`, { headers })).json();
    assert.equal(server.serverCapabilities.includes("attachments:raw"), true);
    assert.equal(
      server.features.some((feature: string) => feature.includes("raw")),
      false,
      "no feature token is spent on it",
    );
    const refused = await raw(before.base, "/bots/bot-1/attachments", png);
    assert.equal(refused.status, 403, "raw bytes need the opt-in");
    // The refusal every client reads from the shared revision 50 fixture.
    const sharedFixture = JSON.parse(
      readFileSync(
        new URL("../../protocol/aiden-remote/v1/fixtures/contract.json", import.meta.url),
        "utf8",
      ),
    ) as {
      rawUploads: {
        withoutGrant: { error: { code: string; message: string; retryable: boolean } };
      };
    };
    const refusal = (await refused.json()) as {
      error: { code: string; message: string; retryable: boolean };
    };
    const expected = sharedFixture.rawUploads.withoutGrant.error;
    assert.deepEqual(
      {
        code: refusal.error.code,
        message: refusal.error.message,
        retryable: refusal.error.retryable,
      },
      { code: expected.code, message: expected.message, retryable: expected.retryable },
    );
    assert.equal((await raw(before.base, "/chats/chat-1/attachments", png)).status, 403);
    const negotiated = await fetch(`${before.base}/device/capabilities`, {
      method: "POST",
      headers: { ...headers, "content-type": "application/json" },
      body: JSON.stringify({ accepts: ["attachments:raw"] }),
    });
    assert.equal(negotiated.status, 200);
    assert.equal(
      before.calls.some((call) => call.startsWith("attachment-upload:")),
      false,
    );
    assert.deepEqual(staged, []);
  } finally {
    await before.close();
  }

  const holder = await fixture({
    capabilities: [...grants, "attachments:raw"],
    acceptsBotCapabilities: true,
    deviceType: "android",
    botSessions: sessions,
  });
  try {
    const accepted = await raw(holder.base, "/bots/bot-1/attachments", png);
    assert.equal(accepted.status, 201);
    const reference = await accepted.json();
    assert.equal(reference.name, "Café photo.png");
    assert.equal(reference.mimeType, "image/png");
    assert.equal(reference.kind, "image");
    assert.equal(reference.size, png.length, "the reference counts the picture's own bytes");
    assert.match(reference.id, /^att_[A-Za-z0-9_-]{43}$/u);

    assert.equal((await raw(holder.base, "/chats/chat-1/attachments", png)).status, 201);
    assert.equal(
      holder.calls.some((call) => call.startsWith("attachment-upload:")),
      true,
    );

    // The same store checks apply: bytes that are not the declared picture, no name, too large.
    const notPng = await raw(holder.base, "/bots/bot-1/attachments", Buffer.from("not a picture"));
    assert.equal(notPng.status, 400);
    const unnamed = await fetch(`${holder.base}/bots/bot-1/attachments`, {
      method: "POST",
      headers: { ...headers, "content-type": "image/png" },
      body: new Uint8Array(png),
    });
    assert.equal(unnamed.status, 400);
    const oversized = await raw(
      holder.base,
      "/bots/bot-1/attachments",
      Buffer.alloc(8 * 1024 * 1024 + 1),
    );
    assert.equal(oversized.status, 413);
    const otherType = await raw(holder.base, "/bots/bot-1/attachments", png, {
      "content-type": "image/gif",
    });
    assert.equal(otherType.status, 415, "anything else is still read as the JSON upload");
    assert.deepEqual(staged, [{ name: "Café photo.png", bytes: png.length }]);
  } finally {
    await holder.close();
  }
});

test("only a device holding bot:activity is served activity frames and a Bot's chatActivity", async () => {
  const headers = { authorization: `Bearer ${"a".repeat(43)}`, "aiden-protocol-version": "1" };
  const seen: string[] = [];
  const write = { ...headers, "content-type": "application/json", "if-match": "bot_revision_1" };
  // Every route that returns a Bot detail, keyed by name.
  const detailRoutes = (base: string): Array<[string, () => Promise<Response>]> => [
    ["get", () => fetch(`${base}/bots/bot-1`, { headers })],
    [
      "create",
      () =>
        fetch(`${base}/bots`, {
          method: "POST",
          headers: { ...write, "idempotency-key": "bot-create-key-0000001" },
          body: JSON.stringify({ name: "Planner", purpose: "", instructions: "Help me plan." }),
        }),
    ],
    [
      "patch",
      () =>
        fetch(`${base}/bots/bot-1`, {
          method: "PATCH",
          headers: write,
          body: JSON.stringify({ name: "Planner" }),
        }),
    ],
    [
      "avatar delete",
      () => fetch(`${base}/bots/bot-1/avatar`, { method: "DELETE", headers: write }),
    ],
  ];
  const shown: Record<string, string[]> = { plain: [], holder: [] };
  for (const [label, capabilities] of [
    ["plain", ["server:read", "bot:read", "bot:write", "chat:read"]],
    ["holder", ["server:read", "bot:read", "bot:write", "chat:read", "bot:activity"]],
  ] as Array<[string, AidenRemoteCapability[]]>) {
    const app = await fixture({
      capabilities,
      acceptsBotCapabilities: true,
      deviceType: "iphone",
      botSessions: recordingActivitySessions(seen, true),
      chatActivity: true,
    });
    try {
      await fetch(`${app.base}/bots/bot-1/session`, { headers });
      await fetch(`${app.base}/bots/bot-1/session/events`, { headers });
      for (const [route, call] of detailRoutes(app.base)) {
        const response = await call();
        assert.ok(
          response.status === 200 || response.status === 201,
          `${label} ${route}: ${response.status}`,
        );
        const detail = await response.json();
        shown[label]!.push(`${route}:${"chatActivity" in detail ? "activity" : "plain"}`);
      }
    } finally {
      await app.close();
    }
  }
  assert.deepEqual(seen, ["session:plain", "events:plain", "session:activity", "events:activity"]);
  assert.deepEqual(shown.plain, [
    "get:plain",
    "create:plain",
    "patch:plain",
    "avatar delete:plain",
  ]);
  assert.deepEqual(shown.holder, [
    "get:activity",
    "create:activity",
    "patch:activity",
    "avatar delete:activity",
  ]);
});

test("a bubble's submissionId reaches only a device holding bot:activity, on a fetch and on the stream's snapshot", async () => {
  const headers = { authorization: `Bearer ${"a".repeat(43)}`, "aiden-protocol-version": "1" };
  const placedMessage = {
    id: 1,
    kind: "pi.user",
    model: [
      {
        role: "user",
        content: [{ type: "text", text: "Plan dinners" }],
        timestamp: 1_700_000_000_000,
      },
    ],
  };
  const sessions = new AidenRemoteBotSessionService({
    bots: {
      supportsChatActivity: true,
      bot: async (botId) => ({
        id: botId,
        revision: "bot_revision_1",
        name: "Planner",
        instructions: "Plan.",
        avatar: { version: 1, shape: "orb", color: "sky" },
        createdAt: 1_000,
        updatedAt: 2_000,
      }),
      summaryOf: async () => {
        throw new Error("not used");
      },
      executeIdempotent: async (_scope, _input, action) => action(),
    },
    runtime: async () => ({
      send: async () => ({ submissionId: "17", deduped: false }),
      resume: async () => ({ kind: "running", submissionId: "17" }),
      dismiss: async () => ({ kind: "idle" }),
      stop: async () => ({ kind: "idle" }),
      pause: async () => ({ kind: "paused", since: 1, by: "phone" }),
      unpause: async () => ({ kind: "idle" }),
      state: async () => ({ kind: "running", submissionId: "17" }),
      conversation: async () =>
        ({
          watch: async () => ({
            value: { entries: [placedMessage], docs: {} },
            start() {},
            stop: async () => {},
            closed: new Promise<void>(() => {}),
          }),
          context: async () => ({ entries: [placedMessage] }),
        }) as never,
      quietInputs: async () => new Map(),
      placedSubmissions: async () => new Map([["1", "17"]]),
      withdraw: async () => "gone" as const,
    }),
    turnIntents: createBotTurnIntents(),
  });
  const seen: Record<string, Array<string | null>> = {};
  try {
    for (const [label, capabilities] of [
      ["plain", ["server:read", "bot:read", "chat:read"]],
      ["holder", ["server:read", "bot:read", "chat:read", "bot:activity"]],
    ] as Array<[string, AidenRemoteCapability[]]>) {
      const app = await fixture({
        capabilities,
        acceptsBotCapabilities: true,
        deviceType: "iphone",
        botSessions: sessions,
        chatActivity: true,
      });
      try {
        const fetched = await (await fetch(`${app.base}/bots/bot-1/session`, { headers })).json();
        const controller = new AbortController();
        const stream = await fetch(`${app.base}/bots/bot-1/session/events`, {
          headers,
          signal: controller.signal,
        });
        const reader = stream.body!.getReader();
        let text = "";
        while (!text.includes("\n\n"))
          text += new TextDecoder().decode((await reader.read()).value);
        controller.abort();
        const snapshot = JSON.parse(
          text
            .split("\n")
            .find((line) => line.startsWith("data: "))!
            .slice(6),
        );
        assert.equal(snapshot.type, "snapshot");
        seen[label] = [
          fetched.entries[0].submissionId ?? null,
          snapshot.payload.session.entries[0].submissionId ?? null,
        ];
        if (label === "plain")
          assert.equal(JSON.stringify([fetched, snapshot]).includes("submissionId"), false);
      } finally {
        await app.close();
      }
    }
  } finally {
    await sessions.close();
  }
  assert.deepEqual(seen, { plain: [null, null], holder: ["17", "17"] });
});

test("a send the paused Bot refused is not recorded: once resumed, the same key sends, and a real failure still replays", async () => {
  const headers = { authorization: `Bearer ${"a".repeat(43)}`, "aiden-protocol-version": "1" };
  const post = (key: string, body = "{}") => ({
    method: "POST",
    headers: { ...headers, "content-type": "application/json", "idempotency-key": key },
    body,
  });
  const planner = {
    id: "bot-1",
    revision: "bot_revision_1",
    name: "Planner",
    instructions: "Plan.",
    avatar: { version: 1 as const, shape: "orb" as const, color: "sky" as const },
    createdAt: 1_000,
    updatedAt: 2_000,
  };
  let persisted: { entries: unknown[] } | undefined;
  const bots = new AidenRemoteBotService({
    application: {
      get: async (botId: string) => (botId === "bot-1" ? planner : null),
      list: async () => [planner],
    } as never,
    chatStore: { get: async () => null },
    sessionStates: async () => new Map(),
    // The durable path: the ledger is written before and after every action.
    persistIdempotency: async (snapshot) => {
      persisted = snapshot as { entries: unknown[] };
    },
  });
  let modelBroken = true;
  let paused = true;
  const sent: string[] = [];
  let state: BotSessionState = { kind: "interrupted", submissionId: "16" };
  const sessions = new AidenRemoteBotSessionService({
    bots,
    runtime: async () => ({
      send: async (_botId, input) => {
        // The session's own refusals from state, before anything is written.
        if (modelBroken) throw new BotSessionError("model_error");
        if (paused) throw new BotSessionError("bot_paused");
        sent.push(input.requestId);
        if (input.text === "explode")
          throw new Error("The input was written, then the session failed.");
        state = { kind: "running", submissionId: "17" };
        return { submissionId: "17", deduped: false };
      },
      resume: async () => {
        paused = false;
        state = { kind: "running", submissionId: "16" };
        return state;
      },
      dismiss: async () => ({ kind: "idle" }),
      stop: async () => ({ kind: "idle" }),
      pause: async () => ({ kind: "paused", since: 1, by: "phone" }),
      unpause: async () => state,
      state: async () => state,
      conversation: async () => {
        throw new Error("not used");
      },
      quietInputs: async () => new Map(),
      placedSubmissions: async () => new Map(),
      withdraw: async () => "gone" as const,
    }),
  });
  const app = await fixture({
    capabilities: ["server:read", "bot:read", "bot:write", "chat:read", "chat:write"],
    acceptsBotCapabilities: true,
    botSessions: sessions,
  });
  try {
    const message = JSON.stringify({ text: "Plan dinners" });
    // A model that can't run right now is a refusal from state too, not a server failure.
    const unusable = await fetch(
      `${app.base}/bots/bot-1/messages`,
      post("message-key-000000001", message),
    );
    assert.equal(unusable.status, 409);
    assert.equal((await unusable.json()).error.code, "operation_stale");
    assert.deepEqual(
      persisted?.entries,
      [],
      "the model refusal left nothing in the durable ledger",
    );
    modelBroken = false;

    const refused = await fetch(
      `${app.base}/bots/bot-1/messages`,
      post("message-key-000000001", message),
    );
    assert.equal(refused.status, 409);
    assert.equal((await refused.json()).error.code, "operation_stale");
    assert.deepEqual(persisted?.entries, [], "the refusal left nothing in the durable ledger");

    assert.equal(
      (await fetch(`${app.base}/bots/bot-1/resume`, post("resume-key-0000000001"))).status,
      200,
    );
    const accepted = await fetch(
      `${app.base}/bots/bot-1/messages`,
      post("message-key-000000001", message),
    );
    assert.equal(accepted.status, 200);
    const receipt = await accepted.json();
    assert.equal(receipt.submissionId, "17");
    // Once it ran, the key is spent: a repeat replays the receipt without sending again.
    const replayed = await fetch(
      `${app.base}/bots/bot-1/messages`,
      post("message-key-000000001", message),
    );
    assert.deepEqual(await replayed.json(), receipt);
    assert.equal(sent.length, 1);

    // A failure after the session started work keeps its key: a retry replays it and never runs twice.
    const exploded = JSON.stringify({ text: "explode" });
    const failed = await fetch(
      `${app.base}/bots/bot-1/messages`,
      post("message-key-000000002", exploded),
    );
    assert.equal(failed.status, 500);
    const retried = await fetch(
      `${app.base}/bots/bot-1/messages`,
      post("message-key-000000002", exploded),
    );
    assert.equal(retried.status, 500);
    assert.equal((await retried.json()).error.code, "internal_error");
    assert.equal(sent.length, 2, "the failed send ran once");
    assert.equal(
      persisted?.entries.length,
      3,
      "resume, the sent message and the failed one are recorded",
    );
  } finally {
    await app.close();
    await sessions.close();
  }
});

// ---------------------------------------------------------------------------
// Contract revision 37: hand-offs and pause on phones (`bot:handoffs`)
// ---------------------------------------------------------------------------

/** A Bot session service that records which view each route asked for. */
function recordingHandoffSessions(seen: string[], supportsHandoffs: boolean) {
  const base = recordingActivitySessions([], false) as unknown as Record<string, unknown>;
  const state = { state: "idle" as const, interrupted: false };
  const view = (options?: { handoffs?: boolean }) =>
    options?.handoffs === true ? "handoffs" : "plain";
  return {
    ...base,
    supportsHandoffs,
    session: async (botId: string, options: { handoffs?: boolean } = {}) => {
      seen.push(`session:${view(options)}`);
      return {
        botId,
        epoch: "epoch_1",
        seq: 0,
        ...state,
        entries: [],
        hasOlder: false,
        question: null,
        approval: null,
      };
    },
    openEvents: async (
      _deviceId: string,
      _botId: string,
      response: import("node:http").ServerResponse,
      admit: () => void,
      options: { handoffs?: boolean } = {},
    ) => {
      seen.push(`events:${view(options)}`);
      admit();
      response.writeHead(204);
      response.end();
    },
    send: async (
      _d: string,
      _b: string,
      _k: string,
      _body: unknown,
      options?: { handoffs?: boolean },
    ) => {
      seen.push(`send:${view(options)}`);
      return { submissionId: "sub_1", deduped: false, ...state };
    },
    stop: async (
      _d: string,
      _b: string,
      _k: string,
      _body: unknown,
      options?: { handoffs?: boolean },
    ) => {
      seen.push(`stop:${view(options)}`);
      return state;
    },
    resume: async (
      _d: string,
      _b: string,
      _k: string,
      _body: unknown,
      options?: { handoffs?: boolean },
    ) => {
      seen.push(`resume:${view(options)}`);
      return state;
    },
    dismiss: async (
      _d: string,
      _b: string,
      _k: string,
      _body: unknown,
      options?: { handoffs?: boolean },
    ) => {
      seen.push(`dismiss:${view(options)}`);
      return state;
    },
    answerQuestion: async (
      _d: string,
      _b: string,
      waitId: string,
      _k: string,
      _body: unknown,
      options?: { handoffs?: boolean },
    ) => {
      seen.push(`question:${view(options)}`);
      return { waitId };
    },
    // A preset tap that converges on an existing Bot returns it as the host stores it: the holder view.
    createFromPreset: async () => ({
      created: false,
      bot: {
        id: "bot-1",
        name: "Planner",
        purpose: "Keeps projects moving",
        avatar: { semantic: { version: 1, shape: "orb", color: "sky" } },
        health: "ready",
        sessionState: "paused",
        paused: true,
        createdAt: new Date(1_000).toISOString(),
        updatedAt: new Date(2_000).toISOString(),
        revision: "bot_revision_1",
      },
    }),
    answerHandoff: async (
      _deviceId: string,
      botId: string,
      waitId: string,
      key: string,
      body: unknown,
    ) => {
      seen.push(`answer:${botId}:${waitId}:${key}:${JSON.stringify(body)}`);
      return { waitId };
    },
    openHandoffOnMac: async (
      _deviceId: string,
      botId: string,
      waitId: string,
      key: string,
      body: unknown,
    ) => {
      seen.push(`open:${botId}:${waitId}:${key}:${JSON.stringify(body)}`);
      return { waitId, opened: true };
    },
    pause: async (_deviceId: string, botId: string, key: string, body: unknown) => {
      seen.push(`pause:${botId}:${key}:${JSON.stringify(body)}`);
      return { state: "paused", interrupted: false };
    },
    unpause: async (_deviceId: string, botId: string, key: string) => {
      seen.push(`unpause:${botId}:${key}`);
      return { state: "idle", interrupted: false };
    },
  } as unknown as NonNullable<
    import("./aiden-remote-router.js").AidenRemoteRouterDependencies["botSessions"]
  >;
}

const HANDOFF_WAIT = "4f9c2d1e-7a3b-4c5d-9e8f-0a1b2c3d4e5f";

test("bot:handoffs and bot:handoff-notes are offered and negotiable only while the hand-off and pause routes are wired, with no new feature token", async () => {
  const headers = { authorization: `Bearer ${"a".repeat(43)}`, "aiden-protocol-version": "1" };
  const handoffCapabilities = ["bot:handoffs", "bot:handoff-notes"];
  const negotiate = {
    method: "POST",
    headers: { ...headers, "content-type": "application/json" },
    body: JSON.stringify({ accepts: handoffCapabilities }),
  };
  const features: Record<string, string[]> = {};
  for (const wired of [true, false]) {
    const app = await fixture({
      capabilities: ["server:read", "bot:read", "bot:write"],
      acceptsBotCapabilities: true,
      deviceType: "iphone",
      botSessions: recordingHandoffSessions([], wired),
    });
    try {
      const server = await (await fetch(`${app.base}/server`, { headers })).json();
      for (const capability of handoffCapabilities) {
        assert.equal(server.serverCapabilities.includes(capability), wired, capability);
        assert.equal(
          server.capabilities.includes(capability),
          false,
          `${capability} offered, not yet granted`,
        );
      }
      features[String(wired)] = server.features;
      const response = await fetch(`${app.base}/device/capabilities`, negotiate);
      assert.equal(response.status, wired ? 200 : 404);
      const body = await response.json();
      if (wired)
        for (const capability of handoffCapabilities)
          assert.ok(body.capabilities.includes(capability), capability);
      else assert.equal(body.error?.code, "not_found");
    } finally {
      await app.close();
    }
  }
  // The `/server` feature budget is full: the capability alone announces revision 37.
  assert.deepEqual(features.true, features.false);

  // A device that never accepted the Bot vocabulary is not told about it.
  const legacy = await fixture({
    capabilities: ["server:read", "bot:read"],
    deviceType: "iphone",
    botSessions: recordingHandoffSessions([], true),
  });
  try {
    const server = await (await fetch(`${legacy.base}/server`, { headers })).json();
    for (const capability of handoffCapabilities)
      assert.equal((server.serverCapabilities ?? []).includes(capability), false, capability);
  } finally {
    await legacy.close();
  }
});

test("schedule:cards is offered and negotiable while approvals are wired, and the card never decides whether a phone may allow", async () => {
  const headers = { authorization: `Bearer ${"a".repeat(43)}`, "aiden-protocol-version": "1" };
  const negotiate = {
    method: "POST",
    headers: { ...headers, "content-type": "application/json" },
    body: JSON.stringify({ accepts: ["schedule:cards"] }),
  };
  for (const wired of [true, false]) {
    const app = await fixture({
      capabilities: ["server:read", "chat:read", "schedule:read"],
      acceptsProgressCapabilities: true,
      deviceType: "iphone",
      ...(wired ? {} : { streamsAvailable: false }),
    });
    try {
      const server = await (await fetch(`${app.base}/server`, { headers })).json();
      assert.equal(server.serverCapabilities.includes("schedule:cards"), wired);
      assert.equal(
        server.capabilities.includes("schedule:cards"),
        false,
        "offered, not yet granted",
      );
      const response = await fetch(`${app.base}/device/capabilities`, negotiate);
      assert.equal(response.status, wired ? 200 : 404);
      const body = await response.json();
      if (wired) assert.ok(body.capabilities.includes("schedule:cards"));
      else assert.equal(body.error?.code, "not_found");
    } finally {
      await app.close();
    }
  }

  // The card goes only to a device that asked for it and may read schedules.
  const approvalFor = async (
    capabilities: AidenRemoteCapability[],
    extra: Parameters<typeof fixture>[0] = {},
  ) => {
    const app = await fixture({ capabilities, approvalCanAllow: true, ...extra });
    try {
      const response = await fetch(`${app.base}/streams/stream-1/approval`, { headers });
      assert.equal(response.status, 200);
      return (await response.json()).approval;
    } finally {
      await app.close();
    }
  };
  const plain = await approvalFor(["chat:read", "approval:respond", "schedule:read"]);
  assert.equal(plain.schedule, undefined);
  assert.equal(
    (await approvalFor(["chat:read", "approval:respond", "schedule:cards"])).schedule,
    undefined,
    "a card needs schedule:read too",
  );
  const carded = await approvalFor([
    "chat:read",
    "approval:respond",
    "schedule:read",
    "schedule:cards",
  ]);
  const { schedule, ...rest } = carded;
  assert.deepEqual(schedule, SCHEDULE_CARD);
  assert.deepEqual(rest, plain, "the card is the only difference");
  assert.equal(carded.canAllow, true);
  assert.equal(carded.details, undefined);

  // A missing schedule-write grant still blocks Allow, with the card shown.
  const blocked = await approvalFor(
    ["chat:read", "approval:respond", "schedule:read", "schedule:cards"],
    { approvalRequiredCapability: "schedule:write" },
  );
  assert.deepEqual(blocked.schedule, SCHEDULE_CARD);
  assert.equal(blocked.canAllow, false);
});

test("the hand-off and pause routes need bot:write and bot:handoffs, an Idempotency-Key, and a wired host", async () => {
  const headers = { authorization: `Bearer ${"a".repeat(43)}`, "aiden-protocol-version": "1" };
  const call = (
    base: string,
    path: string,
    method: string,
    key: string | undefined,
    body?: unknown,
  ) =>
    fetch(`${base}${path}`, {
      method,
      headers: {
        ...headers,
        ...(body === undefined ? {} : { "content-type": "application/json" }),
        ...(key ? { "idempotency-key": key } : {}),
      },
      ...(body === undefined ? {} : { body: JSON.stringify(body) }),
    });
  const routes: Array<[path: string, method: string, body: unknown]> = [
    [
      `/bots/bot-1/handoffs/${HANDOFF_WAIT}/answer`,
      "POST",
      { outcome: "done", note: "Entered it." },
    ],
    [`/bots/bot-1/handoffs/${HANDOFF_WAIT}/open-on-mac`, "POST", {}],
    ["/bots/bot-1/pause", "POST", {}],
    ["/bots/bot-1/pause", "DELETE", undefined],
  ];

  const seen: string[] = [];
  const holder = await fixture({
    capabilities: ["server:read", "bot:read", "bot:write", "bot:handoffs"],
    acceptsBotCapabilities: true,
    deviceType: "iphone",
    botSessions: recordingHandoffSessions(seen, true),
  });
  try {
    const answered = await call(
      holder.base,
      `/bots/bot-1/handoffs/${HANDOFF_WAIT}/answer`,
      "POST",
      "handoff-request-0001",
      { outcome: "done", note: "Entered it." },
    );
    assert.equal(answered.status, 200);
    assert.deepEqual(await answered.json(), { waitId: HANDOFF_WAIT });
    const opened = await call(
      holder.base,
      `/bots/bot-1/handoffs/${HANDOFF_WAIT}/open-on-mac`,
      "POST",
      "open-request-000001",
      {},
    );
    assert.deepEqual(await opened.json(), { waitId: HANDOFF_WAIT, opened: true });
    const paused = await call(holder.base, "/bots/bot-1/pause", "POST", "pause-request-000001", {});
    assert.deepEqual(await paused.json(), { state: "paused", interrupted: false });
    const unpaused = await call(holder.base, "/bots/bot-1/pause", "DELETE", "unpause-request-0001");
    assert.deepEqual(await unpaused.json(), { state: "idle", interrupted: false });
    assert.deepEqual(seen, [
      `answer:bot-1:${HANDOFF_WAIT}:handoff-request-0001:{"outcome":"done","note":"Entered it."}`,
      `open:bot-1:${HANDOFF_WAIT}:open-request-000001:{}`,
      "pause:bot-1:pause-request-000001:{}",
      "unpause:bot-1:unpause-request-0001",
    ]);

    // Refused before the session service runs: no key, a query, a malformed wait id.
    for (const [path, method, body] of routes) {
      assert.equal(
        (await call(holder.base, path, method, undefined, body)).status,
        400,
        `${method} ${path} without a key`,
      );
      assert.equal(
        (await call(holder.base, `${path}?x=1`, method, "query-request-00001", body)).status,
        400,
        `${method} ${path}?x=1`,
      );
    }
    assert.equal(
      (
        await call(
          holder.base,
          "/bots/bot-1/handoffs/not_a_wait!/answer",
          "POST",
          "handoff-request-0002",
          { outcome: "done" },
        )
      ).status,
      404,
    );
    assert.equal(seen.length, 4);
  } finally {
    await holder.close();
  }

  for (const [label, capabilities, wired, status] of [
    ["without bot:handoffs", ["server:read", "bot:read", "bot:write"], true, 403],
    ["without bot:write", ["server:read", "bot:read", "bot:handoffs"], true, 403],
    ["on an unwired host", ["server:read", "bot:read", "bot:write", "bot:handoffs"], false, 404],
  ] as Array<[string, AidenRemoteCapability[], boolean, number]>) {
    const refusedSeen: string[] = [];
    const app = await fixture({
      capabilities,
      acceptsBotCapabilities: true,
      deviceType: "iphone",
      botSessions: recordingHandoffSessions(refusedSeen, wired),
    });
    try {
      for (const [path, method, body] of routes) {
        const response = await call(app.base, path, method, "refused-request-0001", body);
        assert.equal(response.status, status, `${label}: ${method} ${path}`);
        assert.equal(
          (await response.json()).error.code,
          status === 403 ? "capability_denied" : "not_found",
        );
      }
      assert.deepEqual(refusedSeen, [], label);
    } finally {
      await app.close();
    }
  }
});

test("a paused Bot reads paused only to a device holding bot:handoffs, on every route that returns a Bot and on its session", async () => {
  const headers = { authorization: `Bearer ${"a".repeat(43)}`, "aiden-protocol-version": "1" };
  const write = { ...headers, "content-type": "application/json", "if-match": "bot_revision_1" };
  const bots = (
    base: string,
  ): Array<
    [string, () => Promise<Response>, (body: Record<string, unknown>) => Record<string, unknown>]
  > => [
    [
      "list",
      () => fetch(`${base}/bots`, { headers }),
      (body) => (body.bots as Array<Record<string, unknown>>)[0]!,
    ],
    ["get", () => fetch(`${base}/bots/bot-1`, { headers }), (body) => body],
    [
      "create",
      () =>
        fetch(`${base}/bots`, {
          method: "POST",
          headers: { ...write, "idempotency-key": "bot-create-key-0000036" },
          body: JSON.stringify({ name: "Planner", purpose: "", instructions: "Help me plan." }),
        }),
      (body) => body,
    ],
    [
      "patch",
      () =>
        fetch(`${base}/bots/bot-1`, {
          method: "PATCH",
          headers: write,
          body: JSON.stringify({ name: "Planner" }),
        }),
      (body) => body,
    ],
    [
      "avatar delete",
      () => fetch(`${base}/bots/bot-1/avatar`, { method: "DELETE", headers: write }),
      (body) => body,
    ],
    // A preset tap that lands on the existing (paused) Bot.
    [
      "from preset",
      () =>
        fetch(`${base}/bots/from-preset`, {
          method: "POST",
          headers: {
            ...headers,
            "content-type": "application/json",
            "idempotency-key": "preset-create-key-00036",
          },
          body: JSON.stringify({ presetId: "planner" }),
        }),
      (body) => body.bot as Record<string, unknown>,
    ],
  ];
  const routes = ["list", "get", "create", "patch", "avatar delete", "from preset"];
  const views: Record<string, string[]> = {};
  const seen: Record<string, string[]> = {};
  for (const [label, capabilities, wired] of [
    ["plain", ["server:read", "bot:read", "bot:write", "chat:read", "chat:write"], true],
    [
      "holder",
      ["server:read", "bot:read", "bot:write", "chat:read", "chat:write", "bot:handoffs"],
      true,
    ],
    [
      "holder on an unwired host",
      ["server:read", "bot:read", "bot:write", "chat:read", "chat:write", "bot:handoffs"],
      false,
    ],
  ] as Array<[string, AidenRemoteCapability[], boolean]>) {
    seen[label] = [];
    const app = await fixture({
      capabilities,
      acceptsBotCapabilities: true,
      deviceType: "iphone",
      pausedBot: true,
      botSessions: recordingHandoffSessions(seen[label]!, wired),
    });
    try {
      views[label] = [];
      for (const [route, request, pick] of bots(app.base)) {
        const response = await request();
        assert.ok(
          response.status === 200 || response.status === 201,
          `${label} ${route}: ${response.status}`,
        );
        const bot = pick(await response.json());
        views[label]!.push(`${route}:${bot.sessionState}:${"paused" in bot ? bot.paused : "-"}`);
      }
      await fetch(`${app.base}/bots/bot-1/session`, { headers });
      await fetch(`${app.base}/bots/bot-1/session/events`, { headers });
      await fetch(`${app.base}/bots/bot-1/messages`, {
        method: "POST",
        headers: {
          ...headers,
          "content-type": "application/json",
          "idempotency-key": "message-key-000000036",
        },
        body: JSON.stringify({ text: "hi" }),
      });
      // Every other write that can meet a paused Bot names the pause in the device's own words.
      for (const [path, key, body] of [
        ["/bots/bot-1/stop", "stop-key-00000000036", {}],
        ["/bots/bot-1/resume", "resume-key-000000036", {}],
        ["/bots/bot-1/dismiss", "dismiss-key-00000036", {}],
        [`/bots/bot-1/questions/${HANDOFF_WAIT}/answer`, "question-key-0000036", { answers: [] }],
      ] as const) {
        const response = await fetch(`${app.base}${path}`, {
          method: "POST",
          headers: { ...headers, "content-type": "application/json", "idempotency-key": key },
          body: JSON.stringify(body),
        });
        assert.equal(response.status, 200, `${label} ${path}`);
      }
    } finally {
      await app.close();
    }
  }
  const plain = routes.map((route) => `${route}:unavailable:-`);
  assert.deepEqual(views.plain, plain);
  assert.deepEqual(
    views.holder,
    routes.map((route) => `${route}:paused:true`),
  );
  assert.deepEqual(
    views["holder on an unwired host"],
    plain,
    "a grant the host can't serve changes nothing",
  );
  const calls = ["session", "events", "send", "stop", "resume", "dismiss", "question"];
  assert.deepEqual(
    seen.plain,
    calls.map((call) => `${call}:plain`),
  );
  assert.deepEqual(
    seen.holder,
    calls.map((call) => `${call}:handoffs`),
  );
  assert.deepEqual(seen["holder on an unwired host"], seen.plain);
});

test("a phone answers a real hand-off and pauses its Bot over HTTP, while a legacy phone keeps the codes it knows", async () => {
  const headers = { authorization: `Bearer ${"a".repeat(43)}`, "aiden-protocol-version": "1" };
  const post = (key: string, body: unknown = {}) => ({
    method: "POST",
    headers: { ...headers, "content-type": "application/json", "idempotency-key": key },
    body: JSON.stringify(body),
  });
  const planner = {
    id: "bot-1",
    revision: "bot_revision_1",
    name: "Planner",
    instructions: "Plan.",
    avatar: { version: 1 as const, shape: "orb" as const, color: "sky" as const },
    createdAt: 1_000,
    updatedAt: 2_000,
  };
  let state: BotSessionState = { kind: "running", submissionId: "16" };
  const bots = new AidenRemoteBotService({
    application: {
      get: async (botId: string) => (botId === "bot-1" ? planner : null),
      list: async () => [planner],
    } as never,
    chatStore: { get: async () => null },
  });
  const handoffs = createBotHandoffs();
  const opened: string[] = [];
  const sessions = new AidenRemoteBotSessionService({
    bots,
    handoffs,
    openHandoffOnMac: async (botId, waitId) => {
      opened.push(`${botId}:${waitId}`);
      return "focused";
    },
    runtime: async () => ({
      send: async () => {
        if (state.kind === "paused") throw new BotSessionError("paused_by_person");
        return { submissionId: "17", deduped: false };
      },
      resume: async () => state,
      dismiss: async () => state,
      stop: async () => state,
      pause: async (_botId, by) => {
        if (state.kind !== "paused") state = { kind: "paused", since: 1, by };
        return state;
      },
      unpause: async () => {
        state = { kind: "idle" };
        return state;
      },
      state: async () => state,
      conversation: async () =>
        ({
          watch: async () => ({
            value: { entries: [], docs: {} },
            start() {},
            stop: async () => {},
            closed: new Promise(() => {}),
          }),
        }) as never,
      quietInputs: async () => new Map(),
      placedSubmissions: async () => new Map(),
      withdraw: async () => "gone" as const,
    }),
  });
  const holder = await fixture({
    capabilities: [
      "server:read",
      "bot:read",
      "bot:write",
      "chat:read",
      "chat:write",
      "bot:handoffs",
    ],
    acceptsBotCapabilities: true,
    deviceType: "iphone",
    botSessions: sessions,
  });
  const legacy = await fixture({
    capabilities: ["server:read", "bot:read", "bot:write", "chat:read", "chat:write"],
    acceptsBotCapabilities: true,
    deviceType: "android",
    botSessions: sessions,
  });
  try {
    const asked = handoffs.request({
      botId: "bot-1",
      waitId: HANDOFF_WAIT,
      toolCallId: "call_1",
      kind: "action",
      action: "Enter the 2FA code",
      source: "tool",
      signal: undefined,
    });
    const session = await (await fetch(`${holder.base}/bots/bot-1/session`, { headers })).json();
    assert.deepEqual(session.handoff, {
      waitId: HANDOFF_WAIT,
      kind: "action",
      action: "Enter the 2FA code",
    });
    const legacySession = await (
      await fetch(`${legacy.base}/bots/bot-1/session`, { headers })
    ).json();
    assert.equal("handoff" in legacySession, false);
    assert.equal(
      legacySession.entries[legacySession.entries.length - 1].text,
      "Planner needs you on your computer: Enter the 2FA code",
    );

    const shown = await fetch(
      `${holder.base}/bots/bot-1/handoffs/${HANDOFF_WAIT}/open-on-mac`,
      post("open-request-000036"),
    );
    assert.deepEqual(await shown.json(), { waitId: HANDOFF_WAIT, opened: true });
    assert.deepEqual(opened, [`bot-1:${HANDOFF_WAIT}`]);
    const answered = await fetch(
      `${holder.base}/bots/bot-1/handoffs/${HANDOFF_WAIT}/answer`,
      post("handoff-request-0036", { outcome: "done" }),
    );
    assert.equal(answered.status, 200);
    assert.deepEqual(await asked, { outcome: "done" });
    const late = await fetch(
      `${holder.base}/bots/bot-1/handoffs/${HANDOFF_WAIT}/answer`,
      post("handoff-request-0037", { outcome: "skipped" }),
    );
    assert.equal(late.status, 409);
    assert.equal((await late.json()).error.code, "handoff_expired");

    const paused = await fetch(`${holder.base}/bots/bot-1/pause`, post("pause-request-000036"));
    assert.deepEqual(await paused.json(), { state: "paused", interrupted: false });
    const now = state as BotSessionState; // assigned inside the runtime's closures
    assert.equal(now.kind === "paused" && now.by, "phone");
    for (const [app, code] of [
      [holder, "bot_paused"],
      [legacy, "operation_stale"],
    ] as const) {
      const refused = await fetch(
        `${app.base}/bots/bot-1/messages`,
        post(`message-key-${code}`.padEnd(24, "0"), { text: "hi" }),
      );
      assert.equal(refused.status, 409);
      assert.equal((await refused.json()).error.code, code);
    }
    assert.equal(
      (await (await fetch(`${legacy.base}/bots/bot-1/session`, { headers })).json()).state,
      "unavailable",
    );
    const legacyPause = await fetch(
      `${legacy.base}/bots/bot-1/pause`,
      post("pause-request-000037"),
    );
    assert.equal(legacyPause.status, 403, "a legacy phone cannot pause");

    const unpaused = await fetch(`${holder.base}/bots/bot-1/pause`, {
      method: "DELETE",
      headers: { ...headers, "idempotency-key": "unpause-request-0036" },
    });
    assert.deepEqual(await unpaused.json(), { state: "idle", interrupted: false });
  } finally {
    await holder.close();
    await legacy.close();
    await sessions.close();
  }
});

test("phones hear chat-triage-v1 and may set Done under chat:write, but not without it", async () => {
  const headers = { authorization: `Bearer ${"a".repeat(43)}`, "aiden-protocol-version": "1" };
  const write = (base: string) =>
    fetch(`${base}/chats/chat-1/triage`, {
      method: "POST",
      headers: {
        ...headers,
        "content-type": "application/json",
        "idempotency-key": "phone-triage-key-0001",
      },
      body: JSON.stringify({ done: true, ifRevision: 0 }),
    });
  for (const deviceType of ["iphone", "ipad", "android"] as const) {
    const phone = await fixture({
      deviceType,
      triage: true,
      capabilities: ["server:read", "chat:read", "chat:write"],
    });
    try {
      const server = await (await fetch(`${phone.base}/server`, { headers })).json();
      assert.ok(server.features.includes("chat-triage-v1"), deviceType);
      const done = await write(phone.base);
      assert.equal(done.status, 200, deviceType);
      const body = await done.json();
      assert.equal(body.chatId, "chat-1");
      assert.equal(body.revision, 1);
      assert.ok(
        phone.calls.some(
          (call) =>
            call.startsWith("chat-triage:") &&
            call.endsWith(`:chat-1:phone-triage-key-0001:{"done":true,"ifRevision":0}`),
        ),
        deviceType,
      );
    } finally {
      await phone.close();
    }
    const readOnly = await fixture({
      deviceType,
      triage: true,
      capabilities: ["server:read", "chat:read"],
    });
    try {
      const refused = await write(readOnly.base);
      assert.equal(refused.status, 403, deviceType);
      assert.equal((await refused.json()).error.code, "capability_denied");
      assert.equal(
        readOnly.calls.some((call) => call.startsWith("chat-triage:")),
        false,
        deviceType,
      );
    } finally {
      await readOnly.close();
    }
  }
  // A host without the triage store announces nothing and serves no route.
  const bare = await fixture({
    deviceType: "iphone",
    capabilities: ["server:read", "chat:read", "chat:write"],
  });
  try {
    const server = await (await fetch(`${bare.base}/server`, { headers })).json();
    assert.equal(server.features.includes("chat-triage-v1"), false);
    assert.equal((await write(bare.base)).status, 404);
  } finally {
    await bare.close();
  }
});

test("a fully wired host tells every device type at most the server feature budget, and desktops keep every token they gate on", async () => {
  const { aidenRemoteServerFeatures } = await import("./aiden-remote-router.js");
  const { AIDEN_REMOTE_MAX_SERVER_FEATURES } = await import("./aiden-remote-protocol.js");
  const { remoteHostCapabilities } =
    await import("../../renderer/lib/hosts/remote-host-adapter.js");
  // Every support flag on, including ones added after this test was written.
  const everything = new Proxy({}, { get: () => true }) as Parameters<
    typeof aidenRemoteServerFeatures
  >[1];
  const desktopGrants = [
    "chat:read",
    "chat:write",
    "workspace:browse",
    "workspace:manage",
    "bot:read",
    "bot:write",
    "skills:invoke",
    "runs:observe",
    "runs:control",
  ];
  for (const type of ["mac", "linux", "iphone", "ipad", "android"] as const) {
    const features = aidenRemoteServerFeatures({ type }, everything);
    assert.ok(
      features.length <= AIDEN_REMOTE_MAX_SERVER_FEATURES,
      `${type} hears ${features.length} feature tokens; shipped clients refuse more than ${AIDEN_REMOTE_MAX_SERVER_FEATURES}`,
    );
    assert.equal(new Set(features).size, features.length, type);
    assert.equal(features.includes("workspace-clone-v1"), type === "mac" || type === "linux");
  }
  // Trimming the desktop list must not take away anything a paired Mac can do.
  const allTokens = new Set(
    (["mac", "iphone"] as const).flatMap((type) => aidenRemoteServerFeatures({ type }, everything)),
  );
  for (const type of ["mac", "linux"] as const) {
    const announced = remoteHostCapabilities({
      features: aidenRemoteServerFeatures({ type }, everything),
      capabilities: desktopGrants,
    });
    const unrestricted = remoteHostCapabilities({
      features: [...allTokens],
      capabilities: desktopGrants,
    });
    assert.deepEqual([...announced].sort(), [...unrestricted].sort(), type);
  }
});

test("a fully wired host keeps desktop serverCapabilities within the shipped 64-entry budget while phones keep their opt-ins", async () => {
  const { advertisedServerCapabilities } = await import("./aiden-remote-router.js");
  const { AIDEN_REMOTE_CAPABILITIES, AIDEN_REMOTE_MAX_DESKTOP_SERVER_CAPABILITIES } =
    await import("./aiden-remote-protocol.js");
  const { PEER_MAX_CAPABILITIES } = await import("./peer-pairing.js");
  // Every optional surface wired (including future flags) so any newly added capability appears here too.
  const everything: import("./aiden-remote-router.js").AidenRemoteRouterDependencies = new Proxy(
    () => true,
    {
      get(_target, prop) {
        if (prop === "supportsQuestionPrompts") return () => true;
        if (typeof prop === "string" && prop.startsWith("supports")) return true;
        return everything;
      },
    },
  ) as unknown as import("./aiden-remote-router.js").AidenRemoteRouterDependencies;

  const desktopNeeded = [
    "server:read",
    "chat:read",
    "chat:write",
    "bot:read",
    "bot:write",
    "tasks:read",
    "agents:read",
    "questions:respond",
    "skills:invoke",
    "host:events",
    "runs:observe",
    "runs:control",
    "simulators:control",
    "bot:activity",
    "bot:handoffs",
    "bot:handoff-notes",
    "bot:handoff-on-mac",
    "bot:images",
    "bot:cards",
    "bot:access-requests",
    "bot:plans",
    "attachments:raw",
  ];
  for (const type of ["mac", "linux"] as const) {
    const offered = advertisedServerCapabilities(
      { type, acceptsBotCapabilities: true, acceptsProgressCapabilities: true },
      everything,
    );
    assert.ok(
      offered.length <= AIDEN_REMOTE_MAX_DESKTOP_SERVER_CAPABILITIES,
      `${type} hears ${offered.length} serverCapabilities; shipped <=0.73.0 desktops refuse more than ${AIDEN_REMOTE_MAX_DESKTOP_SERVER_CAPABILITIES}`,
    );
    assert.ok(offered.length <= PEER_MAX_CAPABILITIES, type);
    assert.equal(new Set(offered).size, offered.length, type);
    for (const grant of desktopNeeded) {
      assert.equal(offered.includes(grant as AidenRemoteCapability), true, `${type}:${grant}`);
    }
    assert.equal(offered.includes("agents:worktrees"), false, type);
    assert.equal(offered.includes("agents:workflow-resume-v1"), false, type);
    assert.equal(offered.includes("live:voice"), false, type);
    assert.equal(offered.includes("inbox:events"), false, type);
  }
  const desktopOnlyCapabilities = new Set(["simulators:control", "host:events"]);
  for (const type of ["iphone", "ipad", "android"] as const) {
    const offered = advertisedServerCapabilities(
      { type, acceptsBotCapabilities: true, acceptsProgressCapabilities: true },
      everything,
    );
    assert.equal(new Set(offered).size, offered.length, type);
    // Confirms the proxy wired every non-desktop-only capability in the protocol.
    assert.equal(
      offered.length,
      AIDEN_REMOTE_CAPABILITIES.length - desktopOnlyCapabilities.size,
      type,
    );
    assert.equal(offered.includes("agents:worktrees"), true, type);
    assert.equal(offered.includes("agents:workflow-resume-v1"), true, type);
    assert.equal(offered.includes("live:voice"), true, type);
    assert.equal(offered.includes("inbox:events"), true, type);
    assert.equal(offered.includes("runs:prompt-snapshot"), true, type);
  }

  // Desktop negotiation of phone-only revision-73 agent opt-ins is refused so grants stay within serverCapabilities.
  const desktopHost = await fixture({
    deviceType: "mac",
    acceptsProgressCapabilities: true,
    capabilities: ["server:read", "chat:read", "agents:read"],
  });
  try {
    const res = await fetch(`${desktopHost.base}/device/capabilities`, {
      method: "POST",
      headers: {
        authorization: `Bearer ${"a".repeat(43)}`,
        "aiden-protocol-version": "1",
        "content-type": "application/json",
      },
      body: JSON.stringify({ accepts: ["agents:worktrees"] }),
    });
    assert.equal(res.status, 403);
    assert.equal((await res.json()).error.code, "capability_denied");
  } finally {
    await desktopHost.close();
  }
});

test("a paired desktop's host feed carries paused Bot rows only when it holds bot:handoffs on a host that serves them", async () => {
  const cases: Array<[grants: AidenRemoteCapability[], wired: boolean, expected: boolean]> = [
    [[...HOST_GRANTS, "bot:read", "bot:handoffs"], true, true],
    [[...HOST_GRANTS, "bot:read"], true, false],
    [[...HOST_GRANTS, "bot:read", "bot:handoffs"], false, false],
  ];
  for (const [grants, wired, expected] of cases) {
    const audiences: Array<boolean | undefined> = [];
    const mac = await fixture({
      hostFeed: {
        open: async (device, _cursor, response) => {
          audiences.push(device.botHandoffs);
          response.writeHead(200, { "content-type": "text/event-stream" });
          response.end();
        },
      },
      deviceType: "mac",
      acceptsProgressCapabilities: true,
      acceptsBotCapabilities: true,
      capabilities: grants,
      botSessions: recordingHandoffSessions([], wired),
    });
    try {
      const feed = await fetch(`${mac.base}/host/events`, { headers: HOST_HEADERS });
      assert.equal(feed.status, 200);
      await feed.text();
      assert.deepEqual(audiences, [expected], JSON.stringify({ grants, wired }));
    } finally {
      await mac.close();
    }
  }
});

test("bot:images is offered and negotiable while shared images are served, and only a holder reads an image's bytes", async () => {
  const headers = { authorization: `Bearer ${"a".repeat(43)}`, "aiden-protocol-version": "1" };
  const negotiate = {
    method: "POST",
    headers: { ...headers, "content-type": "application/json" },
    body: JSON.stringify({ accepts: ["bot:images"] }),
  };
  const png = Buffer.from(
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==",
    "base64",
  );
  const sessions = (wired: boolean, seen: string[]) => ({
    ...recordingHandoffSessions([], false),
    supportsSharedImages: wired,
    session: async (botId: string, options: { images?: boolean } = {}) => {
      seen.push(`session:${options.images === true ? "images" : "plain"}`);
      return {
        botId,
        epoch: "epoch_1",
        seq: 0,
        state: "idle",
        interrupted: false,
        entries: [],
        hasOlder: false,
        question: null,
        approval: null,
      };
    },
    sharedImage: async (_botId: string, entryId: string) => {
      if (entryId !== "entry_2")
        throw new AidenRemoteServiceError(
          "not_found",
          "This image is no longer in the Bot's chat.",
          404,
        );
      return { bytes: png, mimeType: "image/png" as const };
    },
  });
  for (const wired of [true, false]) {
    const app = await fixture({
      capabilities: ["server:read", "bot:read", "chat:read"],
      acceptsBotCapabilities: true,
      deviceType: "android",
      botSessions: sessions(wired, []) as never,
    });
    try {
      const server = await (await fetch(`${app.base}/server`, { headers })).json();
      assert.equal(server.serverCapabilities.includes("bot:images"), wired);
      assert.equal(server.capabilities.includes("bot:images"), false, "offered, not yet granted");
      const response = await fetch(`${app.base}/device/capabilities`, negotiate);
      assert.equal(response.status, wired ? 200 : 404);
      const image = await fetch(`${app.base}/bots/bot_1/session/images/entry_2`, { headers });
      // Unwired hosts have no route; a wired host refuses a device that does not hold the opt-in.
      assert.equal(image.status, wired ? 403 : 404);
    } finally {
      await app.close();
    }
  }

  const seen: string[] = [];
  const holder = await fixture({
    capabilities: ["server:read", "bot:read", "chat:read", "bot:images"],
    acceptsBotCapabilities: true,
    deviceType: "iphone",
    botSessions: sessions(true, seen) as never,
  });
  const plain = await fixture({
    capabilities: ["server:read", "bot:read", "chat:read"],
    acceptsBotCapabilities: true,
    deviceType: "iphone",
    botSessions: sessions(true, seen) as never,
  });
  try {
    const image = await fetch(`${holder.base}/bots/bot_1/session/images/entry_2`, { headers });
    assert.equal(image.status, 200);
    assert.equal(image.headers.get("content-type"), "image/png");
    assert.equal(image.headers.get("cache-control"), "no-store");
    assert.deepEqual(Buffer.from(await image.arrayBuffer()), png);
    const gone = await fetch(`${holder.base}/bots/bot_1/session/images/entry_9`, { headers });
    assert.equal(gone.status, 404);
    assert.equal((await gone.json()).error.code, "not_found");
    const refused = await fetch(`${plain.base}/bots/bot_1/session/images/entry_2`, { headers });
    assert.equal(refused.status, 403);
    assert.equal((await refused.json()).error.code, "capability_denied");
    await fetch(`${holder.base}/bots/bot_1/session`, { headers });
    await fetch(`${plain.base}/bots/bot_1/session`, { headers });
    assert.deepEqual(seen, ["session:images", "session:plain"]);
  } finally {
    await holder.close();
    await plain.close();
  }
});

// ---------------------------------------------------------------------------
// Contract revision 42: Bot issues on phones (`bot:issues`)
// ---------------------------------------------------------------------------

const ISSUE_ID = "issue_card_1";

/** A Bot session service that records which view each route asked for. */
function recordingIssueSessions(seen: string[], supportsIssues: boolean) {
  const base = recordingHandoffSessions([], true) as unknown as Record<string, unknown>;
  const state = { state: "idle" as const, interrupted: false };
  return {
    ...base,
    supportsIssues,
    session: async (botId: string, options: { issues?: boolean } = {}) => {
      seen.push(`session:${options.issues === true ? "issues" : "plain"}`);
      return {
        botId,
        epoch: "epoch_1",
        seq: 0,
        ...state,
        entries: [],
        hasOlder: false,
        question: null,
        approval: null,
      };
    },
    openEvents: async (
      _deviceId: string,
      _botId: string,
      response: import("node:http").ServerResponse,
      admit: () => void,
      options: { issues?: boolean } = {},
    ) => {
      seen.push(`events:${options.issues === true ? "issues" : "plain"}`);
      admit();
      response.writeHead(204);
      response.end();
    },
    actIssue: async (
      deviceId: string,
      botId: string,
      issueId: string,
      key: string,
      body: unknown,
    ) => {
      seen.push(`act:${deviceId}:${botId}:${issueId}:${key}:${JSON.stringify(body)}`);
      return { result: "done" as const };
    },
  } as unknown as NonNullable<
    import("./aiden-remote-router.js").AidenRemoteRouterDependencies["botSessions"]
  >;
}

test("bot:issues is offered and negotiable only while the issue route is wired, with no new feature token", async () => {
  const headers = { authorization: `Bearer ${"a".repeat(43)}`, "aiden-protocol-version": "1" };
  const negotiate = {
    method: "POST",
    headers: { ...headers, "content-type": "application/json" },
    body: JSON.stringify({ accepts: ["bot:issues"] }),
  };
  const features: Record<string, string[]> = {};
  for (const wired of [true, false]) {
    const app = await fixture({
      capabilities: ["server:read", "bot:read", "bot:write"],
      acceptsBotCapabilities: true,
      deviceType: "iphone",
      botSessions: recordingIssueSessions([], wired),
    });
    try {
      const server = await (await fetch(`${app.base}/server`, { headers })).json();
      assert.equal(server.serverCapabilities.includes("bot:issues"), wired);
      assert.equal(server.capabilities.includes("bot:issues"), false, "offered, not yet granted");
      features[String(wired)] = server.features;
      const response = await fetch(`${app.base}/device/capabilities`, negotiate);
      assert.equal(response.status, wired ? 200 : 404);
      const body = await response.json();
      if (wired) assert.ok(body.capabilities.includes("bot:issues"));
      else assert.equal(body.error?.code, "not_found");
    } finally {
      await app.close();
    }
  }
  // The `/server` feature budget is unchanged: the capability alone announces revision 42.
  assert.deepEqual(features.true, features.false);

  // A device that never accepted the Bot vocabulary is not told about it.
  const legacy = await fixture({
    capabilities: ["server:read", "bot:read"],
    deviceType: "iphone",
    botSessions: recordingIssueSessions([], true),
  });
  try {
    const server = await (await fetch(`${legacy.base}/server`, { headers })).json();
    assert.equal(server.serverCapabilities, undefined);
  } finally {
    await legacy.close();
  }
});

test("issue cards reach only a device holding bot:issues, and only its summaries carry issueCount", async () => {
  const headers = { authorization: `Bearer ${"a".repeat(43)}`, "aiden-protocol-version": "1" };
  const seen: string[] = [];
  for (const [label, capabilities, holder] of [
    ["holder", ["server:read", "bot:read", "bot:write", "chat:read", "bot:issues"], true],
    ["plain", ["server:read", "bot:read", "bot:write", "chat:read"], false],
    [
      "other opt-ins",
      ["server:read", "bot:read", "bot:write", "chat:read", "bot:handoffs", "bot:cards"],
      false,
    ],
  ] as Array<[string, AidenRemoteCapability[], boolean]>) {
    const app = await fixture({
      capabilities,
      acceptsBotCapabilities: true,
      deviceType: "iphone",
      botSessions: recordingIssueSessions(seen, true),
      botIssueCount: 2,
    });
    try {
      const session = await fetch(`${app.base}/bots/bot-1/session`, { headers });
      await session.arrayBuffer();
      const stream = await fetch(`${app.base}/bots/bot-1/session/events`, { headers });
      await stream.arrayBuffer();
      const list = await (await fetch(`${app.base}/bots`, { headers })).json();
      const detail = await (await fetch(`${app.base}/bots/bot-1`, { headers })).json();
      assert.equal(list.bots[0].issueCount, holder ? 2 : undefined, label);
      assert.equal(detail.issueCount, holder ? 2 : undefined, label);
      assert.deepEqual(
        seen.splice(0),
        [`session:${holder ? "issues" : "plain"}`, `events:${holder ? "issues" : "plain"}`],
        label,
      );
    } finally {
      await app.close();
    }
  }
});

test("the issue act route runs one action per key, answers not_open, and refuses an action the card never offers", async () => {
  const headers = { authorization: `Bearer ${"a".repeat(43)}`, "aiden-protocol-version": "1" };
  const calls: Array<{ botId: string; issueId: string; action: string }> = [];
  let answer: "done" | "not_open" | "invalid" = "done";
  const issues = {
    list: async () => [],
    act: async (botId: string, issueId: string, action: { kind: string }) => {
      calls.push({ botId, issueId, action: action.kind });
      return answer;
    },
    onChange: () => () => {},
  };
  const bot = {
    id: "bot-1",
    revision: "bot_revision_1",
    name: "Planner",
    instructions: "Plan.",
    avatar: { version: 1 as const, shape: "orb" as const, color: "sky" as const },
    createdAt: 1_000,
    updatedAt: 2_000,
  };
  const ledger = new Map<string, unknown>();
  const sessions = new AidenRemoteBotSessionService({
    bots: {
      bot: async () => bot,
      summaryOf: async () => {
        throw new Error("not used");
      },
      executeIdempotent: async (scope, _input, action) => {
        if (ledger.has(scope.key)) return ledger.get(scope.key) as never;
        try {
          const result = await action();
          ledger.set(scope.key, result);
          return result;
        } catch (error) {
          // The real ledger forgets a refusal that never ran and surfaces its cause.
          if (error instanceof AidenOperationNotExecutedError) throw error.cause;
          throw error;
        }
      },
    },
    runtime: async () => ({}) as never,
    issues,
    projectorIdleMs: 60_000,
  });
  const app = await fixture({
    capabilities: ["server:read", "bot:read", "bot:write", "bot:issues"],
    acceptsBotCapabilities: true,
    deviceType: "iphone",
    botSessions: sessions,
  });
  const post = (key: string | undefined, body: unknown) => ({
    method: "POST",
    headers: {
      ...headers,
      "content-type": "application/json",
      ...(key === undefined ? {} : { "idempotency-key": key }),
    },
    body: JSON.stringify(body),
  });
  try {
    const url = `${app.base}/bots/bot-1/issues/${ISSUE_ID}/act`;
    const first = await fetch(
      url,
      post("issue-act-request-0001", { action: { kind: "stop_run" } }),
    );
    assert.equal(first.status, 200);
    assert.deepEqual(await first.json(), { result: "done" });
    // A repeat with the same key replays the receipt; the host action runs once.
    const replay = await fetch(
      url,
      post("issue-act-request-0001", { action: { kind: "stop_run" } }),
    );
    assert.equal(replay.status, 200);
    assert.deepEqual(await replay.json(), { result: "done" });
    assert.deepEqual(calls, [{ botId: "bot-1", issueId: ISSUE_ID, action: "stop_run" }]);

    // not_open is a success.
    answer = "not_open";
    const gone = await fetch(
      url,
      post("issue-act-request-0002", { action: { kind: "open_chat" } }),
    );
    assert.equal(gone.status, 200);
    assert.deepEqual(await gone.json(), { result: "not_open" });

    // An action the card no longer offers records nothing; the same key is
    // checked again once the card offers it.
    answer = "invalid";
    const stale = await fetch(
      url,
      post("issue-act-request-0003", { action: { kind: "keep_waiting" } }),
    );
    assert.equal(stale.status, 409);
    assert.equal((await stale.json()).error.code, "operation_stale");
    answer = "done";
    const retried = await fetch(
      url,
      post("issue-act-request-0003", { action: { kind: "keep_waiting" } }),
    );
    assert.equal(retried.status, 200);
    assert.deepEqual(await retried.json(), { result: "done" });

    // Unknown kinds, desktop-only settings and a malformed body never reach the host.
    const before = calls.length;
    for (const body of [
      { action: { kind: "surprise" } },
      { action: { kind: "open_settings", section: "model" } },
      { action: { kind: "resume_routine" } },
      { action: { kind: "stop_run" }, extra: true },
    ]) {
      const response = await fetch(url, post("issue-act-request-0004", body));
      assert.equal(response.status, 400, JSON.stringify(body));
      assert.equal((await response.json()).error.code, "invalid_request");
    }
    assert.equal(calls.length, before);

    // Missing key and capability are refused before anything runs.
    assert.equal((await fetch(url, post(undefined, { action: { kind: "stop_run" } }))).status, 400);
    const refused = await fixture({
      capabilities: ["server:read", "bot:read", "bot:write"],
      acceptsBotCapabilities: true,
      deviceType: "iphone",
      botSessions: sessions,
    });
    try {
      const response = await fetch(
        `${refused.base}/bots/bot-1/issues/${ISSUE_ID}/act`,
        post("issue-act-request-0005", { action: { kind: "stop_run" } }),
      );
      assert.equal(response.status, 403);
      assert.equal((await response.json()).error.code, "capability_denied");
    } finally {
      await refused.close();
    }
    const unwired = await fixture({
      capabilities: ["server:read", "bot:read", "bot:write", "bot:issues"],
      acceptsBotCapabilities: true,
      deviceType: "iphone",
      botSessions: recordingHandoffSessions([], true),
    });
    try {
      const response = await fetch(
        `${unwired.base}/bots/bot-1/issues/${ISSUE_ID}/act`,
        post("issue-act-request-0006", { action: { kind: "stop_run" } }),
      );
      assert.equal(response.status, 404);
      assert.equal((await response.json()).error.code, "not_found");
    } finally {
      await unwired.close();
    }
  } finally {
    await app.close();
    await sessions.close();
  }
});

test("a Bot routine link needs no device credential, answers with no body, and never opens other routes", async () => {
  const seen: Array<{ token: string; contentType?: string; body: string }> = [];
  const app = await fixture({
    authenticate: "invalid",
    botRoutineWebhook: async (request) => {
      seen.push({
        token: request.token,
        contentType: request.contentType,
        body: new TextDecoder().decode(request.body),
      });
      return { status: 202 };
    },
  });
  try {
    const token = "A".repeat(43);
    const accepted = await fetch(`${app.base}/hooks/bot-routines/${token}`, {
      method: "POST",
      headers: { "content-type": "text/plain" },
      body: "ping",
    });
    assert.equal(accepted.status, 202);
    assert.equal(await accepted.text(), "");
    assert.deepEqual(seen, [{ token, contentType: "text/plain", body: "ping" }]);
    const get = await fetch(`${app.base}/hooks/bot-routines/${token}`);
    assert.equal(get.status, 405);
    const tooLarge = await fetch(`${app.base}/hooks/bot-routines/${token}`, {
      method: "POST",
      headers: { "content-type": "text/plain" },
      body: "x".repeat(17_000),
    });
    assert.equal(tooLarge.status, 413);
    const server = await fetch(`${app.base}/server`, {
      headers: { authorization: `Bearer ${token}`, "aiden-protocol-version": "1" },
    });
    assert.notEqual(server.status, 200, "a routine token is not a device credential");
    const logged = JSON.stringify(app.logs);
    assert.ok(!logged.includes(token), "the token never reaches the log");
  } finally {
    await app.close();
  }
});

test("a chat task's link answers 405, 404, 429, 415 and 413 in order, checks its signature, and never reads a body for an unknown link", async () => {
  const token = "T".repeat(43);
  const secret = "s".repeat(64);
  const emitted: Array<{ taskId: string; payload: string }> = [];
  const logged: Array<{ outcome: string; preview: string }> = [];
  let delivered = 0;
  let clock = 1_800_000_000_000;
  const routine = {
    id: "task-1",
    enabled: true,
    task: {
      trigger: {
        kind: "webhook",
        gapMinutes: 5,
        signatureHeader: "x-signature-256",
        filters: [{ path: "action", equals: "opened" }],
      },
    },
  } as unknown as import("./scheduled-task-triggers-store.js").TaskTriggerRoutine;
  const core = createTaskLinkWebhook({
    active: () => true,
    tokenTask: async (candidate) => (candidate === token ? routine.id : undefined),
    findByToken: async (candidate) => (candidate === token ? routine : undefined),
    secret: async () => secret,
    emit: async (taskId, event) => {
      emitted.push({ taskId, payload: event.payload });
      return "queued";
    },
    log: async (_taskId, entry) => {
      logged.push(entry);
    },
    now: () => clock,
  });
  const app = await fixture({
    authenticate: "invalid",
    taskTriggerWebhook: {
      admit: core.admit,
      tooLarge: core.tooLarge,
      deliver: async (request) => {
        delivered += 1;
        return core.deliver(request);
      },
    },
  });
  const sign = (body: string) =>
    `sha256=${createHmac("sha256", secret).update(body).digest("hex")}`;
  const post = (path: string, body: string, headers: Record<string, string> = {}) =>
    fetch(`${app.base}${path}`, {
      method: "POST",
      headers: { "content-type": "application/json", ...headers },
      body,
    });
  try {
    assert.equal((await fetch(`${app.base}/hooks/tasks/${token}`)).status, 405);
    const unknown = await post(`/hooks/tasks/${"U".repeat(43)}`, "{}");
    assert.equal(unknown.status, 404);
    assert.equal(delivered, 0, "an unknown link never gets its body read");
    assert.equal(
      (await post(`/hooks/tasks/${token}`, "hi", { "content-type": "text/html" })).status,
      415,
    );
    const big = JSON.stringify({ action: "opened", text: "x".repeat(300 * 1024) });
    assert.equal((await post(`/hooks/tasks/${token}`, big)).status, 413);
    const unsigned = JSON.stringify({ action: "opened", title: "Fix login" });
    assert.equal(
      (
        await post(`/hooks/tasks/${token}`, unsigned, {
          "x-signature-256": "sha256=" + "0".repeat(64),
        })
      ).status,
      401,
    );
    const accepted = await post(`/hooks/tasks/${token}`, unsigned, {
      "x-signature-256": sign(unsigned),
    });
    assert.equal(accepted.status, 202);
    assert.equal(await accepted.text(), "");
    const closed = JSON.stringify({ action: "closed", title: "Fix login" });
    assert.equal(
      (await post(`/hooks/tasks/${token}`, closed, { "x-signature-256": sign(closed) })).status,
      202,
      "a filter miss looks the same to the caller",
    );
    assert.deepEqual(
      emitted.map((event) => JSON.parse(event.payload).title),
      ["Fix login"],
    );
    assert.deepEqual(
      logged.map((entry) => entry.outcome),
      ["bad_signature", "ran", "filtered"],
    );
    // 60 calls a minute, counted before any body is read: the two signed calls
    // used two; the 415, the 413 and the bad signature gave their places back.
    for (let used = 2; used < 60; used += 1) {
      assert.equal(
        (await post(`/hooks/tasks/${token}`, closed, { "x-signature-256": sign(closed) })).status,
        202,
      );
    }
    assert.equal((await post(`/hooks/tasks/${token}`, unsigned)).status, 429);
    clock += 61_000;
    assert.equal(
      (await post(`/hooks/tasks/${token}`, unsigned, { "x-signature-256": sign(unsigned) })).status,
      202,
    );
    assert.ok(!JSON.stringify(app.logs).includes(token), "the link never reaches the log");
  } finally {
    await app.close();
  }
});

test("a flood of wrong-type and oversized calls to a chat task's link never blocks its signed sender", async () => {
  const token = "F".repeat(43);
  const secret = "s".repeat(64);
  const emitted: string[] = [];
  let reads = 0;
  const routine = {
    id: "task-1",
    enabled: true,
    task: { trigger: { kind: "webhook", gapMinutes: 5, signatureHeader: "x-signature-256" } },
  } as unknown as import("./scheduled-task-triggers-store.js").TaskTriggerRoutine;
  const core = createTaskLinkWebhook({
    active: () => true,
    tokenTask: async (candidate) => (candidate === token ? routine.id : undefined),
    findByToken: async (candidate) => {
      reads += 1;
      return candidate === token ? routine : undefined;
    },
    secret: async () => secret,
    emit: async (_taskId, event) => {
      emitted.push(event.payload);
      return "queued";
    },
    log: async () => undefined,
    now: () => 1_800_000_000_000,
  });
  const app = await fixture({
    authenticate: "invalid",
    taskTriggerWebhook: { admit: core.admit, tooLarge: core.tooLarge, deliver: core.deliver },
  });
  const post = (body: string, headers: Record<string, string>) =>
    fetch(`${app.base}/hooks/tasks/${token}`, { method: "POST", headers, body });
  try {
    for (let call = 0; call < 70; call += 1) {
      assert.equal((await post("hi", { "content-type": "text/html" })).status, 415);
    }
    assert.ok(
      reads <= 31,
      `a wrong-type flood stops reading the task once a minute's refusals are reached (read ${reads} times)`,
    );
    const big = JSON.stringify({ text: "x".repeat(300 * 1024) });
    for (let call = 0; call < 70; call += 1) {
      assert.equal((await post(big, { "content-type": "application/json" })).status, 413);
    }
    const body = JSON.stringify({ action: "opened" });
    const signed = await post(body, {
      "content-type": "application/json",
      "x-signature-256": `sha256=${createHmac("sha256", secret).update(body).digest("hex")}`,
    });
    assert.equal(signed.status, 202, "the signed sender still has its 60 calls");
    assert.equal(emitted.length, 1);
  } finally {
    await app.close();
  }
});

test("a refused link call gives back only its own place, so valid calls never pass 60 in any rolling minute", async () => {
  const token = "R".repeat(43);
  let clock = 1_800_000_000_000;
  const routine = {
    id: "task-1",
    enabled: true,
    task: { trigger: { kind: "webhook", gapMinutes: 1 } },
  } as unknown as import("./scheduled-task-triggers-store.js").TaskTriggerRoutine;
  const core = createTaskLinkWebhook({
    active: () => true,
    tokenTask: async (candidate) => (candidate === token ? routine.id : undefined),
    findByToken: async (candidate) => (candidate === token ? routine : undefined),
    secret: async () => null,
    emit: async () => "queued",
    log: async () => undefined,
    now: () => clock,
  });
  // When each valid call was accepted, counted here rather than read from the limiter.
  const accepted: number[] = [];
  const valid = async (n: number) => {
    const admitted = await core.admit({ token, contentType: "application/json" });
    if ("status" in admitted) return admitted.status;
    const answer = await core.deliver({
      token,
      admission: admitted.admission,
      contentType: "application/json",
      body: new TextEncoder().encode(JSON.stringify({ n })),
    });
    if (answer.status === 202) accepted.push(clock);
    return answer.status;
  };
  const admitOversized = async () => {
    const admitted = await core.admit({ token, contentType: "application/json" });
    assert.ok(!("status" in admitted), "an oversized call is admitted before its body is read");
    return admitted.admission;
  };
  const busiestMinute = () =>
    Math.max(
      0,
      ...accepted.map(
        (start) => accepted.filter((at) => at >= start && at < start + 60_000).length,
      ),
    );

  // Inside one minute: 30 oversized calls are admitted, then 30 valid ones; the
  // oversized ones finish last and give back exactly their own 30 places.
  const early = await Promise.all(Array.from({ length: 30 }, admitOversized));
  clock += 10_000;
  for (let n = 0; n < 30; n += 1) assert.equal(await valid(n), 202);
  for (const admission of early)
    assert.equal((await core.tooLarge({ token, admission })).status, 413);
  for (let n = 30; n < 60; n += 1) assert.equal(await valid(n), 202);
  assert.equal(await valid(60), 429, "the 61st valid call in the minute waits");

  // Across a minute boundary: 60 oversized calls held until they age out, a
  // new minute of valid calls, then the old bodies finish. Their refunds find
  // nothing of theirs left and free none of the new calls' places.
  clock += 61_000;
  const held = await Promise.all(Array.from({ length: 60 }, admitOversized));
  clock += 60_001;
  for (let n = 0; n < 60; n += 1) assert.equal(await valid(100 + n), 202);
  for (const admission of held)
    assert.equal((await core.tooLarge({ token, admission })).status, 413);
  assert.equal(await valid(200), 429, "the late refunds did not open more room");
  assert.ok(
    busiestMinute() <= 60,
    `at most 60 valid calls in any rolling minute (saw ${busiestMinute()})`,
  );
});

test("context pressure is a desktop chat read gated by its feature, chat:read and the Bot-chat rule", async () => {
  const answer = {
    chatId: "chat-1",
    pressure: {
      contextTokens: 9_000,
      contextWindow: 128_000,
      inputBudgetTokens: 100_000,
      reservedTokens: 28_000,
      percentOfWindow: 7,
      percentOfUsableInput: 9,
      shouldCompact: false,
      messageTokens: 3_000,
      staticTokens: 6_000,
      source: "estimated",
      computedAt: 1_787_166_120_000,
    },
  };
  const read = (base: string, query = "") =>
    fetch(`${base}/chats/chat-1/context${query}`, { headers: HOST_HEADERS });
  const contextCalls = (calls: string[]) =>
    calls.filter((call) => call.startsWith("context-pressure:"));

  const unwired = await fixture({ deviceType: "mac", capabilities: ["server:read", "chat:read"] });
  try {
    const server = await (await fetch(`${unwired.base}/server`, { headers: HOST_HEADERS })).json();
    assert.equal(server.features.includes("chat-context-pressure-v1"), false);
    const response = await read(unwired.base);
    assert.equal(response.status, 404);
    assert.equal(await errorCode(response), "not_found");
  } finally {
    await unwired.close();
  }

  // Phones are never told about it: their feature list is capped and they have no meter.
  const phone = await fixture({
    deviceType: "iphone",
    contextPressure: answer,
    capabilities: ["server:read", "chat:read"],
  });
  try {
    const server = await (await fetch(`${phone.base}/server`, { headers: HOST_HEADERS })).json();
    assert.equal(server.features.includes("chat-context-pressure-v1"), false);
  } finally {
    await phone.close();
  }

  const desktop = await fixture({
    deviceType: "mac",
    contextPressure: answer,
    capabilities: ["server:read", "chat:read"],
  });
  try {
    const server = await (await fetch(`${desktop.base}/server`, { headers: HOST_HEADERS })).json();
    assert.equal(server.features.includes("chat-context-pressure-v1"), true);
    const own = await read(desktop.base);
    assert.equal(own.status, 200);
    assert.deepEqual(await own.json(), answer);
    const picked = await read(
      desktop.base,
      "?providerId=custom:local&modelId=org/model-large:free",
    );
    assert.equal(picked.status, 200);
    await picked.arrayBuffer();
    // The same pair percent-encoded names the same model.
    const encoded = await read(
      desktop.base,
      "?providerId=custom%3Alocal&modelId=org%2Fmodel-large%3Afree",
    );
    assert.equal(encoded.status, 200);
    await encoded.arrayBuffer();
    for (const query of [
      "?providerId=custom:local",
      "?modelId=model-1",
      "?providerId=p&modelId=m&draft=hello",
      "?providerId=p&providerId=q&modelId=m",
      "?providerId=&modelId=m",
      `?providerId=p&modelId=${"m".repeat(257)}`,
      "?providerId=p+q&modelId=m",
      "?providerId=p%00&modelId=m",
      "?providerId=p%zz&modelId=m",
    ]) {
      const refused = await read(desktop.base, query);
      assert.equal(refused.status, 400, query);
      assert.equal(await errorCode(refused), "invalid_request", query);
    }
    assert.deepEqual(contextCalls(desktop.calls), [
      "context-pressure:chat-1:chat-model",
      "context-pressure:chat-1:custom:local/org/model-large:free",
      "context-pressure:chat-1:custom:local/org/model-large:free",
    ]);
    assert.equal(
      (
        await fetch(`${desktop.base}/chats/chat-1/context`, {
          method: "POST",
          headers: HOST_HEADERS,
        })
      ).status,
      404,
    );
  } finally {
    await desktop.close();
  }

  const noRead = await fixture({
    deviceType: "mac",
    contextPressure: answer,
    capabilities: ["server:read"],
  });
  try {
    const response = await read(noRead.base);
    assert.equal(response.status, 403);
    assert.equal(await errorCode(response), "capability_denied");
    assert.deepEqual(contextCalls(noRead.calls), []);
  } finally {
    await noRead.close();
  }

  // A Bot chat is unreachable without bot:read, as on every other chat read.
  const botChat = await fixture({
    deviceType: "mac",
    botChat: true,
    contextPressure: answer,
    capabilities: ["server:read", "chat:read"],
  });
  try {
    const response = await read(botChat.base);
    assert.equal(response.status, 404);
    await response.arrayBuffer();
    assert.deepEqual(contextCalls(botChat.calls), []);
  } finally {
    await botChat.close();
  }
});

test("Bot messaging fields and settings require negotiation and write authority", async () => {
  for (const holder of [false, true]) {
    const app = await fixture({
      botMessaging: true,
      acceptsBotCapabilities: true,
      capabilities: [
        "server:read",
        "bot:read",
        "bot:write",
        ...(holder ? ["bot:messaging" as const] : []),
      ],
    });
    try {
      const headers = {
        authorization: `Bearer ${"a".repeat(43)}`,
        "aiden-protocol-version": "1",
        "content-type": "application/json",
      };
      const detail = (await (await fetch(`${app.base}/bots/bot-1`, { headers })).json()) as Record<
        string,
        unknown
      >;
      const list = (await (await fetch(`${app.base}/bots`, { headers })).json()) as Record<
        string,
        unknown
      >;
      assert.equal("botMessaging" in detail, holder);
      assert.equal("messaging" in list, holder);
      const patch = await fetch(`${app.base}/bots/bot-1`, {
        method: "PATCH",
        headers: { ...headers, "if-match": "bot_revision_1" },
        body: JSON.stringify({ botMessaging: { receive: false } }),
      });
      assert.equal(patch.status, holder ? 200 : 400);
      const put = await fetch(`${app.base}/bots/messaging`, {
        method: "PUT",
        headers,
        body: JSON.stringify({ enabled: false }),
      });
      assert.equal(put.status, holder ? 200 : 403);
      assert.equal(app.calls.filter((c) => c.startsWith("bots:messaging:")).length, holder ? 1 : 0);
      if (holder) {
        assert.deepEqual(await put.json(), { enabled: false });
        for (const body of [{ enabled: "false" }, { enabled: false, extra: true }, {}])
          assert.equal(
            (
              await fetch(`${app.base}/bots/messaging`, {
                method: "PUT",
                headers,
                body: JSON.stringify(body),
              })
            ).status,
            400,
          );
      }
    } finally {
      await app.close();
    }
  }
  const readOnly = await fixture({
    botMessaging: true,
    acceptsBotCapabilities: true,
    capabilities: ["bot:read", "bot:messaging"],
  });
  try {
    assert.equal(
      (
        await fetch(`${readOnly.base}/bots/messaging`, {
          method: "PUT",
          headers: {
            authorization: `Bearer ${"a".repeat(43)}`,
            "aiden-protocol-version": "1",
            "content-type": "application/json",
          },
          body: '{"enabled":false}',
        })
      ).status,
      403,
    );
    assert.equal(
      readOnly.calls.some((c) => c.startsWith("bots:messaging:")),
      false,
    );
  } finally {
    await readOnly.close();
  }
});

test("access routes negotiate only when wired and require every grant plus an idempotency key", async () => {
  const headers = {
    authorization: `Bearer ${"a".repeat(43)}`,
    "aiden-protocol-version": "1",
    "content-type": "application/json",
  };
  const seen: unknown[] = [];
  const sessions = {
    ...recordingIssueSessions([], true),
    supportsAccessRequests: true,
    openIssueCount: async () => 1,
    answerAccessRequest: async (...args: unknown[]) => {
      seen.push(args);
      return { answered: true as const };
    },
  };
  for (const [caps, wired, expected] of [
    [["server:read", "bot:read", "bot:write", "bot:access-requests"], true, 200],
    [["server:read", "bot:read", "bot:write"], true, 403],
    [["server:read", "bot:read", "bot:access-requests"], true, 403],
    [["server:read", "bot:write", "bot:access-requests"], true, 403],
    [["server:read", "bot:read", "bot:write", "bot:access-requests"], false, 404],
  ] as const) {
    const app = await fixture({
      capabilities: [...caps],
      acceptsBotCapabilities: true,
      deviceType: "iphone",
      botSessions: { ...sessions, supportsAccessRequests: wired },
    });
    try {
      const server = await (await fetch(`${app.base}/server`, { headers })).json();
      assert.equal(server.serverCapabilities.includes("bot:access-requests"), wired);
      const response = await fetch(`${app.base}/bots/bot-1/access-requests/access-55/answer`, {
        method: "POST",
        headers: { ...headers, "idempotency-key": "access-answer-route-55" },
        body: JSON.stringify({ choice: "always" }),
      });
      assert.equal(response.status, expected);
      if (expected === 200) {
        assert.deepEqual(await response.json(), { answered: true });
        const missing = await fetch(`${app.base}/bots/bot-1/access-requests/access-55/answer`, {
          method: "POST",
          headers,
          body: JSON.stringify({ choice: "once" }),
        });
        assert.equal(missing.status, 400);
      }
      const negotiated = await fetch(`${app.base}/device/capabilities`, {
        method: "POST",
        headers,
        body: JSON.stringify({ accepts: ["bot:access-requests"] }),
      });
      assert.equal(negotiated.status, wired ? 200 : 404);
      assert.ok(server.features.length <= AIDEN_REMOTE_MAX_SERVER_FEATURES);
    } finally {
      await app.close();
    }
  }
  assert.equal(seen.length, 1);
  assert.deepEqual((seen[0] as unknown[]).slice(1), [
    "bot-1",
    "access-55",
    "access-answer-route-55",
    { choice: "always" },
  ]);
});

test("Bot list and detail counts project only issues visible to the device", async () => {
  const headers = { authorization: `Bearer ${"a".repeat(43)}`, "aiden-protocol-version": "1" };
  for (const access of [true, false]) {
    const app = await fixture({
      capabilities: [
        "server:read",
        "bot:read",
        "bot:issues",
        ...(access ? ["bot:access-requests" as const] : []),
      ],
      acceptsBotCapabilities: true,
      botIssueCount: 3,
      botSessions: {
        ...recordingIssueSessions([], true),
        supportsAccessRequests: true,
        answerAccessRequest: async () => ({ answered: true as const }),
        openIssueCount: async () => 1,
      },
    });
    try {
      const list = await (await fetch(`${app.base}/bots`, { headers })).json();
      assert.equal(list.bots[0].issueCount, access ? 3 : 1);
      const detail = await (await fetch(`${app.base}/bots/${list.bots[0].id}`, { headers })).json();
      assert.equal(detail.issueCount, access ? 3 : 1);
    } finally {
      await app.close();
    }
  }
});

test("plan routes advertise only when wired, negotiate separately and require every grant plus a key", async () => {
  const headers = {
    authorization: `Bearer ${"a".repeat(43)}`,
    "aiden-protocol-version": "1",
    "content-type": "application/json",
  };
  const seen: unknown[][] = [];
  const sessions = {
    ...recordingIssueSessions([], true),
    supportsPlans: true,
    respondPlan: async (...args: unknown[]) => {
      seen.push(args);
      return { planId: "plan-56", status: "active" as const };
    },
  };
  for (const [caps, wired, expected] of [
    [["server:read", "bot:read", "bot:write", "bot:plans"], true, 200],
    [["server:read", "bot:read", "bot:write"], true, 403],
    [["server:read", "bot:read", "bot:plans"], true, 403],
    [["server:read", "bot:write", "bot:plans"], true, 403],
    [["server:read", "bot:read", "bot:write", "bot:plans"], false, 404],
  ] as const) {
    const app = await fixture({
      capabilities: [...caps],
      acceptsBotCapabilities: true,
      deviceType: "iphone",
      botSessions: { ...sessions, supportsPlans: wired },
    });
    try {
      const server = await (await fetch(`${app.base}/server`, { headers })).json();
      assert.equal(server.serverCapabilities.includes("bot:plans"), wired);
      assert.equal(server.features.includes("bot:plans"), false);
      assert.ok(server.features.length <= AIDEN_REMOTE_MAX_SERVER_FEATURES);
      const url = `${app.base}/bots/bot:00000000-0000-4000-8000-000000000056/plans/plan-56/respond`;
      const response = await fetch(url, {
        method: "POST",
        headers: { ...headers, "idempotency-key": "plan-answer-route-56" },
        body: JSON.stringify({ decision: "approve" }),
      });
      assert.equal(response.status, expected);
      if (expected === 200) {
        assert.deepEqual(await response.json(), { planId: "plan-56", status: "active" });
        assert.equal(
          (
            await fetch(url, {
              method: "POST",
              headers,
              body: JSON.stringify({ decision: "approve" }),
            })
          ).status,
          400,
        );
      }
      const negotiated = await fetch(`${app.base}/device/capabilities`, {
        method: "POST",
        headers,
        body: JSON.stringify({ accepts: ["bot:plans"] }),
      });
      assert.equal(negotiated.status, wired ? 200 : 404);
    } finally {
      await app.close();
    }
  }
  assert.equal(seen.length, 1);
  assert.deepEqual(seen[0]!.slice(1), [
    "bot:00000000-0000-4000-8000-000000000056",
    "plan-56",
    "plan-answer-route-56",
    { decision: "approve" },
  ]);
});

test("D allowed routes require grants, bind owners, negotiate separately and reject nonempty Remove", async () => {
  const headers = {
    authorization: `Bearer ${"a".repeat(43)}`,
    "aiden-protocol-version": "1",
    "content-type": "application/json",
  };
  const seen: unknown[][] = [];
  const botAllowed = {
    list: async (...args: [string, string, string?]) => {
      seen.push(["list", ...args]);
      return { botId: args[1], entries: [] };
    },
    remove: async (...args: [string, string, string]) => {
      seen.push(["remove", ...args]);
      return { botId: args[1], entries: [] };
    },
  };
  for (const [caps, wired, readStatus, writeStatus] of [
    [["server:read", "bot:read", "bot:write", "bot:allowed"], true, 200, 200],
    [["server:read", "bot:read", "bot:write"], true, 403, 403],
    [["server:read", "bot:read", "bot:allowed"], true, 200, 403],
    [["server:read", "bot:write", "bot:allowed"], true, 403, 403],
    [["server:read", "bot:read", "bot:write", "bot:allowed"], false, 404, 404],
  ] as const) {
    const app = await fixture({
      capabilities: [...caps],
      acceptsBotCapabilities: true,
      ...(wired ? { botAllowed } : {}),
    });
    try {
      const server = await (await fetch(`${app.base}/server`, { headers })).json();
      assert.equal(server.serverCapabilities.includes("bot:allowed"), wired);
      assert.equal(server.features.includes("bot:allowed"), false);
      assert.ok(server.features.length <= AIDEN_REMOTE_MAX_SERVER_FEATURES);
      assert.equal(
        (
          await fetch(`${app.base}/bots/bot:00000000-0000-4000-8000-000000000057/allowed`, {
            headers,
          })
        ).status,
        readStatus,
      );
      const remove = (body: unknown) =>
        fetch(`${app.base}/bots/bot:00000000-0000-4000-8000-000000000057/allowed/rule_1/remove`, {
          method: "POST",
          headers,
          body: JSON.stringify(body),
        });
      assert.equal((await remove({})).status, writeStatus);
      if (writeStatus === 200) {
        assert.equal((await remove({ deviceId: "another-phone" })).status, 400);
      }
      if (readStatus === 200) {
        for (const query of [
          "cursor=",
          "cursor=x",
          "cursor=cur_" + "A".repeat(43) + "&cursor=cur_" + "A".repeat(43),
          "limit=50",
        ])
          assert.equal(
            (await fetch(`${app.base}/bots/bot-1/allowed?${query}`, { headers })).status,
            400,
          );
      }
      assert.equal(
        (
          await fetch(`${app.base}/device/capabilities`, {
            method: "POST",
            headers,
            body: JSON.stringify({ accepts: ["bot:allowed"] }),
          })
        ).status,
        wired ? 200 : 404,
      );
    } finally {
      await app.close();
    }
  }
  assert.equal(seen.filter((s) => s[0] === "list").length, 2);
  assert.equal(seen.filter((s) => s[0] === "remove").length, 1);
  assert.ok(
    seen.every(
      (s) =>
        s[1] === "device-authorized-12345678" &&
        s[2] === "bot:00000000-0000-4000-8000-000000000057",
    ),
  );
});

test("D shared approval route forwards Always only with the separate wired Bot grant", async () => {
  const headers = {
    authorization: `Bearer ${"a".repeat(43)}`,
    "aiden-protocol-version": "1",
    "content-type": "application/json",
    "idempotency-key": "always-route-key-0057",
  };
  const seen: unknown[][] = [];
  for (const [holder, wired, expected] of [
    [true, true, 200],
    [false, true, 400],
    [true, false, 400],
  ] as const) {
    const app = await fixture({
      capabilities: [
        "server:read",
        "approval:respond",
        "bot:read",
        "bot:write",
        ...(holder ? ["bot:allowed" as const] : []),
      ],
      acceptsBotCapabilities: true,
      botSessions: {
        ...recordingBotSessions([], { routines: false, presets: false, connections: false }),
        ownsApproval: () => true,
        respondApproval: async (...args) => {
          seen.push(args);
          return {
            approvalId: "allowed-57",
            decision: "allow",
            resolvedAt: "2026-11-04T12:00:00.000Z",
          };
        },
      },
      ...(wired
        ? {
            botAllowed: {
              list: async (_device, botId) => ({ botId, entries: [] }),
              remove: async (_device, botId) => ({ botId, entries: [] }),
            },
          }
        : {}),
    });
    try {
      assert.equal(
        (
          await fetch(`${app.base}/approvals/allowed-57/respond`, {
            method: "POST",
            headers,
            body: JSON.stringify({ decision: "allow", scope: "always" }),
          })
        ).status,
        expected,
      );
    } finally {
      await app.close();
    }
  }
  assert.equal(seen.length, 1);
  assert.deepEqual(seen[0]!.slice(-2), ["always", { allowed: true }]);
});

test("chat:continue-in-new-chat is offered only while the host can continue a chat elsewhere, and its body reaches the fork route", async () => {
  const headers = { authorization: `Bearer ${"a".repeat(43)}`, "aiden-protocol-version": "1" };
  const negotiate = {
    method: "POST",
    headers: { ...headers, "content-type": "application/json" },
    body: JSON.stringify({ accepts: ["chat:continue-in-new-chat"] }),
  };
  for (const [forks, continueInNewChat, offered] of [
    [undefined, true, false],
    ["plain", false, false],
    ["plain", true, true],
  ] as const) {
    const app = await fixture({
      capabilities: ["server:read", "chat:read", "chat:write"],
      acceptsProgressCapabilities: true,
      deviceType: "iphone",
      ...(forks ? { forks } : {}),
      continueInNewChat,
    });
    try {
      const server = await (await fetch(`${app.base}/server`, { headers })).json();
      assert.equal(server.serverCapabilities.includes("chat:continue-in-new-chat"), offered);
      assert.equal(
        (await fetch(`${app.base}/device/capabilities`, negotiate)).status,
        offered ? 200 : 404,
      );
      if (offered) {
        const body = JSON.stringify({ continueIn: { workspaceId: "workspace-2" } });
        const response = await fetch(`${app.base}/chats/chat-1/fork`, {
          method: "POST",
          headers: {
            ...headers,
            "content-type": "application/json",
            "if-match": "rev-1",
            "idempotency-key": "continue-key-00000001",
          },
          body,
        });
        assert.equal(response.status, 201);
        assert.ok(
          app.calls.includes(
            `chat-fork:device-authorized-12345678:chat-1:rev-1:continue-key-00000001:${body}`,
          ),
        );
      }
    } finally {
      await app.close();
    }
  }
});

test("revision 70 offers chat:agent-slider only where the host saves a phone's slider selection", async () => {
  const headers = { authorization: `Bearer ${"a".repeat(43)}`, "aiden-protocol-version": "1" };
  const negotiate = {
    method: "POST",
    headers: { ...headers, "content-type": "application/json" },
    body: JSON.stringify({ accepts: ["chat:agent-slider"] }),
  };
  for (const offered of [false, true]) {
    const app = await fixture({
      capabilities: ["server:read", "chat:read", "chat:write"],
      acceptsProgressCapabilities: true,
      deviceType: "iphone",
      agentSlider: offered,
    });
    try {
      const server = await (await fetch(`${app.base}/server`, { headers })).json();
      assert.equal(server.serverCapabilities.includes("chat:agent-slider"), offered);
      const upgrade = await fetch(`${app.base}/device/capabilities`, negotiate);
      assert.equal(upgrade.status, offered ? 200 : 404);
      if (offered)
        assert.equal((await upgrade.json()).capabilities.includes("chat:agent-slider"), true);
    } finally {
      await app.close();
    }
  }
});

const REV61_HEADERS = {
  authorization: `Bearer ${"a".repeat(43)}`,
  "aiden-protocol-version": "1",
  "content-type": "application/json",
};

test("revision 61 approval settings are offered where wired and need approval:respond with the opt-in", async () => {
  const seen: unknown[][] = [];
  const view = { rows: [] };
  const approvalSettings = {
    mode: async () => {
      seen.push(["mode"]);
      return { mode: "ask" as const, autoAvailable: true };
    },
    setMode: async (body: unknown) => {
      seen.push(["setMode", body]);
      return { mode: "never" as const, autoAvailable: true };
    },
    rules: async () => {
      seen.push(["rules"]);
      return view;
    },
    picker: async () => {
      seen.push(["picker"]);
      return { options: [] };
    },
    addRule: async (body: unknown) => {
      seen.push(["add", body]);
      return view;
    },
    changeRule: async (body: unknown) => {
      seen.push(["change", body]);
      return view;
    },
    removeRule: async (body: unknown) => {
      seen.push(["remove", body]);
      return view;
    },
  };
  for (const [caps, wired, status] of [
    [["server:read", "approval:respond", "approvals:settings"], true, 200],
    [["server:read", "approval:respond"], true, 403],
    [["server:read", "approvals:settings"], true, 403],
    [["server:read", "approval:respond", "approvals:settings"], false, 404],
  ] as const) {
    const app = await fixture({
      capabilities: [...caps],
      acceptsProgressCapabilities: true,
      ...(wired ? { approvalSettings } : {}),
    });
    try {
      const server = await (await fetch(`${app.base}/server`, { headers: REV61_HEADERS })).json();
      assert.equal(server.serverCapabilities.includes("approvals:settings"), wired);
      assert.equal(
        (await fetch(`${app.base}/approvals/mode`, { headers: REV61_HEADERS })).status,
        status,
      );
      assert.equal(
        (
          await fetch(`${app.base}/approvals/mode`, {
            method: "PUT",
            headers: REV61_HEADERS,
            body: JSON.stringify({ mode: "never" }),
          })
        ).status,
        status,
      );
      assert.equal(
        (await fetch(`${app.base}/approvals/rules/picker`, { headers: REV61_HEADERS })).status,
        status,
      );
      assert.equal(
        (
          await fetch(`${app.base}/approvals/rules/change`, {
            method: "POST",
            headers: REV61_HEADERS,
            body: JSON.stringify({ ref: { source: "rule", id: "rule_1" }, decision: "block" }),
          })
        ).status,
        status,
      );
      assert.equal(
        (await fetch(`${app.base}/approvals/rules/change`, { headers: REV61_HEADERS })).status,
        404,
        "the change route is POST only",
      );
      assert.equal(
        (
          await fetch(`${app.base}/device/capabilities`, {
            method: "POST",
            headers: REV61_HEADERS,
            body: JSON.stringify({ accepts: ["approvals:settings"] }),
          })
        ).status,
        wired ? 200 : 404,
      );
    } finally {
      await app.close();
    }
  }
  assert.deepEqual(seen, [
    ["mode"],
    ["setMode", { mode: "never" }],
    ["picker"],
    ["change", { ref: { source: "rule", id: "rule_1" }, decision: "block" }],
  ]);
});

test("revision 61 settings-change and suggestion routes need their opt-ins and reach the Bot's own services", async () => {
  const seen: unknown[][] = [];
  const BOT = "bot:00000000-0000-4000-8000-000000000061";
  const sessions = (wired: boolean) =>
    ({
      ...recordingBotSessions([], { routines: false, presets: false, connections: false }),
      ...(wired
        ? {
            supportsSettingsChanges: true,
            supportsSuggestions: true,
            respondSettingsChange: async (...args: unknown[]) => {
              seen.push(["settings", ...args]);
              return { changeId: "change-1", status: "applied" };
            },
            respondSkillProposal: async (...args: unknown[]) => {
              seen.push(["skill", ...args]);
              return { proposalId: "p", status: "added" };
            },
            respondLesson: async (...args: unknown[]) => {
              seen.push(["lesson", ...args]);
              return { lessonId: "l", status: "active" };
            },
            removeLesson: async (...args: unknown[]) => {
              seen.push(["lesson-remove", ...args]);
              return { lessonId: "l", status: "retired" };
            },
            undoLearning: async (...args: unknown[]) => {
              seen.push(["undo", ...args]);
              return { changeId: "c", undone: true };
            },
          }
        : {}),
    }) as unknown as NonNullable<
      import("./aiden-remote-router.js").AidenRemoteRouterDependencies["botSessions"]
    >;
  const post = (base: string, path: string, body: unknown) =>
    fetch(`${base}${path}`, { method: "POST", headers: REV61_HEADERS, body: JSON.stringify(body) });
  for (const [caps, wired, status] of [
    [
      ["server:read", "bot:read", "bot:write", "bot:settings-changes", "bot:suggestions"],
      true,
      200,
    ],
    [["server:read", "bot:read", "bot:write"], true, 403],
    [["server:read", "bot:write", "bot:settings-changes", "bot:suggestions"], true, 403],
    [
      ["server:read", "bot:read", "bot:write", "bot:settings-changes", "bot:suggestions"],
      false,
      404,
    ],
  ] as const) {
    const app = await fixture({
      capabilities: [...caps],
      acceptsBotCapabilities: true,
      botSessions: sessions(wired),
    });
    try {
      const server = await (await fetch(`${app.base}/server`, { headers: REV61_HEADERS })).json();
      for (const name of ["bot:settings-changes", "bot:suggestions"])
        assert.equal(server.serverCapabilities.includes(name), wired, name);
      assert.equal(
        server.serverCapabilities.includes("bot:templates"),
        false,
        "templates need their own port",
      );
      assert.equal(
        (
          await post(app.base, `/bots/${BOT}/settings-changes/change-1/respond`, {
            decision: "apply",
          })
        ).status,
        status,
      );
      assert.equal(
        (await post(app.base, `/bots/${BOT}/skill-proposals/p-1/respond`, { decision: "add" }))
          .status,
        status,
      );
      assert.equal(
        (await post(app.base, `/bots/${BOT}/lessons/l-1/respond`, { decision: "keep" })).status,
        status,
      );
      assert.equal((await post(app.base, `/bots/${BOT}/lessons/l-1/remove`, {})).status, status);
      assert.equal((await post(app.base, `/bots/${BOT}/learning/c-1/undo`, {})).status, status);
      assert.equal(
        (
          await fetch(`${app.base}/device/capabilities`, {
            method: "POST",
            headers: REV61_HEADERS,
            body: JSON.stringify({ accepts: ["bot:suggestions"] }),
          })
        ).status,
        wired ? 200 : 404,
      );
    } finally {
      await app.close();
    }
  }
  assert.deepEqual(seen, [
    ["settings", BOT, "change-1", { decision: "apply" }],
    ["skill", BOT, "p-1", { decision: "add" }],
    ["lesson", BOT, "l-1", { decision: "keep" }],
    ["lesson-remove", BOT, "l-1", {}],
    ["undo", BOT, "c-1", {}],
  ]);
});

test("revision 61 templates: holders read versions, name the version on create, and create with one field", async () => {
  const introduced: string[] = [];
  const created: unknown[][] = [];
  const botSessions = {
    ...recordingBotSessions([], { routines: false, presets: true, connections: false }),
    supportsTemplates: true,
    templates: async () => ({ presets: [{ id: "chief", version: 3 }] }),
    createFromPreset: async (...args: unknown[]) => {
      created.push(args);
      return { botId: "bot-1", created: false, bot: { id: "bot-1" } };
    },
    introduceCreated: (botId: string) => {
      introduced.push(botId);
    },
  } as unknown as NonNullable<
    import("./aiden-remote-router.js").AidenRemoteRouterDependencies["botSessions"]
  >;
  for (const holder of [true, false]) {
    const app = await fixture({
      capabilities: [
        "server:read",
        "bot:read",
        "bot:write",
        ...(holder ? ["bot:templates" as const] : []),
      ],
      acceptsBotCapabilities: true,
      botSessions,
    });
    try {
      const presets = await (
        await fetch(`${app.base}/bot-presets`, { headers: REV61_HEADERS })
      ).json();
      assert.deepEqual(
        presets,
        holder ? { presets: [{ id: "chief", version: 3 }] } : { presets: [] },
      );
      await fetch(`${app.base}/bots/from-preset`, {
        method: "POST",
        headers: { ...REV61_HEADERS, "idempotency-key": "template-key-0000000061" },
        body: JSON.stringify({ presetId: "chief", version: 3 }),
      });
      // The shared fixture's one-field body, decoded by the real parser the Bot service uses.
      const oneField = JSON.parse(
        readFileSync(
          new URL(
            "../../protocol/aiden-remote/v1/fixtures/bot-ux-revision-61.json",
            import.meta.url,
          ),
          "utf8",
        ),
      ).requests.oneFieldCreate;
      const response = await fetch(`${app.base}/bots`, {
        method: "POST",
        headers: { ...REV61_HEADERS, "idempotency-key": "one-field-key-000000061" },
        body: JSON.stringify(oneField),
      });
      if (!holder) {
        // Without the opt-in, the earlier rule stands: purpose and instructions are required.
        assert.equal(response.status, 400);
        const before = app.createBodies.length;
        const full = await fetch(`${app.base}/bots`, {
          method: "POST",
          headers: { ...REV61_HEADERS, "idempotency-key": "full-create-key-0000061" },
          body: JSON.stringify({
            ...oneField,
            purpose: "Plans my week",
            instructions: "Help me plan.",
          }),
        });
        assert.equal(full.status, 201, "a complete request still creates the Bot");
        assert.equal(app.createBodies.length, before + 1);
        continue;
      }
      assert.equal(response.status, 201);
      const parsed = parseAidenRemoteBotCreateRequest(
        app.createBodies[app.createBodies.length - 1],
      );
      assert.equal(parsed.purpose, "");
      assert.equal(
        parsed.instructions,
        BOT_STARTER_INSTRUCTIONS,
        "no instructions start the Bot from the starter text",
      );
    } finally {
      await app.close();
    }
  }
  assert.deepEqual(
    created.map((args) => args[3]),
    [{ templates: true }, { templates: false }],
  );
  assert.deepEqual(introduced, ["bot-1"], "only a holder's one-field Bot introduces itself, once");
});

test("revision 65 advertises stream:snapshot-reasons only when streams are wired and gates snapshot reason on the negotiated device capability", async () => {
  const unwired = await fixture({
    capabilities: ["server:read", "chat:read"],
    acceptsProgressCapabilities: true,
    streamsAvailable: false,
  });
  try {
    const server = await (await fetch(`${unwired.base}/server`, { headers: REV61_HEADERS })).json();
    assert.equal(server.serverCapabilities.includes("stream:snapshot-reasons"), false);
    const upgrade = await fetch(`${unwired.base}/device/capabilities`, {
      method: "POST",
      headers: REV61_HEADERS,
      body: JSON.stringify({ accepts: ["stream:snapshot-reasons"] }),
    });
    assert.equal(upgrade.status, 404);
  } finally {
    await unwired.close();
  }

  const streamService = new AidenRemoteStreamService({
    now: () => 1_000,
    cancel: () => true,
    approve: () => true,
  });
  const owner = streamService.create(
    "device-authorized-12345678",
    "stream-gap",
    "chat-1",
    "turn-gap",
  );
  for (let index = 0; index < 2_052; index++) {
    owner.owner.send("chat:delta", { delta: `t${index}` });
    owner.owner.send("chat:reasoning-delta", { delta: `r${index}` });
  }
  owner.owner.send("chat:delta", { reset: true, delta: "replacement" });
  owner.owner.send("chat:done", { chat: { messages: [{ id: "assistant-1", role: "assistant" }] } });

  const app = await fixture({
    capabilities: ["server:read", "chat:read"],
    acceptsProgressCapabilities: true,
  });
  try {
    const server = await (await fetch(`${app.base}/server`, { headers: REV61_HEADERS })).json();
    assert.equal(server.serverCapabilities.includes("stream:snapshot-reasons"), true);
    const upgrade = await fetch(`${app.base}/device/capabilities`, {
      method: "POST",
      headers: REV61_HEADERS,
      body: JSON.stringify({ accepts: ["stream:snapshot-reasons"] }),
    });
    assert.equal(upgrade.status, 200);
    const upgradedBody = await upgrade.json();
    assert.equal(upgradedBody.capabilities.includes("stream:snapshot-reasons"), true);
  } finally {
    await app.close();
  }

  // Verify end-to-end HTTP SSE framing with a real AidenRemoteStreamService for both legacy and upgraded devices.
  for (const negotiated of [false, true] as const) {
    const serverApp = await fixture({
      capabilities: negotiated
        ? ["server:read", "chat:read", "stream:snapshot-reasons"]
        : ["server:read", "chat:read"],
      streamsOverride: streamService,
    });
    try {
      const response = await fetch(`${serverApp.base}/streams/stream-gap/events?after=1`, {
        headers: REV61_HEADERS,
      });
      assert.equal(response.status, 200);
      const body = await response.text();
      const events = body
        .split("\n\n")
        .filter((chunk) => chunk.startsWith("id: "))
        .map((chunk) => parseAidenRemoteStreamEvent(JSON.parse(/^data: (.*)$/mu.exec(chunk)![1]!)))
        .filter((event): event is NonNullable<typeof event> => event !== null);
      const snapshots = events.filter((event) => event.type === "snapshot");
      assert.equal(
        snapshots.length,
        2,
        "synthetic gap snapshot + retained provider reset snapshot",
      );
      if (negotiated) {
        assert.equal(snapshots[0]!.payload.reason, "gap");
        assert.equal(snapshots[1]!.payload.reason, "reset");
      } else {
        assert.equal("reason" in snapshots[0]!.payload, false);
        assert.equal("reason" in snapshots[1]!.payload, false);
      }
      assert.equal(events[events.length - 1]!.type, "done");
    } finally {
      await serverApp.close();
    }
  }
});

test("revision 67: a device pages back through a Bot's chat and takes back a queued message, each only with the grants the session needs", async () => {
  const headers = { authorization: `Bearer ${"a".repeat(43)}`, "aiden-protocol-version": "1" };
  const seen: string[] = [];
  const sessions = () =>
    ({
      ...(recordingRevision27Sessions(seen, { memory: false, proactive: false }) as Record<
        string,
        unknown
      >),
      supportsActivity: true,
      olderEntries: async (
        botId: string,
        query: { before: string; limit?: number },
        options: { activity?: boolean; peers?: boolean } = {},
      ) => {
        seen.push(
          `older:${botId}:${query.before}:${query.limit ?? "default"}:${options.activity === true}`,
        );
        return { botId, epoch: "epoch_1", entries: [], hasOlder: false };
      },
      withdrawQueued: async (
        deviceId: string,
        botId: string,
        submissionId: string,
        key: string,
        body: unknown,
      ) => {
        seen.push(
          `withdraw:${deviceId.slice(-8)}:${botId}:${submissionId}:${key}:${JSON.stringify(body)}`,
        );
        return { submissionId, outcome: "withdrawn" };
      },
    }) as unknown as import("./aiden-remote-router.js").AidenRemoteRouterDependencies["botSessions"];
  const withdraw = (base: string, key = "withdraw-key-00000001") =>
    fetch(`${base}/bots/bot-1/queued/42/withdraw`, {
      method: "POST",
      headers: { ...headers, "content-type": "application/json", "idempotency-key": key },
      body: "{}",
    });

  const holder = await fixture({
    capabilities: [
      "server:read",
      "bot:read",
      "bot:write",
      "chat:read",
      "chat:write",
      "bot:activity",
    ],
    acceptsBotCapabilities: true,
    deviceType: "mac",
    chatActivity: true,
    botSessions: sessions(),
  });
  try {
    assert.equal(
      (
        await fetch(`${holder.base}/bots/bot-1/session/entries?before=entry_9&limit=25`, {
          headers,
        })
      ).status,
      200,
    );
    assert.equal(
      (await fetch(`${holder.base}/bots/bot-1/session/entries?before=entry_9`, { headers })).status,
      200,
    );
    for (const query of [
      "",
      "?limit=25",
      "?before=entry_9&limit=0",
      "?before=entry_9&limit=201",
      "?before=a/b",
      "?before=entry_9&x=1",
    ]) {
      assert.equal(
        (await fetch(`${holder.base}/bots/bot-1/session/entries${query}`, { headers })).status,
        400,
        query,
      );
    }
    const receipt = await withdraw(holder.base);
    assert.equal(receipt.status, 200);
    assert.deepEqual(await receipt.json(), { submissionId: "42", outcome: "withdrawn" });
    const keyless = await fetch(`${holder.base}/bots/bot-1/queued/42/withdraw`, {
      method: "POST",
      headers: { ...headers, "content-type": "application/json" },
      body: "{}",
    });
    assert.equal(keyless.status, 400);
  } finally {
    await holder.close();
  }

  // Without bot:activity the queue is never shown, so nothing in it can be taken back; without chat:read the transcript stays closed.
  const reader = await fixture({
    capabilities: ["server:read", "bot:read", "bot:write", "chat:write"],
    acceptsBotCapabilities: true,
    deviceType: "mac",
    chatActivity: true,
    botSessions: sessions(),
  });
  try {
    assert.equal(
      (await fetch(`${reader.base}/bots/bot-1/session/entries?before=entry_9`, { headers })).status,
      403,
    );
    assert.equal((await withdraw(reader.base)).status, 403);
  } finally {
    await reader.close();
  }
  assert.deepEqual(seen, [
    "older:bot-1:entry_9:25:true",
    "older:bot-1:entry_9:default:true",
    "withdraw:12345678:bot-1:42:withdraw-key-00000001:{}",
  ]);
});

test("revision 68: only a device holding bot:needs-you reads needsYou on its Bot list, and only where the host wires it", async () => {
  const headers = { authorization: `Bearer ${"a".repeat(43)}`, "aiden-protocol-version": "1" };
  const negotiate = {
    method: "POST",
    headers: { ...headers, "content-type": "application/json" },
    body: JSON.stringify({ accepts: ["bot:needs-you"] }),
  };
  const asked: string[][] = [];
  const waiting = async (botIds: readonly string[]) => {
    asked.push([...botIds]);
    return new Set(["bot-1"]);
  };
  for (const [label, capabilities, wired, expected] of [
    ["holder", ["server:read", "bot:read", "bot:needs-you"], true, true],
    ["older phone", ["server:read", "bot:read"], true, undefined],
    ["unwired host", ["server:read", "bot:read", "bot:needs-you"], false, undefined],
  ] as Array<[string, AidenRemoteCapability[], boolean, true | undefined]>) {
    const app = await fixture({
      capabilities,
      acceptsBotCapabilities: true,
      deviceType: "android",
      ...(wired ? { botNeedsYou: waiting } : {}),
    });
    try {
      const server = await (await fetch(`${app.base}/server`, { headers })).json();
      assert.equal(server.serverCapabilities.includes("bot:needs-you"), wired, label);
      assert.equal(
        (await fetch(`${app.base}/device/capabilities`, negotiate)).status,
        wired ? 200 : 404,
        label,
      );
      const list = await (await fetch(`${app.base}/bots`, { headers })).json();
      assert.equal(list.bots[0].needsYou, expected, label);
      // What the device reads still passes the shared parser.
      parseAidenRemoteBotList(list);
    } finally {
      await app.close();
    }
  }
  assert.deepEqual(asked, [["bot-1"]], "only the holder's list asks which Bots wait");

  // A failed read lists the Bots without the signal instead of failing the list.
  const app = await fixture({
    capabilities: ["server:read", "bot:read", "bot:needs-you"],
    acceptsBotCapabilities: true,
    deviceType: "iphone",
    botNeedsYou: async () => {
      throw new Error("projection unavailable");
    },
  });
  try {
    const response = await fetch(`${app.base}/bots`, { headers });
    assert.equal(response.status, 200);
    assert.equal((await response.json()).bots[0].needsYou, undefined);
  } finally {
    await app.close();
  }
});

test("revision 71: Bot recency reaches only bot:last-active holders, and only where the host wires it", async () => {
  const headers = { authorization: `Bearer ${"a".repeat(43)}`, "aiden-protocol-version": "1" };
  const asked: string[][] = [];
  const recency = async (botIds: readonly string[]) => {
    asked.push([...botIds]);
    return new Map([
      [
        "bot-1",
        { lastActiveAt: Date.parse("2026-08-18T18:44:00.000Z"), lastTurnEnd: "failed" as const },
      ],
    ]);
  };
  for (const [label, capabilities, wired, expected] of [
    ["holder", ["server:read", "bot:read", "bot:last-active"], true, "2026-08-18T18:44:00.000Z"],
    ["older phone", ["server:read", "bot:read"], true, undefined],
    ["unwired host", ["server:read", "bot:read", "bot:last-active"], false, undefined],
  ] as Array<[string, AidenRemoteCapability[], boolean, string | undefined]>) {
    const app = await fixture({
      capabilities,
      acceptsBotCapabilities: true,
      deviceType: "iphone",
      ...(wired ? { botRecency: recency } : {}),
    });
    try {
      const server = await (await fetch(`${app.base}/server`, { headers })).json();
      assert.equal(server.serverCapabilities.includes("bot:last-active"), wired, label);
      const negotiated = await fetch(`${app.base}/device/capabilities`, {
        method: "POST",
        headers: { ...headers, "content-type": "application/json" },
        body: JSON.stringify({ accepts: ["bot:last-active"] }),
      });
      assert.equal(negotiated.status, wired ? 200 : 404, label);
      const list = parseAidenRemoteBotList(
        await (await fetch(`${app.base}/bots`, { headers })).json(),
      );
      assert.equal(list.bots[0]!.lastActiveAt, expected, label);
      assert.equal(list.bots[0]!.lastTurnEnd, expected ? "failed" : undefined, label);
    } finally {
      await app.close();
    }
  }
  assert.deepEqual(asked, [["bot-1"]], "only the holder's list reads recency");

  // A failed read lists the Bots without recency instead of failing the list.
  const app = await fixture({
    capabilities: ["server:read", "bot:read", "bot:last-active"],
    acceptsBotCapabilities: true,
    botRecency: async () => {
      throw new Error("transcript unavailable");
    },
  });
  try {
    const response = await fetch(`${app.base}/bots`, { headers });
    assert.equal(response.status, 200);
    assert.equal((await response.json()).bots[0].lastActiveAt, undefined);
  } finally {
    await app.close();
  }
});

test("GET /bots shares cached Bot live summaries across needsYou and recency: 1 cold read per Bot, 0 warm 304/200 reads, immediate refresh on invalidation and deletion", async () => {
  const botCount = 40;
  let bots = Array.from({ length: botCount }, (_, index) => ({
    id: `bot-${String(index).padStart(2, "0")}`,
    name: `Bot ${index}`,
    purpose: `Assistant ${index}`,
    avatar: { semantic: { version: 1 as const, shape: "orb" as const, color: "rose" as const } },
    createdAt: "2026-08-01T00:00:00.000Z",
    updatedAt: "2026-08-18T12:00:00.000Z",
    revision: `rev-${index}`,
    health: "ready" as const,
    sessionState: "idle" as const,
  }));
  const liveState = new Map<
    string,
    {
      needsYou: boolean;
      updatedAt: number;
      lastReplyAt: number;
      lastTurnEnd?: "failed" | "stopped";
      preview: string;
    }
  >(
    bots.map((bot, index) => [
      bot.id,
      {
        needsYou: index % 10 === 0,
        updatedAt: Date.UTC(2026, 7, 18, 12, index, 0),
        lastReplyAt: Date.UTC(2026, 7, 18, 12, index, 0),
        ...(index === 0 ? { lastTurnEnd: "failed" as const } : {}),
        preview: `Summary ${index}`,
      },
    ]),
  );
  const summaryReads = new Map<string, number>();
  let totalSummaryReads = 0;
  const cache = createHostFeedBotSignalsCache({
    summary: async (botId) => {
      totalSummaryReads += 1;
      summaryReads.set(botId, (summaryReads.get(botId) ?? 0) + 1);
      // Simulate closed-Bot conversation read latency.
      await new Promise((resolve) => setTimeout(resolve, 2));
      const row = liveState.get(botId);
      if (!row) return undefined;
      return {
        state: { kind: "idle" } as BotSessionState,
        needsYou: row.needsYou,
        updatedAt: row.updatedAt,
        lastReplyAt: row.lastReplyAt,
        ...(row.lastTurnEnd ? { lastTurnEnd: row.lastTurnEnd } : {}),
        preview: row.preview,
      };
    },
  });

  const device = {
    id: "phone-1",
    name: "iPhone",
    type: "iphone" as const,
    capabilities: new Set<AidenRemoteCapability>([
      "server:read",
      "bot:read",
      "bot:needs-you",
      "bot:last-active",
    ]),
    acceptsBotCapabilities: true,
    acceptsProgressCapabilities: true,
    revoked: false,
  };
  const handler = createAidenRemoteRequestHandler({
    now: Date.now,
    log: () => {},
    devices: {
      authenticate: async () => device,
      getAuthenticatedDevice: async () => device,
      acquireDeviceAuthorization: () => () => {},
    } as unknown as AidenRemoteRouterDependencies["devices"],
    bots: {
      list: async () => ({ bots, maxBots: 256 }),
    } as unknown as NonNullable<AidenRemoteRouterDependencies["bots"]>,
    botNeedsYou: (botIds: readonly string[]) => cache.needsYou(botIds),
    botRecency: (botIds: readonly string[]) => cache.recency(botIds),
  } as unknown as AidenRemoteRouterDependencies);

  const server = createServer((req, res) => {
    void handler(req, res);
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const address = server.address();
  assert.ok(address && typeof address === "object");
  const base = `http://127.0.0.1:${address.port}/api/aiden/v1`;
  const headers = {
    authorization: `Bearer ${"a".repeat(43)}`,
    "aiden-protocol-version": "1",
  };
  try {
    // 1. Cold first poll: reads each closed Bot ONCE (shared across needsYou + recency).
    const cold = await fetch(`${base}/bots`, { headers });
    assert.equal(cold.status, 200);
    const rawEtag = cold.headers.get("etag");
    if (!rawEtag) throw new Error("GET /bots did not return an ETag");
    const etag: string = rawEtag;
    const coldBody = parseAidenRemoteBotList(await cold.json());
    assert.equal(coldBody.bots.length, botCount);
    assert.equal(coldBody.bots[0]!.needsYou, true);
    assert.equal(coldBody.bots[0]!.lastTurnEnd, "failed");
    assert.equal(coldBody.bots[1]!.needsYou, undefined);
    assert.equal(
      totalSummaryReads,
      botCount,
      "cold GET /bots reads live.summary once per Bot instead of needsYou + summary twice",
    );

    // 2. Repeated warm 304 (If-None-Match) and warm 200 polls execute 0 closed-Bot reads.
    for (let poll = 0; poll < 5; poll += 1) {
      const warm304: Response = await fetch(`${base}/bots`, {
        headers: { ...headers, "if-none-match": etag },
      });
      assert.equal(warm304.status, 304);
      const warm200: Response = await fetch(`${base}/bots`, { headers });
      assert.equal(warm200.status, 200);
      assert.equal(warm200.headers.get("etag"), etag);
    }
    assert.equal(
      totalSummaryReads,
      botCount,
      "warm 304 and 200 GET /bots polls open zero closed-Bot conversations",
    );

    // 3. Invalidation (bots:changed / bots:attention / handoff) updates only that Bot immediately.
    const nextAt = Date.UTC(2026, 7, 18, 18, 45, 0);
    liveState.set("bot-01", {
      needsYou: true,
      updatedAt: nextAt,
      lastReplyAt: nextAt,
      lastTurnEnd: "stopped",
      preview: "Waiting on handoff",
    });
    cache.invalidate("bot-01");
    const afterChange: Response = await fetch(`${base}/bots`, {
      headers: { ...headers, "if-none-match": etag },
    });
    assert.equal(afterChange.status, 200, "invalidated Bot produces a fresh ETag and 200 response");
    const afterChangeBody = parseAidenRemoteBotList(await afterChange.json());
    const updatedBot = afterChangeBody.bots.find((bot) => bot.id === "bot-01")!;
    assert.equal(updatedBot.needsYou, true);
    assert.equal(updatedBot.lastActiveAt, new Date(nextAt).toISOString());
    assert.equal(updatedBot.lastTurnEnd, "stopped");
    assert.equal(
      totalSummaryReads,
      botCount + 1,
      "only the invalidated Bot is re-read across all 40 Bots",
    );
    assert.equal(summaryReads.get("bot-01"), 2);
    assert.equal(summaryReads.get("bot-02"), 1);

    // 4. Bot deletion + invalidate evicts the deleted Bot with 0 reads of remaining Bots.
    bots = bots.filter((bot) => bot.id !== "bot-39");
    liveState.delete("bot-39");
    cache.invalidate("bot-39");
    const afterDelete = await fetch(`${base}/bots`, { headers });
    assert.equal(afterDelete.status, 200);
    const afterDeleteBody = parseAidenRemoteBotList(await afterDelete.json());
    assert.equal(afterDeleteBody.bots.length, botCount - 1);
    assert.equal(
      afterDeleteBody.bots.some((bot) => bot.id === "bot-39"),
      false,
    );
    assert.equal(
      totalSummaryReads,
      botCount + 1,
      "deleting a Bot causes zero re-reads of unchanged Bots",
    );
  } finally {
    server.close();
  }
});

test("revision 71: the session carries memory text only for a device holding both bot:cards and bot:memory-text", async () => {
  const headers = { authorization: `Bearer ${"a".repeat(43)}`, "aiden-protocol-version": "1" };
  const seen: Array<boolean | undefined> = [];
  const session = {
    session: async (_botId: string, options: { memoryText?: boolean }) => {
      seen.push(options.memoryText);
      return { botId: "bot-1", state: "idle", interrupted: false, entries: [], seq: 0 };
    },
  } as unknown as NonNullable<
    import("./aiden-remote-router.js").AidenRemoteRouterDependencies["botSessions"]
  >;
  for (const capabilities of [
    ["server:read", "bot:read", "chat:read", "bot:cards", "bot:memory-text"],
    ["server:read", "bot:read", "chat:read", "bot:cards"],
    ["server:read", "bot:read", "chat:read", "bot:memory-text"],
  ] as AidenRemoteCapability[][]) {
    const app = await fixture({ capabilities, acceptsBotCapabilities: true, botSessions: session });
    try {
      assert.equal((await fetch(`${app.base}/bots/bot-1/session`, { headers })).status, 200);
    } finally {
      await app.close();
    }
  }
  assert.deepEqual(seen, [true, false, false]);

  // A host without Bot sessions doesn't offer the opt-in.
  const unwired = await fixture({
    capabilities: ["server:read", "bot:read"],
    acceptsBotCapabilities: true,
  });
  try {
    const server = await (await fetch(`${unwired.base}/server`, { headers })).json();
    assert.equal(server.serverCapabilities.includes("bot:memory-text"), false);
    const negotiated = await fetch(`${unwired.base}/device/capabilities`, {
      method: "POST",
      headers: { ...headers, "content-type": "application/json" },
      body: JSON.stringify({ accepts: ["bot:memory-text"] }),
    });
    assert.equal(negotiated.status, 404);
  } finally {
    await unwired.close();
  }
});

test("revision 71: /server names its host, a desktop unless the host says it is a server", async () => {
  const headers = { authorization: `Bearer ${"a".repeat(43)}`, "aiden-protocol-version": "1" };
  for (const [options, expected] of [
    [{ hostOs: "darwin" as const }, { platform: "darwin", kind: "desktop" }],
    [
      { hostOs: "linux" as const, hostKind: "server" as const },
      { platform: "linux", kind: "server" },
    ],
    [{ hostOs: "win32" as const }, { platform: "other", kind: "desktop" }],
  ] as const) {
    const app = await fixture(options);
    try {
      const server = await (await fetch(`${app.base}/server`, { headers })).json();
      assert.deepEqual(parseAidenRemoteServerHost(server.host), expected);
    } finally {
      await app.close();
    }
  }
});

test("revision 71: spend by Bot comes from the ledger, lists only Bots the device can see, and needs bot:read", async () => {
  const { AidenRemoteSpendingService } = await import("./aiden-remote-spending.js");
  const { SpendingService } = await import("./spending-service.js");
  const headers = { authorization: `Bearer ${"a".repeat(43)}`, "aiden-protocol-version": "1" };
  const ledger = new SpendingService({
    persistence: { load: async () => undefined, save: async () => {} },
    // No chat limit and no Bot limit: the ledger still records what Bots spend.
    settings: async () => ({}),
    broadcast: () => {},
  });
  await ledger.record({ kind: "bot", id: "bot-1" }, 1.25);
  await ledger.record({ kind: "bot", id: "bot-removed" }, 4);
  await ledger.record({ kind: "chat", id: "chat-1" }, 9);
  const spending = new AidenRemoteSpendingService({ spending: ledger, requireBot: async () => {} });
  const app = await fixture({
    capabilities: ["server:read", "bot:read"],
    acceptsBotCapabilities: true,
    spending,
  });
  try {
    const response = await fetch(`${app.base}/spending/bots?period=current`, { headers });
    assert.equal(response.status, 200);
    const list = parseAidenRemoteBotSpendingList(await response.json());
    assert.deepEqual(
      list.bots.map(({ botId, spentUsd, limitUsd }) => ({ botId, spentUsd, limitUsd })),
      [{ botId: "bot-1", spentUsd: 1.25, limitUsd: null }],
    );
    assert.equal(list.periodStart, list.bots[0]!.periodStart);
    assert.ok(Date.parse(list.bots[0]!.periodEnd) > Date.parse(list.bots[0]!.periodStart));
    // Without a query the current period is meant; any other period is refused.
    assert.equal((await fetch(`${app.base}/spending/bots`, { headers })).status, 200);
    assert.equal((await fetch(`${app.base}/spending/bots?period=last`, { headers })).status, 400);
    assert.equal(
      (await fetch(`${app.base}/spending/bots?period=current&period=current`, { headers })).status,
      400,
    );
  } finally {
    await app.close();
  }

  const noBotRead = await fixture({ capabilities: ["server:read", "chat:read"], spending });
  try {
    assert.equal(
      (await fetch(`${noBotRead.base}/spending/bots?period=current`, { headers })).status,
      403,
    );
  } finally {
    await noBotRead.close();
  }

  // A ledger that can't list Bots (or no spending service at all) has no route.
  const older = new AidenRemoteSpendingService({
    spending: { status: ledger.status.bind(ledger), allowMoreIf: ledger.allowMoreIf.bind(ledger) },
    requireBot: async () => {},
  });
  for (const options of [{ spending: older }, {}]) {
    const unwired = await fixture({
      capabilities: ["server:read", "bot:read"],
      acceptsBotCapabilities: true,
      ...options,
    });
    try {
      assert.equal(
        (await fetch(`${unwired.base}/spending/bots?period=current`, { headers })).status,
        404,
      );
    } finally {
      await unwired.close();
    }
  }
});

test("revision 71: keep-awake reads with schedule:read and changes only with schedule:write, If-Match and foreground confirmation", async () => {
  const { AidenRemoteScheduleService } = await import("./aiden-remote-schedules.js");
  const headers = { authorization: `Bearer ${"a".repeat(43)}`, "aiden-protocol-version": "1" };
  let settings = {
    enabled: true,
    defaultMode: "llm",
    defaultPermission: "read-only",
    defaultMcpEnabled: false,
    defaultNotify: true,
    defaultTimezone: "UTC",
    keepAwakeWhileWorking: false,
  } as Record<string, unknown>;
  const writes: unknown[] = [];
  const application = {
    settings: async () => ({ value: settings }),
    updateSettings: async (
      revision: string,
      patch: Record<string, unknown>,
      options: { revisionOf: (value: never) => string },
    ) => {
      if (revision !== options.revisionOf(settings as never)) {
        throw new AidenRemoteServiceError("revision_conflict", "The settings changed.", 409);
      }
      writes.push(patch);
      settings = { ...settings, ...patch };
      return { value: settings };
    },
  };
  // The real controller, with one run in progress: it holds exactly while the switch is on.
  const { KeepAwakeController } = await import("./keep-awake/keep-awake-core.js");
  const controller = new KeepAwakeController<number, number>({
    blocker: { start: () => 1, stop: () => undefined },
    clock: { now: () => 0, setTimeout: () => 0, clearTimeout: () => undefined },
    idleSeconds: () => 0,
    enabled: false,
  });
  controller.addInput({ read: () => ({ reasons: [{ kind: "chat", id: "chat_1" }] }) });
  const makeService = (supported: boolean) =>
    new AidenRemoteScheduleService({
      application: application as never,
      models: {} as never,
      keepAwake: {
        supported,
        holding: () => controller.status().holding,
        apply: (enabled: boolean) => controller.setEnabled(enabled),
      },
    } as never);
  const keepAwakeOf = (service: InstanceType<typeof AidenRemoteScheduleService>) => ({
    supportsKeepAwake: service.supportsKeepAwake,
    keepAwake: () => service.keepAwake(),
    updateKeepAwake: (revision: string, body: unknown) => service.updateKeepAwake(revision, body),
  });
  const patch = (base: string, revision: string | undefined, body: unknown) =>
    fetch(`${base}/server/keep-awake`, {
      method: "PATCH",
      headers: {
        ...headers,
        "content-type": "application/json",
        ...(revision ? { "if-match": revision } : {}),
      },
      body: JSON.stringify(body),
    });

  const app = await fixture({
    capabilities: ["server:read", "schedule:read", "schedule:write"],
    keepAwake: keepAwakeOf(makeService(true)),
  });
  try {
    const read = parseAidenRemoteKeepAwakeStatus(
      await (await fetch(`${app.base}/server/keep-awake`, { headers })).json(),
    );
    assert.deepEqual([read.supported, read.enabled, read.active], [true, false, false]);

    assert.equal(
      (await patch(app.base, read.revision, { enabled: true })).status,
      409,
      "no foreground confirmation",
    );
    assert.equal(
      (await patch(app.base, read.revision, { enabled: "yes", confirmedForeground: true })).status,
      400,
    );
    assert.equal(
      (
        await patch(app.base, read.revision, {
          enabled: true,
          confirmedForeground: true,
          defaultNotify: false,
        })
      ).status,
      409,
      "only this one setting",
    );
    assert.equal(
      (await patch(app.base, undefined, { enabled: true, confirmedForeground: true })).status,
      400,
      "If-Match is required",
    );
    assert.deepEqual(writes, []);

    const turnedOn = await patch(app.base, read.revision, {
      enabled: true,
      confirmedForeground: true,
    });
    assert.equal(turnedOn.status, 200);
    const on = parseAidenRemoteKeepAwakeStatus(await turnedOn.json());
    assert.equal(on.enabled, true);
    assert.equal(
      on.active,
      true,
      "the answer shows the hold the switch starts, not the state before it",
    );
    assert.notEqual(on.revision, read.revision);
    assert.deepEqual(
      writes,
      [{ keepAwakeWhileWorking: true }],
      "nothing else in the settings changes",
    );
    // The old revision is stale now.
    assert.equal(
      (await patch(app.base, read.revision, { enabled: false, confirmedForeground: true })).status,
      409,
    );
    const off = parseAidenRemoteKeepAwakeStatus(
      await (
        await patch(app.base, on.revision, { enabled: false, confirmedForeground: true })
      ).json(),
    );
    assert.deepEqual(
      [off.enabled, off.active],
      [false, false],
      "turning it off during a run lets go at once",
    );
  } finally {
    await app.close();
  }

  const readOnly = await fixture({
    capabilities: ["server:read", "schedule:read"],
    keepAwake: keepAwakeOf(makeService(true)),
  });
  try {
    assert.equal((await fetch(`${readOnly.base}/server/keep-awake`, { headers })).status, 200);
    assert.equal(
      (await patch(readOnly.base, "ka_any", { enabled: false, confirmedForeground: true })).status,
      403,
    );
  } finally {
    await readOnly.close();
  }

  // A host that can't stay awake says so, and refuses to turn it on.
  const unsupported = await fixture({
    capabilities: ["server:read", "schedule:read", "schedule:write"],
    keepAwake: keepAwakeOf(makeService(false)),
  });
  try {
    const read = parseAidenRemoteKeepAwakeStatus(
      await (await fetch(`${unsupported.base}/server/keep-awake`, { headers })).json(),
    );
    assert.deepEqual([read.supported, read.enabled, read.active], [false, false, undefined]);
    assert.equal(
      (await patch(unsupported.base, read.revision, { enabled: true, confirmedForeground: true }))
        .status,
      400,
    );
  } finally {
    await unsupported.close();
  }

  // The headless server wires no keep-awake: both methods are missing.
  const headless = await fixture({
    capabilities: ["server:read", "schedule:read", "schedule:write"],
  });
  try {
    assert.equal((await fetch(`${headless.base}/server/keep-awake`, { headers })).status, 404);
    assert.equal(
      (await patch(headless.base, "ka_any", { enabled: true, confirmedForeground: true })).status,
      404,
    );
  } finally {
    await headless.close();
  }
  controller.dispose();
});

test("revision 71: a workspace's saved pages list by name and open as sandboxed snapshots, never by path", async () => {
  const { AidenRemoteWorkspaceArtifactService } =
    await import("./aiden-remote-workspace-artifacts.js");
  const headers = { authorization: `Bearer ${"a".repeat(43)}`, "aiden-protocol-version": "1" };
  const page = (
    id: string,
    title: string,
    updatedAt: number,
    extra: Record<string, unknown> = {},
  ) => ({
    artifact: {
      version: 1,
      id,
      workspaceId: "workspace-1",
      visual: {
        version: 1,
        id,
        title,
        markup: "<Visual />",
        dataJson: '{"label":"Static"}',
        ...extra,
      },
      sources: [{ name: "metrics" }],
      actions: [],
      refresh: { mode: "manual" },
      updatedAt,
    },
    snapshot: {
      revision: 1,
      refreshedAt: updatedAt,
      sources: { metrics: { dataJson: '{"count":3}' } },
    },
    digest: "digest",
  });
  const { MAX_HTML_ARTIFACT_TITLE_CHARS } = await import("../../renderer/shared/generative-ui.js");
  const longTitle =
    "Quarterly revenue by region ".repeat(10).slice(0, MAX_HTML_ARTIFACT_TITLE_CHARS - 1) + "é";
  const listed: string[] = [];
  const rendered: Array<{ source: unknown; appearance: unknown }> = [];
  const views = [
    page("artifact_fixture_01", "Weekly metrics", Date.parse("2026-08-18T18:20:00.000Z")),
    page("artifact_fixture_02", "Release checklist", Date.parse("2026-08-19T14:00:00.000Z")),
    page("artifact/../escape", "Unsafe id", Date.parse("2026-08-20T00:00:00.000Z")),
    // The longest title the desktop accepts for a saved page still reaches the phone.
    page("artifact_fixture_03", longTitle, Date.parse("2026-08-17T09:00:00.000Z")),
  ];
  const service = (render: boolean) =>
    new AidenRemoteWorkspaceArtifactService({
      list: async (workspaceId) => {
        listed.push(workspaceId);
        return views as never;
      },
      ...(render
        ? {
            render: async (source, appearance) => {
              rendered.push({ source, appearance });
              return `<!DOCTYPE html><title>${source.title}</title>${"<p>page</p>".repeat(400)}`;
            },
          }
        : {}),
    });
  const app = await fixture({
    capabilities: ["server:read", "workspace:read"],
    workspaceArtifacts: service(true),
  });
  try {
    const response = await fetch(`${app.base}/workspaces/workspace-1/artifacts`, { headers });
    assert.equal(response.status, 200);
    const body = await response.json();
    const list = parseAidenRemoteWorkspaceArtifactList(body);
    assert.deepEqual(list.artifacts, [
      {
        id: "artifact_fixture_02",
        title: "Release checklist",
        kind: "page",
        updatedAt: "2026-08-19T14:00:00.000Z",
      },
      {
        id: "artifact_fixture_01",
        title: "Weekly metrics",
        kind: "page",
        updatedAt: "2026-08-18T18:20:00.000Z",
      },
      {
        id: "artifact_fixture_03",
        title: longTitle,
        kind: "page",
        updatedAt: "2026-08-17T09:00:00.000Z",
      },
    ]);
    assert.equal(
      JSON.stringify(body).includes("markup"),
      false,
      "only the summary leaves the host",
    );

    const document = await fetch(
      `${app.base}/workspaces/workspace-1/artifacts/artifact_fixture_01/document?scheme=dark`,
      {
        headers: { ...headers, "accept-encoding": "identity" },
      },
    );
    assert.equal(document.status, 200);
    assert.match(document.headers.get("content-type") ?? "", /^text\/html/u);
    assert.equal(document.headers.get("content-security-policy"), VISUAL_VIEWER_CSP);
    const etag = document.headers.get("etag");
    assert.ok(etag);
    assert.match(await document.text(), /<title>Weekly metrics<\/title>/u);
    // The page's last good data is bound in beside its static data; nothing is refreshed.
    const source = rendered[0]!.source as { kind: string; visual: { dataJson?: string } };
    assert.equal(source.kind, "ui");
    assert.deepEqual(JSON.parse(source.visual.dataJson!), {
      label: "Static",
      metrics: { count: 3 },
    });

    const again = await fetch(
      `${app.base}/workspaces/workspace-1/artifacts/artifact_fixture_01/document?scheme=dark`,
      {
        headers: { ...headers, "if-none-match": etag },
      },
    );
    assert.equal(again.status, 304);

    assert.equal(
      (
        await fetch(`${app.base}/workspaces/workspace-1/artifacts/artifact_fixture_03/document`, {
          headers,
        })
      ).status,
      200,
    );
    assert.equal(
      (
        await fetch(`${app.base}/workspaces/workspace-1/artifacts/artifact_missing/document`, {
          headers,
        })
      ).status,
      404,
    );
    assert.equal(
      (
        await fetch(
          `${app.base}/workspaces/workspace-1/artifacts/artifact_fixture_01/document?scheme=sepia`,
          { headers },
        )
      ).status,
      400,
    );
    // A workspace the device can't read names none of its pages.
    const before = listed.length;
    assert.equal(
      (await fetch(`${app.base}/workspaces/workspace-hidden/artifacts`, { headers })).status,
      404,
    );
    assert.equal(
      (
        await fetch(
          `${app.base}/workspaces/workspace-hidden/artifacts/artifact_fixture_01/document`,
          { headers },
        )
      ).status,
      404,
    );
    assert.equal(listed.length, before, "a hidden workspace's store is never read");
  } finally {
    await app.close();
  }

  const noRead = await fixture({
    capabilities: ["server:read"],
    workspaceArtifacts: service(true),
  });
  try {
    assert.equal(
      (await fetch(`${noRead.base}/workspaces/workspace-1/artifacts`, { headers })).status,
      403,
    );
  } finally {
    await noRead.close();
  }

  // Without a viewer the list stays but documents are missing; without the store neither route exists.
  const listOnly = await fixture({
    capabilities: ["server:read", "workspace:read"],
    workspaceArtifacts: service(false),
  });
  try {
    assert.equal(
      (await fetch(`${listOnly.base}/workspaces/workspace-1/artifacts`, { headers })).status,
      200,
    );
    assert.equal(
      (
        await fetch(
          `${listOnly.base}/workspaces/workspace-1/artifacts/artifact_fixture_01/document`,
          { headers },
        )
      ).status,
      404,
    );
  } finally {
    await listOnly.close();
  }
  const unwired = await fixture({ capabilities: ["server:read", "workspace:read"] });
  try {
    assert.equal(
      (await fetch(`${unwired.base}/workspaces/workspace-1/artifacts`, { headers })).status,
      404,
    );
  } finally {
    await unwired.close();
  }
});

test("live:voice is offered to phones while Live is wired, and a holder relays a call's audio, stills and events", async () => {
  const { AidenRemoteLiveVoiceService } = await import("./aiden-remote-live-voice.js");
  const headers = { authorization: `Bearer ${"a".repeat(43)}`, "aiden-protocol-version": "1" };
  const sent: { audio: number[]; frames: number[]; stopped: string[] } = {
    audio: [],
    frames: [],
    stopped: [],
  };
  const timer: { tick: (() => void) | null } = { tick: null };
  const live = new AidenRemoteLiveVoiceService({
    enabled: () => true,
    credential: async () => ({ apiKey: "local-test-key" }),
    camera: () => true,
    createProtocol: ({ onEvent }) => ({
      start: async () => onEvent({ type: "ready" }),
      sendAudio: (pcm: Uint8Array) => {
        sent.audio.push(pcm.byteLength);
      },
      sendJpeg: (jpeg: Uint8Array) => {
        sent.frames.push(jpeg.byteLength);
        return "sent" as const;
      },
      stop: (reason = "user") => {
        sent.stopped.push(reason);
      },
    }),
    scheduler: {
      every: (_ms, callback) => {
        timer.tick = callback;
        return () => {
          timer.tick = null;
        };
      },
    },
  });
  const negotiate = {
    method: "POST",
    headers: { ...headers, "content-type": "application/json" },
    body: JSON.stringify({ accepts: ["live:voice"] }),
  };
  for (const [deviceType, wired, offered, negotiated] of [
    ["iphone", true, true, 200],
    ["android", true, true, 200],
    ["mac", true, false, 403],
    ["iphone", false, false, 404],
  ] as const) {
    const app = await fixture({
      capabilities: ["server:read", "chat:read"],
      acceptsProgressCapabilities: true,
      deviceType,
      ...(wired ? { liveVoice: live } : {}),
    });
    try {
      const server = await (await fetch(`${app.base}/server`, { headers })).json();
      assert.equal(
        server.serverCapabilities.includes("live:voice"),
        offered,
        `${deviceType} wired=${wired}`,
      );
      assert.equal(
        server.features.some((feature: string) => feature.includes("live")),
        false,
        "no feature token is spent on it",
      );
      const status = await fetch(`${app.base}/live`, { headers });
      assert.equal(status.status, wired ? 403 : 404, "the routes need the negotiated grant");
      assert.equal((await fetch(`${app.base}/device/capabilities`, negotiate)).status, negotiated);
    } finally {
      await app.close();
    }
  }

  const desktop = await fixture({
    capabilities: ["server:read", "live:voice"],
    deviceType: "mac",
    liveVoice: live,
  });
  try {
    const refused = await fetch(`${desktop.base}/live`, { headers });
    assert.equal(refused.status, 403);
    assert.equal((await refused.json()).error.code, "capability_denied");
  } finally {
    await desktop.close();
  }

  const phone = await fixture({
    capabilities: ["server:read", "live:voice"],
    deviceType: "iphone",
    liveVoice: live,
  });
  const json = { ...headers, "content-type": "application/json" };
  try {
    assert.deepEqual(await (await fetch(`${phone.base}/live`, { headers })).json(), {
      available: true,
      camera: true,
      maxDurationSeconds: 900,
    });
    const choosy = await fetch(`${phone.base}/live/sessions`, {
      method: "POST",
      headers: json,
      body: JSON.stringify({ model: "any" }),
    });
    assert.equal(choosy.status, 400, "a phone cannot pick the model or voice");
    const started = await fetch(`${phone.base}/live/sessions`, {
      method: "POST",
      headers: json,
      body: "{}",
    });
    assert.equal(started.status, 201);
    const session = parseAidenRemoteLiveVoiceStartResponse(await started.json());
    const at = (part = "") => `${phone.base}/live/sessions/${session.sessionId}${part}`;

    const wrongType = await fetch(at("/audio"), { method: "POST", headers: json, body: "{}" });
    assert.equal(wrongType.status, 415);
    const tooLong = await fetch(at("/audio"), {
      method: "POST",
      headers: { ...headers, "content-type": "application/octet-stream" },
      body: new Uint8Array(session.input.maxBytesPerPost + 1_280),
    });
    assert.equal(tooLong.status, 413);
    await new Promise((resolve) => setImmediate(resolve));
    const audio = await fetch(at("/audio"), {
      method: "POST",
      headers: { ...headers, "content-type": "application/octet-stream" },
      body: new Uint8Array(1_280 * 2),
    });
    assert.equal(audio.status, 204);
    timer.tick?.();
    timer.tick?.();
    assert.deepEqual(sent.audio, [1_280, 1_280], "the host paces whole chunks to the provider");

    const still = new Uint8Array([0xff, 0xd8, 1, 2, 3, 0xff, 0xd9]);
    const frame = await fetch(at("/frames"), {
      method: "POST",
      headers: { ...headers, "content-type": "image/jpeg" },
      body: still,
    });
    assert.equal(frame.status, 204);
    assert.deepEqual(sent.frames, [still.byteLength]);

    assert.equal((await fetch(at(), { method: "DELETE", headers })).status, 204);
    const events = await fetch(at("/events"), { headers });
    assert.equal(events.status, 200);
    assert.match(events.headers.get("content-type") ?? "", /^text\/event-stream/u);
    const frames = (await events.text())
      .split("\n\n")
      .map((block) =>
        block
          .split("\n")
          .find((line) => line.startsWith("data: "))
          ?.slice(6),
      )
      .filter((data): data is string => data !== undefined)
      .map((data) => parseAidenRemoteLiveVoiceEvent(JSON.parse(data)));
    assert.deepEqual(frames, [{ type: "ready" }, { type: "ended", reason: "user" }]);
    assert.deepEqual(sent.stopped, ["user"]);

    const gone = await fetch(at("/audio"), {
      method: "POST",
      headers: { ...headers, "content-type": "application/octet-stream" },
      body: new Uint8Array(1_280),
    });
    assert.equal(gone.status, 410, "an ended call takes no more audio");
    assert.equal((await gone.json()).error.code, "stream_gone");
  } finally {
    await phone.close();
    live.close();
  }
});

test("revision 74: inbox:events and runs:prompt-snapshot are phone-only opt-ins, enforce grants, and serve hints and prompt snapshots", async () => {
  const { AidenRemoteInboxHintService } = await import("./aiden-remote-inbox-hints.js");
  const { AidenRemoteHostRunService } = await import("./aiden-remote-host-runs.js");
  const { HostRunRegistry } = await import("./host-run-registry.js");
  const headers = {
    authorization: `Bearer ${"a".repeat(43)}`,
    "aiden-protocol-version": "1",
  };
  const jsonHeaders = { ...headers, "content-type": "application/json" };

  // 1. Advertisement and negotiation matrix for inbox:events and runs:prompt-snapshot.
  for (const [deviceType, wired, offered, negotiated] of [
    ["iphone", true, true, 200],
    ["android", true, true, 200],
    ["mac", true, false, 403],
    ["linux", true, false, 403],
    ["iphone", false, false, 404],
  ] as const) {
    const hints = wired
      ? new AidenRemoteInboxHintService({ heartbeatMs: 60_000, debounceMs: 10 })
      : undefined;
    const app = await fixture({
      capabilities: ["server:read", "chat:read"],
      acceptsProgressCapabilities: true,
      deviceType,
      ...(wired ? { inboxHints: hints, hostRuns: true } : {}),
    });
    try {
      const server = await (await fetch(`${app.base}/server`, { headers })).json();
      assert.equal(
        server.serverCapabilities.includes("inbox:events"),
        offered,
        `inbox:events ${deviceType} wired=${wired}`,
      );
      assert.equal(
        server.serverCapabilities.includes("runs:prompt-snapshot"),
        offered,
        `runs:prompt-snapshot ${deviceType} wired=${wired}`,
      );
      assert.equal(
        server.features.length <= 32,
        true,
        "never exceeds 32-token server.features ceiling",
      );
      assert.equal(
        server.features.some(
          (feature: string) => feature.includes("inbox") || feature.includes("prompt-snapshot"),
        ),
        false,
      );

      const negInbox = await fetch(`${app.base}/device/capabilities`, {
        method: "POST",
        headers: jsonHeaders,
        body: JSON.stringify({ accepts: ["inbox:events"] }),
      });
      assert.equal(
        negInbox.status,
        negotiated,
        `negotiate inbox:events ${deviceType} wired=${wired}`,
      );

      const negPrompt = await fetch(`${app.base}/device/capabilities`, {
        method: "POST",
        headers: jsonHeaders,
        body: JSON.stringify({ accepts: ["runs:prompt-snapshot"] }),
      });
      assert.equal(
        negPrompt.status,
        negotiated,
        `negotiate runs:prompt-snapshot ${deviceType} wired=${wired}`,
      );
    } finally {
      hints?.close();
      await app.close();
    }
  }

  // 2. GET /inbox/events: phone streams ready + capability-filtered hint; rejects query, desktop, missing grant, and unwired.
  const hints = new AidenRemoteInboxHintService({ heartbeatMs: 60_000, debounceMs: 10 });
  const phoneHintsApp = await fixture({
    capabilities: ["server:read", "chat:read", "inbox:events"],
    deviceType: "iphone",
    inboxHints: hints,
  });
  try {
    // Rejects query string.
    const withQuery = await fetch(`${phoneHintsApp.base}/inbox/events?after=1`, { headers });
    assert.equal(withQuery.status, 400);

    const controller = new AbortController();
    const res = await fetch(`${phoneHintsApp.base}/inbox/events`, {
      headers,
      signal: controller.signal,
    });
    assert.equal(res.status, 200);
    assert.match(res.headers.get("content-type") ?? "", /^text\/event-stream/u);
    const reader = res.body!.getReader();
    const decoder = new TextDecoder();
    let buffer = "";
    const readUntil = async (needle: string) => {
      while (!buffer.includes(needle)) {
        const { value, done } = await reader.read();
        if (done) break;
        buffer += decoder.decode(value, { stream: true });
      }
    };
    await readUntil('event: ready\ndata: {"protocolVersion":1,"type":"ready"}\n\n');
    // Notify bots (ungranted) + chats (granted): only chats arrives.
    hints.notify("bots");
    hints.notify("chats");
    await readUntil(
      'event: hint\ndata: {"protocolVersion":1,"type":"hint","domains":["chats"]}\n\n',
    );
    assert.equal(buffer.includes('"bots"'), false, "ungranted domain must not be leaked");
    controller.abort();
    await reader.cancel().catch(() => {});
  } finally {
    hints.close();
    await phoneHintsApp.close();
  }

  // Desktop holding inbox:events is still refused with 403.
  const desktopHints = new AidenRemoteInboxHintService({ heartbeatMs: 60_000, debounceMs: 10 });
  const desktopHintsApp = await fixture({
    capabilities: ["server:read", "chat:read", "inbox:events"],
    deviceType: "mac",
    inboxHints: desktopHints,
  });
  try {
    const res = await fetch(`${desktopHintsApp.base}/inbox/events`, { headers });
    assert.equal(res.status, 403);
    assert.equal((await res.json()).error.code, "capability_denied");
  } finally {
    desktopHints.close();
    await desktopHintsApp.close();
  }

  // Unwired inboxHints returns 404 for a phone holding inbox:events.
  const unwiredHintsApp = await fixture({
    capabilities: ["server:read", "chat:read", "inbox:events"],
    deviceType: "iphone",
  });
  try {
    const res = await fetch(`${unwiredHintsApp.base}/inbox/events`, { headers });
    assert.equal(res.status, 404);
  } finally {
    await unwiredHintsApp.close();
  }

  // 3. GET /chats/:id/runs/current/prompt: real HostRunRegistry + projection + full auth chain.
  const registry = new HostRunRegistry({ now: () => 1_000 });
  registry.begin({ runId: "run-snap-1", chatId: "chat-1", origin: "renderer" });
  registry.publish("run-snap-1", "chat:approval", {
    approvalId: "approval-snap-1",
    toolCallId: "tool-1",
    toolName: "run_command",
    summary: "Run command: npm test",
    scopes: ["once", "chat", "workspace"],
    reading: { explanation: "Runs the test suite", tags: [{ label: "Local", tone: "calm" }] },
  });
  const realHostRuns = new AidenRemoteHostRunService({
    registry,
    now: () => 1_000,
    controls: {
      cancel: () => false,
      approve: () => false,
      answer: () => "rejected",
      admitInput: async () => ({ admitted: false, reason: "run_not_active", committed: false }),
    },
  });

  const phonePromptApp = await fixture({
    capabilities: [
      "server:read",
      "chat:read",
      "runs:observe",
      "runs:prompt-snapshot",
      "approval:cards",
      "approval:plain-words",
    ],
    deviceType: "iphone",
    hostRuns: realHostRuns,
  });
  try {
    const queryBad = await fetch(
      `${phonePromptApp.base}/chats/chat-1/runs/current/prompt?after=0`,
      { headers },
    );
    assert.equal(queryBad.status, 400);

    const res = await fetch(`${phonePromptApp.base}/chats/chat-1/runs/current/prompt`, { headers });
    assert.equal(res.status, 200);
    const body = await res.json();
    assert.equal(body.protocolVersion, 1);
    assert.equal(body.chatId, "chat-1");
    assert.equal(body.runId, "run-snap-1");
    assert.equal(body.state, "needs_approval");
    assert.equal(body.approvals.length, 1);
    assert.equal(body.approvals[0].card.explanation, "Runs the test suite");
    assert.equal("details" in body.approvals[0], false, "phone never sees raw details");
    assert.equal("reading" in body.approvals[0], false, "phone never sees raw reading");
    assert.deepEqual(body.questions, []);
  } finally {
    await phonePromptApp.close();
  }

  // Missing runs:observe or chat:read or runs:prompt-snapshot or desktop -> 403; Bot chat without bot:read -> 404 (not_found).
  const deniedCases: Array<{
    label: string;
    capabilities: AidenRemoteCapability[];
    deviceType: "iphone" | "mac";
    botChat?: boolean;
    expectedStatus: number;
  }> = [
    {
      label: "missing runs:prompt-snapshot",
      capabilities: ["server:read", "chat:read", "runs:observe"],
      deviceType: "iphone",
      expectedStatus: 403,
    },
    {
      label: "missing runs:observe",
      capabilities: ["server:read", "chat:read", "runs:prompt-snapshot"],
      deviceType: "iphone",
      expectedStatus: 403,
    },
    {
      label: "missing chat:read",
      capabilities: ["server:read", "runs:observe", "runs:prompt-snapshot"],
      deviceType: "iphone",
      expectedStatus: 403,
    },
    {
      label: "desktop refused",
      capabilities: ["server:read", "chat:read", "runs:observe", "runs:prompt-snapshot"],
      deviceType: "mac",
      expectedStatus: 403,
    },
    {
      label: "bot chat without bot:read",
      capabilities: ["server:read", "chat:read", "runs:observe", "runs:prompt-snapshot"],
      deviceType: "iphone",
      botChat: true,
      expectedStatus: 404,
    },
  ];
  for (const denied of deniedCases) {
    const app = await fixture({
      capabilities: denied.capabilities,
      deviceType: denied.deviceType,
      hostRuns: realHostRuns,
      ...(denied.botChat ? { botChat: true } : {}),
    });
    try {
      const res = await fetch(`${app.base}/chats/chat-1/runs/current/prompt`, { headers });
      assert.equal(
        res.status,
        denied.expectedStatus,
        `${denied.label} must be ${denied.expectedStatus}`,
      );
    } finally {
      await app.close();
    }
  }
});

test("revision 73: GET /bots/:botId/session/events keeps requireNoQuery and forwards Last-Event-ID header in options", async () => {
  const headers = {
    authorization: `Bearer ${"a".repeat(43)}`,
    "aiden-protocol-version": "1",
  };
  const receivedOptions: Array<Record<string, unknown>> = [];
  const app = await fixture({
    capabilities: ["server:read", "chat:read", "bot:read"],
    acceptsBotCapabilities: true,
    deviceType: "iphone",
    botSessions: {
      openEvents: async (
        _deviceId: string,
        _botId: string,
        response: import("node:http").ServerResponse,
        _admit?: () => void,
        options?: Record<string, unknown>,
      ) => {
        receivedOptions.push({ ...(options ?? {}) });
        response.writeHead(200, { "content-type": "text/event-stream" });
        response.end();
      },
    } as never,
  });
  try {
    // Query strings remain rejected (requireNoQuery intact).
    const withQuery = await fetch(`${app.base}/bots/bot-1/session/events?after=epoch:1`, {
      headers,
    });
    assert.equal(withQuery.status, 400);

    // Trimmed Last-Event-ID header is passed through in options.
    const withHeader = await fetch(`${app.base}/bots/bot-1/session/events`, {
      headers: { ...headers, "last-event-id": "  epoch_1:42  " },
    });
    assert.equal(withHeader.status, 200);
    assert.equal(receivedOptions[0]?.lastEventId, "epoch_1:42");

    // Whitespace-only or absent Last-Event-ID omits lastEventId from options.
    const blankHeader = await fetch(`${app.base}/bots/bot-1/session/events`, {
      headers: { ...headers, "last-event-id": "   " },
    });
    assert.equal(blankHeader.status, 200);
    assert.equal("lastEventId" in (receivedOptions[1] ?? {}), false);
  } finally {
    await app.close();
  }
});

test("revision 71: agents:worktrees is offered only with agents:read and gates worktree metadata on roster and progress streams", async () => {
  const headers = {
    authorization: `Bearer ${"a".repeat(43)}`,
    "aiden-protocol-version": "1",
    "content-type": "application/json",
  };
  const negotiate = {
    method: "POST",
    headers,
    body: JSON.stringify({ accepts: ["agents:worktrees"] }),
  };

  const unsupported = await fixture({
    capabilities: ["server:read", "chat:read", "agents:read"],
    acceptsProgressCapabilities: true,
    progressAvailable: false,
  });
  try {
    const server = await (await fetch(`${unsupported.base}/server`, { headers })).json();
    assert.equal(server.serverCapabilities.includes("agents:worktrees"), false);
    assert.equal((await fetch(`${unsupported.base}/device/capabilities`, negotiate)).status, 404);
  } finally {
    await unsupported.close();
  }

  const withAgents = await fixture({
    capabilities: ["server:read", "chat:read", "agents:read", "agents:worktrees"],
    acceptsProgressCapabilities: true,
  });
  try {
    const server = await (await fetch(`${withAgents.base}/server`, { headers })).json();
    assert.equal(server.serverCapabilities.includes("agents:worktrees"), true);
    assert.equal((await fetch(`${withAgents.base}/device/capabilities`, negotiate)).status, 200);
    const events = await fetch(`${withAgents.base}/chats/chat-1/progress/events`, { headers });
    assert.equal(events.status, 200);
    await events.text();
    assert.equal(
      withAgents.calls.includes("progress-events:chat-1:0:agents:read,agents:worktrees"),
      true,
    );
  } finally {
    await withAgents.close();
  }
});

test("revision 72: agents:background-v1 is offered only with agents:read and gates background metadata on roster and progress streams", async () => {
  const headers = {
    authorization: `Bearer ${"a".repeat(43)}`,
    "aiden-protocol-version": "1",
    "content-type": "application/json",
  };
  const negotiate = {
    method: "POST",
    headers,
    body: JSON.stringify({ accepts: ["agents:background-v1"] }),
  };

  const unsupported = await fixture({
    capabilities: ["server:read", "chat:read", "agents:read"],
    acceptsProgressCapabilities: true,
    progressAvailable: false,
  });
  try {
    const server = await (await fetch(`${unsupported.base}/server`, { headers })).json();
    assert.equal(server.serverCapabilities.includes("agents:background-v1"), false);
    assert.equal((await fetch(`${unsupported.base}/device/capabilities`, negotiate)).status, 404);
  } finally {
    await unsupported.close();
  }

  const withAgents = await fixture({
    capabilities: ["server:read", "chat:read", "agents:read", "agents:background-v1"],
    acceptsProgressCapabilities: true,
  });
  try {
    const server = await (await fetch(`${withAgents.base}/server`, { headers })).json();
    assert.equal(server.serverCapabilities.includes("agents:background-v1"), true);
    assert.equal((await fetch(`${withAgents.base}/device/capabilities`, negotiate)).status, 200);
    const events = await fetch(`${withAgents.base}/chats/chat-1/progress/events`, { headers });
    assert.equal(events.status, 200);
    await events.text();
    assert.equal(
      withAgents.calls.includes("progress-events:chat-1:0:agents:read,agents:background-v1"),
      true,
    );
  } finally {
    await withAgents.close();
  }
});

test("revision 73: agents:control-v1 gates steer, retry, detach, and confirmed discard-worktree routes", async () => {
  const headers = {
    authorization: `Bearer ${"a".repeat(43)}`,
    "aiden-protocol-version": "1",
    "content-type": "application/json",
  };

  // Without agents:control-v1 grant -> 403.
  const withoutGrant = await fixture({
    capabilities: ["server:read", "chat:read", "chat:write", "agents:read"],
    acceptsProgressCapabilities: true,
  });
  try {
    const denied = await fetch(`${withoutGrant.base}/chats/chat-1/agents/agent-1/steer`, {
      method: "POST",
      headers,
      body: JSON.stringify({ instruction: "Focus on tests" }),
    });
    assert.equal(denied.status, 403);
  } finally {
    await withoutGrant.close();
  }

  // With agents:control-v1 but missing display capabilities -> 403 on detach and discard-worktree.
  const withoutDisplayCaps = await fixture({
    capabilities: ["server:read", "chat:read", "chat:write", "agents:read", "agents:control-v1"],
    acceptsProgressCapabilities: true,
  });
  try {
    const deniedDetach = await fetch(
      `${withoutDisplayCaps.base}/chats/chat-1/agents/agent-1/detach`,
      {
        method: "POST",
        headers,
        body: JSON.stringify({}),
      },
    );
    assert.equal(deniedDetach.status, 403);
    const deniedDiscard = await fetch(
      `${withoutDisplayCaps.base}/chats/chat-1/agents/agent-1/discard-worktree`,
      {
        method: "POST",
        headers,
        body: JSON.stringify({ confirmed: true }),
      },
    );
    assert.equal(deniedDiscard.status, 403);
  } finally {
    await withoutDisplayCaps.close();
  }

  // With agents:control-v1 grant -> strict body checks and 200 routing.
  const withControl = await fixture({
    capabilities: [
      "server:read",
      "chat:read",
      "chat:write",
      "agents:read",
      "agents:worktrees",
      "agents:background-v1",
      "agents:control-v1",
    ],
    acceptsProgressCapabilities: true,
  });
  try {
    const server = await (await fetch(`${withControl.base}/server`, { headers })).json();
    assert.equal(server.serverCapabilities.includes("agents:control-v1"), true);

    const badSteer = await fetch(`${withControl.base}/chats/chat-1/agents/agent-1/steer`, {
      method: "POST",
      headers,
      body: JSON.stringify({ instruction: "hi", runId: "forbidden" }),
    });
    assert.equal(badSteer.status, 400);

    // Bidi/control-only steer instruction fails at request parsing with 400 (never 409).
    const bidiOnlySteer = await fetch(`${withControl.base}/chats/chat-1/agents/agent-1/steer`, {
      method: "POST",
      headers,
      body: JSON.stringify({ instruction: "\u202e\u200b" }),
    });
    assert.equal(bidiOnlySteer.status, 400);

    const okSteer = await fetch(`${withControl.base}/chats/chat-1/agents/agent-1/steer`, {
      method: "POST",
      headers,
      body: JSON.stringify({ instruction: "Focus on tests" }),
    });
    assert.equal(okSteer.status, 200);

    const okRetry = await fetch(`${withControl.base}/chats/chat-1/agents/agent-1/retry`, {
      method: "POST",
      headers: {
        authorization: headers.authorization,
        "aiden-protocol-version": "1",
      },
    });
    assert.equal(okRetry.status, 200);

    const okDetach = await fetch(`${withControl.base}/chats/chat-1/agents/agent-1/detach`, {
      method: "POST",
      headers,
      body: JSON.stringify({}),
    });
    assert.equal(okDetach.status, 200);

    const unconfirmedDiscard = await fetch(
      `${withControl.base}/chats/chat-1/agents/agent-1/discard-worktree`,
      {
        method: "POST",
        headers,
        body: JSON.stringify({ confirmed: false }),
      },
    );
    assert.equal(unconfirmedDiscard.status, 400);

    const okDiscard = await fetch(
      `${withControl.base}/chats/chat-1/agents/agent-1/discard-worktree`,
      {
        method: "POST",
        headers,
        body: JSON.stringify({ confirmed: true }),
      },
    );
    assert.equal(okDiscard.status, 200);

    assert.equal(
      withControl.calls.includes(
        "agent-steer:device-authorized-12345678:chat-1:agent-1:Focus on tests",
      ),
      true,
    );
    assert.equal(
      withControl.calls.includes("agent-retry:device-authorized-12345678:chat-1:agent-1"),
      true,
    );
    assert.equal(
      withControl.calls.includes("agent-detach:device-authorized-12345678:chat-1:agent-1"),
      true,
    );
    assert.equal(
      withControl.calls.includes("agent-discard:device-authorized-12345678:chat-1:agent-1:true"),
      true,
    );
  } finally {
    await withControl.close();
  }
});

test("revision 74: agents:questions-v1 advertises, negotiates, and gates question answer route", async () => {
  const headers = {
    authorization: `Bearer ${"a".repeat(43)}`,
    "aiden-protocol-version": "1",
    "content-type": "application/json",
  };

  // Without agents:questions-v1 -> 403.
  const withoutGrant = await fixture({
    capabilities: ["server:read", "chat:read", "chat:write", "agents:read"],
    acceptsProgressCapabilities: true,
  });
  try {
    const denied = await fetch(
      `${withoutGrant.base}/chats/chat-1/agents/agent-1/questions/question-1/answer`,
      {
        method: "POST",
        headers,
        body: JSON.stringify({ reply: "Use staging" }),
      },
    );
    assert.equal(denied.status, 403);
  } finally {
    await withoutGrant.close();
  }

  // With agents:questions-v1 -> advertised on /server, strict body checks (400), and 200 routing.
  const withQuestions = await fixture({
    capabilities: ["server:read", "chat:read", "chat:write", "agents:read", "agents:questions-v1"],
    acceptsProgressCapabilities: true,
  });
  try {
    const server = await (await fetch(`${withQuestions.base}/server`, { headers })).json();
    assert.equal(server.serverCapabilities.includes("agents:questions-v1"), true);

    const badExtra = await fetch(
      `${withQuestions.base}/chats/chat-1/agents/agent-1/questions/question-1/answer`,
      {
        method: "POST",
        headers,
        body: JSON.stringify({ reply: "ok", runId: "forbidden" }),
      },
    );
    assert.equal(badExtra.status, 400);

    const badBidi = await fetch(
      `${withQuestions.base}/chats/chat-1/agents/agent-1/questions/question-1/answer`,
      {
        method: "POST",
        headers,
        body: JSON.stringify({ reply: "\u202e\u200b" }),
      },
    );
    assert.equal(badBidi.status, 400);

    const okAnswer = await fetch(
      `${withQuestions.base}/chats/chat-1/agents/agent-1/questions/question-1/answer`,
      {
        method: "POST",
        headers,
        body: JSON.stringify({ reply: "Use staging" }),
      },
    );
    assert.equal(okAnswer.status, 200);
    assert.equal(
      withQuestions.calls.includes(
        "agent-question-answer:device-authorized-12345678:chat-1:agent-1:question-1:Use staging",
      ),
      true,
    );
  } finally {
    await withQuestions.close();
  }
});

test("revision 75: agents:acceptance-v1 advertises on /server and negotiates via /device/capabilities", async () => {
  const headers = {
    authorization: `Bearer ${"a".repeat(43)}`,
    "aiden-protocol-version": "1",
    "content-type": "application/json",
  };
  const withAcceptance = await fixture({
    capabilities: ["server:read", "chat:read", "agents:read", "agents:acceptance-v1"],
    acceptsProgressCapabilities: true,
  });
  try {
    const server = await (await fetch(`${withAcceptance.base}/server`, { headers })).json();
    assert.equal(server.serverCapabilities.includes("agents:acceptance-v1"), true);
    const hostHealth = await (
      await fetch(`${withAcceptance.base}/health?detail=host`, { headers })
    ).json();
    assert.equal(hostHealth.contractRevision, 77);
  } finally {
    await withAcceptance.close();
  }
});

test("revision 76: agents:custom-v1 advertises on /server and negotiates via /device/capabilities", async () => {
  const headers = {
    authorization: `Bearer ${"a".repeat(43)}`,
    "aiden-protocol-version": "1",
    "content-type": "application/json",
  };
  const withCustom = await fixture({
    capabilities: ["server:read", "chat:read", "agents:read", "agents:custom-v1"],
    acceptsProgressCapabilities: true,
  });
  try {
    const server = await (await fetch(`${withCustom.base}/server`, { headers })).json();
    assert.equal(server.serverCapabilities.includes("agents:custom-v1"), true);
    const hostHealth = await (
      await fetch(`${withCustom.base}/health?detail=host`, { headers })
    ).json();
    assert.equal(hostHealth.contractRevision, 77);
  } finally {
    await withCustom.close();
  }
});

test("revision 77: agents:usage-v1 advertises on /server and negotiates via /device/capabilities", async () => {
  const headers = {
    authorization: `Bearer ${"a".repeat(43)}`,
    "aiden-protocol-version": "1",
    "content-type": "application/json",
  };
  const withUsage = await fixture({
    capabilities: ["server:read", "chat:read", "agents:read", "agents:usage-v1"],
    acceptsProgressCapabilities: true,
  });
  try {
    const server = await (await fetch(`${withUsage.base}/server`, { headers })).json();
    assert.equal(server.serverCapabilities.includes("agents:usage-v1"), true);
    const hostHealth = await (
      await fetch(`${withUsage.base}/health?detail=host`, { headers })
    ).json();
    assert.equal(hostHealth.contractRevision, 77);
  } finally {
    await withUsage.close();
  }
});

test("revision 78: agents:watchdog-v1 advertises on /server and negotiates via /device/capabilities", async () => {
  const headers = {
    authorization: `Bearer ${"a".repeat(43)}`,
    "aiden-protocol-version": "1",
    "content-type": "application/json",
  };
  const withWatchdog = await fixture({
    capabilities: ["server:read", "chat:read", "agents:read", "agents:watchdog-v1"],
    acceptsProgressCapabilities: true,
  });
  try {
    const server = await (await fetch(`${withWatchdog.base}/server`, { headers })).json();
    assert.equal(server.serverCapabilities.includes("agents:watchdog-v1"), true);
    const hostHealth = await (
      await fetch(`${withWatchdog.base}/health?detail=host`, { headers })
    ).json();
    assert.equal(hostHealth.contractRevision, 77);
  } finally {
    await withWatchdog.close();
  }
});

test("revision 79: agents:workflows-v1 advertises on /server and negotiates via /device/capabilities", async () => {
  const headers = {
    authorization: `Bearer ${"a".repeat(43)}`,
    "aiden-protocol-version": "1",
    "content-type": "application/json",
  };
  const withWorkflows = await fixture({
    capabilities: ["server:read", "chat:read", "agents:read", "agents:workflows-v1"],
    acceptsProgressCapabilities: true,
  });
  try {
    const server = await (await fetch(`${withWorkflows.base}/server`, { headers })).json();
    assert.equal(server.serverCapabilities.includes("agents:workflows-v1"), true);
    const hostHealth = await (
      await fetch(`${withWorkflows.base}/health?detail=host`, { headers })
    ).json();
    assert.equal(hostHealth.contractRevision, 77);
  } finally {
    await withWorkflows.close();
  }
});

test("revision 80: agents:workflow-resume-v1 advertises on /server and gates POST /chats/{chatId}/workflows/{workflowId}/resume", async () => {
  const headers = {
    authorization: `Bearer ${"a".repeat(43)}`,
    "aiden-protocol-version": "1",
    "content-type": "application/json",
  };

  // Without agents:workflow-resume-v1 -> 403.
  const withoutGrant = await fixture({
    capabilities: ["server:read", "chat:read", "chat:write", "agents:read", "agents:workflows-v1"],
    acceptsProgressCapabilities: true,
  });
  try {
    const denied = await fetch(`${withoutGrant.base}/chats/chat-1/workflows/wf-pub-1/resume`, {
      method: "POST",
      headers,
      body: JSON.stringify({}),
    });
    assert.equal(denied.status, 403);
  } finally {
    await withoutGrant.close();
  }

  // With full Rev 80 capabilities -> advertised on /server and routes 200.
  const withResume = await fixture({
    capabilities: [
      "server:read",
      "chat:read",
      "chat:write",
      "agents:read",
      "agents:workflows-v1",
      "agents:workflow-resume-v1",
    ],
    acceptsProgressCapabilities: true,
  });
  try {
    const server = await (await fetch(`${withResume.base}/server`, { headers })).json();
    assert.equal(server.serverCapabilities.includes("agents:workflow-resume-v1"), true);
    const hostHealth = await (
      await fetch(`${withResume.base}/health?detail=host`, { headers })
    ).json();
    assert.equal(hostHealth.contractRevision, 77);

    const ok = await fetch(`${withResume.base}/chats/chat-1/workflows/wf-pub-1/resume`, {
      method: "POST",
      headers,
      body: JSON.stringify({}),
    });
    assert.equal(ok.status, 200);
    assert.equal(
      withResume.calls.includes("workflow-resume:device-authorized-12345678:chat-1:wf-pub-1"),
      true,
    );
  } finally {
    await withResume.close();
  }
});

test("revision 76 push registration routes require push:alerts, Idempotency-Key, and enforce 409 before registration", async () => {
  const { AidenRemoteStateRegistry, createDefaultAidenRemoteState } =
    await import("./aiden-remote-state.js");
  const { createAidenRemoteRequestHandler } = await import("./aiden-remote-router.js");
  const http = await import("node:http");

  let persisted = createDefaultAidenRemoteState();
  let randomCounter = 1;
  const state = new AidenRemoteStateRegistry(
    {
      load: async () => structuredClone(persisted),
      save: async (doc) => {
        persisted = structuredClone(doc);
      },
    },
    {
      now: () => 1_795_327_700_000,
      randomBytes: (size) => Buffer.alloc(size, ++randomCounter),
      deriveCredentialDigest: async (credential) =>
        Buffer.alloc(32, credential.charCodeAt(0) & 0xff),
    },
  );
  await state.initialize();
  const issued = await state.issueDevice({
    name: "iPhone",
    type: "iphone",
    clientVersion: "1.0",
  });
  const liveTokens: string[] = [];
  let run99Active = true;
  let testSendCount = 0;
  let testSentTo: string | undefined;
  const router = createAidenRemoteRequestHandler({
    instanceId: "inst-push-1",
    displayName: () => "Mac Studio",
    appVersion: "0.73.0",
    devices: state,
    pairing: {
      exchange: async () => {
        throw new Error("unused");
      },
    },
    chats: {
      classify: async (chatId: string) => {
        if (chatId === "chat-allowed") return { kind: "ordinary" as const };
        throw new AidenRemoteServiceError("not_found", "Chat not found.", 404);
      },
      authorizeRetainedBotChat: async () => false,
    } as never,
    hostRuns: {
      chatIdForRun: (runId: string) => {
        if (runId === "run-99" || runId === "run-terminal") return "chat-allowed";
        if (runId === "run-hidden") return "chat-hidden";
        throw new AidenRemoteServiceError("not_found", "Run not found.", 404);
      },
      isRunActive: (runId: string) => runId === "run-99" && run99Active,
      currentRunId: () => undefined,
      openRunEvents: () => undefined,
      cancel: async () => ({ runId: "", state: "cancelled" }),
      respondApproval: async () => ({ runId: "", approvalId: "", status: "resolved" }),
      respondQuestion: async () => ({ runId: "", promptId: "", status: "resolved" }),
      submitInput: async () => ({ runId: "", status: "queued" }),
    } as never,
    push: {
      isConfigured: () => true,
      sendTest: async (deviceId) => {
        testSendCount += 1;
        testSentTo = deviceId;
        return true;
      },
      registerLiveActivity: (deviceId, runId, token) => {
        liveTokens.push(`put:${deviceId}:${runId}:${token.slice(0, 8)}`);
      },
      removeLiveActivity: (deviceId, runId) => {
        liveTokens.push(`del:${deviceId}:${runId}`);
      },
      revokeDevice: (deviceId) => {
        liveTokens.push(`revoke:${deviceId}`);
      },
    },
    connectionMode: () => "lan",
    now: () => 1_795_327_700_000,
    log: () => undefined,
  });
  const server = http.createServer((req, res) => void router(req, res));
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const address = server.address() as { port: number };
  const base = `http://127.0.0.1:${address.port}/api/aiden/v1`;
  const authHeaders = {
    authorization: `Bearer ${issued.credential}`,
    "aiden-protocol-version": "1",
    "content-type": "application/json",
  };
  const pushBody = {
    platform: "ios",
    apnsEnvironment: "production",
    token: "d".repeat(64),
    previewKey: Buffer.alloc(32, 9).toString("base64"),
    preferences: {
      needsAnswer: true,
      responseReady: true,
      runFailed: true,
      botNeedsMe: true,
      scheduledTasks: true,
      showMessageText: true,
    },
  };
  try {
    // 403 before negotiating push:alerts
    const denied = await fetch(`${base}/device/push`, {
      method: "PUT",
      headers: { ...authHeaders, "idempotency-key": "push-key-00000001" },
      body: JSON.stringify(pushBody),
    });
    assert.equal(denied.status, 403);

    // Negotiate push:alerts and runs:observe
    const capRes = await fetch(`${base}/device/capabilities`, {
      method: "POST",
      headers: authHeaders,
      body: JSON.stringify({ accepts: ["push:alerts", "runs:observe"] }),
    });
    assert.equal(capRes.status, 200);

    // Forbidden wire key "environment" is still rejected
    const forbiddenEnv = await fetch(`${base}/device/push`, {
      method: "PUT",
      headers: { ...authHeaders, "idempotency-key": "push-key-00000001b" },
      body: JSON.stringify({ ...pushBody, environment: "production" }),
    });
    assert.equal(forbiddenEnv.status, 400);

    // 409 on test before registering
    const noRegTest = await fetch(`${base}/device/push/test`, {
      method: "POST",
      headers: { ...authHeaders, "idempotency-key": "push-key-00000002" },
    });
    assert.equal(noRegTest.status, 409);

    // 409 on Live Activity register before push registration
    const noRegLa = await fetch(`${base}/device/push/live-activities/run-99`, {
      method: "PUT",
      headers: { ...authHeaders, "idempotency-key": "push-key-00000002la" },
      body: JSON.stringify({ token: "e".repeat(64) }),
    });
    assert.equal(noRegLa.status, 409);
    assert.equal((await noRegLa.json()).error?.code, "push_not_enabled");

    // 400 on Live Activity register for an Android push registration
    const androidIssued = await state.issueDevice({
      name: "Pixel",
      type: "android",
      clientVersion: "1.0",
    });
    const androidHeaders = {
      authorization: `Bearer ${androidIssued.credential}`,
      "aiden-protocol-version": "1",
      "content-type": "application/json",
    };
    assert.equal(
      (
        await fetch(`${base}/device/capabilities`, {
          method: "POST",
          headers: androidHeaders,
          body: JSON.stringify({ accepts: ["push:alerts", "runs:observe"] }),
        })
      ).status,
      200,
    );
    assert.equal(
      (
        await fetch(`${base}/device/push`, {
          method: "PUT",
          headers: { ...androidHeaders, "idempotency-key": "push-key-android-0001" },
          body: JSON.stringify({
            platform: "android",
            token: "fcm-token-android-1234567890",
            previewKey: Buffer.alloc(32, 8).toString("base64"),
            preferences: pushBody.preferences,
          }),
        })
      ).status,
      200,
    );
    const androidLa = await fetch(`${base}/device/push/live-activities/run-99`, {
      method: "PUT",
      headers: { ...androidHeaders, "idempotency-key": "push-key-android-0002" },
      body: JSON.stringify({ token: "e".repeat(64) }),
    });
    assert.equal(androidLa.status, 400);
    assert.equal((await androidLa.json()).error?.code, "invalid_request");
    assert.equal(
      (
        await fetch(`${base}/device/push`, {
          method: "DELETE",
          headers: { ...androidHeaders, "idempotency-key": "push-key-android-0003" },
        })
      ).status,
      200,
    );
    liveTokens.length = 0;

    // 400 without Idempotency-Key
    const noKey = await fetch(`${base}/device/push`, {
      method: "PUT",
      headers: authHeaders,
      body: JSON.stringify(pushBody),
    });
    assert.equal(noKey.status, 400);

    // 200 register + idempotent replay + conflict on different payload
    const ok = await fetch(`${base}/device/push`, {
      method: "PUT",
      headers: { ...authHeaders, "idempotency-key": "push-key-00000003" },
      body: JSON.stringify(pushBody),
    });
    const okText = await ok.text();
    assert.equal(ok.status, 200, okText);
    const okJson = JSON.parse(okText) as { enabled: boolean; pairing: string; updatedAt: string };
    assert.equal(okJson.enabled, true);
    assert.match(okJson.pairing, /^[0-9a-f]{16}$/u);

    const replayOk = await fetch(`${base}/device/push`, {
      method: "PUT",
      headers: { ...authHeaders, "idempotency-key": "push-key-00000003" },
      body: JSON.stringify(pushBody),
    });
    assert.equal(replayOk.status, 200);
    assert.deepEqual(await replayOk.json(), okJson);

    const conflictPut = await fetch(`${base}/device/push`, {
      method: "PUT",
      headers: { ...authHeaders, "idempotency-key": "push-key-00000003" },
      body: JSON.stringify({ ...pushBody, token: "f".repeat(64) }),
    });
    assert.equal(conflictPut.status, 409);

    // 202 test push + concurrent identical Idempotency-Key retries execute only once
    const [testRes, testConcurrent] = await Promise.all([
      fetch(`${base}/device/push/test`, {
        method: "POST",
        headers: { ...authHeaders, "idempotency-key": "push-key-00000004" },
      }),
      fetch(`${base}/device/push/test`, {
        method: "POST",
        headers: { ...authHeaders, "idempotency-key": "push-key-00000004" },
      }),
    ]);
    assert.equal(testRes.status, 202);
    assert.equal(testConcurrent.status, 202);
    assert.equal(testSentTo, issued.device.id);
    const testReplay = await fetch(`${base}/device/push/test`, {
      method: "POST",
      headers: { ...authHeaders, "idempotency-key": "push-key-00000004" },
    });
    assert.equal(testReplay.status, 202);
    assert.equal(
      testSendCount,
      1,
      "concurrent and sequential idempotent replays must not send twice",
    );

    // Live activity register rejects unauthorized/hidden chat run, rejects terminal runs, and attaches response headers on 204
    const laHidden = await fetch(`${base}/device/push/live-activities/run-hidden`, {
      method: "PUT",
      headers: { ...authHeaders, "idempotency-key": "push-key-00000005h" },
      body: JSON.stringify({ token: "e".repeat(64) }),
    });
    assert.equal(laHidden.status, 404);

    const laTerminal = await fetch(`${base}/device/push/live-activities/run-terminal`, {
      method: "PUT",
      headers: { ...authHeaders, "idempotency-key": "push-key-00000005t" },
      body: JSON.stringify({ token: "e".repeat(64) }),
    });
    assert.equal(laTerminal.status, 404);
    assert.equal((await laTerminal.json()).error?.code, "run_gone");

    const laPut = await fetch(`${base}/device/push/live-activities/run-99`, {
      method: "PUT",
      headers: { ...authHeaders, "idempotency-key": "push-key-00000005" },
      body: JSON.stringify({ token: "e".repeat(64) }),
    });
    assert.equal(laPut.status, 204);
    assert.equal(laPut.headers.get("aiden-protocol-version"), "1");
    assert.equal(laPut.headers.get("cache-control"), "no-store");
    // Retrying the same Idempotency-Key after the run completes still replays 204 from cache.
    run99Active = false;
    const laReplayAfterEnd = await fetch(`${base}/device/push/live-activities/run-99`, {
      method: "PUT",
      headers: { ...authHeaders, "idempotency-key": "push-key-00000005" },
      body: JSON.stringify({ token: "e".repeat(64) }),
    });
    assert.equal(laReplayAfterEnd.status, 204);
    run99Active = true;
    const laDel = await fetch(`${base}/device/push/live-activities/run-99`, {
      method: "DELETE",
      headers: { ...authHeaders, "idempotency-key": "push-key-00000006" },
    });
    assert.equal(laDel.status, 204);
    assert.equal(laDel.headers.get("aiden-protocol-version"), "1");
    assert.deepEqual(liveTokens, [
      `put:${issued.device.id}:run-99:eeeeeeee`,
      `del:${issued.device.id}:run-99`,
    ]);

    // DELETE /device/push clears registration and revokes live activity tokens
    const del = await fetch(`${base}/device/push`, {
      method: "DELETE",
      headers: { ...authHeaders, "idempotency-key": "push-key-00000007" },
    });
    assert.equal(del.status, 200);
    assert.deepEqual(await del.json(), { enabled: false });
    assert.deepEqual(await state.listPushDevices(), []);
    assert.equal(liveTokens[liveTokens.length - 1], `revoke:${issued.device.id}`);
  } finally {
    await new Promise<void>((resolve) => server.close(() => resolve()));
  }
});

test("push:alerts is withheld when push relay is unconfigured and refused for agent devices", async () => {
  const { AidenRemoteStateRegistry, createDefaultAidenRemoteState } =
    await import("./aiden-remote-state.js");
  const { advertisedServerCapabilities, createAidenRemoteRequestHandler } =
    await import("./aiden-remote-router.js");
  const { createHash } = await import("node:crypto");
  const http = await import("node:http");

  let persisted = createDefaultAidenRemoteState();
  let randomCounter = 10;
  const state = new AidenRemoteStateRegistry(
    {
      load: async () => structuredClone(persisted),
      save: async (doc) => {
        persisted = structuredClone(doc);
      },
    },
    {
      now: () => 1_795_327_700_000,
      randomBytes: (size) => Buffer.alloc(size, ++randomCounter),
      deriveCredentialDigest: async (credential) =>
        createHash("sha256").update(credential).digest(),
    },
  );
  await state.initialize();
  const phone = await state.issueDevice({
    name: "iPhone",
    type: "iphone",
    clientVersion: "1.0",
    acceptsProgressCapabilities: true,
  });
  const agent = await state.issueAgentApp({ name: "MCP App", access: "supervised" });
  let pushConfigured = false;
  const router = createAidenRemoteRequestHandler({
    instanceId: "inst-push-2",
    displayName: () => "Mac",
    appVersion: "0.73.0",
    devices: state,
    pairing: {
      exchange: async () => {
        throw new Error("unused");
      },
    },
    push: {
      isConfigured: () => pushConfigured,
      sendTest: async () => false,
      registerLiveActivity: () => undefined,
      removeLiveActivity: () => undefined,
      revokeDevice: () => undefined,
    },
    connectionMode: () => "lan",
    now: () => 1_795_327_700_000,
    log: () => undefined,
  });
  const server = http.createServer((req, res) => void router(req, res));
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const address = server.address() as { port: number };
  const base = `http://127.0.0.1:${address.port}/api/aiden/v1`;
  try {
    // Unconfigured push relay must not advertise push:alerts or allow negotiation
    const serverRes = await fetch(`${base}/server`, {
      headers: { authorization: `Bearer ${phone.credential}`, "aiden-protocol-version": "1" },
    });
    assert.equal(serverRes.status, 200);
    const serverJson = (await serverRes.json()) as { serverCapabilities?: string[] };
    assert.equal(serverJson.serverCapabilities?.includes("push:alerts"), false);

    const phoneNegotiate = await fetch(`${base}/device/capabilities`, {
      method: "POST",
      headers: {
        authorization: `Bearer ${phone.credential}`,
        "aiden-protocol-version": "1",
        "content-type": "application/json",
      },
      body: JSON.stringify({ accepts: ["push:alerts"] }),
    });
    assert.equal(phoneNegotiate.status, 404);

    // Even when push relay is configured, agent (MCP) devices are rejected over HTTP and
    // never advertised push:alerts by advertisedServerCapabilities.
    pushConfigured = true;
    const configuredServerRes = await fetch(`${base}/server`, {
      headers: { authorization: `Bearer ${phone.credential}`, "aiden-protocol-version": "1" },
    });
    assert.equal(configuredServerRes.status, 200);
    const configuredServerJson = (await configuredServerRes.json()) as {
      serverCapabilities?: string[];
    };
    assert.equal(configuredServerJson.serverCapabilities?.includes("push:alerts"), true);

    assert.equal(
      advertisedServerCapabilities(
        {
          type: "agent",
          acceptsBotCapabilities: false,
          acceptsProgressCapabilities: false,
        },
        {
          instanceId: "inst-push-2",
          displayName: () => "Mac",
          appVersion: "0.73.0",
          devices: state,
          pairing: {
            exchange: async () => {
              throw new Error("unused");
            },
          },
          push: {
            isConfigured: () => true,
            sendTest: async () => false,
            registerLiveActivity: () => undefined,
            removeLiveActivity: () => undefined,
            revokeDevice: () => undefined,
          },
          connectionMode: () => "lan",
          now: () => 1_795_327_700_000,
          log: () => undefined,
        },
      ).includes("push:alerts"),
      false,
    );

    const agentNegotiate = await fetch(`${base}/device/capabilities`, {
      method: "POST",
      headers: {
        authorization: `Bearer ${agent.credential}`,
        "aiden-protocol-version": "1",
        "content-type": "application/json",
      },
      body: JSON.stringify({ accepts: ["push:alerts"] }),
    });
    assert.equal(agentNegotiate.status, 401);
  } finally {
    await new Promise<void>((resolve) => server.close(() => resolve()));
  }
});

test("revision 75: /chats/{chatId}/proposals/{proposalId} gates app-proposals:read and preserves rev 32–74 plain-text fallback", async () => {
  const headers = {
    authorization: `Bearer ${"a".repeat(43)}`,
    "aiden-protocol-version": "1",
    "content-type": "application/json",
  };
  const proposalRef = {
    version: 1 as const,
    id: "prop_router_01",
    kind: "system.spending" as const,
    title: "Update Spending Limits",
    summary: "Save limits.",
    fallback: "Update Spending Limits — review on computer.",
  };
  const proposalView = {
    version: 1 as const,
    id: "prop_router_01",
    chatId: "chat-1",
    workspaceId: "workspace-1",
    kind: "system.spending" as const,
    status: "pending" as const,
    title: "Update Spending Limits",
    summary: "Save limits.",
    details: [{ label: "Cap", value: "$10" }],
    digest: "0".repeat(64),
    createdAt: 1755543720000,
    remoteSupported: true,
  };
  const chatWithProposal = {
    id: "chat-1",
    title: "Proposal chat",
    workspaceId: "workspace-1",
    createdAt: 1000,
    updatedAt: 2000,
    messages: [
      {
        id: "m1",
        role: "assistant" as const,
        text: "Review below.",
        createdAt: new Date(1500).toISOString(),
        appProposals: [proposalRef],
      },
    ],
  };

  // Rev 32–74 client (has app-controls:read ONLY, no app-proposals:read):
  // - GET /chats/chat-1 receives plain-text fallback appended and appProposals stripped!
  // - GET /chats/chat-1/proposals/prop_router_01 is refused with 403!
  const legacyClient = await fixture({
    capabilities: ["server:read", "chat:read", "app-controls:read", "app-controls:respond"],
    acceptsProgressCapabilities: true,
    chatMessages: structuredClone(chatWithProposal.messages),
    appProposals: {
      get: async () => proposalView,
      respond: async () => ({ ...proposalView, status: "approved" as const }),
    },
  });
  try {
    const chatRes = await (await fetch(`${legacyClient.base}/chats/chat-1`, { headers })).json();
    assert.equal(chatRes.messages[0].appProposals, undefined);
    assert.match(chatRes.messages[0].text, /Update Spending Limits — review on computer\./u);

    const deniedProposal = await fetch(
      `${legacyClient.base}/chats/chat-1/proposals/prop_router_01`,
      { headers },
    );
    assert.equal(deniedProposal.status, 403);
  } finally {
    await legacyClient.close();
  }

  // Rev 75+ phone with app-proposals:read receives structured appProposals and can GET/POST the route.
  const modernPhone = await fixture({
    capabilities: [
      "server:read",
      "chat:read",
      "chat:write",
      "workspace:manage",
      "app-controls:read",
      "app-proposals:read",
      "app-controls:respond",
    ],
    acceptsProgressCapabilities: true,
    chatMessages: structuredClone(chatWithProposal.messages),
    appProposals: {
      get: async () => proposalView,
      respond: async () => ({ ...proposalView, status: "approved" as const }),
    },
  });
  try {
    const chatRes = await (await fetch(`${modernPhone.base}/chats/chat-1`, { headers })).json();
    assert.equal(chatRes.messages[0].appProposals?.length, 1);
    assert.equal(chatRes.messages[0].text, "Review below.");

    const got = await fetch(`${modernPhone.base}/chats/chat-1/proposals/prop_router_01`, {
      headers,
    });
    assert.equal(got.status, 200);

    const settled = await fetch(`${modernPhone.base}/chats/chat-1/proposals/prop_router_01`, {
      method: "POST",
      headers,
      body: JSON.stringify({ decision: "approve", digest: "0".repeat(64) }),
    });
    assert.equal(settled.status, 200);
    assert.equal((await settled.json()).status, "approved");
  } finally {
    await modernPhone.close();
  }

  // Paired desktop cannot negotiate phone-only app-proposals:read.
  const desktopHost = await fixture({
    deviceType: "mac",
    capabilities: ["server:read", "chat:read", "app-controls:read"],
    acceptsProgressCapabilities: true,
    appProposals: {
      get: async () => proposalView,
      respond: async () => proposalView,
    },
  });
  try {
    const refused = await fetch(`${desktopHost.base}/device/capabilities`, {
      method: "POST",
      headers,
      body: JSON.stringify({ accepts: ["app-proposals:read"] }),
    });
    assert.equal(refused.status, 403);
  } finally {
    await desktopHost.close();
  }
});

test("multi-check speech and Bot routes verify credentials once per request while rechecking live revocation and grants", async () => {
  const credential = "a".repeat(43);
  const headers = {
    authorization: `Bearer ${credential}`,
    "aiden-protocol-version": "1",
    "content-type": "application/json",
  };
  let authenticateCalls = 0;
  let recheckCalls = 0;
  let revoked = false;
  let removed = false;
  let capabilities: AidenRemoteCapability[] = [
    "server:read",
    "chat:read",
    "chat:write",
    "bot:read",
    "bot:write",
    "bot:routine-models",
  ];
  let onListRoutines: (() => void) | undefined;

  const handler = createAidenRemoteRequestHandler({
    instanceId: "instance-1",
    displayName: () => "Studio Mac",
    appVersion: "0.73.0",
    connectionMode: () => "lan",
    devices: {
      acquireDeviceAuthorization: () => () => undefined,
      authenticate: async (token) => {
        authenticateCalls += 1;
        if (token !== credential) return null;
        return {
          id: "device-1",
          name: "iPhone",
          type: "iphone",
          revoked,
          acceptsBotCapabilities: true,
          acceptsProgressCapabilities: true,
          capabilities: new Set(capabilities),
        };
      },
      getAuthenticatedDevice: async (deviceId) => {
        recheckCalls += 1;
        if (removed || deviceId !== "device-1") return null;
        return {
          id: "device-1",
          name: "iPhone",
          type: "iphone",
          revoked,
          acceptsBotCapabilities: true,
          acceptsProgressCapabilities: true,
          capabilities: new Set(capabilities),
        };
      },
    },
    pairing: {
      exchange: async () => {
        throw new Error("unused");
      },
    },
    speech: {
      status: async () => ({ available: true, models: [] }) as never,
      select: async () => ({}) as never,
      startDownload: async () => ({}) as never,
      cancelDownload: async () => ({}) as never,
      deleteModel: async () => ({}) as never,
      transcribe: async () => ({ text: "ok" }) as never,
    },
    botRoutineModels: {
      listRoutines: async (botId) => {
        onListRoutines?.();
        return {
          botId,
          routines: [],
        } as never;
      },
      resumeStatus: async () => ({}) as never,
      read: async () => ({}) as never,
      catalog: async () => ({}) as never,
      readRuns: async () => ({}) as never,
      save: async () => ({}) as never,
    },
    now: Date.now,
    log: () => {},
  });

  const server = createServer(handler);
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const address = server.address();
  assert.ok(address && typeof address !== "string");
  const base = `http://127.0.0.1:${address.port}/api/aiden/v1`;

  try {
    // 1. POST /speech/transcriptions verifies credentials once and rechecks live state once.
    const speechOk = await fetch(`${base}/speech/transcriptions`, {
      method: "POST",
      headers,
      body: JSON.stringify({ audioBase64: "" }),
    });
    assert.equal(speechOk.status, 200);
    assert.equal(authenticateCalls, 1);
    assert.equal(recheckCalls, 1);

    // 2. Multi-check Bot route verifies once and rejects mid-request revocation with 403.
    authenticateCalls = 0;
    recheckCalls = 0;
    onListRoutines = () => {
      revoked = true;
    };
    const revokedMidRequest = await fetch(`${base}/bots/bot-1/routine-models`, { headers });
    assert.equal(revokedMidRequest.status, 403);
    assert.equal((await revokedMidRequest.json()).error?.code, "credential_revoked");
    assert.equal(authenticateCalls, 1);
    assert.equal(recheckCalls, 1);

    // 3. Multi-check Bot route verifies once and rejects mid-request capability drop with 403.
    revoked = false;
    authenticateCalls = 0;
    recheckCalls = 0;
    onListRoutines = () => {
      capabilities = ["server:read", "chat:read", "bot:read"];
    };
    const capabilityDropped = await fetch(`${base}/bots/bot-1/routine-models`, { headers });
    assert.equal(capabilityDropped.status, 403);
    assert.equal((await capabilityDropped.json()).error?.code, "capability_denied");
    assert.equal(authenticateCalls, 1);
    assert.equal(recheckCalls, 1);

    // 4. A record that disappears mid-request makes the id-only recheck fail closed.
    capabilities = [
      "server:read",
      "chat:read",
      "chat:write",
      "bot:read",
      "bot:write",
      "bot:routine-models",
    ];
    authenticateCalls = 0;
    recheckCalls = 0;
    onListRoutines = () => {
      removed = true;
    };
    const deviceRemoved = await fetch(`${base}/bots/bot-1/routine-models`, { headers });
    assert.equal(deviceRemoved.status, 401);
    assert.equal((await deviceRemoved.json()).error?.code, "authentication_required");
    assert.equal(authenticateCalls, 1);
    assert.equal(recheckCalls, 1);
  } finally {
    await new Promise<void>((resolve) => server.close(() => resolve()));
  }
});

test("revision 77: GET /workspaces/:id/files/by-path enforces files:read, strict query validation, confinement, and PUT compatibility", async () => {
  const headers = {
    authorization: `Bearer ${"a".repeat(43)}`,
    "aiden-protocol-version": "1",
    "content-type": "application/json",
  };

  // 1. Without files:read capability -> 403 capability_denied.
  const withoutGrant = await fixture({
    capabilities: ["server:read", "chat:read"],
  });
  try {
    const denied = await fetch(`${withoutGrant.base}/workspaces/ws-1/files/by-path?path=src/a.ts`, {
      headers,
    });
    assert.equal(denied.status, 403);
    assert.equal((await denied.json()).error?.code, "capability_denied");
  } finally {
    await withoutGrant.close();
  }

  // 2. Query validation errors -> 400 invalid_request; unwired readByPath -> 404 not_found.
  const unwired = await fixture({
    capabilities: ["files:read"],
  });
  try {
    for (const badQuery of [
      "",
      "?path=",
      "?other=src/a.ts",
      "?path=src/a.ts&extra=1",
      "?path=src/a.ts&path=src/b.ts",
    ]) {
      const bad = await fetch(`${unwired.base}/workspaces/ws-1/files/by-path${badQuery}`, {
        headers,
      });
      assert.equal(bad.status, 400, `Expected 400 for query '${badQuery}'`);
      assert.equal((await bad.json()).error?.code, "invalid_request");
    }
    const missingImpl = await fetch(`${unwired.base}/workspaces/ws-1/files/by-path?path=src/a.ts`, {
      headers,
    });
    assert.equal(missingImpl.status, 404);
    assert.equal((await missingImpl.json()).error?.code, "not_found");
  } finally {
    await unwired.close();
  }

  // 3. End-to-end with real AidenRemoteFileService: 1-request read + PUT save with returned handle + 409 on missing/excluded.
  const fs = await import("node:fs/promises");
  const os = await import("node:os");
  const path = await import("node:path");
  const temporary = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-remote-router-by-path-"));
  const root = path.join(temporary, "workspace");
  await fs.mkdir(path.join(root, "src", "nested"), { recursive: true });
  await fs.mkdir(path.join(root, ".git"), { recursive: true });
  await fs.writeFile(path.join(root, "src", "nested", "file.ts"), "export const x = 1;\n", "utf8");
  await fs.writeFile(path.join(root, ".git", "config"), "[core]\n", "utf8");

  const { AidenRemoteFileService } = await import("./aiden-remote-files.js");
  const { AidenOpaqueHandleStore } = await import("./aiden-remote-opaque-handles.js");
  const { AidenRemoteWorkspaceOwnerRegistry } = await import("./aiden-remote-workspace-owners.js");
  const { createWorkspaceEnvironmentApplicationService } =
    await import("./workspace-environment-application-service.js");
  const { WorkspaceMutationGate } = await import("./workspace-mutation-gate.js");
  const { WorkspaceOperationRegistry } = await import("./workspace-operation-registry.js");

  const workspace = {
    id: "ws-real",
    name: "Real",
    folderPath: root,
    permission: "ask" as const,
    createdAt: 1,
    updatedAt: 2,
  };
  const filesService = new AidenRemoteFileService({
    instanceId: "instance-by-path",
    application: createWorkspaceEnvironmentApplicationService({
      configStore: { getWorkspace: async (id) => (id === workspace.id ? workspace : undefined) },
      workspaceMutationGate: new WorkspaceMutationGate(),
      workspaceOperationRegistry: new WorkspaceOperationRegistry(),
      assertManagedWorktreeAdmission: async () => undefined,
      realpath: fs.realpath,
      stat: fs.stat,
    }),
    owners: new AidenRemoteWorkspaceOwnerRegistry(),
    handles: new AidenOpaqueHandleStore(),
  });
  let requestCount = 0;
  const server = createServer((req, res) => {
    requestCount += 1;
    void handler(req, res);
  });
  const handler = createAidenRemoteRequestHandler({
    instanceId: "instance-by-path",
    displayName: () => "Test Mac",
    appVersion: "0.73.0",
    connectionMode: () => "lan",
    pairing: {} as never,
    devices: {
      acquireDeviceAuthorization: () => () => undefined,
      authenticate: async () => ({
        id: "device-1",
        name: "Phone",
        type: "iphone",
        revoked: false,
        acceptsBotCapabilities: true,
        acceptsProgressCapabilities: true,
        capabilities: new Set(["files:read", "files:write"]),
      }),
      getAuthenticatedDevice: async () => ({
        id: "device-1",
        name: "Phone",
        type: "iphone",
        revoked: false,
        acceptsBotCapabilities: true,
        acceptsProgressCapabilities: true,
        capabilities: new Set(["files:read", "files:write"]),
      }),
    } as never,
    files: filesService,
    now: () => Date.now(),
    log: () => undefined,
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  try {
    const address = server.address() as { port: number };
    const base = `http://127.0.0.1:${address.port}/api/aiden/v1`;
    requestCount = 0;
    const response = await fetch(
      `${base}/workspaces/ws-real/files/by-path?path=${encodeURIComponent("src/nested/file.ts")}`,
      { headers },
    );
    assert.equal(response.status, 200);
    assert.equal(requestCount, 1);
    const doc = (await response.json()) as {
      id: string;
      displayPath: string;
      content: string;
      version: string;
      truncated: boolean;
    };
    assert.match(doc.id, /^file_[A-Za-z0-9_-]{43}$/u);
    assert.equal(doc.displayPath, "src/nested/file.ts");
    assert.equal(doc.content, "export const x = 1;\n");
    assert.equal(doc.truncated, false);

    // Save using the handle returned by by-path.
    const save = await fetch(`${base}/workspaces/ws-real/files/${doc.id}`, {
      method: "PUT",
      headers,
      body: JSON.stringify({
        content: "export const x = 2;\n",
        expectedVersion: doc.version,
      }),
    });
    assert.equal(save.status, 200);
    const savedDoc = (await save.json()) as { content: string };
    assert.equal(savedDoc.content, "export const x = 2;\n");

    // Missing and excluded paths fail closed with 409 workspace_unavailable (not 404).
    for (const badPath of ["src/nested/missing.ts", ".git/config", "../outside.txt"]) {
      const rejected = await fetch(
        `${base}/workspaces/ws-real/files/by-path?path=${encodeURIComponent(badPath)}`,
        { headers },
      );
      assert.equal(rejected.status, 409, `Expected 409 for ${badPath}`);
      assert.equal((await rejected.json()).error?.code, "workspace_unavailable");
    }
  } finally {
    server.closeAllConnections();
    await new Promise<void>((resolve) => server.close(() => resolve()));
    await fs.rm(temporary, { recursive: true, force: true });
  }
});
