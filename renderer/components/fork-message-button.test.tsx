import { installBotTestIpc } from "../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { MessageList } from "./message-list";
import type { ChatMessage } from "../lib/types";

afterEach(() => {
  cleanup();
});

function buildConversation(pairCount: number): ChatMessage[] {
  const messages: ChatMessage[] = [];
  for (let i = 0; i < pairCount; i += 1) {
    messages.push({
      id: `user-${i}`,
      role: "user",
      content: `Prompt ${i} unique-token-u${i}`,
      createdAt: i * 2 + 1,
    });
    messages.push({
      id: `assistant-${i}`,
      role: "assistant",
      content: `Reply ${i} unique-token-a${i}`,
      createdAt: i * 2 + 2,
    });
  }
  return messages;
}

test("mounts a single delegated ContextMenu root across all transcript rows and opens per-row Copy, Fork, and Fork with summary", async () => {
  installBotTestIpc({});
  const copied: string[] = [];
  Object.defineProperty(navigator, "clipboard", {
    configurable: true,
    value: {
      writeText: async (text: string) => {
        copied.push(text);
      },
    },
  });

  const forks: Array<[string, string]> = [];
  const forkSummaries: Array<[string, string]> = [];
  const messages = buildConversation(15); // 30 rows (<= initial mount slice, all mounted)

  const view = render(
    <MessageList
      chatId="chat-delegated"
      messages={messages}
      streamingText={"Live tail still writing.\n\n"}
      streamingReasoning={null}
      timeline={null}
      liveSubagents={[]}
      subagentsEnabled={false}
      onOpenSubagent={() => undefined}
      agentActivity={null}
      error={null}
      onFork={(id, pos) => forks.push([id, pos])}
      onForkWithSummary={(id, pos) => forkSummaries.push([id, pos])}
    />,
  );

  // Every forkable row carries delegation attributes and no per-row Radix trigger.
  const forkRows = view.container.querySelectorAll<HTMLElement>("[data-fork-message-id]");
  assert.equal(forkRows.length, 30);
  for (const row of forkRows) {
    assert.equal(row.hasAttribute("data-state"), false, "row does not host its own Radix root");
  }
  assert.equal(
    view.container.querySelectorAll('span[aria-hidden="true"][data-state]').length,
    1,
    "exactly one delegated Radix ContextMenuTrigger is mounted",
  );

  // Right-click on user prompt #3 ("Edit in fork" + "Edit in fork with summary…").
  const user3 = screen.getByText(/Prompt 3 unique-token-u3/u);
  fireEvent.contextMenu(user3);
  let menu = await screen.findByRole("menu");
  assert.ok(within(menu).getByRole("menuitem", { name: "Edit in fork" }));
  fireEvent.click(within(menu).getByRole("menuitem", { name: "Edit in fork with summary…" }));
  assert.deepEqual(forkSummaries, [["user-3", "before"]]);

  // Selection inside assistant #10 offers Copy scoped to that row's selection.
  const reply10 = screen.getByText(/Reply 10 unique-token-a10/u);
  const textNode = reply10.firstChild!;
  const range = document.createRange();
  range.setStart(textNode, 0);
  range.setEnd(textNode, 8);
  const selection = window.getSelection()!;
  selection.removeAllRanges();
  selection.addRange(range);

  fireEvent.contextMenu(reply10);
  menu = await screen.findByRole("menu");
  fireEvent.click(within(menu).getByRole("menuitem", { name: "Copy" }));
  assert.deepEqual(copied, ["Reply 10"]);
  selection.removeAllRanges();

  // Shift+F10 on the last assistant row's hover ForkMessageButton opens the menu without Copy.
  const reply14 = screen.getByText(/Reply 14 unique-token-a14/u);
  const row14 = reply14.closest<HTMLElement>("[data-fork-message-id]")!;
  const forkButton14 = within(row14).getByRole("button", { name: "Fork from here" });
  act(() => {
    forkButton14.focus();
  });
  fireEvent.keyDown(forkButton14, { key: "F10", shiftKey: true });
  menu = await screen.findByRole("menu");
  assert.equal(within(menu).queryByRole("menuitem", { name: "Copy" }), null);
  assert.equal(
    within(menu).queryByRole("menuitem", { name: "Fork with summary…" }),
    null,
    "latest message with nothing following has no summary item",
  );
  fireEvent.click(within(menu).getByRole("menuitem", { name: "Fork from here" }));
  assert.deepEqual(forks, [["assistant-14", "after"]]);

  // Right-clicking the non-forkable live streaming tail does not open a fork menu.
  const liveText = screen.getByText("Live tail still writing.");
  fireEvent.contextMenu(liveText);
  assert.equal(screen.queryByRole("menu"), null);
});

test("delegated ContextMenu respects ForkDisabledReasonContext updates without remounting rows", async () => {
  installBotTestIpc({});
  const messages = buildConversation(2);
  const renderList = (reason: string | null) => (
    <MessageList
      chatId="chat-disabled"
      messages={messages}
      streamingText={null}
      streamingReasoning={null}
      timeline={null}
      liveSubagents={[]}
      subagentsEnabled={false}
      onOpenSubagent={() => undefined}
      agentActivity={null}
      error={null}
      onFork={() => undefined}
      onForkWithSummary={() => undefined}
      forkDisabledReason={reason}
    />
  );

  const view = render(renderList(null));
  const targetPara = screen.getByText(/Reply 0 unique-token-a0/u);
  view.rerender(renderList("Wait for turn"));
  assert.ok(screen.getByText(/Reply 0 unique-token-a0/u) === targetPara);

  fireEvent.contextMenu(targetPara);
  const menu = await screen.findByRole("menu");
  assert.equal(
    within(menu).getByRole("menuitem", { name: "Fork from here" }).getAttribute("aria-disabled"),
    "true",
  );
  assert.equal(
    within(menu)
      .getByRole("menuitem", { name: "Fork with summary…" })
      .getAttribute("aria-disabled"),
    "true",
  );
});
