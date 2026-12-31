import {
  emitBotTestNotification,
  installBotTestIpc,
  type BotTestIpcCall,
} from "../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import { act, cleanup, renderHook } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import React from "react";
import { createDefaultAppearanceConfig } from "../shared/appearance";
import { queryKeys } from "./queries";
import {
  resetChatActivityStoreForTests,
  seedChatActivitySnapshot,
  useChatActivityState,
} from "./use-chat-activity";
import { SubagentModelCatalogProvider, useSubagentModelCatalog } from "./subagent-model-name";
import { WorkspaceProvider, useActiveWorkspace } from "./workspace-context";
import { seedBootstrapTheme, useTheme } from "./use-theme";

const clients: QueryClient[] = [];

function createTestQueryClient(): QueryClient {
  const client = new QueryClient({
    defaultOptions: { queries: { retry: false, gcTime: Infinity } },
  });
  clients.push(client);
  return client;
}

afterEach(() => {
  cleanup();
  for (const client of clients.splice(0)) client.clear();
  localStorage.clear();
  resetChatActivityStoreForTests();
});

function withQueryClient(client: QueryClient, children: React.ReactNode) {
  return <QueryClientProvider client={client}>{children}</QueryClientProvider>;
}

function flush(): Promise<void> {
  return act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 0));
  });
}

test("useChatActivityState shares one snapshot fetch across consumers and honors bootstrap seed", async () => {
  const client = createTestQueryClient();
  client.setQueryData(queryKeys.chatsIn(undefined), [
    { id: "chat-1", workspaceId: "ws-1", title: "One", createdAt: 1, updatedAt: 1 },
  ]);
  let reads = 0;
  installBotTestIpc({
    "chats:activitySnapshot": () => {
      reads += 1;
      return { revision: 2, activeChatIds: ["chat-1"] };
    },
  });

  const a = renderHook(() => useChatActivityState(), {
    wrapper: ({ children }) => withQueryClient(client, children),
  });
  const b = renderHook(() => useChatActivityState(), {
    wrapper: ({ children }) => withQueryClient(client, children),
  });
  await flush();
  assert.equal(reads, 1);
  assert.equal(a.result.current.activeChatIds.has("chat-1"), true);
  assert.equal(b.result.current.activeChatIds.has("chat-1"), true);

  act(() => {
    emitBotTestNotification("chats:activity-changed", { revision: 3, activeChatIds: [] });
  });
  assert.equal(a.result.current.activeChatIds.size, 0);

  a.unmount();
  b.unmount();
  resetChatActivityStoreForTests();

  seedChatActivitySnapshot({ revision: 5, activeChatIds: ["chat-1"] });
  const seeded = renderHook(() => useChatActivityState(), {
    wrapper: ({ children }) => withQueryClient(client, children),
  });
  await flush();
  assert.equal(reads, 1, "seeded snapshot skips chats:activitySnapshot IPC on mount");
  assert.equal(seeded.result.current.activeChatIds.has("chat-1"), true);
});

test("SubagentModelCatalogProvider skips models:info when unconsumed and filters to configured providers once consumed", async () => {
  const client = createTestQueryClient();
  const providers = [
    { id: "anthropic", label: "Anthropic", models: ["claude"], hasKey: true, needsKey: true },
    { id: "openai", label: "OpenAI", models: ["gpt-5"], hasKey: false, needsKey: true },
  ];
  client.setQueryData(queryKeys.providers, providers);
  const calls: BotTestIpcCall[] = installBotTestIpc({
    "providers:list": () => providers,
    "models:info": (providerId) =>
      providerId === "anthropic" ? { claude: { displayName: "Claude" } } : {},
  });

  const wrapper = ({ children }: { children: React.ReactNode }) =>
    withQueryClient(
      client,
      <SubagentModelCatalogProvider>{children}</SubagentModelCatalogProvider>,
    );

  const idle = renderHook(() => null, { wrapper });
  await flush();
  await flush();
  assert.deepEqual(
    calls.filter((call) => call.channel === "models:info"),
    [],
  );
  idle.unmount();

  renderHook(() => useSubagentModelCatalog(), { wrapper });
  await flush();
  await flush();
  const modelCalls = calls
    .filter((call) => call.channel === "models:info")
    .map((call) => call.args[0]);
  assert.deepEqual(modelCalls, ["anthropic"]);
});

test("WorkspaceProvider skips settings:set when lastWorkspaceId already matches active workspace", async () => {
  const client = createTestQueryClient();
  localStorage.setItem("aiden-agent.workspaceId", "ws-1");
  client.setQueryData(queryKeys.workspaces, [
    { id: "ws-1", name: "One", folderPath: "/tmp/ws-1", permission: "ask", createdAt: 1 },
    { id: "ws-2", name: "Two", folderPath: "/tmp/ws-2", permission: "ask", createdAt: 2 },
  ]);
  client.setQueryData(queryKeys.settings, { lastWorkspaceId: "ws-1" });

  const calls: BotTestIpcCall[] = installBotTestIpc({
    "settings:set": (patch) => patch,
  });

  const { result } = renderHook(() => useActiveWorkspace(), {
    wrapper: ({ children }) =>
      withQueryClient(client, <WorkspaceProvider>{children}</WorkspaceProvider>),
  });
  await flush();
  assert.deepEqual(
    calls.filter((call) => call.channel === "settings:set"),
    [],
  );

  act(() => {
    result.current.select("ws-2");
  });
  await flush();
  assert.deepEqual(
    calls.filter((call) => call.channel === "settings:set").map((call) => call.args[0]),
    [{ lastWorkspaceId: "ws-2" }],
  );
});

test("useTheme skips appearance and nativeTheme IPCs when seeded from bootstrap", async () => {
  const appearance = createDefaultAppearanceConfig();
  const calls: BotTestIpcCall[] = installBotTestIpc({
    "settings:getAppearance": () => appearance,
  });
  let themeGets = 0;
  (window.aidenAPI as unknown as { nativeTheme: unknown }).nativeTheme = {
    getInfo: async () => {
      themeGets += 1;
      return { themeSource: "system", shouldUseDarkColors: false };
    },
    setThemeSource: async () => true,
    onChanged: () => () => {},
  };

  seedBootstrapTheme({
    appearance,
    nativeTheme: { themeSource: "system", shouldUseDarkColors: false },
  });
  renderHook(() => useTheme());
  await flush();

  assert.equal(themeGets, 0);
  assert.deepEqual(
    calls.filter((call) => call.channel === "settings:getAppearance"),
    [],
  );
});
