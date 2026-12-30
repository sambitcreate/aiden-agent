// Installs happy-dom for the Testing Library cases; must stay the first import.
import "../../main/bots/test-dom";
import assert from "node:assert/strict";
import test, { afterEach } from "node:test";
import * as React from "react";
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { ChatRow, type ChatRowMenu } from "./chat-row.js";
import { SelectionBar } from "./selection-bar.js";
import {
  SIDEBAR_CHAT_ROW_STRIDE_PX,
  VirtualizedSidebarChatList,
  computeSidebarVirtualWindow,
  useSidebarVirtualHomeEnd,
} from "./virtualized-chat-list.js";
import { TooltipProvider } from "../ui.js";
import { useRovingRows } from "../../lib/roving-rows.js";
import { useRowSelection } from "../../lib/use-row-selection.js";
import { bulkFailureMessage, runInOrder } from "../../lib/bulk-delete.js";

afterEach(cleanup);

interface Chat {
  id: string;
  title: string;
}

const CHATS: Chat[] = [
  { id: "a", title: "Alpha" },
  { id: "b", title: "Bravo" },
  { id: "c", title: "Charlie" },
  { id: "d", title: "Delta" },
];

const menu: ChatRowMenu = (Item) => <Item>Rename</Item>;

/** The sidebar's chat list in miniature: real rows, the list's hooks and the bulk bar. */
function ChatList({
  chats,
  current,
  onOpen = () => {},
  onBulkDelete = () => {},
}: {
  chats: Chat[];
  current?: string;
  onOpen?: (id: string) => void;
  onBulkDelete?: (ids: readonly string[]) => void;
}) {
  const ref = React.useRef<HTMLDivElement>(null);
  useRovingRows(ref);
  const selection = useRowSelection(ref, { enabled: true, platform: "darwin" });
  return (
    <TooltipProvider>
      <button type="button">Search</button>
      <div ref={ref}>
        {chats.map((chat) => (
          <ChatRow
            key={chat.id}
            title={chat.title}
            status={{ state: "idle", unread: false }}
            selected={chat.id === current}
            menu={menu}
            selectId={chat.id}
            inSelection={selection.has(chat.id)}
            onOpen={() => onOpen(chat.id)}
          />
        ))}
        {selection.ids.length >= 2 ? (
          <SelectionBar
            count={selection.ids.length}
            onDelete={() => onBulkDelete(selection.ids)}
            onClear={selection.clear}
          />
        ) : null}
      </div>
    </TooltipProvider>
  );
}

const row = (title: string) => screen.getByRole("button", { name: title });
const selectedTitles = () =>
  Array.from(document.querySelectorAll<HTMLElement>("[data-in-selection='true']")).map(
    (element) => element.textContent,
  );
const focused = () => document.activeElement?.textContent;
/** A click with the mouse: `detail` is 0 only for a click made with ↩ or Space. */
const pointerClick = (element: HTMLElement, init: MouseEventInit = {}) =>
  fireEvent.click(element, { detail: 1, ...init });
const tabStops = () =>
  screen
    .getAllByRole("button")
    .filter((element) => element.getAttribute("tabindex") !== "-1")
    .map((element) => element.getAttribute("aria-label") ?? element.textContent);

test("the chat list is one Tab stop: the open chat and its own ••• button", () => {
  render(<ChatList chats={CHATS} current="c" />);
  assert.deepEqual(tabStops(), ["Search", "Charlie", "More for Charlie"]);
});

test("↑ ↓ Home and End move between chats without opening them", () => {
  const opened: string[] = [];
  render(<ChatList chats={CHATS} current="a" onOpen={(id) => opened.push(id)} />);
  act(() => row("Alpha").focus());
  fireEvent.keyDown(document.activeElement!, { key: "ArrowDown" });
  assert.equal(focused(), "Bravo");
  fireEvent.keyDown(document.activeElement!, { key: "End" });
  assert.equal(focused(), "Delta");
  fireEvent.keyDown(document.activeElement!, { key: "Home" });
  assert.equal(focused(), "Alpha");
  assert.deepEqual(opened, []);
});

test("typing a title moves to that chat", () => {
  render(<ChatList chats={CHATS} current="a" />);
  act(() => row("Alpha").focus());
  fireEvent.keyDown(document.activeElement!, { key: "d" });
  assert.equal(focused(), "Delta");
});

test("a plain click and ↩ open the chat and select nothing", () => {
  const opened: string[] = [];
  render(<ChatList chats={CHATS} onOpen={(id) => opened.push(id)} />);
  pointerClick(row("Bravo"));
  fireEvent.click(row("Charlie"), { detail: 0, metaKey: true });
  assert.deepEqual(opened, ["b", "c"]);
  assert.deepEqual(selectedTitles(), []);
});

test("⌘-click toggles a chat without opening it, and two selected show the bar", () => {
  const opened: string[] = [];
  render(<ChatList chats={CHATS} onOpen={(id) => opened.push(id)} />);
  pointerClick(row("Alpha"), { metaKey: true });
  assert.deepEqual(selectedTitles(), ["Alpha"]);
  assert.equal(
    screen.queryByRole("group", { name: "Selected chats" }),
    null,
    "one chat is not a bulk selection",
  );
  pointerClick(row("Charlie"), { metaKey: true });
  assert.deepEqual(selectedTitles(), ["Alpha", "Charlie"]);
  assert.equal(screen.getByRole("status").textContent, "2 selected");
  assert.equal(row("Charlie").getAttribute("aria-description"), "Selected");
  pointerClick(row("Alpha"), { metaKey: true });
  assert.deepEqual(selectedTitles(), ["Charlie"]);
  assert.deepEqual(opened, []);
});

test("Shift-click selects a range from the anchor, and a second range replaces the first", () => {
  render(<ChatList chats={CHATS} />);
  pointerClick(row("Bravo"), { metaKey: true });
  pointerClick(row("Delta"), { shiftKey: true });
  assert.deepEqual(selectedTitles(), ["Bravo", "Charlie", "Delta"]);
  pointerClick(row("Alpha"), { shiftKey: true });
  assert.deepEqual(selectedTitles(), ["Alpha", "Bravo"]);
});

test("Shift+↓ extends the selection from the focused chat, and Escape clears it", () => {
  render(<ChatList chats={CHATS} current="a" />);
  act(() => row("Bravo").focus());
  fireEvent.keyDown(document.activeElement!, { key: "ArrowDown", shiftKey: true });
  fireEvent.keyDown(document.activeElement!, { key: "ArrowDown", shiftKey: true });
  assert.equal(focused(), "Delta");
  assert.deepEqual(selectedTitles(), ["Bravo", "Charlie", "Delta"]);
  fireEvent.keyDown(document.activeElement!, { key: "ArrowUp", shiftKey: true });
  assert.deepEqual(selectedTitles(), ["Bravo", "Charlie"]);
  fireEvent.keyDown(document.activeElement!, { key: "Escape" });
  assert.deepEqual(selectedTitles(), []);
  assert.equal(screen.queryByRole("group", { name: "Selected chats" }), null);
});

test("the bar's Delete acts on every selected chat, and deleted chats leave the selection", async () => {
  let deleted: readonly string[] = [];
  const { rerender } = render(<ChatList chats={CHATS} onBulkDelete={(ids) => (deleted = ids)} />);
  pointerClick(row("Alpha"), { metaKey: true });
  pointerClick(row("Charlie"), { shiftKey: true });
  fireEvent.click(screen.getByRole("button", { name: "Delete" }));
  assert.deepEqual([...deleted].sort(), ["a", "b", "c"]);
  rerender(
    <ChatList
      chats={CHATS.filter((chat) => !deleted.includes(chat.id))}
      onBulkDelete={(ids) => (deleted = ids)}
    />,
  );
  assert.deepEqual(selectedTitles(), []);
  assert.equal(screen.queryByRole("group", { name: "Selected chats" }), null);
});

test("when the focused chat is removed, focus moves to the chat that took its place", async () => {
  const { rerender } = render(<ChatList chats={CHATS} current="a" />);
  act(() => row("Bravo").focus());
  rerender(<ChatList chats={CHATS.filter((chat) => chat.id !== "b")} current="a" />);
  await act(() => Promise.resolve());
  assert.equal(focused(), "Charlie");
});

test("a delete that fails part way stops there, says how many went, and keeps the rest selected", async () => {
  const removed: string[] = [];
  let message = "";
  let chats = CHATS;
  const remove = async (id: string) => {
    if (id === "c") throw new Error("The disk is full.");
    removed.push(id);
  };
  const onBulkDelete = async (ids: readonly string[]) => {
    const result = await runInOrder(ids, remove);
    if (result.error)
      message = bulkFailureMessage("Deleted", result, ids.length, (result.error as Error).message);
    chats = chats.filter((chat) => !result.done.includes(chat.id));
  };
  const view = () => <ChatList chats={chats} onBulkDelete={(ids) => void onBulkDelete(ids)} />;
  const { rerender } = render(view());
  pointerClick(row("Alpha"), { metaKey: true });
  pointerClick(row("Delta"), { shiftKey: true });
  await act(async () => {
    fireEvent.click(screen.getByRole("button", { name: "Delete" }));
  });
  assert.deepEqual(removed, ["a", "b"], "nothing after the failure is tried");
  assert.equal(message, "Deleted 2 of 4; The disk is full.");
  rerender(view());
  assert.deepEqual(selectedTitles(), ["Charlie", "Delta"]);
  assert.equal(screen.getByRole("status").textContent, "2 selected");
});

function makeManyChats(count: number): Chat[] {
  return Array.from({ length: count }, (_, index) => ({
    id: `chat-${index}`,
    title: `Thread ${index}`,
  }));
}

function VirtualizedChatListHarness({
  chats,
  current,
  onBulkDelete = () => {},
}: {
  chats: Chat[];
  current?: string;
  onBulkDelete?: (ids: readonly string[]) => void;
}) {
  const rovingRef = React.useRef<HTMLDivElement>(null);
  const scrollRef = React.useRef<HTMLDivElement>(null);
  useRovingRows(rovingRef);
  useSidebarVirtualHomeEnd(rovingRef);
  const selectableIds = React.useMemo(() => chats.map((chat) => chat.id), [chats]);
  const selection = useRowSelection(rovingRef, {
    enabled: true,
    platform: "darwin",
    selectableIds,
    activeId: current,
  });
  return (
    <TooltipProvider>
      <div ref={rovingRef}>
        <div ref={scrollRef} data-sidebar-scroll="" style={{ height: 760, overflowY: "auto" }}>
          <VirtualizedSidebarChatList
            items={chats}
            getItemKey={(chat) => chat.id}
            activeKey={current ?? null}
            scrollContainerRef={scrollRef}
            renderItem={(chat) => (
              <ChatRow
                key={chat.id}
                title={chat.title}
                status={{ state: "idle", unread: false }}
                selected={chat.id === current}
                menu={menu}
                selectId={chat.id}
                inSelection={selection.has(chat.id)}
                onOpen={() => {}}
              />
            )}
          />
        </div>
        {selection.ids.length >= 2 ? (
          <SelectionBar
            count={selection.ids.length}
            onDelete={() => onBulkDelete(selection.ids)}
            onClear={selection.clear}
          />
        ) : null}
      </div>
    </TooltipProvider>
  );
}

test("computeSidebarVirtualWindow bounds visible slices and mounts zero rows for off-screen lists", () => {
  assert.deepEqual(
    computeSidebarVirtualWindow({
      itemCount: 0,
      scrollTop: 0,
      viewportHeight: 760,
      listOffsetTop: 0,
    }),
    { startIndex: 0, endIndex: 0, topPaddingPx: 0, bottomPaddingPx: 0, totalHeightPx: 0 },
  );

  // 2,000 items at scrollTop 0 -> 20 visible + 8 overscan = 28 mounted rows.
  const top = computeSidebarVirtualWindow({
    itemCount: 2000,
    scrollTop: 0,
    viewportHeight: 760,
    listOffsetTop: 0,
    overscan: 8,
  });
  assert.equal(top.startIndex, 0);
  assert.equal(top.endIndex, 28);
  assert.equal(top.topPaddingPx, 0);
  assert.equal(top.bottomPaddingPx, (2000 - 28) * SIDEBAR_CHAT_ROW_STRIDE_PX);

  // List positioned far below viewport mounts zero rows while preserving total height.
  const below = computeSidebarVirtualWindow({
    itemCount: 500,
    scrollTop: 0,
    viewportHeight: 760,
    listOffsetTop: 5000,
    overscan: 8,
  });
  assert.equal(below.startIndex, 0);
  assert.equal(below.endIndex, 0);
  assert.ok(below.totalHeightPx > 18_000);

  // List positioned far above current scrollTop also mounts zero rows.
  const above = computeSidebarVirtualWindow({
    itemCount: 50,
    scrollTop: 10_000,
    viewportHeight: 760,
    listOffsetTop: 0,
    overscan: 8,
  });
  assert.equal(above.startIndex, 0);
  assert.equal(above.endIndex, 0);
});

test("virtualized sidebar chat lists keep DOM node counts bounded for 500 and 2,000 chats and scroll smoothly", () => {
  for (const count of [500, 2000]) {
    const chats = makeManyChats(count);
    const { container } = render(<VirtualizedChatListHarness chats={chats} current="chat-0" />);

    const renderedRows = container.querySelectorAll("[data-roving-row]").length;
    const totalDomNodes = container.querySelectorAll("*").length;
    assert.ok(
      renderedRows >= 20 && renderedRows <= 40,
      `expected ~28 rendered rows for N=${count}, got ${renderedRows}`,
    );
    assert.ok(
      totalDomNodes < 450,
      `expected bounded DOM nodes (<450) for N=${count}, got ${totalDomNodes}`,
    );
    assert.ok(screen.getByRole("button", { name: "Thread 0" }));
    assert.equal(screen.queryByRole("button", { name: `Thread ${count - 1}` }), null);

    // Scroll to the middle of the list and confirm the window shifts cleanly.
    const scrollEl = container.querySelector<HTMLElement>("[data-sidebar-scroll]")!;
    const targetIndex = Math.floor(count / 2);
    act(() => {
      scrollEl.scrollTop = targetIndex * SIDEBAR_CHAT_ROW_STRIDE_PX;
      fireEvent.scroll(scrollEl);
    });
    assert.ok(screen.getByRole("button", { name: `Thread ${targetIndex}` }));
    assert.equal(screen.queryByRole("button", { name: "Thread 0" }), null);
    const scrolledRows = container.querySelectorAll("[data-roving-row]").length;
    assert.ok(
      scrolledRows >= 20 && scrolledRows <= 45,
      `expected bounded rows after scroll for N=${count}, got ${scrolledRows}`,
    );
    cleanup();
  }
});

test("virtualized sidebar list preserves ArrowDown/ArrowUp, End/Home, and cross-scroll Shift-range selection", async () => {
  const chats = makeManyChats(500);
  let deletedIds: readonly string[] = [];
  const { container, rerender } = render(
    <VirtualizedChatListHarness
      chats={chats}
      current="chat-0"
      onBulkDelete={(ids) => {
        deletedIds = ids;
      }}
    />,
  );

  // Roving keyboard nav moves down and End/Home jump across the full 500-item list.
  const firstRow = row("Thread 0");
  act(() => firstRow.focus());
  fireEvent.keyDown(document.activeElement!, { key: "ArrowDown" });
  assert.equal(focused(), "Thread 1");

  act(() => {
    fireEvent.keyDown(document.activeElement!, { key: "End" });
  });
  assert.equal(focused(), "Thread 499");

  act(() => {
    fireEvent.keyDown(document.activeElement!, { key: "Home" });
  });
  assert.equal(focused(), "Thread 0");

  // Multi-select chat-0, scroll far down (unmounting off-screen rows while keeping the focused anchor pinned until focus moves), and Shift-click chat-200.
  pointerClick(row("Thread 0"), { metaKey: true });
  const scrollEl = container.querySelector<HTMLElement>("[data-sidebar-scroll]")!;
  act(() => {
    scrollEl.scrollTop = 200 * SIDEBAR_CHAT_ROW_STRIDE_PX;
    fireEvent.scroll(scrollEl);
  });
  assert.equal(screen.queryByRole("button", { name: "Thread 1" }), null);
  pointerClick(row("Thread 200"), { shiftKey: true });
  assert.equal(screen.queryByRole("button", { name: "Thread 0" }), null);
  assert.equal(screen.getByRole("status").textContent, "201 selected");

  fireEvent.click(screen.getByRole("button", { name: "Delete" }));
  assert.equal(deletedIds.length, 201);
  assert.equal(deletedIds[0], "chat-0");
  assert.equal(deletedIds[200], "chat-200");

  // Removing a selected chat from the canonical list still prunes it from the selection.
  rerender(
    <VirtualizedChatListHarness
      chats={chats.filter((chat) => chat.id !== "chat-100")}
      current="chat-0"
    />,
  );
  assert.equal(screen.getByRole("status").textContent, "200 selected");
});

test("scrolling a focused row past the virtual window boundary preserves its exact DOM node and focus", async () => {
  const chats = makeManyChats(500);
  const { container } = render(<VirtualizedChatListHarness chats={chats} current="chat-0" />);
  const scrollEl = container.querySelector<HTMLElement>("[data-sidebar-scroll]")!;

  const firstButton = row("Thread 0");
  act(() => firstButton.focus());
  assert.equal(document.activeElement === firstButton, true);

  // Wheel-scroll far past windowRange.startIndex so row 0 transitions from in-window to pinned.
  act(() => {
    scrollEl.scrollTop = 250 * SIDEBAR_CHAT_ROW_STRIDE_PX;
    fireEvent.scroll(scrollEl);
  });
  await act(() => Promise.resolve());
  assert.equal(screen.queryByRole("button", { name: "Thread 1" }), null);
  assert.ok(screen.getByRole("button", { name: "Thread 250" }));
  assert.equal(
    document.activeElement === firstButton,
    true,
    "focused row must keep exact DOM node identity and focus when scrolled above the window",
  );

  // Scroll back to the top so row 0 transitions from pinned back to in-window.
  act(() => {
    scrollEl.scrollTop = 0;
    fireEvent.scroll(scrollEl);
  });
  await act(() => Promise.resolve());
  assert.ok(screen.getByRole("button", { name: "Thread 1" }));
  assert.equal(
    document.activeElement === firstButton,
    true,
    "focused row must keep exact DOM node identity and focus when scrolled back into the window",
  );
});
