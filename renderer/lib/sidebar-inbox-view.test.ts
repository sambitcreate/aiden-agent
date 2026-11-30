import assert from "node:assert/strict";
import test from "node:test";
import { ASSISTANT_WORKSPACE_ID } from "../shared/assistant";
import { DEFAULT_CHAT_WORKSPACE_ID } from "../shared/chat-workspace";
import type { ChatPendingAttention } from "../shared/chat-pending-attention";
import {
  botInboxEntries,
  botInboxRows,
  botInboxKey,
  debounceNeedsYouLeave,
  filterInboxEntries,
  inboxRowAction,
  inboxRowDescription,
  inboxRowStatus,
  inboxShortcutOrder,
  localInboxEntries,
  localInboxProject,
  markReadThroughMessageId,
  pendingAttentionRequest,
  remoteBotInboxKey,
  remoteBotInboxRows,
  remoteInboxEntries,
  type InboxEntry,
} from "./sidebar-inbox-view";
import { indexWorkspacesById } from "./no-workspace";
import {
  inboxState,
  releasedInboxOrder,
  type InboxDisplayOrder,
  type InboxSignals,
} from "./sidebar-inbox";
import type { BotDefinition } from "../shared/bots";
import { botFixture } from "../main/bots/test-fixtures";
import { projectOrderKey } from "./sidebar-organization";
import type { RemoteSidebarRows, SidebarHost } from "./sidebar-remote-groups";
import type { PeerFeedRow, PeerHostFeedSnapshot } from "../shared/peer-host";
import type { ChatMeta, Workspace } from "./types";

const MINUTE = 60_000;
const HOUR = 60 * MINUTE;
const NOW = Date.UTC(2026, 9, 31, 12);

function chat(id: string, overrides: Partial<ChatMeta> = {}): ChatMeta {
  return {
    id,
    title: `Chat ${id}`,
    workspaceId: "ws-1",
    createdAt: NOW - 2 * HOUR,
    updatedAt: NOW - HOUR,
    ...overrides,
  };
}

const workspaces: Workspace[] = [{ id: "ws-1", name: "aiden", permission: "full" } as Workspace];

function entry(
  id: string,
  signals: Partial<InboxSignals> = {},
  options: {
    remote?: boolean;
    pending?: ChatPendingAttention;
    hostLabel?: string;
    project?: string;
  } = {},
): InboxEntry {
  const hostId = options.remote ? "studio" : "local";
  const base: InboxEntry = {
    key: projectOrderKey(hostId, id),
    title: `Chat ${id}`,
    project: options.project ?? "aiden",
    hostId,
    hostLabel: options.hostLabel ?? (options.remote ? "Studio" : "This Mac"),
    source: options.remote
      ? { kind: "remote", chat: { chatId: id, hostId } as never }
      : { kind: "local", chat: chat(id) },
    signals: {
      rowState: "idle",
      unread: false,
      failed: false,
      isOpen: false,
      hostOnline: true,
      updatedAt: NOW - HOUR,
      ...signals,
    },
  };
  return options.pending ? { ...base, pending: options.pending } : base;
}

function order(partial: Partial<Record<keyof InboxDisplayOrder, string[]>>): InboxDisplayOrder {
  return { needs_you: [], pinned: [], updates: [], earlier: [], working: [], ...partial };
}

test("local entries list regular, Chats, Assistant and scheduled chats under their own labels, skip Bot and removed-workspace chats, and keep first-match workspace semantics", () => {
  const registry: Workspace[] = [
    ...workspaces,
    { id: "ws-hidden", name: "No workspace", permission: "ask", noWorkspace: true } as Workspace,
    { id: "ws-dup", name: "first-project", permission: "full" } as Workspace,
    { id: "ws-dup", name: "No workspace", permission: "ask", noWorkspace: true } as Workspace,
    {
      id: "ws-dup-hidden",
      name: "No workspace",
      permission: "ask",
      noWorkspace: true,
    } as Workspace,
    { id: "ws-dup-hidden", name: "later-project", permission: "full" } as Workspace,
  ];
  const sample = [
    chat("work"),
    chat("no-ws", { workspaceId: "ws-hidden" }),
    chat("assistant", { workspaceId: ASSISTANT_WORKSPACE_ID }),
    chat("scheduled-undef", { workspaceId: undefined }),
    chat("scheduled-default", { workspaceId: DEFAULT_CHAT_WORKSPACE_ID }),
    chat("dup-regular", { workspaceId: "ws-dup" }),
    chat("dup-hidden", { workspaceId: "ws-dup-hidden" }),
    chat("bot", { botId: "bot-1" }),
    chat("gone", { workspaceId: "ws-removed" }),
  ];
  const entries = localInboxEntries({
    platform: "darwin",
    chats: sample,
    workspaces: registry,
    rowState: () => "idle",
    unread: () => false,
    pending: new Map(),
  });
  assert.deepEqual(
    entries.map((item) => [item.title, item.project]),
    [
      ["Chat work", "aiden"],
      ["Chat no-ws", "Chats"],
      ["Chat assistant", "Assistant"],
      ["Chat scheduled-undef", "Scheduled"],
      ["Chat scheduled-default", "Scheduled"],
      ["Chat dup-regular", "first-project"],
      ["Chat dup-hidden", "Chats"],
    ],
  );
  const byId = indexWorkspacesById(registry);
  for (const item of sample) {
    assert.equal(localInboxProject(item, byId), localInboxProject(item, registry), item.id);
  }
  const withRegisteredDefault: Workspace[] = [
    ...registry,
    {
      id: DEFAULT_CHAT_WORKSPACE_ID,
      name: "No workspace",
      permission: "ask",
      noWorkspace: true,
    } as Workspace,
  ];
  assert.equal(
    localInboxProject(
      chat("default-home", { workspaceId: DEFAULT_CHAT_WORKSPACE_ID }),
      indexWorkspacesById(withRegisteredDefault),
    ),
    "Chats",
  );
});

test("a local chat's pending wait carries its time and a detached prompt into the row", () => {
  const [row] = localInboxEntries({
    platform: "darwin",
    chats: [chat("a")],
    workspaces,
    rowState: () => "idle",
    unread: () => false,
    pending: new Map([
      [
        "a",
        {
          chatId: "a",
          kind: "detached",
          summary: "rm -rf build",
          since: NOW - 5 * MINUTE,
          count: 1,
        },
      ],
    ]),
  });
  const status = inboxRowStatus(row!, "needs_you", NOW);
  assert.deepEqual([status.label, status.wait, status.tone], ["Unavailable", "5m", "warning"]);
  assert.equal(
    inboxRowDescription(row!, status),
    "Approval unavailable — return to retry: rm -rf build",
  );
});

test("remote entries leave out blocked hosts and name an unnamed host", () => {
  const rows: RemoteSidebarRows[] = [
    {
      projects: [{ key: "p-studio", name: "site" } as never],
      chats: [
        {
          key: projectOrderKey("studio", "c1"),
          chatId: "c1",
          hostId: "studio",
          hostLabel: " ",
          projectKey: "p-studio",
          title: "Deploy",
          rowState: "needs_approval",
          unread: false,
          lastRunFailed: false,
          stale: true,
          createdAt: NOW - HOUR,
        } as never,
      ],
    },
    {
      projects: [],
      chats: [
        {
          key: projectOrderKey("blocked", "c2"),
          chatId: "c2",
          hostId: "blocked",
          hostLabel: "Old",
          projectKey: "x",
          title: "Hidden",
          rowState: "idle",
          unread: true,
          lastRunFailed: false,
          stale: false,
          createdAt: NOW,
        } as never,
      ],
    },
  ];
  const hosts = [
    { id: "studio", label: "", availability: "offline" },
    { id: "blocked", label: "Old", availability: "blocked" },
  ] as unknown as SidebarHost[];
  const entries = remoteInboxEntries(rows, hosts);
  assert.deepEqual(
    entries.map((item) => [item.title, item.project, item.hostLabel, item.signals.hostOnline]),
    [["Deploy", "site", "Paired computer", false]],
  );
});

test("a chat's triage places its local and remote rows", () => {
  const triage = { revision: 2, updatedAt: NOW, pinnedAt: NOW - MINUTE };
  const [local] = localInboxEntries({
    platform: "darwin",
    chats: [chat("a")],
    workspaces,
    rowState: () => "idle",
    unread: () => false,
    pending: new Map(),
    triage: (chatId) => (chatId === "a" ? triage : undefined),
  });
  assert.equal(inboxState(local!.signals, NOW, 24 * HOUR).shelf, "pinned");
  const rows: RemoteSidebarRows[] = [
    {
      projects: [],
      chats: [
        {
          key: projectOrderKey("studio", "c1"),
          chatId: "c1",
          hostId: "studio",
          hostLabel: "Studio",
          projectKey: "x",
          title: "Deploy",
          rowState: "idle",
          unread: true,
          lastRunFailed: false,
          stale: false,
          createdAt: NOW - HOUR,
          lastActivityAt: NOW - 10 * MINUTE,
        } as never,
      ],
    },
  ];
  const hosts = [
    { id: "studio", label: "Studio", availability: "online" },
  ] as unknown as SidebarHost[];
  const [remote] = remoteInboxEntries(
    rows,
    hosts,
    () => false,
    (row) =>
      row.chatId === "c1" ? { revision: 1, updatedAt: NOW, snoozedUntil: NOW + HOUR } : undefined,
  );
  assert.equal(inboxState(remote!.signals, NOW, 24 * HOUR).shelf, "hidden");
  assert.equal(inboxState(remote!.signals, NOW + 2 * HOUR, 24 * HOUR).shelf, "updates");
});

test("search matches title, project and host, and the machine filter narrows to one machine", () => {
  const entries = [
    entry("a", {}, { project: "aiden" }),
    entry("b", {}, { remote: true, project: "site" }),
  ];
  const titles = (items: InboxEntry[]) => items.map((item) => item.title);
  assert.deepEqual(
    titles(filterInboxEntries(entries, { search: "studio", machineFilter: "all" })),
    ["Chat b"],
  );
  assert.deepEqual(
    titles(filterInboxEntries(entries, { search: "chat AIDEN", machineFilter: "all" })),
    ["Chat a"],
  );
  assert.deepEqual(titles(filterInboxEntries(entries, { search: "", machineFilter: "local" })), [
    "Chat a",
  ]);
  assert.deepEqual(
    titles(filterInboxEntries(entries, { search: "chat", machineFilter: "host:studio" })),
    ["Chat b"],
  );
});

test("a local chat whose keep-going goal needs the person is a Needs you row with the goal's reason", () => {
  const [row] = localInboxEntries({
    platform: "darwin",
    chats: [chat("a")],
    workspaces,
    rowState: () => "idle",
    unread: () => false,
    pending: new Map([
      [
        "a",
        {
          chatId: "a",
          kind: "goal",
          summary: "Needs an API key to deploy",
          since: NOW - 7 * MINUTE,
          count: 1,
        },
      ],
    ]),
  });
  assert.equal(inboxState(row!.signals, NOW).shelf, "needs_you");
  const status = inboxRowStatus(row!, "needs_you", NOW);
  assert.deepEqual(
    [status.label, status.wait, status.tone, status.needsYou],
    ["Needs you", "7m", "warning", "needs_you"],
  );
  assert.equal(inboxRowDescription(row!, status), "Keep-going goal: Needs an API key to deploy");
  assert.equal(
    inboxRowAction(row!, "needs_you", status, true),
    null,
    "the person answers it in the chat",
  );
});

test("Needs you statuses name the wait, and only Failed uses the danger tone", () => {
  const cases: [Partial<InboxSignals>, string, string][] = [
    [{ rowState: "needs_approval", attentionSince: NOW - 3 * MINUTE }, "Approval", "warning"],
    [{ rowState: "needs_input", attentionSince: NOW - 3 * MINUTE }, "Question", "warning"],
    [{ failed: true, unread: true, lastAssistantAt: NOW - 3 * MINUTE }, "Failed", "danger"],
    [{ attention: "interrupted", attentionSince: NOW - 3 * MINUTE }, "Interrupted", "warning"],
  ];
  for (const [signals, label, tone] of cases) {
    const status = inboxRowStatus(entry("a", signals), "needs_you", NOW);
    assert.deepEqual([status.label, status.tone, status.wait], [label, tone, "3m"], label);
  }
});

test("a working row reads its run length, and an offline host's clock stops where it dropped", () => {
  const running = entry("a", { rowState: "working", runStartedAt: NOW - 90 * MINUTE });
  assert.equal(inboxRowStatus(running, "working", NOW).label, "Working 1h");
  const waiting = entry(
    "b",
    { rowState: "needs_approval", attentionSince: NOW - 10 * MINUTE },
    { remote: true },
  );
  // The view passes the moment the host went offline as the row's clock.
  assert.equal(inboxRowStatus(waiting, "needs_you", NOW - 8 * MINUTE).wait, "2m");
});

test("descriptions carry the request text for local rows and status, host and wait for remote rows", () => {
  const approval = entry(
    "a",
    { rowState: "needs_approval", attentionSince: NOW - MINUTE },
    {
      pending: {
        chatId: "a",
        kind: "approval",
        summary: "npm publish",
        since: NOW - MINUTE,
        count: 3,
      },
    },
  );
  assert.equal(
    inboxRowDescription(approval, inboxRowStatus(approval, "needs_you", NOW)),
    "Approve: npm publish (+2 more)",
  );
  const remote = entry(
    "b",
    { rowState: "needs_input", updatedAt: NOW - 4 * MINUTE, hostOnline: false },
    { remote: true },
  );
  assert.equal(
    inboxRowDescription(remote, inboxRowStatus(remote, "needs_you", NOW)),
    "Question on Studio, waiting 4m. Studio is offline",
  );
  const quiet = entry("c", { unread: true });
  assert.equal(inboxRowDescription(quiet, inboxRowStatus(quiet, "updates", NOW)), undefined);
});

test("only unread Updates and Earlier rows offer Mark read, and only a Failed Needs you row offers Acknowledge", () => {
  const action = (
    item: InboxEntry,
    section: "needs_you" | "updates" | "earlier" | "working",
    canMarkRead = true,
  ) => inboxRowAction(item, section, inboxRowStatus(item, section, NOW), canMarkRead);
  assert.equal(action(entry("a", { unread: true }), "updates"), "mark_read");
  assert.equal(action(entry("a", { unread: false }), "earlier"), null);
  assert.equal(action(entry("a", { rowState: "needs_approval" }), "needs_you"), null);
  assert.equal(action(entry("a", { rowState: "needs_input" }), "needs_you"), null);
  assert.equal(action(entry("a", { failed: true, unread: true }), "needs_you"), "acknowledge");
  assert.equal(action(entry("a", { rowState: "working", unread: true }), "working"), null);
  // Remote rows need the host's read grant and a live connection.
  assert.equal(action(entry("b", { unread: true }, { remote: true }), "updates", false), null);
  assert.equal(
    action(entry("b", { unread: true, hostOnline: false }, { remote: true }), "updates"),
    null,
  );
  assert.equal(action(entry("b", { unread: true }, { remote: true }), "updates"), "mark_read");
});

test("Mark read names the newest rendered message, so a reply landing mid-click stays unread", () => {
  const messages = [
    { id: "u1", role: "user", createdAt: NOW - 3 * MINUTE },
    { id: "a1", role: "assistant", createdAt: NOW - 2 * MINUTE },
    { id: "t1", role: "tool", createdAt: NOW - MINUTE },
    { id: "a2", role: "assistant", createdAt: NOW },
  ];
  assert.equal(markReadThroughMessageId(messages, NOW - 2 * MINUTE), "a1");
  assert.equal(markReadThroughMessageId(messages, undefined), null);
  assert.equal(
    markReadThroughMessageId(
      [...messages, { id: "a3", role: "assistant", createdAt: NOW }],
      NOW,
      3,
    ),
    "a2",
  );
  assert.equal(markReadThroughMessageId([], NOW), null);
});

test("a row leaving Needs you holds its slot for 400 ms, then goes; a deleted or touched row goes at once", () => {
  const a = projectOrderKey("local", "a");
  const b = projectOrderKey("local", "b");
  const present = new Set([a, b]);
  const next = order({ needs_you: [b], working: [a] });
  const first = debounceNeedsYouLeave({
    previous: [a, b],
    next,
    leftAt: new Map(),
    present,
    touched: new Set(),
    now: NOW,
  });
  assert.deepEqual(first.order.needs_you, [a, b]);
  assert.deepEqual(first.order.working, []);
  assert.equal(first.nextCheckAt, NOW + 400);
  const later = debounceNeedsYouLeave({
    previous: first.order.needs_you,
    next,
    leftAt: first.leftAt,
    present,
    touched: new Set(),
    now: NOW + 399,
  });
  assert.deepEqual(later.order.needs_you, [a, b]);
  const due = debounceNeedsYouLeave({
    previous: later.order.needs_you,
    next,
    leftAt: later.leftAt,
    present,
    touched: new Set(),
    now: NOW + 400,
  });
  assert.deepEqual([due.order.needs_you, due.order.working, due.nextCheckAt], [[b], [a], null]);
  const deleted = debounceNeedsYouLeave({
    previous: [a, b],
    next: order({ needs_you: [b] }),
    leftAt: new Map(),
    present: new Set([b]),
    touched: new Set(),
    now: NOW,
  });
  assert.deepEqual(deleted.order.needs_you, [b]);
  const touched = debounceNeedsYouLeave({
    previous: [a, b],
    next,
    leftAt: new Map(),
    present,
    touched: new Set([a]),
    now: NOW,
  });
  assert.deepEqual(touched.order.needs_you, [b]);
});

test("shortcut order follows the visible sections, skips held-over rows, and leaves out a collapsed Working shelf", () => {
  const key = (id: string) => projectOrderKey("local", id);
  const held = releasedInboxOrder(
    order({
      needs_you: [key("n")],
      pinned: [key("p")],
      updates: [key("u")],
      earlier: [key("e1"), key("e2")],
      working: [key("w")],
    }),
  );
  const withLeaving = {
    ...held,
    earlier: [held.earlier[0]!, { ...held.earlier[1]!, leaving: true }],
  };
  assert.deepEqual(inboxShortcutOrder(withLeaving, { workingExpanded: true }), [
    key("n"),
    key("p"),
    key("u"),
    key("e1"),
    key("w"),
  ]);
  assert.deepEqual(inboxShortcutOrder(withLeaving, { workingExpanded: false }), [
    key("n"),
    key("p"),
    key("u"),
    key("e1"),
  ]);
});

test("the pending attention request asks about live chats first, then the newest, and never Bot chats", () => {
  const chats = [
    chat("old", { updatedAt: NOW - 9 * HOUR }),
    chat("new", { updatedAt: NOW - MINUTE }),
    chat("mid", { updatedAt: NOW - 3 * HOUR }),
    chat("bot", { updatedAt: NOW, botId: "bot-1" }),
  ];
  // "old" is waiting on an approval, so it is asked about even past the cap.
  const request = pendingAttentionRequest(chats, [new Set(["old", "bot", "gone"])], 2);
  assert.deepEqual(request.ids, ["old", "new"]);
  assert.deepEqual(pendingAttentionRequest(chats, [], 10).ids, ["new", "mid", "old"]);
});

test("the pending attention key is short, follows the ids, and ignores the order they arrive in", () => {
  const many = Array.from({ length: 500 }, (_, index) =>
    chat(`chat-${index}`, { updatedAt: NOW - index * MINUTE }),
  );
  const request = pendingAttentionRequest(many, []);
  assert.equal(request.ids.length, 500);
  assert.ok(request.key.length < 20, request.key);
  assert.equal(pendingAttentionRequest([...many].reverse(), []).key, request.key);
  assert.notEqual(pendingAttentionRequest(many.slice(1), []).key, request.key);
  assert.notEqual(pendingAttentionRequest(many, [new Set(["chat-499"])]).key, request.key);
});

function bot(id: string): BotDefinition {
  return botFixture({
    id,
    name: `Bot ${id}`,
    createdAt: NOW - 9 * HOUR,
    updatedAt: NOW - 9 * HOUR,
  });
}

function botEntries(
  rows: {
    id: string;
    needsYou?: boolean;
    lastReplyAt?: number | null;
    running?: boolean;
    activityAt?: number;
  }[],
  options: { openBotId?: string | null; seen?: Record<string, number> } = {},
): InboxEntry[] {
  return botInboxEntries({
    platform: "darwin",
    bots: rows.map((row) => ({
      bot: bot(row.id),
      ...(row.running ? { state: { kind: "running" } } : {}),
      activityAt: row.activityAt ?? NOW - 5 * MINUTE,
      needsYou: row.needsYou ?? false,
      lastReplyAt: row.lastReplyAt ?? null,
    })),
    openBotId: options.openBotId ?? null,
    // The Bot sidebar's rule: a reply newer than the last one seen.
    unread: (botId, lastReplyAt) =>
      lastReplyAt !== null && lastReplyAt > (options.seen?.[botId] ?? 0),
  });
}

test("a Bot that needs the person is in Needs you, and its status says Needs you, never Approval or Question", () => {
  const [waiting] = botEntries([{ id: "b1", needsYou: true, activityAt: NOW - 6 * MINUTE }]);
  assert.ok(waiting);
  assert.equal(inboxState(waiting.signals, NOW).shelf, "needs_you");
  const status = inboxRowStatus(waiting, "needs_you", NOW);
  assert.deepEqual(
    [status.label, status.tone, status.wait, status.needsYou],
    ["Needs you", "warning", "6m", "needs_you"],
  );
  assert.equal(inboxRowDescription(waiting, status), "Waiting for you");
  // A Bot that needs the person offers no hover action: opening it is the answer.
  assert.equal(inboxRowAction(waiting, "needs_you", status, false), null);
  assert.equal(waiting.project, "Bot");
  assert.equal(waiting.title, "Bot b1");
});

test("a Bot with an unread reply is in Updates and offers Mark read; a read or merely running Bot isn't listed", () => {
  const entries = botEntries(
    [
      { id: "fresh", lastReplyAt: NOW - 2 * MINUTE },
      { id: "seen", lastReplyAt: NOW - 2 * HOUR },
      { id: "busy", running: true },
    ],
    { seen: { seen: NOW - 2 * HOUR } },
  );
  assert.deepEqual(
    entries.map((item) => item.key),
    [botInboxKey("fresh")],
  );
  const [fresh] = entries;
  assert.ok(fresh);
  assert.equal(inboxState(fresh.signals, NOW).shelf, "updates");
  assert.equal(
    inboxRowAction(fresh, "updates", inboxRowStatus(fresh, "updates", NOW), false),
    "mark_read",
  );
});

test("Bots the Inbox doesn't list still have rows, with their live state, for the list to hold in place", () => {
  const { listed, unlisted } = botInboxRows({
    platform: "darwin",
    bots: [
      { bot: bot("fresh"), activityAt: NOW, needsYou: false, lastReplyAt: NOW - MINUTE },
      { bot: bot("seen"), activityAt: NOW, needsYou: false, lastReplyAt: NOW - HOUR },
    ],
    openBotId: null,
    unread: (botId) => botId === "fresh",
  });
  assert.deepEqual(
    listed.map((item) => item.key),
    [botInboxKey("fresh")],
  );
  assert.deepEqual(
    unlisted.map((item) => item.key),
    [botInboxKey("seen")],
  );
  const [seen] = unlisted;
  assert.ok(seen);
  assert.equal(seen.signals.unread, false);
  assert.equal(inboxState(seen.signals, NOW).shelf, "earlier", "held, it reads as a quiet row");
});

test("a local Bot whose last turn failed is Failed in Needs you with no prompt, issue or unread reply, until it runs again", () => {
  const rowsFor = (state: { kind: string } | undefined, openBotId: string | null = null) =>
    botInboxRows({
      platform: "darwin",
      bots: [
        {
          bot: bot("b1"),
          ...(state ? { state } : {}),
          activityAt: NOW - 4 * MINUTE,
          needsYou: false,
          lastReplyAt: NOW - HOUR,
        },
      ],
      openBotId,
      // Its last reply was already seen.
      unread: () => false,
    });
  for (const state of [{ kind: "interrupted" }, { kind: "model_error" }]) {
    const [failed] = rowsFor(state).listed;
    assert.ok(failed, `${state.kind} is listed`);
    assert.equal(inboxState(failed.signals, NOW).shelf, "needs_you");
    const status = inboxRowStatus(failed, "needs_you", NOW);
    assert.deepEqual([status.label, status.tone], ["Failed", "danger"]);
    assert.equal(inboxRowDescription(failed, status), "The last run failed");
    // Its next run clears it; there is nothing to acknowledge.
    assert.equal(inboxRowAction(failed, "needs_you", status, false), null);
    // Open, it stays listed but reads as seen.
    const [open] = rowsFor(state, "b1").listed;
    assert.ok(open);
    assert.notEqual(inboxState(open.signals, NOW).shelf, "needs_you");
  }
  // Running again, or idle and read, it drops out.
  assert.equal(rowsFor({ kind: "running" }).listed.length, 0);
  assert.equal(rowsFor({ kind: "idle" }).listed.length, 0);
});

test("the open Bot stays listed while it is open, never as unread, and its key can't collide with a chat's", () => {
  const [open] = botEntries([{ id: "b1", lastReplyAt: NOW - MINUTE }], { openBotId: "b1" });
  assert.ok(open);
  assert.equal(open.signals.isOpen, true);
  assert.equal(open.signals.unread, false);
  assert.equal(inboxState(open.signals, NOW).shelf, "earlier");
  assert.notEqual(botInboxKey("b1"), projectOrderKey("local", "b1"));
});

test("a revision-50 host's own triage and run times place its rows when nothing here overrides them", () => {
  const rows: RemoteSidebarRows[] = [
    {
      projects: [],
      chats: [
        {
          key: projectOrderKey("studio", "pinned"),
          chatId: "pinned",
          hostId: "studio",
          hostLabel: "Studio",
          projectKey: "x",
          title: "Pinned",
          rowState: "idle",
          unread: false,
          lastRunFailed: false,
          stale: false,
          createdAt: NOW - HOUR,
          triage: { revision: 3, updatedAt: NOW, pinnedAt: NOW - MINUTE },
        },
        {
          key: projectOrderKey("studio", "asks"),
          chatId: "asks",
          hostId: "studio",
          hostLabel: "Studio",
          projectKey: "x",
          title: "Asks",
          rowState: "needs_approval",
          unread: false,
          lastRunFailed: false,
          stale: false,
          createdAt: NOW - HOUR,
          lastActivityAt: NOW - MINUTE,
          attentionSince: NOW - 7 * MINUTE,
          attentionSummary: "npm publish",
        },
        {
          key: projectOrderKey("studio", "busy"),
          chatId: "busy",
          hostId: "studio",
          hostLabel: "Studio",
          projectKey: "x",
          title: "Busy",
          rowState: "working",
          unread: false,
          lastRunFailed: false,
          stale: false,
          createdAt: NOW - HOUR,
          runStartedAt: NOW - 2 * HOUR,
        },
      ] as never,
    },
  ];
  const hosts = [
    { id: "studio", label: "Studio", availability: "online" },
  ] as unknown as SidebarHost[];
  const byTitle = new Map(remoteInboxEntries(rows, hosts).map((item) => [item.title, item]));
  assert.equal(inboxState(byTitle.get("Pinned")!.signals, NOW).shelf, "pinned");
  const asks = byTitle.get("Asks")!;
  const status = inboxRowStatus(asks, "needs_you", NOW);
  assert.equal(
    status.wait,
    "7m",
    "the wait counts from when the ask was raised, not the last activity",
  );
  assert.equal(inboxRowDescription(asks, status), "Approve: npm publish. On Studio, waiting 7m");
  assert.equal(inboxRowStatus(byTitle.get("Busy")!, "working", NOW).label, "Working 2h");
});

function remoteBotFeed(hostId: string, bots: PeerFeedRow[], stale = false): PeerHostFeedSnapshot {
  return { hostId, epoch: "e1", sequence: 1, stale, summaries: [], workspaces: [], bots, runs: [] };
}

test("a paired host's Bot is listed while it needs you, has failed or is open, and offers no row action", () => {
  const hosts = [
    { id: "studio", label: "Studio", availability: "online" },
    { id: "old", label: "Old", availability: "blocked" },
  ] as unknown as SidebarHost[];
  const feeds = new Map([
    [
      "studio",
      remoteBotFeed("studio", [
        {
          id: "asks",
          name: "Planner",
          needsYou: true,
          sessionState: "running",
          lastReplyAt: new Date(NOW - 5 * MINUTE).toISOString(),
          avatar: { semantic: "not an avatar" },
        },
        { id: "broke", name: " ", failed: true, updatedAt: new Date(NOW - 3 * HOUR).toISOString() },
        { id: "quiet", name: "Quiet", lastReplyAt: new Date(NOW - MINUTE).toISOString() },
        { id: "open", name: "Open" },
      ]),
    ],
    ["old", remoteBotFeed("old", [{ id: "hidden", name: "Hidden", needsYou: true }])],
  ]);
  const { listed, unlisted } = remoteBotInboxRows({ hosts, feeds, openKey: "studio/open" });
  assert.deepEqual(
    listed.map((item) => item.key),
    ["asks", "broke", "open"].map((id) => remoteBotInboxKey("studio", id)),
  );
  assert.deepEqual(
    unlisted.map((item) => item.title),
    ["Quiet"],
    "a reply alone never lists a remote Bot",
  );
  const [asks, broke, open] = listed;

  const asksStatus = inboxRowStatus(asks!, "needs_you", NOW);
  assert.deepEqual(
    [asksStatus.label, asksStatus.needsYou, asksStatus.wait],
    ["Needs you", "needs_you", "5m"],
  );
  assert.equal(inboxRowDescription(asks!, asksStatus), "Waiting for you on Studio");
  assert.equal(asks!.source.kind === "remoteBot" && asks!.source.working, true);
  assert.equal(
    asks!.source.kind === "remoteBot" && "avatar" in asks!.source,
    false,
    "a malformed avatar is left out",
  );

  assert.equal(broke!.title, "Untitled Bot");
  assert.equal(inboxState(broke!.signals, NOW).shelf, "needs_you");
  const brokeStatus = inboxRowStatus(broke!, "needs_you", NOW);
  assert.deepEqual([brokeStatus.label, brokeStatus.tone], ["Failed", "danger"]);
  assert.equal(inboxRowDescription(broke!, brokeStatus), "The last run failed on Studio");

  assert.equal(open!.signals.isOpen, true);
  for (const item of listed) {
    for (const section of ["needs_you", "updates", "earlier"] as const) {
      assert.equal(
        inboxRowAction(item!, section, inboxRowStatus(item!, section, NOW), true),
        null,
        `${item!.title} ${section}`,
      );
    }
  }
  // A Bot's key never collides with a chat of the same id on that host.
  assert.notEqual(remoteBotInboxKey("studio", "asks"), projectOrderKey("studio", "asks"));
});

test("an offline or stale host's Bot stays listed but never reads as working, and an older host's Bots stay out", () => {
  const waiting: PeerFeedRow = {
    id: "asks",
    name: "Planner",
    needsYou: true,
    sessionState: "running",
  };
  const offline = remoteBotInboxRows({
    hosts: [{ id: "studio", label: "Studio", availability: "offline" }] as unknown as SidebarHost[],
    feeds: new Map([["studio", remoteBotFeed("studio", [waiting])]]),
    openKey: null,
  }).listed[0]!;
  assert.equal(offline.signals.hostOnline, false);
  assert.equal(offline.source.kind === "remoteBot" && offline.source.working, false);
  assert.equal(
    inboxRowDescription(offline, inboxRowStatus(offline, "needs_you", NOW)),
    "Waiting for you on Studio. Studio is offline",
  );
  const stale = remoteBotInboxRows({
    hosts: [{ id: "studio", label: "Studio", availability: "online" }] as unknown as SidebarHost[],
    feeds: new Map([["studio", remoteBotFeed("studio", [waiting], true)]]),
    openKey: null,
  }).listed[0]!;
  assert.equal(stale.signals.hostOnline, false);

  const older = remoteBotInboxRows({
    hosts: [{ id: "studio", label: "Studio", availability: "online" }] as unknown as SidebarHost[],
    feeds: new Map([
      ["studio", remoteBotFeed("studio", [{ id: "b", name: "B", sessionState: "running" }])],
    ]),
    openKey: null,
  });
  assert.deepEqual([older.listed.length, older.unlisted.length], [0, 1]);
  // A feed filed under the wrong host is ignored.
  const crossed = remoteBotInboxRows({
    hosts: [{ id: "studio", label: "Studio", availability: "online" }] as unknown as SidebarHost[],
    feeds: new Map([["studio", remoteBotFeed("laptop", [waiting])]]),
    openKey: null,
  });
  assert.deepEqual([crossed.listed.length, crossed.unlisted.length], [0, 0]);
});
