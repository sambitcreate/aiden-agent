// Live app frames on the whole canvas (design mode v2 Phase 3a, D16, S75):
// entering and leaving, presenting, the Comment tool's frame-level pin, and
// the v1 page listeners, which must never take an app page's messages as a
// workspace page's.

// Installs happy-dom and the fake IPC bridge; must stay the first import.
import {
  emitBotTestNotification,
  installBotTestIpc,
  type BotTestIpcCall,
} from "../main/bots/test-dom";
import assert from "node:assert/strict";
import { registerHooks } from "node:module";
import { afterEach, test } from "node:test";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { AppCapabilitiesProvider, DISABLED_APP_CAPABILITIES } from "../lib/app-capabilities";
import {
  emptyDesignCanvas,
  type DesignCanvas,
  type DesignFrame,
} from "../shared/design-canvas/schema";
import type { DesignAppsSnapshot } from "../shared/design-app";
import { DesignCanvasRegion } from "./design-canvas-region";
import { resetDesignAppChipForTests } from "./design-app-chip";
import { resetDesignBoardClientForTests } from "./design-board-client";

// The canvas imports React Flow's CSS, which Node cannot load; tests get an empty module.
registerHooks({
  resolve(specifier, context, next) {
    if (specifier.endsWith(".css"))
      return { url: "data:text/javascript,export%20default%20%7B%7D", shortCircuit: true };
    return next(specifier, context);
  },
});

const ORIGIN = "http://127.0.0.1:5173";
const WAIT = { timeout: 3000 };
const restoreRect = window.HTMLElement.prototype.getBoundingClientRect;

afterEach(() => {
  cleanup();
  window.HTMLElement.prototype.getBoundingClientRect = restoreRect;
});

const appFrame: DesignFrame = {
  id: "a1",
  kind: "app",
  title: "Pricing app",
  x: 0,
  y: 0,
  w: 640,
  h: 436,
  appRoot: ".",
  route: "/pricing",
  viewport: { width: 1280, height: 800 },
  scale: 0.5,
  pageId: "page-1",
  createdBy: "aiden",
};
const page: DesignFrame = {
  id: "f1",
  kind: "file",
  title: "Hero",
  x: 700,
  y: 0,
  w: 640,
  h: 436,
  path: "design/hero.html",
  designWidth: 1280,
  pageId: "page-1",
  createdBy: "aiden",
};

const running: DesignAppsSnapshot = {
  workspaceId: "workspace-1",
  target: "single",
  apps: [
    {
      workspaceId: "workspace-1",
      appRoot: ".",
      source: "started",
      frameworkLabel: "Vite",
      phase: "running",
      since: 1,
      origin: ORIGIN,
      port: 5173,
      revision: 2,
    },
  ],
  candidates: [],
  chosen: [],
};

function setup(
  doc: DesignCanvas,
  extra: Record<string, (...args: unknown[]) => unknown> = {},
): { calls: BotTestIpcCall[]; saved: () => DesignCanvas | undefined } {
  resetDesignAppChipForTests();
  resetDesignBoardClientForTests();
  let revision = doc.revision;
  const calls = installBotTestIpc({
    "designCanvas:get": () => doc,
    "designCanvas:save": () => ({ ok: true, revision: (revision += 1) }),
    "designCanvas:grant": () => ({ grant: "b".repeat(52) }),
    "designCanvas:watch": () => undefined,
    "designCanvas:capture": () => ({ error: "unavailable" }),
    "designCanvas:view:get": () => null,
    "designCanvas:view": () => undefined,
    "designCanvas:appFrameMount": () => ({ origin: ORIGIN }),
    "designApp:status:get": () => running,
    ...extra,
  });
  const saved = () => {
    const saves = calls.filter((call) => call.channel === "designCanvas:save");
    return saves[saves.length - 1]?.args[1] as DesignCanvas | undefined;
  };
  return { calls, saved };
}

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

async function mount(options: { designLive?: boolean } = {}) {
  // Frames go live only inside a measured view.
  measureCanvasAt1000x800();
  render(
    <AppCapabilitiesProvider
      capabilities={{
        ...DISABLED_APP_CAPABILITIES,
        designMode: true,
        designLive: options.designLive ?? true,
      }}
    >
      <QueryClientProvider
        client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}
      >
        <DesignCanvasRegion
          chatId="chat-1"
          workspaceId="workspace-1"
          width={1000}
          placement="split"
          hidden={false}
        />
      </QueryClientProvider>
    </AppCapabilitiesProvider>,
  );
  await waitFor(
    () => assert.equal(screen.queryByRole("status", { name: "Loading canvas" }) === null, true),
    WAIT,
  );
  const region = screen.getByRole("region", { name: "Design canvas" });
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 20));
  });
  return region;
}

const appIframe = () => document.querySelector<HTMLIFrameElement>("iframe[data-app-frame-id]");
async function liveAppIframe() {
  return waitFor(() => {
    const element = appIframe();
    assert.ok(element, "the app frame is live");
    return element;
  }, WAIT);
}

/** happy-dom loads no pages; the stand-in window records what is posted to it. */
function giveWindow(iframe: HTMLIFrameElement) {
  const posted: unknown[] = [];
  const guest = { postMessage: (data: unknown) => posted.push(data) } as unknown as Window;
  Object.defineProperty(iframe, "contentWindow", { configurable: true, get: () => guest });
  return { guest, posted };
}

test("double-click or Enter enters an app frame; the page's Esc or the canvas's leaves it inert, with keys back on the canvas", async () => {
  setup({ ...emptyDesignCanvas(), revision: 1, frames: [appFrame] });
  const region = await mount();
  const iframe = await liveAppIframe();
  assert.equal(iframe.hasAttribute("inert"), true);

  fireEvent.doubleClick(screen.getByRole("group", { name: "Pricing app" }));
  await waitFor(() => assert.equal(appIframe()!.hasAttribute("inert"), false));
  // Esc inside the entered page reaches the canvas through the bridge.
  const { guest } = giveWindow(appIframe()!);
  act(() =>
    window.dispatchEvent(
      new window.MessageEvent("message", {
        data: { type: "aiden-app:escape" },
        source: guest,
        origin: ORIGIN,
      }),
    ),
  );
  await waitFor(() => assert.equal(appIframe()!.hasAttribute("inert"), true));
  assert.equal(document.activeElement === region, true, "the next key goes to the canvas");

  fireEvent.click(screen.getByRole("group", { name: "Pricing app" }));
  region.focus();
  fireEvent.keyDown(region, { key: "Enter", code: "Enter" });
  await waitFor(() => assert.equal(appIframe()!.hasAttribute("inert"), false));
  fireEvent.keyDown(region, { key: "Escape", code: "Escape" });
  await waitFor(() => assert.equal(appIframe()!.hasAttribute("inert"), true));
});

test("while presenting, an app frame stays inert and the arrows still step the presentation", async () => {
  const note: DesignFrame = {
    id: "n1",
    kind: "note",
    title: "Sticky",
    x: 0,
    y: 600,
    w: 240,
    h: 160,
    text: "hi",
    pageId: "page-1",
    createdBy: "person",
  };
  setup({ ...emptyDesignCanvas(), revision: 1, frames: [appFrame, note] });
  const region = await mount();
  await liveAppIframe();
  fireEvent.click(screen.getByRole("button", { name: "Present this page" }));
  const bar = await screen.findByRole("toolbar", { name: "Presentation" });
  assert.equal(
    appIframe()?.hasAttribute("inert") ?? true,
    true,
    "presenting doesn't enter the app",
  );
  assert.ok(bar.textContent?.includes("1 of 2"));
  region.focus();
  fireEvent.keyDown(region, { key: "ArrowRight", code: "ArrowRight" });
  await waitFor(() =>
    assert.ok(
      screen.getByRole("toolbar", { name: "Presentation" }).textContent?.includes("2 of 2"),
    ),
  );
});

type PageCommand = {
  type: string;
  requestId?: string;
  x?: number;
  y?: number;
  wide?: boolean;
  items?: { commentId: string }[];
};

/** A stand-in page that answers the canvas's commands from its own window, as the app bridge does. */
function answeringWindow(
  iframe: HTMLIFrameElement,
  answer: (command: PageCommand) => Record<string, unknown> | undefined,
  origin = ORIGIN,
) {
  const sent: PageCommand[] = [];
  const guest = {
    postMessage(data: unknown) {
      const command = {
        ...(data as PageCommand),
        type: (data as PageCommand).type.replace(/^aiden-app:/u, ""),
      };
      sent.push(command);
      const reply = answer(command);
      if (reply) {
        setTimeout(() => {
          window.dispatchEvent(
            new window.MessageEvent("message", {
              data: { ...reply, type: `aiden-app:${reply.type as string}` },
              source: guest as unknown as Window,
              origin,
            }),
          );
        }, 0);
      }
    },
  };
  Object.defineProperty(iframe, "contentWindow", { configurable: true, get: () => guest });
  const say = (data: Record<string, unknown>) =>
    act(() => {
      window.dispatchEvent(
        new window.MessageEvent("message", {
          data: { ...data, type: `aiden-app:${data.type as string}` },
          source: guest as unknown as Window,
          origin,
        }),
      );
    });
  return { sent, say };
}

const priceCard = {
  selector: "#main > section:nth-of-type(2)",
  text: "Pro plan",
  tag: "section",
  rect: { x: 40, y: 120, w: 320, h: 200 },
};
const pickedCard = (command: PageCommand) =>
  command.type === "pick-at"
    ? {
        type: "picked",
        requestId: command.requestId,
        element: priceCard,
        point: [command.x, command.y],
        source: { component: "PriceCard", owners: [], path: "src/PriceCard.tsx", line: 12 },
      }
    : undefined;
const resolvesInWeb = (_chatId: unknown, request: unknown) => {
  const { path, line } = request as { path: string; line?: number };
  return { path: `web/${path}`, ...(line !== undefined ? { line } : {}) };
};

async function commentAt(
  at: { clientX: number; clientY: number; altKey?: boolean },
  note = "Bigger price",
) {
  fireEvent.click(screen.getByRole("button", { name: "Comment" }));
  fireEvent.click(
    screen.getByRole("group", { name: "Pricing app" }).closest(".react-flow__node")!,
    at,
  );
  await screen.findByRole("dialog", { name: "New comment" }, WAIT);
  fireEvent.change(screen.getByRole("textbox", { name: "Comment" }), { target: { value: note } });
  fireEvent.click(screen.getByRole("checkbox", { name: "Send to Aiden" }));
  fireEvent.click(screen.getByRole("button", { name: "Save" }));
}

test("4a: C + click on a live app frame anchors the comment on the picked element, with the resolved source", async () => {
  const { saved, calls } = setup(
    { ...emptyDesignCanvas(), revision: 1, frames: [appFrame] },
    { "designCanvas:elementSource": resolvesInWeb },
  );
  await mount();
  const page = answeringWindow(await liveAppIframe(), pickedCard);
  await commentAt({ clientX: 140, clientY: 150 });
  await waitFor(() => assert.equal(saved()?.comments.length, 1), WAIT);
  const comment = saved()!.comments[0]!;
  assert.equal(comment.frameId, "a1");
  const pick = page.sent.find((command) => command.type === "pick-at")!;
  // The 1280-wide page shows 1000 wide: 1.28 page px to a screen px, on both axes.
  assert.deepEqual([pick.x, pick.y, pick.wide], [140 * 1.28, 150 * 1.28, false]);
  assert.deepEqual(
    {
      selector: comment.anchor?.selector,
      tag: comment.anchor?.tag,
      sourcePath: comment.anchor?.sourcePath,
      point: comment.anchor?.point,
    },
    {
      selector: priceCard.selector,
      tag: "section",
      sourcePath: "web/src/PriceCard.tsx:12",
      point: [140 * 1.28, 150 * 1.28],
    },
  );
  assert.deepEqual(calls.find((call) => call.channel === "designCanvas:elementSource")?.args, [
    "chat-1",
    { frameId: "a1", path: "src/PriceCard.tsx", line: 12 },
  ]);
  assert.ok(
    page.sent.some((command) => command.type === "highlight"),
    "the element is outlined while the box is open",
  );
});

test("4a: with the flag off, the Comment tool pins a comment to an app frame with no element anchor", async () => {
  const { saved } = setup({ ...emptyDesignCanvas(), revision: 1, frames: [appFrame] });
  await mount({ designLive: false });
  await commentAt({ clientX: 140, clientY: 150 });
  await waitFor(() => assert.equal(saved()?.comments.length, 1), WAIT);
  const comment = saved()!.comments[0]!;
  assert.equal(comment.frameId, "a1");
  assert.equal(comment.anchor, undefined, "a frame-level pin");
});

test("4a: ⌥ + click picks the parent on an app frame, as on a page", async () => {
  setup(
    { ...emptyDesignCanvas(), revision: 1, frames: [appFrame] },
    { "designCanvas:elementSource": resolvesInWeb },
  );
  await mount();
  const page = answeringWindow(await liveAppIframe(), pickedCard);
  await commentAt({ clientX: 140, clientY: 150, altKey: true });
  assert.equal(page.sent.find((command) => command.type === "pick-at")?.wide, true);
});

test("4a: a comment whose source doesn't resolve is saved on the element without one", async () => {
  const { saved } = setup(
    { ...emptyDesignCanvas(), revision: 1, frames: [appFrame] },
    { "designCanvas:elementSource": () => null },
  );
  await mount();
  answeringWindow(await liveAppIframe(), pickedCard);
  await commentAt({ clientX: 140, clientY: 150 });
  await waitFor(() => assert.equal(saved()?.comments.length, 1), WAIT);
  assert.equal(saved()!.comments[0]!.anchor?.selector, priceCard.selector);
  assert.equal(saved()!.comments[0]!.anchor?.sourcePath, undefined);
});

test("4a: leaving Comment before a slow pick answers opens no comment box", async () => {
  let finish: (() => void) | undefined;
  setup(
    { ...emptyDesignCanvas(), revision: 1, frames: [appFrame] },
    {
      "designCanvas:elementSource": (chatId, request) =>
        new Promise((resolve) => (finish = () => resolve(resolvesInWeb(chatId, request)))),
    },
  );
  await mount();
  answeringWindow(await liveAppIframe(), pickedCard);
  fireEvent.click(screen.getByRole("button", { name: "Comment" }));
  fireEvent.click(
    screen.getByRole("group", { name: "Pricing app" }).closest(".react-flow__node")!,
    { clientX: 140, clientY: 150 },
  );
  for (let i = 0; i < 20 && !finish; i += 1)
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 20));
    });
  assert.ok(finish, "the source is being named");
  // The person leaves Comment while the page's source is still being named.
  fireEvent.click(screen.getByRole("button", { name: "Comment" }));
  assert.equal(
    screen.getByRole("button", { name: "Comment" }).getAttribute("aria-pressed"),
    "false",
  );
  await act(async () => {
    finish!();
    await new Promise((resolve) => setTimeout(resolve, 50));
  });
  assert.equal(screen.queryByRole("dialog", { name: "New comment" }), null);
});

test("4a: a pick near the bottom of a tall app frame lands on the element under the pointer", async () => {
  setup(
    { ...emptyDesignCanvas(), revision: 1, frames: [appFrame] },
    { "designCanvas:elementSource": resolvesInWeb },
  );
  await mount();
  const iframe = await liveAppIframe();
  // A page 2000 px tall drawn at 0.5: the iframe is 1280 × 4000 CSS px, 640 × 1000 on screen.
  Object.defineProperty(iframe, "getBoundingClientRect", {
    configurable: true,
    value: () => ({
      x: 0,
      y: 36,
      left: 0,
      top: 36,
      width: 640,
      height: 1000,
      right: 640,
      bottom: 1036,
      toJSON: () => ({}),
    }),
  });
  const page = answeringWindow(iframe, pickedCard);
  await commentAt({ clientX: 100, clientY: 36 + 900 });
  const pick = page.sent.find((command) => command.type === "pick-at")!;
  assert.deepEqual([pick.x, pick.y], [200, 1800], "one factor, the width's, for both axes");
});

const anchoredOnApp = (id: string, selector: string, state: "open" | "sent" = "open") => ({
  id,
  pageId: "page-1",
  chatId: "chat-1",
  frameId: "a1",
  x: 10,
  y: 10,
  note: id,
  state,
  anchorState: "anchored" as const,
  createdAt: "2026-11-27T10:00:00.000Z",
  anchor: {
    commentId: id,
    selector,
    text: "",
    tag: "section",
    rect: { x: 0, y: 0, w: 100, h: 40 },
    point: [10, 10] as [number, number],
  },
});
const found = (selector: string) => ({
  byId: { selector, text: "", tag: "section", rect: { x: 0, y: 400, w: 100, h: 40 } },
  candidates: [],
});

test("4a: after hmr the comments are located again once settled; one found on the retry isn't marked lost, one still lost is", async () => {
  const doc: DesignCanvas = {
    ...emptyDesignCanvas(),
    revision: 1,
    frames: [appFrame],
    comments: [anchoredOnApp("c1", "#late"), anchoredOnApp("c2", "#gone")],
  };
  const { saved } = setup(doc);
  await mount();
  let locates = 0;
  const page = answeringWindow(await liveAppIframe(), (command) => {
    if (command.type !== "locate") return undefined;
    locates += 1;
    // Fast Refresh commits after Vite's afterUpdate: the first look finds neither.
    const results =
      locates === 1
        ? { c1: { candidates: [] }, c2: { candidates: [] } }
        : { c1: found("#late"), c2: { candidates: [] } };
    return { type: "anchors", requestId: command.requestId, results };
  });
  page.say({ type: "hmr" });
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 100));
  });
  assert.equal(locates, 0, "not before the page settles");
  await waitFor(() => assert.equal(locates, 1), { timeout: 3000 });
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 100));
  });
  const notFound = () =>
    screen
      .queryAllByRole("button", { name: /element not found/u })
      .map((pin) => pin.getAttribute("aria-label"));
  assert.deepEqual(notFound(), [], "nothing is marked lost on the first look");
  await waitFor(() => assert.equal(locates, 2), { timeout: 3000 });
  await waitFor(() => assert.equal(notFound().length, 1), WAIT);
  await waitFor(
    () =>
      assert.equal(saved()?.comments.find((comment) => comment.id === "c2")?.anchorState, "lost"),
    WAIT,
  );
  const c1 = saved()!.comments.find((comment) => comment.id === "c1")!;
  assert.equal(c1.anchorState, "anchored");
  assert.deepEqual(
    c1.anchor?.rect,
    { x: 0, y: 400, w: 100, h: 40 },
    "moved to where the page found it",
  );
});

test("4a: a ready app page is asked where its comments are, and a sent app-frame comment never resolves by itself", async () => {
  const doc: DesignCanvas = {
    ...emptyDesignCanvas(),
    revision: 1,
    frames: [appFrame],
    comments: [anchoredOnApp("c1", "#card", "sent")],
  };
  const { saved } = setup(doc);
  await mount();
  const page = answeringWindow(await liveAppIframe(), (command) =>
    command.type === "locate"
      ? { type: "anchors", requestId: command.requestId, results: { c1: found("#card") } }
      : undefined,
  );
  page.say({ type: "ready" });
  await waitFor(() => assert.equal(saved()?.comments[0]?.anchor?.rect?.y, 400), WAIT);
  page.say({ type: "ready" });
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 50));
  });
  assert.equal(page.sent.filter((command) => command.type === "locate").length, 2);
  assert.equal(saved()!.comments[0]!.state, "sent");
});

test("a v1 page message from an app frame's window is never taken as a workspace page's", async () => {
  const anchored = {
    commentId: "c1",
    selector: "h1",
    text: "Hero",
    tag: "h1",
    rect: { x: 0, y: 0, w: 100, h: 40 },
    point: [10, 10] as [number, number],
  };
  const doc: DesignCanvas = {
    ...emptyDesignCanvas(),
    revision: 1,
    frames: [appFrame, page],
    comments: [
      {
        id: "c1",
        pageId: "page-1",
        frameId: "f1",
        x: 10,
        y: 10,
        note: "Hero",
        state: "open",
        anchorState: "anchored",
        createdAt: "2026-11-27T10:00:00.000Z",
        anchor: anchored,
      },
    ],
  };
  setup(doc);
  await mount();
  const app = giveWindow(await liveAppIframe());
  const pageIframe = await waitFor(() => {
    const element = document.querySelector<HTMLIFrameElement>("iframe[data-frame-id]");
    assert.ok(element);
    return element;
  }, WAIT);
  const file = giveWindow(pageIframe);

  // A page that reports in is asked where its comments' elements are now.
  act(() =>
    window.dispatchEvent(
      new window.MessageEvent("message", {
        data: { type: "aiden-design:ready", docHeight: 800 },
        source: app.guest,
        origin: ORIGIN,
      }),
    ),
  );
  assert.deepEqual(app.posted, [], "the app page is not asked to locate anything");
  assert.deepEqual(file.posted, []);

  act(() =>
    window.dispatchEvent(
      new window.MessageEvent("message", {
        data: { type: "aiden-design:ready", docHeight: 800 },
        source: file.guest,
      }),
    ),
  );
  await waitFor(() =>
    assert.ok(
      file.posted.some((message) => (message as { type?: string }).type === "aiden-design:locate"),
      "the workspace page is (the control)",
    ),
  );
  assert.equal(
    app.posted.some((message) =>
      String((message as { type?: string }).type).startsWith("aiden-design:"),
    ),
    false,
  );
});

test("an app frame entered while presenting is left when the presentation steps on, and the canvas's click leaves it too", async () => {
  const note: DesignFrame = {
    id: "n1",
    kind: "note",
    title: "Sticky",
    x: 0,
    y: 600,
    w: 240,
    h: 160,
    text: "hi",
    pageId: "page-1",
    createdBy: "person",
  };
  setup({ ...emptyDesignCanvas(), revision: 1, frames: [appFrame, note] });
  const region = await mount();
  await liveAppIframe();
  fireEvent.click(screen.getByRole("button", { name: "Present this page" }));
  await screen.findByRole("toolbar", { name: "Presentation" });
  fireEvent.doubleClick(screen.getByRole("group", { name: "Pricing app" }));
  await waitFor(() => assert.equal(appIframe()?.hasAttribute("inert"), false), WAIT);
  region.focus();
  fireEvent.keyDown(region, { key: "ArrowRight", code: "ArrowRight" });
  await waitFor(() =>
    assert.ok(
      screen.getByRole("toolbar", { name: "Presentation" }).textContent?.includes("2 of 2"),
    ),
  );
  fireEvent.keyDown(region, { key: "ArrowLeft", code: "ArrowLeft" });
  await waitFor(() =>
    assert.ok(
      screen.getByRole("toolbar", { name: "Presentation" }).textContent?.includes("1 of 2"),
    ),
  );
  await liveAppIframe();
  assert.equal(
    appIframe()!.hasAttribute("inert"),
    true,
    "back on the slide, the app isn't entered",
  );

  fireEvent.doubleClick(screen.getByRole("group", { name: "Pricing app" }));
  await waitFor(() => assert.equal(appIframe()?.hasAttribute("inert"), false), WAIT);
  const pane = document.querySelector<HTMLElement>(".react-flow__pane");
  assert.ok(pane, "the canvas pane");
  fireEvent.click(pane);
  await waitFor(() => assert.equal(appIframe()?.hasAttribute("inert"), true), WAIT);
});

test("when the app restarts under an entered frame, the frame is left without taking focus from where the person is typing", async () => {
  setup({ ...emptyDesignCanvas(), revision: 1, frames: [appFrame] });
  await mount();
  const first = await liveAppIframe();
  fireEvent.doubleClick(screen.getByRole("group", { name: "Pricing app" }));
  await waitFor(() => assert.equal(appIframe()!.hasAttribute("inert"), false), WAIT);
  const composer = document.createElement("textarea");
  document.body.append(composer);
  try {
    composer.focus();
    const moved = {
      ...running,
      apps: running.apps.map((app) => ({
        ...app,
        origin: "http://127.0.0.1:5174",
        port: 5174,
        revision: 9,
      })),
    };
    act(() => emitBotTestNotification("designApp:status", moved));
    await waitFor(() => assert.equal(appIframe() !== null && appIframe() !== first, true), WAIT);
    await waitFor(() => assert.equal(appIframe()!.hasAttribute("inert"), true), WAIT);
    assert.equal(document.activeElement === composer, true, "the composer keeps focus");
  } finally {
    composer.remove();
  }
});

test("Enter or Space on a focused control in a selected frame is the control's, not the canvas's", async () => {
  setup({ ...emptyDesignCanvas(), revision: 1, frames: [appFrame] });
  await mount();
  await liveAppIframe();
  fireEvent.click(screen.getByRole("group", { name: "Pricing app" }));
  const control = screen.getByRole("button", { name: "Show Pricing app dark" });
  control.focus();
  for (const key of ["Enter", " "]) {
    const unhandled = fireEvent.keyDown(control, { key, code: key === " " ? "Space" : "Enter" });
    assert.equal(unhandled, true, `${JSON.stringify(key)} keeps its default (the button's press)`);
  }
  await act(async () => new Promise((resolve) => setTimeout(resolve, 20)));
  assert.equal(appIframe()!.hasAttribute("inert"), true, "the frame wasn't entered");
});

test("component card: C + click anchors comments with resolved source and HMR re-anchors them", async () => {
  const boardOrigin = "http://127.0.0.1:5179";
  const componentFrame: DesignFrame = {
    id: "comp-1",
    kind: "component",
    title: "Primary Button",
    x: 0,
    y: 0,
    w: 400,
    h: 336,
    appRoot: ".",
    componentFile: "src/Button.canvas.tsx",
    exportName: "Primary",
    viewport: { width: 400, height: 300 },
    scale: 1,
    pageId: "page-1",
    createdBy: "person",
  };
  const { saved, calls } = setup(
    { ...emptyDesignCanvas(), revision: 1, frames: [componentFrame] },
    {
      "designCanvas:appFrameMount": () => ({ origin: boardOrigin }),
      "designApp:boardStatus:get": () => ({
        workspaceId: "workspace-1",
        boards: [
          {
            workspaceId: "workspace-1",
            appRoot: ".",
            phase: "running",
            origin: boardOrigin,
            port: 5179,
            revision: 1,
          },
        ],
      }),
      "designCanvas:elementSource": resolvesInWeb,
    },
  );
  await mount();
  const iframe = await waitFor(() => {
    const el = document.querySelector<HTMLIFrameElement>('iframe[data-app-frame-id="comp-1"]');
    assert.ok(el && el.getAttribute("src")?.startsWith(boardOrigin));
    return el;
  }, WAIT);
  Object.defineProperty(iframe, "getBoundingClientRect", {
    configurable: true,
    value: () => ({
      x: 0,
      y: 0,
      left: 0,
      top: 0,
      width: 400,
      height: 300,
      right: 400,
      bottom: 300,
      toJSON: () => ({}),
    }),
  });
  let locates = 0;
  const page = answeringWindow(
    iframe,
    (command) => {
      if (command.type === "pick-at") return pickedCard(command);
      if (command.type === "locate") {
        locates += 1;
        const itemId = command.items?.[0]?.commentId;
        return itemId
          ? {
              type: "anchors",
              requestId: command.requestId,
              results: { [itemId]: found(priceCard.selector) },
            }
          : undefined;
      }
      return undefined;
    },
    boardOrigin,
  );
  // Component card sends ready, then we comment on an element inside it.
  page.say({ type: "ready" });
  fireEvent.click(screen.getByRole("button", { name: "Comment" }));
  fireEvent.click(
    screen.getByRole("group", { name: "Primary Button" }).closest(".react-flow__node")!,
    { clientX: 120, clientY: 80 },
  );
  await screen.findByRole("dialog", { name: "New comment" }, WAIT);
  fireEvent.change(screen.getByRole("textbox", { name: "Comment" }), {
    target: { value: "Tighten padding" },
  });
  fireEvent.click(screen.getByRole("button", { name: "Save" }));
  await waitFor(() => assert.equal(saved()?.comments.length, 1), WAIT);
  const comment = saved()!.comments[0]!;
  assert.equal(comment.frameId, "comp-1");
  assert.equal(comment.anchor?.selector, priceCard.selector);
  assert.equal(comment.anchor?.sourcePath, "web/src/PriceCard.tsx:12");
  assert.deepEqual(calls.find((call) => call.channel === "designCanvas:elementSource")?.args, [
    "chat-1",
    { frameId: "comp-1", path: "src/PriceCard.tsx", line: 12 },
  ]);

  // Trigger an HMR update on the component card and verify locate runs after settle.
  const locatesBefore = locates;
  page.say({ type: "hmr" });
  await waitFor(
    () => assert.ok(locates > locatesBefore, "HMR re-anchors component card comments"),
    WAIT,
  );
  assert.ok(page.sent.some((command) => command.type === "locate"));
});
