import "../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import * as React from "react";
import {
  AlertDialog,
  Dialog,
  DismissHoverSurfaces,
  HoverCard,
  HoverCardContent,
  HoverCardTrigger,
  Popover,
  PopoverContent,
  PopoverTrigger,
  ScrollArea,
  TooltipProvider,
  useScrollAreaContentGrowth,
} from "./ui";
import { Tooltip } from "./ui-primitives";

afterEach(() => cleanup());

const CLIENT_HEIGHT = 400;

/**
 * Gives the transcript scrollport real-looking geometry: a content height the
 * test grows chunk by chunk, and a scroll offset that clamps like a browser's.
 * `scrollTo` with smooth behaviour is recorded but does not move; the test
 * decides where the animation lands.
 */
function scrollport(viewport = document.querySelector<HTMLElement>("[data-scroll-top]")) {
  assert.ok(viewport, "the transcript scrolls in its own scrollport");
  let height = 2_000;
  let top = height - CLIENT_HEIGHT;
  const clamp = (value: number) => Math.max(0, Math.min(value, height - CLIENT_HEIGHT));
  const smoothTargets: number[] = [];
  Object.defineProperty(viewport, "scrollHeight", { configurable: true, get: () => height });
  Object.defineProperty(viewport, "clientHeight", { configurable: true, get: () => CLIENT_HEIGHT });
  Object.defineProperty(viewport, "scrollTop", {
    configurable: true,
    get: () => top,
    set: (value: number) => {
      top = clamp(value);
    },
  });
  viewport.scrollTo = ((options: ScrollToOptions) => {
    if (options.behavior === "smooth") smoothTargets.push(options.top ?? top);
    else top = clamp(options.top ?? top);
  }) as typeof viewport.scrollTo;
  return {
    viewport,
    smoothTargets,
    top: () => top,
    bottom: () => height - CLIENT_HEIGHT,
    grow: (by: number) => {
      height += by;
    },
    /** The engine moves the viewport (user scroll or a landing animation). */
    moveTo: (value: number) => {
      top = clamp(value);
      fireEvent.scroll(viewport);
    },
    following: () => viewport.dataset.follow === "true",
  };
}

function Transcript({ chunks, streaming = true }: { chunks: number; streaming?: boolean }) {
  return (
    <ScrollArea
      autoScrollToBottom
      autoScrollDeps={[chunks]}
      showScrollToBottomButton
      streaming={streaming}
    >
      {Array.from({ length: chunks }, (_, index) => (
        <p key={index}>chunk {index}</p>
      ))}
    </ScrollArea>
  );
}

const wait = (ms: number) => act(() => new Promise<void>((resolve) => setTimeout(resolve, ms)));

/**
 * A wheel event stamped with an explicit gesture time, so momentum windows are
 * decided by the timeline the test describes rather than by real waits.
 */
function wheel(
  target: Element,
  { deltaY, deltaX = 0, at }: { deltaY: number; deltaX?: number; at: number },
) {
  const { WheelEvent: DomWheelEvent } = window as unknown as typeof globalThis;
  const event = new DomWheelEvent("wheel", { deltaY, deltaX, bubbles: true, cancelable: true });
  Object.defineProperty(event, "timeStamp", { value: at });
  act(() => {
    target.dispatchEvent(event);
  });
  return event;
}

test("a streaming reply keeps the transcript on its last line, before the next paint", () => {
  const view = render(<Transcript chunks={1} />);
  const port = scrollport();
  for (let chunk = 2; chunk <= 50; chunk += 1) {
    // Lists and tables grow by whole rows; plain text by a line.
    port.grow(chunk % 7 === 0 ? 180 : 22);
    view.rerender(<Transcript chunks={chunk} />);
    // No frame has run yet: the settle happens in the layout pass itself.
    assert.equal(port.top(), port.bottom(), `pinned after chunk ${chunk}`);
  }
  assert.equal(port.following(), true);
});

test("a wheel-up keeps the reader's place while the reply grows, and the jump lands at the true bottom", async () => {
  const view = render(<Transcript chunks={1} />);
  const port = scrollport();
  fireEvent.wheel(port.viewport, { deltaY: -120 });
  port.moveTo(300);
  assert.equal(port.following(), false);

  for (let chunk = 2; chunk <= 20; chunk += 1) {
    port.grow(40);
    view.rerender(<Transcript chunks={chunk} />);
  }
  await wait(50);
  assert.equal(port.top(), 300, "growth never pulls the reader back down");

  const jump = await screen.findByRole("button", { name: "Scroll to bottom" });
  fireEvent.click(jump);
  assert.equal(port.top(), port.bottom(), "while streaming the jump snaps to the true bottom");
  assert.equal(port.following(), true);

  port.grow(60);
  view.rerender(<Transcript chunks={21} />);
  assert.equal(port.top(), port.bottom(), "and the next chunk stays pinned");
  await wait(0);
  assert.equal(screen.queryByRole("button", { name: "Scroll to bottom" }), null);
});

test("a smooth jump that lands short of content added mid-animation is corrected", async () => {
  const view = render(<Transcript chunks={1} streaming={false} />);
  const port = scrollport();
  fireEvent.wheel(port.viewport, { deltaY: -120 });
  port.moveTo(200);

  fireEvent.click(await screen.findByRole("button", { name: "Scroll to bottom" }));
  assert.equal(port.smoothTargets.length, 1, "an idle jump animates");
  const bottomWhenClicked = port.bottom();

  // Content arrives while the animation runs; the jump does not fight it, and
  // the animation ends where the bottom used to be.
  port.grow(300);
  view.rerender(<Transcript chunks={2} streaming={false} />);
  port.moveTo(bottomWhenClicked);
  assert.ok(port.top() < port.bottom());
  fireEvent(port.viewport, new Event("scrollend"));

  assert.equal(port.top(), port.bottom());
  assert.equal(port.following(), true);
});

test("a smooth jump still corrects when the content added mid-animation is within the re-arm band", async () => {
  const view = render(<Transcript chunks={1} streaming={false} />);
  const port = scrollport();
  fireEvent.wheel(port.viewport, { deltaY: -120 });
  port.moveTo(200);

  fireEvent.click(await screen.findByRole("button", { name: "Scroll to bottom" }));
  const bottomWhenClicked = port.bottom();

  // A single short line arrives, so the animation's last frames already sit
  // close to the new bottom before it stops at the old one.
  port.grow(30);
  view.rerender(<Transcript chunks={2} streaming={false} />);
  port.moveTo(bottomWhenClicked - 10);
  port.moveTo(bottomWhenClicked);
  assert.ok(port.top() < port.bottom());
  fireEvent(port.viewport, new Event("scrollend"));

  assert.equal(port.top(), port.bottom(), "the view does not rest a line short while following");
  assert.equal(port.following(), true);
});

test("with Reduce Motion the jump lands at the bottom at once", async () => {
  document.documentElement.dataset.reduceMotion = "true";
  try {
    render(<Transcript chunks={1} streaming={false} />);
    const port = scrollport();
    fireEvent.wheel(port.viewport, { deltaY: -120 });
    port.moveTo(200);

    fireEvent.click(await screen.findByRole("button", { name: "Scroll to bottom" }));
    assert.deepEqual(port.smoothTargets, [], "no animated scroll");
    assert.equal(port.top(), port.bottom());
    assert.equal(port.following(), true);
  } finally {
    delete document.documentElement.dataset.reduceMotion;
  }
});

test("wheel momentum from before a jump neither breaks follow nor drags the view", async () => {
  render(<Transcript chunks={1} />);
  const port = scrollport();
  wheel(port.viewport, { deltaY: -120, at: 1_000 });
  port.moveTo(300);
  // The trackpad keeps coasting while the reader reaches for the jump button.
  for (let tick = 1; tick <= 5; tick += 1)
    wheel(port.viewport, { deltaY: -20, at: 1_000 + tick * 40 });
  fireEvent.click(await screen.findByRole("button", { name: "Scroll to bottom" }));
  assert.equal(port.top(), port.bottom());

  const coasting = wheel(port.viewport, { deltaY: -10, at: 1_240 });
  assert.equal(coasting.defaultPrevented, true, "a coasting tick is swallowed");
  assert.equal(port.following(), true);

  // A fresh gesture after the wheel goes quiet is the reader's intent again.
  wheel(port.viewport, { deltaY: -120, at: 1_600 });
  assert.equal(port.following(), false);
});

test("a sideways pan over a wide table or code block leaves follow alone", () => {
  render(<Transcript chunks={1} />);
  const port = scrollport();
  wheel(port.viewport, { deltaY: -6, deltaX: -140, at: 1_000 });
  assert.equal(port.following(), true);
  wheel(port.viewport, { deltaY: -120, deltaX: -20, at: 2_000 });
  assert.equal(port.following(), false, "a mostly vertical gesture still reads back");
});

test("a scrollbar press keeps follow until the thumb is dragged away, and re-arms on release near the end", () => {
  const view = render(<Transcript chunks={1} />);
  const port = scrollport();
  fireEvent.pointerDown(port.viewport);
  fireEvent.pointerUp(window);
  assert.equal(
    port.following(),
    true,
    "a click on the scrollbar is not a reason to stop following",
  );
  assert.equal(port.viewport.style.overflowAnchor, "none", "following owns the bottom edge");

  fireEvent.pointerDown(port.viewport);
  port.moveTo(port.bottom() - 500);
  assert.equal(port.following(), false);
  assert.equal(
    port.viewport.style.overflowAnchor,
    "",
    "a reader away from the end keeps scroll anchoring",
  );
  port.grow(80);
  view.rerender(<Transcript chunks={2} />);
  assert.equal(port.top(), port.bottom() - 580, "growth does not pull the held thumb down");

  port.moveTo(port.bottom() - 10);
  assert.equal(port.following(), false, "still held: no re-arm yet");
  fireEvent.pointerUp(window);
  assert.equal(port.following(), true, "let go near the end");
});

test("focus moving to an earlier message is not snapped back to the bottom", () => {
  const view = render(<Transcript chunks={1} />);
  const port = scrollport();
  port.grow(40);
  view.rerender(<Transcript chunks={2} />);
  assert.equal(port.top(), port.bottom());
  // No wheel or key: the engine scrolls a focused earlier button into view.
  port.moveTo(200);
  assert.equal(port.following(), false);
  port.grow(120);
  view.rerender(<Transcript chunks={3} />);
  assert.equal(port.top(), 200, "the focused message stays in view");
});

test("a reading key on the page body only stops following in the pane pressed last", () => {
  render(
    <>
      <ScrollArea autoScrollToBottom>
        <p>Left pane</p>
      </ScrollArea>
      <ScrollArea autoScrollToBottom>
        <p>Right pane</p>
      </ScrollArea>
    </>,
  );
  const [left, right] = [...document.querySelectorAll<HTMLElement>("[data-scroll-top]")];
  const leftPort = scrollport(left);
  const rightPort = scrollport(right);
  fireEvent.pointerDown(screen.getByText("Right pane"));
  fireEvent.pointerUp(window);
  fireEvent.keyDown(document.body, { key: "PageUp" });
  assert.equal(rightPort.following(), false);
  assert.equal(leftPort.following(), true);
});

test("scrolling inside a code block that can still scroll up leaves follow alone", () => {
  render(
    <ScrollArea autoScrollToBottom>
      <pre data-testid="code" style={{ overflowY: "auto" }}>
        long code
      </pre>
    </ScrollArea>,
  );
  const port = scrollport();
  const code = screen.getByTestId("code");
  Object.defineProperty(code, "scrollHeight", { configurable: true, get: () => 600 });
  Object.defineProperty(code, "clientHeight", { configurable: true, get: () => 200 });
  Object.defineProperty(code, "scrollTop", { configurable: true, get: () => 120, set: () => {} });

  fireEvent.wheel(code, { deltaY: -120 });
  assert.equal(port.following(), true, "the code block consumed that wheel");

  Object.defineProperty(code, "scrollTop", { configurable: true, get: () => 0, set: () => {} });
  fireEvent.wheel(code, { deltaY: -120 });
  assert.equal(
    port.following(),
    false,
    "once the code block is at its top, the transcript scrolls",
  );
});

test("reading keys break follow; typing in a field does not", () => {
  render(
    <ScrollArea autoScrollToBottom footer={<textarea aria-label="Message" />}>
      <button type="button">Copy</button>
    </ScrollArea>,
  );
  const port = scrollport();
  fireEvent.keyDown(screen.getByRole("textbox", { name: "Message" }), { key: "PageUp" });
  assert.equal(port.following(), true);

  fireEvent.keyDown(screen.getByRole("button", { name: "Copy" }), { key: "End" });
  assert.equal(port.following(), true, "a key toward the end is not a reason to stop following");

  // Shift+Space presses the focused button instead of scrolling up.
  fireEvent.keyDown(screen.getByRole("button", { name: "Copy" }), { key: " ", shiftKey: true });
  assert.equal(port.following(), true, "pressing a button is not reading upward");

  fireEvent.keyDown(screen.getByRole("button", { name: "Copy" }), { key: "PageUp" });
  assert.equal(port.following(), false);
});

test("follow re-arms only when the reader comes back down near the end", () => {
  render(<Transcript chunks={1} />);
  const port = scrollport();
  fireEvent.wheel(port.viewport, { deltaY: -120 });
  port.moveTo(port.bottom() - 30);
  assert.equal(port.following(), false, "a small nudge up still counts as reading back");

  port.moveTo(port.bottom() - 200);
  port.moveTo(port.bottom() - 100);
  assert.equal(port.following(), false, "coming back down but not near the end");

  port.moveTo(port.bottom() - 20);
  assert.equal(port.following(), true, "within 40px of the end, heading down");
});

test("the transcript reserves room for the overlaid toolbar, composer, and floating chrome", () => {
  // Toolbar and footer float over the scrollport, so its padding must clear
  // their measured height, plus any chrome floating above the composer.
  const original = HTMLElement.prototype.getBoundingClientRect;
  HTMLElement.prototype.getBoundingClientRect = function (this: HTMLElement) {
    const height = Number((this.firstElementChild as HTMLElement | null)?.dataset.height ?? 0);
    return { ...original.call(this), height } as DOMRect;
  };
  try {
    render(
      <ScrollArea
        autoScrollToBottom
        scrollContentBottomOffset={56}
        toolbar={<header data-height="52">Chat title</header>}
        footer={<div data-height="120">Composer</div>}
      >
        <p>Last transcript row</p>
      </ScrollArea>,
    );
    const viewport = document.querySelector<HTMLElement>("[data-scroll-top]");
    assert.ok(viewport);
    assert.equal(viewport.style.paddingTop, "52px");
    assert.equal(viewport.style.paddingBottom, "176px");
    assert.equal(
      viewport.contains(screen.getByText("Composer")),
      false,
      "the composer is not scrolled away",
    );
    assert.equal(viewport.contains(screen.getByText("Chat title")), false);
  } finally {
    HTMLElement.prototype.getBoundingClientRect = original;
  }
});

test("growth deferred during a scrollbar hold snaps to the new bottom on release without movement", () => {
  const view = render(<Transcript chunks={1} />);
  const port = scrollport();
  // Start with the scrollbar held at the bottom.
  fireEvent.pointerDown(port.viewport);
  const initialBottom = port.bottom();

  // Content grows while the thumb is still pressed, deferring the snap.
  port.grow(200);
  view.rerender(<Transcript chunks={2} />);
  // The viewport should still be at the old bottom, not snapped (held blocks snap).
  assert.equal(port.top(), initialBottom, "held thumb deferred the growth snap");

  // Release without moving the thumb.
  fireEvent.pointerUp(window);
  // Now the viewport should snap to the new bottom.
  assert.equal(port.top(), port.bottom(), "release snaps to the new bottom after deferred growth");
  assert.equal(port.following(), true, "follow is still active after the snap");
});

test("content growth between scrollbar press and first drag does not pin the viewport", () => {
  const view = render(<Transcript chunks={1} />);
  const port = scrollport();
  // Start with the scrollbar held at the bottom.
  fireEvent.pointerDown(port.viewport);
  const initialBottom = port.bottom();

  // Content grows while the thumb is still pressed (before any movement).
  port.grow(200);
  view.rerender(<Transcript chunks={2} />);
  // The viewport should not have snapped to the new bottom while held.
  assert.equal(port.top(), initialBottom, "held thumb blocks growth snap");

  // Now drag the thumb upward while still held.
  port.moveTo(port.bottom() - 300);
  assert.equal(port.following(), false, "dragging away from the end disables follow");

  // Release and verify the drag was effective.
  fireEvent.pointerUp(window);
  assert.equal(port.top(), port.bottom() - 300, "the drag moved the viewport away from the bottom");
});

test("reading keys in a focused nested scrollable element leave transcript follow alone", () => {
  const view = render(
    <ScrollArea autoScrollToBottom autoScrollDeps={[1]}>
      <div data-testid="nested" style={{ overflowY: "auto" }} tabIndex={0}>
        nested content
      </div>
    </ScrollArea>,
  );
  const port = scrollport();
  const nested = screen.getByTestId("nested");
  Object.defineProperty(nested, "scrollHeight", { configurable: true, get: () => 600 });
  Object.defineProperty(nested, "clientHeight", { configurable: true, get: () => 200 });
  Object.defineProperty(nested, "scrollTop", { configurable: true, get: () => 300, set: () => {} });

  // Focus the nested element and press PageUp; it can scroll up.
  nested.focus();
  fireEvent.keyDown(nested, { key: "PageUp" });
  assert.equal(
    port.following(),
    true,
    "the nested element consumed the PageUp; transcript follow unchanged",
  );

  // Grow content and verify transcript follows.
  port.grow(80);
  view.rerender(
    <ScrollArea autoScrollToBottom autoScrollDeps={[2]}>
      <div data-testid="nested" style={{ overflowY: "auto" }} tabIndex={0}>
        nested content
      </div>
    </ScrollArea>,
  );
  assert.equal(port.top(), port.bottom(), "transcript stays pinned even after nested scroll");
});

test("the jump button is centred on the chat column the composer uses, not on the scrollport box", async () => {
  // Quick View insets `.chat-content-column` and a classic scrollbar narrows
  // the footer; the button must share both, so it is positioned against a
  // column wrapper that floats over the scrollport beside the footer (#485).
  const Chat = ({ footer }: { footer?: React.ReactNode }) => (
    <ScrollArea
      autoScrollToBottom
      showScrollToBottomButton
      alignFooterToScrollContent
      footer={footer}
    >
      <p>chunk</p>
    </ScrollArea>
  );
  const view = render(<Chat />);
  const port = scrollport();
  Object.defineProperty(port.viewport, "offsetWidth", { configurable: true, get: () => 415 });
  Object.defineProperty(port.viewport, "clientWidth", { configurable: true, get: () => 400 });
  // Adding the footer re-measures, so the 15px gutter is picked up.
  view.rerender(
    <Chat footer={<div className="aiden-dock-inset chat-content-column">Composer</div>} />,
  );
  fireEvent.wheel(port.viewport, { deltaY: -120 });
  port.moveTo(200);

  const jump = await screen.findByRole("button", { name: "Scroll to bottom" });
  const column = jump.parentElement;
  assert.ok(column, "the button has a positioning wrapper");
  assert.ok(
    column.classList.contains("chat-content-column"),
    "the button is positioned against the chat column",
  );
  assert.equal(
    port.viewport.contains(column),
    false,
    "the column floats over the scrollport, like the footer",
  );
  const layer = column.parentElement;
  const footerLayer = screen.getByText("Composer").parentElement;
  assert.ok(layer && footerLayer);
  assert.equal(
    layer.style.insetInlineEnd,
    footerLayer.style.insetInlineEnd,
    "the button layer keeps the footer's scrollbar gutter",
  );
  assert.equal(footerLayer.style.insetInlineEnd, "15px");
  assert.equal(jump.tabIndex, 0, "still reachable by keyboard");
});

test("small scrolls chained from an embedded frame keep the reader's place while the reply grows", () => {
  const EmbeddedTranscript = ({ chunks }: { chunks: number }) => (
    <ScrollArea autoScrollToBottom autoScrollDeps={[chunks]} streaming>
      <iframe title="Interactive visual" sandbox="allow-scripts" />
      <p>Reply chunk {chunks}</p>
    </ScrollArea>
  );
  const view = render(<EmbeddedTranscript chunks={1} />);
  const port = scrollport();
  port.grow(40);
  view.rerender(<EmbeddedTranscript chunks={2} />);
  const initialBottom = port.bottom();

  // Input inside a sandboxed frame never reaches the host's wheel listeners.
  // Only the scroll chained out to the transcript is observable here.
  port.moveTo(initialBottom - 0.5);
  port.moveTo(initialBottom - 1);
  port.moveTo(initialBottom - 1.5);
  assert.equal(port.following(), false, "fractional upward movement accumulates");
  port.grow(60);
  view.rerender(<EmbeddedTranscript chunks={3} />);
  assert.equal(port.top(), initialBottom - 1.5, "the next layout does not undo that scroll");

  port.moveTo(port.bottom());
  assert.equal(port.following(), true, "returning to the end resumes follow");
});

test("small chained scrolls add up even when a streaming chunk lands between them", () => {
  const EmbeddedTranscript = ({ chunks }: { chunks: number }) => (
    <ScrollArea autoScrollToBottom autoScrollDeps={[chunks]} streaming>
      <iframe title="Interactive visual" sandbox="allow-scripts" />
      <p>Reply chunk {chunks}</p>
    </ScrollArea>
  );
  const view = render(<EmbeddedTranscript chunks={1} />);
  const port = scrollport();
  port.grow(40);
  view.rerender(<EmbeddedTranscript chunks={2} />);

  port.moveTo(port.bottom() - 0.5);
  port.moveTo(port.bottom() - 1);
  assert.equal(port.following(), true, "one pixel up is not yet a decision to read");
  // A chunk arrives mid-gesture and the still-following view snaps to it.
  port.grow(60);
  view.rerender(<EmbeddedTranscript chunks={3} />);
  assert.equal(port.top(), port.bottom());
  port.moveTo(port.bottom() - 0.5);
  assert.equal(port.following(), false, "the movement before the chunk still counts");
  const place = port.top();
  port.grow(60);
  view.rerender(<EmbeddedTranscript chunks={4} />);
  assert.equal(port.top(), place, "the next chunk leaves the reader's place alone");
});

test("opening another chat starts small upward movement over", () => {
  const Chat = ({ chat, chunks }: { chat: string; chunks: number }) => (
    <ScrollArea autoScrollToBottom autoScrollDeps={[chunks]} autoScrollResetKey={chat} streaming>
      <iframe title="Interactive visual" sandbox="allow-scripts" />
      <p>
        {chat} chunk {chunks}
      </p>
    </ScrollArea>
  );
  const view = render(<Chat chat="first" chunks={1} />);
  const port = scrollport();
  port.grow(40);
  view.rerender(<Chat chat="first" chunks={2} />);
  port.moveTo(port.bottom() - 0.75);
  assert.equal(port.following(), true);

  port.grow(200);
  view.rerender(<Chat chat="second" chunks={1} />);
  assert.equal(port.top(), port.bottom(), "the new chat opens at its last line");
  port.moveTo(port.bottom() - 0.5);
  assert.equal(
    port.following(),
    true,
    "movement in the previous chat does not count toward this one",
  );
});

test("a content-height clamp after an embedded visual shrinks keeps live follow armed", () => {
  const view = render(<Transcript chunks={1} />);
  const port = scrollport();
  port.grow(40);
  view.rerender(<Transcript chunks={2} />);
  port.grow(-300);
  port.moveTo(port.bottom());
  assert.equal(
    port.following(),
    true,
    "the browser clamped the offset; no reader navigation occurred",
  );
  port.grow(80);
  view.rerender(<Transcript chunks={3} />);
  assert.equal(port.top(), port.bottom());
});

test("a body replacement stays reachable while the transcript and footer behind it are hidden", () => {
  render(
    <ScrollArea
      footer={<button type="button">Send message</button>}
      bodyReplacement={<button type="button">Back to main chat</button>}
    >
      <p>chunk 0</p>
    </ScrollArea>,
  );
  const hiddenAncestor = (element: Element) => element.closest("[inert], [aria-hidden='true']");
  const back = screen.getByRole("button", { name: "Back to main chat" });
  assert.equal(
    hiddenAncestor(back),
    null,
    "the replacement is not inside a hidden or inert subtree",
  );
  back.focus();
  assert.equal(document.activeElement, back);

  assert.ok(hiddenAncestor(screen.getByText("chunk 0")), "the transcript is hidden");
  assert.equal(
    screen.queryByRole("button", { name: "Send message" }),
    null,
    "the footer is hidden",
  );
});

test("hover cards and tooltips in a covered transcript stay closed, and the replacement's own still open", () => {
  // A link preview pinned open and a tooltip trigger, as the conversation renders them.
  const transcript = (
    <>
      <HoverCard open>
        <HoverCardTrigger asChild>
          <a href="https://example.com">example.com</a>
        </HoverCardTrigger>
        <HoverCardContent>Link preview</HoverCardContent>
      </HoverCard>
      <Tooltip content="Copy reply">
        <button type="button">Copy</button>
      </Tooltip>
    </>
  );
  const back = (
    <Tooltip content="Back to main chat (Esc)">
      <button type="button">Back to main chat</button>
    </Tooltip>
  );
  const view = render(
    <TooltipProvider delayDuration={0}>
      <ScrollArea>{transcript}</ScrollArea>
    </TooltipProvider>,
  );
  assert.ok(screen.getByText("Link preview"), "uncovered, the preview shows");
  fireEvent.focus(screen.getByRole("button", { name: "Copy" }));
  assert.ok(screen.getAllByText("Copy reply").length > 0, "uncovered, the tooltip shows");

  view.rerender(
    <TooltipProvider delayDuration={0}>
      <ScrollArea bodyReplacement={back}>{transcript}</ScrollArea>
    </TooltipProvider>,
  );
  assert.equal(
    screen.queryByText("Link preview"),
    null,
    "the preview no longer floats over the replacement",
  );
  assert.equal(screen.queryByText("Copy reply"), null, "nor does the tooltip");
  fireEvent.focus(screen.getByRole("button", { name: "Back to main chat" }));
  assert.ok(
    screen.getAllByText("Back to main chat (Esc)").length > 0,
    "the replacement's tooltip still shows",
  );
});

const copyReply = (
  <Tooltip content="Copies the reply">
    <button type="button">Copy reply</button>
  </Tooltip>
);
const surfacesOpenedFromTheTranscript: Array<[string, React.ReactNode]> = [
  [
    "a popover",
    <Popover open key="popover">
      <PopoverTrigger asChild>
        <button type="button">More</button>
      </PopoverTrigger>
      <PopoverContent>{copyReply}</PopoverContent>
    </Popover>,
  ],
  [
    "a dialog",
    <Dialog open onOpenChange={() => undefined} title="Reply details" key="dialog">
      {copyReply}
    </Dialog>,
  ],
  [
    "an alert dialog",
    <AlertDialog
      open
      onOpenChange={() => undefined}
      title="Delete reply?"
      confirmLabel="Delete"
      key="alert"
    >
      {copyReply}
    </AlertDialog>,
  ],
];

for (const [name, surface] of surfacesOpenedFromTheTranscript) {
  test(`${name} opened from a covered transcript is a surface of its own, and its tooltips show`, () => {
    render(
      <TooltipProvider delayDuration={0}>
        <ScrollArea bodyReplacement={<button type="button">Back to main chat</button>}>
          {surface}
        </ScrollArea>
      </TooltipProvider>,
    );
    fireEvent.focus(screen.getByRole("button", { name: "Copy reply" }));
    assert.ok(screen.getAllByText("Copies the reply").length > 0);
  });
}

test("a side panel floating over the conversation closes its open cards once, and the visible strip shows them again", () => {
  const transcript = (floating: boolean) => (
    <TooltipProvider delayDuration={0}>
      <DismissHoverSurfaces when={floating}>
        <HoverCard defaultOpen>
          <HoverCardTrigger asChild>
            <a href="https://example.com">example.com</a>
          </HoverCardTrigger>
          <HoverCardContent>Link preview</HoverCardContent>
        </HoverCard>
        <Tooltip content="Copy reply">
          <button type="button">Copy</button>
        </Tooltip>
      </DismissHoverSurfaces>
    </TooltipProvider>
  );
  const view = render(transcript(false));
  const copy = screen.getByRole("button", { name: "Copy" });
  fireEvent.focus(copy);
  assert.ok(screen.getByText("Link preview"), "before the panel floats, the preview is open");
  assert.ok(screen.getAllByText("Copy reply").length > 0, "and so is the tooltip");

  view.rerender(transcript(true));
  assert.equal(
    screen.queryByText("Link preview"),
    null,
    "the panel floating in closes the preview",
  );
  assert.equal(screen.queryByText("Copy reply"), null, "and the tooltip");

  fireEvent.blur(copy);
  fireEvent.focus(copy);
  assert.ok(
    screen.getAllByText("Copy reply").length > 0,
    "with the panel still floating, the strip's tooltip opens again",
  );
});

test("useScrollAreaContentGrowth pins synchronously before paint without autoScrollDeps changes", () => {
  function GrowableChild({ lines }: { lines: number }) {
    const notifyContentGrew = useScrollAreaContentGrowth();
    React.useLayoutEffect(() => {
      notifyContentGrew?.();
    }, [lines, notifyContentGrew]);
    return <div data-lines={lines} />;
  }

  let metrics = { scrollHeight: 500, clientHeight: 200, scrollTop: 300 };
  const originalScrollHeight = Object.getOwnPropertyDescriptor(
    HTMLElement.prototype,
    "scrollHeight",
  );
  const originalClientHeight = Object.getOwnPropertyDescriptor(
    HTMLElement.prototype,
    "clientHeight",
  );
  const originalScrollTop = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "scrollTop");
  Object.defineProperty(HTMLElement.prototype, "scrollHeight", {
    configurable: true,
    get() {
      return this.hasAttribute("data-scroll-restoration-id") ? metrics.scrollHeight : 0;
    },
  });
  Object.defineProperty(HTMLElement.prototype, "clientHeight", {
    configurable: true,
    get() {
      return this.hasAttribute("data-scroll-restoration-id") ? metrics.clientHeight : 0;
    },
  });
  Object.defineProperty(HTMLElement.prototype, "scrollTop", {
    configurable: true,
    get() {
      return this.hasAttribute("data-scroll-restoration-id") ? metrics.scrollTop : 0;
    },
    set(value: number) {
      if (this.hasAttribute("data-scroll-restoration-id")) metrics.scrollTop = value;
    },
  });

  try {
    const view = render(
      <ScrollArea
        scrollRestorationId="grow-test"
        autoScrollToBottom
        autoScrollDeps={[true]}
        streaming
      >
        <GrowableChild lines={1} />
      </ScrollArea>,
    );
    metrics = { ...metrics, scrollHeight: 720 };
    view.rerender(
      <ScrollArea
        scrollRestorationId="grow-test"
        autoScrollToBottom
        autoScrollDeps={[true]}
        streaming
      >
        <GrowableChild lines={2} />
      </ScrollArea>,
    );
    assert.equal(metrics.scrollTop, 720);
  } finally {
    if (originalScrollHeight)
      Object.defineProperty(HTMLElement.prototype, "scrollHeight", originalScrollHeight);
    else Reflect.deleteProperty(HTMLElement.prototype, "scrollHeight");
    if (originalClientHeight)
      Object.defineProperty(HTMLElement.prototype, "clientHeight", originalClientHeight);
    else Reflect.deleteProperty(HTMLElement.prototype, "clientHeight");
    if (originalScrollTop)
      Object.defineProperty(HTMLElement.prototype, "scrollTop", originalScrollTop);
    else Reflect.deleteProperty(HTMLElement.prototype, "scrollTop");
  }
});
