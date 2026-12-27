import assert from "node:assert/strict";
import test from "node:test";
import { createDefaultAppearanceConfig } from "../../renderer/shared/appearance.js";
import type { AppBootstrapPayload } from "../../renderer/shared/app-bootstrap.js";
import type { AppSettings, Provider, Workspace } from "../../renderer/lib/types.js";
import type { OnboardingSnapshot } from "../../renderer/shared/onboarding.js";
import { registerAppBootstrapHandlers } from "./app-bootstrap-core.js";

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
  const readChatCalls: string[] = [];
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
    readChat: async (chatId) => {
      readChatCalls.push(chatId);
      return {
        chat: {
          id: chatId,
          workspaceId: chatId === "chat-ws2" ? "ws-2" : "ws-1",
          title: "Loaded",
          messages: [],
          createdAt: 1,
          updatedAt: 20,
        },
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

test("app:bootstrap enforces owner validation, shares one provider query, and selects initial workspace & chat", async () => {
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
  assert.deepEqual(returning.getReadChatCalls(), ["chat-ws2"]);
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
