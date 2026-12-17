import { installBotTestIpc } from "../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { QueryClientProvider } from "@tanstack/react-query";
import { ScrollArea } from "./ui";
import { useChatFind } from "./chat-find-bar";
import {
  INITIAL_MOUNTED_MESSAGE_COUNT,
  MessageList,
  PROGRESSIVE_MOUNT_SLICE_SIZE,
} from "./message-list";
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

test("MessageList mounts newest 30 messages first, backfills 40-message slices with scroll-anchor preservation, and resets on chatId or loading hydration", async () => {
  installBotTestIpc({});
  const messages = longChat(95);

  // Use controlled idle callback so we can verify both initial slice and progressive steps deterministically.
  const originalRequestIdle = (window as unknown as { requestIdleCallback?: unknown })
    .requestIdleCallback;
  const originalCancelIdle = (window as unknown as { cancelIdleCallback?: unknown })
    .cancelIdleCallback;
  const idleQueue = new Map<number, () => void>();
  let nextIdleId = 1;
  (window as unknown as { requestIdleCallback: (cb: () => void) => number }).requestIdleCallback = (
    cb,
  ) => {
    const id = nextIdleId++;
    idleQueue.set(id, cb);
    return id;
  };
  (window as unknown as { cancelIdleCallback: (id: number) => void }).cancelIdleCallback = (id) => {
    idleQueue.delete(id);
  };

  try {
    const view = render(
      <ScrollArea focusRegion="chat">
        <MessageList
          chatId="chat-long-1"
          messages={messages}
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
    let fakeScrollTop = 400;
    Object.defineProperty(scroller, "scrollHeight", {
      configurable: true,
      get: () => 1000 + Math.max(0, scroller.querySelectorAll("[data-live-item]").length - 30) * 40,
    });
    Object.defineProperty(scroller, "scrollTop", {
      configurable: true,
      get: () => fakeScrollTop,
      set: (value: number) => {
        fakeScrollTop = value;
      },
    });

    // Initial synchronous mount: newest 30 messages (65..94).
    assert.equal(INITIAL_MOUNTED_MESSAGE_COUNT, 30);
    assert.equal(PROGRESSIVE_MOUNT_SLICE_SIZE, 40);
    assert.equal(screen.queryByText(/Message marker 64 token-64-end/u), null);
    assert.ok(screen.getByText(/Message marker 65 token-65-end/u));
    assert.ok(screen.getByText(/Message marker 94 token-94-end/u));

    // Step 1 idle slice: prepends 40 messages (25..94) and preserves scroll anchor.
    assert.equal(idleQueue.size, 1);
    const step1 = [...idleQueue.values()][0]!;
    idleQueue.clear();
    act(() => {
      step1();
    });
    assert.equal(screen.queryByText(/Message marker 24 token-24-end/u), null);
    assert.ok(screen.getByText(/Message marker 25 token-25-end/u));
    assert.equal(
      fakeScrollTop,
      2000,
      "scrollTop shifts by +deltaHeight (+1600px) to anchor viewport",
    );

    // Step 2 idle slice: prepends remaining 25 messages (0..94).
    const step2 = [...idleQueue.values()][0]!;
    idleQueue.clear();
    act(() => {
      step2();
    });
    assert.ok(screen.getByText(/Message marker 0 token-0-end/u));
    assert.equal(fakeScrollTop, 3000, "scrollTop shifts by +deltaHeight (+1000px) on second slice");
    assert.equal(idleQueue.size, 0, "no further idle callbacks once all messages mounted");

    // Switching chatId resets back to newest 30.
    view.rerender(
      <ScrollArea focusRegion="chat">
        <MessageList
          chatId="chat-long-2"
          messages={messages}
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
    assert.equal(screen.queryByText(/Message marker 64 token-64-end/u), null);
    assert.ok(screen.getByText(/Message marker 65 token-65-end/u));

    // Loading hydration (0 -> 95 messages on a new chatId) also mounts newest 30.
    view.rerender(
      <ScrollArea focusRegion="chat">
        <MessageList
          chatId="chat-long-3"
          messages={[]}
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
    view.rerender(
      <ScrollArea focusRegion="chat">
        <MessageList
          chatId="chat-long-3"
          messages={messages}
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
    assert.equal(screen.queryByText(/Message marker 64 token-64-end/u), null);
    assert.ok(screen.getByText(/Message marker 65 token-65-end/u));
  } finally {
    (window as unknown as { requestIdleCallback?: unknown }).requestIdleCallback =
      originalRequestIdle;
    (window as unknown as { cancelIdleCallback?: unknown }).cancelIdleCallback = originalCancelIdle;
  }
});

test("MessageList flushes synchronously when ChatFindBar opens, on scroll near top, and on Home key", async () => {
  installBotTestIpc({
    "settings:get": () => null,
    "app:renderer-ready": () => null,
    "shortcut:get": () => null,
  });
  const queryClient = createTestQueryClient();
  const messages = longChat(80);
  const originalRequestIdle = (window as unknown as { requestIdleCallback?: unknown })
    .requestIdleCallback;
  // Hold idle backfill pending so only explicit flushes can mount earlier rows.
  (window as unknown as { requestIdleCallback: () => number }).requestIdleCallback = () => 1;

  try {
    let runCommand: (id: CommandId) => boolean = () => false;
    function FindHost({ chatId }: { chatId: string }) {
      runCommand = useCommandSystem().execute;
      const findBar = useChatFind(chatId);
      return (
        <ScrollArea focusRegion="chat" overlay={findBar}>
          <MessageList
            chatId={chatId}
            messages={messages}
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
          <FindHost chatId="chat-find-flush" />
        </CommandSystemProvider>
      </QueryClientProvider>,
    );

    assert.equal(screen.queryByText(/Message marker 0 token-0-end/u), null);
    act(() => {
      void runCommand("chat.find");
    });
    const search = await screen.findByRole("searchbox", { name: "Find in chat" });
    assert.ok(screen.getByText(/Message marker 0 token-0-end/u), "opening ⌘F flushes all messages");
    fireEvent.change(search, { target: { value: "token-0-end" } });
    await waitFor(() =>
      assert.equal(
        screen.getAllByRole("status").find((node) => !node.closest("[data-scroll-content]"))
          ?.textContent,
        "1 of 1",
      ),
    );

    // Scroll near top flushes remaining messages synchronously.
    view.rerender(
      <QueryClientProvider client={queryClient}>
        <CommandSystemProvider>
          <FindHost chatId="chat-scroll-flush" />
        </CommandSystemProvider>
      </QueryClientProvider>,
    );
    assert.equal(screen.queryByText(/Message marker 0 token-0-end/u), null);
    const scroller = view.container.querySelector<HTMLElement>("[data-scroll-top]")!;
    Object.defineProperty(scroller, "scrollHeight", { configurable: true, value: 2400 });
    Object.defineProperty(scroller, "clientHeight", { configurable: true, value: 600 });
    Object.defineProperty(scroller, "scrollTop", {
      configurable: true,
      value: 120,
      writable: true,
    });
    fireEvent.scroll(scroller);
    assert.ok(
      screen.getByText(/Message marker 0 token-0-end/u),
      "scrolling near top flushes all messages",
    );

    // Pressing Home flushes remaining messages and resets scrollTop to 0.
    view.rerender(
      <QueryClientProvider client={queryClient}>
        <CommandSystemProvider>
          <FindHost chatId="chat-home-flush" />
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
    assert.ok(screen.getByText(/Message marker 0 token-0-end/u), "Home key flushes all messages");
    assert.equal(scrollerHome.scrollTop, 0);
  } finally {
    (window as unknown as { requestIdleCallback?: unknown }).requestIdleCallback =
      originalRequestIdle;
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
  const {
    LOCAL_CHAT_MAX_WINDOW_MESSAGES,
    LOCAL_CHAT_WINDOW_PAGE_SIZE,
    mergeNewerLocalWindow,
    mergeOlderLocalWindow,
    replaceLocalWindow,
    trimChatToTailWindow,
  } = await import("../lib/chat-window");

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
  assert.equal(
    fakeScrollTop,
    900,
    "PrependScrollAnchor shifts scrollTop by +800px on async prepend",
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
