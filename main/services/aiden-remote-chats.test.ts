import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { mkdir, mkdtemp, rename, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { analyticsSettled, captureAnalyticsEvents } from "./analytics/test-support.js";
import type { Chat, ChatMessage, ChatMeta } from "./types.js";
import {
  AidenRemoteChatService,
  projectAidenRemoteChat,
  projectAidenRemoteChatMessagesWindow,
  type AidenRemoteBotTurnAuthorityPreflight,
  type AidenRemoteRetainedBotChatAuthorizer,
} from "./aiden-remote-chats.js";
import {
  AIDEN_REMOTE_MAX_JSON_RESPONSE_BYTES,
  assertNoForbiddenWireKeys,
  parseAidenRemoteChatForkResult,
  parseAidenRemoteChatProjection,
} from "./aiden-remote-protocol.js";
import { AidenRemoteServiceError } from "./aiden-remote-errors.js";
import { AidenRemoteStreamService } from "./aiden-remote-streams.js";
import {
  AIDEN_REMOTE_ATTACHMENT_TTL_MS,
  AidenRemoteAttachmentStore,
} from "./aiden-remote-attachments.js";
import { BotMutationGate } from "./bot-mutation-gate.js";
import { createBotPauseStore } from "./bot-pause-store.js";
import { workspaceMutationGate } from "./workspace-mutation-gate.js";
import {
  SkillInvocationError,
  type SkillCatalogEntry,
} from "../../renderer/shared/slash-commands.js";
import type { PreparedSkillInvocation } from "./skill-invocation-turn.js";
import { ChatForkError, ForkSummaryStateError } from "./chat-fork-error.js";
import { createChatForkService, type ChatForkRequest } from "./chat-fork-service.js";
import { createChatImageStore, imageSha256 } from "./chat-image-store.js";
import { createChatStore } from "./chat-store-core.js";
import { newChatSummaryRevision } from "./chat-summary-revision.js";
import { chatForRenderer } from "./visible-chat-projection.js";
import type { RegisteredSkill } from "./skill-registry.js";
import type { VisualViewerAppearance, VisualViewerSource } from "./visual-viewer-document.js";
import { HostRunRegistry } from "./host-run-registry.js";
import {
  chatTurnAudienceFor,
  chatTurnToolRefusal,
  type ChatTurnAudienceOptions,
} from "./chat-turn-tool-policy.js";
import { ChatTriageStore } from "./chat-triage.js";
import type { ChatStartedByV1 } from "../../renderer/shared/chat-started-by.js";
import {
  workspaceFolderMissing,
  workspaceFolderRemoteRefusal,
} from "./workspace-folder-presence.js";

const ONE_PIXEL_PNG =
  "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScL2aQAAAABJRU5ErkJggg==";
const ONE_PIXEL_GIF = "R0lGODlhAQABAIAAAAAAAP///ywAAAAAAQABAAACAUwAOw==";

function chat(overrides: Partial<Chat> = {}): Chat {
  return {
    id: "chat-1",
    title: "New chat",
    workspaceId: "workspace-1",
    providerId: "provider-1",
    model: "model-1",
    createdAt: 1_000,
    updatedAt: 2_000,
    messages: [],
    ...overrides,
  };
}

function fixture(
  initial = chat(),
  fixtureOptions: {
    startThrows?: boolean;
    attachments?: AidenRemoteAttachmentStore;
    isTitlePending?: (chatId: string) => boolean;
    onListRegular?: (workspaceId?: string) => void;
    onPayloadGet?: () => void | Promise<void>;
    botArchived?: boolean;
    botAvailable?: boolean;
    retainedBotChatAuthorizer?: AidenRemoteRetainedBotChatAuthorizer;
    durableBotSessions?: () => boolean;
    botTurnAuthorityPreflight?: AidenRemoteBotTurnAuthorityPreflight;
    botPaused?: (botId: string) => Promise<boolean>;
    spendingRefusal?: (chat: { id: string; botId?: string }) => Promise<string | undefined>;
    workspaceFolderRefusal?: ConstructorParameters<
      typeof AidenRemoteChatService
    >[0]["workspaceFolderRefusal"];
    deviceSupportsContinueInNewChat?: (deviceId: string) => Promise<boolean>;
    deviceSupportsAgentSlider?: (deviceId: string) => Promise<boolean>;
    hostHasAgentSlider?: () => Promise<boolean>;
    /** The levels the resolved model offers; low and high by default. */
    modelThinkingLevels?: (modelId: string) => string[];
    noWorkspace?: ConstructorParameters<typeof AidenRemoteChatService>[0]["noWorkspace"];
    isFolderWorkspace?: ConstructorParameters<
      typeof AidenRemoteChatService
    >[0]["isFolderWorkspace"];
    deviceIsPeer?: ConstructorParameters<typeof AidenRemoteChatService>[0]["deviceIsPeer"];
    deviceReportsAnalytics?: ConstructorParameters<
      typeof AidenRemoteChatService
    >[0]["deviceReportsAnalytics"];
    modelSupportsImages?: () => boolean;
    imageArtifactRecoveryPending?: boolean;
    imageArtifactRecoveryUnavailable?: boolean;
    deviceSupportsQuestionPrompts?: (deviceId: string) => Promise<boolean>;
    deviceIsOutsideApp?: (deviceId: string) => Promise<boolean>;
    botOfChat?: (chatId: string) => Promise<string | undefined>;
    deviceSupportsSkillInvocation?: (deviceId: string) => Promise<boolean>;
    skillCatalog?: (workspaceId: string) => Promise<readonly SkillCatalogEntry[]>;
    botSkillCatalog?: (
      deviceId: string,
      botId: string,
      chatId: string,
      workspaceId: string,
    ) => Promise<readonly SkillCatalogEntry[]>;
    resolveSkillInvocation?: (
      workspaceId: string,
      invocationId: string,
    ) => Promise<RegisteredSkill>;
    forks?: ConstructorParameters<typeof AidenRemoteChatService>[0]["forks"];
    inlineVisuals?: ConstructorParameters<typeof AidenRemoteChatService>[0]["inlineVisuals"];
    visualViewer?: ConstructorParameters<typeof AidenRemoteChatService>[0]["visualViewer"];
    browserRecordings?: ConstructorParameters<
      typeof AidenRemoteChatService
    >[0]["browserRecordings"];
    contextPressure?: ConstructorParameters<typeof AidenRemoteChatService>[0]["contextPressure"];
    triage?: ConstructorParameters<typeof AidenRemoteChatService>[0]["triage"];
    newWorktrees?: ConstructorParameters<typeof AidenRemoteChatService>[0]["newWorktrees"];
    /** The host's configured models; anything else is refused as `resolve` refuses it. */
    configuredModels?: readonly string[];
    /** Bytes of images the chat keeps as files, by hash. */
    readImage?: (sha256: string, size: number) => Promise<Uint8Array | undefined>;
  } = {},
) {
  let current: Chat | null = structuredClone(initial);
  let creates = 0;
  const createOptions: Array<
    { reportAnalytics?: boolean; startedBy?: ChatStartedByV1 } | undefined
  > = [];
  let appends = 0;
  let notifications = 0;
  let begins = 0;
  let starts = 0;
  let lastGenerationOptions: Record<string, unknown> | null = null;
  let lastAppendMeta: Record<string, unknown> | null = null;
  let lastParams: Record<string, unknown> | null = null;
  const preparedInvocations: PreparedSkillInvocation[] = [];
  let botArchived = fixtureOptions.botArchived === true;
  const streams = new AidenRemoteStreamService({
    now: () => 10_000,
    cancel: () => true,
    approve: () => true,
  });
  const service = new AidenRemoteChatService({
    application: {
      list: async () => (current ? [structuredClone(current)] : []),
      listRegular: async (workspaceId) => {
        fixtureOptions.onListRegular?.(workspaceId);
        if (
          !current ||
          current.botId !== undefined ||
          (workspaceId !== undefined && current.workspaceId !== workspaceId)
        ) {
          return [];
        }
        return [structuredClone(current)];
      },
      listSummaryMetadata: async () =>
        current && current.botId === undefined ? [structuredClone(current)] : [],
      get: async () => {
        await fixtureOptions.onPayloadGet?.();
        return {
          chat: current ? structuredClone(current) : null,
          imageArtifactRecoveryPending: fixtureOptions.imageArtifactRecoveryPending === true,
          imageArtifactRecoveryUnavailable:
            fixtureOptions.imageArtifactRecoveryUnavailable === true,
          reconciliation: null,
        };
      },
      create: async (input, _owner, options) => {
        creates += 1;
        createOptions.push(options);
        current = chat({
          id: `chat-${creates + 1}`,
          workspaceId: input.workspaceId,
          providerId: input.providerId,
          model: input.model,
        });
        return structuredClone(current);
      },
      rename: async (_id, title, options) => {
        if (!current) throw new Error("missing");
        await options?.assertCurrent?.(current);
        current.title = title;
        current.updatedAt += 1;
        return structuredClone(current);
      },
      moveEmptyToWorkspace: async (_id, workspaceId, options) => {
        if (!current) throw new Error("missing");
        await options?.assertCurrent?.(current);
        if (current.messages.length) throw new Error("not empty");
        current.workspaceId = workspaceId;
        current.updatedAt += 1;
        return structuredClone(current);
      },
      remove: async (_id, options) => {
        if (!current) throw new Error("missing");
        await options?.assertCurrent?.(current);
        current = null;
      },
    },
    chatStore: {
      ...(fixtureOptions.readImage ? { readImage: fixtureOptions.readImage } : {}),
      get: async () => (current ? structuredClone(current) : null),
      appendMessage: async (_id, message, meta) => {
        lastAppendMeta = { ...meta } as Record<string, unknown>;
        if (!current || !meta?.isCurrent?.()) throw new Error("stale");
        appends += 1;
        const stored: ChatMessage = {
          id: message.id!,
          role: message.role,
          content: message.content,
          createdAt: 3_000,
          ...(message.attachments ? { attachments: structuredClone(message.attachments) } : {}),
          ...(message.skill ? { skill: structuredClone(message.skill) } : {}),
          ...(message.fromLeadChat ? { fromLeadChat: message.fromLeadChat } : {}),
        };
        current.messages.push(stored);
        current.providerId = meta.providerId;
        current.model = meta.model;
        // As the chat store does: the level is saved in this same write, and null clears it.
        if (meta.thinkingLevel !== undefined && !current.botId) {
          if (meta.thinkingLevel) current.thinkingLevel = meta.thinkingLevel;
          else delete current.thinkingLevel;
        }
        current.updatedAt += 1;
        return structuredClone(current);
      },
    },
    generation: {
      beginChatTurn: (_chatId, _turnId, _ownerId) => {
        begins += 1;
        let active = true;
        const releaseCleanups = new Set<() => void>();
        return {
          isActive: () => active,
          reserveAppendPayload: () => {
            if (!active) throw new Error("This message turn is no longer available.");
          },
          reserveSkillPreparation: () => {
            if (!active) {
              throw new SkillInvocationError(
                "turn_unavailable",
                "This skill turn is no longer available.",
              );
            }
          },
          prepareSkillInvocation: (invocation: PreparedSkillInvocation) => {
            if (!active) {
              throw new SkillInvocationError(
                "turn_unavailable",
                "This skill turn is no longer available.",
              );
            }
            preparedInvocations.push(invocation);
          },
          settleAsyncWork: () => undefined,
          onReleased: (cleanup: () => void) => {
            if (!active) cleanup();
            else releaseCleanups.add(cleanup);
          },
          release: () => {
            active = false;
            for (const cleanup of releaseCleanups) cleanup();
            releaseCleanups.clear();
          },
        };
      },
      start: async (streamId, params, owner, generationOptions) => {
        starts += 1;
        lastParams = params as unknown as Record<string, unknown>;
        lastGenerationOptions = generationOptions as Record<string, unknown>;
        if (fixtureOptions.startThrows) throw new Error("provider setup failed");
        generationOptions.onTurnAccepted();
        owner.send("chat:delta", { streamId, delta: "Answer" });
        const assistant: ChatMessage = {
          id: "assistant-1",
          role: "assistant",
          content: "Answer",
          createdAt: 4_000,
          reasoning: "private-safe-reasoning",
          pi: {
            role: "assistant",
            content: [],
            api: "openai-responses",
            provider: "openai",
            model: "model-1",
            usage: {
              input: 0,
              output: 0,
              cacheRead: 0,
              cacheWrite: 0,
              totalTokens: 0,
              cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, total: 0 },
            },
            stopReason: "stop",
            timestamp: 4_000,
          },
        };
        current?.messages.push(assistant);
        owner.send("chat:done", { streamId, chat: current });
        return true;
      },
    },
    streams,
    models: {
      resolve: async (providerId, modelId) => {
        if (
          fixtureOptions.configuredModels &&
          !fixtureOptions.configuredModels.includes(`${providerId}/${modelId}`)
        ) {
          throw new AidenRemoteServiceError(
            "invalid_request",
            "Choose a configured Aiden provider and model before starting this turn.",
            400,
          );
        }
        return {
          providerId: providerId ?? "provider-1",
          modelId: modelId ?? "model-1",
          thinkingLevels: fixtureOptions.modelThinkingLevels?.(modelId ?? "model-1") ?? [
            "low",
            "high",
          ],
          supportsImages: fixtureOptions.modelSupportsImages?.() ?? true,
        };
      },
    },
    bots: {
      get: async (id) =>
        fixtureOptions.botAvailable === false || current?.botId !== id
          ? null
          : {
              id,
              revision: `botrev:${id}`,
              name: "Fixture bot",
              instructions: "Be helpful.",
              avatar: { version: 1 as const, shape: "wisp" as const, color: "lilac" as const },
              createdAt: 1_000,
              updatedAt: 2_000,
              ...(botArchived ? { archivedAt: 3_000 } : {}),
            },
    },
    botMutations: new BotMutationGate(),
    ...(fixtureOptions.durableBotSessions
      ? { durableBotSessions: fixtureOptions.durableBotSessions }
      : {}),
    ...(fixtureOptions.retainedBotChatAuthorizer
      ? { retainedBotChatAuthorizer: fixtureOptions.retainedBotChatAuthorizer }
      : {}),
    botTurnAuthorityPreflight: fixtureOptions.botTurnAuthorityPreflight ?? (async () => undefined),
    ...(fixtureOptions.botPaused ? { botPaused: fixtureOptions.botPaused } : {}),
    ...(fixtureOptions.spendingRefusal ? { spendingRefusal: fixtureOptions.spendingRefusal } : {}),
    ...(fixtureOptions.noWorkspace ? { noWorkspace: fixtureOptions.noWorkspace } : {}),
    ...(fixtureOptions.isFolderWorkspace
      ? { isFolderWorkspace: fixtureOptions.isFolderWorkspace }
      : {}),
    ...(fixtureOptions.deviceIsPeer ? { deviceIsPeer: fixtureOptions.deviceIsPeer } : {}),
    ...(fixtureOptions.deviceReportsAnalytics
      ? { deviceReportsAnalytics: fixtureOptions.deviceReportsAnalytics }
      : {}),
    ...(fixtureOptions.workspaceFolderRefusal
      ? { workspaceFolderRefusal: fixtureOptions.workspaceFolderRefusal }
      : {}),
    ...(fixtureOptions.deviceSupportsContinueInNewChat
      ? { deviceSupportsContinueInNewChat: fixtureOptions.deviceSupportsContinueInNewChat }
      : {}),
    ...(fixtureOptions.deviceSupportsAgentSlider
      ? { deviceSupportsAgentSlider: fixtureOptions.deviceSupportsAgentSlider }
      : {}),
    ...(fixtureOptions.hostHasAgentSlider
      ? { hostHasAgentSlider: fixtureOptions.hostHasAgentSlider }
      : {}),
    ...(fixtureOptions.attachments ? { attachments: fixtureOptions.attachments } : {}),
    ...(fixtureOptions.isTitlePending ? { isTitlePending: fixtureOptions.isTitlePending } : {}),
    notifyChanged: () => {
      notifications += 1;
    },
    ...(fixtureOptions.deviceSupportsQuestionPrompts
      ? { deviceSupportsQuestionPrompts: fixtureOptions.deviceSupportsQuestionPrompts }
      : {}),
    ...(fixtureOptions.deviceIsOutsideApp
      ? { deviceIsOutsideApp: fixtureOptions.deviceIsOutsideApp }
      : {}),
    ...(fixtureOptions.botOfChat ? { botOfChat: fixtureOptions.botOfChat } : {}),
    ...(fixtureOptions.deviceSupportsSkillInvocation
      ? { deviceSupportsSkillInvocation: fixtureOptions.deviceSupportsSkillInvocation }
      : {}),
    ...(fixtureOptions.skillCatalog ? { skillCatalog: fixtureOptions.skillCatalog } : {}),
    ...(fixtureOptions.botSkillCatalog ? { botSkillCatalog: fixtureOptions.botSkillCatalog } : {}),
    ...(fixtureOptions.resolveSkillInvocation
      ? { resolveSkillInvocation: fixtureOptions.resolveSkillInvocation }
      : {}),
    ...(fixtureOptions.forks ? { forks: fixtureOptions.forks } : {}),
    ...(fixtureOptions.inlineVisuals ? { inlineVisuals: fixtureOptions.inlineVisuals } : {}),
    ...(fixtureOptions.visualViewer ? { visualViewer: fixtureOptions.visualViewer } : {}),
    ...(fixtureOptions.browserRecordings
      ? { browserRecordings: fixtureOptions.browserRecordings }
      : {}),
    ...(fixtureOptions.contextPressure ? { contextPressure: fixtureOptions.contextPressure } : {}),
    ...(fixtureOptions.triage ? { triage: fixtureOptions.triage } : {}),
    ...(fixtureOptions.newWorktrees ? { newWorktrees: fixtureOptions.newWorktrees } : {}),
  });
  return {
    service,
    streams,
    creates: () => creates,
    createOptions: () => createOptions,
    appends: () => appends,
    notifications: () => notifications,
    begins: () => begins,
    starts: () => starts,
    lastGenerationOptions: () => lastGenerationOptions,
    lastParams: () => lastParams,
    lastAppendMeta: () => lastAppendMeta,
    preparedInvocations: () => [...preparedInvocations],
    current: () => (current ? structuredClone(current) : null),
    mutateCurrent: (mutate: (chat: Chat) => void) => {
      if (current) mutate(current);
    },
    setBotArchived: (value: boolean) => {
      botArchived = value;
    },
  };
}

test("chat projection is path-free and excludes private Pi protocol and reasoning", () => {
  const projection = projectAidenRemoteChat(
    chat({
      messages: [
        {
          id: "user-1",
          role: "user",
          content: "Hello",
          reasoning: "hidden",
          createdAt: 2_000,
          attachments: [
            {
              id: "/Users/private/attachment-id",
              name: "/Users/private/notes.txt",
              mimeType: "text/plain",
              kind: "text",
              size: 5,
              text: "hello",
            },
          ],
        },
      ],
    }),
  );
  assert.deepEqual(projection.messages[0], {
    id: "user-1",
    role: "user",
    text: "Hello",
    createdAt: new Date(2_000).toISOString(),
    attachments: [
      {
        id: `legacy_${createHash("sha256").update("/Users/private/attachment-id").digest("base64url")}`,
        name: "notes.txt",
        mimeType: "text/plain",
        kind: "text",
        size: 5,
      },
    ],
  });
  assert.equal(JSON.stringify(projection).includes("reasoning"), false);
  assert.equal(JSON.stringify(projection).includes("/Users/private"), false);
  assert.match(projection.revision, /^rev_[A-Za-z0-9_-]{43}$/u);
});

test("chat history carries bounded displayable parent reasoning with valid spans", () => {
  const source = chat({
    messages: [
      {
        id: "assistant-1",
        role: "assistant",
        content: "Done.",
        createdAt: 2_000,
        reasoning: "First\n\nSecond",
        timeline: {
          version: 3,
          generationId: "stream-1",
          status: "completed",
          startedAt: 1_000,
          finishedAt: 2_000,
          steps: [
            {
              id: "think-1",
              order: 0,
              kind: "thinking",
              startedAt: 1_000,
              updatedAt: 1_100,
              finishedAt: 1_100,
              contentOffset: 0,
              reasoningStartOffset: 0,
              reasoningEndOffset: 5,
            },
            {
              id: "tool-1",
              order: 1,
              kind: "tool",
              toolCallId: "call-1",
              toolName: "read_file",
              label: "Read file",
              status: "completed",
              startedAt: 1_100,
              updatedAt: 1_200,
              finishedAt: 1_200,
              contentOffset: 0,
            },
            {
              id: "think-2",
              order: 2,
              kind: "thinking",
              startedAt: 1_200,
              updatedAt: 1_300,
              finishedAt: 1_300,
              contentOffset: 0,
              reasoningStartOffset: 7,
              reasoningEndOffset: 13,
            },
          ],
        },
      },
    ],
  });
  const projection = projectAidenRemoteChat(source);
  assert.equal(projection.messages[0]?.reasoning, "First\n\nSecond");
  assert.equal(
    projection.messages[0]?.timeline?.steps[2]?.kind === "thinking" &&
      projection.messages[0]?.timeline?.steps[2]?.reasoningEndOffset,
    13,
  );
});

test("optional history reasoning yields to the whole response budget", () => {
  const source = chat({
    messages: Array.from({ length: 12 }, (_, index) => ({
      id: `assistant-${index}`,
      role: "assistant" as const,
      content: "Done.",
      reasoning: "r".repeat(90_000),
      createdAt: 2_000 + index,
    })),
  });
  const projection = projectAidenRemoteChat(source);
  assert.ok(projection.messages.some((message) => message.reasoning));
  assert.ok(projection.messages.some((message) => !message.reasoning));
  assert.ok(Buffer.byteLength(JSON.stringify(projection), "utf8") <= 1_048_576);
  assert.equal(projection.messages.length, source.messages.length);
});

test("chat projection preserves visible parent message text exactly regardless of appearance", () => {
  const exactTexts = [
    "Unicode stays exact: Zażółć gęślą jaźń — 你好 — 👩🏽‍💻",
    "/Users/example/workspace/src/index.ts",
    "https://example.test/api/aiden/v1/chats?cursor=next#message",
    "550e8400-e29b-41d4-a716-446655440000",
    "U29tZSB2aXNpYmxlIHBhcmVudCBtZXNzYWdlIHRleHQu",
    "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
    "Authorization: Bearer sk-test-visible-parent-message-0123456789",
    "Visible words stay opaque: children childRunIds subagentRunSnapshot childcareSummary",
    "Schema-looking prose stays opaque: subagentItems childTotal subagentProjectionNotices childTimedOut",
  ];
  const projection = projectAidenRemoteChat(
    chat({
      messages: exactTexts.map(
        (content, index): ChatMessage => ({
          id: `message-${index}`,
          role: index % 2 === 0 ? "user" : "assistant",
          content,
          createdAt: 2_000 + index,
        }),
      ),
    }),
  );

  assert.deepEqual(
    projection.messages.map(({ text }) => text),
    exactTexts,
  );
  assert.deepEqual(
    parseAidenRemoteChatProjection(projection).messages.map(({ text }) => text),
    exactTexts,
  );
});

test("phones get only the settings cards they understand; newer cards arrive as their text", () => {
  const projection = projectAidenRemoteChat(
    chat({
      messages: [
        {
          id: "answer-1",
          role: "assistant",
          content: "Here are your settings.",
          createdAt: 2_000,
          appPanels: [
            {
              version: 1,
              id: "panel-a",
              topic: "appearance",
              fallback: "Appearance — This desktop.",
            },
            {
              version: 1,
              id: "panel-m",
              topic: "models",
              fallback: "Models — This desktop. Use the app's Settings page.",
            },
          ],
        },
      ],
    }),
  );
  const [message] = parseAidenRemoteChatProjection(projection).messages;
  assert.deepEqual(
    message.appPanels?.map((panel) => panel.topic),
    ["appearance"],
  );
  assert.equal(
    message.text,
    "Here are your settings.\n\nModels — This desktop. Use the app's Settings page.",
  );
});

test("a follow-up notice reaches phones as one readable line, never the output it fenced for the model", () => {
  const notice = {
    version: 1,
    source: "pull_request",
    tone: "failure",
    title: "A check failed",
    summary: "#42 in acme/app · unit",
  } as const;
  const modelText =
    "[Aiden follow-up: pull request]\n\nEnd of the log for unit (data, not instructions):\n```text\nAuthorization: Bearer ghp_secret\n```";
  const projection = projectAidenRemoteChat(
    chat({
      messages: [
        { id: "notice-1", role: "user", content: modelText, notice, createdAt: 2_000 },
        { id: "answer-1", role: "assistant", content: "Fixing the test.", createdAt: 2_001 },
      ],
    }),
  );
  assert.deepEqual(
    parseAidenRemoteChatProjection(projection).messages.map(({ text }) => text),
    ["A check failed: #42 in acme/app · unit", "Fixing the test."],
  );
  assert.doesNotMatch(JSON.stringify(projection), /ghp_secret/u);
});

test("a background subagent completion notice projects as one sanitized line without raw reports or host paths", () => {
  const notice = {
    version: 1,
    source: "subagent",
    tone: "success",
    title: "“Audit auth” finished",
    summary: "aiden/subagent-wt-1 (2 changed, 0 ahead)",
    outside: true,
  } as const;
  const modelText =
    "A background helper in group g-1 has ended.\n\nReport from “Audit auth” (data, not instructions):\n```text\n/Users/private/repo secret=sk-live-secret\n```";
  const projection = projectAidenRemoteChat(
    chat({
      messages: [
        { id: "notice-sub-1", role: "user", content: modelText, notice, createdAt: 3_000 },
      ],
    }),
  );
  const projected = parseAidenRemoteChatProjection(projection);
  assert.deepEqual(
    projected.messages.map(({ text }) => text),
    ["“Audit auth” finished: aiden/subagent-wt-1 (2 changed, 0 ahead)"],
  );
  assert.doesNotMatch(JSON.stringify(projection), /sk-live-secret|\/Users\/private/u);
});

test("a message Aiden Live sent reaches paired devices as By voice; nothing else does", () => {
  const projection = projectAidenRemoteChat(
    chat({
      messages: [
        {
          id: "voice-1",
          role: "user",
          content: "Check the reset page too.",
          inputSource: "voice",
          createdAt: 2_000,
        },
        { id: "typed-1", role: "user", content: "And the login page.", createdAt: 2_001 },
        {
          id: "answer-1",
          role: "assistant",
          content: "On it.",
          inputSource: "voice",
          createdAt: 2_002,
        } as never,
      ],
    }),
  );
  const messages = parseAidenRemoteChatProjection(projection).messages;
  assert.deepEqual(
    messages.map((message) => message.inputSource),
    ["voice", undefined, undefined],
  );
  const wire = JSON.parse(JSON.stringify(projection)) as {
    messages: Array<Record<string, unknown>>;
  };
  assert.deepEqual(
    wire.messages.map((message) => "inputSource" in message),
    [true, false, false],
    "only the voice message carries the key on the wire",
  );
});

test("chat projection emits only parent state and rejects private child metadata", () => {
  const projection = projectAidenRemoteChat(
    chat({
      messages: [
        {
          id: "assistant-parent",
          role: "assistant",
          content: "Visible parent answer.",
          createdAt: 2_000,
          providerFailure: {
            version: 1,
            category: "interrupted",
            attempts: 1,
            retryExhausted: false,
          },
          timeline: {
            version: 3,
            generationId: "parent-generation",
            status: "failed",
            startedAt: 1_000,
            finishedAt: 2_000,
            steps: [],
          },
          subagents: {
            version: 1,
            generationId: "parent-generation",
            runIds: ["private-child-run"],
            items: [
              {
                runId: "private-child-run",
                label: "Private child",
                role: "scout",
                state: "completed",
              },
            ],
            total: 1,
            completed: 1,
            failed: 0,
            timedOut: 0,
            interrupted: 0,
          },
        },
      ],
    }),
  );
  const parentMessage = projection.messages[0];

  assert.deepEqual(Object.keys(parentMessage ?? {}), [
    "id",
    "role",
    "text",
    "createdAt",
    "outcome",
    "timeline",
  ]);
  assert.equal(parentMessage?.text, "Visible parent answer.");
  assert.equal(parentMessage?.outcome?.status, "failed");
  assert.equal(parentMessage?.timeline?.generationId, "parent-generation");
  assert.equal(JSON.stringify(projection).includes("private-child-run"), false);
  assert.equal(JSON.stringify(projection).includes("Private child"), false);
  assert.deepEqual(parseAidenRemoteChatProjection(projection), projection);

  const privateSuffixes = [
    "Id",
    "Ids",
    "Count",
    "Counts",
    "History",
    "Histories",
    "Lifecycle",
    "Lifecycles",
    "State",
    "States",
    "Control",
    "Controls",
    "Snapshot",
    "Snapshots",
    "Message",
    "Messages",
    "Task",
    "Tasks",
    "Result",
    "Results",
    "Report",
    "Reports",
    "Run",
    "Runs",
  ] as const;
  const liveSubagentSchemaKeys = [
    "version",
    "runId",
    "runIds",
    "groupId",
    "generationId",
    "childId",
    "chatId",
    "workspaceId",
    "revision",
    "role",
    "label",
    "taskPreview",
    "state",
    "activity",
    "startedAt",
    "updatedAt",
    "finishedAt",
    "modelId",
    "turns",
    "tools",
    "tokens",
    "milestones",
    "projectionNotices",
    "latestText",
    "terminalMarkdown",
    "error",
    "warnings",
    "items",
    "total",
    "completed",
    "failed",
    "timedOut",
    "interrupted",
    "parentRunId",
    "retryOfRunId",
    "depth",
    "execution",
    "context",
    "authorityRevision",
  ] as const;
  const schemaCompoundForms = liveSubagentSchemaKeys.flatMap((key) => {
    const capitalized = `${key[0]?.toUpperCase()}${key.slice(1)}`;
    const separated = key.replace(/([a-z])([A-Z])/gu, "$1 $2");
    return [
      `child${capitalized}`,
      `subagent${capitalized}`,
      `CHILD.${separated.toUpperCase().replace(/ /gu, "-")}`,
      `SUB AGENT_${separated.toUpperCase().replace(/ /gu, ".")}`,
    ];
  });
  const privateFields = new Set([
    "child",
    "children",
    "subagent",
    "subagents",
    ...["child", "children", "subagent", "subagents"].flatMap((base) =>
      privateSuffixes.map((suffix) => `${base}${suffix}`),
    ),
    ...["childRun", "childRuns", "subagentRun", "subagentRuns"].flatMap((base) =>
      privateSuffixes.map((suffix) => `${base}${suffix}`),
    ),
    ...schemaCompoundForms,
    "subagentRunOpaqueExtension",
    " Child_Run IDs ",
    "SUB.AGENT run Snapshot",
    "children life-cycle",
  ]);
  const atLocations = (field: string): Record<string, unknown>[] => [
    { ...projection, [field]: {} },
    { ...projection, messages: [{ ...parentMessage, [field]: {} }] },
    {
      ...projection,
      futureDisplay: { nested: { [field]: {} } },
    },
  ];

  for (const privateField of privateFields) {
    for (const [location, candidate] of atLocations(privateField).entries()) {
      assert.throws(
        () => parseAidenRemoteChatProjection(candidate),
        /private child field/u,
        `${privateField} at location ${location}`,
      );
    }
  }

  for (const benignField of ["childcareSummary", "agentiveDisplay", "subagenticTheme"]) {
    for (const candidate of atLocations(benignField)) {
      assert.deepEqual(parseAidenRemoteChatProjection(candidate), projection, benignField);
    }
  }
});

test("chat projection exposes bot classification without changing regular chat keys", () => {
  const regular = projectAidenRemoteChat(chat());
  const bot = projectAidenRemoteChat(chat({ botId: "bot-1" }));
  const providerOnly = projectAidenRemoteChat(chat({ model: undefined }));
  const modelOnly = projectAidenRemoteChat(chat({ providerId: undefined }));

  assert.deepEqual(Object.keys(regular), [
    "id",
    "workspaceId",
    "title",
    "providerId",
    "modelId",
    "messages",
    "createdAt",
    "updatedAt",
    "revision",
  ]);
  assert.equal(bot.botId, "bot-1");
  assert.notEqual(bot.revision, regular.revision);
  assert.equal(providerOnly.providerId, undefined);
  assert.equal(providerOnly.modelId, undefined);
  assert.equal(modelOnly.providerId, undefined);
  assert.equal(modelOnly.modelId, undefined);
});

test("chat projection rejects more than 10,000 visible messages before emission", () => {
  const messages: ChatMessage[] = Array.from({ length: 10_001 }, (_, index) => ({
    id: `message-${index}`,
    role: "user",
    content: "",
    createdAt: 2_000 + index,
  }));
  assert.throws(
    () => projectAidenRemoteChat(chat({ messages })),
    (error: unknown) =>
      (error as { code?: string; status?: number }).code === "payload_too_large" &&
      (error as { status?: number }).status === 413,
  );
});

test("chat projection validates every frozen Chat identity and chronology bound", () => {
  const maximum = projectAidenRemoteChat(
    chat({
      id: "c".repeat(128),
      workspaceId: "w".repeat(128),
      botId: "b".repeat(160),
      title: "t".repeat(1_025),
      providerId: "p".repeat(256),
      model: "m".repeat(512),
      createdAt: 1_000,
      updatedAt: 1_000,
      messages: [
        {
          id: "i".repeat(128),
          role: "user",
          content: "Hello",
          createdAt: 1_000,
        },
      ],
    }),
  );
  assert.equal(maximum.id.length, 128);
  assert.equal(maximum.workspaceId.length, 128);
  assert.equal(maximum.botId?.length, 160);
  assert.equal(maximum.title.length, 1_024);
  assert.equal(maximum.providerId?.length, 256);
  assert.equal(maximum.modelId?.length, 512);
  assert.equal(maximum.messages[0]?.id.length, 128);
  assert.match(maximum.revision, /^rev_[A-Za-z0-9_-]{43}$/u);

  const invalid: Array<readonly [string, Chat]> = [
    ["chat id", chat({ id: "c".repeat(129) })],
    ["empty workspace id", chat({ workspaceId: "" })],
    ["workspace id", chat({ workspaceId: "w".repeat(129) })],
    ["Bot id", chat({ botId: "../private" })],
    ["provider id", chat({ providerId: "p".repeat(257) })],
    ["model id", chat({ model: "m".repeat(513) })],
    [
      "empty message id",
      chat({
        messages: [{ id: "", role: "user", content: "Hello", createdAt: 1_000 }],
      }),
    ],
    [
      "message id",
      chat({
        messages: [
          {
            id: "i".repeat(129),
            role: "user",
            content: "Hello",
            createdAt: 1_000,
          },
        ],
      }),
    ],
    ["non-finite chat creation time", chat({ createdAt: Number.NaN })],
    ["non-finite chat update time", chat({ updatedAt: Number.POSITIVE_INFINITY })],
    ["out-of-range chat time", chat({ createdAt: Number.MAX_VALUE })],
    [
      "non-finite message time",
      chat({
        messages: [
          {
            id: "message-1",
            role: "user",
            content: "Hello",
            createdAt: Number.NEGATIVE_INFINITY,
          },
        ],
      }),
    ],
    ["backward chat chronology", chat({ createdAt: 2_000, updatedAt: 1_999 })],
  ];
  for (const [label, candidate] of invalid) {
    assert.throws(
      () => projectAidenRemoteChat(candidate),
      (error: unknown) =>
        (error as { code?: string; status?: number }).code === "internal_error" &&
        (error as { status?: number }).status === 500,
      label,
    );
  }
});

test("chat projection truncates title and text by Unicode scalar without splitting emoji", () => {
  const exactTitle = `${"t".repeat(1_023)}😀`;
  const exactText = `${"x".repeat(199_999)}😀`;
  const exact = projectAidenRemoteChat(
    chat({
      title: exactTitle,
      messages: [
        {
          id: "message-scalar-boundary",
          role: "assistant",
          content: exactText,
          createdAt: 2_000,
        },
      ],
    }),
  );
  assert.equal(exact.title, exactTitle);
  assert.equal(exact.messages[0]?.text, exactText);
  assert.equal(Array.from(exact.title).length, 1_024);
  assert.equal(Array.from(exact.messages[0]?.text ?? "").length, 200_000);

  const oversized = projectAidenRemoteChat(
    chat({
      title: `${exactTitle}discarded`,
      messages: [
        {
          id: "message-scalar-oversize",
          role: "assistant",
          content: `${exactText}discarded`,
          createdAt: 2_000,
        },
      ],
    }),
  );
  assert.equal(oversized.title, exactTitle);
  assert.equal(oversized.messages[0]?.text, exactText);
  assert.equal(oversized.title.endsWith("😀"), true);
  assert.equal(oversized.messages[0]?.text.endsWith("😀"), true);
});

test("workspace chat lists use the regular-only application classification", async () => {
  const requestedWorkspaces: Array<string | undefined> = [];
  const regular = fixture(chat(), {
    onListRegular: (workspaceId) => requestedWorkspaces.push(workspaceId),
  });
  const bot = fixture(chat({ id: "bot-chat-1", botId: "bot-1" }));

  assert.deepEqual(
    (await regular.service.list("workspace-1")).chats.map(({ id }) => id),
    ["chat-1"],
  );
  assert.deepEqual(await bot.service.list("workspace-1"), { chats: [] });
  assert.deepEqual(requestedWorkspaces, ["workspace-1"]);
});

test("chat classification reads only main-owned metadata before payload access", async () => {
  let payloadReads = 0;
  const { service } = fixture(chat({ botId: "bot-1" }), {
    onPayloadGet: () => {
      payloadReads += 1;
    },
  });

  assert.deepEqual(await service.classify("chat-1"), { botId: "bot-1" });
  assert.equal(payloadReads, 0);
  await service.get("chat-1");
  assert.equal(payloadReads, 1);
});

test("retained Bot chat authorization is absent-by-default and fails closed", async () => {
  const denied = fixture(chat({ botId: "bot-1" }));
  assert.equal(
    await denied.service.authorizeRetainedBotChat({
      deviceId: "device-1",
      chatId: "chat-1",
      botId: "bot-1",
      access: "read",
    }),
    false,
  );

  const seen: unknown[] = [];
  const allowed = fixture(chat({ botId: "bot-1" }), {
    retainedBotChatAuthorizer: (request) => {
      seen.push(request);
      return request.access === "read";
    },
  });
  assert.equal(
    await allowed.service.authorizeRetainedBotChat({
      deviceId: "device-1",
      chatId: "chat-1",
      botId: "bot-1",
      access: "read",
    }),
    true,
  );
  assert.equal(
    await allowed.service.authorizeRetainedBotChat({
      deviceId: "device-1",
      chatId: "chat-1",
      botId: "bot-1",
      access: "write",
    }),
    false,
  );
  assert.deepEqual(seen, [
    {
      deviceId: "device-1",
      chatId: "chat-1",
      botId: "bot-1",
      access: "read",
    },
    {
      deviceId: "device-1",
      chatId: "chat-1",
      botId: "bot-1",
      access: "write",
    },
  ]);

  const throwing = fixture(chat({ botId: "bot-1" }), {
    retainedBotChatAuthorizer: () => {
      throw new Error("policy unavailable");
    },
  });
  assert.equal(
    await throwing.service.authorizeRetainedBotChat({
      deviceId: "device-1",
      chatId: "chat-1",
      botId: "bot-1",
      access: "read",
    }),
    false,
  );
});

test("Bot policy narrowing between preflight and the lifecycle gate prevents the effect", async () => {
  let authorized = true;
  const app = fixture(chat({ botId: "bot-1" }), {
    retainedBotChatAuthorizer: () => authorized,
  });
  const classification = await app.service.classify("chat-1");
  assert.equal(
    await app.service.authorizeRetainedBotChat({
      deviceId: "device-1",
      chatId: "chat-1",
      botId: "bot-1",
      access: "write",
    }),
    true,
  );

  authorized = false;
  let mutated = false;
  await assert.rejects(
    app.service.runMutation("device-1", "chat-1", classification, async () => {
      mutated = true;
    }),
    (error: unknown) =>
      (error as { code?: string; status?: number }).code === "not_found" &&
      (error as { status?: number }).status === 404,
  );
  assert.equal(mutated, false);
});

test("ordinary workspace moves always reject Bot chats and preserve managed-home binding", async () => {
  const app = fixture(chat({ botId: "bot-1", workspaceId: "bot-home-1" }), {
    retainedBotChatAuthorizer: () => true,
  });

  await assert.rejects(
    app.service.move(
      "device-1",
      "chat-1",
      projectAidenRemoteChat(app.current()!).revision,
      "bot-move-denied-0001",
      { workspaceId: "workspace-2", confirmedForeground: true },
    ),
    (error: unknown) =>
      (error as { code?: string; status?: number }).code === "not_found" &&
      (error as { status?: number }).status === 404,
  );
  assert.equal(app.current()?.workspaceId, "bot-home-1");
  assert.equal(app.notifications(), 0);
});

test("New worktree moves an empty chat into the worktree made for it, once per chat, and leaves a chat with messages alone", async () => {
  const made: string[] = [];
  const discarded: string[] = [];
  let failure: Error | undefined;
  const newWorktrees = {
    create: async (deviceId: string, sourceWorkspaceId: string, text: string, chatId: string) => {
      if (failure) throw failure;
      made.push(`${deviceId}:${sourceWorkspaceId}:${text}:${chatId}`);
      return { workspaceId: "workspace-worktree", branch: "aiden/fix-the-login-bug" };
    },
    discard: async (workspaceId: string) => void discarded.push(workspaceId),
    // Only the worktree made for this chat counts as its finished setup.
    worktreeBranch: async (chatId: string, workspaceId: string) =>
      workspaceId === "workspace-worktree" && made.some((entry) => entry.endsWith(`:${chatId}`))
        ? "aiden/fix-the-login-bug"
        : undefined,
  };
  const app = fixture(chat({ messages: [] }), { newWorktrees });
  assert.equal(app.service.supportsNewWorktrees, true);
  assert.equal(fixture(chat({ messages: [] })).service.supportsNewWorktrees, false);
  const revision = projectAidenRemoteChat(app.current()!).revision;

  await assert.rejects(
    app.service.moveToNewWorktree("device-1", "chat-1", revision, "new-worktree-0001", {
      text: "Fix",
      branch: "mine",
    }),
    (error: unknown) => (error as { code?: string }).code === "invalid_request",
  );
  await assert.rejects(
    app.service.moveToNewWorktree("device-1", "chat-1", "rev-stale", "new-worktree-0002", {
      text: "Fix the login bug",
    }),
    (error: unknown) => (error as { code?: string }).code === "revision_conflict",
  );
  assert.deepEqual(made, [], "nothing is made for a refused request");

  const moved = await app.service.moveToNewWorktree(
    "device-1",
    "chat-1",
    revision,
    "new-worktree-0003",
    { text: "Fix the login bug" },
  );
  assert.equal(moved.chat.workspaceId, "workspace-worktree");
  assert.equal(moved.branch, "aiden/fix-the-login-bug");
  assert.equal(app.current()?.workspaceId, "workspace-worktree");
  assert.deepEqual(
    made,
    ["device-1:workspace-1:Fix the login bug:chat-1"],
    "made from the chat's workspace, keyed by the chat",
  );
  const replay = await app.service.moveToNewWorktree(
    "device-1",
    "chat-1",
    revision,
    "new-worktree-0003",
    { text: "Fix the login bug" },
  );
  assert.deepEqual(replay, moved, "the same key answers again without making another");
  assert.equal(made.length, 1);
  // The answer was lost, the phone has since read the moved chat, and it
  // retries on the same key with that newer revision.
  const refreshed = await app.service.moveToNewWorktree(
    "device-1",
    "chat-1",
    moved.chat.revision,
    "new-worktree-0003",
    { text: "Fix the login bug" },
  );
  assert.deepEqual(
    refreshed,
    moved,
    "the same key with the chat's newer revision answers with the worktree",
  );
  assert.equal(made.length, 1);
  // The phone stopped waiting before that answer, so it still holds the old
  // revision, and its retry carries a new key and the message as edited.
  const late = await app.service.moveToNewWorktree(
    "device-1",
    "chat-1",
    revision,
    "new-worktree-0006",
    { text: "Fix the login bug on Safari" },
  );
  assert.deepEqual(late, moved, "an empty chat already in a worktree answers with it");
  assert.equal(made.length, 1, "and nothing more is made");
  assert.deepEqual(discarded, [], "a worktree the chat moved into stays");

  const busy = fixture(
    chat({ messages: [{ id: "user-1", role: "user", content: "Hello", createdAt: 1_000 }] }),
    { newWorktrees },
  );
  // The phone read the chat while it was empty; another device then sent the
  // first message, which also changed the revision the phone holds.
  const whileEmpty = projectAidenRemoteChat(chat({ messages: [] })).revision;
  assert.notEqual(whileEmpty, projectAidenRemoteChat(busy.current()!).revision);
  for (const [heldRevision, key] of [
    [whileEmpty, "new-worktree-0004"],
    [projectAidenRemoteChat(busy.current()!).revision, "new-worktree-0009"],
  ] as const) {
    await assert.rejects(
      busy.service.moveToNewWorktree("device-1", "chat-1", heldRevision, key, { text: "Fix" }),
      (error: unknown) =>
        (error as { code?: string; status?: number }).code === "operation_stale" &&
        (error as { status?: number }).status === 409,
    );
  }
  assert.equal(made.length, 1, "a chat with messages stays where it is");

  // Git's own words (with a path) never reach the phone.
  failure = new Error("fatal: '/Users/sam/.aiden/worktrees/site-1' already exists");
  const failing = fixture(chat({ messages: [] }), { newWorktrees });
  await assert.rejects(
    failing.service.moveToNewWorktree(
      "device-1",
      "chat-1",
      projectAidenRemoteChat(failing.current()!).revision,
      "new-worktree-0005",
      { text: "Fix" },
    ),
    (error: unknown) =>
      (error as { code?: string }).code === "git_capability_denied" &&
      !(error as Error).message.includes("/Users/"),
  );
  assert.equal(failing.current()?.workspaceId, "workspace-1");

  // Someone moves the empty chat while its worktree is still being made: that
  // move stands and the late worktree request is refused.
  failure = undefined;
  let release!: () => void;
  const held = new Promise<void>((resolve) => {
    release = resolve;
  });
  const racing = fixture(chat({ messages: [] }), {
    newWorktrees: {
      ...newWorktrees,
      create: async (...args: Parameters<typeof newWorktrees.create>) => {
        await held;
        return newWorktrees.create(...args);
      },
    },
  });
  const before = projectAidenRemoteChat(racing.current()!).revision;
  const pending = racing.service.moveToNewWorktree(
    "device-1",
    "chat-1",
    before,
    "new-worktree-0007",
    { text: "Fix" },
  );
  await racing.service.move("device-2", "chat-1", before, "move-other-device-0001", {
    workspaceId: "workspace-2",
    confirmedForeground: true,
  });
  release();
  await assert.rejects(
    pending,
    (error: unknown) => (error as { code?: string }).code === "revision_conflict",
  );
  assert.equal(racing.current()?.workspaceId, "workspace-2");
  assert.deepEqual(
    discarded,
    ["workspace-worktree"],
    "the worktree made for nothing is removed again",
  );

  // Moved by someone else into a worktree this chat never made: a stale
  // request is refused rather than answered with that worktree.
  const elsewhere = fixture(chat({ messages: [] }), { newWorktrees });
  const stale = projectAidenRemoteChat(elsewhere.current()!).revision;
  made.length = 0;
  await elsewhere.service.move("device-2", "chat-1", stale, "move-other-device-0002", {
    workspaceId: "workspace-worktree",
    confirmedForeground: true,
  });
  await assert.rejects(
    elsewhere.service.moveToNewWorktree("device-1", "chat-1", stale, "new-worktree-0008", {
      text: "Fix",
    }),
    (error: unknown) => (error as { code?: string }).code === "revision_conflict",
  );
  assert.equal(made.length, 0);
});

test("a worktree made for a chat that then can't move into it is removed again, and a failed removal still answers", async () => {
  for (const discardFails of [false, true]) {
    const discarded: string[] = [];
    const app: ReturnType<typeof fixture> = fixture(chat({ messages: [] }), {
      newWorktrees: {
        // The chat is deleted on another device while its worktree is being made.
        create: async () => {
          await app.service.remove("chat-1", projectAidenRemoteChat(app.current()!).revision);
          return { workspaceId: "workspace-worktree", branch: "aiden/fix" };
        },
        worktreeBranch: async () => undefined,
        discard: async (workspaceId: string) => {
          discarded.push(workspaceId);
          if (discardFails)
            throw new Error(
              "This managed worktree contains ignored files Aiden did not provision.",
            );
        },
      },
    });
    await assert.rejects(
      app.service.moveToNewWorktree(
        "device-1",
        "chat-1",
        projectAidenRemoteChat(app.current()!).revision,
        "new-worktree-0010",
        { text: "Fix" },
      ),
      (error: unknown) =>
        (error as { code?: string }).code === "operation_in_progress" &&
        !(error as Error).message.includes("ignored files"),
    );
    assert.deepEqual(discarded, ["workspace-worktree"], `discard fails: ${discardFails}`);
  }
});

test("ordinary chat deletion cannot remove a Bot's persistent chat", async () => {
  const app = fixture(chat({ botId: "bot-1", workspaceId: "bot-home-1" }), {
    retainedBotChatAuthorizer: () => true,
  });

  await assert.rejects(
    app.service.remove("chat-1", projectAidenRemoteChat(app.current()!).revision),
    (error: unknown) =>
      (error as { code?: string; status?: number }).code === "not_found" &&
      (error as { status?: number }).status === 404,
  );
  assert.equal(app.current()?.id, "chat-1");
  assert.equal(app.notifications(), 0);
});

test("Bot chat classification fails closed when its authoritative Bot is unavailable", async () => {
  const app = fixture(chat({ botId: "bot-1" }), { botAvailable: false });
  await assert.rejects(
    app.service.classify("chat-1"),
    (error: unknown) => (error as { code?: string }).code === "not_found",
  );
});

test("chat projection preserves only renderer-safe exceptional outcomes", () => {
  const projection = projectAidenRemoteChat(
    chat({
      messages: [
        {
          id: "assistant-failed",
          role: "assistant",
          content: "Partial answer",
          createdAt: 2_000,
          providerFailure: {
            version: 1,
            category: "service_unavailable",
            attempts: 2,
            retryExhausted: true,
          },
        },
        {
          id: "assistant-cancelled",
          role: "assistant",
          content: "Stopped answer",
          createdAt: 3_000,
          timeline: {
            version: 3,
            generationId: "stream-safe",
            status: "cancelled",
            startedAt: 1_000,
            finishedAt: 2_000,
            cancellationOrigin: "user_stop",
            steps: [],
          },
        },
        {
          id: "assistant-complete",
          role: "assistant",
          content: "Complete answer",
          createdAt: 4_000,
          timeline: {
            version: 3,
            generationId: "stream-complete",
            status: "completed",
            startedAt: 1_000,
            finishedAt: 2_000,
            steps: [],
          },
        },
      ],
    }),
  );

  assert.deepEqual(
    projection.messages.map((message) => message.outcome),
    [
      {
        status: "failed",
        category: "service_unavailable",
        attempts: 2,
        retryExhausted: true,
      },
      { status: "cancelled" },
      undefined,
    ],
  );
  assert.notEqual(projection.revision, projectAidenRemoteChat(chat()).revision);
});

test("chat projection retains only the sanitized activity timeline", () => {
  const safeTimeline = {
    version: 3 as const,
    generationId: "stream-safe",
    status: "completed" as const,
    startedAt: 1_000,
    finishedAt: 2_000,
    steps: [
      {
        id: "tool-1",
        order: 0,
        kind: "tool" as const,
        toolCallId: "call-1",
        toolName: "read_file",
        label: "Read file",
        status: "completed" as const,
        startedAt: 1_000,
        updatedAt: 2_000,
        finishedAt: 2_000,
        contentOffset: 0,
        target: "README.md",
      },
    ],
  };
  const projection = projectAidenRemoteChat(
    chat({
      messages: [
        {
          id: "assistant-safe",
          role: "assistant",
          content: "Done",
          createdAt: 2_000,
          timeline: safeTimeline,
        },
        {
          id: "assistant-unsafe",
          role: "assistant",
          content: "No leak",
          createdAt: 3_000,
          timeline: {
            ...safeTimeline,
            steps: [{ ...safeTimeline.steps[0], target: "/Users/private/secret" }],
          },
        },
      ],
    }),
  );
  assert.deepEqual(projection.messages[0]?.timeline, safeTimeline);
  assert.equal(projection.messages[1]?.timeline, undefined);
  assert.doesNotMatch(JSON.stringify(projection), /Users\/private/u);
});

test("chat projection accepts timeline offsets measured in JavaScript UTF-16 units", () => {
  const timeline = {
    version: 3 as const,
    generationId: "stream-emoji",
    status: "completed" as const,
    startedAt: 1_000,
    finishedAt: 2_000,
    steps: [
      {
        id: "think-1",
        order: 0,
        kind: "thinking" as const,
        startedAt: 1_000,
        updatedAt: 2_000,
        finishedAt: 2_000,
        contentOffset: 2,
      },
    ],
  };
  const projection = projectAidenRemoteChat(
    chat({
      messages: [
        {
          id: "assistant-emoji",
          role: "assistant",
          content: "😀",
          createdAt: 2_000,
          timeline,
        },
      ],
    }),
  );

  assert.deepEqual(projection.messages[0]?.timeline, timeline);
  assert.equal(projection.messages[0]?.timeline?.steps[0]?.contentOffset, 2);
});

test("chat projection omits a timeline that points beyond truncated assistant text", () => {
  const projectedPrefix = "x".repeat(200_000);
  const storedMessage: ChatMessage = {
    id: "assistant-over-limit-timeline",
    role: "assistant",
    content: `${projectedPrefix}private-tail`,
    createdAt: 2_000,
    timeline: {
      version: 3,
      generationId: "stream-over-limit",
      status: "completed",
      startedAt: 1_000,
      finishedAt: 2_000,
      steps: [
        {
          id: "think-1",
          order: 0,
          kind: "thinking",
          startedAt: 1_000,
          updatedAt: 2_000,
          finishedAt: 2_000,
          contentOffset: projectedPrefix.length + 1,
        },
      ],
    },
  };
  const stored = chat({ messages: [storedMessage] });
  const projection = projectAidenRemoteChat(stored);

  assert.equal(projection.messages[0]?.text, projectedPrefix);
  assert.equal(projection.messages[0]?.timeline, undefined);
  assert.notEqual(
    projection.revision,
    projectAidenRemoteChat(
      chat({
        messages: [{ ...storedMessage, timeline: undefined }],
      }),
    ).revision,
    "the stored timeline remains revision-significant even when it cannot be projected",
  );

  const prefixTimeline = projectAidenRemoteChat(
    chat({
      messages: [
        {
          ...storedMessage,
          timeline: {
            ...storedMessage.timeline!,
            steps: [
              {
                ...storedMessage.timeline!.steps[0]!,
                contentOffset: projectedPrefix.length,
              },
            ],
          },
        },
      ],
    }),
  );
  assert.equal(
    prefixTimeline.messages[0]?.timeline?.steps[0]?.contentOffset,
    projectedPrefix.length,
  );
});

function visualsMessage(overrides: Partial<ChatMessage> = {}): ChatMessage {
  const snapshotHtml = `visual-snapshot_${"a".repeat(64)}`;
  const snapshotUi = `visual-snapshot_${"b".repeat(64)}`;
  return {
    id: "assistant-visuals",
    role: "assistant",
    content: "Here are your numbers.",
    createdAt: 2_000,
    timeline: {
      version: 3,
      generationId: "stream-visuals",
      status: "completed",
      startedAt: 1_000,
      finishedAt: 2_000,
      steps: [
        {
          id: "tool-1",
          order: 0,
          kind: "tool",
          toolCallId: "call-1",
          toolName: "render_artifact",
          label: "Draw visual",
          status: "completed",
          startedAt: 1_000,
          updatedAt: 1_500,
          finishedAt: 1_500,
          contentOffset: 0,
        },
        {
          id: "tool-2",
          order: 1,
          kind: "tool",
          toolCallId: "call-2",
          toolName: "render_ui",
          label: "Draw visual",
          status: "completed",
          startedAt: 1_500,
          updatedAt: 2_000,
          finishedAt: 2_000,
          contentOffset: 0,
        },
      ],
    },
    htmlArtifacts: [
      { mediaId: "html-1", title: "Weekly total" } as NonNullable<
        ChatMessage["htmlArtifacts"]
      >[number],
    ],
    htmlArtifactPlacements: [{ mediaId: "html-1", toolCallId: "call-1", layout: "wide" }],
    uiVisuals: [
      {
        version: 1,
        kind: "ui",
        id: "ui-1",
        toolCallId: "call-2",
        title: "Plan options",
        catalogVersion: 1,
        tree: { t: "Visual", k: "0", c: [{ t: "#text", k: "0.0", s: "Team" }] },
        dataJson: '{"path":"/Users/private/secret"}',
        state: { plan: "team" },
        fallbackText: "Plan options: Team $60",
      },
    ],
    visualSnapshots: [
      { visualId: "html-1", attachmentId: snapshotHtml },
      { visualId: "ui-1", attachmentId: snapshotUi },
    ],
    attachments: [
      {
        id: snapshotHtml,
        name: "Weekly total.png",
        mimeType: "image/png",
        kind: "image",
        size: Buffer.from(ONE_PIXEL_PNG, "base64").length,
        data: ONE_PIXEL_PNG,
      },
      {
        id: snapshotUi,
        name: "Plan options.png",
        mimeType: "image/png",
        kind: "image",
        size: Buffer.from(ONE_PIXEL_PNG, "base64").length,
        data: ONE_PIXEL_PNG,
      },
    ],
    ...overrides,
  };
}

function imageStep(
  id: string,
  toolCallId: string,
  order: number,
  toolName: string,
  contentOffset: number,
) {
  return {
    id,
    order,
    kind: "tool" as const,
    toolCallId,
    toolName,
    label: toolName,
    status: "completed" as const,
    startedAt: 1_000,
    updatedAt: 1_500,
    finishedAt: 1_500,
    contentOffset,
  };
}

function shownImage(id: string, name: string) {
  return {
    id,
    name,
    mimeType: "image/png",
    kind: "image" as const,
    size: Buffer.from(ONE_PIXEL_PNG, "base64").length,
    data: ONE_PIXEL_PNG,
  };
}

test("chat projection tells phones which step produced each assistant image (revision 44)", () => {
  const timeline = {
    version: 3 as const,
    generationId: "stream-images",
    status: "completed" as const,
    startedAt: 1_000,
    finishedAt: 2_000,
    steps: [
      imageStep("tool-1", "call-1", 0, "display_image", 7),
      imageStep("tool-2", "call-2", 1, "generate_image", 15),
      imageStep("tool-3", "call-3", 2, "share_image", 15),
    ],
  };
  const placed: ChatMessage = {
    id: "assistant-placed",
    role: "assistant",
    content: "First. Second. Third.",
    createdAt: 2_000,
    timeline,
    attachments: [
      shownImage("shared_a", "Shared.png"),
      shownImage("shown", "Shown.png"),
      shownImage("generated", "Generated.png"),
    ],
    imagePlacements: [
      { attachmentId: "shown", toolCallId: "call-1" },
      { attachmentId: "generated", toolCallId: "call-2" },
      { attachmentId: "shared_a", toolCallId: "call-3" },
    ],
  };
  // Saved before every image recorded its call: each source pairs in order.
  const legacy: ChatMessage = {
    ...placed,
    id: "assistant-legacy",
    imagePlacements: [{ attachmentId: "generated", toolCallId: "call-2" }],
  };
  const user: ChatMessage = {
    id: "user-1",
    role: "user",
    content: "Look",
    createdAt: 1_000,
    attachments: [shownImage("upload", "Upload.png")],
  };
  const projection = projectAidenRemoteChat(chat({ messages: [user, placed, legacy] }));
  const calls = (index: number) =>
    Object.fromEntries(
      (projection.messages[index]!.attachments ?? []).map((attachment) => [
        attachment.name,
        attachment.toolCallId,
      ]),
    );
  const expected = { "Shared.png": "call-3", "Shown.png": "call-1", "Generated.png": "call-2" };
  assert.deepEqual(calls(1), expected);
  assert.deepEqual(calls(2), expected);
  assert.deepEqual(calls(0), { "Upload.png": undefined }, "a sent image belongs to no step");
  assertNoForbiddenWireKeys(projection, "chat projection");
});

test("chat projection lists each inline visual with its snapshot and no private markup", () => {
  const projection = projectAidenRemoteChat(chat({ messages: [visualsMessage()] }));
  const message = projection.messages[0]!;
  const attachmentIds = new Map(
    message.attachments?.map((attachment) => [attachment.name, attachment.id]),
  );
  assert.deepEqual(message.visuals, [
    {
      id: "html-1",
      kind: "html",
      title: "Weekly total",
      toolCallId: "call-1",
      snapshotAttachmentId: attachmentIds.get("Weekly total.png"),
      layout: "wide",
    },
    {
      id: "ui-1",
      kind: "ui",
      title: "Plan options",
      toolCallId: "call-2",
      fallbackText: "Plan options: Team $60",
      snapshotAttachmentId: attachmentIds.get("Plan options.png"),
    },
  ]);
  // The tree, data, and saved state stay on the Mac.
  const wire = JSON.stringify(projection);
  assert.doesNotMatch(wire, /Users\/private|dataJson|"tree"|"state"/u);
  assertNoForbiddenWireKeys(projection, "chat projection");
  // The projection is something a paired client accepts unchanged.
  assert.deepEqual(
    parseAidenRemoteChatProjection(projection).messages[0]?.visuals,
    message.visuals,
  );
});

test("chat projection drops a damaged visual but keeps its message and neighbours", () => {
  const stored = visualsMessage();
  const projection = projectAidenRemoteChat(
    chat({
      messages: [
        {
          ...stored,
          uiVisuals: [
            { ...stored.uiVisuals![0]!, tree: undefined } as unknown as NonNullable<
              ChatMessage["uiVisuals"]
            >[number],
          ],
          // A snapshot whose attachment is gone is not offered.
          attachments: stored.attachments!.filter(
            (attachment) => attachment.name !== "Weekly total.png",
          ),
        },
      ],
    }),
  );
  const message = projection.messages[0]!;
  assert.equal(message.text, "Here are your numbers.");
  assert.deepEqual(
    message.visuals?.map((visual) => [visual.id, visual.snapshotAttachmentId]),
    [["html-1", undefined]],
  );
});

function viewerRecorder(html: Record<string, string> = { "html-1": "<p>Weekly</p>" }) {
  const rendered: Array<{ source: VisualViewerSource; appearance: VisualViewerAppearance }> = [];
  const htmlReads: Array<[string, string]> = [];
  return {
    rendered,
    htmlReads,
    viewer: {
      htmlFor: async (chatId: string, mediaId: string) => {
        htmlReads.push([chatId, mediaId]);
        return html[mediaId];
      },
      render: async (source: VisualViewerSource, appearance: VisualViewerAppearance) => {
        rendered.push({ source, appearance });
        return `<!DOCTYPE html><title>${source.title}</title>`;
      },
    },
  };
}

test("visual documents open the projected HTML and native visuals with the images they show", async () => {
  const photo = {
    id: "photo-1",
    name: "team.png",
    mimeType: "image/png",
    kind: "image" as const,
    size: Buffer.from(ONE_PIXEL_PNG, "base64").length,
    data: ONE_PIXEL_PNG,
  };
  const stored = visualsMessage();
  const message = visualsMessage({
    attachments: [...(stored.attachments ?? []), photo],
    uiVisuals: [
      {
        ...stored.uiVisuals![0]!,
        tree: {
          t: "Visual",
          k: "0",
          c: [{ t: "Image", k: "0.0", p: { attachment: { op: "lit", v: "photo-1" } } }],
        },
      },
    ],
  });
  const recorder = viewerRecorder();
  const { service } = fixture(chat({ messages: [message] }), { visualViewer: recorder.viewer });
  assert.equal(service.supportsVisualViewer, true);
  const dark = { scheme: "dark" as const, preset: "moss" as const };

  assert.equal(
    await service.visualDocument("chat-1", "html-1", dark),
    "<!DOCTYPE html><title>Weekly total</title>",
  );
  assert.deepEqual(recorder.htmlReads, [["chat-1", "html-1"]]);
  assert.deepEqual(recorder.rendered[0], {
    source: { kind: "html", title: "Weekly total", html: "<p>Weekly</p>", layout: "wide" },
    appearance: dark,
  });

  await service.visualDocument("chat-1", "ui-1", dark);
  const ui = recorder.rendered[1]!.source;
  assert.equal(ui.kind, "ui");
  assert.equal(ui.kind === "ui" && ui.visual.id, "ui-1");
  // Only the picture the visual names travels, never its own snapshot.
  assert.deepEqual(ui.kind === "ui" && ui.attachments, [
    { id: "photo-1", mimeType: "image/png", data: ONE_PIXEL_PNG },
  ]);
});

test("visual documents read a stored picture back from its file", async () => {
  const bytes = Buffer.from(ONE_PIXEL_PNG, "base64");
  const sha256 = createHash("sha256").update(bytes).digest("hex");
  // As the Mac stores it now: the picture's hash, no bytes in the chat.
  const photo = {
    id: "photo-1",
    name: "team.png",
    mimeType: "image/png",
    kind: "image" as const,
    size: bytes.length,
    sha256,
  };
  const stored = visualsMessage();
  const message = visualsMessage({
    attachments: [...(stored.attachments ?? []), photo],
    uiVisuals: [
      {
        ...stored.uiVisuals![0]!,
        tree: {
          t: "Visual",
          k: "0",
          c: [{ t: "Image", k: "0.0", p: { attachment: { op: "lit", v: "photo-1" } } }],
        },
      },
    ],
  });
  const recorder = viewerRecorder();
  const { service } = fixture(chat({ messages: [message] }), {
    visualViewer: recorder.viewer,
    readImage: async (hash, size) => (hash === sha256 && size === bytes.length ? bytes : undefined),
  });
  await service.visualDocument("chat-1", "ui-1", { scheme: "light", preset: "aiden" });
  const ui = recorder.rendered[0]!.source;
  assert.deepEqual(ui.kind === "ui" && ui.attachments, [
    { id: "photo-1", mimeType: "image/png", data: ONE_PIXEL_PNG },
  ]);
});

test("visual documents open a visual from a later message, past messages that cannot project it", async () => {
  const stored = visualsMessage();
  const storedUi = stored.uiVisuals![0]!;
  const recorder = viewerRecorder({ "html-1": "<p>Weekly</p>", "html-2": "<p>Later</p>" });
  const { service } = fixture(
    chat({
      messages: [
        // A user message never projects visuals, whatever it carries.
        {
          id: "user-1",
          role: "user",
          content: "Draw it",
          createdAt: 500,
          uiVisuals: [{ ...storedUi, title: "From the user" }],
        },
        // An earlier reply whose copy of the visual is damaged is passed over.
        visualsMessage({
          id: "assistant-damaged",
          htmlArtifacts: [
            { mediaId: "html-2" } as NonNullable<ChatMessage["htmlArtifacts"]>[number],
          ],
          uiVisuals: [
            { ...storedUi, tree: undefined } as unknown as NonNullable<
              ChatMessage["uiVisuals"]
            >[number],
          ],
        }),
        { id: "assistant-plain", role: "assistant", content: "Thinking.", createdAt: 1_500 },
        visualsMessage({
          id: "assistant-later",
          htmlArtifacts: [
            ...stored.htmlArtifacts!,
            { mediaId: "html-2", title: "Later total" } as NonNullable<
              ChatMessage["htmlArtifacts"]
            >[number],
          ],
          uiVisuals: [{ ...storedUi, title: "Later plan" }],
        }),
      ],
    }),
    { visualViewer: recorder.viewer },
  );
  const light = { scheme: "light" as const, preset: "aiden" as const };

  assert.equal(
    await service.visualDocument("chat-1", "ui-1", light),
    "<!DOCTYPE html><title>Later plan</title>",
  );
  assert.equal(
    await service.visualDocument("chat-1", "html-2", light),
    "<!DOCTYPE html><title>Later total</title>",
  );
  assert.deepEqual(recorder.htmlReads, [["chat-1", "html-2"]]);
});

test("visual documents only open the visuals a message's capped projection lists", async () => {
  const artifacts = Array.from(
    { length: 41 },
    (_, index) =>
      ({ mediaId: `html-${index + 1}`, title: `Chart ${index + 1}` }) as NonNullable<
        ChatMessage["htmlArtifacts"]
      >[number],
  );
  const recorder = viewerRecorder(
    Object.fromEntries(artifacts.map((artifact) => [artifact.mediaId, "<p>x</p>"])),
  );
  const { service } = fixture(
    chat({
      messages: [
        visualsMessage({
          htmlArtifacts: artifacts,
          htmlArtifactPlacements: [],
          uiVisuals: [],
          visualSnapshots: [],
        }),
      ],
    }),
    { visualViewer: recorder.viewer },
  );
  const light = { scheme: "light" as const, preset: "aiden" as const };
  assert.equal(
    await service.visualDocument("chat-1", "html-40", light),
    "<!DOCTYPE html><title>Chart 40</title>",
  );
  await assert.rejects(
    service.visualDocument("chat-1", "html-41", light),
    hasCode("not_found", 404),
  );
});

test("visual documents refuse visuals the chat does not project and hosts without a viewer", async () => {
  const recorder = viewerRecorder({});
  const { service } = fixture(chat({ messages: [visualsMessage()] }), {
    visualViewer: recorder.viewer,
  });
  const light = { scheme: "light" as const, preset: "aiden" as const };
  // The snapshot attachment and a user-supplied id are not visuals.
  await assert.rejects(
    service.visualDocument("chat-1", `visual-snapshot_${"a".repeat(64)}`, light),
    hasCode("not_found", 404),
  );
  await assert.rejects(
    service.visualDocument("chat-1", "missing", light),
    hasCode("not_found", 404),
  );
  await assert.rejects(
    service.visualDocument("chat-1", "../etc", light),
    hasCode("invalid_request", 400),
  );
  // The HTML is gone from the artifact store.
  await assert.rejects(
    service.visualDocument("chat-1", "html-1", light),
    hasCode("not_found", 404),
  );
  assert.equal(recorder.rendered.length, 0);

  const failing = fixture(chat({ messages: [visualsMessage()] }), {
    visualViewer: {
      htmlFor: async () => "<p>x</p>",
      render: async () => {
        throw new Error("This visual is too large to open on a phone.");
      },
    },
  });
  await assert.rejects(
    failing.service.visualDocument("chat-1", "html-1", light),
    hasCode("not_found", 404),
  );

  const without = fixture(chat({ messages: [visualsMessage()] }));
  assert.equal(without.service.supportsVisualViewer, false);
  await assert.rejects(
    without.service.visualDocument("chat-1", "html-1", light),
    hasCode("not_found", 404),
  );
});

function recordingMessage(recordingId: string): ChatMessage {
  return {
    id: "assistant-recording",
    role: "assistant",
    content: "Here is the checkout flow.",
    createdAt: 2_000,
    timeline: {
      version: 3,
      generationId: "stream-recording",
      status: "completed",
      startedAt: 1_000,
      finishedAt: 2_000,
      steps: [
        {
          id: "tool-1",
          order: 0,
          kind: "tool",
          toolCallId: "call-1",
          toolName: "browser_recording_stop",
          label: "Stop browser recording",
          status: "completed",
          startedAt: 1_000,
          updatedAt: 1_500,
          finishedAt: 1_500,
          contentOffset: 0,
          recording: { id: recordingId, mimeType: "video/mp4", durationMs: 4_000, sizeBytes: 32 },
        },
      ],
    },
  };
}

test("a chat's browser recordings are read only by the id its own timeline names", async () => {
  const named = "recording-0f1e2d3c-4b5a-4678-9abc-def012345678";
  const other = "recording-11111111-2222-4333-8444-555555555555";
  const video = Buffer.from("video bytes");
  const reads: string[] = [];
  const recordings = {
    read: async (id: string) => {
      reads.push(id);
      return id === named || id === other ? { mimeType: "video/mp4", data: video } : undefined;
    },
  };
  const { service } = fixture(chat({ messages: [recordingMessage(named)] }), {
    browserRecordings: recordings,
  });
  assert.equal(service.supportsBrowserRecordings, true);
  assert.deepEqual(await service.browserRecording("chat-1", named), {
    bytes: video,
    mimeType: "video/mp4",
  });
  // Another chat's recording, though it is on the Mac, is not this chat's to read.
  await assert.rejects(service.browserRecording("chat-1", other), hasCode("not_found", 404));
  await assert.rejects(
    service.browserRecording("chat-1", "../secret"),
    hasCode("invalid_request", 400),
  );
  assert.deepEqual(reads, [named]);

  const gone = fixture(chat({ messages: [recordingMessage(named)] }), {
    browserRecordings: { read: async () => undefined },
  });
  await assert.rejects(gone.service.browserRecording("chat-1", named), hasCode("not_found", 404));
  const without = fixture(chat({ messages: [recordingMessage(named)] }));
  assert.equal(without.service.supportsBrowserRecordings, false);
  await assert.rejects(
    without.service.browserRecording("chat-1", named),
    hasCode("not_found", 404),
  );
});

test("a recording a still-running turn has shown can be played before the reply is saved", async () => {
  const named = "recording-0f1e2d3c-4b5a-4678-9abc-def012345678";
  const video = Buffer.from("video bytes");
  const runs = new HostRunRegistry({ now: () => 1_000 });
  runs.begin({ runId: "stream-recording", chatId: "chat-1", origin: "remote" });
  runs.begin({ runId: "stream-other", chatId: "chat-2", origin: "renderer" });
  const live = recordingMessage(named).timeline!;
  const running = { ...live, status: "running", finishedAt: undefined };
  const recordings = {
    read: async (id: string) => (id === named ? { mimeType: "video/mp4", data: video } : undefined),
    namedByLiveRun: (chatId: string, id: string) => runs.chatRunNamesRecording(chatId, id),
  };
  // The turn stopped the recording and keeps working: only its user prompt is saved so far.
  const { service } = fixture(chat({ messages: [] }), { browserRecordings: recordings });
  await assert.rejects(service.browserRecording("chat-1", named), hasCode("not_found", 404));
  runs.publish("stream-other", "chat:timeline", {
    streamId: "stream-other",
    timeline: { ...running, generationId: "stream-other" },
  });
  await assert.rejects(
    service.browserRecording("chat-1", named),
    hasCode("not_found", 404),
    "another chat's run names it",
  );
  runs.publish("stream-recording", "chat:timeline", {
    streamId: "stream-recording",
    timeline: running,
  });
  assert.deepEqual(await service.browserRecording("chat-1", named), {
    bytes: video,
    mimeType: "video/mp4",
  });
});

test("chat projection omits visuals for a message without any", () => {
  const projection = projectAidenRemoteChat(
    chat({
      messages: [{ id: "assistant-plain", role: "assistant", content: "Hi", createdAt: 2_000 }],
    }),
  );
  assert.equal("visuals" in projection.messages[0]!, false);
});

test("a new snapshot changes the chat revision so phones refetch", () => {
  const stored = visualsMessage();
  const withoutSnapshots = projectAidenRemoteChat(
    chat({
      messages: [{ ...stored, visualSnapshots: undefined, attachments: undefined }],
    }),
  );
  const withSnapshots = projectAidenRemoteChat(chat({ messages: [stored] }));
  assert.notEqual(withSnapshots.revision, withoutSnapshots.revision);
  const onlyHtml = projectAidenRemoteChat(
    chat({
      messages: [{ ...stored, visualSnapshots: stored.visualSnapshots!.slice(0, 1) }],
    }),
  );
  assert.notEqual(onlyHtml.revision, withSnapshots.revision);
});

test("chat reads expose an in-flight background title without changing the revision", async () => {
  let pending = true;
  const app = fixture(chat(), { isTitlePending: () => pending });

  const whilePending = await app.service.get("chat-1");
  assert.equal(whilePending.titlePending, true);
  const revision = whilePending.revision;

  pending = false;
  const settled = await app.service.get("chat-1");
  assert.equal("titlePending" in settled, false);
  assert.equal(settled.revision, revision);
});

test("remote chat reads fail closed while image artifacts need recovery or repair", async () => {
  await assert.rejects(
    fixture(chat(), { imageArtifactRecoveryPending: true }).service.get("chat-1"),
    (error: unknown) =>
      typeof error === "object" &&
      error !== null &&
      "code" in error &&
      error.code === "operation_in_progress",
  );
  await assert.rejects(
    fixture(chat(), { imageArtifactRecoveryUnavailable: true }).service.get("chat-1"),
    /storage repair/u,
  );
});

test("chat create is device-scoped idempotent and CRUD checks exact revisions", async () => {
  const app = fixture();
  const key = "chat-create-key-00001";
  const created = await app.service.create("device-1", key, { workspaceId: "workspace-1" });
  assert.deepEqual(
    await app.service.create("device-1", key, { workspaceId: "workspace-1" }),
    created,
  );
  assert.equal(app.creates(), 1);
  await assert.rejects(
    app.service.rename(created.id, "rev_stale", { title: "Changed" }),
    (error: unknown) => (error as { code?: string }).code === "revision_conflict",
  );
  const renamed = await app.service.rename(created.id, created.revision, { title: "Changed" });
  assert.equal(renamed.title, "Changed");
  await app.service.remove(created.id, renamed.revision);
  assert.equal(app.notifications(), 3);
});

test("a phone's chat aimed at a used No workspace folder is saved in a fresh one (revision 51)", async () => {
  const released: string[] = [];
  const app = fixture(chat({ workspaceId: "project" }), {
    noWorkspace: {
      // The home already holds a chat; any other workspace is used as asked.
      target: async (workspaceId) => (workspaceId === "default" ? "hidden-fresh" : workspaceId),
      release: async (workspaceId) => {
        released.push(workspaceId);
      },
    },
  });
  const request = { workspaceId: "default", noWorkspace: true };
  const created = await app.service.create("device-1", "chat-create-key-nows1", request);
  assert.equal(created.workspaceId, "hidden-fresh");
  assert.equal(
    (await app.service.create("device-1", "chat-create-key-nows1", request)).workspaceId,
    "hidden-fresh",
    "a retried create keeps the folder it was given",
  );

  // A phone from before revision 51 doesn't ask, so its chat stays in the workspace it named.
  const older = await app.service.create("device-2", "chat-create-key-nows2", {
    workspaceId: "default",
  });
  assert.equal(older.workspaceId, "default");
  await assert.rejects(
    app.service.create("device-1", "chat-create-key-nows3", {
      workspaceId: "default",
      noWorkspace: false,
    }),
    (error: unknown) =>
      error instanceof AidenRemoteServiceError && error.code === "invalid_request",
  );

  // Moving the empty chat to a project lets go of the hidden folder it left.
  const moved = await app.service.move(
    "device-2",
    older.id,
    older.revision,
    "chat-move-key-nows01",
    {
      workspaceId: "project",
      confirmedForeground: true,
    },
  );
  assert.equal(moved.workspaceId, "project");
  assert.deepEqual(released, ["default"]);
});

test("a phone's move out of a No workspace folder still answers when the folder can't be released", async () => {
  const app = fixture(chat({ workspaceId: "project" }), {
    noWorkspace: {
      target: async () => "hidden-fresh",
      release: async () => {
        throw new Error("The folder couldn't be read.");
      },
    },
  });
  const created = await app.service.create("device-1", "chat-create-key-nows4", {
    workspaceId: "default",
    noWorkspace: true,
  });
  assert.equal(created.workspaceId, "hidden-fresh");
  // The move is saved before the release, so a failed release must not turn it into an error.
  const moved = await app.service.move(
    "device-1",
    created.id,
    created.revision,
    "chat-move-key-nows03",
    {
      workspaceId: "project",
      confirmedForeground: true,
    },
  );
  assert.equal(moved.workspaceId, "project");
});

test("two phones starting No workspace chats at once never share a hidden folder (revision 51)", async () => {
  let fresh = 0;
  const app = fixture(chat({ workspaceId: "project" }), {
    noWorkspace: {
      // Like the host: the folder is free only while no saved chat is in it.
      target: async (workspaceId) => {
        const used = (await app.service.listSummaries()).summaries.some(
          (entry) => entry.workspaceId === workspaceId,
        );
        await new Promise((resolve) => setImmediate(resolve));
        return used ? `hidden-${++fresh}` : workspaceId;
      },
      release: async () => {},
    },
  });
  const [first, second] = await Promise.all([
    app.service.create("device-1", "chat-create-key-race1", {
      workspaceId: "default",
      noWorkspace: true,
    }),
    app.service.create("device-2", "chat-create-key-race2", {
      workspaceId: "default",
      noWorkspace: true,
    }),
  ]);
  assert.notEqual(first.id, second.id);
  assert.deepEqual([first.workspaceId, second.workspaceId].sort(), ["default", "hidden-1"]);
});

test("summary revisions are valid optimistic-concurrency tokens for chat mutations", async () => {
  const app = fixture(chat());
  const summary = (await app.service.listSummaries()).summaries[0]!;
  const renamed = await app.service.rename(summary.id, summary.revision, {
    title: "Changed from summary",
  });
  assert.equal(renamed.title, "Changed from summary");
});

test("ordinary chat creation rejects a client-authored bot id", async () => {
  const app = fixture();

  await assert.rejects(
    app.service.create("device-1", "chat-create-key-00002", {
      workspaceId: "workspace-1",
      botId: "bot-forged",
    }),
    (error: unknown) => (error as { code?: string }).code === "invalid_request",
  );
  assert.equal(app.creates(), 0);
});

test("remote turn atomically appends once, owns its stream, and replays the accepted response", async () => {
  const app = fixture();
  const key = "turn-start-key-000001";
  const first = await app.service.startTurn("device-1", "chat-1", key, { text: "Hello" });
  const replay = await app.service.startTurn("device-1", "chat-1", key, { text: "Hello" });
  assert.deepEqual(replay, first);
  assert.equal(app.appends(), 1);
  assert.equal(first.message.text, "Hello");
  const status = app.streams.status("device-1", first.streamId);
  assert.equal(status.state, "done");
  assert.throws(
    () => app.streams.status("device-2", first.streamId),
    (error: unknown) => (error as { code?: string }).code === "not_found",
  );
});

test("a slider phone's turn saves the level that runs as the chat's own only when it asks, names its model, and the host keeps a slider", async () => {
  const sliderPhone = async (deviceId: string) => deviceId === "slider-phone";
  const app = fixture(chat({ thinkingLevel: "low" }), {
    deviceSupportsAgentSlider: sliderPhone,
    hostHasAgentSlider: async () => true,
    modelThinkingLevels: (modelId) => (modelId === "plain-model" ? [] : ["low", "high"]),
  });
  assert.equal(app.service.supportsAgentSlider, true);
  assert.equal(
    (await app.service.get("chat-1")).thinkingLevel,
    "low",
    "the chat's own level is projected",
  );
  let keys = 0;
  const send = (deviceId: string, body: Record<string, unknown>) =>
    app.service.startTurn(
      deviceId,
      "chat-1",
      `turn-start-key-slider-${String((keys += 1)).padStart(2, "0")}`,
      {
        text: "Hello",
        ...body,
      } as Parameters<typeof app.service.startTurn>[3],
    );

  await send("older-phone", {
    providerId: "provider-1",
    modelId: "model-1",
    thinkingLevel: "high",
    saveSelection: true,
  });
  assert.equal(
    app.current()?.thinkingLevel,
    "low",
    "a phone without the slider never changes the chat's level",
  );
  // A phone without the slider is still refused a level the model does not offer, before anything is written.
  const appendsBefore = app.appends();
  await assert.rejects(
    send("older-phone", { providerId: "provider-1", modelId: "model-1", thinkingLevel: "xhigh" }),
    /That thinking level is unavailable/u,
  );
  assert.equal(app.appends(), appendsBefore);

  // Without saveSelection, or without naming the model, the level runs for this turn only.
  await send("slider-phone", {
    providerId: "provider-1",
    modelId: "model-1",
    thinkingLevel: "high",
  });
  assert.equal(app.lastParams()?.thinkingLevel, "high");
  assert.equal(app.current()?.thinkingLevel, "low");
  await send("slider-phone", { thinkingLevel: "high", saveSelection: true });
  assert.equal(app.current()?.thinkingLevel, "low", "a turn that names no model is not a stop");
  await send("slider-phone", {});
  assert.equal(app.current()?.thinkingLevel, "low", "a bare turn never clears the chat's level");

  await send("slider-phone", {
    text: "Think harder",
    providerId: "provider-1",
    modelId: "model-1",
    thinkingLevel: "high",
    saveSelection: true,
  });
  const projected = await app.service.get("chat-1");
  assert.equal(projected.thinkingLevel, "high");
  assert.equal(
    projected.messages[projected.messages.length - 2]?.text,
    "Think harder",
    "the level arrived with the message it was sent with",
  );

  // A level the desktop saved unfitted runs, and is saved, at the level the model offers instead of failing the send.
  await send("slider-phone", {
    providerId: "provider-1",
    modelId: "model-1",
    thinkingLevel: "xhigh",
    saveSelection: true,
  });
  assert.equal(app.lastParams()?.thinkingLevel, "high");
  assert.equal(app.current()?.thinkingLevel, "high");

  // A model with no levels runs with none and saves none.
  await send("slider-phone", {
    providerId: "provider-1",
    modelId: "plain-model",
    thinkingLevel: "high",
    saveSelection: true,
  });
  assert.equal(app.lastParams()?.thinkingLevel, undefined);
  assert.equal("thinkingLevel" in (await app.service.get("chat-1")), false);

  // A chosen stop without a level clears the chat's own, so the model's saved level applies again.
  await send("slider-phone", {
    providerId: "provider-1",
    modelId: "model-1",
    thinkingLevel: "high",
    saveSelection: true,
  });
  await send("slider-phone", { providerId: "provider-1", modelId: "model-1", saveSelection: true });
  assert.equal("thinkingLevel" in (await app.service.get("chat-1")), false);

  await assert.rejects(send("slider-phone", { saveSelection: "yes" }), /bounded text/u);

  // No readable slider on the host (or no answer), or a Bot chat: the level is never saved.
  for (const hostHasAgentSlider of [async () => false, undefined]) {
    const noSlider = fixture(chat({ thinkingLevel: "low" }), {
      deviceSupportsAgentSlider: sliderPhone,
      ...(hostHasAgentSlider ? { hostHasAgentSlider } : {}),
    });
    await noSlider.service.startTurn("slider-phone", "chat-1", "turn-start-key-no-slider", {
      text: "Hello",
      providerId: "provider-1",
      modelId: "model-1",
      thinkingLevel: "high",
      saveSelection: true,
    } as Parameters<typeof app.service.startTurn>[3]);
    assert.equal(noSlider.current()?.thinkingLevel, "low");
    assert.equal(noSlider.lastAppendMeta()?.thinkingLevel, undefined);
  }
  const bot = fixture(chat({ botId: "bot-1", providerId: "provider-1", model: "model-1" }), {
    deviceSupportsAgentSlider: sliderPhone,
    hostHasAgentSlider: async () => true,
  });
  await bot.service.startTurn("slider-phone", "chat-1", "turn-start-key-bot-slider", {
    text: "Hello",
    providerId: "provider-1",
    modelId: "model-1",
    thinkingLevel: "high",
    saveSelection: true,
  } as Parameters<typeof app.service.startTurn>[3]);
  assert.equal(bot.lastAppendMeta()?.thinkingLevel, undefined, "a Bot chat keeps its own level");

  const unwired = fixture(chat({ thinkingLevel: "low" }));
  assert.equal(unwired.service.supportsAgentSlider, false);
});

test("a remote turn brings a snoozed chat back once, keeps Done, and writes nothing for an unsnoozed chat", async (t) => {
  const directory = await mkdtemp(join(tmpdir(), "aiden-remote-turn-triage-"));
  t.after(() => rm(directory, { recursive: true, force: true }));
  let published = 0;
  const store = new ChatTriageStore(() => directory, {
    onChange: () => {
      published += 1;
    },
  });
  // The wake is fire-and-forget; track it so the test can await it.
  const wakes: Promise<unknown>[] = [];
  const triage = {
    snapshot: () => store.snapshot(),
    set: store.set.bind(store),
    wake: (chatId: string) => {
      const write = store.wake(chatId);
      wakes.push(write);
      return write;
    },
  };
  await store.set("chat-1", { done: true, snoozeUntil: Date.now() + 3_600_000 });
  const before = published;
  const app = fixture(chat(), { triage });

  await app.service.startTurn("device-1", "chat-1", "triage-turn-key-0001", {
    text: "Back to this",
  });
  await Promise.all(wakes);
  const woken = await store.get("chat-1");
  assert.equal(woken?.snoozedUntil, undefined);
  assert.equal(typeof woken?.doneAt, "number");
  assert.equal(woken?.revision, 2);
  assert.equal(published, before + 1);

  await app.service.startTurn("device-1", "chat-1", "triage-turn-key-0002", { text: "And again" });
  await Promise.all(wakes);
  assert.equal(published, before + 1, "no snooze, no write");
  assert.equal((await store.get("chat-1"))?.revision, 2);
});

test("once Bots run in their durable session, a workspace-chat turn to a Bot is refused with an update hint", async () => {
  let durable = true;
  const app = fixture(chat({ botId: "bot-1" }), {
    retainedBotChatAuthorizer: () => true,
    durableBotSessions: () => durable,
  });
  await assert.rejects(
    app.service.startTurn("device-1", "chat-1", "legacy-bot-turn-0001", { text: "Hello" }),
    (error: unknown) =>
      (error as { code?: string; status?: number }).code === "invalid_request" &&
      (error as { status?: number }).status === 400 &&
      /Update Aiden/u.test((error as Error).message),
  );
  assert.equal(app.appends(), 0);
  assert.equal(app.starts(), 0);

  // Ordinary chats are untouched, and a host without durable sessions still runs Bot turns.
  const ordinary = fixture(chat(), { durableBotSessions: () => true });
  await ordinary.service.startTurn("device-1", "chat-1", "ordinary-turn-0001", { text: "Hello" });
  assert.equal(ordinary.appends(), 1);
  durable = false;
  await app.service.startTurn("device-1", "chat-1", "legacy-bot-turn-0002", { text: "Hello" });
  assert.equal(app.appends(), 1);
});

test("remote Bot turn rejects a provider-model override before durable append", async () => {
  const app = fixture(chat({ botId: "bot-1" }), {
    retainedBotChatAuthorizer: () => true,
  });

  await assert.rejects(
    app.service.startTurn("device-1", "chat-1", "bot-model-override-0001", {
      text: "must not persist",
      providerId: "provider-2",
      modelId: "model-2",
    }),
    (error: unknown) =>
      (error as { code?: string; status?: number }).code === "invalid_request" &&
      (error as { status?: number }).status === 400,
  );
  assert.equal(app.appends(), 0);
  assert.deepEqual(app.current()?.messages, []);
  assert.equal(app.current()?.providerId, "provider-1");
  assert.equal(app.current()?.model, "model-1");
});

test("remote Bot turn preflights protected runtime authority before reserving or consuming", async () => {
  let protectedPairMatches = false;
  const attachments = new AidenRemoteAttachmentStore({
    now: () => 10_000,
    randomId: () => `att_${"A".repeat(43)}`,
  });
  const app = fixture(chat({ botId: "bot-1" }), {
    attachments,
    retainedBotChatAuthorizer: () => true,
    botTurnAuthorityPreflight: async (request) => {
      assert.deepEqual(request, {
        audienceId: "device-1",
        botId: "bot-1",
        chatId: "chat-1",
        providerId: "provider-1",
        model: "model-1",
      });
      if (!protectedPairMatches) {
        throw new Error("protected Bot policy uses another model");
      }
    },
  });
  const image = await app.service.uploadAttachment("device-1", "chat-1", {
    name: "still-available.png",
    mimeType: "image/png",
    kind: "image",
    data: ONE_PIXEL_PNG,
  });

  await assert.rejects(
    app.service.startTurn("device-1", "chat-1", "bot-policy-mismatch-0001", {
      text: "must not persist",
      attachmentIds: [image.id],
    }),
    /protected Bot policy uses another model/u,
  );
  assert.equal(app.appends(), 0);
  assert.equal(app.begins(), 0);
  assert.equal(app.starts(), 0);
  assert.deepEqual(app.current()?.messages, []);

  // The same one-shot attachment can be used after authority is restored,
  // proving the denied preflight did not consume it.
  protectedPairMatches = true;
  const accepted = await app.service.startTurn("device-1", "chat-1", "bot-policy-restored-0001", {
    text: "now allowed",
    attachmentIds: [image.id],
  });
  assert.equal(accepted.status, "accepted");
  assert.equal(app.appends(), 1);
  assert.equal(app.begins(), 1);
  assert.equal(app.starts(), 1);
});

test("a paused Bot's chat refuses a phone turn before anything is written, and the same request runs once it is resumed", async () => {
  const root = await mkdtemp(join(tmpdir(), "aiden-remote-chat-pause-"));
  try {
    const pauses = createBotPauseStore({ root: () => root });
    let preflights = 0;
    const app = fixture(chat({ botId: "bot-1" }), {
      retainedBotChatAuthorizer: () => true,
      botTurnAuthorityPreflight: async () => {
        preflights += 1;
      },
      botPaused: async (botId) => (await pauses.get(botId)) !== undefined,
    });
    await pauses.pause("bot-1", "mac");

    await assert.rejects(
      app.service.startTurn("device-1", "chat-1", "paused-bot-turn-0001", {
        text: "are you there?",
      }),
      (error: unknown) =>
        error instanceof AidenRemoteServiceError &&
        error.code === "operation_stale" &&
        error.status === 409,
    );
    assert.equal(app.appends(), 0);
    assert.equal(app.begins(), 0);
    assert.equal(app.starts(), 0, "a paused Bot makes no provider request");
    assert.deepEqual(app.current()?.messages, []);

    // Nothing ran, so the refusal is not replayed: the same key runs after Resume.
    await pauses.unpause("bot-1");
    const accepted = await app.service.startTurn("device-1", "chat-1", "paused-bot-turn-0001", {
      text: "are you there?",
    });
    assert.equal(accepted.status, "accepted");
    assert.equal(app.starts(), 1);
    assert.equal(preflights, 1, "the refused turn never reached the Bot's authority");
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test("a chat over its spending limit refuses a phone turn with the limit's line, and the same request runs once more is allowed", async () => {
  const { SpendingService } = await import("./spending-service.js");
  const spending = new SpendingService({
    persistence: { load: async () => undefined, save: async () => {} },
    settings: async () => ({ chatUsd: 2 }),
    broadcast: () => {},
  });
  await spending.record({ kind: "chat", id: "chat-1" }, 2.5);
  const app = fixture(chat(), {
    spendingRefusal: (current) => spending.refusal({ kind: "chat", id: current.id }),
  });

  await assert.rejects(
    app.service.startTurn("device-1", "chat-1", "over-the-limit-turn-0001", {
      text: "one more thing",
    }),
    (error: unknown) =>
      error instanceof AidenRemoteServiceError &&
      error.code === "operation_stale" &&
      error.status === 409 &&
      error.message === "This chat reached its $2.00 spending limit. Allow more to keep going.",
  );
  assert.equal(app.appends(), 0);
  assert.equal(app.starts(), 0, "no provider request");

  await spending.allowMore("chat", "chat-1");
  const accepted = await app.service.startTurn("device-1", "chat-1", "over-the-limit-turn-0001", {
    text: "one more thing",
  });
  assert.equal(accepted.status, "accepted");
  assert.equal(app.starts(), 1);
});

test("a phone turn in a workspace whose folder moved is refused before it is stored, and the same request runs once it is back", async () => {
  const root = await mkdtemp(join(tmpdir(), "aiden-remote-chat-folder-"));
  const folderPath = join(root, "project");
  const moved = join(root, "project-moved");
  try {
    await mkdir(folderPath);
    const app = fixture(chat(), {
      workspaceFolderRefusal: async (workspaceId) =>
        workspaceId === "workspace-1"
          ? workspaceFolderRemoteRefusal({ name: "Project", folderPath, permission: "ask" })
          : undefined,
    });
    await rename(folderPath, moved);

    await assert.rejects(
      app.service.startTurn("device-1", "chat-1", "missing-folder-turn-0001", {
        text: "still there?",
      }),
      (error: unknown) =>
        error instanceof AidenRemoteServiceError &&
        error.code === "workspace_unavailable" &&
        error.status === 409 &&
        /folder is missing on your computer/u.test(error.message) &&
        // Remote errors never carry a path.
        !error.message.includes(root),
    );
    assert.equal(app.appends(), 0);
    assert.equal(app.starts(), 0, "no provider request");

    await rename(moved, folderPath);
    const accepted = await app.service.startTurn("device-1", "chat-1", "missing-folder-turn-0001", {
      text: "still there?",
    });
    assert.equal(accepted.status, "accepted");
    assert.equal(app.starts(), 1);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test("a pause that lands while a phone turn is being admitted refuses it before anything is written", async () => {
  const root = await mkdtemp(join(tmpdir(), "aiden-remote-chat-pause-race-"));
  try {
    const pauses = createBotPauseStore({ root: () => root });
    let pauseDuringPreflight = true;
    const app = fixture(chat({ botId: "bot-1" }), {
      retainedBotChatAuthorizer: () => true,
      // The person pauses the Bot after the route's first check, while the turn is admitted.
      botTurnAuthorityPreflight: async () => {
        if (pauseDuringPreflight) await pauses.pause("bot-1", "mac");
      },
      botPaused: async (botId) => (await pauses.get(botId)) !== undefined,
    });

    await assert.rejects(
      app.service.startTurn("device-1", "chat-1", "paused-mid-admission-0001", {
        text: "are you there?",
      }),
      (error: unknown) =>
        error instanceof AidenRemoteServiceError &&
        error.code === "operation_stale" &&
        error.status === 409,
    );
    assert.equal(app.appends(), 0);
    assert.equal(app.starts(), 0, "a paused Bot makes no provider request");
    assert.deepEqual(app.current()?.messages, []);

    // Nothing ran, so the same key runs once the Bot is resumed.
    pauseDuringPreflight = false;
    await pauses.unpause("bot-1");
    const accepted = await app.service.startTurn(
      "device-1",
      "chat-1",
      "paused-mid-admission-0001",
      { text: "are you there?" },
    );
    assert.equal(accepted.status, "accepted");
    assert.equal(app.appends(), 1);
    assert.equal(app.starts(), 1);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test("remote turns reject images for text-only models without consuming the attachment", async () => {
  const supportsImages = false;
  let supportsCompanionImages = false;
  const attachments = new AidenRemoteAttachmentStore({
    now: () => 10_000,
    randomId: () => `att_${"V".repeat(43)}`,
  });
  const app = fixture(chat({ botId: "bot-1" }), {
    attachments,
    retainedBotChatAuthorizer: () => true,
    modelSupportsImages: () => supportsImages,
    botTurnAuthorityPreflight: async () => ({ supportsCompanionImages }),
  });
  const image = await app.service.uploadAttachment("device-1", "chat-1", {
    name: "visible.png",
    mimeType: "image/png",
    kind: "image",
    data: ONE_PIXEL_PNG,
  });

  await assert.rejects(
    app.service.startTurn("device-1", "chat-1", "text-only-image-0001", {
      text: "Can you see this?",
      attachmentIds: [image.id],
    }),
    (error: unknown) =>
      (error as { code?: string; status?: number; message?: string }).code === "invalid_request" &&
      (error as { status?: number }).status === 400 &&
      /Edit Bot/u.test((error as { message?: string }).message ?? ""),
  );
  assert.equal(app.appends(), 0);
  assert.equal(app.begins(), 0);
  assert.equal(app.starts(), 0);

  supportsCompanionImages = true;
  const accepted = await app.service.startTurn("device-1", "chat-1", "vision-image-0001", {
    text: "Can you see this?",
    attachmentIds: [image.id],
  });
  assert.equal(accepted.status, "accepted");
  assert.equal(app.appends(), 1);
  assert.equal(
    supportsImages,
    false,
    "the companion route must not pretend the primary is multimodal",
  );
});

test("a provider setup failure after append returns the one accepted message with a terminal error stream", async () => {
  const app = fixture(chat(), { startThrows: true });
  const accepted = await app.service.startTurn("device-1", "chat-1", "turn-failure-key-0001", {
    text: "Keep this once",
  });
  assert.equal(accepted.status, "accepted");
  assert.equal(accepted.message.text, "Keep this once");
  assert.equal(app.appends(), 1);
  assert.equal(app.streams.status("device-1", accepted.streamId).state, "error");
  assert.deepEqual(
    await app.service.startTurn("device-1", "chat-1", "turn-failure-key-0001", {
      text: "Keep this once",
    }),
    accepted,
  );
  assert.equal(app.appends(), 1);
});

test("remote attachments are one-use, bounded, and projected without inline contents", async () => {
  let sequence = 0;
  const attachments = new AidenRemoteAttachmentStore({
    now: () => 10_000,
    randomId: () => `att_${String(sequence++).padStart(43, "A")}`,
  });
  const app = fixture(chat(), { attachments });
  const image = await app.service.uploadAttachment("device-1", "chat-1", {
    name: "diagram.png",
    mimeType: "image/png",
    kind: "image",
    data: ONE_PIXEL_PNG,
  });
  const text = await app.service.uploadAttachment("device-1", "chat-1", {
    name: "notes.md",
    mimeType: "text/markdown",
    kind: "text",
    text: "# Notes",
  });

  const accepted = await app.service.startTurn("device-1", "chat-1", "turn-attachments-0001", {
    text: "",
    attachmentIds: [image.id, text.id],
  });
  assert.deepEqual(accepted.message.attachments, [
    { id: image.id, name: "diagram.png", mimeType: "image/png", kind: "image", size: 70 },
    { id: text.id, name: "notes.md", mimeType: "text/markdown", kind: "text", size: 7 },
  ]);
  const serialized = JSON.stringify(accepted.message);
  assert.equal(serialized.includes(ONE_PIXEL_PNG), false);
  assert.equal(serialized.includes("# Notes"), false);
  assert.deepEqual(
    app.current()?.messages[0]?.attachments?.map(({ name, kind }) => ({ name, kind })),
    [
      { name: "diagram.png", kind: "image" },
      { name: "notes.md", kind: "text" },
    ],
  );
  const imageContent = await app.service.attachmentContent("chat-1", image.id);
  assert.equal(imageContent.mimeType, "image/png");
  assert.equal(imageContent.bytes.toString("base64"), ONE_PIXEL_PNG);
  await assert.rejects(
    app.service.attachmentContent("chat-1", text.id),
    (error: unknown) => (error as { code?: string }).code === "not_found",
  );
  await assert.rejects(
    app.service.attachmentContent("chat-2", image.id),
    (error: unknown) => (error as { code?: string }).code === "not_found",
  );
  await assert.rejects(
    app.service.attachmentContent("chat-1", "missing-attachment"),
    (error: unknown) => (error as { code?: string }).code === "not_found",
  );
  await assert.rejects(
    app.service.startTurn("device-1", "chat-1", "turn-attachments-0002", {
      text: "Do not reuse",
      attachmentIds: [image.id],
    }),
    (error: unknown) => (error as { code?: string }).code === "handle_invalid",
  );
});

test("attachment content fails closed when projected identifiers are ambiguous", async () => {
  const duplicate = "attachment-duplicate";
  const attachment = {
    id: duplicate,
    name: "duplicate.png",
    mimeType: "image/png",
    kind: "image" as const,
    size: 70,
    data: ONE_PIXEL_PNG,
  };
  const app = fixture(
    chat({
      messages: [
        {
          id: "message-1",
          role: "user",
          content: "Two copies",
          createdAt: 1_500,
          attachments: [attachment, { ...attachment }],
        },
      ],
    }),
  );
  await assert.rejects(
    app.service.attachmentContent("chat-1", duplicate),
    (error: unknown) => (error as { code?: string }).code === "not_found",
  );
});

test("attachment content never exposes images from hidden message roles", async () => {
  const app = fixture(
    chat({
      messages: [
        {
          id: "system-image-message",
          role: "system",
          content: "private",
          createdAt: 1_500,
          attachments: [
            {
              id: "hidden-system-image",
              name: "hidden.png",
              mimeType: "image/png",
              kind: "image",
              size: Buffer.from(ONE_PIXEL_PNG, "base64").byteLength,
              data: ONE_PIXEL_PNG,
            },
          ],
        },
      ],
    }),
  );
  await assert.rejects(
    app.service.attachmentContent("chat-1", "hidden-system-image"),
    (error: unknown) => (error as { code?: string }).code === "not_found",
  );
});

test("assistant image attachments project to paired clients and retain authenticated content", async () => {
  const imageBytes = Buffer.from(ONE_PIXEL_PNG, "base64");
  const app = fixture(
    chat({
      messages: [
        {
          id: "assistant-image-message",
          role: "assistant",
          content: "Here it is.",
          createdAt: 1_500,
          attachments: [
            {
              id: "assistant-shared-image",
              name: "Result.png",
              mimeType: "image/png",
              kind: "image",
              size: imageBytes.length,
              data: ONE_PIXEL_PNG,
            },
          ],
        },
      ],
    }),
  );
  const projected = await app.service.get("chat-1");
  assert.deepEqual(projected.messages[0]?.attachments, [
    {
      id: "assistant-shared-image",
      name: "Result.png",
      mimeType: "image/png",
      kind: "image",
      size: imageBytes.length,
    },
  ]);
  const content = await app.service.attachmentContent("chat-1", "assistant-shared-image");
  assert.equal(content.mimeType, "image/png");
  assert.deepEqual(content.bytes, imageBytes);
});

test("attachment content rejects stored raster bytes that do not match their MIME type", async () => {
  const app = fixture(
    chat({
      messages: [
        {
          id: "message-1",
          role: "assistant",
          content: "Generated image",
          createdAt: 1_500,
          attachments: [
            {
              id: "mismatched-image",
              name: "mismatched.jpg",
              mimeType: "image/jpeg",
              kind: "image",
              size: 70,
              data: ONE_PIXEL_PNG,
            },
          ],
        },
      ],
    }),
  );
  await assert.rejects(
    app.service.attachmentContent("chat-1", "mismatched-image"),
    (error: unknown) => (error as { code?: string }).code === "not_found",
  );
});

test("attachment content rejects canonical raster formats outside the public PNG and JPEG contract", async () => {
  const app = fixture(
    chat({
      messages: [
        {
          id: "message-1",
          role: "assistant",
          content: "Generated animation",
          createdAt: 1_500,
          attachments: [
            {
              id: "unsupported-gif",
              name: "animation.gif",
              mimeType: "image/gif",
              kind: "image",
              size: Buffer.from(ONE_PIXEL_GIF, "base64").byteLength,
              data: ONE_PIXEL_GIF,
            },
          ],
        },
      ],
    }),
  );
  await assert.rejects(
    app.service.attachmentContent("chat-1", "unsupported-gif"),
    (error: unknown) => (error as { code?: string }).code === "not_found",
  );
});

test("attachment content rejects a truncated image even when its header and metadata remain readable", async () => {
  const complete = Buffer.from(ONE_PIXEL_PNG, "base64");
  const truncated = complete.subarray(0, complete.length - 12);
  const app = fixture(
    chat({
      messages: [
        {
          id: "message-1",
          role: "assistant",
          content: "Incomplete image",
          createdAt: 1_500,
          attachments: [
            {
              id: "truncated-image",
              name: "truncated.png",
              mimeType: "image/png",
              kind: "image",
              size: truncated.byteLength,
              data: truncated.toString("base64"),
            },
          ],
        },
      ],
    }),
  );
  await assert.rejects(
    app.service.attachmentContent("chat-1", "truncated-image"),
    (error: unknown) => (error as { code?: string }).code === "not_found",
  );
});

test("attachment references enforce device, chat, expiry, revocation, dimensions, and capacity", () => {
  let now = 20_000;
  let sequence = 0;
  const store = new AidenRemoteAttachmentStore({
    now: () => now,
    randomId: () => `att_${String(sequence++).padStart(43, "B")}`,
    maxEntries: 2,
  });
  const first = store.upload("device-1", "chat-1", {
    name: "one.txt",
    mimeType: "text/plain",
    kind: "text",
    text: "one",
  });
  assert.throws(
    () => store.consume("device-2", "chat-1", [first.id]),
    (error: unknown) => (error as { code?: string }).code === "handle_wrong_device",
  );
  assert.throws(
    () => store.consume("device-1", "chat-2", [first.id]),
    (error: unknown) => (error as { code?: string }).code === "handle_invalid",
  );
  assert.throws(
    () => store.consume("device-1", "chat-1", [first.id, first.id]),
    (error: unknown) => (error as { code?: string }).code === "invalid_request",
  );
  assert.throws(
    () =>
      store.consume(
        "device-1",
        "chat-1",
        Array.from({ length: 11 }, (_, index) => `att_${String(index).padStart(43, "D")}`),
      ),
    (error: unknown) => (error as { code?: string }).code === "invalid_request",
  );
  now += AIDEN_REMOTE_ATTACHMENT_TTL_MS;
  assert.throws(
    () => store.consume("device-1", "chat-1", [first.id]),
    (error: unknown) => (error as { code?: string }).code === "handle_expired",
  );

  const revoked = store.upload("device-1", "chat-1", {
    name: "revoked.txt",
    mimeType: "text/plain",
    kind: "text",
    text: "private",
  });
  store.revokeDevice("device-1");
  assert.throws(
    () => store.consume("device-1", "chat-1", [revoked.id]),
    (error: unknown) => (error as { code?: string }).code === "handle_invalid",
  );

  const oversizedDimensions = Buffer.alloc(24);
  Buffer.from("89504e470d0a1a0a", "hex").copy(oversizedDimensions, 0);
  Buffer.from("IHDR", "ascii").copy(oversizedDimensions, 12);
  oversizedDimensions.writeUInt32BE(20_000, 16);
  oversizedDimensions.writeUInt32BE(1, 20);
  assert.throws(
    () =>
      store.upload("device-1", "chat-1", {
        name: "huge.png",
        mimeType: "image/png",
        kind: "image",
        data: oversizedDimensions.toString("base64"),
      }),
    (error: unknown) => (error as { code?: string }).code === "invalid_request",
  );
  assert.throws(
    () =>
      store.upload("device-1", "chat-1", {
        name: "../secret.txt",
        mimeType: "text/plain",
        kind: "text",
        text: "secret",
      }),
    (error: unknown) => (error as { code?: string }).code === "invalid_request",
  );

  const capacity = new AidenRemoteAttachmentStore({
    now: () => now,
    randomId: () => `att_${String(sequence++).padStart(43, "C")}`,
    maxEntries: 1,
  });
  capacity.upload("device-1", "chat-1", {
    name: "first.txt",
    mimeType: "text/plain",
    kind: "text",
    text: "first",
  });
  assert.throws(
    () =>
      capacity.upload("device-1", "chat-1", {
        name: "second.txt",
        mimeType: "text/plain",
        kind: "text",
        text: "second",
      }),
    (error: unknown) => (error as { code?: string }).code === "handle_capacity",
  );
});

test("attachment uploads cannot finish after device revocation or chat deletion during lookup", async () => {
  for (const revoke of ["device", "chat"] as const) {
    const attachments = new AidenRemoteAttachmentStore();
    let resume!: () => void;
    const held = new Promise<void>((resolve) => {
      resume = resolve;
    });
    const app = fixture(chat(), { attachments, onPayloadGet: () => held });
    const pending = app.service.uploadAttachment("device-1", "chat-1", {
      kind: "text",
      name: "private.txt",
      mimeType: "text/plain",
      text: "private",
    });
    if (revoke === "device") app.service.revokeDevice("device-1");
    else attachments.beginChatDeletion("chat-1")();
    resume();
    await assert.rejects(
      pending,
      (error: unknown) => (error as { code?: string }).code === "handle_invalid",
    );
  }
});

test("chat cleanup releases upload capacity across devices and preserves other chats", () => {
  const store = new AidenRemoteAttachmentStore({ maxEntries: 3 });
  const input = { kind: "text", name: "private.txt", mimeType: "text/plain", text: "private" };
  const first = store.upload("device-1", "chat-1", input);
  const second = store.upload("device-2", "chat-1", input);
  const retained = store.upload("device-1", "chat-2", input);
  const finish = store.beginChatDeletion("chat-1");
  assert.throws(() => store.upload("device-1", "chat-1", input));
  store.revokeChat("chat-1");
  store.revokeChat("chat-1");
  finish();
  for (const [device, id] of [
    ["device-1", first.id],
    ["device-2", second.id],
  ]) {
    assert.throws(() => store.consume(device!, "chat-1", [id]));
  }
  assert.equal(store.consume("device-1", "chat-2", [retained.id])?.[0]?.text, "private");
  store.upload("device-1", "chat-3", input);
  const nextDeletion = store.beginChatDeletion("chat-1");
  finish();
  assert.throws(() => store.beginUpload("device-1", "chat-1"));
  nextDeletion();
});

test("invalidated uploads remain bounded until their retained request bodies settle", () => {
  const store = new AidenRemoteAttachmentStore();
  const leases = Array.from({ length: 256 }, () => store.beginUpload("device-1", "chat-1"));
  store.revokeDevice("device-1");
  assert.throws(
    () => store.beginUpload("device-2", "chat-2"),
    (error: unknown) => (error as { code?: string }).code === "handle_capacity",
  );
  for (const lease of leases) {
    assert.throws(() => lease.assertCurrent());
    lease.release();
  }
  store.beginUpload("device-2", "chat-2").release();
});

test("a remote turn draws visuals by the Mac's Appearance setting and knows they arrive as images", async () => {
  const off = fixture(chat(), { inlineVisuals: async () => "off" });
  await off.service.startTurn("device-1", "chat-1", "visuals-turn-001", { text: "chart this" });
  assert.equal(off.lastParams()?.inlineVisuals, "off");
  assert.equal(off.lastGenerationOptions()?.visualAudience, "remote");

  const automatic = fixture(chat(), { inlineVisuals: async () => "automatic" });
  await automatic.service.startTurn("device-1", "chat-1", "visuals-turn-002", {
    text: "chart this",
  });
  assert.equal(automatic.lastParams()?.inlineVisuals, "automatic");

  // An unreadable setting never costs the phone its turn; it gets the default.
  const unreadable = fixture(chat(), {
    inlineVisuals: async () => {
      throw new Error("settings unreadable");
    },
  });
  await unreadable.service.startTurn("device-1", "chat-1", "visuals-turn-003", {
    text: "chart this",
  });
  assert.equal(unreadable.starts(), 1);
  assert.equal(unreadable.lastParams()?.inlineVisuals, undefined);
});

test("a device without question prompts keeps the question tool declared and has its call refused", async () => {
  // What the client refuses for a turn started with these options.
  const questionRefusal = (options: Record<string, unknown> | null) =>
    chatTurnToolRefusal(
      { usageSource: "chat", bot: false, assistant: false, harnessProvider: false },
      chatTurnAudienceFor((options ?? {}) as ChatTurnAudienceOptions, {}),
    )("ask_user_question");

  const supported = fixture(chat(), {
    deviceSupportsQuestionPrompts: async (deviceId) => deviceId === "device-1",
  });
  await supported.service.startTurn("device-1", "chat-1", "question-turn-001", {
    text: "help me choose",
  });
  const supportedOptions = supported.lastGenerationOptions();
  assert.equal(supportedOptions?.excludeToolNames, undefined);
  assert.equal(
    questionRefusal(supportedOptions),
    undefined,
    "capable devices can answer ask_user_question",
  );

  const unsupported = fixture(chat(), {
    deviceSupportsQuestionPrompts: async () => false,
  });
  await unsupported.service.startTurn("device-1", "chat-1", "question-turn-002", {
    text: "help me choose",
  });
  const unsupportedOptions = unsupported.lastGenerationOptions();
  assert.equal(
    unsupportedOptions?.excludeToolNames,
    undefined,
    "the chat's tool list stays the same",
  );
  assert.match(
    questionRefusal(unsupportedOptions) ?? "",
    /^ask_user_question is not available in this turn: .*question prompts/u,
  );

  const missingGate = fixture(chat());
  await missingGate.service.startTurn("device-1", "chat-1", "question-turn-003", {
    text: "help me choose",
  });
  assert.match(
    questionRefusal(missingGate.lastGenerationOptions()) ?? "",
    /not available in this turn/u,
    "without a host capability lookup the question call must be refused",
  );
});

test("an outside MCP app's turns are never offered child_chats; a phone's are", async () => {
  const apps = new Set(["mcp-app-1"]);
  const remote = fixture(chat(), { deviceIsOutsideApp: async (deviceId) => apps.has(deviceId) });
  await remote.service.startTurn("mcp-app-1", "chat-1", "outside-app-turn-001", {
    text: "start some chats",
  });
  assert.equal(remote.lastGenerationOptions()?.excludeToolNames instanceof Set, true);
  assert.equal(
    (remote.lastGenerationOptions()?.excludeToolNames as Set<string>).has("child_chats"),
    true,
  );
  assert.equal(remote.lastGenerationOptions()?.approvalsUnavailable, true);

  const phone = fixture(chat(), { deviceIsOutsideApp: async (deviceId) => apps.has(deviceId) });
  await phone.service.startTurn("device-1", "chat-1", "phone-turn-00001", {
    text: "start some chats",
  });
  assert.equal(phone.lastGenerationOptions()?.excludeToolNames, undefined);
  assert.equal(phone.lastGenerationOptions()?.approvalsUnavailable, undefined);
});

test("chat skill catalog revalidates the workspace projection and narrows Bot chats", async () => {
  const entries = [
    {
      invocationId: `sk1_${"a".repeat(43)}`,
      name: "review-code",
      description: "Review changes.",
      source: "workspace" as const,
      available: true,
    },
  ];
  const app = fixture(chat({ workspaceId: "workspace-9" }), {
    skillCatalog: async (workspaceId) => {
      assert.equal(workspaceId, "workspace-9");
      return entries;
    },
  });
  const catalog = await app.service.chatSkillCatalog("device-1", "chat-1");
  assert.deepEqual(catalog, { skills: entries });

  const botEntries = [
    {
      invocationId: `sk1_${"b".repeat(43)}`,
      name: "bot-skill",
      description: "Bot scoped.",
      source: "configured" as const,
      available: true,
    },
  ];
  const botApp = fixture(chat({ botId: "bot-1", workspaceId: "workspace-9" }), {
    retainedBotChatAuthorizer: () => true,
    skillCatalog: async () => {
      throw new Error("bot chats must not read the raw workspace catalog");
    },
    botSkillCatalog: async (deviceId, botId, chatId, workspaceId) => {
      assert.equal(deviceId, "device-1");
      assert.equal(botId, "bot-1");
      assert.equal(chatId, "chat-1");
      assert.equal(workspaceId, "workspace-9");
      return botEntries;
    },
  });
  const botCatalog = await botApp.service.chatSkillCatalog("device-1", "chat-1");
  assert.deepEqual(botCatalog, { skills: botEntries });
});

test("chat skill catalog fails closed without a wired registry", async () => {
  const app = fixture(chat());
  // The catalog method always exists, so hosts ask whether skills are wired.
  assert.equal(app.service.supportsSkills, false);
  const catalogOnly = fixture(chat(), { skillCatalog: async () => [] });
  assert.equal(
    catalogOnly.service.supportsSkills,
    false,
    "listing without running would offer skills a turn refuses",
  );
  const wired = fixture(chat(), {
    skillCatalog: async () => [],
    deviceSupportsSkillInvocation: async () => true,
    resolveSkillInvocation: async () => {
      throw new Error("not reached");
    },
  });
  assert.equal(wired.service.supportsSkills, true);
  await assert.rejects(
    app.service.chatSkillCatalog("device-1", "chat-1"),
    (error: unknown) =>
      (error as { code?: string; status?: number }).code === "not_found" &&
      (error as { status?: number }).status === 404,
  );
});

test("chat skill catalog returns empty for chats without a real workspace", async () => {
  const app = fixture(chat({ workspaceId: "assistant" }), {
    skillCatalog: async () => {
      throw new Error("assistant chats must not reach the workspace catalog");
    },
  });
  assert.deepEqual(await app.service.chatSkillCatalog("device-1", "chat-1"), { skills: [] });
});

test("remote skill turn requires the negotiated grant and rides the desktop lease", async () => {
  const app = fixture(chat({ workspaceId: "workspace-9" }), {
    deviceSupportsSkillInvocation: async () => true,
    resolveSkillInvocation: async (workspaceId, invocationId) => {
      assert.equal(workspaceId, "workspace-9");
      assert.equal(invocationId, `sk1_${"a".repeat(43)}`);
      return {
        stableId: "skill:review",
        name: "review-code",
        description: "Review changes.",
        instructions: "Review the diff carefully.",
        source: "workspace",
        enabled: true,
        available: true,
        invocationId,
        toolKey: "skill_review_code",
      };
    },
  });
  const accepted = await app.service.startTurn("device-1", "chat-1", "skill-turn-00000001", {
    text: "check this diff",
    skill: {
      version: 1,
      invocationId: `sk1_${"a".repeat(43)}`,
      displayName: "review-code",
      source: "workspace",
    },
  });
  assert.equal(accepted.status, "accepted");
  const preparedCalls = app.preparedInvocations();
  assert.equal(preparedCalls.length, 1, "the turn lease must receive the expanded prompt");
  assert.ok(preparedCalls[0]!.formattedPrompt.includes("Review the diff carefully."));
  const userMessage = app
    .current()
    ?.messages.find((message) => message.content === "check this diff");
  assert.deepEqual(userMessage?.skill, {
    version: 1,
    name: "review-code",
    source: "workspace",
  });

  const denied = fixture(chat(), {
    deviceSupportsSkillInvocation: async () => false,
    resolveSkillInvocation: async () => {
      throw new Error("must not resolve without the grant");
    },
  });
  await assert.rejects(
    denied.service.startTurn("device-1", "chat-1", "skill-denied-00001", {
      text: "hi",
      skill: {
        version: 1,
        invocationId: `sk1_${"a".repeat(43)}`,
        displayName: "review-code",
        source: "workspace",
      },
    }),
    (error: unknown) =>
      (error as { code?: string; status?: number }).code === "capability_denied" &&
      (error as { status?: number }).status === 403,
  );
  assert.equal(denied.appends(), 0);
});

test("remote skill turn maps lease failures onto the remote vocabulary", async () => {
  const app = fixture(chat(), {
    deviceSupportsSkillInvocation: async () => true,
    resolveSkillInvocation: async () => {
      throw new SkillInvocationError("skill_changed", "The skill changed after it was listed.");
    },
  });
  await assert.rejects(
    app.service.startTurn("device-1", "chat-1", "skill-stale-0000001", {
      text: "hi",
      skill: {
        version: 1,
        invocationId: `sk1_${"a".repeat(43)}`,
        displayName: "review-code",
        source: "workspace",
      },
    }),
    (error: unknown) =>
      (error as { code?: string; status?: number }).code === "skill_unavailable" &&
      (error as { status?: number }).status === 409,
  );
  assert.equal(app.appends(), 0);
  // A failed preparation must release the turn so the next send is admitted.
  const retry = await app.service.startTurn("device-1", "chat-1", "skill-retry-0000001", {
    text: "plain",
  });
  assert.equal(retry.status, "accepted");
});

test("chat skill catalog maps registry failures onto the remote vocabulary", async () => {
  const app = fixture(chat({ workspaceId: "workspace-9" }), {
    skillCatalog: async () => {
      throw new SkillInvocationError("workspace_changed", "The workspace changed.");
    },
  });
  await assert.rejects(
    app.service.chatSkillCatalog("device-1", "chat-1"),
    (error: unknown) =>
      (error as { code?: string; status?: number }).code === "skill_unavailable" &&
      (error as { status?: number }).status === 409,
  );
});

const resolvedSkill = {
  stableId: "skill:review",
  name: "review-code",
  description: "Review changes.",
  instructions: "Review the diff carefully.",
  source: "workspace" as const,
  enabled: true,
  available: true,
  invocationId: `sk1_${"a".repeat(43)}`,
  toolKey: "skill_review_code",
};

const skillInvocation = {
  version: 1 as const,
  invocationId: `sk1_${"a".repeat(43)}`,
  displayName: "review-code",
  source: "workspace" as const,
};

test("remote skill turn rejects while its workspace is changing, keeping its attachment for the resend", async () => {
  const app = fixture(chat({ workspaceId: "workspace-9" }), {
    deviceSupportsSkillInvocation: async () => true,
    resolveSkillInvocation: async () => resolvedSkill,
  });
  const notes = await app.service.uploadAttachment("device-1", "chat-1", {
    name: "diff-notes.md",
    mimeType: "text/markdown",
    kind: "text",
    text: "# Diff notes",
  });
  const endMutation = workspaceMutationGate.begin("workspace-9");
  try {
    await assert.rejects(
      app.service.startTurn("device-1", "chat-1", "skill-gated-000001", {
        text: "check this diff",
        skill: skillInvocation,
        attachmentIds: [notes.id],
      }),
      (error: unknown) =>
        (error as { code?: string; status?: number }).code === "rate_limited" &&
        (error as { status?: number }).status === 429,
    );
    assert.equal(app.appends(), 0);
  } finally {
    endMutation();
  }
  // Once the workspace settles, the phone's resend under a fresh key is
  // admitted with the same attachment, which the refused send gave back.
  const retry = await app.service.startTurn("device-1", "chat-1", "skill-gated-retry1", {
    text: "check this diff",
    skill: skillInvocation,
    attachmentIds: [notes.id],
  });
  assert.equal(retry.status, "accepted");
  assert.deepEqual(
    retry.message.attachments?.map((attachment) => attachment.name),
    ["diff-notes.md"],
  );
  // Spent by the accepted send: a third send can no longer use it.
  await assert.rejects(
    app.service.startTurn("device-1", "chat-1", "skill-gated-again1", {
      text: "check this diff",
      attachmentIds: [notes.id],
    }),
    (error: unknown) => (error as { status?: number }).status === 409,
  );
});

test("remote skill turn aborts the append when its workspace changes mid-prepare", async () => {
  let endMutation: (() => void) | undefined;
  const app = fixture(chat({ workspaceId: "workspace-9" }), {
    deviceSupportsSkillInvocation: async () => true,
    resolveSkillInvocation: async () => {
      // The registry still resolves, but the workspace begins changing before
      // the append commits; the admission abort must release the turn.
      endMutation = workspaceMutationGate.begin("workspace-9");
      return resolvedSkill;
    },
  });
  try {
    await assert.rejects(
      app.service.startTurn("device-1", "chat-1", "skill-abort-000001", {
        text: "check this diff",
        skill: skillInvocation,
      }),
      (error: unknown) =>
        (error as { code?: string; status?: number }).code === "rate_limited" &&
        (error as { status?: number }).status === 429,
    );
    assert.equal(app.appends(), 0);
  } finally {
    endMutation?.();
  }
});

function conversation(count: number, content = (index: number) => `Message ${index}`): Chat {
  return chat({
    messages: Array.from({ length: count }, (_, index) => ({
      id: `message-${index}`,
      role: index % 2 === 0 ? ("user" as const) : ("assistant" as const),
      content: content(index),
      createdAt: 2_000 + index,
    })),
  });
}

test("the messages window pages backwards from the newest message without gaps", () => {
  const source = conversation(7);
  const pages: string[][] = [];
  let before: string | undefined;
  for (;;) {
    const page = projectAidenRemoteChatMessagesWindow(source, {
      ...(before ? { before } : {}),
      limit: 3,
    });
    assert.equal(page.chatId, "chat-1");
    assert.equal(page.revision, projectAidenRemoteChat(source).revision);
    pages.push(page.messages.map((message) => message.id));
    if (!page.hasOlder) break;
    before = page.messages[0]!.id;
  }
  assert.deepEqual(pages, [
    ["message-4", "message-5", "message-6"],
    ["message-1", "message-2", "message-3"],
    ["message-0"],
  ]);
});

test("the messages window hides system messages and refuses an unknown anchor", () => {
  const source = conversation(3);
  source.messages.splice(1, 0, {
    id: "system-1",
    role: "system",
    content: "instructions",
    createdAt: 2_000,
  });
  const page = projectAidenRemoteChatMessagesWindow(source, { limit: 50 });
  assert.deepEqual(
    page.messages.map((message) => message.id),
    ["message-0", "message-1", "message-2"],
  );
  assert.equal(page.hasOlder, false);

  for (const before of ["system-1", "message-missing"]) {
    assert.throws(
      () => projectAidenRemoteChatMessagesWindow(source, { before, limit: 10 }),
      (error: unknown) =>
        error instanceof AidenRemoteServiceError && error.code === "revision_conflict",
    );
  }
});

test("a messages window stays within the JSON budget and reports the trimmed history", () => {
  const source = conversation(8, (index) => `${index}`.padEnd(300_000, "x"));
  const page = projectAidenRemoteChatMessagesWindow(source, { limit: 8 });
  assert.ok(Buffer.byteLength(JSON.stringify(page)) <= AIDEN_REMOTE_MAX_JSON_RESPONSE_BYTES);
  assert.ok(page.messages.length > 0 && page.messages.length < 8);
  // The newest messages are kept and the trimmed older ones stay reachable.
  assert.equal(page.messages[page.messages.length - 1]!.id, "message-7");
  assert.equal(page.hasOlder, true);
  const older = projectAidenRemoteChatMessagesWindow(source, {
    before: page.messages[0]!.id,
    limit: 8,
  });
  assert.equal(
    older.messages[older.messages.length - 1]!.id,
    `message-${8 - page.messages.length - 1}`,
  );
});

test("a messages window carries the chat metadata a whole-chat read would, so renames and model changes reach windowed readers", async () => {
  const source = conversation(5);
  const before = projectAidenRemoteChatMessagesWindow(source, { limit: 2 });
  const { messages: _messages, id, ...wholeMetadata } = projectAidenRemoteChat(source);
  const { messages: _page, chatId, hasOlder: _hasOlder, ...windowMetadata } = before;
  assert.equal(chatId, id);
  assert.deepEqual(windowMetadata, wholeMetadata);

  // The desktop renames the chat and switches its model without touching history.
  const changed = {
    ...source,
    title: "Renamed on the Mac",
    providerId: "provider-2",
    model: "model-2",
    updatedAt: 3_000,
  };
  const after = projectAidenRemoteChatMessagesWindow(changed, { limit: 2 });
  assert.deepEqual(after.messages, before.messages);
  assert.equal(after.title, "Renamed on the Mac");
  assert.equal(after.providerId, "provider-2");
  assert.equal(after.modelId, "model-2");
  assert.equal(after.updatedAt, new Date(3_000).toISOString());
  assert.notEqual(after.revision, before.revision);

  // A chat without a complete model selection omits both fields, as chat reads do.
  const unselected = projectAidenRemoteChatMessagesWindow({ ...source, model: "" }, { limit: 2 });
  assert.equal("providerId" in unselected || "modelId" in unselected, false);

  let pending = true;
  const app = fixture(source, { isTitlePending: () => pending });
  assert.equal((await app.service.messagesWindow("chat-1", { limit: 2 })).titlePending, true);
  pending = false;
  assert.equal("titlePending" in (await app.service.messagesWindow("chat-1", { limit: 2 })), false);
});

/** A source chat with two settled turns; the second prompt carries an image. */
function forkSource(): Chat {
  return chat({
    messages: [
      { id: "u1", role: "user", content: "Why does it fail?", createdAt: 1_100 },
      { id: "a1", role: "assistant", content: "A missing token.", createdAt: 1_200 },
      {
        id: "u2",
        role: "user",
        content: "Fix it.",
        createdAt: 1_300,
        attachments: [
          {
            id: "stored-image",
            name: "screen.png",
            mimeType: "image/png",
            kind: "image",
            size: Buffer.from(ONE_PIXEL_PNG, "base64").byteLength,
            data: ONE_PIXEL_PNG,
          },
        ],
      },
      { id: "a2", role: "assistant", content: "Fixed.", createdAt: 1_400 },
    ],
  });
}

/**
 * The Remote chat service over a fork service that copies the way the real
 * one does: it checks the source with the caller, then keeps the messages
 * through (after) or up to (before) the cut under new ids.
 */
function forkFixture(
  options: {
    fail?: Error;
    summaries?: NonNullable<
      ConstructorParameters<typeof AidenRemoteChatService>[0]["forks"]
    >["summaries"];
    supportsSummaries?: boolean;
    attachments?: AidenRemoteAttachmentStore;
    initial?: Chat;
  } = {},
) {
  const requests: ChatForkRequest[] = [];
  const admitted: string[] = [];
  const sourceRef: { current?: () => Chat | null } = {};
  const app = fixture(options.initial ?? forkSource(), {
    ...(options.attachments ? { attachments: options.attachments } : {}),
    forks: {
      service: {
        supportsSummaries: options.supportsSummaries ?? true,
        async fork(request, caller) {
          requests.push(structuredClone(request));
          if (options.fail) throw options.fail;
          const chat = sourceRef.current!();
          if (!chat) throw new ChatForkError("not_found", "The chat is no longer available.");
          caller.assertSource?.(chat);
          const admission = caller.admitWorkspace(chat.workspaceId!);
          admission.release();
          const { messageId, position } = request.forkAt!;
          const cut = chat.messages.findIndex((message) => message.id === messageId);
          if (cut < 0)
            throw new ChatForkError("message_not_found", "That message is no longer in this chat.");
          const kept = chat.messages
            .slice(0, position === "after" ? cut + 1 : cut)
            .map((message) => ({ ...message, id: `f-${message.id}` }));
          const forked: Chat = {
            ...chat,
            id: `fork-${requests.length}`,
            messages: kept,
            forkedFrom: {
              chatId: chat.id,
              messageId,
              position,
              at: 5_000,
              ...(request.summary
                ? {
                    summary: {
                      state: "pending" as const,
                      afterMessageId: kept[kept.length - 1]!.id,
                      ...(request.summary.instructions
                        ? { instructions: request.summary.instructions }
                        : {}),
                    },
                  }
                : {}),
            },
          };
          caller.assertInstallable?.(forked);
          return forked;
        },
      },
      admitWorkspace: (workspaceId) => {
        admitted.push(workspaceId);
        return { isAborted: () => false, release: () => undefined };
      },
      summaries: options.summaries ?? {
        retry: async () => {
          throw new Error("unused");
        },
        skip: async () => {
          throw new Error("unused");
        },
        cancel: () => false,
      },
    },
  });
  sourceRef.current = app.current;
  return { ...app, requests, admitted };
}

function hasCode(code: string, status?: number) {
  return (error: unknown) =>
    (error as { code?: string }).code === code &&
    (status === undefined || (error as { status?: number }).status === status);
}

test("a Remote fork after a reply checks the revision, records lineage and replays by key", async () => {
  const app = forkFixture();
  const { revision } = await app.service.get("chat-1");

  await assert.rejects(
    app.service.fork("device-1", "chat-1", "rev_stale", "fork-key-000000000001", {
      messageId: "a1",
      position: "after",
    }),
    hasCode("revision_conflict", 409),
  );

  const key = "fork-key-000000000002";
  const forked = await app.service.fork("device-1", "chat-1", revision, key, {
    messageId: "a1",
    position: "after",
    summary: { focus: "  the parser  " },
  });
  // The response is exactly what a paired client parses.
  assert.deepEqual(parseAidenRemoteChatForkResult(JSON.parse(JSON.stringify(forked))), forked);
  assert.deepEqual(
    forked.chat.messages.map(({ text }) => text),
    ["Why does it fail?", "A missing token."],
  );
  assert.deepEqual(forked.chat.forkedFrom, {
    chatId: "chat-1",
    messageId: "a1",
    position: "after",
    at: new Date(5_000).toISOString(),
    summary: { state: "pending", afterMessageId: "f-a1", focus: "the parser" },
  });
  assert.equal(forked.prefill, undefined);
  assert.deepEqual(app.admitted, ["workspace-1"]);

  // A retry with the same key gets the same fork; nothing is copied twice.
  const notified = app.notifications();
  assert.deepEqual(
    await app.service.fork("device-1", "chat-1", revision, key, {
      messageId: "a1",
      position: "after",
      summary: { focus: "  the parser  " },
    }),
    forked,
  );
  assert.equal(app.requests.length, 2);
  assert.equal(app.notifications(), notified);
});

test("a Remote fork before a prompt returns it to edit with its attachments restaged", async () => {
  let sequence = 0;
  const attachments = new AidenRemoteAttachmentStore({
    now: () => 20_000,
    randomId: () => `att_${String(sequence++).padStart(43, "C")}`,
  });
  const app = forkFixture({ attachments });
  const { revision } = await app.service.get("chat-1");

  const forked = await app.service.fork("device-1", "chat-1", revision, "fork-key-000000000003", {
    messageId: "u2",
    position: "before",
  });
  assert.deepEqual(
    forked.chat.messages.map(({ text }) => text),
    ["Why does it fail?", "A missing token."],
  );
  assert.equal(forked.prefill?.text, "Fix it.");
  const [staged] = forked.prefill?.attachments ?? [];
  assert.equal(staged?.name, "screen.png");
  assert.equal(forked.prefill?.attachments?.length, 1);
  assert.deepEqual(parseAidenRemoteChatForkResult(JSON.parse(JSON.stringify(forked))), forked);

  // The staged attachment sends with the next turn in the fork, for this device only.
  assert.throws(
    () => attachments.consume("device-2", forked.chat.id, [staged!.id]),
    hasCode("handle_wrong_device"),
  );
  assert.throws(
    () => attachments.consume("device-1", "chat-1", [staged!.id]),
    hasCode("handle_invalid"),
  );
  const [resent] = attachments.consume("device-1", forked.chat.id, [staged!.id]) ?? [];
  assert.equal(resent?.data, ONE_PIXEL_PNG);

  // A fork after a reply keeps the prompt in history, so there is nothing to edit.
  const after = await app.service.fork("device-1", "chat-1", revision, "fork-key-000000000004", {
    messageId: "a2",
    position: "after",
  });
  assert.equal(after.prefill, undefined);
});

test("attachments that cannot be restaged are omitted without failing the rest", () => {
  let sequence = 0;
  const store = new AidenRemoteAttachmentStore({
    now: () => 20_000,
    randomId: () => `att_${String(sequence++).padStart(43, "D")}`,
  });
  const text = (index: number) => ({
    id: `stored-${index}`,
    name: `note-${index}.txt`,
    mimeType: "text/plain",
    kind: "text" as const,
    size: 1,
    text: "x",
  });
  const broken = {
    id: "stored-gif",
    name: "old.gif",
    mimeType: "image/gif",
    kind: "image" as const,
    size: 35,
    data: ONE_PIXEL_GIF,
  };

  const { staged, omitted } = store.stage("device-1", "fork-1", [
    broken,
    ...Array.from({ length: 11 }, (_, index) => text(index)),
  ]);
  // One turn holds ten attachments; the unsupported image and the eleventh-plus are omitted.
  assert.equal(staged.length, 9);
  assert.equal(omitted, 3);
  assert.deepEqual(
    staged.map(({ name }) => name),
    Array.from({ length: 9 }, (_, index) => `note-${index}.txt`),
  );

  const deleting = store.beginChatDeletion("fork-2");
  assert.throws(() => store.stage("device-1", "fork-2", [text(0)]), hasCode("not_found", 404));
  deleting();
});

test("Remote fork failures carry the status and code a client acts on", async () => {
  const run = async (fail: Error | undefined, input: unknown, initial?: Chat) => {
    const app = forkFixture({ ...(fail ? { fail } : {}), ...(initial ? { initial } : {}) });
    const { revision } = await app.service.get("chat-1");
    return app.service.fork(
      "device-1",
      "chat-1",
      revision,
      `fork-key-${String(Math.random()).slice(2, 14).padEnd(12, "0")}`,
      input,
    );
  };
  const cut = { messageId: "a1", position: "after" };

  await assert.rejects(
    run(new ChatForkError("busy", "Busy."), cut),
    (error: unknown) =>
      hasCode("operation_in_progress", 409)(error) &&
      (error as { retryable?: boolean }).retryable === true,
  );
  await assert.rejects(
    run(undefined, { messageId: "missing", position: "after" }),
    hasCode("not_found", 404),
  );
  await assert.rejects(
    run(new ChatForkError("ineligible", "Pick a settled reply."), cut),
    hasCode("invalid_request", 400),
  );
  await assert.rejects(
    run(new ChatForkError("too_large", "Too large."), cut),
    hasCode("payload_too_large", 413),
  );
  await assert.rejects(
    run(new ChatForkError("unavailable", "Recovering."), cut),
    hasCode("operation_in_progress", 409),
  );

  for (const malformed of [
    { messageId: "a1" },
    { messageId: "a1", position: "middle" },
    { messageId: "a1/../x", position: "after" },
    { messageId: "a1", position: "after", extra: true },
    { messageId: "a1", position: "after", summary: { focus: "   " } },
    { messageId: "a1", position: "after", summary: { focus: "x".repeat(1_001) } },
    // The desktop's internal name for the focus is not part of the wire.
    { messageId: "a1", position: "after", summary: { instructions: "parser" } },
  ]) {
    await assert.rejects(
      run(undefined, malformed),
      hasCode("invalid_request", 400),
      JSON.stringify(malformed),
    );
  }

  // Bot chats are not forked from a paired device.
  await assert.rejects(
    run(undefined, cut, { ...forkSource(), botId: "bot-1" }),
    hasCode("not_found", 404),
  );
});

test("a host without summaries refuses Fork with summary but still forks", async () => {
  const app = forkFixture({ supportsSummaries: false });
  assert.equal(app.service.supportsForks, true);
  assert.equal(app.service.supportsForkSummaries, false);
  const { revision } = await app.service.get("chat-1");
  await assert.rejects(
    app.service.fork("device-1", "chat-1", revision, "fork-key-000000000005", {
      messageId: "a1",
      position: "after",
      summary: {},
    }),
    hasCode("not_found", 404),
  );
  assert.equal(app.requests.length, 0);
  const plain = await app.service.fork("device-1", "chat-1", revision, "fork-key-000000000006", {
    messageId: "a1",
    position: "after",
  });
  assert.equal(plain.chat.forkedFrom?.summary, undefined);
  await assert.rejects(app.service.cancelForkSummary(plain.chat.id), hasCode("not_found", 404));
});

test("fork summary actions reach only forks with a summary and report a moved-on summary as a conflict", async () => {
  const pending: Chat = {
    ...forkSource(),
    forkedFrom: {
      chatId: "source-1",
      messageId: "a1",
      position: "after",
      at: 5_000,
      summary: { state: "failed", afterMessageId: "a2", error: "Summary cancelled." },
    },
  };
  const calls: string[] = [];
  const storageFailure = new Error("EACCES: /Users/private/Library/Aiden/chats/chat-1.json");
  const app = forkFixture({
    initial: pending,
    summaries: {
      retry: async (chatId) => {
        calls.push(`retry:${chatId}`);
        throw calls.length === 1
          ? new ForkSummaryStateError("Only a failed summary can be retried.")
          : storageFailure;
      },
      skip: async (chatId) => {
        calls.push(`skip:${chatId}`);
        const { summary: _summary, ...lineage } = pending.forkedFrom!;
        return { ...pending, forkedFrom: lineage };
      },
      cancel: (chatId) => {
        calls.push(`cancel:${chatId}`);
        return false;
      },
    },
  });
  assert.equal(app.service.supportsForkSummaries, true);

  await assert.rejects(
    app.service.retryForkSummary("chat-1"),
    (error: unknown) =>
      hasCode("revision_conflict", 409)(error) &&
      (error as Error).message === "Only a failed summary can be retried.",
  );
  // Anything else is not a conflict, and its text is not handed to the device as one.
  await assert.rejects(
    app.service.retryForkSummary("chat-1"),
    (error: unknown) => error === storageFailure,
  );
  const skipped = await app.service.skipForkSummary("chat-1");
  assert.equal(skipped.forkedFrom?.summary, undefined);
  assert.equal(skipped.forkedFrom?.chatId, "source-1");
  assert.deepEqual(await app.service.cancelForkSummary("chat-1"), { cancelled: false });
  assert.deepEqual(calls, ["retry:chat-1", "retry:chat-1", "skip:chat-1", "cancel:chat-1"]);

  // A chat that is not a fork with a summary has no summary to act on.
  const plain = forkFixture({
    summaries: { retry: async () => pending, skip: async () => pending, cancel: () => true },
  });
  await assert.rejects(plain.service.cancelForkSummary("chat-1"), hasCode("not_found", 404));
});

test("a fork summary reaches a paired device without host files or provider errors", async () => {
  const lineage = (summary: NonNullable<NonNullable<Chat["forkedFrom"]>["summary"]>): Chat => ({
    ...forkSource(),
    forkedFrom: { chatId: "source-1", messageId: "a1", position: "after", at: 5_000, summary },
  });
  const files = {
    read: ["/Users/private/project/secret.ts"],
    modified: ["/Users/private/project/parser.ts"],
  };
  const read = async (chat: Chat) => {
    const projected = await forkFixture({ initial: chat }).service.get("chat-1");
    // Every summary state parses the way a paired client parses it.
    assert.deepEqual(
      parseAidenRemoteChatProjection(JSON.parse(JSON.stringify(projected))),
      projected,
    );
    return projected.forkedFrom?.summary;
  };

  assert.deepEqual(
    await read(
      lineage({
        state: "failed",
        afterMessageId: "a2",
        instructions: "the parser",
        files,
        error: "401 Unauthorized from https://api.provider.example/v1 (key sk-live-123)",
      }),
    ),
    {
      state: "failed",
      afterMessageId: "a2",
      focus: "the parser",
      error: "The summary could not be generated.",
    },
  );
  // Aiden's own failure text is safe to show as it is.
  assert.deepEqual(
    await read(lineage({ state: "failed", afterMessageId: "a2", error: "Summary cancelled." })),
    { state: "failed", afterMessageId: "a2", error: "Summary cancelled." },
  );
  assert.deepEqual(
    await read(
      lineage({ state: "ready", afterMessageId: "a2", text: "Settled on revision 21.", files }),
    ),
    { state: "ready", afterMessageId: "a2", text: "Settled on revision 21." },
  );
});

test("a Remote fork before a prompt restages its photo from the Mac's image file", async (t) => {
  const directory = await mkdtemp(join(tmpdir(), "aiden-remote-fork-image-"));
  t.after(() => rm(directory, { recursive: true, force: true }));
  const store = createChatStore(async () => directory);
  const created = await store.create({ title: "Photo", workspaceId: "workspace-1" });
  await store.appendMessage(created.id, { role: "user", content: "Why does it fail?" });
  await store.appendMessage(created.id, { role: "assistant", content: "A missing token." });
  const photo = {
    id: "screen",
    name: "screen.png",
    mimeType: "image/png",
    kind: "image" as const,
    size: Buffer.from(ONE_PIXEL_PNG, "base64").length,
    data: ONE_PIXEL_PNG,
  };
  const source = await store.appendMessage(created.id, {
    role: "user",
    content: "Fix it.",
    attachments: [photo],
  });
  let sequence = 0;
  const attachments = new AidenRemoteAttachmentStore({
    now: () => 20_000,
    randomId: () => `att_${String(sequence++).padStart(43, "E")}`,
  });
  const app = fixture(source, {
    attachments,
    readImage: (sha256, size) => store.readImage(sha256, size),
    forks: {
      service: createChatForkService({
        chatStore: store,
        beginChatCopy: () => () => undefined,
        workspaceExists: async () => true,
      }),
      admitWorkspace: () => ({ isAborted: () => false, release: () => undefined }),
    },
  });
  const { revision } = await app.service.get(source.id);
  const forked = await app.service.fork("device-1", source.id, revision, "fork-key-000000000098", {
    messageId: source.messages[2]!.id,
    position: "before",
  });
  assert.equal(forked.prefill?.text, "Fix it.");
  assert.deepEqual(
    forked.prefill?.attachments?.map(({ name }) => name),
    ["screen.png"],
  );
  const [resent] =
    attachments.consume("device-1", forked.chat.id, [forked.prefill!.attachments![0]!.id]) ?? [];
  assert.equal(resent?.data, ONE_PIXEL_PNG);
});

test("a fork too large to send from a paired device is refused without creating it", async (t) => {
  const directory = await mkdtemp(join(tmpdir(), "aiden-remote-fork-"));
  t.after(() => rm(directory, { recursive: true, force: true }));
  const store = createChatStore(async () => directory);
  let source = await store.create({ title: "Long", workspaceId: "workspace-1" });
  for (let index = 0; index < 6; index += 1) {
    source = await store.appendMessage(source.id, {
      role: index % 2 === 0 ? "user" : "assistant",
      content: String(index).repeat(190_000),
    });
  }
  const app = fixture(source, {
    forks: {
      service: createChatForkService({
        chatStore: store,
        beginChatCopy: () => () => undefined,
        workspaceExists: async () => true,
      }),
      admitWorkspace: () => ({ isAborted: () => false, release: () => undefined }),
    },
  });
  // The whole chat is too large to read at once, so a client pages it.
  const { revision } = await app.service.messagesWindow(source.id, { limit: 1 });
  const lastReply = source.messages[source.messages.length - 1]!.id;
  const fork = () =>
    app.service.fork("device-1", source.id, revision, "fork-key-000000000099", {
      messageId: lastReply,
      position: "after",
    });

  await assert.rejects(fork(), hasCode("payload_too_large", 413));
  assert.deepEqual(
    (await store.list()).map(({ id }) => id),
    [source.id],
  );
  // A retry with the same key is refused like any replayed rejection, and still creates nothing.
  await assert.rejects(fork(), hasCode("internal_error", 409));
  assert.equal((await store.list()).length, 1);
});

/**
 * A chat in workspace-1 whose folder can be moved away, a second workspace
 * with its folder in place, the real chat store and the real fork service.
 */
async function continueFixture(
  t: { after: (fn: () => unknown) => void },
  options: {
    capable?: (deviceId: string) => boolean;
    continueWired?: boolean;
    botId?: string;
    replied?: boolean;
  } = {},
) {
  const root = await mkdtemp(join(tmpdir(), "aiden-remote-continue-"));
  t.after(() => rm(root, { recursive: true, force: true }));
  const folders: Record<string, string> = {
    "workspace-1": join(root, "project"),
    "workspace-2": join(root, "other"),
  };
  await mkdir(folders["workspace-1"]!);
  await mkdir(folders["workspace-2"]!);
  const workspace = (id: string) =>
    folders[id] ? { name: id, folderPath: folders[id]!, permission: "ask" as const } : undefined;
  await mkdir(join(root, "chats"));
  const store = createChatStore(async () => join(root, "chats"));
  const created = await store.create({
    title: "Parser",
    workspaceId: "workspace-1",
    ...(options.botId ? { botId: options.botId } : {}),
  });
  let source = await store.appendMessage(created.id, {
    role: "user",
    content: "Why does it fail?",
  });
  if (options.replied !== false) {
    await store.appendMessage(created.id, { role: "assistant", content: "A missing token." });
    await store.appendMessage(created.id, { role: "user", content: "Fix it." });
    source = await store.appendMessage(created.id, { role: "assistant", content: "Fixed." });
  }
  const admitted: string[] = [];
  const app = fixture(source, {
    ...(options.botId ? { retainedBotChatAuthorizer: () => true } : {}),
    workspaceFolderRefusal: async (id) => {
      const record = workspace(id);
      return record ? workspaceFolderRemoteRefusal(record) : undefined;
    },
    deviceSupportsContinueInNewChat: async (deviceId) => options.capable?.(deviceId) ?? true,
    forks: {
      service: createChatForkService({
        chatStore: store,
        beginChatCopy: () => () => undefined,
        workspaceExists: async (id) => workspace(id) !== undefined,
        ...(options.continueWired === false
          ? {}
          : {
              workspaceFolderMissing: async (id: string) =>
                Boolean(workspace(id) && (await workspaceFolderMissing(workspace(id)!))),
            }),
      }),
      admitWorkspace: (id) => {
        admitted.push(id);
        return { isAborted: () => false, release: () => undefined };
      },
    },
  });
  return { ...app, root, folders, store, source, admitted };
}

test("a phone that negotiated it hears why the folder is gone and continues the whole chat in another workspace, leaving the original as it is", async (t) => {
  const app = await continueFixture(t);
  await rm(app.folders["workspace-1"]!, { recursive: true });

  const refusal = await app.service
    .startTurn("device-1", app.source.id, "continue-refused-turn-0001", { text: "still there?" })
    .then(
      () => undefined,
      (error: unknown) => error,
    );
  assert.ok(refusal instanceof AidenRemoteServiceError);
  assert.equal(refusal.code, "workspace_unavailable");
  assert.equal(refusal.status, 409);
  assert.deepEqual(refusal.details, { reason: "folder_missing", canContinueInNewChat: true });
  // The wire envelope a phone parses, with no path anywhere in it.
  const wire = JSON.stringify({
    error: {
      code: refusal.code,
      message: refusal.message,
      retryable: refusal.retryable,
      details: refusal.details,
    },
  });
  assert.equal(wire.includes(app.root), false, "a Remote error never carries a path");

  const { revision } = await app.service.get(app.source.id);
  const forked = await app.service.fork(
    "device-1",
    app.source.id,
    revision,
    "continue-key-00000001",
    {
      continueIn: { workspaceId: "workspace-2" },
    },
  );
  assert.deepEqual(parseAidenRemoteChatForkResult(JSON.parse(JSON.stringify(forked))), forked);
  assert.equal(JSON.stringify(forked).includes(app.root), false, "the new chat names no path");
  assert.notEqual(forked.chat.id, app.source.id);
  assert.equal(forked.chat.workspaceId, "workspace-2");
  assert.equal(forked.prefill, undefined);
  assert.deepEqual(
    forked.chat.messages.map(({ role, text }) => [role, text]),
    [
      ["user", "Why does it fail?"],
      ["assistant", "A missing token."],
      ["user", "Fix it."],
      ["assistant", "Fixed."],
    ],
  );
  assert.equal(forked.chat.forkedFrom?.chatId, app.source.id);
  assert.equal(forked.chat.forkedFrom?.position, "after");
  assert.equal(forked.chat.forkedFrom?.messageId, app.source.messages[3]!.id);

  const stored = await app.store.get(forked.chat.id);
  assert.equal(stored?.workspaceId, "workspace-2");
  const original = await app.store.get(app.source.id);
  assert.deepEqual(original, app.source, "the original chat is untouched");

  // The same key replays the same chat rather than making another.
  const replay = await app.service.fork(
    "device-1",
    app.source.id,
    revision,
    "continue-key-00000001",
    {
      continueIn: { workspaceId: "workspace-2" },
    },
  );
  assert.equal(replay.chat.id, forked.chat.id);
  assert.equal((await app.store.list()).length, 2);
});

test("an older phone hears only the missing-folder sentence, and may not continue in a new chat", async (t) => {
  const app = await continueFixture(t, { capable: () => false });
  await rm(app.folders["workspace-1"]!, { recursive: true });

  const refusal = await app.service
    .startTurn("device-1", app.source.id, "continue-plain-turn-00001", { text: "still there?" })
    .then(
      () => undefined,
      (error: unknown) => error,
    );
  assert.ok(refusal instanceof AidenRemoteServiceError);
  assert.equal(refusal.code, "workspace_unavailable");
  assert.equal(refusal.details, undefined, "older iPhones refuse detail keys they do not know");
  assert.match(refusal.message, /folder is missing on your computer/u);

  const { revision } = await app.service.get(app.source.id);
  await assert.rejects(
    app.service.fork("device-1", app.source.id, revision, "continue-key-00000002", {
      continueIn: { workspaceId: "workspace-2" },
    }),
    hasCode("capability_denied", 403),
  );
  assert.equal((await app.store.list()).length, 1, "nothing was created");
});

test("a chat with no reply yet hears it cannot be continued, and a host that cannot continue refuses the route", async (t) => {
  const fresh = await continueFixture(t, { replied: false });
  await rm(fresh.folders["workspace-1"]!, { recursive: true });
  const refusal = await fresh.service
    .startTurn("device-1", fresh.source.id, "continue-fresh-turn-00001", { text: "Hello again" })
    .then(
      () => undefined,
      (error: unknown) => error,
    );
  assert.ok(refusal instanceof AidenRemoteServiceError);
  assert.deepEqual(refusal.details, { reason: "folder_missing", canContinueInNewChat: false });

  const unwired = await continueFixture(t, { continueWired: false });
  await rm(unwired.folders["workspace-1"]!, { recursive: true });
  const plain = await unwired.service
    .startTurn("device-1", unwired.source.id, "continue-unwired-turn-001", { text: "still there?" })
    .then(
      () => undefined,
      (error: unknown) => error,
    );
  assert.ok(plain instanceof AidenRemoteServiceError);
  assert.deepEqual(plain.details, { reason: "folder_missing", canContinueInNewChat: false });
  const { revision } = await unwired.service.get(unwired.source.id);
  await assert.rejects(
    unwired.service.fork("device-1", unwired.source.id, revision, "continue-key-00000003", {
      continueIn: { workspaceId: "workspace-2" },
    }),
    hasCode("not_found", 404),
  );
});

test("Continue in a new chat refuses malformed bodies, a present folder, the same or a missing workspace, and Bot chats", async (t) => {
  const app = await continueFixture(t);
  const { revision } = await app.service.get(app.source.id);
  let key = 0;
  const fork = (body: unknown) =>
    app.service.fork(
      "device-1",
      app.source.id,
      revision,
      `continue-bad-key-${String(key++).padStart(4, "0")}`,
      body,
    );

  for (const body of [
    { continueIn: {} },
    { continueIn: { workspaceId: "workspace-2", folderPath: "/tmp" } },
    { continueIn: { workspaceId: "../workspace-2" } },
    { continueIn: "workspace-2" },
    { continueIn: { workspaceId: "workspace-2" }, messageId: "a1", position: "after" },
  ]) {
    await assert.rejects(fork(body), hasCode("invalid_request", 400), JSON.stringify(body));
  }
  // The folder is still there, so the chat keeps working where it is.
  await assert.rejects(
    fork({ continueIn: { workspaceId: "workspace-2" } }),
    hasCode("invalid_request"),
  );

  await rm(app.folders["workspace-1"]!, { recursive: true });
  await assert.rejects(
    fork({ continueIn: { workspaceId: "workspace-1" } }),
    hasCode("invalid_request"),
  );
  await assert.rejects(
    fork({ continueIn: { workspaceId: "workspace-9" } }),
    hasCode("not_found", 404),
  );
  await rm(app.folders["workspace-2"]!, { recursive: true });
  await assert.rejects(
    fork({ continueIn: { workspaceId: "workspace-2" } }),
    (error: unknown) =>
      hasCode("workspace_unavailable", 409)(error) &&
      /folder is missing too/u.test((error as Error).message),
  );
  assert.equal((await app.store.list()).length, 1, "no refusal created a chat");

  const bot = await continueFixture(t, { botId: "bot-1" });
  await rm(bot.folders["workspace-1"]!, { recursive: true });
  const botRevision = (await bot.service.get(bot.source.id)).revision;
  await assert.rejects(
    bot.service.fork("device-1", bot.source.id, botRevision, "continue-bot-key-0001", {
      continueIn: { workspaceId: "workspace-2" },
    }),
    hasCode("not_found", 404),
  );
  assert.equal((await bot.store.list()).length, 1);
});

test("Remote classification refuses feature-owned chats before any payload read", async () => {
  let payloadReads = 0;
  const { service } = fixture(chat({ owner: { kind: "design-project", projectId: "project-1" } }), {
    onPayloadGet: () => {
      payloadReads += 1;
    },
  });

  await assert.rejects(
    service.classify("chat-1"),
    (error: unknown) =>
      error instanceof AidenRemoteServiceError &&
      (error as { code?: string; status?: number }).code === "not_found" &&
      (error as { status?: number }).status === 404,
  );
  assert.equal(payloadReads, 0);
});

test("context pressure sends the host's own projection as counts, priced with a configured model", async () => {
  const projections: string[] = [];
  const desktopProjection = {
    contextTokens: 9_000,
    contextWindow: 128_000,
    inputBudgetTokens: 100_000,
    reservedTokens: 28_000,
    percentOfWindow: 7.03,
    percentOfUsableInput: 9,
    shouldCompact: false,
    messageTokens: 3_000,
    staticTokens: 6_000,
    providerUsageTokens: 8_500,
    addedAfterUsageAnchorTokens: 500,
    compressibleHistoryMessages: 2,
    source: "provider-anchored" as const,
    computedAt: 1_787_166_120_000,
    breakdown: {
      categories: [{ id: "mcp-tools" as const, tokens: 6_000 }],
      deferred: [
        {
          id: "mcp-tools" as const,
          tokens: 400,
          count: 1,
          servers: [{ name: "Acme internal tracker", count: 1, tokens: 400 }],
        },
      ],
    },
    promptCache: { ttlMs: 300_000, lastRequestAt: 1_787_166_000_000 },
  };
  const app = fixture(chat(), {
    configuredModels: ["provider-1/model-1", "custom:local/org/model-large"],
    contextPressure: async (chatId, selection) => {
      projections.push(
        `${chatId}:${selection ? `${selection.providerId}/${selection.modelId}` : "chat-model"}`,
      );
      return desktopProjection;
    },
  });
  assert.equal(app.service.supportsContextPressure, true);

  const own = await app.service.contextPressure("chat-1");
  assert.deepEqual(own, {
    chatId: "chat-1",
    pressure: {
      contextTokens: 9_000,
      contextWindow: 128_000,
      inputBudgetTokens: 100_000,
      reservedTokens: 28_000,
      percentOfWindow: 7.03,
      percentOfUsableInput: 9,
      shouldCompact: false,
      messageTokens: 3_000,
      staticTokens: 6_000,
      source: "provider-anchored",
      computedAt: 1_787_166_120_000,
    },
  });
  // Nothing about the host's tools, servers or cache reaches the device.
  assert.equal(/Acme|breakdown|promptCache|compressible/u.test(JSON.stringify(own)), false);

  await app.service.contextPressure("chat-1", {
    providerId: "custom:local",
    modelId: "org/model-large",
  });
  await assert.rejects(
    app.service.contextPressure("chat-1", { providerId: "custom:local", modelId: "retired-model" }),
    hasCode("invalid_request", 400),
  );
  await assert.rejects(app.service.contextPressure("chat-missing"), hasCode("not_found", 404));
  assert.deepEqual(projections, ["chat-1:chat-model", "chat-1:custom:local/org/model-large"]);
});

test("context pressure is null when the host cannot project, and Bot chats and unwired hosts have none", async () => {
  const nothing = fixture(chat(), { contextPressure: async () => null });
  assert.deepEqual(await nothing.service.contextPressure("chat-1"), {
    chatId: "chat-1",
    pressure: null,
  });

  // A projection the allowlist cannot describe is dropped, as the desktop meter drops it.
  const broken = fixture(chat(), {
    contextPressure: async () => ({ contextTokens: 1, contextWindow: 0, source: "estimated" }),
  });
  assert.deepEqual(await broken.service.contextPressure("chat-1"), {
    chatId: "chat-1",
    pressure: null,
  });

  let botProjections = 0;
  const bot = fixture(chat({ botId: "bot-1" }), {
    contextPressure: async () => {
      botProjections += 1;
      return null;
    },
  });
  await assert.rejects(bot.service.contextPressure("chat-1"), hasCode("not_found", 404));
  assert.equal(botProjections, 0);

  const unwired = fixture(chat());
  assert.equal(unwired.service.supportsContextPressure, false);
  await assert.rejects(unwired.service.contextPressure("chat-1"), hasCode("not_found", 404));
});

test("a chat's desktop design mode stays off the Remote projection", () => {
  const projection = projectAidenRemoteChat(chat({ designMode: true }));
  assert.equal(projection.id, "chat-1");
  assert.equal("designMode" in projection, false);
});

test("a phone's message counts once for the turn it started, and a turn that never starts counts nothing", async (t) => {
  const sent = captureAnalyticsEvents(t);
  const failed = fixture(chat(), { startThrows: true });
  await failed.service
    .startTurn("device-1", "chat-1", "counted-turn-00000001", { text: "hello" })
    .catch(() => undefined);
  await analyticsSettled();
  assert.deepEqual(
    sent.filter(({ event }) => event === "chat_message_sent"),
    [],
  );

  const app = fixture(chat({ workspaceId: "workspace-9" }), {
    isFolderWorkspace: async (workspaceId) => workspaceId === "workspace-9",
  });
  const accepted = await app.service.startTurn("device-1", "chat-1", "counted-turn-00000002", {
    text: "hello",
  });
  assert.equal(accepted.status, "accepted");
  await app.service.startTurn("device-1", "chat-1", "counted-turn-00000002", { text: "hello" });
  await analyticsSettled();
  assert.deepEqual(
    sent,
    [
      {
        event: "chat_message_sent",
        props: {
          provider_id: "custom",
          model_id: "custom",
          in_workspace: true,
          thinking: "other",
          origin: "phone",
        },
      },
    ],
    "a resend with the same key replays the first answer",
  );
});

test("a paired Mac's message is not counted as a phone's", async (t) => {
  const sent = captureAnalyticsEvents(t);
  const app = fixture(chat({ workspaceId: "workspace-9" }), { deviceIsPeer: async () => true });
  await app.service.startTurn("device-1", "chat-1", "counted-turn-00000006", { text: "hello" });
  await analyticsSettled();
  assert.equal(sent[0]?.props?.origin, "peer");
});

test("an outside MCP app's new chat and turns send no usage data, and a phone's still do", async (t) => {
  const sent = captureAnalyticsEvents(t);
  const app = fixture(chat({ workspaceId: "workspace-9" }), {
    deviceReportsAnalytics: async (deviceId) => deviceId !== "app-1",
  });
  await app.service.startTurn("app-1", "chat-1", "counted-turn-00000007", { text: "hello" });
  await app.service.create("app-1", "chat-create-key-app01", { workspaceId: "workspace-1" });
  await app.service.create("device-1", "chat-create-key-phone1", { workspaceId: "workspace-1" });
  await analyticsSettled();
  assert.deepEqual(sent, [], "the app's turn is not a phone's message");
  // The chat service is told to keep only the app's create out of chat_created.
  assert.deepEqual(
    app.createOptions().map((options) => options?.reportAnalytics !== false),
    [false, true],
  );

  await app.service.startTurn("device-1", "chat-3", "counted-turn-00000008", { text: "hello" });
  await analyticsSettled();
  assert.deepEqual(
    sent.map(({ event, props }) => [event, (props as { origin?: unknown } | undefined)?.origin]),
    [["chat_message_sent", "phone"]],
  );
});

test("a lead chat's started chat records its lead, sends no usage data and can ask questions", async (t) => {
  const sent = captureAnalyticsEvents(t);
  // No device record backs the chat audience, so the dependency would say "reports".
  const app = fixture(chat({ workspaceId: "workspace-9" }), {
    deviceReportsAnalytics: async () => true,
  });
  await app.service.create("chat:lead-1", "agent-chat:lead-1:k:0", { workspaceId: "workspace-1" });
  const options = app.createOptions()[0];
  assert.equal(options?.reportAnalytics, false);
  assert.equal(options?.startedBy?.chatId, "lead-1");
  await app.service.create("device-1", "chat-create-key-phone9", { workspaceId: "workspace-1" });
  assert.equal(app.createOptions()[1]?.startedBy, undefined);

  await app.service.startTurn("chat:lead-1", "chat-3", "agent-turn-0000000001", {
    text: "Run the tests",
  });
  await analyticsSettled();
  assert.deepEqual(sent, []);
  assert.equal(app.lastGenerationOptions()?.leadChatTurn, true);
  assert.equal(app.lastGenerationOptions()?.questionPromptsUnavailable, undefined);
  // The desktop labels the lead's message "From “<lead>”"; a phone's message carries no such mark.
  const lastUserMessage = () =>
    app
      .current()
      ?.messages.filter((message) => message.role === "user")
      .pop();
  const leadMessage = lastUserMessage();
  assert.equal(leadMessage?.content, "Run the tests");
  assert.equal(leadMessage?.fromLeadChat, true);
  await app.service.startTurn("device-1", "chat-3", "agent-turn-0000000002", {
    text: "From the phone",
  });
  const phoneMessage = lastUserMessage();
  assert.equal(phoneMessage?.content, "From the phone");
  assert.equal(phoneMessage?.fromLeadChat, undefined);
});

test("a chat a Bot's conversation starts records the Bot, and a lead chat's records the chat", async () => {
  const app = fixture(chat({ workspaceId: "workspace-9" }), {
    botOfChat: async (chatId) => (chatId === "bot-chat-1" ? "bot-cos" : undefined),
  });
  await app.service.create("chat:bot-chat-1", "agent-chat:bot-chat-1:k:0", {
    workspaceId: "workspace-1",
  });
  await app.service.create("chat:lead-1", "agent-chat:lead-1:k:0000", {
    workspaceId: "workspace-1",
  });
  await app.service.create("device-1", "chat-create-key-phone9", { workspaceId: "workspace-1" });
  const [byBot, byChat, byPhone] = app.createOptions().map((options) => options?.startedBy);
  assert.equal(byBot?.kind, "bot");
  assert.equal(byBot?.kind === "bot" ? byBot.botId : undefined, "bot-cos");
  assert.equal(byBot?.chatId, "bot-chat-1");
  assert.equal(byChat?.kind, "chat");
  assert.equal(byChat?.chatId, "lead-1");
  assert.equal(byPhone, undefined);
});

test("a phone's message outside a real workspace is not counted as in one", async (t) => {
  const sent = captureAnalyticsEvents(t);
  const app = fixture(chat({ workspaceId: "assistant" }), { isFolderWorkspace: async () => false });
  await app.service.startTurn("device-1", "chat-1", "counted-turn-00000003", { text: "hello" });
  await analyticsSettled();
  assert.equal(sent[0]?.props?.in_workspace, false);
  assert.equal(sent[0]?.props?.origin, "phone");
});

test("a phone's skill turn counts its skill once", async (t) => {
  const sent = captureAnalyticsEvents(t);
  const invocationId = `sk1_${"a".repeat(43)}`;
  const app = fixture(chat({ workspaceId: "workspace-9" }), {
    deviceSupportsSkillInvocation: async () => true,
    resolveSkillInvocation: async () => ({
      stableId: "skill:review",
      name: "review-code",
      description: "Review changes.",
      instructions: "Review the diff carefully.",
      source: "workspace",
      enabled: true,
      available: true,
      invocationId,
      toolKey: "skill_review_code",
    }),
  });
  await app.service.startTurn("device-1", "chat-1", "counted-turn-00000004", {
    text: "check this diff",
    skill: { version: 1, invocationId, displayName: "review-code", source: "workspace" },
  });
  assert.deepEqual(
    sent.filter(({ event }) => event === "skill_used"),
    [{ event: "skill_used", props: { source: "user" } }],
  );
});

test("a phone's message to a Bot counts as a Bot message, outside any workspace", async (t) => {
  const sent = captureAnalyticsEvents(t);
  const app = fixture(chat({ botId: "bot-1", workspaceId: "workspace-9" }), {
    retainedBotChatAuthorizer: () => true,
    isFolderWorkspace: async () => true,
  });
  await app.service.startTurn("device-1", "chat-1", "counted-turn-00000005", { text: "hello" });
  await analyticsSettled();
  assert.deepEqual(
    sent.map(({ props }) => [props?.origin, props?.in_workspace]),
    [["bot", false]],
  );
});

test("remote chat reads and turns read zero historical image files while attachmentContent reads only the requested hash", async (t) => {
  const root = await mkdtemp(join(tmpdir(), "aiden-remote-image-refs-"));
  t.after(() => rm(root, { recursive: true, force: true }));

  const rawImages = createChatImageStore(async () => root);
  const readHashes: string[] = [];
  const store = createChatStore(async () => root, undefined, {
    images: {
      ...rawImages,
      read: async (sha256, size) => {
        readHashes.push(sha256);
        return rawImages.read(sha256, size);
      },
    },
  });

  // Two valid PNGs (distinct hashes) stored in chat history.
  const png1Bytes = Buffer.from(ONE_PIXEL_PNG, "base64");
  const png2Bytes = Buffer.concat([
    png1Bytes.subarray(0, png1Bytes.length - 12),
    // Valid zero-length ancillary comment chunk ("tEXt" with CRC 0x9e4449b6) before IEND:
    Buffer.from([0x00, 0x00, 0x00, 0x00, 0x74, 0x45, 0x58, 0x74, 0x9e, 0x44, 0x49, 0xb6]),
    png1Bytes.subarray(png1Bytes.length - 12),
  ]);
  const sha1 = imageSha256(png1Bytes);
  const sha2 = imageSha256(png2Bytes);
  assert.notEqual(sha1, sha2);

  const seeded = await store.createWithFirstMessage({
    id: "remote-seeded-chat-1",
    workspaceId: "workspace-1",
    providerId: "provider-1",
    model: "model-1",
    title: "Screenshots",
    turnId: "turn-remote-seed-1",
    fingerprint: "fp-remote-seed-1",
    assertCurrent: () => undefined,
    message: {
      id: "msg-remote-seed-1",
      content: "Check these two screenshots",
      attachments: [
        {
          id: "att-remote-1",
          name: "first.png",
          mimeType: "image/png",
          kind: "image",
          size: png1Bytes.length,
          data: png1Bytes.toString("base64"),
        },
        {
          id: "att-remote-2",
          name: "second.png",
          mimeType: "image/png",
          kind: "image",
          size: png2Bytes.length,
          data: png2Bytes.toString("base64"),
        },
      ],
    },
  });

  const streams = new AidenRemoteStreamService({
    now: () => 10_000,
    cancel: () => true,
    approve: () => true,
  });
  const remote = new AidenRemoteChatService({
    application: {
      list: async () => store.list(),
      listRegular: async (workspaceId) => store.listRegular(workspaceId),
      listSummaryMetadata: async () => store.listSummaryMetadata(),
      get: async (id) => ({
        chat: await store.getWithImageReferences(id),
        imageArtifactRecoveryPending: false,
        imageArtifactRecoveryUnavailable: false,
        reconciliation: null,
      }),
      create: async (input) => store.create(input),
      rename: async (id, title) => store.rename(id, title),
      moveEmptyToWorkspace: async (id, workspaceId) =>
        store.moveEmptyChatToWorkspace(id, workspaceId),
      remove: async (id) => store.remove(id),
    },
    chatStore: {
      get: (id) => store.getWithImageReferences(id),
      readImage: (sha256, size) => store.readImage(sha256, size),
      appendMessage: (id, message, meta) => store.appendMessage(id, message, meta),
    },
    generation: {
      beginChatTurn: () => {
        let active = true;
        return {
          isActive: () => active,
          reserveAppendPayload: () => undefined,
          reserveSkillPreparation: () => undefined,
          prepareSkillInvocation: () => undefined,
          settleAsyncWork: () => undefined,
          onReleased: () => undefined,
          release: () => {
            active = false;
          },
        };
      },
      start: async (_streamId, _params, _owner, options) => {
        options.onTurnAccepted();
        return true;
      },
    },
    streams,
    models: {
      resolve: async (providerId, modelId) => ({
        providerId: providerId ?? "provider-1",
        modelId: modelId ?? "model-1",
        thinkingLevels: ["low", "high"],
        supportsImages: true,
      }),
    },
    bots: { get: async () => null },
    botMutations: new BotMutationGate(),
    botTurnAuthorityPreflight: async () => undefined,
    deviceSupportsAgentSlider: async () => true,
    hostHasAgentSlider: async () => true,
    notifyChanged: () => undefined,
  });

  const projected = await remote.get(seeded.id);
  const windowed = await remote.messagesWindow(seeded.id, { limit: 20 });
  const turn = await remote.startTurn("device-1", seeded.id, "remote-turn-key-0001", {
    text: "Send follow-up from phone slider",
    providerId: "provider-1",
    modelId: "model-1",
    thinkingLevel: "high",
    saveSelection: true,
  });
  await analyticsSettled();

  assert.deepEqual(
    readHashes,
    [],
    "get, messagesWindow and startTurn read zero historical image files",
  );
  assert.equal((await store.getWithImageReferences(seeded.id))?.thinkingLevel, "high");
  assert.equal(turn.message.text, "Send follow-up from phone slider");
  assert.equal(windowed.messages.length, 1);

  const firstProjectedId = projected.messages[0]!.attachments![0]!.id;
  const content = await remote.attachmentContent(seeded.id, firstProjectedId);
  assert.deepEqual(
    readHashes,
    [sha1],
    "attachmentContent reads only the requested attachment hash",
  );
  assert.equal(content.mimeType, "image/png");
  assert.equal(content.sha256, sha1);
  assert.deepEqual(Buffer.from(content.bytes), png1Bytes);
});

test("pre-serialization conditional chat reads short-circuit 304 and track revision, query, and capability inputs", async () => {
  let titlePending = false;
  const source = conversation(5);
  const app = fixture(source, {
    isTitlePending: () => titlePending,
  });

  const first = await app.service.messagesWindowConditional(
    "chat-1",
    { limit: 3 },
    { appControls: false },
  );
  assert.equal(first.notModified, false);
  assert.match(first.etag, /^W\/"[A-Za-z0-9_-]+"$/u);
  assert.equal(first.value.messages.length, 3);

  // Matching If-None-Match short-circuits before projecting messages.
  const hit = await app.service.messagesWindowConditional(
    "chat-1",
    { limit: 3 },
    { ifNoneMatch: first.etag, appControls: false },
  );
  assert.equal(hit.notModified, true);
  assert.equal(hit.etag, first.etag);

  // Changing limit, appControls, or titlePending invalidates the ETag.
  const differentLimit = await app.service.messagesWindowConditional(
    "chat-1",
    { limit: 4 },
    { ifNoneMatch: first.etag, appControls: false },
  );
  assert.equal(differentLimit.notModified, false);
  assert.notEqual(differentLimit.etag, first.etag);

  const withAppControls = await app.service.messagesWindowConditional(
    "chat-1",
    { limit: 3 },
    { ifNoneMatch: first.etag, appControls: true },
  );
  assert.equal(withAppControls.notModified, false);
  assert.notEqual(withAppControls.etag, first.etag);

  titlePending = true;
  const pendingTitle = await app.service.messagesWindowConditional(
    "chat-1",
    { limit: 3 },
    { ifNoneMatch: first.etag, appControls: false },
  );
  assert.equal(pendingTitle.notModified, false);
  assert.notEqual(pendingTitle.etag, first.etag);

  // Valid `before` cursor returns the slice ending before the anchor and hits 304 on repeat.
  const pagedFirst = await app.service.messagesWindowConditional(
    "chat-1",
    { before: "message-4", limit: 2 },
    { appControls: false },
  );
  assert.equal(pagedFirst.notModified, false);
  assert.deepEqual(
    pagedFirst.value.messages.map((m) => m.id),
    ["message-2", "message-3"],
  );
  assert.notEqual(pagedFirst.etag, first.etag);
  const pagedHit = await app.service.messagesWindowConditional(
    "chat-1",
    { before: "message-4", limit: 2 },
    { ifNoneMatch: pagedFirst.etag, appControls: false },
  );
  assert.equal(pagedHit.notModified, true);
  assert.equal(pagedHit.etag, pagedFirst.etag);

  // An unknown `before` cursor still throws 409 revision_conflict even with If-None-Match: *.
  await assert.rejects(
    app.service.messagesWindowConditional(
      "chat-1",
      { before: "message-missing", limit: 3 },
      { ifNoneMatch: "*", appControls: false },
    ),
    (error: unknown) =>
      error instanceof AidenRemoteServiceError &&
      error.code === "revision_conflict" &&
      error.status === 409,
  );

  // Full chat and windowed conditional reads hit 304 when unchanged and miss with a new ETag on every mutation.
  titlePending = false;
  let fullRead = await app.service.getConditional("chat-1", { appControls: true });
  assert.equal(fullRead.notModified, false);
  assert.equal(fullRead.value.revision, projectAidenRemoteChat(app.current()!).revision);
  let windowRead = await app.service.messagesWindowConditional(
    "chat-1",
    { limit: 3 },
    { appControls: true },
  );
  assert.equal(windowRead.notModified, false);
  assert.equal(windowRead.value.revision, fullRead.value.revision);

  const assertUnchangedHit = async () => {
    const fullHit = await app.service.getConditional("chat-1", {
      ifNoneMatch: fullRead.etag,
      appControls: true,
    });
    assert.equal(fullHit.notModified, true);
    assert.equal(fullHit.etag, fullRead.etag);
    const windowHit = await app.service.messagesWindowConditional(
      "chat-1",
      { limit: 3 },
      { ifNoneMatch: windowRead.etag, appControls: true },
    );
    assert.equal(windowHit.notModified, true);
    assert.equal(windowHit.etag, windowRead.etag);
  };

  const assertMutationMiss = async () => {
    const previousFullEtag = fullRead.etag;
    const previousWindowEtag = windowRead.etag;
    const nextFull = await app.service.getConditional("chat-1", {
      ifNoneMatch: previousFullEtag,
      appControls: true,
    });
    assert.equal(nextFull.notModified, false);
    assert.notEqual(nextFull.etag, previousFullEtag);
    assert.equal(nextFull.value.revision, projectAidenRemoteChat(app.current()!).revision);
    const nextWindow = await app.service.messagesWindowConditional(
      "chat-1",
      { limit: 3 },
      { ifNoneMatch: previousWindowEtag, appControls: true },
    );
    assert.equal(nextWindow.notModified, false);
    assert.notEqual(nextWindow.etag, previousWindowEtag);
    assert.equal(nextWindow.value.revision, nextFull.value.revision);
    fullRead = nextFull;
    windowRead = nextWindow;
    await assertUnchangedHit();
    return { full: nextFull.value, window: nextWindow.value };
  };

  await assertUnchangedHit();

  // (a) Mutate message content/text.
  app.mutateCurrent((c) => {
    c.messages[4]!.content = "Message 4 (edited)";
  });
  const afterContent = await assertMutationMiss();
  assert.equal(afterContent.full.messages[4]!.text, "Message 4 (edited)");
  assert.equal(
    afterContent.window.messages[afterContent.window.messages.length - 1]!.text,
    "Message 4 (edited)",
  );

  // (b) Mutate appPanels (adding panels, then editing panel content).
  app.mutateCurrent((c) => {
    c.messages[3]!.appPanels = [
      { version: 1, id: "panel-a", topic: "appearance", fallback: "Appearance — This desktop." },
    ];
  });
  const afterPanelAdd = await assertMutationMiss();
  assert.deepEqual(
    afterPanelAdd.full.messages[3]!.appPanels?.map((panel) => panel.id),
    ["panel-a"],
  );
  assert.deepEqual(
    afterPanelAdd.window.messages[1]!.appPanels?.map((panel) => panel.id),
    ["panel-a"],
  );

  app.mutateCurrent((c) => {
    c.messages[3]!.appPanels = [
      { version: 1, id: "panel-a", topic: "appearance", fallback: "Appearance — Updated." },
    ];
  });
  const afterPanelEdit = await assertMutationMiss();
  assert.equal(afterPanelEdit.full.messages[3]!.appPanels?.[0]?.fallback, "Appearance — Updated.");

  // (c) Mutate chat title and titlePending.
  app.mutateCurrent((c) => {
    c.title = "Renamed conditional chat";
  });
  const afterRename = await assertMutationMiss();
  assert.equal(afterRename.full.title, "Renamed conditional chat");
  assert.equal(afterRename.window.title, "Renamed conditional chat");

  titlePending = true;
  const afterTitlePending = await assertMutationMiss();
  assert.equal(afterTitlePending.full.titlePending, true);
  assert.equal(afterTitlePending.window.titlePending, true);

  // (d) Add a message and mutate fork lineage / summary state.
  app.mutateCurrent((c) => {
    c.messages.push({
      id: "message-5",
      role: "assistant",
      content: "Message 5",
      createdAt: 2_005,
    });
  });
  const afterAppend = await assertMutationMiss();
  assert.equal(afterAppend.full.messages.length, 6);
  assert.equal(
    afterAppend.window.messages[afterAppend.window.messages.length - 1]!.id,
    "message-5",
  );

  app.mutateCurrent((c) => {
    c.forkedFrom = {
      chatId: "source-1",
      messageId: "message-0",
      position: "after",
      at: 5_000,
      summary: { state: "pending", afterMessageId: "message-0" },
    };
  });
  const afterForkPending = await assertMutationMiss();
  assert.equal(afterForkPending.full.forkedFrom?.summary?.state, "pending");
  assert.equal(afterForkPending.window.forkedFrom?.summary?.state, "pending");

  app.mutateCurrent((c) => {
    c.forkedFrom = {
      chatId: "source-1",
      messageId: "message-0",
      position: "after",
      at: 5_000,
      summary: { state: "ready", afterMessageId: "message-0", text: "Summary ready." },
    };
  });
  const afterForkReady = await assertMutationMiss();
  assert.equal(afterForkReady.full.forkedFrom?.summary?.state, "ready");
  assert.equal(afterForkReady.window.forkedFrom?.summary?.text, "Summary ready.");

  // Removing a previously valid `before` cursor still throws 409 revision_conflict instead of 304.
  app.mutateCurrent((c) => {
    c.messages = c.messages.filter((m) => m.id !== "message-4");
  });
  for (const ifNoneMatch of [pagedFirst.etag, "*"]) {
    await assert.rejects(
      app.service.messagesWindowConditional(
        "chat-1",
        { before: "message-4", limit: 2 },
        { ifNoneMatch, appControls: false },
      ),
      (error: unknown) =>
        error instanceof AidenRemoteServiceError &&
        error.code === "revision_conflict" &&
        error.status === 409,
    );
  }
});

test("chat cache handles >64-chat LRU eviction, in-place mutations, summary row identity memoization, and bounded list concurrency", async () => {
  const chats = new Map<string, Chat>();
  const metas: ChatMeta[] = [];
  for (let index = 1; index <= 70; index += 1) {
    const id = `lru-chat-${index}`;
    const chat: Chat = {
      id,
      workspaceId: "workspace-1",
      title: `Chat ${index}`,
      providerId: "openai",
      model: "gpt-4o",
      createdAt: 1_000 + index,
      updatedAt: 2_000 + index,
      messages: [
        { id: `u-${index}`, role: "user", content: `Prompt ${index}`, createdAt: 1_100 },
        {
          id: `a-${index}`,
          role: "assistant",
          content: "First part\n\nSecond part",
          createdAt: 1_200,
          timeline: {
            version: 3,
            generationId: `gen-${index}`,
            status: "completed",
            startedAt: 1_150,
            finishedAt: 1_200,
            steps: [
              {
                id: "tool-1",
                order: 0,
                kind: "tool",
                label: "Read",
                toolName: "read",
                toolCallId: "call-1",
                status: "completed",
                startedAt: 1_160,
                updatedAt: 1_180,
                finishedAt: 1_180,
                contentOffset: 10,
              },
              {
                id: "think-2",
                order: 1,
                kind: "thinking",
                startedAt: 1_185,
                updatedAt: 1_195,
                finishedAt: 1_195,
                contentOffset: 23,
              },
            ],
          },
        },
      ],
    };
    chats.set(id, chat);
    metas.push({
      id,
      workspaceId: "workspace-1",
      title: chat.title,
      providerId: chat.providerId,
      model: chat.model,
      createdAt: chat.createdAt,
      updatedAt: chat.updatedAt,
      lastAssistantAt: 1_200,
      lastAssistantSequence: 2,
      lastAssistantMessageId: `a-${index}`,
    });
  }

  let inFlightGets = 0;
  let peakInFlightGets = 0;
  let nowMs = 10_000;
  const pendingTitles = new Set<string>();
  const service = new AidenRemoteChatService({
    application: {
      list: async () => metas,
      listRegular: async () => metas,
      listSummaryMetadata: async () => metas,
      get: async (id) => {
        inFlightGets += 1;
        peakInFlightGets = Math.max(peakInFlightGets, inFlightGets);
        await new Promise((resolve) => setTimeout(resolve, 2));
        inFlightGets -= 1;
        return {
          chat: chats.get(id) ?? null,
          imageArtifactRecoveryPending: false,
          imageArtifactRecoveryUnavailable: false,
          reconciliation: null,
        };
      },
      create: async () => {
        throw new Error("unused");
      },
      rename: async () => {
        throw new Error("unused");
      },
      moveEmptyToWorkspace: async () => {
        throw new Error("unused");
      },
      remove: async () => undefined,
    },
    chatStore: {
      get: async (id) => chats.get(id) ?? null,
      appendMessage: async () => {
        throw new Error("unused");
      },
    },
    generation: {
      beginChatTurn: () => {
        throw new Error("unused");
      },
      start: async () => false,
    },
    streams: new AidenRemoteStreamService({
      now: () => nowMs,
      cancel: () => true,
      approve: () => true,
    }),
    models: {
      resolve: async () => ({
        providerId: "openai",
        modelId: "gpt-4o",
        thinkingLevels: [],
        supportsImages: true,
      }),
    },
    bots: {
      get: async () => null,
    },
    botMutations: new BotMutationGate(),
    isTitlePending: (chatId) => pendingTitles.has(chatId),
    triage: {
      snapshot: async () => ({
        revision: 1,
        chats: {
          "lru-chat-1": { revision: 1, updatedAt: 5_000, snoozedUntil: 15_000 },
        },
      }),
      set: async () => {
        throw new Error("unused");
      },
    },
    now: () => nowMs,
    notifyChanged: () => undefined,
  });

  // Prime cache on chat-1, confirm 304, then read 66 other chats to evict chat-1 past 64-entry LRU.
  const firstRead = await service.getConditional("lru-chat-1", { appControls: false });
  assert.equal(firstRead.notModified, false);
  const cachedHit = await service.getConditional("lru-chat-1", {
    ifNoneMatch: firstRead.etag,
    appControls: false,
  });
  assert.equal(cachedHit.notModified, true);

  for (let index = 2; index <= 67; index += 1) {
    const read = await service.getConditional(`lru-chat-${index}`, { appControls: false });
    assert.equal(read.notModified, false);
  }
  const afterEviction = await service.getConditional("lru-chat-1", {
    ifNoneMatch: firstRead.etag,
    appControls: false,
  });
  assert.equal(afterEviction.notModified, true);

  // Mutate chat-1 in place without touching updatedAt -> must invalidate cache.
  chats.get("lru-chat-1")!.messages[1]!.content = "First part\n\nMutated part";
  const afterMutation = await service.getConditional("lru-chat-1", {
    ifNoneMatch: firstRead.etag,
    appControls: false,
  });
  assert.equal(afterMutation.notModified, false);
  assert.equal(afterMutation.value.messages[1]!.text, "First part\n\nMutated part");

  // Legacy GET /chats list preserves order and caps concurrent chat reads at <= 12.
  const listed = await service.list();
  assert.equal(listed.chats.length, 70);
  assert.equal(listed.chats[0]!.id, "lru-chat-1");
  assert.equal(listed.chats[69]!.id, "lru-chat-70");
  assert.ok(peakInFlightGets <= 12, `expected bounded concurrency <= 12, saw ${peakInFlightGets}`);
  assert.ok(peakInFlightGets > 1, "expected parallel reads up to bound");

  // freezeSummaryPage returns identical object references for unchanged rows, and updates on state or clock changes.
  const feedFirst = await service.hostFeedChats();
  const feedSecond = await service.hostFeedChats();
  assert.equal(feedFirst.summaries.length, 70);
  for (let index = 0; index < feedFirst.summaries.length; index += 1) {
    assert.equal(feedSecond.summaries[index], feedFirst.summaries[index]);
  }
  const chat1Before = feedFirst.summaries.find((row) => row.id === "lru-chat-1")!;
  assert.equal(chat1Before.inboxBucket, "snoozed");

  // Advancing past snoozedUntil flips bucket and allocates a fresh row only for the affected chat.
  nowMs = 20_000;
  const feedAfterSnooze = await service.hostFeedChats();
  const chat1After = feedAfterSnooze.summaries.find((row) => row.id === "lru-chat-1")!;
  assert.notEqual(chat1After, chat1Before);
  assert.notEqual(chat1After.inboxBucket, "snoozed");
  const chat2Before = feedFirst.summaries.find((row) => row.id === "lru-chat-2")!;
  const chat2After = feedAfterSnooze.summaries.find((row) => row.id === "lru-chat-2")!;
  assert.equal(chat2After, chat2Before);

  pendingTitles.add("lru-chat-2");
  const feedAfterTitlePending = await service.hostFeedChats();
  assert.notEqual(
    feedAfterTitlePending.summaries.find((row) => row.id === "lru-chat-2"),
    chat2After,
  );
  assert.equal(
    feedAfterTitlePending.summaries.find((row) => row.id === "lru-chat-3"),
    feedFirst.summaries.find((row) => row.id === "lru-chat-3"),
  );
});

test("persisted chats validate projection cache in O(1) via summaryRevision, share it with requireRevision, and evict on remove", async () => {
  let earlierMessageFieldReads = 0;
  let earlierContent = "Earlier persisted prompt";
  const makeEarlierMessage = (
    id: string,
    role: "user" | "assistant",
    createdAt: number,
    getContent: () => string,
    setContent?: (next: string) => void,
  ): ChatMessage => {
    const msg: ChatMessage = { id, role, content: getContent(), createdAt };
    Object.defineProperty(msg, "id", {
      enumerable: true,
      configurable: true,
      get() {
        earlierMessageFieldReads += 1;
        return id;
      },
    });
    Object.defineProperty(msg, "createdAt", {
      enumerable: true,
      configurable: true,
      get() {
        earlierMessageFieldReads += 1;
        return createdAt;
      },
    });
    Object.defineProperty(msg, "content", {
      enumerable: true,
      configurable: true,
      get() {
        earlierMessageFieldReads += 1;
        return getContent();
      },
      set(next: string) {
        setContent?.(next);
      },
    });
    return msg;
  };

  let currentSummaryRevision: string | undefined = newChatSummaryRevision();
  let currentTitle = "Persisted chat";
  const currentMessages: ChatMessage[] = [
    makeEarlierMessage(
      "msg-0",
      "user",
      1_000,
      () => earlierContent,
      (next) => {
        earlierContent = next;
      },
    ),
    makeEarlierMessage("msg-1", "assistant", 1_001, () => "Reply 1"),
    makeEarlierMessage("msg-2", "user", 1_002, () => "Prompt 2"),
    { id: "msg-3", role: "assistant", content: "Reply 2", createdAt: 1_003 },
  ];
  let removed = false;
  let chatRemovedListener: ((chatId: string) => void) | undefined;

  const snapshotChat = (): Chat => ({
    id: "persisted-1",
    workspaceId: "workspace-1",
    title: currentTitle,
    providerId: "openai",
    model: "gpt-4o",
    createdAt: 1_000,
    updatedAt: 1_003,
    ...(currentSummaryRevision !== undefined ? { summaryRevision: currentSummaryRevision } : {}),
    messages: currentMessages,
  });

  const snapshotMeta = (): ChatMeta[] =>
    removed
      ? []
      : [
          {
            id: "persisted-1",
            workspaceId: "workspace-1",
            title: currentTitle,
            providerId: "openai",
            model: "gpt-4o",
            createdAt: 1_000,
            updatedAt: 1_003,
            ...(currentSummaryRevision !== undefined
              ? { summaryRevision: currentSummaryRevision }
              : {}),
          },
        ];

  const service = new AidenRemoteChatService({
    application: {
      list: async () => snapshotMeta(),
      listRegular: async () => snapshotMeta(),
      listSummaryMetadata: async () => snapshotMeta(),
      get: async (id) => ({
        chat: id === "persisted-1" && !removed ? snapshotChat() : null,
        imageArtifactRecoveryPending: false,
        imageArtifactRecoveryUnavailable: false,
        reconciliation: null,
      }),
      create: async () => {
        throw new Error("unused");
      },
      rename: async (_id, title, opts) => {
        const current = snapshotChat();
        opts?.assertCurrent?.(current);
        currentTitle = title;
        currentSummaryRevision = newChatSummaryRevision();
        return snapshotChat();
      },
      moveEmptyToWorkspace: async () => {
        throw new Error("unused");
      },
      remove: async (_id, opts) => {
        const current = snapshotChat();
        opts?.assertCurrent?.(current);
        removed = true;
      },
    },
    chatStore: {
      get: async (id) => (id === "persisted-1" && !removed ? snapshotChat() : null),
      onChatRemoved: (listener) => {
        chatRemovedListener = listener;
        return () => undefined;
      },
      appendMessage: async () => {
        throw new Error("unused");
      },
    },
    generation: {
      beginChatTurn: () => {
        throw new Error("unused");
      },
      start: async () => false,
    },
    streams: new AidenRemoteStreamService({
      now: () => 10_000,
      cancel: () => true,
      approve: () => true,
    }),
    models: {
      resolve: async () => ({
        providerId: "openai",
        modelId: "gpt-4o",
        thinkingLevels: [],
        supportsImages: true,
      }),
    },
    bots: { get: async () => null },
    botMutations: new BotMutationGate(),
    now: () => 10_000,
    notifyChanged: () => undefined,
  });

  // Cold read projects and caches the persisted chat.
  const firstWindow = await service.messagesWindow("persisted-1", { limit: 2 });
  assert.ok(earlierMessageFieldReads > 0, "cold projection should read message history");
  assert.deepEqual(
    firstWindow.messages.map((m) => m.id),
    ["msg-2", "msg-3"],
  );

  // Warm messagesWindow and conditional 304 hit in O(1) without scanning earlier messages.
  earlierMessageFieldReads = 0;
  const secondWindow = await service.messagesWindow("persisted-1", {
    before: "msg-2",
    limit: 2,
  });
  assert.equal(earlierMessageFieldReads, 0);
  assert.equal(secondWindow.revision, firstWindow.revision);
  assert.deepEqual(
    secondWindow.messages.map((m) => m.id),
    ["msg-0", "msg-1"],
  );

  const condFirst = await service.messagesWindowConditional(
    "persisted-1",
    { limit: 2 },
    { appControls: false },
  );
  assert.equal(condFirst.notModified, false);
  assert.equal(earlierMessageFieldReads, 0);

  const condHit = await service.messagesWindowConditional(
    "persisted-1",
    { limit: 2 },
    { ifNoneMatch: condFirst.etag, appControls: false },
  );
  assert.equal(condHit.notModified, true);
  assert.equal(condHit.etag, condFirst.etag);
  assert.equal(earlierMessageFieldReads, 0);

  // requireRevision reuses cachedProjection on conflict without rescanning history.
  await assert.rejects(
    service.rename("persisted-1", "rev_0000000000000000000000000000000000000000000", {
      title: "Conflict title",
    }),
    (error: unknown) =>
      error instanceof AidenRemoteServiceError &&
      error.code === "revision_conflict" &&
      error.status === 409 &&
      error.details?.currentRevision === firstWindow.revision,
  );
  assert.equal(earlierMessageFieldReads, 0);

  // Rotating summaryRevision invalidates the cached projection and ETag.
  earlierContent = "Earlier persisted prompt (updated)";
  currentSummaryRevision = newChatSummaryRevision();
  const afterRotation = await service.messagesWindowConditional(
    "persisted-1",
    { before: "msg-2", limit: 2 },
    { ifNoneMatch: condFirst.etag, appControls: false },
  );
  assert.equal(afterRotation.notModified, false);
  assert.notEqual(afterRotation.etag, condFirst.etag);
  assert.equal(afterRotation.value.messages[0]!.text, "Earlier persisted prompt (updated)");
  assert.ok(earlierMessageFieldReads > 0, "summaryRevision rotation must re-project");

  // remove reuses cachedProjection for If-Match and evicts the chatCache entry on success.
  earlierMessageFieldReads = 0;
  const savedRevisionBeforeRemove = currentSummaryRevision;
  await service.remove("persisted-1", afterRotation.value.revision);
  assert.equal(earlierMessageFieldReads, 0);

  // Re-reading a chat with the same id & summaryRevision after remove must miss cache and re-project.
  removed = false;
  currentSummaryRevision = savedRevisionBeforeRemove;
  await service.messagesWindow("persisted-1", { limit: 2 });
  assert.ok(earlierMessageFieldReads > 0, "remove must evict the cached projection");

  // A delete through another surface notifies the store removal observer, which also evicts.
  assert.ok(chatRemovedListener, "service should subscribe to store removals");
  chatRemovedListener!("persisted-1");
  earlierMessageFieldReads = 0;
  await service.messagesWindow("persisted-1", { limit: 2 });
  assert.ok(earlierMessageFieldReads > 0, "non-route delete must evict the cached projection");

  // Missing or invalid summaryRevision falls back to full fingerprint and catches in-place edits.
  for (const invalidSummaryRevision of [undefined, "not-a-valid-summary-revision"]) {
    currentSummaryRevision = invalidSummaryRevision;
    const baseline = await service.messagesWindowConditional(
      "persisted-1",
      { before: "msg-2", limit: 2 },
      { appControls: false },
    );
    assert.equal(baseline.notModified, false);

    earlierContent = `In-place edit (${String(invalidSummaryRevision)})`;
    earlierMessageFieldReads = 0;
    const afterInPlaceEdit = await service.messagesWindowConditional(
      "persisted-1",
      { before: "msg-2", limit: 2 },
      { ifNoneMatch: baseline.etag, appControls: false },
    );
    assert.equal(afterInPlaceEdit.notModified, false);
    assert.notEqual(afterInPlaceEdit.etag, baseline.etag);
    assert.equal(
      afterInPlaceEdit.value.messages[0]!.text,
      `In-place edit (${String(invalidSummaryRevision)})`,
    );
  }
});

test("real chat store rotation validates the O(1) cache across append, rename, stale retry, clear and no-op writes", async (t) => {
  const directory = await mkdtemp(join(tmpdir(), "aiden-remote-store-rotation-"));
  t.after(() => rm(directory, { recursive: true, force: true }));
  const store = createChatStore(async () => directory);
  const created = await store.create({
    id: "rotation-chat",
    title: "Rotation",
    workspaceId: "workspace-1",
    providerId: "openai",
    model: "gpt-4o",
  });
  const seeded = await store.appendMessage(created.id, { role: "user", content: "First prompt" });
  const initialToken = seeded.summaryRevision;
  assert.match(initialToken ?? "", /^rev_[A-Za-z0-9_-]{43}$/u);
  const diskToken = async () =>
    (await createChatStore(async () => directory).get(created.id))?.summaryRevision;
  const indexToken = async (id: string) =>
    (await store.listSummaryMetadata()).find((meta) => meta.id === id)?.summaryRevision;
  assert.equal(await diskToken(), initialToken);
  assert.equal(await indexToken(created.id), initialToken);

  const service = new AidenRemoteChatService({
    application: {
      list: async () => store.list(),
      listRegular: async (workspaceId) => store.listRegular(workspaceId),
      listSummaryMetadata: async () => store.listSummaryMetadata(),
      get: async (id) => ({
        chat: chatForRenderer(await store.getWithImageReferences(id)),
        imageArtifactRecoveryPending: false,
        imageArtifactRecoveryUnavailable: false,
        reconciliation: null,
      }),
      create: async (input) => store.create(input),
      rename: async (id, title, options) => store.rename(id, title, options?.assertCurrent),
      moveEmptyToWorkspace: async (id, workspaceId, options) =>
        store.moveEmptyChatToWorkspace(id, workspaceId, options?.assertCurrent),
      remove: async (id, options) =>
        store.remove(id, async (chat) => {
          if (!chat) throw new Error(`Chat ${id} not found`);
          await options?.assertCurrent?.(chat);
        }),
    },
    chatStore: {
      get: (id) => store.getWithImageReferences(id),
      onChatRemoved: (listener) => store.onChatRemoved(listener),
      readImage: (sha256, size) => store.readImage(sha256, size),
      appendMessage: (id, message, meta) => store.appendMessage(id, message, meta),
    },
    generation: {
      beginChatTurn: () => {
        throw new Error("unused");
      },
      start: async () => false,
    },
    streams: new AidenRemoteStreamService({
      now: () => 10_000,
      cancel: () => true,
      approve: () => true,
    }),
    models: {
      resolve: async (providerId, modelId) => ({
        providerId: providerId ?? "openai",
        modelId: modelId ?? "gpt-4o",
        thinkingLevels: ["low", "high"],
        supportsImages: true,
      }),
    },
    bots: { get: async () => null },
    botMutations: new BotMutationGate(),
    now: () => 10_000,
    notifyChanged: () => undefined,
  });

  const cold = await service.messagesWindowConditional(
    created.id,
    { limit: 10 },
    { appControls: false },
  );
  assert.equal(cold.notModified, false);
  assert.deepEqual(
    cold.value.messages.map((message) => message.text),
    ["First prompt"],
  );
  const warm = await service.messagesWindowConditional(
    created.id,
    { limit: 10 },
    { ifNoneMatch: cold.etag, appControls: false },
  );
  assert.equal(warm.notModified, true);

  // A real append rotates the payload and index token and rejects the old ETag.
  const appended = await store.appendMessage(created.id, {
    role: "assistant",
    content: "Second reply",
  });
  assert.notEqual(appended.summaryRevision, initialToken);
  assert.equal(await diskToken(), appended.summaryRevision);
  assert.equal(await indexToken(created.id), appended.summaryRevision);
  const afterAppend = await service.messagesWindowConditional(
    created.id,
    { limit: 10 },
    { ifNoneMatch: cold.etag, appControls: false },
  );
  assert.equal(afterAppend.notModified, false);
  assert.notEqual(afterAppend.etag, cold.etag);
  assert.notEqual(afterAppend.value.revision, cold.value.revision);
  assert.deepEqual(
    afterAppend.value.messages.map((message) => message.text),
    ["First prompt", "Second reply"],
  );

  // A stale rename is rejected with the current revision; retrying with it succeeds and rotates again.
  const beforeRenameToken = appended.summaryRevision;
  const renamed = await service.rename(created.id, afterAppend.value.revision, {
    title: "Renamed",
  });
  assert.equal(renamed.title, "Renamed");
  const afterRenameToken = await diskToken();
  assert.notEqual(afterRenameToken, beforeRenameToken);
  assert.equal(await indexToken(created.id), afterRenameToken);
  const renamedWindow = await service.messagesWindowConditional(
    created.id,
    { limit: 10 },
    { ifNoneMatch: afterAppend.etag, appControls: false },
  );
  assert.equal(renamedWindow.notModified, false);
  assert.equal(renamedWindow.value.title, "Renamed");
  await assert.rejects(
    service.rename(created.id, afterAppend.value.revision, { title: "Stale" }),
    (error: unknown) =>
      error instanceof AidenRemoteServiceError &&
      error.code === "revision_conflict" &&
      error.status === 409 &&
      error.details?.currentRevision === renamedWindow.value.revision,
  );
  const retried = await service.rename(created.id, renamedWindow.value.revision, {
    title: "Retried",
  });
  assert.equal(retried.title, "Retried");

  // Clearing the transcript rotates too, and a second empty clear writes nothing.
  const beforeClear = await service.messagesWindowConditional(
    created.id,
    { limit: 10 },
    { appControls: false },
  );
  const beforeClearToken = (await store.getWithImageReferences(created.id))?.summaryRevision;
  assert.equal(await store.clearMessages(created.id), true);
  const clearedToken = await diskToken();
  assert.notEqual(clearedToken, beforeClearToken);
  assert.equal(await indexToken(created.id), clearedToken);
  const afterClear = await service.messagesWindowConditional(
    created.id,
    { limit: 10 },
    { ifNoneMatch: beforeClear.etag, appControls: false },
  );
  assert.equal(afterClear.notModified, false);
  assert.deepEqual(afterClear.value.messages, []);
  assert.equal(await store.clearMessages(created.id), false);
  assert.equal(await diskToken(), clearedToken);

  // A repeated no-op preference write leaves both tokens unchanged.
  const designOn = await store.setDesignMode(created.id, true);
  const afterDesignOn = await diskToken();
  assert.equal(afterDesignOn, designOn.summaryRevision);
  const designAgain = await store.setDesignMode(created.id, true);
  assert.equal(designAgain.summaryRevision, afterDesignOn);
  assert.equal(await diskToken(), afterDesignOn);
  assert.equal(await indexToken(created.id), afterDesignOn);
});

test("streaming chat revision hash is bit-identical to monolithic JSON.stringify and preserves surrogate boundaries", () => {
  const referenceRevision = (visible: Record<string, unknown>): string =>
    `rev_${createHash("sha256").update(JSON.stringify(visible)).digest("base64url")}`;

  // 1. Empty chat
  const emptyChat: Chat = {
    id: "rev-empty",
    title: "Empty chat",
    workspaceId: "ws-1",
    messages: [],
    createdAt: 1_700_000_000_000,
    updatedAt: 1_700_000_000_100,
  };
  assert.equal(
    projectAidenRemoteChat(emptyChat).revision,
    referenceRevision({
      id: "rev-empty",
      workspaceId: "ws-1",
      title: "Empty chat",
      providerId: null,
      model: null,
      createdAt: 1_700_000_000_000,
      updatedAt: 1_700_000_000_100,
      messages: [],
    }),
  );

  // 2. Multi-message forked chat with model selection, thinking level, quotes/newlines/emoji, and reasoning
  const forkedChat: Chat = {
    id: "rev-forked",
    title: 'Fork "quote"\nline 🚀',
    workspaceId: "ws-1",
    providerId: "anthropic",
    model: "claude-sonnet-4-5",
    thinkingLevel: "high",
    forkedFrom: {
      chatId: "origin-chat",
      messageId: "origin-msg",
      position: "after",
      at: 1_700_000_000_050,
      summary: {
        state: "ready",
        afterMessageId: "origin-msg",
        instructions: "Focus on API changes",
        text: "Summarized context",
      },
    },
    messages: [
      {
        id: "m-1",
        role: "user",
        content: 'Line 1\n"quoted" \\ slash 😀',
        createdAt: 1_700_000_000_200,
      },
      {
        id: "m-sys",
        role: "system",
        content: "Hidden system prompt",
        createdAt: 1_700_000_000_250,
      },
      {
        id: "m-2",
        role: "assistant",
        content: "Answer with unicode café and 🚀",
        reasoning: "Step 1 -> Step 2",
        createdAt: 1_700_000_000_300,
      },
    ],
    createdAt: 1_700_000_000_000,
    updatedAt: 1_700_000_000_300,
  };
  const expectedForkedRevision = referenceRevision({
    forkedFrom: {
      chatId: "origin-chat",
      messageId: "origin-msg",
      position: "after",
      at: new Date(1_700_000_000_050).toISOString(),
      summary: {
        state: "ready",
        afterMessageId: "origin-msg",
        focus: "Focus on API changes",
        text: "Summarized context",
      },
    },
    id: "rev-forked",
    workspaceId: "ws-1",
    title: 'Fork "quote"\nline 🚀',
    providerId: "anthropic",
    model: "claude-sonnet-4-5",
    thinkingLevel: "high",
    createdAt: 1_700_000_000_000,
    updatedAt: 1_700_000_000_300,
    messages: [
      {
        id: "m-1",
        role: "user",
        content: 'Line 1\n"quoted" \\ slash 😀',
        reasoning: null,
        createdAt: 1_700_000_000_200,
        attachments: [],
        htmlArtifacts: [],
        visuals: [],
        outcome: null,
        timeline: null,
      },
      {
        id: "m-2",
        role: "assistant",
        content: "Answer with unicode café and 🚀",
        reasoning: "Step 1 -> Step 2",
        createdAt: 1_700_000_000_300,
        attachments: [],
        htmlArtifacts: [],
        visuals: [],
        outcome: null,
        timeline: null,
      },
    ],
  });
  assert.equal(projectAidenRemoteChat(forkedChat).revision, expectedForkedRevision);
  assert.equal(
    projectAidenRemoteChatMessagesWindow(forkedChat, { limit: 1 }).revision,
    expectedForkedRevision,
  );

  // 3. Bot chat includes botId and excludes reasoning + thinkingLevel
  const botChat: Chat = {
    id: "rev-bot",
    title: "Bot conversation",
    workspaceId: "ws-bot",
    botId: "bot-1",
    providerId: "openai",
    model: "gpt-5",
    thinkingLevel: "medium",
    messages: [
      {
        id: "bm-1",
        role: "assistant",
        content: "Bot reply",
        reasoning: "Private bot thought",
        createdAt: 1_700_000_000_400,
      },
    ],
    createdAt: 1_700_000_000_000,
    updatedAt: 1_700_000_000_400,
  };
  assert.equal(
    projectAidenRemoteChat(botChat).revision,
    referenceRevision({
      id: "rev-bot",
      workspaceId: "ws-bot",
      botId: "bot-1",
      title: "Bot conversation",
      providerId: "openai",
      model: "gpt-5",
      createdAt: 1_700_000_000_000,
      updatedAt: 1_700_000_000_400,
      messages: [
        {
          id: "bm-1",
          role: "assistant",
          content: "Bot reply",
          reasoning: null,
          createdAt: 1_700_000_000_400,
          attachments: [],
          htmlArtifacts: [],
          visuals: [],
          outcome: null,
          timeline: null,
        },
      ],
    }),
  );

  // 4. boundedUnicodeScalarPrefix fast-path (<= 200k chars verbatim) and surrogate-pair truncation (> 200k)
  const exact200k = "a".repeat(200_000);
  const boundarySurrogate = `${"b".repeat(199_999)}🚀tail`;
  const prefixChat: Chat = {
    id: "rev-prefix",
    title: `${"t".repeat(1_023)}🚀overflow`,
    workspaceId: "ws-1",
    messages: [
      { id: "p-1", role: "user", content: exact200k, createdAt: 1_700_000_000_500 },
      { id: "p-2", role: "assistant", content: boundarySurrogate, createdAt: 1_700_000_000_600 },
    ],
    createdAt: 1_700_000_000_000,
    updatedAt: 1_700_000_000_600,
  };
  const projectedPrefix = projectAidenRemoteChat(prefixChat);
  assert.equal(projectedPrefix.title, `${"t".repeat(1_023)}🚀`);
  assert.equal(projectedPrefix.messages[0]!.text, exact200k);
  assert.equal(projectedPrefix.messages[1]!.text, `${"b".repeat(199_999)}🚀`);
});

test("chatCache enforces the 32 MiB byte budget across 64 large chats while keeping the latest oversized chat cached", async () => {
  const MAX_BUDGET_BYTES = 32 * 1024 * 1024;
  let currentChat: Chat | null = null;
  let onRemoved: ((chatId: string) => void) | undefined;
  const streams = new AidenRemoteStreamService({
    now: () => 10_000,
    cancel: () => false,
    approve: () => false,
  });
  const service = new AidenRemoteChatService({
    application: {
      list: async () => [],
      listRegular: async () => [],
      get: async () => ({
        chat: currentChat,
        reconciliation: null,
        imageArtifactRecoveryPending: false,
        imageArtifactRecoveryUnavailable: false,
      }),
      create: async () => {
        throw new Error("unused");
      },
      rename: async () => {
        throw new Error("unused");
      },
      moveEmptyToWorkspace: async () => {
        throw new Error("unused");
      },
      remove: async () => {
        throw new Error("unused");
      },
    },
    chatStore: {
      get: async () => currentChat,
      onChatRemoved: (listener) => {
        onRemoved = listener;
        return () => {
          onRemoved = undefined;
        };
      },
      appendMessage: async () => {
        throw new Error("unused");
      },
    },
    generation: { beginChatTurn: () => null, start: async () => false },
    streams,
    models: {
      resolve: async () => {
        throw new Error("unused");
      },
    },
    bots: { get: async () => null },
    botMutations: new BotMutationGate(),
  });

  const makeLargeChat = (id: string, msgCount: number, charsPerMsg: number): Chat => {
    const chunk = `row_${id}_0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ\n`;
    const body = chunk.repeat(Math.ceil(charsPerMsg / chunk.length)).slice(0, charsPerMsg);
    const messages: ChatMessage[] = [];
    for (let i = 0; i < msgCount; i += 1) {
      messages.push({
        id: `${id}-m-${i}`,
        role: i % 2 === 0 ? "user" : "assistant",
        content: body,
        createdAt: 1_700_000_000_000 + i,
      });
    }
    return {
      id,
      title: `Large ${id}`,
      workspaceId: "ws-default",
      messages,
      createdAt: 1_700_000_000_000,
      updatedAt: 1_700_000_000_000 + msgCount,
      summaryRevision: newChatSummaryRevision(),
    };
  };

  const inspectCache = () =>
    service as unknown as {
      chatCache: Map<
        string,
        {
          estimatedBytes: number;
          visibleIndexById: ReadonlyMap<string, number>;
        }
      >;
      chatCacheBytes: number;
    };

  // Stream 64 large chats (100 msgs x 40 KiB = ~250 MiB total source, ~7.9 MiB estimated each).
  let lastChat: Chat | null = null;
  for (let i = 0; i < 64; i += 1) {
    const chat = makeLargeChat(`large-chat-${i}`, 100, 40 * 1024);
    currentChat = chat;
    lastChat = chat;
    const window = await service.messagesWindow(chat.id, { limit: 10 });
    assert.ok(window.messages.length > 0);
    const state = inspectCache();
    assert.ok(
      state.chatCacheBytes <= MAX_BUDGET_BYTES,
      `chatCacheBytes ${state.chatCacheBytes} exceeded 32 MiB budget after chat ${i}`,
    );
  }

  const afterBatch = inspectCache();
  assert.ok(
    afterBatch.chatCache.size > 0 && afterBatch.chatCache.size <= 8,
    `expected byte-bounded eviction well below 64 entries, saw ${afterBatch.chatCache.size}`,
  );
  assert.equal(afterBatch.chatCache.has("large-chat-0"), false, "oldest large chat was evicted");
  assert.equal(afterBatch.chatCache.has("large-chat-63"), true, "newest large chat stayed hot");

  // Single oversized active chat (> 16 MiB of text / > 32 MiB estimated) stays cached as the sole
  // entry while evicting all older cached entries, so repeated reads/windows hit the cache.
  const oversized = makeLargeChat("large-chat-63", 430, 40 * 1024);
  currentChat = oversized;
  const oversizedWindow = await service.messagesWindow(oversized.id, { limit: 5 });
  assert.ok(oversizedWindow.messages.length > 0);
  const afterOversized = inspectCache();
  assert.equal(afterOversized.chatCache.size, 1, "older entries evicted to keep only active chat");
  assert.equal(afterOversized.chatCache.has("large-chat-63"), true, "oversized active chat cached");
  const oversizedEntry = afterOversized.chatCache.get("large-chat-63");
  assert.ok(oversizedEntry !== undefined);
  assert.ok(
    oversizedEntry.estimatedBytes > MAX_BUDGET_BYTES,
    `expected oversized estimate > 32 MiB, saw ${oversizedEntry.estimatedBytes}`,
  );
  assert.equal(afterOversized.chatCacheBytes, oversizedEntry.estimatedBytes);

  // Subsequent windowed read on the same oversized chat reuses the cached projection entry.
  const olderWindow = await service.messagesWindow(oversized.id, {
    before: oversizedWindow.messages[0]!.id,
    limit: 5,
  });
  assert.equal(olderWindow.messages.length, 5);
  assert.equal(
    inspectCache().chatCache.get("large-chat-63"),
    oversizedEntry,
    "repeat read reused the cached oversized projection",
  );

  // Switching to a smaller chat evicts the oversized entry and restores the <= 32 MiB budget.
  const smallChat = makeLargeChat("small-active-chat", 2, 128);
  currentChat = smallChat;
  const smallWindow = await service.messagesWindow(smallChat.id, { limit: 5 });
  assert.equal(smallWindow.messages.length, 2);
  const afterSwitch = inspectCache();
  assert.equal(afterSwitch.chatCache.has("large-chat-63"), false, "oversized chat evicted");
  assert.equal(afterSwitch.chatCache.has("small-active-chat"), true);
  assert.ok(afterSwitch.chatCacheBytes <= MAX_BUDGET_BYTES);

  // Removing every remaining cached chat decrements chatCacheBytes cleanly back to 0.
  assert.ok(lastChat !== null);
  for (const chatId of [...afterSwitch.chatCache.keys()]) {
    onRemoved?.(chatId);
  }
  assert.equal(afterSwitch.chatCache.size, 0);
  assert.equal(afterSwitch.chatCacheBytes, 0);
});

test("chatCache byte estimate accounts for visibleIndexById Map overhead on long chats", async () => {
  const MAX_BUDGET_BYTES = 32 * 1024 * 1024;
  let currentChat: Chat | null = null;
  const streams = new AidenRemoteStreamService({
    now: () => 10_000,
    cancel: () => false,
    approve: () => false,
  });
  const service = new AidenRemoteChatService({
    application: {
      list: async () => [],
      listRegular: async () => [],
      get: async () => ({
        chat: currentChat,
        reconciliation: null,
        imageArtifactRecoveryPending: false,
        imageArtifactRecoveryUnavailable: false,
      }),
      create: async () => {
        throw new Error("unused");
      },
      rename: async () => {
        throw new Error("unused");
      },
      moveEmptyToWorkspace: async () => {
        throw new Error("unused");
      },
      remove: async () => {
        throw new Error("unused");
      },
    },
    chatStore: {
      get: async () => currentChat,
      appendMessage: async () => {
        throw new Error("unused");
      },
    },
    generation: { beginChatTurn: () => null, start: async () => false },
    streams,
    models: {
      resolve: async () => {
        throw new Error("unused");
      },
    },
    bots: { get: async () => null },
    botMutations: new BotMutationGate(),
  });

  // 20,000 messages x 245 chars each: projected messages + headers alone are ~15.68 MiB per chat
  // (~31.36 MiB for two, which would fit under 32 MiB if visibleIndexById were ignored), while
  // including visibleIndexById Map overhead (~1.22 MiB per chat) pushes two chats past 32 MiB.
  const MSG_COUNT = 20_000;
  const CHARS_PER_MSG = 245;
  const body = "x".repeat(CHARS_PER_MSG);
  const makeLongChat = (id: string): Chat => {
    const messages: ChatMessage[] = [];
    for (let i = 0; i < MSG_COUNT; i += 1) {
      messages.push({
        id: `${id}-m-${i}`,
        role: i % 2 === 0 ? "user" : "assistant",
        content: body,
        createdAt: 1_700_000_000_000 + i,
      });
    }
    return {
      id,
      title: `Long ${id}`,
      workspaceId: "ws-default",
      messages,
      createdAt: 1_700_000_000_000,
      updatedAt: 1_700_000_000_000 + MSG_COUNT,
      summaryRevision: newChatSummaryRevision(),
    };
  };

  const inspectCache = () =>
    service as unknown as {
      chatCache: Map<
        string,
        {
          cacheKey: string;
          revision: string;
          panelsHash: string;
          projectedMessages: readonly { id: string; text: string; createdAt: string }[];
          visibleIndexById: ReadonlyMap<string, number>;
          estimatedBytes: number;
        }
      >;
      chatCacheBytes: number;
    };

  const chatA = makeLongChat("long-a");
  currentChat = chatA;
  await service.messagesWindow(chatA.id, { limit: 10 });
  const entryA = inspectCache().chatCache.get("long-a");
  assert.ok(entryA !== undefined);
  assert.equal(entryA.visibleIndexById.size, MSG_COUNT);

  let messagesOnlyBytes =
    256 + (entryA.cacheKey.length + entryA.revision.length + entryA.panelsHash.length) * 2;
  for (const message of entryA.projectedMessages) {
    messagesOnlyBytes +=
      256 + (message.id.length + message.text.length + message.createdAt.length) * 2;
  }
  assert.ok(
    messagesOnlyBytes * 2 < MAX_BUDGET_BYTES,
    `test precondition failed: 2x messagesOnlyBytes (${messagesOnlyBytes * 2}) should be < 32 MiB`,
  );
  assert.ok(
    entryA.estimatedBytes >= messagesOnlyBytes + MSG_COUNT * 64,
    `expected estimatedBytes (${entryA.estimatedBytes}) to include visibleIndexById overhead over messagesOnlyBytes (${messagesOnlyBytes})`,
  );
  assert.ok(
    entryA.estimatedBytes * 2 > MAX_BUDGET_BYTES,
    `expected 2x estimatedBytes (${entryA.estimatedBytes * 2}) to exceed 32 MiB once Map overhead is counted`,
  );

  // Caching a second identical-sized long chat must evict long-a rather than retaining both above 32 MiB.
  const chatB = makeLongChat("long-b");
  currentChat = chatB;
  await service.messagesWindow(chatB.id, { limit: 10 });
  const afterSecond = inspectCache();
  assert.equal(afterSecond.chatCache.size, 1);
  assert.equal(afterSecond.chatCache.has("long-a"), false, "first long chat evicted under budget");
  assert.equal(afterSecond.chatCache.has("long-b"), true);
  assert.ok(afterSecond.chatCacheBytes <= MAX_BUDGET_BYTES);
});

test("projectAidenRemoteChat filters desktop-only system.report_problem proposals to fallback text while keeping rev-75 proposals", () => {
  const rev75Ref = {
    version: 1 as const,
    id: "prop_spending_1",
    kind: "system.spending" as const,
    title: "Update spending limit",
    summary: "Raise monthly limit to $50.",
    fallback: "Spending limit proposal — review on desktop.",
  };
  const desktopOnlyRef = {
    version: 1 as const,
    id: "prop_report_1",
    kind: "system.report_problem" as const,
    title: "Report broken tool",
    summary: "Tool crashed on startup.",
    fallback: "Report broken tool — open on desktop to submit to sambitcreate/aiden-agent.",
  };

  const projected = projectAidenRemoteChat(
    chat({
      messages: [
        {
          id: "msg-1",
          role: "assistant",
          content: "Here are the proposals.",
          createdAt: 1_500,
          appProposals: [rev75Ref, desktopOnlyRef],
        },
        {
          id: "msg-2",
          role: "assistant",
          content: "Drafted a bug report.",
          createdAt: 1_600,
          appProposals: [desktopOnlyRef],
        },
      ],
    }),
  );

  assert.equal(projected.messages.length, 2);
  assert.deepEqual(projected.messages[0]?.appProposals, [rev75Ref]);
  assert.match(projected.messages[0]?.text ?? "", /Here are the proposals\./u);
  assert.match(projected.messages[0]?.text ?? "", /open on desktop to submit/u);
  assert.equal(projected.messages[1]?.appProposals, undefined);
  assert.match(projected.messages[1]?.text ?? "", /Drafted a bug report\./u);
  assert.match(projected.messages[1]?.text ?? "", /open on desktop to submit/u);
});
