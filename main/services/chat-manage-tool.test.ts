import assert from "node:assert/strict";
import test from "node:test";
import {
  createAidenManageChatsTool,
  isTargetPrivilegeAllowed,
  type ManagedChatSummary,
} from "./chat-manage-tool.js";

test("aiden_manage_chats enforces privilege ceiling, 2-permit search, taint, fork guard, and configure", async () => {
  assert.equal(isTargetPrivilegeAllowed("ask", "none"), true);
  assert.equal(isTargetPrivilegeAllowed("ask", "ask"), true);
  assert.equal(isTargetPrivilegeAllowed("ask", "full"), false);

  const chats: ManagedChatSummary[] = [
    {
      id: "chat-ask",
      title: "Ask Chat",
      workspaceId: "ws-ask",
      workspacePrivilege: "ask",
      updatedAt: 200,
    },
    {
      id: "chat-other",
      title: "Other Ask Chat",
      workspaceId: "ws-ask",
      workspacePrivilege: "ask",
      updatedAt: 210,
    },
    {
      id: "chat-full",
      title: "Full Privilege Secret Chat",
      workspaceId: "ws-full",
      workspacePrivilege: "full",
      updatedAt: 300,
    },
  ];
  const configured: Array<{ providerId?: string; model?: string; thinkingLevel?: string }> = [];

  const tool = createAidenManageChatsTool({
    currentChatId: "chat-ask",
    currentWorkspaceId: "ws-ask",
    callerPrivilege: "ask",
    port: {
      listChats: async () => chats,
      getChatMeta: async (id) => chats.find((c) => c.id === id),
      readChatMessages: async () => [{ id: "m1", role: "user", content: "hello", createdAt: 100 }],
      searchChats: async (_q, opts) => {
        assert.equal(opts.callerPrivilege, "ask");
        return [
          { chatId: "chat-other", title: "Other Ask Chat", snippet: "hello", updatedAt: 210 },
        ];
      },
      renameChat: async (id, title) => ({ id, title }),
      setChatTriage: async (_id, patch) => ({
        pinned: Boolean(patch.pinned),
        done: Boolean(patch.done),
      }),
      forkChat: async () => ({
        id: "chat-fork",
        title: "Other Ask Chat (copy)",
        workspaceId: "ws-ask",
      }),
      createChat: async ({ workspaceId, title }) => ({
        id: "chat-new",
        title: title ?? "New Chat",
        workspaceId,
      }),
      switchChat: async () => ({ status: "opened" }),
      configureCurrentChat: async (patch) => {
        configured.push(patch);
        return patch;
      },
    },
  });

  // List filters out higher-privilege full workspace chats.
  const listed = JSON.parse(
    (
      (await tool.execute("c1", { action: "list" }, undefined, undefined)).content[0] as {
        text: string;
      }
    ).text,
  );
  assert.deepEqual(
    listed.chats.map((c: ManagedChatSummary) => c.id),
    ["chat-ask", "chat-other"],
  );

  // Reading or renaming a higher-privilege chat is strictly refused.
  await assert.rejects(
    tool.execute("c2", { action: "read", chatId: "chat-full" }, undefined, undefined),
    /higher-privilege workspace/u,
  );
  await assert.rejects(
    tool.execute(
      "c3",
      { action: "rename", chatId: "chat-full", title: "Hijack" },
      undefined,
      undefined,
    ),
    /higher-privilege workspace/u,
  );

  // Forking the currently generating chat is refused.
  await assert.rejects(
    tool.execute("c-fork", { action: "fork", chatId: "chat-ask" }, undefined, undefined),
    /idle chatId/u,
  );

  // Search and cross-chat read propagate RunTaint (`details.outside === true`).
  const searchRes = await tool.execute(
    "c4",
    { action: "search", query: "hello" },
    undefined,
    undefined,
  );
  assert.deepEqual(searchRes.details, { outside: true });
  const readOther = await tool.execute(
    "c4b",
    { action: "read", chatId: "chat-other" },
    undefined,
    undefined,
  );
  assert.deepEqual(readOther.details, { outside: true });

  // Configure switches model/thinking cleanly.
  await tool.execute(
    "c5",
    {
      action: "configure",
      providerId: "anthropic",
      model: "claude-sonnet-4-5",
      thinkingLevel: "high",
    },
    undefined,
    undefined,
  );
  assert.equal(configured.length, 1);
  assert.equal(configured[0].thinkingLevel, "high");

  // Strict workspace isolation: cross-workspace list, search, and read are blocked even for same-privilege workspaces.
  chats.push({
    id: "chat-other-ws",
    title: "Other Workspace Ask Chat",
    workspaceId: "ws-other-ask",
    workspacePrivilege: "ask",
    updatedAt: 250,
  });
  await assert.rejects(
    tool.execute(
      "c-xws-list",
      { action: "list", workspaceId: "ws-other-ask" },
      undefined,
      undefined,
    ),
    /Cross-workspace chat listing/u,
  );
  await assert.rejects(
    tool.execute(
      "c-xws-search",
      { action: "search", query: "hello", workspaceId: "ws-other-ask" },
      undefined,
      undefined,
    ),
    /Cross-workspace chat search/u,
  );
  await assert.rejects(
    tool.execute("c-xws-read", { action: "read", chatId: "chat-other-ws" }, undefined, undefined),
    /different workspace/u,
  );

  // Mutations are approval-gated; model switching via configure is explicit-only.
  const { AIDEN_MANAGE_CHATS_TOOL_NAME, chatManageRequiresApproval } =
    await import("./chat-manage-tool.js");
  assert.equal(chatManageRequiresApproval(AIDEN_MANAGE_CHATS_TOOL_NAME, { action: "list" }), false);
  assert.equal(
    chatManageRequiresApproval(AIDEN_MANAGE_CHATS_TOOL_NAME, { action: "rename" }),
    "mutate",
  );
  assert.equal(
    chatManageRequiresApproval(AIDEN_MANAGE_CHATS_TOOL_NAME, {
      action: "configure",
      providerId: "anthropic",
      model: "claude-sonnet-4-5",
    }),
    "explicit",
  );
});

test("a search arriving as another finishes never makes three run at once", async () => {
  let running = 0;
  let peak = 0;
  const finish: Array<() => void> = [];
  const unused = async (): Promise<never> => {
    throw new Error("not used");
  };
  const tool = createAidenManageChatsTool({
    currentChatId: "chat-ask",
    currentWorkspaceId: "ws-ask",
    callerPrivilege: "ask",
    port: {
      listChats: async () => [],
      getChatMeta: async () => undefined,
      readChatMessages: async () => [],
      searchChats: async () => {
        running += 1;
        peak = Math.max(peak, running);
        await new Promise<void>((resolve) => finish.push(resolve));
        running -= 1;
        return [];
      },
      renameChat: unused,
      setChatTriage: unused,
      forkChat: unused,
      createChat: unused,
      switchChat: unused,
      configureCurrentChat: unused,
    },
  });
  const search = () => tool.execute("s", { action: "search", query: "x" }, undefined, undefined);
  const settle = () => new Promise((resolve) => setImmediate(resolve));

  const searches = [search(), search(), search()];
  await settle();
  assert.equal(running, 2);
  finish.shift()?.();
  // Arrive at every step of the handover to the search already in line.
  for (let step = 0; step < 12; step += 1) {
    searches.push(search());
    await Promise.resolve();
  }
  let done = false;
  const all = Promise.all(searches).then(() => (done = true));
  while (!done) {
    await settle();
    finish.shift()?.();
  }
  await all;
  assert.equal(peak, 2);
});
