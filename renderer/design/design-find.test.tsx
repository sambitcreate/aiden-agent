// The find popover (⌘F on the design canvas, S192): a labelled dialog with a
// combobox over a listbox of frames.
import "../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import * as React from "react";
import { TooltipProvider } from "../components/ui";
import {
  emptyDesignCanvas,
  type DesignCanvas,
  type DesignFrame,
} from "../shared/design-canvas/schema";
import { DesignFindButton } from "./design-find";

afterEach(() => cleanup());

function frame(id: string, overrides: Partial<DesignFrame> = {}): DesignFrame {
  return {
    id,
    kind: "note",
    title: id,
    x: 0,
    y: 0,
    w: 200,
    h: 120,
    pageId: "page-1",
    createdBy: "person",
    ...overrides,
  };
}

const doc: DesignCanvas = {
  ...emptyDesignCanvas(),
  revision: 1,
  pages: [
    { id: "page-1", name: "Page 1" },
    { id: "page-2", name: "Checkout" },
  ],
  frames: [
    frame("pricing", {
      kind: "app",
      title: "Pricing",
      route: "/pricing",
      appRoot: ".",
      viewport: { width: 1280, height: 800 },
      scale: 0.25,
      x: 0,
    }),
    frame("plans", { title: "Plans", x: 400 }),
    frame("hero", { title: "Hero", x: 800 }),
    frame("cart", { title: "Cart", pageId: "page-2" }),
  ],
};

function Harness({
  onShow = () => undefined,
  onClosed = () => undefined,
  initiallyOpen = true,
}: {
  onShow?: (id: string) => void;
  onClosed?: () => void;
  initiallyOpen?: boolean;
}) {
  const [open, setOpen] = React.useState(initiallyOpen);
  const request = 1;
  return (
    <TooltipProvider>
      <DesignFindButton
        open={open}
        focusRequest={request}
        onOpenChange={setOpen}
        doc={doc}
        pageId="page-1"
        onShow={onShow}
        onClosed={onClosed}
      />
    </TooltipProvider>
  );
}

async function openFind(props: Parameters<typeof Harness>[0] = {}) {
  render(<Harness {...props} />);
  const dialog = await screen.findByRole("dialog", { name: "Find a frame" });
  const field = within(dialog).getByRole("combobox", { name: "Find a frame" });
  await waitFor(() => assert.equal(document.activeElement, field));
  return { dialog, field: field as HTMLInputElement };
}

const options = (dialog: HTMLElement) => within(dialog).queryAllByRole("option");
const active = (field: HTMLElement) =>
  document.getElementById(field.getAttribute("aria-activedescendant") ?? "")?.textContent ?? "";

test("the popover is a labelled dialog holding a combobox and a listbox", async () => {
  const { dialog, field } = await openFind();
  const listbox = within(dialog).getByRole("listbox", { name: "Frames" });
  assert.equal(field.getAttribute("aria-controls"), listbox.id);
  assert.equal(field.getAttribute("aria-expanded"), "true");
  assert.equal(options(dialog).length, 4);
});

test("typing filters rows and announces the count after typing pauses", async () => {
  const { dialog, field } = await openFind();
  fireEvent.change(field, { target: { value: "pric" } });
  assert.deepEqual(
    options(dialog).map((option) => option.textContent?.startsWith("Pricing")),
    [true],
  );
  const status = within(dialog).getByRole("status");
  assert.equal(status.textContent, "", "not yet: typing hasn't paused");
  await waitFor(() => assert.equal(status.textContent, "1 result"), { timeout: 2000 });
  fireEvent.change(field, { target: { value: "zzz" } });
  assert.equal(options(dialog).length, 0);
  assert.ok(within(dialog).getByText("No frames match."));
});

test("↓, ↑, Home and End move the active row; Enter calls onShow with its frame", async () => {
  const shown: string[] = [];
  const { field } = await openFind({ onShow: (id) => shown.push(id) });
  assert.match(active(field), /^Pricing/);
  fireEvent.keyDown(field, { key: "ArrowDown" });
  assert.match(active(field), /^Plans/);
  fireEvent.keyDown(field, { key: "End" });
  assert.match(active(field), /^Cart/);
  fireEvent.keyDown(field, { key: "ArrowDown" });
  assert.match(active(field), /^Cart/, "stays on the last row");
  fireEvent.keyDown(field, { key: "Home" });
  assert.match(active(field), /^Pricing/);
  fireEvent.keyDown(field, { key: "ArrowUp" });
  assert.match(active(field), /^Pricing/, "stays on the first row");
  fireEvent.keyDown(field, { key: "ArrowDown" });
  fireEvent.keyDown(field, { key: "ArrowDown" });
  fireEvent.keyDown(field, { key: "Enter" });
  assert.deepEqual(shown, ["hero"]);
  await waitFor(() => assert.equal(screen.queryByRole("dialog", { name: "Find a frame" }), null));
});

test("a click on a row shows that frame", async () => {
  const shown: string[] = [];
  const { dialog } = await openFind({ onShow: (id) => shown.push(id) });
  fireEvent.click(within(dialog).getByRole("option", { name: /^Cart/ }));
  assert.deepEqual(shown, ["cart"]);
});

test("Esc closes and calls onClosed; focus doesn't stay in the closed popover", async () => {
  let closed = 0;
  const { field } = await openFind({ onClosed: () => (closed += 1) });
  fireEvent.keyDown(field, { key: "Escape" });
  await waitFor(() => assert.equal(screen.queryByRole("dialog", { name: "Find a frame" }), null));
  assert.equal(closed, 1);
  assert.equal(field.isConnected && document.activeElement === field, false);
});

test("a row for another page names that page", async () => {
  const { dialog } = await openFind();
  const cart = within(dialog).getByRole("option", { name: /^Cart/ });
  assert.match(cart.textContent ?? "", /Checkout/);
  const plans = within(dialog).getByRole("option", { name: /^Plans/ });
  assert.doesNotMatch(plans.textContent ?? "", /Page 1/);
});

test("a new focus request while open focuses the field again and selects its text", async () => {
  const view = render(<Requested request={1} />);
  const field = (await screen.findByRole("combobox", { name: "Find a frame" })) as HTMLInputElement;
  fireEvent.change(field, { target: { value: "hero" } });
  field.setSelectionRange(4, 4);
  view.rerender(<Requested request={2} />);
  await waitFor(() => assert.deepEqual([field.selectionStart, field.selectionEnd], [0, 4]));
  assert.equal(document.activeElement, field);
});

function Requested({ request }: { request: number }) {
  return (
    <TooltipProvider>
      <DesignFindButton
        open
        focusRequest={request}
        onOpenChange={() => undefined}
        doc={doc}
        pageId="page-1"
        onShow={() => undefined}
        onClosed={() => undefined}
      />
    </TooltipProvider>
  );
}

test("the Find button names its action and opens the popover", async () => {
  render(<Harness initiallyOpen={false} />);
  const button = screen.getByRole("button", { name: "Find a frame" });
  fireEvent.click(button);
  assert.ok(await screen.findByRole("dialog", { name: "Find a frame" }));
});

test("closing and opening again keeps the last search, selected, so typing replaces it (S300)", async () => {
  const { field } = await openFind();
  fireEvent.change(field, { target: { value: "hero" } });
  fireEvent.keyDown(field, { key: "Escape" });
  await waitFor(() => assert.equal(screen.queryByRole("dialog", { name: "Find a frame" }), null));
  fireEvent.click(screen.getByRole("button", { name: "Find a frame" }));
  const dialog = await screen.findByRole("dialog", { name: "Find a frame" });
  const again = within(dialog).getByRole("combobox", { name: "Find a frame" }) as HTMLInputElement;
  await waitFor(() => assert.equal(document.activeElement, again));
  assert.equal(again.value, "hero");
  assert.deepEqual([again.selectionStart, again.selectionEnd], [0, 4]);
  assert.deepEqual(
    options(dialog).map((option) => option.textContent?.startsWith("Hero")),
    [true],
  );
});
