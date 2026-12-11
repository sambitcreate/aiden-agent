import "../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { TurnDeck } from "./turn-deck";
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
