import assert from "node:assert/strict";
import test from "node:test";
import type { BotChatPlaceApproval } from "../../../renderer/shared/bot-workspace-chats.js";
import type {
  ChildChatStartOutcome,
  ChildChatStartRequest,
  ChildChatView,
} from "../chat-orchestration/child-chats.js";
import { botWorkspaceChatsApproval } from "./candidate.js";
import {
  BotChatStartCards,
  botChatCardKey,
  createBotWorkspaceChatsTool,
  type BotWorkspaceChatsDeps,
} from "./tool.js";

const PERSON = "desk-1";
const ROUTINE = "routine:task:1700000000000";

interface Started {
  leadChatId: string;
  callKey: string;
  requests: readonly ChildChatStartRequest[];
  tainted?: boolean;
}

function fixture(
  options: {
    approvals?: Record<string, BotChatPlaceApproval>;
    views?: ChildChatView[];
    chatPlaces?: Record<string, string>;
    startFails?: boolean;
  } = {},
) {
  const approvals = options.approvals ?? { "ws-repo": "always", "ws-ask": "ask" };
  const starts: Started[] = [];
  const calls: string[] = [];
  const resumed: string[] = [];
  const cards = new BotChatStartCards();
  const childChats: BotWorkspaceChatsDeps["childChats"] = {
    async start(leadChatId, callKey, requests, send) {
      starts.push({ leadChatId, callKey, requests, ...(send?.tainted ? { tainted: true } : {}) });
      if (options.startFails)
        return requests.map(
          (request): ChildChatStartOutcome => ({
            title: request.title,
            error: "That workspace is gone.",
          }),
        );
      // Like the core: a request without a place makes nothing.
      return requests.map(
        (request, index): ChildChatStartOutcome =>
          request.place === undefined
            ? { title: request.title, error: "Name the workspace to start this chat in." }
            : {
                chatId: `chat-${index}`,
                title: request.title,
                runId: `run-${index}`,
                state: "running",
              },
      );
    },
    async list(leadChatId) {
      calls.push(`list:${leadChatId}`);
      return options.views ?? [];
    },
    async send() {
      calls.push("send");
      return { ok: true } as never;
    },
    async wait() {
      calls.push("wait");
      return [] as never;
    },
    async read() {
      calls.push("read");
      return {} as never;
    },
    async stop() {
      calls.push("stop");
      return {} as never;
    },
    childTainted: () => false,
  };
  const deps: BotWorkspaceChatsDeps = {
    leadChatId: "bot-chat-cos",
    childChats,
    places: async () => [
      {
        id: "ws-repo",
        name: "repo",
        approval: "always",
        worktrees: [{ id: "ws-tree", branch: "fix" }],
      },
    ],
    approvalOf: async (workspaceId) => approvals[workspaceId],
    approvalOfChat: async (chatId) => {
      const place = options.chatPlaces?.[chatId];
      return place === undefined ? undefined : approvals[place];
    },
    started: (leadChatId) => resumed.push(leadChatId),
    cards,
  };
  const run = async (params: unknown, requestIds: string[] = [PERSON]) => {
    const tool = createBotWorkspaceChatsTool(deps, {
      callId: "call-1",
      runRequestIds: async () => requestIds,
      signal: new AbortController().signal,
    });
    const outcome = await tool.execute("tool-1", params as never, undefined, undefined);
    return {
      isError: (outcome as { isError?: boolean }).isError === true,
      value: JSON.parse((outcome.content[0] as { text: string }).text),
    };
  };
  return { run, starts, calls, resumed, cards };
}

const chat = (place: string, extra: Record<string, unknown> = {}) => ({
  place,
  title: `Fix ${place}`,
  task: "Do the thing.",
  ...extra,
});

test("a start that made no chat leaves the after-Stop hold in place", async () => {
  const { run, resumed } = fixture({ startFails: true });
  const { value } = await run({ action: "start", chats: [chat("ws-repo")] });
  assert.equal(value.ok, false);
  assert.deepEqual(resumed, [], "nothing began, so endings stay quiet");
});

test("places lists where the Bot may start chats, with each workspace's worktrees", async () => {
  const { run } = fixture();
  const { value } = await run({ action: "places" });
  assert.deepEqual(value, {
    ok: true,
    places: [
      { id: "ws-repo", name: "repo", ask: false, worktrees: [{ id: "ws-tree", branch: "fix" }] },
    ],
  });
});

test("a start runs each chat in the place it names, led by the Bot's chat, tainted, keyed by the call", async () => {
  const { run, starts, resumed } = fixture();
  const { value } = await run({
    action: "start",
    chats: [chat("ws-repo"), chat("ws-tree", { worktree: "new", branch_name: "bot/fix" })],
  });
  assert.deepEqual(
    resumed,
    ["bot-chat-cos"],
    "a start means the Bot is at work again, so endings reach it after a Stop",
  );
  assert.equal(value.ok, true);
  assert.deepEqual(
    value.started.map((outcome: { chatId?: string }) => outcome.chatId),
    ["chat-0", "chat-1"],
  );
  assert.equal(starts.length, 1);
  assert.equal(starts[0]!.leadChatId, "bot-chat-cos");
  assert.equal(starts[0]!.callKey, "call-1");
  assert.equal(starts[0]!.tainted, true);
  assert.deepEqual(starts[0]!.requests[1], {
    place: "ws-tree",
    title: "Fix ws-tree",
    task: "Do the thing.",
    workspace: "new_worktree",
    branchName: "bot/fix",
  });
});

test("a routine or wake-up starts chats only in Always-allow workspaces; the rest are refused by name", async () => {
  const { run, starts } = fixture();
  const { value } = await run({ action: "start", chats: [chat("ws-ask"), chat("ws-repo")] }, [
    ROUTINE,
  ]);
  assert.match(value.started[0].error, /nobody is here to answer/u);
  assert.equal(value.started[1].chatId, "chat-1");
  // The refused chat keeps its index but names no place, so the core makes nothing for it.
  assert.equal(starts[0]!.requests[0]!.place, undefined);
  assert.equal(starts[0]!.requests[1]!.place, "ws-repo");

  const attended = fixture();
  attended.cards.record(botChatCardKey(undefined, "call-1"), ["ws-ask"]);
  const { value: asked } = await attended.run({ action: "start", chats: [chat("ws-ask")] }, [
    PERSON,
  ]);
  assert.equal(asked.started[0].chatId, "chat-0");
});

test("a turn with no request ids counts as nobody being there", async () => {
  const { run } = fixture();
  const { value } = await run({ action: "start", chats: [chat("ws-ask")] }, []);
  assert.equal(value.ok, false);
  assert.match(value.started[0].error, /nobody is here/u);
});

test("no more than five of the Bot's chats work at once; chats the person took over don't count", async () => {
  const view = (index: number, state: ChildChatView["state"], tookOver?: true): ChildChatView => ({
    chatId: `old-${index}`,
    title: "old",
    state,
    ...(tookOver ? { tookOver } : {}),
  });
  const { run, starts } = fixture({
    views: [
      view(0, "running"),
      view(1, "waiting_for_approval"),
      view(2, "waiting_for_input"),
      view(3, "done"),
      view(4, "running", true),
      view(5, "idle"),
    ],
  });
  const { value } = await run({
    action: "start",
    chats: [chat("ws-repo"), chat("ws-repo"), chat("ws-repo")],
  });
  assert.equal(value.started[0].chatId, "chat-0");
  assert.equal(value.started[1].chatId, "chat-1");
  assert.match(value.started[2].error, /already have 5 chats working/u);
  assert.equal(starts[0]!.requests[2]!.place, undefined);

  const full = fixture({ views: Array.from({ length: 5 }, (_, index) => view(index, "running")) });
  const { value: none } = await full.run({ action: "start", chats: [chat("ws-repo")] });
  assert.equal(none.ok, false);
  assert.equal(full.starts.length, 0, "nothing reaches the core when every chat is refused");
});

test("a malformed entry refuses the whole call before anything starts", async () => {
  for (const [entry, message] of [
    [{ title: "t", task: "x" }, /needs place/u],
    [chat("ws-repo", { task: "  " }), /title and a task/u],
    [chat(" ws-ask"), /exactly as listed/u],
    [chat("ws-repo", { worktree: "maybe" }), /"none" or "new"/u],
    [chat("ws-repo", { base_ref: "main" }), /need worktree: "new"/u],
    [chat("ws-repo", { worktree: "new", branch_name: " " }), /branch_name must be a branch name/u],
    [chat("ws-repo", { result_schema: { type: "nonsense" } }), /Nothing was started/u],
  ] as const) {
    const { run, starts } = fixture();
    const { isError, value } = await run({ action: "start", chats: [chat("ws-repo"), entry] });
    assert.equal(isError, true, JSON.stringify(entry));
    assert.match(value.error, message);
    assert.equal(starts.length, 0);
  }
  const { run } = fixture();
  assert.equal((await run({ action: "start", chats: [] })).isError, true);
});

test("list, send, wait, read and stop act on the Bot's own chats through the started-chat tool", async () => {
  const { run, calls } = fixture();
  await run({ action: "list" });
  assert.deepEqual(calls, ["list:bot-chat-cos"]);
});

test("a start asks the person only on an attended turn, only for Ask-each-time workspaces, and names each one", async () => {
  const approvals: Record<string, BotChatPlaceApproval> = { "ws-repo": "always", "ws-ask": "ask" };
  const deps = {
    approvalOf: async (id: string) => approvals[id],
    nameOf: async (id: string) => (id === "ws-ask" ? "Website" : undefined),
    cards: new BotChatStartCards(),
  };
  const start = (chats: unknown[], requestIds = [PERSON]) =>
    botWorkspaceChatsApproval(
      { callId: "call-1", args: { action: "start", chats }, requestIds },
      deps,
    );
  assert.deepEqual(await start([chat("ws-repo")]), { approval: null });
  // Ask each time asks in every approval mode, with no Always.
  assert.deepEqual(
    await start([{ ...chat("ws-ask"), title: "Fix the footer", worktree: "new" }, chat("ws-repo")]),
    {
      approval: { summary: "Start a chat: “Fix the footer” in a new worktree of Website" },
      explicitOnly: true,
    },
  );
  assert.deepEqual(await start([chat("ws-ask"), chat("ws-ask")]), {
    approval: { summary: "Start 2 chats: “Fix ws-ask” in Website; “Fix ws-ask” in Website" },
    explicitOnly: true,
  });
  // Nobody can answer a routine's card: the tool refuses those chats itself.
  assert.deepEqual(await start([chat("ws-ask")], [ROUTINE]), { approval: null });
  // A workspace the Bot may not use shows no card; the start refuses it.
  assert.deepEqual(await start([chat("ws-unknown")]), { approval: null });
  assert.deepEqual(
    await botWorkspaceChatsApproval(
      { callId: "call-2", args: { action: "list" }, requestIds: [PERSON] },
      deps,
    ),
    { approval: null },
  );
});

test("a turn reporting that chats ended may follow them up but can't start more", async () => {
  const { run, starts, calls } = fixture();
  const ending = "routine:chatdone:0123456789abcdef0123456789abcdef";
  const { isError, value } = await run({ action: "start", chats: [chat("ws-repo")] }, [ending]);
  assert.equal(isError, true);
  assert.match(value.error, /can't start more/u);
  assert.equal(starts.length, 0);
  await run({ action: "list" }, [ending]);
  assert.deepEqual(calls, ["list:bot-chat-cos"]);
});

test("a call the card waved through never starts a chat in an Ask workspace: the card and the start read the same id", async () => {
  const approvals: Record<string, BotChatPlaceApproval> = { "ws-repo": "always", "ws-ask": "ask" };
  for (const place of [" ws-ask", "ws-ask ", "WS-ASK", "ws-ask\u200b"]) {
    const args = { action: "start", chats: [chat(place)] };
    const { run, starts, cards } = fixture({ approvals });
    const card = await botWorkspaceChatsApproval(
      { callId: "call-1", args, requestIds: [PERSON] },
      { approvalOf: async (id) => approvals[id], nameOf: async () => "Website", cards },
    );
    await run(args);
    const startedAsk = starts.some((each) =>
      each.requests.some(
        (request) => request.place !== undefined && approvals[request.place] === "ask",
      ),
    );
    assert.ok(
      card.approval !== null || !startedAsk,
      `${JSON.stringify(place)}: no card, yet it started in an Ask workspace`,
    );
  }
});

test("a workspace switched to Ask each time after the card was decided refuses the start instead of starting unasked", async () => {
  const approvals: Record<string, BotChatPlaceApproval> = { "ws-repo": "always" };
  const { run, starts, cards } = fixture({ approvals });
  const args = { action: "start", chats: [chat("ws-repo")] };
  const card = await botWorkspaceChatsApproval(
    { callId: "call-1", args, requestIds: [PERSON] },
    { approvalOf: async (id) => approvals[id], nameOf: async () => "repo", cards },
  );
  assert.deepEqual(card, { approval: null }, "Always allow shows no card");
  approvals["ws-repo"] = "ask";
  const { value } = await run(args);
  assert.equal(value.ok, false);
  assert.match(value.started[0].error, /wasn't asked about this chat/u);
  assert.ok(
    starts.every((each) => each.requests.every((request) => request.place === undefined)),
    "nothing started in it",
  );
});

test("a card covers one start: a later call reusing the call id needs its own card", async () => {
  const { run, cards } = fixture();
  cards.record(botChatCardKey(undefined, "call-1"), ["ws-ask"]);
  assert.equal((await run({ action: "start", chats: [chat("ws-ask")] })).value.ok, true);
  const again = await run({ action: "start", chats: [chat("ws-ask")] });
  assert.equal(again.value.ok, false);
  assert.match(again.value.started[0].error, /wasn't asked about this chat/u);
});

test("a card belongs to its own durable task: another task with the same provider call id gets nothing from it", async () => {
  const cards = new BotChatStartCards();
  cards.record(botChatCardKey("task-1", "call-1"), ["ws-ask"]);
  assert.equal(cards.take(botChatCardKey("task-2", "call-1")).has("ws-ask"), false);
  assert.equal(cards.take(botChatCardKey("task-1", "call-1")).has("ws-ask"), true);
  assert.equal(cards.take(botChatCardKey("task-1", "call-1")).has("ws-ask"), false, "taken once");
});

test("send follows the list: no more work into a workspace taken off it, nor into an Ask one when nobody is here", async () => {
  const views: ChildChatView[] = [
    { chatId: "c-ask", title: "a", state: "done" },
    { chatId: "c-always", title: "b", state: "done" },
    { chatId: "c-removed", title: "c", state: "done" },
  ];
  const { run, calls, resumed } = fixture({
    views,
    chatPlaces: { "c-ask": "ws-ask", "c-always": "ws-repo" },
  });
  const send = (chatId: string, requestIds?: string[]) =>
    run({ action: "send", chat_id: chatId, text: "More, please.", mode: "auto" }, requestIds);
  assert.match((await send("c-removed")).value.error, /no longer one you may start chats in/u);
  assert.match((await send("c-ask", [ROUTINE])).value.error, /nobody is here to answer/u);
  assert.equal(calls.filter((call) => call === "send").length, 0);
  assert.deepEqual(resumed, [], "a refused send isn't the Bot at work");
  await send("c-ask", [PERSON]);
  assert.deepEqual(
    resumed,
    ["bot-chat-cos"],
    "a send means the Bot is at work again, so endings reach it after a Stop",
  );
  await send("c-always", [ROUTINE]);
  assert.equal(calls.filter((call) => call === "send").length, 2);
  // A chat this Bot didn't start is the started-chat tool's to refuse.
  await send("someone-elses");
  assert.equal(calls.filter((call) => call === "send").length, 3);
});
