// Installs happy-dom and the fake IPC bridge; must stay the first import.
import {
  emitBotTestNotification,
  installBotTestIpc,
  type BotTestIpcCall,
} from "../main/bots/test-dom";
import assert from "node:assert/strict";
import { registerHooks } from "node:module";
import { afterEach, test } from "node:test";
import {
  act,
  cleanup,
  fireEvent,
  render,
  renderHook,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import * as React from "react";
import { Toaster, TooltipProvider } from "../components/ui";
import { AppCapabilitiesProvider, DISABLED_APP_CAPABILITIES } from "../lib/app-capabilities";
import { isMacPlatform } from "../lib/ghostty-terminal/host-platform";
import { useComposerTypeFocus } from "../lib/use-composer-type-focus";
import {
  emptyDesignCanvas,
  type DesignCanvas,
  type DesignFrame,
} from "../shared/design-canvas/schema";
import { DesignCanvasRegion } from "./design-canvas-region";
import { captureFrameSnapshot, designFrameSnapshots } from "./frame-snapshots";
import {
  DesignNodeProvider,
  useDesignNodeActions,
  useDesignNodeEntered,
  useDesignNodeFirstLiveAppFrame,
  useDesignNodeLive,
  useDesignNodeRenaming,
  type DesignNodeActions,
  type DesignNodeReactiveState,
} from "./nodes/design-node-context";
import { designCommentTray, type DesignCommentSend } from "./comment-tray-store";
import { useCanvasFocusRequests } from "./canvas-focus-requests";
import {
  DESIGN_CANVAS_SAVE_DELAY_MS,
  resetClosedRefusedCanvasesForTests,
} from "./use-design-canvas";
import { clearFrameTokenCache, useFrameTokenSet, type TokenApi } from "./app-tokens";
import { DESIGN_VIEW_REPORT_DELAY_MS } from "./use-design-view";
import { CommandSystemProvider, useCommandHandler } from "../lib/command-system";
import { designCanvasViewFor } from "../lib/design-mode";
import { noteLoadFailed, resetFrameFeedbackForTests } from "./app-frame-feedback";
import {
  deliverFrameEvent,
  deliverFrameReply,
  registerFrameProbe,
  type FrameProbe,
} from "./frame-probe";
import { clearDesignElementChips, peekDesignElementChips } from "./element-chip-store";
import { designChipLabel } from "../shared/design-canvas/element-chips";
import { effectiveBindings, setUnavailableCommandCapabilities } from "../shared/keybindings";

// The canvas imports React Flow's CSS, which Node cannot load; tests get an empty module.
registerHooks({
  resolve(specifier, context, next) {
    if (specifier.endsWith(".css"))
      return { url: "data:text/javascript,export%20default%20%7B%7D", shortCircuit: true };
    return next(specifier, context);
  },
});

const GRANT = "b".repeat(52);
const SAVE_WAIT = { timeout: 3000 };
const restoreRect = window.HTMLElement.prototype.getBoundingClientRect;

afterEach(() => {
  cleanup();
  resetClosedRefusedCanvasesForTests();
  window.HTMLElement.prototype.getBoundingClientRect = restoreRect;
});

function canvasWith(...frames: DesignFrame[]): DesignCanvas {
  return { ...emptyDesignCanvas(), revision: 1, frames };
}

function setup(
  doc: DesignCanvas,
  extra: Record<string, (...args: unknown[]) => unknown> = {},
): { calls: BotTestIpcCall[]; saved: () => DesignCanvas | undefined } {
  let revision = doc.revision;
  const calls = installBotTestIpc({
    "designCanvas:get": () => doc,
    "designCanvas:save": () => ({ ok: true, revision: (revision += 1) }),
    "designCanvas:grant": () => ({ grant: GRANT }),
    "designCanvas:watch": () => undefined,
    "designCanvas:capture": () => ({ error: "unavailable" }),
    "designCanvas:view:get": () => null,
    "designCanvas:view": () => undefined,
    "shortcut:get": () => ({
      overrides: undefined,
      effective: effectiveBindings(undefined),
      global: [],
    }),
    "app:renderer-ready": () => null,
    "app:setMenuCommands": () => true,
    ...extra,
  });
  const saved = () => {
    const saves = calls.filter((call) => call.channel === "designCanvas:save");
    return saves[saves.length - 1]?.args[1] as DesignCanvas | undefined;
  };
  return { calls, saved };
}

/** Every element measures as the 1000 x 800 canvas, so "the view" has a known centre. */
function measureCanvasAt1000x800() {
  window.HTMLElement.prototype.getBoundingClientRect = function () {
    return {
      x: 0,
      y: 0,
      top: 0,
      left: 0,
      width: 1000,
      height: 800,
      right: 1000,
      bottom: 800,
      toJSON: () => ({}),
    } as DOMRect;
  };
}

async function mount(
  options: {
    designLive?: boolean;
    commands?: boolean;
    hidden?: boolean;
    children?: React.ReactNode;
  } = {},
) {
  const client = new QueryClient({
    defaultOptions: { queries: { retry: false, gcTime: Number.POSITIVE_INFINITY } },
  });
  client.setQueryData(["shortcuts"], {
    overrides: undefined,
    effective: effectiveBindings(undefined),
    global: [],
  });
  const region = (hidden: boolean) => (
    <DesignCanvasRegion
      chatId="chat-1"
      workspaceId="workspace-1"
      width={1000}
      placement="split"
      hidden={hidden}
    />
  );
  const tree = (hidden: boolean) => {
    const inner = (
      <QueryClientProvider client={client}>
        {options.commands ? (
          <CommandSystemProvider>
            {options.children}
            {region(hidden)}
          </CommandSystemProvider>
        ) : (
          region(hidden)
        )}
      </QueryClientProvider>
    );
    // The app's root provides tooltips (5c's disabled Adopt explains itself in one).
    return options.designLive === undefined ? (
      <TooltipProvider>{inner}</TooltipProvider>
    ) : (
      <AppCapabilitiesProvider
        capabilities={{
          ...DISABLED_APP_CAPABILITIES,
          designMode: true,
          designLive: options.designLive,
          platform: isMacPlatform() ? "darwin" : "linux",
        }}
      >
        <TooltipProvider>{inner}</TooltipProvider>
      </AppCapabilitiesProvider>
    );
  };
  const view = render(tree(options.hidden ?? false));
  // The landmark shows while the canvas loads; wait until the loaded canvas replaces the skeleton.
  await waitFor(
    () => assert.equal(screen.queryByRole("status", { name: "Loading canvas" }) === null, true),
    SAVE_WAIT,
  );
  const found = screen.getByRole("region", { name: "Design canvas" });
  // Let the grant and the first live-set pass land.
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 20));
  });
  mounted = { rerenderHidden: (hidden: boolean) => view.rerender(tree(hidden)) };
  return found;
}
let mounted: { rerenderHidden(hidden: boolean): void } | null = null;

async function chooseAdd(item: string) {
  const trigger = screen.getByRole("button", { name: "Add" });
  fireEvent.pointerDown(trigger, { button: 0, ctrlKey: false, pointerType: "mouse" });
  fireEvent.click(await screen.findByRole("menuitem", { name: item }));
}

const commandKey = isMacPlatform() ? { metaKey: true } : { ctrlKey: true };

test("an empty canvas invites a design or a note", async () => {
  setup(canvasWith());
  await mount();
  assert.ok(screen.getByText("Ask Aiden to design something, or add a note."));
});

async function choosePageItem(item: string, role: "menuitem" | "menuitemradio" = "menuitem") {
  const trigger = screen.getByRole("button", { name: /^Page: / });
  fireEvent.pointerDown(trigger, { button: 0, ctrlKey: false, pointerType: "mouse" });
  fireEvent.click(await screen.findByRole(role, { name: item }));
}

test("the Note button places a note in the middle of the view and puts the cursor in it", async () => {
  measureCanvasAt1000x800();
  const { saved } = setup(canvasWith());
  await mount();
  fireEvent.click(screen.getByRole("button", { name: "Note" }));

  const field = await screen.findByRole("textbox", { name: "Note text" });
  assert.equal(document.activeElement === field, true, "the cursor is in the new note");
  await waitFor(() => assert.equal(saved()?.frames.length, 1), SAVE_WAIT);
  const note = saved()!.frames[0]!;
  assert.equal(note.kind, "note");
  assert.equal(note.createdBy, "person");
  // Centred: the box's middle is the middle of the 1000 x 800 view at zoom 1.
  assert.equal(note.x + note.w / 2, 500);
  assert.equal(note.y + note.h / 2, 400);
});

test("Add → Group adds an empty group called Group", async () => {
  const { saved } = setup(canvasWith());
  await mount();
  await chooseAdd("Group");
  assert.ok(await screen.findByRole("group", { name: "Group" }));
  await waitFor(() => assert.equal(saved()?.frames[0]?.kind, "group"), SAVE_WAIT);
  assert.equal(saved()!.frames[0]!.title, "Group");
});

test("Add → File… asks for a workspace page and frames the one chosen", async () => {
  const { calls, saved } = setup(canvasWith(), {
    "designCanvas:pickFile": () => ({ path: "design/hero.html" }),
  });
  await mount();
  await chooseAdd("File…");
  await waitFor(() => assert.equal(saved()?.frames.length, 1), SAVE_WAIT);
  assert.deepEqual(calls.find((call) => call.channel === "designCanvas:pickFile")?.args, [
    "chat-1",
    "file",
  ]);
  const frame = saved()!.frames[0]!;
  assert.equal(frame.kind, "file");
  assert.equal(frame.path, "design/hero.html");
  assert.equal(frame.title, "hero.html");
});

test("cancelling the file picker adds nothing", async () => {
  const { calls } = setup(canvasWith(), { "designCanvas:pickFile": () => ({ cancelled: true }) });
  await mount();
  await chooseAdd("File…");
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 900));
  });
  assert.equal(
    calls.some((call) => call.channel === "designCanvas:save"),
    false,
  );
});

test("Delete removes the selected frame and Command-Z brings it back", async () => {
  const sticky: DesignFrame = {
    id: "n1",
    kind: "note",
    title: "Sticky",
    x: 0,
    y: 0,
    w: 240,
    h: 160,
    text: "hello",
    pageId: "page-1",
    createdBy: "person",
  };
  setup(canvasWith(sticky));
  const region = await mount();
  fireEvent.click(screen.getByRole("group", { name: "Sticky" }));
  region.focus();
  fireEvent.keyDown(region, { key: "Delete", code: "Delete" });
  await waitFor(() => assert.equal(screen.queryByRole("group", { name: "Sticky" }) === null, true));

  fireEvent.keyDown(region, { key: "z", code: "KeyZ", ...commandKey });
  assert.ok(await screen.findByRole("group", { name: "Sticky" }));
});

/** The chat's composer beside the canvas, taking stray typing the way the chat pane does. */
function ChatComposer() {
  const ref = React.useRef<HTMLTextAreaElement>(null);
  useComposerTypeFocus(ref);
  return <textarea aria-label="Message" ref={ref} />;
}

test("canvas keys with a printable character stay with the canvas instead of typing into the chat", async () => {
  const sticky: DesignFrame = {
    id: "n1",
    kind: "note",
    title: "Sticky",
    x: 0,
    y: 0,
    w: 240,
    h: 160,
    text: "hello",
    pageId: "page-1",
    createdBy: "person",
  };
  setup(canvasWith(sticky));
  render(<ChatComposer />);
  const composer = screen.getByRole("textbox", { name: "Message" }) as HTMLTextAreaElement;
  // happy-dom lays nothing out; the composer counts as on screen, as it is in the app.
  composer.getClientRects = () => [new DOMRect(0, 0, 400, 40)] as unknown as DOMRectList;
  const region = await mount();
  const frame = screen
    .getByRole("group", { name: "Sticky" })
    .closest<HTMLElement>(".react-flow__node")!;
  fireEvent.click(frame);
  frame.focus();

  fireEvent.keyDown(frame, { key: "h", code: "KeyH" });
  fireEvent.keyDown(frame, { key: "@", code: "Digit2", shiftKey: true });

  assert.equal(region.getAttribute("data-tool"), "hand", "H picked the hand tool");
  assert.equal(composer.value, "");
  assert.notEqual(document.activeElement, composer);
});

test("Enter on a selected page enters it, so the keyboard reaches what a double-click does", async () => {
  const hero: DesignFrame = {
    id: "f1",
    kind: "file",
    title: "Hero",
    x: 0,
    y: 0,
    w: 640,
    h: 436,
    path: "design/hero.html",
    designWidth: 1280,
    pageId: "page-1",
    createdBy: "aiden",
  };
  const sticky: DesignFrame = {
    id: "n1",
    kind: "note",
    title: "Sticky",
    x: 700,
    y: 0,
    w: 240,
    h: 160,
    text: "hello",
    pageId: "page-1",
    createdBy: "person",
  };
  setup(canvasWith(hero, sticky));
  const region = await mount();
  const entered = () =>
    document.querySelector("iframe")?.parentElement?.classList.contains("nodrag") === true;

  fireEvent.click(screen.getByRole("group", { name: "Sticky" }));
  region.focus();
  fireEvent.keyDown(region, { key: "Enter", code: "Enter" });
  assert.equal(entered(), false, "a note is not a page to enter");

  fireEvent.click(screen.getByRole("group", { name: "Hero" }));
  region.focus();
  fireEvent.keyDown(region, { key: "Enter", code: "Enter" });
  await waitFor(() => assert.equal(entered(), true));
  assert.equal(
    document.querySelector("iframe")!.getAttribute("tabindex"),
    "0",
    "Tab now reaches the page",
  );
});

test("a change the app cannot save says so instead of failing silently", async () => {
  setup(canvasWith(), {
    "designCanvas:save": () => {
      throw new Error("chat is gone");
    },
  });
  render(<Toaster />);
  await mount();
  fireEvent.click(screen.getByRole("button", { name: "Note" }));
  assert.ok(
    await screen.findByText("The canvas couldn't save your latest changes.", {}, SAVE_WAIT),
  );
});

test("Escape leaves an entered frame without leaving design mode", async () => {
  const hero: DesignFrame = {
    id: "f1",
    kind: "file",
    title: "Hero",
    x: 0,
    y: 0,
    w: 640,
    h: 436,
    path: "design/hero.html",
    designWidth: 1280,
    pageId: "page-1",
    createdBy: "aiden",
  };
  const { calls } = setup(canvasWith(hero));
  const region = await mount();
  fireEvent.doubleClick(screen.getByRole("group", { name: "Hero" }));
  const iframe = await waitFor(() => {
    const element = document.querySelector("iframe");
    assert.ok(element);
    return element;
  });
  assert.equal(
    iframe.parentElement!.classList.contains("nodrag"),
    true,
    "entered: the page takes the pointer",
  );

  region.focus();
  fireEvent.keyDown(region, { key: "Escape", code: "Escape" });
  await waitFor(() => {
    const element = document.querySelector("iframe");
    assert.equal(element === null || !element.parentElement!.classList.contains("nodrag"), true);
  });
  assert.equal(
    calls.some((call) => call.channel === "chats:setDesignMode"),
    false,
  );
  assert.ok(screen.getByRole("region", { name: "Design canvas" }), "the canvas is still open");
});

test("the canvas watches its pages and reloads one when its file changes", async () => {
  const hero: DesignFrame = {
    id: "f1",
    kind: "file",
    title: "Hero",
    x: 0,
    y: 0,
    w: 640,
    h: 436,
    path: "design/hero.html",
    designWidth: 1280,
    pageId: "page-1",
    createdBy: "aiden",
  };
  const pic: DesignFrame = {
    id: "i1",
    kind: "image",
    title: "Logo",
    x: 700,
    y: 0,
    w: 200,
    h: 200,
    path: "assets/logo.png",
    pageId: "page-1",
    createdBy: "person",
  };
  const { calls } = setup(canvasWith(hero, pic));
  await mount();
  await waitFor(() =>
    assert.deepEqual(calls.filter((call) => call.channel === "designCanvas:watch").pop()?.args, [
      "chat-1",
      ["design/hero.html", "assets/logo.png"],
    ]),
  );
  fireEvent.doubleClick(screen.getByRole("group", { name: "Hero" }));
  const src = () => document.querySelector("iframe")?.getAttribute("src");
  await waitFor(() => assert.equal(src(), `aiden-design://${GRANT}/design/hero.html`));

  act(() =>
    emitBotTestNotification("designCanvas:filesChanged", {
      chatId: "chat-2",
      paths: ["design/hero.html"],
    }),
  );
  assert.equal(
    src(),
    `aiden-design://${GRANT}/design/hero.html`,
    "another chat's change is not ours",
  );
  act(() =>
    emitBotTestNotification("designCanvas:filesChanged", {
      chatId: "chat-1",
      paths: ["design/hero.html"],
    }),
  );
  await waitFor(() => assert.equal(src(), `aiden-design://${GRANT}/design/hero.html?v=1`));
  assert.equal(
    screen.getByRole("img", { name: "Logo" }).getAttribute("src"),
    `aiden-design://${GRANT}/assets/logo.png`,
    "an unchanged image keeps its address",
  );
});

test("a text edit written to a file shown twice reloads only the other frame", async () => {
  // Two frames of one file, as ⌘D or Duplicate page leaves them.
  measureCanvasAt1000x800();
  const hero: DesignFrame = {
    id: "f1",
    kind: "file",
    title: "Hero",
    x: 0,
    y: 0,
    w: 300,
    h: 300,
    path: "design/hero.html",
    designWidth: 1280,
    pageId: "page-1",
    createdBy: "aiden",
  };
  const copy: DesignFrame = { ...hero, id: "f2", title: "Hero copy", x: 400 };
  const { calls } = setup(canvasWith(hero, copy), {
    "designCanvas:editText": () => ({ ok: true }),
  });
  await mount();
  fireEvent.doubleClick(screen.getByRole("group", { name: "Hero" }));
  const frame = (id: string) =>
    document.querySelector<HTMLIFrameElement>(`iframe[data-frame-id="${id}"]`);
  await waitFor(() => {
    assert.equal(frame("f1")?.getAttribute("src"), `aiden-design://${GRANT}/design/hero.html`);
    assert.equal(frame("f2")?.getAttribute("src"), `aiden-design://${GRANT}/design/hero.html`);
  });

  // happy-dom loads no pages, so the edited frame gets a stand-in window to post from.
  const edited = frame("f1")!;
  const guest = { postMessage: () => undefined } as unknown as Window;
  Object.defineProperty(edited, "contentWindow", { configurable: true, get: () => guest });
  act(() => {
    window.dispatchEvent(
      new window.MessageEvent("message", {
        source: guest,
        data: {
          type: "aiden-design:edit-end",
          cancelled: false,
          plain: true,
          changes: [{ before: "Ship faster", after: "Ship sooner" }],
          beforeHtml: "<h1>Ship faster</h1>",
          afterHtml: "<h1>Ship sooner</h1>",
          element: null,
        },
      }),
    );
  });
  await waitFor(
    () =>
      assert.equal(
        frame("f2")?.getAttribute("src"),
        `aiden-design://${GRANT}/design/hero.html?v=1`,
      ),
    SAVE_WAIT,
  );
  assert.deepEqual(
    calls.find((call) => call.channel === "designCanvas:editText")?.args.slice(0, 2),
    ["chat-1", "f1"],
  );
  assert.equal(frame("f1"), edited, "the frame being edited is not replaced");
  assert.equal(
    edited.getAttribute("src"),
    `aiden-design://${GRANT}/design/hero.html`,
    "and keeps the page it shows",
  );

  // A later change of the file reloads both frames.
  act(() =>
    emitBotTestNotification("designCanvas:filesChanged", {
      chatId: "chat-1",
      paths: ["design/hero.html"],
    }),
  );
  await waitFor(() => {
    assert.equal(frame("f1")?.getAttribute("src"), `aiden-design://${GRANT}/design/hero.html?v=2`);
    assert.equal(frame("f2")?.getAttribute("src"), `aiden-design://${GRANT}/design/hero.html?v=2`);
  });
});

test("a page edited in place does not show its picture from before the edit once it stops being live", async () => {
  measureCanvasAt1000x800();
  // A small page and six larger ones: only six frames run a real page, so the
  // small one shows its snapshot unless it is entered.
  const edited: DesignFrame = {
    id: "kept-1",
    kind: "file",
    title: "Hero",
    x: 0,
    y: 600,
    w: 100,
    h: 100,
    path: "design/hero.html",
    designWidth: 1280,
    pageId: "page-1",
    createdBy: "aiden",
  };
  const others = Array.from(
    { length: 6 },
    (_, index): DesignFrame => ({
      ...edited,
      id: `other-${index}`,
      title: `Other ${index}`,
      path: `design/other-${index}.html`,
      x: (index % 3) * 320,
      y: Math.floor(index / 3) * 260,
      w: 300,
      h: 240,
    }),
  );
  const before = "data:image/png;base64,QkVGT1JF";
  // Taken when the page last left the live set, before the edit.
  designFrameSnapshots.set("kept-1", 0, before);
  const { calls } = setup(canvasWith(edited, ...others), {
    "designCanvas:editText": () => ({ ok: true }),
  });
  const region = await mount();
  const picture = () =>
    screen.getByRole("group", { name: "Hero" }).querySelector("img")?.getAttribute("src") ?? null;
  await waitFor(() => assert.equal(picture(), before));

  fireEvent.doubleClick(screen.getByRole("group", { name: "Hero" }));
  const frame = await waitFor(() => {
    const element = document.querySelector<HTMLIFrameElement>('iframe[data-frame-id="kept-1"]');
    assert.ok(element);
    return element;
  });
  const guest = { postMessage: () => undefined } as unknown as Window;
  Object.defineProperty(frame, "contentWindow", { configurable: true, get: () => guest });
  act(() => {
    window.dispatchEvent(
      new window.MessageEvent("message", {
        source: guest,
        data: {
          type: "aiden-design:edit-end",
          cancelled: false,
          plain: true,
          changes: [{ before: "Ship faster", after: "Ship sooner" }],
          beforeHtml: "<h1>Ship faster</h1>",
          afterHtml: "<h1>Ship sooner</h1>",
          element: null,
        },
      }),
    );
  });
  await waitFor(
    () =>
      assert.equal(
        calls.some((call) => call.channel === "designCanvas:editText"),
        true,
      ),
    SAVE_WAIT,
  );
  // The rest of the write is promise callbacks, all run before the next task.
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 0));
  });

  // Leaving the page and clearing the selection drops it from the live set.
  region.focus();
  fireEvent.keyDown(region, { key: "Escape", code: "Escape" });
  fireEvent.keyDown(region, { key: "Escape", code: "Escape" });
  // Compared as a boolean: a failed strict assert on the element itself diffs
  // happy-dom's whole inspected iframe against null, which takes long enough
  // that waitFor's interval and timeout never get to run.
  await waitFor(
    () =>
      assert.equal(
        document.querySelector('iframe[data-frame-id="kept-1"]') === null,
        true,
        "the page left the live set",
      ),
    SAVE_WAIT,
  );
  // Its capture as it left came back empty, so it has no picture of the edited page yet.
  const hero = screen.getByRole("group", { name: "Hero" });
  assert.equal(picture(), null, "the picture from before the edit is gone");
  assert.ok(
    within(hero).getByRole("img", { name: "Hero" }),
    "the frame shows its skeleton instead",
  );

  // Live again, it runs the page, which shows the edit.
  fireEvent.doubleClick(hero);
  await waitFor(() =>
    assert.equal(document.querySelector('iframe[data-frame-id="kept-1"]') === null, false),
  );
});

test("a visual Aiden draws again under the same title replaces the one in its frame", async () => {
  const chart: DesignFrame = {
    id: "a1",
    kind: "artifact",
    title: "Chart",
    x: 0,
    y: 0,
    w: 640,
    h: 480,
    mediaId: "m1",
    pageId: "page-1",
    createdBy: "aiden",
  };
  let doc = canvasWith(chart);
  const { calls } = setup(doc, {
    "designCanvas:get": () => doc,
    "chats:htmlArtifactSrcdoc": (input) => {
      const { mediaId } = input as { mediaId: string };
      return { title: "Chart", src: `aiden-genui://preview/${mediaId}` };
    },
  });
  await mount();
  fireEvent.doubleClick(screen.getByRole("group", { name: "Chart" }));
  const src = () => document.querySelector("iframe")?.getAttribute("src");
  await waitFor(() => assert.equal(src(), "aiden-genui://preview/m1"), SAVE_WAIT);

  // Aiden's next reply swaps the frame's media; main saves and announces it.
  doc = { ...doc, revision: 2, frames: [{ ...chart, mediaId: "m2" }] };
  act(() =>
    emitBotTestNotification("designCanvas:updated", {
      workspaceId: "workspace-1",
      chatId: "chat-1",
      revision: 2,
    }),
  );
  await waitFor(() => assert.equal(src(), "aiden-genui://preview/m2"), SAVE_WAIT);
  assert.deepEqual(
    calls
      .filter((call) => call.channel === "chats:htmlArtifactSrcdoc")
      .map((call) => (call.args[0] as { mediaId: string }).mediaId),
    ["m1", "m2"],
  );
});

test("a visual another chat of the workspace made loads through that chat", async () => {
  const chart: DesignFrame = {
    id: "a1",
    kind: "artifact",
    title: "Chart",
    x: 0,
    y: 0,
    w: 640,
    h: 480,
    mediaId: "m1",
    chatId: "chat-a",
    pageId: "page-1",
    createdBy: "aiden",
  };
  const { calls } = setup(canvasWith(chart), {
    "chats:htmlArtifactSrcdoc": (input) => ({
      title: "Chart",
      src: `aiden-genui://preview/${(input as { mediaId: string }).mediaId}`,
    }),
  });
  await mount();
  fireEvent.doubleClick(screen.getByRole("group", { name: "Chart" }));
  await waitFor(
    () =>
      assert.equal(
        document.querySelector("iframe")?.getAttribute("src"),
        "aiden-genui://preview/m1",
      ),
    SAVE_WAIT,
  );
  assert.deepEqual(
    calls
      .filter((call) => call.channel === "chats:htmlArtifactSrcdoc")
      .map((call) => (call.args[0] as { chatId: string }).chatId),
    ["chat-a"],
  );
});

test("a visual whose chat no longer has it says so and can be removed", async () => {
  const chart: DesignFrame = {
    id: "a1",
    kind: "artifact",
    title: "Chart",
    x: 0,
    y: 0,
    w: 640,
    h: 480,
    mediaId: "m1",
    chatId: "chat-gone",
    pageId: "page-1",
    createdBy: "aiden",
  };
  const { calls } = setup(canvasWith(chart), {
    "chats:htmlArtifactSrcdoc": () => undefined,
  });
  await mount();
  fireEvent.doubleClick(screen.getByRole("group", { name: "Chart" }));
  await waitFor(() => assert.ok(screen.getByText("Visual no longer available")), SAVE_WAIT);
  fireEvent.click(screen.getByRole("button", { name: "Remove frame" }));
  await waitFor(
    () => assert.equal(screen.queryByRole("group", { name: "Chart" }), null),
    SAVE_WAIT,
  );
  assert.equal(
    calls.filter((call) => call.channel === "chats:htmlArtifactSrcdoc").length,
    1,
    "it does not keep asking",
  );
});

test("Aiden's snapshot request is answered with a picture of the canvas region, and only for this chat", async () => {
  measureCanvasAt1000x800();
  const { calls } = setup(canvasWith(), {
    "designCanvas:capture": () => ({ dataUrl: "data:image/png;base64,iVBORw0KGgo=" }),
    "designCanvas:snapshotAnswer": () => true,
  });
  await mount();
  act(() =>
    emitBotTestNotification("designCanvas:snapshot", { requestId: "s0", chatId: "chat-2" }),
  );
  act(() =>
    emitBotTestNotification("designCanvas:snapshot", { requestId: "s1", chatId: "chat-1" }),
  );
  await waitFor(() =>
    assert.deepEqual(
      calls
        .filter((call) => call.channel === "designCanvas:snapshotAnswer")
        .map((call) => call.args),
      [["s1", "data:image/png;base64,iVBORw0KGgo="]],
    ),
  );
  assert.deepEqual(calls.find((call) => call.channel === "designCanvas:capture")?.args, [
    { x: 0, y: 0, width: 1000, height: 800 },
  ]);
});

const sticky = (id: string, title: string, pageId = "page-1"): DesignFrame => ({
  id,
  kind: "note",
  title,
  x: 0,
  y: 0,
  w: 240,
  h: 160,
  text: "",
  pageId,
  createdBy: "person",
});

function twoPageCanvas(): DesignCanvas {
  return {
    ...canvasWith(sticky("n1", "On home"), sticky("n2", "On pricing", "p2")),
    pages: [
      { id: "page-1", name: "Home" },
      { id: "p2", name: "Pricing" },
    ],
  };
}

const viewReports = (calls: BotTestIpcCall[]) =>
  calls
    .filter((call) => call.channel === "designCanvas:view")
    .map(
      (call) =>
        call.args[1] as { view?: { pageId: string }; focusId?: number; workspaceId?: string },
    );
const lastViewReport = (calls: BotTestIpcCall[]) =>
  viewReports(calls)[viewReports(calls).length - 1];

test("the canvas shows one page at a time; switching pages moves only this chat's view, saves nothing and is no undo step", async () => {
  const { calls } = setup(twoPageCanvas());
  const region = await mount();
  assert.ok(screen.getByRole("group", { name: "On home" }));
  assert.equal(screen.queryByRole("group", { name: "On pricing" }), null);
  assert.ok(screen.getByRole("button", { name: "Page: Home" }));

  await choosePageItem("Pricing", "menuitemradio");
  assert.ok(await screen.findByRole("group", { name: "On pricing" }));
  assert.equal(screen.queryByRole("group", { name: "On home" }), null);
  assert.ok(screen.getByRole("button", { name: "Page: Pricing" }));
  // Main hears the chat's page; the shared canvas is not saved.
  await waitFor(() => assert.equal(lastViewReport(calls)?.view?.pageId, "p2"), SAVE_WAIT);
  assert.equal(lastViewReport(calls)?.workspaceId, "workspace-1");
  region.focus();
  fireEvent.keyDown(region, { key: "z", code: "KeyZ", ...commandKey });
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, DESIGN_CANVAS_SAVE_DELAY_MS + 100));
  });
  // A canvas an earlier test closed may still flush its own edits here; none of this canvas's are saved.
  const savesOfThisCanvas = calls.filter(
    (call) =>
      call.channel === "designCanvas:save" &&
      (call.args[1] as DesignCanvas).pages.some((page) => page.id === "p2"),
  );
  assert.equal(savesOfThisCanvas.length, 0, "nothing was saved");
  assert.ok(
    screen.getByRole("button", { name: "Page: Pricing" }),
    "undo does not take the page switch back",
  );
});

test("the canvas opens on the chat's kept page, and on the first page when that page no longer exists", async () => {
  setup(twoPageCanvas(), {
    "designCanvas:view:get": () => ({
      pageId: "p2",
      viewport: { x: 0, y: 0, zoom: 1 },
      focusId: 0,
      viewports: {},
    }),
  });
  await mount();
  assert.ok(screen.getByRole("button", { name: "Page: Pricing" }));
  cleanup();

  setup(twoPageCanvas(), {
    "designCanvas:view:get": () => ({
      pageId: "deleted",
      viewport: { x: 0, y: 0, zoom: 1 },
      focusId: 0,
      viewports: {},
    }),
  });
  await mount();
  assert.ok(screen.getByRole("button", { name: "Page: Home" }));
  assert.ok(screen.getByRole("group", { name: "On home" }));
});

test("Aiden's focus on frames of another page shows that page; a counted focus naming no page finds its frames' page", async () => {
  const { calls } = setup(twoPageCanvas());
  await mount();
  act(() =>
    emitBotTestNotification("designCanvas:focus", {
      chatId: "chat-1",
      pageId: "p2",
      frameIds: ["n2"],
      focusId: 2,
    }),
  );
  assert.ok(await screen.findByRole("button", { name: "Page: Pricing" }));
  await waitFor(
    () =>
      assert.equal(
        lastViewReport(calls)?.focusId,
        2,
        "the report says the canvas has seen Aiden's page change",
      ),
    SAVE_WAIT,
  );

  act(() =>
    emitBotTestNotification("designCanvas:focus", {
      chatId: "chat-1",
      frameIds: ["n1"],
      focusId: 3,
    }),
  );
  assert.ok(await screen.findByRole("button", { name: "Page: Home" }));
  assert.ok(await screen.findByRole("group", { name: "On home" }));
});

test("a fit main did not count never takes the canvas back to a page a later page change left", async () => {
  const { calls } = setup(twoPageCanvas());
  await mount();
  // Aiden shows Pricing; then a fit for frames placed earlier on Home arrives late.
  act(() =>
    emitBotTestNotification("designCanvas:focus", {
      chatId: "chat-1",
      pageId: "p2",
      frameIds: ["n2"],
      focusId: 2,
    }),
  );
  assert.ok(await screen.findByRole("button", { name: "Page: Pricing" }));
  act(() =>
    emitBotTestNotification("designCanvas:focus", {
      chatId: "chat-1",
      pageId: "page-1",
      frameIds: ["n1"],
    }),
  );
  // A late fit that names only its frames is held to the page on screen too.
  act(() => emitBotTestNotification("designCanvas:focus", { chatId: "chat-1", frameIds: ["n1"] }));
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, DESIGN_VIEW_REPORT_DELAY_MS + 100));
  });
  assert.ok(screen.getByRole("button", { name: "Page: Pricing" }), "the canvas stays on Pricing");
  // Main hears Pricing with Aiden's change, never Home.
  await waitFor(() => assert.equal(lastViewReport(calls)?.focusId, 2), SAVE_WAIT);
  assert.equal(lastViewReport(calls)?.view?.pageId, "p2");
  assert.equal(
    viewReports(calls).some((report) => report.view?.pageId === "page-1" && report.focusId === 2),
    false,
  );
});

test("Aiden's page change applies even when the person just moved the canvas and its frames are not fitted", async () => {
  const { calls } = setup(twoPageCanvas());
  const region = await mount();
  // The person is working on the canvas, so Aiden does not take the view away by fitting.
  fireEvent.pointerDown(region);
  act(() =>
    emitBotTestNotification("designCanvas:focus", {
      chatId: "chat-1",
      pageId: "p2",
      frameIds: ["n2"],
      focusId: 5,
    }),
  );
  assert.ok(await screen.findByRole("button", { name: "Page: Pricing" }));
  await waitFor(() => assert.equal(lastViewReport(calls)?.focusId, 5), SAVE_WAIT);
});

test("a page change Aiden sent before the canvas loaded still shows its page, even once too old to fit its frames", async () => {
  const { calls } = setup(twoPageCanvas());
  // The chat area keeps focus requests while the canvas is still loading.
  function ChatArea() {
    useCanvasFocusRequests(true);
    return null;
  }
  render(<ChatArea />);
  const now = Date.now;
  Date.now = () => now() - 60_000;
  try {
    act(() =>
      emitBotTestNotification("designCanvas:focus", {
        chatId: "chat-1",
        pageId: "p2",
        frameIds: ["n2"],
        focusId: 7,
      }),
    );
  } finally {
    Date.now = now;
  }
  await mount();
  assert.ok(await screen.findByRole("button", { name: "Page: Pricing" }));
  await waitFor(() => assert.equal(lastViewReport(calls)?.focusId, 7), SAVE_WAIT);
  assert.equal(lastViewReport(calls)?.view?.pageId, "p2");
});

test("each chat of the workspace keeps its own page: A shows Pricing, B opens on Home, and A comes back to Pricing", async () => {
  const kept = new Map<
    string,
    { pageId: string; viewport: { x: number; y: number; zoom: number } }
  >();
  setup(twoPageCanvas(), {
    "designCanvas:view": (chatId, report) => {
      const { view } = report as {
        view?: { pageId: string; viewport: { x: number; y: number; zoom: number } };
      };
      if (view) kept.set(chatId as string, view);
    },
    "designCanvas:view:get": (chatId) => {
      const view = kept.get(chatId as string);
      return view ? { ...view, focusId: 0, viewports: { [view.pageId]: view.viewport } } : null;
    },
  });
  const region = (chatId: string) => (
    <QueryClientProvider
      client={
        new QueryClient({
          defaultOptions: { queries: { retry: false, gcTime: Number.POSITIVE_INFINITY } },
        })
      }
    >
      <DesignCanvasRegion
        chatId={chatId}
        workspaceId="workspace-1"
        width={1000}
        placement="split"
        hidden={false}
      />
    </QueryClientProvider>
  );
  const shown = render(region("chat-a"));
  assert.ok(await screen.findByRole("button", { name: "Page: Home" }));
  await choosePageItem("Pricing", "menuitemradio");
  assert.ok(await screen.findByRole("group", { name: "On pricing" }));

  // Switching chats sends A's last change before B's canvas reads its own view.
  shown.rerender(region("chat-b"));
  await waitFor(() => assert.equal(kept.get("chat-a")?.pageId, "p2"), SAVE_WAIT);
  assert.ok(await screen.findByRole("group", { name: "On home" }), "B opens on the first page");

  shown.rerender(region("chat-a"));
  assert.ok(await screen.findByRole("group", { name: "On pricing" }), "A is back on its page");
  assert.ok(screen.getByRole("button", { name: "Page: Pricing" }));
});

test("when another chat deletes the page on screen, the canvas goes back to the page it showed before", async () => {
  let doc = twoPageCanvas();
  setup(doc, { "designCanvas:get": () => doc });
  await mount();
  await choosePageItem("Pricing", "menuitemradio");
  assert.ok(await screen.findByRole("group", { name: "On pricing" }));

  doc = {
    ...doc,
    revision: doc.revision + 1,
    pages: doc.pages.filter((page) => page.id !== "p2"),
    frames: doc.frames.filter((frame) => frame.pageId !== "p2"),
  };
  act(() =>
    emitBotTestNotification("designCanvas:updated", {
      workspaceId: "workspace-1",
      chatId: "chat-2",
      revision: doc.revision,
    }),
  );
  assert.ok(await screen.findByRole("group", { name: "On home" }, SAVE_WAIT));
  assert.ok(screen.getByRole("button", { name: "Page: Home" }));
});

test("when another chat deletes the page on screen, the canvas shows this chat's claim", async () => {
  const base = twoPageCanvas();
  let doc: DesignCanvas = {
    ...base,
    pages: [...base.pages, { id: "p3", name: "Ideas" }],
    frames: [...base.frames, sticky("n3", "On ideas", "p3")],
    chatPages: { "chat-1": "p3" },
  };
  setup(doc, { "designCanvas:get": () => doc });
  await mount();
  assert.ok(
    screen.getByRole("button", { name: "Page: Ideas" }),
    "with no kept view, the canvas opens on the claim",
  );
  await choosePageItem("Pricing", "menuitemradio");
  assert.ok(await screen.findByRole("group", { name: "On pricing" }));

  doc = {
    ...doc,
    revision: doc.revision + 1,
    pages: doc.pages.filter((page) => page.id !== "p2"),
    frames: doc.frames.filter((frame) => frame.pageId !== "p2"),
  };
  act(() =>
    emitBotTestNotification("designCanvas:updated", {
      workspaceId: "workspace-1",
      chatId: "chat-2",
      revision: doc.revision,
    }),
  );
  assert.ok(await screen.findByRole("group", { name: "On ideas" }, SAVE_WAIT));
  assert.ok(screen.getByRole("button", { name: "Page: Ideas" }));
});

test("the page picker marks this chat's page and counts other chats on theirs", async () => {
  const doc: DesignCanvas = {
    ...canvasWith(),
    pages: [
      { id: "page-1", name: "Home" },
      { id: "p2", name: "Pricing" },
      { id: "p3", name: "Ideas" },
      { id: "p4", name: "Shared" },
      { id: "p5", name: "Empty" },
    ],
    chatPages: {
      "chat-1": "p4",
      "chat-2": "page-1",
      "chat-3": "p2",
      "chat-4": "p2",
      "chat-5": "p4",
      "chat-6": "p4",
    },
  };
  setup(doc);
  await mount();
  const trigger = screen.getByRole("button", { name: /^Page: / });
  assert.equal(
    trigger.getAttribute("aria-label"),
    "Page: Shared",
    "the trigger names only the page",
  );
  fireEvent.pointerDown(trigger, { button: 0, ctrlKey: false, pointerType: "mouse" });
  await screen.findByRole("menuitemradio", { name: /^Home/u });
  assert.deepEqual(
    screen
      .getAllByRole("menuitemradio")
      .map((row) => row.getAttribute("aria-label") ?? row.textContent),
    ["Home, 1 chat", "Pricing, 2 chats", "Ideas", "Shared, This chat · 2 more", "Empty"],
  );
  for (const name of ["Home, 1 chat", "Pricing, 2 chats", "Ideas", "Shared, This chat · 2 more"]) {
    assert.ok(screen.getByRole("menuitemradio", { name }), name);
  }
  assert.equal(screen.queryByText(/chat-\d/u), null, "no other chat is named");
});

test("the page picker reads This chat on a page only this chat uses", async () => {
  setup({ ...twoPageCanvas(), chatPages: { "chat-1": "p2" } });
  await mount();
  await choosePageItem("Pricing, This chat", "menuitemradio");
  assert.ok(
    await screen.findByRole("button", { name: "Page: Pricing" }),
    "choosing the marked row still shows the page",
  );
});

test("a new page starts empty and is shown; deleting it can be undone from the toast", async () => {
  const { saved } = setup(canvasWith(sticky("n1", "On home")));
  render(<Toaster />);
  await mount();
  await choosePageItem("New page");
  assert.ok(await screen.findByRole("button", { name: "Page: Page 2" }));
  assert.equal(screen.queryByRole("group", { name: "On home" }), null);
  await waitFor(
    () =>
      assert.deepEqual(
        saved()?.pages.map((page) => page.name),
        ["Page 1", "Page 2"],
      ),
    SAVE_WAIT,
  );

  await choosePageItem("Page 1", "menuitemradio");
  assert.ok(await screen.findByRole("group", { name: "On home" }));
  await choosePageItem("Delete page");
  assert.ok(
    await screen.findByRole("button", { name: "Page: Page 2" }),
    "the page after it is shown",
  );
  fireEvent.click(await screen.findByRole("button", { name: "Undo" }));
  assert.ok(
    await screen.findByRole("group", { name: "On home" }),
    "the page and its note are back",
  );
  assert.ok(screen.getByRole("button", { name: "Page: Page 1" }));
});

test("undoing a new page goes back to the page it was added from, not the first", async () => {
  setup(twoPageCanvas());
  const region = await mount();
  await choosePageItem("Pricing", "menuitemradio");
  assert.ok(await screen.findByRole("group", { name: "On pricing" }));
  await choosePageItem("New page");
  assert.ok(await screen.findByRole("button", { name: "Page: Page 3" }));
  region.focus();
  fireEvent.keyDown(region, { key: "z", code: "KeyZ", ...commandKey });
  assert.ok(await screen.findByRole("button", { name: "Page: Pricing" }));
  assert.ok(screen.getByRole("group", { name: "On pricing" }));
});

test("Rename page… names the page on screen", async () => {
  const { saved } = setup(canvasWith());
  await mount();
  await choosePageItem("Rename page…");
  const field = await screen.findByRole("textbox", { name: "Page name" });
  fireEvent.change(field, { target: { value: "  Checkout  " } });
  fireEvent.click(screen.getByRole("button", { name: "Rename" }));
  assert.ok(await screen.findByRole("button", { name: "Page: Checkout" }));
  await waitFor(() => assert.equal(saved()?.pages[0]?.name, "Checkout"), SAVE_WAIT);
});

test("double-clicking a frame's title renames it; Escape keeps the old name and F2 starts again", async () => {
  const { saved } = setup(canvasWith(sticky("n1", "Sticky")));
  const region = await mount();
  fireEvent.doubleClick(screen.getByText("Sticky"));
  let field = await screen.findByRole("textbox", { name: "Frame name" });
  fireEvent.change(field, { target: { value: "Ideas" } });
  fireEvent.keyDown(field, { key: "Escape", code: "Escape" });
  assert.ok(await screen.findByRole("group", { name: "Sticky" }), "Escape keeps the old name");

  fireEvent.click(screen.getByRole("group", { name: "Sticky" }));
  region.focus();
  fireEvent.keyDown(region, { key: "F2", code: "F2" });
  field = await screen.findByRole("textbox", { name: "Frame name" });
  fireEvent.change(field, { target: { value: "Ideas" } });
  fireEvent.keyDown(field, { key: "Enter", code: "Enter" });
  assert.ok(await screen.findByRole("group", { name: "Ideas" }));
  await waitFor(() => assert.equal(saved()?.frames[0]?.title, "Ideas"), SAVE_WAIT);

  region.focus();
  fireEvent.keyDown(region, { key: "z", code: "KeyZ", ...commandKey });
  assert.ok(await screen.findByRole("group", { name: "Sticky" }), "the rename is one undo step");
});

test("the comment tool drops a pin on the canvas, and a saved comment waits in the tray for Aiden", async () => {
  measureCanvasAt1000x800();
  const { saved } = setup(canvasWith());
  const region = await mount();
  region.focus();
  fireEvent.keyDown(region, { key: "c", code: "KeyC" });
  assert.equal(
    screen.getByRole("button", { name: "Comment" }).getAttribute("aria-pressed"),
    "true",
    "C turns on the comment tool",
  );

  fireEvent.click(document.querySelector(".react-flow__pane")!, { clientX: 300, clientY: 200 });
  const box = await screen.findByRole("dialog", { name: "New comment" });
  assert.ok(box.textContent?.includes("Canvas"), "the box says what the comment is attached to");
  const field = screen.getByRole("textbox", { name: "Comment" });
  assert.equal(document.activeElement, field);
  assert.equal(
    (screen.getByRole("checkbox", { name: "Send to Aiden" }) as HTMLElement).getAttribute(
      "aria-checked",
    ),
    "true",
  );
  fireEvent.change(field, { target: { value: "Add a footer here" } });
  fireEvent.keyDown(field, { key: "Enter", code: "Enter" });

  await waitFor(() => assert.equal(saved()?.comments.length, 1), SAVE_WAIT);
  const comment = saved()!.comments[0]!;
  assert.deepEqual(
    [comment.x, comment.y, comment.note, comment.queued, comment.frameId],
    [300, 200, "Add a footer here", true, undefined],
  );
  assert.ok(await screen.findByRole("button", { name: "Comment 1 on Canvas" }));

  const tray = designCommentTray("chat-1");
  assert.deepEqual(
    tray?.comments.map((entry) => [entry.label, entry.note]),
    [["Canvas", "Add a footer here"]],
  );
  assert.match(tray!.block(), /"note": "Add a footer here"/u);

  let send: DesignCommentSend | null | undefined;
  await act(async () => {
    send = await tray!.markSent([comment.id]);
  });
  // Saved before the message goes, not after the edit debounce, so Aiden's turn finds the comment sent.
  assert.equal(saved()?.comments[0]?.state, "sent", "saved by the time markSent resolves");
  assert.equal(designCommentTray("chat-1"), null, "a sent comment leaves the tray");
  assert.ok(await screen.findByRole("button", { name: "Comment 1 on Canvas, sent to Aiden" }));

  // The send then fails: the comment waits in the tray again.
  act(() => send!.undo());
  assert.deepEqual(
    designCommentTray("chat-1")?.comments.map((entry) => entry.note),
    ["Add a footer here"],
  );
  await waitFor(
    () =>
      assert.deepEqual([saved()?.comments[0]?.state, saved()?.comments[0]?.queued], ["open", true]),
    {
      timeout: DESIGN_CANVAS_SAVE_DELAY_MS / 2,
    },
  );
  assert.ok(await screen.findByRole("button", { name: "Comment 1 on Canvas" }));
});

test("when the canvas can't save a comment as sent, the comment stays in the tray and no send goes ahead", async () => {
  measureCanvasAt1000x800();
  let revision = 1;
  let refuse = false;
  const { saved } = setup(canvasWith(), {
    "designCanvas:save": () =>
      refuse
        ? { ok: false, reason: "invalid", issues: ["too big"] }
        : { ok: true, revision: (revision += 1) },
  });
  const region = await mount();
  region.focus();
  fireEvent.keyDown(region, { key: "c", code: "KeyC" });
  fireEvent.click(document.querySelector(".react-flow__pane")!, { clientX: 300, clientY: 200 });
  await screen.findByRole("dialog", { name: "New comment" });
  const field = screen.getByRole("textbox", { name: "Comment" });
  fireEvent.change(field, { target: { value: "Add a footer here" } });
  fireEvent.keyDown(field, { key: "Enter", code: "Enter" });
  await waitFor(() => assert.equal(saved()?.comments.length, 1), SAVE_WAIT);
  const comment = saved()!.comments[0]!;

  refuse = true;
  let send: DesignCommentSend | null | undefined;
  await act(async () => {
    send = await designCommentTray("chat-1")!.markSent([comment.id]);
  });
  assert.equal(send, null, "the composer is told not to send");
  assert.deepEqual(
    designCommentTray("chat-1")?.comments.map((entry) => entry.note),
    ["Add a footer here"],
    "the comment waits in the tray for the next try",
  );
  assert.ok(
    await screen.findByRole("button", { name: "Comment 1 on Canvas" }),
    "and is not shown as sent",
  );
});

test("a comment on a frame keeps its spot on the frame; with Send to Aiden off it stays a comment", async () => {
  measureCanvasAt1000x800();
  const sticky: DesignFrame = {
    id: "n1",
    kind: "note",
    title: "Sticky",
    x: 100,
    y: 100,
    w: 240,
    h: 160,
    text: "hello",
    pageId: "page-1",
    createdBy: "person",
  };
  const { saved } = setup(canvasWith(sticky));
  await mount();
  fireEvent.click(screen.getByRole("button", { name: "Comment" }));
  fireEvent.click(screen.getByRole("group", { name: "Sticky" }).closest(".react-flow__node")!, {
    clientX: 140,
    clientY: 150,
  });
  await screen.findByRole("dialog", { name: "New comment" });
  fireEvent.click(screen.getByRole("checkbox", { name: "Send to Aiden" }));
  fireEvent.change(screen.getByRole("textbox", { name: "Comment" }), {
    target: { value: "Shorter" },
  });
  fireEvent.click(screen.getByRole("button", { name: "Save" }));

  await waitFor(() => assert.equal(saved()?.comments.length, 1), SAVE_WAIT);
  const comment = saved()!.comments[0]!;
  assert.deepEqual(
    [comment.frameId, comment.x, comment.y, comment.queued],
    ["n1", 40, 50, undefined],
  );
  assert.equal(designCommentTray("chat-1"), null);

  // Opening it again shows the note; Escape closes the box, a second Escape leaves the tool.
  fireEvent.click(await screen.findByRole("button", { name: "Comment 1 on Sticky" }));
  const field = await screen.findByRole("textbox", { name: "Comment" });
  assert.equal((field as HTMLTextAreaElement).value, "Shorter");
  fireEvent.keyDown(field, { key: "Escape", code: "Escape" });
  await waitFor(() => assert.equal(screen.queryByRole("dialog"), null));
});

test("removing a frame removes its comments, and undo brings both back", async () => {
  const sticky: DesignFrame = {
    id: "n1",
    kind: "note",
    title: "Sticky",
    x: 0,
    y: 0,
    w: 240,
    h: 160,
    text: "hello",
    pageId: "page-1",
    createdBy: "person",
  };
  const doc = canvasWith(sticky);
  doc.comments = [
    {
      id: "c1",
      pageId: "page-1",
      frameId: "n1",
      x: 10,
      y: 10,
      note: "Bigger",
      state: "open",
      anchorState: "anchored",
      createdAt: "2026-11-05T10:00:00.000Z",
    },
  ];
  setup(doc);
  const region = await mount();
  assert.ok(screen.getByRole("button", { name: "Comment 1 on Sticky" }));
  fireEvent.click(screen.getByRole("group", { name: "Sticky" }));
  region.focus();
  fireEvent.keyDown(region, { key: "Delete", code: "Delete" });
  await waitFor(() =>
    assert.equal(screen.queryByRole("button", { name: "Comment 1 on Sticky" }), null),
  );
  fireEvent.keyDown(region, { key: "z", code: "KeyZ", ...commandKey });
  assert.ok(await screen.findByRole("button", { name: "Comment 1 on Sticky" }));
});

test("All comments lists comments by state, and choosing one shows its page and opens it", async () => {
  measureCanvasAt1000x800();
  const doc = canvasWith();
  doc.pages = [...doc.pages, { id: "p2", name: "Pricing" }];
  const at = "2026-11-05T10:00:00.000Z";
  doc.comments = [
    {
      id: "c1",
      pageId: "page-1",
      x: 10,
      y: 10,
      note: "Warmer colours",
      state: "open",
      anchorState: "anchored",
      createdAt: at,
    },
    {
      id: "c2",
      pageId: "p2",
      x: 40,
      y: 40,
      note: "Show yearly prices",
      state: "open",
      anchorState: "anchored",
      createdAt: "2026-11-05T11:00:00.000Z",
      reply: { text: "Should yearly be the default?", at },
    },
    {
      id: "c3",
      pageId: "page-1",
      x: 0,
      y: 0,
      note: "Done already",
      state: "resolved",
      anchorState: "anchored",
      createdAt: at,
      resolvedAt: at,
    },
  ];
  setup(doc);
  await mount();
  fireEvent.click(screen.getByRole("button", { name: "All comments, 2 open" }));
  const panel = await screen.findByRole("dialog", { name: "All comments" });
  assert.ok(panel.textContent?.includes("Warmer colours"));
  assert.ok(
    panel.textContent?.includes("Pricing · Canvas"),
    "with several pages each comment names its page",
  );
  assert.equal(panel.textContent?.includes("Done already"), false);
  fireEvent.click(screen.getByRole("radio", { name: "Resolved" }));
  assert.ok(panel.textContent?.includes("Done already"));
  fireEvent.click(screen.getByRole("radio", { name: "Open" }));

  fireEvent.click(screen.getByRole("button", { name: /Show yearly prices/u }));
  assert.ok(await screen.findByRole("button", { name: "Page: Pricing" }));
  const box = await screen.findByRole("dialog", { name: "Comment" });
  assert.equal(
    (screen.getByRole("textbox", { name: "Comment" }) as HTMLTextAreaElement).value,
    "Show yearly prices",
  );
  assert.ok(
    within(box)
      .getByRole("region", { name: "Aiden's reply" })
      .textContent?.includes("Should yearly be the default?"),
    "Aiden's reply shows under the note",
  );
});

test("the pen in the comment box draws marks over a frame, saved as fractions of it", async () => {
  measureCanvasAt1000x800();
  const sticky: DesignFrame = {
    id: "n1",
    kind: "note",
    title: "Sticky",
    x: 100,
    y: 100,
    w: 200,
    h: 100,
    text: "hello",
    pageId: "page-1",
    createdBy: "person",
  };
  const { saved } = setup(canvasWith(sticky));
  await mount();
  fireEvent.click(screen.getByRole("button", { name: "Comment" }));
  fireEvent.click(screen.getByRole("group", { name: "Sticky" }).closest(".react-flow__node")!, {
    clientX: 120,
    clientY: 120,
  });
  await screen.findByRole("dialog", { name: "New comment" });
  fireEvent.click(screen.getByRole("button", { name: "Draw marks" }));
  const surface = document.querySelector("[data-design-draw]")!;
  fireEvent.pointerDown(surface, { button: 0, pointerId: 1, clientX: 100, clientY: 100 });
  fireEvent.pointerMove(surface, { pointerId: 1, clientX: 200, clientY: 150 });
  fireEvent.pointerMove(surface, { pointerId: 1, clientX: 300, clientY: 200 });
  fireEvent.pointerUp(surface, { pointerId: 1 });
  assert.ok(screen.getByRole("button", { name: "Clear marks" }));
  fireEvent.change(screen.getByRole("textbox", { name: "Comment" }), {
    target: { value: "Circle this" },
  });
  fireEvent.click(screen.getByRole("button", { name: "Save" }));

  await waitFor(() => assert.equal(saved()?.comments.length, 1), SAVE_WAIT);
  assert.deepEqual(saved()!.comments[0]!.marks, [
    {
      points: [
        [0, 0],
        [0.5, 0.5],
        [1, 1],
      ],
    },
  ]);
  assert.equal(document.querySelector("[data-design-draw]"), null, "saving puts the pen away");
});

test("the side panel opens again on the tab it was left on, Tweaks included", async () => {
  setup(canvasWith());
  window.localStorage.setItem(
    "aiden.design.sidePanel",
    JSON.stringify({ open: true, tab: "tweaks" }),
  );
  try {
    await mount();
    const tweaks = screen.getByRole("radio", { name: "Tweaks" });
    assert.equal(tweaks.getAttribute("aria-checked"), "true");
    assert.ok(screen.getByText("Select a page or an artifact to change how it looks."));
  } finally {
    window.localStorage.removeItem("aiden.design.sidePanel");
  }
});

test("while the canvas can't be saved, the Code tab says so instead of reading an older copy of the page", async () => {
  const hero: DesignFrame = {
    id: "f1",
    kind: "file",
    title: "Hero",
    x: 0,
    y: 0,
    w: 640,
    h: 436,
    path: "design/hero.html",
    designWidth: 1280,
    pageId: "page-1",
    createdBy: "aiden",
  };
  const { calls } = setup(canvasWith(hero), {
    "designCanvas:save": () => {
      throw new Error("chat is gone");
    },
    "designCanvas:source": () => ({ text: "<h1>Hero</h1>", truncated: false }),
  });
  render(<Toaster />);
  window.localStorage.setItem(
    "aiden.design.sidePanel",
    JSON.stringify({ open: true, tab: "code" }),
  );
  try {
    await mount();
    fireEvent.click(screen.getByRole("button", { name: "Note" }));
    assert.ok(
      await screen.findByText("The canvas couldn't save your latest changes.", {}, SAVE_WAIT),
    );

    fireEvent.click(screen.getByRole("group", { name: "Hero" }));
    assert.ok(
      await screen.findByText(
        "The canvas couldn't be saved, so the code can't be shown yet.",
        {},
        SAVE_WAIT,
      ),
    );
    assert.equal(
      calls.some((call) => call.channel === "designCanvas:source"),
      false,
    );
  } finally {
    window.localStorage.removeItem("aiden.design.sidePanel");
  }
});

// ── 3c: live app frames' edges and corners (S89) ──

const APP_SNAPSHOT = {
  workspaceId: "workspace-1",
  target: "single",
  apps: [
    {
      workspaceId: "workspace-1",
      appRoot: ".",
      source: "started",
      frameworkLabel: "Vite",
      phase: "stopped",
      since: 1,
      revision: 1,
    },
  ],
  candidates: [],
  chosen: [],
};

function liveAppFrame(overrides: Partial<DesignFrame> = {}): DesignFrame {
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
    viewport: { width: 1280, height: 800 },
    scale: 0.5,
    ...overrides,
  };
}

async function mountLiveApp(
  doc: DesignCanvas,
  extra: Record<string, (...args: unknown[]) => unknown> = {},
) {
  const ipc = setup(doc, { "designApp:status:get": () => APP_SNAPSHOT, ...extra });
  const region = await mount({ designLive: true });
  return { ...ipc, region };
}

const mouse = (
  type: string,
  target: EventTarget,
  at: { x: number; y: number } = { x: 10, y: 10 },
) =>
  act(() => {
    target.dispatchEvent(
      new window.MouseEvent(type, {
        bubbles: true,
        cancelable: true,
        button: 0,
        view: window,
        clientX: at.x,
        clientY: at.y,
      }),
    );
  });
const ruler = () => document.querySelector<HTMLElement>(".design-viewport-ruler");
const nextTask = () =>
  act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 5));
  });

async function selectedAppControls() {
  fireEvent.click(screen.getByRole("group", { name: "Pricing" }));
  await waitFor(() => assert.ok(document.querySelector(".react-flow__resize-control.line.right")));
  return (position: string) =>
    document.querySelector<HTMLElement>(`.react-flow__resize-control.${position}`)!;
}

test("3c: a press on a resize control without a drag leaves no resize mode", async () => {
  await mountLiveApp(canvasWith(liveAppFrame()));
  const control = await selectedAppControls();
  mouse("mousedown", control("line.right"));
  assert.equal(ruler()?.dataset.side, "right", "the readout shows while the control is held");
  mouse("mouseup", window);
  // xyflow sends nothing for a press that never moved; the canvas clears the mode a task later.
  await nextTask();
  assert.equal(ruler(), null);
});

test("3c: a real drag clears its mode on the final change, not on a timer", async () => {
  const { saved } = await mountLiveApp(canvasWith(liveAppFrame()));
  const control = await selectedAppControls();
  mouse("mousedown", control("line.right"), { x: 640, y: 200 });
  mouse("mousemove", window, { x: 600, y: 200 });
  mouse("mouseup", window, { x: 600, y: 200 });
  assert.equal(ruler(), null, "cleared before any timer ran");
  await waitFor(() => {
    const app = saved()?.frames.find((frame) => frame.id === "app-1");
    assert.ok(app);
    assert.equal(app.scale, 0.5, "an edge keeps the scale");
    assert.notEqual(app.viewport?.width, 1280, "and changes the viewport");
  }, SAVE_WAIT);
});

test("3c: a new resize started before the timer fires keeps its mode", async () => {
  await mountLiveApp(canvasWith(liveAppFrame()));
  const control = await selectedAppControls();
  mouse("mousedown", control("line.right"));
  mouse("mouseup", window);
  mouse("mousedown", control("line.left"));
  await nextTask();
  assert.equal(
    ruler()?.dataset.side,
    "left",
    "the first press's timer leaves the second resize alone",
  );
  mouse("mouseup", window);
  await nextTask();
  assert.equal(ruler(), null);
});

// ── 3c: the device menu (S92) ──

async function chooseDevice(name: RegExp | string) {
  const trigger = screen.getByRole("button", { name: /^Viewport/u });
  fireEvent.pointerDown(trigger, { button: 0, ctrlKey: false, pointerType: "mouse" });
  fireEvent.click(await screen.findByRole("menuitemradio", { name }));
}

test("3c: choosing iPad sets 768 × 1024, keeps the scale, and ⌘Z puts it back", async () => {
  const { saved, region } = await mountLiveApp(canvasWith(liveAppFrame()));
  await chooseDevice(/iPad/u);
  await waitFor(() => {
    const app = saved()?.frames.find((frame) => frame.id === "app-1");
    assert.deepEqual(app?.viewport, { width: 768, height: 1024 });
    assert.equal(app?.scale, 0.5);
    assert.deepEqual({ w: app?.w, h: app?.h }, { w: 384, h: 548 });
  }, SAVE_WAIT);
  region.focus();
  fireEvent.keyDown(region, { key: "z", code: "KeyZ", ...commandKey });
  await waitFor(
    () =>
      assert.deepEqual(saved()?.frames.find((frame) => frame.id === "app-1")?.viewport, {
        width: 1280,
        height: 800,
      }),
    SAVE_WAIT,
  );
});

test("3c: a grouped frame changed to Desktop still fits its group", async () => {
  const group: DesignFrame = {
    id: "g",
    kind: "group",
    title: "Set",
    pageId: "page-1",
    x: -32,
    y: -48,
    w: 704,
    h: 516,
    createdBy: "person",
  };
  const { saved } = await mountLiveApp(canvasWith(group, liveAppFrame({ groupId: "g" })));
  await chooseDevice(/Desktop/u);
  await waitFor(() => {
    const doc = saved();
    const app = doc?.frames.find((frame) => frame.id === "app-1");
    const box = doc?.frames.find((frame) => frame.id === "g");
    assert.deepEqual(app?.viewport, { width: 1440, height: 900 });
    assert.ok(app && box);
    assert.ok(box.x <= app.x && app.x + app.w <= box.x + box.w, "the group holds the wider frame");
    assert.ok(box.y <= app.y && app.y + app.h <= box.y + box.h, "and the taller one");
  }, SAVE_WAIT);
});

// ── 3c: ⌘D, More, the overlay key guard and the page-file actions (S93–S97) ──

const calledWith = (calls: BotTestIpcCall[], channel: string) =>
  calls.filter((call) => call.channel === channel);

/** A canvas whose saves answer from the revision they were based on, so main can move it on between saves. */
function serverCanvas(initial: DesignCanvas) {
  let current = initial;
  return {
    get: () => current,
    set: (next: DesignCanvas) => {
      current = next;
    },
    handlers: {
      "designCanvas:get": () => current,
      "designCanvas:save": (...args: unknown[]) => {
        const next = { ...(args[1] as DesignCanvas), revision: (args[2] as number) + 1 };
        current = next;
        return { ok: true, revision: next.revision };
      },
    },
  };
}

async function openMore() {
  const more = screen.getByRole("button", { name: "More actions for Pricing" });
  fireEvent.pointerDown(more, { button: 0, ctrlKey: false, pointerType: "mouse" });
  await screen.findByRole("menuitem", { name: "Move page file to Trash…" });
  return more;
}

test("3c: ⌘D with one app frame selected duplicates its page, after saving what's pending", async () => {
  const { calls, region } = await mountLiveApp(canvasWith(liveAppFrame()), {
    "designCanvas:appPageVariant": () => ({
      placed: "v2",
      pageId: "page-1",
      route: "/pricing-v2",
      file: "src/routes/pricing-v2.tsx",
    }),
  });
  fireEvent.click(screen.getByRole("group", { name: "Pricing" }));
  await chooseDevice(/iPad/u);
  region.focus();
  fireEvent.keyDown(region, { key: "d", code: "KeyD", ...commandKey });
  await waitFor(
    () => assert.equal(calledWith(calls, "designCanvas:appPageVariant").length, 1),
    SAVE_WAIT,
  );
  const variant = calls.findIndex((call) => call.channel === "designCanvas:appPageVariant");
  const lastSave = calls
    .slice(0, variant)
    .filter((call) => call.channel === "designCanvas:save")
    .pop();
  assert.deepEqual(
    (lastSave?.args[1] as DesignCanvas).frames[0]?.viewport,
    { width: 768, height: 1024 },
    "the device change was saved first",
  );
  assert.deepEqual(calls[variant]?.args, ["chat-1", { frameId: "app-1" }]);
});

test("3c: ⌘D with two frames, a non-app frame, or the flag off duplicates as today", async () => {
  for (const [frames, live, name] of [
    [[liveAppFrame(), sticky("n1", "Note")], true, "Pricing"],
    [[sticky("n1", "Note")], true, "Note"],
    [[liveAppFrame()], false, "Pricing"],
  ] as const) {
    const ipc = setup(canvasWith(...frames), { "designApp:status:get": () => APP_SNAPSHOT });
    const region = await mount({ designLive: live });
    if (frames.length === 2) {
      // xyflow adds to the selection while its multi-select key is held down.
      const held = isMacPlatform() ? "Meta" : "Control";
      fireEvent.click(screen.getByRole("group", { name: "Pricing" }));
      fireEvent.keyDown(document, {
        key: held,
        code: held === "Meta" ? "MetaLeft" : "ControlLeft",
      });
      fireEvent.click(screen.getByRole("group", { name: "Note" }), {
        metaKey: held === "Meta",
        ctrlKey: held === "Control",
      });
      fireEvent.keyUp(document, { key: held, code: held === "Meta" ? "MetaLeft" : "ControlLeft" });
    } else {
      fireEvent.click(screen.getByRole("group", { name }));
    }
    region.focus();
    fireEvent.keyDown(region, { key: "d", code: "KeyD", ...commandKey });
    await waitFor(
      () => assert.equal(ipc.saved()?.frames.length, frames.length * 2, "copies on the canvas"),
      SAVE_WAIT,
    );
    assert.equal(calledWith(ipc.calls, "designCanvas:appPageVariant").length, 0);
    cleanup();
  }
});

test("3c: ⌘D and ⌫ do nothing while a frame menu or the Trash confirmation is open", async () => {
  const { calls, saved } = await mountLiveApp(canvasWith(liveAppFrame()));
  fireEvent.click(screen.getByRole("group", { name: "Pricing" }));
  await openMore();
  const item = screen.getByRole("menuitem", { name: "Move page file to Trash…" });
  fireEvent.keyDown(item, { key: "Backspace", code: "Backspace" });
  fireEvent.keyDown(item, { key: "d", code: "KeyD", ...commandKey });
  fireEvent.click(item);
  const cancel = await screen.findByRole("button", { name: "Cancel" });
  fireEvent.keyDown(cancel, { key: "Backspace", code: "Backspace" });
  fireEvent.keyDown(cancel, { key: "d", code: "KeyD", ...commandKey });
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, DESIGN_CANVAS_SAVE_DELAY_MS + 50));
  });
  assert.ok(screen.getByRole("group", { name: "Pricing" }), "the frame is still there");
  assert.equal(saved(), undefined, "nothing was changed");
  assert.equal(
    calledWith(calls, "designCanvas:appPageVariant").length +
      calledWith(calls, "designCanvas:appPageTrash").length,
    0,
  );
});

test("3c: ⌫ does nothing while the Download menu is open, with the flag off", async () => {
  const hero: DesignFrame = {
    id: "f1",
    kind: "file",
    title: "Hero",
    x: 0,
    y: 0,
    w: 640,
    h: 436,
    path: "design/hero.html",
    designWidth: 1280,
    pageId: "page-1",
    createdBy: "aiden",
  };
  const { saved } = setup(canvasWith(hero));
  await mount({ designLive: false });
  fireEvent.click(screen.getByRole("group", { name: "Hero" }));
  fireEvent.pointerDown(screen.getByRole("button", { name: "Download Hero" }), {
    button: 0,
    ctrlKey: false,
    pointerType: "mouse",
  });
  const item = await screen.findByRole("menuitem", { name: "PNG image" });
  fireEvent.keyDown(item, { key: "Backspace", code: "Backspace" });
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, DESIGN_CANVAS_SAVE_DELAY_MS + 50));
  });
  // The open menu hides the rest of the window from assistive tech, so the frame is looked up past that.
  assert.ok(screen.getByRole("group", { name: "Hero", hidden: true }));
  assert.equal(saved(), undefined);
});

test("3c: a refusal shows its reason, and Ask Aiden queues a note on the frame", async () => {
  render(<Toaster />);
  const { saved } = await mountLiveApp(canvasWith(liveAppFrame()), {
    "designCanvas:appPageVariant": () => ({ error: "dynamic" }),
  });
  fireEvent.click(screen.getByRole("group", { name: "Pricing" }));
  await openMore();
  fireEvent.click(screen.getByRole("menuitem", { name: /Duplicate page as variant/u }));
  assert.ok(
    await screen.findByText(
      "This page comes from a dynamic route, so copying its file would copy every page it serves.",
      {},
      SAVE_WAIT,
    ),
  );
  fireEvent.click(screen.getByRole("button", { name: "Ask Aiden" }));
  await waitFor(() => {
    const note = saved()?.comments[0];
    assert.deepEqual(
      [note?.note, note?.queued, note?.frameId],
      ["Duplicate this page as a variant named /pricing-v2.", true, "app-1"],
    );
  }, SAVE_WAIT);
});

test("3c: Trash dims the page's frames at once and puts them back on failure", async () => {
  render(<Toaster />);
  let answer: (value: unknown) => void = () => undefined;
  await mountLiveApp(
    canvasWith(
      liveAppFrame(),
      liveAppFrame({ id: "app-2", x: 700, route: "/pricing?plan=pro", title: "Pro" }),
    ),
    {
      "designCanvas:appPageTrash": () => new Promise((resolve) => (answer = resolve)),
    },
  );
  fireEvent.click(screen.getByRole("group", { name: "Pricing" }));
  await openMore();
  fireEvent.click(screen.getByRole("menuitem", { name: "Move page file to Trash…" }));
  fireEvent.click(await screen.findByRole("button", { name: "Move to Trash" }));
  await waitFor(() => {
    assert.equal(screen.getByRole("group", { name: "Pricing" }).getAttribute("aria-busy"), "true");
    assert.equal(
      screen.getByRole("group", { name: "Pro" }).getAttribute("aria-busy"),
      "true",
      "every frame of that page",
    );
  }, SAVE_WAIT);
  await act(async () => answer({ error: "locked" }));
  assert.ok(await screen.findByText("This frame, or a frame of its page, is locked."));
  assert.equal(screen.getByRole("group", { name: "Pricing" }).hasAttribute("aria-busy"), false);
  assert.equal(screen.getByRole("group", { name: "Pro" }).hasAttribute("aria-busy"), false);
});

test("3c: a Trash that lands after the person moved on leaves their focus where it is", async (t) => {
  render(<Toaster />);
  // A field outside the canvas, as the chat composer is.
  const message = document.createElement("textarea");
  document.body.append(message);
  t.after(() => message.remove());
  let answer: (value: unknown) => void = () => undefined;
  const { region } = await mountLiveApp(canvasWith(liveAppFrame()), {
    "designCanvas:appPageTrash": () => new Promise((resolve) => (answer = resolve)),
  });
  fireEvent.click(screen.getByRole("group", { name: "Pricing" }));
  await openMore();
  fireEvent.click(screen.getByRole("menuitem", { name: "Move page file to Trash…" }));
  fireEvent.click(await screen.findByRole("button", { name: "Move to Trash" }));
  // Booleans, so a miss doesn't diff two DOM trees on every mutation.
  await waitFor(
    () => assert.ok(document.activeElement === region, "the canvas has focus"),
    SAVE_WAIT,
  );
  // While main trashes the file, the person starts writing a message.
  act(() => message.focus());
  await act(async () =>
    answer({
      trashed: "src/routes/pricing.tsx",
      route: "/pricing",
      removed: ["app-1"],
      revision: 3,
    }),
  );
  await nextTask();
  await nextTask();
  assert.ok(document.activeElement === message, "focus stays in the message");
});

test("3c: the Trash toast's Undo waits for the canvas to show the Trash, then undoes that step; focus is on the canvas", async () => {
  render(<Toaster />);
  const server = serverCanvas({ ...canvasWith(sticky("n1", "Note"), liveAppFrame()), revision: 1 });
  const { calls, region } = await mountLiveApp(server.get(), {
    ...server.handlers,
    "designCanvas:appPageTrash": () => ({
      trashed: "src/routes/pricing.tsx",
      route: "/pricing",
      removed: ["app-1"],
      revision: 3,
    }),
  });
  // Something of the person's before the Trash, which the Undo must leave alone.
  fireEvent.click(screen.getByRole("group", { name: "Note" }));
  region.focus();
  fireEvent.keyDown(region, { key: "d", code: "KeyD", ...commandKey });
  await waitFor(() => assert.equal(server.get().frames.length, 3), SAVE_WAIT);

  fireEvent.click(screen.getByRole("group", { name: "Pricing" }));
  await openMore();
  fireEvent.click(screen.getByRole("menuitem", { name: "Move page file to Trash…" }));
  fireEvent.click(await screen.findByRole("button", { name: "Move to Trash" }));
  await waitFor(
    () => assert.equal(calledWith(calls, "designCanvas:appPageTrash").length, 1),
    SAVE_WAIT,
  );
  await waitFor(
    () => assert.ok(document.activeElement === region, "the canvas has focus"),
    SAVE_WAIT,
  );
  await nextTask();
  assert.equal(
    screen.queryByText("Moved src/routes/pricing.tsx to the Trash."),
    null,
    "no Undo before the canvas has the Trash",
  );

  // Main's commit lands as the person's own step.
  server.set({
    ...server.get(),
    revision: 3,
    frames: server.get().frames.filter((frame) => frame.id !== "app-1"),
  });
  act(() =>
    emitBotTestNotification("designCanvas:updated", {
      workspaceId: "workspace-1",
      chatId: "chat-1",
      revision: 3,
      step: "app-page-trash:3",
    }),
  );
  assert.ok(await screen.findByText("Moved src/routes/pricing.tsx to the Trash.", {}, SAVE_WAIT));
  await waitFor(() => assert.equal(screen.queryByRole("group", { name: "Pricing" }), null));
  fireEvent.click(screen.getByRole("button", { name: "Undo" }));
  assert.ok(
    await screen.findByRole("group", { name: "Pricing" }, SAVE_WAIT),
    "the Trash is undone",
  );
  await waitFor(
    () => assert.equal(server.get().frames.length, 3, "and the copy of the note stays"),
    SAVE_WAIT,
  );
});

test("3c: a page-file outcome shows a toast in its own chat only", async () => {
  render(<Toaster />);
  await mountLiveApp(canvasWith(liveAppFrame()));
  act(() =>
    emitBotTestNotification("designCanvas:pageFile", {
      chatId: "chat-2",
      file: "src/routes/other.tsx",
      done: "restore",
    }),
  );
  act(() =>
    emitBotTestNotification("designCanvas:pageFile", {
      chatId: "chat-1",
      file: "src/routes/pricing.tsx",
      done: "restore",
    }),
  );
  assert.ok(await screen.findByText("Put src/routes/pricing.tsx back."));
  assert.equal(screen.queryByText("Put src/routes/other.tsx back."), null);
  act(() =>
    emitBotTestNotification("designCanvas:pageFile", {
      chatId: "chat-1",
      file: "src/routes/pricing.tsx",
      failed: "restore",
      reason: "exists",
    }),
  );
  assert.ok(
    await screen.findByText(
      "Something is already at src/routes/pricing.tsx, so it wasn't put back.",
    ),
  );
});

// ── 5c: Explore 3 directions and Adopt (S244, S246, S345, S348) ──

const pricingV2 = (overrides: Partial<DesignFrame> = {}) =>
  liveAppFrame({
    id: "app-2",
    title: "Pricing v2",
    route: "/pricing-v2",
    variantOf: "app-1",
    x: 700,
    ...overrides,
  });
const ADOPT_PLAN = {
  n: 2,
  original: { frameId: "app-1", route: "/pricing", file: "src/routes/pricing.tsx" },
  direction: { frameId: "app-2", route: "/pricing-v2", file: "src/routes/pricing-v2.tsx" },
  trashed: [{ route: "/pricing-v2", file: "src/routes/pricing-v2.tsx" }],
  frames: 1,
  views: 0,
};

test("5c: the header's Adopt button on a direction is named Adopt v2 into /pricing and opens the dialog; Esc returns focus to it", async () => {
  const { calls } = await mountLiveApp(canvasWith(liveAppFrame(), pricingV2()), {
    "designCanvas:appAdoptPlan": () => ({ plan: ADOPT_PLAN }),
  });
  assert.equal(
    screen.queryAllByRole("button", { name: /^Adopt v/u }).length,
    1,
    "only the direction has one",
  );
  const button = screen.getByRole("button", { name: "Adopt v2 into /pricing" });
  assert.equal(button.textContent, "Adopt", "the name starts with the visible word");
  act(() => button.focus());
  fireEvent.click(button);
  const dialog = await screen.findByRole("alertdialog", { name: "Adopt v2 into /pricing?" });
  await waitFor(() =>
    assert.ok(document.activeElement === within(dialog).getByRole("button", { name: "Cancel" })),
  );
  await waitFor(
    () => assert.match(dialog.textContent ?? "", /src\/routes\/pricing\.tsx gets v2's code\./u),
    SAVE_WAIT,
  );
  assert.deepEqual(calledWith(calls, "designCanvas:appAdoptPlan")[0]?.args, [
    "chat-1",
    { frameId: "app-2" },
  ]);
  act(() => {
    fireEvent.keyDown(document.activeElement!, { key: "Escape", code: "Escape" });
  });
  await waitFor(() => assert.equal(screen.queryByRole("alertdialog") === null, true));
  await waitFor(() =>
    assert.ok(
      document.activeElement === screen.getByRole("button", { name: "Adopt v2 into /pricing" }),
    ),
  );
});

test("5c: with the original locked, or the set's group locked, the header button stays focusable, named and described, shows the tooltip, says why when pressed and opens nothing", async () => {
  const group: DesignFrame = {
    id: "g",
    kind: "group",
    title: "Set",
    pageId: "page-1",
    x: -32,
    y: -48,
    w: 1404,
    h: 516,
    createdBy: "person",
  };
  for (const doc of [
    canvasWith(liveAppFrame({ locked: true }), pricingV2()),
    canvasWith(
      { ...group, locked: true },
      liveAppFrame({ groupId: "g" }),
      pricingV2({ groupId: "g" }),
    ),
  ]) {
    render(<Toaster />);
    const { calls } = await mountLiveApp(doc);
    // Round 1 (m4): the button itself, not a wrapper, takes focus and carries the name and the reason.
    const button = screen.getByRole("button", {
      name: "Adopt v2 into /pricing",
    }) as HTMLButtonElement;
    assert.equal(button.getAttribute("aria-disabled"), "true");
    assert.equal(button.disabled, false, "still in the tab order");
    act(() => button.focus());
    assert.ok(document.activeElement === button, "the keyboard reaches it");
    assert.equal(
      document.getElementById(button.getAttribute("aria-describedby") ?? "")?.textContent,
      "Unlock the frames first",
    );
    fireEvent.focus(button);
    await waitFor(
      () =>
        assert.ok(
          screen
            .getAllByText("Unlock the frames first")
            .some((node) => node.closest("[role='tooltip'], [data-radix-popper-content-wrapper]")),
        ),
      SAVE_WAIT,
    );
    fireEvent.click(button);
    await act(async () => {});
    assert.equal(screen.queryByRole("alertdialog") === null, true, "a click opens nothing");
    // Round 2 (mi3): the press closes the tooltip, so the reason comes as a toast, and a second press doesn't stack another.
    const reason = "A frame or group this would change is locked. Unlock the frames first.";
    assert.ok(await screen.findByText(reason));
    fireEvent.click(button);
    await act(async () => {});
    // Sonner adds a toast on a setTimeout(0), so let that run before counting.
    await act(() => new Promise<void>((done) => setTimeout(done, 0)));
    assert.equal(screen.getAllByText(reason).length, 1, "one toast however many presses");
    assert.equal(calledWith(calls, "designCanvas:appAdoptPlan").length, 0);
    cleanup();
  }
});

test("5c: on a compact frame the Adopt button folds into More", async () => {
  await mountLiveApp(canvasWith(liveAppFrame(), pricingV2({ w: 200, h: 150, scale: 0.15 })));
  assert.equal(screen.queryByRole("button", { name: "Adopt v2 into /pricing" }) === null, true);
  const more = screen.getByRole("button", { name: "More actions for Pricing v2" });
  fireEvent.pointerDown(more, { button: 0, ctrlKey: false, pointerType: "mouse" });
  assert.ok(await screen.findByRole("menuitem", { name: "Adopt v2…" }));
});

test("5c: flag off: no Explore or Adopt anywhere", async () => {
  setup(canvasWith(liveAppFrame(), pricingV2()), { "designApp:status:get": () => APP_SNAPSHOT });
  await mount({ designLive: false });
  assert.equal(screen.queryAllByRole("button", { name: /^Adopt/u }).length, 0);
  assert.equal(
    screen.queryAllByRole("button", { name: /^More actions/u }).length,
    0,
    "no More on a frame that isn't live",
  );
  assert.equal(screen.queryByRole("menuitem", { name: /Explore|Adopt/u }) === null, true);
});

test("5c: Explore puts focus in the composer and sends nothing", async (t) => {
  const composer = document.createElement("div");
  composer.setAttribute("data-focus-region", "composer");
  const message = document.createElement("textarea");
  composer.append(message);
  document.body.append(composer);
  t.after(() => {
    composer.remove();
    clearDesignElementChips("chat-1");
  });
  const { calls } = await mountLiveApp(canvasWith(liveAppFrame(), pricingV2()));
  const before = calls.length;
  const more = screen.getByRole("button", { name: "More actions for Pricing v2" });
  fireEvent.pointerDown(more, { button: 0, ctrlKey: false, pointerType: "mouse" });
  fireEvent.click(await screen.findByRole("menuitem", { name: "Explore 3 directions" }));
  await waitFor(
    () => assert.ok(document.activeElement === message, "focus is in the composer"),
    SAVE_WAIT,
  );
  const chips = peekDesignElementChips("chat-1")?.chips ?? [];
  assert.deepEqual(
    chips.map((chip) => [chip.kind, chip.kind === "directions" ? chip.frameId : null]),
    [["directions", "app-1"]],
    "for the set's original",
  );
  assert.deepEqual(
    calls.slice(before).filter((call) => /^(chat|chats|generation)[:.]/u.test(call.channel)),
    [],
    "nothing is sent",
  );
});

test("5c: Adopt's dim ending doesn't undim a frame a Trash still dims", async () => {
  render(<Toaster />);
  let adopting: (value: unknown) => void = () => undefined;
  let trashing: (value: unknown) => void = () => undefined;
  const v3 = liveAppFrame({
    id: "app-3",
    title: "Pricing v3",
    route: "/pricing-v3",
    variantOf: "app-1",
    x: 1400,
  });
  await mountLiveApp(canvasWith(liveAppFrame(), pricingV2(), v3), {
    "designCanvas:appAdoptPlan": () => ({
      plan: {
        ...ADOPT_PLAN,
        n: 3,
        trashed: [
          { route: "/pricing-v3", file: "a" },
          { route: "/pricing-v2", file: "b" },
        ],
      },
    }),
    "designCanvas:appAdopt": () => new Promise((resolve) => (adopting = resolve)),
    "designCanvas:appPageTrash": () => new Promise((resolve) => (trashing = resolve)),
  });
  const busy = (name: string) =>
    screen.getByRole("group", { name }).getAttribute("aria-busy") === "true";
  fireEvent.click(screen.getByRole("button", { name: "Adopt v3 into /pricing" }));
  fireEvent.click(await screen.findByRole("button", { name: "Adopt v3" }, SAVE_WAIT));
  await waitFor(
    () => assert.deepEqual([busy("Pricing v2"), busy("Pricing v3")], [true, true]),
    SAVE_WAIT,
  );
  // While Adopt runs, the person sends v2's page to the Trash.
  fireEvent.pointerDown(screen.getByRole("button", { name: "More actions for Pricing v2" }), {
    button: 0,
    ctrlKey: false,
    pointerType: "mouse",
  });
  fireEvent.click(await screen.findByRole("menuitem", { name: "Move page file to Trash…" }));
  fireEvent.click(await screen.findByRole("button", { name: "Move to Trash" }));
  await act(async () => adopting({ error: "io" }));
  await waitFor(() => assert.equal(busy("Pricing v3"), false), SAVE_WAIT);
  assert.equal(busy("Pricing v2"), true, "the Trash still dims v2");
  await act(async () => trashing({ error: "io" }));
  await waitFor(() => assert.equal(busy("Pricing v2"), false), SAVE_WAIT);
});

// ---- 4c: Find a frame (⌘F) ---------------------------------------------------

function ChatFind({ ran }: { ran: string[] }) {
  useCommandHandler("chat.find", () => void ran.push("chat.find"));
  return <textarea aria-label="Message" />;
}

const findKey = { key: "f", code: "KeyF", ...commandKey };

async function openFindFromCanvas(region: HTMLElement) {
  const canvas = region;
  act(() => canvas.focus());
  fireEvent.keyDown(canvas, findKey);
  const dialog = await screen.findByRole("dialog", { name: "Find a frame" });
  const field = within(dialog).getByRole("combobox", { name: "Find a frame" }) as HTMLInputElement;
  await waitFor(() => assert.equal(document.activeElement, field));
  return { dialog, field, canvas };
}

test("4c: ⌘F with the canvas focused opens Find a frame, and the composer's Find in chat doesn't open", async () => {
  setup(twoPageCanvas());
  const ran: string[] = [];
  const region = await mount({
    designLive: true,
    commands: true,
    children: <ChatFind ran={ran} />,
  });
  await openFindFromCanvas(region);
  assert.deepEqual(ran, []);
  // In the composer, ⌘F is still Find in chat.
  fireEvent.keyDown(screen.getByRole("textbox", { name: "Message" }), findKey);
  assert.deepEqual(ran, ["chat.find"]);
});

test("4c: choosing a frame on another page shows that page, selects the frame and focuses the canvas, with no save", async () => {
  const { calls } = setup(twoPageCanvas());
  const region = await mount({ designLive: true, commands: true });
  const { field, canvas } = await openFindFromCanvas(region);
  // Typing is a gesture on the canvas tree; the person's own choice still shows (own).
  fireEvent.change(field, { target: { value: "pricing" } });
  fireEvent.keyDown(field, { key: "Enter" });
  assert.ok(await screen.findByRole("button", { name: "Page: Pricing" }));
  await waitFor(() => assert.deepEqual(designCanvasViewFor("chat-1")?.selection, ["n2"]), {
    timeout: 5000,
  });
  await waitFor(() => assert.equal(document.activeElement, canvas));
  assert.equal(screen.queryByRole("dialog", { name: "Find a frame" }), null);
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, DESIGN_CANVAS_SAVE_DELAY_MS + 100));
  });
  assert.equal(
    calls.some((call) => call.channel === "designCanvas:save"),
    false,
    "showing a frame changes no document",
  );
});

test("4c: choosing a frame on the page on screen right after typing selects it", async () => {
  setup(twoPageCanvas());
  const region = await mount({ designLive: true, commands: true });
  const { field } = await openFindFromCanvas(region);
  fireEvent.change(field, { target: { value: "home" } });
  fireEvent.keyDown(field, { key: "Enter" });
  await waitFor(() => assert.deepEqual(designCanvasViewFor("chat-1")?.selection, ["n1"]), {
    timeout: 5000,
  });
  assert.ok(screen.getByRole("button", { name: "Page: Home" }));
});

test("4c: ⌘F while the popover is open focuses the field again and selects its text", async () => {
  setup(twoPageCanvas());
  const region = await mount({ designLive: true, commands: true });
  const { field } = await openFindFromCanvas(region);
  fireEvent.change(field, { target: { value: "home" } });
  field.setSelectionRange(4, 4);
  fireEvent.keyDown(field, findKey);
  await waitFor(() => assert.deepEqual([field.selectionStart, field.selectionEnd], [0, 4]));
  assert.ok(screen.getByRole("dialog", { name: "Find a frame" }), "still open");
});

test("4c: switching to the stacked Chat pane or presenting closes the popover", async () => {
  setup(twoPageCanvas());
  const region = await mount({ designLive: true, commands: true });
  await openFindFromCanvas(region);
  mounted!.rerenderHidden(true);
  await waitFor(() => assert.equal(screen.queryByRole("dialog", { name: "Find a frame" }), null));
  mounted!.rerenderHidden(false);

  await openFindFromCanvas(region);
  fireEvent.click(screen.getByRole("button", { name: "Present this page" }));
  await waitFor(() => assert.equal(screen.queryByRole("dialog", { name: "Find a frame" }), null));
});

test("4c: flag off: no Find button, and ⌘F opens Find in chat", async (t) => {
  setUnavailableCommandCapabilities(["designLive"]);
  t.after(() => setUnavailableCommandCapabilities());
  setup(twoPageCanvas());
  const ran: string[] = [];
  const region = await mount({
    designLive: false,
    commands: true,
    children: <ChatFind ran={ran} />,
  });
  assert.equal(screen.queryByRole("button", { name: "Find a frame" }), null);
  act(() => region.focus());
  fireEvent.keyDown(region, findKey);
  assert.deepEqual(ran, ["chat.find"]);
  assert.equal(screen.queryByRole("dialog", { name: "Find a frame" }), null);
});

// ---- 4c: Tidy up (⇧T) -------------------------------------------------------

function card(id: string, x: number, y: number, extra: Partial<DesignFrame> = {}): DesignFrame {
  return {
    id,
    kind: "shape",
    shape: "rect",
    title: id,
    x,
    y,
    w: 100,
    h: 80,
    pageId: "page-1",
    createdBy: "person",
    ...extra,
  };
}

const spots = (doc: DesignCanvas | undefined, ids: string[]) =>
  ids.map((id) => {
    const frame = doc?.frames.find((entry) => entry.id === id);
    return [frame?.x, frame?.y];
  });

const said = (text: string) =>
  screen.queryAllByRole("status").some((status) => status.textContent?.trim() === text);

const tidyKey = { key: "T", code: "KeyT", shiftKey: true };

test("4c: ⇧T tidies the page in one undo step, and ⌘Z puts every frame back", async () => {
  const { saved } = setup(canvasWith(card("a", 0, 0), card("b", 400, 300), card("c", 900, 20)));
  const region = await mount({ designLive: true });
  act(() => region.focus());
  fireEvent.keyDown(region, tidyKey);
  // Reading order: a and c share the first band, b is the next; one row from (0, 0).
  await waitFor(
    () =>
      assert.deepEqual(spots(saved(), ["a", "c", "b"]), [
        [0, 0],
        [164, 0],
        [328, 0],
      ]),
    SAVE_WAIT,
  );
  assert.ok(said("Tidied up 2 frames"));
  fireEvent.keyDown(region, { key: "z", code: "KeyZ", ...commandKey });
  await waitFor(
    () =>
      assert.deepEqual(spots(saved(), ["a", "b", "c"]), [
        [0, 0],
        [400, 300],
        [900, 20],
      ]),
    SAVE_WAIT,
  );
});

test("4c: ⇧T announces how many frames moved and how many locked ones stayed", async () => {
  const { saved } = setup(
    canvasWith(card("a", 0, 0), card("b", 400, 300), card("pinned", 900, 900, { locked: true })),
  );
  const region = await mount({ designLive: true });
  act(() => region.focus());
  fireEvent.keyDown(region, tidyKey);
  await waitFor(
    () =>
      assert.deepEqual(spots(saved(), ["b", "pinned"]), [
        [164, 0],
        [900, 900],
      ]),
    SAVE_WAIT,
  );
  assert.ok(said("Tidied up 1 frame · 1 locked stayed"));
});

test("4c: ⇧T with nothing to tidy announces it, both times, and records no undo step", async () => {
  const { calls } = setup(canvasWith(card("a", 0, 0), card("b", 164, 0)));
  const region = await mount({ designLive: true });
  act(() => region.focus());
  fireEvent.keyDown(region, tidyKey);
  assert.ok(said("Nothing to tidy up."));
  const first = screen
    .queryAllByRole("status")
    .map((status) => status.textContent)
    .join("|");
  fireEvent.keyDown(region, tidyKey);
  const second = screen
    .queryAllByRole("status")
    .map((status) => status.textContent)
    .join("|");
  assert.ok(said("Nothing to tidy up."));
  assert.notEqual(first, second, "the same words are said again");
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, DESIGN_CANVAS_SAVE_DELAY_MS + 100));
  });
  assert.equal(
    calls.some((call) => call.channel === "designCanvas:save"),
    false,
  );
});

test("4c: ⇧T in a note being edited types a T", async () => {
  const note: DesignFrame = {
    id: "n1",
    kind: "note",
    title: "Sticky",
    x: 0,
    y: 0,
    w: 240,
    h: 160,
    text: "hi",
    pageId: "page-1",
    createdBy: "person",
  };
  const { calls } = setup(canvasWith(note, card("b", 600, 400)));
  await mount({ designLive: true });
  fireEvent.click(screen.getByRole("group", { name: "Sticky" }));
  const field = screen.getByRole("textbox", { name: "Note text" });
  act(() => field.focus());
  const event = fireEvent.keyDown(field, tidyKey);
  assert.equal(event, true, "not default-prevented, so the T is typed");
  assert.equal(said("Nothing to tidy up.") || said("Tidied up 1 frame"), false);
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, DESIGN_CANVAS_SAVE_DELAY_MS + 100));
  });
  assert.equal(
    calls.some((call) => call.channel === "designCanvas:save"),
    false,
  );
});

test("4c: flag off: ⇧T does nothing", async () => {
  const { calls } = setup(canvasWith(card("a", 0, 0), card("b", 400, 300)));
  const region = await mount({ designLive: false });
  act(() => region.focus());
  fireEvent.keyDown(region, tidyKey);
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, DESIGN_CANVAS_SAVE_DELAY_MS + 100));
  });
  assert.equal(
    calls.some((call) => call.channel === "designCanvas:save"),
    false,
  );
});

test("4c: Tidy up in Properties tidies the selection, or the page with nothing selected", async () => {
  const { saved } = setup(canvasWith(card("a", 0, 0), card("b", 400, 300), card("c", 900, 600)));
  const region = await mount({ designLive: true });
  act(() => region.focus());
  fireEvent.keyDown(region, { key: "i", code: "KeyI" });
  const panel = await screen.findByRole("complementary", { name: "Side panel" });
  fireEvent.click(within(panel).getByRole("button", { name: "Tidy up" }));
  await waitFor(
    () =>
      assert.deepEqual(spots(saved(), ["a", "b", "c"]), [
        [0, 0],
        [164, 0],
        [328, 0],
      ]),
    SAVE_WAIT,
  );
});

test("5a (S279): I closes the side panel from inside it and puts focus back on the canvas; typing i in a panel field doesn't", async () => {
  measureCanvasAt1000x800();
  setup(canvasWith(card("a", 0, 0)));
  const region = await mount({ designLive: true });
  act(() => region.focus());
  if (!screen.queryByRole("complementary", { name: "Side panel" }))
    fireEvent.keyDown(region, { key: "i", code: "KeyI" });
  let panel = await screen.findByRole("complementary", { name: "Side panel" });
  // A tab in the switcher has focus: I closes the panel, and focus isn't dropped on the page.
  const layers = within(panel).getByRole("radio", { name: "Layers" });
  act(() => layers.focus());
  fireEvent.keyDown(layers, { key: "i", code: "KeyI" });
  assert.equal(
    screen.queryByRole("complementary", { name: "Side panel" }) === null,
    true,
    "I closed the panel",
  );
  assert.equal(document.activeElement === region, true, "focus goes back to the canvas");
  // In a text field, i is typing.
  fireEvent.keyDown(region, { key: "i", code: "KeyI" });
  panel = await screen.findByRole("complementary", { name: "Side panel" });
  fireEvent.click(within(panel).getByRole("radio", { name: "Layers" }));
  fireEvent.click(
    within(within(panel).getByRole("list", { name: "Layers" })).getByRole("button", { name: "a" }),
  );
  fireEvent.click(within(panel).getByRole("radio", { name: "Properties" }));
  const field = await waitFor(() => {
    const input = screen.getByRole("complementary", { name: "Side panel" }).querySelector("input");
    assert.ok(input);
    return input;
  });
  act(() => field.focus());
  fireEvent.keyDown(field, { key: "i", code: "KeyI" });
  assert.ok(
    screen.queryByRole("complementary", { name: "Side panel" }),
    "the panel stays open while typing",
  );
  // On a closed Select, i is typeahead for its choices (a colour, a guide).
  const select = within(screen.getByRole("complementary", { name: "Side panel" })).getAllByRole(
    "combobox",
  )[0]!;
  act(() => select.focus());
  fireEvent.keyDown(select, { key: "i", code: "KeyI" });
  assert.equal(
    screen.queryByRole("complementary", { name: "Side panel" }) !== null,
    true,
    "a Select's typeahead keeps the panel open",
  );
  // Shortcuts with a modifier aren't the panel's.
  const tab = within(screen.getByRole("complementary", { name: "Side panel" })).getByRole("radio", {
    name: "Properties",
  });
  act(() => tab.focus());
  fireEvent.keyDown(tab, { key: "i", code: "KeyI", metaKey: true, altKey: true });
  assert.ok(
    screen.queryByRole("complementary", { name: "Side panel" }),
    "⌥⌘I stays the developer tools",
  );
});

// ---- 4c: Copy as image (⇧⌘C) -----------------------------------------------

const copyKey = { key: "C", code: "KeyC", shiftKey: true, ...commandKey };
const copies = (calls: BotTestIpcCall[]) =>
  calls.filter((call) => call.channel === "designCanvas:copyImage").map((call) => call.args[0]);

test("4c: ⇧⌘C copies the view with nothing selected and says so; the chrome is hidden only while it's taken", async () => {
  measureCanvasAt1000x800();
  render(<Toaster />);
  let capturingDuring: boolean | null = null;
  const { calls } = setup(canvasWith(card("a", 0, 0)), {
    "designCanvas:copyImage": () => {
      capturingDuring = document.documentElement.hasAttribute("data-design-capturing");
      return { ok: true, width: 1000, height: 800 };
    },
  });
  const region = await mount({ designLive: true });
  act(() => region.focus());
  fireEvent.keyDown(region, copyKey);
  assert.ok(await screen.findByText("Copied as an image.", undefined, SAVE_WAIT));
  assert.deepEqual(copies(calls), [{ x: 0, y: 0, width: 1000, height: 800 }]);
  assert.equal(capturingDuring, true);
  assert.equal(document.documentElement.hasAttribute("data-design-capturing"), false);
});

test("4c: a copy main can't make says the canvas couldn't be copied", async () => {
  measureCanvasAt1000x800();
  render(<Toaster />);
  setup(canvasWith(card("a", 0, 0)), {
    "designCanvas:copyImage": () => ({ error: "unavailable" }),
  });
  const region = await mount({ designLive: true });
  act(() => region.focus());
  fireEvent.keyDown(region, copyKey);
  assert.ok(await screen.findByText("The canvas couldn't be copied.", undefined, SAVE_WAIT));
});

test("4c: Copy as image in Properties copies too", async () => {
  render(<Toaster />);
  const { calls } = setup(canvasWith(card("a", 0, 0)), {
    "designCanvas:copyImage": () => ({ ok: true, width: 1, height: 1 }),
  });
  const region = await mount({ designLive: true });
  act(() => region.focus());
  // The panel remembers being open for this chat (the Tidy test opened it).
  if (!screen.queryByRole("complementary", { name: "Side panel" }))
    fireEvent.keyDown(region, { key: "i", code: "KeyI" });
  const panel = await screen.findByRole("complementary", { name: "Side panel" });
  fireEvent.click(within(panel).getByRole("button", { name: /^Copy as image/ }));
  assert.ok(await screen.findByText("Copied as an image.", undefined, SAVE_WAIT));
  assert.equal(copies(calls).length, 1);
});

test("4c: ⇧⌘C copies nothing while presenting, inside an entered page, or with the flag off", async () => {
  measureCanvasAt1000x800();
  const hero: DesignFrame = {
    id: "f1",
    kind: "file",
    title: "Hero",
    x: 0,
    y: 0,
    w: 640,
    h: 436,
    path: "design/hero.html",
    designWidth: 1280,
    pageId: "page-1",
    createdBy: "aiden",
  };
  const { calls } = setup(canvasWith(hero), {
    "designCanvas:copyImage": () => ({ ok: true, width: 1, height: 1 }),
  });
  const region = await mount({ designLive: true });

  fireEvent.click(screen.getByRole("group", { name: "Hero" }));
  act(() => region.focus());
  fireEvent.keyDown(region, { key: "Enter", code: "Enter" });
  await waitFor(() =>
    assert.equal(
      document.querySelector("iframe")?.parentElement?.classList.contains("nodrag"),
      true,
    ),
  );
  fireEvent.keyDown(region, copyKey);
  fireEvent.keyDown(region, { key: "Escape", code: "Escape" });

  fireEvent.click(screen.getByRole("button", { name: "Present this page" }));
  fireEvent.keyDown(region, copyKey);
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 50));
  });
  assert.deepEqual(copies(calls), []);
  cleanup();

  const off = setup(canvasWith(card("a", 0, 0)), {
    "designCanvas:copyImage": () => ({ ok: true, width: 1, height: 1 }),
  });
  const plain = await mount({ designLive: false });
  act(() => plain.focus());
  fireEvent.keyDown(plain, copyKey);
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 50));
  });
  assert.deepEqual(copies(off.calls), []);
});

// ---- 4c: kept measurements ---------------------------------------------------

function measuredPage(): DesignFrame {
  return {
    id: "p1",
    kind: "file",
    title: "Pricing page",
    path: "design/pricing.html",
    designWidth: 1280,
    x: 0,
    y: 0,
    w: 640,
    h: 436,
    pageId: "page-1",
    createdBy: "person",
    measures: [
      {
        id: "m1",
        from: {
          selector: "main > h1",
          tag: "h1",
          text: "Pricing",
          rect: { x: 100, y: 100, w: 400, h: 40 },
        },
        to: {
          selector: "main > section",
          tag: "section",
          text: "Pro",
          rect: { x: 100, y: 164, w: 400, h: 300 },
        },
        relation: "apart",
        gaps: { kind: "apart", horizontal: null, vertical: 24 },
        state: "ok",
        createdAt: "2026-11-29T00:00:00.000Z",
      },
    ],
  };
}

const keptLabel = () =>
  screen.queryByRole("button", { name: /^Measurement: 24 px apart vertically/ });
const canvasSays = () =>
  screen
    .queryAllByRole("status")
    .map((element) => element.textContent ?? "")
    .join(" | ");

test("4c: Remove on a kept measurement takes it out in one undo step, ⌘Z brings it back, and focus is on the canvas", async () => {
  const { saved } = setup(canvasWith(measuredPage()));
  const region = await mount({ designLive: true });
  fireEvent.click(keptLabel()!);
  const dialog = await screen.findByRole("dialog", { name: "Kept measurement" });
  fireEvent.click(within(dialog).getByRole("button", { name: "Remove" }));
  await waitFor(() => assert.equal(saved()?.frames[0]?.measures, undefined), SAVE_WAIT);
  assert.equal(keptLabel(), null);
  await waitFor(() => assert.match(canvasSays(), /Removed the measurement\./u));
  await waitFor(() => assert.equal(document.activeElement, region));
  fireEvent.keyDown(region, { key: "z", code: "KeyZ", ...commandKey });
  await waitFor(() => assert.equal(saved()?.frames[0]?.measures?.length, 1), SAVE_WAIT);
  assert.ok(keptLabel());
});

test("4c: the Arrange section lists the selected page's kept measurements; Remove removes one, says so, and keeps focus in the section", async () => {
  const page = measuredPage();
  const second = {
    ...page.measures![0]!,
    id: "m2",
    to: { ...page.measures![0]!.to, selector: "main > aside" },
    gaps: { kind: "apart" as const, horizontal: null, vertical: 40 },
  };
  const { saved } = setup(canvasWith({ ...page, measures: [...page.measures!, second] }));
  const region = await mount({ designLive: true });
  fireEvent.click(screen.getByRole("group", { name: "Pricing page" }));
  act(() => region.focus());
  if (!screen.queryByRole("complementary", { name: "Side panel" }))
    fireEvent.keyDown(region, { key: "i", code: "KeyI" });
  const panel = await screen.findByRole("complementary", { name: "Side panel" });
  const list = await within(panel).findByRole("list", { name: "Kept measurements" });
  const first = within(list).getByRole("button", {
    name: /^Remove measurement: 24 px apart vertically/,
  });
  act(() => first.focus());
  fireEvent.click(first);
  await waitFor(() => assert.equal(saved()?.frames[0]?.measures?.length, 1), SAVE_WAIT);
  await waitFor(() => assert.match(canvasSays(), /Removed the measurement\./u));
  const next = within(panel).getByRole("button", {
    name: /^Remove measurement: 40 px apart vertically/,
  });
  assert.equal(document.activeElement, next, "focus moves to the next Remove");
  fireEvent.click(next);
  await waitFor(() => assert.equal(saved()?.frames[0]?.measures, undefined), SAVE_WAIT);
  assert.equal(
    document.activeElement,
    within(panel).getByRole("button", { name: "Tidy up" }),
    "the last one: focus goes to Tidy up",
  );
});

test("4c: ⌘F inside a measurement popover opens Find a frame", async () => {
  setup(canvasWith(measuredPage()));
  await mount({ designLive: true, commands: true });
  fireEvent.click(keptLabel()!);
  const dialog = await screen.findByRole("dialog", { name: "Kept measurement" });
  const remove = within(dialog).getByRole("button", { name: "Remove" });
  act(() => remove.focus());
  fireEvent.keyDown(remove, findKey);
  assert.ok(await screen.findByRole("dialog", { name: "Find a frame" }));
});

test("4c: flag off: kept measurements in the document aren't drawn or located", async () => {
  const { calls } = setup(canvasWith(measuredPage()));
  await mount({ designLive: false });
  assert.equal(keptLabel(), null);
  assert.equal(document.querySelector(".design-kept-measure-line"), null);
  assert.equal(
    calls.some((call) => call.channel === "designCanvas:save"),
    false,
  );
});

// ── Phase 4b (S164, S182): the minimap's error tint ──

test("4b: with the minimap on, an app frame with an error has the error class in the minimap and loses it when the error clears", async () => {
  const { notePageError, noteFrameSignal, PAGE_ERROR_CLEAR_MS } =
    await import("./app-frame-feedback");
  measureCanvasAt1000x800();
  const app: DesignFrame = {
    id: "app-err",
    kind: "app",
    title: "Pricing",
    appRoot: ".",
    route: "/pricing",
    viewport: { width: 1280, height: 800 },
    scale: 0.5,
    x: 0,
    y: 0,
    w: 640,
    h: 436,
    pageId: "page-1",
    createdBy: "aiden",
  } as DesignFrame;
  const note: DesignFrame = {
    id: "note-1",
    kind: "note",
    title: "Note",
    text: "hi",
    x: 700,
    y: 0,
    w: 200,
    h: 200,
    pageId: "page-1",
    createdBy: "person",
  } as DesignFrame;
  setup(canvasWith(app, note), {
    "designApp:status:get": () => ({
      workspaceId: "workspace-1",
      target: "single",
      apps: [],
      candidates: [],
      chosen: [],
    }),
  });
  const region = await mount({ designLive: true });
  region.focus();
  fireEvent.keyDown(region, { key: "m", code: "KeyM" });
  const minimap = await waitFor(() => {
    const found = document.querySelector(".react-flow__minimap");
    assert.ok(found);
    return found;
  }, SAVE_WAIT);
  const tinted = () => Array.from(minimap.querySelectorAll(".design-minimap-error")).length;
  await waitFor(
    () => assert.ok(minimap.querySelectorAll(".react-flow__minimap-node").length >= 1),
    SAVE_WAIT,
  );
  assert.equal(tinted(), 0);
  act(() =>
    notePageError(
      "app-err",
      { origin: "page", kind: "error", message: "Boom", more: 0 },
      performance.now(),
    ),
  );
  await waitFor(() => assert.equal(tinted(), 1), SAVE_WAIT);
  act(() => noteFrameSignal("app-err", "hmr", performance.now()));
  await act(async () => new Promise((resolve) => setTimeout(resolve, PAGE_ERROR_CLEAR_MS + 100)));
  await waitFor(() => assert.equal(tinted(), 0), SAVE_WAIT);
});

// ---- 5a: Check consistency (S224, S225, S262) --------------------------------

const DESIGN_MD_OK = {
  status: "ok",
  appRoot: ".",
  path: "DESIGN.md",
  hash: "h1",
  tokens: [
    { path: "spacing.md", kind: "dimension", value: "16px" },
    { path: "colors.primary", kind: "color", value: "#1A1C1E" },
  ],
};

/** A page for app-1 that answers tokens-read and scan as a live page would; what it was sent is kept. */
function fakeAppPage(vars: Array<{ name: string; value: string }> = []) {
  const posted: Array<Record<string, unknown>> = [];
  const probe: FrameProbe = {
    frameId: "app-1",
    kind: "app",
    pageKey: "p1",
    post(command) {
      const message = command as Record<string, unknown> & { type: string; requestId?: string };
      posted.push(message);
      queueMicrotask(() => {
        if (message.type === "tokens-read") {
          deliverFrameReply("app-1", "p1", {
            type: "tokens",
            requestId: message.requestId!,
            rootFontSize: 16,
            vars,
            truncated: false,
          });
        } else if (message.type === "scan") {
          const example = {
            selector: "main > .odd",
            tag: "div",
            text: "Odd",
            rect: { x: 0, y: 0, w: 10, h: 10 },
          };
          deliverFrameReply("app-1", "p1", {
            type: "scanned",
            requestId: message.requestId!,
            groups: [{ property: "padding", value: "13px", count: 2, examples: [example] }],
            elements: 3,
            truncated: false,
          });
        }
      });
    },
    pagePoint: () => null,
    screenRect: () => null,
  };
  return { posted, stop: registerFrameProbe(probe) };
}

test("5a: Check consistency on this page opens the Checks tab, lists what it found, and says so once", async () => {
  measureCanvasAt1000x800();
  const page = fakeAppPage();
  try {
    const { calls } = await mountLiveApp(canvasWith(liveAppFrame()), {
      "designCanvas:designSystem": () => DESIGN_MD_OK,
      "designCanvas:driftChecked": () => undefined,
    });
    await choosePageItem("Check consistency on this page");
    const panel = await screen.findByRole("complementary", { name: "Side panel" });
    assert.equal(
      within(panel).getByRole("radio", { name: "Checks" }).getAttribute("aria-checked"),
      "true",
    );
    const checks = within(panel).getByRole("region", { name: "Consistency checks" });
    await within(checks).findByText("Nearest: spacing.md (16px)");
    assert.ok(within(checks).getByText("used 2×"));
    assert.ok(said("Consistency: 1 off-scale value and 0 drifts on 1 frame."));
    assert.equal(
      screen
        .queryAllByRole("status")
        .filter((status) => status.textContent?.includes("Consistency:")).length,
      1,
    );
    await waitFor(() =>
      assert.deepEqual(
        calledWith(calls, "designCanvas:driftChecked").map((call) => call.args[1]),
        [{ count: 1 }],
      ),
    );
  } finally {
    page.stop();
  }
});

test("5a: Show selects the frame and outlines the example, with no undo step and nothing saved", async () => {
  measureCanvasAt1000x800();
  const page = fakeAppPage();
  try {
    const { saved } = await mountLiveApp(canvasWith(liveAppFrame()), {
      "designCanvas:designSystem": () => DESIGN_MD_OK,
      "designCanvas:driftChecked": () => undefined,
    });
    await choosePageItem("Check consistency on this page");
    const show = await screen.findByRole("button", { name: "Show 13px padding on Pricing" });
    fireEvent.click(show);
    assert.deepEqual(
      page.posted.filter((entry) => entry.type === "highlight"),
      [{ type: "highlight", commentId: "aiden-consistency", selector: "main > .odd" }],
    );
    assert.ok(said("Showing Pricing"));
    // A page that was still loading drops that post: its ready, within the 3 s, gets the outline (S274).
    act(() => deliverFrameEvent("app-1", { type: "ready", pageKey: "p1" }));
    assert.equal(
      page.posted.filter((entry) => entry.type === "highlight").length,
      2,
      "posted again when the page is ready",
    );
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, DESIGN_CANVAS_SAVE_DELAY_MS + 100));
    });
    assert.equal(saved(), undefined, "Show changes nothing on the canvas");
  } finally {
    page.stop();
  }
});

test("5a: a frame whose app isn't running, or that shows an error card, is listed as not checked", async () => {
  measureCanvasAt1000x800();
  await mountLiveApp(
    canvasWith(
      liveAppFrame(),
      liveAppFrame({ id: "app-2", title: "Checkout", x: 700, route: "/checkout" }),
    ),
    {
      "designCanvas:designSystem": () => DESIGN_MD_OK,
    },
  );
  act(() => noteLoadFailed("app-2", "net::ERR_CONNECTION_REFUSED", Date.now()));
  try {
    await choosePageItem("Check consistency on this page");
    const notChecked = await screen.findByRole("region", { name: "Not checked" });
    const rows = within(notChecked)
      .getAllByRole("listitem")
      .map((row) => row.textContent);
    assert.deepEqual(rows.sort(), ["CheckoutShowing an error", "PricingApp stopped"]);
    assert.ok(said("Consistency: No frames could be checked."));
  } finally {
    resetFrameFeedbackForTests();
  }
});

test("5a: Check consistency in an app frame's More menu checks that frame only", async () => {
  measureCanvasAt1000x800();
  await mountLiveApp(
    canvasWith(
      liveAppFrame(),
      liveAppFrame({ id: "app-2", title: "Checkout", x: 700, route: "/checkout" }),
    ),
    {
      "designCanvas:designSystem": () => DESIGN_MD_OK,
    },
  );
  fireEvent.click(screen.getByRole("group", { name: "Pricing" }));
  await openMore();
  fireEvent.click(screen.getByRole("menuitem", { name: "Check consistency" }));
  const notChecked = await screen.findByRole("region", { name: "Not checked" });
  assert.deepEqual(
    within(notChecked)
      .getAllByRole("listitem")
      .map((row) => row.textContent),
    ["PricingApp stopped"],
  );
  // Check again repeats that check: Pricing only, not the page (S224).
  fireEvent.click(screen.getByRole("button", { name: "Check again" }));
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 20));
  });
  const again = await screen.findByRole("region", { name: "Not checked" });
  assert.deepEqual(
    within(again)
      .getAllByRole("listitem")
      .map((row) => row.textContent),
    ["PricingApp stopped"],
  );
});

test("5a: switching pages while a check runs drops it, and the new page's Checks tab can check at once", async () => {
  measureCanvasAt1000x800();
  // A page that never answers: the check waits on it.
  const stop = registerFrameProbe({
    frameId: "app-1",
    kind: "app",
    pageKey: "p1",
    post: () => undefined,
    pagePoint: () => null,
    screenRect: () => null,
  });
  try {
    await mountLiveApp(
      {
        ...canvasWith(liveAppFrame()),
        pages: [
          { id: "page-1", name: "Home" },
          { id: "p2", name: "Second" },
        ],
      },
      {
        "designCanvas:designSystem": () => DESIGN_MD_OK,
        "designCanvas:driftChecked": () => undefined,
      },
    );
    await choosePageItem("Check consistency on this page");
    const panel = await screen.findByRole("complementary", { name: "Side panel" });
    assert.ok(within(panel).getByRole("button", { name: "Checking…" }));
    await choosePageItem("Second", "menuitemradio");
    await screen.findByRole("button", { name: "Page: Second" });
    assert.ok(
      within(panel).getByRole("button", { name: "Check this page" }),
      "not stuck on Checking…",
    );
    assert.equal(within(panel).queryByRole("button", { name: "Checking…" }), null);
  } finally {
    stop();
  }
});

test("5a: flag off: no Check consistency items and no Checks tab, and a stored Checks tab opens Properties", async () => {
  window.localStorage.setItem(
    "aiden.design.sidePanel",
    JSON.stringify({ open: true, tab: "consistency" }),
  );
  try {
    setup(canvasWith(liveAppFrame()));
    await mount({ designLive: false });
    const panel = await screen.findByRole("complementary", { name: "Side panel" });
    assert.equal(within(panel).queryByRole("radio", { name: "Checks" }), null);
    assert.equal(
      within(panel).getByRole("radio", { name: "Properties" }).getAttribute("aria-checked"),
      "true",
    );
    const trigger = screen.getByRole("button", { name: /^Page: / });
    fireEvent.pointerDown(trigger, { button: 0, ctrlKey: false, pointerType: "mouse" });
    await screen.findByRole("menuitem", { name: "Move down" });
    assert.equal(screen.queryByRole("menuitem", { name: "Check consistency on this page" }), null);
  } finally {
    window.localStorage.removeItem("aiden.design.sidePanel");
  }
});

test("5a: Update code, Update DESIGN.md, Add to chat and Fix all put chips in the message, and none counts as a point used", async () => {
  measureCanvasAt1000x800();
  const page = fakeAppPage([{ name: "--color-primary", value: "#1b1c1e" }]);
  try {
    const { calls } = await mountLiveApp(canvasWith(liveAppFrame()), {
      "designCanvas:designSystem": () => DESIGN_MD_OK,
      "designCanvas:driftChecked": () => undefined,
    });
    await choosePageItem("Check consistency on this page");
    fireEvent.click(await screen.findByRole("button", { name: "Update code: colors.primary" }));
    const kinds = () =>
      (peekDesignElementChips("chat-1")?.chips ?? []).map((chip) => designChipLabel(chip));
    assert.deepEqual(kinds(), ["Update code: colors.primary"]);
    assert.ok(said("Added Update code: colors.primary to your message"));
    fireEvent.click(screen.getByRole("button", { name: "Update DESIGN.md: colors.primary" }));
    assert.deepEqual(
      kinds(),
      ["Update DESIGN.md: colors.primary"],
      "the other direction replaces it",
    );
    fireEvent.click(screen.getByRole("button", { name: "Add to chat: 13px padding" }));
    assert.deepEqual(kinds(), [
      "Update DESIGN.md: colors.primary",
      "Consistency: 1 value, 0 drifts",
    ]);
    fireEvent.click(screen.getByRole("button", { name: "Add to chat: 13px padding" }));
    assert.ok(said("Already in your message"));
    fireEvent.click(screen.getByRole("button", { name: "Fix all with Aiden" }));
    assert.deepEqual(
      kinds(),
      ["Update DESIGN.md: colors.primary", "Consistency: 1 value, 1 drift"],
      "Fix all replaces the consistency chip",
    );
    assert.equal(calledWith(calls, "designCanvas:pointUsed").length, 0);
  } finally {
    page.stop();
    clearDesignElementChips("chat-1");
  }
});

// ── 5b (S235): the styles frame on the canvas ──

const stylesOnCanvas = (overrides: Partial<DesignFrame> = {}): DesignFrame => ({
  id: "styles-1",
  kind: "styles",
  title: "Web",
  appRoot: ".",
  x: 1200,
  y: 0,
  w: 960,
  h: 720,
  pageId: "page-1",
  createdBy: "person",
  ...overrides,
});
const nodeOf = (id: string) =>
  document.querySelector<HTMLElement>(`.react-flow__node[data-id="${id}"]`);

test("5b: flag off: a stored styles frame isn't drawn or listed, Fit to screen ignores it, and saving keeps it in the document byte for byte", async () => {
  const stored = stylesOnCanvas();
  const { saved } = setup(canvasWith(sticky("n1", "Kept note"), stored));
  const region = await mount({ designLive: false });
  assert.ok(nodeOf("n1"), "the note is drawn");
  assert.equal(nodeOf("styles-1"), null, "the styles frame isn't");
  fireEvent.click(screen.getByRole("group", { name: "Kept note" }));
  act(() => region.focus());
  fireEvent.keyDown(region, { key: "d", code: "KeyD", ...commandKey });
  await waitFor(() => assert.equal(saved()?.frames.length, 3), SAVE_WAIT);
  const kept = saved()!.frames.find((entry) => entry.id === "styles-1");
  assert.equal(JSON.stringify(kept), JSON.stringify(stored), "the save keeps it as it was");
  assert.deepEqual(
    saved()!.frames.map((entry) => entry.kind),
    ["note", "styles", "note"],
    "only the note was copied",
  );
});

test("5b: flag on: ⌘D on a Styles frame selects it and announces Already on this page", async () => {
  const { calls } = setup(canvasWith(stylesOnCanvas()), {
    "designApp:status:get": () => APP_SNAPSHOT,
  });
  const region = await mount({ designLive: true });
  await waitFor(() => assert.ok(nodeOf("styles-1")));
  fireEvent.click(nodeOf("styles-1")!);
  await waitFor(() => assert.equal(nodeOf("styles-1")!.classList.contains("selected"), true));
  act(() => region.focus());
  fireEvent.keyDown(region, { key: "d", code: "KeyD", ...commandKey });
  assert.ok(said("Already on this page"));
  assert.equal(
    nodeOf("styles-1")!.classList.contains("selected"),
    true,
    "the existing frame stays selected",
  );
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, DESIGN_CANVAS_SAVE_DELAY_MS + 100));
  });
  assert.equal(
    calls.some((call) => call.channel === "designCanvas:save"),
    false,
    "nothing was copied",
  );
});

// ── 5b (S235): Add ▸ Styles frame ──

const twoAppSnapshot = {
  ...APP_SNAPSHOT,
  target: "choose",
  apps: [],
  candidates: [
    { appRoot: "apps/web", framework: "next", frameworkLabel: "Next.js" },
    { appRoot: "apps/admin", framework: "vite", frameworkLabel: "Vite" },
  ],
};

async function openAdd() {
  const trigger = screen.getByRole("button", { name: "Add" });
  fireEvent.pointerDown(trigger, { button: 0, ctrlKey: false, pointerType: "mouse" });
  return screen.findByRole("menu");
}

test("5b: Add ▸ Styles frame places at once with one app, offers a submenu with two, and is disabled with none", async () => {
  const one = setup(canvasWith(), {
    "designApp:status:get": () => APP_SNAPSHOT,
    "designCanvas:placeStyles": () => ({ placed: "styles-new", pageId: "page-1" }),
  });
  await mount({ designLive: true });
  await openAdd();
  fireEvent.click(await screen.findByRole("menuitem", { name: "Styles frame" }));
  await waitFor(() => assert.equal(calledWith(one.calls, "designCanvas:placeStyles").length, 1));
  assert.deepEqual(calledWith(one.calls, "designCanvas:placeStyles")[0]!.args, [
    "chat-1",
    { appRoot: ".", pageId: "page-1" },
  ]);
  cleanup();

  const two = setup(canvasWith(), {
    "designApp:status:get": () => twoAppSnapshot,
    "designCanvas:placeStyles": () => ({ placed: "styles-new", pageId: "page-1" }),
  });
  await mount({ designLive: true });
  await openAdd();
  const sub = await screen.findByRole("menuitem", { name: "Styles frame" });
  fireEvent.keyDown(sub, { key: "ArrowRight" });
  fireEvent.click(await screen.findByRole("menuitem", { name: "Vite · apps/admin" }));
  await waitFor(() => assert.equal(calledWith(two.calls, "designCanvas:placeStyles").length, 1));
  assert.deepEqual(calledWith(two.calls, "designCanvas:placeStyles")[0]!.args, [
    "chat-1",
    { appRoot: "apps/admin", pageId: "page-1" },
  ]);
  cleanup();

  const none = setup(canvasWith(), {
    "designApp:status:get": () => ({ ...APP_SNAPSHOT, target: "none", apps: [] }),
  });
  await mount({ designLive: true });
  await openAdd();
  const disabled = await screen.findByRole("menuitem", { name: /^Styles frame/u });
  assert.equal(disabled.getAttribute("aria-disabled"), "true");
  assert.match(disabled.textContent ?? "", /No web app in this workspace/u);
  fireEvent.click(disabled);
  assert.equal(calledWith(none.calls, "designCanvas:placeStyles").length, 0);
  cleanup();

  setup(canvasWith(), { "designApp:status:get": () => APP_SNAPSHOT });
  await mount({ designLive: false });
  await openAdd();
  assert.equal(
    screen.queryByRole("menuitem", { name: /Styles frame/u }),
    null,
    "flag off: no Add ▸ Styles frame",
  );
});

test("5b: an already answer selects and shows the existing frame", async () => {
  setup(canvasWith(stylesOnCanvas()), {
    "designApp:status:get": () => APP_SNAPSHOT,
    "designCanvas:placeStyles": () => ({ already: "styles-1", pageId: "page-1" }),
  });
  await mount({ designLive: true });
  await openAdd();
  fireEvent.click(await screen.findByRole("menuitem", { name: "Styles frame" }));
  await waitFor(() => assert.ok(said("Showing Web")));
  await waitFor(() => assert.deepEqual(designCanvasViewFor("chat-1")?.selection, ["styles-1"]), {
    timeout: 5000,
  });
});

test("5b: a reply after the page changed is dropped", async () => {
  let answer: (value: unknown) => void = () => undefined;
  const doc = {
    ...canvasWith(stylesOnCanvas()),
    pages: [
      { id: "page-1", name: "One" },
      { id: "p2", name: "Two" },
    ],
  };
  setup(doc, {
    "designApp:status:get": () => APP_SNAPSHOT,
    "designCanvas:placeStyles": () => new Promise((resolve) => (answer = resolve)),
  });
  await mount({ designLive: true });
  await openAdd();
  fireEvent.click(await screen.findByRole("menuitem", { name: "Styles frame" }));
  await choosePageItem("Two", "menuitemradio");
  await waitFor(() => assert.ok(screen.getByRole("button", { name: "Page: Two" })));
  await act(async () => {
    answer({ already: "styles-1", pageId: "page-1" });
    await new Promise((resolve) => setTimeout(resolve, 50));
  });
  assert.ok(
    screen.getByRole("button", { name: "Page: Two" }),
    "the canvas stays on the page the person chose",
  );
  assert.equal(said("Showing Web"), false);
});

test("5b: the canvas hidden while Add ▸ Styles frame waits for the pending save places nothing", async () => {
  const held: Array<() => void> = [];
  let revision = 1;
  const { calls } = setup(canvasWith(), {
    "designApp:status:get": () => APP_SNAPSHOT,
    "designCanvas:save": () =>
      new Promise((resolve) => held.push(() => resolve({ ok: true, revision: (revision += 1) }))),
    "designCanvas:placeStyles": () => ({ placed: "styles-new", pageId: "page-1" }),
  });
  await mount({ designLive: true });
  // An edit not yet saved, so the placement first waits for its save.
  fireEvent.click(screen.getByRole("button", { name: "Note" }));
  await openAdd();
  fireEvent.click(await screen.findByRole("menuitem", { name: "Styles frame" }));
  await waitFor(() => assert.ok(calledWith(calls, "designCanvas:save").length >= 1));
  act(() => mounted!.rerenderHidden(true));
  await act(async () => {
    for (const release of held.splice(0)) release();
    await new Promise((resolve) => setTimeout(resolve, 50));
  });
  assert.ok(calledWith(calls, "designCanvas:save").length >= 1, "the save landed");
  assert.equal(
    calledWith(calls, "designCanvas:placeStyles").length,
    0,
    "a hidden canvas places nothing",
  );
});

test("5b: a designSystemChanged for this workspace has that app root's token sets ask DESIGN.md again; another workspace's, or one with the flag off, asks nothing", async () => {
  for (const live of [true, false]) {
    setup(canvasWith(), { "designApp:status:get": () => APP_SNAPSHOT });
    await mount({ designLive: live });
    const asked: Array<string | undefined> = [];
    const api: TokenApi = {
      designSystem: async (_chatId: string, appRoot?: string) => {
        asked.push(appRoot);
        return { status: "missing", appRoot: appRoot ?? "." };
      },
    };
    // An inspector's token set for the app root ".", as the canvas's frames would hold one.
    const hook = renderHook(() =>
      useFrameTokenSet({
        chatId: "chat-1",
        frame: liveAppFrame(),
        enabled: true,
        live: true,
        withFrequency: false,
        api,
      }),
    );
    await waitFor(() => assert.equal(asked.length, 1));
    act(() =>
      emitBotTestNotification("designCanvas:designSystemChanged", {
        workspaceId: "workspace-2",
        appRoot: ".",
      }),
    );
    act(() =>
      emitBotTestNotification("designCanvas:designSystemChanged", {
        workspaceId: "workspace-1",
        appRoot: "web",
      }),
    );
    await act(async () => new Promise((resolve) => setTimeout(resolve, 10)));
    assert.equal(asked.length, 1, "another workspace's or another app's change asks nothing");
    act(() =>
      emitBotTestNotification("designCanvas:designSystemChanged", {
        workspaceId: "workspace-1",
        appRoot: ".",
      }),
    );
    await act(async () => new Promise((resolve) => setTimeout(resolve, 10)));
    assert.equal(
      asked.length,
      live ? 2 : 1,
      live ? "this workspace's change asks again" : "the flag off subscribes nothing",
    );
    hook.unmount();
    cleanup();
    clearFrameTokenCache();
  }
});

// ── 5b (S236, S238, S242): the Styles node on the canvas ──

const stylesReply = (appRoot = ".") => ({
  status: "ok",
  appRoot,
  path: "DESIGN.md",
  hash: "h1",
  summary: { errors: 0, warnings: 0, infos: 0 },
  tokens: [
    { path: "colors.primary", kind: "color", value: "#1a1c1e" },
    { path: "colors.accent", kind: "color", value: "#ff0000" },
  ],
  findings: [],
});

function stylesIpc(extra: Record<string, (...args: unknown[]) => unknown> = {}) {
  return {
    "designApp:status:get": () => APP_SNAPSHOT,
    "designCanvas:designSystem": (payload: unknown) =>
      stylesReply((payload as { appRoot?: string }).appRoot ?? "."),
    "designCanvas:stylesWatch": () => ({ failed: [] }),
    ...extra,
  };
}

const stylesItems = () => screen.queryAllByRole("button", { name: /^Change colors\./u });

test("5b: double-click or Enter enters a Styles frame and Esc leaves it", async () => {
  setup(canvasWith(stylesOnCanvas()), stylesIpc());
  const region = await mount({ designLive: true });
  // Scoped to the frame: an open side panel's Checks tab can name the same tokens.
  await waitFor(() => assert.ok(within(nodeOf("styles-1")!).getByText("colors.primary")));
  assert.equal(stylesItems().length, 0, "not entered: the items aren't buttons");

  fireEvent.click(nodeOf("styles-1")!);
  act(() => region.focus());
  fireEvent.keyDown(region, { key: "Enter", code: "Enter" });
  await waitFor(() => assert.equal(stylesItems().length, 2));
  assert.equal(
    document.activeElement,
    screen.getByRole("button", { name: "Change colors.primary, #1a1c1e" }),
    "focus moved to the first section",
  );

  // Esc on a focused item: the frame leaves, and focus is on its node, so the next Esc is the canvas's.
  fireEvent.keyDown(document.activeElement!, { key: "Escape", code: "Escape" });
  await waitFor(() => assert.equal(stylesItems().length, 0));
  assert.equal(document.activeElement, nodeOf("styles-1"));

  fireEvent.doubleClick(screen.getByRole("region", { name: "Styles for Web" }));
  await waitFor(() => assert.equal(stylesItems().length, 2));
  act(() => region.focus());
  fireEvent.keyDown(region, { key: "Escape", code: "Escape" });
  await waitFor(() => assert.equal(stylesItems().length, 0));
});

test("5b: keys inside an entered Styles frame stay in it: the arrows move between its items and leave the frame where it is, and Backspace or Delete removes nothing", async () => {
  const { calls } = setup(canvasWith(stylesOnCanvas()), stylesIpc());
  const region = await mount({ designLive: true });
  await waitFor(() => assert.ok(within(nodeOf("styles-1")!).getByText("colors.primary")));
  fireEvent.click(nodeOf("styles-1")!);
  await waitFor(() => assert.equal(nodeOf("styles-1")!.classList.contains("selected"), true));
  const at = nodeOf("styles-1")!.style.transform;
  act(() => region.focus());
  fireEvent.keyDown(region, { key: "Enter", code: "Enter" });
  await waitFor(() => assert.equal(stylesItems().length, 2));
  const primary = screen.getByRole("button", { name: "Change colors.primary, #1a1c1e" });
  const accent = screen.getByRole("button", { name: "Change colors.accent, #ff0000" });
  assert.equal(document.activeElement, primary);

  fireEvent.keyDown(primary, { key: "ArrowRight", code: "ArrowRight" });
  assert.equal(document.activeElement, accent, "the arrow moved to the next item");
  fireEvent.keyDown(accent, { key: "ArrowDown", code: "ArrowDown" });
  fireEvent.keyDown(accent, { key: "ArrowLeft", code: "ArrowLeft" });
  assert.equal(nodeOf("styles-1")!.style.transform, at, "the frame didn't move");
  fireEvent.keyDown(primary, { key: "Backspace", code: "Backspace" });
  fireEvent.keyDown(primary, { key: "Delete", code: "Delete" });
  assert.ok(nodeOf("styles-1"), "the frame is still on the canvas");
  assert.equal(stylesItems().length, 2, "and still entered");
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, DESIGN_CANVAS_SAVE_DELAY_MS + 100));
  });
  assert.equal(
    calls.some((call) => call.channel === "designCanvas:save"),
    false,
    "the document didn't change",
  );
});

test("5b: a swatch in an entered Styles frame adds a token chip with the frame's app root and main's DESIGN.md path", async () => {
  try {
    setup(canvasWith(stylesOnCanvas({ appRoot: "web" })), stylesIpc());
    await mount({ designLive: true });
    fireEvent.doubleClick(await screen.findByRole("region", { name: "Styles for Web" }));
    fireEvent.click(await screen.findByRole("button", { name: "Change colors.accent, #ff0000" }));
    const chips = peekDesignElementChips("chat-1")?.chips ?? [];
    assert.deepEqual(
      chips.map((chip) => ({ ...chip, id: "" })),
      [
        {
          kind: "token",
          id: "",
          appRoot: "web",
          token: "colors.accent",
          value: "#ff0000",
          designMdPath: "DESIGN.md",
        },
      ],
    );
  } finally {
    clearDesignElementChips("chat-1");
  }
});

test("5b: the watch list follows Styles frames added, removed and on other pages", async () => {
  const doc = {
    ...canvasWith(
      stylesOnCanvas(),
      stylesOnCanvas({ id: "styles-2", appRoot: "web", title: "Admin", pageId: "p2" }),
    ),
    pages: [
      { id: "page-1", name: "One" },
      { id: "p2", name: "Two" },
    ],
  };
  const { calls } = setup(doc, stylesIpc());
  const region = await mount({ designLive: true });
  const lastList = () => {
    const sent = calls.filter((call) => call.channel === "designCanvas:stylesWatch");
    return (sent[sent.length - 1]?.args[1] as { appRoots: string[] } | undefined)?.appRoots;
  };
  await waitFor(() => assert.deepEqual(lastList(), ["."]), SAVE_WAIT);

  await choosePageItem("Two", "menuitemradio");
  await waitFor(() => assert.deepEqual(lastList(), ["web"]), SAVE_WAIT);

  fireEvent.click(nodeOf("styles-2")!);
  act(() => region.focus());
  fireEvent.keyDown(region, { key: "Backspace", code: "Backspace" });
  await waitFor(() => assert.deepEqual(lastList(), []), SAVE_WAIT);

  act(() => region.focus());
  fireEvent.keyDown(region, { key: "z", code: "KeyZ", ...commandKey });
  await waitFor(() => assert.deepEqual(lastList(), ["web"]), SAVE_WAIT);

  // The canvas hidden behind the chat watches nothing.
  act(() => mounted!.rerenderHidden(true));
  await waitFor(() => assert.deepEqual(lastList(), []), SAVE_WAIT);
});

test("5b: a watch failure main reports shows the Styles frame's reopen line", async () => {
  setup(
    canvasWith(stylesOnCanvas()),
    stylesIpc({ "designCanvas:stylesWatch": () => ({ failed: ["."] }) }),
  );
  await mount({ designLive: true });
  assert.ok(await screen.findByText("Changes to DESIGN.md show when you reopen this canvas."));
});

test("5b: a designSystemChanged for another workspace doesn't re-read a Styles frame; one for its own does", async () => {
  const { calls } = setup(canvasWith(stylesOnCanvas()), stylesIpc());
  await mount({ designLive: true });
  const reads = () => calls.filter((call) => call.channel === "designCanvas:designSystem").length;
  await waitFor(() => assert.equal(reads(), 1));
  act(() =>
    emitBotTestNotification("designCanvas:designSystemChanged", {
      workspaceId: "workspace-2",
      appRoot: ".",
    }),
  );
  await act(async () => new Promise((resolve) => setTimeout(resolve, 20)));
  assert.equal(reads(), 1, "another workspace's change reads nothing");
  act(() =>
    emitBotTestNotification("designCanvas:designSystemChanged", {
      workspaceId: "workspace-1",
      appRoot: ".",
    }),
  );
  await waitFor(() => assert.equal(reads(), 2));
});

test("5b: the Styles frame's resizer stops at 480 × 360", async () => {
  const { saved } = setup(canvasWith(stylesOnCanvas({ x: 0, y: 0 })), stylesIpc());
  await mount({ designLive: true });
  fireEvent.click(nodeOf("styles-1")!);
  const handle = await waitFor(() => {
    const element = document.querySelector<HTMLElement>(
      ".react-flow__resize-control.handle.bottom.right",
    );
    assert.ok(element);
    return element;
  });
  mouse("mousedown", handle, { x: 960, y: 720 });
  mouse("mousemove", window, { x: 100, y: 100 });
  mouse("mouseup", window, { x: 100, y: 100 });
  await waitFor(() => {
    const frame = saved()?.frames.find((entry) => entry.id === "styles-1");
    assert.ok(frame);
    assert.deepEqual({ w: frame.w, h: frame.h }, { w: 480, h: 360 });
  }, SAVE_WAIT);
});

test("6a (UI B1 + M1 + m6): Return/Enter enters a mounted component card (dropping inert and setting data-app-frame-entered) and Esc leaves", async () => {
  measureCanvasAt1000x800();
  const compFrame: DesignFrame = {
    id: "comp-1",
    kind: "component",
    title: "Primary",
    x: 0,
    y: 0,
    w: 400,
    h: 276,
    appRoot: ".",
    componentFile: "src/Button.canvas.tsx",
    exportName: "Primary",
    viewport: { width: 400, height: 240 },
    scale: 1,
    pageId: "page-1",
    createdBy: "person",
  };
  setup(canvasWith(compFrame), {
    "designApp:boardStatus:get": () => ({
      workspaceId: "workspace-1",
      boards: [
        {
          workspaceId: "workspace-1",
          appRoot: ".",
          frameworkLabel: "Vite",
          phase: "running",
          since: 1,
          origin: "http://127.0.0.1:5174",
          port: 5174,
          runtime: "app-vite",
          revision: 1,
        },
      ],
    }),
    "designCanvas:appFrameMount": () => ({
      origin: "http://127.0.0.1:5174",
      cardPath: "/__aiden/card?file=src%2FButton.canvas.tsx&export=Primary",
    }),
  });
  const region = await mount({ designLive: true });

  const iframe = await waitFor(() => {
    const el = document.querySelector<HTMLIFrameElement>('iframe[data-app-frame-id="comp-1"]');
    assert.ok(el, "component card iframe mounts via single canvas board snapshot");
    return el;
  });
  assert.equal(iframe.hasAttribute("inert"), true, "iframe starts inert");
  assert.equal(iframe.hasAttribute("data-app-frame-entered"), false);

  // Select the component card and press Enter -> enters the card!
  fireEvent.click(nodeOf("comp-1")!);
  region.focus();
  fireEvent.keyDown(region, { key: "Enter", code: "Enter" });
  await waitFor(() => {
    assert.equal(iframe.hasAttribute("inert"), false, "Enter drops inert on component card");
    assert.equal(iframe.getAttribute("data-app-frame-entered"), "true");
  });

  // Press Escape -> leaves the card and restores inert!
  fireEvent.keyDown(region, { key: "Escape", code: "Escape" });
  await waitFor(() => {
    assert.equal(iframe.hasAttribute("inert"), true, "Escape restores inert on component card");
    assert.equal(iframe.hasAttribute("data-app-frame-entered"), false);
  });
});

test("6c (UI n1): receiveFocus preserves local own and select when a companion designCanvas:focus broadcast omits own right after a user click", async () => {
  measureCanvasAt1000x800();
  const compFrame: DesignFrame = {
    id: "comp-focus-1",
    kind: "component",
    title: "Primary",
    x: 420,
    y: 40,
    w: 260,
    h: 176,
    appRoot: ".",
    componentFile: "src/Button.canvas.tsx",
    exportName: "Primary",
    viewport: { width: 260, height: 140 },
    scale: 1,
    pageId: "page-1",
    createdBy: "person",
  };
  setup(canvasWith(stylesOnCanvas(), compFrame), {
    ...stylesIpc({
      "designCanvas:designSystem": (payload: unknown) => ({
        ...stylesReply((payload as { appRoot?: string }).appRoot ?? "."),
        componentRefs: [
          {
            file: "src/Button.canvas.tsx",
            exportName: "Primary",
            componentName: "Button",
            status: "ok",
          },
        ],
      }),
    }),
    "designCanvas:placeComponents": () => {
      // Simulate a companion broadcast for the same frame set that omits `own` and `select`
      // arriving right after the local placeComponents reply sets pendingFocus (inside FOCUS_QUIET_MS).
      setTimeout(() => {
        act(() => {
          emitBotTestNotification("designCanvas:focus", {
            chatId: "chat-1",
            pageId: "page-1",
            frameIds: ["comp-focus-1"],
          });
        });
      }, 20);
      return {
        ok: true,
        pageId: "page-1",
        placed: [],
        already: ["comp-focus-1"],
      };
    },
    "designApp:boardStart": () => ({ ok: true }),
  });

  const region = await mount({ designLive: true });
  await waitFor(() => assert.ok(within(nodeOf("styles-1")!).getByText("colors.primary")));

  // Enter the Styles card and click Focus cards (noteInteraction runs in capture phase!)
  fireEvent.click(nodeOf("styles-1")!);
  act(() => region.focus());
  fireEvent.keyDown(region, { key: "Enter", code: "Enter" });
  const focusBtn = await screen.findByRole("button", { name: /Focus cards/u });
  fireEvent.pointerDown(focusBtn, { button: 0 });
  fireEvent.click(focusBtn);

  // Even though noteInteraction fired < 3 s ago and the companion broadcast omitted `own`,
  // receiveFocus preserves both `own` and `select`, so comp-focus-1 becomes selected!
  await waitFor(
    () => {
      assert.deepEqual(designCanvasViewFor("chat-1")?.selection, ["comp-focus-1"]);
      assert.equal(
        nodeOf("comp-focus-1")!.classList.contains("selected"),
        true,
        "comp-focus-1 ends up selected",
      );
    },
    { timeout: 5000 },
  );
});

test("6c (UI n1): Focus cards keeps every placed and already card selected when main's companion focus broadcast names only the placed ones", async () => {
  measureCanvasAt1000x800();
  const card = (id: string, exportName: string, x: number): DesignFrame => ({
    id,
    kind: "component",
    title: exportName,
    x,
    y: 40,
    w: 260,
    h: 176,
    appRoot: ".",
    componentFile: "src/Button.canvas.tsx",
    exportName,
    viewport: { width: 260, height: 140 },
    scale: 1,
    pageId: "page-1",
    createdBy: "person",
  });
  setup(
    canvasWith(stylesOnCanvas(), card("comp-a", "Primary", 420), card("comp-b", "Secondary", 700)),
    {
      ...stylesIpc({
        "designCanvas:designSystem": (payload: unknown) => ({
          ...stylesReply((payload as { appRoot?: string }).appRoot ?? "."),
          componentRefs: [{ file: "src/Button.canvas.tsx", componentName: "Button", status: "ok" }],
        }),
      }),
      "designCanvas:placeComponents": () => {
        // Main broadcasts a companion focus naming only the newly placed frame, while the
        // reply also carries the already-placed card the local Focus cards request selects.
        setTimeout(() => {
          act(() => {
            emitBotTestNotification("designCanvas:focus", {
              chatId: "chat-1",
              pageId: "page-1",
              frameIds: ["comp-b"],
              focusId: 6,
              own: true,
            });
          });
        }, 20);
        return { ok: true, pageId: "page-1", placed: ["comp-b"], already: ["comp-a"] };
      },
      "designApp:boardStart": () => ({ ok: true }),
    },
  );
  const region = await mount({ designLive: true });
  await waitFor(() => assert.ok(within(nodeOf("styles-1")!).getByText("colors.primary")));
  fireEvent.click(nodeOf("styles-1")!);
  act(() => region.focus());
  fireEvent.keyDown(region, { key: "Enter", code: "Enter" });
  const focusBtn = await screen.findByRole("button", { name: /Focus cards/u });
  fireEvent.pointerDown(focusBtn, { button: 0 });
  fireEvent.click(focusBtn);

  await waitFor(
    () => {
      assert.deepEqual([...(designCanvasViewFor("chat-1")?.selection ?? [])].sort(), [
        "comp-a",
        "comp-b",
      ]);
      assert.equal(nodeOf("styles-1")!.classList.contains("selected"), false);
      assert.equal(nodeOf("comp-a")!.classList.contains("selected"), true);
      assert.equal(nodeOf("comp-b")!.classList.contains("selected"), true);
    },
    { timeout: 5000 },
  );
});

test("hiding the stacked design canvas suspends live iframes without capturing occluded screenshots and restores them when shown", async () => {
  measureCanvasAt1000x800();
  const hero: DesignFrame = {
    id: "f1",
    kind: "file",
    title: "Hero",
    x: 0,
    y: 0,
    w: 640,
    h: 436,
    path: "design/hero.html",
    designWidth: 1280,
    pageId: "page-1",
    createdBy: "aiden",
  };
  const { calls } = setup(canvasWith(hero), {
    "designCanvas:capture": () => ({ dataUrl: "data:image/png;base64,iVBORw0KGgo=" }),
    "designCanvas:snapshotAnswer": () => true,
  });
  const client = new QueryClient({
    defaultOptions: { queries: { retry: false, gcTime: Number.POSITIVE_INFINITY } },
  });
  const view = render(
    <QueryClientProvider client={client}>
      <DesignCanvasRegion
        chatId="chat-1"
        workspaceId="workspace-1"
        width={600}
        placement="stacked"
        hidden={false}
      />
    </QueryClientProvider>,
  );
  await waitFor(() => assert.ok(view.container.querySelector("iframe")), SAVE_WAIT);

  const capturesBefore = calls.filter((call) => call.channel === "designCanvas:capture").length;
  view.rerender(
    <QueryClientProvider client={client}>
      <DesignCanvasRegion
        chatId="chat-1"
        workspaceId="workspace-1"
        width={600}
        placement="stacked"
        hidden
      />
    </QueryClientProvider>,
  );
  await waitFor(() => assert.equal(view.container.querySelectorAll("iframe").length, 0), SAVE_WAIT);
  act(() =>
    emitBotTestNotification("designCanvas:snapshot", {
      requestId: "snap-hidden",
      chatId: "chat-1",
    }),
  );
  await waitFor(() =>
    assert.deepEqual(
      calls
        .filter((call) => call.channel === "designCanvas:snapshotAnswer")
        .map((call) => call.args),
      [["snap-hidden", null]],
    ),
  );
  assert.equal(
    calls.filter((call) => call.channel === "designCanvas:capture").length,
    capturesBefore,
    "hiding the stacked canvas must not capture occluded chat content as a frame or canvas snapshot",
  );

  view.rerender(
    <QueryClientProvider client={client}>
      <DesignCanvasRegion
        chatId="chat-1"
        workspaceId="workspace-1"
        width={600}
        placement="stacked"
        hidden={false}
      />
    </QueryClientProvider>,
  );
  await waitFor(() => assert.equal(view.container.querySelectorAll("iframe").length, 1), SAVE_WAIT);
});

test("hiding the stacked design canvas while captures are in flight discards frame pixels and answers null for whole-canvas snapshots", async () => {
  measureCanvasAt1000x800();
  designFrameSnapshots.forget("f1");
  const pendingCaptures: Array<(result: { dataUrl: string }) => void> = [];
  const hero: DesignFrame = {
    id: "f1",
    kind: "file",
    title: "Hero",
    x: 0,
    y: 0,
    w: 640,
    h: 436,
    path: "design/hero.html",
    designWidth: 1280,
    pageId: "page-1",
    createdBy: "aiden",
  };
  const { calls } = setup(canvasWith(hero), {
    "designCanvas:capture": () =>
      new Promise<{ dataUrl: string }>((resolve) => {
        pendingCaptures.push(resolve);
      }),
    "designCanvas:snapshotAnswer": () => true,
  });
  const client = new QueryClient({
    defaultOptions: { queries: { retry: false, gcTime: Number.POSITIVE_INFINITY } },
  });
  const view = render(
    <QueryClientProvider client={client}>
      <DesignCanvasRegion
        chatId="chat-1"
        workspaceId="workspace-1"
        width={600}
        placement="stacked"
        hidden={false}
      />
    </QueryClientProvider>,
  );
  await waitFor(() => assert.ok(view.container.querySelector("iframe")), SAVE_WAIT);

  // Start both an in-flight frame screen capture and an in-flight whole-canvas snapshot while visible.
  const frameCapture = captureFrameSnapshot(designFrameSnapshots, "f1", 0, {
    x: 0,
    y: 0,
    width: 640,
    height: 436,
  });
  act(() =>
    emitBotTestNotification("designCanvas:snapshot", {
      requestId: "snap-inflight",
      chatId: "chat-1",
    }),
  );
  await waitFor(() => assert.equal(pendingCaptures.length, 2), SAVE_WAIT);

  // Hide the stacked canvas before either capture resolves (and even if it shows again before resolution, the epoch changed).
  view.rerender(
    <QueryClientProvider client={client}>
      <DesignCanvasRegion
        chatId="chat-1"
        workspaceId="workspace-1"
        width={600}
        placement="stacked"
        hidden
      />
    </QueryClientProvider>,
  );
  await waitFor(() => assert.equal(view.container.querySelectorAll("iframe").length, 0), SAVE_WAIT);

  for (const resolve of pendingCaptures) {
    resolve({ dataUrl: "data:image/png;base64,OCCLUDED" });
  }
  assert.equal(
    await frameCapture,
    undefined,
    "in-flight frame capture must be discarded after canvas hides",
  );
  assert.equal(
    designFrameSnapshots.peek("f1", 0),
    undefined,
    "no occluded frame pixels may enter the cache",
  );
  await waitFor(() =>
    assert.deepEqual(
      calls
        .filter((call) => call.channel === "designCanvas:snapshotAnswer")
        .map((call) => call.args),
      [["snap-inflight", null]],
    ),
  );
});

test("unmounting a visible design canvas while captures are in flight discards frame pixels and answers null for whole-canvas snapshots", async () => {
  measureCanvasAt1000x800();
  designFrameSnapshots.forget("f1");
  const pendingCaptures: Array<(result: { dataUrl: string }) => void> = [];
  const hero: DesignFrame = {
    id: "f1",
    kind: "file",
    title: "Hero",
    x: 0,
    y: 0,
    w: 640,
    h: 436,
    path: "design/hero.html",
    designWidth: 1280,
    pageId: "page-1",
    createdBy: "aiden",
  };
  const { calls } = setup(canvasWith(hero), {
    "designCanvas:capture": () =>
      new Promise<{ dataUrl: string }>((resolve) => {
        pendingCaptures.push(resolve);
      }),
    "designCanvas:snapshotAnswer": () => true,
  });
  const client = new QueryClient({
    defaultOptions: { queries: { retry: false, gcTime: Number.POSITIVE_INFINITY } },
  });
  const view = render(
    <QueryClientProvider client={client}>
      <DesignCanvasRegion
        chatId="chat-1"
        workspaceId="workspace-1"
        width={600}
        placement="split"
        hidden={false}
      />
    </QueryClientProvider>,
  );
  await waitFor(() => assert.ok(view.container.querySelector("iframe")), SAVE_WAIT);

  const frameCapture = captureFrameSnapshot(designFrameSnapshots, "f1", 0, {
    x: 0,
    y: 0,
    width: 640,
    height: 436,
  });
  act(() =>
    emitBotTestNotification("designCanvas:snapshot", {
      requestId: "snap-unmount",
      chatId: "chat-1",
    }),
  );
  await waitFor(() => assert.equal(pendingCaptures.length, 2), SAVE_WAIT);

  // Unmount the still-visible canvas (e.g. closing Design Mode or switching chats) before either capture resolves.
  view.unmount();

  for (const resolve of pendingCaptures) {
    resolve({ dataUrl: "data:image/png;base64,REPLACEMENT" });
  }
  assert.equal(
    await frameCapture,
    undefined,
    "in-flight frame capture must be discarded after canvas unmounts",
  );
  assert.equal(
    designFrameSnapshots.peek("f1", 0),
    undefined,
    "no replacement-pane frame pixels may enter the cache",
  );
  await waitFor(() =>
    assert.deepEqual(
      calls
        .filter((call) => call.channel === "designCanvas:snapshotAnswer")
        .map((call) => call.args),
      [["snap-unmount", null]],
    ),
  );
});

test("replacing a workspace folder refreshes mounted static frames' grant and re-registers their file watch", async () => {
  measureCanvasAt1000x800();
  const nextGrant = "c".repeat(52);
  let activeGrant = GRANT;
  const hero: DesignFrame = {
    id: "f1",
    kind: "file",
    title: "Hero",
    x: 0,
    y: 0,
    w: 640,
    h: 436,
    path: "design/hero.html",
    designWidth: 1280,
    pageId: "page-1",
    createdBy: "aiden",
  };
  const { calls } = setup(canvasWith(hero), {
    "designCanvas:grant": () => ({ grant: activeGrant }),
  });

  const region = await mount();
  await waitFor(() => {
    const iframe = region.querySelector("iframe");
    assert.ok(iframe?.getAttribute("src")?.startsWith(`aiden-design://${GRANT}/design/hero.html`));
  }, SAVE_WAIT);
  const initialWatchCount = calls.filter((call) => call.channel === "designCanvas:watch").length;
  const initialGrantCount = calls.filter((call) => call.channel === "designCanvas:grant").length;

  // Unrelated workspace creation does not churn the mounted canvas's grant or watch.
  act(() =>
    emitBotTestNotification("workspaces:changed", {
      kind: "created",
      workspace: { id: "workspace-2" },
    }),
  );
  assert.equal(
    calls.filter((call) => call.channel === "designCanvas:grant").length,
    initialGrantCount,
  );
  assert.equal(
    calls.filter((call) => call.channel === "designCanvas:watch").length,
    initialWatchCount,
  );

  // Replacing the workspace folder revokes the old grant and broadcasts workspaces:changed.
  activeGrant = nextGrant;
  act(() => emitBotTestNotification("workspaces:changed", {}));

  await waitFor(() => {
    const iframe = region.querySelector("iframe");
    assert.ok(
      iframe?.getAttribute("src")?.startsWith(`aiden-design://${nextGrant}/design/hero.html`),
      `expected frame to reload with fresh grant, got ${iframe?.getAttribute("src")}`,
    );
  }, SAVE_WAIT);
  const watchCalls = calls.filter((call) => call.channel === "designCanvas:watch");
  assert.equal(
    watchCalls.length,
    initialWatchCount + 1,
    "file watch re-registers for the new workspace root",
  );
  assert.deepEqual(watchCalls[watchCalls.length - 1]?.args, ["chat-1", ["design/hero.html"]]);
});

test("save refusal shows a persistent error banner with Undo, Discard & reload, and Download backup, and Undo recovers", async () => {
  measureCanvasAt1000x800();
  let saveAttempts = 0;
  setup(canvasWith(), {
    "designCanvas:save": () => {
      saveAttempts += 1;
      if (saveAttempts === 1)
        return { ok: false, reason: "invalid", issues: ["The canvas is too large to save."] };
      return { ok: true, revision: 2 };
    },
  });
  await mount();
  fireEvent.click(screen.getByRole("button", { name: "Note" }));
  await waitFor(() => assert.equal(saveAttempts, 1), SAVE_WAIT);
  const banner = await screen.findByRole("region", { name: "Canvas save error" }, SAVE_WAIT);
  assert.match(banner.textContent ?? "", /Changes couldn't be saved\./);
  assert.ok(within(banner).getByRole("button", { name: "Discard & reload" }));
  assert.ok(within(banner).getByRole("button", { name: "Download backup" }));
  fireEvent.click(within(banner).getByRole("button", { name: "Undo" }));
  await waitFor(() => assert.equal(saveAttempts, 2), SAVE_WAIT);
  await waitFor(
    () => assert.equal(screen.queryByText("Changes couldn't be saved."), null),
    SAVE_WAIT,
  );
});

test("transient save failure shows Try again (not Undo) and recovers on click", async () => {
  measureCanvasAt1000x800();
  let saveAttempts = 0;
  setup(canvasWith(), {
    "designCanvas:save": () => {
      saveAttempts += 1;
      if (saveAttempts === 1) throw new Error("temporary io error");
      return { ok: true, revision: 2 };
    },
  });
  await mount();
  fireEvent.click(screen.getByRole("button", { name: "Note" }));
  await waitFor(() => assert.equal(saveAttempts, 1), SAVE_WAIT);
  const banner = await screen.findByRole("region", { name: "Canvas save error" }, SAVE_WAIT);
  assert.equal(within(banner).queryByRole("button", { name: "Undo" }), null);
  fireEvent.click(within(banner).getByRole("button", { name: "Try again" }));
  await waitFor(() => assert.equal(saveAttempts, 2), SAVE_WAIT);
  await waitFor(
    () => assert.equal(screen.queryByText("Changes couldn't be saved."), null),
    SAVE_WAIT,
  );
});

test("v2BackupDir in designCanvas:grant shows a one-time backup notice toast even if workspaces:changed cancels the first effect", async () => {
  measureCanvasAt1000x800();
  let resolveFirstGrant!: (value: { grant: string; v2BackupDir?: string }) => void;
  let grantCalls = 0;
  setup(canvasWith(), {
    "designCanvas:grant": () => {
      grantCalls += 1;
      if (grantCalls === 1) {
        return new Promise((resolve) => {
          resolveFirstGrant = resolve;
        });
      }
      return { grant: GRANT };
    },
  });
  render(<Toaster />);
  await mount();
  await waitFor(() => assert.equal(grantCalls, 1), SAVE_WAIT);
  // Cancel the first effect mid-flight (just like React StrictMode or a workspaces:changed broadcast).
  act(() => emitBotTestNotification("workspaces:changed", {}));
  await waitFor(() => assert.equal(grantCalls, 2), SAVE_WAIT);
  act(() => resolveFirstGrant({ grant: GRANT, v2BackupDir: "/tmp/design-canvases-v2-backup" }));
  assert.ok(await screen.findByText(/\/tmp\/design-canvases-v2-backup/, {}, SAVE_WAIT));
});

test("DesignNodeProvider isolates sibling node updates and memoizes object selectors", () => {
  const renders = { a: 0, b: 0, styles: 0 };
  let lastActionsA: DesignNodeActions | null = null;
  const noop = () => undefined;
  const actions: DesignNodeActions = {
    chatId: "c1",
    workspaceId: "w1",
    enter: noop,
    leave: noop,
    openInBrowser: noop,
    markMissing: noop,
    remove: noop,
    update: noop,
    openFullWindow: noop,
    download: noop,
    comment: noop,
    moveEnd: noop,
    edit: noop,
    autoFocusDone: noop,
    onPageEdit: noop,
    pageEditCommand: noop,
    pageEditFinish: noop,
    pageEditComment: noop,
    rename: noop,
    resizeStart: noop,
    setViewport: noop,
    addAppView: noop,
    duplicateAppPage: noop,
    trashAppPage: noop,
    flushCanvas: async () => true,
  };
  const makeState = (
    overrides: Partial<DesignNodeReactiveState> = {},
  ): DesignNodeReactiveState => ({
    grant: "grant-1",
    live: new Set<string>(),
    visible: true,
    entered: null,
    autoFocusId: null,
    editing: null,
    pageEditing: null,
    renaming: null,
    activeResize: null,
    trashing: new Set<string>(),
    stylesWatchFailed: () => false,
    firstLiveAppFrame: () => ({ frameId: "app-1", title: "Home" }),
    versionOf: () => 0,
    frameVersionOf: () => 0,
    ...overrides,
  });

  const Probe = React.memo(function Probe({ id }: { id: "a" | "b" }) {
    renders[id] += 1;
    const nodeActions = useDesignNodeActions();
    if (id === "a") lastActionsA = nodeActions;
    const renaming = useDesignNodeRenaming(id);
    const entered = useDesignNodeEntered(id);
    const live = useDesignNodeLive(id);
    return <span data-probe={id}>{`${renaming}:${entered}:${live}`}</span>;
  });

  const StylesProbe = React.memo(function StylesProbe() {
    renders.styles += 1;
    const first = useDesignNodeFirstLiveAppFrame(".");
    return <span data-styles>{first?.frameId ?? "none"}</span>;
  });

  function Harness({ state }: { state: DesignNodeReactiveState }) {
    return (
      <DesignNodeProvider actions={actions} state={state}>
        <Probe id="a" />
        <Probe id="b" />
        <StylesProbe />
      </DesignNodeProvider>
    );
  }

  const initialActionsRef = actions;
  const view = render(<Harness state={makeState()} />);
  assert.deepEqual(renders, { a: 1, b: 1, styles: 1 });
  assert.equal(lastActionsA, initialActionsRef);

  // Renaming "a" re-renders only "a".
  view.rerender(<Harness state={makeState({ renaming: "a" })} />);
  assert.deepEqual(renders, { a: 2, b: 1, styles: 1 });

  // Entering "a" re-renders only "a".
  view.rerender(<Harness state={makeState({ renaming: "a", entered: "a" })} />);
  assert.deepEqual(renders, { a: 3, b: 1, styles: 1 });

  // Marking "a" live + returning an equivalent fresh firstLiveAppFrame object only re-renders "a".
  view.rerender(
    <Harness
      state={makeState({
        renaming: "a",
        entered: "a",
        live: new Set(["a"]),
        firstLiveAppFrame: () => ({ frameId: "app-1", title: "Home" }),
      })}
    />,
  );
  assert.deepEqual(renders, { a: 4, b: 1, styles: 1 });
  assert.equal(lastActionsA, initialActionsRef);
  view.unmount();
});
