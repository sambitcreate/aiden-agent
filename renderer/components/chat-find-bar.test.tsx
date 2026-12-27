import { installBotTestIpc } from "../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import * as React from "react";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { QueryClientProvider } from "@tanstack/react-query";
import { ChatFindBar, useChatFind } from "./chat-find-bar";
import { TurnDeck } from "./turn-deck";
import { ScrollArea } from "./ui";
import {
  advanceTurnDeckLiveGrouping,
  buildTurnCards,
  buildTurnCardsWithLiveGrouping,
  createInitialTurnDeckLiveGrouping,
  type TurnDeckLiveGroupingState,
} from "../lib/turn-deck";
import { LiveTurnStore } from "../lib/live-turn-store";
import { jumpToLocalWindowMessage } from "../lib/chat-window-paging";
import { queryKeys } from "../lib/queries";
import type { Chat, ChatMessage } from "../lib/types";
import { chatFindStatus, findChatMatches } from "../lib/chat-find";
import { CommandSystemProvider, useCommandSystem } from "../lib/command-system";
import type { CommandId } from "../shared/keybindings";
import { createTestQueryClient } from "../lib/test-harness";

afterEach(cleanup);

function Conversation({ extra = [] as string[], onClose = () => {} }) {
  return (
    <ScrollArea focusRegion="chat" overlay={<ChatFindBar request={1} onClose={onClose} />}>
      <p>The release ships on Friday.</p>
      <p>
        Friday works, but <strong>release</strong> notes come first.
      </p>
      <p aria-hidden="true">release (hidden copy)</p>
      {extra.map((line) => (
        <p key={line}>{line}</p>
      ))}
    </ScrollArea>
  );
}

const status = () => screen.getByRole("status").textContent;
const search = () => screen.getByRole("searchbox", { name: "Find in chat" });

test("matches ignore case and skip text a reader can't see", () => {
  const root = document.createElement("div");
  root.innerHTML =
    "<p>Release notes</p><p hidden>release</p><p aria-hidden='true'>release</p><p>pre-RELEASE build, release day</p>";
  const matches = findChatMatches(root, "release");
  assert.deepEqual(
    matches.map((range) => range.toString()),
    ["Release", "RELEASE", "release"],
  );
  assert.equal(findChatMatches(root, "   ").length, 0, "spaces alone find nothing");
  // Lowercasing İ adds a combining dot; matches still cover the original text.
  const dotted = document.createElement("div");
  dotted.textContent = "İx and İ";
  assert.deepEqual(findChatMatches(dotted, "x").map(String), ["x"]);
  assert.deepEqual(findChatMatches(dotted, "İ").map(String), ["İ", "İ"]);
  // A capital sigma lowercases by context (ς at a word's end), so the same word
  // must still match in a node with other text, whichever sigma is typed.
  const greek = document.createElement("div");
  greek.textContent = "İ ΟΣ";
  assert.deepEqual(findChatMatches(greek, "ΟΣ").map(String), ["ΟΣ"]);
  assert.deepEqual(findChatMatches(greek, "ος").map(String), ["ΟΣ"]);
  assert.equal(findChatMatches(root, "release", 2).length, 2, "stops at the limit");
});

test("the count reads plainly, and says when it stopped counting", () => {
  assert.equal(chatFindStatus(0, 0), "No matches");
  assert.equal(chatFindStatus(12, 2), "3 of 12");
  assert.equal(chatFindStatus(1000, 0, 1000), "1 of 1,000+");
});

test("⌘F's bar takes focus, counts matches in the conversation, and ↩ / ⇧↩ step through them", async () => {
  render(<Conversation />);
  assert.equal(document.activeElement, search());
  fireEvent.change(search(), { target: { value: "release" } });
  await waitFor(() => assert.equal(status(), "1 of 2"));
  fireEvent.keyDown(search(), { key: "Enter" });
  assert.equal(status(), "2 of 2");
  fireEvent.keyDown(search(), { key: "Enter" });
  assert.equal(status(), "1 of 2", "wraps around");
  fireEvent.keyDown(search(), { key: "Enter", shiftKey: true });
  assert.equal(status(), "2 of 2");
  fireEvent.click(screen.getByRole("button", { name: "Next match" }));
  assert.equal(status(), "1 of 2");
  fireEvent.change(search(), { target: { value: "tuesday" } });
  await waitFor(() => assert.equal(status(), "No matches"));
  assert.equal(screen.getByRole("button", { name: "Next match" }).hasAttribute("disabled"), true);
});

test("a reply that arrives while the bar is open is counted too", async () => {
  const { rerender } = render(<Conversation />);
  fireEvent.change(search(), { target: { value: "friday" } });
  await waitFor(() => assert.equal(status(), "1 of 2"));
  rerender(<Conversation extra={["See you Friday."]} />);
  await waitFor(() => assert.equal(status(), "1 of 3"));
});

test("a reply that keeps streaming faster than the refresh delay is still counted as it grows", async () => {
  const lines: string[] = [];
  const { rerender } = render(<Conversation />);
  fireEvent.change(search(), { target: { value: "friday" } });
  await waitFor(() => assert.equal(status(), "1 of 2"));
  // A new matching line every 25 ms; the bar must catch up before the stream stops.
  let counted = false;
  for (let line = 0; line < 20 && !counted; line += 1) {
    lines.push(`Friday line ${line}`);
    rerender(<Conversation extra={[...lines]} />);
    await act(() => new Promise((resolve) => setTimeout(resolve, 25)));
    counted = status() !== "1 of 2";
  }
  assert.ok(counted, "the count moved while the reply was still streaming");
});

test("Esc closes the bar and gives focus back to what had it", async () => {
  let closed = 0;
  function Host() {
    const [open, setOpen] = React.useState(false);
    return (
      <>
        <textarea aria-label="Message" />
        <button type="button" onClick={() => setOpen(true)}>
          Find
        </button>
        {open ? (
          <ScrollArea
            overlay={
              <ChatFindBar
                request={1}
                onClose={() => {
                  closed += 1;
                  setOpen(false);
                }}
              />
            }
          >
            <p>Hello</p>
          </ScrollArea>
        ) : null}
      </>
    );
  }
  render(<Host />);
  const message = screen.getByRole("textbox", { name: "Message" });
  message.focus();
  // As ⌘F from the message box: the bar opens while the message box has focus.
  act(() => {
    screen.getByRole("button", { name: "Find" }).click();
    message.focus();
  });
  await waitFor(() => assert.equal(document.activeElement, search()));
  // Giving focus back must not scroll the transcript away from where the person was reading.
  const focusOptions: (FocusOptions | undefined)[] = [];
  const focus = message.focus.bind(message);
  message.focus = (options?: FocusOptions) => {
    focusOptions.push(options);
    focus(options);
  };
  fireEvent.keyDown(search(), { key: "Escape" });
  assert.equal(closed, 1);
  assert.equal(screen.queryByRole("search"), null);
  assert.equal(document.activeElement, message);
  assert.deepEqual(focusOptions, [{ preventScroll: true }]);
  message.focus = focus;

  // From one of the bar's buttons too.
  act(() => {
    screen.getByRole("button", { name: "Find" }).click();
    message.focus();
  });
  await waitFor(() => assert.equal(document.activeElement, search()));
  const close = screen.getByRole("button", { name: "Close find" });
  close.focus();
  fireEvent.keyDown(close, { key: "Escape" });
  assert.equal(closed, 2);
  assert.equal(screen.queryByRole("search"), null);
  assert.equal(document.activeElement, message);
});

test("⌘F's bar closes on leaving the chat and stays closed on coming back", async () => {
  installBotTestIpc({
    "settings:get": () => null,
    "app:renderer-ready": () => null,
    "shortcut:get": () => null,
  });
  const queryClient = createTestQueryClient();
  let run: (commandId: CommandId) => boolean = () => false;
  function Pane({ chatId }: { chatId: string }) {
    run = useCommandSystem().execute;
    const findBar = useChatFind(chatId);
    return (
      <ScrollArea overlay={findBar}>
        <p>Chat {chatId}</p>
      </ScrollArea>
    );
  }
  // One pane that stays mounted while the chat changes, as in the app.
  const app = (chatId: string) => (
    <QueryClientProvider client={queryClient}>
      <CommandSystemProvider>
        <Pane chatId={chatId} />
      </CommandSystemProvider>
    </QueryClientProvider>
  );
  try {
    const { rerender } = render(app("a"));
    act(() => void run("chat.find"));
    await waitFor(() => assert.ok(screen.getByRole("search")));
    rerender(app("b"));
    assert.ok(!screen.queryByRole("search"), "another chat has no bar");
    rerender(app("a"));
    await act(() => new Promise((resolve) => setTimeout(resolve, 0)));
    assert.ok(!screen.queryByRole("search"), "coming back doesn't reopen it");
    act(() => void run("chat.find"));
    await waitFor(() => assert.ok(screen.getByRole("search"), "⌘F still opens it"));
  } finally {
    cleanup();
    queryClient.clear();
  }
});

test("⌘F in TurnDeck mode waits for the target card to mount before revealing and skips peek/rail chrome", async () => {
  const messages: ChatMessage[] = [
    { id: "u1", role: "user", content: "needle in first turn", createdAt: 1 },
    { id: "a1", role: "assistant", content: "first reply", createdAt: 2 },
    { id: "u2", role: "user", content: "second turn prompt", createdAt: 3 },
    { id: "a2", role: "assistant", content: "needle in second turn", createdAt: 4 },
  ];

  function TurnDeckFindHarness() {
    const [jump, setJump] = React.useState<{ chatId: string; index: number; nonce: number } | null>(
      null,
    );
    const adapter = React.useMemo(
      () => ({
        getCards: () => buildTurnCards(messages),
        onSelectTurnIndex: (index: number) =>
          setJump((curr) => ({ chatId: "chat-find-deck", index, nonce: (curr?.nonce ?? 0) + 1 })),
      }),
      [],
    );
    return (
      <ScrollArea
        lockViewport
        focusRegion="chat"
        overlay={<ChatFindBar request={1} onClose={() => undefined} turnDeck={adapter} />}
      >
        <TurnDeck
          chatId="chat-find-deck"
          messages={messages}
          jumpToTurn={jump}
          subagentsEnabled={false}
          onOpenSubagent={() => undefined}
        />
      </ScrollArea>
    );
  }

  render(<TurnDeckFindHarness />);
  const deck = document.querySelector("[data-turn-deck]") as HTMLElement;
  const barStatus = () => within(screen.getByRole("search")).getByRole("status").textContent;
  assert.equal(deck.dataset.activeTurnIndex, "1");

  // Searching "needle" finds both turns (not inflated by the previous-turn peek text!) and jumps to turn 0.
  fireEvent.change(search(), { target: { value: "needle" } });
  await waitFor(() => {
    assert.equal(barStatus(), "1 of 2");
    assert.equal(deck.dataset.activeTurnIndex, "0");
  });

  // Pressing Enter steps cleanly to turn 1.
  fireEvent.keyDown(search(), { key: "Enter" });
  await waitFor(() => {
    assert.equal(barStatus(), "2 of 2");
    assert.equal(deck.dataset.activeTurnIndex, "1");
  });
});

test("⌘F in TurnDeck mode shares live steering grouping so steered prompts match the mounted card index", async () => {
  const store = new LiveTurnStore();
  store.update({
    streamingText: "Updating chart colors",
    isStartingGeneration: false,
    persistedHandoffMessageId: null,
  });
  const initialMessages: ChatMessage[] = [
    { id: "u1", role: "user", content: "Build the chart", createdAt: 1 },
  ];
  const steeredMessages: ChatMessage[] = [
    ...initialMessages,
    { id: "u2", role: "user", content: "Steered needle blue bars", createdAt: 2 },
  ];

  function SteeredTurnDeckFindHarness({ messages }: { messages: ChatMessage[] }) {
    const liveGroupingRef = React.useRef<TurnDeckLiveGroupingState | null>(null);
    const [jump, setJump] = React.useState<{ chatId: string; index: number; nonce: number } | null>(
      null,
    );
    const adapter = React.useMemo(
      () => ({
        getCards: () => {
          const grouping = advanceTurnDeckLiveGrouping(
            liveGroupingRef.current ?? createInitialTurnDeckLiveGrouping("chat-steer"),
            {
              chatId: "chat-steer",
              messages,
              liveActive: true,
              handoffMessageId: null,
            },
          );
          return buildTurnCardsWithLiveGrouping(messages, grouping, {
            liveActive: true,
            handoffMessageId: null,
            liveSearch: { content: store.getSnapshot().streamingText ?? "" },
          });
        },
        onSelectTurnIndex: (index: number) =>
          setJump((curr) => ({ chatId: "chat-steer", index, nonce: (curr?.nonce ?? 0) + 1 })),
      }),
      [messages],
    );
    return (
      <ScrollArea
        lockViewport
        focusRegion="chat"
        overlay={<ChatFindBar request={1} onClose={() => undefined} turnDeck={adapter} />}
      >
        <TurnDeck
          chatId="chat-steer"
          messages={messages}
          liveTurnStore={store}
          liveGroupingRef={liveGroupingRef}
          jumpToTurn={jump}
          subagentsEnabled={false}
          onOpenSubagent={() => undefined}
        />
      </ScrollArea>
    );
  }

  const { rerender } = render(<SteeredTurnDeckFindHarness messages={initialMessages} />);
  rerender(<SteeredTurnDeckFindHarness messages={steeredMessages} />);
  const deck = document.querySelector("[data-turn-deck]") as HTMLElement;
  const barStatus = () => within(screen.getByRole("search")).getByRole("status").textContent;
  assert.equal(deck.dataset.activeTurnIndex, "0");

  fireEvent.change(search(), { target: { value: "Steered needle" } });
  await waitFor(() => {
    assert.equal(barStatus(), "1 of 1");
    assert.equal(deck.dataset.activeTurnIndex, "0");
    assert.ok(findChatMatches(deck, "Steered needle").length === 1);
  });
});

test("⌘F in TurnDeck mode reconciles phantom index hits against mounted DOM ranges", async () => {
  const messages: ChatMessage[] = [
    { id: "u1", role: "user", content: "First turn without visible match", createdAt: 1 },
    { id: "a1", role: "assistant", content: "Clean reply", createdAt: 2 },
    { id: "u2", role: "user", content: "Second turn with phantom-needle visible", createdAt: 3 },
    { id: "a2", role: "assistant", content: "Second reply", createdAt: 4 },
  ];

  function ReconcileTurnDeckFindHarness() {
    const [jump, setJump] = React.useState<{ chatId: string; index: number; nonce: number } | null>(
      null,
    );
    const adapter = React.useMemo(
      () => ({
        // Inject a synthetic title match on card 0 that is not rendered in the DOM,
        // plus a real visible match on card 1.
        getCards: () => {
          const cards = buildTurnCards(messages);
          cards[0] = {
            ...cards[0]!,
            assistantMessage: {
              ...cards[0]!.assistantMessage!,
              uiVisuals: [
                {
                  version: 1,
                  kind: "ui",
                  catalogVersion: 1,
                  id: "v-phantom",
                  title: "phantom-needle",
                  tree: { k: "root", t: "Stack" },
                  fallbackText: "phantom-needle",
                },
              ],
            },
          };
          return cards;
        },
        onSelectTurnIndex: (index: number) =>
          setJump((curr) => ({ chatId: "chat-reconcile", index, nonce: (curr?.nonce ?? 0) + 1 })),
      }),
      [],
    );
    return (
      <ScrollArea
        lockViewport
        focusRegion="chat"
        overlay={<ChatFindBar request={1} onClose={() => undefined} turnDeck={adapter} />}
      >
        <TurnDeck
          chatId="chat-reconcile"
          messages={messages}
          jumpToTurn={jump}
          subagentsEnabled={false}
          onOpenSubagent={() => undefined}
        />
      </ScrollArea>
    );
  }

  render(<ReconcileTurnDeckFindHarness />);
  const deck = document.querySelector("[data-turn-deck]") as HTMLElement;
  const barStatus = () => within(screen.getByRole("search")).getByRole("status").textContent;

  fireEvent.change(search(), { target: { value: "phantom-needle" } });
  await waitFor(() => {
    assert.equal(barStatus(), "1 of 1");
    assert.equal(deck.dataset.activeTurnIndex, "1");
    assert.equal(findChatMatches(deck, "phantom-needle").length, 1);
  });
});

test("ChatFindBar with localSearch queries main, jumps to unloaded older turns, and does not dispatch flush event", async () => {
  installBotTestIpc({
    "settings:get": () => null,
    "app:renderer-ready": () => null,
    "shortcut:get": () => null,
  });
  const queryClient = createTestQueryClient();
  let flushEvents = 0;
  const jumpedIds: string[] = [];

  const olderTurn = { id: "msg-5", text: "Ancient needle from turn 5" };
  const newerTurn = { id: "msg-995", text: "Recent needle from turn 995" };

  function WindowedFindHost() {
    const [visible, setVisible] = React.useState([newerTurn]);
    const localSearch = React.useMemo(
      () => ({
        search: async (q: string) => {
          if (q.toLowerCase() !== "needle") {
            return { totalMatches: 0, truncated: false, matches: [] };
          }
          return {
            totalMatches: 2,
            truncated: false,
            matches: [
              { messageId: "msg-5", messageIndex: 5, matchIndexInMessage: 0 },
              { messageId: "msg-995", messageIndex: 995, matchIndexInMessage: 0 },
            ],
          };
        },
        onJumpToMessage: async (messageId: string) => {
          jumpedIds.push(messageId);
          if (messageId === "msg-5") setVisible([olderTurn]);
          else if (messageId === "msg-995") setVisible([newerTurn]);
        },
      }),
      [],
    );
    return (
      <ScrollArea
        overlay={<ChatFindBar request={1} onClose={() => undefined} localSearch={localSearch} />}
      >
        <div
          ref={(node) => {
            if (!node) return;
            const scrollerContent = node.closest("[data-scroll-content]");
            if (scrollerContent) {
              scrollerContent.addEventListener("aiden:transcript-flush", () => {
                flushEvents += 1;
              });
            }
          }}
        >
          {visible.map((item) => (
            <div key={item.id} data-message-id={item.id}>
              <p>{item.text}</p>
            </div>
          ))}
        </div>
      </ScrollArea>
    );
  }

  try {
    render(
      <QueryClientProvider client={queryClient}>
        <CommandSystemProvider>
          <WindowedFindHost />
        </CommandSystemProvider>
      </QueryClientProvider>,
    );
    const searchbox = await screen.findByRole("searchbox", { name: "Find in chat" });
    assert.equal(flushEvents, 0, "localSearch does not dispatch CHAT_TRANSCRIPT_FLUSH_EVENT");

    fireEvent.change(searchbox, { target: { value: "needle" } });
    await waitFor(() => {
      assert.equal(screen.getByRole("status").textContent, "1 of 2");
      assert.ok(screen.getByText("Ancient needle from turn 5"));
    });
    assert.deepEqual(jumpedIds, ["msg-5"]);

    fireEvent.keyDown(searchbox, { key: "Enter" });
    await waitFor(() => {
      assert.equal(screen.getByRole("status").textContent, "2 of 2");
      assert.ok(screen.getByText("Recent needle from turn 995"));
    });
    assert.deepEqual(jumpedIds, ["msg-5", "msg-995"]);
  } finally {
    cleanup();
    queryClient.clear();
  }
});

test("ChatFindBar debounces rapid keystrokes in localSearch and reconciles mounted DOM match counts", async () => {
  installBotTestIpc({
    "settings:get": () => null,
    "app:renderer-ready": () => null,
    "shortcut:get": () => null,
  });
  const queryClient = createTestQueryClient();
  const searchQueries: string[] = [];

  const localSearch = {
    search: async (q: string) => {
      searchQueries.push(q);
      // Deliberately return 3 matches for mounted msg-1 even though DOM only renders 1 visible match.
      return {
        totalMatches: 3,
        truncated: false,
        matches: [
          { messageId: "msg-1", messageIndex: 0, matchIndexInMessage: 0 },
          { messageId: "msg-1", messageIndex: 0, matchIndexInMessage: 1 },
          { messageId: "msg-1", messageIndex: 0, matchIndexInMessage: 2 },
        ],
      };
    },
    onJumpToMessage: async () => undefined,
  };

  try {
    render(
      <QueryClientProvider client={queryClient}>
        <CommandSystemProvider>
          <ScrollArea
            overlay={
              <ChatFindBar request={1} onClose={() => undefined} localSearch={localSearch} />
            }
          >
            <div data-message-id="msg-1">
              <p>Only one needle is visible in the DOM.</p>
            </div>
          </ScrollArea>
        </CommandSystemProvider>
      </QueryClientProvider>,
    );

    const searchbox = await screen.findByRole("searchbox", { name: "Find in chat" });
    fireEvent.change(searchbox, { target: { value: "n" } });
    fireEvent.change(searchbox, { target: { value: "ne" } });
    fireEvent.change(searchbox, { target: { value: "nee" } });
    fireEvent.change(searchbox, { target: { value: "need" } });
    fireEvent.change(searchbox, { target: { value: "needle" } });

    await waitFor(() => {
      assert.equal(screen.getByRole("status").textContent, "1 of 1");
    });
    assert.deepEqual(
      searchQueries,
      ["needle"],
      "rapid typing debounces to a single main-process search IPC",
    );
  } finally {
    cleanup();
    queryClient.clear();
  }
});

test("ChatFindBar ignores stale remoteMatches during debounce and gates in-flight jumps by search sequence", async () => {
  installBotTestIpc({
    "settings:get": () => null,
    "app:renderer-ready": () => null,
    "shortcut:get": () => null,
  });
  const queryClient = createTestQueryClient();
  const jumpedIds: string[] = [];
  const resolveAlphaJump: { current: (() => void) | null } = { current: null };

  const localSearch = {
    search: async (q: string) => {
      if (q === "alpha") {
        return {
          totalMatches: 2,
          truncated: false,
          matches: [
            { messageId: "msg-a1", messageIndex: 1, matchIndexInMessage: 0 },
            { messageId: "msg-a2", messageIndex: 2, matchIndexInMessage: 0 },
          ],
        };
      }
      if (q === "beta") {
        return {
          totalMatches: 1,
          truncated: false,
          matches: [{ messageId: "msg-b1", messageIndex: 10, matchIndexInMessage: 0 }],
        };
      }
      return { totalMatches: 0, truncated: false, matches: [] };
    },
    onJumpToMessage: async (messageId: string) => {
      jumpedIds.push(messageId);
      if (messageId === "msg-a1") {
        await new Promise<void>((resolve) => {
          resolveAlphaJump.current = resolve;
        });
      }
    },
  };

  try {
    render(
      <QueryClientProvider client={queryClient}>
        <CommandSystemProvider>
          <ScrollArea
            overlay={
              <ChatFindBar request={1} onClose={() => undefined} localSearch={localSearch} />
            }
          >
            <div data-message-id="msg-b1">
              <p>Visible beta turn</p>
            </div>
          </ScrollArea>
        </CommandSystemProvider>
      </QueryClientProvider>,
    );

    const searchbox = await screen.findByRole("searchbox", { name: "Find in chat" });
    fireEvent.change(searchbox, { target: { value: "alpha" } });
    await waitFor(() => {
      assert.deepEqual(jumpedIds, ["msg-a1"]);
    });

    // Change query to "beta" and press Enter immediately during the 120ms debounce window:
    // must NOT index alpha's stale remoteMatches[1] (msg-a2).
    fireEvent.change(searchbox, { target: { value: "beta" } });
    fireEvent.keyDown(searchbox, { key: "Enter" });
    assert.deepEqual(
      jumpedIds,
      ["msg-a1"],
      "pressing Enter during debounce never navigates stale previous-query matches",
    );

    // Resolving the superseded alpha jump must not clobber the newer beta search.
    resolveAlphaJump.current?.();
    await waitFor(() => {
      assert.equal(screen.getByRole("status").textContent, "1 of 1");
    });
    assert.deepEqual(jumpedIds, ["msg-a1"]);
  } finally {
    cleanup();
    queryClient.clear();
  }
});

test("ChatFindBar with localSearch jumps to an unloaded older turn in TurnDeck via messageId", async () => {
  installBotTestIpc({
    "settings:get": () => null,
    "app:renderer-ready": () => null,
    "shortcut:get": () => null,
  });
  const queryClient = createTestQueryClient();
  const olderPage: ChatMessage[] = [
    { id: "u-old", role: "user", content: "Archived needle question", createdAt: 1 },
    { id: "a-old", role: "assistant", content: "Archived reply", createdAt: 2 },
  ];
  const newerPage: ChatMessage[] = [
    { id: "u-new", role: "user", content: "Recent question", createdAt: 10 },
    { id: "a-new", role: "assistant", content: "Recent reply", createdAt: 11 },
  ];

  function PagedTurnDeckFindHost() {
    const [messages, setMessages] = React.useState<ChatMessage[]>(newerPage);
    const [jump, setJump] = React.useState<{
      chatId: string;
      messageId?: string;
      nonce: number;
    } | null>(null);
    const localSearch = React.useMemo(
      () => ({
        search: async (q: string) =>
          q === "needle"
            ? {
                totalMatches: 1,
                truncated: false,
                matches: [{ messageId: "u-old", messageIndex: 0, matchIndexInMessage: 0 }],
              }
            : { totalMatches: 0, truncated: false, matches: [] },
        onJumpToMessage: async (messageId: string) => {
          if (messageId === "u-old") setMessages(olderPage);
          setJump((curr) => ({
            chatId: "chat-paged-find",
            messageId,
            nonce: (curr?.nonce ?? 0) + 1,
          }));
        },
      }),
      [],
    );
    return (
      <ScrollArea
        lockViewport
        focusRegion="chat"
        overlay={<ChatFindBar request={1} onClose={() => undefined} localSearch={localSearch} />}
      >
        <TurnDeck
          chatId="chat-paged-find"
          messages={messages}
          hasOlder={messages === newerPage}
          hasNewer={messages === olderPage}
          jumpToTurn={jump}
          subagentsEnabled={false}
          onOpenSubagent={() => undefined}
        />
      </ScrollArea>
    );
  }

  try {
    render(
      <QueryClientProvider client={queryClient}>
        <CommandSystemProvider>
          <PagedTurnDeckFindHost />
        </CommandSystemProvider>
      </QueryClientProvider>,
    );
    const searchbox = await screen.findByRole("searchbox", { name: "Find in chat" });
    fireEvent.change(searchbox, { target: { value: "needle" } });
    await waitFor(() => {
      assert.equal(within(screen.getByRole("search")).getByRole("status").textContent, "1 of 1");
      assert.ok(screen.getByText("Archived needle question"));
    });
    const deck = document.querySelector("[data-turn-deck]") as HTMLElement;
    assert.equal(findChatMatches(deck, "needle").length, 1);
  } finally {
    cleanup();
    queryClient.clear();
  }
});

test("jumpToLocalWindowMessage reports false for superseded or cross-chat responses and supersedes in-flight jumps on fast path", async () => {
  const pendingResolvers = new Map<string, (chat: Chat) => void>();
  installBotTestIpc({
    "chats:getWindow": (chatId: unknown, options: unknown) => {
      const id = String(chatId);
      const around = (options as { around?: string })?.around ?? "";
      return new Promise((resolve) => {
        pendingResolvers.set(`${id}:${around}`, (chat) =>
          resolve({
            chat,
            hasOlder: false,
            hasNewer: false,
            totalMessageCount: chat.messages.length,
            windowStartIndex: 0,
            revision: `${chat.updatedAt}:${chat.messages.length}`,
            cursorFound: true,
            imageArtifactRecoveryPending: false,
            imageArtifactRecoveryUnavailable: false,
            reconciliation: null,
          }),
        );
      });
    },
  });
  const qc = createTestQueryClient();
  const baseChat = (id: string, msgId: string): Chat => ({
    id,
    title: id,
    workspaceId: "ws-1",
    createdAt: 1,
    updatedAt: 1,
    messages: [{ id: msgId, role: "user", content: msgId, createdAt: 1 }],
  });
  qc.setQueryData(queryKeys.chat("chat-1"), baseChat("chat-1", "m-current"));
  const ctx = {
    qc,
    chatIdRef: { current: "chat-1" },
    windowLoadInFlightRef: { current: null as string | null },
    windowEpochRef: { current: 0 },
    windowRequestSeqRef: { current: 0 },
  };

  // Start an async jump to m-old, then supersede it with a fast-path jump to m-current.
  const staleJump = jumpToLocalWindowMessage(ctx, "m-old");
  const fastJumpApplied = await jumpToLocalWindowMessage(ctx, "m-current");
  assert.equal(fastJumpApplied, true);

  pendingResolvers.get("chat-1:m-old")?.(baseChat("chat-1", "m-old"));
  assert.equal(
    await staleJump,
    false,
    "superseded async jump returns false instead of overwriting selection",
  );
  assert.equal(qc.getQueryData<Chat>(queryKeys.chat("chat-1"))?.messages[0]?.id, "m-current");

  // Start another async jump on chat-1, switch to chat-2 before it resolves: must return false.
  const crossChatJump = jumpToLocalWindowMessage(ctx, "m-other");
  ctx.chatIdRef.current = "chat-2";
  ctx.windowEpochRef.current += 1;
  pendingResolvers.get("chat-1:m-other")?.(baseChat("chat-1", "m-other"));
  assert.equal(await crossChatJump, false, "cross-chat jump returns false after chat switch");

  qc.clear();
});
