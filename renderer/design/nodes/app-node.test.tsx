// A live app frame on the canvas (design mode v2 Phase 3a, D16, S75): the
// iframe's security contract, mounting through main, the states over the last
// picture, main's notices, the page's untrusted bridge, and the focus guard
// that keeps a page's focus() loop from taking keys out of Aiden.

// Installs happy-dom and the fake IPC bridge; must stay the first import.
import {
  emitBotTestNotification,
  installBotTestIpc,
  type BotTestIpcCall,
} from "../../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { ReactFlowProvider, type NodeProps } from "@xyflow/react";
import { Toaster } from "../../components/ui";
import { AppCapabilitiesProvider, DISABLED_APP_CAPABILITIES } from "../../lib/app-capabilities";
import { parseAppFrameName } from "../../shared/design-canvas/app-frame";
import type { DesignFrame } from "../../shared/design-canvas/schema";
import type { DesignAppsSnapshot, DesignAppStatus } from "../../shared/design-app";
import { resetDesignAppChipForTests } from "../design-app-chip";
import { designFrameSnapshots } from "../frame-snapshots";
import type { DesignNode } from "../canvas-adapter-core";
import { AppFrame, AppNode, type AppFrameProps, APP_FRAME_CAPTURE_SETTLE_MS } from "./app-node";
import { DesignNodeContext, type DesignNodeContextValue } from "./design-node-context";
import { FrameActions } from "./frame-actions";

const ORIGIN = "http://127.0.0.1:5173";
const restoreRect = window.HTMLElement.prototype.getBoundingClientRect;

afterEach(() => {
  cleanup();
  window.HTMLElement.prototype.getBoundingClientRect = restoreRect;
});

function appFrame(overrides: Partial<DesignFrame> = {}): DesignFrame {
  return {
    id: `app-${Math.random().toString(36).slice(2)}`,
    kind: "app",
    title: "Pricing",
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
    ...overrides,
  } as DesignFrame;
}

function app(overrides: Partial<DesignAppStatus> = {}): DesignAppStatus {
  return {
    workspaceId: "ws-1",
    appRoot: ".",
    source: "started",
    frameworkLabel: "Vite",
    phase: "running",
    since: 1,
    origin: ORIGIN,
    port: 5173,
    revision: 3,
    ...overrides,
  };
}

function snapshotOf(...apps: DesignAppStatus[]): DesignAppsSnapshot {
  return { workspaceId: "ws-1", target: "single", apps, candidates: [], chosen: [] };
}

type MountRequest = { frameId: string; mountToken: string };

function setup(
  options: {
    apps?: DesignAppStatus[];
    mount?: (request: MountRequest) => unknown;
    extra?: Record<string, (...args: unknown[]) => unknown>;
  } = {},
): { calls: BotTestIpcCall[]; mounts: () => MountRequest[] } {
  resetDesignAppChipForTests();
  const calls = installBotTestIpc({
    "designApp:status:get": () => snapshotOf(...(options.apps ?? [app()])),
    "designCanvas:appFrameMount": (_chatId, request) =>
      (options.mount ?? (() => ({ origin: ORIGIN })))(request as MountRequest),
    "designCanvas:capture": () => ({ dataUrl: "data:image/png;base64,NEW" }),
    ...options.extra,
  });
  const mounts = () =>
    calls
      .filter((call) => call.channel === "designCanvas:appFrameMount")
      .map((call) => call.args[1] as MountRequest);
  return { calls, mounts };
}

const noop = () => undefined;

function Harness(
  props: Partial<AppFrameProps> & { frame: DesignFrame; designLive?: boolean; composer?: boolean },
) {
  const { designLive = true, composer = false, ...rest } = props;
  return (
    <AppCapabilitiesProvider
      capabilities={{ ...DISABLED_APP_CAPABILITIES, designMode: true, designLive }}
    >
      {composer ? <textarea aria-label="Composer" /> : null}
      <AppFrame
        chatId="chat-1"
        live
        entered={false}
        onEnter={noop}
        onLeave={noop}
        onOpenInBrowser={noop}
        {...rest}
      />
      <Toaster />
    </AppCapabilitiesProvider>
  );
}

const iframes = () => Array.from(document.querySelectorAll("iframe"));
const tokens = (value: string | null, separator: RegExp) =>
  new Set(
    (value ?? "")
      .split(separator)
      .map((token) => token.trim())
      .filter(Boolean),
  );

/** happy-dom loads no pages, so each iframe gets a stand-in window to post from and to. */
function giveWindow(iframe: HTMLIFrameElement) {
  const posted: Array<{ data: unknown; origin: string }> = [];
  const guest = {
    postMessage: (data: unknown, origin: string) => posted.push({ data, origin }),
  } as unknown as Window;
  Object.defineProperty(iframe, "contentWindow", { configurable: true, get: () => guest });
  return { guest, posted };
}

function post(source: unknown, data: unknown, origin = ORIGIN) {
  act(() => {
    window.dispatchEvent(
      new window.MessageEvent("message", { data, source: source as Window, origin }),
    );
  });
}

async function liveIframe(): Promise<HTMLIFrameElement> {
  await waitFor(() => assert.equal(iframes().length, 1));
  return iframes()[0]!;
}

/**
 * The iframe at the moment it enters the DOM: a mutation observer's callback
 * runs right after React's commit, before any passive effect has.
 */
async function iframeAsInserted(): Promise<HTMLIFrameElement> {
  if (iframes().length > 0) return iframes()[0]!;
  return new Promise((resolve) => {
    const observer = new MutationObserver(() => {
      const iframe = iframes()[0];
      if (!iframe) return;
      observer.disconnect();
      resolve(iframe);
    });
    observer.observe(document.body, { childList: true, subtree: true });
  });
}

function notify(event: Record<string, unknown>) {
  act(() => emitBotTestNotification("designCanvas:appFrame", event));
}

/**
 * Chromium lets a page's own focus() pull focus into an inert iframe (probe
 * 8). happy-dom honours `inert`, so the stand-in for the page's call lifts it
 * for the moment of the call.
 */
function pageTakesFocus(iframe: HTMLIFrameElement) {
  const inert = iframe.hasAttribute("inert");
  iframe.removeAttribute("inert");
  iframe.focus();
  if (inert) iframe.setAttribute("inert", "");
}

async function settleFocus() {
  await act(async () => {
    await Promise.resolve();
    await Promise.resolve();
  });
}

// ── The iframe's contract ──

test("a live app frame frames main's origin plus the route, sandboxed without modals, popups, downloads or top navigation", async () => {
  const frame = appFrame();
  const { mounts } = setup();
  render(<Harness frame={frame} />);
  const iframe = await liveIframe();

  assert.deepEqual(
    tokens(iframe.getAttribute("sandbox"), /\s+/u),
    new Set(["allow-scripts", "allow-same-origin", "allow-forms"]),
  );
  const allow = tokens(iframe.getAttribute("allow"), /;/u);
  for (const feature of [
    "camera",
    "microphone",
    "geolocation",
    "display-capture",
    "clipboard-read",
    "clipboard-write",
    "picture-in-picture",
    "fullscreen",
    "usb",
    "hid",
    "serial",
    "bluetooth",
    "payment",
    "autoplay",
  ]) {
    assert.ok(allow.has(`${feature} 'none'`), `${feature} is denied`);
  }
  assert.equal(
    [...allow].every((entry) => entry.endsWith("'none'")),
    true,
    "the allow list grants nothing",
  );
  assert.equal(iframe.getAttribute("referrerpolicy"), "no-referrer");
  assert.equal(iframe.getAttribute("src"), `${ORIGIN}/pricing`);
  assert.equal(iframe.getAttribute("data-app-frame-id"), frame.id);
  assert.equal(
    iframe.hasAttribute("data-frame-id"),
    false,
    "v1's comment listener never matches an app iframe",
  );
  const name = parseAppFrameName(iframe.getAttribute("name") ?? "");
  assert.deepEqual(name, { frameId: frame.id, mountToken: mounts()[0]!.mountToken });
});

test("no iframe exists until main answers the mount, which names the frame and a fresh token, never a URL", async () => {
  let answer: (value: unknown) => void = noop;
  const frame = appFrame();
  const { calls, mounts } = setup({ mount: () => new Promise((resolve) => (answer = resolve)) });
  render(<Harness frame={frame} />);
  await waitFor(() => assert.equal(mounts().length, 1));
  assert.equal(iframes().length, 0, "nothing is framed before main records the placement");
  const call = calls.find((entry) => entry.channel === "designCanvas:appFrameMount")!;
  assert.equal(call.args[0], "chat-1");
  assert.deepEqual(Object.keys(call.args[1] as object).sort(), ["frameId", "mountToken"]);
  assert.equal((call.args[1] as MountRequest).frameId, frame.id);
  act(() => answer({ origin: ORIGIN }));
  await liveIframe();
});

test("3c: a frame the canvas hasn't saved yet (one an undo brought back) is saved before main is asked to mount it", async () => {
  // Main finds the frame on the saved canvas, so it can't mount one that isn't saved.
  let saved = false;
  let finishSave: () => void = noop;
  const { mounts } = setup({
    mount: () => (saved ? { origin: ORIGIN } : { error: "unavailable" }),
  });
  const beforeMount = () =>
    new Promise<void>((resolve) => {
      finishSave = () => {
        saved = true;
        resolve();
      };
    });
  render(<Harness frame={appFrame()} beforeMount={beforeMount} />);
  await settleFocus();
  assert.equal(mounts().length, 0, "main isn't asked while the save is pending");
  act(() => finishSave());
  await liveIframe();
  assert.equal(mounts().length, 1);
  assert.equal(screen.queryByText("This frame can't show the app."), null);
});

test("an IPv6 origin isn't framed: the frame asks to restart the app on 127.0.0.1", async () => {
  setup({
    apps: [app({ origin: "http://[::1]:5173" })],
    mount: () => ({ origin: "http://[::1]:5173" }),
  });
  render(<Harness frame={appFrame()} />);
  assert.ok(await screen.findByText(/This app runs on IPv6 localhost/u));
  assert.equal(iframes().length, 0);
});

test("a restart on another port mounts again with a new token and a new iframe", async () => {
  const { mounts } = setup();
  render(<Harness frame={appFrame()} />);
  const first = await liveIframe();
  act(() =>
    emitBotTestNotification(
      "designApp:status",
      snapshotOf(app({ origin: "http://127.0.0.1:5174", port: 5174, revision: 9 })),
    ),
  );
  await waitFor(() => assert.equal(mounts().length, 2));
  assert.notEqual(mounts()[1]!.mountToken, mounts()[0]!.mountToken);
  // The answer for the new mount is what main says now.
  await waitFor(() => assert.equal(iframes()[0] !== first, true, "a new iframe element"));
});

// ── Inert and the focus guard (S75) ──

test("the iframe is inert until entered, and an Esc from its own page leaves; one from another window doesn't", async () => {
  let left = 0;
  const frame = appFrame();
  setup();
  const { rerender } = render(<Harness frame={frame} onLeave={() => (left += 1)} />);
  const iframe = await liveIframe();
  assert.equal(iframe.hasAttribute("inert"), true);

  rerender(<Harness frame={frame} entered onLeave={() => (left += 1)} />);
  assert.equal(iframes()[0]!.hasAttribute("inert"), false);
  const { guest } = giveWindow(iframes()[0]!);
  post({ postMessage: noop }, { type: "aiden-app:escape" });
  assert.equal(left, 0, "another window's Esc changes nothing");
  post(guest, { type: "aiden-app:escape" });
  assert.equal(left, 1);

  rerender(<Harness frame={frame} entered={false} onLeave={() => (left += 1)} />);
  assert.equal(iframes()[0]!.hasAttribute("inert"), true, "leaving makes it inert again");
});

test("a page that pulls focus into a not-entered app frame gives it straight back to the composer", async () => {
  setup();
  render(<Harness frame={appFrame()} composer />);
  const iframe = await liveIframe();
  const composer = screen.getByRole("textbox", { name: "Composer" });
  composer.focus();
  for (let attempt = 0; attempt < 5; attempt += 1) {
    pageTakesFocus(iframe);
    await settleFocus();
    assert.equal(
      document.activeElement === composer,
      true,
      `attempt ${attempt + 1}: the composer keeps focus`,
    );
  }
});

test("in Chromium's order (the composer's focusout on the body, then the window's blur on the iframe) the composer gets focus back", async () => {
  setup();
  render(<Harness frame={appFrame()} composer />);
  const iframe = await liveIframe();
  const composer = screen.getByRole("textbox", { name: "Composer" });
  for (let attempt = 0; attempt < 3; attempt += 1) {
    composer.focus();
    // A cross-process frame's focus(): the composer loses focus to nothing first…
    composer.blur();
    await settleFocus();
    // …and the iframe becomes the active element only as the window blurs.
    pageTakesFocus(iframe);
    window.dispatchEvent(new window.FocusEvent("blur"));
    await settleFocus();
    assert.equal(
      document.activeElement === composer,
      true,
      `attempt ${attempt + 1}: the composer has focus back`,
    );
  }
});

test("the guard is up from the commit that puts the iframe in: a page that takes focus as its frame appears is answered", async () => {
  setup();
  render(<Harness frame={appFrame()} composer />);
  const iframe = await iframeAsInserted();
  const composer = screen.getByRole("textbox", { name: "Composer" });
  composer.focus();
  composer.blur();
  pageTakesFocus(iframe);
  window.dispatchEvent(new window.FocusEvent("blur"));
  await settleFocus();
  assert.equal(document.activeElement === composer, true, "the composer has focus back");
});

test("a window blur long after the composer lost focus doesn't send focus back to it", async () => {
  setup();
  render(<Harness frame={appFrame()} composer />);
  const iframe = await liveIframe();
  const composer = screen.getByRole("textbox", { name: "Composer" });
  composer.focus();
  composer.blur();
  await new Promise((resolve) => setTimeout(resolve, 300));
  pageTakesFocus(iframe);
  window.dispatchEvent(new window.FocusEvent("blur"));
  await settleFocus();
  assert.equal(
    document.activeElement === document.body,
    true,
    "the iframe is blurred; the composer the person left stays left",
  );
});

test("with nothing of Aiden's focused, a page that takes focus is blurred back to the body", async () => {
  setup();
  render(<Harness frame={appFrame()} />);
  const iframe = await liveIframe();
  (document.activeElement as HTMLElement | null)?.blur();
  pageTakesFocus(iframe);
  // Chromium tells the parent window it lost focus to the child frame.
  window.dispatchEvent(new window.FocusEvent("blur"));
  await settleFocus();
  assert.equal(document.activeElement === document.body, true, "focus is back on the body");
});

test("an entered app frame keeps the focus the person gave it", async () => {
  const frame = appFrame();
  setup();
  const { rerender } = render(<Harness frame={frame} composer />);
  await liveIframe();
  rerender(<Harness frame={frame} composer entered />);
  const iframe = iframes()[0]!;
  screen.getByRole("textbox", { name: "Composer" }).focus();
  iframe.focus();
  await settleFocus();
  assert.equal(document.activeElement === iframe, true, "the entered frame keeps focus");
});

test("the focus guard goes away with the last app frame", async () => {
  setup();
  const first = appFrame();
  const second = appFrame();
  const { rerender, unmount } = render(
    <>
      <Harness frame={first} composer />
      <Harness frame={second} />
    </>,
  );
  await waitFor(() => assert.equal(iframes().length, 2));
  // One of two frames goes: the guard stays for the other.
  rerender(<Harness frame={first} composer />);
  const composer = screen.getByRole("textbox", { name: "Composer" });
  composer.focus();
  pageTakesFocus(iframes()[0]!);
  await settleFocus();
  assert.equal(
    document.activeElement === composer,
    true,
    "still guarded while a frame is on the canvas",
  );

  unmount();
  // A bare app iframe after the last frame left: nothing moves focus back any more.
  const field = document.body.appendChild(document.createElement("textarea"));
  const stray = document.body.appendChild(document.createElement("iframe"));
  stray.setAttribute("data-app-frame-id", "gone");
  field.focus();
  stray.focus();
  await settleFocus();
  assert.equal(document.activeElement === stray, true, "nothing moves focus back any more");
  field.remove();
  stray.remove();
});

// ── States over the last picture (D16, S77) ──

test("each phase shows its sentence over the last picture, with only the button that phase offers", async () => {
  const cases: Array<{
    status: DesignAppStatus;
    text: string | RegExp;
    button?: string;
    buttons?: string[];
  }> = [
    {
      status: app({ phase: "stopped", origin: undefined, port: undefined }),
      text: "Not running",
      button: "Start app",
    },
    {
      status: app({ phase: "consent", origin: undefined }),
      text: "Waiting for you to allow the app to run",
    },
    { status: app({ phase: "installing", origin: undefined }), text: "Starting…" },
    { status: app({ phase: "starting", origin: undefined }), text: "Starting…" },
    // 4b (S158): a crash is the server card, with its actions.
    {
      status: app({ phase: "crashed", origin: undefined, exitCode: 1 }),
      text: "The app's dev server stopped (exit code 1).",
      buttons: ["Fix with Aiden", "Copy", "Retry"],
    },
    {
      status: app({ phase: "stopped", origin: undefined, problem: { problem: "exposed" } }),
      text: /listened beyond this computer/u,
    },
    {
      status: app({
        phase: "stopped",
        origin: undefined,
        source: "attached",
        url: "http://127.0.0.1:4321",
      }),
      text: "Not connected",
      button: "Connect",
    },
  ];
  for (const { status, text, button, buttons: offered } of cases) {
    const frame = appFrame();
    designFrameSnapshots.set(frame.id, 0, "data:image/png;base64,SNAP");
    const { mounts } = setup({ apps: [status] });
    const { unmount } = render(<Harness frame={frame} />);
    assert.ok(await screen.findByText(text), `${status.phase}: ${String(text)}`);
    assert.equal(
      document.querySelector("img")?.getAttribute("src"),
      "data:image/png;base64,SNAP",
      "over the last picture",
    );
    const buttons = screen.queryAllByRole("button").map((entry) => entry.textContent);
    assert.deepEqual(
      buttons,
      offered ?? (button ? [button] : []),
      `${status.phase} offers ${button ?? "nothing"}`,
    );
    assert.equal(mounts().length, 0, "nothing mounts while the app isn't running");
    assert.equal(iframes().length, 0);
    unmount();
  }
});

test("Start app and Retry ask main for this frame's app root, and show Starting… at once", async () => {
  const frame = appFrame({ appRoot: "apps/web" });
  const stopped = app({ appRoot: "apps/web", phase: "stopped", origin: undefined });
  let release: (value: unknown) => void = noop;
  const { calls } = setup({
    apps: [stopped],
    extra: { "designApp:start": () => new Promise((resolve) => (release = resolve)) },
  });
  const { unmount } = render(<Harness frame={frame} />);
  fireEvent.click(await screen.findByRole("button", { name: "Start app" }));
  assert.ok(
    screen.getByText("Starting…"),
    "the instant rule: the frame changes before main answers",
  );
  assert.deepEqual(calls.find((call) => call.channel === "designApp:start")?.args, [
    "chat-1",
    "apps/web",
  ]);
  act(() => release({ ...stopped, phase: "starting", revision: 4 }));
  unmount();

  const crashed = app({ phase: "crashed", origin: undefined });
  const retry = setup({
    apps: [crashed],
    extra: { "designApp:retry": () => ({ ...crashed, phase: "starting", revision: 4 }) },
  });
  render(<Harness frame={appFrame()} />);
  fireEvent.click(await screen.findByRole("button", { name: "Retry" }));
  await waitFor(() =>
    assert.deepEqual(retry.calls.find((call) => call.channel === "designApp:retry")?.args, [
      "chat-1",
      ".",
    ]),
  );
});

test("too many live frames is a label over the picture, with no button and no iframe", async () => {
  setup({ mount: () => ({ error: "too-many-frames" }) });
  render(<Harness frame={appFrame()} />);
  assert.ok(await screen.findByText("Too many live frames"));
  assert.equal(screen.queryAllByRole("button").length, 0);
  assert.equal(iframes().length, 0);
});

test("a running app keeps the last picture showing until its page has loaded", async () => {
  const frame = appFrame();
  designFrameSnapshots.set(frame.id, 0, "data:image/png;base64,SNAP");
  setup();
  render(<Harness frame={frame} />);
  const iframe = await liveIframe();
  assert.equal(document.querySelector("img")?.getAttribute("src"), "data:image/png;base64,SNAP");
  fireEvent.load(iframe);
  assert.equal(
    document.querySelector("img"),
    null,
    "the page replaces the picture once it has loaded",
  );
});

test("with live apps off, an app frame says so over its last picture and never mounts", async () => {
  const frame = appFrame();
  designFrameSnapshots.set(frame.id, 0, "data:image/png;base64,SNAP");
  const { mounts } = setup();
  render(<Harness frame={frame} designLive={false} />);
  assert.ok(screen.getByText("Live apps are off"));
  assert.equal(document.querySelector("img")?.getAttribute("src"), "data:image/png;base64,SNAP");
  await act(async () => new Promise((resolve) => setTimeout(resolve, 20)));
  assert.equal(mounts().length, 0);
  assert.equal(iframes().length, 0);
});

test("a frame outside the six live ones shows its picture and doesn't mount", async () => {
  const { mounts } = setup();
  render(<Harness frame={appFrame()} live={false} />);
  await act(async () => new Promise((resolve) => setTimeout(resolve, 20)));
  assert.equal(mounts().length, 0);
  assert.equal(iframes().length, 0);
  assert.ok(screen.getByRole("img", { name: "Pricing" }), "the skeleton names the frame");
});

test("a frame whose app root isn't in the workspace says so", async () => {
  setup({ apps: [app({ appRoot: "apps/other" })] });
  render(<Harness frame={appFrame()} />);
  assert.ok(await screen.findByText("This app isn't in this workspace"));
  assert.equal(iframes().length, 0);
});

// ── Main's notices ──

test("the blocked label counts main's totals for this mount only and lists the hosts escaped", async () => {
  const frame = appFrame();
  const { mounts } = setup();
  render(<Harness frame={frame} />);
  await liveIframe();
  const mountToken = mounts()[0]!.mountToken;
  notify({ kind: "blocked", frameId: frame.id, mountToken, count: 1, hosts: ["example.com"] });
  notify({
    kind: "blocked",
    frameId: frame.id,
    mountToken,
    count: 3,
    hosts: ["example.com", "evil‮test"],
  });
  notify({
    kind: "blocked",
    frameId: frame.id,
    mountToken: "x".repeat(32),
    count: 50,
    hosts: ["other.test"],
  });
  const label = await screen.findByRole("button", { name: "3 blocked" });
  fireEvent.click(label);
  const list = await screen.findByRole("list", { name: "Blocked hosts" });
  assert.deepEqual(
    within(list)
      .getAllByRole("listitem")
      .map((item) => item.textContent),
    ["example.com", "evil\\u{202E}test"],
  );
  assert.ok(screen.getByText("Design mode only lets apps reach localhost for now."));
});

test("a full host list says others may be missing, and suppressed dialogs are listed by kind", async () => {
  const frame = appFrame();
  const { mounts } = setup();
  render(<Harness frame={frame} />);
  await liveIframe();
  const mountToken = mounts()[0]!.mountToken;
  const hosts = Array.from({ length: 20 }, (_, index) => `host-${index}.test`);
  notify({ kind: "blocked", frameId: frame.id, mountToken, count: 40, hosts });
  notify({ kind: "dialog-suppressed", frameId: frame.id, mountToken, dialog: "alert" });
  notify({ kind: "dialog-suppressed", frameId: frame.id, mountToken, dialog: "print" });
  fireEvent.click(await screen.findByRole("button", { name: "40 blocked" }));
  assert.ok(await screen.findByText("Other hosts may not be listed."));
  assert.ok(screen.getByText("Dialogs are turned off on the canvas: alert, print"));
});

test("refused links within a second make one toast with the latest, and Open in browser opens it", async () => {
  const frame = appFrame();
  const opened: string[] = [];
  const { mounts } = setup();
  render(<Harness frame={frame} onOpenInBrowser={(url) => opened.push(url)} />);
  await liveIframe();
  const mountToken = mounts()[0]!.mountToken;
  notify({
    kind: "navigation-refused",
    frameId: frame.id,
    mountToken,
    url: "https://first.example/",
  });
  for (let index = 2; index <= 5; index += 1) {
    notify({
      kind: "navigation-refused",
      frameId: frame.id,
      mountToken,
      url: `https://site-${index}.example/`,
    });
  }
  await waitFor(() => assert.ok(screen.getByText("site-5.example is outside the app")), {
    timeout: 2500,
  });
  assert.equal(screen.queryAllByText(/is outside the app/u).length, 1, "one toast");
  fireEvent.click(screen.getByRole("button", { name: "Open in browser" }));
  assert.deepEqual(opened, ["https://site-5.example/"]);
});

/** A clock the test moves by hand (the frame's restore bound is monotonic time). */
function manualClock(start = 1_000) {
  let at = start;
  return { now: () => at, advance: (ms: number) => (at += ms) };
}

test("when main says the frame landed on a blocked page, it goes back to the page's last in-app path", async () => {
  const frame = appFrame();
  const { mounts } = setup();
  render(<Harness frame={frame} entered />);
  const iframe = await liveIframe();
  const start = iframe.getAttribute("src");
  const mountToken = mounts()[0]!.mountToken;
  // Before the page reports a path, it goes back to the frame's route.
  notify({ kind: "navigation-restore", frameId: frame.id, mountToken });
  assert.equal(iframes()[0]!.src, start);
  const { guest } = giveWindow(iframes()[0]!);
  post(guest, { type: "aiden-app:route", path: "/pricing/annual" });
  notify({ kind: "navigation-restore", frameId: frame.id, mountToken: "z".repeat(16) });
  assert.equal(iframes()[0]!.src, start, "another mount's notice changes nothing");
  notify({ kind: "navigation-restore", frameId: frame.id, mountToken });
  assert.equal(iframes()[0]!.src, `${new URL(start!).origin}/pricing/annual`);
});

test("a frame nobody has entered is put back once; its next way out stops it, however long after, until Reload", async () => {
  const clock = manualClock();
  const frame = appFrame();
  const { mounts } = setup();
  render(<Harness frame={frame} now={clock.now} />);
  const iframe = await liveIframe();
  const origin = new URL(iframe.getAttribute("src")!).origin;
  const restore = () =>
    notify({ kind: "navigation-restore", frameId: frame.id, mountToken: mounts()[0]!.mountToken });

  restore();
  assert.equal(iframes()[0]!.src, `${origin}/pricing`);
  iframes()[0]!.src = `${origin}/untouched`;
  clock.advance(60_000);
  restore();
  assert.equal(
    iframes()[0]!.src,
    `${origin}/untouched`,
    "an inert frame can't be clicked: a second way out is the page's own",
  );
  assert.ok(screen.getByText("This page leads outside the app."));

  fireEvent.click(screen.getByRole("button", { name: "Reload" }));
  assert.equal(iframes()[0]!.src, `${origin}/pricing`);
  assert.equal(screen.queryByText("This page leads outside the app.")?.textContent ?? null, null);
  restore();
  assert.equal(
    screen.queryByText("This page leads outside the app.")?.textContent ?? null,
    null,
    "Reload gives the frame its restore back",
  );
  restore();
  assert.ok(screen.getByText("This page leads outside the app."));
});

test("an entered frame gets three restores; after a path, the next goes to the route whatever the page says; a fourth leaves the frame and stops", async () => {
  const clock = manualClock();
  let left = 0;
  let entered = 0;
  const frame = appFrame();
  const { mounts } = setup();
  const props = {
    frame,
    now: clock.now,
    onLeave: () => (left += 1),
    onEnter: () => (entered += 1),
  };
  const { rerender } = render(<Harness {...props} />);
  const iframe = await liveIframe();
  rerender(<Harness {...props} entered />);
  assert.equal(iframes()[0]!.hasAttribute("inert"), false);
  const origin = new URL(iframe.getAttribute("src")!).origin;
  const { guest } = giveWindow(iframe);
  const restore = () =>
    notify({ kind: "navigation-restore", frameId: frame.id, mountToken: mounts()[0]!.mountToken });
  post(guest, { type: "aiden-app:route", path: "/sso" });

  restore();
  assert.equal(iframes()[0]!.src, `${origin}/sso`, "first, the page it was on");
  // The page says it came up at /sso before leading out again: that changes nothing.
  post(guest, { type: "aiden-app:ready" });
  post(guest, { type: "aiden-app:route", path: "/sso" });
  clock.advance(2_000);
  restore();
  assert.equal(iframes()[0]!.src, `${origin}/pricing`, "then the frame's route");
  clock.advance(2_000);
  restore();
  assert.equal(iframes()[0]!.src, `${origin}/pricing`);
  assert.equal(left, 0);
  iframes()[0]!.src = `${origin}/untouched`;
  clock.advance(2_000);
  restore();
  assert.equal(iframes()[0]!.src, `${origin}/untouched`, "no fourth reload");
  assert.ok(screen.getByText("This page leads outside the app."));
  await waitFor(() => assert.ok(left >= 1, "the frame is left"));
  assert.equal(iframes()[0]!.hasAttribute("inert"), true, "and goes inert behind the card");
  fireEvent.doubleClick(screen.getByText("This page leads outside the app."));
  assert.equal(entered, 0, "a stuck frame can't be entered");
});

test("an entered frame that stays up a while between ways out gets its restores back", async () => {
  const clock = manualClock();
  const frame = appFrame();
  const { mounts } = setup();
  render(<Harness frame={frame} entered now={clock.now} />);
  const iframe = await liveIframe();
  const origin = new URL(iframe.getAttribute("src")!).origin;
  for (let index = 0; index < 6; index += 1) {
    iframes()[0]!.src = `${origin}/elsewhere`;
    clock.advance(20_000);
    notify({ kind: "navigation-restore", frameId: frame.id, mountToken: mounts()[0]!.mountToken });
    assert.equal(iframes()[0]!.src, `${origin}/pricing`, `restore ${index + 1}`);
  }
  assert.equal(screen.queryByText("This page leads outside the app.")?.textContent ?? null, null);
});

test("Reload clears the stuck state at once: a way out in the same moment is put back", async () => {
  const clock = manualClock();
  const frame = appFrame();
  const { mounts } = setup();
  render(<Harness frame={frame} now={clock.now} />);
  const iframe = await liveIframe();
  const origin = new URL(iframe.getAttribute("src")!).origin;
  const restoreEvent = {
    kind: "navigation-restore",
    frameId: frame.id,
    mountToken: mounts()[0]!.mountToken,
  };
  notify(restoreEvent);
  notify(restoreEvent);
  const reload = screen.getByRole("button", { name: "Reload" });
  act(() => {
    reload.click();
    iframes()[0]!.src = `${origin}/untouched`;
    emitBotTestNotification("designCanvas:appFrame", restoreEvent);
  });
  assert.equal(iframes()[0]!.src, `${origin}/pricing`);
});

test("3b: a route change drops the old route's path, error and stuck state, and frames the new route", async () => {
  const clock = manualClock();
  const frame = appFrame();
  const { mounts } = setup();
  const { rerender } = render(<Harness frame={frame} now={clock.now} />);
  const iframe = await liveIframe();
  const origin = new URL(iframe.getAttribute("src")!).origin;
  const { guest } = giveWindow(iframe);
  post(guest, { type: "aiden-app:route", path: "/pricing?tab=2" });
  post(guest, { type: "aiden-app:error", kind: "error", message: "Boom" });
  assert.ok(screen.getByText("/pricing?tab=2"));
  const restore = () =>
    notify({ kind: "navigation-restore", frameId: frame.id, mountToken: mounts()[0]!.mountToken });
  restore();
  restore();
  assert.ok(screen.getByText("This page leads outside the app."));

  rerender(<Harness frame={{ ...frame, route: "/about", title: "/about" }} now={clock.now} />);
  assert.equal(screen.queryByText("/pricing?tab=2"), null, "the old path chip is gone");
  assert.equal(
    screen.queryByRole("button", { name: "Error" }),
    null,
    "the old error label is gone",
  );
  assert.equal(
    screen.queryByText("This page leads outside the app."),
    null,
    "the frame isn't stuck on the new route",
  );
  assert.equal(iframes()[0]!.src, `${origin}/about`);
  restore();
  assert.equal(iframes()[0]!.src, `${origin}/about`, "the new route has its own restore");
  assert.equal(screen.queryByText("This page leads outside the app."), null);
});

// ── The page's bridge: untrusted and bounded ──

test("a page's first message is heard from the moment its frame is in the page", async () => {
  // The commit that inserts the iframe, before any passive effect: the frame already listens to its page.
  setup();
  render(<Harness frame={appFrame()} />);
  const { guest } = giveWindow(await iframeAsInserted());
  post(guest, { type: "aiden-app:route", path: "/pricing?tab=2" });
  assert.ok(screen.getByText("/pricing?tab=2"));
});

test("the in-app path comes only from this frame's own page, and an error label opens the escaped message", async () => {
  setup();
  render(<Harness frame={appFrame()} />);
  const { guest } = giveWindow(await liveIframe());
  post({ postMessage: noop }, { type: "aiden-app:route", path: "/elsewhere" });
  assert.equal(screen.queryByText("/elsewhere"), null);
  post(guest, { type: "aiden-app:route", path: "/elsewhere" }, "http://127.0.0.1:9999");
  assert.equal(screen.queryByText("/elsewhere"), null, "a message from another origin is dropped");
  post(guest, { type: "aiden-app:route", path: "/pricing/annual" });
  assert.ok(screen.getByText("/pricing/annual"));

  post(guest, { type: "aiden-app:error", kind: "error", message: "Boom ‮ here" });
  // 4b (S158): the error card shows the escaped message; the parser drops the bidi override and squashes the space.
  const card = screen.getByRole("group", { name: "Error in this page" });
  assert.ok(within(card).getByText("Boom here"));
  fireEvent.click(within(card).getByRole("button", { name: "Show page" }));
  assert.equal(screen.queryByRole("group", { name: "Error in this page" }), null);
  const label = screen.getByRole("button", { name: "Error" });
  label.focus();
  assert.equal(
    document.activeElement === label,
    true,
    "the label is a button the keyboard reaches",
  );
  fireEvent.click(label);
  assert.ok(
    screen.getByRole("group", { name: "Error in this page" }),
    "the label shows the card again",
  );
});

test("a flood of bridge messages is cut to 60 a second", async () => {
  setup();
  render(<Harness frame={appFrame()} />);
  const { guest } = giveWindow(await liveIframe());
  act(() => {
    for (let index = 1; index <= 200; index += 1) {
      window.dispatchEvent(
        new window.MessageEvent("message", {
          data: { type: "aiden-app:route", path: `/p/${index}` },
          source: guest,
          origin: ORIGIN,
        }),
      );
    }
  });
  assert.ok(screen.getByText("/p/60"), "the 60th message is the last one read");
});

test("a flood's messages past the 60 a second are dropped before their data is read, so a page can't make the canvas unpack them (S326)", async () => {
  setup();
  render(<Harness frame={appFrame()} />);
  const { guest } = giveWindow(await liveIframe());
  let reads = 0;
  act(() => {
    for (let index = 1; index <= 200; index += 1) {
      const event = new window.MessageEvent("message", { source: guest, origin: ORIGIN });
      Object.defineProperty(event, "data", {
        get: () => {
          reads += 1;
          return { type: "aiden-app:route", path: `/p/${index}` };
        },
      });
      window.dispatchEvent(event);
    }
  });
  assert.equal(reads, 60);
  assert.ok(screen.getByText("/p/60"));
});

test("hot updates in a burst take one picture", async () => {
  window.HTMLElement.prototype.getBoundingClientRect = function () {
    return {
      x: 0,
      y: 0,
      top: 0,
      left: 0,
      width: 640,
      height: 400,
      right: 640,
      bottom: 400,
      toJSON: () => ({}),
    } as DOMRect;
  };
  const { calls } = setup();
  render(<Harness frame={appFrame()} />);
  const iframe = await liveIframe();
  const { guest } = giveWindow(iframe);
  fireEvent.load(iframe);
  for (let index = 0; index < 10; index += 1) post(guest, { type: "aiden-app:hmr" });
  await act(
    async () => new Promise((resolve) => setTimeout(resolve, APP_FRAME_CAPTURE_SETTLE_MS + 150)),
  );
  assert.equal(calls.filter((call) => call.channel === "designCanvas:capture").length, 1);
});

test("the Dark switch reaches this frame's page only, on its own origin", async () => {
  const frame = appFrame();
  setup();
  const { rerender } = render(<Harness frame={frame} />);
  const iframe = await liveIframe();
  const mine = giveWindow(iframe);
  fireEvent.load(iframe);
  rerender(<Harness frame={{ ...frame, colorScheme: "dark" }} />);
  assert.deepEqual(mine.posted, [
    { data: { type: "aiden-app:set-scheme", dark: true }, origin: ORIGIN },
  ]);
});

// ── Leaving: a stopped app, a frame that leaves the live set, a new mount (review-p3a-2) ──

const captures = (calls: BotTestIpcCall[]) =>
  calls.filter((call) => call.channel === "designCanvas:capture").length;
const stopped = () => app({ phase: "stopped", origin: undefined, port: undefined, revision: 9 });
function onCanvasRect() {
  window.HTMLElement.prototype.getBoundingClientRect = function () {
    return {
      x: 0,
      y: 0,
      top: 0,
      left: 0,
      width: 640,
      height: 400,
      right: 640,
      bottom: 400,
      toJSON: () => ({}),
    } as DOMRect;
  };
}

test("an app that stopped while live doesn't come back as an iframe when the frame then leaves the live set", async () => {
  onCanvasRect();
  const frame = appFrame();
  const { mounts } = setup();
  const { rerender } = render(<Harness frame={frame} />);
  fireEvent.load(await liveIframe());
  act(() => emitBotTestNotification("designApp:status", snapshotOf(stopped())));
  await screen.findByText("Not running");
  assert.equal(iframes().length, 0);
  rerender(<Harness frame={frame} live={false} />);
  assert.equal(iframes().length, 0, "no iframe for a used token on a dead origin");
  assert.equal(mounts().length, 1);
});

test("a picture that was due when the app stopped isn't taken of the card that replaced the page", async () => {
  onCanvasRect();
  const { calls } = setup();
  render(<Harness frame={appFrame()} />);
  fireEvent.load(await liveIframe());
  act(() => emitBotTestNotification("designApp:status", snapshotOf(stopped())));
  await screen.findByText("Not running");
  await act(
    async () => new Promise((resolve) => setTimeout(resolve, APP_FRAME_CAPTURE_SETTLE_MS + 150)),
  );
  assert.equal(captures(calls), 0);
});

test("a new mount's blocked label doesn't list the dialogs an earlier mount suppressed", async () => {
  const frame = appFrame();
  const { mounts } = setup();
  render(<Harness frame={frame} />);
  await liveIframe();
  notify({
    kind: "dialog-suppressed",
    frameId: frame.id,
    mountToken: mounts()[0]!.mountToken,
    dialog: "alert",
  });
  assert.ok(await screen.findByRole("button", { name: "Dialogs off" }));
  act(() =>
    emitBotTestNotification(
      "designApp:status",
      snapshotOf(app({ origin: "http://127.0.0.1:5174", port: 5174, revision: 9 })),
    ),
  );
  await waitFor(() => assert.equal(mounts().length, 2));
  await waitFor(() =>
    assert.equal(screen.queryByRole("button", { name: "Dialogs off" }) === null, true),
  );
  notify({
    kind: "blocked",
    frameId: frame.id,
    mountToken: mounts()[1]!.mountToken,
    count: 1,
    hosts: ["example.com"],
  });
  fireEvent.click(await screen.findByRole("button", { name: "1 blocked" }));
  await screen.findByRole("list", { name: "Blocked hosts" });
  assert.equal(screen.queryByText(/Dialogs are turned off/u)?.textContent ?? null, null);
});

test("double-clicking the blocked label, the error card or the Error label doesn't enter the frame", async () => {
  const frame = appFrame();
  let entered = 0;
  const { mounts } = setup();
  render(<Harness frame={frame} onEnter={() => (entered += 1)} />);
  const { guest } = giveWindow(await liveIframe());
  notify({
    kind: "blocked",
    frameId: frame.id,
    mountToken: mounts()[0]!.mountToken,
    count: 1,
    hosts: ["example.com"],
  });
  post(guest, { type: "aiden-app:error", kind: "error", message: "Boom" });
  fireEvent.doubleClick(await screen.findByRole("button", { name: "1 blocked" }));
  // 4b: the error card, and the Error label once the card is hidden.
  fireEvent.doubleClick(screen.getByRole("group", { name: "Error in this page" }));
  fireEvent.click(screen.getByRole("button", { name: "Show page" }));
  fireEvent.doubleClick(screen.getByRole("button", { name: "Error" }));
  assert.equal(entered, 0);
});

test("a stopped app frame can't be entered by double-click", async () => {
  let entered = 0;
  setup({ apps: [stopped()] });
  render(<Harness frame={appFrame()} onEnter={() => (entered += 1)} />);
  fireEvent.doubleClick(await screen.findByText("Not running"));
  assert.equal(entered, 0);
});

test("the Dark switch pressed before the page has loaded reaches it once it has", async () => {
  const frame = appFrame();
  setup();
  const { rerender } = render(<Harness frame={frame} />);
  const iframe = await liveIframe();
  const mine = giveWindow(iframe);
  post(mine.guest, { type: "aiden-app:ready" });
  rerender(<Harness frame={{ ...frame, colorScheme: "dark" }} />);
  assert.deepEqual(mine.posted, [], "nothing goes to a page that hasn't loaded");
  fireEvent.load(iframe);
  assert.deepEqual(mine.posted, [
    { data: { type: "aiden-app:set-scheme", dark: true }, origin: ORIGIN },
  ]);
});

test("an app frame draws the layout guide set on it", async () => {
  setup();
  render(<Harness frame={appFrame({ guide: "columns-12" })} />);
  await liveIframe();
  const guide = document.querySelector("[data-design-guide]");
  assert.equal(guide?.getAttribute("data-design-guide"), "columns-12");
  assert.equal(guide?.children.length, 12);
});

test("with live apps off, an app frame doesn't hold the focus guard: a page focus elsewhere is left alone", async () => {
  const frame = appFrame();
  setup();
  render(<Harness frame={frame} designLive={false} composer />);
  screen.getByText("Live apps are off");
  // A stand-in app iframe from elsewhere (the guard acts on any not-entered app iframe).
  const stray = document.createElement("iframe");
  stray.setAttribute("data-app-frame-id", "app-elsewhere");
  document.body.append(stray);
  try {
    screen.getByRole("textbox", { name: "Composer" }).focus();
    stray.focus();
    await settleFocus();
    assert.equal(document.activeElement === stray, true, "no guard answered");
  } finally {
    stray.remove();
  }
});

test("an entered frame whose app restarts is left, and the new page mounts inert", async () => {
  let left = 0;
  const frame = appFrame();
  const { mounts } = setup();
  render(<Harness frame={frame} entered onLeave={() => (left += 1)} />);
  const first = await liveIframe();
  assert.equal(first.hasAttribute("inert"), false);
  act(() =>
    emitBotTestNotification(
      "designApp:status",
      snapshotOf(app({ origin: "http://127.0.0.1:5174", port: 5174, revision: 9 })),
    ),
  );
  await waitFor(() => assert.equal(mounts().length, 2));
  await waitFor(() => assert.equal(iframes().length === 1 && iframes()[0] !== first, true));
  assert.equal(iframes()[0]!.hasAttribute("inert"), true, "the new page isn't entered");
  assert.ok(left >= 1, "the canvas is told to leave");
});

test("a frame entered while its app isn't running is left at once", async () => {
  let left = 0;
  setup({ apps: [stopped()] });
  render(<Harness frame={appFrame()} entered onLeave={() => (left += 1)} />);
  await screen.findByText("Not running");
  await waitFor(() => assert.ok(left >= 1));
});

// ── Frame actions ──

function nodeContext(update: DesignNodeContextValue["update"]): DesignNodeContextValue {
  return {
    chatId: "chat-1",
    workspaceId: "ws-1",
    stylesWatchFailed: () => false,
    firstLiveAppFrame: () => null,
    grant: null,
    live: new Set(),
    visible: true,
    entered: null,
    versionOf: () => 0,
    frameVersionOf: () => 0,
    autoFocusId: null,
    enter: noop,
    leave: noop,
    openInBrowser: noop,
    markMissing: noop,
    remove: noop,
    update,
    openFullWindow: () => assert.fail("app frames have no full window"),
    download: noop,
    comment: noop,
    moveEnd: noop,
    editing: null,
    edit: noop,
    autoFocusDone: noop,
    pageEditing: null,
    onPageEdit: noop,
    pageEditCommand: noop,
    pageEditFinish: noop,
    pageEditComment: noop,
    renaming: null,
    rename: noop,
    resizeStart: noop,
    activeResize: null,
    setViewport: noop,
    addAppView: noop,
    duplicateAppPage: noop,
    trashAppPage: noop,
    trashing: new Set(),
    flushCanvas: async () => true,
  };
}

test("an app frame's actions are the Dark switch and Download as PNG or PDF, with no full window", async () => {
  setup();
  const patches: unknown[] = [];
  const frame = appFrame();
  render(
    <DesignNodeContext.Provider value={nodeContext((_id, patch) => patches.push(patch))}>
      <FrameActions frame={frame} />
    </DesignNodeContext.Provider>,
  );
  assert.equal(screen.queryByRole("button", { name: /full window/u }), null);
  fireEvent.click(screen.getByRole("button", { name: "Show Pricing dark" }));
  assert.deepEqual(patches, [{ colorScheme: "dark" }]);
  const download = screen.getByRole("button", { name: "Download Pricing" });
  fireEvent.pointerDown(download, { button: 0, ctrlKey: false, pointerType: "mouse" });
  const items = (await screen.findAllByRole("menuitem")).map((item) => item.textContent);
  assert.deepEqual(items, ["PNG image", "PDF"]);
  assert.equal(screen.queryByText("PDF paper"), null, "paper and layout are a page's");
});

// ── 3b: the variant label (S85) ──

test("3b: a variant's label shows after the title in the frame's header", async () => {
  setup();
  render(<Harness frame={appFrame({ title: "Pricing v2", label: "Calm" })} />);
  assert.ok(screen.getByText("Pricing v2"));
  assert.ok(screen.getByText("Calm"));
});

// ── 3c: edges reflow, corners scale (S89) ──

function NodeHarness({
  frame,
  designLive,
  resizeStart = noop,
  activeResize = null,
}: {
  frame: DesignFrame;
  designLive: boolean;
  resizeStart?(id: string, mode: string): void;
  activeResize?: DesignNodeContextValue["activeResize"];
}) {
  const props = {
    id: frame.id,
    data: { frame },
    selected: true,
    type: "app",
  } as unknown as NodeProps<DesignNode>;
  return (
    <AppCapabilitiesProvider
      capabilities={{ ...DISABLED_APP_CAPABILITIES, designMode: true, designLive }}
    >
      {/* xyflow's resizer starts only for a node its store knows. */}
      <ReactFlowProvider
        initialNodes={[
          {
            id: frame.id,
            position: { x: frame.x, y: frame.y },
            data: { frame },
            width: frame.w,
            height: frame.h,
          },
        ]}
      >
        <DesignNodeContext.Provider value={{ ...nodeContext(noop), resizeStart, activeResize }}>
          <AppNode {...props} />
        </DesignNodeContext.Provider>
      </ReactFlowProvider>
    </AppCapabilitiesProvider>
  );
}

/** What d3-drag listens for on a control: a primary-button mousedown from this window. */
function press(control: Element) {
  act(() => {
    control.dispatchEvent(
      new window.MouseEvent("mousedown", {
        bubbles: true,
        cancelable: true,
        button: 0,
        view: window,
        clientX: 10,
        clientY: 10,
      }),
    );
  });
  act(() => {
    window.dispatchEvent(
      new window.MouseEvent("mouseup", {
        bubbles: true,
        cancelable: true,
        button: 0,
        view: window,
        clientX: 10,
        clientY: 10,
      }),
    );
  });
}

test("3c flag on: an app frame has edge and corner resize controls, each naming its own side", () => {
  setup();
  const started: Array<[string, string]> = [];
  const frame = appFrame();
  render(
    <NodeHarness frame={frame} designLive resizeStart={(id, mode) => started.push([id, mode])} />,
  );
  const lines = Array.from(document.querySelectorAll(".react-flow__resize-control.line"));
  const handles = Array.from(document.querySelectorAll(".react-flow__resize-control.handle"));
  assert.equal(lines.length, 4);
  assert.equal(handles.length, 4);
  for (const line of lines) press(line);
  for (const handle of handles) press(handle);
  assert.deepEqual(
    started.map(([id]) => id),
    Array(8).fill(frame.id),
  );
  assert.deepEqual(
    new Set(started.slice(0, 4).map(([, mode]) => mode)),
    new Set(["top", "right", "bottom", "left"]),
  );
  assert.deepEqual(
    started.slice(4).map(([, mode]) => mode),
    ["corner", "corner", "corner", "corner"],
  );
});

test("3c flag off: one aspect-locked resizer, as today, that reports no side", () => {
  setup();
  const started: unknown[] = [];
  render(
    <NodeHarness
      frame={appFrame()}
      designLive={false}
      resizeStart={(...args) => started.push(args)}
    />,
  );
  const controls = Array.from(document.querySelectorAll(".react-flow__resize-control"));
  assert.equal(controls.length, 8, "NodeResizer's four handles and four lines");
  for (const control of controls) press(control);
  assert.deepEqual(started, []);
});

// ── 3c: breakpoints (S91) ──

test("3c: breakpoints from an earlier route are forgotten", async () => {
  setup();
  const frame = appFrame();
  const ruler = (widths: readonly number[]) => (
    <output aria-label="Breakpoints">{widths.join(",")}</output>
  );
  const view = render(<Harness frame={frame} ruler={ruler} />);
  const iframe = await liveIframe();
  const { guest } = giveWindow(iframe);
  fireEvent.load(iframe);
  post(guest, { type: "aiden-app:breakpoints", widths: [640, 768, 1024] });
  assert.equal(screen.getByRole("status", { name: "Breakpoints" }).textContent, "640,768,1024");
  // A list another window posted is never shown.
  post({ postMessage: noop }, { type: "aiden-app:breakpoints", widths: [500] });
  assert.equal(screen.getByRole("status", { name: "Breakpoints" }).textContent, "640,768,1024");
  view.rerender(<Harness frame={{ ...frame, route: "/about" }} ruler={ruler} />);
  assert.equal(screen.getByRole("status", { name: "Breakpoints" }).textContent, "");
});

test("3c: the end of a resize announces the final size once", () => {
  setup();
  const frame = appFrame();
  const view = render(<NodeHarness frame={frame} designLive />);
  const said = () => screen.getByRole("status").textContent;
  assert.equal(said(), "");
  view.rerender(
    <NodeHarness frame={frame} designLive activeResize={{ frameId: frame.id, side: "right" }} />,
  );
  const dragged = { ...frame, viewport: { width: 1180, height: 800 }, w: 590 };
  view.rerender(
    <NodeHarness frame={dragged} designLive activeResize={{ frameId: frame.id, side: "right" }} />,
  );
  assert.equal(said(), "", "nothing is said during the drag");
  view.rerender(<NodeHarness frame={dragged} designLive activeResize={null} />);
  assert.equal(said(), "Viewport 1180 by 800");
  // Another frame's resize says nothing here.
  view.rerender(
    <NodeHarness frame={dragged} designLive activeResize={{ frameId: "other", side: "right" }} />,
  );
  assert.equal(said(), "Viewport 1180 by 800");
});

// ── 3c: the device button in the header (S92) ──

test("3c: with design live on, the device button names the size and the size text isn't shown twice", () => {
  setup();
  render(
    <NodeHarness frame={appFrame({ viewport: { width: 1180, height: 800 }, w: 590 })} designLive />,
  );
  assert.ok(screen.getByRole("button", { name: "Viewport, 1180 by 800" }));
  assert.equal(screen.getAllByText("1180 × 800").length, 1);
});

test("3c flag off: no device button, and the size text stays", () => {
  setup();
  render(
    <NodeHarness
      frame={appFrame({ viewport: { width: 1180, height: 800 }, w: 590 })}
      designLive={false}
    />,
  );
  assert.equal(screen.queryByRole("button", { name: /^Viewport/u }) === null, true);
  assert.ok(screen.getByText("1180 × 800"));
});

test("3c: on a narrow frame every header action stays reachable, Dark and Download through More", async () => {
  setup();
  // An iPhone at scale 0.25: a 98 px box. happy-dom lays nothing out, so this checks the DOM and tab
  // order; the E2E checks the real boxes.
  render(
    <NodeHarness
      frame={appFrame({ viewport: { width: 390, height: 844 }, scale: 0.25, w: 98, h: 247 })}
      designLive
    />,
  );
  const header = document.querySelector<HTMLElement>("[data-canvas-chrome-header]")!;
  const buttons = Array.from(header.querySelectorAll<HTMLButtonElement>("button"));
  const device = screen.getByRole<HTMLButtonElement>("button", {
    name: "Viewport, iPhone, 390 by 844",
  });
  const more = screen.getByRole<HTMLButtonElement>("button", { name: /^More actions for/u });
  assert.equal(device.textContent, "", "an icon only");
  assert.deepEqual(buttons, [device, more], "only the device button and More fit");
  for (const button of buttons) {
    assert.equal(button.disabled, false, button.getAttribute("aria-label") ?? "");
    assert.notEqual(button.tabIndex, -1, button.getAttribute("aria-label") ?? "");
  }
  fireEvent.pointerDown(more, { button: 0, ctrlKey: false, pointerType: "mouse" });
  assert.ok(await screen.findByRole("menuitemcheckbox", { name: "Dark" }));
  assert.ok(screen.getByRole("menuitem", { name: "Download" }));
});

// ── 4a: the page's inspect replies reach the canvas's probe ──

test("4a: an inspected reply from the page reaches the probe; one from another window or origin doesn't", async () => {
  const { frameProbe, requestFromFrame } = await import("../frame-probe");
  const { rawInspected } = await import("../inspect-test-fixtures");
  setup();
  const frame = appFrame();
  render(<Harness frame={frame} />);
  const { guest, posted } = giveWindow(await liveIframe());
  post(guest, { type: "aiden-app:ready" });
  const probe = frameProbe(frame.id);
  assert.equal(probe?.kind, "app");

  const answer = requestFromFrame(frame.id, { type: "inspect-root", requestId: "r1" }, 1000);
  assert.deepEqual(
    posted[posted.length - 1],
    { data: { type: "aiden-app:inspect-root", requestId: "r1" }, origin: ORIGIN },
    "posted to this page, on its origin",
  );
  const reply = { type: "aiden-app:inspected", requestId: "r1", element: rawInspected() };
  post({ postMessage: noop }, reply);
  post(guest, reply, "http://127.0.0.1:9999");
  post(guest, reply);
  const got = (await answer) as {
    type: string;
    element: { selector: string; values: { size: { width: number } } };
  } | null;
  assert.equal(got?.type, "inspected");
  assert.equal(got?.element.selector, "#main > section:nth-of-type(2)");

  // A reload: a request sent before it has no answer coming, even a late one.
  const before = requestFromFrame(frame.id, { type: "inspect-root", requestId: "r2" }, 1000);
  post(guest, { type: "aiden-app:ready" });
  post(guest, { ...reply, requestId: "r2" });
  assert.equal(await before, null);
});

test("4a: the frame's scroll reaches the probe, and its page and screen points use the frame's scale", async () => {
  const { frameProbe, frameScroll } = await import("../frame-probe");
  window.HTMLElement.prototype.getBoundingClientRect = function () {
    return {
      x: 100,
      y: 50,
      top: 50,
      left: 100,
      width: 640,
      height: 400,
      right: 740,
      bottom: 450,
      toJSON: () => ({}),
    } as DOMRect;
  };
  setup();
  // A 1280-wide viewport shown 640 wide: one screen pixel is two page pixels.
  const frame = appFrame({ viewport: { width: 1280, height: 800 }, scale: 0.5 });
  render(<Harness frame={frame} />);
  const { guest } = giveWindow(await liveIframe());
  post(guest, { type: "aiden-app:ready" });
  post(guest, { type: "aiden-app:scroll", x: 0, y: 300 });
  assert.deepEqual(frameScroll(frame.id), { x: 0, y: 300 });
  const probe = frameProbe(frame.id)!;
  assert.deepEqual(probe.pagePoint(110, 60), [20, 20]);
  assert.equal(probe.pagePoint(90, 60), null, "left of the page");
  const rect = probe.screenRect({ x: 40, y: 400, w: 200, h: 100 })!;
  // Document y 400 is 100 below the scrolled top: 50 screen pixels into the frame.
  assert.deepEqual([rect.x, rect.y, rect.width, rect.height], [120, 100, 100, 50]);
});

// Phase 4b (S153, S155, S176): the signals a save counts, and the updated dot.
test("4b: hmr and a reload's ready are save signals, a mount's first ready isn't, and errors go to the feedback store", async () => {
  const { frameFeedback, onFrameSignal } = await import("../app-frame-feedback");
  setup();
  const frame = appFrame();
  render(<Harness frame={frame} />);
  const { guest } = giveWindow(await liveIframe());
  const heard: string[] = [];
  const off = onFrameSignal((frameId) => {
    if (frameId === frame.id) heard.push("signal");
  });
  post(guest, { type: "aiden-app:ready" });
  assert.deepEqual(heard, [], "the first ready of this mount");
  post(guest, { type: "aiden-app:hmr" });
  post(guest, { type: "aiden-app:ready" });
  assert.deepEqual(heard, ["signal", "signal"]);
  off();
  post(guest, {
    type: "aiden-app:error",
    kind: "error",
    message: "Boom",
    at: { path: "src/App.tsx", line: 4 },
  });
  post(guest, { type: "aiden-app:error", kind: "error", message: "Later" });
  const error = frameFeedback(frame.id).error;
  assert.deepEqual(error, {
    origin: "page",
    kind: "error",
    message: "Boom",
    at: { path: "src/App.tsx", line: 4 },
    more: 1,
  });
});

test("4b: a new route's first ready on the same mount isn't a save signal", async () => {
  const { onFrameSignal } = await import("../app-frame-feedback");
  setup();
  const frame = appFrame();
  const view = render(<Harness frame={frame} />);
  const iframe = await liveIframe();
  const { guest } = giveWindow(iframe);
  post(guest, { type: "aiden-app:ready" });
  const heard: string[] = [];
  const off = onFrameSignal((frameId) => {
    if (frameId === frame.id) heard.push("signal");
  });
  view.rerender(<Harness frame={{ ...frame, route: "/about" }} />);
  assert.equal(iframes()[0], iframe, "the same mount");
  post(guest, { type: "aiden-app:ready" });
  off();
  assert.deepEqual(heard, [], "a route change is not a save");
});

test("4b: an updated frame has a dot with the hidden text Updated before its title", async () => {
  const { markFrameUpdated } = await import("../app-frame-feedback");
  setup();
  const frame = appFrame();
  render(<Harness frame={frame} />);
  await liveIframe();
  assert.equal(document.querySelector("[data-updated-dot]"), null);
  act(() => markFrameUpdated(frame.id));
  const dot = document.querySelector("[data-updated-dot]");
  assert.ok(dot);
  assert.equal(dot.textContent, "Updated");
  assert.equal(dot.querySelector(".design-updated-dot")?.getAttribute("aria-hidden"), "true");
});

test("4b: the dot clears after 1 s at least half in view with the window focused, and not while the canvas is inert or the window is blurred", async () => {
  const { frameFeedback, markFrameUpdated } = await import("../app-frame-feedback");
  window.HTMLElement.prototype.getBoundingClientRect = function () {
    return {
      x: 0,
      y: 0,
      top: 0,
      left: 0,
      width: 400,
      height: 300,
      right: 400,
      bottom: 300,
      toJSON: () => ({}),
    } as DOMRect;
  };
  const hasFocus = document.hasFocus;
  let focused = false;
  document.hasFocus = () => focused;
  let clock = 0;
  try {
    setup();
    const frame = appFrame();
    const view = render(
      <div data-testid="host">
        <Harness frame={frame} now={() => clock} />
      </div>,
    );
    await liveIframe();
    act(() => markFrameUpdated(frame.id));
    const wait = (ms: number) => act(() => new Promise((resolve) => setTimeout(resolve, ms)));
    // Blurred window: never seen.
    for (let step = 0; step < 6; step += 1) {
      clock += 400;
      await wait(220);
    }
    assert.equal(frameFeedback(frame.id).updated, true, "blurred");
    // Inert (the canvas hidden behind the stacked Chat pane): never seen.
    focused = true;
    view.getByTestId("host").setAttribute("inert", "");
    for (let step = 0; step < 6; step += 1) {
      clock += 400;
      await wait(220);
    }
    assert.equal(frameFeedback(frame.id).updated, true, "inert");
    view.getByTestId("host").removeAttribute("inert");
    await waitFor(
      async () => {
        clock += 400;
        assert.equal(frameFeedback(frame.id).updated, false);
      },
      { timeout: 3000, interval: 220 },
    );
    assert.equal(document.querySelector("[data-updated-dot]"), null);
  } finally {
    document.hasFocus = hasFocus;
  }
});

// ── Phase 4b (S156–S161, S179, S188, N1, N3): error frames and Fix with Aiden ──

const pageCardOf = () => screen.queryByRole("group", { name: "Error in this page" });
const settle = (ms = APP_FRAME_CAPTURE_SETTLE_MS + 150) =>
  act(async () => new Promise((resolve) => setTimeout(resolve, ms)));
const announced = () => document.querySelector("[data-app-frame-announcement]")?.textContent ?? "";
const chipsOf = async () =>
  (await import("../element-chip-store")).peekDesignElementChips("chat-1")?.chips ?? [];
const pointsUsed = (calls: BotTestIpcCall[]) =>
  calls.filter((call) => call.channel === "designCanvas:pointUsed").map((call) => call.args[1]);

async function erroringFrame(
  options: Parameters<typeof setup>[0] = {},
  props: Partial<AppFrameProps> = {},
) {
  const { clearDesignElementChips } = await import("../element-chip-store");
  clearDesignElementChips("chat-1");
  const frame = props.frame ?? appFrame();
  designFrameSnapshots.set(frame.id, 0, "data:image/png;base64,SNAP");
  const ipc = setup(options);
  const view = render(<Harness {...props} frame={frame} />);
  const iframe = await liveIframe();
  const { guest } = giveWindow(iframe);
  return { ...ipc, ...view, frame, iframe, guest };
}

function deferred<T>() {
  let resolve: (value: T) => void = noop;
  const promise = new Promise<T>((done) => (resolve = done));
  return { promise, resolve };
}

function logLines(count: number, width = 40) {
  return Array.from({ length: count }, (_, index) => `line ${index} ${"x".repeat(width)}`);
}

test("4b: a page error shows the card over the last picture with the message at once, +2 more a moment after two more errors (S327), and the first message kept", async () => {
  const { guest } = await erroringFrame();
  post(guest, { type: "aiden-app:error", kind: "error", message: "First" });
  assert.ok(within(pageCardOf()!).getByText("First"), "the first error shows at once");
  post(guest, { type: "aiden-app:error", kind: "error", message: "Second" });
  post(guest, { type: "aiden-app:error", kind: "error", message: "Third" });
  await settle(300);
  const card = pageCardOf()!;
  assert.ok(within(card).getByText("First"));
  assert.ok(within(card).getByText("+2 more"));
  assert.equal(within(card).queryByText("Third"), null);
  assert.equal(
    document.querySelector("img")?.getAttribute("src"),
    "data:image/png;base64,SNAP",
    "the last good picture stays under the card",
  );
});

test("4b: an hmr with no error after it clears the card 500 ms later; an error within those 500 ms replaces it and resets more", async () => {
  const { guest } = await erroringFrame();
  post(guest, { type: "aiden-app:error", kind: "error", message: "Old" });
  post(guest, { type: "aiden-app:error", kind: "error", message: "Old again" });
  await settle(300);
  assert.ok(within(pageCardOf()!).getByText("+1 more"));
  post(guest, { type: "aiden-app:hmr" });
  await settle(200);
  post(guest, { type: "aiden-app:error", kind: "error", message: "New" });
  const card = pageCardOf()!;
  assert.ok(within(card).getByText("New"));
  assert.equal(within(card).queryByText(/more$/u), null);
  post(guest, { type: "aiden-app:hmr" });
  await settle(300);
  assert.ok(pageCardOf(), "not yet");
  await settle(350);
  assert.equal(pageCardOf(), null);
});

test("4b: a load-failed -102 shows The page didn't load with its fixed sentence, Reload reloads, and the next ready clears it", async () => {
  const { frame, iframe, guest, mounts } = await erroringFrame();
  notify({
    kind: "load-failed",
    frameId: frame.id,
    mountToken: mounts()[0]!.mountToken,
    reason: "network",
    code: -102,
  });
  const card = screen.getByRole("group", { name: "The page didn't load" });
  assert.ok(within(card).getByText("The app's server refused the connection."));
  iframe.src = "about:blank";
  fireEvent.click(within(card).getByRole("button", { name: "Reload" }));
  assert.equal(iframes()[0]!.src, `${ORIGIN}/pricing`);
  assert.ok(
    screen.getByRole("group", { name: "The page didn't load" }),
    "Reload alone doesn't clear it",
  );
  post(guest, { type: "aiden-app:ready" });
  assert.equal(screen.queryByRole("group", { name: "The page didn't load" }), null);
});

test("4b: a load-failed that main sends the moment the iframe is in the page still shows its card", async () => {
  const { mounts } = setup();
  const frame = appFrame();
  render(<Harness frame={frame} />);
  // Right after the commit that inserted the iframe, before any passive effect has run.
  await iframeAsInserted();
  emitBotTestNotification("designCanvas:appFrame", {
    kind: "load-failed",
    frameId: frame.id,
    mountToken: mounts()[0]!.mountToken,
    reason: "network",
    code: -102,
  });
  await waitFor(() => assert.ok(screen.getByRole("group", { name: "The page didn't load" })));
});

test("4b: while the card covers the page, none of the page shows through; Show page shows it again", async () => {
  const { guest, iframe } = await erroringFrame();
  assert.notEqual(iframe.style.visibility, "hidden");
  post(guest, { type: "aiden-app:error", kind: "error", message: "Boom" });
  assert.equal(
    iframes()[0]!.style.visibility,
    "hidden",
    "the page stays mounted under the card, unseen",
  );
  assert.equal(iframes()[0], iframe, "still the same mount, so a fix's hmr reaches it");
  fireEvent.click(within(pageCardOf()!).getByRole("button", { name: "Show page" }));
  assert.notEqual(iframes()[0]!.style.visibility, "hidden");
});

test("4b: an http 500 card isn't cleared by an hmr or a load, only a ready, and no picture is taken for that load", async () => {
  onCanvasRect();
  const { frame, iframe, guest, mounts, calls } = await erroringFrame();
  notify({
    kind: "load-failed",
    frameId: frame.id,
    mountToken: mounts()[0]!.mountToken,
    reason: "http",
    status: 500,
  });
  assert.ok(screen.getByText("The app answered 500 for /pricing."));
  fireEvent.load(iframe);
  post(guest, { type: "aiden-app:hmr" });
  await settle(700);
  assert.ok(screen.getByRole("group", { name: "The page didn't load" }));
  assert.equal(captures(calls), 0);
  post(guest, { type: "aiden-app:ready" });
  assert.equal(screen.queryByRole("group", { name: "The page didn't load" }), null);
});

test("4b: a frame retired from the live set while it shows an error card keeps its last good picture (N1)", async () => {
  onCanvasRect();
  const { frame, iframe, guest, calls, rerender } = await erroringFrame();
  post(guest, { type: "aiden-app:error", kind: "error", message: "Boom" });
  fireEvent.load(iframe);
  post(guest, { type: "aiden-app:ready" });
  await settle(100);
  rerender(<Harness frame={frame} live={false} />);
  await settle();
  assert.equal(captures(calls), 0, "no picture of the card or the broken page");
  assert.equal(iframes().length, 0);
  assert.equal(document.querySelector("img")?.getAttribute("src"), "data:image/png;base64,SNAP");
});

test("4b: a reload's load paired with the previous document's ready takes no picture (N1)", async () => {
  onCanvasRect();
  const { frame, iframe, guest, mounts, calls } = await erroringFrame();
  fireEvent.load(iframe);
  post(guest, { type: "aiden-app:ready" });
  await settle();
  assert.equal(captures(calls), 1);
  // Main puts the frame back: a new document, whose load arrives before its ready.
  notify({ kind: "navigation-restore", frameId: frame.id, mountToken: mounts()[0]!.mountToken });
  await settle(700);
  fireEvent.load(iframes()[0]!);
  await settle();
  assert.equal(captures(calls), 1, "the old document's ready doesn't pair with the new load");
  post(guest, { type: "aiden-app:ready" });
  // Pictures are at least 2 s apart.
  await waitFor(() => assert.equal(captures(calls), 2), { timeout: 2500 });
});

test("4b: while the card shows an hmr takes no picture; after it clears, the next load does", async () => {
  onCanvasRect();
  const { iframe, guest, calls } = await erroringFrame();
  post(guest, { type: "aiden-app:error", kind: "error", message: "Boom" });
  fireEvent.load(iframe);
  post(guest, { type: "aiden-app:ready" });
  post(guest, { type: "aiden-app:hmr" });
  await settle(900);
  assert.equal(pageCardOf(), null, "the ready and hmr cleared it");
  assert.equal(captures(calls), 0);
  iframe.src = `${ORIGIN}/pricing`;
  fireEvent.load(iframe);
  post(guest, { type: "aiden-app:ready" });
  await settle();
  assert.equal(captures(calls), 1);
});

test("4b: a remount of the frame keeps its error, and a route change clears it", async () => {
  const { frame, guest, unmount } = await erroringFrame();
  post(guest, { type: "aiden-app:error", kind: "error", message: "Kept" });
  unmount();
  const view = render(<Harness frame={frame} />);
  await liveIframe();
  assert.ok(within(pageCardOf()!).getByText("Kept"));
  view.rerender(<Harness frame={{ ...frame, route: "/about" }} />);
  await waitFor(() => assert.equal(pageCardOf(), null));
  const { frameFeedback } = await import("../app-frame-feedback");
  assert.equal(frameFeedback(frame.id).error, null);
});

test("4b: Show page hides the card for that error; the Error label reopens it; a new error shows it again", async () => {
  const { guest } = await erroringFrame();
  post(guest, { type: "aiden-app:error", kind: "error", message: "One" });
  fireEvent.click(within(pageCardOf()!).getByRole("button", { name: "Show page" }));
  assert.equal(pageCardOf(), null);
  post(guest, { type: "aiden-app:error", kind: "error", message: "One more" });
  assert.equal(pageCardOf(), null, "a further error of the same run stays hidden");
  fireEvent.click(screen.getByRole("button", { name: "Error" }));
  assert.ok(within(pageCardOf()!).getByText("+1 more"));
  fireEvent.click(within(pageCardOf()!).getByRole("button", { name: "Show page" }));
  post(guest, { type: "aiden-app:hmr" });
  await settle(650);
  assert.equal(screen.queryByRole("button", { name: "Error" }), null, "cleared");
  post(guest, { type: "aiden-app:error", kind: "error", message: "Two" });
  assert.ok(within(pageCardOf()!).getByText("Two"));
});

test("4b: the card shows file:line only after main resolved it, and otherwise Source not found in the app's files.", async () => {
  const answer = deferred<unknown>();
  const { guest, calls } = await erroringFrame({
    extra: { "designCanvas:elementSource": () => answer.promise },
  });
  post(guest, {
    type: "aiden-app:error",
    kind: "error",
    message: "Boom",
    at: { path: "src/Probe.tsx", line: 12 },
  });
  const card = pageCardOf()!;
  assert.equal(within(card).queryByText("src/Probe.tsx:12"), null);
  assert.equal(
    within(card).queryByText("Source not found in the app's files."),
    null,
    "nothing while main resolves it",
  );
  const asked = calls.find((call) => call.channel === "designCanvas:elementSource");
  assert.deepEqual(asked?.args[1], {
    frameId: asked?.args[1] && (asked.args[1] as { frameId: string }).frameId,
    path: "src/Probe.tsx",
    line: 12,
  });
  await act(async () => answer.resolve({ path: "src/Probe.tsx", line: 12 }));
  assert.ok(await within(card).findByText("src/Probe.tsx:12"));
  cleanup();

  const none = await erroringFrame({ extra: { "designCanvas:elementSource": () => null } });
  post(none.guest, {
    type: "aiden-app:error",
    kind: "error",
    message: "Boom",
    at: { path: "src/Gone.tsx", line: 3 },
  });
  assert.ok(await screen.findByText("Source not found in the app's files."));
  assert.equal(screen.queryByText(/src\/Gone\.tsx/u), null);
});

test("4b: an at of .env never reaches elementSource", async () => {
  const { guest, calls } = await erroringFrame();
  post(guest, {
    type: "aiden-app:error",
    kind: "error",
    message: "Boom",
    at: { path: ".env", line: 1 },
  });
  post(guest, {
    type: "aiden-app:error",
    kind: "error",
    message: "Boom",
    at: { path: "../../x.tsx", line: 1 },
  });
  assert.ok(pageCardOf());
  await settle(50);
  assert.equal(calls.filter((call) => call.channel === "designCanvas:elementSource").length, 0);
  assert.equal(screen.queryByText(/\.env/u), null);
});

test("4b: Fix with Aiden adds one error chip, announces it and sends ask once; again says Already in your message and sends nothing", async () => {
  const { frame, guest, calls } = await erroringFrame({
    extra: { "designCanvas:elementSource": () => ({ path: "src/App.tsx", line: 4 }) },
  });
  post(guest, {
    type: "aiden-app:error",
    kind: "error",
    message: "Boom",
    at: { path: "src/App.tsx", line: 4 },
  });
  post(guest, { type: "aiden-app:error", kind: "error", message: "Again" });
  await within(pageCardOf()!).findByText("src/App.tsx:4");
  fireEvent.click(within(pageCardOf()!).getByRole("button", { name: "Fix with Aiden" }));
  await waitFor(async () => assert.equal((await chipsOf()).length, 1));
  const [chip] = await chipsOf();
  assert.deepEqual(
    { ...chip, id: undefined },
    {
      kind: "error",
      id: undefined,
      origin: "page",
      appRoot: ".",
      frameId: frame.id,
      frameTitle: "Pricing",
      route: "/pricing",
      viewport: { width: 1280, height: 800 },
      look: "light",
      message: "Boom",
      source: "src/App.tsx:4",
      more: 1,
    },
  );
  assert.equal(announced(), "Added the error to your message");
  assert.deepEqual(pointsUsed(calls), [{ action: "ask" }]);
  fireEvent.click(within(pageCardOf()!).getByRole("button", { name: "Fix with Aiden" }));
  await waitFor(() => assert.equal(announced(), "Already in your message"));
  assert.equal((await chipsOf()).length, 1);
  assert.deepEqual(pointsUsed(calls), [{ action: "ask" }]);
});

test("4b: Copy writes the one-line reference", async () => {
  const copied: string[] = [];
  const clipboard = Object.getOwnPropertyDescriptor(window.navigator, "clipboard");
  Object.defineProperty(window.navigator, "clipboard", {
    configurable: true,
    value: { writeText: async (text: string) => void copied.push(text) },
  });
  try {
    const { guest } = await erroringFrame({
      extra: { "designCanvas:elementSource": () => ({ path: "src/App.tsx", line: 4 }) },
    });
    post(guest, {
      type: "aiden-app:error",
      kind: "error",
      message: "Boom",
      at: { path: "src/App.tsx", line: 4 },
    });
    await within(pageCardOf()!).findByText("src/App.tsx:4");
    fireEvent.click(within(pageCardOf()!).getByRole("button", { name: "Copy" }));
    await waitFor(() => assert.deepEqual(copied, ["Boom · src/App.tsx:4 · /pricing"]));
    assert.equal(announced(), "Copied the error");
  } finally {
    if (clipboard) Object.defineProperty(window.navigator, "clipboard", clipboard);
    else delete (window.navigator as { clipboard?: unknown }).clipboard;
  }
});

test("4b: a crash shows the server card instead of a page error, with the last output and Retry", async () => {
  const lines = logLines(3);
  const { guest, calls } = await erroringFrame({
    extra: {
      "designApp:logs": () => ({
        run: "r1",
        text: `${lines.join("\n")}\n`,
        from: 0,
        next: 200,
        end: 200,
        truncated: false,
      }),
      "designApp:retry": () => app({ phase: "starting", origin: undefined, revision: 12 }),
    },
  });
  post(guest, { type: "aiden-app:error", kind: "error", message: "Page boom" });
  assert.ok(pageCardOf());
  act(() =>
    emitBotTestNotification(
      "designApp:status",
      snapshotOf(
        app({ phase: "crashed", origin: undefined, exitCode: 1, since: 501, revision: 11 }),
      ),
    ),
  );
  const card = await screen.findByRole("group", { name: "The app's dev server stopped" });
  assert.equal(pageCardOf(), null);
  assert.ok(within(card).getByText("The app's dev server stopped (exit code 1)."));
  const region = await within(card).findByRole("region", { name: "Last output" });
  assert.deepEqual(
    Array.from(region.children).map((line) => line.textContent),
    lines,
  );
  assert.equal(
    announced(),
    "Error in Pricing",
    "the crash itself announces nothing per frame (the page error did)",
  );
  fireEvent.click(within(card).getByRole("button", { name: "Retry" }));
  await waitFor(() =>
    assert.deepEqual(calls.find((call) => call.channel === "designApp:retry")?.args, [
      "chat-1",
      ".",
    ]),
  );
});

test("4b: logs of 40 KiB are read once; logs of 200 KiB are read twice, the second from the last 16 KiB (S188)", async () => {
  const small = logLines(900).join("\n");
  const reads: unknown[] = [];
  setup({
    apps: [app({ phase: "crashed", origin: undefined, exitCode: 1, since: 601 })],
    extra: {
      "designApp:logs": (_chat, _root, options) => {
        reads.push(options);
        return {
          run: "r1",
          text: small,
          from: 0,
          next: small.length,
          end: small.length,
          truncated: false,
        };
      },
    },
  });
  render(<Harness frame={appFrame()} />);
  const region = await screen.findByRole("region", { name: "Last output" });
  assert.equal(region.children.length, 20);
  assert.equal(region.lastElementChild?.textContent, `line 899 ${"x".repeat(40)}`);
  assert.deepEqual(reads, [{ after: 0 }]);
  cleanup();

  const big: unknown[] = [];
  const tail = logLines(30, 500);
  setup({
    apps: [app({ phase: "crashed", origin: undefined, exitCode: 1, since: 602 })],
    extra: {
      "designApp:logs": (_chat, _root, options) => {
        big.push(options);
        return (options as { after: number }).after === 0
          ? {
              run: "r2",
              text: "head\n".repeat(1000),
              from: 0,
              next: 65_536,
              end: 204_800,
              truncated: false,
            }
          : {
              run: "r2",
              text: tail.join("\n").slice(-16_384),
              from: 188_416,
              next: 204_800,
              end: 204_800,
              truncated: false,
            };
      },
    },
  });
  render(<Harness frame={appFrame()} />);
  const last = await screen.findByRole("region", { name: "Last output" });
  assert.deepEqual(big, [{ after: 0 }, { after: 204_800 - 16_384, run: "r2" }]);
  assert.equal(last.lastElementChild?.textContent, tail[tail.length - 1]);
  assert.equal(
    Array.from(last.children).some((line) => line.textContent === "head"),
    false,
  );
});

test("4b: the server card's Fix with Aiden carries the cleaned last lines, and Copy puts them below the line", async () => {
  const copied: string[] = [];
  const clipboard = Object.getOwnPropertyDescriptor(window.navigator, "clipboard");
  Object.defineProperty(window.navigator, "clipboard", {
    configurable: true,
    value: { writeText: async (text: string) => void copied.push(text) },
  });
  try {
    const { clearDesignElementChips } = await import("../element-chip-store");
    clearDesignElementChips("chat-1");
    setup({
      apps: [app({ phase: "crashed", origin: undefined, exitCode: 1, since: 701 })],
      extra: {
        "designApp:logs": () => ({
          run: "r1",
          text: "VITE ready\n\n\u001b[31mError: EADDRINUSE\u001b[39m\n",
          from: 0,
          next: 60,
          end: 60,
          truncated: false,
        }),
      },
    });
    render(<Harness frame={appFrame()} />);
    const card = await screen.findByRole("group", { name: "The app's dev server stopped" });
    await within(card).findByRole("region", { name: "Last output" });
    fireEvent.click(within(card).getByRole("button", { name: "Fix with Aiden" }));
    await waitFor(async () => assert.equal((await chipsOf()).length, 1));
    const [chip] = await chipsOf();
    assert.equal(chip!.kind, "error");
    assert.deepEqual((chip as { logs?: string[] }).logs, ["VITE ready", "Error: EADDRINUSE"]);
    fireEvent.click(within(card).getByRole("button", { name: "Copy" }));
    await waitFor(() =>
      assert.deepEqual(copied, [
        "The app's dev server stopped (exit code 1). · /pricing\nVITE ready\nError: EADDRINUSE",
      ]),
    );
  } finally {
    if (clipboard) Object.defineProperty(window.navigator, "clipboard", clipboard);
    else delete (window.navigator as { clipboard?: unknown }).clipboard;
  }
});

test("4b: Fix with Aiden pressed, then a chip clear during the log read, adds nothing (N3)", async () => {
  const { clearDesignElementChips } = await import("../element-chip-store");
  clearDesignElementChips("chat-1");
  const pending: Array<() => void> = [];
  const answer = { run: "r1", text: "Error: boom\n", from: 0, next: 12, end: 12, truncated: false };
  const { calls } = setup({
    apps: [app({ phase: "crashed", origin: undefined, exitCode: 1, since: 801 })],
    extra: {
      "designApp:logs": () => new Promise((resolve) => pending.push(() => resolve(answer))),
    },
  });
  render(<Harness frame={appFrame()} />);
  const card = await screen.findByRole("group", { name: "The app's dev server stopped" });
  fireEvent.click(within(card).getByRole("button", { name: "Fix with Aiden" }));
  await waitFor(() => assert.ok(pending.length >= 2, "the card's read and the chip's read"));
  clearDesignElementChips("chat-1");
  await act(async () => {
    for (const release of pending) release();
    await new Promise((resolve) => setTimeout(resolve, 20));
  });
  assert.equal((await chipsOf()).length, 0);
  assert.deepEqual(pointsUsed(calls), []);
  assert.notEqual(announced(), "Added the error to your message");
});

test("4b: an attached server's card says Aiden can't see its output, reads none, and its chip has no logs", async () => {
  const { clearDesignElementChips } = await import("../element-chip-store");
  clearDesignElementChips("chat-1");
  const { calls } = setup({
    apps: [
      app({ phase: "crashed", origin: undefined, source: "attached", url: ORIGIN, since: 901 }),
    ],
  });
  render(<Harness frame={appFrame()} />);
  const card = await screen.findByRole("group", { name: "The app's dev server stopped" });
  assert.ok(within(card).getByText("Aiden can't see this server's output."));
  fireEvent.click(within(card).getByRole("button", { name: "Fix with Aiden" }));
  await waitFor(async () => assert.equal((await chipsOf()).length, 1));
  assert.equal("logs" in (await chipsOf())[0]!, false);
  assert.equal(calls.filter((call) => call.channel === "designApp:logs").length, 0);
});

test("4b: the card is a group labelled by its heading, its buttons are reachable with Tab, and a new page error announces once", async () => {
  const { guest } = await erroringFrame();
  assert.equal(announced(), "");
  post(guest, { type: "aiden-app:error", kind: "error", message: "Boom" });
  const card = pageCardOf()!;
  for (const button of within(card).getAllByRole("button")) {
    assert.equal((button as HTMLButtonElement).disabled, false);
    assert.ok(button.tabIndex >= 0, `${button.textContent} is in the tab order`);
  }
  assert.equal(announced(), "Error in Pricing");
  const region = document.querySelector("[data-app-frame-announcement]")!;
  let changes = 0;
  const observer = new MutationObserver((records) => (changes += records.length));
  observer.observe(region, { childList: true, characterData: true, subtree: true });
  post(guest, { type: "aiden-app:error", kind: "error", message: "More" });
  post(guest, { type: "aiden-app:error", kind: "error", message: "Even more" });
  await settle(20);
  observer.disconnect();
  assert.equal(changes, 0, "a further error of the same run says nothing");
});

test("4b: a new error after the card cleared, and one that replaces it inside the 500 ms, each announce again", async () => {
  const { guest } = await erroringFrame();
  post(guest, { type: "aiden-app:error", kind: "error", message: "First" });
  assert.equal(announced().trim(), "Error in Pricing");
  const region = document.querySelector("[data-app-frame-announcement]")!;
  let changes = 0;
  const observer = new MutationObserver((records) => (changes += records.length));
  observer.observe(region, { childList: true, characterData: true, subtree: true });
  post(guest, { type: "aiden-app:hmr" });
  await settle(650);
  assert.equal(pageCardOf(), null);
  post(guest, { type: "aiden-app:error", kind: "error", message: "Second" });
  await settle(20);
  assert.ok(changes > 0, "the second error is heard");
  assert.equal(announced().trim(), "Error in Pricing");
  changes = 0;
  post(guest, { type: "aiden-app:hmr" });
  await settle(200);
  post(guest, { type: "aiden-app:error", kind: "error", message: "Third" });
  await settle(20);
  observer.disconnect();
  assert.ok(changes > 0, "a replacing error is heard too");
});

test("4b: an error while the frame is entered leaves it and makes the iframe inert; double-clicking the card doesn't enter; Show page makes it enterable again", async () => {
  let left = 0;
  let entered = 0;
  const frame = appFrame();
  setup();
  const view = render(
    <Harness frame={frame} entered onLeave={() => (left += 1)} onEnter={() => (entered += 1)} />,
  );
  const { guest } = giveWindow(await liveIframe());
  assert.equal(iframes()[0]!.hasAttribute("inert"), false);
  post(guest, { type: "aiden-app:error", kind: "error", message: "Boom" });
  await waitFor(() => assert.ok(left >= 1));
  assert.equal(iframes()[0]!.hasAttribute("inert"), true);
  view.rerender(
    <Harness frame={frame} onLeave={() => (left += 1)} onEnter={() => (entered += 1)} />,
  );
  fireEvent.doubleClick(pageCardOf()!);
  assert.equal(entered, 0);
  fireEvent.click(within(pageCardOf()!).getByRole("button", { name: "Show page" }));
  fireEvent.doubleClick(iframes()[0]!);
  assert.equal(entered, 1);
});

// ── Phase 4b (S162, S181): errors told to main for canvas_read ──

const errorReports = (calls: BotTestIpcCall[]) =>
  calls.filter((call) => call.channel === "designCanvas:appFrameError").map((call) => call.args[1]);

test("4b: an error reports 250 ms after it changes, and null once after it clears; a burst of more is one more report, not one each", async () => {
  const { guest, calls, frame } = await erroringFrame({
    extra: { "designCanvas:appFrameError": () => "ok" },
  });
  post(guest, {
    type: "aiden-app:error",
    kind: "error",
    message: "Boom",
    at: { path: "src/App.tsx", line: 4 },
  });
  await settle(100);
  for (let index = 0; index < 5; index += 1)
    post(guest, { type: "aiden-app:error", kind: "error", message: `More ${index}` });
  assert.deepEqual(errorReports(calls), [], "not before 250 ms");
  await settle(700);
  const at = { path: "src/App.tsx", line: 4 };
  assert.deepEqual(errorReports(calls), [
    { frameId: frame.id, route: "/pricing", error: { origin: "page", message: "Boom", at } },
    {
      frameId: frame.id,
      route: "/pricing",
      error: { origin: "page", message: "Boom", at, more: 5 },
    },
  ]);
  post(guest, { type: "aiden-app:hmr" });
  await settle(900);
  assert.deepEqual(errorReports(calls).slice(2), [
    { frameId: frame.id, route: "/pricing", error: null },
  ]);
  await settle(300);
  assert.equal(errorReports(calls).length, 3, "nothing more once clear");
});

test("4b: a page that keeps erroring every 50 ms still reports within 500 ms, with the count so far, rather than once it stops (S327, S328)", async () => {
  const { guest, calls, frame } = await erroringFrame({
    extra: { "designCanvas:appFrameError": () => "ok" },
  });
  post(guest, { type: "aiden-app:error", kind: "error", message: "Boom" });
  for (let index = 0; index < 10; index += 1) {
    await settle(50);
    post(guest, { type: "aiden-app:error", kind: "error", message: `Again ${index}` });
  }
  const during = errorReports(calls);
  assert.ok(during.length >= 1, "told while the errors keep coming");
  assert.deepEqual(
    (during[0] as { frameId: string; error: { message: string } }).frameId,
    frame.id,
  );
  assert.equal((during[0] as { error: { message: string } }).error.message, "Boom");
  await settle(600);
  const reports = errorReports(calls);
  const last = reports[reports.length - 1] as { error: { more?: number } };
  assert.equal(last.error.more, 10, "the last report has every error counted");
  assert.ok(errorReports(calls).length <= 4, "a report at most every 250 ms, not one per error");
});

test("4b: an error the card still shows reports again on a new run of the app, since main forgot the old run's errors", async () => {
  const { guest, calls, frame } = await erroringFrame({
    extra: { "designCanvas:appFrameError": () => "ok" },
  });
  post(guest, { type: "aiden-app:error", kind: "error", message: "Boom" });
  await settle(350);
  assert.equal(errorReports(calls).length, 1);
  // The dev server restarted: main dropped this frame's error at the run's edge (S181), while the card keeps it.
  act(() =>
    emitBotTestNotification(
      "designApp:status",
      snapshotOf(app({ phase: "starting", origin: undefined, since: 2, revision: 4 })),
    ),
  );
  await settle(350);
  assert.equal(errorReports(calls).length, 1, "nothing is told while the app isn't running");
  act(() =>
    emitBotTestNotification("designApp:status", snapshotOf(app({ since: 2, revision: 5 }))),
  );
  await settle(350);
  assert.ok(pageCardOf(), "the card still shows the error");
  assert.deepEqual(errorReports(calls).slice(1), [
    { frameId: frame.id, route: "/pricing", error: { origin: "page", message: "Boom" } },
  ]);
});

test("4b: a remount with no change sends nothing, so main's error stays; a frame that never erred sends no null", async () => {
  const first = await erroringFrame({ extra: { "designCanvas:appFrameError": () => "ok" } });
  post(first.guest, { type: "aiden-app:error", kind: "error", message: "Boom" });
  await settle(350);
  assert.equal(errorReports(first.calls).length, 1);
  first.unmount();
  render(<Harness frame={first.frame} />);
  await liveIframe();
  await settle(350);
  assert.equal(errorReports(first.calls).length, 1, "the remount repeats nothing");
  cleanup();

  const clean = await erroringFrame({ extra: { "designCanvas:appFrameError": () => "ok" } });
  await settle(350);
  assert.deepEqual(errorReports(clean.calls), []);
});

// ── 5a: the token and scan replies, and the scheme event (S253, S264) ──

test("5a: a tokens and a scanned reply reach the probe's pending request; a reply from an older page load doesn't", async () => {
  const { requestFromFrame } = await import("../frame-probe");
  setup();
  const frame = appFrame();
  render(<Harness frame={frame} />);
  const { guest } = giveWindow(await liveIframe());
  post(guest, { type: "aiden-app:ready" });

  const tokens = requestFromFrame(frame.id, { type: "tokens-read", requestId: "t1" }, 1000);
  post(guest, {
    type: "aiden-app:tokens",
    requestId: "t1",
    rootFontSize: 16,
    vars: [{ name: "--spacing-md", value: "16px" }],
    truncated: false,
  });
  assert.deepEqual(await tokens, {
    type: "tokens",
    requestId: "t1",
    rootFontSize: 16,
    vars: [{ name: "--spacing-md", value: "16px" }],
    truncated: false,
  });

  const scan = requestFromFrame(frame.id, { type: "scan", requestId: "s1" }, 1000);
  const rect = { x: 0, y: 0, w: 10, h: 10 };
  post(guest, {
    type: "aiden-app:scanned",
    requestId: "s1",
    groups: [
      {
        property: "padding",
        value: "13px",
        count: 1,
        examples: [{ selector: "div", tag: "div", text: "", rect }],
      },
    ],
    elements: 1,
    truncated: false,
  });
  const scanned = (await scan) as { type: string; groups: Array<{ value: string }> } | null;
  assert.equal(scanned?.type, "scanned");
  assert.equal(scanned?.groups[0]?.value, "13px");

  const stale = requestFromFrame(frame.id, { type: "scan", requestId: "s2" }, 1000);
  post(guest, { type: "aiden-app:ready" });
  post(guest, {
    type: "aiden-app:scanned",
    requestId: "s2",
    groups: [],
    elements: 0,
    truncated: false,
  });
  assert.equal(await stale, null, "a reload's answers aren't the request's");
});

test("5a: the Dark switch delivers a scheme event after posting set-scheme", async () => {
  const { onFrameEvent } = await import("../frame-probe");
  const frame = appFrame();
  setup();
  const { rerender } = render(<Harness frame={frame} />);
  const iframe = await liveIframe();
  const mine = giveWindow(iframe);
  fireEvent.load(iframe);
  const order: string[] = [];
  const stop = onFrameEvent(frame.id, (event) => {
    if (event.type === "scheme") order.push(`scheme:${event.dark}:${mine.posted.length}`);
  });
  rerender(<Harness frame={{ ...frame, colorScheme: "dark" }} />);
  rerender(<Harness frame={{ ...frame, colorScheme: "light" }} />);
  stop();
  assert.deepEqual(
    order,
    ["scheme:true:1", "scheme:false:2"],
    "each event follows its own set-scheme",
  );
});
