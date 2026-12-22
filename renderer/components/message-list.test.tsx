import { installBotTestIpc } from "../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import * as React from "react";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { QueryClientProvider } from "@tanstack/react-query";
import { ScrollArea } from "./ui";
import { useChatFind } from "./chat-find-bar";
import { MessageList } from "./message-list";
import { CommandSystemProvider, useCommandSystem } from "../lib/command-system";
import { createTestQueryClient } from "../lib/test-harness";
import type { CommandId } from "../shared/keybindings";
import type { ChatMessage } from "../lib/types";
import type { GenerationTimeline } from "../shared/generation-timeline";

afterEach(() => {
  cleanup();
  document.documentElement.style.cssText = "";
});

function longChat(count: number): ChatMessage[] {
  return Array.from({ length: count }, (_, index) => ({
    id: `msg-${index}`,
    role: index % 2 === 0 ? ("user" as const) : ("assistant" as const),
    content: `Message marker ${index} token-${index}-end`,
    createdAt: index + 1,
  }));
}

test("UserMessageBody shares one ResizeObserver, caches lineHeight by font key, and shares one selectionchange listener", () => {
  installBotTestIpc({});

  const originalResizeObserver = globalThis.ResizeObserver;
  const originalGetComputedStyle = globalThis.getComputedStyle;
  const originalAddEventListener = document.addEventListener.bind(document);
  const originalRemoveEventListener = document.removeEventListener.bind(document);

  let resizeObserverCount = 0;
  let lastObserver: FakeResizeObserver | null = null;
  const recordObserver = (observer: FakeResizeObserver) => {
    lastObserver = observer;
  };
  class FakeResizeObserver {
    readonly observed = new Set<Element>();
    private readonly callback: ResizeObserverCallback;
    constructor(callback: ResizeObserverCallback) {
      resizeObserverCount += 1;
      this.callback = callback;
      recordObserver(this);
    }
    observe(target: Element) {
      this.observed.add(target);
    }
    unobserve(target: Element) {
      this.observed.delete(target);
    }
    disconnect() {
      this.observed.clear();
    }
    trigger(targets: Element[]) {
      const entries = targets.map(
        (target) =>
          ({
            target,
            contentRect: { width: 400, height: 120 },
          }) as unknown as ResizeObserverEntry,
      );
      this.callback(entries, this as unknown as ResizeObserver);
    }
  }

  let computedStyleCalls = 0;
  let currentLineHeight = "20px";
  const fakeGetComputedStyle = ((element: Element) => {
    computedStyleCalls += 1;
    const base = originalGetComputedStyle(element);
    return new Proxy(base, {
      get(target, prop) {
        if (prop === "lineHeight") return currentLineHeight;
        const val = Reflect.get(target, prop);
        return typeof val === "function" ? val.bind(target) : val;
      },
    });
  }) as typeof getComputedStyle;

  // Warm up React's one-time document-level event delegation before counting
  // listeners added by UserMessageBody itself.
  render(<div />);
  cleanup();

  let selectionListenerAdds = 0;
  let selectionListenerRemoves = 0;
  document.addEventListener = ((
    type: string,
    listener: EventListenerOrEventListenerObject,
    options?: boolean | AddEventListenerOptions,
  ) => {
    if (type === "selectionchange") selectionListenerAdds += 1;
    return originalAddEventListener(type, listener, options);
  }) as typeof document.addEventListener;
  document.removeEventListener = ((
    type: string,
    listener: EventListenerOrEventListenerObject,
    options?: boolean | EventListenerOptions,
  ) => {
    if (type === "selectionchange") selectionListenerRemoves += 1;
    return originalRemoveEventListener(type, listener, options);
  }) as typeof document.removeEventListener;

  Object.defineProperty(globalThis, "ResizeObserver", {
    configurable: true,
    writable: true,
    value: FakeResizeObserver,
  });
  Object.defineProperty(globalThis, "getComputedStyle", {
    configurable: true,
    writable: true,
    value: fakeGetComputedStyle,
  });

  try {
    const longPrompt = Array.from({ length: 12 }, (_, i) => `Line ${i}`).join("\n");
    const messages: ChatMessage[] = Array.from({ length: 10 }, (_, i) => ({
      id: `fold-user-${i}`,
      role: "user",
      content: `${longPrompt}\nBubble ${i}`,
      createdAt: i + 1,
    }));

    const view = render(
      <MessageList
        chatId="chat-shared-observers"
        messages={messages}
        streamingText={null}
        streamingReasoning={null}
        timeline={null}
        liveSubagents={[]}
        subagentsEnabled={false}
        onOpenSubagent={() => undefined}
        agentActivity={null}
        error={null}
      />,
    );

    assert.equal(resizeObserverCount, 1, "one shared ResizeObserver for all 10 user bubbles");
    assert.equal(
      selectionListenerAdds,
      1,
      "one shared selectionchange listener for all 10 folded bubbles",
    );
    assert.ok(lastObserver);

    const bodies = [...view.container.querySelectorAll<HTMLElement>(".user-message-fold")];
    assert.equal(bodies.length, 10);
    // Bubbles 0..4 overflow; bubbles 5..9 fit cleanly.
    bodies.forEach((body, idx) => {
      Object.defineProperty(body, "scrollHeight", {
        configurable: true,
        value: idx < 5 ? 400 : 40,
      });
    });

    act(() => {
      lastObserver!.trigger(bodies);
    });
    assert.equal(
      computedStyleCalls,
      1,
      "getComputedStyle measured once and cached across all 10 bubbles",
    );
    assert.equal(bodies[0]!.getAttribute("data-foldable"), "true");
    assert.equal(bodies[5]!.getAttribute("data-foldable"), null);

    // Changing --ui-font-size invalidates the font key and re-measures once.
    currentLineHeight = "24px";
    document.documentElement.style.setProperty("--ui-font-size", "18px");
    act(() => {
      lastObserver!.trigger(bodies.slice(0, 5));
    });
    assert.equal(computedStyleCalls, 2, "re-measures once when font size changes");

    // Selecting text inside folded bubble #2 expands ONLY bubble #2.
    const targetNode = bodies[2]!.querySelector("span, p") ?? bodies[2]!;
    const selection = window.getSelection()!;
    const range = document.createRange();
    range.selectNodeContents(targetNode);
    act(() => {
      selection.removeAllRanges();
      selection.addRange(range);
      document.dispatchEvent(new Event("selectionchange"));
    });
    selection.removeAllRanges();

    assert.equal(bodies[2]!.getAttribute("data-folded"), null, "selected folded bubble expands");
    assert.equal(
      bodies[0]!.getAttribute("data-folded"),
      "true",
      "other folded bubbles stay folded",
    );

    view.unmount();
    assert.equal(selectionListenerRemoves, 1, "shared selectionchange listener removed on unmount");
  } finally {
    Object.defineProperty(globalThis, "ResizeObserver", {
      configurable: true,
      writable: true,
      value: originalResizeObserver,
    });
    Object.defineProperty(globalThis, "getComputedStyle", {
      configurable: true,
      writable: true,
      value: originalGetComputedStyle,
    });
    document.addEventListener = originalAddEventListener;
    document.removeEventListener = originalRemoveEventListener;
  }
});

test("MessageList virtualizes long transcripts with bounded DOM rows, triggers onLoadOlder near top, and anchors scrollTop on prepend", async () => {
  installBotTestIpc({});
  const allMessages = longChat(120);
  const initialWindow = allMessages.slice(60); // 60..119
  let loadOlderCalls = 0;

  const view = render(
    <ScrollArea focusRegion="chat">
      <MessageList
        chatId="chat-virtual-1"
        messages={initialWindow}
        hasOlder
        onLoadOlder={() => {
          loadOlderCalls += 1;
        }}
        streamingText={null}
        streamingReasoning={null}
        timeline={null}
        liveSubagents={[]}
        subagentsEnabled={false}
        onOpenSubagent={() => undefined}
        agentActivity={null}
        error={null}
      />
    </ScrollArea>,
  );

  // Bounded DOM: only the tail viewport + overscan is mounted, not all 60 messages.
  const mountedRows = view.container.querySelectorAll("[data-virtual-message-id]");
  assert.ok(
    mountedRows.length > 0 && mountedRows.length < initialWindow.length,
    `expected bounded virtual rows (< ${initialWindow.length}), got ${mountedRows.length}`,
  );
  assert.ok(screen.getByText(/Message marker 119 token-119-end/u), "newest message is mounted");
  assert.equal(
    screen.queryByText(/Message marker 60 token-60-end/u),
    null,
    "oldest message in window is virtualized out while anchored to bottom",
  );
  assert.ok(view.container.querySelector("[data-virtual-spacer='top']"), "top spacer rendered");

  // Scrolling near the top mounts the oldest loaded rows and triggers onLoadOlder.
  const scroller = view.container.querySelector<HTMLElement>("[data-scroll-top]")!;
  let fakeScrollTop = 100;
  Object.defineProperty(scroller, "clientHeight", {
    configurable: true,
    value: 600,
  });
  Object.defineProperty(scroller, "scrollHeight", {
    configurable: true,
    value: 6000,
  });
  Object.defineProperty(scroller, "scrollTop", {
    configurable: true,
    get: () => fakeScrollTop,
    set: (value: number) => {
      fakeScrollTop = value;
    },
  });

  fireEvent.scroll(scroller);
  assert.ok(screen.getByText(/Message marker 60 token-60-end/u), "scrolling to top mounts row 60");
  assert.equal(loadOlderCalls, 1, "scrolling within top threshold requests older page");

  // Prepending older messages preserves scrollTop by shifting down by prepended height.
  const scrollBeforePrepend = fakeScrollTop;
  view.rerender(
    <ScrollArea focusRegion="chat">
      <MessageList
        chatId="chat-virtual-1"
        messages={allMessages}
        hasOlder={false}
        streamingText={null}
        streamingReasoning={null}
        timeline={null}
        liveSubagents={[]}
        subagentsEnabled={false}
        onOpenSubagent={() => undefined}
        agentActivity={null}
        error={null}
      />
    </ScrollArea>,
  );
  assert.ok(
    fakeScrollTop > scrollBeforePrepend,
    `expected scrollTop (${fakeScrollTop}) to shift down from ${scrollBeforePrepend} on prepend`,
  );
});

test("MessageList handles Home key and ChatFindBar finds/reveals unmounted messages without flushing the full DOM", async () => {
  installBotTestIpc({
    "settings:get": () => null,
    "app:renderer-ready": () => null,
    "shortcut:get": () => null,
  });
  const queryClient = createTestQueryClient();
  const messages = longChat(100);

  let flushEvents = 0;
  const onFlush = () => {
    flushEvents += 1;
  };
  window.addEventListener("aiden:transcript-flush", onFlush);

  try {
    let runCommand: (id: CommandId) => boolean = () => false;
    function FindHost({ chatId }: { chatId: string }) {
      const [revealMessage, setRevealMessage] = React.useState<{
        chatId: string;
        messageId: string;
        request: number;
      } | null>(null);
      const tokenRef = React.useRef(0);
      runCommand = useCommandSystem().execute;
      const findBar = useChatFind(chatId, true, {
        search: async (query) => {
          const needle = query.toLowerCase();
          const matches = messages.flatMap((m, messageIndex) =>
            m.content.toLowerCase().includes(needle)
              ? [{ messageId: m.id, messageIndex, matchIndexInMessage: 0 }]
              : [],
          );
          return {
            matches,
            totalMatches: matches.length,
            truncated: false,
          };
        },
        onJumpToMessage: (messageId) => {
          tokenRef.current += 1;
          setRevealMessage({ chatId, messageId, request: tokenRef.current });
        },
      });
      return (
        <ScrollArea focusRegion="chat" overlay={findBar}>
          <MessageList
            chatId={chatId}
            messages={messages}
            revealMessage={
              revealMessage?.chatId === chatId
                ? {
                    messageId: revealMessage.messageId,
                    request: revealMessage.request,
                  }
                : null
            }
            streamingText={null}
            streamingReasoning={null}
            timeline={null}
            liveSubagents={[]}
            subagentsEnabled={false}
            onOpenSubagent={() => undefined}
            agentActivity={null}
            error={null}
          />
        </ScrollArea>
      );
    }

    const view = render(
      <QueryClientProvider client={queryClient}>
        <CommandSystemProvider>
          <FindHost chatId="chat-find-virtual" />
        </CommandSystemProvider>
      </QueryClientProvider>,
    );

    // Row 0 is initially unmounted because we're virtualized at the bottom.
    assert.equal(screen.queryByText(/Message marker 0 token-0-end/u), null);
    act(() => {
      void runCommand("chat.find");
    });
    const search = await screen.findByRole("searchbox", {
      name: "Find in chat",
    });
    assert.equal(flushEvents, 0, "opening ⌘F does not dispatch a full-DOM flush event");
    assert.equal(
      screen.queryByText(/Message marker 0 token-0-end/u),
      null,
      "opening ⌘F keeps DOM virtualized instead of mounting all 100 rows",
    );

    // Searching for a token in row 0 locates it and reveals row 0 on demand.
    fireEvent.change(search, { target: { value: "token-0-end" } });
    await waitFor(() =>
      assert.equal(
        screen.getAllByRole("status").find((node) => !node.closest("[data-scroll-content]"))
          ?.textContent,
        "1 of 1",
      ),
    );
    await waitFor(() => assert.ok(screen.getByText(/Message marker 0 token-0-end/u)));
    assert.ok(
      view.container.querySelectorAll("[data-virtual-message-id]").length < messages.length,
      "DOM remains virtualized even after revealing a match",
    );

    // Pressing Home jumps to top and mounts row 0.
    view.rerender(
      <QueryClientProvider client={queryClient}>
        <CommandSystemProvider>
          <FindHost chatId="chat-home-virtual" />
        </CommandSystemProvider>
      </QueryClientProvider>,
    );
    assert.equal(screen.queryByText(/Message marker 0 token-0-end/u), null);
    const scrollerHome = view.container.querySelector<HTMLElement>("[data-scroll-top]")!;
    Object.defineProperty(scrollerHome, "scrollTop", {
      configurable: true,
      value: 900,
      writable: true,
    });
    fireEvent.keyDown(scrollerHome, { key: "Home" });
    assert.equal(scrollerHome.scrollTop, 0);
    await waitFor(() => assert.ok(screen.getByText(/Message marker 0 token-0-end/u)));
  } finally {
    window.removeEventListener("aiden:transcript-flush", onFlush);
    cleanup();
    queryClient.clear();
  }
});

test("AssistantResponse caches activityTimelineFragment for unchanged activity groups during streaming", () => {
  installBotTestIpc({});
  document.documentElement.dataset.reduceMotion = "true";
  const firstStep = {
    id: "step-1",
    order: 0,
    kind: "tool" as const,
    toolCallId: "call-1",
    toolName: "read_file",
    label: "Read file",
    status: "completed" as const,
    startedAt: 1,
    updatedAt: 2,
    finishedAt: 2,
    contentOffset: 6,
    target: "notes.md",
  };
  const makeTimeline = (extraSteps: GenerationTimeline["steps"]): GenerationTimeline => ({
    version: 3,
    generationId: "gen-1",
    status: "running",
    startedAt: 1,
    steps: [firstStep, ...extraSteps],
  });

  const view = render(
    <MessageList
      chatId="chat-fragment-cache"
      messages={[{ id: "u1", role: "user", content: "Check", createdAt: 1 }]}
      streamingText={"Intro.Working"}
      streamingReasoning={null}
      timeline={makeTimeline([])}
      liveSubagents={[]}
      subagentsEnabled={false}
      onOpenSubagent={() => undefined}
      agentActivity={null}
      error={null}
    />,
  );

  const firstFeed = view.container.querySelector(".activity-feed")!;
  assert.ok(firstFeed);
  let mutations = 0;
  const observer = new MutationObserver((records) => {
    mutations += records.length;
  });
  observer.observe(firstFeed, {
    childList: true,
    subtree: true,
    characterData: true,
    attributes: true,
  });

  // Timeline gets a new object reference and a later step, while step-1 is unchanged.
  view.rerender(
    <MessageList
      chatId="chat-fragment-cache"
      messages={[{ id: "u1", role: "user", content: "Check", createdAt: 1 }]}
      streamingText={"Intro.Working on more text."}
      streamingReasoning={null}
      timeline={makeTimeline([
        {
          id: "step-2",
          order: 1,
          kind: "tool",
          toolCallId: "call-2",
          toolName: "grep",
          label: "Grep",
          status: "running",
          startedAt: 3,
          updatedAt: 3,
          contentOffset: "Intro.Working".length,
          detail: "needle",
        },
      ])}
      liveSubagents={[]}
      subagentsEnabled={false}
      onOpenSubagent={() => undefined}
      agentActivity={null}
      error={null}
    />,
  );
  observer.disconnect();

  assert.ok(view.container.querySelector(".activity-feed") === firstFeed);
  assert.equal(mutations, 0, "unchanged earlier activity group undergoes zero DOM mutations");
});

test("MessageList windowed paging loads older/newer pages, preserves PrependScrollAnchor, and handles Home without mounting 1,000 messages", async () => {
  installBotTestIpc({
    "settings:get": () => null,
    "app:renderer-ready": () => null,
    "shortcut:get": () => null,
  });
  const all1000 = longChat(1000);
  const { LOCAL_CHAT_MAX_WINDOW_MESSAGES, LOCAL_CHAT_WINDOW_PAGE_SIZE, trimChatToTailWindow } =
    await import("../lib/chat-window");
  const { mergeNewerLocalWindow, mergeOlderLocalWindow, replaceLocalWindow } =
    await import("../lib/chat-window-paging");

  // Verify sliding window eviction at 150-message cap (3 pages of 50).
  let chatState = replaceLocalWindow({
    chat: {
      id: "chat-1000",
      title: "Long",
      createdAt: 1,
      updatedAt: 1000,
      messages: all1000.slice(950, 1000),
    },
    hasOlder: true,
    hasNewer: false,
    totalMessageCount: 1000,
    revision: "1000:1000",
  });
  assert.equal(chatState.messages.length, LOCAL_CHAT_WINDOW_PAGE_SIZE);
  assert.equal(chatState.windowHasOlder, true);
  assert.equal(chatState.windowHasNewer, false);

  // Page upward 3 times -> 100, 150, then 150 (evicting newest 50).
  for (const [start, end] of [
    [900, 950],
    [850, 900],
    [800, 850],
  ] as const) {
    chatState = mergeOlderLocalWindow(
      chatState,
      {
        chat: { ...chatState, messages: all1000.slice(start, end) },
        hasOlder: start > 0,
        hasNewer: end < 1000,
        totalMessageCount: 1000,
        revision: "1000:1000",
      },
      LOCAL_CHAT_MAX_WINDOW_MESSAGES,
    );
  }
  assert.equal(chatState.messages.length, LOCAL_CHAT_MAX_WINDOW_MESSAGES);
  assert.equal(chatState.messages[0]!.id, "msg-800");
  assert.equal(chatState.messages[chatState.messages.length - 1]!.id, "msg-949");
  assert.equal(chatState.windowHasNewer, true, "evicting newest page sets windowHasNewer");

  // Page downward -> evicts oldest 50.
  chatState = mergeNewerLocalWindow(
    chatState,
    {
      chat: { ...chatState, messages: all1000.slice(950, 1000) },
      hasOlder: true,
      hasNewer: false,
      totalMessageCount: 1000,
      revision: "1000:1000",
    },
    LOCAL_CHAT_MAX_WINDOW_MESSAGES,
  );
  assert.equal(chatState.messages.length, LOCAL_CHAT_MAX_WINDOW_MESSAGES);
  assert.equal(chatState.messages[0]!.id, "msg-850");
  assert.equal(chatState.messages[chatState.messages.length - 1]!.id, "msg-999");
  assert.equal(chatState.windowHasOlder, true);
  assert.equal(chatState.windowHasNewer, false);

  // Trimming inactive chat drops to newest 50.
  const trimmed = trimChatToTailWindow(chatState, LOCAL_CHAT_WINDOW_PAGE_SIZE)!;
  assert.equal(trimmed.messages.length, LOCAL_CHAT_WINDOW_PAGE_SIZE);
  assert.equal(trimmed.messages[0]!.id, "msg-950");
  assert.equal(trimmed.windowHasOlder, true);

  // Verify MessageList scroll-top -> onLoadOlder + PrependScrollAnchor, scroll-bottom -> onLoadNewer, Home -> onJumpToOldest.
  let olderLoads = 0;
  let newerLoads = 0;
  let oldestJumps = 0;
  const pageNewest = all1000.slice(970, 1000);
  const pageWithOlder = all1000.slice(950, 1000);

  const view = render(
    <ScrollArea focusRegion="chat">
      <MessageList
        chatId="chat-windowed-ui"
        messages={pageNewest}
        hasOlder
        hasNewer
        onLoadOlder={() => {
          olderLoads += 1;
        }}
        onLoadNewer={() => {
          newerLoads += 1;
        }}
        onJumpToOldest={() => {
          oldestJumps += 1;
        }}
        streamingText={null}
        streamingReasoning={null}
        timeline={null}
        liveSubagents={[]}
        subagentsEnabled={false}
        onOpenSubagent={() => undefined}
        agentActivity={null}
        error={null}
      />
    </ScrollArea>,
  );

  const scroller = view.container.querySelector<HTMLElement>("[data-scroll-top]")!;
  let fakeScrollTop = 100;
  Object.defineProperty(scroller, "clientHeight", { configurable: true, value: 600 });
  Object.defineProperty(scroller, "scrollHeight", {
    configurable: true,
    get: () => 1200 + Math.max(0, scroller.querySelectorAll("[data-live-item]").length - 30) * 40,
  });
  Object.defineProperty(scroller, "scrollTop", {
    configurable: true,
    get: () => fakeScrollTop,
    set: (value: number) => {
      fakeScrollTop = value;
    },
  });

  // Near top triggers onLoadOlder.
  fireEvent.scroll(scroller);
  assert.equal(olderLoads, 1);

  // Async prepend of 20 older messages preserves scrollTop via PrependScrollAnchor (+800px).
  view.rerender(
    <ScrollArea focusRegion="chat">
      <MessageList
        chatId="chat-windowed-ui"
        messages={pageWithOlder}
        hasOlder
        hasNewer
        onLoadOlder={() => {
          olderLoads += 1;
        }}
        onLoadNewer={() => {
          newerLoads += 1;
        }}
        onJumpToOldest={() => {
          oldestJumps += 1;
        }}
        streamingText={null}
        streamingReasoning={null}
        timeline={null}
        liveSubagents={[]}
        subagentsEnabled={false}
        onOpenSubagent={() => undefined}
        agentActivity={null}
        error={null}
      />
    </ScrollArea>,
  );
  assert.ok(
    fakeScrollTop > 100,
    `PrependScrollAnchor shifts scrollTop on async prepend (got ${fakeScrollTop})`,
  );

  // Near bottom when hasNewer triggers onLoadNewer.
  fakeScrollTop = 1200 + 20 * 40 - 600 - 50;
  fireEvent.scroll(scroller);
  assert.equal(newerLoads, 1);

  // Pressing Home triggers onJumpToOldest without mounting all 1,000 messages.
  fireEvent.keyDown(scroller, { key: "Home" });
  assert.equal(oldestJumps, 1);
  assert.equal(fakeScrollTop, 0);
  assert.ok(scroller.querySelectorAll("[data-live-item]").length <= 50);
  cleanup();
});

test("useChat invokes chats:getWindow and trims inactive chats across 10 long chats", async () => {
  const { useChat, queryKeys } = await import("../lib/queries");
  const windowCalls: unknown[][] = [];
  const full1000 = longChat(1000);

  installBotTestIpc({
    "chats:getWindow": (id: unknown, req: unknown) => {
      windowCalls.push([id, req]);
      const limit = (req as { limit?: number } | undefined)?.limit ?? 50;
      return {
        chat: {
          id: String(id),
          title: `Chat ${String(id)}`,
          createdAt: 1,
          updatedAt: 1000,
          messages: full1000.slice(1000 - limit, 1000),
        },
        hasOlder: true,
        hasNewer: false,
        totalMessageCount: 1000,
        windowStartIndex: 1000 - limit,
        revision: "1000:1000",
        imageArtifactRecoveryPending: false,
        imageArtifactRecoveryUnavailable: false,
        reconciliation: null,
      };
    },
  });

  const queryClient = createTestQueryClient();
  function ChatReader({ id }: { id: string }) {
    const query = useChat(id);
    return <div data-count={query.data?.messages.length ?? 0}>{query.data?.id ?? "loading"}</div>;
  }

  try {
    const view = render(
      <QueryClientProvider client={queryClient}>
        <ChatReader id="chat-0" />
      </QueryClientProvider>,
    );
    await waitFor(() => assert.equal(view.container.textContent, "chat-0"));

    // Simulate chat-0 having paged to 150 messages, then switch across 10 long chats.
    for (let i = 0; i < 10; i++) {
      const id = `chat-${i}`;
      view.rerender(
        <QueryClientProvider client={queryClient}>
          <ChatReader id={id} />
        </QueryClientProvider>,
      );
      await waitFor(() => assert.equal(view.container.textContent, id));
      queryClient.setQueryData(queryKeys.chat(id), {
        id,
        title: `Chat ${id}`,
        createdAt: 1,
        updatedAt: 1000,
        messages: full1000.slice(850, 1000),
        windowHasOlder: true,
        windowHasNewer: false,
        totalMessageCount: 1000,
      });
    }

    // Switch one more time so chat-0..chat-9 are all inactive and trimmed.
    view.rerender(
      <QueryClientProvider client={queryClient}>
        <ChatReader id="chat-final" />
      </QueryClientProvider>,
    );
    await waitFor(() => assert.equal(view.container.textContent, "chat-final"));
    await act(async () => {
      await Promise.resolve();
    });

    assert.ok(windowCalls.length >= 10, "each chat open invoked chats:getWindow");
    for (let i = 0; i < 10; i++) {
      const cached = queryClient.getQueryData<{ messages: unknown[]; windowHasOlder?: boolean }>(
        queryKeys.chat(`chat-${i}`),
      );
      assert.ok(cached, `chat-${i} remains in cache`);
      assert.ok(
        cached.messages.length <= 50,
        `inactive chat-${i} trimmed to <= 50 messages (got ${cached.messages.length})`,
      );
      assert.equal(cached.windowHasOlder, true);
    }
  } finally {
    cleanup();
    queryClient.clear();
  }
});

test("window reducers reject mismatched edge cursors, stale revisions, and unknown cursors, and preserve active paged windows on refresh", async () => {
  const {
    LOCAL_CHAT_MAX_WINDOW_MESSAGES,
    LOCAL_CHAT_WINDOW_PAGE_SIZE,
    mergeRefreshedLocalWindow,
    mergeSettledLocalChatSnapshot,
  } = await import("../lib/chat-window");
  const { mergeNewerLocalWindow, mergeOlderLocalWindow, replaceLocalWindow } =
    await import("../lib/chat-window-paging");
  const all1000 = longChat(1000);

  // Active 150-message window connected to newest edge (850..999).
  const active150 = {
    id: "chat-guard",
    title: "Guard",
    createdAt: 1,
    updatedAt: 1000,
    messages: all1000.slice(850, 1000),
    windowHasOlder: true,
    windowHasNewer: false,
    totalMessageCount: 1000,
    windowStartIndex: 850,
    windowRevision: "1000:1000",
  };

  // 1. Late `before` page after a Home jump replaced the window is rejected.
  const jumpedOldest = replaceLocalWindow({
    chat: { ...active150, messages: all1000.slice(0, 50) },
    hasOlder: false,
    hasNewer: true,
    totalMessageCount: 1000,
    windowStartIndex: 0,
    revision: "1000:1000",
  });
  const afterStaleBefore = mergeOlderLocalWindow(
    jumpedOldest,
    {
      chat: { ...active150, messages: all1000.slice(800, 850) },
      hasOlder: true,
      hasNewer: true,
      totalMessageCount: 1000,
      windowStartIndex: 800,
      revision: "1000:1000",
    },
    { expectedBeforeId: "msg-850", expectedRevision: "1000:1000" },
  );
  assert.equal(
    afterStaleBefore,
    jumpedOldest,
    "late before page must not splice into replaced window",
  );

  // 2. Stale revision page is rejected even if edge cursor matches.
  const newerRevisionWindow = { ...active150, updatedAt: 2000, windowRevision: "2000:1002" };
  const afterStaleRevision = mergeOlderLocalWindow(
    newerRevisionWindow,
    {
      chat: { ...active150, messages: all1000.slice(800, 850) },
      hasOlder: true,
      hasNewer: true,
      totalMessageCount: 1000,
      windowStartIndex: 800,
      revision: "1000:1000",
    },
    { expectedBeforeId: "msg-850", expectedRevision: "2000:1002" },
  );
  assert.equal(afterStaleRevision, newerRevisionWindow, "older revision page must be rejected");

  // 3. Unknown cursor (cursorFound=false) never silently disables paging.
  const afterUnknownCursor = mergeOlderLocalWindow(
    active150,
    {
      chat: { ...active150, messages: [] },
      hasOlder: false,
      hasNewer: true,
      totalMessageCount: 1000,
      revision: "1000:1000",
      cursorFound: false,
    },
    { expectedBeforeId: "msg-850", expectedRevision: "1000:1000" },
  );
  assert.equal(afterUnknownCursor, active150);
  assert.equal(afterUnknownCursor.windowHasOlder, true);

  // 4. Newer messages appearing on disk while paging older honestly sets windowHasNewer=true.
  const window100 = {
    ...active150,
    messages: all1000.slice(900, 1000),
    windowStartIndex: 900,
  };
  const afterDiskAppend = mergeOlderLocalWindow(
    window100,
    {
      chat: { ...active150, updatedAt: 1005, messages: all1000.slice(850, 900) },
      hasOlder: true,
      hasNewer: true,
      totalMessageCount: 1001,
      windowStartIndex: 850,
      revision: "1005:1001",
    },
    { expectedBeforeId: "msg-900", expectedRevision: "1000:1000" },
  );
  assert.equal(afterDiskAppend.messages.length, LOCAL_CHAT_MAX_WINDOW_MESSAGES);
  assert.equal(afterDiskAppend.windowHasNewer, true);

  // 5. Settlement refresh (newest 50) preserves an active 150-message paged window.
  const newest50Incoming = {
    ...active150,
    updatedAt: 1010,
    messages: [
      ...all1000.slice(951, 1000),
      { id: "msg-1000", role: "assistant" as const, content: "New settled reply", createdAt: 1010 },
    ],
    windowHasOlder: true,
    windowHasNewer: false,
    totalMessageCount: 1001,
    windowStartIndex: 951,
    windowRevision: "1010:1001",
  };
  const preservedActive = mergeRefreshedLocalWindow(active150, newest50Incoming, {
    preserveActiveWindow: true,
  })!;
  assert.equal(preservedActive.messages.length, LOCAL_CHAT_MAX_WINDOW_MESSAGES);
  assert.equal(preservedActive.messages[preservedActive.messages.length - 1]!.id, "msg-1000");
  assert.equal(preservedActive.messages[0]!.id, "msg-851");

  // 6. Settlement refresh while viewing history (windowHasNewer=true) preserves the history slice.
  const preservedHistory = mergeRefreshedLocalWindow(jumpedOldest, newest50Incoming, {
    preserveActiveWindow: true,
  })!;
  assert.equal(preservedHistory.messages.length, LOCAL_CHAT_WINDOW_PAGE_SIZE);
  assert.equal(preservedHistory.messages[0]!.id, "msg-0");
  assert.equal(preservedHistory.windowHasNewer, true);
  assert.equal(preservedHistory.totalMessageCount, 1001);

  // 7. Inactive chat refresh replaces with newest 50.
  const refreshedInactive = mergeRefreshedLocalWindow(active150, newest50Incoming, {
    preserveActiveWindow: false,
  })!;
  assert.equal(refreshedInactive.messages.length, LOCAL_CHAT_WINDOW_PAGE_SIZE);
  assert.equal(refreshedInactive.messages[0]!.id, "msg-951");

  // 8. Appending a sent prompt anchors the current 50-message top edge instead of jumping to 150.
  const window50 = {
    ...active150,
    messages: all1000.slice(950, 1000),
    windowStartIndex: 950,
  };
  const appendedFull = {
    ...active150,
    updatedAt: 1015,
    messages: [
      ...all1000,
      { id: "msg-1000", role: "user" as const, content: "Just sent prompt", createdAt: 1015 },
    ],
  };
  const afterSend = mergeSettledLocalChatSnapshot(window50, appendedFull, {
    preserveHistoryWindow: false,
  });
  assert.equal(afterSend.messages.length, 51, "keeps 50 + 1 prompt instead of jumping to 150 cap");
  assert.equal(afterSend.messages[0]!.id, "msg-950");
  assert.equal(afterSend.messages[afterSend.messages.length - 1]!.id, "msg-1000");

  // 9. mergeNewerLocalWindow rejects unknown cursor / mismatched trailing edge.
  const rejectedNewer = mergeNewerLocalWindow(
    jumpedOldest,
    {
      chat: { ...active150, messages: all1000.slice(50, 100) },
      hasOlder: true,
      hasNewer: true,
      totalMessageCount: 1000,
      revision: "1000:1000",
    },
    { expectedAfterId: "msg-wrong", expectedRevision: "1000:1000" },
  );
  assert.equal(rejectedNewer, jumpedOldest);
});

test("MessageList hides streaming reply when active prompt is evicted (hasNewer), anchors across bottom eviction, and moves viewport on End", async () => {
  installBotTestIpc({
    "settings:get": () => null,
    "app:renderer-ready": () => null,
    "shortcut:get": () => null,
  });
  const all200 = longChat(200);
  const newestSlice = all200.slice(150, 200);
  const olderEvictedSlice = all200.slice(100, 150);

  let newestJumps = 0;
  const view = render(
    <ScrollArea focusRegion="chat">
      <MessageList
        chatId="chat-evict-stream"
        messages={newestSlice}
        hasOlder
        hasNewer={false}
        onJumpToNewest={() => {
          newestJumps += 1;
        }}
        streamingText="Active streaming answer"
        streamingReasoning={null}
        timeline={null}
        liveSubagents={[]}
        subagentsEnabled={false}
        onOpenSubagent={() => undefined}
        agentActivity={{ phase: "thinking", label: "Thinking", mark: "compose" }}
        error={null}
      />
    </ScrollArea>,
  );

  assert.ok(
    screen.getByText("Active streaming answer"),
    "streaming reply renders when newest edge is loaded",
  );

  // Page up past cap so newest messages (including the active prompt) are evicted -> hasNewer=true.
  view.rerender(
    <ScrollArea focusRegion="chat">
      <MessageList
        chatId="chat-evict-stream"
        messages={olderEvictedSlice}
        hasOlder
        hasNewer
        onJumpToNewest={() => {
          newestJumps += 1;
        }}
        streamingText="Active streaming answer"
        streamingReasoning={null}
        timeline={null}
        liveSubagents={[]}
        subagentsEnabled={false}
        onOpenSubagent={() => undefined}
        agentActivity={{ phase: "thinking", label: "Thinking", mark: "compose" }}
        error={null}
      />
    </ScrollArea>,
  );

  assert.equal(
    screen.queryByText("Active streaming answer"),
    null,
    "streaming reply must not attach under an unrelated older turn when hasNewer=true",
  );
  assert.equal(
    view.container.querySelector("[data-agent-activity-slot]"),
    null,
    "live activity slot hides while viewing evicted history",
  );

  // Pressing End triggers onJumpToNewest and scrolls viewport to bottom.
  const scroller = view.container.querySelector<HTMLElement>("[data-scroll-top]")!;
  let fakeScrollTop = 100;
  let fakeScrollHeight = 2400;
  Object.defineProperty(scroller, "clientHeight", { configurable: true, value: 600 });
  Object.defineProperty(scroller, "scrollHeight", {
    configurable: true,
    get: () => fakeScrollHeight,
  });
  Object.defineProperty(scroller, "scrollTop", {
    configurable: true,
    get: () => fakeScrollTop,
    set: (value: number) => {
      fakeScrollTop = value;
    },
  });

  fireEvent.keyDown(scroller, { key: "End" });
  assert.equal(newestJumps, 1);
  assert.equal(fakeScrollTop, 2400, "End moves viewport to bottom immediately");

  // When the replaced newest window arrives with taller content, pending End scroll pins to new bottom
  // and the streaming reply reattaches cleanly to its original prompt.
  fakeScrollHeight = 3200;
  view.rerender(
    <ScrollArea focusRegion="chat">
      <MessageList
        chatId="chat-evict-stream"
        messages={newestSlice}
        hasOlder
        hasNewer={false}
        onJumpToNewest={() => {
          newestJumps += 1;
        }}
        streamingText="Active streaming answer"
        streamingReasoning={null}
        timeline={null}
        liveSubagents={[]}
        subagentsEnabled={false}
        onOpenSubagent={() => undefined}
        agentActivity={{ phase: "thinking", label: "Thinking", mark: "compose" }}
        error={null}
      />
    </ScrollArea>,
  );
  assert.equal(fakeScrollTop, 3200, "End pins to the newly arrived newest window's scrollHeight");
  assert.ok(screen.getByText("Active streaming answer"), "streaming reply reattaches on return");

  // Verify PrependScrollAnchor preserves scrollTop via surviving element offset EVEN WHEN
  // simultaneous bottom eviction keeps scrollHeight constant (delta === 0).
  const initialWindow = all200.slice(120, 150);
  const shiftedWindow = all200.slice(100, 130); // +20 prepended at top, -20 evicted from bottom!
  view.rerender(
    <ScrollArea focusRegion="chat">
      <MessageList
        chatId="chat-anchor-evict"
        messages={initialWindow}
        hasOlder
        hasNewer
        streamingText={null}
        streamingReasoning={null}
        timeline={null}
        liveSubagents={[]}
        subagentsEnabled={false}
        onOpenSubagent={() => undefined}
        agentActivity={null}
        error={null}
      />
    </ScrollArea>,
  );
  fakeScrollTop = 100;
  fakeScrollHeight = 2000; // Constant before and after!
  const anchorEl = view.container.querySelector<HTMLElement>('[data-message-id="msg-120"]')!;
  assert.ok(anchorEl, "msg-120 is mounted before prepend+evict");

  // Simulate layout moving msg-120 downward by +800px when 20 older messages prepend,
  // while 20 newer messages evict from the bottom so total scrollHeight stays 2000.
  const origGetRect = HTMLElement.prototype.getBoundingClientRect;
  HTMLElement.prototype.getBoundingClientRect = function () {
    if (this === scroller) {
      return {
        top: 0,
        bottom: 600,
        height: 600,
        left: 0,
        right: 800,
        width: 800,
        x: 0,
        y: 0,
        toJSON: () => ({}),
      } as DOMRect;
    }
    if (this.dataset?.messageId === "msg-120") {
      // Before commit (still 120..149) return 120; after commit (100..129) return 920.
      const isAfter = Boolean(view.container.querySelector('[data-message-id="msg-100"]'));
      const top = isAfter ? 920 : 120;
      return {
        top,
        bottom: top + 40,
        height: 40,
        left: 0,
        right: 800,
        width: 800,
        x: 0,
        y: top,
        toJSON: () => ({}),
      } as DOMRect;
    }
    return origGetRect.call(this);
  };
  try {
    view.rerender(
      <ScrollArea focusRegion="chat">
        <MessageList
          chatId="chat-anchor-evict"
          messages={shiftedWindow}
          hasOlder
          hasNewer
          streamingText={null}
          streamingReasoning={null}
          timeline={null}
          liveSubagents={[]}
          subagentsEnabled={false}
          onOpenSubagent={() => undefined}
          agentActivity={null}
          error={null}
        />
      </ScrollArea>,
    );
    assert.equal(
      fakeScrollTop,
      900,
      "PrependScrollAnchor shifts scrollTop by +800px even when bottom eviction keeps scrollHeight constant",
    );
  } finally {
    HTMLElement.prototype.getBoundingClientRect = origGetRect;
    cleanup();
  }
});

test("MessageList does not re-jump to a previously revealed message when new messages append", () => {
  const initialMessages = longChat(100);
  const view = render(
    <ScrollArea focusRegion="chat">
      <MessageList
        chatId="chat-reveal-once"
        messages={initialMessages}
        revealMessage={{ messageId: "msg-0", request: 1 }}
        streamingText={null}
        streamingReasoning={null}
        timeline={null}
        liveSubagents={[]}
        subagentsEnabled={false}
        onOpenSubagent={() => undefined}
        agentActivity={null}
        error={null}
      />
    </ScrollArea>,
  );
  const scroller = view.container.querySelector<HTMLElement>("[data-scroll-top]")!;
  assert.ok(scroller, "expected scroll viewport");
  assert.equal(scroller.scrollTop, 0, "initial reveal scrolls to oldest message");

  // User scrolls back to the bottom.
  Object.defineProperty(scroller, "clientHeight", { value: 600, configurable: true });
  Object.defineProperty(scroller, "scrollHeight", { value: 12_000, configurable: true });
  scroller.scrollTop = 11_400;
  fireEvent.scroll(scroller);

  // Appending a new turn while the same revealMessage request remains mounted
  // must keep the viewport at the bottom instead of yanking back to msg-0.
  const nextMessages: ChatMessage[] = [
    ...initialMessages,
    {
      id: "msg-100",
      role: "user",
      content: "Continue at the newest edge",
      createdAt: 100_000,
    },
  ];
  view.rerender(
    <ScrollArea focusRegion="chat">
      <MessageList
        chatId="chat-reveal-once"
        messages={nextMessages}
        revealMessage={{ messageId: "msg-0", request: 1 }}
        streamingText={null}
        streamingReasoning={null}
        timeline={null}
        liveSubagents={[]}
        subagentsEnabled={false}
        onOpenSubagent={() => undefined}
        agentActivity={null}
        error={null}
      />
    </ScrollArea>,
  );
  assert.equal(
    scroller.scrollTop,
    11_400,
    "appending a message must not re-apply an already handled revealMessage request",
  );
  cleanup();
});
