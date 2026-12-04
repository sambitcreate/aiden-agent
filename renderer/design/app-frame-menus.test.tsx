// A live app frame's header menus (design mode v2 Phase 3c): the device menu
// and Custom… (S92). 5c (S244, S246, S343, S348, S351, S354): Explore 3
// directions, Adopt v<n>… and the Adopt confirmation's focus and anchor.

// Installs happy-dom and the fake IPC bridge; must stay the first import.
import { installBotTestIpc } from "../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import * as React from "react";
import { Button, Toaster } from "../components/ui";
import type { DesignAdoptPlan } from "../lib/ipc";
import {
  adoptLockedFrames,
  directionOf,
  setDirections,
} from "../shared/design-canvas/app-directions";
import {
  emptyDesignCanvas,
  type DesignCanvas,
  type DesignFrame,
} from "../shared/design-canvas/schema";
import { ADOPT_STILL_FINISHING, adoptMessage, useAppAdopt } from "./app-adopt";
import {
  AppDeviceMenu,
  AppMoreMenu,
  type AppViewSize,
  type AppViewportSize,
} from "./app-frame-menus";
import { addDesignElementChip, clearDesignElementChips } from "./element-chip-store";

afterEach(() => {
  cleanup();
  clearDesignElementChips("chat-1");
});

function appFrame(overrides: Partial<DesignFrame> = {}): DesignFrame {
  return {
    id: "app-1",
    kind: "app",
    title: "Pricing",
    pageId: "page-1",
    x: 0,
    y: 0,
    w: 640,
    h: 436,
    createdBy: "aiden",
    appRoot: ".",
    route: "/pricing",
    viewport: { width: 1180, height: 800 },
    scale: 0.5,
    ...overrides,
  };
}

function openMenu(trigger: HTMLElement) {
  fireEvent.pointerDown(trigger, { button: 0, ctrlKey: false, pointerType: "mouse" });
}

test("the button names the matching device, or the size", () => {
  const view = render(<AppDeviceMenu frame={appFrame()} onViewport={() => undefined} />);
  const button = screen.getByRole("button", { name: "Viewport, 1180 by 800" });
  assert.equal(button.textContent, "1180 × 800");
  view.rerender(
    <AppDeviceMenu
      frame={appFrame({ viewport: { width: 768, height: 1024 } })}
      onViewport={() => undefined}
    />,
  );
  const ipad = screen.getByRole("button", { name: "Viewport, iPad, 768 by 1024" });
  assert.equal(ipad.textContent, "iPad");
});

test("choosing a device asks for its size, and the matching one is checked", async () => {
  const chosen: AppViewportSize[] = [];
  render(
    <AppDeviceMenu
      frame={appFrame({ viewport: { width: 390, height: 844 } })}
      onViewport={(size) => chosen.push(size)}
    />,
  );
  openMenu(screen.getByRole("button", { name: /^Viewport/u }));
  const items = await screen.findAllByRole("menuitemradio");
  assert.deepEqual(
    items.map((item) => [item.textContent, item.getAttribute("aria-checked")]),
    [
      ["iPhone390 × 844", "true"],
      ["iPad768 × 1024", "false"],
      ["Laptop1280 × 800", "false"],
      ["Desktop1440 × 900", "false"],
    ],
  );
  fireEvent.click(screen.getByRole("menuitemradio", { name: /iPad/u }));
  assert.deepEqual(chosen, [{ width: 768, height: 1024 }]);
});

test("Custom… opens with focus in Width, applies whole numbers in range and refuses others", async () => {
  const chosen: AppViewportSize[] = [];
  render(<AppDeviceMenu frame={appFrame()} onViewport={(size) => chosen.push(size)} />);
  openMenu(screen.getByRole("button", { name: /^Viewport/u }));
  fireEvent.click(await screen.findByRole("menuitem", { name: "Custom…" }));
  const dialog = await screen.findByRole("dialog", { name: "Custom viewport" });
  const width = screen.getByRole("textbox", { name: "Width" }) as HTMLInputElement;
  const height = screen.getByRole("textbox", { name: "Height" }) as HTMLInputElement;
  await waitFor(() => assert.equal(document.activeElement, width));
  assert.equal(width.value, "1180");
  assert.equal(height.value, "800");
  const apply = screen.getByRole("button", { name: "Apply" }) as HTMLButtonElement;

  for (const typed of ["150", "4001", "12.5", "abc", ""]) {
    fireEvent.change(width, { target: { value: typed } });
    assert.equal(apply.disabled, true, typed);
  }
  fireEvent.change(width, { target: { value: "150" } });
  assert.ok(screen.getByText("200–4000"));
  assert.equal(width.getAttribute("aria-invalid"), "true");

  fireEvent.change(width, { target: { value: "500" } });
  fireEvent.change(height, { target: { value: "900" } });
  assert.equal(apply.disabled, false);
  fireEvent.click(apply);
  assert.deepEqual(chosen, [{ width: 500, height: 900 }]);
  await waitFor(() => assert.equal(dialog.isConnected, false));
});

test("closing Custom returns focus to the device button", async () => {
  render(
    <AppDeviceMenu frame={appFrame()} onViewport={() => assert.fail("Cancel changes nothing")} />,
  );
  const button = screen.getByRole("button", { name: /^Viewport/u });
  openMenu(button);
  fireEvent.click(await screen.findByRole("menuitem", { name: "Custom…" }));
  await screen.findByRole("dialog", { name: "Custom viewport" });
  fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
  await waitFor(() => assert.equal(screen.queryByRole("dialog") === null, true));
  await waitFor(() => assert.equal(document.activeElement, button));

  // Escape does the same.
  openMenu(button);
  fireEvent.click(await screen.findByRole("menuitem", { name: "Custom…" }));
  const width = await screen.findByRole("textbox", { name: "Width" });
  act(() => {
    fireEvent.keyDown(width, { key: "Escape", code: "Escape" });
  });
  await waitFor(() => assert.equal(screen.queryByRole("dialog") === null, true));
  await waitFor(() => assert.equal(document.activeElement, button));
});

test("a narrow frame's device button is an icon with its name, and a locked frame's is off", () => {
  const view = render(<AppDeviceMenu frame={appFrame()} compact onViewport={() => undefined} />);
  const button = screen.getByRole("button", { name: "Viewport, 1180 by 800" });
  assert.equal(button.textContent, "");
  view.rerender(<AppDeviceMenu frame={appFrame({ locked: true })} onViewport={() => undefined} />);
  assert.equal(
    (screen.getByRole("button", { name: /^Viewport/u }) as HTMLButtonElement).disabled,
    true,
  );
});

// ── More (S93, S96, S98) ──

function moreMenu(frame = appFrame()) {
  const calls: Array<string | AppViewSize> = [];
  render(
    <AppMoreMenu
      frame={frame}
      onAddView={(size) => calls.push(size)}
      onDuplicate={() => calls.push("duplicate")}
      onTrash={() => calls.push("trash")}
      onRemove={() => calls.push("remove")}
    />,
  );
  return { calls, button: screen.getByRole("button", { name: "More actions for Pricing" }) };
}

test("More lists the four actions, and Add view at width offers the devices and Custom…", async () => {
  const { calls, button } = moreMenu();
  openMenu(button);
  const items = await screen.findAllByRole("menuitem");
  assert.deepEqual(
    items.map((item) => item.textContent?.replace(/⌘D|⌫|Ctrl\+D|Backspace/gu, "").trim()),
    [
      "Add view at width",
      "Duplicate page as variant",
      "Move page file to Trash…",
      "Remove from canvas",
    ],
  );
  // Assistive tech announces the same shortcut the row shows.
  const duplicate = screen.getByRole("menuitem", { name: /Duplicate page as variant/u });
  const shown = duplicate.textContent?.includes("⌘D")
    ? "Meta+D"
    : duplicate.textContent?.includes("Ctrl+D")
      ? "Control+D"
      : "none shown";
  assert.equal(duplicate.getAttribute("aria-keyshortcuts"), shown);
  fireEvent.click(screen.getByRole("menuitem", { name: /Duplicate page as variant/u }));
  assert.deepEqual(calls, ["duplicate"]);

  openMenu(button);
  const sub = await screen.findByRole("menuitem", { name: "Add view at width" });
  fireEvent.keyDown(sub, { key: "ArrowRight", code: "ArrowRight" });
  fireEvent.click(await screen.findByRole("menuitem", { name: /iPad/u }));
  assert.deepEqual(calls, ["duplicate", { device: "tablet" }]);
});

test("5a: Check consistency shows in More only when the canvas offers it, and checks this frame", async () => {
  const { button } = moreMenu();
  openMenu(button);
  await screen.findAllByRole("menuitem");
  assert.equal(
    screen.queryByRole("menuitem", { name: "Check consistency" }),
    null,
    "live design off",
  );
  cleanup();
  const checked: string[] = [];
  render(
    <AppMoreMenu
      frame={appFrame()}
      onAddView={() => undefined}
      onDuplicate={() => undefined}
      onTrash={() => undefined}
      onRemove={() => undefined}
      onCheckConsistency={() => checked.push("check")}
    />,
  );
  openMenu(screen.getByRole("button", { name: "More actions for Pricing" }));
  fireEvent.click(await screen.findByRole("menuitem", { name: "Check consistency" }));
  assert.deepEqual(checked, ["check"]);
});

test("Add view at width ▸ Custom… adds a view of a typed size", async () => {
  const { calls, button } = moreMenu();
  openMenu(button);
  const sub = await screen.findByRole("menuitem", { name: "Add view at width" });
  fireEvent.keyDown(sub, { key: "ArrowRight", code: "ArrowRight" });
  fireEvent.click(await screen.findByRole("menuitem", { name: "Custom…" }));
  await screen.findByRole("dialog", { name: "Add view at width" });
  fireEvent.change(screen.getByRole("textbox", { name: "Width" }), { target: { value: "500" } });
  fireEvent.click(screen.getByRole("button", { name: "Add view" }));
  assert.deepEqual(calls, [{ width: 500, height: 800 }]);
});

test("Move page file to Trash asks first, with focus on Cancel", async () => {
  const { calls, button } = moreMenu();
  openMenu(button);
  fireEvent.click(await screen.findByRole("menuitem", { name: "Move page file to Trash…" }));
  const dialog = await screen.findByRole("alertdialog", { name: "Move page file to Trash" });
  assert.match(dialog.textContent ?? "", /\/pricing/u, "it names the page");
  assert.match(dialog.textContent ?? "", /You can undo this/u);
  const cancel = screen.getByRole("button", { name: "Cancel" });
  await waitFor(() => assert.equal(document.activeElement, cancel));
  fireEvent.click(cancel);
  await waitFor(() => assert.equal(screen.queryByRole("alertdialog") === null, true));
  await waitFor(() => assert.equal(document.activeElement, button));
  assert.deepEqual(calls, [], "Cancel calls nothing");

  openMenu(button);
  fireEvent.click(await screen.findByRole("menuitem", { name: "Move page file to Trash…" }));
  fireEvent.click(await screen.findByRole("button", { name: "Move to Trash" }));
  assert.deepEqual(calls, ["trash"]);
});

test("a locked frame's More actions are off", async () => {
  const { button } = moreMenu(appFrame({ locked: true }));
  openMenu(button);
  const items = await screen.findAllByRole("menuitem");
  assert.ok(
    items.every(
      (item) => item.getAttribute("aria-disabled") === "true" || item.hasAttribute("data-disabled"),
    ),
  );
});

// ── 5c: Explore 3 directions and Adopt (S244, S246, S343, S348, S351, S354) ──

const DIRECTIONS: DesignCanvas = {
  ...emptyDesignCanvas(),
  revision: 4,
  frames: [
    appFrame({ id: "o", title: "Pricing" }),
    appFrame({ id: "v2", title: "Pricing v2", route: "/pricing-v2", variantOf: "o", x: 700 }),
    appFrame({ id: "v3", title: "Pricing v3", route: "/pricing-v3", variantOf: "o", x: 1400 }),
  ],
};
const PLAN: DesignAdoptPlan = {
  n: 2,
  original: { frameId: "o", route: "/pricing", file: "src/routes/pricing.tsx" },
  direction: { frameId: "v2", route: "/pricing-v2", file: "src/routes/pricing-v2.tsx" },
  trashed: [
    { route: "/pricing-v2", file: "src/routes/pricing-v2.tsx" },
    { route: "/pricing-v3", file: "src/routes/pricing-v3.tsx" },
  ],
  frames: 2,
  views: 1,
};

/** A reply the test answers when it chooses. */
function deferred<T>() {
  let resolve: (value: T) => void = () => undefined;
  const promise = new Promise<T>((done) => (resolve = done));
  return { promise, resolve };
}

const settle = () =>
  act(async () => {
    for (let index = 0; index < 10; index += 1) await Promise.resolve();
  });

/** The direction as the canvas's node context computes it (S345). */
function infoOf(doc: DesignCanvas, frameId: string) {
  const found = directionOf(doc, frameId);
  if (!found) return null;
  const locked = adoptLockedFrames(doc, {
    originalId: found.original.id,
    appRoot: ".",
    directionPaths: setDirections(doc, found.original).paths,
  });
  return { n: found.n, originalRoute: found.original.route ?? "/", locked: locked.length > 0 };
}

/**
 * The real `useAppAdopt` behind one frame's More menu, with a header Adopt
 * button beside it (unless `compact`), a canvas to hand focus to and a composer.
 */
function AdoptHarness({
  doc,
  frameId = "v2",
  compact = false,
}: {
  doc: DesignCanvas;
  frameId?: string;
  compact?: boolean;
}) {
  const latestDoc = React.useRef(doc);
  latestDoc.current = doc;
  const canvasRef = React.useRef<HTMLDivElement | null>(null);
  const adopt = useAppAdopt({
    chatId: "chat-1",
    workspaceId: "workspace-1",
    latestDoc,
    revision: doc.revision,
    announce: () => undefined,
    historyTop: null,
    stepEntry: () => null,
    undoIfTop: () => false,
    flush: async () => true,
    select: () => undefined,
    focusCanvas: () => canvasRef.current?.focus(),
  });
  const header = React.useRef<HTMLButtonElement | null>(null);
  const frame = doc.frames.find((entry) => entry.id === frameId)!;
  const direction = infoOf(doc, frameId);
  return (
    <>
      <div ref={canvasRef} tabIndex={-1} role="region" aria-label="Canvas" />
      <div data-focus-region="composer">
        <textarea aria-label="Message" />
      </div>
      {direction && !compact ? (
        <Button
          ref={header}
          size="small"
          variant="muted"
          aria-label={`Adopt v${direction.n} into ${direction.originalRoute}`}
          onClick={() => adopt.openAdopt(frameId, "header")}
        >
          Adopt
        </Button>
      ) : null}
      <AppMoreMenu
        frame={frame}
        onAddView={() => undefined}
        onDuplicate={() => undefined}
        onTrash={() => undefined}
        onRemove={() => undefined}
        onExplore={() => false}
        onAdopt={(opener) => adopt.openAdopt(frameId, opener)}
        adopt={{
          state: adopt.adoptState,
          confirmAdopt: adopt.confirmAdopt,
          askAidenToAdopt: adopt.askAidenToAdopt,
          closeAdopt: adopt.closeAdopt,
        }}
        direction={direction}
        headerTrigger={header}
      />
    </>
  );
}

function adoptIpc(plans: Array<() => unknown>, adopts: Array<() => unknown> = []) {
  return installBotTestIpc({
    "designCanvas:appAdoptPlan": () => (plans.shift() ?? (() => ({ plan: PLAN })))(),
    "designCanvas:appAdopt": () =>
      (
        adopts.shift() ??
        (() => ({
          adopted: { original: "src/routes/pricing.tsx", trashed: ["a", "b"] },
          originalFrameId: "o",
          removed: ["v2", "v3"],
          revision: 5,
          n: 2,
        }))
      )(),
  });
}

/** Round 1 (m3): the dialog is named by its visible title. */
const DIALOG_NAME = "Adopt v2 into /pricing?";
const more = (name = "Pricing v2") =>
  screen.getByRole("button", { name: `More actions for ${name}` });
const headerButton = () => screen.getByRole("button", { name: "Adopt v2 into /pricing" });
const cancelButton = () => screen.getByRole("button", { name: "Cancel" });
const dialogGone = () =>
  waitFor(() => assert.equal(screen.queryByRole("alertdialog") === null, true));

async function openFromMore() {
  openMenu(more());
  fireEvent.click(await screen.findByRole("menuitem", { name: "Adopt v2…" }));
  const dialog = await screen.findByRole("alertdialog", { name: DIALOG_NAME });
  await waitFor(() => assert.ok(document.activeElement === cancelButton(), "Cancel has focus"));
  return dialog;
}

async function openFromHeader() {
  act(() => headerButton().focus());
  fireEvent.click(headerButton());
  const dialog = await screen.findByRole("alertdialog", { name: DIALOG_NAME });
  await waitFor(() => assert.ok(document.activeElement === cancelButton(), "Cancel has focus"));
  return dialog;
}

const escape = (target: Element) =>
  act(() => {
    fireEvent.keyDown(target, { key: "Escape", code: "Escape" });
  });

test("a direction's More menu has Explore 3 directions and Adopt v2…; the original's has Explore only", async () => {
  adoptIpc([]);
  const view = render(<AdoptHarness doc={DIRECTIONS} />);
  openMenu(more());
  const items = (await screen.findAllByRole("menuitem")).map((item) =>
    item.textContent?.replace(/⌘D|⌫|Ctrl\+D|Backspace/gu, "").trim(),
  );
  assert.deepEqual(
    items.slice(1, 4),
    ["Explore 3 directions", "Adopt v2…", "Duplicate page as variant"],
    "below Add view, above Duplicate",
  );
  escape(screen.getByRole("menu"));
  view.unmount();
  render(<AdoptHarness doc={DIRECTIONS} frameId="o" />);
  openMenu(more("Pricing"));
  await screen.findByRole("menuitem", { name: "Explore 3 directions" });
  assert.equal(screen.queryByRole("menuitem", { name: /^Adopt/u }) === null, true);
});

test("Adopt v2… opens an alertdialog titled Adopt v2 into /pricing? with Cancel focused, the checking line, then the file list as text", async () => {
  const plan = deferred<unknown>();
  adoptIpc([() => plan.promise]);
  render(<AdoptHarness doc={DIRECTIONS} />);
  const dialog = await openFromMore();
  // Round 1 (m3): the name is the visible title.
  assert.equal(
    within(dialog).getByRole("heading", { name: DIALOG_NAME }).id,
    dialog.getAttribute("aria-labelledby"),
  );
  assert.equal(dialog.hasAttribute("aria-label"), false);
  const region = document.getElementById(dialog.getAttribute("aria-describedby") ?? "")!;
  assert.equal(region.textContent, "Checking the page files…");
  await act(async () => plan.resolve({ plan: PLAN }));
  await settle();
  assert.equal(
    document.getElementById(dialog.getAttribute("aria-describedby") ?? ""),
    region,
    "the same text region, so the plan is said where the checking line was",
  );
  const text = dialog.textContent ?? "";
  assert.match(text, /src\/routes\/pricing\.tsx gets v2's code\./u);
  assert.match(text, /To the Trash:src\/routes\/pricing-v2\.tsxsrc\/routes\/pricing-v3\.tsx/u);
  assert.match(text, /2 frames leave the canvas\. Views of \/pricing stay\./u);
  assert.match(text, /You can undo this\./u);
  assert.ok(screen.getByRole("button", { name: "Adopt v2" }));
  // Described by its list.
  const described = document.getElementById(dialog.getAttribute("aria-describedby") ?? "");
  assert.match(described?.textContent ?? "", /gets v2's code/u);
});

test("round 1 (m3): one polite live region holds the text from checking to the plan, a changed plan, or a refusal, and no other region announces", async () => {
  const plan = deferred<unknown>();
  const refusal = deferred<unknown>();
  adoptIpc(
    [() => plan.promise, () => refusal.promise],
    [() => ({ error: "changed", plan: { ...PLAN, trashed: PLAN.trashed.slice(0, 1), frames: 1 } })],
  );
  render(<AdoptHarness doc={DIRECTIONS} />);
  const live = (dialog: HTMLElement) => [
    ...dialog.querySelectorAll("[aria-live], [role='status'], [role='alert'], [role='log']"),
  ];
  let dialog = await openFromHeader();
  const region = live(dialog);
  assert.equal(region.length, 1);
  assert.equal(region[0]!.getAttribute("aria-live"), "polite");
  await act(async () => plan.resolve({ plan: PLAN }));
  await settle();
  assert.deepEqual(live(dialog), region, "ready: the same region");
  assert.match(region[0]!.textContent ?? "", /gets v2's code/u);
  fireEvent.click(screen.getByRole("button", { name: "Adopt v2" }));
  await settle();
  assert.deepEqual(live(dialog), region, "changed: the same region");
  assert.match(region[0]!.textContent ?? "", /^The page's files changed\. Check the list again\./u);
  escape(cancelButton());
  await dialogGone();

  dialog = await openFromHeader();
  const second = live(dialog);
  assert.equal(second.length, 1);
  await act(async () => refusal.resolve({ error: "no-file", route: "/pricing-v3" }));
  await settle();
  assert.deepEqual(live(dialog), second, "refused: the same region");
  assert.equal(second[0]!.textContent, "No single file in the app makes /pricing-v3.");
});

test("Cancel has focus while checking, and still has it when the plan arrives", async () => {
  const plan = deferred<unknown>();
  adoptIpc([() => plan.promise]);
  render(<AdoptHarness doc={DIRECTIONS} />);
  await openFromHeader();
  const cancel = cancelButton();
  await act(async () => plan.resolve({ plan: PLAN }));
  await settle();
  assert.ok(screen.getByRole("button", { name: "Adopt v2" }));
  assert.ok(document.activeElement === cancel, "the same Cancel keeps focus");
});

test("opened from More, the dialog keeps focus on Cancel after the menu closes", async () => {
  adoptIpc([]);
  render(<AdoptHarness doc={DIRECTIONS} />);
  await openFromMore();
  // The menu's own close auto-focus ran before the dialog mounted (S348); the plan landing must not move focus either.
  await settle();
  assert.ok(screen.getByRole("button", { name: "Adopt v2" }), "the plan is in");
  assert.ok(document.activeElement === cancelButton());
});

test("a refusal shows its sentence and Ask Aiden to adopt; io shows no Ask Aiden", async () => {
  adoptIpc([() => ({ error: "relative-imports" }), () => ({ error: "io" })]);
  render(<AdoptHarness doc={DIRECTIONS} />);
  const dialog = await openFromMore();
  await settle();
  assert.match(dialog.textContent ?? "", /This direction imports files beside it/u);
  assert.ok(within(dialog).getByRole("button", { name: "Ask Aiden to adopt" }));
  assert.equal(within(dialog).queryByRole("button", { name: /^Adopt v2/u }) === null, true);
  fireEvent.click(cancelButton());
  await dialogGone();
  const again = await openFromMore();
  await settle();
  assert.match(again.textContent ?? "", /The page's files couldn't be changed\./u);
  assert.equal(within(again).queryByRole("button", { name: "Ask Aiden to adopt" }) === null, true);
});

test("Esc closes the dialog and returns focus to More; confirming leaves focus with the canvas", async () => {
  const reply = deferred<unknown>();
  adoptIpc([], [() => reply.promise]);
  render(<AdoptHarness doc={DIRECTIONS} />);
  await openFromMore();
  escape(cancelButton());
  await dialogGone();
  await waitFor(() => assert.ok(document.activeElement === more(), "focus is back on More"));

  await openFromMore();
  await settle();
  fireEvent.click(screen.getByRole("button", { name: "Adopt v2" }));
  await settle();
  const confirm = screen.getByRole("button", { name: "Adopting…" }) as HTMLButtonElement;
  assert.equal(confirm.disabled, true, "the confirm is off while Adopt runs");
  assert.ok(document.activeElement === cancelButton(), "focus stays on a live control");
  await act(async () =>
    reply.resolve({
      adopted: { original: "src/routes/pricing.tsx", trashed: ["a"] },
      originalFrameId: "o",
      removed: ["v2"],
      revision: 5,
      n: 2,
    }),
  );
  await dialogGone();
  await settle();
  assert.ok(
    document.activeElement === screen.getByRole("region", { name: "Canvas" }),
    "focus is with the canvas",
  );
});

test("Cancel while adopting, and closing after an error, return focus to the opener; a confirmed success leaves it on the canvas", async () => {
  const running = deferred<unknown>();
  adoptIpc([], [() => running.promise, () => ({ error: "locked" })]);
  render(<AdoptHarness doc={DIRECTIONS} />);
  await openFromHeader();
  await settle();
  fireEvent.click(screen.getByRole("button", { name: "Adopt v2" }));
  await settle();
  fireEvent.click(cancelButton());
  await dialogGone();
  await waitFor(() =>
    assert.ok(
      document.activeElement === headerButton(),
      "Cancel while adopting: the header button",
    ),
  );
  await act(async () =>
    running.resolve({
      adopted: { original: "f", trashed: ["a"] },
      originalFrameId: "o",
      removed: ["v2"],
      revision: 5,
      n: 2,
    }),
  );
  await settle();
  assert.ok(document.activeElement === headerButton(), "the late success doesn't move focus");

  await openFromMore();
  await settle();
  fireEvent.click(screen.getByRole("button", { name: "Adopt v2" }));
  await dialogGone();
  await waitFor(() => assert.ok(document.activeElement === more(), "an error: back to More"));
});

test("after a programmatic close (success or error), a second More ▸ Adopt v2… still keeps focus on Cancel", async () => {
  adoptIpc([], [() => ({ error: "locked" })]);
  render(<AdoptHarness doc={DIRECTIONS} />);
  await openFromMore();
  await settle();
  fireEvent.click(screen.getByRole("button", { name: "Adopt v2" }));
  await dialogGone();
  // The layer was reset, so the second open waits for the menu's close again.
  await openFromMore();
  await settle();
  assert.ok(screen.getByRole("button", { name: "Adopt v2" }), "the plan is in");
  assert.ok(document.activeElement === cancelButton());
  fireEvent.click(screen.getByRole("button", { name: "Adopt v2" }));
  await dialogGone();
  await openFromMore();
  assert.ok(document.activeElement === cancelButton(), "and after a success too");
});

test("Esc and an error on a header-opened dialog return focus to the header button, after adoptState is already null", async () => {
  adoptIpc([], [() => ({ error: "io" })]);
  render(<AdoptHarness doc={DIRECTIONS} />);
  await openFromHeader();
  escape(cancelButton());
  await dialogGone();
  await waitFor(() => assert.ok(document.activeElement === headerButton()));

  await openFromHeader();
  await settle();
  fireEvent.click(screen.getByRole("button", { name: "Adopt v2" }));
  await dialogGone();
  await waitFor(() => assert.ok(document.activeElement === headerButton()));
});

test("a header-opened dialog whose button folded away (compact) anchors to and returns focus to More", async () => {
  adoptIpc([]);
  const boxes = new Map<string, DOMRect>();
  const restore = window.HTMLElement.prototype.getBoundingClientRect;
  window.HTMLElement.prototype.getBoundingClientRect = function (this: HTMLElement) {
    const box = boxes.get(this.getAttribute("aria-label") ?? "");
    return (
      box ??
      ({
        x: 0,
        y: 0,
        top: 0,
        left: 0,
        width: 0,
        height: 0,
        right: 0,
        bottom: 0,
        toJSON: () => ({}),
      } as DOMRect)
    );
  };
  const at = (left: number) =>
    ({
      x: left,
      y: 10,
      top: 10,
      left,
      width: 40,
      height: 28,
      right: left + 40,
      bottom: 38,
      toJSON: () => ({}),
    }) as DOMRect;
  boxes.set("More actions for Pricing v2", at(600));
  boxes.set("Adopt v2 into /pricing", at(100));
  try {
    const view = render(<AdoptHarness doc={DIRECTIONS} />);
    const place = async () => {
      const wrapper = (await screen.findByRole("alertdialog")).parentElement!;
      await waitFor(() => assert.match(wrapper.style.transform, /translate\(/u));
      return Number(/translate\((-?[\d.]+)px/u.exec(wrapper.style.transform)?.[1]);
    };
    await openFromHeader();
    const underHeader = await place();
    escape(cancelButton());
    await dialogGone();
    await openFromMore();
    const underMore = await place();
    assert.ok(
      underMore > underHeader,
      `from More it sits under More (${underMore}), from the header under the header button (${underHeader})`,
    );
    escape(cancelButton());
    await dialogGone();

    // Opened from the header, then the frame turns narrow: the button folds into More.
    await openFromHeader();
    view.rerender(<AdoptHarness doc={DIRECTIONS} compact />);
    await settle();
    assert.equal(await place(), underMore, "it moves under More");
    escape(cancelButton());
    await dialogGone();
    await waitFor(() => assert.ok(document.activeElement === more(), "and returns focus there"));
  } finally {
    window.HTMLElement.prototype.getBoundingClientRect = restore;
  }
});

test("Ask Aiden to adopt leaves focus in the composer; when the chip store is full, focus returns to the opener", async () => {
  adoptIpc([() => ({ error: "layout" }), () => ({ error: "layout" })]);
  render(<AdoptHarness doc={DIRECTIONS} />);
  await openFromHeader();
  await settle();
  fireEvent.click(screen.getByRole("button", { name: "Ask Aiden to adopt" }));
  await dialogGone();
  await settle();
  assert.ok(
    document.activeElement === screen.getByRole("textbox", { name: "Message" }),
    "focus stays in the composer",
  );

  // A message already holding 8 other elements: the adopt chip can't go in (an earlier adopt chip would only be replaced).
  clearDesignElementChips("chat-1");
  for (let index = 0; index < 8; index += 1) {
    addDesignElementChip("chat-1", "workspace-1", {
      kind: "element",
      id: `e${index}`,
      frameId: "o",
      frameTitle: "Pricing",
      frameKind: "app",
      route: "/pricing",
      look: "light",
      owners: [],
      selector: `#e${index}`,
      tag: "section",
      text: "",
    });
  }
  await openFromMore();
  await settle();
  fireEvent.click(screen.getByRole("button", { name: "Ask Aiden to adopt" }));
  await dialogGone();
  await waitFor(() =>
    assert.ok(document.activeElement === more(), "full: focus goes back to More"),
  );
});

test("a second open after Ask Aiden or a confirm doesn't reuse a dirty opener or confirmed flag", async () => {
  adoptIpc([() => ({ error: "layout" })]);
  render(<AdoptHarness doc={DIRECTIONS} />);
  // Header ▸ Ask Aiden: focus goes to the composer; the header opener must not linger.
  await openFromHeader();
  await settle();
  fireEvent.click(screen.getByRole("button", { name: "Ask Aiden to adopt" }));
  await dialogGone();
  await openFromMore();
  escape(cancelButton());
  await dialogGone();
  await waitFor(() =>
    assert.ok(document.activeElement === more(), "Esc returns to More, not the header button"),
  );

  // A confirmed success, then a fresh open: its Esc still returns focus.
  await openFromMore();
  await settle();
  fireEvent.click(screen.getByRole("button", { name: "Adopt v2" }));
  await dialogGone();
  await openFromMore();
  escape(cancelButton());
  await dialogGone();
  await waitFor(() =>
    assert.ok(document.activeElement === more(), "the confirmed flag was used up"),
  );
});

test("round 1 (m4): a locked direction's Adopt item stays reachable by the arrow keys, says why, and opens nothing", async () => {
  const ipc = adoptIpc([]);
  render(<Toaster />);
  const locked = {
    ...DIRECTIONS,
    frames: DIRECTIONS.frames.map((frame) =>
      frame.id === "v3" ? { ...frame, locked: true as const } : frame,
    ),
  };
  render(<AdoptHarness doc={locked} />);
  openMenu(more());
  const item = await screen.findByRole("menuitem", { name: /^Adopt v2…/u });
  assert.match(item.textContent ?? "", /Unlock the frames first/u, "the muted line is kept");
  assert.equal(item.getAttribute("aria-disabled"), "true");
  // The arrow keys reach it, as they do any item.
  const menu = screen.getByRole("menu");
  for (let step = 0; step < 6 && document.activeElement !== item; step += 1) {
    const from = document.activeElement;
    act(() => {
      fireEvent.keyDown(from ?? menu, { key: "ArrowDown", code: "ArrowDown" });
    });
    // Radix moves roving focus on its next task.
    await waitFor(() => assert.ok(document.activeElement !== from));
  }
  assert.ok(document.activeElement === item, "focus reaches the Adopt item");
  act(() => {
    fireEvent.keyDown(item, { key: "Enter", code: "Enter" });
  });
  assert.ok(await screen.findByText(adoptMessage("locked")), "choosing it says why");
  assert.ok(screen.getByRole("menu"), "the menu stays open");
  // Round 2 (n1): choosing it again replaces that toast rather than stacking another the same.
  act(() => {
    fireEvent.keyDown(item, { key: "Enter", code: "Enter" });
  });
  await settle();
  // Sonner adds a toast on a setTimeout(0), so let that run before counting.
  await act(() => new Promise<void>((done) => setTimeout(done, 0)));
  assert.equal(
    screen.getAllByText(adoptMessage("locked")).length,
    1,
    "one toast however many presses",
  );
  await settle();
  assert.equal(screen.queryByRole("alertdialog") === null, true, "nothing opens");
  assert.equal(ipc.filter((call) => call.channel === "designCanvas:appAdoptPlan").length, 0);
});

test("round 1 (m1): Esc while adopting, then More ▸ Adopt v2… again: no dialog, focus back on More, and a toast says Adopt is still finishing", async () => {
  const running = deferred<unknown>();
  adoptIpc([], [() => running.promise]);
  render(<Toaster />);
  render(<AdoptHarness doc={DIRECTIONS} />);
  await openFromMore();
  await settle();
  fireEvent.click(screen.getByRole("button", { name: "Adopt v2" }));
  await settle();
  escape(cancelButton());
  await dialogGone();
  await waitFor(() => assert.ok(document.activeElement === more()));
  openMenu(more());
  fireEvent.click(await screen.findByRole("menuitem", { name: "Adopt v2…" }));
  assert.ok(await screen.findByText(ADOPT_STILL_FINISHING));
  await waitFor(() => assert.ok(document.activeElement === more(), "focus is back on More"));
  assert.equal(screen.queryByRole("alertdialog") === null, true);
  await act(async () =>
    running.resolve({
      adopted: { original: "f", trashed: ["a"] },
      originalFrameId: "o",
      removed: ["v2"],
      revision: 5,
      n: 2,
    }),
  );
  await settle();
});

test("round 1 (m2): Explore with no composer on screen leaves focus on More", async () => {
  render(
    <AppMoreMenu
      frame={appFrame()}
      onAddView={() => undefined}
      onDuplicate={() => undefined}
      onTrash={() => undefined}
      onRemove={() => undefined}
      onExplore={() => true}
    />,
  );
  const button = screen.getByRole("button", { name: "More actions for Pricing" });
  act(() => button.focus());
  openMenu(button);
  fireEvent.click(await screen.findByRole("menuitem", { name: "Explore 3 directions" }));
  await waitFor(() => assert.equal(screen.queryByRole("menu"), null));
  await waitFor(() => assert.ok(document.activeElement === button, "Radix returns focus to More"));
});

test("round 1 (n6): pressing the header Adopt button while its dialog is open keeps that dialog, its plan and focus on Cancel", async () => {
  const ipc = adoptIpc([]);
  render(<AdoptHarness doc={DIRECTIONS} />);
  const dialog = await openFromHeader();
  await settle();
  fireEvent.pointerDown(headerButton(), { button: 0, pointerType: "mouse" });
  act(() => headerButton().focus());
  fireEvent.click(headerButton());
  await settle();
  assert.ok(dialog.isConnected, "the same dialog");
  assert.ok(screen.getByRole("button", { name: "Adopt v2" }), "with its plan");
  assert.equal(
    ipc.filter((call) => call.channel === "designCanvas:appAdoptPlan").length,
    1,
    "no second plan",
  );
  await waitFor(() => assert.ok(document.activeElement === cancelButton()));
});
