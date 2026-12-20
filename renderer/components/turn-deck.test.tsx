import "../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { TurnDeck } from "./turn-deck";
import { LiveTurnStore } from "../lib/live-turn-store";
import type { ChatMessage } from "../lib/types";

afterEach(cleanup);

function threeTurns(): ChatMessage[] {
  return [
    { id: "u1", role: "user", content: "First prompt", createdAt: 1 },
    { id: "a1", role: "assistant", content: "First reply", createdAt: 2 },
    { id: "u2", role: "user", content: "Second prompt", createdAt: 3 },
    { id: "a2", role: "assistant", content: "Second reply", createdAt: 4 },
    { id: "u3", role: "user", content: "Third prompt", createdAt: 5 },
    { id: "a3", role: "assistant", content: "Third reply", createdAt: 6 },
  ];
}

test("TurnDeck mounts only the active turn card and steps magnetically on wheel & dot click", () => {
  render(
    <TurnDeck
      chatId="chat-deck"
      messages={threeTurns()}
      subagentsEnabled={false}
      onOpenSubagent={() => undefined}
    />,
  );

  // Starts on the latest turn (Turn 3 of 3) — earlier turns are not mounted in DOM.
  assert.ok(screen.getByText("Third prompt"));
  assert.ok(screen.getByText("Third reply"));
  assert.equal(screen.queryByText("First reply"), null);

  const deck = document.querySelector("[data-turn-deck]") as HTMLElement;
  assert.equal(deck.dataset.activeTurnIndex, "2");

  // Horizontal wheel gesture (for OutcomeShelf) does not flip vertical turn cards.
  fireEvent.wheel(deck, { deltaX: 50, deltaY: 10 });
  assert.equal(deck.dataset.activeTurnIndex, "2");

  // Single upward vertical wheel snaps magnetically to Turn 2.
  fireEvent.wheel(deck, { deltaX: 0, deltaY: -40 });
  assert.equal(deck.dataset.activeTurnIndex, "1");
  assert.ok(screen.getByText("Second reply"));
  assert.equal(screen.queryByText("Third reply"), null);

  // Clicking dot 0 jumps directly to Turn 1.
  fireEvent.click(document.querySelector('[data-turn-dot="0"]') as HTMLButtonElement);
  assert.equal(deck.dataset.activeTurnIndex, "0");
  assert.ok(screen.getByText("First reply"));
});

test("hovering a dot on the left scrubber rail shows a preview tooltip and scrubs after brief intent", async () => {
  render(
    <TurnDeck
      chatId="chat-scrub"
      messages={threeTurns()}
      subagentsEnabled={false}
      onOpenSubagent={() => undefined}
    />,
  );

  const dot0 = document.querySelector('[data-turn-dot="0"]') as HTMLButtonElement;
  fireEvent.pointerEnter(dot0);

  const tooltip = document.querySelector("[data-turn-dot-tooltip]");
  assert.ok(tooltip?.textContent?.includes("1 / 3"));
  assert.ok(tooltip?.textContent?.includes("First prompt"));

  await act(() => new Promise<void>((resolve) => setTimeout(resolve, 100)));
  const deck = document.querySelector("[data-turn-deck]") as HTMLElement;
  assert.equal(deck.dataset.activeTurnIndex, "0");
  assert.ok(screen.getByText("First reply"));
});

test("ArrowUp and ArrowDown step turns only in chat focus, never in inputs or sidebars", () => {
  render(
    <div>
      <aside>
        <button type="button">Sidebar chat</button>
      </aside>
      <input aria-label="Draft box" />
      <TurnDeck
        chatId="chat-keys"
        messages={threeTurns()}
        subagentsEnabled={false}
        onOpenSubagent={() => undefined}
      />
    </div>,
  );

  const deck = document.querySelector("[data-turn-deck]") as HTMLElement;
  assert.equal(deck.dataset.activeTurnIndex, "2");

  fireEvent.keyDown(window, { key: "ArrowUp" });
  assert.equal(deck.dataset.activeTurnIndex, "1");
  const card = document.querySelector("[data-turn-card]") as HTMLElement;
  assert.equal(card.dataset.turnDirection, undefined);

  // Typing arrows inside an input must not flip cards.
  const input = screen.getByLabelText("Draft box");
  fireEvent.keyDown(input, { key: "ArrowUp" });
  assert.equal(deck.dataset.activeTurnIndex, "1");

  // Focusing a control outside the chat stage (e.g. sidebar) must not flip cards.
  const sidebarBtn = screen.getByRole("button", { name: "Sidebar chat" });
  sidebarBtn.focus();
  fireEvent.keyDown(window, { key: "ArrowUp" });
  assert.equal(deck.dataset.activeTurnIndex, "1");
  sidebarBtn.blur();

  fireEvent.keyDown(window, { key: "ArrowDown" });
  assert.equal(deck.dataset.activeTurnIndex, "2");
});

test("sending a new prompt auto-snaps from tail to the new turn card", () => {
  const initial = threeTurns();
  const view = render(
    <TurnDeck
      chatId="chat-grow"
      messages={initial}
      subagentsEnabled={false}
      onOpenSubagent={() => undefined}
    />,
  );

  const deck = document.querySelector("[data-turn-deck]") as HTMLElement;
  assert.equal(deck.dataset.activeTurnIndex, "2");

  view.rerender(
    <TurnDeck
      chatId="chat-grow"
      messages={[...initial, { id: "u4", role: "user", content: "Fourth prompt", createdAt: 7 }]}
      subagentsEnabled={false}
      onOpenSubagent={() => undefined}
    />,
  );

  assert.equal(deck.dataset.activeTurnIndex, "3");
  assert.ok(screen.getByText("Fourth prompt"));
});

test("exposes delegated fork context targets on user and assistant rows when fork is enabled", () => {
  render(
    <TurnDeck
      chatId="chat-fork"
      messages={threeTurns()}
      subagentsEnabled={false}
      onOpenSubagent={() => undefined}
      onFork={() => undefined}
      onForkWithSummary={() => undefined}
    />,
  );

  const userTarget = document.querySelector('[data-fork-message-id="u3"]') as HTMLElement | null;
  const assistantTarget = document.querySelector(
    '[data-fork-message-id="a3"]',
  ) as HTMLElement | null;
  assert.ok(userTarget);
  assert.equal(userTarget.dataset.forkKind, "edit");
  assert.equal(userTarget.dataset.forkHasSummary, "true");
  assert.ok(assistantTarget);
  assert.equal(assistantTarget.dataset.forkKind, "fork");
  assert.equal(assistantTarget.dataset.forkHasSummary, "true");
});

test("TurnDeck preserves liveTurnStore.error after liveActive clears and keeps unpersisted image-only live turns", () => {
  const store = new LiveTurnStore();
  store.update({ error: "Provider rejected the request." });
  const view = render(
    <TurnDeck
      chatId="chat-err"
      messages={[{ id: "u1", role: "user", content: "Hello", createdAt: 1 }]}
      liveTurnStore={store}
      subagentsEnabled={false}
      onOpenSubagent={() => undefined}
    />,
  );

  assert.ok(screen.getByText("Generation failed"));
  assert.ok(screen.getByText("Provider rejected the request."));

  // Unpersisted image-only artifact keeps liveActive true so the image is never dropped.
  act(() => {
    store.update({
      error: null,
      streamingArtifacts: [
        {
          version: 1,
          kind: "image",
          attachment: {
            id: "att-img-only",
            name: "solo.png",
            mimeType: "image/png",
            kind: "image",
            size: 68,
            data: "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScL2aQAAAABJRU5ErkJggg==",
          },
        },
      ],
    });
  });
  assert.ok(view.container.querySelector('[data-attachment-preview-id="att-img-only"]'));
});

test("TurnDeck keeps live-to-settled reply DOM mounted and completes handoff immediately when viewing an earlier card", () => {
  document.documentElement.dataset.reduceMotion = "true";
  const store = new LiveTurnStore();
  const prompt: ChatMessage = { id: "u1", role: "user", content: "Explain", createdAt: 1 };
  const reply: ChatMessage = {
    id: "a1",
    role: "assistant",
    content: "Detailed settled reply.",
    createdAt: 2,
  };
  try {
    store.update({ streamingText: "Detailed settled reply." });
    const view = render(
      <TurnDeck
        chatId="chat-handoff"
        messages={[prompt]}
        liveTurnStore={store}
        subagentsEnabled={false}
        onOpenSubagent={() => undefined}
      />,
    );
    const scrollBefore = view.container.querySelector("[data-bubble-scroll]");
    assert.ok(scrollBefore);

    // Step 1: Persisted reply arrives during handoff while live stream finishes.
    act(() => {
      store.update({
        streamComplete: true,
        persistedHandoffMessageId: reply.id,
      });
    });
    view.rerender(
      <TurnDeck
        chatId="chat-handoff"
        messages={[prompt, reply]}
        liveTurnStore={store}
        subagentsEnabled={false}
        onOpenSubagent={() => undefined}
      />,
    );
    assert.ok(
      view.container.querySelector("[data-bubble-scroll]") === scrollBefore,
      "handoff keeps the same AssistantBubble scroll container mounted",
    );

    // Step 2: Live state clears and the settled card takes over in place.
    act(() => {
      store.update({
        streamingText: null,
        streamComplete: false,
        persistedHandoffMessageId: null,
      });
    });
    assert.ok(
      view.container.querySelector("[data-bubble-scroll]") === scrollBefore,
      "live-to-settled handoff keeps the same AssistantBubble scroll container mounted",
    );
    view.unmount();

    // Viewing an earlier turn while a live turn finishes fires onStreamHandoffComplete immediately.
    let handoffCalls = 0;
    const store2 = new LiveTurnStore();
    store2.update({ streamingText: "In flight..." });
    const view2 = render(
      <TurnDeck
        chatId="chat-earlier"
        messages={[
          { id: "u1", role: "user", content: "Old prompt", createdAt: 1 },
          { id: "a1", role: "assistant", content: "Old reply", createdAt: 2 },
          { id: "u2", role: "user", content: "Live prompt", createdAt: 3 },
        ]}
        liveTurnStore={store2}
        onStreamHandoffComplete={() => {
          handoffCalls += 1;
        }}
        subagentsEnabled={false}
        onOpenSubagent={() => undefined}
      />,
    );
    // Navigate to turn 0 while turn 1 is still live.
    fireEvent.click(view2.container.querySelector('[data-turn-dot="0"]') as HTMLButtonElement);
    assert.equal(handoffCalls, 0);
    act(() => {
      store2.update({ streamComplete: true });
    });
    assert.equal(handoffCalls, 1, "completed hidden live turn must not stall waitForStreamHandoff");
  } finally {
    delete document.documentElement.dataset.reduceMotion;
  }
});

test("TurnDeck respects subagentsEnabled, applies approval waits while live, and scopes jumpToTurn by chatId", () => {
  const store = new LiveTurnStore();
  store.update({
    streamingText: "Working...",
    liveSubagents: [
      {
        version: 2,
        runId: "run-1",
        groupId: "group-1",
        generationId: "generation-1",
        childId: "child-run-1",
        chatId: "chat-sub",
        workspaceId: "ws-1",
        revision: 1,
        role: "scout",
        label: "Scout",
        taskPreview: "Check files",
        state: "running",
        activity: "Reading files",
        startedAt: 1_000,
        updatedAt: 2_000,
        modelId: "test-model",
        turns: 1,
        tools: 0,
        tokens: 0,
        warnings: [],
        depth: 1,
        execution: "foreground",
        context: "fresh",
        authorityRevision: 1,
      },
    ],
  });

  const view = render(
    <TurnDeck
      chatId="chat-sub"
      messages={[{ id: "u1", role: "user", content: "Check", createdAt: 1 }]}
      liveTurnStore={store}
      liveTurnContext={{ workspaceId: "ws-1" }}
      subagentsEnabled={false}
      onOpenSubagent={() => undefined}
    />,
  );
  assert.equal(
    view.container.querySelector('[data-outcome-pill="subagent"]'),
    null,
    "disabled subagents must not leak into live TurnDeck outcomes",
  );

  // Enable subagents and supply a pending subagent escalation/approval wait -> surfaces "1 needs you".
  view.rerender(
    <TurnDeck
      chatId="chat-sub"
      messages={[{ id: "u1", role: "user", content: "Check", createdAt: 1 }]}
      liveTurnStore={store}
      liveTurnContext={{
        workspaceId: "ws-1",
        chatSubagentEscalations: [{ runId: "run-1", activity: "Waiting for your approval" }],
      }}
      subagentsEnabled
      onOpenSubagent={() => undefined}
    />,
  );
  assert.ok(screen.getByRole("button", { name: "1 needs you" }));

  // Scoped jumpToTurn: a jump carrying chatId="chat-other" must not move chat-sub.
  const viewJump = render(
    <TurnDeck
      chatId="chat-b"
      messages={threeTurns()}
      jumpToTurn={{ chatId: "chat-a", index: 0, nonce: 1 }}
      subagentsEnabled={false}
      onOpenSubagent={() => undefined}
    />,
  );
  const deckB = viewJump.container.querySelector("[data-turn-deck]") as HTMLElement;
  assert.equal(deckB.dataset.activeTurnIndex, "2");
});

test("TurnScrubberRail shows tooltip on keyboard focus and preserves dot focus across >11-turn window shifts", () => {
  const manyTurns: ChatMessage[] = [];
  for (let i = 0; i < 15; i += 1) {
    manyTurns.push({ id: `u${i}`, role: "user", content: `Prompt ${i + 1}`, createdAt: i * 2 + 1 });
    manyTurns.push({
      id: `a${i}`,
      role: "assistant",
      content: `Reply ${i + 1}`,
      createdAt: i * 2 + 2,
    });
  }

  render(
    <TurnDeck
      chatId="chat-many"
      messages={manyTurns}
      subagentsEnabled={false}
      onOpenSubagent={() => undefined}
    />,
  );

  // Starts at turn index 14 (15 / 15). Focus the active dot and step up repeatedly.
  const activeDot = document.querySelector('[data-turn-dot="14"]') as HTMLButtonElement;
  assert.ok(activeDot);
  act(() => {
    activeDot.focus();
  });
  fireEvent.focus(activeDot);
  assert.ok(document.querySelector("[data-turn-dot-tooltip]")?.textContent?.includes("15 / 15"));

  // Step up 8 times across the 11-dot sliding window boundary; focus stays on the active dot.
  for (let step = 0; step < 8; step += 1) {
    fireEvent.keyDown(window, { key: "ArrowUp" });
  }
  const deck = document.querySelector("[data-turn-deck]") as HTMLElement;
  assert.equal(deck.dataset.activeTurnIndex, "6");
  const focused = document.activeElement as HTMLElement | null;
  assert.equal(focused?.dataset.turnDot, "6");
});

test("TurnDeck supports windowed paging (hasOlder/hasNewer, Home/End) and anchors across prepended older turns", () => {
  const olderTurns: ChatMessage[] = [
    { id: "u1", role: "user", content: "Oldest prompt", createdAt: 1 },
    { id: "a1", role: "assistant", content: "Oldest reply", createdAt: 2 },
    { id: "u2", role: "user", content: "Middle prompt", createdAt: 3 },
    { id: "a2", role: "assistant", content: "Middle reply", createdAt: 4 },
  ];
  const newerTurns: ChatMessage[] = [
    { id: "u3", role: "user", content: "Newest prompt", createdAt: 5 },
    { id: "a3", role: "assistant", content: "Newest reply", createdAt: 6 },
  ];
  let loadOlderCalls = 0;
  let jumpOldestCalls = 0;
  let jumpNewestCalls = 0;

  const { rerender } = render(
    <TurnDeck
      chatId="chat-paged"
      messages={newerTurns}
      hasOlder
      hasNewer={false}
      onLoadOlder={() => {
        loadOlderCalls += 1;
      }}
      onJumpToOldest={() => {
        jumpOldestCalls += 1;
      }}
      onJumpToNewest={() => {
        jumpNewestCalls += 1;
      }}
      subagentsEnabled={false}
      onOpenSubagent={() => undefined}
    />,
  );

  // Even with 1 turn loaded, hasOlder keeps the rail and "Load earlier turns" controls available.
  const loadOlderButtons = screen.getAllByRole("button", { name: "Load earlier turns" });
  assert.equal(loadOlderButtons.length, 2);
  assert.ok(document.querySelector('[data-turn-peek="load-older"]'));

  // Pressing ArrowUp at index 0 triggers onLoadOlder.
  fireEvent.keyDown(window, { key: "ArrowUp" });
  assert.equal(loadOlderCalls, 1);

  // When older turns prepend, TurnDeck anchors smoothly onto the immediately preceding older turn (u2, index 1).
  rerender(
    <TurnDeck
      chatId="chat-paged"
      messages={[...olderTurns, ...newerTurns]}
      hasOlder
      hasNewer
      onLoadOlder={() => {
        loadOlderCalls += 1;
      }}
      onJumpToOldest={() => {
        jumpOldestCalls += 1;
      }}
      onJumpToNewest={() => {
        jumpNewestCalls += 1;
      }}
      subagentsEnabled={false}
      onOpenSubagent={() => undefined}
    />,
  );
  const deck = document.querySelector("[data-turn-deck]") as HTMLElement;
  assert.equal(deck.dataset.activeTurnIndex, "1");
  assert.ok(screen.getByText("Middle prompt"));

  // Home and End trigger windowed edge jumps when hasOlder / hasNewer are true.
  fireEvent.keyDown(window, { key: "Home" });
  assert.equal(jumpOldestCalls, 1);
  fireEvent.keyDown(window, { key: "End" });
  assert.equal(jumpNewestCalls, 1);
});
