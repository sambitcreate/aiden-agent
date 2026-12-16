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
        messages,
        hasOlder: false,
        onRevealMessage: (messageId) => {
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
