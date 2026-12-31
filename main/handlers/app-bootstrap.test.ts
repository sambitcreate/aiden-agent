import assert from "node:assert/strict";
import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import test from "node:test";
import { createDefaultAppearanceConfig } from "../../renderer/shared/appearance.js";
import {
  APP_BOOTSTRAP_CHAT_WINDOW_LIMIT,
  APP_BOOTSTRAP_CHAT_WINDOW_REQUEST,
  type AppBootstrapPayload,
} from "../../renderer/shared/app-bootstrap.js";
import type { ChatWindowRequest } from "../../renderer/shared/ipc-chat-schedule-contracts.js";
import type { AppSettings, Provider, Workspace } from "../../renderer/lib/types.js";
import type { OnboardingSnapshot } from "../../renderer/shared/onboarding.js";
import { createChatStore } from "../services/chat-store-core.js";
import { newChatSummaryRevision } from "../services/chat-summary-revision.js";
import { readChatWindowForRenderer } from "../services/chat-read.js";
import { DEFAULT_CHAT_WINDOW_LIMIT } from "../services/visible-chat-projection.js";
import type { Chat, ChatMessage, ChatMeta } from "../services/types.js";
import { createAppBootstrapHandlers, registerAppBootstrapHandlers } from "./app-bootstrap-core.js";

function createHarness(
  options: {
    ownerActive?: boolean;
    onboardingOutcome?: OnboardingSnapshot["outcome"];
    lastWorkspaceId?: string;
    workspaces?: Workspace[];
    accessDeniedChatIds?: ReadonlySet<string>;
  } = {},
) {
  let providerCalls = 0;
  const readChatCalls: Array<{ chatId: string; request: ChatWindowRequest }> = [];
  const handlers = new Map<string, (event: unknown, ...args: unknown[]) => unknown>();
  const workspaces: Workspace[] = options.workspaces ?? [
    {
      id: "ws-1",
      name: "One",
      folderPath: "/tmp/ws-1",
      permission: "ask",
      createdAt: 1,
      updatedAt: 1,
    },
    {
      id: "ws-2",
      name: "Two",
      folderPath: "/tmp/ws-2",
      permission: "ask",
      createdAt: 2,
      updatedAt: 2,
    },
  ];

  registerAppBootstrapHandlers<unknown>({
    handle: (channel, handler) => void handlers.set(channel, handler),
    owner: () => {
      if (options.ownerActive === false) {
        throw new Error("Bootstrap state is unavailable outside the active application window.");
      }
      return { isDestroyed: () => false };
    },
    getInfo: async () => ({
      name: "Aiden",
      version: "0.72.0",
      environment: "development",
      capabilities: { bots: true },
    }),
    getSettings: async () =>
      ({
        ...(options.lastWorkspaceId ? { lastWorkspaceId: options.lastWorkspaceId } : {}),
        onboarding: {
          version: 2,
          outcome: options.onboardingOutcome ?? "completed",
          lastSatisfiedStep: "provider",
        },
      }) as AppSettings,
    listProviders: async () => {
      providerCalls += 1;
      return [
        {
          id: "anthropic",
          label: "Anthropic",
          models: ["claude"],
          hasKey: true,
          needsKey: true,
        } as Provider,
      ];
    },
    listWorkspaces: async () => workspaces,
    listRegularChats: async () => [
      { id: "chat-ws1", workspaceId: "ws-1", title: "C1", createdAt: 1, updatedAt: 10 },
      { id: "chat-ws2", workspaceId: "ws-2", title: "C2", createdAt: 2, updatedAt: 20 },
    ],
    getOnboardingSnapshot: async (_legacy, _isCurrent, preloaded) => {
      assert.equal(preloaded.providers.length, 1);
      return {
        version: 2,
        outcome: options.onboardingOutcome ?? "completed",
        lastSatisfiedStep: "provider",
        profileReady: true,
        providerReady: true,
      };
    },
    overlayLastWorkspace: (settings) => settings,
    effectiveAppearance: (config) => config,
    normalizeAppearance: () => createDefaultAppearanceConfig(),
    getNativeTheme: () => ({
      themeSource: "system",
      shouldUseDarkColors: false,
    }),
    assertChatAccess: (_event, chatId) => {
      if (options.accessDeniedChatIds?.has(chatId)) {
        throw new Error("Quick Chat cannot read another conversation.");
      }
    },
    readChat: async (chatId, request) => {
      readChatCalls.push({ chatId, request });
      return {
        chat: {
          id: chatId,
          workspaceId: chatId === "chat-ws2" ? "ws-2" : "ws-1",
          title: "Loaded",
          messages: [],
          createdAt: 1,
          updatedAt: 20,
        },
        hasOlder: false,
        hasNewer: false,
        totalMessageCount: 0,
        windowStartIndex: 0,
        revision: "20:0",
        cursorFound: true,
        imageArtifactRecoveryPending: false,
        imageArtifactRecoveryUnavailable: false,
        reconciliation: null,
      };
    },
    getActivitySnapshot: () => ({ revision: 3, activeChatIds: ["chat-ws2"] }),
  });

  const invoke = (req: unknown) =>
    Promise.resolve(handlers.get("app:bootstrap")!({}, req)) as Promise<AppBootstrapPayload>;

  return { invoke, getProviderCalls: () => providerCalls, getReadChatCalls: () => readChatCalls };
}

function makeLargeMessages(count: number, withLargeToolOutput = false): ChatMessage[] {
  const baseTime = 1_750_000_000_000;
  const toolBlob = withLargeToolOutput ? "x".repeat(4096) : "Read main/index.ts";
  return Array.from({ length: count }, (_, index) => {
    const isAssistant = index % 2 === 1;
    return {
      id: `msg-${String(index).padStart(5, "0")}`,
      role: isAssistant ? "assistant" : "user",
      content: isAssistant ? `Assistant reply ${index}` : `User turn ${index}`,
      createdAt: baseTime + index * 1000,
      ...(isAssistant
        ? {
            model: "claude-sonnet-4-6",
            timeline: [
              {
                id: `tool-${index}`,
                kind: "tool",
                name: "run_command",
                status: "done",
                summary: toolBlob,
              },
            ],
            pi: { raw: "private-protocol-state-must-not-cross-ipc" },
          }
        : {}),
    } as unknown as ChatMessage;
  });
}

async function createStoreBootstrapHarness(options: {
  chatId: string;
  messages: ChatMessage[] | null;
  inactiveRendererOwned?: boolean;
}) {
  const tmpDir = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-app-bootstrap-window-"));
  const workspaceId = "ws-main";
  const createdAt = 1_750_000_000_000;
  const updatedAt =
    options.messages && options.messages.length > 0
      ? options.messages[options.messages.length - 1]!.createdAt
      : createdAt;
  const summaryRevision = newChatSummaryRevision();
  const meta: ChatMeta = {
    id: options.chatId,
    title: "Active chat",
    workspaceId,
    providerId: "anthropic",
    model: "claude-sonnet-4-6",
    createdAt,
    updatedAt,
    summaryRevision,
  };
  await fs.writeFile(path.join(tmpDir, "index.json"), JSON.stringify([meta]), "utf8");
  if (options.messages !== null) {
    const chat: Chat = {
      id: options.chatId,
      title: meta.title,
      workspaceId,
      providerId: meta.providerId,
      model: meta.model,
      createdAt,
      updatedAt,
      summaryRevision,
      messages: options.messages,
    };
    await fs.writeFile(path.join(tmpDir, `${options.chatId}.json`), JSON.stringify(chat), "utf8");
  }

  const chatStore = createChatStore(
    async () => tmpDir,
    async (p) => p,
  );
  const readDeps = {
    chatStore,
    llmClient: {
      isChatOwnedByInactiveRenderer: () => Boolean(options.inactiveRendererOwned),
      isChatBusy: () => false,
      waitForChatIdle: async () => !options.inactiveRendererOwned,
      drainPostTurnSettlement: async () => undefined,
    },
    displayImageArtifactStore: {
      availability: () => ({ available: true as const }),
      hasPending: async () => false,
    },
    generativeUiArtifactStore: {
      availability: () => ({ available: true as const }),
      hasPending: async () => false,
    },
  };
  const handler = createAppBootstrapHandlers<unknown>({
    owner: () => ({ isDestroyed: () => false }),
    getInfo: async () => ({
      name: "Aiden",
      version: "0.75.0",
      environment: "development",
      capabilities: {},
    }),
    getSettings: async () =>
      ({
        lastWorkspaceId: workspaceId,
        onboarding: { version: 2, outcome: "completed", lastSatisfiedStep: "provider" },
      }) as AppSettings,
    listProviders: async () => [],
    listWorkspaces: async () => [
      {
        id: workspaceId,
        name: "Main",
        folderPath: tmpDir,
        permission: "ask",
        createdAt,
        updatedAt,
      },
    ],
    listRegularChats: async () => [meta],
    getOnboardingSnapshot: async () => ({
      version: 2,
      outcome: "completed",
      lastSatisfiedStep: "provider",
      profileReady: true,
      providerReady: true,
    }),
    overlayLastWorkspace: (settings) => settings,
    effectiveAppearance: (config) => config,
    normalizeAppearance: () => createDefaultAppearanceConfig(),
    getNativeTheme: () => ({ themeSource: "system", shouldUseDarkColors: false }),
    readChat: (chatId, request) => readChatWindowForRenderer(readDeps, chatId, request),
    getActivitySnapshot: () => ({ revision: 1, activeChatIds: [] }),
  })["app:bootstrap"];

  return {
    invoke: () =>
      handler.handle(
        {},
        { legacyOnboardingComplete: true, preferredWorkspaceId: workspaceId },
      ) as Promise<AppBootstrapPayload>,
    readOlderPage: (beforeId: string) =>
      readChatWindowForRenderer(readDeps, options.chatId, {
        before: beforeId,
        limit: APP_BOOTSTRAP_CHAT_WINDOW_LIMIT,
      }),
    cleanup: () => fs.rm(tmpDir, { recursive: true, force: true }),
    summaryRevision,
    updatedAt,
  };
}

test("app:bootstrap enforces owner validation, shares one provider query, and requests a newest-edge chat window", async () => {
  assert.equal(APP_BOOTSTRAP_CHAT_WINDOW_LIMIT, DEFAULT_CHAT_WINDOW_LIMIT);

  const denied = createHarness({ ownerActive: false });
  await assert.rejects(denied.invoke({}), /active application window/u);

  const returning = createHarness({ lastWorkspaceId: "ws-1" });
  const payload = await returning.invoke({
    legacyOnboardingComplete: true,
    preferredWorkspaceId: "ws-2",
  });
  assert.equal(returning.getProviderCalls(), 1);
  assert.equal(payload.onboardingNeeded, false);
  assert.equal(payload.initialWorkspaceId, "ws-2");
  assert.equal(payload.initialChat?.chat?.id, "chat-ws2");
  assert.deepEqual(returning.getReadChatCalls(), [
    { chatId: "chat-ws2", request: APP_BOOTSTRAP_CHAT_WINDOW_REQUEST },
  ]);
  assert.deepEqual(payload.activitySnapshot, { revision: 3, activeChatIds: ["chat-ws2"] });

  const incomplete = createHarness({ onboardingOutcome: "incomplete", lastWorkspaceId: "ws-2" });
  const incompletePayload = await incomplete.invoke({});
  assert.equal(incompletePayload.onboardingNeeded, true);
  assert.equal(incompletePayload.initialChat, null);
  assert.deepEqual(incomplete.getReadChatCalls(), []);

  const forbiddenChat = createHarness({
    lastWorkspaceId: "ws-1",
    accessDeniedChatIds: new Set(["chat-ws1"]),
  });
  await assert.rejects(forbiddenChat.invoke({}), /another conversation/u);
});

test("app:bootstrap ships bounded newest window for 0, <=50, 500, and 5,000-message chats with accurate pagination metadata", async () => {
  for (const total of [0, 40, 50, 500, 5_000]) {
    const harness = await createStoreBootstrapHarness({
      chatId: `chat-${total}`,
      messages: makeLargeMessages(total, total === 5_000),
    });
    try {
      const payload = await harness.invoke();
      const initial = payload.initialChat;
      assert.ok(initial, `expected initialChat envelope for ${total} messages`);
      assert.ok(initial.chat, `expected hydrated chat for ${total} messages`);

      const expectedCount = Math.min(total, APP_BOOTSTRAP_CHAT_WINDOW_LIMIT);
      const expectedStart = Math.max(0, total - expectedCount);
      assert.equal(initial.chat.messages.length, expectedCount);
      assert.equal(initial.hasOlder, total > APP_BOOTSTRAP_CHAT_WINDOW_LIMIT);
      assert.equal(initial.hasNewer, false);
      assert.equal(initial.totalMessageCount, total);
      assert.equal(initial.windowStartIndex, expectedStart);
      assert.equal(initial.revision, `${harness.updatedAt}:${total}`);
      assert.equal(initial.cursorFound, true);
      assert.equal(initial.chat.summaryRevision, harness.summaryRevision);

      if (expectedCount > 0) {
        assert.equal(initial.chat.messages[0]!.id, `msg-${String(expectedStart).padStart(5, "0")}`);
        assert.equal(
          initial.chat.messages[expectedCount - 1]!.id,
          `msg-${String(total - 1).padStart(5, "0")}`,
        );
        for (const msg of initial.chat.messages) {
          assert.equal("pi" in msg, false, "private pi protocol data must stay stripped");
        }
      }

      if (total > APP_BOOTSTRAP_CHAT_WINDOW_LIMIT) {
        const firstLoadedId = initial.chat.messages[0]!.id;
        const olderPage = await harness.readOlderPage(firstLoadedId);
        assert.ok(olderPage.chat);
        assert.equal(olderPage.chat.messages.length, APP_BOOTSTRAP_CHAT_WINDOW_LIMIT);
        assert.equal(
          olderPage.chat.messages[0]!.id,
          `msg-${String(expectedStart - APP_BOOTSTRAP_CHAT_WINDOW_LIMIT).padStart(5, "0")}`,
        );
        assert.equal(
          olderPage.chat.messages[olderPage.chat.messages.length - 1]!.id,
          `msg-${String(expectedStart - 1).padStart(5, "0")}`,
        );
        assert.equal(olderPage.revision, initial.revision);
        assert.equal(olderPage.cursorFound, true);
        assert.equal(olderPage.hasNewer, true);
      }
    } finally {
      await harness.cleanup();
    }
  }
});

test("app:bootstrap handles missing/deleted initial chat and inactive-renderer reconciliation cleanly", async () => {
  const deleted = await createStoreBootstrapHarness({
    chatId: "chat-deleted",
    messages: null,
  });
  try {
    const payload = await deleted.invoke();
    assert.ok(payload.initialChat);
    assert.equal(payload.initialChat.chat, null);
    assert.equal(payload.initialChat.hasOlder, false);
    assert.equal(payload.initialChat.hasNewer, false);
    assert.equal(payload.initialChat.totalMessageCount, 0);
    assert.equal(payload.initialChat.windowStartIndex, 0);
    assert.equal(payload.initialChat.cursorFound, false);
    assert.equal(payload.initialChat.reconciliation, null);
  } finally {
    await deleted.cleanup();
  }

  const reconciling = await createStoreBootstrapHarness({
    chatId: "chat-reconciling",
    messages: makeLargeMessages(120),
    inactiveRendererOwned: true,
  });
  try {
    const payload = await reconciling.invoke();
    assert.ok(payload.initialChat?.chat);
    assert.equal(payload.initialChat.chat.messages.length, APP_BOOTSTRAP_CHAT_WINDOW_LIMIT);
    assert.equal(payload.initialChat.hasOlder, true);
    assert.equal(payload.initialChat.totalMessageCount, 120);
    assert.deepEqual(payload.initialChat.reconciliation, {
      chatId: "chat-reconciling",
      workspaceId: "ws-main",
    });
  } finally {
    await reconciling.cleanup();
  }
});
